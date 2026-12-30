use super::*;

async fn drain_to(db: &Database, driver: &commands::Driver, sql: &str) {
    for _ in 0..90 {
        if count(db, sql).await == 2 {
            return;
        }
        if !driver.step().await.unwrap() {
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    }
    assert_eq!(count(db, sql).await, 2, "{sql}");
}

async fn refresh(base: &str, sab: &Value, driver: &commands::Driver) {
    for media in ["tv", "movies"] {
        let (code, job) = request(
            base,
            "POST",
            "/api/v1/commands",
            json!({
                "name":"refresh_downloads","target":{"provider_id":sab["id"],"media_type":media},
                "provider_revision":sab["revision"],"priority":"high"
            }),
        )
        .await;
        assert_eq!(code, 202, "{job}");
        let path = format!("/api/v1/commands/{}", job["id"].as_str().unwrap());
        let mut done = false;
        for _ in 0..15 {
            assert!(driver.step().await.unwrap());
            let (code, result) = request(base, "GET", &path, Value::Null).await;
            assert_eq!(code, 200);
            if result["status"] == "succeeded" {
                done = true;
                break;
            }
        }
        assert!(done, "{media} refresh never succeeded");
    }
}

async fn submitted(fail: bool) -> (App, commands::Driver) {
    let label = if fail {
        "failed-first"
    } else {
        "completed-first"
    };
    submitted_from(app(label).await, fail).await
}
async fn submitted_from(app: App, fail: bool) -> (App, commands::Driver) {
    app.state.fail_original.store(fail, Ordering::SeqCst);
    let driver = commands::start_driven_with_metadata(
        app.db.clone(),
        app.client.clone(),
        app.metadata.clone(),
    )
    .await
    .unwrap();
    // Explicitly drive each refresh, so a wall-clock poll cannot change the interleaving.
    app.db
        .connect()
        .await
        .unwrap()
        .execute(
            "UPDATE download_refresh_schedules SET next_run_at=unixepoch()+86400",
            (),
        )
        .await
        .unwrap();
    for media in ["tv", "movies"] {
        let (code, value) = enqueue(&app.base, target(&app.indexer, &app.sab, media)).await;
        assert_eq!(code, 202, "{value}");
    }
    drain_to(
        &app.db,
        &driver,
        "SELECT count(*) FROM rss_candidates WHERE status='observed'",
    )
    .await;
    for media in ["tv", "movies"] {
        assert_eq!(
            app.state
                .adds
                .lock()
                .unwrap()
                .iter()
                .filter(|job| job["cat"] == media)
                .count(),
            1
        );
    }
    (app, driver)
}

fn history_status(state: &Remote, status: &str) {
    let mut history = state.history.lock().unwrap();
    assert_eq!(history.len(), 2);
    for item in history.iter_mut() {
        item["status"] = json!(status);
    }
}

async fn assert_queue(base: &str, sab: &Value, status: &str) {
    for media in ["tv", "movies"] {
        let (code, queue) = request(
            base,
            "GET",
            &format!(
                "/api/v1/queue?provider_id={}&media_type={media}",
                sab["id"].as_str().unwrap()
            ),
            Value::Null,
        )
        .await;
        assert_eq!(code, 200);
        assert_eq!(queue["items"].as_array().unwrap().len(), 1);
        let download = &queue["items"][0]["download"];
        assert_eq!(download["category"], media);
        assert_eq!(download["status"], status);
    }
}

#[tokio::test]
async fn failed_receipts_cannot_reenter_processing_after_later_completion() {
    let (app, driver) = submitted(true).await;
    refresh(&app.base, &app.sab, &driver).await;
    assert_queue(&app.base, &app.sab, "failed").await;
    assert_eq!(
        count(&app.db, "SELECT count(*) FROM download_failures").await,
        2
    );
    drop(driver);
    // A later snapshot can change the visible queue without authorizing an
    // automatic import for an already failed receipt.
    history_status(&app.state, "Completed");
    let driver = commands::start_driven_with_metadata(
        app.db.clone(),
        app.client.clone(),
        app.metadata.clone(),
    )
    .await
    .unwrap();
    refresh(&app.base, &app.sab, &driver).await;
    assert_queue(&app.base, &app.sab, "completed").await;
    assert_eq!(
        count(&app.db, "SELECT count(*) FROM download_processing").await,
        0
    );
    assert_eq!(
        count(&app.db, "SELECT count(*) FROM import_history").await,
        0
    );
    assert_eq!(
        count(&app.db, "SELECT count(*) FROM download_failures").await,
        2
    );
    assert_eq!(app.state.adds.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn published_imports_survive_process_death_and_a_later_failed_snapshot() {
    let (app, driver) = submitted(false).await;
    refresh(&app.base, &app.sab, &driver).await;
    assert_queue(&app.base, &app.sab, "completed").await;
    assert_eq!(
        count(
            &app.db,
            "SELECT count(*) FROM download_processing WHERE status='queued'"
        )
        .await,
        2
    );
    app.db
        .connect()
        .await
        .unwrap()
        .execute_batch(
            "CREATE TRIGGER hold_publication BEFORE INSERT ON import_history
         BEGIN SELECT RAISE(ABORT,'injected post-publication database failure'); END;",
        )
        .await
        .unwrap();
    drop(driver);
    let App {
        _scratch: scratch,
        db,
        client,
        metadata,
        sab,
        roots,
        state,
        _servers: (_peer, mut api),
        ..
    } = app;
    let path = scratch.0.join("db");
    api.0.abort();
    let _ = (&mut api.0).await;
    drop(client);
    tokio::time::timeout(Duration::from_secs(8), async {
        while Arc::strong_count(&db) > 1 {
            tokio::time::sleep(Duration::from_millis(25)).await
        }
    })
    .await
    .unwrap();
    drop(db);
    let origin = state.origin.lock().unwrap().clone();
    let mut child = worker_interrupt::start(&path, &origin, true);
    tokio::time::timeout(Duration::from_secs(90), async {
        while !path.with_extension("published").exists() {
            assert!(
                child.try_wait().unwrap().is_none(),
                "publication child exited early"
            );
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap();
    // Reasoning: 0257 seeds TV season_folder_format='Season {season}' (#648), so default TV
    // imports land under Season 1 while movies stay directly under the movie root.
    let verify_bytes = || {
        for (i, root) in roots.iter().enumerate() {
            let name = title(i == 0);
            let file = format!("{name}.mkv");
            let path = if i == 0 {
                root.join("Season 1").join(&file)
            } else {
                root.join(&file)
            };
            let bytes = std::fs::read(path).unwrap();
            assert_eq!(bytes.len(), FILE_BYTES, "{name}");
            assert!(bytes.iter().all(|b| *b == i as u8 + 1), "{name}");
        }
    };
    verify_bytes();
    worker_interrupt::kill_owner(child, &path).await;
    let db = Arc::new(Database::open_local(&path).await.unwrap());
    let key = Arc::new(providers::CredentialKey::from_hex(&"22".repeat(32)).unwrap());
    let (router, client) = providers::router_with_refresh(db.clone(), Some(key));
    let (base, _api) = serve(router.merge(commands::router(db.clone()))).await;
    let c = db.connect().await.unwrap();
    c.execute_batch("DROP TRIGGER hold_publication")
        .await
        .unwrap();
    let capture = || async {
        let (code, rows) = request(&base, "GET", "/api/v1/download-processing", Value::Null).await;
        assert_eq!(code, 200, "{rows}");
        assert_eq!(rows["items"].as_array().unwrap().len(), 2);
        rows["items"].as_array().unwrap().clone()
    };
    let parked = capture().await;
    for item in &parked {
        assert_eq!(item["import_phase"], "published");
        assert_eq!(item["error_code"], "import_failed");
        assert!(item["operation_id"].is_string());
    }
    // The journal now owns both receipts. A failed refresh must neither
    // discard published files nor enqueue replacement downloads.
    history_status(&state, "Failed");
    let driver = commands::start_driven_with_metadata(db.clone(), client, metadata)
        .await
        .unwrap();
    refresh(&base, &sab, &driver).await;
    assert_queue(&base, &sab, "failed").await;
    assert_eq!(
        count(&db, "SELECT count(*) FROM download_failures").await,
        0
    );
    assert_eq!(count(&db, "SELECT count(*) FROM import_history").await, 0);
    assert_eq!(count(&db, "SELECT count(*) FROM episode_files").await, 0);
    assert_eq!(count(&db, "SELECT count(*) FROM movie_files").await, 0);
    verify_bytes();
    for item in &parked {
        let (code, v) = request(
            &base,
            "POST",
            "/api/v1/download-processing",
            json!({
                "provider_id":sab["id"],"provider_revision":sab["revision"],
                "media_type":item["target"]["media_type"],"receipt_ids":[item["receipt_id"]]
            }),
        )
        .await;
        assert_eq!(code, 202, "{v}");
    }
    drain_to(
        &db,
        &driver,
        "SELECT count(*) FROM download_processing WHERE status='imported'",
    )
    .await;
    refresh(&base, &sab, &driver).await;
    assert_eq!(
        count(&db, "SELECT count(*) FROM download_failures").await,
        0
    );
    assert_eq!(count(&db, "SELECT count(*) FROM import_history").await, 2);
    assert_eq!(
        count(
            &db,
            "SELECT count(*) FROM episodes e JOIN import_history h
             ON h.episode_id=e.id AND h.episode_file_id=e.episode_file_id WHERE e.id=1"
        )
        .await,
        1
    );
    assert_eq!(
        count(
            &db,
            "SELECT count(*) FROM movie_files m JOIN import_history h
             ON h.movie_id=m.movie_id AND h.movie_file_id=m.id WHERE m.movie_id=1"
        )
        .await,
        1
    );
    for done in capture().await {
        assert!(parked.iter().any(|p| p["receipt_id"] == done["receipt_id"]
            && p["operation_id"] == done["operation_id"]
            && p["target"] == done["target"]));
    }
    assert_eq!(state.adds.lock().unwrap().len(), 2);
    verify_bytes();
}

#[tokio::test]
async fn one_refresh_records_failures_before_admitting_completions_in_both_domains() {
    let (app, driver) = submitted(true).await;
    // Advance only the peer. The worker has not observed either history yet.
    let finish = |media: &str| {
        let query = HashMap::from([
            ("mode".into(), "queue".into()),
            ("apikey".into(), KEY.into()),
            ("cat".into(), media.into()),
        ]);
        assert_eq!(sabnzbd(&app.state, &query).status(), 200);
    };
    for media in ["tv", "movies"] {
        finish(media);
    }
    // Each original still owns its target until the worker observes its failure.
    let tv = app._scratch.0.join("beacon-tv");
    let movie = app._scratch.0.join("beacon-movie");
    for (route, input) in [
        (
            "/api/v1/tv/series/lookup",
            json!({"tvdb_id":102,"path":tv,"settings":{"quality_profile_id":1,"series_type":"standard","use_scene_numbering":false,"monitored":true}}),
        ),
        (
            "/api/v1/movies/lookup",
            json!({"tmdb_id":202,"path":movie,"settings":{"quality_profile_id":2,"minimum_availability":"released","monitored":true}}),
        ),
    ] {
        std::fs::create_dir(input["path"].as_str().unwrap()).unwrap();
        let (status, body) = request(&app.base, "POST", route, input).await;
        assert_eq!(status, 201, "{body}");
        assert_eq!(body["id"], 2);
    }
    app.state.mixed_history.store(true, Ordering::SeqCst);
    for media in ["tv", "movies"] {
        let (status, body) = enqueue(&app.base, target(&app.indexer, &app.sab, media)).await;
        assert_eq!(status, 202, "{body}");
    }
    drain_to(
        &app.db,
        &driver,
        "SELECT count(*) FROM rss_candidates WHERE status='observed' AND title LIKE '%.ALT'",
    )
    .await;
    for media in ["tv", "movies"] {
        finish(media);
    }
    {
        let mut history = app.state.history.lock().unwrap();
        assert_eq!(history.len(), 4);
        // Reverse just one category so display order cannot determine processing order.
        history.swap(1, 3);
    }
    assert_eq!(
        count(&app.db, "SELECT count(*) FROM download_failures").await,
        0
    );
    // Guard the exact ordering inside the transaction, not only its final state.
    app.db
        .connect()
        .await
        .unwrap()
        .execute_batch(
            "CREATE TRIGGER require_prior_failure BEFORE INSERT ON download_processing
         WHEN NOT EXISTS (SELECT 1 FROM download_failures f
             JOIN rss_candidates missed ON missed.id=f.candidate_id
             JOIN rss_candidates ready ON ready.id=NEW.candidate_id
             WHERE missed.media_type=ready.media_type AND missed.client_id=ready.client_id)
         BEGIN SELECT RAISE(ABORT,'completion preceded failure'); END;",
        )
        .await
        .unwrap();
    refresh(&app.base, &app.sab, &driver).await;
    drain_to(
        &app.db,
        &driver,
        "SELECT count(*) FROM download_processing WHERE status='imported'",
    )
    .await;
    refresh(&app.base, &app.sab, &driver).await;
    assert_eq!(
        count(&app.db, "SELECT count(*) FROM download_failures").await,
        2
    );
    assert_eq!(
        count(&app.db, "SELECT count(*) FROM import_history").await,
        2
    );
    assert_eq!(app.state.adds.lock().unwrap().len(), 4);
    // Reasoning: 0257 seeds TV season_folder_format='Season {season}' (#648), so default TV
    // imports land under Season 1 while movies stay directly under the movie root.
    for (i, root) in app.roots.iter().enumerate() {
        let name = title(i == 0);
        let original = format!("{name}.mkv");
        assert!(!root.join(&original).exists());
        if i == 0 {
            assert!(!root.join("Season 1").join(&original).exists());
        }
        let alt = format!("{}.ALT.mkv", name.replace("Harbor", "Beacon"));
        let ready = if i == 0 {
            tv.join("Season 1").join(alt)
        } else {
            movie.join(alt)
        };
        let bytes = std::fs::read(ready).unwrap();
        assert_eq!(bytes.len(), FILE_BYTES);
        assert!(bytes.iter().all(|b| *b == i as u8 + 1));
    }
}

/// #434: a SABnzbd job folder with two episodes. The movie with the same native ID is unaffected.
#[tokio::test]
async fn a_usenet_pack_imports_every_episode_and_leaves_the_same_numbered_movie_alone() {
    let app = app("pack").await;
    app.state.season_pack.store(true, Ordering::SeqCst);
    app.db
        .connect()
        .await
        .unwrap()
        .execute(
            "INSERT INTO episodes(id,series_id,season,number,title,runtime,air_date_utc) VALUES(2,1,1,2,'Next',45,'2020-01-08 00:00:00')",
            (),
        )
        .await
        .unwrap();
    let (app, driver) = submitted_from(app, false).await;
    for media in ["tv", "movies"] {
        let query = HashMap::from([
            ("mode".into(), "queue".into()),
            ("apikey".into(), KEY.into()),
            ("cat".into(), media.into()),
        ]);
        assert_eq!(sabnzbd(&app.state, &query).status(), 200);
    }
    // The client names the folder after the job, whose name carries hrrdarr's marker.
    let mut folder = String::new();
    for item in app.state.history.lock().unwrap().iter_mut() {
        if item["category"] == "tv" {
            folder = item["name"].as_str().unwrap().to_owned();
            item["storage"] = json!(format!("/remote/tv/{folder}"));
        }
    }
    assert!(!folder.is_empty());
    let job = app.state.local_roots.lock().unwrap()["tv"]
        .join("tv")
        .join(folder);
    std::fs::create_dir_all(&job).unwrap();
    // A folder scan rejects an MKV whose runtime it cannot measure as a possible sample; FLV is exempt.
    for number in [1u8, 2] {
        let name = format!("Harbor.S01E0{number}.1080p.WEB-DL.flv");
        std::fs::write(job.join(name), vec![number + 10; FILE_BYTES]).unwrap();
    }
    refresh(&app.base, &app.sab, &driver).await;
    drain_to(
        &app.db,
        &driver,
        "SELECT count(*) FROM download_processing WHERE status='imported'",
    )
    .await;
    // Reasoning: 0257 seeds TV season_folder_format='Season {season}' (#648).
    for number in [1u8, 2] {
        let name = format!("Harbor.S01E0{number}.1080p.WEB-DL.flv");
        let bytes = std::fs::read(app.roots[0].join("Season 1").join(name)).unwrap();
        assert!(bytes.iter().all(|b| *b == number + 10));
    }
    let movie = std::fs::read(app.roots[1].join(format!("{}.mkv", title(false)))).unwrap();
    assert!(movie.iter().all(|b| *b == 2));
    for (sql, expected) in [
        ("SELECT count(DISTINCT episode_file_id) FROM episodes", 2),
        ("SELECT count(*) FROM movie_files", 1),
        ("SELECT count(*) FROM import_history", 3),
    ] {
        assert_eq!(count(&app.db, sql).await, expected, "{sql}");
    }
}
