//! Diagnostics for tests whose HTTP client, API server, mock upstream and workers share one
//! single-threaded runtime, where any blocking call stalls every request deadline at once.
//!
//! Three independent signals separate the possible causes of a client timeout:
//! * a heartbeat task records executor scheduling lag (the runtime thread was not polling);
//! * an OS-thread watchdog, which does not depend on the runtime, records what the runtime thread
//!   was doing during a stall (scheduler state, kernel wait channel, syscall, and on-CPU versus
//!   run-queue time, which separates executor work from host CPU contention);
//! * a middleware times API handlers (handler/database time as opposed to client or transport).
//!
//! Output carries labels and counters only: no bodies, paths of media or credentials.
use axum::{extract::Request, middleware::Next, response::Response};
use std::{
    cell::{Cell, RefCell},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};

const BEAT_INTERVAL: Duration = Duration::from_millis(20);
const WATCH_INTERVAL: Duration = Duration::from_millis(100);
/// A runtime that has not polled the heartbeat for this long is reported as stalled.
const STALL_THRESHOLD_MS: u64 = 750;
/// Handlers and client calls slower than this are logged even when the test passes.
const SLOW_MS: u128 = 1000;
const MAX_RECORDS: usize = 16;

/// State is per runtime thread: tests in one binary run in parallel, each on its own
/// current-thread runtime, so a process-wide static would blend their stalls together.
struct Shared {
    epoch: Instant,
    last_beat_ms: AtomicU64,
    max_lag_ms: AtomicU64,
    // Slowest completed API handler and slowest client round trip. With `max_lag_ms` these are
    // independent high-water marks, not a breakdown of one request: lag can occur outside any
    // request, the two maxima can come from different requests, and handler and client wall time
    // both already include executor delays. Per-request attribution needs the slow_* records.
    max_handler_ms: AtomicU64,
    max_client_ms: AtomicU64,
    client_calls: AtomicU64,
    next_id: AtomicU64,
    records: Mutex<Vec<String>>,
    in_flight: Mutex<Vec<(u64, String, Instant)>>,
}
impl Shared {
    fn now_ms(&self) -> u64 {
        self.epoch.elapsed().as_millis() as u64
    }
    fn record(&self, line: String) {
        eprintln!("{line}");
        if let Ok(mut records) = self.records.lock()
            && records.len() < MAX_RECORDS
        {
            records.push(line);
        }
    }
    fn in_flight(&self) -> Vec<String> {
        self.in_flight
            .lock()
            .map(|flight| {
                flight
                    .iter()
                    .map(|(_, label, since)| format!("{label} {}ms", since.elapsed().as_millis()))
                    .collect()
            })
            .unwrap_or_default()
    }
}
thread_local! {
    static CURRENT: RefCell<Option<Arc<Shared>>> = const { RefCell::new(None) };
    // The fixture sends one API request at a time on the same thread as its server.
    static LAST_HANDLER: Cell<Option<(Instant, Option<Instant>)>> = const { Cell::new(None) };
}
fn current() -> Option<Arc<Shared>> {
    CURRENT.with(|current| current.borrow().clone())
}

/// Linux x86-64 syscall numbers that explain a stalled thread; anything else prints the number.
fn syscall_name(number: &str) -> String {
    match number {
        "7" => "poll".into(),
        "17" => "pread64".into(),
        "35" => "nanosleep".into(),
        "72" => "fcntl".into(),
        "74" => "fsync".into(),
        "75" => "fdatasync".into(),
        "202" => "futex".into(),
        "230" => "clock_nanosleep".into(),
        "232" => "epoll_wait".into(),
        other => format!("syscall_{other}"),
    }
}
fn thread_file(tid: &str, name: &str) -> String {
    std::fs::read_to_string(format!("/proc/self/task/{tid}/{name}"))
        .unwrap_or_default()
        .trim()
        .to_owned()
}
/// `/proc/<pid>/task/<tid>/schedstat`: nanoseconds on CPU and waiting on a run queue. A stalled
/// runtime thread in state `R` is either running code on the executor (on-CPU time grows) or
/// runnable but not scheduled by the host (run-queue wait grows); the deltas tell them apart.
fn schedstat(tid: &str) -> Option<(u64, u64)> {
    let text = thread_file(tid, "schedstat");
    let mut fields = text.split_whitespace().map(|f| f.parse::<u64>().ok());
    Some((fields.next()??, fields.next()??))
}
/// The scheduler sample a stall is measured from: the one taken when the heartbeat last
/// advanced. Watch ticks while the heartbeat is stuck leave it alone, so a stall's on-CPU and
/// run-queue deltas cover the whole stall rather than its last watch interval (review on #98).
struct StallBaseline<S> {
    beat: u64,
    sample: S,
}
impl<S> StallBaseline<S> {
    fn new(beat: u64, sample: S) -> Self {
        Self { beat, sample }
    }
    /// Takes a new sample only if the heartbeat moved since the current one.
    fn observe(&mut self, beat: u64, sample: impl FnOnce() -> S) {
        if beat != self.beat {
            self.beat = beat;
            self.sample = sample();
        }
    }
}
/// Runtime thread ids come from `/proc/thread-self` -> `<pid>/task/<tid>`.
fn current_tid() -> Option<String> {
    let link = std::fs::read_link("/proc/thread-self").ok()?;
    Some(link.file_name()?.to_str()?.to_owned())
}

pub struct Watchdog {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    beat: tokio::task::JoinHandle<()>,
}
impl Watchdog {
    /// Call from the runtime thread under test.
    pub fn start() -> Self {
        let tid = current_tid().unwrap_or_default();
        let shared = Arc::new(Shared {
            epoch: Instant::now(),
            last_beat_ms: AtomicU64::new(0),
            max_lag_ms: AtomicU64::new(0),
            max_handler_ms: AtomicU64::new(0),
            max_client_ms: AtomicU64::new(0),
            client_calls: AtomicU64::new(0),
            next_id: AtomicU64::new(0),
            records: Mutex::new(Vec::new()),
            in_flight: Mutex::new(Vec::new()),
        });
        CURRENT.with(|current| *current.borrow_mut() = Some(shared.clone()));
        let beating = shared.clone();
        let beat = tokio::spawn(async move {
            loop {
                let before = beating.now_ms();
                tokio::time::sleep(BEAT_INTERVAL).await;
                let after = beating.now_ms();
                beating.max_lag_ms.fetch_max(
                    (after - before).saturating_sub(BEAT_INTERVAL.as_millis() as u64),
                    Ordering::AcqRel,
                );
                beating.last_beat_ms.store(after, Ordering::Release);
            }
        });
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        let thread = std::thread::spawn(move || {
            let mut reported = false;
            // Sample taken when the heartbeat last advanced: the start of any stall window. It is
            // not refreshed while the heartbeat is stuck below the threshold, so the deltas cover
            // the whole stall (to WATCH_INTERVAL precision), not only its last interval.
            let mut baseline =
                StallBaseline::new(shared.last_beat_ms.load(Ordering::Acquire), schedstat(&tid));
            while !flag.load(Ordering::Acquire) {
                std::thread::sleep(WATCH_INTERVAL);
                let age = shared
                    .now_ms()
                    .saturating_sub(shared.last_beat_ms.load(Ordering::Acquire));
                if age >= STALL_THRESHOLD_MS && !reported {
                    let (on_cpu_ms, runqueue_wait_ms) = match (baseline.sample, schedstat(&tid)) {
                        (Some((cpu0, wait0)), Some((cpu1, wait1))) => (
                            Some(cpu1.saturating_sub(cpu0) / 1_000_000),
                            Some(wait1.saturating_sub(wait0) / 1_000_000),
                        ),
                        _ => (None, None),
                    };
                    reported = true;
                    let stat = thread_file(&tid, "stat");
                    // Field 3 of /proc/<pid>/task/<tid>/stat, after the parenthesised name.
                    let state = stat
                        .rsplit_once(')')
                        .and_then(|(_, rest)| rest.split_whitespace().next())
                        .unwrap_or("?");
                    let syscall = thread_file(&tid, "syscall");
                    shared.record(
                        serde_json::json!({"event":"executor_stall","stalled_ms":age,
                        "thread_state":state,"wchan":thread_file(&tid, "wchan"),
                        "syscall":syscall_name(syscall.split_whitespace().next().unwrap_or("?")),
                        "on_cpu_ms":on_cpu_ms,"runqueue_wait_ms":runqueue_wait_ms,
                        "in_flight":shared.in_flight()})
                        .to_string(),
                    );
                } else if age < STALL_THRESHOLD_MS {
                    reported = false;
                }
                baseline.observe(shared.last_beat_ms.load(Ordering::Acquire), || {
                    schedstat(&tid)
                });
            }
        });
        Self {
            stop,
            thread: Some(thread),
            beat,
        }
    }
}
impl Drop for Watchdog {
    fn drop(&mut self) {
        // Passing runs record their headroom too, so a margin shrinking toward a request
        // deadline is visible before it becomes an intermittent failure (issue #60). The values
        // are independent high-water marks; see `Shared`.
        if let Some(shared) = current() {
            eprintln!(
                "{}",
                serde_json::json!({"event":"watchdog_summary",
                "max_executor_lag_ms":shared.max_lag_ms.load(Ordering::Acquire),
                "max_handler_ms":shared.max_handler_ms.load(Ordering::Acquire),
                "max_client_call_ms":shared.max_client_ms.load(Ordering::Acquire),
                "client_calls":shared.client_calls.load(Ordering::Acquire)})
            );
        }
        self.stop.store(true, Ordering::Release);
        self.beat.abort();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        CURRENT.with(|current| *current.borrow_mut() = None);
    }
}

/// Axum middleware (`axum::middleware::from_fn(stall_watchdog::track)`) timing each API handler.
pub async fn track(request: Request, next: Next) -> Response {
    let Some(shared) = current() else {
        return next.run(request).await;
    };
    let label = format!("{} {}", request.method(), request.uri().path());
    let id = shared.next_id.fetch_add(1, Ordering::Relaxed);
    let started = Instant::now();
    LAST_HANDLER.set(Some((started, None)));
    if let Ok(mut flight) = shared.in_flight.lock() {
        flight.push((id, label.clone(), started));
    }
    let response = next.run(request).await;
    LAST_HANDLER.set(Some((started, Some(Instant::now()))));
    if let Ok(mut flight) = shared.in_flight.lock() {
        flight.retain(|(other, _, _)| *other != id);
    }
    shared
        .max_handler_ms
        .fetch_max(started.elapsed().as_millis() as u64, Ordering::AcqRel);
    if started.elapsed().as_millis() >= SLOW_MS {
        shared.record(
            serde_json::json!({"event":"slow_handler","request":label,
            "ms":started.elapsed().as_millis()})
            .to_string(),
        );
    }
    response
}
/// Logs a client call that completed but took suspiciously long (near misses in passing runs).
pub fn note_client_call(label: &str, elapsed: Duration) {
    let Some(shared) = current() else {
        return;
    };
    shared.client_calls.fetch_add(1, Ordering::Relaxed);
    shared
        .max_client_ms
        .fetch_max(elapsed.as_millis() as u64, Ordering::AcqRel);
    if elapsed.as_millis() >= SLOW_MS {
        shared.record(
            serde_json::json!({"event":"slow_client_call","request":label,
            "ms":elapsed.as_millis()})
            .to_string(),
        );
    }
}
fn handler_timing(request: Instant) -> String {
    let Some((entered, finished)) = LAST_HANDLER.get().filter(|(start, _)| *start >= request)
    else {
        return "handler=not_entered".into();
    };
    let before = (entered - request).as_millis();
    match finished {
        None => format!("before_handler_ms={before} handler=in_flight"),
        Some(end) => format!(
            "before_handler_ms={before} handler_ms={} after_handler_ms={}",
            (end - entered).as_millis(),
            end.elapsed().as_millis()
        ),
    }
}

/// Keep request-specific timings separate from the independent runtime high-water marks.
pub fn report(request: Option<Instant>) -> String {
    let Some(shared) = current() else {
        return "watchdog_inactive".into();
    };
    let records = shared
        .records
        .lock()
        .map(|r| r.join(" | "))
        .unwrap_or_default();
    format!(
        "{} max_executor_lag_ms={} max_handler_ms={} max_client_call_ms={} in_flight=[{}] records=[{records}]",
        request
            .map(handler_timing)
            .unwrap_or_else(|| "between_polls".into()),
        shared.max_lag_ms.load(Ordering::Acquire),
        shared.max_handler_ms.load(Ordering::Acquire),
        shared.max_client_ms.load(Ordering::Acquire),
        shared.in_flight().join(", ")
    )
}

fn wait_for_record(shared: &Shared, event: &str) -> serde_json::Value {
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        if let Some(record) = shared
            .records
            .lock()
            .unwrap()
            .iter()
            .find(|record| record.contains(event))
            .cloned()
        {
            return serde_json::from_str(&record).expect("watchdog record must be JSON");
        }
        assert!(
            Instant::now() < deadline,
            "watchdog did not record {event} within the deadline"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn busy_runtime_work_is_reported_separately_from_client_time() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();

    runtime.block_on(async {
        let _watchdog = Watchdog::start();
        tokio::task::yield_now().await;
        tokio::time::sleep(Duration::from_millis(50)).await;
        let until = Instant::now() + Duration::from_millis(1_500);
        while Instant::now() < until {
            std::hint::spin_loop();
        }

        let shared = current().expect("watchdog state");
        let value = wait_for_record(&shared, "\"event\":\"executor_stall\"");
        assert!(
            value["on_cpu_ms"].as_u64().unwrap_or_default() > 0,
            "executor work must report on-CPU time: {value}"
        );
        assert!(
            value["runqueue_wait_ms"].is_number(),
            "executor work must report scheduler wait separately: {value}"
        );

        note_client_call("GET /api/v1/rss/candidates", Duration::from_millis(1_200));
        assert_eq!(
            shared.max_handler_ms.load(Ordering::Acquire),
            0,
            "client timing must not be reported as handler time"
        );
        assert_eq!(shared.max_client_ms.load(Ordering::Acquire), 1_200);
        assert!(
            shared
                .records
                .lock()
                .unwrap()
                .iter()
                .any(|record| record.contains("\"event\":\"slow_client_call\""))
        );
    });
}

#[test]
fn blocked_runtime_work_is_reported_without_executor_cpu_time() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();

    runtime.block_on(async {
        let _watchdog = Watchdog::start();
        tokio::task::yield_now().await;
        tokio::time::sleep(Duration::from_millis(50)).await;
        std::thread::sleep(Duration::from_millis(1_500));

        let shared = current().expect("watchdog state");
        let value = wait_for_record(&shared, "\"event\":\"executor_stall\"");
        assert!(
            value["on_cpu_ms"].as_u64().unwrap_or(u64::MAX) < 200,
            "kernel wait must not look like executor work: {value}"
        );
    });
}

#[test]
fn handler_timing_excludes_the_previous_poll() {
    let now = Instant::now();
    let start = now - Duration::from_millis(5);
    LAST_HANDLER.set(Some((start, None)));
    assert!(handler_timing(start).contains("handler=in_flight"));
    LAST_HANDLER.set(Some((start, Some(now))));
    assert!(handler_timing(start).contains(" handler_ms=5 "));
    assert_eq!(handler_timing(now), "handler=not_entered");
}

#[test]
fn stall_baseline_is_kept_while_the_heartbeat_is_stuck() {
    let mut samples = 0..;
    let mut baseline = StallBaseline::new(100, samples.next().unwrap());
    // Heartbeat at 120 ms: a fresh sample.
    baseline.observe(120, || samples.next().unwrap());
    assert_eq!(baseline.sample, 1);
    // The runtime stalls; the watchdog keeps ticking and must not move the baseline.
    for _ in 0..8 {
        baseline.observe(120, || samples.next().unwrap());
    }
    assert_eq!(
        baseline.sample, 1,
        "a stuck heartbeat must keep the pre-stall sample"
    );
    // Recovery advances the heartbeat and re-arms the baseline.
    baseline.observe(980, || samples.next().unwrap());
    assert_eq!(baseline.sample, 2);
}
