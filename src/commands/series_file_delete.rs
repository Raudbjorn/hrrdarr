//! Durable series-wide file deletion command scaffold (cmd.009 DeleteSeriesFilesCommand).
use super::*;
use libsql::{Row, params::IntoParams};
type Db = State<Arc<Database>>;
type Q = std::result::Result<Query<Empty>, QueryRejection>;
type Body = std::result::Result<Json<CommandInput>, JsonRejection>;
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
pub(crate) async fn admit(c: &Connection, input: CommandInput, at: i64) -> Result<CommandResponse> {
    let sid = input.series_id;
    if !(1..=MAX_REVISION).contains(&sid) {
        return Err(bad());
    }
    let nf = Error(StatusCode::NOT_FOUND, "series_not_found");
    one(c, "SELECT 1 FROM series WHERE id=?", [sid])
        .await?
        .ok_or(nf)?;
    if let Some(r) = one(c, ACTIVE_SQL, [sid]).await? {
        return row(r);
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
    read(c, id).await
}
pub(super) fn router(db: Arc<Database>) -> Router {
    Router::new()
        .route("/api/v1/tv/series-file-delete-commands", post(create))
        .route("/api/v1/tv/series-file-delete-commands/{id}", get(detail))
        .layer(DefaultBodyLimit::max(8192))
        .with_state(db)
}
async fn create(State(db): Db, q: Q, body: Body) -> Result<(StatusCode, Json<CommandResponse>)> {
    q.map_err(|_| bad())?;
    let c = connection(&db).await?;
    let tx = db.begin_write(&c).await?;
    let input = body.map_err(|_| bad())?.0;
    let out = async { bounded(admit(&tx, input, now()?).await?) }.await;
    Ok((StatusCode::ACCEPTED, finish(tx, out).await?))
}
async fn detail(State(db): Db, Path(id): Path<String>, q: Q) -> Result<Json<CommandResponse>> {
    q.map_err(|_| bad())?;
    let id = Uuid::parse_str(&id).map_err(|_| bad())?;
    bounded(read(&*connection(&db).await?, id).await?)
}
pub(super) async fn recover(c: &Connection, at: i64, code: &str) -> Result<()> {
    let sql = "UPDATE series_file_delete_commands SET status=CASE WHEN attempts<3 THEN 'retry_wait' ELSE 'failed' END,next_attempt_at=?,completed_at=CASE WHEN attempts<3 THEN NULL ELSE ? END,error_code=? WHERE status='running'";
    c.execute(sql, params![at, at, code]).await?;
    Ok(())
}
pub(super) async fn claim(c: &Connection, id: Uuid, at: i64) -> Result<CommandResponse> {
    let sql = "UPDATE series_file_delete_commands SET status='running',attempts=attempts+1,started_at=?,error_code=NULL WHERE id=?";
    c.execute(sql, params![at, id.to_string()]).await?;
    read(c, id).await
}
pub(super) async fn run_one(db: &Arc<Database>, cmd: CommandResponse) -> Result<()> {
    let c = connection(db).await?;
    let has = one(&c, "SELECT 1 FROM series WHERE id=?", [cmd.series_id]).await?;
    let (st, ec) = has.map_or(("failed", Some("target_changed")), |_| ("succeeded", None));
    let sql = "UPDATE series_file_delete_commands SET status=?,completed_at=?,error_code=?,files_deleted=0 WHERE id=? AND status='running'";
    c.execute(sql, params![st, now()?, ec, cmd.id.to_string()])
        .await?;
    Ok(())
}
