//! System inventory projects the actual schedules. Writes join the owning
//! command's admission transaction, never a second scheduler or worker.
mod runs;
use super::*;
use crate::{
    diagnostics::releases::{self, Checker},
    health,
    import_lists::{cleanup::AuthenticatedOperator, sync},
};
use axum::Extension;
use ts_rs::TS;

#[derive(Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct SystemTaskQuery {
    #[serde(default = "default_limit")]
    #[ts(as = "Option<u16>", optional)]
    limit: u16,
    #[serde(default)]
    #[ts(as = "Option<u32>", optional)]
    offset: u32,
}

#[derive(Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct SystemTaskRequest {
    revision: String,
}

#[derive(Serialize, TS)]
pub struct SystemTask {
    key: String,
    name: String,
    media_type: Option<MediaDomain>,
    interval_seconds: i64,
    next_run_at: Option<i64>,
    last_run_at: Option<i64>,
    result: Option<String>,
    command: Option<SystemTaskRun>,
    can_run: bool,
    revision: String,
}

#[derive(Serialize, TS)]
pub struct SystemTaskRun {
    pub(crate) id: Uuid,
    pub(crate) priority: CommandPriority,
    pub(crate) progress: Option<u8>,
    pub(crate) status: CommandStatus,
    pub(crate) started_at: Option<i64>,
    pub(crate) completed_at: Option<i64>,
    pub(crate) detail: String,
    pub(crate) cancellable: bool,
}

type Checks = Option<Extension<Arc<Checker>>>;
type Operator = Option<Extension<AuthenticatedOperator>>;
type Args<T> = std::result::Result<Query<T>, QueryRejection>;
type Body<T> = std::result::Result<Json<T>, JsonRejection>;

pub(super) fn router(db: Arc<Database>) -> Router {
    Router::new()
        .route("/api/v1/system/tasks", get(list))
        .route("/api/v1/system/tasks/{key}", get(detail))
        .route("/api/v1/system/tasks/{key}/run", post(start))
        .route("/api/v1/system/tasks/{key}/runs/{id}", get(receipt))
        .route("/api/v1/system/tasks/{key}/runs/{id}/cancel", post(cancel))
        .layer(DefaultBodyLimit::max(1024))
        .with_state(db)
}

fn missing() -> Error {
    Error(StatusCode::NOT_FOUND, "task_not_found")
}

fn validate(key: &str) -> Result<()> {
    if !(1..=128).contains(&key.len())
        || !key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return Err(bad());
    }
    Ok(())
}

async fn catalog(
    c: &Connection,
    checks: &Checks,
    key: Option<&str>,
    q: SystemTaskQuery,
) -> Result<ApiPage<SystemTask>> {
    if !(1..=100).contains(&q.limit) || q.offset > 1_000_000 {
        return Err(bad());
    }
    let mut rows = c
        .query(
            include_str!("tasks/catalog.sql"),
            params![
                key,
                i64::from(q.limit),
                i64::from(q.offset),
                health::INTERVAL_SECONDS,
                housekeeping::DAILY_INTERVAL_SECONDS,
                housekeeping::RUN_INTERVAL_SECONDS,
                collection_refresh::INTERVAL_SECONDS,
                crate::recycle_bin::CLEANUP_INTERVAL_SECONDS,
                scene_refresh::INTERVAL_SECONDS,
                sync::INTERRUPTED,
                sync::FAILURE_RESYNC_CAP_SECONDS,
                releases::INTERVAL.as_secs() as i64,
                i64::from(checks.as_ref().is_some_and(|checker| checker.enabled()))
            ],
        )
        .await?;
    let mut total = 0;
    let mut items = Vec::new();
    while let Some(row) = rows.next().await? {
        total = row.get(8)?;
        let Some(key) = row.get::<Option<String>>(0)? else {
            break;
        };
        items.push(SystemTask {
            key,
            name: row.get(1)?,
            media_type: row
                .get::<Option<String>>(2)?
                .map(|v| MediaDomain::parse(&v).map_err(|_| bad()))
                .transpose()?,
            interval_seconds: row.get(3)?,
            next_run_at: row.get(4)?,
            last_run_at: row.get(5)?,
            result: row.get(6)?,
            revision: row.get(7)?,
            command: None,
            can_run: true,
        });
    }
    drop(rows);
    for task in &mut items {
        task.command = runs::read(c, checks, &task.key, None).await?;
        if let Some(run) = &task.command {
            task.can_run = run.completed_at.is_some();
            if !task.can_run
                && (task.key == "collections"
                    || housekeeping::is_task(&task.key)
                    || task.key.starts_with("list-")
                    || task.key.starts_with("scene-"))
            {
                task.next_run_at = None;
            }
            if let Some(at) = run.started_at {
                task.last_run_at = Some(at);
            }
            if task.result.is_none()
                || housekeeping::is_task(&task.key)
                || matches!(task.key.as_str(), "metadata-tv" | "metadata-movies")
                || task.key.starts_with("scene-")
            {
                task.result = Some(run.status.text().into());
            }
        }
        // Bind confirmation to this target, policy and last observed receipt.
        task.revision = crate::api::sha256_hex(&serde_json::to_vec(&task).map_err(|_| bad())?);
    }
    Ok(ApiPage {
        items,
        total,
        limit: q.limit,
        offset: q.offset,
    })
}

async fn selected(c: &Connection, checks: &Checks, key: &str) -> Result<SystemTask> {
    validate(key)?;
    catalog(
        c,
        checks,
        Some(key),
        SystemTaskQuery {
            limit: 1,
            offset: 0,
        },
    )
    .await?
    .items
    .pop()
    .ok_or_else(missing)
}

async fn list(
    State(db): State<Arc<Database>>,
    checks: Checks,
    q: Args<SystemTaskQuery>,
) -> Result<Json<ApiPage<SystemTask>>> {
    let Query(q) = q.map_err(|_| bad())?;
    let c = connection(&db).await?;
    let tx = c
        .transaction_with_behavior(TransactionBehavior::ReadOnly)
        .await?;
    let result = catalog(&tx, &checks, None, q).await.and_then(bounded);
    finish(tx, result).await
}

async fn detail(
    State(db): State<Arc<Database>>,
    checks: Checks,
    Path(key): Path<String>,
    q: Args<Empty>,
) -> Result<Json<SystemTask>> {
    q.map_err(|_| bad())?;
    let c = connection(&db).await?;
    let tx = c
        .transaction_with_behavior(TransactionBehavior::ReadOnly)
        .await?;
    let result = selected(&tx, &checks, &key).await.and_then(bounded);
    finish(tx, result).await
}

async fn receipt(
    State(db): State<Arc<Database>>,
    checks: Checks,
    Path((key, id)): Path<(String, Uuid)>,
    q: Args<Empty>,
) -> Result<Json<SystemTaskRun>> {
    q.map_err(|_| bad())?;
    validate(&key)?;
    bounded(
        runs::read(&*connection(&db).await?, &checks, &key, Some(id))
            .await?
            .ok_or_else(missing)?,
    )
}

fn require(operator: Operator) -> Result<()> {
    operator
        .map(|_| ())
        .ok_or(Error(StatusCode::FORBIDDEN, "administrator_required"))
}

async fn start(
    State(db): State<Arc<Database>>,
    operator: Operator,
    checks: Checks,
    Path(key): Path<String>,
    q: Args<Empty>,
    body: Body<SystemTaskRequest>,
) -> Result<(StatusCode, Json<SystemTaskRun>)> {
    require(operator)?;
    q.map_err(|_| bad())?;
    let Json(request) = body.map_err(|_| bad())?;
    let c = connection(&db).await?;
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await?;
    let result = async {
        let task = selected(&tx, &checks, &key).await?;
        if !task.can_run || task.revision != request.revision {
            return Err(Error(StatusCode::CONFLICT, "task_changed"));
        }
        let id = runs::start(&tx, &checks, task, now()?).await?;
        bounded(
            runs::read(&tx, &checks, &key, Some(id))
                .await?
                .ok_or_else(missing)?,
        )
    }
    .await;
    let run = finish(tx, result).await?;
    if key == "releases" {
        checks.ok_or_else(conflict)?.launch(run.id, true, None);
    }
    Ok((StatusCode::ACCEPTED, run))
}

async fn cancel(
    State(db): State<Arc<Database>>,
    operator: Operator,
    checks: Checks,
    Path((key, id)): Path<(String, Uuid)>,
    q: Args<Empty>,
    body: Body<Empty>,
) -> Result<Json<SystemTaskRun>> {
    require(operator)?;
    q.map_err(|_| bad())?;
    let _ = body.map_err(|_| bad())?;
    validate(&key)?;
    let c = connection(&db).await?;
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await?;
    let result = async {
        let run = runs::read(&tx, &checks, &key, Some(id))
            .await?
            .ok_or_else(missing)?;
        if !run.cancellable {
            return Err(conflict());
        }
        let at = now()?;
        runs::cancel(&tx, &key, id, at).await?;
        // Retention can immediately prune the just-cancelled receipt after a clock correction.
        bounded(
            runs::read(&tx, &checks, &key, Some(id))
                .await?
                .unwrap_or(SystemTaskRun {
                    status: CommandStatus::Cancelled,
                    completed_at: Some(at),
                    cancellable: false,
                    detail: "Cancelled. Receipt expired.".into(),
                    ..run
                }),
        )
    }
    .await;
    finish(tx, result).await
}
