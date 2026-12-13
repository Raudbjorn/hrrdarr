//! Crash-injection and cross-device recovery tests for explicit deletion. The hook simulates
//! process death at a chosen cut point for one owned scratch path; restart recovery then runs
//! through the real command-worker startup.
use super::*;
use std::{os::unix::fs::MetadataExt, path::PathBuf, sync::Mutex, time::Duration};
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
    c.execute_batch("INSERT INTO seasons VALUES(1,1,1);")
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
        },
        crate::commands::now().unwrap(),
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
}
async fn serve(db: Arc<Database>) -> (String, tokio::task::JoinHandle<()>) {
    let app = crate::media_files::router(db.clone()).merge(router(db));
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
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    while crate::import::permit_held(permit) {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the pass releases the permit once its effect finishes"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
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
