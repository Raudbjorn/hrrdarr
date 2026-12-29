//! B2 V3 contract tests for:
//! - api.093/098: ImportList actions (getProfiles/getTags/getRootFolders) & OAuth/hosted schemas
//! - api.096/101: All-provider Notifications schemas, CRUD, test, testall, Pushbullet getDevices
//! - api.123/131: Multi-client queue controls (Torrent + Usenet clients active simultaneously)
//! - api.134-137: Broader indexer & download client write contracts + ETag/If-Match CAS
use super::*;
use hrrdarr::providers;

fn fresh_key() -> Arc<providers::CredentialKey> {
    Arc::new(
        providers::CredentialKey::from_hex(&format!(
            "{}{}",
            uuid::Uuid::new_v4().simple(),
            uuid::Uuid::new_v4().simple()
        ))
        .unwrap(),
    )
}

#[tokio::test]
async fn importlist_actions_and_all_provider_notifications_contracts() -> Result<(), Error> {
    let sandbox =
        Sandbox(std::env::temp_dir().join(format!("v3-b2-list-ntf-{}", uuid::Uuid::new_v4())));
    let tv_root = sandbox.0.join("tv");
    let mv_root = sandbox.0.join("movies");
    std::fs::create_dir_all(&tv_root)?;
    std::fs::create_dir_all(&mv_root)?;
    let db = Arc::new(Database::open_local(sandbox.0.join("instance.db")).await?);
    let c = db.connect().await?;
    c.execute(
        "INSERT INTO root_folders(id,media_type,path) VALUES(1,'tv',?),(2,'movies',?)",
        libsql::params![tv_root.to_str().unwrap(), mv_root.to_str().unwrap()],
    )
    .await?;
    c.execute_batch(
        "INSERT INTO quality_profiles(id,media_type,name) VALUES(1,'tv','HD'),(2,'movies','HD');
         INSERT INTO quality_profile_items(profile_id,media_type,quality_id,position,allowed) VALUES(1,'tv',4,0,1),(2,'movies',7,0,1);
         INSERT INTO quality_profile_policies(profile_id,media_type,upgrade_allowed,cutoff_quality_id,min_format_score,cutoff_format_score,min_upgrade_format_score,language_id)
           VALUES(1,'tv',1,4,0,0,1,NULL),(2,'movies',1,7,0,0,1,1);
         INSERT INTO tags(id,media_type,label) VALUES(11,'tv','lists-tv'),(12,'movies','lists-mv');",
    )
    .await?;

    let key = fresh_key();
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", socket.local_addr()?);
    let (native_routes, refresh) = providers::router_with_refresh(db.clone(), Some(key.clone()));
    let dispatcher = Arc::new(hrrdarr::notifications::dispatcher::Dispatcher::new(
        db.clone(),
        Some(key),
        hrrdarr::notifications::transport::Transport::new()
            .unwrap()
            .with_origin_map(vec![("https://api.pushbullet.com".into(), base.clone())]),
    ));
    let router = Router::new()
        .route(
            "/peer/api/v3/qualityprofile",
            axum::routing::get(|| async { axum::Json(json!([{"id":5,"name":"Ultra-HD"},{"id":2,"name":"Any"}])) }),
        )
        .route(
            "/peer/api/v3/tag",
            axum::routing::get(|| async { axum::Json(json!([{"id":9,"label":"anime"},{"id":3,"label":"4k"}])) }),
        )
        .route(
            "/peer/api/v3/rootfolder",
            axum::routing::get(|| async { axum::Json(json!([{"id":1,"path":"/srv/media"}])) }),
        )
        .route(
            "/v2/devices",
            axum::routing::get(|| async {
                axum::Json(json!({"devices":[{"iden":"dev-a","nickname":"Phone"},{"iden":"dev-b","nickname":"Laptop"}]}))
            }),
        )
        .route("/hook", axum::routing::post(|| async { axum::http::StatusCode::OK }))
        .merge(native_routes)
        .nest("/sonarr", v3::router(db.clone(), MediaDomain::Tv))
        .nest("/radarr", v3::router(db, MediaDomain::Movies))
        .layer(axum::Extension(refresh))
        .layer(axum::Extension(dispatcher));
    let _server = Listener(tokio::spawn(async move {
        axum::serve(socket, router).await.unwrap()
    }));
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .no_proxy()
        .build()?;

    for (app, tv, peer_impl, root_path, profile_id, tag_id) in [
        (
            "sonarr",
            true,
            "SonarrImport",
            tv_root.to_str().unwrap(),
            1,
            11,
        ),
        (
            "radarr",
            false,
            "RadarrImport",
            mv_root.to_str().unwrap(),
            2,
            12,
        ),
    ] {
        let api = format!("{base}/{app}/api/v3");

        // --- api.093/098: ImportList schemas + peer actions (getProfiles, getTags, getRootFolders) ---
        let list_url = format!("{api}/importlist");
        let list_schemas = response(&client, &format!("{list_url}/schema"), 200).await;
        let impls: Vec<&str> = list_schemas
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s["implementation"].as_str().unwrap())
            .collect();
        assert!(impls.contains(&peer_impl), "{app}: {impls:?}");
        assert!(impls.contains(&"TraktPopularImport"), "{app}: {impls:?}");
        assert!(impls.contains(&"PlexImport"), "{app}: {impls:?}");

        let peer_payload = if tv {
            json!({
                "name": "Peer List",
                "implementation": peer_impl,
                "enableAutomaticAdd": false,
                "searchForMissingEpisodes": false,
                "shouldMonitor": "all",
                "monitorNewItems": "all",
                "seriesType": "standard",
                "seasonFolder": true,
                "qualityProfileId": profile_id,
                "rootFolderPath": root_path,
                "tags": [tag_id],
                "fields": [
                    {"name":"baseUrl","value":format!("{base}/peer")},
                    {"name":"apiKey","value":"peer-secret-key"}
                ]
            })
        } else {
            json!({
                "name": "Peer List",
                "implementation": peer_impl,
                "enabled": true,
                "enableAuto": false,
                "searchOnAdd": false,
                "monitor": "movieOnly",
                "minimumAvailability": "released",
                "qualityProfileId": profile_id,
                "rootFolderPath": root_path,
                "tags": [tag_id],
                "fields": [
                    {"name":"baseUrl","value":format!("{base}/peer")},
                    {"name":"apiKey","value":"peer-secret-key"}
                ]
            })
        };
        let profiles = write(
            client.post(format!("{list_url}/action/getProfiles")),
            peer_payload.clone(),
            200,
        )
        .await;
        assert_eq!(
            profiles["options"],
            json!([{"name":"Any","value":2},{"name":"Ultra-HD","value":5}])
        );
        let tags = write(
            client.post(format!("{list_url}/action/getTags")),
            peer_payload.clone(),
            200,
        )
        .await;
        assert_eq!(
            tags["options"],
            json!([{"name":"4k","value":3},{"name":"anime","value":9}])
        );
        let roots = write(
            client.post(format!("{list_url}/action/getRootFolders")),
            peer_payload.clone(),
            200,
        )
        .await;
        assert_eq!(
            roots["options"],
            json!([{"name":"/srv/media","value":"/srv/media"}])
        );
        write(
            client.post(format!("{list_url}/action/unknownAction")),
            peer_payload.clone(),
            400,
        )
        .await;
        let saved_list = write(client.post(&list_url), peer_payload, 201).await;
        let lid = saved_list["id"].as_i64().unwrap();
        assert_eq!(
            client
                .delete(format!("{list_url}/{lid}"))
                .send()
                .await?
                .status(),
            200
        );

        // --- api.096/101: All-provider Notifications schemas, CRUD, Pushbullet getDevices ---
        let ntf_url = format!("{api}/notification");
        let ntf_schemas = response(&client, &format!("{ntf_url}/schema"), 200).await;
        let ntf_impls: Vec<&str> = ntf_schemas
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s["implementation"].as_str().unwrap())
            .collect();
        for required in [
            "Webhook",
            "Discord",
            "Email",
            "Gotify",
            "Ntfy",
            "PushBullet",
            "Pushover",
            "Slack",
            "Telegram",
        ] {
            assert!(ntf_impls.contains(&required), "{app} missing {required}");
        }
        // Pushbullet getDevices returns empty list for blank apiKey and device options with key.
        let empty_devs = write(
            client.post(format!("{ntf_url}/action/getDevices")),
            json!({"implementation":"PushBullet","fields":[{"name":"apiKey","value":""}]}),
            200,
        )
        .await;
        assert_eq!(empty_devs, json!({"devices":[]}));
        let devs = write(
            client.post(format!("{ntf_url}/action/getDevices")),
            json!({"implementation":"PushBullet","fields":[{"name":"apiKey","value":"pb-token"}]}),
            200,
        )
        .await;
        assert_eq!(
            devs["options"],
            json!([{"id":"dev-b","name":"Laptop"},{"id":"dev-a","name":"Phone"}])
        );

        // Create & round-trip multiple distinct notification providers (Webhook + Gotify + Ntfy).
        let mut created_ntfs = Vec::new();
        for payload in [
            json!({"name":"Hook","implementation":"Webhook","onGrab":true,"tags":[tag_id],
                "fields":[{"name":"url","value":format!("{base}/hook")},{"name":"method","value":1}]}),
            json!({"name":"Gotify Alert","implementation":"Gotify","onGrab":true,"tags":[],
                "fields":[{"name":"serverUrl","value":base},{"name":"appToken","value":"gotify-tok"},{"name":"priority","value":5}]}),
            json!({"name":"Ntfy Alert","implementation":"Ntfy","onGrab":true,"tags":[],
                "fields":[{"name":"serverUrl","value":base},{"name":"topics","value":"alerts"},{"name":"priority","value":3}]}),
        ] {
            let saved = write(client.post(&ntf_url), payload, 201).await;
            created_ntfs.push(saved["id"].as_i64().unwrap());
        }
        assert_eq!(
            response(&client, &ntf_url, 200)
                .await
                .as_array()
                .unwrap()
                .len(),
            3
        );
        for nid in created_ntfs {
            assert_eq!(
                client
                    .delete(format!("{ntf_url}/{nid}"))
                    .send()
                    .await?
                    .status(),
                200
            );
        }
    }
    Ok(())
}

#[tokio::test]
async fn multi_client_queue_controls_and_broader_provider_write_contracts() -> Result<(), Error> {
    let sandbox =
        Sandbox(std::env::temp_dir().join(format!("v3-b2-q-prov-{}", uuid::Uuid::new_v4())));
    let dl_in = sandbox.0.join("bh-in");
    let dl_watch = sandbox.0.join("bh-watch");
    std::fs::create_dir_all(&dl_in)?;
    std::fs::create_dir_all(&dl_watch)?;
    let db = Arc::new(Database::open_local(sandbox.0.join("instance.db")).await?);
    let c = db.connect().await?;
    c.execute_batch(
        r#"
        INSERT INTO tags(id,media_type,label) VALUES(11,'tv','shows'),(12,'movies','films');
        INSERT INTO series(id,tvdb_id,title,path) VALUES(7,701,'Show','/tv/Show');
        INSERT INTO seasons(series_id,number,monitored) VALUES(7,1,1);
        INSERT INTO episodes(id,series_id,season,number,title) VALUES(101,7,1,1,'E1'),(102,7,1,2,'E2');
        INSERT INTO movie_metadata(id,tmdb_id,title,year) VALUES(81,801,'Film A',2024),(82,802,'Film B',2025);
        INSERT INTO movies(id,metadata_id,path) VALUES(7,81,'/mv/A'),(8,82,'/mv/B');
        INSERT INTO providers(id,implementation,name,enabled,priority,revision,settings_version,endpoint) VALUES
          ('11111111-1111-4111-8111-111111111111','qbittorrent','qBit Multi',1,1,1,1,'http://127.0.0.1:1/'),
          ('22222222-2222-4222-8222-222222222222','sabnzbd','SAB Multi',1,2,1,1,'http://127.0.0.1:2/');
        INSERT INTO provider_scopes(provider_id,implementation,media_type,category,recent_priority,older_priority,initial_state,content_layout,sequential_order,first_last_first,add_tags) VALUES
          ('11111111-1111-4111-8111-111111111111','qbittorrent','tv','tv',0,1,'started','default',0,0,0),
          ('11111111-1111-4111-8111-111111111111','qbittorrent','movies','movies',0,1,'started','default',0,0,0),
          ('22222222-2222-4222-8222-222222222222','sabnzbd','tv','tv',-100,-100,NULL,NULL,NULL,NULL,NULL),
          ('22222222-2222-4222-8222-222222222222','sabnzbd','movies','movies',-100,-100,NULL,NULL,NULL,NULL,NULL);
        INSERT INTO commands(id,name,provider_id,media_type,provider_revision,priority,status,attempts,next_attempt_at,created_at,started_at,completed_at,items_observed) VALUES
          ('aaaa1111-1111-4111-8111-111111111111','refresh_downloads','11111111-1111-4111-8111-111111111111','tv',1,0,'queued',0,0,100,NULL,NULL,0),
          ('aaaa2222-2222-4222-8222-222222222222','refresh_downloads','22222222-2222-4222-8222-222222222222','tv',1,0,'queued',0,0,100,NULL,NULL,0),
          ('bbbb1111-1111-4111-8111-111111111111','refresh_downloads','11111111-1111-4111-8111-111111111111','movies',1,0,'queued',0,0,100,NULL,NULL,0),
          ('bbbb2222-2222-4222-8222-222222222222','refresh_downloads','22222222-2222-4222-8222-222222222222','movies',1,0,'queued',0,0,100,NULL,NULL,0);
        UPDATE commands SET status='running',attempts=1,started_at=100;
        UPDATE commands SET status='succeeded',completed_at=100,items_observed=1;
        INSERT INTO download_refresh_snapshots(provider_id,media_type,command_id,provider_revision,observed_at,items_json) VALUES
          ('11111111-1111-4111-8111-111111111111','tv','aaaa1111-1111-4111-8111-111111111111',1,100,
           '[{"domain":"tv","name":"Show.S01E01.Torrent","category":"tv","hash":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","status":"downloading","progress":0.6,"size_bytes":1000,"remaining_bytes":400,"download_bytes_per_second":10,"upload_bytes_per_second":0,"eta_seconds":120,"ratio":0,"completed":false}]'),
          ('22222222-2222-4222-8222-222222222222','tv','aaaa2222-2222-4222-8222-222222222222',1,100,
           '[{"domain":"tv","name":"Show.S01E02.Usenet","category":"tv","hash":"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb","status":"completed","progress":1.0,"size_bytes":2000,"remaining_bytes":0,"download_bytes_per_second":0,"upload_bytes_per_second":0,"eta_seconds":0,"ratio":0,"completed":true}]'),
          ('11111111-1111-4111-8111-111111111111','movies','bbbb1111-1111-4111-8111-111111111111',1,100,
           '[{"domain":"movies","name":"Film.A.2024.Torrent","category":"movies","hash":"cccccccccccccccccccccccccccccccccccccccc","status":"downloading","progress":0.5,"size_bytes":3000,"remaining_bytes":1500,"download_bytes_per_second":10,"upload_bytes_per_second":0,"eta_seconds":300,"ratio":0,"completed":false}]'),
          ('22222222-2222-4222-8222-222222222222','movies','bbbb2222-2222-4222-8222-222222222222',1,100,
           '[{"domain":"movies","name":"Film.B.2025.Usenet","category":"movies","hash":"dddddddddddddddddddddddddddddddddddddddd","status":"paused","progress":0.5,"size_bytes":4000,"remaining_bytes":2000,"download_bytes_per_second":0,"upload_bytes_per_second":0,"eta_seconds":600,"ratio":0,"completed":false}]');
        "#,
    )
    .await?;

    let key = fresh_key();
    let (native_routes, refresh) = providers::router_with_refresh(db.clone(), Some(key));
    let router = Router::new()
        .merge(native_routes)
        .nest("/sonarr", v3::router(db.clone(), MediaDomain::Tv))
        .nest("/radarr", v3::router(db, MediaDomain::Movies))
        .layer(axum::Extension(refresh));
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", socket.local_addr()?);
    let _server = Listener(tokio::spawn(async move {
        axum::serve(socket, router).await.unwrap()
    }));
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .no_proxy()
        .build()?;

    // --- api.123/131: Multi-client queue filtering, sorting, details & status ---
    for (app, unknown_flag) in [
        ("sonarr", "includeUnknownSeriesItems"),
        ("radarr", "includeUnknownMovieItems"),
    ] {
        let q = format!("{base}/{app}/api/v3/queue");
        let status = response(&client, &format!("{q}/status"), 200).await;
        assert_eq!(status["totalCount"], 2);
        assert_eq!(status["unknownCount"], 2);

        let all = response(
            &client,
            &format!("{q}?{unknown_flag}=true&sortKey=protocol&sortDirection=ascending"),
            200,
        )
        .await;
        assert_eq!(all["totalRecords"], 2);
        assert_eq!(all["records"][0]["protocol"], "torrent");
        assert_eq!(all["records"][0]["downloadClient"], "qBit Multi");
        assert_eq!(all["records"][1]["protocol"], "usenet");
        assert_eq!(all["records"][1]["downloadClient"], "SAB Multi");

        let only_usenet = response(
            &client,
            &format!("{q}?{unknown_flag}=true&protocol=usenet"),
            200,
        )
        .await;
        assert_eq!(only_usenet["totalRecords"], 1);
        assert_eq!(only_usenet["records"][0]["downloadClient"], "SAB Multi");

        let only_torrent = response(
            &client,
            &format!("{q}?{unknown_flag}=true&protocol=torrent"),
            200,
        )
        .await;
        assert_eq!(only_torrent["totalRecords"], 1);
        assert_eq!(only_torrent["records"][0]["downloadClient"], "qBit Multi");

        let details = response(&client, &format!("{q}/details"), 200).await;
        assert_eq!(details.as_array().unwrap().len(), 2);
    }

    // --- api.134-137: Broader indexer & download client write contracts + ETag CAS ---
    for (app, tv) in [("sonarr", true), ("radarr", false)] {
        let api = format!("{base}/{app}/api/v3");
        let idx_url = format!("{api}/indexer");
        let dc_url = format!("{api}/downloadclient");
        let cat_key = if tv { "tvCategory" } else { "movieCategory" };

        // Non-Newznab/Torznab indexers: Nyaa, TorrentRssIndexer, FileList, HDBits, plus domain-specific.
        let mut idx_drafts = vec![
            json!({"name":"Nyaa","implementation":"Nyaa","enableRss":false,"enableAutomaticSearch":false,"enableInteractiveSearch":false,
                "fields":[{"name":"baseUrl","value":"https://nyaa.si"}]}),
            json!({"name":"RSS Feed","implementation":"TorrentRssIndexer","enableRss":false,"enableAutomaticSearch":false,"enableInteractiveSearch":false,
                "fields":[{"name":"baseUrl","value":"https://rss.example.invalid/feed"}]}),
            json!({"name":"FileList","implementation":"FileList","enableRss":false,"enableAutomaticSearch":false,"enableInteractiveSearch":false,
                "fields":[{"name":"baseUrl","value":"https://filelist.io"},{"name":"username","value":"u"},{"name":"passkey","value":"pk"}]}),
            json!({"name":"HDBits","implementation":"HDBits","enableRss":false,"enableAutomaticSearch":false,"enableInteractiveSearch":false,
                "fields":[{"name":"baseUrl","value":"https://hdbits.org"},{"name":"username","value":"u"},{"name":"apiKey","value":"k"}]}),
        ];
        if tv {
            idx_drafts.push(json!({"name":"BTN","implementation":"BroadcastheNet","enableRss":false,"enableAutomaticSearch":false,"enableInteractiveSearch":false,
                "fields":[{"name":"baseUrl","value":"https://api.broadcasthe.net"},{"name":"apiKey","value":"btn-k"}]}));
            idx_drafts.push(json!({"name":"Fanzub","implementation":"Fanzub","enableRss":false,"enableAutomaticSearch":false,"enableInteractiveSearch":false,
                "fields":[{"name":"baseUrl","value":"https://fanzub.com/rss"}]}));
        } else {
            idx_drafts.push(json!({"name":"PTP","implementation":"PassThePopcorn","enableRss":false,"enableAutomaticSearch":false,"enableInteractiveSearch":false,
                "fields":[{"name":"baseUrl","value":"https://passthepopcorn.me"},{"name":"aPIUser","value":"u"},{"name":"aPIKey","value":"k"}]}));
            idx_drafts.push(json!({"name":"Potato","implementation":"TorrentPotato","enableRss":false,"enableAutomaticSearch":false,"enableInteractiveSearch":false,
                "fields":[{"name":"baseUrl","value":"https://potato.example.invalid"},{"name":"user","value":"u"},{"name":"passkey","value":"k"}]}));
        }
        let mut idx_ids = Vec::new();
        for draft in idx_drafts {
            let created = write(client.post(&idx_url), draft, 201).await;
            let id = created["id"].as_i64().unwrap();
            let detail = format!("{idx_url}/{id}");
            let get_res = client.get(&detail).send().await?;
            assert_eq!(get_res.status(), 200);
            let etag = get_res.headers()["etag"].to_str()?.to_owned();
            // Stale If-Match rejected with 412.
            let mut renamed = created.clone();
            renamed["name"] = json!(format!("{} Edited", created["name"].as_str().unwrap()));
            assert_eq!(
                client
                    .put(&detail)
                    .header("if-match", "\"stale\"")
                    .header("content-type", "application/json")
                    .body(renamed.to_string())
                    .send()
                    .await?
                    .status(),
                412
            );
            // Current If-Match succeeds with 202.
            let put_res = client
                .put(&detail)
                .header("if-match", &etag)
                .header("content-type", "application/json")
                .body(renamed.to_string())
                .send()
                .await?;
            assert_eq!(put_res.status(), 202);
            idx_ids.push(id);
        }
        // Bulk update + bulk delete on broader indexers.
        write(
            client.put(format!("{idx_url}/bulk")),
            json!({"ids":idx_ids,"priority":15}),
            bulk_status(tv),
        )
        .await;
        write(
            client.delete(format!("{idx_url}/bulk")),
            json!({"ids":idx_ids}),
            200,
        )
        .await;

        // Non-qBit/NZBGet download clients: build from /downloadclient/schema and verify
        // create, GET, ETag/If-Match CAS (412 stale / 202 fresh), bulk edit, and bulk delete.
        let domain = if tv { "tv" } else { "movies" };
        let schemas = response(&client, &format!("{dc_url}/schema"), 200).await;
        let targets = [
            "Sabnzbd",
            "Transmission",
            "Deluge",
            "RTorrent",
            "Aria2",
            "Flood",
            "RQBit",
            "UsenetBlackhole",
            "TorrentDownloadStation",
            "UsenetDownloadStation",
        ];
        let mut dc_ids = Vec::new();
        for impl_name in targets {
            let mut draft = schemas
                .as_array()
                .unwrap()
                .iter()
                .find(|s| s["implementation"] == impl_name)
                .unwrap_or_else(|| panic!("missing schema {impl_name}"))
                .clone();
            draft["name"] = json!(format!("B2 {impl_name}"));
            draft["enable"] = json!(false);
            draft["priority"] = json!(5);
            let fields = draft["fields"].as_array_mut().unwrap();
            let set_field = |fields: &mut Vec<Value>, name: &str, val: Value| {
                if let Some(f) = fields.iter_mut().find(|f| f["name"] == name) {
                    f["value"] = val;
                }
            };
            let credentials: &[&str] = match impl_name {
                "Sabnzbd" => &["apiKey"],
                "Aria2" => &["secretToken"],
                "Deluge" => &["password"],
                "UsenetBlackhole" | "RQBit" => &[],
                _ => &["username", "password"],
            };
            match impl_name {
                "UsenetBlackhole" => {
                    set_field(fields, "nzbFolder", json!(dl_in));
                    set_field(fields, "watchFolder", json!(dl_watch));
                    fields.push(json!({"name":"category","value":domain}));
                }
                _ => {
                    set_field(fields, "host", json!("127.0.0.1"));
                    set_field(fields, "port", json!(8080));
                    for cred in credentials {
                        set_field(fields, cred, json!(format!("secret-{cred}")));
                    }
                    set_field(fields, cat_key, json!(domain));
                    set_field(fields, "tvCategory", json!(domain));
                    if matches!(impl_name, "Aria2" | "RQBit") {
                        fields.push(json!({"name":"category","value":domain}));
                    }
                    if impl_name == "RQBit" {
                        fields.push(json!({"name":"downloadRoot","value":"/downloads"}));
                    }
                }
            }
            let created = write(client.post(&dc_url), draft, 201).await;
            let id = created["id"].as_i64().unwrap();
            let detail = format!("{dc_url}/{id}");
            let get_res = client.get(&detail).send().await?;
            let etag = get_res.headers()["etag"].to_str()?.to_owned();
            let mut edited = created.clone();
            edited["priority"] = json!(10);
            assert_eq!(
                client
                    .put(&detail)
                    .header("if-match", "\"stale\"")
                    .header("content-type", "application/json")
                    .body(edited.to_string())
                    .send()
                    .await?
                    .status(),
                412,
                "{app}/{impl_name}"
            );
            assert_eq!(
                client
                    .put(&detail)
                    .header("if-match", &etag)
                    .header("content-type", "application/json")
                    .body(edited.to_string())
                    .send()
                    .await?
                    .status(),
                202,
                "{app}/{impl_name}"
            );
            dc_ids.push(id);
        }
        write(
            client.put(format!("{dc_url}/bulk")),
            json!({"ids":dc_ids,"priority":20}),
            bulk_status(tv),
        )
        .await;
        write(
            client.delete(format!("{dc_url}/bulk")),
            json!({"ids":dc_ids}),
            200,
        )
        .await;
    }
    Ok(())
}
