use super::*;
use std::path::PathBuf;

struct Scratch(PathBuf);
impl Drop for Scratch {
    fn drop(&mut self) {
        if let Err(error) = std::fs::remove_dir_all(&self.0) {
            eprintln!("Could not clean the temporary maintenance fixture: {error}");
        }
    }
}

const NOW: i64 = 10_000;
async fn fixture() -> (Scratch, Database, crate::db::PooledConnection) {
    let path = std::env::temp_dir().join(format!("hrrdarr-maintenance-{}", Uuid::new_v4()));
    std::fs::create_dir(&path).unwrap();
    let db = Database::open_local(path.join("db")).await.unwrap();
    let c = db.connect().await.unwrap();
    startup(&db, NOW).await.unwrap();
    (Scratch(path), db, c)
}
async fn scalar(c: &Connection, sql: &str) -> i64 {
    c.query(sql, ())
        .await
        .unwrap()
        .next()
        .await
        .unwrap()
        .unwrap()
        .get(0)
        .unwrap()
}
async fn receipts(c: &Connection, n: usize) {
    for _ in 0..n {
        c.execute("INSERT INTO wanted_search_receipts(request_id,media_type,digest,matched,skipped_active,admitted,created_at,expires_at)
            VALUES(?,'movies',zeroblob(32),0,0,0,1,2)",[Uuid::new_v4().to_string()]).await.unwrap();
    }
}

#[tokio::test]
async fn each_deadline_coalesces_missed_runs_and_retention_retries_bounded_backlog() {
    let (_dir, db, c) = fixture().await;
    let due = NOW + STARTUP_DELAY_SECONDS;
    let policy = Policy {
        batch_rows: 3,
        max_batches: 1,
        ..Policy::default()
    };
    receipts(&c, 4).await;
    worker_tick(&db, &policy, due - 1).await.unwrap();
    assert_eq!(
        scalar(&c, "SELECT count(*) FROM system_task_passes").await,
        0
    );
    for _ in 0..4 {
        worker_tick(&db, &policy, due).await.unwrap();
    }
    assert_eq!(
        scalar(
            &c,
            "SELECT count(*) FROM system_task_passes WHERE status='succeeded'"
        )
        .await,
        3
    );
    assert_eq!(
        scalar(&c, "SELECT count(*) FROM wanted_search_receipts").await,
        1
    );
    let next = "SELECT next_run_at FROM maintenance_schedules WHERE task='trim-commands'";
    assert_eq!(scalar(&c, next).await, due + BACKLOG_INTERVAL_SECONDS);
    startup(&db, due + 1).await.unwrap();
    worker_tick(&db, &policy, due + 1).await.unwrap();
    assert_eq!(
        scalar(&c, "SELECT count(*) FROM wanted_search_receipts").await,
        1
    );
    let drained = due + BACKLOG_INTERVAL_SECONDS;
    worker_tick(&db, &policy, drained).await.unwrap();
    assert_eq!(
        scalar(&c, "SELECT count(*) FROM wanted_search_receipts").await,
        0
    );
    assert_eq!(scalar(&c, next).await, drained + RUN_INTERVAL_SECONDS);
    assert_eq!(
        scalar(
            &c,
            "SELECT next_run_at FROM maintenance_schedules WHERE task='housekeeping'"
        )
        .await,
        due + DAILY_INTERVAL_SECONDS
    );
    let later = NOW + 10 * DAILY_INTERVAL_SECONDS;
    startup(&db, later).await.unwrap();
    for _ in 0..6 {
        worker_tick(&db, &policy, later).await.unwrap();
    }
    assert_eq!(
        scalar(
            &c,
            "SELECT count(*) FROM system_task_passes WHERE priority=0"
        )
        .await,
        7
    );
    assert_eq!(scalar(&c, next).await, later + RUN_INTERVAL_SECONDS);
    assert_eq!(
        scalar(
            &c,
            "SELECT next_run_at FROM maintenance_schedules WHERE task='clear-cache'"
        )
        .await,
        later + RUN_INTERVAL_SECONDS
    );
    assert_eq!(
        scalar(
            &c,
            "SELECT next_run_at FROM maintenance_schedules WHERE task='housekeeping'"
        )
        .await,
        later + DAILY_INTERVAL_SECONDS
    );
}

#[tokio::test]
async fn competing_ticks_share_one_claim_and_cancellation_fences_the_next_batch() {
    let (_dir, db, c) = fixture().await;
    let second = db.connect().await.unwrap();
    receipts(&c, 3).await;
    let policy = Policy {
        batch_rows: 1,
        max_batches: 1,
        ..Policy::default()
    };
    let id = enqueue(&c, "trim-commands", NOW).await.unwrap();
    assert!(enqueue(&c, "trim-commands", NOW).await.is_err());
    let due = NOW + STARTUP_DELAY_SECONDS;
    let (one, two) = tokio::join!(claim(&c, due), claim(&second, due));
    let mut winners = [one.unwrap(), two.unwrap()].into_iter().flatten();
    let pass = winners.next().unwrap();
    assert!(winners.next().is_none());
    assert_eq!(
        pass.id,
        id.to_string(),
        "the manual request outranks both other due jobs"
    );
    assert_eq!(
        scalar(
            &c,
            "SELECT priority FROM system_task_passes WHERE status='running'"
        )
        .await,
        1
    );
    let first = run(&c, &pass.task, Some(&pass.id), &policy, due)
        .await
        .unwrap();
    assert_eq!(first.deleted(), 1);
    assert_eq!(
        scalar(
            &c,
            "SELECT length(detail) BETWEEN 1 AND 256 FROM system_task_passes WHERE status='running'"
        )
        .await,
        1
    );
    let tx = second
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await
        .unwrap();
    assert!(cancel(&tx, "housekeeping", id, due).await.is_err());
    cancel(&tx, &pass.task, id, due).await.unwrap();
    tx.commit().await.unwrap();
    let lost = run(&c, &pass.task, Some(&pass.id), &policy, due).await;
    complete(&c, &pass, due, due, lost).await.unwrap();
    assert_eq!(
        scalar(&c, "SELECT count(*) FROM wanted_search_receipts").await,
        2
    );
    assert_eq!(
        scalar(
            &c,
            "SELECT count(*) FROM system_task_passes WHERE status='cancelled'"
        )
        .await,
        1
    );
    assert_eq!(
        scalar(
            &c,
            "SELECT next_run_at FROM maintenance_schedules WHERE task='trim-commands'"
        )
        .await,
        due
    );
    // A manual completion changes only the selected schedule. Withdrawing
    // a queued request does not postpone the next scheduled pass.
    let queued = enqueue(&c, "clear-cache", due).await.unwrap();
    let tx = second
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await
        .unwrap();
    cancel(&tx, "clear-cache", queued, due).await.unwrap();
    tx.commit().await.unwrap();
    let _manual = enqueue(&c, "housekeeping", due).await.unwrap();
    worker_tick(&db, &policy, due + 1).await.unwrap();
    assert_eq!(
        scalar(
            &c,
            "SELECT next_run_at FROM maintenance_schedules WHERE task='clear-cache'"
        )
        .await,
        due
    );
    assert_eq!(
        scalar(
            &c,
            "SELECT next_run_at FROM maintenance_schedules WHERE task='housekeeping'"
        )
        .await,
        due + 1 + DAILY_INTERVAL_SECONDS
    );
}

#[tokio::test]
async fn orphan_checks_seek_both_history_tables_by_file() {
    let (_scratch, _db, c) = fixture().await;
    let sql = format!("EXPLAIN QUERY PLAN {}", include_str!("episode_files.sql"));
    let mut rows = c.query(&sql, [BATCH_ROWS]).await.unwrap();
    let mut plan = Vec::new();
    while let Some(row) = rows.next().await.unwrap() {
        plan.push(row.get::<String>(3).unwrap());
    }
    for table in ["import_history", "import_history_episodes"] {
        assert!(
            plan.iter()
                .any(|step| step.starts_with(&format!("SEARCH {table} "))
                    && step.contains("episode_file_id=?")),
            "{plan:?}"
        );
    }
}

#[tokio::test]
async fn daily_pass_preserves_intentional_catalog_credits_shared_files_and_recovery_owners() {
    let (_dir, db, c) = fixture().await;
    c.execute_batch("
        INSERT INTO series(id,title,path) VALUES(1,'Series','/tv/Series');
        INSERT INTO seasons(series_id,number) VALUES(1,1);
        INSERT INTO episode_files(id,series_id,path) VALUES
            (1,1,'/tv/Series/pair.mkv'),(2,1,'/tv/Series/orphan.mkv'),(3,1,'/tv/Series/reserved.mkv');
        INSERT INTO episodes(id,series_id,season,number,title,episode_file_id) VALUES
            (1,1,1,1,'First',1),(2,1,1,2,'Second',1);
        INSERT INTO file_metadata(media_type,episode_file_id) VALUES('tv',1),('tv',2),('tv',3);
        INSERT INTO operations(id,media_type,episode_id,source,mode,destination,status,message)
            VALUES('00000000-0000-4000-8000-000000000001','episode',1,'/in','copy','/tv/Series/reserved.mkv','done','');
        INSERT INTO import_journal(operation_id,plan_json,phase)
            VALUES('00000000-0000-4000-8000-000000000001','{}','preview');
        INSERT INTO movie_metadata(id,tmdb_id,title) VALUES
            (1,101,'Live'),(2,102,'Catalog only'),(3,103,'Removed'),(4,104,'List'),
            (5,105,'Collection'),(6,106,'Readmitted');
        INSERT INTO movie_credits(metadata_id,credit_tmdb_id,person_tmdb_id,person_name,credit_order,credit_type)
            SELECT id,'credit',id,'Actor',1,'cast' FROM movie_metadata;
        INSERT INTO movies(id,metadata_id,path)
            SELECT id,id,'/movies/'||id FROM movie_metadata WHERE id!=2;
        DELETE FROM movies WHERE id>=3;
        INSERT INTO movies(id,metadata_id,path) VALUES(7,6,'/movies/readmitted');
        INSERT INTO movie_collections(id,tmdb_id,title) VALUES
            (1,301,'Empty'),(2,302,'Catalog owner'),(3,303,'Edited');
        INSERT INTO movie_collection_members(collection_id,metadata_id) VALUES(2,5);
        INSERT INTO movie_collection_intents(tmdb_id,local_edit) VALUES(303,1);
        INSERT INTO import_lists(id,media_type,name,implementation,minimum_availability,settings_json,created_at,updated_at,enabled)
            VALUES('00000000-0000-4000-8000-000000000002','movies','Films','tmdb','released','{}',1,1,0);
        INSERT INTO import_list_items(list_id,key,seq,tmdb_id,title,updated_at)
            VALUES('00000000-0000-4000-8000-000000000002','tmdb:104',0,104,'List',1);
    ").await.unwrap();
    receipts(&c, 1).await;
    assert_eq!(
        scalar(
            &c,
            "SELECT count(*) FROM maintenance_retired_movies WHERE metadata_id IN (3,4,5)"
        )
        .await,
        3
    );
    assert_eq!(
        scalar(
            &c,
            "SELECT count(*) FROM maintenance_retired_movies WHERE metadata_id IN (1,2,6)"
        )
        .await,
        0
    );
    let policy = Policy::default();
    enqueue(&c, "housekeeping", NOW).await.unwrap();
    worker_tick(&db, &policy, NOW).await.unwrap();
    assert_eq!(scalar(&c,"SELECT count(*) FROM system_task_passes WHERE task='housekeeping' AND status='succeeded'").await,1);
    assert_eq!(
        scalar(&c, "SELECT count(*) FROM episode_files WHERE id IN (1,3)").await,
        2
    );
    assert_eq!(
        scalar(
            &c,
            "SELECT count(*) FROM file_metadata WHERE episode_file_id IN (1,3)"
        )
        .await,
        2
    );
    assert_eq!(
        scalar(&c, "SELECT count(*) FROM episode_files WHERE id=2").await,
        0
    );
    assert_eq!(
        scalar(&c, "SELECT count(*) FROM episodes WHERE episode_file_id=1").await,
        2
    );
    assert_eq!(
        scalar(&c, "SELECT count(*) FROM movie_metadata WHERE id=3").await,
        0
    );
    assert_eq!(
        scalar(&c, "SELECT count(*) FROM movie_credits WHERE metadata_id=3").await,
        0
    );
    assert_eq!(
        scalar(
            &c,
            "SELECT count(*) FROM movie_credits WHERE metadata_id IN (1,2,4,5,6)"
        )
        .await,
        5
    );
    assert_eq!(
        scalar(
            &c,
            "SELECT count(*) FROM movie_collections WHERE id IN (2,3)"
        )
        .await,
        2
    );
    assert_eq!(
        scalar(&c, "SELECT count(*) FROM movie_collections WHERE id=1").await,
        0
    );
    assert_eq!(
        scalar(
            &c,
            "SELECT removed FROM movie_collection_intents WHERE tmdb_id=301"
        )
        .await,
        1
    );
    assert_eq!(
        scalar(&c, "SELECT count(*) FROM wanted_search_receipts").await,
        1
    );
    assert_eq!(
        scalar(&c, "SELECT count(*) FROM pragma_foreign_key_check").await,
        0
    );
}

#[tokio::test]
async fn a_full_shared_pool_cannot_starve_retention_or_lose_an_active_target() {
    let (_dir, db, c) = fixture().await;
    // Use real valid targets and the shared-capacity admission trigger. The
    // bounded maintenance lane must remain available at the normal queue cap.
    c.execute(
        "WITH RECURSIVE s(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM s WHERE n<=?)
        INSERT INTO series(id,tvdb_id,title,path) SELECT n,n,'Series '||n,'/tv/'||n FROM s",
        [MAX_COMMANDS],
    )
    .await
    .unwrap();
    let admit = "INSERT INTO metadata_refresh_commands(id,name,media_type,series_id,external_id,next_attempt_at,created_at)
        SELECT printf('00000000-0000-4000-8000-%012d',id),'refresh_series','tv',id,tvdb_id,50,1
        FROM series WHERE id BETWEEN ? AND ?";
    assert_eq!(
        c.execute(admit, [1, MAX_COMMANDS]).await.unwrap(),
        MAX_COMMANDS as u64
    );
    assert!(
        c.execute(admit, [MAX_COMMANDS + 1, MAX_COMMANDS + 1])
            .await
            .is_err()
    );
    assert_eq!(command_capacity(&c).await.unwrap(), MAX_COMMANDS);
    receipts(&c, 1).await;
    let request = enqueue(&c, "trim-commands", NOW).await.unwrap();
    worker_tick(&db, &Policy::default(), NOW).await.unwrap();
    assert_eq!(command_capacity(&c).await.unwrap(), MAX_COMMANDS);
    assert_eq!(
        scalar(
            &c,
            "SELECT count(*) FROM metadata_refresh_commands WHERE status='queued'"
        )
        .await,
        MAX_COMMANDS
    );
    assert_eq!(
        scalar(&c, "SELECT count(*) FROM wanted_search_receipts").await,
        0
    );
    let row = c
        .query(
            "SELECT last_id,last_result FROM maintenance_schedules WHERE task='trim-commands'",
            (),
        )
        .await
        .unwrap()
        .next()
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row.get::<String>(0).unwrap(), request.to_string());
    assert_eq!(row.get::<String>(1).unwrap(), "succeeded");
}
