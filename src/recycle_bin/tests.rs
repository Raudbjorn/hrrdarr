//! Crash-injection and cross-device recovery tests for explicit deletion. The hook simulates
//! process death at a chosen cut point for one owned scratch path; restart recovery then runs
//! through the real command-worker startup.
use super::*;
use std::{
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::PathBuf,
    sync::Mutex,
    time::Duration,
};
use uuid::Uuid;

/// Paths (substring markers) whose deletion stops after the filesystem effect, before commit.
static CRASH_MARKERS: Mutex<Vec<String>> = Mutex::new(Vec::new());
pub(super) fn crash_point(path: &str) -> bool {
    CRASH_MARKERS
        .lock()
        .map(|markers| markers.iter().any(|m| path.contains(m.as_str())))
        .unwrap_or(false)
}
fn arm(marker: &str) {
    CRASH_MARKERS.lock().unwrap().push(marker.to_owned());
}
fn disarm(marker: &str) {
    CRASH_MARKERS.lock().unwrap().retain(|m| m != marker);
}

/// Paths (substring markers) whose recovery cleanup blocks inside its blocking filesystem closure
/// until the test releases it, so an effect can be held across the bounded startup wait.
struct Hold {
    marker: String,
    entered: tokio::sync::mpsc::UnboundedSender<()>,
    gate: Arc<(Mutex<bool>, std::sync::Condvar)>,
}
static HOLDS: Mutex<Vec<Hold>> = Mutex::new(Vec::new());
/// A held closure proceeds on its own after this, so a failed test cannot wedge the blocking pool.
const HOLD_LIMIT: Duration = Duration::from_secs(60);
pub(super) fn effect_barrier(path: &str) {
    let hold = HOLDS.lock().ok().and_then(|holds| {
        holds
            .iter()
            .find(|h| path.contains(h.marker.as_str()))
            .map(|h| (h.entered.clone(), h.gate.clone()))
    });
    let Some((entered, gate)) = hold else {
        return;
    };
    let _ = entered.send(());
    let (open, signal) = &*gate;
    let deadline = std::time::Instant::now() + HOLD_LIMIT;
    let mut released = open.lock().unwrap();
    while !*released {
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        if left.is_zero() {
            break;
        }
        released = signal.wait_timeout(released, left).unwrap().0;
    }
}
struct Held {
    marker: String,
    entered: tokio::sync::mpsc::UnboundedReceiver<()>,
    gate: Arc<(Mutex<bool>, std::sync::Condvar)>,
}
impl Held {
    fn arm(marker: &str) -> Self {
        let (tx, entered) = tokio::sync::mpsc::unbounded_channel();
        let gate = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
        HOLDS.lock().unwrap().push(Hold {
            marker: marker.to_owned(),
            entered: tx,
            gate: gate.clone(),
        });
        Self {
            marker: marker.to_owned(),
            entered,
            gate,
        }
    }
    async fn entered(&mut self) {
        tokio::time::timeout(Duration::from_secs(30), self.entered.recv())
            .await
            .expect("recovery reached the held filesystem effect")
            .unwrap();
    }
    fn release(&self) {
        *self.gate.0.lock().unwrap() = true;
        self.gate.1.notify_all();
    }
}
impl Drop for Held {
    fn drop(&mut self) {
        self.release();
        if let Ok(mut holds) = HOLDS.lock() {
            holds.retain(|h| h.marker != self.marker);
        }
    }
}

struct Scratch(Vec<PathBuf>);
impl Drop for Scratch {
    fn drop(&mut self) {
        for path in &self.0 {
            if let Err(error) = std::fs::remove_dir_all(path) {
                eprintln!("recycle test scratch cleanup failed: {error}");
            }
        }
    }
}
fn scratch_dir(base: &std::path::Path, tag: &str) -> PathBuf {
    let path = base.join(format!("hrrdarr-recycle-{tag}-{}", Uuid::new_v4()));
    std::fs::create_dir(&path).unwrap();
    path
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
async fn text(c: &Connection, sql: &str) -> Option<String> {
    c.query(sql, ())
        .await
        .unwrap()
        .next()
        .await
        .unwrap()
        .unwrap()
        .get::<Option<String>>(0)
        .unwrap()
}
/// TV series 1 and movie 1 each own file id 1 (colliding numeric ids across domains).
async fn library(db: &Database, root: &std::path::Path) -> (PathBuf, PathBuf) {
    let tv = root.join("tv");
    let movies = root.join("movies");
    std::fs::create_dir_all(tv.join("Show/Season 1")).unwrap();
    std::fs::create_dir_all(movies.join("Film (2020)")).unwrap();
    let episode = tv.join("Show/Season 1/Show.S01E01E02.mkv");
    let movie = movies.join("Film (2020)/Film.mkv");
    std::fs::write(&episode, b"episode bytes, shared by two episodes").unwrap();
    std::fs::write(&movie, b"movie bytes").unwrap();
    let c = db.connect().await.unwrap();
    let s = |p: &std::path::Path| p.to_str().unwrap().to_owned();
    c.execute(
        "INSERT INTO root_folders(media_type,path) VALUES('tv',?1),('movies',?2)",
        libsql::params![s(&tv), s(&movies)],
    )
    .await
    .unwrap();
    c.execute(
        "INSERT INTO series(id,title,path) VALUES(1,'Show',?)",
        [s(&tv.join("Show"))],
    )
    .await
    .unwrap();
    c.execute_batch("INSERT INTO seasons(series_id,number,monitored) VALUES(1,1,1);")
        .await
        .unwrap();
    c.execute(
        "INSERT INTO episode_files(id,series_id,path) VALUES(1,1,?)",
        [s(&episode)],
    )
    .await
    .unwrap();
    c.execute_batch("INSERT INTO episodes(id,series_id,season,number,title,episode_file_id) VALUES(1,1,1,1,'One',1),(2,1,1,2,'Two',1);
        INSERT INTO file_metadata(media_type,episode_file_id,size) VALUES('tv',1,37);
        INSERT INTO movie_metadata(id,title) VALUES(1,'Film');").await.unwrap();
    c.execute(
        "INSERT INTO movies(id,metadata_id,path) VALUES(1,1,?)",
        [s(&movies.join("Film (2020)"))],
    )
    .await
    .unwrap();
    c.execute(
        "INSERT INTO movie_files(id,movie_id,path) VALUES(1,1,?)",
        [s(&movie)],
    )
    .await
    .unwrap();
    c.execute_batch(
        "INSERT INTO file_metadata(media_type,movie_file_id,size) VALUES('movies',1,11);",
    )
    .await
    .unwrap();
    (episode, movie)
}
async fn configure(db: &Database, media: MediaDomain, bin: &std::path::Path) {
    let c = db.connect().await.unwrap();
    let tx = c
        .transaction_with_behavior(libsql::TransactionBehavior::Immediate)
        .await
        .unwrap();
    let revision = read(&tx, media).await.unwrap().revision;
    set(
        &tx,
        media,
        &Update {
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
async fn serve(db: Arc<Database>) -> (String, tokio::task::JoinHandle<()>) {
    let app = crate::media_files::router(db.clone())
        .merge(crate::library::router(db.clone()))
        .merge(router(db));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (base, server)
}
async fn delete(base: &str, media: &str, id: i64, mode: &str) -> (u16, serde_json::Value) {
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(30))
        .build()
        .unwrap();
    // Other lib tests share the process-wide file-effect permit; retry only its busy refusal.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    loop {
        let response = client
            .delete(format!("{base}/api/v1/{media}/files/{id}"))
            .header("content-type", "application/json")
            .body(serde_json::json!({ "mode": mode }).to_string())
            .send()
            .await
            .unwrap();
        let status = response.status().as_u16();
        let body: serde_json::Value =
            serde_json::from_str(&response.text().await.unwrap()).unwrap_or_default();
        if status == 409
            && body["error"]["code"] == "import_busy"
            && tokio::time::Instant::now() < deadline
        {
            tokio::time::sleep(Duration::from_millis(50)).await;
            continue;
        }
        return (status, body);
    }
}
async fn restart(db: Arc<Database>, path: &std::path::Path) -> Arc<Database> {
    drop(db);
    let db = Arc::new(Database::open_local(path).await.unwrap());
    let (_, refresh) = crate::providers::router_with_refresh(db.clone(), None);
    // Real worker startup runs deletion recovery before any command is claimed.
    let runtime = crate::commands::start(db.clone(), refresh).await.unwrap();
    runtime.shutdown().await;
    db
}

#[tokio::test]
async fn crash_between_move_and_commit_recovers_on_restart_in_both_domains() {
    // File deletion takes the effect permit of this test's own database, so no cross-test lock.
    let base = scratch_dir(&std::env::temp_dir(), "crash");
    let _scratch = Scratch(vec![base.clone()]);
    let dbpath = base.join("library.db");
    let mut db = Arc::new(Database::open_local(&dbpath).await.unwrap());
    let (episode, movie) = library(&db, &base).await;
    db.connect()
        .await
        .unwrap()
        .execute("UPDATE import_policies SET unmonitor_deleted_files=1", ())
        .await
        .unwrap();
    let bin = base.join("bin");
    std::fs::create_dir(&bin).unwrap();
    configure(&db, MediaDomain::Tv, &bin).await;
    configure(&db, MediaDomain::Movies, &bin).await;
    let marker = base.file_name().unwrap().to_str().unwrap().to_owned();
    arm(&marker);
    let (url, server) = serve(db.clone()).await;
    let (status, body) = delete(&url, "tv", 1, "recycle").await;
    assert_eq!(status, 500, "{body}");
    let (status, body) = delete(&url, "movies", 1, "recycle").await;
    // The second request first reconciles the TV crash (same process, permit held), then crashes.
    assert_eq!(status, 500, "{body}");
    disarm(&marker);
    server.abort();
    let _ = server.await;
    let recycled_episode = bin.join("Show/Season 1/Show.S01E01E02.mkv");
    let recycled_movie = bin.join("Film (2020)/Film.mkv");
    assert!(!movie.exists());
    assert_eq!(std::fs::read(&recycled_movie).unwrap(), b"movie bytes");
    assert_eq!(
        std::fs::read(&recycled_episode).unwrap(),
        b"episode bytes, shared by two episodes"
    );
    assert!(!episode.exists());
    {
        let c = db.connect().await.unwrap();
        // TV was already rolled forward by the second request's recovery pass.
        assert_eq!(scalar(&c, "SELECT sum(monitored) FROM episodes").await, 0);
        assert_eq!(
            scalar(&c, "SELECT monitored FROM movies WHERE id=1").await,
            1
        );
        assert_eq!(scalar(&c, "SELECT count(*) FROM episode_files").await, 0);
        assert_eq!(
            scalar(
                &c,
                "SELECT count(*) FROM episodes WHERE episode_file_id IS NOT NULL"
            )
            .await,
            0
        );
        // The movie crash is still pending: record and association intact, journal admitted.
        assert_eq!(
            scalar(&c, "SELECT count(*) FROM movie_files WHERE id=1").await,
            1
        );
        assert_eq!(
            text(
                &c,
                "SELECT phase FROM file_deletions WHERE media_type='movies'"
            )
            .await,
            Some("admitted".into())
        );
    }
    db = restart(db, &dbpath).await;
    let c = db.connect().await.unwrap();
    assert_eq!(scalar(&c, "SELECT count(*) FROM movie_files").await, 0);
    assert_eq!(
        scalar(&c, "SELECT monitored FROM movies WHERE id=1").await,
        0
    );
    assert_eq!(scalar(&c, "SELECT count(*) FROM file_metadata").await, 0);
    assert_eq!(
        scalar(
            &c,
            "SELECT count(*) FROM file_deletions WHERE phase='complete'"
        )
        .await,
        2
    );
    assert_eq!(
        scalar(
            &c,
            "SELECT count(*) FROM file_deletion_history WHERE media_type='episode'"
        )
        .await,
        2,
        "one event per detached episode"
    );
    assert_eq!(
        scalar(
            &c,
            "SELECT count(*) FROM file_deletion_history WHERE media_type='movie' AND movie_id=1"
        )
        .await,
        1
    );
    assert_eq!(std::fs::read(&recycled_movie).unwrap(), b"movie bytes");
    // Recovery is idempotent across another restart.
    drop(c);
    db = restart(db, &dbpath).await;
    let c = db.connect().await.unwrap();
    assert_eq!(
        scalar(&c, "SELECT count(*) FROM file_deletion_history").await,
        3
    );
}

#[tokio::test]
async fn crash_before_rename_aborts_without_touching_disk_or_database() {
    // File deletion takes the effect permit of this test's own database, so no cross-test lock.
    // Simulates a crash after admission but before the effect: the journal row is admitted and the
    // file is still at its source. Recovery must abort, never delete.
    let base = scratch_dir(&std::env::temp_dir(), "abort");
    let _scratch = Scratch(vec![base.clone()]);
    let dbpath = base.join("library.db");
    let mut db = Arc::new(Database::open_local(&dbpath).await.unwrap());
    let (_, movie) = library(&db, &base).await;
    let bin = base.join("bin");
    std::fs::create_dir(&bin).unwrap();
    configure(&db, MediaDomain::Movies, &bin).await;
    let identity = fsops::observe(movie.to_str().unwrap()).unwrap().unwrap();
    {
        let c = db.connect().await.unwrap();
        c.execute("INSERT INTO file_deletions(id,batch_id,media_type,file_id,owner_id,path,mode,bin_path,destination,source_dev,source_ino,source_size,source_mtime,source_mtime_ns,phase,created_at,updated_at) VALUES(?,?,'movies',1,1,?,'recycle',?,?,?,?,?,?,?,'admitted',1,1)", libsql::params![Uuid::new_v4().to_string(), Uuid::new_v4().to_string(), movie.to_str().unwrap(), bin.to_str().unwrap(), format!("{}/Film (2020)/Film.mkv", bin.to_str().unwrap()), identity.dev.to_string(), identity.ino.to_string(), identity.size as i64, identity.mtime, identity.mtime_ns]).await.unwrap();
    }
    db = restart(db, &dbpath).await;
    let c = db.connect().await.unwrap();
    assert_eq!(
        text(&c, "SELECT phase||':'||error_code FROM file_deletions").await,
        Some("aborted:interrupted".into())
    );
    assert_eq!(scalar(&c, "SELECT count(*) FROM movie_files").await, 1);
    assert_eq!(std::fs::read(&movie).unwrap(), b"movie bytes");
}

#[tokio::test]
async fn cross_device_recycle_copies_verifies_and_removes_source_after_commit() {
    // File deletion takes the effect permit of this test's own database, so no cross-test lock.
    let shm = std::path::Path::new("/dev/shm");
    let base = scratch_dir(&std::env::temp_dir(), "xdev");
    if !shm.is_dir()
        || std::fs::metadata(shm).unwrap().dev() == std::fs::metadata(&base).unwrap().dev()
    {
        std::fs::remove_dir_all(&base).unwrap();
        eprintln!(
            "cross-device scratch unavailable: /dev/shm shares the temp device; not simulated"
        );
        return;
    }
    let bin_root = scratch_dir(shm, "xdev-bin");
    let _scratch = Scratch(vec![base.clone(), bin_root.clone()]);
    let dbpath = base.join("library.db");
    let mut db = Arc::new(Database::open_local(&dbpath).await.unwrap());
    let (episode, movie) = library(&db, &base).await;
    let bin = bin_root.join("bin");
    std::fs::create_dir(&bin).unwrap();
    configure(&db, MediaDomain::Tv, &bin).await;
    configure(&db, MediaDomain::Movies, &bin).await;
    let (url, server) = serve(db.clone()).await;
    let (status, body) = delete(&url, "movies", 1, "recycle").await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["effect"], "recycled");
    assert_eq!(
        body["targets"],
        serde_json::json!([{"media_type":"movie","id":1}])
    );
    assert!(!movie.exists());
    let recycled = bin.join("Film (2020)/Film.mkv");
    assert_eq!(std::fs::read(&recycled).unwrap(), b"movie bytes");
    assert_ne!(
        std::fs::metadata(&recycled).unwrap().dev(),
        std::fs::metadata(&base).unwrap().dev()
    );
    // Crash after the cross-device copy is published but before the commit: the source stays.
    let marker = base.file_name().unwrap().to_str().unwrap().to_owned();
    arm(&marker);
    let (status, body) = delete(&url, "tv", 1, "recycle").await;
    disarm(&marker);
    assert_eq!(status, 500, "{body}");
    server.abort();
    let _ = server.await;
    {
        let c = db.connect().await.unwrap();
        assert_eq!(
            text(&c, "SELECT phase FROM file_deletions WHERE media_type='tv'").await,
            Some("copied".into())
        );
    }
    assert_eq!(
        std::fs::read(&episode).unwrap(),
        b"episode bytes, shared by two episodes",
        "source retained until the commit"
    );
    db = restart(db, &dbpath).await;
    let c = db.connect().await.unwrap();
    assert_eq!(
        text(
            &c,
            "SELECT phase||':'||transfer FROM file_deletions WHERE media_type='tv'"
        )
        .await,
        Some("complete:copy".into())
    );
    assert!(!episode.exists());
    assert_eq!(
        std::fs::read(bin.join("Show/Season 1/Show.S01E01E02.mkv")).unwrap(),
        b"episode bytes, shared by two episodes"
    );
    assert_eq!(scalar(&c, "SELECT count(*) FROM episode_files").await, 0);
    // No private partial copies remain in the bin.
    for entry in walk(&bin) {
        assert!(
            !entry
                .file_name()
                .unwrap()
                .to_str()
                .unwrap()
                .starts_with(fsops::PARTIAL_PREFIX),
            "{entry:?}"
        );
    }
}
fn walk(dir: &std::path::Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            out.extend(walk(&path));
        } else {
            out.push(path);
        }
    }
    out
}

#[derive(Clone, Copy, Debug)]
enum HeldEffect {
    CommittedCopy,
    InterruptedLink,
}
/// Seeds one unfinished journal row whose recovery mutates the original inside a blocking closure:
/// a committed cross-device copy (the bin holds a separate copy and the record is detached;
/// recovery removes the original) or an interrupted no-replace link (both names are the recorded
/// inode; recovery unlinks the source name, then commits).
async fn seed_effect(
    db: &Database,
    base: &std::path::Path,
    bin: &std::path::Path,
    media: MediaDomain,
    effect: HeldEffect,
) -> (PathBuf, PathBuf, Uuid) {
    let (source, relative) = match media {
        MediaDomain::Tv => (
            base.join("tv/Show/Season 1/Show.S01E01E02.mkv"),
            "Show/Season 1/Show.S01E01E02.mkv",
        ),
        MediaDomain::Movies => (
            base.join("movies/Film (2020)/Film.mkv"),
            "Film (2020)/Film.mkv",
        ),
    };
    let recycled = bin.join(relative);
    std::fs::create_dir_all(recycled.parent().unwrap()).unwrap();
    match effect {
        HeldEffect::CommittedCopy => drop(std::fs::copy(&source, &recycled).unwrap()),
        HeldEffect::InterruptedLink => std::fs::hard_link(&source, &recycled).unwrap(),
    }
    let identity = fsops::observe(source.to_str().unwrap()).unwrap().unwrap();
    let copy = fsops::observe(recycled.to_str().unwrap()).unwrap().unwrap();
    let c = db.connect().await.unwrap();
    let (phase, transfer, dest) = match effect {
        HeldEffect::CommittedCopy => {
            // The association commit already detached the record before cleanup began.
            c.execute_batch(match media {
                MediaDomain::Tv => "UPDATE episodes SET episode_file_id=NULL WHERE episode_file_id=1; DELETE FROM file_metadata WHERE episode_file_id=1; DELETE FROM episode_files WHERE id=1;",
                MediaDomain::Movies => "DELETE FROM file_metadata WHERE movie_file_id=1; DELETE FROM movie_files WHERE id=1;",
            })
            .await
            .unwrap();
            assert_ne!((copy.dev, copy.ino), (identity.dev, identity.ino));
            ("committed", Some("copy"), Some(copy))
        }
        HeldEffect::InterruptedLink => {
            assert_eq!((copy.dev, copy.ino), (identity.dev, identity.ino));
            ("admitted", None, None)
        }
    };
    let id = Uuid::new_v4();
    c.execute("INSERT INTO file_deletions(id,batch_id,media_type,file_id,owner_id,path,mode,bin_path,destination,source_dev,source_ino,source_size,source_mtime,source_mtime_ns,transfer,dest_dev,dest_ino,phase,created_at,updated_at) VALUES(?,?,?,1,1,?,'recycle',?,?,?,?,?,?,?,?,?,?,?,1,1)", libsql::params![id.to_string(), Uuid::new_v4().to_string(), domain(media), source.to_str().unwrap(), bin.to_str().unwrap(), recycled.to_str().unwrap(), identity.dev.to_string(), identity.ino.to_string(), identity.size as i64, identity.mtime, identity.mtime_ns, transfer, dest.map(|d| d.dev.to_string()), dest.map(|d| d.ino.to_string()), phase]).await.unwrap();
    (source, recycled, id)
}
/// One held recovery: startup's bounded wait expires while the effect is blocked; the permit and
/// database ownership stay with the effect until it really finishes; then the journal converges
/// and admission resumes on a reopened database.
async fn held_recovery_round(
    db: Arc<Database>,
    dbpath: &std::path::Path,
    base: &std::path::Path,
    bin: &std::path::Path,
    media: MediaDomain,
    effect: HeldEffect,
) -> Arc<Database> {
    let bytes = std::fs::read(match media {
        MediaDomain::Tv => base.join("tv/Show/Season 1/Show.S01E01E02.mkv"),
        MediaDomain::Movies => base.join("movies/Film (2020)/Film.mkv"),
    })
    .unwrap();
    let (source, recycled, id) = seed_effect(&db, base, bin, media, effect).await;
    let marker = format!(
        "{}/{}/",
        base.file_name().unwrap().to_str().unwrap(),
        domain(media)
    );
    let mut held = Held::arm(&marker);
    let permit = db.permit_id();
    let phase = format!(
        "SELECT phase||':'||coalesce(transfer,'')||':'||coalesce(error_code,'') FROM file_deletions WHERE id='{id}'"
    );
    // Startup returns at its deadline: the held effect cannot have finished.
    deletion::startup_within(&db, Duration::from_millis(200))
        .await
        .unwrap();
    held.entered().await;
    let unfinished = match effect {
        HeldEffect::CommittedCopy => "committed:copy:",
        HeldEffect::InterruptedLink => "admitted::",
    };
    assert_eq!(
        text(&db.connect().await.unwrap(), &phase).await.as_deref(),
        Some(unfinished),
        "{effect:?} {media:?}"
    );
    assert!(source.exists(), "{effect:?} {media:?}: the effect is held");
    // Every other file operation is refused while the abandoned pass still owns the permit.
    assert_eq!(
        crate::import::acquire_deletion_guard(&db, "held-probe")
            .err()
            .map(|e| e.code()),
        Some("import_busy")
    );
    let other = match media {
        MediaDomain::Tv => MediaDomain::Movies,
        MediaDomain::Movies => MediaDomain::Tv,
    };
    assert_eq!(
        deletion::delete_files(db.clone(), other, vec![1], deletion::Mode::Recycle)
            .await
            .unwrap_err()
            .code(),
        "import_busy"
    );
    assert_eq!(
        crate::import::execute(db.clone(), &Uuid::new_v4().to_string())
            .await
            .unwrap_err()
            .code(),
        "import_busy"
    );
    // A second startup defers rather than racing the held pass.
    deletion::startup_within(&db, Duration::from_millis(100))
        .await
        .unwrap();
    // Dropping every caller handle releases neither the permit nor the database lock.
    drop(db);
    assert!(crate::import::permit_held(permit));
    assert!(
        Database::open_local(dbpath).await.is_err(),
        "the held pass still owns the database"
    );
    assert!(source.exists());
    held.release();
    wait_for_recovery(permit).await;
    drop(held);
    let db = Arc::new(Database::open_local(dbpath).await.unwrap());
    let done = match effect {
        HeldEffect::CommittedCopy => "complete:copy:",
        HeldEffect::InterruptedLink => "complete:link:",
    };
    assert_eq!(
        text(&db.connect().await.unwrap(), &phase).await.as_deref(),
        Some(done),
        "the detached pass finished its journal update"
    );
    assert!(!source.exists(), "{effect:?} {media:?}");
    assert_eq!(std::fs::read(&recycled).unwrap(), bytes);
    // Normal admission resumes on the reopened database.
    drop(crate::import::acquire_deletion_guard(&db, "after-held").unwrap());
    db
}
async fn held_recovery_retains_ownership(effect: HeldEffect) {
    let base = scratch_dir(&std::env::temp_dir(), "held");
    let _scratch = Scratch(vec![base.clone()]);
    let dbpath = base.join("library.db");
    let db = Arc::new(Database::open_local(&dbpath).await.unwrap());
    library(&db, &base).await;
    let bin = base.join("bin");
    std::fs::create_dir(&bin).unwrap();
    configure(&db, MediaDomain::Tv, &bin).await;
    configure(&db, MediaDomain::Movies, &bin).await;
    let db = held_recovery_round(db, &dbpath, &base, &bin, MediaDomain::Tv, effect).await;
    // Repeated on the reopened database for the other domain (equal numeric file ids).
    let db = held_recovery_round(db, &dbpath, &base, &bin, MediaDomain::Movies, effect).await;
    // Real worker startup over the converged journal is a no-op.
    let db = restart(db, &dbpath).await;
    let c = db.connect().await.unwrap();
    assert_eq!(
        scalar(
            &c,
            "SELECT count(*) FROM file_deletions WHERE phase='complete'"
        )
        .await,
        2
    );
    assert_eq!(
        scalar(
            &c,
            "SELECT (SELECT count(*) FROM episode_files)+(SELECT count(*) FROM movie_files)+(SELECT count(*) FROM episodes WHERE episode_file_id IS NOT NULL)"
        )
        .await,
        0
    );
    // Only the link roll-forward commits here; the copy's commit preceded the seeded cleanup.
    let history = match effect {
        HeldEffect::CommittedCopy => 0,
        HeldEffect::InterruptedLink => 3,
    };
    assert_eq!(
        scalar(&c, "SELECT count(*) FROM file_deletion_history").await,
        history
    );
}

#[tokio::test]
async fn abandoned_startup_wait_keeps_committed_copy_cleanup_owned_in_both_domains() {
    held_recovery_retains_ownership(HeldEffect::CommittedCopy).await;
}

#[tokio::test]
async fn abandoned_startup_wait_keeps_interrupted_link_recovery_owned_in_both_domains() {
    held_recovery_retains_ownership(HeldEffect::InterruptedLink).await;
}

#[tokio::test]
async fn cancelled_follow_up_wait_still_backs_off_and_settles_the_next_row() {
    let base = scratch_dir(&std::env::temp_dir(), "follow-up-timeout");
    let _scratch = Scratch(vec![base.clone()]);
    let db = Arc::new(Database::open_local(base.join("library.db")).await.unwrap());
    library(&db, &base).await;
    let bin = base.join("bin");
    std::fs::create_dir(&bin).unwrap();
    for media in [MediaDomain::Movies, MediaDomain::Tv] {
        configure(&db, media, &bin).await;
    }
    let (_, refresh) = crate::providers::router_with_refresh(db.clone(), None);
    let driver = crate::commands::start_driven(db.clone(), refresh)
        .await
        .unwrap();
    let (source, copy, _) = seed_effect(
        &db,
        &base,
        &bin,
        MediaDomain::Movies,
        HeldEffect::CommittedCopy,
    )
    .await;
    let (episode, link, _) = seed_effect(
        &db,
        &base,
        &bin,
        MediaDomain::Tv,
        HeldEffect::InterruptedLink,
    )
    .await;
    let c = db.connect().await.unwrap();
    c.execute(
        "UPDATE file_deletions SET recovery_next_at=0,recovery_attempts=CASE media_type WHEN 'movies' THEN 1 ELSE 2 END",
        (),
    )
    .await
    .unwrap();
    let parent = source.parent().unwrap();
    let _unlock = Unlock(vec![parent.to_owned()]);
    if !lock_blocks(parent, "cancelled_follow_up_wait") {
        return;
    }
    let mut held = Held::arm(source.to_str().unwrap());
    // Drop the same future the worker deadline drops, precisely inside the first effect.
    tokio::select! {
        _ = held.entered() => {}
        result = driver.step() => panic!("pass returned before its effect: {result:?}"),
    }
    assert!(crate::import::acquire_deletion_guard(&db, "still-owned").is_err());
    held.release();
    wait_for_recovery(db.permit_id()).await;
    lock(parent, false);
    assert_eq!(
        scalar(&c, "SELECT count(*) FROM file_deletions WHERE media_type='movies' AND phase='committed' AND error_code IS NOT NULL AND recovery_attempts=2 AND recovery_next_at>updated_at").await,
        1
    );
    assert_eq!(std::fs::read(source).unwrap(), std::fs::read(copy).unwrap());
    assert!(!episode.exists() && link.is_file());
    assert_eq!(
        scalar(
            &c,
            "SELECT count(*) FROM file_deletion_history WHERE media_type='episode'"
        )
        .await,
        2
    );
}

/// Restores permissions on drop so scratch cleanup can remove a directory a test locked.
struct Unlock(Vec<PathBuf>);
impl Drop for Unlock {
    fn drop(&mut self) {
        for path in &self.0 {
            let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755));
        }
    }
}
fn lock(path: &std::path::Path, locked: bool) {
    let mode = if locked { 0o000 } else { 0o755 };
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
}
/// Locks `path` and reports whether that actually blocks access. Under root or
/// CAP_DAC_OVERRIDE a mode-000 directory stays readable, so these fixtures cannot block an
/// observation; such tests skip with a printed reason instead of passing vacuously.
fn lock_blocks(path: &std::path::Path, test: &str) -> bool {
    lock(path, true);
    if std::fs::read_dir(path).is_ok() {
        eprintln!(
            "SKIPPED {test}: permission bits do not block access here (root or CAP_DAC_OVERRIDE)"
        );
        return false;
    }
    true
}
/// `count` permanently blocked movie deletion journals older than anything real: each path lies in
/// a directory without search permission, so observing it fails and recovery leaves the row
/// `admitted` with an error. File ids start at 1000 so they never touch the library's records.
async fn blocked_deletions(c: &Connection, dir: &std::path::Path, count: i64) {
    for i in 0..count {
        c.execute(
            "INSERT INTO file_deletions(id,batch_id,media_type,file_id,owner_id,path,mode,source_dev,source_ino,source_size,source_mtime,source_mtime_ns,phase,created_at,updated_at) VALUES(?1,?2,'movies',?3,?3,?4,'permanent','1','1',1,1,0,'admitted',?5,?5)",
            libsql::params![
                Uuid::new_v4().to_string(),
                Uuid::new_v4().to_string(),
                1000 + i,
                dir.join(format!("blocked-{i}.mkv")).to_str().unwrap(),
                1 + i
            ],
        )
        .await
        .unwrap();
    }
}
// A successful worker return can mean its wait expired. The pass still owns the
// permit until it settles journal changes, including any deferred backoff.
async fn wait_for_recovery(permit: u64) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    while crate::import::permit_held(permit) {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the pass releases the permit once its effect finishes"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

async fn recovery_pass(db: &Arc<Database>) {
    let guard = crate::import::acquire_deletion_guard(db, "recovery-test").unwrap();
    deletion::recover_unfinished(db, &guard).await.unwrap();
}

#[tokio::test]
async fn overdue_pages_survive_restart_and_keep_first_visits_ahead_of_retries() {
    let base = scratch_dir(&std::env::temp_dir(), "overdue");
    let _scratch = Scratch(vec![base.clone()]);
    let dbpath = base.join("library.db");
    let db = Arc::new(Database::open_local(&dbpath).await.unwrap());
    let locked = base.join("locked");
    std::fs::create_dir(&locked).unwrap();
    let _unlock = Unlock(vec![locked.clone()]);
    if !lock_blocks(&locked, "overdue_pages") {
        return;
    }
    let c = db.connect().await.unwrap();
    blocked_deletions(&c, &locked, 132).await;
    // After downtime the least-attempted retry is at the end of the deadline index.
    // The first visit and the future retry must not be swallowed by the elapsed pages.
    c.execute_batch(
        "UPDATE file_deletions SET recovery_attempts=3,recovery_next_at=created_at WHERE created_at<=130;
         UPDATE file_deletions SET recovery_attempts=1 WHERE created_at=130;
         UPDATE file_deletions SET recovery_attempts=1,recovery_next_at=9007199254740991 WHERE created_at=131;",
    ).await.unwrap();
    let ready = "SELECT count(*) FROM file_deletions WHERE recovery_next_at=0";
    recovery_pass(&db).await;
    assert_eq!(scalar(&c, ready).await, 64);
    assert_eq!(scalar(&c, "SELECT count(*) FROM file_deletions WHERE created_at=132 AND recovery_attempts=1 AND error_code IS NOT NULL").await, 1);
    drop(c);
    drop(db);
    let db = Arc::new(Database::open_local(&dbpath).await.unwrap());
    let c = db.connect().await.unwrap();
    assert!(deletion::recover_due(&db).await.unwrap());
    wait_for_recovery(db.permit_id()).await;
    assert_eq!(scalar(&c, ready).await, 128);
    assert!(deletion::recover_due(&db).await.unwrap());
    wait_for_recovery(db.permit_id()).await;
    assert_eq!(scalar(&c, ready).await, 66);
    assert_eq!(scalar(&c, "SELECT count(*) FROM file_deletions WHERE created_at=130 AND recovery_attempts=2 AND error_code IS NOT NULL").await, 1);
    assert_eq!(
        scalar(
            &c,
            "SELECT count(*) FROM file_deletions WHERE created_at<=63 AND recovery_attempts=4"
        )
        .await,
        63
    );
    assert_eq!(
        scalar(
            &c,
            "SELECT recovery_next_at FROM file_deletions WHERE created_at=131"
        )
        .await,
        9007199254740991
    );
}

// #52: 70 permanently blocked journals older than a TV and a movie crash. Each bounded pass takes
// 64 rows; attempted rows count an attempt and back off, so the later journals are reached within
// two passes, across a restart, and a blocked real journal recovers once repaired. Time is
// simulated only where noted (expiring backoff by setting `recovery_next_at`).
#[tokio::test]
async fn blocked_journals_cannot_starve_later_recovery_in_either_domain() {
    let base = scratch_dir(&std::env::temp_dir(), "fair");
    let _scratch = Scratch(vec![base.clone()]);
    let dbpath = base.join("library.db");
    let mut db = Arc::new(Database::open_local(&dbpath).await.unwrap());
    let (episode, movie) = library(&db, &base).await;
    let bin = base.join("bin");
    let locked = base.join("locked");
    std::fs::create_dir(&bin).unwrap();
    std::fs::create_dir(&locked).unwrap();
    let _unlock = Unlock(vec![bin.clone(), locked.clone()]);
    configure(&db, MediaDomain::Tv, &bin).await;
    configure(&db, MediaDomain::Movies, &bin).await;
    blocked_deletions(&db.connect().await.unwrap(), &locked, 70).await;
    if !lock_blocks(
        &locked,
        "blocked_journals_cannot_starve_later_recovery_in_either_domain",
    ) {
        return;
    }
    let blocked = "SELECT count(*) FROM file_deletions WHERE file_id>=1000 AND phase='admitted' AND error_code IS NOT NULL";

    // Two direct passes: the first spends its 64 rows on the oldest blocked journals, the second
    // reaches the 6 others (the first 64 wait out their backoff). Running them here, not inside
    // the HTTP requests below, keeps each request's own pass short under a loaded test host.
    recovery_pass(&db).await;
    {
        let c = db.connect().await.unwrap();
        assert_eq!(
            scalar(
                &c,
                "SELECT count(*) FROM file_deletions WHERE recovery_attempts=1"
            )
            .await,
            64,
            "one bounded pass"
        );
    }
    recovery_pass(&db).await;
    // Request 1's TV deletion crashes between move and commit. Request 2's recovery pass reaches
    // that crash although 70 older journals are still unfinished (the old oldest-first selector
    // would spend it on 64 of them), then its own movie deletion crashes.
    let marker = base.file_name().unwrap().to_str().unwrap().to_owned();
    arm(&marker);
    let (url, server) = serve(db.clone()).await;
    let (status, body) = delete(&url, "tv", 1, "recycle").await;
    assert_eq!(status, 500, "{body}");
    let (status, body) = delete(&url, "movies", 1, "recycle").await;
    assert_eq!(status, 500, "{body}");
    disarm(&marker);
    server.abort();
    let _ = server.await;
    {
        let c = db.connect().await.unwrap();
        assert_eq!(scalar(&c, "SELECT count(*) FROM episode_files").await, 0);
        assert_eq!(
            scalar(
                &c,
                "SELECT count(*) FROM file_deletion_history WHERE media_type='episode'"
            )
            .await,
            2,
            "the TV crash recovered once, past the blocked prefix"
        );
        assert_eq!(
            text(
                &c,
                "SELECT phase FROM file_deletions WHERE media_type='movies' AND file_id=1"
            )
            .await,
            Some("admitted".into())
        );
        assert_eq!(
            scalar(&c, blocked).await,
            70,
            "blocked rows keep their phase and error"
        );
        assert_eq!(
            scalar(&c, "SELECT count(*) FROM file_deletions WHERE file_id>=1000 AND recovery_attempts=1 AND recovery_next_at IS NOT NULL").await,
            70,
            "every blocked row was visited exactly once"
        );
    }

    // The movie crash is itself blocked (its bin copy cannot be observed) across a restart,
    // whose startup pass visits it instead of the backed-off prefix.
    lock(&bin, true);
    db = restart(db, &dbpath).await;
    let c = db.connect().await.unwrap();
    assert_eq!(
        text(
            &c,
            "SELECT phase FROM file_deletions WHERE media_type='movies' AND file_id=1"
        )
        .await,
        Some("admitted".into())
    );
    assert_eq!(
        scalar(
            &c,
            "SELECT recovery_attempts FROM file_deletions WHERE media_type='movies' AND file_id=1"
        )
        .await,
        1,
        "restart did not reset progress onto the blocked prefix"
    );
    assert!(
        text(
            &c,
            "SELECT error_code FROM file_deletions WHERE media_type='movies' AND file_id=1"
        )
        .await
        .is_some()
    );

    // Repair the bin and (simulated time) let every backoff expire: all 71 rows are eligible with
    // one attempt each, so the oldest 64 blocked rows go first and the movie follows next pass.
    lock(&bin, false);
    c.execute("UPDATE file_deletions SET recovery_next_at=0 WHERE phase IN ('admitted','copied','committed')", ())
        .await
        .unwrap();
    drop(c);
    for _ in 0..2 {
        recovery_pass(&db).await;
    }
    let c = db.connect().await.unwrap();
    assert!(!movie.exists() && !episode.exists());
    assert_eq!(
        std::fs::read(bin.join("Film (2020)/Film.mkv")).unwrap(),
        b"movie bytes"
    );
    assert_eq!(scalar(&c, "SELECT count(*) FROM movie_files").await, 0);
    assert_eq!(
        scalar(
            &c,
            "SELECT count(*) FROM file_deletion_history WHERE media_type='movie'"
        )
        .await,
        1,
        "the repaired movie journal settled exactly once"
    );
    assert_eq!(
        scalar(
            &c,
            "SELECT count(*) FROM file_deletion_history WHERE media_type='episode'"
        )
        .await,
        2
    );
    assert_eq!(
        scalar(
            &c,
            "SELECT count(*) FROM file_deletions WHERE phase='complete'"
        )
        .await,
        2
    );
    assert_eq!(
        scalar(&c, blocked).await,
        70,
        "no success was manufactured for blocked rows"
    );
    assert_eq!(
        scalar(
            &c,
            "SELECT count(*) FROM file_deletions WHERE file_id>=1000 AND recovery_attempts>=2"
        )
        .await,
        70,
        "blocked rows are still retried, not discarded"
    );
}

// #52, startup upgrade-recycle selector: 65 unsettled rows whose retirement cannot be found (each
// pass leaves them unsettled). The second pass must visit the 65th row instead of the same 64.
// Admission constraints are bypassed for these synthetic rows (trigger dropped on this scratch
// database); recovery of a visited, recoverable row is covered by `tests/upgrade_recycle.rs`.
#[tokio::test]
async fn upgrade_recycle_recovery_visits_rows_past_a_blocked_prefix() {
    let base = scratch_dir(&std::env::temp_dir(), "fair-upgrade");
    let _scratch = Scratch(vec![base.clone()]);
    let db = Arc::new(Database::open_local(base.join("library.db")).await.unwrap());
    library(&db, &base).await;
    let bin = base.join("bin");
    std::fs::create_dir(&bin).unwrap();
    configure(&db, MediaDomain::Movies, &bin).await;
    let c = db.connect().await.unwrap();
    c.execute_batch("DROP TRIGGER upgrade_recycles_admit;")
        .await
        .unwrap();
    for i in 0..65i64 {
        let op = format!("fair-op-{i}");
        c.execute(
            "INSERT INTO operations(id,media_type,episode_id,movie_id,source,mode,destination,status,message) VALUES(?1,'movie',NULL,1,'/d/x.mkv','move','/m/x.mkv','preview','fairness')",
            [op.as_str()],
        )
        .await
        .unwrap();
        let path = base.join(format!("gone-{i}.mkv"));
        c.execute(
            "INSERT INTO upgrade_recycles(id,operation_id,media_type,old_file_id,owner_id,original_path,source,bin_path,destination,source_dev,source_ino,source_size,source_mtime,source_mtime_ns,phase,created_at,updated_at) VALUES(?1,?2,'movies',?3,1,?4,?4,?5,?6,'1','1',1,1,0,'admitted',?7,?7)",
            libsql::params![
                Uuid::new_v4().to_string(),
                op,
                100 + i,
                path.to_str().unwrap(),
                bin.to_str().unwrap(),
                bin.join(format!("gone-{i}.mkv")).to_str().unwrap(),
                1 + i
            ],
        )
        .await
        .unwrap();
    }
    let attempted =
        |n: i64| format!("SELECT count(*) FROM upgrade_recycles WHERE recovery_attempts={n}");
    let last = "SELECT recovery_attempts FROM upgrade_recycles WHERE created_at=65";
    let guard = crate::import::acquire_deletion_guard(&db, "upgrade-fairness").unwrap();
    crate::import::recover_upgrade_recycles(&db, &guard)
        .await
        .unwrap();
    assert_eq!(scalar(&c, &attempted(1)).await, 64);
    assert_eq!(
        scalar(&c, last).await,
        0,
        "the 65th row waits one pass at most"
    );
    crate::import::recover_upgrade_recycles(&db, &guard)
        .await
        .unwrap();
    assert_eq!(scalar(&c, last).await, 1, "the second pass reaches it");
    assert_eq!(
        scalar(&c, &attempted(1)).await,
        65,
        "backed-off rows were not re-spent"
    );
    assert_eq!(
        scalar(
            &c,
            "SELECT count(*) FROM upgrade_recycles WHERE phase='admitted'"
        )
        .await,
        65,
        "unsettled rows keep their phase"
    );

    // An overdue prefix is paged before retrying in attempt order, not deadline order.
    c.execute_batch(
        "UPDATE upgrade_recycles SET recovery_next_at=created_at,recovery_attempts=3;
         UPDATE upgrade_recycles SET recovery_attempts=1 WHERE created_at=65;",
    )
    .await
    .unwrap();
    crate::import::recover_upgrade_recycles(&db, &guard)
        .await
        .unwrap();
    assert_eq!(
        scalar(
            &c,
            "SELECT count(*) FROM upgrade_recycles WHERE recovery_next_at=0 AND recovery_attempts=3"
        )
        .await,
        64
    );
    assert_eq!(scalar(&c, last).await, 1);
    crate::import::recover_upgrade_recycles(&db, &guard)
        .await
        .unwrap();
    assert_eq!(scalar(&c, last).await, 2);
    assert_eq!(scalar(&c, &attempted(4)).await, 63);
    assert_eq!(
        scalar(
            &c,
            "SELECT recovery_next_at FROM upgrade_recycles WHERE created_at=64"
        )
        .await,
        0
    );
}

// #52 review: a journal deferred at its only trigger (worker startup) recovers after its backoff
// expires with no further deletion, restart or manual pass: the running worker's follow-up check
// starts the pass. Backoff expiry is simulated by moving `recovery_next_at` into the past.
#[tokio::test]
async fn deferred_journal_recovers_after_backoff_without_another_trigger() {
    let base = scratch_dir(&std::env::temp_dir(), "follow-up");
    let _scratch = Scratch(vec![base.clone()]);
    let dbpath = base.join("library.db");
    let db = Arc::new(Database::open_local(&dbpath).await.unwrap());
    let (_, movie) = library(&db, &base).await;
    let bin = base.join("bin");
    std::fs::create_dir(&bin).unwrap();
    let _unlock = Unlock(vec![bin.clone()]);
    configure(&db, MediaDomain::Movies, &bin).await;
    let marker = base.file_name().unwrap().to_str().unwrap().to_owned();
    arm(&marker);
    let (url, server) = serve(db.clone()).await;
    let (status, body) = delete(&url, "movies", 1, "recycle").await;
    assert_eq!(status, 500, "{body}");
    disarm(&marker);
    server.abort();
    let _ = server.await;
    assert!(!movie.exists());
    if !lock_blocks(
        &bin,
        "deferred_journal_recovers_after_backoff_without_another_trigger",
    ) {
        return;
    }
    let phase = "SELECT phase FROM file_deletions WHERE media_type='movies' AND file_id=1";
    let (_, refresh) = crate::providers::router_with_refresh(db.clone(), None);
    let runtime = crate::commands::start(db.clone(), refresh).await.unwrap();
    let c = db.connect().await.unwrap();
    // The startup pass is the only trigger; it cannot observe the bin copy and defers the row.
    let give_up = tokio::time::Instant::now() + Duration::from_secs(60);
    while scalar(
        &c,
        "SELECT recovery_attempts FROM file_deletions WHERE media_type='movies'",
    )
    .await
        == 0
    {
        assert!(
            tokio::time::Instant::now() < give_up,
            "startup pass deferred the row"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(text(&c, phase).await, Some("admitted".into()));
    lock(&bin, false);
    c.execute(
        "UPDATE file_deletions SET recovery_next_at=recovery_next_at-3600 WHERE media_type='movies' AND file_id=1",
        (),
    )
    .await
    .unwrap();
    while text(&c, phase).await.as_deref() != Some("complete") {
        assert!(
            tokio::time::Instant::now() < give_up,
            "the worker's follow-up pass recovers the repaired row"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    runtime.shutdown().await;
    assert_eq!(scalar(&c, "SELECT count(*) FROM movie_files").await, 0);
    assert_eq!(
        scalar(
            &c,
            "SELECT count(*) FROM file_deletion_history WHERE media_type='movie'"
        )
        .await,
        1
    );
    assert_eq!(
        std::fs::read(bin.join("Film (2020)/Film.mkv")).unwrap(),
        b"movie bytes"
    );
}

/// A caller's precondition is checked under the permit before anything is touched: while it
/// fails, the batch is refused with the caller's code and the file and its record stay; once it
/// holds, the same request deletes.
#[tokio::test]
async fn a_failed_precondition_deletes_nothing() {
    let base = scratch_dir(&std::env::temp_dir(), "precondition");
    let _scratch = Scratch(vec![base.clone()]);
    let db = Arc::new(
        Database::open_local(&base.join("library.db"))
            .await
            .unwrap(),
    );
    let (_, movie) = library(&db, &base).await;
    let gate = |holds: bool| -> deletion::Precondition {
        Box::new(move |_| Box::pin(async move { Ok((!holds).then_some("owner_changed")) }))
    };
    let refused = deletion::delete_files_if(
        db.clone(),
        MediaDomain::Movies,
        vec![1],
        deletion::Mode::Permanent,
        Some(gate(false)),
    )
    .await
    .unwrap_err();
    assert_eq!(refused.code(), "owner_changed");
    let c = db.connect().await.unwrap();
    assert_eq!(std::fs::read(&movie).unwrap(), b"movie bytes");
    assert_eq!(scalar(&c, "SELECT count(*) FROM movie_files").await, 1);
    assert_eq!(scalar(&c, "SELECT count(*) FROM file_deletions").await, 0);
    deletion::delete_files_if(
        db.clone(),
        MediaDomain::Movies,
        vec![1],
        deletion::Mode::Permanent,
        Some(gate(true)),
    )
    .await
    .unwrap();
    assert!(!movie.exists());
    assert_eq!(scalar(&c, "SELECT count(*) FROM movie_files").await, 0);
}

#[tokio::test]
async fn confirmed_title_removal_checks_owners_and_journals_each_domain() {
    let base = scratch_dir(&std::env::temp_dir(), "remove-title");
    let _scratch = Scratch(vec![base.clone()]);
    let db = Arc::new(Database::open_local(base.join("library.db")).await.unwrap());
    let (episode, movie) = library(&db, &base).await;
    let c = db.connect().await.unwrap();
    c.execute_batch("UPDATE series SET tvdb_id=42; UPDATE movie_metadata SET tmdb_id=42;
        INSERT INTO notifications(id,name,implementation,settings_json,created_at,updated_at) VALUES('b0df20aa-9e42-4893-a9c0-5fe1e8d8417e','Test','webhook','{}',1,1);
        INSERT INTO notification_scopes(notification_id,media_type,on_delete) SELECT id,'tv',1 FROM notifications;
        INSERT INTO notification_scopes(notification_id,media_type,on_delete) SELECT id,'movies',1 FROM notifications;
        INSERT INTO notification_events(kind,scope,subject_id,payload_json,tag_ids_json,created_at) VALUES('delete','tv',1,json_object('deleted_files',0),'[]',1);")
        .await
        .unwrap();
    let bin = base.join("bin");
    std::fs::create_dir(&bin).unwrap();
    configure(&db, MediaDomain::Tv, &bin).await;
    let (url, server) = serve(db).await;
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(20))
        .build()
        .unwrap();
    for (target, path, mode) in [
        ("tv/series/1", base.join("tv/Show"), "recycle"),
        ("movies/bulk", base.join("movies/Film (2020)"), "permanent"),
    ] {
        let mut body = serde_json::json!({"delete_files":true,"mode":mode,"exclude":true,"owners":[{"id":1,"path":path,"external_id":42,"file_count":2}]});
        if target.ends_with("bulk") {
            body["ids"] = serde_json::json!([1]);
        }
        for (files, status) in [(2, 409), (1, 204)] {
            body["owners"][0]["file_count"] = files.into();
            let response = client
                .delete(format!("{url}/api/v1/{target}"))
                .header("content-type", "application/json")
                .body(body.to_string())
                .send()
                .await
                .unwrap();
            assert_eq!(
                response.status().as_u16(),
                status,
                "{}",
                response.text().await.unwrap()
            );
            if files == 2 {
                assert!(if mode == "recycle" {
                    episode.exists()
                } else {
                    movie.exists()
                });
            }
        }
        if mode == "recycle" {
            assert!(movie.exists());
            assert!(!episode.exists());
        }
    }
    assert!(!movie.exists());
    assert_eq!(
        scalar(
            &c,
            "SELECT count(*) FROM import_list_exclusions WHERE external_id=42"
        )
        .await,
        2
    );
    assert_eq!(
        scalar(
            &c,
            "SELECT count(*) FROM file_deletions WHERE phase='complete'"
        )
        .await,
        2
    );
    assert_eq!(
        scalar(
            &c,
            "SELECT (SELECT count(*) FROM series)+(SELECT count(*) FROM movies)"
        )
        .await,
        0
    );
    // A previous keep-files event for the same ID must remain unchanged.
    assert_eq!(scalar(&c,"SELECT count(*) FROM notification_events WHERE kind='delete' AND json_extract(payload_json,'$.deleted_files')=0 AND created_at=1").await,1);
    assert_eq!(scalar(&c,"SELECT count(DISTINCT scope) FROM notification_events WHERE kind='delete' AND json_extract(payload_json,'$.deleted_files')=1").await,2);
    server.abort();
}
