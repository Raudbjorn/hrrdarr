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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PruneOutcome {
    Pruned(usize),
    Conflict,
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
        let worker_queue = queue.clone();
        let handle = std::thread::Builder::new()
            .name("hrrdarr-log-writer".into())
            .spawn(move || {
                run_worker(dir, ring, worker_queue, initial_app_gen, initial_update_gen);
            })?;
        Ok(Self {
            queue,
            handle: Some(handle),
            dropped: AtomicU64::new(0),
        })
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
        wait_if_running: bool,
    ) -> io::Result<T> {
        match reply_rx.recv_timeout(timeout) {
            Ok(value) => Ok(value),
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                Err(io::Error::other("log writer terminated before replying"))
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if cmd_state
                    .compare_exchange(
                        STATE_PENDING,
                        STATE_CANCELLED,
                        Ordering::AcqRel,
                        Ordering::Acquire,
                    )
                    .is_ok()
                {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "log writer timed out before starting operation",
                    ));
                }
                if wait_if_running {
                    // The destructive operation already started on the worker thread;
                    // wait for its outcome so DB and disk stay coherent.
                    reply_rx.recv().map_err(|_| {
                        io::Error::other("log writer terminated during active operation")
                    })
                } else {
                    Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "log writer timed out",
                    ))
                }
            }
        }
    }

    fn send_control<T>(
        &self,
        build: impl FnOnce(Arc<AtomicU8>, mpsc::Sender<T>) -> WriterCommand,
        timeout: Duration,
        wait_if_running: bool,
    ) -> io::Result<T> {
        let (reply_tx, reply_rx) = mpsc::channel();
        let cmd_state = Arc::new(AtomicU8::new(STATE_PENDING));
        self.push_control(build(cmd_state.clone(), reply_tx))?;
        Self::wait_control(reply_rx, &cmd_state, timeout, wait_if_running)
    }

    pub(super) fn flush(&self) {
        let _ = self.send_control(
            |state, reply| WriterCommand::Flush { state, reply },
            FLUSH_TIMEOUT,
            false,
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
            false,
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
            false,
        )?
    }

    pub(super) fn prune_if_generation(
        &self,
        stream: DiskStream,
        expected_gen: u64,
    ) -> io::Result<PruneOutcome> {
        self.send_control(
            |state, reply| WriterCommand::PruneIfGeneration {
                stream,
                expected_gen,
                state,
                reply,
            },
            DISK_OP_TIMEOUT,
            true,
        )?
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
        Self::wait_control(reply_rx, &cmd_state, DISK_OP_TIMEOUT, true)?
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

fn run_worker(
    dir: RotatingDir,
    ring: Arc<Mutex<RingState>>,
    queue: Arc<(Mutex<QueueState>, Condvar)>,
    mut applied_app_gen: u64,
    mut applied_update_gen: u64,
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

        match cmd {
            WriterCommand::Write {
                tier,
                line,
                generation,
            } => {
                if let Err(err) = dir.write_line(tier, &line) {
                    eprintln!("event=disk_log_write_failed kind={:?}", err.kind());
                }
                match tier.stream() {
                    DiskStream::Application => {
                        applied_app_gen = applied_app_gen.max(generation);
                    }
                    DiskStream::Update => {
                        applied_update_gen = applied_update_gen.max(generation);
                    }
                }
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
                let result = list_with_scope(&dir, stream, scope_filter.as_deref()).map(|files| {
                    let generation = match stream {
                        DiskStream::Application => applied_app_gen,
                        DiskStream::Update => applied_update_gen,
                    };
                    (files, generation)
                });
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
            WriterCommand::PruneIfGeneration {
                stream,
                expected_gen,
                state,
                reply,
            } => {
                if !try_begin_control(&state) {
                    continue;
                }
                let applied = match stream {
                    DiskStream::Application => &mut applied_app_gen,
                    DiskStream::Update => &mut applied_update_gen,
                };
                let result = handle_prune_if_gen(&dir, &ring, stream, expected_gen, applied);
                let _ = reply.send(result);
            }
            WriterCommand::PruneScoped {
                stream,
                scope_filter,
                generation,
                state,
                reply,
            } => {
                let applied = match stream {
                    DiskStream::Application => &mut applied_app_gen,
                    DiskStream::Update => &mut applied_update_gen,
                };
                if !try_begin_control(&state) {
                    // Preserve FIFO generation continuity even if cancelled before execution.
                    *applied = (*applied).max(generation);
                    continue;
                }
                let result = handle_prune_scoped(&dir, stream, scope_filter.as_deref());
                *applied = (*applied).max(generation);
                let _ = reply.send(result);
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

fn handle_prune_if_gen(
    dir: &RotatingDir,
    ring: &Arc<Mutex<RingState>>,
    stream: DiskStream,
    expected_gen: u64,
    applied_gen: &mut u64,
) -> io::Result<PruneOutcome> {
    if expected_gen == 0 {
        if !dir.list(stream)?.is_empty() {
            return Ok(PruneOutcome::Conflict);
        }
        let state = ring
            .lock()
            .map_err(|_| io::Error::other("log ring lock poisoned"))?;
        if state.disk_generation(stream) != *applied_gen {
            return Ok(PruneOutcome::Conflict);
        }
        return Ok(PruneOutcome::Pruned(0));
    }

    {
        let mut state = ring
            .lock()
            .map_err(|_| io::Error::other("log ring lock poisoned"))?;
        if *applied_gen != expected_gen || state.disk_generation(stream) != expected_gen {
            return Ok(PruneOutcome::Conflict);
        }
        // Advance generation while holding the ring lock: any write or scoped
        // prune accepted after unlock enters the FIFO queue behind this prune
        // and executes into a fresh file after pruning completes.
        let next = state.bump_disk_generation(stream);
        *applied_gen = next;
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
    fn cancelled_pending_prune_never_deletes_disk_files() -> io::Result<()> {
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
        let writer = DiskWriter::start(rot, ring, 0, 1)?;

        // Simulate a PruneIfGeneration that timed out and was marked CANCELLED before starting.
        let (reply_tx, reply_rx) = mpsc::channel();
        let state = Arc::new(AtomicU8::new(STATE_CANCELLED));
        writer.push_control(WriterCommand::PruneIfGeneration {
            stream: DiskStream::Update,
            expected_gen: 1,
            state,
            reply: reply_tx,
        })?;
        writer.flush();
        assert!(reply_rx.try_recv().is_err());
        let (files, generation) = writer.list(DiskStream::Update, None)?;
        assert_eq!(files.len(), 1);
        assert_eq!(generation, 1);

        drop(writer);
        std::fs::remove_dir_all(dir)?;
        Ok(())
    }
}
