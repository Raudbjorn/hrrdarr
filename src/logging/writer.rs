//! Bounded FIFO disk writer thread shared by `LogStore`.
//! Owns all disk writes, reads, listings, and generation-guarded prunes so
//! filesystem I/O is serialized, bounded, and race-free against concurrent logs.
use super::{
    RingState, line_visible_to_scope,
    rotation::{DiskLogFile, DiskStream, DiskTier, RotatingDir},
};
use std::{
    collections::VecDeque,
    io,
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    thread::JoinHandle,
    time::Duration,
};

const WRITER_WRITE_CAPACITY: usize = 1024;
const WRITER_CONTROL_CAPACITY: usize = 32;
const DISK_OP_TIMEOUT: Duration = Duration::from_secs(5);
const FLUSH_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PruneOutcome {
    Pruned(usize),
    Conflict,
}

enum WriterCommand {
    Write {
        tier: DiskTier,
        line: String,
        generation: i64,
    },
    Flush {
        reply: mpsc::Sender<()>,
    },
    List {
        stream: DiskStream,
        scope_filter: Option<String>,
        reply: mpsc::Sender<io::Result<(Vec<DiskLogFile>, i64)>>,
    },
    Read {
        stream: DiskStream,
        filename: String,
        scope_filter: Option<String>,
        reply: mpsc::Sender<io::Result<Option<String>>>,
    },
    PruneIfGeneration {
        stream: DiskStream,
        expected_gen: i64,
        reply: mpsc::Sender<io::Result<PruneOutcome>>,
    },
    PruneScoped {
        stream: DiskStream,
        scope_filter: Option<String>,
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
        initial_app_gen: i64,
        initial_update_gen: i64,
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

    /// Non-blocking write enqueue. Returns `true` if at least one tier line
    /// entered the bounded queue, or `false` if the queue was full or closed.
    pub(super) fn enqueue_batch(&self, writes: &[(DiskTier, String)], generation: i64) -> bool {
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

    fn send_control<T>(
        &self,
        build: impl FnOnce(mpsc::Sender<T>) -> WriterCommand,
        timeout: Duration,
    ) -> io::Result<T> {
        let (reply_tx, reply_rx) = mpsc::channel();
        {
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
            state.items.push_back(build(reply_tx));
            state.pending_controls += 1;
            cv.notify_one();
        }
        reply_rx.recv_timeout(timeout).map_err(|err| match err {
            mpsc::RecvTimeoutError::Timeout => {
                io::Error::new(io::ErrorKind::TimedOut, "log writer timed out")
            }
            mpsc::RecvTimeoutError::Disconnected => {
                io::Error::other("log writer terminated before replying")
            }
        })
    }

    pub(super) fn flush(&self) {
        let _ = self.send_control(|reply| WriterCommand::Flush { reply }, FLUSH_TIMEOUT);
    }

    pub(super) fn list(
        &self,
        stream: DiskStream,
        scope_filter: Option<&str>,
    ) -> io::Result<(Vec<DiskLogFile>, i64)> {
        let scope = scope_filter.map(str::to_owned);
        self.send_control(
            |reply| WriterCommand::List {
                stream,
                scope_filter: scope,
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
            |reply| WriterCommand::Read {
                stream,
                filename: name,
                scope_filter: scope,
                reply,
            },
            DISK_OP_TIMEOUT,
        )?
    }

    pub(super) fn prune_if_generation(
        &self,
        stream: DiskStream,
        expected_gen: i64,
    ) -> io::Result<PruneOutcome> {
        self.send_control(
            |reply| WriterCommand::PruneIfGeneration {
                stream,
                expected_gen,
                reply,
            },
            DISK_OP_TIMEOUT,
        )?
    }

    pub(super) fn prune_scoped(
        &self,
        stream: DiskStream,
        scope_filter: Option<&str>,
    ) -> io::Result<usize> {
        let scope = scope_filter.map(str::to_owned);
        self.send_control(
            |reply| WriterCommand::PruneScoped {
                stream,
                scope_filter: scope,
                reply,
            },
            DISK_OP_TIMEOUT,
        )?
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

fn run_worker(
    dir: RotatingDir,
    ring: Arc<Mutex<RingState>>,
    queue: Arc<(Mutex<QueueState>, Condvar)>,
    mut applied_app_gen: i64,
    mut applied_update_gen: i64,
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
            WriterCommand::Flush { reply } => {
                let _ = reply.send(());
            }
            WriterCommand::List {
                stream,
                scope_filter,
                reply,
            } => {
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
                reply,
            } => {
                let result = read_with_scope(&dir, stream, &filename, scope_filter.as_deref());
                let _ = reply.send(result);
            }
            WriterCommand::PruneIfGeneration {
                stream,
                expected_gen,
                reply,
            } => {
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
                reply,
            } => {
                let applied = match stream {
                    DiskStream::Application => &mut applied_app_gen,
                    DiskStream::Update => &mut applied_update_gen,
                };
                let result =
                    handle_prune_scoped(&dir, &ring, stream, scope_filter.as_deref(), applied);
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
    expected_gen: i64,
    applied_gen: &mut i64,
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
        // Advance generation while holding the ring lock: any write accepted
        // after unlock enters the FIFO queue behind this prune and executes
        // into a fresh file after pruning completes.
        let next = state.bump_disk_generation(stream);
        *applied_gen = next;
    }

    let removed = dir.prune_filtered(stream, None)?;
    Ok(PruneOutcome::Pruned(removed))
}

fn handle_prune_scoped(
    dir: &RotatingDir,
    ring: &Arc<Mutex<RingState>>,
    stream: DiskStream,
    scope_filter: Option<&str>,
    applied_gen: &mut i64,
) -> io::Result<usize> {
    let affected = match (stream, scope_filter) {
        (DiskStream::Application, Some(domain)) => {
            let keep = |line: &str| !line_visible_to_scope(line, domain);
            dir.prune_filtered(stream, Some(&keep))?
        }
        _ => dir.prune_filtered(stream, None)?,
    };
    if affected > 0
        && let Ok(mut state) = ring.lock()
    {
        let next = state.bump_disk_generation(stream);
        *applied_gen = next;
    }
    Ok(affected)
}
