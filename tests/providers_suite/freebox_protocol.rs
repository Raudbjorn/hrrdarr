//! Synthetic Freebox OS app and scoped tasks. No LAN client or real credential.
#[path = "../support/paired_rss_seed.rs"]
mod paired_rss_seed;
use super::provider_draft_api::Sandbox as Scratch;

use axum::{
    Json, Router,
    body::Bytes,
    http::{HeaderMap, Method, Uri},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use hrrdarr::{
    api::MediaDomain,
    commands,
    db::{Database, MediaTarget},
    providers::{
        self, Credentials, ProviderSettings,
        http::{HttpClient, HttpError},
        label_client::{
            control, details, prepare, reconcile, refresh_pages, submit, test_connection,
        },
        qbittorrent::{
            AddOutcome, AddSource, Control, DownloadStatus, QbitError, QbitOptions, Reconciliation,
        },
    },
};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::sync::Notify;
use uuid::Uuid;

const TV: &str = "0123456789abcdef0123456789abcdef01234567";
const MOVIE: &str = "1ef7768333d544e12c80ceca76c05b9fe7334f90";
const META: &[u8] =
    b"d4:infod6:lengthi1e4:name1:x12:piece lengthi16384e6:pieces20:12345678901234567890ee";
#[derive(Default)]
struct Fixture {
    tasks: Vec<Value>,
    adds: usize,
    patches: Vec<Value>,
    deletes: Vec<String>,
    logouts: usize,
    lose_reply: bool,
    interrupt: Option<Arc<Notify>>,
    hold_add: Option<Arc<Notify>>,
    session: Option<Value>,
    login: Option<Value>,
    download_requests: usize,
    receipt_id: Option<u64>,
    ignore_patch: bool,
    reject_priority: bool,
    sources: BTreeMap<u64, PathBuf>,
}

struct Server(tokio::task::JoinHandle<()>);
impl Drop for Server {
    fn drop(&mut self) {
        self.0.abort();
    }
}
async fn serve(router: Router) -> (String, Server) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    (base, Server(server))
}
fn credentials() -> Credentials {
    Credentials::UsernamePassword {
        username: "fixture.app".into(),
        password: "fixture-only".into(),
    }
}
fn config(endpoint: &str) -> ProviderSettings {
    serde_json::from_value(json!({
        "implementation":"freebox","endpoint":endpoint,
        "tv":{"category":"tv","recent_priority":"first","add_paused":true},
        "movies":{"category":"movies"}
    }))
    .unwrap()
}
fn task(id: u64, hash: &str, directory: &str) -> Value {
    json!({"id":id,"type":"bt","info_hash":hash,"download_dir":STANDARD.encode(directory),
        "status":"downloading","name":"fixture-only test-session fixture.app","size":100,
        "rx_pct":5000,"queue_pos":4,"stop_ratio":0})
}
impl Fixture {
    fn respond(&mut self, method: Method, path: &str, headers: &HeaderMap, body: &[u8]) -> Value {
        let authenticated = headers.contains_key("x-fbx-app-auth");
        if authenticated {
            assert_eq!(headers["x-fbx-app-auth"], "test-session");
        } else {
            assert!(matches!(path, "login" | "login/session"));
        }
        assert!(!headers.contains_key("authorization"));
        if path.starts_with("downloads/") {
            self.download_requests += 1;
        }
        let result = match (method, path) {
            (Method::GET, "login") if !authenticated => {
                json!({"challenge":"loopback","logged_in":false})
            }
            (Method::GET, "login") => self
                .login
                .clone()
                .unwrap_or_else(|| json!({"logged_in":true,"app_id":"fixture.app"})),
            (Method::POST, "login/session") => {
                assert!(!authenticated);
                // Test vector independent of the production HMAC implementation.
                assert_eq!(
                    serde_json::from_slice::<Value>(body).unwrap(),
                    json!({"app_id":"fixture.app","password":"00faac35fc4ea3bbe0696200847717014bd3d97d"})
                );
                if let Some(response) = &self.session {
                    return response.clone();
                }
                json!({"session_token":"test-session","permissions":{"downloader":true}})
            }
            (Method::POST, "login/logout/") => {
                self.logouts += 1;
                json!(true)
            }
            (Method::GET, "downloads/config/") => {
                json!({"download_dir":STANDARD.encode("/disk/downloads/")})
            }
            (Method::GET, "downloads/") => json!(self.tasks),
            (Method::POST, "downloads/add") => {
                let (id, hash, directory) = if headers["content-type"]
                    .to_str()
                    .unwrap()
                    .starts_with("multipart/")
                {
                    let data = std::str::from_utf8(body).unwrap();
                    assert!(
                        data.contains("name=\"download_file\"")
                            && data.contains(std::str::from_utf8(META).unwrap())
                    );
                    assert!(data.contains(&STANDARD.encode("/disk/downloads/movies")));
                    (11, MOVIE, "/disk/downloads/movies")
                } else {
                    let fields = url::form_urlencoded::parse(body)
                        .into_owned()
                        .collect::<BTreeMap<_, _>>();
                    let tv = fields["download_url"] == format!("magnet:?xt=urn:btih:{TV}");
                    let torrent = if tv {
                        (10, TV, "/disk/downloads/tv")
                    } else {
                        assert_eq!(
                            fields["download_url"],
                            format!("magnet:?xt=urn:btih:{MOVIE}")
                        );
                        (11, MOVIE, "/disk/downloads/movies")
                    };
                    assert_eq!(fields["download_dir"], STANDARD.encode(torrent.2));
                    torrent
                };
                self.tasks.push(task(id, hash, directory));
                if let Some(source) = self.sources.get(&id) {
                    fs::write(source, [id as u8; 100]).unwrap();
                }
                self.adds += 1;
                if self.lose_reply {
                    return Value::Null;
                }
                json!({"id":self.receipt_id.unwrap_or(id)})
            }
            (Method::PUT, "downloads/10" | "downloads/11") => {
                let id = if path == "downloads/10" { 10 } else { 11 };
                let patch = serde_json::from_slice::<Value>(body).unwrap();
                self.patches.push(patch.clone());
                if self.reject_priority && patch.get("queue_pos").is_some() {
                    return json!({"success":false,"error_code":"invalid_priority"});
                }
                if !self.ignore_patch {
                    let row = self.tasks.iter_mut().find(|r| r["id"] == id).unwrap();
                    for key in ["status", "queue_pos", "stop_ratio"] {
                        if let Some(value) = patch.get(key) {
                            row[key] = value.clone();
                        }
                    }
                }
                json!(true)
            }
            (Method::GET, "downloads/11/files") => json!([
                {"filepath":STANDARD.encode("Harbor.2020.1080p.WEB-DL.mkv"),"priority":"normal","size":100,"rx":100}
            ]),
            (Method::DELETE, "downloads/11" | "downloads/10/erase") => {
                let id = if path.ends_with("erase") { 10 } else { 11 };
                self.tasks.retain(|t| t["id"] != id);
                self.deletes.push(path.to_owned());
                if path.ends_with("/erase") {
                    fs::remove_file(&self.sources[&id]).unwrap();
                }
                json!(true)
            }
            unexpected => panic!("unexpected Freebox request {unexpected:?}"),
        };
        json!({"success":true,"result":result})
    }
}
async fn freebox() -> (String, Arc<Mutex<Fixture>>, Server) {
    let state = Arc::new(Mutex::new(Fixture::default()));
    let shared = state.clone();
    let router = Router::new().fallback(
        move |method: Method, uri: Uri, headers: HeaderMap, body: Bytes| {
            let shared = shared.clone();
            async move {
                let path = uri.path().strip_prefix("/api/v1/").unwrap();
                let (response, stop) = {
                    let mut s = shared.lock().unwrap();
                    let stop = match path {
                        "downloads/" if !s.tasks.is_empty() => s.interrupt.take(),
                        "downloads/add" => s.hold_add.take(),
                        _ => None,
                    };
                    (s.respond(method, path, &headers, &body), stop)
                };
                if let Some(signal) = stop {
                    signal.notify_one();
                    // The peer has accepted the request; the caller never sees the reply.
                    std::future::pending::<()>().await;
                }
                Json(response)
            }
        },
    );
    let (base, server) = serve(router).await;
    (format!("{base}/api/v1"), state, server)
}

#[tokio::test]
async fn freebox_rejects_unauthorized_and_wrong_app_sessions_before_download_access() {
    let (endpoint, state, _server) = freebox().await;
    let config = config(&endpoint);
    let credentials = credentials();
    let auth = Some(&credentials);
    let client = HttpClient::new().unwrap();
    let op = || client.operation(Uuid::new_v4()).unwrap();
    let denied = QbitError::Http(HttpError::Authentication);
    for response in [
        json!({"success":false,"error_code":"pending_token","msg":"fixture-only"}),
        json!({"success":true,"result":{"session_token":"test-session"}}),
        json!({"success":true,"result":{"session_token":"test-session","permissions":{"downloader":false}}}),
        json!({"success":true,"result":{"session_token":"test-session","permissions":{"downloader":"true"}}}),
        json!({"success":true,"result":{"session_token":"test-session","app_id":"other","permissions":{"downloader":true}}}),
        json!({"success":true,"result":{"session_token":"test-session","logged_in":false,"permissions":{"downloader":true}}}),
    ] {
        state.lock().unwrap().session = Some(response);
        let prepared = prepare(
            &op(),
            &config,
            MediaTarget::Movie(1),
            AddSource::Magnet(format!("magnet:?xt=urn:btih:{MOVIE}")),
            false,
            Default::default(),
        )
        .await
        .unwrap();
        assert_eq!(submit(&op(), &config, auth, prepared).await, Err(denied));
    }
    state.lock().unwrap().session = None;
    for login in [
        json!({"logged_in":false}),
        json!({"logged_in":true,"app_id":"another.app"}),
        json!({"logged_in":true,"permissions":{"downloader":false}}),
    ] {
        state.lock().unwrap().login = Some(login);
        assert_eq!(
            test_connection(&op(), &config, auth)
                .await
                .unwrap_err()
                .error,
            denied
        );
        assert_eq!(
            control(
                &op(),
                &config,
                auth,
                &MediaTarget::Movie(1),
                MOVIE,
                Control::Remove {
                    delete_files: false
                }
            )
            .await,
            Err(denied)
        );
    }
    state.lock().unwrap().session =
        Some(json!({"success":false,"error_code":"invalid_api_version"}));
    assert_eq!(
        test_connection(&op(), &config, auth)
            .await
            .unwrap_err()
            .error,
        QbitError::UnsupportedVersion
    );
    let s = state.lock().unwrap();
    assert_eq!((s.download_requests, s.logouts), (0, 0));
}

#[tokio::test]
async fn freebox_requires_seed_ratio_readback_and_refuses_unsupported_timers() {
    let (endpoint, state, _server) = freebox().await;
    let config = config(&endpoint);
    let client = HttpClient::new().unwrap();
    let op = || client.operation(Uuid::new_v4()).unwrap();
    let prepare_movie = async |options| {
        prepare(
            &op(),
            &config,
            MediaTarget::Movie(1),
            AddSource::Magnet(format!("magnet:?xt=urn:btih:{MOVIE}")),
            false,
            options,
        )
        .await
    };
    for options in [
        QbitOptions {
            seeding_minutes: Some(20),
            ..Default::default()
        },
        QbitOptions {
            inactive_seeding_minutes: Some(10),
            ..Default::default()
        },
    ] {
        assert!(matches!(
            prepare_movie(options).await,
            Err(QbitError::UnsupportedFeature)
        ));
    }
    for ratio_limit in [f64::NAN, f64::INFINITY, -1.0] {
        let options = QbitOptions {
            ratio_limit: Some(ratio_limit),
            ..Default::default()
        };
        assert!(matches!(
            prepare_movie(options).await,
            Err(QbitError::InvalidRequest)
        ));
    }
    let prepared = prepare_movie(QbitOptions {
        ratio_limit: Some(1.256),
        ..Default::default()
    })
    .await
    .unwrap();
    state.lock().unwrap().ignore_patch = true;
    assert_eq!(
        submit(&op(), &config, Some(&credentials()), prepared).await,
        Err(QbitError::MutationUnknown)
    );
    let s = state.lock().unwrap();
    assert_eq!(s.adds, 1);
    assert_eq!(s.patches, vec![json!({"stop_ratio":126})]);
    assert_eq!(s.tasks[0]["stop_ratio"], 0);
}

#[tokio::test]
async fn freebox_rejects_mismatched_ids_ambiguous_hashes_and_unconfirmed_priority() {
    let (endpoint, state, _server) = freebox().await;
    let config = config(&endpoint);
    let credentials = credentials();
    let auth = Some(&credentials);
    let client = HttpClient::new().unwrap();
    let op = || client.operation(Uuid::new_v4()).unwrap();
    let movie = MediaTarget::Movie(1);
    let tv = task(10, TV, "/disk/downloads/tv");
    {
        let mut s = state.lock().unwrap();
        s.tasks.push(tv.clone());
        s.receipt_id = Some(10);
    }
    // A returned TV ID cannot prove this movie add, even without a requested PUT.
    let add = prepare(
        &op(),
        &config,
        MediaTarget::Movie(1),
        AddSource::Magnet(format!("magnet:?xt=urn:btih:{MOVIE}")),
        false,
        Default::default(),
    )
    .await
    .unwrap();
    assert_eq!(
        submit(&op(), &config, auth, add).await,
        Err(QbitError::MutationUnknown)
    );
    {
        let mut s = state.lock().unwrap();
        assert_eq!(s.adds, 1);
        s.tasks
            .push(task(22, &MOVIE.to_uppercase(), "/disk/downloads/tv"));
    }
    let priority = async |first| {
        control(
            &op(),
            &config,
            auth,
            &movie,
            MOVIE,
            Control::Priority { first },
        )
        .await
    };
    assert_eq!(priority(true).await, Err(QbitError::InvalidResponse));
    state.lock().unwrap().tasks.pop();
    assert_eq!(priority(false).await, Err(QbitError::UnsupportedFeature));
    {
        let mut s = state.lock().unwrap();
        assert!(s.patches.is_empty());
        s.reject_priority = true;
    }
    assert_eq!(priority(true).await, Err(QbitError::UnsupportedFeature));
    {
        let mut s = state.lock().unwrap();
        s.reject_priority = false;
        s.ignore_patch = true;
    }
    assert_eq!(priority(true).await, Err(QbitError::MutationUnknown));
    state.lock().unwrap().ignore_patch = false;
    priority(true).await.unwrap();
    let explicit: ProviderSettings = serde_json::from_value(json!({
        "implementation":"freebox","endpoint":endpoint,"directory":"/disk/downloads/movie",
        "movies":{"category":"freebox"}
    }))
    .unwrap();
    assert_eq!(
        control(
            &op(),
            &explicit,
            auth,
            &movie,
            MOVIE,
            Control::Remove {
                delete_files: false
            }
        )
        .await,
        Err(QbitError::ScopeConflict)
    );
    let s = state.lock().unwrap();
    assert_eq!(s.tasks[0], tv);
    assert_eq!(s.tasks[1]["queue_pos"], 1);
    assert_eq!(s.patches, vec![json!({"queue_pos":1}); 3]);
    assert!(s.deletes.is_empty());
}

#[tokio::test]
async fn freebox_app_auth_and_torrent_lifecycle_preserve_both_scopes() {
    let (endpoint, state, _server) = freebox().await;
    let settings = |tv: Value, movies: Value, directory: Value| {
        serde_json::from_value::<ProviderSettings>(json!({"implementation":"freebox","endpoint":endpoint,"directory":directory,"tv":tv,"movies":movies})).unwrap()
    };
    let config = config(&endpoint);
    let credentials = credentials();
    let auth = Some(&credentials);
    let scratch = Scratch::new();
    let tv_source = scratch.0.join("episode.mkv");
    let movie_source = scratch.0.join("Harbor.2020.1080p.WEB-DL.mkv");
    state.lock().unwrap().sources =
        BTreeMap::from([(10, tv_source.clone()), (11, movie_source.clone())]);
    let client = HttpClient::new().unwrap();
    let op = || client.operation(Uuid::new_v4()).unwrap();
    assert!(test_connection(&op(), &config, None).await.is_err());
    for invalid in [
        settings(json!({"category":".."}), Value::Null, Value::Null),
        settings(
            json!({"category":"tv"}),
            Value::Null,
            json!("/disk/override"),
        ),
        settings(
            json!({"category":"freebox"}),
            Value::Null,
            json!("/disk/../other"),
        ),
        settings(
            json!({"category":"tv"}),
            json!({"category":"tv"}),
            Value::Null,
        ),
    ] {
        assert!(test_connection(&op(), &invalid, auth).await.is_err());
    }
    let explicit = settings(
        json!({"category":"freebox"}),
        Value::Null,
        json!("/disk/tv"),
    );
    assert_eq!(
        test_connection(&op(), &explicit, auth)
            .await
            .unwrap()
            .domains
            .len(),
        1
    );
    assert_eq!(
        test_connection(&op(), &config, auth)
            .await
            .unwrap()
            .domains
            .len(),
        2
    );
    for (hash, duplicate) in [(TV, false), (MOVIE, false), (TV, true)] {
        let (target, source) = if hash == TV {
            (
                MediaTarget::Episode(7),
                AddSource::Magnet(format!("magnet:?xt=urn:btih:{TV}")),
            )
        } else {
            (
                MediaTarget::Movie(7),
                AddSource::Torrent {
                    filename: "film.torrent".into(),
                    bytes: META.to_vec(),
                },
            )
        };
        let options = QbitOptions {
            ratio_limit: (hash == TV).then_some(0.2),
            ..Default::default()
        };
        let prepared = prepare(&op(), &config, target, source, true, options)
            .await
            .unwrap();
        let outcome = submit(&op(), &config, auth, prepared).await.unwrap();
        assert_eq!(
            outcome,
            if duplicate {
                AddOutcome::AlreadyPresent { hash: hash.into() }
            } else {
                AddOutcome::Observed { hash: hash.into() }
            }
        );
    }
    {
        let mut fixture = state.lock().unwrap();
        assert_eq!(fixture.adds, 2);
        assert_eq!(
            fixture.patches,
            vec![json!({"status":"stopped","queue_pos":1,"stop_ratio":20})]
        );
        fixture.tasks[1]["rx_pct"] = json!(10000);
        fixture.tasks[1]["status"] = json!("seeding");
    }
    let tv = MediaTarget::Episode(7);
    let movie = MediaTarget::Movie(7);
    for (domain, hash, status) in [
        (MediaDomain::Tv, TV, DownloadStatus::Paused),
        (MediaDomain::Movies, MOVIE, DownloadStatus::Completed),
    ] {
        let rows = refresh_pages(&op(), &config, auth, domain).await.unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].hash, hash);
        assert_eq!(rows[0].status, status);
        assert_eq!(rows[0].name, "[redacted] [redacted] [redacted]");
    }
    let files = details(&op(), &config, auth, &movie, MOVIE)
        .await
        .unwrap()
        .files;
    assert_eq!(files[0].name, "Harbor.2020.1080p.WEB-DL.mkv");
    assert_eq!(
        control(
            &op(),
            &config,
            auth,
            &movie,
            TV,
            Control::Remove { delete_files: true }
        )
        .await,
        Err(QbitError::ScopeConflict)
    );
    assert!(state.lock().unwrap().deletes.is_empty());
    control(&op(), &config, auth, &tv, TV, Control::Resume)
        .await
        .unwrap();
    control(
        &op(),
        &config,
        auth,
        &movie,
        MOVIE,
        Control::Remove {
            delete_files: false,
        },
    )
    .await
    .unwrap();
    assert_eq!(fs::read(&movie_source).unwrap(), [11; 100]);
    assert_eq!(fs::read(&tv_source).unwrap(), [10; 100]);
    control(
        &op(),
        &config,
        auth,
        &tv,
        TV,
        Control::Remove { delete_files: true },
    )
    .await
    .unwrap();
    {
        let fixture = state.lock().unwrap();
        assert_eq!(fixture.deletes, ["downloads/11", "downloads/10/erase"]);
        assert!(!tv_source.exists());
        assert_eq!(fs::read(&movie_source).unwrap(), [11; 100]);
        assert!(fixture.tasks.is_empty());
        assert!(fixture.logouts >= 10);
    }
    for recent in [true, false] {
        let stop = Arc::new(tokio::sync::Notify::new());
        let (adds, patches) = {
            let mut s = state.lock().unwrap();
            s.tasks.clear();
            s.lose_reply = recent;
            s.interrupt = (!recent).then(|| stop.clone());
            (s.adds, s.patches.len())
        };
        let prepared = prepare(
            &op(),
            &config,
            MediaTarget::Episode(7),
            AddSource::Magnet(format!("magnet:?xt=urn:btih:{TV}")),
            recent,
            QbitOptions {
                ratio_limit: recent.then_some(1.256),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        // Only the serialized journal crosses the interruption.
        let journal = serde_json::to_vec(prepared.identity()).unwrap();
        if recent {
            assert_eq!(
                submit(&op(), &config, auth, prepared).await,
                Err(QbitError::MutationUnknown)
            );
        } else {
            let operation = op();
            tokio::select! {
                _ = stop.notified() => {},
                outcome = submit(&operation, &config, auth, prepared) => panic!("unexpected completion {outcome:?}"),
                _ = tokio::time::sleep(std::time::Duration::from_secs(3)) => panic!("add did not reach readback"),
            }
        }
        let identity = serde_json::from_slice(&journal).unwrap();
        state.lock().unwrap().tasks[0]["download_dir"] =
            json!(STANDARD.encode("/disk/downloads/TV"));
        assert_eq!(
            reconcile(&op(), &config, auth, &identity).await,
            Err(QbitError::ScopeConflict)
        );
        assert_eq!(state.lock().unwrap().patches.len(), patches);
        state.lock().unwrap().tasks[0]["download_dir"] =
            json!(STANDARD.encode("/disk/downloads/tv"));
        for _ in 0..2 {
            assert_eq!(
                reconcile(&op(), &config, auth, &identity).await.unwrap(),
                Reconciliation::Observed { hash: TV.into() }
            );
        }
        let s = state.lock().unwrap();
        assert_eq!(s.adds, adds + 1);
        assert_eq!(s.patches.len(), patches + 1);
        assert_eq!(
            s.patches[patches],
            if recent {
                json!({"status":"stopped","queue_pos":1,"stop_ratio":126})
            } else {
                json!({"status":"stopped"})
            }
        );
    }
}

async fn post(base: &str, path: &str, input: &Value, expected: u16) -> Value {
    let response = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(10))
        .build()
        .unwrap()
        .post(format!("{base}/api/v1/{path}"))
        .header("content-type", "application/json")
        .body(input.to_string())
        .send()
        .await
        .unwrap();
    let status = response.status().as_u16();
    let body = response.text().await.unwrap();
    for secret in ["fixture-only", "test-session", "fixture.app"] {
        assert!(
            !body.contains(secret),
            "Freebox secret in response to {path}"
        );
    }
    assert_eq!(status, expected, "{path}: {body}");
    serde_json::from_str(&body).unwrap()
}

#[tokio::test]
async fn freebox_lost_reply_restart_replay_and_mapped_import_are_single_effects() {
    let root = Scratch::new();
    let incoming = root.0.join("incoming");
    let movies = root.0.join("movies");
    let tv = root.0.join("tv");
    for path in [&incoming, &movies, &tv] {
        fs::create_dir(path).unwrap();
    }
    let (endpoint, state, _remote) = freebox().await;
    let accepted = Arc::new(Notify::new());
    let peer = task(10, TV, "/disk/downloads/tv");
    let source = incoming.join("Harbor.2020.1080p.WEB-DL.mkv");
    let other = incoming.join("other.mkv");
    fs::write(&other, b"another download").unwrap();
    {
        let mut s = state.lock().unwrap();
        s.tasks.push(peer.clone());
        s.sources.insert(11, source.clone());
        s.hold_add = Some(accepted.clone());
    }

    let db = Arc::new(Database::open_local(root.0.join("db")).await.unwrap());
    paired_rss_seed::seed(&db).await;
    let c = db.connect().await.unwrap();
    c.execute(
        "UPDATE movies SET path=? WHERE id=1",
        [movies.to_str().unwrap()],
    )
    .await
    .unwrap();
    c.execute("UPDATE quality_definitions SET min_size=0", ())
        .await
        .unwrap();
    c.execute(
        "UPDATE series SET path=? WHERE id=1",
        [tv.to_str().unwrap()],
    )
    .await
    .unwrap();
    let key = providers::CredentialKey::from_hex(&"11".repeat(32)).unwrap();
    let (router, client) = providers::router_with_refresh(db.clone(), Some(Arc::new(key)));
    let app = router
        .merge(commands::router(db.clone()))
        .merge(hrrdarr::search::router(db.clone(), client.clone()))
        .merge(hrrdarr::remote_paths::router(db.clone()))
        .merge(hrrdarr::import::router(db.clone()));
    let (base, _api) = serve(app).await;
    let settings = config(&endpoint);
    let input = json!({
        "name":"owned Freebox","enabled":true,"priority":1,"settings":settings,
        "credentials":{"kind":"username_password","username":"fixture.app","password":"fixture-only"}
    });
    state.lock().unwrap().session = Some(json!({
        "success":false,"error_code":"invalid_token","msg":"fixture-only test-session fixture.app"
    }));
    let draft = json!({"source":null,"config":input});
    let failed = post(&base, "providers/test-draft", &draft, 502).await;
    assert_eq!(failed["error"]["code"], "authentication");
    state.lock().unwrap().session = None;
    let tested = post(&base, "providers/test-draft", &draft, 200).await;
    assert_eq!(tested["result"]["domains"], json!(["tv", "movies"]));
    let provider = post(&base, "providers", &input, 201).await;
    let id = provider["id"].as_str().unwrap();
    let test = post(&base, &format!("providers/{id}/test"), &Value::Null, 200).await;
    assert_eq!(test["result"]["domains"], json!(["tv", "movies"]));
    let indexer = post(
        &base,
        "providers",
        &json!({
            "name":"owned torznab","enabled":true,"priority":1,
            "settings":{"implementation":"torznab","endpoint":base,"tv":null,"movies":{"categories":[2030]}}
        }),
        201,
    )
    .await;
    post(
        &base,
        "movies/remote-path-mappings",
        &json!({
            "host":"127.0.0.1","remote_path":"/disk/downloads/movies","local_path":incoming
        }),
        201,
    )
    .await;
    c.execute(
        "UPDATE download_refresh_schedules SET next_run_at=unixepoch()+3600",
        (),
    )
    .await
    .unwrap();
    let input = json!({
        "request_id":Uuid::new_v4(),
        "source":{"media_type":"movies","indexer_id":indexer["id"],"indexer_revision":1,
            "client_selection":{"kind":"explicit","provider_id":id,"provider_revision":1}},
        "target":{"media_type":"movies","movie_id":1},
        "release":{"title":"Harbor.2020.1080p.WEB-DL","guid":"owned-freebox",
            "download_url":format!("magnet:?xt=urn:btih:{MOVIE}"),"category":2030,
            "size_bytes":1073741824,"published_at":"2024-01-01T12:00:00Z"}
    });
    let driver = commands::start_driven(db.clone(), client.clone())
        .await
        .unwrap();
    let receipt = post(&base, "release-push", &input, 202).await;
    assert_eq!(receipt["status"], "pending", "{receipt}");
    // Stop after the remote write but before the worker receives any response.
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            tokio::select! {
                _ = accepted.notified() => break,
                step = driver.step() => assert!(step.unwrap(), "no Freebox add dispatched"),
            }
        }
    })
    .await
    .unwrap();
    drop(driver);
    {
        let mut s = state.lock().unwrap();
        assert_eq!(s.adds, 1);
        s.tasks[1]["status"] = json!("seeding");
        s.tasks[1]["rx_pct"] = json!(10000);
        s.tasks[1]["info_hash"] = json!(MOVIE.to_uppercase());
    }
    let restart = commands::start_driven(db.clone(), client).await.unwrap();
    let replay = post(&base, "release-push", &input, 200).await;
    assert_eq!(replay["id"], receipt["id"]);
    assert_eq!(replay["status"], "reconciling", "{replay}");
    for _ in 0..8 {
        if !restart.step().await.unwrap() {
            break;
        }
    }
    let replay = post(&base, "release-push", &input, 200).await;
    // Reasoning: was presence_unconfirmed followed by a manual import. The add was journaled as
    // sent before its reply was lost, so the receipt owns the task and imports by itself.
    assert_eq!(replay["status"], "observed", "{replay}");
    assert!(replay["error_code"].is_null(), "{replay}");
    let http = HttpClient::new().unwrap();
    let op = http.operation(Uuid::new_v4()).unwrap();
    let detail = details(
        &op,
        &settings,
        Some(&credentials()),
        &MediaTarget::Movie(1),
        MOVIE,
    )
    .await
    .unwrap();
    assert!(detail.item.completed);
    assert_eq!(detail.item.hash, MOVIE);
    let remote_path = format!("{}/{}", detail.save_path, detail.files[0].name);
    let mapping = post(
        &base,
        &format!("providers/{id}/path-preview"),
        &json!({"media_type":"movies","remote_path":remote_path}),
        200,
    )
    .await;
    assert_eq!(mapping["resolution"]["output"], source.to_str().unwrap());
    let destination = movies.join("Harbor.2020.1080p.WEB-DL.mkv");
    assert!(!destination.exists());
    post(
        &base,
        "commands",
        &json!({"name":"refresh_downloads","target":{"provider_id":id,"media_type":"movies"},
            "provider_revision":1,"priority":"high"}),
        202,
    )
    .await;
    tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            restart.step().await.unwrap();
            let mut rows = c
                .query("SELECT status,reasons_json FROM download_processing", ())
                .await
                .unwrap();
            if let Some(row) = rows.next().await.unwrap() {
                let status: String = row.get(0).unwrap();
                let reasons: String = row.get(1).unwrap();
                assert_ne!(status, "blocked", "{reasons}");
                if status == "imported" {
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the recovered task must be imported");
    let mut history = c
        .query(
            "SELECT operation_id, media_type, destination FROM import_history",
            (),
        )
        .await
        .unwrap();
    let row = history.next().await.unwrap().unwrap();
    assert_eq!(row.get::<String>(1).unwrap(), "movie");
    assert_eq!(row.get::<String>(2).unwrap(), destination.to_str().unwrap());
    assert!(history.next().await.unwrap().is_none());
    assert_eq!(fs::read(&destination).unwrap(), [11; 100]);
    assert_eq!(fs::read(source).unwrap(), [11; 100]);
    assert_eq!(fs::read(other).unwrap(), b"another download");
    assert_eq!(fs::read_dir(tv).unwrap().count(), 0);
    let s = state.lock().unwrap();
    assert_eq!(s.adds, 1);
    assert!(s.patches.is_empty() && s.deletes.is_empty());
    assert_eq!(s.tasks[0], peer);
    assert_eq!(s.tasks.len(), 2);
}
