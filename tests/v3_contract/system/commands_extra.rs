//! Contract tests for all expanded V3 command names (api.052/062) and V3 ManualImport execution
//! (api.074/086), DeleteSeriesFiles (cmd.009), folder moves, maintenance tasks, operator-gated
//! log/update commands, and whole-library selector-less Refresh/Rescan.
use super::commands::{clients_with_operator, installed, operator_headers};
use super::*;

async fn post_cmd(
    client: &reqwest::Client,
    url: &str,
    body: Value,
    extra: Option<&reqwest::header::HeaderMap>,
    expected: u16,
) -> Value {
    let mut req = client
        .post(url)
        .header("content-type", "application/json")
        .body(body.to_string());
    if let Some(headers) = extra {
        req = req.headers(headers.clone());
    }
    let reply = req.send().await.unwrap();
    let status = reply.status().as_u16();
    let text = reply.text().await.unwrap();
    assert_eq!(status, expected, "{url} {body}: {text}");
    serde_json::from_str(&text).unwrap_or_else(|_| panic!("non-JSON on {url}: {text}"))
}

#[tokio::test]
async fn expanded_v3_commands_dispatch_track_and_cancel_across_domains() -> Result<(), Error> {
    let scratch =
        Sandbox(std::env::temp_dir().join(format!("v3-cmd-extra-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir_all(&scratch.0)?;
    let path = scratch.0.join("instance.db");
    let db = Arc::new(Database::open_local(&path).await?);
    let c = db.connect().await?;
    c.execute_batch(
        "INSERT INTO series(id,tvdb_id,title,path) VALUES(7,701,'Signal','/tv/Signal'),(8,702,'Beacon','/tv/Beacon');
         INSERT INTO seasons(series_id,number,monitored) VALUES(7,1,1),(8,1,1);
         INSERT INTO episodes(id,series_id,season,number,title) VALUES(71,7,1,1,'Pilot'),(72,7,1,2,'Second');
         INSERT INTO library_settings(media_type,series_id,use_scene_numbering) VALUES('tv',7,1);
         INSERT OR REPLACE INTO scene_refresh_schedules(series_id,tvdb_id,next_run_at) VALUES(7,701,9999999999);
         INSERT INTO movie_metadata(id,tmdb_id,title) VALUES(81,801,'Film A'),(82,802,'Film B');
         INSERT INTO movies(id,metadata_id,path) VALUES(7,81,'/films/A'),(8,82,'/films/B');
         INSERT INTO system_events(scope,source,state,level,logged) VALUES('tv','metadata','succeeded','info',1),('movies','metadata','succeeded','info',1),('system','startup','starting','info',1);
         INSERT INTO system_versions(version,logged) VALUES('0.1.0',1);",
    )
    .await?;
    let (origin, mut server) = installed(db.clone()).await?;
    let password = uuid::Uuid::new_v4().to_string();
    let (http, _) = clients_with_operator(&scratch.0, &origin, &password).await?;

    let sonarr = format!("{origin}/sonarr/api/v3/command");
    let radarr = format!("{origin}/radarr/api/v3/command");

    // 1. Selector-less whole-library RefreshSeries (with null seriesId too) & RefreshMovie
    // follow the scheduled metadata pass (which starts immediately as `started`).
    let tv_refresh = post_cmd(
        &http[0],
        &sonarr,
        json!({"name":"RefreshSeries","seriesId":null}),
        None,
        201,
    )
    .await;
    assert_eq!(tv_refresh["name"], "RefreshSeries");
    assert_eq!(tv_refresh["commandName"], "Refresh Series");
    assert_eq!(tv_refresh["status"], "started");
    let tv_refresh_replay = post_cmd(
        &http[0],
        &sonarr,
        json!({"name":"RefreshSeries"}),
        None,
        201,
    )
    .await;
    assert_eq!(tv_refresh_replay["status"], "started");

    let mv_refresh = post_cmd(&http[1], &radarr, json!({"name":"RefreshMovie"}), None, 201).await;
    assert_eq!(mv_refresh["name"], "RefreshMovie");
    assert_eq!(mv_refresh["commandName"], "Refresh Movie");
    assert_eq!(mv_refresh["status"], "started");

    // 2. Selector-less whole-library RescanSeries & RescanMovie survive DB reopen without leaking private keys.
    let tv_rescan = post_cmd(&http[0], &sonarr, json!({"name":"RescanSeries"}), None, 201).await;
    assert_eq!(tv_rescan["name"], "RescanSeries");
    assert_eq!(tv_rescan["commandName"], "Rescan Series");
    assert_eq!(tv_rescan["status"], "queued");
    assert!(tv_rescan["body"].get("__rescanMembers").is_none());
    assert_eq!(
        c.query(
            "SELECT count(*) FROM rescan_commands WHERE media_type='tv' AND status='queued'",
            ()
        )
        .await?
        .next()
        .await?
        .unwrap()
        .get::<i64>(0)?,
        2
    );
    let mv_rescan = post_cmd(&http[1], &radarr, json!({"name":"RescanMovie"}), None, 201).await;
    assert_eq!(mv_rescan["name"], "RescanMovie");
    assert_eq!(mv_rescan["status"], "queued");
    assert!(mv_rescan["body"].get("__rescanMembers").is_none());
    assert_eq!(
        c.query(
            "SELECT count(*) FROM rescan_commands WHERE media_type='movies' AND status='queued'",
            ()
        )
        .await?
        .next()
        .await?
        .unwrap()
        .get::<i64>(0)?,
        2
    );

    // Reopen DB to verify whole-library rescan status & cancellation survive restart.
    drop(c);
    server.0.abort();
    let _ = (&mut server.0).await;
    drop(db);
    let db = Arc::new(Database::open_local(&path).await?);
    let c = db.connect().await?;
    let (origin, _server) = installed(db.clone()).await?;
    // Operator sessions are process-local; re-authenticate against the reopened server.
    let login = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(20))
        .build()?
        .post(format!("{origin}/api/v1/auth/login"))
        .header("origin", &origin)
        .header("content-type", "application/json")
        .body(json!({"username":"fixture","password":password}).to_string())
        .send()
        .await?
        .error_for_status()?;
    let operator = operator_headers(&origin, login).await?;
    let sonarr = format!("{origin}/sonarr/api/v3/command");
    let radarr = format!("{origin}/radarr/api/v3/command");

    for (idx, (url, rescan)) in [(&sonarr, &tv_rescan), (&radarr, &mv_rescan)]
        .into_iter()
        .enumerate()
    {
        let id = rescan["id"].as_i64().unwrap();
        let read = response(&http[idx], &format!("{url}/{id}"), 200).await;
        assert_eq!(read["status"], "queued");
        assert!(read["body"].get("__rescanMembers").is_none());
        assert_eq!(
            http[idx]
                .delete(format!("{url}/{id}"))
                .send()
                .await?
                .status(),
            200
        );
        let cancelled = response(&http[idx], &format!("{url}/{id}"), 200).await;
        assert_eq!(cancelled["status"], "cancelled");
    }

    // 3. ClearBlocklist, CleanUpRecycleBin, Housekeeping, MessagingCleanup, ResetQualityDefinitions.
    for (idx, url) in [(&sonarr), (&radarr)].into_iter().enumerate() {
        for (name, label) in [
            ("ClearBlocklist", "Clear Blocklist"),
            ("CleanUpRecycleBin", "Clean Up Recycle Bin"),
            ("Housekeeping", "Housekeeping"),
            ("MessagingCleanup", "Messaging Cleanup"),
        ] {
            let queued = post_cmd(&http[idx], url, json!({"name":name}), None, 201).await;
            assert_eq!(queued["name"], name);
            assert_eq!(queued["commandName"], label);
            assert_eq!(queued["status"], "queued");
            let id = queued["id"].as_i64().unwrap();
            // Re-posting joins active work without duplicating the native command row.
            let replay = post_cmd(&http[idx], url, json!({"name":name}), None, 201).await;
            assert_eq!(replay["status"], "queued");
            assert_eq!(
                http[idx]
                    .delete(format!("{url}/{id}"))
                    .send()
                    .await?
                    .status(),
                200
            );
            assert_eq!(
                response(&http[idx], &format!("{url}/{id}"), 200).await["status"],
                "cancelled"
            );
        }

        // ResetQualityDefinitions supports resetTitles and rejects conflicting resetTitles while queued.
        let reset = post_cmd(
            &http[idx],
            url,
            json!({"name":"ResetQualityDefinitions","resetTitles":true}),
            None,
            201,
        )
        .await;
        assert_eq!(reset["commandName"], "Reset Quality Definitions");
        assert_eq!(reset["status"], "queued");
        post_cmd(
            &http[idx],
            url,
            json!({"name":"ResetQualityDefinitions","resetTitles":false}),
            None,
            409,
        )
        .await;
        let rid = reset["id"].as_i64().unwrap();
        assert_eq!(
            http[idx]
                .delete(format!("{url}/{rid}"))
                .send()
                .await?
                .status(),
            200
        );
    }

    // 4. UpdateSceneMapping & DeleteSeriesFiles are TV-only (400 on Radarr).
    post_cmd(
        &http[1],
        &radarr,
        json!({"name":"UpdateSceneMapping"}),
        None,
        400,
    )
    .await;
    post_cmd(
        &http[1],
        &radarr,
        json!({"name":"DeleteSeriesFiles","seriesId":7}),
        None,
        400,
    )
    .await;

    let scene = post_cmd(
        &http[0],
        &sonarr,
        json!({"name":"UpdateSceneMapping"}),
        None,
        201,
    )
    .await;
    assert_eq!(scene["commandName"], "Update Scene Mapping");
    assert_eq!(scene["status"], "queued");
    assert_eq!(
        http[0]
            .delete(format!("{sonarr}/{}", scene["id"]))
            .send()
            .await?
            .status(),
        200
    );

    for selector in [
        json!({"name":"DeleteSeriesFiles","seriesIds":[]}),
        json!({"name":"DeleteSeriesFiles","seriesIds":[7,7]}),
        json!({"name":"DeleteSeriesFiles","seriesIds":[7],"seriesId":8}),
    ] {
        post_cmd(&http[0], &sonarr, selector, None, 400).await;
    }
    post_cmd(
        &http[0],
        &sonarr,
        json!({"name":"DeleteSeriesFiles","seriesIds":[7,999]}),
        None,
        404,
    )
    .await;
    assert_eq!(
        c.query("SELECT count(*) FROM series_file_delete_commands", ())
            .await?
            .next()
            .await?
            .unwrap()
            .get::<i64>(0)?,
        0
    );
    let del_files = post_cmd(
        &http[0],
        &sonarr,
        json!({"name":"DeleteSeriesFiles","seriesId":7}),
        None,
        201,
    )
    .await;
    assert_eq!(del_files["commandName"], "Delete Series Files");
    assert_eq!(del_files["status"], "queued");
    assert_eq!(
        c.query(
            "SELECT count(*) FROM series_file_delete_commands WHERE series_id=7 AND status='queued'",
            (),
        )
        .await?
        .next()
        .await?
        .unwrap()
        .get::<i64>(0)?,
        1
    );
    assert_eq!(
        http[0]
            .delete(format!("{sonarr}/{}", del_files["id"]))
            .send()
            .await?
            .status(),
        200
    );
    assert_eq!(
        response(&http[0], &format!("{sonarr}/{}", del_files["id"]), 200).await["status"],
        "cancelled"
    );

    let batch = post_cmd(
        &http[0],
        &sonarr,
        json!({"name":"DeleteSeriesFiles","seriesIds":[7,8]}),
        None,
        201,
    )
    .await;
    assert_eq!(batch["body"]["seriesIds"], json!([7, 8]));
    assert_eq!(
        http[0]
            .delete(format!("{sonarr}/{}", batch["id"]))
            .send()
            .await?
            .status(),
        200
    );
    assert_eq!(
        c.query(
            "SELECT count(DISTINCT series_id) FROM series_file_delete_commands WHERE status='cancelled' AND series_id IN (7,8)",
            (),
        )
        .await?
        .next()
        .await?
        .unwrap()
        .get::<i64>(0)?,
        2
    );

    for (client, url) in [(&http[0], &sonarr), (&http[1], &radarr)] {
        let refresh = post_cmd(
            client,
            url,
            json!({"name":"CheckForFinishedDownload"}),
            None,
            201,
        )
        .await;
        assert_eq!(refresh["name"], "CheckForFinishedDownload");
        assert_eq!(refresh["status"], "completed");
        assert_eq!(refresh["message"], "No download client is being followed");
    }

    // 5. Operator-gated commands: DeleteLogFiles, DeleteUpdateLogFiles, ApplicationUpdate.
    for cmd in [
        json!({"name":"ClearLog"}),
        json!({"name":"DeleteLogFiles"}),
        json!({"name":"DeleteUpdateLogFiles"}),
        json!({"name":"ApplicationUpdate"}),
    ] {
        post_cmd(&http[0], &sonarr, cmd, None, 403).await;
    }
    let cleared_logs = post_cmd(
        &http[0],
        &sonarr,
        json!({"name":"DeleteLogFiles"}),
        Some(&operator),
        201,
    )
    .await;
    assert_eq!(cleared_logs["status"], "completed");
    assert_eq!(cleared_logs["result"], "successful");
    assert_eq!(
        c.query(
            "SELECT count(*) FROM system_events WHERE logged=1 AND scope='tv'",
            ()
        )
        .await?
        .next()
        .await?
        .unwrap()
        .get::<i64>(0)?,
        0
    );
    // Movies events remain untouched by Sonarr's DeleteLogFiles.
    assert_eq!(
        c.query(
            "SELECT count(*) FROM system_events WHERE logged=1 AND scope='movies'",
            ()
        )
        .await?
        .next()
        .await?
        .unwrap()
        .get::<i64>(0)?,
        1
    );
    let cleared = post_cmd(
        &http[1],
        &radarr,
        json!({"name":"ClearLog"}),
        Some(&operator),
        201,
    )
    .await;
    assert_eq!(cleared["status"], "completed");
    assert_eq!(cleared["message"], "Cleared 1 log records");
    assert_eq!(
        c.query("SELECT logged FROM system_events WHERE scope='movies'", ())
            .await?
            .next()
            .await?
            .unwrap()
            .get::<i64>(0)?,
        0
    );
    let cleared_upd = post_cmd(
        &http[0],
        &sonarr,
        json!({"name":"DeleteUpdateLogFiles"}),
        Some(&operator),
        201,
    )
    .await;
    assert_eq!(cleared_upd["status"], "completed");
    assert_eq!(
        c.query("SELECT count(*) FROM system_versions WHERE logged=1", ())
            .await?
            .next()
            .await?
            .unwrap()
            .get::<i64>(0)?,
        0
    );
    post_cmd(
        &http[0],
        &sonarr,
        json!({"name":"ApplicationUpdate","version":"99.9.9"}),
        Some(&operator),
        409,
    )
    .await;
    let app_upd = post_cmd(
        &http[0],
        &sonarr,
        json!({"name":"ApplicationUpdate"}),
        Some(&operator),
        201,
    )
    .await;
    assert_eq!(app_upd["status"], "completed");
    assert!(
        app_upd["message"]
            .as_str()
            .unwrap()
            .contains("operator-managed")
    );
    Ok(())
}

#[tokio::test]
async fn v3_move_and_manual_import_commands_persist_and_execute() -> Result<(), Error> {
    let scratch =
        Sandbox(std::env::temp_dir().join(format!("v3-cmd-move-imp-{}", uuid::Uuid::new_v4())));
    let tv_root_a = scratch.0.join("tv-a");
    let tv_root_b = scratch.0.join("tv-b");
    let mv_root_a = scratch.0.join("mv-a");
    let mv_root_b = scratch.0.join("mv-b");
    let incoming = scratch.0.join("incoming");
    for dir in [
        tv_root_a.join("Show One"),
        tv_root_a.join("Show Two"),
        tv_root_b.clone(),
        mv_root_a.join("Film One"),
        mv_root_a.join("Film Two"),
        mv_root_b.clone(),
        incoming.clone(),
    ] {
        std::fs::create_dir_all(&dir)?;
    }
    let show1 = tv_root_a.join("Show One");
    let show2 = tv_root_a.join("Show Two");
    let film1 = mv_root_a.join("Film One");
    let film2 = mv_root_a.join("Film Two");
    let tv_src = incoming.join("Show.One.S01E01E02.720p.mkv");
    let mv_src = incoming.join("Film.One.2024.1080p.mkv");
    std::fs::write(&tv_src, b"multi-episode-video-payload")?;
    std::fs::write(&mv_src, b"movie-video-payload")?;

    let path = scratch.0.join("instance.db");
    let db = Arc::new(Database::open_local(&path).await?);
    let c = db.connect().await?;
    c.execute(
        "INSERT INTO root_folders(media_type,path) VALUES('tv',?),('tv',?),('movies',?),('movies',?)",
        libsql::params![
            tv_root_a.to_str().unwrap(),
            tv_root_b.to_str().unwrap(),
            mv_root_a.to_str().unwrap(),
            mv_root_b.to_str().unwrap()
        ],
    )
    .await?;
    c.execute(
        "INSERT INTO series(id,tvdb_id,title,path) VALUES(1,101,'Show One',?),(2,102,'Show Two',?)",
        libsql::params![show1.to_str().unwrap(), show2.to_str().unwrap()],
    )
    .await?;
    c.execute_batch(
        "INSERT INTO seasons(series_id,number,monitored) VALUES(1,1,1);
         INSERT INTO episodes(id,series_id,season,number,title) VALUES(11,1,1,1,'E1'),(12,1,1,2,'E2');
         INSERT INTO movie_metadata(id,tmdb_id,title,year) VALUES(10,201,'Film One',2024),(11,202,'Film Two',2025);",
    )
    .await?;
    c.execute(
        "INSERT INTO movies(id,metadata_id,path) VALUES(1,10,?),(2,11,?)",
        libsql::params![film1.to_str().unwrap(), film2.to_str().unwrap()],
    )
    .await?;

    let (origin, _server) = installed(db.clone()).await?;
    let password = uuid::Uuid::new_v4().to_string();
    let (http, _) = clients_with_operator(&scratch.0, &origin, &password).await?;
    let sonarr = format!("{origin}/sonarr/api/v3/command");
    let radarr = format!("{origin}/radarr/api/v3/command");

    // 1. MoveSeries + sourcePath mismatch conflict + cancel.
    post_cmd(
        &http[0],
        &sonarr,
        json!({
            "name":"MoveSeries",
            "seriesId":1,
            "sourcePath":"/wrong/path",
            "destinationPath": tv_root_b.join("Show One Moved").to_str().unwrap()
        }),
        None,
        409,
    )
    .await;
    let moved_tv = post_cmd(
        &http[0],
        &sonarr,
        json!({
            "name":"MoveSeries",
            "seriesId":1,
            "sourcePath": show1.to_str().unwrap(),
            "destinationPath": tv_root_b.join("Show One Moved").to_str().unwrap()
        }),
        None,
        201,
    )
    .await;
    assert_eq!(moved_tv["commandName"], "Move Series");
    assert_eq!(moved_tv["status"], "queued");
    assert_eq!(
        http[0]
            .delete(format!("{sonarr}/{}", moved_tv["id"]))
            .send()
            .await?
            .status(),
        200
    );
    assert_eq!(
        response(&http[0], &format!("{sonarr}/{}", moved_tv["id"]), 200).await["status"],
        "cancelled"
    );

    // 2. BulkMoveSeries & MoveMovie & BulkMoveMovie.
    let bulk_tv = post_cmd(
        &http[0],
        &sonarr,
        json!({
            "name":"BulkMoveSeries",
            "series":[{"seriesId":1},{"seriesId":2}],
            "destinationRootFolder": tv_root_b.to_str().unwrap()
        }),
        None,
        201,
    )
    .await;
    assert_eq!(bulk_tv["commandName"], "Bulk Move Series");
    assert_eq!(bulk_tv["status"], "queued");
    assert_eq!(
        http[0]
            .delete(format!("{sonarr}/{}", bulk_tv["id"]))
            .send()
            .await?
            .status(),
        200
    );

    let moved_mv = post_cmd(
        &http[1],
        &radarr,
        json!({
            "name":"MoveMovie",
            "movieId":1,
            "destinationRootFolder": mv_root_b.to_str().unwrap()
        }),
        None,
        201,
    )
    .await;
    assert_eq!(moved_mv["commandName"], "Move Movie");
    assert_eq!(moved_mv["status"], "queued");
    assert_eq!(
        http[1]
            .delete(format!("{radarr}/{}", moved_mv["id"]))
            .send()
            .await?
            .status(),
        200
    );

    let bulk_mv = post_cmd(
        &http[1],
        &radarr,
        json!({
            "name":"BulkMoveMovie",
            "movies":[{"movieId":1},{"movieId":2}],
            "destinationRootFolder": mv_root_b.to_str().unwrap()
        }),
        None,
        201,
    )
    .await;
    assert_eq!(bulk_mv["commandName"], "Bulk Move Movie");
    assert_eq!(bulk_mv["status"], "queued");
    assert_eq!(
        http[1]
            .delete(format!("{radarr}/{}", bulk_mv["id"]))
            .send()
            .await?
            .status(),
        200
    );

    // 3. ManualImport (TV multi-episode -> operation_episodes + Movies -> manual_import_commands + real worker tick).
    let mut listing = reqwest::Url::parse(&format!("{origin}/sonarr/api/v3/manualimport"))?;
    listing
        .query_pairs_mut()
        .append_pair("folder", incoming.to_str().unwrap());
    let preview = http[0].get(listing).send().await?.error_for_status()?;
    let candidates: Vec<Value> = serde_json::from_str(&preview.text().await?)?;
    let selected = candidates
        .iter()
        .find(|file| file["path"] == json!(tv_src))
        .unwrap();
    assert_eq!(selected["series"]["id"], 1);
    let tv_import = post_cmd(
        &http[0],
        &sonarr,
        json!({
            "name":"ManualImport",
            "importMode":"copy",
            "files":[{
                "path": selected["path"],
                "seriesId": selected["series"]["id"],
                "episodeIds": [11, 12],
                "quality": {"quality": {"id": 4}},
                "languages": [{"id": 1}]
            }]
        }),
        None,
        201,
    )
    .await;
    assert_eq!(tv_import["commandName"], "Manual Import");
    assert_eq!(tv_import["status"], "queued");
    assert_eq!(
        c.query("SELECT count(*) FROM operation_episodes", ())
            .await?
            .next()
            .await?
            .unwrap()
            .get::<i64>(0)?,
        2
    );

    let mv_import = post_cmd(
        &http[1],
        &radarr,
        json!({
            "name":"ManualImport",
            "importMode":"copy",
            "files":[{
                "path": mv_src.to_str().unwrap(),
                "movieId": 1,
                "quality": {"quality": {"id": 7}},
                "languages": [{"id": 1}]
            }]
        }),
        None,
        201,
    )
    .await;
    assert_eq!(mv_import["commandName"], "Manual Import");
    assert_eq!(mv_import["status"], "queued");

    // Step the manual-import worker so both V3 ManualImport commands actually settle on disk & DB.
    let (_, refresh_client) = hrrdarr::providers::router_with_refresh(db.clone(), None);
    let driver = hrrdarr::commands::start_driven(db.clone(), refresh_client)
        .await
        .map_err(|e| format!("worker start: {e:?}"))?;
    for _ in 0..8 {
        if !driver
            .step()
            .await
            .map_err(|e| format!("worker step: {e:?}"))?
        {
            break;
        }
    }
    let tv_done = response(&http[0], &format!("{sonarr}/{}", tv_import["id"]), 200).await;
    let mv_done = response(&http[1], &format!("{radarr}/{}", mv_import["id"]), 200).await;
    assert_eq!(tv_done["status"], "completed");
    assert_eq!(mv_done["status"], "completed");
    assert!(show1.join("Show.One.S01E01E02.720p.mkv").exists());
    assert!(film1.join("Film.One.2024.1080p.mkv").exists());
    Ok(())
}
