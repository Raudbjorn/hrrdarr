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

mod management;
pub(crate) use management::file_extension;
pub use management::{
    EpisodeTitleRequired, MediaManagement, MediaManagementScope, RescanAfterRefresh,
    SeasonPackUpgrade,
};

pub(crate) const DEFAULT_WORKING_FOLDERS: &str = "_UNPACK_|_FAILED_";
pub(crate) const DEFAULT_EXTRA_EXTENSIONS: &str = "srt";
#[cfg(test)]
const DEFAULT_CHMOD_FOLDER: &str = "755";
const MAX_EXTRA_EXTENSIONS: usize = 32;
const MAX_EXTENSION_BYTES: usize = 16;
const MAX_CHOWN_GROUP_BYTES: usize = 256;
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

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
#[serde(rename_all = "snake_case")]
#[ts(rename = "ImportFileDate")]
pub enum FileDate {
    #[default]
    None,
    LocalAirDate,
    UtcAirDate,
    Cinemas,
    Release,
}
impl FileDate {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::LocalAirDate => "local_air_date",
            Self::UtcAirDate => "utc_air_date",
            Self::Cinemas => "cinemas",
            Self::Release => "release",
        }
    }
    pub(crate) fn parse(raw: &str) -> Result<Self> {
        match raw {
            "none" => Ok(Self::None),
            "local_air_date" => Ok(Self::LocalAirDate),
            "utc_air_date" => Ok(Self::UtcAirDate),
            "cinemas" => Ok(Self::Cinemas),
            "release" => Ok(Self::Release),
            _ => Err(invalid()),
        }
    }
    pub(crate) fn allowed_for(self, media: MediaDomain) -> bool {
        match media {
            MediaDomain::Tv => matches!(self, Self::None | Self::LocalAirDate | Self::UtcAirDate),
            MediaDomain::Movies => matches!(self, Self::None | Self::Cinemas | Self::Release),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ts_rs::TS)]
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
    /// Apply POSIX chmod/chown permissions on Linux imports.
    pub set_permissions_linux: bool,
    /// Octal directory permission mode (e.g. `"755"`, `"0775"`). File mode drops execute/special bits.
    pub chmod_folder: String,
    /// Optional POSIX group name or numeric GID for `chown`.
    pub chown_group: Option<String>,
    /// Optional file mtime rewriting target (`none`, air date for TV, cinemas/release for movies).
    pub file_date: FileDate,
    pub unmonitor_deleted_files: bool,
    pub media_management: MediaManagement,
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
#[derive(Debug, Clone, Deserialize, Serialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
#[ts(rename = "ImportPolicyFullUpdate")]
pub struct PolicyUpdate {
    pub revision: i64,
    pub skip_free_space_check_when_importing: bool,
    pub minimum_free_space_mib: i64,
    pub download_client_working_folders: String,
    pub use_hardlinks: bool,
    pub import_extra_files: bool,
    pub extra_file_extensions: String,
    #[serde(
        default,
        deserialize_with = "crate::api::change",
        skip_serializing_if = "crate::api::Change::is_missing"
    )]
    #[ts(as = "Option<bool>", optional)]
    pub set_permissions_linux: crate::api::Change<bool>,
    #[serde(
        default,
        deserialize_with = "crate::api::change",
        skip_serializing_if = "crate::api::Change::is_missing"
    )]
    #[ts(as = "Option<String>", optional)]
    pub chmod_folder: crate::api::Change<String>,
    #[serde(
        default,
        deserialize_with = "crate::api::change",
        skip_serializing_if = "crate::api::Change::is_missing"
    )]
    #[ts(as = "Option<String>", optional = nullable)]
    pub chown_group: crate::api::Change<String>,
    #[serde(
        default,
        deserialize_with = "crate::api::change",
        skip_serializing_if = "crate::api::Change::is_missing"
    )]
    #[ts(as = "Option<FileDate>", optional)]
    pub file_date: crate::api::Change<FileDate>,
    #[serde(
        default,
        deserialize_with = "crate::api::change",
        skip_serializing_if = "crate::api::Change::is_missing"
    )]
    #[ts(as = "Option<bool>", optional)]
    pub unmonitor_deleted_files: crate::api::Change<bool>,
    #[serde(
        default,
        deserialize_with = "crate::api::change",
        skip_serializing_if = "crate::api::Change::is_missing"
    )]
    #[ts(as = "Option<MediaManagement>", optional)]
    pub media_management: crate::api::Change<MediaManagement>,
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
// Call while the file still owns its targets, in the transaction removing it.
pub(crate) async fn unmonitor_deleted(
    c: &Connection,
    media: MediaDomain,
    file_id: i64,
) -> libsql::Result<()> {
    let sql = match media {
        MediaDomain::Tv => {
            "UPDATE episodes SET monitored=0 WHERE episode_file_id=? AND (SELECT unmonitor_deleted_files FROM import_policies WHERE media_type='tv')=1"
        }
        MediaDomain::Movies => {
            "UPDATE movies SET monitored=0 WHERE id=(SELECT movie_id FROM movie_files WHERE id=?) AND (SELECT unmonitor_deleted_files FROM import_policies WHERE media_type='movies')=1"
        }
    };
    c.execute(sql, [file_id]).await?;
    Ok(())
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
/// Validates an octal POSIX permission mode (3 or 4 octal digits, `000`..=`7777`).
pub(crate) fn canonical_chmod_folder(raw: &str) -> Result<String> {
    if !matches!(raw.len(), 3 | 4) || !raw.bytes().all(|b| matches!(b, b'0'..=b'7')) {
        return Err(invalid());
    }
    let mode = u32::from_str_radix(raw, 8).map_err(|_| invalid())?;
    if mode > 0o7777 {
        return Err(invalid());
    }
    Ok(raw.to_owned())
}
/// Parses a validated octal mode into `(folder_mode, file_mode)`, stripping execute and special
/// bits when deriving the regular-file mode.
pub(crate) fn parse_chmod_modes(raw: &str) -> Option<(u32, u32)> {
    if !matches!(raw.len(), 3 | 4) || !raw.bytes().all(|b| matches!(b, b'0'..=b'7')) {
        return None;
    }
    let folder = u32::from_str_radix(raw, 8).ok().filter(|m| *m <= 0o7777)?;
    let file = folder & 0o0666;
    Some((folder, file))
}
/// Validates an optional POSIX group name or numeric GID. Empty string clears to `None`.
pub(crate) fn canonical_chown_group(raw: Option<&str>) -> Result<Option<String>> {
    let Some(raw) = raw else {
        return Ok(None);
    };
    if raw.is_empty() {
        return Ok(None);
    }
    if raw.len() > MAX_CHOWN_GROUP_BYTES
        || raw.contains('\0')
        || raw.chars().any(char::is_control)
        || raw.trim() != raw
    {
        return Err(invalid());
    }
    if raw.bytes().all(|b| b.is_ascii_digit()) {
        raw.parse::<u32>().map_err(|_| invalid())?;
        return Ok(Some(raw.to_owned()));
    }
    if !raw
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
        || raw.starts_with('-')
    {
        return Err(invalid());
    }
    Ok(Some(raw.to_owned()))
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
fn validate_full(media: MediaDomain, input: &PolicyUpdate) -> Result<()> {
    if !(1..=MAX_REVISION).contains(&input.revision)
        || !(MINIMUM_FREE_SPACE_MIB..=MAXIMUM_FREE_SPACE_MIB)
            .contains(&input.minimum_free_space_mib)
    {
        return Err(invalid());
    }
    canonical_working_folders(&input.download_client_working_folders)?;
    canonical_extra_extensions(&input.extra_file_extensions)?;
    match &input.set_permissions_linux {
        crate::api::Change::Null => return Err(invalid()),
        crate::api::Change::Missing | crate::api::Change::Value(_) => {}
    }
    match &input.chmod_folder {
        crate::api::Change::Null => return Err(invalid()),
        crate::api::Change::Value(raw) => {
            canonical_chmod_folder(raw)?;
        }
        crate::api::Change::Missing => {}
    }
    match &input.chown_group {
        crate::api::Change::Value(raw) => {
            canonical_chown_group(Some(raw))?;
        }
        crate::api::Change::Missing | crate::api::Change::Null => {}
    }
    match &input.file_date {
        crate::api::Change::Null => return Err(invalid()),
        crate::api::Change::Value(fd) if !fd.allowed_for(media) => return Err(invalid()),
        crate::api::Change::Missing | crate::api::Change::Value(_) => {}
    }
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
    let row=c.query("SELECT revision,skip_free_space_check_when_importing,minimum_free_space_mib,substr(CAST(download_client_working_folders AS BLOB),1,4097),locally_edited,use_hardlinks,import_extra_files,extra_file_extensions,set_permissions_linux,chmod_folder,chown_group,file_date,unmonitor_deleted_files,media_management_json,(SELECT extensions FROM tv_rejected_extensions) FROM import_policies WHERE media_type=?",[domain(media)]).await?.next().await?.ok_or(Error(StatusCode::SERVICE_UNAVAILABLE,"import_policy_missing"))?;
    let revision: i64 = row.get(0)?;
    let skip: i64 = row.get(1)?;
    let minimum: i64 = row.get(2)?;
    let bytes: Vec<u8> = row.get(3)?;
    let locally_edited: i64 = row.get(4)?;
    let use_hardlinks: i64 = row.get(5)?;
    let import_extra_files: i64 = row.get(6)?;
    let set_permissions_linux: i64 = row.get(8)?;
    let chmod_folder: String = row.get(9)?;
    let chown_group: Option<String> = row.get(10)?;
    let file_date_raw: String = row.get(11)?;
    let unmonitor_deleted_files: i64 = row.get(12)?;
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
    let storage_invalid = || Error(StatusCode::SERVICE_UNAVAILABLE, "import_policy_invalid");
    let chmod_folder = canonical_chmod_folder(&chmod_folder).map_err(|_| storage_invalid())?;
    let chown_group =
        canonical_chown_group(chown_group.as_deref()).map_err(|_| storage_invalid())?;
    let file_date = FileDate::parse(&file_date_raw).map_err(|_| storage_invalid())?;
    let mut media_management: MediaManagement = match row.get::<Option<String>>(13)? {
        Some(raw) => serde_json::from_str(&raw).map_err(|_| storage_invalid())?,
        None => MediaManagement::defaults(media),
    };
    if let MediaManagementScope::Tv {
        user_rejected_extensions,
        ..
    } = &mut media_management.scope
    {
        *user_rejected_extensions = row.get(14)?;
    }
    media_management
        .validate(media)
        .map_err(|_| storage_invalid())?;
    if [
        skip,
        locally_edited,
        use_hardlinks,
        import_extra_files,
        set_permissions_linux,
        unmonitor_deleted_files,
    ]
    .iter()
    .any(|v| !matches!(v, 0 | 1))
        || validate(&input).is_err()
    {
        return Err(storage_invalid());
    }
    Ok(Policy {
        media_type: media,
        revision,
        skip_free_space_check_when_importing: input.skip_free_space_check_when_importing,
        minimum_free_space_mib: minimum,
        download_client_working_folders: canonical_working_folders(
            &input.download_client_working_folders,
        )
        .map_err(|_| storage_invalid())?
        .into(),
        use_hardlinks: input.use_hardlinks,
        import_extra_files: input.import_extra_files,
        extra_file_extensions: input.extra_file_extensions,
        set_permissions_linux: set_permissions_linux == 1,
        chmod_folder,
        chown_group,
        file_date,
        unmonitor_deleted_files: unmonitor_deleted_files == 1,
        media_management,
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
    set_full(c, media, &PolicyUpdate::from(input), local).await
}
impl From<&Update> for PolicyUpdate {
    fn from(input: &Update) -> Self {
        Self {
            revision: input.revision,
            skip_free_space_check_when_importing: input.skip_free_space_check_when_importing,
            minimum_free_space_mib: input.minimum_free_space_mib,
            download_client_working_folders: input.download_client_working_folders.clone(),
            use_hardlinks: input.use_hardlinks,
            import_extra_files: input.import_extra_files,
            extra_file_extensions: input.extra_file_extensions.clone(),
            set_permissions_linux: crate::api::Change::Missing,
            chmod_folder: crate::api::Change::Missing,
            chown_group: crate::api::Change::Missing,
            file_date: crate::api::Change::Missing,
            unmonitor_deleted_files: crate::api::Change::Missing,
            media_management: crate::api::Change::Missing,
        }
    }
}
pub(crate) async fn set_full(
    c: &Connection,
    media: MediaDomain,
    input: &PolicyUpdate,
    local: bool,
) -> Result<Policy> {
    validate_full(media, input)?;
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
    let set_permissions_linux = match input.set_permissions_linux {
        crate::api::Change::Value(v) => v,
        crate::api::Change::Missing => old.set_permissions_linux,
        crate::api::Change::Null => return Err(invalid()),
    };
    let chmod_folder = match &input.chmod_folder {
        crate::api::Change::Value(v) => canonical_chmod_folder(v)?,
        crate::api::Change::Missing => old.chmod_folder,
        crate::api::Change::Null => return Err(invalid()),
    };
    let chown_group = match &input.chown_group {
        crate::api::Change::Value(v) => canonical_chown_group(Some(v))?,
        crate::api::Change::Null => None,
        crate::api::Change::Missing => old.chown_group,
    };
    let unmonitor_deleted_files = match input.unmonitor_deleted_files {
        crate::api::Change::Value(v) => v,
        crate::api::Change::Missing => old.unmonitor_deleted_files,
        crate::api::Change::Null => return Err(invalid()),
    };
    let file_date = match input.file_date {
        crate::api::Change::Value(v) => v,
        crate::api::Change::Missing => old.file_date,
        crate::api::Change::Null => return Err(invalid()),
    };
    let management = match &input.media_management {
        crate::api::Change::Missing => &old.media_management,
        crate::api::Change::Null => return Err(invalid()),
        crate::api::Change::Value(value) => {
            value.validate(media)?;
            value
        }
    };
    if let MediaManagementScope::Tv {
        user_rejected_extensions,
        ..
    } = &management.scope
        && management.scope != old.media_management.scope
    {
        c.execute(
            "UPDATE tv_rejected_extensions SET extensions=? WHERE id=1",
            [user_rejected_extensions.as_str()],
        )
        .await?;
    }
    let management_json = serde_json::to_string(management).map_err(|_| invalid())?;
    let changed=c.execute("UPDATE import_policies SET skip_free_space_check_when_importing=?,minimum_free_space_mib=?,download_client_working_folders=?,use_hardlinks=?,import_extra_files=?,extra_file_extensions=?,set_permissions_linux=?,chmod_folder=?,chown_group=?,file_date=?,unmonitor_deleted_files=?,media_management_json=json_remove(?,'$.scope.user_rejected_extensions'),revision=revision+1,locally_edited=CASE WHEN ? THEN 1 ELSE locally_edited END WHERE media_type=? AND revision=?",params![input.skip_free_space_check_when_importing,input.minimum_free_space_mib,canonical_working_folders(&input.download_client_working_folders)?,input.use_hardlinks,input.import_extra_files,canonical_extra_extensions(&input.extra_file_extensions)?,i64::from(set_permissions_linux),chmod_folder,chown_group,file_date.as_str(),unmonitor_deleted_files,management_json,local,domain(media),input.revision]).await?;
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
    body: std::result::Result<Json<PolicyUpdate>, JsonRejection>,
) -> Result<Json<Policy>> {
    query(&q)?;
    let Json(input) = body.map_err(|_| invalid())?;
    validate_full(media, &input)?;
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        let c = db.connect().await?;
        let tx = c
            .transaction_with_behavior(libsql::TransactionBehavior::Immediate)
            .await?;
        match set_full(&tx, media, &input, true).await {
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
            set_permissions_linux: false,
            chmod_folder: DEFAULT_CHMOD_FOLDER.into(),
            chown_group: None,
            file_date: FileDate::None,
            unmonitor_deleted_files: false,
            media_management: MediaManagement::defaults(MediaDomain::Tv),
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

    #[test]
    fn linux_permissions_and_file_date_validation_are_strict() {
        for (raw, expected) in [
            ("755", Some((0o755, 0o644))),
            ("0755", Some((0o755, 0o644))),
            ("775", Some((0o775, 0o664))),
            ("2775", Some((0o2775, 0o664))),
            ("700", Some((0o700, 0o600))),
            ("000", Some((0o000, 0o000))),
            ("7777", Some((0o7777, 0o666))),
            ("", None),
            ("75", None),
            ("77777", None),
            ("888", None),
            ("rwx", None),
            ("0o755", None),
            (" 755", None),
        ] {
            assert_eq!(
                canonical_chmod_folder(raw).is_ok(),
                expected.is_some(),
                "{raw:?}"
            );
            assert_eq!(parse_chmod_modes(raw), expected, "{raw:?}");
        }
        for (raw, expected) in [
            (None, Ok(None)),
            (Some(""), Ok(None)),
            (Some("media"), Ok(Some("media".into()))),
            (Some("media_group-1.a"), Ok(Some("media_group-1.a".into()))),
            (Some("1000"), Ok(Some("1000".into()))),
            (Some("bad:group"), Err(())),
            (Some("bad/group"), Err(())),
            (Some("-dash"), Err(())),
            (Some(" space"), Err(())),
            (Some("a\0b"), Err(())),
        ] {
            assert_eq!(
                canonical_chown_group(raw).map_err(|_| ()),
                expected,
                "{raw:?}"
            );
        }
        assert!(FileDate::None.allowed_for(MediaDomain::Tv));
        assert!(FileDate::LocalAirDate.allowed_for(MediaDomain::Tv));
        assert!(FileDate::UtcAirDate.allowed_for(MediaDomain::Tv));
        assert!(!FileDate::Cinemas.allowed_for(MediaDomain::Tv));
        assert!(!FileDate::Release.allowed_for(MediaDomain::Tv));
        assert!(FileDate::None.allowed_for(MediaDomain::Movies));
        assert!(FileDate::Cinemas.allowed_for(MediaDomain::Movies));
        assert!(FileDate::Release.allowed_for(MediaDomain::Movies));
        assert!(!FileDate::LocalAirDate.allowed_for(MediaDomain::Movies));
        assert!(!FileDate::UtcAirDate.allowed_for(MediaDomain::Movies));
    }
}
