//! One remote qBittorrent, independent native configurations for the two V3 mounts.
//! Capture the category on the actual worker request, not just the stored setting.
use super::*;
use hrrdarr::{commands, providers};
use std::collections::BTreeMap;
use std::sync::Mutex;

fn client() -> reqwest::Result<reqwest::Client> {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(12))
        .no_proxy()
        .pool_max_idle_per_host(0)
        .build()
}

#[tokio::test]
async fn edited_transport_scopes_survive_reopen_and_dispatch_only_the_retained_category()
-> Result<(), Error> {
    let dir =
        Sandbox(std::env::temp_dir().join(format!("hrrdarr-transport-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir(&dir.0)?;
    let key = Arc::new(
        providers::CredentialKey::from_hex(&format!(
            "{}{}",
            uuid::Uuid::new_v4().simple(),
            uuid::Uuid::new_v4().simple()
        ))
        .unwrap(),
    );
    let categories = Arc::new(Mutex::new(Vec::<String>::new()));
    let observed = categories.clone();
    let peer = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let port = peer.local_addr()?.port();
    let fixture = fixture_routes().layer(axum::middleware::from_fn(
        move |request: axum::extract::Request, next: axum::middleware::Next| {
            let observed = observed.clone();
            async move {
                if request.uri().path() == "/api/v2/torrents/info" {
                    let category = url::form_urlencoded::parse(
                        request.uri().query().unwrap_or_default().as_bytes(),
                    )
                    .find(|(name, _)| name == "category")
                    .map(|(_, v)| v.into_owned())
                    .unwrap_or_default();
                    observed.lock().unwrap().push(category);
                }
                next.run(request).await
            }
        },
    ));
    let _fixture = Listener(tokio::spawn(async move {
        axum::serve(peer, fixture).await.unwrap()
    }));
    let mut saved = BTreeMap::new();
    for reopened in [false, true] {
        let db = Arc::new(Database::open_local(dir.0.join("db")).await?);
        let (router, refresh) = providers::router_with_refresh(db.clone(), Some(key.clone()));
        let router = router
            .merge(commands::router(db.clone()))
            .nest("/sonarr", v3::router(db.clone(), MediaDomain::Tv))
            .nest("/radarr", v3::router(db.clone(), MediaDomain::Movies))
            .layer(axum::Extension(refresh.clone()));
        let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let origin = format!("http://{}", socket.local_addr()?);
        let mut server = Listener(tokio::spawn(async move {
            axum::serve(socket, router).await.unwrap()
        }));
        let (sonarr, radarr) = (client()?, client()?);
        for (http, mount, other, domain, field_name, category, code) in [
            (
                &sonarr,
                "sonarr",
                "radarr",
                "tv",
                "tvCategory",
                "series",
                5000,
            ),
            (
                &radarr,
                "radarr",
                "sonarr",
                "movies",
                "movieCategory",
                "films",
                2000,
            ),
        ] {
            let api = format!("{origin}/{mount}/api/v3");
            let clients = format!("{api}/downloadclient");
            let indexers = format!("{api}/indexer");
            if !reopened {
                let mut row=write(http.post(&clients),json!({
                    "name":format!("{mount} client"),"implementation":"QBittorrent","enable":true,
                    "fields":[{"name":"host","value":"127.0.0.1"},{"name":"port","value":port},
                        {"name":"useSsl","value":false},{"name":field_name,"value":format!("initial-{category}")},
                        {"name":"username","value":"private-user"},{"name":"password","value":"private-password"}]
                }),201).await;
                let id = row["id"].clone();
                row["fields"]
                    .as_array_mut()
                    .unwrap()
                    .iter_mut()
                    .find(|f| f["name"] == field_name)
                    .unwrap()["value"] = json!(category);
                let edited = write(http.put(format!("{clients}/{id}")), row, 202).await;
                assert_eq!(field(&edited, field_name), category);
                let indexer=write(http.post(&indexers),json!({
                    "name":format!("{mount} source"),"implementation":"Torznab","enableRss":true,
                    "downloadClientId":id,
                    "fields":[{"name":"baseUrl","value":format!("http://127.0.0.1:{port}/owned-indexer")},
                        {"name":"categories","value":[code]},{"name":"apiKey","value":"private-key"}]
                }),201).await;
                assert_eq!(indexer["downloadClientId"], id);
                saved.insert(mount, (edited, indexer));
            }
            let (client, indexer) = &saved[mount];
            for (family, row) in [("downloadclient", client), ("indexer", indexer)] {
                assert_eq!(
                    response(http, &format!("{api}/{family}"), 200).await,
                    json!([row])
                );
                let foreign = format!("{origin}/{other}/api/v3/{family}/{}", row["id"]);
                assert_eq!(http.delete(foreign).send().await?.status(), 404);
                assert!(!row.to_string().contains("private-"));
            }
            let native = response(
                http,
                &format!("{origin}/api/v1/providers?media_type={domain}"),
                200,
            )
            .await;
            let records = native["items"].as_array().unwrap();
            assert_eq!(records.len(), 2);
            let download = records
                .iter()
                .find(|r| r["settings"]["implementation"] == "qbittorrent")
                .unwrap();
            let source = records
                .iter()
                .find(|r| r["settings"]["implementation"] == "torznab")
                .unwrap();
            assert_eq!(download["settings"][domain]["category"], category);
            assert_eq!(source["settings"][domain]["categories"], json!([code]));
            assert_eq!(
                source["settings"][domain]["download_client_id"],
                download["id"]
            );
            if reopened && domain == "tv" {
                // V3 cannot expose a dangling binding. Native settings can explicitly repair one.
                assert_eq!(
                    http.delete(format!("{clients}/{}", client["id"]))
                        .send()
                        .await?
                        .status(),
                    409
                );
                // Remove in dependency order and leave the other application untouched.
                for (url, row) in [(&indexers, indexer), (&clients, client)] {
                    assert_eq!(
                        http.delete(format!("{url}/{}", row["id"]))
                            .send()
                            .await?
                            .status(),
                        200
                    );
                    assert_eq!(response(http, &url, 200).await, json!([]));
                }
            }
            if reopened && domain == "movies" {
                let driver = commands::start_driven(db.clone(), refresh.clone())
                    .await
                    .unwrap();
                let command=write(http.post(format!("{origin}/api/v1/commands")),json!({
                    "name":"refresh_downloads","target":{"provider_id":download["id"],"media_type":domain},
                    "provider_revision":download["revision"],"priority":"high"
                }),202).await;
                assert!(driver.step().await.unwrap());
                let result = response(
                    http,
                    &format!(
                        "{origin}/api/v1/commands/{}",
                        command["id"].as_str().unwrap()
                    ),
                    200,
                )
                .await;
                assert_eq!(result["status"], "succeeded", "{result}");
                assert_eq!(*categories.lock().unwrap(), ["films"]);
                // An in-flight candidate pins both provider revisions. A single-application
                // write cannot invalidate the worker's previous selection.
                let db_conn = db.connect().await?;
                let command_id = uuid::Uuid::new_v4().to_string();
                let candidate_id = uuid::Uuid::new_v4().to_string();
                let source_id = source["id"].as_str().unwrap().to_owned();
                let client_id = download["id"].as_str().unwrap().to_owned();
                let revision = download["revision"].as_i64().unwrap();
                db_conn
                    .execute(
                        "INSERT INTO rss_commands (id,name,media_type,indexer_id,indexer_revision,
                        client_id,client_revision,next_attempt_at,created_at)
                     VALUES (?1,'rss_sync','movies',?2,1,?3,?4,100000,100)",
                        libsql::params![
                            command_id.clone(),
                            source_id.clone(),
                            client_id.clone(),
                            revision
                        ],
                    )
                    .await?;
                db_conn.execute(
                    "INSERT INTO rss_candidates (id,command_id,media_type,indexer_id,indexer_revision,
                        client_id,client_revision,fingerprint,title,private_payload,status,
                        decision_reasons_json,created_at,updated_at,not_before)
                     VALUES (?1,?2,'movies',?3,1,?4,?5,?6,'Movie',?7,'pending','[]',100,100,100000)",
                    libsql::params![candidate_id,command_id,source_id,client_id,revision,"f".repeat(64),vec![1u8;29]],
                ).await?;
                for (url, row) in [(indexers, indexer), (clients, client)] {
                    let detail = format!("{url}/{}", row["id"]);
                    let mut edit = row.clone();
                    edit["priority"] = json!(9);
                    write(http.put(&detail), edit, 409).await;
                    write(
                        http.put(format!("{url}/bulk")),
                        json!({"ids":[row["id"]],"priority":9}),
                        409,
                    )
                    .await;
                    assert_eq!(http.delete(&detail).send().await?.status(), 409);
                    assert_eq!(response(http, &detail, 200).await, *row);
                }
            }
        }
        server.0.abort();
        let _ = (&mut server.0).await;
    }
    Ok(())
}
