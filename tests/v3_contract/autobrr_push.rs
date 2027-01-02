//! Loopback regression tests for Autobrr-style V3 release pushes on both `/sonarr` and `/radarr`:
//! - `indexerId: 0` and unconfigured indexer names (including zero configured indexers)
//! - SSRF-guarded cross-origin HTTP `.torrent` / `.nzb` URLs under an explicit `PushHostPolicy`
//! - Pushes against configured indexers whose RSS sync is disabled
//! - Preserving SSRF-safe cross-origin `&tr=` trackers on pushed magnets while stripping private/SSRF trackers
use axum::{
    Extension, Router,
    body::Bytes,
    extract::{OriginalUri, State},
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
    routing::{get, post},
};
use hrrdarr::{
    api::MediaDomain,
    commands,
    db::Database,
    providers::{self, CredentialKey, http::PushHostPolicy},
    v3,
};
use serde_json::{Value, json};
use std::{
    net::{IpAddr, Ipv4Addr},
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use uuid::Uuid;

struct Scratch(PathBuf);
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn scratch(label: &str) -> Scratch {
    let dir = std::env::temp_dir().join(format!("hrrdarr-{label}-{}", Uuid::new_v4()));
    std::fs::create_dir(&dir).unwrap();
    Scratch(dir)
}

async fn serve(router: Router) -> (String, u16, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });
    (format!("http://{addr}"), addr.port(), handle)
}

async fn call(base: &str, method: &str, path: &str, body: Value) -> (u16, Value) {
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(20))
        .build()
        .unwrap();
    let mut req = client.request(method.parse().unwrap(), format!("{base}{path}"));
    if !body.is_null() {
        req = req
            .header("content-type", "application/json")
            .body(body.to_string());
    }
    let resp = req.send().await.unwrap();
    let status = resp.status().as_u16();
    let text = resp.text().await.unwrap();
    (status, serde_json::from_str(&text).unwrap_or(Value::Null))
}

async fn seed_library(db: &Database) {
    let c = db.connect().await.unwrap();
    c.execute_batch(
        "INSERT INTO quality_profiles VALUES(1,'tv','HD'),(2,'movies','HD');
         INSERT INTO quality_profile_items(profile_id,media_type,quality_id,position,allowed)
           VALUES(1,'tv',5,0,1),(1,'tv',3,1,1),(2,'movies',5,0,1),(2,'movies',3,1,1);
         INSERT INTO quality_profile_policies(profile_id,media_type,upgrade_allowed,cutoff_quality_id,min_format_score,cutoff_format_score,min_upgrade_format_score,language_id)
           VALUES(1,'tv',1,3,0,0,1,NULL),(2,'movies',1,3,0,0,1,-1);
         INSERT INTO release_delay_policies VALUES('tv',0,0,0),('movies',0,0,0);
         INSERT INTO series(id,tvdb_id,title,path,monitored) VALUES(1,90001,'Harbor','/tv/Harbor',1);
         INSERT INTO seasons(series_id,number,monitored) VALUES(1,1,1);
         INSERT INTO episodes(id,series_id,season,number,title,monitored,runtime,air_date_utc)
           VALUES(1,1,1,1,'Pilot',1,60,'2020-01-01 00:00:00');
         INSERT INTO library_settings(media_type,series_id,quality_profile_id,series_type,monitor_new_items)
           VALUES('tv',1,1,'standard','all');
         INSERT INTO movie_metadata(id,tmdb_id,title,year,status,runtime,digital_release)
           VALUES(1,90002,'Harbor',2020,'released',100,'2020-01-01 00:00:00');
         INSERT INTO movies(id,metadata_id,path,monitored) VALUES(1,1,'/movies/Harbor',1);
         INSERT INTO library_settings(media_type,movie_id,quality_profile_id,minimum_availability)
           VALUES('movies',1,2,'released');",
    )
    .await
    .unwrap();
}

const TORRENT_TV: &[u8] =
    b"d4:infod6:lengthi1e4:name2:tv12:piece lengthi16384e6:pieces20:aaaaaaaaaaaaaaaaaaaaee";
const TORRENT_TV_HASH: &str = "cb194be80cf8a93f97057c8c5875f2b144a0636e";
const TORRENT_MOVIE: &[u8] =
    b"d4:infod6:lengthi1e4:name5:movie12:piece lengthi16384e6:pieces20:bbbbbbbbbbbbbbbbbbbbee";
const NZB_BODY: &str = r#"<?xml version="1.0" encoding="UTF-8"?><nzb xmlns="http://www.newzbin.com/DTD/2003/nzb"><file poster="user@example.com" date="1704110400" subject="Harbor"><groups><group>alt.binaries.test</group></groups><segments><segment bytes="1024" number="1">seg1@example.com</segment></segments></file></nzb>"#;

#[derive(Default)]
struct MockClients {
    qbit_adds: Mutex<Vec<String>>,
    qbit_items: Mutex<Vec<Value>>,
    sab_adds: Mutex<Vec<(String, String)>>,
    sab_slots: Mutex<Vec<Value>>,
}

async fn handle_qbit_add(
    State(s): State<Arc<MockClients>>,
    headers: HeaderMap,
    body: Bytes,
) -> &'static str {
    let ct = headers
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let (category, hash, recorded) = if ct.contains("application/x-www-form-urlencoded") {
        let form: std::collections::HashMap<_, _> =
            url::form_urlencoded::parse(&body).into_owned().collect();
        let cat = form.get("category").cloned().unwrap_or_else(|| "tv".into());
        let urls = form.get("urls").cloned().unwrap_or_default();
        let hash = url::Url::parse(&urls)
            .ok()
            .and_then(|u| {
                u.query_pairs()
                    .find(|(k, _)| k == "xt")
                    .and_then(|(_, v)| v.strip_prefix("urn:btih:").map(|h| h.to_ascii_lowercase()))
            })
            .unwrap_or_else(|| TORRENT_TV_HASH.to_owned());
        (cat, hash, urls)
    } else {
        let text = String::from_utf8_lossy(&body).into_owned();
        let cat = text
            .split("name=\"category\"")
            .nth(1)
            .and_then(|part| part.split("\r\n\r\n").nth(1))
            .and_then(|val| val.split("\r\n--").next())
            .map(|val| val.trim().to_owned())
            .unwrap_or_else(|| "tv".to_owned());
        let hash = if let Some(start) = body.windows(7).position(|w| w == b"4:infod") {
            let info = &body[start + 6..];
            let end = info
                .windows(2)
                .position(|w| w == b"ee")
                .map(|i| i + 1)
                .unwrap_or(info.len());
            let digest =
                ring::digest::digest(&ring::digest::SHA1_FOR_LEGACY_USE_ONLY, &info[..end]);
            digest.as_ref().iter().map(|b| format!("{b:02x}")).collect()
        } else {
            TORRENT_TV_HASH.to_owned()
        };
        (cat, hash, text)
    };
    s.qbit_adds.lock().unwrap().push(recorded);
    s.qbit_items.lock().unwrap().push(json!({
        "hash": hash, "infohash_v1": hash, "infohash_v2": "",
        "category": category, "name": "Harbor", "state": "downloading",
        "progress": 0.5, "size": 100, "amount_left": 50, "dlspeed": 10,
        "upspeed": 0, "eta": 5, "ratio": 0.0, "seeding_time": 0,
        "save_path": format!("/downloads/{category}"),
        "content_path": format!("/downloads/{category}/Harbor"),
        "priority": 1, "force_start": false, "file_priority": 1,
        "ratio_limit": -2.0, "seeding_time_limit": -2,
        "inactive_seeding_time_limit": -1, "seq_dl": false,
        "f_l_piece_prio": false, "auto_tmm": false, "tags": ""
    }));
    "Ok."
}

async fn handle_sab_api(
    State(s): State<Arc<MockClients>>,
    OriginalUri(uri): OriginalUri,
) -> impl IntoResponse {
    let query = uri.query().unwrap_or("");
    let params: std::collections::HashMap<_, _> = url::form_urlencoded::parse(query.as_bytes())
        .into_owned()
        .collect();
    match params.get("mode").map(String::as_str) {
        Some("version") => axum::Json(json!({ "version": "4.5.1" })).into_response(),
        Some("get_cats") => {
            axum::Json(json!({ "categories": ["*", "tv", "movies"] })).into_response()
        }
        Some("get_config") => axum::Json(json!({
            "config": {
                "misc": {
                    "complete_dir": "/downloads/complete",
                    "history_retention_option": "all",
                    "enable_tv_sorting": 0,
                    "enable_movie_sorting": 0,
                    "enable_date_sorting": 0
                },
                "categories": [
                    { "name": "*", "dir": "" },
                    { "name": "tv", "dir": "tv" },
                    { "name": "movies", "dir": "movies" }
                ],
                "sorters": []
            }
        }))
        .into_response(),
        Some("addurl") => {
            let name = params.get("nzbname").cloned().unwrap_or_default();
            let cat = params.get("cat").cloned().unwrap_or_default();
            let url = params.get("name").cloned().unwrap_or_default();
            let nzo = format!("SABnzbd_nzo_{}", s.sab_adds.lock().unwrap().len() + 1);
            s.sab_adds.lock().unwrap().push((name.clone(), url));
            s.sab_slots.lock().unwrap().push(json!({
                "nzo_id": nzo, "filename": name, "cat": cat, "status": "Downloading",
                "mb": "100.0", "mbleft": "50.0", "timeleft": "0:01:00", "percentage": "50"
            }));
            axum::Json(json!({ "status": true, "nzo_ids": [nzo] })).into_response()
        }
        Some("queue") => {
            let search = params.get("search").map(String::as_str);
            let cat = params.get("cat").map(String::as_str);
            let slots: Vec<Value> = s
                .sab_slots
                .lock()
                .unwrap()
                .iter()
                .filter(|slot| {
                    search.is_none_or(|needle| {
                        slot["filename"]
                            .as_str()
                            .is_some_and(|name| name.contains(needle))
                    }) && cat.is_none_or(|c| slot["cat"] == c)
                })
                .cloned()
                .collect();
            let count = slots.len();
            axum::Json(json!({
                "queue": {
                    "status": "Downloading", "paused": false, "slots": slots, "noofslots": count
                }
            }))
            .into_response()
        }
        Some("history") => {
            axum::Json(json!({ "history": { "slots": [], "noofslots": 0 } })).into_response()
        }
        _ => StatusCode::BAD_REQUEST.into_response(),
    }
}

async fn qbit_and_sab_router(state: Arc<MockClients>) -> (String, tokio::task::JoinHandle<()>) {
    let router = Router::new()
        .route("/api/v2/auth/login", post(|| async { "Ok." }))
        .route("/api/v2/app/webapiVersion", get(|| async { "2.8.4" }))
        .route("/api/v2/app/version", get(|| async { "v4.6.5" }))
        .route(
            "/api/v2/app/preferences",
            get(|| async {
                axum::Json(json!({
                    "queueing_enabled": true, "dht": true, "save_path": "/downloads",
                    "max_ratio_enabled": false, "max_ratio": -1,
                    "max_seeding_time_enabled": false, "max_seeding_time": -1, "max_ratio_act": 0
                }))
            }),
        )
        .route(
            "/api/v2/torrents/categories",
            get(|| async {
                axum::Json(json!({
                    "tv": { "savePath": "/downloads/tv" },
                    "movies": { "savePath": "/downloads/movies" }
                }))
            }),
        )
        .route(
            "/api/v2/torrents/info",
            get(
                |State(s): State<Arc<MockClients>>, OriginalUri(uri): OriginalUri| async move {
                    let query = uri.query().unwrap_or("");
                    let params: std::collections::HashMap<_, _> =
                        url::form_urlencoded::parse(query.as_bytes())
                            .into_owned()
                            .collect();
                    let items: Vec<Value> = s
                        .qbit_items
                        .lock()
                        .unwrap()
                        .iter()
                        .filter(|item| {
                            params
                                .get("category")
                                .is_none_or(|cat| item["category"] == cat.as_str())
                                && params.get("hashes").is_none_or(|hashes| {
                                    hashes.split('|').any(|h| item["hash"] == h)
                                })
                        })
                        .cloned()
                        .collect();
                    axum::Json(items)
                },
            ),
        )
        .route("/api/v2/torrents/add", post(handle_qbit_add))
        .route("/sab/api", get(handle_sab_api))
        .with_state(state);
    let (base, _, handle) = serve(router).await;
    (base, handle)
}

async fn wait_for_observed(db: &Database, expected_observed: i64) {
    let c = db.connect().await.unwrap();
    for _ in 0..300 {
        let count: i64 = c
            .query(
                "SELECT count(*) FROM rss_candidates WHERE status='observed'",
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
        if count >= expected_observed {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let mut rows = c
        .query("SELECT media_type,status,error_code,decision_reasons_json,not_before,attempts FROM rss_candidates", ())
        .await
        .unwrap();
    let mut dump = Vec::new();
    while let Some(r) = rows.next().await.unwrap() {
        dump.push((
            r.get::<String>(0).unwrap(),
            r.get::<String>(1).unwrap(),
            r.get::<Option<String>>(2).unwrap(),
            r.get::<String>(3).unwrap(),
            r.get::<Option<i64>>(4).unwrap(),
            r.get::<i64>(5).unwrap(),
        ));
    }
    panic!("timed out waiting for {expected_observed} observed candidates; state={dump:?}");
}

async fn assert_ssrf_push_blocked(api_base: &str, blocked_base: &str) {
    for (mount, title) in [
        ("sonarr", "Harbor.S01E01.720p.WEB-DL"),
        ("radarr", "Harbor.2020.720p.WEB-DL"),
    ] {
        let path = format!("/{mount}/api/v3/release/push");
        for denied_url in [
            format!("{blocked_base}/secret.torrent"),
            "http://169.254.169.254/latest/meta-data.torrent".to_owned(),
            "http://10.0.0.5/private.torrent".to_owned(),
            "http://192.168.1.5/private.nzb".to_owned(),
            "http://rebind-private.example/private.nzb".to_owned(),
            "http://rebind-meta.example/meta.torrent".to_owned(),
        ] {
            let (code, resp) = call(
                api_base,
                "POST",
                &path,
                json!({
                    "title": title,
                    "downloadUrl": denied_url,
                    "protocol": "torrent",
                    "indexerId": 0,
                    "indexer": "UnconfiguredAutobrr",
                    "size": 1073741824,
                    "publishDate": "2024-01-01T12:00:00Z"
                }),
            )
            .await;
            assert_eq!(code, 200, "{mount} {denied_url}: {resp}");
            assert_eq!(resp[0]["rejected"], true, "{mount} {denied_url}: {resp}");
            assert!(
                resp[0]["rejections"][0]
                    .as_str()
                    .unwrap()
                    .contains("host policy"),
                "{mount} {denied_url}: {resp}"
            );
        }
    }
}

#[tokio::test]
async fn autobrr_push_accepts_unconfigured_indexers_and_cross_origin_http_under_host_policy() {
    let dir = scratch("autobrr-unconfigured");
    let db = Arc::new(Database::open_local(dir.0.join("db")).await.unwrap());
    seed_library(&db).await;

    let (cdn_base, cdn_port, cdn_server) = serve(
        Router::new()
            .route("/tv.torrent", get(|| async { TORRENT_TV.to_vec() }))
            .route("/movie.torrent", get(|| async { TORRENT_MOVIE.to_vec() }))
            .route("/release.nzb", get(|| async { NZB_BODY })),
    )
    .await;

    let blocked_hits = Arc::new(AtomicUsize::new(0));
    let blocked_counter = blocked_hits.clone();
    let (blocked_base, _, blocked_server) = serve(Router::new().fallback(move || {
        let counter = blocked_counter.clone();
        async move {
            counter.fetch_add(1, Ordering::SeqCst);
            TORRENT_TV.to_vec()
        }
    }))
    .await;

    let mocks = Arc::new(MockClients::default());
    let (client_base, client_server) = qbit_and_sab_router(mocks.clone()).await;

    let key = Arc::new(CredentialKey::from_hex(&"11".repeat(32)).unwrap());
    let (native_router, base_client) = providers::router_with_refresh(db.clone(), Some(key));
    let policy = PushHostPolicy::from_entries([format!("localhost:{cdn_port}")])
        .unwrap()
        .with_test_dns(&[
            ("localhost", &[IpAddr::V4(Ipv4Addr::LOCALHOST)]),
            (
                "rebind-private.example",
                &[IpAddr::V4(Ipv4Addr::new(10, 0, 0, 5))],
            ),
            (
                "rebind-meta.example",
                &[IpAddr::V4(Ipv4Addr::new(169, 254, 169, 254))],
            ),
        ]);
    let refresh_client = base_client.with_push_host_policy(policy);
    let cdn_host_base = format!("http://localhost:{cdn_port}");

    let app = native_router
        .nest("/sonarr", v3::router(db.clone(), MediaDomain::Tv))
        .nest("/radarr", v3::router(db.clone(), MediaDomain::Movies))
        .layer(Extension(refresh_client.clone()));
    let (api_base, _, api_server) = serve(app).await;

    // Deliberately configure ZERO indexers; configure only qBittorrent and SABnzbd clients.
    for payload in [
        json!({
            "name": "Local qBit", "enabled": true, "priority": 1,
            "settings": {
                "implementation": "qbittorrent", "endpoint": client_base,
                "tv": { "category": "tv", "imported_category": null, "recent_priority": 0, "older_priority": 0 },
                "movies": { "category": "movies", "imported_category": null, "recent_priority": 0, "older_priority": 0 }
            }
        }),
        json!({
            "name": "Local SAB", "enabled": true, "priority": 1,
            "credentials": { "kind": "api_key", "api_key": "sab-secret-key" },
            "settings": {
                "implementation": "sabnzbd", "endpoint": format!("{client_base}/sab"),
                "tv": { "category": "tv" }, "movies": { "category": "movies" }
            }
        }),
    ] {
        let (code, created) = call(&api_base, "POST", "/api/v1/providers", payload).await;
        assert_eq!(code, 201, "{created}");
    }

    let runtime = commands::start(db.clone(), refresh_client).await.unwrap();

    // Verify SSRF blocking on unallowlisted loopback, link-local, and private IPs on both mounts.
    assert_ssrf_push_blocked(&api_base, &blocked_base).await;
    assert_eq!(blocked_hits.load(Ordering::SeqCst), 0);

    // Push cross-origin HTTP .torrent releases with indexerId: 0 and unconfigured names
    // on both /sonarr (TV) and /radarr (Movie), verifying replay and V3 release listing.
    for (mount, title, file) in [
        ("sonarr", "Harbor.S01E01.720p.WEB-DL", "tv.torrent"),
        ("radarr", "Harbor.2020.720p.WEB-DL", "movie.torrent"),
    ] {
        let path = format!("/{mount}/api/v3/release/push");
        let payload = json!({
            "guid": "SHARED-LOCAL-GUID-1",
            "title": title,
            "downloadUrl": format!("{cdn_host_base}/{file}"),
            "downloadProtocol": "torrent",
            "indexerId": 0,
            "indexer": "AutobrrUnconfigured",
            "size": 1073741824,
            "seeders": 15,
            "publishDate": "2024-01-01T12:00:00Z"
        });
        let (code, first) = call(&api_base, "POST", &path, payload.clone()).await;
        assert_eq!(code, 200, "{mount}: {first}");
        assert_eq!(first[0]["indexerId"], 0, "{mount}: {first}");
        assert_eq!(first[0]["approved"], true, "{mount}: {first}");
        assert_eq!(first[0]["rejected"], false, "{mount}: {first}");

        // Replay returns the same receipt with indexerId: 0.
        let (code, replay) = call(&api_base, "POST", &path, payload.clone()).await;
        assert_eq!(code, 200, "{mount}: {replay}");
        assert_eq!(replay[0]["receiptId"], first[0]["receiptId"]);
        assert_eq!(replay[0]["indexerId"], 0);

        // Same unconfigured indexer reusing the same GUID with a different release conflicts (409).
        let mut modified = payload.clone();
        modified["title"] = json!(format!("{title}.MODIFIED"));
        let (code, conflict) = call(&api_base, "POST", &path, modified).await;
        assert_eq!(code, 409, "{mount} same-indexer guid conflict: {conflict}");

        // Unconfigured push appears cleanly in GET /{mount}/api/v3/release.
        let (code, listed) = call(
            &api_base,
            "GET",
            &format!("/{mount}/api/v3/release"),
            Value::Null,
        )
        .await;
        assert_eq!(code, 200, "{mount}: {listed}");
        assert!(
            listed
                .as_array()
                .unwrap()
                .iter()
                .any(|item| item["title"] == title && item["indexerId"] == 0),
            "{mount}: {listed}"
        );
    }

    wait_for_observed(&db, 2).await;
    assert_eq!(mocks.qbit_adds.lock().unwrap().len(), 2);

    // Also verify cross-origin HTTP .nzb push with indexerId: 0 on a fresh episode + movie.
    let c = db.connect().await.unwrap();
    c.execute_batch(
        "INSERT INTO episodes(id,series_id,season,number,title,monitored,runtime,air_date_utc)
           VALUES(2,1,1,2,'Second',1,60,'2020-01-08 00:00:00');
         INSERT INTO movie_metadata(id,tmdb_id,title,year,status,runtime,digital_release)
           VALUES(2,90003,'Lighthouse',2021,'released',100,'2021-01-01 00:00:00');
         INSERT INTO movies(id,metadata_id,path,monitored) VALUES(2,2,'/movies/Lighthouse',1);
         INSERT INTO library_settings(media_type,movie_id,quality_profile_id,minimum_availability)
           VALUES('movies',2,2,'released');",
    )
    .await
    .unwrap();

    for (mount, title) in [
        ("sonarr", "Harbor.S01E02.1080p.WEB-DL"),
        ("radarr", "Lighthouse.2021.1080p.WEB-DL"),
    ] {
        // Reuses the exact same local GUID ("SHARED-LOCAL-GUID-1") under a distinct unconfigured
        // indexer name to prove independent unconfigured pushers do not collide on one namespace.
        let (code, resp) = call(
            &api_base,
            "POST",
            &format!("/{mount}/api/v3/release/push"),
            json!({
                "guid": "SHARED-LOCAL-GUID-1",
                "title": title,
                "downloadUrl": format!("{cdn_host_base}/release.nzb"),
                "protocol": "usenet",
                "indexerId": 0,
                "indexer": "UnconfiguredNewznab",
                "size": 1073741824,
                "publishDate": "2024-01-01T12:00:00Z"
            }),
        )
        .await;
        assert_eq!(code, 200, "{mount} nzb: {resp}");
        assert_eq!(resp[0]["approved"], true, "{mount} nzb: {resp}");
        assert_eq!(resp[0]["indexerId"], 0, "{mount} nzb: {resp}");

        // Unconfigured Usenet push reads back as protocol="usenet" immediately on GET /api/v3/release.
        let (code, listed) = call(
            &api_base,
            "GET",
            &format!("/{mount}/api/v3/release"),
            Value::Null,
        )
        .await;
        assert_eq!(code, 200, "{mount} nzb list: {listed}");
        assert!(
            listed.as_array().unwrap().iter().any(|item| {
                item["title"] == title && item["indexerId"] == 0 && item["protocol"] == "usenet"
            }),
            "{mount} nzb readback must preserve protocol=usenet: {listed}"
        );
    }

    let _ = cdn_base;

    wait_for_observed(&db, 4).await;
    assert_eq!(mocks.sab_adds.lock().unwrap().len(), 2);

    runtime.shutdown().await;
    api_server.abort();
    client_server.abort();
    cdn_server.abort();
    blocked_server.abort();
}

#[tokio::test]
async fn autobrr_push_allows_rss_disabled_indexers_and_preserves_cross_origin_magnet_trackers() {
    let dir = scratch("autobrr-rss-off-magnet");
    let db = Arc::new(Database::open_local(dir.0.join("db")).await.unwrap());
    seed_library(&db).await;

    let mocks = Arc::new(MockClients::default());
    let (client_base, client_server) = qbit_and_sab_router(mocks.clone()).await;

    let key = Arc::new(CredentialKey::from_hex(&"22".repeat(32)).unwrap());
    let (native_router, base_client) = providers::router_with_refresh(db.clone(), Some(key));
    let policy = PushHostPolicy::default().with_test_dns(&[
        (
            "announce.cross-origin.example",
            &[IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34))],
        ),
        (
            "tracker.opentrackr.org",
            &[IpAddr::V4(Ipv4Addr::new(93, 184, 216, 35))],
        ),
        (
            "rebind-private.example",
            &[IpAddr::V4(Ipv4Addr::new(10, 0, 0, 5))],
        ),
        (
            "rebind-meta.example",
            &[IpAddr::V4(Ipv4Addr::new(169, 254, 169, 254))],
        ),
    ]);
    let refresh_client = base_client.with_push_host_policy(policy);
    let app = native_router
        .nest("/sonarr", v3::router(db.clone(), MediaDomain::Tv))
        .nest("/radarr", v3::router(db.clone(), MediaDomain::Movies))
        .layer(Extension(refresh_client.clone()));
    let (api_base, _, api_server) = serve(app).await;

    // Configure an indexer with RSS explicitly DISABLED in both TV and Movie scopes.
    let (code, indexer) = call(
        &api_base,
        "POST",
        "/api/v1/providers",
        json!({
            "name": "NoRssTracker",
            "enabled": true,
            "priority": 1,
            "settings": {
                "implementation": "torznab",
                "endpoint": "https://indexer-origin.example/api",
                "tv": {
                    "enable_rss": false,
                    "enable_automatic_search": true,
                    "enable_interactive_search": true,
                    "categories": [5000],
                    "anime_categories": []
                },
                "movies": {
                    "enable_rss": false,
                    "enable_automatic_search": true,
                    "enable_interactive_search": true,
                    "categories": [2000]
                }
            }
        }),
    )
    .await;
    assert_eq!(code, 201, "{indexer}");

    let (code, qbit) = call(
        &api_base,
        "POST",
        "/api/v1/providers",
        json!({
            "name": "Local qBit",
            "enabled": true,
            "priority": 1,
            "settings": {
                "implementation": "qbittorrent",
                "endpoint": client_base,
                "tv": { "category": "tv", "imported_category": null, "recent_priority": 0, "older_priority": 0 },
                "movies": { "category": "movies", "imported_category": null, "recent_priority": 0, "older_priority": 0 }
            }
        }),
    )
    .await;
    assert_eq!(code, 201, "{qbit}");

    let runtime = commands::start(db.clone(), refresh_client).await.unwrap();

    for (mount, title, hash) in [
        ("sonarr", "Harbor.S01E01.1080p.WEB-DL", "11".repeat(20)),
        ("radarr", "Harbor.2020.1080p.WEB-DL", "22".repeat(20)),
    ] {
        let magnet = format!(
            "magnet:?xt=urn:btih:{hash}\
             &tr=https%3A%2F%2Fannounce.cross-origin.example%2Fpasskey%2Fannounce\
             &tr=udp%3A%2F%2Ftracker.opentrackr.org%3A1337%2Fannounce\
             &tr=https%3A%2F%2Frebind-private.example%2Fannounce\
             &tr=https%3A%2F%2Frebind-meta.example%2Fannounce\
             &tr=http%3A%2F%2F127.0.0.1%3A9999%2Fannounce\
             &tr=http%3A%2F%2F169.254.169.254%2Fannounce\
             &tr=http%3A%2F%2F10.0.0.1%2Fannounce\
             &ws=https%3A%2F%2Fwebseed.invalid%2Ffile"
        );
        let (code, resp) = call(
            &api_base,
            "POST",
            &format!("/{mount}/api/v3/release/push"),
            json!({
                "title": title,
                "magnetUrl": magnet,
                "protocol": "torrent",
                "indexer": "NoRssTracker",
                "size": 1073741824,
                "seeders": 25,
                "publishDate": "2024-01-01T12:00:00Z"
            }),
        )
        .await;
        assert_eq!(code, 200, "{mount}: {resp}");
        assert_eq!(resp[0]["approved"], true, "{mount}: {resp}");
        assert_eq!(resp[0]["rejected"], false, "{mount}: {resp}");
        assert!(
            resp[0]["indexerId"].as_i64().unwrap() > 0,
            "{mount}: {resp}"
        );
    }

    wait_for_observed(&db, 2).await;

    let submitted = mocks.qbit_adds.lock().unwrap().clone();
    assert_eq!(submitted.len(), 2, "{submitted:?}");
    for body in &submitted {
        assert!(
            body.contains("announce.cross-origin.example"),
            "cross-origin HTTPS tracker must be preserved: {body}"
        );
        assert!(
            body.contains("tracker.opentrackr.org"),
            "cross-origin UDP tracker must be preserved: {body}"
        );
        assert!(
            !body.contains("127.0.0.1")
                && !body.contains("169.254.169.254")
                && !body.contains("10.0.0.1")
                && !body.contains("rebind-private.example")
                && !body.contains("rebind-meta.example")
                && !body.contains("webseed.invalid"),
            "SSRF/rebinding trackers and web seeds must be stripped: {body}"
        );
    }

    runtime.shutdown().await;
    api_server.abort();
    client_server.abort();
}
