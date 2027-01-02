use super::*;

const URL: &str = "/api/v1/tv/scene-refresh/1";

async fn mappings(State(s): State<Arc<Remote>>, OriginalUri(uri): OriginalUri) -> Response {
    assert_eq!(uri, "/map/all?origin=tvdb&id=101");
    s.calls.lock().unwrap().push(uri.to_string());
    let mode = s.mode.load(Ordering::SeqCst);
    let mut rows = json!([
      {"tvdb":{"season":1,"episode":1,"absolute":1},"scene":{"season":3,"episode":9,"absolute":101}},
      {"tvdb":{"season":1,"episode":2,"absolute":2},"scene":{"season":3,"episode":10,"absolute":102}}
    ]);
    match mode {
        1 => return (StatusCode::SERVICE_UNAVAILABLE, "PRIVATE_METADATA_ERROR").into_response(),
        2 => rows[1]["scene"]["episode"] = json!(9),
        3 => rows[1]["scene"]["absolute"] = json!(101),
        4 => rows[1]["tvdb"]["episode"] = json!(1),
        5 => rows[1]["tvdb"]["episode"] = json!(8),
        6 => {
            rows.as_array_mut().unwrap().pop();
        }
        7 => rows[1]["scene"] = Value::Null,
        8 => {
            return axum::Json(
                json!({"result":"failure","data":rows,"message":"PRIVATE_METADATA_ERROR"}),
            )
            .into_response();
        }
        9 => rows[1]["scene"]["season"] = json!(-1),
        10 => {
            s.started.notify_one();
            s.release.acquire().await.unwrap().forget();
        }
        11 => rows[1]["scene"]["absolute"] = Value::Null,
        12 => rows[1]["tvdb"]["absolute"] = json!(100),
        13 => {
            return (
                StatusCode::TOO_MANY_REQUESTS,
                [("retry-after", "14400")],
                "PRIVATE_METADATA_ERROR",
            )
                .into_response();
        }
        14 => {
            rows[0]["scene"] = Value::Null;
            rows[1]["scene"] = Value::Null;
        }
        _ => {}
    }
    axum::Json(json!({"result":"success","data":rows})).into_response()
}

async fn get(base: &str) -> Value {
    let (code, value) = request(base, "GET", URL, Value::Null).await;
    assert_eq!(code, 200, "{value}");
    value
}

async fn put(base: &str, enabled: bool, revision: &Value, code: u16) -> Value {
    let (actual, value) = request(
        base,
        "PUT",
        URL,
        json!({"enabled":enabled,"revision":revision,"tvdb_id":101}),
    )
    .await;
    assert_eq!(actual, code, "{value}");
    value
}

async fn due(c: &libsql::Connection) {
    assert_eq!(
        c.execute(
            "UPDATE scene_refresh_schedules SET next_run_at=0 WHERE series_id=1",
            ()
        )
        .await
        .unwrap(),
        1
    );
}

#[tokio::test]
async fn scheduled_scene_refresh_accepts_unique_tv_prefixes_and_survives_restart() {
    let scratch = Scratch::new();
    let path = scratch.0.join("db");
    let state = Arc::new(Remote::default());
    let (endpoint, upstream) = serve(
        axum::Router::new()
            .route("/map/all", axum::routing::get(mappings))
            .fallback(remote)
            .with_state(state.clone()),
    )
    .await;
    let client = Arc::new(
        MetadataClient::with_origins(&format!("{endpoint}/"), &format!("{endpoint}/")).unwrap(),
    );
    let db = Arc::new(Database::open_local(&path).await.unwrap());
    let (base, server, refresh) = app(db.clone(), client.clone()).await;
    seed(&base, &scratch).await;
    let driver = Arc::new(
        commands::start_driven_with_metadata(db.clone(), refresh, client)
            .await
            .unwrap(),
    );
    defer_backup_and_health(&db).await;
    assert!(!driver.step().await.unwrap());
    // Supply the current revision so this conflict specifically tests the missing preference.
    let initial = get(&base).await;
    put(&base, true, &initial["revision"], 409).await;
    let c = db.connect().await.unwrap();
    c.execute_batch(
        "UPDATE library_settings SET use_scene_numbering=1 WHERE series_id=1;
        INSERT INTO episode_files(id,series_id,path) VALUES(2,1,'/tv/both.mkv');
        INSERT INTO episodes(id,series_id,season,number,title,monitored) VALUES(2,1,1,2,'Second',0);
        UPDATE episodes SET episode_file_id=2,absolute_episode_number=number,scene_season_number=2,
        scene_episode_number=number,unverified_scene_numbering=1;",
    )
    .await
    .unwrap();
    assert!(
        !driver.step().await.unwrap(),
        "scene settings alone never contact a new source"
    );
    // Two readers see the same disabled state. An old enable must not undo a later disable.
    let disabled = get(&base).await;
    assert_eq!(disabled["enabled"], false);
    assert!(disabled["revision"].is_string());
    put(&base, true, &Value::Null, 400).await;
    let active = put(&base, true, &disabled["revision"], 200).await;
    assert_eq!(active["interval_seconds"], 10800);
    assert_eq!(active["enabled"], true);
    put(&base, false, &disabled["revision"], 409).await;
    let stopped = put(&base, false, &active["revision"], 200).await;
    assert_eq!(stopped["enabled"], false);
    assert_eq!(stopped["next_run_at"], Value::Null);
    put(&base, true, &disabled["revision"], 409).await;
    assert!(!driver.step().await.unwrap());
    assert_eq!(get(&base).await, stopped);
    put(&base, true, &stopped["revision"], 200).await;
    let before = preserved_metadata(&db).await;
    // Failure to record progress must roll back the episode updates too.
    c.execute_batch("CREATE TRIGGER refuse_scene BEFORE UPDATE OF outcome ON scene_refresh_schedules WHEN NEW.outcome='succeeded'
       BEGIN SELECT RAISE(ABORT,'failed publication'); END;").await.unwrap();
    assert!(driver.step().await.is_err());
    assert_eq!(get(&base).await["outcome"], "storage_error");
    assert_eq!(preserved_metadata(&db).await, before);
    c.execute_batch("DROP TRIGGER refuse_scene;").await.unwrap();
    due(&c).await;
    assert!(driver.step().await.unwrap());
    let done = get(&base).await;
    assert_eq!(done["outcome"], "succeeded");
    assert_eq!(done["mapped"], 2);
    assert_eq!(
        done["next_run_at"].as_i64().unwrap() - done["completed_at"].as_i64().unwrap(),
        10800
    );
    assert!(!driver.step().await.unwrap());
    let changed = preserved_metadata(&db).await;
    assert_ne!(changed, before);
    // Unchanged schedules must validate all episodes without rewriting any.
    c.execute_batch(
        "CREATE TRIGGER no_scene_churn BEFORE UPDATE OF scene_episode_number ON episodes
        BEGIN SELECT RAISE(ABORT,'unnecessary episode write'); END;",
    )
    .await
    .unwrap();
    due(&c).await;
    assert!(driver.step().await.unwrap());
    let repeated = get(&base).await;
    assert_eq!(repeated["outcome"], "succeeded");
    assert_eq!(repeated["mapped"], 2);
    c.execute_batch("DROP TRIGGER no_scene_churn;")
        .await
        .unwrap();
    // Reasoning (#895): CoordinateIndex now preserves partial (`scene: null`, null
    // `scene.absolute`, unmatched trailing rows), shared (multi-TVDB -> single scene),
    // and duplicate-TVDB rows per-row instead of aborting the whole series as ambiguous
    // or unresolved. Failure/malformed/all-unmapped payloads still fail cleanly without
    // corrupting stored scene mappings.
    for (mode, expect, expected_mapped, preserves_changed) in [
        (1, "unavailable", 0, true),
        (2, "succeeded", 2, false),
        (3, "succeeded", 2, false),
        (4, "succeeded", 1, false),
        (5, "succeeded", 1, false),
        (6, "succeeded", 1, false),
        (7, "succeeded", 1, false),
        (8, "unresolved", 0, false),
        (9, "invalid_response", 0, false),
        (11, "succeeded", 2, false),
        (12, "succeeded", 1, false),
        (14, "unresolved", 0, false),
        // Restore canonical 2-row coordinates before mode 13 sets a 14400s lane cooldown.
        (0, "succeeded", 2, true),
        (13, "rate_limited", 0, true),
    ] {
        state.mode.store(mode, Ordering::SeqCst);
        due(&c).await;
        assert!(driver.step().await.unwrap());
        let outcome = get(&base).await;
        assert_eq!(outcome["outcome"], expect, "mode {mode}");
        if expect == "succeeded" {
            assert_eq!(outcome["mapped"], expected_mapped, "mode {mode}");
        }
        if mode == 13 {
            assert!(
                outcome["next_run_at"].as_i64().unwrap()
                    - outcome["completed_at"].as_i64().unwrap()
                    >= 14400
            );
        }
        if preserves_changed {
            assert_eq!(preserved_metadata(&db).await, changed, "mode {mode}");
        }
    }
    // Lose a claim as at process exit. Recovery must not alter either library.
    c.execute_batch("UPDATE scene_refresh_schedules SET running=1,next_run_at=0;")
        .await
        .unwrap();
    drop(c);
    drop(driver);
    stop(server).await;
    drop(db);
    let db = Arc::new(Database::open_local(&path).await.unwrap());
    let client = Arc::new(
        MetadataClient::with_origins(&format!("{endpoint}/"), &format!("{endpoint}/")).unwrap(),
    );
    let (base, server, refresh) = app(db.clone(), client.clone()).await;
    let driver = Arc::new(
        commands::start_driven_with_metadata(db.clone(), refresh, client)
            .await
            .unwrap(),
    );
    defer_backup_and_health(&db).await;
    assert_eq!(get(&base).await["outcome"], "interrupted");
    assert!(!driver.step().await.unwrap());
    assert_eq!(preserved_metadata(&db).await, changed);
    let c = db.connect().await.unwrap();
    let row=c.query("SELECT count(*) FROM episodes WHERE scene_season_number=3 AND scene_episode_number=number+8
         AND scene_absolute_episode_number=number+100 AND unverified_scene_numbering=0 AND episode_file_id=2",()).await.unwrap().next().await.unwrap().unwrap();
    assert_eq!(row.get::<i64>(0).unwrap(), 2);
    // libSQL rows retain the read snapshot. Release it before the next worker write.
    drop(row);
    assert_eq!(title(&db, "movies").await, "Movie 0");
    for change in ["disable", "preference", "identity"] {
        state.mode.store(10, Ordering::SeqCst);
        due(&c).await;
        let job = driver.clone();
        let task = tokio::spawn(async move { job.step().await.unwrap() });
        tokio::time::timeout(Duration::from_secs(8), state.started.notified())
            .await
            .unwrap();
        let running = get(&base).await;
        assert_eq!(running["running"], true);
        match change {
            "disable" => {
                put(&base, false, &running["revision"], 200).await;
            }
            "preference" => {
                c.execute_batch(
                    "UPDATE library_settings SET use_scene_numbering=0 WHERE series_id=1;
                 UPDATE library_settings SET use_scene_numbering=1 WHERE series_id=1;",
                )
                .await
                .unwrap();
            }
            _ => {
                c.execute_batch("UPDATE series SET tvdb_id=102;UPDATE series SET tvdb_id=101;")
                    .await
                    .unwrap();
            }
        };
        // Re-enable the same target. Even a successful prior response is now stale.
        let disabled = get(&base).await;
        assert_eq!(disabled["enabled"], false);
        put(&base, true, &disabled["revision"], 200).await;
        put(&base, false, &running["revision"], 409).await;
        state.release.add_permits(1);
        assert!(task.await.unwrap());
        assert_eq!(get(&base).await["outcome"], Value::Null);
        assert_eq!(preserved_metadata(&db).await, changed);
    }
    let revision = get(&base).await["revision"].clone();
    let stopped = put(&base, false, &revision, 200).await;
    // Reverting a preference or identity while disabled must still retire earlier forms.
    for change in [
        "UPDATE library_settings SET use_scene_numbering=0 WHERE series_id=1;
         UPDATE library_settings SET use_scene_numbering=1 WHERE series_id=1;",
        "UPDATE series SET tvdb_id=102; UPDATE series SET tvdb_id=101;",
    ] {
        let stale = get(&base).await;
        c.execute_batch(change).await.unwrap();
        put(&base, true, &stale["revision"], 409).await;
    }
    assert_ne!(get(&base).await["revision"], stopped["revision"]);
    assert!(!driver.step().await.unwrap());
    assert_eq!(preserved_metadata(&db).await, changed);
    stop(server).await;
    stop(upstream).await;
}
