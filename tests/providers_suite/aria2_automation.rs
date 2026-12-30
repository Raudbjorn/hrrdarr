//! HTTP + worker end-to-end flow through an owned Torznab + Aria2 JSON-RPC mock on 127.0.0.1:0:
//! release -> grab -> addTorrent/addUri into a label subfolder -> tellStopped refresh -> completed handoff ->
//! import, for one multi-file TV episode (`.torrent` upload) and one single-file movie (magnet)
//! that share native ID 1. No live services or real media are used.
#[path = "../support/directory_clients.rs"]
mod directory_clients;
use super::stall_watchdog;
use axum::{
    body::Bytes,
    extract::{OriginalUri, State},
    http::{HeaderMap, Method, StatusCode},
    response::{IntoResponse, Response},
};
use directory_clients::{Server, serve, serve_api};
use hrrdarr::{commands, db::Database, providers};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

/// Hang detector scale for waits on the real workers (issue #38). The suite runs scenarios side by
/// side, each slowed several-fold by the others, so a window sized for an idle host expires without
/// anything being wrong. A passing wait returns as soon as its state holds.
fn hang(seconds: u64) -> Duration {
    Duration::from_secs(seconds * 4)
}

const TRACK_REQUESTS: bool = true;
const SECRET: &str = "PRIVATE_ARIA2_SECRET";
const FILE_BYTES: usize = 1_048_576;
const MOVIE_HASH: &str = "2222222222222222222222222222222222222222";

struct Scratch(PathBuf);
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
fn title(tv: bool) -> &'static str {
    if tv {
        "Harbor.S01E01.1080p.WEB-DL"
    } else {
        "Harbor.2020.1080p.WEB-DL"
    }
}
fn b64(bytes: &[u8]) -> String {
    const A: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for c in bytes.chunks(3) {
        let n = (c[0] as u32) << 16
            | (*c.get(1).unwrap_or(&0) as u32) << 8
            | *c.get(2).unwrap_or(&0) as u32;
        out.push(A[(n >> 18) as usize & 63] as char);
        out.push(A[(n >> 12) as usize & 63] as char);
        out.push(if c.len() > 1 {
            A[(n >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if c.len() > 2 {
            A[n as usize & 63] as char
        } else {
            '='
        });
    }
    out
}
/// A valid single-directory v1 `.torrent` for the TV release and its info hash.
fn tv_torrent() -> (Vec<u8>, String) {
    let name = title(true);
    let info = format!(
        "d5:filesld6:lengthi{FILE_BYTES}e4:pathl{}:{name}.mkveee4:name{}:{name}12:piece lengthi262144e6:pieces20:{}e",
        name.len() + 4,
        name.len(),
        "b".repeat(20)
    );
    let hash: String =
        ring::digest::digest(&ring::digest::SHA1_FOR_LEGACY_USE_ONLY, info.as_bytes())
            .as_ref()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
    (
        format!("d8:announce17:http://t.invalid/4:info{info}e").into_bytes(),
        hash,
    )
}
#[derive(Default)]
struct Remote {
    origin: Mutex<String>,
    /// Local directories the `/remote` aria2 download directory maps to, per domain.
    local_roots: Mutex<Vec<(String, PathBuf)>>,
    downloads: Mutex<Vec<Item>>,
    /// (method, params) of every add call.
    adds: Mutex<Vec<(String, Vec<Value>)>>,
    removed: Mutex<Vec<String>>,
    lose_add_response: AtomicBool,
    secret: Mutex<String>,
}
struct Item {
    gid: String,
    hash: String,
    name: String,
    dir: String,
    status: String,
    complete: bool,
    files: Vec<(String, i64)>,
}
fn caps() -> &'static str {
    r#"<caps><limits max="100" default="100"/><searching><search available="yes" supportedParams="q"/><tv-search available="yes" supportedParams="q,tvdbid,season,ep"/><movie-search available="yes" supportedParams="q,tmdbid"/></searching><categories><category id="5000"><subcat id="5030"/></category><category id="2000"><subcat id="2030"/></category></categories></caps>"#
}
fn status(t: &Item, keys: &[Value]) -> Value {
    let mut out = serde_json::Map::new();
    for key in keys {
        let key = key.as_str().unwrap();
        let value = match key {
            "gid" => json!(t.gid),
            "status" => json!(t.status),
            "totalLength" => json!(FILE_BYTES.to_string()),
            "completedLength" => json!(if t.complete { FILE_BYTES } else { FILE_BYTES / 2 }.to_string()),
            "uploadLength" => json!("0"),
            "downloadSpeed" => json!("0"),
            "uploadSpeed" => json!("0"),
            "infoHash" => json!(t.hash),
            "dir" => json!(t.dir),
            "bittorrent" => json!({"info":{"name":t.name}}),
            "followedBy" => json!([]),
            "errorCode" => json!("0"),
            "seeder" => json!("false"),
            "files" => json!(t
                .files
                .iter()
                .map(|(p, l)| json!({"index":"1","path":format!("{}/{p}", t.dir),"length":l.to_string(),
                    "completedLength":l.to_string(),"selected":"true"}))
                .collect::<Vec<_>>()),
            other => panic!("unknown key {other}"),
        };
        out.insert(key.into(), value);
    }
    Value::Object(out)
}
fn aria2(s: &Remote, body: &[u8]) -> Response {
    let request: Value = serde_json::from_slice(body).unwrap();
    let id = request["id"].clone();
    let method = request["method"].as_str().unwrap().to_owned();
    let mut params = request["params"].as_array().unwrap().clone();
    let ok = |v: Value| axum::Json(json!({"id":id,"jsonrpc":"2.0","result":v})).into_response();
    let fail = |m: &str| {
        (
            StatusCode::BAD_REQUEST,
            axum::Json(json!({"id":id,"jsonrpc":"2.0","error":{"code":1,"message":m}})),
        )
            .into_response()
    };
    if params.first().and_then(Value::as_str)
        != Some(&format!("token:{}", s.secret.lock().unwrap()))
    {
        return fail("Unauthorized");
    }
    params.remove(0);
    let mut downloads = s.downloads.lock().unwrap();
    match method.as_str() {
        "aria2.getVersion" => ok(json!({"version":"1.36.0","enabledFeatures":["BitTorrent"]})),
        "aria2.getGlobalOption" => ok(json!({"dir":"/remote"})),
        "aria2.tellActive" | "aria2.tellWaiting" | "aria2.tellStopped" => {
            // A listing finds the transfers finished.
            for t in downloads.iter_mut() {
                t.complete = true;
                t.status = "complete".into();
            }
            if method == "aria2.tellStopped" {
                let keys = params[2].as_array().unwrap();
                ok(json!(
                    downloads
                        .iter()
                        .map(|t| status(t, keys))
                        .collect::<Vec<_>>()
                ))
            } else {
                ok(json!([]))
            }
        }
        "aria2.tellStatus" => {
            let gid = params[0].as_str().unwrap();
            match downloads.iter().find(|t| t.gid == gid) {
                Some(t) => ok(status(t, params[1].as_array().unwrap())),
                None => fail("GID not found"),
            }
        }
        "aria2.addUri" | "aria2.addTorrent" => {
            s.adds
                .lock()
                .unwrap()
                .push((method.clone(), params.clone()));
            let (bytes, tv_hash) = tv_torrent();
            let (hash, tv, options) = if method == "aria2.addTorrent" {
                assert_eq!(
                    params[0].as_str().unwrap(),
                    b64(&bytes),
                    "the fetched .torrent is uploaded verbatim"
                );
                (tv_hash, true, params[2].clone())
            } else {
                assert!(
                    params[0][0]
                        .as_str()
                        .unwrap()
                        .starts_with(&format!("magnet:?xt=urn:btih:{MOVIE_HASH}"))
                );
                (MOVIE_HASH.to_owned(), false, params[1].clone())
            };
            // The client "downloads" beneath the label subfolder of its download directory, which
            // the remote path mapping for that domain exposes locally.
            let dir = options["dir"].as_str().unwrap().to_owned();
            let label = dir.rsplit('/').next().unwrap().to_owned();
            let name = title(tv);
            let root = s
                .local_roots
                .lock()
                .unwrap()
                .iter()
                .find(|(d, _)| d == if tv { "tv" } else { "movies" })
                .unwrap()
                .1
                .join(&label);
            let local = if tv { root.join(name) } else { root.clone() };
            std::fs::create_dir_all(&local).unwrap();
            std::fs::write(
                local.join(format!("{name}.mkv")),
                vec![if tv { 1 } else { 2 }; FILE_BYTES],
            )
            .unwrap();
            let gid = format!("{:016x}", downloads.len() + 1);
            downloads.push(Item {
                gid: gid.clone(),
                hash,
                name: if tv {
                    name.into()
                } else {
                    format!("{name}.mkv")
                },
                dir,
                status: "active".into(),
                complete: false,
                files: vec![(
                    if tv {
                        format!("{name}/{name}.mkv")
                    } else {
                        format!("{name}.mkv")
                    },
                    FILE_BYTES as i64,
                )],
            });
            if s.lose_add_response.load(Ordering::SeqCst) {
                return StatusCode::BAD_GATEWAY.into_response();
            }
            ok(json!(gid))
        }
        "aria2.removeDownloadResult" => {
            let gid = params[0].as_str().unwrap();
            let Some(index) = downloads.iter().position(|t| t.gid == gid && t.complete) else {
                return fail("GID not found");
            };
            s.removed.lock().unwrap().push(downloads.remove(index).hash);
            ok(json!("OK"))
        }
        other => panic!("unexpected method {other}"),
    }
}
async fn remote(
    State(s): State<Arc<Remote>>,
    method: Method,
    _headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
    body: Bytes,
) -> Response {
    let q: HashMap<String, String> =
        url::form_urlencoded::parse(uri.query().unwrap_or("").as_bytes())
            .into_owned()
            .collect();
    match uri.path() {
        "/shows/en/101" => axum::Json(json!({"tvdbId":101,"title":"Harbor","seasons":[{"seasonNumber":1}],"episodes":[{"tvdbId":501,"seasonNumber":1,"episodeNumber":1,"title":"Pilot","runtime":45,"airDate":"2020-01-01","airDateUtc":"2020-01-01T00:00:00Z","absoluteEpisodeNumber":1}]})).into_response(),
        "/movie/201" => axum::Json(json!({"tmdbId":201,"title":"Harbor","year":2020,"runtime":100,"digitalRelease":"2020-01-01T00:00:00Z"})).into_response(),
        "/jsonrpc" => {
            assert_eq!(method, Method::POST);
            aria2(&s, &body)
        }
        "/torrent/tv.torrent" => {
            assert_eq!(q.get("passkey").map(String::as_str), Some("PRIVATE_RSS_LOCATOR"));
            tv_torrent().0.into_response()
        }
        "/" | "/api" => {
            if q.get("t").is_some_and(|t| t == "caps") {
                return caps().into_response();
            }
            let tv = q.get("cat").is_some_and(|v| v.contains("5030"));
            let origin = s.origin.lock().unwrap().clone();
            let (link, magnet, category) = if tv {
                (format!("{origin}/torrent/tv.torrent?passkey=PRIVATE_RSS_LOCATOR"), String::new(), 5030)
            } else {
                (
                    format!("{origin}/torrent/movie.torrent?passkey=PRIVATE_RSS_LOCATOR"),
                    format!(r#"<torznab:attr name="magneturl" value="magnet:?xt=urn:btih:{MOVIE_HASH}&amp;tr=http%3A%2F%2Ft.invalid%2Fannounce"/>"#),
                    2030,
                )
            };
            let link = link.replace('&', "&amp;");
            format!(r#"<rss xmlns:torznab="http://torznab.com/schemas/2015/feed"><channel><item><title>{}</title><guid>PRIVATE_RSS_GUID-{category}</guid><pubDate>Mon, 01 Jan 2024 12:00:00 +0000</pubDate><link>{link}</link>{magnet}<torznab:attr name="category" value="{category}"/><torznab:attr name="size" value="1073741824"/><torznab:attr name="seeders" value="10"/></item></channel></rss>"#, title(tv)).into_response()
        }
        _ => (StatusCode::NOT_FOUND, "unexpected owned mock request").into_response(),
    }
}
// These tests share process-wide admission gates (for example the two-slot release-term CPU gate,
// which answers `release_term_busy` instead of queueing). Run in parallel, one test's RSS command
// is refused and settles `storage_error` with a 30 s retry_wait, which outlasts a 30 s poll budget
// (observed as 3 of 4 passing with the binding test's rejection never appearing, issue #60).
// Serialising keeps every command on its first attempt; each test still owns its runtime and DB.
static SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
const REQUEST_TIMEOUT: Duration = Duration::from_secs(6);
thread_local! {
    // One client per test thread (each test owns its runtime thread). Building a rustls client costs
    // ~50 ms of CPU, which on a shared single-thread runtime competed with the very workers a poll
    // was waiting for; the request deadline keeps the same host-load allowance as other waits.
    static CLIENT: reqwest::Client = reqwest::Client::builder()
        .no_proxy()
        .build()
        .unwrap();
}
async fn request(base: &str, method: &str, path: &str, body: Value) -> (u16, Value) {
    request_with_timeout(base, method, path, body, hang(REQUEST_TIMEOUT.as_secs())).await
}
async fn request_with_timeout(
    base: &str,
    method: &str,
    path: &str,
    body: Value,
    timeout: Duration,
) -> (u16, Value) {
    let started = std::time::Instant::now();
    let client = CLIENT.with(reqwest::Client::clone);
    let built = started.elapsed();
    let response = client
        .request(method.parse().unwrap(), format!("{base}{path}"))
        .timeout(timeout)
        .header("content-type", "application/json")
        .body(body.to_string())
        .send()
        .await
        .unwrap_or_else(|e| {
            // Separates client construction, transport and executor/handler stalls (issue #60).
            panic!(
                "{method} {path}: request failed after {} ms (client_build_ms={}, timeout={}, connect={}); {}",
                started.elapsed().as_millis(),
                built.as_millis(),
                e.is_timeout(),
                e.is_connect(),
                stall_watchdog::report(Some(started))
            )
        });
    let status = response.status().as_u16();
    let headers = started.elapsed();
    let text = response.text().await.unwrap_or_else(|e| {
        panic!(
            "{method} {path}: body failed after {} ms (headers_ms={}, timeout={}); {}",
            started.elapsed().as_millis(),
            headers.as_millis(),
            e.is_timeout(),
            stall_watchdog::report(Some(started))
        )
    });
    stall_watchdog::note_client_call(
        &format!("{method} {path} client_build_ms={}", built.as_millis()),
        started.elapsed(),
    );
    for private in ["PRIVATE_RSS_GUID", "PRIVATE_RSS_LOCATOR", SECRET] {
        assert!(
            !text.contains(private),
            "{private} cannot enter API responses: {method} {path}: {text}"
        );
    }
    (
        status,
        if status == 204 {
            Value::Null
        } else {
            serde_json::from_str(&text)
                .unwrap_or_else(|_| panic!("{method} {path}: {status} {text}"))
        },
    )
}
struct App {
    _scratch: Scratch,
    db: Arc<Database>,
    base: String,
    state: Arc<Remote>,
    client: providers::RefreshClient,
    metadata: Arc<hrrdarr::metadata::MetadataClient>,
    indexer: Value,
    aria2: Value,
    sab: Value,
    roots: Vec<PathBuf>,
    _servers: (Server, Server),
    _watchdog: stall_watchdog::Watchdog,
}
fn aria2_settings(origin: &str) -> Value {
    json!({"implementation":"aria2","endpoint":format!("{origin}/jsonrpc"),
        "tv":{"category":"tv-hrrdarr","recent_priority":"first","older_priority":"last"},
        "movies":{"category":"movies-hrrdarr","recent_priority":"last","older_priority":"first"}})
}
async fn app(label: &str) -> App {
    app_with(label, true).await
}
/// `usenet` adds the SABnzbd provider that exists only to prove releases never cross protocols.
/// Its mock answers 404, so every refresh of it fails and retries; tests that never address it
/// omit it so that unrelated retry churn and commits cannot share their timing (issue #60).
async fn app_with(label: &str, usenet: bool) -> App {
    let scratch = Scratch(
        std::env::temp_dir().join(format!("hrrdarr-aria2-{label}-{}", uuid::Uuid::new_v4())),
    );
    std::fs::create_dir(&scratch.0).unwrap();
    let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
    let state = Arc::new(Remote::default());
    *state.secret.lock().unwrap() = SECRET.into();
    let (origin, upstream) = serve(
        axum::Router::new()
            .fallback(remote)
            .with_state(state.clone()),
    )
    .await;
    *state.origin.lock().unwrap() = origin.clone();
    let metadata = Arc::new(
        hrrdarr::metadata::MetadataClient::with_origins(
            &format!("{origin}/"),
            &format!("{origin}/"),
        )
        .unwrap(),
    );
    let watchdog = stall_watchdog::Watchdog::start();
    let (base, api, client) = serve_api(&db, &metadata).await;
    let c = db.connect().await.unwrap();
    // Profiles are configuration fixtures; targets, receipts, imports and history use real producers.
    c.execute_batch("UPDATE quality_definitions SET min_size=0; INSERT INTO quality_profiles VALUES(1,'tv','HD'),(2,'movies','HD'); INSERT INTO quality_profile_items(profile_id,media_type,quality_id,position,allowed)VALUES(1,'tv',3,0,1),(2,'movies',3,0,1),(1,'tv',7,1,1),(2,'movies',7,1,1); INSERT INTO quality_profile_policies(profile_id,media_type,upgrade_allowed,cutoff_quality_id,min_format_score,cutoff_format_score,min_upgrade_format_score,language_id)VALUES(1,'tv',1,7,0,0,1,NULL),(2,'movies',1,7,0,0,1,-1); INSERT INTO release_delay_policies VALUES('tv',0,0,0),('movies',0,0,0);").await.unwrap();
    let mut created = Vec::new();
    for (settings, credentials) in [
        (
            json!({"implementation":"torznab","endpoint":origin,"tv":{"categories":[5030],"anime_categories":[]},"movies":{"categories":[2030]}}),
            Value::Null,
        ),
        (
            aria2_settings(&origin),
            json!({"kind":"api_key","api_key":SECRET}),
        ),
    ]
    .into_iter()
    .chain(usenet.then(|| {
        (
            json!({"implementation":"sabnzbd","endpoint":format!("{origin}/sabnzbd"),"tv":{"category":"tv"},"movies":{"category":"movies"}}),
            Value::Null,
        )
    })) {
        let mut body = json!({"name":format!("owned {}",uuid::Uuid::new_v4()),"enabled":true,"priority":1,"settings":settings});
        if !credentials.is_null() {
            body["credentials"] = credentials;
        }
        let (code, value) = request(&base, "POST", "/api/v1/providers", body).await;
        assert_eq!(code, 201, "{value}");
        created.push(value);
    }
    let mut roots = Vec::new();
    for (media, profile) in [("tv", 1), ("movies", 2)] {
        let root = scratch.0.join(media);
        let source = scratch.0.join(format!("source-{media}"));
        std::fs::create_dir(&root).unwrap();
        std::fs::create_dir(&source).unwrap();
        state
            .local_roots
            .lock()
            .unwrap()
            .push((media.into(), source.clone()));
        let (route, input) = if media == "tv" {
            (
                "/api/v1/tv/series/lookup",
                json!({"tvdb_id":101,"path":root,"settings":{"quality_profile_id":profile,"series_type":"standard","use_scene_numbering":false,"monitored":true}}),
            )
        } else {
            (
                "/api/v1/movies/lookup",
                json!({"tmdb_id":201,"path":root,"settings":{"quality_profile_id":profile,"minimum_availability":"released","monitored":true}}),
            )
        };
        let (code, v) = request(&base, "POST", route, input).await;
        assert_eq!(code, 201, "{v}");
        assert_eq!(v["id"], 1, "colliding native IDs must retain typed targets");
        let (code, v) = request(
            &base,
            "POST",
            &format!("/api/v1/{media}/remote-path-mappings"),
            json!({"host":"127.0.0.1","remote_path":"/remote","local_path":source}),
        )
        .await;
        assert_eq!(code, 201, "{v}");
        roots.push(root);
    }
    let sab = if usenet {
        created.remove(2)
    } else {
        Value::Null
    };
    let aria2 = created.remove(1);
    App {
        _scratch: scratch,
        db,
        base,
        state,
        client,
        metadata,
        indexer: created.remove(0),
        aria2,
        sab,
        roots,
        _servers: (upstream, api),
        _watchdog: watchdog,
    }
}
fn target(indexer: &Value, client: &Value, media: &str) -> Value {
    json!({"media_type":media,"indexer_id":indexer["id"],"indexer_revision":indexer["revision"],"client_id":client["id"],"client_revision":client["revision"]})
}
async fn enqueue(base: &str, target: Value) -> (u16, Value) {
    request(
        base,
        "POST",
        "/api/v1/rss/commands",
        json!({"target":target,"priority":"high"}),
    )
    .await
}
/// Candidate/command state for timeout panics: statuses and error codes only, no ids or payloads.
async fn command_states(db: &Database) -> String {
    let mut out = Vec::new();
    // `next_attempt_at` is unix seconds; report the remaining wait so a backoff outlasting the
    // test budget is visible as such.
    for table in ["rss_commands", "search_commands"] {
        let Ok(c) = db.connect().await else { break };
        let Ok(mut rows) = c
            .query(
                &format!(
                    "SELECT status,coalesce(error_code,'none'),attempts,max(0,next_attempt_at-unixepoch()) FROM {table}"
                ),
                (),
            )
            .await
        else {
            continue;
        };
        while let Ok(Some(row)) = rows.next().await {
            out.push(format!(
                "{table}[{} error={} attempts={} next_in_s={}]",
                row.get::<String>(0).unwrap_or_default(),
                row.get::<String>(1).unwrap_or_default(),
                row.get::<i64>(2).unwrap_or(-1),
                row.get::<i64>(3).unwrap_or(-1)
            ));
        }
    }
    out.join(",")
}
/// Polls the candidate list until one has a wanted status. On budget exhaustion it names the last
/// candidate states, command states, executor lag and slow handlers instead of `Elapsed(())`.
async fn wait_candidate(
    app: &App,
    what: &str,
    budget: Duration,
    request_timeout: Duration,
    wanted: &[&str],
) -> Value {
    let started = tokio::time::Instant::now();
    let deadline = started + budget;
    let mut items = Vec::new();
    let mut timed_out_poll = None;
    // Keep the last completed response if the overall deadline cuts off a final poll.
    while tokio::time::Instant::now() < deadline {
        let poll = std::time::Instant::now();
        let request = request_with_timeout(
            &app.base,
            "GET",
            "/api/v1/rss/candidates",
            Value::Null,
            request_timeout,
        );
        let Ok((code, response)) = tokio::time::timeout_at(deadline, request).await else {
            timed_out_poll = Some(poll);
            break;
        };
        // An API failure is not an empty page that a later successful poll can erase.
        assert_eq!(code, 200, "{what}: {}", stall_watchdog::report(Some(poll)));
        items = response["items"]
            .as_array()
            .expect("candidate list requires an items array")
            .clone();
        if started.elapsed() >= budget {
            break;
        }
        if let Some(item) = items
            .iter()
            .find(|i| wanted.contains(&i["status"].as_str().unwrap_or("")))
        {
            return item.clone();
        }
        tokio::time::sleep(Duration::from_millis(40).min(budget.saturating_sub(started.elapsed())))
            .await;
    }
    let seen: Vec<_> = items
        .iter()
        .map(|i| format!("{}/{}", i["status"], i["error_code"]))
        .collect();
    let elapsed = started.elapsed();
    let diagnostics = stall_watchdog::report(timed_out_poll);
    let commands = tokio::time::timeout(REQUEST_TIMEOUT, command_states(&app.db))
        .await
        .unwrap_or_else(|_| "state read timed out".into());
    panic!(
        "{what}: no candidate in {wanted:?} after {} ms; candidates=[{}]; commands={commands}; adds={}; {diagnostics}",
        elapsed.as_millis(),
        seen.join(","),
        app.state.adds.lock().unwrap().len(),
    );
}
async fn wait_command(base: &str, id: &Value, status: &str) -> Value {
    tokio::time::timeout(hang(30), async {
        loop {
            let (code, v) = request(
                base,
                "GET",
                &format!("/api/v1/rss/commands/{}", id.as_str().unwrap()),
                Value::Null,
            )
            .await;
            assert_eq!(code, 200, "{v}");
            if v["status"] == status {
                return v;
            }
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
    })
    .await
    .expect("rss command deadline")
}
async fn count(db: &Database, sql: &str) -> i64 {
    let c = db.connect().await.unwrap();
    c.query(sql, ())
        .await
        .unwrap()
        .next()
        .await
        .unwrap()
        .unwrap()
        .get::<i64>(0)
        .unwrap()
}

#[tokio::test]
async fn torznab_to_aria2_grab_refresh_and_import_for_both_domains() {
    let _serial = SERIAL.lock().await;
    let app = app("flow").await;
    app.state.downloads.lock().unwrap().push(Item {
        gid: "000000000000ff01".into(),
        hash: "f".repeat(40),
        name: "Unrelated.mkv".into(),
        dir: "/remote/other".into(),
        status: "complete".into(),
        complete: true,
        files: vec![("Unrelated.mkv".into(), FILE_BYTES as i64)],
    });
    let base = &app.base.clone();
    let id = app.aria2["id"].as_str().unwrap().to_owned();
    // The saved Test checks the version and reads the download directory for both domains.
    let (code, tested) = request(
        base,
        "POST",
        &format!("/api/v1/providers/{id}/test"),
        Value::Null,
    )
    .await;
    assert_eq!(code, 200, "{tested}");
    assert_eq!(tested["result"]["client_version"], "1.36.0");
    assert_eq!(tested["result"]["domains"], json!(["tv", "movies"]));
    // The stored password is write-only.
    let (_, saved) = request(base, "GET", &format!("/api/v1/providers/{id}"), Value::Null).await;
    assert_eq!(saved["has_credentials"], true);
    // Server readback includes the defaulted add-paused flag and the (empty) eligibility tags.
    let mut expected = aria2_settings(app.state.origin.lock().unwrap().as_str());
    for media in ["tv", "movies"] {
        expected[media]["add_paused"] = json!(false);
        expected[media]["tags"] = json!([]);
    }
    assert_eq!(saved["settings"], expected);

    // A Torznab release can never be sent to the usenet client.
    for media in ["tv", "movies"] {
        let (code, v) = enqueue(base, target(&app.indexer, &app.sab, media)).await;
        assert_eq!(
            (code, v["error"]["code"].as_str()),
            (409, Some("protocol_mismatch")),
            "{v}"
        );
    }
    let mut pending = Vec::new();
    for media in ["tv", "movies"] {
        let (code, v) = enqueue(base, target(&app.indexer, &app.aria2, media)).await;
        assert_eq!(code, 202, "{v}");
        pending.push(v);
    }
    let runtime =
        commands::start_with_metadata(app.db.clone(), app.client.clone(), app.metadata.clone())
            .await
            .unwrap();
    for command in &pending {
        wait_command(base, &command["id"], "succeeded").await;
    }
    tokio::time::timeout(hang(90), async {
        loop {
            let (_, v) = request(base, "GET", "/api/v1/download-processing", Value::Null).await;
            if v["items"].as_array().is_some_and(|rows| {
                rows.len() == 2 && rows.iter().all(|r| r["status"] == "imported")
            }) {
                break;
            }
            if let Some(rows) = v["items"].as_array() {
                assert!(!rows.iter().any(|r| r["status"] == "blocked"), "{v}");
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("scheduled Aria2 observation must hand both completed torrents to import");

    let adds = app.state.adds.lock().unwrap().clone();
    assert_eq!(adds.len(), 2, "one add per domain");
    let mut methods: Vec<&str> = adds.iter().map(|(m, _)| m.as_str()).collect();
    methods.sort();
    assert_eq!(
        methods,
        vec!["aria2.addTorrent", "aria2.addUri"],
        "the TV torrent is uploaded, the movie is a magnet"
    );
    // Reasoning: 0257 seeds TV season_folder_format='Season {season}' (#648), so default TV
    // imports land under Season 1 while movies stay directly under the movie root.
    for (i, path) in [
        app.roots[0]
            .join("Season 1")
            .join("Harbor.S01E01.1080p.WEB-DL.mkv"),
        app.roots[1].join("Harbor.2020.1080p.WEB-DL.mkv"),
    ]
    .iter()
    .enumerate()
    {
        assert_eq!(
            std::fs::read(path).unwrap(),
            vec![if i == 0 { 1 } else { 2 }; FILE_BYTES],
            "each domain imports only its own torrent"
        );
    }
    let (code, episode) = request(base, "GET", "/api/v1/episodes/1", Value::Null).await;
    assert_eq!(code, 200, "{episode}");
    assert_eq!(episode["has_file"], true);
    let (code, movies) =
        request(base, "GET", "/api/v1/movies/files?movie_ids=1", Value::Null).await;
    assert_eq!(code, 200, "{movies}");
    assert_eq!(movies["total"], 1);
    // Queue projection per domain shows only its own torrent, completed, by info hash.
    let tv_hash = tv_torrent().1;
    for (media, hash, category) in [
        ("tv", tv_hash.as_str(), "tv-hrrdarr"),
        ("movies", MOVIE_HASH, "movies-hrrdarr"),
    ] {
        let (code, page) = request(
            base,
            "GET",
            &format!("/api/v1/queue?provider_id={id}&media_type={media}"),
            Value::Null,
        )
        .await;
        assert_eq!(code, 200, "{page}");
        let items = page["items"].as_array().unwrap();
        assert_eq!(items.len(), 1, "{page}");
        let download = &items[0]["download"];
        assert_eq!(items[0]["association"]["id"], 1);
        assert_eq!(items[0]["processing"], "imported");
        assert_eq!(items[0]["client_actions"], json!(["remove_keep"]));
        assert_eq!(
            (
                download["hash"].as_str(),
                download["category"].as_str(),
                download["status"].as_str(),
                download["completed"].as_bool()
            ),
            (Some(hash), Some(category), Some("completed"), Some(true)),
            "{page}"
        );
        assert_eq!(
            items[0]["association"]["media_type"],
            if media == "tv" { "episode" } else { "movie" },
            "{page}"
        );
    }
    assert_eq!(
        count(&app.db, "SELECT count(*) FROM import_history").await,
        2
    );
    runtime.shutdown().await;

    // Confirmed receipt ownership permits only keep-data removal, and only for this domain.
    let restarted =
        commands::start_with_metadata(app.db.clone(), app.client.clone(), app.metadata.clone())
            .await
            .unwrap();
    app.remove_imported(&app.aria2, false).await;
    restarted.shutdown().await;
    {
        let downloads = app.state.downloads.lock().unwrap();
        assert_eq!(downloads.len(), 1);
        assert_eq!(downloads[0].name, "Unrelated.mkv");
    }
    assert_eq!(
        app.state.adds.lock().unwrap().len(),
        2,
        "restart must not resubmit downloads"
    );
    // A later RSS pass over the same releases does not add them again either.
    let runtime =
        commands::start_with_metadata(app.db.clone(), app.client.clone(), app.metadata.clone())
            .await
            .unwrap();
    for media in ["tv", "movies"] {
        let (code, v) = enqueue(base, target(&app.indexer, &app.aria2, media)).await;
        assert_eq!(code, 202, "{v}");
        wait_command(base, &v["id"], "succeeded").await;
    }
    runtime.shutdown().await;
    assert_eq!(
        app.state.adds.lock().unwrap().len(),
        2,
        "repeated RSS must not resubmit downloads"
    );
    assert_eq!(
        count(&app.db, "SELECT count(*) FROM import_history").await,
        2
    );
}

#[tokio::test]
async fn lost_torrent_add_response_is_reconciled_without_a_second_submission() {
    let _serial = SERIAL.lock().await;
    let app = app_with("lost", false).await;
    let base = &app.base;
    // Only reconciliation should rediscover the torrent. Scheduled listings share the same mock.
    let schedules = "/api/v1/download-refresh/schedules";
    let (code, current) = request(base, "GET", schedules, Value::Null).await;
    assert_eq!(code, 200);
    for schedule in current.as_array().unwrap() {
        let (code, _) = request(
            base,
            "DELETE",
            schedules,
            json!({"target": schedule["target"], "revision": schedule["revision"]}),
        )
        .await;
        assert_eq!(code, 204);
    }
    app.state.lose_add_response.store(true, Ordering::SeqCst);
    let (code, command) = enqueue(base, target(&app.indexer, &app.aria2, "movies")).await;
    assert_eq!(code, 202, "{command}");
    let runtime =
        commands::start_with_metadata(app.db.clone(), app.client.clone(), app.metadata.clone())
            .await
            .unwrap();
    // The original #60 budget covers both polls AND the restart. Each request keeps its 6s bound.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(90);
    let pending = wait_candidate(
        &app,
        "the lost add must have a durable reconciliation intent",
        deadline.saturating_duration_since(tokio::time::Instant::now()),
        REQUEST_TIMEOUT,
        &["reconciling"],
    )
    .await;
    runtime.drain().await;
    assert_eq!(app.state.adds.lock().unwrap().len(), 1);
    let app = app.reopen().await;
    let base = &app.base;
    let runtime =
        commands::start_with_metadata(app.db.clone(), app.client.clone(), app.metadata.clone())
            .await
            .unwrap();
    let receipt = wait_candidate(
        &app,
        "a lost add must be found again",
        deadline.saturating_duration_since(tokio::time::Instant::now()),
        REQUEST_TIMEOUT,
        &["observed"],
    )
    .await;
    assert_eq!(receipt["id"], pending["id"]);
    assert_eq!(
        count(&app.db, "SELECT count(*) FROM import_history").await,
        0
    );
    // Reasoning: was presence_unconfirmed. The add was journaled as sent after an absence check,
    // so its hash is adopted. No refresh runs here, so nothing is imported yet.
    assert!(receipt["error_code"].is_null(), "{receipt}");
    assert_eq!(receipt["target"]["media_type"], "movies");
    assert_eq!(app.state.adds.lock().unwrap().len(), 1);
    // The mock marks a transfer complete only when Aria2 lists it after the lost reply.
    assert!(
        app.state
            .downloads
            .lock()
            .unwrap()
            .first()
            .is_some_and(|d| d.complete && d.hash == MOVIE_HASH)
    );
    app.state.lose_add_response.store(false, Ordering::SeqCst);
    let (code, again) = enqueue(base, target(&app.indexer, &app.aria2, "movies")).await;
    assert_eq!(code, 202, "{again}");
    wait_command(base, &again["id"], "succeeded").await;
    assert_eq!(
        app.state.adds.lock().unwrap().len(),
        1,
        "retry after a lost response must not double-submit"
    );
    runtime.shutdown().await;
    assert_eq!(
        count(
            &app.db,
            "SELECT count(*) FROM commands WHERE name='refresh_downloads'"
        )
        .await,
        0,
        "refreshes must not help reconciliation"
    );
}

#[tokio::test]
async fn provider_api_validates_and_tests_aria2_configuration() {
    let _serial = SERIAL.lock().await;
    let app = app("config").await;
    let base = &app.base;
    let origin = app.state.origin.lock().unwrap().clone();
    let create = |settings: Value, credentials: Value| {
        let mut body = json!({"name":format!("dg {}",uuid::Uuid::new_v4()),"enabled":true,"priority":1,"settings":settings});
        if !credentials.is_null() {
            body["credentials"] = credentials;
        }
        async move { request(base, "POST", "/api/v1/providers", body).await }
    };
    let labels = |tv: &str, movies: &str| json!({"implementation":"aria2","endpoint":format!("{origin}/jsonrpc"),"tv":{"category":tv},"movies":{"category":movies}});
    let login = json!({"kind":"api_key","api_key":SECRET});
    for (tv, movies) in [
        // A shared label would let one domain import the other's downloads.
        ("media", "media"),
        // The label family shares the strictest rule: lowercase letters, digits and `_ . -`.
        ("TV", "movies"),
        ("tv/sub", "movies"),
        ("tv label", "movies"),
        ("", "movies"),
        // Directory categories must not resolve to the parent or common download root.
        (".", "movies"),
        ("..", "movies"),
        ("tv", "."),
        ("tv", ".."),
    ] {
        let (code, v) = create(labels(tv, movies), login.clone()).await;
        assert_eq!(code, 400, "{tv}/{movies}: {v}");
    }
    // Aria2 authenticates with an RPC secret only, never a user name and password.
    let (code, v) = create(
        aria2_settings(&origin),
        json!({"kind":"username_password","username":"u","password":"p"}),
    )
    .await;
    assert_eq!(code, 400, "{v}");
    // The schema advertises an Aria2 template without contacting any client.
    let (code, schema) = request(
        base,
        "GET",
        "/api/v1/providers/schema?media_type=movies&kind=download_client",
        Value::Null,
    )
    .await;
    assert_eq!(code, 200, "{schema}");
    let template = schema["templates"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["implementation"] == "aria2")
        .cloned()
        .expect("aria2 template");
    assert_eq!(template["defaults"]["kind"], "label_torrent_client");
    assert_eq!(
        (
            template["enabled"].as_bool(),
            template["defaults"]["add_paused"].as_bool()
        ),
        (Some(false), Some(false))
    );

    let test = |id: Value| async move {
        request(
            base,
            "POST",
            &format!("/api/v1/providers/{}/test", id.as_str().unwrap()),
            Value::Null,
        )
        .await
    };
    let (code, wrong) = create(
        aria2_settings(&origin),
        json!({"kind":"api_key","api_key":"not-the-secret"}),
    )
    .await;
    assert_eq!(code, 201, "{wrong}");
    let (code, v) = test(wrong["id"].clone()).await;
    assert_eq!(
        (code, v["error"]["code"].as_str()),
        (502, Some("authentication")),
        "{v}"
    );
    assert!(!v.to_string().contains("not-the-secret"));
    let (_, saved) = request(
        base,
        "GET",
        &format!("/api/v1/providers/{}", wrong["id"].as_str().unwrap()),
        Value::Null,
    )
    .await;
    assert_eq!(
        (
            saved["test_status"].as_str(),
            saved["last_test"]["error_code"].as_str()
        ),
        (Some("failure"), Some("authentication")),
        "{saved}"
    );
    // Editing only the credentials (replace) keeps labels and fixes the test.
    let update = json!({"revision":saved["revision"],"name":saved["name"],"enabled":true,"priority":1,"settings":saved["settings"],"credentials":login});
    let (code, updated) = request(
        base,
        "PUT",
        &format!("/api/v1/providers/{}", wrong["id"].as_str().unwrap()),
        update.clone(),
    )
    .await;
    assert_eq!(code, 200, "{updated}");
    assert_eq!(updated["settings"], saved["settings"]);
    let (code, v) = test(wrong["id"].clone()).await;
    assert_eq!(code, 200, "{v}");
    // Unsaved drafts use the same Aria2 probe without persisting anything.
    let before = count(&app.db, "SELECT count(*) FROM providers").await;
    let (code, v) = request(base, "POST", "/api/v1/providers/test-draft", json!({"source":null,"config":{"name":"draft","enabled":false,"priority":1,"settings":aria2_settings(&origin),"credentials":login}})).await;
    assert_eq!(code, 200, "{v}");
    assert_eq!(v["result"]["domains"], json!(["tv", "movies"]));
    assert_eq!(
        count(&app.db, "SELECT count(*) FROM providers").await,
        before
    );
}

#[tokio::test]
async fn stored_cross_protocol_binding_is_rejected_at_dispatch_without_submission() {
    let _serial = SERIAL.lock().await;
    let app = app("binding").await;
    let base = &app.base;
    // A Torznab preference for the usenet client is stored, not erased.
    let path = format!("/api/v1/providers/{}", app.indexer["id"].as_str().unwrap());
    let mut bound = json!({"revision":app.indexer["revision"],"name":app.indexer["name"],"enabled":true,"priority":1,"settings":app.indexer["settings"]});
    bound["settings"]["movies"]["download_client_id"] = app.sab["id"].clone();
    let (code, indexer) = request(base, "PUT", &path, bound).await;
    assert_eq!(code, 200, "{indexer}");
    let (code, command) = request(base, "POST", "/api/v1/rss/commands", json!({"target":{"media_type":"movies","indexer_id":indexer["id"],"indexer_revision":indexer["revision"],"client_selection":{"kind":"default"}},"priority":"high"})).await;
    assert_eq!(code, 202, "{command}");
    let runtime =
        commands::start_with_metadata(app.db.clone(), app.client.clone(), app.metadata.clone())
            .await
            .unwrap();
    let receipt = wait_candidate(
        &app,
        "the cross-protocol preference must be a visible rejection",
        hang(30),
        hang(REQUEST_TIMEOUT.as_secs()),
        &["rejected", "needs_attention"],
    )
    .await;
    assert_eq!(receipt["status"], "rejected", "{receipt}");
    assert_eq!(receipt["error_code"], "unsupported_target", "{receipt}");
    runtime.shutdown().await;
    assert!(
        app.state.adds.lock().unwrap().is_empty(),
        "nothing is sent to the torrent client"
    );
    // The unbound TV domain's default selection chooses Aria2 (the only torrent client).
    let (code, command) = request(base, "POST", "/api/v1/rss/commands", json!({"target":{"media_type":"tv","indexer_id":indexer["id"],"indexer_revision":indexer["revision"],"client_selection":{"kind":"default"}},"priority":"high"})).await;
    assert_eq!(code, 202, "{command}");
    let runtime =
        commands::start_with_metadata(app.db.clone(), app.client.clone(), app.metadata.clone())
            .await
            .unwrap();
    wait_command(base, &command["id"], "succeeded").await;
    tokio::time::timeout(hang(30), async {
        while app.state.adds.lock().unwrap().is_empty() {
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
    })
    .await
    .expect("default selection dispatches the torrent release to Aria2");
    runtime.shutdown().await;
    let adds = app.state.adds.lock().unwrap().clone();
    assert_eq!(adds.len(), 1);
    assert_eq!(adds[0].0, "aria2.addTorrent");
}
