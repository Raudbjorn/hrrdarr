//! Bounded, resumable list synchronisation.
//!
//! A run is a durable row (`import_list_runs`). Claiming sets a lease; a process that dies mid-run
//! leaves a `running` row whose lease expires, and the next claim resumes it: the fetched snapshot
//! (`import_list_items`, capped at 5000 rows per list) and every item's state survive, so the
//! network fetch is not repeated and finished items are not redone. Each claim processes at most
//! [`PASS_ITEMS`] items and re-queues the run if more remain, so one large list never monopolises
//! the worker and memory stays bounded by the snapshot cap. No database transaction is held across
//! a network call: fetches and metadata lookups complete first, then short writes follow.
//!
//! Reclaiming an expired lease is counted (`interruptions`) in the claim transaction. The count
//! resets whenever the run makes persisted progress (snapshot recorded, item settled, pass
//! completed), so only a process that keeps stopping at the same point exhausts it. A run that
//! reaches [`MAX_INTERRUPTIONS`] fails with the static code [`INTERRUPTED`], keeps its snapshot,
//! item states and provenance, pauses that list's scheduled syncs, and can be resumed explicitly
//! ([`Engine::resume`]) or replaced by an ordinary "Sync now".
use super::{
    error::{ApiError, Result},
    model::*,
    providers::{FetchError, ListRuntime, tmdb_scoped},
    store::{Store, domain_name, now},
};
use crate::{
    api::MediaDomain,
    library::{self, AddFailure, Change, ListAdd, NewItems, Patch, SeasonInput, SeasonMonitor},
    metadata::{LookupResult, MetadataClient, MetadataError, TvExternalId},
    notifications::transport::Transport,
    search::parser::normalize,
};
use libsql::{Connection, TransactionBehavior, params};
use std::{collections::BTreeMap, sync::Arc, time::Duration};
use uuid::Uuid;

pub const TICK: Duration = Duration::from_secs(5);
pub(crate) const CYCLE_SECONDS: i64 = 5 * 60;
const LEASE_SECONDS: i64 = 180;
/// Items added or settled per claim; the run is re-queued while more remain.
pub const PASS_ITEMS: i64 = 25;
const MAX_ATTEMPTS: i64 = 3;
/// Consecutive expired-lease reclaims without persisted progress that fail a run instead of
/// resuming it again. Mirrored only as an upper bound by the `interruptions` column check.
pub const MAX_INTERRUPTIONS: i64 = 3;
/// Static terminal error of a run that repeatedly stopped mid-pass.
pub const INTERRUPTED: &str = "interrupted";
/// Expired runs examined per claim; terminal ones do not cost another list its pass.
const CLAIM_SCAN: usize = 16;
const SEARCH_REQUESTS_PER_TICK: i64 = 4;
const SEARCH_RETRY_SECONDS: i64 = 60;
const BACKOFF_BASE_SECONDS: i64 = 60;
const FAILED_RETRY_SECONDS: i64 = 3600;
const UNRESOLVED_RETRY_SECONDS: i64 = 86_400;
pub(crate) const FAILURE_RESYNC_CAP_SECONDS: i64 = 1800;
/// Advances the recurring clock (`?1` = now) only when run `?3` was scheduled.
const SCHEDULE_ANCHOR: &str = "scheduled_sync_at=CASE WHEN (SELECT origin FROM import_list_runs WHERE id=?3)='scheduled' THEN ?1 ELSE scheduled_sync_at END";

/// Seconds after its recurring clock that a list is due. Unknown implementations or settings
/// fall back to the stored interval; such a list cannot fetch and fails visibly instead.
pub fn due_after(
    implementation: &str,
    media: MediaDomain,
    settings_json: &str,
    interval: i64,
    failing: bool,
) -> i64 {
    let minimum = super::catalog::find(implementation)
        .and_then(|imp| {
            let settings = serde_json::from_str(settings_json).ok()?;
            Some(super::store::minimum_interval(
                &imp,
                &(imp.fields)(),
                &settings,
                media,
            ))
        })
        .unwrap_or(0)
        .saturating_mul(60);
    let interval = interval.saturating_mul(60).max(minimum);
    if failing {
        interval.min(FAILURE_RESYNC_CAP_SECONDS.max(minimum))
    } else {
        interval
    }
}

#[derive(Clone)]
pub struct Engine {
    pub store: Arc<Store>,
    pub transport: Arc<Transport>,
    pub metadata: Arc<MetadataClient>,
}

#[derive(Clone, Copy)]
enum Cycle {
    Scheduled,
    Check,
    SyncAll,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Outcome {
    Added(i64),
    Existing(i64),
    Excluded,
    Unresolved,
    Failed(&'static str),
}

struct PendingItem {
    key: String,
    tvdb_id: Option<i64>,
    tmdb_id: Option<i64>,
    imdb_id: Option<String>,
    title: String,
    year: Option<i64>,
}

pub fn backoff_seconds(attempts: i64) -> i64 {
    let exp = u32::try_from(attempts.saturating_sub(1))
        .unwrap_or(0)
        .min(6);
    BACKOFF_BASE_SECONDS
        .saturating_mul(4i64.saturating_pow(exp))
        .min(6 * 3600)
}

impl Engine {
    pub fn new(
        store: Arc<Store>,
        transport: Arc<Transport>,
        metadata: Arc<MetadataClient>,
    ) -> Self {
        Self {
            store,
            transport,
            metadata,
        }
    }

    /// Queues a sync of one list. An already active run is returned as is (`false`).
    pub async fn enqueue(&self, list_id: &str, origin: &str) -> Result<(Run, bool)> {
        let id = Uuid::parse_str(list_id)
            .map_err(|_| ApiError::invalid("Import list ID must be a UUID"))?
            .to_string();
        let c = self.store.db.connect().await?;
        let tx = c
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .await?;
        let result = Self::enqueue_in(&tx, id, origin).await?;
        tx.commit().await?;
        Ok(result)
    }

    pub(crate) async fn enqueue_in(
        tx: &Connection,
        id: String,
        origin: &str,
    ) -> Result<(Run, bool)> {
        let (media, enabled) = {
            let mut rows = tx
                .query(
                    "SELECT media_type,enabled FROM import_lists WHERE id=?",
                    [id.clone()],
                )
                .await?;
            let row = rows.next().await?.ok_or_else(ApiError::not_found)?;
            (row.get::<String>(0)?, row.get::<i64>(1)? == 1)
        };
        if !enabled {
            return Err(ApiError::conflict(
                "import_list_disabled",
                "Enable the import list before syncing it",
            ));
        }
        if let Some(active) = active_run(tx, &id).await? {
            let run = read_run(tx, &active)
                .await?
                .ok_or_else(ApiError::not_found)?;
            return Ok((run, false));
        }
        let run_id = Uuid::new_v4().to_string();
        let t = now();
        tx.execute(
            "INSERT INTO import_list_runs(id,list_id,media_type,origin,status,next_attempt_at,created_at) VALUES(?,?,?,?,'queued',?,?)",
            params![run_id.clone(), id, media, origin, t, t],
        )
        .await?;
        let run = read_run(tx, &run_id)
            .await?
            .ok_or_else(ApiError::not_found)?;
        Ok((run, true))
    }

    /// Explicit Sync all preserves the list page's retry contract, including
    /// interrupted runs. The automatic sweep and System check respect freshness.
    pub async fn enqueue_all(&self, origin: &str) -> Result<SyncAll> {
        let mode = match origin {
            "manual" => Cycle::SyncAll,
            "scheduled" => Cycle::Scheduled,
            _ => return Err(ApiError::invalid("Invalid import list origin")),
        };
        let c = self.store.db.connect().await?;
        let tx = self.store.db.begin_write(&c).await?;
        let at = now();
        // Check the durable deadline after taking the writer lock so two
        // competing workers cannot both dispatch an overdue cycle.
        let result = if matches!(mode, Cycle::Scheduled)
            && super::store::scalar(
                &tx,
                "SELECT next_run_at FROM import_list_schedule WHERE id=1",
                (),
            )
            .await?
                > at
        {
            SyncAll {
                runs: Vec::new(),
                skipped: 0,
            }
        } else {
            Self::dispatch(&tx, at, mode).await?.1
        };
        tx.commit().await?;
        Ok(result)
    }

    /// Called under the same immediate transaction as System's revision check.
    pub(crate) async fn cycle_in(tx: &Connection, at: i64) -> Result<Uuid> {
        Ok(Self::dispatch(tx, at, Cycle::Check).await?.0)
    }

    /// Coalesce missed intervals under the writer lock, even after reopening
    /// the database. Individual leases and retry deadlines still run every tick.
    pub async fn schedule_due(&self) -> Result<usize> {
        Ok(self.enqueue_all("scheduled").await?.runs.len())
    }

    /// A check is a bounded dispatch, not a second source of list processing.
    /// No network work happens inside the transaction. All child admissions,
    /// the receipt and the new clock commit together or all roll back.
    async fn dispatch(tx: &Connection, at: i64, mode: Cycle) -> Result<(Uuid, SyncAll)> {
        let origin = match mode {
            Cycle::Scheduled => "scheduled",
            Cycle::Check | Cycle::SyncAll => "manual",
        };
        // Eligibility is decided per list in Rust: the wait depends on the provider, domain and
        // option minimums for the list's current settings, which SQL cannot see. The recurring
        // clock is `scheduled_sync_at`, which only scheduled runs advance, so a targeted manual
        // sync neither delays nor brings forward the next poll; a list with no scheduled run yet
        // starts from its last sync. A list whose last run ended `interrupted` waits for an
        // explicit Sync now or resume, except under Sync all.
        let mut rows = tx
            .query(
                "SELECT id, enabled=1 AND NOT EXISTS(SELECT 1 FROM import_list_runs r
                    WHERE r.list_id=l.id AND r.status IN ('queued','running')),
                    implementation, media_type, settings_json, interval_minutes,
                    coalesce(scheduled_sync_at,last_sync_at), coalesce(last_error,'')
             FROM import_lists l
             ORDER BY coalesce(scheduled_sync_at,last_sync_at,0),created_at,id LIMIT ?1",
                params![MAX_LISTS],
            )
            .await?;
        let mut ids = Vec::new();
        let mut skipped = 0;
        while let Some(row) = rows.next().await? {
            let runnable = row.get::<i64>(1)? == 1;
            let error = row.get::<String>(7)?;
            let anchor = row.get::<Option<i64>>(6)?;
            let wait = match MediaDomain::parse(&row.get::<String>(3)?) {
                Ok(media) => Some(due_after(
                    &row.get::<String>(2)?,
                    media,
                    &row.get::<String>(4)?,
                    row.get::<i64>(5)?,
                    !error.is_empty(),
                )),
                Err(_) => None,
            };
            let due = matches!(mode, Cycle::SyncAll)
                || (error != INTERRUPTED
                    && wait.is_some_and(|wait| {
                        anchor.is_none_or(|anchor| anchor.saturating_add(wait) <= at)
                    }));
            if runnable && due {
                ids.push(row.get::<String>(0)?);
            } else {
                skipped += 1;
            }
        }
        drop(rows);
        let mut runs = Vec::with_capacity(ids.len());
        for list in ids {
            match Self::enqueue_in(tx, list, origin).await? {
                (run, true) => runs.push(run),
                (_, false) => skipped += 1,
            }
        }
        let id = Uuid::new_v4();
        let completed = now();
        tracing::debug!(
            target: "hrrdarr::worker",
            method = "import_list_dispatch",
            origin,
            queued = runs.len() as u64,
            skipped,
            "import list cycle dispatched"
        );
        tx.execute(
            "INSERT INTO import_list_cycles(id,origin,started_at,completed_at,queued,skipped)
             VALUES(?,?,?,?,?,?)",
            params![
                id.to_string(),
                origin,
                at,
                completed,
                runs.len() as i64,
                skipped
            ],
        )
        .await?;
        if tx
            .execute(
                "UPDATE import_list_schedule SET next_run_at=?+? WHERE id=1",
                params![completed, CYCLE_SECONDS],
            )
            .await?
            != 1
        {
            return Err(ApiError::conflict(
                "import_list_schedule_missing",
                "List schedule is unavailable",
            ));
        }
        Ok((id, SyncAll { runs, skipped }))
    }

    /// Claims one runnable run: queued and due, or running with an expired lease (a crashed claim).
    /// Reclaiming an expired lease counts one interruption in the same transaction; a run that
    /// reaches [`MAX_INTERRUPTIONS`] is failed here instead of being resumed, and the scan moves on
    /// so other lists keep their pass.
    async fn claim(&self) -> Result<Option<(String, String, bool)>> {
        let c = self.store.db.connect().await?;
        let tx = self.store.db.begin_write(&c).await?;
        let t = now();
        let mut found = None;
        let mut reclaimed = None;
        let mut stopped = Vec::new();
        for _ in 0..CLAIM_SCAN {
            let next = {
                // Prefer first manual claims and resume lost leases in their original
                // priority. Yield completed slices and retries by their ready time so
                // a large manual list cannot monopolize the worker.
                let mut rows = tx
                    .query(
                        "SELECT id,list_id,fetched_at,status,interruptions FROM import_list_runs
                         WHERE (status='queued' AND next_attempt_at<=?1) OR (status='running' AND lease_until<?1)
                         ORDER BY (origin='manual' AND (status='running' OR started_at IS NULL)) DESC,
                                  next_attempt_at,created_at,rowid LIMIT 1",
                        [t],
                    )
                    .await?;
                match rows.next().await? {
                    Some(r) => Some((
                        r.get::<String>(0)?,
                        r.get::<String>(1)?,
                        r.get::<Option<i64>>(2)?.is_some(),
                        r.get::<String>(3)? == "running",
                        r.get::<i64>(4)?,
                    )),
                    None => None,
                }
            };
            let Some((id, list_id, fetched, expired, interruptions)) = next else {
                break;
            };
            if !expired {
                tx.execute(
                    "UPDATE import_list_runs SET status='running',lease_until=?,started_at=coalesce(started_at,?) WHERE id=?",
                    params![t + LEASE_SECONDS, t, id.clone()],
                )
                .await?;
                found = Some((id, list_id, fetched));
                break;
            }
            let interruptions = interruptions + 1;
            if interruptions < MAX_INTERRUPTIONS {
                tx.execute(
                    "UPDATE import_list_runs SET lease_until=?,interruptions=? WHERE id=?",
                    params![t + LEASE_SECONDS, interruptions, id.clone()],
                )
                .await?;
                reclaimed = Some(interruptions);
                found = Some((id, list_id, fetched));
                break;
            }
            tx.execute(
                "UPDATE import_list_runs SET status='failed',completed_at=?,lease_until=0,interruptions=?,error_code=? WHERE id=?",
                params![t, interruptions, INTERRUPTED, id.clone()],
            )
            .await?;
            tx.execute(
                "UPDATE import_lists SET last_sync_at=?,last_error=? WHERE id=?",
                params![t, INTERRUPTED, list_id.clone()],
            )
            .await?;
            stopped.push((id, list_id, interruptions));
        }
        tx.commit().await?;
        for (run, list, count) in stopped {
            eprintln!(
                "event=import_list_run_interrupted run_id={run} list_id={list} interruptions={count} code={INTERRUPTED}"
            );
        }
        if let (Some((run, list, _)), Some(count)) = (&found, reclaimed) {
            eprintln!(
                "event=import_list_run_reclaimed run_id={run} list_id={list} interruptions={count}"
            );
        }
        Ok(found)
    }

    /// Explicitly resumes a run that failed with [`INTERRUPTED`]: the same run is re-queued with
    /// its snapshot, counters and settled items, and its interruption budget restored, so nothing
    /// is refetched or redone. Only the list's newest run can be resumed (a later sync has replaced
    /// the snapshot it describes); a disabled list is refused like "Sync now".
    pub async fn resume(&self, list_id: &str, run_id: &str) -> Result<Run> {
        let list = Uuid::parse_str(list_id)
            .map_err(|_| ApiError::invalid("Import list ID must be a UUID"))?
            .to_string();
        let run = Uuid::parse_str(run_id)
            .map_err(|_| ApiError::invalid("Import list run ID must be a UUID"))?
            .to_string();
        let c = self.store.db.connect().await?;
        let tx = c
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .await?;
        let enabled = {
            let mut rows = tx
                .query(
                    "SELECT enabled FROM import_lists WHERE id=?",
                    [list.clone()],
                )
                .await?;
            rows.next()
                .await?
                .ok_or_else(ApiError::not_found)?
                .get::<i64>(0)?
                == 1
        };
        let (status, error, newest) = {
            let mut rows = tx
                .query(
                    "SELECT r.status,r.error_code,NOT EXISTS(SELECT 1 FROM import_list_runs n WHERE n.list_id=r.list_id AND (n.created_at>r.created_at OR (n.created_at=r.created_at AND n.rowid>r.rowid))) FROM import_list_runs r WHERE r.id=? AND r.list_id=?",
                    params![run.clone(), list.clone()],
                )
                .await?;
            let row = rows.next().await?.ok_or_else(|| {
                ApiError::new(
                    axum::http::StatusCode::NOT_FOUND,
                    "import_list_run_not_found",
                    "Import list run does not exist",
                )
            })?;
            (
                row.get::<String>(0)?,
                row.get::<Option<String>>(1)?,
                row.get::<i64>(2)? == 1,
            )
        };
        if status != "failed" || error.as_deref() != Some(INTERRUPTED) {
            return Err(ApiError::conflict(
                "import_list_run_not_resumable",
                "Only a sync that stopped after repeated interruptions can be resumed",
            ));
        }
        if !newest || active_run(&tx, &list).await?.is_some() {
            return Err(ApiError::conflict(
                "import_list_run_superseded",
                "A newer sync of this list exists; use Sync now instead",
            ));
        }
        if !enabled {
            return Err(ApiError::conflict(
                "import_list_disabled",
                "Enable the import list before syncing it",
            ));
        }
        tx.execute(
            "UPDATE import_list_runs SET status='queued',completed_at=NULL,lease_until=0,next_attempt_at=?,interruptions=0,error_code=NULL WHERE id=?",
            params![now(), run.clone()],
        )
        .await?;
        let resumed = read_run(&tx, &run).await?.ok_or_else(ApiError::not_found)?;
        tx.commit().await?;
        eprintln!("event=import_list_run_resumed run_id={run} list_id={list}");
        Ok(resumed)
    }

    /// One scheduler step: queue due lists, then run at most `limit` claimed passes.
    pub async fn tick(&self, limit: usize) -> Result<usize> {
        self.schedule_due().await?;
        let mut done = 0;
        while done < limit {
            let Some((run_id, list_id, fetched)) = self.claim().await? else {
                break;
            };
            self.process(&run_id, &list_id, fetched).await?;
            done += 1;
        }
        self.admit_searches().await?;
        Ok(done)
    }

    /// Admission has no network side effects. A request that fits the shared pool is committed
    /// all-or-nothing; a larger one advances by one bounded durable chunk per visit (see
    /// `commands::search::admit_import_list`). A capacity/configuration failure stays pending
    /// across restarts instead of losing a tail. At most [`SEARCH_REQUESTS_PER_TICK`] requests are
    /// visited per tick, oldest readiness first; a chunked request moves behind others after each
    /// chunk.
    async fn admit_searches(&self) -> Result<()> {
        let c = self.store.db.connect().await?;
        let mut rows = c.query(
            "SELECT addition_id FROM import_list_search_requests WHERE status='pending' AND next_attempt_at<=? ORDER BY next_attempt_at,addition_id LIMIT ?2",
            params![now(), SEARCH_REQUESTS_PER_TICK],
        ).await?;
        let mut ids = Vec::new();
        while let Some(row) = rows.next().await? {
            ids.push(row.get::<i64>(0)?);
        }
        drop(rows);
        for id in ids {
            if let Err(error) = crate::commands::search::admit_import_list(
                &self.store.db,
                self.store.key.is_some(),
                id,
            )
            .await
            {
                c.execute(
                    "UPDATE import_list_search_requests SET next_attempt_at=?,error_code=? WHERE addition_id=? AND status='pending'",
                    params![now() + SEARCH_RETRY_SECONDS, error.1, id],
                ).await?;
            }
        }
        Ok(())
    }

    /// Runs claimed passes until no run is runnable (bounded), for tests and `sync now` callers.
    pub async fn drain(&self) -> Result<usize> {
        let mut total = 0;
        for _ in 0..256 {
            let n = self.tick(8).await?;
            total += n;
            if n == 0 {
                break;
            }
        }
        Ok(total)
    }

    async fn process(&self, run_id: &str, list_id: &str, fetched: bool) -> Result<()> {
        let c = self.store.db.connect().await?;
        let loaded = match self.store.runtime(&c, list_id).await {
            Ok(Some(loaded)) => loaded,
            Ok(None) => return Ok(()),
            Err(e) => {
                // Locked credentials cannot succeed by retrying.
                let code = if e.code == "import_list_key_unavailable" {
                    "key_unavailable"
                } else {
                    "credentials_locked"
                };
                return finish(&c, run_id, list_id, Err(code)).await;
            }
        };
        let (list, runtime) = loaded;
        if !fetched {
            if !list.enabled {
                return finish(&c, run_id, list_id, Ok(())).await;
            }
            // OAuth-connected lists refresh their token here first; others fetch as before.
            match super::authorization::fetch(&self.store, &self.transport, &runtime).await? {
                Ok(items) => persist_snapshot(&c, run_id, &list, &items).await?,
                Err(error) => {
                    return fail_or_retry(&c, run_id, list_id, list.revision, error).await;
                }
            }
        }
        if !(list.enabled && list.enable_automatic_add) {
            return finish(&c, run_id, list_id, Ok(())).await;
        }
        let Some(target) = AddTarget::load(&c, &list).await? else {
            return finish(&c, run_id, list_id, Err("not_configured")).await;
        };
        let pending = pending_items(&c, list_id, PASS_ITEMS).await?;
        for mut item in pending {
            // Keep the lease alive per item; a long pass cannot be reclaimed from under itself.
            c.execute(
                "UPDATE import_list_runs SET lease_until=? WHERE id=?",
                params![now() + LEASE_SECONDS, run_id],
            )
            .await?;
            // TV identity mapping is part of fetching a TMDb list. A temporary
            // outage must leave this item pending and pause the rest of the run.
            if list.media_type == MediaDomain::Tv && tmdb_scoped::tv_source(&runtime.implementation)
            {
                let mapping = match item.tmdb_id {
                    Some(id) => tmdb_scoped::tvdb(&self.transport, &runtime, id).await,
                    None => Err(FetchError::InvalidResponse),
                };
                match mapping {
                    Ok(tvdb) => item.tvdb_id = tvdb,
                    Err(error) if error.retryable() => {
                        return fail_or_retry(&c, run_id, list_id, list.revision, error).await;
                    }
                    Err(error) => {
                        settle(&c, run_id, list_id, &item, &Outcome::Failed(error.code())).await?;
                        continue;
                    }
                }
            }
            let outcome = self
                .process_item(&list, &runtime, &target, run_id, &mut item)
                .await;
            settle(&c, run_id, list_id, &item, &outcome).await?;
        }
        if count_pending(&c, list_id).await? > 0 {
            // Advance readiness even within the same second so other queued lists get a pass. A
            // completed pass is persisted progress, so the interruption budget is restored.
            c.execute(
                "UPDATE import_list_runs SET status='queued',lease_until=0,interruptions=0,next_attempt_at=max(next_attempt_at+1,?) WHERE id=?",
                params![now(), run_id],
            )
            .await?;
            return Ok(());
        }
        if list.media_type == MediaDomain::Tv
            && let Some(mode @ (super::model::TagExisting::Add | super::model::TagExisting::Sync)) =
                list.tag_existing
            && !list.tag_ids.is_empty()
        {
            reconcile_tv_tags(&c, list_id, mode, &list.tag_ids).await?;
        }
        finish(&c, run_id, list_id, Ok(())).await
    }

    async fn process_item(
        &self,
        list: &ImportList,
        runtime: &ListRuntime,
        target: &AddTarget,
        run_id: &str,
        item: &mut PendingItem,
    ) -> Outcome {
        let media = list.media_type;
        // 1. Library identity: the list's own id, else exact-match metadata resolution.
        let external = match media {
            // A TMDb or IMDb id is an identity: map it, never fall back to the list's title.
            MediaDomain::Tv
                if item.tvdb_id.is_none() && (item.tmdb_id.is_some() || item.imdb_id.is_some()) =>
            {
                match self.resolve_tv_ids(item).await {
                    Ok(Some(found)) => {
                        // A titleless item carries an id-derived stand-in; record the real title.
                        // A title the source supplied is kept.
                        if is_untitled(item) {
                            item.title.clone_from(&found.title);
                        }
                        Some(found.external_id)
                    }
                    Ok(None) => return Outcome::Unresolved,
                    Err(code) => return Outcome::Failed(code),
                }
            }
            MediaDomain::Tv => item.tvdb_id,
            MediaDomain::Movies
                if item.tmdb_id.is_none() && super::providers::simkl::needs_tmdb(runtime) =>
            {
                return Outcome::Unresolved;
            }
            MediaDomain::Movies => item.tmdb_id,
        };
        let external = match external {
            Some(id) => id,
            None => match self
                .resolve(media, item, runtime.implementation == "plex_rss")
                .await
            {
                Ok(Some(id)) => id,
                Ok(None) => return Outcome::Unresolved,
                Err(code) => return Outcome::Failed(code),
            },
        };
        let Ok(c) = self.store.db.connect().await else {
            return Outcome::Failed("storage_unavailable");
        };
        // 2. Exclusions and existing membership are cheap local checks.
        match super::excluded(&c, media, external).await {
            Ok(true) => return Outcome::Excluded,
            Ok(false) => {}
            Err(_) => return Outcome::Failed("storage_unavailable"),
        }
        match existing_library_id(&c, media, external).await {
            Ok(Some(id)) => {
                if media == MediaDomain::Tv
                    && matches!(
                        list.tag_existing,
                        Some(super::model::TagExisting::Add | super::model::TagExisting::Sync)
                    )
                    && !list.tag_ids.is_empty()
                    && add_existing_tv_tags(&c, id, &list.tag_ids).await.is_err()
                {
                    return Outcome::Failed("storage_unavailable");
                }
                return Outcome::Existing(id);
            }
            Ok(None) => {}
            Err(_) => return Outcome::Failed("storage_unavailable"),
        }
        // 3. The one safe add path, with provenance and the exclusion fence inside its transaction.
        let search = list.search_on_add && list.monitor != Monitor::None;
        let mut patch = target.patch(list);
        use library::EpisodeMonitor;
        let (mut season_monitor, preset) = match list.monitor {
            Monitor::All | Monitor::MovieAndCollection => (SeasonMonitor::All, None),
            Monitor::None => (SeasonMonitor::None, None),
            Monitor::FirstSeason => (SeasonMonitor::FirstSeason, None),
            Monitor::LastSeason => (SeasonMonitor::LastSeason, None),
            Monitor::Future => (SeasonMonitor::All, Some(EpisodeMonitor::Future)),
            Monitor::Recent => (SeasonMonitor::All, Some(EpisodeMonitor::Recent)),
            Monitor::Missing => (SeasonMonitor::All, Some(EpisodeMonitor::Missing)),
            Monitor::Existing => (SeasonMonitor::All, Some(EpisodeMonitor::Existing)),
            Monitor::Pilot => (SeasonMonitor::All, Some(EpisodeMonitor::Pilot)),
            Monitor::MonitorSpecials => (SeasonMonitor::All, Some(EpisodeMonitor::MonitorSpecials)),
            Monitor::UnmonitorSpecials => {
                (SeasonMonitor::All, Some(EpisodeMonitor::UnmonitorSpecials))
            }
        };
        patch.episode_monitor = preset;
        // A peer Sonarr list can carry the source's per-season monitoring instead.
        if media == MediaDomain::Tv
            && runtime.implementation == "sonarr"
            && runtime.flag("sync_season_monitoring")
        {
            match super::providers::arr::source_seasons(&self.transport, runtime, external).await {
                Ok(Some(seasons)) if !seasons.is_empty() => {
                    patch.seasons = Some(
                        seasons
                            .into_iter()
                            .map(|(number, monitored)| SeasonInput { number, monitored })
                            .collect(),
                    );
                    patch.episode_monitor = None;
                    season_monitor = SeasonMonitor::Source;
                }
                // A source series without seasons has nothing to copy; the list's setting applies.
                Ok(Some(_)) => {}
                // The series left the source since the fetch: its monitoring is unknown.
                Ok(None) => return Outcome::Failed("source_series_missing"),
                Err(error) => return Outcome::Failed(error.code()),
            }
        }
        let add = ListAdd {
            list_id: list.id.to_string(),
            list_name: list.name.clone(),
            run_id: run_id.to_owned(),
            season_monitor,
            monitor_collection: list.monitor == Monitor::MovieAndCollection,
            search_requested: search,
        };
        match library::add_from_catalog(
            &self.store.db,
            &self.metadata,
            media,
            external,
            target.root_path.clone(),
            patch,
            Some(&add),
        )
        .await
        {
            Ok(created) => Outcome::Added(created.id),
            Err(AddFailure::Excluded) => Outcome::Excluded,
            Err(AddFailure::Response(response)) => match response.status().as_u16() {
                404 => Outcome::Unresolved,
                409 => Outcome::Failed("library_conflict"),
                422 => Outcome::Failed("title_folder_unavailable"),
                502 | 503 | 504 => Outcome::Failed("metadata_unavailable"),
                _ => Outcome::Failed("add_rejected"),
            },
        }
    }

    /// Maps an item's TMDb id, then its IMDb id, to one TVDB series. An id the catalog maps to
    /// several series, or two ids mapped to different series, leave the item unresolved; an id the
    /// catalog does not know is skipped.
    async fn resolve_tv_ids(
        &self,
        item: &PendingItem,
    ) -> std::result::Result<Option<LookupResult>, &'static str> {
        let ids = [
            item.tmdb_id.map(TvExternalId::Tmdb),
            item.imdb_id.as_deref().map(TvExternalId::Imdb),
        ];
        let mut found: Option<LookupResult> = None;
        for id in ids.into_iter().flatten() {
            let results = match self
                .metadata
                .lookup_tv_external_configured(&self.store.db, id)
                .await
            {
                Ok(results) => results,
                // An id the catalog cannot express identifies nothing there.
                Err(MetadataError::InvalidInput) => Vec::new(),
                Err(_) => return Err("metadata_unavailable"),
            };
            let one = match results.as_slice() {
                [] => continue,
                [only] => only.clone(),
                _ => return Ok(None),
            };
            match &found {
                Some(previous) if previous.external_id != one.external_id => return Ok(None),
                Some(_) => {}
                None => found = Some(one),
            }
        }
        Ok(found)
    }

    /// Exact normalised-title (and, when both sides know it, year) match against the metadata
    /// service; ambiguity is left unresolved rather than guessed.
    async fn resolve(
        &self,
        media: MediaDomain,
        item: &PendingItem,
        require_imdb: bool,
    ) -> std::result::Result<Option<i64>, &'static str> {
        let unavailable = |_| "metadata_unavailable";
        let results = match media {
            MediaDomain::Movies => {
                if let Some(imdb) = &item.imdb_id {
                    let by_id = self
                        .metadata
                        .lookup_movie(&format!("imdb:{imdb}"))
                        .await
                        .map_err(unavailable)?;
                    if by_id.len() == 1 {
                        return Ok(Some(by_id[0].external_id));
                    }
                    if require_imdb {
                        return Ok(None);
                    }
                }
                self.metadata
                    .lookup_movie(&item.title)
                    .await
                    .map_err(unavailable)?
            }
            MediaDomain::Tv => {
                // Anime snapshot keys are also catalog terms. Only a miss permits title fallback.
                if item.key.starts_with("anilist:") || item.key.starts_with("mal:") {
                    let mapped = self
                        .metadata
                        .lookup_tv_configured(&self.store.db, &item.key)
                        .await
                        .map_err(unavailable)?;
                    if let Some(first) = mapped.first() {
                        return Ok(mapped
                            .iter()
                            .all(|r| r.external_id == first.external_id)
                            .then_some(first.external_id));
                    }
                    if item.title == item.key {
                        return Ok(None);
                    }
                }
                self.metadata
                    .lookup_tv_configured(&self.store.db, &item.title)
                    .await
                    .map_err(unavailable)?
            }
        };
        let wanted = normalize(&item.title);
        let mut matches: Vec<&crate::metadata::LookupResult> = results
            .iter()
            .filter(|r| !require_imdb || (item.imdb_id.is_some() && r.imdb_id == item.imdb_id))
            .filter(|r| normalize(&r.title) == wanted)
            .filter(|r| match (item.year, r.year) {
                (Some(a), Some(b)) => a == b,
                _ => true,
            })
            .collect();
        matches.dedup_by_key(|r| r.external_id);
        Ok(match matches.as_slice() {
            [only] => Some(only.external_id),
            _ => None,
        })
    }
}

/// Whether an item's title is the stand-in its list gave it for a missing title.
fn is_untitled(item: &PendingItem) -> bool {
    super::providers::untitled(item.tvdb_id, item.tmdb_id, item.imdb_id.as_deref()).as_deref()
        == Some(item.title.as_str())
}

/// Where and how this list's items are added.
struct AddTarget {
    root_path: String,
    quality_profile_id: i64,
}
impl AddTarget {
    async fn load(c: &Connection, list: &ImportList) -> Result<Option<Self>> {
        let (Some(root), Some(profile)) = (list.root_folder_id, list.quality_profile_id) else {
            return Ok(None);
        };
        let mut rows = c
            .query(
                "SELECT path FROM root_folders WHERE id=? AND media_type=?",
                params![root, domain_name(list.media_type)],
            )
            .await?;
        let Some(row) = rows.next().await? else {
            return Ok(None);
        };
        Ok(Some(Self {
            root_path: row.get(0)?,
            quality_profile_id: profile,
        }))
    }
    fn patch(&self, list: &ImportList) -> Patch {
        let tags = (!list.tag_ids.is_empty()).then(|| crate::tags::Assignment {
            mode: crate::tags::Mode::Replace,
            ids: list.tag_ids.clone(),
        });
        let mut patch = Patch {
            quality_profile_id: Change::Value(self.quality_profile_id),
            monitored: Change::Value(list.monitor != Monitor::None),
            ..Patch::default()
        };
        if let Some(tags) = tags {
            patch.tags = Change::Value(tags);
        }
        if list.media_type == MediaDomain::Tv {
            if let Some(kind) = list.series_type.clone() {
                patch.series_type = Change::Value(kind);
            }
            if let Some(folder) = list.season_folder {
                patch.season_folder = Change::Value(folder);
            }
            patch.monitor_new_items =
                Change::Value(list.monitor_new_items.clone().unwrap_or(NewItems::All));
        } else if let Some(availability) = list.minimum_availability.clone() {
            patch.minimum_availability = Change::Value(availability);
        }
        patch
    }
}

async fn add_existing_tv_tags(c: &Connection, series_id: i64, tag_ids: &[i64]) -> Result<()> {
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await?;
    for &tag_id in tag_ids {
        tx.execute(
            "INSERT OR IGNORE INTO series_tags(series_id,tag_id) VALUES(?,?)",
            params![series_id, tag_id],
        )
        .await?;
    }
    tx.commit().await?;
    Ok(())
}

async fn reconcile_tv_tags(
    c: &Connection,
    list_id: &str,
    mode: super::model::TagExisting,
    tag_ids: &[i64],
) -> Result<()> {
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await?;
    // Apply list tags to every live series represented by the snapshot, including
    // series previously added by this list whose cached `added` rows skip pending_items.
    for &tag_id in tag_ids {
        tx.execute(
            "INSERT OR IGNORE INTO series_tags(series_id,tag_id)
             SELECT DISTINCT i.library_id,?1
             FROM import_list_items i
             JOIN series s ON s.id=i.library_id
             WHERE i.list_id=?2 AND i.library_id IS NOT NULL",
            params![tag_id, list_id],
        )
        .await?;
    }
    if mode == super::model::TagExisting::Sync {
        // Never treat unresolved, failed, or pending snapshot entries as confirmed departures.
        let incomplete: i64 = super::store::scalar(
            &tx,
            "SELECT count(*) FROM import_list_items WHERE list_id=?1 AND state IN ('pending','failed','unresolved')",
            [list_id.to_owned()],
        )
        .await?;
        if incomplete == 0 {
            for &tag_id in tag_ids {
                tx.execute(
                    "DELETE FROM series_tags WHERE tag_id=?1
                     AND series_id NOT IN (SELECT library_id FROM import_list_items WHERE list_id=?2 AND library_id IS NOT NULL)",
                    params![tag_id, list_id],
                )
                .await?;
            }
        }
    }
    tx.commit().await?;
    Ok(())
}

async fn existing_library_id(
    c: &Connection,
    media: MediaDomain,
    external: i64,
) -> Result<Option<i64>> {
    let sql = match media {
        MediaDomain::Tv => "SELECT id FROM series WHERE tvdb_id=?",
        MediaDomain::Movies => {
            "SELECT m.id FROM movies m JOIN movie_metadata d ON d.id=m.metadata_id WHERE d.tmdb_id=?"
        }
    };
    let mut rows = c.query(sql, [external]).await?;
    Ok(match rows.next().await? {
        Some(r) => Some(r.get::<i64>(0)?),
        None => None,
    })
}

async fn pending_items(c: &Connection, list_id: &str, limit: i64) -> Result<Vec<PendingItem>> {
    let mut rows = c
        .query(
            "SELECT key,tvdb_id,tmdb_id,imdb_id,title,year FROM import_list_items WHERE list_id=? AND state='pending' ORDER BY seq LIMIT ?",
            params![list_id, limit],
        )
        .await?;
    let mut out = Vec::new();
    while let Some(r) = rows.next().await? {
        out.push(PendingItem {
            key: r.get(0)?,
            tvdb_id: r.get(1)?,
            tmdb_id: r.get(2)?,
            imdb_id: r.get(3)?,
            title: r.get(4)?,
            year: r.get(5)?,
        });
    }
    Ok(out)
}
async fn count_pending(c: &Connection, list_id: &str) -> Result<i64> {
    super::store::scalar(
        c,
        "SELECT count(*) FROM import_list_items WHERE list_id=? AND state='pending'",
        [list_id.to_owned()],
    )
    .await
}

/// Replaces the list's membership with a complete fetch, atomically. Finished items keep their
/// state; items that left the list are dropped; failed and unresolved items are retried after a
/// cool-down rather than on every run.
async fn persist_snapshot(
    c: &Connection,
    run_id: &str,
    list: &ImportList,
    items: &[ListItem],
) -> Result<()> {
    let list_id = list.id.to_string();
    let t = now();
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await?;
    let mut existing: BTreeMap<String, (String, i64)> = BTreeMap::new();
    {
        let mut rows = tx
            .query(
                "SELECT key,state,updated_at FROM import_list_items WHERE list_id=?",
                [list_id.clone()],
            )
            .await?;
        while let Some(r) = rows.next().await? {
            existing.insert(r.get(0)?, (r.get(1)?, r.get(2)?));
        }
    }
    let keyed: Vec<(String, &ListItem)> = items
        .iter()
        .map(|i| {
            // Preserve two same-title remakes as separate records before TVDB lookup.
            let key = match i.tmdb_id {
                Some(id)
                    if tmdb_scoped::tv_source(&list.implementation)
                        || (list.media_type == MediaDomain::Tv
                            && list.implementation == "plex_rss") =>
                {
                    format!("tmdb-tv:{id}")
                }
                _ => super::providers::item_key(list.media_type, i),
            };
            (key, i)
        })
        .collect();
    let live: std::collections::BTreeSet<&str> = keyed.iter().map(|(k, _)| k.as_str()).collect();
    super::cleanup::capture(&tx, run_id, list, items, t).await?;
    for key in existing.keys().filter(|k| !live.contains(k.as_str())) {
        tx.execute(
            "DELETE FROM import_list_items WHERE list_id=? AND key=?",
            params![list_id.clone(), key.clone()],
        )
        .await?;
    }
    let (mut present, mut excluded) = (0_i64, 0_i64);
    for (seq, (key, item)) in keyed.iter().enumerate() {
        let seq = i64::try_from(seq).unwrap_or(0);
        let (preview, library) = if list.enable_automatic_add {
            ("pending", None)
        } else {
            // Preview only local identities. Never trigger metadata lookups or add side effects.
            let external = match list.media_type {
                MediaDomain::Tv => item.tvdb_id,
                MediaDomain::Movies => item.tmdb_id,
            };
            match external {
                Some(id) if super::excluded(&tx, list.media_type, id).await? => {
                    excluded += 1;
                    ("excluded", None)
                }
                Some(id) => match existing_library_id(&tx, list.media_type, id).await? {
                    Some(found) => {
                        present += 1;
                        ("existing", Some(found))
                    }
                    None => ("pending", None),
                },
                None => ("pending", None),
            }
        };
        match existing.get(key) {
            Some((state, updated)) => {
                let keep = list.enable_automatic_add
                    && match state.as_str() {
                        "added" => true,
                        "failed" => t - updated < FAILED_RETRY_SECONDS,
                        "unresolved" => t - updated < UNRESOLVED_RETRY_SECONDS,
                        _ => false,
                    };
                let next = if keep { state.as_str() } else { preview };
                tx.execute(
                    // A titleless item's id-derived stand-in never replaces the catalog title
                    // recorded when it was resolved.
                    "UPDATE import_list_items SET seq=?,tvdb_id=CASE WHEN ? THEN tvdb_id ELSE ? END,tmdb_id=?,imdb_id=?,title=CASE WHEN ?=? THEN title ELSE ? END,year=?,state=?,library_id=CASE WHEN ? THEN library_id ELSE ? END,error_code=CASE WHEN ? THEN error_code ELSE NULL END,updated_at=CASE WHEN ?=state THEN updated_at ELSE ? END WHERE list_id=? AND key=?",
                    params![seq, i64::from(keep && tmdb_scoped::tv_source(&list.implementation)), item.tvdb_id, item.tmdb_id, item.imdb_id.clone(), item.title.clone(), super::providers::untitled(item.tvdb_id, item.tmdb_id, item.imdb_id.as_deref()), item.title.clone(), item.year, next, i64::from(keep), library, i64::from(keep), next, t, list_id.clone(), key.clone()],
                )
                .await?;
            }
            None => {
                tx.execute(
                    "INSERT INTO import_list_items(list_id,key,seq,tvdb_id,tmdb_id,imdb_id,title,year,state,library_id,updated_at) VALUES(?,?,?,?,?,?,?,?,?,?,?)",
                    params![list_id.clone(), key.clone(), seq, item.tvdb_id, item.tmdb_id, item.imdb_id.clone(), item.title.clone(), item.year, preview, library, t],
                )
                .await?;
            }
        }
    }
    tx.execute("DELETE FROM import_list_outages WHERE list_id=? AND EXISTS(SELECT 1 FROM import_lists WHERE id=? AND revision=?)",params![list_id.clone(),list_id.clone(),list.revision]).await?;
    // Mark skipped rows before any metadata lookup, including in preview-only lists.
    let unresolved = if list.implementation == "radarr_custom" {
        tx.execute(
            "UPDATE import_list_items SET state='unresolved',error_code='missing_tmdb_id' WHERE list_id=? AND tmdb_id IS NULL",
            [list_id],
        )
        .await?
    } else {
        0
    };
    // A recorded snapshot is persisted progress: the interruption budget is restored with it.
    tx.execute(
        "UPDATE import_list_runs SET fetched_at=?,items_fetched=?,existing=?,excluded=?,unresolved=?,interruptions=0 WHERE id=?",
        params![t, i64::try_from(keyed.len()).unwrap_or(0), present, excluded, unresolved, run_id],
    )
    .await?;
    tx.commit().await?;
    Ok(())
}

async fn settle(
    c: &Connection,
    run_id: &str,
    list_id: &str,
    item: &PendingItem,
    outcome: &Outcome,
) -> Result<()> {
    let (state, error, library, counter) = match outcome {
        Outcome::Added(id) => ("added", None, Some(*id), "added"),
        Outcome::Existing(id) => ("existing", None, Some(*id), "existing"),
        Outcome::Excluded => ("excluded", None, None, "excluded"),
        Outcome::Unresolved => ("unresolved", None, None, "unresolved"),
        Outcome::Failed(code) => ("failed", Some(*code), None, "failed"),
    };
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await?;
    tx.execute(
        "UPDATE import_list_items SET state=?,error_code=?,library_id=?,tvdb_id=?,title=?,updated_at=? WHERE list_id=? AND key=?",
        params![state,error,library,item.tvdb_id,item.title.clone(),now(),list_id,item.key.clone()],
    )
    .await?;
    // A settled item is never redone, so it restores the interruption budget in the same commit.
    tx.execute(
        &format!("UPDATE import_list_runs SET {counter}={counter}+1,interruptions=0 WHERE id=?"),
        [run_id],
    )
    .await?;
    tx.commit().await?;
    Ok(())
}

async fn finish(
    c: &Connection,
    run_id: &str,
    list_id: &str,
    result: std::result::Result<(), &'static str>,
) -> Result<()> {
    finish_attempt(c, run_id, list_id, result, None).await
}

async fn finish_attempt(
    c: &Connection,
    run_id: &str,
    list_id: &str,
    result: std::result::Result<(), &'static str>,
    fetch: Option<(i64, i64)>,
) -> Result<()> {
    let t = now();
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await?;
    if let Some((revision, attempts)) = fetch {
        tx.execute(
            "UPDATE import_list_runs SET attempts=? WHERE id=?",
            params![attempts, run_id],
        )
        .await?;
        // The outage lasts until the scheduler's next retry of a failing list: the failure cap,
        // never below the provider minimum (`due_after`). Manual sync remains available.
        if attempts >= MAX_ATTEMPTS && result.is_err_and(crate::health::transport_failure) {
            let retry = {
                let mut rows = tx
                    .query(
                        "SELECT implementation,media_type,settings_json,interval_minutes FROM import_lists WHERE id=?",
                        [list_id],
                    )
                    .await?;
                match rows.next().await? {
                    Some(r) => match MediaDomain::parse(&r.get::<String>(1)?) {
                        Ok(media) => due_after(
                            &r.get::<String>(0)?,
                            media,
                            &r.get::<String>(2)?,
                            r.get::<i64>(3)?,
                            true,
                        ),
                        Err(_) => FAILURE_RESYNC_CAP_SECONDS,
                    },
                    None => FAILURE_RESYNC_CAP_SECONDS,
                }
            };
            tx.execute("INSERT INTO import_list_outages(list_id,media_type,disabled_until) SELECT id,media_type,?+? FROM import_lists WHERE id=? AND revision=? AND enabled=1 AND revision=(SELECT outage_revision FROM import_list_runs WHERE id=? AND list_id=import_lists.id) ON CONFLICT(list_id) DO UPDATE SET disabled_until=excluded.disabled_until",params![t,retry,list_id,revision,run_id]).await?;
        }
    }
    match result {
        Ok(()) => {
            tx.execute(
                "UPDATE import_list_runs SET status='succeeded',completed_at=?,lease_until=0,error_code=NULL WHERE id=?",
                params![t, run_id],
            )
            .await?;
            tx.execute(
                &format!("UPDATE import_lists SET last_sync_at=?1,last_success_at=?1,last_error=NULL,{SCHEDULE_ANCHOR} WHERE id=?2"),
                params![t, list_id, run_id],
            )
            .await?;
        }
        Err(code) => {
            tx.execute(
                "UPDATE import_list_runs SET status='failed',completed_at=?,lease_until=0,error_code=? WHERE id=?",
                params![t, code, run_id],
            )
            .await?;
            tx.execute(
                &format!("UPDATE import_lists SET last_sync_at=?1,last_error=?4,{SCHEDULE_ANCHOR} WHERE id=?2"),
                params![t, list_id, run_id, code],
            )
            .await?;
        }
    }
    if result.is_ok() {
        super::cleanup::complete(&tx, run_id).await?;
    }
    tx.commit().await?;
    Ok(())
}

pub(crate) async fn fail_or_retry(
    c: &Connection,
    run_id: &str,
    list_id: &str,
    revision: i64,
    error: FetchError,
) -> Result<()> {
    let attempts = super::store::scalar(
        c,
        "SELECT attempts FROM import_list_runs WHERE id=?",
        [run_id.to_owned()],
    )
    .await?
        + 1;
    if error.retryable() && attempts < MAX_ATTEMPTS {
        let outage_revision = crate::health::transport_failure(error.code()).then_some(revision);
        c.execute(
            "UPDATE import_list_runs SET status='queued',lease_until=0,attempts=?1,next_attempt_at=?2,error_code=?3,
             outage_revision=CASE WHEN attempts=0 OR outage_revision=?5 THEN ?5 END WHERE id=?4",
            params![attempts, now() + backoff_seconds(attempts), error.code(), run_id, outage_revision],
        )
        .await?;
        return Ok(());
    }
    finish_attempt(
        c,
        run_id,
        list_id,
        Err(error.code()),
        Some((revision, attempts)),
    )
    .await
}

async fn active_run(c: &Connection, list_id: &str) -> Result<Option<String>> {
    let mut rows = c
        .query(
            "SELECT id FROM import_list_runs WHERE list_id=? AND status IN ('queued','running')",
            [list_id.to_owned()],
        )
        .await?;
    Ok(match rows.next().await? {
        Some(r) => Some(r.get::<String>(0)?),
        None => None,
    })
}

const RUN_COLUMNS: &str = "r.id,r.list_id,r.media_type,r.origin,r.status,r.fetched_at,r.attempts,r.items_fetched,r.added,r.existing,r.excluded,r.unresolved,r.failed,(SELECT count(*) FROM import_list_items i WHERE i.list_id=r.list_id AND i.state='pending'),r.error_code,r.created_at,r.started_at,r.completed_at,r.interruptions";

fn run_from(r: &libsql::Row) -> Result<Run> {
    Ok(Run {
        id: Uuid::parse_str(&r.get::<String>(0)?).unwrap_or_default(),
        list_id: Uuid::parse_str(&r.get::<String>(1)?).unwrap_or_default(),
        media_type: MediaDomain::parse(&r.get::<String>(2)?).map_err(|_| ApiError::not_found())?,
        origin: r.get(3)?,
        status: RunStatus::parse(&r.get::<String>(4)?),
        fetched: r.get::<Option<i64>>(5)?.is_some(),
        attempts: r.get(6)?,
        items_fetched: r.get(7)?,
        added: r.get(8)?,
        existing: r.get(9)?,
        excluded: r.get(10)?,
        unresolved: r.get(11)?,
        failed: r.get(12)?,
        pending: r.get(13)?,
        error_code: r.get(14)?,
        created_at: r.get(15)?,
        started_at: r.get(16)?,
        completed_at: r.get(17)?,
        interruptions: r.get(18)?,
    })
}
pub async fn read_run(c: &Connection, run_id: &str) -> Result<Option<Run>> {
    let mut rows = c
        .query(
            &format!("SELECT {RUN_COLUMNS} FROM import_list_runs r WHERE r.id=?"),
            [run_id.to_owned()],
        )
        .await?;
    Ok(match rows.next().await? {
        Some(r) => Some(run_from(&r)?),
        None => None,
    })
}
pub async fn list_runs(c: &Connection, list_id: &str, limit: i64) -> Result<Vec<Run>> {
    let mut rows = c
        .query(
            &format!("SELECT {RUN_COLUMNS} FROM import_list_runs r WHERE r.list_id=? ORDER BY r.created_at DESC,r.rowid DESC LIMIT ?"),
            params![list_id, limit],
        )
        .await?;
    let mut out = Vec::new();
    while let Some(r) = rows.next().await? {
        out.push(run_from(&r)?);
    }
    Ok(out)
}
