//! Import self-contained SQLite backup uploads; never open a source path or touch media.
//! Supported source contracts: Sonarr 212-241; Radarr 206 (inline metadata), 207-243 (split).
//! Raw records (including credentials) are retained privately, never activated or returned.
mod activity_records;
mod autotagging;
mod blocklist;
mod collections;
mod completed_download_handling;
mod credits;
mod custom_formats;
mod delay_profiles;
mod exclusions_filters;
mod history;
mod import_lists;
mod import_policy;
mod metadata_extras;
mod naming;
mod notifications;
mod profiles;
mod providers;
mod quality_definitions;
mod readers;
mod release_profiles;
mod revision_policy;
mod rich_media;
mod sidecars;
mod tags;

use crate::db::Database;
use libsql::{Connection, Value, params};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::atomic::{AtomicBool, Ordering},
};

// A normal library with its full history exceeds the original 32 MiB / 100,000-row bounds;
// the archive budget scales with the row budget. Cells, tables and columns stay bounded.
pub const MAX_SNAPSHOT_BYTES: usize = 256 * 1024 * 1024;
const MAX_ROWS: usize = 1_000_000;
const MAX_CELL_BYTES: usize = 1024 * 1024;
const MAX_TABLES: usize = 128;
const MAX_ARCHIVE_BYTES: usize = 512 * 1024 * 1024;
// ponytail: one importer per process; per-database permits if concurrent library imports are needed.
static IMPORT_ACTIVE: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Copy, Debug, Deserialize, Serialize, ts_rs::TS)]
#[serde(rename_all = "lowercase")]
#[ts(rename = "SnapshotApplication")]
pub enum Application {
    Sonarr,
    Radarr,
}
impl Application {
    fn name(self) -> &'static str {
        match self {
            Self::Sonarr => "sonarr",
            Self::Radarr => "radarr",
        }
    }
}

#[derive(Debug, Serialize, ts_rs::TS)]
#[ts(rename = "SnapshotReport")]
pub struct Report {
    pub application: Application,
    pub fingerprint: String,
    pub schema_version: i64,
    pub dry_run: bool,
    pub applied: bool,
    pub mapped: usize,
    pub duplicates: usize,
    pub metadata_backfilled: usize,
    // Blocking conflicts: any nonzero count rolls back the whole import.
    pub conflicts: usize,
    pub missing_file_records: usize,
    pub unsupported: Vec<Unsupported>,
    // Source provider rows that were not mapped. Blocking entries are also counted in `conflicts`.
    // Never contains source values.
    pub provider_conflicts: Vec<ProviderConflict>,
    pub policy: &'static str,
}
#[derive(Debug, Serialize, ts_rs::TS)]
#[ts(rename = "SnapshotProviderConflict")]
pub struct ProviderConflict {
    // `Indexers` or `DownloadClients`.
    pub table: &'static str,
    pub source_id: i64,
    pub reason: ProviderConflictReason,
    // Destination configurations examined for this row (0 for `client_unmapped`).
    pub candidates: usize,
    // Blocking unless the caller allowed unmapped providers; `client_unmapped` never blocks itself.
    pub blocking: bool,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, ts_rs::TS)]
#[serde(rename_all = "snake_case")]
#[ts(rename = "SnapshotProviderConflictReason")]
pub enum ProviderConflictReason {
    // More than one destination configuration exactly matches the source row.
    Ambiguous,
    // Destination configurations share implementation, endpoint and domain; none matches exactly.
    Differs,
    // The provider mapped to this row was deleted or its reconstructed configuration changed.
    MappingChanged,
    // An indexer bound to a source client that was not mapped; it is not reconstructed unbound.
    ClientUnmapped,
}
#[derive(Debug, Serialize, ts_rs::TS)]
#[ts(rename = "SnapshotUnsupported")]
pub struct Unsupported {
    pub table: String,
    pub rows: usize,
    pub columns: Vec<String>,
}

// Deliberately static: SQL/parser errors may include source values or credentials.
#[derive(Debug)]
pub struct ImportError(pub &'static str);
impl ImportError {
    /// Temporary matcher admission/execution failures must not become invalid uploads.
    pub fn retryable(&self) -> bool {
        matches!(
            self.0,
            "release_term_busy"
                | "release_term_timeout"
                | "release_term_worker_failed"
                | "release_term_state_changed"
        )
    }
}

impl std::fmt::Display for ImportError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}
impl std::error::Error for ImportError {}
impl From<libsql::Error> for ImportError {
    fn from(_: libsql::Error) -> Self {
        Self("snapshot query or destination write failed; transaction not committed")
    }
}
type Result<T> = std::result::Result<T, ImportError>;
type Record = BTreeMap<String, Value>;
struct Table {
    columns: Vec<String>,
    rows: Vec<Record>,
}
struct Source {
    tables: BTreeMap<String, Table>,
    version: i64,
}
#[derive(Clone)]
enum Field {
    Value(Value),
    Reference(&'static str, i64),
}
struct Entity {
    table: &'static str,
    source_id: i64,
    fields: Vec<(&'static str, Field)>,
    // A match on any key demands equality of every imported field; never overwrite.
    keys: Vec<Vec<&'static str>>,
}
struct Plan {
    entities: Vec<Entity>,
    seasons: Vec<(i64, i64, i64)>,
    missing: usize,
    unsupported: Vec<Unsupported>,
}
struct Stage(PathBuf);
impl Drop for Stage {
    fn drop(&mut self) {
        if std::fs::remove_dir_all(&self.0).is_err() {
            eprintln!(
                "{{\"level\":\"ERROR\",\"event\":\"snapshot_staging_cleanup_failed\",\"message\":\"Private snapshot staging may remain; inspect owner-only temporary directories\"}}"
            );
        }
    }
}
struct Active;
impl Drop for Active {
    fn drop(&mut self) {
        IMPORT_ACTIVE.store(false, Ordering::Release);
    }
}

/// Single-flight admission, acquirable before an HTTP body is buffered so concurrent
/// uploads cannot each retain a full snapshot while an import is running.
pub struct Admission(Active);
pub fn try_admit() -> Option<Admission> {
    if IMPORT_ACTIVE
        .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
        .is_ok()
    {
        Some(Admission(Active))
    } else {
        None
    }
}

pub async fn import(
    db: &Database,
    app: Application,
    bytes: Vec<u8>,
    dry_run: bool,
) -> Result<Report> {
    import_inner(db, app, bytes, dry_run, None, None).await
}

/// Import with admission already acquired (see [`try_admit`]); the guard releases on drop.
pub async fn import_admitted(
    db: &Database,
    app: Application,
    bytes: Vec<u8>,
    dry_run: bool,
    options: Option<ProviderOptions<'_>>,
    admission: Admission,
) -> Result<Report> {
    import_inner(db, app, bytes, dry_run, options, Some(admission)).await
}

/// Explicitly reconstruct supported provider configuration, disabled and untested.
/// Any unmapped source provider is a blocking conflict.
pub async fn import_with_providers(
    db: &Database,
    app: Application,
    bytes: Vec<u8>,
    dry_run: bool,
    key: Option<&crate::providers::CredentialKey>,
) -> Result<Report> {
    import_with_provider_options(
        db,
        app,
        bytes,
        dry_run,
        ProviderOptions {
            key,
            allow_unmapped: false,
        },
    )
    .await
}
#[derive(Clone, Copy)]
pub struct ProviderOptions<'a> {
    pub key: Option<&'a crate::providers::CredentialKey>,
    // Commit the rest of the import while unresolved source providers stay unmapped and reported.
    pub allow_unmapped: bool,
}
pub async fn import_with_provider_options(
    db: &Database,
    app: Application,
    bytes: Vec<u8>,
    dry_run: bool,
    options: ProviderOptions<'_>,
) -> Result<Report> {
    import_inner(db, app, bytes, dry_run, Some(options), None).await
}
async fn import_inner(
    db: &Database,
    app: Application,
    bytes: Vec<u8>,
    dry_run: bool,
    provider_options: Option<ProviderOptions<'_>>,
    admission: Option<Admission>,
) -> Result<Report> {
    if !db.permits_private_snapshots() {
        return Err(ImportError(
            "snapshot retention requires a private local database (owner-only permissions)",
        ));
    }
    let _active = match admission {
        Some(Admission(active)) => active,
        None => {
            if IMPORT_ACTIVE
                .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
                .is_err()
            {
                return Err(ImportError(
                    "another snapshot import is active; retry after it completes",
                ));
            }
            Active
        }
    };
    if bytes.len() < 100 || bytes.len() > MAX_SNAPSHOT_BYTES || &bytes[..16] != b"SQLite format 3\0"
    {
        return Err(ImportError(
            "upload must be a self-contained SQLite backup of at most 256 MiB",
        ));
    }
    // WAL headers cannot establish completeness without their WAL. Require a backup
    // exported in rollback-journal format, not a copied live main database.
    if bytes[18] != 1 || bytes[19] != 1 {
        return Err(ImportError(
            "WAL-mode uploads are not self-contained; export a consistent SQLite backup in DELETE journal mode",
        ));
    }
    let fingerprint = hex(ring::digest::digest(&ring::digest::SHA256, &bytes).as_ref());
    let (source, _active) = tokio::task::spawn_blocking(move || {
        let result = tokio::runtime::Handle::current().block_on(read_upload(bytes, app));
        result.map(|source| (source, _active))
    })
    .await
    .map_err(|_| ImportError("snapshot reader failed"))??;
    let mut plan = match app {
        Application::Sonarr => readers::sonarr(&source)?,
        Application::Radarr => readers::radarr(&source)?,
    };
    let collection_plan = collections::read(&source, app, &mut plan.unsupported)?;
    let credits_plan = credits::read(&source, app, &mut plan.unsupported)?;
    let cdh_plan = completed_download_handling::read(&source, &mut plan.unsupported)?;
    let revision_policy_plan = revision_policy::read(&source, &mut plan.unsupported)?;
    let import_policy_plan = import_policy::read(&source, &mut plan.unsupported)?;
    let naming_plan = naming::read(&source, app, &mut plan.unsupported);
    let release_profile_plan = release_profiles::read(&source, app, &mut plan.unsupported).await?;
    let delay_plan = delay_profiles::read(&source, app, &mut plan.unsupported)?;
    let tag_plan = tags::read(&source, app, &mut plan.unsupported)?;
    let autotag_plan = autotagging::read(&source, app, &mut plan.unsupported)?;
    let lists = import_lists::read(&source, app, &mut plan.unsupported)?;
    let profile_plan = profiles::read(&source, app, &mut plan.unsupported).await?;
    let blocklist_plan = blocklist::read(&source, app, &mut plan.unsupported)?;
    let history_plan = history::read(&source, app, &mut plan.unsupported)?;
    let quality_defs_plan = quality_definitions::read(&source, app, &mut plan.unsupported)?;
    let exclusions_filters_plan = exclusions_filters::read(&source, app, &mut plan.unsupported)?;
    let metadata_extras_plan = metadata_extras::read(&source, app, &mut plan.unsupported)?;
    let sidecars_plan = sidecars::read(&source, app, &mut plan.unsupported)?;
    let activity_plan = activity_records::read(&source, app, &mut plan.unsupported)?;
    let provider_plan = if provider_options.is_some() {
        providers::read(&source, app, &mut plan.unsupported)?
    } else {
        Vec::new()
    };
    let mut report = Report {
        application: app,
        fingerprint,
        schema_version: source.version,
        dry_run,
        applied: false,
        mapped: 0,
        duplicates: 0,
        metadata_backfilled: 0,
        conflicts: 0,
        missing_file_records: plan.missing,
        unsupported: plan.unsupported,
        provider_conflicts: Vec::new(),
        policy: "Core library, supported Radarr collections/exclusions and tags/assignments, supported custom formats, whole profiles and assignments, disabled credential-free import lists and cached items, supported revision/delay/release-profile/CDH/import-policy settings, and supported source History and managed Blocklist facts only. Unsupported records/fields including credentials are retained privately and remain inactive. No source clients, jobs or sessions are resumed. Supported CDH settings may reconcile existing enabled native scopes. Media existence, permissions, mounts and path mappings are unverified; no media was accessed. Upload must be an exported consistent backup, not a live database copy.",
    };
    if let Some(options) = provider_options {
        report.policy = if options.allow_unmapped {
            "Supported Radarr collections/exclusions, tags/assignments, custom formats and whole profiles/assignments, disabled credential-free import lists and cached items, supported revision/delay/release-profile/CDH/import-policy settings, source History/Blocklist facts and provider configurations are reconstructed. Supported notifications are created disabled, never sent, and left unchanged on replay. A source indexer or client binds to the one existing configuration that exactly matches it, unchanged whatever its enabled or test state; otherwise it is created disabled and untested. Unresolved source providers stay unmapped, are listed in provider_conflicts and do not block the rest of the import; indexers bound to them are not reconstructed. Credentials require the configured encryption key. Unsupported fields and all raw source rows remain private archives. No source clients, jobs or sessions are resumed. Supported CDH settings may reconcile existing enabled native scopes. No network or media access occurs."
        } else {
            "Supported Radarr collections/exclusions, tags/assignments, custom formats and whole profiles/assignments, disabled credential-free import lists and cached items, supported revision/delay/release-profile/CDH/import-policy settings, source History/Blocklist facts and provider configurations are reconstructed. Supported notifications are created disabled, never sent, and left unchanged on replay. A source indexer or client binds to the one existing configuration that exactly matches it, unchanged whatever its enabled or test state; otherwise it is created disabled and untested. Any unresolved source provider is a blocking conflict listed in provider_conflicts. Credentials require the configured encryption key. Unsupported fields and all raw source rows remain private archives. No source clients, jobs or sessions are resumed. Supported CDH settings may reconcile existing enabled native scopes. No network or media access occurs."
        };
    }
    let conn = db.connect().await?;
    let tx = conn
        .transaction_with_behavior(libsql::TransactionBehavior::Immediate)
        .await?;
    let result = async {
        let prepared =
            profiles::prepare(&tx, &profile_plan, &mut plan.entities, &mut report).await?;
        write(
            &tx,
            &source,
            &plan.entities,
            &plan.seasons,
            &mut report,
            true,
        )
        .await?;
        quality_definitions::write(&tx, &quality_defs_plan, &mut report).await?;
        profiles::finish(&tx, prepared, &mut report).await?;
        tags::write(&tx, &tag_plan, &mut report).await?;
        import_lists::write(&tx, lists, &mut report).await?;
        autotagging::write(&tx, &autotag_plan, &mut report).await?;
        credits::write(&tx, &credits_plan, &mut report).await?;
        exclusions_filters::write(&tx, &exclusions_filters_plan, &mut report).await?;
        metadata_extras::write(&tx, &metadata_extras_plan, &mut report).await?;
        sidecars::write(&tx, &sidecars_plan, &mut report).await?;
        activity_records::write(&tx, &activity_plan, &mut report).await?;
        let collections_changed = collections::write(&tx, &collection_plan, &mut report).await?;
        // Owner paths have their own triggers. Only changed collection policy needs a second mark.
        if collections_changed
            && tx
                .query(
                    "SELECT 1 FROM sqlite_schema WHERE type='table' AND name='health_checks'",
                    (),
                )
                .await?
                .next()
                .await?
                .is_some()
        {
            crate::health::collection_roots_changed(&tx)
                .await
                .map_err(|_| ImportError("snapshot health invalidation failed"))?;
        }
        revision_policy::write(&tx, revision_policy_plan, &mut report).await?;
        import_policy::write(&tx, import_policy_plan.as_ref(), &mut report).await?;
        naming::write(&tx, naming_plan, &mut report).await?;
        delay_profiles::write(&tx, delay_plan.as_ref(), &mut report).await?;
        history::write(&tx, &history_plan, &mut report).await?;
        blocklist::write(&tx, &blocklist_plan, &mut report).await?;
        if let Some(options) = provider_options {
            providers::write(&tx, &provider_plan, options, &mut report).await?;
            notifications::write(&tx, &source, options.key, &mut report).await?;
        }
        release_profiles::write(&tx, release_profile_plan.as_ref(), &mut report).await?;
        if tx
            .query(
                "SELECT 1 FROM pragma_table_info('snapshot_imports') WHERE name='extended_snapshot_version'",
                (),
            )
            .await?
            .next()
            .await?
            .is_some()
        {
            tx.execute(
                "UPDATE snapshot_imports SET extended_snapshot_version=1 WHERE application=?1 AND fingerprint=?2",
                params![report.application.name(), report.fingerprint.clone()],
            )
            .await?;
        }
        completed_download_handling::write(&tx, cdh_plan, &mut report).await
    }
    .await;
    match result {
        Ok(()) if !dry_run && report.conflicts == 0 => {
            tx.commit().await?;
            report.applied = true;
        }
        Ok(()) => {
            tx.rollback().await?;
        }
        Err(error) => {
            tx.rollback().await.map_err(|_| {
                ImportError("snapshot rollback failed; inspect database integrity before retrying")
            })?;
            return Err(error);
        }
    }
    Ok(report)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}
fn identifier(s: &str) -> Result<String> {
    if s.is_empty() || s.len() > 128 || !s.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_') {
        return Err(ImportError("unsupported source identifier"));
    }
    Ok(format!("\"{s}\""))
}
async fn read_upload(bytes: Vec<u8>, app: Application) -> Result<Source> {
    use std::io::Write;
    let directory = std::env::temp_dir().join(format!("hrrdarr-snapshot-{}", uuid::Uuid::new_v4()));
    let mut builder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder
        .create(&directory)
        .map_err(|_| ImportError("cannot create private snapshot staging"))?;
    let _stage = Stage(directory.clone());
    let path = directory.join("snapshot.db");
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options
        .open(&path)
        .map_err(|_| ImportError("cannot stage snapshot"))?;
    file.write_all(&bytes)
        .map_err(|_| ImportError("cannot stage snapshot"))?;
    drop(file);
    let database = libsql::Builder::new_local(&path)
        .flags(libsql::OpenFlags::SQLITE_OPEN_READ_ONLY)
        .build()
        .await?;
    let conn = database.connect()?;
    conn.execute_batch(
        "PRAGMA query_only=ON; PRAGMA trusted_schema=OFF; PRAGMA ignore_check_constraints=ON;",
    )
    .await?;
    let mut tables = BTreeMap::new();
    let mut objects = conn.query("SELECT name, type, sql FROM sqlite_schema WHERE name NOT LIKE 'sqlite_%' ORDER BY name", ()).await?;
    while let Some(row) = objects.next().await? {
        let kind: String = row.get(1)?;
        if kind == "index" {
            continue;
        }
        if kind != "table"
            || row
                .get::<String>(2)?
                .to_ascii_uppercase()
                .contains("VIRTUAL TABLE")
        {
            return Err(ImportError(
                "snapshot views, triggers and virtual tables are unsupported",
            ));
        }
        if tables.len() >= MAX_TABLES {
            return Err(ImportError("snapshot exceeds table limit"));
        }
        let name: String = row.get(0)?;
        identifier(&name)?;
        tables.insert(
            name,
            Table {
                columns: Vec::new(),
                rows: Vec::new(),
            },
        );
    }
    // Reject computed columns; expression indexes are valid in Sonarr233 and are never used below.
    for (name, table) in &mut tables {
        let mut columns = conn
            .query(&format!("PRAGMA table_xinfo({})", identifier(name)?), ())
            .await?;
        while let Some(row) = columns.next().await? {
            if row.get::<i64>(6)? != 0 {
                return Err(ImportError(
                    "generated or hidden snapshot columns are unsupported",
                ));
            }
            if table.columns.len() >= 256 {
                return Err(ImportError("snapshot exceeds column limit"));
            }
            let column: String = row.get(1)?;
            identifier(&column)?;
            table.columns.push(column);
        }
    }
    // quick_check omits index-content verification; ignore_check_constraints prevents
    // execution of source CHECK expressions. Readers/destination validate imported fields.
    let mut integrity = conn.query("PRAGMA quick_check", ()).await?;
    if integrity
        .next()
        .await?
        .ok_or(ImportError("missing integrity result"))?
        .get::<String>(0)?
        != "ok"
        || integrity.next().await?.is_some()
    {
        return Err(ImportError("snapshot integrity check failed"));
    }
    let mut collection_bytes = 0usize;
    if matches!(app, Application::Radarr) {
        for name in tables.keys() {
            collections::preflight(&conn, name, &mut collection_bytes).await?;
        }
    }
    let encoding: String = conn
        .query("PRAGMA encoding", ())
        .await?
        .next()
        .await?
        .ok_or(ImportError("missing source encoding"))?
        .get(0)?;
    let mut row_count = 0;
    let mut archive_bytes = 0;
    for (name, table) in &mut tables {
        // libSQL 0.9.30 reads TEXT via CStr, which truncates at embedded NUL.
        // Project bounded byte payloads alongside original storage types instead.
        // Names were validated once above; at most 512 result columns are produced.
        let projection = table.columns.iter().map(|column| {
            let quoted = identifier(column)?;
            Ok(format!("typeof({quoted}),CASE WHEN typeof({quoted}) IN ('text','blob') THEN coalesce(substr(CAST({quoted} AS BLOB),1,{}),X'') ELSE {quoted} END",MAX_CELL_BYTES+1))
        }).collect::<Result<Vec<_>>>()?.join(",");
        let mut rows = conn
            .query(
                &format!(
                    "SELECT {projection} FROM {} NOT INDEXED LIMIT {}",
                    identifier(name)?,
                    MAX_ROWS + 1
                ),
                (),
            )
            .await?;
        while let Some(row) = rows.next().await? {
            row_count += 1;
            if row_count > MAX_ROWS {
                return Err(ImportError("snapshot exceeds row limit"));
            }
            let mut record = BTreeMap::new();
            for (i, col) in table.columns.iter().enumerate() {
                let kind: String = row.get((i * 2) as i32)?;
                let payload = row.get_value((i * 2 + 1) as i32)?;
                let value = match (kind.as_str(), payload) {
                    ("text" | "blob", Value::Blob(bytes)) => {
                        if bytes.len() > MAX_CELL_BYTES {
                            return Err(ImportError("snapshot exceeds cell limit"));
                        }
                        if kind == "text" {
                            Value::Text(decode_source_text(bytes, &encoding)?)
                        } else {
                            Value::Blob(bytes)
                        }
                    }
                    ("integer", value @ Value::Integer(_)) | ("null", value @ Value::Null) => value,
                    ("real", Value::Real(value)) if value.is_finite() => Value::Real(value),
                    ("real", Value::Real(_)) => {
                        return Err(ImportError("unsupported non-finite source value"));
                    }
                    _ => return Err(ImportError("invalid source storage type")),
                };
                record.insert(col.clone(), value);
            }
            archive_bytes += archive(&record)?.len();
            if archive_bytes > MAX_ARCHIVE_BYTES {
                return Err(ImportError("snapshot exceeds archive limit"));
            }
            table.rows.push(record);
        }
    }
    let versions = tables
        .get("VersionInfo")
        .ok_or(ImportError("snapshot is missing VersionInfo"))?;
    let version = versions
        .rows
        .iter()
        .map(|r| integer(r, "Version"))
        .collect::<Result<Vec<_>>>()?
        .into_iter()
        .max()
        .ok_or(ImportError("snapshot has no schema version"))?;
    Ok(Source { tables, version })
}

// CAST(TEXT AS BLOB) preserves source bytes in the database encoding, including NULs.
fn decode_source_text(raw: Vec<u8>, encoding: &str) -> Result<String> {
    let invalid = ImportError("invalid source text encoding");
    let decoded = match encoding {
        "UTF-8" => String::from_utf8(raw).map_err(|_| invalid)?,
        "UTF-16le" | "UTF-16be" => {
            if raw.len() % 2 != 0 {
                return Err(invalid);
            }
            let units = raw.chunks_exact(2).map(|v| {
                if encoding == "UTF-16le" {
                    u16::from_le_bytes([v[0], v[1]])
                } else {
                    u16::from_be_bytes([v[0], v[1]])
                }
            });
            std::char::decode_utf16(units)
                .collect::<std::result::Result<String, _>>()
                .map_err(|_| invalid)?
        }
        _ => return Err(invalid),
    };
    if decoded.len() > MAX_CELL_BYTES {
        return Err(ImportError("snapshot exceeds cell limit"));
    }
    Ok(decoded)
}

fn archive(record: &Record) -> Result<String> {
    // Tagged values retain blobs and SQL nulls without guessing a JSON/string contract.
    let mut object = serde_json::Map::new();
    for (key, value) in record {
        let encoded = match value {
            Value::Null => serde_json::json!(["null"]),
            Value::Integer(n) => serde_json::json!(["integer", n]),
            Value::Real(n) if n.is_finite() => serde_json::json!(["real", n]),
            Value::Text(s) => serde_json::json!(["text", s]),
            Value::Blob(b) => serde_json::json!(["blob_hex", hex(b)]),
            _ => return Err(ImportError("unsupported non-finite source value")),
        };
        object.insert(key.clone(), encoded);
    }
    serde_json::to_string(&object).map_err(|_| ImportError("cannot archive source row"))
}
fn integer(row: &Record, col: &str) -> Result<i64> {
    match row.get(col) {
        Some(Value::Integer(n)) => Ok(*n),
        _ => Err(ImportError("required source integer is absent or invalid")),
    }
}
fn text<'a>(row: &'a Record, col: &str) -> Result<&'a str> {
    match row.get(col) {
        Some(Value::Text(s)) if !s.trim().is_empty() && !s.contains('\0') => Ok(s),
        _ => Err(ImportError("required source text is absent or invalid")),
    }
}
fn positive(row: &Record, col: &str) -> Result<i64> {
    let n = integer(row, col)?;
    if n <= 0 {
        return Err(ImportError("source identity must be positive"));
    }
    Ok(n)
}
fn boolean(row: &Record, col: &str) -> Result<i64> {
    let n = integer(row, col)?;
    if !(0..=1).contains(&n) {
        return Err(ImportError("source monitoring value must be boolean"));
    }
    Ok(n)
}
fn optional_id(row: &Record, col: &str) -> Result<Option<i64>> {
    match row.get(col) {
        Some(Value::Null) | Some(Value::Integer(0)) => Ok(None),
        Some(Value::Integer(n)) if *n > 0 => Ok(Some(*n)),
        _ => Err(ImportError("invalid source file identity")),
    }
}

fn is_extended_column(table: &str, col: &str) -> bool {
    match table {
        "series" => rich_media::EXTENDED_SERIES_COLUMNS.contains(&col),
        "movie_metadata" => rich_media::EXTENDED_MOVIE_METADATA_COLUMNS.contains(&col),
        "file_metadata" => matches!(col, "original_file_path" | "release_hash"),
        _ => false,
    }
}

fn is_backfillable_column(
    table: &str,
    col: &str,
    old_metadata: bool,
    old_series_runtime: bool,
    old_extended: bool,
) -> bool {
    (old_metadata && table == "episodes" && crate::episodes::METADATA_COLUMNS.contains(&col))
        || (old_series_runtime && table == "series" && col == "runtime")
        || (old_extended && is_extended_column(table, col))
}

async fn write(
    conn: &Connection,
    source: &Source,
    entities: &[Entity],
    seasons: &[(i64, i64, i64)],
    report: &mut Report,
    series_runtime_supported: bool,
) -> Result<()> {
    let app = report.application.name();
    let has_extended_snapshot = conn
        .query(
            "SELECT 1 FROM pragma_table_info('snapshot_imports') WHERE name='extended_snapshot_version'",
            (),
        )
        .await?
        .next()
        .await?
        .is_some();
    // Production always requires 0055 and 0290. Only historical fixture entrypoints
    // construct predecessor schemas without these provenance columns.
    if series_runtime_supported && has_extended_snapshot {
        conn.execute("INSERT INTO snapshot_imports (application,fingerprint,schema_version,episode_metadata_version,series_runtime_version,extended_snapshot_version) VALUES (?1,?2,?3,1,1,1) ON CONFLICT DO NOTHING", params![app, report.fingerprint.clone(), source.version]).await?;
    } else if series_runtime_supported {
        conn.execute("INSERT INTO snapshot_imports (application,fingerprint,schema_version,episode_metadata_version,series_runtime_version) VALUES (?1,?2,?3,1,1) ON CONFLICT DO NOTHING", params![app, report.fingerprint.clone(), source.version]).await?;
    } else {
        conn.execute("INSERT INTO snapshot_imports (application,fingerprint,schema_version,episode_metadata_version) VALUES (?1,?2,?3,1) ON CONFLICT DO NOTHING", params![app, report.fingerprint.clone(), source.version]).await?;
    }
    let old_series_runtime = series_runtime_supported && conn.query("SELECT series_runtime_version FROM snapshot_imports WHERE application=?1 AND fingerprint=?2",params![app,report.fingerprint.clone()]).await?.next().await?.ok_or(ImportError("snapshot mapping disappeared"))?.get::<i64>(0)?==0;
    let old_metadata=conn.query("SELECT episode_metadata_version FROM snapshot_imports WHERE application=?1 AND fingerprint=?2",params![app,report.fingerprint.clone()]).await?.next().await?.ok_or(ImportError("snapshot mapping disappeared"))?.get::<i64>(0)?==0;
    let old_extended = has_extended_snapshot
        && conn
            .query(
                "SELECT extended_snapshot_version FROM snapshot_imports WHERE application=?1 AND fingerprint=?2",
                params![app, report.fingerprint.clone()],
            )
            .await?
            .next()
            .await?
            .ok_or(ImportError("snapshot mapping disappeared"))?
            .get::<i64>(0)?
            == 0;
    let mut ids = BTreeMap::new();
    let mut seasons_done = false;
    let mut roots_changed = false;
    let mut mappings_changed = false;
    // Predecessor-schema fixtures also use this writer. Check capabilities
    // once per import so old fixtures keep their original allocation behavior.
    let schema = conn
        .query(
            "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='rss_candidate_imports'),
                    EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='retired_resource_ids')",
            (),
        )
        .await?
        .next()
        .await?
        .ok_or(ImportError("snapshot destination schema unavailable"))?;
    let has_retirement = schema.get::<i64>(0)? != 0;
    let has_resource_ids = schema.get::<i64>(1)? != 0;
    for entity in entities {
        if entity.table == "episodes" && !seasons_done {
            write_seasons(conn, seasons, &ids, report).await?;
            seasons_done = true;
        }
        let mut fields = Vec::new();
        let mut unresolved = false;
        for (col, field) in &entity.fields {
            if entity.table == "series" && *col == "runtime" && !series_runtime_supported {
                continue;
            }
            if !has_extended_snapshot
                && is_extended_column(entity.table, col)
                && !(entity.table == "file_metadata"
                    && *col == "original_file_path"
                    && matches!(report.application, Application::Radarr))
            {
                continue;
            }
            let value = match field {
                Field::Value(v) => v.clone(),
                Field::Reference(table, id) => match ids.get(&(*table, *id)) {
                    Some(id) => Value::Integer(*id),
                    None => {
                        unresolved = true;
                        break;
                    }
                },
            };
            fields.push((*col, value));
        }
        if unresolved {
            report.conflicts += 1;
            continue;
        }
        let columns = fields.iter().map(|(c, _)| *c).collect::<Vec<_>>().join(",");
        let values = fields.iter().map(|(_, v)| v.clone()).collect::<Vec<_>>();
        let predicates = entity
            .keys
            .iter()
            .map(|key| {
                key.iter()
                    .map(|col| format!("t.{col} = i.{col}"))
                    .collect::<Vec<_>>()
                    .join(" AND ")
            })
            .map(|s| format!("({s})"))
            .collect::<Vec<_>>()
            .join(" OR ");
        let mut matching = conn.query(&format!("WITH incoming({columns}) AS (VALUES ({})) SELECT t.id,{} FROM {} t, incoming i WHERE {}", (1..=values.len()).map(|i| format!("?{i}")).collect::<Vec<_>>().join(","), fields.iter().map(|(c,_)| format!("t.{c}")).collect::<Vec<_>>().join(","), entity.table, predicates), values.clone()).await?;
        let mut matches = Vec::new();
        while let Some(row) = matching.next().await? {
            let equal = values.iter().enumerate().all(|(i, v)| {
                row.get_value((i + 1) as i32)
                    .is_ok_and(|actual| actual == *v)
            });
            let mut backfill_cols = Vec::new();
            let mut can_backfill = old_metadata || old_series_runtime || old_extended;
            if can_backfill && !equal {
                for (i, (col, value)) in fields.iter().enumerate() {
                    let Ok(actual) = row.get_value((i + 1) as i32) else {
                        can_backfill = false;
                        break;
                    };
                    if actual == *value {
                        continue;
                    }
                    if actual == Value::Null
                        && is_backfillable_column(
                            entity.table,
                            col,
                            old_metadata,
                            old_series_runtime,
                            old_extended,
                        )
                    {
                        backfill_cols.push((*col, value.clone()));
                    } else {
                        can_backfill = false;
                        break;
                    }
                }
            } else {
                can_backfill = false;
            }
            matches.push((row.get::<i64>(0)?, equal, can_backfill, backfill_cols));
        }
        let mapped = conn.query("SELECT destination_id FROM snapshot_mappings WHERE application=?1 AND fingerprint=?2 AND destination_table=?3 AND source_id=?4", params![app, report.fingerprint.clone(), entity.table, entity.source_id]).await?.next().await?;
        // A replacement archive is not an active snapshot file candidate, even when
        // an old provenance mapping survives or the source path now matches its archive.
        if has_retirement && entity.table == "episode_files" {
            let mut ids = matches.iter().map(|(id, _, _, _)| *id).collect::<Vec<_>>();
            if let Some(row) = &mapped {
                ids.push(row.get::<i64>(0)?);
            }
            let mut retired = false;
            for id in ids {
                if conn.query("SELECT 1 FROM rss_candidate_imports WHERE old_episode_file_id=? AND retirement_state='quarantined' LIMIT 1", [id]).await?.next().await?.is_some() {
                    retired = true;
                    break;
                }
            }
            if retired {
                report.conflicts += 1;
                continue;
            }
        }
        let id = match matches.as_slice() {
            [(id, true, _, _)]
                if mapped
                    .as_ref()
                    .is_none_or(|r| r.get::<i64>(0).ok() == Some(*id)) =>
            {
                report.duplicates += 1;
                *id
            }
            [(id, false, true, backfill_cols)]
                if !backfill_cols.is_empty()
                    && mapped
                        .as_ref()
                        .is_some_and(|r| r.get::<i64>(0).ok() == Some(*id)) =>
            {
                let mut values = backfill_cols
                    .iter()
                    .map(|(_, v)| v.clone())
                    .collect::<Vec<_>>();
                values.push(Value::Integer(*id));
                conn.execute(
                    &format!(
                        "UPDATE {} SET {} WHERE id=?",
                        entity.table,
                        backfill_cols
                            .iter()
                            .map(|(c, _)| format!("{c}=?"))
                            .collect::<Vec<_>>()
                            .join(",")
                    ),
                    values,
                )
                .await?;
                report.metadata_backfilled += 1;
                *id
            }
            [] if mapped.is_none() => {
                let placeholders = (1..=values.len())
                    .map(|i| format!("?{i}"))
                    .collect::<Vec<_>>()
                    .join(",");
                let sql = if has_resource_ids
                    && matches!(
                        entity.table,
                        "series"
                            | "episodes"
                            | "episode_files"
                            | "movie_metadata"
                            | "movies"
                            | "movie_files"
                    ) {
                    crate::db::resource_ids::insert_sql(entity.table, &columns, &placeholders)
                } else {
                    format!(
                        "INSERT INTO {} ({columns}) VALUES ({placeholders})",
                        entity.table
                    )
                };
                conn.execute(&sql, values).await?;
                roots_changed |= entity.table == "root_folders";
                mappings_changed |= entity.table == "remote_path_mappings";
                report.mapped += 1;
                conn.last_insert_rowid()
            }
            _ => {
                report.conflicts += 1;
                continue;
            }
        };
        ids.insert((entity.table, entity.source_id), id);
        conn.execute("INSERT INTO snapshot_mappings (application,fingerprint,destination_table,source_id,destination_id) VALUES (?1,?2,?3,?4,?5) ON CONFLICT DO NOTHING", params![app,report.fingerprint.clone(),entity.table,entity.source_id,id]).await?;
    }
    if !seasons_done {
        write_seasons(conn, seasons, &ids, report).await?;
    }
    readers::verify_remote_order(conn, entities, &ids, report).await?;
    // Historical-schema fixture imports predate health; live imports always have this registry.
    if (roots_changed || mappings_changed)
        && conn
            .query(
                "SELECT 1 FROM sqlite_schema WHERE type='table' AND name='health_checks'",
                (),
            )
            .await?
            .next()
            .await?
            .is_some()
    {
        let media = match report.application {
            Application::Sonarr => crate::api::MediaDomain::Tv,
            Application::Radarr => crate::api::MediaDomain::Movies,
        };
        if roots_changed {
            crate::health::library_roots_changed(conn, media)
                .await
                .map_err(|_| ImportError("snapshot health invalidation failed"))?;
        }
        crate::health::download_roots_changed(conn, if roots_changed { None } else { Some(media) })
            .await
            .map_err(|_| ImportError("snapshot health invalidation failed"))?;
    }
    for (table, data) in &source.tables {
        for (i, row) in data.rows.iter().enumerate() {
            conn.execute("INSERT INTO snapshot_records (application,fingerprint,source_table,ordinal,record_json) VALUES (?1,?2,?3,?4,?5) ON CONFLICT DO NOTHING",params![app,report.fingerprint.clone(),table.clone(),i as i64,archive(row)?]).await?;
        }
    }
    conn.execute("UPDATE snapshot_imports SET episode_metadata_version=1 WHERE application=?1 AND fingerprint=?2",params![app,report.fingerprint.clone()]).await?;
    if series_runtime_supported {
        conn.execute("UPDATE snapshot_imports SET series_runtime_version=1 WHERE application=?1 AND fingerprint=?2",params![app,report.fingerprint.clone()]).await?;
    }
    Ok(())
}
async fn write_seasons(
    conn: &Connection,
    seasons: &[(i64, i64, i64)],
    ids: &BTreeMap<(&str, i64), i64>,
    report: &mut Report,
) -> Result<()> {
    for &(series, number, monitored) in seasons {
        let Some(&series_id) = ids.get(&("series", series)) else {
            report.conflicts += 1;
            continue;
        };
        let existing = conn
            .query(
                "SELECT monitored FROM seasons WHERE series_id=?1 AND number=?2",
                params![series_id, number],
            )
            .await?
            .next()
            .await?;
        match existing {
            Some(row) if row.get::<i64>(0)? == monitored => report.duplicates += 1,
            Some(_) => report.conflicts += 1,
            None => {
                conn.execute(
                    "INSERT INTO seasons(series_id,number,monitored) VALUES (?1,?2,?3)",
                    params![series_id, number, monitored],
                )
                .await?;
                report.mapped += 1;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
// Construct prior core+archive state only; fixtures independently choose omitted ancillary tables.
pub(crate) async fn write_core_snapshot_fixture(
    conn: &Connection,
    app: Application,
    bytes: Vec<u8>,
) -> Result<()> {
    let fingerprint = hex(ring::digest::digest(&ring::digest::SHA256, &bytes).as_ref());
    let source = read_upload(bytes, app).await?;
    let plan = match app {
        Application::Sonarr => readers::sonarr(&source)?,
        Application::Radarr => readers::radarr(&source)?,
    };
    let mut report = Report {
        application: app,
        fingerprint,
        schema_version: source.version,
        dry_run: false,
        applied: false,
        mapped: 0,
        duplicates: 0,
        metadata_backfilled: 0,
        conflicts: 0,
        missing_file_records: plan.missing,
        unsupported: plan.unsupported,
        provider_conflicts: Vec::new(),
        policy: "test predecessor",
    };
    let series_runtime_supported = conn
        .query(
            "SELECT 1 FROM pragma_table_info('series') WHERE name='runtime'",
            (),
        )
        .await?
        .next()
        .await?
        .is_some();
    write(
        conn,
        &source,
        &plan.entities,
        &plan.seasons,
        &mut report,
        series_runtime_supported,
    )
    .await?;
    assert_eq!(report.conflicts, 0);
    Ok(())
}

#[cfg(test)]
pub(crate) static IMPORT_TEST_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
