//! Owned v8 loopback fixture. Each domain must reject its sibling's hash, a
//! foreign folder with the same suffix, and a path change between reads.
use super::rqbit_rpc::{Scratch, start, torrent};
use hrrdarr::{
    api::MediaDomain,
    db::MediaTarget,
    providers::{
        Credentials, ProviderSettings,
        http::{HttpClient, HttpError},
        label_client::{
            control, details, prepare, reconcile, refresh_pages, submit, test_connection,
        },
        qbittorrent::{
            AddOutcome, AddSource, Control, DownloadStatus, QbitError, QbitOptions, Reconciliation,
        },
    },
};
use serde_json::{Value, json};
use std::fs;
use uuid::Uuid;

fn settings(endpoint: &str) -> Value {
    json!({"implementation":"rqbit","endpoint":endpoint,"download_root":"/remote",
        "tv":{"category":"series"},"movies":{"category":"films"}})
}

fn magnet(hash: &str) -> AddSource {
    AddSource::Magnet(format!("magnet:?xt=urn:btih:{hash}"))
}

#[tokio::test]
async fn invalid_roots_versions_and_denied_access_never_mutate() {
    let (origin, state, _server) = start().await;
    let client = HttpClient::new().unwrap();
    let op = client.operation(Uuid::new_v4()).unwrap();
    let config: ProviderSettings = serde_json::from_value(settings(&origin)).unwrap();
    for root in [
        "",
        "/",
        "/remote/",
        "/remote//nested",
        "/remote/../other",
        "/remote/./other",
        "remote",
        "C:\\remote",
        "/remote\\movies",
        "/remote:files",
    ] {
        let mut bad = settings(&origin);
        bad["download_root"] = json!(root);
        let bad: ProviderSettings = serde_json::from_value(bad).unwrap();
        assert_eq!(
            test_connection(&op, &bad, None).await.unwrap_err().error,
            QbitError::InvalidRequest,
            "{root}"
        );
    }

    let hash = "a".repeat(40);
    state
        .lock()
        .unwrap()
        .torrents
        .push(torrent(&hash, "films", "Movie", 8));
    for (version, error) in [
        ("7.99.99", QbitError::UnsupportedVersion),
        ("8.0.0-rc.1", QbitError::UnsupportedVersion),
        ("8.0", QbitError::InvalidResponse),
        ("vv8.0.0", QbitError::InvalidResponse),
        ("8.0.0+", QbitError::InvalidResponse),
        ("8.1.0-fake/version", QbitError::InvalidResponse),
    ] {
        state.lock().unwrap().version = version.into();
        let prepared = prepare(
            &op,
            &config,
            MediaTarget::Episode(7),
            magnet(&"b".repeat(40)),
            true,
            QbitOptions::default(),
        )
        .await
        .unwrap();
        assert_eq!(
            submit(&op, &config, None, prepared).await,
            Err(error),
            "{version}"
        );
        assert_eq!(
            control(
                &op,
                &config,
                None,
                &MediaTarget::Movie(7),
                &hash,
                Control::Remove { delete_files: true },
            )
            .await,
            Err(error),
            "{version}"
        );
    }
    state.lock().unwrap().version = "v8.0.0+build.1".into();
    state.lock().unwrap().authorization = Some("Basic dXNlcjpwYXNz".into());
    assert_eq!(
        test_connection(&op, &config, None).await.unwrap_err().error,
        QbitError::Http(HttpError::Authentication)
    );
    let login = Credentials::UsernamePassword {
        username: "user".into(),
        password: "pass".into(),
    };
    let tested = test_connection(&op, &config, Some(&login)).await.unwrap();
    assert_eq!(tested.client_version, "v8.0.0+build.1");
    let state = state.lock().unwrap();
    assert!(state.adds.is_empty());
    assert!(state.controls.is_empty());
}

#[tokio::test]
async fn raw_file_and_lost_magnet_are_owned_by_exact_folder_and_hash() {
    let (origin, state, _server) = start().await;
    let config: ProviderSettings = serde_json::from_value(settings(&origin)).unwrap();
    let client = HttpClient::new().unwrap();
    let op = client.operation(Uuid::new_v4()).unwrap();
    let info =
        b"d6:lengthi8e4:name10:Harbor.mkv12:piece lengthi16384e6:pieces20:aaaaaaaaaaaaaaaaaaaae";
    let hash: String = ring::digest::digest(&ring::digest::SHA1_FOR_LEGACY_USE_ONLY, info)
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let bytes = [
        b"d8:announce17:http://t.invalid/4:info".as_slice(),
        info,
        b"e",
    ]
    .concat();
    let file = AddSource::Torrent {
        filename: "Harbor.torrent".into(),
        bytes: bytes.clone(),
    };
    let movie = prepare(
        &op,
        &config,
        MediaTarget::Movie(7),
        file,
        false,
        QbitOptions::default(),
    )
    .await
    .unwrap();
    let foreign = json!({"info_hash":"d".repeat(40),"output_folder":""});
    state.lock().unwrap().torrents.push(foreign.clone());
    state.lock().unwrap().next_add = Some(torrent(&hash, "films", "Harbor", 8));
    assert_eq!(
        submit(&op, &config, None, movie).await.unwrap(),
        AddOutcome::Observed { hash: hash.clone() }
    );
    let tv_hash = "c".repeat(40);
    let tv = prepare(
        &op,
        &config,
        MediaTarget::Episode(7),
        magnet(&tv_hash),
        true,
        QbitOptions::default(),
    )
    .await
    .unwrap();
    let identity = serde_json::from_value(serde_json::to_value(tv.identity()).unwrap()).unwrap();
    state.lock().unwrap().next_add = Some(torrent(&tv_hash, "series", "Harbor", 8));
    state.lock().unwrap().lose_add = true;
    assert_eq!(
        submit(&op, &config, None, tv).await,
        Err(QbitError::MutationUnknown)
    );
    let op = client.operation(Uuid::new_v4()).unwrap();
    assert_eq!(
        reconcile(&op, &config, None, &identity).await.unwrap(),
        Reconciliation::Observed {
            hash: tv_hash.clone()
        }
    );
    for (target, expected) in [
        (
            MediaTarget::Episode(7),
            Ok(AddOutcome::AlreadyPresent {
                hash: tv_hash.clone(),
            }),
        ),
        (MediaTarget::Movie(7), Err(QbitError::ScopeConflict)),
    ] {
        let replay = prepare(
            &op,
            &config,
            target,
            magnet(&tv_hash),
            true,
            QbitOptions::default(),
        )
        .await
        .unwrap();
        assert_eq!(submit(&op, &config, None, replay).await, expected);
    }
    let state = state.lock().unwrap();
    assert_eq!(
        state.adds,
        [
            (
                format!("/remote/films/{hash}"),
                "false".into(),
                bytes.into()
            ),
            (
                format!("/remote/series/{tv_hash}"),
                "true".into(),
                format!("magnet:?xt=urn:btih:{tv_hash}").into()
            ),
        ]
    );
    assert_eq!(state.torrents[0], foreign);
    assert!(state.controls.is_empty());
}

#[tokio::test]
async fn version_paths_and_removal_are_checked_for_both_domains() {
    let (origin, state, _server) = start().await;
    let scratch = Scratch::new();
    let settings = settings(&origin);
    let config: ProviderSettings = serde_json::from_value(settings.clone()).unwrap();
    state.lock().unwrap().version = "7.9.9".into();
    let client = HttpClient::new().unwrap();
    let op = client.operation(Uuid::new_v4()).unwrap();
    assert_eq!(
        test_connection(&op, &config, None).await.unwrap_err().error,
        QbitError::UnsupportedVersion
    );
    state.lock().unwrap().version = "8.1.1".into();
    assert_eq!(
        test_connection(&op, &config, None)
            .await
            .unwrap()
            .domains
            .len(),
        2
    );
    for (key, domain, target, other, folder, hash, delete) in [
        (
            "tv",
            MediaDomain::Tv,
            MediaTarget::Episode(7),
            MediaTarget::Movie(7),
            "series",
            "a".repeat(40),
            false,
        ),
        (
            "movies",
            MediaDomain::Movies,
            MediaTarget::Movie(7),
            MediaTarget::Episode(7),
            "films",
            "b".repeat(40),
            true,
        ),
    ] {
        // Reasoning: `add_paused`, `recent_priority`, and `older_priority` were previously
        // rejected here before protocol-level initial pause/priority support was added to RQBit.
        // Unsupported fields (`category: ".."`, `seed_ratio_percent`, `imported_category`) still fail.
        for (field, value) in [
            ("category", json!("..")),
            ("seed_ratio_percent", json!(200)),
            ("imported_category", json!("done")),
        ] {
            let mut bad = settings.clone();
            bad[key][field] = value;
            let bad: ProviderSettings = serde_json::from_value(bad).unwrap();
            assert!(test_connection(&op, &bad, None).await.is_err());
        }
        let source = scratch.0.join(&hash);
        fs::write(&source, b"download").unwrap();
        let unrelated = torrent(&"d".repeat(40), "other", "Keep", 8);
        {
            let mut remote = state.lock().unwrap();
            remote.files.insert(hash.clone(), source.clone());
            remote.torrents = vec![torrent(&hash, folder, "Harbor", 8), unrelated.clone()];
            remote.controls.clear();
        }
        for wrong in [
            format!("/other/{folder}/{hash}"),
            format!("/remote/{folder}/{}", "d".repeat(40)),
            format!("/remote/{folder}/../{hash}"),
        ] {
            state.lock().unwrap().torrents[0]["output_folder"] = json!(wrong);
            assert!(
                refresh_pages(&op, &config, None, domain)
                    .await
                    .unwrap()
                    .is_empty()
            );
            assert_eq!(
                control(
                    &op,
                    &config,
                    None,
                    &target,
                    &hash,
                    Control::Remove { delete_files: true }
                )
                .await,
                Err(QbitError::ScopeConflict)
            );
        }
        state.lock().unwrap().torrents[0]["output_folder"] =
            json!(format!("/remote/{folder}/{hash}"));
        let page = refresh_pages(&op, &config, None, domain).await.unwrap();
        assert_eq!(page.len(), 1);
        assert!(page[0].completed);
        assert_eq!(page[0].hash, hash);
        assert_eq!(page[0].category, folder);
        assert_eq!(page[0].ratio, 2.);
        assert_eq!(page[0].upload_bytes_per_second, 262_144);
        assert_eq!(page[0].seeding_seconds, None);
        for unsupported in [
            Control::Priority { first: true },
            Control::ShareLimits {
                ratio: 1.,
                seeding_minutes: 15,
                inactive_seeding_minutes: None,
            },
        ] {
            assert_eq!(
                control(&op, &config, None, &target, &hash, unsupported).await,
                Err(QbitError::UnsupportedFeature)
            );
        }
        assert!(state.lock().unwrap().controls.is_empty());
        // A finished torrent remains importable while paused, but a no-op resume must fail.
        control(&op, &config, None, &target, &hash, Control::Pause)
            .await
            .unwrap();
        assert!(refresh_pages(&op, &config, None, domain).await.unwrap()[0].completed);
        state.lock().unwrap().ignore_start = true;
        assert_eq!(
            control(&op, &config, None, &target, &hash, Control::Resume).await,
            Err(QbitError::MutationUnknown)
        );
        state.lock().unwrap().ignore_start = false;
        control(&op, &config, None, &target, &hash, Control::Resume)
            .await
            .unwrap();
        assert_eq!(
            control(
                &op,
                &config,
                None,
                &other,
                &hash,
                Control::Remove { delete_files: true }
            )
            .await,
            Err(QbitError::ScopeConflict)
        );
        let result = details(&op, &config, None, &target, &hash).await.unwrap();
        assert_eq!(result.files[0].name, "Harbor.mkv");
        state.lock().unwrap().changed_detail = true;
        assert!(matches!(
            details(&op, &config, None, &target, &hash).await,
            Err(QbitError::ScopeConflict)
        ));
        assert_eq!(
            control(
                &op,
                &config,
                None,
                &target,
                &hash,
                Control::Remove { delete_files: true }
            )
            .await,
            Err(QbitError::ScopeConflict)
        );
        state.lock().unwrap().changed_detail = false;
        control(
            &op,
            &config,
            None,
            &target,
            &hash,
            Control::Remove {
                delete_files: delete,
            },
        )
        .await
        .unwrap();
        let remote = state.lock().unwrap();
        assert_eq!(
            remote.controls,
            [
                "pause",
                "start",
                "start",
                if delete { "delete" } else { "forget" }
            ]
            .map(|verb| (hash.clone(), verb.to_owned()))
        );
        assert_eq!(remote.torrents, [unrelated]);
        if delete {
            assert!(!source.try_exists().unwrap());
        } else {
            assert_eq!(fs::read(source).unwrap(), b"download");
        }
    }
}

#[tokio::test]
async fn unfinished_full_progress_never_imports_and_live_stats_preserve_units() {
    let (origin, state, _server) = start().await;
    let config: ProviderSettings = serde_json::from_value(settings(&origin)).unwrap();
    let client = HttpClient::new().unwrap();
    let op = client.operation(Uuid::new_v4()).unwrap();
    let mut row = torrent(&"a".repeat(40), "films", "Harbor", 8);
    row["stats"]["finished"] = json!(false);
    row["stats"]["state"] = json!("paused");
    state.lock().unwrap().torrents.push(row);
    let page = refresh_pages(&op, &config, None, MediaDomain::Movies)
        .await
        .unwrap();
    assert!(!page[0].completed);
    {
        let mut remote = state.lock().unwrap();
        let stats = &mut remote.torrents[0]["stats"];
        stats["progress_bytes"] = json!(4);
        stats["uploaded_bytes"] = json!(1);
        stats["state"] = json!("live");
        stats["live"] =
            json!({"download_speed":{"mbps":0.5},"time_remaining":{"duration":{"secs":12}}});
    }
    let page = refresh_pages(&op, &config, None, MediaDomain::Movies)
        .await
        .unwrap();
    assert_eq!(page[0].status, DownloadStatus::Downloading);
    assert_eq!(page[0].download_bytes_per_second, 524_288);
    assert_eq!(page[0].remaining_bytes, Some(4));
    assert_eq!(page[0].eta_seconds, Some(12));
    assert_eq!(page[0].ratio, 0.25);
}

#[tokio::test]
async fn initial_pause_and_priority_options_wire_cleanly_in_both_domains() {
    use axum::{Json, Router, extract::State, http::Uri, routing::get};
    use std::sync::{Arc, Mutex};

    #[derive(Default)]
    struct Capture {
        queries: Vec<String>,
        torrents: Vec<Value>,
    }
    let cap = Arc::new(Mutex::new(Capture::default()));
    let app = Router::new()
        .route(
            "/",
            get(|| async { Json(json!({"version": "8.1.1"})) }),
        )
        .route(
            "/torrents",
            get(|State(cap): State<Arc<Mutex<Capture>>>| async move {
                Json(json!({"torrents": cap.lock().unwrap().torrents.clone()}))
            })
            .post(|State(cap): State<Arc<Mutex<Capture>>>, uri: Uri| async move {
                let query = uri.query().unwrap_or("").to_owned();
                let params: std::collections::HashMap<_, _> =
                    url::form_urlencoded::parse(query.as_bytes())
                        .into_owned()
                        .collect();
                let folder = params.get("output_folder").cloned().unwrap_or_default();
                let hash = folder.rsplit('/').next().unwrap_or("").to_owned();
                let mut guard = cap.lock().unwrap();
                guard.queries.push(query);
                let id = guard.torrents.len() + 1;
                guard.torrents.push(json!({
                    "id": id,
                    "info_hash": hash,
                    "name": "Harbor",
                    "output_folder": folder,
                    "stats": {
                        "state": if params.get("paused").map(String::as_str) == Some("true") { "paused" } else { "live" },
                        "finished": false,
                        "progress_bytes": 0,
                        "total_bytes": 8,
                        "uploaded_bytes": 0,
                        "file_progress": [0]
                    },
                    "files": [{"name": "Harbor.mkv", "length": 8, "included": true}]
                }));
                Json(json!({"output_folder": folder, "details": {"info_hash": hash}}))
            }),
        )
        .route(
            "/torrents/{hash}",
            get(
                |State(cap): State<Arc<Mutex<Capture>>>,
                 axum::extract::Path(hash): axum::extract::Path<String>| async move {
                    let row = cap
                        .lock()
                        .unwrap()
                        .torrents
                        .iter()
                        .find(|t| t["info_hash"] == hash)
                        .cloned()
                        .unwrap_or_else(|| json!({}));
                    Json(row)
                },
            ),
        )
        .with_state(cap.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let cfg: ProviderSettings = serde_json::from_value(json!({
        "implementation": "rqbit",
        "endpoint": origin,
        "download_root": "/remote",
        "tv": {
            "category": "series",
            "add_paused": true,
            "recent_priority": "first",
            "older_priority": "last"
        },
        "movies": {
            "category": "films",
            "add_paused": false,
            "recent_priority": "last",
            "older_priority": "first"
        }
    }))
    .unwrap();
    let client = HttpClient::new().unwrap();
    let op = client.operation(Uuid::new_v4()).unwrap();
    assert_eq!(
        test_connection(&op, &cfg, None)
            .await
            .unwrap()
            .domains
            .len(),
        2
    );

    // TV recent: paused=true AND priority=first.
    let tv_recent_hash = "1".repeat(40);
    let tv_recent = prepare(
        &op,
        &cfg,
        MediaTarget::Episode(7),
        magnet(&tv_recent_hash),
        true,
        QbitOptions::default(),
    )
    .await
    .unwrap();
    assert_eq!(
        submit(&op, &cfg, None, tv_recent).await.unwrap(),
        AddOutcome::Observed {
            hash: tv_recent_hash
        }
    );

    // TV older: paused=true, priority omitted (older_priority = last).
    let tv_older_hash = "2".repeat(40);
    let tv_older = prepare(
        &op,
        &cfg,
        MediaTarget::Episode(8),
        magnet(&tv_older_hash),
        false,
        QbitOptions::default(),
    )
    .await
    .unwrap();
    assert_eq!(
        submit(&op, &cfg, None, tv_older).await.unwrap(),
        AddOutcome::Observed {
            hash: tv_older_hash
        }
    );

    // Movies recent: paused omitted, priority omitted (recent_priority = last).
    let mv_recent_hash = "3".repeat(40);
    let mv_recent = prepare(
        &op,
        &cfg,
        MediaTarget::Movie(7),
        magnet(&mv_recent_hash),
        true,
        QbitOptions::default(),
    )
    .await
    .unwrap();
    assert_eq!(
        submit(&op, &cfg, None, mv_recent).await.unwrap(),
        AddOutcome::Observed {
            hash: mv_recent_hash
        }
    );

    // Movies older: paused omitted, priority=first (older_priority = first).
    let mv_older_hash = "4".repeat(40);
    let mv_older = prepare(
        &op,
        &cfg,
        MediaTarget::Movie(8),
        magnet(&mv_older_hash),
        false,
        QbitOptions::default(),
    )
    .await
    .unwrap();
    assert_eq!(
        submit(&op, &cfg, None, mv_older).await.unwrap(),
        AddOutcome::Observed {
            hash: mv_older_hash
        }
    );

    let queries = cap.lock().unwrap().queries.clone();
    assert_eq!(queries.len(), 4);
    assert!(
        queries[0].contains("paused=true") && queries[0].contains("priority=first"),
        "{}",
        queries[0]
    );
    assert!(
        queries[1].contains("paused=true") && !queries[1].contains("priority="),
        "{}",
        queries[1]
    );
    assert!(
        !queries[2].contains("paused=") && !queries[2].contains("priority="),
        "{}",
        queries[2]
    );
    assert!(
        !queries[3].contains("paused=") && queries[3].contains("priority=first"),
        "{}",
        queries[3]
    );
    server.abort();
}

#[tokio::test]
async fn rqbit_provider_api_persists_initial_pause_and_priority_options() {
    use super::rqbit_rpc::serve;
    use hrrdarr::{db::Database, providers};
    use std::{sync::Arc, time::Duration};

    let scratch = Scratch::new();
    let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
    let (base, _server) = serve(providers::router(db.clone(), None)).await;
    let http = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(6))
        .build()
        .unwrap();

    let create_body = json!({
        "name": "RQBit Options",
        "enabled": true,
        "priority": 1,
        "settings": {
            "implementation": "rqbit",
            "endpoint": "http://127.0.0.1:3030",
            "download_root": "/remote",
            "tv": {
                "category": "series",
                "add_paused": true,
                "recent_priority": "first",
                "older_priority": "last"
            },
            "movies": {
                "category": "films",
                "add_paused": false,
                "recent_priority": "last",
                "older_priority": "first"
            }
        }
    });
    let resp = http
        .post(format!("{base}/api/v1/providers"))
        .header("content-type", "application/json")
        .body(create_body.to_string())
        .send()
        .await
        .unwrap();
    let status = resp.status().as_u16();
    let created: Value = serde_json::from_str(&resp.text().await.unwrap()).unwrap();
    assert_eq!(status, 201, "{created}");
    assert_eq!(created["settings"]["tv"]["add_paused"], true);
    assert_eq!(created["settings"]["tv"]["recent_priority"], "first");
    assert_eq!(created["settings"]["tv"]["older_priority"], "last");
    assert_eq!(created["settings"]["movies"]["add_paused"], false);
    assert_eq!(created["settings"]["movies"]["recent_priority"], "last");
    assert_eq!(created["settings"]["movies"]["older_priority"], "first");

    let provider_id = created["id"].as_str().unwrap().to_owned();
    let conn = db.connect().await.unwrap();
    let mut rows = conn
        .query(
            "SELECT media_type, initial_state, recent_priority, older_priority
             FROM provider_scopes WHERE provider_id=? ORDER BY media_type",
            [provider_id.as_str()],
        )
        .await
        .unwrap();
    let mut persisted = Vec::new();
    while let Some(row) = rows.next().await.unwrap() {
        persisted.push((
            row.get::<String>(0).unwrap(),
            row.get::<String>(1).unwrap(),
            row.get::<i64>(2).unwrap(),
            row.get::<i64>(3).unwrap(),
        ));
    }
    assert_eq!(
        persisted,
        vec![
            ("movies".into(), "started".into(), 0, 1),
            ("tv".into(), "stopped".into(), 1, 0),
        ]
    );

    // Exercise rqbit_scope_update via PUT /api/v1/providers/{id}.
    let update_body = json!({
        "revision": created["revision"],
        "name": "RQBit Options",
        "enabled": true,
        "priority": 1,
        "settings": {
            "implementation": "rqbit",
            "endpoint": "http://127.0.0.1:3030",
            "download_root": "/remote",
            "tv": {
                "category": "series",
                "add_paused": false,
                "recent_priority": "last",
                "older_priority": "first"
            },
            "movies": {
                "category": "films",
                "add_paused": true,
                "recent_priority": "first",
                "older_priority": "first"
            }
        }
    });
    let resp = http
        .put(format!("{base}/api/v1/providers/{provider_id}"))
        .header("content-type", "application/json")
        .body(update_body.to_string())
        .send()
        .await
        .unwrap();
    let status = resp.status().as_u16();
    let updated: Value = serde_json::from_str(&resp.text().await.unwrap()).unwrap();
    assert_eq!(status, 200, "{updated}");
    assert_eq!(updated["settings"]["movies"]["add_paused"], true);
    assert_eq!(updated["settings"]["movies"]["recent_priority"], "first");
    assert_eq!(updated["settings"]["movies"]["older_priority"], "first");

    let mut rows = conn
        .query(
            "SELECT media_type, initial_state, recent_priority, older_priority
             FROM provider_scopes WHERE provider_id=? ORDER BY media_type",
            [provider_id.as_str()],
        )
        .await
        .unwrap();
    let mut after = Vec::new();
    while let Some(row) = rows.next().await.unwrap() {
        after.push((
            row.get::<String>(0).unwrap(),
            row.get::<String>(1).unwrap(),
            row.get::<i64>(2).unwrap(),
            row.get::<i64>(3).unwrap(),
        ));
    }
    assert_eq!(
        after,
        vec![
            ("movies".into(), "stopped".into(), 1, 1),
            ("tv".into(), "started".into(), 0, 1),
        ]
    );
}
