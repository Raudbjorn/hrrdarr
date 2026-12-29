#[path = "owned_tests.rs"]
mod owned_cases;
#[path = "recycle_tests.rs"]
mod recycle_cases;
#[path = "same_path_tests.rs"]
mod same_path_cases;
use super::*;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
struct Scratch(std::path::PathBuf);
impl Scratch {
    fn new() -> Self {
        progress();
        let path = std::env::temp_dir().join(format!("hrrdarr-import-recovery-{}", Uuid::new_v4()));
        std::fs::create_dir(&path).unwrap();
        for p in ["tv", "movies", "downloads"] {
            std::fs::create_dir(path.join(p)).unwrap();
        }
        Self(path)
    }
    fn path(&self, p: &str) -> String {
        self.0.join(p).to_str().unwrap().to_owned()
    }
    async fn database(&self) -> Arc<Database> {
        progress();
        Arc::new(Database::open_local(self.0.join("db")).await.unwrap())
    }
    async fn setup(&self, db: &Database) {
        db.connect().await.unwrap().execute_batch(&format!("INSERT INTO series(id,title,path)VALUES(1,'TV','{}');INSERT INTO seasons(series_id,number)VALUES(1,1);INSERT INTO episodes(id,series_id,season,number,title)VALUES(1,1,1,1,'Episode');INSERT INTO movie_metadata(id,title)VALUES(1,'Movie');INSERT INTO movies(id,metadata_id,path)VALUES(1,1,'{}');",self.path("tv"),self.path("movies"))).await.unwrap();
    }
    async fn preview(&self, db: Arc<Database>, movie: bool, mode: Mode) -> String {
        std::fs::write(self.path("downloads/media.mkv"), b"verified-media-content").unwrap();
        super::preview(
            db,
            ImportInput::Typed(ManualImportRequest {
                quality_id: None,
                languages: None,
                target: if movie {
                    MediaTarget::Movie(1)
                } else {
                    MediaTarget::Episode(1)
                },
                source: self.path("downloads/media.mkv"),
                mode,
                destination: self.path(if movie {
                    "movies/media.mkv"
                } else {
                    "tv/media.mkv"
                }),
            }),
        )
        .await
        .unwrap()
        .id
        .to_string()
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::set_permissions(
            self.0.join("downloads"),
            std::fs::Permissions::from_mode(0o700),
        );
        std::fs::remove_dir_all(&self.0).unwrap();
    }
}
async fn stage_and_publish(db: &Database, id: &str, record_publish: bool) -> (Plan, Stage) {
    let c = db.connect().await.unwrap();
    let rec = load(&c, id).await.unwrap();
    let plan = rec.plan.unwrap();
    checkpoint(&c, id, "staging", None).await.unwrap();
    let stage = plan.create_stage().unwrap();
    checkpoint(&c, id, "staging", Some(&stage)).await.unwrap();
    let stage = plan.transfer(stage).unwrap();
    checkpoint(&c, id, "staged", Some(&stage)).await.unwrap();
    plan.publish(&stage).unwrap();
    if record_publish {
        checkpoint(&c, id, "published", Some(&stage)).await.unwrap();
    }
    (plan, stage)
}
/// Longest any test waits for the database import permit (or an owned worker) to settle. These
/// events take milliseconds; the bound only matters when a lease leaks or another test holds the
/// permit, and then the panic names the owner and phase instead of spinning (issue #40).
const PERMIT_WAIT_BUDGET: std::time::Duration = std::time::Duration::from_secs(30);
const PERMIT_POLL: std::time::Duration = std::time::Duration::from_millis(5);
thread_local! {
    // Each current-thread test runtime has independent phase diagnostics, like its database permit.
    static PHASE: std::cell::RefCell<(&'static str, Option<std::time::Instant>)> = const {
        std::cell::RefCell::new(("not_started", None))
    };
}
fn phase(name: &'static str) {
    PHASE.with(|phase| {
        let mut current = phase.borrow_mut();
        if let Some(since) = current.1 {
            eprintln!("{}", serde_json::json!({"event":"import_test_phase","phase":current.0,"elapsed_ms":since.elapsed().as_millis()}));
        }
        *current = (name, Some(std::time::Instant::now()));
    });
    progress();
}
fn current_phase() -> &'static str {
    PHASE.with(|phase| phase.borrow().0)
}
/// Describes who holds the permit, without private paths: the owning operation (or `foreign`
/// when it is not this test's), the journal phase and how many database handles remain alive.
async fn permit_diagnostics(
    what: &str,
    permit_id: u64,
    db: Option<&Arc<Database>>,
    operation: Option<&str>,
    waited: std::time::Duration,
) -> String {
    let owner = PERMITS
        .lock()
        .map(|permits| permits.get(&permit_id).cloned())
        .unwrap_or_else(|_| Some("poisoned".into()));
    let ownership = match (&owner, operation) {
        (None, _) => "none",
        (Some(owner), Some(own)) if owner == own => "this_operation",
        (Some(_), _) => "foreign_or_unrelated",
    };
    let journal = match (db, operation) {
        (Some(db), Some(operation)) => match db.connect().await {
            Ok(c) => match load(&c, operation).await {
                Ok(r) => format!(
                    "phase={} error={:?} path_failure={:?}",
                    r.phase, r.error, r.path_failure
                ),
                Err(e) => format!("unreadable code={}", e.code()),
            },
            Err(_) => "connect_failed".into(),
        },
        _ => "not_applicable".into(),
    };
    format!(
        "{what}: waited {} ms; test_phase={} executing={} permit_owner={:?} ownership={ownership} journal=[{journal}] db_handles={:?}",
        waited.as_millis(),
        current_phase(),
        permit_held(permit_id),
        owner,
        db.map(Arc::strong_count),
    )
}
/// Waits for the execution permit to be released, with a deadline and ownership diagnostics.
async fn wait_permit_released(permit_id: u64, db: Option<&Arc<Database>>, operation: Option<&str>) {
    let started = std::time::Instant::now();
    while permit_held(permit_id) {
        if started.elapsed() >= PERMIT_WAIT_BUDGET {
            panic!(
                "{}",
                permit_diagnostics(
                    "permit not released",
                    permit_id,
                    db,
                    operation,
                    started.elapsed()
                )
                .await
            );
        }
        tokio::time::sleep(PERMIT_POLL).await;
    }
}
/// Asserts that a finished (successful or failed) execute left no lease behind. `execute` awaits
/// its worker task, whose future (and permit) tokio drops before waking the joiner, so this is
/// checked immediately: a lease still held here is a leak, not a race (issue #40).
async fn assert_released(db: &Arc<Database>, operation: &str) {
    if permit_held(db.permit_id()) {
        panic!(
            "{}",
            permit_diagnostics(
                "lease leaked after execute returned",
                db.permit_id(),
                Some(db),
                Some(operation),
                std::time::Duration::ZERO
            )
            .await
        );
    }
}
/// Longest a recovery test may go without fixture progress (a scratch directory or database
/// opened, or a phase started) before it is declared stalled. The bound is on progress, not total
/// runtime: in a full parallel library run at host load 50-125 three of these suites legitimately
/// exceeded a 600 s total deadline while still opening databases, so a total budget either fails
/// slow-but-healthy runs or is too loose to catch a stall. Each step takes seconds even then.
const STALL_BUDGET: std::time::Duration = std::time::Duration::from_secs(300);
/// Extra time the OS-thread watchdog allows before aborting the process. Synchronous filesystem
/// calls in a test body (or runtime teardown waiting on a started blocking job) keep the runtime
/// from polling its own timer, so only a thread that does not depend on the runtime can end such
/// a stall. Aborting takes the whole test binary down, which a hang would do anyway, but with the
/// phase named instead of an outer harness timeout.
const ABORT_GRACE: std::time::Duration = std::time::Duration::from_secs(60);
/// Fixture progress of one bounded test, shared with its OS-thread watchdog.
struct Progress {
    epoch: std::time::Instant,
    steps: std::sync::atomic::AtomicU64,
    last_ms: std::sync::atomic::AtomicU64,
    phase: std::sync::Mutex<&'static str>,
}
impl Progress {
    fn idle(&self) -> std::time::Duration {
        let last = self.last_ms.load(std::sync::atomic::Ordering::Acquire);
        self.epoch
            .elapsed()
            .saturating_sub(std::time::Duration::from_millis(last))
    }
    fn steps(&self) -> u64 {
        self.steps.load(std::sync::atomic::Ordering::Acquire)
    }
    fn phase(&self) -> &'static str {
        self.phase.lock().map_or("poisoned", |p| *p)
    }
}
thread_local! {
    // The bounded test running on this runtime thread, if any.
    static PROGRESS: std::cell::RefCell<Option<Arc<Progress>>> =
        const { std::cell::RefCell::new(None) };
}
fn progress() {
    PROGRESS.with(|p| {
        if let Some(p) = &*p.borrow() {
            p.steps.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
            p.last_ms.store(
                p.epoch.elapsed().as_millis() as u64,
                std::sync::atomic::Ordering::Release,
            );
            if let Ok(mut phase) = p.phase.lock() {
                *phase = current_phase();
            }
        }
    });
}
/// Longest runtime teardown may take after a test ends. Teardown waits for started blocking
/// jobs, so a stalled `spawn_blocking` job (the `blocking`/`leased` case) would otherwise hang
/// the test after its progress panic. Shorter than ABORT_GRACE, so a bounded teardown reports the
/// original failure before the OS-thread watchdog would abort.
const TEARDOWN_BUDGET: std::time::Duration = std::time::Duration::from_secs(30);
/// Disarms the OS-thread watchdog. It is dropped only after runtime teardown has returned, so the
/// abort deadline stays armed through teardown on every path, including a progress panic.
struct Watchdog {
    stop: Arc<std::sync::atomic::AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}
impl Drop for Watchdog {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Release);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        PROGRESS.with(|p| *p.borrow_mut() = None);
    }
}
/// Runs a test body on its own current-thread runtime so that every wait, including ones without
/// their own bound (database busy handlers, blocking filesystem jobs, awaited workers), ends with
/// the phase named once the test stops making fixture progress (issue #40):
/// * a yielding stall panics at STALL_BUDGET;
/// * teardown then gets TEARDOWN_BUDGET, after which started blocking jobs are abandoned;
/// * if the runtime thread itself is stuck (synchronous work in the body, or teardown not
///   returning), an OS thread prints a diagnostic and aborts at STALL_BUDGET + ABORT_GRACE.
fn run_bounded(test: &str, body: impl std::future::Future<Output = ()>) {
    let shared = Arc::new(Progress {
        epoch: std::time::Instant::now(),
        steps: std::sync::atomic::AtomicU64::new(0),
        last_ms: std::sync::atomic::AtomicU64::new(0),
        phase: std::sync::Mutex::new(current_phase()),
    });
    PROGRESS.with(|p| *p.borrow_mut() = Some(shared.clone()));
    progress();
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (watched, stopping, name) = (shared.clone(), stop.clone(), test.to_owned());
    let watchdog = Watchdog {
        stop,
        thread: Some(std::thread::spawn(move || {
            while !stopping.load(std::sync::atomic::Ordering::Acquire) {
                std::thread::sleep(std::time::Duration::from_millis(200));
                if watched.idle() >= STALL_BUDGET + ABORT_GRACE {
                    eprintln!(
                        "{}",
                        serde_json::json!({"event":"import_test_stall_abort","test":name,
                        "phase":watched.phase(),"idle_s":watched.idle().as_secs(),
                        "steps":watched.steps(),"elapsed_s":watched.epoch.elapsed().as_secs()})
                    );
                    std::process::abort();
                }
            }
        })),
    };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        runtime.block_on(bounded(test, &shared, body))
    }));
    let teardown = std::time::Instant::now();
    runtime.shutdown_timeout(TEARDOWN_BUDGET);
    if teardown.elapsed() >= TEARDOWN_BUDGET {
        eprintln!(
            "{}",
            serde_json::json!({"event":"import_test_teardown_abandoned","test":test,
            "phase":shared.phase(),"teardown_s":teardown.elapsed().as_secs()})
        );
    }
    drop(watchdog);
    if let Err(panic) = outcome {
        std::panic::resume_unwind(panic);
    }
}
async fn bounded(test: &str, shared: &Progress, body: impl std::future::Future<Output = ()>) {
    let mut body = std::pin::pin!(body);
    let mut check = tokio::time::interval(std::time::Duration::from_secs(1));
    loop {
        tokio::select! {
            () = &mut body => break,
            _ = check.tick() => {
                let idle = shared.idle();
                if idle >= STALL_BUDGET {
                    panic!(
                        "{test}: no fixture progress for {} s after {} steps ({} s total); test_phase={}",
                        idle.as_secs(),
                        shared.steps(),
                        shared.epoch.elapsed().as_secs(),
                        current_phase()
                    );
                }
            }
        }
    }
    phase("done");
    eprintln!(
        "{}",
        serde_json::json!({"event":"import_test_done","test":test,"elapsed_ms":shared.epoch.elapsed().as_millis(),"steps":shared.steps()})
    );
}
/// Waits for an owned background import to report `complete` and then release the permit.
async fn wait_owned_complete(db: &Arc<Database>, operation: &str) {
    let started = std::time::Instant::now();
    loop {
        let current = status(db.clone(), operation).await.unwrap();
        assert!(current.error_code.is_none());
        if current.status == "complete" {
            break;
        }
        if started.elapsed() >= PERMIT_WAIT_BUDGET {
            panic!(
                "{}",
                permit_diagnostics(
                    "owned import not complete",
                    db.permit_id(),
                    Some(db),
                    Some(operation),
                    started.elapsed()
                )
                .await
            );
        }
        tokio::time::sleep(PERMIT_POLL).await;
    }
    wait_permit_released(db.permit_id(), Some(db), Some(operation)).await;
}
async fn count(db: &Database, table: &str) -> i64 {
    db.connect()
        .await
        .unwrap()
        .query(&format!("SELECT count(*) FROM {table}"), ())
        .await
        .unwrap()
        .next()
        .await
        .unwrap()
        .unwrap()
        .get(0)
        .unwrap()
}

// The four sub-suites below once ran inside the restart test as one ~230 s silent aggregate (about
// 215 s of it: durable_path_diagnostics 42 s, owned 67 s, same_path 72 s, recycle 33 s, observed
// serially at load ~20; each opens dozens of freshly migrated databases). Each is now its own
// test so libtest reports progress per suite. Each scratch database has its own permit. Budget: each suite < 120 s on an idle
// host, < 300 s under heavy host load; the permit waits inside have their own 30 s deadlines,
// and `run_bounded` fails any of them after STALL_BUDGET without progress. Re-observed on 2026-12-14
// at load 26-37: the restart test alone took 22-28 s (10 isolated runs) and all 35 `import::`
// tests together took 231-304 s with one test thread (3 runs).
#[test]
fn durable_path_diagnostics_persist_each_failure_boundary() {
    run_bounded(
        "durable_path_diagnostics_persist_each_failure_boundary",
        async {
            phase("durable_path_diagnostics");
            durable_path_diagnostics().await;
        },
    );
}
#[test]
fn owned_replacements_preserve_originals_and_recover() {
    run_bounded("owned_replacements_preserve_originals_and_recover", async {
        phase("owned_replacements");
        owned_cases::replacements().await;
    });
}
#[test]
fn same_path_replacements_preserve_originals_and_recover() {
    run_bounded(
        "same_path_replacements_preserve_originals_and_recover",
        async {
            phase("same_path_replacements");
            same_path_cases::replacements().await;
        },
    );
}
#[test]
fn recycle_upgrades_retire_originals_after_commit() {
    run_bounded("recycle_upgrades_retire_originals_after_commit", async {
        phase("recycle_upgrades");
        recycle_cases::upgrades().await;
    });
}

#[test]
fn restart_recovers_publication_commit_and_cleanup_without_losing_sources() {
    run_bounded(
        "restart_recovers_publication_commit_and_cleanup_without_losing_sources",
        restart_recovery(),
    );
}
async fn restart_recovery() {
    phase("manual_hidden_extension_mapping");
    manual_hidden_extension_filename_preserves_explicit_mapping().await;
    phase("restart_after_publication");
    // These use the real phase helpers and reopen the owned database between interruption and
    // execute. Boundary setup stops before the next journal write; it does not mock recovery.
    for movie in [false, true] {
        let dir = Scratch::new();
        let db = dir.database().await;
        dir.setup(&db).await;
        let id = dir.preview(db.clone(), movie, Mode::Copy).await;
        let (_, stage) = stage_and_publish(&db, &id, false).await;
        let dest = dir.path(if movie {
            "movies/media.mkv"
        } else {
            "tv/media.mkv"
        });
        assert_eq!(count(&db, "import_history").await, 0);
        drop(db);
        let db = dir.database().await;
        assert_eq!(execute(db.clone(), &id).await.unwrap().status, "complete");
        assert_eq!(count(&db, "import_history").await, 1);
        assert_eq!(std::fs::read(&dest).unwrap(), b"verified-media-content");
        assert!(std::path::Path::new(&dir.path("downloads/media.mkv")).exists());
        assert_eq!(execute(db.clone(), &id).await.unwrap().status, "complete");
        assert_eq!(count(&db, "import_history").await, 1);
        assert_eq!(stage.size(), 22);
        assert_released(&db, &id).await;
        drop(db);
    }
    phase("interrupted_copy");
    // An interrupted copy can restart only after its private stage identity was recorded.
    let dir = Scratch::new();
    let db = dir.database().await;
    dir.setup(&db).await;
    let id = dir.preview(db.clone(), false, Mode::Copy).await;
    let c = db.connect().await.unwrap();
    let plan = load(&c, &id).await.unwrap().plan.unwrap();
    checkpoint(&c, &id, "staging", None).await.unwrap();
    let stage = plan.create_stage().unwrap();
    checkpoint(&c, &id, "staging", Some(&stage)).await.unwrap();
    std::fs::write(
        dir.path(&format!("tv/.hrrdarr-import-{id}/media")),
        b"partial",
    )
    .unwrap();
    drop(c);
    drop(db);
    let db = dir.database().await;
    assert_eq!(execute(db.clone(), &id).await.unwrap().status, "complete");
    assert_eq!(
        std::fs::read(dir.path("tv/media.mkv")).unwrap(),
        b"verified-media-content"
    );
    assert_released(&db, &id).await;
    drop(db);
    phase("publication_transaction_failure");
    // Transaction failure after physical publication retains both files and no partial DB rows.
    let dir = Scratch::new();
    let db = dir.database().await;
    dir.setup(&db).await;
    let id = dir.preview(db.clone(), false, Mode::Move).await;
    db.connect().await.unwrap().execute_batch("CREATE TRIGGER injected_import_failure BEFORE INSERT ON import_history BEGIN SELECT RAISE(ABORT,'scratch failure');END;").await.unwrap();
    assert!(execute(db.clone(), &id).await.is_err());
    assert_eq!(status(db.clone(), &id).await.unwrap().status, "published");
    assert_eq!(count(&db, "episode_files").await, 0);
    assert_eq!(count(&db, "file_metadata").await, 0);
    assert!(std::path::Path::new(&dir.path("downloads/media.mkv")).exists());
    db.connect()
        .await
        .unwrap()
        .execute_batch("DROP TRIGGER injected_import_failure")
        .await
        .unwrap();
    // The injected failure must not strand the lease: an unrelated file operation proceeds.
    assert_released(&db, &id).await;
    drop(acquire_deletion_guard(&db, "after-injected-failure").unwrap());
    drop(db);
    let db = dir.database().await;
    assert_eq!(execute(db.clone(), &id).await.unwrap().status, "complete");
    assert!(!std::path::Path::new(&dir.path("downloads/media.mkv")).exists());
    assert_eq!(count(&db, "import_history").await, 1);
    assert_released(&db, &id).await;
    drop(db);
    phase("changed_source_after_commit");
    // A changed source after DB commit is retained. Restoring the exact inode/content permits retry.
    let dir = Scratch::new();
    let db = dir.database().await;
    dir.setup(&db).await;
    let id = dir.preview(db.clone(), true, Mode::Move).await;
    let (plan, stage) = stage_and_publish(&db, &id, true).await;
    commit(
        &db.connect().await.unwrap(),
        &id,
        &MediaTarget::Movie(1),
        &plan,
        &stage,
        None,
    )
    .await
    .unwrap();
    std::fs::rename(
        dir.path("downloads/media.mkv"),
        dir.path("downloads/original"),
    )
    .unwrap();
    std::fs::write(dir.path("downloads/media.mkv"), b"unrelated replacement").unwrap();
    drop(db);
    let db = dir.database().await;
    assert!(execute(db.clone(), &id).await.is_err());
    assert_eq!(
        std::fs::read(dir.path("downloads/media.mkv")).unwrap(),
        b"unrelated replacement"
    );
    assert_eq!(status(db.clone(), &id).await.unwrap().status, "committed");
    std::fs::remove_file(dir.path("downloads/media.mkv")).unwrap();
    std::fs::rename(
        dir.path("downloads/original"),
        dir.path("downloads/media.mkv"),
    )
    .unwrap();
    assert_eq!(execute(db.clone(), &id).await.unwrap().status, "complete");
    assert_released(&db, &id).await;
    drop(db);
    phase("quarantine_without_checkpoint");
    // Quarantine rename completed, but source_retired was not checkpointed. Recovery finds the
    // verified quarantined inode, not the unrelated new file at the old source pathname.
    let dir = Scratch::new();
    let db = dir.database().await;
    dir.setup(&db).await;
    let id = dir.preview(db.clone(), true, Mode::Move).await;
    let (plan, stage) = stage_and_publish(&db, &id, true).await;
    let c = db.connect().await.unwrap();
    commit(&c, &id, &MediaTarget::Movie(1), &plan, &stage, None)
        .await
        .unwrap();
    let stage = plan.prepare_cleanup(stage).unwrap();
    checkpoint(&c, &id, "committed", Some(&stage))
        .await
        .unwrap();
    let _uncheckpointed = plan.retire_source(stage).unwrap();
    std::fs::write(
        dir.path("downloads/media.mkv"),
        b"unrelated recreated source",
    )
    .unwrap();
    drop(c);
    drop(db);
    let db = dir.database().await;
    assert_eq!(execute(db.clone(), &id).await.unwrap().status, "complete");
    assert_eq!(
        std::fs::read(dir.path("downloads/media.mkv")).unwrap(),
        b"unrelated recreated source"
    );
    assert_eq!(count(&db, "import_history").await, 1);
    assert_released(&db, &id).await;
    drop(db);
    phase("retired_without_completion");
    // Source unlink and stage cleanup happened, but the completion checkpoint did not.
    let dir = Scratch::new();
    let db = dir.database().await;
    dir.setup(&db).await;
    let id = dir.preview(db.clone(), false, Mode::Move).await;
    let (plan, stage) = stage_and_publish(&db, &id, true).await;
    let c = db.connect().await.unwrap();
    commit(&c, &id, &MediaTarget::Episode(1), &plan, &stage, None)
        .await
        .unwrap();
    let stage = plan.prepare_cleanup(stage).unwrap();
    checkpoint(&c, &id, "committed", Some(&stage))
        .await
        .unwrap();
    let stage = plan.retire_source(stage).unwrap();
    checkpoint(&c, &id, "committed", Some(&stage))
        .await
        .unwrap();
    let staged = dir.path(&format!("tv/.hrrdarr-import-{id}"));
    assert!(std::path::Path::new(&staged).is_dir());
    plan.cleanup(&stage).unwrap();
    assert!(!std::path::Path::new(&staged).exists());
    std::fs::write(dir.path("downloads/media.mkv"), b"new download at old path").unwrap();
    // Its subtitle belongs to that download, not to the imported video (#372).
    std::fs::write(dir.path("downloads/media.srt"), b"new subtitle").unwrap();
    c.execute(
        "UPDATE import_policies SET import_extra_files=1,revision=revision+1",
        (),
    )
    .await
    .unwrap();
    drop(c);
    drop(db);
    let db = dir.database().await;
    assert_eq!(execute(db.clone(), &id).await.unwrap().status, "complete");
    assert!(std::path::Path::new(&dir.path("downloads/media.srt")).is_file());
    assert_eq!(
        std::fs::read(dir.path("downloads/media.mkv")).unwrap(),
        b"new download at old path"
    );
    assert_eq!(count(&db, "import_history").await, 1);
    assert_released(&db, &id).await;
    drop(db);
    phase("abort_keeps_lease");
    // Aborting the async waiter does not release the database owner or execution permit while
    // its blocking filesystem job is alive (also the runtime-shutdown ownership boundary).
    let dir = Scratch::new();
    let db = dir.database().await;
    let permit_id = db.permit_id();
    let lease = acquire(&db, "lease-test").unwrap();
    let (ready_tx, ready_rx) = tokio::sync::oneshot::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    let task = tokio::spawn(async move {
        leased(&lease, move || {
            ready_tx.send(()).unwrap();
            release_rx
                .recv_timeout(PERMIT_WAIT_BUDGET)
                .expect("abort_keeps_lease: blocking job did not receive release");
            Ok(())
        })
        .await
    });
    // A blocking receive here can keep the single runtime thread from starting the job.
    tokio::time::timeout(std::time::Duration::from_secs(5), ready_rx)
        .await
        .expect("abort_keeps_lease: blocking job did not start")
        .expect("abort_keeps_lease: blocking job dropped its ready signal");
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    // A cancelled waiter must not let a deletion race the still-running file job.
    assert!(acquire_deletion_guard(&db, "during-cancellation").is_err());
    drop(db);
    assert!(Database::open_local(dir.0.join("db")).await.is_err());
    assert!(permit_held(permit_id));
    release_tx
        .send(())
        .expect("abort_keeps_lease: blocking job exited before release");
    wait_permit_released(permit_id, None, None).await;
    drop(acquire_deletion_guard(&dir.database().await, "after-cancellation").unwrap());
    phase("rescan_conflict");
    // An active rescan for the same series must reject preview->staging as a transient conflict
    // (not a permanent journal failure) and must never persist `error_code` for it -- doing so
    // would make `manual_import::run` treat a self-resolving race as a durable terminal failure.
    let dir = Scratch::new();
    let db = dir.database().await;
    dir.setup(&db).await;
    let id = dir.preview(db.clone(), false, Mode::Copy).await;
    db.connect()
        .await
        .unwrap()
        .execute(
            "INSERT INTO rescan_commands(id,media_type,series_id,priority,status,attempts,next_attempt_at,created_at) VALUES(?,'tv',1,0,'queued',0,0,0)",
            [Uuid::new_v4().to_string()],
        )
        .await
        .unwrap();
    assert_eq!(
        execute(db.clone(), &id).await.unwrap_err().code(),
        "rescan_active"
    );
    let c = db.connect().await.unwrap();
    assert_eq!(
        c.query(
            "SELECT error_code FROM import_journal WHERE operation_id=?",
            [id.clone()]
        )
        .await
        .unwrap()
        .next()
        .await
        .unwrap()
        .unwrap()
        .get::<Option<String>>(0)
        .unwrap(),
        None,
        "a transient rescan conflict must not be persisted as a durable journal failure"
    );
    // Once the rescan clears, the same untouched operation must still complete normally.
    c.execute(
        "UPDATE rescan_commands SET status='cancelled',completed_at=1 WHERE series_id=1",
        (),
    )
    .await
    .unwrap();
    drop(c);
    assert_eq!(execute(db.clone(), &id).await.unwrap().status, "complete");
    assert_released(&db, &id).await;
}

#[tokio::test]
async fn filesystem_identity_checks_reject_swaps_and_retain_unrecorded_staging() {
    // No execute() calls in this test, so it can run alongside the single-worker recovery test.
    let dir = Scratch::new();
    let db = dir.database().await;
    dir.setup(&db).await;
    let id = dir.preview(db.clone(), false, Mode::Copy).await;
    let c = db.connect().await.unwrap();
    let plan = load(&c, &id).await.unwrap().plan.unwrap();
    std::fs::rename(dir.path("tv"), dir.path("old-tv")).unwrap();
    std::fs::create_dir(dir.path("tv")).unwrap();
    // A reused directory number (or a path-derived inode) must not authorize staging.
    let mut reused = serde_json::to_value(&plan).unwrap();
    let replacement = std::fs::metadata(dir.path("tv")).unwrap();
    for field in ["root_identity", "destination_parent"] {
        reused[field]["ino"] = replacement.ino().into();
        reused[field]["dev"] = replacement.dev().into();
        // Exercise the fence even when both directories were born in one clock tick.
        reused[field]["generation"] = serde_json::json!({
            "created":{"secs_since_epoch":1,"nanos_since_epoch":0},"inode_version":null
        });
    }
    let reused: Plan = serde_json::from_value(reused).unwrap();
    assert!(reused.create_stage().is_err());
    assert!(plan.create_stage().is_err());
    assert_eq!(
        std::fs::read(dir.path("downloads/media.mkv")).unwrap(),
        b"verified-media-content"
    );
    std::fs::remove_dir(dir.path("tv")).unwrap();
    std::fs::rename(dir.path("old-tv"), dir.path("tv")).unwrap();
    let mut legacy = serde_json::to_value(&plan).unwrap();
    for field in ["root_identity", "source_parent", "destination_parent"] {
        assert!(
            legacy[field]
                .as_object_mut()
                .unwrap()
                .remove("generation")
                .is_some()
        );
    }
    let legacy: Plan = serde_json::from_value(legacy).unwrap();
    let stage = legacy.create_stage().unwrap();
    assert!(plan.create_stage().is_err());
    let stage = plan.transfer(stage).unwrap();
    std::fs::write(dir.path("tv/media.mkv"), b"unrelated destination").unwrap();
    assert!(plan.publish(&stage).is_err());
    assert_eq!(
        std::fs::read(dir.path("tv/media.mkv")).unwrap(),
        b"unrelated destination"
    );
    drop(c);
    drop(db);
    // Real same-device hardlinks retain inode identity and expose subsequent source writes.
    let dir = Scratch::new();
    let db = dir.database().await;
    dir.setup(&db).await;
    let id = dir.preview(db.clone(), false, Mode::Hardlink).await;
    let c = db.connect().await.unwrap();
    let plan = load(&c, &id).await.unwrap().plan.unwrap();
    let stage = plan.create_stage().unwrap();
    let stage = plan.transfer(stage).unwrap();
    plan.publish(&stage).unwrap();
    assert_eq!(
        std::fs::metadata(dir.path("downloads/media.mkv"))
            .unwrap()
            .ino(),
        std::fs::metadata(dir.path("tv/media.mkv")).unwrap().ino()
    );
    std::fs::write(dir.path("downloads/media.mkv"), b"concurrent writer").unwrap();
    assert!(plan.verify_destination(&stage).is_err());
    drop(c);
    drop(db);
}

async fn manual_hidden_extension_filename_preserves_explicit_mapping() {
    for movie in [false, true] {
        let dir = Scratch::new();
        let db = dir.database().await;
        dir.setup(&db).await;
        let source = dir.path("downloads/.mkv");
        std::fs::write(&source, b"explicit-media").unwrap();
        let input = ImportInput::Typed(ManualImportRequest {
            quality_id: None,
            languages: None,
            target: if movie {
                MediaTarget::Movie(1)
            } else {
                MediaTarget::Episode(1)
            },
            source,
            mode: Mode::Copy,
            destination: dir.path(if movie {
                "movies/explicit.mkv"
            } else {
                "tv/explicit.mkv"
            }),
        });
        let operation = preview(db.clone(), input).await.unwrap().id.to_string();
        assert_eq!(
            execute(db.clone(), &operation).await.unwrap().status,
            "complete"
        );
        let c = db.connect().await.unwrap();
        let title: String = c
            .query("SELECT original_release_title FROM file_metadata", ())
            .await
            .unwrap()
            .next()
            .await
            .unwrap()
            .unwrap()
            .get(0)
            .unwrap();
        assert_eq!(title, ".mkv");
    }
}

// A tool that links the same file, or a client that sets permissions, moves only the change time.
// Refusing that left an import nobody could finish, retry or remove.
#[tokio::test]
async fn a_new_link_or_mode_before_the_start_does_not_strand_an_import() {
    for mode in [Mode::Copy, Mode::Hardlink] {
        let dir = Scratch::new();
        let db = dir.database().await;
        dir.setup(&db).await;
        let op = dir.preview(db.clone(), true, mode).await;
        let source = dir.path("downloads/media.mkv");
        std::thread::sleep(std::time::Duration::from_millis(20));
        std::fs::hard_link(&source, dir.path("downloads/seeded-elsewhere")).unwrap();
        std::fs::set_permissions(&source, std::fs::Permissions::from_mode(0o640)).unwrap();
        let c = db.connect().await.unwrap();
        let plan = load(&c, &op).await.unwrap().plan.unwrap();
        let stage = plan.create_stage().unwrap();
        plan.transfer(stage).unwrap();
    }
}

async fn durable_path_diagnostics() {
    for movie in [false, true] {
        for (failure, expected) in [
            ("missing", "source_missing_precommit"),
            ("changed", "source_changed_precommit"),
            ("denied", "source_denied_precommit"),
            ("root", "root_missing_precommit"),
        ] {
            let dir = Scratch::new();
            let db = dir.database().await;
            dir.setup(&db).await;
            let op = dir.preview(db.clone(), movie, Mode::Copy).await;
            match failure {
                "missing" => std::fs::remove_file(dir.path("downloads/media.mkv")).unwrap(),
                "changed" => {
                    std::fs::rename(
                        dir.path("downloads/media.mkv"),
                        dir.path("downloads/original"),
                    )
                    .unwrap();
                    std::fs::write(dir.path("downloads/media.mkv"), b"unrelated-source").unwrap();
                }
                "denied" => std::fs::set_permissions(
                    dir.path("downloads/media.mkv"),
                    std::fs::Permissions::from_mode(0o000),
                )
                .unwrap(),
                "root" => std::fs::rename(
                    dir.path(if movie { "movies" } else { "tv" }),
                    dir.path("saved-root"),
                )
                .unwrap(),
                _ => unreachable!(),
            }
            let outcome = execute(db.clone(), &op).await;
            if failure == "denied" {
                std::fs::set_permissions(
                    dir.path("downloads/media.mkv"),
                    std::fs::Permissions::from_mode(0o600),
                )
                .unwrap();
            }
            let error = outcome.expect_err(
                "fixture must observe the requested filesystem failure, including real EACCES",
            );
            assert!(error.started_attempt());
            assert_eq!(error.path_failure_code(), Some(expected));
            let state = status(db.clone(), &op).await.unwrap();
            assert_eq!(state.path_failure_code.as_deref(), Some(expected));
            assert!(state.recovery_required);
            assert_eq!(count(&db, "import_history").await, 0);
        }
        // The durable sentinel survives failure of the precise/generic error write and restart.
        let dir = Scratch::new();
        let db = dir.database().await;
        dir.setup(&db).await;
        let op = dir.preview(db.clone(), movie, Mode::Copy).await;
        let c = db.connect().await.unwrap();
        c.execute_batch("CREATE TRIGGER path_commit_failure BEFORE INSERT ON import_history BEGIN SELECT RAISE(ABORT,'fixture commit denied');END; CREATE TRIGGER path_error_failure BEFORE UPDATE OF error_code ON import_journal WHEN NEW.error_code IS NOT NULL BEGIN SELECT RAISE(ABORT,'fixture diagnostic denied');END;").await.unwrap();
        assert!(
            execute(db.clone(), &op)
                .await
                .unwrap_err()
                .started_attempt()
        );
        let state = status(db.clone(), &op).await.unwrap();
        assert_eq!(state.status, "published");
        assert!(state.error_code.is_none());
        assert_eq!(
            state.path_failure_code.as_deref(),
            Some("unresolved_attempt")
        );
        assert!(state.recovery_required);
        c.execute_batch("DROP TRIGGER path_commit_failure; DROP TRIGGER path_error_failure;")
            .await
            .unwrap();
        drop(c);
        drop(db);
        let db = dir.database().await;
        assert!(status(db.clone(), &op).await.unwrap().recovery_required);
        let completed = execute(db.clone(), &op).await.unwrap();
        assert_eq!(completed.status, "complete");
        assert!(completed.path_failure_code.is_none());
        assert!(!completed.recovery_required);
        assert_eq!(count(&db, "import_history").await, 1);
    }
    // Distinguish a destination parent from its root, and an owned staging file from source.
    for movie in [false, true] {
        for failure in ["destination", "stage", "source_cleanup"] {
            let dir = Scratch::new();
            let db = dir.database().await;
            dir.setup(&db).await;
            let target = if movie {
                MediaTarget::Movie(1)
            } else {
                MediaTarget::Episode(1)
            };
            let root = if movie { "movies" } else { "tv" };
            std::fs::create_dir(dir.path(&format!("{root}/nested"))).unwrap();
            std::fs::write(dir.path("downloads/media.mkv"), b"verified-media-content").unwrap();
            let op = preview(
                db.clone(),
                ImportInput::Typed(ManualImportRequest {
                    quality_id: None,
                    languages: None,
                    target: if movie {
                        MediaTarget::Movie(1)
                    } else {
                        MediaTarget::Episode(1)
                    },
                    source: dir.path("downloads/media.mkv"),
                    destination: dir.path(&format!("{root}/nested/media.mkv")),
                    mode: if failure == "source_cleanup" {
                        Mode::Move
                    } else {
                        Mode::Copy
                    },
                }),
            )
            .await
            .unwrap()
            .id
            .to_string();
            let c = db.connect().await.unwrap();
            let expected = match failure {
                "destination" => {
                    std::fs::rename(
                        dir.path(&format!("{root}/nested")),
                        dir.path(&format!("{root}/saved")),
                    )
                    .unwrap();
                    std::fs::create_dir(dir.path(&format!("{root}/nested"))).unwrap();
                    "destination_changed_precommit"
                }
                "stage" => {
                    let plan = load(&c, &op).await.unwrap().plan.unwrap();
                    checkpoint(&c, &op, "staging", None).await.unwrap();
                    let stage = plan.create_stage().unwrap();
                    checkpoint(&c, &op, "staging", Some(&stage)).await.unwrap();
                    std::fs::remove_file(
                        dir.path(&format!("{root}/nested/.hrrdarr-import-{op}/media")),
                    )
                    .unwrap();
                    "stage_missing_precommit"
                }
                "source_cleanup" => {
                    let (plan, stage) = stage_and_publish(&db, &op, true).await;
                    commit(&c, &op, &target, &plan, &stage, None).await.unwrap();
                    std::fs::remove_file(dir.path("downloads/media.mkv")).unwrap();
                    "source_missing_cleanup"
                }
                _ => unreachable!(),
            };
            let error = execute(db.clone(), &op).await.unwrap_err();
            assert_eq!(error.path_failure_code(), Some(expected));
            assert_eq!(
                status(db.clone(), &op)
                    .await
                    .unwrap()
                    .path_failure_code
                    .as_deref(),
                Some(expected)
            );
            if failure == "source_cleanup" {
                assert_eq!(count(&db, "import_history").await, 1);
                assert_eq!(
                    std::fs::read(dir.path(&format!("{root}/nested/media.mkv"))).unwrap(),
                    b"verified-media-content"
                );
            }
        }
        let dir = Scratch::new();
        let db = dir.database().await;
        dir.setup(&db).await;
        let op = dir.preview(db.clone(), movie, Mode::Copy).await;
        let c = db.connect().await.unwrap();
        c.execute_batch("CREATE TRIGGER path_precise_failure BEFORE UPDATE OF error_code ON import_journal WHEN NEW.error_code IS NOT NULL BEGIN SELECT RAISE(ABORT,'fixture precise diagnostic denied');END;").await.unwrap();
        std::fs::remove_file(dir.path("downloads/media.mkv")).unwrap();
        assert_eq!(
            execute(db.clone(), &op)
                .await
                .unwrap_err()
                .path_failure_code(),
            Some("source_missing_precommit")
        );
        let state = status(db.clone(), &op).await.unwrap();
        assert!(state.error_code.is_none());
        assert_eq!(
            state.path_failure_code.as_deref(),
            Some("unresolved_attempt")
        );
        assert!(state.recovery_required);
    }
    // Every resumable phase must arm before any filesystem work, even cleanup/restoration.
    for phase in ["preview", "staging", "staged", "published", "committed"] {
        let dir = Scratch::new();
        let db = dir.database().await;
        dir.setup(&db).await;
        let op = dir.preview(db.clone(), false, Mode::Copy).await;
        let c = db.connect().await.unwrap();
        if phase != "preview" {
            if phase == "staging" {
                checkpoint(&c, &op, "staging", None).await.unwrap();
            } else {
                let (plan, stage) = stage_and_publish(&db, &op, phase != "staged").await;
                if phase == "committed" {
                    commit(&c, &op, &MediaTarget::Episode(1), &plan, &stage, None)
                        .await
                        .unwrap();
                }
            }
        }
        let before = load(&c, &op).await.unwrap();
        c.execute_batch("CREATE TRIGGER path_admission_failure BEFORE UPDATE OF generation ON health_checks WHEN NEW.check_key='remote_path_mapping' BEGIN SELECT RAISE(ABORT,'fixture generation denied');END;").await.unwrap();
        let error = execute(db.clone(), &op).await.unwrap_err();
        assert!(!error.started_attempt());
        let after = load(&c, &op).await.unwrap();
        assert_eq!(after.phase, before.phase);
        assert_eq!(after.path_failure, before.path_failure);
        assert_eq!(json(&after.stage).unwrap(), json(&before.stage).unwrap());
        assert_eq!(
            std::fs::read(dir.path("downloads/media.mkv")).unwrap(),
            b"verified-media-content"
        );
        c.execute_batch("DROP TRIGGER path_admission_failure")
            .await
            .unwrap();
        assert_eq!(execute(db.clone(), &op).await.unwrap().status, "complete");
    }
    // Cleanup completed physically, but a failed final transaction must retain uncertainty.
    let dir = Scratch::new();
    let db = dir.database().await;
    dir.setup(&db).await;
    let op = dir.preview(db.clone(), true, Mode::Move).await;
    let c = db.connect().await.unwrap();
    c.execute_batch("CREATE TRIGGER path_complete_failure BEFORE UPDATE OF phase ON import_journal WHEN NEW.phase='complete' BEGIN SELECT RAISE(ABORT,'fixture completion denied');END;").await.unwrap();
    assert!(execute(db.clone(), &op).await.is_err());
    let state = status(db.clone(), &op).await.unwrap();
    assert_eq!(state.status, "committed");
    assert_eq!(
        state.path_failure_code.as_deref(),
        Some("unresolved_attempt")
    );
    assert!(state.recovery_required);
    assert!(!std::path::Path::new(&dir.path("downloads/media.mkv")).exists());
    c.execute_batch("DROP TRIGGER path_complete_failure")
        .await
        .unwrap();
    assert_eq!(execute(db.clone(), &op).await.unwrap().status, "complete");
    // The reservation shares the actual executor permit, without pretending to be a transfer.
    let reservation = acquire_resume_guard(&db).unwrap();
    assert!(!operation_active(&op).unwrap());
    assert!(acquire(&db, &op).is_none());
    assert_eq!(
        execute(db.clone(), &op).await.unwrap_err().code(),
        "import_busy"
    );
    drop(reservation);
    let active = acquire(&db, &op).unwrap();
    assert!(operation_active(&op).unwrap());
    assert!(acquire_resume_guard(&db).is_err());
    drop(active);
}

#[tokio::test]
async fn replacement_admission_reports_progress_for_owned_and_scan_originals() {
    let dir = Scratch::new();
    for scan in [false, true] {
        let root = dir.path("tv");
        let path = dir.path("tv/original.mkv");
        std::fs::write(&path, b"original content").unwrap();
        let (tx, rx) = tokio::sync::watch::channel(());
        // Import admission crosses the blocking pool before it can persist a digest.
        WORKER_HASH
            .scope(
                tx.clone(),
                blocking(move || {
                    if scan {
                        fs::OldFile::capture_scan(1, path, serde_json::Value::Null, &root, "scan")
                    } else {
                        fs::OldFile::capture(1, path, serde_json::Value::Null, &root, "owned")
                    }
                }),
            )
            .await
            .unwrap();
        assert!(
            rx.has_changed().unwrap(),
            "original-file digest did not renew the worker deadline (scan={scan})"
        );
    }
}

#[tokio::test]
async fn manual_metadata_survives_reopen_and_rejects_invalid_choices() {
    for movie in [false, true] {
        let dir = Scratch::new();
        let db = dir.database().await;
        dir.setup(&db).await;
        let source = dir.path("downloads/no identification.mkv");
        std::fs::write(&source, b"unprobeable").unwrap();
        let input = |quality_id, languages| {
            ImportInput::Typed(ManualImportRequest {
                target: if movie {
                    MediaTarget::Movie(1)
                } else {
                    MediaTarget::Episode(1)
                },
                source: source.clone(),
                destination: dir.path(if movie {
                    "movies/file.mkv"
                } else {
                    "tv/file.mkv"
                }),
                mode: Mode::Copy,
                quality_id: Some(quality_id),
                languages: Some(languages),
            })
        };
        assert!(preview(db.clone(), input(9999, vec![1])).await.is_err());
        assert!(preview(db.clone(), input(3, vec![1, 1])).await.is_err());
        let operation = preview(db.clone(), input(3, vec![1, 2]))
            .await
            .unwrap()
            .id
            .to_string();
        drop(db);
        let db = dir.database().await;
        execute(db.clone(), &operation).await.unwrap();
        let r=db.connect().await.unwrap().query("SELECT quality_id,json_extract(revision_json,'$.version'),languages_json,media_info_json FROM file_metadata",()).await.unwrap().next().await.unwrap().unwrap();
        assert_eq!(r.get::<i64>(0).unwrap(), 3);
        assert_eq!(r.get::<i64>(1).unwrap(), 1);
        assert_eq!(r.get::<String>(2).unwrap(), "[1,2]");
        assert_eq!(r.get::<Option<String>>(3).unwrap(), None);
    }
}

#[tokio::test]
#[ignore = "requires ffmpeg and ffprobe"]
async fn manual_probe_keeps_measured_audio_and_video() {
    let dir = Scratch::new();
    let db = dir.database().await;
    dir.setup(&db).await;
    let source = dir.path("downloads/Harbor.S01E01.720p.HDTV.mkv");
    assert!(
        std::process::Command::new("ffmpeg")
            .args([
                "-loglevel",
                "error",
                "-f",
                "lavfi",
                "-i",
                "color=size=1280x720:rate=1",
                "-f",
                "lavfi",
                "-i",
                "anullsrc",
                "-t",
                "1",
                "-threads",
                "1",
                "-c:v",
                "libx264",
                "-c:a",
                "aac",
                "-metadata:s:a:0",
                "language=eng",
                &source
            ])
            .status()
            .unwrap()
            .success()
    );
    let operation = preview(
        db.clone(),
        ImportInput::Typed(ManualImportRequest {
            target: MediaTarget::Episode(1),
            source,
            destination: dir.path("tv/file.mkv"),
            mode: Mode::Copy,
            quality_id: None,
            languages: None,
        }),
    )
    .await
    .unwrap()
    .id
    .to_string();
    execute(db.clone(), &operation).await.unwrap();
    let r=db.connect().await.unwrap().query("SELECT quality_id,languages_json,json_extract(media_info_json,'$.resolution') FROM file_metadata",()).await.unwrap().next().await.unwrap().unwrap();
    assert_eq!(r.get::<i64>(0).unwrap(), 4);
    assert_eq!(r.get::<String>(1).unwrap(), "[1]");
    assert_eq!(r.get::<String>(2).unwrap(), "1280x720");
}

/// An open file, so that its inode stays its own after a move or a delete, and its read count.
struct Watched(std::fs::File);
impl Watched {
    /// Starts counting again.
    fn new(path: &str) -> Self {
        let file = std::fs::File::open(path).unwrap();
        let meta = file.metadata().unwrap();
        let mut read = fs::BYTES_READ.lock().unwrap();
        read.remove(&(meta.dev(), meta.ino()));
        Self(file)
    }
    fn passes(&self) -> u64 {
        passes(&self.0.metadata().unwrap())
    }
}
/// How many times a file was read from start to end.
fn passes(meta: &std::fs::Metadata) -> u64 {
    let read = fs::BYTES_READ.lock().unwrap();
    let bytes = read.get(&(meta.dev(), meta.ino())).copied();
    bytes.unwrap_or_default() / meta.len()
}

/// #453: an import reads its source once and what it wrote once. A hardlink reads nothing.
#[test]
fn an_import_reads_each_file_at_most_once() {
    run_bounded("import_reads", async {
        for movie in [false, true] {
            for (mode, expected) in [(Mode::Copy, 1), (Mode::Move, 1), (Mode::Hardlink, 0)] {
                let dir = Scratch::new();
                let db = dir.database().await;
                dir.setup(&db).await;
                let id = dir.preview(db.clone(), movie, mode).await;
                let source = Watched::new(&dir.path("downloads/media.mkv"));
                assert_eq!(execute(db.clone(), &id).await.unwrap().status, "complete");
                assert_eq!(source.passes(), expected, "{movie} {mode:?} source");
                let destination = dir.path(if movie {
                    "movies/media.mkv"
                } else {
                    "tv/media.mkv"
                });
                let written = std::fs::metadata(&destination).unwrap();
                assert_eq!(passes(&written), expected, "{movie} {mode:?} destination");
                let c = db.connect().await.unwrap();
                let sql = "SELECT sha256 FROM import_history WHERE operation_id=?";
                let row = c.query(sql, [id]).await.unwrap().next().await.unwrap();
                let digest: String = row.unwrap().get(0).unwrap();
                assert_eq!(digest == fs::UNREAD_DIGEST, mode == Mode::Hardlink);
            }
        }
    });
}

/// #453: a replaced file is read once, whether or not the new file takes its path.
#[test]
fn a_replacement_reads_each_file_once() {
    run_bounded("replacement_reads", async {
        for movie in [false, true] {
            for same_path in [false, true] {
                let dir = Scratch::new();
                let db = dir.database().await;
                let input = if same_path {
                    same_path_cases::fixture(&dir, &db, movie, Mode::Copy, false).await
                } else {
                    owned_cases::fixture(&dir, &db, movie, false).await
                };
                let c = db.connect().await.unwrap();
                let table = if movie {
                    "movie_files"
                } else {
                    "episode_files"
                };
                let sql = format!("SELECT path FROM {table}");
                let row = c.query(&sql, ()).await.unwrap().next().await.unwrap();
                let old: String = row.unwrap().get(0).unwrap();
                let (source, old) = (Watched::new(&input.source), Watched::new(&old));
                let destination = input.destination.clone();
                let operation = prepare_owned(db.clone(), input).await.unwrap();
                let id = operation.id.to_string();
                assert_eq!(execute(db.clone(), &id).await.unwrap().status, "complete");
                let written = std::fs::metadata(&destination).unwrap();
                let read = (source.passes(), passes(&written), old.passes());
                assert_eq!(read, (1, 1, 1), "{movie} same_path={same_path}");
            }
        }
    });
}

/// #453: what this process read is not evidence after a restart, or once the file changed.
#[tokio::test]
async fn a_restart_or_a_change_reads_the_file_again() {
    let dir = Scratch::new();
    let db = dir.database().await;
    dir.setup(&db).await;
    let id = dir.preview(db.clone(), false, Mode::Copy).await;
    let (plan, stage) = stage_and_publish(&db, &id, true).await;
    let path = dir.path("tv/media.mkv");
    let count = || passes(&std::fs::metadata(&path).unwrap());
    plan.verify_destination(&stage).unwrap();
    assert_eq!(count(), 1);
    let written = std::fs::metadata(&path).unwrap();
    fs::forget_digest(written.dev(), written.ino());
    plan.verify_destination(&stage).unwrap();
    assert_eq!(count(), 2);
    // Same inode, size and modification time: only the change time tells.
    owned_cases::rewrite_original(std::path::Path::new(&path), b"impostor-media-content");
    assert!(plan.verify_destination(&stage).is_err());
    assert_eq!(count(), 3);
}

/// #412: a manual import follows the policy at preview and again when it starts. A refused start
/// leaves the preview usable.
#[tokio::test]
async fn manual_import_follows_the_import_policy() {
    for (movie, media) in [(false, "tv"), (true, "movies")] {
        let dir = Scratch::new();
        let db = dir.database().await;
        dir.setup(&db).await;
        let c = db.connect().await.unwrap();
        let set = async |minimum: i32, folders: &str| {
            c.execute("UPDATE import_policies SET minimum_free_space_mib=?,download_client_working_folders=?,revision=revision+1 WHERE media_type=?", params![minimum, folders, media]).await.unwrap();
        };
        let id = dir.preview(db.clone(), movie, Mode::Copy).await;
        let destination = dir.path(if movie {
            "movies/media.mkv"
        } else {
            "tv/media.mkv"
        });
        for (minimum, folders, code) in [
            (i32::MAX, "_UNPACK_", "minimum_free_space"),
            (100, "downl", "working_folder"),
        ] {
            set(minimum, folders).await;
            let refused = execute(db.clone(), &id).await.unwrap_err();
            assert_eq!(refused.code(), code);
            let kept = load(&c, &id).await.unwrap();
            assert_eq!((kept.phase.as_str(), kept.error), ("preview", None));
            assert!(!std::path::Path::new(&destination).exists());
            let again = super::preview(
                db.clone(),
                ImportInput::Typed(ManualImportRequest {
                    quality_id: None,
                    languages: None,
                    target: if movie {
                        MediaTarget::Movie(1)
                    } else {
                        MediaTarget::Episode(1)
                    },
                    source: dir.path("downloads/media.mkv"),
                    mode: Mode::Copy,
                    destination: destination.clone(),
                }),
            )
            .await
            .unwrap_err();
            assert_eq!(again.code(), code);
        }
        set(100, "_UNPACK_").await;
        assert_eq!(execute(db.clone(), &id).await.unwrap().status, "complete");
        assert!(std::path::Path::new(&destination).exists());
    }
}

/// #372: extra files follow the video, also when the import was cut off right after its commit.
#[tokio::test]
async fn extra_files_follow_a_committed_import_when_the_setting_is_on() {
    for (movie, enabled) in [(false, true), (true, true), (true, false)] {
        let dir = Scratch::new();
        let db = dir.database().await;
        dir.setup(&db).await;
        let c = db.connect().await.unwrap();
        c.execute(
            "UPDATE import_policies SET import_extra_files=?,revision=revision+1",
            [enabled],
        )
        .await
        .unwrap();
        let id = dir.preview(db.clone(), movie, Mode::Move).await;
        std::fs::write(dir.path("downloads/media.en.srt"), b"subtitle").unwrap();
        let (_, stage) = stage_and_publish(&db, &id, true).await;
        let target = if movie {
            MediaTarget::Movie(1)
        } else {
            MediaTarget::Episode(1)
        };
        let plan = load(&c, &id).await.unwrap().plan.unwrap();
        commit(&c, &id, &target, &plan, &stage, None).await.unwrap();
        drop(c);
        drop(db);
        let db = dir.database().await;
        assert_eq!(execute(db.clone(), &id).await.unwrap().status, "complete");
        let library = dir.path(if movie {
            "movies/media.en.srt"
        } else {
            "tv/media.en.srt"
        });
        assert_eq!(std::path::Path::new(&library).exists(), enabled);
        assert_eq!(
            std::path::Path::new(&dir.path("downloads/media.en.srt")).exists(),
            !enabled
        );
    }
}

#[test]
fn a_sticky_folder_keeps_the_files_of_other_users() {
    use super::fs::sticky_refuses;
    let (me, other) = (1000, 1001);
    assert!(sticky_refuses(0o41777, 0, other, me));
    assert!(!sticky_refuses(0o41777, 0, me, me));
    assert!(!sticky_refuses(0o41777, me, other, me));
    assert!(!sticky_refuses(0o41777, other, other, 0));
    assert!(!sticky_refuses(0o40777, 0, other, me));
}
