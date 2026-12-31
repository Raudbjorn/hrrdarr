//! Independent hc.016-023 client behavior through the real health API/worker and owned HTTP peers.
use axum::{
    Router,
    extract::{OriginalUri, State},
    http::{Method, StatusCode},
    response::{IntoResponse, Response},
};
use hrrdarr::{
    commands,
    db::Database,
    health, providers, remote_paths, root_folders,
    snapshots::{self, Application},
};
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};

const KEY: &str = "download_client_root_folder";
const AUTO: &str = "download_client_automatic_removal";
const SORT: &str = "download_client_sorting";
const SAB_KEY: &str = "0123456789abcdef0123456789abcdef";
const SECRET: &str = "ROOT_HEALTH_CREDENTIAL_SENTINEL";
const PRIVATE: &str = "ROOT_HEALTH_PRIVATE_SENTINEL";
struct Scratch(PathBuf);
impl Drop for Scratch {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).unwrap();
    }
}
struct Server(tokio::task::JoinHandle<()>);
impl Drop for Server {
    fn drop(&mut self) {
        self.0.abort();
    }
}
impl Server {
    async fn stop(mut self) {
        self.0.abort();
        let _ = (&mut self.0).await;
    }
}
async fn serve(app: Router) -> (String, Server) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    (
        endpoint,
        Server(tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        })),
    )
}
#[derive(Clone)]
struct Peer {
    paths: Arc<Mutex<(String, Value)>>,
    sab_config: Arc<Mutex<Value>>,
    sab_reads: Arc<AtomicUsize>,
    mode: Arc<AtomicUsize>,
    block: Arc<AtomicBool>,
    entered: Arc<tokio::sync::Notify>,
    release: Arc<tokio::sync::Notify>,
    writes: Arc<AtomicUsize>,
}
impl Peer {
    fn outputs(&self, default: &str, tv: Option<&str>, movies: Option<&str>) {
        let mut categories = json!({});
        for (name, path) in [("tv", tv), ("movies", movies)] {
            if let Some(path) = path {
                categories[name] = json!({"name":name,"savePath":path});
            }
        }
        *self.paths.lock().unwrap() = (default.into(), categories);
    }
}
async fn peer(State(p): State<Peer>, method: Method, OriginalUri(uri): OriginalUri) -> Response {
    if method != Method::GET {
        p.writes.fetch_add(1, Ordering::SeqCst);
        return StatusCode::METHOD_NOT_ALLOWED.into_response();
    }
    match uri.path() {
        "/sabnzbd/api" => {
            let query: std::collections::HashMap<_, _> =
                url::form_urlencoded::parse(uri.query().unwrap_or("").as_bytes()).collect();
            if query.get("apikey").map(|s| s.as_ref()) != Some(SAB_KEY) {
                return StatusCode::UNAUTHORIZED.into_response();
            }
            match query.get("mode").map(|s| s.as_ref()) {
                Some("get_config") => {
                    p.sab_reads.fetch_add(1, Ordering::SeqCst);
                    axum::Json(json!({"config":p.sab_config.lock().unwrap().clone()}))
                        .into_response()
                }
                Some("queue") => axum::Json(json!({"queue":{"slots":[]}})).into_response(),
                Some("history") => axum::Json(json!({"history":{"slots":[]}})).into_response(),
                _ => StatusCode::NOT_FOUND.into_response(),
            }
        }
        "/api/v2/app/webapiVersion" => "2.8.0".into_response(),
        "/api/v2/app/version" => "4.5.0".into_response(),
        "/api/v2/torrents/info" => axum::Json(json!([])).into_response(),
        "/api/v2/app/preferences" => {
            let mode = p.mode.load(Ordering::SeqCst);
            if mode == 1 {
                return (StatusCode::BAD_GATEWAY, format!("{SECRET} {PRIVATE}")).into_response();
            }
            if mode == 2 {
                return format!("malformed {PRIVATE}").into_response();
            }
            let mut value = json!({"queueing_enabled":true,"max_ratio_enabled":false,"max_seeding_time_enabled":false,"max_seeding_time":-1,"max_ratio_act":0,"save_path":p.paths.lock().unwrap().0});
            if mode == 3 {
                value.as_object_mut().unwrap().remove("save_path");
            }
            if mode == 4 {
                value["save_path"] = json!("");
            }
            if matches!(mode, 5 | 6) {
                value["max_ratio_act"] = json!(1);
                value["max_seeding_time_enabled"] = json!(true);
                value["max_seeding_time"] = json!(14 * 24 * 60 - usize::from(mode == 5));
            }
            axum::Json(value).into_response()
        }
        "/api/v2/torrents/categories" => {
            let value = p.paths.lock().unwrap().1.clone();
            if p.block.swap(false, Ordering::SeqCst) {
                p.entered.notify_one();
                tokio::time::timeout(Duration::from_secs(8), p.release.notified())
                    .await
                    .unwrap();
            }
            axum::Json(value).into_response()
        }
        _ => StatusCode::NOT_FOUND.into_response(),
    }
}
/// Bounds explicit worker iterations; idle waits cover only due times the engine schedules
/// (CONFIG rechecks are due 5 s after a mutation), never worker cadence or load.
const MAX_STEPS: usize = 64;
const MAX_IDLE: Duration = Duration::from_secs(10);
/// Re-check cadence while nothing is claimable (production ticks every 1 s).
const IDLE_POLL: Duration = Duration::from_millis(250);
/// Hang guard only: correctness is bounded by `MAX_STEPS`/`MAX_IDLE`, not by this budget.
const MAX_DRIVE: Duration = Duration::from_secs(120);
/// Matches the health engine's per-attempt deadline (`health::run`, 30 s).
const ATTEMPT_DEADLINE: Duration = Duration::from_secs(30);
/// A claimed root probe reaches the peer well within the qBittorrent read timeout (5 s).
const PROBE_ENTRY: Duration = Duration::from_secs(5);
struct Fixture {
    worker: Option<Arc<commands::Driver>>,
    app: Option<Server>,
    upstream: Option<Server>,
    db: Arc<Database>,
    refresh: providers::RefreshClient,
    client: reqwest::Client,
    base: String,
    peer: Peer,
    provider: Value,
    endpoint: String,
    scratch: Scratch,
}
impl Fixture {
    async fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "hrrdarr-download-root-health-api-{}",
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir(&path).unwrap();
        let db = Arc::new(Database::open_local(path.join("db")).await.unwrap());
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path.join("db"), std::fs::Permissions::from_mode(0o600)).unwrap();
        let peer = Peer {
            paths: Arc::new(Mutex::new(("/safe-default".into(), json!({})))),
            sab_config: Arc::new(Mutex::new(Value::Null)),
            sab_reads: Arc::new(AtomicUsize::new(0)),
            mode: Arc::new(AtomicUsize::new(0)),
            block: Arc::new(AtomicBool::new(false)),
            entered: Arc::new(tokio::sync::Notify::new()),
            release: Arc::new(tokio::sync::Notify::new()),
            writes: Arc::new(AtomicUsize::new(0)),
        };
        let (endpoint, upstream) = serve(
            Router::new()
                .fallback(peer_handler())
                .with_state(peer.clone()),
        )
        .await;
        let credential_key =
            Arc::new(providers::CredentialKey::from_hex(&"12".repeat(32)).unwrap());
        let (routes, refresh) = providers::router_with_refresh(db.clone(), Some(credential_key));
        let app = routes
            .merge(health::router(db.clone()))
            .merge(hrrdarr::completed_download_handling::router(db.clone()))
            .merge(root_folders::router(db.clone()))
            .merge(remote_paths::router(db.clone()));
        let (base, app) = serve(app).await;
        let mut f = Self {
            worker: None,
            app: Some(app),
            upstream: Some(upstream),
            db,
            refresh,
            client: reqwest::Client::builder()
                .no_proxy()
                .timeout(Duration::from_secs(10))
                .build()
                .unwrap(),
            base,
            peer,
            provider: Value::Null,
            endpoint,
            scratch: Scratch(path),
        };
        let mut config = f.config();
        config["credentials"] = json!({"kind":"api_key","api_key":SECRET});
        f.provider = f.call("POST", "/api/v1/providers", Some(config), 201).await;
        f.start().await;
        f.settle().await;
        f
    }
    /// The worker runs only when a test steps it, so no command is claimed between a
    /// completed attempt and the assertions about it.
    async fn start(&mut self) {
        assert!(self.worker.is_none());
        self.worker = Some(Arc::new(
            commands::start_driven(self.db.clone(), self.refresh.clone())
                .await
                .unwrap(),
        ));
    }
    /// Drops the sole worker handle so its DB ownership is released; an un-awaited parked
    /// step would otherwise keep it registered and the restart would report a 409.
    fn release_worker(&mut self) {
        if let Some(worker) = self.worker.take() {
            drop(Arc::into_inner(worker).expect("an in-flight step still holds the worker"));
        }
    }
    async fn restart(&mut self) {
        self.release_worker();
        self.start().await;
    }
    /// Steps until `done`; idles only while no command is claimable (a future due time).
    /// The idle window opens at the first unclaimable step and resets after every claim, so
    /// slow steps never consume it.
    async fn drive<T>(&self, what: &str, mut done: impl AsyncFnMut() -> Option<T>) -> T {
        let worker = self.worker.as_ref().unwrap();
        let hang_guard = tokio::time::Instant::now() + MAX_DRIVE;
        let (mut steps, mut idle_until) = (0, None);
        loop {
            if let Some(value) = done().await {
                return value;
            }
            assert!(
                tokio::time::Instant::now() < hang_guard,
                "{what}: still driving after {MAX_DRIVE:?} ({steps} steps)"
            );
            if worker.step().await.expect("worker iteration failed") {
                idle_until = None;
                steps += 1;
                assert!(
                    steps <= MAX_STEPS,
                    "{what}: no fixed point after {MAX_STEPS} steps"
                );
            } else {
                let until =
                    *idle_until.get_or_insert_with(|| tokio::time::Instant::now() + MAX_IDLE);
                assert!(
                    tokio::time::Instant::now() < until,
                    "{what}: nothing became due"
                );
                tokio::time::sleep(IDLE_POLL).await;
            }
        }
    }
    fn path(&self, name: &str) -> String {
        self.scratch
            .0
            .join(PRIVATE)
            .join(name)
            .to_str()
            .unwrap()
            .to_owned()
    }
    fn config(&self) -> Value {
        let scope = |name| json!({"category":name,"imported_category":null,"recent_priority":0,"older_priority":0});
        json!({"name":"Root health fixture","enabled":true,"priority":1,"settings":{"implementation":"qbittorrent","endpoint":self.endpoint,"tv":scope("tv"),"movies":scope("movies")}})
    }
    async fn call(&self, method: &str, path: &str, body: Option<Value>, expected: u16) -> Value {
        let mut req = self.client.request(
            method.parse::<Method>().unwrap(),
            format!("{}{path}", self.base),
        );
        if let Some(body) = body {
            req = req
                .header("content-type", "application/json")
                .body(body.to_string());
        }
        let response = req.send().await.unwrap();
        let status = response.status().as_u16();
        let bytes = response.bytes().await.unwrap();
        let value = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes).unwrap()
        };
        assert_eq!(status, expected, "{method} {path}: {value}");
        value
    }
    // Reasoning: the registry spans multiple 16-entry pages. Fetch the
    // advertised count and keep summary/lifecycle from the first read.
    async fn health(&self) -> Value {
        let mut value = self.call("GET", "/api/v1/health", None, 200).await;
        let total = value["total"].as_u64().unwrap();
        let limit = value["limit"].as_u64().unwrap();
        for offset in (limit..total).step_by(limit as usize) {
            let page = self
                .call("GET", &format!("/api/v1/health?offset={offset}"), None, 200)
                .await;
            for key in ["checks", "issues"] {
                value[key]
                    .as_array_mut()
                    .unwrap()
                    .extend_from_slice(page[key].as_array().unwrap());
            }
        }
        assert_eq!(value["checks"].as_array().unwrap().len() as u64, total);
        value
    }
    async fn settle(&self) -> Value {
        self.drive("root health must settle through owned worker", async || {
            let health = self.health().await;
            (["tv", "movies"]
                .iter()
                .all(|scope| check(&health, scope)["evaluation"] == "current")
                && health["active_command"].is_null())
            .then_some(health)
        })
        .await
    }
    async fn enqueue(&self) -> Value {
        self.call(
            "POST",
            "/api/v1/health/commands",
            Some(json!({"scope":"all","priority":"high"})),
            202,
        )
        .await
    }
    /// Returns the command and its in-flight worker step, parked inside the root probe until
    /// `peer.release`. The probe is still bounded by the client's 5 s read timeout.
    async fn blocked_movie_root(&self) -> (Value, tokio::task::JoinHandle<()>) {
        // Reasoning: Movies CDH does not probe status. Capture all member generations
        // before the first shared status probe parks on the categories request.
        self.peer.block.store(true, Ordering::SeqCst);
        let command = self
            .call(
                "POST",
                "/api/v1/health/commands",
                Some(json!({"scope":"movies","priority":"high"})),
                202,
            )
            .await;
        let (worker, db) = (self.worker.clone().unwrap(), self.db.clone());
        let id = command["command_id"].as_str().unwrap().to_owned();
        // Higher-priority health work is claimed first; loop only past unrelated due work.
        // Status is read from storage directly: this task cannot borrow the fixture's client.
        let mut step = tokio::spawn(async move {
            for _ in 0..MAX_STEPS {
                if !worker.step().await.expect("worker iteration failed") {
                    tokio::time::sleep(IDLE_POLL).await;
                }
                if health_command_status(&db, &id).await != "queued" {
                    return;
                }
            }
            panic!("blocked health command was never claimed");
        });
        // A step that ends before the probe blocks means it never reached the root evaluator;
        // join it so its own panic (not a generic timeout) is reported.
        tokio::select! {
            entered = tokio::time::timeout(PROBE_ENTRY, self.peer.entered.notified()) => {
                entered.expect("claimed attempt must reach the root probe");
            }
            ended = &mut step => {
                ended.unwrap();
                panic!("health step finished without blocking in the root probe");
            }
        }
        let detail = self
            .call(
                "GET",
                &format!(
                    "/api/v1/health/commands/{}",
                    command["command_id"].as_str().unwrap()
                ),
                None,
                200,
            )
            .await;
        assert_eq!(detail["status"], "running");
        assert_eq!(detail["attempts"], 1);
        let members = detail["members"].as_array().unwrap();
        assert!(members.iter().all(|m| m["identity"]["scope"] == "movies"));
        let root = members
            .iter()
            .find(|m| m["identity"]["check_key"] == KEY)
            .unwrap();
        assert_eq!(
            root["captured_generation"],
            check(&self.health().await, "movies")["generation"]
        );
        assert!(!root["captured_generation"].is_null());
        (command, step)
    }
    async fn evaluate(&self, tv: bool, movies: bool) -> Value {
        self.enqueue().await;
        let value = self.settle().await;
        for (scope, warn) in [("tv", tv), ("movies", movies)] {
            let issue = issue(&value, scope);
            assert_eq!(issue.is_some(), warn, "{scope}: {value}");
            if let Some(issue) = issue {
                assert_eq!(issue["severity"], "warning");
                assert_eq!(issue["compatibility_type"], "DownloadClientRootFolderCheck");
                assert!(
                    issue["wiki_url"]
                        .as_str()
                        .unwrap()
                        .ends_with("#downloads-in-root-folder")
                );
            }
        }
        self.redacted(&value);
        value
    }
    fn redacted(&self, value: &Value) {
        let text = value.to_string();
        for private in [SECRET, SAB_KEY] {
            assert!(!text.contains(private), "health must redact {private}");
        }
        // A root conflict or failed output must name its own path, never an unrelated message.
        fn check_paths(value: &Value) {
            match value {
                Value::Array(items) => items.iter().for_each(check_paths),
                Value::Object(fields) => {
                    for (key, field) in fields {
                        if key == "message"
                            && matches!(
                                value["compatibility_type"].as_str(),
                                Some("DownloadClientRootFolderCheck" | "RemotePathMappingCheck")
                            )
                        {
                            continue;
                        }
                        check_paths(field);
                    }
                }
                Value::String(text) => assert!(!text.contains(PRIVATE), "unrelated path: {text}"),
                _ => {}
            }
        }
        check_paths(value);
    }
    async fn root(&self, scope: &str, path: &str) -> Value {
        assert!(Path::new(path).starts_with(&self.scratch.0));
        std::fs::create_dir_all(path).unwrap();
        self.call(
            "POST",
            &format!("/api/v1/{scope}/root-folders"),
            Some(json!({"path":path})),
            201,
        )
        .await
    }
    async fn map(&self, scope: &str, local: &str) -> Value {
        assert!(Path::new(local).starts_with(&self.scratch.0));
        std::fs::create_dir_all(local).unwrap();
        self.call(
            "POST",
            &format!("/api/v1/{scope}/remote-path-mappings"),
            Some(json!({"host":"127.0.0.1","remote_path":"/remote","local_path":local})),
            201,
        )
        .await
    }
    async fn command(&self, id: &str) -> Value {
        self.call("GET", &format!("/api/v1/health/commands/{id}"), None, 200)
            .await
    }
    async fn wait_retry(&self, id: &str) -> Value {
        self.drive("attempt must report its failed/stale outcome", async || {
            let command = self.command(id).await;
            (command["status"] == "retry_wait" || command["status"] == "failed").then_some(command)
        })
        .await
    }
    /// Lets a parked attempt publish; no later command can run before the caller asserts.
    async fn release(&self, step: tokio::task::JoinHandle<()>, id: &str) -> Value {
        self.peer.release.notify_one();
        tokio::time::timeout(ATTEMPT_DEADLINE, step)
            .await
            .expect("released attempt must finish within the health deadline")
            .unwrap();
        self.command(id).await
    }
    async fn stop(mut self) {
        self.release_worker();
        self.app.take().unwrap().stop().await;
        self.upstream.take().unwrap().stop().await;
        assert_eq!(
            self.peer.writes.load(Ordering::SeqCst),
            0,
            "health cannot submit/change downloads"
        );
    }
}
async fn health_command_status(db: &Database, id: &str) -> String {
    let c = db.connect().await.unwrap();
    c.query("SELECT status FROM health_commands WHERE id=?", [id])
        .await
        .unwrap()
        .next()
        .await
        .unwrap()
        .expect("health command row")
        .get::<String>(0)
        .unwrap()
}
fn peer_handler() -> axum::routing::MethodRouter<Peer> {
    axum::routing::any(peer)
}
fn check<'a>(value: &'a Value, scope: &str) -> &'a Value {
    value["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["identity"]["scope"] == scope && v["identity"]["check_key"] == KEY)
        .unwrap()
}
fn issue<'a>(value: &'a Value, scope: &str) -> Option<&'a Value> {
    value["issues"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["identity"]["scope"] == scope && v["identity"]["check_key"] == KEY)
}
fn by_key<'a>(value: &'a Value, section: &str, scope: &str, key: &str) -> Option<&'a Value> {
    value[section]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["identity"]["scope"] == scope && v["identity"]["check_key"] == key)
}
fn assert_issue(value: &Value, scope: &str, key: &str, severity: Option<&str>) {
    let check = by_key(value, "checks", scope, key).unwrap();
    assert_eq!(check["evaluation"], "current", "{scope} {key}: {check}");
    let finding = by_key(value, "issues", scope, key);
    assert_eq!(
        finding.map(|v| v["severity"].as_str().unwrap()),
        severity,
        "{scope} {key}: {finding:?}"
    );
    if let Some(finding) = finding {
        match key {
            AUTO => assert_eq!(
                finding["compatibility_type"],
                "DownloadClientRemovesCompletedDownloadsCheck"
            ),
            SORT => assert_eq!(finding["compatibility_type"], "DownloadClientSortingCheck"),
            _ => (),
        }
    }
}

fn generations(value: &Value) -> [i64; 2] {
    [
        check(value, "tv")["generation"].as_i64().unwrap(),
        check(value, "movies")["generation"].as_i64().unwrap(),
    ]
}

#[tokio::test]
async fn shared_client_unused_roots_boundaries_and_default_category_paths() {
    let f = Fixture::new().await;
    let tv = f.path("tv%_[x]");
    let movie = f.path("movies");
    f.root("tv", &tv).await;
    f.root("movies", &movie).await;
    let c = f.db.connect().await.unwrap();
    assert_eq!(
        c.query(
            "SELECT (SELECT count(*) FROM series)+(SELECT count(*) FROM movies)",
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
        0,
        "configured unused roots must be enough"
    );
    for (tv_output, movie_output, tv_warn, movie_warn) in [
        (tv.clone(), "/safe".into(), true, false),
        ("/safe".into(), format!("{movie}/child"), false, true),
        (format!("{movie}/child"), format!("{tv}/child"), true, true),
        (format!("{tv}-sibling"), f.path("tvZZa[x]"), false, false),
        (f.path(""), "/safe".into(), false, false),
    ] {
        f.peer
            .outputs("/safe-default", Some(&tv_output), Some(&movie_output));
        let report = f.evaluate(tv_warn, movie_warn).await;
        for (scope, output) in [("tv", &tv_output), ("movies", &movie_output)] {
            if let Some(issue) = issue(&report, scope) {
                let message = issue["message"].as_str().unwrap();
                assert!(message.contains("Root health fixture"));
                assert!(message.contains(if output.starts_with(&tv) { &tv } else { &movie }));
            }
        }
    }
    // Absent and empty category both use existing qBittorrent default fallback.
    f.peer.outputs(&tv, None, Some(""));
    f.evaluate(true, true).await;
    f.peer
        .outputs(&tv, Some("/safe-override"), Some("relative-child"));
    f.evaluate(false, true).await;
    let transitions = f.call("GET", "/api/v1/health/transitions", None, 200).await;
    f.redacted(&transitions);
    drop(c);
    f.stop().await;
}

#[tokio::test]
async fn scoped_mappings_failures_mutation_rollback_and_recovery() {
    let mut f = Fixture::new().await;
    // The mapped folder contains the library, as a shared mount does. That is accepted, and the
    // client's downloads folder is then the library root itself.
    let collision = f.path("declared");
    let root = f.root("movies", &format!("{collision}/downloads")).await;
    f.peer.outputs("/remote/downloads", None, None);
    let tv = f.map("tv", &collision).await;
    let movie = f.map("movies", &f.path("safe-mapped")).await;
    f.evaluate(true, false).await;
    // Mapping CAS failure must not dirty either diagnostic generation.
    let before = generations(&f.health().await);
    f.call("PUT",&format!("/api/v1/movies/remote-path-mappings/{}",movie["id"]),Some(json!({"host":"127.0.0.1","remote_path":"/remote","local_path":collision,"revision":movie["revision"].as_i64().unwrap()+1})),409).await;
    assert_eq!(generations(&f.health().await), before);
    let updated=f.call("PUT",&format!("/api/v1/movies/remote-path-mappings/{}",movie["id"]),Some(json!({"host":"127.0.0.1","remote_path":"/remote","local_path":collision,"revision":movie["revision"]})),200).await;
    let after = generations(&f.health().await);
    assert_eq!(after, [before[0], before[1] + 1]);
    f.evaluate(true, true).await;
    for mode in [3, 4, 2, 1] {
        f.peer.mode.store(mode, Ordering::SeqCst);
        let command = f.enqueue().await;
        f.wait_retry(command["command_id"].as_str().unwrap()).await;
        let failed = f.health().await;
        assert!(
            issue(&failed, "tv").is_some(),
            "failed status must retain previous warning"
        );
        assert_ne!(check(&failed, "tv")["evaluation"], "current");
        f.redacted(&failed);
        f.call(
            "POST",
            &format!(
                "/api/v1/health/commands/{}/cancel",
                command["command_id"].as_str().unwrap()
            ),
            None,
            200,
        )
        .await;
    }
    f.peer.mode.store(0, Ordering::SeqCst);
    f.call(
        "DELETE",
        &format!(
            "/api/v1/tv/remote-path-mappings/{}?revision={}",
            tv["id"], tv["revision"]
        ),
        None,
        204,
    )
    .await;
    f.call(
        "DELETE",
        &format!(
            "/api/v1/movies/remote-path-mappings/{}?revision={}",
            updated["id"], updated["revision"]
        ),
        None,
        204,
    )
    .await;
    f.evaluate(false, false).await;
    // Provider revision stale save is rejected; deletion removes applicability without media effects.
    let mut config = f.config();
    config["revision"] = json!(f.provider["revision"].as_i64().unwrap() + 1);
    f.call(
        "PUT",
        &format!("/api/v1/providers/{}", f.provider["id"].as_str().unwrap()),
        Some(config),
        409,
    )
    .await;
    let owned = f.scratch.0.join("sentinel.mkv");
    std::fs::write(&owned, b"original-media").unwrap();
    f.call(
        "DELETE",
        &format!("/api/v1/movies/root-folders/{}", root["id"]),
        None,
        204,
    )
    .await;
    f.call(
        "DELETE",
        &format!(
            "/api/v1/providers/{}?revision={}",
            f.provider["id"].as_str().unwrap(),
            f.provider["revision"]
        ),
        None,
        204,
    )
    .await;
    f.evaluate(false, false).await;
    f.restart().await;
    f.settle().await;
    assert_eq!(std::fs::read(owned).unwrap(), b"original-media");
    f.stop().await;
}

#[tokio::test]
async fn root_mapping_and_provider_mutations_fence_inflight_health_publication() {
    for mutation in ["root", "mapping", "provider"] {
        let mut f = Fixture::new().await;
        let root = f.path("race-root");
        let mut mapping = Value::Null;
        if mutation == "mapping" {
            // A mapping may contain a library, not be one: downloads then land in this root.
            f.root("tv", &format!("{root}/downloads")).await;
            mapping = f.map("movies", &f.path("safe")).await;
            f.peer.outputs("/remote/downloads", Some("/safe"), None);
        } else {
            f.peer
                .outputs("/safe", Some("/safe"), Some(&format!("{root}/downloads")));
        }
        f.evaluate(false, false).await;
        let (command, step) = f.blocked_movie_root().await;
        let before = generations(&f.health().await);
        match mutation {
            "root" => {
                f.root("tv", &root).await;
            }
            "mapping" => {
                f.call("PUT",&format!("/api/v1/movies/remote-path-mappings/{}",mapping["id"]),Some(json!({"host":"127.0.0.1","remote_path":"/remote","local_path":root,"revision":mapping["revision"]})),200).await;
            }
            "provider" => {
                let mut config = f.config();
                config["revision"] = f.provider["revision"].clone();
                config["settings"]["movies"] = Value::Null;
                f.provider = f
                    .call(
                        "PUT",
                        &format!("/api/v1/providers/{}", f.provider["id"].as_str().unwrap()),
                        Some(config),
                        200,
                    )
                    .await;
            }
            _ => unreachable!(),
        }
        let after = generations(&f.health().await);
        if mutation == "mapping" {
            assert_eq!(after, [before[0], before[1] + 1]);
        } else {
            assert_eq!(after, [before[0] + 1, before[1] + 1]);
        }
        let id = command["command_id"].as_str().unwrap();
        let stale = f.release(step, id).await;
        // stale_inputs is never retried (health::engine::fail: retry requires
        // code != "stale_inputs"), so the fenced attempt must end `failed`, not `retry_wait`.
        // A probe timeout before the mutation would instead yield a retryable provider error.
        assert_eq!(stale["status"], "failed", "{mutation}: {stale}");
        assert_eq!(stale["error_code"], "stale_inputs", "{mutation}: {stale}");
        let pending = f.health().await;
        assert_ne!(
            check(&pending, "movies")["evaluation"],
            "current",
            "old attempt cannot publish current for mutated inputs"
        );
        if mutation == "provider" {
            for key in [
                AUTO,
                SORT,
                "download_client_communication",
                "download_client_backoff",
                "remote_path_mapping",
            ] {
                let old = stale["members"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|v| v["identity"]["check_key"] == key)
                    .unwrap();
                let state = by_key(&pending, "checks", "movies", key).unwrap();
                assert_ne!(state["evaluation"], "current", "{key}");
                assert!(
                    state["generation"].as_i64().unwrap()
                        > old["captured_generation"].as_i64().unwrap(),
                    "{key}"
                );
            }
        }
        f.call(
            "POST",
            &format!("/api/v1/health/commands/{id}/cancel"),
            None,
            200,
        )
        .await;
        f.evaluate(false, mutation != "provider").await;
        f.stop().await;
    }
}

async fn snapshot(path: &Path, app: Application, root: &str) -> Vec<u8> {
    let db = libsql::Builder::new_local(path).build().await.unwrap();
    let c = db.connect().unwrap();
    c.execute_batch(if matches!(app,Application::Sonarr){"CREATE TABLE VersionInfo(Version INTEGER);INSERT INTO VersionInfo VALUES(233);CREATE TABLE Series(Id INTEGER,TvdbId INTEGER,Title TEXT,Year INTEGER,Path TEXT,Monitored INTEGER,Seasons TEXT);CREATE TABLE Episodes(Id INTEGER,SeriesId INTEGER,SeasonNumber INTEGER,EpisodeNumber INTEGER,Title TEXT,Monitored INTEGER,EpisodeFileId INTEGER);CREATE TABLE EpisodeFiles(Id INTEGER,SeriesId INTEGER,RelativePath TEXT);"}else{"CREATE TABLE VersionInfo(Version INTEGER);INSERT INTO VersionInfo VALUES(242);CREATE TABLE MovieMetadata(Id INTEGER,TmdbId INTEGER,ImdbId TEXT,Title TEXT,Year INTEGER);CREATE TABLE Movies(Id INTEGER,MovieMetadataId INTEGER,Path TEXT,Monitored INTEGER,MovieFileId INTEGER);CREATE TABLE MovieFiles(Id INTEGER,MovieId INTEGER,RelativePath TEXT,Edition TEXT);"}).await.unwrap();
    c.execute_batch("CREATE TABLE RootFolders(Id INTEGER,Path TEXT);")
        .await
        .unwrap();
    c.execute("INSERT INTO RootFolders VALUES(1,?)", [root])
        .await
        .unwrap();
    drop(c);
    drop(db);
    std::fs::read(path).unwrap()
}

#[tokio::test]
async fn both_snapshot_roots_invalidate_atomically_and_restart_preserves_media() {
    let mut f = Fixture::new().await;
    let owned = f.scratch.0.join("media-sentinel.mkv");
    std::fs::write(&owned, b"preserved").unwrap();
    for (index, app) in [Application::Sonarr, Application::Radarr]
        .into_iter()
        .enumerate()
    {
        let root = f.path(&format!("snapshot-{index}"));
        let source = f.scratch.0.join(format!("source-{index}.db"));
        let bytes = snapshot(&source, app, &root).await;
        f.peer
            .outputs("/safe", Some("/safe"), Some(&format!("{root}/downloads")));
        f.evaluate(false, false).await;
        let before = generations(&f.health().await);
        let dry = snapshots::import(&f.db, app, bytes.clone(), true)
            .await
            .unwrap();
        assert!(!dry.applied);
        assert_eq!(generations(&f.health().await), before);
        let c = f.db.connect().await.unwrap();
        c.execute_batch("CREATE TRIGGER fail_root_snapshot BEFORE INSERT ON snapshot_records BEGIN SELECT RAISE(ABORT,'owned late snapshot failure'); END;").await.unwrap();
        assert!(
            snapshots::import(&f.db, app, bytes.clone(), false)
                .await
                .is_err()
        );
        c.execute_batch("DROP TRIGGER fail_root_snapshot;")
            .await
            .unwrap();
        assert_eq!(
            generations(&f.health().await),
            before,
            "snapshot rollback includes health invalidation"
        );
        assert_eq!(
            c.query(
                "SELECT count(*) FROM root_folders WHERE path=?",
                [root.clone()]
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
        // Block a captured old attempt while snapshot adds a previously unused root.
        let (command, step) = f.blocked_movie_root().await;
        let before = generations(&f.health().await);
        let imported = snapshots::import(&f.db, app, bytes.clone(), false)
            .await
            .unwrap();
        assert!(imported.applied);
        assert_eq!(
            generations(&f.health().await),
            [before[0] + 1, before[1] + 1]
        );
        let id = command["command_id"].as_str().unwrap();
        // The release is awaited, so this reads the fenced attempt's own outcome; no later
        // command can have run (the worker is stepped only by this test).
        assert_eq!(f.release(step, id).await["error_code"], "stale_inputs");
        f.call(
            "POST",
            &format!("/api/v1/health/commands/{id}/cancel"),
            None,
            200,
        )
        .await;
        f.evaluate(false, true).await;
        let before = generations(&f.health().await);
        snapshots::import(&f.db, app, bytes.clone(), false)
            .await
            .unwrap();
        assert_eq!(
            generations(&f.health().await),
            before,
            "replay does not insert or invalidate roots"
        );
        assert_eq!(std::fs::read(&source).unwrap(), bytes);
        drop(c);
    }
    // Simulated crash: the attempt is cancelled mid-read (its future dropped while the probe
    // is blocked), then the worker handle is dropped and a new one runs startup recovery.
    // Original media and durable roots remain. The release permit only unblocks the peer.
    let (_, step) = f.blocked_movie_root().await;
    step.abort();
    assert!(step.await.unwrap_err().is_cancelled());
    f.peer.release.notify_one();
    f.restart().await;
    f.settle().await;
    f.evaluate(false, true).await;
    assert_eq!(std::fs::read(owned).unwrap(), b"preserved");
    f.stop().await;
}

#[tokio::test]
async fn definite_collision_survives_failed_client_in_both_sorted_orders() {
    let mut f = Fixture::new().await;
    let root = f.path("mixed");
    f.root("tv", &root).await;
    f.peer.outputs(&root, None, None);
    let failed = Peer {
        sab_config: Arc::new(Mutex::new(Value::Null)),
        sab_reads: Arc::new(AtomicUsize::new(0)),
        paths: Arc::new(Mutex::new(("/safe".into(), json!({})))),
        mode: Arc::new(AtomicUsize::new(1)),
        block: Arc::new(AtomicBool::new(false)),
        entered: Arc::new(tokio::sync::Notify::new()),
        release: Arc::new(tokio::sync::Notify::new()),
        writes: Arc::new(AtomicUsize::new(0)),
    };
    let (failed_endpoint, failed_server) = serve(
        Router::new()
            .fallback(peer_handler())
            .with_state(failed.clone()),
    )
    .await;
    let mut config = f.config();
    config["name"] = json!("Second root fixture");
    config["settings"]["endpoint"] = json!(failed_endpoint);
    let mut second = f.call("POST", "/api/v1/providers", Some(config), 201).await;
    let mut orders = Vec::new();
    for swapped in [false, true] {
        if swapped {
            let mut config = f.config();
            config["revision"] = f.provider["revision"].clone();
            config["settings"]["endpoint"] = json!(failed_endpoint);
            f.provider = f
                .call(
                    "PUT",
                    &format!("/api/v1/providers/{}", f.provider["id"].as_str().unwrap()),
                    Some(config),
                    200,
                )
                .await;
            let mut config = f.config();
            config["name"] = json!("Second root fixture");
            config["revision"] = second["revision"].clone();
            second = f
                .call(
                    "PUT",
                    &format!("/api/v1/providers/{}", second["id"].as_str().unwrap()),
                    Some(config),
                    200,
                )
                .await;
        }
        let c = f.db.connect().await.unwrap();
        let first_id = c
            .query(
                "SELECT id FROM providers WHERE enabled=1 ORDER BY id LIMIT 1",
                (),
            )
            .await
            .unwrap()
            .next()
            .await
            .unwrap()
            .unwrap()
            .get::<String>(0)
            .unwrap();
        let first_is_primary = first_id == f.provider["id"].as_str().unwrap();
        orders.push(first_is_primary != swapped);
        drop(c);
        let command = f.enqueue().await;
        // TV CDH cannot evaluate the failed client, so whole-command retry is expected.
        // Root outcomes must nevertheless publish the definite collision in both scopes.
        f.wait_retry(command["command_id"].as_str().unwrap()).await;
        let health = f.health().await;
        for scope in ["tv", "movies"] {
            assert_eq!(issue(&health, scope).unwrap()["severity"], "warning");
            assert_eq!(
                check(&health, scope)["observed_generation"],
                check(&health, scope)["generation"]
            );
            assert!(
                check(&health, scope)["last_error"].is_null(),
                "definite collision cannot be hidden by another client failure"
            );
        }
        f.redacted(&health);
        f.call(
            "POST",
            &format!(
                "/api/v1/health/commands/{}/cancel",
                command["command_id"].as_str().unwrap()
            ),
            None,
            200,
        )
        .await;
    }
    assert_ne!(
        orders[0], orders[1],
        "actual ORDER BY id evaluated conflict-first and failure-first"
    );
    assert_eq!(failed.writes.load(Ordering::SeqCst), 0);
    failed_server.stop().await;
    f.stop().await;
}

#[tokio::test]
async fn client_settings_are_scoped_and_read_once_per_attempt_with_fresh_recovery() {
    let f = Fixture::new().await;
    let config = json!({
        "misc":{"complete_dir":"/safe", "history_retention_option":"days-delete", "history_retention_number":13},
        "categories":[{"name":"tv","dir":"tv"},{"name":"movies","dir":"movies"}],
        "sorters":[{"is_active":true, "sort_cats":["tv","movies"]}, {"is_active":false, "sort_cats":["movies"]}]
    });
    *f.peer.sab_config.lock().unwrap() = config.clone();
    let mut input = json!({
        "name":"Scoped SAB client","enabled":true,"priority":1,
        "settings":{"implementation":"sabnzbd","endpoint":format!("{}/sabnzbd", f.endpoint),
            "tv":{"category":"tv"},"movies":{"category":"movies"}},
        "credentials":{"kind":"api_key","api_key":SAB_KEY}
    });
    let sab = f
        .call("POST", "/api/v1/providers", Some(input.clone()), 201)
        .await;
    let first = f.evaluate(false, false).await;
    for scope in ["tv", "movies"] {
        assert_issue(&first, scope, AUTO, Some("warning"));
        assert_issue(&first, scope, SORT, (scope == "tv").then_some("warning"));
    }
    assert_eq!(
        f.peer.sab_reads.load(Ordering::SeqCst),
        2,
        "all status checks share one observation per domain"
    );

    for key in [AUTO, SORT] {
        let finding = by_key(&first, "issues", "tv", key).unwrap();
        assert!(
            finding["message"]
                .as_str()
                .unwrap()
                .contains("Scoped SAB client")
        );
    }
    assert!(
        by_key(&first, "issues", "tv", SORT).unwrap()["message"]
            .as_str()
            .unwrap()
            .contains("custom sorting")
    );
    let mut legacy = config.clone();
    legacy["misc"]["history_retention_number"] = json!(14);
    legacy["misc"]["enable_movie_sorting"] = json!(1);
    legacy["misc"]["movie_categories"] = json!("movies");
    legacy["sorters"] = json!([]);
    *f.peer.sab_config.lock().unwrap() = legacy;
    let second = f.evaluate(false, false).await;
    assert!(
        by_key(&second, "issues", "movies", SORT).unwrap()["message"]
            .as_str()
            .unwrap()
            .contains("movie sorting")
    );
    for scope in ["tv", "movies"] {
        assert_issue(&second, scope, AUTO, None);
        assert_issue(
            &second,
            scope,
            SORT,
            (scope == "movies").then_some("warning"),
        );
    }
    assert_eq!(
        f.peer.sab_reads.load(Ordering::SeqCst),
        4,
        "cache cannot survive into the next command"
    );

    // An active block changes only this client's movie membership. Its
    // normal status read is skipped while the other unblocked client stays eligible.
    let c = f.db.connect().await.unwrap();
    let id = sab["id"].as_str().unwrap();
    c.execute("INSERT INTO download_client_status(provider_id,media_type,config_revision,escalation_level,initial_failure_at,last_failure_at,disabled_until,next_health_at)
               SELECT id,'movies',revision,1,1,1,unixepoch()+3600,unixepoch()+3600 FROM providers WHERE id=?", [id]).await.unwrap();
    let blocked = f.evaluate(false, false).await;
    assert_issue(
        &blocked,
        "movies",
        "download_client_backoff",
        Some("warning"),
    );
    assert_issue(&blocked, "movies", SORT, None);
    assert_eq!(f.peer.sab_reads.load(Ordering::SeqCst), 5);
    c.execute(
        "DELETE FROM download_client_status WHERE provider_id=? AND media_type='movies'",
        [id],
    )
    .await
    .unwrap();
    drop(c);
    assert_issue(
        &f.evaluate(false, false).await,
        "movies",
        SORT,
        Some("warning"),
    );

    let mut malformed = config.clone();
    malformed["misc"]["enable_movie_sorting"] = json!(true);
    malformed["misc"]["movie_categories"] = json!({"invalid":PRIVATE});
    *f.peer.sab_config.lock().unwrap() = malformed;
    let command = f.enqueue().await;
    let id = command["command_id"].as_str().unwrap();
    f.wait_retry(id).await;
    let failed = f.health().await;
    assert_ne!(
        by_key(&failed, "checks", "movies", SORT).unwrap()["evaluation"],
        "current"
    );
    assert!(
        by_key(&failed, "issues", "movies", SORT).is_some(),
        "unknown sorting must retain its last warning"
    );
    // A retry keeps all selected keys pending. Independent, successful retention
    // evidence must still advance even when sorting could not be decoded.
    let auto = by_key(&failed, "checks", "movies", AUTO).unwrap();
    assert_eq!(auto["observed_generation"], auto["generation"]);
    assert!(auto["last_error"].is_null());
    assert_eq!(
        by_key(&failed, "issues", "movies", AUTO).unwrap()["severity"],
        "warning"
    );
    f.redacted(&failed);
    f.call(
        "POST",
        &format!("/api/v1/health/commands/{id}/cancel"),
        None,
        200,
    )
    .await;

    // Disabling the only conflicting provider resolves both scopes without probing it.
    let reads = f.peer.sab_reads.load(Ordering::SeqCst);
    input.as_object_mut().unwrap().remove("credentials");
    input["revision"] = sab["revision"].clone();
    input["enabled"] = json!(false);
    f.call(
        "PUT",
        &format!("/api/v1/providers/{}", sab["id"].as_str().unwrap()),
        Some(input),
        200,
    )
    .await;
    let disabled = f.evaluate(false, false).await;
    assert_eq!(f.peer.sab_reads.load(Ordering::SeqCst), reads);
    for scope in ["tv", "movies"] {
        assert_issue(&disabled, scope, AUTO, None);
        assert_issue(&disabled, scope, SORT, None);
    }
    f.stop().await;
}

#[tokio::test]
async fn blocked_client_excluded_from_import_conflicts_until_expiry() {
    let f = Fixture::new().await;
    let root = f.path("root");
    f.root("movies", &root).await;
    f.peer.outputs(&format!("{root}/missing"), None, None);
    f.peer.mode.store(5, Ordering::SeqCst);
    for scope in ["tv", "movies"] {
        let path = format!("/api/v1/{scope}/completed-download-handling");
        let settings = f.call("GET", &path, None, 200).await;
        f.call(
            "PUT",
            &path,
            Some(json!({"enabled":true,"revision":settings["revision"]})),
            200,
        )
        .await;
    }
    let c = f.db.connect().await.unwrap();
    let id = f.provider["id"].as_str().unwrap();
    c.execute("INSERT INTO download_client_status(provider_id,media_type,config_revision,escalation_level,initial_failure_at,last_failure_at,disabled_until,next_health_at)
               SELECT id,'movies',revision,1,1,1,unixepoch()+3600,unixepoch()+3600 FROM providers WHERE id=?",
        [id]).await.unwrap();
    let blocked = f.evaluate(true, false).await;
    assert_issue(&blocked, "movies", "download_client_backoff", Some("error"));
    assert_issue(&blocked, "movies", "download_client_communication", None);
    assert_issue(&blocked, "movies", "remote_path_mapping", None);
    assert_issue(&blocked, "movies", AUTO, None);
    assert_issue(&blocked, "tv", "download_client_backoff", None);
    assert_issue(&blocked, "tv", "remote_path_mapping", Some("error"));
    assert_issue(&blocked, "tv", AUTO, Some("warning"));

    // Expiry is a scheduled dependency change; no manual command or provider edit.
    c.execute(
        "UPDATE download_client_status SET disabled_until=unixepoch(),next_health_at=unixepoch()
               WHERE provider_id=? AND media_type='movies'",
        [id],
    )
    .await
    .unwrap();
    let expired = f
        .drive(
            "expired status must recheck affected identities",
            async || {
                let health = f.health().await;
                (check(&health, "movies")["generation"].as_i64().unwrap()
                    > check(&blocked, "movies")["generation"].as_i64().unwrap()
                    && check(&health, "movies")["evaluation"] == "current"
                    && health["active_command"].is_null())
                .then_some(health)
            },
        )
        .await;
    for key in [
        KEY,
        AUTO,
        SORT,
        "remote_path_mapping",
        "download_client_backoff",
    ] {
        let generation = |value: &Value, scope: &str| {
            by_key(value, "checks", scope, key).unwrap()["generation"]
                .as_i64()
                .unwrap()
        };
        assert_eq!(
            generation(&expired, "movies"),
            generation(&blocked, "movies") + 1,
            "{key}"
        );
        assert_eq!(
            generation(&expired, "tv"),
            generation(&blocked, "tv"),
            "{key}"
        );
    }
    assert_issue(&expired, "movies", "download_client_backoff", None);
    assert_issue(&expired, "movies", KEY, Some("warning"));
    assert_issue(&expired, "movies", "remote_path_mapping", Some("error"));
    assert_issue(&expired, "movies", AUTO, Some("warning"));
    f.redacted(&expired);
    // Exactly 14 days of seeding is safe even with the remove action.
    f.peer.mode.store(6, Ordering::SeqCst);
    let recovered = f.evaluate(true, true).await;
    for scope in ["tv", "movies"] {
        assert_issue(&recovered, scope, AUTO, None);
    }
    drop(c);
    f.stop().await;
}
