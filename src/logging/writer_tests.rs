use super::*;
use crate::logging::rotation::{MIN_MAX_FILE_BYTES, RotationConfig};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
use std::path::PathBuf;

struct TempDir(PathBuf);
impl TempDir {
    fn private() -> io::Result<Self> {
        let path = std::env::temp_dir().join(format!("hrrdarr-writer-{}", uuid::Uuid::new_v4()));
        std::fs::DirBuilder::new().mode(0o700).create(&path)?;
        Ok(Self(path))
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::set_permissions(&self.0, std::fs::Permissions::from_mode(0o700));
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn enqueue_line(writer: &DiskWriter, ring: &Mutex<RingState>, tier: DiskTier, line: &str) -> u64 {
    let mut state = ring.lock().unwrap();
    let next = state.disk_generation(tier.stream()) + 1;
    assert!(writer.enqueue_batch(&[(tier, line.to_owned())], next));
    state.set_disk_generation(tier.stream(), next);
    next
}

#[test]
fn timed_out_wait_control_cancels_pending_prune_and_preserves_files() -> io::Result<()> {
    let dir = TempDir::private()?;
    let rot = RotatingDir::open_existing_private(&dir.0, RotationConfig::default())?;
    rot.write_line(
        DiskTier::Info,
        "2027-01-01T00:00:00.000Z|Info|system|hrrdarr::http|before-clear",
    )?;
    rot.write_line(
        DiskTier::Update,
        "2027-01-01T00:00:00.000Z|Info|system|hrrdarr::update|keep",
    )?;
    let mut init_ring = RingState::default();
    init_ring.set_disk_generation(DiskStream::Application, 1);
    init_ring.set_disk_generation(DiskStream::Update, 1);
    let ring = Arc::new(Mutex::new(init_ring));
    let writer = DiskWriter::start(rot, 1, 1)?;

    // 1. Hold worker on a barrier, queue a real STATE_PENDING prune, and
    // exercise `wait_control`'s timeout cancellation path.
    let barrier = Arc::new(std::sync::Barrier::new(2));
    writer.push_control(WriterCommand::TestBarrier(barrier.clone()))?;
    let (reply_tx, reply_rx) = mpsc::channel();
    let cmd_state = Arc::new(AtomicU8::new(STATE_PENDING));
    writer.push_control(WriterCommand::PruneScoped {
        stream: DiskStream::Update,
        scope_filter: None,
        generation: 2,
        state: cmd_state.clone(),
        reply: reply_tx,
    })?;
    let err = DiskWriter::wait_control(reply_rx, &cmd_state, Duration::from_millis(20))
        .expect_err("pending prune behind stalled worker must time out");
    assert_eq!(err.kind(), io::ErrorKind::TimedOut);
    assert_eq!(cmd_state.load(Ordering::Acquire), STATE_CANCELLED);
    barrier.wait();
    writer.flush();
    let (files, _) = writer.list(DiskStream::Update, None)?;
    assert_eq!(files.len(), 1);
    ring.lock()
        .unwrap()
        .set_disk_generation(DiskStream::Update, 2);

    // 2. Dropping a `CommittedPrune` (DB rollback) touches nothing on disk.
    let aborted = writer
        .reserve_prune_if_generation(&ring, DiskStream::Update, 2)?
        .expect("reservation should succeed for matching generation");
    drop(aborted);
    writer.flush();
    let (files_after_abort, gen_after_abort) = writer.list(DiskStream::Update, None)?;
    assert_eq!(files_after_abort.len(), 1);
    assert_eq!(gen_after_abort, 3);

    // 3. An undecided `CommittedPrune` NEVER stalls the worker: writes, reads,
    // and flushes for BOTH streams succeed immediately while the commit is
    // pending, and committing later strips only pre-cutoff bytes.
    let pending_app = writer
        .reserve_prune_if_generation(&ring, DiskStream::Application, 1)?
        .expect("app reservation should succeed");
    enqueue_line(
        &writer,
        &ring,
        DiskTier::Info,
        "2027-01-01T00:00:05.000Z|Info|system|hrrdarr::http|after-reserve",
    );
    enqueue_line(
        &writer,
        &ring,
        DiskTier::Update,
        "2027-01-01T00:00:05.000Z|Info|system|hrrdarr::update|concurrent-upd",
    );
    writer.flush();
    let upd_text = writer
        .read(DiskStream::Update, "update.txt", None)?
        .expect("update log readable while app clear commit is pending");
    assert!(upd_text.contains("concurrent-upd"));

    assert_eq!(pending_app.commit_and_prune()?, 1);
    let app_text = writer
        .read(DiskStream::Application, "hrrdarr.txt", None)?
        .expect("post-reserve log must survive committed cutoff prune");
    assert!(!app_text.contains("before-clear"));
    assert!(app_text.contains("after-reserve"));
    assert_eq!(
        std::fs::symlink_metadata(dir.0.join("hrrdarr.txt"))?
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
    Ok(())
}

#[test]
fn pending_cutoffs_survive_scoped_rewrites_and_overlapping_native_clears() -> io::Result<()> {
    let dir = TempDir::private()?;
    let rot = RotatingDir::open_existing_private(&dir.0, RotationConfig::default())?;
    rot.write_line(
        DiskTier::Info,
        "2027-01-01T00:00:01.000Z|Info|tv|hrrdarr::tv|tv-before-r1",
    )?;
    rot.write_line(
        DiskTier::Info,
        "2027-01-01T00:00:02.000Z|Info|movies|hrrdarr::movies|movies-before-r1",
    )?;
    let mut init_ring = RingState::default();
    init_ring.set_disk_generation(DiskStream::Application, 1);
    let ring = Arc::new(Mutex::new(init_ring));
    let writer = DiskWriter::start(rot, 1, 0)?;

    // Native clear R1 captures mixed-domain hrrdarr.txt, then post-R1 records arrive.
    let r1 = writer
        .reserve_prune_if_generation(&ring, DiskStream::Application, 1)?
        .expect("R1 reservation");
    let g_after_mid = enqueue_line(
        &writer,
        &ring,
        DiskTier::Info,
        "2027-01-01T00:00:03.000Z|Info|tv|hrrdarr::tv|tv-between-r1-r2",
    );
    let _ = g_after_mid;
    let g_after_movies_mid = enqueue_line(
        &writer,
        &ring,
        DiskTier::Info,
        "2027-01-01T00:00:04.000Z|Info|movies|hrrdarr::movies|movies-between-r1-r2",
    );
    writer.flush();

    // Concurrent V3 DeleteLogFiles for Sonarr ("tv") rewrites hrrdarr.txt to a new
    // inode keeping only movie lines while R1 is still pending.
    assert_eq!(
        writer.prune_scoped(&ring, DiskStream::Application, Some("tv"))?,
        1
    );
    let after_scoped_gen = ring
        .lock()
        .unwrap()
        .disk_generation(DiskStream::Application);
    assert!(after_scoped_gen > g_after_movies_mid);

    // Overlapping second native clear R2 captures the rewritten file (covering
    // movies-before-r1 and movies-between-r1-r2), then post-R2 record arrives.
    let r2 = writer
        .reserve_prune_if_generation(&ring, DiskStream::Application, after_scoped_gen)?
        .expect("R2 reservation");
    enqueue_line(
        &writer,
        &ring,
        DiskTier::Info,
        "2027-01-01T00:00:05.000Z|Info|movies|hrrdarr::movies|movies-after-r2",
    );
    writer.flush();

    // R1 commits first: must still delete `movies-before-r1` on the rewritten
    // inode AND rebase R2 onto the newly rewritten inode.
    assert_eq!(r1.commit_and_prune()?, 1);
    let mid_text = writer
        .read(DiskStream::Application, "hrrdarr.txt", None)?
        .expect("post-R1 records survive");
    assert!(!mid_text.contains("tv-before-r1"));
    assert!(!mid_text.contains("movies-before-r1"));
    assert!(!mid_text.contains("tv-between-r1-r2"));
    assert!(mid_text.contains("movies-between-r1-r2"));
    assert!(mid_text.contains("movies-after-r2"));

    // R2 commits second: must delete `movies-between-r1-r2` on the rebased inode
    // and preserve only `movies-after-r2`.
    assert_eq!(r2.commit_and_prune()?, 1);
    let final_text = writer
        .read(DiskStream::Application, "hrrdarr.txt", None)?
        .expect("post-R2 record survives");
    assert!(!final_text.contains("movies-between-r1-r2"));
    assert!(final_text.contains("movies-after-r2"));
    Ok(())
}

#[test]
fn pinned_cutoffs_do_not_corrupt_new_files_across_archive_evictions() -> io::Result<()> {
    let dir = TempDir::private()?;
    let config = RotationConfig {
        max_file_bytes: MIN_MAX_FILE_BYTES,
        max_archive_files: 1,
    };
    let rot = RotatingDir::open_existing_private(&dir.0, config)?;
    let pad = "a".repeat(3000);
    rot.write_line(DiskTier::Info, &format!("before-r1-{pad}"))?;
    let initial_ino = std::fs::symlink_metadata(dir.0.join("hrrdarr.txt"))?.ino();

    let mut init_ring = RingState::default();
    init_ring.set_disk_generation(DiskStream::Application, 1);
    let ring = Arc::new(Mutex::new(init_ring));
    let writer = DiskWriter::start(rot, 1, 0)?;

    // Capture initial file, then force multiple rotations with max_archive_files=1
    // so the captured file is rotated out and unlinked (and its inode may be
    // reused by the OS for a later post-reservation file).
    let r1 = writer
        .reserve_prune_if_generation(&ring, DiskStream::Application, 1)?
        .expect("R1 reservation");
    writer.flush();
    for i in 0..5 {
        enqueue_line(
            &writer,
            &ring,
            DiskTier::Info,
            &format!("post-reserve-{i:02}-{pad}"),
        );
    }
    writer.flush();

    // Even if the filesystem recycled `initial_ino` onto one of the new files,
    // committing R1 must leave all post-reservation files intact.
    let _ = initial_ino;
    assert_eq!(r1.commit_and_prune()?, 0);
    let active = writer
        .read(DiskStream::Application, "hrrdarr.txt", None)?
        .expect("active post-reserve file must survive");
    let archive = writer
        .read(DiskStream::Application, "hrrdarr.0.txt", None)?
        .expect("archived post-reserve file must survive");
    assert!(active.contains("post-reserve-04-"));
    assert!(archive.contains("post-reserve-03-"));
    Ok(())
}

#[test]
fn committed_prune_never_drops_under_full_control_queue() -> io::Result<()> {
    let dir = TempDir::private()?;
    let rot = RotatingDir::open_existing_private(&dir.0, RotationConfig::default())?;
    rot.write_line(
        DiskTier::Info,
        "2027-01-01T00:00:00.000Z|Info|system|hrrdarr::http|must-be-pruned",
    )?;
    let mut init_ring = RingState::default();
    init_ring.set_disk_generation(DiskStream::Application, 1);
    let ring = Arc::new(Mutex::new(init_ring));
    let writer = DiskWriter::start(rot, 1, 0)?;

    // Reserve a committed prune while the queue is healthy, then stall the
    // worker behind a barrier and fill EVERY remaining control slot.
    let committed = writer
        .reserve_prune_if_generation(&ring, DiskStream::Application, 1)?
        .expect("reservation should succeed");
    writer.flush();

    let barrier = Arc::new(std::sync::Barrier::new(2));
    writer.push_control(WriterCommand::TestBarrier(barrier.clone()))?;
    // Push non-blocking controls until the queue rejects with WouldBlock
    // because the final slot is reserved for `committed`.
    let mut pushed = 0usize;
    loop {
        let (tx, _rx) = mpsc::channel();
        let state = Arc::new(AtomicU8::new(STATE_PENDING));
        match writer.push_control(WriterCommand::Flush { state, reply: tx }) {
            Ok(()) => pushed += 1,
            Err(err) => {
                assert_eq!(err.kind(), io::ErrorKind::WouldBlock);
                break;
            }
        }
    }
    assert!(
        (WRITER_CONTROL_CAPACITY - 2..=WRITER_CONTROL_CAPACITY - 1).contains(&pushed),
        "expected queue saturation minus reserved slot, got {pushed}"
    );

    // Unblock the barrier from a background thread right after `commit_and_prune`
    // enqueues into its reserved slot — `commit_and_prune` MUST NOT return WouldBlock.
    let unblock = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(30));
        barrier.wait();
    });
    let pruned = committed.commit_and_prune()?;
    unblock.join().unwrap();
    assert_eq!(pruned, 1);
    assert!(writer.list(DiskStream::Application, None)?.0.is_empty());

    // Dropping an uncommitted reservation also releases its reserved slot cleanly.
    let gen_after = ring
        .lock()
        .unwrap()
        .disk_generation(DiskStream::Application);
    let aborted = writer
        .reserve_prune_if_generation(&ring, DiskStream::Application, gen_after)?
        .expect("second reservation");
    drop(aborted);
    writer.flush();
    let reserved_after_drop = writer.queue.0.lock().unwrap().reserved_commits;
    assert_eq!(reserved_after_drop, 0);
    Ok(())
}

#[test]
fn failed_committed_prune_is_preserved_and_retried_until_recovery() -> io::Result<()> {
    if rustix::process::geteuid().is_root() {
        return Ok(());
    }
    let dir = TempDir::private()?;
    let rot = RotatingDir::open_existing_private(&dir.0, RotationConfig::default())?;
    rot.write_line(
        DiskTier::Info,
        "2027-01-01T00:00:00.000Z|Info|system|hrrdarr::http|before-failed-prune",
    )?;
    let mut init_ring = RingState::default();
    init_ring.set_disk_generation(DiskStream::Application, 1);
    let ring = Arc::new(Mutex::new(init_ring));
    let writer = DiskWriter::start(rot, 1, 0)?;

    let committed = writer
        .reserve_prune_if_generation(&ring, DiskStream::Application, 1)?
        .expect("reservation should succeed");
    enqueue_line(
        &writer,
        &ring,
        DiskTier::Info,
        "2027-01-01T00:00:05.000Z|Info|system|hrrdarr::http|after-reserve-keep",
    );
    writer.flush();

    // Force the atomic suffix rewrite to fail with PermissionDenied while
    // keeping directory reads/stats allowed.
    std::fs::set_permissions(&dir.0, std::fs::Permissions::from_mode(0o500))?;
    let err = committed
        .commit_and_prune()
        .expect_err("read-only log dir must fail suffix rewrite");
    assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);

    // While the directory remains non-writable (0o500), a second sequential
    // clear can still capture existing logs and append to the existing 0600
    // file, then fail on commit and coalesce its larger cutoff into the single
    // O(1)-bounded per-stream recovery slot without losing either boundary.
    let gen_after_fail = ring
        .lock()
        .unwrap()
        .disk_generation(DiskStream::Application);
    let committed_two = writer
        .reserve_prune_if_generation(&ring, DiskStream::Application, gen_after_fail)?
        .expect("second reservation should succeed in 0o500 dir");
    enqueue_line(
        &writer,
        &ring,
        DiskTier::Info,
        "2027-01-01T00:00:10.000Z|Info|system|hrrdarr::http|after-second-reserve",
    );
    writer.flush();
    let err2 = committed_two
        .commit_and_prune()
        .expect_err("second commit in read-only dir must also fail");
    assert_eq!(err2.kind(), io::ErrorKind::PermissionDenied);

    // Restore directory writeability: the next read/flush must recover BOTH
    // coalesced committed prunes, stripping both pre-cutoff records while
    // keeping only `after-second-reserve` in 0600 mode.
    std::fs::set_permissions(&dir.0, std::fs::Permissions::from_mode(0o700))?;
    let recovered = writer
        .read(DiskStream::Application, "hrrdarr.txt", None)?
        .expect("post-second-reserve record must survive recovered prune");
    assert!(!recovered.contains("before-failed-prune"));
    assert!(!recovered.contains("after-reserve-keep"));
    assert!(recovered.contains("after-second-reserve"));
    assert_eq!(
        std::fs::symlink_metadata(dir.0.join("hrrdarr.txt"))?
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
    Ok(())
}

#[test]
fn failed_capture_rejects_reservation_before_db_commit_and_releases_slot() -> io::Result<()> {
    let dir = TempDir::private()?;
    let rot = RotatingDir::open_existing_private(&dir.0, RotationConfig::default())?;
    rot.write_line(
        DiskTier::Info,
        "2027-01-01T00:00:00.000Z|Info|system|hrrdarr::http|existing",
    )?;
    let mut init_ring = RingState::default();
    init_ring.set_disk_generation(DiskStream::Application, 1);
    let ring = Arc::new(Mutex::new(init_ring));
    let writer = DiskWriter::start(rot, 1, 0)?;

    // Tamper the active log file mode so capture_cutoffs refuses it.
    std::fs::set_permissions(
        dir.0.join("hrrdarr.txt"),
        std::fs::Permissions::from_mode(0o644),
    )?;
    let err = writer
        .reserve_prune_if_generation(&ring, DiskStream::Application, 1)
        .err()
        .expect("capture failure must surface before DB commit");
    assert_eq!(err.kind(), io::ErrorKind::Other);
    writer.flush();
    assert_eq!(writer.queue.0.lock().unwrap().reserved_commits, 0);
    Ok(())
}
