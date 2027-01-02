//! Regression coverage for issue #899:
//! - Per-indexer policy extension across all 9 non-Znab trackers and TorrentRss (TV & Movie)
//! - TorrentRss durable failure backoff, health reporting (IndexerStatusCheck / IndexerLongTermStatusCheck),
//!   TorrentRssSettingsDetector, ParseSeedersInDescription, and SizeElementName
//! - Native `/api/v1/providers` transport preferences (removeCompletedDownloads, removeFailedDownloads,
//!   seedCriteria, seasonSearchMaximumSingleEpisodeAge)
use axum::{
    Router,
    extract::{OriginalUri, State},
    http::StatusCode,
    response::IntoResponse,
    routing::get,
};
use hrrdarr::{api::MediaDomain, commands, db::Database, health, providers, v3};
use serde_json::{Value, json};
use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicU8, AtomicUsize, Ordering},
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
async fn serve(router: Router) -> (String, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });
    (format!("http://{addr}"), handle)
}
async fn api_json(base: &str, method: &str, path: &str, body: Value) -> (u16, Value) {
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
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
async fn get_json(base: &str, path: &str) -> Value {
    let (code, body) = api_json(base, "GET", path, Value::Null).await;
    assert_eq!(code, 200, "{path}: {body}");
    body
}
fn test_key() -> Arc<providers::CredentialKey> {
    Arc::new(providers::CredentialKey::from_hex(&"42".repeat(32)).unwrap())
}

async fn run_health_check(base: &str) {
    for _ in 0..5 {
        let (code, body) = api_json(
            base,
            "POST",
            "/api/v1/health/commands",
            json!({"scope": "all", "priority": "high"}),
        )
        .await;
        assert_eq!(code, 202, "{body}");
        let cmd_id = body["command_id"]
            .as_str()
            .or_else(|| body["active_command_id"].as_str())
            .unwrap()
            .to_owned();
        let was_pending = body["outcome"] == "pending";
        for _ in 0..100 {
            let (code, detail) = api_json(
                base,
                "GET",
                &format!("/api/v1/health/commands/{cmd_id}"),
                Value::Null,
            )
            .await;
            assert_eq!(code, 200, "{detail}");
            if detail["status"] == "completed" {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        if !was_pending {
            return;
        }
    }
    panic!("health command never settled");
}

async fn assert_health_source(api: &str, source: &str) {
    run_health_check(api).await;
    for mount in ["sonarr", "radarr"] {
        let (code, issues) =
            api_json(api, "GET", &format!("/{mount}/api/v3/health"), Value::Null).await;
        assert_eq!(code, 200);
        assert!(
            issues
                .as_array()
                .unwrap()
                .iter()
                .any(|r| r["source"] == source),
            "{mount} expected {source}: {issues}"
        );
    }
}

async fn status_count(conn: &libsql::Connection, id: &str) -> i64 {
    conn.query(
        "SELECT count(*) FROM indexer_status WHERE provider_id=?",
        [id],
    )
    .await
    .unwrap()
    .next()
    .await
    .unwrap()
    .unwrap()
    .get(0)
    .unwrap()
}

fn v3_field<'a>(row: &'a Value, name: &str) -> &'a Value {
    row["fields"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["name"] == name)
        .map(|f| &f["value"])
        .unwrap_or(&Value::Null)
}

async fn create_clients(api: &str) -> (Value, Value) {
    let qbit = json!({"name":"Torrent Client","enabled":true,"priority":1,"settings":{"implementation":"qbittorrent","endpoint":"http://127.0.0.1:9/qb","tv":{"category":"tv","imported_category":null,"recent_priority":0,"older_priority":0},"movies":{"category":"movies","imported_category":null,"recent_priority":0,"older_priority":0}}});
    let sab = json!({"name":"Usenet Client","enabled":true,"priority":1,"settings":{"implementation":"sabnzbd","endpoint":"http://127.0.0.1:9/sab","tv":{"category":"tv","recent_priority":"normal","older_priority":"normal"},"movies":{"category":"movies","recent_priority":"normal","older_priority":"normal"}}});
    let (qc, q) = api_json(api, "POST", "/api/v1/providers", qbit).await;
    assert_eq!(qc, 201, "{q}");
    let (sc, s) = api_json(api, "POST", "/api/v1/providers", sab).await;
    assert_eq!(sc, 201, "{s}");
    (q, s)
}

fn tracker_scope(client_id: &str, torrent: bool, tv: bool) -> Value {
    let mut scope = json!({
        "enable_rss": true,
        "download_client_id": client_id,
        "multi_languages": [1, 2],
        "fail_downloads": [0, 1]
    });
    if torrent {
        scope["reject_blocklisted_hashes"] = json!(true);
        if tv {
            scope["reject_blocked_extensions"] = json!(true);
        }
    }
    scope
}

#[tokio::test]
async fn non_znab_indexers_persist_and_validate_policies_across_domains() {
    let dir = scratch("non-znab-policies");
    let db = Arc::new(Database::open_local(dir.0.join("db")).await.unwrap());
    let key = test_key();
    let (provider_router, refresh_client) =
        providers::router_with_refresh(db.clone(), Some(key.clone()));
    let app = provider_router
        .merge(health::router(db.clone()))
        .nest("/sonarr", v3::router(db.clone(), MediaDomain::Tv))
        .nest("/radarr", v3::router(db.clone(), MediaDomain::Movies))
        .layer(axum::Extension(refresh_client.clone()));
    let (api, server) = serve(app).await;
    let runtime = commands::start(db.clone(), refresh_client).await.unwrap();

    let (qbit, sab) = create_clients(&api).await;
    let qbit_id = qbit["id"].as_str().unwrap();
    let sab_id = sab["id"].as_str().unwrap();

    let specs = [
        ("torrentrss", true, true, true),
        ("nyaa", true, true, true),
        ("fanzub", false, true, false),
        ("iptorrents", true, true, true),
        ("torrentleech", true, true, false),
        ("broadcasthenet", true, true, false),
        ("filelist", true, true, true),
        ("hdbits", true, true, true),
        ("passthepopcorn", true, false, true),
        ("torrentpotato", true, false, true),
    ];

    for (imp, torrent, tv, movies) in specs {
        let client_id = if torrent { qbit_id } else { sab_id };
        let tv_scope = if tv {
            tracker_scope(client_id, torrent, true)
        } else {
            Value::Null
        };
        let mv_scope = if movies {
            tracker_scope(client_id, torrent, false)
        } else {
            Value::Null
        };
        let (code, created) = api_json(
            &api,
            "POST",
            "/api/v1/providers",
            json!({"name": format!("Policy {imp}"), "enabled": true, "priority": 10, "settings": {"implementation": imp, "endpoint": format!("http://127.0.0.1:9/{imp}"), "tv": tv_scope, "movies": mv_scope}}),
        )
        .await;
        assert_eq!(code, 201, "{imp}: {created}");
        for (domain, has, is_tv) in [("tv", tv, true), ("movies", movies, false)] {
            if !has {
                continue;
            }
            let scope = &created["settings"][domain];
            assert_eq!(scope["download_client_id"], client_id, "{imp} {domain}");
            assert_eq!(scope["multi_languages"], json!([1, 2]), "{imp} {domain}");
            assert_eq!(scope["fail_downloads"], json!([0, 1]), "{imp} {domain}");
            if torrent {
                assert_eq!(scope["reject_blocklisted_hashes"], true, "{imp} {domain}");
                if is_tv {
                    assert_eq!(scope["reject_blocked_extensions"], true, "{imp} {domain}");
                }
            }
        }
    }

    // Verify V3 projection exposes downloadClientId and policy fields for every created indexer.
    for (mount, is_tv) in [("sonarr", true), ("radarr", false)] {
        let (code, rows) = api_json(
            &api,
            "GET",
            &format!("/{mount}/api/v3/indexer"),
            Value::Null,
        )
        .await;
        assert_eq!(code, 200, "{mount}: {rows}");
        let rows = rows.as_array().unwrap();
        let expected_count = specs
            .iter()
            .filter(|(_, _, tv, mv)| if is_tv { *tv } else { *mv })
            .count();
        assert_eq!(rows.len(), expected_count, "{mount}");
        for row in rows {
            let name = row["name"].as_str().unwrap();
            assert!(
                row["downloadClientId"].as_i64().unwrap() > 0,
                "{mount} {name}"
            );
            assert_eq!(
                v3_field(row, "multiLanguages"),
                &json!([1, 2]),
                "{mount} {name}"
            );
            assert_eq!(
                v3_field(row, "failDownloads"),
                &json!([0, 1]),
                "{mount} {name}"
            );
            if row["protocol"] == "torrent" {
                assert_eq!(
                    v3_field(row, "rejectBlocklistedTorrentHashesWhileGrabbing"),
                    &json!(true),
                    "{mount} {name}"
                );
                if is_tv {
                    assert_eq!(
                        v3_field(row, "rejectTorrentFilesWithBlockedExtensionsWhileGrabbing"),
                        &json!(true),
                        "{mount} {name}"
                    );
                }
            }
        }
    }

    // Strict validation rejections: unknown/wrong-domain client, torrent flags on fanzub, TV-only flag on movies.
    let (tc, tv_only) = api_json(
        &api,
        "POST",
        "/api/v1/providers",
        json!({"name":"TV Only QBit","enabled":true,"priority":2,"settings":{"implementation":"qbittorrent","endpoint":"http://127.0.0.1:9/qb-tv","tv":{"category":"tv","imported_category":null,"recent_priority":0,"older_priority":0},"movies":null}}),
    )
    .await;
    assert_eq!(tc, 201, "{tv_only}");
    let tv_only_id = tv_only["id"].as_str().unwrap();
    let missing_client_id = Uuid::new_v4().to_string();
    for (label, body) in [
        (
            "nyaa with nonexistent client",
            json!({"name":"Bad Nyaa Client","enabled":true,"priority":1,"settings":{"implementation":"nyaa","endpoint":"http://127.0.0.1:9/n","tv":{"enable_rss":true,"download_client_id":missing_client_id},"movies":null}}),
        ),
        (
            "torrentrss movies with tv-only client",
            json!({"name":"Bad Domain Client","enabled":true,"priority":1,"settings":{"implementation":"torrentrss","endpoint":"http://127.0.0.1:9/r","tv":null,"movies":{"enable_rss":true,"download_client_id":tv_only_id}}}),
        ),
        (
            "fanzub reject_blocklisted_hashes",
            json!({"name":"Bad Fanzub Hash","enabled":true,"priority":1,"settings":{"implementation":"fanzub","endpoint":"http://127.0.0.1:9/f","tv":{"enable_rss":true,"reject_blocklisted_hashes":true},"movies":null}}),
        ),
        (
            "torrentrss movies reject_blocked_extensions",
            json!({"name":"Bad Feed Ext","enabled":true,"priority":1,"settings":{"implementation":"torrentrss","endpoint":"http://127.0.0.1:9/r","tv":null,"movies":{"enable_rss":true,"reject_blocked_extensions":true}}}),
        ),
        (
            "passthepopcorn movies reject_blocked_extensions",
            json!({"name":"Bad PTP Ext","enabled":true,"priority":1,"settings":{"implementation":"passthepopcorn","endpoint":"http://127.0.0.1:9/p","tv":null,"movies":{"enable_rss":true,"reject_blocked_extensions":true}}}),
        ),
    ] {
        let (code, err) = api_json(&api, "POST", "/api/v1/providers", body).await;
        assert_eq!(code, 400, "{label}: {err}");
    }

    // Disabling the bound torrent client triggers IndexerDownloadClientCheck in both domains.
    let mut disable_qbit = qbit.clone();
    disable_qbit["enabled"] = json!(false);
    let (code, updated) = api_json(
        &api,
        "PUT",
        &format!("/api/v1/providers/{qbit_id}"),
        json!({
            "revision": qbit["revision"],
            "name": qbit["name"],
            "enabled": false,
            "priority": qbit["priority"],
            "settings": qbit["settings"]
        }),
    )
    .await;
    assert_eq!(code, 200, "{updated}");
    assert_health_source(&api, "IndexerDownloadClientCheck").await;

    runtime.shutdown().await;
    server.abort();
}

struct RssMockState {
    mode: AtomicU8,
    hits: AtomicUsize,
}

fn rss_detection_router(state: Arc<RssMockState>) -> Router {
    Router::new().route(
        "/feed",
        get(
            |State(st): State<Arc<RssMockState>>, OriginalUri(_uri): OriginalUri| async move {
                st.hits.fetch_add(1, Ordering::SeqCst);
                match st.mode.load(Ordering::SeqCst) {
                    1 => (
                        StatusCode::SERVICE_UNAVAILABLE,
                        "upstream outage".to_owned(),
                    )
                        .into_response(),
                    _ => (
                        StatusCode::OK,
                        [("content-type", "application/rss+xml")],
                        r#"<?xml version="1.0" encoding="UTF-8"?>
<rss version="2.0"><channel><title>Detector Feed</title>
  <item>
    <title>Harbor.S01E01.MULTi.1080p.WEB-DL</title>
    <guid>g-high-tv</guid>
    <pubDate>Mon, 01 Jan 2024 12:00:00 +0000</pubDate>
    <link>magnet:?xt=urn:btih:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa</link>
    <customSize>1.5 GiB</customSize>
    <description>&lt;b&gt;Seeders:&lt;/b&gt; 18 &lt;br/&gt;&lt;b&gt;Leechers:&lt;/b&gt; 4</description>
  </item>
  <item>
    <title>Harbor.2024.MULTi.1080p.WEB-DL</title>
    <guid>g-high-movie</guid>
    <pubDate>Mon, 01 Jan 2024 12:02:00 +0000</pubDate>
    <link>magnet:?xt=urn:btih:cccccccccccccccccccccccccccccccccccccccc</link>
    <customSize>1.5 GiB</customSize>
    <description>&lt;b&gt;Seeders:&lt;/b&gt; 18 &lt;br/&gt;&lt;b&gt;Leechers:&lt;/b&gt; 4</description>
  </item>
  <item>
    <title>Harbor.S01E02.1080p.WEB-DL</title>
    <guid>g-low</guid>
    <pubDate>Mon, 01 Jan 2024 12:05:00 +0000</pubDate>
    <link>magnet:?xt=urn:btih:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb</link>
    <customSize>900 MiB</customSize>
    <description>Seeders: 2 / Leechers: 1</description>
  </item>
</channel></rss>"#,
                    )
                        .into_response(),
                }
            },
        ),
    )
    .with_state(state)
}

#[tokio::test]
async fn torrent_rss_detection_multi_languages_durable_backoff_and_health() {
    let dir = scratch("rss-backoff-detect");
    let db = Arc::new(Database::open_local(dir.0.join("db")).await.unwrap());
    let mock_state = Arc::new(RssMockState {
        mode: AtomicU8::new(0),
        hits: AtomicUsize::new(0),
    });
    let (upstream, upstream_server) = serve(rss_detection_router(mock_state.clone())).await;

    let (provider_router, refresh_client) = providers::router_with_refresh(db.clone(), None);
    let app = provider_router
        .merge(health::router(db.clone()))
        .nest("/sonarr", v3::router(db.clone(), MediaDomain::Tv))
        .nest("/radarr", v3::router(db.clone(), MediaDomain::Movies));
    let (api, server) = serve(app).await;
    let runtime = commands::start(db.clone(), refresh_client).await.unwrap();

    // 1. Create TorrentRss with allow_zero_size=false, parse_seeders_in_description=true,
    //    minimum_seeders=10, multi_languages=[2] (French), relying on auto-detected customSize.
    let (code, created) = api_json(
        &api,
        "POST",
        "/api/v1/providers",
        json!({
            "name": "Detected RSS",
            "enabled": true,
            "priority": 5,
            "settings": {
                "implementation": "torrentrss",
                "endpoint": format!("{upstream}/feed"),
                "tv": {
                    "enable_rss": true,
                    "allow_zero_size": false,
                    "parse_seeders_in_description": true,
                    "minimum_seeders": 10,
                    "multi_languages": [2]
                },
                "movies": {
                    "enable_rss": true,
                    "allow_zero_size": false,
                    "parse_seeders_in_description": true,
                    "size_element_name": "customSize",
                    "minimum_seeders": 10,
                    "multi_languages": [2]
                }
            }
        }),
    )
    .await;
    assert_eq!(code, 201, "{created}");
    let id = created["id"].as_str().unwrap().to_owned();

    // Test probe reports TorrentRssSettingsDetector findings for both domains.
    let (code, tested) = api_json(
        &api,
        "POST",
        &format!("/api/v1/providers/{id}/test"),
        Value::Null,
    )
    .await;
    assert_eq!(code, 200, "{tested}");
    for domain in tested["result"]["domains"].as_array().unwrap() {
        assert_eq!(domain["parsed"], 3, "{domain}");
        assert_eq!(domain["below_minimum_seeders"], 1, "{domain}");
        assert_eq!(
            domain["detected_size_element_name"], "customSize",
            "{domain}"
        );
        assert_eq!(domain["detected_seeders_in_description"], true, "{domain}");
    }

    // Search uses customSize + description seeders + multi_languages augmentation in both domains.
    for (media, expected_title) in [
        ("tv", "Harbor.S01E01.MULTi.1080p.WEB-DL"),
        ("movies", "Harbor.2024.MULTi.1080p.WEB-DL"),
    ] {
        let (code, page) = api_json(
            &api,
            "POST",
            &format!("/api/v1/providers/{id}/search"),
            json!({"kind": "rss", "media_type": media, "limit": 10}),
        )
        .await;
        assert_eq!(code, 200, "{media}: {page}");
        let items = page["page"]["items"].as_array().unwrap();
        assert_eq!(items.len(), 2, "{media}: {items:?}");
        let matched = items
            .iter()
            .find(|it| it["title"] == expected_title)
            .unwrap_or_else(|| panic!("{media}: missing {expected_title} in {items:?}"));
        assert_eq!(matched["size_bytes"], 1_610_612_736);
        assert_eq!(matched["seeders"], 18);
        assert_eq!(matched["leechers"], 4);
        assert!(
            matched["languages"]
                .as_array()
                .unwrap()
                .iter()
                .any(|l| l == "French"),
            "{media}: expected French from multi_languages: {}",
            matched["languages"]
        );
    }

    // 2. Durable failure backoff for TorrentRss in both domains + IndexerStatusCheck / LongTermStatusCheck.
    mock_state.mode.store(1, Ordering::SeqCst);
    let (code, failed) = api_json(
        &api,
        "POST",
        &format!("/api/v1/providers/{id}/test"),
        Value::Null,
    )
    .await;
    assert_eq!(code, 502, "{failed}");
    let (code, failed_mv) = api_json(
        &api,
        "POST",
        &format!("/api/v1/providers/{id}/search"),
        json!({"kind": "rss", "media_type": "movies", "limit": 10}),
    )
    .await;
    assert_eq!(code, 502, "{failed_mv}");

    let conn = db.connect().await.unwrap();
    assert_eq!(
        status_count(&conn, &id).await,
        2,
        "both TV and movie scopes record durable backoff"
    );

    // Search is blocked by durable backoff without contacting remote.
    mock_state.mode.store(0, Ordering::SeqCst);
    let hits_before = mock_state.hits.load(Ordering::SeqCst);
    for media in ["tv", "movies"] {
        let (code, blocked) = api_json(
            &api,
            "POST",
            &format!("/api/v1/providers/{id}/search"),
            json!({"kind": "rss", "media_type": media, "limit": 10}),
        )
        .await;
        assert_eq!(code, 429, "{media}: {blocked}");
    }
    assert_eq!(mock_state.hits.load(Ordering::SeqCst), hits_before);

    // Recent failure surfaces on IndexerStatusCheck in both Sonarr and Radarr health endpoints.
    assert_health_source(&api, "IndexerStatusCheck").await;

    // Aging initial_failure_at >= 6h surfaces IndexerLongTermStatusCheck in both domains.
    conn.execute(
        "UPDATE indexer_status SET initial_failure_at=last_failure_at-22000 WHERE provider_id=?",
        [id.clone()],
    )
    .await
    .unwrap();
    assert_health_source(&api, "IndexerLongTermStatusCheck").await;

    // Explicit POST /test bypasses backoff, recovers, clears indexer_status and health checks.
    let (code, recovered) = api_json(
        &api,
        "POST",
        &format!("/api/v1/providers/{id}/test"),
        Value::Null,
    )
    .await;
    assert_eq!(code, 200, "{recovered}");
    assert_eq!(status_count(&conn, &id).await, 0);
    run_health_check(&api).await;
    for mount in ["sonarr", "radarr"] {
        let issues = get_json(&api, &format!("/{mount}/api/v3/health")).await;
        assert!(
            !issues.as_array().unwrap().iter().any(|r| matches!(
                r["source"].as_str(),
                Some("IndexerStatusCheck" | "IndexerLongTermStatusCheck")
            )),
            "{mount} should clear RSS health after recovery: {issues}"
        );
    }

    runtime.shutdown().await;
    server.abort();
    upstream_server.abort();
}

#[tokio::test]
async fn native_provider_transport_preferences_roundtrip_and_validation() {
    let dir = scratch("native-transport-prefs");
    let db = Arc::new(Database::open_local(dir.0.join("db")).await.unwrap());
    let (provider_router, refresh_client) = providers::router_with_refresh(db.clone(), None);
    let app = provider_router
        .nest("/sonarr", v3::router(db.clone(), MediaDomain::Tv))
        .nest("/radarr", v3::router(db.clone(), MediaDomain::Movies))
        .layer(axum::Extension(refresh_client));
    let (api, server) = serve(app).await;

    // 1. Download client removal preferences via camelCase aliases on native POST/PUT.
    let (code, client) = api_json(
        &api,
        "POST",
        "/api/v1/providers",
        json!({
            "name": "Native QBit",
            "enabled": true,
            "priority": 1,
            "removeCompletedDownloads": false,
            "removeFailedDownloads": false,
            "settings": {
                "implementation": "qbittorrent",
                "endpoint": "http://127.0.0.1:9/qb",
                "tv": {"category": "tv", "imported_category": null, "recent_priority": 0, "older_priority": 0},
                "movies": {"category": "movies", "imported_category": null, "recent_priority": 0, "older_priority": 0}
            }
        }),
    )
    .await;
    assert_eq!(code, 201, "{client}");
    assert_eq!(client["remove_completed_downloads"], false);
    assert_eq!(client["remove_failed_downloads"], false);
    let client_id = client["id"].as_str().unwrap();

    // Reflected in both Sonarr and Radarr V3 downloadclient projections.
    for mount in ["sonarr", "radarr"] {
        let rows = get_json(&api, &format!("/{mount}/api/v3/downloadclient")).await;
        assert_eq!(rows[0]["removeCompletedDownloads"], false, "{mount}");
        assert_eq!(rows[0]["removeFailedDownloads"], false, "{mount}");
    }

    // Native PUT updates removal preferences cleanly.
    let (code, client_v2) = api_json(
        &api,
        "PUT",
        &format!("/api/v1/providers/{client_id}"),
        json!({
            "revision": client["revision"],
            "name": "Native QBit",
            "enabled": true,
            "priority": 1,
            "remove_completed_downloads": true,
            "remove_failed_downloads": false,
            "settings": client["settings"]
        }),
    )
    .await;
    assert_eq!(code, 200, "{client_v2}");
    assert_eq!(client_v2["remove_completed_downloads"], true);
    assert_eq!(client_v2["remove_failed_downloads"], false);

    // 2. Dual-domain torrent indexer with seedCriteria + seasonSearchMaximumSingleEpisodeAge.
    let (code, indexer) = api_json(
        &api,
        "POST",
        "/api/v1/providers",
        json!({
            "name": "Native Nyaa Prefs",
            "enabled": true,
            "priority": 5,
            "seasonSearchMaximumSingleEpisodeAge": 14,
            "seedCriteria": {
                "seedRatio": 2.5,
                "seedTime": 1440,
                "seasonPackSeedGoal": true,
                "seasonPackSeedRatio": 3.0,
                "seasonPackSeedTime": 2880
            },
            "settings": {
                "implementation": "nyaa",
                "endpoint": "http://127.0.0.1:9/nyaa",
                "tv": {"enable_rss": true},
                "movies": {"enable_rss": true}
            }
        }),
    )
    .await;
    assert_eq!(code, 201, "{indexer}");
    assert_eq!(indexer["season_search_maximum_single_episode_age"], 14);
    assert_eq!(indexer["seed_criteria"]["ratio"], 2.5);
    assert_eq!(indexer["seed_criteria"]["minutes"], 1440);
    assert_eq!(indexer["seed_criteria"]["pack_goal"], true);
    assert_eq!(indexer["seed_criteria"]["pack_ratio"], 3.0);
    assert_eq!(indexer["seed_criteria"]["pack_minutes"], 2880);
    let idx_id = indexer["id"].as_str().unwrap();

    // Verify V3 projections on both domains (movies keeps ratio/time without TV pack fields).
    let (code, tv_v3) = api_json(&api, "GET", "/sonarr/api/v3/indexer", Value::Null).await;
    assert_eq!(code, 200);
    assert_eq!(tv_v3[0]["seasonSearchMaximumSingleEpisodeAge"], 14);
    assert_eq!(v3_field(&tv_v3[0], "seedCriteria.seedRatio"), 2.5);
    assert_eq!(v3_field(&tv_v3[0], "seedCriteria.seasonPackSeedRatio"), 3.0);
    let (code, mv_v3) = api_json(&api, "GET", "/radarr/api/v3/indexer", Value::Null).await;
    assert_eq!(code, 200);
    assert_eq!(v3_field(&mv_v3[0], "seedCriteria.seedRatio"), 2.5);
    assert_eq!(v3_field(&mv_v3[0], "seedCriteria.seedTime"), 1440);

    // Clearing seed_criteria via null removes stored criteria.
    let (code, cleared) = api_json(
        &api,
        "PUT",
        &format!("/api/v1/providers/{idx_id}"),
        json!({
            "revision": indexer["revision"],
            "name": "Native Nyaa Prefs",
            "enabled": true,
            "priority": 5,
            "seed_criteria": null,
            "season_search_maximum_single_episode_age": 0,
            "settings": indexer["settings"]
        }),
    )
    .await;
    assert_eq!(code, 200, "{cleared}");
    assert!(cleared.get("seed_criteria").is_none());
    assert_eq!(cleared["season_search_maximum_single_episode_age"], 0);

    // Divergent TV vs Movie preferences (configured per domain) survive unchanged native GET -> PUT round-trips.
    let conn = db.connect().await.unwrap();
    conn.execute("INSERT OR REPLACE INTO transport_preferences(provider_id,media_type,season_search_age,remove_completed,remove_failed) VALUES (?,'tv',NULL,0,1),(?,'movies',NULL,1,0)", libsql::params![client_id, client_id]).await.unwrap();
    conn.execute("INSERT OR REPLACE INTO indexer_seed_criteria(provider_id,media_type,ratio,minutes,pack_goal,pack_ratio,pack_minutes) VALUES (?,'tv',2.0,60,0,NULL,NULL),(?,'movies',4.0,120,0,NULL,NULL)", libsql::params![idx_id, idx_id]).await.unwrap();
    let c_get = get_json(&api, &format!("/api/v1/providers/{client_id}")).await;
    assert!(
        c_get.get("remove_completed_downloads").is_none()
            && c_get.get("remove_failed_downloads").is_none()
    );
    assert_eq!(api_json(&api, "PUT", &format!("/api/v1/providers/{client_id}"), json!({"revision": c_get["revision"], "name": "Native QBit Renamed", "enabled": true, "priority": 1, "settings": c_get["settings"]})).await.0, 200);
    let tv_dc = get_json(&api, "/sonarr/api/v3/downloadclient").await;
    let mv_dc = get_json(&api, "/radarr/api/v3/downloadclient").await;
    assert_eq!(
        (
            &tv_dc[0]["removeCompletedDownloads"],
            &tv_dc[0]["removeFailedDownloads"]
        ),
        (&json!(false), &json!(true))
    );
    assert_eq!(
        (
            &mv_dc[0]["removeCompletedDownloads"],
            &mv_dc[0]["removeFailedDownloads"]
        ),
        (&json!(true), &json!(false))
    );
    let i_get = get_json(&api, &format!("/api/v1/providers/{idx_id}")).await;
    assert!(i_get.get("seed_criteria").is_none());
    assert_eq!(api_json(&api, "PUT", &format!("/api/v1/providers/{idx_id}"), json!({"revision": i_get["revision"], "name": "Native Nyaa Renamed", "enabled": true, "priority": 5, "settings": i_get["settings"]})).await.0, 200);
    assert_eq!(
        v3_field(
            &get_json(&api, "/sonarr/api/v3/indexer").await[0],
            "seedCriteria.seedRatio"
        ),
        2.0
    );
    assert_eq!(
        v3_field(
            &get_json(&api, "/radarr/api/v3/indexer").await[0],
            "seedCriteria.seedRatio"
        ),
        4.0
    );

    // 3. Invalid preference combinations rejected with 400.
    for (label, body) in [
        (
            "removal flag on indexer",
            json!({"name":"Bad1","enabled":true,"priority":1,"removeCompletedDownloads":false,"settings":{"implementation":"nyaa","endpoint":"http://127.0.0.1:9/n","tv":{"enable_rss":true},"movies":null}}),
        ),
        (
            "seed_criteria on usenet indexer",
            json!({"name":"Bad2","enabled":true,"priority":1,"seedCriteria":{"seedRatio":1.5},"settings":{"implementation":"fanzub","endpoint":"http://127.0.0.1:9/f","tv":{"enable_rss":true},"movies":null}}),
        ),
        (
            "seed_criteria on download client",
            json!({"name":"Bad3","enabled":true,"priority":1,"seedCriteria":{"seedRatio":1.5},"settings":{"implementation":"qbittorrent","endpoint":"http://127.0.0.1:9/q","tv":{"category":"tv","imported_category":null,"recent_priority":0,"older_priority":0},"movies":null}}),
        ),
        (
            "season_search_age on movies-only indexer",
            json!({"name":"Bad4","enabled":true,"priority":1,"seasonSearchMaximumSingleEpisodeAge":5,"settings":{"implementation":"passthepopcorn","endpoint":"http://127.0.0.1:9/p","tv":null,"movies":{"enable_rss":true}}}),
        ),
        (
            "season pack seed goal on movies-only torrent indexer",
            json!({"name":"Bad5","enabled":true,"priority":1,"seedCriteria":{"seasonPackSeedGoal":true,"seasonPackSeedRatio":2.0},"settings":{"implementation":"passthepopcorn","endpoint":"http://127.0.0.1:9/p","tv":null,"movies":{"enable_rss":true}}}),
        ),
    ] {
        let (code, err) = api_json(&api, "POST", "/api/v1/providers", body).await;
        assert_eq!(code, 400, "{label}: {err}");
    }

    server.abort();
}
