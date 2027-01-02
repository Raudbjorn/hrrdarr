//! Backups and restore (job.002 Backup; scn.008 backup/restore) for the local libSQL database.
//!
//! A backup is a consistent online snapshot (`VACUUM INTO` a private staging file, converted to a
//! self-contained rollback-journal file and integrity/foreign-key/migration-history checked), plus
//! a manifest, packed into a stored ZIP and published atomically into
//! `<folder>/{manual,scheduled,update}/`. Archives are addressed by an opaque id derived from their
//! type and name, never by a client-supplied path. Encrypted credentials stay sealed in the copy;
//! the credential key comes from the environment and is never written. Media is never included.
//!
//! A restore validates an archive completely, stages its database beside the live database and
//! leaves a pending marker; the next startup consumes the marker before opening the database and
//! retains the replaced database as a recoverable original. See `docs/backup.md`.
mod aliases;
pub(crate) mod archive;
mod engine;
pub mod recovery_kit;
mod restore;
pub mod upgrade;

use crate::{api::ApiPage, db::Database};
use axum::{
    Json, Router,
    body::Body,
    extract::{DefaultBodyLimit, Path, Query, State, rejection::JsonRejection},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde::{Deserialize, Deserializer, Serialize};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::sync::Semaphore;

pub use engine::{BackupFailure, BackupLimits, Published, create_backup, publish_update};
pub use recovery_kit::{
    RecoveryKeyMaterial, RecoveryKit, RecoveryKitConfig, RecoveryKitExportRequest,
    RecoveryKitExportResponse, RecoveryKitVerifyRequest, RecoveryKitVerifyResponse,
    open_recovery_kit, seal_recovery_kit,
};
pub(crate) use restore::lock_for_reset;
pub use restore::{RestoreOutcome, apply_pending_restore};

pub const MANIFEST_FORMAT: u32 = 1;
pub(crate) const MANIFEST_NAME: &str = "manifest.json";
pub(crate) const DATABASE_NAME: &str = "database.db";
pub(crate) const ENTRY_NAMES: [&str; 2] = [MANIFEST_NAME, DATABASE_NAME];
pub(crate) const APPLICATION: &str = "hrrdarr";
pub(crate) const BACKEND: &str = "local-libsql";
pub const KEY_SOURCE: &str = "environment variable HRRDARR_PROVIDER_KEY (never stored in backups)";
pub const MIN_INTERVAL_DAYS: i64 = 1;
pub const MAX_INTERVAL_DAYS: i64 = 7;
pub const MIN_RETENTION_DAYS: i64 = 1;
pub const MAX_RETENTION_DAYS: i64 = 90;
const MAX_REVISION: i64 = 9_007_199_254_740_991;
const MAX_PATH_BYTES: usize = 4096;
const REQUEST_SECONDS: u64 = 10;
static INVENTORY_WORK: Semaphore = Semaphore::const_new(1);
/// Process-wide bound on Argon2id recovery-kit derivations across both export and verify
/// endpoints. The permit moves into `spawn_blocking` and stays held until Argon2 finishes,
/// even if the HTTP caller disconnects or times out.
static RECOVERY_KDF_WORK: Semaphore = Semaphore::const_new(1);
/// Resolved-ancestry checks in flight, process-wide. A resolution blocked on a stalled mount keeps
/// its permit until the syscall returns, so later saves and backups wait (until their deadline)
/// instead of each stranding another blocking thread.
static ALIAS_WORK: Semaphore = Semaphore::const_new(1);
/// Serializes tests that hold [`ALIAS_WORK`] on purpose, so their timing assertions never meet.
#[cfg(test)]
pub(crate) static ALIAS_STALL_TESTS: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, ts_rs::TS)]
#[serde(rename_all = "snake_case")]
pub enum BackupType {
    Scheduled,
    Manual,
    // Published from the pre-migration snapshot when an upgrade applies migrations.
    Update,
}
impl BackupType {
    pub const ALL: [BackupType; 3] = [Self::Scheduled, Self::Manual, Self::Update];
    pub fn dir(self) -> &'static str {
        match self {
            Self::Scheduled => "scheduled",
            Self::Manual => "manual",
            Self::Update => "update",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
pub struct ManifestMigration {
    pub version: u32,
    pub name: String,
    pub checksum: String,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
pub struct ManifestFile {
    pub name: String,
    pub size: u64,
    pub sha256: String,
}
// What a restore needs besides the archive. Never contains key material.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
pub struct ManifestSecrets {
    // Provider, notification and import-list rows whose credentials are stored as AEAD
    // ciphertext. Counted from the archived snapshot; a failed count fails the backup.
    pub encrypted_credentials: u64,
    pub key_included: bool,
    pub key_source: String,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
pub struct BackupManifest {
    pub format: u32,
    pub application: String,
    pub application_version: String,
    pub backup_type: BackupType,
    pub created_at: i64,
    pub backend: String,
    pub sqlite_version: String,
    pub schema_version: u32,
    pub migrations: Vec<ManifestMigration>,
    pub files: Vec<ManifestFile>,
    pub includes: Vec<String>,
    pub excludes: Vec<String>,
    pub secrets: ManifestSecrets,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, ts_rs::TS)]
pub struct BackupFile {
    // Opaque: derived from type and name. Download, delete and restore resolve it by listing.
    pub id: String,
    pub name: String,
    pub backup_type: BackupType,
    pub size_bytes: u64,
    pub created_at: i64,
}
#[derive(Debug, Serialize, ts_rs::TS)]
pub struct BackupDetail {
    pub backup: BackupFile,
    pub manifest: BackupManifest,
}

#[derive(Debug, Deserialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
#[ts(optional_fields)]
pub struct BackupQuery {
    #[serde(default = "default_limit")]
    #[ts(as = "Option<u16>", optional)]
    pub limit: u16,
    #[serde(default)]
    #[ts(as = "Option<u32>", optional)]
    pub offset: u32,
    #[ts(optional)]
    pub backup_type: Option<BackupType>,
}
fn default_limit() -> u16 {
    50
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
pub struct BackupSettings {
    pub revision: i64,
    // Absent means the default `Backups` folder beside the database file.
    pub folder: Option<String>,
    // Absolute folder backups are written to; absent for remote storage.
    pub effective_folder: Option<String>,
    pub interval_days: i64,
    // Scheduled and update backups older than this are pruned after a successful backup of the
    // same type. Manual backups are only ever deleted explicitly.
    pub retention_days: i64,
    pub next_backup_at: Option<i64>,
}
fn required<'de, D: Deserializer<'de>>(d: D) -> std::result::Result<Option<String>, D::Error> {
    Option::<String>::deserialize(d)
}
#[derive(Debug, Clone, Serialize, Deserialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
pub struct BackupSettingsUpdate {
    pub revision: i64,
    // Required; null or blank selects the default folder.
    #[serde(deserialize_with = "required")]
    pub folder: Option<String>,
    pub interval_days: i64,
    pub retention_days: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
#[serde(rename_all = "snake_case")]
pub enum RestoreSource {
    Backup,
    Upload,
}
// A validated restore staged beside the live database; applied by the next startup.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
pub struct PendingRestore {
    pub source: RestoreSource,
    pub backup_id: Option<String>,
    pub backup_name: Option<String>,
    pub backup_type: BackupType,
    pub backup_created_at: i64,
    pub schema_version: u32,
    pub application_version: String,
    pub staged_at: i64,
    pub database_sha256: String,
    pub database_bytes: u64,
    // Always true: live state is only replaced at the next startup.
    pub restart_required: bool,
}
#[derive(Debug, Serialize, ts_rs::TS)]
pub struct RestoreStatus {
    pub pending: Option<PendingRestore>,
}

/// HTTP error: status, stable code and a message that never echoes paths or secrets.
#[derive(Debug)]
pub struct Error(
    pub(crate) StatusCode,
    pub(crate) &'static str,
    pub(crate) &'static str,
);
impl Error {
    pub fn code(&self) -> &'static str {
        self.1
    }
    pub fn status(&self) -> StatusCode {
        self.0
    }
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.1)
    }
}
impl std::error::Error for Error {}
impl IntoResponse for Error {
    fn into_response(self) -> Response {
        (
            self.0,
            Json(crate::api::ApiErrorEnvelope::new(self.1, self.2)),
        )
            .into_response()
    }
}
impl From<libsql::Error> for Error {
    fn from(error: libsql::Error) -> Self {
        eprintln!(
            "event=backup_storage_error kind={:?}",
            std::mem::discriminant(&error)
        );
        storage()
    }
}
pub type Result<T> = std::result::Result<T, Error>;
fn storage() -> Error {
    Error(
        StatusCode::SERVICE_UNAVAILABLE,
        "backup_storage_error",
        "Backup storage is unavailable; nothing was changed",
    )
}
fn invalid(message: &'static str) -> Error {
    Error(StatusCode::BAD_REQUEST, "invalid_backup_request", message)
}
fn local_only() -> Error {
    Error(
        StatusCode::SERVICE_UNAVAILABLE,
        "backup_local_only",
        "Backups and restores require a locally owned database",
    )
}
fn not_found() -> Error {
    Error(
        StatusCode::NOT_FOUND,
        "backup_not_found",
        "No backup with this id exists in the backup folder",
    )
}
fn timeout() -> Error {
    Error(
        StatusCode::SERVICE_UNAVAILABLE,
        "backup_timeout",
        "The backup request timed out",
    )
}
fn io_error() -> Error {
    Error(
        StatusCode::SERVICE_UNAVAILABLE,
        "backup_folder_unavailable",
        "The backup folder could not be read or written",
    )
}

/// Stored policy row.
#[derive(Debug, Clone)]
pub(crate) struct Stored {
    pub revision: i64,
    pub folder: Option<String>,
    pub interval_days: i64,
    pub retention_days: i64,
    pub next_backup_at: Option<i64>,
}
pub(crate) async fn read_settings(c: &libsql::Connection) -> Result<Stored> {
    let row = c
        .query(
            "SELECT revision,folder,interval_days,retention_days,next_backup_at FROM backup_settings WHERE id=1",
            (),
        )
        .await?
        .next()
        .await?
        .ok_or(storage())?;
    let stored = Stored {
        revision: row.get(0)?,
        folder: row.get(1)?,
        interval_days: row.get(2)?,
        retention_days: row.get(3)?,
        next_backup_at: row.get(4)?,
    };
    if normalize(stored.folder.as_deref()).ok().flatten() != stored.folder {
        return Err(Error(
            StatusCode::SERVICE_UNAVAILABLE,
            "backup_settings_invalid",
            "Stored backup settings are invalid",
        ));
    }
    Ok(stored)
}

/// Absolute POSIX folder without traversal, controls or backslashes; repeated and trailing
/// separators collapse. Blank means the default folder.
pub(crate) fn normalize(raw: Option<&str>) -> Result<Option<String>> {
    let Some(raw) = raw else { return Ok(None) };
    if raw.trim().is_empty() {
        return Ok(None);
    }
    if raw.len() > MAX_PATH_BYTES
        || !raw.starts_with('/')
        || raw.contains('\\')
        || raw.chars().any(char::is_control)
        || raw.split('/').any(|s| matches!(s, "." | ".."))
    {
        return Err(invalid(
            "Backup folder must be an absolute POSIX folder path without traversal or control characters",
        ));
    }
    let value = format!(
        "/{}",
        raw.split('/')
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("/")
    );
    if value == "/" {
        return Err(invalid("The filesystem root cannot be the backup folder"));
    }
    Ok(Some(value))
}

/// The folder backups are written to: the configured absolute folder, or `Backups` beside the
/// database file.
pub(crate) fn resolve_folder(
    db_path: &std::path::Path,
    configured: Option<&str>,
) -> std::io::Result<std::path::PathBuf> {
    match configured {
        Some(folder) => Ok(std::path::PathBuf::from(folder)),
        None => {
            let parent = db_path
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or(std::path::Path::new("."));
            Ok(std::path::absolute(parent)?.join("Backups"))
        }
    }
}

/// Component-boundary overlap with any library declaration or recycle bin in either domain.
/// Lexical only; [`aliases_media`] adds symlink-resolved ancestry. Bind mounts are not detected.
pub(crate) async fn overlaps_media(c: &libsql::Connection, folder: &str) -> Result<bool> {
    Ok(c.query(
        "SELECT EXISTS(SELECT 1 FROM (SELECT path p FROM root_folders UNION ALL SELECT path FROM series UNION ALL SELECT path FROM movies UNION ALL SELECT path FROM recycle_bin_settings WHERE path IS NOT NULL) WHERE rtrim(p,'/')=?1 OR substr(rtrim(p,'/'),1,length(?1)+1)=?1||'/' OR substr(?1,1,length(rtrim(p,'/'))+1)=rtrim(p,'/')||'/')",
        [folder],
    )
    .await?
    .next()
    .await?
    .ok_or(storage())?
    .get::<i64>(0)?
        == 1)
}

/// Every library declaration and recycle bin in either domain, as stored.
async fn protected_paths(c: &libsql::Connection) -> Result<Vec<String>> {
    let mut rows = c
        .query(
            "SELECT path FROM root_folders UNION SELECT path FROM series UNION SELECT path FROM movies UNION SELECT path FROM recycle_bin_settings WHERE path IS NOT NULL",
            (),
        )
        .await?;
    let mut paths = Vec::new();
    while let Some(row) = rows.next().await? {
        paths.push(row.get::<String>(0)?);
    }
    Ok(paths)
}
/// Why a folder failed the resolved-ancestry check.
pub(crate) enum AliasRefusal {
    Overlap,
    /// The folder itself could not be resolved (so it could not be created or written either).
    Unresolvable,
    TimedOut,
    /// Another resolution still held the single permit when `deadline` passed.
    Busy,
    Storage,
}
/// Resolved-ancestry overlap: the folder and every protected path are compared lexically and
/// after following symlinks, including through a nonexistent suffix. `check` records the paths
/// compared so a later [`AliasPass::Recheck`] needs no database read.
pub(crate) async fn aliases_media(
    c: &libsql::Connection,
    check: aliases::FolderAliases,
    deadline: Instant,
) -> std::result::Result<aliases::FolderAliases, AliasRefusal> {
    let protected = protected_paths(c)
        .await
        .map_err(|_| AliasRefusal::Storage)?;
    resolve_aliases(check, AliasPass::Compare(protected), deadline).await
}
/// Like [`aliases_media`], but resolves only protected rows no earlier check of `check` compared:
/// the settings save's check under the write lock, which must not wait on the whole library.
async fn aliases_media_unseen(
    c: &libsql::Connection,
    check: aliases::FolderAliases,
    deadline: Instant,
) -> std::result::Result<aliases::FolderAliases, AliasRefusal> {
    let protected = check.unseen(
        protected_paths(c)
            .await
            .map_err(|_| AliasRefusal::Storage)?,
    );
    if protected.is_empty() {
        return Ok(check);
    }
    resolve_aliases(check, AliasPass::Compare(protected), deadline).await
}
/// The filesystem work one gated alias check performs.
pub(crate) enum AliasPass {
    /// Resolve the folder and these protected paths afresh.
    Compare(Vec<String>),
    /// Resolve the folder and every protected path already compared afresh (no database read).
    Recheck,
}
/// Runs one alias check off the executor under [`ALIAS_WORK`]. The permit is awaited until
/// `deadline` (then `Busy`) and moved into the blocking closure, so neither a caller that stops
/// waiting nor one that disconnects frees it while a resolution is still running. The caller's
/// own wait for the result also ends at `deadline` (`TimedOut`); the closure then finishes, or
/// stays stalled, on its own, holding the permit, and its result is discarded.
pub(crate) async fn resolve_aliases(
    check: aliases::FolderAliases,
    pass: AliasPass,
    deadline: Instant,
) -> std::result::Result<aliases::FolderAliases, AliasRefusal> {
    let deadline_at = tokio::time::Instant::from_std(deadline);
    let permit = tokio::time::timeout_at(deadline_at, ALIAS_WORK.acquire())
        .await
        .map_err(|_| AliasRefusal::Busy)?
        .map_err(|_| AliasRefusal::Storage)?;
    let work = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        let mut check = check;
        #[cfg(test)]
        aliases::hooks::run(
            check.folder(),
            match pass {
                AliasPass::Compare(_) => "resolve",
                AliasPass::Recheck => "recheck",
            },
        );
        // shortcut: a stalled lstat/readlink cannot be cancelled; it keeps this thread and the
        // permit until it returns.
        let outcome = match pass {
            AliasPass::Compare(protected) => check.overlaps(&protected, deadline),
            AliasPass::Recheck => check.recheck(deadline),
        };
        (check, outcome)
    });
    let (check, outcome) = tokio::time::timeout_at(deadline_at, work)
        .await
        .map_err(|_| AliasRefusal::TimedOut)?
        .map_err(|_| AliasRefusal::Storage)?;
    match outcome {
        Ok(false) => Ok(check),
        Ok(true) => Err(AliasRefusal::Overlap),
        Err(error) if error.kind() == std::io::ErrorKind::TimedOut => Err(AliasRefusal::TimedOut),
        Err(_) => Err(AliasRefusal::Unresolvable),
    }
}
fn overlap_error() -> Error {
    Error(
        StatusCode::CONFLICT,
        "backup_folder_overlaps_library",
        "The backup folder cannot be, contain, or be inside a root folder, library path or recycle bin",
    )
}
fn unwritable() -> Error {
    Error(
        StatusCode::UNPROCESSABLE_ENTITY,
        "backup_folder_unwritable",
        "The backup folder could not be created or written",
    )
}
fn alias_error(refusal: AliasRefusal) -> Error {
    match refusal {
        AliasRefusal::Overlap => overlap_error(),
        AliasRefusal::Unresolvable => unwritable(),
        AliasRefusal::TimedOut => timeout(),
        AliasRefusal::Busy => Error(
            StatusCode::SERVICE_UNAVAILABLE,
            "backup_folder_check_busy",
            "Another backup folder check is still running; try again shortly",
        ),
        AliasRefusal::Storage => storage(),
    }
}

fn settings_view(db: &Database, stored: Stored) -> BackupSettings {
    let effective_folder = db.local_path().and_then(|path| {
        resolve_folder(path, stored.folder.as_deref())
            .ok()
            .and_then(|p| p.to_str().map(str::to_owned))
    });
    BackupSettings {
        revision: stored.revision,
        folder: stored.folder,
        effective_folder,
        interval_days: stored.interval_days,
        retention_days: stored.retention_days,
        next_backup_at: stored.next_backup_at,
    }
}

/// Limits applied by the HTTP API (archive reads/uploads and restore validation).
#[derive(Clone, Copy, Debug)]
#[doc(hidden)]
pub struct ApiLimits {
    pub max_upload_bytes: u64,
    pub restore_budget: Duration,
}
impl Default for ApiLimits {
    fn default() -> Self {
        Self {
            max_upload_bytes: archive::MAX_ARCHIVE_BYTES,
            restore_budget: Duration::from_secs(300),
        }
    }
}
#[derive(Clone)]
pub(crate) struct ApiState {
    pub(crate) db: Arc<Database>,
    pub(crate) limits: ApiLimits,
    pub(crate) recovery_key: Option<Arc<RecoveryKeyMaterial>>,
}

pub fn router(db: Arc<Database>) -> Router {
    router_with_limits_and_recovery_key(db, ApiLimits::default(), None)
}

pub fn router_with_recovery_key(
    db: Arc<Database>,
    recovery_key: Option<Arc<RecoveryKeyMaterial>>,
) -> Router {
    router_with_limits_and_recovery_key(db, ApiLimits::default(), recovery_key)
}

#[doc(hidden)]
pub fn router_with_limits(db: Arc<Database>, limits: ApiLimits) -> Router {
    router_with_limits_and_recovery_key(db, limits, None)
}

#[doc(hidden)]
pub fn router_with_limits_and_recovery_key(
    db: Arc<Database>,
    limits: ApiLimits,
    recovery_key: Option<Arc<RecoveryKeyMaterial>>,
) -> Router {
    let state = ApiState {
        db,
        limits,
        recovery_key,
    };
    let small = Router::new()
        .route("/api/v1/system/backups", get(list))
        .route(
            "/api/v1/system/backups/recovery-kit/export",
            post(export_recovery_kit),
        )
        .route(
            "/api/v1/system/backups/recovery-kit/verify",
            post(verify_recovery_kit),
        )
        .route(
            "/api/v1/system/backups/{id}",
            get(detail).delete(delete_one),
        )
        .route("/api/v1/system/backups/{id}/download", get(download))
        .route("/api/v1/system/backups/{id}/restore", post(restore_backup))
        .route("/api/v1/system/restore", get(pending).delete(cancel))
        .route(
            "/api/v1/system/backup-settings",
            get(fetch_settings).put(update_settings),
        )
        // A legal 4096-byte path can expand sixfold when JSON escaped; recovery kit JSON fits cleanly.
        .layer(DefaultBodyLimit::max(64 * 1024))
        .with_state(state.clone());
    // Uploads are streamed to private staging with their own bound, never buffered whole.
    let upload = Router::new()
        .route("/api/v1/system/restore/upload", post(restore_upload))
        .layer(DefaultBodyLimit::disable())
        .with_state(state);
    small.merge(upload)
}

fn db_path(db: &Database) -> Result<std::path::PathBuf> {
    db.local_path()
        .map(|p| p.to_path_buf())
        .ok_or_else(local_only)
}

fn valid_id(id: &str) -> Result<()> {
    if id.len() == 32
        && id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        Ok(())
    } else {
        Err(invalid(
            "Backup id must be 32 lowercase hexadecimal characters",
        ))
    }
}

async fn bounded<T>(future: impl std::future::Future<Output = Result<T>>) -> Result<T> {
    tokio::time::timeout(Duration::from_secs(REQUEST_SECONDS), future)
        .await
        .map_err(|_| timeout())?
}

/// The permit lives in the closure, including after its HTTP waiter times out or disconnects.
async fn inventory<T: Send + 'static>(
    work: impl FnOnce(Instant) -> std::io::Result<T> + Send + 'static,
) -> Result<T> {
    let permit = INVENTORY_WORK.acquire().await.map_err(|_| io_error())?;
    let deadline = Instant::now() + Duration::from_secs(REQUEST_SECONDS);
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        // shortcut: a blocked filesystem syscall cannot be cancelled; process isolation is needed to terminate it.
        work(deadline)
    })
    .await
    .map_err(|_| io_error())?
    .map_err(|error| match error.kind() {
        std::io::ErrorKind::TimedOut => timeout(),
        std::io::ErrorKind::FileTooLarge => Error(
            StatusCode::SERVICE_UNAVAILABLE,
            "backup_inventory_too_large",
            "The backup inventory exceeds the listing limit; known backup ids remain addressable",
        ),
        _ => io_error(),
    })
}

/// Resolves the configured folder and lists it (blocking I/O off the executor).
async fn folder(db: &Database) -> Result<std::path::PathBuf> {
    let path = db_path(db)?;
    let stored = read_settings(&*db.connect().await?).await?;
    resolve_folder(&path, stored.folder.as_deref()).map_err(|_| io_error())
}

/// Unpaged compatibility inventory. Retain the native deadline, worker
/// permits, configured location and archive eligibility checks.
pub(crate) async fn list_all(db: &Database, limit: usize) -> Result<Vec<BackupFile>> {
    bounded(async {
        let folder = folder(db).await?;
        inventory(move |deadline| engine::list_with_limit(&folder, None, deadline, limit)).await
    })
    .await
}

async fn list(
    State(state): State<ApiState>,
    q: std::result::Result<Query<BackupQuery>, axum::extract::rejection::QueryRejection>,
) -> Result<Json<ApiPage<BackupFile>>> {
    let q = q
        .map_err(|_| invalid("Query accepts limit (1-100), offset and backup_type only"))?
        .0;
    if !(1..=100).contains(&q.limit) || q.offset > engine::MAX_LISTED as u32 {
        return Err(invalid(
            "Query accepts limit (1-100), offset and backup_type only",
        ));
    }
    bounded(async {
        let folder = folder(&state.db).await?;
        let filter = q.backup_type;
        let all = inventory(move |deadline| engine::list(&folder, filter, deadline)).await?;
        let total = all.len() as i64;
        let items = all
            .into_iter()
            .skip(q.offset as usize)
            .take(usize::from(q.limit))
            .collect();
        Ok(Json(ApiPage {
            items,
            total,
            limit: q.limit,
            offset: q.offset,
        }))
    })
    .await
}

async fn find(db: &Database, id: String) -> Result<(BackupFile, std::path::PathBuf)> {
    valid_id(&id)?;
    let folder = folder(db).await?;
    inventory(move |deadline| engine::find(&folder, &id, deadline))
        .await?
        .ok_or_else(not_found)
}

async fn detail(
    State(state): State<ApiState>,
    Path(id): Path<String>,
) -> Result<Json<BackupDetail>> {
    bounded(async {
        let (backup, path) = find(&state.db, id).await?;
        let manifest = tokio::task::spawn_blocking(move || restore::read_manifest(&path))
            .await
            .map_err(|_| io_error())??;
        Ok(Json(BackupDetail { backup, manifest }))
    })
    .await
}

pub(crate) async fn delete_one(
    State(state): State<ApiState>,
    Path(id): Path<String>,
) -> Result<StatusCode> {
    bounded(async {
        let (backup, path) = find(&state.db, id).await?;
        tokio::task::spawn_blocking(move || engine::remove(&path))
            .await
            .map_err(|_| io_error())?
            .map_err(|_| io_error())?;
        println!(
            "event=backup_deleted backup_id={} backup_type={}",
            backup.id,
            backup.backup_type.dir()
        );
        Ok(StatusCode::NO_CONTENT)
    })
    .await
}

pub(crate) async fn download(
    State(state): State<ApiState>,
    Path(id): Path<String>,
) -> Result<Response> {
    let (backup, path) = bounded(find(&state.db, id)).await?;
    let response = tower_http::services::ServeFile::new(&path)
        .try_call(axum::http::Request::new(Body::empty()))
        .await
        .map_err(|_| io_error())?;
    if response.status() != StatusCode::OK {
        return Err(not_found());
    }
    let (mut parts, body) = response.into_parts();
    let headers: &mut HeaderMap = &mut parts.headers;
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/zip"),
    );
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    // Names are generated ([A-Za-z0-9._-]) and validated when listed, so they need no escaping.
    let disposition = HeaderValue::from_str(&format!("attachment; filename=\"{}\"", backup.name))
        .map_err(|_| io_error())?;
    headers.insert(header::CONTENT_DISPOSITION, disposition);
    Ok(Response::from_parts(parts, Body::new(body)))
}

pub(crate) async fn restore_backup(
    State(state): State<ApiState>,
    Path(id): Path<String>,
) -> Result<(StatusCode, Json<PendingRestore>)> {
    let (backup, path) = bounded(find(&state.db, id)).await?;
    let staged = restore::stage(
        &state.db,
        restore::Source::Backup { backup, path },
        state.limits,
    )
    .await?;
    Ok((StatusCode::ACCEPTED, Json(staged)))
}

pub(crate) async fn restore_form(
    State(state): State<ApiState>,
    form: axum::extract::Multipart,
) -> Result<PendingRestore> {
    restore::stage(&state.db, restore::Source::Form { form }, state.limits).await
}

pub(crate) async fn restore_upload(
    State(state): State<ApiState>,
    headers: HeaderMap,
    body: Body,
) -> Result<(StatusCode, Json<PendingRestore>)> {
    let declared = headers
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<u64>().ok());
    if declared.is_some_and(|n| n > state.limits.max_upload_bytes) {
        return Err(restore::too_large());
    }
    let content_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let essence = content_type.split(';').next().unwrap_or("").trim();
    if !matches!(
        essence,
        "application/zip" | "application/x-zip-compressed" | "application/octet-stream"
    ) {
        return Err(Error(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "backup_upload_unsupported",
            "Upload the backup archive as the raw request body (application/zip)",
        ));
    }
    let staged = restore::stage(&state.db, restore::Source::Upload { body }, state.limits).await?;
    Ok((StatusCode::ACCEPTED, Json(staged)))
}

fn acquire_recovery_kdf_permit() -> Result<tokio::sync::SemaphorePermit<'static>> {
    RECOVERY_KDF_WORK.try_acquire().map_err(|_| {
        Error(
            StatusCode::TOO_MANY_REQUESTS,
            "recovery_kit_busy",
            "Another recovery kit key derivation is in progress; retry shortly",
        )
    })
}

fn require_recovery_operator(
    operator: Option<axum::Extension<crate::import_lists::cleanup::AuthenticatedOperator>>,
) -> Result<()> {
    if operator.is_none() {
        return Err(Error(
            StatusCode::FORBIDDEN,
            "operator_authentication_required",
            "Recovery kit HTTP endpoints require an authenticated administrator session; use the offline CLI in API-only mode",
        ));
    }
    Ok(())
}

async fn export_recovery_kit(
    State(state): State<ApiState>,
    operator: Option<axum::Extension<crate::import_lists::cleanup::AuthenticatedOperator>>,
    body: std::result::Result<Json<RecoveryKitExportRequest>, JsonRejection>,
) -> Result<Response> {
    require_recovery_operator(operator)?;
    let Json(mut input) =
        body.map_err(|_| invalid("Body must contain a valid passphrase for the recovery kit"))?;
    let Some(key) = state.recovery_key.clone() else {
        return Err(Error(
            StatusCode::CONFLICT,
            "provider_key_not_configured",
            "HRRDARR_PROVIDER_KEY is not configured on this instance",
        ));
    };
    if recovery_kit::validate_passphrase(&input.passphrase).is_err() {
        return Err(Error(
            StatusCode::BAD_REQUEST,
            "invalid_recovery_kit_request",
            "Passphrase must be 12 to 1024 non-NUL bytes and not blank",
        ));
    }
    let permit = acquire_recovery_kdf_permit()?;
    let c = state.db.connect().await?;
    let stored = read_settings(&c).await?;
    let encrypted_credentials = engine::count_encrypted_credentials(&c).await?;
    let database_name = state
        .db
        .local_path()
        .and_then(|p| p.file_name())
        .and_then(|n| n.to_str())
        .map(str::to_owned);
    let config = RecoveryKitConfig {
        database_name,
        backup_folder: stored.folder,
        encrypted_credentials: Some(encrypted_credentials),
    };
    let passphrase = std::mem::take(&mut input.passphrase);
    let kit = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        let mut passphrase = passphrase;
        let result = recovery_kit::seal_recovery_kit(&key, &passphrase, config);
        // Zeroize passphrase bytes after Argon2 derivation.
        for b in unsafe { passphrase.as_bytes_mut() } {
            unsafe { std::ptr::write_volatile(b, 0) };
        }
        std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::SeqCst);
        result
    })
    .await
    .map_err(|_| storage())?
    .map_err(|_| {
        Error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "recovery_kit_export_failed",
            "Recovery kit export failed",
        )
    })?;
    println!(
        "event=provider_key_kit_exported fingerprint={}",
        kit.key_fingerprint
    );
    let mut response = Json(RecoveryKitExportResponse {
        kit,
        encrypted_credentials,
    })
    .into_response();
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(response)
}

async fn verify_recovery_kit(
    State(state): State<ApiState>,
    operator: Option<axum::Extension<crate::import_lists::cleanup::AuthenticatedOperator>>,
    body: std::result::Result<Json<RecoveryKitVerifyRequest>, JsonRejection>,
) -> Result<Response> {
    require_recovery_operator(operator)?;
    let Json(mut input) =
        body.map_err(|_| invalid("Body must contain a recovery kit and passphrase"))?;
    if recovery_kit::validate_passphrase(&input.passphrase).is_err() {
        return Err(Error(
            StatusCode::BAD_REQUEST,
            "invalid_recovery_kit_request",
            "Passphrase must be 12 to 1024 non-NUL bytes and not blank",
        ));
    }
    let permit = acquire_recovery_kdf_permit()?;
    let kit = input.kit;
    let passphrase = std::mem::take(&mut input.passphrase);
    let recovered = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        let mut passphrase = passphrase;
        let result = recovery_kit::open_recovery_kit(&kit, &passphrase);
        for b in unsafe { passphrase.as_bytes_mut() } {
            unsafe { std::ptr::write_volatile(b, 0) };
        }
        std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::SeqCst);
        result
    })
    .await
    .map_err(|_| storage())?
    .map_err(|_| {
        Error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "recovery_kit_invalid",
            "Recovery kit could not be decrypted or verified",
        )
    })?;
    let matches_active_key = state
        .recovery_key
        .as_deref()
        .is_some_and(|k| k.fingerprint() == recovered.key_fingerprint);
    let cred_key = recovered.key.to_credential_key().map_err(|_| {
        Error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "recovery_kit_invalid",
            "Recovery kit contains invalid key material",
        )
    })?;
    let c = state.db.connect().await?;
    let credentials_verified = recovery_kit::verify_connection_credentials(&c, &cred_key)
        .await
        .map_err(|_| {
            Error(
                StatusCode::UNPROCESSABLE_ENTITY,
                "recovery_kit_key_mismatch",
                "Recovery kit key cannot unlock stored credentials in this database",
            )
        })?;
    let mut response = Json(RecoveryKitVerifyResponse {
        valid: true,
        key_fingerprint: recovered.key_fingerprint,
        matches_active_key,
        credentials_verified,
        config: recovered.config,
    })
    .into_response();
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(response)
}

async fn pending(State(state): State<ApiState>) -> Result<Json<RestoreStatus>> {
    bounded(async {
        let path = db_path(&state.db)?;
        let pending = tokio::task::spawn_blocking(move || restore::read_pending(&path))
            .await
            .map_err(|_| io_error())??;
        Ok(Json(RestoreStatus { pending }))
    })
    .await
}

async fn cancel(State(state): State<ApiState>) -> Result<StatusCode> {
    bounded(async {
        let path = db_path(&state.db)?;
        let _guard = restore::RESTORE_LOCK.lock().await;
        let removed = tokio::task::spawn_blocking(move || restore::cancel_pending(&path))
            .await
            .map_err(|_| io_error())??;
        if removed {
            println!("event=backup_restore_cancelled");
            Ok(StatusCode::NO_CONTENT)
        } else {
            Err(Error(
                StatusCode::NOT_FOUND,
                "restore_not_pending",
                "No restore is pending",
            ))
        }
    })
    .await
}

async fn fetch_settings(State(state): State<ApiState>) -> Result<Json<BackupSettings>> {
    bounded(async {
        let stored = read_settings(&*state.db.connect().await?).await?;
        Ok(Json(settings_view(&state.db, stored)))
    })
    .await
}

pub(crate) fn validate(input: &BackupSettingsUpdate) -> Result<Option<String>> {
    if !(1..=MAX_REVISION).contains(&input.revision) {
        return Err(invalid("Revision must be a positive integer"));
    }
    if !(MIN_INTERVAL_DAYS..=MAX_INTERVAL_DAYS).contains(&input.interval_days) {
        return Err(invalid(
            "Backup interval must be a whole number of days from 1 to 7",
        ));
    }
    if !(MIN_RETENTION_DAYS..=MAX_RETENTION_DAYS).contains(&input.retention_days) {
        return Err(invalid(
            "Backup retention must be a whole number of days from 1 to 90",
        ));
    }
    normalize(input.folder.as_deref())
}

pub(crate) async fn update_settings(
    State(state): State<ApiState>,
    body: std::result::Result<Json<BackupSettingsUpdate>, JsonRejection>,
) -> Result<Json<BackupSettings>> {
    let Json(input) = body.map_err(|_| {
        invalid("Body must contain revision, folder, interval_days and retention_days only")
    })?;
    update_with_host(state, input, None).await
}

pub(crate) async fn update_with_host(
    state: ApiState,
    input: BackupSettingsUpdate,
    host: Option<(i64, String)>,
) -> Result<Json<BackupSettings>> {
    let folder = validate(&input)?;
    let now = crate::commands::now().map_err(|_| timeout())?;
    let deadline = Instant::now() + Duration::from_secs(REQUEST_SECONDS);
    bounded(async {
        let path = db_path(&state.db)?;
        let c = state.db.connect().await?;
        // The default (`null`) folder is stored as NULL so it keeps following the database, but
        // the folder it selects now is checked like an explicit one (it is not probed here).
        let effective = resolve_folder(&path, folder.as_deref())
            .ok()
            .and_then(|p| p.to_str().map(str::to_owned))
            .ok_or_else(unwritable)?;
        if overlaps_media(&c, &effective).await? {
            return Err(overlap_error());
        }
        // Resolved ancestry is checked before the probe creates or writes anything.
        let check = aliases::FolderAliases::new(std::path::PathBuf::from(&effective));
        let check = aliases_media(&c, check, deadline)
            .await
            .map_err(alias_error)?;
        let check = if let Some(folder) = &folder {
            let probe = std::path::PathBuf::from(folder);
            tokio::task::spawn_blocking(move || engine::probe_writable(&probe))
                .await
                .map_err(|_| io_error())?
                .map_err(|_| unwritable())?;
            // Everything resolved again after the probe, before the write lock: a symlink
            // retargeted since the first check is seen here.
            aliases_media(&c, check, deadline)
                .await
                .map_err(alias_error)?
        } else {
            check
        };
        let tx = c
            .transaction_with_behavior(libsql::TransactionBehavior::Immediate)
            .await?;
        let result = async {
            // Under the write lock, so a concurrent library change cannot slip in: the lexical
            // check reads every row, but only rows added since the last resolution are resolved,
            // so the lock waits on the filesystem only for new library paths.
            if overlaps_media(&tx, &effective).await? {
                return Err(overlap_error());
            }
            aliases_media_unseen(&tx, check, deadline)
                .await
                .map_err(alias_error)?;
            let changed = tx
                .execute(
                    "UPDATE backup_settings SET folder=?1,interval_days=?2,retention_days=?3,revision=revision+1,next_backup_at=CASE WHEN interval_days=?2 AND next_backup_at IS NOT NULL THEN next_backup_at ELSE ?4 END WHERE id=1 AND revision=?5 AND revision<?6",
                    libsql::params![
                        folder.clone(),
                        input.interval_days,
                        input.retention_days,
                        now + input.interval_days * 86_400,
                        input.revision,
                        MAX_REVISION
                    ],
                )
                .await?;
            if changed != 1 {
                return Err(Error(
                    StatusCode::CONFLICT,
                    "backup_settings_conflict",
                    "Backup settings changed; reload before saving",
                ));
            }
            if let Some((revision,settings))=host {
                if tx.execute("UPDATE host_preferences SET settings=?,revision=revision+1 WHERE id=1 AND revision=? AND revision<9007199254740991",libsql::params![settings,revision]).await?!=1 {
                    return Err(Error(StatusCode::CONFLICT,"host_preferences_changed","Reload before saving host settings"));
                }
            }
            read_settings(&tx).await
        }
        .await;
        match result {
            Ok(stored) => {
                tx.commit().await?;
                Ok(Json(settings_view(&state.db, stored)))
            }
            Err(error) => {
                tx.rollback().await?;
                Err(error)
            }
        }
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folder_normalization_rejects_relative_traversal_and_root() {
        assert_eq!(normalize(None).unwrap(), None);
        assert_eq!(normalize(Some("  ")).unwrap(), None);
        assert_eq!(
            normalize(Some("/srv//backups/")).unwrap().as_deref(),
            Some("/srv/backups")
        );
        for bad in [
            "relative/x",
            "/a/../b",
            "/a/./b",
            "/",
            "//",
            "/a\\b",
            "/a\u{7}b",
        ] {
            assert!(normalize(Some(bad)).is_err(), "{bad}");
        }
    }

    #[test]
    fn ids_are_strict_lowercase_hex() {
        assert!(valid_id(&"a".repeat(32)).is_ok());
        for bad in [
            "",
            "../../etc/passwd",
            &"A".repeat(32),
            &"a".repeat(31),
            &"g".repeat(32),
        ] {
            assert!(valid_id(bad).is_err(), "{bad}");
        }
    }
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn stalled_alias_resolution_strands_one_worker_and_reports_busy() {
        let _serial = ALIAS_STALL_TESTS.lock().await;
        use std::sync::{
            Arc, Mutex,
            atomic::{AtomicUsize, Ordering},
        };
        // A unique folder keys the hook; resolution never creates it.
        let folder =
            std::env::temp_dir().join(format!("hrrdarr-alias-busy-{}", uuid::Uuid::new_v4()));
        let entered = Arc::new(AtomicUsize::new(0));
        let (release, stalled) = std::sync::mpsc::channel::<()>();
        let stalled = Mutex::new(stalled);
        let counter = entered.clone();
        // Stands in for an lstat on a hung mount: only the first resolution stalls.
        aliases::hooks::install(&folder, "resolve", move || {
            if counter.fetch_add(1, Ordering::SeqCst) == 0 {
                let _ = stalled
                    .lock()
                    .unwrap()
                    .recv_timeout(Duration::from_secs(60));
            }
        });
        let wait_for = |what: &'static str, done: Box<dyn Fn() -> bool>| async move {
            let give_up = Instant::now() + Duration::from_secs(10);
            while !done() {
                assert!(Instant::now() < give_up, "{what}");
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        };
        let first = {
            let folder = folder.clone();
            tokio::spawn(async move {
                resolve_aliases(
                    aliases::FolderAliases::new(folder),
                    AliasPass::Compare(Vec::new()),
                    Instant::now() + Duration::from_secs(10),
                )
                .await
                .is_ok()
            })
        };
        let seen = entered.clone();
        wait_for(
            "first resolution reaches the stalled syscall",
            Box::new(move || seen.load(Ordering::SeqCst) == 1),
        )
        .await;
        // Its HTTP waiter gives up; the blocking resolution (and its permit) carries on.
        first.abort();
        assert!(first.await.unwrap_err().is_cancelled());
        for _ in 0..5 {
            let save = resolve_aliases(
                aliases::FolderAliases::new(folder.clone()),
                AliasPass::Compare(Vec::new()),
                Instant::now() + Duration::from_millis(30),
            )
            .await;
            assert!(matches!(save, Err(AliasRefusal::Busy)));
        }
        assert_eq!(
            entered.load(Ordering::SeqCst),
            1,
            "timed-out saves never started another blocking resolution"
        );
        assert_eq!(ALIAS_WORK.available_permits(), 0);
        release.send(()).unwrap();
        wait_for(
            "the stalled resolution returns its permit when it finishes",
            Box::new(|| ALIAS_WORK.available_permits() == 1),
        )
        .await;
        let after = resolve_aliases(
            aliases::FolderAliases::new(folder.clone()),
            AliasPass::Compare(Vec::new()),
            Instant::now() + Duration::from_secs(10),
        )
        .await;
        assert!(after.is_ok(), "checks resume once the stall clears");
        assert_eq!(entered.load(Ordering::SeqCst), 2);
        aliases::hooks::remove(&folder);
        assert_eq!(
            alias_error(AliasRefusal::Busy).1,
            "backup_folder_check_busy"
        );
    }
    #[tokio::test]
    async fn timed_out_inventory_holds_admission_until_blocking_work_finishes() {
        let (entered, started) = tokio::sync::oneshot::channel();
        let (release, blocked) = std::sync::mpsc::channel();
        let request = tokio::spawn(async move {
            tokio::time::timeout(
                Duration::from_millis(20),
                inventory(move |_| {
                    entered.send(()).unwrap();
                    blocked.recv_timeout(Duration::from_secs(2)).unwrap();
                    Ok(())
                }),
            )
            .await
        });
        tokio::time::timeout(Duration::from_secs(1), started)
            .await
            .unwrap()
            .unwrap();
        assert!(request.await.unwrap().is_err(), "the HTTP waiter timed out");
        let called = Arc::new(std::sync::atomic::AtomicBool::new(false));
        for _ in 0..3 {
            let called = called.clone();
            assert!(
                tokio::time::timeout(
                    Duration::from_millis(10),
                    inventory(move |_| {
                        called.store(true, std::sync::atomic::Ordering::SeqCst);
                        Ok(())
                    })
                )
                .await
                .is_err(),
                "stalled work still owns the only slot"
            );
        }
        assert!(!called.load(std::sync::atomic::Ordering::SeqCst));
        release.send(()).unwrap();
        tokio::time::timeout(Duration::from_secs(1), inventory(|_| Ok(())))
            .await
            .unwrap()
            .unwrap();
    }
}
