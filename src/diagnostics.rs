//! Diagnostics are bounded projections of allowlisted facts. Never copy raw
//! log lines, request values, paths or provider responses into this channel.
pub mod releases;

use crate::{api::ApiErrorEnvelope, db::Database};
use axum::{
    Json, Router,
    extract::{
        DefaultBodyLimit, Path, Query, RawQuery, State,
        rejection::{JsonRejection, QueryRejection},
    },
    http::{StatusCode, header},
    response::{IntoResponse, Response},
    routing::get,
};
use libsql::{Connection, params};
use serde::{Deserialize, Serialize};
use std::{fmt::Write, sync::Arc};

pub(crate) const VERSION: &str = concat!(
    env!("CARGO_PKG_VERSION_MAJOR"),
    ".",
    env!("CARGO_PKG_VERSION_MINOR"),
    ".",
    env!("CARGO_PKG_VERSION_PATCH")
);
const MAX_EVENTS: i64 = 4096;
const MAX_SEARCH_CHARS: usize = 128;
const MAX_STARTS: i64 = 64;
pub(crate) const APP_FILE: &str = "application.txt";
pub(crate) const UPDATE_FILE: &str = "update.txt";

pub async fn record_startup(db: &Database) -> Result<(), libsql::Error> {
    let c = db.connect().await?;
    let tx = c
        .transaction_with_behavior(libsql::TransactionBehavior::Immediate)
        .await?;
    tx.execute("INSERT INTO system_events(scope,source,state,level) VALUES('system','startup','starting','info')",()).await?;
    tx.execute("INSERT INTO system_versions(version) VALUES(?)", [VERSION])
        .await?;
    tx.commit().await
}

#[derive(Debug)]
pub(crate) struct Error(pub(crate) StatusCode);
impl From<libsql::Error> for Error {
    fn from(_: libsql::Error) -> Self {
        Self(StatusCode::SERVICE_UNAVAILABLE)
    }
}
impl IntoResponse for Error {
    fn into_response(self) -> Response {
        let (code, message) = match self.0 {
            StatusCode::BAD_REQUEST => (
                "invalid_diagnostics_request",
                "Check the filters and confirmation.",
            ),
            StatusCode::FORBIDDEN => (
                "operator_required",
                "Sign in as an administrator to clear diagnostics.",
            ),
            StatusCode::CONFLICT => (
                "diagnostics_changed",
                "New records arrived. Refresh before clearing.",
            ),
            StatusCode::NOT_FOUND => ("diagnostics_missing", "No matching diagnostic log."),
            _ => (
                "diagnostics_unavailable",
                "Diagnostics are temporarily unavailable.",
            ),
        };
        (self.0, Json(ApiErrorEnvelope::new(code, message))).into_response()
    }
}
fn invalid() -> Error {
    Error(StatusCode::BAD_REQUEST)
}
fn missing() -> Error {
    Error(StatusCode::NOT_FOUND)
}
fn unavailable() -> Error {
    Error(StatusCode::SERVICE_UNAVAILABLE)
}
fn no_query(raw: RawQuery) -> Result<(), Error> {
    if raw.0.is_some_and(|q| !q.is_empty()) {
        return Err(invalid());
    }
    Ok(())
}
#[derive(Deserialize, Default, ts_rs::TS)]
#[serde(deny_unknown_fields)]
#[ts(optional_fields)]
pub struct EventQuery {
    pub(crate) search: Option<String>,
    pub(crate) scope: Option<String>,
    pub(crate) level: Option<String>,
    pub(crate) offset: Option<u32>,
    pub(crate) limit: Option<u16>,
    pub(crate) ascending: Option<bool>,
}
#[derive(Serialize, ts_rs::TS)]
pub struct SystemEvent {
    pub(crate) id: i64,
    pub(crate) recorded_at: i64,
    pub(crate) scope: String,
    pub(crate) source: String,
    pub(crate) level: String,
    pub(crate) message: String,
    /// The title, indexer, download client or list that the work was for.
    pub(crate) subject: Option<String>,
    /// Series or movie of the subject, by scope.
    pub(crate) library_id: Option<i64>,
    pub(crate) command_id: Option<String>,
    pub(crate) error_code: Option<String>,
}
#[derive(Serialize, ts_rs::TS)]
pub struct EventPage {
    pub(crate) items: Vec<SystemEvent>,
    pub(crate) total: i64,
    pub(crate) offset: u32,
    pub(crate) limit: u16,
    through: i64,
}
#[derive(Serialize, ts_rs::TS)]
pub struct LogCatalog {
    pub(crate) filename: String,
    pub(crate) records: i64,
    pub(crate) last_write: Option<i64>,
    pub(crate) through: i64,
}
#[derive(Deserialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
pub struct LogClear {
    through: i64,
    confirm: bool,
}
#[derive(Serialize, ts_rs::TS)]
pub struct VersionObservation {
    pub(crate) version: String,
    pub(crate) observed_at: i64,
}
#[derive(Serialize, ts_rs::TS)]
pub struct UpdateStatus {
    pub(crate) version: String,
    operator_managed: bool,
    installable: bool,
    pub(crate) observations: Vec<VersionObservation>,
}
#[derive(Clone, Copy)]
pub(crate) enum Stream {
    Events,
    Application,
    Update,
}
impl Stream {
    fn parse(s: &str) -> Result<Self, Error> {
        match s {
            "application" => Ok(Self::Application),
            "update" => Ok(Self::Update),
            _ => Err(missing()),
        }
    }
    fn file(self) -> Result<&'static str, Error> {
        match self {
            Self::Application => Ok(APP_FILE),
            Self::Update => Ok(UPDATE_FILE),
            Self::Events => Err(missing()),
        }
    }
    fn storage(self) -> (&'static str, &'static str) {
        match self {
            Self::Events => ("system_events", "visible"),
            Self::Application => ("system_events", "logged"),
            Self::Update => ("system_versions", "logged"),
        }
    }
}
const EVENT_COLUMNS: &str = "id,recorded_at,scope,source,state,level,list_missing_count,subject,library_id,command_id,error_code";
fn event(row: &libsql::Row) -> Result<SystemEvent, Error> {
    let source = row.get::<String>(3)?;
    let label = match source.as_str() {
        "startup" => "Application startup",
        "download" => "Download refresh",
        "rss" => "RSS sync",
        "search" => "Release search",
        "metadata" => "Metadata refresh",
        "health" => "Health check",
        "list" => "Import list sync",
        _ => return Err(unavailable()),
    };
    let state = row.get::<String>(4)?;
    let detail = match state.as_str() {
        "starting" => "started",
        "running" => "running",
        "succeeded" => "completed",
        "retry_wait" => "waiting for retry",
        "failed" => "failed",
        "cancelled" => "cancelled",
        "issue" => "reported an issue",
        "restored" => "recovered",
        _ => return Err(unavailable()),
    };
    let scope = row.get::<String>(2)?;
    let level = row.get::<String>(5)?;
    if !matches!(scope.as_str(), "system" | "tv" | "movies")
        || !matches!(level.as_str(), "info" | "warn" | "error")
    {
        return Err(unavailable());
    }
    let error_code = row.get::<Option<String>>(10)?;
    Ok(SystemEvent {
        id: row.get(0)?,
        recorded_at: row.get(1)?,
        source,
        scope,
        level,
        message: match row.get::<Option<i64>>(6)? {
            Some(count) => format!(
                "Import list sync found {count} library titles absent from all enabled lists"
            ),
            None if error_code.as_deref() == Some("no_eligible_release") => {
                format!("{label} found nothing to download")
            }
            None => format!("{label} {detail}"),
        },
        subject: row.get(7)?,
        library_id: row.get(8)?,
        command_id: row.get(9)?,
        error_code,
    })
}

pub(crate) enum EventView {
    Native,
    V3,
}

pub(crate) async fn events(
    db: &Database,
    q: EventQuery,
    view: EventView,
    sort_key: &str,
) -> Result<EventPage, Error> {
    let limit = q.limit.unwrap_or(50);
    let offset = q.offset.unwrap_or(0);
    let term = q.search.as_deref().unwrap_or_default();
    if term.chars().count() > MAX_SEARCH_CHARS
        || term.chars().any(char::is_control)
        || !(1..=200).contains(&limit)
        || !matches!(q.level.as_deref(), None | Some("info" | "warn" | "error"))
        || !matches!(q.scope.as_deref(), None | Some("tv" | "movies" | "system"))
    {
        return Err(invalid());
    }
    // Events can share a timestamp. Break ties before slicing a page.
    let order = match (sort_key, q.ascending.unwrap_or(false)) {
        ("time", true) => "recorded_at ASC, id ASC",
        ("time", false) => "recorded_at DESC, id DESC",
        ("id", true) => "id ASC",
        ("id", false) => "id DESC",
        _ => return Err(invalid()),
    };
    let c = db.connect().await?;
    let tx = c.transaction().await?;
    let filter = match view {
        EventView::Native => "visible=1 AND (?1 IS NULL OR scope=?1) AND (?2 IS NULL OR level=?2)",
        EventView::V3 => {
            "visible=1 AND (scope=?1 OR scope='system')
             AND (?2 IS NULL OR ?2='info' OR level=?2 OR (?2='warn' AND level='error'))"
        }
    };
    let search = term.trim().to_ascii_lowercase();
    // Project first so a search never touches provider details, paths, error codes,
    // or future raw fields. It does match the subject. The retention cap bounds the scan, and only a page is kept.
    let (fetch, skip, mut total) = if search.is_empty() {
        let count: i64 = tx
            .query(
                &format!("SELECT count(*) FROM system_events WHERE {filter}"),
                params![q.scope.clone(), q.level.clone()],
            )
            .await?
            .next()
            .await?
            .ok_or_else(unavailable)?
            .get(0)?;
        (i64::from(limit), i64::from(offset), count)
    } else {
        (MAX_EVENTS, 0, 0)
    };
    // Only the unfiltered view can confirm a cross-library clear.
    let through = if search.is_empty() && q.scope.is_none() && q.level.is_none() {
        tx.query(
            "SELECT coalesce(max(id),0) FROM system_events WHERE visible=1",
            (),
        )
        .await?
        .next()
        .await?
        .ok_or_else(unavailable)?
        .get(0)?
    } else {
        0
    };
    let mut rows = tx
        .query(
            &format!(
                "SELECT {EVENT_COLUMNS}
            FROM system_events WHERE {filter} ORDER BY {order} LIMIT ?3 OFFSET ?4"
            ),
            params![q.scope, q.level, fetch, skip],
        )
        .await?;
    let mut items = Vec::new();
    while let Some(row) = rows.next().await? {
        let projected = event(&row)?;
        if !search.is_empty() {
            if !projected.scope.contains(&search)
                && !projected.level.contains(&search)
                && !projected.source.contains(&search)
                && !projected.message.to_ascii_lowercase().contains(&search)
                && !projected
                    .subject
                    .as_ref()
                    .is_some_and(|subject| subject.to_ascii_lowercase().contains(&search))
            {
                continue;
            }
            total += 1;
            if total <= i64::from(offset) || items.len() >= usize::from(limit) {
                continue;
            }
        }
        items.push(projected);
    }
    drop(rows);
    tx.commit().await?;
    Ok(EventPage {
        items,
        total,
        offset,
        limit,
        through,
    })
}
pub(crate) async fn catalog(
    db: &Database,
    stream: Stream,
    scope: Option<&str>,
) -> Result<LogCatalog, Error> {
    let filename = stream.file()?.to_owned();
    let c = db.connect().await?;
    let mut rows = match stream {
        Stream::Application => c.query(
            "SELECT count(*),max(recorded_at),coalesce(max(id),0) FROM system_events
             WHERE logged=1 AND (?1 IS NULL OR scope=?1 OR scope='system')",
             params![scope.map(str::to_owned)]).await?,
        Stream::Update => c.query(
            "SELECT count(*),max(recorded_at),coalesce(max(id),0) FROM system_versions WHERE logged=1",
            ()).await?,
        Stream::Events => return Err(missing()),
    };
    let row = rows.next().await?.ok_or_else(unavailable)?;
    Ok(LogCatalog {
        filename,
        records: row.get(0)?,
        last_write: row.get(1)?,
        through: row.get(2)?,
    })
}
async fn versions(c: &Connection, logged: bool) -> Result<Vec<VersionObservation>, Error> {
    let mut rows=c.query("SELECT version,recorded_at FROM system_versions WHERE (?1=0 OR logged=1) ORDER BY id DESC LIMIT ?2",params![i64::from(logged),MAX_STARTS]).await?;
    let mut observations = Vec::new();
    while let Some(row) = rows.next().await? {
        let version = row.get::<String>(0)?;
        if version.len() > 64
            || version.split('.').count() != 3
            || !version.split('.').all(|v| v.parse::<u64>().is_ok())
        {
            return Err(unavailable());
        }
        observations.push(VersionObservation {
            version,
            observed_at: row.get(1)?,
        });
    }
    Ok(observations)
}
pub(crate) async fn updates(db: &Database) -> Result<UpdateStatus, Error> {
    Ok(UpdateStatus {
        version: VERSION.to_string(),
        operator_managed: true,
        installable: false,
        observations: versions(&*db.connect().await?, false).await?,
    })
}
pub(crate) async fn contents(
    db: &Database,
    stream: Stream,
    scope: Option<&str>,
    filename: &str,
    download: bool,
) -> Result<Response, Error> {
    let name = stream.file()?;
    if name != filename {
        return Err(missing());
    }
    let c = db.connect().await?;
    let mut text = String::new();
    match stream {
        Stream::Application => {
            let mut rows=c.query(&format!("SELECT {EVENT_COLUMNS} FROM system_events WHERE logged=1 AND (?1 IS NULL OR scope=?1 OR scope='system') ORDER BY id LIMIT ?2"),params![scope.map(str::to_owned),MAX_EVENTS]).await?;
            while let Some(row) = rows.next().await? {
                // Exports are made for sharing, so they keep no names and no codes.
                let e = event(&row)?;
                writeln!(
                    text,
                    "{} [{}] {} {} #{} {}",
                    e.recorded_at, e.level, e.scope, e.source, e.id, e.message
                )
                .map_err(|_| unavailable())?;
            }
        }
        Stream::Update => {
            for v in versions(&c, true).await?.into_iter().rev() {
                writeln!(
                    text,
                    "{} [info] Observed hrrdarr {} at startup. Updates are operator-managed.",
                    v.observed_at, v.version
                )
                .map_err(|_| unavailable())?;
            }
        }
        Stream::Events => return Err(missing()),
    }
    if text.is_empty() {
        return Err(missing());
    }
    let disposition = if download { "attachment" } else { "inline" };
    Ok((
        [
            (header::CONTENT_TYPE, "text/plain; charset=utf-8".to_owned()),
            (header::CACHE_CONTROL, "no-store".to_owned()),
            (
                header::CONTENT_DISPOSITION,
                format!("{disposition}; filename=\"{name}\""),
            ),
        ],
        text,
    )
        .into_response())
}

type Operator = Option<axum::Extension<crate::import_lists::cleanup::AuthenticatedOperator>>;

async fn clear(
    db: &Database,
    stream: Stream,
    operator: Operator,
    input: LogClear,
) -> Result<StatusCode, Error> {
    if operator.is_none() {
        return Err(Error(StatusCode::FORBIDDEN));
    }
    if !input.confirm || input.through <= 0 {
        return Err(invalid());
    }
    let (table, column) = stream.storage();
    // The comparison and clear are one write. An event arriving since the
    // operator opened the confirmation prevents clearing the newer stream.
    let count=db.connect().await?.execute(&format!(
 "UPDATE {table} SET {column}=0 WHERE {column}=1 AND id<=?1 AND (SELECT max(id) FROM {table} WHERE {column}=1)=?1"
 ),[input.through]).await?;
    if count == 0 {
        return Err(Error(StatusCode::CONFLICT));
    }
    Ok(StatusCode::NO_CONTENT)
}
pub fn router(db: Arc<Database>) -> Router {
    Router::new()
        .route(
            "/api/v1/system/events",
            get(event_page).delete(clear_events),
        )
        .route(
            "/api/v1/system/logs/{stream}",
            get(log_list).delete(clear_log),
        )
        .route("/api/v1/system/logs/{stream}/{filename}", get(log_read))
        .route("/api/v1/system/updates", get(status))
        .layer(DefaultBodyLimit::max(1024))
        .with_state(db)
}
async fn event_page(
    State(db): State<Arc<Database>>,
    q: Result<Query<EventQuery>, QueryRejection>,
) -> Result<Json<EventPage>, Error> {
    Ok(Json(
        events(&db, q.map_err(|_| invalid())?.0, EventView::Native, "id").await?,
    ))
}
type ClearBody = Result<Json<LogClear>, JsonRejection>;
async fn clear_events(
    State(db): State<Arc<Database>>,
    raw: RawQuery,
    operator: Operator,
    body: ClearBody,
) -> Result<StatusCode, Error> {
    no_query(raw)?;
    clear(
        &db,
        Stream::Events,
        operator,
        body.map_err(|_| invalid())?.0,
    )
    .await
}
async fn log_list(
    State(db): State<Arc<Database>>,
    Path(name): Path<String>,
    raw: RawQuery,
) -> Result<Json<LogCatalog>, Error> {
    no_query(raw)?;
    Ok(Json(catalog(&db, Stream::parse(&name)?, None).await?))
}
async fn clear_log(
    State(db): State<Arc<Database>>,
    Path(name): Path<String>,
    raw: RawQuery,
    operator: Operator,
    body: ClearBody,
) -> Result<StatusCode, Error> {
    no_query(raw)?;
    clear(
        &db,
        Stream::parse(&name)?,
        operator,
        body.map_err(|_| invalid())?.0,
    )
    .await
}
#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub(crate) struct Download {
    #[serde(default)]
    pub(crate) download: bool,
}
async fn log_read(
    State(db): State<Arc<Database>>,
    Path((name, filename)): Path<(String, String)>,
    q: Result<Query<Download>, QueryRejection>,
) -> Result<Response, Error> {
    contents(
        &db,
        Stream::parse(&name)?,
        None,
        &filename,
        q.map_err(|_| invalid())?.0.download,
    )
    .await
}
async fn status(
    State(db): State<Arc<Database>>,
    checker: Option<axum::Extension<Arc<releases::Checker>>>,
    control: Option<axum::Extension<crate::lifecycle::Control>>,
    operator: Option<axum::Extension<crate::import_lists::cleanup::AuthenticatedOperator>>,
    raw: RawQuery,
) -> Result<Json<UpdateStatus>, Error> {
    no_query(raw)?;
    let mut status = updates(&db).await?;
    status.installable = operator.is_some() && releases::installable(checker, control).await;
    Ok(Json(status))
}
