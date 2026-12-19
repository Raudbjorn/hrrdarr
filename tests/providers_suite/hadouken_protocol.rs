//! Owned JSON-RPC responder. Only the category owning a hash may operate on it.
use axum::{
    Json, Router,
    http::{HeaderMap, Uri},
};
use hrrdarr::{
    db::MediaTarget,
    providers::{
        Credentials, ProviderSettings,
        http::HttpClient,
        label_client::{control, details, test_connection},
        qbittorrent::{Control, QbitError},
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
}
#[tokio::test]
async fn version_hash_echo_label_and_controls() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}/prefix", listener.local_addr().unwrap());
    let config:ProviderSettings=serde_json::from_value(json!({"implementation":"hadouken","endpoint":origin,"tv":{"category":"series"},"movies":{"category":"films"}})).unwrap();
    let credentials = Credentials::UsernamePassword {
        username: "testuser".into(),
        password: "testpass".into(),
    };
    let auth = Some(&credentials);
    let state = Arc::new(Mutex::new(Fixture {
        version: "5.0.9".into(),
        ..Default::default()
    }));
    let shared = state.clone();
    let router = Router::new().fallback(
        move |uri: Uri, headers: HeaderMap, Json(rpc): Json<Value>| {
            let shared = shared.clone();
            async move {
                assert_eq!(uri.path(), "/prefix/api");
                assert_eq!(
                    headers.get("authorization").unwrap(),
                    "Basic dGVzdHVzZXI6dGVzdHBhc3M="
                );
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
                    "webui.perform" => {
                        assert_eq!(p[1], json!([s.rows[0][0]]));
                        let action = p[0].as_str().unwrap();
                        s.actions.push(action.into());
                        match action {
                            "pause" => s.rows[0][1] = json!(32),
                            "start" => s.rows[0][1] = json!(1),
                            "remove" | "removedata" => s.rows.clear(),
                            "queuetop" | "queuebottom" => {}
                            _ => panic!("unexpected action"),
                        }
                        Value::Null
                    }
                    other => panic!("unexpected RPC {other}"),
                };
                Json(json!({"jsonrpc":"2.0","id":rpc["id"],"result":result}))
            }
        },
    );
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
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
    state.lock().unwrap().version = "5.1.0".into();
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
        state.lock().unwrap().rows.push(json!([
            hash, 1, "Harbor", 444, 1000, 444, 0, 0, 0, 0, 0, label, 0, 0, 0, 0, 0, 0, 0, "", "",
            "", "", 0, 0, "", "/remote"
        ]));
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
    server.abort();
}
