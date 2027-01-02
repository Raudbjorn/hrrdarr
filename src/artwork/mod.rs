//! Artwork for movies, series, collections and people, including titles outside the library.
//!
//! Metadata refresh records provider image URLs per owner ([`record_sources`]). A request names
//! only a provider identity and a cover type, never a URL or path: the service serves local
//! title-folder artwork first (movies and series), then a validated cached copy of the recorded
//! source, downloading it at most once per key at a time into a private directory beside the
//! database. Downloads use HTTPS to allowlisted provider hosts only ([`fetch::ALLOWED_HOSTS`]).
mod fetch;
mod registry;
mod store;

pub use fetch::{ALLOWED_HOSTS, admit};
pub(crate) use registry::record_tv_sources;
#[doc(hidden)]
pub use registry::retire_orphans;
pub use registry::{ORPHAN_RETENTION_SECONDS, record_sources};

pub(crate) fn raster_source(raw: &str) -> Option<String> {
    admit(raw)
        .filter(|url| !fetch::is_svg(url))
        .map(String::from)
}

use crate::{api::MediaDomain, db::Database, library::covers};
use axum::{
    Json, Router,
    extract::{Path, RawQuery, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::get,
};
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{Arc, Mutex, PoisonError},
    time::{Duration, Instant},
};
use tokio::sync::Semaphore;

/// Suffix of the cache directory beside the database file, e.g. `hrrdarr.db-artwork-cache`.
/// Naming it after the database keeps two databases in one directory from sharing, and
/// purging, each other's files.
pub const CACHE_DIRECTORY_SUFFIX: &str = "-artwork-cache";
const MAX_PROVIDER_ID: i64 = 9_007_199_254_740_991;
/// Concurrent remote downloads across all keys.
const MAX_CONCURRENT_FETCHES: usize = 4;
/// Longest wait for a download slot before answering busy.
const FETCH_QUEUE_WAIT: Duration = Duration::from_secs(10);
/// Concurrent cache file reads; each holds up to one image in memory.
const MAX_CONCURRENT_READS: usize = 16;
const READ_BUDGET: Duration = Duration::from_secs(10);
/// Browser cache lifetime for a cached remote image; its ETag (content digest) revalidates it.
const CLIENT_MAX_AGE_SECONDS: u32 = 600;
/// Idle single-flight slots kept before pruning unused ones.
const MAX_IDLE_FLIGHTS: usize = 1024;
/// After a failed download, requests for the same key and URL answer at once instead of
/// waiting on the provider again, for this long.
const FAILURE_COOLDOWN: Duration = Duration::from_secs(5 * 60);
/// Remembered failures; the oldest is forgotten first when full.
const MAX_REMEMBERED_FAILURES: usize = 4096;
/// Retired cache files removed per housekeeping pass.
pub const PURGE_BATCH: i64 = 256;
/// Cache files inspected per pass for files without a row; later passes continue after them.
const STRAY_SCAN_LIMIT: usize = 10_000;
/// A file without a row younger than this may belong to an uncommitted download.
const STRAY_AGE: Duration = Duration::from_secs(60 * 60);
/// Cache directories whose stray-scan position is remembered (one per database in practice);
/// beyond this the positions are dropped, which only restarts those scans.
const MAX_STRAY_CURSORS: usize = 64;

/// Where each cache directory's next stray scan continues.
static STRAY_CURSORS: Mutex<std::collections::BTreeMap<PathBuf, String>> =
    Mutex::new(std::collections::BTreeMap::new());
/// Where each cache directory's next corrupt-cover audit continues.
static AUDIT_CURSORS: Mutex<std::collections::BTreeMap<PathBuf, i64>> =
    Mutex::new(std::collections::BTreeMap::new());

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ArtworkDomain {
    Movie,
    Series,
    Collection,
    Person,
}
impl ArtworkDomain {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Movie => "movie",
            Self::Series => "series",
            Self::Collection => "collection",
            Self::Person => "person",
        }
    }
    pub fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "movie" => Self::Movie,
            "series" => Self::Series,
            "collection" => Self::Collection,
            "person" => Self::Person,
            _ => return None,
        })
    }
}

/// A provider identity: TMDb for movies, collections and people, TVDB for series.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ArtworkOwner {
    domain: ArtworkDomain,
    id: i64,
}
impl ArtworkOwner {
    /// `None` unless `id` is a positive provider identity.
    pub fn new(domain: ArtworkDomain, id: i64) -> Option<Self> {
        (1..=MAX_PROVIDER_ID)
            .contains(&id)
            .then_some(Self { domain, id })
    }
    pub fn movie(tmdb_id: i64) -> Option<Self> {
        Self::new(ArtworkDomain::Movie, tmdb_id)
    }
    pub fn series(tvdb_id: i64) -> Option<Self> {
        Self::new(ArtworkDomain::Series, tvdb_id)
    }
    pub fn collection(tmdb_id: i64) -> Option<Self> {
        Self::new(ArtworkDomain::Collection, tmdb_id)
    }
    pub fn person(tmdb_id: i64) -> Option<Self> {
        Self::new(ArtworkDomain::Person, tmdb_id)
    }
    pub fn domain(self) -> ArtworkDomain {
        self.domain
    }
    pub fn id(self) -> i64 {
        self.id
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum CoverType {
    Poster,
    Fanart,
    Banner,
    Logo,
    Clearlogo,
    Landscape,
    Headshot,
}
impl CoverType {
    pub const ALL: [Self; 7] = [
        Self::Poster,
        Self::Fanart,
        Self::Banner,
        Self::Logo,
        Self::Clearlogo,
        Self::Landscape,
        Self::Headshot,
    ];
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Poster => "poster",
            Self::Fanart => "fanart",
            Self::Banner => "banner",
            Self::Logo => "logo",
            Self::Clearlogo => "clearlogo",
            Self::Landscape => "landscape",
            Self::Headshot => "headshot",
        }
    }
    /// Provider documents spell cover types in any case ("Poster", "poster").
    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|cover| cover.as_str().eq_ignore_ascii_case(value))
    }
    /// People have only headshots; titles and collections never do.
    pub fn allowed_for(self, domain: ArtworkDomain) -> bool {
        (domain == ArtworkDomain::Person) == (self == Self::Headshot)
    }
    /// Provider `(coverType, url)` pairs as recordable sources; unknown cover types are dropped.
    pub fn sources<'a>(pairs: impl IntoIterator<Item = (&'a str, &'a str)>) -> Vec<(Self, String)> {
        pairs
            .into_iter()
            .filter_map(|(cover, url)| Some((Self::parse(cover)?, url.to_owned())))
            .collect()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Failure {
    Missing,
    /// No local storage, a full read or download queue, or a storage error.
    Unavailable,
    /// The provider could not supply a valid image and nothing cached can stand in.
    Upstream,
    /// Local title-folder semantics, unchanged from the per-title routes.
    TooLarge,
    Changed,
}
impl From<libsql::Error> for Failure {
    fn from(_: libsql::Error) -> Self {
        Self::Unavailable
    }
}
impl From<covers::Failure> for Failure {
    fn from(failure: covers::Failure) -> Self {
        match failure {
            covers::Failure::Missing => Self::Missing,
            covers::Failure::Unavailable => Self::Unavailable,
            covers::Failure::Changed => Self::Changed,
            covers::Failure::TooLarge => Self::TooLarge,
        }
    }
}
impl Failure {
    pub(crate) fn status(self) -> StatusCode {
        match self {
            Self::Missing => StatusCode::NOT_FOUND,
            Self::Unavailable => StatusCode::SERVICE_UNAVAILABLE,
            Self::Upstream => StatusCode::BAD_GATEWAY,
            Self::TooLarge => StatusCode::PAYLOAD_TOO_LARGE,
            Self::Changed => StatusCode::CONFLICT,
        }
    }
    fn envelope(self) -> (&'static str, &'static str) {
        match self {
            Self::Missing => ("artwork_missing", "Artwork is not available"),
            Self::Unavailable => ("artwork_unavailable", "Cannot read artwork at this time"),
            Self::Upstream => (
                "artwork_upstream_failed",
                "The artwork provider did not return a valid image",
            ),
            Self::TooLarge => ("artwork_too_large", "Artwork exceeds 8 MiB"),
            Self::Changed => ("artwork_changed", "Artwork changed during this read"),
        }
    }
}
impl IntoResponse for Failure {
    fn into_response(self) -> Response {
        let (code, message) = self.envelope();
        (
            self.status(),
            [(header::CACHE_CONTROL, "private, no-store")],
            Json(crate::api::ApiErrorEnvelope::new(code, message)),
        )
            .into_response()
    }
}

pub(crate) enum Origin {
    /// Title-folder companion: re-read on every request, as on the per-title routes.
    Local,
    /// Cached provider copy, identified by its content digest.
    Remote { sha256: String },
}
pub(crate) struct Image {
    pub(crate) mime: &'static str,
    pub(crate) bytes: Vec<u8>,
    pub(crate) origin: Origin,
}
impl Image {
    /// Serves the image, or `304` when `request` already holds this remote copy.
    pub(crate) fn respond(self, request: &HeaderMap) -> Response {
        let mut response = match &self.origin {
            Origin::Local => (
                [
                    (header::CONTENT_TYPE, self.mime.to_owned()),
                    (header::CACHE_CONTROL, "private, no-store".to_owned()),
                ],
                self.bytes,
            )
                .into_response(),
            Origin::Remote { sha256 } => {
                let etag = format!("\"{}\"", &sha256[..32.min(sha256.len())]);
                let cache = format!("private, max-age={CLIENT_MAX_AGE_SECONDS}");
                let matched = request
                    .get(header::IF_NONE_MATCH)
                    .and_then(|v| v.to_str().ok())
                    .is_some_and(|v| v.split(',').any(|tag| tag.trim() == etag));
                if matched {
                    (
                        StatusCode::NOT_MODIFIED,
                        [(header::ETAG, etag), (header::CACHE_CONTROL, cache)],
                    )
                        .into_response()
                } else {
                    (
                        [
                            (header::CONTENT_TYPE, self.mime.to_owned()),
                            (header::ETAG, etag),
                            (header::CACHE_CONTROL, cache),
                        ],
                        self.bytes,
                    )
                        .into_response()
                }
            }
        };
        response.headers_mut().insert(
            header::X_CONTENT_TYPE_OPTIONS,
            header::HeaderValue::from_static("nosniff"),
        );
        response
    }
}

type Key = (ArtworkOwner, CoverType);
/// The original's digest and the domain, whose size and format the copy has.
type ThumbnailKey = (String, ArtworkDomain);

/// The original of a domain's thumbnail and the box it fits in: twice its size on screen.
fn thumbnail_of(domain: ArtworkDomain) -> (CoverType, u32, u32) {
    match domain {
        ArtworkDomain::Collection => (CoverType::Poster, 64, 96),
        ArtworkDomain::Person => (CoverType::Headshot, 128, 192),
        ArtworkDomain::Movie | ArtworkDomain::Series => (CoverType::Poster, 192, 288),
    }
}

/// `work`, or `None` once `deadline` passes first.
async fn by<T>(
    deadline: Option<tokio::time::Instant>,
    work: impl std::future::Future<Output = T>,
) -> Option<T> {
    match deadline {
        Some(at) => tokio::time::timeout_at(at, work).await.ok(),
        None => Some(work.await),
    }
}

/// Per-key single flight: concurrent requests for one image wait for the first download
/// instead of starting their own.
#[derive(Default)]
struct Flights(Mutex<HashMap<Key, Arc<tokio::sync::Mutex<()>>>>);
struct Flight<'a> {
    flights: &'a Flights,
    key: Key,
    _guard: tokio::sync::OwnedMutexGuard<()>,
}
impl Flights {
    async fn enter(&self, key: Key) -> Flight<'_> {
        let slot = {
            let mut map = self.0.lock().unwrap_or_else(PoisonError::into_inner);
            if map.len() > MAX_IDLE_FLIGHTS {
                // A cancelled waiter can leave an idle slot behind; drop every unused one.
                map.retain(|_, slot| Arc::strong_count(slot) > 1);
            }
            map.entry(key).or_default().clone()
        };
        Flight {
            flights: self,
            key,
            _guard: slot.lock_owned().await,
        }
    }
}
impl Drop for Flight<'_> {
    fn drop(&mut self) {
        let mut map = self
            .flights
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        // The map and this guard hold the only references: nobody else waits on the key.
        if map
            .get(&self.key)
            .is_some_and(|slot| Arc::strong_count(slot) <= 2)
        {
            map.remove(&self.key);
        }
    }
}

/// Recent download failures per key. An entry applies only to the URL that failed, so a refresh
/// that records a different URL is tried at once; a successful fetch forgets it.
#[derive(Default)]
struct Failures(Mutex<HashMap<Key, (String, Instant)>>);
impl Failures {
    fn cooling(&self, key: Key, url: &str, now: Instant) -> bool {
        let map = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        map.get(&key).is_some_and(|(failed, at)| {
            failed == url && now.saturating_duration_since(*at) < FAILURE_COOLDOWN
        })
    }
    fn remember(&self, key: Key, url: &str, now: Instant) {
        let mut map = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if map.len() >= MAX_REMEMBERED_FAILURES && !map.contains_key(&key) {
            map.retain(|_, (_, at)| now.saturating_duration_since(*at) < FAILURE_COOLDOWN);
            if map.len() >= MAX_REMEMBERED_FAILURES
                && let Some(oldest) = map.iter().min_by_key(|(_, (_, at))| *at).map(|(k, _)| *k)
            {
                map.remove(&oldest);
            }
        }
        map.insert(key, (url.to_owned(), now));
    }
    fn forget(&self, key: Key) {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&key);
    }
}

pub struct Service {
    db: Arc<Database>,
    cache: Option<PathBuf>,
    fetcher: fetch::Fetcher,
    fetches: Semaphore,
    reads: Arc<Semaphore>,
    thumbnails: Mutex<std::collections::VecDeque<(ThumbnailKey, Vec<u8>)>>,
    thumbnail_slots: Arc<Semaphore>,
    flights: Flights,
    failures: Failures,
}

#[derive(Debug)]
pub struct ServiceError;
impl std::fmt::Display for ServiceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("artwork HTTP transport initialization failed")
    }
}
impl std::error::Error for ServiceError {}

/// The private cache directory, only for a locally owned database. It sits beside the database
/// file and is named after it, so each database owns its directory outright.
pub fn cache_dir(db: &Database) -> Option<PathBuf> {
    if !db.permits_local_imports() {
        return None;
    }
    let path = db.local_path()?;
    let mut name = path.file_name()?.to_os_string();
    name.push(CACHE_DIRECTORY_SUFFIX);
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(std::path::Path::new("."));
    std::path::absolute(parent).ok().map(|p| p.join(name))
}

impl Service {
    /// Production policy: HTTPS to [`ALLOWED_HOSTS`] only.
    pub fn new(db: Arc<Database>) -> Result<Arc<Self>, ServiceError> {
        Self::with_transport(db, fetch::Transport::Direct)
    }
    /// Test seam: every URL still passes the production admission policy (scheme, host
    /// allowlist, redirects), but admitted requests are sent to `http://127.0.0.1:{port}/{host}/…`.
    #[doc(hidden)]
    pub fn with_loopback_fixture(db: Arc<Database>, port: u16) -> Result<Arc<Self>, ServiceError> {
        Self::with_transport(db, fetch::Transport::LoopbackFixture(port))
    }
    fn with_transport(
        db: Arc<Database>,
        transport: fetch::Transport,
    ) -> Result<Arc<Self>, ServiceError> {
        Ok(Arc::new(Self {
            cache: cache_dir(&db),
            fetcher: fetch::Fetcher::new(transport).map_err(|_| ServiceError)?,
            db,
            fetches: Semaphore::new(MAX_CONCURRENT_FETCHES),
            reads: Arc::new(Semaphore::new(MAX_CONCURRENT_READS)),
            thumbnails: Mutex::default(),
            thumbnail_slots: Arc::new(Semaphore::new(2)),
            flights: Flights::default(),
            failures: Failures::default(),
        }))
    }

    /// The provider owner of a library title, for the per-title V3 media cover route.
    pub(crate) async fn library_owner(
        &self,
        domain: MediaDomain,
        id: i64,
    ) -> Result<Option<ArtworkOwner>, Failure> {
        let sql = match domain {
            MediaDomain::Movies => {
                "SELECT d.tmdb_id FROM movies m JOIN movie_metadata d ON d.id=m.metadata_id WHERE m.id=?"
            }
            MediaDomain::Tv => "SELECT tvdb_id FROM series WHERE id=?",
        };
        let c = self.db.connect().await?;
        let Some(row) = c.query(sql, [id]).await?.next().await? else {
            return Ok(None);
        };
        let provider = row.get::<Option<i64>>(0)?;
        Ok(provider.and_then(|id| match domain {
            MediaDomain::Movies => ArtworkOwner::movie(id),
            MediaDomain::Tv => ArtworkOwner::series(id),
        }))
    }

    async fn thumbnail(&self, owner: ArtworkOwner) -> Result<Image, Failure> {
        const MAX_THUMBNAILS: usize = 256;
        let domain = owner.domain();
        let (cover, width, height) = thumbnail_of(domain);
        // Photographs are far smaller as JPEG. Collection rows keep their published format.
        let (mime, format) = if domain == ArtworkDomain::Collection {
            (fetch::PNG, image::ImageFormat::Png)
        } else {
            (fetch::JPEG, image::ImageFormat::Jpeg)
        };
        let cache = || {
            self.thumbnails
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
        };
        let cached = |digest: &str| {
            cache()
                .iter()
                .find(|(key, _)| key.0 == digest && key.1 == domain)
                .map(|(_, bytes)| bytes.clone())
        };
        // A title folder's own image can change at any time, so its copy is not kept by clients.
        let answer = |bytes: Vec<u8>, local: bool| Image {
            mime,
            origin: if local {
                Origin::Local
            } else {
                Origin::Remote {
                    sha256: crate::db::sha256_hex(&bytes),
                }
            },
            bytes,
        };
        // Only a current, non-stale source may bypass the original read and provider wait. A title
        // may have a local image, which comes first and has no entry.
        if domain.library_sql().is_none() {
            let c = self.db.connect().await?;
            if let Some(entry) = registry::entry(&c, owner, cover).await?
                && !entry.revalidate
                && let Some(bytes) = cached(&entry.sha256)
            {
                return Ok(answer(bytes, false));
            }
        }
        // Download first: a slow provider must not hold a decoder that cached images need.
        drop(self.serve(owner, cover).await?);
        // Bound original buffers as well as decoders, even when a request is cancelled.
        let permit =
            tokio::time::timeout(READ_BUDGET, self.thumbnail_slots.clone().acquire_owned())
                .await
                .map_err(|_| Failure::Unavailable)?
                .map_err(|_| Failure::Unavailable)?;
        let original = self.serve(owner, cover).await?;
        let (sha256, local) = match original.origin {
            Origin::Remote { sha256 } => (sha256, false),
            Origin::Local => (crate::db::sha256_hex(&original.bytes), true),
        };
        if let Some(bytes) = cached(&sha256) {
            return Ok(answer(bytes, local));
        }
        let task = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            let mut reader = image::ImageReader::new(std::io::Cursor::new(original.bytes))
                .with_guessed_format()
                .map_err(|_| Failure::Upstream)?;
            let mut limits = image::Limits::default();
            limits.max_image_width = Some(8192);
            limits.max_image_height = Some(8192);
            limits.max_alloc = Some(64 * 1024 * 1024);
            reader.limits(limits);
            let decoded = reader.decode().map_err(|_| Failure::Upstream)?;
            let mut output = std::io::Cursor::new(Vec::new());
            let small = if decoded.width() <= width && decoded.height() <= height {
                decoded
            } else {
                decoded.thumbnail(width, height)
            };
            // JPEG has no transparency.
            let small = if format == image::ImageFormat::Jpeg {
                image::DynamicImage::ImageRgb8(small.to_rgb8())
            } else {
                small
            };
            small
                .write_to(&mut output, format)
                .map_err(|_| Failure::Unavailable)?;
            Ok::<_, Failure>(output.into_inner())
        });
        let bytes = tokio::time::timeout(READ_BUDGET, task)
            .await
            .map_err(|_| Failure::Unavailable)?
            .map_err(|_| Failure::Unavailable)??;
        let mut cache = cache();
        if cache.len() >= MAX_THUMBNAILS {
            cache.pop_front();
        }
        cache.push_back(((sha256, domain), bytes.clone()));
        Ok(answer(bytes, local))
    }

    /// Local title-folder artwork first (library movies and series), then the remote cache.
    pub(crate) async fn serve(
        &self,
        owner: ArtworkOwner,
        cover: CoverType,
    ) -> Result<Image, Failure> {
        if !cover.allowed_for(owner.domain()) {
            return Err(Failure::Missing);
        }
        match self.local(owner, cover).await {
            Ok(image) => return Ok(image),
            // A remote database has no local files; a busy reader may still use the cache.
            Err(Failure::Missing | Failure::Unavailable) => {}
            Err(failure) => return Err(failure),
        }
        self.remote(owner, cover).await
    }

    async fn local(&self, owner: ArtworkOwner, cover: CoverType) -> Result<Image, Failure> {
        let (Some(sql), Some(domain)) = (
            owner.domain().library_sql(),
            match owner.domain() {
                ArtworkDomain::Movie => Some(MediaDomain::Movies),
                ArtworkDomain::Series => Some(MediaDomain::Tv),
                _ => None,
            },
        ) else {
            return Err(Failure::Missing);
        };
        let title = {
            let c = self.db.connect().await?;
            let row = c.query(sql, [owner.id()]).await?.next().await?;
            row.map(|row| row.get::<i64>(0)).transpose()?
        };
        let Some(title) = title else {
            return Err(Failure::Missing);
        };
        self.local_title(domain, title, cover).await
    }

    /// A library title's own artwork in any format the companion files use, then the remote
    /// cache. A V3 request names one extension, but a local companion in another format still
    /// takes precedence over provider artwork.
    pub(crate) async fn serve_title(
        &self,
        domain: MediaDomain,
        title: i64,
        cover: CoverType,
    ) -> Result<Image, Failure> {
        match self.local_title(domain, title, cover).await {
            Ok(image) => return Ok(image),
            Err(Failure::Missing | Failure::Unavailable) => {}
            Err(failure) => return Err(failure),
        }
        let owner = self
            .library_owner(domain, title)
            .await?
            .ok_or(Failure::Missing)?;
        if !cover.allowed_for(owner.domain()) {
            return Err(Failure::Missing);
        }
        self.remote(owner, cover).await
    }

    async fn local_title(
        &self,
        domain: MediaDomain,
        title: i64,
        cover: CoverType,
    ) -> Result<Image, Failure> {
        for extension in ["jpg", "png", "gif"] {
            let filename = format!("{}.{extension}", cover.as_str());
            match covers::load(&self.db, domain, title, filename).await {
                Ok(artwork) => {
                    return Ok(Image {
                        mime: artwork.mime,
                        bytes: artwork.bytes,
                        origin: Origin::Local,
                    });
                }
                Err(covers::Failure::Missing) => {}
                Err(failure) => return Err(failure.into()),
            }
        }
        Err(Failure::Missing)
    }

    /// Season and episode sidecars use the same bounded transport as title covers. The
    /// sidecar itself is the on-disk copy, so no title-cache key is reused for a child.
    pub(crate) async fn remote_tv_by(
        &self,
        series_id: i64,
        season: i64,
        episode_id: Option<i64>,
        banner: bool,
        deadline: Option<tokio::time::Instant>,
    ) -> Result<Image, Failure> {
        let c = self.db.connect().await?;
        let source = || async {
            let mut rows = match episode_id {
                Some(id) => c.query(
                    "SELECT s.url FROM episode_stills s JOIN episodes e ON e.id=s.episode_id
                     WHERE e.series_id=? AND e.season=? AND e.id=?",
                    [series_id, season, id],
                ).await?,
                None if banner => c.query(
                    "SELECT banner_url FROM seasons WHERE series_id=? AND number=? AND banner_url IS NOT NULL",
                    [series_id,season],
                ).await?,
                None => c.query(
                    "SELECT url FROM season_posters WHERE series_id=? AND season=?",
                    [series_id, season],
                ).await?,
            };
            rows.next()
                .await?
                .ok_or(Failure::Missing)?
                .get::<String>(0)
                .map_err(Failure::from)
        };
        let raw = source().await?;
        let url = admit(&raw)
            .filter(|url| !fetch::is_svg(url))
            .ok_or(Failure::Upstream)?;
        let queue = tokio::time::Instant::now() + FETCH_QUEUE_WAIT;
        let slot = tokio::time::timeout_at(
            deadline.map_or(queue, |at| at.min(queue)),
            self.fetches.acquire(),
        )
        .await
        .map_err(|_| Failure::Unavailable)?
        .map_err(|_| Failure::Unavailable)?;
        let result = by(deadline, self.fetcher.fetch(&url, None)).await;
        drop(slot);
        let Some(Ok(fetch::Fetched::Body(body))) = result else {
            return Err(Failure::Upstream);
        };
        if source().await? != raw {
            return Err(Failure::Changed);
        }
        Ok(Image {
            mime: body.mime,
            origin: Origin::Remote {
                sha256: crate::db::sha256_hex(&body.bytes),
            },
            bytes: body.bytes,
        })
    }

    /// The cached copy of the recorded source, downloading or revalidating it when needed.
    pub(crate) async fn remote(
        &self,
        owner: ArtworkOwner,
        cover: CoverType,
    ) -> Result<Image, Failure> {
        self.remote_by(owner, cover, None).await
    }

    /// [`Self::remote`], waiting on other requests and the provider only until `deadline`. A
    /// download still running then counts as a failed one: a cached copy that needed revalidation is
    /// answered, and the failure is remembered. A copy that needed revalidation is also answered when
    /// the wait for another request or for a download slot runs out; the provider was not asked, so
    /// no failure is remembered and the copy stays due for revalidation.
    pub(crate) async fn remote_by(
        &self,
        owner: ArtworkOwner,
        cover: CoverType,
        deadline: Option<tokio::time::Instant>,
    ) -> Result<Image, Failure> {
        let dir = self.cache.clone().ok_or(Failure::Unavailable)?;
        {
            let c = self.db.connect().await?;
            if let Some(entry) = registry::entry(&c, owner, cover).await?
                && !entry.revalidate
                && let Some(image) = self.read(&dir, &entry).await?
            {
                return Ok(image);
            }
        }
        let Some(_flight) = by(deadline, self.flights.enter((owner, cover))).await else {
            // The request this one waited for is still running: answer a copy due for revalidation.
            let c = self.db.connect().await?;
            let entry = registry::entry(&c, owner, cover).await?;
            return match entry {
                Some(entry) => self.read(&dir, &entry).await?,
                None => None,
            }
            .ok_or(Failure::Unavailable);
        };
        // Re-read under the flight: the request this one waited for may have filled the cache.
        let c = self.db.connect().await?;
        let entry = registry::entry(&c, owner, cover).await?;
        let mut stale = None;
        if let Some(entry) = entry {
            match self.read(&dir, &entry).await? {
                Some(image) if !entry.revalidate => return Ok(image),
                Some(image) => stale = Some((entry, image)),
                // Missing or corrupt bytes are never served; fetch a fresh copy instead.
                None => registry::retire_entry(&c, entry.id).await?,
            }
        }
        let (url, revision) = registry::source(&c, owner, cover)
            .await?
            .ok_or(Failure::Missing)?;
        let Some(admitted) = fetch::admit(&url) else {
            log_fetch(owner, cover, "refused", None);
            return stale.map(|(_, image)| image).ok_or(Failure::Upstream);
        };
        let key = (owner, cover);
        if self.failures.cooling(key, &url, Instant::now()) {
            // Answer at once; the provider failed this URL moments ago.
            return stale.map(|(_, image)| image).ok_or(Failure::Upstream);
        }
        let result = {
            let queue = tokio::time::Instant::now() + FETCH_QUEUE_WAIT;
            let queue = deadline.map_or(queue, |at| queue.min(at));
            // Every download slot stayed busy: the provider was not asked, so a copy due for
            // revalidation is answered without remembering a failure.
            let Ok(Ok(_slot)) = tokio::time::timeout_at(queue, self.fetches.acquire()).await else {
                return stale.map(|(_, image)| image).ok_or(Failure::Unavailable);
            };
            let fetch = self.fetcher.fetch(
                &admitted,
                stale.as_ref().map(|(entry, _)| &entry.validators),
            );
            by(deadline, fetch)
                .await
                .unwrap_or(Err(fetch::FetchError::Timeout))
        };
        match &result {
            Ok(_) => self.failures.forget(key),
            Err(_) => self.failures.remember(key, &url, Instant::now()),
        }
        match (result, stale) {
            (Ok(fetch::Fetched::NotModified), Some((entry, image))) => {
                registry::mark_validated(&c, entry.id, revision).await?;
                log_fetch(owner, cover, "not_modified", None);
                Ok(image)
            }
            (Ok(fetch::Fetched::NotModified), None) => Err(Failure::Upstream),
            (Ok(fetch::Fetched::Body(body)), _) => {
                self.publish(&c, &dir, owner, cover, (&url, revision), body)
                    .await
            }
            (Err(error), Some((entry, image))) => {
                // A copy of the same source beats nothing. Treat it as checked so later requests
                // do not each wait on the failing provider; the next refresh marks it stale again.
                log_fetch(owner, cover, "revalidation_failed", Some(error));
                registry::mark_validated(&c, entry.id, revision).await?;
                Ok(image)
            }
            (Err(error), None) => {
                log_fetch(owner, cover, "failed", Some(error));
                Err(Failure::Upstream)
            }
        }
    }

    async fn read(
        &self,
        dir: &std::path::Path,
        entry: &registry::Entry,
    ) -> Result<Option<Image>, Failure> {
        let Some(mime) = fetch::known_mime(&entry.mime) else {
            return Ok(None);
        };
        // The permit moves into the job, so a timed-out read still counts until it finishes.
        let permit = self
            .reads
            .clone()
            .try_acquire_owned()
            .map_err(|_| Failure::Unavailable)?;
        let (dir, name, length, sha) = (
            dir.to_path_buf(),
            entry.file_name.clone(),
            entry.length,
            entry.sha256.clone(),
        );
        let job = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            store::read(&dir, &name, length, &sha)
        });
        let bytes = tokio::time::timeout(READ_BUDGET, job)
            .await
            .map_err(|_| Failure::Unavailable)?
            .map_err(|_| Failure::Unavailable)?
            .map_err(|_| Failure::Unavailable)?;
        Ok(bytes
            .filter(|bytes| fetch::sniff(bytes) == Some(mime))
            .map(|bytes| Image {
                mime,
                bytes,
                origin: Origin::Remote {
                    sha256: entry.sha256.clone(),
                },
            }))
    }

    async fn publish(
        &self,
        c: &libsql::Connection,
        dir: &std::path::Path,
        owner: ArtworkOwner,
        cover: CoverType,
        (url, revision): (&str, i64),
        body: fetch::Body,
    ) -> Result<Image, Failure> {
        let sha256 = crate::db::sha256_hex(&body.bytes);
        let (path, bytes) = (dir.to_path_buf(), body.bytes);
        let (name, bytes) = tokio::task::spawn_blocking(move || {
            let name = store::write(&path, &bytes);
            (name, bytes)
        })
        .await
        .map_err(|_| Failure::Unavailable)?;
        let name = name.map_err(|e| {
            eprintln!(
                "event=artwork_cache_write_failed domain={} owner={} cover={} error_kind={:?}",
                owner.domain().as_str(),
                owner.id(),
                cover.as_str(),
                e.kind()
            );
            Failure::Unavailable
        })?;
        let published = registry::publish(
            c,
            owner,
            cover,
            registry::NewEntry {
                url,
                revision,
                file_name: &name,
                sha256: &sha256,
                length: bytes.len(),
                mime: body.mime,
                validators: &body.validators,
            },
        )
        .await;
        if !matches!(published, Ok(true)) {
            // Never leave an unowned file: the row was not written.
            let (path, file) = (dir.to_path_buf(), name.clone());
            let _ = tokio::task::spawn_blocking(move || store::remove(&path, &file)).await;
        }
        if !published? {
            // A refresh replaced or removed this source during the download: these bytes are no
            // longer the owner's artwork, so they are neither cached nor served.
            log_fetch(owner, cover, "superseded", None);
            return Err(Failure::Changed);
        }
        log_fetch(owner, cover, "cached", None);
        Ok(Image {
            mime: body.mime,
            bytes,
            origin: Origin::Remote { sha256 },
        })
    }
}

fn log_fetch(
    owner: ArtworkOwner,
    cover: CoverType,
    outcome: &str,
    error: Option<fetch::FetchError>,
) {
    let status = match error {
        Some(fetch::FetchError::Status(code)) => code,
        _ => 0,
    };
    let level = if error.is_some() || outcome == "refused" {
        "WARN"
    } else {
        "INFO"
    };
    eprintln!(
        "event=artwork_fetch level={level} domain={} owner={} cover={} outcome={outcome} error={} status={status}",
        owner.domain().as_str(),
        owner.id(),
        cover.as_str(),
        error.map_or("none", fetch::FetchError::code),
    );
}

/// Inspects up to `limit` live (`retired=0`) cache entries on disk and retires any entry whose
/// file is missing, unreadable, wrong length/SHA-256, non-regular, or fails container sniffing.
/// Filesystem work runs off the async executor; `purge_retired` unlinks retired files afterwards.
pub async fn audit_corrupt_cache(db: &Database, limit: i64) -> Result<u64, libsql::Error> {
    let Some(dir) = cache_dir(db) else {
        return Ok(0);
    };
    let c = db.connect().await?;
    let after = AUDIT_CURSORS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(&dir)
        .copied()
        .unwrap_or(0);
    let batch = registry::live_batch(&c, after, limit).await?;
    let next_cursor = if (batch.len() as i64) < limit {
        None
    } else {
        batch.last().map(|e| e.id)
    };
    {
        let mut cursors = AUDIT_CURSORS.lock().unwrap_or_else(PoisonError::into_inner);
        match next_cursor {
            Some(id) => {
                if cursors.len() >= MAX_STRAY_CURSORS && !cursors.contains_key(&dir) {
                    cursors.clear();
                }
                cursors.insert(dir.clone(), id);
            }
            None => {
                cursors.remove(&dir);
            }
        }
    }
    if batch.is_empty() {
        return Ok(0);
    }
    let path = dir;
    let corrupt_ids = tokio::task::spawn_blocking(move || {
        let mut bad = Vec::new();
        for entry in batch {
            let valid = match store::read(&path, &entry.file_name, entry.length, &entry.sha256) {
                Ok(Some(bytes)) => fetch::sniff(&bytes) == Some(entry.mime.as_str()),
                Ok(None) => false,
                Err(_) => true, // Transient I/O error: retry next pass instead of retiring.
            };
            if !valid {
                bad.push(entry.id);
            }
        }
        bad
    })
    .await
    .unwrap_or_default();
    let mut retired = 0u64;
    for id in corrupt_ids {
        registry::retire_entry(&c, id).await?;
        retired += 1;
    }
    if retired > 0 {
        eprintln!("event=artwork_corrupt_covers_retired level=WARN count={retired}");
    }
    Ok(retired)
}

/// Removes retired cache files and their rows, then files no row owns. Filesystem work runs on
/// the blocking pool outside any transaction; a failure leaves the row for the next pass.
pub async fn purge_retired(db: &Database, limit: i64) -> Result<u64, libsql::Error> {
    let Some(dir) = cache_dir(db) else {
        return Ok(0);
    };
    let c = db.connect().await?;
    let retired = registry::retired(&c, limit).await?;
    let mut removed = 0;
    if !retired.is_empty() {
        let path = dir.clone();
        let outcomes = tokio::task::spawn_blocking(move || {
            retired
                .into_iter()
                .map(|(id, name)| (id, store::remove(&path, &name).is_ok()))
                .collect::<Vec<_>>()
        })
        .await
        .unwrap_or_default();
        for (id, ok) in outcomes {
            if ok {
                registry::forget(&c, id).await?;
                removed += 1;
            }
        }
    }
    let path = dir.clone();
    let after = STRAY_CURSORS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(&dir)
        .cloned();
    let scan = tokio::task::spawn_blocking(move || {
        store::strays(&path, STRAY_AGE, STRAY_SCAN_LIMIT, after.as_deref())
    })
    .await
    .ok()
    .and_then(Result::ok)
    .unwrap_or_default();
    {
        let mut cursors = STRAY_CURSORS.lock().unwrap_or_else(PoisonError::into_inner);
        match scan.next {
            Some(next) => {
                if cursors.len() >= MAX_STRAY_CURSORS && !cursors.contains_key(&dir) {
                    cursors.clear();
                }
                cursors.insert(dir.clone(), next);
            }
            None => {
                cursors.remove(&dir);
            }
        }
    }
    let strays = scan.names;
    if !strays.is_empty() {
        let known = registry::known_files(&c, &strays).await?;
        let unowned = strays
            .into_iter()
            .filter(|name| !known.contains(name))
            .collect::<Vec<_>>();
        let path = dir;
        removed += tokio::task::spawn_blocking(move || {
            unowned
                .iter()
                .filter(|name| store::remove(&path, name).is_ok())
                .count() as u64
        })
        .await
        .unwrap_or(0);
    }
    if removed > 0 {
        eprintln!("event=artwork_cache_purged level=INFO files={removed}");
    }
    Ok(removed)
}

pub fn router(service: Arc<Service>) -> Router {
    Router::new()
        .route("/api/v1/artwork/{kind}/{id}/{cover}", get(read))
        .with_state(service)
}

pub(crate) async fn read(
    State(service): State<Arc<Service>>,
    Path((kind, id, cover)): Path<(String, String, String)>,
    query: RawQuery,
    headers: HeaderMap,
) -> Response {
    if query.0.is_some_and(|q| !q.is_empty()) {
        return (
            StatusCode::BAD_REQUEST,
            Json(crate::api::ApiErrorEnvelope::new(
                "invalid_request",
                "Artwork routes do not accept query parameters",
            )),
        )
            .into_response();
    }
    let owner = ArtworkDomain::parse(&kind).and_then(|domain| {
        // Canonical decimal only, so one owner has one URL.
        let id = id.parse::<i64>().ok().filter(|n| n.to_string() == id)?;
        ArtworkOwner::new(domain, id)
    });
    if cover == "thumbnail"
        && let Some(owner) = owner
    {
        return match service.thumbnail(owner).await {
            Ok(image) => image.respond(&headers),
            Err(failure) => failure.into_response(),
        };
    }
    let cover = CoverType::ALL.into_iter().find(|c| c.as_str() == cover);
    let (Some(owner), Some(cover)) = (owner, cover) else {
        return Failure::Missing.into_response();
    };
    match service.serve(owner, cover).await {
        Ok(image) => image.respond(&headers),
        Err(failure) => failure.into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failure_memory_is_per_url_expires_and_stays_bounded() {
        let failures = Failures::default();
        let key = (ArtworkOwner::movie(1).unwrap(), CoverType::Poster);
        let start = Instant::now();
        failures.remember(key, "https://image.tmdb.org/a.jpg", start);
        assert!(failures.cooling(key, "https://image.tmdb.org/a.jpg", start));
        // A different URL (a refresh recorded a new source) is tried at once.
        assert!(!failures.cooling(key, "https://image.tmdb.org/b.jpg", start));
        assert!(failures.cooling(
            key,
            "https://image.tmdb.org/a.jpg",
            start + FAILURE_COOLDOWN - Duration::from_secs(1)
        ));
        assert!(!failures.cooling(
            key,
            "https://image.tmdb.org/a.jpg",
            start + FAILURE_COOLDOWN
        ));
        failures.forget(key);
        assert!(!failures.cooling(key, "https://image.tmdb.org/a.jpg", start));
        for id in 1..=(MAX_REMEMBERED_FAILURES as i64 + 10) {
            let key = (ArtworkOwner::movie(id).unwrap(), CoverType::Poster);
            failures.remember(key, "u", start + Duration::from_millis(id as u64));
        }
        let map = failures.0.lock().unwrap();
        assert_eq!(map.len(), MAX_REMEMBERED_FAILURES);
        // The oldest entries were forgotten first.
        assert!(!map.contains_key(&(ArtworkOwner::movie(1).unwrap(), CoverType::Poster)));
        assert!(map.contains_key(&(
            ArtworkOwner::movie(MAX_REMEMBERED_FAILURES as i64 + 10).unwrap(),
            CoverType::Poster
        )));
    }
}
