//! Aria2 JSON-RPC wire contract against an owned mock on 127.0.0.1:0 (never a live aria2c or its
//! default port 6800). Method names, argument shapes, string-typed numbers, the `token:` secret and
//! the `Unauthorized` error follow aria2's published RPC manual; the mock is written from that
//! manual, not recorded from a running aria2.
use axum::{
    Router,
    body::Bytes,
    extract::State,
    response::{IntoResponse, Response},
};
use hrrdarr::{
    api::MediaDomain,
    db::MediaTarget,
    providers::{
        Credentials, ProviderSettings, TorrentLabelScope, TorrentQueuePriority,
        http::{HttpClient, HttpError},
        label_client,
        qbittorrent::{
            AddOutcome, AddSource, Control, DownloadDiagnostic, DownloadQuery, DownloadStatus,
            QbitError, QbitOptions, Reconciliation, SubmissionIdentity,
        },
    },
};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use uuid::Uuid;

const SECRET: &str = "PRIVATE_ARIA2_SECRET";
const DEFAULT_DIR: &str = "/downloads";

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}
/// Independent RFC 4648 encoder for the uploaded `.torrent`.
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
fn torrent(name: &str) -> (Vec<u8>, String) {
    let info = format!(
        "d6:lengthi1048576e4:name{}:{name}12:piece lengthi262144e6:pieces20:{}e",
        name.len(),
        "a".repeat(20)
    );
    let hash = hex(
        ring::digest::digest(&ring::digest::SHA1_FOR_LEGACY_USE_ONLY, info.as_bytes()).as_ref(),
    );
    (
        format!("d8:announce17:http://t.invalid/4:info{info}e").into_bytes(),
        hash,
    )
}

#[derive(Clone)]
struct Dl {
    gid: String,
    status: String,
    hash: String,
    dir: String,
    name: String,
    total: u64,
    completed: u64,
    followed_by: Vec<String>,
    /// (absolute path, length, completed, selected)
    files: Vec<(String, u64, u64, bool)>,
}
fn dl(gid: &str, hash: &str, name: &str, dir: &str, status: &str) -> Dl {
    Dl {
        gid: gid.into(),
        status: status.into(),
        hash: hash.into(),
        dir: dir.into(),
        name: name.into(),
        total: 1048576,
        completed: 524288,
        followed_by: vec![],
        files: vec![(format!("{dir}/{name}"), 1048576, 524288, true)],
    }
}
struct Mock {
    version: String,
    bittorrent: bool,
    secret: bool,
    downloads: Vec<Dl>,
    calls: Vec<(String, Vec<Value>)>,
    next_gid: u32,
    lose_add_response: bool,
    metainfo: Vec<(String, String)>,
    hooks: Vec<Hook>,
}
/// Queue churn injected after the `nth` call of `method` is answered (counted in the call log,
/// so `Fixture::clear` restarts the count). The answered call reflects the state before it.
struct Hook {
    method: &'static str,
    nth: usize,
    action: Box<dyn FnMut(&mut Vec<Dl>) + Send>,
}
#[derive(Clone)]
struct Fixture(Arc<Mutex<Mock>>);
impl Fixture {
    fn calls(&self, method: &str) -> Vec<Vec<Value>> {
        self.0
            .lock()
            .unwrap()
            .calls
            .iter()
            .filter(|(m, _)| m == method)
            .map(|(_, p)| p.clone())
            .collect()
    }
    fn methods(&self) -> Vec<String> {
        self.0
            .lock()
            .unwrap()
            .calls
            .iter()
            .map(|(m, _)| m.clone())
            .collect()
    }
    fn clear(&self) {
        self.0.lock().unwrap().calls.clear();
    }
    fn after(
        &self,
        method: &'static str,
        nth: usize,
        action: impl FnMut(&mut Vec<Dl>) + Send + 'static,
    ) {
        self.0.lock().unwrap().hooks.push(Hook {
            method,
            nth,
            action: Box::new(action),
        });
    }
    fn by_hash(&self, hash: &str) -> Dl {
        self.0
            .lock()
            .unwrap()
            .downloads
            .iter()
            .find(|d| d.hash == hash)
            .cloned()
            .unwrap()
    }
    fn put(&self, d: Dl) {
        self.0.lock().unwrap().downloads.push(d);
    }
}
fn status(d: &Dl, keys: &[Value]) -> Value {
    let mut out = serde_json::Map::new();
    for key in keys {
        let key = key.as_str().unwrap();
        let value = match key {
            "gid" => json!(d.gid),
            "status" => json!(d.status),
            "totalLength" => json!(d.total.to_string()),
            "completedLength" => json!(d.completed.to_string()),
            "uploadLength" => json!("262144"),
            "downloadSpeed" => json!("2048"),
            "uploadSpeed" => json!("64"),
            "infoHash" => json!(d.hash),
            "dir" => json!(d.dir),
            "bittorrent" => {
                if d.name.is_empty() {
                    json!({})
                } else {
                    json!({"info":{"name":d.name}})
                }
            }
            "followedBy" => json!(d.followed_by),
            "errorCode" => json!("0"),
            "seeder" => json!((d.status == "active" && d.completed == d.total).to_string()),
            "files" => json!(
                d.files
                    .iter()
                    .map(
                        |(p, l, c, s)| json!({"index":"1","path":p,"length":l.to_string(),
                    "completedLength":c.to_string(),"selected":s.to_string()})
                    )
                    .collect::<Vec<_>>()
            ),
            other => panic!("unknown key {other}"),
        };
        out.insert(key.into(), value);
    }
    Value::Object(out)
}
async fn handler(State(f): State<Fixture>, body: Bytes) -> Response {
    let mut m = f.0.lock().unwrap();
    let request: Value = serde_json::from_slice(&body).unwrap();
    let id = request["id"].clone();
    let method = request["method"].as_str().unwrap().to_owned();
    let mut params = request["params"].as_array().unwrap().clone();
    let ok = |r: Value| axum::Json(json!({"id":id,"jsonrpc":"2.0","result":r})).into_response();
    let err = |message: &str, code: i64| {
        (
            axum::http::StatusCode::BAD_REQUEST,
            axum::Json(json!({"id":id,"jsonrpc":"2.0","error":{"code":code,"message":message}})),
        )
            .into_response()
    };
    if m.secret {
        if params.first().and_then(Value::as_str) != Some(&format!("token:{SECRET}")) {
            return err("Unauthorized", 1);
        }
        params.remove(0);
    }
    m.calls.push((method.clone(), params.clone()));
    let response = match method.as_str() {
        "aria2.getVersion" => {
            let features = if m.bittorrent {
                vec!["BitTorrent"]
            } else {
                vec!["HTTPS"]
            };
            ok(json!({"version":m.version,"enabledFeatures":features}))
        }
        "aria2.getGlobalOption" => ok(json!({"dir":DEFAULT_DIR,"max-concurrent-downloads":"5"})),
        "aria2.tellActive" => ok(json!(
            m.downloads
                .iter()
                .filter(|d| d.status == "active")
                .map(|d| status(d, params[0].as_array().unwrap()))
                .collect::<Vec<_>>()
        )),
        // Like aria2, honour the `[offset, offset + num)` window of these two listings.
        "aria2.tellWaiting" => ok(json!(
            m.downloads
                .iter()
                .filter(|d| matches!(d.status.as_str(), "waiting" | "paused"))
                .skip(params[0].as_u64().unwrap() as usize)
                .take(params[1].as_u64().unwrap() as usize)
                .map(|d| status(d, params[2].as_array().unwrap()))
                .collect::<Vec<_>>()
        )),
        "aria2.tellStopped" => ok(json!(
            m.downloads
                .iter()
                .filter(|d| matches!(d.status.as_str(), "complete" | "error" | "removed"))
                .skip(params[0].as_u64().unwrap() as usize)
                .take(params[1].as_u64().unwrap() as usize)
                .map(|d| status(d, params[2].as_array().unwrap()))
                .collect::<Vec<_>>()
        )),
        "aria2.tellStatus" => {
            let gid = params[0].as_str().unwrap();
            match m.downloads.iter().find(|d| d.gid == gid) {
                Some(d) => ok(status(d, params[1].as_array().unwrap())),
                None => err("GID not found", 1),
            }
        }
        "aria2.addUri" | "aria2.addTorrent" => {
            let (hash, options) = if method == "aria2.addUri" {
                (
                    params[0][0]
                        .as_str()
                        .unwrap()
                        .split("urn:btih:")
                        .nth(1)
                        .unwrap()[..40]
                        .to_lowercase(),
                    params[1].clone(),
                )
            } else {
                let encoded = params[0].as_str().unwrap();
                (
                    m.metainfo
                        .iter()
                        .find(|(b, _)| b == encoded)
                        .map(|(_, h)| h.clone())
                        .expect("unknown torrent"),
                    params[2].clone(),
                )
            };
            if m.downloads
                .iter()
                .any(|d| d.hash == hash && d.followed_by.is_empty())
            {
                return err("InfoHash is already registered.", 1);
            }
            m.next_gid += 1;
            let gid = format!("{:016x}", m.next_gid);
            let paused = options["pause"] == "true";
            let mut d = dl(
                &gid,
                &hash,
                "Added",
                options["dir"].as_str().unwrap(),
                if paused { "paused" } else { "active" },
            );
            d.completed = 0;
            m.downloads.push(d);
            if m.lose_add_response {
                return axum::http::StatusCode::BAD_GATEWAY.into_response();
            }
            ok(json!(gid))
        }
        "aria2.changePosition" => ok(json!(0)),
        "aria2.pause" | "aria2.unpause" | "aria2.remove" | "aria2.removeDownloadResult" => {
            let gid = params[0].as_str().unwrap().to_owned();
            let Some(i) = m.downloads.iter().position(|d| d.gid == gid) else {
                return err("GID not found", 1);
            };
            match method.as_str() {
                "aria2.pause" => m.downloads[i].status = "paused".into(),
                "aria2.unpause" => m.downloads[i].status = "active".into(),
                "aria2.remove" => {
                    if matches!(
                        m.downloads[i].status.as_str(),
                        "complete" | "error" | "removed"
                    ) {
                        return err("Active Download not found for GID", 1);
                    }
                    m.downloads[i].status = "removed".into();
                }
                _ => {
                    m.downloads.remove(i);
                    return ok(json!("OK"));
                }
            }
            ok(json!(gid))
        }
        _ => err("Unknown method", 1),
    };
    let served = m
        .calls
        .iter()
        .filter(|(called, _)| *called == method)
        .count();
    let mock = &mut *m;
    for hook in mock.hooks.iter_mut() {
        if hook.method == method && hook.nth == served {
            (hook.action)(&mut mock.downloads);
        }
    }
    response
}
async fn fixture() -> (Fixture, String, tokio::task::JoinHandle<()>) {
    let fixture = Fixture(Arc::new(Mutex::new(Mock {
        version: "1.36.0".into(),
        bittorrent: true,
        secret: true,
        downloads: vec![],
        calls: vec![],
        next_gid: 0,
        lose_add_response: false,
        metainfo: vec![],
        hooks: vec![],
    })));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    assert_ne!(listener.local_addr().unwrap().port(), 6800);
    let endpoint = format!("http://{}/jsonrpc", listener.local_addr().unwrap());
    let app = Router::new()
        .route("/jsonrpc", axum::routing::post(handler))
        .with_state(fixture.clone());
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (fixture, endpoint, task)
}
fn scope(label: &str, recent: TorrentQueuePriority, paused: bool) -> TorrentLabelScope {
    TorrentLabelScope {
        category: label.into(),
        imported_category: None,
        directory: None,
        completed_directory: None,
        seed_ratio_percent: None,
        utorrent_initial_state: None,
        recent_priority: recent,
        older_priority: TorrentQueuePriority::Last,
        add_paused: paused,
        tags: None,
    }
}
fn settings(endpoint: &str) -> ProviderSettings {
    ProviderSettings::Aria2 {
        endpoint: endpoint.into(),
        tv: Some(scope("tv-hrr", TorrentQueuePriority::First, false)),
        movies: Some(scope("movies-hrr", TorrentQueuePriority::Last, true)),
    }
}
fn login() -> Credentials {
    Credentials::ApiKey {
        api_key: SECRET.into(),
    }
}
fn query(domain: MediaDomain) -> DownloadQuery {
    DownloadQuery {
        domain,
        offset: 0,
        limit: 100,
        imported: false,
    }
}
fn magnet(hash: &str) -> String {
    format!("magnet:?xt=urn:btih:{hash}&dn=release&tr=http%3A%2F%2Ftracker.invalid%2Fannounce")
}
fn reparse(identity: &SubmissionIdentity) -> SubmissionIdentity {
    serde_json::from_value(serde_json::to_value(identity).unwrap()).unwrap()
}

#[tokio::test]
async fn secret_version_gate_and_default_directory() {
    let (f, endpoint, task) = fixture().await;
    let settings = settings(&endpoint);
    let client = HttpClient::new().unwrap();
    let operation = client.operation(Uuid::new_v4()).unwrap();
    let result = label_client::test_connection(&operation, &settings, Some(&login()))
        .await
        .unwrap();
    assert_eq!(result.client_version, "1.36.0");
    assert_eq!(result.domains, vec![MediaDomain::Tv, MediaDomain::Movies]);
    assert!(
        f.methods()
            .iter()
            .all(|m| !m.starts_with("aria2.add") && m != "aria2.remove"),
        "Test never mutates the client: {:?}",
        f.methods()
    );
    // The secret is the leading `token:` parameter of every call; username/password is not a
    // valid credential kind.
    assert_eq!(
        label_client::test_connection(
            &operation,
            &settings,
            Some(&Credentials::UsernamePassword {
                username: "u".into(),
                password: "p".into()
            })
        )
        .await
        .unwrap_err()
        .error,
        QbitError::InvalidRequest
    );
    assert_eq!(
        label_client::test_connection(&operation, &settings, None)
            .await
            .unwrap_err()
            .error,
        QbitError::Http(HttpError::Authentication)
    );
    let wrong = Credentials::ApiKey {
        api_key: "wrong".into(),
    };
    assert_eq!(
        label_client::test_connection(&operation, &settings, Some(&wrong))
            .await
            .unwrap_err()
            .error,
        QbitError::Http(HttpError::Authentication)
    );
    // Without an RPC secret no credential is needed.
    f.0.lock().unwrap().secret = false;
    label_client::test_connection(&operation, &settings, None)
        .await
        .unwrap();
    f.0.lock().unwrap().version = "1.34.0".into();
    label_client::test_connection(&operation, &settings, None)
        .await
        .unwrap();
    f.0.lock().unwrap().bittorrent = false;
    assert_eq!(
        label_client::test_connection(&operation, &settings, None)
            .await
            .unwrap_err()
            .error,
        QbitError::UnsupportedFeature
    );
    f.0.lock().unwrap().bittorrent = true;
    f.0.lock().unwrap().version = "1.33.99".into();
    assert_eq!(
        label_client::test_connection(&operation, &settings, None)
            .await
            .unwrap_err()
            .error,
        QbitError::UnsupportedVersion
    );
    // A wrong path is a connection failure.
    let wrong_path = ProviderSettings::Aria2 {
        endpoint: endpoint.replace("/jsonrpc", "/elsewhere"),
        tv: Some(scope("tv-hrr", TorrentQueuePriority::Last, false)),
        movies: None,
    };
    assert_eq!(
        label_client::test_connection(&operation, &wrong_path, None)
            .await
            .unwrap_err()
            .error,
        QbitError::Http(HttpError::Transport)
    );
    task.abort();
}

#[tokio::test]
async fn adds_magnet_and_torrent_into_label_subfolders() {
    let (f, endpoint, task) = fixture().await;
    let settings = settings(&endpoint);
    let client = HttpClient::new().unwrap();
    let operation = client.operation(Uuid::new_v4()).unwrap();
    let tv_hash = "0123456789abcdef0123456789abcdef01234567";
    let (bytes, movie_hash) = torrent("Film.2020.1080p");
    f.0.lock()
        .unwrap()
        .metainfo
        .push((b64(&bytes), movie_hash.clone()));
    let tv = label_client::prepare(
        &operation,
        &settings,
        MediaTarget::Episode(7),
        AddSource::Magnet(magnet(tv_hash)),
        true,
        QbitOptions::default(),
    )
    .await
    .unwrap();
    let movie = label_client::prepare(
        &operation,
        &settings,
        MediaTarget::Movie(7),
        AddSource::Torrent {
            filename: "film.torrent".into(),
            bytes: bytes.clone(),
        },
        false,
        QbitOptions::default(),
    )
    .await
    .unwrap();
    f.clear();
    assert_eq!(
        label_client::submit(&operation, &settings, Some(&login()), tv)
            .await
            .unwrap(),
        AddOutcome::Observed {
            hash: tv_hash.into()
        }
    );
    assert_eq!(
        label_client::submit(&operation, &settings, Some(&login()), movie)
            .await
            .unwrap(),
        AddOutcome::Observed {
            hash: movie_hash.clone()
        }
    );
    // Each domain downloads into its own subfolder of aria2's default directory.
    assert_eq!(
        f.calls("aria2.addUri"),
        vec![vec![
            json!([magnet(tv_hash)]),
            json!({"dir":"/downloads/tv-hrr"}),
            json!(0)
        ]]
    );
    assert_eq!(
        f.calls("aria2.addTorrent"),
        vec![vec![
            json!(b64(&bytes)),
            json!([]),
            json!({"dir":"/downloads/movies-hrr","pause":"true"})
        ]]
    );
    // Position is atomic with add: no post-add move of an arbitrary response GID.
    assert!(f.calls("aria2.changePosition").is_empty());
    assert_eq!(f.by_hash(&movie_hash).status, "paused");
    // Each domain observes only its own subfolder.
    let tv_page = label_client::query(
        &operation,
        &settings,
        Some(&login()),
        &query(MediaDomain::Tv),
    )
    .await
    .unwrap();
    assert_eq!(
        tv_page
            .items
            .iter()
            .map(|i| (i.hash.as_str(), i.domain, i.category.as_str()))
            .collect::<Vec<_>>(),
        vec![(tv_hash, MediaDomain::Tv, "tv-hrr")]
    );
    let movie_page = label_client::query(
        &operation,
        &settings,
        Some(&login()),
        &query(MediaDomain::Movies),
    )
    .await
    .unwrap();
    assert_eq!(
        (
            movie_page.items[0].hash.as_str(),
            &movie_page.items[0].status
        ),
        (movie_hash.as_str(), &DownloadStatus::Paused)
    );
    assert_eq!(
        label_client::details(
            &operation,
            &settings,
            Some(&login()),
            &MediaTarget::Movie(7),
            tv_hash
        )
        .await
        .err(),
        Some(QbitError::ScopeConflict)
    );
    // The secret never reaches a projected name.
    let mut leak = dl(
        "00000000000000ff",
        "5555555555555555555555555555555555555555",
        &format!("leak.{SECRET}"),
        "/downloads/tv-hrr",
        "active",
    );
    leak.total = 10;
    leak.completed = 5;
    f.put(leak);
    let page = label_client::query(
        &operation,
        &settings,
        Some(&login()),
        &query(MediaDomain::Tv),
    )
    .await
    .unwrap();
    assert!(!serde_json::to_string(&page).unwrap().contains(SECRET));
    task.abort();
}

#[tokio::test]
async fn duplicates_and_lost_responses_reconcile_by_hash_without_a_second_add() {
    let (f, endpoint, task) = fixture().await;
    let settings = settings(&endpoint);
    let client = HttpClient::new().unwrap();
    let operation = client.operation(Uuid::new_v4()).unwrap();
    let hash = "1111111111111111111111111111111111111111";
    let prepare = |target: MediaTarget, hash: &str| {
        let operation = &operation;
        let settings = &settings;
        let source = AddSource::Magnet(magnet(hash));
        async move {
            label_client::prepare(
                operation,
                settings,
                target,
                source,
                false,
                QbitOptions::default(),
            )
            .await
            .unwrap()
        }
    };
    let first = prepare(MediaTarget::Episode(1), hash).await;
    let identity = reparse(first.identity());
    assert!(matches!(
        label_client::submit(&operation, &settings, Some(&login()), first)
            .await
            .unwrap(),
        AddOutcome::Observed { .. }
    ));
    let again = prepare(MediaTarget::Episode(1), hash).await;
    assert_eq!(
        label_client::submit(&operation, &settings, Some(&login()), again)
            .await
            .unwrap(),
        AddOutcome::AlreadyPresent { hash: hash.into() }
    );
    assert_eq!(f.calls("aria2.addUri").len(), 1);
    assert_eq!(
        label_client::reconcile(&operation, &settings, Some(&login()), &identity)
            .await
            .unwrap(),
        Reconciliation::Observed { hash: hash.into() }
    );
    let foreign = prepare(MediaTarget::Movie(1), hash).await;
    assert_eq!(
        label_client::submit(&operation, &settings, Some(&login()), foreign)
            .await
            .unwrap_err(),
        QbitError::ScopeConflict
    );
    assert_eq!(f.calls("aria2.addUri").len(), 1);

    // Lost response: aria2 accepted the download (into the right subfolder) but the reply never
    // arrived, so reconciliation observes it directly.
    let lost_hash = "2222222222222222222222222222222222222222";
    f.0.lock().unwrap().lose_add_response = true;
    let lost = prepare(MediaTarget::Episode(2), lost_hash).await;
    let lost_identity = reparse(lost.identity());
    assert_eq!(
        label_client::reconcile(&operation, &settings, Some(&login()), &lost_identity)
            .await
            .unwrap(),
        Reconciliation::NotObserved
    );
    assert_eq!(
        label_client::submit(&operation, &settings, Some(&login()), lost)
            .await
            .unwrap_err(),
        QbitError::MutationUnknown
    );
    f.0.lock().unwrap().lose_add_response = false;
    assert_eq!(
        label_client::reconcile(&operation, &settings, Some(&login()), &lost_identity)
            .await
            .unwrap(),
        Reconciliation::Observed {
            hash: lost_hash.into()
        }
    );
    let retry = prepare(MediaTarget::Episode(2), lost_hash).await;
    assert_eq!(
        label_client::submit(&operation, &settings, Some(&login()), retry)
            .await
            .unwrap(),
        AddOutcome::AlreadyPresent {
            hash: lost_hash.into()
        }
    );
    assert_eq!(f.calls("aria2.addUri").len(), 2, "never a second add");
    // The same hash downloading outside any domain subfolder is a visible conflict and aria2's
    // own duplicate refusal is never worked around.
    f.put(dl(
        "00000000000000aa",
        "3333333333333333333333333333333333333333",
        "Mine.Not",
        "/elsewhere",
        "active",
    ));
    let others = prepare(
        MediaTarget::Episode(3),
        "3333333333333333333333333333333333333333",
    )
    .await;
    assert_eq!(
        label_client::submit(&operation, &settings, Some(&login()), others)
            .await
            .unwrap_err(),
        QbitError::ScopeConflict
    );
    assert_eq!(f.calls("aria2.addUri").len(), 2);
    let denied = prepare(
        MediaTarget::Episode(4),
        "4444444444444444444444444444444444444444",
    )
    .await;
    let wrong = Credentials::ApiKey {
        api_key: "wrong".into(),
    };
    assert_eq!(
        label_client::submit(&operation, &settings, Some(&wrong), denied)
            .await
            .unwrap_err(),
        QbitError::Http(HttpError::Authentication)
    );
    assert_eq!(f.calls("aria2.addUri").len(), 2);
    task.abort();
}

#[tokio::test]
async fn status_mapping_isolation_details_and_controls() {
    let (f, endpoint, task) = fixture().await;
    let settings = settings(&endpoint);
    let client = HttpClient::new().unwrap();
    let operation = client.operation(Uuid::new_v4()).unwrap();
    let h = |n: u8| format!("{:040}", n);
    let tv = "/downloads/tv-hrr";
    f.put(dl("0000000000000001", &h(1), "Downloading", tv, "active"));
    let mut seeding = dl("0000000000000002", &h(2), "Seeding", tv, "active");
    seeding.completed = seeding.total;
    f.put(seeding);
    f.put(dl("0000000000000003", &h(3), "Paused", tv, "paused"));
    f.put(dl("0000000000000004", &h(4), "Queued", tv, "waiting"));
    f.put(dl("0000000000000005", &h(5), "Errored", tv, "error"));
    let mut done = dl("0000000000000006", &h(6), "Finished", tv, "complete");
    done.completed = done.total;
    f.put(done);
    f.put(dl(
        "0000000000000007",
        &h(7),
        "Foreign",
        "/downloads/other",
        "active",
    ));
    f.put(dl(
        "0000000000000008",
        &h(8),
        "MovieOne",
        "/downloads/movies-hrr",
        "active",
    ));
    f.put(dl(
        "0000000000000009",
        &h(9),
        "Nested",
        "/downloads/tv-hrr/sub",
        "active",
    ));
    // A magnet still fetching its metadata has no name or size.
    let mut meta = dl("000000000000000a", &h(10), "", tv, "active");
    (meta.total, meta.completed, meta.files) = (0, 0, vec![]);
    f.put(meta);
    // A completed metadata stub is replaced by the real download with the same hash: only the
    // real one is listed.
    let mut stub = dl("000000000000000b", &h(11), "", tv, "complete");
    (stub.total, stub.completed, stub.files, stub.followed_by) =
        (0, 0, vec![], vec!["000000000000000c".into()]);
    f.put(stub);
    f.put(dl("000000000000000c", &h(11), "FromMagnet", tv, "active"));
    // A multi-file torrent: absolute file paths become paths relative to the directory.
    let mut multi = dl("000000000000000d", &h(12), "Multi.Pack", tv, "complete");
    multi.completed = multi.total;
    multi.files = vec![
        (
            format!("{tv}/Multi.Pack/Multi.Pack.S01E01.mkv"),
            1048000,
            1048000,
            true,
        ),
        (format!("{tv}/Multi.Pack/sample.mkv"), 576, 0, false),
    ];
    f.put(multi);
    // A non-BitTorrent download has no info hash and is ignored.
    let mut http = dl("000000000000000e", "", "plain.bin", tv, "active");
    http.hash = String::new();
    f.put(http);

    let page = label_client::query(
        &operation,
        &settings,
        Some(&login()),
        &query(MediaDomain::Tv),
    )
    .await
    .unwrap();
    let status = |n: u8| {
        page.items
            .iter()
            .find(|i| i.hash == h(n))
            .map(|i| (&i.status, &i.diagnostic, i.completed))
            .unwrap()
    };
    assert_eq!(status(1), (&DownloadStatus::Downloading, &None, false));
    let partial = page.items.iter().find(|i| i.hash == h(1)).unwrap();
    assert_eq!((partial.ratio, partial.eta_seconds), (0.25, Some(256)));
    assert_eq!(status(2), (&DownloadStatus::Completed, &None, true));
    let seed = page.items.iter().find(|i| i.hash == h(2)).unwrap();
    assert_eq!((seed.ratio, seed.upload_bytes_per_second), (0.25, 64));
    assert_eq!(status(3), (&DownloadStatus::Paused, &None, false));
    assert_eq!(status(4), (&DownloadStatus::Queued, &None, false));
    assert_eq!(
        status(5),
        (
            &DownloadStatus::Failed,
            &Some(DownloadDiagnostic::Error),
            false
        )
    );
    assert_eq!(status(6), (&DownloadStatus::Completed, &None, true));
    assert_eq!(
        status(10),
        (
            &DownloadStatus::Queued,
            &Some(DownloadDiagnostic::Metadata),
            false
        )
    );
    assert_eq!(
        page.items.iter().filter(|i| i.hash == h(11)).count(),
        1,
        "the stub and its replacement are one download"
    );
    assert_eq!(
        page.items.iter().find(|i| i.hash == h(11)).unwrap().name,
        "FromMagnet"
    );
    assert!(
        page.items
            .iter()
            .all(|i| ![h(7), h(8), h(9)].contains(&i.hash))
    );
    let movies = label_client::query(
        &operation,
        &settings,
        Some(&login()),
        &query(MediaDomain::Movies),
    )
    .await
    .unwrap();
    assert_eq!(
        movies
            .items
            .iter()
            .map(|i| i.hash.clone())
            .collect::<Vec<_>>(),
        vec![h(8)]
    );

    let details = label_client::details(
        &operation,
        &settings,
        Some(&login()),
        &MediaTarget::Episode(1),
        &h(12),
    )
    .await
    .unwrap();
    assert_eq!(details.save_path, tv);
    assert_eq!(
        details
            .files
            .iter()
            .map(|f| (f.name.as_str(), f.priority))
            .collect::<Vec<_>>(),
        vec![
            ("Multi.Pack/Multi.Pack.S01E01.mkv", 1),
            ("Multi.Pack/sample.mkv", 0)
        ]
    );
    assert_eq!(
        label_client::details(
            &operation,
            &settings,
            Some(&login()),
            &MediaTarget::Episode(1),
            &h(7)
        )
        .await
        .err(),
        Some(QbitError::ScopeConflict)
    );

    let control = |target: MediaTarget, hash: String, action: Control| {
        let (operation, settings) = (&operation, &settings);
        async move {
            label_client::control(operation, settings, Some(&login()), &target, &hash, action).await
        }
    };
    assert_eq!(
        control(MediaTarget::Episode(1), h(1), Control::Pause).await,
        Ok(())
    );
    assert_eq!(f.by_hash(&h(1)).status, "paused");
    assert_eq!(
        control(MediaTarget::Episode(1), h(1), Control::Resume).await,
        Ok(())
    );
    assert_eq!(f.by_hash(&h(1)).status, "active");
    for (action, state) in [(Control::Pause, "paused"), (Control::Resume, "active")] {
        control(MediaTarget::Movie(1), h(8), action).await.unwrap();
        assert_eq!(f.by_hash(&h(8)).status, state);
        assert_eq!(f.by_hash(&h(1)).status, "active");
    }
    assert_eq!(
        control(
            MediaTarget::Episode(1),
            h(4),
            Control::Priority { first: true }
        )
        .await,
        Ok(())
    );
    assert_eq!(
        control(MediaTarget::Movie(1), h(1), Control::Pause).await,
        Err(QbitError::ScopeConflict)
    );
    // aria2 cannot delete data over RPC: an explicit refusal, nothing is removed.
    assert_eq!(
        control(
            MediaTarget::Episode(1),
            h(1),
            Control::Remove { delete_files: true }
        )
        .await,
        Err(QbitError::UnsupportedFeature)
    );
    assert!(f.calls("aria2.remove").is_empty());
    // Removing an active download stops it and drops its result; a finished one only its result.
    assert_eq!(
        control(
            MediaTarget::Episode(1),
            h(1),
            Control::Remove {
                delete_files: false
            }
        )
        .await,
        Ok(())
    );
    assert_eq!(
        control(
            MediaTarget::Episode(1),
            h(6),
            Control::Remove {
                delete_files: false
            }
        )
        .await,
        Ok(())
    );
    assert_eq!(f.calls("aria2.removeDownloadResult").len(), 2);
    assert_eq!(
        f.calls("aria2.remove"),
        vec![vec![json!("0000000000000001")]]
    );
    assert_eq!(f.by_hash(&h(7)).status, "active");
    assert_eq!(f.by_hash(&h(8)).status, "active");
    task.abort();
}

#[tokio::test]
async fn stale_or_ambiguous_gid_never_authorizes_files_or_controls() {
    let (f, endpoint, task) = fixture().await;
    let settings = settings(&endpoint);
    let client = HttpClient::new().unwrap();
    let op = client.operation(Uuid::new_v4()).unwrap();
    let gid = "00000000000000a1";
    for (_, target, dir, hash) in targets() {
        let reset = || {
            let mut mock = f.0.lock().unwrap();
            mock.hooks.clear();
            mock.calls.clear();
            mock.downloads = vec![dl(gid, hash, "Owned", dir, "active")];
        };
        reset();
        // GIDs can be recycled. The directory and file names still match the first observation.
        f.after("aria2.tellStopped", 1, |ds| ds[0].hash = "f".repeat(40));
        assert!(
            label_client::details(&op, &settings, Some(&login()), &target, hash)
                .await
                .is_err()
        );
        reset();
        f.after("aria2.tellStopped", 1, |ds| {
            ds[0].dir = "/downloads/other".into()
        });
        assert!(
            label_client::control(
                &op,
                &settings,
                Some(&login()),
                &target,
                hash,
                Control::Pause
            )
            .await
            .is_err()
        );
        assert!(f.calls("aria2.pause").is_empty());
        reset();
        f.put(dl("00000000000000b2", hash, "Duplicate", dir, "paused"));
        assert_eq!(
            label_client::control(
                &op,
                &settings,
                Some(&login()),
                &target,
                hash,
                Control::Pause
            )
            .await,
            Err(QbitError::ScopeConflict)
        );
        assert!(f.calls("aria2.pause").is_empty());
        reset();
        f.0.lock().unwrap().downloads[0].files[0].0 = "/downloads/other/Owned".into();
        assert_eq!(
            label_client::details(&op, &settings, Some(&login()), &target, hash)
                .await
                .err(),
            Some(QbitError::InvalidResponse)
        );
        reset();
        f.0.lock().unwrap().downloads[0].gid = "a1".into();
        assert!(
            label_client::control(
                &op,
                &settings,
                Some(&login()),
                &target,
                hash,
                Control::Pause
            )
            .await
            .is_err()
        );
        assert!(f.calls("aria2.pause").is_empty(), "never use a GID prefix");
    }
    task.abort();
}

#[tokio::test]
async fn successful_add_reply_must_name_the_listed_download() {
    let (f, endpoint, task) = fixture().await;
    let settings = settings(&endpoint);
    let client = HttpClient::new().unwrap();
    let op = client.operation(Uuid::new_v4()).unwrap();
    let (_, target, _, hash) = targets().into_iter().next().unwrap();
    let prepared = label_client::prepare(
        &op,
        &settings,
        target,
        AddSource::Magnet(magnet(hash)),
        true,
        QbitOptions::default(),
    )
    .await
    .unwrap();
    // The hash is present in the expected directory, but the reply names a different GID.
    f.after("aria2.addUri", 1, |ds| {
        ds[0].gid = "000000000000ff01".into()
    });
    assert_eq!(
        label_client::submit(&op, &settings, Some(&login()), prepared).await,
        Err(QbitError::MutationUnknown)
    );
    assert_eq!(f.calls("aria2.addUri").len(), 1);
    assert!(f.calls("aria2.changePosition").is_empty());

    // An explicit metadata-to-torrent edge, not the directory, can justify a different GID.
    let (_, target, _, hash) = targets().into_iter().nth(1).unwrap();
    let next = label_client::prepare(
        &op,
        &settings,
        target,
        AddSource::Magnet(magnet(hash)),
        false,
        QbitOptions::default(),
    )
    .await
    .unwrap();
    f.after("aria2.addUri", 2, |ds| {
        let mut child = ds.last().unwrap().clone();
        child.gid = "000000000000ff02".into();
        let parent = ds.last_mut().unwrap();
        parent.status = "complete".into();
        parent.followed_by = vec![child.gid.clone()];
        ds.push(child);
    });
    assert_eq!(
        label_client::submit(&op, &settings, Some(&login()), next).await,
        Ok(AddOutcome::Observed { hash: hash.into() })
    );
    task.abort();
}

#[tokio::test]
async fn paginated_shared_queues_reconcile_later_waiting_and_stopped_downloads() {
    let (f, endpoint, task) = fixture().await;
    let settings = settings(&endpoint);
    let client = HttpClient::new().unwrap();
    for (status, method) in [
        ("paused", "aria2.tellWaiting"),
        ("complete", "aria2.tellStopped"),
    ] {
        f.0.lock().unwrap().downloads.clear();
        for n in 0..1002 {
            f.put(dl(
                &format!("{:016x}", n + 1),
                &format!("{n:040x}"),
                "Queued",
                if n % 2 == 0 {
                    "/downloads/tv-hrr"
                } else {
                    "/downloads/movies-hrr"
                },
                status,
            ));
        }
        for (domain, target, n) in [
            (MediaDomain::Tv, MediaTarget::Episode(1), 1000),
            (MediaDomain::Movies, MediaTarget::Movie(1), 1001),
        ] {
            let operation = client.operation(Uuid::new_v4()).unwrap();
            let hash = format!("{n:040x}");
            let prepared = label_client::prepare(
                &operation,
                &settings,
                target,
                AddSource::Magnet(magnet(&hash)),
                false,
                QbitOptions::default(),
            )
            .await
            .unwrap();
            f.clear();
            assert_eq!(
                label_client::reconcile(&operation, &settings, Some(&login()), prepared.identity())
                    .await
                    .unwrap(),
                Reconciliation::Observed { hash: hash.clone() },
                "later {status} rows in {domain:?} must not be treated as absent",
            );
            assert_eq!(
                f.calls(method)
                    .iter()
                    .map(|p| p[0].clone())
                    .collect::<Vec<_>>(),
                vec![json!(0), json!(1000)]
            );
            let mut request = query(domain);
            request.offset = 500;
            let page = label_client::query(&operation, &settings, Some(&login()), &request)
                .await
                .unwrap();
            assert_eq!(
                page.items.len(),
                1,
                "each domain retains its 501st download"
            );
            assert_eq!(page.items[0].hash, hash);
            assert_eq!(page.next_offset, None);
        }
    }
    task.abort();
}

#[tokio::test]
async fn oversized_non_torrent_queue_is_an_error_not_an_absent_submission() {
    let (f, endpoint, task) = fixture().await;
    let settings = settings(&endpoint);
    let client = HttpClient::new().unwrap();
    let operation = client.operation(Uuid::new_v4()).unwrap();
    let prepared = label_client::prepare(
        &operation,
        &settings,
        MediaTarget::Episode(1),
        AddSource::Magnet(magnet("1111111111111111111111111111111111111111")),
        false,
        QbitOptions::default(),
    )
    .await
    .unwrap();
    // Skipped HTTP downloads still consume the enumeration budget.
    for n in 0..8193 {
        f.put(dl(
            &format!("{n:016x}"),
            "",
            "plain.bin",
            "/downloads",
            "waiting",
        ));
    }
    assert_eq!(
        label_client::reconcile(&operation, &settings, Some(&login()), prepared.identity()).await,
        Err(QbitError::Http(HttpError::ResponseTooLarge)),
    );
    assert_eq!(f.calls("aria2.tellWaiting").len(), 9);
    task.abort();
}

/// GIDs are unique per aria2 download; fixtures must not reuse one across rows or lists.
fn next_gid() -> String {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0x1_0000_0000);
    format!(
        "{:016x}",
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    )
}
/// Unrelated HTTP and torrent downloads (outside every label folder) still consume inventory windows.
fn fill(f: &Fixture, count: u32, status: &str) {
    for n in 0..count {
        let gid = next_gid();
        f.put(dl(
            &gid,
            &if n % 2 == 0 {
                String::new()
            } else {
                format!("{gid:0>40}")
            },
            "Filler",
            "/downloads/other",
            status,
        ));
    }
}
#[tokio::test]
async fn listings_page_through_every_window_and_fail_beyond_the_resource_bound() {
    let (f, endpoint, task) = fixture().await;
    let settings = settings(&endpoint);
    let client = HttpClient::new().unwrap();
    let tv = "/downloads/tv-hrr";
    // Reasoning: aria2 answers tellWaiting/tellStopped with at most `num` entries from `offset`;
    // a download that sits past the first 1000 must still be listed, not silently dropped.
    fill(&f, 1500, "waiting");
    f.put(dl(
        "00000000000000a1",
        &format!("{:040}", 1),
        "LateQueued",
        tv,
        "waiting",
    ));
    fill(&f, 1100, "complete");
    let mut late = dl(
        "00000000000000a2",
        &format!("{:040}", 2),
        "LateDone",
        tv,
        "complete",
    );
    late.completed = late.total;
    f.put(late);
    let page = label_client::query(
        &client.operation(Uuid::new_v4()).unwrap(),
        &settings,
        Some(&login()),
        &query(MediaDomain::Tv),
    )
    .await
    .unwrap();
    let names: Vec<_> = page.items.iter().map(|i| i.name.as_str()).collect();
    assert!(names.contains(&"LateQueued"), "{names:?}");
    assert!(names.contains(&"LateDone"), "{names:?}");
    assert!(
        f.calls("aria2.tellWaiting")
            .iter()
            .any(|p| p[0].as_u64() == Some(1000)),
        "the second waiting window is requested"
    );
    assert!(
        f.calls("aria2.tellStopped")
            .iter()
            .any(|p| p[0].as_u64() == Some(1000)),
        "the second stopped window is requested"
    );
    // The per-hash path must find the completed torrent past the first window too.
    let late_details = label_client::details(
        &client.operation(Uuid::new_v4()).unwrap(),
        &settings,
        Some(&login()),
        &MediaTarget::Episode(1),
        &format!("{:040}", 2),
    )
    .await
    .unwrap();
    assert_eq!(late_details.item.name, "LateDone");
    // Past the resource bound the inventory is refused instead of returned partially.
    fill(&f, 7000, "waiting");
    let result = label_client::query(
        &client.operation(Uuid::new_v4()).unwrap(),
        &settings,
        Some(&login()),
        &query(MediaDomain::Tv),
    )
    .await;
    assert!(
        matches!(result, Err(QbitError::Http(HttpError::ResponseTooLarge))),
        "an oversized listing must fail closed"
    );
    assert!(matches!(
        label_client::details(
            &client.operation(Uuid::new_v4()).unwrap(),
            &settings,
            Some(&login()),
            &MediaTarget::Episode(1),
            &format!("{:040}", 2),
        )
        .await,
        Err(QbitError::Http(HttpError::ResponseTooLarge))
    ));
    task.abort();
}

// ---- Queue churn while paginating (issue #48) ----
// Reasoning: aria2 pagination is offset-based and the three lists are separate requests. A
// download that moves behind an already-read offset, or into a list that was already read, is
// missing from that pass although it exists. These mocks inject exactly that churn between
// requests; the mock is written from aria2's RPC manual, not recorded from a live aria2c, so
// they show the handling is deterministic, not that a live aria2 queue behaves this way.
fn targets() -> [(MediaDomain, MediaTarget, &'static str, &'static str); 2] {
    [
        (
            MediaDomain::Tv,
            MediaTarget::Episode(1),
            "/downloads/tv-hrr",
            "00000000000000000000000000000000000000a1",
        ),
        (
            MediaDomain::Movies,
            MediaTarget::Movie(1),
            "/downloads/movies-hrr",
            "00000000000000000000000000000000000000b2",
        ),
    ]
}
/// 1,000 foreign rows of `status` followed by the target at index 1,000 (the second window).
fn late_target(f: &Fixture, status: &str, dir: &str, hash: &str) {
    f.0.lock().unwrap().downloads.clear();
    f.clear();
    fill(f, 1000, status);
    let mut target = dl("00000000000000a1", hash, "LateTarget", dir, status);
    target.completed = if status == "complete" {
        target.total
    } else {
        0
    };
    f.put(target);
}
/// Reconciles the target whose info hash is `hash` (one of `targets()`).
async fn reconcile_hash(endpoint: &str, hash: &str) -> Result<Reconciliation, QbitError> {
    let target = targets()
        .into_iter()
        .find(|t| t.3 == hash)
        .map(|t| t.1)
        .unwrap();
    let settings = settings(endpoint);
    let client = HttpClient::new().unwrap();
    let operation = client.operation(Uuid::new_v4()).unwrap();
    let prepared = label_client::prepare(
        &operation,
        &settings,
        target,
        AddSource::Magnet(magnet(hash)),
        false,
        QbitOptions::default(),
    )
    .await
    .unwrap();
    label_client::reconcile(&operation, &settings, Some(&login()), prepared.identity()).await
}

#[tokio::test]
async fn an_earlier_entry_leaving_between_pages_does_not_hide_a_waiting_or_stopped_target() {
    let (f, endpoint, task) = fixture().await;
    for (status, method) in [
        ("waiting", "aria2.tellWaiting"),
        ("complete", "aria2.tellStopped"),
    ] {
        for (domain, _, dir, hash) in targets() {
            // Removal (a finished result pruned, a waiting download cancelled): the target
            // slides to index 999 after the first window was read, so the second window is empty.
            late_target(&f, status, dir, hash);
            f.after(method, 1, |downloads| {
                downloads.remove(0);
            });
            assert_eq!(
                reconcile_hash(&endpoint, hash).await,
                Ok(Reconciliation::Observed { hash: hash.into() }),
                "{status} removal in {domain:?}: absence must not be concluded from the first scan"
            );
            assert!(
                f.calls(method).len() >= 3,
                "the queue was scanned again after the shift: {}",
                f.calls(method).len()
            );
            f.0.lock().unwrap().hooks.clear();

            // Move to the end (changePosition POS_END): the moved row is listed twice, which is
            // itself proof the queue shifted under the pagination.
            late_target(&f, status, dir, hash);
            f.after(method, 1, |downloads| {
                let first = downloads.remove(0);
                downloads.push(first);
            });
            assert_eq!(
                reconcile_hash(&endpoint, hash).await,
                Ok(Reconciliation::Observed { hash: hash.into() }),
                "{status} move in {domain:?}"
            );
            f.0.lock().unwrap().hooks.clear();
        }
    }
    task.abort();
}

#[tokio::test]
async fn a_download_starting_between_the_active_and_waiting_reads_is_still_observed() {
    let (f, endpoint, task) = fixture().await;
    for (domain, _, dir, hash) in targets() {
        // Hook ordinals count the fixture's cumulative call log; start each domain from zero so
        // its transition really fires.
        f.clear();
        // Both domains share the client; the other domain's queued download is unaffected.
        for (_, _, other_dir, other_hash) in targets().iter().filter(|t| t.3 != hash) {
            f.put(dl(
                "00000000000000c3",
                other_hash,
                "Neighbour",
                other_dir,
                "active",
            ));
        }
        f.put(dl("00000000000000a1", hash, "Starting", dir, "waiting"));
        // The queue promotes the target after `tellActive` was answered and before `tellWaiting`.
        f.after("aria2.tellActive", 1, |downloads| {
            for d in downloads.iter_mut().filter(|d| d.name == "Starting") {
                d.status = "active".into();
            }
        });
        assert_eq!(
            reconcile_hash(&endpoint, hash).await,
            Ok(Reconciliation::Observed { hash: hash.into() }),
            "waiting -> active transition in {domain:?}"
        );
        assert!(
            f.calls("aria2.tellActive").len() >= 2,
            "the promotion hook fired and the queue was read again in {domain:?}"
        );
        f.0.lock().unwrap().hooks.clear();
        f.0.lock().unwrap().downloads.clear();
    }
    task.abort();
}

#[tokio::test]
async fn a_full_listing_after_an_earlier_entry_leaves_still_includes_the_late_entry() {
    let (f, endpoint, task) = fixture().await;
    let settings = settings(&endpoint);
    let client = HttpClient::new().unwrap();
    let (_, _, dir, hash) = targets().into_iter().next().unwrap();
    late_target(&f, "waiting", dir, hash);
    // The first row leaves after the first window was read: the target slides to index 999 and
    // the second window is empty, so that pass lists 1,000 rows without a duplicate GID. The
    // listing must not be returned on that evidence alone.
    f.after("aria2.tellWaiting", 1, |downloads| {
        downloads.remove(0);
    });
    let page = label_client::query(
        &client.operation(Uuid::new_v4()).unwrap(),
        &settings,
        Some(&login()),
        &query(MediaDomain::Tv),
    )
    .await
    .unwrap();
    assert!(
        page.items.iter().any(|i| i.name == "LateTarget"),
        "the late entry is listed"
    );
    assert!(
        f.calls("aria2.tellWaiting").len() >= 4,
        "two matching passes were read: {}",
        f.calls("aria2.tellWaiting").len()
    );
    task.abort();
}

#[tokio::test]
async fn churn_that_never_settles_is_a_bounded_retryable_error_not_a_confirmed_absence() {
    let (f, endpoint, task) = fixture().await;
    let (_, _, dir, hash) = targets().into_iter().next().unwrap();
    late_target(&f, "waiting", dir, hash);
    // Every pass hides the target the same way: the first window is read with the target at
    // 1,000, an earlier row leaves, and a new row is queued at the front before the next pass.
    for pass in 1..=8 {
        f.after("aria2.tellWaiting", 2 * pass - 1, |downloads| {
            downloads.remove(0);
        });
        f.after("aria2.tellWaiting", 2 * pass, |downloads| {
            downloads.insert(
                0,
                dl(
                    &next_gid(),
                    &format!("{:040x}", downloads.len() + 0x9000),
                    "Newcomer",
                    "/downloads/other",
                    "waiting",
                ),
            );
        });
    }
    assert_eq!(
        reconcile_hash(&endpoint, hash).await,
        Err(QbitError::Unstable)
    );
    // Four passes of two windows: the retry budget, not a polling loop.
    assert_eq!(f.calls("aria2.tellWaiting").len(), 8);
    assert!(f.calls("aria2.addUri").is_empty() && f.calls("aria2.addTorrent").is_empty());
    task.abort();
}

#[tokio::test]
async fn stable_absence_is_confirmed_by_an_identical_rescan_and_unrelated_churn_is_tolerated() {
    let (f, endpoint, task) = fixture().await;
    let (_, _, dir, hash) = targets().into_iter().next().unwrap();
    f.put(dl(
        "00000000000000d4",
        "00000000000000000000000000000000000000d4",
        "Other",
        "/downloads/other",
        "active",
    ));
    f.clear();
    assert_eq!(
        reconcile_hash(&endpoint, hash).await,
        Ok(Reconciliation::NotObserved),
        "a quiet queue without the target is absent"
    );
    assert_eq!(
        f.calls("aria2.tellActive").len(),
        2,
        "absence needs the second identical scan"
    );

    // An unrelated download is added after the first pass: the second pass differs, the third
    // agrees with it, and absence is then confirmed rather than reported as unstable.
    f.clear();
    f.after("aria2.tellStopped", 1, |downloads| {
        downloads.push(dl(
            "00000000000000e5",
            "00000000000000000000000000000000000000e5",
            "Unrelated",
            "/downloads/other",
            "waiting",
        ));
    });
    assert_eq!(
        reconcile_hash(&endpoint, hash).await,
        Ok(Reconciliation::NotObserved)
    );
    assert_eq!(f.calls("aria2.tellActive").len(), 3);
    f.0.lock().unwrap().hooks.clear();

    // A present target needs a single pass: presence is observed, never inferred.
    f.put(dl("00000000000000a1", hash, "Here", dir, "active"));
    f.clear();
    assert_eq!(
        reconcile_hash(&endpoint, hash).await,
        Ok(Reconciliation::Observed { hash: hash.into() })
    );
    assert_eq!(f.calls("aria2.tellActive").len(), 1);
    task.abort();
}
