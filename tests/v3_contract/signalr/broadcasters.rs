//! Live broadcaster, domain isolation, coalescing, fan-out, and cutoff invalidation tests.
use super::{HubFixture, assert_quiet, collect_until, next_event};
use reqwest::StatusCode;
use serde_json::{Value, json};
use std::collections::BTreeSet;

async fn v3_get(fx: &HubFixture, path: &str, key: &str) -> Value {
    let resp = fx
        .http
        .get(format!("{}{path}", fx.origin))
        .header("x-api-key", key)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK, "GET {path}");
    serde_json::from_slice(&resp.bytes().await.unwrap()).unwrap()
}

async fn v3_put(fx: &HubFixture, path: &str, key: &str, body: Value) -> Value {
    let resp = fx
        .http
        .put(format!("{}{path}", fx.origin))
        .header("x-api-key", key)
        .header("content-type", "application/json")
        .body(body.to_string())
        .send()
        .await
        .unwrap();
    let status = resp.status();
    let raw = resp.bytes().await.unwrap();
    assert_eq!(
        status,
        StatusCode::ACCEPTED,
        "PUT {path}: {}",
        String::from_utf8_lossy(&raw)
    );
    serde_json::from_slice(&raw).unwrap()
}

#[tokio::test]
async fn signalr_broadcasts_catalog_providers_and_collections_with_isolation() {
    let fx = HubFixture::start(true).await;
    let c = fx.db.connect().await.unwrap();
    let mut ws_tv = fx.open_key_hub("sonarr", &fx.sonarr_key).await;
    let mut ws_movies = fx.open_key_hub("radarr", &fx.radarr_key).await;

    // 1. Tags (create + delete) stay strictly scoped to TV.
    let tag: Value = serde_json::from_slice(
        &fx.http
            .post(format!("{}/sonarr/api/v3/tag", fx.origin))
            .header("x-api-key", &fx.sonarr_key)
            .header("content-type", "application/json")
            .body(json!({"label":"tv-live"}).to_string())
            .send()
            .await
            .unwrap()
            .bytes()
            .await
            .unwrap(),
    )
    .unwrap();
    let tag_id = tag["id"].as_i64().unwrap();
    let (name, body) = next_event(&mut ws_tv).await;
    assert_eq!(
        (name.as_str(), &body["action"], &body["resource"]["label"]),
        ("tag", &json!("updated"), &json!("tv-live"))
    );
    assert_quiet(&mut ws_movies, "radarr after tv tag").await;

    assert_eq!(
        fx.http
            .delete(format!("{}/sonarr/api/v3/tag/{tag_id}", fx.origin))
            .header("x-api-key", &fx.sonarr_key)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    let (name, body) = next_event(&mut ws_tv).await;
    assert_eq!(
        (name.as_str(), &body["action"], &body["resource"]["id"]),
        ("tag", &json!("deleted"), &json!(tag_id))
    );

    // 2. Quality definition (TV only) and root folder (Movie only, create + delete).
    c.execute(
        "UPDATE quality_definitions SET min_size=2.5 WHERE media_type='tv' AND quality_id=1",
        (),
    )
    .await
    .unwrap();
    let (name, body) = next_event(&mut ws_tv).await;
    assert_eq!(
        (
            name.as_str(),
            &body["resource"]["id"],
            &body["resource"]["minSize"]
        ),
        ("qualitydefinition", &json!(1), &json!(2.5))
    );
    assert_quiet(&mut ws_movies, "radarr after tv qualitydefinition").await;

    c.execute(
        "INSERT INTO root_folders(id,media_type,path) VALUES(10,'movies','/movies-live-root')",
        (),
    )
    .await
    .unwrap();
    let (name, body) = next_event(&mut ws_movies).await;
    assert_eq!(
        (name.as_str(), &body["resource"]["path"]),
        ("rootfolder", &json!("/movies-live-root"))
    );
    assert_quiet(&mut ws_tv, "sonarr after movie rootfolder").await;
    c.execute("DELETE FROM root_folders WHERE id=10", ())
        .await
        .unwrap();
    let (name, body) = next_event(&mut ws_movies).await;
    assert_eq!(
        (name.as_str(), &body["action"], &body["resource"]["id"]),
        ("rootfolder", &json!("deleted"), &json!(10))
    );

    // 3. All 5 provider channels + real V3 PUT edits exercising scope replacement.
    let idx_id = uuid::Uuid::new_v4().to_string();
    c.execute_batch(&format!(
        "BEGIN;
         INSERT INTO providers(id,implementation,name,enabled,priority,revision,settings_version,endpoint)
           VALUES('{idx_id}','torznab','Live TV Indexer',1,25,1,1,'https://indexer.example/api');
         INSERT INTO provider_scopes(provider_id,implementation,media_type,categories,anime_categories,anime_standard_format_search,remove_year)
           VALUES('{idx_id}','torznab','tv','[5000]','[]',0,NULL);
         COMMIT;"
    ))
    .await
    .unwrap();
    let (name, body) = next_event(&mut ws_tv).await;
    assert_eq!(
        (name.as_str(), &body["resource"]["name"]),
        ("indexer", &json!("Live TV Indexer"))
    );
    let idx_wire_id = body["resource"]["id"].as_i64().unwrap();
    assert_quiet(&mut ws_movies, "radarr after tv indexer").await;

    // Real V3 PUT edit on indexer replaces provider_scopes -> must broadcast updated, NEVER deleted.
    let mut idx_edit = v3_get(
        &fx,
        &format!("/sonarr/api/v3/indexer/{idx_wire_id}"),
        &fx.sonarr_key,
    )
    .await;
    idx_edit["priority"] = json!(17);
    v3_put(
        &fx,
        &format!("/sonarr/api/v3/indexer/{idx_wire_id}?forceSave=true"),
        &fx.sonarr_key,
        idx_edit,
    )
    .await;
    let (name, body) = next_event(&mut ws_tv).await;
    assert_eq!(
        (
            name.as_str(),
            &body["action"],
            &body["resource"]["id"],
            &body["resource"]["priority"]
        ),
        (
            "indexer",
            &json!("updated"),
            &json!(idx_wire_id),
            &json!(17)
        )
    );
    assert_quiet(&mut ws_tv, "sonarr after indexer edit").await;

    c.execute("DELETE FROM providers WHERE id=?", [idx_id.as_str()])
        .await
        .unwrap();
    let (name, body) = next_event(&mut ws_tv).await;
    assert_eq!(
        (name.as_str(), &body["action"], &body["resource"]["id"]),
        ("indexer", &json!("deleted"), &json!(idx_wire_id))
    );

    let dc_id = uuid::Uuid::new_v4().to_string();
    c.execute_batch(&format!(
        "BEGIN;
         INSERT INTO providers(id,implementation,name,enabled,priority,revision,settings_version,endpoint)
           VALUES('{dc_id}','qbittorrent','Live Movie qBit',1,1,1,1,'http://127.0.0.1:8080');
         INSERT INTO provider_scopes(provider_id,implementation,media_type,category,recent_priority,older_priority,initial_state,content_layout,sequential_order,first_last_first,add_tags)
           VALUES('{dc_id}','qbittorrent','movies','radarr',0,0,'started','default',0,0,0);
         COMMIT;"
    ))
    .await
    .unwrap();
    let (name, body) = next_event(&mut ws_movies).await;
    assert_eq!(
        (name.as_str(), &body["resource"]["name"]),
        ("downloadclient", &json!("Live Movie qBit"))
    );
    let dc_wire_id = body["resource"]["id"].as_i64().unwrap();
    assert_quiet(&mut ws_tv, "sonarr after movie downloadclient").await;

    // Real V3 PUT edit on download client replaces provider_scopes -> must broadcast updated.
    let mut dc_edit = v3_get(
        &fx,
        &format!("/radarr/api/v3/downloadclient/{dc_wire_id}"),
        &fx.radarr_key,
    )
    .await;
    dc_edit["priority"] = json!(5);
    v3_put(
        &fx,
        &format!("/radarr/api/v3/downloadclient/{dc_wire_id}?forceSave=true"),
        &fx.radarr_key,
        dc_edit,
    )
    .await;
    let dc_events = collect_until(&mut ws_movies, &["downloadclient", "system/task"]).await;
    assert_eq!(dc_events["downloadclient"].len(), 1);
    let body = &dc_events["downloadclient"][0];
    assert_eq!(
        (
            &body["action"],
            &body["resource"]["id"],
            &body["resource"]["priority"]
        ),
        (&json!("updated"), &json!(dc_wire_id), &json!(5))
    );
    assert_quiet(&mut ws_movies, "radarr after downloadclient edit").await;

    let list_id = uuid::Uuid::new_v4().to_string();
    c.execute(
        "INSERT INTO import_lists(id,media_type,name,implementation,enabled,enable_automatic_add,search_on_add,monitor,series_type,season_folder,interval_minutes,revision,settings_json,created_at,updated_at)
         VALUES(?,'tv','Live TV List','custom',1,1,0,'all','standard',1,60,1,'{\"url\":\"https://list.example/tv.json\"}',1,1)",
        [list_id.as_str()],
    )
    .await
    .unwrap();
    let events = collect_until(&mut ws_tv, &["importlist", "system/task"]).await;
    assert_eq!(events["importlist"][0]["resource"]["name"], "Live TV List");
    assert_quiet(&mut ws_movies, "radarr after tv importlist").await;

    // Create two movie notifications via V3 POST so encrypted credentials & scopes are authentic.
    let mut notif_wire_id = None;
    for label in ["Live Movie Hook", "Second Movie Hook"] {
        let resp = fx
            .http
            .post(format!("{}/radarr/api/v3/notification", fx.origin))
            .header("x-api-key", &fx.radarr_key)
            .header("content-type", "application/json")
            .body(
                json!({
                    "name": label,
                    "implementation": "Webhook",
                    "onGrab": true,
                    "tags": [],
                    "fields": [
                        {"name": "url", "value": "https://hooks.example/radarr"},
                        {"name": "method", "value": 1}
                    ]
                })
                .to_string(),
            )
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::CREATED, "{label}");
        let (name, body) = next_event(&mut ws_movies).await;
        assert_eq!(
            (name.as_str(), &body["action"], &body["resource"]["name"]),
            ("notification", &json!("updated"), &json!(label))
        );
        if label == "Live Movie Hook" {
            notif_wire_id = body["resource"]["id"].as_i64();
        }
    }
    let notif_wire_id = notif_wire_id.unwrap();
    assert_quiet(&mut ws_tv, "sonarr after movie notification").await;

    // Real V3 PUT edit on notification replaces notification_scopes -> must broadcast updated, NEVER deleted.
    let mut notif_edit = v3_get(
        &fx,
        &format!("/radarr/api/v3/notification/{notif_wire_id}"),
        &fx.radarr_key,
    )
    .await;
    notif_edit["name"] = json!("Renamed Movie Hook");
    v3_put(
        &fx,
        &format!("/radarr/api/v3/notification/{notif_wire_id}?forceSave=true"),
        &fx.radarr_key,
        notif_edit,
    )
    .await;
    let (name, body) = next_event(&mut ws_movies).await;
    assert_eq!(
        (
            name.as_str(),
            &body["action"],
            &body["resource"]["id"],
            &body["resource"]["name"]
        ),
        (
            "notification",
            &json!("updated"),
            &json!(notif_wire_id),
            &json!("Renamed Movie Hook")
        )
    );
    assert_quiet(&mut ws_movies, "radarr after notification edit").await;

    // Real V3 DELETE on notification removes scope -> must broadcast deleted.
    assert_eq!(
        fx.http
            .delete(format!(
                "{}/radarr/api/v3/notification/{notif_wire_id}",
                fx.origin
            ))
            .header("x-api-key", &fx.radarr_key)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    let (name, body) = next_event(&mut ws_movies).await;
    assert_eq!(
        (name.as_str(), &body["action"], &body["resource"]["id"]),
        ("notification", &json!("deleted"), &json!(notif_wire_id))
    );

    c.execute(
        "UPDATE metadata_consumers SET enabled=1,revision=revision+1 WHERE media_type='tv' AND implementation='kodi'",
        (),
    )
    .await
    .unwrap();
    let (name, body) = next_event(&mut ws_tv).await;
    assert_eq!(
        (name.as_str(), &body["resource"]["enable"]),
        ("metadata", &json!(true))
    );
    assert_quiet(&mut ws_movies, "radarr after tv metadata").await;

    // 4. Radarr collections (Movie only: create, member exclusion/library changes, delete).
    c.execute_batch(
        "BEGIN;
         INSERT INTO movie_collections(id,tmdb_id,title,graph_complete) VALUES(31,90031,'Harbor Trilogy',1);
         INSERT INTO movie_metadata(id,tmdb_id,title,year,status) VALUES(50,90050,'Harbor Part 2',2025,'released');
         INSERT INTO movie_collection_members(collection_id,metadata_id,origin,release_status)
           VALUES(31,50,'graph','released');
         COMMIT;",
    )
    .await
    .unwrap();
    let (name, body) = next_event(&mut ws_movies).await;
    assert_eq!(
        (
            name.as_str(),
            &body["resource"]["id"],
            &body["resource"]["title"],
            &body["resource"]["missingMovies"],
            &body["resource"]["movies"][0]["isExisting"],
            &body["resource"]["movies"][0]["isExcluded"]
        ),
        (
            "collection",
            &json!(31),
            &json!("Harbor Trilogy"),
            &json!(1),
            &json!(false),
            &json!(false)
        )
    );
    assert_quiet(&mut ws_tv, "sonarr after radarr collection").await;

    // Excluding and un-excluding a collection member broadcasts updated collection flags and counts.
    let excl_resp = fx
        .http
        .post(format!("{}/radarr/api/v3/exclusions", fx.origin))
        .header("x-api-key", &fx.radarr_key)
        .header("content-type", "application/json")
        .body(json!({"tmdbId":90050,"movieTitle":"Harbor Part 2","movieYear":2025}).to_string())
        .send()
        .await
        .unwrap();
    assert_eq!(excl_resp.status(), StatusCode::CREATED);
    let excl: Value = serde_json::from_slice(&excl_resp.bytes().await.unwrap()).unwrap();
    let excl_id = excl["id"].as_i64().unwrap();
    let (name, body) = next_event(&mut ws_movies).await;
    assert_eq!(
        (
            name.as_str(),
            &body["resource"]["id"],
            &body["resource"]["missingMovies"],
            &body["resource"]["movies"][0]["isExcluded"]
        ),
        ("collection", &json!(31), &json!(0), &json!(true))
    );
    assert_eq!(
        fx.http
            .delete(format!("{}/radarr/api/v3/exclusions/{excl_id}", fx.origin))
            .header("x-api-key", &fx.radarr_key)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    let (name, body) = next_event(&mut ws_movies).await;
    assert_eq!(
        (
            name.as_str(),
            &body["resource"]["id"],
            &body["resource"]["missingMovies"],
            &body["resource"]["movies"][0]["isExcluded"]
        ),
        ("collection", &json!(31), &json!(1), &json!(false))
    );

    // Adding and removing a collection member movie updates isExisting and missingMovies.
    c.execute(
        "INSERT INTO movies(id,metadata_id,path) VALUES(50,50,'/movies/HarborPart2')",
        (),
    )
    .await
    .unwrap();
    let col_add = collect_until(
        &mut ws_movies,
        &[
            "movie",
            "collection",
            "calendar",
            "wanted/missing",
            "wanted/cutoff",
        ],
    )
    .await;
    assert_eq!(col_add["collection"][0]["resource"]["missingMovies"], 0);
    assert_eq!(
        col_add["collection"][0]["resource"]["movies"][0]["isExisting"],
        true
    );
    c.execute("DELETE FROM movies WHERE id=50", ())
        .await
        .unwrap();
    let col_del = collect_until(
        &mut ws_movies,
        &[
            "movie",
            "collection",
            "calendar",
            "wanted/missing",
            "wanted/cutoff",
        ],
    )
    .await;
    assert_eq!(col_del["collection"][0]["resource"]["missingMovies"], 1);
    assert_eq!(
        col_del["collection"][0]["resource"]["movies"][0]["isExisting"],
        false
    );

    c.execute_batch(
        "BEGIN;
         DELETE FROM movie_collection_members WHERE collection_id=31;
         DELETE FROM movie_collections WHERE id=31;
         COMMIT;",
    )
    .await
    .unwrap();
    let (name, body) = next_event(&mut ws_movies).await;
    assert_eq!(
        (name.as_str(), &body["action"], &body["resource"]["id"]),
        ("collection", &json!("deleted"), &json!(31))
    );

    let _ = ws_tv.close(None).await;
    let _ = ws_movies.close(None).await;
}

#[tokio::test]
async fn signalr_broadcasts_commands_queue_tasks_calendar_wanted_and_health() {
    let fx = HubFixture::start(true).await;
    let c = fx.db.connect().await.unwrap();
    let dc_id = uuid::Uuid::new_v4().to_string();
    c.execute_batch(&format!(
        "INSERT INTO series(id,tvdb_id,title,path) VALUES(1,10001,'Harbor','/tv/Harbor');
         INSERT INTO movie_metadata(id,tmdb_id,title,year,status) VALUES(1,20001,'Harbor Film',2024,'released');
         INSERT INTO movies(id,metadata_id,path) VALUES(1,1,'/movies/HarborFilm');
         INSERT INTO providers(id,implementation,name,enabled,priority,revision,settings_version,endpoint)
           VALUES('{dc_id}','qbittorrent','Live Movie qBit',1,1,1,1,'http://127.0.0.1:8080');
         INSERT INTO provider_scopes(provider_id,implementation,media_type,category,recent_priority,older_priority,initial_state,content_layout,sequential_order,first_last_first,add_tags)
           VALUES('{dc_id}','qbittorrent','movies','radarr',0,0,'started','default',0,0,0);"
    ))
    .await
    .unwrap();

    let mut ws_tv = fx.open_key_hub("sonarr", &fx.sonarr_key).await;
    let mut ws_movies = fx.open_key_hub("radarr", &fx.radarr_key).await;

    // 1. Commands: V3 enqueue + live status transition (TV only).
    let cmd_resp = fx
        .http
        .post(format!("{}/sonarr/api/v3/command", fx.origin))
        .header("x-api-key", &fx.sonarr_key)
        .header("content-type", "application/json")
        .body(json!({"name":"Test"}).to_string())
        .send()
        .await
        .unwrap();
    assert_eq!(cmd_resp.status(), StatusCode::CREATED);
    let started: Value = serde_json::from_slice(&cmd_resp.bytes().await.unwrap()).unwrap();
    let cmd_id = started["id"].as_i64().unwrap();
    let (name, body) = next_event(&mut ws_tv).await;
    assert_eq!(
        (
            name.as_str(),
            &body["resource"]["id"],
            &body["resource"]["name"],
            &body["resource"]["status"]
        ),
        ("command", &json!(cmd_id), &json!("Test"), &json!("queued"))
    );
    assert_quiet(&mut ws_movies, "radarr after tv command").await;

    c.execute(
        "UPDATE diagnostic_commands SET status='running',started_at=100,due_at=104,progress=50 WHERE status='queued'",
        (),
    )
    .await
    .unwrap();
    let (name, body) = next_event(&mut ws_tv).await;
    assert_eq!(
        (name.as_str(), &body["resource"]["status"]),
        ("command", &json!("started"))
    );

    // 2. Multi-identity rescan fan-out: two selector-less batches + individual ID share one native rescan.
    let mut batch_ids = Vec::new();
    for _ in 0..2 {
        let resp = fx
            .http
            .post(format!("{}/sonarr/api/v3/command", fx.origin))
            .header("x-api-key", &fx.sonarr_key)
            .header("content-type", "application/json")
            .body(json!({"name":"RescanSeries"}).to_string())
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::CREATED);
        let accepted: Value = serde_json::from_slice(&resp.bytes().await.unwrap()).unwrap();
        let bid = accepted["id"].as_i64().unwrap();
        batch_ids.push(bid);
        let (name, body) = next_event(&mut ws_tv).await;
        assert_eq!(
            (name.as_str(), &body["resource"]["id"]),
            ("command", &json!(bid))
        );
    }
    // Reading /api/v3/command also exposes the underlying individual rescan command identity.
    let listed = v3_get(&fx, "/sonarr/api/v3/command", &fx.sonarr_key).await;
    let indiv_id = listed
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["name"] == "RescanSeries" && row["body"]["seriesId"] == 1)
        .expect("individual RescanSeries command")["id"]
        .as_i64()
        .unwrap();
    let expected_ids: BTreeSet<i64> = batch_ids
        .iter()
        .copied()
        .chain(std::iter::once(indiv_id))
        .collect();
    assert_eq!(expected_ids.len(), 3);

    c.execute(
        "UPDATE rescan_commands SET status='running',attempts=1,started_at=100 WHERE series_id=1",
        (),
    )
    .await
    .unwrap();
    let mut started_ids = BTreeSet::new();
    for _ in 0..expected_ids.len() {
        let (name, body) = next_event(&mut ws_tv).await;
        assert_eq!(
            (name.as_str(), &body["resource"]["status"]),
            ("command", &json!("started"))
        );
        started_ids.insert(body["resource"]["id"].as_i64().unwrap());
    }
    assert_eq!(started_ids, expected_ids);

    // 3. Queue + queue/details + queue/status + domain-scoped system/task (Movie only).
    let refresh_cmd_id = uuid::Uuid::new_v4().to_string();
    c.execute_batch(&format!(
        "BEGIN;
         INSERT INTO commands(id,name,provider_id,media_type,provider_revision,priority,status,attempts,next_attempt_at,created_at,started_at,completed_at,items_observed)
           VALUES('{refresh_cmd_id}','refresh_downloads','{dc_id}','movies',1,0,'queued',0,0,100,NULL,NULL,0);
         UPDATE commands SET status='running',attempts=1,started_at=100 WHERE id='{refresh_cmd_id}';
         UPDATE commands SET status='succeeded',completed_at=101,items_observed=1 WHERE id='{refresh_cmd_id}';
         INSERT INTO download_refresh_snapshots(provider_id,media_type,provider_revision,observed_at,command_id,items_json)
           VALUES('{dc_id}','movies',1,101,'{refresh_cmd_id}',
             json_array(json_object('domain','movies','name','Harbor.Film.2024.1080p','category','radarr',
               'hash',lower(hex(zeroblob(20))),'status','downloading','progress',0.5,'size_bytes',1000,
               'remaining_bytes',250,'download_bytes_per_second',50,'upload_bytes_per_second',0,
               'eta_seconds',5,'ratio',0,'completed',json('false'))));
         COMMIT;"
    ))
    .await
    .unwrap();
    let q_events = collect_until(
        &mut ws_movies,
        &["queue", "queue/details", "queue/status", "system/task"],
    )
    .await;
    assert_eq!(q_events["queue"][0]["action"], "sync");
    assert_eq!(q_events["queue/details"][0]["action"], "sync");
    assert_eq!(q_events["queue/status"][0]["action"], "updated");
    assert_eq!(q_events["queue/status"][0]["resource"]["totalCount"], 1);
    assert_eq!(q_events["system/task"][0]["action"], "sync");
    assert_quiet(&mut ws_tv, "sonarr after movie queue and task").await;

    // 4. Shared system/task schedule update notifies BOTH hubs.
    c.execute(
        "UPDATE maintenance_schedules SET next_run_at=999999 WHERE task='housekeeping'",
        (),
    )
    .await
    .unwrap();
    assert_eq!(next_event(&mut ws_tv).await.0, "system/task");
    assert_eq!(next_event(&mut ws_movies).await.0, "system/task");

    // 5. Calendar + Wanted (missing/cutoff) on both domains + assigned quality-profile edit.
    c.execute_batch(
        "BEGIN;
         INSERT INTO seasons(series_id,number) VALUES(1,1);
         INSERT INTO episodes(id,series_id,season,number,title,monitored) VALUES(11,1,1,1,'Pilot',1);
         COMMIT;",
    )
    .await
    .unwrap();
    let tv_sched = collect_until(
        &mut ws_tv,
        &["episode", "calendar", "wanted/missing", "wanted/cutoff"],
    )
    .await;
    assert_eq!(tv_sched["episode"][0]["resource"]["id"], 11);
    assert_quiet(&mut ws_movies, "radarr after tv episode").await;

    // Editing an unassigned quality profile does not trigger wanted/cutoff, while an assigned one does.
    let mut draft = v3_get(&fx, "/sonarr/api/v3/qualityprofile/schema", &fx.sonarr_key).await;
    draft["name"] = json!("Live Cutoff Profile");
    let group_idx = draft["items"]
        .as_array()
        .unwrap()
        .iter()
        .position(|item| item.get("id").is_some())
        .unwrap();
    draft["items"][group_idx]["allowed"] = json!(true);
    draft["cutoff"] = draft["items"][group_idx]["id"].clone();
    let create_prof = fx
        .http
        .post(format!("{}/sonarr/api/v3/qualityprofile", fx.origin))
        .header("x-api-key", &fx.sonarr_key)
        .header("content-type", "application/json")
        .body(draft.to_string())
        .send()
        .await
        .unwrap();
    assert_eq!(create_prof.status(), StatusCode::CREATED);
    let mut profile: Value = serde_json::from_slice(&create_prof.bytes().await.unwrap()).unwrap();
    let profile_id = profile["id"].as_i64().unwrap();
    profile["upgradeAllowed"] = json!(!profile["upgradeAllowed"].as_bool().unwrap());
    v3_put(
        &fx,
        &format!("/sonarr/api/v3/qualityprofile/{profile_id}"),
        &fx.sonarr_key,
        profile.clone(),
    )
    .await;
    assert_quiet(&mut ws_tv, "sonarr after unassigned profile edit").await;

    c.execute(
        "INSERT INTO library_settings(media_type,series_id,quality_profile_id,series_type,season_folder,use_scene_numbering,monitor_new_items)
         VALUES('tv',1,?,'standard',1,0,'all')",
        [profile_id],
    )
    .await
    .unwrap();
    let _ = collect_until(&mut ws_tv, &["wanted/missing", "wanted/cutoff"]).await;

    profile["upgradeAllowed"] = json!(!profile["upgradeAllowed"].as_bool().unwrap());
    v3_put(
        &fx,
        &format!("/sonarr/api/v3/qualityprofile/{profile_id}"),
        &fx.sonarr_key,
        profile,
    )
    .await;
    let (name, body) = next_event(&mut ws_tv).await;
    assert_eq!(
        (name.as_str(), &body["action"]),
        ("wanted/cutoff", &json!("sync"))
    );
    assert_quiet(&mut ws_movies, "radarr after tv profile cutoff edit").await;

    c.execute_batch(
        "BEGIN;
         INSERT INTO episode_files(id,series_id,path) VALUES(11,1,'/tv/Harbor/S01E01.mkv');
         UPDATE episodes SET episode_file_id=11 WHERE id=11;
         COMMIT;",
    )
    .await
    .unwrap();
    let _ = collect_until(&mut ws_tv, &["episodefile", "wanted/cutoff"]).await;

    // Real V3 file-editor quality update on TV updates file_metadata -> broadcasts episodefile + wanted/cutoff.
    let tv_file_put = fx
        .http
        .put(format!("{}/sonarr/api/v3/episodefile/11", fx.origin))
        .header("x-api-key", &fx.sonarr_key)
        .header("content-type", "application/json")
        .body(json!({"id":11,"quality":{"quality":{"id":4}}}).to_string())
        .send()
        .await
        .unwrap();
    assert_eq!(tv_file_put.status(), StatusCode::OK);
    let tv_q_edit = collect_until(&mut ws_tv, &["episodefile", "wanted/cutoff"]).await;
    assert_eq!(
        tv_q_edit["episodefile"][0]["resource"]["quality"]["quality"]["id"],
        4
    );
    assert_quiet(&mut ws_movies, "radarr after tv episodefile quality edit").await;

    c.execute(
        "INSERT INTO movie_files(id,movie_id,path) VALUES(21,1,'/movies/HarborFilm/Harbor.Film.mkv')",
        (),
    )
    .await
    .unwrap();
    let mv_sched = collect_until(
        &mut ws_movies,
        &["moviefile", "calendar", "wanted/missing", "wanted/cutoff"],
    )
    .await;
    assert_eq!(mv_sched["moviefile"][0]["resource"]["id"], 21);
    assert_quiet(&mut ws_tv, "sonarr after moviefile").await;

    // Real V3 file-editor quality update on Movie updates file_metadata -> broadcasts moviefile + wanted/cutoff.
    v3_put(
        &fx,
        "/radarr/api/v3/moviefile/21",
        &fx.radarr_key,
        json!({"id":21,"quality":{"quality":{"id":4}}}),
    )
    .await;
    let mv_q_edit = collect_until(&mut ws_movies, &["moviefile", "wanted/cutoff"]).await;
    assert_eq!(
        mv_q_edit["moviefile"][0]["resource"]["quality"]["quality"]["id"],
        4
    );
    assert_quiet(&mut ws_tv, "sonarr after moviefile quality edit").await;

    // 6. Health (TV-scoped update does not leak to Radarr).
    c.execute(
        "UPDATE health_checks SET severity=2,reason='fixture',message='TV check warning',wiki_url='https://example.invalid/health',observed_generation=generation,observed_epoch='11111111-1111-4111-8111-111111111111',checked_at=1
         WHERE scope='tv' AND check_key='completed_download_handling'",
        (),
    )
    .await
    .unwrap();
    let (name, body) = next_event(&mut ws_tv).await;
    assert_eq!((name.as_str(), &body["action"]), ("health", &json!("sync")));
    assert_quiet(&mut ws_movies, "radarr after tv health").await;

    let _ = ws_tv.close(None).await;
    let _ = ws_movies.close(None).await;
}
