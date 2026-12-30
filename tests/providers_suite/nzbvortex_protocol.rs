//! NZBVortex 2.3 contract fixture on ephemeral loopback. The API level,
//! groups, login result, numeric ID and submitted UUID are independent facts.
use axum::{Json, Router, http::Uri};
use hrrdarr::{
    api::MediaDomain,
    db::MediaTarget,
    providers::{
        Credentials, ProviderSettings,
        http::{HttpClient, HttpError},
        nzbvortex as vortex,
        qbittorrent::{Control, DownloadDiagnostic, DownloadStatus, QbitError},
        sabnzbd,
    },
};
use serde_json::json;
use std::sync::{Arc, Mutex};
use uuid::Uuid;

#[tokio::test]
async fn version_group_and_remote_ownership_are_checked_before_removal() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let data = Arc::new(Mutex::new(
        json!({"level":"2.2","result":"successful","groups":[{"groupName":"TV Shows"},{"groupName":"Movies"}],"nzbs":[],"removals":[]}),
    ));
    let shared = data.clone();
    let app = Router::new().fallback(move |uri: Uri| {
        let state = shared.clone();
        async move {
            let mut s = state.lock().unwrap();
            let params: std::collections::HashMap<_, _> =
                url::form_urlencoded::parse(uri.query().unwrap_or("").as_bytes())
                    .into_owned()
                    .collect();
            let path = uri.path().strip_prefix("/api/").unwrap();
            if !path.starts_with("app/") && !path.starts_with("auth/") {
                assert_eq!(params["sessionid"], "private-session")
            }
            let value = match path {
                "app/appversion" => json!({"version":"3.4.1"}),
                "app/apilevel" => json!({"apiLevel":s["level"]}),
                "auth/nonce" => json!({"authNonce":"sample"}),
                "auth/login" => json!({"loginResult":s["result"],"sessionId":"private-session"}),
                "group" => json!({"groups":s["groups"]}),
                "nzb" => json!({"nzbs":s["nzbs"]}),
                "file/21" | "file/22" => json!({"files":[{"fileName":"Release.mkv"}]}),
                "nzb/21/cancel" | "nzb/22/cancelDelete" => {
                    s["removals"].as_array_mut().unwrap().push(json!(path));
                    s["nzbs"] = json!([]);
                    json!({"result":"ok"})
                }
                _ => panic!("unexpected client action"),
            };
            Json(value)
        }
    });
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let input = json!({"implementation":"nzbvortex","endpoint":endpoint,"tv":{"category":"TV Shows"},"movies":{"category":"Movies"}});
    let cfg: ProviderSettings = serde_json::from_value(input.clone()).unwrap();
    let credentials = Credentials::ApiKey {
        api_key: "fixture-secret".into(),
    };
    let creds = Some(&credentials);
    let client = HttpClient::new().unwrap();
    let provider = Uuid::new_v4();
    let op = client.operation(provider).unwrap();
    assert_eq!(
        vortex::test_connection(&op, &cfg, creds).await.unwrap_err(),
        QbitError::UnsupportedVersion
    );
    data.lock().unwrap()["level"] = json!("2.3");
    data.lock().unwrap()["result"] = json!("failed");
    assert_eq!(
        vortex::test_connection(&op, &cfg, creds).await.unwrap_err(),
        QbitError::Http(HttpError::Authentication)
    );
    data.lock().unwrap()["result"] = json!("successful");
    assert_eq!(
        vortex::test_connection(&op, &cfg, creds)
            .await
            .unwrap()
            .domains
            .len(),
        2
    );
    for (key, group, domain, target, other, id, delete) in [
        (
            "tv",
            "TV Shows",
            MediaDomain::Tv,
            MediaTarget::Episode(1),
            MediaTarget::Movie(1),
            21,
            false,
        ),
        (
            "movies",
            "Movies",
            MediaDomain::Movies,
            MediaTarget::Movie(1),
            MediaTarget::Episode(1),
            22,
            true,
        ),
    ] {
        let mut missing = input.clone();
        missing[key]["category"] = json!("missing");
        let missing: ProviderSettings = serde_json::from_value(missing).unwrap();
        assert_eq!(
            vortex::test_connection(&op, &missing, creds)
                .await
                .unwrap_err(),
            QbitError::ScopeConflict
        );
        let prepared = sabnzbd::prepare(
            provider,
            &cfg,
            if key == "tv" {
                MediaTarget::Episode(1)
            } else {
                MediaTarget::Movie(1)
            },
            format!("{endpoint}/a.nzb"),
            "Release",
            false,
        )
        .unwrap();
        let token = &prepared.identity().hashes()[0];
        let task = json!({"id":id,"addUUID":format!("mock-{id}"),"state":22,"uiTitle":"Release","nzbFilename":format!("Release.hrrdarr-{token}.nzb"),"groupName":group,"totalDownloadSize":42,"downloadedSize":21});
        for (state, status, message) in [
            (
                5,
                DownloadStatus::Failed,
                Some("Encrypted download: password required"),
            ),
            (23, DownloadStatus::Warning, None),
        ] {
            let mut row = task.clone();
            row["state"] = json!(state);
            row["isPaused"] = json!(true);
            row["statusText"] = json!("PRIVATE_PASSWORD");
            data.lock().unwrap()["nzbs"] = json!([row]);
            let jobs = vortex::refresh_pages(&op, &cfg, creds, domain)
                .await
                .unwrap();
            assert_eq!(jobs[0].status, status);
            assert_eq!(jobs[0].diagnostic, Some(DownloadDiagnostic::Error));
            assert_eq!(jobs[0].message.as_deref(), message);
            assert!(!jobs[0].completed);
        }
        data.lock().unwrap()["nzbs"] = json!([task]);
        let jobs = vortex::refresh_pages(&op, &cfg, creds, domain)
            .await
            .unwrap();
        assert_eq!(jobs[0].status, DownloadStatus::Failed);
        let hash = &jobs[0].hash;
        assert_eq!(
            vortex::remove(&op, &cfg, creds, &other, hash, true).await,
            Err(QbitError::NotFound)
        );
        data.lock().unwrap()["nzbs"][0]["groupName"] = json!("foreign");
        assert!(matches!(
            vortex::reconcile(&op, &cfg, creds, prepared.identity()).await,
            Err(QbitError::ScopeConflict)
        ));
        data.lock().unwrap()["nzbs"] = json!([task, task]);
        assert!(matches!(
            vortex::reconcile(&op, &cfg, creds, prepared.identity()).await,
            Err(QbitError::ScopeConflict)
        ));
        data.lock().unwrap()["nzbs"] = json!([task]);
        // Only a folder named after the job is its own. A shared destination names one file.
        for (destination, storage, own_folder) in [
            ("/done/Release", "/done/Release", true),
            ("/done/shared", "/done/shared/Release.mkv", false),
        ] {
            let mut done = task.clone();
            done["state"] = json!(20);
            done["downloadedSize"] = json!(42);
            done["destinationPath"] = json!(destination);
            data.lock().unwrap()["nzbs"] = json!([done]);
            let job = vortex::job(&op, &cfg, creds, &target, hash).await.unwrap();
            assert_eq!(job.storage.as_deref(), Some(storage));
            assert_eq!((job.own_folder, job.single_file), (own_folder, !own_folder));
        }
        // A full page of finished jobs, whoever owns them, may hide an older one (#355). Active jobs
        // do not count towards the page.
        for (finished, active, complete) in [(29, 5, true), (30, 0, false)] {
            let job = |id: u32, state: u32| json!({"id":100+id,"state":state,"uiTitle":"Foreign","nzbFilename":"Foreign.nzb"});
            let mut rows: Vec<_> = (0..finished).map(|id| job(id, 20 + id % 5)).collect();
            rows.extend((0..active).map(|id| job(50 + id, id)));
            data.lock().unwrap()["nzbs"] = json!(rows);
            let listing = vortex::refresh_listing(&op, &cfg, creds, domain)
                .await
                .unwrap();
            assert_eq!((listing.items.len(), listing.complete), (0, complete));
        }
        data.lock().unwrap()["nzbs"] = json!([task]);
        // Non-removal control actions are refused without touching the client.
        assert!(matches!(
            vortex::control(&op, &cfg, creds, &target, hash, Control::Pause).await,
            Err(QbitError::UnsupportedFeature)
        ));
        // The dispatch wrapper delegates removal to the same owned cancel path.
        vortex::control(
            &op,
            &cfg,
            creds,
            &target,
            hash,
            Control::Remove {
                delete_files: delete,
            },
        )
        .await
        .unwrap();
    }
    assert_eq!(
        data.lock().unwrap()["removals"],
        json!(["nzb/21/cancel", "nzb/22/cancelDelete"])
    );
    server.abort();
}

#[tokio::test]
async fn group_output_roots_and_both_domain_submissions_are_checked() {
    use axum::routing::any;
    use hrrdarr::providers::qbittorrent::AddOutcome;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let data = Arc::new(Mutex::new(json!({
        "groups": [
            {"groupName": "TV Shows", "savePath": "/downloads/vortex/tv/"},
            {"groupName": "Movies", "destinationPath": "/downloads/vortex/movies"}
        ],
        "nzbs": [],
        "adds": []
    })));
    let shared = data.clone();
    let app = Router::new().fallback(any(move |uri: Uri, body: axum::body::Bytes| {
        let state = shared.clone();
        async move {
            let mut s = state.lock().unwrap();
            let params: std::collections::HashMap<_, _> =
                url::form_urlencoded::parse(uri.query().unwrap_or("").as_bytes())
                    .into_owned()
                    .collect();
            if uri.path() == "/release.nzb" {
                return (
                    axum::http::StatusCode::OK,
                    "<nzb><file><segments><segment>a@b.invalid</segment></segments></file></nzb>",
                )
                    .into_response();
            }
            let path = uri.path().strip_prefix("/api/").unwrap();
            let value = match path {
                "app/appversion" => json!({"version":"3.4.1"}),
                "app/apilevel" => json!({"apiLevel":"2.3"}),
                "auth/nonce" => json!({"authNonce":"sample"}),
                "auth/login" => json!({"loginResult":"successful","sessionId":"private-session"}),
                "group" => json!({"groups":s["groups"]}),
                "nzb" => json!({"nzbs":s["nzbs"]}),
                "nzb/add" => {
                    let group = params.get("groupname").cloned().unwrap_or_default();
                    let raw = String::from_utf8_lossy(&body);
                    let name = raw
                        .split("filename=\"")
                        .nth(1)
                        .and_then(|rest| rest.split('"').next())
                        .unwrap_or("")
                        .to_owned();
                    let prio = params.get("priority").cloned().unwrap_or_default();
                    let id = s["adds"].as_array().unwrap().len() + 31;
                    let uuid = format!("vortex-add-{id}");
                    s["adds"].as_array_mut().unwrap().push(json!({
                        "group": group,
                        "name": name,
                        "priority": prio
                    }));
                    s["nzbs"].as_array_mut().unwrap().push(json!({
                        "id": id,
                        "addUUID": uuid,
                        "state": 2,
                        "uiTitle": "Release",
                        "nzbFilename": name,
                        "groupName": group,
                        "totalDownloadSize": 100,
                        "downloadedSize": 0
                    }));
                    json!({"result":"ok","add_uuid":uuid})
                }
                other => panic!("unexpected path {other}"),
            };
            Json(value).into_response()
        }
    }));
    use axum::response::IntoResponse;
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let cfg: ProviderSettings = serde_json::from_value(json!({
        "implementation": "nzbvortex",
        "endpoint": endpoint,
        "tv": {"category": "TV Shows", "recent_priority": "high", "older_priority": "low"},
        "movies": {"category": "Movies", "recent_priority": "normal", "older_priority": "low"}
    }))
    .unwrap();
    let credentials = Credentials::ApiKey {
        api_key: "PRIVATE-VORTEX-KEY".into(),
    };
    let creds = Some(&credentials);
    let client = HttpClient::new().unwrap();
    let provider = Uuid::new_v4();
    let op = client.operation(provider).unwrap();

    // Group output roots are discovered cleanly for both TV (savePath) and Movies (destinationPath).
    assert_eq!(
        vortex::client_status_snapshot_for_tests(&op, &cfg, creds, MediaDomain::Tv)
            .await
            .unwrap(),
        Some(("/downloads/vortex/tv".to_owned(), true))
    );
    assert_eq!(
        vortex::client_status_snapshot_for_tests(&op, &cfg, creds, MediaDomain::Movies)
            .await
            .unwrap(),
        Some(("/downloads/vortex/movies".to_owned(), true))
    );

    // Missing savePath/destinationPath yields OutputMissing (None), while invalid paths fail.
    data.lock().unwrap()["groups"] = json!([
        {"groupName": "TV Shows"},
        {"groupName": "Movies", "savePath": "/downloads/../escape"}
    ]);
    assert_eq!(
        vortex::client_status_snapshot_for_tests(&op, &cfg, creds, MediaDomain::Tv)
            .await
            .unwrap(),
        None
    );
    assert_eq!(
        vortex::client_status_snapshot_for_tests(&op, &cfg, creds, MediaDomain::Movies)
            .await
            .unwrap_err(),
        QbitError::InvalidResponse
    );
    data.lock().unwrap()["groups"] = json!([
        {"groupName": "TV Shows", "savePath": "/downloads/vortex/tv"},
        {"groupName": "Movies", "destinationPath": "/downloads/vortex/movies"}
    ]);

    // Both domains submit with scoped group + priority, and duplicate submission reports AlreadyPresent.
    for (tv, recent, expected_group, expected_prio) in [
        (true, true, "TV Shows", "1"),
        (false, false, "Movies", "-1"),
    ] {
        let make_target = || {
            if tv {
                MediaTarget::Episode(7)
            } else {
                MediaTarget::Movie(7)
            }
        };
        let prepared = sabnzbd::prepare(
            provider,
            &cfg,
            make_target(),
            format!("{endpoint}/release.nzb"),
            "Release",
            recent,
        )
        .unwrap();
        let outcome = sabnzbd::submit(&op, &cfg, creds, prepared).await.unwrap();
        let AddOutcome::Observed { hash } = outcome else {
            panic!("expected Observed, got {outcome:?}");
        };
        let replay = sabnzbd::prepare(
            provider,
            &cfg,
            make_target(),
            format!("{endpoint}/release.nzb"),
            "Release",
            recent,
        )
        .unwrap();
        assert_eq!(
            sabnzbd::submit(&op, &cfg, creds, replay).await.unwrap(),
            AddOutcome::AlreadyPresent { hash }
        );
        let adds = data.lock().unwrap()["adds"].as_array().unwrap().clone();
        let last = adds.last().unwrap();
        assert_eq!(last["group"], expected_group);
        assert_eq!(last["priority"], expected_prio);
    }
    server.abort();
}
