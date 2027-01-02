//! Concrete catalog refresh commands. Remote reads precede one atomic local reconciliation.
use super::*;
use crate::{
    library::refresh,
    metadata::{MetadataClient, MetadataError},
};

#[derive(Clone, Copy, Deserialize, Serialize, ts_rs::TS)]
#[serde(tag = "media_type", rename_all = "lowercase", deny_unknown_fields)]
pub enum MetadataRefreshTarget {
    Tv { series_id: i64 },
    Movies { movie_id: i64 },
}
impl MetadataRefreshTarget {
    fn writer(self) -> refresh::Target {
        match self {
            Self::Tv { series_id } => refresh::Target::Tv { series_id },
            Self::Movies { movie_id } => refresh::Target::Movies { movie_id },
        }
    }
    fn parts(self) -> (&'static str, Option<i64>, Option<i64>, &'static str) {
        match self {
            Self::Tv { series_id } => ("tv", Some(series_id), None, "refresh_series"),
            Self::Movies { movie_id } => ("movies", None, Some(movie_id), "refresh_movie"),
        }
    }
}
#[derive(Serialize, ts_rs::TS)]
#[serde(rename_all = "snake_case")]
pub enum MetadataCommandName {
    RefreshSeries,
    RefreshMovie,
}
#[derive(Deserialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
pub struct MetadataCommandInput {
    pub target: MetadataRefreshTarget,
    pub priority: CommandPriority,
}
#[derive(Deserialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
pub struct MetadataCommandQuery {
    #[ts(optional)]
    pub media_type: Option<MediaDomain>,
    #[ts(optional)]
    pub series_id: Option<i64>,
    #[ts(optional)]
    pub movie_id: Option<i64>,
    #[ts(optional)]
    pub status: Option<CommandStatus>,
    #[serde(default = "default_limit")]
    #[ts(as = "Option<u16>", optional)]
    pub limit: u16,
    #[serde(default)]
    #[ts(as = "Option<u32>", optional)]
    pub offset: u32,
}
#[derive(Serialize, ts_rs::TS)]
pub struct MetadataCommand {
    pub id: Uuid,
    pub name: MetadataCommandName,
    pub target: MetadataRefreshTarget,
    pub external_id: i64,
    #[serde(skip)]
    #[ts(skip)]
    metadata_id: Option<i64>,
    pub priority: CommandPriority,
    pub status: CommandStatus,
    pub attempts: u8,
    pub next_attempt_at: i64,
    pub created_at: i64,
    pub started_at: Option<i64>,
    pub completed_at: Option<i64>,
    pub error_code: Option<String>,
    pub records_updated: u16,
}
impl MetadataCommand {
    fn captured(&self) -> refresh::CapturedTarget {
        refresh::CapturedTarget {
            target: self.target.writer(),
            external_id: self.external_id,
            metadata_id: self.metadata_id,
        }
    }
}
const COLUMNS: &str = "id,name,media_type,series_id,movie_id,external_id,metadata_id,priority,status,attempts,next_attempt_at,created_at,started_at,completed_at,CASE WHEN response_too_large THEN 'metadata_response_too_large' ELSE error_code END,records_updated";
// Used only with the concrete command table, never ambiguous library integer IDs.
pub(crate) const CURRENT: &str = "((media_type='tv' AND EXISTS(SELECT 1 FROM series s WHERE s.id=metadata_refresh_commands.series_id AND s.tvdb_id=metadata_refresh_commands.external_id)) OR (media_type='movies' AND EXISTS(SELECT 1 FROM movies m JOIN movie_metadata mm ON mm.id=m.metadata_id WHERE m.id=metadata_refresh_commands.movie_id AND m.metadata_id=metadata_refresh_commands.metadata_id AND mm.tmdb_id=metadata_refresh_commands.external_id)))";
fn row(r: libsql::Row) -> Result<MetadataCommand> {
    let target = match r.get::<String>(2)?.as_str() {
        "tv" => MetadataRefreshTarget::Tv {
            series_id: r.get(3)?,
        },
        "movies" => MetadataRefreshTarget::Movies {
            movie_id: r.get(4)?,
        },
        _ => return Err(bad()),
    };
    Ok(MetadataCommand {
        id: Uuid::parse_str(&r.get::<String>(0)?).map_err(|_| bad())?,
        name: match r.get::<String>(1)?.as_str() {
            "refresh_series" => MetadataCommandName::RefreshSeries,
            "refresh_movie" => MetadataCommandName::RefreshMovie,
            _ => return Err(bad()),
        },
        target,
        external_id: r.get(5)?,
        metadata_id: r.get(6)?,
        priority: if r.get::<i64>(7)? == 1 {
            CommandPriority::High
        } else {
            CommandPriority::Normal
        },
        status: CommandStatus::parse(&r.get::<String>(8)?)?,
        attempts: r.get::<i64>(9)? as u8,
        next_attempt_at: r.get(10)?,
        created_at: r.get(11)?,
        started_at: r.get(12)?,
        completed_at: r.get(13)?,
        error_code: r.get(14)?,
        records_updated: r.get::<i64>(15)? as u16,
    })
}
pub(crate) async fn scoped_commands(c: &Connection, media: &str) -> Result<Vec<MetadataCommand>> {
    // V3 exposes the pass as one task. Its private children would exhaust the bounded command list.
    let mut rows = c
        .query(
            &format!(
                "SELECT {COLUMNS} FROM metadata_refresh_commands
                  WHERE media_type=?
                    AND NOT EXISTS(SELECT 1 FROM library_refresh_children WHERE command_id=metadata_refresh_commands.id)
                    AND NOT EXISTS(SELECT 1 FROM v3_refresh_members WHERE command_id=metadata_refresh_commands.id)
                  ORDER BY completed_at IS NULL DESC,completed_at DESC,created_at DESC,id LIMIT ?"
            ),
            params![media, V3_COMMAND_WINDOW],
        )
        .await?;
    let mut items = vec![];
    while let Some(r) = rows.next().await? {
        items.push(row(r)?);
    }
    Ok(items)
}
async fn read(c: &Connection, id: Uuid) -> Result<MetadataCommand> {
    row(c
        .query(
            &format!("SELECT {COLUMNS} FROM metadata_refresh_commands WHERE id=?"),
            [id.to_string()],
        )
        .await?
        .next()
        .await?
        .ok_or(Error(StatusCode::NOT_FOUND, "metadata_command_not_found"))?)
}
async fn retained(c: &Connection, id: Uuid) -> Result<Option<MetadataCommand>> {
    match read(c, id).await {
        Ok(v) => Ok(Some(v)),
        Err(Error(StatusCode::NOT_FOUND, "metadata_command_not_found")) => Ok(None),
        Err(e) => Err(e),
    }
}
fn capture_error(error: refresh::Error) -> Error {
    match error {
        refresh::Error::TargetChanged => Error(StatusCode::CONFLICT, "target_changed"),
        refresh::Error::Conflict => Error(StatusCode::CONFLICT, "metadata_conflict"),
        refresh::Error::Storage => {
            eprintln!("event=metadata_command_storage_error code=storage_error");
            Error(StatusCode::INTERNAL_SERVER_ERROR, "command_storage_error")
        }
    }
}
pub(super) fn router(db: Arc<Database>) -> Router {
    Router::new()
        .route("/api/v1/metadata-refresh/schedules", get(schedules))
        .route(
            "/api/v1/metadata-refresh/schedules/{id}/cancel",
            post(cancel_pass),
        )
        .route("/api/v1/metadata-refresh/commands", get(list).post(create))
        .route(
            "/api/v1/metadata-refresh/commands/{id}",
            get(detail).delete(delete),
        )
        .route(
            "/api/v1/metadata-refresh/commands/{id}/cancel",
            post(cancel),
        )
        .layer(DefaultBodyLimit::max(8192))
        .with_state(db)
}
/// Admits one metadata refresh of `target`, or returns the active refresh of the same target.
/// Runs in the caller's transaction; shared with collection search-on-add admission.
pub(crate) async fn enqueue(
    tx: &Connection,
    target: MetadataRefreshTarget,
    priority: CommandPriority,
    timestamp: i64,
) -> Result<MetadataCommand> {
    admit(tx, target, priority, timestamp, false).await
}
async fn admit(
    tx: &Connection,
    target: MetadataRefreshTarget,
    priority: CommandPriority,
    timestamp: i64,
    scheduled: bool,
) -> Result<MetadataCommand> {
    let (media, series, movie, name) = target.parts();
    // A movie that list cleanup is removing would refuse retirement while its refresh is
    // active, after its files are already gone.
    if let Some(movie) = movie
        && list_cleanup_active(tx, movie).await?
    {
        return Err(Error(StatusCode::CONFLICT, "list_cleanup_active"));
    }
    let captured = refresh::capture(tx, target.writer())
        .await
        .map_err(capture_error)?;
    if let Some(r)=tx.query(&format!("SELECT {COLUMNS} FROM metadata_refresh_commands WHERE media_type=? AND series_id IS ? AND movie_id IS ? AND status IN ('queued','running','retry_wait')"),params![media,series,movie]).await?.next().await? {
        let existing = row(r)?;
        if existing.captured() != captured {
            return Err(conflict());
        }
        if !scheduled {
            tx.execute("DELETE FROM library_refresh_children WHERE command_id=?", [existing.id.to_string()]).await?;
        }
        return Ok(existing);
    }
    if command_capacity(tx).await? >= MAX_COMMANDS {
        return Err(Error(StatusCode::TOO_MANY_REQUESTS, "command_history_full"));
    }
    let id = Uuid::new_v4();
    tx.execute("INSERT INTO metadata_refresh_commands(id,name,media_type,series_id,movie_id,external_id,metadata_id,priority,status,attempts,next_attempt_at,created_at,records_updated)VALUES(?,?,?,?,?,?,?,?,'queued',0,?,?,0)",params![id.to_string(),name,media,series,movie,captured.external_id,captured.metadata_id,priority.number(),timestamp,timestamp]).await?;
    if scheduled {
        tx.execute(
            "INSERT INTO library_refresh_children(command_id) VALUES(?)",
            [id.to_string()],
        )
        .await?;
    }
    read(tx, id).await
}
async fn create(
    State(db): State<Arc<Database>>,
    q: std::result::Result<Query<Empty>, QueryRejection>,
    input: std::result::Result<Json<MetadataCommandInput>, JsonRejection>,
) -> Result<(StatusCode, Json<MetadataCommand>)> {
    q.map_err(|_| bad())?;
    let input = input.map_err(|_| bad())?.0;
    if !(1..=MAX_REVISION).contains(&match input.target {
        MetadataRefreshTarget::Tv { series_id } => series_id,
        MetadataRefreshTarget::Movies { movie_id } => movie_id,
    }) {
        return Err(bad());
    }
    let c = connection(&db).await?;
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await?;
    let outcome =
        async { bounded(enqueue(&tx, input.target, input.priority, now()?).await?) }.await;
    Ok((StatusCode::ACCEPTED, finish(tx, outcome).await?))
}
async fn list(
    State(db): State<Arc<Database>>,
    q: std::result::Result<Query<MetadataCommandQuery>, QueryRejection>,
) -> Result<Json<ApiPage<MetadataCommand>>> {
    let q = q.map_err(|_| bad())?.0;
    if !(1..=100).contains(&q.limit) || q.offset > MAX_COMMANDS as u32 {
        return Err(bad());
    }
    if q.series_id.is_some() && (q.movie_id.is_some() || q.media_type != Some(MediaDomain::Tv))
        || q.movie_id.is_some() && q.media_type != Some(MediaDomain::Movies)
        || q.series_id
            .into_iter()
            .chain(q.movie_id)
            .any(|id| !(1..=MAX_REVISION).contains(&id))
    {
        return Err(bad());
    }
    let media = q.media_type.map(domain);
    let status = q.status.map(CommandStatus::text);
    let c = connection(&db).await?;
    let tx = c
        .transaction_with_behavior(TransactionBehavior::ReadOnly)
        .await?;
    let outcome=async {
        let predicate="WHERE (? IS NULL OR media_type=?) AND (? IS NULL OR status=?) AND (? IS NULL OR series_id=?) AND (? IS NULL OR movie_id=?)";
        let total=tx.query(&format!("SELECT count(*) FROM metadata_refresh_commands {predicate}"),params![media,media,status,status,q.series_id,q.series_id,q.movie_id,q.movie_id]).await?.next().await?.ok_or_else(bad)?.get(0)?;
        let mut rows=tx.query(&format!("SELECT {COLUMNS} FROM metadata_refresh_commands {predicate} ORDER BY created_at DESC,id DESC LIMIT ? OFFSET ?"),params![media,media,status,status,q.series_id,q.series_id,q.movie_id,q.movie_id,i64::from(q.limit),i64::from(q.offset)]).await?;
        let mut items=vec![];while let Some(r)=rows.next().await?{items.push(row(r)?)}
        bounded(ApiPage{items,total,limit:q.limit,offset:q.offset})
    }.await;
    finish(tx, outcome).await
}
async fn detail(
    State(db): State<Arc<Database>>,
    Path(id): Path<String>,
    q: std::result::Result<Query<Empty>, QueryRejection>,
) -> Result<Json<MetadataCommand>> {
    q.map_err(|_| bad())?;
    bounded(
        read(
            &*connection(&db).await?,
            Uuid::parse_str(&id).map_err(|_| bad())?,
        )
        .await?,
    )
}
async fn cancel(
    State(db): State<Arc<Database>>,
    Path(id): Path<String>,
    q: std::result::Result<Query<Empty>, QueryRejection>,
) -> Result<Json<MetadataCommand>> {
    q.map_err(|_| bad())?;
    let id = Uuid::parse_str(&id).map_err(|_| bad())?;
    let c = connection(&db).await?;
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await?;
    let outcome = cancel_in(&tx, id).await;
    finish(tx, outcome).await
}

pub(crate) async fn cancel_in(tx: &Connection, id: Uuid) -> Result<Json<MetadataCommand>> {
    tx.execute("UPDATE metadata_refresh_commands SET status='cancelled',completed_at=?,error_code=NULL WHERE id=? AND status IN ('queued','running','retry_wait')",params![now()?,id.to_string()]).await?;
    bounded(read(tx, id).await?)
}
async fn delete(
    State(db): State<Arc<Database>>,
    Path(id): Path<String>,
    q: std::result::Result<Query<Empty>, QueryRejection>,
) -> Result<StatusCode> {
    q.map_err(|_| bad())?;
    let id = Uuid::parse_str(&id).map_err(|_| bad())?;
    let c = connection(&db).await?;
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await?;
    let outcome = async {
        if matches!(
            read(&tx, id).await?.status,
            CommandStatus::Queued | CommandStatus::Running | CommandStatus::RetryWait
        ) {
            return Err(conflict());
        }
        tx.execute(
            "DELETE FROM metadata_refresh_commands WHERE id=?",
            [id.to_string()],
        )
        .await?;
        Ok(StatusCode::NO_CONTENT)
    }
    .await;
    finish(tx, outcome).await
}
pub(super) async fn recover(c: &Connection, timestamp: i64, code: &str) -> Result<()> {
    c.execute("UPDATE metadata_refresh_commands SET status=CASE WHEN attempts<3 THEN 'retry_wait' ELSE 'failed' END,next_attempt_at=?,completed_at=CASE WHEN attempts<3 THEN NULL ELSE ? END,error_code=? WHERE status='running'",params![timestamp,timestamp,code]).await?;
    Ok(())
}
pub(super) async fn sweep(c: &Connection, timestamp: i64) -> Result<()> {
    c.execute(&format!("UPDATE metadata_refresh_commands SET status='failed',completed_at=?,error_code='target_changed' WHERE status IN ('queued','retry_wait') AND NOT {CURRENT}"),[timestamp]).await?;
    Ok(())
}

#[derive(Serialize, ts_rs::TS)]
pub struct MetadataRefreshSchedule {
    pub media_type: MediaDomain,
    pub interval_seconds: i64,
    pub next_run_at: Option<i64>,
    pub run_id: Option<Uuid>,
    pub started_at: Option<i64>,
    pub completed_at: Option<i64>,
    pub last_result: Option<CommandStatus>,
    pub refreshed: i64,
    pub failed: i64,
    pub skipped: i64,
}
async fn schedules(
    State(db): State<Arc<Database>>,
    q: std::result::Result<Query<Empty>, QueryRejection>,
) -> Result<Json<Vec<MetadataRefreshSchedule>>> {
    q.map_err(|_| bad())?;
    let c = connection(&db).await?;
    let mut rows = c.query(
        "SELECT media_type,interval_seconds,CASE WHEN run_id IS NULL THEN next_run_at END,run_id,
         started_at,completed_at,last_result,refreshed,failed,skipped FROM library_refresh_schedules ORDER BY media_type",
        (),
    ).await?;
    let mut items = vec![];
    while let Some(r) = rows.next().await? {
        items.push(MetadataRefreshSchedule {
            media_type: MediaDomain::parse(&r.get::<String>(0)?).map_err(|_| bad())?,
            interval_seconds: r.get(1)?,
            next_run_at: r.get(2)?,
            run_id: r
                .get::<Option<String>>(3)?
                .map(|s| Uuid::parse_str(&s).map_err(|_| bad()))
                .transpose()?,
            started_at: r.get(4)?,
            completed_at: r.get(5)?,
            last_result: r
                .get::<Option<String>>(6)?
                .as_deref()
                .map(CommandStatus::parse)
                .transpose()?,
            refreshed: r.get(7)?,
            failed: r.get(8)?,
            skipped: r.get(9)?,
        });
    }
    bounded(items)
}

async fn cancel_pass(
    State(db): State<Arc<Database>>,
    Path(id): Path<String>,
    q: std::result::Result<Query<Empty>, QueryRejection>,
) -> Result<Json<Uuid>> {
    q.map_err(|_| bad())?;
    let id = Uuid::parse_str(&id).map_err(|_| bad())?;
    let c = connection(&db).await?;
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await?;
    let result = cancel_pass_in_transaction(&tx, id).await;
    finish(tx, result).await
}
pub(super) async fn cancel_pass_in_transaction(tx: &Connection, id: Uuid) -> Result<Json<Uuid>> {
    let at = now()?;
    tx.execute("UPDATE metadata_refresh_commands SET status='cancelled',completed_at=?,error_code=NULL
            WHERE id=(SELECT s.command_id FROM library_refresh_schedules s JOIN library_refresh_children b
                ON b.command_id=s.command_id WHERE s.run_id=?)", params![at,id.to_string()]).await?;
    let changed = tx
        .execute(
            "UPDATE library_refresh_schedules SET completed_at=?1,next_run_at=?1+interval_seconds,
            last_result='cancelled',run_id=NULL,cursor_id=0,upper_id=NULL,command_id=NULL,
            changed_ids_json=NULL,changed_checked_at=NULL WHERE run_id=?2",
            params![at, id.to_string()],
        )
        .await?;
    if changed == 0 {
        return Err(Error(StatusCode::NOT_FOUND, "metadata_pass_not_found"));
    }
    Ok(Json(id))
}

pub(super) async fn begin_pass(c: &Connection, media: &str, timestamp: i64) -> Result<(Uuid, i64)> {
    start_pass(c, media, timestamp, true).await
}
async fn start_pass(
    c: &Connection,
    media: &str,
    timestamp: i64,
    manual: bool,
) -> Result<(Uuid, i64)> {
    let table = match media {
        "tv" => "series",
        "movies" => "movies",
        _ => return Err(bad()),
    };
    let upper = c
        .query(
            &format!("SELECT coalesce(max(id),0) FROM {table} WHERE id BETWEEN 1 AND ?"),
            [MAX_REVISION],
        )
        .await?
        .next()
        .await?
        .ok_or_else(bad)?
        .get::<i64>(0)?;
    let run = Uuid::new_v4();
    if c.execute("UPDATE library_refresh_schedules SET manual_pass=?5,started_at=?1,next_run_at=?1,upper_id=?2,run_id=?3,refreshed=0,failed=0,skipped=0
        WHERE media_type=?4 AND run_id IS NULL",params![timestamp,upper,run.to_string(),media,i64::from(manual)]).await? != 1 {
        return Err(conflict());
    }
    Ok((run, upper))
}

const MAX_INCREMENTAL_LOOKBACK_SECONDS: i64 = 14 * 86_400;
const INCREMENTAL_PROBE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

/// Performs the network `movie/changed?since=` probe before the worker opens its
/// immediate claim transaction. Bounded to `INCREMENTAL_PROBE_TIMEOUT` so slow probes
/// cannot starve unrelated command claims; timeouts, errors, or stale watermarks mark
/// `changed_checked_at` with `changed_ids_json=NULL` to fall back to a full pass.
pub(super) async fn prepare_due_incremental(
    db: &Database,
    client: &MetadataClient,
    timestamp: i64,
) -> Result<()> {
    let last_sync = {
        let c = connection(db).await?;
        let Some(row) = c
            .query(
                "SELECT last_changed_sync_at FROM library_refresh_schedules
                 WHERE media_type='movies' AND next_run_at<=?1 AND run_id IS NULL
                   AND changed_checked_at IS NULL AND last_changed_sync_at IS NOT NULL",
                [timestamp],
            )
            .await?
            .next()
            .await?
        else {
            return Ok(());
        };
        row.get::<i64>(0)?
    };
    // Record the conservative upper coverage bound BEFORE issuing the probe so upstream
    // changes occurring during or after the probe are never skipped by the next watermark.
    let probe_started = now().unwrap_or(timestamp).min(timestamp);
    let changed_json = if timestamp >= last_sync
        && timestamp - last_sync <= MAX_INCREMENTAL_LOOKBACK_SECONDS
        && let Some(since) = chrono::DateTime::<chrono::Utc>::from_timestamp(last_sync, 0)
    {
        match tokio::time::timeout(INCREMENTAL_PROBE_TIMEOUT, client.changed_movies(since)).await {
            Ok(Ok(ids)) => serde_json::to_string(&ids).ok(),
            Ok(Err(_)) | Err(_) => None,
        }
    } else {
        None
    };
    let c = connection(db).await?;
    c.execute(
        "UPDATE library_refresh_schedules SET changed_ids_json=?1,changed_checked_at=?2
         WHERE media_type='movies' AND run_id IS NULL AND changed_checked_at IS NULL",
        params![changed_json, probe_started],
    )
    .await?;
    Ok(())
}

// The worker's immediate transaction owns both command admission and cursor advancement.
pub(super) async fn schedule_due(c: &Connection, timestamp: i64) -> Result<()> {
    retry_rescans(c, timestamp).await?;
    let mut due = c
        .query(
            "SELECT media_type,cursor_id,upper_id,changed_ids_json IS NOT NULL FROM library_refresh_schedules
         WHERE next_run_at<=? AND command_id IS NULL ORDER BY next_run_at,media_type",
            [timestamp],
        )
        .await?;
    let mut passes = Vec::new();
    while let Some(row) = due.next().await? {
        passes.push((
            row.get::<String>(0)?,
            row.get::<i64>(1)?,
            row.get::<Option<i64>>(2)?,
            row.get::<i64>(3)? != 0,
        ));
    }
    drop(due);
    for (media, cursor, prior_upper, incremental) in passes {
        let upper = match prior_upper {
            Some(id) => id,
            None => start_pass(c, &media, timestamp, false).await?.1,
        };
        if media == "movies" && incremental {
            // Advance in one SQL query across all unchanged movies up to the next changed movie
            // (or pass completion), avoiding per-row JSON parsing and BTreeSet allocation.
            let next_changed = c
                .query(
                    "SELECT m.id FROM movies m
                     JOIN movie_metadata d ON d.id=m.metadata_id
                     WHERE m.id>?1 AND m.id<=?2
                       AND typeof(d.tmdb_id)='integer' AND d.tmdb_id BETWEEN 1 AND ?3
                       AND d.id BETWEEN 1 AND ?3
                       AND EXISTS (SELECT 1 FROM library_refresh_changed_movies f WHERE f.tmdb_id=d.tmdb_id)
                     ORDER BY m.id LIMIT 1",
                    params![cursor, upper, MAX_REVISION],
                )
                .await?
                .next()
                .await?;
            let Some(row) = next_changed else {
                let skipped_tail: i64 = c
                    .query(
                        "SELECT count(*) FROM movies WHERE id>?1 AND id<=?2",
                        params![cursor, upper],
                    )
                    .await?
                    .next()
                    .await?
                    .map_or(Ok(0), |r| r.get(0))?;
                c.execute(
                    "UPDATE library_refresh_schedules SET completed_at=?1,next_run_at=?1+interval_seconds,
                        skipped=skipped+?3,
                        last_result=CASE WHEN failed>0 THEN 'failed' ELSE 'succeeded' END,
                        last_changed_sync_at=CASE WHEN failed=0 THEN min(coalesce(changed_checked_at,started_at),started_at) ELSE last_changed_sync_at END,
                        changed_ids_json=NULL,changed_checked_at=NULL,
                        run_id=NULL,cursor_id=0,upper_id=NULL WHERE media_type=?2",
                    params![timestamp, media, skipped_tail],
                )
                .await?;
                continue;
            };
            let id = row.get::<i64>(0)?;
            let skipped_before: i64 = c
                .query(
                    "SELECT count(*) FROM movies WHERE id>?1 AND id<?2",
                    params![cursor, id],
                )
                .await?
                .next()
                .await?
                .map_or(Ok(0), |r| r.get(0))?;
            let target = MetadataRefreshTarget::Movies { movie_id: id };
            let command = match admit(c, target, CommandPriority::Normal, timestamp, true).await {
                Ok(cmd) => Some(cmd.id.to_string()),
                Err(Error(StatusCode::TOO_MANY_REQUESTS, "command_history_full")) => continue,
                Err(Error(StatusCode::CONFLICT, "list_cleanup_active")) => None,
                Err(e) => return Err(e),
            };
            c.execute(
                "UPDATE library_refresh_schedules
                 SET cursor_id=?1,command_id=?2,skipped=skipped+?3+(?2 IS NULL)
                 WHERE media_type=?4",
                params![id, command, skipped_before, media],
            )
            .await?;
            continue;
        }
        let select = match media.as_str() {
            "tv" => "SELECT id,typeof(tvdb_id)='integer' AND tvdb_id BETWEEN 1 AND ?3
                FROM series WHERE id>?1 AND id<=?2 ORDER BY id LIMIT 1",
            "movies" => "SELECT m.id,typeof(d.tmdb_id)='integer' AND d.tmdb_id BETWEEN 1 AND ?3 AND d.id BETWEEN 1 AND ?3
                FROM movies m JOIN movie_metadata d ON d.id=m.metadata_id WHERE m.id>?1 AND m.id<=?2 ORDER BY m.id LIMIT 1",
            _ => return Err(bad()),
        };
        let Some(row) = c
            .query(select, [cursor, upper, MAX_REVISION])
            .await?
            .next()
            .await?
        else {
            c.execute("UPDATE library_refresh_schedules SET completed_at=?1,next_run_at=?1+interval_seconds,
                last_result=CASE WHEN failed>0 THEN 'failed' ELSE 'succeeded' END,
                last_changed_sync_at=CASE WHEN media_type='movies' AND failed=0 THEN min(coalesce(changed_checked_at,started_at),started_at) ELSE last_changed_sync_at END,
                changed_ids_json=NULL,changed_checked_at=NULL,
                run_id=NULL,cursor_id=0,upper_id=NULL WHERE media_type=?2",
                params![timestamp,media]).await?;
            continue;
        };
        let id = row.get::<i64>(0)?;
        let valid_identity = row.get::<i64>(1)? != 0;
        // Legacy rows without a usable catalog ID advance the cursor without stalling the rest
        // of the library.
        let command = if valid_identity {
            let target = if media == "tv" {
                MetadataRefreshTarget::Tv { series_id: id }
            } else {
                MetadataRefreshTarget::Movies { movie_id: id }
            };
            match admit(c, target, CommandPriority::Normal, timestamp, true).await {
                Ok(cmd) => Some(cmd.id.to_string()),
                Err(Error(StatusCode::TOO_MANY_REQUESTS, "command_history_full")) => continue,
                // A movie being removed by list cleanup is skipped, not refreshed.
                Err(Error(StatusCode::CONFLICT, "list_cleanup_active")) => None,
                Err(e) => return Err(e),
            }
        } else {
            None
        };
        c.execute("UPDATE library_refresh_schedules SET cursor_id=?1,command_id=?2,skipped=skipped+(?2 IS NULL)
            WHERE media_type=?3",params![id,command,media]).await?;
    }
    Ok(())
}

pub(super) async fn claim(c: &Connection, id: Uuid, timestamp: i64) -> Result<MetadataCommand> {
    c.execute("UPDATE metadata_refresh_commands SET status='running',attempts=attempts+1,started_at=?,error_code=NULL WHERE id=?",params![timestamp,id.to_string()]).await?;
    read(c, id).await
}

/// Retire affected in-flight reads in the same transaction as the language change.
/// Comparing just the final language in publish() misses a change and reversal.
/// Queued and waiting attempts select the new language when the worker starts them.
pub(crate) async fn invalidate_tv_language(c: &Connection, series_id: Option<i64>) -> Result<()> {
    c.execute(
        "UPDATE metadata_refresh_commands
         SET status='failed',completed_at=?1,error_code='target_changed'
         WHERE media_type='tv' AND status='running'
           AND (series_id=?2 OR (?2 IS NULL AND NOT EXISTS (
             SELECT 1 FROM tv_series_languages l WHERE l.series_id=metadata_refresh_commands.series_id
           )))",
        params![now()?, series_id],
    ).await?;
    Ok(())
}

pub(crate) async fn invalidate_tv_season_type(c: &Connection, series_id: i64) -> Result<()> {
    c.execute(
        "UPDATE metadata_refresh_commands
         SET status='failed',completed_at=?1,error_code='target_changed'
         WHERE media_type='tv' AND status='running' AND series_id=?2",
        params![now()?, series_id],
    )
    .await?;
    Ok(())
}

async fn tv_season_type(c: &Connection, series_id: i64) -> Result<String> {
    let row = c
        .query(
            "SELECT season_type,episode_order FROM series WHERE id=?",
            [series_id],
        )
        .await?
        .next()
        .await?
        .ok_or(Error(StatusCode::CONFLICT, "target_changed"))?;
    let season_type = row.get::<String>(0)?;
    let episode_order = row.get::<String>(1)?;
    Ok(if season_type == "official" && episode_order == "dvd" {
        "dvd".to_owned()
    } else {
        season_type
    })
}

struct Failure {
    actual_not_found: bool,
    code: &'static str,
    retryable: bool,
    retry_after: Option<u32>,
}
fn remote_failure(error: MetadataError) -> Failure {
    let actual_not_found = matches!(error, MetadataError::NotFound);
    let (code, retryable, retry_after) = match error {
        MetadataError::NotFound => ("metadata_not_found", false, None),
        MetadataError::InvalidInput | MetadataError::InvalidResponse => {
            ("invalid_metadata_response", false, None)
        }
        MetadataError::ResponseTooLarge => ("metadata_response_too_large", false, None),
        MetadataError::Unavailable => ("metadata_unavailable", true, None),
        MetadataError::Busy => ("metadata_busy", true, None),
        MetadataError::RateLimited(delay) => ("metadata_rate_limited", true, delay),
    };
    Failure {
        actual_not_found,
        code,
        retryable,
        retry_after,
    }
}
async fn failure(c: &Connection, command: &MetadataCommand, error: Failure) -> Result<()> {
    let timestamp = now()?;
    let retry = error.retryable && command.attempts < 3;
    let delay = ((1i64 << command.attempts) + i64::from(Uuid::new_v4().as_bytes()[0] % 3))
        .max(i64::from(error.retry_after.unwrap_or(0).min(86400)));
    let oversized = error.code == "metadata_response_too_large";
    let code = if oversized {
        "invalid_metadata_response"
    } else {
        error.code
    };
    c.execute("UPDATE metadata_refresh_commands SET status=?,next_attempt_at=?,completed_at=?,error_code=?,response_too_large=? WHERE id=?",params![if retry{"retry_wait"}else{"failed"},timestamp+delay,if retry{None}else{Some(timestamp)},code,i64::from(oversized),command.id.to_string()]).await?;
    Ok(())
}
pub(super) async fn run(
    db: &Arc<Database>,
    client: &MetadataClient,
    command: MetadataCommand,
) -> Result<()> {
    let tv_context = match command.target {
        MetadataRefreshTarget::Tv { series_id } => {
            let language =
                match crate::metadata::tv_source::configured(db, Some(command.external_id)).await {
                    Ok(language) => language,
                    Err(e) => return publish(db, &command, Err(remote_failure(e)), None).await,
                };
            let order = match tv_season_type(&*connection(db).await?, series_id).await {
                Ok(order) => order,
                Err(_) => {
                    return publish(
                        db,
                        &command,
                        Err(Failure {
                            actual_not_found: false,
                            code: "target_changed",
                            retryable: false,
                            retry_after: None,
                        }),
                        None,
                    )
                    .await;
                }
            };
            Some((language, order))
        }
        MetadataRefreshTarget::Movies { .. } => None,
    };
    let probe = async {
        match command.target {
            MetadataRefreshTarget::Tv { .. } => {
                let (language, order) = tv_context.as_ref().ok_or(MetadataError::Unavailable)?;
                client
                    .series_in_order(command.external_id, language, order)
                    .await
                    .map(refresh::Details::Series)
            }
            MetadataRefreshTarget::Movies { .. } => client
                .configured_movie_with_collection(db, command.external_id)
                .await
                .map(refresh::Details::MovieWithCollection),
        }
    };
    tokio::pin!(probe);
    let mut cancellation = tokio::time::interval(std::time::Duration::from_millis(250));
    cancellation.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let result = loop {
        tokio::select! {
            result=&mut probe=>break result.map_err(remote_failure),
            _=cancellation.tick()=>{
                let Some(current)=retained(&*connection(db).await?,command.id).await? else{return Ok(())};
                if !matches!(current.status,CommandStatus::Running){return Ok(())}
            }
        }
    };
    publish(
        db,
        &command,
        result,
        tv_context
            .as_ref()
            .map(|(lang, order)| (lang.as_str(), order.as_str())),
    )
    .await
}
fn owner(target: MetadataRefreshTarget) -> (MediaDomain, i64) {
    match target {
        MetadataRefreshTarget::Tv { series_id } => (MediaDomain::Tv, series_id),
        MetadataRefreshTarget::Movies { movie_id } => (MediaDomain::Movies, movie_id),
    }
}

async fn enqueue_rescan(tx: &Connection, command: &MetadataCommand) -> Result<()> {
    use crate::import_policy::RescanAfterRefresh;
    let (media, id) = owner(command.target);
    let policy = crate::import_policy::read(tx, media).await.map_err(|_| {
        Error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "import_policy_unavailable",
        )
    })?;
    match policy.media_management.rescan_after_refresh {
        RescanAfterRefresh::Never => return Ok(()),
        RescanAfterRefresh::AfterManual
            if tx
                .query(
                    "SELECT 1 FROM library_refresh_children b LEFT JOIN library_refresh_schedules s ON b.command_id=s.command_id WHERE b.command_id=? AND coalesce(s.manual_pass,0)=0",
                    [command.id.to_string()],
                )
                .await?
                .next()
                .await?
                .is_some() =>
        {
            return Ok(());
        }
        _ => (),
    }
    let input = rescan::RescanInput {
        target_id: Some(id),
        priority: CommandPriority::Normal,
    };
    match rescan::enqueue(tx, media, input).await {
        Err(Error(_, "rescan_target_busy" | "command_history_full")) => {
            let (_, series, movie, _) = command.target.parts();
            tx.execute("INSERT INTO pending_refresh_rescans(series_id,movie_id,retry_at) VALUES(?,?,?) ON CONFLICT DO NOTHING",params![series,movie,now()?]).await?;
            Ok(())
        }
        other => other.map(drop),
    }
}

// One deferred target per worker turn. Rotate busy targets behind the other due rows.
async fn retry_rescans(tx: &Connection, timestamp: i64) -> Result<()> {
    let Some(r)=tx.query("SELECT id,series_id,movie_id FROM pending_refresh_rescans WHERE retry_at<=? ORDER BY retry_at,id LIMIT 1",[timestamp]).await?.next().await? else {return Ok(())};
    let row: i64 = r.get(0)?;
    let (media, id) = match r.get::<Option<i64>>(1)? {
        Some(id) => (MediaDomain::Tv, id),
        None => (MediaDomain::Movies, r.get::<i64>(2)?),
    };
    let input = rescan::RescanInput {
        target_id: Some(id),
        priority: CommandPriority::Normal,
    };
    match rescan::enqueue(tx, media, input).await {
        Ok(_) => {
            tx.execute("DELETE FROM pending_refresh_rescans WHERE id=?", [row])
                .await?;
        }
        Err(Error(_, code)) => {
            eprintln!("event=metadata_rescan_deferred id={row} code={code}");
            tx.execute(
                "UPDATE pending_refresh_rescans SET retry_at=?+30 WHERE id=?",
                params![timestamp, row],
            )
            .await?;
        }
    }
    Ok(())
}

async fn publish(
    db: &Arc<Database>,
    command: &MetadataCommand,
    result: std::result::Result<refresh::Details, Failure>,
    tv_context: Option<(&str, &str)>,
) -> Result<()> {
    let c = connection(db).await?;
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await?;
    let outcome=async {
        let Some(current)=retained(&tx,command.id).await? else{return Ok(None)};
        if !matches!(current.status,CommandStatus::Running){return Ok(None)}
        // Do not publish a response fetched before a locale or seasonType change, including a 404.
        if let Some((language, order)) = tv_context {
            let current_lang = crate::metadata::tv_source::language(&tx,Some(command.external_id)).await
                .map_err(|_|Error(StatusCode::INTERNAL_SERVER_ERROR,"command_storage_error"))?;
            if current_lang != language {
                return Err(Error(StatusCode::CONFLICT,"target_changed"));
            }
            if let MetadataRefreshTarget::Tv { series_id } = command.target {
                let current_order = tv_season_type(&tx, series_id).await?;
                if current_order != order {
                    return Err(Error(StatusCode::CONFLICT, "target_changed"));
                }
            }
        }
        let current_target=refresh::capture(&tx,command.target.writer()).await;
        let result=match current_target {
            Ok(value) if value==command.captured()=>result,
            Ok(_)|Err(refresh::Error::TargetChanged)|Err(refresh::Error::Conflict)=>Err(Failure{actual_not_found:false,code:"target_changed",retryable:false,retry_after:None}),
            Err(refresh::Error::Storage)=>return Err(Error(StatusCode::INTERNAL_SERVER_ERROR,"command_storage_error")),
        };
        match result {
            Ok(details)=>{
                let count=refresh::apply(&tx,&command.captured(),details).await.map_err(capture_error)?;
                // Settlement clears the pass link. Read its origin first.
                let scan=enqueue_rescan(&tx,command).await;
                // Commit accepted work with the refresh, but never fail metadata on scan refusal.
                if let Err(Error(_,code))=scan {
                    eprintln!("event=metadata_rescan_not_queued command_id={} error_code={code}",command.id);
                }
                tx.execute("UPDATE metadata_refresh_commands SET status='succeeded',completed_at=?,records_updated=? WHERE id=?",params![now()?,i64::from(count),command.id.to_string()]).await?;
            },
            Err(error)=>{
                // Only an actual refresh HTTP404, after the running/identity fences above,
                // can mark this captured owner deleted. Settlement must commit with it.
                if error.actual_not_found {
                    let (sql,id)=match command.target {
                        MetadataRefreshTarget::Tv{series_id}=>("UPDATE series SET status='deleted' WHERE id=?",series_id),
                        MetadataRefreshTarget::Movies{..}=>("UPDATE movie_metadata SET status='deleted' WHERE id=?",command.metadata_id.ok_or(Error(StatusCode::CONFLICT,"target_changed"))?),
                    };
                    tx.execute(sql,[id]).await?;
                }
                failure(&tx,command,error).await?;
            },
        }
        Ok(Some(read(&tx,command.id).await?))
    }.await;
    // A writer error can follow writes. Roll back every fact before settling its static failure.
    let settled = match finish(tx, outcome).await {
        Err(Error(_, code @ ("metadata_conflict" | "target_changed"))) => {
            let tx = c
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .await?;
            let outcome = async {
                let Some(current) = retained(&tx, command.id).await? else {
                    return Ok(None);
                };
                if !matches!(current.status, CommandStatus::Running) {
                    return Ok(None);
                }
                failure(
                    &tx,
                    command,
                    Failure {
                        actual_not_found: false,
                        code,
                        retryable: false,
                        retry_after: None,
                    },
                )
                .await?;
                Ok(Some(read(&tx, command.id).await?))
            }
            .await;
            finish(tx, outcome).await?
        }
        other => other?,
    };
    if let Some(settled) = settled {
        if matches!(settled.status, CommandStatus::Succeeded) {
            let (media, id) = owner(settled.target);
            if let Err(e) = crate::import::folders::maintain(db, &c, media, id, None).await {
                eprintln!(
                    "event=metadata_folder_failed command_id={} code={}",
                    command.id,
                    e.code()
                );
            }
        }
        eprintln!(
            "event=metadata_command_settled command_id={} media_type={} status={} error_code={}",
            settled.id,
            settled.target.parts().0,
            settled.status.text(),
            settled.error_code.as_deref().unwrap_or("none")
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A movie list cleanup is removing refuses new refreshes until its effect settles.
    #[tokio::test]
    async fn a_movie_under_list_cleanup_refuses_a_refresh() {
        let dir = std::env::temp_dir().join(format!("hrrdarr-metadata-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let db = Database::open_local(&dir.join("library.db")).await.unwrap();
        let c = db.connect().await.unwrap();
        let target = MetadataRefreshTarget::Movies { movie_id: 7 };
        for (result, refused) in [("running", true), ("admitted", true), ("applied", false)] {
            c.execute("DELETE FROM list_cleanup_effects", ())
                .await
                .unwrap();
            c.execute(
                "INSERT INTO list_cleanup_effects(media_type,generation,owner_id,external_id,list_id,mode,result)
                 VALUES('movies',1,7,81,'list','remove_delete_files',?)",
                [result],
            )
            .await
            .unwrap();
            let code = enqueue(&c, target, CommandPriority::Normal, 1)
                .await
                .err()
                .map(|e| e.1);
            assert_eq!(
                code == Some("list_cleanup_active"),
                refused,
                "{result}: {code:?}"
            );
        }
        drop(c);
        drop(db);
        let _ = std::fs::remove_dir_all(dir);
    }
}
