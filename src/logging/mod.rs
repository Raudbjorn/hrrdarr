//! Structured subsystem logging, source redaction, bounded in-memory log
//! projection, and multi-generation rotated disk log files.
pub mod redact;
pub mod rotation;
mod subscriber;

pub use rotation::{
    DEFAULT_MAX_ARCHIVE_FILES, DEFAULT_MAX_FILE_BYTES, DiskLogFile, DiskStream, DiskTier,
    MAX_ARCHIVE_FILES, MAX_MAX_FILE_BYTES, MIN_MAX_FILE_BYTES, RotatingDir, RotationConfig,
    parse_valid_filename,
};
pub use subscriber::LogSubscriber;

use std::{
    collections::VecDeque,
    fmt::Write as _,
    io,
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU8, AtomicU64, Ordering},
        mpsc::{self, SyncSender},
    },
    thread::JoinHandle,
};

/// Base ID separating structured in-memory log entries from SQLite `system_events`
/// autoincrement IDs while staying well inside `i32::MAX` for V3 wire responses.
pub const LOG_ENTRY_ID_BASE: i64 = 1_000_000_000;

/// Response extension marker preventing the HTTP request logger from immediately
/// recreating deleted log files when logging a successful log-clear response.
#[derive(Clone, Copy, Debug)]
pub struct SuppressDiskHttpLog;
const MAX_RING_ENTRIES: usize = 4096;
const DISK_QUEUE_CAPACITY: usize = 1024;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
#[repr(u8)]
pub enum LogLevel {
    #[default]
    Off = 0,
    Error = 1,
    Warn = 2,
    Info = 3,
    Debug = 4,
    Trace = 5,
}

impl LogLevel {
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "" | "off" => Some(Self::Off),
            "error" => Some(Self::Error),
            "warn" | "warning" => Some(Self::Warn),
            "info" => Some(Self::Info),
            "debug" => Some(Self::Debug),
            "trace" => Some(Self::Trace),
            _ => None,
        }
    }

    pub fn from_u8(raw: u8) -> Self {
        match raw {
            1 => Self::Error,
            2 => Self::Warn,
            3 => Self::Info,
            4 => Self::Debug,
            5 => Self::Trace,
            _ => Self::Off,
        }
    }

    pub fn from_tracing(level: tracing::Level) -> Self {
        match level {
            tracing::Level::ERROR => Self::Error,
            tracing::Level::WARN => Self::Warn,
            tracing::Level::INFO => Self::Info,
            tracing::Level::DEBUG => Self::Debug,
            tracing::Level::TRACE => Self::Trace,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Error => "error",
            Self::Warn => "warn",
            Self::Info => "info",
            Self::Debug => "debug",
            Self::Trace => "trace",
        }
    }

    pub fn display_label(self) -> &'static str {
        match self {
            Self::Off => "Off",
            Self::Error => "Error",
            Self::Warn => "Warn",
            Self::Info => "Info",
            Self::Debug => "Debug",
            Self::Trace => "Trace",
        }
    }

    /// Numeric severity rank (`trace=1 < debug=2 < info=3 < warn=4 < error=5`)
    /// for V3 minimum-severity threshold filtering.
    pub fn severity_rank(level: &str) -> Option<u8> {
        match level {
            "trace" => Some(1),
            "debug" => Some(2),
            "info" => Some(3),
            "warn" => Some(4),
            "error" => Some(5),
            _ => None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct NewLogEntry {
    pub scope: String,
    pub level: LogLevel,
    pub component: String,
    pub method: Option<String>,
    pub message: String,
    pub exception: Option<String>,
    pub exception_type: Option<String>,
    pub command_id: Option<String>,
    pub library_id: Option<i64>,
    pub subject: Option<String>,
}

#[derive(Clone, Debug)]
pub struct StructuredLogEntry {
    pub id: i64,
    pub recorded_at: i64,
    pub scope: String,
    pub level: LogLevel,
    pub component: String,
    pub method: Option<String>,
    pub message: String,
    pub exception: Option<String>,
    pub exception_type: Option<String>,
    pub command_id: Option<String>,
    pub library_id: Option<i64>,
    pub subject: Option<String>,
}

impl StructuredLogEntry {
    pub fn short_source(&self) -> &'static str {
        let comp = self.component.as_str();
        if comp.contains("::http") {
            "http"
        } else if comp.contains("::indexer") {
            "indexer"
        } else if comp.contains("::download") {
            "download"
        } else if comp.contains("::rss") {
            "rss"
        } else if comp.contains("::search") {
            "search"
        } else if comp.contains("::import_lists") {
            "list"
        } else if comp.contains("::import") {
            "import"
        } else if comp.contains("::notifications") {
            "notification"
        } else if comp.contains("::metadata") {
            "metadata"
        } else if comp.contains("::health") {
            "health"
        } else if comp.contains("::worker") {
            "worker"
        } else if comp.contains("::startup") {
            "startup"
        } else {
            "system"
        }
    }
}

enum WriterCommand {
    Write(DiskTier, String),
    Flush(mpsc::Sender<()>),
    Prune(DiskStream, mpsc::Sender<io::Result<usize>>),
}

struct DiskWriter {
    dir: Arc<RotatingDir>,
    tx: Option<SyncSender<WriterCommand>>,
    handle: Option<JoinHandle<()>>,
    dropped: AtomicU64,
}

impl DiskWriter {
    fn start(dir: RotatingDir) -> io::Result<Self> {
        let dir = Arc::new(dir);
        let worker_dir = dir.clone();
        let (tx, rx) = mpsc::sync_channel::<WriterCommand>(DISK_QUEUE_CAPACITY);
        let handle = std::thread::Builder::new()
            .name("hrrdarr-log-writer".into())
            .spawn(move || {
                for cmd in rx {
                    match cmd {
                        WriterCommand::Write(tier, line) => {
                            if let Err(err) = worker_dir.write_line(tier, &line) {
                                eprintln!("event=disk_log_write_failed kind={:?}", err.kind());
                            }
                        }
                        WriterCommand::Flush(done) => {
                            let _ = done.send(());
                        }
                        WriterCommand::Prune(stream, reply) => {
                            let _ = reply.send(worker_dir.prune(stream));
                        }
                    }
                }
            })?;
        Ok(Self {
            dir,
            tx: Some(tx),
            handle: Some(handle),
            dropped: AtomicU64::new(0),
        })
    }

    fn enqueue(&self, tier: DiskTier, line: String) {
        if let Some(tx) = &self.tx
            && tx.try_send(WriterCommand::Write(tier, line)).is_err()
        {
            self.dropped.fetch_add(1, Ordering::Relaxed);
        }
    }

    fn flush(&self) {
        if let Some(tx) = &self.tx {
            let (done_tx, done_rx) = mpsc::channel();
            if tx.send(WriterCommand::Flush(done_tx)).is_ok() {
                let _ = done_rx.recv();
            }
        }
    }

    fn prune(&self, stream: DiskStream) -> io::Result<usize> {
        let Some(tx) = &self.tx else {
            return self.dir.prune(stream);
        };
        let (reply_tx, reply_rx) = mpsc::channel();
        tx.send(WriterCommand::Prune(stream, reply_tx))
            .map_err(|_| io::Error::other("log writer unavailable"))?;
        reply_rx
            .recv()
            .map_err(|_| io::Error::other("log writer terminated during prune"))?
    }
}

impl Drop for DiskWriter {
    fn drop(&mut self) {
        drop(self.tx.take());
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

struct RingState {
    entries: VecDeque<StructuredLogEntry>,
    next_id: i64,
    app_disk_generation: i64,
    update_disk_generation: i64,
}

impl Default for RingState {
    fn default() -> Self {
        Self {
            entries: VecDeque::new(),
            next_id: LOG_ENTRY_ID_BASE + 1,
            app_disk_generation: LOG_ENTRY_ID_BASE,
            update_disk_generation: LOG_ENTRY_ID_BASE,
        }
    }
}

pub struct LogStore {
    level: AtomicU8,
    config: RotationConfig,
    disk: Option<DiskWriter>,
    ring: Mutex<RingState>,
}

impl LogStore {
    /// Creates an in-memory-only structured log store (for remote DBs or tests).
    pub fn in_memory(level: LogLevel) -> Arc<Self> {
        Arc::new(Self {
            level: AtomicU8::new(level as u8),
            config: RotationConfig::default(),
            disk: None,
            ring: Mutex::new(RingState::default()),
        })
    }

    /// Opens an existing absolute private (`0700`) log directory for multi-generation
    /// rotated disk logging.
    pub fn open_existing_dir(
        dir: &Path,
        level: LogLevel,
        config: RotationConfig,
    ) -> io::Result<Arc<Self>> {
        let rotating = RotatingDir::open_existing_private(dir, config)?;
        Self::from_rotating(rotating, level, config)
    }

    /// Creates or opens `<parent>/<leaf>` (`0700`, refusing symlinks) for disk logging.
    pub fn open_or_create_under(
        parent: &Path,
        leaf: &str,
        level: LogLevel,
        config: RotationConfig,
    ) -> io::Result<Arc<Self>> {
        let rotating = RotatingDir::open_or_create_under(parent, leaf, config)?;
        Self::from_rotating(rotating, level, config)
    }

    fn from_rotating(
        rotating: RotatingDir,
        level: LogLevel,
        config: RotationConfig,
    ) -> io::Result<Arc<Self>> {
        let existing_app = rotating.list(DiskStream::Application)?;
        let existing_upd = rotating.list(DiskStream::Update)?;
        let mut ring = RingState::default();
        if !existing_app.is_empty() {
            ring.app_disk_generation += 1;
        }
        if !existing_upd.is_empty() {
            ring.update_disk_generation += 1;
        }
        if let Ok(Some(text)) = rotating.read(DiskStream::Application, "hrrdarr.txt") {
            hydrate_ring(&mut ring, &text);
        }
        let writer = DiskWriter::start(rotating)?;
        Ok(Arc::new(Self {
            level: AtomicU8::new(level as u8),
            config,
            disk: Some(writer),
            ring: Mutex::new(ring),
        }))
    }

    pub fn level(&self) -> LogLevel {
        LogLevel::from_u8(self.level.load(Ordering::Relaxed))
    }

    pub fn set_level(&self, level: LogLevel) {
        self.level.store(level as u8, Ordering::Relaxed);
    }

    pub fn config(&self) -> RotationConfig {
        self.config
    }

    pub fn has_disk(&self) -> bool {
        self.disk.is_some()
    }

    /// Redacts, records in the bounded in-memory ring, and persists to the
    /// appropriate rotated disk tiers. Returns the formatted log line.
    pub fn record(&self, raw: NewLogEntry) -> String {
        let now = chrono::Utc::now();
        let recorded_at = now.timestamp();
        let scope = match raw.scope.as_str() {
            "tv" => "tv".to_owned(),
            "movies" => "movies".to_owned(),
            _ => "system".to_owned(),
        };
        let component = redact::redact_text(&raw.component);
        let method = raw.method.map(|m| redact::redact_text(&m));
        let message = redact::redact_text(&raw.message);
        let exception = raw.exception.map(|e| redact::redact_text(&e));
        let exception_type = raw.exception_type.map(|e| redact::redact_text(&e));
        let subject = raw.subject.map(|s| redact::redact_text(&s));

        let active = self.level();
        let entry = StructuredLogEntry {
            id: 0,
            recorded_at,
            scope,
            level: raw.level,
            component,
            method,
            message,
            exception,
            exception_type,
            command_id: raw.command_id,
            library_id: raw.library_id,
            subject,
        };
        let line = format_disk_line(&now, &entry);

        if active == LogLevel::Off || raw.level == LogLevel::Off || raw.level > active {
            return line;
        }

        if let Ok(mut state) = self.ring.lock() {
            let id = state.next_id;
            state.next_id = state.next_id.saturating_add(1);
            if self.disk.is_some() {
                state.app_disk_generation = state.app_disk_generation.saturating_add(1);
            }
            if state.entries.len() >= MAX_RING_ENTRIES {
                state.entries.pop_front();
            }
            let mut stored = entry;
            stored.id = id;
            state.entries.push_back(stored);
        }

        if let Some(writer) = &self.disk
            && raw.level != LogLevel::Off
        {
            if raw.level <= LogLevel::Info {
                writer.enqueue(DiskTier::Info, line.clone());
            }
            if active >= LogLevel::Debug && raw.level <= LogLevel::Debug {
                writer.enqueue(DiskTier::Debug, line.clone());
            }
            if active >= LogLevel::Trace {
                writer.enqueue(DiskTier::Trace, line.clone());
            }
        }
        line
    }

    /// Writes a redacted line to the rotated update log stream (`update/update.txt`).
    pub fn record_update(&self, level: LogLevel, message: &str) {
        let now = chrono::Utc::now();
        let entry = StructuredLogEntry {
            id: 0,
            recorded_at: now.timestamp(),
            scope: "system".to_owned(),
            level,
            component: "hrrdarr::update".to_owned(),
            method: None,
            message: redact::redact_text(message),
            exception: None,
            exception_type: None,
            command_id: None,
            library_id: None,
            subject: None,
        };
        let line = format_disk_line(&now, &entry);
        if let Ok(mut state) = self.ring.lock() {
            state.update_disk_generation = state.update_disk_generation.saturating_add(1);
        }
        if let Some(writer) = &self.disk {
            writer.enqueue(DiskTier::Update, line);
        }
    }

    pub fn entries(&self) -> Vec<StructuredLogEntry> {
        self.ring
            .lock()
            .map(|state| state.entries.iter().cloned().collect())
            .unwrap_or_default()
    }

    pub fn max_entry_id(&self) -> i64 {
        self.ring
            .lock()
            .ok()
            .and_then(|state| state.entries.back().map(|e| e.id))
            .unwrap_or(0)
    }

    pub fn disk_generation(&self, stream: DiskStream) -> i64 {
        self.ring
            .lock()
            .map(|state| match stream {
                DiskStream::Application => state.app_disk_generation,
                DiskStream::Update => state.update_disk_generation,
            })
            .unwrap_or(0)
    }

    /// Clears all in-memory visible entries up to `through` if `through` matches
    /// the current highest visible entry ID (or when `through` is `None` for force clear).
    pub fn clear_entries(&self, expected_through: Option<i64>, scope: Option<&str>) -> bool {
        let Ok(mut state) = self.ring.lock() else {
            return false;
        };
        if let Some(expected) = expected_through {
            let current = state.entries.back().map(|e| e.id).unwrap_or(0);
            if current == 0 || current != expected {
                return false;
            }
        }
        let before = state.entries.len();
        match scope {
            None => state.entries.clear(),
            Some(domain) => state
                .entries
                .retain(|e| e.scope != domain && e.scope != "system"),
        }
        before != state.entries.len()
    }

    pub fn list_files(&self, stream: DiskStream) -> io::Result<Vec<DiskLogFile>> {
        let Some(writer) = &self.disk else {
            return Ok(Vec::new());
        };
        writer.flush();
        writer.dir.list(stream)
    }

    pub fn read_file(
        &self,
        stream: DiskStream,
        filename: &str,
        scope_filter: Option<&str>,
    ) -> io::Result<Option<String>> {
        let Some(writer) = &self.disk else {
            return Ok(None);
        };
        writer.flush();
        let Some(raw) = writer.dir.read(stream, filename)? else {
            return Ok(None);
        };
        let Some(domain) = scope_filter else {
            return Ok(Some(raw));
        };
        let mut filtered = String::with_capacity(raw.len());
        for line in raw.lines() {
            if line_visible_to_scope(line, domain) {
                filtered.push_str(line);
                filtered.push('\n');
            }
        }
        Ok(Some(filtered))
    }

    pub fn prune_disk(&self, stream: DiskStream, scope_filter: Option<&str>) -> io::Result<usize> {
        let removed = if let Some(writer) = &self.disk {
            writer.prune(stream)?
        } else {
            0
        };
        if removed > 0
            && let Ok(mut state) = self.ring.lock()
        {
            match stream {
                DiskStream::Application => {
                    state.app_disk_generation = state.app_disk_generation.saturating_add(1);
                }
                DiskStream::Update => {
                    state.update_disk_generation = state.update_disk_generation.saturating_add(1);
                }
            }
        }
        if stream == DiskStream::Application {
            let _ = self.clear_entries(None, scope_filter);
        }
        Ok(removed)
    }

    pub fn flush(&self) {
        if let Some(writer) = &self.disk {
            writer.flush();
        }
    }
}

/// Installs the global `tracing` subscriber for the running process. Safe to
/// call once at startup; returns `false` if a global subscriber was already set.
pub fn install_global(store: Arc<LogStore>, stderr: bool) -> bool {
    tracing::subscriber::set_global_default(LogSubscriber::new(store, stderr)).is_ok()
}

/// Builds a scoped `tracing::Dispatch` for isolated tests or task trees.
pub fn dispatch(store: Arc<LogStore>, stderr: bool) -> tracing::Dispatch {
    tracing::Dispatch::new(LogSubscriber::new(store, stderr))
}

fn format_disk_line(now: &chrono::DateTime<chrono::Utc>, entry: &StructuredLogEntry) -> String {
    let ts = now.to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let mut line = format!(
        "{ts}|{}|{}|{}|",
        entry.level.display_label(),
        entry.scope,
        entry.component
    );
    if let Some(method) = &entry.method {
        let _ = write!(line, "method={method} ");
    }
    line.push_str(&entry.message);
    if let Some(ex_type) = &entry.exception_type {
        let _ = write!(line, " exception_type={ex_type}");
    }
    if let Some(ex) = &entry.exception {
        let _ = write!(line, " exception={ex}");
    }
    line
}

fn line_visible_to_scope(line: &str, domain: &str) -> bool {
    let mut parts = line.splitn(5, '|');
    let _ts = parts.next();
    let _level = parts.next();
    match parts.next() {
        Some("system") | None => true,
        Some(scope) => scope == domain,
    }
}

fn hydrate_ring(ring: &mut RingState, text: &str) {
    for line in text.lines() {
        let mut parts = line.splitn(5, '|');
        let (Some(ts), Some(lvl), Some(scope), Some(component), Some(body)) = (
            parts.next(),
            parts.next(),
            parts.next(),
            parts.next(),
            parts.next(),
        ) else {
            continue;
        };
        let Ok(dt) = chrono::DateTime::parse_from_rfc3339(ts) else {
            continue;
        };
        let Some(level) = LogLevel::parse(lvl) else {
            continue;
        };
        if level == LogLevel::Off || !matches!(scope, "system" | "tv" | "movies") {
            continue;
        }
        let id = ring.next_id;
        ring.next_id = ring.next_id.saturating_add(1);
        if ring.entries.len() >= MAX_RING_ENTRIES {
            ring.entries.pop_front();
        }
        ring.entries.push_back(StructuredLogEntry {
            id,
            recorded_at: dt.timestamp(),
            scope: scope.to_owned(),
            level,
            component: component.to_owned(),
            method: None,
            message: body.to_owned(),
            exception: None,
            exception_type: None,
            command_id: None,
            library_id: None,
            subject: None,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::DirBuilderExt;

    #[test]
    fn subscriber_filters_external_targets_and_redacts_subsystem_fields() -> io::Result<()> {
        let dir = std::env::temp_dir().join(format!("hrrdarr-sub-{}", uuid::Uuid::new_v4()));
        std::fs::DirBuilder::new().mode(0o700).create(&dir)?;
        let store = LogStore::open_existing_dir(&dir, LogLevel::Trace, RotationConfig::default())?;
        let d = dispatch(store.clone(), false);

        tracing::dispatcher::with_default(&d, || {
            // Non-hrrdarr targets must be ignored completely (per.005).
            tracing::error!(target: "reqwest::connect", "raw secret=SHOULD_NOT_CAPTURE");
            tracing::info!(
                target: "hrrdarr::providers::indexer",
                scope = "tv",
                method = "search_tv",
                api_key = "SUPER_SECRET_API_KEY",
                endpoint = "https://user:pass@tracker.invalid/api?apikey=URL_SECRET&t=tvsearch",
                "indexer search finished"
            );
            tracing::debug!(
                target: "hrrdarr::search",
                scope = "movies",
                method = "evaluate",
                "movie candidate rejected"
            );
            tracing::trace!(
                target: "hrrdarr::worker",
                method = "tick",
                cookie = "SID=COOKIE_SECRET",
                "worker poll"
            );
            tracing::error!(
                target: "hrrdarr::import",
                scope = "tv",
                method = "owned_import",
                error_code = "destination_io_precommit",
                exception = "transfer failed Authorization: Bearer TOP_SECRET_JWT",
                "import failed"
            );
        });

        let entries = store.entries();
        assert_eq!(entries.len(), 4);
        assert_eq!(entries[0].component, "hrrdarr::providers::indexer");
        assert_eq!(entries[0].method.as_deref(), Some("search_tv"));
        assert_eq!(entries[0].scope, "tv");
        assert!(!entries[0].message.contains("SUPER_SECRET_API_KEY"));
        assert!(!entries[0].message.contains("URL_SECRET"));
        assert!(!entries[0].message.contains("pass"));
        assert!(entries[0].message.contains("[REDACTED]"));

        assert_eq!(entries[3].level, LogLevel::Error);
        assert_eq!(
            entries[3].exception_type.as_deref(),
            Some("destination_io_precommit")
        );
        let exc = entries[3].exception.as_deref().unwrap();
        assert!(!exc.contains("TOP_SECRET_JWT"));
        assert!(exc.contains("[REDACTED]"));

        let files = store.list_files(DiskStream::Application)?;
        let names: Vec<_> = files.iter().map(|f| f.filename.as_str()).collect();
        assert!(names.contains(&"hrrdarr.txt"));
        assert!(names.contains(&"hrrdarr.debug.txt"));
        assert!(names.contains(&"hrrdarr.trace.txt"));

        // Scope filtering keeps TV and movies isolated on V3 reads.
        let tv_debug = store
            .read_file(DiskStream::Application, "hrrdarr.debug.txt", Some("tv"))?
            .unwrap();
        assert!(tv_debug.contains("indexer search finished"));
        assert!(!tv_debug.contains("movie candidate rejected"));
        assert!(!tv_debug.contains("SHOULD_NOT_CAPTURE"));

        let movie_debug = store
            .read_file(DiskStream::Application, "hrrdarr.debug.txt", Some("movies"))?
            .unwrap();
        assert!(movie_debug.contains("movie candidate rejected"));
        assert!(!movie_debug.contains("indexer search finished"));

        drop(d);
        drop(store);
        std::fs::remove_dir_all(dir)?;
        Ok(())
    }
}
