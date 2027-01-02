//! Loopback regression coverage for SSRF-safe cross-origin redirects, Brotli decoding,
//! per-provider HTTP timeouts, and Cloudflare challenge diagnostics/health reporting.
use axum::{
    Router,
    extract::{OriginalUri, Path, State},
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
    routing::{get, post},
};
use hrrdarr::{
    api::MediaDomain,
    commands,
    db::Database,
    health,
    providers::{
        self,
        http::{HttpClient, HttpError, HttpRequestBody, MAX_BODY_BYTES},
    },
    v3,
};
use serde_json::{Value, json};
use std::{
    io::Write,
    net::{IpAddr, Ipv4Addr},
    path::PathBuf,
    sync::{
        Arc, Mutex,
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

fn brotli_encode(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    {
        let mut writer = brotli::CompressorWriter::new(&mut out, 4096, 4, 22);
        writer.write_all(bytes).unwrap();
    }
    out
}

async fn serve(router: Router) -> (String, u16, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });
    (format!("http://{addr}"), addr.port(), handle)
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

const TORRENT_METAINFO: &[u8] =
    b"d4:infod6:lengthi1e4:name1:x12:piece lengthi16384e6:pieces20:aaaaaaaaaaaaaaaaaaaaee";
const CAPS_XML: &str = r#"<caps><limits max="100" default="100"/><searching><search available="yes" supportedParams="q"/><tv-search available="yes" supportedParams="q,season,ep"/><movie-search available="yes" supportedParams="q"/></searching><categories><category id="5000"/><category id="2000"/></categories></caps>"#;
const RSS_XML: &str = r#"<rss xmlns:torznab="http://torznab.com/schemas/2015/feed"><channel><item><title>Harbor.S01E01.1080p.WEB-DL</title><guid>guid-br-1</guid><pubDate>Mon, 01 Jan 2024 12:00:00 +0000</pubDate><enclosure url="http://example.test/dl.torrent" length="1073741824" type="application/x-bittorrent"/><torznab:attr name="category" value="5000"/><torznab:attr name="seeders" value="12"/></item></channel></rss>"#;

async fn test_provider(base: &str, id: &str) -> (u16, Value) {
    api_json(
        base,
        "POST",
        &format!("/api/v1/providers/{id}/test"),
        Value::Null,
    )
    .await
}

fn slow_upstream_router() -> Router {
    Router::new()
        .route(
            "/torznab",
            get(|OriginalUri(uri): OriginalUri| async move {
                tokio::time::sleep(Duration::from_millis(1400)).await;
                if uri.query().unwrap_or("").contains("t=caps") {
                    CAPS_XML
                } else {
                    RSS_XML
                }
            }),
        )
        .route(
            "/api/v2/app/webapiVersion",
            get(|| async move {
                tokio::time::sleep(Duration::from_millis(1400)).await;
                "2.8.4"
            }),
        )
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
            get(|| async { axum::Json(json!({ "tv": { "savePath": "/downloads/tv" } })) }),
        )
        .route(
            "/api/v2/torrents/info",
            get(|| async { axum::Json(json!([])) }),
        )
        .route("/api/v2/auth/login", post(|| async { "Ok." }))
}
#[derive(Default)]
struct CdnState {
    seen_headers: Mutex<Vec<Vec<(String, String)>>>,
}

fn redirect_tracker_router(cdn_port: u16, secret_port: u16) -> Router {
    Router::new()
        .route(
            "/ok-cdn",
            get(move || async move {
                (
                    StatusCode::FOUND,
                    [("location", format!("http://cdn.example:{cdn_port}/payload"))],
                )
            }),
        )
        .route(
            "/hop/{n}",
            get(move |Path(n): Path<u8>| async move {
                let target = if n <= 1 {
                    format!("http://cdn.example:{cdn_port}/payload")
                } else {
                    format!("/hop/{}", n - 1)
                };
                (StatusCode::TEMPORARY_REDIRECT, [("location", target)])
            }),
        )
        .route(
            "/ssrf/{kind}",
            get(move |Path(kind): Path<String>| async move {
                let loc = match kind.as_str() {
                    "loopback" => format!("http://127.0.0.1:{secret_port}/secret"),
                    "localhost" => format!("http://localhost:{secret_port}/secret"),
                    "link-local" => "http://169.254.169.254/latest/meta-data".to_owned(),
                    "private-10" => "http://10.0.0.1/internal".to_owned(),
                    "private-172" => "http://172.16.0.1/internal".to_owned(),
                    "private-192" => "http://192.168.1.1/internal".to_owned(),
                    "ipv6-loopback" => format!("http://[::1]:{secret_port}/secret"),
                    "ipv6-link-local" => "http://[fe80::1]/secret".to_owned(),
                    "ipv6-ula" => "http://[fd00::1]/secret".to_owned(),
                    "rebind" => format!("http://rebind.example:{secret_port}/secret"),
                    _ => unreachable!(),
                };
                (StatusCode::FOUND, [("location", loc)])
            }),
        )
        .route(
            "/local-to-public-to-loopback",
            get(move || async move {
                let loc = format!("http://cdn.example:{cdn_port}/bounce-loopback");
                (StatusCode::FOUND, [("location", loc)])
            }),
        )
}

#[tokio::test]
async fn cross_origin_redirects_strip_sensitive_headers_and_enforce_ssrf_guard() {
    let secret_hits = Arc::new(AtomicUsize::new(0));
    let secret_counter = secret_hits.clone();
    let (_, secret_port, secret_server) = serve(Router::new().fallback(move || {
        let counter = secret_counter.clone();
        async move {
            counter.fetch_add(1, Ordering::SeqCst);
            "SECRET_INTERNAL_DATA"
        }
    }))
    .await;

    let cdn_state = Arc::new(CdnState::default());
    let (_, cdn_port, cdn_server) = serve(
        Router::new()
            .route(
                "/payload",
                get(
                    |State(state): State<Arc<CdnState>>, headers: HeaderMap| async move {
                        let pairs = headers
                            .iter()
                            .map(|(k, v)| {
                                (
                                    k.as_str().to_ascii_lowercase(),
                                    v.to_str().unwrap_or("").to_owned(),
                                )
                            })
                            .collect();
                        state.seen_headers.lock().unwrap().push(pairs);
                        (
                            [("content-encoding", "br")],
                            brotli_encode(TORRENT_METAINFO),
                        )
                    },
                ),
            )
            .route(
                "/bounce-loopback",
                get(move || async move {
                    let loc = format!("http://127.0.0.1:{secret_port}/secret");
                    (StatusCode::FOUND, [("location", loc)])
                }),
            )
            .with_state(cdn_state.clone()),
    )
    .await;

    let (_, tracker_port, tracker_server) =
        serve(redirect_tracker_router(cdn_port, secret_port)).await;
    let loopback = IpAddr::V4(Ipv4Addr::LOCALHOST);
    let client = HttpClient::with_test_public_hosts(
        &[
            ("public-tracker.example", loopback),
            ("cdn.example", loopback),
        ],
        &[("rebind.example", loopback)],
    )
    .unwrap();
    let op = client.operation(Uuid::new_v4()).unwrap();
    let tracker_origin = format!("http://public-tracker.example:{tracker_port}");
    let sensitive_headers = vec![
        ("Authorization".into(), "Bearer TOP_SECRET".into()),
        ("Cookie".into(), "sid=TOP_SECRET".into()),
        ("ApiKey".into(), "KEY_SECRET".into()),
        ("X-Api-Key".into(), "XKEY_SECRET".into()),
        ("Origin".into(), tracker_origin.clone()),
        ("Referer".into(), format!("{tracker_origin}/ok-cdn")),
    ];

    for kind in [HttpRequestBody::Read, HttpRequestBody::TorrentDownload] {
        let resp = op
            .request(
                &format!("{tracker_origin}/ok-cdn"),
                &[],
                &sensitive_headers,
                kind,
            )
            .await
            .unwrap();
        assert_eq!(resp.body, TORRENT_METAINFO);
    }

    let recorded = cdn_state.seen_headers.lock().unwrap().clone();
    assert_eq!(recorded.len(), 2);
    for req_headers in &recorded {
        for forbidden in [
            "authorization",
            "cookie",
            "apiuser",
            "apikey",
            "x-api-key",
            "x-fbx-app-auth",
            "x-transmission-session-id",
            "origin",
            "referer",
        ] {
            assert!(
                !req_headers.iter().any(|(k, _)| k == forbidden),
                "sensitive header `{forbidden}` leaked across origin boundary: {req_headers:?}"
            );
        }
    }

    assert_eq!(
        op.get(&format!("{tracker_origin}/hop/5"), &[])
            .await
            .unwrap(),
        TORRENT_METAINFO
    );
    assert_eq!(
        op.get(&format!("{tracker_origin}/hop/6"), &[])
            .await
            .unwrap_err(),
        HttpError::Redirect
    );

    for kind in [
        "loopback",
        "localhost",
        "link-local",
        "private-10",
        "private-172",
        "private-192",
        "ipv6-loopback",
        "ipv6-link-local",
        "ipv6-ula",
        "rebind",
    ] {
        assert_eq!(
            op.get(&format!("{tracker_origin}/ssrf/{kind}"), &[])
                .await
                .unwrap_err(),
            HttpError::Redirect,
            "SSRF redirect `{kind}` must be rejected"
        );
    }

    let chain = format!("http://127.0.0.1:{tracker_port}/local-to-public-to-loopback");
    assert_eq!(op.get(&chain, &[]).await.unwrap_err(), HttpError::Redirect);
    assert_eq!(
        secret_hits.load(Ordering::SeqCst),
        0,
        "internal target must never be contacted"
    );

    tracker_server.abort();
    cdn_server.abort();
    secret_server.abort();
}

#[tokio::test]
async fn brotli_decompression_and_bounds_work_through_indexer_api() {
    let dir = scratch("brotli-indexer");
    let db = Arc::new(Database::open_local(dir.0.join("db")).await.unwrap());
    let mode = Arc::new(AtomicU8::new(0));
    let mode_for_route = mode.clone();
    let (upstream, _, upstream_server) = serve(Router::new().route(
        "/api",
        get(move |OriginalUri(uri): OriginalUri| {
            let mode = mode_for_route.clone();
            async move {
                match mode.load(Ordering::SeqCst) {
                    0 => {
                        let xml = if uri.query().unwrap_or("").contains("t=caps") {
                            CAPS_XML
                        } else {
                            RSS_XML
                        };
                        (
                            [
                                ("content-type", "application/xml"),
                                ("content-encoding", "br"),
                            ],
                            brotli_encode(xml.as_bytes()),
                        )
                            .into_response()
                    }
                    1 => (
                        [("content-encoding", "br")],
                        brotli_encode(&vec![b'x'; MAX_BODY_BYTES * 9]),
                    )
                        .into_response(),
                    _ => ([("content-encoding", "br")], b"corrupt-brotli".to_vec()).into_response(),
                }
            }
        }),
    ))
    .await;

    let (router, _) = providers::router_with_refresh(db, None);
    let (api_base, _, api_server) = serve(router).await;

    let (code, created) = api_json(
        &api_base,
        "POST",
        "/api/v1/providers",
        json!({
            "name": "Brotli Torznab",
            "enabled": true,
            "priority": 1,
            "settings": {
                "implementation": "torznab",
                "endpoint": format!("{upstream}/api"),
                "tv": { "categories": [5000], "anime_categories": [] },
                "movies": { "categories": [2000] }
            }
        }),
    )
    .await;
    assert_eq!(code, 201, "{created}");
    let id = created["id"].as_str().unwrap();

    // Valid Brotli caps + RSS test and search both succeed.
    let (code, test_resp) = test_provider(&api_base, id).await;
    assert_eq!(code, 200, "{test_resp}");
    let (code, search_resp) = api_json(
        &api_base,
        "POST",
        &format!("/api/v1/providers/{id}/search"),
        json!({ "kind": "rss", "media_type": "tv", "offset": 0, "query_index": 0, "limit": 10 }),
    )
    .await;
    assert_eq!(code, 200, "{search_resp}");
    assert_eq!(search_resp["page"]["items"].as_array().unwrap().len(), 1);
    assert_eq!(
        search_resp["page"]["items"][0]["title"],
        "Harbor.S01E01.1080p.WEB-DL"
    );

    // Oversized Brotli decompression bomb is bounded and rejected with response_too_large.
    mode.store(1, Ordering::SeqCst);
    let (code, err) = test_provider(&api_base, id).await;
    assert_eq!(code, 502, "{err}");
    assert_eq!(err["error"]["code"], "response_too_large");

    // Corrupted Brotli payload is rejected with invalid_response.
    mode.store(2, Ordering::SeqCst);
    let (code, err) = test_provider(&api_base, id).await;
    assert_eq!(code, 502, "{err}");
    assert_eq!(err["error"]["code"], "invalid_response");

    api_server.abort();
    upstream_server.abort();
}

#[tokio::test]
async fn per_provider_http_timeout_applies_to_indexers_and_download_clients() {
    let dir = scratch("provider-timeouts");
    let db = Arc::new(Database::open_local(dir.0.join("db")).await.unwrap());
    let (upstream, _, upstream_server) = serve(slow_upstream_router()).await;

    let (router, _) = providers::router_with_refresh(db, None);
    let (api_base, _, api_server) = serve(router).await;

    // Out-of-range timeouts (0 and 301) are rejected.
    for bad_timeout in [0, 301] {
        let (code, err) = api_json(
            &api_base,
            "POST",
            "/api/v1/providers",
            json!({
                "name": "Bad timeout", "enabled": true, "priority": 1,
                "http_timeout_seconds": bad_timeout,
                "settings": {
                    "implementation": "torznab", "endpoint": format!("{upstream}/torznab"),
                    "tv": { "categories": [5000], "anime_categories": [] }, "movies": null
                }
            }),
        )
        .await;
        assert_eq!(code, 400, "{err}");
    }

    // Both an indexer and a download client respect their configured 1s timeout, 4s override,
    // omission-preserving PUT/draft updates, and explicit null reset.
    let cases = [
        (
            "Slow Indexer",
            json!({
                "implementation": "torznab", "endpoint": format!("{upstream}/torznab"),
                "tv": { "categories": [5000], "anime_categories": [] }, "movies": null
            }),
        ),
        (
            "Slow qBit",
            json!({
                "implementation": "qbittorrent", "endpoint": upstream,
                "tv": { "category": "tv", "imported_category": null, "recent_priority": 0, "older_priority": 0 },
                "movies": null
            }),
        ),
    ];

    for (name, settings) in cases {
        let (code, created) = api_json(
            &api_base, "POST", "/api/v1/providers",
            json!({ "name": name, "enabled": true, "priority": 1, "http_timeout_seconds": 1, "settings": settings }),
        )
        .await;
        assert_eq!(code, 201, "{created}");
        assert_eq!(created["http_timeout_seconds"], 1);
        let id = created["id"].as_str().unwrap();

        let (code, timed_out) = test_provider(&api_base, id).await;
        assert_eq!(code, 504, "{name}: {timed_out}");
        assert_eq!(timed_out["error"]["code"], "timeout");

        // Draft tests referencing a saved provider with http_timeout_seconds omitted inherit
        // the saved 1s timeout rather than falling back to the 10s default.
        let (code, draft_timed_out) = api_json(
            &api_base,
            "POST",
            "/api/v1/providers/test-draft",
            json!({
                "source": { "id": id, "revision": created["revision"] },
                "config": { "name": name, "enabled": true, "priority": 1, "settings": settings }
            }),
        )
        .await;
        assert_eq!(code, 504, "{name} draft timeout: {draft_timed_out}");
        assert_eq!(draft_timed_out["error"]["code"], "timeout");

        let (code, updated) = api_json(
            &api_base, "PUT", &format!("/api/v1/providers/{id}"),
            json!({ "revision": created["revision"], "name": name, "enabled": true, "priority": 1, "http_timeout_seconds": 4, "settings": settings }),
        )
        .await;
        assert_eq!(code, 200, "{updated}");
        assert_eq!(updated["http_timeout_seconds"], 4);

        let (code, ok) = test_provider(&api_base, id).await;
        assert_eq!(code, 200, "{name}: {ok}");

        // Omitting http_timeout_seconds on PUT (as ProviderPanel.svelte does) and on
        // draft test preserves the saved 4s timeout; explicit null clears it back to default.
        let (code, preserved) = api_json(
            &api_base, "PUT", &format!("/api/v1/providers/{id}"),
            json!({ "revision": updated["revision"], "name": format!("{name} Renamed"), "enabled": true, "priority": 2, "settings": settings }),
        )
        .await;
        assert_eq!(code, 200, "{preserved}");
        assert_eq!(preserved["http_timeout_seconds"], 4);

        let (code, draft_ok) = api_json(
            &api_base, "POST", "/api/v1/providers/test-draft",
            json!({
                "source": { "id": id, "revision": preserved["revision"] },
                "config": { "name": format!("{name} Renamed"), "enabled": true, "priority": 2, "settings": settings }
            }),
        )
        .await;
        assert_eq!(code, 200, "{name} draft: {draft_ok}");

        let (code, cleared) = api_json(
            &api_base, "PUT", &format!("/api/v1/providers/{id}"),
            json!({ "revision": preserved["revision"], "name": format!("{name} Renamed"), "enabled": true, "priority": 2, "http_timeout_seconds": null, "settings": settings }),
        )
        .await;
        assert_eq!(code, 200, "{cleared}");
        assert!(
            cleared
                .get("http_timeout_seconds")
                .is_none_or(Value::is_null)
        );
    }

    api_server.abort();
    upstream_server.abort();
}

fn cloudflare_router(mode: Arc<AtomicU8>) -> Router {
    Router::new().route(
        "/api",
        get(move |OriginalUri(uri): OriginalUri| {
            let mode = mode.clone();
            async move {
                match mode.load(Ordering::SeqCst) {
                    1 => (
                        StatusCode::FORBIDDEN,
                        [("cf-mitigated", "challenge"), ("server", "cloudflare")],
                        "CF_SECRET_SENTINEL",
                    )
                        .into_response(),
                    2 => (
                        StatusCode::SERVICE_UNAVAILABLE,
                        [
                            ("server", "cloudflare"),
                            ("cf-ray", "8abc1234-ORD"),
                            ("content-encoding", "br"),
                        ],
                        brotli_encode(
                            b"<html><head><title>Just a moment...</title></head><body><script src=\"/cdn-cgi/challenge-platform/h/b/orchestrate\"></script>CF_SECRET_SENTINEL</body></html>",
                        ),
                    )
                        .into_response(),
                    3 => (
                        StatusCode::FORBIDDEN,
                        [("server", "cloudflare")],
                        "<html><body>window.__cf_chl_opt = {}; CF_SECRET_SENTINEL</body></html>",
                    )
                        .into_response(),
                    _ => {
                        let xml = if uri.query().unwrap_or("").contains("t=caps") {
                            CAPS_XML
                        } else {
                            RSS_XML
                        };
                        ([("content-type", "application/xml")], xml).into_response()
                    }
                }
            }
        }),
    )
}

async fn run_health_check(base: &str) {
    for _ in 0..80 {
        let (code, body) = api_json(
            base,
            "POST",
            "/api/v1/health/commands",
            json!({ "scope": "all", "priority": "high" }),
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

async fn assert_cf_health_source(api_base: &str, source: &str) {
    for mount in ["sonarr", "radarr"] {
        let (code, issues) = api_json(
            api_base,
            "GET",
            &format!("/{mount}/api/v3/health"),
            Value::Null,
        )
        .await;
        assert_eq!(code, 200, "{mount}: {issues}");
        let entry = issues
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["source"] == source)
            .unwrap_or_else(|| panic!("expected {source} in {mount}: {issues}"));
        let msg = entry["message"].as_str().unwrap();
        assert!(
            msg.contains("Cloudflare challenge detected") && msg.contains("CF Fronted Indexer"),
            "{mount} {source} message missing Cloudflare diagnostic: {msg}"
        );
    }
}

#[tokio::test]
async fn cloudflare_challenges_classify_in_diagnostics_and_both_domain_health_reports() {
    let dir = scratch("cloudflare-health");
    let db = Arc::new(Database::open_local(dir.0.join("db")).await.unwrap());
    let mode = Arc::new(AtomicU8::new(1));
    let (upstream, _, upstream_server) = serve(cloudflare_router(mode.clone())).await;

    let (provider_router, refresh_client) = providers::router_with_refresh(db.clone(), None);
    let app = provider_router
        .merge(health::router(db.clone()))
        .nest("/sonarr", v3::router(db.clone(), MediaDomain::Tv))
        .nest("/radarr", v3::router(db.clone(), MediaDomain::Movies));
    let (api_base, _, api_server) = serve(app).await;
    let runtime = commands::start(db.clone(), refresh_client).await.unwrap();

    let (code, created) = api_json(
        &api_base,
        "POST",
        "/api/v1/providers",
        json!({
            "name": "CF Fronted Indexer",
            "enabled": true,
            "priority": 1,
            "settings": {
                "implementation": "torznab",
                "endpoint": format!("{upstream}/api"),
                "tv": { "categories": [5000], "anime_categories": [] },
                "movies": { "categories": [2000] }
            }
        }),
    )
    .await;
    assert_eq!(code, 201, "{created}");
    let id = created["id"].as_str().unwrap();

    // All three Cloudflare challenge shapes (cf-mitigated 403, Brotli 503 challenge page,
    // and 403 __cf_chl_opt page) classify as `cloudflare_challenge` without leaking bodies.
    for cf_mode in [1u8, 2, 3] {
        mode.store(cf_mode, Ordering::SeqCst);
        let (code, err) = api_json(
            &api_base,
            "POST",
            &format!("/api/v1/providers/{id}/test"),
            Value::Null,
        )
        .await;
        assert_eq!(code, 502, "mode {cf_mode}: {err}");
        assert_eq!(
            err["error"]["code"], "cloudflare_challenge",
            "mode {cf_mode}"
        );
        assert!(!err.to_string().contains("CF_SECRET_SENTINEL"));

        let (code, detail) = api_json(
            &api_base,
            "GET",
            &format!("/api/v1/providers/{id}"),
            Value::Null,
        )
        .await;
        assert_eq!(code, 200);
        assert_eq!(detail["last_test"]["error_code"], "cloudflare_challenge");
    }

    run_health_check(&api_base).await;
    assert_cf_health_source(&api_base, "IndexerStatusCheck").await;

    // Persistent failure (>= 6h) surfaces Cloudflare diagnostic on IndexerLongTermStatusCheck.
    let conn = db.connect().await.unwrap();
    conn.execute(
        "UPDATE indexer_status SET initial_failure_at=last_failure_at-22000 WHERE provider_id=?",
        [id],
    )
    .await
    .unwrap();
    run_health_check(&api_base).await;
    assert_cf_health_source(&api_base, "IndexerLongTermStatusCheck").await;

    // Recovery clears backoff and both Cloudflare health checks.
    mode.store(4, Ordering::SeqCst);
    let (code, ok) = api_json(
        &api_base,
        "POST",
        &format!("/api/v1/providers/{id}/test"),
        Value::Null,
    )
    .await;
    assert_eq!(code, 200, "{ok}");
    run_health_check(&api_base).await;
    for mount in ["sonarr", "radarr"] {
        let (code, issues) = api_json(
            &api_base,
            "GET",
            &format!("/{mount}/api/v3/health"),
            Value::Null,
        )
        .await;
        assert_eq!(code, 200);
        assert!(
            !issues.as_array().unwrap().iter().any(|row| {
                matches!(
                    row["source"].as_str(),
                    Some("IndexerStatusCheck" | "IndexerLongTermStatusCheck")
                )
            }),
            "{mount} should clear indexer health after recovery: {issues}"
        );
    }

    runtime.shutdown().await;
    api_server.abort();
    upstream_server.abort();
}
