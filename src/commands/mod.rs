//! Durable locally owned commands, including guarded RSS submission receipts.
use crate::{
    api::{ApiErrorEnvelope, ApiPage, MediaDomain},
    db::Database,
    providers::{MAX_REFRESH_BYTES, MAX_REFRESH_ITEMS},
};
use axum::{
    Json, Router,
    extract::{
        DefaultBodyLimit, Path, Query, State,
        rejection::{JsonRejection, QueryRejection},
    },
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{get, post},
};
use libsql::{Connection, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use std::{
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};
use uuid::Uuid;

pub mod backup;
pub mod blocklist;
pub mod client_control;
pub mod collection_refresh;
mod collection_search;
pub(crate) mod compat;
mod diagnostic;
pub mod discovery_refresh;
pub mod downloaded_scan;
pub mod failures;
pub mod housekeeping;
pub mod manual_import;
pub mod metadata;
pub mod names;
pub mod processing;
mod znab_policy;
pub(crate) use processing::requeue_mapping_blocked;
pub mod quality_reset;
pub mod recycle_cleanup;
pub mod rename;
pub mod rescan;
pub mod rss;
pub mod scene_refresh;
pub use scene_refresh::sync_sonarr_cloud;
pub mod search;
pub mod series_file_delete;
pub mod tasks;
mod worker;
pub use worker::{
    Driver, IterationFailed, Runtime, start, start_driven, start_driven_with_metadata,
    start_with_metadata,
};

pub(crate) const MAX_COMMANDS: i64 = 1024;
/// Keep room for recent outcomes even when every active slot is in use.
pub(crate) const V3_COMMAND_WINDOW: i64 = 2 * MAX_COMMANDS;
const MIN_DOWNLOAD_REFRESH_SECONDS: u32 = 60;
const SCHEDULE_RETRY_SECONDS: i64 = 60;
const MAX_SNAPSHOTS: i64 = 64;
const MAX_BYTES: usize = 1024 * 1024;
const MAX_REVISION: i64 = 9007199254740991;

#[derive(Debug)]
pub struct Error(pub(crate) StatusCode, pub(crate) &'static str);
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.1)
    }
}
impl std::error::Error for Error {}
impl IntoResponse for Error {
    fn into_response(self) -> Response {
        (self.0, Json(ApiErrorEnvelope::new(self.1, self.1))).into_response()
    }
}
/// Whether list cleanup is removing `movie` (its effect admitted or running). A command
/// admitted for it meanwhile would hold retirement after its files are gone, so owner-scoped
/// admissions refuse or skip it.
pub(crate) async fn list_cleanup_active(c: &Connection, movie: i64) -> Result<bool> {
    Ok(c.query(
        "SELECT 1 FROM list_cleanup_effects WHERE media_type='movies' AND owner_id=? AND result IN ('admitted','running') LIMIT 1",
        [movie],
    )
    .await?
    .next()
    .await?
    .is_some())
}
impl From<libsql::Error> for Error {
    fn from(error: libsql::Error) -> Self {
        eprintln!(
            "event=command_storage_error kind={:?} detail={error}",
            std::mem::discriminant(&error)
        );
        Self(StatusCode::INTERNAL_SERVER_ERROR, "command_storage_error")
    }
}
type Result<T> = std::result::Result<T, Error>;
fn bad() -> Error {
    Error(StatusCode::BAD_REQUEST, "invalid_command_request")
}
fn conflict() -> Error {
    Error(StatusCode::CONFLICT, "command_conflict")
}
/// Every command table admitted through the shared 1024-row capacity pool (see each
/// `*_admit` trigger) must be counted here; a table left out here can still be inserted
/// past the trigger's own limit undetected by any pre-check. Only non-terminal rows count
/// (migration 0033): capacity bounds concurrent/pending work independently of history
/// retention. Health retains 128 terminal rows; other command histories remain retained.
/// Counting either terminal history here would let ordinary scheduled churn exhaust the pool.
const COMMAND_CAPACITY_SQL: &str = "SELECT (SELECT count(*) FROM commands WHERE status IN ('queued','running','retry_wait'))+(SELECT count(*) FROM metadata_refresh_commands WHERE status IN ('queued','running','retry_wait'))+(SELECT count(*) FROM blocklist_clear_commands WHERE status IN ('queued','running','retry_wait'))+(SELECT count(*) FROM rss_commands WHERE status IN ('queued','running','retry_wait'))+(SELECT count(*) FROM search_commands WHERE status IN ('queued','running','retry_wait'))+(SELECT count(*) FROM manual_import_commands WHERE status IN ('queued','running','retry_wait'))+(SELECT count(*) FROM quality_reset_commands WHERE status IN ('queued','running','retry_wait'))+(SELECT count(*) FROM rescan_commands WHERE status IN ('queued','running','retry_wait'))+(SELECT count(*) FROM health_commands WHERE status IN ('queued','running','retry_wait'))+(SELECT count(*) FROM downloaded_scan_commands WHERE status IN ('queued','running','retry_wait'))+(SELECT count(*) FROM recycle_bin_cleanup_commands WHERE status IN ('queued','running','retry_wait'))+(SELECT count(*) FROM rename_commands WHERE status IN ('queued','running','retry_wait'))";
pub(crate) async fn command_capacity(c: &Connection) -> Result<i64> {
    Ok(c.query(COMMAND_CAPACITY_SQL, ())
        .await?
        .next()
        .await?
        .ok_or_else(bad)?
        .get::<i64>(0)?)
}
fn domain(value: MediaDomain) -> &'static str {
    match value {
        MediaDomain::Tv => "tv",
        MediaDomain::Movies => "movies",
    }
}
#[cfg(test)]
tokio::task_local! {
    static TEST_COMMAND_NOW: i64;
}
pub(crate) fn now() -> Result<i64> {
    #[cfg(test)]
    if let Ok(timestamp) = TEST_COMMAND_NOW.try_with(|&timestamp| timestamp) {
        return Ok(timestamp);
    }
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|v| i64::try_from(v.as_secs()).ok())
        .filter(|v| *v < MAX_REVISION - 86400)
        .ok_or(Error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "command_clock_error",
        ))
}
fn bounded<T: Serialize>(value: T) -> Result<Json<T>> {
    if serde_json::to_vec(&value).map_err(|_| bad())?.len() > MAX_BYTES {
        return Err(Error(
            StatusCode::PAYLOAD_TOO_LARGE,
            "command_response_limit",
        ));
    }
    Ok(Json(value))
}
#[derive(Clone, Copy, Deserialize, Serialize, ts_rs::TS)]
#[serde(rename_all = "snake_case")]
pub enum CommandName {
    RefreshDownloads,
}
// A deprecated spelling is valid only on input. Receipts and stored command names
// continue to expose the one operation the worker can execute.
#[derive(Clone, Copy, Deserialize, ts_rs::TS)]
#[serde(rename_all = "snake_case")]
pub enum CommandInputName {
    RefreshDownloads,
    CheckForFinishedDownload,
}
#[derive(Clone, Copy, Deserialize, Serialize, ts_rs::TS)]
#[serde(rename_all = "snake_case")]
pub enum CommandPriority {
    Normal,
    High,
}
impl CommandPriority {
    pub(crate) fn number(self) -> i64 {
        match self {
            Self::Normal => 0,
            Self::High => 1,
        }
    }
}
#[derive(Clone, Copy, Deserialize, Serialize, ts_rs::TS, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CommandStatus {
    Queued,
    Running,
    RetryWait,
    Succeeded,
    Failed,
    Cancelled,
}
#[derive(Clone, Copy, Deserialize, Serialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
pub struct RefreshTarget {
    pub provider_id: Uuid,
    pub media_type: MediaDomain,
}
#[derive(Deserialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
pub struct CommandInput {
    pub name: CommandInputName,
    pub target: RefreshTarget,
    pub provider_revision: i64,
    pub priority: CommandPriority,
}
#[derive(Clone, Copy, Serialize, ts_rs::TS)]
#[serde(rename_all = "snake_case")]
pub enum CommandOrigin {
    LegacyUnknown,
    Automatic,
    Manual,
}
impl CommandOrigin {
    fn text(self) -> &'static str {
        match self {
            Self::LegacyUnknown => "legacy_unknown",
            Self::Automatic => "automatic",
            Self::Manual => "manual",
        }
    }
}
#[derive(Serialize, ts_rs::TS)]
pub struct Command {
    pub id: Uuid,
    pub name: CommandName,
    pub target: RefreshTarget,
    pub provider_revision: i64,
    pub priority: CommandPriority,
    pub status: CommandStatus,
    pub attempts: u8,
    pub next_attempt_at: i64,
    pub created_at: i64,
    pub started_at: Option<i64>,
    pub completed_at: Option<i64>,
    pub error_code: Option<String>,
    pub items_observed: u16,
    pub origin: CommandOrigin,
    pub manual_bypass: bool,
    // Computed at read time; suppression never rewrites the command state or due time.
    pub suppression_reason: Option<String>,
    pub suppression_until: Option<i64>,
    pub provider_name: Option<String>,
}
#[derive(Deserialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
pub struct CommandQuery {
    #[ts(optional)]
    pub media_type: Option<MediaDomain>,
    #[ts(optional)]
    pub status: Option<CommandStatus>,
    #[serde(default = "default_limit")]
    #[ts(as = "Option<u16>", optional)]
    pub limit: u16,
    #[serde(default)]
    #[ts(as = "Option<u32>", optional)]
    pub offset: u32,
}
fn default_limit() -> u16 {
    50
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Empty {}
#[derive(Deserialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
pub struct RefreshScheduleInput {
    pub target: RefreshTarget,
    #[serde(deserialize_with = "required_nullable")]
    pub revision: Option<i64>,
    pub provider_revision: i64,
    pub enabled: bool,
    pub interval_seconds: u32,
}
pub(super) fn present<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(
    d: D,
) -> std::result::Result<Option<T>, D::Error> {
    T::deserialize(d).map(Some)
}
fn required_nullable<'de, T: Deserialize<'de>, D: serde::Deserializer<'de>>(
    d: D,
) -> std::result::Result<Option<T>, D::Error> {
    Option::<T>::deserialize(d)
}
#[derive(Clone, Copy, Serialize, ts_rs::TS)]
#[serde(rename_all = "snake_case")]
pub enum RefreshScheduleIntent {
    Inherited,
    Explicit,
}
#[derive(Deserialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
pub struct RefreshScheduleReset {
    pub target: RefreshTarget,
    #[serde(deserialize_with = "required_nullable")]
    pub revision: Option<i64>,
    pub provider_revision: i64,
}
#[derive(Serialize, ts_rs::TS)]
pub struct RefreshSchedule {
    pub provider_name: Option<String>,
    pub intent: RefreshScheduleIntent,
    pub requested_enabled: Option<bool>,
    pub target: RefreshTarget,
    pub revision: i64,
    pub provider_revision: i64,
    pub enabled: bool,
    pub interval_seconds: u32,
    pub next_run_at: i64,
    pub last_run_at: Option<i64>,
    pub error_code: Option<String>,
}
#[derive(Clone, Copy, Deserialize, ts_rs::TS)]
#[serde(rename_all = "snake_case")]
pub enum QueueSort {
    Name,
    Progress,
    Status,
}
#[derive(Deserialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
pub struct QueueQuery {
    pub provider_id: Uuid,
    pub media_type: MediaDomain,
    #[ts(optional)]
    pub q: Option<String>,
    #[ts(optional)]
    pub sort: Option<QueueSort>,
    #[ts(optional)]
    pub descending: Option<bool>,
    #[serde(default = "default_limit")]
    #[ts(as = "Option<u16>", optional)]
    pub limit: u16,
    #[serde(default)]
    #[ts(as = "Option<u32>", optional)]
    pub offset: u32,
}
#[derive(Serialize, ts_rs::TS)]
pub struct QueueObservation {
    pub can_mark_failed: bool,
    pub failed: bool,
    /// No replacement was searched for this failed download, and one can be requested.
    pub can_replace: bool,
    pub association: Option<crate::db::MediaTarget>,
    pub association_name: Option<names::TargetName>,
    pub receipt_id: Option<Uuid>,
    pub processing: Option<processing::ProcessingStatus>,
    /// Why the import is blocked.
    pub import_reasons: Vec<String>,
    pub client_actions: Vec<client_control::ClientControlAction>,
    pub last_control: Option<client_control::ClientControlResult>,
    pub download: crate::providers::qbittorrent::DownloadItem,
}
#[derive(Serialize, ts_rs::TS)]
pub struct QueueSnapshot {
    pub failed_at: Option<i64>,
    pub refresh_error: Option<String>,
    pub target: RefreshTarget,
    pub provider_revision: i64,
    pub observed_at: i64,
    pub command_id: Option<Uuid>,
    pub items: Vec<QueueObservation>,
    pub total: u16,
    pub limit: u16,
    pub offset: u32,
}

impl CommandStatus {
    pub(crate) fn text(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Running => "running",
            Self::RetryWait => "retry_wait",
            Self::Succeeded => "succeeded",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }
    pub(crate) fn parse(value: &str) -> Result<Self> {
        match value {
            "queued" => Ok(Self::Queued),
            "running" => Ok(Self::Running),
            "retry_wait" => Ok(Self::RetryWait),
            "succeeded" => Ok(Self::Succeeded),
            "failed" => Ok(Self::Failed),
            "cancelled" => Ok(Self::Cancelled),
            _ => Err(bad()),
        }
    }
}
const COMMAND_COLUMNS: &str = "id,provider_id,media_type,provider_revision,priority,status,attempts,next_attempt_at,created_at,started_at,completed_at,error_code,items_observed,origin,manual_bypass,CASE WHEN status IN ('queued','retry_wait') AND origin='automatic' AND manual_bypass=0 THEN (SELECT b.disabled_until FROM download_client_status b JOIN providers p ON p.id=b.provider_id JOIN provider_scopes s ON s.provider_id=p.id AND s.media_type=b.media_type WHERE b.provider_id=commands.provider_id AND b.media_type=commands.media_type AND b.config_revision=commands.provider_revision AND p.revision=b.config_revision AND p.enabled=1 AND p.implementation IN (SELECT implementation FROM provider_implementations WHERE kind='download_client') AND b.disabled_until>unixepoch()) END,(SELECT name FROM providers WHERE id=commands.provider_id)";
fn command_row(row: libsql::Row) -> Result<Command> {
    Ok(Command {
        id: Uuid::parse_str(&row.get::<String>(0)?).map_err(|_| bad())?,
        name: CommandName::RefreshDownloads,
        target: RefreshTarget {
            provider_id: Uuid::parse_str(&row.get::<String>(1)?).map_err(|_| bad())?,
            media_type: MediaDomain::parse(&row.get::<String>(2)?).map_err(|_| bad())?,
        },
        provider_revision: row.get(3)?,
        priority: if row.get::<i64>(4)? == 1 {
            CommandPriority::High
        } else {
            CommandPriority::Normal
        },
        status: CommandStatus::parse(&row.get::<String>(5)?)?,
        attempts: row.get::<i64>(6)? as u8,
        next_attempt_at: row.get(7)?,
        created_at: row.get(8)?,
        started_at: row.get(9)?,
        completed_at: row.get(10)?,
        error_code: row.get(11)?,
        items_observed: row.get::<i64>(12)? as u16,
        origin: match row.get::<String>(13)?.as_str() {
            "legacy_unknown" => CommandOrigin::LegacyUnknown,
            "automatic" => CommandOrigin::Automatic,
            "manual" => CommandOrigin::Manual,
            _ => return Err(bad()),
        },
        manual_bypass: row.get::<i64>(14)? == 1,
        suppression_reason: row
            .get::<Option<i64>>(15)?
            .map(|_| "download_client_backoff".to_owned()),
        suppression_until: row.get(15)?,
        provider_name: row.get(16)?,
    })
}
async fn read_command(c: &Connection, id: Uuid) -> Result<Command> {
    command_row(
        c.query(
            &format!("SELECT {COMMAND_COLUMNS} FROM commands WHERE id=?"),
            [id.to_string()],
        )
        .await?
        .next()
        .await?
        .ok_or(Error(StatusCode::NOT_FOUND, "command_not_found"))?,
    )
}
pub(crate) async fn connection(db: &Database) -> Result<crate::db::PooledConnection> {
    if !db.permits_local_imports() {
        return Err(Error(
            StatusCode::SERVICE_UNAVAILABLE,
            "command_local_ownership_required",
        ));
    }
    Ok(db.connect().await?)
}
async fn valid_provider(c: &Connection, target: RefreshTarget, revision: i64) -> Result<bool> {
    if !(1..=MAX_REVISION).contains(&revision) {
        return Err(bad());
    }
    Ok(c.query("SELECT 1 FROM providers p JOIN provider_scopes s ON s.provider_id=p.id WHERE p.id=? AND p.revision=? AND p.enabled=1 AND p.implementation IN (SELECT implementation FROM provider_implementations WHERE kind='download_client') AND s.media_type=?",params![target.provider_id.to_string(),revision,domain(target.media_type)]).await?.next().await?.is_some())
}
async fn finish<T>(tx: libsql::Transaction, result: Result<T>) -> Result<T> {
    match result {
        Ok(v) => {
            tx.commit().await?;
            Ok(v)
        }
        Err(e) => {
            tx.rollback().await?;
            Err(e)
        }
    }
}
async fn enqueue(c: &Connection, input: CommandInput, timestamp: i64) -> Result<Command> {
    enqueue_origin(c, input, timestamp, CommandOrigin::Manual).await
}
async fn enqueue_origin(
    c: &Connection,
    input: CommandInput,
    timestamp: i64,
    origin: CommandOrigin,
) -> Result<Command> {
    if !valid_provider(c, input.target, input.provider_revision).await? {
        return Err(Error(StatusCode::CONFLICT, "provider_changed"));
    }
    if let Some(row)=c.query(&format!("SELECT {COMMAND_COLUMNS} FROM commands WHERE provider_id=? AND media_type=? AND status IN ('queued','running','retry_wait')"),params![input.target.provider_id.to_string(),domain(input.target.media_type)]).await?.next().await?{
        let current=command_row(row)?;
        if current.provider_revision!=input.provider_revision{return Err(conflict())}
        if matches!(origin, CommandOrigin::Manual) && matches!(current.origin, CommandOrigin::Automatic) && !current.manual_bypass {
            c.execute("UPDATE commands SET manual_bypass=1 WHERE id=?",[current.id.to_string()]).await?;
            return read_command(c,current.id).await
        }
        return Ok(current)
    }
    let count = command_capacity(c).await?;
    if count >= MAX_COMMANDS {
        return Err(Error(StatusCode::TOO_MANY_REQUESTS, "command_history_full"));
    }
    let id = Uuid::new_v4();
    c.execute("INSERT INTO commands(id,name,provider_id,media_type,provider_revision,priority,status,attempts,next_attempt_at,created_at,items_observed,origin,manual_bypass) VALUES(?,'refresh_downloads',?,?,?,?,'queued',0,?,?,0,?,?)",params![id.to_string(),input.target.provider_id.to_string(),domain(input.target.media_type),input.provider_revision,input.priority.number(),timestamp,timestamp,origin.text(),i64::from(matches!(origin,CommandOrigin::Manual))]).await?;
    read_command(c, id).await
}

pub fn router(db: Arc<Database>) -> Router {
    let tasks = tasks::router(db.clone());
    let metadata = metadata::router(db.clone()).merge(scene_refresh::router(db.clone()));
    let blocklist = blocklist::router(db.clone());
    let rss = rss::router(db.clone());
    let processing = processing::router(db.clone());
    let manual_import = manual_import::router(db.clone());
    let quality_reset = quality_reset::router(db.clone());
    let rescan = rescan::router(db.clone());
    let downloaded_scan = downloaded_scan::router(db.clone());
    let recycle_cleanup = recycle_cleanup::router(db.clone());
    let collection_refresh = collection_refresh::router(db.clone());
    let discovery_refresh = discovery_refresh::router(db.clone());
    let backup = backup::router(db.clone());
    let series_file_delete = series_file_delete::router(db.clone());
    let rename = rename::router(db.clone()).merge(crate::rename::events::router(db.clone()));
    Router::new()
        .route("/api/v1/commands", get(list).post(create))
        .route("/api/v1/commands/{id}", get(detail).delete(delete))
        .route("/api/v1/commands/{id}/cancel", post(cancel))
        .route(
            "/api/v1/download-refresh/schedules/inherit",
            axum::routing::put(reset_schedule),
        )
        .route(
            "/api/v1/download-refresh/schedules",
            get(schedules).put(schedule).delete(delete_schedule),
        )
        .route("/api/v1/queue", get(queue))
        .route("/api/v1/workspace-counts", get(workspace_counts))
        .route(
            "/api/v1/queue/remove",
            post(client_control::remove_external),
        )
        .route("/api/v1/queue/{id}/control", post(client_control::request))
        .layer(DefaultBodyLimit::max(8192))
        .with_state(db)
        .merge(metadata)
        .merge(blocklist)
        .merge(tasks)
        .merge(rss)
        .merge(processing)
        .merge(manual_import)
        .merge(quality_reset)
        .merge(rescan)
        .merge(recycle_cleanup)
        .merge(rename)
        .merge(downloaded_scan)
        .merge(collection_refresh)
        .merge(discovery_refresh)
        .merge(backup)
        .merge(series_file_delete)
}
async fn create(
    State(db): State<Arc<Database>>,
    q: std::result::Result<Query<Empty>, QueryRejection>,
    input: std::result::Result<Json<CommandInput>, JsonRejection>,
) -> Result<(StatusCode, Json<Command>)> {
    q.map_err(|_| bad())?;
    let input = input.map_err(|_| bad())?.0;
    let c = connection(&db).await?;
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await?;
    let requested = input.name;
    let result = async { bounded(enqueue(&tx, input, now()?).await?) }.await;
    let command = finish(tx, result).await?;
    if matches!(requested, CommandInputName::CheckForFinishedDownload) {
        eprintln!(
            "{}",
            serde_json::json!({
                "level": "WARN", "event": "deprecated_command",
                "command_id": command.id, "media_type": command.target.media_type,
                "requested": "check_for_finished_download", "replacement": command.name,
            })
        );
    }
    Ok((StatusCode::ACCEPTED, command))
}
async fn list(
    State(db): State<Arc<Database>>,
    q: std::result::Result<Query<CommandQuery>, QueryRejection>,
) -> Result<Json<ApiPage<Command>>> {
    let q = q.map_err(|_| bad())?.0;
    if !(1..=100).contains(&q.limit) || q.offset > MAX_COMMANDS as u32 {
        return Err(bad());
    }
    let media = q.media_type.map(domain);
    let status = q.status.map(CommandStatus::text);
    let c = connection(&db).await?;
    let tx = c
        .transaction_with_behavior(TransactionBehavior::ReadOnly)
        .await?;
    let result=async{
        let predicate="WHERE (? IS NULL OR media_type=?) AND (? IS NULL OR status=?)";
        let total=tx.query(&format!("SELECT count(*) FROM commands {predicate}"),params![media,media,status,status]).await?.next().await?.ok_or_else(bad)?.get(0)?;
        let mut rows=tx.query(&format!("SELECT {COMMAND_COLUMNS} FROM commands {predicate} ORDER BY created_at DESC,id DESC LIMIT ? OFFSET ?"),params![media,media,status,status,i64::from(q.limit),i64::from(q.offset)]).await?;
        let mut items=Vec::new();while let Some(row)=rows.next().await?{items.push(command_row(row)?)}
        bounded(ApiPage{items,total,limit:q.limit,offset:q.offset})
    }.await;
    finish(tx, result).await
}
async fn detail(
    State(db): State<Arc<Database>>,
    Path(id): Path<String>,
    q: std::result::Result<Query<Empty>, QueryRejection>,
) -> Result<Json<Command>> {
    q.map_err(|_| bad())?;
    let id = Uuid::parse_str(&id).map_err(|_| bad())?;
    bounded(read_command(&*connection(&db).await?, id).await?)
}
async fn cancel(
    State(db): State<Arc<Database>>,
    Path(id): Path<String>,
    q: std::result::Result<Query<Empty>, QueryRejection>,
) -> Result<Json<Command>> {
    q.map_err(|_| bad())?;
    let id = Uuid::parse_str(&id).map_err(|_| bad())?;
    let c = connection(&db).await?;
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await?;
    let result = cancel_in_transaction(&tx, id).await;
    finish(tx, result).await
}
async fn cancel_in_transaction(tx: &Connection, id: Uuid) -> Result<Json<Command>> {
    tx.execute("UPDATE commands SET status='cancelled',completed_at=?,error_code=NULL WHERE id=? AND status IN ('queued','running','retry_wait')",params![now()?,id.to_string()]).await?;
    bounded(read_command(tx, id).await?)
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
    let result = async {
        let existing = read_command(&tx, id).await?;
        if matches!(
            existing.status,
            CommandStatus::Queued | CommandStatus::Running | CommandStatus::RetryWait
        ) {
            return Err(conflict());
        }
        tx.execute("DELETE FROM commands WHERE id=?", [id.to_string()])
            .await?;
        Ok(StatusCode::NO_CONTENT)
    }
    .await;
    finish(tx, result).await
}

const SCHEDULE_COLUMNS: &str = "provider_id,media_type,revision,provider_revision,enabled,interval_seconds,next_run_at,last_run_at,error_code,intent,requested_enabled,(SELECT name FROM providers WHERE id=download_refresh_schedules.provider_id)";
fn schedule_row(row: libsql::Row) -> Result<RefreshSchedule> {
    Ok(RefreshSchedule {
        provider_name: row.get(11)?,
        intent: match row.get::<String>(9)?.as_str() {
            "inherited" => RefreshScheduleIntent::Inherited,
            "explicit" => RefreshScheduleIntent::Explicit,
            _ => return Err(bad()),
        },
        requested_enabled: row.get::<Option<i64>>(10)?.map(|v| v == 1),
        target: RefreshTarget {
            provider_id: Uuid::parse_str(&row.get::<String>(0)?).map_err(|_| bad())?,
            media_type: MediaDomain::parse(&row.get::<String>(1)?).map_err(|_| bad())?,
        },
        revision: row.get(2)?,
        provider_revision: row.get(3)?,
        enabled: row.get::<i64>(4)? == 1,
        interval_seconds: row.get::<i64>(5)? as u32,
        next_run_at: row.get(6)?,
        last_run_at: row.get(7)?,
        error_code: row.get(8)?,
    })
}
async fn read_schedule(c: &Connection, target: RefreshTarget) -> Result<Option<RefreshSchedule>> {
    c.query(&format!("SELECT {SCHEDULE_COLUMNS} FROM download_refresh_schedules WHERE provider_id=? AND media_type=? AND intent!='suppressed'"),params![target.provider_id.to_string(),domain(target.media_type)]).await?.next().await?.map(schedule_row).transpose()
}
async fn schedules(
    State(db): State<Arc<Database>>,
    q: std::result::Result<Query<Empty>, QueryRejection>,
) -> Result<Json<Vec<RefreshSchedule>>> {
    q.map_err(|_| bad())?;
    let c = connection(&db).await?;
    let mut rows=c.query(&format!("SELECT {SCHEDULE_COLUMNS} FROM download_refresh_schedules WHERE intent!='suppressed' ORDER BY provider_id,media_type LIMIT 65"),()).await?;
    let mut items = Vec::new();
    while let Some(row) = rows.next().await? {
        items.push(schedule_row(row)?)
    }
    if items.len() > 64 {
        return Err(Error(StatusCode::PAYLOAD_TOO_LARGE, "schedule_limit"));
    }
    bounded(items)
}
async fn schedule(
    State(db): State<Arc<Database>>,
    q: std::result::Result<Query<Empty>, QueryRejection>,
    input: std::result::Result<Json<RefreshScheduleInput>, JsonRejection>,
) -> Result<Json<RefreshSchedule>> {
    q.map_err(|_| bad())?;
    let input = input.map_err(|_| bad())?.0;
    write_schedule(&db, input, false).await
}
async fn reset_schedule(
    State(db): State<Arc<Database>>,
    q: std::result::Result<Query<Empty>, QueryRejection>,
    input: std::result::Result<Json<RefreshScheduleReset>, JsonRejection>,
) -> Result<Json<RefreshSchedule>> {
    q.map_err(|_| bad())?;
    let input = input.map_err(|_| bad())?.0;
    write_schedule(
        &db,
        RefreshScheduleInput {
            target: input.target,
            revision: input.revision,
            provider_revision: input.provider_revision,
            enabled: false,
            interval_seconds: MIN_DOWNLOAD_REFRESH_SECONDS,
        },
        true,
    )
    .await
}
async fn write_schedule(
    db: &Database,
    input: RefreshScheduleInput,
    inherited: bool,
) -> Result<Json<RefreshSchedule>> {
    if !(MIN_DOWNLOAD_REFRESH_SECONDS..=86400).contains(&input.interval_seconds)
        || !(1..=MAX_REVISION).contains(&input.provider_revision)
        || input
            .revision
            .is_some_and(|v| !(1..MAX_REVISION).contains(&v))
    {
        return Err(bad());
    }
    let c = connection(db).await?;
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await?;
    let result=async {
        let old=read_schedule(&tx,input.target).await?;
        if old.as_ref().map(|v|v.revision)!=input.revision{return Err(conflict())}
        if tx.query("SELECT 1 FROM providers p JOIN provider_scopes s ON s.provider_id=p.id WHERE p.id=? AND p.revision=? AND p.implementation IN (SELECT implementation FROM provider_implementations WHERE kind='download_client') AND s.media_type=? AND (?=0 OR p.enabled=1)",params![input.target.provider_id.to_string(),input.provider_revision,domain(input.target.media_type),i64::from(input.enabled)]).await?.next().await?.is_none(){return Err(Error(StatusCode::CONFLICT,"provider_changed"))}
        if old.is_none()&&tx.query("SELECT count(*) FROM download_refresh_schedules WHERE intent!='suppressed'",()).await?.next().await?.ok_or_else(bad)?.get::<i64>(0)?>=64{return Err(Error(StatusCode::TOO_MANY_REQUESTS,"schedule_limit"))}
        // Suppressed rows are publicly absent, but keep their monotonically increasing revision.
        tx.execute("INSERT INTO download_refresh_schedules(provider_id,media_type,provider_revision,enabled,interval_seconds,next_run_at,revision,error_code,intent,requested_enabled) VALUES(?,?,?,?,?,?,1,NULL,?,?) ON CONFLICT(provider_id,media_type) DO UPDATE SET provider_revision=excluded.provider_revision,enabled=excluded.enabled,interval_seconds=excluded.interval_seconds,next_run_at=excluded.next_run_at,revision=download_refresh_schedules.revision+1,error_code=NULL,intent=excluded.intent,requested_enabled=excluded.requested_enabled",params![input.target.provider_id.to_string(),domain(input.target.media_type),input.provider_revision,i64::from(input.enabled),i64::from(input.interval_seconds),now()?,if inherited {"inherited"} else {"explicit"},if inherited {None} else {Some(i64::from(input.enabled))}]).await?;
        crate::completed_download_handling::reconcile(&tx,Some(&input.target.provider_id.to_string()),Some(input.target.media_type)).await.map_err(|e|Error(e.0,e.1))?;
        bounded(read_schedule(&tx,input.target).await?.ok_or_else(bad)?)
    }.await;
    finish(tx, result).await
}

fn queue_status(item: &crate::providers::qbittorrent::DownloadItem) -> &'static str {
    use crate::providers::qbittorrent::DownloadStatus::*;
    match item.status {
        Queued => "queued",
        Downloading => "downloading",
        Paused => "paused",
        Completed => "completed",
        Failed => "failed",
        Warning => "warning",
        Stalled => "stalled",
        Unknown => "unknown",
    }
}

#[derive(Serialize, ts_rs::TS)]
pub struct WorkspaceCounts {
    pub downloads: i64,
    pub health_issues: i64,
}

async fn workspace_counts(State(db): State<Arc<Database>>) -> Result<Json<WorkspaceCounts>> {
    // Count native queue observations once per enabled scope, independent of paging and filters.
    let c = connection(&db).await?;
    let row = c
        .query(
            "SELECT coalesce(sum(json_array_length(s.items_json)), 0),
                    (SELECT count(*) FROM health_checks WHERE severity > 0)
             FROM download_refresh_snapshots s
             JOIN providers p ON p.id=s.provider_id AND p.revision=s.provider_revision
             WHERE p.enabled=1",
            (),
        )
        .await?
        .next()
        .await?
        .ok_or(Error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "command_storage_error",
        ))?;
    bounded(WorkspaceCounts {
        downloads: row.get(0)?,
        health_issues: row.get(1)?,
    })
}

async fn queue(
    State(db): State<Arc<Database>>,
    q: std::result::Result<Query<QueueQuery>, QueryRejection>,
) -> Result<Json<QueueSnapshot>> {
    let q = q.map_err(|_| bad())?.0;
    if !(1..=100).contains(&q.limit)
        || q.offset > MAX_REFRESH_ITEMS as u32
        || (q.descending.is_some() && q.sort.is_none())
        || q.q.as_ref().is_some_and(|s| {
            s.trim().is_empty() || s.chars().count() > 120 || s.chars().any(char::is_control)
        })
    {
        return Err(bad());
    }
    let c = connection(&db).await?;
    let row=c.query("SELECT s.provider_revision,s.observed_at,s.command_id,s.items_json,f.failed_at,f.error_code
        FROM download_refresh_snapshots s LEFT JOIN queue_refresh_failures f USING(provider_id,media_type)
        WHERE s.provider_id=? AND s.media_type=?",params![q.provider_id.to_string(),domain(q.media_type)]).await?.next().await?.ok_or(Error(StatusCode::NOT_FOUND,"queue_snapshot_unavailable"))?;
    let bytes = row.get::<String>(3)?;
    if bytes.len() > MAX_REFRESH_BYTES {
        return Err(Error(
            StatusCode::PAYLOAD_TOO_LARGE,
            "command_response_limit",
        ));
    }
    let mut downloads: Vec<crate::providers::qbittorrent::DownloadItem> =
        serde_json::from_str(&bytes)
            .map_err(|_| Error(StatusCode::INTERNAL_SERVER_ERROR, "command_storage_error"))?;
    if downloads.len() > MAX_REFRESH_ITEMS {
        return Err(Error(
            StatusCode::PAYLOAD_TOO_LARGE,
            "command_response_limit",
        ));
    }
    // The complete bounded client snapshot determines the count and sort order.
    // Resolve receipts only for the requested page. Legacy callers retain client order.
    if let Some(term) = q.q {
        let term = term.trim().to_lowercase();
        downloads.retain(|item| {
            item.name.to_lowercase().contains(&term)
                || item.category.to_lowercase().contains(&term)
                || queue_status(item).contains(&term)
        });
    }
    if let Some(sort) = q.sort {
        downloads.sort_by(|a, b| {
            let order = match sort {
                QueueSort::Name => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
                QueueSort::Progress => a.progress.total_cmp(&b.progress),
                QueueSort::Status => queue_status(a).cmp(queue_status(b)),
            };
            let order = if q.descending.unwrap_or(false) {
                order.reverse()
            } else {
                order
            };
            order.then_with(|| a.hash.cmp(&b.hash))
        });
    }
    let total = downloads.len() as u16;
    let provider_revision: i64 = row.get(0)?;
    let observed_at: i64 = row.get(1)?;
    let command_id = row
        .get::<Option<String>>(2)?
        .map(|v| Uuid::parse_str(&v).map_err(|_| bad()))
        .transpose()?;
    let mut items = Vec::new();
    for download in downloads
        .into_iter()
        .skip(q.offset as usize)
        .take(q.limit as usize)
    {
        let mut item = QueueObservation {
            can_mark_failed: false,
            failed: false,
            can_replace: false,
            association: None,
            association_name: None,
            receipt_id: None,
            processing: None,
            import_reasons: Vec::new(),
            client_actions: Vec::new(),
            last_control: None,
            download,
        };
        if item.download.domain == q.media_type {
            // The submitted token and the client's observed job ID can differ, e.g. SABnzbd.
            // rss_observed_remote_owned uniquely identifies the receipt within this client.
            let receipt = c
                .query(
                    concat!("SELECT r.id,r.movie_id,e.episode_id,d.status,
                     (SELECT CASE WHEN f.imported_operation IS NULL THEN 'failed' ELSE 'imported' END FROM download_failures f WHERE f.candidate_id=r.id),
                     CASE WHEN d.status='blocked' THEN json_insert(d.reasons_json,'$[#]',d.error_code) END,
                     EXISTS(SELECT 1 FROM providers p WHERE p.id=r.client_id AND p.revision=r.tracking_revision AND p.enabled=1 AND p.implementation ", failures::reportable_sql!(), ")
                     AND NOT EXISTS(SELECT 1 FROM downloaded_scan_commands WHERE candidate_id=r.id),
                     EXISTS(SELECT 1 FROM providers p JOIN provider_implementations i ON i.implementation=p.implementation WHERE p.id=r.client_id AND i.protocol='torrent'),
                     ", names::target_name_sql!("r.movie_id", "=e.episode_id"), ",
                     EXISTS(SELECT 1 FROM download_failures WHERE candidate_id=r.id AND replacement IN ('disabled','skipped') AND recovery_action IS NULL)
                     FROM tracked_downloads r
                     LEFT JOIN rss_candidate_episodes e ON e.candidate_id=r.id
                     LEFT JOIN download_processing d ON d.candidate_id=r.id
                     WHERE r.client_id=? AND r.observed_hash=? AND r.tracking_revision=?
                         AND r.media_type=? AND r.status='observed'
                         AND EXISTS(SELECT 1 FROM rss_hash_claims h WHERE h.candidate_id=r.id AND h.client_id=r.client_id)
                     ORDER BY e.episode_id LIMIT 1"),
                    params![
                        q.provider_id.to_string(),
                        item.download.hash.as_str(),
                        provider_revision,
                        domain(q.media_type)
                    ],
                )
                .await?
                .next()
                .await?;
            if let Some(row) = receipt {
                item.association = match (q.media_type, row.get(1)?, row.get(2)?) {
                    (MediaDomain::Movies, Some(id), None) => {
                        Some(crate::db::MediaTarget::Movie(id))
                    }
                    (MediaDomain::Tv, None, Some(id)) => Some(crate::db::MediaTarget::Episode(id)),
                    _ => None,
                };
                if item.association.is_some() {
                    item.association_name = names::target(&row, 8)?;
                    let settled = row.get::<Option<String>>(4)?;
                    item.failed = settled.as_deref() == Some("failed");
                    item.can_replace = match &item.association {
                        Some(target) if command_id.is_some() && row.get::<bool>(9)? => {
                            let receipt: String = row.get(0)?;
                            let client = RefreshTarget {
                                provider_id: q.provider_id,
                                media_type: q.media_type,
                            };
                            failures::can_replace(
                                &c,
                                &receipt,
                                target,
                                client,
                                provider_revision,
                                now()?,
                            )
                            .await?
                        }
                        _ => false,
                    };
                    item.can_mark_failed = command_id.is_some()
                        && settled.is_none()
                        && (row.get::<bool>(7)?
                            || item.download.completed
                                && item.download.status
                                    == crate::providers::qbittorrent::DownloadStatus::Completed)
                        && row.get::<Option<String>>(3)?.is_none()
                        && row.get::<bool>(6)?;
                    item.receipt_id = Some(row.get::<String>(0)?.parse().map_err(|_| bad())?);
                    item.processing = row
                        .get::<Option<String>>(3)?
                        .as_deref()
                        .map(processing::ProcessingStatus::parse)
                        .transpose()?;
                    if settled.as_deref() == Some("imported") {
                        item.processing = Some(processing::ProcessingStatus::Imported);
                    }
                    if let Some(raw) = row.get::<Option<String>>(5)? {
                        let mut reasons: Vec<String> =
                            serde_json::from_str(&raw).map_err(|_| bad())?;
                        let mut seen = std::collections::BTreeSet::new();
                        reasons.retain(|reason| seen.insert(reason.clone()));
                        item.import_reasons = reasons;
                    }
                }
            }
        }
        if let Some(id) = item.receipt_id {
            client_control::project(&c, id, command_id, &mut item).await?;
        } else if let Some(command) = command_id
            && item.download.domain == q.media_type
        {
            client_control::project_external(
                &c,
                q.provider_id,
                provider_revision,
                command,
                &mut item,
            )
            .await?;
        }
        items.push(item);
    }
    bounded(QueueSnapshot {
        failed_at: row.get(4)?,
        refresh_error: row.get(5)?,
        target: RefreshTarget {
            provider_id: q.provider_id,
            media_type: q.media_type,
        },
        provider_revision,
        observed_at,
        command_id,
        items,
        total,
        limit: q.limit,
        offset: q.offset,
    })
}

#[derive(Deserialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
pub struct RefreshScheduleDelete {
    pub target: RefreshTarget,
    pub revision: i64,
}
async fn delete_schedule(
    State(db): State<Arc<Database>>,
    q: std::result::Result<Query<Empty>, QueryRejection>,
    input: std::result::Result<Json<RefreshScheduleDelete>, JsonRejection>,
) -> Result<StatusCode> {
    q.map_err(|_| bad())?;
    let input = input.map_err(|_| bad())?.0;
    if !(1..=MAX_REVISION).contains(&input.revision) {
        return Err(bad());
    }
    let c = connection(&db).await?;
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await?;
    let result=async {
        if tx.execute("UPDATE download_refresh_schedules SET enabled=0,intent='suppressed',requested_enabled=NULL,revision=revision+1 WHERE provider_id=? AND media_type=? AND revision=? AND intent!='suppressed'",params![input.target.provider_id.to_string(),domain(input.target.media_type),input.revision]).await?!=1{return Err(conflict())}
        crate::completed_download_handling::reconcile_pending(&tx).await.map_err(|e|Error(e.0,e.1))?;
        Ok(StatusCode::NO_CONTENT)
    }.await;
    finish(tx, result).await
}
