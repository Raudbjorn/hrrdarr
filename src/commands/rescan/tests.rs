use super::*;

struct Scratch(std::path::PathBuf);
impl Scratch {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!("hrrdarr-rescan-{}", Uuid::new_v4()));
        std::fs::create_dir(&path).unwrap();
        Self(path)
    }
    fn dir(&self, p: &str) -> String {
        let full = self.0.join(p);
        std::fs::create_dir_all(&full).unwrap();
        full.to_str().unwrap().to_owned()
    }
    fn path(&self, p: &str) -> String {
        self.0.join(p).to_str().unwrap().to_owned()
    }
    async fn database(&self) -> Arc<Database> {
        Arc::new(Database::open_local(self.0.join("db")).await.unwrap())
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
fn write_file(path: &str, bytes: &[u8]) {
    std::fs::write(path, bytes).unwrap();
}
fn input(target_id: Option<i64>) -> RescanInput {
    RescanInput {
        target_id,
        priority: CommandPriority::Normal,
    }
}
/// Admits a minimal but schema-valid `rss_candidate_imports` row that claims `old_episode_file_id`
/// as the file `operation_id` is about to replace -- walking `rss_candidates` through its full
/// pending->prepared->submitting->observed state machine (0025) since `rss_candidate_admit` only
/// allows inserting at `pending`/`rejected`. `episode.episode_file_id` must already equal
/// `old_episode_file_id` and that file's current path must equal `old_file_json.path`, per
/// `candidate_import_admit` (0026).
async fn admit_pending_replacement(
    c: &Connection,
    series_id: i64,
    episode_id: i64,
    old_episode_file_id: i64,
    old_path: &str,
    operation_id: &str,
    destination: &str,
) {
    let indexer = Uuid::new_v4().to_string();
    let client = Uuid::new_v4().to_string();
    c.execute_batch(&format!(
        "INSERT INTO providers(id,implementation,name,enabled,priority,revision,settings_version,endpoint) VALUES('{indexer}','torznab','Indexer',1,1,1,1,'http://indexer');
         INSERT INTO provider_scopes(provider_id,implementation,media_type,categories,anime_categories,anime_standard_format_search) VALUES('{indexer}','torznab','tv','[5000]','[]',0);
         INSERT INTO providers(id,implementation,name,enabled,priority,revision,settings_version,endpoint) VALUES('{client}','qbittorrent','Client',1,1,1,1,'http://client');
         INSERT INTO provider_scopes(provider_id,implementation,media_type,category,recent_priority,older_priority,initial_state,content_layout,sequential_order,first_last_first,add_tags) VALUES('{client}','qbittorrent','tv','tv',0,1,'started','default',0,0,0);"
    ))
    .await
    .unwrap();
    let command_id = Uuid::new_v4().to_string();
    c.execute(
        "INSERT INTO rss_commands(id,name,media_type,status,next_attempt_at,created_at,indexer_id,indexer_revision,client_id,client_revision) VALUES(?,'rss_sync','tv','queued',0,0,?,1,?,1)",
        libsql::params![command_id.clone(), indexer.clone(), client.clone()],
    )
    .await
    .unwrap();
    let candidate_id = Uuid::new_v4().to_string();
    let fingerprint = "a".repeat(64);
    let payload = vec![0u8; 32];
    c.execute(
        "INSERT INTO rss_candidates(id,command_id,media_type,indexer_id,indexer_revision,client_id,client_revision,fingerprint,title,private_payload,series_id,status,decision_reasons_json,created_at,updated_at) VALUES(?,?,'tv',?,1,?,1,?,'Release',?,?,'pending','[]',0,0)",
        libsql::params![
            candidate_id.clone(),
            command_id,
            indexer,
            client.clone(),
            fingerprint,
            payload,
            series_id
        ],
    )
    .await
    .unwrap();
    c.execute(
        "INSERT INTO rss_candidate_episodes(candidate_id,series_id,episode_id) VALUES(?,?,?)",
        libsql::params![candidate_id.clone(), series_id, episode_id],
    )
    .await
    .unwrap();
    let hash = "b".repeat(40);
    let identity = serde_json::json!({
        "version": 1,
        "target": {"media_type": "episode", "id": episode_id},
        "hashes": [hash.clone()],
        "settings_fingerprint": "c".repeat(64),
        "payload_sha256": "d".repeat(64),
    })
    .to_string();
    c.execute(
        "UPDATE rss_candidates SET status='prepared',submission_identity_json=? WHERE id=?",
        libsql::params![identity, candidate_id.clone()],
    )
    .await
    .unwrap();
    c.execute(
        "INSERT INTO rss_hash_claims(client_id,hash,candidate_id) VALUES(?,?,?)",
        libsql::params![client, hash.clone(), candidate_id.clone()],
    )
    .await
    .unwrap();
    c.execute(
        "UPDATE rss_candidates SET status='submitting',private_payload=NULL WHERE id=?",
        [candidate_id.clone()],
    )
    .await
    .unwrap();
    c.execute(
        "UPDATE rss_candidates SET status='observed',observed_hash=? WHERE id=?",
        libsql::params![hash, candidate_id.clone()],
    )
    .await
    .unwrap();
    c.execute(
        &format!(
            "INSERT INTO operations(id,media_type,episode_id,source,mode,destination,status,message) VALUES(?,'episode',?,'/download/new.mkv','copy','{destination}','preview','fixture')"
        ),
        libsql::params![operation_id, episode_id],
    )
    .await
    .unwrap();
    c.execute(
        "INSERT INTO import_journal(operation_id,plan_json,phase) VALUES(?,'{}','preview')",
        [operation_id],
    )
    .await
    .unwrap();
    let old_file_json = serde_json::json!({
        "version": 1,
        "file_id": old_episode_file_id,
        "path": old_path,
        "metadata": null,
        "parent": {"dev":1,"ino":2,"size":0,"mtime":0,"mtime_ns":0,"ctime":0,"ctime_ns":0},
        "file": {"dev":1,"ino":3,"size":1,"mtime":0,"mtime_ns":0,"ctime":0,"ctime_ns":0},
        "quarantine_name": format!(".hrrdarr-replaced-{operation_id}"),
    })
    .to_string();
    c.execute(
        "INSERT INTO rss_candidate_imports(candidate_id,operation_id,quality_id,revision_json,provenance_json,old_episode_file_id,old_file_json) VALUES(?,?,3,?,'{}',?,?)",
        libsql::params![
            candidate_id,
            operation_id,
            r#"{"version":1,"real":0,"is_repack":false}"#,
            old_episode_file_id,
            old_file_json
        ],
    )
    .await
    .unwrap();
}
async fn actual_claim(db: &Database, id: Uuid) -> RescanCommand {
    let c = connection(db).await.unwrap();
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await
        .unwrap();
    let command = claim(&tx, id, now().unwrap()).await.unwrap().unwrap();
    tx.commit().await.unwrap();
    command
}

#[test]
fn rescan_recognizes_video_extensions_but_not_sidecars() {
    for ext in [
        "WMV", "mov", "mpg", "mpeg", "webm", "flv", "wtv", "iso", "img", "vob", "strm", "m3u",
        "dvr-ms", "3gp", "rmvb", "nsv", "qt", "ogv", "bivx", "pva", "wpl",
    ] {
        assert!(matches!(
            crate::media_files::video_extension(ext),
            Some(crate::media_files::VideoFormat::Common)
        ));
    }
    assert!(crate::media_files::video_extension("srt").is_none());
}

#[tokio::test]
async fn tv_adopt_in_place_happy_path() {
    let scratch = Scratch::new();
    let series_path = scratch.dir("tv/Show");
    let db = scratch.database().await;
    let c = connection(&db).await.unwrap();
    c.execute_batch(&format!(
        "INSERT INTO series(id,title,path) VALUES(1,'Show','{series_path}');
         INSERT INTO seasons(series_id,number) VALUES(1,1);
         INSERT INTO episodes(id,series_id,season,number,title) VALUES(1,1,1,1,'Pilot');"
    ))
    .await
    .unwrap();
    write_file(
        &format!("{series_path}/Show.S01E01.1080p.WEB-DL.MOV"),
        b"episode-bytes",
    );
    let created = create(
        State(db.clone()),
        MediaDomain::Tv,
        Ok(Query(Empty {})),
        Ok(Json(input(Some(1)))),
    )
    .await
    .unwrap()
    .1
    .0;
    assert_eq!(created.commands.len(), 1);
    let claimed = actual_claim(&db, created.commands[0].id).await;
    run(&db, claimed).await.unwrap();
    let done = read(&c, created.commands[0].id).await.unwrap();
    assert!(matches!(done.status, RescanStatus::Succeeded));
    assert_eq!(done.files_adopted, Some(1));
    assert_eq!(done.files_removed, Some(0));
    let row = c
        .query(
            "SELECT f.path,m.quality_id FROM episodes e JOIN episode_files f ON f.id=e.episode_file_id JOIN file_metadata m ON m.episode_file_id=f.id WHERE e.id=1",
            (),
        )
        .await
        .unwrap()
        .next()
        .await
        .unwrap()
        .unwrap();
    let path: String = row.get(0).unwrap();
    assert_eq!(path, format!("{series_path}/Show.S01E01.1080p.WEB-DL.MOV"));
    assert_eq!(row.get::<i64>(1).unwrap(), 3); // WEBDL-1080p
}

#[tokio::test]
async fn movies_adopt_in_place_happy_path() {
    let scratch = Scratch::new();
    let movie_path = scratch.dir("movies/Movie (2020)");
    let db = scratch.database().await;
    let c = connection(&db).await.unwrap();
    c.execute_batch(&format!(
        "INSERT INTO movie_metadata(id,title,year) VALUES(1,'Movie',2020);
         INSERT INTO movies(id,metadata_id,path) VALUES(1,1,'{movie_path}');"
    ))
    .await
    .unwrap();
    write_file(
        &format!("{movie_path}/Movie.2020.1080p.WEB-DL.iso"),
        b"movie-bytes",
    );
    let created = create(
        State(db.clone()),
        MediaDomain::Movies,
        Ok(Query(Empty {})),
        Ok(Json(input(Some(1)))),
    )
    .await
    .unwrap()
    .1
    .0;
    let claimed = actual_claim(&db, created.commands[0].id).await;
    run(&db, claimed).await.unwrap();
    let done = read(&c, created.commands[0].id).await.unwrap();
    assert!(matches!(done.status, RescanStatus::Succeeded));
    assert_eq!(done.files_adopted, Some(1));
    let row = c
        .query(
            "SELECT f.path,m.quality_id FROM movie_files f JOIN file_metadata m ON m.movie_file_id=f.id WHERE f.movie_id=1",
            (),
        )
        .await
        .unwrap()
        .next()
        .await
        .unwrap()
        .unwrap();
    let path: String = row.get(0).unwrap();
    assert_eq!(path, format!("{movie_path}/Movie.2020.1080p.WEB-DL.iso"));
    assert_eq!(row.get::<i64>(1).unwrap(), 3);
}

/// A name without a quality leaves the picture size, 16x16 in this fixture. Without an installed
/// ffprobe the quality stays unknown and the file is adopted all the same.
#[tokio::test]
async fn adoption_measures_files_whose_name_states_no_quality() {
    let scratch = Scratch::new();
    let movie_path = scratch.dir("movies/Movie (2020)");
    let db = scratch.database().await;
    let c = connection(&db).await.unwrap();
    c.execute_batch(&format!(
        "INSERT INTO movie_metadata(id,title,year) VALUES(1,'Movie',2020);
         INSERT INTO movies(id,metadata_id,path) VALUES(1,1,'{movie_path}');"
    ))
    .await
    .unwrap();
    let path = format!("{movie_path}/Movie (2020).webm");
    write_file(
        &path,
        include_bytes!("../../../tests/fixtures/probe-video.webm"),
    );
    let file = || WalkFile {
        relative: "Movie (2020).webm".into(),
        absolute: path.clone(),
        size: 1,
        format: crate::media_files::VideoFormat::Common,
    };
    let later = Instant::now() + Duration::from_secs(20);
    assert_eq!(
        reconcile_movie(&c, 1, &movie_path, vec![file()], later)
            .await
            .map(|found| (found.adopted, found.removed))
            .unwrap(),
        (1, 0)
    );
    let stored: Option<i64> = c
        .query("SELECT quality_id FROM file_metadata", ())
        .await
        .unwrap()
        .next()
        .await
        .unwrap()
        .unwrap()
        .get(0)
        .unwrap();
    let ready = matches!(
        crate::import::probe::capability(&std::sync::atomic::AtomicBool::new(false)),
        crate::import::probe::Capability::Ready
    );
    assert_eq!(stored, ready.then_some(1));
    // A file already in the library is not measured on every scan.
    assert_eq!(measured_quality(&c, &file(), later).await.unwrap(), None);
}

#[tokio::test]
async fn root_missing_and_root_empty_skip_with_zero_db_changes() {
    let scratch = Scratch::new();
    let db = scratch.database().await;
    let c = connection(&db).await.unwrap();
    // Root missing: neither the series folder nor its parent exist on disk.
    c.execute_batch(&format!(
        "INSERT INTO series(id,title,path) VALUES(1,'Gone','{}');
         INSERT INTO seasons(series_id,number) VALUES(1,1);
         INSERT INTO episodes(id,series_id,season,number,title) VALUES(1,1,1,1,'Pilot');",
        scratch.path("unmounted/Show")
    ))
    .await
    .unwrap();
    let created = create(
        State(db.clone()),
        MediaDomain::Tv,
        Ok(Query(Empty {})),
        Ok(Json(input(Some(1)))),
    )
    .await
    .unwrap()
    .1
    .0;
    let claimed = actual_claim(&db, created.commands[0].id).await;
    run(&db, claimed).await.unwrap();
    let done = read(&c, created.commands[0].id).await.unwrap();
    assert!(matches!(done.status, RescanStatus::Skipped));
    assert_eq!(done.skip_reason.as_deref(), Some("root_missing"));
    assert_eq!(done.files_adopted, None);
    assert_eq!(done.files_removed, None);
    let episode_files: i64 = c
        .query("SELECT count(*) FROM episode_files", ())
        .await
        .unwrap()
        .next()
        .await
        .unwrap()
        .unwrap()
        .get(0)
        .unwrap();
    assert_eq!(episode_files, 0);

    // Root empty: the parent directory exists but has nothing in it, series folder still missing.
    let empty_root = scratch.dir("emptyroot");
    c.execute_batch(&format!(
        "INSERT INTO series(id,title,path) VALUES(2,'Gone2','{empty_root}/Show');
         INSERT INTO seasons(series_id,number) VALUES(2,1);
         INSERT INTO episodes(id,series_id,season,number,title) VALUES(2,2,1,1,'Pilot');"
    ))
    .await
    .unwrap();
    let created = create(
        State(db.clone()),
        MediaDomain::Tv,
        Ok(Query(Empty {})),
        Ok(Json(input(Some(2)))),
    )
    .await
    .unwrap()
    .1
    .0;
    let claimed = actual_claim(&db, created.commands[0].id).await;
    run(&db, claimed).await.unwrap();
    let done = read(&c, created.commands[0].id).await.unwrap();
    assert!(matches!(done.status, RescanStatus::Skipped));
    assert_eq!(done.skip_reason.as_deref(), Some("root_empty"));
    let episode_files: i64 = c
        .query("SELECT count(*) FROM episode_files", ())
        .await
        .unwrap()
        .next()
        .await
        .unwrap()
        .unwrap()
        .get(0)
        .unwrap();
    assert_eq!(episode_files, 0);
}

#[tokio::test]
async fn missing_subfolder_with_root_present_is_a_real_deletion() {
    let scratch = Scratch::new();
    let root = scratch.dir("tv");
    // Root is non-empty (holds an unrelated file) but this series' own subfolder is missing.
    write_file(&format!("{root}/keepalive.txt"), b"x");
    let db = scratch.database().await;
    let c = connection(&db).await.unwrap();
    c.execute(
        "UPDATE import_policies SET unmonitor_deleted_files=1 WHERE media_type='tv'",
        (),
    )
    .await
    .unwrap();
    c.execute_batch(&format!(
        "INSERT INTO series(id,title,path) VALUES(1,'Gone','{root}/Show');
         INSERT INTO seasons(series_id,number) VALUES(1,1);
         INSERT INTO episodes(id,series_id,season,number,title) VALUES(1,1,1,1,'Pilot');
         INSERT INTO episode_files(id,series_id,path) VALUES(1,1,'{root}/Show/old.mkv');
         UPDATE episodes SET episode_file_id=1 WHERE id=1;
         INSERT INTO file_metadata(media_type,episode_file_id,size,date_added) VALUES('tv',1,10,'2026-01-01T00:00:00Z');"
    ))
    .await
    .unwrap();
    let created = create(
        State(db.clone()),
        MediaDomain::Tv,
        Ok(Query(Empty {})),
        Ok(Json(input(Some(1)))),
    )
    .await
    .unwrap()
    .1
    .0;
    let claimed = actual_claim(&db, created.commands[0].id).await;
    run(&db, claimed).await.unwrap();
    let done = read(&c, created.commands[0].id).await.unwrap();
    assert!(matches!(done.status, RescanStatus::Succeeded));
    assert_eq!(done.files_adopted, Some(0));
    assert_eq!(done.files_removed, Some(1));
    let monitored: i64 = c
        .query("SELECT monitored FROM episodes WHERE id=1", ())
        .await
        .unwrap()
        .next()
        .await
        .unwrap()
        .unwrap()
        .get(0)
        .unwrap();
    assert_eq!(monitored, 0);
    let file_id: Option<i64> = c
        .query("SELECT episode_file_id FROM episodes WHERE id=1", ())
        .await
        .unwrap()
        .next()
        .await
        .unwrap()
        .unwrap()
        .get(0)
        .unwrap();
    assert_eq!(file_id, None);
    let remaining: i64 = c
        .query("SELECT count(*) FROM episode_files", ())
        .await
        .unwrap()
        .next()
        .await
        .unwrap()
        .unwrap()
        .get(0)
        .unwrap();
    assert_eq!(remaining, 0);
}

// Movies-domain counterpart of `root_missing_and_root_empty_skip_with_zero_db_changes`: the
// missing-mount failsafe is the single most safety-critical behavior in this command, so it
// needs both-domain evidence, not just the TV case.
#[tokio::test]
async fn root_missing_and_root_empty_skip_with_zero_db_changes_for_movies() {
    let scratch = Scratch::new();
    let db = scratch.database().await;
    let c = connection(&db).await.unwrap();
    // Root missing: neither the movie folder nor its parent exist on disk.
    c.execute_batch(&format!(
        "INSERT INTO movie_metadata(id,title,year) VALUES(1,'Gone',2020);
         INSERT INTO movies(id,metadata_id,path) VALUES(1,1,'{}');",
        scratch.path("unmounted/Movie (2020)")
    ))
    .await
    .unwrap();
    let created = create(
        State(db.clone()),
        MediaDomain::Movies,
        Ok(Query(Empty {})),
        Ok(Json(input(Some(1)))),
    )
    .await
    .unwrap()
    .1
    .0;
    let claimed = actual_claim(&db, created.commands[0].id).await;
    run(&db, claimed).await.unwrap();
    let done = read(&c, created.commands[0].id).await.unwrap();
    assert!(matches!(done.status, RescanStatus::Skipped));
    assert_eq!(done.skip_reason.as_deref(), Some("root_missing"));
    assert_eq!(done.files_adopted, None);
    assert_eq!(done.files_removed, None);
    let movie_files: i64 = c
        .query("SELECT count(*) FROM movie_files", ())
        .await
        .unwrap()
        .next()
        .await
        .unwrap()
        .unwrap()
        .get(0)
        .unwrap();
    assert_eq!(movie_files, 0);

    // Root empty: the parent directory exists but has nothing in it, movie folder still missing.
    let empty_root = scratch.dir("emptymoviesroot");
    c.execute_batch(&format!(
        "INSERT INTO movie_metadata(id,title,year) VALUES(2,'Gone2',2021);
         INSERT INTO movies(id,metadata_id,path) VALUES(2,2,'{empty_root}/Movie2 (2021)');"
    ))
    .await
    .unwrap();
    let created = create(
        State(db.clone()),
        MediaDomain::Movies,
        Ok(Query(Empty {})),
        Ok(Json(input(Some(2)))),
    )
    .await
    .unwrap()
    .1
    .0;
    let claimed = actual_claim(&db, created.commands[0].id).await;
    run(&db, claimed).await.unwrap();
    let done = read(&c, created.commands[0].id).await.unwrap();
    assert!(matches!(done.status, RescanStatus::Skipped));
    assert_eq!(done.skip_reason.as_deref(), Some("root_empty"));
    let movie_files: i64 = c
        .query("SELECT count(*) FROM movie_files", ())
        .await
        .unwrap()
        .next()
        .await
        .unwrap()
        .unwrap()
        .get(0)
        .unwrap();
    assert_eq!(movie_files, 0);
}

// Movies-domain counterpart of `missing_subfolder_with_root_present_is_a_real_deletion`.
#[tokio::test]
async fn missing_subfolder_with_root_present_is_a_real_deletion_for_movies() {
    let scratch = Scratch::new();
    let root = scratch.dir("movies");
    // Root is non-empty (holds an unrelated file) but this movie's own subfolder is missing.
    write_file(&format!("{root}/keepalive.txt"), b"x");
    let db = scratch.database().await;
    let c = connection(&db).await.unwrap();
    c.execute(
        "UPDATE import_policies SET unmonitor_deleted_files=1 WHERE media_type='movies'",
        (),
    )
    .await
    .unwrap();
    c.execute_batch(&format!(
        "INSERT INTO movie_metadata(id,title,year) VALUES(1,'Gone',2020);
         INSERT INTO movies(id,metadata_id,path) VALUES(1,1,'{root}/Movie (2020)');
         INSERT INTO movie_files(id,movie_id,path) VALUES(1,1,'{root}/Movie (2020)/old.mkv');
         INSERT INTO file_metadata(media_type,movie_file_id,size,date_added) VALUES('movies',1,10,'2026-01-01T00:00:00Z');"
    ))
    .await
    .unwrap();
    let created = create(
        State(db.clone()),
        MediaDomain::Movies,
        Ok(Query(Empty {})),
        Ok(Json(input(Some(1)))),
    )
    .await
    .unwrap()
    .1
    .0;
    let claimed = actual_claim(&db, created.commands[0].id).await;
    run(&db, claimed).await.unwrap();
    let done = read(&c, created.commands[0].id).await.unwrap();
    assert!(matches!(done.status, RescanStatus::Succeeded));
    assert_eq!(done.files_adopted, Some(0));
    assert_eq!(done.files_removed, Some(1));
    let monitored: i64 = c
        .query("SELECT monitored FROM movies WHERE id=1", ())
        .await
        .unwrap()
        .next()
        .await
        .unwrap()
        .unwrap()
        .get(0)
        .unwrap();
    assert_eq!(monitored, 0);
    let remaining: i64 = c
        .query("SELECT count(*) FROM movie_files", ())
        .await
        .unwrap()
        .next()
        .await
        .unwrap()
        .unwrap()
        .get(0)
        .unwrap();
    assert_eq!(remaining, 0);
}

// Movies-domain counterpart of the series-path revalidation: the bounded walk observed one
// folder, so a movie that moved meanwhile (or a record a replacement rewrote under the same id)
// must never be cleared from that stale observation.
#[tokio::test]
async fn movie_stale_cleanup_refuses_a_target_or_record_changed_during_the_walk() {
    async fn count(c: &Connection, sql: &str) -> i64 {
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
    let scratch = Scratch::new();
    let path = scratch.dir("movies/Movie (2020)");
    let db = scratch.database().await;
    let c = connection(&db).await.unwrap();
    let seed = format!(
        "INSERT INTO movie_metadata(id,title,year) VALUES(1,'Gone',2020);
         INSERT INTO movies(id,metadata_id,path) VALUES(1,1,'{path}');
         INSERT INTO movie_files(id,movie_id,path) VALUES(1,1,'{path}/old.mkv');
         INSERT INTO file_metadata(media_type,movie_file_id,size,date_added) VALUES('movies',1,10,'2026-01-01T00:00:00Z');"
    );
    let file = format!(
        "INSERT INTO movie_files(id,movie_id,path) VALUES(1,1,'{path}/old.mkv');
         INSERT INTO file_metadata(media_type,movie_file_id,size,date_added) VALUES('movies',1,10,'2026-01-01T00:00:00Z');"
    );
    c.execute_batch(&seed).await.unwrap();
    // Genuine removal still clears the record and its metadata.
    assert_eq!(
        reconcile_movie(&c, 1, &path, Vec::new(), Instant::now())
            .await
            .map(|found| (found.adopted, found.removed))
            .unwrap(),
        (0, 1)
    );
    assert_eq!(count(&c, "SELECT count(*) FROM movie_files").await, 0);
    assert_eq!(count(&c, "SELECT count(*) FROM file_metadata").await, 0);
    // The movie moved during the walk: nothing the old walk observed may delete its file.
    c.execute_batch(&file).await.unwrap();
    c.execute(
        "UPDATE movies SET path=? WHERE id=1",
        [scratch.dir("movies/Moved (2020)")],
    )
    .await
    .unwrap();
    let error = reconcile_movie(&c, 1, &path, Vec::new(), Instant::now())
        .await
        .unwrap_err();
    assert_eq!(error.1, "target_changed");
    assert_eq!(count(&c, "SELECT count(*) FROM movie_files").await, 1);
    assert_eq!(count(&c, "SELECT count(*) FROM file_metadata").await, 1);
    // A movie replacement keeps the file id and rewrites its path; the stale observation is not
    // authority to clear the new record.
    c.execute("UPDATE movies SET path=? WHERE id=1", [path.clone()])
        .await
        .unwrap();
    c.execute(
        "UPDATE movie_files SET path=? WHERE id=1",
        [format!("{path}/new.mkv")],
    )
    .await
    .unwrap();
    assert!(
        !delete_movie_file(&c, 1, &path, 1, &format!("{path}/old.mkv"))
            .await
            .unwrap()
    );
    assert_eq!(count(&c, "SELECT count(*) FROM movie_files").await, 1);
    assert_eq!(count(&c, "SELECT count(*) FROM file_metadata").await, 1);
}

#[tokio::test]
async fn whole_library_fan_out_rejects_the_whole_batch_over_capacity() {
    let scratch = Scratch::new();
    let db = scratch.database().await;
    let c = connection(&db).await.unwrap();
    for id in 1..=3i64 {
        c.execute(
            "INSERT INTO series(id,title,path) VALUES(?,?,?)",
            libsql::params![
                id,
                format!("Show{id}"),
                scratch.path(&format!("tv/Show{id}"))
            ],
        )
        .await
        .unwrap();
    }
    // Fill the shared 1024-row command pool to leave fewer free slots than the fan-out needs.
    // rescan_commands only allows one active row per target (unlike quality_reset_commands,
    // which allows only one active row per *media_type* at all), so each filler needs its own
    // dummy series.
    for id in 1000..2022i64 {
        c.execute(
            "INSERT INTO series(id,title,path) VALUES(?,?,?)",
            libsql::params![id, format!("Filler{id}"), format!("/filler/{id}")],
        )
        .await
        .unwrap();
        c.execute(
            "INSERT INTO rescan_commands(id,media_type,series_id,priority,status,attempts,next_attempt_at,created_at) VALUES(?,'tv',?,0,'queued',0,0,0)",
            libsql::params![Uuid::new_v4().to_string(), id],
        )
        .await
        .unwrap();
    }
    let result = create(
        State(db.clone()),
        MediaDomain::Tv,
        Ok(Query(Empty {})),
        Ok(Json(input(None))),
    )
    .await;
    assert!(matches!(
        result,
        Err(Error(StatusCode::TOO_MANY_REQUESTS, "command_history_full"))
    ));
    // Only the 1022 pre-existing fillers remain; none of the 3 fan-out targets were inserted.
    let rescans: i64 = c
        .query("SELECT count(*) FROM rescan_commands", ())
        .await
        .unwrap()
        .next()
        .await
        .unwrap()
        .unwrap()
        .get(0)
        .unwrap();
    assert_eq!(rescans, 1022);
}

#[tokio::test]
async fn cancel_permitted_before_start_conflicts_once_running() {
    let scratch = Scratch::new();
    let db = scratch.database().await;
    let c = connection(&db).await.unwrap();
    c.execute_batch(&format!(
        "INSERT INTO series(id,title,path) VALUES(1,'Show','{}');",
        scratch.path("tv/Show")
    ))
    .await
    .unwrap();
    let created = create(
        State(db.clone()),
        MediaDomain::Tv,
        Ok(Query(Empty {})),
        Ok(Json(input(Some(1)))),
    )
    .await
    .unwrap()
    .1
    .0;
    let id = created.commands[0].id;
    let cancelled = cancel(
        State(db.clone()),
        MediaDomain::Tv,
        Path(id.to_string()),
        Ok(Query(Empty {})),
    )
    .await
    .unwrap()
    .0;
    assert!(matches!(cancelled.status, RescanStatus::Cancelled));

    let created = create(
        State(db.clone()),
        MediaDomain::Tv,
        Ok(Query(Empty {})),
        Ok(Json(input(Some(1)))),
    )
    .await
    .unwrap()
    .1
    .0;
    let id = created.commands[0].id;
    actual_claim(&db, id).await;
    assert!(matches!(
        cancel(
            State(db.clone()),
            MediaDomain::Tv,
            Path(id.to_string()),
            Ok(Query(Empty {}))
        )
        .await,
        Err(Error(StatusCode::CONFLICT, "command_conflict"))
    ));
}

#[tokio::test]
async fn claim_settles_target_changed_when_series_deleted_first() {
    let scratch = Scratch::new();
    let db = scratch.database().await;
    let c = connection(&db).await.unwrap();
    c.execute_batch(&format!(
        "INSERT INTO series(id,title,path) VALUES(1,'Show','{}');",
        scratch.path("tv/Show")
    ))
    .await
    .unwrap();
    let created = create(
        State(db.clone()),
        MediaDomain::Tv,
        Ok(Query(Empty {})),
        Ok(Json(input(Some(1)))),
    )
    .await
    .unwrap()
    .1
    .0;
    let id = created.commands[0].id;
    c.execute("DELETE FROM series WHERE id=1", ())
        .await
        .unwrap();
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await
        .unwrap();
    let claimed = claim(&tx, id, now().unwrap()).await.unwrap();
    tx.commit().await.unwrap();
    assert!(claimed.is_none());
    let done = read(&c, id).await.unwrap();
    assert!(matches!(done.status, RescanStatus::Failed));
    assert_eq!(done.error_code.as_deref(), Some("target_changed"));
}

#[tokio::test]
async fn does_not_displace_an_episode_that_already_has_a_different_present_file() {
    let scratch = Scratch::new();
    let series_path = scratch.dir("tv/Show");
    let db = scratch.database().await;
    let c = connection(&db).await.unwrap();
    write_file(&format!("{series_path}/original.mkv"), b"original");
    write_file(
        &format!("{series_path}/Show.S01E01.1080p.WEB-DL.mkv"),
        b"candidate",
    );
    c.execute_batch(&format!(
        "INSERT INTO series(id,title,path) VALUES(1,'Show','{series_path}');
         INSERT INTO seasons(series_id,number) VALUES(1,1);
         INSERT INTO episodes(id,series_id,season,number,title) VALUES(1,1,1,1,'Pilot');
         INSERT INTO episode_files(id,series_id,path) VALUES(1,1,'{series_path}/original.mkv');
         UPDATE episodes SET episode_file_id=1 WHERE id=1;
         INSERT INTO file_metadata(media_type,episode_file_id,size,date_added) VALUES('tv',1,10,'2026-01-01T00:00:00Z');"
    ))
    .await
    .unwrap();
    let created = create(
        State(db.clone()),
        MediaDomain::Tv,
        Ok(Query(Empty {})),
        Ok(Json(input(Some(1)))),
    )
    .await
    .unwrap()
    .1
    .0;
    let claimed = actual_claim(&db, created.commands[0].id).await;
    run(&db, claimed).await.unwrap();
    let done = read(&c, created.commands[0].id).await.unwrap();
    assert!(matches!(done.status, RescanStatus::Succeeded));
    // Neither file was touched: the original stays associated, the candidate stays unmatched.
    // The original's own name says nothing, but the library uses it, so it isn't reported.
    assert_eq!(done.files_unmatched, Some(1));
    assert_eq!(
        done.unmatched_files,
        [UnmatchedFile {
            path: "Show.S01E01.1080p.WEB-DL.mkv".into(),
            reason: UnmatchedReason::EpisodeHasFile,
        }]
    );
    assert_eq!(done.files_adopted, Some(0));
    assert_eq!(done.files_removed, Some(0));
    let path: String = c
        .query(
            "SELECT f.path FROM episodes e JOIN episode_files f ON f.id=e.episode_file_id WHERE e.id=1",
            (),
        )
        .await
        .unwrap()
        .next()
        .await
        .unwrap()
        .unwrap()
        .get(0)
        .unwrap();
    assert_eq!(path, format!("{series_path}/original.mkv"));
}

#[tokio::test]
async fn cross_series_path_collision_is_left_unmatched() {
    let scratch = Scratch::new();
    let series_a_path = scratch.dir("tv/ShowA");
    let series_b_path = scratch.dir("tv/ShowB");
    let db = scratch.database().await;
    let c = connection(&db).await.unwrap();
    // A file physically under series B's folder, but its DB row is (erroneously) owned by A.
    let collided = format!("{series_b_path}/Show.S01E01.1080p.WEB-DL.mkv");
    write_file(&collided, b"bytes");
    c.execute_batch(&format!(
        "INSERT INTO series(id,title,path) VALUES(1,'ShowA','{series_a_path}'),(2,'ShowB','{series_b_path}');
         INSERT INTO seasons(series_id,number) VALUES(1,1),(2,1);
         INSERT INTO episodes(id,series_id,season,number,title) VALUES(1,1,1,1,'Pilot A'),(2,2,1,1,'Pilot B');
         INSERT INTO episode_files(id,series_id,path) VALUES(1,1,'{collided}');
         UPDATE episodes SET episode_file_id=1 WHERE id=1;
         INSERT INTO file_metadata(media_type,episode_file_id,size,date_added) VALUES('tv',1,5,'2026-01-01T00:00:00Z');"
    ))
    .await
    .unwrap();
    let created = create(
        State(db.clone()),
        MediaDomain::Tv,
        Ok(Query(Empty {})),
        Ok(Json(input(Some(2)))),
    )
    .await
    .unwrap()
    .1
    .0;
    let claimed = actual_claim(&db, created.commands[0].id).await;
    run(&db, claimed).await.unwrap();
    let done = read(&c, created.commands[0].id).await.unwrap();
    assert!(matches!(done.status, RescanStatus::Succeeded));
    assert_eq!(done.files_adopted, Some(0));
    assert_eq!(done.files_removed, Some(0));
    assert_eq!(done.unmatched_files[0].reason, UnmatchedReason::OtherTitle);
    let owner: i64 = c
        .query("SELECT series_id FROM episode_files WHERE id=1", ())
        .await
        .unwrap()
        .next()
        .await
        .unwrap()
        .unwrap()
        .get(0)
        .unwrap();
    assert_eq!(owner, 1); // still owned by series A; series B never stole it
    let b_file: Option<i64> = c
        .query("SELECT episode_file_id FROM episodes WHERE id=2", ())
        .await
        .unwrap()
        .next()
        .await
        .unwrap()
        .unwrap()
        .get(0)
        .unwrap();
    assert_eq!(b_file, None);
}

#[tokio::test]
async fn walk_fails_closed_on_depth_cap_leaving_existing_association_untouched() {
    let scratch = Scratch::new();
    let series_path = scratch.dir("tv/Show");
    // Build a chain deeper than MAX_WALK_DEPTH so the walk must abort rather than return a
    // partial (and therefore misleading) file list.
    let mut deep = series_path.clone();
    for i in 0..(MAX_WALK_DEPTH + 4) {
        deep = format!("{deep}/d{i}");
    }
    std::fs::create_dir_all(&deep).unwrap();
    let db = scratch.database().await;
    let c = connection(&db).await.unwrap();
    c.execute_batch(&format!(
        "INSERT INTO series(id,title,path) VALUES(1,'Show','{series_path}');
         INSERT INTO seasons(series_id,number) VALUES(1,1);
         INSERT INTO episodes(id,series_id,season,number,title) VALUES(1,1,1,1,'Pilot');
         INSERT INTO episode_files(id,series_id,path) VALUES(1,1,'{series_path}/kept.mkv');
         UPDATE episodes SET episode_file_id=1 WHERE id=1;
         INSERT INTO file_metadata(media_type,episode_file_id,size,date_added) VALUES('tv',1,5,'2026-01-01T00:00:00Z');"
    ))
    .await
    .unwrap();
    write_file(&format!("{series_path}/kept.mkv"), b"bytes");
    let created = create(
        State(db.clone()),
        MediaDomain::Tv,
        Ok(Query(Empty {})),
        Ok(Json(input(Some(1)))),
    )
    .await
    .unwrap()
    .1
    .0;
    let claimed = actual_claim(&db, created.commands[0].id).await;
    run(&db, claimed).await.unwrap();
    let done = read(&c, created.commands[0].id).await.unwrap();
    assert!(matches!(
        done.status,
        RescanStatus::Failed | RescanStatus::RetryWait
    ));
    assert_eq!(done.error_code.as_deref(), Some("storage_error"));
    // Zero DB changes: cleanup never ran against an incomplete file list.
    let file_id: Option<i64> = c
        .query("SELECT episode_file_id FROM episodes WHERE id=1", ())
        .await
        .unwrap()
        .next()
        .await
        .unwrap()
        .unwrap()
        .get(0)
        .unwrap();
    assert_eq!(file_id, Some(1));
    let count: i64 = c
        .query("SELECT count(*) FROM episode_files", ())
        .await
        .unwrap()
        .next()
        .await
        .unwrap()
        .unwrap()
        .get(0)
        .unwrap();
    assert_eq!(count, 1);
}

// A file mid an owned-download replacement (admitted, not yet transferred) must survive a
// rescan untouched on both sides of the interaction: cleanup must not delete the "old" file
// record FK-protected by `rss_candidate_imports.old_episode_file_id`, and the walk must not
// wander into its `.hrrdarr-replaced-<operation_id>` quarantine directory and re-adopt whatever
// sits there as a stray new file.
#[tokio::test]
async fn pending_replacement_file_survives_cleanup_and_is_never_readopted() {
    let scratch = Scratch::new();
    let series_path = scratch.dir("tv/Show");
    let db = scratch.database().await;
    let c = connection(&db).await.unwrap();
    let old_path = format!("{series_path}/original.mkv");
    c.execute_batch(&format!(
        "INSERT INTO series(id,title,path) VALUES(1,'Show','{series_path}');
         INSERT INTO seasons(series_id,number) VALUES(1,1);
         INSERT INTO episodes(id,series_id,season,number,title) VALUES(1,1,1,1,'Pilot');
         INSERT INTO episode_files(id,series_id,path) VALUES(1,1,'{old_path}');
         UPDATE episodes SET episode_file_id=1 WHERE id=1;
         INSERT INTO file_metadata(media_type,episode_file_id,size,date_added) VALUES('tv',1,5,'2026-01-01T00:00:00Z');"
    ))
    .await
    .unwrap();
    admit_pending_replacement(
        &c,
        1,
        1,
        1,
        &old_path,
        "op-1",
        &format!("{series_path}/new.mkv"),
    )
    .await;
    // The quarantined bytes physically exist under a hidden directory the walk must never enter;
    // the "original" file at `old_path` was never actually moved there in this fixture (the real
    // transfer never ran), so it's simply absent from disk -- exactly what would make cleanup
    // consider it "vanished" if the FK didn't stop it.
    std::fs::create_dir_all(format!("{series_path}/.hrrdarr-replaced-op-1")).unwrap();
    write_file(
        &format!("{series_path}/.hrrdarr-replaced-op-1/original.mkv"),
        b"quarantined",
    );
    let created = create(
        State(db.clone()),
        MediaDomain::Tv,
        Ok(Query(Empty {})),
        Ok(Json(input(Some(1)))),
    )
    .await
    .unwrap()
    .1
    .0;
    let claimed = actual_claim(&db, created.commands[0].id).await;
    run(&db, claimed).await.unwrap();
    let done = read(&c, created.commands[0].id).await.unwrap();
    assert!(matches!(done.status, RescanStatus::Succeeded));
    assert_eq!(done.files_adopted, Some(0));
    assert_eq!(done.files_removed, Some(0));
    let (file_id, path): (Option<i64>, String) = {
        let row = c
            .query(
                "SELECT e.episode_file_id,f.path FROM episodes e JOIN episode_files f ON f.id=e.episode_file_id WHERE e.id=1",
                (),
            )
            .await
            .unwrap()
            .next()
            .await
            .unwrap()
            .unwrap();
        (row.get(0).unwrap(), row.get(1).unwrap())
    };
    assert_eq!(file_id, Some(1));
    assert_eq!(path, old_path);
    let total_files: i64 = c
        .query("SELECT count(*) FROM episode_files", ())
        .await
        .unwrap()
        .next()
        .await
        .unwrap()
        .unwrap()
        .get(0)
        .unwrap();
    assert_eq!(
        total_files, 1,
        "the quarantined file must not be adopted as a new one"
    );
}

async fn execute_rescan(db: &Arc<Database>, series: i64) -> RescanCommand {
    let batch = create(
        State(db.clone()),
        MediaDomain::Tv,
        Ok(Query(Empty {})),
        Ok(Json(input(Some(series)))),
    )
    .await
    .unwrap()
    .1
    .0;
    let command = actual_claim(db, batch.commands[0].id).await;
    run(db, command).await.unwrap();
    read(&connection(db).await.unwrap(), batch.commands[0].id)
        .await
        .unwrap()
}
#[tokio::test]
async fn local_daily_and_absolute_files_follow_catalog_rules_and_recover_after_reopen() {
    let scratch = Scratch::new();
    let db = scratch.database().await;
    let c = connection(&db).await.unwrap();
    // Each fixture has ordinary episode1, optional ordinary episode2 and optional special.
    // Scene settings never reinterpret an existing local filename's ordinary number.
    let cases = [
        (
            "daily",
            "Show.2020.01.02.1080p.WEB-DL.mkv",
            "2020-01-02",
            1,
            0,
            Some(1),
        ),
        (
            "anime",
            "Show.2020.01.02.1080p.WEB-DL.mkv",
            "2020-01-02",
            1,
            0,
            Some(1),
        ),
        (
            "standard",
            "Show.2020.01.02.1080p.WEB-DL.mkv",
            "2020-01-02",
            1,
            0,
            None,
        ),
        (
            "missing",
            "Show.2020.01.02.1080p.WEB-DL.mkv",
            "2020-01-02",
            1,
            0,
            None,
        ),
        (
            "daily",
            "Show.2020.01.02.1080p.WEB-DL.mkv",
            "2020-01-03",
            1,
            0,
            None,
        ),
        (
            "daily",
            "Show.2020.01.02.1080p.WEB-DL.mkv",
            "2020-01-02",
            2,
            0,
            None,
        ),
        (
            "daily",
            "Show.2020.01.02.1080p.WEB-DL.mkv",
            "2020-01-02",
            1,
            1,
            Some(1),
        ),
        (
            "daily",
            "Show.2020.01.02.1080p.WEB-DL.mkv",
            "2020-01-02",
            0,
            1,
            Some(0),
        ),
        (
            "daily",
            "Show.2020.01.02.1080p.WEB-DL.mkv",
            "2020-01-02",
            0,
            2,
            None,
        ),
        (
            "anime",
            "Show - 023 - Title.mkv",
            "2020-01-02",
            1,
            0,
            Some(1),
        ),
        (
            "standard",
            "Show - 023 - Title.mkv",
            "2020-01-02",
            1,
            0,
            Some(1),
        ),
        ("anime", "Show - 023 - Title.mkv", "2020-01-02", 2, 0, None),
        ("anime", "Show - 099 - Title.mkv", "2020-01-02", 1, 0, None),
        (
            "anime",
            "Show.S01E01.1080p.WEB-DL.mkv",
            "2020-01-02",
            1,
            0,
            Some(1),
        ),
    ];
    let mut sources = vec![];
    for (index, (kind, name, date, regular, special, expected)) in cases.iter().enumerate() {
        let sid = index as i64 + 1;
        let path = scratch.dir(&format!("tv/{sid}"));
        c.execute(
            "INSERT INTO series(id,title,path)VALUES(?,'Show',?)",
            params![sid, path.clone()],
        )
        .await
        .unwrap();
        if *kind != "missing" {
            c.execute("INSERT INTO library_settings(media_type,series_id,series_type,use_scene_numbering)VALUES('tv',?,?,1)",params![sid,*kind]).await.unwrap();
        }
        for (season, count) in [(1, *regular), (0, *special)] {
            if count == 0 {
                continue;
            }
            c.execute(
                "INSERT INTO seasons(series_id,number)VALUES(?,?)",
                params![sid, season],
            )
            .await
            .unwrap();
            for number in 1..=count {
                c.execute("INSERT INTO episodes(series_id,season,number,title,air_date,absolute_episode_number,scene_absolute_episode_number)VALUES(?,?,?,'Episode',?,23,99)",params![sid,season,number,*date]).await.unwrap();
            }
        }
        let filename = format!("{path}/{name}");
        write_file(&filename, b"preserved local media");
        use std::os::unix::fs::MetadataExt;
        let inode = std::fs::metadata(&filename).unwrap().ino();
        let done = execute_rescan(&db, sid).await;
        assert!(
            matches!(done.status, RescanStatus::Succeeded),
            "case {index}"
        );
        assert_eq!(
            done.files_adopted,
            Some(i64::from(expected.is_some())),
            "case {index}"
        );
        // Every file that provides no episode is reported with what stopped it.
        let reason = match index {
            2 | 3 => Some(UnmatchedReason::NamedByDate),
            4 | 12 => Some(UnmatchedReason::EpisodeNotFound),
            5 | 8 | 11 => Some(UnmatchedReason::SeveralEpisodes),
            _ => None,
        };
        assert_eq!(
            done.files_unmatched,
            Some(i64::from(reason.is_some())),
            "case {index}"
        );
        assert_eq!(
            done.unmatched_files,
            reason
                .map(|reason| UnmatchedFile {
                    path: (*name).into(),
                    reason
                })
                .into_iter()
                .collect::<Vec<_>>(),
            "case {index}"
        );
        let mut rows = c
            .query(
                "SELECT season FROM episodes WHERE series_id=? AND episode_file_id IS NOT NULL",
                [sid],
            )
            .await
            .unwrap();
        let actual = rows.next().await.unwrap().map(|r| r.get::<i64>(0).unwrap());
        assert_eq!(actual, *expected, "case {index}");
        assert!(rows.next().await.unwrap().is_none());
        assert_eq!(std::fs::read(&filename).unwrap(), b"preserved local media");
        assert_eq!(std::fs::metadata(&filename).unwrap().ino(), inode);
        sources.push((sid, filename, inode));
    }
    // A real ordinary multi-episode file retains the established one-file/many-episodes path.
    let multi_path = scratch.dir("tv/multi");
    c.execute(
        "INSERT INTO series(id,title,path)VALUES(99,'Show',?)",
        [multi_path.clone()],
    )
    .await
    .unwrap();
    c.execute_batch("INSERT INTO seasons(series_id,number,monitored) VALUES(99,1,1);INSERT INTO episodes(series_id,season,number,title)VALUES(99,1,1,'One'),(99,1,2,'Two');").await.unwrap();
    let multi_file = format!("{multi_path}/Show.S01E01E02.mkv");
    write_file(&multi_file, b"multi-preserved");
    assert_eq!(execute_rescan(&db, 99).await.files_adopted, Some(1));
    let row=c.query("SELECT count(*),count(DISTINCT episode_file_id) FROM episodes WHERE series_id=99 AND episode_file_id IS NOT NULL",()).await.unwrap().next().await.unwrap().unwrap();
    assert_eq!(row.get::<i64>(0).unwrap(), 2);
    assert_eq!(row.get::<i64>(1).unwrap(), 1);
    drop(row); // Release the read cursor before command admission opens another writer.
    assert_eq!(std::fs::read(&multi_file).unwrap(), b"multi-preserved");
    // Persist a running command, reopen and use normal recovery/claim: adopted rows must
    // converge without replacing identities or writing/moving the physical media again.
    let first_id = c
        .query("SELECT id FROM episode_files WHERE series_id=1", ())
        .await
        .unwrap()
        .next()
        .await
        .unwrap()
        .unwrap()
        .get::<i64>(0)
        .unwrap();
    let batch = create(
        State(db.clone()),
        MediaDomain::Tv,
        Ok(Query(Empty {})),
        Ok(Json(input(Some(1)))),
    )
    .await
    .unwrap()
    .1
    .0;
    actual_claim(&db, batch.commands[0].id).await;
    drop(c);
    drop(db);
    let db = scratch.database().await;
    let c = connection(&db).await.unwrap();
    recover(&c, now().unwrap(), "interrupted").await.unwrap();
    let claimed = actual_claim(&db, batch.commands[0].id).await;
    run(&db, claimed).await.unwrap();
    assert_eq!(
        read(&c, batch.commands[0].id).await.unwrap().files_adopted,
        Some(0)
    );
    assert_eq!(
        c.query("SELECT id FROM episode_files WHERE series_id=1", ())
            .await
            .unwrap()
            .next()
            .await
            .unwrap()
            .unwrap()
            .get::<i64>(0)
            .unwrap(),
        first_id
    );
    for (_, filename, inode) in sources {
        use std::os::unix::fs::MetadataExt;
        assert_eq!(std::fs::read(&filename).unwrap(), b"preserved local media");
        assert_eq!(std::fs::metadata(&filename).unwrap().ino(), inode);
    }
}

#[tokio::test]
async fn local_reconciliation_revalidates_metadata_and_rolls_back_rebinding_as_one_write() {
    let scratch = Scratch::new();
    let path = scratch.dir("tv/Show");
    let db = scratch.database().await;
    let c = connection(&db).await.unwrap();
    c.execute(
        "INSERT INTO series(id,title,path)VALUES(1,'Show',?)",
        [path.clone()],
    )
    .await
    .unwrap();
    c.execute_batch("INSERT INTO seasons(series_id,number,monitored) VALUES(1,1,1);INSERT INTO library_settings(media_type,series_id,series_type,use_scene_numbering)VALUES('tv',1,'daily',0);INSERT INTO episodes(id,series_id,season,number,title,air_date,absolute_episode_number)VALUES(1,1,1,1,'One','2020-01-02',23),(2,1,1,2,'Two','2020-01-03',24);").await.unwrap();
    let filename = format!("{path}/Show.2020.01.02.mkv");
    write_file(&filename, b"same-file");
    let walk = WalkFile {
        relative: "Show.2020.01.02.mkv".into(),
        absolute: filename.clone(),
        size: 9,
        format: crate::media_files::VideoFormat::Common,
    };
    let parsed = parser::parse("Show.2020.01.02", true).unwrap();
    let present = HashSet::from([filename.clone()]);
    let empty = HashSet::new();
    // Parsing/walking precedes mutable metadata. The writer must use the current catalog.
    c.execute(
        "UPDATE library_settings SET series_type='standard' WHERE series_id=1",
        (),
    )
    .await
    .unwrap();
    assert_eq!(
        reconcile_episode_candidate(&c, 1, &path, &walk, &parsed, &present, &empty)
            .await
            .unwrap(),
        Candidate::Unmatched(UnmatchedReason::NamedByDate)
    );
    c.execute_batch("UPDATE library_settings SET series_type='daily' WHERE series_id=1;UPDATE episodes SET air_date='2020-01-04' WHERE id=1;UPDATE episodes SET air_date='2020-01-02' WHERE id=2;").await.unwrap();
    assert_eq!(
        reconcile_episode_candidate(&c, 1, &path, &walk, &parsed, &present, &empty)
            .await
            .unwrap(),
        Candidate::Added(vec![2])
    );
    c.execute(
        "UPDATE series SET path=? WHERE id=1",
        [scratch.dir("tv/Moved")],
    )
    .await
    .unwrap();
    assert!(
        reconcile_episode_candidate(&c, 1, &path, &walk, &parsed, &present, &empty)
            .await
            .is_err()
    );
    assert!(
        delete_stale_episode_file(&c, 1, &path, 1, &filename)
            .await
            .is_err()
    );
    c.execute("UPDATE series SET path=? WHERE id=1", [path.clone()])
        .await
        .unwrap();
    // Inject a failure after delete-at-path. Both the old file and episode2 binding must
    // survive; the former split delete/adopt transactions would lose that association.
    c.execute_batch("UPDATE episodes SET air_date='2020-01-03' WHERE id=2;UPDATE episodes SET air_date='2020-01-02' WHERE id=1;CREATE TRIGGER reject_rebind BEFORE INSERT ON episode_files BEGIN SELECT RAISE(ABORT,'injected adoption failure'); END;").await.unwrap();
    assert!(
        reconcile_episode_candidate(&c, 1, &path, &walk, &parsed, &present, &empty)
            .await
            .is_err()
    );
    assert_eq!(
        c.query(
            "SELECT id FROM episodes WHERE episode_file_id IS NOT NULL",
            ()
        )
        .await
        .unwrap()
        .next()
        .await
        .unwrap()
        .unwrap()
        .get::<i64>(0)
        .unwrap(),
        2
    );
    assert_eq!(
        c.query("SELECT path FROM episode_files", ())
            .await
            .unwrap()
            .next()
            .await
            .unwrap()
            .unwrap()
            .get::<String>(0)
            .unwrap(),
        filename
    );
    c.execute_batch("DROP TRIGGER reject_rebind").await.unwrap();
    assert_eq!(
        reconcile_episode_candidate(&c, 1, &path, &walk, &parsed, &present, &empty)
            .await
            .unwrap(),
        Candidate::Added(vec![1])
    );
    // Ordinary multi-episode local names remain all-or-nothing even with scene policy set.
    c.execute_batch("UPDATE library_settings SET use_scene_numbering=1 WHERE series_id=1")
        .await
        .unwrap();
    let multi = parser::parse("Show.S01E01E02", true).unwrap();
    assert_eq!(
        reconcile_episode_candidate(&c, 1, &path, &walk, &multi, &present, &empty)
            .await
            .unwrap(),
        Candidate::Added(vec![1, 2])
    );
    let missing = parser::parse("Show.S01E01E03", true).unwrap();
    assert_eq!(
        reconcile_episode_candidate(&c, 1, &path, &walk, &missing, &present, &empty)
            .await
            .unwrap(),
        Candidate::Unmatched(UnmatchedReason::EpisodeNotFound)
    );
    // The same atomic rollback contract applies to the pre-existing SxxExx sibling path.
    let single = parser::parse("Show.S01E01", true).unwrap();
    c.execute_batch("CREATE TRIGGER reject_standard_rebind BEFORE INSERT ON episode_files BEGIN SELECT RAISE(ABORT,'injected standard rebind failure'); END;").await.unwrap();
    assert!(
        reconcile_episode_candidate(&c, 1, &path, &walk, &single, &present, &empty)
            .await
            .is_err()
    );
    assert_eq!(
        c.query(
            "SELECT count(*) FROM episodes WHERE episode_file_id IS NOT NULL",
            ()
        )
        .await
        .unwrap()
        .next()
        .await
        .unwrap()
        .unwrap()
        .get::<i64>(0)
        .unwrap(),
        2
    );
    c.execute_batch("DROP TRIGGER reject_standard_rebind;UPDATE episodes SET absolute_episode_number=NULL,air_date=NULL;").await.unwrap();
    assert!(
        local_episode_ids(
            &c,
            1,
            &Numbering::Absolute {
                episodes: vec![23],
                special_episode: None,
            }
        )
        .await
        .unwrap()
        .is_err()
    );
    assert!(
        local_episode_ids(
            &c,
            1,
            &Numbering::Daily {
                date: "2020-01-02".into(),
                part: None,
            }
        )
        .await
        .unwrap()
        .is_err()
    );
    assert_eq!(std::fs::read(&filename).unwrap(), b"same-file");
}

/// A movie that list cleanup is removing counts as busy: an explicit rescan is refused and a
/// library-wide one skips it, so no rescan holds its retirement.
#[tokio::test]
async fn a_movie_under_list_cleanup_is_busy_for_rescans() {
    let s = Scratch::new();
    let db = s.database().await;
    let c = db.connect().await.unwrap();
    for (result, busy_now) in [("running", true), ("admitted", true), ("applied", false)] {
        c.execute("DELETE FROM list_cleanup_effects", ())
            .await
            .unwrap();
        c.execute(
            "INSERT INTO list_cleanup_effects(media_type,generation,owner_id,external_id,list_id,mode,result)
             VALUES('movies',1,7,81,'list','remove_delete_files',?)",
            [result],
        )
        .await
        .unwrap();
        assert_eq!(
            busy(&c, MediaDomain::Movies, 7).await.unwrap(),
            busy_now,
            "{result}"
        );
        assert!(
            !busy(&c, MediaDomain::Tv, 7).await.unwrap(),
            "{result}: series never match"
        );
    }
}

/// The count covers every unused file, the names stop at a cap, and only the single-command read
/// carries them.
#[tokio::test]
async fn unused_files_are_counted_and_the_first_are_named() {
    let scratch = Scratch::new();
    let series = scratch.dir("tv/Show");
    let movie = scratch.dir("movies/Film (2020)");
    let db = scratch.database().await;
    let c = connection(&db).await.unwrap();
    c.execute_batch(&format!(
        "INSERT INTO series(id,title,path) VALUES(1,'Show','{series}');
         INSERT INTO movie_metadata(id,title,year) VALUES(1,'Film',2020);
         INSERT INTO movies(id,metadata_id,path) VALUES(1,1,'{movie}');"
    ))
    .await
    .unwrap();
    scratch.dir("tv/Show/Season 1");
    let total = MAX_UNMATCHED_FILES + 5;
    for n in 0..total {
        write_file(&format!("{series}/Season 1/clip {n:03}x.mkv"), b"x");
    }
    let done = execute_rescan(&db, 1).await;
    assert_eq!(done.files_adopted, Some(0));
    assert_eq!(done.files_unmatched, Some(total as i64));
    assert_eq!(done.unmatched_files.len(), MAX_UNMATCHED_FILES);
    assert_eq!(
        done.unmatched_files[0],
        UnmatchedFile {
            path: "Season 1/clip 000x.mkv".into(),
            reason: UnmatchedReason::NoEpisodeNumber,
        }
    );
    let page = list(
        State(db.clone()),
        MediaDomain::Tv,
        Ok(Query(RescanQuery {
            status: None,
            limit: 100,
            offset: 0,
        })),
    )
    .await
    .unwrap()
    .0;
    assert_eq!(page.items[0].files_unmatched, Some(total as i64));
    assert!(page.items[0].unmatched_files.is_empty());

    for name in [
        "A trailerless clip.mkv",
        "Film.2020.1080p.mkv",
        "Film.2020.720p.mkv",
    ] {
        write_file(&format!("{movie}/{name}"), b"x");
    }
    let batch = create(
        State(db.clone()),
        MediaDomain::Movies,
        Ok(Query(Empty {})),
        Ok(Json(input(Some(1)))),
    )
    .await
    .unwrap()
    .1
    .0;
    let command = actual_claim(&db, batch.commands[0].id).await;
    run(&db, command).await.unwrap();
    let done = read(&c, batch.commands[0].id).await.unwrap();
    assert_eq!(done.files_adopted, Some(1));
    let found: Vec<_> = done
        .unmatched_files
        .iter()
        .map(|file| (file.path.as_str(), file.reason))
        .collect();
    assert_eq!(
        found,
        [
            ("A trailerless clip.mkv", UnmatchedReason::NoReleaseYear),
            ("Film.2020.720p.mkv", UnmatchedReason::MovieHasFile),
        ]
    );
}

/// The reason must not ask for something the name already has, and a video the library does not
/// take is reported instead of passed over. Its record, if one was imported, stays.
#[tokio::test]
async fn unreadable_names_and_formats_are_reported_as_what_they_are() {
    let scratch = Scratch::new();
    let series = scratch.dir("tv/Show");
    let movie = scratch.dir("movies/Film (2020)");
    let db = scratch.database().await;
    let c = connection(&db).await.unwrap();
    c.execute_batch(&format!(
        "INSERT INTO series(id,title,path) VALUES(1,'Show','{series}');
         INSERT INTO seasons(series_id,number,monitored) VALUES(1,1,1);
         INSERT INTO episodes(id,series_id,season,number,title) VALUES(1,1,1,1,'One');
         INSERT INTO episode_files(id,series_id,path) VALUES(7,1,'{series}/Show.S01E01.wmv');
         UPDATE episodes SET episode_file_id=7 WHERE id=1;
         INSERT INTO movie_metadata(id,title,year) VALUES(1,'Film',2020);
         INSERT INTO movies(id,metadata_id,path) VALUES(1,1,'{movie}');"
    ))
    .await
    .unwrap();
    use UnmatchedReason::*;
    let tv = [
        ("2024-01-15.mkv", NoTitle),
        ("S01E01 - Pilot.mkv", NoTitle),
        ("S01E01.mkv", NoTitle),
        ("Show - S01E01 - S01E02.mkv", UnclearName),
        ("Show.S01E02.mk3d", UnsupportedFormat),
        ("clip.mkv", NoEpisodeNumber),
    ];
    let movies = [
        ("4x4 (2019).mkv", UnclearName),
        ("Film.webm", NoReleaseYear),
    ];
    write_file(&format!("{series}/Show.S01E01.wmv"), b"x");
    write_file(&format!("{series}/Show.S01E01.srt"), b"x");
    for (folder, names) in [(&series, &tv[..]), (&movie, &movies[..])] {
        for (name, _) in names {
            write_file(&format!("{folder}/{name}"), b"x");
        }
    }
    for (media, expected) in [
        (MediaDomain::Tv, &tv[..]),
        (MediaDomain::Movies, &movies[..]),
    ] {
        let batch = create(
            State(db.clone()),
            media,
            Ok(Query(Empty {})),
            Ok(Json(input(Some(1)))),
        )
        .await
        .unwrap()
        .1
        .0;
        let id = batch.commands[0].id;
        run(&db, actual_claim(&db, id).await).await.unwrap();
        let done = read(&c, id).await.unwrap();
        assert_eq!((done.files_adopted, done.files_removed), (Some(0), Some(0)));
        let found: Vec<_> = done
            .unmatched_files
            .iter()
            .map(|file| (file.path.as_str(), file.reason))
            .collect();
        assert_eq!(found, expected);
    }
}

#[tokio::test]
async fn movie_rescan_rejects_unrelated_yearless_and_conflicting_id_files() {
    let scratch = Scratch::new();
    let movie = scratch.dir("movies/Harbor (2019)");
    let db = scratch.database().await;
    let c = connection(&db).await.unwrap();
    c.execute_batch(&format!(
        "INSERT INTO movie_metadata(id,tmdb_id,imdb_id,title,year) VALUES(1,201,'tt0000201','Harbor',2019);
         INSERT INTO movies(id,metadata_id,path) VALUES(1,1,'{movie}');"
    ))
    .await
    .unwrap();
    write_file(&format!("{movie}/Bonus.Disc.1080p.mkv"), b"bonus");
    write_file(&format!("{movie}/Conflicting.tmdb-999.1080p.mkv"), b"other");
    write_file(&format!("{movie}/Harbor.2019.1080p.mkv"), b"real");
    let batch = create(
        State(db.clone()),
        MediaDomain::Movies,
        Ok(Query(Empty {})),
        Ok(Json(input(Some(1)))),
    )
    .await
    .unwrap()
    .1
    .0;
    let id = batch.commands[0].id;
    run(&db, actual_claim(&db, id).await).await.unwrap();
    let done = read(&c, id).await.unwrap();
    assert_eq!((done.files_adopted, done.files_removed), (Some(1), Some(0)));
    let adopted_path: String = c
        .query("SELECT path FROM movie_files WHERE movie_id=1", ())
        .await
        .unwrap()
        .next()
        .await
        .unwrap()
        .unwrap()
        .get(0)
        .unwrap();
    assert!(
        adopted_path.ends_with("/Harbor.2019.1080p.mkv"),
        "expected Harbor.2019.1080p.mkv, got {adopted_path}"
    );
    let found: Vec<_> = done
        .unmatched_files
        .iter()
        .map(|f| (f.path.as_str(), f.reason))
        .collect();
    assert_eq!(
        found,
        vec![
            ("Bonus.Disc.1080p.mkv", UnmatchedReason::NoReleaseYear),
            (
                "Conflicting.tmdb-999.1080p.mkv",
                UnmatchedReason::OtherTitle
            ),
        ]
    );
}

#[test]
fn video_exclusions_do_not_hide_companions() {
    let scratch = Scratch::new();
    for name in [
        "One.mkv",
        "One.sample.srt",
        "One.en-trailer.srt",
        "One.sample.mkv",
        "One-trailer.mkv",
        ".hidden.srt",
    ] {
        write_file(&scratch.path(name), b"x");
    }
    let ScanOutcome::Files(videos, mut extras, _) = blocking_scan(
        scratch.0.clone(),
        scratch.0.clone(),
        Instant::now() + Duration::from_secs(5),
    )
    .unwrap() else {
        panic!("skipped populated title")
    };
    assert_eq!(videos.len(), 1);
    extras.sort();
    assert_eq!(
        extras,
        vec![
            ("One.en-trailer.srt".into(), 1),
            ("One.sample.srt".into(), 1)
        ]
    );
}
