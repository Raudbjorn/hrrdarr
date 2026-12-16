//! Owned loopback fixture for TV-only magnet submissions and scoped removal.
use axum::{
    Json, Router,
    body::Bytes,
    http::{HeaderMap, Method, Uri},
};
use hrrdarr::{
    db::MediaTarget,
    providers::{
        Credentials, ProviderSettings,
        http::HttpClient,
        label_client::{control, details, prepare, submit, test_connection},
        qbittorrent::{AddOutcome, AddSource, Control, QbitError},
    },
};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use uuid::Uuid;
const HASH: &str = "0123456789abcdef0123456789abcdef01234567";
const KEY: &str = "fixture-api-key";
#[derive(Default)]
struct Fixture {
    rows: Vec<Value>,
    adds: usize,
    deletes: usize,
}
#[tokio::test]
async fn tv_only_magnets_scoped_to_the_daemon_category() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}/prefix", listener.local_addr().unwrap());
    let config:ProviderSettings=serde_json::from_value(json!({"implementation":"tribler","endpoint":origin,"tv":{"category":"series"},"movies":null})).unwrap();
    let invalid:ProviderSettings=serde_json::from_value(json!({"implementation":"tribler","endpoint":origin,"tv":null,"movies":{"category":"films"}})).unwrap();
    let credentials = Credentials::ApiKey {
        api_key: KEY.into(),
    };
    let auth = Some(&credentials);
    let state = Arc::new(Mutex::new(Fixture::default()));
    let fixture = state.clone();
    let router = Router::new().fallback(
        move |method: Method, uri: Uri, headers: HeaderMap, bytes: Bytes| {
            let fixture = fixture.clone();
            async move {
                assert_eq!(headers["x-api-key"], KEY);
                let mut f = fixture.lock().unwrap();
                let result = match (method, uri.path()) {
                    (Method::GET, "/prefix/api/settings") => json!({
                        "settings": {"libtorrent": {"download_defaults": {"saveas": "/output/"}}}
                    }),
                    (Method::GET, "/prefix/api/downloads") => json!({"downloads": f.rows}),
                    (Method::PUT, "/prefix/api/downloads") => {
                        let payload: Value = serde_json::from_slice(&bytes).unwrap();
                        assert_eq!(
                            payload,
                            json!({
                                "uri": format!("magnet:?xt=urn:btih:{HASH}"),
                                "destination": "/output/series",
                                "anon_hops": 1,
                                "safe_seeding": true
                            })
                        );
                        f.adds += 1;
                        f.rows.push(json!({
                            "name": "Harbor", "infohash": HASH, "size": 444,
                            "progress": 1.0, "status": "SEEDING", "destination": "/output/series"
                        }));
                        json!({"started": true, "infohash": HASH})
                    }
                    (Method::GET, path)
                        if path == format!("/prefix/api/downloads/{HASH}/files") =>
                    {
                        json!({"files": [{
                            "name": "Harbor.mkv", "size": 444, "progress": 1.0, "included": true
                        }]})
                    }
                    (Method::DELETE, path) if path == format!("/prefix/api/downloads/{HASH}") => {
                        let payload: Value = serde_json::from_slice(&bytes).unwrap();
                        assert_eq!(payload, json!({"remove_data": false}));
                        f.deletes += 1;
                        f.rows.clear();
                        json!({"removed": true, "infohash": HASH})
                    }
                    other => panic!("unexpected request {other:?}"),
                };
                Json(result)
            }
        },
    );
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let client = HttpClient::new().unwrap();
    let operation = || client.operation(Uuid::new_v4()).unwrap();
    assert!(test_connection(&operation(), &config, None).await.is_err());
    assert!(test_connection(&operation(), &invalid, auth).await.is_err());
    assert_eq!(
        test_connection(&operation(), &config, auth)
            .await
            .unwrap()
            .domains
            .len(),
        1
    );
    let tv = MediaTarget::Episode(7);
    assert!(matches!(
        prepare(
            &operation(),
            &config,
            MediaTarget::Episode(7),
            AddSource::Torrent {
                filename: "a.torrent".into(),
                bytes: vec![]
            },
            false,
            Default::default()
        )
        .await,
        Err(QbitError::UnsupportedFeature)
    ));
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
    assert_eq!(state.lock().unwrap().adds, 1);
    assert_eq!(
        details(&operation(), &config, auth, &tv, HASH)
            .await
            .unwrap()
            .files[0]
            .name,
        "Harbor.mkv"
    );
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
    state.lock().unwrap().rows[0]["destination"] = json!("/foreign/series");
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
    assert_eq!(state.lock().unwrap().deletes, 0);
    state.lock().unwrap().rows[0]["destination"] = json!("/output/series");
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
    assert_eq!(state.lock().unwrap().deletes, 1);
    server.abort();
}
