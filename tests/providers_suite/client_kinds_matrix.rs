//! The public draft and saved routes must exercise the same client without sharing observations.
use super::provider_draft_api::{Sandbox, create, draft, request, serve};
use axum::{
    Json, Router,
    body::Bytes,
    extract::State,
    http::{HeaderMap, Method, StatusCode, Uri},
    response::{IntoResponse, Response},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use hrrdarr::{db::Database, providers::CredentialKey};
use serde_json::{Value, json};
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
};

const PRIVATE: &str = "PRIVATE_MATRIX_SECRET";
const DRAFT: &str = "/api/v1/providers/test-draft";

#[derive(Default)]
struct Remote {
    denied: AtomicBool,
    obsolete: AtomicBool,
    calls: AtomicUsize,
}

async fn reply(
    State(remote): State<Arc<Remote>>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    remote.calls.fetch_add(1, Ordering::SeqCst);
    let old = remote.obsolete.load(Ordering::SeqCst);
    let path = uri.path();
    if path.starts_with("/tribler/") {
        assert_eq!(headers["x-api-key"], PRIVATE);
    } else if path.starts_with("/freebox/") {
        assert!(!headers.contains_key("authorization"));
        if !matches!(path, "/freebox/login" | "/freebox/login/session") {
            assert_eq!(headers["x-fbx-app-auth"], "PRIVATE_SESSION");
        }
    } else {
        assert_eq!(
            headers["authorization"],
            format!("Basic {}", STANDARD.encode(format!("operator:{PRIVATE}")))
        );
    }
    if remote.denied.load(Ordering::SeqCst) {
        return (StatusCode::UNAUTHORIZED, format!("PRIVATE_REPLY {PRIVATE}")).into_response();
    }
    let result = match (method, path) {
        (Method::GET, "/tribler/api/settings") => {
            json!({"settings":{"libtorrent":{"download_defaults":{"saveas":"/output"}}}})
        }
        (Method::GET, "/tribler/api/downloads") => json!({"downloads":[]}),
        (Method::GET, "/rqbit/") => json!({"version":if old { "7.9.9" } else { "8.0.0" }}),
        (Method::GET, "/rqbit/torrents") => json!({"torrents":[]}),
        (Method::POST, "/hadouken/api") => {
            let rpc: Value = serde_json::from_slice(&body).unwrap();
            let result = match rpc["method"].as_str().unwrap() {
                "core.getSystemInfo" => {
                    json!({"versions":{"hadouken":if old { "5.0.9" } else { "5.1.0" }}})
                }
                "webui.getSettings" => json!({"bittorrent.defaultSavePath":"/output"}),
                "webui.list" => json!({"torrents":[]}),
                other => panic!("unexpected Hadouken probe: {other}"),
            };
            json!({"id":rpc["id"],"jsonrpc":"2.0","result":result})
        }
        (Method::POST, "/vuze/rpc") => {
            let rpc: Value = serde_json::from_slice(&body).unwrap();
            let args = match rpc["method"].as_str().unwrap() {
                "session-get" => {
                    json!({"rpc-version":if old { 13 } else { 14 },"download-dir":"/output"})
                }
                "torrent-get" => json!({"torrents":[]}),
                other => panic!("unexpected Vuze probe: {other}"),
            };
            json!({"tag":rpc["tag"],"arguments":args,"result":"success"})
        }
        (Method::GET, "/freebox/login") if headers.contains_key("x-fbx-app-auth") => {
            assert_eq!(headers["x-fbx-app-auth"], "PRIVATE_SESSION");
            json!({"success":true,"result":{"logged_in":true}})
        }
        (Method::GET, "/freebox/login") => {
            json!({"success":true,"result":{"challenge":"loopback"}})
        }
        (Method::POST, "/freebox/login/session") => {
            let login: Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(login["app_id"], "fixture.app");
            assert_eq!(
                login["password"],
                "00faac35fc4ea3bbe0696200847717014bd3d97d"
            );
            json!({"success":true,"result":{"session_token":"PRIVATE_SESSION","permissions":{"downloader":true}}})
        }
        (Method::GET, "/freebox/downloads/config/") => {
            json!({"success":true,"result":{"download_dir":STANDARD.encode("/output")}})
        }
        (Method::GET, "/freebox/downloads/") => json!({"success":true,"result":[]}),
        (Method::POST, "/freebox/login/logout/") => json!({"success":true,"result":true}),
        other => panic!("unexpected probe: {other:?}"),
    };
    Json(result).into_response()
}

fn configuration(kind: &str, origin: &str, root: &Path) -> Value {
    let mut settings = json!({"implementation":kind,"endpoint":format!("{origin}/{kind}"),
        "tv":{"category":"series"},"movies":{"category":"films"}});
    let mut credentials =
        json!({"kind":"username_password","username":"operator","password":PRIVATE});
    match kind {
        "torrentblackhole" => {
            settings.as_object_mut().unwrap().remove("endpoint");
            settings["handoff_folder"] = json!(root.join("in"));
            settings["watch_folder"] = json!(root.join("out"));
            settings["save_magnet_files"] = json!(true);
            credentials = Value::Null;
        }
        "freebox" => {
            credentials = json!({"kind":"username_password","username":"fixture.app","password":"fixture-only"});
        }
        "rqbit" => settings["download_root"] = json!("/output"),
        "vuze" => {
            settings["tv"] = json!({"placement":{"strategy":"category","category":"series"}});
            settings["movies"] = json!({"placement":{"strategy":"directory","directory":"/films"}});
        }
        "tribler" => {
            settings["movies"] = Value::Null;
            credentials = json!({"kind":"api_key","api_key":PRIVATE});
        }
        "hadouken" => {}
        other => panic!("unknown matrix case: {other}"),
    }
    json!({"name":kind,"priority":1,"enabled":false,"settings":settings,"credentials":credentials})
}

fn redacted(body: &Value) {
    let text = body.to_string();
    for secret in ["PRIVATE_", "fixture-only", "fixture.app"] {
        assert!(
            !text.contains(secret),
            "provider response exposed private data"
        );
    }
}

#[tokio::test]
async fn draft_and_saved_probes_enforce_scope_auth_version_and_redaction() {
    let scratch = Sandbox::new();
    for base in ["in", "out"] {
        for folder in ["series", "films"] {
            let path = scratch.0.join(base).join(folder);
            fs::create_dir_all(&path).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
        }
    }
    let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
    let key = Arc::new(CredentialKey::from_hex(&"29".repeat(32)).unwrap());
    let (address, api) = serve(db, Some(key)).await;
    let state = Arc::new(Remote::default());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let router = Router::new().fallback(reply).with_state(state.clone());
    let upstream = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });

    for kind in [
        "torrentblackhole",
        "freebox",
        "hadouken",
        "rqbit",
        "vuze",
        "tribler",
    ] {
        let config = configuration(kind, &origin, &scratch.0);
        let local = kind == "torrentblackhole";
        let mut invalid = config.clone();
        invalid["credentials"] = if kind == "tribler" {
            json!({"kind":"username_password","username":"operator","password":PRIVATE})
        } else {
            json!({"kind":"api_key","api_key":PRIVATE})
        };
        let mut rejected = vec![invalid];
        if kind == "tribler" {
            for tv in [Value::Null, json!({"category":"series"})] {
                let mut movie = config.clone();
                movie["settings"]["tv"] = tv;
                movie["settings"]["movies"] = json!({"category":"films"});
                rejected.push(movie);
            }
        }
        let calls = state.calls.load(Ordering::SeqCst);
        for invalid in rejected {
            for (path, input) in [
                (DRAFT, draft(invalid.clone(), None)),
                ("/api/v1/providers", invalid),
            ] {
                let (code, error) = request(address, "POST", path, &input.to_string()).await;
                redacted(&error);
                assert_eq!(code, 400, "{kind} {error}");
            }
        }
        assert_eq!(state.calls.load(Ordering::SeqCst), calls);
        let proposal = draft(config.clone(), None).to_string();
        if matches!(kind, "hadouken" | "rqbit" | "vuze") {
            state.obsolete.store(true, Ordering::SeqCst);
            let (code, error) = request(address, "POST", DRAFT, &proposal).await;
            redacted(&error);
            assert_eq!(code, 422, "{kind} {error}");
            assert_eq!(error["error"]["code"], "unsupported");
            state.obsolete.store(false, Ordering::SeqCst);
        }
        let (code, first) = request(address, "POST", DRAFT, &proposal).await;
        redacted(&first);
        assert_eq!(code, 200, "{kind} {first}");
        let domains = if kind == "tribler" {
            json!(["tv"])
        } else {
            json!(["tv", "movies"])
        };
        assert_eq!(first["result"]["domains"], domains);
        match kind {
            "torrentblackhole" => assert_eq!(first["result"]["read_only"], true),
            "vuze" => {
                assert_eq!(first["result"]["rpc_version"], 14);
                assert_eq!(first["result"]["labels_supported"], false);
            }
            "rqbit" => assert_eq!(first["result"]["client_version"], "8.0.0"),
            "hadouken" => assert_eq!(first["result"]["client_version"], "5.1.0"),
            _ => {}
        }
        let saved = create(address, &config).await;
        redacted(&saved);
        assert_eq!(saved["enabled"], false);
        assert_eq!(saved["has_credentials"], !local);
        assert_eq!(saved["test_status"], "never_tested");
        assert_eq!(saved["test_supported"], true);
        let path = format!("/api/v1/providers/{}", saved["id"].as_str().unwrap());
        let test = format!("{path}/test");
        let mut retained = config;
        retained.as_object_mut().unwrap().remove("credentials");
        let mut activate = retained.clone();
        activate["revision"] = saved["revision"].clone();
        activate["enabled"] = json!(true);
        let (code, saved) = request(address, "PUT", &path, &activate.to_string()).await;
        redacted(&saved);
        assert_eq!(code, 200, "{kind} {saved}");
        assert_eq!(saved["enabled"], true);
        assert_eq!(saved["has_credentials"], !local);
        assert_eq!(saved["test_status"], "never_tested");
        let (code, result) = request(address, "POST", &test, "").await;
        redacted(&result);
        assert_eq!(code, 200, "{kind} {result}");
        assert_eq!(result["provider_id"], saved["id"]);
        assert_eq!(result["revision"], saved["revision"]);
        assert_eq!(result["result"], first["result"]);

        if local {
            fs::remove_dir(scratch.0.join("out/films")).unwrap();
        } else {
            let mut redirected = retained.clone();
            redirected["settings"]["endpoint"] = json!(format!("{origin}/other"));
            let (code, error) = request(
                address,
                "POST",
                DRAFT,
                &draft(redirected, Some(&saved)).to_string(),
            )
            .await;
            assert_eq!(code, 422, "{kind} {error}");
            assert_eq!(error["error"]["code"], "provider_credential_binding");
            state.denied.store(true, Ordering::SeqCst);
        }
        let previous = request(address, "GET", &path, "").await.1;
        assert_eq!(previous["test_status"], "success");
        let bound = draft(retained, Some(&saved)).to_string();
        for (route, body) in [(DRAFT, bound.as_str()), (test.as_str(), "")] {
            let (code, error) = request(address, "POST", route, body).await;
            redacted(&error);
            assert_eq!(code, 502, "{kind} {error}");
            assert!(!error.to_string().contains(scratch.0.to_str().unwrap()));
            assert_eq!(
                error["error"]["code"],
                if local {
                    "watch_category_missing"
                } else {
                    "authentication"
                }
            );
            let observed = request(address, "GET", &path, "").await.1;
            redacted(&observed);
            if route == DRAFT {
                assert_eq!(observed, previous);
            } else {
                assert_eq!(observed["test_status"], "failure");
                assert_eq!(
                    observed["last_test"]["error_code"],
                    if local {
                        "transport_error"
                    } else {
                        "authentication"
                    }
                );
                assert_eq!(observed["enabled"], true);
            }
        }
        state.denied.store(false, Ordering::SeqCst);
        if local {
            assert!(!scratch.0.join("out/films").exists());
            assert_eq!(
                fs::read_dir(scratch.0.join("in/series")).unwrap().count(),
                0
            );
        }
    }
    let (_, page) = request(address, "GET", "/api/v1/providers", "").await;
    assert_eq!(page["total"], 6, "draft tests never create providers");
    redacted(&page);
    // Both count and page contents must apply kind before LIMIT/OFFSET.
    let (code, clients) = request(
        address,
        "GET",
        "/api/v1/providers?kind=download_client&limit=2&offset=4",
        "",
    )
    .await;
    assert_eq!(code, 200);
    assert_eq!(clients["total"], 6);
    assert_eq!(clients["items"].as_array().unwrap().len(), 2);
    let (code, indexers) = request(address, "GET", "/api/v1/providers?kind=indexer", "").await;
    assert_eq!(code, 200);
    assert_eq!(indexers["total"], 0);
    assert_eq!(indexers["items"], json!([]));
    let (code, movies) = request(
        address,
        "GET",
        "/api/v1/providers?media_type=movies&enabled_clients=true",
        "",
    )
    .await;
    assert_eq!(code, 200);
    assert_eq!(movies["total"], 5);
    assert!(movies["items"].as_array().unwrap().iter().all(|item| {
        item["settings"]["implementation"] != "tribler" && !item["settings"]["movies"].is_null()
    }));
    api.abort();
    upstream.abort();
}
