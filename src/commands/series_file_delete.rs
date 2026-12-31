//! Durable series-wide file deletion command (cmd.009 DeleteSeriesFilesCommand).
//! Deletes every active episode file belonging to the series through the journaled file
//! deletion engine while retaining the series, seasons, and episode records.
use super::*;
use crate::recycle_bin::{
    self,
    deletion::{self, Mode},
};
use libsql::{Row, params::IntoParams};
type Db = State<Arc<Database>>;
type Q = std::result::Result<Query<Empty>, QueryRejection>;
type Body = std::result::Result<Json<Request>, JsonRejection>;

#[derive(Deserialize)]
#[serde(untagged)]
enum Request {
    Single(CommandInput),
    Batch(BatchInput),
}

#[derive(Serialize)]
#[serde(untagged)]
enum Admission {
    Single(CommandResponse),
    Batch(Vec<CommandResponse>),
}

#[derive(Deserialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
#[ts(rename = "SeriesFileDeleteBatchInput")]
pub struct BatchInput {
    pub series_ids: Vec<i64>,
    #[serde(default)]
    #[ts(optional)]
    pub priority: Option<CommandPriority>,
}
#[derive(Clone, Copy, Deserialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
#[ts(rename = "SeriesFileDeleteCommandInput")]
pub struct CommandInput {
    pub series_id: i64,
    #[serde(default)]
    #[ts(optional)]
    pub priority: Option<CommandPriority>,
}
#[derive(Clone, Serialize, ts_rs::TS)]
#[ts(rename = "SeriesFileDeleteCommand")]
pub struct CommandResponse {
    pub id: Uuid,
    pub series_id: i64,
    pub priority: CommandPriority,
    pub status: CommandStatus,
    pub attempts: u8,
    pub next_attempt_at: i64,
    pub created_at: i64,
    pub started_at: Option<i64>,
    pub completed_at: Option<i64>,
    pub error_code: Option<String>,
    pub files_deleted: i64,
}
const COLS: &str = "id,series_id,priority,status,attempts,next_attempt_at,created_at,started_at,completed_at,error_code,files_deleted";
const ACTIVE_SQL: &str = "SELECT id,series_id,priority,status,attempts,next_attempt_at,created_at,started_at,completed_at,error_code,files_deleted FROM series_file_delete_commands WHERE series_id=? AND status IN ('queued','running','retry_wait')";
const NOT_FOUND: Error = Error(StatusCode::NOT_FOUND, "command_not_found");
async fn one(c: &Connection, q: &str, p: impl IntoParams) -> Result<Option<Row>> {
    Ok(c.query(q, p).await?.next().await?)
}
fn row(r: Row) -> Result<CommandResponse> {
    let p = [CommandPriority::Normal, CommandPriority::High];
    Ok(CommandResponse {
        id: Uuid::parse_str(&r.get::<String>(0)?).map_err(|_| bad())?,
        series_id: r.get(1)?,
        priority: p[usize::from(r.get::<i64>(2)? == 1)],
        status: CommandStatus::parse(&r.get::<String>(3)?)?,
        attempts: r.get::<i64>(4)? as u8,
        next_attempt_at: r.get(5)?,
        created_at: r.get(6)?,
        started_at: r.get(7)?,
        completed_at: r.get(8)?,
        error_code: r.get(9)?,
        files_deleted: r.get(10)?,
    })
}
async fn read(c: &Connection, id: Uuid) -> Result<CommandResponse> {
    let q = format!("SELECT {COLS} FROM series_file_delete_commands WHERE id=?");
    row(one(c, &q, [id.to_string()]).await?.ok_or(NOT_FOUND)?)
}
// The caller holds a write transaction. Only newly queued commands belong to this batch
// for cancellation; an already-active deletion may have been requested independently.
pub(crate) async fn admit_batch(
    c: &Connection,
    input: BatchInput,
    at: i64,
) -> Result<Vec<(CommandResponse, bool)>> {
    let ids = input.series_ids;
    if ids.is_empty()
        || ids.len() > 200
        || ids.iter().collect::<std::collections::HashSet<_>>().len() != ids.len()
    {
        return Err(bad());
    }
    let mut commands = Vec::with_capacity(ids.len());
    for series_id in ids {
        let command = CommandInput {
            series_id,
            priority: input.priority,
        };
        commands.push(admit(c, command, at).await?);
    }
    Ok(commands)
}

async fn admit(c: &Connection, input: CommandInput, at: i64) -> Result<(CommandResponse, bool)> {
    let sid = input.series_id;
    if !(1..=MAX_REVISION).contains(&sid) {
        return Err(bad());
    }
    let nf = Error(StatusCode::NOT_FOUND, "series_not_found");
    one(c, "SELECT 1 FROM series WHERE id=?", [sid])
        .await?
        .ok_or(nf)?;
    if let Some(r) = one(c, ACTIVE_SQL, [sid]).await? {
        return Ok((row(r)?, false));
    }
    let cnt = "SELECT count(*) FROM series_file_delete_commands WHERE status IN ('queued','running','retry_wait')";
    if one(c, cnt, ()).await?.ok_or_else(bad)?.get::<i64>(0)? >= MAX_COMMANDS {
        return Err(Error(StatusCode::TOO_MANY_REQUESTS, "command_history_full"));
    }
    let prio = input.priority.unwrap_or(CommandPriority::Normal).number();
    let id = Uuid::new_v4();
    let sql = "INSERT INTO series_file_delete_commands(id,series_id,priority,status,attempts,next_attempt_at,created_at,files_deleted) VALUES(?,?,?,'queued',0,?,?,0)";
    c.execute(sql, params![id.to_string(), sid, prio, at, at])
        .await?;
    Ok((read(c, id).await?, true))
}
pub(super) fn router(db: Arc<Database>) -> Router {
    Router::new()
        .route("/api/v1/tv/series-file-delete-commands", post(create))
        .route("/api/v1/tv/series-file-delete-commands/{id}", get(detail))
        .layer(DefaultBodyLimit::max(8192))
        .with_state(db)
}
async fn create(State(db): Db, q: Q, body: Body) -> Result<(StatusCode, Json<Admission>)> {
    q.map_err(|_| bad())?;
    let input = body.map_err(|_| bad())?.0;
    let c = connection(&db).await?;
    let tx = db.begin_write(&c).await?;
    let out = async {
        bounded(match input {
            Request::Single(input) => Admission::Single(admit(&tx, input, now()?).await?.0),
            Request::Batch(input) => Admission::Batch(
                admit_batch(&tx, input, now()?)
                    .await?
                    .into_iter()
                    .map(|(command, _)| command)
                    .collect(),
            ),
        })
    }
    .await;
    Ok((StatusCode::ACCEPTED, finish(tx, out).await?))
}
async fn detail(State(db): Db, Path(id): Path<String>, q: Q) -> Result<Json<CommandResponse>> {
    q.map_err(|_| bad())?;
    let id = Uuid::parse_str(&id).map_err(|_| bad())?;
    bounded(read(&*connection(&db).await?, id).await?)
}
pub(super) async fn recover(c: &Connection, at: i64, code: &str) -> Result<()> {
    let sql = "UPDATE series_file_delete_commands SET status=CASE WHEN attempts<3 THEN 'retry_wait' ELSE 'failed' END,next_attempt_at=?,completed_at=CASE WHEN attempts<3 THEN NULL ELSE ? END,error_code=? WHERE status='running'";
    c.execute(sql, params![at, at, normalize_code(code)])
        .await?;
    Ok(())
}
pub(super) async fn claim(c: &Connection, id: Uuid, at: i64) -> Result<CommandResponse> {
    let sql = "UPDATE series_file_delete_commands SET status='running',attempts=attempts+1,started_at=?,error_code=NULL WHERE id=?";
    c.execute(sql, params![at, id.to_string()]).await?;
    read(c, id).await
}
fn normalize_code(code: &str) -> &str {
    if !code.is_empty()
        && code.len() <= 64
        && code
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
    {
        code
    } else {
        "file_delete_failed"
    }
}
fn is_retryable(code: &str) -> bool {
    matches!(
        code,
        "import_busy"
            | "library_busy"
            | "file_reserved_by_import"
            | "file_deletion_pending"
            | "file_changed"
            | "recycle_bin_changed"
            | "recycle_bin_configured"
            | "recycle_bin_not_configured"
            | "recycle_bin_storage_error"
            | "file_delete_internal"
            | "filesystem_error"
            | "recycle_source_cleanup_pending"
            | "file_delete_recovery_pending"
    )
}
async fn settle_succeeded(c: &Connection, id: Uuid, deleted: i64) -> Result<()> {
    c.execute(
        "UPDATE series_file_delete_commands SET status='succeeded',completed_at=?,error_code=NULL,files_deleted=? WHERE id=? AND status='running'",
        params![now()?, deleted, id.to_string()],
    )
    .await?;
    Ok(())
}
async fn settle_failed(c: &Connection, id: Uuid, deleted: i64, code: &str) -> Result<()> {
    c.execute(
        "UPDATE series_file_delete_commands SET status='failed',completed_at=?,error_code=?,files_deleted=? WHERE id=? AND status='running'",
        params![now()?, normalize_code(code), deleted, id.to_string()],
    )
    .await?;
    Ok(())
}
async fn settle_retry_or_fail(
    c: &Connection,
    cmd: &CommandResponse,
    deleted: i64,
    code: &str,
) -> Result<()> {
    let code = normalize_code(code);
    let ts = now()?;
    if cmd.attempts < 3 {
        let jitter = i64::from(Uuid::new_v4().as_bytes()[0] % 3);
        let delay = (1i64 << cmd.attempts) + jitter;
        c.execute(
            "UPDATE series_file_delete_commands SET status='retry_wait',next_attempt_at=?,error_code=?,files_deleted=? WHERE id=? AND status='running'",
            params![ts + delay, code, deleted, cmd.id.to_string()],
        )
        .await?;
    } else {
        settle_failed(c, cmd.id, deleted, code).await?;
    }
    Ok(())
}
async fn active_file_ids(c: &Connection, series_id: i64) -> Result<Vec<i64>> {
    let sql = format!(
        "SELECT f.id FROM episode_files f WHERE f.series_id=?1 AND {} ORDER BY f.id",
        crate::media_files::active_file_sql("tv")
    );
    let mut rows = c.query(&sql, [series_id]).await?;
    let mut ids = Vec::new();
    while let Some(r) = rows.next().await? {
        ids.push(r.get::<i64>(0)?);
    }
    Ok(ids)
}
async fn current_mode(c: &Connection) -> std::result::Result<Mode, &'static str> {
    let settings = recycle_bin::read(c, MediaDomain::Tv)
        .await
        .map_err(|e| e.code())?;
    Ok(if settings.path.is_some() {
        Mode::Recycle
    } else {
        Mode::Permanent
    })
}
pub(super) async fn run_one(db: &Arc<Database>, cmd: CommandResponse) -> Result<()> {
    let c = connection(db).await?;
    let mut deleted = cmd.files_deleted;
    if !db.permits_local_imports() {
        return settle_failed(&c, cmd.id, deleted, "file_delete_local_ownership_required").await;
    }
    if one(&c, "SELECT 1 FROM series WHERE id=?", [cmd.series_id])
        .await?
        .is_none()
    {
        return settle_failed(&c, cmd.id, deleted, "target_changed").await;
    }
    let file_ids = active_file_ids(&c, cmd.series_id).await?;
    for file_id in file_ids {
        // Re-check policy per file so recycle-bin changes between files or retries are honored.
        let mut attempts_for_mode = 0;
        loop {
            let mode = match current_mode(&c).await {
                Ok(mode) => mode,
                Err(code) => {
                    return if is_retryable(code) {
                        settle_retry_or_fail(&c, &cmd, deleted, code).await
                    } else {
                        settle_failed(&c, cmd.id, deleted, code).await
                    };
                }
            };
            match deletion::delete_files(db.clone(), MediaDomain::Tv, vec![file_id], mode).await {
                Ok(batch) => {
                    deleted = deleted.saturating_add(batch.deletions.len() as i64);
                    // Checkpoint progress after each completed file so restart recovery retains it.
                    c.execute(
                        "UPDATE series_file_delete_commands SET files_deleted=? WHERE id=? AND status='running'",
                        params![deleted, cmd.id.to_string()],
                    )
                    .await?;
                    break;
                }
                Err(err) => {
                    let code = err.code();
                    if code == "file_not_found" {
                        if one(&c, "SELECT 1 FROM series WHERE id=?", [cmd.series_id])
                            .await?
                            .is_none()
                        {
                            return settle_failed(&c, cmd.id, deleted, "target_changed").await;
                        }
                        break;
                    }
                    if matches!(
                        code,
                        "recycle_bin_configured"
                            | "recycle_bin_not_configured"
                            | "recycle_bin_changed"
                    ) && attempts_for_mode == 0
                    {
                        attempts_for_mode += 1;
                        continue;
                    }
                    if is_retryable(code) {
                        return settle_retry_or_fail(&c, &cmd, deleted, code).await;
                    }
                    return settle_failed(&c, cmd.id, deleted, code).await;
                }
            }
        }
    }
    settle_succeeded(&c, cmd.id, deleted).await
}
