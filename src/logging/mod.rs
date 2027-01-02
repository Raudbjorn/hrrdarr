//! Structured subsystem logging, source redaction, bounded in-memory log
//! projection, and multi-generation rotated disk log files.
pub mod redact;
pub mod rotation;
mod subscriber;
mod writer;

pub use rotation::{
    DEFAULT_MAX_ARCHIVE_FILES, DEFAULT_MAX_FILE_BYTES, DiskLogFile, DiskStream, DiskTier,
    MAX_ARCHIVE_FILES, MAX_MAX_FILE_BYTES, MIN_MAX_FILE_BYTES, RotatingDir, RotationConfig,
    parse_valid_filename,
};
pub use subscriber::LogSubscriber;
pub use writer::{CommitWaiter, CommittedPrune};

use std::{
    collections::VecDeque,
    fmt::Write as _,
    io,
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU8, Ordering},
    },
};
use writer::DiskWriter;

/// Base ID separating structured in-memory log entries from SQLite `system_events`
/// autoincrement IDs while staying well inside `i32::MAX` for V3 wire responses.
pub const LOG_ENTRY_ID_BASE: i64 = 1_000_000_000;

/// Response extension marker preventing the HTTP request logger from immediately
/// recreating deleted log files when logging a successful log-clear response.
#[derive(Clone, Copy, Debug)]
pub struct SuppressDiskHttpLog;
const MAX_RING_ENTRIES: usize = 4096;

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

pub(super) struct RingState {
    entries: VecDeque<StructuredLogEntry>,
    next_id: i64,
    events_generation: u64,
    app_disk_generation: u64,
    update_disk_generation: u64,
}

impl RingState {
    pub(super) fn disk_generation(&self, stream: DiskStream) -> u64 {
        match stream {
            DiskStream::Application => self.app_disk_generation,
            DiskStream::Update => self.update_disk_generation,
        }
    }

    pub(super) fn set_disk_generation(&mut self, stream: DiskStream, value: u64) {
        match stream {
            DiskStream::Application => self.app_disk_generation = value,
            DiskStream::Update => self.update_disk_generation = value,
        }
    }

    #[cfg(test)]
    pub(super) fn bump_disk_generation(&mut self, stream: DiskStream) -> u64 {
        match stream {
            DiskStream::Application => {
                self.app_disk_generation = self.app_disk_generation.saturating_add(1);
                self.app_disk_generation
            }
            DiskStream::Update => {
                self.update_disk_generation = self.update_disk_generation.saturating_add(1);
                self.update_disk_generation
            }
        }
    }
}

impl Default for RingState {
    fn default() -> Self {
        Self {
            entries: VecDeque::new(),
            next_id: LOG_ENTRY_ID_BASE + 1,
            events_generation: 0,
            app_disk_generation: 0,
            update_disk_generation: 0,
        }
    }
}

pub struct LogStore {
    level: AtomicU8,
    config: RotationConfig,
    disk: Option<DiskWriter>,
    ring: Arc<Mutex<RingState>>,
}

impl LogStore {
    /// Creates an in-memory-only structured log store (for remote DBs or tests).
    pub fn in_memory(level: LogLevel) -> Arc<Self> {
        Arc::new(Self {
            level: AtomicU8::new(level as u8),
            config: RotationConfig::default(),
            disk: None,
            ring: Arc::new(Mutex::new(RingState::default())),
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
        let mut ring_state = RingState::default();
        if !existing_app.is_empty() {
            ring_state.app_disk_generation = 1;
        }
        if !existing_upd.is_empty() {
            ring_state.update_disk_generation = 1;
        }
        if let Ok(Some(text)) = rotating.read(DiskStream::Application, "hrrdarr.txt") {
            hydrate_ring(&mut ring_state, &text);
        }
        let init_app_gen = ring_state.app_disk_generation;
        let init_upd_gen = ring_state.update_disk_generation;
        let ring = Arc::new(Mutex::new(ring_state));
        let writer = DiskWriter::start(rotating, init_app_gen, init_upd_gen)?;
        Ok(Arc::new(Self {
            level: AtomicU8::new(level as u8),
            config,
            disk: Some(writer),
            ring,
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

        let mut tier_writes: Vec<(DiskTier, String)> = Vec::new();
        if self.disk.is_some() {
            if raw.level <= LogLevel::Info {
                tier_writes.push((DiskTier::Info, line.clone()));
            }
            if active >= LogLevel::Debug && raw.level <= LogLevel::Debug {
                tier_writes.push((DiskTier::Debug, line.clone()));
            }
            if active >= LogLevel::Trace {
                tier_writes.push((DiskTier::Trace, line.clone()));
            }
        }

        if let Ok(mut state) = self.ring.lock() {
            let id = state.next_id;
            state.next_id = state.next_id.saturating_add(1);
            state.events_generation = state.events_generation.saturating_add(1);
            if state.entries.len() >= MAX_RING_ENTRIES {
                state.entries.pop_front();
            }
            let mut stored = entry;
            stored.id = id;
            state.entries.push_back(stored);

            if let Some(writer) = &self.disk
                && !tier_writes.is_empty()
            {
                let next_gen = state.app_disk_generation.saturating_add(1);
                if writer.enqueue_batch(&tier_writes, next_gen) {
                    state.app_disk_generation = next_gen;
                }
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
        if let Some(writer) = &self.disk
            && let Ok(mut state) = self.ring.lock()
        {
            let next_gen = state.update_disk_generation.saturating_add(1);
            if writer.enqueue_batch(&[(DiskTier::Update, line)], next_gen) {
                state.update_disk_generation = next_gen;
            }
        }
    }

    pub fn entries(&self) -> Vec<StructuredLogEntry> {
        self.ring
            .lock()
            .map(|state| state.entries.iter().cloned().collect())
            .unwrap_or_default()
    }

    /// Atomically snapshots the in-memory ring entries alongside their exact
    /// generation counter (`0` when the ring is currently empty).
    pub fn entries_with_generation(&self) -> (Vec<StructuredLogEntry>, u64) {
        self.ring
            .lock()
            .map(|state| {
                let entries: Vec<_> = state.entries.iter().cloned().collect();
                let generation = if entries.is_empty() {
                    0
                } else {
                    state.events_generation
                };
                (entries, generation)
            })
            .unwrap_or_default()
    }

    pub fn confirm_empty_entries(&self) -> bool {
        self.ring
            .lock()
            .map(|state| state.entries.is_empty())
            .unwrap_or(false)
    }

    /// Clears all in-memory entries if and only if the ring is non-empty and
    /// its generation exactly matches `expected_gen`.
    pub fn clear_entries_if_generation(&self, expected_gen: u64) -> bool {
        let Ok(mut state) = self.ring.lock() else {
            return false;
        };
        if state.entries.is_empty() || state.events_generation != expected_gen {
            return false;
        }
        state.entries.clear();
        state.events_generation = state.events_generation.saturating_add(1);
        true
    }

    /// Clears in-memory entries matching `scope` (`None` clears all entries).
    pub fn clear_entries(&self, scope: Option<&str>) -> bool {
        let Ok(mut state) = self.ring.lock() else {
            return false;
        };
        let before = state.entries.len();
        match scope {
            None => state.entries.clear(),
            Some(domain) => state
                .entries
                .retain(|e| e.scope != domain && e.scope != "system"),
        }
        if before != state.entries.len() {
            state.events_generation = state.events_generation.saturating_add(1);
            true
        } else {
            false
        }
    }

    pub fn list_files(&self, stream: DiskStream) -> io::Result<Vec<DiskLogFile>> {
        self.list_files_with_generation(stream, None)
            .map(|(files, _)| files)
    }

    pub fn list_files_with_generation(
        &self,
        stream: DiskStream,
        scope_filter: Option<&str>,
    ) -> io::Result<(Vec<DiskLogFile>, u64)> {
        let Some(writer) = &self.disk else {
            return Ok((Vec::new(), 0));
        };
        writer.list(stream, scope_filter)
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
        writer.read(stream, filename, scope_filter)
    }

    /// Pure in-memory validation and FIFO reservation for a two-phase native
    /// diagnostics clear. Call inside a short SQLite `Immediate` transaction
    /// before `tx.commit()` (zero disk I/O), then call `release_and_wait()`
    /// after `tx.commit()` succeeds (or drop on rollback to abort disk deletion).
    pub fn reserve_disk_prune_if_generation(
        &self,
        stream: DiskStream,
        expected_gen: u64,
    ) -> io::Result<Option<CommittedPrune>> {
        let Some(writer) = &self.disk else {
            return Ok(None);
        };
        writer.reserve_prune_if_generation(&self.ring, stream, expected_gen)
    }

    /// Pure in-memory check that no disk write or prune has advanced `stream`
    /// beyond `observed_empty_gen` since an empty `list_files_with_generation`.
    pub fn confirm_disk_generation_unchanged(
        &self,
        stream: DiskStream,
        observed_empty_gen: u64,
    ) -> bool {
        let Some(writer) = &self.disk else {
            return observed_empty_gen == 0;
        };
        let Ok(state) = self.ring.lock() else {
            return false;
        };
        writer.applied_generation(stream) == observed_empty_gen
            && state.disk_generation(stream) == observed_empty_gen
    }

    /// Scoped disk prune for V3 `ClearLog` / `DeleteLogFiles` / `DeleteUpdateLogFiles`.
    /// When `scope_filter` is `Some(domain)`, sibling-domain lines remain preserved
    /// in private `0600` files while lines visible to `domain` are removed.
    pub fn prune_disk(&self, stream: DiskStream, scope_filter: Option<&str>) -> io::Result<usize> {
        let Some(writer) = &self.disk else {
            return Ok(0);
        };
        writer.prune_scoped(&self.ring, stream, scope_filter)
    }

    pub fn prune_expired_disk_logs(&self, cutoff_unix: i64) -> io::Result<usize> {
        let Some(writer) = &self.disk else {
            return Ok(0);
        };
        writer.prune_expired(&self.ring, cutoff_unix)
    }

    pub fn flush(&self) {
        if let Some(writer) = &self.disk {
            writer.flush();
        }
    }
}

static GLOBAL_LOG_STORE: std::sync::OnceLock<Arc<LogStore>> = std::sync::OnceLock::new();

/// Installs the global `tracing` subscriber for the running process. Safe to
/// call once at startup; returns `false` if a global subscriber was already set.
pub fn install_global(store: Arc<LogStore>, stderr: bool) -> bool {
    let installed =
        tracing::subscriber::set_global_default(LogSubscriber::new(store.clone(), stderr)).is_ok();
    if installed {
        let _ = GLOBAL_LOG_STORE.set(store);
    }
    installed
}

/// Prunes aged rotated disk log archives through the installed global log store, if any.
pub fn prune_global_expired_logs(cutoff_unix: i64) -> io::Result<usize> {
    let Some(store) = GLOBAL_LOG_STORE.get() else {
        return Ok(0);
    };
    store.prune_expired_disk_logs(cutoff_unix)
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
        ring.events_generation = ring.events_generation.saturating_add(1);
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
