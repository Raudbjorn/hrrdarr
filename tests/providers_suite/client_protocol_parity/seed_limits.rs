use super::sample_torrent;
use axum::{Json, Router, http::Uri, response::IntoResponse};
use hrrdarr::{
    db::MediaTarget,
    providers::{
        Credentials, ProviderSettings,
        http::HttpClient,
        label_client::{prepare, reconcile, submit},
        qbittorrent::{AddSource, QbitError, QbitOptions, Reconciliation},
    },
};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use uuid::Uuid;

#[tokio::test]
async fn hadouken_propagates_seed_limits_both_domains() {
    #[derive(Default)]
    struct HState {
        adds: Vec<Value>,
        rows: Vec<Value>,
    }
    let hstate = Arc::new(Mutex::new(HState::default()));
    let hs = hstate.clone();
    let happ = Router::new().route(
        "/api",
        axum::routing::post(move |Json(req): Json<Value>| {
            let hs = hs.clone();
            async move {
                let mut s = hs.lock().unwrap();
                let res = match req["method"].as_str().unwrap() {
                    "core.getSystemInfo" => json!({"versions": {"hadouken": "5.1.0"}}),
                    "webui.getSettings" => json!({"bittorrent.defaultSavePath": "/data"}),
                    "webui.list" => json!({"torrents": s.rows}),
                    "webui.addTorrent" => {
                        let params = req["params"].as_array().unwrap();
                        let opts = params[2].as_object().expect("options object");
                        let allowed = ["label", "paused", "savePath", "name"];
                        assert!(
                            opts.keys().all(|k| allowed.contains(&k.as_str())),
                            "unexpected Hadouken webui.addTorrent option(s): {opts:?}"
                        );
                        let hash = if params[0] == "url" {
                            params[1]
                                .as_str()
                                .unwrap()
                                .rsplit(':')
                                .next()
                                .unwrap()
                                .to_owned()
                        } else {
                            sample_torrent().0
                        };
                        let label = params[2]["label"].as_str().unwrap().to_owned();
                        let mut row = vec![json!(0); 27];
                        row[0] = json!(hash.to_ascii_uppercase());
                        row[1] = json!(1);
                        row[2] = json!("Item");
                        row[3] = json!(8);
                        row[4] = json!(1000);
                        row[5] = json!(8);
                        row[6] = json!(12);
                        row[11] = json!(label);
                        row[21] = json!("");
                        row[26] = json!("/data");
                        s.rows.push(Value::Array(row));
                        s.adds.push(params[2].clone());
                        json!(hash)
                    }
                    other => panic!("unexpected hadouken method {other}"),
                };
                Json(json!({"jsonrpc": "2.0", "id": req["id"], "result": res}))
            }
        }),
    );
    let hl = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let hep = format!("http://{}", hl.local_addr().unwrap());
    let hserver = tokio::spawn(async move { axum::serve(hl, happ).await.unwrap() });
    let hcfg: ProviderSettings = serde_json::from_value(json!({
        "implementation": "hadouken", "endpoint": hep,
        "tv": {"category": "tv"}, "movies": {"category": "films"}
    }))
    .unwrap();
    let auth = Credentials::UsernamePassword {
        username: "u".into(),
        password: "p".into(),
    };
    let client = HttpClient::new().unwrap();
    let op = || client.operation(Uuid::new_v4()).unwrap();
    let (_, mv_bytes) = sample_torrent();
    // Hadouken webui.addTorrent exposes no per-torrent seed-limit fields; release-mandated
    // limits must be refused before any RPC dispatch.
    for unsupported in [
        QbitOptions {
            ratio_limit: Some(1.5),
            ..Default::default()
        },
        QbitOptions {
            seeding_minutes: Some(60),
            ..Default::default()
        },
        QbitOptions {
            inactive_seeding_minutes: Some(30),
            ..Default::default()
        },
    ] {
        let err = prepare(
            &op(),
            &hcfg,
            MediaTarget::Episode(1),
            AddSource::Magnet(format!("magnet:?xt=urn:btih:{}", "a".repeat(40))),
            false,
            unsupported,
        )
        .await
        .err()
        .unwrap();
        assert_eq!(err, QbitError::UnsupportedFeature);
    }
    assert!(hstate.lock().unwrap().adds.is_empty());

    for (target, source) in [
        (
            MediaTarget::Episode(1),
            AddSource::Magnet(format!("magnet:?xt=urn:btih:{}", "a".repeat(40))),
        ),
        (
            MediaTarget::Movie(1),
            AddSource::Torrent {
                filename: "Harbor.torrent".into(),
                bytes: mv_bytes,
            },
        ),
    ] {
        let prepared = prepare(&op(), &hcfg, target, source, false, QbitOptions::default())
            .await
            .unwrap();
        submit(&op(), &hcfg, Some(&auth), prepared).await.unwrap();
    }
    let h_adds = hstate.lock().unwrap().adds.clone();
    assert_eq!(h_adds.len(), 2);
    for added in &h_adds {
        assert!(added.get("seed_override").is_none());
        assert!(added.get("seed_ratio").is_none());
        assert!(added.get("seed_time").is_none());
    }
    hserver.abort();
}

#[tokio::test]
async fn utorrent_propagates_seed_limits_both_domains() {
    #[derive(Default)]
    struct UState {
        setprops: Vec<String>,
        rows: Vec<(String, String, i64)>,
        fail_seed_setprops: bool,
    }
    let ustate = Arc::new(Mutex::new(UState::default()));
    let us = ustate.clone();
    let uapp = Router::new().fallback(move |uri: Uri| {
        let us = us.clone();
        async move {
            let mut s = us.lock().unwrap();
            if uri.path().ends_with("/token.html") {
                return (
                    [("set-cookie", "GUID=TESTGUID; path=/")],
                    "<html><div id='token'>TOK123</div></html>",
                )
                    .into_response();
            }
            let q = uri.query().unwrap_or("");
            let pairs: Vec<(String, String)> = url::form_urlencoded::parse(q.as_bytes())
                .into_owned()
                .collect();
            let action = pairs
                .iter()
                .find(|(k, _)| k == "action")
                .map(|(_, v)| v.as_str())
                .unwrap_or("");
            let body = match action {
                "getsettings" => json!({"build": 30000, "settings": [
                    ["dir_completed_download_flag", 1, "false"],
                    ["dir_active_download_flag", 1, "true"],
                    ["dir_active_download", 2, "/data"]
                ]}),
                "add-url" => {
                    let uri_val = pairs.iter().find(|(k, _)| k == "s").unwrap().1.clone();
                    let hash = uri_val.rsplit(':').next().unwrap().to_ascii_uppercase();
                    s.rows.push((hash, String::new(), 1 | 8 | 128));
                    json!({"build": 30000})
                }
                "add-file" => {
                    s.rows.push((
                        sample_torrent().0.to_ascii_uppercase(),
                        String::new(),
                        1 | 8 | 128,
                    ));
                    json!({"build": 30000})
                }
                "setprops" => {
                    if s.fail_seed_setprops && q.contains("seed_override") {
                        s.fail_seed_setprops = false;
                        return axum::http::StatusCode::INTERNAL_SERVER_ERROR.into_response();
                    }
                    s.setprops.push(q.to_owned());
                    let hash = pairs.iter().find(|(k, _)| k == "hash").unwrap().1.clone();
                    let mut iter = pairs.iter().filter(|(k, _)| k == "s" || k == "v");
                    while let (Some((ks, s_val)), Some((kv, v_val))) = (iter.next(), iter.next()) {
                        if ks == "s"
                            && kv == "v"
                            && s_val == "label"
                            && let Some(row) =
                                s.rows.iter_mut().find(|r| r.0.eq_ignore_ascii_case(&hash))
                        {
                            row.1 = v_val.clone();
                        }
                    }
                    json!({"build": 30000})
                }
                "start" => json!({"build": 30000}),
                "" => {
                    let torrents: Vec<Value> = s
                        .rows
                        .iter()
                        .map(|(h, label, status)| {
                            let mut row = vec![json!(0); 27];
                            row[0] = json!(h);
                            row[1] = json!(*status);
                            row[2] = json!("Item");
                            row[3] = json!(8);
                            row[4] = json!(1000);
                            row[5] = json!(8);
                            row[11] = json!(label);
                            row[18] = json!(0);
                            row[26] = json!("/data");
                            Value::Array(row)
                        })
                        .collect();
                    json!({"build": 30000, "torrents": torrents})
                }
                other => panic!("unexpected utorrent action {other}"),
            };
            Json(body).into_response()
        }
    });
    let ul = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let uep = format!("http://{}/gui", ul.local_addr().unwrap());
    let userver = tokio::spawn(async move { axum::serve(ul, uapp).await.unwrap() });
    let ucfg: ProviderSettings = serde_json::from_value(json!({
        "implementation": "utorrent", "endpoint": uep,
        "tv": {"category": "tv"}, "movies": {"category": "films"}
    }))
    .unwrap();
    let auth = Credentials::UsernamePassword {
        username: "u".into(),
        password: "p".into(),
    };
    let client = HttpClient::new().unwrap();
    let op = || client.operation(Uuid::new_v4()).unwrap();
    let (_, mv_bytes) = sample_torrent();
    for (target, source) in [
        (
            MediaTarget::Episode(1),
            AddSource::Magnet(format!("magnet:?xt=urn:btih:{}", "c".repeat(40))),
        ),
        (
            MediaTarget::Movie(1),
            AddSource::Torrent {
                filename: "Harbor.torrent".into(),
                bytes: mv_bytes,
            },
        ),
    ] {
        let prepared = prepare(
            &op(),
            &ucfg,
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
        submit(&op(), &ucfg, Some(&auth), prepared).await.unwrap();
    }
    let all_setprops = ustate.lock().unwrap().setprops.clone();
    let seed_calls: Vec<String> = all_setprops
        .iter()
        .filter(|q| q.contains("seed_override"))
        .cloned()
        .collect();
    assert_eq!(seed_calls.len(), 2);
    // Seed-limit setprops must precede the scope label write for each submission.
    assert_eq!(all_setprops.len(), 4);
    assert!(all_setprops[0].contains("seed_override"));
    assert!(all_setprops[1].contains("s=label"));
    assert!(all_setprops[2].contains("seed_override"));
    assert!(all_setprops[3].contains("s=label"));
    for q in &seed_calls {
        assert!(q.contains("s=seed_override&v=1"), "{q}");
        assert!(q.contains("s=seed_ratio&v=1500"), "{q}");
        assert!(q.contains("s=seed_time&v=3600"), "{q}");
    }

    // If seed-limit setprops fails, the torrent must remain unlabelled so reconciliation
    // refuses to confirm it as Observed with default daemon seed limits.
    ustate.lock().unwrap().fail_seed_setprops = true;
    let fail_hash = "d".repeat(40);
    let prepared = prepare(
        &op(),
        &ucfg,
        MediaTarget::Episode(2),
        AddSource::Magnet(format!("magnet:?xt=urn:btih:{fail_hash}")),
        false,
        QbitOptions {
            ratio_limit: Some(2.0),
            seeding_minutes: Some(90),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let identity = prepared.identity().clone();
    assert!(submit(&op(), &ucfg, Some(&auth), prepared).await.is_err());
    assert_eq!(
        reconcile(&op(), &ucfg, Some(&auth), &identity)
            .await
            .unwrap_err(),
        QbitError::ScopeConflict
    );
    userver.abort();
}

#[tokio::test]
async fn tribler_reconcile_completes_interrupted_pause_and_priority_without_readding() {
    let (hash, bytes) = sample_torrent();
    let daemon = crate::tribler_protocol::Daemon::start().await;
    {
        let mut s = daemon.state.lock().unwrap();
        s.next_add_hash = Some(hash.clone());
        s.fail_next_patch = true;
    }
    let mut cfg = daemon.settings();
    cfg["tv"]["add_paused"] = json!(true);
    cfg["tv"]["recent_priority"] = json!("first");
    let config: ProviderSettings = serde_json::from_value(cfg).unwrap();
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
        QbitOptions::default(),
    )
    .await
    .unwrap();
    let identity = prepared.identity().clone();
    // Initial add commits PUT then fails the stop PATCH -> MutationUnknown.
    assert_eq!(
        submit(&op(), &config, Some(&auth), prepared)
            .await
            .unwrap_err(),
        QbitError::MutationUnknown
    );
    assert_eq!(daemon.state.lock().unwrap().adds.len(), 1);
    assert!(daemon.state.lock().unwrap().patches.is_empty());

    // Recovery finishes both stop + first-priority PATCHes without a second PUT.
    assert_eq!(
        reconcile(&op(), &config, Some(&auth), &identity)
            .await
            .unwrap(),
        Reconciliation::Observed { hash: hash.clone() }
    );
    let f = daemon.state.lock().unwrap();
    assert_eq!(f.adds.len(), 1);
    assert_eq!(
        f.patches,
        [
            (hash.clone(), json!({"state": "stop"})),
            (hash.clone(), json!({"queue_position": "queue_top"})),
        ]
    );
    let row = f
        .rows
        .iter()
        .find(|r| r["infohash"].as_str().unwrap().eq_ignore_ascii_case(&hash))
        .unwrap();
    assert_eq!(row["status"], "STOPPED");
}
