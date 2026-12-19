//! Independent Vuze RPC fixture. A server advertising RPC 17 still has no label support.
use axum::{Json, Router, routing::post};
use hrrdarr::{
    db::MediaTarget,
    providers::{
        ProviderSettings,
        http::HttpClient,
        qbittorrent::{AddOutcome, AddSource, Control, QbitError, QbitOptions},
        transmission::{control, details, prepare, submit, test_connection},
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
    let endpoint = format!("http://{}/transmission", listener.local_addr().unwrap());
    let config = settings(&endpoint);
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
    assert_eq!(item.item.category, "", "a remote label is not ownership");
    // Some plugin replies already point at the single file. Never map Film.mkv/Film.mkv.
    state.lock().unwrap().1["downloadDir"] = json!("/movies/Film.mkv");
    let full = details(&op, &config, None, &movie, HASH).await.unwrap();
    assert_eq!(full.save_path, "/movies");
    assert_eq!(full.files[0].name, "Film.mkv");
    let root_is_file: ProviderSettings = serde_json::from_value(json!({
        "implementation":"vuze","endpoint":endpoint,"tv":null,
        "movies":{"placement":{"strategy":"directory","directory":"/movies/Film.mkv"}}
    }))
    .unwrap();
    assert!(matches!(
        details(&op, &root_is_file, None, &movie, HASH).await,
        Err(QbitError::ScopeConflict)
    ));
    state.lock().unwrap().1["downloadDir"] = json!("/movies");
    state.lock().unwrap().1["name"] = json!("Different.mkv");
    assert!(matches!(
        details(&op, &config, None, &movie, HASH).await,
        Err(QbitError::InvalidResponse)
    ));
    {
        let mut s = state.lock().unwrap();
        s.1["downloadDir"] = json!("/movies/Film");
        s.1["name"] = json!("Film");
        s.1["files"][0]["name"] = json!("Film/Film.mkv");
    }
    // A one-entry folder is not a direct-file report.
    let folder = details(&op, &config, None, &movie, HASH).await.unwrap();
    assert_eq!(folder.save_path, "/movies/Film");
    assert_eq!(folder.files[0].name, "Film.mkv");
    {
        let mut s = state.lock().unwrap();
        s.1["files"] = json!([{"name":"Film/DVD/1.mkv","length":4},{"name":"2.mkv","length":4}]);
        s.1["fileStats"] =
            json!([{"bytesCompleted":4,"wanted":true},{"bytesCompleted":4,"wanted":true}]);
    }
    let bundle = details(&op, &config, None, &movie, HASH).await.unwrap();
    assert_eq!(bundle.save_path, "/movies/Film");
    assert_eq!(bundle.files[0].name, "DVD/1.mkv");
    assert_eq!(bundle.files[1].name, "2.mkv");
    // The same relative output cannot be selected twice via two wire spellings.
    state.lock().unwrap().1["files"][1]["name"] = json!(r"DVD\1.mkv");
    assert!(matches!(
        details(&op, &config, None, &movie, HASH).await,
        Err(QbitError::InvalidResponse)
    ));
    state.lock().unwrap().1["files"][1]["name"] = json!("2.mkv");
    state.lock().unwrap().1["downloadDir"] = json!("/movies");
    assert!(matches!(
        details(&op, &config, None, &movie, HASH).await,
        Err(QbitError::ScopeConflict)
    ));
    // A renamed bundle may omit the job name from downloadDir, but it still has its own folder.
    state.lock().unwrap().1["downloadDir"] = json!("/movies/Renamed");
    let renamed = details(&op, &config, None, &movie, HASH).await.unwrap();
    assert_eq!(renamed.save_path, "/movies/Renamed");
    assert_eq!(renamed.files[0].name, "DVD/1.mkv");
    assert_eq!(
        control(&op, &config, None, &movie, HASH, Control::MarkImported).await,
        Err(QbitError::UnsupportedFeature)
    );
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
    state.lock().unwrap().0 = 14;
    let checked = test_connection(&op, &config, None).await.unwrap();
    assert_eq!(checked.rpc_version, 14);
    assert!(!checked.labels_supported);
    state.lock().unwrap().0 = 13;
    assert_eq!(
        test_connection(&op, &config, None).await.unwrap_err().error,
        QbitError::UnsupportedVersion
    );
    task.abort();
}

#[tokio::test]
async fn vuze_paused_add_priority_and_seed_limits_never_use_labels_or_trust_a_remove_ack() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let config: ProviderSettings = serde_json::from_value(json!({
        "implementation":"vuze","endpoint":format!("http://{}/plugin",listener.local_addr().unwrap()),
        "tv":{"placement":{"strategy":"category","category":"series"},"add_paused":true,
              "recent_priority":"first"},"movies":null
    }))
    .unwrap();
    let state = Arc::new(Mutex::new((Value::Null, Vec::<Value>::new())));
    let shared = state.clone();
    let router = Router::new().route(
        "/plugin/rpc",
        post(move |Json(body): Json<Value>| {
            let state = shared.clone();
            async move {
                let mut state = state.lock().unwrap();
                let method = body["method"].as_str().unwrap();
                let args = &body["arguments"];
                let reply = match method {
                    "session-get" => json!({"rpc-version":20,"rpc-version-minimum":14,
                        "version":"Vuze plug-in","download-dir":"C:/Media/","download-queue-enabled":true}),
                    "torrent-get" => {
                        assert_eq!(args["ids"], json!([HASH]));
                        assert!(!args["fields"].as_array().unwrap().contains(&json!("labels")));
                        if state.0.is_null() {
                            json!({"torrents":[]})
                        } else {
                            json!({"torrents":[state.0]})
                        }
                    }
                    "torrent-add" => {
                        assert!(state.0.is_null());
                        state.1.push(json!([method,args]));
                        state.0 = json!({"hashString":HASH,"name":"épisode.mkv",
                            "downloadDir":r"c:\media\SERIES\Épisode.mkv","status":0,"queuePosition":3,
                            "files":[{"name":"Épisode.mkv","length":100}],
                            "fileStats":[{"wanted":true,"bytesCompleted":20}],
                            "percentDone":0.2,"sizeWhenDone":100,"leftUntilDone":80});
                        json!({"torrent-added":{"hashString":HASH}})
                    }
                    _ => {
                        assert_eq!(args["ids"], json!([HASH]));
                        state.1.push(json!([method,args]));
                        match method {
                            "torrent-set" => {
                                for key in [
                                    "seedRatioMode",
                                    "seedRatioLimit",
                                    "seedIdleMode",
                                    "seedIdleLimit",
                                ] {
                                    state.0[key] = args[key].clone();
                                }
                            }
                            "queue-move-top" => state.0["queuePosition"] = json!(0),
                            "torrent-start" => state.0["status"] = json!(4),
                            "torrent-stop" => state.0["status"] = json!(0),
                            // Simulate an acknowledged but ignored removal.
                            "torrent-remove" => {}
                            other => panic!("unexpected Vuze RPC {other}"),
                        }
                        json!({})
                    }
                };
                Json(json!({"tag":body["tag"],"result":"success","arguments":reply}))
            }
        }),
    );
    let task = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let client = HttpClient::new().unwrap();
    let op = client.operation(uuid::Uuid::new_v4()).unwrap();
    let magnet = format!("magnet:?xt=urn:btih:{HASH}");
    let target = MediaTarget::Episode(1);
    let tagged = QbitOptions {
        tags: vec!["shows".into()],
        ..Default::default()
    };
    assert!(matches!(
        prepare(
            &op,
            &config,
            MediaTarget::Episode(1),
            AddSource::Magnet(magnet.clone()),
            true,
            tagged
        )
        .await,
        Err(QbitError::UnsupportedFeature)
    ));
    let prepared = prepare(
        &op,
        &config,
        MediaTarget::Episode(1),
        AddSource::Magnet(magnet.clone()),
        true,
        QbitOptions {
            ratio_limit: Some(1.5),
            seeding_minutes: Some(45),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(
        submit(&op, &config, None, prepared).await.unwrap(),
        AddOutcome::Observed { hash: HASH.into() }
    );
    let item = details(&op, &config, None, &target, HASH).await.unwrap();
    assert_eq!(item.save_path, r"c:\media\SERIES");
    assert_eq!(item.files[0].name, "Épisode.mkv");
    assert_eq!(item.item.category, "series");
    for action in [Control::Resume, Control::Pause] {
        control(&op, &config, None, &target, HASH, action)
            .await
            .unwrap();
    }
    assert_eq!(
        control(
            &op,
            &config,
            None,
            &target,
            HASH,
            Control::Remove { delete_files: true }
        )
        .await,
        Err(QbitError::MutationUnknown)
    );
    assert_eq!(
        state.lock().unwrap().1,
        vec![
            json!(["torrent-add",{"download-dir":"C:/Media/series","paused":true,"filename":magnet}]),
            json!(["torrent-set",{"ids":[HASH],"seedRatioLimit":1.5,"seedRatioMode":1,"seedIdleLimit":45,"seedIdleMode":1}]),
            json!(["queue-move-top",{"ids":[HASH]}]),
            json!(["torrent-start",{"ids":[HASH]}]),
            json!(["torrent-stop",{"ids":[HASH]}]),
            json!(["torrent-remove",{"ids":[HASH],"delete-local-data":true}]),
        ]
    );
    task.abort();
}
