//! Collection search-on-add admission (issue #55).
//!
//! `collections::add_missing` commits one pending intent per added movie in the same transaction
//! as the movie (migration `0093_collection_search.sql`). Each worker step turns a few due intents
//! into ordinary automatic search commands that the existing worker claims and runs. Admission is
//! local (no network effects) and all-or-nothing per intent: an intent is admitted together with
//! every search command and background-authority marker, settled as skipped, or left pending with
//! its error code and a retry time. The settled intent, not retained command history, makes
//! replays idempotent. Admitted commands carry background (RSS) decision authority, so they never
//! receive the explicit user-search availability/delay exception. Before its first search an intent
//! refreshes the movie's metadata (a graph addition knows only title and year) and waits for that
//! refresh to succeed, so background availability and size rules judge real release facts.
use super::*;
use crate::{db::MediaTarget, providers::IndexerOperation, providers::RefreshClient};

/// Intents admitted per worker step; the rest wait for later steps.
const REQUESTS_PER_STEP: i64 = 4;
/// Delay before a deferred intent (queue pressure, missing indexer, locked key) is retried.
const RETRY_SECONDS: i64 = 60;
/// Slots of the shared command pool that collection searches never use. Admission runs before the
/// worker's schedulers on every step, so without this reserve a large backlog could keep the pool
/// full and make scheduled download refreshes and RSS syncs skip their runs with
/// `command_history_full`. Collection searches may use at most three quarters of the pool.
const SCHEDULED_HEADROOM: i64 = MAX_COMMANDS / 4;
/// Most commands one intent may need and still fit beside the reserve.
const COLLECTION_SEARCH_COMMANDS: i64 = MAX_COMMANDS - SCHEDULED_HEADROOM;
/// Delay before rechecking an intent whose metadata refresh is queued or running.
const METADATA_RECHECK_SECONDS: i64 = 5;
/// Failed metadata refreshes after which an intent settles as `metadata_unavailable`.
const METADATA_ATTEMPTS: i64 = 5;
/// Longest wait between metadata refreshes for one intent.
const METADATA_BACKOFF_CAP_SECONDS: i64 = 3600;

enum Outcome {
    Admitted(usize),
    Skipped(&'static str),
    /// Waiting for the movie's metadata refresh; the wait is recorded and committed.
    Waiting(&'static str),
    Gone,
}

/// Admits due intents. Per-intent failures stay pending with an error code; only a failure to
/// record that state is returned.
pub(super) async fn admit_due(db: &Database, client: &RefreshClient) -> Result<usize> {
    let c = connection(db).await?;
    if let Err(error) = admit_first_refresh(&c).await {
        eprintln!("event=collection_metadata_admission_error code={}", error.1);
    }
    let mut rows = c
        .query(
            "SELECT movie_id FROM collection_search_requests WHERE status='pending' AND next_attempt_at<=? ORDER BY next_attempt_at,movie_id LIMIT ?",
            params![now()?, REQUESTS_PER_STEP],
        )
        .await?;
    let mut due = Vec::new();
    while let Some(row) = rows.next().await? {
        due.push(row.get::<i64>(0)?);
    }
    drop(rows);
    if due.is_empty() {
        return Ok(0);
    }
    // Search offers are sealed with the release key; without it every admitted search would fail.
    let key_available = client
        .seal_release("search-key-preflight", b"configured")
        .is_ok();
    let mut admitted = 0;
    for movie_id in due {
        match admit(&c, key_available, movie_id).await {
            Ok(Outcome::Admitted(commands)) => {
                admitted += 1;
                eprintln!(
                    "event=collection_search_admitted movie_id={movie_id} commands={commands}"
                );
            }
            Ok(Outcome::Skipped(reason)) => {
                eprintln!("event=collection_search_skipped movie_id={movie_id} reason={reason}");
            }
            Ok(Outcome::Waiting(code)) => {
                eprintln!("event=collection_search_waiting movie_id={movie_id} code={code}");
            }
            Ok(Outcome::Gone) => {}
            Err(Error(_, code)) => {
                c.execute(
                    "UPDATE collection_search_requests SET next_attempt_at=?,error_code=? WHERE movie_id=? AND status='pending'",
                    params![now()? + RETRY_SECONDS, code, movie_id],
                )
                .await?;
                eprintln!(
                    "event=collection_search_deferred movie_id={movie_id} code={code} retry_seconds={RETRY_SECONDS}"
                );
            }
        }
    }
    Ok(admitted)
}

/// Queue one initial lookup per step, independently of indexers and the release key.
async fn admit_first_refresh(c: &Connection) -> Result<()> {
    let Some(row) = c.query("SELECT f.movie_id FROM collection_movie_refreshes f
        WHERE f.admitted=0 AND NOT EXISTS(SELECT 1 FROM list_cleanup_effects e WHERE e.media_type='movies' AND e.owner_id=f.movie_id AND e.result IN ('admitted','running'))
        ORDER BY f.movie_id LIMIT 1",()).await?.next().await? else { return Ok(()) };
    let movie_id = row.get::<i64>(0)?;
    drop(row);
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await?;
    let result = async {
        if command_capacity(&tx).await? >= COLLECTION_SEARCH_COMMANDS ||
            tx.execute("UPDATE collection_movie_refreshes SET admitted=1 WHERE movie_id=? AND admitted=0",[movie_id]).await? == 0 {
            return Ok(());
        }
        let command = metadata::enqueue(&tx, metadata::MetadataRefreshTarget::Movies {movie_id}, CommandPriority::Normal, now()?).await?;
        tx.execute("UPDATE collection_search_requests SET metadata_command_id=? WHERE movie_id=? AND status='pending' AND metadata_command_id IS NULL",params![command.id.to_string(),movie_id]).await?;
        Ok(())
    }.await;
    finish(tx, result).await
}

async fn admit(c: &Connection, key_available: bool, movie_id: i64) -> Result<Outcome> {
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await?;
    let outcome = async {
        let Some(row) = tx
            .query(
                "SELECT m.monitored,EXISTS(SELECT 1 FROM movie_import_exclusions x WHERE x.tmdb_id=d.tmdb_id AND x.excluded=1) OR EXISTS(SELECT 1 FROM import_list_exclusions x WHERE x.media_type='movies' AND x.external_id=d.tmdb_id) FROM collection_search_requests r JOIN movies m ON m.id=r.movie_id JOIN movie_metadata d ON d.id=m.metadata_id WHERE r.movie_id=? AND r.status='pending'",
                [movie_id],
            )
            .await?
            .next()
            .await?
        else {
            return Ok(Outcome::Gone);
        };
        let skip = if row.get::<i64>(0)? != 1 {
            Some("not_monitored")
        } else if row.get::<i64>(1)? == 1 {
            Some("excluded")
        } else {
            None
        };
        drop(row);
        let timestamp = now()?;
        // Changes made after the addition settle the intent without searching.
        if let Some(reason) = skip {
            tx.execute(
                "UPDATE collection_search_requests SET status='skipped',skip_reason=?,settled_at=?,error_code=NULL WHERE movie_id=? AND status='pending'",
                params![reason, timestamp, movie_id],
            )
            .await?;
            return Ok(Outcome::Skipped(reason));
        }
        if !key_available {
            return Err(Error(StatusCode::SERVICE_UNAVAILABLE, "key_unavailable"));
        }
        let sources = automatic_indexers(&tx).await?;
        if sources.is_empty() {
            return Err(Error(StatusCode::CONFLICT, "no_search_indexer"));
        }
        if sources.len() as i64 > COLLECTION_SEARCH_COMMANDS {
            return Err(Error(
                StatusCode::PAYLOAD_TOO_LARGE,
                "search_on_add_target_limit",
            ));
        }
        // All of the intent's commands fit beside the scheduled-work reserve, or none are admitted.
        if command_capacity(&tx).await? + sources.len() as i64 > COLLECTION_SEARCH_COMMANDS {
            return Err(Error(StatusCode::TOO_MANY_REQUESTS, "command_history_full"));
        }
        match metadata_wait(&tx, movie_id, timestamp).await? {
            Metadata::Ready => {}
            Metadata::Waiting(code) => return Ok(Outcome::Waiting(code)),
            Metadata::Unavailable => return Ok(Outcome::Skipped("metadata_unavailable")),
        }
        let target = MediaTarget::Movie(movie_id);
        let captured = search::identity(&tx, &target).await?;
        for source in &sources {
            let id = Uuid::new_v4();
            search::insert(
                &tx,
                id,
                search::SearchMode::Automatic,
                &target,
                &captured,
                *source,
                CommandPriority::Normal,
                timestamp,
                None,
            )
            .await?;
            tx.execute(
                "INSERT INTO collection_search_commands(command_id,movie_id) VALUES(?,?)",
                params![id.to_string(), movie_id],
            )
            .await?;
        }
        tx.execute(
            "UPDATE collection_search_requests SET status='admitted',settled_at=?,error_code=NULL WHERE movie_id=? AND status='pending'",
            params![timestamp, movie_id],
        )
        .await?;
        Ok(Outcome::Admitted(sources.len()))
    }
    .await;
    finish(tx, outcome).await
}

/// Result of the metadata prerequisite for one intent.
enum Metadata {
    /// The refresh made for this intent succeeded; the search may be admitted.
    Ready,
    /// Still waiting; the wait code and the next check were recorded.
    Waiting(&'static str),
    /// Settled as skipped with `metadata_unavailable`; never retried automatically.
    Unavailable,
}

/// The search waits for one successful metadata refresh of the movie made for this intent. Each
/// failed or cancelled refresh counts against the intent: the next refresh waits 60 s, doubling per
/// failure up to an hour, and the fifth failure settles the intent as `metadata_unavailable`. A
/// refresh that reports the movie as gone upstream (`metadata_not_found`) settles it at once. A new
/// refresh uses the same pool reserve as searches.
async fn metadata_wait(tx: &Connection, movie_id: i64, timestamp: i64) -> Result<Metadata> {
    let row = tx
        .query(
            "SELECT mc.status,mc.id,mc.error_code,r.metadata_attempts FROM collection_search_requests r LEFT JOIN metadata_refresh_commands mc ON mc.id=r.metadata_command_id WHERE r.movie_id=?",
            [movie_id],
        )
        .await?
        .next()
        .await?
        .ok_or_else(bad)?;
    let (status, current, failure, attempts): (
        Option<String>,
        Option<String>,
        Option<String>,
        i64,
    ) = (row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?);
    drop(row);
    let (command, code, delay, attempts) = match status.as_deref() {
        Some("succeeded") => return Ok(Metadata::Ready),
        // Every wait reschedules, so waiting intents never hold the oldest due slots.
        Some("queued" | "running" | "retry_wait") => (
            current,
            "metadata_pending",
            METADATA_RECHECK_SECONDS,
            attempts,
        ),
        Some(_) => {
            let attempts = attempts + 1;
            if attempts >= METADATA_ATTEMPTS || failure.as_deref() == Some("metadata_not_found") {
                tx.execute(
                    "UPDATE collection_search_requests SET status='skipped',skip_reason='metadata_unavailable',settled_at=?,error_code=NULL,metadata_attempts=? WHERE movie_id=? AND status='pending'",
                    params![timestamp, attempts, movie_id],
                )
                .await?;
                return Ok(Metadata::Unavailable);
            }
            (
                None,
                "metadata_refresh_failed",
                metadata_backoff(attempts),
                attempts,
            )
        }
        None => {
            if command_capacity(tx).await? + 1 > COLLECTION_SEARCH_COMMANDS {
                return Err(Error(StatusCode::TOO_MANY_REQUESTS, "command_history_full"));
            }
            // A search can reach this movie before the background first-refresh cursor.
            tx.execute(
                "UPDATE collection_movie_refreshes SET admitted=1 WHERE movie_id=? AND admitted=0",
                [movie_id],
            )
            .await?;
            let refresh = metadata::enqueue(
                tx,
                metadata::MetadataRefreshTarget::Movies { movie_id },
                CommandPriority::Normal,
                timestamp,
            )
            .await?;
            (
                Some(refresh.id.to_string()),
                "metadata_pending",
                METADATA_RECHECK_SECONDS,
                attempts,
            )
        }
    };
    tx.execute(
        "UPDATE collection_search_requests SET metadata_command_id=?,error_code=?,next_attempt_at=?,metadata_attempts=? WHERE movie_id=? AND status='pending'",
        params![command, code, timestamp + delay, attempts, movie_id],
    )
    .await?;
    Ok(Metadata::Waiting(code))
}

/// Seconds before the refresh after the `failures`-th failed one: 60, 120, 240, 480, capped at 3600.
fn metadata_backoff(failures: i64) -> i64 {
    (RETRY_SECONDS << (failures - 1).clamp(0, 6)).min(METADATA_BACKOFF_CAP_SECONDS)
}

/// Enabled movie indexers with automatic search, in priority order, that the search worker would
/// accept. Indexers it would refuse are left out rather than failing the whole intent.
async fn automatic_indexers(c: &Connection) -> Result<Vec<rss::RssTarget>> {
    let mut rows = c
        .query(
            "SELECT p.id,p.revision FROM providers p JOIN provider_scopes s ON s.provider_id=p.id JOIN provider_implementations i ON i.implementation=p.implementation WHERE p.enabled=1 AND i.kind='indexer' AND s.media_type='movies' AND s.enable_automatic_search=1 ORDER BY p.priority,p.id LIMIT ?",
            [MAX_COMMANDS + 1],
        )
        .await?;
    let mut candidates = Vec::new();
    while let Some(row) = rows.next().await? {
        candidates.push(rss::RssTarget {
            media_type: MediaDomain::Movies,
            indexer_id: Uuid::parse_str(&row.get::<String>(0)?).map_err(|_| bad())?,
            indexer_revision: row.get(1)?,
            selection_kind: rss::SelectionKind::Default,
            client_id: None,
            client_revision: None,
        });
    }
    drop(rows);
    let mut sources = Vec::new();
    for candidate in candidates {
        if rss::valid_target(c, candidate, IndexerOperation::Automatic).await? {
            sources.push(candidate);
        }
    }
    Ok(sources)
}

#[cfg(test)]
mod tests {
    #[test]
    fn metadata_backoff_doubles_from_a_minute_and_is_capped() {
        let waits: Vec<i64> = (1..=8).map(super::metadata_backoff).collect();
        assert_eq!(waits, [60, 120, 240, 480, 960, 1920, 3600, 3600]);
        assert_eq!(super::metadata_backoff(0), 60);
    }
}
