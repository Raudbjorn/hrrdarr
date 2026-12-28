//! Native domain-scoped import preflight settings. Settings never grant effect or
//! recovery authority, and editing them does not wake release-selection commands.
use crate::{api::MediaDomain, db::Database};
use axum::{
    Extension, Json, Router,
    extract::{DefaultBodyLimit, Query, State, rejection::JsonRejection},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::get,
};
use libsql::{Connection, params};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    path::{Component, Path},
    sync::Arc,
};

pub(crate) const DEFAULT_WORKING_FOLDERS: &str = "_UNPACK_|_FAILED_";
pub(crate) const DEFAULT_EXTRA_EXTENSIONS: &str = "srt";
const MAX_EXTRA_EXTENSIONS: usize = 32;
const MAX_EXTENSION_BYTES: usize = 16;
pub(crate) const MINIMUM_FREE_SPACE_MIB: i64 = 100;
pub(crate) const MAXIMUM_FREE_SPACE_MIB: i64 = i32::MAX as i64;
const MAX_REVISION: i64 = 9_007_199_254_740_991;
const MAX_PREFIX_BYTES: usize = 4096;
const BYTES_PER_MIB: i64 = 1024 * 1024;
/// How a completed download is transferred: the client's own choice, or the default of its media
/// type. `v` is the provider, `s` its scope and `p` its stored processing policy, which may be
/// missing. A torrent keeps seeding, and another program owns a watch folder, so only the downloads
/// of a Usenet client are moved by default.
pub(crate) const TRANSFER_MODE: &str = "coalesce(p.mode_override,CASE WHEN (SELECT protocol FROM provider_implementations WHERE implementation=v.implementation)='usenet' AND v.implementation NOT IN ('usenetblackhole','pneumatic') THEN 'move' WHEN (SELECT use_hardlinks FROM import_policies WHERE media_type=s.media_type)=1 THEN 'hardlink' ELSE 'copy' END)";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
#[ts(rename = "ImportPolicy")]
pub struct Policy {
    pub media_type: MediaDomain,
    pub revision: i64,
    pub skip_free_space_check_when_importing: bool,
    pub minimum_free_space_mib: i64,
    pub download_client_working_folders: String,
    /// Torrents are hardlinked into the library when the filesystem allows it, not copied.
    pub use_hardlinks: bool,
    /// Subtitles and other files beside a video are imported with it.
    pub import_extra_files: bool,
    /// Lower-case extensions without dots, separated by commas.
    pub extra_file_extensions: String,
}
#[derive(Debug, Clone, Serialize, Deserialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
#[ts(rename = "ImportPolicyUpdate")]
pub struct Update {
    pub revision: i64,
    pub skip_free_space_check_when_importing: bool,
    pub minimum_free_space_mib: i64,
    pub download_client_working_folders: String,
    pub use_hardlinks: bool,
    pub import_extra_files: bool,
    pub extra_file_extensions: String,
}
#[derive(Debug)]
pub struct Error(StatusCode, &'static str);
impl IntoResponse for Error {
    fn into_response(self) -> Response {
        (
            self.0,
            Json(crate::api::ApiErrorEnvelope::new(
                self.1,
                "Import policy operation failed",
            )),
        )
            .into_response()
    }
}
impl From<libsql::Error> for Error {
    fn from(_: libsql::Error) -> Self {
        Self(
            StatusCode::SERVICE_UNAVAILABLE,
            "import_policy_storage_error",
        )
    }
}
pub type Result<T> = std::result::Result<T, Error>;
pub(crate) fn domain(media: MediaDomain) -> &'static str {
    match media {
        MediaDomain::Tv => "tv",
        MediaDomain::Movies => "movies",
    }
}
fn invalid() -> Error {
    Error(StatusCode::BAD_REQUEST, "invalid_import_policy")
}
pub(crate) fn canonical_working_folders(raw: &str) -> Result<&str> {
    if raw.len() > MAX_PREFIX_BYTES {
        return Err(invalid());
    }
    // ConfigService substitutes defaults only for an entirely empty value. Do not
    // trim whitespace or remove empty segments from a nonempty literal string.
    Ok(if raw.is_empty() {
        DEFAULT_WORKING_FOLDERS
    } else {
        raw
    })
}
/// Normalizes a list such as `srt, .SUB`. An empty list restores the default. A video extension is
/// refused, because it would import a second video beside the first.
pub(crate) fn canonical_extra_extensions(raw: &str) -> Result<String> {
    if raw.len() > MAX_PREFIX_BYTES {
        return Err(invalid());
    }
    let mut extensions: Vec<String> = Vec::new();
    for entry in raw.split(',') {
        let entry = entry.trim();
        let extension = entry
            .strip_prefix('.')
            .unwrap_or(entry)
            .to_ascii_lowercase();
        if extension.is_empty() || extensions.contains(&extension) {
            continue;
        }
        if extension.len() > MAX_EXTENSION_BYTES
            || !extension.bytes().all(|b| b.is_ascii_alphanumeric())
            || crate::search::downloaded::scan_extension_supported(&extension, false)
            || extensions.len() == MAX_EXTRA_EXTENSIONS
        {
            return Err(invalid());
        }
        extensions.push(extension);
    }
    Ok(if extensions.is_empty() {
        DEFAULT_EXTRA_EXTENSIONS.into()
    } else {
        extensions.join(",")
    })
}
pub(crate) fn validate(input: &Update) -> Result<()> {
    if !(1..=MAX_REVISION).contains(&input.revision)
        || !(MINIMUM_FREE_SPACE_MIB..=MAXIMUM_FREE_SPACE_MIB)
            .contains(&input.minimum_free_space_mib)
    {
        return Err(invalid());
    }
    canonical_working_folders(&input.download_client_working_folders)?;
    canonical_extra_extensions(&input.extra_file_extensions)?;
    Ok(())
}
impl Policy {
    pub(crate) fn extra_extensions(&self) -> impl Iterator<Item = &str> {
        self.extra_file_extensions.split(',')
    }
    pub(crate) fn minimum_bytes(&self) -> Result<i64> {
        if !(MINIMUM_FREE_SPACE_MIB..=MAXIMUM_FREE_SPACE_MIB).contains(&self.minimum_free_space_mib)
        {
            return Err(invalid());
        }
        self.minimum_free_space_mib
            .checked_mul(BYTES_PER_MIB)
            .ok_or_else(invalid)
    }
    /// Pure Linux ancestor-prefix check. Caller supplies the actual absolute source
    /// path from its verified inventory; this method performs no filesystem reads.
    pub(crate) fn source_ancestor_matches(&self, source: &Path) -> Result<bool> {
        let raw = source
            .to_str()
            .ok_or(Error(StatusCode::BAD_REQUEST, "invalid_import_source_path"))?;
        if !source.is_absolute()
            || source.file_name().is_none()
            || raw.len() > 4096
            || raw.chars().any(char::is_control)
            || source
                .components()
                .any(|c| matches!(c, Component::ParentDir | Component::CurDir))
        {
            return Err(Error(StatusCode::BAD_REQUEST, "invalid_import_source_path"));
        }
        let folders = canonical_working_folders(&self.download_client_working_folders)?;
        for ancestor in source.parent().into_iter().flat_map(Path::ancestors) {
            // The Unix root directory's name is '/', as in the pinned source. It
            // participates too; the media filename itself is deliberately excluded.
            let name = ancestor.file_name().and_then(|s| s.to_str()).unwrap_or("/");
            if folders.split('|').any(|prefix| name.starts_with(prefix)) {
                return Ok(true);
            }
        }
        Ok(false)
    }
}
pub async fn read(c: &Connection, media: MediaDomain) -> Result<Policy> {
    let row=c.query("SELECT revision,skip_free_space_check_when_importing,minimum_free_space_mib,substr(CAST(download_client_working_folders AS BLOB),1,4097),locally_edited,use_hardlinks,import_extra_files,extra_file_extensions FROM import_policies WHERE media_type=?",[domain(media)]).await?.next().await?.ok_or(Error(StatusCode::SERVICE_UNAVAILABLE,"import_policy_missing"))?;
    let revision: i64 = row.get(0)?;
    let skip: i64 = row.get(1)?;
    let minimum: i64 = row.get(2)?;
    let bytes: Vec<u8> = row.get(3)?;
    let locally_edited: i64 = row.get(4)?;
    let use_hardlinks: i64 = row.get(5)?;
    let import_extra_files: i64 = row.get(6)?;
    let working = String::from_utf8(bytes)
        .map_err(|_| Error(StatusCode::SERVICE_UNAVAILABLE, "import_policy_invalid"))?;
    let input = Update {
        revision,
        skip_free_space_check_when_importing: skip == 1,
        minimum_free_space_mib: minimum,
        download_client_working_folders: working,
        use_hardlinks: use_hardlinks == 1,
        import_extra_files: import_extra_files == 1,
        extra_file_extensions: row.get(7)?,
    };
    if [skip, locally_edited, use_hardlinks, import_extra_files]
        .iter()
        .any(|v| !matches!(v, 0 | 1))
        || validate(&input).is_err()
    {
        return Err(Error(
            StatusCode::SERVICE_UNAVAILABLE,
            "import_policy_invalid",
        ));
    }
    Ok(Policy {
        media_type: media,
        revision,
        skip_free_space_check_when_importing: input.skip_free_space_check_when_importing,
        minimum_free_space_mib: minimum,
        download_client_working_folders: canonical_working_folders(
            &input.download_client_working_folders,
        )
        .map_err(|_| Error(StatusCode::SERVICE_UNAVAILABLE, "import_policy_invalid"))?
        .into(),
        use_hardlinks: input.use_hardlinks,
        import_extra_files: input.import_extra_files,
        extra_file_extensions: input.extra_file_extensions,
    })
}
/// Caller owns an IMMEDIATE transaction. The transaction presence guard and exact
/// affected-row CAS prevent this setter from becoming an independent write path.
pub(crate) async fn set(
    c: &Connection,
    media: MediaDomain,
    input: &Update,
    local: bool,
) -> Result<Policy> {
    validate(input)?;
    if c.is_autocommit() {
        return Err(Error(
            StatusCode::SERVICE_UNAVAILABLE,
            "import_policy_transaction_required",
        ));
    }
    let old = read(c, media).await?;
    if input.revision != old.revision || input.revision == MAX_REVISION {
        return Err(Error(StatusCode::CONFLICT, "import_policy_conflict"));
    }
    let changed=c.execute("UPDATE import_policies SET skip_free_space_check_when_importing=?,minimum_free_space_mib=?,download_client_working_folders=?,use_hardlinks=?,import_extra_files=?,extra_file_extensions=?,revision=revision+1,locally_edited=CASE WHEN ? THEN 1 ELSE locally_edited END WHERE media_type=? AND revision=?",params![input.skip_free_space_check_when_importing,input.minimum_free_space_mib,canonical_working_folders(&input.download_client_working_folders)?,input.use_hardlinks,input.import_extra_files,canonical_extra_extensions(&input.extra_file_extensions)?,local,domain(media),input.revision]).await?;
    if changed != 1 {
        return Err(Error(StatusCode::CONFLICT, "import_policy_conflict"));
    }
    read(c, media).await
}
pub fn router(db: Arc<Database>) -> Router {
    let mut router = Router::new();
    for media in [MediaDomain::Tv, MediaDomain::Movies] {
        router = router.merge(
            Router::new()
                .route(
                    &format!("/api/v1/{}/import-policy", domain(media)),
                    get(fetch).put(update),
                )
                .layer(Extension(media))
                // Two legal 4096-byte strings can each expand sixfold when JSON escaped.
                .layer(DefaultBodyLimit::max(64 * 1024))
                .with_state(db.clone()),
        );
    }
    router
}
fn query(query: &BTreeMap<String, String>) -> Result<()> {
    if query.is_empty() {
        Ok(())
    } else {
        Err(Error(StatusCode::BAD_REQUEST, "invalid_query"))
    }
}
async fn fetch(
    State(db): State<Arc<Database>>,
    Extension(media): Extension<MediaDomain>,
    Query(q): Query<BTreeMap<String, String>>,
) -> Result<Json<Policy>> {
    query(&q)?;
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        let c = db.connect().await?;
        Ok(Json(read(&c, media).await?))
    })
    .await
    .map_err(|_| Error(StatusCode::SERVICE_UNAVAILABLE, "import_policy_timeout"))?
}
async fn update(
    State(db): State<Arc<Database>>,
    Extension(media): Extension<MediaDomain>,
    Query(q): Query<BTreeMap<String, String>>,
    body: std::result::Result<Json<Update>, JsonRejection>,
) -> Result<Json<Policy>> {
    query(&q)?;
    let Json(input) = body.map_err(|_| invalid())?;
    validate(&input)?;
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        let c = db.connect().await?;
        let tx = c
            .transaction_with_behavior(libsql::TransactionBehavior::Immediate)
            .await?;
        match set(&tx, media, &input, true).await {
            Ok(policy) => {
                tx.commit().await?;
                Ok(Json(policy))
            }
            Err(error) => {
                tx.rollback().await?;
                Err(error)
            }
        }
    })
    .await
    .map_err(|_| Error(StatusCode::SERVICE_UNAVAILABLE, "import_policy_timeout"))?
}

#[cfg(test)]
mod tests {
    use super::*;
    fn policy(prefix: &str) -> Policy {
        Policy {
            media_type: MediaDomain::Tv,
            revision: 1,
            skip_free_space_check_when_importing: false,
            minimum_free_space_mib: 100,
            download_client_working_folders: prefix.into(),
            use_hardlinks: true,
            import_extra_files: false,
            extra_file_extensions: "srt".into(),
        }
    }
    #[test]
    fn literal_ancestors_and_whole_empty_preserve_source_semantics() {
        assert!(
            policy("")
                .source_ancestor_matches(Path::new("/downloads/_UNPACK_Film/sub/file.mkv"))
                .unwrap()
        );
        assert!(
            !policy("")
                .source_ancestor_matches(Path::new("/downloads/_UNPACK_File.mkv"))
                .unwrap()
        );
        assert!(
            !policy("_UNPACK_")
                .source_ancestor_matches(Path::new("/downloads/_unpack_Film/file.mkv"))
                .unwrap()
        );
        assert!(
            policy("a||b")
                .source_ancestor_matches(Path::new("/file.mkv"))
                .unwrap()
        );
        assert!(
            policy("a||b")
                .source_ancestor_matches(Path::new("/none/file.mkv"))
                .unwrap()
        );
        assert!(
            policy("/")
                .source_ancestor_matches(Path::new("/file.mkv"))
                .unwrap()
        );
        assert!(
            policy("  ")
                .source_ancestor_matches(Path::new("/  pending/file.mkv"))
                .unwrap()
        );
        assert!(
            !policy("  ")
                .source_ancestor_matches(Path::new("/pending/file.mkv"))
                .unwrap()
        );
        assert!(
            policy("待機")
                .source_ancestor_matches(Path::new("/待機中/file.mkv"))
                .unwrap()
        );
        for path in ["relative/file.mkv", "/a/../file.mkv", "/"] {
            assert!(policy("").source_ancestor_matches(Path::new(path)).is_err());
        }
    }
    #[test]
    fn byte_conversion_and_validation_are_bounded() {
        let mut p = policy("");
        assert_eq!(p.minimum_bytes().unwrap(), 104_857_600);
        p.minimum_free_space_mib = i32::MAX.into();
        assert_eq!(p.minimum_bytes().unwrap(), 2_251_799_812_636_672);
        p.minimum_free_space_mib = i64::MAX;
        assert!(p.minimum_bytes().is_err());
        assert_eq!(
            canonical_working_folders("").unwrap(),
            DEFAULT_WORKING_FOLDERS
        );
        assert_eq!(canonical_working_folders(" a||b ").unwrap(), " a||b ");
        assert!(canonical_working_folders(&"é".repeat(2048)).is_ok());
        assert!(canonical_working_folders(&"é".repeat(2049)).is_err());
        // Prefixes are literal comparisons, never executable paths. Preserve even
        // an inert NUL prefix rather than silently rewriting imported intent.
        assert_eq!(canonical_working_folders("a\n\t\0").unwrap(), "a\n\t\0");
    }

    #[test]
    fn extra_extensions_are_normalized_and_never_name_a_video() {
        for (raw, expected) in [
            ("srt", Some("srt")),
            (" SRT, .sub,,srt ", Some("srt,sub")),
            ("", Some("srt")),
            (" , ", Some("srt")),
            ("srt,mkv", None),
            ("s/rt", None),
            ("..srt", None),
            ("averyveryverylongone", None),
        ] {
            assert_eq!(
                canonical_extra_extensions(raw).ok().as_deref(),
                expected,
                "{raw:?}"
            );
        }
        let many = (0..=MAX_EXTRA_EXTENSIONS)
            .map(|n| format!("x{n}"))
            .collect::<Vec<_>>();
        assert!(canonical_extra_extensions(&many.join(",")).is_err());
        assert!(canonical_extra_extensions(&many[1..].join(",")).is_ok());
    }
}
