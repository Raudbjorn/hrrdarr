//! Scoped root declarations and bounded, transient local filesystem observations.
mod routes;
mod status;
use crate::{
    api::{ApiErrorEnvelope, ApiPage, MediaDomain},
    db::Database,
};
use axum::{
    Extension, Json, Router,
    extract::{
        DefaultBodyLimit, Path, Query, State,
        rejection::{JsonRejection, QueryRejection},
    },
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::get,
};
use libsql::params;
pub(crate) use routes::with_route_inventory;
use rustix::fs::{self, Access, AtFlags, FileType, Mode, OFlags};
use serde::{Deserialize, Serialize};
pub use status::SystemStatus;
pub(crate) use status::domain_disks;
use std::{
    collections::HashSet,
    path::Path as FsPath,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::sync::Semaphore;
pub(crate) const BUDGET: Duration = Duration::from_secs(5);
const MAX_ENTRIES: usize = 10_000;
const MAX_RESPONSE: usize = 1024 * 1024;
// ponytail: two blocking observations process-wide; retain permits until actual workers finish.
pub(crate) static OBSERVERS: Semaphore = Semaphore::const_new(2);
#[cfg(test)]
pub(crate) static OBSERVER_TEST_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
#[derive(Debug)]
struct Error(StatusCode, &'static str);
type Result<T> = std::result::Result<T, Error>;
impl IntoResponse for Error {
    fn into_response(self) -> Response {
        (self.0, Json(ApiErrorEnvelope::new(self.1, message(self.1)))).into_response()
    }
}
/// What a person reads. Clients branch on the code, which stays as it was.
fn message(code: &'static str) -> &'static str {
    match code {
        "invalid_root_request" => {
            "Enter an absolute path such as /library/tv. The top-level folder /, relative paths and \"..\" are not allowed."
        }
        "root_registration_busy" => {
            "A library file operation is in progress. Try adding the root folder again when it finishes."
        }
        "root_exists" => "This path is already registered as a root folder.",
        "root_not_found" => "This root folder no longer exists.",
        "root_unavailable_or_not_writable" => {
            "That path could not be confirmed as an accessible, writable directory."
        }
        "root_storage_error" => "Root folders could not be read or saved. Try again.",
        "root_library_limit" => {
            "The library has too many titles to list folders under a root safely."
        }
        "root_response_limit" => "This root folder has too much content to list safely.",
        "root_scan_failed" => "The folder could not be read. Check its permissions and try again.",
        "root_scan_changed" => "The folder changed while it was being read. Try again.",
        "root_non_utf8_name" => {
            "The folder contains a name that is not valid UTF-8. Rename that entry and try again."
        }
        "root_probe_cleanup_failed" => {
            "A temporary write-test file could not be removed. Check the folder's permissions."
        }
        "root_worker_failed" => "The folder check stopped unexpectedly. Try again.",
        "root_id_exhausted" => "No more root folders can be added.",
        "system_status_timeout" => "System status took too long to read. Try again.",
        "system_status_busy" => "System status is already being read. Try again shortly.",
        "system_status_error" => "System status could not be read.",
        _ => code,
    }
}
impl From<libsql::Error> for Error {
    fn from(_: libsql::Error) -> Self {
        Self(StatusCode::INTERNAL_SERVER_ERROR, "root_storage_error")
    }
}
impl From<crate::health::Error> for Error {
    fn from(e: crate::health::Error) -> Self {
        Self(e.0, e.1)
    }
}
fn bad() -> Error {
    Error(StatusCode::BAD_REQUEST, "invalid_root_request")
}
#[derive(Deserialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
pub struct RootInput {
    pub path: String,
}
#[derive(Deserialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
pub struct RootQuery {
    #[ts(optional)]
    pub path: Option<String>,
    #[serde(default = "default_limit")]
    #[ts(as = "Option<u16>", optional)]
    pub limit: u16,
    #[serde(default)]
    #[ts(as = "Option<u32>", optional)]
    pub offset: u32,
}
#[derive(Deserialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
pub struct RootUsageQuery {
    pub path: String,
}
fn default_limit() -> u16 {
    50
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EmptyQuery {}
#[derive(Clone, Serialize, ts_rs::TS)]
#[serde(rename_all = "snake_case")]
pub enum RootObservationStatus {
    Available,
    Inaccessible,
    Timeout,
    Busy,
    Limited,
}
#[derive(Clone, Serialize, ts_rs::TS)]
pub struct UnmappedFolder {
    pub name: String,
    pub path: String,
    pub relative_path: String,
}
#[derive(Clone, Serialize, ts_rs::TS)]
pub struct RootFolder {
    pub id: i64,
    pub media_type: MediaDomain,
    pub path: String,
    pub observation: RootObservationStatus,
    pub accessible: Option<bool>,
    pub writable: Option<bool>,
    pub free_space: Option<u64>,
    pub total_space: Option<u64>,
    pub unmapped_folders: Option<Vec<UnmappedFolder>>,
}
/// What the library already keeps at one path, whether or not it is registered as a root.
#[derive(Serialize, ts_rs::TS)]
pub struct RootUsage {
    pub media_type: MediaDomain,
    pub path: String,
    /// Titles whose folder is this path or below it.
    pub titles: i64,
    /// A title whose own folder is this path or above it.
    pub title_folder: Option<String>,
    /// Another registered root that contains this path or lies below it.
    pub overlapping_root: Option<String>,
    /// Import lists and collections that add titles to this root.
    pub import_lists: Vec<String>,
    pub collections: Vec<String>,
}
impl RootFolder {
    fn unknown(
        id: i64,
        media_type: MediaDomain,
        path: String,
        status: RootObservationStatus,
    ) -> Self {
        Self {
            id,
            media_type,
            path,
            observation: status,
            accessible: None,
            writable: None,
            free_space: None,
            total_space: None,
            unmapped_folders: None,
        }
    }
    fn uncertain(&mut self, status: RootObservationStatus) {
        *self = Self::unknown(self.id, self.media_type, self.path.clone(), status);
    }
}
pub fn router(db: Arc<Database>) -> Router {
    let mut router = Router::new()
        .route("/api/v1/system/status", get(status::read))
        .with_state((db.clone(), Instant::now()));
    for media in [MediaDomain::Tv, MediaDomain::Movies] {
        // Explicit prefixes coexist with the library's /tv/{id} and /movies/{id} routes.
        let prefix = format!("/api/v1/{}/root-folders", domain_name(media));
        router = router.merge(
            Router::new()
                .route(&prefix, get(list).post(create))
                .route(&format!("{prefix}/usage"), get(usage))
                .route(&format!("{prefix}/{{id}}"), get(detail).delete(delete))
                .layer(Extension(media))
                .layer(DefaultBodyLimit::max(8192))
                .with_state(db.clone()),
        );
    }
    router
}
fn domain_name(value: MediaDomain) -> &'static str {
    match value {
        MediaDomain::Tv => "tv",
        MediaDomain::Movies => "movies",
    }
}
fn id(value: &str) -> Result<i64> {
    value
        .parse::<i64>()
        .ok()
        .filter(|v| (1..=9007199254740991).contains(v))
        .ok_or_else(bad)
}
fn bounded<T: Serialize>(value: T) -> Result<Json<T>> {
    if serde_json::to_vec(&value).map_err(|_| bad())?.len() > MAX_RESPONSE {
        return Err(Error(StatusCode::PAYLOAD_TOO_LARGE, "root_response_limit"));
    }
    Ok(Json(value))
}
async fn mapped(db: &Database, media: MediaDomain) -> Result<HashSet<String>> {
    let c = db
        .connect()
        .await
        .map_err(|_| Error(StatusCode::INTERNAL_SERVER_ERROR, "root_storage_error"))?;
    let table = if media == MediaDomain::Tv {
        "series"
    } else {
        "movies"
    };
    let mut rows = c
        .query(&format!("SELECT path FROM {table} LIMIT 10001"), ())
        .await?;
    let mut paths = HashSet::new();
    let mut count = 0;
    while let Some(row) = rows.next().await? {
        if count >= MAX_ENTRIES {
            return Err(Error(StatusCode::SERVICE_UNAVAILABLE, "root_library_limit"));
        }
        count += 1;
        let path = row.get::<String>(0)?;
        paths.insert(crate::library::normalized_path(&path).unwrap_or(path));
    }
    Ok(paths)
}
fn space(fd: &std::fs::File) -> (Option<u64>, Option<u64>) {
    let Ok(stat) = fs::fstatvfs(fd) else {
        return (None, None);
    };
    let bytes = |blocks: u64| {
        blocks
            .checked_mul(stat.f_frsize)
            .filter(|v| *v <= 9007199254740991)
    };
    (bytes(stat.f_bavail), bytes(stat.f_blocks))
}

fn observe_one(
    root: &mut RootFolder,
    mapped: &HashSet<String>,
    deadline: Instant,
    probe: bool,
) -> Result<()> {
    if Instant::now() >= deadline {
        root.uncertain(RootObservationStatus::Timeout);
        return Ok(());
    }
    let Some(fd) = crate::import::root_directory(FsPath::new(&root.path)) else {
        root.observation = RootObservationStatus::Inaccessible;
        root.accessible = Some(false);
        return Ok(());
    };
    root.accessible = Some(true);
    root.observation = RootObservationStatus::Available;
    root.writable = Some(
        fs::accessat(
            &fd,
            ".",
            Access::WRITE_OK | Access::EXEC_OK,
            AtFlags::EACCESS,
        )
        .is_ok(),
    );
    if probe {
        let name = format!(".hrrdarr-root-check-{}", uuid::Uuid::new_v4());
        let file = fs::openat(
            &fd,
            name.as_str(),
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::RUSR | Mode::WUSR,
        );
        match file {
            Ok(file) => {
                drop(file);
                fs::unlinkat(&fd, name.as_str(), AtFlags::empty()).map_err(|_| {
                    Error(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "root_probe_cleanup_failed",
                    )
                })?;
                root.writable = Some(true);
            }
            Err(_) => {
                root.writable = Some(false);
                return Ok(());
            }
        }
    }
    (root.free_space, root.total_space) = space(&fd);
    let entries = fs::Dir::read_from(&fd)
        .map_err(|_| Error(StatusCode::SERVICE_UNAVAILABLE, "root_scan_failed"))?;
    let mut unmapped = Vec::new();
    let mut bytes = 0;
    for (count, entry) in entries.enumerate() {
        if count >= MAX_ENTRIES || bytes >= MAX_RESPONSE / 2 {
            root.observation = RootObservationStatus::Limited;
            return Ok(());
        }
        if Instant::now() >= deadline {
            root.uncertain(RootObservationStatus::Timeout);
            return Ok(());
        }
        let entry =
            entry.map_err(|_| Error(StatusCode::SERVICE_UNAVAILABLE, "root_scan_failed"))?;
        let name = entry
            .file_name()
            .to_str()
            .map_err(|_| Error(StatusCode::SERVICE_UNAVAILABLE, "root_non_utf8_name"))?;
        if name == "." || name == ".." {
            continue;
        }
        let lower = name.to_lowercase();
        if [
            "$recycle.bin",
            "system volume information",
            "recycler",
            "lost+found",
            ".appledb",
            ".appledesktop",
            ".appledouble",
            "@eadir",
            ".grab",
        ]
        .contains(&lower.as_str())
            || (root.media_type == MediaDomain::Movies && name.starts_with('.'))
        {
            continue;
        }
        // statat handles filesystems with unknown d_type without following child symlinks.
        let stat = fs::statat(&fd, entry.file_name(), AtFlags::SYMLINK_NOFOLLOW)
            .map_err(|_| Error(StatusCode::SERVICE_UNAVAILABLE, "root_scan_changed"))?;
        if FileType::from_raw_mode(stat.st_mode) != FileType::Directory {
            continue;
        }
        let path = format!("{}/{name}", root.path);
        if !mapped.contains(&path) {
            bytes += path.len() + name.len() * 2 + 64;
            unmapped.push(UnmappedFolder {
                name: name.into(),
                path,
                relative_path: name.into(),
            });
        }
    }
    unmapped.sort_by(|a, b| {
        a.name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then(a.name.cmp(&b.name))
    });
    root.unmapped_folders = Some(unmapped);
    Ok(())
}
async fn observe(
    mut roots: Vec<RootFolder>,
    mapped: HashSet<String>,
    probe: bool,
) -> Result<Vec<RootFolder>> {
    // Keep completed scans even if another filesystem blocks past the shared deadline.
    let deadline = Instant::now() + BUDGET;
    let mapped = Arc::new(mapped);
    let mut jobs = tokio::task::JoinSet::new();
    let mut next = 0;
    loop {
        while next < roots.len() && Instant::now() < deadline {
            let Ok(permit) = OBSERVERS.try_acquire() else {
                break;
            };
            let index = next;
            next += 1;
            let mut root = roots[index].clone();
            roots[index].observation = RootObservationStatus::Timeout;
            let mapped = mapped.clone();
            jobs.spawn_blocking(move || {
                let _permit = permit;
                let result = observe_one(&mut root, &mapped, deadline, probe);
                (index, root, result)
            });
        }
        let Ok(Some(job)) = tokio::time::timeout_at(deadline.into(), jobs.join_next()).await else {
            break;
        };
        let (index, mut root, result) =
            job.map_err(|_| Error(StatusCode::INTERNAL_SERVER_ERROR, "root_worker_failed"))?;
        if let Err(error) = result {
            if probe {
                return Err(error);
            }
            root.uncertain(RootObservationStatus::Inaccessible);
        }
        roots[index] = root;
    }
    Ok(roots)
}
async fn list(
    State(db): State<Arc<Database>>,
    Extension(media): Extension<MediaDomain>,
    query: std::result::Result<Query<RootQuery>, QueryRejection>,
) -> Result<Json<ApiPage<RootFolder>>> {
    let q = query.map_err(|_| bad())?.0;
    let path = q
        .path
        .as_deref()
        .map(|p| crate::library::normalized_path(p).ok_or_else(bad))
        .transpose()?;
    if !(1..=100).contains(&q.limit) {
        return Err(bad());
    }
    let c = db
        .connect()
        .await
        .map_err(|_| Error(StatusCode::INTERNAL_SERVER_ERROR, "root_storage_error"))?;
    let tx = c.transaction().await?;
    let total = tx
        .query(
            "SELECT count(*) FROM root_folders WHERE media_type=?1 AND (?2 IS NULL OR path=?2)",
            params![domain_name(media), path.clone()],
        )
        .await?
        .next()
        .await?
        .ok_or_else(bad)?
        .get(0)?;
    let mut rows = tx
        .query(
            "SELECT id,path FROM root_folders WHERE media_type=?1 AND (?2 IS NULL OR path=?2) ORDER BY id LIMIT ?3 OFFSET ?4",
            params![domain_name(media),path,i64::from(q.limit), i64::from(q.offset)],
        )
        .await?;
    let mut roots = Vec::new();
    while let Some(row) = rows.next().await? {
        roots.push(RootFolder::unknown(
            row.get(0)?,
            media,
            row.get(1)?,
            RootObservationStatus::Busy,
        ));
    }
    drop(rows);
    tx.commit().await?;
    let roots = observe(roots, mapped(&db, media).await?, false).await?;
    bounded(ApiPage {
        items: roots,
        total,
        limit: q.limit,
        offset: q.offset,
    })
}
fn contains(outer: &str, inner: &str) -> bool {
    inner
        .strip_prefix(outer)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}
async fn names(
    tx: &libsql::Transaction,
    sql: &str,
    media: MediaDomain,
    path: &str,
) -> Result<Vec<String>> {
    let mut rows = tx.query(sql, params![domain_name(media), path]).await?;
    let mut found = Vec::new();
    while let Some(row) = rows.next().await? {
        found.push(row.get(0)?);
    }
    Ok(found)
}
/// Reads the database only. Paths compare as text, like library ownership does.
async fn usage(
    State(db): State<Arc<Database>>,
    Extension(media): Extension<MediaDomain>,
    query: std::result::Result<Query<RootUsageQuery>, QueryRejection>,
) -> Result<Json<RootUsage>> {
    let path =
        crate::library::normalized_path(&query.map_err(|_| bad())?.0.path).ok_or_else(bad)?;
    let c = db
        .connect()
        .await
        .map_err(|_| Error(StatusCode::INTERNAL_SERVER_ERROR, "root_storage_error"))?;
    let tx = c.transaction().await?;
    let titled = if media == MediaDomain::Tv {
        "SELECT title,path FROM series LIMIT 10001"
    } else {
        "SELECT m.title,f.path FROM movies f JOIN movie_metadata m ON m.id=f.metadata_id LIMIT 10001"
    };
    let mut rows = tx.query(titled, ()).await?;
    let (mut read, mut titles, mut title_folder) = (0, 0, None);
    while let Some(row) = rows.next().await? {
        if read >= MAX_ENTRIES {
            return Err(Error(StatusCode::SERVICE_UNAVAILABLE, "root_library_limit"));
        }
        read += 1;
        let stored = row.get::<String>(1)?;
        let folder = crate::library::normalized_path(&stored).unwrap_or(stored);
        titles += i64::from(contains(&path, &folder));
        if title_folder.is_none() && contains(&folder, &path) {
            title_folder = Some(row.get(0)?);
        }
    }
    drop(rows);
    let overlapping_root = names(
        &tx,
        "SELECT path FROM root_folders WHERE media_type=?1 AND path<>?2 ORDER BY id",
        media,
        &path,
    )
    .await?
    .into_iter()
    .find(|root| contains(root, &path) || contains(&path, root));
    let import_lists = names(
        &tx,
        "SELECT l.name FROM import_lists l JOIN root_folders r ON r.id=l.root_folder_id AND r.media_type=l.media_type WHERE r.media_type=?1 AND r.path=?2 ORDER BY l.name,l.id",
        media,
        &path,
    )
    .await?;
    let collections = names(
        &tx,
        "SELECT m.title FROM movie_collection_settings s JOIN movie_collections m ON m.id=s.collection_id JOIN root_folders r ON r.id=s.root_folder_id WHERE r.media_type=?1 AND r.path=?2 ORDER BY m.title,m.id",
        media,
        &path,
    )
    .await?;
    tx.commit().await?;
    bounded(RootUsage {
        media_type: media,
        path,
        titles,
        title_folder,
        overlapping_root,
        import_lists,
        collections,
    })
}
async fn read(db: &Database, media: MediaDomain, id: i64) -> Result<RootFolder> {
    let c = db
        .connect()
        .await
        .map_err(|_| Error(StatusCode::INTERNAL_SERVER_ERROR, "root_storage_error"))?;
    let row = c
        .query(
            "SELECT path FROM root_folders WHERE media_type=? AND id=?",
            params![domain_name(media), id],
        )
        .await?
        .next()
        .await?
        .ok_or(Error(StatusCode::NOT_FOUND, "root_not_found"))?;
    Ok(RootFolder::unknown(
        id,
        media,
        row.get(0)?,
        RootObservationStatus::Busy,
    ))
}
async fn detail(
    State(db): State<Arc<Database>>,
    Extension(media): Extension<MediaDomain>,
    Path(key): Path<String>,
    q: std::result::Result<Query<EmptyQuery>, QueryRejection>,
) -> Result<Json<RootFolder>> {
    q.map_err(|_| bad())?;
    let root = read(&db, media, id(&key)?).await?;
    let mut roots = observe(vec![root], mapped(&db, media).await?, false).await?;
    bounded(roots.remove(0))
}
/// The unpaged client interface must fail rather than silently drop later roots.
/// Use the same read-only observation and size limits as the native handlers.
pub(crate) async fn observed_roots(
    db: Arc<Database>,
    media: MediaDomain,
    key: Option<i32>,
) -> std::result::Result<Vec<RootFolder>, axum::response::Response> {
    if let Some(id) = key {
        let Json(root) = detail(
            State(db),
            Extension(media),
            Path(id.to_string()),
            Ok(Query(EmptyQuery {})),
        )
        .await
        .map_err(axum::response::IntoResponse::into_response)?;
        return Ok(vec![root]);
    }
    let Json(page) = list(
        State(db),
        Extension(media),
        Ok(Query(RootQuery {
            path: None,
            limit: 100,
            offset: 0,
        })),
    )
    .await
    .map_err(axum::response::IntoResponse::into_response)?;
    if page.total != page.items.len() as i64 {
        return Err(axum::response::IntoResponse::into_response(
            StatusCode::SERVICE_UNAVAILABLE,
        ));
    }
    Ok(page.items)
}
async fn create(
    State(db): State<Arc<Database>>,
    Extension(media): Extension<MediaDomain>,
    q: std::result::Result<Query<EmptyQuery>, QueryRejection>,
    input: std::result::Result<Json<RootInput>, JsonRejection>,
) -> Result<(StatusCode, Json<RootFolder>)> {
    q.map_err(|_| bad())?;
    let input = input.map_err(|_| bad())?.0;
    insert(&db, media, input, i64::MAX).await
}
async fn insert(
    db: &Arc<Database>,
    media: MediaDomain,
    input: RootInput,
    maximum_id: i64,
) -> Result<(StatusCode, Json<RootFolder>)> {
    let path = crate::library::normalized_path(&input.path).ok_or_else(bad)?;
    let mut roots = observe(
        vec![RootFolder::unknown(
            0,
            media,
            path.clone(),
            RootObservationStatus::Busy,
        )],
        mapped(db, media).await?,
        true,
    )
    .await?;
    let mut root = roots.remove(0);
    if root.accessible != Some(true) || root.writable != Some(true) {
        return Err(Error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "root_unavailable_or_not_writable",
        ));
    }
    let c = db
        .connect()
        .await
        .map_err(|_| Error(StatusCode::INTERNAL_SERVER_ERROR, "root_storage_error"))?;
    // A sidecar writer relies on sole folder ownership from planning through publication.
    let _guard = crate::import::acquire_resume_guard(db)
        .map_err(|_| Error(StatusCode::CONFLICT, "root_registration_busy"))?;
    let tx = c
        .transaction_with_behavior(libsql::TransactionBehavior::Immediate)
        .await?;
    let changed=tx.execute("INSERT INTO root_folders(media_type,path) VALUES(?,?) ON CONFLICT(media_type,path) DO NOTHING",params![domain_name(media),path]).await?;
    if changed == 0 {
        tx.rollback().await?;
        return Err(Error(StatusCode::CONFLICT, "root_exists"));
    }
    root.id = tx.last_insert_rowid();
    if root.id > maximum_id {
        tx.rollback().await?;
        return Err(Error(StatusCode::CONFLICT, "root_id_exhausted"));
    }
    let response = match bounded(root) {
        Ok(response) => response,
        Err(error) => {
            tx.rollback().await?;
            return Err(error);
        }
    };
    crate::health::download_roots_changed(&tx, None).await?;
    crate::health::library_roots_changed(&tx, media).await?;
    tx.commit().await?;
    Ok((StatusCode::CREATED, response))
}
pub(crate) async fn add_for_client(
    db: &Arc<Database>,
    media: MediaDomain,
    input: RootInput,
) -> std::result::Result<RootFolder, axum::response::Response> {
    insert(db, media, input, i64::from(i32::MAX))
        .await
        .map(|(_, Json(root))| root)
        .map_err(axum::response::IntoResponse::into_response)
}
pub(crate) async fn remove_for_client(
    db: Arc<Database>,
    media: MediaDomain,
    key: i32,
) -> std::result::Result<(), axum::response::Response> {
    delete(
        State(db),
        Extension(media),
        Path(key.to_string()),
        Ok(Query(EmptyQuery {})),
    )
    .await
    .map(|_| ())
    .map_err(axum::response::IntoResponse::into_response)
}
async fn delete(
    State(db): State<Arc<Database>>,
    Extension(media): Extension<MediaDomain>,
    Path(key): Path<String>,
    q: std::result::Result<Query<EmptyQuery>, QueryRejection>,
) -> Result<StatusCode> {
    q.map_err(|_| bad())?;
    let key = id(&key)?;
    let c = db
        .connect()
        .await
        .map_err(|_| Error(StatusCode::INTERNAL_SERVER_ERROR, "root_storage_error"))?;
    let tx = c
        .transaction_with_behavior(libsql::TransactionBehavior::Immediate)
        .await?;
    // Collection defaults are policy, not library contents: deleting their root
    // disables the policy instead of blocking on the RESTRICT reference.
    tx.execute(
        "UPDATE movie_collection_settings SET root_folder_id=NULL,monitored=0,settings_revision=settings_revision+1 WHERE root_folder_id=?",
        [key],
    )
    .await?;
    if tx
        .execute(
            "DELETE FROM root_folders WHERE media_type=? AND id=?",
            params![domain_name(media), key],
        )
        .await?
        == 0
    {
        return Err(Error(StatusCode::NOT_FOUND, "root_not_found"));
    }
    crate::health::download_roots_changed(&tx, None).await?;
    crate::health::library_roots_changed(&tx, media).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::*;
    struct Cleanup(std::path::PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            std::fs::remove_dir_all(&self.0).unwrap()
        }
    }

    #[tokio::test]
    async fn registration_respects_sidecar_permit() {
        let _test_guard = OBSERVER_TEST_LOCK.lock().await;
        let dir = std::env::temp_dir().join(format!("hrrdarr-root-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&dir).unwrap();
        let _cleanup = Cleanup(dir.clone());
        let db = Arc::new(Database::open_local(dir.join("library.db")).await.unwrap());
        let input = || RootInput {
            path: dir.to_str().unwrap().into(),
        };
        let permit = crate::import::acquire_resume_guard(&db).unwrap();
        assert!(matches!(
            insert(&db, MediaDomain::Tv, input(), i64::MAX).await,
            Err(Error(StatusCode::CONFLICT, "root_registration_busy"))
        ));
        assert!(
            add_for_client(&db, MediaDomain::Movies, input())
                .await
                .is_err_and(|refusal| refusal.status() == StatusCode::CONFLICT)
        );
        drop(permit);
        // Both retries must create a new root, proving neither busy request committed.
        assert!(
            insert(&db, MediaDomain::Tv, input(), i64::MAX)
                .await
                .is_ok()
        );
        assert!(
            add_for_client(&db, MediaDomain::Movies, input())
                .await
                .is_ok()
        );
    }

    #[tokio::test]
    async fn observation_limits_and_busy_are_not_empty_successes() {
        let _test_guard = OBSERVER_TEST_LOCK.lock().await;
        let path =
            std::env::temp_dir().join(format!("hrrdarr-root-bounds-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&path).unwrap();
        let _cleanup = Cleanup(path.clone());
        let root = RootFolder::unknown(
            1,
            MediaDomain::Tv,
            path.to_str().unwrap().into(),
            RootObservationStatus::Busy,
        );
        let permit1 = OBSERVERS.try_acquire().unwrap();
        let permit2 = OBSERVERS.try_acquire().unwrap();
        let result = observe(vec![root.clone()], HashSet::new(), false)
            .await
            .unwrap();
        assert!(matches!(result[0].observation, RootObservationStatus::Busy));
        assert!(result[0].accessible.is_none() && result[0].unmapped_folders.is_none());
        drop(permit1);
        drop(permit2);
        let mut expired = root.clone();
        observe_one(&mut expired, &HashSet::new(), Instant::now(), false).unwrap();
        assert!(matches!(
            expired.observation,
            RootObservationStatus::Timeout
        ));
        assert!(expired.accessible.is_none() && expired.unmapped_folders.is_none());
        for n in 0..=MAX_ENTRIES {
            std::fs::File::create(path.join(format!("file-{n}"))).unwrap();
        }
        let mut capped = root;
        observe_one(&mut capped, &HashSet::new(), Instant::now() + BUDGET, false).unwrap();
        assert!(matches!(capped.observation, RootObservationStatus::Limited));
        assert!(capped.unmapped_folders.is_none());
        // Legacy paths can collapse to one normalized key; count source rows, not set entries.
        let db = Database::open_local(path.join("mapping.db")).await.unwrap();
        let c = db.connect().await.unwrap();
        let mut sql = String::from("BEGIN;");
        for n in 0..=MAX_ENTRIES {
            let mut alias = String::new();
            for bit in 0..14 {
                alias.push('/');
                if n & (1 << bit) != 0 {
                    alias.push('/')
                }
                alias.push('a');
            }
            sql.push_str(&format!(
                "INSERT INTO series(title,path) VALUES('Legacy','{alias}');"
            ));
        }
        sql.push_str("COMMIT;");
        c.execute_batch(&sql).await.unwrap();
        assert!(matches!(
            mapped(&db, MediaDomain::Tv).await,
            Err(Error(StatusCode::SERVICE_UNAVAILABLE, "root_library_limit"))
        ));
    }
}

pub(crate) async fn insufficient_space(path: String, size: u64, reserve: u64) -> bool {
    observe_path(move || {
        let path = FsPath::new(&path);
        // A new title may not have a directory yet. Unknown capacity is not
        // evidence of a shortage; import checks again before writing.
        crate::import::root_directory(path)
            .or_else(|| path.parent().and_then(crate::import::root_directory))
            .and_then(|fd| space(&fd).0)
            .is_some_and(|free| free <= size || free - size < reserve)
    })
    .await
}

/// Existence-only check shares the bounded worker pool; no write probe or enumeration.
pub(crate) async fn existing_directory(path: String) -> bool {
    observe_path(move || crate::import::root_directory(FsPath::new(&path)).is_some()).await
}

pub(crate) async fn observe_path(check: impl FnOnce() -> bool + Send + 'static) -> bool {
    let Ok(permit) = OBSERVERS.try_acquire() else {
        return false;
    };
    let worker = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        check()
    });
    matches!(tokio::time::timeout(BUDGET, worker).await, Ok(Ok(true)))
}
