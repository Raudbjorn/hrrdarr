//! Bounded FIFO disk writer thread shared by `LogStore`.
//! Owns all disk writes, reads, listings, and generation-guarded prunes so
//! filesystem I/O is serialized, bounded, cancellable, and race-free.
use super::{
    RingState, line_visible_to_scope,
    rotation::{DiskLogFile, DiskStream, DiskTier, RotatingDir},
};
use std::{
    collections::VecDeque,
    io,
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering},
        mpsc,
    },
    thread::JoinHandle,
    time::Duration,
};

const WRITER_WRITE_CAPACITY: usize = 1024;
const WRITER_CONTROL_CAPACITY: usize = 32;
const DISK_OP_TIMEOUT: Duration = Duration::from_secs(5);
const FLUSH_TIMEOUT: Duration = Duration::from_secs(10);
const GATE_POLL_INTERVAL: Duration = Duration::from_millis(50);

const STATE_PENDING: u8 = 0;
const STATE_RUNNING: u8 = 1;
const STATE_CANCELLED: u8 = 2;

const GATE_PENDING: u8 = 0;
const GATE_COMMITTED: u8 = 1;
const GATE_ABORTED: u8 = 2;

#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PruneOutcome {
    Pruned(usize),
    Conflict,
}

/// Two-phase commit gate pairing a short SQLite `Immediate` transaction with a
/// queued FIFO disk prune. Dropping without calling `release()` atomically aborts
/// the queued prune so disk files are never deleted when SQLite rolls back.
pub struct CommittedPrune {
    gate: Arc<(Mutex<u8>, Condvar)>,
    reply_rx: Option<mpsc::Receiver<io::Result<usize>>>,
    decided: bool,
}

impl CommittedPrune {
    fn new(gate: Arc<(Mutex<u8>, Condvar)>, reply_rx: mpsc::Receiver<io::Result<usize>>) -> Self {
        Self {
            gate,
            reply_rx: Some(reply_rx),
            decided: false,
        }
    }

    fn signal(&mut self, value: u8) -> bool {
        if self.decided {
            return false;
        }
        self.decided = true;
        let (lock, cv) = &*self.gate;
        if let Ok(mut state) = lock.lock()
            && *state == GATE_PENDING
        {
            *state = value;
            cv.notify_all();
            return true;
        }
        false
    }

    /// Synchronously releases the queued disk prune right after `tx.commit()`
    /// succeeds (in-memory condvar notify only; never blocks on I/O).
    pub fn release(&mut self) -> bool {
        self.signal(GATE_COMMITTED)
    }

    /// Waits up to `DISK_OP_TIMEOUT` for an already-released disk prune to finish.
    pub fn wait_released(mut self) -> io::Result<usize> {
        let Some(rx) = self.reply_rx.take() else {
            return Ok(0);
        };
        rx.recv_timeout(DISK_OP_TIMEOUT).map_err(|err| match err {
            mpsc::RecvTimeoutError::Timeout => {
                io::Error::new(io::ErrorKind::TimedOut, "log disk prune timed out")
            }
            mpsc::RecvTimeoutError::Disconnected => {
                io::Error::other("log writer terminated during committed prune")
            }
        })?
    }
}

impl Drop for CommittedPrune {
    fn drop(&mut self) {
        if !self.decided {
            let _ = self.signal(GATE_ABORTED);
        }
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
    PruneCommitted {
        stream: DiskStream,
        generation: u64,
        gate: Arc<(Mutex<u8>, Condvar)>,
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

pub(super) struct DiskWriter {
    queue: Arc<(Mutex<QueueState>, Condvar)>,
    closed: Arc<AtomicBool>,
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
        let closed = Arc::new(AtomicBool::new(false));
        let applied_app_gen = Arc::new(AtomicU64::new(initial_app_gen));
        let applied_update_gen = Arc::new(AtomicU64::new(initial_update_gen));
        let worker_queue = queue.clone();
        let worker_closed = closed.clone();
        let worker_app = applied_app_gen.clone();
        let worker_upd = applied_update_gen.clone();
        let handle = std::thread::Builder::new()
            .name("hrrdarr-log-writer".into())
            .spawn(move || {
                run_worker(
                    dir,
                    ring,
                    worker_queue,
                    worker_closed,
                    worker_app,
                    worker_upd,
                );
            })?;
        Ok(Self {
            queue,
            closed,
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
        let (lock, cv) = &*self.queue;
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

    /// Pure in-memory validation and FIFO reservation for a two-phase native
    /// diagnostics clear. Performs zero disk I/O so it is safe to call inside a
    /// short SQLite `Immediate` transaction before `tx.commit()`.
    pub(super) fn reserve_prune_if_generation(
        &self,
        ring: &Mutex<RingState>,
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
        let gate = Arc::new((Mutex::new(GATE_PENDING), Condvar::new()));
        let (reply_tx, reply_rx) = mpsc::channel();
        self.push_control(WriterCommand::PruneCommitted {
            stream,
            generation: next_gen,
            gate: gate.clone(),
            reply: reply_tx,
        })?;
        ring_guard.set_disk_generation(stream, next_gen);
        Ok(Some(CommittedPrune::new(gate, reply_rx)))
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
        self.closed.store(true, Ordering::Release);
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

fn wait_for_gate(gate: &(Mutex<u8>, Condvar), closed: &AtomicBool) -> bool {
    let (lock, cv) = gate;
    let Ok(mut state) = lock.lock() else {
        return false;
    };
    while *state == GATE_PENDING {
        if closed.load(Ordering::Acquire) {
            *state = GATE_ABORTED;
            return false;
        }
        let Ok((guard, _)) =
            cv.wait_timeout_while(state, GATE_POLL_INTERVAL, |s| *s == GATE_PENDING)
        else {
            return false;
        };
        state = guard;
    }
    *state == GATE_COMMITTED
}

fn advance_applied(slot: &AtomicU64, generation: u64) {
    slot.fetch_max(generation, Ordering::Release);
}

fn run_worker(
    dir: RotatingDir,
    #[cfg_attr(not(test), allow(unused_variables))] ring: Arc<Mutex<RingState>>,
    queue: Arc<(Mutex<QueueState>, Condvar)>,
    closed: Arc<AtomicBool>,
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
            WriterCommand::PruneCommitted {
                stream,
                generation,
                gate,
                reply,
            } => {
                if wait_for_gate(&gate, &closed) {
                    let result = dir.prune_filtered(stream, None);
                    advance_applied(applied_for(stream), generation);
                    let _ = reply.send(result);
                } else {
                    advance_applied(applied_for(stream), generation);
                }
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
    use std::os::unix::fs::DirBuilderExt;

    #[test]
    fn timed_out_wait_control_cancels_pending_prune_and_preserves_files() -> io::Result<()> {
        let dir = std::env::temp_dir().join(format!("hrrdarr-cancel-{}", uuid::Uuid::new_v4()));
        std::fs::DirBuilder::new().mode(0o700).create(&dir)?;
        let rot =
            RotatingDir::open_existing_private(&dir, super::super::RotationConfig::default())?;
        rot.write_line(
            DiskTier::Update,
            "2027-01-01T00:00:00.000Z|Info|system|hrrdarr::update|keep",
        )?;
        let mut init_ring = RingState::default();
        init_ring.set_disk_generation(DiskStream::Update, 1);
        let ring = Arc::new(Mutex::new(init_ring));
        let writer = DiskWriter::start(rot, ring.clone(), 0, 1)?;

        // Hold the worker thread on a barrier, queue a real STATE_PENDING prune
        // behind it, and exercise `wait_control`'s timeout cancellation path.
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

        // Release the worker and verify the cancelled prune is skipped cleanly.
        barrier.wait();
        writer.flush();
        let (files, generation) = writer.list(DiskStream::Update, None)?;
        assert_eq!(files.len(), 1);
        assert_eq!(generation, 1);

        // Also verify dropping a `CommittedPrune` (DB rollback) skips disk deletion,
        // while a delayed commit across multiple gate poll intervals still releases and prunes.
        let reserved = writer
            .reserve_prune_if_generation(&ring, DiskStream::Update, 1)?
            .expect("reservation should succeed for matching generation");
        drop(reserved);
        writer.flush();
        let (files_after_abort, gen_after_abort) = writer.list(DiskStream::Update, None)?;
        assert_eq!(files_after_abort.len(), 1);
        assert_eq!(gen_after_abort, 2);

        let mut slow_commit = writer
            .reserve_prune_if_generation(&ring, DiskStream::Update, 2)?
            .expect("second reservation should succeed");
        std::thread::sleep(GATE_POLL_INTERVAL * 3);
        assert!(slow_commit.release());
        assert_eq!(slow_commit.wait_released()?, 1);
        let (files_after_commit, gen_after_commit) = writer.list(DiskStream::Update, None)?;
        assert!(files_after_commit.is_empty());
        assert_eq!(gen_after_commit, 3);

        drop(writer);
        std::fs::remove_dir_all(dir)?;
        Ok(())
    }
}
