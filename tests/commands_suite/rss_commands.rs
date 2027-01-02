use axum::{
    body::Bytes,
    extract::{OriginalUri, State},
    http::{HeaderMap, Method, StatusCode},
    response::{IntoResponse, Response},
};
use hrrdarr::{commands, db::Database, providers};
use serde_json::{Value, json};
use std::{
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU8, Ordering},
    },
    time::Duration,
};

/// Hang detector scale for waits on the real workers (issue #38). The suite runs scenarios side by
/// side, each slowed several-fold by the others, so a window sized for an idle host expires without
/// anything being wrong. A passing wait returns as soon as its state holds.
fn hang(seconds: u64) -> Duration {
    Duration::from_secs(seconds * 4)
}
struct Scratch(PathBuf);
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
/// Scenarios that drive the real one-step-per-second workers at once. All run in one process, and
/// side by side they starve each other's workers and HTTP mocks (issue #38); a few at a time keep
/// every scenario near its idle-host speed. The permit lives as long as the scenario's server.
static SCENARIOS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(6);
struct Server(
    tokio::task::JoinHandle<()>,
    Option<tokio::sync::SemaphorePermit<'static>>,
    Option<tokio::sync::oneshot::Sender<()>>,
);
impl Server {
    async fn stop(mut self) {
        // Let connection tasks release their routers and DB handles before reopening.
        self.2.take().unwrap().send(()).unwrap();
        tokio::time::timeout(hang(6), &mut self.0)
            .await
            .expect("HTTP fixture did not drain")
            .unwrap();
    }
}
impl Drop for Server {
    fn drop(&mut self) {
        self.0.abort();
    }
}
#[derive(Default)]
struct Remote {
    stop: Mutex<interruptions::Stop>,
    items: Mutex<Vec<Value>>,
    adds: Mutex<Vec<String>>,
    indexer_requests: Mutex<Vec<String>>,
    mode: AtomicU8,
    v2: AtomicU8,
    date: Mutex<Option<String>>,
    endpoint: Mutex<String>,
    extra_feed: Mutex<String>,
    feed_override: Mutex<Option<(String, String)>>,
    torrent_requests: AtomicU8,
    torrent_barrier_limit: AtomicU8,
    torrent_change_after: AtomicU8,
    submission_barrier_db: Mutex<Option<std::sync::Weak<Database>>>,
    started: tokio::sync::Notify,
    release: tokio::sync::Notify,
}
const TV: &str = "1111111111111111111111111111111111111111";
const MOVIE: &str = "2222222222222222222222222222222222222222";
fn item(hash: &str, category: &str) -> Value {
    json!({"hash":hash,"infohash_v1":hash,"infohash_v2":"","category":category,"name":"safe item","state":"downloading","progress":0.5,"size":100,"amount_left":50,"dlspeed":2,"upspeed":1,"eta":25,"ratio":0.2,"seeding_time":0,"priority":5,"force_start":false,"ratio_limit":-2.0,"seeding_time_limit":-2,"inactive_seeding_time_limit":-1,"seq_dl":false,"f_l_piece_prio":false,"auto_tmm":false,"tags":""})
}
async fn remote(
    State(s): State<Arc<Remote>>,
    method: Method,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let q: std::collections::HashMap<_, _> =
        url::form_urlencoded::parse(uri.query().unwrap_or("").as_bytes())
            .into_owned()
            .collect();
    if uri.path() == "/api" || uri.path() == "/" {
        s.indexer_requests.lock().unwrap().push(uri.to_string());
        if s.mode.load(Ordering::SeqCst) == 8 {
            return (
                StatusCode::TOO_MANY_REQUESTS,
                [("retry-after", "120")],
                "PRIVATE_RSS_LOCATOR",
            )
                .into_response();
        }
        if q.get("t").is_some_and(|v| v == "caps") {
            return r#"<caps><limits max="100" default="100"/><searching><search available="yes" supportedParams="q"/><tv-search available="yes" supportedParams="q,tvdbid,season,ep"/><movie-search available="yes" supportedParams="q,tmdbid"/></searching><categories><category id="5000"><subcat id="5030"/></category><category id="2000"><subcat id="2030"/></category></categories></caps>"#.into_response();
        }
        let tv = q.get("cat").is_some_and(|v| v.contains("5030"));
        let (title, hash, cat) = if tv {
            ("Harbor.S01E01.1080p.WEB-DL", TV, 5030)
        } else {
            ("Harbor.2020.1080p.WEB-DL", MOVIE, 2030)
        };
        let override_release = s.feed_override.lock().unwrap().clone();
        let (title, hash) = override_release
            .as_ref()
            .map(|(title, hash)| (title.as_str(), hash.as_str()))
            .unwrap_or((title, hash));
        let hash = match s.mode.load(Ordering::SeqCst) {
            6 => "3333333333333333333333333333333333333333",
            7 => TV,
            _ => hash,
        };
        let date = s
            .date
            .lock()
            .unwrap()
            .clone()
            .unwrap_or_else(|| "Mon, 01 Jan 2024 12:00:00 +0000".into());
        let link = format!(
            "{}/torrent?passkey=PRIVATE_RSS_LOCATOR",
            s.endpoint.lock().unwrap()
        );
        let magnet = if matches!(s.mode.load(Ordering::SeqCst), 4 | 9 | 10) {
            String::new()
        } else if s.v2.load(Ordering::SeqCst) == 1 {
            let v2 = if tv { "a".repeat(64) } else { "b".repeat(64) };
            format!(r#"<torznab:attr name="magneturl" value="magnet:?xt=urn:btmh:1220{v2}"/>"#)
        } else {
            format!(r#"<torznab:attr name="magneturl" value="magnet:?xt=urn:btih:{hash}"/>"#)
        };
        let missing = if s.mode.load(Ordering::SeqCst) == 5 {
            format!(
                r#"<item><guid>PRIVATE_RSS_GUID-missing</guid><pubDate>{date}</pubDate><link>{link}</link>{magnet}<torznab:attr name="category" value="{cat}"/><torznab:attr name="size" value="1073741824"/></item>"#
            )
        } else {
            String::new()
        };
        let extra = s.extra_feed.lock().unwrap().clone();
        return format!(r#"<rss xmlns:torznab="http://torznab.com/schemas/2015/feed"><channel><item><title>{title}</title><guid>PRIVATE_RSS_GUID-{hash}</guid><pubDate>{date}</pubDate><link>{link}</link>{magnet}<torznab:attr name="category" value="{cat}"/><torznab:attr name="size" value="1073741824"/></item>{missing}{extra}</channel></rss>"#).into_response();
    }
    if uri.path() == "/torrent" {
        let request = s.torrent_requests.fetch_add(1, Ordering::SeqCst);
        if s.mode.load(Ordering::SeqCst) == 9 {
            return b"invalid torrent".to_vec().into_response();
        }
        if s.mode.load(Ordering::SeqCst) == 10 {
            let name = if request < 2 { "x" } else { "y" };
            return format!("d4:infod6:lengthi1e4:name1:{name}12:piece lengthi16384e6:pieces20:aaaaaaaaaaaaaaaaaaaaee").into_response();
        }
        let limit = s.torrent_barrier_limit.load(Ordering::SeqCst);
        if limit == 0 || request < limit {
            s.started.notify_one();
            s.release.notified().await;
        }
        let change_after = s.torrent_change_after.load(Ordering::SeqCst);
        let name = if change_after > 0 && request >= change_after {
            "y"
        } else {
            "x"
        };
        return format!("d4:infod6:lengthi1e4:name1:{name}12:piece lengthi16384e6:pieces20:aaaaaaaaaaaaaaaaaaaaee").into_response();
    }
    if uri.path().ends_with("auth/login") {
        return if s.mode.load(Ordering::SeqCst) == 13 {
            "Fails."
        } else {
            "Ok."
        }
        .into_response();
    }
    if uri.path().ends_with("webapiVersion") {
        if s.mode.load(Ordering::SeqCst) == 14 {
            let db = s
                .submission_barrier_db
                .lock()
                .unwrap()
                .as_ref()
                .and_then(std::sync::Weak::upgrade);
            // Startup health uses this endpoint too. Only pause the real
            // submission after its durable intent, never an earlier probe.
            let submitting = if let Some(db) = db {
                db.connect()
                    .await
                    .unwrap()
                    .query(
                        "SELECT EXISTS(SELECT 1 FROM rss_candidates WHERE status='submitting')",
                        (),
                    )
                    .await
                    .unwrap()
                    .next()
                    .await
                    .unwrap()
                    .unwrap()
                    .get::<i64>(0)
                    .unwrap()
                    == 1
            } else {
                false
            };
            if submitting {
                s.started.notify_one();
                s.release.notified().await;
                return StatusCode::SERVICE_UNAVAILABLE.into_response();
            }
        }
        if s.mode.load(Ordering::SeqCst) == 13 {
            return StatusCode::FORBIDDEN.into_response();
        }
        if s.mode.load(Ordering::SeqCst) == 12 {
            return StatusCode::SERVICE_UNAVAILABLE.into_response();
        }
        return "2.8.4".into_response();
    }
    if uri.path().ends_with("preferences") {
        return axum::Json(json!({"queueing_enabled":true,"dht":true,"save_path":"/remote","max_ratio_enabled":false,"max_ratio":-1,"max_seeding_time_enabled":false,"max_seeding_time":-1,"max_ratio_act":0})).into_response();
    }
    if uri.path().ends_with("categories") {
        return axum::Json(
            json!({"tv":{"savePath":"/remote/tv"},"movies":{"savePath":"/remote/movies"}}),
        )
        .into_response();
    }
    if uri.path().ends_with("torrents/info") {
        // On the fixture's v2-capable API the pre-add identity scan reads
        // all aliases. Category and settings probes also run during startup.
        if q.len() == 1 && q.get("limit").is_some_and(|v| v == "500") {
            s.pause(interruptions::Stop::BeforeAdd).await;
        }
        if s.mode.load(Ordering::SeqCst) == 11 && !s.adds.lock().unwrap().is_empty() {
            return StatusCode::SERVICE_UNAVAILABLE.into_response();
        }
        let items = s
            .items
            .lock()
            .unwrap()
            .iter()
            .filter(|v| {
                q.get("category")
                    .is_none_or(|cat| v["category"] == cat.as_str())
                    && q.get("hashes").is_none_or(|hashes| {
                        hashes
                            .split('|')
                            .any(|hash| v["hash"] == hash || v["infohash_v2"] == hash)
                    })
            })
            .cloned()
            .collect::<Vec<_>>();
        return axum::Json(items).into_response();
    }
    if uri.path().ends_with("torrents/add") {
        assert_eq!(method, Method::POST);
        let multipart = headers
            .get("content-type")
            .and_then(|header| header.to_str().ok())
            .and_then(|header| header.split("boundary=").nth(1));
        // A successful file-based preparation posts multipart bytes; earlier mode4
        // coverage fenced before POST. Preserve the existing magnet form path too.
        let pairs: std::collections::HashMap<String, String> = if let Some(boundary) = multipart {
            let body = std::str::from_utf8(&body).unwrap();
            assert!(body.contains("name=\"torrents\"; filename="));
            assert!(body.contains("d4:infod6:lengthi1e4:name1:x12:piece lengthi16384e6:pieces20:aaaaaaaaaaaaaaaaaaaaee"));
            body.split(&format!("--{boundary}"))
                .filter_map(|part| {
                    let (head, value) = part.split_once("\r\n\r\n")?;
                    if head.contains("filename=") {
                        return None;
                    }
                    let name = head.split("name=\"").nth(1)?.split('"').next()?;
                    Some((name.to_owned(), value.trim_end_matches("\r\n").to_owned()))
                })
                .collect()
        } else {
            url::form_urlencoded::parse(&body).into_owned().collect()
        };
        let category = pairs.get("category").unwrap();
        assert!(matches!(category.as_str(), "tv" | "movies"));
        // SHA1 of the exact bencoded info dictionary served by /torrent. Remote
        // presence must describe the uploaded bytes, not the magnet-only fixture ID.
        let magnet_hash = pairs
            .get("urls")
            .and_then(|v| url::Url::parse(v).ok())
            .and_then(|u| {
                u.query_pairs()
                    .find(|(k, v)| k == "xt" && v.starts_with("urn:btih:"))
                    .map(|(_, v)| v.trim_start_matches("urn:btih:").to_owned())
            });
        let hash = if multipart.is_some() {
            "fd1ecef9f83ef3d11c63557b271320a134a6add7"
        } else if let Some(hash) = magnet_hash.as_deref() {
            hash
        } else if category == "tv" {
            TV
        } else {
            MOVIE
        };
        s.adds.lock().unwrap().push(hash.into());
        let mode = s.mode.load(Ordering::SeqCst);
        if mode != 2 {
            let mut added = item(hash, category);
            if s.v2.load(Ordering::SeqCst) == 1 {
                let character = if category == "tv" { "a" } else { "b" };
                added["hash"] = json!(character.repeat(40));
                added["infohash_v1"] = json!("");
                added["infohash_v2"] = json!(character.repeat(64));
            }
            s.items.lock().unwrap().push(added);
        }
        s.pause(interruptions::Stop::AfterAdd).await;
        if matches!(mode, 1 | 2) {
            s.started.notify_one();
            s.release.notified().await;
        }
        return "Ok.".into_response();
    }
    (StatusCode::NOT_FOUND, "unexpected owned mock request").into_response()
}
async fn serve(app: axum::Router) -> (String, Server) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let (stop, stopped) = tokio::sync::oneshot::channel();
    let task = tokio::spawn(async move {
        axum::serve(listener, app)
            .with_graceful_shutdown(async {
                let _ = stopped.await;
            })
            .await
            .unwrap()
    });
    (base, Server(task, None, Some(stop)))
}
async fn request(base: &str, method: &str, path: &str, body: Value) -> (u16, Value) {
    let response = reqwest::Client::builder()
        .no_proxy()
        .timeout(hang(6))
        .build()
        .unwrap()
        .request(method.parse().unwrap(), format!("{base}{path}"))
        .header("content-type", "application/json")
        .body(body.to_string())
        .send()
        .await
        .unwrap_or_else(|error| {
            panic!(
                "owned HTTP request {method} {path} failed: {}",
                error.without_url()
            )
        });
    let status = response.status().as_u16();
    let text = response.text().await.unwrap();
    assert!(
        !text.contains("PRIVATE_RSS_GUID") && !text.contains("PRIVATE_RSS_LOCATOR"),
        "private feed facts cannot enter API responses"
    );
    (
        status,
        if status == 204 {
            Value::Null
        } else {
            serde_json::from_str(&text).unwrap_or_else(|_| panic!("{status} {text}"))
        },
    )
}
async fn app(db: Arc<Database>) -> (String, Server, providers::RefreshClient) {
    let permit = SCENARIOS.acquire().await.unwrap();
    let key = Arc::new(providers::CredentialKey::from_hex(&"11".repeat(32)).unwrap());
    let (router, client) = providers::router_with_refresh(db.clone(), Some(key));
    let (base, mut server) = serve(
        router
            .merge(commands::router(db.clone()))
            .merge(hrrdarr::search::router(db.clone(), client.clone()))
            .merge(hrrdarr::delay_profiles::router(db.clone()))
            .merge(hrrdarr::release_profiles::router(db)),
    )
    .await;
    server.1 = Some(permit);
    (base, server, client)
}
async fn until(base: &str, id: &Value) -> Value {
    tokio::time::timeout(hang(18), async {
        loop {
            let (code, v) = request(
                base,
                "GET",
                &format!("/api/v1/rss/commands/{}", id.as_str().unwrap()),
                Value::Null,
            )
            .await;
            assert_eq!(code, 200, "{v}");
            if matches!(
                v["status"].as_str(),
                Some("succeeded" | "failed" | "cancelled")
            ) {
                return v;
            }
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    })
    .await
    .expect("RSS settlement deadline")
}
#[path = "../support/paired_rss_seed.rs"]
mod paired_rss_seed;
use paired_rss_seed::seed;
async fn providers(base: &str, remote: &str) -> (Value, Value) {
    let mut values = Vec::new();
    for settings in [
        json!({"implementation":"torznab","endpoint":remote,"tv":{"categories":[5030],"anime_categories":[]},"movies":{"categories":[2030]}}),
        json!({"implementation":"qbittorrent","endpoint":remote,"tv":{"category":"tv","imported_category":null,"recent_priority":0,"older_priority":0},"movies":{"category":"movies","imported_category":null,"recent_priority":0,"older_priority":0}}),
    ] {
        let (code, value) = request(
            base,
            "POST",
            "/api/v1/providers",
            json!({"name":format!("owned {}",uuid::Uuid::new_v4()),"enabled":true,"priority":1,"settings":settings}),
        )
        .await;
        assert_eq!(code, 201, "{value}");
        values.push(value)
    }
    (values.remove(0), values.remove(0))
}
async fn bind_client(base: &str, indexer: &Value, media: &str, client: &Value) -> Value {
    let mut settings = indexer["settings"].clone();
    settings[media]["download_client_id"] = client["id"].clone();
    let (code, updated) = request(
        base, "PUT", &format!("/api/v1/providers/{}", indexer["id"].as_str().unwrap()),
        json!({"revision":indexer["revision"],"name":indexer["name"],"enabled":true,"priority":1,"settings":settings}),
    ).await;
    assert_eq!(code, 200, "{updated}");
    updated
}
fn target(indexer: &Value, client: &Value, media: &str) -> Value {
    json!({"media_type":media,"indexer_id":indexer["id"],"indexer_revision":indexer["revision"],"client_id":client["id"],"client_revision":client["revision"]})
}
async fn enqueue(base: &str, target: Value) -> Value {
    let (code, v) = request(
        base,
        "POST",
        "/api/v1/rss/commands",
        json!({"target":target,"priority":"normal"}),
    )
    .await;
    assert_eq!(code, 202, "{v}");
    v
}
#[tokio::test]
async fn rss_grabs_both_domains_and_replay_does_not_duplicate_submissions() {
    let scratch =
        Scratch(std::env::temp_dir().join(format!("hrrdarr-rss-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir(&scratch.0).unwrap();
    let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
    seed(&db).await;
    let remote_state = Arc::new(Remote::default());
    let (remote_base, _remote_server) = serve(
        axum::Router::new()
            .fallback(remote)
            .with_state(remote_state.clone()),
    )
    .await;
    *remote_state.endpoint.lock().unwrap() = remote_base.clone();
    let (base, _server, client) = app(db.clone()).await;
    let (indexer, download) = providers(&base, &remote_base).await;
    let indexer = bind_client(&base, &indexer, "tv", &download).await;
    let indexer = bind_client(&base, &indexer, "movies", &download).await;
    let c = db.connect().await.unwrap();
    let timestamp = chrono::Utc::now().timestamp();
    // Seed persisted outage history; the new sends and their recovery below use real loopback HTTP.
    for media in ["tv", "movies"] {
        c.execute("INSERT INTO download_client_status(provider_id,media_type,config_revision,escalation_level,initial_failure_at,last_failure_at,disabled_until,next_health_at) VALUES(?,?,?,3,?,?,?,?)",libsql::params![download["id"].as_str().unwrap(),media,download["revision"].as_i64().unwrap(),timestamp-600,timestamp-10,timestamp+900,timestamp+900]).await.unwrap();
    }
    // 0272 advances even distant polls after a grab; suppressing the schedule keeps
    // completed_download_handling::startup from re-enabling it so only fresh sends
    // can decrement the backoff history under test.
    assert_eq!(
        c.execute(
            "UPDATE download_refresh_schedules SET enabled=0,intent='suppressed',requested_enabled=NULL WHERE provider_id=?",
            [download["id"].as_str().unwrap()]
        )
        .await
        .unwrap(),
        2
    );
    async fn backoff(c: &libsql::Connection, media: &str) -> (i64, Option<i64>) {
        let row = c.query("SELECT escalation_level,disabled_until FROM download_client_status WHERE media_type=?",[media]).await.unwrap().next().await.unwrap().unwrap();
        (row.get(0).unwrap(), row.get(1).unwrap())
    }
    let runtime = commands::start(db.clone(), client).await.unwrap();
    for media in ["tv", "movies"] {
        let command = enqueue(&base, target(&indexer, &download, media)).await;
        let done = until(&base, &command["id"]).await;
        assert_eq!(done["status"], "succeeded", "{done}");
        assert_eq!(done["observed"], 1, "{done}");
        assert_eq!(
            backoff(&c, media).await,
            (2, None),
            "a fresh accepted send recovers only its scope"
        );
        if media == "tv" {
            assert_eq!(
                backoff(&c, "movies").await,
                (3, Some(timestamp + 900)),
                "TV submission must leave movie backoff intact"
            );
        } else {
            assert_eq!(backoff(&c, "tv").await, (2, None));
        }
        let (_, receipts) = request(
            &base,
            "GET",
            &format!(
                "/api/v1/rss/candidates?command_id={}",
                command["id"].as_str().unwrap()
            ),
            Value::Null,
        )
        .await;
        assert_eq!(receipts["items"][0]["target"]["media_type"], media);
        let idfield = if media == "tv" {
            "series_id"
        } else {
            "movie_id"
        };
        assert_eq!(
            receipts["items"][0]["target"][idfield], 1,
            "equal numeric IDs retain their domain"
        );
        let replay = enqueue(&base, target(&indexer, &download, media)).await;
        assert_eq!(until(&base, &replay["id"]).await["status"], "succeeded");
        assert_eq!(
            backoff(&c, media).await,
            (2, None),
            "replay must not publish another fresh-send recovery"
        );
    }
    assert_eq!(remote_state.adds.lock().unwrap().as_slice(), [TV, MOVIE]);
    runtime.shutdown().await;
}

struct CapacityCase {
    driver: commands::Driver,
    c: hrrdarr::db::PooledConnection,
    base: String,
    server: Server,
    indexer: Value,
    download: Value,
    remote: Arc<Remote>,
    _peer: Server,
    scratch: Scratch,
}

async fn scalar(c: &libsql::Connection, sql: &str) -> i64 {
    c.query(sql, ())
        .await
        .unwrap()
        .next()
        .await
        .unwrap()
        .unwrap()
        .get(0)
        .unwrap()
}

impl CapacityCase {
    async fn new() -> Self {
        let scratch = Scratch(
            std::env::temp_dir().join(format!("hrrdarr-rss-slots-{}", uuid::Uuid::new_v4())),
        );
        std::fs::create_dir(&scratch.0).unwrap();
        let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
        seed(&db).await;
        let state = Arc::new(Remote::default());
        let (endpoint, peer) = serve(
            axum::Router::new()
                .fallback(remote)
                .with_state(state.clone()),
        )
        .await;
        *state.endpoint.lock().unwrap() = endpoint.clone();
        let (base, server, client) = app(db.clone()).await;
        let (indexer, download) = providers(&base, &endpoint).await;
        let c = db.connect().await.unwrap();
        c.execute(
            "UPDATE download_refresh_schedules SET next_run_at=unixepoch()+3600",
            (),
        )
        .await
        .unwrap();
        let driver = commands::start_driven(db, client).await.unwrap();
        Self {
            driver,
            c,
            base,
            server,
            indexer,
            download,
            remote: state,
            _peer: peer,
            scratch,
        }
    }

    // A parked release has its own movie and a future deadline. The opaque BLOBs
    // exercise storage accounting only; the worker seals every competing release.
    async fn park(&self, count: i64, bytes: i64) {
        let first = scalar(&self.c, "SELECT max(id)+1 FROM movies").await;
        let end = first + count;
        self.c
            .execute(
                "WITH RECURSIVE ids(n) AS (SELECT ?1 UNION ALL SELECT n+1 FROM ids WHERE n+1<?2)
             INSERT INTO movie_metadata(id,tmdb_id,title,year)
             SELECT n,20000+n,'Archive '||n,2001 FROM ids",
                [first, end],
            )
            .await
            .unwrap();
        self.c
            .execute(
                "INSERT INTO movies(id,metadata_id,path)
             SELECT id,id,'/owned-archive-'||id FROM movie_metadata WHERE id>=? AND id<?",
                [first, end],
            )
            .await
            .unwrap();

        // Keep each parent within both feed limits (1,000 items, 4 MiB).
        let batch = 1000.min(4 * 1024 * 1024 / bytes);
        for lo in (first..end).step_by(batch as usize) {
            let hi = (lo + batch).min(end);
            let command =
                enqueue(&self.base, target(&self.indexer, &self.download, "movies")).await;
            let id = command["id"].as_str().unwrap();
            let tx = self.c.transaction().await.unwrap();
            tx.execute("UPDATE rss_commands SET status='running',attempts=1,started_at=unixepoch() WHERE id=?", [id]).await.unwrap();
            let inserted = tx.execute(
                "INSERT INTO rss_candidates(id,command_id,media_type,indexer_id,indexer_revision,
                   client_id,client_revision,fingerprint,title,private_payload,movie_id,status,
                   decision_reasons_json,not_before,created_at,updated_at)
                 SELECT printf('00000000-0000-4000-8000-%012x',m.id),c.id,c.media_type,c.indexer_id,
                   c.indexer_revision,c.client_id,c.client_revision,printf('%064x',m.id),
                   'Archive.'||m.id||'.2001.1080p.WEB-DL',zeroblob(?1),m.id,'pending',
                   '[]',unixepoch()+86400,unixepoch(),unixepoch()
                 FROM movies m JOIN rss_commands c ON c.id=?2 WHERE m.id>=?3 AND m.id<?4",
                libsql::params![bytes, id, lo, hi]
            ).await.unwrap();
            assert_eq!(inserted, (hi - lo) as u64);
            tx.execute("UPDATE rss_commands SET fetch_complete=1,fetched=?1,evaluated=?1,pending=?1 WHERE id=?2", libsql::params![hi-lo, id]).await.unwrap();
            tx.execute(
                "UPDATE rss_commands SET status='succeeded',completed_at=unixepoch() WHERE id=?",
                [id],
            )
            .await
            .unwrap();
            tx.commit().await.unwrap();
        }
    }

    async fn observe_parked(&self) {
        let tx = self.c.transaction().await.unwrap();
        tx.execute_batch(
            "UPDATE rss_candidates SET status='prepared',not_before=NULL,
               submission_identity_json=json_object('version',1,'target',json_object('media_type','movie','id',movie_id),
                 'hashes',json_array(substr(fingerprint,-40)),'settings_fingerprint',printf('%064x',1),'payload_sha256',fingerprint)
             WHERE status='pending';
             INSERT INTO rss_hash_claims(client_id,hash,candidate_id)
               SELECT client_id,json_extract(submission_identity_json,'$.hashes[0]'),id FROM rss_candidates WHERE status='prepared';
             UPDATE rss_candidates SET status='submitting',private_payload=NULL WHERE status='prepared';
             UPDATE rss_candidates SET status='observed',observed_hash=json_extract(submission_identity_json,'$.hashes[0]')
             WHERE status='submitting';"
        ).await.unwrap();
        tx.commit().await.unwrap();
    }

    fn target(&self, media: &str) -> Value {
        selection_target(
            &self.indexer,
            media,
            json!({"kind":"explicit","provider_id":self.download["id"],"provider_revision":self.download["revision"]}),
        )
    }

    async fn settle(&self, command: &Value) -> Value {
        let path = format!("/api/v1/rss/commands/{}", command["id"].as_str().unwrap());
        for _ in 0..16 {
            let (code, current) = request(&self.base, "GET", &path, Value::Null).await;
            assert_eq!(code, 200, "{current}");
            if !matches!(current["status"].as_str(), Some("queued" | "running")) {
                return current;
            }
            // A running RSS continuation yields for one second after processing a candidate.
            // Keep the real due check: the driven worker has no automatic one-second tick.
            if current["next_attempt_at"].as_i64().unwrap() > chrono::Utc::now().timestamp() {
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
            assert!(self.driver.step().await.unwrap(), "{current}");
        }
        panic!("RSS command did not settle: {command}")
    }

    async fn run(&self, media: &str) -> Value {
        self.settle(&enqueue(&self.base, self.target(media)).await)
            .await
    }

    async fn cancel_parked(&self, command: &Value) {
        let path = format!(
            "/api/v1/rss/commands/{}/cancel",
            command["id"].as_str().unwrap()
        );
        let (code, updated) = request(&self.base, "POST", &path, Value::Null).await;
        assert_eq!(code, 200, "{updated}");
        assert_eq!(updated["pending"], 0, "{updated}");
    }
}

/// #450: a failure frees its movie for RSS, but not without end.
#[tokio::test]
async fn rss_stops_after_too_many_failed_downloads_of_a_title() {
    for (failures, status) in [(5, "observed"), (6, "rejected")] {
        let case = CapacityCase::new().await;
        for _ in 0..failures {
            case.park(1, 64).await;
            case.c
                .execute(
                    "UPDATE rss_candidates SET movie_id=1 WHERE status='pending'",
                    (),
                )
                .await
                .unwrap();
            case.observe_parked().await;
            case.c
                .execute(
                    "INSERT INTO download_failures(candidate_id,failed_at,manual,blocklisted,replacement)
                     SELECT id,unixepoch(),0,1,'skipped' FROM rss_candidates
                     WHERE status='observed' AND id NOT IN (SELECT candidate_id FROM download_failures)",
                    (),
                )
                .await
                .unwrap();
        }
        let done = case.run("movies").await;
        assert_eq!(done["status"], "succeeded", "{done}");
        let (_, page) = request(
            &case.base,
            "GET",
            &format!(
                "/api/v1/rss/candidates?command_id={}",
                done["id"].as_str().unwrap()
            ),
            Value::Null,
        )
        .await;
        let receipt = &page["items"][0];
        assert_eq!(receipt["status"], status, "{failures}: {page}");
        let refused = receipt["reasons"]
            .as_array()
            .is_some_and(|reasons| reasons.contains(&json!("failed_download_limit")));
        assert_eq!(refused, failures == 6, "{page}");
        assert_eq!(
            case.remote.adds.lock().unwrap().len(),
            usize::from(failures == 5)
        );
    }
}

#[tokio::test]
async fn failed_releases_keep_their_grab_metadata() {
    let case = CapacityCase::new().await;
    for (domain, title, hash) in [
        ("tv", "Harbor.S01E01.French.1080p.WEB-DL", TV),
        ("movies", "Harbor.2020.French.1080p.WEB-DL", MOVIE),
    ] {
        *case.remote.feed_override.lock().unwrap() = Some((title.into(), hash.into()));
        let done = case.run(domain).await;
        assert_eq!(done["observed"], 1, "{done}");
    }
    case.c
        .execute(
            "INSERT INTO download_failures(candidate_id,failed_at,manual,blocklisted,replacement)
             SELECT id,unixepoch(),0,1,'disabled' FROM rss_candidates WHERE status='observed'",
            (),
        )
        .await
        .unwrap();
    drop(case.driver);
    case.server.stop().await;
    drop(case.c);
    let db = Arc::new(
        Database::open_local(case.scratch.0.join("db"))
            .await
            .unwrap(),
    );
    let (base, _server) = serve(hrrdarr::blocklist::router(db.clone())).await;
    let (status, page) = request(&base, "GET", "/api/v1/blocklist?sort=quality", Value::Null).await;
    assert_eq!(status, 200, "{page}");
    assert_eq!(page["total"], 2);
    for entry in page["items"].as_array().unwrap() {
        assert_eq!(entry["quality"]["quality_id"], 3, "{entry}");
        assert_eq!(entry["languages"], json!([2]));
        assert_eq!(entry["size_bytes"], 1073741824);
        assert_eq!(entry["published_at"], "2024-01-01T12:00:00Z");
    }
    use hrrdarr::api::MediaDomain;
    for domain in [MediaDomain::Tv, MediaDomain::Movies] {
        let (base, _server) = serve(hrrdarr::v3::router(db.clone(), domain)).await;
        let (status, page) = request(
            &base,
            "GET",
            "/api/v3/blocklist?sortKey=languages",
            Value::Null,
        )
        .await;
        assert_eq!(status, 200, "{page}");
        assert_eq!(page["sortKey"], "languages");
        let row = &page["records"][0];
        assert_eq!(row["quality"]["quality"]["id"], 3, "{page}");
        assert_eq!(row["languages"][0]["id"], 2);
        assert_eq!(row["size"], 1073741824);
        assert_eq!(row["publishDate"], "2024-01-01T12:00:00Z");
    }
}

/// #450: a failed pack is searched for by episode, without those nobody monitors.
#[tokio::test]
async fn a_failed_pack_gets_a_replacement_search_for_each_monitored_episode() {
    let case = CapacityCase::new().await;
    let done = case.run("tv").await;
    assert_eq!(done["observed"], 1, "{done}");
    // The feed has single episodes only, so widen the receipt it left.
    case.c
        .execute_batch(
            "DROP TRIGGER rss_episode_insert; DROP TRIGGER rss_selected_episode_insert;
             UPDATE series SET monitored=1;
             UPDATE episodes SET monitored=0;
             INSERT INTO episodes(id,series_id,season,number,title,monitored)
               SELECT e.id+900+n.value,e.series_id,e.season,e.number+900+n.value,'More',1
               FROM rss_candidate_episodes x JOIN episodes e ON e.id=x.episode_id, json_each('[1,2]') n;
             INSERT INTO rss_candidate_episodes(candidate_id,series_id,episode_id)
               SELECT x.candidate_id,x.series_id,e.id FROM rss_candidate_episodes x JOIN episodes e ON e.title='More';
             INSERT INTO download_failures(candidate_id,failed_at,manual,blocklisted,replacement)
               SELECT id,unixepoch(),0,1,'pending' FROM rss_candidates WHERE media_type='tv' AND status='observed';",
        )
        .await
        .unwrap();
    for _ in 0..16 {
        if scalar(&case.c, "SELECT count(*) FROM search_commands").await > 0 {
            break;
        }
        case.driver.step().await.unwrap();
    }
    // Each one once, and each tied to the failure, so that its policy can still stop it.
    let searched = "SELECT count(DISTINCT s.requested_episode_id) FROM search_commands s JOIN episodes e ON e.id=s.requested_episode_id JOIN download_failure_searches x ON x.command_id=s.id WHERE e.title='More' AND s.mode='automatic'";
    assert_eq!(scalar(&case.c, searched).await, 2);
    assert_eq!(
        scalar(&case.c, "SELECT count(*) FROM search_commands").await,
        2
    );
    assert_eq!(
        scalar(&case.c, "SELECT count(*) FROM download_failures f JOIN search_commands s ON s.id=f.command_id WHERE f.replacement='admitted'").await,
        1
    );
}

#[tokio::test]
async fn observed_receipts_allow_fresh_rss_and_replay_then_recover_across_pages() {
    let case = CapacityCase::new().await;
    case.park(1023, 29).await;
    case.observe_parked().await;
    let retained = "SELECT count(*) FROM rss_candidates r
        JOIN rss_hash_claims h ON h.candidate_id=r.id AND h.client_id=r.client_id AND h.hash=r.observed_hash
        JOIN rss_commands c ON c.id=r.command_id AND c.status='succeeded'
        WHERE r.status='observed' AND r.private_payload IS NULL";
    for (before, media, hash) in [(1023, "tv", TV), (1024, "movies", MOVIE)] {
        assert_eq!(scalar(&case.c, retained).await, before);
        let done = case.run(media).await;
        assert_eq!(done["status"], "succeeded", "{done}");
        assert_eq!(done["observed"], 1, "{done}");
        // The retained fingerprint, not a live client listing, must stop replay.
        case.remote.items.lock().unwrap().clear();
        let replay = case.run(media).await;
        assert_ne!(replay["id"], done["id"]);
        assert_eq!(replay["status"], "succeeded", "{replay}");
        assert_eq!(replay["fetched"], 1);
        assert_eq!(replay["observed"], 0);
        assert_eq!(scalar(&case.c, retained).await, before + 1);
        assert_eq!(
            scalar(&case.c, "SELECT count(*) FROM rss_candidates").await,
            before + 1
        );
        assert_eq!(
            case.remote
                .adds
                .lock()
                .unwrap()
                .iter()
                .filter(|h| *h == hash)
                .count(),
            1
        );
    }
    assert_eq!(case.remote.adds.lock().unwrap().as_slice(), [TV, MOVIE]);
    assert_eq!(scalar(&case.c, "SELECT count(*) FROM rss_client_attempts a JOIN rss_candidates r
        ON r.id=a.candidate_id AND r.active_attempt=a.ordinal AND r.submission_identity_json=a.identity_json
        WHERE a.state='observed'").await, 2);

    // One interrupted check and one scan reservation in addition to 1,025 queued movies.
    case.park(2, 29).await;
    case.observe_parked().await;
    restart_with_processing_backlog(case).await;
}

#[tokio::test]
async fn interrupted_processing_pages_commit_across_restarts_without_spending_queued_attempts() {
    let case = CapacityCase::new().await;
    case.park(33, 29).await;
    case.observe_parked().await;
    case.c.execute_batch(
        "INSERT INTO download_processing(candidate_id,policy_revision,status,next_attempt_at,created_at,updated_at)
         SELECT r.id,p.revision,'queued',100,100,100 FROM rss_candidates r
         JOIN download_processing_policies p ON p.provider_id=r.client_id AND p.media_type=r.media_type;
         UPDATE download_processing SET status='checking',preflight_attempts=1,total_preflight_attempts=1;"
    ).await.unwrap();
    assert_eq!(
        scalar(
            &case.c,
            "SELECT count(*) FROM download_processing WHERE status='checking'"
        )
        .await,
        33
    );
    drop(case.driver);
    case.server.stop().await;
    drop(case.c);

    // Reopen the actual database each time. Committed rows have transitioned
    // to retry_wait (queued with a deadline), so no in-memory cursor is needed.
    for outstanding in [17, 1, 0, 0] {
        let db = Arc::new(
            Database::open_local(case.scratch.0.join("db"))
                .await
                .unwrap(),
        );
        let (_, server, client) = app(db.clone()).await;
        let c = db.connect().await.unwrap();
        let driver = commands::start_driven(db, client).await.unwrap();
        assert_eq!(
            scalar(
                &c,
                "SELECT count(*) FROM download_processing WHERE status='checking'"
            )
            .await,
            outstanding
        );
        assert_eq!(
            scalar(
                &c,
                "SELECT count(*) FROM download_processing WHERE status='queued'
            AND error_code='interrupted' AND preflight_attempts=1 AND total_preflight_attempts=1
            AND next_attempt_at=updated_at+2"
            )
            .await,
            33 - outstanding
        );
        drop(driver);
        server.stop().await;
    }
    assert!(case.remote.adds.lock().unwrap().is_empty());
}

use super::receipt_retention;

async fn restart_with_processing_backlog(case: CapacityCase) {
    let c = &case.c;
    c.execute_batch(
        "INSERT INTO download_processing(candidate_id,policy_revision,status,next_attempt_at,created_at,updated_at)
           SELECT r.id,p.revision,'queued',100,100,100 FROM rss_candidates r
           JOIN download_processing_policies p ON p.provider_id=r.client_id AND p.media_type=r.media_type;
         UPDATE download_processing SET status='checking',preflight_attempts=1,total_preflight_attempts=1
           WHERE candidate_id=(SELECT id FROM rss_candidates WHERE movie_id=2);"
    ).await.unwrap();
    // Capture the TV receipt under the real processing fence. A legacy recovery
    // UPDATE against this queued row would violate the scan's ownership.
    // Keep the scan itself asleep while the driver advances queued movies.
    c.execute(
        "INSERT INTO downloaded_scan_commands(id,media_type,source_path,requested_mode,requested_provider_id,
           requested_remote_id,ready_order_at,next_attempt_at,created_at)
         SELECT ?1,'tv',?2,'copy',client_id,observed_hash,100,9007199254740991,100 FROM rss_candidates WHERE media_type='tv'",
        libsql::params![uuid::Uuid::new_v4().to_string(),case.scratch.0.join("scan").to_str().unwrap()]
    ).await.unwrap();
    c.execute_batch(
        "UPDATE downloaded_scan_commands SET status='running',attempts=1,run_generation=1,started_at=100,
           candidate_id=r.id,coverage_state='pending',
           tracked_json=json_object('version',1,'provider_id',r.client_id,'provider_revision',r.client_revision,'remote_id',r.observed_hash),
           processing_fence_json=json_object('version',1,'policy_revision',d.policy_revision,'status',d.status,
             'resume_requested',d.resume_requested,'preflight_attempts',d.preflight_attempts,
             'total_preflight_attempts',d.total_preflight_attempts,'next_attempt_at',d.next_attempt_at,
             'created_at',d.created_at,'updated_at',d.updated_at,'error_code',d.error_code,
             'reasons_json',d.reasons_json,'scan_command_id',d.scan_command_id)
         FROM rss_candidates r JOIN download_processing d ON d.candidate_id=r.id WHERE r.media_type='tv';
         INSERT INTO downloaded_scan_coverage(command_id,episode_id) SELECT id,1 FROM downloaded_scan_commands;
         UPDATE download_processing_policies SET revision=revision+1,enabled=0,enabled_override=0;"
    ).await.unwrap();
    assert_eq!(scalar(c, "SELECT count(*) FROM download_processing d JOIN rss_candidates r ON r.id=d.candidate_id
        WHERE d.status='queued' AND r.media_type='movies'").await, 1025);
    let last: String = c
        .query(
            "SELECT max(d.candidate_id) FROM download_processing d JOIN rss_candidates r
        ON r.id=d.candidate_id WHERE d.status='queued' AND r.media_type='movies'",
            (),
        )
        .await
        .unwrap()
        .next()
        .await
        .unwrap()
        .unwrap()
        .get(0)
        .unwrap();
    drop(case.driver);
    case.server.stop().await;
    drop(case.c);

    let db = Arc::new(
        Database::open_local(case.scratch.0.join("db"))
            .await
            .unwrap(),
    );
    let (base, _server, client) = app(db.clone()).await;
    let c = db.connect().await.unwrap();
    // Settled RSS parents are disposable. Their receipt and hash claims must
    // outlive both this real reopen and the removal of those parent rows.
    let pruned = receipt_retention::prune(&db).await;
    for media in ["tv", "movies"] {
        assert!(pruned.deleted_from("rss_commands", media) > 0, "{pruned:?}");
    }
    let retained = "SELECT count(*) FROM rss_candidates r
        JOIN rss_hash_claims h ON h.candidate_id=r.id AND h.client_id=r.client_id AND h.hash=r.observed_hash
        WHERE r.status='observed' AND r.private_payload IS NULL AND r.command_id IS NULL";
    assert_eq!(scalar(&c, retained).await, 1027);
    let driver = commands::start_driven(db, client).await.unwrap();
    // Acquisition recovers only the interrupted check. Queued receipts have
    // no attempt to unwind and must not make startup traverse 1,025 rows.
    let queued =
        "SELECT count(*) FROM download_processing d JOIN rss_candidates r ON r.id=d.candidate_id
                WHERE d.status='queued' AND r.media_type='movies'";
    let mut remaining = scalar(&c, queued).await;
    assert_eq!(remaining, 1025);
    assert_eq!(
        scalar(
            &c,
            "SELECT count(*) FROM download_processing WHERE status='checking'"
        )
        .await,
        0
    );
    // Each ordinary claim commits at most 16 disabled receipts. All prior
    // attempt counts remain unchanged, including one interrupted attempt.
    for _ in 0..96 {
        if remaining == 0 {
            break;
        }
        assert!(driver.step().await.unwrap());
        let next = scalar(&c, queued).await;
        assert!((0..=16).contains(&(remaining - next)));
        remaining = next;
    }
    assert_eq!(remaining, 0);
    let (code, tail) = request(
        &base,
        "GET",
        &format!("/api/v1/download-processing/{last}"),
        Value::Null,
    )
    .await;
    assert_eq!(code, 200, "{tail}");
    assert_eq!(tail["status"], "blocked", "{tail}");
    assert_eq!(tail["error_code"], "processing_disabled");
    assert_eq!(scalar(&c, "SELECT count(*) FROM download_processing d JOIN rss_candidates r ON r.id=d.candidate_id
        WHERE r.media_type='movies' AND d.status='blocked' AND d.error_code='processing_disabled'
        AND d.preflight_attempts=(r.movie_id=2) AND d.total_preflight_attempts=(r.movie_id=2)").await, 1026);
    assert_eq!(scalar(&c, "SELECT count(*) FROM download_processing d JOIN downloaded_scan_commands s
        ON s.candidate_id=d.candidate_id WHERE d.status='queued' AND d.updated_at=100 AND d.total_preflight_attempts=0
        AND s.status='running' AND s.coverage_state='pending'").await, 1);
    assert_eq!(scalar(&c, retained).await, 1027);
    assert_eq!(case.remote.adds.lock().unwrap().as_slice(), [TV, MOVIE]);
}

fn assert_candidate_limit(command: &Value) {
    assert_eq!(command["status"], "failed", "{command}");
    assert_eq!(command["error_code"], "candidate_limit", "{command}");
    assert_eq!(command["pending"], 0);
    assert_eq!(command["observed"], 0);
}

#[tokio::test]
async fn rejected_feed_matches_are_display_only() {
    let case = CapacityCase::new().await;
    case.c
        .execute(
            "UPDATE quality_profile_policies SET min_format_score=1,cutoff_format_score=1",
            (),
        )
        .await
        .unwrap();
    for media in ["tv", "movies"] {
        let command = case.run(media).await;
        assert_eq!(command["rejected"], 1, "{command}");
        let (_, page) = request(
            &case.base,
            "GET",
            &format!("/api/v1/rss/candidates?media_type={media}"),
            Value::Null,
        )
        .await;
        let row = &page["items"][0];
        assert_eq!(row["target"]["media_type"], media, "{row}");
        assert_eq!(row["target_name"]["title"], "Harbor");
        let reasons = row["reasons"].as_array().unwrap();
        assert!(
            reasons.contains(&json!("custom_format_minimum_score")),
            "{row}"
        );
        if media == "tv" {
            assert_eq!(row["target"]["episode_ids"], json!([1]));
            assert_eq!(row["target_name"]["episodes"][0]["number"], 1);
        } else {
            assert_eq!(row["target"]["movie_id"], 1);
        }
        // Housekeeping removes the candidate; the run still rejected it.
        case.c
            .execute("DELETE FROM rss_candidates WHERE media_type=?", [media])
            .await
            .unwrap();
        let path = format!("/api/v1/rss/commands/{}", command["id"].as_str().unwrap());
        let (_, pruned) = request(&case.base, "GET", &path, Value::Null).await;
        for count in ["fetched", "evaluated", "rejected", "pending", "observed"] {
            assert_eq!(pruned[count], command[count], "{count}: {pruned}");
        }
    }
    assert!(case.remote.adds.lock().unwrap().is_empty());
    assert_eq!(scalar(&case.c,"SELECT count(*) FROM rss_candidates WHERE private_payload IS NOT NULL OR series_id IS NOT NULL OR movie_id IS NOT NULL").await,0);
    case.c
        .execute("DELETE FROM rss_candidates", ())
        .await
        .unwrap();
    assert_eq!(
        scalar(&case.c, "SELECT count(*) FROM rss_rejected_matches").await,
        0
    );
}

#[tokio::test]
async fn concurrent_rss_commands_compete_for_the_last_live_slot() {
    let case = CapacityCase::new().await;
    for media in ["tv", "movies"] {
        save_delay(&case.base, media, 60).await;
    }
    *case.remote.date.lock().unwrap() = Some(chrono::Utc::now().to_rfc2822());
    case.park(1023, 29).await;

    // Both requests enter the independent command pool before the single
    // worker captures either feed. The winner stays live through dispatch delay.
    let (tv, movies) = tokio::join!(
        enqueue(&case.base, case.target("tv")),
        enqueue(&case.base, case.target("movies"))
    );
    let tv = case.settle(&tv).await;
    let movies = case.settle(&movies).await;
    let (winner, loser, media, hash) = if tv["status"] == "succeeded" {
        (tv, movies, "movies", MOVIE)
    } else {
        (movies, tv, "tv", TV)
    };
    assert_eq!(winner["status"], "succeeded", "{winner}");
    assert_eq!(winner["pending"], 1);
    assert_candidate_limit(&loser);
    assert_candidate_limit(&case.run(media).await);
    assert_eq!(scalar(&case.c, "SELECT count(*) FROM rss_candidates WHERE status='pending' AND private_payload IS NOT NULL").await, 1024);
    assert_eq!(
        scalar(&case.c, "SELECT count(*) FROM rss_client_attempts").await,
        0
    );
    assert!(case.remote.adds.lock().unwrap().is_empty());

    case.cancel_parked(&winner).await;
    *case.remote.date.lock().unwrap() = None;
    let retry = case.run(media).await;
    assert_eq!(retry["observed"], 1, "{retry}");
    assert_eq!(case.remote.adds.lock().unwrap().as_slice(), [hash]);
}

#[tokio::test]
async fn rss_ciphertext_budget_rejects_without_consuming_free_slots() {
    let case = CapacityCase::new().await;
    save_delay(&case.base, "tv", 60).await;
    *case.remote.date.lock().unwrap() = Some(chrono::Utc::now().to_rfc2822());
    let parked = case.run("tv").await;
    assert_eq!(parked["pending"], 1, "{parked}");
    let sealed = scalar(
        &case.c,
        "SELECT length(private_payload) FROM rss_candidates",
    )
    .await;
    case.park(255, 65536).await;
    case.park(1, 65536 - sealed).await;
    let bytes = "SELECT sum(length(private_payload)) FROM rss_candidates";
    assert_eq!(scalar(&case.c, bytes).await, 16_777_216);
    assert_candidate_limit(&case.run("movies").await);
    assert_eq!(
        scalar(&case.c, "SELECT count(*) FROM rss_candidates").await,
        257
    );
    assert!(case.remote.adds.lock().unwrap().is_empty());

    // Replacing the cancelled offer with the same release fits exactly, not one byte over.
    case.cancel_parked(&parked).await;
    let retry = case.run("tv").await;
    assert_eq!(retry["pending"], 1, "{retry}");
    assert_eq!(scalar(&case.c, bytes).await, 16_777_216);
    assert!(case.remote.adds.lock().unwrap().is_empty());
}

async fn receipt_until(base: &str, status: &str) -> Value {
    let outcome = tokio::time::timeout(hang(12), async {
        loop {
            let (code, v) = request(base, "GET", "/api/v1/rss/candidates", Value::Null).await;
            assert_eq!(code, 200, "{v}");
            if let Some(item) = v["items"]
                .as_array()
                .unwrap()
                .iter()
                .find(|v| v["status"] == status)
            {
                return item.clone();
            }
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
    })
    .await;
    match outcome {
        Ok(receipt) => receipt,
        Err(error) => {
            let (_, receipts) = request(base, "GET", "/api/v1/rss/candidates", Value::Null).await;
            panic!("receipt deadline: {error}; public receipts: {receipts}")
        }
    }
}
#[tokio::test]
async fn existing_hash_never_becomes_a_trusted_association() {
    for default_selection in [false, true] {
        let scratch = Scratch(
            std::env::temp_dir().join(format!("hrrdarr-rss-existing-{}", uuid::Uuid::new_v4())),
        );
        std::fs::create_dir(&scratch.0).unwrap();
        let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
        seed(&db).await;
        let state = Arc::new(Remote::default());
        state
            .items
            .lock()
            .unwrap()
            .extend([item(TV, "tv"), item(MOVIE, "movies")]);
        let (remote_base, _remote) = serve(
            axum::Router::new()
                .fallback(remote)
                .with_state(state.clone()),
        )
        .await;
        *state.endpoint.lock().unwrap() = remote_base.clone();
        let (base, _server, client) = app(db.clone()).await;
        let (indexer, download) = providers(&base, &remote_base).await;
        let alternative = Arc::new(Remote::default());
        let (alternative_base, _alternative_server) = serve(
            axum::Router::new()
                .fallback(remote)
                .with_state(alternative.clone()),
        )
        .await;
        if default_selection {
            let (_, provider) = providers(&base, &alternative_base).await;
            let (code, provider) = request(&base,"PUT",&format!("/api/v1/providers/{}",provider["id"].as_str().unwrap()),json!({"revision":provider["revision"],"name":"alternate","enabled":true,"priority":50,"settings":provider["settings"]})).await;
            assert_eq!(code, 200, "{provider}");
            db.connect()
                .await
                .unwrap()
                .execute(
                    "UPDATE download_refresh_schedules SET next_run_at=unixepoch()+3600",
                    (),
                )
                .await
                .unwrap();
        }
        let runtime = commands::start(db.clone(), client).await.unwrap();
        for media in ["tv", "movies"] {
            let request_target = if default_selection {
                selection_target(&indexer, media, json!({"kind":"default"}))
            } else {
                target(&indexer, &download, media)
            };
            let command = enqueue(&base, request_target).await;
            assert_eq!(until(&base, &command["id"]).await["status"], "failed");
            let (_, receipts) = request(
                &base,
                "GET",
                &format!(
                    "/api/v1/rss/candidates?command_id={}",
                    command["id"].as_str().unwrap()
                ),
                Value::Null,
            )
            .await;
            assert_eq!(receipts["items"][0]["error_code"], "preexisting_download");
            assert_eq!(receipts["items"][0]["status"], "needs_attention");
            assert_eq!(
                receipts["items"][0]["attempts"], 0,
                "AlreadyPresent does not increment reconciliation attempts"
            );
            if default_selection {
                assert_eq!(receipts["items"][0]["source"]["client_id"], download["id"]);
                assert_eq!(
                    receipts["items"][0]["client_attempts"]
                        .as_array()
                        .unwrap()
                        .len(),
                    1
                );
                assert_eq!(
                    receipts["items"][0]["client_attempts"][0]["state"],
                    "unknown"
                );
            }
        }
        assert!(
            state.adds.lock().unwrap().is_empty(),
            "remote presence must not authorize a new POST or trusted receipt"
        );
        assert_eq!(
            db.connect()
                .await
                .unwrap()
                .query(
                    "SELECT count(*) FROM rss_candidates WHERE status='observed'",
                    ()
                )
                .await
                .unwrap()
                .next()
                .await
                .unwrap()
                .unwrap()
                .get::<i64>(0)
                .unwrap(),
            0
        );
        assert!(
            alternative.adds.lock().unwrap().is_empty(),
            "preexisting download never authorizes an alternate POST"
        );
        // The user says that the download is theirs. No lookup has counted an attempt yet.
        let (_, waiting) = request(
            &base,
            "GET",
            "/api/v1/rss/candidates?status=needs_attention",
            Value::Null,
        )
        .await;
        for receipt in waiting["items"].as_array().unwrap() {
            let path = format!("/api/v1/rss/candidates/{}", receipt["id"].as_str().unwrap());
            let (code, adopted) = request(
                &base,
                "POST",
                &format!("{path}/resolve"),
                json!({"action":"adopt"}),
            )
            .await;
            assert_eq!(code, 200, "{adopted}");
            tokio::time::timeout(hang(12), async {
                while request(&base, "GET", &path, Value::Null).await.1["status"] != "observed" {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            })
            .await
            .expect("the adopted download is tracked");
        }
        runtime.shutdown().await;
    }
}
#[tokio::test]
async fn interrupted_submission_reopens_with_typed_identity_and_only_reconciles() {
    for (media, mode, default_selection) in [
        ("tv", 1, false),
        ("movies", 1, false),
        ("tv", 2, false),
        ("tv", 1, true),
        ("movies", 1, true),
    ] {
        let scratch = Scratch(
            std::env::temp_dir().join(format!("hrrdarr-rss-reopen-{}", uuid::Uuid::new_v4())),
        );
        std::fs::create_dir(&scratch.0).unwrap();
        let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
        seed(&db).await;
        let state = Arc::new(Remote::default());
        state.mode.store(mode, Ordering::SeqCst);
        let (remote_base, _remote) = serve(
            axum::Router::new()
                .fallback(remote)
                .with_state(state.clone()),
        )
        .await;
        *state.endpoint.lock().unwrap() = remote_base.clone();
        let (base, server, client) = app(db.clone()).await;
        let (indexer, download) = providers(&base, &remote_base).await;
        let alternative_state = Arc::new(Remote::default());
        let (alternative_base, _alternative_server) = serve(
            axum::Router::new()
                .fallback(remote)
                .with_state(alternative_state.clone()),
        )
        .await;
        let (_, alternative) = providers(&base, &alternative_base).await;
        let (code, alternative) = request(&base, "PUT", &format!("/api/v1/providers/{}",alternative["id"].as_str().unwrap()), json!({"revision":alternative["revision"],"name":"alternative","enabled":true,"priority":50,"settings":alternative["settings"]})).await;
        assert_eq!(code, 200, "{alternative}");
        let requested = if default_selection {
            selection_target(&indexer, media, json!({"kind":"default"}))
        } else {
            target(&indexer, &download, media)
        };
        let command = enqueue(&base, requested).await;
        let runtime = commands::start(db.clone(), client).await.unwrap();
        tokio::time::timeout(hang(12), state.started.notified())
            .await
            .unwrap();
        let (_, before) = request(&base, "GET", "/api/v1/rss/candidates", Value::Null).await;
        let id = before["items"][0]["id"].clone();
        assert_eq!(before["items"][0]["status"], "submitting");
        let (_, other) = providers(&base, &remote_base).await;
        bind_client(&base, &indexer, media, &other).await;
        runtime.shutdown().await;
        server.stop().await;
        drop(db);
        state.release.notify_one();
        let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
        let (base, _server, client) = app(db.clone()).await;
        let runtime = commands::start(db.clone(), client).await.unwrap();
        let done = until(&base, &command["id"]).await;
        assert_eq!(
            done["attempts"], 2,
            "same durable command claims once after restart"
        );
        assert_eq!(done["status"], "failed");
        let receipt = if mode == 1 {
            receipt_until(&base, "observed").await
        } else {
            tokio::time::timeout(hang(10), async {
                loop {
                    let v = receipt_until(&base, "reconciling").await;
                    if v["attempts"] == 2 {
                        return v;
                    }
                    tokio::time::sleep(Duration::from_millis(40)).await;
                }
            })
            .await
            .unwrap()
        };
        assert_eq!(receipt["id"], id);
        assert_eq!(receipt["target"]["media_type"], media);
        assert_eq!(receipt["source"]["client_id"], download["id"]);
        if default_selection {
            assert_eq!(receipt["client_attempts"].as_array().unwrap().len(), 1);
            assert_eq!(
                receipt["client_attempts"][0]["state"],
                if mode == 1 { "observed" } else { "unknown" }
            );
        }
        assert!(
            alternative_state.adds.lock().unwrap().is_empty(),
            "an uncertain add must retain its original client after restart"
        );
        if mode == 1 {
            // Reasoning: was presence_unconfirmed. The add was journaled as sent and its exact
            // hash is in the configured category, so the receipt recovers.
            assert!(receipt["error_code"].is_null(), "{receipt}");
        } else {
            let final_receipt = tokio::time::timeout(hang(75), async {
                loop {
                    let (_, v) = request(&base, "GET", "/api/v1/rss/candidates", Value::Null).await;
                    let v = &v["items"][0];
                    if v["status"] == "needs_attention" {
                        return v.clone();
                    }
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            })
            .await
            .unwrap();
            assert_eq!(final_receipt["attempts"], 3);
            assert_eq!(
                final_receipt["error_code"], "not_observed",
                "bounded absence never permits resubmission"
            );
        }
        assert_eq!(
            state.adds.lock().unwrap().len(),
            1,
            "both observed and NotObserved reconciliation forbid a second POST"
        );
        runtime.shutdown().await;
    }
}
#[tokio::test]
async fn local_policy_rechecked_after_preparation_and_postsubmit_failure_recovers() {
    for (mode, media, delay_change, default_selection) in [
        (4, "tv", false, false),
        (1, "movies", false, false),
        (4, "tv", true, false),
        (4, "movies", true, false),
        (1, "tv", false, true),
    ] {
        let scratch = Scratch(
            std::env::temp_dir().join(format!("hrrdarr-rss-barrier-{}", uuid::Uuid::new_v4())),
        );
        std::fs::create_dir(&scratch.0).unwrap();
        let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
        seed(&db).await;
        let state = Arc::new(Remote::default());
        state.mode.store(mode, Ordering::SeqCst);
        if delay_change {
            *state.date.lock().unwrap() = Some(chrono::Utc::now().to_rfc2822());
        }
        let (remote_base, _remote) = serve(
            axum::Router::new()
                .fallback(remote)
                .with_state(state.clone()),
        )
        .await;
        *state.endpoint.lock().unwrap() = remote_base.clone();
        let (base, _server, client) = app(db.clone()).await;
        let (indexer, download) = providers(&base, &remote_base).await;
        if delay_change {
            save_delay(&base, media, 0).await;
        }
        let alternative = Arc::new(Remote::default());
        let (alternative_base, _alternative_server) = serve(
            axum::Router::new()
                .fallback(remote)
                .with_state(alternative.clone()),
        )
        .await;
        if default_selection {
            let (_, provider) = providers(&base, &alternative_base).await;
            let (code, updated) = request(&base,"PUT",&format!("/api/v1/providers/{}",provider["id"].as_str().unwrap()),json!({"revision":provider["revision"],"name":"healthy alternative","enabled":true,"priority":50,"settings":provider["settings"]})).await;
            assert_eq!(code, 200, "{updated}");
        }
        let request_target = if default_selection {
            selection_target(&indexer, media, json!({"kind":"default"}))
        } else {
            target(&indexer, &download, media)
        };
        let command = enqueue(&base, request_target).await;
        let runtime = commands::start(db.clone(), client.clone()).await.unwrap();
        tokio::time::timeout(hang(12), state.started.notified())
            .await
            .unwrap();
        let c = db.connect().await.unwrap();
        let pending_before = if delay_change {
            Some(
                c.query("SELECT id,hex(private_payload) FROM rss_candidates", ())
                    .await
                    .unwrap()
                    .next()
                    .await
                    .unwrap()
                    .unwrap(),
            )
        } else {
            None
        };
        let pending_before = pending_before
            .map(|row| (row.get::<String>(0).unwrap(), row.get::<String>(1).unwrap()));
        if delay_change {
            save_delay(&base, media, 60).await;
        } else if mode == 4 {
            db.connect()
                .await
                .unwrap()
                .execute("UPDATE series SET monitored=0 WHERE id=1", ())
                .await
                .unwrap();
        } else {
            db.connect().await.unwrap().execute_batch("CREATE TRIGGER reject_observed BEFORE UPDATE ON rss_candidates WHEN NEW.status='observed' BEGIN SELECT RAISE(ABORT,'owned postsubmit settlement failure'); END;").await.unwrap();
        }
        state.release.notify_one();
        let done = until(&base, &command["id"]).await;
        if delay_change {
            assert_eq!(done["status"], "succeeded", "{done}");
            assert_eq!(done["pending"], 1, "{done}");
            assert_eq!(done["rejected"], 0);
            assert!(
                state.adds.lock().unwrap().is_empty(),
                "A fresh delay parks the receipt before any POST"
            );
            let (id, payload) = pending_before.unwrap();
            let row=c.query("SELECT status,hex(private_payload),not_before,submission_identity_json,comparison_facts_json FROM rss_candidates WHERE id=?",[id.as_str()]).await.unwrap().next().await.unwrap().unwrap();
            assert_eq!(row.get::<String>(0).unwrap(), "pending");
            assert_eq!(row.get::<String>(1).unwrap(), payload);
            assert!(row.get::<i64>(2).unwrap() > chrono::Utc::now().timestamp() + 3500);
            assert!(row.get::<Option<String>>(3).unwrap().is_none());
            assert!(row.get::<Option<String>>(4).unwrap().is_none());
            drop(row);
            assert_eq!(
                c.query("SELECT count(*) FROM rss_hash_claims", ())
                    .await
                    .unwrap()
                    .next()
                    .await
                    .unwrap()
                    .unwrap()
                    .get::<i64>(0)
                    .unwrap(),
                0
            );
            runtime.shutdown().await;
            // A real policy PUT after worker restart wakes this same immutable receipt.
            let runtime = commands::start(db.clone(), client).await.unwrap();
            let barriers = state.clone();
            let responder = tokio::spawn(async move {
                // Pending preparation and prepared revalidation each read /torrent.
                for _ in 0..2 {
                    tokio::time::timeout(hang(12), barriers.started.notified())
                        .await
                        .unwrap();
                    barriers.release.notify_one();
                }
            });
            save_delay(&base, media, 0).await;
            let observed = receipt_until(&base, "observed").await;
            responder.await.unwrap();
            assert_eq!(observed["id"], id);
            assert_eq!(state.adds.lock().unwrap().len(), 1);
            runtime.shutdown().await;
            continue;
        }
        if mode == 4 {
            assert_eq!(done["status"], "succeeded");
            assert_eq!(done["rejected"], 1);
            assert!(
                state.adds.lock().unwrap().is_empty(),
                "policy change while read-only preparation blocked must fence POST"
            );
        } else {
            assert_eq!(done["status"], "failed");
            // Storage works again. Reasoning: reconciliation used to settle this sent add as
            // presence_unconfirmed; it now records the same observation that failed to commit.
            c.execute("DROP TRIGGER reject_observed", ()).await.unwrap();
            let receipt = receipt_until(&base, "observed").await;
            assert!(receipt["error_code"].is_null(), "{receipt}");
            if default_selection {
                assert_eq!(receipt["source"]["client_id"], download["id"]);
                assert_eq!(receipt["client_attempts"].as_array().unwrap().len(), 1);
                assert_eq!(receipt["client_attempts"][0]["state"], "observed");
                assert!(
                    alternative.adds.lock().unwrap().is_empty(),
                    "a failed observed-receipt transaction never permits an alternate POST"
                );
            }
            assert_eq!(
                state.adds.lock().unwrap().len(),
                1,
                "postsubmit DB rollback recovers without process restart or second POST"
            );
        }
        runtime.shutdown().await;
    }
}
async fn save_delay(base: &str, media: &str, minutes: u32) {
    let path = format!("/api/v1/{media}/delay-profiles");
    let (status, catalog) = request(base, "GET", &path, Value::Null).await;
    assert_eq!(status, 200, "{catalog}");
    let global = catalog["profiles"]
        .as_array()
        .unwrap()
        .iter()
        .find(|profile| profile["is_global"] == true)
        .unwrap();
    let (status,result)=request(base,"PUT",&format!("{path}/{}",global["id"]),json!({"revision":catalog["revision"],"profile":{"tag_ids":[],"settings":{"torrent_delay_minutes":minutes,"usenet_delay_minutes":minutes,"enable_torrent":true,"enable_usenet":true,"preferred_protocol":"torrent","bypass_if_highest_quality":false,"bypass_if_above_custom_format_score":false,"minimum_custom_format_score":0}}})).await;
    assert_eq!(status, 200, "{result}");
}

#[tokio::test]
async fn rejected_availability_is_reevaluated_and_schedules_are_revision_fenced() {
    let scratch =
        Scratch(std::env::temp_dir().join(format!("hrrdarr-rss-policy-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir(&scratch.0).unwrap();
    let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
    seed(&db).await;
    db.connect()
        .await
        .unwrap()
        .execute(
            "UPDATE movie_metadata SET digital_release='2099-01-01 00:00:00'",
            (),
        )
        .await
        .unwrap();
    let state = Arc::new(Remote::default());
    let (remote_base, _remote) = serve(
        axum::Router::new()
            .fallback(remote)
            .with_state(state.clone()),
    )
    .await;
    *state.endpoint.lock().unwrap() = remote_base.clone();
    let (base, _server, client) = app(db.clone()).await;
    let (indexer, download) = providers(&base, &remote_base).await;
    let queued = enqueue(&base, target(&indexer, &download, "tv")).await;
    let (code, cancelled) = request(
        &base,
        "POST",
        &format!(
            "/api/v1/rss/commands/{}/cancel",
            queued["id"].as_str().unwrap()
        ),
        Value::Null,
    )
    .await;
    assert_eq!(code, 200);
    assert_eq!(cancelled["status"], "cancelled");
    let runtime = commands::start(db.clone(), client).await.unwrap();
    let command = enqueue(&base, target(&indexer, &download, "movies")).await;
    assert_eq!(until(&base, &command["id"]).await["rejected"], 1);
    assert!(state.adds.lock().unwrap().is_empty());
    db.connect()
        .await
        .unwrap()
        .execute(
            "UPDATE movie_metadata SET digital_release='2020-01-01 00:00:00'",
            (),
        )
        .await
        .unwrap();
    let command = enqueue(&base, target(&indexer, &download, "movies")).await;
    assert_eq!(
        until(&base, &command["id"]).await["observed"],
        1,
        "same release must be reconsidered after availability changes"
    );
    let body =
        json!({"target":target(&indexer,&download,"tv"),"interval_seconds":60,"enabled":true});
    let (code, schedule) = request(&base, "POST", "/api/v1/rss/schedules", body.clone()).await;
    assert_eq!(code, 200, "{schedule}");
    assert_eq!(
        request(&base, "POST", "/api/v1/rss/schedules", body)
            .await
            .0,
        409,
        "updating an existing schedule needs its revision"
    );
    db.connect()
        .await
        .unwrap()
        .execute("UPDATE rss_schedules SET next_run_at=0", ())
        .await
        .unwrap();
    let _ = receipt_until(&base, "observed").await;
    tokio::time::timeout(hang(12), async {
        loop {
            if state.adds.lock().unwrap().len() == 2 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap();
    let (code, _) = request(
        &base,
        "DELETE",
        &format!(
            "/api/v1/rss/schedules/{}?revision=999",
            schedule["id"].as_str().unwrap()
        ),
        Value::Null,
    )
    .await;
    assert_eq!(code, 409);
    assert_eq!(
        request(
            &base,
            "DELETE",
            &format!(
                "/api/v1/rss/schedules/{}?revision={}",
                schedule["id"].as_str().unwrap(),
                schedule["revision"]
            ),
            Value::Null
        )
        .await
        .0,
        204
    );
    runtime.shutdown().await;
}
#[tokio::test]
async fn pure_v2_remote_handles_keep_both_queue_associations() {
    let scratch =
        Scratch(std::env::temp_dir().join(format!("hrrdarr-rss-v2-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir(&scratch.0).unwrap();
    let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
    seed(&db).await;
    let state = Arc::new(Remote::default());
    state.v2.store(1, Ordering::SeqCst);
    let (remote_base, _remote) = serve(
        axum::Router::new()
            .fallback(remote)
            .with_state(state.clone()),
    )
    .await;
    *state.endpoint.lock().unwrap() = remote_base.clone();
    let (base, _server, client) = app(db.clone()).await;
    let (indexer, download) = providers(&base, &remote_base).await;
    let runtime = commands::start(db.clone(), client).await.unwrap();
    for media in ["tv", "movies"] {
        let command = enqueue(&base, target(&indexer, &download, media)).await;
        let done = until(&base, &command["id"]).await;
        assert_eq!(done["observed"], 1, "{done}");
        let(code,refresh)=request(&base,"POST","/api/v1/commands",json!({"name":"refresh_downloads","target":{"media_type":media,"provider_id":download["id"]},"provider_revision":download["revision"],"priority":"normal"})).await;
        assert_eq!(code, 202, "{refresh}");
        tokio::time::timeout(hang(10), async {
            loop {
                let (_, v) = request(
                    &base,
                    "GET",
                    &format!("/api/v1/commands/{}", refresh["id"].as_str().unwrap()),
                    Value::Null,
                )
                .await;
                if v["status"] == "succeeded" {
                    break;
                }
                assert_ne!(v["status"], "failed", "{v}");
                tokio::time::sleep(Duration::from_millis(40)).await;
            }
        })
        .await
        .unwrap();
        let (code, queue) = request(
            &base,
            "GET",
            &format!(
                "/api/v1/queue?provider_id={}&media_type={media}",
                download["id"].as_str().unwrap()
            ),
            Value::Null,
        )
        .await;
        assert_eq!(code, 200, "{queue}");
        assert_eq!(
            queue["items"][0]["association"],
            json!({"media_type":if media=="tv"{"episode"}else{"movie"},"id":1}),
            "the API handle differs from prepared v2 hash but retains its proven typed target"
        );
        assert_eq!(
            queue["items"][0]["download"]["hash"]
                .as_str()
                .unwrap()
                .len(),
            40
        );
    }
    assert_eq!(state.adds.lock().unwrap().len(), 2);
    runtime.shutdown().await;
}
#[tokio::test]
async fn delayed_payloads_are_private_and_missing_key_rejects_without_starvation() {
    let scratch =
        Scratch(std::env::temp_dir().join(format!("hrrdarr-rss-key-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir(&scratch.0).unwrap();
    let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
    seed(&db).await;
    db.connect()
        .await
        .unwrap()
        .execute(
            "UPDATE release_delay_policies SET torrent_delay_minutes=60",
            (),
        )
        .await
        .unwrap();
    let state = Arc::new(Remote::default());
    *state.date.lock().unwrap() = Some(chrono::Utc::now().to_rfc2822());
    let (remote_base, _remote) = serve(
        axum::Router::new()
            .fallback(remote)
            .with_state(state.clone()),
    )
    .await;
    *state.endpoint.lock().unwrap() = remote_base.clone();
    let (base, server, client) = app(db.clone()).await;
    let (indexer, download) = providers(&base, &remote_base).await;
    let runtime = commands::start(db.clone(), client).await.unwrap();
    for media in ["tv", "movies"] {
        let command = enqueue(&base, target(&indexer, &download, media)).await;
        let done = until(&base, &command["id"]).await;
        assert_eq!(done["pending"], 1, "{done}");
        assert_eq!(done["status"], "succeeded");
    }
    let c = db.connect().await.unwrap();
    let mut rows = c
        .query("SELECT private_payload FROM rss_candidates", ())
        .await
        .unwrap();
    while let Some(row) = rows.next().await.unwrap() {
        let bytes: Vec<u8> = row.get(0).unwrap();
        assert!(
            !bytes.windows(7).any(|w| w == b"PRIVATE"),
            "only AEAD ciphertext is durable"
        );
    }
    drop(rows);
    drop(c);
    runtime.shutdown().await;
    server.stop().await;
    drop(db);
    let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
    db.connect()
        .await
        .unwrap()
        .execute(
            "UPDATE rss_candidates SET not_before=0 WHERE status='pending'",
            (),
        )
        .await
        .unwrap();
    let (router, client) = providers::router_with_refresh(db.clone(), None);
    let (base, _server) = serve(router.merge(commands::router(db.clone()))).await;
    db.connect().await.unwrap().execute_batch("CREATE TABLE owned_order(seq INTEGER PRIMARY KEY,kind TEXT); CREATE TRIGGER owned_candidate AFTER UPDATE ON rss_candidates WHEN NEW.status='rejected' BEGIN INSERT INTO owned_order(kind)VALUES('candidate'); END; CREATE TRIGGER owned_command AFTER UPDATE ON blocklist_clear_commands WHEN NEW.status='running' BEGIN INSERT INTO owned_order(kind)VALUES('command'); END;").await.unwrap();
    let candidate_created_at = {
        let c = db.connect().await.unwrap();
        let row = c
            .query(
                "SELECT count(*),max(created_at) FROM rss_candidates WHERE status='pending'",
                (),
            )
            .await
            .unwrap()
            .next()
            .await
            .unwrap()
            .unwrap();
        assert_eq!(row.get::<i64>(0).unwrap(), 2);
        row.get::<i64>(1).unwrap()
    };
    // Claims order equal priorities by whole-second created_at, then UUID, not
    // admission order. Establish the strict age assumed by the assertion below
    // through the real clock/API rather than bypassing immutable timestamps.
    tokio::time::timeout(hang(10), async {
        loop {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_secs();
            if i64::try_from(now).unwrap() > candidate_created_at {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("setup clock must advance beyond the captured candidate creation second");
    for media in ["tv", "movies"] {
        let (code, command) = request(
            &base,
            "POST",
            "/api/v1/blocklist/clear-commands",
            json!({"target":{"media_type":media},"priority":"normal"}),
        )
        .await;
        assert_eq!(code, 202, "{command}");
        assert!(
            command["created_at"].as_i64().unwrap() > candidate_created_at,
            "clear command must be strictly newer than both candidates: {command}; candidate max={candidate_created_at}"
        );
    }
    let runtime = commands::start(db.clone(), client).await.unwrap();
    tokio::time::timeout(hang(10), async {
        loop {
            let (code, v) = request(&base, "GET", "/api/v1/rss/candidates", Value::Null).await;
            assert_eq!(code, 200, "{v}");
            assert_eq!(
                v["items"].as_array().unwrap().len(),
                2,
                "both durable targets must survive reopening; an empty all() is not evidence"
            );
            let domains = v["items"]
                .as_array()
                .unwrap()
                .iter()
                .map(|item| item["target"]["media_type"].as_str().unwrap())
                .collect::<std::collections::BTreeSet<_>>();
            assert_eq!(domains, std::collections::BTreeSet::from(["tv", "movies"]));
            if v["items"]
                .as_array()
                .unwrap()
                .iter()
                .all(|v| v["status"] == "rejected")
            {
                for item in v["items"].as_array().unwrap() {
                    assert_eq!(item["error_code"], "key_unavailable");
                }
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap();
    let c = db.connect().await.unwrap();
    let mut rows = c
        .query("SELECT kind FROM owned_order ORDER BY seq LIMIT 2", ())
        .await
        .unwrap();
    let mut kinds = Vec::new();
    while let Some(row) = rows.next().await.unwrap() {
        kinds.push(row.get::<String>(0).unwrap());
    }
    assert_eq!(
        kinds,
        ["candidate", "candidate"],
        "older due candidates share priority ordering and advance ahead of newer queued normal commands"
    );
    assert!(state.adds.lock().unwrap().is_empty());
    runtime.shutdown().await;
}
#[tokio::test]
async fn owned_targets_hashes_and_missing_titles_remain_explicit() {
    let scratch =
        Scratch(std::env::temp_dir().join(format!("hrrdarr-rss-owned-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir(&scratch.0).unwrap();
    let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
    seed(&db).await;
    let state = Arc::new(Remote::default());
    state.mode.store(5, Ordering::SeqCst);
    let (remote_base, _remote) = serve(
        axum::Router::new()
            .fallback(remote)
            .with_state(state.clone()),
    )
    .await;
    *state.endpoint.lock().unwrap() = remote_base.clone();
    let (base, _server, client) = app(db.clone()).await;
    let (indexer, download) = providers(&base, &remote_base).await;
    let runtime = commands::start(db.clone(), client).await.unwrap();
    let command = enqueue(&base, target(&indexer, &download, "tv")).await;
    let done = until(&base, &command["id"]).await;
    assert_eq!(done["observed"], 1, "{done}");
    assert_eq!(
        done["rejected"], 1,
        "missing title records rejection without blocking valid release"
    );
    for (mode, media, error) in [(6, "tv", "target_conflict"), (7, "movies", "hash_conflict")] {
        state.mode.store(mode, Ordering::SeqCst);
        let command = enqueue(&base, target(&indexer, &download, media)).await;
        let done = until(&base, &command["id"]).await;
        assert_eq!(done["rejected"], 1, "{done}");
        let (_, v) = request(
            &base,
            "GET",
            &format!(
                "/api/v1/rss/candidates?command_id={}",
                command["id"].as_str().unwrap()
            ),
            Value::Null,
        )
        .await;
        assert_eq!(v["items"][0]["error_code"], error);
    }
    assert_eq!(
        state.adds.lock().unwrap().len(),
        1,
        "neither another hash for an owned target nor a cross-domain hash may dispatch"
    );
    for query in ["limit=0", "offset=10001", "status=unknown", "extra=1"] {
        assert_eq!(
            request(
                &base,
                "GET",
                &format!("/api/v1/rss/candidates?{query}"),
                Value::Null
            )
            .await
            .0,
            400
        );
    }
    runtime.shutdown().await;
}
#[tokio::test]
async fn rate_limit_due_time_survives_retry_without_feed_or_mutation_hammering() {
    let scratch =
        Scratch(std::env::temp_dir().join(format!("hrrdarr-rss-rate-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir(&scratch.0).unwrap();
    let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
    seed(&db).await;
    let state = Arc::new(Remote::default());
    state.mode.store(8, Ordering::SeqCst);
    let (remote_base, _remote) = serve(
        axum::Router::new()
            .fallback(remote)
            .with_state(state.clone()),
    )
    .await;
    *state.endpoint.lock().unwrap() = remote_base.clone();
    let (base, _server, client) = app(db.clone()).await;
    let (indexer, download) = providers(&base, &remote_base).await;
    let command = enqueue(&base, target(&indexer, &download, "tv")).await;
    let runtime = commands::start(db.clone(), client).await.unwrap();
    let delayed = tokio::time::timeout(hang(8), async {
        loop {
            let (_, v) = request(
                &base,
                "GET",
                &format!("/api/v1/rss/commands/{}", command["id"].as_str().unwrap()),
                Value::Null,
            )
            .await;
            if v["status"] == "retry_wait" {
                return v;
            }
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
    })
    .await
    .unwrap();
    assert!(
        delayed["next_attempt_at"].as_i64().unwrap()
            >= delayed["started_at"].as_i64().unwrap() + 120,
        "provider Retry-After is durable rather than reduced to default backoff"
    );
    assert_eq!(delayed["attempts"], 1);
    assert!(state.adds.lock().unwrap().is_empty());
    runtime.shutdown().await;
}
#[tokio::test]
async fn delayed_release_never_silently_switches_to_a_new_library_target() {
    let scratch =
        Scratch(std::env::temp_dir().join(format!("hrrdarr-rss-target-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir(&scratch.0).unwrap();
    let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
    seed(&db).await;
    db.connect()
        .await
        .unwrap()
        .execute(
            "UPDATE release_delay_policies SET torrent_delay_minutes=60",
            (),
        )
        .await
        .unwrap();
    let state = Arc::new(Remote::default());
    *state.date.lock().unwrap() = Some(chrono::Utc::now().to_rfc2822());
    let (remote_base, _remote) = serve(
        axum::Router::new()
            .fallback(remote)
            .with_state(state.clone()),
    )
    .await;
    *state.endpoint.lock().unwrap() = remote_base.clone();
    let (base, _server, client) = app(db.clone()).await;
    let (indexer, download) = providers(&base, &remote_base).await;
    let runtime = commands::start(db.clone(), client.clone()).await.unwrap();
    let command = enqueue(&base, target(&indexer, &download, "tv")).await;
    assert_eq!(until(&base, &command["id"]).await["pending"], 1);
    runtime.shutdown().await;
    db.connect().await.unwrap().execute_batch("UPDATE series SET title='Former title' WHERE id=1; INSERT INTO series(id,tvdb_id,title,path)VALUES(2,102,'Harbor','/owned-other'); INSERT INTO seasons(series_id,number)VALUES(2,1); INSERT INTO episodes(id,series_id,season,number,title,runtime,air_date_utc)VALUES(2,2,1,1,'Other pilot',45,'2020-01-01 00:00:00'); INSERT INTO library_settings(media_type,series_id,quality_profile_id,series_type,use_scene_numbering)VALUES('tv',2,1,'standard',0); UPDATE release_delay_policies SET torrent_delay_minutes=0; UPDATE rss_candidates SET not_before=0 WHERE status='pending';").await.unwrap();
    let runtime = commands::start(db.clone(), client).await.unwrap();
    let receipt = receipt_until(&base, "rejected").await;
    assert_eq!(receipt["error_code"], "target_changed");
    assert_eq!(
        receipt["target"],
        json!({"media_type":"tv","series_id":1,"episode_ids":[1]}),
        "a delayed intent retains the original typed target despite a new title match"
    );
    assert!(state.adds.lock().unwrap().is_empty());
    runtime.shutdown().await;
}

#[tokio::test]
async fn pending_cross_command_winner_keeps_provider_and_submits_once() {
    for (media, restriction) in [
        ("tv", false),
        ("movies", false),
        ("tv", true),
        ("movies", true),
    ] {
        let scratch = Scratch(std::env::temp_dir().join(format!(
            "hrrdarr-rss-cohort-worker-{}",
            uuid::Uuid::new_v4()
        )));
        std::fs::create_dir_all(&scratch.0).unwrap();
        let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
        seed(&db).await;
        let c = db.connect().await.unwrap();
        c.execute(
            "UPDATE release_delay_policies SET torrent_delay_minutes=60,usenet_delay_minutes=60",
            (),
        )
        .await
        .unwrap();
        let timestamp = chrono::Utc::now().timestamp();
        let old_state = Arc::new(Remote::default());
        let young_state = Arc::new(Remote::default());
        *old_state.date.lock().unwrap() = Some(
            chrono::DateTime::from_timestamp(timestamp - 601, 0)
                .unwrap()
                .to_rfc2822(),
        );
        *young_state.date.lock().unwrap() = Some(
            chrono::DateTime::from_timestamp(timestamp, 0)
                .unwrap()
                .to_rfc2822(),
        );
        let (old_base, _old_server) = serve(
            axum::Router::new()
                .fallback(remote)
                .with_state(old_state.clone()),
        )
        .await;
        let (young_base, _young_server) = serve(
            axum::Router::new()
                .fallback(remote)
                .with_state(young_state.clone()),
        )
        .await;
        *old_state.endpoint.lock().unwrap() = old_base.clone();
        *young_state.endpoint.lock().unwrap() = young_base.clone();
        let (base, _server, client) = app(db.clone()).await;
        let (old_indexer, old_download) = providers(&base, &old_base).await;
        let (young_indexer, young_download) = providers(&base, &young_base).await;
        let old_command = enqueue(&base, target(&old_indexer, &old_download, media)).await;
        let young_command = enqueue(&base, target(&young_indexer, &young_download, media)).await;
        let runtime = commands::start(db.clone(), client.clone()).await.unwrap();
        for command in [&old_command, &young_command] {
            let done = until(&base, &command["id"]).await;
            assert_eq!(done["status"], "succeeded", "{done}");
            assert_eq!(done["pending"], 1, "{done}");
        }
        runtime.shutdown().await;
        assert!(old_state.adds.lock().unwrap().is_empty());
        assert!(young_state.adds.lock().unwrap().is_empty());
        if restriction {
            let mut profile = admission_profile(media);
            profile["indexers"] = json!([{"kind":"provider","id":old_indexer["id"]}]);
            let (code, value) = request(
                &base,
                "POST",
                &format!("/api/v1/{media}/release-profiles"),
                json!({"revision":1,"profile":profile}),
            )
            .await;
            assert_eq!(code, 201, "{value}");
        } else {
            c.execute(
                "UPDATE providers SET enabled=0,revision=revision+1 WHERE id=?",
                [old_indexer["id"].as_str().unwrap()],
            )
            .await
            .unwrap();
        }
        save_delay(&base, media, 10).await;
        let young_id: String = c
            .query(
                "SELECT id FROM rss_candidates WHERE command_id=?",
                [young_command["id"].as_str().unwrap()],
            )
            .await
            .unwrap()
            .next()
            .await
            .unwrap()
            .unwrap()
            .get(0)
            .unwrap();
        // Deterministic scheduler seam: retain a stale future deadline on the young
        // candidate. Only the old command's receipt is initially due; its actual
        // run_due cohort selection must pick the other command's eligible offer.
        c.execute(
            "UPDATE rss_candidates SET not_before=? WHERE id=?",
            libsql::params![timestamp + 3600, young_id.as_str()],
        )
        .await
        .unwrap();
        let due: i64 = c
            .query(
                "SELECT count(*) FROM rss_candidates WHERE status='pending' AND not_before<=?",
                [chrono::Utc::now().timestamp()],
            )
            .await
            .unwrap()
            .next()
            .await
            .unwrap()
            .unwrap()
            .get(0)
            .unwrap();
        assert_eq!(due, 1);
        let runtime = commands::start(db.clone(), client).await.unwrap();
        let observed = receipt_until(&base, "observed").await;
        assert_eq!(observed["id"], young_id);
        assert_eq!(observed["command_id"], young_command["id"]);
        assert_eq!(observed["source"]["indexer_id"], young_indexer["id"]);
        assert_eq!(observed["source"]["client_id"], young_download["id"]);
        assert_eq!(observed["source"]["media_type"], media);
        assert!(old_state.adds.lock().unwrap().is_empty());
        assert_eq!(
            young_state.adds.lock().unwrap().as_slice(),
            [if media == "tv" { TV } else { MOVIE }]
        );
        runtime.shutdown().await;
        let claimed: String = c
            .query("SELECT candidate_id FROM rss_hash_claims", ())
            .await
            .unwrap()
            .next()
            .await
            .unwrap()
            .unwrap()
            .get(0)
            .unwrap();
        assert_eq!(claimed, young_id);
    }
}

#[tokio::test]
async fn prepared_owner_still_rechecks_increased_delay_before_post() {
    for media in ["tv", "movies"] {
        let scratch = Scratch(std::env::temp_dir().join(format!(
            "hrrdarr-rss-prepared-delay-{}",
            uuid::Uuid::new_v4()
        )));
        std::fs::create_dir_all(&scratch.0).unwrap();
        let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
        seed(&db).await;
        let state = Arc::new(Remote::default());
        state.mode.store(4, Ordering::SeqCst);
        *state.date.lock().unwrap() = Some(chrono::Utc::now().to_rfc2822());
        let (remote_base, _remote) = serve(
            axum::Router::new()
                .fallback(remote)
                .with_state(state.clone()),
        )
        .await;
        *state.endpoint.lock().unwrap() = remote_base.clone();
        let (base, _server, client) = app(db.clone()).await;
        let (indexer, download) = providers(&base, &remote_base).await;
        save_delay(&base, media, 0).await;
        let command = enqueue(&base, target(&indexer, &download, media)).await;
        let runtime = commands::start(db.clone(), client).await.unwrap();
        tokio::time::timeout(hang(12), state.started.notified())
            .await
            .unwrap();
        state.release.notify_one();
        tokio::time::timeout(hang(12), state.started.notified())
            .await
            .unwrap();
        let prepared = receipt_until(&base, "prepared").await;
        let c = db.connect().await.unwrap();
        let identity: String = c
            .query(
                "SELECT submission_identity_json FROM rss_candidates WHERE id=?",
                [prepared["id"].as_str().unwrap()],
            )
            .await
            .unwrap()
            .next()
            .await
            .unwrap()
            .unwrap()
            .get(0)
            .unwrap();
        assert!(state.adds.lock().unwrap().is_empty());
        save_delay(&base, media, 60).await;
        let after: String = c
            .query(
                "SELECT submission_identity_json FROM rss_candidates WHERE id=?",
                [prepared["id"].as_str().unwrap()],
            )
            .await
            .unwrap()
            .next()
            .await
            .unwrap()
            .unwrap()
            .get(0)
            .unwrap();
        assert_eq!(after, identity);
        let claims: i64 = c
            .query("SELECT count(*) FROM rss_hash_claims", ())
            .await
            .unwrap()
            .next()
            .await
            .unwrap()
            .unwrap()
            .get(0)
            .unwrap();
        assert_eq!(claims, 0);
        // Policy wake deliberately leaves the prepared owner untouched. Its final
        // current-policy check still rejects a newly delayed offer; only pending
        // offers are preserved for later retry by the delay settlement path.
        assert_eq!(receipt_until(&base, "prepared").await["id"], prepared["id"]);
        state.release.notify_one();
        let done = until(&base, &command["id"]).await;
        assert_eq!(done["status"], "succeeded", "{done}");
        assert_eq!(done["rejected"], 1);
        let rejected = receipt_until(&base, "rejected").await;
        assert_eq!(rejected["id"], prepared["id"]);
        assert_eq!(rejected["error_code"], "target_changed");
        assert_eq!(rejected["reasons"], json!([]));
        assert!(state.adds.lock().unwrap().is_empty());
        runtime.shutdown().await;
    }
}

fn admission_profile(media: &str) -> Value {
    let mut p = json!({"name":"Admission","enabled":true,"required":["NEVER_MATCH_THIS_TITLE"],"ignored":[],"tag_ids":[],"indexers":[]});
    if media == "tv" {
        p["excluded_tag_ids"] = json!([]);
        p["air_date_restriction"] = json!(false);
        p["air_date_grace_period_days"] = json!(0);
        p["allow_season_pack_without_all_episodes_aired"] = json!(false);
    }
    p
}
#[tokio::test]
async fn release_restriction_change_during_preparation_never_posts() {
    for media in ["tv", "movies"] {
        let scratch = Scratch(
            std::env::temp_dir().join(format!("hrrdarr-restriction-held-{}", uuid::Uuid::new_v4())),
        );
        std::fs::create_dir_all(&scratch.0).unwrap();
        let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
        seed(&db).await;
        let state = Arc::new(Remote::default());
        state.mode.store(4, Ordering::SeqCst);
        let (remote_base, _remote) = serve(
            axum::Router::new()
                .fallback(remote)
                .with_state(state.clone()),
        )
        .await;
        *state.endpoint.lock().unwrap() = remote_base.clone();
        let (base, _server, client) = app(db.clone()).await;
        let (indexer, download) = providers(&base, &remote_base).await;
        let command = enqueue(&base, target(&indexer, &download, media)).await;
        let runtime = commands::start(db.clone(), client).await.unwrap();
        tokio::time::timeout(hang(12), state.started.notified())
            .await
            .unwrap();
        let c = db.connect().await.unwrap();
        let id = c
            .query(
                "SELECT id FROM rss_candidates WHERE command_id=?",
                [command["id"].as_str().unwrap()],
            )
            .await
            .unwrap()
            .next()
            .await
            .unwrap()
            .unwrap()
            .get::<String>(0)
            .unwrap();
        let payload_before: Vec<u8> = c
            .query(
                "SELECT private_payload FROM rss_candidates WHERE id=?",
                [id.clone()],
            )
            .await
            .unwrap()
            .next()
            .await
            .unwrap()
            .unwrap()
            .get(0)
            .unwrap();
        // A unique term forces cold writer evidence even when another serial test
        // has warmed the global cache. The writer must retry without submitting.
        let mut profile = admission_profile(media);
        profile["required"] = json!([format!("NEVER_{}", uuid::Uuid::new_v4())]);
        let (code, value) = request(
            &base,
            "POST",
            &format!("/api/v1/{media}/release-profiles"),
            json!({"revision":1,"profile":profile}),
        )
        .await;
        assert_eq!(code, 201, "{value}");
        let released_at = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;
        state.release.notify_one();
        let retry = tokio::time::timeout(hang(12), async {
            loop {
                let (code, value) = request(
                    &base,
                    "GET",
                    &format!("/api/v1/rss/commands/{}", command["id"].as_str().unwrap()),
                    Value::Null,
                )
                .await;
                assert_eq!(code, 200, "{value}");
                if value["status"] == "retry_wait" {
                    break value;
                }
                tokio::time::sleep(Duration::from_millis(40)).await;
            }
        })
        .await
        .expect("cold policy evidence must retain a retryable parent");
        assert_eq!(retry["error_code"], "storage_error");
        assert_eq!(retry["attempts"], 1);
        assert_eq!(retry["fetch_complete"], true);
        let retry_deadline = retry["next_attempt_at"].as_i64().unwrap();
        assert!((released_at + 30..=released_at + 42).contains(&retry_deadline));
        assert_eq!(retry["completed_at"], Value::Null);
        let pending = receipt_until(&base, "pending").await;
        assert_eq!(pending["id"], id);
        assert!(state.adds.lock().unwrap().is_empty());
        let payload_after: Vec<u8> = c
            .query(
                "SELECT private_payload FROM rss_candidates WHERE id=?",
                [id.clone()],
            )
            .await
            .unwrap()
            .next()
            .await
            .unwrap()
            .unwrap()
            .get(0)
            .unwrap();
        assert_eq!(payload_after, payload_before);
        let rejected = if media == "tv" {
            // A real accepted save wakes pending ownership and its parent atomically.
            let (code, saved) = request(
                &base,
                "PUT",
                &format!(
                    "/api/v1/{media}/release-profiles/{}",
                    value["profiles"][0]["id"].as_i64().unwrap()
                ),
                json!({"revision":value["revision"],"profile":profile}),
            )
            .await;
            assert_eq!(code, 200, "{saved}");
            receipt_until(&base, "rejected").await
        } else {
            // Observe the actual 30-second automatic retry without a settings wake.
            // This separate bound includes that backoff; existing request/receipt
            // timeouts remain unchanged for all immediate-settlement scenarios.
            tokio::time::timeout(hang(45), async {
                loop {
                    let (code, values) =
                        request(&base, "GET", "/api/v1/rss/candidates", Value::Null).await;
                    assert_eq!(code, 200, "{values}");
                    if let Some(value) = values["items"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .find(|v| v["id"] == id && v["status"] == "rejected")
                    {
                        break value.clone();
                    }
                    tokio::time::sleep(Duration::from_millis(40)).await;
                }
            })
            .await
            .expect("automatic retry must evaluate fresh policy after its backoff")
        };
        assert_eq!(rejected["id"], id);
        // A current policy veto records its precise decision reason; target_changed
        // is reserved for identity changes or a prepared candidate becoming delayed.
        assert_eq!(rejected["error_code"], Value::Null);
        assert_eq!(
            rejected["reasons"],
            json!(["release_required_term_missing"])
        );
        assert!(state.adds.lock().unwrap().is_empty());
        assert_eq!(
            c.query("SELECT count(*) FROM rss_hash_claims", ())
                .await
                .unwrap()
                .next()
                .await
                .unwrap()
                .unwrap()
                .get::<i64>(0)
                .unwrap(),
            0
        );
        runtime.shutdown().await;
    }
}

/// The RSS checkbox alone is enough (#332): the worker schedules the feed, an edit of either
/// provider does not end that, and a paused schedule stays paused.
#[tokio::test]
async fn rss_indexers_are_scheduled_and_survive_edits() {
    let scratch =
        Scratch(std::env::temp_dir().join(format!("hrrdarr-rss-default-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir(&scratch.0).unwrap();
    let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
    seed(&db).await;
    let peer = Arc::new(Remote::default());
    let (remote_base, _remote) = serve(
        axum::Router::new()
            .fallback(remote)
            .with_state(peer.clone()),
    )
    .await;
    let (base, _server, client) = app(db.clone()).await;
    let (indexer, download) = providers(&base, &remote_base).await;
    let runtime = commands::start(db.clone(), client).await.unwrap();
    // Both domains, matched on the indexer revision and whether the schedule runs.
    let settled = async |revision: i64, enabled: [bool; 2]| {
        tokio::time::timeout(hang(10), async {
            loop {
                let (_, rows) = request(&base, "GET", "/api/v1/rss/schedules", Value::Null).await;
                let mut rows = rows.as_array().unwrap().clone();
                rows.sort_by_key(|row| row["target"]["media_type"] == "tv");
                if rows.len() == 2
                    && (0..2).all(|n| {
                        rows[n]["enabled"] == enabled[n]
                            && (!enabled[n] || rows[n]["target"]["indexer_revision"] == revision)
                    })
                {
                    return rows;
                }
                tokio::time::sleep(Duration::from_millis(30)).await;
            }
        })
        .await
        .expect("the schedules follow the indexer")
    };
    let first = indexer["revision"].as_i64().unwrap();
    let rows = settled(first, [true, true]).await;
    for (row, media) in rows.iter().zip(["movies", "tv"]) {
        assert_eq!(row["target"]["media_type"], media);
        assert_eq!(row["target"]["selection_kind"], "default");
        assert_eq!(
            row["interval_seconds"],
            if media == "tv" { 900 } else { 1800 }
        );
    }
    let edit = async |provider: &Value, name: &str| {
        let path = format!("/api/v1/providers/{}", provider["id"].as_str().unwrap());
        let (code, updated) = request(&base, "PUT", &path, json!({"revision":provider["revision"],"name":name,"enabled":true,"priority":1,"settings":provider["settings"]})).await;
        assert_eq!(code, 200, "{updated}");
        updated
    };
    let renamed = edit(&indexer, "Renamed feed").await;
    let rows = settled(first + 1, [true, true]).await;
    // Pause the movie schedule, then edit both providers.
    let (code, paused) = request(&base, "POST", "/api/v1/rss/schedules", json!({"revision":rows[0]["revision"],"target":selection_target(&renamed,"movies",json!({"kind":"default"})),"interval_seconds":1800,"enabled":false})).await;
    assert_eq!(code, 200, "{paused}");
    edit(&renamed, "Renamed again").await;
    edit(&download, "Renamed client").await;
    let rows = settled(first + 2, [false, true]).await;
    assert_eq!(rows[0]["error_code"], Value::Null, "{rows:?}");
    assert_eq!(rows[0]["interval_seconds"], 1800);
    assert!(
        peer.indexer_requests.lock().unwrap().is_empty(),
        "a new or renewed schedule waits for its interval"
    );
    // Choosing a client replaces the default schedule, so the feed is not read twice.
    let (_, current) = request(
        &base,
        "GET",
        &format!("/api/v1/providers/{}", indexer["id"].as_str().unwrap()),
        Value::Null,
    )
    .await;
    let (_, taker) = request(
        &base,
        "GET",
        &format!("/api/v1/providers/{}", download["id"].as_str().unwrap()),
        Value::Null,
    )
    .await;
    // That also holds when the choice is saved first and turned on later.
    let choice = selection_target(
        &current,
        "tv",
        json!({"kind":"explicit","provider_id":taker["id"],"provider_revision":taker["revision"]}),
    );
    let (code, chosen) = request(
        &base,
        "POST",
        "/api/v1/rss/schedules",
        json!({"target":choice.clone(),"interval_seconds":1800,"enabled":false}),
    )
    .await;
    assert_eq!(code, 200, "{chosen}");
    let (code, chosen) = request(&base, "POST", "/api/v1/rss/schedules", json!({"revision":chosen["revision"],"target":choice,"interval_seconds":1800,"enabled":true})).await;
    assert_eq!(code, 200, "{chosen}");
    let rows = settled(first + 2, [false, true]).await;
    assert_eq!(rows[1]["target"]["selection_kind"], "explicit");
    // V3 turned RSS sync off: a schedule the worker adds afterwards starts paused.
    let c = db.connect().await.unwrap();
    c.execute_batch("INSERT INTO rss_sync_defaults(media_type,interval_seconds) VALUES('tv',0),('movies',3600); DELETE FROM rss_schedules;")
        .await
        .unwrap();
    let rows = settled(first + 2, [true, false]).await;
    assert_eq!(rows[0]["interval_seconds"], 3600);
    assert_eq!(rows[1]["error_code"], Value::Null, "{rows:?}");
    runtime.shutdown().await;
}

#[tokio::test]
async fn indexer_policy_rss_schedule_and_queued_revision_send_no_http() {
    for media in ["tv", "movies"] {
        let scratch = Scratch(
            std::env::temp_dir().join(format!("hrrdarr-rss-operation-{}", uuid::Uuid::new_v4())),
        );
        std::fs::create_dir(&scratch.0).unwrap();
        let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
        seed(&db).await;
        let peer = Arc::new(Remote::default());
        let (remote_base, _remote) = serve(
            axum::Router::new()
                .fallback(remote)
                .with_state(peer.clone()),
        )
        .await;
        let (base, _server, client) = app(db.clone()).await;
        let (indexer, download) = providers(&base, &remote_base).await;
        let queued = enqueue(&base, target(&indexer, &download, media)).await;
        let (code, schedule) = request(
            &base,
            "POST",
            "/api/v1/rss/schedules",
            json!({"target":target(&indexer,&download,media),"interval_seconds":60,"enabled":true}),
        )
        .await;
        assert_eq!(code, 200, "{schedule}");
        assert_eq!(schedule["interval_seconds"], 600);
        let mut settings = indexer["settings"].clone();
        // Each media type of an indexer has a schedule of its own since #332. The other one would
        // read the feed here, so it is off for the whole test.
        for scope in ["tv", "movies"] {
            settings[scope]["enable_rss"] = json!(false);
        }
        let (code,updated)=request(&base,"PUT",&format!("/api/v1/providers/{}",indexer["id"].as_str().unwrap()),json!({"revision":indexer["revision"],"name":"RSS disabled","enabled":true,"priority":1,"settings":settings})).await;
        assert_eq!(code, 200, "{updated}");
        assert_eq!(request(&base,"POST","/api/v1/rss/schedules",json!({"revision":schedule["revision"],"target":target(&updated,&download,media),"interval_seconds":60,"enabled":true})).await.0,409);
        // Advance only the owned scheduler fixture deadline; provider policy uses the real API.
        db.connect()
            .await
            .unwrap()
            .execute("UPDATE rss_schedules SET next_run_at=0", ())
            .await
            .unwrap();
        let runtime = commands::start(db.clone(), client.clone()).await.unwrap();
        assert_eq!(until(&base, &queued["id"]).await["status"], "failed");
        tokio::time::timeout(hang(10), async {
            loop {
                let (_, rows) = request(&base, "GET", "/api/v1/rss/schedules", Value::Null).await;
                let rows = rows.as_array().unwrap();
                let row = rows.iter().find(|row| row["id"] == schedule["id"]).unwrap();
                if row["enabled"] == false {
                    assert_eq!(row["error_code"], "provider_changed");
                    break;
                }
                tokio::time::sleep(Duration::from_millis(30)).await;
            }
        })
        .await
        .expect("stale schedule records disabled provider policy");
        assert!(
            peer.indexer_requests.lock().unwrap().is_empty(),
            "stale queued feed and schedule must send neither CAPS nor query"
        );
        assert!(peer.adds.lock().unwrap().is_empty());
        runtime.shutdown().await;
        // Search switches are independent: re-enable RSS alone and execute actual feed/send.
        let mut settings = updated["settings"].clone();
        settings[media]["enable_rss"] = json!(true);
        settings[media]["enable_automatic_search"] = json!(false);
        settings[media]["enable_interactive_search"] = json!(false);
        let(code,updated)=request(&base,"PUT",&format!("/api/v1/providers/{}",updated["id"].as_str().unwrap()),json!({"revision":updated["revision"],"name":"RSS only","enabled":true,"priority":1,"settings":settings})).await;
        assert_eq!(code, 200, "{updated}");
        let runtime = commands::start(db, client).await.unwrap();
        let command = enqueue(&base, target(&updated, &download, media)).await;
        let done = until(&base, &command["id"]).await;
        assert_eq!(done["status"], "succeeded", "{done}");
        assert_eq!(done["observed"], 1, "{done}");
        assert_eq!(peer.adds.lock().unwrap().len(), 1);
        assert!(!peer.indexer_requests.lock().unwrap().is_empty());
        runtime.shutdown().await;
    }
}

#[tokio::test]
async fn indexer_policy_retry_wait_feed_never_reuses_changed_revision() {
    for media in ["tv", "movies"] {
        let scratch = Scratch(
            std::env::temp_dir().join(format!("hrrdarr-rss-policy-retry-{}", uuid::Uuid::new_v4())),
        );
        std::fs::create_dir(&scratch.0).unwrap();
        let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
        seed(&db).await;
        let peer = Arc::new(Remote::default());
        peer.mode.store(8, Ordering::SeqCst);
        let (remote_base, _remote) = serve(
            axum::Router::new()
                .fallback(remote)
                .with_state(peer.clone()),
        )
        .await;
        let (base, _server, client) = app(db.clone()).await;
        let (indexer, download) = providers(&base, &remote_base).await;
        let runtime = commands::start(db.clone(), client.clone()).await.unwrap();
        let command = enqueue(&base, target(&indexer, &download, media)).await;
        tokio::time::timeout(hang(10), async {
            loop {
                let (_, row) = request(
                    &base,
                    "GET",
                    &format!("/api/v1/rss/commands/{}", command["id"].as_str().unwrap()),
                    Value::Null,
                )
                .await;
                if row["status"] == "retry_wait" {
                    assert_eq!(row["attempts"], 1);
                    break;
                }
                tokio::time::sleep(Duration::from_millis(30)).await;
            }
        })
        .await
        .expect("real remote rate limit leaves retry intent");
        runtime.shutdown().await;
        let before = peer.indexer_requests.lock().unwrap().len();
        assert!(before > 0);
        let mut settings = indexer["settings"].clone();
        settings[media]["enable_rss"] = json!(false);
        let (code,updated)=request(&base,"PUT",&format!("/api/v1/providers/{}",indexer["id"].as_str().unwrap()),json!({"revision":indexer["revision"],"name":"policy changed","enabled":true,"priority":1,"settings":settings})).await;
        assert_eq!(code, 200, "{updated}");
        peer.mode.store(0, Ordering::SeqCst);
        db.connect()
            .await
            .unwrap()
            .execute(
                "UPDATE rss_commands SET next_attempt_at=0 WHERE status='retry_wait'",
                (),
            )
            .await
            .unwrap();
        let runtime = commands::start(db, client).await.unwrap();
        let done = until(&base, &command["id"]).await;
        assert_eq!(done["status"], "failed", "{done}");
        assert_eq!(
            peer.indexer_requests.lock().unwrap().len(),
            before,
            "retry must reject captured stale revision before CAPS"
        );
        assert!(peer.adds.lock().unwrap().is_empty());
        runtime.shutdown().await;
    }
}

#[tokio::test]
async fn client_binding_fences_rss_admission_schedules_and_prepared_dispatch() {
    for media in ["tv", "movies"] {
        for preparing in [false, true] {
            eprintln!("event=binding_fixture media_type={media} preparing={preparing}");
            let scratch = Scratch(
                std::env::temp_dir().join(format!("hrrdarr-rss-binding-{}", uuid::Uuid::new_v4())),
            );
            std::fs::create_dir(&scratch.0).unwrap();
            let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
            seed(&db).await;
            let peer = Arc::new(Remote::default());
            let (remote_base, _remote) = serve(
                axum::Router::new()
                    .fallback(remote)
                    .with_state(peer.clone()),
            )
            .await;
            *peer.endpoint.lock().unwrap() = remote_base.clone();
            let (base, _server, client) = app(db.clone()).await;
            let (indexer, download) = providers(&base, &remote_base).await;
            let (_, other) = providers(&base, &remote_base).await;
            let bound = bind_client(&base, &indexer, media, &download).await;
            for invalid in [
                target(&bound, &other, media),
                target(&indexer, &download, media),
            ] {
                for (path, body) in [
                    (
                        "/api/v1/rss/commands",
                        json!({"target":invalid,"priority":"normal"}),
                    ),
                    (
                        "/api/v1/rss/schedules",
                        json!({"target":invalid,"interval_seconds":60,"enabled":true}),
                    ),
                ] {
                    let (code, error) = request(&base, "POST", path, body).await;
                    assert_eq!(code, 409, "{error}");
                    assert_eq!(error["error"]["code"], "provider_changed");
                }
            }
            assert!(peer.indexer_requests.lock().unwrap().is_empty());
            let command = enqueue(&base, target(&bound, &download, media)).await;
            let (code, schedule) = request(&base, "POST", "/api/v1/rss/schedules", json!({"target":target(&bound,&download,media),"interval_seconds":60,"enabled":true})).await;
            assert_eq!(code, 200, "{schedule}");
            let mut runtime = None;
            if preparing {
                peer.mode.store(4, Ordering::SeqCst);
                runtime = Some(commands::start(db.clone(), client.clone()).await.unwrap());
                tokio::time::timeout(hang(12), peer.started.notified())
                    .await
                    .expect("torrent preparation boundary");
            }
            bind_client(&base, &bound, media, &other).await;
            // Advance only the owned scheduler deadline; binding changes use the provider API.
            // Reasoning: the worker now schedules every indexer with RSS on (#332), so the one
            // that names the old client is picked by ID.
            db.connect()
                .await
                .unwrap()
                .execute(
                    "UPDATE rss_schedules SET next_run_at=0 WHERE id=?",
                    [schedule["id"].as_str().unwrap()],
                )
                .await
                .unwrap();
            if preparing {
                peer.release.notify_one();
            } else {
                runtime = Some(commands::start(db.clone(), client).await.unwrap());
            }
            let done = until(&base, &command["id"]).await;
            if preparing {
                assert_eq!(done["rejected"], 1, "{done}");
                assert_eq!(
                    receipt_until(&base, "rejected").await["error_code"],
                    "provider_changed"
                );
            } else {
                assert_eq!(done["status"], "failed", "{done}");
            }
            tokio::time::timeout(hang(10), async {
                loop {
                    let (_, schedules) =
                        request(&base, "GET", "/api/v1/rss/schedules", Value::Null).await;
                    let own = schedules
                        .as_array()
                        .unwrap()
                        .iter()
                        .find(|row| row["id"] == schedule["id"])
                        .unwrap();
                    if own["enabled"] == false {
                        assert_eq!(own["error_code"], "provider_changed");
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(30)).await;
                }
            })
            .await
            .expect("changed binding disables old schedule");
            assert!(
                peer.adds.lock().unwrap().is_empty(),
                "binding change must never reroute or submit old intent"
            );
            runtime.unwrap().shutdown().await;
        }
    }
}

fn selection_target(indexer: &Value, media: &str, selection: Value) -> Value {
    json!({"media_type":media,"indexer_id":indexer["id"],"indexer_revision":indexer["revision"],"client_selection":selection})
}
#[tokio::test]
async fn client_selection_tv_falls_back_but_movies_and_bound_defaults_do_not() {
    let scratch =
        Scratch(std::env::temp_dir().join(format!("hrrdarr-selection-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir(&scratch.0).unwrap();
    let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
    seed(&db).await;
    let state = Arc::new(Remote::default());
    let (remote_base, _remote) = serve(
        axum::Router::new()
            .fallback(remote)
            .with_state(state.clone()),
    )
    .await;
    *state.endpoint.lock().unwrap() = remote_base.clone();
    let (failed_base, _failed) = serve(
        axum::Router::new()
            .fallback(|| async { (StatusCode::SERVICE_UNAVAILABLE, "owned client unavailable") }),
    )
    .await;
    let (base, _server, client) = app(db.clone()).await;
    let (indexer, healthy) = providers(&base, &remote_base).await;
    let (code,healthy)=request(&base,"PUT",&format!("/api/v1/providers/{}",healthy["id"].as_str().unwrap()),json!({"revision":healthy["revision"],"name":"fallback","enabled":true,"priority":10,"settings":healthy["settings"]})).await;
    assert_eq!(code, 200, "{healthy}");
    let (code,failed)=request(&base,"POST","/api/v1/providers",json!({"name":"first","enabled":true,"priority":1,"settings":{"implementation":"qbittorrent","endpoint":failed_base,"tv":{"category":"tv","imported_category":null,"recent_priority":0,"older_priority":0},"movies":{"category":"movies","imported_category":null,"recent_priority":0,"older_priority":0}}})).await;
    assert_eq!(code, 201, "{failed}");
    let c = db.connect().await.unwrap();
    c.execute(
        "UPDATE download_refresh_schedules SET next_run_at=unixepoch()+3600",
        (),
    )
    .await
    .unwrap();
    let runtime = commands::start(db.clone(), client).await.unwrap();
    for media in ["tv", "movies"] {
        let command = enqueue(
            &base,
            selection_target(&indexer, media, json!({"kind":"default"})),
        )
        .await;
        assert_eq!(command["target"]["selection_kind"], "default");
        assert!(command["target"]["client_id"].is_null());
        let done = until(&base, &command["id"]).await;
        assert_eq!(done["status"], "succeeded", "{done}");
        if media == "tv" {
            receipt_until(&base, "observed").await;
        }
        let (_, receipts) = request(
            &base,
            "GET",
            &format!(
                "/api/v1/rss/candidates?command_id={}",
                command["id"].as_str().unwrap()
            ),
            Value::Null,
        )
        .await;
        let receipt = &receipts["items"][0];
        let attempts = receipt["client_attempts"].as_array().unwrap();
        assert_eq!(attempts[0]["client_id"], failed["id"]);
        assert_eq!(attempts[0]["state"], "definitely_not_submitted");
        if media == "tv" {
            assert_eq!(receipt["status"], "observed", "{receipt}");
            assert_eq!(receipt["source"]["client_id"], healthy["id"]);
            assert_eq!(attempts.len(), 2);
            assert_eq!(attempts[1]["state"], "observed");
            assert_eq!(
                c.query(
                    "SELECT count(*) FROM rss_hash_claims WHERE client_id=?",
                    [failed["id"].as_str().unwrap()]
                )
                .await
                .unwrap()
                .next()
                .await
                .unwrap()
                .unwrap()
                .get::<i64>(0)
                .unwrap(),
                0
            );
        } else {
            assert_eq!(receipt["status"], "rejected", "{receipt}");
            assert_eq!(attempts.len(), 1);
        }
    }
    assert_eq!(state.adds.lock().unwrap().as_slice(), [TV]);
    // A bound default remains a single-client choice even though the alternative is healthy.
    let bound = bind_client(&base, &indexer, "movies", &failed).await;
    let command = enqueue(
        &base,
        selection_target(&bound, "movies", json!({"kind":"default"})),
    )
    .await;
    until(&base, &command["id"]).await;
    let (_, receipts) = request(
        &base,
        "GET",
        &format!(
            "/api/v1/rss/candidates?command_id={}",
            command["id"].as_str().unwrap()
        ),
        Value::Null,
    )
    .await;
    assert_eq!(
        receipts["items"][0]["client_attempts"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    // New explicit intent can override the binding; legacy fixed requests cannot.
    let command=enqueue(&base,selection_target(&bound,"movies",json!({"kind":"explicit","provider_id":healthy["id"],"provider_revision":healthy["revision"]}))).await;
    assert_eq!(until(&base, &command["id"]).await["observed"], 1);
    assert_eq!(state.adds.lock().unwrap().as_slice(), [TV, MOVIE]);
    runtime.shutdown().await;
}

#[tokio::test]
async fn default_rss_selects_per_library_owner_within_one_feed() {
    let scratch = Scratch(
        std::env::temp_dir().join(format!("hrrdarr-owner-selection-{}", uuid::Uuid::new_v4())),
    );
    std::fs::create_dir(&scratch.0).unwrap();
    let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
    seed(&db).await;
    let first = Arc::new(Remote::default());
    let second = Arc::new(Remote::default());
    let (first_base, _first_server) = serve(
        axum::Router::new()
            .fallback(remote)
            .with_state(first.clone()),
    )
    .await;
    let (second_base, _second_server) = serve(
        axum::Router::new()
            .fallback(remote)
            .with_state(second.clone()),
    )
    .await;
    *first.endpoint.lock().unwrap() = first_base.clone();
    let second_hash = "3333333333333333333333333333333333333333";
    *first.extra_feed.lock().unwrap() = format!(
        r#"<item><title>Beacon.S01E01.1080p.WEB-DL</title><guid>PRIVATE_RSS_GUID-beacon</guid><pubDate>Mon, 01 Jan 2024 12:00:00 +0000</pubDate><link>magnet:?xt=urn:btih:{second_hash}</link><torznab:attr name="magneturl" value="magnet:?xt=urn:btih:{second_hash}"/><torznab:attr name="category" value="5030"/><torznab:attr name="size" value="1073741824"/></item>"#
    );
    let (base, _server, client) = app(db.clone()).await;
    let (indexer, first_client) = providers(&base, &first_base).await;
    let (_, second_client) = providers(&base, &second_base).await;
    // Only library/tag facts are seeded. The production fetch, matching, selector,
    // attempt journal, POST, observation, and receipt publication all run normally.
    let c = db.connect().await.unwrap();
    c.execute_batch("INSERT INTO series(id,tvdb_id,title,path)VALUES(2,102,'Beacon','/owned-beacon'); INSERT INTO seasons(series_id,number)VALUES(2,1); INSERT INTO episodes(id,series_id,season,number,title,runtime,air_date_utc)VALUES(2,2,1,1,'Pilot',45,'2020-01-01 00:00:00'); INSERT INTO library_settings(media_type,series_id,quality_profile_id,series_type,use_scene_numbering)VALUES('tv',2,1,'standard',0); INSERT INTO tags(id,media_type,label)VALUES(1,'tv','harbor'),(2,'tv','beacon'); INSERT INTO series_tags(series_id,tag_id)VALUES(1,1),(2,2); UPDATE download_refresh_schedules SET next_run_at=unixepoch()+3600;").await.unwrap();
    for (provider, tag) in [(&first_client, 1i64), (&second_client, 2i64)] {
        c.execute(
            "INSERT INTO download_client_tags(provider_id,media_type,tag_id)VALUES(?,'tv',?)",
            libsql::params![provider["id"].as_str().unwrap(), tag],
        )
        .await
        .unwrap();
    }
    let command = enqueue(
        &base,
        selection_target(&indexer, "tv", json!({"kind":"default"})),
    )
    .await;
    let runtime = commands::start(db.clone(), client).await.unwrap();
    let done = until(&base, &command["id"]).await;
    assert_eq!(done["observed"], 2, "{done}");
    let (_, receipts) = request(
        &base,
        "GET",
        &format!(
            "/api/v1/rss/candidates?command_id={}",
            command["id"].as_str().unwrap()
        ),
        Value::Null,
    )
    .await;
    for receipt in receipts["items"].as_array().unwrap() {
        let expected = if receipt["target"]["series_id"] == 1 {
            &first_client
        } else {
            &second_client
        };
        assert_eq!(receipt["source"]["client_id"], expected["id"], "{receipt}");
        assert_eq!(receipt["client_attempts"].as_array().unwrap().len(), 1);
    }
    assert_eq!(first.adds.lock().unwrap().as_slice(), [TV]);
    assert_eq!(second.adds.lock().unwrap().as_slice(), [second_hash]);
    runtime.shutdown().await;
}

#[tokio::test]
async fn unavailable_default_retry_stays_strict_until_client_block_expires() {
    for media in ["tv", "movies"] {
        let scratch = Scratch(
            std::env::temp_dir().join(format!("hrrdarr-strict-selection-{}", uuid::Uuid::new_v4())),
        );
        std::fs::create_dir(&scratch.0).unwrap();
        let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
        seed(&db).await;
        let state = Arc::new(Remote::default());
        let (remote_base, _remote) = serve(
            axum::Router::new()
                .fallback(remote)
                .with_state(state.clone()),
        )
        .await;
        let (base, server, client) = app(db.clone()).await;
        let (indexer, download) = providers(&base, &remote_base).await;
        let c = db.connect().await.unwrap();
        c.execute(
            "INSERT INTO tags(id,media_type,label)VALUES(1,?,'restricted')",
            [media],
        )
        .await
        .unwrap();
        c.execute(
            "INSERT INTO download_client_tags(provider_id,media_type,tag_id)VALUES(?,?,1)",
            libsql::params![download["id"].as_str().unwrap(), media],
        )
        .await
        .unwrap();
        c.execute(
            "UPDATE download_refresh_schedules SET next_run_at=unixepoch()+3600",
            (),
        )
        .await
        .unwrap();
        let command = enqueue(
            &base,
            selection_target(&indexer, media, json!({"kind":"default"})),
        )
        .await;
        let runtime = commands::start(db.clone(), client).await.unwrap();
        until(&base, &command["id"]).await;
        let receipt = receipt_until(&base, "pending").await;
        assert_eq!(
            receipt["error_code"], "download_client_unavailable",
            "{receipt}"
        );
        assert!(receipt["client_attempts"].as_array().unwrap().is_empty());
        runtime.shutdown().await;
        server.stop().await;
        // Provenance: seed a durable block and newly matching owner tag, then reopen
        // the service. Only scheduler deadlines are advanced; no attempts are seeded.
        c.execute(
            if media == "tv" {
                "INSERT INTO series_tags(series_id,tag_id)VALUES(1,1)"
            } else {
                "INSERT INTO movie_tags(movie_id,tag_id)VALUES(1,1)"
            },
            (),
        )
        .await
        .unwrap();
        c.execute("INSERT INTO download_client_status(provider_id,media_type,config_revision,escalation_level,initial_failure_at,last_failure_at,disabled_until,next_health_at)VALUES(?,?,?,2,unixepoch()-100,unixepoch(),unixepoch()+300,unixepoch()+300)",libsql::params![download["id"].as_str().unwrap(),media,download["revision"].as_i64().unwrap()]).await.unwrap();
        c.execute(
            "UPDATE rss_candidates SET not_before=0 WHERE id=?",
            [receipt["id"].as_str().unwrap()],
        )
        .await
        .unwrap();
        drop(c);
        drop(db);
        let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
        let (base, _server, client) = app(db.clone()).await;
        let runtime = commands::start(db.clone(), client).await.unwrap();
        tokio::time::timeout(hang(10), async {
            loop {
                let receipt = receipt_until(&base, "pending").await;
                if receipt["not_before"].as_i64().is_some_and(|v| v > 0) {
                    assert_eq!(receipt["error_code"], "download_client_unavailable");
                    assert!(receipt["client_attempts"].as_array().unwrap().is_empty());
                    break;
                }
                tokio::time::sleep(Duration::from_millis(30)).await;
            }
        })
        .await
        .unwrap();
        assert!(state.adds.lock().unwrap().is_empty());
        let c = db.connect().await.unwrap();
        c.execute(
            "UPDATE download_client_status SET disabled_until=unixepoch()-1,next_health_at=NULL",
            (),
        )
        .await
        .unwrap();
        c.execute(
            "UPDATE rss_candidates SET not_before=0 WHERE id=?",
            [receipt["id"].as_str().unwrap()],
        )
        .await
        .unwrap();
        let observed = receipt_until(&base, "observed").await;
        assert_eq!(observed["source"]["client_id"], download["id"]);
        assert_eq!(observed["client_attempts"].as_array().unwrap().len(), 1);
        assert_eq!(state.adds.lock().unwrap().len(), 1);
        runtime.shutdown().await;
    }
}

#[tokio::test]
async fn tv_bound_default_and_explicit_failure_never_post_to_alternative() {
    for explicit in [false, true] {
        let scratch = Scratch(std::env::temp_dir().join(format!(
            "hrrdarr-fixed-tv-selection-{}",
            uuid::Uuid::new_v4()
        )));
        std::fs::create_dir(&scratch.0).unwrap();
        let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
        seed(&db).await;
        let state = Arc::new(Remote::default());
        let (remote_base, _remote) = serve(
            axum::Router::new()
                .fallback(remote)
                .with_state(state.clone()),
        )
        .await;
        let (failed_base, _failed) =
            serve(axum::Router::new().fallback(|| async { StatusCode::SERVICE_UNAVAILABLE })).await;
        let (base, _server, client) = app(db.clone()).await;
        let (indexer, _healthy) = providers(&base, &remote_base).await;
        let (_, failed) = providers(&base, &failed_base).await;
        let indexer = if explicit {
            indexer
        } else {
            bind_client(&base, &indexer, "tv", &failed).await
        };
        let selection = if explicit {
            json!({"kind":"explicit","provider_id":failed["id"],"provider_revision":failed["revision"]})
        } else {
            json!({"kind":"default"})
        };
        let command = enqueue(&base, selection_target(&indexer, "tv", selection)).await;
        let runtime = commands::start(db.clone(), client).await.unwrap();
        until(&base, &command["id"]).await;
        // Default automation retains unavailable work; explicit intent remains a
        // direct failure. Neither is allowed to use an unbound alternate.
        let receipt = receipt_until(&base, if explicit { "rejected" } else { "pending" }).await;
        if !explicit {
            assert_eq!(receipt["error_code"], "download_client_unavailable");
        }
        assert_eq!(
            receipt["client_attempts"].as_array().unwrap().len(),
            1,
            "{receipt}"
        );
        assert_eq!(receipt["client_attempts"][0]["client_id"], failed["id"]);
        assert_eq!(
            receipt["client_attempts"][0]["state"],
            "definitely_not_submitted"
        );
        assert!(
            state.adds.lock().unwrap().is_empty(),
            "fixed TV choice cannot fall through to healthy alternative"
        );
        runtime.shutdown().await;
    }
}

#[tokio::test]
async fn tv_default_client_revision_change_during_preparation_uses_safe_alternative() {
    for changed_bytes in [false, true] {
        let scratch = Scratch(std::env::temp_dir().join(format!(
            "hrrdarr-selection-revision-{}",
            uuid::Uuid::new_v4()
        )));
        std::fs::create_dir(&scratch.0).unwrap();
        let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
        seed(&db).await;
        let first = Arc::new(Remote::default());
        first.mode.store(4, Ordering::SeqCst);
        first.torrent_barrier_limit.store(2, Ordering::SeqCst);
        if changed_bytes {
            first.torrent_change_after.store(1, Ordering::SeqCst);
        }
        let second = Arc::new(Remote::default());
        let (first_base, _first_server) = serve(
            axum::Router::new()
                .fallback(remote)
                .with_state(first.clone()),
        )
        .await;
        *first.endpoint.lock().unwrap() = first_base.clone();
        let (second_base, _second_server) = serve(
            axum::Router::new()
                .fallback(remote)
                .with_state(second.clone()),
        )
        .await;
        let (base, _server, client) = app(db.clone()).await;
        let (indexer, first_client) = providers(&base, &first_base).await;
        let (_, second_client) = providers(&base, &second_base).await;
        let (code,second_client)=request(&base,"PUT",&format!("/api/v1/providers/{}",second_client["id"].as_str().unwrap()),json!({"revision":second_client["revision"],"name":"alternative","enabled":true,"priority":50,"settings":second_client["settings"]})).await;
        assert_eq!(code, 200, "{second_client}");
        db.connect()
            .await
            .unwrap()
            .execute(
                "UPDATE download_refresh_schedules SET next_run_at=unixepoch()+3600",
                (),
            )
            .await
            .unwrap();
        let command = enqueue(
            &base,
            selection_target(&indexer, "tv", json!({"kind":"default"})),
        )
        .await;
        let runtime = commands::start(db.clone(), client).await.unwrap();
        tokio::time::timeout(hang(12), first.started.notified())
            .await
            .unwrap();
        let (code,changed)=request(&base,"PUT",&format!("/api/v1/providers/{}",first_client["id"].as_str().unwrap()),json!({"revision":first_client["revision"],"name":"changed while preparing","enabled":true,"priority":1,"settings":first_client["settings"]})).await;
        assert_eq!(code, 200, "{changed}");
        first.release.notify_one();
        // Fallback re-fetches only the retained release URL; immutable payload SHA
        // must match before the alternate can post those prepared torrent bytes.
        tokio::time::timeout(hang(12), first.started.notified())
            .await
            .unwrap();
        first.release.notify_one();
        let receipt = receipt_until(
            &base,
            if changed_bytes {
                "rejected"
            } else {
                "observed"
            },
        )
        .await;
        assert_eq!(receipt["source"]["client_id"], second_client["id"]);
        assert_eq!(receipt["client_attempts"].as_array().unwrap().len(), 2);
        assert_eq!(
            receipt["client_attempts"][0]["error_code"],
            "provider_changed"
        );
        assert_eq!(
            receipt["client_attempts"][1]["state"],
            if changed_bytes {
                "definitely_not_submitted"
            } else {
                "observed"
            }
        );
        if changed_bytes {
            assert_eq!(receipt["error_code"], "release_changed");
        }
        let c = db.connect().await.unwrap();
        assert_eq!(c.query("SELECT identity_json IS NOT NULL FROM rss_client_attempts WHERE candidate_id=? AND ordinal=1",[receipt["id"].as_str().unwrap()]).await.unwrap().next().await.unwrap().unwrap().get::<i64>(0).unwrap(),1,"configuration race retains the first fetched-byte identity");
        assert!(first.adds.lock().unwrap().is_empty());
        assert_eq!(
            second.adds.lock().unwrap().len(),
            usize::from(!changed_bytes)
        );
        assert_eq!(until(&base, &command["id"]).await["status"], "succeeded");
        runtime.shutdown().await;
    }
}

#[tokio::test]
async fn tv_fallback_stops_on_invalid_or_changed_release_bytes() {
    for mode in [9, 10] {
        let scratch = Scratch(
            std::env::temp_dir().join(format!("hrrdarr-selection-bytes-{}", uuid::Uuid::new_v4())),
        );
        std::fs::create_dir(&scratch.0).unwrap();
        let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
        seed(&db).await;
        let state = Arc::new(Remote::default());
        state.mode.store(mode, Ordering::SeqCst);
        let (remote_base, _remote) = serve(
            axum::Router::new()
                .fallback(remote)
                .with_state(state.clone()),
        )
        .await;
        *state.endpoint.lock().unwrap() = remote_base.clone();
        let (failed_base, _failed) =
            serve(axum::Router::new().fallback(|| async { StatusCode::SERVICE_UNAVAILABLE })).await;
        let (base, _server, client) = app(db.clone()).await;
        let (indexer, healthy) = providers(&base, &remote_base).await;
        let (code,healthy)=request(&base,"PUT",&format!("/api/v1/providers/{}",healthy["id"].as_str().unwrap()),json!({"revision":healthy["revision"],"name":"alternate","enabled":true,"priority":50,"settings":healthy["settings"]})).await;
        assert_eq!(code, 200, "{healthy}");
        let (_, failed) = providers(&base, &failed_base).await;
        db.connect()
            .await
            .unwrap()
            .execute(
                "UPDATE download_refresh_schedules SET next_run_at=unixepoch()+3600",
                (),
            )
            .await
            .unwrap();
        let command = enqueue(
            &base,
            selection_target(&indexer, "tv", json!({"kind":"default"})),
        )
        .await;
        let runtime = commands::start(db.clone(), client).await.unwrap();
        until(&base, &command["id"]).await;
        let receipt = receipt_until(&base, "rejected").await;
        assert_eq!(receipt["client_attempts"][0]["client_id"], failed["id"]);
        assert_eq!(
            receipt["client_attempts"].as_array().unwrap().len(),
            if mode == 9 { 1 } else { 2 },
            "{receipt}"
        );
        if mode == 10 {
            assert_eq!(receipt["error_code"], "release_changed");
        }
        assert!(
            state.adds.lock().unwrap().is_empty(),
            "invalid or changed release bytes never permit an alternate POST"
        );
        assert_eq!(
            state.torrent_requests.load(Ordering::SeqCst),
            if mode == 9 { 1 } else { 3 }
        );
        let c = db.connect().await.unwrap();
        assert_eq!(
            c.query(
                "SELECT private_payload IS NULL FROM rss_candidates WHERE id=?",
                [receipt["id"].as_str().unwrap()]
            )
            .await
            .unwrap()
            .next()
            .await
            .unwrap()
            .unwrap()
            .get::<i64>(0)
            .unwrap(),
            1,
            "terminal settlement erases credentials-bearing retained release"
        );
        runtime.shutdown().await;
    }
}

#[tokio::test]
async fn default_tv_post_add_read_failure_retains_original_client_without_alternate_post() {
    // The second torrent is moved out of the configured category before it is found again.
    tokio::join!(post_add_read_failure(false), post_add_read_failure(true));
}
async fn post_add_read_failure(moved: bool) {
    let scratch = Scratch(std::env::temp_dir().join(format!(
        "hrrdarr-selection-read-failure-{}",
        uuid::Uuid::new_v4()
    )));
    std::fs::create_dir(&scratch.0).unwrap();
    let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
    seed(&db).await;
    let first = Arc::new(Remote::default());
    first.mode.store(11, Ordering::SeqCst);
    let alternative = Arc::new(Remote::default());
    let (first_base, _first_server) = serve(
        axum::Router::new()
            .fallback(remote)
            .with_state(first.clone()),
    )
    .await;
    let (alternative_base, _alternative_server) = serve(
        axum::Router::new()
            .fallback(remote)
            .with_state(alternative.clone()),
    )
    .await;
    let (base, _server, client) = app(db.clone()).await;
    let (indexer, download) = providers(&base, &first_base).await;
    let (_, other) = providers(&base, &alternative_base).await;
    let (code,other)=request(&base,"PUT",&format!("/api/v1/providers/{}",other["id"].as_str().unwrap()),json!({"revision":other["revision"],"name":"alternate","enabled":true,"priority":50,"settings":other["settings"]})).await;
    assert_eq!(code, 200, "{other}");
    db.connect()
        .await
        .unwrap()
        .execute(
            "UPDATE download_refresh_schedules SET next_run_at=unixepoch()+3600",
            (),
        )
        .await
        .unwrap();
    let command = enqueue(
        &base,
        selection_target(&indexer, "tv", json!({"kind":"default"})),
    )
    .await;
    let runtime = commands::start(db.clone(), client).await.unwrap();
    assert_eq!(until(&base, &command["id"]).await["status"], "failed");
    let receipt = receipt_until(&base, "reconciling").await;
    assert_eq!(receipt["source"]["client_id"], download["id"]);
    assert_eq!(receipt["client_attempts"].as_array().unwrap().len(), 1);
    assert_eq!(receipt["client_attempts"][0]["state"], "unknown");
    assert_eq!(first.adds.lock().unwrap().len(), 1);
    assert!(alternative.adds.lock().unwrap().is_empty());
    if moved {
        first.items.lock().unwrap()[0]["category"] = json!("movies");
    }
    let c = db.connect().await.unwrap();
    c.execute("INSERT INTO download_client_status(provider_id,media_type,config_revision,escalation_level,initial_failure_at,last_failure_at,disabled_until,next_health_at) VALUES(?,'tv',?,2,unixepoch()-60,unixepoch()-60,NULL,NULL)",
        libsql::params![download["id"].as_str().unwrap(), download["revision"].as_i64().unwrap()]).await.unwrap();
    first.mode.store(0, Ordering::SeqCst);
    // Reconciliation owns its attempt/deadline transition. Wait for the real
    // thirty-second retry instead of editing that invariant in the fixture.
    let settled = tokio::time::timeout(hang(45), async {
        loop {
            let (_, page) = request(&base, "GET", "/api/v1/rss/candidates", Value::Null).await;
            let current = page["items"]
                .as_array()
                .unwrap()
                .iter()
                .find(|v| v["id"] == receipt["id"])
                .unwrap();
            if current["status"] != "reconciling" {
                break current.clone();
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("real reconciliation retry deadline");
    // Reasoning: the in-category case was presence_unconfirmed. This receipt's sent hash is now
    // adopted there, but never from another category.
    let (status, attempt) = if moved {
        ("needs_attention", "unknown")
    } else {
        ("observed", "observed")
    };
    assert_eq!(settled["status"], status, "{settled}");
    assert_eq!(settled["error_code"].is_null(), !moved, "{settled}");
    assert_eq!(settled["client_attempts"][0]["state"], attempt);
    let mut rows = c
        .query(
            "SELECT observed_hash,(SELECT escalation_level FROM download_client_status) FROM rss_candidates",
            (),
        )
        .await
        .unwrap();
    let row = rows.next().await.unwrap().unwrap();
    let hash: Option<String> = row.get(0).unwrap();
    assert_eq!(hash.as_deref(), (!moved).then_some(TV));
    assert_eq!(
        row.get::<i64>(1).unwrap(),
        2,
        "only a fresh accepted add eases client backoff, never a later sighting"
    );
    assert_eq!(settled["source"]["client_id"], download["id"]);
    assert_eq!(settled["client_attempts"].as_array().unwrap().len(), 1);
    assert_eq!(first.adds.lock().unwrap().len(), 1);
    assert!(alternative.adds.lock().unwrap().is_empty());
    runtime.shutdown().await;
}

#[tokio::test]
async fn bound_movie_default_does_not_consume_unbound_worker_rotation() {
    let scratch = Scratch(std::env::temp_dir().join(format!(
        "hrrdarr-selection-rotation-{}",
        uuid::Uuid::new_v4()
    )));
    std::fs::create_dir(&scratch.0).unwrap();
    let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
    seed(&db).await;
    let left = Arc::new(Remote::default());
    let right = Arc::new(Remote::default());
    let (left_base, _left_server) = serve(
        axum::Router::new()
            .fallback(remote)
            .with_state(left.clone()),
    )
    .await;
    let (right_base, _right_server) = serve(
        axum::Router::new()
            .fallback(remote)
            .with_state(right.clone()),
    )
    .await;
    let (base, _server, client) = app(db.clone()).await;
    let (mut indexer, left_client) = providers(&base, &left_base).await;
    let (_, right_client) = providers(&base, &right_base).await;
    let (first, second) =
        if left_client["id"].as_str().unwrap() < right_client["id"].as_str().unwrap() {
            (&left_client, &right_client)
        } else {
            (&right_client, &left_client)
        };
    // Three distinct owned movie targets avoid reusing any receipt or torrent hash.
    db.connect().await.unwrap().execute_batch("INSERT INTO movie_metadata(id,tmdb_id,title,year,runtime,digital_release)VALUES(2,202,'Beacon',2020,100,'2020-01-01 00:00:00'),(3,203,'Cedar',2020,100,'2020-01-01 00:00:00'); INSERT INTO movies(id,metadata_id,path)VALUES(2,2,'/owned-beacon'),(3,3,'/owned-cedar'); INSERT INTO library_settings(media_type,movie_id,quality_profile_id,minimum_availability)VALUES('movies',2,2,'released'),('movies',3,2,'released'); UPDATE download_refresh_schedules SET next_run_at=unixepoch()+3600;").await.unwrap();
    let runtime = commands::start(db.clone(), client).await.unwrap();
    for step in 0..3 {
        if step == 1 {
            indexer = bind_client(&base, &indexer, "movies", second).await;
            *left.feed_override.lock().unwrap() =
                Some(("Beacon.2020.1080p.WEB-DL".into(), "3".repeat(40)));
        } else if step == 2 {
            let mut settings = indexer["settings"].clone();
            settings["movies"]["download_client_id"] = Value::Null;
            let (code,updated)=request(&base,"PUT",&format!("/api/v1/providers/{}",indexer["id"].as_str().unwrap()),json!({"revision":indexer["revision"],"name":"unbound","enabled":true,"priority":1,"settings":settings})).await;
            assert_eq!(code, 200, "{updated}");
            indexer = updated;
            *left.feed_override.lock().unwrap() =
                Some(("Cedar.2020.1080p.WEB-DL".into(), "4".repeat(40)));
        }
        let command = enqueue(
            &base,
            selection_target(&indexer, "movies", json!({"kind":"default"})),
        )
        .await;
        let done = until(&base, &command["id"]).await;
        assert_eq!(done["observed"], 1, "{done}");
        let (_, receipts) = request(
            &base,
            "GET",
            &format!(
                "/api/v1/rss/candidates?command_id={}",
                command["id"].as_str().unwrap()
            ),
            Value::Null,
        )
        .await;
        let expected = if step == 0 { first } else { second };
        assert_eq!(
            receipts["items"][0]["source"]["client_id"], expected["id"],
            "bound choice must not consume the next unbound rotation turn: step={step}"
        );
        assert_eq!(
            receipts["items"][0]["client_attempts"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
    }
    let first_remote = if first["id"] == left_client["id"] {
        &left
    } else {
        &right
    };
    let second_remote = if second["id"] == left_client["id"] {
        &left
    } else {
        &right
    };
    assert_eq!(first_remote.adds.lock().unwrap().as_slice(), [MOVIE]);
    assert_eq!(
        second_remote.adds.lock().unwrap().as_slice(),
        ["3".repeat(40), "4".repeat(40)]
    );
    runtime.shutdown().await;
}

#[tokio::test]
async fn worker_rotation_advances_movies_on_choice_and_tv_only_on_success() {
    for (media, failed) in [("movies", true), ("tv", true), ("tv", false)] {
        let scratch = Scratch(
            std::env::temp_dir().join(format!("hrrdarr-worker-rotation-{}", uuid::Uuid::new_v4())),
        );
        std::fs::create_dir(&scratch.0).unwrap();
        let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
        seed(&db).await;
        let left = Arc::new(Remote::default());
        let right = Arc::new(Remote::default());
        if failed {
            left.mode.store(12, Ordering::SeqCst);
            right.mode.store(12, Ordering::SeqCst);
        }
        *right.feed_override.lock().unwrap() = Some((
            if media == "tv" {
                "Beacon.S01E01.1080p.WEB-DL"
            } else {
                "Beacon.2020.1080p.WEB-DL"
            }
            .into(),
            "3".repeat(40),
        ));
        let (left_base, _left_server) = serve(
            axum::Router::new()
                .fallback(remote)
                .with_state(left.clone()),
        )
        .await;
        let (right_base, _right_server) = serve(
            axum::Router::new()
                .fallback(remote)
                .with_state(right.clone()),
        )
        .await;
        let (base, _server, client) = app(db.clone()).await;
        let (left_indexer, left_client) = providers(&base, &left_base).await;
        let (right_indexer, right_client) = providers(&base, &right_base).await;
        let mut sorted = [
            left_client["id"].as_str().unwrap().to_owned(),
            right_client["id"].as_str().unwrap().to_owned(),
        ];
        sorted.sort();
        // Distinct real library targets/indexer feeds prevent receipt deduplication
        // and target contention from obscuring the worker's client rotation.
        db.connect().await.unwrap().execute_batch("INSERT INTO series(id,tvdb_id,title,path)VALUES(2,102,'Beacon','/owned-beacon-tv'); INSERT INTO seasons(series_id,number)VALUES(2,1); INSERT INTO episodes(id,series_id,season,number,title,runtime,air_date_utc)VALUES(2,2,1,1,'Pilot',45,'2020-01-01 00:00:00'); INSERT INTO library_settings(media_type,series_id,quality_profile_id,series_type,use_scene_numbering)VALUES('tv',2,1,'standard',0); INSERT INTO movie_metadata(id,tmdb_id,title,year,runtime,digital_release)VALUES(2,202,'Beacon',2020,100,'2020-01-01 00:00:00'); INSERT INTO movies(id,metadata_id,path)VALUES(2,2,'/owned-beacon-movie'); INSERT INTO library_settings(media_type,movie_id,quality_profile_id,minimum_availability)VALUES('movies',2,2,'released'); UPDATE download_refresh_schedules SET next_run_at=unixepoch()+3600;").await.unwrap();
        let runtime = commands::start(db.clone(), client).await.unwrap();
        let left_target = selection_target(&left_indexer, media, json!({"kind":"default"}));
        let right_target = selection_target(&right_indexer, media, json!({"kind":"default"}));
        if failed {
            let (left_command, right_command) =
                tokio::join!(enqueue(&base, left_target), enqueue(&base, right_target));
            until(&base, &left_command["id"]).await;
            until(&base, &right_command["id"]).await;
            let receipts = tokio::time::timeout(hang(12), async {
                loop {
                    let (_, page) =
                        request(&base, "GET", "/api/v1/rss/candidates", Value::Null).await;
                    let items = page["items"].as_array().unwrap();
                    // TV all-safe exhaustion now retains unavailable work; generic
                    // movie probe failure still terminates without retry authority.
                    if items.len() == 2
                        && items.iter().all(|v| {
                            if media == "tv" {
                                v["status"] == "pending"
                                    && v["error_code"] == "download_client_unavailable"
                            } else {
                                v["status"] == "rejected"
                            }
                        })
                    {
                        break items.clone();
                    }
                    tokio::time::sleep(Duration::from_millis(30)).await;
                }
            })
            .await
            .unwrap();
            let mut movie_choices = Vec::new();
            for receipt in receipts {
                let attempts = receipt["client_attempts"].as_array().unwrap();
                assert!(
                    attempts
                        .iter()
                        .all(|v| v["state"] == "definitely_not_submitted"),
                    "{receipt}"
                );
                let chosen = attempts
                    .iter()
                    .map(|v| v["client_id"].as_str().unwrap().to_owned())
                    .collect::<Vec<_>>();
                if media == "movies" {
                    assert_eq!(chosen.len(), 1);
                    movie_choices.extend(chosen);
                } else {
                    assert_eq!(
                        chosen, sorted,
                        "failed TV attempts cannot consume the success cursor"
                    );
                }
            }
            if media == "movies" {
                movie_choices.sort();
                assert_eq!(
                    movie_choices, sorted,
                    "concurrent movie admissions consume distinct turns even when both chosen clients fail"
                );
            }
            assert!(left.adds.lock().unwrap().is_empty());
            assert!(right.adds.lock().unwrap().is_empty());
        } else {
            // TV advances after accepted success, so admit the second distinct
            // target only once the first remote add has an observed receipt.
            for (ordinal, target) in [left_target, right_target].into_iter().enumerate() {
                let command = enqueue(&base, target).await;
                assert_eq!(until(&base, &command["id"]).await["observed"], 1);
                let (_, page) = request(
                    &base,
                    "GET",
                    &format!(
                        "/api/v1/rss/candidates?command_id={}",
                        command["id"].as_str().unwrap()
                    ),
                    Value::Null,
                )
                .await;
                assert_eq!(page["items"][0]["source"]["client_id"], sorted[ordinal]);
                assert_eq!(
                    page["items"][0]["client_attempts"]
                        .as_array()
                        .unwrap()
                        .len(),
                    1
                );
            }
            assert_eq!(left.adds.lock().unwrap().len(), 1);
            assert_eq!(right.adds.lock().unwrap().len(), 1);
        }
        runtime.shutdown().await;
    }
}

// Wait for a real worker failure transition, not the initially admitted pending row.
async fn unavailable_receipt(base: &str) -> Value {
    tokio::time::timeout(hang(18), async {
        loop {
            let (_, page) = request(base, "GET", "/api/v1/rss/candidates", Value::Null).await;
            if let Some(row) = page["items"].as_array().unwrap().iter().find(|r| {
                r["status"] == "pending" && r["error_code"] == "download_client_unavailable"
            }) {
                return row.clone();
            }
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    })
    .await
    .expect("unavailable receipt deadline")
}

#[tokio::test]
async fn default_safe_retry_rounds_reopen_same_candidate_and_preserve_payload_authority() {
    for (media, automatic_search, changed_bytes) in [
        ("tv", false, false),
        ("tv", true, false),
        ("movies", false, false),
        ("movies", true, false),
        ("tv", false, true),
    ] {
        let scratch = Scratch(
            std::env::temp_dir().join(format!("hrrdarr-selection-rounds-{}", uuid::Uuid::new_v4())),
        );
        std::fs::create_dir(&scratch.0).unwrap();
        let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
        seed(&db).await;
        let feed = Arc::new(Remote::default());
        let peer = Arc::new(Remote::default());
        peer.mode
            .store(if media == "tv" { 12 } else { 13 }, Ordering::SeqCst);
        if changed_bytes {
            feed.mode.store(10, Ordering::SeqCst);
        }
        let (feed_base, _feed_server) = serve(
            axum::Router::new()
                .fallback(remote)
                .with_state(feed.clone()),
        )
        .await;
        *feed.endpoint.lock().unwrap() = feed_base.clone();
        let (peer_base, _peer_server) = serve(
            axum::Router::new()
                .fallback(remote)
                .with_state(peer.clone()),
        )
        .await;
        let (base, server, client) = app(db.clone()).await;
        let (indexer, mut download) = providers(&base, &feed_base).await;
        let mut settings = download["settings"].clone();
        settings["endpoint"] = json!(peer_base);
        let (code,updated)=request(&base,"PUT",&format!("/api/v1/providers/{}",download["id"].as_str().unwrap()),json!({"revision":download["revision"],"name":"round client","enabled":true,"priority":1,"settings":settings,"credentials":{"kind":"username_password","username":"owned","password":"owned"}})).await;
        assert_eq!(code, 200, "{updated}");
        download = updated;
        // A bound singleton exercises safe exhaustion without introducing an
        // alternate client or changing the original target's ownership.
        let indexer = bind_client(&base, &indexer, media, &download).await;
        let c = db.connect().await.unwrap();
        c.execute(
            "UPDATE download_refresh_schedules SET next_run_at=unixepoch()+3600",
            (),
        )
        .await
        .unwrap();
        let search_command = if automatic_search {
            if media == "tv" {
                c.execute("UPDATE series SET monitored=0", ())
                    .await
                    .unwrap();
            } else {
                c.execute(
                    "UPDATE movie_metadata SET digital_release='2099-01-01 00:00:00'",
                    (),
                )
                .await
                .unwrap();
            }
            let (code,command)=request(&base,"POST","/api/v1/search/commands",json!({"request_id":uuid::Uuid::new_v4(),"mode":"automatic","target":{"media_type":if media=="tv" {"episode"}else{"movie"},"id":1},"indexer_id":indexer["id"],"indexer_revision":indexer["revision"],"client_selection":{"kind":"default"},"priority":"normal"})).await;
            assert_eq!(code, 202, "{command}");
            Some(command)
        } else {
            enqueue(
                &base,
                selection_target(&indexer, media, json!({"kind":"default"})),
            )
            .await;
            None
        };
        let runtime = commands::start(db.clone(), client).await.unwrap();
        let waiting = unavailable_receipt(&base).await;
        let id = waiting["id"].as_str().unwrap();
        assert_eq!(
            waiting["client_attempts"].as_array().unwrap().len(),
            1,
            "{waiting}"
        );
        assert_eq!(waiting["client_attempts"][0]["selection_round"], 1);
        assert_eq!(
            waiting["client_attempts"][0]["state"],
            "definitely_not_submitted"
        );
        assert!(waiting["source"]["client_id"].is_null());
        assert!(peer.adds.lock().unwrap().is_empty());
        let row=c.query("SELECT private_payload,payload_expires_at,selection_round,selection_strict,selection_plan_json FROM rss_candidates WHERE id=?",[id]).await.unwrap().next().await.unwrap().unwrap();
        let encrypted = row.get::<Vec<u8>>(0).unwrap();
        let expiry = row.get::<i64>(1).unwrap();
        assert_eq!(row.get::<i64>(2).unwrap(), 1);
        assert_eq!(row.get::<i64>(3).unwrap(), 1);
        assert!(row.get::<Option<String>>(4).unwrap().is_none());
        drop(row);
        runtime.shutdown().await;
        server.stop().await;
        // Only an elapsed pending deadline is seeded. Every attempt and remote
        // observation is produced by the actual worker before/after reopening.
        c.execute("UPDATE rss_candidates SET not_before=0 WHERE id=?", [id])
            .await
            .unwrap();
        peer.mode.store(0, Ordering::SeqCst);
        drop(c);
        drop(db);
        let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
        let c = db.connect().await.unwrap();
        let row = c
            .query(
                "SELECT private_payload,payload_expires_at FROM rss_candidates WHERE id=?",
                [id],
            )
            .await
            .unwrap()
            .next()
            .await
            .unwrap()
            .unwrap();
        assert_eq!(row.get::<Vec<u8>>(0).unwrap(), encrypted);
        assert_eq!(row.get::<i64>(1).unwrap(), expiry);
        drop(row);
        let (base, _server, client) = app(db.clone()).await;
        let runtime = commands::start(db.clone(), client).await.unwrap();
        let receipt = receipt_until(
            &base,
            if changed_bytes {
                "rejected"
            } else {
                "observed"
            },
        )
        .await;
        assert_eq!(receipt["id"], waiting["id"]);
        let attempts = receipt["client_attempts"].as_array().unwrap();
        assert_eq!(attempts.len(), 2, "{receipt}");
        assert_eq!(attempts[0]["ordinal"], 1);
        assert_eq!(attempts[1]["ordinal"], 2);
        assert_eq!(attempts[1]["selection_round"], 2);
        assert!(attempts.iter().all(|a| a["client_id"] == download["id"]));
        if changed_bytes {
            assert_eq!(receipt["error_code"], "release_changed");
            assert!(peer.adds.lock().unwrap().is_empty());
        } else {
            assert_eq!(receipt["source"]["client_id"], download["id"]);
            assert_eq!(peer.adds.lock().unwrap().len(), 1);
        }
        let row=c.query("SELECT private_payload,payload_expires_at,selection_round FROM rss_candidates WHERE id=?",[id]).await.unwrap().next().await.unwrap().unwrap();
        assert!(row.get::<Option<Vec<u8>>>(0).unwrap().is_none());
        assert_eq!(row.get::<i64>(1).unwrap(), expiry);
        assert_eq!(row.get::<i64>(2).unwrap(), 2);
        if let Some(command) = search_command {
            let (_, summary) = request(
                &base,
                "GET",
                &format!(
                    "/api/v1/search/commands/{}",
                    command["id"].as_str().unwrap()
                ),
                Value::Null,
            )
            .await;
            assert_eq!(summary["selected_client_id"], download["id"]);
            assert_eq!(
                summary["selected_client_attempts"],
                receipt["client_attempts"]
            );
            assert_eq!(receipt["origin"]["mode"], "automatic");
        }
        runtime.shutdown().await;
    }
}

#[tokio::test]
async fn unavailable_protocol_parks_only_qualified_siblings_in_its_rss_batch() {
    let scratch = Scratch(
        std::env::temp_dir().join(format!("hrrdarr-selection-batch-{}", uuid::Uuid::new_v4())),
    );
    std::fs::create_dir(&scratch.0).unwrap();
    let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
    seed(&db).await;
    let failed = Arc::new(Remote::default());
    failed.mode.store(12, Ordering::SeqCst);
    let healthy = Arc::new(Remote::default());
    let (failed_base, _failed_server) = serve(
        axum::Router::new()
            .fallback(remote)
            .with_state(failed.clone()),
    )
    .await;
    let (healthy_base, _healthy_server) = serve(
        axum::Router::new()
            .fallback(remote)
            .with_state(healthy.clone()),
    )
    .await;
    let published = chrono::Utc::now().to_rfc2822();
    for (episode, date) in [
        (2, "Mon, 01 Jan 2024 12:00:00 +0000"),
        (3, published.as_str()),
    ] {
        let hash = format!("{episode:040}");
        failed.extra_feed.lock().unwrap().push_str(&format!(r#"<item><title>Harbor.S01E0{episode}.1080p.WEB-DL</title><guid>PRIVATE_BATCH_{episode}</guid><pubDate>{date}</pubDate><link>magnet:?xt=urn:btih:{hash}</link><torznab:attr name="magneturl" value="magnet:?xt=urn:btih:{hash}"/><torznab:attr name="category" value="5030"/><torznab:attr name="size" value="1073741824"/></item>"#));
    }
    let (base, server, client) = app(db.clone()).await;
    let (indexer, download) = providers(&base, &failed_base).await;
    let (other_indexer, other_client) = providers(&base, &healthy_base).await;
    let indexer = bind_client(&base, &indexer, "tv", &download).await;
    let other_indexer = bind_client(&base, &other_indexer, "movies", &other_client).await;
    let c = db.connect().await.unwrap();
    c.execute_batch("INSERT INTO episodes(id,series_id,season,number,title,runtime,air_date_utc) VALUES(2,1,1,2,'Second',45,'2020-01-01 00:00:00'),(3,1,1,3,'Third',45,'2020-01-01 00:00:00'); UPDATE download_refresh_schedules SET next_run_at=unixepoch()+3600;").await.unwrap();
    save_delay(&base, "tv", 60).await;
    let batch = enqueue(
        &base,
        selection_target(&indexer, "tv", json!({"kind":"default"})),
    )
    .await;
    let independent = enqueue(
        &base,
        selection_target(&other_indexer, "movies", json!({"kind":"default"})),
    )
    .await;
    let runtime = commands::start(db.clone(), client).await.unwrap();
    until(&base, &batch["id"]).await;
    assert_eq!(until(&base, &independent["id"]).await["observed"], 1);
    let (_, page) = request(
        &base,
        "GET",
        &format!(
            "/api/v1/rss/candidates?command_id={}",
            batch["id"].as_str().unwrap()
        ),
        Value::Null,
    )
    .await;
    let rows = page["items"].as_array().unwrap();
    assert_eq!(rows.len(), 3, "{page}");
    let qualified = rows
        .iter()
        .filter(|r| !r["title"].as_str().unwrap().contains("E03"))
        .collect::<Vec<_>>();
    assert!(
        qualified
            .iter()
            .all(|r| r["status"] == "pending" && r["error_code"] == "download_client_unavailable"),
        "{page}"
    );
    assert_eq!(
        qualified
            .iter()
            .map(|r| r["client_attempts"].as_array().unwrap().len())
            .sum::<usize>(),
        1,
        "the second qualified release must not make another client attempt"
    );
    let delayed = rows
        .iter()
        .find(|r| r["title"].as_str().unwrap().contains("E03"))
        .unwrap();
    assert_eq!(delayed["status"], "pending");
    assert!(delayed["error_code"].is_null());
    assert!(delayed["client_attempts"].as_array().unwrap().is_empty());
    assert!(!delayed["reasons"].as_array().unwrap().is_empty());
    assert!(delayed["not_before"].as_i64().unwrap() > chrono::Utc::now().timestamp() + 3000);
    assert!(failed.adds.lock().unwrap().is_empty());
    assert_eq!(healthy.adds.lock().unwrap().len(), 1);
    runtime.shutdown().await;
    server.stop().await;
    drop(c);
    drop(db);
    let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
    let (base, _server, client) = app(db.clone()).await;
    let runtime = commands::start(db.clone(), client).await.unwrap();
    let (_, reopened) = request(
        &base,
        "GET",
        &format!(
            "/api/v1/rss/candidates?command_id={}",
            batch["id"].as_str().unwrap()
        ),
        Value::Null,
    )
    .await;
    assert_eq!(
        reopened, page,
        "future unavailable/delay deadlines survive reopening unchanged"
    );
    runtime.shutdown().await;
}

#[tokio::test]
async fn interactive_default_failure_does_not_acquire_automatic_retry_authority() {
    for (media, no_client) in [("tv", false), ("tv", true), ("movies", true)] {
        let scratch = Scratch(
            std::env::temp_dir().join(format!("hrrdarr-direct-selection-{}", uuid::Uuid::new_v4())),
        );
        std::fs::create_dir(&scratch.0).unwrap();
        let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
        seed(&db).await;
        let peer = Arc::new(Remote::default());
        peer.mode.store(12, Ordering::SeqCst);
        let (peer_base, _peer_server) = serve(
            axum::Router::new()
                .fallback(remote)
                .with_state(peer.clone()),
        )
        .await;
        let (base, _server, client) = app(db.clone()).await;
        let (indexer, download) = providers(&base, &peer_base).await;
        let c = db.connect().await.unwrap();
        c.execute(
            "UPDATE download_refresh_schedules SET next_run_at=unixepoch()+3600",
            (),
        )
        .await
        .unwrap();
        if no_client {
            c.execute(
                "INSERT INTO tags(id,media_type,label)VALUES(1,?,'exclusive')",
                [media],
            )
            .await
            .unwrap();
            c.execute(
                "INSERT INTO download_client_tags(provider_id,media_type,tag_id)VALUES(?,?,1)",
                libsql::params![download["id"].as_str().unwrap(), media],
            )
            .await
            .unwrap();
        }
        let (code,command)=request(&base,"POST","/api/v1/search/commands",json!({"request_id":uuid::Uuid::new_v4(),"mode":"interactive","target":{"media_type":if media=="tv" {"episode"}else{"movie"},"id":1},"indexer_id":indexer["id"],"indexer_revision":indexer["revision"],"client_selection":{"kind":"default"},"priority":"normal"})).await;
        assert_eq!(code, 202, "{command}");
        let runtime = commands::start(db.clone(), client).await.unwrap();
        let result = tokio::time::timeout(hang(18), async {
            loop {
                let (_, results) = request(
                    &base,
                    "GET",
                    &format!(
                        "/api/v1/search/commands/{}/results",
                        command["id"].as_str().unwrap()
                    ),
                    Value::Null,
                )
                .await;
                if let Some(result) = results["items"].as_array().unwrap().first() {
                    break result.clone();
                }
                tokio::time::sleep(Duration::from_millis(30)).await;
            }
        })
        .await
        .unwrap();
        let (code, selected) = request(
            &base,
            "POST",
            &format!(
                "/api/v1/search/results/{}/grab",
                result["id"].as_str().unwrap()
            ),
            json!({}),
        )
        .await;
        assert!((200..300).contains(&code), "{selected}");
        let receipt = receipt_until(&base, "rejected").await;
        assert_eq!(receipt["id"], selected["id"]);
        assert_eq!(receipt["origin"]["mode"], "interactive");
        assert_eq!(
            receipt["client_attempts"].as_array().unwrap().len(),
            usize::from(!no_client)
        );
        let row=c.query("SELECT selection_strict,private_payload,selection_round FROM rss_candidates WHERE id=?",[receipt["id"].as_str().unwrap()]).await.unwrap().next().await.unwrap().unwrap();
        assert_eq!(row.get::<i64>(0).unwrap(), 0);
        assert!(row.get::<Option<Vec<u8>>>(1).unwrap().is_none());
        assert_eq!(row.get::<i64>(2).unwrap(), i64::from(!no_client));
        assert!(peer.adds.lock().unwrap().is_empty());
        runtime.shutdown().await;
    }
}

#[tokio::test]
async fn selection_capacity_change_during_preparation_is_terminal_without_fallback() {
    for media in ["tv", "movies"] {
        let scratch = Scratch(std::env::temp_dir().join(format!(
            "hrrdarr-revalidation-capacity-{}",
            uuid::Uuid::new_v4()
        )));
        std::fs::create_dir(&scratch.0).unwrap();
        let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
        seed(&db).await;
        let selected = Arc::new(Remote::default());
        selected.mode.store(4, Ordering::SeqCst);
        selected.torrent_barrier_limit.store(1, Ordering::SeqCst);
        let alternative = Arc::new(Remote::default());
        let (selected_base, _selected_server) = serve(
            axum::Router::new()
                .fallback(remote)
                .with_state(selected.clone()),
        )
        .await;
        *selected.endpoint.lock().unwrap() = selected_base.clone();
        let (alternative_base, _alternative_server) = serve(
            axum::Router::new()
                .fallback(remote)
                .with_state(alternative.clone()),
        )
        .await;
        let (base, _server, client) = app(db.clone()).await;
        let (indexer, download) = providers(&base, &selected_base).await;
        let (_, alternate) = providers(&base, &alternative_base).await;
        let (code,alternate)=request(&base,"PUT",&format!("/api/v1/providers/{}",alternate["id"].as_str().unwrap()),json!({"revision":alternate["revision"],"name":"alternate","enabled":true,"priority":50,"settings":alternate["settings"]})).await;
        assert_eq!(code, 200, "{alternate}");
        let c = db.connect().await.unwrap();
        c.execute(
            "UPDATE download_refresh_schedules SET next_run_at=unixepoch()+3600",
            (),
        )
        .await
        .unwrap();
        let command = enqueue(
            &base,
            selection_target(&indexer, media, json!({"kind":"default"})),
        )
        .await;
        let runtime = commands::start(db.clone(), client).await.unwrap();
        tokio::time::timeout(hang(12), selected.started.notified())
            .await
            .unwrap();
        // Real selection captured the two-client configuration. While its first
        // torrent fetch is paused, add valid imported client configurations to
        // cross the selector's 128-client bound. Migration 0092 refuses a 129th
        // download-client scope per domain on every write, so an over-bound registry
        // now exists only when its scopes predate 0092 (the migration never rejects
        // existing rows). The seam first proves the bound refuses the 129th scope,
        // then writes that scope with 0092's two capacity triggers absent and
        // reinstalls them from the migration text in the same transaction: the
        // committed state equals an upgraded over-limit database. No receipts,
        // attempts or schedules are fabricated, and no other trigger is removed.
        let tx = c
            .transaction_with_behavior(libsql::TransactionBehavior::Immediate)
            .await
            .unwrap();
        let scope_sql = "INSERT INTO provider_scopes(provider_id,implementation,media_type,category,recent_priority,older_priority,initial_state,content_layout,sequential_order,first_last_first,add_tags)VALUES(?,'qbittorrent',?,?,0,0,'started','default',0,0,0)";
        // Two existing clients + 126 reach the bound; the 127th addition is the 129th client.
        for n in 0..127 {
            let id = uuid::Uuid::new_v4().to_string();
            tx.execute("INSERT INTO providers(id,implementation,name,enabled,priority,revision,settings_version,endpoint)VALUES(?,'qbittorrent',?,1,50,1,1,?)",libsql::params![id.clone(),id.clone(),alternative_base.clone()]).await.unwrap();
            let scope = tx
                .execute(scope_sql, libsql::params![id.clone(), media, media])
                .await;
            if n < 126 {
                scope.unwrap();
                continue;
            }
            let refused = scope.unwrap_err().to_string();
            assert!(refused.contains("download_client_capacity"), "{refused}");
            tx.execute_batch("DROP TRIGGER download_client_scope_capacity_insert; DROP TRIGGER download_client_scope_capacity_update;").await.unwrap();
            tx.execute(scope_sql, libsql::params![id, media, media])
                .await
                .unwrap();
            tx.execute_batch(include_str!(
                "../../migrations/0092_download_client_capacity.sql"
            ))
            .await
            .unwrap();
        }
        tx.commit().await.unwrap();
        selected.release.notify_one();
        let receipt = receipt_until(&base, "rejected").await;
        assert_eq!(receipt["error_code"], "refresh_limit", "{receipt}");
        assert_eq!(receipt["source"]["client_id"], download["id"]);
        let attempts = receipt["client_attempts"].as_array().unwrap();
        assert_eq!(attempts.len(), 1, "{receipt}");
        assert_eq!(attempts[0]["state"], "definitely_not_submitted");
        assert_eq!(attempts[0]["error_code"], "refresh_limit");
        assert_eq!(attempts[0]["selection_round"], 1);
        let row=c.query("SELECT selection_strict,private_payload,not_before,(SELECT identity_json IS NOT NULL FROM rss_client_attempts WHERE candidate_id=c.id AND ordinal=1),(SELECT count(*) FROM rss_hash_claims WHERE candidate_id=c.id) FROM rss_candidates c WHERE id=?",[receipt["id"].as_str().unwrap()]).await.unwrap().next().await.unwrap().unwrap();
        assert_eq!(row.get::<i64>(0).unwrap(), 0);
        assert!(row.get::<Option<Vec<u8>>>(1).unwrap().is_none());
        assert!(row.get::<Option<i64>>(2).unwrap().is_none());
        assert_eq!(
            row.get::<i64>(3).unwrap(),
            1,
            "retain the fetched identity even when capacity aborts the selected attempt"
        );
        assert_eq!(row.get::<i64>(4).unwrap(), 0);
        assert_eq!(selected.torrent_requests.load(Ordering::SeqCst), 1);
        assert!(selected.adds.lock().unwrap().is_empty());
        assert!(alternative.adds.lock().unwrap().is_empty());
        assert_eq!(until(&base, &command["id"]).await["status"], "succeeded");
        runtime.shutdown().await;
    }
}

// A view preserves every invariant-bearing table/trigger while producing a real
// SQLite lookup error only when the selected provider column is actually read.
async fn install_provider_lookup_fault(c: &libsql::Connection, column: &str, provider_id: &str) {
    assert!(matches!(column, "endpoint" | "revision"));
    let mut rows = c.query("PRAGMA table_info(providers)", ()).await.unwrap();
    let mut columns = Vec::new();
    while let Some(row) = rows.next().await.unwrap() {
        let name = row.get::<String>(1).unwrap();
        columns.push(if name==column {format!("CASE WHEN (SELECT enabled FROM provider_lookup_fault)=1 AND id=(SELECT provider_id FROM provider_lookup_fault) THEN abs(-9223372036854775808) ELSE {name} END AS {name}")} else {name});
    }
    drop(rows);
    // Scope the injected fault to the selected client. Failing every endpoint
    // would stop the indexer's feed capture before preparation is ever reached.
    c.execute_batch(
        "CREATE TABLE provider_lookup_fault(enabled INTEGER NOT NULL, provider_id TEXT NOT NULL)",
    )
    .await
    .unwrap();
    c.execute(
        "INSERT INTO provider_lookup_fault VALUES(0,?)",
        [provider_id],
    )
    .await
    .unwrap();
    c.execute_batch(&format!("ALTER TABLE providers RENAME TO provider_lookup_source; CREATE VIEW providers AS SELECT {} FROM provider_lookup_source;",columns.join(","))).await.unwrap();
}
async fn remove_provider_lookup_fault(c: &libsql::Connection) {
    c.execute_batch("DROP VIEW providers; ALTER TABLE provider_lookup_source RENAME TO providers; DROP TABLE provider_lookup_fault;").await.unwrap();
}

#[tokio::test]
async fn preparation_local_storage_failure_preserves_attempt_and_fetched_byte_anchor() {
    for (media, after_fetch, changed_bytes) in [
        ("tv", false, false),
        ("movies", false, false),
        ("tv", true, false),
        ("movies", true, false),
        ("tv", true, true),
        ("movies", true, true),
    ] {
        eprintln!(
            "preparation storage case media={media} after_fetch={after_fetch} changed_bytes={changed_bytes}"
        );
        let scratch = Scratch(std::env::temp_dir().join(format!(
            "hrrdarr-preparation-storage-{}",
            uuid::Uuid::new_v4()
        )));
        std::fs::create_dir(&scratch.0).unwrap();
        let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
        seed(&db).await;
        let peer = Arc::new(Remote::default());
        peer.mode.store(4, Ordering::SeqCst);
        peer.torrent_barrier_limit.store(1, Ordering::SeqCst);
        if changed_bytes {
            peer.torrent_change_after.store(1, Ordering::SeqCst);
        }
        let (peer_base, _peer_server) = serve(
            axum::Router::new()
                .fallback(remote)
                .with_state(peer.clone()),
        )
        .await;
        *peer.endpoint.lock().unwrap() = peer_base.clone();
        let (base, _server, client) = app(db.clone()).await;
        let (indexer, download) = providers(&base, &peer_base).await;
        let c = db.connect().await.unwrap();
        c.execute(
            "UPDATE download_refresh_schedules SET next_run_at=unixepoch()+3600",
            (),
        )
        .await
        .unwrap();
        let command = enqueue(
            &base,
            selection_target(&indexer, media, json!({"kind":"default"})),
        )
        .await;
        install_provider_lookup_fault(
            &c,
            if after_fetch { "revision" } else { "endpoint" },
            download["id"].as_str().unwrap(),
        )
        .await;
        if !after_fetch {
            c.execute("UPDATE provider_lookup_fault SET enabled=1", ())
                .await
                .unwrap();
        }
        let runtime = commands::start(db.clone(), client).await.unwrap();
        if after_fetch {
            tokio::time::timeout(hang(12), peer.started.notified())
                .await
                .unwrap();
            c.execute("UPDATE provider_lookup_fault SET enabled=1", ())
                .await
                .unwrap();
            peer.release.notify_one();
        }
        tokio::time::timeout(hang(12), async {
            loop {
                if c.query(
                    "SELECT 1 FROM rss_commands WHERE id=? AND error_code='storage_error'",
                    [command["id"].as_str().unwrap()],
                )
                .await
                .unwrap()
                .next()
                .await
                .unwrap()
                .is_some()
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(30)).await;
            }
        })
        .await
        .expect("local preparation lookup failure must propagate to command retry");
        let row=c.query("SELECT id,private_payload,payload_expires_at,selection_round,active_attempt,client_id,status,selection_strict FROM rss_candidates WHERE command_id=?",[command["id"].as_str().unwrap()]).await.unwrap().next().await.unwrap().unwrap();
        let id = row.get::<String>(0).unwrap();
        let payload = row.get::<Vec<u8>>(1).unwrap();
        let expiry = row.get::<i64>(2).unwrap();
        assert_eq!(row.get::<i64>(3).unwrap(), 1);
        assert_eq!(row.get::<i64>(4).unwrap(), 1);
        assert_eq!(
            row.get::<String>(5).unwrap(),
            download["id"].as_str().unwrap()
        );
        assert_eq!(row.get::<String>(6).unwrap(), "pending");
        assert_eq!(row.get::<i64>(7).unwrap(), 0);
        drop(row);
        let row=c.query("SELECT state,identity_json,count(*) OVER() FROM rss_client_attempts WHERE candidate_id=?",[id.as_str()]).await.unwrap().next().await.unwrap().unwrap();
        assert_eq!(
            row.get::<String>(0).unwrap(),
            if after_fetch { "prepared" } else { "selected" }
        );
        assert_eq!(row.get::<Option<String>>(1).unwrap().is_some(), after_fetch);
        assert_eq!(row.get::<i64>(2).unwrap(), 1);
        drop(row);
        assert!(peer.adds.lock().unwrap().is_empty());
        assert_eq!(
            peer.torrent_requests.load(Ordering::SeqCst),
            u8::from(after_fetch)
        );
        assert_eq!(
            c.query("SELECT count(*) FROM download_client_status", ())
                .await
                .unwrap()
                .next()
                .await
                .unwrap()
                .unwrap()
                .get::<i64>(0)
                .unwrap(),
            0
        );
        remove_provider_lookup_fault(&c).await;
        // Only the command retry deadline is elapsed; attempt/round/payload facts
        // remain exclusively worker-owned throughout the real storage fault.
        c.execute(
            "UPDATE rss_commands SET next_attempt_at=0 WHERE id=?",
            [command["id"].as_str().unwrap()],
        )
        .await
        .unwrap();
        let row = c
            .query(
                "SELECT private_payload,payload_expires_at FROM rss_candidates WHERE id=?",
                [id.as_str()],
            )
            .await
            .unwrap()
            .next()
            .await
            .unwrap()
            .unwrap();
        assert_eq!(row.get::<Vec<u8>>(0).unwrap(), payload);
        assert_eq!(row.get::<i64>(1).unwrap(), expiry);
        drop(row);
        if !after_fetch {
            tokio::time::timeout(hang(12), peer.started.notified())
                .await
                .unwrap();
            peer.release.notify_one();
        }
        let receipt = receipt_until(
            &base,
            if changed_bytes {
                "rejected"
            } else {
                "observed"
            },
        )
        .await;
        assert_eq!(receipt["id"], id);
        assert_eq!(receipt["source"]["client_id"], download["id"]);
        assert_eq!(receipt["client_attempts"].as_array().unwrap().len(), 1);
        assert_eq!(receipt["client_attempts"][0]["ordinal"], 1);
        assert_eq!(receipt["client_attempts"][0]["selection_round"], 1);
        if changed_bytes {
            assert_eq!(receipt["error_code"], "release_changed");
        }
        assert_eq!(peer.adds.lock().unwrap().len(), usize::from(!changed_bytes));
        assert_eq!(
            c.query(
                "SELECT payload_expires_at FROM rss_candidates WHERE id=?",
                [id]
            )
            .await
            .unwrap()
            .next()
            .await
            .unwrap()
            .unwrap()
            .get::<i64>(0)
            .unwrap(),
            expiry
        );
        runtime.shutdown().await;
    }
}

#[tokio::test]
async fn safe_submission_storage_failure_reopens_same_attempt_without_alternative() {
    for (media, after_safe_result, changed_bytes) in [
        ("movies", true, false),
        ("tv", false, false),
        ("movies", false, false),
        ("tv", true, false),
        ("tv", false, true),
        ("movies", false, true),
    ] {
        eprintln!(
            "submission storage case media={media} after_safe_result={after_safe_result} changed_bytes={changed_bytes}"
        );
        let scratch = Scratch(
            std::env::temp_dir().join(format!("hrrdarr-submit-storage-{}", uuid::Uuid::new_v4())),
        );
        std::fs::create_dir(&scratch.0).unwrap();
        let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
        seed(&db).await;
        let feed = Arc::new(Remote::default());
        feed.mode.store(10, Ordering::SeqCst);
        feed.torrent_barrier_limit.store(1, Ordering::SeqCst);
        let peer = Arc::new(Remote::default());
        if after_safe_result {
            peer.mode.store(14, Ordering::SeqCst);
            *peer.submission_barrier_db.lock().unwrap() = Some(Arc::downgrade(&db));
        }
        let alternate = Arc::new(Remote::default());
        let (feed_base, _feed_server) = serve(
            axum::Router::new()
                .fallback(remote)
                .with_state(feed.clone()),
        )
        .await;
        *feed.endpoint.lock().unwrap() = feed_base.clone();
        let (peer_base, _peer_server) = serve(
            axum::Router::new()
                .fallback(remote)
                .with_state(peer.clone()),
        )
        .await;
        let (alternate_base, _alternate_server) = serve(
            axum::Router::new()
                .fallback(remote)
                .with_state(alternate.clone()),
        )
        .await;
        let (base, server, client) = app(db.clone()).await;
        let (indexer, download) = providers(&base, &feed_base).await;
        let mut settings = download["settings"].clone();
        settings["endpoint"] = json!(peer_base);
        let (code,download)=request(&base,"PUT",&format!("/api/v1/providers/{}",download["id"].as_str().unwrap()),json!({"revision":download["revision"],"name":"selected","enabled":true,"priority":1,"settings":settings})).await;
        assert_eq!(code, 200, "{download}");
        let (_, other) = providers(&base, &alternate_base).await;
        let (code,other)=request(&base,"PUT",&format!("/api/v1/providers/{}",other["id"].as_str().unwrap()),json!({"revision":other["revision"],"name":"alternate","enabled":true,"priority":50,"settings":other["settings"]})).await;
        assert_eq!(code, 200, "{other}");
        let c = db.connect().await.unwrap();
        c.execute(
            "UPDATE download_refresh_schedules SET next_run_at=unixepoch()+3600",
            (),
        )
        .await
        .unwrap();
        let _command = enqueue(
            &base,
            selection_target(&indexer, media, json!({"kind":"default"})),
        )
        .await;
        install_provider_lookup_fault(
            &c,
            if after_safe_result {
                "revision"
            } else {
                "endpoint"
            },
            download["id"].as_str().unwrap(),
        )
        .await;
        if !after_safe_result {
            // Fault activation follows the real dispatch journal transaction, so
            // preparation succeeds and submit's initial snapshot is the failing read.
            c.execute_batch("CREATE TRIGGER inject_submit_lookup_fault AFTER UPDATE OF status ON rss_candidates WHEN NEW.status='submitting' BEGIN UPDATE provider_lookup_fault SET enabled=1; END;").await.unwrap();
        }
        let runtime = commands::start(db.clone(), client).await.unwrap();
        if after_safe_result {
            tokio::time::timeout(hang(12), peer.started.notified())
                .await
                .unwrap();
            // A probe from an unrelated startup check cannot stand in for the
            // selected attempt's submission boundary.
            let (_, page) = request(&base, "GET", "/api/v1/rss/candidates", Value::Null).await;
            assert!(
                page["items"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|r| r["status"] == "submitting"
                        && r["source"]["client_id"] == download["id"]),
                "probe barrier must belong to the selected submission: {page}"
            );
            c.execute("UPDATE provider_lookup_fault SET enabled=1", ())
                .await
                .unwrap();
            peer.release.notify_one();
        }
        let receipt = tokio::time::timeout(hang(12), async {
            loop {
                let (_, page) = request(&base, "GET", "/api/v1/rss/candidates", Value::Null).await;
                if let Some(row) = page["items"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|r| r["error_code"] == "local_storage_retry")
                {
                    break row.clone();
                }
                tokio::time::sleep(Duration::from_millis(30)).await;
            }
        })
        .await
        .expect("safe local submission storage retry deadline");
        let id = receipt["id"].as_str().unwrap().to_owned();
        assert_eq!(receipt["status"], "pending");
        assert_eq!(receipt["source"]["client_id"], download["id"]);
        assert_eq!(receipt["client_attempts"].as_array().unwrap().len(), 1);
        assert_eq!(receipt["client_attempts"][0]["state"], "prepared");
        assert_eq!(
            receipt["client_attempts"][0]["error_code"],
            "local_storage_retry"
        );
        let row=c.query("SELECT private_payload,payload_expires_at,selection_round,active_attempt,selection_strict,submission_identity_json,(SELECT count(*) FROM rss_hash_claims WHERE candidate_id=c.id) FROM rss_candidates c WHERE id=?",[id.as_str()]).await.unwrap().next().await.unwrap().unwrap();
        let payload = row.get::<Vec<u8>>(0).unwrap();
        let expiry = row.get::<i64>(1).unwrap();
        let identity = row.get::<String>(5).unwrap();
        assert_eq!(row.get::<i64>(2).unwrap(), 1);
        assert_eq!(row.get::<i64>(3).unwrap(), 1);
        assert_eq!(row.get::<i64>(4).unwrap(), 0);
        assert_eq!(row.get::<i64>(6).unwrap(), 0);
        drop(row);
        assert_eq!(feed.torrent_requests.load(Ordering::SeqCst), 2);
        assert!(peer.adds.lock().unwrap().is_empty());
        assert!(alternate.adds.lock().unwrap().is_empty());
        assert_eq!(
            c.query("SELECT count(*) FROM download_client_status", ())
                .await
                .unwrap()
                .next()
                .await
                .unwrap()
                .unwrap()
                .get::<i64>(0)
                .unwrap(),
            0
        );
        runtime.shutdown().await;
        server.stop().await;
        if !after_safe_result {
            c.execute_batch("DROP TRIGGER inject_submit_lookup_fault")
                .await
                .unwrap();
        }
        remove_provider_lookup_fault(&c).await;
        // Reopen with the real thirty-second deadline intact. The original
        // journal entry, client, payload, expiry and SHA remain unchanged.
        peer.mode.store(0, Ordering::SeqCst);
        if !changed_bytes {
            feed.mode.store(0, Ordering::SeqCst);
        }
        drop(c);
        drop(db);
        let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
        let c = db.connect().await.unwrap();
        let row=c.query("SELECT private_payload,payload_expires_at,submission_identity_json FROM rss_candidates WHERE id=?",[id.as_str()]).await.unwrap().next().await.unwrap().unwrap();
        assert_eq!(row.get::<Vec<u8>>(0).unwrap(), payload);
        assert_eq!(row.get::<i64>(1).unwrap(), expiry);
        assert_eq!(row.get::<String>(2).unwrap(), identity);
        drop(row);
        let (base, _server, client) = app(db.clone()).await;
        let runtime = commands::start(db.clone(), client).await.unwrap();
        let expected = if changed_bytes {
            "rejected"
        } else {
            "observed"
        };
        let result = tokio::time::timeout(hang(45), async {
            loop {
                let (_, page) = request(&base, "GET", "/api/v1/rss/candidates", Value::Null).await;
                if let Some(row) = page["items"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|r| r["id"] == id && r["status"] == expected)
                {
                    break row.clone();
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .expect("real local-storage retry deadline");
        assert_eq!(result["id"], id);
        assert_eq!(result["source"]["client_id"], download["id"]);
        assert_eq!(result["client_attempts"].as_array().unwrap().len(), 1);
        assert_eq!(result["client_attempts"][0]["ordinal"], 1);
        assert_eq!(result["client_attempts"][0]["selection_round"], 1);
        if changed_bytes {
            assert_eq!(result["error_code"], "release_changed");
        } else {
            assert!(result["client_attempts"][0]["error_code"].is_null());
        }
        assert_eq!(peer.adds.lock().unwrap().len(), usize::from(!changed_bytes));
        assert!(alternate.adds.lock().unwrap().is_empty());
        assert_eq!(
            c.query(
                "SELECT payload_expires_at FROM rss_candidates WHERE id=?",
                [id]
            )
            .await
            .unwrap()
            .next()
            .await
            .unwrap()
            .unwrap()
            .get::<i64>(0)
            .unwrap(),
            expiry
        );
        runtime.shutdown().await;
    }
}

#[tokio::test]
async fn release_push_matches_typed_targets_without_refetch_or_duplicate_dispatch() {
    let case = CapacityCase::new().await;
    let path = "/api/v1/release-push";
    for (media, title, category, hash, expected) in [
        (
            "tv",
            "Harbor.S01E01.1080p.WEB-DL",
            5030,
            TV,
            json!({"media_type":"tv","series_id":1,"episode_ids":[1]}),
        ),
        (
            "movies",
            "Harbor.2020.1080p.WEB-DL",
            2030,
            MOVIE,
            json!({"media_type":"movies","movie_id":1}),
        ),
    ] {
        let body = json!({"request_id":uuid::Uuid::new_v4(),"source":case.target(media),"target":expected,
        "release":{"title":title,"guid":format!("PRIVATE_RSS_GUID-{media}"),"download_url":format!("magnet:?xt=urn:btih:{hash}"),
        "category":category,"size_bytes":1073741824,"published_at":"2024-01-01T12:00:00Z","seeders":10}});
        let mut invalid = body.clone();
        invalid["source"]["media_type"] = json!(if media == "tv" { "movies" } else { "tv" });
        assert_eq!(request(&case.base, "POST", path, invalid).await.0, 400);
        let mut invalid = body.clone();
        invalid["release"]["category"] = json!(9999);
        assert_eq!(request(&case.base, "POST", path, invalid).await.0, 409);
        let mut invalid = body.clone();
        invalid["release"]["download_url"] = json!("https://other.invalid/PRIVATE_RSS_LOCATOR");
        assert_eq!(request(&case.base, "POST", path, invalid).await.0, 400);
        let mut invalid = body.clone();
        invalid["release"]["title"] = json!("Unrelated.1999.S03E04.WEB-DL");
        assert_eq!(request(&case.base, "POST", path, invalid).await.0, 409);
        let (status, candidate) = request(&case.base, "POST", path, body.clone()).await;
        assert_eq!(status, 202, "{candidate}");
        assert_eq!(candidate["target"], expected, "{candidate}");
        assert_eq!(candidate["status"], "pending");
        assert!(candidate["command_id"].is_null());
        let lookup = format!("{path}/{}", body["request_id"].as_str().unwrap());
        let (code, receipt) = request(&case.base, "GET", &lookup, Value::Null).await;
        assert_eq!(code, 200);
        // The worker may already have advanced the status, but the target is immutable.
        assert_eq!(receipt["target"], expected);
        assert_eq!(receipt["id"], candidate["id"]);
        let mut edited = body.clone();
        edited["release"]["size_bytes"] = json!(55);
        assert_eq!(request(&case.base, "POST", path, edited).await.0, 409);
        for _ in 0..4 {
            if scalar(
                &case.c,
                "SELECT COUNT(*) FROM rss_candidates WHERE status='pending' OR status='prepared'",
            )
            .await
                == 0
            {
                break;
            }
            assert!(case.driver.step().await.unwrap());
        }
        let (status, replay) = request(&case.base, "POST", path, body).await;
        assert_eq!(status, 200);
        assert_eq!(replay["id"], candidate["id"]);
        assert_eq!(replay["status"], "observed", "{replay}");
    }
    assert_eq!(
        scalar(&case.c, "SELECT count(*) FROM release_push_receipts").await,
        2
    );
    assert_eq!(
        scalar(&case.c, "SELECT count(*) FROM rss_commands").await,
        0
    );
    assert!(case.remote.indexer_requests.lock().unwrap().is_empty());
    assert_eq!(case.remote.adds.lock().unwrap().as_slice(), [TV, MOVIE]);
}

#[tokio::test]
async fn release_push_replay_survives_feed_recapture_after_cancellation() {
    let case = CapacityCase::new().await;
    let path = "/api/v1/release-push";
    let body = json!({"request_id":uuid::Uuid::new_v4(),"source":case.target("tv"),
        "target":{"media_type":"tv","series_id":1,"episode_ids":[1]},
        "release":{"title":"Harbor.S01E01.1080p.WEB-DL","guid":format!("PRIVATE_RSS_GUID-{TV}"),
        "download_url":format!("magnet:?xt=urn:btih:{TV}"),"category":5030,"size_bytes":1073741824,
        "published_at":"2024-01-01T12:00:00Z","seeders":10}});
    let (status, original) = request(&case.base, "POST", path, body.clone()).await;
    assert_eq!(status, 202, "{original}");
    // Simulate cancellation before submission. The peer returns the same GUID via RSS.
    assert_eq!(case.c.execute("UPDATE rss_candidates SET status='cancelled',private_payload=NULL WHERE status='pending'", ()).await.unwrap(),1);
    let feed = case.run("tv").await;
    assert_eq!(feed["status"], "succeeded", "{feed}");
    assert_eq!(feed["fetched"], 1);
    let (status, replay) = request(&case.base, "POST", path, body).await;
    assert_eq!(status, 200, "{replay}");
    assert_eq!(replay["id"], original["id"]);
    assert_eq!(replay["status"], "cancelled");
    assert!(case.remote.adds.lock().unwrap().is_empty());
}

#[tokio::test]
async fn release_push_bounds_rejected_receipts_across_domains_without_losing_replay() {
    let case = CapacityCase::new().await;
    let path = "/api/v1/release-push";
    case.c
        .execute("UPDATE episodes SET monitored=0 WHERE id=1", ())
        .await
        .unwrap();
    let tv = json!({"request_id":uuid::Uuid::new_v4(),"source":case.target("tv"),
        "target":{"media_type":"tv","series_id":1,"episode_ids":[1]},
        "release":{"title":"Harbor.S01E01.1080p.WEB-DL","guid":"PRIVATE_RSS_GUID-tv",
        "download_url":format!("magnet:?xt=urn:btih:{TV}"),"category":5030,"size_bytes":1073741824,
        "published_at":"2024-01-01T12:00:00Z","seeders":10}});
    let (status, first) = request(&case.base, "POST", path, tv.clone()).await;
    assert_eq!(status, 202, "{first}");
    assert_eq!(first["status"], "rejected", "{first}");

    // Fill the rest of the receipt budget with matching, payload-free rejection pairs.
    let tx = case.c.transaction().await.unwrap();
    tx.execute("WITH RECURSIVE ids(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM ids WHERE n<4095)
        INSERT INTO release_push_receipts(request_id,request_digest,candidate_id,source_json,fingerprint,captured_target_json)
        SELECT printf('00000000-0000-4000-8000-%012x',n),request_digest,printf('00000001-0000-4000-8000-%012x',n),
               source_json,printf('%064x',n),captured_target_json FROM ids CROSS JOIN release_push_receipts", ()).await.unwrap();
    tx.execute("INSERT INTO rss_candidates(id,indexer_id,indexer_revision,client_id,client_revision,media_type,
            fingerprint,title,status,decision_reasons_json,not_before,created_at,updated_at,selection_kind)
        SELECT p.candidate_id,r.indexer_id,r.indexer_revision,r.client_id,r.client_revision,r.media_type,
            p.fingerprint,r.title,r.status,r.decision_reasons_json,r.not_before,r.created_at,r.updated_at,r.selection_kind
        FROM release_push_receipts p CROSS JOIN rss_candidates r WHERE r.id=? AND p.candidate_id!=r.id",
        [first["id"].as_str().unwrap()]).await.unwrap();
    tx.commit().await.unwrap();
    assert_eq!(
        scalar(&case.c, "SELECT count(*) FROM rss_dispatch_slots").await,
        0
    );
    let movie = json!({"request_id":uuid::Uuid::new_v4(),"source":case.target("movies"),
        "target":{"media_type":"movies","movie_id":1},
        "release":{"title":"Harbor.2020.1080p.WEB-DL","guid":"PRIVATE_RSS_GUID-movie",
        "download_url":format!("magnet:?xt=urn:btih:{MOVIE}"),"category":2030,"size_bytes":1073741824,
        "published_at":"2024-01-01T12:00:00Z","seeders":10}});
    let (status, error) = request(&case.base, "POST", path, movie.clone()).await;
    assert_eq!(status, 429, "{error}");
    assert_eq!(
        scalar(&case.c, "SELECT count(*) FROM rss_candidates").await,
        4096
    );
    let (status, replay) = request(&case.base, "POST", path, tv).await;
    assert_eq!(status, 200);
    assert_eq!(replay["id"], first["id"]);
    let delete = format!("/api/v1/rss/candidates/{}", first["id"].as_str().unwrap());
    assert_eq!(
        request(&case.base, "DELETE", &delete, Value::Null).await.0,
        204
    );
    assert_eq!(request(&case.base, "POST", path, movie).await.0, 202);
    assert_eq!(
        scalar(&case.c, "SELECT count(*) FROM release_push_receipts").await,
        4096
    );
}

#[path = "../rss_commands/interruptions.rs"]
mod interruptions;
#[path = "../support/worker_interrupt.rs"]
mod worker_interrupt;

/// Two aired episodes of season 1, and feed items for them ranked by their seeders.
async fn pack_case(items: &[(&str, char, u32)]) -> CapacityCase {
    let case = CapacityCase::new().await;
    case.c.execute_batch("INSERT INTO episodes(id,series_id,season,number,title,runtime,air_date_utc)VALUES(2,1,1,2,'Next',45,'2020-01-08 00:00:00')").await.unwrap();
    let ((title, tag, _), rest) = items.split_first().unwrap();
    *case.remote.feed_override.lock().unwrap() =
        Some(((*title).to_owned(), tag.to_string().repeat(40)));
    *case.remote.extra_feed.lock().unwrap() = rest
        .iter()
        .map(|(title, tag, seeders)| {
            let hash = tag.to_string().repeat(40);
            format!(r#"<item><title>{title}</title><guid>PRIVATE_RSS_GUID-{hash}</guid><pubDate>Mon, 01 Jan 2024 12:00:00 +0000</pubDate><link>{}/torrent?passkey=PRIVATE_RSS_LOCATOR</link><torznab:attr name="magneturl" value="magnet:?xt=urn:btih:{hash}"/><torznab:attr name="category" value="5030"/><torznab:attr name="size" value="1073741824"/><torznab:attr name="seeders" value="{seeders}"/></item>"#, case.remote.endpoint.lock().unwrap())
        })
        .collect();
    case
}
async fn outcomes(case: &CapacityCase) -> std::collections::BTreeMap<String, Value> {
    let (status, page) = request(
        &case.base,
        "GET",
        "/api/v1/rss/candidates?limit=100",
        Value::Null,
    )
    .await;
    assert_eq!(status, 200, "{page}");
    page["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| (item["title"].as_str().unwrap().to_owned(), item.clone()))
        .collect()
}
const PACK: &str = "Harbor.S01.1080p.WEB-DL";
const FIRST: &str = "Harbor.S01E01.1080p.WEB-DL";
const SECOND: &str = "Harbor.S01E02.1080p.WEB-DL";

/// #441: one release per episode, whether the pack or the single episodes rank higher.
#[tokio::test]
async fn a_pack_and_single_episodes_in_one_feed_download_each_episode_once() {
    // The feed's first item has no seeders, so it always ranks last.
    let filler = ("Unrelated.S09E09.1080p.WEB-DL", 'e', 0);
    for (pack, winners) in [(99, vec![PACK]), (5, vec![FIRST, SECOND])] {
        // The pack beats the second episode but loses to the first: it must not block either.
        let case = pack_case(&[filler, (PACK, 'a', pack), (FIRST, 'b', 9), (SECOND, 'c', 1)]).await;
        let feed = case.run("tv").await;
        assert_eq!(feed["status"], "succeeded", "{feed}");
        for _ in 0..12 {
            if scalar(
                &case.c,
                "SELECT count(*) FROM rss_candidates WHERE status IN ('pending','prepared')",
            )
            .await
                == 0
            {
                break;
            }
            case.driver.step().await.unwrap();
        }
        let results = outcomes(&case).await;
        for title in [PACK, FIRST, SECOND] {
            let receipt = &results[title];
            if winners.contains(&title) {
                assert_eq!(receipt["status"], "observed", "{receipt}");
            } else {
                assert_eq!(receipt["status"], "rejected", "{receipt}");
                assert_eq!(receipt["error_code"], "target_conflict", "{receipt}");
            }
        }
        assert_eq!(results[PACK]["target"]["episode_ids"], json!([1, 2]));
        assert_eq!(case.remote.adds.lock().unwrap().len(), winners.len());
        assert_eq!(scalar(&case.c, "SELECT count(DISTINCT e.episode_id) FROM rss_candidate_episodes e JOIN rss_candidates c ON c.id=e.candidate_id WHERE c.status='observed'").await, 2);
    }
}

/// #441: a double episode is accepted, and an unwanted member is the reason that is given.
#[tokio::test]
async fn a_double_episode_is_grabbed_and_an_unmonitored_member_refuses_it() {
    const DOUBLE: &str = "Harbor.S01E01E02.1080p.WEB-DL";
    for monitored in [true, false] {
        let case = pack_case(&[(DOUBLE, 'd', 0), (PACK, 'a', 0)]).await;
        if !monitored {
            case.c
                .execute("UPDATE episodes SET monitored=0 WHERE id=2", ())
                .await
                .unwrap();
        } else {
            case.remote.extra_feed.lock().unwrap().clear();
        }
        case.run("tv").await;
        for _ in 0..4 {
            case.driver.step().await.unwrap();
        }
        let results = outcomes(&case).await;
        if monitored {
            assert_eq!(results[DOUBLE]["status"], "observed", "{results:?}");
            assert_eq!(results[DOUBLE]["target"]["episode_ids"], json!([1, 2]));
        } else {
            for title in [DOUBLE, PACK] {
                assert_eq!(results[title]["status"], "rejected", "{results:?}");
                assert_eq!(results[title]["reasons"], json!(["not_monitored"]));
            }
            assert!(case.remote.adds.lock().unwrap().is_empty());
        }
    }
}

/// #441: a pushed pack owns every episode, and a later push for one of them is refused.
#[tokio::test]
async fn a_pushed_pack_owns_every_episode_it_covers() {
    let case = pack_case(&[(PACK, 'a', 0)]).await;
    let path = "/api/v1/release-push";
    let push = |title: &str, tag: &str, episodes: Value| {
        json!({"request_id":uuid::Uuid::new_v4(),"source":case.target("tv"),
        "target":{"media_type":"tv","series_id":1,"episode_ids":episodes},
        "release":{"title":title,"guid":format!("PRIVATE_RSS_GUID-{tag}"),"download_url":format!("magnet:?xt=urn:btih:{}",tag.repeat(40)),
        "category":5030,"size_bytes":1073741824,"published_at":"2024-01-01T12:00:00Z","seeders":10}})
    };
    for (episodes, expected) in [
        (json!([]), 400),
        (json!([1, 1]), 400),
        (json!([1]), 409),
        (json!([1, 999]), 409),
    ] {
        let (status, body) = request(&case.base, "POST", path, push(PACK, "a", episodes)).await;
        assert_eq!(status, expected, "{body}");
    }
    let body = push(PACK, "a", json!([2, 1]));
    let (status, pack) = request(&case.base, "POST", path, body.clone()).await;
    assert_eq!(status, 202, "{pack}");
    assert_eq!(pack["target"]["episode_ids"], json!([1, 2]), "{pack}");
    for _ in 0..4 {
        if scalar(
            &case.c,
            "SELECT count(*) FROM rss_candidates WHERE status='observed'",
        )
        .await
            == 1
        {
            break;
        }
        case.driver.step().await.unwrap();
    }
    let (status, replay) = request(&case.base, "POST", path, body).await;
    assert_eq!(status, 200, "{replay}");
    assert_eq!(replay["status"], "observed", "{replay}");
    let (status, refused) = request(&case.base, "POST", path, push(SECOND, "c", json!([2]))).await;
    assert_eq!(status, 409, "{refused}");
    assert_eq!(refused["error"]["code"], "target_conflict", "{refused}");
}

/// 4.3: Multi-episode packs emit version 2 `SubmissionIdentity` with ordered unique `episode_ids`
/// and `series_id`, while single-episode TV and movie grabs stay version 1; v2 multi-episode
/// reconciliation after a submission timeout succeeds cleanly.
#[tokio::test]
async fn multi_episode_pack_emits_v2_submission_identity_while_single_and_movie_stay_v1() {
    // 1. Multi-episode pack emits v2 with series_id=1, episode_ids=[1, 2], target=Episode(1).
    let pack = pack_case(&[(PACK, 'a', 10)]).await;
    let feed = pack.run("tv").await;
    assert_eq!(feed["status"], "succeeded", "{feed}");
    for _ in 0..6 {
        if scalar(
            &pack.c,
            "SELECT count(*) FROM rss_candidates WHERE status='observed'",
        )
        .await
            == 1
        {
            break;
        }
        pack.driver.step().await.unwrap();
    }
    let raw_v2: String = pack
        .c
        .query(
            "SELECT submission_identity_json FROM rss_candidates WHERE status='observed' LIMIT 1",
            (),
        )
        .await
        .unwrap()
        .next()
        .await
        .unwrap()
        .unwrap()
        .get(0)
        .unwrap();
    let v2: Value = serde_json::from_str(&raw_v2).unwrap();
    assert_eq!(v2["version"], 2, "{v2}");
    assert_eq!(v2["series_id"], 1, "{v2}");
    assert_eq!(v2["episode_ids"], json!([1, 2]), "{v2}");
    assert_eq!(
        v2["target"],
        json!({"media_type": "episode", "id": 1}),
        "{v2}"
    );
    let decoded_v2: hrrdarr::providers::qbittorrent::SubmissionIdentity =
        serde_json::from_str(&raw_v2).unwrap();
    assert_eq!(decoded_v2.version(), 2);
    assert_eq!(decoded_v2.series_id(), Some(1));
    assert_eq!(decoded_v2.episode_ids(), Some(&[1, 2][..]));
    assert_eq!(
        decoded_v2.validate_target_shape().unwrap(),
        hrrdarr::api::MediaDomain::Tv
    );
    assert!(decoded_v2.matches_target(Some(1), &[1, 2].into_iter().collect(), None));

    // 2. Single-episode TV and Movie grabs retain version 1 without series_id/episode_ids.
    let single = pack_case(&[(FIRST, 'b', 10)]).await;
    let tv_feed = single.run("tv").await;
    assert_eq!(tv_feed["status"], "succeeded", "{tv_feed}");
    for _ in 0..6 {
        if scalar(
            &single.c,
            "SELECT count(*) FROM rss_candidates WHERE media_type='tv' AND status='observed'",
        )
        .await
            == 1
        {
            break;
        }
        single.driver.step().await.unwrap();
    }
    let tv_v1: Value = serde_json::from_str(
        &single
            .c
            .query(
                "SELECT submission_identity_json FROM rss_candidates WHERE media_type='tv' AND status='observed' LIMIT 1",
                (),
            )
            .await
            .unwrap()
            .next()
            .await
            .unwrap()
            .unwrap()
            .get::<String>(0)
            .unwrap(),
    )
    .unwrap();
    assert_eq!(tv_v1["version"], 1, "{tv_v1}");
    assert!(tv_v1.get("series_id").is_none(), "{tv_v1}");
    assert!(tv_v1.get("episode_ids").is_none(), "{tv_v1}");
    assert_eq!(tv_v1["target"], json!({"media_type": "episode", "id": 1}));

    // Movie grab stays version 1.
    *single.remote.feed_override.lock().unwrap() = None;
    single.remote.extra_feed.lock().unwrap().clear();
    let mv_feed = single.run("movies").await;
    assert_eq!(mv_feed["status"], "succeeded", "{mv_feed}");
    for _ in 0..6 {
        if scalar(
            &single.c,
            "SELECT count(*) FROM rss_candidates WHERE media_type='movies' AND status='observed'",
        )
        .await
            == 1
        {
            break;
        }
        single.driver.step().await.unwrap();
    }
    let mv_v1: Value = serde_json::from_str(
        &single
            .c
            .query(
                "SELECT submission_identity_json FROM rss_candidates WHERE media_type='movies' AND status='observed' LIMIT 1",
                (),
            )
            .await
            .unwrap()
            .next()
            .await
            .unwrap()
            .unwrap()
            .get::<String>(0)
            .unwrap(),
    )
    .unwrap();
    assert_eq!(mv_v1["version"], 1, "{mv_v1}");
    assert!(mv_v1.get("series_id").is_none(), "{mv_v1}");
    assert!(mv_v1.get("episode_ids").is_none(), "{mv_v1}");
    assert_eq!(mv_v1["target"], json!({"media_type": "movie", "id": 1}));
}

/// 4.3: Unit/contract coverage for v2 multi-episode `SubmissionIdentity`:
/// valid v2 encode/decode/matching, rejection of invalid v2 payloads (unsorted, duplicate,
/// <2 IDs, non-positive IDs, cross-series, anchor mismatch, movie v2), and backward-compatible
/// decode/validation of published v1 receipts.
#[test]
fn submission_identity_v2_validation_rejects_invalid_and_keeps_v1_compatible() {
    use hrrdarr::{api::MediaDomain, db::MediaTarget, providers::qbittorrent::SubmissionIdentity};

    let fp = "a".repeat(64);
    let hash = "1".repeat(40);

    // Valid v1 episode & movie receipts decode & match backward-compatibly.
    let v1_ep_json = json!({
        "version": 1,
        "target": {"media_type": "episode", "id": 10},
        "hashes": [hash],
        "settings_fingerprint": fp,
        "payload_sha256": fp
    })
    .to_string();
    let v1_ep: SubmissionIdentity = serde_json::from_str(&v1_ep_json).unwrap();
    assert_eq!(v1_ep.version(), 1);
    assert_eq!(v1_ep.validate_target_shape().unwrap(), MediaDomain::Tv);
    let set = |ids: &[i64]| {
        ids.iter()
            .copied()
            .collect::<std::collections::BTreeSet<_>>()
    };
    assert!(v1_ep.matches_target(Some(5), &set(&[10]), None));
    // Published pre-0284 v1 multi-episode receipts remain backward-compatible!
    assert!(v1_ep.matches_target(Some(5), &set(&[10, 11]), None));
    assert!(!v1_ep.matches_target(Some(5), &set(&[11, 12]), None));

    let v1_mv_json = json!({
        "version": 1,
        "target": {"media_type": "movie", "id": 7},
        "hashes": [hash],
        "settings_fingerprint": fp,
        "payload_sha256": fp
    })
    .to_string();
    let v1_mv: SubmissionIdentity = serde_json::from_str(&v1_mv_json).unwrap();
    assert_eq!(v1_mv.version(), 1);
    assert_eq!(v1_mv.validate_target_shape().unwrap(), MediaDomain::Movies);
    assert!(v1_mv.matches_target(None, &set(&[]), Some(7)));
    assert!(!v1_mv.matches_target(None, &set(&[]), Some(8)));

    // Valid v2 constructed from v1 base via with_multi_episode preserves hashes/fingerprints & sorts/validates.
    let v2 = v1_ep.with_multi_episode(5, &[10, 11, 12]).unwrap();
    assert_eq!(v2.version(), 2);
    assert_eq!(v2.target(), &MediaTarget::Episode(10));
    assert_eq!(v2.series_id(), Some(5));
    assert_eq!(v2.episode_ids(), Some(&[10, 11, 12][..]));
    assert_eq!(v2.hashes(), v1_ep.hashes());
    assert_eq!(v2.payload_sha256(), v1_ep.payload_sha256());
    let v2_val: Value = serde_json::to_value(&v2).unwrap();
    let v1_val: Value = serde_json::to_value(&v1_ep).unwrap();
    assert_eq!(
        v2_val["settings_fingerprint"],
        v1_val["settings_fingerprint"]
    );
    let roundtrip: SubmissionIdentity =
        serde_json::from_str(&serde_json::to_string(&v2).unwrap()).unwrap();
    assert_eq!(roundtrip, v2);
    assert_eq!(roundtrip.validate_target_shape().unwrap(), MediaDomain::Tv);
    assert!(roundtrip.matches_target(Some(5), &set(&[10, 11, 12]), None));
    // Cross-series or episode-set mismatch rejected.
    assert!(!roundtrip.matches_target(Some(6), &set(&[10, 11, 12]), None));
    assert!(!roundtrip.matches_target(Some(5), &set(&[10, 11]), None));

    // Constructor rejects invalid inputs: <2 IDs, non-positive series/episodes, unsorted, duplicate, movie target.
    for bad in [
        v1_ep.with_multi_episode(5, &[]),
        v1_ep.with_multi_episode(5, &[10]),
        v1_ep.with_multi_episode(0, &[10, 11]),
        v1_ep.with_multi_episode(-1, &[10, 11]),
        v1_ep.with_multi_episode(5, &[0, 10]),
        v1_ep.with_multi_episode(5, &[-5, 10]),
        v1_ep.with_multi_episode(5, &[11, 10]),
        v1_ep.with_multi_episode(5, &[10, 10]),
        v1_mv.with_multi_episode(5, &[10, 11]),
    ] {
        assert!(bad.is_err(), "expected with_multi_episode error");
    }

    // Deserialized invalid v2 / malformed v1 JSON payloads rejected by validate_target_shape().
    for bad_json in [
        // v2 unsorted
        json!({"version":2,"target":{"media_type":"episode","id":11},"series_id":5,"episode_ids":[11,10],"hashes":[hash],"settings_fingerprint":fp,"payload_sha256":fp}),
        // v2 duplicates
        json!({"version":2,"target":{"media_type":"episode","id":10},"series_id":5,"episode_ids":[10,10],"hashes":[hash],"settings_fingerprint":fp,"payload_sha256":fp}),
        // v2 <2 episodes
        json!({"version":2,"target":{"media_type":"episode","id":10},"series_id":5,"episode_ids":[10],"hashes":[hash],"settings_fingerprint":fp,"payload_sha256":fp}),
        // v2 non-positive episode id
        json!({"version":2,"target":{"media_type":"episode","id":0},"series_id":5,"episode_ids":[0,10],"hashes":[hash],"settings_fingerprint":fp,"payload_sha256":fp}),
        // v2 non-positive series id
        json!({"version":2,"target":{"media_type":"episode","id":10},"series_id":0,"episode_ids":[10,11],"hashes":[hash],"settings_fingerprint":fp,"payload_sha256":fp}),
        // v2 missing series_id / episode_ids
        json!({"version":2,"target":{"media_type":"episode","id":10},"hashes":[hash],"settings_fingerprint":fp,"payload_sha256":fp}),
        // v2 anchor mismatch
        json!({"version":2,"target":{"media_type":"episode","id":11},"series_id":5,"episode_ids":[10,11],"hashes":[hash],"settings_fingerprint":fp,"payload_sha256":fp}),
        // v2 movie target forbidden
        json!({"version":2,"target":{"media_type":"movie","id":10},"series_id":5,"episode_ids":[10,11],"hashes":[hash],"settings_fingerprint":fp,"payload_sha256":fp}),
        // v1 with unexpected series_id
        json!({"version":1,"target":{"media_type":"episode","id":10},"series_id":5,"hashes":[hash],"settings_fingerprint":fp,"payload_sha256":fp}),
        // unsupported version 3
        json!({"version":3,"target":{"media_type":"episode","id":10},"series_id":5,"episode_ids":[10,11],"hashes":[hash],"settings_fingerprint":fp,"payload_sha256":fp}),
    ] {
        let parsed: SubmissionIdentity = serde_json::from_value(bad_json.clone()).unwrap();
        assert!(
            parsed.validate_target_shape().is_err(),
            "validate_target_shape accepted invalid payload: {bad_json}"
        );
    }
}

#[path = "rss_usenet_pack_tests.rs"]
mod usenet_pack_tests;
