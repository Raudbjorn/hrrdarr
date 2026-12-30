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
        qbittorrent::{Control, DownloadStatus, QbitError},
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
        data.lock().unwrap()["nzbs"] = json!([task]);
        let jobs = vortex::refresh_pages(&op, &cfg, creds, domain)
            .await
            .unwrap();
        assert_eq!(jobs[0].status, DownloadStatus::Failed);
        // #749: a job waiting for a password is encrypted and fails, as in the reference,
        // so failed-download handling can blocklist it and search again.
        data.lock().unwrap()["nzbs"][0]["state"] = json!(5);
        let jobs = vortex::refresh_pages(&op, &cfg, creds, domain)
            .await
            .unwrap();
        assert_eq!(jobs[0].status, DownloadStatus::Failed);
        assert_eq!(
            jobs[0].message.as_deref(),
            Some("Encrypted download detected")
        );
        data.lock().unwrap()["nzbs"][0]["state"] = json!(22);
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
