//! Owned loopback fixture for TV-only magnet submissions and scoped removal.
use axum::{
    Json, Router,
    body::Bytes,
    http::{HeaderMap, Method, StatusCode, Uri},
    response::IntoResponse,
};
use hrrdarr::{
    api::MediaDomain,
    db::MediaTarget,
    providers::{
        Credentials, ProviderSettings,
        http::HttpClient,
        label_client::{control, details, prepare, refresh_pages, submit, test_connection},
        qbittorrent::{AddOutcome, AddSource, Control, DownloadStatus, QbitError},
    },
};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use uuid::Uuid;

pub(super) const HASH: &str = "0123456789abcdef0123456789abcdef01234567";
pub(super) const OTHER: &str = "1111111111111111111111111111111111111111";
pub(super) const KEY: &str = "PRIVATE_TRIBLER_KEY";
pub(super) const TITLE: &str = "Harbor.S01E01.1080p.WEB-DL";
pub(super) const FILE_SIZE: usize = 1_048_576;

fn job(hash: &str) -> Value {
    json!({
        "name": TITLE, "infohash": hash, "size": FILE_SIZE, "progress": 1.0,
        "status": "SEEDING", "destination": "/output/series", "all_time_ratio": 1.75
    })
}

#[derive(Default)]
pub(super) struct Fixture {
    pub rows: Vec<Value>,
    pub requests: usize,
    pub paths: Vec<String>,
    pub adds: Vec<Value>,
    pub patches: Vec<(String, Value)>,
    pub deletes: Vec<(String, Value)>,
    pub files: Vec<String>,
    pub lose_add_reply: bool,
    pub fail_next_patch: bool,
    pub next_add_hash: Option<String>,
    wrong_delete_hash: bool,
}

pub(super) struct Daemon {
    pub origin: String,
    pub state: Arc<Mutex<Fixture>>,
    server: tokio::task::JoinHandle<()>,
}

impl Drop for Daemon {
    fn drop(&mut self) {
        self.server.abort();
    }
}

impl Daemon {
    pub(super) async fn start() -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}/prefix", listener.local_addr().unwrap());
        // An unrelated job with the same title and destination must never identify our release.
        let state = Arc::new(Mutex::new(Fixture {
            rows: vec![job(OTHER)],
            ..Default::default()
        }));
        let fixture = state.clone();
        let router = Router::new().fallback(
            move |method: Method, uri: Uri, headers: HeaderMap, bytes: Bytes| {
                let fixture = fixture.clone();
                async move {
                    let mut f = fixture.lock().unwrap();
                    f.requests += 1;
                    f.paths.push(uri.path().to_owned());
                    if uri.path() == "/prefix/feed" {
                        assert_eq!(method, Method::GET);
                        assert_eq!(headers["cookie"], "uid=PRIVATE_FEED");
                        let host = headers["host"].to_str().unwrap();
                        let xml = format!(r#"<rss version="2.0"><channel><title>TV</title><item>
                            <title>{TITLE}</title><guid>PRIVATE_FEED_RELEASE</guid>
                            <pubDate>Mon, 01 Jan 2024 12:00:00 +0000</pubDate>
                            <enclosure url="http://{host}/must-not-fetch.torrent" length="1073741824" type="application/x-bittorrent"/>
                            </item></channel></rss>"#);
                        return ([("content-type", "application/rss+xml")], xml).into_response();
                    }
                    if headers.get("x-api-key").and_then(|h| h.to_str().ok()) != Some(KEY) {
                        return (StatusCode::UNAUTHORIZED, KEY).into_response();
                    }
                    let is_binary_torrent_put = method == Method::PUT
                        && uri.path() == "/prefix/api/downloads"
                        && headers
                            .get("content-type")
                            .and_then(|v| v.to_str().ok())
                            == Some("applications/x-bittorrent");
                    if !is_binary_torrent_put {
                        assert!(uri.query().is_none(), "unexpected query on {uri}");
                    }
                    let result = match (method, uri.path()) {
                        (Method::GET, "/prefix/api/settings") => json!({
                            "settings": {"libtorrent": {"download_defaults": {"saveas": "/output/"}}}
                        }),
                        (Method::GET, "/prefix/api/downloads") => json!({"downloads": f.rows}),
                        (Method::PUT, "/prefix/api/downloads") => {
                            let payload: Value = if is_binary_torrent_put {
                                assert!(
                                    bytes.starts_with(b"d"),
                                    "binary Tribler upload must send raw bencoded .torrent bytes"
                                );
                                let mut map = serde_json::Map::new();
                                map.insert(
                                    "content_type".into(),
                                    json!("applications/x-bittorrent"),
                                );
                                map.insert("torrent_bytes_len".into(), json!(bytes.len()));
                                for (k, v) in
                                    url::form_urlencoded::parse(uri.query().unwrap_or("").as_bytes())
                                {
                                    map.insert(k.into_owned(), json!(v.into_owned()));
                                }
                                Value::Object(map)
                            } else {
                                let json_body: Value = serde_json::from_slice(&bytes).unwrap();
                                if json_body
                                    .get("uri")
                                    .and_then(Value::as_str)
                                    .is_none_or(str::is_empty)
                                {
                                    return (
                                        StatusCode::BAD_REQUEST,
                                        Json(json!({"error": {"handled": true, "message": "uri parameter missing"}})),
                                    )
                                        .into_response();
                                }
                                json_body
                            };
                            let added_hash = f
                                .next_add_hash
                                .take()
                                .unwrap_or_else(|| HASH.to_owned());
                            let mut row = job(&added_hash.to_ascii_uppercase());
                            row["destination"] = payload["destination"].clone();
                            f.rows.push(row);
                            f.adds.push(payload);
                            if f.lose_add_reply {
                                // The upstream committed the PUT, but its gateway lost the reply.
                                return StatusCode::BAD_GATEWAY.into_response();
                            }
                            json!({"started": true, "infohash": added_hash})
                        }
                        (Method::PATCH, path) => {
                            let hash = path.strip_prefix("/prefix/api/downloads/").unwrap();
                            let payload: Value = serde_json::from_slice(&bytes).unwrap();
                            if f.fail_next_patch {
                                f.fail_next_patch = false;
                                return StatusCode::INTERNAL_SERVER_ERROR.into_response();
                            }
                            // Tribler update_download supports queue_position (not priority).
                            if payload.get("priority").is_some() {
                                return (
                                    StatusCode::BAD_REQUEST,
                                    Json(json!({"error": {"handled": true, "message": "unsupported priority parameter"}})),
                                )
                                    .into_response();
                            }
                            if let Some(pos) =
                                payload.get("queue_position").and_then(Value::as_str)
                                && !matches!(
                                    pos,
                                    "queue_top" | "queue_bottom" | "queue_up" | "queue_down"
                                )
                            {
                                return (
                                    StatusCode::BAD_REQUEST,
                                    Json(json!({"error": {"handled": true, "message": "invalid value for queue_position"}})),
                                )
                                    .into_response();
                            }
                            f.patches.push((hash.into(), payload.clone()));
                            if let Some(row) = f.rows.iter_mut().find(|r| {
                                r["infohash"].as_str().unwrap().eq_ignore_ascii_case(hash)
                            }) {
                                if payload.get("state").and_then(Value::as_str) == Some("stop") {
                                    row["status"] = json!("STOPPED");
                                } else if payload.get("state").and_then(Value::as_str)
                                    == Some("resume")
                                {
                                    row["status"] = json!("SEEDING");
                                }
                            }
                            json!({"modified": true, "infohash": hash})
                        }
                        (Method::GET, path) if path.ends_with("/files") => {
                            f.files.push(path.to_owned());
                            assert_eq!(path, format!("/prefix/api/downloads/{HASH}/files"));
                            json!({"files": [{
                                "name": format!("{TITLE}.mkv"), "size": FILE_SIZE,
                                "progress": 1.0, "included": true
                            }]})
                        }
                        (Method::DELETE, path) => {
                            let hash = path.strip_prefix("/prefix/api/downloads/").unwrap();
                            let payload = serde_json::from_slice(&bytes).unwrap();
                            f.deletes.push((hash.into(), payload));
                            f.rows.retain(|r| !r["infohash"].as_str().unwrap().eq_ignore_ascii_case(hash));
                            json!({"removed": true, "infohash": if f.wrong_delete_hash { OTHER } else { hash }})
                        }
                        other => panic!("unexpected request {other:?}"),
                    };
                    Json(result).into_response()
                }
            },
        );
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        Self {
            origin,
            state,
            server,
        }
    }

    pub(super) fn settings(&self) -> Value {
        json!({"implementation":"tribler","endpoint":self.origin,"tv":{"category":"series"},"movies":null})
    }
}

#[tokio::test]
async fn tv_only_magnets_scoped_to_the_daemon_category() {
    let daemon = Daemon::start().await;
    let state = &daemon.state;
    let config: ProviderSettings = serde_json::from_value(daemon.settings()).unwrap();
    let mut invalid = daemon.settings();
    invalid["movies"] = json!({"category":"films"});
    let invalid = serde_json::from_value(invalid).unwrap();
    let credentials = Credentials::ApiKey {
        api_key: KEY.into(),
    };
    let auth = Some(&credentials);
    let client = HttpClient::new().unwrap();
    let operation = || client.operation(Uuid::new_v4()).unwrap();
    assert!(test_connection(&operation(), &config, None).await.is_err());
    assert!(test_connection(&operation(), &invalid, auth).await.is_err());
    // Reasoning: Tribler now accepts .torrent metainfo uploads alongside magnets (#900),
    // while movie scopes remain rejected (Sonarr-only).
    assert!(matches!(
        prepare(
            &operation(),
            &config,
            MediaTarget::Movie(7),
            AddSource::Magnet(format!("magnet:?xt=urn:btih:{HASH}")),
            false,
            Default::default()
        )
        .await,
        Err(QbitError::ScopeConflict)
    ));
    assert_eq!(state.lock().unwrap().requests, 0);
    assert_eq!(
        test_connection(&operation(), &config, auth)
            .await
            .unwrap()
            .domains,
        [MediaDomain::Tv]
    );
    let tv = MediaTarget::Episode(7);
    for duplicate in [false, true] {
        let prepared = prepare(
            &operation(),
            &config,
            MediaTarget::Episode(7),
            AddSource::Magnet(format!("magnet:?xt=urn:btih:{HASH}")),
            false,
            Default::default(),
        )
        .await
        .unwrap();
        let outcome = submit(&operation(), &config, auth, prepared).await.unwrap();
        assert_eq!(
            outcome,
            if duplicate {
                AddOutcome::AlreadyPresent { hash: HASH.into() }
            } else {
                AddOutcome::Observed { hash: HASH.into() }
            }
        );
    }
    assert_eq!(
        state.lock().unwrap().adds,
        [json!({
            "uri": format!("magnet:?xt=urn:btih:{HASH}"),
            "destination": "/output/series", "anon_hops": 1, "safe_seeding": true
        })]
    );
    assert_eq!(
        details(&operation(), &config, auth, &tv, HASH)
            .await
            .unwrap()
            .files[0]
            .name,
        format!("{TITLE}.mkv")
    );
    // Reasoning: Tribler now supports Pause, Resume, and Priority via PATCH /api/downloads/{hash} (#900),
    // while MarkImported and post-add ShareLimits remain unsupported.
    control(&operation(), &config, auth, &tv, HASH, Control::Pause)
        .await
        .unwrap();
    control(&operation(), &config, auth, &tv, HASH, Control::Resume)
        .await
        .unwrap();
    control(
        &operation(),
        &config,
        auth,
        &tv,
        HASH,
        Control::Priority { first: true },
    )
    .await
    .unwrap();
    control(
        &operation(),
        &config,
        auth,
        &tv,
        HASH,
        Control::Priority { first: false },
    )
    .await
    .unwrap();
    assert_eq!(
        state.lock().unwrap().patches,
        [
            (HASH.to_owned(), json!({"state": "stop"})),
            (HASH.to_owned(), json!({"state": "resume"})),
            (HASH.to_owned(), json!({"queue_position": "queue_top"})),
            (HASH.to_owned(), json!({"queue_position": "queue_bottom"})),
        ]
    );
    for action in [
        Control::MarkImported,
        Control::ShareLimits {
            ratio: 1.0,
            seeding_minutes: 30,
            inactive_seeding_minutes: Some(0),
        },
    ] {
        assert_eq!(
            control(&operation(), &config, auth, &tv, HASH, action).await,
            Err(QbitError::UnsupportedFeature)
        );
    }
    assert_eq!(
        control(
            &operation(),
            &config,
            auth,
            &MediaTarget::Movie(7),
            HASH,
            Control::Remove {
                delete_files: false
            }
        )
        .await,
        Err(QbitError::ScopeConflict)
    );
    state.lock().unwrap().rows[1]["destination"] = json!("/foreign/series");
    assert!(matches!(
        details(&operation(), &config, auth, &tv, HASH).await,
        Err(QbitError::ScopeConflict)
    ));
    assert_eq!(
        control(
            &operation(),
            &config,
            auth,
            &tv,
            HASH,
            Control::Remove {
                delete_files: false
            }
        )
        .await,
        Err(QbitError::ScopeConflict)
    );
    assert!(state.lock().unwrap().deletes.is_empty());
    state.lock().unwrap().rows[1]["destination"] = json!("/output/series");
    control(
        &operation(),
        &config,
        auth,
        &tv,
        HASH,
        Control::Remove {
            delete_files: false,
        },
    )
    .await
    .unwrap();
    let f = state.lock().unwrap();
    assert_eq!(
        f.deletes,
        [(HASH.to_owned(), json!({"remove_data": false}))]
    );
    assert_eq!(f.files, [format!("/prefix/api/downloads/{HASH}/files")]);
    assert_eq!(f.rows, [job(OTHER)]);
}

#[tokio::test]
async fn unresolved_magnets_retain_hash_ownership_and_errors_never_signal_completion() {
    let daemon = Daemon::start().await;
    let config = serde_json::from_value(daemon.settings()).unwrap();
    let credentials = Credentials::ApiKey {
        api_key: KEY.into(),
    };
    let auth = Some(&credentials);
    let client = HttpClient::new().unwrap();
    let operation = || client.operation(Uuid::new_v4()).unwrap();
    {
        let mut f = daemon.state.lock().unwrap();
        f.rows[0]["error"] = json!(format!("Remote error: {KEY}"));
        f.rows
            .push(json!({"infohash":HASH,"destination":"/output/series",
            "status":"METADATA","name":"Resolving magnet","size":null,"progress":null}));
    }
    let rows = refresh_pages(&operation(), &config, auth, MediaDomain::Tv)
        .await
        .unwrap();
    assert_eq!(rows[0].hash, OTHER);
    assert_eq!(rows[0].status, DownloadStatus::Warning);
    assert!(!rows[0].completed);
    assert!(!serde_json::to_string(&rows).unwrap().contains(KEY));
    assert_eq!(rows[1].hash, HASH);
    assert_eq!(rows[1].status, DownloadStatus::Queued);
    assert!(!rows[1].completed);
    let prepared = prepare(
        &operation(),
        &config,
        MediaTarget::Episode(1),
        AddSource::Magnet(format!("magnet:?xt=urn:btih:{HASH}")),
        false,
        Default::default(),
    )
    .await
    .unwrap();
    assert_eq!(
        submit(&operation(), &config, auth, prepared).await,
        Ok(AddOutcome::AlreadyPresent { hash: HASH.into() })
    );
    assert!(daemon.state.lock().unwrap().adds.is_empty());
    {
        let mut f = daemon.state.lock().unwrap();
        f.rows[1] = job(HASH);
        f.rows[1]["status"] = json!("STOPPED_ON_ERROR");
    }
    let rows = refresh_pages(&operation(), &config, auth, MediaDomain::Tv)
        .await
        .unwrap();
    assert_eq!(rows[1].status, DownloadStatus::Failed);
    assert!(!rows[1].completed);
}

#[tokio::test]
async fn deletion_requires_unique_hash_and_a_matching_acknowledgement() {
    let daemon = Daemon::start().await;
    let config = serde_json::from_value(daemon.settings()).unwrap();
    let credentials = Credentials::ApiKey {
        api_key: KEY.into(),
    };
    let client = HttpClient::new().unwrap();
    let remove = async |hash: &str| {
        control(
            &client.operation(Uuid::new_v4()).unwrap(),
            &config,
            Some(&credentials),
            &MediaTarget::Episode(1),
            hash,
            Control::Remove { delete_files: true },
        )
        .await
    };
    {
        let mut f = daemon.state.lock().unwrap();
        f.rows.push(job(HASH));
        f.rows.push(job(&HASH.to_ascii_uppercase()));
    }
    assert_eq!(remove(HASH).await, Err(QbitError::InvalidResponse));
    {
        let mut f = daemon.state.lock().unwrap();
        assert!(f.deletes.is_empty());
        f.rows.pop();
    }
    remove(HASH).await.unwrap();
    let next = "2222222222222222222222222222222222222222";
    {
        let mut f = daemon.state.lock().unwrap();
        assert_eq!(f.deletes, [(HASH.to_owned(), json!({"remove_data":true}))]);
        assert_eq!(f.rows, [job(OTHER)]);
        f.rows.push(job(next));
        f.wrong_delete_hash = true;
    }
    assert_eq!(remove(next).await, Err(QbitError::MutationUnknown));
    let f = daemon.state.lock().unwrap();
    assert_eq!(f.deletes.len(), 2);
    assert_eq!(f.deletes[1], (next.to_owned(), json!({"remove_data":true})));
    assert_eq!(f.rows, [job(OTHER)]);
}
