//! Bounded FIFO disk writer thread shared by `LogStore`.
//! Owns all disk writes, reads, listings, and generation-guarded prunes so
//! filesystem I/O is serialized, bounded, cancellable, and race-free without
//! ever blocking the worker thread on database commit latency.
use super::{
    RingState, line_visible_to_scope,
    rotation::{DiskLogFile, DiskStream, DiskTier, PendingCutoffs, RotatingDir},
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
    time::{Duration, Instant},
};

const WRITER_WRITE_CAPACITY: usize = 1024;
const WRITER_CONTROL_CAPACITY: usize = 32;
const DISK_OP_TIMEOUT: Duration = Duration::from_secs(5);
const FLUSH_TIMEOUT: Duration = Duration::from_secs(10);
const COMMIT_RETRY_INTERVAL: Duration = Duration::from_millis(250);

const RECOVERY_APP_ID: u64 = u64::MAX;
const RECOVERY_UPDATE_ID: u64 = u64::MAX - 1;
const MAX_NORMAL_RESERVATION_ID: u64 = u64::MAX - 2;

const STATE_PENDING: u8 = 0;
const STATE_RUNNING: u8 = 1;
const STATE_CANCELLED: u8 = 2;

/// Non-blocking two-phase disk prune reservation paired with a short SQLite
/// `Immediate` transaction.
///
/// Reserving pre-allocates both the FIFO cutoff capture and the follow-up
/// committed-prune control slot before SQLite commits, so `commit_and_prune()`
/// can never fail with `WouldBlock` under control-queue saturation. Dropping
/// this handle on DB rollback cancels the worker-side reservation without
/// touching disk; committing strips only pre-cutoff bytes across rotations and
/// worker-owned rewrites while preserving every post-reservation record.
pub struct CommittedPrune {
    queue: Arc<(Mutex<QueueState>, Condvar)>,
    ring: Arc<Mutex<RingState>>,
    stream: DiskStream,
    reservation_id: u64,
    aborted: Arc<AtomicBool>,
    armed: bool,
}

/// Blocking waiter returned by `CommittedPrune::enqueue_commit()` after the
/// uncancellable `CommitClear` command has already entered the FIFO worker queue.
pub struct CommitWaiter {
    reply_rx: mpsc::Receiver<io::Result<usize>>,
}

impl CommitWaiter {
    /// Waits up to `DISK_OP_TIMEOUT` for the already-enqueued disk prune to finish.
    pub fn wait(self) -> io::Result<usize> {
        self.reply_rx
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

impl CommittedPrune {
    /// Non-blocking handoff after SQLite `tx.commit()` succeeds: converts the
    /// pre-reserved control slot into an uncancellable FIFO `CommitClear`
    /// command so queue saturation or blocking-pool delay can never drop a
    /// committed clear's disk effect.
    pub fn enqueue_commit(mut self) -> io::Result<CommitWaiter> {
        let (reply_tx, reply_rx) = mpsc::channel();
        let mut ring_guard = self
            .ring
            .lock()
            .map_err(|_| io::Error::other("log ring lock poisoned"))?;
        let (lock, cv) = &*self.queue;
        let mut state = lock
            .lock()
            .map_err(|_| io::Error::other("log writer queue poisoned"))?;
        self.armed = false;
        state.reserved_commits = state.reserved_commits.saturating_sub(1);
        if state.closed {
            self.aborted.store(true, Ordering::Release);
            state.cancelled_reservations.push(self.reservation_id);
            cv.notify_one();
            return Err(io::Error::other("log writer closed"));
        }
        let next_gen = ring_guard.disk_generation(self.stream).saturating_add(1);
        state.items.push_back(WriterCommand::CommitClear {
            reservation_id: self.reservation_id,
            stream: self.stream,
            generation: next_gen,
            reply: reply_tx,
        });
        state.pending_controls += 1;
        ring_guard.set_disk_generation(self.stream, next_gen);
        cv.notify_one();
        Ok(CommitWaiter { reply_rx })
    }

    /// Enqueues the committed disk prune and waits for completion.
    #[cfg(test)]
    pub fn commit_and_prune(self) -> io::Result<usize> {
        self.enqueue_commit()?.wait()
    }
}

impl Drop for CommittedPrune {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        self.aborted.store(true, Ordering::Release);
        let (lock, cv) = &*self.queue;
        if let Ok(mut state) = lock.lock() {
            state.reserved_commits = state.reserved_commits.saturating_sub(1);
            state.cancelled_reservations.push(self.reservation_id);
            cv.notify_one();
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
    CaptureClearCutoff {
        reservation_id: u64,
        stream: DiskStream,
        generation: u64,
        aborted: Arc<AtomicBool>,
        reply: mpsc::Sender<io::Result<()>>,
    },
    CommitClear {
        reservation_id: u64,
        stream: DiskStream,
        generation: u64,
        reply: mpsc::Sender<io::Result<usize>>,
    },
    PruneScoped {
        stream: DiskStream,
        scope_filter: Option<String>,
        generation: u64,
        state: Arc<AtomicU8>,
        reply: mpsc::Sender<io::Result<usize>>,
    },
    PruneExpired {
        cutoff_unix: i64,
        app_generation: u64,
        update_generation: u64,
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
    reserved_commits: usize,
    next_reservation_id: u64,
    cancelled_reservations: Vec<u64>,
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
    if state.pending_controls + state.reserved_commits >= WRITER_CONTROL_CAPACITY {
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
        initial_app_gen: u64,
        initial_update_gen: u64,
    ) -> io::Result<Self> {
        let queue = Arc::new((
            Mutex::new(QueueState {
                items: VecDeque::new(),
                pending_writes: 0,
                pending_controls: 0,
                reserved_commits: 0,
                next_reservation_id: 1,
                cancelled_reservations: Vec::new(),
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
                run_worker(dir, worker_queue, worker_app, worker_upd);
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

    /// Validates the expected generation, pre-reserves the follow-up commit
    /// control slot (`reserved_commits`), and awaits worker confirmation that
    /// `capture_cutoffs` succeeded before returning `CommittedPrune`. Called
    /// outside SQLite's transaction so capture failures never leave a partial
    /// DB commit, SQLite's writer lock is never held across disk I/O, and the
    /// disk worker never blocks on DB commit latency.
    pub(super) fn reserve_prune_if_generation(
        &self,
        ring: &Arc<Mutex<RingState>>,
        stream: DiskStream,
        expected_gen: u64,
    ) -> io::Result<Option<CommittedPrune>> {
        let (capture_tx, capture_rx) = mpsc::channel();
        let aborted = Arc::new(AtomicBool::new(false));
        let reservation_id = {
            let mut ring_guard = ring
                .lock()
                .map_err(|_| io::Error::other("log ring lock poisoned"))?;
            let applied = self.applied_generation(stream);
            if applied != expected_gen || ring_guard.disk_generation(stream) != expected_gen {
                return Ok(None);
            }
            let next_gen = expected_gen.saturating_add(1);
            let id = {
                let (lock, cv) = &*self.queue;
                let mut state = lock
                    .lock()
                    .map_err(|_| io::Error::other("log writer queue poisoned"))?;
                if state.closed {
                    return Err(io::Error::other("log writer closed"));
                }
                if state.pending_controls + state.reserved_commits + 2 > WRITER_CONTROL_CAPACITY {
                    return Err(io::Error::new(
                        io::ErrorKind::WouldBlock,
                        "log diagnostics queue full",
                    ));
                }
                let id = state.next_reservation_id;
                state.next_reservation_id = if id >= MAX_NORMAL_RESERVATION_ID {
                    1
                } else {
                    id + 1
                };
                state.items.push_back(WriterCommand::CaptureClearCutoff {
                    reservation_id: id,
                    stream,
                    generation: next_gen,
                    aborted: aborted.clone(),
                    reply: capture_tx,
                });
                state.pending_controls += 1;
                state.reserved_commits += 1;
                cv.notify_one();
                id
            };
            ring_guard.set_disk_generation(stream, next_gen);
            id
        };
        let prune = CommittedPrune {
            queue: self.queue.clone(),
            ring: ring.clone(),
            stream,
            reservation_id,
            aborted,
            armed: true,
        };
        match capture_rx.recv_timeout(DISK_OP_TIMEOUT) {
            Ok(Ok(())) => Ok(Some(prune)),
            Ok(Err(err)) => Err(err),
            Err(mpsc::RecvTimeoutError::Timeout) => Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "log prune cutoff capture timed out",
            )),
            Err(mpsc::RecvTimeoutError::Disconnected) => Err(io::Error::other(
                "log writer terminated during prune cutoff capture",
            )),
        }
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

    pub(super) fn prune_expired(
        &self,
        ring: &Mutex<RingState>,
        cutoff_unix: i64,
    ) -> io::Result<usize> {
        let (reply_tx, reply_rx) = mpsc::channel();
        let cmd_state = Arc::new(AtomicU8::new(STATE_PENDING));
        {
            let mut ring_guard = ring
                .lock()
                .map_err(|_| io::Error::other("log ring lock poisoned"))?;
            let app_generation = ring_guard
                .disk_generation(DiskStream::Application)
                .saturating_add(1);
            let update_generation = ring_guard
                .disk_generation(DiskStream::Update)
                .saturating_add(1);
            self.push_control(WriterCommand::PruneExpired {
                cutoff_unix,
                app_generation,
                update_generation,
                state: cmd_state.clone(),
                reply: reply_tx,
            })?;
            ring_guard.set_disk_generation(DiskStream::Application, app_generation);
            ring_guard.set_disk_generation(DiskStream::Update, update_generation);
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

fn recovery_id_for(stream: DiskStream) -> u64 {
    match stream {
        DiskStream::Application => RECOVERY_APP_ID,
        DiskStream::Update => RECOVERY_UPDATE_ID,
    }
}

#[derive(Default)]
struct PendingRetries {
    app: bool,
    update: bool,
}

impl PendingRetries {
    fn is_empty(&self) -> bool {
        !self.app && !self.update
    }

    fn mark(&mut self, stream: DiskStream) {
        match stream {
            DiskStream::Application => self.app = true,
            DiskStream::Update => self.update = true,
        }
    }

    fn retry_all(&mut self, dir: &RotatingDir, pending_cutoffs: &mut PendingCutoffs) {
        if self.app
            && dir
                .prune_cutoffs(DiskStream::Application, RECOVERY_APP_ID, pending_cutoffs)
                .is_ok()
        {
            self.app = false;
        }
        if self.update
            && dir
                .prune_cutoffs(DiskStream::Update, RECOVERY_UPDATE_ID, pending_cutoffs)
                .is_ok()
        {
            self.update = false;
        }
    }
}

fn run_worker(
    dir: RotatingDir,
    queue: Arc<(Mutex<QueueState>, Condvar)>,
    applied_app_gen: Arc<AtomicU64>,
    applied_update_gen: Arc<AtomicU64>,
) {
    let mut pending_cutoffs = PendingCutoffs::default();
    let mut pending_retries = PendingRetries::default();
    let mut last_retry_at = Instant::now();
    loop {
        let (cancelled, cmd, timed_out) = {
            let (lock, cv) = &*queue;
            let Ok(mut state) = lock.lock() else {
                return;
            };
            let mut timed_out = false;
            while state.items.is_empty() && state.cancelled_reservations.is_empty() && !state.closed
            {
                if pending_retries.is_empty() {
                    let Ok(guard) = cv.wait(state) else {
                        return;
                    };
                    state = guard;
                } else {
                    let Ok((guard, wait_res)) = cv.wait_timeout(state, COMMIT_RETRY_INTERVAL)
                    else {
                        return;
                    };
                    state = guard;
                    if wait_res.timed_out() {
                        timed_out = true;
                        break;
                    }
                }
            }
            let cancelled = std::mem::take(&mut state.cancelled_reservations);
            let cmd = state.items.pop_front();
            if let Some(ref c) = cmd {
                if c.is_write() {
                    state.pending_writes = state.pending_writes.saturating_sub(1);
                } else {
                    state.pending_controls = state.pending_controls.saturating_sub(1);
                }
            }
            if cancelled.is_empty() && cmd.is_none() && !timed_out {
                drop(state);
                pending_retries.retry_all(&dir, &mut pending_cutoffs);
                return;
            }
            (cancelled, cmd, timed_out)
        };

        for res_id in cancelled {
            pending_cutoffs.cancel(res_id);
        }

        if !pending_retries.is_empty()
            && (timed_out
                || matches!(
                    cmd,
                    Some(
                        WriterCommand::List { .. }
                            | WriterCommand::Read { .. }
                            | WriterCommand::Flush { .. }
                            | WriterCommand::CommitClear { .. }
                    )
                )
                || last_retry_at.elapsed() >= COMMIT_RETRY_INTERVAL)
        {
            pending_retries.retry_all(&dir, &mut pending_cutoffs);
            last_retry_at = Instant::now();
        }

        let Some(cmd) = cmd else {
            continue;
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
                if let Err(err) =
                    dir.write_line_with_pending(tier, &line, Some(&mut pending_cutoffs))
                {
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
                reservation_id,
                stream,
                generation,
                aborted,
                reply,
            } => {
                let result = if aborted.load(Ordering::Acquire) {
                    Ok(())
                } else {
                    dir.capture_cutoffs(stream, reservation_id, &mut pending_cutoffs)
                };
                advance_applied(applied_for(stream), generation);
                let _ = reply.send(result);
            }
            WriterCommand::CommitClear {
                reservation_id,
                stream,
                generation,
                reply,
            } => {
                let result = dir.prune_cutoffs(stream, reservation_id, &mut pending_cutoffs);
                if result.is_err()
                    && pending_cutoffs.coalesce_into_recovery(
                        stream,
                        reservation_id,
                        recovery_id_for(stream),
                    )
                {
                    pending_retries.mark(stream);
                    last_retry_at = Instant::now();
                }
                advance_applied(applied_for(stream), generation);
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
                let result = handle_prune_scoped(
                    &dir,
                    stream,
                    scope_filter.as_deref(),
                    &mut pending_cutoffs,
                );
                advance_applied(applied_for(stream), generation);
                let _ = reply.send(result);
            }
            WriterCommand::PruneExpired {
                cutoff_unix,
                app_generation,
                update_generation,
                state,
                reply,
            } => {
                if !try_begin_control(&state) {
                    advance_applied(&applied_app_gen, app_generation);
                    advance_applied(&applied_update_gen, update_generation);
                    continue;
                }
                let result = (|| -> io::Result<usize> {
                    let app = dir.prune_expired_archives_with_cutoffs(
                        DiskStream::Application,
                        cutoff_unix,
                        Some(&mut pending_cutoffs),
                    )?;
                    let upd = dir.prune_expired_archives_with_cutoffs(
                        DiskStream::Update,
                        cutoff_unix,
                        Some(&mut pending_cutoffs),
                    )?;
                    Ok(app + upd)
                })();
                advance_applied(&applied_app_gen, app_generation);
                advance_applied(&applied_update_gen, update_generation);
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

fn handle_prune_scoped(
    dir: &RotatingDir,
    stream: DiskStream,
    scope_filter: Option<&str>,
    pending_cutoffs: &mut PendingCutoffs,
) -> io::Result<usize> {
    match (stream, scope_filter) {
        (DiskStream::Application, Some(domain)) => {
            let keep = |line: &str| !line_visible_to_scope(line, domain);
            dir.prune_filtered_with_pending(stream, Some(&keep), Some(pending_cutoffs))
        }
        _ => dir.prune_filtered_with_pending(stream, None, Some(pending_cutoffs)),
    }
}

#[cfg(test)]
#[path = "writer_tests.rs"]
mod tests;
