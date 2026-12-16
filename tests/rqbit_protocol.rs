//! Owned v8 loopback fixture. Each domain must reject its sibling's hash, a
//! foreign folder with the same suffix, and a path change between reads.
use axum::{
    Json, Router,
    http::{Method, Uri},
};
use hrrdarr::{
    api::MediaDomain,
    db::MediaTarget,
    providers::{
        ProviderSettings,
        http::HttpClient,
        label_client::{control, details, refresh_pages, test_connection},
        qbittorrent::{Control, QbitError},
    },
};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use uuid::Uuid;

#[derive(Default)]
struct Fixture {
    torrents: Vec<Value>,
    changed_detail: bool,
    ignore_start: bool,
    removals: Vec<String>,
    version: String,
}

#[tokio::test]
async fn version_paths_and_removal_are_checked_for_both_domains() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}/rq", listener.local_addr().unwrap());
    let settings = json!({"implementation":"rqbit","endpoint":origin,"download_root":"/remote","tv":{"category":"series"},"movies":{"category":"films"}});
    let config: ProviderSettings = serde_json::from_value(settings.clone()).unwrap();
    let state = Arc::new(Mutex::new(Fixture {
        version: "7.9.9".into(),
        ..Default::default()
    }));
    let shared = state.clone();
    let router = Router::new().fallback(move |method: Method, uri: Uri| {
        let state = shared.clone();
        async move {
            let mut state = state.lock().unwrap();
            let path = uri.path().strip_prefix("/rq/").unwrap();
            match path {
                "" => Json(json!({"version":state.version})),
                "torrents" => {
                    assert_eq!(uri.query(), Some("with_stats=true"));
                    Json(json!({"torrents":state.torrents}))
                }
                path => {
                    let action = path.strip_prefix("torrents/").unwrap();
                    if method == Method::GET {
                        let mut item = state
                            .torrents
                            .iter()
                            .find(|v| v["info_hash"] == action)
                            .unwrap()
                            .clone();
                        if state.changed_detail {
                            item["output_folder"] = json!("/foreign")
                        }
                        Json(item)
                    } else {
                        assert_eq!(method, Method::POST);
                        let (hash, verb) = action.split_once('/').unwrap();
                        match verb {
                            "pause" => state.torrents[0]["stats"]["state"] = json!("paused"),
                            "start" if state.ignore_start => {}
                            "start" => state.torrents[0]["stats"]["state"] = json!("live"),
                            "forget" | "delete" => {
                                state.removals.push(verb.to_owned());
                                state.torrents.retain(|t| t["info_hash"] != hash);
                            }
                            _ => panic!("unexpected RQBit action"),
                        }
                        Json(json!({}))
                    }
                }
            }
        }
    });
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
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
        for (field, value) in [
            ("category", json!("..")),
            ("add_paused", json!(true)),
            ("recent_priority", json!("first")),
        ] {
            let mut bad = settings.clone();
            bad[key][field] = value;
            let bad: ProviderSettings = serde_json::from_value(bad).unwrap();
            assert!(test_connection(&op, &bad, None).await.is_err());
        }
        let item = json!({"info_hash":hash,"output_folder":format!("/other/{folder}/{hash}"),"name":"Harbor","stats":{"state":"live","finished":true,"total_bytes":8,"progress_bytes":8,"file_progress":[8]},"files":[{"name":"Harbor.mkv","length":8,"included":true}]});
        state.lock().unwrap().torrents = vec![item];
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
        state.lock().unwrap().torrents[0]["output_folder"] =
            json!(format!("/remote/{folder}/{hash}"));
        let page = refresh_pages(&op, &config, None, domain).await.unwrap();
        assert_eq!(page.len(), 1);
        assert!(page[0].completed);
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
    }
    assert_eq!(state.lock().unwrap().removals, ["forget", "delete"]);
    server.abort();
}
