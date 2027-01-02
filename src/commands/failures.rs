//! Terminal SABnzbd, NZBGet and NZBVortex failures require an observed, unprocessed receipt.
//! Torrent clients have no such history: an error there can still recover, so only the user can
//! declare a torrent failed.
use super::*;
use crate::{
    db::MediaTarget,
    providers::{
        IndexerOperation,
        qbittorrent::{DownloadDiagnostic, DownloadItem, DownloadStatus},
    },
};

#[derive(Serialize, Deserialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
pub struct DownloadFailurePolicy {
    provider_revision: i64,
    #[serde(deserialize_with = "required_nullable")]
    revision: Option<i64>,
    blocklist: bool,
    retry: bool,
}

/// Clients whose downloads can be recorded as failed.
macro_rules! reportable_sql {
    () => {
        "IN (SELECT implementation FROM provider_implementations WHERE kind='download_client'
             AND (protocol='torrent' OR implementation IN ('sabnzbd','nzbget','nzbvortex')))"
    };
}
pub(super) use reportable_sql;

/// Whether a folder scan keeps a download: it still runs, or an import that it started has not
/// finished. A scan that is over does not. What it imported is in the library, and the episodes that
/// it could not import can be downloaded again.
macro_rules! scan_busy_sql {
    ($receipt:literal) => {
        concat!(
            "EXISTS(SELECT 1 FROM downloaded_scan_commands s WHERE s.candidate_id=",
            $receipt,
            " AND (s.status NOT IN ('succeeded','failed','cancelled')
             OR EXISTS(SELECT 1 FROM downloaded_scan_children k JOIN import_journal j ON j.operation_id=k.operation_id
               WHERE k.command_id=s.id AND j.phase NOT IN ('preview','complete'))))"
        )
    };
}
pub(super) use scan_busy_sql;

/// Both choices are on until one is saved, as upstream. A saved choice survives provider edits.
async fn read(c: &Connection, id: &str, m: &str) -> Result<DownloadFailurePolicy> {
    let row=c.query(concat!("SELECT p.revision,f.revision,coalesce(f.blocklist,1),coalesce(f.retry,1)
        FROM providers p JOIN provider_scopes s ON s.provider_id=p.id LEFT JOIN download_failure_policies f ON f.provider_id=p.id AND f.media_type=s.media_type
        WHERE p.id=? AND s.media_type=? AND p.implementation ",reportable_sql!()),params![id,m]).await?.next().await?.ok_or(Error(StatusCode::NOT_FOUND,"provider_not_found"))?;
    Ok(DownloadFailurePolicy {
        provider_revision: row.get(0)?,
        revision: row.get(1)?,
        blocklist: row.get(2)?,
        retry: row.get(3)?,
    })
}
pub(super) async fn get_policy(
    State(db): State<Arc<Database>>,
    Path((id, m)): Path<(String, String)>,
) -> Result<Json<DownloadFailurePolicy>> {
    bounded(read(&*connection(&db).await?, &id, &m).await?)
}
pub(super) async fn save_policy(
    State(db): State<Arc<Database>>,
    Path((id, m)): Path<(String, String)>,
    input: std::result::Result<Json<DownloadFailurePolicy>, JsonRejection>,
) -> Result<Json<DownloadFailurePolicy>> {
    let p = input.map_err(|_| bad())?.0;
    let c = connection(&db).await?;
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await?;
    let result=async{
        let current=read(&tx,&id,&m).await?;
        if p.revision!=current.revision||p.provider_revision!=current.provider_revision||p.revision==Some(MAX_REVISION){return Err(conflict())}
        tx.execute("INSERT INTO download_failure_policies(provider_id,media_type,provider_revision,revision,blocklist,retry) VALUES(?,?,?,1,?,?)
            ON CONFLICT(provider_id,media_type) DO UPDATE SET revision=revision+1,provider_revision=excluded.provider_revision,blocklist=excluded.blocklist,retry=excluded.retry",
            params![id.clone(),m.clone(),p.provider_revision,i64::from(p.blocklist),i64::from(p.retry)]).await?;
        bounded(read(&tx,&id,&m).await?)
    }.await;
    finish(tx, result).await
}

// A contradictory snapshot or a diagnostic from a different scope never grants authority.
fn terminal_failure(media: MediaDomain, item: &DownloadItem, items: &[DownloadItem]) -> bool {
    item.domain == media
        && !item.completed
        && item.status == DownloadStatus::Failed
        && item.diagnostic == Some(DownloadDiagnostic::Error)
        && items.iter().filter(|i| i.hash == item.hash).take(2).count() == 1
}

pub(super) async fn observe(
    c: &Connection,
    scope: RefreshTarget,
    revision: i64,
    items: &[DownloadItem],
    timestamp: i64,
) -> Result<()> {
    for item in items
        .iter()
        .filter(|item| terminal_failure(scope.media_type, item, items))
    {
        record(c, scope, revision, &item.hash, timestamp, false).await?;
    }
    Ok(())
}

async fn record(
    c: &Connection,
    scope: RefreshTarget,
    revision: i64,
    hash: &str,
    timestamp: i64,
    manual: bool,
) -> Result<u64> {
    Ok(c.execute(concat!("INSERT INTO download_failures(candidate_id,failed_at,manual,policy_revision,blocklisted,replacement)
            SELECT r.id,?1,?2,p.revision,coalesce(p.blocklist,1),CASE WHEN coalesce(p.retry,1)=1 THEN 'pending' ELSE 'disabled' END
            FROM tracked_downloads r JOIN providers v ON v.id=r.client_id AND v.revision=r.tracking_revision AND v.enabled=1 AND v.implementation ",reportable_sql!(),"
              AND (?2=1 OR v.implementation IN ('sabnzbd','nzbget','nzbvortex'))
            LEFT JOIN download_failure_policies p ON p.provider_id=r.client_id AND p.media_type=r.media_type
            WHERE r.status='observed' AND r.client_id=?3 AND r.tracking_revision=?4 AND r.media_type=?5 AND r.observed_hash=?6
              AND NOT EXISTS(SELECT 1 FROM download_failures WHERE candidate_id=r.id)
              AND NOT EXISTS(SELECT 1 FROM download_processing WHERE candidate_id=r.id)
              AND NOT EXISTS(SELECT 1 FROM downloaded_scan_commands WHERE candidate_id=r.id)"),
              params![timestamp,i64::from(manual),scope.provider_id.to_string(),revision,domain(scope.media_type),hash]).await?)
}

#[derive(Deserialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
pub struct MarkFailedInput {
    pub(crate) receipt_id: Uuid,
    pub(crate) provider_id: Uuid,
    pub(crate) provider_revision: i64,
    pub(crate) media_type: MediaDomain,
    pub(crate) target: MediaTarget,
    pub(crate) command_id: Uuid,
    #[serde(deserialize_with = "required_nullable")]
    pub(crate) policy_revision: Option<i64>,
    pub(crate) confirm: bool,
    // History explicitly blocklists and lets the user choose a search. Queue and V3 use policy.
    #[ts(optional)]
    pub(crate) history_search: Option<bool>,
}

async fn verified_observation(
    tx: &Connection,
    input: &MarkFailedInput,
    recovery: bool,
) -> Result<String> {
    let client = input.provider_id.to_string();
    let media = domain(input.media_type);
    let policy = read(tx, &client, media).await?;
    if input.policy_revision != policy.revision
        || input.provider_revision != policy.provider_revision
    {
        return Err(conflict());
    }
    let (movie, episode) = match (&input.target, input.media_type) {
        (MediaTarget::Movie(id), MediaDomain::Movies) => (Some(*id), None),
        (MediaTarget::Episode(id), MediaDomain::Tv) => (None, Some(*id)),
        _ => return Err(bad()),
    };
    // Require the same retained snapshot and permanent hash claim, including the
    // exact target. A stale click cannot act on a different queue observation.
    let row=tx.query("SELECT r.observed_hash,s.items_json,f.manual,(SELECT protocol FROM provider_implementations WHERE implementation=v.implementation) FROM tracked_downloads r
            JOIN providers v ON v.id=r.client_id AND v.enabled=1 AND v.revision=r.tracking_revision
            LEFT JOIN download_failures f ON f.candidate_id=r.id
            JOIN rss_hash_claims h ON h.candidate_id=r.id AND h.client_id=r.client_id
            JOIN download_refresh_snapshots s ON s.provider_id=r.client_id AND s.media_type=r.media_type AND s.provider_revision=r.tracking_revision
            LEFT JOIN rss_candidate_episodes e ON e.candidate_id=r.id
            WHERE r.id=? AND r.client_id=? AND r.tracking_revision=? AND r.media_type=? AND r.status='observed'
            AND r.movie_id IS ? AND e.episode_id IS ? AND s.command_id=?
            AND NOT EXISTS(SELECT 1 FROM downloaded_scan_commands WHERE candidate_id=r.id)
            AND NOT EXISTS(SELECT 1 FROM download_processing WHERE candidate_id=r.id)",
            params![input.receipt_id.to_string(),client,input.provider_revision,media,movie,episode,input.command_id.to_string()]).await?.next().await?.ok_or_else(conflict)?;
    let hash: String = row.get(0)?;
    let items: Vec<DownloadItem> =
        serde_json::from_str(&row.get::<String>(1)?).map_err(|_| bad())?;
    let mut matching = items.iter().filter(|i| i.hash == hash);
    let item = matching.next().ok_or_else(conflict)?;
    // A torrent can be bad, fake or dead in any state. An unfinished Usenet job settles by itself.
    let rejectable = row.get::<String>(3)? == "torrent"
        || item.completed && item.status == DownloadStatus::Completed;
    let valid = match (recovery, row.get::<Option<i64>>(2)?) {
        (false, None) | (true, Some(1)) => rejectable,
        (true, Some(0)) => terminal_failure(input.media_type, item, &items),
        _ => false,
    };
    if matching.next().is_some() || item.domain != input.media_type || !valid {
        return Err(conflict());
    }
    Ok(hash)
}

pub(super) async fn mark_failed(
    State(db): State<Arc<Database>>,
    input: std::result::Result<Json<MarkFailedInput>, JsonRejection>,
) -> Result<Json<Uuid>> {
    let input = input.map_err(|_| bad())?.0;
    mark_observed_failed(db, input).await.map(Json)
}

pub(crate) async fn mark_observed_failed(
    db: Arc<Database>,
    input: MarkFailedInput,
) -> Result<Uuid> {
    if !input.confirm {
        return Err(bad());
    }
    let c = connection(&db).await?;
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await?;
    let result = async {
        let hash = verified_observation(&tx, &input, false).await?;
        let scope = RefreshTarget {
            provider_id: input.provider_id,
            media_type: input.media_type,
        };
        if record(&tx, scope, input.provider_revision, &hash, now()?, true).await? != 1 {
            return Err(conflict());
        }
        if let Some(search) = input.history_search {
            tx.execute(
                "UPDATE download_failures SET blocklisted=1,replacement='disabled' WHERE candidate_id=?",
                [input.receipt_id.to_string()],
            )
            .await?;
            if search {
                settle(&tx, &input, FailureRecoveryAction::Retry).await?;
            }
        }
        Ok(input.receipt_id)
    }
    .await;
    finish(tx, result).await
}

/// Marks a historical native grabbed receipt as failed and blocklisted even
/// after the download has left the live download client or finished importing.
pub(crate) async fn mark_history_grab_failed(
    db: Arc<Database>,
    receipt_id: Uuid,
    media_type: MediaDomain,
) -> Result<Uuid> {
    let c = connection(&db).await?;
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await?;
    let result = async {
        let id = receipt_id.to_string();
        let media = domain(media_type);
        let exists = tx
            .query(
                "SELECT 1 FROM rss_candidates r
                 WHERE r.id=?1 AND r.media_type=?2 AND r.status='observed'
                 AND (EXISTS(SELECT 1 FROM download_failures f WHERE f.candidate_id=r.id)
                      OR EXISTS(SELECT 1 FROM rss_hash_claims h WHERE h.candidate_id=r.id AND h.client_id=r.client_id))",
                params![id.clone(), media],
            )
            .await?
            .next()
            .await?
            .is_some();
        if !exists {
            return Err(Error(StatusCode::NOT_FOUND, "history_not_found"));
        }
        let timestamp = now()?;
        if let Some(row) = tx
            .query(
                "SELECT blocklisted,allowed_at,imported_operation FROM download_failures WHERE candidate_id=?",
                [id.clone()],
            )
            .await?
            .next()
            .await?
        {
            let blocklisted = row.get::<i64>(0)? == 1;
            let allowed_at: Option<i64> = row.get(1)?;
            let imported_op: Option<String> = row.get(2)?;
            if blocklisted && allowed_at.is_none() && imported_op.is_none() {
                return Err(conflict());
            }
            tx.execute(
                "UPDATE download_failures
                 SET failed_at=?1,manual=1,blocklisted=1,allowed_at=NULL,imported_operation=NULL,vanished=0
                 WHERE candidate_id=?2",
                params![timestamp, id],
            )
            .await?;
            return Ok(receipt_id);
        }
        let busy = tx
            .query(
                concat!(
                    "SELECT 1 FROM rss_candidates r WHERE r.id=?1 AND (
                     EXISTS(SELECT 1 FROM download_processing p WHERE p.candidate_id=r.id AND p.status IN ('queued','checking','importing'))
                     OR ",
                    scan_busy_sql!("r.id"),
                    ")"
                ),
                [id.clone()],
            )
            .await?
            .next()
            .await?
            .is_some();
        if busy {
            return Err(conflict());
        }
        let inserted = tx
            .execute(
                "INSERT INTO download_failures(candidate_id,failed_at,manual,policy_revision,blocklisted,replacement)
                 SELECT r.id,?1,1,p.revision,1,'disabled'
                 FROM rss_candidates r
                 LEFT JOIN download_failure_policies p ON p.provider_id=r.client_id AND p.media_type=r.media_type
                 WHERE r.id=?2 AND r.media_type=?3 AND r.status='observed'",
                params![timestamp, id, media],
            )
            .await?;
        if inserted != 1 {
            return Err(conflict());
        }
        Ok(receipt_id)
    }
    .await;
    finish(tx, result).await
}

/// Marks a snapshot-imported `grabbed` history record as failed and adds it to
/// the blocklist.
pub(crate) async fn mark_snapshot_grab_failed(
    db: Arc<Database>,
    application: &str,
    fingerprint: &str,
    source_id: i64,
    media_type: MediaDomain,
) -> Result<Uuid> {
    let c = connection(&db).await?;
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await?;
    let result = async {
        let Some(row) = tx
            .query(
                "SELECT e.episode_id,ep.series_id,e.movie_id,e.source_title,e.download_id,
                        e.quality_id,e.quality_revision_json,e.languages_json
                 FROM snapshot_history_events e
                 LEFT JOIN episodes ep ON ep.id=e.episode_id
                 WHERE e.application=?1 AND e.fingerprint=?2 AND e.source_id=?3 AND e.event_type='grabbed'
                 AND (ep.id IS NOT NULL OR EXISTS(SELECT 1 FROM movies m WHERE m.id=e.movie_id))",
                params![application, fingerprint, source_id],
            )
            .await?
            .next()
            .await?
        else {
            return Err(Error(StatusCode::NOT_FOUND, "history_not_found"));
        };
        let episode_id: Option<i64> = row.get(0)?;
        let series_id: Option<i64> = row.get(1)?;
        let movie_id: Option<i64> = row.get(2)?;
        let source_title = row
            .get::<Option<String>>(3)?
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "Unknown release".to_owned());
        let download_id: Option<String> = row.get(4)?;
        let quality_id: Option<i64> = row.get(5)?;
        let quality_revision_json: Option<String> = row.get(6)?;
        let languages_json: Option<String> = row.get(7)?;
        drop(row);

        let timestamp = now()?;
        if let Some(existing) = tx
            .query(
                "SELECT id,allowed_at FROM snapshot_history_failures
                 WHERE application=?1 AND fingerprint=?2 AND source_id=?3",
                params![application, fingerprint, source_id],
            )
            .await?
            .next()
            .await?
        {
            let existing_id = Uuid::parse_str(&existing.get::<String>(0)?).map_err(|_| bad())?;
            let allowed_at: Option<i64> = existing.get(1)?;
            if allowed_at.is_none() {
                return Err(conflict());
            }
            tx.execute(
                "UPDATE snapshot_history_failures SET failed_at=?1,allowed_at=NULL
                 WHERE application=?2 AND fingerprint=?3 AND source_id=?4",
                params![timestamp, application, fingerprint, source_id],
            )
            .await?;
            return Ok(existing_id);
        }
        let id = Uuid::new_v4();
        tx.execute(
            "INSERT INTO snapshot_history_failures(
                id,application,fingerprint,source_id,media_type,series_id,episode_id,movie_id,
                failed_at,source_title,download_id,quality_id,quality_revision_json,languages_json
             ) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14)",
            params![
                id.to_string(),
                application,
                fingerprint,
                source_id,
                domain(media_type),
                series_id,
                episode_id,
                movie_id,
                timestamp,
                source_title,
                download_id,
                quality_id,
                quality_revision_json,
                languages_json,
            ],
        )
        .await?;
        Ok(id)
    }
    .await;
    finish(tx, result).await
}

// Check before admission and again before dispatch. The ordinary RSS decision
// still evaluates every fetched release against current quality, delay and tags.
pub(super) async fn eligible(c: &Connection, target: &MediaTarget, timestamp: i64) -> Result<bool> {
    match target {
        MediaTarget::Episode(id) => Ok(c
            .query(
                "SELECT 1 FROM episodes e JOIN series s ON s.id=e.series_id
             WHERE e.id=? AND e.monitored=1 AND s.monitored=1",
                [*id],
            )
            .await?
            .next()
            .await?
            .is_some()),
        MediaTarget::Movie(id) => {
            let Some(row)=c.query(
                "SELECT l.minimum_availability,d.in_cinemas,d.digital_release,d.physical_release,coalesce(p.availability_delay_days,0)
                 FROM movies m JOIN movie_metadata d ON d.id=m.metadata_id
                 LEFT JOIN library_settings l ON l.movie_id=m.id AND l.media_type='movies'
                 LEFT JOIN release_delay_policies p ON p.media_type='movies'
                 WHERE m.id=? AND m.monitored=1",[*id]
            ).await?.next().await? else{return Ok(false)};
            Ok(crate::search::movie_available(
                &crate::search::MovieReleaseFacts {
                    minimum: row.get::<Option<String>>(0)?.as_deref(),
                    cinema: row.get::<Option<String>>(1)?.as_deref(),
                    digital: row.get::<Option<String>>(2)?.as_deref(),
                    physical: row.get::<Option<String>>(3)?.as_deref(),
                },
                timestamp,
                row.get(4)?,
            ))
        }
    }
}

/// Failures of one episode or movie within a day that are followed by another automatic download, from
/// a replacement search or from RSS. An indexer that keeps offering broken releases must not use up
/// the connection or the account. It has a limit of its own, so that it cannot stop the others. A pack
/// counts once for each of its episodes, and is refused when one of them has reached the limit. A user
/// can still ask for another.
const DAILY_FAILURES: i64 = 5;
const DAY_SECONDS: i64 = 24 * 60 * 60;
pub(super) async fn within_limit(
    c: &Connection,
    indexer: Uuid,
    movie: Option<i64>,
    episodes: &[i64],
    timestamp: i64,
) -> Result<bool> {
    let failed: i64 = c
        .query(
            "SELECT max((SELECT count(*) FROM download_failures f JOIN tracked_downloads r ON r.id=f.candidate_id WHERE f.recovery_action IS NULL AND f.failed_at>?1 AND r.indexer_id=?4 AND r.movie_id=?2),
               coalesce((SELECT max(failed) FROM (SELECT count(*) AS failed FROM download_failures f JOIN tracked_downloads r ON r.id=f.candidate_id JOIN rss_candidate_episodes e ON e.candidate_id=f.candidate_id WHERE f.recovery_action IS NULL AND f.failed_at>?1 AND r.indexer_id=?4 AND e.episode_id IN (SELECT value FROM json_each(?3)) GROUP BY e.episode_id)),0))",
            params![
                timestamp - DAY_SECONDS,
                movie,
                serde_json::to_string(episodes).map_err(|_| bad())?,
                indexer.to_string()
            ],
        )
        .await?
        .next()
        .await?
        .ok_or_else(bad)?
        .get(0)?;
    Ok(failed <= DAILY_FAILURES)
}
/// Whether `command` is an automatic replacement search and `target` has used up its limit. A search
/// that a user asked for has no limit.
pub(super) async fn replacement_exhausted(
    c: &Connection,
    command: Uuid,
    indexer: Uuid,
    target: &crate::search::ReleaseTarget,
    timestamp: i64,
) -> Result<bool> {
    let automatic = c
        .query(
            "SELECT 1 FROM download_failure_searches x JOIN download_failures f ON f.candidate_id=x.candidate_id
             WHERE x.command_id=?1 AND f.recovery_action IS NULL",
            [command.to_string()],
        )
        .await?
        .next()
        .await?
        .is_some();
    if !automatic {
        return Ok(false);
    }
    let (movie, episodes) = match target {
        crate::search::ReleaseTarget::Movies { movie_id } => (Some(*movie_id), &[][..]),
        crate::search::ReleaseTarget::Tv { episode_ids, .. } => (None, episode_ids.as_slice()),
    };
    Ok(!within_limit(c, indexer, movie, episodes, timestamp).await?)
}

// One local admission per claim transaction, leaving half the pool for ordinary work.
// No downloads or network calls run under this lock.
//
// Each episode of a failed pack gets its own search, because no search covers a season. The first
// one that finds another pack takes the target, and the others then find it taken.
pub(super) async fn admit(c: &Connection, timestamp: i64) -> Result<()> {
    let Some(row)=c.query("SELECT f.candidate_id,r.indexer_id,r.indexer_revision,r.client_id,r.tracking_revision,r.movie_id,
        (coalesce(p.retry,1)=1 AND p.revision IS f.policy_revision AND (r.search_result_id IS NULL OR i.digest IS NOT NULL)
         AND (SELECT CASE WHEN EXISTS(SELECT 1 FROM search_results sr JOIN search_commands sc ON sc.id=sr.command_id
                        WHERE sr.id=r.search_result_id AND sc.mode='interactive')
                   THEN retry_interactive ELSE retry_failed END
              FROM completed_download_handling_settings WHERE media_type=r.media_type)=1) IS TRUE
        FROM download_failures f JOIN tracked_downloads r ON r.id=f.candidate_id
        LEFT JOIN download_failure_policies p ON p.provider_id=r.client_id AND p.media_type=r.media_type
        LEFT JOIN search_release_identities i ON i.candidate_id=r.id
        WHERE f.replacement='pending' ORDER BY f.failed_at,f.candidate_id LIMIT 1",()).await?.next().await? else{return Ok(())};
    let receipt: String = row.get(0)?;
    let movie: Option<i64> = row.get(5)?;
    let media_type = if movie.is_some() {
        MediaDomain::Movies
    } else {
        MediaDomain::Tv
    };
    let source = rss::RssTarget {
        media_type,
        indexer_id: Uuid::parse_str(&row.get::<String>(1)?).map_err(|_| bad())?,
        indexer_revision: row.get(2)?,
        selection_kind: rss::SelectionKind::Explicit,
        client_id: Some(Uuid::parse_str(&row.get::<String>(3)?).map_err(|_| bad())?),
        client_revision: row.get(4)?,
    };
    let mut wanted = Vec::new();
    if row.get::<bool>(6)? && rss::valid_target(c, source, IndexerOperation::Automatic).await? {
        for target in failed_targets(c, &receipt, movie).await? {
            let (movie, episode) = match &target {
                MediaTarget::Movie(id) => (Some(*id), None),
                MediaTarget::Episode(id) => (None, Some(*id)),
            };
            if eligible(c, &target, timestamp).await?
                && within_limit(c, source.indexer_id, movie, episode.as_slice(), timestamp).await?
            {
                wanted.push(target);
            }
        }
    }
    if wanted.is_empty() {
        c.execute(
            "UPDATE download_failures SET replacement='skipped' WHERE candidate_id=?",
            [receipt],
        )
        .await?;
        return Ok(());
    }
    if command_capacity(c).await? + wanted.len() as i64 > MAX_COMMANDS / 2 {
        return Ok(());
    }
    let first = search_all(c, &receipt, &wanted, source, timestamp).await?;
    c.execute(
        "UPDATE download_failures SET replacement='admitted',command_id=? WHERE candidate_id=?",
        params![first, receipt],
    )
    .await?;
    Ok(())
}
/// Starts a search for each target of a failed download and returns the first. Each is tied to the
/// failure, so that later changes to its policy or targets still stop it.
async fn search_all(
    c: &Connection,
    receipt: &str,
    targets: &[MediaTarget],
    source: rss::RssTarget,
    timestamp: i64,
) -> Result<Option<String>> {
    let mut first = None;
    for target in targets {
        let id = insert_replacement(c, target, source, timestamp)
            .await?
            .to_string();
        c.execute(
            "INSERT INTO download_failure_searches(command_id,candidate_id) VALUES(?,?)",
            params![id.clone(), receipt],
        )
        .await?;
        first.get_or_insert(id);
    }
    Ok(first)
}
/// Whether `recover_failure` would start a search now, so that the queue only offers one that can.
pub(super) async fn can_replace(
    c: &Connection,
    receipt: &str,
    target: &MediaTarget,
    client: RefreshTarget,
    client_revision: i64,
    timestamp: i64,
) -> Result<bool> {
    let Some(row) = c
        .query(
            "SELECT r.indexer_id,r.indexer_revision FROM tracked_downloads r
             LEFT JOIN search_release_identities i ON i.candidate_id=r.id
             WHERE r.id=? AND (r.search_result_id IS NULL OR i.digest IS NOT NULL)",
            [receipt],
        )
        .await?
        .next()
        .await?
    else {
        return Ok(false);
    };
    let source = rss::RssTarget {
        media_type: client.media_type,
        indexer_id: Uuid::parse_str(&row.get::<String>(0)?).map_err(|_| bad())?,
        indexer_revision: row.get(1)?,
        selection_kind: rss::SelectionKind::Explicit,
        client_id: Some(client.provider_id),
        client_revision: Some(client_revision),
    };
    Ok(
        rss::valid_target(c, source, IndexerOperation::Automatic).await?
            && !replaceable(c, receipt, target, timestamp).await?.is_empty(),
    )
}
/// What a user can have searched for again: a pack is offered while one of its episodes qualifies.
async fn replaceable(
    c: &Connection,
    receipt: &str,
    target: &MediaTarget,
    timestamp: i64,
) -> Result<Vec<MediaTarget>> {
    let movie = match target {
        MediaTarget::Movie(id) => Some(*id),
        MediaTarget::Episode(_) => None,
    };
    let mut wanted = Vec::new();
    for target in failed_targets(c, receipt, movie).await? {
        if eligible(c, &target, timestamp).await? {
            wanted.push(target);
        }
    }
    Ok(wanted)
}
/// The most episodes of one failed pack that are searched for. RSS still finds the others.
const MAX_REPLACEMENT_SEARCHES: i64 = 100;
async fn failed_targets(
    c: &Connection,
    receipt: &str,
    movie: Option<i64>,
) -> Result<Vec<MediaTarget>> {
    if let Some(id) = movie {
        return Ok(vec![MediaTarget::Movie(id)]);
    }
    let mut rows = c
        .query(
            // What the pack's own scan imported before it was given up needs no replacement.
            "SELECT e.episode_id FROM rss_candidate_episodes e WHERE e.candidate_id=?1 AND NOT EXISTS(
               SELECT 1 FROM downloaded_scan_coverage v JOIN downloaded_scan_commands s ON s.id=v.command_id
               WHERE s.candidate_id=?1 AND v.episode_id=e.episode_id AND v.credited_operation_id IS NOT NULL)
             ORDER BY e.episode_id LIMIT ?2",
            params![receipt, MAX_REPLACEMENT_SEARCHES],
        )
        .await?;
    let mut targets = Vec::new();
    while let Some(row) = rows.next().await? {
        targets.push(MediaTarget::Episode(row.get(0)?));
    }
    Ok(targets)
}

async fn insert_replacement(
    c: &Connection,
    target: &MediaTarget,
    source: rss::RssTarget,
    timestamp: i64,
) -> Result<Uuid> {
    let id = Uuid::new_v4();
    let captured = search::identity(c, target).await?;
    search::insert(
        c,
        id,
        search::SearchMode::Automatic,
        target,
        &captured,
        source,
        CommandPriority::Normal,
        timestamp,
        None,
    )
    .await?;
    Ok(id)
}

#[derive(Deserialize, ts_rs::TS)]
#[serde(rename_all = "snake_case")]
pub enum FailureRecoveryAction {
    Retry,
    Release,
}

#[derive(Deserialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
pub struct FailureRecoveryInput {
    receipt: MarkFailedInput,
    action: FailureRecoveryAction,
}

pub(super) async fn recover_failure(
    State(db): State<Arc<Database>>,
    body: std::result::Result<Json<FailureRecoveryInput>, JsonRejection>,
) -> Result<Json<Uuid>> {
    let FailureRecoveryInput { receipt, action } = body.map_err(|_| bad())?.0;
    if !receipt.confirm {
        return Err(bad());
    }
    let c = connection(&db).await?;
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await?;
    let result = async {
        verified_observation(&tx, &receipt, true).await?;
        settle(&tx, &receipt, action).await?;
        Ok(Json(receipt.receipt_id))
    }
    .await;
    finish(tx, result).await
}

/// Decide once what happens to the target of a failed download.
async fn settle(
    tx: &Connection,
    receipt: &MarkFailedInput,
    action: FailureRecoveryAction,
) -> Result<()> {
    let key = receipt.receipt_id.to_string();
    let row=tx.query("SELECT r.indexer_id,r.indexer_revision,
            (r.search_result_id IS NULL OR i.digest IS NOT NULL)
            FROM download_failures f JOIN tracked_downloads r ON r.id=f.candidate_id
            LEFT JOIN search_release_identities i ON i.candidate_id=r.id
            WHERE f.candidate_id=? AND f.replacement IN ('disabled','skipped') AND f.recovery_action IS NULL",
            [key.clone()]).await?.next().await?.ok_or_else(conflict)?;
    if !row.get::<bool>(2)? {
        return Err(Error(
            StatusCode::CONFLICT,
            "failed_release_identity_unknown",
        ));
    }
    let timestamp = now()?;
    let (choice, state, command) = match action {
        FailureRecoveryAction::Release => ("release", "released", None),
        FailureRecoveryAction::Retry => {
            let source = rss::RssTarget {
                media_type: receipt.media_type,
                indexer_id: Uuid::parse_str(&row.get::<String>(0)?).map_err(|_| bad())?,
                indexer_revision: row.get(1)?,
                selection_kind: rss::SelectionKind::Explicit,
                client_id: Some(receipt.provider_id),
                client_revision: Some(receipt.provider_revision),
            };
            let wanted = replaceable(tx, &key, &receipt.target, timestamp).await?;
            if wanted.is_empty()
                || !rss::valid_target(tx, source, IndexerOperation::Automatic).await?
            {
                return Err(Error(StatusCode::CONFLICT, "replacement_unavailable"));
            }
            if command_capacity(tx).await? + wanted.len() as i64 > MAX_COMMANDS {
                return Err(Error(StatusCode::TOO_MANY_REQUESTS, "command_limit"));
            }
            (
                "retry",
                "admitted",
                search_all(tx, &key, &wanted, source, timestamp).await?,
            )
        }
    };
    if tx.execute("UPDATE download_failures SET replacement=?,command_id=?,recovery_action=?,recovery_at=?,recovery_policy_revision=?
            WHERE candidate_id=? AND replacement IN ('disabled','skipped') AND recovery_action IS NULL",
            params![state,command,choice,timestamp,receipt.policy_revision,key]).await?!=1{return Err(conflict())}
    Ok(())
}

/// Downloads that hold a title and are not being imported.
macro_rules! waiting_sql {
    () => {
        concat!("r.status='observed'
           AND NOT EXISTS(SELECT 1 FROM download_failures f WHERE f.candidate_id=r.id)
           AND NOT EXISTS(SELECT 1 FROM download_processing p WHERE p.candidate_id=r.id AND p.status NOT IN ('blocked','cancelled'))
           AND NOT EXISTS(SELECT 1 FROM rss_candidate_imports i WHERE i.candidate_id=r.id)
           AND NOT EXISTS(SELECT 1 FROM downloaded_scan_complete_coverage v WHERE v.candidate_id=r.id)
           AND NOT EXISTS(SELECT 1 FROM manual_import_complete_coverage v WHERE v.candidate_id=r.id)
           AND NOT ", scan_busy_sql!("r.id"))
    };
}

/// How many downloads an edit or removal of the client affects.
pub(crate) async fn waiting(c: &Connection, client: &str) -> libsql::Result<i64> {
    c.query(
        concat!(
            "SELECT count(*) FROM rss_candidates r WHERE r.client_id=? AND (r.status='needs_attention' OR ",
            waiting_sql!(),
            ")"
        ),
        [client],
    )
    .await?
    .next()
    .await?
    .map_or(Ok(0), |row| row.get(0))
}

/// Release the titles of every waiting download of a client that is removed, or that now points
/// to another server.
pub(crate) async fn release_client(
    c: &Connection,
    client: &str,
    media: Option<&str>,
) -> std::result::Result<(), StatusCode> {
    let work = async {
        let mut rows = c
            .query(
                // An import that is only queued has not started, and its client is gone.
                &concat!(
                    "SELECT r.id FROM rss_candidates r WHERE r.client_id=?1 AND (?2 IS NULL OR r.media_type=?2) AND ",
                    waiting_sql!()
                )
                .replace("('blocked','cancelled')", "('queued','blocked','cancelled')"),
                params![client, media],
            )
            .await?;
        let mut receipts = vec![];
        while let Some(row) = rows.next().await? {
            receipts.push(row.get::<String>(0)?);
        }
        drop(rows);
        let mut released = 0;
        for receipt in receipts {
            released += usize::from(give_up(c, &receipt, GivenUp::Vanished).await?);
        }
        let mut rows = c
            .query(
                "SELECT id FROM rss_candidates WHERE client_id=?1 AND (?2 IS NULL OR media_type=?2) AND status='needs_attention'",
                params![client, media],
            )
            .await?;
        let mut uncertain = vec![];
        while let Some(row) = rows.next().await? {
            uncertain.push(row.get::<String>(0)?);
        }
        drop(rows);
        for receipt in uncertain {
            rss::release_uncertain(c, &receipt).await?;
            released += 1;
        }
        if released > 0 {
            eprintln!(
                "{}",
                serde_json::json!({"level":"INFO","event":"client_downloads_released","provider_id":client,"count":released})
            );
        }
        Ok::<_, Error>(())
    };
    work.await.map_err(|error| error.0)
}

/// Release what an import or a grab still owned when its client was removed. Nothing refreshes that
/// client any more, so nobody else would.
pub(super) async fn release_orphans(db: &Database) -> Result<()> {
    let c = connection(db).await?;
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await?;
    let outcome = async {
        let mut rows = tx
            .query(
                &concat!(
                    "SELECT DISTINCT r.client_id,r.media_type FROM rss_candidates r
                     WHERE r.client_id IS NOT NULL AND r.status IN ('observed','needs_attention')
                       AND NOT EXISTS(SELECT 1 FROM provider_scopes s WHERE s.provider_id=r.client_id AND s.media_type=r.media_type)
                       AND (r.status='needs_attention' OR (",
                    waiting_sql!(),
                    "))"
                )
                .replace("('blocked','cancelled')", "('queued','blocked','cancelled')"),
                (),
            )
            .await?;
        let mut clients = vec![];
        while let Some(row) = rows.next().await? {
            clients.push((row.get::<String>(0)?, row.get::<String>(1)?));
        }
        drop(rows);
        for (client, media) in clients {
            release_client(&tx, &client, Some(&media))
                .await
                .map_err(|status| Error(status, "downloads_not_released"))?;
        }
        Ok(())
    }
    .await;
    finish(tx, outcome).await
}

/// Listings in a row, and seconds, that a download must be missing before it is given up. A client
/// that is starting can answer with a part of its jobs.
const VANISHED_REFRESHES: i64 = 3;
const VANISHED_SECONDS: i64 = 600;

/// Release the episode or movie of downloads that someone deleted in the client. Imports that
/// have started keep theirs.
pub(super) async fn release_vanished(
    c: &Connection,
    scope: RefreshTarget,
    listing: &crate::providers::Listing,
    timestamp: i64,
) -> Result<()> {
    let listed: Vec<_> = listing
        .items
        .iter()
        .map(|item| item.hash.as_str())
        .collect();
    let listed = serde_json::to_string(&listed).map_err(|_| bad())?;
    let client = scope.provider_id.to_string();
    let media = domain(scope.media_type);
    c.execute(
        "DELETE FROM download_absences WHERE candidate_id IN (SELECT r.id FROM tracked_downloads r JOIN providers v ON v.id=r.client_id AND v.revision=r.tracking_revision
         WHERE r.client_id=?1 AND r.media_type=?2 AND r.observed_hash IN (SELECT value FROM json_each(?3)))",
        params![client.clone(), media, listed.clone()],
    )
    .await?;
    if !listing.complete {
        return Ok(());
    }
    c.execute(
        concat!(
            "INSERT INTO download_absences(candidate_id,missing_since,refreshes)
         SELECT r.id,?1,1 FROM tracked_downloads r JOIN providers v ON v.id=r.client_id
         WHERE r.client_id=?2 AND r.media_type=?3
           AND (r.tracking_revision!=v.revision OR r.observed_hash NOT IN (SELECT value FROM json_each(?4))) AND ",
            waiting_sql!(),
            " ON CONFLICT(candidate_id) DO UPDATE SET refreshes=refreshes+1"
        ),
        params![timestamp, client.clone(), media, listed],
    )
    .await?;
    let mut rows = c
        .query(
            "SELECT a.candidate_id FROM download_absences a JOIN rss_candidates r ON r.id=a.candidate_id
             WHERE r.client_id=? AND r.media_type=? AND a.refreshes>=? AND a.missing_since<=?",
            params![client, media, VANISHED_REFRESHES, timestamp - VANISHED_SECONDS],
        )
        .await?;
    let mut gone = vec![];
    while let Some(row) = rows.next().await? {
        gone.push(row.get::<String>(0)?);
    }
    drop(rows);
    for receipt in gone {
        c.execute(
            "DELETE FROM download_absences WHERE candidate_id=?",
            [receipt.as_str()],
        )
        .await?;
        if give_up(c, &receipt, GivenUp::Vanished).await? {
            eprintln!(
                "{}",
                serde_json::json!({"level":"INFO","event":"vanished_download_released","receipt_id":receipt,"provider_id":scope.provider_id})
            );
        }
    }
    Ok(())
}

/// Why a download ends without an import.
#[derive(Clone, Copy)]
pub(super) enum GivenUp<'a> {
    /// The user removed or rejected it. The release stays available unless `blocklist` is set.
    Removed { blocklist: bool, search: bool },
    /// The client does not list it any more. Nobody judged the release.
    Vanished,
    /// Its file reached the library through this other import operation.
    Imported(&'a str),
}

/// Whether an imported file came from a download: a folder or the file itself has its name.
fn from_download(source: &str, names: &[&str]) -> bool {
    let mut parts = source.split('/').rev();
    let file = parts.next().unwrap_or("");
    let stem = file.rsplit_once('.').map_or(file, |(stem, _)| stem);
    names.iter().any(|name| {
        !name.is_empty()
            && (file == *name || stem == *name || source.split('/').any(|part| part == *name))
    })
}

/// Release downloads whose files were imported outside their own processing, by hand or by a
/// folder scan. Each of their episodes must have such an import, newer than the download.
pub(super) async fn release_imported(
    c: &Connection,
    scope: RefreshTarget,
    items: &[DownloadItem],
) -> Result<()> {
    let mut rows = c
        .query(
            concat!("SELECT r.id,r.title,r.observed_hash,coalesce(e.episode_id,0),h.source,h.operation_id
             FROM rss_candidates r LEFT JOIN rss_candidate_episodes e ON e.candidate_id=r.id
             LEFT JOIN import_history h ON h.imported_at>=datetime(r.created_at,'unixepoch')
               AND (h.movie_id=r.movie_id OR h.episode_id=e.episode_id OR h.operation_id IN (
                 SELECT operation_id FROM import_history_episodes WHERE episode_id=e.episode_id))
               AND NOT EXISTS(SELECT 1 FROM rss_candidate_imports o WHERE o.operation_id=h.operation_id)
             WHERE r.status='observed' AND r.client_id=? AND r.media_type=?
               AND NOT EXISTS(SELECT 1 FROM download_failures f WHERE f.candidate_id=r.id)
               AND NOT EXISTS(SELECT 1 FROM download_processing p WHERE p.candidate_id=r.id AND p.status NOT IN ('blocked','cancelled'))
               AND NOT EXISTS(SELECT 1 FROM rss_candidate_imports i WHERE i.candidate_id=r.id)
               AND NOT ", scan_busy_sql!("r.id"), "
             ORDER BY r.id"),
            params![scope.provider_id.to_string(), domain(scope.media_type)],
        )
        .await?;
    // Per receipt, each episode with the import that covered it.
    let mut found =
        std::collections::BTreeMap::<String, std::collections::BTreeMap<i64, Option<String>>>::new(
        );
    while let Some(row) = rows.next().await? {
        let covered = found
            .entry(row.get(0)?)
            .or_default()
            .entry(row.get(3)?)
            .or_default();
        let (Some(source), Some(operation)) =
            (row.get::<Option<String>>(4)?, row.get::<Option<String>>(5)?)
        else {
            continue;
        };
        let (title, hash) = (row.get::<String>(1)?, row.get::<Option<String>>(2)?);
        let job = items
            .iter()
            .find(|item| Some(&item.hash) == hash.as_ref())
            .map_or("", |item| item.name.as_str());
        if from_download(&source, &[&title, job]) {
            *covered = Some(operation);
        }
    }
    drop(rows);
    for (receipt, episodes) in found {
        let mut operations: Vec<_> = episodes.into_values().collect();
        if operations.iter().all(Option::is_some)
            && let Some(Some(operation)) = operations.pop()
        {
            give_up(c, &receipt, GivenUp::Imported(&operation)).await?;
        }
    }
    Ok(())
}

/// Let a removed download that was released without a search have one after all. `give_up` decides
/// again, and releases it once more when nothing can be searched for.
pub(super) async fn reconsider(c: &Connection, receipt: &str) -> Result<()> {
    c.execute(
        "UPDATE download_failures SET replacement='skipped',recovery_action=NULL,recovery_at=NULL,recovery_policy_revision=NULL
         WHERE candidate_id=? AND recovery_action='release'",
        [receipt],
    )
    .await?;
    Ok(())
}

/// Record a download that will not be imported any further, and free its target. Returns false, and
/// changes nothing, while an import owns it.
pub(super) async fn give_up(c: &Connection, receipt: &str, reason: GivenUp<'_>) -> Result<bool> {
    let (vanished, blocklist, search) = match reason {
        GivenUp::Removed { blocklist, search } => (false, blocklist, search),
        GivenUp::Vanished => (true, false, false),
        GivenUp::Imported(_) => (false, false, false),
    };
    let imported = match reason {
        GivenUp::Imported(operation) => Some(operation),
        _ => None,
    };
    let id = Uuid::parse_str(receipt).map_err(|_| bad())?;
    if !processing::abandon(c, id).await? {
        return Ok(false);
    }
    c.execute(
        concat!("INSERT INTO download_failures(candidate_id,failed_at,manual,blocklisted,replacement,allowed_at,vanished,imported_operation)
         SELECT r.id,?1,?5 IS NULL AND ?4=0,?2,'disabled',CASE ?2 WHEN 0 THEN ?1 END,?4,?5 FROM rss_candidates r
         WHERE r.id=?3 AND r.status='observed'
           AND NOT EXISTS(SELECT 1 FROM rss_candidate_imports WHERE candidate_id=r.id)
           AND NOT ", scan_busy_sql!("r.id"), "
         ON CONFLICT(candidate_id) DO UPDATE SET blocklisted=max(blocklisted,excluded.blocklisted),
           allowed_at=CASE excluded.blocklisted WHEN 1 THEN NULL ELSE allowed_at END
         WHERE download_failures.imported_operation IS NULL"),
        params![
            now()?,
            i64::from(blocklist),
            receipt,
            i64::from(vanished),
            imported
        ],
    )
    .await?;
    // An imported download has no failure, and a replacement that was already asked for goes on.
    let Some(row) = c
        .query(
            "SELECT r.client_id,coalesce((SELECT revision FROM providers WHERE id=r.client_id),r.client_revision),r.media_type,r.movie_id,
               (SELECT min(episode_id) FROM rss_candidate_episodes WHERE candidate_id=r.id),p.revision
             FROM download_failures f JOIN rss_candidates r ON r.id=f.candidate_id
             LEFT JOIN download_failure_policies p ON p.provider_id=r.client_id AND p.media_type=r.media_type
             WHERE f.candidate_id=? AND f.replacement IN ('disabled','skipped') AND f.recovery_action IS NULL",
            [receipt],
        )
        .await?
        .next()
        .await?
    else {
        return Ok(true);
    };
    let (media_type, target) = match (row.get::<Option<i64>>(3)?, row.get::<Option<i64>>(4)?) {
        (Some(id), None) => (MediaDomain::Movies, MediaTarget::Movie(id)),
        (None, Some(id)) => (MediaDomain::Tv, MediaTarget::Episode(id)),
        _ => return Err(bad()),
    };
    let input = MarkFailedInput {
        receipt_id: id,
        provider_id: Uuid::parse_str(&row.get::<String>(0)?).map_err(|_| bad())?,
        provider_revision: row.get(1)?,
        media_type,
        target,
        command_id: Uuid::nil(),
        policy_revision: row.get(5)?,
        confirm: true,
        history_search: None,
    };
    if search {
        match settle(c, &input, FailureRecoveryAction::Retry).await {
            // The title is not wanted any more, or its indexer changed. Free it all the same.
            Err(Error(StatusCode::CONFLICT | StatusCode::TOO_MANY_REQUESTS, code)) => {
                eprintln!(
                    "{}",
                    serde_json::json!({"level":"WARN","event":"replacement_search_skipped","receipt_id":receipt,"reason":code})
                );
            }
            result => return result.map(|()| true),
        }
    }
    c.execute(
        "UPDATE download_failures SET replacement='released',recovery_action='release',recovery_at=?,recovery_policy_revision=? WHERE candidate_id=?",
        params![now()?, input.policy_revision, receipt],
    )
    .await?;
    Ok(true)
}

#[derive(Serialize, ts_rs::TS)]
pub struct DownloadFailure {
    receipt_id: String,
    failed_at: i64,
    manual: bool,
    provider_revision: i64,
    snapshot_command_id: Option<String>,
    recovery_action: Option<String>,
    recovery_at: Option<i64>,
    target: MediaTarget,
    target_name: Option<names::TargetName>,
    title: String,
    blocklisted: bool,
    /// Searches may take this release again.
    allowed: bool,
    /// The client stopped listing the job. Nothing says that it failed.
    vanished: bool,
    /// Its file was imported by hand or by a folder scan.
    imported: bool,
    replacement: String,
    command_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Page {
    #[serde(default)]
    offset: u32,
}

pub(super) async fn list(
    State(db): State<Arc<Database>>,
    Path((id, m)): Path<(String, String)>,
    q: std::result::Result<Query<Page>, QueryRejection>,
) -> Result<Json<ApiPage<DownloadFailure>>> {
    const LIMIT: u16 = 25;
    let offset = q.map_err(|_| bad())?.0.offset;
    if offset > 10000 || Uuid::parse_str(&id).is_err() || MediaDomain::parse(&m).is_err() {
        return Err(bad());
    }
    let c = connection(&db).await?;
    let tx = c
        .transaction_with_behavior(TransactionBehavior::ReadOnly)
        .await?;
    let result=async{
        let source="download_failures f JOIN tracked_downloads r ON r.id=f.candidate_id LEFT JOIN rss_candidate_episodes e ON e.candidate_id=r.id LEFT JOIN download_refresh_snapshots s ON s.provider_id=r.client_id AND s.provider_revision=r.tracking_revision AND s.media_type=r.media_type WHERE r.client_id=? AND r.media_type=?";
        let total=tx.query(&format!("SELECT count(*) FROM {source}"),params![id.clone(),m.clone()]).await?.next().await?.ok_or_else(bad)?.get(0)?;
        let name=names::target_name_sql!("r.movie_id","=e.episode_id");
        let mut rows=tx.query(&format!("SELECT f.candidate_id,f.failed_at,r.movie_id,e.episode_id,r.title,f.blocklisted,f.replacement,f.command_id,f.manual,r.tracking_revision,s.command_id,f.recovery_action,f.recovery_at,f.allowed_at IS NOT NULL,f.vanished,f.imported_operation IS NOT NULL,{name} FROM {source} ORDER BY f.failed_at DESC,f.candidate_id LIMIT ? OFFSET ?"),params![id,m,i64::from(LIMIT),i64::from(offset)]).await?;
        let mut items=Vec::new();
        while let Some(row)=rows.next().await?{
            let target=match row.get::<Option<i64>>(2)?{
                Some(id)=>MediaTarget::Movie(id),
                None=>MediaTarget::Episode(row.get(3)?),
            };
            items.push(DownloadFailure{receipt_id:row.get(0)?,failed_at:row.get(1)?,target,title:row.get(4)?,blocklisted:row.get(5)?,replacement:row.get(6)?,command_id:row.get(7)?,manual:row.get(8)?,provider_revision:row.get(9)?,snapshot_command_id:row.get(10)?,recovery_action:row.get(11)?,recovery_at:row.get(12)?,allowed:row.get(13)?,vanished:row.get(14)?,imported:row.get(15)?,target_name:names::target(&row,16)?});
        }
        bounded(ApiPage{items,total,offset,limit:LIMIT})
    }.await;
    finish(tx, result).await
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn automatic_downloads_of_one_title_stop_after_the_daily_limit() {
        let db = libsql::Builder::new_local(":memory:")
            .build()
            .await
            .unwrap();
        let c = db.connect().unwrap();
        c.execute_batch(
            "CREATE TABLE tracked_downloads(id,movie_id,indexer_id);
          CREATE TABLE rss_candidate_episodes(candidate_id,episode_id);
          CREATE TABLE download_failure_searches(command_id,candidate_id);
          CREATE TABLE download_failures(candidate_id,failed_at,replacement,recovery_action,command_id);",
        )
        .await
        .unwrap();
        let now = 1_800_000_000;
        let (hostile, trusted) = (Uuid::from_u128(1), Uuid::from_u128(2));
        for movie in [true, false] {
            let limit = async |at: i64| {
                let episodes: &[i64] = if movie { &[] } else { &[1, 7] };
                within_limit(&c, hostile, movie.then_some(1), episodes, at)
                    .await
                    .unwrap()
            };
            let add = async |id: i64, owner: i64, at: i64, recovery: Option<&str>| {
                c.execute(
                    "INSERT INTO tracked_downloads VALUES(?,?,?)",
                    params![id, movie.then_some(owner), hostile.to_string()],
                )
                .await
                .unwrap();
                if !movie {
                    c.execute(
                        "INSERT INTO rss_candidate_episodes VALUES(?,?)",
                        params![id, owner],
                    )
                    .await
                    .unwrap();
                }
                c.execute(
                    "INSERT INTO download_failures VALUES(?,?,'skipped',?,NULL)",
                    params![id, at, recovery],
                )
                .await
                .unwrap();
            };
            for n in 1..=DAILY_FAILURES {
                add(n, 1, now - n, None).await;
            }
            // Another title, an old failure and a user's own retry do not count.
            add(20, 2, now, None).await;
            add(21, 1, now - DAY_SECONDS, None).await;
            add(22, 1, now, Some("retry")).await;
            assert!(limit(now).await);
            add(23, 1, now, None).await;
            assert!(!limit(now).await);
            let (owner, episodes) = (movie.then_some(1), if movie { &[][..] } else { &[1][..] });
            assert!(
                within_limit(&c, trusted, owner, episodes, now)
                    .await
                    .unwrap(),
                "another indexer keeps its own limit"
            );
            assert!(limit(now + DAY_SECONDS).await);
            c.execute_batch("DELETE FROM tracked_downloads; DELETE FROM rss_candidate_episodes; DELETE FROM download_failures;").await.unwrap();
        }
        // Failures of different episodes are not added up, and a failed pack counts once for each.
        let all: Vec<i64> = (1..=DAILY_FAILURES + 1).collect();
        for id in &all {
            c.execute(
                "INSERT INTO tracked_downloads VALUES(?,NULL,?)",
                params![*id, hostile.to_string()],
            )
            .await
            .unwrap();
            c.execute("INSERT INTO rss_candidate_episodes VALUES(?1,?1)", [*id])
                .await
                .unwrap();
            c.execute(
                "INSERT INTO download_failures VALUES(?,?,'skipped',NULL,NULL)",
                [*id, now],
            )
            .await
            .unwrap();
        }
        assert!(within_limit(&c, hostile, None, &all, now).await.unwrap());
        for pack in 100..100 + DAILY_FAILURES {
            c.execute(
                "INSERT INTO tracked_downloads VALUES(?,NULL,?)",
                params![pack, hostile.to_string()],
            )
            .await
            .unwrap();
            for episode in [1, 2] {
                c.execute(
                    "INSERT INTO rss_candidate_episodes VALUES(?,?)",
                    [pack, episode],
                )
                .await
                .unwrap();
            }
            c.execute(
                "INSERT INTO download_failures VALUES(?,?,'skipped',NULL,NULL)",
                [pack, now],
            )
            .await
            .unwrap();
        }
        assert!(!within_limit(&c, hostile, None, &all, now).await.unwrap());
        assert!(within_limit(&c, hostile, None, &[3], now).await.unwrap());
        // A replacement search for episode 3 may not take a pack that also covers episode 1.
        let command = Uuid::new_v4();
        let pack = |episode_ids: &[i64]| crate::search::ReleaseTarget::Tv {
            series_id: 1,
            episode_ids: episode_ids.to_vec(),
        };
        let exhausted = async |ids: &[i64]| {
            replacement_exhausted(&c, command, hostile, &pack(ids), now)
                .await
                .unwrap()
        };
        assert!(!exhausted(&[1, 3]).await);
        let link = "INSERT INTO download_failure_searches VALUES(?,3)";
        c.execute(link, [command.to_string()]).await.unwrap();
        assert!(exhausted(&[1, 3]).await);
        assert!(!exhausted(&[3]).await);
        // The other searches for a failed pack are automatic too; a later one of a user is not.
        let (other, own) = (Uuid::new_v4(), Uuid::new_v4());
        c.execute(link, [other.to_string()]).await.unwrap();
        for (id, limited) in [(other, true), (own, false)] {
            let target = pack(&[1, 3]);
            let refused = replacement_exhausted(&c, id, hostile, &target, now).await;
            assert_eq!(refused.unwrap(), limited);
        }
        c.execute(
            "UPDATE download_failures SET recovery_action='retry' WHERE candidate_id=3",
            (),
        )
        .await
        .unwrap();
        assert!(!exhausted(&[1, 3]).await);
    }
    #[tokio::test]
    async fn replacement_checks_current_monitoring_and_availability_before_network_io() {
        let db = libsql::Builder::new_local(":memory:")
            .build()
            .await
            .unwrap();
        let c = db.connect().unwrap();
        c.execute_batch("CREATE TABLE series(id,monitored); INSERT INTO series VALUES(1,1);
          CREATE TABLE seasons(series_id,number,monitored); INSERT INTO seasons(series_id,number,monitored) VALUES(1,1,0);
          CREATE TABLE episodes(id,series_id,season,monitored); INSERT INTO episodes VALUES(1,1,1,1);
          CREATE TABLE movies(id,metadata_id,monitored); INSERT INTO movies VALUES(1,1,1);
          CREATE TABLE movie_metadata(id,in_cinemas,digital_release,physical_release);
          INSERT INTO movie_metadata VALUES(1,NULL,'2020-01-01T00:00:00Z',NULL);
          CREATE TABLE library_settings(movie_id,media_type,minimum_availability);
          INSERT INTO library_settings VALUES(1,'movies','released');
          CREATE TABLE release_delay_policies(media_type,availability_delay_days);
          INSERT INTO release_delay_policies VALUES('movies',1);").await.unwrap();
        const RELEASE: i64 = 1_577_836_800;
        // Pilot opts an episode in without subscribing to newly discovered siblings.
        assert!(
            eligible(&c, &MediaTarget::Episode(1), RELEASE)
                .await
                .unwrap()
        );
        assert!(!eligible(&c, &MediaTarget::Movie(1), RELEASE).await.unwrap());
        assert!(
            eligible(&c, &MediaTarget::Movie(1), RELEASE + 86400)
                .await
                .unwrap()
        );
        c.execute_batch("UPDATE seasons SET monitored=1; UPDATE episodes SET monitored=0; UPDATE movies SET monitored=0;")
            .await
            .unwrap();
        assert!(
            !eligible(&c, &MediaTarget::Episode(1), RELEASE)
                .await
                .unwrap()
        );
        c.execute_batch("UPDATE episodes SET monitored=1; UPDATE series SET monitored=0;")
            .await
            .unwrap();
        assert!(
            !eligible(&c, &MediaTarget::Episode(1), RELEASE)
                .await
                .unwrap()
        );
        assert!(
            !eligible(&c, &MediaTarget::Movie(1), RELEASE + 86400)
                .await
                .unwrap()
        );
    }

    #[test]
    fn only_unique_terminal_failure_in_this_scope_is_authoritative() {
        let failed = || DownloadItem {
            hash: "a".repeat(64),
            domain: MediaDomain::Movies,
            name: "Release".into(),
            category: "movies".into(),
            status: DownloadStatus::Failed,
            diagnostic: Some(DownloadDiagnostic::Error),
            message: None,
            progress: 0.0,
            size_bytes: 1,
            remaining_bytes: Some(0),
            download_bytes_per_second: 0,
            upload_bytes_per_second: 0,
            eta_seconds: None,
            ratio: 0.0,
            seeding_seconds: None,
            cleanup_ready: false,
            completed: false,
        };
        let mut item = failed();
        let check =
            |v: &DownloadItem| terminal_failure(MediaDomain::Movies, v, std::slice::from_ref(v));
        assert!(check(&item));
        assert!(!terminal_failure(
            MediaDomain::Tv,
            &item,
            std::slice::from_ref(&item)
        ));
        assert!(!terminal_failure(MediaDomain::Movies, &item, &[]));
        assert!(!terminal_failure(
            MediaDomain::Movies,
            &item,
            &[failed(), failed()]
        ));
        item.completed = true;
        assert!(!check(&item));
        item.completed = false;
        for status in [
            DownloadStatus::Unknown,
            DownloadStatus::Paused,
            DownloadStatus::Stalled,
            DownloadStatus::Warning,
            DownloadStatus::Downloading,
            DownloadStatus::Queued,
        ] {
            item.status = status;
            assert!(!check(&item));
        }
        item.status = DownloadStatus::Failed;
        item.diagnostic = Some(DownloadDiagnostic::DiskFull);
        assert!(!check(&item));
    }
}
