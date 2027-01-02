//! Bounded FIFO disk writer thread shared by `LogStore`.
//! Owns all disk writes, reads, listings, and generation-guarded prunes so
//! filesystem I/O is serialized, bounded, cancellable, and race-free without
//! ever blocking the worker thread on database commit latency.
use super::{
    RingState, line_visible_to_scope,
    rotation::{DiskLogFile, DiskStream, DiskTier, RotatingDir},
};
use std::{
    collections::{HashMap, VecDeque},
    io,
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicU8, AtomicU64, Ordering},
        mpsc,
    },
    thread::JoinHandle,
    time::Duration,
};

const WRITER_WRITE_CAPACITY: usize = 1024;
const WRITER_CONTROL_CAPACITY: usize = 32;
const DISK_OP_TIMEOUT: Duration = Duration::from_secs(5);
const FLUSH_TIMEOUT: Duration = Duration::from_secs(10);

const STATE_PENDING: u8 = 0;
const STATE_RUNNING: u8 = 1;
const STATE_CANCELLED: u8 = 2;

#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PruneOutcome {
    Pruned(usize),
    Conflict,
}

type CutoffMap = HashMap<(u64, u64), u64>;

/// Non-blocking two-phase disk prune reservation paired with a short SQLite
/// `Immediate` transaction.
///
/// The FIFO worker immediately captures `(st_dev, st_ino) -> byte_offset` at
/// the reserved generation and keeps serving writes, reads, and listings for
/// both streams while `tx.commit().await` runs. Dropping this handle on DB
/// rollback touches nothing on disk; calling `commit_and_prune()` after
/// `tx.commit()` removes only the pre-cutoff bytes/files and preserves every
/// record written after reservation.
pub struct CommittedPrune {
    queue: Arc<(Mutex<QueueState>, Condvar)>,
    ring: Arc<Mutex<RingState>>,
    stream: DiskStream,
    cutoff_rx: mpsc::Receiver<io::Result<CutoffMap>>,
}

impl CommittedPrune {
    /// Executes the paired disk prune after SQLite `tx.commit()` succeeds,
    /// waiting up to `DISK_OP_TIMEOUT` for cutoff capture and file pruning.
    pub fn commit_and_prune(self) -> io::Result<usize> {
        let cutoffs = self
            .cutoff_rx
            .recv_timeout(DISK_OP_TIMEOUT)
            .map_err(|err| match err {
                mpsc::RecvTimeoutError::Timeout => io::Error::new(
                    io::ErrorKind::TimedOut,
                    "log prune cutoff capture timed out",
                ),
                mpsc::RecvTimeoutError::Disconnected => {
                    io::Error::other("log writer terminated during prune cutoff capture")
                }
            })??;
        if cutoffs.is_empty() {
            return Ok(0);
        }
        let (reply_tx, reply_rx) = mpsc::channel();
        {
            let mut ring_guard = self
                .ring
                .lock()
                .map_err(|_| io::Error::other("log ring lock poisoned"))?;
            let next_gen = ring_guard.disk_generation(self.stream).saturating_add(1);
            push_control_to_queue(
                &self.queue,
                WriterCommand::PruneCutoffs {
                    stream: self.stream,
                    cutoffs,
                    generation: next_gen,
                    reply: reply_tx,
                },
            )?;
            ring_guard.set_disk_generation(self.stream, next_gen);
        }
        reply_rx
            .recv_timeout(DISK_OP_TIMEOUT)
            .map_err(|err| match err {
                mpsc::RecvTimeoutError::Timeout => {
                    io::Error::new(io::ErrorKind::TimedOut, "log disk prune timed out")
                }
                mpsc::RecvTimeoutError::Disconnected => {
                    io::Error::other("log writer terminated during committed prune")
                }
            })?
    }
}

enum WriterCommand {
    Write {
        tier: DiskTier,
        line: String,
        generation: u64,
    },
    Flush {
        state: Arc<AtomicU8>,
        reply: mpsc::Sender<()>,
    },
    List {
        stream: DiskStream,
        scope_filter: Option<String>,
        state: Arc<AtomicU8>,
        reply: mpsc::Sender<io::Result<(Vec<DiskLogFile>, u64)>>,
    },
    Read {
        stream: DiskStream,
        filename: String,
        scope_filter: Option<String>,
        state: Arc<AtomicU8>,
        reply: mpsc::Sender<io::Result<Option<String>>>,
    },
    CaptureClearCutoff {
        stream: DiskStream,
        generation: u64,
        reply: mpsc::Sender<io::Result<CutoffMap>>,
    },
    PruneCutoffs {
        stream: DiskStream,
        cutoffs: CutoffMap,
        generation: u64,
        reply: mpsc::Sender<io::Result<usize>>,
    },
    #[cfg(test)]
    PruneIfGeneration {
        stream: DiskStream,
        expected_gen: u64,
        state: Arc<AtomicU8>,
        reply: mpsc::Sender<io::Result<PruneOutcome>>,
    },
    PruneScoped {
        stream: DiskStream,
        scope_filter: Option<String>,
        generation: u64,
        state: Arc<AtomicU8>,
        reply: mpsc::Sender<io::Result<usize>>,
    },
    #[cfg(test)]
    TestBarrier(Arc<std::sync::Barrier>),
}

impl WriterCommand {
    fn is_write(&self) -> bool {
        matches!(self, Self::Write { .. })
    }
}

struct QueueState {
    items: VecDeque<WriterCommand>,
    pending_writes: usize,
    pending_controls: usize,
    closed: bool,
}

fn push_control_to_queue(
    queue: &(Mutex<QueueState>, Condvar),
    cmd: WriterCommand,
) -> io::Result<()> {
    let (lock, cv) = queue;
    let mut state = lock
        .lock()
        .map_err(|_| io::Error::other("log writer queue poisoned"))?;
    if state.closed {
        return Err(io::Error::other("log writer closed"));
    }
    if state.pending_controls >= WRITER_CONTROL_CAPACITY {
        return Err(io::Error::new(
            io::ErrorKind::WouldBlock,
            "log diagnostics queue full",
        ));
    }
    state.items.push_back(cmd);
    state.pending_controls += 1;
    cv.notify_one();
    Ok(())
}

pub(super) struct DiskWriter {
    queue: Arc<(Mutex<QueueState>, Condvar)>,
    applied_app_gen: Arc<AtomicU64>,
    applied_update_gen: Arc<AtomicU64>,
    handle: Option<JoinHandle<()>>,
    dropped: AtomicU64,
}

impl DiskWriter {
    pub(super) fn start(
        dir: RotatingDir,
        ring: Arc<Mutex<RingState>>,
        initial_app_gen: u64,
        initial_update_gen: u64,
    ) -> io::Result<Self> {
        let queue = Arc::new((
            Mutex::new(QueueState {
                items: VecDeque::new(),
                pending_writes: 0,
                pending_controls: 0,
                closed: false,
            }),
            Condvar::new(),
        ));
        let applied_app_gen = Arc::new(AtomicU64::new(initial_app_gen));
        let applied_update_gen = Arc::new(AtomicU64::new(initial_update_gen));
        let worker_queue = queue.clone();
        let worker_app = applied_app_gen.clone();
        let worker_upd = applied_update_gen.clone();
        let handle = std::thread::Builder::new()
            .name("hrrdarr-log-writer".into())
            .spawn(move || {
                run_worker(dir, ring, worker_queue, worker_app, worker_upd);
            })?;
        Ok(Self {
            queue,
            applied_app_gen,
            applied_update_gen,
            handle: Some(handle),
            dropped: AtomicU64::new(0),
        })
    }

    pub(super) fn applied_generation(&self, stream: DiskStream) -> u64 {
        match stream {
            DiskStream::Application => self.applied_app_gen.load(Ordering::Acquire),
            DiskStream::Update => self.applied_update_gen.load(Ordering::Acquire),
        }
    }

    /// Non-blocking write enqueue. Returns `true` if the batch entered the
    /// bounded queue, or `false` if the queue was full or closed.
    pub(super) fn enqueue_batch(&self, writes: &[(DiskTier, String)], generation: u64) -> bool {
        if writes.is_empty() {
            return false;
        }
        let (lock, cv) = &*self.queue;
        let Ok(mut state) = lock.lock() else {
            self.dropped.fetch_add(1, Ordering::Relaxed);
            return false;
        };
        if state.closed || state.pending_writes + writes.len() > WRITER_WRITE_CAPACITY {
            self.dropped.fetch_add(1, Ordering::Relaxed);
            return false;
        }
        for (tier, line) in writes {
            state.items.push_back(WriterCommand::Write {
                tier: *tier,
                line: line.clone(),
                generation,
            });
            state.pending_writes += 1;
        }
        cv.notify_one();
        true
    }

    fn push_control(&self, cmd: WriterCommand) -> io::Result<()> {
        push_control_to_queue(&self.queue, cmd)
    }

    fn wait_control<T>(
        reply_rx: mpsc::Receiver<T>,
        cmd_state: &AtomicU8,
        timeout: Duration,
    ) -> io::Result<T> {
        match reply_rx.recv_timeout(timeout) {
            Ok(value) => Ok(value),
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                Err(io::Error::other("log writer terminated before replying"))
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                let _ = cmd_state.compare_exchange(
                    STATE_PENDING,
                    STATE_CANCELLED,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                );
                Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "log writer timed out",
                ))
            }
        }
    }

    fn send_control<T>(
        &self,
        build: impl FnOnce(Arc<AtomicU8>, mpsc::Sender<T>) -> WriterCommand,
        timeout: Duration,
    ) -> io::Result<T> {
        let (reply_tx, reply_rx) = mpsc::channel();
        let cmd_state = Arc::new(AtomicU8::new(STATE_PENDING));
        self.push_control(build(cmd_state.clone(), reply_tx))?;
        Self::wait_control(reply_rx, &cmd_state, timeout)
    }

    pub(super) fn flush(&self) {
        let _ = self.send_control(
            |state, reply| WriterCommand::Flush { state, reply },
            FLUSH_TIMEOUT,
        );
    }

    pub(super) fn list(
        &self,
        stream: DiskStream,
        scope_filter: Option<&str>,
    ) -> io::Result<(Vec<DiskLogFile>, u64)> {
        let scope = scope_filter.map(str::to_owned);
        self.send_control(
            |state, reply| WriterCommand::List {
                stream,
                scope_filter: scope,
                state,
                reply,
            },
            DISK_OP_TIMEOUT,
        )?
    }

    pub(super) fn read(
        &self,
        stream: DiskStream,
        filename: &str,
        scope_filter: Option<&str>,
    ) -> io::Result<Option<String>> {
        let name = filename.to_owned();
        let scope = scope_filter.map(str::to_owned);
        self.send_control(
            |state, reply| WriterCommand::Read {
                stream,
                filename: name,
                scope_filter: scope,
                state,
                reply,
            },
            DISK_OP_TIMEOUT,
        )?
    }

    /// Pure in-memory validation and non-blocking FIFO cutoff reservation for a
    /// two-phase native diagnostics clear. Performs zero disk I/O inside SQLite's
    /// transaction and never pauses the disk worker while `tx.commit()` runs.
    pub(super) fn reserve_prune_if_generation(
        &self,
        ring: &Arc<Mutex<RingState>>,
        stream: DiskStream,
        expected_gen: u64,
    ) -> io::Result<Option<CommittedPrune>> {
        let mut ring_guard = ring
            .lock()
            .map_err(|_| io::Error::other("log ring lock poisoned"))?;
        let applied = self.applied_generation(stream);
        if applied != expected_gen || ring_guard.disk_generation(stream) != expected_gen {
            return Ok(None);
        }
        let next_gen = expected_gen.saturating_add(1);
        let (cutoff_tx, cutoff_rx) = mpsc::channel();
        self.push_control(WriterCommand::CaptureClearCutoff {
            stream,
            generation: next_gen,
            reply: cutoff_tx,
        })?;
        ring_guard.set_disk_generation(stream, next_gen);
        Ok(Some(CommittedPrune {
            queue: self.queue.clone(),
            ring: ring.clone(),
            stream,
            cutoff_rx,
        }))
    }

    /// Stamps `generation` under `ring` and pushes `PruneScoped` into the FIFO
    /// queue atomically (same `ring -> queue` order as `record()`) so the worker
    /// only advances `applied_gen` to this command's own FIFO position.
    pub(super) fn prune_scoped(
        &self,
        ring: &Mutex<RingState>,
        stream: DiskStream,
        scope_filter: Option<&str>,
    ) -> io::Result<usize> {
        let (reply_tx, reply_rx) = mpsc::channel();
        let cmd_state = Arc::new(AtomicU8::new(STATE_PENDING));
        let scope = scope_filter.map(str::to_owned);
        {
            let mut ring_guard = ring
                .lock()
                .map_err(|_| io::Error::other("log ring lock poisoned"))?;
            let next_gen = ring_guard.disk_generation(stream).saturating_add(1);
            self.push_control(WriterCommand::PruneScoped {
                stream,
                scope_filter: scope,
                generation: next_gen,
                state: cmd_state.clone(),
                reply: reply_tx,
            })?;
            ring_guard.set_disk_generation(stream, next_gen);
        }
        Self::wait_control(reply_rx, &cmd_state, DISK_OP_TIMEOUT)?
    }
}

impl Drop for DiskWriter {
    fn drop(&mut self) {
        let (lock, cv) = &*self.queue;
        if let Ok(mut state) = lock.lock() {
            state.closed = true;
            cv.notify_all();
        }
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn try_begin_control(state: &AtomicU8) -> bool {
    state
        .compare_exchange(
            STATE_PENDING,
            STATE_RUNNING,
            Ordering::AcqRel,
            Ordering::Acquire,
        )
        .is_ok()
}

fn advance_applied(slot: &AtomicU64, generation: u64) {
    slot.fetch_max(generation, Ordering::Release);
}

fn run_worker(
    dir: RotatingDir,
    #[cfg_attr(not(test), allow(unused_variables))] ring: Arc<Mutex<RingState>>,
    queue: Arc<(Mutex<QueueState>, Condvar)>,
    applied_app_gen: Arc<AtomicU64>,
    applied_update_gen: Arc<AtomicU64>,
) {
    loop {
        let cmd = {
            let (lock, cv) = &*queue;
            let Ok(mut state) = lock.lock() else {
                return;
            };
            while state.items.is_empty() && !state.closed {
                let Ok(guard) = cv.wait(state) else {
                    return;
                };
                state = guard;
            }
            let Some(cmd) = state.items.pop_front() else {
                return;
            };
            if cmd.is_write() {
                state.pending_writes = state.pending_writes.saturating_sub(1);
            } else {
                state.pending_controls = state.pending_controls.saturating_sub(1);
            }
            cmd
        };

        let applied_for = |stream: DiskStream| -> &AtomicU64 {
            match stream {
                DiskStream::Application => &applied_app_gen,
                DiskStream::Update => &applied_update_gen,
            }
        };

        match cmd {
            WriterCommand::Write {
                tier,
                line,
                generation,
            } => {
                if let Err(err) = dir.write_line(tier, &line) {
                    eprintln!("event=disk_log_write_failed kind={:?}", err.kind());
                }
                advance_applied(applied_for(tier.stream()), generation);
            }
            WriterCommand::Flush { state, reply } => {
                if try_begin_control(&state) {
                    let _ = reply.send(());
                }
            }
            WriterCommand::List {
                stream,
                scope_filter,
                state,
                reply,
            } => {
                if !try_begin_control(&state) {
                    continue;
                }
                let result = list_with_scope(&dir, stream, scope_filter.as_deref())
                    .map(|files| (files, applied_for(stream).load(Ordering::Acquire)));
                let _ = reply.send(result);
            }
            WriterCommand::Read {
                stream,
                filename,
                scope_filter,
                state,
                reply,
            } => {
                if !try_begin_control(&state) {
                    continue;
                }
                let result = read_with_scope(&dir, stream, &filename, scope_filter.as_deref());
                let _ = reply.send(result);
            }
            WriterCommand::CaptureClearCutoff {
                stream,
                generation,
                reply,
            } => {
                let result = dir.snapshot_offsets(stream);
                advance_applied(applied_for(stream), generation);
                let _ = reply.send(result);
            }
            WriterCommand::PruneCutoffs {
                stream,
                cutoffs,
                generation,
                reply,
            } => {
                let result = dir.prune_cutoffs(stream, &cutoffs);
                advance_applied(applied_for(stream), generation);
                let _ = reply.send(result);
            }
            #[cfg(test)]
            WriterCommand::PruneIfGeneration {
                stream,
                expected_gen,
                state,
                reply,
            } => {
                if !try_begin_control(&state) {
                    continue;
                }
                let result =
                    handle_prune_if_gen(&dir, &ring, stream, expected_gen, applied_for(stream));
                let _ = reply.send(result);
            }
            WriterCommand::PruneScoped {
                stream,
                scope_filter,
                generation,
                state,
                reply,
            } => {
                if !try_begin_control(&state) {
                    advance_applied(applied_for(stream), generation);
                    continue;
                }
                let result = handle_prune_scoped(&dir, stream, scope_filter.as_deref());
                advance_applied(applied_for(stream), generation);
                let _ = reply.send(result);
            }
            #[cfg(test)]
            WriterCommand::TestBarrier(barrier) => {
                barrier.wait();
            }
        }
    }
}

fn list_with_scope(
    dir: &RotatingDir,
    stream: DiskStream,
    scope_filter: Option<&str>,
) -> io::Result<Vec<DiskLogFile>> {
    match (stream, scope_filter) {
        (DiskStream::Application, Some(domain)) => {
            let pred = |line: &str| line_visible_to_scope(line, domain);
            dir.list_matching(stream, Some(&pred))
        }
        _ => dir.list(stream),
    }
}

fn read_with_scope(
    dir: &RotatingDir,
    stream: DiskStream,
    filename: &str,
    scope_filter: Option<&str>,
) -> io::Result<Option<String>> {
    let Some(raw) = dir.read(stream, filename)? else {
        return Ok(None);
    };
    let Some(domain) = scope_filter.filter(|_| stream == DiskStream::Application) else {
        return Ok(Some(raw));
    };
    let mut filtered = String::with_capacity(raw.len());
    for line in raw.lines() {
        if line_visible_to_scope(line, domain) {
            filtered.push_str(line);
            filtered.push('\n');
        }
    }
    if filtered.is_empty() {
        return Ok(None);
    }
    Ok(Some(filtered))
}

#[cfg(test)]
fn handle_prune_if_gen(
    dir: &RotatingDir,
    ring: &Arc<Mutex<RingState>>,
    stream: DiskStream,
    expected_gen: u64,
    applied_gen: &AtomicU64,
) -> io::Result<PruneOutcome> {
    if expected_gen == 0 {
        if !dir.list(stream)?.is_empty() {
            return Ok(PruneOutcome::Conflict);
        }
        let state = ring
            .lock()
            .map_err(|_| io::Error::other("log ring lock poisoned"))?;
        if state.disk_generation(stream) != applied_gen.load(Ordering::Acquire) {
            return Ok(PruneOutcome::Conflict);
        }
        return Ok(PruneOutcome::Pruned(0));
    }

    {
        let mut state = ring
            .lock()
            .map_err(|_| io::Error::other("log ring lock poisoned"))?;
        if applied_gen.load(Ordering::Acquire) != expected_gen
            || state.disk_generation(stream) != expected_gen
        {
            return Ok(PruneOutcome::Conflict);
        }
        let next = state.bump_disk_generation(stream);
        advance_applied(applied_gen, next);
    }

    let removed = dir.prune_filtered(stream, None)?;
    Ok(PruneOutcome::Pruned(removed))
}

fn handle_prune_scoped(
    dir: &RotatingDir,
    stream: DiskStream,
    scope_filter: Option<&str>,
) -> io::Result<usize> {
    match (stream, scope_filter) {
        (DiskStream::Application, Some(domain)) => {
            let keep = |line: &str| !line_visible_to_scope(line, domain);
            dir.prune_filtered(stream, Some(&keep))
        }
        _ => dir.prune_filtered(stream, None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};

    #[test]
    fn timed_out_wait_control_cancels_pending_prune_and_preserves_files() -> io::Result<()> {
        let dir = std::env::temp_dir().join(format!("hrrdarr-cancel-{}", uuid::Uuid::new_v4()));
        std::fs::DirBuilder::new().mode(0o700).create(&dir)?;
        let rot =
            RotatingDir::open_existing_private(&dir, super::super::RotationConfig::default())?;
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
        let writer = DiskWriter::start(rot, ring.clone(), 1, 1)?;

        // 1. Hold worker on a barrier, queue a real STATE_PENDING prune, and
        // exercise `wait_control`'s timeout cancellation path.
        let barrier = Arc::new(std::sync::Barrier::new(2));
        writer.push_control(WriterCommand::TestBarrier(barrier.clone()))?;
        let (reply_tx, reply_rx) = mpsc::channel();
        let cmd_state = Arc::new(AtomicU8::new(STATE_PENDING));
        writer.push_control(WriterCommand::PruneIfGeneration {
            stream: DiskStream::Update,
            expected_gen: 1,
            state: cmd_state.clone(),
            reply: reply_tx,
        })?;
        let err = DiskWriter::wait_control(reply_rx, &cmd_state, Duration::from_millis(20))
            .expect_err("pending prune behind stalled worker must time out");
        assert_eq!(err.kind(), io::ErrorKind::TimedOut);
        assert_eq!(cmd_state.load(Ordering::Acquire), STATE_CANCELLED);
        barrier.wait();
        writer.flush();
        let (files, generation) = writer.list(DiskStream::Update, None)?;
        assert_eq!(files.len(), 1);
        assert_eq!(generation, 1);

        // 2. Dropping a `CommittedPrune` (DB rollback) touches nothing on disk.
        let aborted = writer
            .reserve_prune_if_generation(&ring, DiskStream::Update, 1)?
            .expect("reservation should succeed for matching generation");
        drop(aborted);
        writer.flush();
        let (files_after_abort, gen_after_abort) = writer.list(DiskStream::Update, None)?;
        assert_eq!(files_after_abort.len(), 1);
        assert_eq!(gen_after_abort, 2);

        // 3. An undecided `CommittedPrune` NEVER stalls the worker: writes,
        // reads, and flushes for BOTH streams succeed immediately while the
        // commit is pending, and committing later strips only pre-cutoff bytes.
        let pending_app = writer
            .reserve_prune_if_generation(&ring, DiskStream::Application, 1)?
            .expect("app reservation should succeed");
        {
            let mut state = ring.lock().unwrap();
            let next_app = state.disk_generation(DiskStream::Application) + 1;
            assert!(writer.enqueue_batch(
                &[(
                    DiskTier::Info,
                    "2027-01-01T00:00:05.000Z|Info|system|hrrdarr::http|after-reserve".into(),
                )],
                next_app,
            ));
            state.set_disk_generation(DiskStream::Application, next_app);
            let next_upd = state.disk_generation(DiskStream::Update) + 1;
            assert!(writer.enqueue_batch(
                &[(
                    DiskTier::Update,
                    "2027-01-01T00:00:05.000Z|Info|system|hrrdarr::update|concurrent-upd".into(),
                )],
                next_upd,
            ));
            state.set_disk_generation(DiskStream::Update, next_upd);
        }
        // Worker stays responsive without waiting for `pending_app`.
        writer.flush();
        let upd_text = writer
            .read(DiskStream::Update, "update.txt", None)?
            .expect("update log readable while app clear commit is pending");
        assert!(upd_text.contains("concurrent-upd"));

        // Completing the slow commit strips only `before-clear` and preserves
        // `after-reserve` in a 0600 file.
        assert_eq!(pending_app.commit_and_prune()?, 1);
        let app_text = writer
            .read(DiskStream::Application, "hrrdarr.txt", None)?
            .expect("post-reserve log must survive committed cutoff prune");
        assert!(!app_text.contains("before-clear"));
        assert!(app_text.contains("after-reserve"));
        assert_eq!(
            std::fs::symlink_metadata(dir.join("hrrdarr.txt"))?
                .permissions()
                .mode()
                & 0o777,
            0o600
        );

        drop(writer);
        std::fs::remove_dir_all(dir)?;
        Ok(())
    }
}
