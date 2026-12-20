//! Task ownership is established by the submitted NZB name and destination.
//! A torrent with the same title, or an NZB moved to another scope, cannot own it.
use axum::{Json, Router, body::Bytes, routing::post};
use hrrdarr::{
    api::MediaDomain,
    db::MediaTarget,
    providers::{
        Credentials, ProviderSettings,
        http::HttpClient,
        label_client,
        qbittorrent::{QbitError, Reconciliation},
        sabnzbd, usenet_downloadstation as dsm,
    },
};
use serde_json::json;
use std::sync::{Arc, Mutex};
use uuid::Uuid;

fn config(endpoint: &str, movies: &str) -> ProviderSettings {
    serde_json::from_value(json!({"implementation":"usenetdownloadstation","endpoint":endpoint,"tv":{"category":"tv"},"movies":{"category":movies}})).unwrap()
}

#[tokio::test]
async fn scoped_nzb_identity_never_adopts_moved_or_duplicate_tasks() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let provider = Uuid::new_v4();
    let target = MediaTarget::Episode(1);
    let prepare = |cfg: &ProviderSettings| {
        sabnzbd::prepare(
            provider,
            cfg,
            MediaTarget::Episode(1),
            format!("{endpoint}/item.nzb"),
            "Show",
            false,
        )
    };
    for bad in ["tv", "TV", "..", "bad/name"] {
        assert!(prepare(&config(&endpoint, bad)).is_err())
    }
    let settings = config(&endpoint, "movies");
    let prepared = prepare(&settings).unwrap();
    let identity = prepared.identity();
    let token = &identity.hashes()[0];
    let uri = format!("Show.hrrdarr-{token}.nzb");
    let destination = format!("remote/tv/{token}");
    let task = json!({"id":"n-1","type":"NZB","title":"Show","size":"8","status":"finished","additional":{"detail":{"destination":destination,"uri":uri},"transfer":{"size_downloaded":"8"}}});
    let torrent_hash = "1".repeat(40);
    let torrent = json!({"id":"t-1","type":"bt","title":"Show","status":"downloading","additional":{"detail":{"destination":format!("remote/tv/{torrent_hash}"),"uri":format!("magnet:?xt=urn:btih:{torrent_hash}")}}});
    let state = Arc::new(Mutex::new(json!({"total":2,"tasks":[task,torrent]})));
    let shared = state.clone();
    let router = Router::new().fallback(post(move |body: Bytes| {
        let shared = shared.clone();
        async move {
            let form: std::collections::HashMap<_, _> =
                url::form_urlencoded::parse(&body).into_owned().collect();
            if form["method"] != "login" {
                assert_eq!(form["_sid"], "test_sid")
            }
            let data = match form["method"].as_str() {
                "login" => json!({"sid":"test_sid"}),
                "query" => json!({"SYNO.DownloadStation.Task":{"minVersion":1,"maxVersion":2,"path":"DownloadStation/task.cgi"}}),
                "getinfo" => json!({"version_string":"DSM mock"}),
                "getconfig" => json!({"default_destination":"remote"}),
                "list" => shared.lock().unwrap().clone(),
                "logout" => json!({}),
                _ => panic!("read operations must not issue mutations"),
            };
            Json(json!({"success":true,"data":data}))
        }
    }));
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let credentials = Credentials::UsernamePassword {
        username: "fixture".into(),
        password: "owned-secret".into(),
    };
    let creds = Some(&credentials);
    let client = HttpClient::new().unwrap();
    let op = client.operation(provider).unwrap();
    let Reconciliation::Observed { hash } = dsm::reconcile(&op, &settings, creds, identity)
        .await
        .unwrap()
    else {
        panic!("expected matching NZB")
    };
    // The torrent client maps this same category to movies. A hex NZB marker is not a torrent.
    let torrents: ProviderSettings = serde_json::from_value(
        json!({"implementation":"downloadstation","endpoint":endpoint,"tv":null,
        "movies":{"category":"tv","recent_priority":"last","older_priority":"last"}}),
    )
    .unwrap();
    let rows = label_client::refresh_pages(&op, &torrents, creds, MediaDomain::Movies)
        .await
        .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].hash, torrent_hash);
    let job = dsm::job(&op, &settings, creds, &target, &hash)
        .await
        .unwrap();
    assert_eq!(job.storage, Some(format!("/{destination}/Show")));
    assert!(
        dsm::refresh_pages(&op, &settings, creds, MediaDomain::Movies)
            .await
            .unwrap()
            .is_empty()
    );
    state.lock().unwrap()["tasks"][0]["additional"]["detail"]["destination"] =
        json!(format!("remote/movies/{token}"));
    assert!(matches!(
        sabnzbd::submit(&op, &settings, creds, prepare(&settings).unwrap()).await,
        Err(QbitError::ScopeConflict)
    ));
    *state.lock().unwrap() = json!({"total":2,"tasks":[task,task]});
    assert!(matches!(
        dsm::reconcile(&op, &settings, creds, identity).await,
        Err(QbitError::ScopeConflict)
    ));
    *state.lock().unwrap() = json!({"total":1,"tasks":[]});
    assert!(matches!(
        dsm::reconcile(&op, &settings, creds, identity).await,
        Err(QbitError::Unstable)
    ));
    server.abort();
}

#[tokio::test]
async fn scoped_nzb_removal_deletes_only_the_owned_task() {
    use hrrdarr::providers::qbittorrent::Control;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let provider = Uuid::new_v4();
    let settings = config(&endpoint, "movies");
    let prepared = sabnzbd::prepare(
        provider,
        &settings,
        MediaTarget::Episode(1),
        format!("{endpoint}/item.nzb"),
        "Show",
        false,
    )
    .unwrap();
    let identity = prepared.identity();
    let token = &identity.hashes()[0];
    let uri = format!("Show.hrrdarr-{token}.nzb");
    let destination = format!("remote/tv/{token}");
    let nzb = json!({"id":"n-1","type":"NZB","title":"Show","size":"8","status":"downloading","additional":{"detail":{"destination":destination,"uri":uri},"transfer":{"size_downloaded":"4"}}});
    let torrent_hash = "1".repeat(40);
    let torrent = json!({"id":"t-1","type":"bt","title":"Show","status":"downloading","additional":{"detail":{"destination":format!("remote/tv/{torrent_hash}"),"uri":format!("magnet:?xt=urn:btih:{torrent_hash}")}}});
    let state = Arc::new(Mutex::new(json!({"total":2,"tasks":[nzb,torrent]})));
    let shared = state.clone();
    let router = Router::new().fallback(post(move |body: Bytes| {
        let shared = shared.clone();
        async move {
            let form: std::collections::HashMap<_, _> =
                url::form_urlencoded::parse(&body).into_owned().collect();
            if form["method"] != "login" {
                assert_eq!(form["_sid"], "test_sid")
            }
            let data = match form["method"].as_str() {
                "login" => json!({"sid":"test_sid"}),
                "query" => json!({"SYNO.DownloadStation.Task":{"minVersion":1,"maxVersion":2,"path":"DownloadStation/task.cgi"}}),
                "getinfo" => json!({"version_string":"DSM mock"}),
                "getconfig" => json!({"default_destination":"remote"}),
                "list" => shared.lock().unwrap().clone(),
                "delete" => {
                    let id = form["id"].clone();
                    let mut s = shared.lock().unwrap();
                    let before = s["tasks"].as_array().unwrap().len();
                    s["tasks"]
                        .as_array_mut()
                        .unwrap()
                        .retain(|t| t["id"].as_str() != Some(id.as_str()));
                    let after = s["tasks"].as_array().unwrap().len();
                    assert_eq!(before - after, 1, "delete must remove exactly the addressed task");
                    s["total"] = json!(after);
                    json!([{"id":id,"error":0}])
                }
                "logout" => json!({}),
                _ => panic!("unexpected method {}", form["method"]),
            };
            Json(json!({"success":true,"data":data}))
        }
    }));
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let credentials = Credentials::UsernamePassword {
        username: "fixture".into(),
        password: "owned-secret".into(),
    };
    let creds = Some(&credentials);
    let client = HttpClient::new().unwrap();
    let op = client.operation(provider).unwrap();
    let target = MediaTarget::Episode(1);
    // The receipt hash is the one the adapter derives for the owned NZB task.
    let items = dsm::refresh_pages(&op, &settings, creds, MediaDomain::Tv)
        .await
        .unwrap();
    assert_eq!(items.len(), 1);
    let hash = items[0].hash.clone();
    // Data deletion and pause/resume are refused, never silently downgraded.
    assert!(matches!(
        dsm::control(
            &op,
            &settings,
            creds,
            &target,
            &hash,
            Control::Remove { delete_files: true }
        )
        .await,
        Err(QbitError::UnsupportedFeature)
    ));
    assert!(matches!(
        dsm::control(&op, &settings, creds, &target, &hash, Control::Pause).await,
        Err(QbitError::UnsupportedFeature)
    ));
    // The owned NZB task is removed; the torrent on the same host survives.
    dsm::control(
        &op,
        &settings,
        creds,
        &target,
        &hash,
        Control::Remove {
            delete_files: false,
        },
    )
    .await
    .unwrap();
    let remaining = state.lock().unwrap()["tasks"].as_array().unwrap().clone();
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0]["id"], "t-1");
    // A second removal of the same receipt finds nothing.
    assert!(matches!(
        dsm::control(
            &op,
            &settings,
            creds,
            &target,
            &hash,
            Control::Remove {
                delete_files: false
            }
        )
        .await,
        Err(QbitError::NotFound)
    ));
    server.abort();
}
