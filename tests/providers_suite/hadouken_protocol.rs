//! Owned JSON-RPC responder. Only the category owning a hash may operate on it.
use axum::{
    Json, Router,
    http::{HeaderMap, StatusCode, Uri},
    response::IntoResponse,
};
use hrrdarr::{
    db::MediaTarget,
    providers::{
        Credentials, ProviderSettings,
        http::HttpClient,
        label_client::{control, details, prepare, reconcile, submit, test_connection},
        qbittorrent::{
            AddOutcome, AddSource, Control, DownloadStatus, QbitError, QbitOptions, Reconciliation,
            SubmissionIdentity,
        },
    },
};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use uuid::Uuid;
#[derive(Default)]
struct Fixture {
    version: String,
    rows: Vec<Value>,
    mismatch: bool,
    actions: Vec<String>,
    adds: Vec<Value>,
    next_add: Option<(Value, Value)>,
    priority_reply: Value,
    unsupported: bool,
}

pub(super) struct Daemon {
    pub(super) endpoint: String,
    state: Arc<Mutex<Fixture>>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Daemon {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Daemon {
    pub(super) fn set_version(&self, version: &str) {
        self.state.lock().unwrap().version = version.into();
    }

    pub(super) fn assert_read_only(&self) {
        let s = self.state.lock().unwrap();
        assert!(s.adds.is_empty() && s.actions.is_empty());
    }
}

fn credentials() -> Credentials {
    Credentials::UsernamePassword {
        username: "testuser".into(),
        password: "testpass".into(),
    }
}

fn row(hash: &str, label: &str, flags: u64) -> Value {
    json!([
        hash, flags, "Harbor", 444, 1000, 444, 666, 0, 0, 0, 0, label, 0, 0, 0, 0, 0, 0, 0, "", "",
        "", "", 0, 0, "", "/remote"
    ])
}

pub(super) async fn daemon() -> Daemon {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/prefix", listener.local_addr().unwrap());
    let state = Arc::new(Mutex::new(Fixture {
        version: "5.1".into(),
        priority_reply: json!(true),
        ..Default::default()
    }));
    let shared = state.clone();
    let router = Router::new().fallback(
        move |uri: Uri, headers: HeaderMap, Json(rpc): Json<Value>| {
            let shared = shared.clone();
            async move {
                assert_eq!(uri.path(), "/prefix/api");
                assert_eq!(rpc["jsonrpc"], "2.0");
                if headers.get("authorization").and_then(|v| v.to_str().ok())
                    != Some("Basic dGVzdHVzZXI6dGVzdHBhc3M=")
                {
                    return (StatusCode::UNAUTHORIZED, "PRIVATE_HADOUKEN_FAILURE").into_response();
                }
                let mut s = shared.lock().unwrap();
                let p = &rpc["params"];
                let result = match rpc["method"].as_str().unwrap() {
                    "core.getSystemInfo" => json!({"versions":{"hadouken":s.version}}),
                    "webui.getSettings" => json!({"bittorrent.defaultSavePath":"/remote"}),
                    "webui.list" => json!({"torrents":s.rows}),
                    "webui.getFiles" => {
                        let id = if s.mismatch {
                            json!("f".repeat(40))
                        } else {
                            p[0].clone()
                        };
                        json!({"files":[id,[["Harbor.mkv",444,444,1],["skip.nfo",4,0,0]]]})
                    }
                    "webui.addTorrent" => {
                        s.adds.push(p.clone());
                        let (row, reply) = s.next_add.take().expect("unplanned add");
                        s.rows.push(row);
                        reply
                    }
                    "webui.perform" => {
                        let action = p[0].as_str().unwrap();
                        s.actions.push(action.into());
                        if s.unsupported {
                            return Json(json!({"jsonrpc":"2.0","id":rpc["id"],
                                "error":{"code":-32601,"message":"PRIVATE_HADOUKEN_FAILURE"}}))
                            .into_response();
                        }
                        let hash = p[1][0].as_str().unwrap();
                        assert_eq!(p[1], json!([hash]));
                        let at = s
                            .rows
                            .iter()
                            .position(|v| v[0].as_str().unwrap().eq_ignore_ascii_case(hash))
                            .unwrap();
                        match action {
                            "pause" => s.rows[at][1] = json!(32),
                            "start" => s.rows[at][1] = json!(1),
                            "remove" | "removedata" => {
                                s.rows.remove(at);
                            }
                            "queuetop" | "queuebottom" => {
                                return Json(json!({"jsonrpc":"2.0","id":rpc["id"],
                                    "result":s.priority_reply}))
                                .into_response();
                            }
                            _ => panic!("unexpected action"),
                        }
                        json!(true)
                    }
                    other => panic!("unexpected RPC {other}"),
                };
                Json(json!({"jsonrpc":"2.0","id":rpc["id"],"result":result})).into_response()
            }
        },
    );
    let task = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    Daemon {
        endpoint,
        state,
        task,
    }
}

#[tokio::test]
async fn version_hash_echo_label_and_controls() {
    let server = daemon().await;
    let state = &server.state;
    server.set_version("5.0.9");
    let config: ProviderSettings = serde_json::from_value(json!({
        "implementation":"hadouken","endpoint":server.endpoint,
        "tv":{"category":"series"},"movies":{"category":"films"}
    }))
    .unwrap();
    let credentials = credentials();
    let auth = Some(&credentials);
    let client = HttpClient::new().unwrap();
    let operation = || client.operation(Uuid::new_v4()).unwrap();
    assert!(test_connection(&operation(), &config, None).await.is_err());
    assert_eq!(
        test_connection(&operation(), &config, auth)
            .await
            .unwrap_err()
            .error,
        QbitError::UnsupportedVersion
    );
    server.set_version("5.1.0");
    assert_eq!(
        test_connection(&operation(), &config, auth)
            .await
            .unwrap()
            .domains
            .len(),
        2
    );
    for (label, target, other, hash, delete_files) in [
        (
            "series",
            MediaTarget::Episode(7),
            MediaTarget::Movie(7),
            "a".repeat(40),
            false,
        ),
        (
            "films",
            MediaTarget::Movie(7),
            MediaTarget::Episode(7),
            "b".repeat(40),
            true,
        ),
    ] {
        state.lock().unwrap().rows.push(row(&hash, label, 1));
        assert_eq!(
            control(
                &operation(),
                &config,
                auth,
                &other,
                &hash,
                Control::Remove { delete_files: true }
            )
            .await,
            Err(QbitError::ScopeConflict)
        );
        state.lock().unwrap().mismatch = true;
        assert!(matches!(
            details(&operation(), &config, auth, &target, &hash).await,
            Err(QbitError::ScopeConflict)
        ));
        state.lock().unwrap().mismatch = false;
        let files = details(&operation(), &config, auth, &target, &hash)
            .await
            .unwrap()
            .files;
        assert_eq!(files[0].name, "Harbor.mkv");
        assert_eq!(files[1].priority, 0);
        for action in [
            Control::Pause,
            Control::Resume,
            Control::Priority { first: true },
            Control::Priority { first: false },
            Control::Remove { delete_files },
        ] {
            control(&operation(), &config, auth, &target, &hash, action)
                .await
                .unwrap();
        }
    }
    assert_eq!(
        state.lock().unwrap().actions,
        [
            "pause",
            "start",
            "queuetop",
            "queuebottom",
            "remove",
            "pause",
            "start",
            "queuetop",
            "queuebottom",
            "removedata"
        ]
    );
}

const TV: &str = "abcdef0123456789abcdef0123456789abcdef01";
const MOVIE: &str = "a2af44211961ffed45cf943dfe8f62df49e36ba6";
const TORRENT: &[u8] = b"d4:infod6:lengthi444e4:name10:Harbor.mkv12:piece lengthi16384e6:pieces20:abcdefghijklmnopqrstee";

fn config(server: &Daemon) -> ProviderSettings {
    serde_json::from_value(json!({
        "implementation":"hadouken","endpoint":server.endpoint,
        "tv":{"category":"sonarr-tv","recent_priority":"first"},
        "movies":{"category":"radarr","add_paused":true}
    }))
    .unwrap()
}

#[tokio::test]
async fn version_floor_fences_submission_and_control_even_after_a_successful_probe() {
    let server = daemon().await;
    let settings = config(&server);
    let client = HttpClient::new().unwrap();
    let op = || client.operation(Uuid::new_v4()).unwrap();
    let credentials = credentials();
    let auth = Some(&credentials);
    test_connection(&op(), &settings, auth).await.unwrap();
    server
        .state
        .lock()
        .unwrap()
        .rows
        .push(row(MOVIE, "radarr", 1));
    for (version, expected) in [
        ("5.0.99.8", QbitError::UnsupportedVersion),
        ("+5.1.0", QbitError::InvalidResponse),
        ("5.1.rc", QbitError::InvalidResponse),
    ] {
        server.set_version(version);
        let prepared = prepare(
            &op(),
            &settings,
            MediaTarget::Episode(7),
            AddSource::Magnet(format!("magnet:?xt=urn:btih:{TV}")),
            true,
            QbitOptions::default(),
        )
        .await
        .unwrap();
        assert_eq!(
            submit(&op(), &settings, auth, prepared).await,
            Err(expected)
        );
        assert_eq!(
            control(
                &op(),
                &settings,
                auth,
                &MediaTarget::Movie(7),
                MOVIE,
                Control::Remove { delete_files: true },
            )
            .await,
            Err(expected)
        );
        server.assert_read_only();
    }
}

#[tokio::test]
async fn tv_magnet_and_movie_file_reconcile_only_their_named_hash_and_label() {
    let server = daemon().await;
    let settings = config(&server);
    let client = HttpClient::new().unwrap();
    let op = || client.operation(Uuid::new_v4()).unwrap();
    let credentials = credentials();
    let auth = Some(&credentials);
    let magnet = format!("magnet:?xt=urn:btih:{TV}&dn=PRIVATE_TRACKER");
    for (target, source, hash, label, flags, reply) in [
        (
            MediaTarget::Episode(7),
            AddSource::Magnet(magnet.clone()),
            TV,
            "sonarr-tv",
            1,
            Value::Null,
        ),
        (
            MediaTarget::Movie(7),
            AddSource::Torrent {
                filename: "Harbor.torrent".into(),
                bytes: TORRENT.to_vec(),
            },
            MOVIE,
            "radarr",
            32,
            json!(MOVIE.to_uppercase()),
        ),
    ] {
        let prepared = prepare(
            &op(),
            &settings,
            target,
            source,
            true,
            QbitOptions::default(),
        )
        .await
        .unwrap();
        let saved = serde_json::to_string(prepared.identity()).unwrap();
        assert!(!saved.contains("PRIVATE_TRACKER"));
        let identity: SubmissionIdentity = serde_json::from_str(&saved).unwrap();
        assert_eq!(identity.hashes(), [hash]);
        assert_eq!(
            reconcile(&op(), &settings, auth, &identity).await,
            Ok(Reconciliation::NotObserved)
        );
        server.state.lock().unwrap().next_add =
            Some((row(&hash.to_uppercase(), label, flags), reply));
        assert_eq!(
            submit(&op(), &settings, auth, prepared).await,
            Ok(AddOutcome::Observed { hash: hash.into() })
        );
        assert_eq!(
            reconcile(&op(), &settings, auth, &identity).await,
            Ok(Reconciliation::Observed { hash: hash.into() })
        );
        let observed = details(&op(), &settings, auth, identity.target(), hash)
            .await
            .unwrap()
            .item;
        assert_eq!(observed.hash, hash);
        assert_eq!(observed.category, label);
        assert_eq!(observed.ratio, 1.5);
        assert!(observed.completed);
        server.state.lock().unwrap().rows.last_mut().unwrap()[11] = json!("foreign");
        assert_eq!(
            reconcile(&op(), &settings, auth, &identity).await,
            Err(QbitError::ScopeConflict)
        );
        server.state.lock().unwrap().rows.last_mut().unwrap()[11] = json!(label);
    }
    let s = server.state.lock().unwrap();
    assert_eq!(s.actions, ["queuetop"]);
    assert_eq!(
        s.adds,
        [
            json!(["url", magnet, {"label":"sonarr-tv","paused":false}]),
            json!(["file", "ZDQ6aW5mb2Q2Omxlbmd0aGk0NDRlNDpuYW1lMTA6SGFyYm9yLm1rdjEyOnBpZWNlIGxlbmd0aGkxNjM4NGU2OnBpZWNlczIwOmFiY2RlZmdoaWprbG1ub3BxcnN0ZWU=", {"label":"radarr","paused":true}]),
        ]
    );
}

#[tokio::test]
async fn file_acknowledgment_must_match_before_priority_or_ownership() {
    let server = daemon().await;
    let settings = config(&server);
    let client = HttpClient::new().unwrap();
    let op = || client.operation(Uuid::new_v4()).unwrap();
    let credentials = credentials();
    let auth = Some(&credentials);
    for (reply, label) in [
        (Value::Null, "sonarr-tv"),
        (json!(TV), "sonarr-tv"),
        (json!(MOVIE), "radarr"),
    ] {
        {
            let mut s = server.state.lock().unwrap();
            s.rows.clear();
            s.next_add = Some((row(MOVIE, label, 1), reply));
        }
        let prepared = prepare(
            &op(),
            &settings,
            MediaTarget::Episode(7),
            AddSource::Torrent {
                filename: "Harbor.torrent".into(),
                bytes: TORRENT.to_vec(),
            },
            true,
            QbitOptions::default(),
        )
        .await
        .unwrap();
        assert_eq!(
            submit(&op(), &settings, auth, prepared).await,
            Err(QbitError::MutationUnknown)
        );
    }
    let s = server.state.lock().unwrap();
    assert_eq!(s.adds.len(), 3);
    assert!(
        s.actions.is_empty(),
        "an ambiguous add cannot authorize queue changes"
    );
}

#[tokio::test]
async fn ambiguous_remote_hash_prevents_control_even_when_one_label_matches() {
    let server = daemon().await;
    let settings = config(&server);
    let client = HttpClient::new().unwrap();
    let op = client.operation(Uuid::new_v4()).unwrap();
    server.state.lock().unwrap().rows = vec![
        row(TV, "sonarr-tv", 1),
        row(&TV.to_uppercase(), "radarr", 1),
    ];
    assert_eq!(
        control(
            &op,
            &settings,
            Some(&credentials()),
            &MediaTarget::Episode(7),
            TV,
            Control::Remove { delete_files: true },
        )
        .await,
        Err(QbitError::InvalidResponse)
    );
    server.assert_read_only();
}

#[tokio::test]
async fn fractional_progress_and_transfer_counters_do_not_authorize_early_completion() {
    let server = daemon().await;
    let settings = config(&server);
    let client = HttpClient::new().unwrap();
    let op = || client.operation(Uuid::new_v4()).unwrap();
    let credentials = credentials();
    let auth = Some(&credentials);
    let mut partial = row(TV, "sonarr-tv", 1);
    partial[4] = json!(999.5);
    partial[5] = json!(888);
    partial[6] = json!(222);
    server.state.lock().unwrap().rows.push(partial);
    let target = MediaTarget::Episode(7);
    let item = details(&op(), &settings, auth, &target, TV)
        .await
        .unwrap()
        .item;
    assert_eq!(item.status, DownloadStatus::Downloading);
    assert_eq!(item.ratio, 0.25);
    assert!(!item.completed);
    {
        let mut s = server.state.lock().unwrap();
        s.rows[0][1] = json!(2);
        s.rows[0][4] = json!(1000.0);
    }
    let item = details(&op(), &settings, auth, &target, TV)
        .await
        .unwrap()
        .item;
    assert_eq!(item.status, DownloadStatus::Queued);
    assert!(!item.completed);
}

#[tokio::test]
async fn unsupported_or_unacknowledged_controls_are_not_reported_as_applied() {
    let server = daemon().await;
    let settings = config(&server);
    let client = HttpClient::new().unwrap();
    let op = || client.operation(Uuid::new_v4()).unwrap();
    let credentials = credentials();
    let auth = Some(&credentials);
    let target = MediaTarget::Movie(7);
    server
        .state
        .lock()
        .unwrap()
        .rows
        .push(row(MOVIE, "radarr", 1));
    // Reasoning: Hadouken now propagates per-torrent seed_ratio and seed_time on add (#900);
    // inactive_seeding_minutes remains unsupported and is refused before submission.
    for options in [QbitOptions {
        ratio_limit: Some(1.5),
        seeding_minutes: Some(60),
        ..Default::default()
    }] {
        assert!(
            prepare(
                &op(),
                &settings,
                MediaTarget::Episode(7),
                AddSource::Magnet(format!("magnet:?xt=urn:btih:{TV}")),
                true,
                options
            )
            .await
            .is_ok()
        );
    }
    assert!(matches!(
        prepare(
            &op(),
            &settings,
            MediaTarget::Episode(7),
            AddSource::Magnet(format!("magnet:?xt=urn:btih:{TV}")),
            true,
            QbitOptions {
                inactive_seeding_minutes: Some(30),
                ..Default::default()
            }
        )
        .await,
        Err(QbitError::UnsupportedFeature)
    ));
    for action in [
        Control::ShareLimits {
            ratio: 2.0,
            seeding_minutes: 30,
            inactive_seeding_minutes: None,
        },
        Control::MarkImported,
        Control::ForceStart { enabled: true },
        Control::FilePriority {
            indexes: vec![0],
            priority: 0,
        },
    ] {
        assert_eq!(
            control(&op(), &settings, auth, &target, MOVIE, action).await,
            Err(QbitError::UnsupportedFeature)
        );
    }
    server.assert_read_only();
    server.state.lock().unwrap().priority_reply = Value::Null;
    assert_eq!(
        control(
            &op(),
            &settings,
            auth,
            &target,
            MOVIE,
            Control::Priority { first: true }
        )
        .await,
        Err(QbitError::MutationUnknown)
    );
    server.state.lock().unwrap().unsupported = true;
    assert_eq!(
        control(&op(), &settings, auth, &target, MOVIE, Control::Pause).await,
        Err(QbitError::UnsupportedFeature)
    );
}
