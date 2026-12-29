//! Upgrade retirement into the recycle bin through the real owned-import producer, journal and
//! restart paths. TV episode 1/series 1 and movie 1 share numeric IDs, and each domain's
//! original is file ID 1, so every assertion names its typed table.
use super::owned_cases::fixture;
use super::*;
use crate::api::MediaDomain;
use std::path::{Path, PathBuf};

async fn configure(db: &Database, media: MediaDomain, bin: &Path) {
    let c = db.connect().await.unwrap();
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await
        .unwrap();
    let revision = crate::recycle_bin::read(&tx, media).await.unwrap().revision;
    crate::recycle_bin::set(
        &tx,
        media,
        &crate::recycle_bin::Update {
            revision,
            path: Some(bin.to_str().unwrap().to_owned()),
            cleanup_days: 7,
            accept_existing_files: None,
        },
        crate::commands::now().unwrap(),
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
}
async fn text(c: &Connection, sql: &str) -> Option<String> {
    c.query(sql, ())
        .await
        .unwrap()
        .next()
        .await
        .unwrap()
        .map(|r| r.get::<Option<String>>(0).unwrap())
        .unwrap_or(None)
}
async fn scalar(c: &Connection, sql: &str) -> i64 {
    c.query(sql, ())
        .await
        .unwrap()
        .next()
        .await
        .unwrap()
        .unwrap()
        .get::<i64>(0)
        .unwrap()
}
/// A prior owned operation may still hold this database permit; retry only its refusal.
async fn execute_owned(db: &Arc<Database>, op: &str) -> Result<Operation> {
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(30);
    loop {
        match execute(db.clone(), op).await {
            Err(e) if e.code() == "import_busy" && tokio::time::Instant::now() < deadline => {
                tokio::time::sleep(std::time::Duration::from_millis(50)).await
            }
            Err(e) if e.code() == "import_busy" => {
                // Out of budget: say who holds the permit instead of returning a bare refusal.
                eprintln!(
                    "{}",
                    permit_diagnostics(
                        "execute_owned out of budget",
                        db.permit_id(),
                        Some(db),
                        Some(op),
                        std::time::Duration::from_secs(30)
                    )
                    .await
                );
                return Err(e);
            }
            other => return other,
        }
    }
}
/// The replaced file's row moves with the series folder and in no other way.
async fn retired_record_follows_only_its_series_folder(c: &libsql::Connection) {
    let paths = "SELECT s.path||'|'||f.path FROM episode_files f JOIN series s ON s.id=f.series_id WHERE f.id=1";
    let before = text(c, paths).await.unwrap();
    let (folder, file) = before.split_once('|').unwrap();
    let below = &file[folder.len()..];
    c.execute("BEGIN IMMEDIATE", ()).await.unwrap();
    let set = |path: String| c.execute("UPDATE episode_files SET path=? WHERE id=1", [path]);
    let moved = format!("{folder}-renamed");
    assert!(
        set(format!("{moved}{below}")).await.is_err(),
        "series still at its old path"
    );
    c.execute(
        "UPDATE series SET path=?1 WHERE id=(SELECT series_id FROM episode_files WHERE id=1)",
        [moved.clone()],
    )
    .await
    .unwrap();
    assert!(
        set(format!("{moved}/other.mkv")).await.is_err(),
        "another place below it"
    );
    set(format!("{moved}{below}")).await.unwrap();
    c.execute("ROLLBACK", ()).await.unwrap();
    assert_eq!(text(c, paths).await.unwrap(), before);
}
struct Case {
    dir: Scratch,
    db: Arc<Database>,
    op: String,
    movie: bool,
    oldpath: String,
    destination: String,
}
impl Case {
    async fn new(movie: bool, bin: Option<&Path>) -> Self {
        let dir = Scratch::new();
        let db = dir.database().await;
        let input = fixture(&dir, &db, movie, false).await;
        let destination = input.destination.clone();
        if let Some(bin) = bin {
            std::fs::create_dir_all(bin).unwrap();
            configure(&db, super::media(&input.target), bin).await;
        }
        let op = prepare_owned(db.clone(), input)
            .await
            .unwrap()
            .id
            .to_string();
        let oldpath = dir.path(if movie {
            "movies/old.mkv"
        } else {
            "tv/old.mkv"
        });
        Self {
            dir,
            db,
            op,
            movie,
            oldpath,
            destination,
        }
    }
    fn bin(&self) -> PathBuf {
        self.dir.0.join("bin")
    }
    /// `bin/<series or movie folder name>/<path relative to that folder>`.
    fn recycled(&self, bin: &Path) -> PathBuf {
        bin.join(if self.movie { "movies" } else { "tv" })
            .join("old.mkv")
    }
    fn artifact(&self) -> PathBuf {
        PathBuf::from(&self.oldpath)
            .parent()
            .unwrap()
            .join(format!(".hrrdarr-replaced-{}", self.op))
            .join("original")
    }
    fn history_media(&self) -> &'static str {
        if self.movie { "movie" } else { "episode" }
    }
    /// Process restart: the single local owner is released before the database is reopened.
    async fn reopen(self) -> Self {
        let Self {
            dir,
            db,
            op,
            movie,
            oldpath,
            destination,
        } = self;
        assert_eq!(Arc::strong_count(&db), 1, "no task still owns the database");
        drop(db);
        let db = dir.database().await;
        Self {
            dir,
            db,
            op,
            movie,
            oldpath,
            destination,
        }
    }
    async fn c(&self) -> crate::db::PooledConnection {
        self.db.connect().await.unwrap()
    }
    async fn crash_after_transfer(&self, op: &str) {
        let marker = self.dir.0.file_name().unwrap().to_str().unwrap();
        recycle::arm_crash(marker);
        let crashed = execute_owned(&self.db, op).await;
        recycle::disarm_crash(marker);
        assert!(crashed.is_err(), "expected interruption of {op}");
    }
    async fn startup_pass(&self) {
        let (_, refresh) = crate::providers::router_with_refresh(self.db.clone(), None);
        let _driver = crate::commands::start_driven(self.db.clone(), refresh)
            .await
            .unwrap();
        // Startup may stop observing after ten seconds; the owned pass must actually finish.
        wait_permit_released(self.db.permit_id(), Some(&self.db), None).await;
    }
}

pub(super) async fn upgrades() {
    recycled_upgrade_both_domains().await;
    no_bin_keeps_permanent_retirement().await;
    replaced_files_retire_their_metadata_documents().await;
    crash_between_commit_and_recycle_rolls_forward().await;
    crash_after_rename_before_commit_rolls_forward_at_worker_startup().await;
    failed_commit_preserves_original_in_place_and_bin_untouched().await;
    same_path_replacement_recycles_the_exchanged_original().await;
    cross_device_bin_copies_verifies_then_removes_artifact().await;
    missing_or_unwritable_bin_retains_artifact_and_reports().await;
}

async fn recycled_upgrade_both_domains() {
    for movie in [false, true] {
        let mut case = Case::new(movie, None).await;
        // The bin lives beside, not inside, the library folders.
        let bin = case.bin();
        std::fs::create_dir(&bin).unwrap();
        configure(
            &case.db,
            if movie {
                MediaDomain::Movies
            } else {
                MediaDomain::Tv
            },
            &bin,
        )
        .await;
        // A movie upgrade rewrites the file row in place, so no DELETE reaches the notification
        // trigger; the in-place rewrite must emit the upgrade file-delete event itself. (An
        // episode upgrade inserts a new file row and leaves the old one for later cleanup.)
        let domain = if movie { "movies" } else { "tv" };
        let setup = case.c().await;
        setup
            .execute_batch(&format!(
                "INSERT INTO notifications(id,name,implementation,settings_json,created_at,updated_at) VALUES('00000000-0000-4000-8000-000000000001','Upgrades','webhook','{{}}',1,1);
                 INSERT INTO notification_scopes(notification_id,media_type,on_file_delete_for_upgrade) VALUES('00000000-0000-4000-8000-000000000001','{domain}',1);"
            ))
            .await
            .unwrap();
        drop(setup);
        let original_inode = std::fs::metadata(&case.oldpath).unwrap().ino();
        let done = execute_owned(&case.db, &case.op).await.unwrap();
        assert_eq!(done.status, "complete");
        assert_eq!(
            done.message,
            "Replacement imported; original moved to the recycle bin"
        );
        if movie {
            let c = case.c().await;
            assert_eq!(
                scalar(&c, &format!("SELECT count(*) FROM notification_events WHERE kind='file_delete' AND scope='movies' AND subject_id=1 AND json_extract(payload_json,'$.reason')='Upgrade' AND json_extract(payload_json,'$.path')='{}'", case.oldpath)).await,
                1,
                "one upgrade file-delete event naming the retired path: {:?}",
                text(&c, "SELECT group_concat(kind||scope||payload_json,' ; ') FROM notification_events").await
            );
        }
        let recycled = case.recycled(&bin);
        assert_eq!(std::fs::read(&recycled).unwrap(), b"original-media");
        assert_eq!(
            std::fs::metadata(&recycled).unwrap().ino(),
            original_inode,
            "same-device recycling is one rename of the original inode"
        );
        assert!(!Path::new(&case.oldpath).exists());
        assert!(
            !case.artifact().parent().unwrap().exists(),
            "neither a library copy nor its private directory remains"
        );
        if !movie {
            // The retired record is a receipt, not a file to rename.
            let c = case.c().await;
            let series = scalar(&c, "SELECT series_id FROM episode_files WHERE id=1").await;
            let plan = crate::naming::plan::compute_tv(&case.db, vec![series], None, None, true)
                .await
                .unwrap();
            let planned: Vec<i64> = plan.files.iter().map(|file| file.file_id).collect();
            assert!(!planned.is_empty() && !planned.contains(&1), "{planned:?}");
            retired_record_follows_only_its_series_folder(&c).await;
        }
        assert_eq!(
            std::fs::read(&case.destination).unwrap(),
            b"new-media-content"
        );
        let c = case.c().await;
        assert_eq!(
            text(&c, &format!("SELECT phase||':'||transfer||':'||coalesce(error_code,'') FROM upgrade_recycles WHERE media_type='{domain}' AND old_file_id=1")).await,
            Some("complete:rename:".into())
        );
        // Typed history: the movie row cannot select the episode with the same numeric ID.
        let (column, other) = if movie {
            ("movie_id", "episode_id")
        } else {
            ("episode_id", "movie_id")
        };
        assert_eq!(
            scalar(&c, &format!("SELECT count(*) FROM upgrade_recycle_history WHERE media_type='{}' AND {column}=1 AND {other} IS NULL AND file_id=1 AND reason='upgrade' AND path='{}' AND recycle_path='{}'", case.history_media(), case.oldpath, recycled.to_str().unwrap())).await,
            1
        );
        // History API exposes it under the deletion origin with reason `upgrade`.
        let app = crate::history::router(case.db.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let bytes = reqwest::Client::builder()
            .no_proxy()
            .build()
            .unwrap()
            .get(format!(
                "http://{address}/api/v1/history?media_type={domain}"
            ))
            .send()
            .await
            .unwrap()
            .bytes()
            .await
            .unwrap();
        let page: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        server.abort();
        let _ = server.await;
        // The grab, its import and the retired original.
        assert_eq!(page["total"], 3, "{page}");
        let event = page["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["origin"] == "native_deletion")
            .unwrap_or_else(|| panic!("{page}"))
            .clone();
        assert_eq!(event["reason"], "upgrade");
        assert_eq!(event["event_type"], "file_deleted");
        assert_eq!(
            event["target"],
            serde_json::json!({"media_type": case.history_media(), "id": 1})
        );
        assert_eq!(
            event["file"],
            serde_json::json!({"media_type": domain, "id": 1})
        );
        assert_eq!(event["recycle_path"], recycled.to_str().unwrap());
        // Rerunning a completed import is a no-op: no second transfer or history row.
        drop(c);
        case = case.reopen().await;
        assert_eq!(
            execute_owned(&case.db, &case.op).await.unwrap().status,
            "complete"
        );
        let c = case.c().await;
        assert_eq!(
            scalar(&c, "SELECT count(*) FROM upgrade_recycle_history").await,
            1
        );
        assert_eq!(std::fs::read(&recycled).unwrap(), b"original-media");
    }
}

async fn no_bin_keeps_permanent_retirement() {
    for movie in [false, true] {
        let case = Case::new(movie, None).await;
        let done = execute_owned(&case.db, &case.op).await.unwrap();
        assert_eq!(done.status, "complete");
        // Reasoning: unchanged pre-0061 behaviour; the original stays in its private artifact.
        assert_eq!(
            done.message,
            "Replacement imported; original bytes retained in private recovery artifact"
        );
        assert_eq!(std::fs::read(case.artifact()).unwrap(), b"original-media");
        assert!(!Path::new(&case.oldpath).exists());
        assert!(!case.bin().exists());
        let c = case.c().await;
        assert_eq!(scalar(&c, "SELECT count(*) FROM upgrade_recycles").await, 0);
        assert_eq!(
            scalar(&c, "SELECT count(*) FROM upgrade_recycle_history").await,
            0
        );
        assert_eq!(
            text(&c, "SELECT retirement_state FROM rss_candidate_imports").await,
            Some("quarantined".into())
        );
    }
}

/// The metadata documents describing a replaced original retire with it (#126): a movie upgrade
/// reuses the file row with the new path, and a TV upgrade moves the old row into its recovery
/// artifact, so in neither domain may the old file's documents follow the row. A document about
/// another file is untouched.
async fn replaced_files_retire_their_metadata_documents() {
    for movie in [false, true] {
        let case = Case::new(movie, None).await;
        let c = case.c().await;
        let (media, other) = if movie {
            ("movies", case.dir.path("movies/other.mkv"))
        } else {
            ("tv", case.dir.path("tv/other.mkv"))
        };
        let hash = "0".repeat(64);
        for (doc, described) in [
            (case.oldpath.replace(".mkv", ".nfo"), case.oldpath.clone()),
            (other.replace(".mkv", ".nfo"), other.clone()),
        ] {
            c.execute(
                "INSERT INTO metadata_files(path,media_type,implementation,owner_id,sha256,media_path,written_at)
                 VALUES(?,?,'kodi',1,?,?,0)",
                params![doc, media, hash.clone(), described],
            )
            .await
            .unwrap();
        }
        let done = execute_owned(&case.db, &case.op).await.unwrap();
        assert_eq!(done.status, "complete");
        let retired = format!(
            "SELECT count(*) FROM metadata_files WHERE retired=1 AND media_path='{}'",
            case.oldpath
        );
        assert_eq!(scalar(&c, &retired).await, 1, "movie={movie}");
        assert_eq!(
            scalar(
                &c,
                &format!(
                    "SELECT count(*) FROM metadata_files WHERE retired=0 AND media_path='{other}'"
                )
            )
            .await,
            1,
            "movie={movie}"
        );
        assert_ne!(case.destination, case.oldpath);
    }
}

async fn crash_between_commit_and_recycle_rolls_forward() {
    for movie in [false, true] {
        let mut case = Case::new(movie, None).await;
        let bin = case.bin();
        std::fs::create_dir(&bin).unwrap();
        configure(
            &case.db,
            if movie {
                MediaDomain::Movies
            } else {
                MediaDomain::Tv
            },
            &bin,
        )
        .await;
        let c = case.c().await;
        // The import commits and quarantines the original, then dies before recording intent.
        c.execute_batch("CREATE TRIGGER injected_recycle_intent BEFORE INSERT ON upgrade_recycles BEGIN SELECT RAISE(ABORT,'injected crash before recycle intent'); END;").await.unwrap();
        assert!(execute_owned(&case.db, &case.op).await.is_err());
        assert_eq!(
            status(case.db.clone(), &case.op).await.unwrap().status,
            "committed"
        );
        assert_eq!(std::fs::read(case.artifact()).unwrap(), b"original-media");
        assert!(!case.recycled(&bin).exists());
        c.execute_batch("DROP TRIGGER injected_recycle_intent;")
            .await
            .unwrap();
        drop(c);
        // Restart, then resume the same operation: it rolls forward to the recycled state.
        case = case.reopen().await;
        assert_eq!(
            execute_owned(&case.db, &case.op).await.unwrap().status,
            "complete"
        );
        assert_eq!(
            std::fs::read(case.recycled(&bin)).unwrap(),
            b"original-media"
        );
        assert!(!case.artifact().exists());
        let c = case.c().await;
        assert_eq!(
            text(&c, "SELECT phase FROM upgrade_recycles").await,
            Some("complete".into())
        );
        assert_eq!(
            scalar(&c, "SELECT count(*) FROM upgrade_recycle_history").await,
            1
        );
        assert_eq!(scalar(&c, "SELECT count(*) FROM import_history").await, 1);
    }
}
async fn crash_after_rename_before_commit_rolls_forward_at_worker_startup() {
    for movie in [false, true] {
        let mut case = Case::new(movie, None).await;
        let bin = case.bin();
        std::fs::create_dir(&bin).unwrap();
        configure(
            &case.db,
            if movie {
                MediaDomain::Movies
            } else {
                MediaDomain::Tv
            },
            &bin,
        )
        .await;
        case.crash_after_transfer(&case.op).await;
        // The rename happened; the journal still says admitted and no history exists.
        assert_eq!(
            std::fs::read(case.recycled(&bin)).unwrap(),
            b"original-media"
        );
        assert!(!case.artifact().exists());
        let c = case.c().await;
        assert_eq!(
            text(&c, "SELECT phase FROM upgrade_recycles").await,
            Some("admitted".into())
        );
        assert_eq!(
            scalar(&c, "SELECT count(*) FROM upgrade_recycle_history").await,
            0
        );
        // The import cannot complete while its recycle is unsettled.
        assert!(
            c.execute(
                "UPDATE import_journal SET phase='complete' WHERE operation_id=?",
                [case.op.clone()]
            )
            .await
            .is_err()
        );
        drop(c);
        // Real worker startup reconciles the journal against disk and rolls forward.
        case = case.reopen().await;
        let (_, refresh) = crate::providers::router_with_refresh(case.db.clone(), None);
        let runtime = crate::commands::start(case.db.clone(), refresh)
            .await
            .unwrap();
        runtime.shutdown().await;
        let c = case.c().await;
        assert_eq!(
            text(&c, "SELECT phase||':'||transfer FROM upgrade_recycles").await,
            Some("complete:rename".into())
        );
        assert_eq!(
            scalar(&c, "SELECT count(*) FROM upgrade_recycle_history").await,
            1
        );
        // The import's own resume then completes without a second transfer or event.
        assert_eq!(
            execute_owned(&case.db, &case.op).await.unwrap().status,
            "complete"
        );
        assert_eq!(
            scalar(&c, "SELECT count(*) FROM upgrade_recycle_history").await,
            1
        );
        assert_eq!(
            std::fs::read(case.recycled(&bin)).unwrap(),
            b"original-media"
        );
    }
}

#[test]
fn interrupted_recycle_never_credits_changed_bytes_or_unlinks_an_unproven_artifact() {
    run_bounded("upgrade_recycle_integrity", async {
        for movie in [false, true] {
            for mutation in [
                "rename",
                "link",
                "symlink",
                "missing",
                "directory",
                "legacy",
                "replacement",
            ] {
                phase(mutation);
                let case = Case::new(movie, None).await;
                let bin = case.bin();
                std::fs::create_dir(&bin).unwrap();
                configure(
                    &case.db,
                    if movie {
                        MediaDomain::Movies
                    } else {
                        MediaDomain::Tv
                    },
                    &bin,
                )
                .await;
                case.crash_after_transfer(&case.op).await;
                let recycled = case.recycled(&bin);
                let artifact = case.artifact();
                let retained = case.dir.0.join("retained");
                match mutation {
                    "legacy" => {
                        std::fs::hard_link(&recycled, &artifact).unwrap();
                        owned_cases::remove_legacy_digest(&*case.c().await, &case.op).await;
                    }
                    "replacement" => {
                        std::fs::hard_link(&recycled, &artifact).unwrap();
                        owned_cases::rewrite_original(
                            Path::new(&case.destination),
                            b"bad-media-content",
                        );
                    }
                    "link" | "rename" => {
                        if mutation == "link" {
                            std::fs::hard_link(&recycled, &artifact).unwrap();
                        }
                        owned_cases::rewrite_original(&recycled, b"impostor-media");
                    }
                    "directory" => {
                        let parent = artifact.parent().unwrap();
                        // A normal disk can immediately reuse the empty directory's inode.
                        std::fs::remove_dir(parent).unwrap();
                        std::fs::create_dir(parent).unwrap();
                        std::fs::hard_link(&recycled, &artifact).unwrap();
                    }
                    _ => {
                        std::fs::rename(&recycled, &retained).unwrap();
                        if mutation == "symlink" {
                            std::os::unix::fs::symlink(&retained, &recycled).unwrap();
                        }
                    }
                }
                let case = case.reopen().await;
                case.startup_pass().await;
                let c = case.c().await;
                assert_eq!(scalar(&c, "SELECT count(*) FROM upgrade_recycles WHERE phase='admitted' AND recovery_attempts=1").await, 1, "{movie} {mutation}");
                assert!(execute_owned(&case.db, &case.op).await.is_err());
                assert_eq!(
                    scalar(&c, "SELECT count(*) FROM upgrade_recycle_history").await,
                    0
                );
                assert_eq!(scalar(&c, "SELECT count(*) FROM import_history").await, 1);
                assert_eq!(
                    std::fs::read(&case.destination).unwrap(),
                    if mutation == "replacement" {
                        b"bad-media-content"
                    } else {
                        b"new-media-content"
                    }
                );
                match mutation {
                    "directory" | "legacy" | "replacement" => {
                        assert_eq!(std::fs::read(&artifact).unwrap(), b"original-media")
                    }
                    "link" => assert_eq!(std::fs::read(&artifact).unwrap(), b"impostor-media"),
                    "rename" => assert_eq!(std::fs::read(&recycled).unwrap(), b"impostor-media"),
                    _ => {
                        assert_eq!(recycled.is_symlink(), mutation == "symlink");
                        assert_eq!(std::fs::read(&retained).unwrap(), b"original-media");
                    }
                }
            }
        }
    });
}

#[test]
fn movie_upgrade_reaches_the_tail_on_second_startup_despite_64_due_failures() {
    run_bounded("movie_upgrade_recovery_tail", recover_upgrade_tail(true));
}

#[test]
fn tv_upgrade_reaches_the_tail_on_second_startup_despite_64_due_failures() {
    run_bounded("tv_upgrade_recovery_tail", recover_upgrade_tail(false));
}

async fn recover_upgrade_tail(movie: bool) {
    phase("seed_interrupted_upgrades");
    let case = Case::new(movie, None).await;
    let bin = case.bin();
    std::fs::create_dir(&bin).unwrap();
    let media = if movie {
        MediaDomain::Movies
    } else {
        MediaDomain::Tv
    };
    configure(&case.db, media, &bin).await;
    let c = case.c().await;
    let mut predecessors = Vec::with_capacity(64);
    // Descending original IDs stay below the new episode file IDs allocated by each commit.
    for id in (2..=65).rev() {
        let input = owned_cases::fixture_at(&case.dir, &c, movie, id).await;
        let root = Path::new(&input.destination).parent().unwrap();
        let recycled = bin.join(root.file_name().unwrap()).join("old.mkv");
        let inode = std::fs::metadata(root.join("old.mkv")).unwrap().ino();
        let op = prepare_owned(case.db.clone(), input)
            .await
            .unwrap()
            .id
            .to_string();
        case.crash_after_transfer(&op).await;
        assert_eq!(std::fs::metadata(&recycled).unwrap().ino(), inode);
        assert_eq!(std::fs::read(recycled).unwrap(), b"original-media");
        predecessors.push(op);
        progress();
    }
    // The admission timestamp is immutable and recorded in whole seconds by the import task.
    // Cross the next second once, without rewriting the trigger or depending on UUID order.
    let last = scalar(&c, "SELECT max(created_at) FROM upgrade_recycles").await;
    let next = std::time::UNIX_EPOCH + std::time::Duration::from_secs(last as u64 + 1);
    if let Ok(wait) = next.duration_since(std::time::SystemTime::now()) {
        tokio::time::sleep(wait).await;
    }
    let recycled = case.recycled(&bin);
    let inode = std::fs::metadata(&case.oldpath).unwrap().ino();
    case.crash_after_transfer(&case.op).await;
    assert_eq!(std::fs::metadata(&recycled).unwrap().ino(), inode);
    assert!(!case.artifact().exists());
    assert_eq!(scalar(&c, "SELECT count(*) FROM upgrade_recycles WHERE phase='admitted' AND recovery_attempts=0 AND recovery_next_at IS NULL").await, 65);
    assert_eq!(scalar(&c, "SELECT count(*) FROM upgrade_recycles WHERE created_at < (SELECT created_at FROM upgrade_recycles WHERE owner_id=1)").await, 64);
    assert_eq!(
        scalar(&c, "SELECT count(*) FROM upgrade_recycle_history").await,
        0
    );
    c.execute_batch(
        "CREATE TRIGGER stall_predecessors BEFORE INSERT ON upgrade_recycle_history
         WHEN EXISTS (SELECT 1 FROM upgrade_recycles WHERE id=NEW.recycle_id AND owner_id BETWEEN 2 AND 65)
         BEGIN SELECT RAISE(ABORT,'injected predecessor history failure'); END;"
    ).await.unwrap();
    drop(c);

    phase("first_startup_defers_the_prefix");
    let case = case.reopen().await;
    case.startup_pass().await;
    let c = case.c().await;
    assert_eq!(scalar(&c, "SELECT count(*) FROM upgrade_recycles WHERE owner_id<>1 AND phase='admitted' AND recovery_attempts=1 AND recovery_next_at IS NOT NULL").await, 64);
    assert_eq!(scalar(&c, "SELECT count(*) FROM upgrade_recycles WHERE owner_id=1 AND phase='admitted' AND recovery_attempts=0 AND recovery_next_at IS NULL").await, 1);
    assert_eq!(
        scalar(&c, "SELECT count(*) FROM upgrade_recycle_history").await,
        0
    );
    drop(c);

    phase("second_startup_prioritizes_the_unattempted_tail");
    let case = case.reopen().await;
    let c = case.c().await;
    // All 65 are eligible again: backoff alone cannot make the tail pass this test.
    let force_due =
        "UPDATE upgrade_recycles SET recovery_next_at=0 WHERE owner_id<>1 AND phase='admitted'";
    assert_eq!(c.execute(force_due, ()).await.unwrap(), 64);
    case.startup_pass().await;
    assert_eq!(scalar(&c, "SELECT count(*) FROM upgrade_recycles WHERE phase='admitted' AND recovery_attempts=2 AND recovery_next_at>0").await, 63);
    assert_eq!(scalar(&c, "SELECT count(*) FROM upgrade_recycles WHERE phase='admitted' AND recovery_attempts=1 AND recovery_next_at=0").await, 1);
    assert_eq!(text(&c, "SELECT phase||':'||transfer FROM upgrade_recycles WHERE owner_id=1 AND error_code IS NULL").await.as_deref(), Some("complete:rename"));
    assert_eq!(
        status(case.db.clone(), &case.op).await.unwrap().status,
        "committed"
    );
    let association = if movie {
        "SELECT f.path FROM movie_files f JOIN import_history h ON h.movie_file_id=f.id
         WHERE f.movie_id=1 AND f.id=1 AND h.movie_id=1 AND h.destination=f.path"
    } else {
        "SELECT f.path FROM episodes e JOIN episode_files f ON f.id=e.episode_file_id AND f.series_id=e.series_id
         JOIN import_history h ON h.episode_file_id=f.id
         WHERE e.id=1 AND f.id<>1 AND h.episode_id=1 AND h.destination=f.path"
    };
    assert_eq!(
        text(&c, association).await.as_deref(),
        Some(case.destination.as_str())
    );
    assert_eq!(
        std::fs::read(&case.destination).unwrap(),
        b"new-media-content"
    );
    assert_eq!(std::fs::read(&recycled).unwrap(), b"original-media");
    let event = c
        .query(
            "SELECT h.media_type,h.episode_id,h.movie_id,h.path,h.recycle_path
         FROM upgrade_recycle_history h JOIN upgrade_recycles r ON r.id=h.recycle_id
         WHERE r.operation_id=? AND h.file_id=1 AND h.reason='upgrade'",
            [case.op.as_str()],
        )
        .await
        .unwrap()
        .next()
        .await
        .unwrap()
        .unwrap();
    assert_eq!(event.get::<String>(0).unwrap(), case.history_media());
    assert_eq!(event.get::<Option<i64>>(1).unwrap(), (!movie).then_some(1));
    assert_eq!(event.get::<Option<i64>>(2).unwrap(), movie.then_some(1));
    assert_eq!(event.get::<String>(3).unwrap(), case.oldpath);
    assert_eq!(event.get::<String>(4).unwrap(), recycled.to_str().unwrap());
    // Release the read snapshot before resume writes through another connection.
    drop(event);
    assert_eq!(
        scalar(&c, "SELECT count(*) FROM upgrade_recycle_history").await,
        1
    );

    let resumed = execute_owned(&case.db, &case.op).await.unwrap();
    assert_eq!(resumed.id.to_string(), case.op);
    assert_eq!(resumed.status, "complete");
    assert_eq!(std::fs::metadata(&recycled).unwrap().ino(), inode);
    assert_eq!(
        scalar(&c, "SELECT count(*) FROM upgrade_recycle_history").await,
        1
    );
    assert_eq!(scalar(&c, "SELECT count(*) FROM import_history").await, 65);

    phase("repaired_predecessors_settle_once");
    c.execute_batch("DROP TRIGGER stall_predecessors;")
        .await
        .unwrap();
    assert_eq!(c.execute(force_due, ()).await.unwrap(), 64);
    case.startup_pass().await;
    assert_eq!(scalar(&c, "SELECT count(*) FROM upgrade_recycles WHERE phase='complete' AND transfer='rename' AND error_code IS NULL").await, 65);
    assert_eq!(
        scalar(
            &c,
            "SELECT count(DISTINCT recycle_id) FROM upgrade_recycle_history"
        )
        .await,
        65
    );
    for op in predecessors {
        assert_eq!(
            execute_owned(&case.db, &op).await.unwrap().status,
            "complete"
        );
        progress();
    }
    assert_eq!(
        scalar(&c, "SELECT count(*) FROM upgrade_recycle_history").await,
        65
    );
    assert_eq!(scalar(&c, "SELECT count(*) FROM import_history").await, 65);
}

async fn failed_commit_preserves_original_in_place_and_bin_untouched() {
    for movie in [false, true] {
        let mut case = Case::new(movie, None).await;
        let bin = case.bin();
        std::fs::create_dir(&bin).unwrap();
        configure(
            &case.db,
            if movie {
                MediaDomain::Movies
            } else {
                MediaDomain::Tv
            },
            &bin,
        )
        .await;
        let c = case.c().await;
        c.execute_batch("CREATE TRIGGER injected_upgrade_commit BEFORE INSERT ON import_history BEGIN SELECT RAISE(ABORT,'injected commit failure'); END;").await.unwrap();
        assert!(execute_owned(&case.db, &case.op).await.is_err());
        assert_eq!(std::fs::read(&case.oldpath).unwrap(), b"original-media");
        let association = if movie {
            "SELECT id FROM movie_files WHERE movie_id=1 AND path LIKE '%/movies/old.mkv'"
        } else {
            "SELECT episode_file_id FROM episodes WHERE id=1 AND episode_file_id=1"
        };
        assert_eq!(
            scalar(&c, &format!("SELECT count(*) FROM ({association})")).await,
            1
        );
        assert_eq!(std::fs::read_dir(&bin).unwrap().count(), 0, "bin untouched");
        assert_eq!(scalar(&c, "SELECT count(*) FROM upgrade_recycles").await, 0);
        c.execute_batch("DROP TRIGGER injected_upgrade_commit;")
            .await
            .unwrap();
        drop(c);
        case = case.reopen().await;
        assert_eq!(
            execute_owned(&case.db, &case.op).await.unwrap().status,
            "complete"
        );
        assert_eq!(
            std::fs::read(case.recycled(&bin)).unwrap(),
            b"original-media"
        );
    }
}

async fn same_path_replacement_recycles_the_exchanged_original() {
    for movie in [false, true] {
        let dir = Scratch::new();
        let db = dir.database().await;
        let input = super::same_path_cases::fixture(&dir, &db, movie, Mode::Copy, false).await;
        let destination = input.destination.clone();
        let original_inode = std::fs::metadata(&destination).unwrap().ino();
        let bin = dir.0.join("bin");
        std::fs::create_dir(&bin).unwrap();
        configure(&db, super::media(&input.target), &bin).await;
        let op = prepare_owned(db.clone(), input)
            .await
            .unwrap()
            .id
            .to_string();
        assert_eq!(execute_owned(&db, &op).await.unwrap().status, "complete");
        // The library pathname now holds the new bytes; the exchanged original inode is in the
        // bin under the same name, and its recovery artifact is empty.
        assert_eq!(std::fs::read(&destination).unwrap(), b"new-media-content");
        let name = Path::new(&destination).file_name().unwrap();
        let recycled = bin.join(if movie { "movies" } else { "tv" }).join(name);
        assert_eq!(std::fs::read(&recycled).unwrap(), b"original-media");
        assert_eq!(std::fs::metadata(&recycled).unwrap().ino(), original_inode);
        let artifact = Path::new(&destination)
            .parent()
            .unwrap()
            .join(format!(".hrrdarr-replaced-{op}"))
            .join("original");
        assert!(!artifact.exists());
        let c = db.connect().await.unwrap();
        assert_eq!(
            text(&c, "SELECT phase||':'||transfer FROM upgrade_recycles").await,
            Some("complete:rename".into())
        );
        assert_eq!(
            scalar(&c, "SELECT count(*) FROM upgrade_recycle_history").await,
            1
        );
    }
}

async fn cross_device_bin_copies_verifies_then_removes_artifact() {
    let shm = Path::new("/dev/shm");
    for movie in [false, true] {
        let mut case = Case::new(movie, None).await;
        if !shm.is_dir()
            || std::fs::metadata(shm).unwrap().dev()
                == std::fs::metadata(&case.dir.0).unwrap().dev()
        {
            eprintln!(
                "cross-device scratch unavailable: /dev/shm shares the temp device; not simulated"
            );
            return;
        }
        let root = shm.join(format!("hrrdarr-upgrade-recycle-{}", Uuid::new_v4()));
        struct Cleanup(PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let _cleanup = Cleanup(root.clone());
        let bin = root.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        configure(
            &case.db,
            if movie {
                MediaDomain::Movies
            } else {
                MediaDomain::Tv
            },
            &bin,
        )
        .await;
        // Crash after the verified copy is published and checkpointed, before artifact removal.
        case.crash_after_transfer(&case.op).await;
        let recycled = case.recycled(&bin);
        assert_eq!(std::fs::read(&recycled).unwrap(), b"original-media");
        assert_eq!(
            std::fs::read(case.artifact()).unwrap(),
            b"original-media",
            "the artifact is removed only after the copy is checkpointed and re-observed"
        );
        let c = case.c().await;
        assert_eq!(
            text(&c, "SELECT phase||':'||transfer FROM upgrade_recycles").await,
            Some("copied:copy".into())
        );
        drop(c);
        // Even with the checkpointed inode, size and mtime, neither name is proof of its bytes.
        for (attempt, path) in [&recycled, &case.artifact()].into_iter().enumerate() {
            owned_cases::rewrite_original(path, b"impostor-media");
            case = case.reopen().await;
            let c = case.c().await;
            c.execute(
                "UPDATE upgrade_recycles SET recovery_next_at=0 WHERE phase='copied'",
                (),
            )
            .await
            .unwrap();
            case.startup_pass().await;
            assert_eq!(
                scalar(
                    &c,
                    "SELECT recovery_attempts FROM upgrade_recycles WHERE phase='copied'"
                )
                .await,
                attempt as i64 + 1
            );
            assert!(execute_owned(&case.db, &case.op).await.is_err());
            assert_eq!(
                text(&c, "SELECT phase FROM upgrade_recycles")
                    .await
                    .as_deref(),
                Some("copied")
            );
            assert_eq!(
                scalar(&c, "SELECT count(*) FROM upgrade_recycle_history").await,
                0
            );
            assert_eq!(std::fs::read(path).unwrap(), b"impostor-media");
            assert!(case.artifact().is_file() && recycled.is_file());
            owned_cases::rewrite_original(path, b"original-media");
        }
        case = case.reopen().await;
        assert_eq!(
            execute_owned(&case.db, &case.op).await.unwrap().status,
            "complete"
        );
        assert!(!case.artifact().exists());
        assert_ne!(
            std::fs::metadata(&recycled).unwrap().dev(),
            std::fs::metadata(&case.dir.0).unwrap().dev()
        );
        assert_eq!(std::fs::read(&recycled).unwrap(), b"original-media");
        let c = case.c().await;
        assert_eq!(
            text(
                &c,
                "SELECT phase||':'||transfer||':'||coalesce(error_code,'') FROM upgrade_recycles"
            )
            .await,
            Some("complete:copy:".into())
        );
        let leftovers = std::fs::read_dir(recycled.parent().unwrap())
            .unwrap()
            .filter(|e| {
                e.as_ref()
                    .unwrap()
                    .file_name()
                    .to_str()
                    .unwrap()
                    .starts_with(crate::recycle_bin::fsops::PARTIAL_PREFIX)
            })
            .count();
        assert_eq!(leftovers, 0, "no private partial copy remains");
    }
}

async fn missing_or_unwritable_bin_retains_artifact_and_reports() {
    use std::os::unix::fs::PermissionsExt;
    for (movie, unwritable) in [(false, false), (true, false), (false, true), (true, true)] {
        let case = Case::new(movie, None).await;
        let bin = case.bin();
        std::fs::create_dir(&bin).unwrap();
        let media = if movie {
            MediaDomain::Movies
        } else {
            MediaDomain::Tv
        };
        configure(&case.db, media, &bin).await;
        if unwritable {
            std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o555)).unwrap();
            if std::fs::create_dir(bin.join("probe")).is_ok() {
                std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
                eprintln!("privileged runner can write mode 0555; unwritable bin not established");
                continue;
            }
        } else {
            // The configured bin disappeared (for example an unmounted share).
            std::fs::remove_dir(&bin).unwrap();
        }
        let scope = if movie { "movies" } else { "tv" };
        let health = format!(
            "SELECT generation FROM health_checks WHERE check_key='recycle_bin' AND scope='{scope}'"
        );
        let before = scalar(&*case.c().await, &health).await;
        let done = execute_owned(&case.db, &case.op).await.unwrap();
        if unwritable {
            std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        assert_eq!(
            done.status, "complete",
            "a bin failure never blocks the import"
        );
        assert_eq!(
            done.message,
            "Replacement imported; recycling the original failed, bytes retained in private recovery artifact"
        );
        assert_eq!(
            std::fs::read(case.artifact()).unwrap(),
            b"original-media",
            "no data loss: the artifact keeps the replaced bytes"
        );
        let c = case.c().await;
        assert_eq!(
            text(&c, "SELECT phase||':'||error_code FROM upgrade_recycles").await,
            Some(if unwritable {
                "retained:recycle_bin_unwritable".into()
            } else {
                "retained:recycle_bin_unavailable".into()
            })
        );
        assert_eq!(
            scalar(&c, "SELECT count(*) FROM upgrade_recycle_history").await,
            0
        );
        // The domain's recycle-bin health check is marked for re-evaluation.
        assert!(scalar(&c, &health).await > before);
        if !unwritable {
            assert!(
                !bin.exists(),
                "a missing bin is never created by retirement"
            );
        }
    }
}

#[test]
fn copied_recovery_requires_verified_bytes_for_terminal_outcomes() {
    use std::os::unix::fs::PermissionsExt;
    run_bounded("copied_recovery", async {
        for denied in [false, true] {
            let case = Case::new(false, None).await;
            let bin = case.bin();
            std::fs::create_dir(&bin).unwrap();
            configure(&case.db, MediaDomain::Tv, &bin).await;
            let modified = std::fs::metadata(&case.oldpath)
                .unwrap()
                .modified()
                .unwrap();
            case.crash_after_transfer(&case.op).await;
            let copy = case.recycled(&bin);
            let original = case.artifact();
            // Simulate a checkpointed copy on one scratch device. Restore the
            // source inode and its pre-rename mtime, then publish a distinct inode.
            std::fs::rename(&copy, &original).unwrap();
            std::fs::File::open(&original)
                .unwrap()
                .set_modified(modified)
                .unwrap();
            std::fs::copy(&original, &copy).unwrap();
            let meta = std::fs::metadata(&copy).unwrap();
            let c = case.c().await;
            c.execute("UPDATE upgrade_recycles SET phase='copied',transfer='copy',dest_dev=?,dest_ino=? WHERE phase='admitted'", [meta.dev().to_string(), meta.ino().to_string()]).await.unwrap();
            let parent = original.parent().unwrap();
            let permissions = std::fs::metadata(parent).unwrap().permissions();
            if denied {
                std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o500)).unwrap();
                if std::fs::File::create(parent.join("probe")).is_ok() {
                    std::fs::set_permissions(parent, permissions).unwrap();
                    eprintln!("privileged runner bypasses directory write denial");
                    continue;
                }
            } else {
                std::fs::remove_file(&copy).unwrap();
                owned_cases::rewrite_original(&original, b"impostor-media");
                assert!(execute_owned(&case.db, &case.op).await.is_err());
                assert_eq!(
                    text(&c, "SELECT phase FROM upgrade_recycles")
                        .await
                        .as_deref(),
                    Some("copied")
                );
                owned_cases::rewrite_original(&original, b"original-media");
            }
            let result = execute_owned(&case.db, &case.op).await;
            if denied {
                std::fs::set_permissions(parent, permissions).unwrap();
            }
            assert_eq!(result.unwrap().status, "complete");
            assert_eq!(std::fs::read(original).unwrap(), b"original-media");
            if denied {
                assert_eq!(std::fs::read(copy).unwrap(), b"original-media");
            }
            assert_eq!(
                text(&c, "SELECT phase||':'||error_code FROM upgrade_recycles")
                    .await
                    .as_deref(),
                Some(if denied {
                    "complete:recycle_source_retained"
                } else {
                    "retained:recycled_copy_missing"
                })
            );
            assert_eq!(
                scalar(&c, "SELECT count(*) FROM upgrade_recycle_history").await,
                i64::from(denied)
            );
        }
    });
}

#[test]
fn recycle_budget_yields_between_oversized_rows_without_backoff() {
    run_bounded("recycle_budget", async {
        let case = Case::new(false, None).await;
        let bin = case.bin();
        std::fs::create_dir(&bin).unwrap();
        configure(&case.db, MediaDomain::Tv, &bin).await;
        let c = case.c().await;
        let input = owned_cases::fixture_at(&case.dir, &c, false, 2).await;
        let op = prepare_owned(case.db.clone(), input)
            .await
            .unwrap()
            .id
            .to_string();
        case.crash_after_transfer(&op).await;
        case.crash_after_transfer(&case.op).await;
        for expected in [1, 2] {
            let guard = acquire_deletion_guard(&case.db, "budget").unwrap();
            recycle::recover_with_budget(&case.db, &guard, 1)
                .await
                .unwrap();
            drop(guard);
            assert_eq!(
                scalar(
                    &c,
                    "SELECT count(*) FROM upgrade_recycles WHERE phase='complete'"
                )
                .await,
                expected
            );
            assert_eq!(scalar(&c, "SELECT count(*) FROM upgrade_recycles WHERE phase='admitted' AND recovery_next_at=0 AND recovery_attempts=0").await, 2 - expected);
        }
    });
}
