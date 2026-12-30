//! Remote artwork cache. A loopback fixture stands in for the provider hosts: the service keeps
//! the production admission policy (HTTPS, host allowlist, redirects) and only dials the fixture.
use axum::{
    Router,
    body::Body,
    extract::State,
    http::{HeaderMap, StatusCode, Uri, header},
    response::{IntoResponse, Response},
};
use hrrdarr::{
    api::MediaDomain,
    artwork::{self, ArtworkOwner, CoverType, Service},
    db::Database,
    library::refresh::{self, Details, Target},
    metadata::{CreditDetails, CreditImage, CreditKind, MovieDetails},
    v3,
};
use reqwest::Client;
use std::{
    collections::HashMap,
    fs,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};

type TestResult = Result<(), Box<dyn std::error::Error + Send + Sync>>;

struct Sandbox(PathBuf);
impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
struct Listener(tokio::task::JoinHandle<()>);
impl Drop for Listener {
    fn drop(&mut self) {
        self.0.abort();
    }
}

// One opaque pixel; the palette byte distinguishes images.
fn gif(red: u8) -> Vec<u8> {
    vec![
        71, 73, 70, 56, 57, 97, 1, 0, 1, 0, 128, 0, 0, red, 0, 0, 255, 255, 255, 44, 0, 0, 0, 0, 1,
        0, 1, 0, 0, 2, 2, 68, 1, 0, 59,
    ]
}

#[derive(Clone)]
enum Reply {
    Image {
        mime: &'static str,
        bytes: Vec<u8>,
        etag: Option<&'static str>,
    },
    Redirect(&'static str),
    /// Sends half the body, then aborts the connection.
    Interrupted(Vec<u8>),
    /// Sends the body in four chunks four seconds apart: each read stays inside the fetcher's read
    /// timeout while the download holds its slot for about sixteen seconds.
    Trickle(Vec<u8>),
    /// A catalog document for the metadata client.
    Json(&'static str),
}

#[derive(Default)]
struct Fixture {
    replies: Mutex<HashMap<String, Reply>>,
    hits: Mutex<Vec<(String, Option<String>)>>,
    delay_ms: AtomicU64,
    /// While set, every provider request waits for `release` before answering.
    held: AtomicBool,
    release: tokio::sync::Notify,
}
impl Fixture {
    fn set(&self, path: &str, reply: Reply) {
        self.replies.lock().unwrap().insert(path.into(), reply);
    }
    fn image(&self, path: &str, bytes: Vec<u8>) {
        self.set(
            path,
            Reply::Image {
                mime: "image/gif",
                bytes,
                etag: None,
            },
        );
    }
    fn hits(&self, path: &str) -> usize {
        self.hits
            .lock()
            .unwrap()
            .iter()
            .filter(|(p, _)| p == path)
            .count()
    }
    fn total(&self) -> usize {
        self.hits.lock().unwrap().len()
    }
    fn conditions(&self, path: &str) -> Vec<Option<String>> {
        self.hits
            .lock()
            .unwrap()
            .iter()
            .filter(|(p, _)| p == path)
            .map(|(_, c)| c.clone())
            .collect()
    }
}

async fn provider(State(f): State<Arc<Fixture>>, uri: Uri, headers: HeaderMap) -> Response {
    let path = uri.path().to_owned();
    let condition = headers
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    f.hits
        .lock()
        .unwrap()
        .push((path.clone(), condition.clone()));
    if f.held.load(Ordering::SeqCst) {
        f.release.notified().await;
    }
    let delay = f.delay_ms.load(Ordering::SeqCst);
    if delay > 0 {
        tokio::time::sleep(Duration::from_millis(delay)).await;
    }
    let reply = f.replies.lock().unwrap().get(&path).cloned();
    match reply {
        None => StatusCode::NOT_FOUND.into_response(),
        Some(Reply::Image { mime, bytes, etag }) => {
            if etag.is_some() && condition.as_deref() == etag {
                return StatusCode::NOT_MODIFIED.into_response();
            }
            let mut response = ([(header::CONTENT_TYPE, mime)], bytes).into_response();
            if let Some(etag) = etag {
                response
                    .headers_mut()
                    .insert(header::ETAG, etag.parse().unwrap());
            }
            response
        }
        Some(Reply::Json(body)) => {
            ([(header::CONTENT_TYPE, "application/json")], body).into_response()
        }
        Some(Reply::Redirect(location)) => {
            (StatusCode::FOUND, [(header::LOCATION, location)]).into_response()
        }
        Some(Reply::Interrupted(bytes)) => {
            let half = bytes[..bytes.len() / 2].to_vec();
            let chunks: Vec<Result<Vec<u8>, std::io::Error>> =
                vec![Ok(half), Err(std::io::Error::other("connection lost"))];
            (
                [(header::CONTENT_TYPE, "image/gif")],
                Body::from_stream(futures_util::stream::iter(chunks)),
            )
                .into_response()
        }
        Some(Reply::Trickle(bytes)) => {
            let chunks: Vec<Vec<u8>> = bytes
                .chunks(bytes.len().div_ceil(4))
                .map(<[u8]>::to_vec)
                .collect();
            let stream = futures_util::stream::unfold(chunks.into_iter(), |mut rest| async move {
                let chunk = rest.next()?;
                tokio::time::sleep(Duration::from_secs(4)).await;
                Some((Ok::<_, std::io::Error>(chunk), rest))
            });
            (
                [(header::CONTENT_TYPE, "image/gif")],
                Body::from_stream(stream),
            )
                .into_response()
        }
    }
}

struct Env {
    root: Sandbox,
    db: Arc<Database>,
    c: hrrdarr::db::PooledConnection,
    fixture: Arc<Fixture>,
    fixture_port: u16,
    base: String,
    client: Client,
    _servers: [Listener; 2],
}
impl Env {
    async fn new() -> Result<Self, Box<dyn std::error::Error + Send + Sync>> {
        let root =
            Sandbox(std::env::temp_dir().join(format!("artwork-cache-{}", uuid::Uuid::new_v4())));
        fs::create_dir(&root.0)?;
        let db = Arc::new(Database::open_local(root.0.join("db")).await?);
        let c = db.connect().await?;
        let fixture = Arc::new(Fixture::default());
        let upstream = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let port = upstream.local_addr()?.port();
        let provider_app = Router::new().fallback(provider).with_state(fixture.clone());
        let provider_server = Listener(tokio::spawn(async move {
            axum::serve(upstream, provider_app).await.unwrap()
        }));
        let service = Service::with_loopback_fixture(db.clone(), port)?;
        let app = Router::new()
            .merge(artwork::router(service.clone()))
            .nest(
                "/radarr",
                v3::router(db.clone(), MediaDomain::Movies).layer(axum::Extension(service.clone())),
            )
            .nest(
                "/sonarr",
                v3::router(db.clone(), MediaDomain::Tv).layer(axum::Extension(service)),
            );
        let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let base = format!("http://{}", socket.local_addr()?);
        let app_server = Listener(tokio::spawn(async move {
            axum::serve(socket, app).await.unwrap()
        }));
        let client = Client::builder()
            .timeout(Duration::from_secs(30))
            .no_proxy()
            .build()?;
        Ok(Self {
            root,
            db,
            c,
            fixture,
            fixture_port: port,
            base,
            client,
            _servers: [provider_server, app_server],
        })
    }
    async fn record(&self, owner: ArtworkOwner, images: &[(CoverType, &str)]) -> bool {
        let images = images
            .iter()
            .map(|(cover, url)| (*cover, (*url).to_owned()))
            .collect::<Vec<_>>();
        let tx = self.c.transaction().await.unwrap();
        let changed = artwork::record_sources(&tx, owner, &images).await.unwrap();
        tx.commit().await.unwrap();
        changed
    }
    async fn get(&self, path: &str) -> reqwest::Response {
        self.client
            .get(format!("{}{path}", self.base))
            .send()
            .await
            .unwrap()
    }
    /// Asserts a served image and returns its response headers.
    async fn image(&self, path: &str, expected: &[u8]) -> reqwest::header::HeaderMap {
        let reply = self.get(path).await;
        assert_eq!(reply.status(), 200, "{path}");
        assert_eq!(reply.headers()["x-content-type-options"], "nosniff");
        let headers = reply.headers().clone();
        assert_eq!(reply.bytes().await.unwrap().as_ref(), expected, "{path}");
        headers
    }
    async fn status(&self, path: &str) -> u16 {
        self.get(path).await.status().as_u16()
    }
    async fn scalar(&self, sql: &str) -> i64 {
        self.c
            .query(sql, ())
            .await
            .unwrap()
            .next()
            .await
            .unwrap()
            .unwrap()
            .get(0)
            .unwrap()
    }
    /// Published cache files and staged leftovers, names only.
    fn cache_files(&self) -> Vec<String> {
        let dir = artwork::cache_dir(&self.db).expect("a local database has a cache");
        let mut names = fs::read_dir(dir)
            .map(|entries| {
                entries
                    .map(|e| e.unwrap().file_name().into_string().unwrap())
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        names.sort();
        names
    }
}

const POSTER: &str = "https://image.tmdb.org/t/p/original/poster.gif";
const POSTER_PATH: &str = "/image.tmdb.org/t/p/original/poster.gif";

#[tokio::test]
async fn catalog_only_and_equal_numbered_titles_are_cached_separately() -> TestResult {
    let env = Env::new().await?;
    env.c
        .execute(
            "INSERT INTO movie_metadata(id,tmdb_id,title) VALUES(8,777,'Catalog only')",
            (),
        )
        .await?;
    env.fixture.image(POSTER_PATH, gif(255));
    env.fixture
        .image("/artworks.thetvdb.com/banners/poster.gif", gif(0));
    assert!(
        env.record(
            ArtworkOwner::movie(777).unwrap(),
            &[(CoverType::Poster, POSTER)]
        )
        .await
    );
    assert!(
        env.record(
            ArtworkOwner::series(777).unwrap(),
            &[(
                CoverType::Poster,
                "https://artworks.thetvdb.com/banners/poster.gif"
            )]
        )
        .await
    );
    // Same input again records nothing new.
    assert!(
        !env.record(
            ArtworkOwner::movie(777).unwrap(),
            &[(CoverType::Poster, POSTER)]
        )
        .await
    );

    let movie = env
        .image("/api/v1/artwork/movie/777/poster", &gif(255))
        .await;
    assert_eq!(movie["content-type"], "image/gif");
    assert_eq!(movie["cache-control"], "private, max-age=600");
    let etag = movie["etag"].to_str()?.to_owned();
    env.image("/api/v1/artwork/series/777/poster", &gif(0))
        .await;
    // Served from the cache: one download per image, however often it is requested.
    env.image("/api/v1/artwork/movie/777/poster", &gif(255))
        .await;
    assert_eq!(env.fixture.hits(POSTER_PATH), 1);
    assert_eq!(
        env.fixture.hits("/artworks.thetvdb.com/banners/poster.gif"),
        1
    );
    assert_eq!(env.cache_files().len(), 2);
    let revalidated = env
        .client
        .get(format!("{}/api/v1/artwork/movie/777/poster", env.base))
        .header("if-none-match", &etag)
        .send()
        .await?;
    assert_eq!(revalidated.status(), 304);

    // Requests name identities and cover types only.
    for path in [
        "/api/v1/artwork/movie/777/fanart",
        "/api/v1/artwork/movie/778/poster",
        "/api/v1/artwork/movie/777/headshot",
        "/api/v1/artwork/person/777/poster",
        "/api/v1/artwork/episode/777/poster",
        "/api/v1/artwork/movie/0777/poster",
        "/api/v1/artwork/movie/0/poster",
        "/api/v1/artwork/movie/777/poster.gif",
        "/api/v1/artwork/movie/777/Poster",
    ] {
        assert_eq!(env.status(path).await, 404, "{path}");
    }
    assert_eq!(
        env.status("/api/v1/artwork/movie/777/poster?url=x").await,
        400
    );
    assert_eq!(env.fixture.total(), 2);
    Ok(())
}

#[tokio::test]
async fn source_changes_invalidate_and_refresh_revalidates() -> TestResult {
    let env = Env::new().await?;
    let owner = ArtworkOwner::collection(10).unwrap();
    let next = "https://image.tmdb.org/t/p/original/next.gif";
    env.fixture.set(
        POSTER_PATH,
        Reply::Image {
            mime: "image/gif",
            bytes: gif(1),
            etag: Some("\"v1\""),
        },
    );
    env.fixture
        .image("/image.tmdb.org/t/p/original/next.gif", gif(2));
    env.record(owner, &[(CoverType::Poster, POSTER)]).await;
    env.image("/api/v1/artwork/collection/10/poster", &gif(1))
        .await;
    // An unchanged source marks the copy stale: the next serve revalidates conditionally.
    assert!(!env.record(owner, &[(CoverType::Poster, POSTER)]).await);
    env.image("/api/v1/artwork/collection/10/poster", &gif(1))
        .await;
    assert_eq!(
        env.fixture.conditions(POSTER_PATH),
        vec![None, Some("\"v1\"".to_owned())]
    );
    env.image("/api/v1/artwork/collection/10/poster", &gif(1))
        .await;
    assert_eq!(env.fixture.hits(POSTER_PATH), 2);
    // A failed revalidation serves the previous copy and does not retry on every request.
    assert!(!env.record(owner, &[(CoverType::Poster, POSTER)]).await);
    env.fixture.set(POSTER_PATH, Reply::Interrupted(gif(1)));
    for _ in 0..2 {
        env.image("/api/v1/artwork/collection/10/poster", &gif(1))
            .await;
    }
    assert_eq!(env.fixture.hits(POSTER_PATH), 3);

    // A changed URL retires the old copy at once and fetches the new image.
    assert!(env.record(owner, &[(CoverType::Poster, next)]).await);
    assert_eq!(
        env.scalar("SELECT count(*) FROM artwork_cache WHERE retired=1")
            .await,
        1
    );
    env.image("/api/v1/artwork/collection/10/poster", &gif(2))
        .await;
    assert_eq!(env.cache_files().len(), 2);
    assert_eq!(artwork::purge_retired(&env.db, 100).await?, 1);
    assert_eq!(env.cache_files().len(), 1);
    assert_eq!(env.scalar("SELECT count(*) FROM artwork_cache").await, 1);
    // A disappeared source stops serving immediately; its file goes with the next purge.
    assert!(env.record(owner, &[]).await);
    assert_eq!(
        env.status("/api/v1/artwork/collection/10/poster").await,
        404
    );
    artwork::purge_retired(&env.db, 100).await?;
    assert!(env.cache_files().is_empty());
    assert_eq!(env.scalar("SELECT count(*) FROM artwork_cache").await, 0);
    Ok(())
}

#[tokio::test]
async fn refresh_records_title_and_headshot_sources() -> TestResult {
    let env = Env::new().await?;
    env.c
        .execute_batch(
            "INSERT INTO movie_metadata(id,tmdb_id,title) VALUES(7,101,'Movie');
             INSERT INTO movies(id,metadata_id,path,monitored) VALUES(1,7,'/movies/Movie',0);
             INSERT INTO library_settings(media_type,movie_id,minimum_availability) VALUES('movies',1,'announced');",
        )
        .await?;
    let headshot = "https://image.tmdb.org/t/p/original/face.gif";
    env.fixture.image(POSTER_PATH, gif(3));
    env.fixture
        .image("/image.tmdb.org/t/p/original/face.gif", gif(4));
    let detail = |poster: &str| {
        let mut detail: MovieDetails =
            serde_json::from_value(serde_json::json!({"tmdb_id":101,"title":"Movie"})).unwrap();
        detail.images = Some(vec![
            (CoverType::Poster, poster.to_owned()),
            // Refused at record time: off the allowlist, or the wrong cover for a title.
            (
                CoverType::Fanart,
                "https://evil.example/fanart.gif".to_owned(),
            ),
            (CoverType::Headshot, headshot.to_owned()),
        ]);
        detail.credits = Some(vec![CreditDetails {
            credit_tmdb_id: "c1".into(),
            person_tmdb_id: 55,
            person_name: "Person".into(),
            department: None,
            job: None,
            character: Some("Role".into()),
            order: 0,
            kind: CreditKind::Cast,
            images: vec![CreditImage {
                cover_type: "headshot".into(),
                url: headshot.into(),
            }],
        }]);
        detail
    };
    let target = refresh::capture(&env.c, Target::Movies { movie_id: 1 }).await?;
    let tx = env.c.transaction().await?;
    refresh::apply(&tx, &target, Details::Movie(detail(POSTER))).await?;
    tx.commit().await?;
    assert_eq!(
        env.scalar("SELECT count(*) FROM artwork_sources").await,
        2,
        "movie poster and person headshot only"
    );
    // No local companion exists, so the library title falls back to its provider poster.
    env.image("/api/v1/artwork/movie/101/poster", &gif(3)).await;
    env.image("/api/v1/artwork/person/55/headshot", &gif(4))
        .await;
    assert_eq!(env.status("/api/v1/artwork/movie/101/fanart").await, 404);
    // A refresh is the invalidation point for a changed title image.
    let next = "https://image.tmdb.org/t/p/original/next.gif";
    env.fixture
        .image("/image.tmdb.org/t/p/original/next.gif", gif(5));
    let tx = env.c.transaction().await?;
    refresh::apply(&tx, &target, Details::Movie(detail(next))).await?;
    tx.commit().await?;
    env.image("/api/v1/artwork/movie/101/poster", &gif(5)).await;
    assert_eq!(env.fixture.hits("/evil.example/fanart.gif"), 0);
    // The credits were unchanged, yet the refresh re-observed the headshot: its cached copy is
    // stale and the next request revalidates it with the provider.
    assert_eq!(
        env.scalar("SELECT stale FROM artwork_cache WHERE domain='person' AND retired=0")
            .await,
        1
    );
    env.image("/api/v1/artwork/person/55/headshot", &gif(4))
        .await;
    assert_eq!(env.fixture.hits("/image.tmdb.org/t/p/original/face.gif"), 2);
    Ok(())
}

#[tokio::test]
async fn local_title_artwork_is_preferred_and_v3_falls_back_to_the_cache() -> TestResult {
    let env = Env::new().await?;
    let library = env.root.0.join("movies");
    let folder = library.join("Movie (2020)");
    fs::create_dir_all(&folder)?;
    env.c
        .execute(
            "INSERT INTO root_folders(media_type,path) VALUES('movies',?)",
            [library.to_str().unwrap()],
        )
        .await?;
    env.c
        .execute(
            "INSERT INTO movie_metadata(id,tmdb_id,title) VALUES(7,101,'Movie')",
            (),
        )
        .await?;
    env.c
        .execute(
            "INSERT INTO movies(id,metadata_id,path) VALUES(3,7,?)",
            [folder.to_str().unwrap()],
        )
        .await?;
    env.c
        .execute(
            "INSERT INTO series(id,tvdb_id,title,path) VALUES(3,202,'Series','/tv/Series')",
            (),
        )
        .await?;
    let tv_poster = "https://artworks.thetvdb.com/banners/s.gif";
    env.fixture.image(POSTER_PATH, gif(6));
    env.fixture
        .image("/artworks.thetvdb.com/banners/s.gif", gif(7));
    env.record(
        ArtworkOwner::movie(101).unwrap(),
        &[(CoverType::Poster, POSTER)],
    )
    .await;
    env.record(
        ArtworkOwner::series(202).unwrap(),
        &[(CoverType::Poster, tv_poster)],
    )
    .await;

    // V3: a missing companion falls back to the title's provider artwork, including the
    // resized names the pinned clients request (served as original bytes).
    for name in ["poster.jpg", "poster-500.jpg", "poster-250.jpg"] {
        env.image(&format!("/radarr/api/v3/mediacover/3/{name}"), &gif(6))
            .await;
    }
    env.image("/sonarr/api/v3/mediacover/3/poster-500.jpg", &gif(7))
        .await;
    assert_eq!(
        env.status("/radarr/api/v3/mediacover/3/fanart.jpg").await,
        404
    );
    assert_eq!(
        env.status("/radarr/api/v3/mediacover/4/poster.jpg").await,
        404
    );
    assert_eq!(
        env.status("/radarr/api/v3/mediacover/3/poster-499.jpg")
            .await,
        404
    );
    // Pinned clients append `lastWrite` or `h`; one of them is accepted and ignored.
    env.image(
        "/radarr/api/v3/mediacover/3/poster.jpg?h=0123456789abcdef0123",
        &gif(6),
    )
    .await;
    env.image(
        "/radarr/api/v3/mediacover/3/poster-500.jpg?lastWrite=638712345678901234",
        &gif(6),
    )
    .await;
    for query in [
        "lastWrite=",
        "lastWrite=abc",
        "lastWrite=-1",
        "lastWrite=1&lastWrite=2",
        "lastWrite=123456789012345678901",
        "lastWrite=1&h=0123456789abcdef0123",
        "h=abcdef",
        "h=0123456789abcdef012",
        "h=0123456789abcdef01234",
        "h=0123456789ABCDEF0123",
        "h=0123456789abcdef012g",
        "h=0123456789abcdef0123&h=0123456789abcdef0123",
    ] {
        assert_eq!(
            env.status(&format!("/radarr/api/v3/mediacover/3/poster.jpg?{query}"))
                .await,
            400,
            "{query}"
        );
    }
    // The reference ignores parameters it does not declare and matches declared ones in any case.
    for query in ["H=0123456789abcdef0123", "LastWrite=1"] {
        env.image(
            &format!("/radarr/api/v3/mediacover/3/poster.jpg?{query}"),
            &gif(6),
        )
        .await;
    }
    assert_eq!(
        env.status("/radarr/api/v3/system/status?lastWrite=1").await,
        200
    );
    assert_eq!(env.fixture.hits(POSTER_PATH), 1);

    // A local companion wins on both routes and keeps its no-store semantics.
    fs::write(folder.join("poster.gif"), gif(9))?;
    let local = env.image("/api/v1/artwork/movie/101/poster", &gif(9)).await;
    assert_eq!(local["cache-control"], "private, no-store");
    assert!(local.get("etag").is_none());
    env.image("/radarr/api/v3/mediacover/3/poster-500.gif", &gif(9))
        .await;
    // A V3 request for another extension still prefers the local companion over the cache.
    let other = env
        .image("/radarr/api/v3/mediacover/3/poster.jpg", &gif(9))
        .await;
    assert_eq!(other["cache-control"], "private, no-store");
    assert_eq!(env.fixture.hits(POSTER_PATH), 1);
    Ok(())
}

#[tokio::test]
async fn invalid_downloads_leave_no_file_or_entry() -> TestResult {
    let env = Env::new().await?;
    let owner = ArtworkOwner::movie(9).unwrap();
    let path = "/api/v1/artwork/movie/9/poster";
    let oversized = {
        let mut bytes = gif(1);
        bytes.resize(8 * 1024 * 1024 + 1, 0);
        bytes
    };
    let cases = [
        Reply::Interrupted(gif(1)),
        Reply::Image {
            mime: "image/gif",
            bytes: oversized,
            etag: None,
        },
        // Declared type and bytes disagree.
        Reply::Image {
            mime: "image/png",
            bytes: gif(1),
            etag: None,
        },
        Reply::Image {
            mime: "text/html",
            bytes: b"<html></html>".to_vec(),
            etag: None,
        },
        Reply::Image {
            mime: "image/gif",
            bytes: gif(1)[..20].to_vec(),
            etag: None,
        },
        Reply::Redirect("https://evil.example/poster.gif"),
        Reply::Redirect("http://image.tmdb.org/t/p/original/plain.gif"),
        Reply::Redirect("https://127.0.0.1/poster.gif"),
    ];
    // A fresh URL per case: a failed URL cools down, and only a new source is tried at once.
    for (index, reply) in cases.into_iter().enumerate() {
        let url = format!("https://image.tmdb.org/t/p/original/case{index}.gif");
        env.fixture.set(
            &format!("/image.tmdb.org/t/p/original/case{index}.gif"),
            reply,
        );
        env.record(owner, &[(CoverType::Poster, &url)]).await;
        assert_eq!(env.status(path).await, 502, "case {index}");
        assert!(env.cache_files().is_empty(), "case {index}");
        assert_eq!(
            env.scalar("SELECT count(*) FROM artwork_cache").await,
            0,
            "case {index}"
        );
    }
    assert_eq!(env.fixture.total(), 8, "no redirect target was dialled");
    // A redirect within the allowlist is followed, and recovery needs no repair.
    env.record(owner, &[(CoverType::Poster, POSTER)]).await;
    env.fixture
        .set(POSTER_PATH, Reply::Redirect("/t/p/original/moved.gif"));
    env.fixture
        .image("/image.tmdb.org/t/p/original/moved.gif", gif(8));
    env.image(path, &gif(8)).await;
    assert_eq!(env.cache_files().len(), 1);

    // A stored source outside the policy (for example from an older backup) is never dialled.
    env.c
        .execute(
            "INSERT INTO artwork_sources(domain,owner_id,cover_type,remote_url,observed_at) VALUES('movie',10,'poster','https://evil.example/p.gif',0)",
            (),
        )
        .await?;
    let before = env.fixture.total();
    assert_eq!(env.status("/api/v1/artwork/movie/10/poster").await, 502);
    assert_eq!(env.fixture.total(), before);
    // Off-allowlist input and vector images (never served) are dropped when recorded.
    env.record(
        ArtworkOwner::movie(11).unwrap(),
        &[
            (CoverType::Poster, "https://evil.example/p.gif"),
            (
                CoverType::Clearlogo,
                "https://image.tmdb.org/t/p/w500/xslT5YyQOaqcVKAZxcoq2YbcbEf.svg",
            ),
            (CoverType::Logo, "https://image.tmdb.org/t/p/w500/LOGO.SVG"),
        ],
    )
    .await;
    assert_eq!(
        env.scalar("SELECT count(*) FROM artwork_sources WHERE owner_id=11")
            .await,
        0
    );
    Ok(())
}

/// While every download slot stays busy past the queue wait, a cached copy due for revalidation is
/// answered instead of an error. The provider is never asked for it.
#[tokio::test]
async fn a_cached_copy_is_answered_while_every_download_slot_is_busy() -> TestResult {
    let env = Env::new().await?;
    let owner = ArtworkOwner::collection(10).unwrap();
    env.fixture.image(POSTER_PATH, gif(1));
    env.record(owner, &[(CoverType::Poster, POSTER)]).await;
    env.image("/api/v1/artwork/collection/10/poster", &gif(1))
        .await;
    let thumb = "/api/v1/artwork/collection/10/thumbnail";
    let cached = env.get(thumb).await.bytes().await?;
    let mut busy = Vec::new();
    for id in 31..35_i64 {
        let source = format!("https://image.tmdb.org/t/p/original/slow{id}.gif");
        env.fixture.set(
            &format!("/image.tmdb.org/t/p/original/slow{id}.gif"),
            Reply::Trickle(gif(id as u8)),
        );
        env.record(
            ArtworkOwner::collection(id).unwrap(),
            &[(CoverType::Poster, source.as_str())],
        )
        .await;
        let (client, url) = (
            env.client.clone(),
            format!(
                "{}/api/v1/artwork/collection/{id}/{}",
                env.base,
                if id < 33 { "thumbnail" } else { "poster" }
            ),
        );
        busy.push(tokio::spawn(
            async move { client.get(url).send().await.is_ok() },
        ));
    }
    // Both thumbnail slots must be busy. The other two requests occupy ordinary download slots.

    tokio::time::timeout(Duration::from_secs(8), async {
        while env.fixture.total() < 5 {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await?;
    tokio::time::timeout(Duration::from_secs(3), env.image(thumb, &cached)).await?;

    // An unchanged source marks the copy due for revalidation.
    assert!(!env.record(owner, &[(CoverType::Poster, POSTER)]).await);
    let started = std::time::Instant::now();
    env.image("/api/v1/artwork/collection/10/poster", &gif(1))
        .await;
    assert!(started.elapsed() < Duration::from_secs(14));
    assert_eq!(env.fixture.hits(POSTER_PATH), 1);
    for request in busy {
        request.abort();
    }
    Ok(())
}

/// Eight requests for one image cause one provider request and get one answer.
///
/// The fetcher's own timeouts run on wall-clock time, so a stalled host can time out the shared
/// download. Its waiters must still share that failure; only then is another image tried. Worker
/// threads keep blocking database calls of the waiters from stalling the download itself.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_requests_share_one_download() -> TestResult {
    let env = Env::new().await?;
    env.fixture.delay_ms.store(300, Ordering::SeqCst);
    for id in 12..17_u8 {
        let path = format!("/image.tmdb.org/t/p/original/shared{id}.gif");
        env.fixture.image(&path, gif(id));
        env.record(
            ArtworkOwner::movie(i64::from(id)).unwrap(),
            &[(CoverType::Poster, format!("https:/{path}").as_str())],
        )
        .await;
        let url = format!("{}/api/v1/artwork/movie/{id}/poster", env.base);
        let requests = (0..8).map(|_| {
            let (client, url) = (env.client.clone(), url.clone());
            tokio::spawn(async move {
                let reply = client.get(url).send().await.unwrap();
                (
                    reply.status().as_u16(),
                    reply.bytes().await.unwrap().to_vec(),
                )
            })
        });
        let mut replies = Vec::new();
        for request in requests.collect::<Vec<_>>() {
            replies.push(request.await?);
        }
        assert!(
            replies.iter().all(|reply| *reply == replies[0]),
            "every request gets the shared answer"
        );
        // A connect timeout never reaches the provider.
        assert!(env.fixture.hits(&path) <= 1);
        if replies[0].0 == 502 {
            assert!(env.cache_files().is_empty());
            continue;
        }
        assert_eq!(replies[0], (200, gif(id)));
        assert_eq!(env.fixture.hits(&path), 1);
        assert_eq!(env.cache_files().len(), 1);
        return Ok(());
    }
    panic!("every shared download failed");
}

#[tokio::test]
async fn orphaned_sources_and_files_are_cleaned_up() -> TestResult {
    let env = Env::new().await?;
    env.c
        .execute(
            "INSERT INTO movie_metadata(id,tmdb_id,title) VALUES(1,21,'Kept')",
            (),
        )
        .await?;
    let kept = "https://image.tmdb.org/t/p/original/kept.gif";
    env.fixture.image(POSTER_PATH, gif(20));
    env.fixture
        .image("/image.tmdb.org/t/p/original/kept.gif", gif(21));
    env.record(
        ArtworkOwner::movie(20).unwrap(),
        &[(CoverType::Poster, POSTER)],
    )
    .await;
    env.record(
        ArtworkOwner::movie(21).unwrap(),
        &[(CoverType::Poster, kept)],
    )
    .await;
    env.image("/api/v1/artwork/movie/20/poster", &gif(20)).await;
    env.image("/api/v1/artwork/movie/21/poster", &gif(21)).await;
    let now = env.scalar("SELECT unixepoch()").await;
    // Within the retention window an unreferenced owner keeps its artwork.
    assert_eq!(artwork::retire_orphans(&env.c, now, 100).await?, 0);
    env.c
        .execute("UPDATE artwork_sources SET observed_at=0", ())
        .await?;
    // Movie 20 is referenced by no catalog row; movie 21 is.
    assert_eq!(artwork::retire_orphans(&env.c, now, 100).await?, 1);
    assert_eq!(env.scalar("SELECT owner_id FROM artwork_sources").await, 21);
    assert_eq!(env.status("/api/v1/artwork/movie/20/poster").await, 404);
    assert_eq!(artwork::purge_retired(&env.db, 100).await?, 1);
    assert_eq!(env.cache_files().len(), 1);
    env.image("/api/v1/artwork/movie/21/poster", &gif(21)).await;
    Ok(())
}

#[tokio::test]
async fn a_failed_download_cools_down_until_the_source_changes() -> TestResult {
    let env = Env::new().await?;
    let owner = ArtworkOwner::movie(30).unwrap();
    let path = "/api/v1/artwork/movie/30/poster";
    env.fixture.set(POSTER_PATH, Reply::Interrupted(gif(30)));
    env.record(owner, &[(CoverType::Poster, POSTER)]).await;
    assert_eq!(env.status(path).await, 502);
    // The provider is not asked again while the failure is fresh, even once it recovers.
    // Reasoning: a provider reply now takes 20 s, so finishing well under that proves no fetch
    // was attempted; the 15 s bound leaves room for a loaded host (2 s proved too tight).
    env.fixture.delay_ms.store(20_000, Ordering::SeqCst);
    let started = std::time::Instant::now();
    assert_eq!(env.status(path).await, 502);
    assert!(
        started.elapsed() < Duration::from_secs(15),
        "answered without waiting on the provider"
    );
    env.fixture.delay_ms.store(0, Ordering::SeqCst);
    env.fixture.image(POSTER_PATH, gif(30));
    assert_eq!(env.status(path).await, 502);
    assert_eq!(env.fixture.hits(POSTER_PATH), 1);
    // Re-recording the same URL keeps the cooldown; a refresh with a new URL ends it.
    env.record(owner, &[(CoverType::Poster, POSTER)]).await;
    assert_eq!(env.status(path).await, 502);
    let next = "https://image.tmdb.org/t/p/original/next.gif";
    env.fixture
        .image("/image.tmdb.org/t/p/original/next.gif", gif(31));
    env.record(owner, &[(CoverType::Poster, next)]).await;
    env.image(path, &gif(31)).await;
    // Other keys were never affected.
    env.record(
        ArtworkOwner::movie(31).unwrap(),
        &[(CoverType::Poster, POSTER)],
    )
    .await;
    env.image("/api/v1/artwork/movie/31/poster", &gif(30)).await;
    assert_eq!(env.fixture.hits(POSTER_PATH), 2);
    Ok(())
}

#[tokio::test]
async fn missing_or_altered_cache_files_are_refetched_not_errors() -> TestResult {
    let env = Env::new().await?;
    let owner = ArtworkOwner::movie(40).unwrap();
    let path = "/api/v1/artwork/movie/40/poster";
    env.fixture.image(POSTER_PATH, gif(40));
    env.record(owner, &[(CoverType::Poster, POSTER)]).await;
    env.image(path, &gif(40)).await;
    let dir = artwork::cache_dir(&env.db).expect("a local database has a cache");
    // A restore into a fresh data directory: rows survive, the files do not.
    fs::remove_dir_all(&dir)?;
    env.image(path, &gif(40)).await;
    assert_eq!(env.fixture.hits(POSTER_PATH), 2);
    assert_eq!(
        env.scalar("SELECT count(*) FROM artwork_cache WHERE retired=1")
            .await,
        1
    );
    assert_eq!(
        env.scalar("SELECT count(*) FROM artwork_cache WHERE retired=0")
            .await,
        1
    );
    // A file whose bytes no longer match the recorded digest is never served.
    let live = env.cache_files();
    assert_eq!(live.len(), 1);
    let mut altered = gif(40);
    altered[13] = 41;
    fs::write(dir.join(&live[0]), &altered)?;
    env.image(path, &gif(40)).await;
    assert_eq!(env.fixture.hits(POSTER_PATH), 3);
    // Retired rows whose files are already gone are cleaned up without error.
    assert_eq!(artwork::purge_retired(&env.db, 100).await?, 2);
    assert_eq!(env.scalar("SELECT count(*) FROM artwork_cache").await, 1);
    assert_eq!(env.cache_files().len(), 1);
    Ok(())
}

#[tokio::test]
async fn series_refresh_records_skyhook_images() -> TestResult {
    let env = Env::new().await?;
    // Trimmed live SkyHook document for TVDB 81189: title images are camelCase {coverType,url}
    // on artworks.thetvdb.com. Season posters and episode stills have their own identity.
    env.fixture.set(
        "/shows/en/81189",
        Reply::Json(include_str!("../fixtures/artwork/skyhook-show-81189.json")),
    );
    env.fixture.image(
        "/artworks.thetvdb.com/banners/posters/81189-10.jpg",
        gif(50),
    );
    env.c
        .execute_batch(
            "INSERT INTO quality_profiles(id,media_type,name) VALUES(1,'tv','Local');
             INSERT INTO series(id,tvdb_id,title,path,monitored) VALUES(1,81189,'Old title','/tv/Show',0);
             INSERT INTO library_settings(media_type,series_id,quality_profile_id,series_type,season_folder,monitor_new_items) VALUES('tv',1,1,'standard',1,'none');",
        )
        .await?;
    let origin = format!("http://127.0.0.1:{}/", env.fixture_port);
    let metadata = hrrdarr::metadata::MetadataClient::with_origins(&origin, &origin)?;
    let mut details = metadata.series(81189).await?;
    // The native and generated library details must not disclose provider URLs.
    assert!(!serde_json::to_string(&details)?.contains("artworks.thetvdb.com"));
    let target = refresh::capture(&env.c, Target::Tv { series_id: 1 }).await?;
    let tx = env.c.transaction().await?;
    refresh::apply(&tx, &target, Details::Series(details.clone())).await?;
    tx.commit().await?;
    assert_eq!(
        env.scalar("SELECT count(*) FROM season_posters WHERE series_id=1")
            .await,
        6
    );
    assert_eq!(env.scalar("SELECT count(*) FROM season_posters WHERE series_id=1 AND season=0 AND url='https://artworks.thetvdb.com/banners/seasons/81189-0.jpg'").await,1);
    assert_eq!(env.scalar("SELECT count(*) FROM episode_stills s JOIN episodes e ON e.id=s.episode_id WHERE e.series_id=1 AND e.tvdb_id=3859781 AND s.url='https://artworks.thetvdb.com/banners/episodes/81189/3859781.jpg'").await,1);
    // A sparse refresh preserves unrelated seasons. Reject a forbidden host and an SVG
    // even if a caller supplied the normalized graph directly.
    details.season_posters = [(0, Some("https://image.tmdb.org/bad.svg".to_owned()))].into();
    details.episode_stills = [(
        3859781,
        Some("https://invalid.example/still.jpg".to_owned()),
    )]
    .into();
    let tx = env.c.transaction().await?;
    refresh::apply(&tx, &target, Details::Series(details)).await?;
    tx.commit().await?;
    assert_eq!(
        env.scalar("SELECT count(*) FROM season_posters WHERE series_id=1 AND season>0")
            .await,
        5
    );
    assert_eq!(
        env.scalar("SELECT count(*) FROM season_posters WHERE season=0")
            .await,
        0
    );
    assert_eq!(env.scalar("SELECT count(*) FROM episode_stills").await, 0);
    let mut rows = env
        .c
        .query(
            "SELECT cover_type,remote_url FROM artwork_sources WHERE domain='series' AND owner_id=81189 ORDER BY cover_type",
            (),
        )
        .await?;
    let mut recorded = Vec::new();
    while let Some(row) = rows.next().await? {
        recorded.push((row.get::<String>(0)?, row.get::<String>(1)?));
    }
    assert_eq!(
        recorded,
        [
            (
                "banner",
                "https://artworks.thetvdb.com/banners/graphical/81189-g21.jpg"
            ),
            (
                "fanart",
                "https://artworks.thetvdb.com/banners/fanart/original/81189-21.jpg"
            ),
            (
                "poster",
                "https://artworks.thetvdb.com/banners/posters/81189-10.jpg"
            ),
        ]
        .map(|(c, u)| (c.to_owned(), u.to_owned()))
    );
    assert_eq!(env.scalar("SELECT count(*) FROM artwork_sources").await, 3);
    env.image("/api/v1/artwork/series/81189/poster", &gif(50))
        .await;
    // The equally numbered movie owner has nothing.
    assert_eq!(env.status("/api/v1/artwork/movie/81189/poster").await, 404);
    Ok(())
}

#[tokio::test]
async fn databases_sharing_a_directory_never_purge_each_others_artwork() -> TestResult {
    let root = Sandbox(std::env::temp_dir().join(format!("artwork-pair-{}", uuid::Uuid::new_v4())));
    fs::create_dir(&root.0)?;
    let a = Database::open_local(root.0.join("a.db")).await?;
    let b = Database::open_local(root.0.join("b.db")).await?;
    let (dir_a, dir_b) = (
        artwork::cache_dir(&a).unwrap(),
        artwork::cache_dir(&b).unwrap(),
    );
    assert_ne!(dir_a, dir_b, "each database owns its cache directory");
    assert_eq!(dir_b.file_name().unwrap(), "b.db-artwork-cache");
    // A published file of b's that b's table no longer knows, old enough to count as a stray.
    fs::create_dir(&dir_b)?;
    let name = "0123456789abcdef0123456789abcdef";
    let file = fs::File::create(dir_b.join(name))?;
    file.set_modified(std::time::SystemTime::now() - Duration::from_secs(2 * 60 * 60))?;
    drop(file);
    // Purging a must not see, let alone remove, anything of b's.
    assert_eq!(artwork::purge_retired(&a, 100).await?, 0);
    assert!(dir_b.join(name).exists(), "a's purge left b's file alone");
    // The file is a genuine stray for b: b's own purge removes it.
    assert_eq!(artwork::purge_retired(&b, 100).await?, 1);
    assert!(!dir_b.join(name).exists());
    Ok(())
}

#[tokio::test]
async fn a_source_replaced_during_its_download_is_not_served() -> TestResult {
    let env = Env::new().await?;
    let owner = ArtworkOwner::movie(60).unwrap();
    let url = format!("{}/api/v1/artwork/movie/60/poster", env.base);
    env.fixture.image(POSTER_PATH, gif(60));
    // The provider holds the download until the replacement has committed, however long that takes.
    env.fixture.held.store(true, Ordering::SeqCst);
    env.record(owner, &[(CoverType::Poster, POSTER)]).await;
    let request = tokio::spawn(env.client.get(url).send());
    // The provider has the request; a refresh now records a different poster.
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    while env.fixture.hits(POSTER_PATH) == 0 {
        assert!(
            std::time::Instant::now() < deadline,
            "download never started"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let next = "https://image.tmdb.org/t/p/original/next.gif";
    env.fixture
        .image("/image.tmdb.org/t/p/original/next.gif", gif(61));
    env.record(owner, &[(CoverType::Poster, next)]).await;
    // Only now does the old download get its bytes. `notify_one` keeps the permit if the
    // provider has not reached its wait yet.
    env.fixture.held.store(false, Ordering::SeqCst);
    env.fixture.release.notify_one();
    // The superseded bytes are neither served nor cached.
    assert_eq!(request.await??.status(), 409);
    assert!(env.cache_files().is_empty());
    assert_eq!(env.scalar("SELECT count(*) FROM artwork_cache").await, 0);
    env.image("/api/v1/artwork/movie/60/poster", &gif(61)).await;
    Ok(())
}

#[tokio::test]
async fn collection_thumbnail_preserves_the_original_and_tracks_content() -> TestResult {
    let env = Env::new().await?;
    let owner = ArtworkOwner::collection(10).unwrap();
    let image = image::RgbImage::from_fn(640, 960, |x, y| {
        image::Rgb([x as u8, y as u8, (x * y) as u8])
    });
    let mut original = std::io::Cursor::new(Vec::new());
    image
        .write_to(&mut original, image::ImageFormat::WebP)
        .unwrap();
    let original = original.into_inner();
    env.fixture.set(
        POSTER_PATH,
        Reply::Image {
            mime: "image/webp",
            bytes: original.clone(),
            etag: None,
        },
    );
    env.record(owner, &[(CoverType::Poster, POSTER)]).await;
    let path = "/api/v1/artwork/collection/10/thumbnail";
    let response = env.get(path).await;
    assert_eq!(response.status(), 200);
    assert_eq!(response.headers()["content-type"], "image/png");
    let etag = response.headers()["etag"].clone();
    let bytes = response.bytes().await.unwrap();
    assert!(bytes.len() < original.len());
    let decoded = image::load_from_memory(&bytes).unwrap();
    assert_eq!((decoded.width(), decoded.height()), (64, 96));
    env.image(path, &bytes).await;
    let full = env
        .image("/api/v1/artwork/collection/10/poster", &original)
        .await;
    assert_ne!(full["etag"], etag);
    assert_eq!(env.fixture.hits(POSTER_PATH), 1);
    env.fixture.image(POSTER_PATH, gif(2));
    env.record(owner, &[(CoverType::Poster, POSTER)]).await;
    assert_ne!(env.get(path).await.headers()["etag"], etag);
    assert_eq!(env.status("/api/v1/artwork/movie/10/thumbnail").await, 404);
    Ok(())
}

/// A photograph-like WebP with the given size and shade.
fn picture(width: u32, height: u32, shade: u8) -> Vec<u8> {
    let mut bytes = std::io::Cursor::new(Vec::new());
    image::RgbImage::from_fn(width, height, |x, y| image::Rgb([x as u8, y as u8, shade]))
        .write_to(&mut bytes, image::ImageFormat::WebP)
        .unwrap();
    bytes.into_inner()
}

#[tokio::test]
async fn titles_and_people_have_small_copies_and_a_local_poster_comes_first() -> TestResult {
    let env = Env::new().await?;
    let webp = |bytes| Reply::Image {
        mime: "image/webp",
        bytes,
        etag: None,
    };
    let face = "https://image.tmdb.org/t/p/original/face.webp";
    let film = ArtworkOwner::movie(101).unwrap();
    env.fixture.set(POSTER_PATH, webp(picture(900, 1350, 0)));
    env.fixture.set(
        "/image.tmdb.org/t/p/original/face.webp",
        webp(picture(100, 150, 0)),
    );
    env.record(film, &[(CoverType::Poster, POSTER)]).await;
    let person = ArtworkOwner::person(5).unwrap();
    env.record(person, &[(CoverType::Headshot, face)]).await;
    let small = async |path: &str| {
        let reply = env.get(path).await;
        assert_eq!(reply.status(), 200, "{path}");
        assert_eq!(reply.headers()["content-type"], "image/jpeg");
        let private = reply.headers()["cache-control"] == "private, no-store";
        let decoded = image::load_from_memory(&reply.bytes().await.unwrap()).unwrap();
        (
            decoded.width(),
            decoded.height(),
            decoded.to_rgb8().get_pixel(0, 0)[2],
            private,
        )
    };
    let path = "/api/v1/artwork/movie/101/thumbnail";
    let (width, height, blue, private) = small(path).await;
    assert_eq!((width, height, private), (192, 288, false));
    assert!(blue < 40, "{blue}");
    // An original smaller than the box is not enlarged.
    let (width, height, ..) = small("/api/v1/artwork/person/5/thumbnail").await;
    assert_eq!((width, height), (100, 150));

    // Once the library has its own poster, the copy follows it and clients do not keep it.
    let library = env.root.0.join("movies");
    let folder = library.join("Movie (2020)");
    fs::create_dir_all(&folder)?;
    let mut local = std::io::Cursor::new(Vec::new());
    image::RgbImage::from_pixel(600, 900, image::Rgb([0, 0, 255]))
        .write_to(&mut local, image::ImageFormat::Jpeg)?;
    fs::write(folder.join("poster.jpg"), local.into_inner())?;
    let (library, folder) = (library.to_str().unwrap(), folder.to_str().unwrap());
    for (sql, value) in [
        (
            "INSERT INTO root_folders(media_type,path) VALUES('movies',?)",
            library,
        ),
        (
            "INSERT INTO movie_metadata(id,tmdb_id,title,overview) VALUES(7,101,'Movie',?)",
            "Plot",
        ),
        (
            "INSERT INTO movies(id,metadata_id,path) VALUES(3,7,?)",
            folder,
        ),
    ] {
        env.c.execute(sql, [value]).await?;
    }
    let (width, height, blue, private) = small(path).await;
    assert_eq!((width, height, private), (192, 288, true));
    assert!(blue > 200, "{blue}");
    Ok(())
}
