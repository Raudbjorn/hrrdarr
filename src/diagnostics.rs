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
// Process-local random watermark tokens keep `through` within JS safe integers
// (`[2^52, 2^53 - 1]`) while preserving full 64-bit precision for both SQLite
// IDs and structured/disk generations across arbitrary uptime and preventing
// stale tokens from aliasing new snapshots after a process restart.
const COMPOSITE_THROUGH_BASE: i64 = 1_i64 << 52;
const TOKEN_RANDOM_MASK: u64 = (1_u64 << 52) - 1;
const MAX_WATERMARK_TOKENS: usize = 4096;

#[derive(Clone, Copy, PartialEq, Eq)]
struct Watermark {
    stream: Stream,
    store_gen: u64,
    db_through: i64,
}

struct WatermarkTable {
    order: std::collections::VecDeque<i64>,
    entries: std::collections::HashMap<i64, Watermark>,
    latest: [Option<(Watermark, i64)>; 3],
}

impl WatermarkTable {
    fn new() -> Self {
        Self {
            order: std::collections::VecDeque::new(),
            entries: std::collections::HashMap::new(),
            latest: [None, None, None],
        }
    }

    fn slot(stream: Stream) -> usize {
        match stream {
            Stream::Events => 0,
            Stream::Application => 1,
            Stream::Update => 2,
        }
    }

    fn random_token(&self) -> i64 {
        loop {
            let bits = (uuid::Uuid::new_v4().as_u128() as u64) & TOKEN_RANDOM_MASK;
            let token = COMPOSITE_THROUGH_BASE + (bits as i64);
            if !self.entries.contains_key(&token) {
                return token;
            }
        }
    }

    fn issue(&mut self, mark: Watermark) -> i64 {
        let slot = Self::slot(mark.stream);
        if let Some((prev, token)) = self.latest[slot]
            && prev == mark
            && self.entries.contains_key(&token)
        {
            return token;
        }
        let token = self.random_token();
        if self.order.len() >= MAX_WATERMARK_TOKENS
            && let Some(oldest) = self.order.pop_front()
        {
            self.entries.remove(&oldest);
        }
        self.order.push_back(token);
        self.entries.insert(token, mark);
        self.latest[slot] = Some((mark, token));
        token
    }

    fn lookup(&self, stream: Stream, token: i64) -> Option<(u64, i64)> {
        let mark = self.entries.get(&token)?;
        if mark.stream != stream {
            return None;
        }
        Some((mark.store_gen, mark.db_through))
    }
}

static WATERMARKS: std::sync::LazyLock<std::sync::Mutex<WatermarkTable>> =
    std::sync::LazyLock::new(|| std::sync::Mutex::new(WatermarkTable::new()));
static LOG_IO_PERMITS: std::sync::LazyLock<Arc<tokio::sync::Semaphore>> =
    std::sync::LazyLock::new(|| Arc::new(tokio::sync::Semaphore::new(8)));

async fn run_log_io<T, F>(task: F) -> Result<T, Error>
where
    T: Send + 'static,
    F: FnOnce() -> T + Send + 'static,
{
    let permit = LOG_IO_PERMITS
        .clone()
        .try_acquire_owned()
        .map_err(|_| unavailable())?;
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        task()
    })
    .await
    .map_err(|_| unavailable())
}

fn encode_through(stream: Stream, store_gen: u64, db_through: i64) -> Result<i64, Error> {
    if store_gen == 0 && db_through < COMPOSITE_THROUGH_BASE {
        return Ok(db_through);
    }
    let mut table = WATERMARKS.lock().map_err(|_| unavailable())?;
    Ok(table.issue(Watermark {
        stream,
        store_gen,
        db_through,
    }))
}

fn decode_through(stream: Stream, through: i64) -> Result<(u64, i64), Error> {
    if through <= 0 {
        return Err(invalid());
    }
    if through >= COMPOSITE_THROUGH_BASE {
        let table = WATERMARKS.lock().map_err(|_| unavailable())?;
        table
            .lookup(stream, through)
            .ok_or(Error(StatusCode::CONFLICT))
    } else {
        Ok((0, through))
    }
}

pub async fn record_startup(db: &Database) -> Result<(), libsql::Error> {
    let c = db.connect().await?;
    let tx = c
        .transaction_with_behavior(libsql::TransactionBehavior::Immediate)
        .await?;
    tx.execute("INSERT INTO system_events(scope,source,state,level) VALUES('system','startup','starting','info')",()).await?;
    tx.execute("INSERT INTO system_versions(version) VALUES(?)", [VERSION])
        .await?;
    tx.commit().await?;
    if let Some(store) = db.log_store() {
        store.record_update(
            crate::logging::LogLevel::Info,
            &format!("Observed hrrdarr {VERSION} at startup. Updates are operator-managed."),
        );
    }
    tracing::info!(
        target: "hrrdarr::startup",
        scope = "system",
        method = "record_startup",
        version = VERSION,
        "Application startup recorded"
    );
    Ok(())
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
    /// Structured logger/component name.
    pub(crate) component: Option<String>,
    /// Operation or method context for the log record.
    pub(crate) method: Option<String>,
    /// Redacted exception/error detail when an error occurred.
    pub(crate) exception: Option<String>,
    /// Safe error class or exception type code.
    pub(crate) exception_type: Option<String>,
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
pub struct LogFileEntry {
    pub(crate) filename: String,
    pub(crate) last_write: i64,
    pub(crate) size_bytes: u64,
    pub(crate) rotated: bool,
}
#[derive(Serialize, ts_rs::TS)]
pub struct LogCatalog {
    pub(crate) filename: String,
    pub(crate) records: i64,
    pub(crate) last_write: Option<i64>,
    pub(crate) through: i64,
    pub(crate) files: Vec<LogFileEntry>,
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
#[derive(Clone, Copy, PartialEq, Eq)]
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
    fn disk_stream(self) -> Option<crate::logging::DiskStream> {
        match self {
            Self::Application => Some(crate::logging::DiskStream::Application),
            Self::Update => Some(crate::logging::DiskStream::Update),
            Self::Events => None,
        }
    }
}
const EVENT_COLUMNS: &str = "id,recorded_at,scope,source,state,level,list_missing_count,subject,library_id,command_id,error_code";
fn source_context(source: &str) -> Option<(&'static str, &'static str, &'static str)> {
    match source {
        "startup" => Some((
            "Application startup",
            "hrrdarr::startup",
            "application_startup",
        )),
        "download" => Some((
            "Download refresh",
            "hrrdarr::providers::download",
            "download_refresh",
        )),
        "rss" => Some(("RSS sync", "hrrdarr::rss", "rss_sync")),
        "search" => Some(("Release search", "hrrdarr::search", "release_search")),
        "metadata" => Some(("Metadata refresh", "hrrdarr::metadata", "metadata_refresh")),
        "health" => Some(("Health check", "hrrdarr::health", "health_check")),
        "list" => Some((
            "Import list sync",
            "hrrdarr::import_lists",
            "import_list_sync",
        )),
        _ => None,
    }
}
fn event(row: &libsql::Row) -> Result<SystemEvent, Error> {
    let source = row.get::<String>(3)?;
    let (label, component, method) = source_context(&source).ok_or_else(unavailable)?;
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
    let has_error_context = level == "error"
        || error_code
            .as_deref()
            .is_some_and(|code| code != "no_eligible_release");
    let exception_type = has_error_context.then(|| {
        error_code
            .clone()
            .unwrap_or_else(|| format!("{source}_{state}"))
    });
    let exception = has_error_context.then(|| match &error_code {
        Some(code) => format!("{label} {detail} ({code})"),
        None => format!("{label} {detail}"),
    });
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
        component: Some(component.to_owned()),
        method: Some(method.to_owned()),
        exception,
        exception_type,
    })
}

fn from_structured(entry: crate::logging::StructuredLogEntry) -> SystemEvent {
    let source = entry.short_source().to_owned();
    SystemEvent {
        id: entry.id,
        recorded_at: entry.recorded_at,
        scope: entry.scope,
        source,
        level: entry.level.as_str().to_owned(),
        message: entry.message,
        subject: entry.subject,
        library_id: entry.library_id,
        command_id: entry.command_id,
        error_code: entry.exception_type.clone(),
        component: Some(entry.component),
        method: entry.method,
        exception: entry.exception,
        exception_type: entry.exception_type,
    }
}

fn matches_search(item: &SystemEvent, search: &str) -> bool {
    search.is_empty()
        || item.scope.contains(search)
        || item.level.contains(search)
        || item.source.contains(search)
        || item.message.to_ascii_lowercase().contains(search)
        || item
            .subject
            .as_ref()
            .is_some_and(|subject| subject.to_ascii_lowercase().contains(search))
}

fn matches_structured_filter(item: &SystemEvent, q: &EventQuery, view: &EventView) -> bool {
    let scope_ok = match (view, q.scope.as_deref()) {
        (EventView::Native, Some(scope)) => item.scope == scope,
        (EventView::Native, None) => true,
        (EventView::V3, Some(scope)) => item.scope == scope || item.scope == "system",
        (EventView::V3, None) => true,
    };
    if !scope_ok {
        return false;
    }
    match (view, q.level.as_deref()) {
        (_, None) => true,
        (EventView::Native, Some(level)) => item.level == level,
        (EventView::V3, Some(min)) => {
            crate::logging::LogLevel::severity_rank(&item.level)
                >= crate::logging::LogLevel::severity_rank(min)
        }
    }
}

pub(crate) enum EventView {
    Native,
    V3,
}

async fn query_db_only_events(
    tx: &libsql::Transaction,
    filter: &str,
    order: &str,
    q: &EventQuery,
    search: &str,
    limit: u16,
    offset: u32,
) -> Result<(Vec<SystemEvent>, i64), Error> {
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
    let mut rows = tx
        .query(
            &format!(
                "SELECT {EVENT_COLUMNS}
                FROM system_events WHERE {filter} ORDER BY {order} LIMIT ?3 OFFSET ?4"
            ),
            params![q.scope.clone(), q.level.clone(), fetch, skip],
        )
        .await?;
    let mut items = Vec::new();
    while let Some(row) = rows.next().await? {
        let projected = event(&row)?;
        if !search.is_empty() {
            if !matches_search(&projected, search) {
                continue;
            }
            total += 1;
            if total <= i64::from(offset) || items.len() >= usize::from(limit) {
                continue;
            }
        }
        items.push(projected);
    }
    Ok((items, total))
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
        || !matches!(
            q.level.as_deref(),
            None | Some("trace" | "debug" | "info" | "warn" | "error")
        )
        || !matches!(q.scope.as_deref(), None | Some("tv" | "movies" | "system"))
    {
        return Err(invalid());
    }
    let ascending = q.ascending.unwrap_or(false);
    // Events can share a timestamp. Break ties before slicing a page.
    let order = match (sort_key, ascending) {
        ("time", true) => "recorded_at ASC, id ASC",
        ("time", false) => "recorded_at DESC, id DESC",
        ("id", true) => "id ASC",
        ("id", false) => "id DESC",
        _ => return Err(invalid()),
    };
    let (structured_raw, events_gen) = db
        .log_store()
        .map(|store| store.entries_with_generation())
        .unwrap_or_default();
    let search = term.trim().to_ascii_lowercase();
    let c = db.connect().await?;
    let tx = c.transaction().await?;
    let filter = match view {
        EventView::Native => "visible=1 AND (?1 IS NULL OR scope=?1) AND (?2 IS NULL OR level=?2)",
        EventView::V3 => {
            "visible=1 AND (scope=?1 OR scope='system')
             AND (?2 IS NULL OR ?2 IN ('trace','debug','info') OR level=?2 OR (?2='warn' AND level='error'))"
        }
    };
    let unfiltered = search.is_empty() && q.scope.is_none() && q.level.is_none();
    let db_through: i64 = if unfiltered {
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
    if structured_raw.is_empty() {
        let (items, total) =
            query_db_only_events(&tx, filter, order, &q, &search, limit, offset).await?;
        tx.commit().await?;
        return Ok(EventPage {
            items,
            total,
            offset,
            limit,
            through: db_through,
        });
    }
    let mut rows = tx
        .query(
            &format!(
                "SELECT {EVENT_COLUMNS}
            FROM system_events WHERE {filter} ORDER BY {order} LIMIT ?3"
            ),
            params![q.scope.clone(), q.level.clone(), MAX_EVENTS],
        )
        .await?;
    let mut combined = Vec::new();
    while let Some(row) = rows.next().await? {
        let projected = event(&row)?;
        if matches_search(&projected, &search) {
            combined.push(projected);
        }
    }
    drop(rows);
    tx.commit().await?;
    for entry in structured_raw {
        let projected = from_structured(entry);
        if matches_structured_filter(&projected, &q, &view) && matches_search(&projected, &search) {
            combined.push(projected);
        }
    }
    combined.sort_by(|a, b| {
        let ord = match sort_key {
            "time" => a
                .recorded_at
                .cmp(&b.recorded_at)
                .then_with(|| a.id.cmp(&b.id)),
            _ => a.id.cmp(&b.id),
        };
        if ascending { ord } else { ord.reverse() }
    });
    let total = combined.len() as i64;
    let items = combined
        .into_iter()
        .skip(offset as usize)
        .take(usize::from(limit))
        .collect();
    let through = if unfiltered {
        encode_through(Stream::Events, events_gen, db_through)?
    } else {
        0
    };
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
    let disk_stream = stream.disk_stream().ok_or_else(missing)?;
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
    let db_records: i64 = row.get(0)?;
    let db_last_write: Option<i64> = row.get(1)?;
    let db_through: i64 = row.get(2)?;
    drop(rows);

    let (disk_files, disk_gen) = if let Some(store) = db.log_store().cloned() {
        let owned_scope = scope.map(str::to_owned);
        run_log_io(move || store.list_files_with_generation(disk_stream, owned_scope.as_deref()))
            .await?
            .map_err(|_| unavailable())?
    } else {
        (Vec::new(), 0)
    };
    let has_disk_files = !disk_files.is_empty();
    let mut files: Vec<LogFileEntry> = disk_files
        .into_iter()
        .map(|f| LogFileEntry {
            filename: f.filename,
            last_write: f.last_write,
            size_bytes: f.size_bytes,
            rotated: f.rotated,
        })
        .collect();
    if let Some(time) = db_last_write
        && db_records > 0
        && !files.iter().any(|f| f.filename == filename)
    {
        files.push(LogFileEntry {
            filename: filename.clone(),
            last_write: time,
            size_bytes: 0,
            rotated: false,
        });
    }
    let last_write = files
        .iter()
        .map(|f| f.last_write)
        .max()
        .into_iter()
        .chain(db_last_write)
        .max();
    let records = if has_disk_files {
        db_records.max(files.len() as i64)
    } else {
        db_records
    };
    let through = if has_disk_files {
        encode_through(stream, disk_gen, db_through)?
    } else {
        db_through
    };
    Ok(LogCatalog {
        filename,
        records,
        last_write,
        through,
        files,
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
    let disk_stream = stream.disk_stream().ok_or_else(missing)?;
    if let Some(store) = db.log_store().cloned()
        && crate::logging::parse_valid_filename(disk_stream, filename).is_some()
    {
        let owned_name = filename.to_owned();
        let owned_scope = scope.map(str::to_owned);
        let disk_result =
            run_log_io(move || store.read_file(disk_stream, &owned_name, owned_scope.as_deref()))
                .await?;
        match disk_result {
            Ok(Some(text)) => return Ok(text_response(filename, download, text)),
            Ok(None) => {}
            Err(err)
                if matches!(
                    err.kind(),
                    std::io::ErrorKind::TimedOut
                        | std::io::ErrorKind::WouldBlock
                        | std::io::ErrorKind::InvalidData
                ) =>
            {
                return Err(unavailable());
            }
            Err(_) => return Err(missing()),
        }
    }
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
        // When DB logged rows were cleared (or none exist yet) while disk logging
        // is active, fall back to the active disk log so legacy `application.txt`
        // callers never get 404 while the catalog reports disk records.
        if matches!(stream, Stream::Application)
            && let Some(store) = db.log_store().cloned()
        {
            let owned_scope = scope.map(str::to_owned);
            let fallback = run_log_io(move || {
                for candidate in ["hrrdarr.txt", "hrrdarr.debug.txt", "hrrdarr.trace.txt"] {
                    match store.read_file(
                        crate::logging::DiskStream::Application,
                        candidate,
                        owned_scope.as_deref(),
                    ) {
                        Ok(Some(body)) if !body.is_empty() => return Ok(Some(body)),
                        Ok(_) => continue,
                        Err(err) => return Err(err),
                    }
                }
                Ok(None)
            })
            .await?;
            match fallback {
                Ok(Some(body)) => return Ok(text_response(name, download, body)),
                Ok(None) => {}
                Err(err)
                    if matches!(
                        err.kind(),
                        std::io::ErrorKind::TimedOut
                            | std::io::ErrorKind::WouldBlock
                            | std::io::ErrorKind::InvalidData
                    ) =>
                {
                    return Err(unavailable());
                }
                Err(_) => return Err(missing()),
            }
        }
        return Err(missing());
    }
    Ok(text_response(name, download, text))
}

fn text_response(filename: &str, download: bool, text: String) -> Response {
    let disposition = if download { "attachment" } else { "inline" };
    (
        [
            (header::CONTENT_TYPE, "text/plain; charset=utf-8".to_owned()),
            (header::CACHE_CONTROL, "no-store".to_owned()),
            (
                header::CONTENT_DISPOSITION,
                format!("{disposition}; filename=\"{filename}\""),
            ),
        ],
        text,
    )
        .into_response()
}

type Operator = Option<axum::Extension<crate::import_lists::cleanup::AuthenticatedOperator>>;

async fn clear(
    db: &Arc<Database>,
    stream: Stream,
    operator: Operator,
    input: LogClear,
) -> Result<StatusCode, Error> {
    if operator.is_none() {
        return Err(Error(StatusCode::FORBIDDEN));
    }
    if !input.confirm {
        return Err(invalid());
    }
    let (expected_store_gen, expected_db_through) = decode_through(stream, input.through)?;
    let db = db.clone();
    // Execute the paired SQLite commit and disk-prune release inside a spawned
    // task so dropping an HTTP request future cannot split DB commit from disk
    // pruning, while never holding SQLite's writer lock across disk I/O.
    tokio::spawn(
        async move { execute_clear(db, stream, expected_store_gen, expected_db_through).await },
    )
    .await
    .map_err(|_| unavailable())?
}

async fn execute_clear(
    db: Arc<Database>,
    stream: Stream,
    expected_store_gen: u64,
    expected_db_through: i64,
) -> Result<StatusCode, Error> {
    let (table, column) = stream.storage();

    // For a DB-only catalog clear (`expected_store_gen == 0`), verify outside
    // SQLite that no disk files appeared after the catalog snapshot.
    let observed_empty_disk_gen = if matches!(stream, Stream::Application | Stream::Update)
        && expected_store_gen == 0
        && let Some(store) = db.log_store().cloned()
    {
        let disk_stream = stream.disk_stream().ok_or_else(missing)?;
        let (files, disk_gen) =
            run_log_io(move || store.list_files_with_generation(disk_stream, None))
                .await?
                .map_err(|_| unavailable())?;
        if !files.is_empty() {
            return Err(Error(StatusCode::CONFLICT));
        }
        Some(disk_gen)
    } else {
        None
    };

    // Reserve a blocking-pool permit and confirm FD-pinned cutoff capture
    // OUTSIDE SQLite's transaction when a disk prune will run, so capture
    // failures (e.g. EMFILE/tampered files) or queue saturation return 503
    // before SQLite commits while never holding SQLite's writer lock across
    // disk I/O. Dropping `reserved_prune` on any DB conflict/error cancels the
    // reservation without touching disk.
    let (prune_permit, reserved_prune) =
        if matches!(stream, Stream::Application | Stream::Update) && expected_store_gen > 0 {
            let disk_stream = stream.disk_stream().ok_or_else(missing)?;
            let Some(store) = db.log_store().cloned() else {
                return Err(Error(StatusCode::CONFLICT));
            };
            let permit = LOG_IO_PERMITS
                .clone()
                .try_acquire_owned()
                .map_err(|_| unavailable())?;
            let reserved = tokio::task::spawn_blocking(move || {
                store.reserve_disk_prune_if_generation(disk_stream, expected_store_gen)
            })
            .await
            .map_err(|_| unavailable())?
            .map_err(|_| unavailable())?;
            let Some(gate) = reserved else {
                return Err(Error(StatusCode::CONFLICT));
            };
            (Some(permit), Some(gate))
        } else {
            (None, None)
        };

    // Short SQLite `Immediate` transaction: performs zero disk I/O.
    let c = db.connect().await?;
    let tx = c
        .transaction_with_behavior(libsql::TransactionBehavior::Immediate)
        .await?;
    if expected_db_through == 0 {
        let current_max: i64 = tx
            .query(
                &format!("SELECT coalesce(max(id),0) FROM {table} WHERE {column}=1"),
                (),
            )
            .await?
            .next()
            .await?
            .ok_or_else(unavailable)?
            .get(0)?;
        if current_max != 0 {
            return Err(Error(StatusCode::CONFLICT));
        }
    } else {
        let count = tx
            .execute(
                &format!(
                    "UPDATE {table} SET {column}=0 WHERE {column}=1 AND id<=?1 AND (SELECT max(id) FROM {table} WHERE {column}=1)=?1"
                ),
                [expected_db_through],
            )
            .await?;
        if count == 0 {
            return Err(Error(StatusCode::CONFLICT));
        }
    }

    match stream {
        Stream::Events => {
            if let Some(store) = db.log_store() {
                let ok = if expected_store_gen == 0 {
                    store.confirm_empty_entries()
                } else {
                    store.clear_entries_if_generation(expected_store_gen)
                };
                if !ok {
                    return Err(Error(StatusCode::CONFLICT));
                }
            } else if expected_store_gen > 0 {
                return Err(Error(StatusCode::CONFLICT));
            }
        }
        Stream::Application | Stream::Update => {
            if expected_store_gen == 0
                && let Some(store) = db.log_store()
            {
                let disk_stream = stream.disk_stream().ok_or_else(missing)?;
                let observed = observed_empty_disk_gen.unwrap_or(0);
                if !store.confirm_disk_generation_unchanged(disk_stream, observed) {
                    return Err(Error(StatusCode::CONFLICT));
                }
            }
        }
    }

    // Commit SQLite BEFORE executing the disk prune so SQLite's writer lock is
    // never held during filesystem I/O, the disk worker never blocks on DB
    // commit latency, and any rollback leaves disk files untouched.
    tx.commit().await?;
    if let Some(prune) = reserved_prune {
        // Enqueue the uncancellable `CommitClear` immediately (non-blocking
        // in-memory handoff into the pre-reserved slot) before waiting on the
        // blocking pool, so blocking-pool delay can never stall disk pruning.
        let waiter = prune.enqueue_commit().map_err(|_| unavailable())?;
        let permit = prune_permit;
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            waiter.wait()
        })
        .await
        .map_err(|_| unavailable())?
        .map_err(|_| unavailable())?;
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
fn clear_response(result: Result<StatusCode, Error>) -> Response {
    match result {
        Ok(status) => {
            let mut response = status.into_response();
            response
                .extensions_mut()
                .insert(crate::logging::SuppressDiskHttpLog);
            response
        }
        Err(err) => {
            // Do not let a stale-confirmation replay immediately recreate a just-cleared log file.
            let suppress = err.0 == StatusCode::CONFLICT;
            let mut response = err.into_response();
            if suppress {
                response
                    .extensions_mut()
                    .insert(crate::logging::SuppressDiskHttpLog);
            }
            response
        }
    }
}

async fn clear_events(
    State(db): State<Arc<Database>>,
    raw: RawQuery,
    operator: Operator,
    body: ClearBody,
) -> Response {
    let result = async {
        no_query(raw)?;
        clear(
            &db,
            Stream::Events,
            operator,
            body.map_err(|_| invalid())?.0,
        )
        .await
    }
    .await;
    clear_response(result)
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
) -> Response {
    let result = async {
        no_query(raw)?;
        clear(
            &db,
            Stream::parse(&name)?,
            operator,
            body.map_err(|_| invalid())?.0,
        )
        .await
    }
    .await;
    clear_response(result)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn watermark_tokens_support_large_64bit_counters_and_isolate_streams() {
        let large_gen = 50_000_000_u64;
        let large_db = 50_000_000_i64;
        let token = encode_through(Stream::Events, large_gen, large_db).unwrap();
        assert!(token >= COMPOSITE_THROUGH_BASE);
        assert!(token < (1_i64 << 53));
        // Repeated identical snapshots reuse the same token without churning the table.
        assert_eq!(
            encode_through(Stream::Events, large_gen, large_db).unwrap(),
            token
        );
        assert_eq!(
            decode_through(Stream::Events, token).unwrap(),
            (large_gen, large_db)
        );
        // Cross-stream reuse is rejected with HTTP 409 Conflict.
        assert_eq!(
            decode_through(Stream::Application, token).unwrap_err().0,
            StatusCode::CONFLICT
        );
        // Plain DB watermarks continue to decode directly, while very large
        // DB-only IDs (>= COMPOSITE_THROUGH_BASE) use token mapping safely.
        assert_eq!(decode_through(Stream::Application, 42).unwrap(), (0, 42));
        let huge_db = COMPOSITE_THROUGH_BASE + 77;
        let huge_token = encode_through(Stream::Application, 0, huge_db).unwrap();
        assert_eq!(
            decode_through(Stream::Application, huge_token).unwrap(),
            (0, huge_db)
        );
        // Fresh tables after restart generate non-repeating random tokens.
        let mut table_a = WatermarkTable::new();
        let mut table_b = WatermarkTable::new();
        let sample = Watermark {
            stream: Stream::Update,
            store_gen: 1,
            db_through: 1,
        };
        assert_ne!(table_a.issue(sample), table_b.issue(sample));
    }
}
