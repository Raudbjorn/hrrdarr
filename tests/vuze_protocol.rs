//! Independent Vuze RPC fixture. A server advertising RPC 17 still has no label support.
use axum::{Json, Router, routing::post};
use hrrdarr::{
    db::MediaTarget,
    providers::{
        ProviderSettings,
        http::HttpClient,
        qbittorrent::{Control, QbitError},
        transmission::{control, details, test_connection},
    },
};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};

const HASH: &str = "1234567890123456789012345678901234567890";
fn settings(endpoint: &str) -> ProviderSettings {
    serde_json::from_value(json!({"implementation":"vuze","endpoint":endpoint,
        "tv":{"placement":{"strategy":"category","category":"shows"}},
        "movies":{"placement":{"strategy":"directory","directory":"/movies"}}}))
    .unwrap()
}

#[tokio::test]
async fn vuze_uses_directory_ownership_for_files_and_explicit_removal() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let config = settings(&format!(
        "http://{}/transmission",
        listener.local_addr().unwrap()
    ));
    let state = Arc::new(Mutex::new((
        17u32,
        json!({"hashString":HASH,"downloadDir":"/movies","name":"Film.mkv","labels":["shows"],
        "status":6,"leftUntilDone":0,"sizeWhenDone":8,"percentDone":1.0,"uploadRatio":0.4,
        "files":[{"name":"Film.mkv","length":8}],"fileStats":[{"bytesCompleted":8,"wanted":true}]}),
        Vec::<Value>::new(),
    )));
    let shared = state.clone();
    let router = Router::new().route(
        "/transmission/rpc",
        post(move |Json(body): Json<Value>| {
            let state = shared.clone();
            async move {
                let mut state = state.lock().unwrap();
                let args = match body["method"].as_str().unwrap() {
                    "session-get" => json!({"rpc-version":state.0,"download-dir":"/downloads"}),
                    "torrent-get" => {
                        assert!(
                            !body["arguments"]["fields"]
                                .as_array()
                                .unwrap()
                                .contains(&json!("labels"))
                        );
                        // The client verifies absence after removal before reporting success.
                        if state.2.is_empty() {
                            json!({"torrents":[state.1]})
                        } else {
                            json!({"torrents":[]})
                        }
                    }
                    "torrent-remove" => {
                        state.2.push(body["arguments"].clone());
                        json!({})
                    }
                    other => panic!("unexpected method {other}"),
                };
                Json(json!({"tag":body["tag"],"result":"success","arguments":args}))
            }
        }),
    );
    let task = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let client = HttpClient::new().unwrap();
    let op = client.operation(uuid::Uuid::new_v4()).unwrap();
    assert!(
        !test_connection(&op, &config, None)
            .await
            .unwrap()
            .labels_supported
    );
    let movie = MediaTarget::Movie(1);
    let item = details(&op, &config, None, &movie, HASH).await.unwrap();
    assert_eq!(item.save_path, "/movies");
    assert_eq!(item.files[0].name, "Film.mkv");
    state.lock().unwrap().1["name"] = json!("Different.mkv");
    assert!(matches!(
        details(&op, &config, None, &movie, HASH).await,
        Err(QbitError::InvalidResponse)
    ));
    {
        let mut s = state.lock().unwrap();
        s.1["downloadDir"] = json!("/movies/Film");
        s.1["name"] = json!("Film");
        s.1["files"] = json!([{"name":"Film/DVD/1.mkv","length":4},{"name":"2.mkv","length":4}]);
        s.1["fileStats"] =
            json!([{"bytesCompleted":4,"wanted":true},{"bytesCompleted":4,"wanted":true}]);
    }
    let bundle = details(&op, &config, None, &movie, HASH).await.unwrap();
    assert_eq!(bundle.save_path, "/movies/Film");
    assert_eq!(bundle.files[0].name, "DVD/1.mkv");
    assert_eq!(bundle.files[1].name, "2.mkv");
    assert_eq!(
        control(
            &op,
            &config,
            None,
            &MediaTarget::Episode(1),
            HASH,
            Control::Remove { delete_files: true }
        )
        .await,
        Err(QbitError::ScopeConflict)
    );
    control(
        &op,
        &config,
        None,
        &movie,
        HASH,
        Control::Remove {
            delete_files: false,
        },
    )
    .await
    .unwrap();
    assert_eq!(
        state.lock().unwrap().2,
        vec![json!({"ids":[HASH],"delete-local-data":false})]
    );
    state.lock().unwrap().0 = 13;
    assert_eq!(
        test_connection(&op, &config, None).await.unwrap_err().error,
        QbitError::UnsupportedVersion
    );
    task.abort();
}
