use super::{Scratch, api_call, push_and_submit, sample_torrent};
use axum::{
    Json, Router,
    body::Bytes,
    http::{Method, StatusCode, Uri},
    response::IntoResponse,
};
use hrrdarr::{
    api::MediaDomain,
    commands,
    db::{Database, MediaTarget},
    providers::{
        self, Credentials, ProviderSettings, blackhole,
        http::HttpClient,
        label_client::{control, prepare, query, submit, test_connection},
        qbittorrent::{AddOutcome, AddSource, Control, DownloadQuery, QbitError, QbitOptions},
    },
};
use serde_json::{Value, json};
use std::{
    os::unix::fs::PermissionsExt,
    sync::{Arc, Mutex},
};
use uuid::Uuid;

#[derive(Default)]
struct FloodState {
    adds: Vec<(String, Value)>,
    patches: Vec<Value>,
    rows: serde_json::Map<String, Value>,
}

async fn start_flood_mock() -> (String, Arc<Mutex<FloodState>>, tokio::task::JoinHandle<()>) {
    let state = Arc::new(Mutex::new(FloodState::default()));
    let shared = state.clone();
    let app = Router::new().fallback(move |method: Method, uri: Uri, body: Bytes| {
        let state = shared.clone();
        async move {
            let mut s = state.lock().unwrap();
            match (method, uri.path()) {
                (Method::GET, "/api/client/connection-test") => {
                    Json(json!({"isConnected": true})).into_response()
                }
                (Method::GET, "/api/client/settings") => {
                    Json(json!({"directoryDefault": "/default"})).into_response()
                }
                (Method::GET, "/api/torrents") => {
                    Json(json!({"torrents": Value::Object(s.rows.clone())})).into_response()
                }
                (Method::POST, "/api/torrents/add-urls" | "/api/torrents/add-files") => {
                    let payload: Value = serde_json::from_slice(&body).unwrap();
                    let allowed: &[&str] = if uri.path().ends_with("add-urls") {
                        &[
                            "urls",
                            "cookies",
                            "destination",
                            "tags",
                            "isBasePath",
                            "isCompleted",
                            "isSequential",
                            "isInitialSeeding",
                            "start",
                        ]
                    } else {
                        &[
                            "files",
                            "destination",
                            "tags",
                            "isBasePath",
                            "isCompleted",
                            "isSequential",
                            "isInitialSeeding",
                            "start",
                        ]
                    };
                    if payload
                        .as_object()
                        .is_none_or(|m| m.keys().any(|k| !allowed.contains(&k.as_str())))
                    {
                        return (
                            StatusCode::UNPROCESSABLE_ENTITY,
                            Json(json!({"code": "E_VALIDATION"})),
                        )
                            .into_response();
                    }
                    let hash = if uri.path().ends_with("add-urls") {
                        payload["urls"][0]
                            .as_str()
                            .unwrap()
                            .rsplit(':')
                            .next()
                            .unwrap()
                            .to_ascii_uppercase()
                    } else {
                        sample_torrent().0.to_ascii_uppercase()
                    };
                    let status = if payload["start"] == true {
                        json!(["complete", "seeding"])
                    } else {
                        json!(["stopped"])
                    };
                    s.rows.insert(
                        hash.clone(),
                        json!({
                            "hash": hash, "name": "Item", "sizeBytes": 8, "bytesDone": 8,
                            "status": status, "tags": payload["tags"],
                            "directory": payload["destination"].as_str().unwrap_or("/default"),
                            "downRate": 0, "upRate": 0, "eta": -1, "ratio": 1.0
                        }),
                    );
                    s.adds.push((uri.path().to_owned(), payload));
                    StatusCode::OK.into_response()
                }
                (Method::PATCH, "/api/torrents/tags") => {
                    let payload: Value = serde_json::from_slice(&body).unwrap();
                    for h in payload["hashes"].as_array().unwrap() {
                        if let Some(row) = s.rows.get_mut(h.as_str().unwrap()) {
                            row["tags"] = payload["tags"].clone();
                        }
                    }
                    s.patches.push(payload);
                    StatusCode::OK.into_response()
                }
                other => panic!("unexpected flood request {other:?}"),
            }
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (endpoint, state, server)
}

fn flood_settings(endpoint: &str) -> Value {
    json!({
        "implementation": "flood",
        "endpoint": endpoint,
        "tv": {
            "category": "sonarr",
            "extra_tags": ["hd", "shared"],
            "imported_category": "done-tv",
            "extra_imported_tags": ["shared-archived"],
            "directory": "/flood/tv",
            "additional_tags": [0, 1, 2, 3, 4, 5, 6]
        },
        "movies": {
            "category": "radarr",
            "extra_tags": ["uhd", "shared"],
            "imported_category": "done-mv",
            "extra_imported_tags": ["shared-archived"],
            "directory": "/flood/movies",
            "additional_tags": [0, 1, 2, 3, 4, 5, 6]
        }
    })
}

#[tokio::test]
async fn tribler_torrent_upload_initial_options_seed_limits_and_persistence() {
    let (hash, bytes) = sample_torrent();
    let daemon = crate::tribler_protocol::Daemon::start().await;
    daemon.state.lock().unwrap().next_add_hash = Some(hash.clone());
    let mut cfg = daemon.settings();
    cfg["tv"]["add_paused"] = json!(true);
    cfg["tv"]["recent_priority"] = json!("first");
    cfg["tv"]["older_priority"] = json!("last");
    let config: ProviderSettings = serde_json::from_value(cfg.clone()).unwrap();
    let auth = Credentials::ApiKey {
        api_key: crate::tribler_protocol::KEY.into(),
    };
    let client = HttpClient::new().unwrap();
    let op = || client.operation(Uuid::new_v4()).unwrap();

    let prepared = prepare(
        &op(),
        &config,
        MediaTarget::Episode(1),
        AddSource::Torrent {
            filename: "Harbor.torrent".into(),
            bytes,
        },
        true,
        QbitOptions {
            ratio_limit: Some(1.5),
            seeding_minutes: Some(90),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(
        submit(&op(), &config, Some(&auth), prepared).await.unwrap(),
        AddOutcome::Observed { hash: hash.clone() }
    );
    {
        let f = daemon.state.lock().unwrap();
        assert_eq!(f.adds.len(), 1);
        assert_eq!(f.adds[0]["content_type"], "applications/x-bittorrent");
        assert!(f.adds[0]["torrent_bytes_len"].as_u64().unwrap() > 0);
        assert!(f.adds[0].get("uri").is_none());
        assert_eq!(f.adds[0]["destination"], "/output/series");
        assert_eq!(f.adds[0]["seeding_ratio"], "1.5");
        assert_eq!(f.adds[0]["seeding_time"], "5400");
        assert_eq!(
            f.patches,
            [
                (hash.clone(), json!({"state": "stop"})),
                (hash.clone(), json!({"queue_position": "queue_top"})),
            ]
        );
    }

    let scratch = Scratch::new("tribler");
    let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
    let key = Arc::new(providers::CredentialKey::from_hex(&"41".repeat(32)).unwrap());
    let api = providers::router(db, Some(key));
    let created = api_call(
        &api,
        "POST",
        "/api/v1/providers",
        &json!({
            "name": "Tribler Full",
            "enabled": true,
            "priority": 1,
            "settings": cfg,
            "credentials": {"kind": "api_key", "api_key": crate::tribler_protocol::KEY}
        }),
        201,
    )
    .await;
    assert_eq!(created["settings"]["tv"]["add_paused"], true);
    assert_eq!(created["settings"]["tv"]["recent_priority"], "first");
    assert_eq!(created["settings"]["tv"]["older_priority"], "last");
}

#[tokio::test]
async fn flood_destination_tag_arrays_and_seed_limits() {
    let (endpoint, state, server) = start_flood_mock().await;
    let config: ProviderSettings = serde_json::from_value(flood_settings(&endpoint)).unwrap();
    let client = HttpClient::new().unwrap();
    let op = || client.operation(Uuid::new_v4()).unwrap();

    // Missing required extra_tag must not be claimed as owned.
    let partial_hash = "9".repeat(40);
    state.lock().unwrap().rows.insert(
        partial_hash.to_ascii_uppercase(),
        json!({
            "hash": partial_hash.to_ascii_uppercase(), "name": "Partial",
            "sizeBytes": 8, "bytesDone": 8, "status": ["seeding"],
            "tags": ["sonarr"], "directory": "/flood/tv",
            "downRate": 0, "upRate": 0, "eta": -1, "ratio": 1.0
        }),
    );
    let page = query(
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
    assert!(page.items.is_empty());

    let tv_hash = "a".repeat(40);
    let (_, mv_bytes) = sample_torrent();
    for (domain, source, dyn_tags, expected_dir, expected_tags) in [
        (
            MediaDomain::Tv,
            AddSource::Magnet(format!("magnet:?xt=urn:btih:{tv_hash}")),
            vec!["RADARR", "done-tv", "shared-archived", "dyn-tv"],
            "/flood/tv",
            json!(["sonarr", "hd", "shared", "dyn-tv"]),
        ),
        (
            MediaDomain::Movies,
            AddSource::Torrent {
                filename: "Harbor.torrent".into(),
                bytes: mv_bytes,
            },
            vec!["sonarr", "DONE-MV", "shared-archived", "dyn-mv"],
            "/flood/movies",
            json!(["radarr", "uhd", "shared", "dyn-mv"]),
        ),
    ] {
        let mk_target = || match domain {
            MediaDomain::Tv => MediaTarget::Episode(1),
            MediaDomain::Movies => MediaTarget::Movie(1),
        };
        // Release-mandated seed limits must be refused before any Flood HTTP dispatch.
        let unsupported_opts = [
            QbitOptions {
                ratio_limit: Some(2.0),
                ..Default::default()
            },
            QbitOptions {
                seeding_minutes: Some(120),
                ..Default::default()
            },
            QbitOptions {
                inactive_seeding_minutes: Some(60),
                ..Default::default()
            },
        ];
        for unsupported in unsupported_opts {
            let before_adds = state.lock().unwrap().adds.len();
            let magnet = AddSource::Magnet(format!("magnet:?xt=urn:btih:{tv_hash}"));
            let err = prepare(&op(), &config, mk_target(), magnet, false, unsupported)
                .await
                .err()
                .unwrap();
            assert_eq!(err, QbitError::UnsupportedFeature);
            assert_eq!(state.lock().unwrap().adds.len(), before_adds);
        }
        let prepared = prepare(
            &op(),
            &config,
            mk_target(),
            source,
            false,
            QbitOptions {
                tags: dyn_tags.into_iter().map(str::to_owned).collect(),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        let AddOutcome::Observed { hash } = submit(&op(), &config, None, prepared).await.unwrap()
        else {
            panic!("expected observed outcome");
        };
        control(
            &op(),
            &config,
            None,
            &mk_target(),
            &hash,
            Control::MarkImported,
        )
        .await
        .unwrap();
        // Verify shared extra_imported_tag stays owned cleanly per domain.
        let imported = query(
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
        assert_eq!(imported.items.len(), 1);
        assert_eq!(imported.items[0].hash, hash);
        let s = state.lock().unwrap();
        let last_add = &s.adds.last().unwrap().1;
        assert_eq!(last_add["destination"], expected_dir);
        assert_eq!(last_add["tags"], expected_tags);
        assert!(last_add.get("seedRatioLimit").is_none());
        assert!(last_add.get("seedTimeLimit").is_none());
    }
    let patches = state.lock().unwrap().patches.clone();
    assert_eq!(patches.len(), 2);
    assert_eq!(
        patches[0]["tags"],
        json!([
            "sonarr",
            "hd",
            "shared",
            "dyn-tv",
            "done-tv",
            "shared-archived"
        ])
    );
    assert_eq!(
        patches[1]["tags"],
        json!([
            "radarr",
            "uhd",
            "shared",
            "dyn-mv",
            "done-mv",
            "shared-archived"
        ])
    );
    server.abort();
}

#[tokio::test]
async fn flood_additional_tags_resolve_both_domains() {
    let scratch = Scratch::new("flood-dyn");
    let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
    super::paired_rss_seed::seed(&db).await;
    let c = db.connect().await.unwrap();
    c.execute_batch(
        "UPDATE series SET title='Harbor Lights', year=2024, network='HBO' WHERE id=1;
         UPDATE movie_metadata SET title='Star Voyage', year=2025, studio='A24' WHERE id=1;
         INSERT INTO movie_collections(id,tmdb_id,title) VALUES(1,300,'Voyage Saga');
         INSERT INTO movie_collection_members(collection_id,metadata_id) VALUES(1,1);",
    )
    .await
    .unwrap();
    let key = Arc::new(providers::CredentialKey::from_hex(&"42".repeat(32)).unwrap());
    let (p_router, refresh) = providers::router_with_refresh(db.clone(), Some(key));
    let api = p_router
        .merge(commands::router(db.clone()))
        .merge(hrrdarr::search::router(db.clone(), refresh.clone()));
    let driver = commands::start_driven(db.clone(), refresh).await.unwrap();
    let idx = api_call(
        &api,
        "POST",
        "/api/v1/providers",
        &json!({
            "name": "MyTracker", "enabled": true, "priority": 1,
            "settings": {"implementation": "torznab", "endpoint": "http://127.0.0.1:9",
                "tv": {"categories": [5030], "anime_categories": []}, "movies": {"categories": [2030]}}
        }),
        201,
    )
    .await;
    let idx_id = idx["id"].as_str().unwrap();
    let (endpoint, state, server) = start_flood_mock().await;
    let flood = api_call(
        &api,
        "POST",
        "/api/v1/providers",
        &json!({
            "name": "Flood Dyn", "enabled": true, "priority": 1,
            "settings": flood_settings(&endpoint)
        }),
        201,
    )
    .await;
    assert_eq!(
        flood["settings"]["tv"]["extra_tags"],
        json!(["hd", "shared"])
    );
    assert_eq!(
        flood["settings"]["movies"]["additional_tags"],
        json!([0, 1, 2, 3, 4, 5, 6])
    );
    let flood_id = flood["id"].as_str().unwrap();
    let flood_rev = flood["revision"].as_i64().unwrap();
    c.execute(
        "UPDATE download_refresh_schedules SET next_run_at=unixepoch()+3600",
        (),
    )
    .await
    .unwrap();
    for (idx_i, (media, target, title, cat, hash_char, expected_tags)) in [
        (
            "tv",
            json!({"media_type": "tv", "series_id": 1, "episode_ids": [1]}),
            "Harbor.Lights.S01E01.ENGLISH.1080p.WEB-DL-GRP",
            5030,
            "c",
            vec![
                "harbor-lights",
                "WEBDL-1080p",
                "English",
                "GRP",
                "2024",
                "MyTracker",
                "HBO",
            ],
        ),
        (
            "movies",
            json!({"media_type": "movies", "movie_id": 1}),
            "Star.Voyage.2025.ENGLISH.1080p.WEB-DL-GRP",
            2030,
            "d",
            vec![
                "Voyage Saga",
                "WEBDL-1080p",
                "English",
                "GRP",
                "2025",
                "MyTracker",
                "A24",
            ],
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let push = json!({
            "request_id": Uuid::new_v4(),
            "source": {
                "media_type": media,
                "indexer_id": idx_id,
                "indexer_revision": 1,
                "client_selection": {
                    "kind": "explicit",
                    "provider_id": flood_id,
                    "provider_revision": flood_rev
                }
            },
            "target": target,
            "release": {
                "title": title,
                "guid": format!("flood-dyn-{media}"),
                "download_url": format!("magnet:?xt=urn:btih:{}", hash_char.repeat(40)),
                "category": cat,
                "size_bytes": 1_073_741_824,
                "published_at": "2024-01-01T12:00:00Z"
            }
        });
        push_and_submit(&api, &db, &driver, &push).await;
        let sent_tags: Vec<String> = state.lock().unwrap().adds[idx_i].1["tags"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap().to_owned())
            .collect();
        for want in expected_tags {
            assert!(
                sent_tags.iter().any(|t| t == want),
                "missing tag {want} in {sent_tags:?}"
            );
        }
    }
    drop(driver);
    server.abort();
}

#[tokio::test]
async fn torrent_blackhole_read_only_and_custom_magnet_extension_both_domains() {
    let scratch = Scratch::new("blackhole");
    for parent in ["in", "out"] {
        for cat in ["tv", "films"] {
            let dir = scratch.0.join(parent).join(cat);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
    }
    let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
    super::paired_rss_seed::seed(&db).await;
    let c = db.connect().await.unwrap();
    let key = Arc::new(providers::CredentialKey::from_hex(&"42".repeat(32)).unwrap());
    let (p_router, refresh) = providers::router_with_refresh(db.clone(), Some(key));
    let api = p_router
        .merge(commands::router(db.clone()))
        .merge(hrrdarr::search::router(db.clone(), refresh.clone()));
    let driver = commands::start_driven(db.clone(), refresh).await.unwrap();
    let created = api_call(
        &api,
        "POST",
        "/api/v1/providers",
        &json!({
            "name": "Custom Blackhole", "enabled": true, "priority": 1,
            "settings": {
                "implementation": "torrentblackhole",
                "handoff_folder": scratch.0.join("in"),
                "watch_folder": scratch.0.join("out"),
                "save_magnet_files": true,
                "magnet_file_extension": ".mgn",
                "read_only": false,
                "tv": {"category": "tv"},
                "movies": {"category": "films"}
            }
        }),
        201,
    )
    .await;
    assert_eq!(created["settings"]["magnet_file_extension"], ".mgn");
    assert_eq!(created["settings"]["read_only"], false);
    let parsed: ProviderSettings = serde_json::from_value(created["settings"].clone()).unwrap();
    let probe = blackhole::test(&parsed).await.unwrap();
    assert!(!probe.read_only);
    assert_eq!(probe.domains.len(), 2);

    for bad_ext in [".exe", ".torrent", "mgn", "."] {
        api_call(
            &api,
            "POST",
            "/api/v1/providers",
            &json!({
                "name": format!("Bad {bad_ext}"), "enabled": false, "priority": 1,
                "settings": {
                    "implementation": "torrentblackhole",
                    "handoff_folder": scratch.0.join("in"),
                    "watch_folder": scratch.0.join("out"),
                    "save_magnet_files": true,
                    "magnet_file_extension": bad_ext,
                    "tv": {"category": "tv"},
                    "movies": null
                }
            }),
            400,
        )
        .await;
    }

    let idx = api_call(
        &api,
        "POST",
        "/api/v1/providers",
        &json!({
            "name": "BH Indexer", "enabled": true, "priority": 1,
            "settings": {"implementation": "torznab", "endpoint": "http://127.0.0.1:9",
                "tv": {"categories": [5030], "anime_categories": []}, "movies": {"categories": [2030]}}
        }),
        201,
    )
    .await;
    let idx_id = idx["id"].as_str().unwrap();
    let id = created["id"].as_str().unwrap();
    let rev = created["revision"].as_i64().unwrap();
    c.execute(
        "UPDATE download_refresh_schedules SET next_run_at=unixepoch()+3600",
        (),
    )
    .await
    .unwrap();
    for (media, target, cat, cat_num, title, hash) in [
        (
            "tv",
            json!({"media_type": "tv", "series_id": 1, "episode_ids": [1]}),
            "tv",
            5030,
            "Harbor.S01E01.1080p.WEB-DL",
            "a".repeat(40),
        ),
        (
            "movies",
            json!({"media_type": "movies", "movie_id": 1}),
            "films",
            2030,
            "Harbor.2020.1080p.WEB-DL",
            "b".repeat(40),
        ),
    ] {
        let push = json!({
            "request_id": Uuid::new_v4(),
            "source": {
                "media_type": media,
                "indexer_id": idx_id,
                "indexer_revision": 1,
                "client_selection": {"kind": "explicit", "provider_id": id, "provider_revision": rev}
            },
            "target": target,
            "release": {
                "title": title,
                "guid": format!("bh-{media}"),
                "download_url": format!("magnet:?xt=urn:btih:{hash}"),
                "category": cat_num,
                "size_bytes": 1_073_741_824,
                "published_at": "2024-01-01T12:00:00Z"
            }
        });
        push_and_submit(&api, &db, &driver, &push).await;
        assert!(
            scratch
                .0
                .join("in")
                .join(cat)
                .join(format!("{title}.mgn"))
                .exists()
        );
    }
    drop(driver);
}

#[tokio::test]
async fn aria2_custom_directory_and_seed_limits_both_domains() {
    #[derive(Default)]
    struct State {
        adds: Vec<(String, Value)>,
        torrents: Vec<Value>,
    }
    let state = Arc::new(Mutex::new(State::default()));
    let shared = state.clone();
    let app = Router::new().route(
        "/jsonrpc",
        axum::routing::post(move |Json(req): Json<Value>| {
            let state = shared.clone();
            async move {
                let mut s = state.lock().unwrap();
                let method = req["method"].as_str().unwrap();
                let params = req["params"].as_array().unwrap();
                let result = match method {
                    "aria2.getVersion" => {
                        json!({"version": "1.36.0", "enabledFeatures": ["BitTorrent"]})
                    }
                    "aria2.getGlobalOption" => json!({"dir": "/default"}),
                    "aria2.tellActive" => Value::Array(s.torrents.clone()),
                    "aria2.tellWaiting" | "aria2.tellStopped" => json!([]),
                    "aria2.addUri" | "aria2.addTorrent" => {
                        let opts = if method == "aria2.addUri" {
                            params[1].clone()
                        } else {
                            params[2].clone()
                        };
                        let gid = format!("{:016x}", s.adds.len() + 1);
                        let hash = if method == "aria2.addUri" {
                            params[0][0]
                                .as_str()
                                .unwrap()
                                .rsplit(':')
                                .next()
                                .unwrap()
                                .to_owned()
                        } else {
                            sample_torrent().0
                        };
                        s.torrents.push(json!({
                            "gid": gid, "status": "active", "totalLength": "8",
                            "completedLength": "8", "uploadLength": "12",
                            "downloadSpeed": "0", "uploadSpeed": "0", "infoHash": hash,
                            "dir": opts["dir"], "bittorrent": {"info": {"name": "Item"}}
                        }));
                        s.adds.push((method.into(), opts));
                        json!(gid)
                    }
                    other => panic!("unexpected aria2 method {other}"),
                };
                Json(json!({"jsonrpc": "2.0", "id": req["id"], "result": result}))
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/jsonrpc", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let config: ProviderSettings = serde_json::from_value(json!({
        "implementation": "aria2",
        "endpoint": endpoint,
        "tv": {"category": "tv", "directory": "/custom/tv"},
        "movies": {"category": "films", "directory": "/custom/movies"}
    }))
    .unwrap();
    let client = HttpClient::new().unwrap();
    let op = || client.operation(Uuid::new_v4()).unwrap();
    let (_, mv_bytes) = sample_torrent();
    for (target, source, expected_dir) in [
        (
            MediaTarget::Episode(1),
            AddSource::Magnet(format!("magnet:?xt=urn:btih:{}", "a".repeat(40))),
            "/custom/tv",
        ),
        (
            MediaTarget::Movie(1),
            AddSource::Torrent {
                filename: "Harbor.torrent".into(),
                bytes: mv_bytes,
            },
            "/custom/movies",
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
        assert!(matches!(
            submit(&op(), &config, None, prepared).await.unwrap(),
            AddOutcome::Observed { .. }
        ));
        let s = state.lock().unwrap();
        let last = &s.adds.last().unwrap().1;
        assert_eq!(last["dir"], expected_dir);
        assert_eq!(last["seed-ratio"], "1.75");
        assert_eq!(last["seed-time"], "90");
    }
    let overlap_cfg: ProviderSettings = serde_json::from_value(json!({
        "implementation": "aria2",
        "endpoint": endpoint,
        "tv": {"category": "tv", "directory": "/default/films"},
        "movies": {"category": "films"}
    }))
    .unwrap();
    assert_eq!(
        test_connection(&op(), &overlap_cfg, None)
            .await
            .unwrap_err()
            .error,
        QbitError::ScopeConflict
    );
    server.abort();
}
