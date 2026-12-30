//! HTTP + worker end-to-end flow through an owned Torznab + Flood REST mock on 127.0.0.1:0:
//! release -> grab -> add-files/add-urls with the domain tag -> torrent list refresh -> completed handoff ->
//! import, for one multi-file TV episode (`.torrent` upload) and one single-file movie (magnet)
//! that share native ID 1. No live services or real media are used.
use axum::{
    body::Bytes,
    extract::{OriginalUri, State},
    http::{HeaderMap, Method, StatusCode},
    response::{IntoResponse, Response},
};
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

const USER: &str = "owned-user";
const PASSWORD: &str = "PRIVATE_FLOOD_PASSWORD";
const FILE_BYTES: usize = 1_048_576;
const MOVIE_HASH: &str = "2222222222222222222222222222222222222222";

struct Scratch(PathBuf);
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
struct Server(tokio::task::JoinHandle<()>);
impl Drop for Server {
    fn drop(&mut self) {
        self.0.abort();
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
    /// Local directories the `/remote` Flood download directory maps to, per domain.
    local_roots: Mutex<Vec<(String, PathBuf)>>,
    torrents: Mutex<Vec<Item>>,
    /// (path, body) of every add call.
    adds: Mutex<Vec<(String, Value)>>,
    tag_updates: Mutex<Vec<Value>>,
    lose_add_response: AtomicBool,
    password: Mutex<String>,
}
struct Item {
    hash: String,
    name: String,
    directory: String,
    tags: Vec<String>,
    complete: bool,
    files: Vec<(String, i64)>,
}
fn caps() -> &'static str {
    r#"<caps><limits max="100" default="100"/><searching><search available="yes" supportedParams="q"/><tv-search available="yes" supportedParams="q,tvdbid,season,ep"/><movie-search available="yes" supportedParams="q,tmdbid"/></searching><categories><category id="5000"><subcat id="5030"/></category><category id="2000"><subcat id="2030"/></category></categories></caps>"#
}
fn view(t: &Item) -> Value {
    json!({"hash":t.hash.to_uppercase(),"name":t.name,"directory":t.directory,"tags":t.tags,
        "status": if t.complete {json!(["complete","seeding","active"])} else {json!(["downloading","active"])},
        "sizeBytes":FILE_BYTES,"bytesDone":if t.complete {FILE_BYTES} else {FILE_BYTES/2},
        "percentComplete":if t.complete {100} else {50},"downRate":0,"upRate":0,"eta":-1,"ratio":0.0})
}
fn flood(s: &Remote, method: &Method, path: &str, headers: &HeaderMap, body: &[u8]) -> Response {
    let ok = |v: Value| axum::Json(v).into_response();
    let json_body: Value = if body.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(body).unwrap()
    };
    if path == "/api/auth/authenticate" {
        if json_body["username"] == USER
            && json_body["password"] == s.password.lock().unwrap().as_str()
        {
            return (
                [("set-cookie", "jwt=ownedjwt; Path=/; HttpOnly")],
                ok(json!({"success":true})),
            )
                .into_response();
        }
        return StatusCode::UNAUTHORIZED.into_response();
    }
    if headers.get("cookie").and_then(|v| v.to_str().ok()) != Some("jwt=ownedjwt") {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let mut torrents = s.torrents.lock().unwrap();
    match (method.as_str(), path) {
        ("GET", "/api/client/connection-test") => ok(json!({"isConnected":true})),
        ("GET", "/api/client/settings") => ok(json!({"directoryDefault":"/remote"})),
        ("GET", "/api/torrents") => {
            // A listing finds the transfers finished and seeding.
            for t in torrents.iter_mut() {
                t.complete = true;
            }
            let map: serde_json::Map<String, Value> = torrents
                .iter()
                .map(|t| (t.hash.to_uppercase(), view(t)))
                .collect();
            ok(json!({"id":1,"torrents":map}))
        }
        ("GET", p) if p.ends_with("/contents") => {
            let hash = p
                .trim_start_matches("/api/torrents/")
                .trim_end_matches("/contents");
            match torrents.iter().find(|t| t.hash.eq_ignore_ascii_case(hash)) {
                Some(t) => ok(json!(t.files.iter().enumerate().map(|(i, (n, size))| json!({"index":i,"path":n,"filename":n,"percentComplete":100,"priority":1,"sizeBytes":size})).collect::<Vec<_>>())),
                None => StatusCode::NOT_FOUND.into_response(),
            }
        }
        ("PATCH", "/api/torrents/tags") => {
            s.tag_updates.lock().unwrap().push(json_body.clone());
            let hash = json_body["hashes"][0].as_str().unwrap();
            let t = torrents
                .iter_mut()
                .find(|t| t.hash.eq_ignore_ascii_case(hash))
                .unwrap();
            t.tags = serde_json::from_value(json_body["tags"].clone()).unwrap();
            ok(json!({}))
        }
        ("POST", "/api/torrents/add-urls") | ("POST", "/api/torrents/add-files") => {
            s.adds
                .lock()
                .unwrap()
                .push((path.to_owned(), json_body.clone()));
            let (bytes, tv_hash) = tv_torrent();
            let (hash, tv) = if path.ends_with("add-files") {
                assert_eq!(
                    json_body["files"][0].as_str().unwrap(),
                    b64(&bytes),
                    "the fetched .torrent is uploaded verbatim"
                );
                (tv_hash, true)
            } else {
                assert!(
                    json_body["urls"][0]
                        .as_str()
                        .unwrap()
                        .starts_with(&format!("magnet:?xt=urn:btih:{MOVIE_HASH}"))
                );
                (MOVIE_HASH.to_owned(), false)
            };
            let mut tags: Vec<String> = json_body["tags"]
                .as_array()
                .unwrap()
                .iter()
                .map(|t| t.as_str().unwrap().to_owned())
                .collect();
            assert_eq!(tags.len(), 1, "exactly the domain tag is applied");
            // A tag added by a user after submission must survive the import.
            tags.insert(0, "keep".into());
            // The client "downloads" beneath its download directory, which the remote path
            // mapping for that domain exposes locally. The TV torrent is multi-file (a folder).
            let name = title(tv);
            let root = s
                .local_roots
                .lock()
                .unwrap()
                .iter()
                .find(|(d, _)| d == if tv { "tv" } else { "movies" })
                .unwrap()
                .1
                .clone();
            let local = if tv { root.join(name) } else { root.clone() };
            std::fs::create_dir_all(&local).unwrap();
            std::fs::write(
                local.join(format!("{name}.mkv")),
                vec![if tv { 1 } else { 2 }; FILE_BYTES],
            )
            .unwrap();
            torrents.push(Item {
                hash,
                name: if tv {
                    name.into()
                } else {
                    format!("{name}.mkv")
                },
                // Flood reports a multi-file torrent's own folder and a single file's parent.
                directory: if tv {
                    format!("/remote/{name}")
                } else {
                    "/remote".into()
                },
                tags,
                complete: false,
                // Reasoning: Flood resolves a content path by joining it onto the torrent's
                // `directory`, so for the multi-file torrent (directory is its own folder) the
                // path is relative to that folder and does not repeat the folder name.
                files: vec![(format!("{name}.mkv"), FILE_BYTES as i64)],
            });
            if s.lose_add_response.load(Ordering::SeqCst) {
                return StatusCode::BAD_GATEWAY.into_response();
            }
            ok(json!({}))
        }
        _ => panic!("unexpected Flood request {method} {path}"),
    }
}
async fn remote(
    State(s): State<Arc<Remote>>,
    method: Method,
    headers: HeaderMap,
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
        p if p.starts_with("/api/") => flood(&s, &method, p, &headers, &body),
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
async fn serve(app: axum::Router) -> (String, Server) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    assert_ne!(listener.local_addr().unwrap().port(), 8080);
    let base = format!("http://{}", listener.local_addr().unwrap());
    (
        base,
        Server(tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap()
        })),
    )
}
async fn request(base: &str, method: &str, path: &str, body: Value) -> (u16, Value) {
    let response = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(6))
        .build()
        .unwrap()
        .request(method.parse().unwrap(), format!("{base}{path}"))
        .header("content-type", "application/json")
        .body(body.to_string())
        .send()
        .await
        .unwrap();
    let status = response.status().as_u16();
    let text = response.text().await.unwrap();
    for private in ["PRIVATE_RSS_GUID", "PRIVATE_RSS_LOCATOR", PASSWORD] {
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
    flood: Value,
    sab: Value,
    roots: Vec<PathBuf>,
    _servers: (Server, Server),
}
fn flood_settings(origin: &str) -> Value {
    json!({"implementation":"flood","endpoint":origin.to_string(),
        "tv":{"category":"tv-hrrdarr","imported_category":"tv-imported","recent_priority":"last","older_priority":"last"},
        "movies":{"category":"movies-hrrdarr","imported_category":"movies-imported","recent_priority":"last","older_priority":"last"}})
}
async fn app(label: &str) -> App {
    let scratch = Scratch(
        std::env::temp_dir().join(format!("hrrdarr-flood-{label}-{}", uuid::Uuid::new_v4())),
    );
    std::fs::create_dir(&scratch.0).unwrap();
    let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
    let state = Arc::new(Remote::default());
    *state.password.lock().unwrap() = PASSWORD.into();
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
    let key = Arc::new(providers::CredentialKey::from_hex(&"34".repeat(32)).unwrap());
    let (router, client) = providers::router_with_refresh(db.clone(), Some(key));
    let router = router
        .merge(commands::router(db.clone()))
        .merge(hrrdarr::search::router(db.clone(), client.clone()))
        .merge(hrrdarr::library::router(db.clone()))
        .merge(hrrdarr::episodes::router(db.clone()))
        .merge(hrrdarr::media_files::router(db.clone()))
        .merge(hrrdarr::library::metadata_router(
            db.clone(),
            metadata.clone(),
        ))
        .merge(hrrdarr::remote_paths::router(db.clone()))
        .merge(hrrdarr::history::router(db.clone()));
    let (base, api) = serve(router).await;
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
            flood_settings(&origin),
            json!({"kind":"username_password","username":USER,"password":PASSWORD}),
        ),
        // A usenet client exists only to prove releases never cross protocols.
        (
            json!({"implementation":"sabnzbd","endpoint":format!("{origin}/sabnzbd"),"tv":{"category":"tv"},"movies":{"category":"movies"}}),
            Value::Null,
        ),
    ] {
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
    let sab = created.remove(2);
    let flood = created.remove(1);
    App {
        _scratch: scratch,
        db,
        base,
        state,
        client,
        metadata,
        indexer: created.remove(0),
        flood,
        sab,
        roots,
        _servers: (upstream, api),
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
async fn wait_command(base: &str, id: &Value, collection: &str) -> Value {
    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            let (code, v) = request(
                base,
                "GET",
                &format!("/api/v1/{collection}/{}", id.as_str().unwrap()),
                Value::Null,
            )
            .await;
            assert_eq!(code, 200, "{v}");
            if v["status"] == "succeeded" {
                return v;
            }
            assert_ne!(v["status"], "failed", "{v}");
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
    })
    .await
    .expect("command deadline")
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
async fn torznab_to_flood_grab_refresh_and_import_for_both_domains() {
    let app = app("flow").await;
    app.state.torrents.lock().unwrap().push(Item {
        hash: "f".repeat(40),
        name: "Private.mkv".into(),
        directory: "/outside".into(),
        tags: vec!["personal".into()],
        complete: true,
        files: vec![("Private.mkv".into(), FILE_BYTES as i64)],
    });
    let base = &app.base;
    let id = app.flood["id"].as_str().unwrap().to_owned();
    // The saved Test checks the connection and reads the default directory for both domains.
    let (code, tested) = request(
        base,
        "POST",
        &format!("/api/v1/providers/{id}/test"),
        Value::Null,
    )
    .await;
    assert_eq!(code, 200, "{tested}");
    assert_eq!(tested["result"]["client_version"], "Flood REST API");
    assert_eq!(tested["result"]["domains"], json!(["tv", "movies"]));
    // The stored password is write-only.
    let (_, saved) = request(base, "GET", &format!("/api/v1/providers/{id}"), Value::Null).await;
    assert_eq!(saved["has_credentials"], true);
    // Server readback includes the defaulted add-paused flag and the (empty) eligibility tags.
    let mut expected = flood_settings(app.state.origin.lock().unwrap().as_str());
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
        let (code, v) = enqueue(base, target(&app.indexer, &app.flood, media)).await;
        assert_eq!(code, 202, "{v}");
        pending.push(v);
    }
    let runtime =
        commands::start_with_metadata(app.db.clone(), app.client.clone(), app.metadata.clone())
            .await
            .unwrap();
    for command in &pending {
        wait_command(base, &command["id"], "rss/commands").await;
    }
    tokio::time::timeout(Duration::from_secs(90), async {
        loop {
            let (_, v) = request(base, "GET", "/api/v1/download-processing", Value::Null).await;
            if v["items"].as_array().is_some_and(|rows| {
                rows.len() == 2 && rows.iter().all(|r| r["status"] == "imported")
            }) && count(
                &app.db,
                "SELECT count(*) FROM client_controls c JOIN rss_candidate_imports i ON i.candidate_id=c.candidate_id JOIN import_history h ON h.operation_id=i.operation_id WHERE c.automatic=1 AND c.action='mark_imported' AND c.status='confirmed'",
            ).await == 2 {
                break;
            }
            if let Some(rows) = v["items"].as_array() {
                assert!(!rows.iter().any(|r| r["status"] == "blocked"), "{v}");
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("scheduled Flood observation must hand both completed torrents to import");

    let adds = app.state.adds.lock().unwrap().clone();
    assert_eq!(adds.len(), 2, "one add per domain");
    let mut methods: Vec<&str> = adds.iter().map(|(m, _)| m.as_str()).collect();
    methods.sort();
    assert_eq!(
        methods,
        vec!["/api/torrents/add-files", "/api/torrents/add-urls"],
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
    // Refresh after the automatic handoff, rather than reading the pre-import queue cache.
    let tv_hash = tv_torrent().1;
    for (media, hash, category) in [
        ("tv", tv_hash.as_str(), "tv-imported"),
        ("movies", MOVIE_HASH, "movies-imported"),
    ] {
        let patch = json!({"hashes":[hash.to_uppercase()],"tags":["keep",format!("{media}-hrrdarr"),category]});
        assert!(app.state.tag_updates.lock().unwrap().contains(&patch));
        let (code, command) = request(
            base,
            "POST",
            "/api/v1/commands",
            json!({"name":"refresh_downloads","target":{"provider_id":id,"media_type":media},"provider_revision":saved["revision"],"priority":"normal"}),
        )
        .await;
        assert_eq!(code, 202, "{command}");
        wait_command(base, &command["id"], "commands").await;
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

    // Restarting the worker observes again without resubmitting either torrent.
    let restarted =
        commands::start_with_metadata(app.db.clone(), app.client.clone(), app.metadata.clone())
            .await
            .unwrap();
    tokio::time::sleep(Duration::from_millis(1500)).await;
    restarted.shutdown().await;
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
        let (code, v) = enqueue(base, target(&app.indexer, &app.flood, media)).await;
        assert_eq!(code, 202, "{v}");
        wait_command(base, &v["id"], "rss/commands").await;
    }
    runtime.shutdown().await;
    assert_eq!(
        app.state.adds.lock().unwrap().len(),
        2,
        "repeated RSS must not resubmit downloads"
    );
    assert_eq!(app.state.tag_updates.lock().unwrap().len(), 2);
    assert_eq!(app.state.torrents.lock().unwrap()[0].tags, ["personal"]);
    assert_eq!(
        count(&app.db, "SELECT count(*) FROM import_history").await,
        2
    );
}

#[tokio::test]
async fn lost_torrent_add_response_is_reconciled_without_a_second_submission() {
    let app = app("lost").await;
    let base = &app.base;
    app.state.lose_add_response.store(true, Ordering::SeqCst);
    let (code, command) = enqueue(base, target(&app.indexer, &app.flood, "movies")).await;
    assert_eq!(code, 202, "{command}");
    let runtime =
        commands::start_with_metadata(app.db.clone(), app.client.clone(), app.metadata.clone())
            .await
            .unwrap();
    tokio::time::timeout(Duration::from_secs(30), async {
        while count(
            &app.db,
            "SELECT count(*) FROM rss_candidates WHERE status='reconciling'",
        )
        .await
            == 0
        {
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
    })
    .await
    .expect("lost response must leave a durable reconciliation intent");
    runtime.shutdown().await;
    let runtime =
        commands::start_with_metadata(app.db.clone(), app.client.clone(), app.metadata.clone())
            .await
            .unwrap();
    // Reconciliation runs after the bounded uncertainty delay, never immediately.
    let receipt = tokio::time::timeout(Duration::from_secs(90), async {
        loop {
            let (code, v) = request(base, "GET", "/api/v1/rss/candidates", Value::Null).await;
            assert_eq!(code, 200, "{v}");
            if let Some(item) = v["items"]
                .as_array()
                .unwrap()
                .iter()
                .find(|v| v["status"] == "observed")
            {
                return item.clone();
            }
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
    })
    .await
    .unwrap_or_else(|_| {
        panic!(
            "a lost add must be found again; adds={}",
            app.state.adds.lock().unwrap().len()
        )
    });
    // Reasoning: was presence_unconfirmed and never imported. The add was journaled as sent
    // after an absence check, so the torrent found by its hash is adopted and imported once.
    assert!(receipt["error_code"].is_null(), "{receipt}");
    tokio::time::timeout(Duration::from_secs(90), async {
        while count(
            &app.db,
            "SELECT count(*) FROM import_history WHERE media_type='movie'",
        )
        .await
            == 0
        {
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
    })
    .await
    .expect("the recovered download must be imported");
    assert_eq!(receipt["target"]["media_type"], "movies");
    assert_eq!(app.state.adds.lock().unwrap().len(), 1);
    app.state.lose_add_response.store(false, Ordering::SeqCst);
    let (code, again) = enqueue(base, target(&app.indexer, &app.flood, "movies")).await;
    assert_eq!(code, 202, "{again}");
    wait_command(base, &again["id"], "rss/commands").await;
    assert_eq!(
        app.state.adds.lock().unwrap().len(),
        1,
        "retry after a lost response must not double-submit"
    );
    runtime.shutdown().await;
    assert_eq!(
        count(&app.db, "SELECT count(*) FROM import_history").await,
        1,
        "one import, for the movie only"
    );
}

#[tokio::test]
async fn provider_api_validates_and_tests_flood_configuration() {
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
    let labels = |tv: &str, movies: &str| json!({"implementation":"flood","endpoint":origin.to_string(),"tv":{"category":tv},"movies":{"category":movies}});
    let login = json!({"kind":"username_password","username":USER,"password":PASSWORD});
    for (tv, movies) in [
        // A shared label would let one domain import the other's downloads.
        ("media", "media"),
        // The label family shares the strictest rule: lowercase letters, digits and `_ . -`.
        ("TV", "movies"),
        ("tv/sub", "movies"),
        ("tv label", "movies"),
        ("", "movies"),
    ] {
        let (code, v) = create(labels(tv, movies), login.clone()).await;
        assert_eq!(code, 400, "{tv}/{movies}: {v}");
    }
    for (key, value) in [
        ("imported_category", "movies-hrrdarr"),
        ("imported_category", "movies-imported"),
        ("recent_priority", "first"),
    ] {
        let mut settings = flood_settings(&origin);
        settings["tv"][key] = json!(value);
        assert_eq!(create(settings, login.clone()).await.0, 400);
    }
    // Flood authenticates with a user name and password only, never an API key.
    let (code, v) = create(
        flood_settings(&origin),
        json!({"kind":"api_key","api_key":"k"}),
    )
    .await;
    assert_eq!(code, 400, "{v}");
    // The schema advertises an Flood template without contacting any client.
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
        .find(|t| t["implementation"] == "flood")
        .cloned()
        .expect("flood template");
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
        flood_settings(&origin),
        json!({"kind":"username_password","username":USER,"password":"not-the-password"}),
    )
    .await;
    assert_eq!(code, 201, "{wrong}");
    let (code, v) = test(wrong["id"].clone()).await;
    assert_eq!(
        (code, v["error"]["code"].as_str()),
        (502, Some("authentication")),
        "{v}"
    );
    assert!(!v.to_string().contains("not-the-password"));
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
    // Unsaved drafts use the same Flood probe without persisting anything.
    let before = count(&app.db, "SELECT count(*) FROM providers").await;
    let (code, v) = request(base, "POST", "/api/v1/providers/test-draft", json!({"source":null,"config":{"name":"draft","enabled":false,"priority":1,"settings":flood_settings(&origin),"credentials":login}})).await;
    assert_eq!(code, 200, "{v}");
    assert_eq!(v["result"]["domains"], json!(["tv", "movies"]));
    assert_eq!(
        count(&app.db, "SELECT count(*) FROM providers").await,
        before
    );
}

#[tokio::test]
async fn stored_cross_protocol_binding_is_rejected_at_dispatch_without_submission() {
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
    let receipt = tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            let (_, v) = request(base, "GET", "/api/v1/rss/candidates", Value::Null).await;
            if let Some(item) = v["items"]
                .as_array()
                .unwrap()
                .iter()
                .find(|v| v["status"] == "rejected" || v["status"] == "needs_attention")
            {
                return item.clone();
            }
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
    })
    .await
    .expect("the cross-protocol preference must be a visible rejection");
    assert_eq!(receipt["status"], "rejected", "{receipt}");
    assert_eq!(receipt["error_code"], "unsupported_target", "{receipt}");
    runtime.shutdown().await;
    assert!(
        app.state.adds.lock().unwrap().is_empty(),
        "nothing is sent to the torrent client"
    );
    // The unbound TV domain's default selection chooses Flood (the only torrent client).
    let (code, command) = request(base, "POST", "/api/v1/rss/commands", json!({"target":{"media_type":"tv","indexer_id":indexer["id"],"indexer_revision":indexer["revision"],"client_selection":{"kind":"default"}},"priority":"high"})).await;
    assert_eq!(code, 202, "{command}");
    let runtime =
        commands::start_with_metadata(app.db.clone(), app.client.clone(), app.metadata.clone())
            .await
            .unwrap();
    wait_command(base, &command["id"], "rss/commands").await;
    tokio::time::timeout(Duration::from_secs(30), async {
        while app.state.adds.lock().unwrap().is_empty() {
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
    })
    .await
    .expect("default selection dispatches the torrent release to Flood");
    runtime.shutdown().await;
    let adds = app.state.adds.lock().unwrap().clone();
    assert_eq!(adds.len(), 1);
    assert_eq!(adds[0].0, "/api/torrents/add-files");
}
