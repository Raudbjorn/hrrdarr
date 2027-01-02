use super::{Scratch, api_call, sample_torrent};
use axum::{
    Json, Router,
    body::Bytes,
    http::{Method, Uri},
    response::IntoResponse,
};
use hrrdarr::{
    api::MediaDomain,
    db::{Database, MediaTarget},
    providers::{
        self, Credentials, ProviderSettings, TorrentLabelScope, TorrentQueuePriority,
        http::HttpClient,
        label_client::{control, prepare, query, submit, test_connection},
        qbittorrent::{AddOutcome, AddSource, Control, DownloadQuery, QbitError, QbitOptions},
        transmission,
    },
};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use uuid::Uuid;

#[tokio::test]
async fn downloadstation_custom_directory_and_seed_limits_both_domains() {
    #[derive(Default)]
    struct State {
        folders: Vec<(String, String)>,
        creates: Vec<Vec<(String, String)>>,
        tasks: Vec<Value>,
    }
    let state = Arc::new(Mutex::new(State::default()));
    let shared = state.clone();
    let app = Router::new().fallback(move |uri: Uri, body: Bytes| {
        let state = shared.clone();
        async move {
            let mut s = state.lock().unwrap();
            let text = String::from_utf8_lossy(&body).into_owned();
            let mut pairs: Vec<(String, String)> = Vec::new();
            if text.contains("Content-Disposition: form-data") {
                for part in text.split("name=\"") {
                    if let Some((name, rest)) = part.split_once('"')
                        && let Some((_, val)) = rest.split_once("\r\n\r\n")
                        && let Some((v, _)) = val.split_once("\r\n")
                    {
                        pairs.push((name.to_owned(), v.to_owned()));
                    }
                }
            } else {
                pairs = url::form_urlencoded::parse(&body).into_owned().collect();
            }
            let get = |k: &str| {
                pairs
                    .iter()
                    .find(|(key, _)| key == k)
                    .map(|(_, v)| v.as_str())
                    .unwrap_or("")
            };
            let data = match (uri.path(), get("api"), get("method")) {
                ("/webapi/auth.cgi", _, "login") => json!({"sid": "SID123"}),
                ("/webapi/auth.cgi", _, "logout") => json!({}),
                ("/webapi/query.cgi", _, "query") => json!({
                    "SYNO.DownloadStation.Task": {
                        "path": "DownloadStation/task.cgi", "minVersion": 1, "maxVersion": 2
                    }
                }),
                ("/webapi/DownloadStation/info.cgi", _, "getinfo") => {
                    json!({"version_string": "3.9"})
                }
                ("/webapi/DownloadStation/info.cgi", _, "getconfig") => {
                    json!({"default_destination": "downloads"})
                }
                ("/webapi/entry.cgi", "SYNO.FileStation.CreateFolder", "create") => {
                    let parent = get("folder_path").to_owned();
                    let name = get("name").to_owned();
                    let full = format!("{parent}/{name}");
                    s.folders.push((parent, name));
                    json!({"folders": [{"path": full}]})
                }
                ("/webapi/DownloadStation/task.cgi", _, "list") => {
                    json!({"total": s.tasks.len(), "offset": 0, "tasks": s.tasks})
                }
                ("/webapi/DownloadStation/task.cgi", _, "create") => {
                    let dest = get("destination").to_owned();
                    let uri_val = if !get("uri").is_empty() {
                        get("uri").to_owned()
                    } else {
                        let hash = dest.rsplit('/').next().unwrap();
                        format!("hrrdarr-{hash}.torrent")
                    };
                    let id = format!("dbid_{}", s.tasks.len() + 1);
                    s.tasks.push(json!({
                        "id": id, "type": "bt", "title": "Item", "status": "seeding",
                        "size": 8,
                        "additional": {
                            "detail": {"destination": dest, "uri": uri_val},
                            "transfer": {"size_downloaded": 8, "size_uploaded": 8, "speed_download": 0, "speed_upload": 0}
                        }
                    }));
                    s.creates.push(pairs.clone());
                    json!({"task_id": id})
                }
                other => panic!("unexpected dsm request {other:?}"),
            };
            Json(json!({"success": true, "data": data})).into_response()
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let config: ProviderSettings = serde_json::from_value(json!({
        "implementation": "downloadstation",
        "endpoint": endpoint,
        "tv": {"category": "tv", "directory": "share/tv-custom"},
        "movies": {"category": "films", "directory": "/share/movies-custom"}
    }))
    .unwrap();
    let auth = Credentials::UsernamePassword {
        username: "u".into(),
        password: "p".into(),
    };
    let client = HttpClient::new().unwrap();
    let op = || client.operation(Uuid::new_v4()).unwrap();
    let (mv_hash, mv_bytes) = sample_torrent();
    let tv_hash = "a".repeat(40);
    for (target, source, expected_parent, expected_hash) in [
        (
            MediaTarget::Episode(1),
            AddSource::Magnet(format!("magnet:?xt=urn:btih:{tv_hash}")),
            "/share/tv-custom",
            tv_hash.as_str(),
        ),
        (
            MediaTarget::Movie(1),
            AddSource::Torrent {
                filename: "Harbor.torrent".into(),
                bytes: mv_bytes,
            },
            "/share/movies-custom",
            mv_hash.as_str(),
        ),
    ] {
        let prepared = prepare(
            &op(),
            &config,
            target,
            source,
            false,
            QbitOptions {
                ratio_limit: Some(1.75),
                seeding_minutes: Some(90),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        assert_eq!(
            submit(&op(), &config, Some(&auth), prepared).await.unwrap(),
            AddOutcome::Observed {
                hash: expected_hash.to_owned()
            }
        );
        let s = state.lock().unwrap();
        assert_eq!(
            s.folders.last().unwrap(),
            &(expected_parent.to_owned(), expected_hash.to_owned())
        );
        let last = s.creates.last().unwrap();
        assert!(last.iter().any(|(k, v)| k == "seeding_ratio" && v == "175"));
        assert!(
            last.iter()
                .any(|(k, v)| k == "seeding_interval" && v == "90")
        );
    }
    server.abort();
}

#[tokio::test]
async fn rtorrent_very_low_low_priorities_and_seed_limits_both_domains() {
    let calls = Arc::new(Mutex::new(Vec::<String>::new()));
    let rows = Arc::new(Mutex::new(Vec::<(String, String)>::new()));
    let c_clone = calls.clone();
    let r_clone = rows.clone();
    let app = Router::new().route(
        "/RPC2",
        axum::routing::post(move |body: Bytes| {
            let calls = c_clone.clone();
            let rows = r_clone.clone();
            async move {
                let xml = String::from_utf8_lossy(&body).into_owned();
                calls.lock().unwrap().push(xml.clone());
                let resp = if xml.contains("system.client_version") {
                    "<value><string>0.9.8</string></value>".to_owned()
                } else if xml.contains("directory.default") {
                    "<value><string>/data</string></value>".to_owned()
                } else if xml.contains("load.start") || xml.contains("load.raw_start") {
                    let hash = if xml.contains("load.start") {
                        "a".repeat(40)
                    } else {
                        sample_torrent().0
                    };
                    let label = if xml.contains("d.custom1.set=tv") {
                        "tv"
                    } else {
                        "films"
                    };
                    rows.lock().unwrap().push((hash, label.to_owned()));
                    "<value><i8>0</i8></value>".to_owned()
                } else if xml.contains("d.multicall2") {
                    let items: String = rows
                        .lock()
                        .unwrap()
                        .iter()
                        .map(|(h, l)| {
                            format!(
                                "<value><array><data>\
                                 <value><string>{}</string></value>\
                                 <value><string>Item</string></value>\
                                 <value><string>{l}</string></value>\
                                 <value><string>/data</string></value>\
                                 <value><i8>0</i8></value><value><i8>8</i8></value>\
                                 <value><i8>8</i8></value><value><i8>1</i8></value>\
                                 <value><i8>1</i8></value><value><i8>1</i8></value>\
                                 <value><i8>0</i8></value><value><string></string></value>\
                                 <value><i8>0</i8></value><value><i8>0</i8></value>\
                                 <value><i8>1500</i8></value><value><i8>0</i8></value>\
                                 </data></array></value>",
                                h.to_ascii_uppercase()
                            )
                        })
                        .collect();
                    format!("<value><array><data>{items}</data></array></value>")
                } else {
                    panic!("unexpected rtorrent xml {xml}");
                };
                format!(
                    "<?xml version=\"1.0\"?><methodResponse><params><param>{resp}</param></params></methodResponse>"
                )
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/RPC2", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let config = ProviderSettings::Rtorrent {
        endpoint,
        tv: Some(TorrentLabelScope {
            category: "tv".into(),
            recent_priority: TorrentQueuePriority::VeryLow,
            older_priority: TorrentQueuePriority::Low,
            ..Default::default()
        }),
        movies: Some(TorrentLabelScope {
            category: "films".into(),
            recent_priority: TorrentQueuePriority::Low,
            older_priority: TorrentQueuePriority::VeryLow,
            ..Default::default()
        }),
    };
    let client = HttpClient::new().unwrap();
    let op = || client.operation(Uuid::new_v4()).unwrap();
    let (_, mv_bytes) = sample_torrent();
    for (target, source, expected_prio) in [
        (
            MediaTarget::Episode(1),
            AddSource::Magnet(format!("magnet:?xt=urn:btih:{}", "a".repeat(40))),
            "d.priority.set=0",
        ),
        (
            MediaTarget::Movie(1),
            AddSource::Torrent {
                filename: "Harbor.torrent".into(),
                bytes: mv_bytes,
            },
            "d.priority.set=1",
        ),
    ] {
        let prepared = prepare(
            &op(),
            &config,
            target,
            source,
            true,
            QbitOptions {
                ratio_limit: Some(1.5),
                seeding_minutes: Some(60),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        submit(&op(), &config, None, prepared).await.unwrap();
        let all = calls.lock().unwrap();
        let load = all.iter().rev().find(|x| x.contains("load.")).unwrap();
        assert!(load.contains(expected_prio), "{load}");
        assert!(load.contains("d.custom.set=seed_ratio,1500"), "{load}");
        assert!(load.contains("d.custom.set=seed_time,3600"), "{load}");
    }
    server.abort();
}

#[tokio::test]
async fn vuze_imported_category_relocates_via_set_location_in_both_domains() {
    let tv_hash = "1".repeat(40);
    let mv_hash = "2".repeat(40);
    let state = Arc::new(Mutex::new((
        vec![
            json!({
                "hashString": tv_hash, "downloadDir": "/downloads/tv", "name": "Show.mkv",
                "status": 6, "leftUntilDone": 0, "sizeWhenDone": 8, "percentDone": 1.0,
                "uploadRatio": 1.0,
                "files": [{"name": "Show.mkv", "length": 8}],
                "fileStats": [{"bytesCompleted": 8, "wanted": true}]
            }),
            json!({
                "hashString": mv_hash, "downloadDir": "/downloads/films", "name": "Film.mkv",
                "status": 6, "leftUntilDone": 0, "sizeWhenDone": 8, "percentDone": 1.0,
                "uploadRatio": 1.0,
                "files": [{"name": "Film.mkv", "length": 8}],
                "fileStats": [{"bytesCompleted": 8, "wanted": true}]
            }),
        ],
        Vec::<Value>::new(),
    )));
    let shared = state.clone();
    let app = Router::new().route(
        "/transmission/rpc",
        axum::routing::post(move |Json(body): Json<Value>| {
            let state = shared.clone();
            async move {
                let mut s = state.lock().unwrap();
                let args = match body["method"].as_str().unwrap() {
                    "session-get" => json!({"rpc-version": 17, "download-dir": "/downloads"}),
                    "torrent-get" => {
                        let ids = body["arguments"]["ids"].as_array();
                        let rows: Vec<Value> = s
                            .0
                            .iter()
                            .filter(|r| {
                                ids.is_none_or(|list| list.iter().any(|id| id == &r["hashString"]))
                            })
                            .cloned()
                            .collect();
                        json!({"torrents": rows})
                    }
                    "torrent-set-location" => {
                        let id = body["arguments"]["ids"][0].as_str().unwrap().to_owned();
                        let loc = body["arguments"]["location"].clone();
                        for r in &mut s.0 {
                            if r["hashString"] == id {
                                r["downloadDir"] = loc.clone();
                            }
                        }
                        s.1.push(body["arguments"].clone());
                        json!({})
                    }
                    other => panic!("unexpected vuze method {other}"),
                };
                Json(json!({"tag": body["tag"], "result": "success", "arguments": args}))
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/transmission", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let config: ProviderSettings = serde_json::from_value(json!({
        "implementation": "vuze",
        "endpoint": endpoint,
        "tv": {"placement": {"strategy": "category", "category": "tv"}, "imported_category": "tv-done"},
        "movies": {"placement": {"strategy": "category", "category": "films"}, "imported_category": "films-done"}
    }))
    .unwrap();
    let client = HttpClient::new().unwrap();
    let op = || client.operation(Uuid::new_v4()).unwrap();

    for (domain, target, hash, expected_loc) in [
        (
            MediaDomain::Tv,
            MediaTarget::Episode(1),
            tv_hash.as_str(),
            "/downloads/tv-done",
        ),
        (
            MediaDomain::Movies,
            MediaTarget::Movie(1),
            mv_hash.as_str(),
            "/downloads/films-done",
        ),
    ] {
        transmission::control(&op(), &config, None, &target, hash, Control::MarkImported)
            .await
            .unwrap();
        let detail = transmission::details(&op(), &config, None, &target, hash)
            .await
            .unwrap();
        assert_eq!(detail.save_path, expected_loc);
        let page = transmission::query(
            &op(),
            &config,
            None,
            &DownloadQuery {
                domain,
                offset: 0,
                limit: 10,
                imported: true,
            },
        )
        .await
        .unwrap();
        assert_eq!(page.items.len(), 1);
        assert_eq!(page.items[0].hash, hash);
    }
    assert_eq!(
        state.lock().unwrap().1,
        vec![
            json!({"ids": [tv_hash], "location": "/downloads/tv-done", "move": true}),
            json!({"ids": [mv_hash], "location": "/downloads/films-done", "move": true}),
        ]
    );
    server.abort();
}

#[tokio::test]
async fn rqbit_optional_download_root_and_seed_limits_both_domains() {
    #[derive(Default)]
    struct State {
        queries: Vec<String>,
        torrents: Vec<Value>,
    }
    let foreign_hash = "f".repeat(40);
    let state = Arc::new(Mutex::new(State {
        queries: Vec::new(),
        torrents: vec![json!({
            "info_hash": foreign_hash,
            "name": "ForeignArchive",
            "output_folder": format!("/archive/series/{foreign_hash}"),
            "stats": {"state": "live", "finished": true, "total_bytes": 8,
                "progress_bytes": 8, "uploaded_bytes": 8, "file_progress": [8]}
        })],
    }));
    let shared = state.clone();
    let app = Router::new().fallback(move |method: Method, uri: Uri, body: Bytes| {
        let state = shared.clone();
        async move {
            let mut s = state.lock().unwrap();
            match (method, uri.path()) {
                (Method::GET, "/") => Json(json!({
                    "apis": {}, "server": "rqbit", "version": "8.1.1"
                }))
                .into_response(),
                (Method::GET, "/torrents") => Json(json!({"torrents": s.torrents})).into_response(),
                (Method::POST, "/torrents") => {
                    let q = uri.query().unwrap_or("").to_owned();
                    let pairs: Vec<(String, String)> =
                        url::form_urlencoded::parse(q.as_bytes()).into_owned().collect();
                    let get = |name: &str| {
                        pairs
                            .iter()
                            .find(|(k, _)| k == name)
                            .map(|(_, v)| v.as_str())
                    };
                    let sub = get("sub_folder")
                        .expect("sub_folder expected when download_root is omitted")
                        .to_owned();
                    let folder = format!("/daemon-default/{sub}");
                    if get("list_only") == Some("true") {
                        assert_eq!(get("is_url"), Some("false"));
                        assert!(body.starts_with(b"d"), "list_only probe must send .torrent bytes");
                        return Json(json!({
                            "id": Value::Null,
                            "details": {"info_hash": "0".repeat(40)},
                            "output_folder": folder,
                            "seen_peers": []
                        }))
                        .into_response();
                    }
                    let hash = sub.rsplit('/').next().unwrap().to_owned();
                    s.queries.push(q);
                    s.torrents.push(json!({
                        "info_hash": hash, "name": "Item", "output_folder": folder,
                        "stats": {"state": "live", "finished": true, "total_bytes": 8,
                            "progress_bytes": 8, "uploaded_bytes": 12, "file_progress": [8]}
                    }));
                    Json(json!({"id": s.torrents.len(), "details": {"info_hash": hash}, "output_folder": folder}))
                        .into_response()
                }
                other => panic!("unexpected rqbit request {other:?}"),
            }
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let config: ProviderSettings = serde_json::from_value(json!({
        "implementation": "rqbit",
        "endpoint": endpoint,
        "tv": {"category": "series"},
        "movies": {"category": "films"}
    }))
    .unwrap();
    let client = HttpClient::new().unwrap();
    let op = || client.operation(Uuid::new_v4()).unwrap();
    // Foreign torrent matching only the trailing <category>/<hash> suffix must stay unowned.
    let initial = query(
        &op(),
        &config,
        None,
        &DownloadQuery {
            domain: MediaDomain::Tv,
            offset: 0,
            limit: 10,
            imported: false,
        },
    )
    .await
    .unwrap();
    assert!(initial.items.is_empty());
    assert_eq!(
        control(
            &op(),
            &config,
            None,
            &MediaTarget::Episode(1),
            &foreign_hash,
            Control::Remove { delete_files: true },
        )
        .await
        .unwrap_err(),
        QbitError::ScopeConflict
    );
    let (_, mv_bytes) = sample_torrent();
    for (target, source, cat) in [
        (
            MediaTarget::Episode(1),
            AddSource::Magnet(format!("magnet:?xt=urn:btih:{}", "a".repeat(40))),
            "series",
        ),
        (
            MediaTarget::Movie(1),
            AddSource::Torrent {
                filename: "Harbor.torrent".into(),
                bytes: mv_bytes,
            },
            "films",
        ),
    ] {
        let prepared = prepare(
            &op(),
            &config,
            target,
            source,
            false,
            QbitOptions {
                ratio_limit: Some(1.5),
                seeding_minutes: Some(60),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        assert!(matches!(
            submit(&op(), &config, None, prepared).await.unwrap(),
            AddOutcome::Observed { .. }
        ));
        let last = state.lock().unwrap().queries.last().unwrap().clone();
        assert!(last.contains(&format!("sub_folder={cat}%2F")), "{last}");
        assert!(!last.contains("output_folder="), "{last}");
        assert!(last.contains("seed_ratio=1.5"), "{last}");
        assert!(last.contains("seed_time=3600"), "{last}");
    }
    let scratch = Scratch::new("rqbit-noroot");
    let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
    let api = providers::router(db, None);
    let saved = api_call(
        &api,
        "POST",
        "/api/v1/providers",
        &json!({"name": "RQBit Default Root", "enabled": true, "priority": 1, "settings": config}),
        201,
    )
    .await;
    assert!(saved["settings"]["download_root"].is_null());
    server.abort();

    // Without configured download_root, a daemon that fails list_only root discovery fails closed.
    let no_root_app = Router::new().fallback(|method: Method, uri: Uri| async move {
        match (method, uri.path()) {
            (Method::GET, "/") => {
                Json(json!({"apis": {}, "server": "rqbit", "version": "8.1.1"})).into_response()
            }
            _ => axum::http::StatusCode::BAD_REQUEST.into_response(),
        }
    });
    let nl = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let no_root_cfg: ProviderSettings = serde_json::from_value(json!({
        "implementation": "rqbit",
        "endpoint": format!("http://{}", nl.local_addr().unwrap()),
        "tv": {"category": "series"},
        "movies": null
    }))
    .unwrap();
    let ns = tokio::spawn(async move { axum::serve(nl, no_root_app).await.unwrap() });
    assert_eq!(
        test_connection(&op(), &no_root_cfg, None)
            .await
            .unwrap_err()
            .error,
        QbitError::UnsupportedFeature
    );
    ns.abort();
}
