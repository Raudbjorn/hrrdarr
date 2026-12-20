//! Manual diagnostic timer. The regular worker claims it in priority order,
//! then samples the persisted deadline on subsequent ticks and on restart.
//! No task sleeps in the worker or holds a transaction for the delay.
use super::{tasks::SystemTaskRun, *};

const DURATION_SECONDS: i64 = 4;

/// Called under the System task admission transaction. Like backup, the timer
/// has its own singleton slot. Do not admit a probe when the shared queue is full.
pub(super) async fn enqueue(c: &Connection, priority: CommandPriority, at: i64) -> Result<Uuid> {
    if command_capacity(c).await? >= MAX_COMMANDS {
        return Err(Error(StatusCode::TOO_MANY_REQUESTS, "command_history_full"));
    }
    let id = Uuid::new_v4();
    if c.execute(
        "INSERT INTO diagnostic_commands(id,name,priority,created_at)
         SELECT ?,'diagnostic',?,? WHERE NOT EXISTS
            (SELECT 1 FROM diagnostic_commands WHERE completed_at IS NULL)",
        params![id.to_string(), priority.number(), at],
    )
    .await?
        != 1
    {
        return Err(conflict());
    }
    Ok(id)
}

pub(super) async fn claim(c: &Connection, id: Uuid, at: i64) -> Result<()> {
    if c.execute(
        "UPDATE diagnostic_commands SET status='running',started_at=?1,due_at=?1+?2
         WHERE id=?3 AND name='diagnostic' AND status='queued'",
        params![at, DURATION_SECONDS, id.to_string()],
    )
    .await?
        != 1
    {
        return Err(conflict());
    }
    Ok(())
}

/// Recovery and progression are the same conditional write. A late tick can
/// cross several milestones. A clock reset before the start fails the timer
/// instead of leaving an arbitrary wait. Never dispatch an unknown contract.
pub(super) async fn advance(c: &Connection, at: i64) -> Result<()> {
    c.execute(
        "UPDATE diagnostic_commands SET
            status=CASE WHEN name!='diagnostic' OR ?1<started_at THEN 'failed'
                        WHEN ?1>=due_at THEN 'succeeded' ELSE 'running' END,
            completed_at=CASE WHEN name!='diagnostic' OR ?1<started_at OR ?1>=due_at THEN ?1 END,
            progress=CASE WHEN name!='diagnostic' OR ?1<started_at THEN progress
                          WHEN ?1>=due_at THEN 100
                          ELSE max(progress,100*(?1-started_at)/(due_at-started_at)) END
         WHERE completed_at IS NULL AND (name!='diagnostic' OR status='running')",
        [at],
    )
    .await?;
    Ok(())
}

pub(super) async fn cancel(c: &Connection, id: Uuid, at: i64) -> Result<()> {
    if c.execute(
        "UPDATE diagnostic_commands SET status='cancelled',completed_at=?
         WHERE id=? AND name='diagnostic' AND completed_at IS NULL",
        params![at, id.to_string()],
    )
    .await?
        != 1
    {
        return Err(conflict());
    }
    Ok(())
}

pub(super) async fn read(c: &Connection, id: Option<Uuid>) -> Result<Option<SystemTaskRun>> {
    let Some(row) = c
        .query(
            "SELECT id,status,started_at,completed_at,priority,progress,name='diagnostic'
         FROM diagnostic_commands WHERE ?1 IS NULL OR id=?1 ORDER BY rowid DESC LIMIT 1",
            params![id.map(|id| id.to_string())],
        )
        .await?
        .next()
        .await?
    else {
        return Ok(None);
    };
    let status = CommandStatus::parse(&row.get::<String>(1)?)?;
    let known = row.get::<i64>(6)? == 1;
    // Stored names are untrusted and never appear in API responses or logs.
    let detail = match (known, status) {
        (false, _) => "Unrecognized stored command. Execution skipped.",
        (_, CommandStatus::Queued) => "Waiting for the command worker.",
        (_, CommandStatus::Running) => "Diagnostic delay in progress.",
        (_, CommandStatus::Succeeded) => "Diagnostic delay completed.",
        (_, CommandStatus::Cancelled) => "Diagnostic delay cancelled.",
        (_, CommandStatus::Failed) => "System clock moved before the diagnostic start.",
        (_, CommandStatus::RetryWait) => return Err(bad()),
    };
    Ok(Some(SystemTaskRun {
        id: Uuid::parse_str(&row.get::<String>(0)?).map_err(|_| bad())?,
        status,
        started_at: row.get(2)?,
        completed_at: row.get(3)?,
        priority: match row.get::<i64>(4)? {
            0 => CommandPriority::Normal,
            1 => CommandPriority::High,
            _ => return Err(bad()),
        },
        progress: known.then_some(u8::try_from(row.get::<i64>(5)?).map_err(|_| bad())?),
        detail: detail.into(),
        cancellable: known && matches!(status, CommandStatus::Queued | CommandStatus::Running),
    }))
}

#[cfg(test)]
mod tests;
