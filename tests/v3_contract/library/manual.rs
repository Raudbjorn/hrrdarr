use super::*;

#[tokio::test]
async fn manual_preview_reprocesses_only_the_selected_paths_without_transferring_files()
-> Result<(), Error> {
    let dir = Sandbox(std::env::temp_dir().join(format!("v3-preview-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir(&dir.0)?;
    let db = Arc::new(Database::open_local(dir.0.join("db")).await?);
    db.connect().await?.execute_batch("
    INSERT INTO series(id,tvdb_id,title,path) VALUES(1,101,'Harbor','/tv/Harbor');
    INSERT INTO seasons(series_id,number) VALUES(1,1);
    INSERT INTO episodes(id,series_id,season,number,title) VALUES(2,1,1,2,'Pilot');
    INSERT INTO movie_metadata(id,tmdb_id,title,year) VALUES(7,101,'Harbor',1982),(8,102,'Harbor',2011);
    INSERT INTO movies(id,metadata_id,path) VALUES(1,7,'/movies/Harbor'),(2,8,'/movies/Harbor2');
    ").await?;
    let movies_db = db.clone();
    let router = Router::new()
        .nest("/sonarr", v3::router(db.clone(), MediaDomain::Tv))
        .nest("/radarr", v3::router(db, MediaDomain::Movies));
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let tv = format!("http://{}/sonarr/api/v3/manualimport", socket.local_addr()?);
    let movies = tv.replace("sonarr", "radarr");
    let _server = Listener(tokio::spawn(async move {
        axum::serve(socket, router).await.unwrap();
    }));
    let http = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(8))
        .build()?;
    let _guard = ROOT_FIXTURES.lock().await;
    for (endpoint, name, kind) in [
        (&tv, "Harbor.S01E02.1080p.WEB-DL.mkv", "series"),
        (&movies, "Harbor.1982.1080p.Bluray.mkv", "movie"),
    ] {
        let folder = dir.0.join(kind);
        std::fs::create_dir(&folder)?;
        let path = folder.join(name);
        std::fs::write(&path, b"unchanged")?;
        std::fs::write(folder.join("unknown.mkv"), b"unknown")?;
        let mut listing = reqwest::Url::parse(endpoint)?;
        listing
            .query_pairs_mut()
            .append_pair("folder", folder.to_str().unwrap());
        response(&http, &format!("{endpoint}?filterExistingFiles=true"), 400).await;
        let candidates = response(&http, listing.as_str(), 200).await;
        assert_eq!(candidates[0][kind]["id"], 1);
        assert_eq!(candidates[0]["size"], 9);
        assert_eq!(candidates[1]["rejections"][0]["type"], "permanent");
        // The same numeric owner ID must resolve to the folder on this mount only.
        let (table, selector) = if kind == "movie" {
            ("movies", "movieId")
        } else {
            ("series", "seriesId")
        };
        movies_db
            .connect()
            .await?
            .execute(
                &format!("UPDATE {table} SET path=? WHERE id=1"),
                [folder.to_str().unwrap()],
            )
            .await?;
        let owned = response(&http, &format!("{endpoint}?{selector}=1"), 200).await;
        assert_eq!(owned, json!([candidates[0]]));
        assert_eq!(
            write(http.post(endpoint), candidates.clone(), 200).await,
            candidates
        );
        let mut missed = listing.clone();
        missed.query_pairs_mut().append_pair(
            if kind == "movie" {
                "movieId"
            } else {
                "seriesId"
            },
            "99",
        );
        assert_eq!(
            response(&http, missed.as_str(), 200)
                .await
                .as_array()
                .unwrap()
                .len(),
            0
        );
        let chosen = if kind == "movie" {
            json!([{"path":candidates[1]["path"],"movie":{"id":1}}])
        } else {
            json!([{"path":candidates[1]["path"],"episodes":[{"id":2}]}])
        };
        let accepted = write(http.post(endpoint), chosen, 200).await;
        assert_eq!(accepted[0]["rejections"], json!([]));
        // A snapshot ID cannot silently select a second file, and a preview
        // cannot be promoted into an import by adding an execution option.
        write(
            http.post(endpoint),
            json!([{"id":candidates[1]["id"],"path":path}]),
            400,
        )
        .await;
        write(
            http.post(endpoint),
            json!([{"path":path,"importMode":"move"}]),
            400,
        )
        .await;
        let recheck = json!([{"id":candidates[0]["id"],"path":path}]);
        assert_eq!(
            write(http.post(endpoint), recheck.clone(), 200).await,
            json!([candidates[0]])
        );
        assert!(candidates[0].get("languages").is_some());
        assert_eq!(candidates[0]["customFormats"], json!([]));
        assert_eq!(candidates[0]["downloadId"], Value::Null);
        let corrected = write(
            http.post(endpoint),
            json!([{"id":candidates[0]["id"],"path":path,"quality":{"id":3},"releaseGroup":"FIXED"}]),
            200,
        )
        .await;
        assert_eq!(corrected[0]["quality"]["id"], 3);
        assert_eq!(corrected[0]["releaseGroup"], "FIXED");
        response(&http, &format!("{endpoint}?downloadId=not-a-folder"), 200).await;
        assert_eq!(std::fs::read(&path)?, b"unchanged");
        // A recursive preview can select both a parent and a child file without selecting siblings.
        let nested = folder.join("sub").join(name);
        std::fs::create_dir(folder.join("sub"))?;
        std::fs::write(&nested, b"nested")?;
        let all = response(&http, listing.as_str(), 200).await;
        let selected = all
            .as_array()
            .unwrap()
            .iter()
            .filter(|row| row["name"] == name)
            .map(|row| json!({"path":row["path"],"id":row["id"]}))
            .collect::<Vec<_>>();
        assert_eq!(selected.len(), 2);
        let batch = write(http.post(endpoint), json!(selected), 200).await;
        assert_eq!(batch.as_array().unwrap().len(), 2);
        for item in &selected {
            assert!(
                batch
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|r| r["path"] == item["path"] && r["id"] == item["id"])
            );
        }
        write(http.post(endpoint), json!([selected[0], selected[0]]), 400).await;
        std::fs::remove_file(nested)?;
        write(http.post(endpoint), json!(selected), 404).await;
        // Reprocessing must observe a disappeared file, even with its old preview ID.
        std::fs::remove_file(&path)?;
        write(http.post(endpoint), recheck, 404).await;

        // A download root holds far more than one release (#365).
        std::fs::remove_file(folder.join("unknown.mkv"))?;
        for n in 0..1000 {
            let release = folder.join(format!("job-{n}"));
            std::fs::create_dir(&release)?;
            std::fs::write(release.join(name), b"x")?;
        }
        let root = response(&http, listing.as_str(), 200).await;
        let root = root.as_array().unwrap();
        assert_eq!(root.len(), 1000);
        assert!(root.iter().all(|row| row[kind]["id"] == 1));
        std::fs::write(&path, b"one more")?;
        let refused = response(&http, listing.as_str(), 413).await;
        assert_eq!(
            refused["message"],
            "More than 1000 media files under this folder; choose a subfolder"
        );
    }
    let command = tv.replace("/api/v3/manualimport", "/api/v3/command");
    let folder = dir.0.join("series");
    let started = write(
        http.post(&command),
        json!({"name":"ManualImport","folder":folder,"sendUpdatesToClient":true}),
        201,
    )
    .await;
    assert_eq!(started["priority"], "high");
    assert_eq!(started["trigger"], "manual");
    assert!(started.get("duration").is_some());
    assert!(started.get("stateChangeTime").is_some());
    // Reasoning: selector-less RescanSeries admits a whole-library rescan batch (matching Sonarr
    // and RescanMovie) rather than returning 400.
    write(http.post(&command), json!({"name":"RescanSeries"}), 201).await;
    let movie_command = command.replace("sonarr", "radarr");
    let library = dir.0.join("library");
    std::fs::create_dir(&library)?;
    let library = library.to_str().unwrap().to_owned();
    movies_db
        .connect()
        .await?
        .execute("UPDATE movies SET path=? WHERE id=1", [library.as_str()])
        .await?;
    let source = dir.0.join("incoming.mkv");
    std::fs::write(&source, b"selected-import")?;
    // Reasoning: selected-file ManualImport queues durable manual_import_commands (supporting
    // multi-episode membership, cancellation, and avoiding blocking the 8s V3 HTTP boundary on
    // file transfers) and executes them on the command worker.
    let imported = write(
        http.post(&movie_command),
        json!({"name":"ManualImport","importMode":"copy","files":[{"path":source,"movieId":1}]}),
        201,
    )
    .await;
    assert_eq!(imported["status"], "queued");
    assert_eq!(imported["priority"], "high");
    let (_, refresh_client) = hrrdarr::providers::router_with_refresh(movies_db.clone(), None);
    let driver = hrrdarr::commands::start_driven(movies_db.clone(), refresh_client)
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
    let settled = response(
        &http,
        &format!("{movie_command}/{}", imported["id"].as_i64().unwrap()),
        200,
    )
    .await;
    assert_eq!(settled["status"], "completed");
    assert_eq!(
        std::fs::read(std::path::Path::new(&library).join("incoming.mkv"))?,
        b"selected-import"
    );
    assert_eq!(std::fs::read(&source)?, b"selected-import");
    write(
        http.post(&movie_command),
        json!({"name":"RescanMovie","sendUpdatesToClient":true}),
        201,
    )
    .await;
    for (name, code) in [
        ("Housekeeping", 201),
        ("ClearBlocklist", 201),
        ("ProcessMonitoredDownloads", 201),
        // Operator authorization precedes checker availability on a bare V3 router.
        ("ApplicationCheckUpdate", 403),
    ] {
        let reply = http
            .post(&command)
            .header("content-type", "application/json")
            .body(format!(r#"{{"name":"{name}"}}"#))
            .send()
            .await
            .unwrap();
        let status = reply.status().as_u16();
        let text = reply.text().await.unwrap();
        assert_eq!(status, code, "{name}: {text}");
    }
    let moved = http
        .post(&movie_command)
        .header("content-type", "application/json")
        .body(r#"{"name":"MoveMovie","movieId":1,"destinationPath":"/movies/Other/Harbor","sendUpdatesToClient":true}"#)
        .send()
        .await
        .unwrap();
    let moved_text = moved.text().await.unwrap();
    assert!(!moved_text.contains("Unsupported command"), "{moved_text}");
    Ok(())
}
