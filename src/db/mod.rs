//! Local, single-worker schema ownership. Remote schema changes require a verified backup strategy.
use libsql::{Connection, TransactionBehavior, params};
use std::{
    fs::File,
    path::{Path, PathBuf},
    time::Duration,
};

#[derive(Debug, serde::Serialize, serde::Deserialize, PartialEq, Eq, ts_rs::TS)]
#[serde(tag = "media_type", content = "id", rename_all = "snake_case")]
#[ts(rename = "MediaTarget")]
pub enum MediaTarget {
    Episode(i64),
    Movie(i64),
}

pub type Error = Box<dyn std::error::Error + Send + Sync>;

pub mod collection_policy_recovery;
mod convert;
pub mod custom_formats;
pub mod draft_conversion;
mod remote;
pub use convert::{ConversionReport, convert_premerge_pr32, premerge_ledger};
pub use remote::{RemoteConnector, RemoteStream};

const MIGRATIONS: &[(&str, &str)] = &[
    (
        "prototype",
        include_str!("../../migrations/0001_prototype.sql"),
    ),
    (
        "media_relations",
        include_str!("../../migrations/0002_media_relations.sql"),
    ),
    (
        "snapshot_imports",
        include_str!("../../migrations/0003_snapshot_imports.sql"),
    ),
    (
        "quality_definitions",
        include_str!("../../migrations/0004_quality_definitions.sql"),
    ),
    (
        "episode_metadata",
        include_str!("../../migrations/0005_episode_metadata.sql"),
    ),
    (
        "file_metadata",
        include_str!("../../migrations/0006_file_metadata.sql"),
    ),
    (
        "library_settings",
        include_str!("../../migrations/0007_library_settings.sql"),
    ),
    (
        "manual_import_journal",
        include_str!("../../migrations/0008_manual_import_journal.sql"),
    ),
    (
        "provider_configuration",
        include_str!("../../migrations/0009_provider_configuration.sql"),
    ),
    (
        "provider_test_results",
        include_str!("../../migrations/0010_provider_test_results.sql"),
    ),
    (
        "indexer_scope_options",
        include_str!("../../migrations/0011_indexer_scope_options.sql"),
    ),
    (
        "qbittorrent_options",
        include_str!("../../migrations/0012_qbittorrent_options.sql"),
    ),
    (
        "snapshot_provider_mappings",
        include_str!("../../migrations/0013_snapshot_provider_mappings.sql"),
    ),
    (
        "root_folders",
        include_str!("../../migrations/0014_root_folders.sql"),
    ),
    (
        "remote_path_mappings",
        include_str!("../../migrations/0015_remote_path_mappings.sql"),
    ),
    (
        "download_refresh",
        include_str!("../../migrations/0016_download_refresh.sql"),
    ),
    (
        "import_history_order",
        include_str!("../../migrations/0017_import_history_order.sql"),
    ),
    (
        "snapshot_history",
        include_str!("../../migrations/0018_snapshot_history.sql"),
    ),
    (
        "profile_policy",
        include_str!("../../migrations/0019_profile_policy.sql"),
    ),
    (
        "snapshot_profiles",
        include_str!("../../migrations/0020_snapshot_profiles.sql"),
    ),
    (
        "metadata_refresh_commands",
        include_str!("../../migrations/0021_metadata_refresh_commands.sql"),
    ),
    (
        "snapshot_blocklist",
        include_str!("../../migrations/0022_snapshot_blocklist.sql"),
    ),
    (
        "blocklist_clear_commands",
        include_str!("../../migrations/0023_blocklist_clear_commands.sql"),
    ),
    (
        "release_catalog_policy",
        include_str!("../../migrations/0024_release_catalog_policy.sql"),
    ),
    (
        "rss_grab_journal",
        include_str!("../../migrations/0025_rss_grab_journal.sql"),
    ),
    (
        "download_processing",
        include_str!("../../migrations/0026_download_processing.sql"),
    ),
    (
        "targeted_search",
        include_str!("../../migrations/0027_targeted_search.sql"),
    ),
    (
        "same_path_replacements",
        include_str!("../../migrations/0028_same_path_replacements.sql"),
    ),
    (
        "naming_settings",
        include_str!("../../migrations/0029_naming_settings.sql"),
    ),
    (
        "manual_import_commands",
        include_str!("../../migrations/0030_manual_import_commands.sql"),
    ),
    (
        "quality_reset_commands",
        include_str!("../../migrations/0031_quality_reset_commands.sql"),
    ),
    (
        "rescan_commands",
        include_str!("../../migrations/0032_rescan_commands.sql"),
    ),
    (
        "command_capacity_active_only",
        include_str!("../../migrations/0033_command_capacity_active_only.sql"),
    ),
    (
        "custom_formats",
        include_str!("../../migrations/0034_custom_formats.sql"),
    ),
    (
        "candidate_comparison_facts",
        include_str!("../../migrations/0035_candidate_comparison_facts.sql"),
    ),
    (
        "snapshot_custom_formats",
        include_str!("../../migrations/0036_snapshot_custom_formats.sql"),
    ),
    ("tags", include_str!("../../migrations/0037_tags.sql")),
    (
        "revision_policy",
        include_str!("../../migrations/0038_revision_policy.sql"),
    ),
    (
        "delay_profiles",
        include_str!("../../migrations/0039_delay_profiles.sql"),
    ),
    (
        "release_profiles",
        include_str!("../../migrations/0040_release_profiles.sql"),
    ),
    (
        "completed_download_handling",
        include_str!("../../migrations/0041_completed_download_handling.sql"),
    ),
    (
        "health_checks",
        include_str!("../../migrations/0042_health_checks.sql"),
    ),
    (
        "health_communication",
        include_str!("../../migrations/0043_health_communication.sql"),
    ),
    (
        "health_download_client_roots",
        include_str!("../../migrations/0044_health_download_client_roots.sql"),
    ),
    (
        "autotagging_metadata",
        include_str!("../../migrations/0045_autotagging_metadata.sql"),
    ),
    (
        "removed_metadata_health",
        include_str!("../../migrations/0046_removed_metadata_health.sql"),
    ),
    (
        "movie_credits",
        include_str!("../../migrations/0047_movie_credits.sql"),
    ),
    (
        "indexer_operation_policy",
        include_str!("../../migrations/0048_indexer_operation_policy.sql"),
    ),
    (
        "indexer_client_binding",
        include_str!("../../migrations/0049_indexer_client_binding.sql"),
    ),
    (
        "indexer_backoff",
        include_str!("../../migrations/0050_indexer_backoff.sql"),
    ),
    (
        "download_client_backoff",
        include_str!("../../migrations/0051_download_client_backoff.sql"),
    ),
    (
        "download_client_selection",
        include_str!("../../migrations/0052_download_client_selection.sql"),
    ),
    (
        "path_diagnostics",
        include_str!("../../migrations/0053_path_diagnostics.sql"),
    ),
    (
        "downloaded_scan",
        include_str!("../../migrations/0054_downloaded_scan.sql"),
    ),
    (
        "series_runtime",
        include_str!("../../migrations/0055_series_runtime.sql"),
    ),
    (
        "import_policy",
        include_str!("../../migrations/0056_import_policy.sql"),
    ),
    (
        "scan_media",
        include_str!("../../migrations/0057_scan_media.sql"),
    ),
    (
        "scan_successor",
        include_str!("../../migrations/0058_scan_successor.sql"),
    ),
    (
        "download_client_registry",
        include_str!("../../migrations/0059_download_client_registry.sql"),
    ),
    (
        "recycle_bin",
        include_str!("../../migrations/0060_recycle_bin.sql"),
    ),
    (
        "upgrade_recycle",
        include_str!("../../migrations/0061_upgrade_recycle.sql"),
    ),
    (
        "transmission",
        include_str!("../../migrations/0062_transmission.sql"),
    ),
    (
        "notifications",
        include_str!("../../migrations/0063_notifications.sql"),
    ),
    // NZBGet registry, file 0064.
    ("nzbget", include_str!("../../migrations/0064_nzbget.sql")),
    (
        "rename_commands",
        include_str!("../../migrations/0065_rename_commands.sql"),
    ),
    (
        "autotagging_rules",
        include_str!("../../migrations/0066_autotagging_rules.sql"),
    ),
    (
        "collections",
        include_str!("../../migrations/0067_collections.sql"),
    ),
    // Generic torrent RSS feed indexer: origin/main authored this as 0050 before the registry
    // migrations; it is appended here and written against the registry shape.
    (
        "torrent_rss_indexer",
        include_str!("../../migrations/0068_torrent_rss_indexer.sql"),
    ),
    // Deluge registry plus label-family scope triggers, file 0069.
    ("deluge", include_str!("../../migrations/0069_deluge.sql")),
    // rTorrent registry row, file 0070.
    (
        "rtorrent",
        include_str!("../../migrations/0070_rtorrent.sql"),
    ),
    // uTorrent registry row, file 0071.
    (
        "utorrent",
        include_str!("../../migrations/0071_utorrent.sql"),
    ),
    // Aria2 registry row, file 0072.
    ("aria2", include_str!("../../migrations/0072_aria2.sql")),
    // Flood registry row, file 0073.
    ("flood", include_str!("../../migrations/0073_flood.sql")),
    // Download Station registry row, file 0074.
    (
        "downloadstation",
        include_str!("../../migrations/0074_downloadstation.sql"),
    ),
    // Provider scope shapes for every registered implementation, file 0075.
    (
        "provider_scope_union",
        include_str!("../../migrations/0075_provider_scope_union.sql"),
    ),
    (
        "review_integrity",
        include_str!("../../migrations/0076_review_integrity.sql"),
    ),
    (
        "collection_authority",
        include_str!("../../migrations/0077_collection_authority.sql"),
    ),
    (
        "provider_authority",
        include_str!("../../migrations/0078_provider_authority.sql"),
    ),
    (
        "import_lists",
        include_str!("../../migrations/0080_import_lists.sql"),
    ),
    (
        "import_list_search",
        include_str!("../../migrations/0084_import_list_search.sql"),
    ),
    (
        "wanted_last_search",
        include_str!("../../migrations/0079_wanted_last_search.sql"),
    ),
    (
        "library_root_health",
        include_str!("../../migrations/0080_library_root_health.sql"),
    ),
    ("backups", include_str!("../../migrations/0081_backups.sql")),
    // Append to main's fresh-database history without rewriting its first 83 entries.
    (
        "indexer_breadth",
        include_str!("../../migrations/0090_indexer_breadth.sql"),
    ),
    (
        "wanted_search_receipts",
        include_str!("../../migrations/0091_wanted_search_receipts.sql"),
    ),
    (
        "download_client_capacity",
        include_str!("../../migrations/0092_download_client_capacity.sql"),
    ),
    // Import-list run interruption bound and chunked search-on-add admission, file 0094.
    (
        "import_list_admission",
        include_str!("../../migrations/0094_import_list_admission.sql"),
    ),
    // Collection search-on-add, file 0093; registered after 0094, so it is version 88 (legacy 92).
    (
        "collection_search",
        include_str!("../../migrations/0093_collection_search.sql"),
    ),
    // Trakt device authorization, file 0096; registered after 0093, so it is version 89 (legacy 93).
    (
        "import_list_authorization",
        include_str!("../../migrations/0096_import_list_authorization.sql"),
    ),
    // Recovery fairness and cleanup permit waits, file 0097; registered after 0096, so it is version 90 (legacy 94).
    (
        "recovery_fairness",
        include_str!("../../migrations/0097_recovery_fairness.sql"),
    ),
    (
        "collection_refresh_outages",
        include_str!("../../migrations/0098_collection_refresh_outages.sql"),
    ),
    (
        "release_capacity",
        include_str!("../../migrations/0099_release_capacity.sql"),
    ),
    (
        "cleanup_generations",
        include_str!("../../migrations/0100_cleanup_generations.sql"),
    ),
    (
        "irish_language",
        include_str!("../../migrations/0101_irish_language.sql"),
    ),
    (
        "download_failures",
        include_str!("../../migrations/0102_download_failures.sql"),
    ),
    ("vuze", include_str!("../../migrations/0103_vuze.sql")),
    (
        "library_preferences",
        include_str!("../../migrations/0104_library_preferences.sql"),
    ),
    (
        "usenet_downloadstation",
        include_str!("../../migrations/0105_usenet_downloadstation.sql"),
    ),
    (
        "collection_member_status",
        include_str!("../../migrations/0106_collection_member_status.sql"),
    ),
    ("rqbit", include_str!("../../migrations/0107_rqbit.sql")),
    (
        "nzbvortex",
        include_str!("../../migrations/0108_nzbvortex.sql"),
    ),
    (
        "hadouken",
        include_str!("../../migrations/0109_hadouken.sql"),
    ),
    (
        "wanted_tv_scopes",
        include_str!("../../migrations/0110_wanted_tv_scopes.sql"),
    ),
    (
        "release_push",
        include_str!("../../migrations/0111_release_push.sql"),
    ),
    (
        "blackhole",
        include_str!("../../migrations/0112_blackhole.sql"),
    ),
    (
        "movie_certification",
        include_str!("../../migrations/0113_movie_certification.sql"),
    ),
    ("tribler", include_str!("../../migrations/0114_tribler.sql")),
    (
        "administrator",
        include_str!("../../migrations/0115_administrator.sql"),
    ),
    (
        "tribler_settings",
        include_str!("../../migrations/0116_tribler_settings.sql"),
    ),
    (
        "pneumatic",
        include_str!("../../migrations/0117_pneumatic.sql"),
    ),
    (
        "application_credentials",
        include_str!("../../migrations/0118_application_credentials.sql"),
    ),
    (
        "v3_wire_ids",
        include_str!("../../migrations/0119_v3_wire_ids.sql"),
    ),
    (
        "administrator_reset",
        include_str!("../../migrations/0120_administrator_reset.sql"),
    ),
    (
        "metadata_consumers",
        include_str!("../../migrations/0121_metadata_consumers.sql"),
    ),
    (
        "metadata_consumer_formats",
        include_str!("../../migrations/0122_metadata_consumer_formats.sql"),
    ),
    (
        "custom_filters",
        include_str!("../../migrations/0123_custom_filters.sql"),
    ),
    (
        "v3_alternate_title_ids",
        include_str!("../../migrations/0124_v3_alternate_title_ids.sql"),
    ),
    (
        "membership_removal",
        include_str!("../../migrations/0125_membership_removal.sql"),
    ),
    (
        "list_cleanup",
        include_str!("../../migrations/0126_list_cleanup.sql"),
    ),
    (
        "health_discovery",
        include_str!("../../migrations/0127_health_discovery.sql"),
    ),
    (
        "system_events",
        include_str!("../../migrations/0128_system_events.sql"),
    ),
    (
        "health_outages",
        include_str!("../../migrations/0129_health_outages.sql"),
    ),
    (
        "v3_settings",
        include_str!("../../migrations/0130_v3_settings.sql"),
    ),
    (
        "tv_metadata_source",
        include_str!("../../migrations/0131_tv_metadata_source.sql"),
    ),
    (
        "queue_grab",
        include_str!("../../migrations/0132_queue_grab.sql"),
    ),
    ("freebox", include_str!("../../migrations/0133_freebox.sql")),
    (
        "library_moves",
        include_str!("../../migrations/0134_library_moves.sql"),
    ),
    (
        "v3_import_list",
        include_str!("../../migrations/0135_v3_import_list.sql"),
    ),
    (
        "health_readiness",
        include_str!("../../migrations/0136_health_readiness.sql"),
    ),
    (
        "tv_search_groups",
        include_str!("../../migrations/0137_tv_search_groups.sql"),
    ),
    (
        "library_refresh_schedules",
        include_str!("../../migrations/0138_library_refresh_schedules.sql"),
    ),
    (
        "scene_refresh",
        include_str!("../../migrations/0139_scene_refresh.sql"),
    ),
    (
        "retired_tag_ids",
        include_str!("../../migrations/0140_retired_tag_ids.sql"),
    ),
    (
        "pack_membership",
        include_str!("../../migrations/0141_pack_membership.sql"),
    ),
    (
        "tv_search_group_sources",
        include_str!("../../migrations/0142_tv_search_group_sources.sql"),
    ),
    (
        "rss_claim_candidate_index",
        include_str!("../../migrations/0143_rss_claim_candidate_index.sql"),
    ),
    (
        "indexer_release_options",
        include_str!("../../migrations/0144_indexer_release_options.sql"),
    ),
    (
        "search_handoff_domains",
        include_str!("../../migrations/0145_search_handoff_domains.sql"),
    ),
    (
        "unissued_legacy_grab",
        include_str!("../../migrations/0146_unissued_legacy_grab.sql"),
    ),
];
// Main published Wanted/health/backups before this PR's two import-list migrations.
const MAIN_MIGRATIONS: &[Migration] = &{
    let mut history = [("", ""); MIGRATIONS.len()];
    let mut index = 0;
    while index < MIGRATIONS.len() {
        history[index] = MIGRATIONS[index];
        index += 1;
    }
    history[78] = MIGRATIONS[80];
    history[79] = MIGRATIONS[81];
    history[80] = MIGRATIONS[82];
    history[81] = MIGRATIONS[78];
    history[82] = MIGRATIONS[79];
    // Only the published prefix differs. Later migrations retain canonical order.
    history
};

// PR #32's published main-merged history (8032213) keeps tracker/receipt ordinals 82–83.
const INDEXER_MAIN_MIGRATIONS: &[Migration] = &{
    let mut history = [("", ""); MIGRATIONS.len()];
    let mut index = 0;
    while index < MAIN_MIGRATIONS.len() {
        history[index] = MAIN_MIGRATIONS[index];
        index += 1;
    }
    history[81] = MIGRATIONS[83];
    history[82] = MIGRATIONS[84];
    history[83] = MIGRATIONS[78];
    history[84] = MIGRATIONS[79];
    // Only the published prefix differs. Later migrations retain canonical order.
    history
};
// PR #32 before that merge (3987479) keeps tracker/receipt ordinals 79–80.
const INDEXER_EARLY_MIGRATIONS: &[Migration] = &{
    let mut history = [("", ""); MIGRATIONS.len()];
    let mut index = 0;
    while index < MIGRATIONS.len() {
        history[index] = MIGRATIONS[index];
        index += 1;
    }
    history[78] = MIGRATIONS[83];
    history[79] = MIGRATIONS[84];
    history[80] = MIGRATIONS[80];
    history[81] = MIGRATIONS[81];
    history[82] = MIGRATIONS[82];
    history[83] = MIGRATIONS[78];
    history[84] = MIGRATIONS[79];
    // Only the published prefix differs. Later migrations retain canonical order.
    history
};
const HISTORIES: [&[Migration]; 5] = [
    MIGRATIONS,
    MAIN_MIGRATIONS,
    LEGACY_MIGRATIONS,
    INDEXER_MAIN_MIGRATIONS,
    INDEXER_EARLY_MIGRATIONS,
];

const HISTORY_SQL: &str = "CREATE TABLE schema_migrations (
    version INTEGER PRIMARY KEY, name TEXT NOT NULL, checksum TEXT NOT NULL,
    sql TEXT NOT NULL, applied_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP)";

/// Identity reported by the connected engine, not the system SQLite package.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StorageEngine {
    pub sqlite_version: String,
    pub sqlite_source_id: String,
}

/// Intentionally excludes driver errors: remote errors can contain URLs/credentials.
#[derive(Debug)]
pub struct StorageCompatibilityError {
    pub capability: &'static str,
    pub engine: Option<StorageEngine>,
}

impl std::fmt::Display for StorageCompatibilityError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "storage engine compatibility check failed: {}; schema migration not started",
            self.capability
        )
    }
}

impl std::error::Error for StorageCompatibilityError {}

// Read-only preflight: never create probe tables before the migration backup.
async fn storage_engine(conn: &Connection) -> Result<StorageEngine, StorageCompatibilityError> {
    let mut identity = None;
    let mut capability = "engine identity";
    let result = tokio::time::timeout(Duration::from_secs(5), async {
        let row = conn
            .query("SELECT sqlite_version(), sqlite_source_id()", ())
            .await?
            .next()
            .await?
            .ok_or(libsql::Error::QueryReturnedNoRows)?;
        let version = row.get::<String>(0)?;
        let source = row.get::<String>(1)?;
        if version.len() > 32 {
            return Ok(false);
        }
        // Source identity is diagnostic, not a capability requirement. Modified
        // SQLite amalgamations (including bundled libSQL) can have an alt1 suffix.
        let source = if !source.is_empty()
            && source.len() <= 128
            && source
                .strip_suffix("alt1")
                .unwrap_or(&source)
                .bytes()
                .all(|b| b.is_ascii_hexdigit() || b" -:.".contains(&b))
        {
            source
        } else {
            "unavailable".to_owned()
        };
        let components: Option<Vec<u32>> = version.split('.').map(|s| s.parse().ok()).collect();
        let Some(parts) = components.filter(|v| v.len() == 3) else {
            return Ok(false);
        };
        identity = Some(StorageEngine {
            sqlite_version: version,
            sqlite_source_id: source,
        });
        capability = "SQLite SQL baseline >= 3.38.0";
        // unixepoch() is used by persisted commands (3.38); this also covers
        // RETURNING / DROP COLUMN (3.35) and earlier ALTER TABLE operations.
        if parts.as_slice() < [3, 38, 0].as_slice() {
            return Ok(false);
        }
        capability = "structural JSON and UTC date functions";
        let supported = scalar(
            conn,
            r#"SELECT
            json_valid('{"v":[7]}') = 1
            AND json_valid('invalid') = 0
            AND json_type('{"v":[7]}', '$.v') = 'array'
            AND json_extract('{"v":[7]}', '$.v[0]') = 7
            AND json_array_length('[7]') = 1
            AND (SELECT sum(value) FROM json_each('[3,4]')) = 7
            AND json_extract(json_object('v', 7), '$.v') = 7
            AND unixepoch('2000-01-01T00:00:00Z') = 946684800"#,
        )
        .await?;
        Ok::<bool, libsql::Error>(supported == 1)
    })
    .await;
    if matches!(result, Ok(Ok(true))) {
        // A successful probe necessarily captured a validated identity above.
        if let Some(engine) = identity {
            return Ok(engine);
        }
    }
    Err(StorageCompatibilityError {
        capability,
        engine: identity,
    })
}

/// An exclusive advisory `flock` that is released explicitly when dropped (issue #90).
///
/// A `flock` belongs to the open file description, which every duplicate of the descriptor
/// shares. Any thread that spawns a child process gives that child a duplicate of every open
/// descriptor from clone until exec closes the `O_CLOEXEC` ones, so merely closing this
/// descriptor would leave the lock held until that unrelated child execs. A same-process
/// release followed by an immediate re-acquire then fails with `EWOULDBLOCK`. `LOCK_UN` releases
/// the lock for every duplicate at once, so release takes effect when the owner is dropped.
/// Another process that holds the lock still refuses acquisition.
pub(crate) struct ExclusiveFileLock(File);
impl ExclusiveFileLock {
    pub(crate) fn try_acquire(file: File) -> Result<Self, std::fs::TryLockError> {
        file.try_lock()?;
        Ok(Self(file))
    }
    pub(crate) fn file(&self) -> &File {
        &self.0
    }
}
impl Drop for ExclusiveFileLock {
    fn drop(&mut self) {
        if let Err(error) = self.0.unlock() {
            // Closing still releases the lock once every inherited duplicate is closed.
            eprintln!(
                "{}",
                serde_json::json!({"level":"ERROR","component":"file_lock","condition":"explicit_unlock_failed","error_kind":format!("{:?}",error.kind())})
            );
        }
    }
}

pub struct Database {
    engine: StorageEngine,
    inner: libsql::Database,
    // Advisory ownership lasts for the application lifetime, including backup/migration.
    _owner: Option<ExclusiveFileLock>,
    backup: Option<PathBuf>,
    // Never reused within a process (unlike an address), so per-database state can be keyed by it.
    permit_id: u64,
    // Deployment-only diagnostic for the host serving this instance. No host
    // configuration, authentication details or listener addresses are persisted.
    pub(crate) unfiltered_host: std::sync::atomic::AtomicBool,
    // Local database file; absent for remote storage.
    path: Option<PathBuf>,
}
static NEXT_PERMIT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
fn next_permit_id() -> u64 {
    NEXT_PERMIT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

impl Database {
    /// Identity for state that is exclusive per open database (the import/file-effect permit).
    pub(crate) fn permit_id(&self) -> u64 {
        self.permit_id
    }
    pub async fn open_local(path: impl AsRef<Path>) -> Result<Self, Error> {
        let path = path.as_ref().to_path_buf();
        if path.as_os_str().is_empty() || path == Path::new(":memory:") {
            return Err("application databases require a persistent local path".into());
        }
        let lock_path = path.clone();
        let owner = tokio::task::spawn_blocking(move || -> Result<ExclusiveFileLock, Error> {
            let mut options = std::fs::OpenOptions::new();
            options.read(true).write(true).create(true).truncate(false);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            let file = options.open(lock_path)?;
            Ok(ExclusiveFileLock::try_acquire(file)
                .map_err(|e| format!("database already owned or cannot be locked: {e}"))?)
        })
        .await??;
        let inner = libsql::Builder::new_local(&path).build().await?;
        let engine = storage_engine(&inner.connect()?).await?;
        let mut db = Self {
            inner,
            engine,
            _owner: Some(owner),
            backup: None,
            permit_id: next_permit_id(),
            unfiltered_host: std::sync::atomic::AtomicBool::new(false),
            path: Some(path.clone()),
        };
        let conn = db.connect().await?;
        // `migrate` switches the local file to WAL only after accepting its history (issue #75).
        db.backup = migrate(conn, Some(&path)).await?;
        Ok(db)
    }

    /// Remote libSQL over HTTP(S), verifying TLS with the platform verifier.
    pub async fn open_remote(url: String, token: String) -> Result<Self, Error> {
        Self::open_remote_with_connector(url, token, RemoteConnector::platform()?).await
    }

    /// Remote libSQL through an explicit connector, for example one trusting a private root.
    pub async fn open_remote_with_connector(
        url: String,
        token: String,
        connector: RemoteConnector,
    ) -> Result<Self, Error> {
        let inner = libsql::Builder::new_remote(url, token)
            .connector(connector)
            .build()
            .await?;
        let engine = storage_engine(&inner.connect()?).await?;
        let db = Self {
            inner,
            engine,
            _owner: None,
            backup: None,
            permit_id: next_permit_id(),
            unfiltered_host: std::sync::atomic::AtomicBool::new(false),
            path: None,
        };
        migrate(db.connect().await?, None).await?;
        Ok(db)
    }

    pub fn storage_engine(&self) -> &StorageEngine {
        &self.engine
    }

    pub async fn connect(&self) -> Result<Connection, libsql::Error> {
        let conn = self.inner.connect()?;
        conn.busy_timeout(Duration::from_secs(5))?;
        conn.execute("PRAGMA foreign_keys = ON", ()).await?;
        if scalar(&conn, "PRAGMA foreign_keys").await? != 1 {
            return Err(libsql::Error::Misuse(
                "foreign key enforcement unavailable".into(),
            ));
        }
        Ok(conn)
    }

    /// Source archives can contain credentials. Remote and public local databases are not
    /// accepted until they have an explicit private storage policy.
    pub fn permits_private_snapshots(&self) -> bool {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            self._owner
                .as_ref()
                .and_then(|f| f.file().metadata().ok())
                .is_some_and(|m| m.permissions().mode() & 0o077 == 0)
        }
        #[cfg(not(unix))]
        {
            false
        }
    }

    /// A held local database ownership lock is required before managing local media.
    /// Remote storage does not confer filesystem ownership.
    pub fn permits_local_imports(&self) -> bool {
        self._owner.is_some()
    }

    pub fn migration_backup(&self) -> Option<&Path> {
        self.backup.as_deref()
    }

    /// The owned local database file; `None` for remote storage.
    pub fn local_path(&self) -> Option<&Path> {
        self.path.as_deref()
    }
}

/// Readers must never hold off a writer's commit. In rollback-journal mode an open read
/// cursor keeps a SHARED lock, and SQLite's busy handler then sleeps synchronously on the
/// async executor until it times out. WAL lets reads and the single writer proceed
/// concurrently; the mode is persistent in the file, so it is switched only after the exclusive
/// owner has accepted the existing history, and before any pending migration. A pragma error is
/// returned (startup fails before migrating); a non-WAL result (filesystems without shared-memory
/// support) keeps the previous mode and is reported, not treated as fatal.
async fn write_ahead_log(conn: &Connection) -> Result<(), libsql::Error> {
    let mode: String = conn
        .query("PRAGMA journal_mode=WAL", ())
        .await?
        .next()
        .await?
        .ok_or(libsql::Error::QueryReturnedNoRows)?
        .get(0)?;
    if !mode.eq_ignore_ascii_case("wal") {
        eprintln!("event=database_journal_mode_fallback mode={mode}");
    }
    Ok(())
}

async fn scalar(conn: &Connection, sql: &str) -> Result<i64, libsql::Error> {
    conn.query(sql, ())
        .await?
        .next()
        .await?
        .ok_or(libsql::Error::QueryReturnedNoRows)?
        .get(0)
}

fn checksum(sql: &str) -> String {
    hex(ring::digest::digest(&ring::digest::SHA256, sql.as_bytes()).as_ref())
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

type Migration = (&'static str, &'static str);

/// Fixed text only: the stored name and checksum are compared, never echoed. The database was not
/// modified.
fn history_mismatch(version: i64, name: &str, recorded_checksum: &str) -> String {
    // The unpublished PR #31 draft ledger (draft head 1431d97) shares versions 1 through 62 with the
    // main lineage and first differs at version 63. A row that is exactly the draft's row for its
    // version only improves this message; startup still rejects it. `draft_conversion` builds a new,
    // supported database from it (issue #44).
    let draft = usize::try_from(version)
        .ok()
        .and_then(|v| v.checked_sub(50))
        .and_then(|i| draft_conversion::DRAFT_TAIL.get(i))
        .is_some_and(|&(draft_name, draft_checksum)| {
            draft_name == name && draft_checksum == recorded_checksum
        });
    let draft = if draft {
        " This row is part of the unpublished PR #31 draft ledger (draft head 1431d97). Convert it into a new database with `hrrdarr convert-draft-database --from <this database> --to <new database>` (see docs/draft-database-conversion.md); the source is never modified."
    } else {
        ""
    };
    format!(
        "migration history mismatch at version {version}; restore or reconcile the schema before startup.{draft} The database was not modified. Recovery: restore a backup taken before this history was written (pre-upgrade backups are kept in `.hrrdarr-migration-*` directories beside the database), or start a new database and re-import through the snapshot importer. Never edit `schema_migrations` by hand."
    )
}

async fn migration_history(conn: &Connection) -> Result<(usize, &'static [Migration]), Error> {
    if scalar(
        conn,
        "SELECT count(*) FROM sqlite_schema WHERE type='table' AND name='schema_migrations'",
    )
    .await?
        == 0
    {
        validate_prototype(conn).await?;
        return Ok((0, MIGRATIONS));
    }
    let mut rows = conn
        .query(
            "SELECT version,name,checksum,sql FROM schema_migrations ORDER BY version",
            (),
        )
        .await?;
    let mut count = 0;
    let mut main_matches = true;
    let mut legacy_matches = true;
    let mut incoming_matches = true;
    let mut indexer_main_matches = true;
    let mut indexer_early_matches = true;
    while let Some(row) = rows.next().await? {
        let n: i64 = row.get(0)?;
        let name: String = row.get(1)?;
        let recorded_checksum: String = row.get(2)?;
        let recorded_sql: String = row.get(3)?;
        let matches = |history: &[Migration]| {
            history.get(count).is_some_and(|&(expected_name, sql)| {
                n == (count + 1) as i64
                    && name == expected_name
                    && recorded_checksum == checksum(sql)
                    && recorded_sql == sql
            })
        };
        main_matches &= matches(MIGRATIONS);
        legacy_matches &= matches(LEGACY_MIGRATIONS);
        incoming_matches &= matches(MAIN_MIGRATIONS);
        indexer_main_matches &= matches(INDEXER_MAIN_MIGRATIONS);
        indexer_early_matches &= matches(INDEXER_EARLY_MIGRATIONS);
        if !main_matches
            && !legacy_matches
            && !incoming_matches
            && !indexer_main_matches
            && !indexer_early_matches
        {
            return Err(history_mismatch(n, &name, &recorded_checksum).into());
        }
        count += 1;
    }
    if count == 0 {
        return Err("empty migration history is not a recognized schema".into());
    }
    // An exact shared prefix through 49 can safely continue along the current main lineage.
    Ok((
        count,
        if main_matches {
            MIGRATIONS
        } else if incoming_matches {
            MAIN_MIGRATIONS
        } else if indexer_main_matches {
            INDEXER_MAIN_MIGRATIONS
        } else if indexer_early_matches {
            INDEXER_EARLY_MIGRATIONS
        } else {
            LEGACY_MIGRATIONS
        },
    ))
}

async fn version(conn: &Connection) -> Result<usize, Error> {
    Ok(migration_history(conn).await?.0)
}

async fn validate_prototype(conn: &Connection) -> Result<(), Error> {
    let mut objects = conn
        .query(
            "SELECT type, name FROM sqlite_schema WHERE name NOT LIKE 'sqlite_%' ORDER BY name",
            (),
        )
        .await?;
    let mut names = Vec::new();
    while let Some(row) = objects.next().await? {
        if row.get::<String>(0)? != "table" {
            return Err("unversioned database has unsupported indexes, triggers or views; reconcile before upgrading".into());
        }
        names.push(row.get::<String>(1)?);
    }
    if names.is_empty() {
        return Ok(());
    }
    if names != ["episodes", "operations", "series"] {
        return Err(
            "unrecognized unversioned database; expected the three-table hrrdarr prototype".into(),
        );
    }
    for (table, expected) in [
        ("series", "id,title,year,path,poster"),
        ("episodes", "id,series_id,season,number,title,file_path"),
        (
            "operations",
            "id,episode_id,source,mode,destination,status,message",
        ),
    ] {
        let mut rows = conn
            .query(&format!("PRAGMA table_xinfo({table})"), ())
            .await?;
        let mut columns = Vec::new();
        while let Some(row) = rows.next().await? {
            columns.push(row.get::<String>(1)?);
        }
        if columns.join(",") != expected {
            return Err(
                format!("unsupported prototype columns in {table}; no data changed").into(),
            );
        }
    }
    Ok(())
}

async fn validate_legacy_paths(conn: &Connection) -> Result<(), Error> {
    let mut rows = conn
        .query(
            "SELECT id, file_path FROM episodes WHERE file_path IS NOT NULL",
            (),
        )
        .await?;
    while let Some(row) = rows.next().await? {
        let path: String = row.get(1)?;
        if path.trim().is_empty() || path.trim().parse::<i64>().is_ok() {
            return Err(format!("episode {} has an ambiguous legacy file_path; reconcile it with the source file record before upgrading (no path guessed)", row.get::<i64>(0)?).into());
        }
    }
    Ok(())
}

async fn integrity(conn: &Connection) -> Result<(), Error> {
    let mut rows = conn.query("PRAGMA integrity_check", ()).await?;
    let row = rows
        .next()
        .await?
        .ok_or("integrity check returned no result")?;
    if row.get::<String>(0)? != "ok" || rows.next().await?.is_some() {
        return Err("database integrity check failed".into());
    }
    if conn
        .query("PRAGMA foreign_key_check", ())
        .await?
        .next()
        .await?
        .is_some()
    {
        return Err(
            "database foreign key check failed; reconcile orphaned relationships before startup"
                .into(),
        );
    }
    Ok(())
}

#[derive(Debug)]
pub struct PendingImportUpgrade(&'static str);
impl std::fmt::Display for PendingImportUpgrade {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}
impl std::error::Error for PendingImportUpgrade {}

// Pre-0100 journals can lack historical evidence. Never invent that evidence
// from the files present during upgrade, even when both paths still exist.
async fn check_import_upgrade(
    conn: &Connection,
    current: usize,
    migrations: &[Migration],
) -> Result<(), Error> {
    if !migrations[current..]
        .iter()
        .any(|m| m.0 == "cleanup_generations")
    {
        return Ok(());
    }
    let applied = |name: &str| migrations[..current].iter().any(|m| m.0 == name);
    if applied("manual_import_journal")
        && scalar(
            conn,
            "SELECT EXISTS(
        SELECT 1 FROM import_journal j JOIN operations o ON j.operation_id=o.id
        WHERE j.phase='committed' AND o.mode='move'
        AND json_type(j.stage_json,'$.quarantine')='object'
        AND json_type(j.stage_json,'$.quarantine_generation') IS NOT 'object')",
        )
        .await?
            != 0
    {
        return Err(PendingImportUpgrade("Finish pending move cleanup with the previous version before upgrading. The quarantine generation is missing. See docs/manual-import.md.").into());
    }
    // An episode outside the selection retains a different-path original.
    // Same-path exchanges always require a digest, including before commit.
    for (migration, table, outside_selection) in [
        ("download_processing","rss_candidate_imports","e.id<>o.episode_id"),
        ("downloaded_scan","scan_import_replacements","NOT EXISTS(
            SELECT 1 FROM scan_import_facts f JOIN downloaded_scan_child_episodes m ON m.child_id=f.child_id
            WHERE f.operation_id=r.operation_id AND m.episode_id=e.id)"),
    ] {
        if !applied(migration) { continue; }
        let sql = format!("SELECT EXISTS(
            SELECT 1 FROM {table} r JOIN import_journal j ON j.operation_id=r.operation_id
            JOIN operations o ON o.id=r.operation_id
            WHERE j.phase!='complete' AND r.retirement_state IN ('pending','quarantined') AND r.old_file_json IS NOT NULL
            AND (json_type(r.old_file_json,'$.sha256') IS NOT 'text'
                OR ((r.retirement_state='quarantined' OR r.retirement_json IS NOT NULL)
                    AND json_type(r.retirement_json,'$.generation') IS NOT 'object'))
            AND (r.retirement_state='quarantined' OR json_extract(r.old_file_json,'$.path')=o.destination OR NOT EXISTS(
                SELECT 1 FROM episodes e WHERE o.media_type='episode'
                AND e.episode_file_id=r.old_episode_file_id AND {outside_selection})))");
        if scalar(conn,&sql).await? != 0 {
            return Err(PendingImportUpgrade("Finish pending replacements with the previous version before upgrading. An original digest or retirement directory generation is missing. Preserve both files. See docs/manual-import.md.").into());
        }
    }
    Ok(())
}

async fn migrate(conn: Connection, local_path: Option<&Path>) -> Result<Option<PathBuf>, Error> {
    integrity(&conn).await?;
    let (current, migrations) = migration_history(&conn).await?;
    if local_path.is_some() {
        check_import_upgrade(&conn, current, migrations).await?;
    }
    // Persistent journal-mode change: only after integrity and history are accepted, so a
    // rejected database keeps its exact bytes (issue #75), and before the pre-upgrade snapshot
    // and migration, so a switch error leaves the migration pending and the next start still
    // returns its snapshot for update-archive publication.
    if local_path.is_some() {
        write_ahead_log(&conn).await?;
    }
    if current == migrations.len() {
        return Ok(None);
    }
    let path = local_path.ok_or("pending remote schema migrations require a verified remote backup/recovery strategy; database unchanged")?;
    let has_data = scalar(
        &conn,
        "SELECT count(*) FROM sqlite_schema WHERE type='table' AND name NOT LIKE 'sqlite_%'",
    )
    .await?
        > 0;
    let backup = if has_data {
        Some(backup(&conn, path).await?)
    } else {
        None
    };
    // This connection is owned here: cancellation drops it instead of exposing disabled enforcement.
    conn.execute("PRAGMA foreign_keys = OFF", ()).await?;
    let result: Result<Option<PathBuf>, Error> = async {
        if scalar(&conn, "PRAGMA foreign_keys").await? != 0 {
            return Err("migration table rebuild requires isolated foreign key suspension".into());
        }
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await?;
    let result: Result<(), Error> = async {
        let (checked_version, checked_migrations)=migration_history(&tx).await?;
        if checked_version != current || migrations != checked_migrations { return Err("schema changed during migration preflight".into()); }
        check_import_upgrade(&tx,current,migrations).await?;
        if current == 0 { tx.execute(HISTORY_SQL, ()).await?; }
        for (index, &(name, sql)) in migrations.iter().enumerate().skip(current) {
            if index == 1 { validate_legacy_paths(&tx).await?; }
            // Keep nullable source authority before the immutable PR31 migration normalizes it.
            if name == "collections_checkpoint_supersede" {
                tx.execute_batch("CREATE TEMP TABLE pr31_absent_search_on_add AS SELECT collection_id FROM movie_collection_settings WHERE search_on_add IS NULL").await?;
            }
            // Published alignment SQL guesses a system domain; never resume an unrecorded route.
            if name == "main_20261030_alignment" && scalar(&tx, "SELECT count(*) FROM notification_deliveries d JOIN notification_events e ON e.sequence=d.event_sequence WHERE d.state='pending' AND e.scope='system'").await? > 0 {
                return Err("pending system notification deliveries have no recorded fan-out domain; current scopes cannot establish historical routing; refusing legacy alignment".into());
            }
            tx.execute_batch(sql).await.map_err(|e| format!("migration {} ({name}) failed; reconcile legacy relationships before retrying: {e}", index + 1))?;
            integrity(&tx).await?;
            tx.execute("INSERT INTO schema_migrations (version, name, checksum, sql) VALUES (?1, ?2, ?3, ?4)",
                params![(index + 1) as i64, name, checksum(sql), sql]).await?;
        }
        integrity(&tx).await?;
        Ok(())
    }.await;
    match result {
        Ok(()) => tx.commit().await?,
        Err(error) => {
            tx.rollback().await.map_err(|rollback| format!("migration failed ({error}); rollback also failed ({rollback}); restore the pre-migration backup"))?;
            let recovery = backup.as_ref().map_or_else(
                || "fresh database; no pre-existing data".to_owned(),
                |path| format!("recovery backup: {}", path.display()),
            );
            return Err(format!("{error}; migration rolled back; {recovery}").into());
        }
    }
    Ok(backup)
    }.await;
    let restored: Result<(), Error> = async {
        conn.execute("PRAGMA foreign_keys = ON", ()).await?;
        if scalar(&conn, "PRAGMA foreign_keys").await? != 1 {
            return Err("foreign key enforcement unavailable after migration".into());
        }
        Ok(())
    }
    .await;
    match (result, restored) {
        (result, Ok(())) => result,
        (Ok(_), Err(error)) => Err(error),
        (Err(error), Err(restore)) => {
            Err(format!("{error}; restoring foreign key enforcement failed: {restore}").into())
        }
    }
}

async fn backup(conn: &Connection, path: &Path) -> Result<PathBuf, Error> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let directory = parent.join(format!(".hrrdarr-migration-{}", uuid::Uuid::new_v4()));
    let create_path = directory.clone();
    tokio::task::spawn_blocking(move || -> Result<(), std::io::Error> {
        let mut builder = std::fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.create(create_path)
    })
    .await??;
    // The exclusively created private directory prevents collisions and symlink replacement.
    // No manifest is published for a partial/invalid snapshot; such directories are retained.
    let snapshot = directory.join("database.db");
    vacuum_into(conn, &snapshot).await?;
    // Pre-migration copies may be unversioned prototypes, so this keeps its own checks.
    let copy = libsql::Builder::new_local(&snapshot).build().await?;
    let copy_conn = copy.connect()?;
    integrity(&copy_conn).await?;
    let schema_version = version(&copy_conn).await?;
    drop(copy_conn);
    drop(copy);
    let mut manifest = serde_json::json!({
        "format": 1,
        "purpose": "pre-migration recovery",
        "database": "database.db",
        "includes": ["database records, including any stored credentials"],
        "excludes": ["media", "environment", "external configuration", "external service state"],
        "schema_version": schema_version,
        "backend": "local-libsql",
        "application_version": env!("CARGO_PKG_VERSION"),
        "created_at_unix_seconds": std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?.as_secs(),
    });
    let sync_path = directory.clone();
    tokio::task::spawn_blocking(move || -> Result<(), Error> {
        use std::io::{Read, Write};
        let mut source = File::open(&snapshot)?;
        source.sync_all()?;
        let mut digest = ring::digest::Context::new(&ring::digest::SHA256);
        let mut buffer = [0u8; 65536];
        loop {
            let count = source.read(&mut buffer)?;
            if count == 0 {
                break;
            }
            digest.update(&buffer[..count]);
        }
        manifest["sha256"] = hex(digest.finish().as_ref()).into();
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(sync_path.join("manifest.pending"))?;
        file.write_all(serde_json::to_string_pretty(&manifest)?.as_bytes())?;
        file.sync_all()?;
        std::fs::rename(
            sync_path.join("manifest.pending"),
            sync_path.join("manifest.json"),
        )?;
        File::open(&sync_path)?.sync_all()?;
        File::open(sync_path.parent().unwrap_or(Path::new(".")))?.sync_all()?;
        Ok(())
    })
    .await??;
    Ok(directory)
}

/// Recognized immutable histories, in runner order: (version, name, checksum).
pub(crate) fn known_migration_histories() -> Vec<Vec<(usize, &'static str, String)>> {
    HISTORIES
        .into_iter()
        .map(|history| {
            history
                .iter()
                .enumerate()
                .map(|(index, (name, sql))| (index + 1, *name, checksum(sql)))
                .collect()
        })
        .collect()
}

/// Latest schema version for a fresh database.
pub fn latest_schema_version() -> usize {
    MIGRATIONS.len()
}

/// Largest recorded version among all supported published histories.
pub fn max_schema_version() -> usize {
    HISTORIES.iter().map(|h| h.len()).max().unwrap_or(0)
}

pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    hex(ring::digest::digest(&ring::digest::SHA256, bytes).as_ref())
}

/// Consistent online copy of the main database (one read transaction; concurrent WAL writers
/// continue). The target must not exist; the caller owns its private directory.
pub(crate) async fn vacuum_into(conn: &Connection, target: &Path) -> Result<(), Error> {
    conn.execute(
        "VACUUM main INTO ?1",
        params![target.to_str().ok_or("backup path is not UTF-8")?],
    )
    .await?;
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SnapshotFacts {
    pub schema_version: usize,
    pub migrations: Vec<(usize, &'static str, String)>,
    pub sqlite_version: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SnapshotOpen {
    /// Untrusted candidates: never written.
    ReadOnly,
    /// Owned staging copies, converted to a self-contained rollback-journal file.
    SelfContained,
}

#[derive(Debug)]
pub(crate) enum SnapshotError {
    /// The file could not be opened or queried as a database.
    Unreadable,
    /// integrity_check or foreign_key_check failed.
    Integrity,
    /// Migration history from a newer build.
    Newer(i64),
    /// Missing, unversioned or mismatched migration history.
    History,
}

impl std::fmt::Display for SnapshotError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unreadable => f.write_str("snapshot is not a readable database"),
            Self::Integrity => f.write_str("snapshot integrity check failed"),
            Self::Newer(v) => write!(f, "snapshot schema version {v} is newer than this build"),
            Self::History => f.write_str("snapshot migration history is not recognized"),
        }
    }
}

impl std::error::Error for SnapshotError {}

/// Opens a closed snapshot file and verifies integrity, foreign keys and that its migration
/// history is a checksum-identical prefix of this build's. Never applies migrations.
pub(crate) async fn inspect_snapshot(
    path: &Path,
    mode: SnapshotOpen,
) -> Result<SnapshotFacts, SnapshotError> {
    let mut builder = libsql::Builder::new_local(path);
    if mode == SnapshotOpen::ReadOnly {
        builder = builder.flags(libsql::OpenFlags::SQLITE_OPEN_READ_ONLY);
    } else {
        builder = builder.flags(libsql::OpenFlags::SQLITE_OPEN_READ_WRITE);
    }
    let copy = builder
        .build()
        .await
        .map_err(|_| SnapshotError::Unreadable)?;
    let conn = copy.connect().map_err(|_| SnapshotError::Unreadable)?;
    if mode == SnapshotOpen::SelfContained {
        let journal: String = conn
            .query("PRAGMA journal_mode=DELETE", ())
            .await
            .map_err(|_| SnapshotError::Unreadable)?
            .next()
            .await
            .map_err(|_| SnapshotError::Unreadable)?
            .ok_or(SnapshotError::Unreadable)?
            .get(0)
            .map_err(|_| SnapshotError::Unreadable)?;
        if !journal.eq_ignore_ascii_case("delete") {
            return Err(SnapshotError::Unreadable);
        }
    }
    scalar(&conn, "SELECT count(*) FROM sqlite_schema")
        .await
        .map_err(|_| SnapshotError::Unreadable)?;
    integrity(&conn)
        .await
        .map_err(|_| SnapshotError::Integrity)?;
    let has_history = scalar(
        &conn,
        "SELECT count(*) FROM sqlite_schema WHERE type='table' AND name='schema_migrations'",
    )
    .await
    .map_err(|_| SnapshotError::Unreadable)?;
    if has_history != 1 {
        return Err(SnapshotError::History);
    }
    let newest = scalar(
        &conn,
        "SELECT coalesce(max(version),0) FROM schema_migrations",
    )
    .await
    .map_err(|_| SnapshotError::History)?;
    if newest > max_schema_version() as i64 {
        return Err(SnapshotError::Newer(newest));
    }
    let (schema_version, history) = migration_history(&conn)
        .await
        .map_err(|_| SnapshotError::History)?;
    let migrations = history
        .iter()
        .take(schema_version)
        .enumerate()
        .map(|(i, (name, sql))| (i + 1, *name, checksum(sql)))
        .collect();
    let sqlite_version = conn
        .query("SELECT sqlite_version()", ())
        .await
        .map_err(|_| SnapshotError::Unreadable)?
        .next()
        .await
        .map_err(|_| SnapshotError::Unreadable)?
        .ok_or(SnapshotError::Unreadable)?
        .get::<String>(0)
        .map_err(|_| SnapshotError::Unreadable)?;
    Ok(SnapshotFacts {
        schema_version,
        migrations,
        sqlite_version,
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[tokio::test]
    async fn legacy_move_blocks_before_history_changes() -> Result<(), Error> {
        let db = libsql::Builder::new_local(":memory:").build().await?;
        let conn = db.connect()?;
        conn.execute(HISTORY_SQL, ()).await?;
        for (index, &(name, sql)) in MIGRATIONS[..8].iter().enumerate() {
            conn.execute_batch(sql).await?;
            conn.execute(
                "INSERT INTO schema_migrations(version,name,checksum,sql) VALUES(?,?,?,?)",
                params![(index + 1) as i64, name, checksum(sql), sql],
            )
            .await?;
            if index == 0 {
                conn.execute_batch("INSERT INTO series VALUES(7,'Series',2024,'/tv/Series','poster');
                    INSERT INTO episodes VALUES(11,7,1,1,'Episode','/tv/new');
                    INSERT INTO operations VALUES('op',11,'/private/source','move','/tv/new','preview','message');").await?;
            }
        }
        check_import_upgrade(&conn, 8, MIGRATIONS).await?;
        conn.execute_batch(
            r#"INSERT INTO import_journal(operation_id,plan_json,stage_json,phase)
            VALUES('op','{}','{}','staging');
            INSERT INTO import_history(operation_id,media_type,episode_id,episode_file_id,source,destination,size,sha256)
                SELECT 'op','episode',11,episode_file_id,'/private/source','/tv/new',1,lower(hex(zeroblob(32))) FROM episodes WHERE id=11;
            UPDATE import_journal SET phase='committed';
            UPDATE import_journal SET stage_json='{"quarantine":{},"source_retired":true}';"#,
        )
        .await?;
        let error = migrate(conn.clone(), Some(Path::new("unused")))
            .await
            .unwrap_err();
        assert!(error.is::<PendingImportUpgrade>());
        let error = error.to_string();
        assert!(error.contains("quarantine generation"), "{error}");
        assert!(!error.contains("/private"));
        assert_eq!(version(&conn).await?, 8);
        Ok(())
    }

    #[tokio::test]
    async fn legacy_replacement_upgrade_checks_selection_and_phase() -> Result<(), Error> {
        let db = libsql::Builder::new_local(":memory:").build().await?;
        let c = db.connect()?;
        // Project the columns read by preflight so each interrupted state can
        // be tested without depending on the current admission triggers.
        c.execute_batch(r#"
            CREATE TABLE operations(id,media_type,episode_id,mode,destination);
            CREATE TABLE import_journal(operation_id,phase,stage_json);
            CREATE TABLE episodes(id,episode_file_id);
            CREATE TABLE rss_candidate_imports(operation_id,old_episode_file_id,old_file_json,retirement_state,retirement_json);
            CREATE TABLE scan_import_replacements AS SELECT * FROM rss_candidate_imports;
            CREATE TABLE scan_import_facts(operation_id,child_id);
            CREATE TABLE downloaded_scan_child_episodes(child_id,episode_id);
            INSERT INTO operations VALUES('op','episode',1,'copy','new');
            INSERT INTO import_journal VALUES('op','committed',NULL);
            INSERT INTO scan_import_facts VALUES('op',7);
            INSERT INTO downloaded_scan_child_episodes VALUES(7,1);
            INSERT INTO episodes VALUES(1,4);
        "#).await?;
        for table in ["rss_candidate_imports", "scan_import_replacements"] {
            c.execute_batch(&format!(
                r#"INSERT INTO {table} VALUES('op',4,'{{"path":"old"}}','pending',NULL)"#
            ))
            .await?;
            let check = || check_import_upgrade(&c, 54, MIGRATIONS);
            assert!(
                check()
                    .await
                    .unwrap_err()
                    .to_string()
                    .contains("original digest")
            );
            // Retirement has moved the original, but recycle settlement still needs both proofs.
            c.execute_batch(&format!(r#"UPDATE {table} SET retirement_state='quarantined',retirement_json='{{"directory":{{}}}}'"#)).await?;
            assert!(check().await.is_err());
            c.execute_batch(&format!(
                r#"UPDATE {table} SET old_file_json='{{"path":"old","sha256":"recorded"}}'"#
            ))
            .await?;
            assert!(check().await.is_err(), "missing retirement generation");
            c.execute_batch(&format!(
                r#"UPDATE {table} SET retirement_json='{{"generation":{{}}}}'"#
            ))
            .await?;
            check().await?;
            c.execute_batch(&format!(
                r#"UPDATE {table} SET old_file_json='{{"path":"old"}}'"#
            ))
            .await?;
            assert!(check().await.is_err(), "missing original digest");
            c.execute_batch("UPDATE import_journal SET phase='complete'")
                .await?;
            check().await?;
            c.execute_batch(&format!("UPDATE import_journal SET phase='committed'; UPDATE {table} SET retirement_state='pending',retirement_json=NULL")).await?;
            c.execute_batch("INSERT INTO episodes VALUES(2,4)").await?;
            check().await?;
            if table == "scan_import_replacements" {
                c.execute_batch("INSERT INTO downloaded_scan_child_episodes VALUES(7,2)")
                    .await?;
                assert!(check().await.is_err());
                c.execute_batch("DELETE FROM downloaded_scan_child_episodes WHERE episode_id=2")
                    .await?;
            }
            c.execute_batch("UPDATE operations SET destination='old'; UPDATE import_journal SET phase='published'").await?;
            assert!(check().await.is_err());
            c.execute_batch("UPDATE import_journal SET phase='complete'")
                .await?;
            check().await?;
            c.execute_batch(&format!("DELETE FROM {table}; DELETE FROM episodes WHERE id=2;
                UPDATE operations SET destination='new'; UPDATE import_journal SET phase='committed'")).await?;
        }
        Ok(())
    }

    #[tokio::test]
    async fn remote_pending_schema_is_rejected_without_writes() {
        let db = libsql::Builder::new_local(":memory:")
            .build()
            .await
            .unwrap();
        let conn = db.connect().unwrap();
        let error = migrate(conn, None).await.unwrap_err();
        let conn = db.connect().unwrap();
        assert!(
            error
                .to_string()
                .contains("pending remote schema migrations")
        );
        assert_eq!(
            scalar(&conn, "SELECT count(*) FROM sqlite_schema")
                .await
                .unwrap(),
            0
        );
    }

    #[tokio::test]
    async fn local_databases_use_write_ahead_logging() {
        let directory = std::env::temp_dir().join(format!("hrrdarr-wal-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&directory).unwrap();
        let path = directory.join("db");
        {
            let db = Database::open_local(&path).await.unwrap();
            let conn = db.connect().await.unwrap();
            let mode: String = conn
                .query("PRAGMA journal_mode", ())
                .await
                .unwrap()
                .next()
                .await
                .unwrap()
                .unwrap()
                .get(0)
                .unwrap();
            assert_eq!(mode, "wal");
            // A live read cursor must not block a concurrent writer's commit.
            let reader = db.connect().await.unwrap();
            let mut rows = reader
                .query("SELECT 1 FROM sqlite_schema", ())
                .await
                .unwrap();
            assert!(rows.next().await.unwrap().is_some());
            let writer = db.connect().await.unwrap();
            writer
                .busy_timeout(std::time::Duration::from_millis(50))
                .unwrap();
            writer
                .execute("CREATE TABLE wal_probe(id INTEGER)", ())
                .await
                .unwrap();
            drop(rows);
        }
        std::fs::remove_dir_all(&directory).unwrap();
    }
    /// Child process holding a duplicate of a lock's open file description: the state of every
    /// child between clone and exec, made indefinite here so the test needs no timing (#90).
    #[cfg(unix)]
    pub(crate) struct DuplicateHolder(std::process::Child);
    #[cfg(unix)]
    impl DuplicateHolder {
        pub(crate) fn spawn(file: &File) -> Self {
            Self(
                std::process::Command::new("sleep")
                    .arg("60")
                    .stdin(file.try_clone().unwrap())
                    .spawn()
                    .unwrap(),
            )
        }
    }
    #[cfg(unix)]
    impl Drop for DuplicateHolder {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn dropped_owner_is_released_even_while_a_child_holds_a_duplicate() {
        let directory =
            std::env::temp_dir().join(format!("hrrdarr-owner-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&directory).unwrap();
        let path = directory.join("db");
        let db = Database::open_local(&path).await.unwrap();
        let holder = DuplicateHolder::spawn(db._owner.as_ref().unwrap().file());
        // A second owner is still refused while the first is alive.
        assert!(Database::open_local(&path).await.is_err());
        drop(db);
        // Without an explicit unlock the child's duplicate kept this refused (EWOULDBLOCK).
        let reopened = Database::open_local(&path).await.unwrap();
        drop(holder);
        drop(reopened);
        std::fs::remove_dir_all(&directory).unwrap();
    }
}

#[cfg(test)]
pub(crate) mod published_prefix_tests;
#[cfg(test)]
mod review_integrity_tests;

#[cfg(test)]
mod refresh_tests;

#[cfg(test)]
mod history_tests;

#[cfg(test)]
mod profile_policy_tests;

#[cfg(test)]
mod snapshot_profile_tests;

#[cfg(test)]
mod metadata_refresh_tests;

#[cfg(test)]
mod blocklist_tests;

#[cfg(test)]
mod blocklist_clear_tests;

#[cfg(test)]
mod rss_tests;

#[cfg(test)]
mod processing_tests;

#[cfg(test)]
mod search_tests;

#[cfg(test)]
mod same_path_tests;

#[cfg(test)]
mod custom_format_tests;

#[cfg(test)]
mod candidate_fact_tests;

#[cfg(test)]
mod tag_tests;

#[cfg(test)]
mod revision_policy_tests;

#[cfg(test)]
mod delay_profile_tests;

#[cfg(test)]
mod cdh_tests;
#[cfg(test)]
mod health_tests;
#[cfg(test)]
mod release_profile_tests;

#[cfg(test)]
mod download_root_health_tests;

#[cfg(test)]
mod removed_metadata_health_tests;

#[cfg(test)]
mod indexer_policy_tests;

#[cfg(test)]
mod indexer_client_tests;

#[cfg(test)]
mod convert_tests;
#[cfg(test)]
mod indexer_backoff_tests;
#[cfg(test)]
mod indexer_breadth_tests;
#[cfg(test)]
mod wanted_receipt_tests;

#[cfg(test)]
mod aria2_registry_tests;
#[cfg(test)]
mod deluge_registry_tests;
#[cfg(test)]
mod download_client_backoff_tests;
#[cfg(test)]
mod download_client_registry_tests;
#[cfg(test)]
mod download_client_selection_tests;
#[cfg(test)]
mod downloadstation_registry_tests;
#[cfg(test)]
mod flood_registry_tests;
#[cfg(test)]
mod nzbget_registry_tests;

#[cfg(test)]
mod rtorrent_registry_tests;
#[cfg(test)]
mod torrent_rss_tests;
#[cfg(test)]
mod transmission_registry_tests;
#[cfg(test)]
mod utorrent_registry_tests;

include!("legacy_migrations.rs");
#[cfg(test)]
mod collection_policy_recovery_tests;
#[cfg(test)]
mod draft_conversion_tests;
#[cfg(test)]
mod import_list_tests;

#[cfg(test)]
pub(crate) fn test_migration_histories() -> [&'static [Migration]; 5] {
    HISTORIES
}
