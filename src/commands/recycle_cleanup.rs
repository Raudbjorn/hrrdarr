//! CleanUpRecycleBin (job.004): removes recycled files older than the domain's cleanup days from
//! the configured bin, then empty subfolders. Manual or scheduled once per day per domain. The bin
//! and retention are captured when the command runs; nothing outside the bin is ever visited.
use super::*;
use crate::recycle_bin::fsops;

/// Bounds for one run; whatever is not visited is kept for the next run.
const MAX_DEPTH: usize = 32;
const MAX_ENTRIES: usize = 100_000;
const MAX_REMOVALS: u64 = 10_000;
// Keep the walk below the worker's 45 s step timeout.
const RUN_SECONDS: u64 = 30;
// An import can retain the effect permit for its entire multi-file transfer. A ready cleanup that
// finds the permit busy is deferred before it is claimed, so waiting never spends one of its three
// execution attempts. One row update per deferral, no waiter task.
const BUSY_RETRY_SECONDS: i64 = 60;
/// Returns the retention applied to one bin. A shared bin has no per-entry domain marker, so the
/// longest retention wins; zero disables cleanup for the shared path.
fn effective_cleanup_days(own: i64, other: Option<i64>, shared: bool) -> Option<i64> {
    if !shared {
        return (own > 0).then_some(own);
    }
    let Some(other) = other else {
        return (own > 0).then_some(own);
    };
    if own == 0 || other == 0 {
        return None;
    }
    Some(own.max(other))
}

#[derive(Clone, Copy, Deserialize, Serialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
pub struct RecycleBinCleanupTarget {
    pub media_type: MediaDomain,
}
#[derive(Deserialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
pub struct RecycleBinCleanupInput {
    pub target: RecycleBinCleanupTarget,
    pub priority: CommandPriority,
}
#[derive(Serialize, ts_rs::TS)]
#[serde(rename_all = "snake_case")]
pub enum RecycleBinCleanupName {
    CleanUpRecycleBin,
}
#[derive(Clone, Copy, Serialize, ts_rs::TS)]
#[serde(rename_all = "snake_case")]
pub enum RecycleBinCleanupOrigin {
    Manual,
    Automatic,
}
#[derive(Clone, Copy, Serialize, ts_rs::TS)]
#[serde(rename_all = "snake_case")]
pub enum RecycleBinCleanupOutcome {
    Cleaned,
    NotConfigured,
    Disabled,
}
#[derive(Serialize, ts_rs::TS)]
pub struct RecycleBinCleanupCommand {
    pub id: Uuid,
    pub name: RecycleBinCleanupName,
    pub target: RecycleBinCleanupTarget,
    pub origin: RecycleBinCleanupOrigin,
    pub priority: CommandPriority,
    pub status: CommandStatus,
    pub attempts: u8,
    pub next_attempt_at: i64,
    /// Times this command was deferred because the shared file-effect permit was busy; these
    /// never count as attempts.
    pub busy_deferrals: i64,
    /// When the current wait for the permit began; cleared when the command is claimed.
    pub waiting_since: Option<i64>,
    pub created_at: i64,
    pub started_at: Option<i64>,
    pub completed_at: Option<i64>,
    pub error_code: Option<String>,
    pub outcome: Option<RecycleBinCleanupOutcome>,
    pub bin_path: Option<String>,
    pub cleanup_days: Option<i64>,
    pub files_removed: i64,
    pub folders_removed: i64,
    pub entries_skipped: i64,
    pub entries_failed: i64,
    // A run bound was reached; remaining expired entries are kept for the next run.
    pub bounded: bool,
}
const COLUMNS: &str = "id,media_type,origin,priority,status,attempts,next_attempt_at,created_at,started_at,completed_at,error_code,outcome,bin_path,cleanup_days,files_removed,folders_removed,entries_skipped,entries_failed,bounded,busy_deferrals,waiting_since";
fn row(r: libsql::Row) -> Result<RecycleBinCleanupCommand> {
    Ok(RecycleBinCleanupCommand {
        id: Uuid::parse_str(&r.get::<String>(0)?).map_err(|_| bad())?,
        name: RecycleBinCleanupName::CleanUpRecycleBin,
        target: RecycleBinCleanupTarget {
            media_type: MediaDomain::parse(&r.get::<String>(1)?).map_err(|_| bad())?,
        },
        origin: match r.get::<String>(2)?.as_str() {
            "manual" => RecycleBinCleanupOrigin::Manual,
            "automatic" => RecycleBinCleanupOrigin::Automatic,
            _ => return Err(bad()),
        },
        priority: if r.get::<i64>(3)? == 1 {
            CommandPriority::High
        } else {
            CommandPriority::Normal
        },
        status: CommandStatus::parse(&r.get::<String>(4)?)?,
        attempts: r.get::<i64>(5)? as u8,
        next_attempt_at: r.get(6)?,
        created_at: r.get(7)?,
        started_at: r.get(8)?,
        completed_at: r.get(9)?,
        error_code: r.get(10)?,
        outcome: match r.get::<Option<String>>(11)?.as_deref() {
            None => None,
            Some("cleaned") => Some(RecycleBinCleanupOutcome::Cleaned),
            Some("not_configured") => Some(RecycleBinCleanupOutcome::NotConfigured),
            Some("disabled") => Some(RecycleBinCleanupOutcome::Disabled),
            Some(_) => return Err(bad()),
        },
        bin_path: r.get(12)?,
        cleanup_days: r.get(13)?,
        files_removed: r.get(14)?,
        folders_removed: r.get(15)?,
        entries_skipped: r.get(16)?,
        entries_failed: r.get(17)?,
        bounded: r.get::<i64>(18)? == 1,
        busy_deferrals: r.get(19)?,
        waiting_since: r.get(20)?,
    })
}
async fn read(c: &Connection, id: Uuid) -> Result<RecycleBinCleanupCommand> {
    row(c
        .query(
            &format!("SELECT {COLUMNS} FROM recycle_bin_cleanup_commands WHERE id=?"),
            [id.to_string()],
        )
        .await?
        .next()
        .await?
        .ok_or(Error(
            StatusCode::NOT_FOUND,
            "recycle_bin_cleanup_command_not_found",
        ))?)
}
async fn retained(c: &Connection, id: Uuid) -> Result<Option<RecycleBinCleanupCommand>> {
    match read(c, id).await {
        Ok(v) => Ok(Some(v)),
        Err(Error(StatusCode::NOT_FOUND, "recycle_bin_cleanup_command_not_found")) => Ok(None),
        Err(e) => Err(e),
    }
}
pub(super) fn router(db: Arc<Database>) -> Router {
    Router::new()
        .route(
            "/api/v1/recycle-bin/cleanup-commands",
            get(list).post(create),
        )
        .route("/api/v1/recycle-bin/cleanup-commands/{id}", get(detail))
        .route(
            "/api/v1/recycle-bin/cleanup-commands/{id}/cancel",
            post(cancel),
        )
        .layer(DefaultBodyLimit::max(8192))
        .layer(axum::middleware::from_fn(request_deadline))
        .with_state(db)
}
async fn request_deadline(
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    match tokio::time::timeout(std::time::Duration::from_secs(5), next.run(request)).await {
        Ok(response) => response,
        Err(_) => Error(
            StatusCode::SERVICE_UNAVAILABLE,
            "recycle_bin_cleanup_timeout",
        )
        .into_response(),
    }
}
/// Inserts (or returns the existing active) command for a domain. Caller owns the transaction.
pub(super) async fn enqueue(
    tx: &Connection,
    media: MediaDomain,
    priority: CommandPriority,
    origin: &str,
    timestamp: i64,
) -> Result<RecycleBinCleanupCommand> {
    if let Some(r) = tx
        .query(
            &format!("SELECT {COLUMNS} FROM recycle_bin_cleanup_commands WHERE media_type=? AND status IN ('queued','running','retry_wait')"),
            [domain(media)],
        )
        .await?
        .next()
        .await?
    {
        return row(r);
    }
    if command_capacity(tx).await? >= MAX_COMMANDS {
        return Err(Error(StatusCode::TOO_MANY_REQUESTS, "command_history_full"));
    }
    let id = Uuid::new_v4();
    tx.execute(
        "INSERT INTO recycle_bin_cleanup_commands(id,name,media_type,origin,priority,status,attempts,next_attempt_at,created_at)VALUES(?,'clean_up_recycle_bin',?,?,?,'queued',0,?,?)",
        params![id.to_string(), domain(media), origin, priority.number(), timestamp, timestamp],
    )
    .await?;
    read(tx, id).await
}
async fn create(
    State(db): State<Arc<Database>>,
    q: std::result::Result<Query<Empty>, QueryRejection>,
    input: std::result::Result<Json<RecycleBinCleanupInput>, JsonRejection>,
) -> Result<(StatusCode, Json<RecycleBinCleanupCommand>)> {
    q.map_err(|_| bad())?;
    let input = input.map_err(|_| bad())?.0;
    let c = connection(&db).await?;
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await?;
    let outcome = async {
        bounded(
            enqueue(
                &tx,
                input.target.media_type,
                input.priority,
                "manual",
                now()?,
            )
            .await?,
        )
    }
    .await;
    Ok((StatusCode::ACCEPTED, finish(tx, outcome).await?))
}
async fn list(
    State(db): State<Arc<Database>>,
    q: std::result::Result<Query<CommandQuery>, QueryRejection>,
) -> Result<Json<ApiPage<RecycleBinCleanupCommand>>> {
    let q = q.map_err(|_| bad())?.0;
    if !(1..=100).contains(&q.limit) || q.offset > MAX_COMMANDS as u32 {
        return Err(bad());
    }
    let media = q.media_type.map(domain);
    let status = q.status.map(CommandStatus::text);
    let c = connection(&db).await?;
    let tx = c
        .transaction_with_behavior(TransactionBehavior::ReadOnly)
        .await?;
    let outcome = async {
        let predicate = "WHERE (? IS NULL OR media_type=?) AND (? IS NULL OR status=?)";
        let total = tx
            .query(
                &format!("SELECT count(*) FROM recycle_bin_cleanup_commands {predicate}"),
                params![media, media, status, status],
            )
            .await?
            .next()
            .await?
            .ok_or_else(bad)?
            .get(0)?;
        let mut rows = tx
            .query(
                &format!("SELECT {COLUMNS} FROM recycle_bin_cleanup_commands {predicate} ORDER BY created_at DESC,id DESC LIMIT ? OFFSET ?"),
                params![media, media, status, status, i64::from(q.limit), i64::from(q.offset)],
            )
            .await?;
        let mut items = vec![];
        while let Some(r) = rows.next().await? {
            items.push(row(r)?)
        }
        bounded(ApiPage {
            items,
            total,
            limit: q.limit,
            offset: q.offset,
        })
    }
    .await;
    finish(tx, outcome).await
}
async fn detail(
    State(db): State<Arc<Database>>,
    Path(id): Path<String>,
    q: std::result::Result<Query<Empty>, QueryRejection>,
) -> Result<Json<RecycleBinCleanupCommand>> {
    q.map_err(|_| bad())?;
    bounded(
        read(
            &connection(&db).await?,
            Uuid::parse_str(&id).map_err(|_| bad())?,
        )
        .await?,
    )
}
async fn cancel(
    State(db): State<Arc<Database>>,
    Path(id): Path<String>,
    q: std::result::Result<Query<Empty>, QueryRejection>,
) -> Result<Json<RecycleBinCleanupCommand>> {
    q.map_err(|_| bad())?;
    let id = Uuid::parse_str(&id).map_err(|_| bad())?;
    let c = connection(&db).await?;
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await?;
    let result = cancel_in_transaction(&tx, id).await;
    finish(tx, result).await
}
pub(super) async fn cancel_in_transaction(
    tx: &Connection,
    id: Uuid,
) -> Result<Json<RecycleBinCleanupCommand>> {
    tx.execute(
            "UPDATE recycle_bin_cleanup_commands SET status='cancelled',completed_at=?,error_code=NULL WHERE id=? AND status IN ('queued','retry_wait')",
            params![now()?, id.to_string()],
        )
        .await?;
    bounded(read(tx, id).await?)
}
/// Enqueues automatic cleanup once per interval for domains with a bin and retention enabled.
/// Runs inside the worker's claim transaction.
pub(super) async fn schedule_due(c: &Connection, timestamp: i64) -> Result<()> {
    let interval = crate::recycle_bin::CLEANUP_INTERVAL_SECONDS;
    // A configured bin without a schedule (for example restored settings) waits one interval.
    c.execute(
        "UPDATE recycle_bin_settings SET next_cleanup_at=? WHERE path IS NOT NULL AND next_cleanup_at IS NULL",
        [timestamp + interval],
    )
    .await?;
    let mut rows = c
        .query(
            "SELECT media_type FROM recycle_bin_settings WHERE path IS NOT NULL AND cleanup_days>0 AND next_cleanup_at<=? ORDER BY media_type",
            [timestamp],
        )
        .await?;
    let mut due = Vec::new();
    while let Some(r) = rows.next().await? {
        due.push(MediaDomain::parse(&r.get::<String>(0)?).map_err(|_| bad())?);
    }
    drop(rows);
    for media in due {
        match enqueue(c, media, CommandPriority::Normal, "automatic", timestamp).await {
            Ok(_) | Err(Error(_, "command_history_full")) => {}
            Err(e) => return Err(e),
        }
        c.execute(
            "UPDATE recycle_bin_settings SET next_cleanup_at=? WHERE media_type=?",
            params![timestamp + interval, domain(media)],
        )
        .await?;
    }
    Ok(())
}
pub(super) async fn recover(c: &Connection, timestamp: i64, code: &str) -> Result<()> {
    c.execute("UPDATE recycle_bin_cleanup_commands SET status=CASE WHEN attempts<3 THEN 'retry_wait' ELSE 'failed' END,next_attempt_at=?,completed_at=CASE WHEN attempts<3 THEN NULL ELSE ? END,error_code=? WHERE status='running'",params![timestamp,timestamp,code]).await?;
    Ok(())
}
pub(super) async fn claim(
    c: &Connection,
    id: Uuid,
    timestamp: i64,
) -> Result<RecycleBinCleanupCommand> {
    c.execute("UPDATE recycle_bin_cleanup_commands SET status='running',attempts=attempts+1,started_at=?,error_code=NULL,waiting_since=NULL WHERE id=?",params![timestamp,id.to_string()]).await?;
    read(c, id).await
}
/// Outcome of offering a ready cleanup the shared file-effect permit.
pub(super) enum Admission {
    /// Claimed (one execution attempt spent) with the permit held for the run.
    Claimed(RecycleBinCleanupCommand, crate::import::DeletionGuard),
    /// No execution attempt was spent.
    Deferred,
}
/// Claims a ready cleanup only if the file-effect permit is free. Otherwise the command keeps its
/// status and attempts, counts one deferral and becomes ready again in [`BUSY_RETRY_SECONDS`].
/// The same request remains cancellable across restarts, regardless of how long it has waited.
pub(super) async fn admit(
    db: &Arc<Database>,
    c: &Connection,
    id: Uuid,
    timestamp: i64,
) -> Result<Admission> {
    // Only a command still waiting can be claimed or deferred (a cancelled one never runs).
    let current = read(c, id).await?;
    if !matches!(
        current.status,
        CommandStatus::Queued | CommandStatus::RetryWait
    ) {
        return Ok(Admission::Deferred);
    }
    // Never blocks: a busy permit is reported immediately.
    if let Ok(guard) = crate::import::acquire_deletion_guard(db, &id.to_string()) {
        return Ok(Admission::Claimed(claim(c, id, timestamp).await?, guard));
    }
    c.execute("UPDATE recycle_bin_cleanup_commands SET busy_deferrals=busy_deferrals+1,next_attempt_at=max(next_attempt_at,?1+?2),waiting_since=coalesce(waiting_since,?1) WHERE id=?3 AND status IN ('queued','retry_wait')",params![timestamp,BUSY_RETRY_SECONDS,id.to_string()]).await?;
    eprintln!(
        "event=recycle_bin_cleanup_deferred command_id={id} reason=import_busy state=waiting"
    );
    Ok(Admission::Deferred)
}
async fn settle(
    db: &Database,
    id: Uuid,
    sql: &str,
    values: impl libsql::params::IntoParams,
) -> Result<()> {
    connection(db).await?.execute(sql, values).await?;
    if let Some(done) = retained(&connection(db).await?, id).await? {
        eprintln!(
            "event=recycle_bin_cleanup_settled command_id={} media_type={} status={} files_removed={} folders_removed={} skipped={} failed={} bounded={}",
            done.id,
            domain(done.target.media_type),
            done.status.text(),
            done.files_removed,
            done.folders_removed,
            done.entries_skipped,
            done.entries_failed,
            done.bounded
        );
    }
    Ok(())
}
/// Runs a claimed cleanup; `guard` is the file-effect permit taken by [`admit`].
pub(super) async fn run(
    db: &Arc<Database>,
    command: RecycleBinCleanupCommand,
    guard: crate::import::DeletionGuard,
) -> Result<()> {
    let id = command.id;
    let media = command.target.media_type;
    let c = connection(db).await?;
    let Some(current) = retained(&c, id).await? else {
        return Ok(());
    };
    if !matches!(current.status, CommandStatus::Running) {
        return Ok(());
    }
    let settings = crate::recycle_bin::read(&c, media)
        .await
        .map_err(|e| Error(StatusCode::SERVICE_UNAVAILABLE, e.code()))?;
    let running = "WHERE id=? AND status='running'";
    let Some(bin) = settings.path.clone() else {
        // Upstream logs and returns when no bin is configured.
        return settle(db, id, &format!("UPDATE recycle_bin_cleanup_commands SET status='succeeded',completed_at=?,outcome='not_configured' {running}"), params![now()?, id.to_string()]).await;
    };
    let other_media = match media {
        MediaDomain::Tv => MediaDomain::Movies,
        MediaDomain::Movies => MediaDomain::Tv,
    };
    let other_settings = crate::recycle_bin::read(&c, other_media)
        .await
        .map_err(|e| Error(StatusCode::SERVICE_UNAVAILABLE, e.code()))?;
    drop(c);
    let shared = other_settings.path.as_deref() == Some(bin.as_str());
    let Some(days) = effective_cleanup_days(
        settings.cleanup_days,
        Some(other_settings.cleanup_days),
        shared,
    ) else {
        return settle(db, id, &format!("UPDATE recycle_bin_cleanup_commands SET status='succeeded',completed_at=?,outcome='disabled',bin_path=?,cleanup_days=0 {running}"), params![now()?, bin, id.to_string()]).await;
    };
    // Serialized with imports and explicit deletions by the permit `admit` took: the bin is never
    // walked while a transfer writes it.
    let walk_bin = bin.clone();
    let report = tokio::task::spawn_blocking(move || {
        let _guard = guard;
        let limits = fsops::CleanupLimits {
            max_depth: MAX_DEPTH,
            max_entries: MAX_ENTRIES,
            max_removals: MAX_REMOVALS,
            deadline: std::time::Instant::now() + std::time::Duration::from_secs(RUN_SECONDS),
        };
        fsops::cleanup(&walk_bin, days, std::time::SystemTime::now(), &limits)
    })
    .await
    .map_err(|_| Error(StatusCode::INTERNAL_SERVER_ERROR, "command_storage_error"))?;
    match report {
        Ok(report) => {
            let count = |v: u64| i64::try_from(v).unwrap_or(MAX_REVISION).min(MAX_REVISION);
            settle(db, id, &format!("UPDATE recycle_bin_cleanup_commands SET status='succeeded',completed_at=?,outcome='cleaned',bin_path=?,cleanup_days=?,files_removed=?,folders_removed=?,entries_skipped=?,entries_failed=?,bounded=? {running}"), params![now()?, bin, days, count(report.files_removed), count(report.folders_removed), count(report.skipped), count(report.failed), i64::from(report.bounded), id.to_string()]).await
        }
        Err(error) => {
            let code = match error {
                fsops::FsError::Missing | fsops::FsError::Unsafe | fsops::FsError::Denied => {
                    "recycle_bin_unavailable"
                }
                _ => "filesystem_error",
            };
            // A missing or unsafe bin does not heal by retrying; Health reports it (hc.036).
            settle(db, id, &format!("UPDATE recycle_bin_cleanup_commands SET status='failed',completed_at=?,error_code=?,bin_path=?,cleanup_days=? {running}"), params![now()?, code, bin, days, id.to_string()]).await
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Scratch(std::path::PathBuf);
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    struct Fixture {
        root: Scratch,
        db: Arc<Database>,
        c: Connection,
    }
    async fn fixture(name: &str) -> Fixture {
        let root = std::env::temp_dir().join(format!("hrrdarr-cleanup-{name}-{}", Uuid::new_v4()));
        for media in ["tv", "movies"] {
            std::fs::create_dir_all(root.join(media)).unwrap();
        }
        let db = Arc::new(Database::open_local(root.join("db")).await.unwrap());
        let c = db.connect().await.unwrap();
        for media in ["tv", "movies"] {
            c.execute(
                "UPDATE recycle_bin_settings SET path=?,cleanup_days=7 WHERE media_type=?",
                [root.join(media).to_str().unwrap(), media],
            )
            .await
            .unwrap();
        }
        Fixture {
            root: Scratch(root),
            db,
            c,
        }
    }
    async fn enqueue_at(c: &Connection, media: MediaDomain, timestamp: i64) -> Uuid {
        enqueue(c, media, CommandPriority::Normal, "manual", timestamp)
            .await
            .unwrap()
            .id
    }
    fn deferred(admission: Admission) {
        assert!(matches!(admission, Admission::Deferred));
    }

    // Simulated time: every admission runs at the command's persisted readiness time, so 15
    // deferrals model a 15-minute import without sleeping. Wall-clock scheduling is not exercised.
    #[tokio::test]
    async fn held_permit_defers_both_domains_without_attempts_then_both_run() {
        let f = fixture("held").await;
        let t0 = now().unwrap();
        let tv = enqueue_at(&f.c, MediaDomain::Tv, t0).await;
        let movies = enqueue_at(&f.c, MediaDomain::Movies, t0).await;
        let import = crate::import::acquire_deletion_guard(&f.db, "long-import").unwrap();
        for round in 1..=15 {
            for id in [tv, movies] {
                let at = read(&f.c, id).await.unwrap().next_attempt_at;
                deferred(admit(&f.db, &f.c, id, at).await.unwrap());
                let waiting = read(&f.c, id).await.unwrap();
                assert!(matches!(waiting.status, CommandStatus::Queued));
                assert_eq!(waiting.attempts, 0, "waiting never spends an attempt");
                assert_eq!(waiting.busy_deferrals, round);
                assert_eq!(waiting.waiting_since, Some(t0));
                assert_eq!(waiting.next_attempt_at, at + BUSY_RETRY_SECONDS);
                assert!(waiting.error_code.is_none());
            }
        }
        // Both domains are re-offered on the same one-minute cadence: neither falls behind.
        let (a, b) = (
            read(&f.c, tv).await.unwrap(),
            read(&f.c, movies).await.unwrap(),
        );
        assert_eq!(a.next_attempt_at, b.next_attempt_at);
        assert!(
            a.next_attempt_at >= t0 + 15 * 60,
            "waited past fifteen simulated minutes"
        );
        drop(import);
        for id in [tv, movies] {
            let at = read(&f.c, id).await.unwrap().next_attempt_at;
            let Admission::Claimed(command, guard) = admit(&f.db, &f.c, id, at).await.unwrap()
            else {
                panic!("the released permit admits the cleanup");
            };
            assert_eq!(command.attempts, 1);
            assert!(command.waiting_since.is_none());
            run(&f.db, command, guard).await.unwrap();
            let done = read(&f.c, id).await.unwrap();
            assert!(matches!(done.status, CommandStatus::Succeeded));
            assert!(matches!(
                done.outcome,
                Some(RecycleBinCleanupOutcome::Cleaned)
            ));
            assert_eq!((done.attempts, done.busy_deferrals), (1, 15));
        }
    }

    #[tokio::test]
    async fn waiting_survives_restart_and_cancellation_never_runs() {
        let f = fixture("restart").await;
        let t0 = now().unwrap();
        let tv = enqueue_at(&f.c, MediaDomain::Tv, t0).await;
        let movies = enqueue_at(&f.c, MediaDomain::Movies, t0).await;
        let import = crate::import::acquire_deletion_guard(&f.db, "long-import").unwrap();
        for id in [tv, movies] {
            deferred(admit(&f.db, &f.c, id, t0).await.unwrap());
        }
        drop(import);
        // Restart: a fresh process opens the same file; the wait is durable.
        let Fixture { root, db, c } = f;
        drop(c);
        drop(db);
        let db = Arc::new(Database::open_local(root.0.join("db")).await.unwrap());
        let c = db.connect().await.unwrap();
        let f = Fixture { root, db, c };
        let resumed = read(&f.c, tv).await.unwrap();
        assert!(matches!(resumed.status, CommandStatus::Queued));
        assert_eq!((resumed.attempts, resumed.busy_deferrals), (0, 1));
        assert_eq!(resumed.waiting_since, Some(t0));
        let import = crate::import::acquire_deletion_guard(&f.db, "long-import").unwrap();
        deferred(
            admit(&f.db, &f.c, tv, resumed.next_attempt_at)
                .await
                .unwrap(),
        );
        assert_eq!(
            read(&f.c, tv).await.unwrap().waiting_since,
            Some(t0),
            "the wait resumes"
        );
        // Cancelled while waiting: terminal, and never admitted once the permit frees.
        f.c.execute(
            "UPDATE recycle_bin_cleanup_commands SET status='cancelled',completed_at=?,error_code=NULL WHERE id=? AND status IN ('queued','retry_wait')",
            params![t0 + 120, movies.to_string()],
        )
        .await
        .unwrap();
        drop(import);
        deferred(admit(&f.db, &f.c, movies, t0 + 180).await.unwrap());
        let cancelled = read(&f.c, movies).await.unwrap();
        assert!(matches!(cancelled.status, CommandStatus::Cancelled));
        assert_eq!(cancelled.attempts, 0);
        assert!(cancelled.started_at.is_none());
    }

    #[tokio::test]
    async fn waiting_never_expires_and_execution_failures_keep_their_own_attempts() {
        let f = fixture("long-wait").await;
        let t0 = now().unwrap();
        let tv = enqueue_at(&f.c, MediaDomain::Tv, t0).await;
        let import = crate::import::acquire_deletion_guard(&f.db, "stalled-import").unwrap();
        deferred(admit(&f.db, &f.c, tv, t0).await.unwrap());
        // Elapsed time alone cannot terminate the original request.
        let later = t0 + 7 * 60 * 60;
        deferred(admit(&f.db, &f.c, tv, later).await.unwrap());
        let waiting = read(&f.c, tv).await.unwrap();
        assert!(matches!(waiting.status, CommandStatus::Queued));
        assert_eq!((waiting.attempts, waiting.busy_deferrals), (0, 2));
        assert_eq!(waiting.waiting_since, Some(t0));
        assert_eq!(waiting.next_attempt_at, later + BUSY_RETRY_SECONDS);
        assert!(waiting.error_code.is_none() && waiting.completed_at.is_none());
        drop(import);

        // A genuine execution failure (an interrupted run) uses the three-attempt policy; a
        // permit wait in between keeps its attempt count and error.
        let movies = enqueue_at(&f.c, MediaDomain::Movies, t0).await;
        let mut at = t0;
        for attempt in 1..=3u8 {
            let Admission::Claimed(command, guard) = admit(&f.db, &f.c, movies, at).await.unwrap()
            else {
                panic!("free permit");
            };
            assert_eq!(command.attempts, attempt);
            drop(guard);
            recover(&f.c, at, "interrupted").await.unwrap();
            let after = read(&f.c, movies).await.unwrap();
            if attempt < 3 {
                assert!(matches!(after.status, CommandStatus::RetryWait));
                let import = crate::import::acquire_deletion_guard(&f.db, "import").unwrap();
                deferred(
                    admit(&f.db, &f.c, movies, after.next_attempt_at)
                        .await
                        .unwrap(),
                );
                let waiting = read(&f.c, movies).await.unwrap();
                assert!(matches!(waiting.status, CommandStatus::RetryWait));
                assert_eq!(waiting.attempts, attempt);
                assert_eq!(waiting.error_code.as_deref(), Some("interrupted"));
                drop(import);
                at = waiting.next_attempt_at;
            } else {
                assert!(matches!(after.status, CommandStatus::Failed));
                assert_eq!(after.error_code.as_deref(), Some("interrupted"));
            }
        }
    }

    // 0097 upgrades a populated database in every published history: a queued and a retry-wait
    // cleanup and both kinds of unfinished journal keep their state and gain neutral defaults.
    #[tokio::test]
    async fn migration_0097_keeps_queued_cleanups_and_unfinished_journals() {
        use libsql::Value;

        // Compare every persisted field, including the typed owner, paths and captured inode.
        async fn journal_row(
            c: &Connection,
            table: &str,
            id: Uuid,
        ) -> std::collections::BTreeMap<String, Value> {
            let row = c
                .query(
                    &format!("SELECT * FROM {table} WHERE id=?"),
                    [id.to_string()],
                )
                .await
                .unwrap()
                .next()
                .await
                .unwrap()
                .unwrap();
            (0..row.column_count())
                .map(|i| {
                    (
                        row.column_name(i).unwrap().to_owned(),
                        row.get_value(i).unwrap(),
                    )
                })
                .collect()
        }

        for history in crate::db::test_migration_histories() {
            let root =
                Scratch(std::env::temp_dir().join(format!("hrrdarr-0097-{}", Uuid::new_v4())));
            std::fs::create_dir(&root.0).unwrap();
            let path = root.0.join("library.db");
            let prefix = history
                .iter()
                .position(|(name, _)| *name == "recovery_fairness")
                .unwrap();
            let (raw, c) = crate::db::published_prefix_tests::seed_lineage(&path, history, prefix)
                .await
                .unwrap();
            let (queued, waiting, journal) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
            c.execute(
                "INSERT INTO recycle_bin_cleanup_commands(id,name,media_type,origin,priority,status,attempts,next_attempt_at,created_at) VALUES(?1,'clean_up_recycle_bin','tv','manual',0,'queued',0,5,5),(?2,'clean_up_recycle_bin','movies','automatic',0,'queued',0,5,5)",
                params![queued.to_string(), waiting.to_string()],
            )
            .await
            .unwrap();
            c.execute(
                "UPDATE recycle_bin_cleanup_commands SET status='running',attempts=1,started_at=6 WHERE id=?",
                [waiting.to_string()],
            )
            .await
            .unwrap();
            c.execute(
                "UPDATE recycle_bin_cleanup_commands SET status='retry_wait',next_attempt_at=7,error_code='interrupted' WHERE id=?",
                [waiting.to_string()],
            )
            .await
            .unwrap();
            c.execute_batch(
                "INSERT INTO movie_metadata(id,tmdb_id,title) VALUES(9,109,'Delete'),(10,110,'Upgrade');
                 INSERT INTO movies(id,metadata_id,path) VALUES(9,9,'/m'),(10,10,'/movies/film');
                 INSERT INTO movie_files(id,movie_id,path) VALUES(9,9,'/m/x.mkv'),(12,10,'/movies/film/old.mkv');",
            )
            .await
            .unwrap();
            c.execute(
                "INSERT INTO file_deletions(id,batch_id,media_type,file_id,owner_id,path,mode,source_dev,source_ino,source_size,source_mtime,source_mtime_ns,phase,error_code,created_at,updated_at) VALUES(?1,?2,'movies',9,9,'/m/x.mkv','permanent','1','1',1,1,0,'admitted','permission_denied',3,3)",
                params![journal.to_string(), Uuid::new_v4().to_string()],
            )
            .await
            .unwrap();

            // A published, untracked movie scan replaces file 12. Keep the admission triggers
            // active: the upgrade requires committed history, a quarantined original and a bin.
            // Reopening also crosses 0100, which requires the original digest and quarantine generation.
            c.execute_batch(
                r#"UPDATE recycle_bin_settings SET path='/recycle/movies',revision=revision+1 WHERE media_type='movies';
                   INSERT INTO downloaded_scan_commands(id,media_type,source_path,requested_mode,ready_order_at,next_attempt_at,created_at)
                     VALUES('00000000-0000-4000-8000-000000000001','movies','/download','copy',4,4,4);
                   UPDATE downloaded_scan_commands SET status='running',attempts=1,run_generation=1,started_at=4;
                   INSERT INTO downloaded_scan_children(id,command_id,ordinal,relative_path,source_path,source_identity_json,source_dev,source_ino,
                     decision_json,selected,movie_id,expected_old_movie_file_id,destination,resolved_mode,quality_id,revision_json)
                     SELECT '00000000-0000-4000-8000-000000000002',id,0,'film.mkv','/download/film.mkv',
                       '{"version":1,"dev":1,"ino":4,"size":20,"mtime":1,"mtime_ns":0,"ctime":1,"ctime_ns":0}','1','4',
                       '{"version":1,"observation":{"version":1,"state":"unavailable","reason":"probe_executable_missing"}}',
                       1,10,12,'/movies/film/new.mkv','copy',1,'{"version":1,"real":0,"is_repack":false}'
                     FROM downloaded_scan_commands;
                   UPDATE downloaded_scan_commands SET inventory_revision=1,inventory_json='{"version":1}',inventory_count=1,
                     inventory_bytes=(SELECT bytes FROM downloaded_scan_inventory_size)+length('{"version":1}');
                   INSERT INTO operations(id,media_type,movie_id,source,mode,destination,status,message)
                     SELECT '00000000-0000-4000-8000-000000000003','movie',movie_id,source_path,resolved_mode,destination,'preview',''
                     FROM downloaded_scan_children;
                   INSERT INTO import_journal(operation_id,plan_json,phase)
                     SELECT id,json_object('destination',destination),'preview' FROM operations;
                   INSERT INTO scan_import_facts(operation_id,child_id,command_id,inventory_revision,run_generation,quality_id,revision_json,expected_size,comparison_facts_json)
                     SELECT o.id,c.id,c.command_id,1,1,c.quality_id,c.revision_json,20,
                       '{"version":1,"title":"Film","source":0,"resolution":0,"modifier":0}'
                     FROM operations o JOIN downloaded_scan_children c ON c.movie_id=o.movie_id;
                   INSERT INTO scan_import_replacements(operation_id,media_type,old_file_id,old_movie_file_id,old_file_json)
                     SELECT operation_id,'movies',12,12,json_object('version',1,'file_id',12,'path','/movies/film/old.mkv',
                       'quarantine_name','.hrrdarr-replaced-'||operation_id||'-12','metadata',NULL,'sha256',printf('%064d',1),
                       'parent',json('{"dev":1,"ino":2,"size":0,"mtime":1,"mtime_ns":0,"ctime":1,"ctime_ns":0}'),
                       'file',json('{"dev":1,"ino":3,"size":10,"mtime":1,"mtime_ns":0,"ctime":1,"ctime_ns":0}'))
                     FROM scan_import_facts;
                   UPDATE downloaded_scan_children SET operation_id=(SELECT operation_id FROM scan_import_facts),disposition='importing';
                   UPDATE import_journal SET phase='published',stage_json=json_object('sha256',printf('%064d',0)),path_failure_code='unresolved_attempt';
                   UPDATE movie_files SET path='/movies/film/new.mkv' WHERE id=12;
                   INSERT INTO import_history(operation_id,media_type,movie_id,movie_file_id,source,destination,size,sha256)
                     SELECT id,media_type,movie_id,12,source,destination,20,printf('%064d',0) FROM operations;
                   UPDATE import_journal SET phase='committed';
                   UPDATE scan_import_replacements SET retirement_state='quarantined',
                     retirement_json='{"directory":{"dev":1,"ino":5,"size":0,"mtime":1,"mtime_ns":0,"ctime":1,"ctime_ns":0},
                       "generation":{"created":{"secs_since_epoch":1,"nanos_since_epoch":0},"inode_version":3}}';"#,
            )
            .await
            .unwrap();
            let upgrade = Uuid::new_v4();
            c.execute(
                "INSERT INTO upgrade_recycles(id,operation_id,media_type,old_file_id,owner_id,original_path,source,bin_path,destination,
                   source_dev,source_ino,source_size,source_mtime,source_mtime_ns,phase,created_at,updated_at)
                 SELECT ?,operation_id,media_type,old_file_id,10,json_extract(old_file_json,'$.path'),
                   '/movies/film/'||json_extract(old_file_json,'$.quarantine_name')||'/original',
                   '/recycle/movies','/recycle/movies/film/old.mkv','1','3',10,1,0,'admitted',5,5
                 FROM scan_import_replacements",
                [upgrade.to_string()],
            )
            .await
            .unwrap();
            let deletion_before = journal_row(&c, "file_deletions", journal).await;
            let upgrade_before = journal_row(&c, "upgrade_recycles", upgrade).await;
            drop(c);
            drop(raw);
            let db = Arc::new(Database::open_local(&path).await.unwrap());
            let c = db.connect().await.unwrap();
            let a = read(&c, queued).await.unwrap();
            assert!(matches!(a.status, CommandStatus::Queued));
            assert_eq!(
                (a.attempts, a.busy_deferrals, a.waiting_since),
                (0, 0, None)
            );
            let b = read(&c, waiting).await.unwrap();
            assert!(matches!(b.status, CommandStatus::RetryWait));
            assert_eq!((b.attempts, b.next_attempt_at, b.busy_deferrals), (1, 7, 0));
            assert_eq!(b.error_code.as_deref(), Some("interrupted"));
            for (table, id, before) in [
                ("file_deletions", journal, deletion_before),
                ("upgrade_recycles", upgrade, upgrade_before),
            ] {
                let mut row = journal_row(&c, table, id).await;
                assert_eq!(row["phase"], Value::Text("admitted".into()));
                if id == journal {
                    assert_eq!(row["error_code"], Value::Text("permission_denied".into()));
                }
                assert_eq!(row.remove("recovery_attempts"), Some(Value::Integer(0)));
                assert_eq!(row.remove("recovery_next_at"), Some(Value::Null));
                assert_eq!(row, before, "{table} changed during upgrade");
            }
            // The upgraded queued command defers under the new trigger.
            let import = crate::import::acquire_deletion_guard(&db, "import").unwrap();
            deferred(admit(&db, &c, queued, 10).await.unwrap());
            drop(import);
        }
    }

    #[tokio::test]
    async fn a_missing_bin_still_fails_on_execution() {
        let f = fixture("missing").await;
        std::fs::remove_dir_all(f.root.0.join("tv")).unwrap();
        let t0 = now().unwrap();
        let tv = enqueue_at(&f.c, MediaDomain::Tv, t0).await;
        let Admission::Claimed(command, guard) = admit(&f.db, &f.c, tv, t0).await.unwrap() else {
            panic!("free permit");
        };
        run(&f.db, command, guard).await.unwrap();
        let failed = read(&f.c, tv).await.unwrap();
        assert!(matches!(failed.status, CommandStatus::Failed));
        assert_eq!(
            failed.error_code.as_deref(),
            Some("recycle_bin_unavailable")
        );
        assert_eq!((failed.attempts, failed.busy_deferrals), (1, 0));
    }
}
