//! One remote qBittorrent with independent or shared native configurations.
//! Capture the category on the actual worker request, not just the stored setting.
mod ownership;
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
    check_transports(false).await
}

#[tokio::test]
async fn shared_transports_keep_sibling_settings_bindings_and_dispatch_after_scope_delete()
-> Result<(), Error> {
    check_transports(true).await
}

async fn seed_shared(
    db: &Database,
    http: &reqwest::Client,
    origin: &str,
    port: u16,
) -> Result<(), Error> {
    let native = format!("{origin}/api/v1/providers");
    let conn = db.connect().await?;
    conn.execute(
        "INSERT INTO tags(id,media_type,label) VALUES(11,'tv','shows'),(12,'movies','films')",
        (),
    )
    .await?;
    let client = write(http.post(&native),json!({
        "name":"Shared client","enabled":true,"priority":3,
        "settings":{"implementation":"qbittorrent","endpoint":format!("http://127.0.0.1:{port}"),
            "tv":{"category":"initial-series","imported_category":null,"recent_priority":1,"older_priority":0,"tags":[11],"add_tags":true},
            "movies":{"category":"initial-films","imported_category":"films-done","recent_priority":0,"older_priority":1,"tags":[12],"sequential_order":true}},
        "credentials":{"kind":"username_password","username":"private-user","password":"private-password"}
    }),201).await;
    let source = write(http.post(&native),json!({
        "name":"Shared source","enabled":true,"priority":7,
        "settings":{"implementation":"torznab","endpoint":format!("http://127.0.0.1:{port}/owned-indexer"),
            "tv":{"categories":[5030],"anime_categories":[],"download_client_id":client["id"]},
            "movies":{"categories":[2010],"remove_year":true,"download_client_id":client["id"]}},
        "credentials":{"kind":"api_key","api_key":"private-key"}
    }),201).await;
    let id = source["id"].as_str().unwrap();
    conn.execute("INSERT INTO provider_scope_tags(provider_id,media_type,tag_id) VALUES(?1,'tv',11),(?1,'movies',12)", [id]).await?;
    // A movie-only reference must survive a TV deletion and block a movie deletion.
    conn.execute("INSERT INTO release_profiles(id,media_type,enabled,required_json,ignored_json) VALUES(1,'movies',1,'[\"term\"]','[]')",()).await?;
    conn.execute("INSERT INTO release_profile_indexers(profile_id,media_type,reference_key,provider_id) VALUES(1,'movies','provider:'||?1,?1)", [id]).await?;
    Ok(())
}

async fn edit_shared_indexer(http: &reqwest::Client, url: &str, code: u32, tv: bool) -> Value {
    let mut row = response(http, url, 200).await[0].clone();
    let detail = format!("{url}/{}", row["id"]);
    let mut replace_secret = row.clone();
    replace_secret["fields"] = json!([{"name":"apiKey","value":"private-new"}]);
    write(http.put(&detail), replace_secret, 409).await;
    row["fields"] =
        json!([{"name":"categories","value":[code]},{"name":"apiKey","value":"********"}]);
    let edited = write(http.put(&detail), row, 202).await;
    assert_eq!(field(&edited, "categories"), &json!([code]));
    // Disabling every operation on this mount must leave its sibling enabled,
    // without leaking a test-all probe into that sibling's configuration.
    write(
        http.put(format!("{url}/bulk")),
        json!({"ids":[edited["id"]],"enableRss":false,
        "enableAutomaticSearch":false,"enableInteractiveSearch":false}),
        bulk_status(tv),
    )
    .await;
    let guard = BATCH.lock().await;
    assert_eq!(
        write(http.post(format!("{url}/testall")), json!({}), 200).await,
        json!([])
    );
    drop(guard);
    let rows = write(
        http.put(format!("{url}/bulk")),
        json!({"ids":[edited["id"]],"enableRss":true,"enableInteractiveSearch":true}),
        bulk_status(tv),
    )
    .await;
    assert_eq!(rows[0]["enableRss"], true);
    assert_eq!(rows[0]["enableAutomaticSearch"], false);
    rows[0].clone()
}

fn credential_key() -> Arc<providers::CredentialKey> {
    Arc::new(
        providers::CredentialKey::from_hex(&format!(
            "{}{}",
            uuid::Uuid::new_v4().simple(),
            uuid::Uuid::new_v4().simple()
        ))
        .unwrap(),
    )
}

async fn serve_transports(
    db: &Arc<Database>,
    key: Arc<providers::CredentialKey>,
) -> Result<(Listener, String, providers::RefreshClient), Error> {
    let (router, refresh) = providers::router_with_refresh(db.clone(), Some(key));
    let router = router
        .merge(commands::router(db.clone()))
        .nest("/sonarr", v3::router(db.clone(), MediaDomain::Tv))
        .nest("/radarr", v3::router(db.clone(), MediaDomain::Movies))
        .layer(axum::Extension(refresh.clone()));
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let origin = format!("http://{}", socket.local_addr()?);
    let server = Listener(tokio::spawn(async move {
        axum::serve(socket, router).await.unwrap()
    }));
    Ok((server, origin, refresh))
}

async fn check_transports(shared: bool) -> Result<(), Error> {
    let dir =
        Sandbox(std::env::temp_dir().join(format!("hrrdarr-transport-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir(&dir.0)?;
    let key = credential_key();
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
        let (mut server, origin, refresh) = serve_transports(&db, key.clone()).await?;
        let (sonarr, radarr) = (client()?, client()?);
        if shared && !reopened {
            seed_shared(&db, &sonarr, &origin, port).await?;
        }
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
                let mut row = if shared {
                    let row = response(http, &clients, 200).await[0].clone();
                    assert_eq!(
                        field(&row, field_name),
                        &json!(format!("initial-{category}"))
                    );
                    let mut global = row.clone();
                    global["enable"] = json!(false);
                    write(http.put(format!("{clients}/{}", row["id"])), global, 409).await;
                    row
                } else {
                    write(http.post(&clients),json!({
                    "name":format!("{mount} client"),"implementation":"QBittorrent","enable":true,
                    "fields":[{"name":"host","value":"127.0.0.1"},{"name":"port","value":port},
                        {"name":"useSsl","value":false},{"name":field_name,"value":format!("initial-{category}")},
                        {"name":"username","value":"private-user"},{"name":"password","value":"private-password"}]
                    }),201).await
                };
                let id = row["id"].clone();
                if shared {
                    row["removeCompletedDownloads"] = json!(domain != "tv");
                    row["removeFailedDownloads"] = json!(domain == "tv");
                }
                row["fields"]
                    .as_array_mut()
                    .unwrap()
                    .iter_mut()
                    .find(|f| f["name"] == field_name)
                    .unwrap()["value"] = json!(category);
                let edited = write(http.put(format!("{clients}/{id}")), row, 202).await;
                assert_eq!(field(&edited, field_name), category);
                let indexer = if shared {
                    let tv = domain == "tv";
                    assert_eq!(edited["removeCompletedDownloads"], !tv);
                    assert_eq!(edited["removeFailedDownloads"], tv);
                    categories.lock().unwrap().clear();
                    test_success(http, &clients, tv, &edited).await;
                    assert_eq!(*categories.lock().unwrap(), [category]);
                    let _guard = BATCH.lock().await;
                    let report =
                        write(http.post(format!("{clients}/testall")), json!({}), 200).await;
                    assert_eq!(report[0]["isValid"], true);
                    assert_eq!(*categories.lock().unwrap(), [category, category]);
                    drop(_guard);
                    edit_shared_indexer(http, &indexers, code, tv).await
                } else {
                    write(http.post(&indexers),json!({
                    "name":format!("{mount} source"),"implementation":"Torznab","enableRss":true,
                    "downloadClientId":id,
                    "fields":[{"name":"baseUrl","value":format!("http://127.0.0.1:{port}/owned-indexer")},
                        {"name":"categories","value":[code]},{"name":"apiKey","value":"private-key"}]
                    }),201).await
                };
                assert_eq!(indexer["downloadClientId"], id);
                saved.insert(mount, (edited, indexer));
            }
            let (client, indexer) = &saved[mount];
            for (family, row) in [("downloadclient", client), ("indexer", indexer)] {
                assert_eq!(
                    response(http, &format!("{api}/{family}"), 200).await,
                    json!([row])
                );
                // Replay the identical integer on the sibling mount. Wire IDs
                // are globally unique, including when the native UUID is shared.
                let sibling = format!("{origin}/{other}/api/v3/{family}");
                let foreign = format!("{sibling}/{}", row["id"]);
                response(http, &foreign, 404).await;
                let mut update = row.clone();
                update
                    .as_object_mut()
                    .unwrap()
                    .remove("seasonSearchMaximumSingleEpisodeAge");
                write(http.put(&foreign), update.clone(), 404).await;
                write(http.post(format!("{sibling}/test")), update, 404).await;
                write(
                    http.put(format!("{sibling}/bulk")),
                    json!({"ids":[row["id"]],"priority":8}),
                    404,
                )
                .await;
                write(
                    http.delete(format!("{sibling}/bulk")),
                    json!({"ids":[row["id"]]}),
                    404,
                )
                .await;
                assert_eq!(http.delete(foreign).send().await?.status(), 404);
                assert!(!row.to_string().contains("private-"));
                if shared {
                    assert_eq!(row["tags"], json!([if domain == "tv" { 11 } else { 12 }]));
                }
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
            if shared {
                assert_eq!(download["test_status"], "never_tested");
                assert_eq!(download["has_credentials"], true);
                assert_eq!(source["has_credentials"], true);
                assert_eq!(
                    source["settings"]["movies"]["download_client_id"],
                    download["id"]
                );
                assert_eq!(
                    download["settings"]["movies"]["imported_category"],
                    "films-done"
                );
                if !reopened && domain == "tv" {
                    assert_eq!(source["settings"]["movies"]["categories"], json!([2010]));
                    assert_eq!(
                        source["settings"]["movies"]["enable_automatic_search"],
                        true
                    );
                    assert_eq!(download["settings"]["movies"]["category"], "initial-films");
                }
            }
            if reopened && shared && domain == "tv" {
                // A movie receipt must also prevent writes issued through the TV mount.
                pinned_receipt(&db, http, &api, (source, download), (indexer, client), true)
                    .await?;
            }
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
                    if shared && url == &clients {
                        write(
                            http.delete(format!("{url}/bulk")),
                            json!({"ids":[row["id"]]}),
                            200,
                        )
                        .await;
                    } else {
                        assert_eq!(
                            http.delete(format!("{url}/{}", row["id"]))
                                .send()
                                .await?
                                .status(),
                            200
                        );
                    }
                    assert_eq!(response(http, &url, 200).await, json!([]));
                }
            }
            // Poll the shared client before reopening too. Its cached snapshot
            // must not permanently prevent a subsequent TV scope deletion.
            if domain == "movies" && (shared || reopened) {
                if shared && reopened {
                    assert!(source["settings"]["tv"].is_null());
                    assert!(download["settings"]["tv"].is_null());
                    assert_eq!(
                        http.delete(format!("{indexers}/{}", indexer["id"]))
                            .send()
                            .await?
                            .status(),
                        409
                    );
                }
                // Exclude validation probes. Only the worker may issue the following request.
                categories.lock().unwrap().clear();
                let driver = commands::start_driven(db.clone(), refresh.clone())
                    .await
                    .unwrap();
                let scopes: &[&str] = if reopened {
                    &["movies"]
                } else {
                    &["tv", "movies"]
                };
                let mut commands = Vec::new();
                for scope in scopes {
                    let command=write(http.post(format!("{origin}/api/v1/commands")),json!({
                        "name":"refresh_downloads","target":{"provider_id":download["id"],"media_type":scope},
                        "provider_revision":download["revision"],"priority":"high"
                    }),202).await;
                    commands.push(command);
                }
                for _ in scopes {
                    assert!(driver.step().await.unwrap());
                }
                for command in commands {
                    let id = command["id"].as_str().unwrap();
                    let result =
                        response(http, &format!("{origin}/api/v1/commands/{id}"), 200).await;
                    assert_eq!(result["status"], "succeeded", "{result}");
                }
                let mut observed = categories.lock().unwrap().clone();
                // Commands of equal priority can run in either order.
                observed.sort();
                // qBittorrent refresh also polls the configured imported category.
                if !shared {
                    assert_eq!(observed, ["films"]);
                } else if reopened {
                    assert_eq!(observed, ["films", "films-done"]);
                } else {
                    assert_eq!(observed, ["films", "films-done", "series"]);
                }
                if !shared {
                    pinned_receipt(
                        &db,
                        http,
                        &api,
                        (source, download),
                        (indexer, client),
                        false,
                    )
                    .await?;
                }
            }
        }
        server.0.abort();
        let _ = (&mut server.0).await;
    }
    Ok(())
}

// The command is terminal so only the pending receipt pins this pair of revisions.
async fn pinned_receipt(
    db: &Database,
    http: &reqwest::Client,
    api: &str,
    (source, download): (&Value, &Value),
    (indexer, client): (&Value, &Value),
    shared: bool,
) -> Result<(), Error> {
    let conn = db.connect().await?;
    let command = uuid::Uuid::new_v4().to_string();
    let candidate = uuid::Uuid::new_v4().to_string();
    conn.execute(
        "INSERT INTO rss_commands (id,name,media_type,indexer_id,indexer_revision,
            client_id,client_revision,next_attempt_at,created_at)
         VALUES (?,'rss_sync','movies',?,?,?,?,100000,100)",
        libsql::params![
            command.as_str(),
            source["id"].as_str().unwrap(),
            source["revision"].as_i64().unwrap(),
            download["id"].as_str().unwrap(),
            download["revision"].as_i64().unwrap()
        ],
    )
    .await?;
    conn.execute(
        "INSERT INTO rss_candidates (id,command_id,media_type,indexer_id,indexer_revision,
            client_id,client_revision,fingerprint,title,private_payload,status,
            decision_reasons_json,created_at,updated_at,not_before)
         SELECT ?,id,media_type,indexer_id,indexer_revision,client_id,client_revision,
            ?,'Movie',?,'pending','[]',100,100,100000 FROM rss_commands WHERE id=?",
        libsql::params![
            candidate.as_str(),
            "f".repeat(64),
            vec![1u8; 29],
            command.as_str()
        ],
    )
    .await?;
    conn.execute(
        "UPDATE rss_commands SET status='cancelled',completed_at=101 WHERE id=?",
        [command],
    )
    .await?;
    for (family, row) in [("indexer", indexer), ("downloadclient", client)] {
        let detail = format!("{api}/{family}/{}", row["id"]);
        let mut edit = row.clone();
        // Each edit is otherwise valid for the mounted scope, even with a sibling.
        let bulk = if shared && family == "indexer" {
            edit["enableAutomaticSearch"] = json!(true);
            json!({"ids":[row["id"]],"enableAutomaticSearch":true})
        } else if shared {
            edit["tags"] = json!([]);
            json!({"ids":[row["id"]],"tags":[],"applyTags":"replace"})
        } else {
            edit["priority"] = json!(9);
            json!({"ids":[row["id"]],"priority":9})
        };
        write(http.put(&detail), edit, 409).await;
        write(http.put(format!("{api}/{family}/bulk")), bulk, 409).await;
        assert_eq!(http.delete(&detail).send().await?.status(), 409);
        assert_eq!(response(http, &detail, 200).await, *row);
    }
    assert_eq!(conn.execute(
        "UPDATE rss_candidates SET status='cancelled',private_payload=NULL WHERE id=? AND status='pending'",
        [candidate],
    ).await?,1);
    Ok(())
}
