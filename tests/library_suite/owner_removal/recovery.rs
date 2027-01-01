use super::*;

/// 1. Deleting a series or movie preserves ALL import_history, operation_episodes,
///    import_history_episodes, rss_candidates, rss_candidate_episodes, and download_failures rows,
///    resets import_list_items provenance, records completed library_removals, and leaves FK checks clean.
#[tokio::test]
async fn owner_delete_preserves_history_operation_episodes_receipts_and_failures() {
    let scratch = Scratch::new("history");
    let tv_root = scratch.0.join("tv");
    let movie_root = scratch.0.join("movies");
    let show_dir = tv_root.join("Harbor");
    let film_dir = movie_root.join("Harbor (2024)");
    std::fs::create_dir_all(&show_dir).unwrap();
    std::fs::create_dir_all(&film_dir).unwrap();
    let tv_file = show_dir.join("Harbor.S01E01E02.mkv");
    let movie_file = film_dir.join("Harbor.2024.mkv");
    std::fs::write(&tv_file, b"tv-pack-bytes").unwrap();
    std::fs::write(&movie_file, b"movie-bytes").unwrap();

    let db = Arc::new(Database::open_local(scratch.db_path()).await.unwrap());
    let c = db.connect().await.unwrap();
    c.execute_batch(&format!(
        "INSERT INTO root_folders(media_type,path) VALUES('tv','{}'),('movies','{}');
         INSERT INTO series(id,tvdb_id,title,year,path) VALUES(1,5050,'Harbor',2024,'{}');
         INSERT INTO seasons(series_id,number) VALUES(1,1);
         INSERT INTO episode_files(id,series_id,path) VALUES(10,1,'{}');
         INSERT INTO episodes(id,series_id,season,number,title,episode_file_id)
           VALUES(11,1,1,1,'One',10),(12,1,1,2,'Two',10);
         INSERT INTO movie_metadata(id,tmdb_id,title,year) VALUES(1,6060,'Harbor',2024);
         INSERT INTO movies(id,metadata_id,path) VALUES(1,1,'{}');
         INSERT INTO movie_files(id,movie_id,path) VALUES(20,1,'{}');
         INSERT INTO import_lists(id,media_type,implementation,name,enabled,series_type,season_folder,minimum_availability,settings_json,created_at,updated_at)
           VALUES('33333333-3333-4333-8333-333333333333','tv','trakt_popular','TV List',1,'standard',1,NULL,'{{}}',1,1),
                 ('44444444-4444-4444-8444-444444444444','movies','tmdb_popular','Movie List',1,NULL,NULL,'released','{{}}',1,1);
         INSERT INTO import_list_items(list_id,key,seq,tvdb_id,title,year,state,library_id,updated_at)
           VALUES('33333333-3333-4333-8333-333333333333','tvdb:5050',0,5050,'Harbor',2024,'added',1,1);
         INSERT INTO import_list_items(list_id,key,seq,tmdb_id,title,year,state,library_id,updated_at)
           VALUES('44444444-4444-4444-8444-444444444444','tmdb:6060',0,6060,'Harbor',2024,'added',1,1);",
        tv_root.display(),
        movie_root.display(),
        show_dir.display(),
        tv_file.display(),
        film_dir.display(),
        movie_file.display(),
    ))
    .await
    .unwrap();
    seed_history_and_receipts_for_tv(&c, 1, (11, 12), 10, &tv_file).await;
    seed_history_and_receipts_for_movie(&c, 1, 20, &movie_file).await;

    let app = App::start(db.clone()).await;
    let (tv_status, tv_body) = app
        .delete("/sonarr/api/v3/series/1?deleteFiles=false")
        .await;
    assert_eq!(tv_status, 200, "{tv_body}");
    let (mv_status, mv_body) = app.delete("/radarr/api/v3/movie/1?deleteFiles=false").await;
    assert_eq!(mv_status, 200, "{mv_body}");

    // Owners and live file links are gone.
    assert_eq!(scalar(&c, "SELECT count(*) FROM series").await, 0);
    assert_eq!(scalar(&c, "SELECT count(*) FROM episodes").await, 0);
    assert_eq!(scalar(&c, "SELECT count(*) FROM episode_files").await, 0);
    assert_eq!(scalar(&c, "SELECT count(*) FROM movies").await, 0);
    assert_eq!(scalar(&c, "SELECT count(*) FROM movie_files").await, 0);

    // ALL history, multi-episode operation_episodes, receipts, and failures survive intact!
    assert_eq!(scalar(&c, "SELECT count(*) FROM operations").await, 2);
    assert_eq!(
        scalar(&c, "SELECT count(*) FROM operation_episodes").await,
        2
    );
    assert_eq!(scalar(&c, "SELECT count(*) FROM import_history").await, 2);
    assert_eq!(
        scalar(&c, "SELECT count(*) FROM import_history_episodes").await,
        2
    );
    assert_eq!(scalar(&c, "SELECT count(*) FROM rss_candidates").await, 2);
    assert_eq!(
        scalar(&c, "SELECT count(*) FROM rss_candidate_episodes").await,
        2
    );
    assert_eq!(
        scalar(&c, "SELECT count(*) FROM download_failures").await,
        2
    );
    // Download failures are unblocked (allowed_at set) while their failure record stays.
    assert_eq!(
        scalar(
            &c,
            "SELECT count(*) FROM download_failures WHERE allowed_at IS NOT NULL"
        )
        .await,
        2
    );
    // List provenance library_id pointers were reset so cached items do not reference retired IDs.
    assert_eq!(
        scalar(
            &c,
            "SELECT count(*) FROM import_list_items WHERE library_id IS NOT NULL"
        )
        .await,
        0
    );
    // Completed journal rows are retained for both owners.
    assert_eq!(
        scalar(
            &c,
            "SELECT count(*) FROM library_removals WHERE state='completed' AND requested_mode='keep_files'"
        )
        .await,
        2
    );
    // Foreign key integrity remains spotless.
    assert!(
        c.query("PRAGMA foreign_key_check", ())
            .await
            .unwrap()
            .next()
            .await
            .unwrap()
            .is_none()
    );
    // Keep-files preserved bytes on disk.
    assert_eq!(std::fs::read(&tv_file).unwrap(), b"tv-pack-bytes");
    assert_eq!(std::fs::read(&movie_file).unwrap(), b"movie-bytes");

    app.stop().await;
}

/// 2. Crash between file retirement and DB commit (both `deleting_files` mid-retirement and
///    `committing` post-retirement): reopening DB and starting the command worker finishes
///    atomically without duplicating exclusions/notifications or losing history/receipts.
#[tokio::test]
async fn crash_between_file_retirement_and_commit_recovers_cleanly_on_worker_startup() {
    let scratch = Scratch::new("crash-recovery");
    let tv_root = scratch.0.join("tv");
    let movie_root = scratch.0.join("movies");
    let tv_bin = scratch.0.join("tv-bin");
    let show_dir = tv_root.join("CrashedShow");
    let film_dir = movie_root.join("CrashedFilm");
    std::fs::create_dir_all(&show_dir).unwrap();
    std::fs::create_dir_all(&film_dir).unwrap();
    std::fs::create_dir_all(&tv_bin).unwrap();

    let ep1 = show_dir.join("CrashedShow.S01E01.mkv");
    let ep2 = show_dir.join("CrashedShow.S01E02.mkv");
    let film = film_dir.join("CrashedFilm.2024.mkv");
    // Simulate ep1 already recycled before crash, ep2 still on disk; film already gone before crash.
    std::fs::write(tv_bin.join("CrashedShow.S01E01.mkv"), b"ep1-recycled").unwrap();
    std::fs::write(&ep2, b"ep2-still-on-disk").unwrap();
    let _ = &film;

    let tv_removal_id = Uuid::new_v4().to_string();
    let tv_batch_id = Uuid::new_v4().to_string();
    let mv_removal_id = Uuid::new_v4().to_string();
    let mv_batch_id = Uuid::new_v4().to_string();

    {
        let db = Database::open_local(scratch.db_path()).await.unwrap();
        let c = db.connect().await.unwrap();
        seed_notifications(&c).await;
        c.execute_batch(&format!(
            "INSERT INTO root_folders(media_type,path) VALUES('tv','{}'),('movies','{}');
             UPDATE recycle_bin_settings SET path='{}',revision=revision+1 WHERE media_type='tv';
             INSERT INTO series(id,tvdb_id,title,year,path) VALUES(1,7070,'CrashedShow',2023,'{}');
             INSERT INTO seasons(series_id,number) VALUES(1,1);
             INSERT INTO episode_files(id,series_id,path) VALUES(101,1,'{}'),(102,1,'{}');
             INSERT INTO episodes(id,series_id,season,number,title,episode_file_id)
               VALUES(11,1,1,1,'E1',101),(12,1,1,2,'E2',101);
             INSERT INTO movie_metadata(id,tmdb_id,title,year) VALUES(1,8080,'CrashedFilm',2024);
             INSERT INTO movies(id,metadata_id,path) VALUES(1,1,'{}');
             INSERT INTO movie_files(id,movie_id,path) VALUES(201,1,'{}');",
            tv_root.display(),
            movie_root.display(),
            tv_bin.display(),
            show_dir.display(),
            ep1.display(),
            ep2.display(),
            film_dir.display(),
            film.display(),
        ))
        .await
        .unwrap();
        seed_history_and_receipts_for_tv(&c, 1, (11, 12), 101, &ep1).await;
        // The original pack covered both episodes before episode 2 was upgraded.
        c.execute("UPDATE episodes SET episode_file_id=102 WHERE id=12", ())
            .await
            .unwrap();
        seed_history_and_receipts_for_movie(&c, 1, 201, &film).await;

        let tv_inc = scalar(
            &c,
            "SELECT id FROM library_move_incarnations WHERE media_type='tv' AND owner_id=1",
        )
        .await;
        let mv_inc = scalar(
            &c,
            "SELECT id FROM library_move_incarnations WHERE media_type='movies' AND owner_id=1",
        )
        .await;
        let tv_bin_rev = scalar(
            &c,
            "SELECT revision FROM recycle_bin_settings WHERE media_type='tv'",
        )
        .await;
        let mv_bin_rev = scalar(
            &c,
            "SELECT revision FROM recycle_bin_settings WHERE media_type='movies'",
        )
        .await;

        // Crash A: TV removal crashed in `deleting_files` after ep1 was removed from disk & DB
        // (simulate ep1 already retired) while ep2 still exists in DB + disk.
        c.execute(
            "UPDATE episodes SET episode_file_id=NULL WHERE episode_file_id=101",
            (),
        )
        .await
        .unwrap();
        c.execute("DELETE FROM episode_files WHERE id=101", ())
            .await
            .unwrap();
        let tv_snapshot = json!({
            "file_ids": [101, 102],
            "files": [[101, ep1.to_str().unwrap()], [102, ep2.to_str().unwrap()]],
            "tag_ids": []
        })
        .to_string();
        c.execute(
            "INSERT INTO library_removals(id,batch_id,media_type,owner_id,external_id,owner_incarnation,owner_title,owner_year,owner_path,owner_dir_identity_json,recycle_bin_revision,recycle_bin_path,requested_mode,file_deletion_mode,add_import_exclusion,snapshot_json,state,created_at,updated_at)
             VALUES(?1,?2,'tv',1,7070,?3,'CrashedShow',2023,?4,NULL,?5,?6,'delete_files','recycle',1,?7,'deleting_files',10,10)",
            params![
                tv_removal_id.as_str(),
                tv_batch_id.as_str(),
                tv_inc,
                show_dir.to_str().unwrap(),
                tv_bin_rev,
                tv_bin.to_str().unwrap(),
                tv_snapshot,
            ],
        )
        .await
        .unwrap();

        // Crash B: Movie removal crashed in `committing` after files were already gone, before DB commit.
        let mv_snapshot = json!({
            "file_ids": [201],
            "files": [[201, film.to_str().unwrap()]],
            "tag_ids": []
        })
        .to_string();
        c.execute(
            "INSERT INTO library_removals(id,batch_id,media_type,owner_id,external_id,owner_incarnation,owner_title,owner_year,owner_path,owner_dir_identity_json,recycle_bin_revision,recycle_bin_path,requested_mode,file_deletion_mode,add_import_exclusion,snapshot_json,state,created_at,updated_at)
             VALUES(?1,?2,'movies',1,8080,?3,'CrashedFilm',2024,?4,NULL,?5,NULL,'delete_files','permanent',1,?6,'committing',10,10)",
            params![
                mv_removal_id.as_str(),
                mv_batch_id.as_str(),
                mv_inc,
                film_dir.to_str().unwrap(),
                mv_bin_rev,
                mv_snapshot,
            ],
        )
        .await
        .unwrap();
    } // Simulate hard process crash by dropping DB!

    // Reopen DB and start command worker -> startup hook reconciles both interrupted removals!
    let db = Arc::new(Database::open_local(scratch.db_path()).await.unwrap());
    let (_routes, refresh) = providers::router_with_refresh(db.clone(), None);
    let runtime = commands::start_driven(db.clone(), refresh).await.unwrap();
    let _ = runtime.step().await.unwrap();

    let c = db.connect().await.unwrap();
    // Both owners retired cleanly.
    assert_eq!(scalar(&c, "SELECT count(*) FROM series").await, 0);
    assert_eq!(scalar(&c, "SELECT count(*) FROM episode_files").await, 0);
    assert_eq!(scalar(&c, "SELECT count(*) FROM movies").await, 0);
    assert_eq!(scalar(&c, "SELECT count(*) FROM movie_files").await, 0);
    // Remaining ep2 was retired into the recycle bin (not permanently deleted).
    assert!(!ep2.exists(), "ep2 must be retired from library folder");
    let bin_files = collect_files(&tv_bin);
    assert!(
        bin_files
            .iter()
            .any(|p| std::fs::read(p).is_ok_and(|b| b == b"ep2-still-on-disk")),
        "ep2 bytes must land in recycle bin: {bin_files:?}"
    );
    // Both journal rows completed cleanly.
    assert_eq!(
        scalar(
            &c,
            "SELECT count(*) FROM library_removals WHERE state='completed' AND completed_at IS NOT NULL"
        )
        .await,
        2
    );
    // Exclusions recorded for both.
    assert_eq!(
        scalar(
            &c,
            "SELECT count(*) FROM import_list_exclusions WHERE (media_type='tv' AND external_id=7070) OR (media_type='movies' AND external_id=8080)"
        )
        .await,
        2
    );
    // Delete notifications carry deleted_files=1.
    assert_eq!(
        scalar(
            &c,
            "SELECT count(*) FROM notification_events WHERE kind='delete' AND json_extract(payload_json,'$.deleted_files')=1"
        )
        .await,
        2
    );
    // History, operation_episodes, receipts, and failures survived intact!
    assert_eq!(
        scalar(&c, "SELECT count(*) FROM operation_episodes").await,
        2
    );
    assert_eq!(scalar(&c, "SELECT count(*) FROM import_history").await, 2);
    assert_eq!(scalar(&c, "SELECT count(*) FROM rss_candidates").await, 2);
    assert_eq!(
        scalar(&c, "SELECT count(*) FROM download_failures").await,
        2
    );
    assert!(
        c.query("PRAGMA foreign_key_check", ())
            .await
            .unwrap()
            .next()
            .await
            .unwrap()
            .is_none()
    );
    drop((runtime, c, _routes, db));

    // Restart a SECOND time: verify duplicate replay idempotence (zero extra notifications/exclusions).
    let db2 = Arc::new(Database::open_local(scratch.db_path()).await.unwrap());
    let (_routes2, refresh2) = providers::router_with_refresh(db2.clone(), None);
    let runtime2 = commands::start_driven(db2.clone(), refresh2).await.unwrap();
    let _ = runtime2.step().await.unwrap();
    let c2 = db2.connect().await.unwrap();
    assert_eq!(
        scalar(&c2, "SELECT count(*) FROM import_list_exclusions").await,
        2
    );
    assert_eq!(
        scalar(
            &c2,
            "SELECT count(*) FROM notification_events WHERE kind='delete'"
        )
        .await,
        2
    );
    drop(runtime2);
}

/// 3. Re-add the same TVDB/TMDB title under a new identity across restart:
///    retired numeric IDs are NEVER reused, and old history/operation_episodes remain readable.
#[tokio::test]
async fn readd_same_external_id_across_restart_never_reuses_retired_id_and_keeps_old_history() {
    let scratch = Scratch::new("readd");
    let tv_root = scratch.0.join("tv");
    let movie_root = scratch.0.join("movies");
    let show_dir = tv_root.join("Harbor");
    let film_dir = movie_root.join("Harbor (2024)");
    std::fs::create_dir_all(&show_dir).unwrap();
    std::fs::create_dir_all(&film_dir).unwrap();
    let tv_file = show_dir.join("Harbor.S01E01E02.mkv");
    let mv_file = film_dir.join("Harbor.2024.mkv");
    std::fs::write(&tv_file, b"tv").unwrap();
    std::fs::write(&mv_file, b"mv").unwrap();

    let old_series_id: i64 = 1;
    let old_movie_id: i64 = 1;
    {
        let db = Arc::new(Database::open_local(scratch.db_path()).await.unwrap());
        let c = db.connect().await.unwrap();
        c.execute_batch(&format!(
            "INSERT INTO root_folders(media_type,path) VALUES('tv','{}'),('movies','{}');
             INSERT INTO series(id,tvdb_id,title,year,path) VALUES({old_series_id},5050,'Harbor',2024,'{}');
             INSERT INTO seasons(series_id,number) VALUES({old_series_id},1);
             INSERT INTO episode_files(id,series_id,path) VALUES(10,{old_series_id},'{}');
             INSERT INTO episodes(id,series_id,season,number,title,episode_file_id)
               VALUES(11,{old_series_id},1,1,'E1',10),(12,{old_series_id},1,2,'E2',10);
             INSERT INTO movie_metadata(id,tmdb_id,title,year) VALUES(1,6060,'Harbor',2024);
             INSERT INTO movies(id,metadata_id,path) VALUES({old_movie_id},1,'{}');
             INSERT INTO movie_files(id,movie_id,path) VALUES(20,{old_movie_id},'{}');",
            tv_root.display(),
            movie_root.display(),
            show_dir.display(),
            tv_file.display(),
            film_dir.display(),
            mv_file.display(),
        ))
        .await
        .unwrap();
        seed_history_and_receipts_for_tv(&c, old_series_id, (11, 12), 10, &tv_file).await;
        seed_history_and_receipts_for_movie(&c, old_movie_id, 20, &mv_file).await;

        let app = App::start(db.clone()).await;
        assert_eq!(
            app.delete("/sonarr/api/v3/series/1?deleteFiles=false")
                .await
                .0,
            200
        );
        assert_eq!(
            app.delete("/radarr/api/v3/movie/1?deleteFiles=false")
                .await
                .0,
            200
        );
        app.stop().await;
    } // Restart boundary

    let db = Arc::new(Database::open_local(scratch.db_path()).await.unwrap());
    let app = App::start(db.clone()).await;
    let (tv_code, readded_tv) = app
        .post_json(
            "/api/v1/tv/series",
            json!({
                "title": "Harbor",
                "year": 2024,
                "tvdb_id": 5050,
                "path": show_dir.to_str().unwrap()
            }),
        )
        .await;
    assert_eq!(tv_code, 201, "{readded_tv}");
    let new_series_id = readded_tv["id"].as_i64().unwrap();
    assert!(
        new_series_id > old_series_id,
        "re-added series must get a fresh id > {old_series_id}, got {new_series_id}"
    );

    let (mv_code, readded_mv) = app
        .post_json(
            "/api/v1/movies",
            json!({
                "title": "Harbor",
                "year": 2024,
                "tmdb_id": 6060,
                "path": film_dir.to_str().unwrap()
            }),
        )
        .await;
    assert_eq!(mv_code, 201, "{readded_mv}");
    let new_movie_id = readded_mv["id"].as_i64().unwrap();
    assert!(
        new_movie_id > old_movie_id,
        "re-added movie must get a fresh id > {old_movie_id}, got {new_movie_id}"
    );

    // Old history and operation_episodes remain readable through DB & History API!
    let c = db.connect().await.unwrap();
    assert_eq!(
        scalar(
            &c,
            "SELECT count(*) FROM operation_episodes WHERE operation_id='00000000-0000-4000-8000-000000000001'"
        )
        .await,
        2
    );
    assert_eq!(
        scalar(
            &c,
            "SELECT count(*) FROM import_history WHERE episode_id=11"
        )
        .await,
        1
    );
    assert_eq!(
        scalar(&c, "SELECT count(*) FROM import_history WHERE movie_id=1").await,
        1
    );
    let (hist_code, hist_body) = app.get("/api/v1/history").await;
    assert_eq!(hist_code, 200, "{hist_body}");
    assert!(
        hist_body["total"].as_i64().unwrap_or(0) >= 2,
        "old history must stay readable after re-add: {hist_body}"
    );
    app.stop().await;
}

/// 7. Cancellation before filesystem effect leaves owner & files intact and worker skips it;
///    duplicate HTTP replay after completion returns 404 without duplicating side effects.
#[tokio::test]
async fn cancellation_before_effect_and_duplicate_replay_idempotence() {
    let scratch = Scratch::new("cancel-replay");
    let tv_root = scratch.0.join("tv");
    let show_dir = tv_root.join("CancelShow");
    std::fs::create_dir_all(&show_dir).unwrap();
    let ep_file = show_dir.join("CancelShow.S01E01.mkv");
    std::fs::write(&ep_file, b"cancel-bytes").unwrap();

    let db = Arc::new(Database::open_local(scratch.db_path()).await.unwrap());
    let c = db.connect().await.unwrap();
    seed_notifications(&c).await;
    c.execute_batch(&format!(
        "INSERT INTO root_folders(media_type,path) VALUES('tv','{}');
         INSERT INTO series(id,tvdb_id,title,year,path) VALUES(1,4001,'CancelShow',2024,'{}');
         INSERT INTO seasons(series_id,number) VALUES(1,1);
         INSERT INTO episode_files(id,series_id,path) VALUES(10,1,'{}');
         INSERT INTO episodes(id,series_id,season,number,title,episode_file_id) VALUES(11,1,1,1,'E1',10);",
        tv_root.display(),
        show_dir.display(),
        ep_file.display(),
    ))
    .await
    .unwrap();
    let inc = scalar(
        &c,
        "SELECT id FROM library_move_incarnations WHERE media_type='tv' AND owner_id=1",
    )
    .await;

    // Admit a journal row in `admitted`, then cancel it BEFORE any file effect.
    let cancelled_id = Uuid::new_v4().to_string();
    let batch_id = Uuid::new_v4().to_string();
    let snap =
        json!({"file_ids":[10],"files":[[10, ep_file.to_str().unwrap()]],"tag_ids":[]}).to_string();
    c.execute(
        "INSERT INTO library_removals(id,batch_id,media_type,owner_id,external_id,owner_incarnation,owner_title,owner_year,owner_path,owner_dir_identity_json,recycle_bin_revision,recycle_bin_path,requested_mode,file_deletion_mode,add_import_exclusion,snapshot_json,state,created_at,updated_at)
         VALUES(?1,?2,'tv',1,4001,?3,'CancelShow',2024,?4,NULL,1,NULL,'delete_files','permanent',1,?5,'admitted',10,10)",
        params![
            cancelled_id.as_str(),
            batch_id.as_str(),
            inc,
            show_dir.to_str().unwrap(),
            snap,
        ],
    )
    .await
    .unwrap();
    c.execute(
        "UPDATE library_removals SET state='cancelled',updated_at=11,completed_at=11 WHERE id=? AND state='admitted'",
        params![cancelled_id.as_str()],
    )
    .await
    .unwrap();

    // Start command worker: cancelled journal entry must NOT remove owner or files.
    let (_routes, refresh) = providers::router_with_refresh(db.clone(), None);
    let runtime = commands::start_driven(db.clone(), refresh).await.unwrap();
    let _ = runtime.step().await.unwrap();
    assert_eq!(
        scalar(&c, "SELECT count(*) FROM series WHERE id=1").await,
        1
    );
    assert_eq!(std::fs::read(&ep_file).unwrap(), b"cancel-bytes");
    assert_eq!(
        scalar(&c, "SELECT count(*) FROM import_list_exclusions").await,
        0
    );

    // Now perform the real removal via HTTP, and replay it -> 404 with no duplicate effects!
    let app = App::start(db.clone()).await;
    let (status, body) = app
        .delete("/sonarr/api/v3/series/1?deleteFiles=true&addImportListExclusion=true")
        .await;
    assert_eq!(status, 200, "{body}");
    assert!(!ep_file.exists());
    assert_eq!(
        scalar(&c, "SELECT count(*) FROM series WHERE id=1").await,
        0
    );
    assert_eq!(
        scalar(&c, "SELECT count(*) FROM import_list_exclusions").await,
        1
    );
    assert_eq!(
        scalar(
            &c,
            "SELECT count(*) FROM notification_events WHERE kind='delete'"
        )
        .await,
        1
    );

    // Duplicate replay via single & bulk endpoints returns 404 and changes nothing.
    let (replay_status, _) = app
        .delete("/sonarr/api/v3/series/1?deleteFiles=true&addImportListExclusion=true")
        .await;
    assert_eq!(replay_status, 404);
    let (bulk_replay, _) = app
        .delete_json(
            "/api/v1/tv/series/bulk",
            json!({"ids":[1],"delete_files":false}),
        )
        .await;
    assert_eq!(bulk_replay, 404);

    // Extra worker recovery step is a no-op.
    let _ = runtime.step().await.unwrap();
    assert_eq!(
        scalar(&c, "SELECT count(*) FROM import_list_exclusions").await,
        1
    );
    assert_eq!(
        scalar(
            &c,
            "SELECT count(*) FROM notification_events WHERE kind='delete'"
        )
        .await,
        1
    );

    app.stop().await;
    drop(runtime);
}
