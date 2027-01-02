//! Three persisted schedules share the existing local command worker. Only
//! the owner that completed startup recovery may claim a pass. A transaction
//! serializes competing ticks, manual admission, cancellation and each batch.
use super::*;

pub(crate) fn is_task(key: &str) -> bool {
    matches!(key, "trim-commands" | "clear-cache" | "housekeeping")
}

fn interval(key: &str) -> i64 {
    if key == "housekeeping" {
        DAILY_INTERVAL_SECONDS
    } else {
        RUN_INTERVAL_SECONDS
    }
}

pub(crate) async fn startup(db: &Database, at: i64) -> Result<()> {
    let c = connection(db).await?;
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await?;
    let result = async {
        // A process may have stopped between committed batches. Never report
        // success or extend a deadline for a pass whose outcome is unknown.
        tx.execute("UPDATE maintenance_schedules AS s SET
            (last_run_at,last_id,last_result)=(SELECT started_at,id,'failed'
                FROM system_task_passes p WHERE p.task=s.task AND p.status='running')
            WHERE EXISTS(SELECT 1 FROM system_task_passes p WHERE p.task=s.task AND p.status='running')",()).await?;
        tx.execute("UPDATE system_task_passes SET status='failed',completed_at=?,
            detail='Interrupted. Some batches may have completed.'
            WHERE task IN (SELECT task FROM maintenance_schedules) AND status='running'", [at]).await?;
        tx.execute("UPDATE maintenance_schedules SET next_run_at=? WHERE next_run_at IS NULL",
            [at.saturating_add(STARTUP_DELAY_SECONDS)]).await?;
        Ok(())
    }.await;
    finish(tx, result).await
}

/// The operator endpoint owns the immediate transaction and revision check.
pub(crate) async fn enqueue(c: &Connection, key: &str, at: i64) -> Result<Uuid> {
    let id = Uuid::new_v4();
    if !is_task(key)
        || c.execute(
            "INSERT INTO system_task_passes(id,task,status,created_at,priority,next_run_at)
         SELECT ?,task,'queued',?,1,next_run_at FROM maintenance_schedules WHERE task=?
         ON CONFLICT(task) WHERE completed_at IS NULL DO NOTHING",
            params![id.to_string(), at, key],
        )
        .await?
            != 1
    {
        return Err(conflict());
    }
    Ok(id)
}

/// The task API and every batch take the same write lock. A successful cancel
/// is a barrier: earlier writes stand and no later batch may change any row.
pub(crate) async fn cancel(c: &Connection, key: &str, id: Uuid, at: i64) -> Result<()> {
    if !is_task(key) {
        return Err(conflict());
    }
    let id = id.to_string();
    let Some(row) = c
        .query(
            "SELECT priority,started_at FROM system_task_passes
        WHERE task=? AND id=? AND completed_at IS NULL",
            params![key, id.as_str()],
        )
        .await?
        .next()
        .await?
    else {
        return Err(conflict());
    };
    let manual = row.get::<i64>(0)? == 1;
    let started = row.get::<Option<i64>>(1)?;
    drop(row);
    // A withdrawn manual request does not postpone regular work. A scheduled
    // pass stopped by the operator must not immediately recreate itself.
    c.execute(
        "UPDATE maintenance_schedules SET
        next_run_at=CASE WHEN ?1 THEN next_run_at ELSE ?2 END,
        last_run_at=coalesce(?3,last_run_at),last_result='cancelled',last_id=?4 WHERE task=?5",
        params![
            i64::from(manual),
            at.saturating_add(interval(key)),
            started,
            id.as_str(),
            key
        ],
    )
    .await?;
    if c.execute(
        "UPDATE system_task_passes SET status='cancelled',completed_at=?,
        next_run_at=(SELECT next_run_at FROM maintenance_schedules WHERE task=?),
        detail=CASE WHEN started_at IS NULL THEN 'Cancelled before starting.'
                    ELSE 'Cancelled. Completed batches were retained. ' || substr(detail,1,190) END
        WHERE id=? AND task=? AND completed_at IS NULL",
        params![at, key, id, key],
    )
    .await?
        != 1
    {
        return Err(conflict());
    }
    Ok(())
}

struct Pass {
    id: String,
    task: String,
}

async fn claim(c: &Connection, at: i64) -> Result<Option<Pass>> {
    // Do not acquire a write lock on idle one-second ticks.
    if c.query("SELECT 1 FROM maintenance_schedules s LEFT JOIN system_task_passes p
        ON p.task=s.task AND p.completed_at IS NULL WHERE s.next_run_at<=? OR p.status='queued' LIMIT 1",[at])
        .await?.next().await?.is_none() {
        return Ok(None);
    }
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await?;
    let result=async {
        let Some(row)=tx.query("SELECT s.task,p.id FROM maintenance_schedules s
            LEFT JOIN system_task_passes p ON p.task=s.task AND p.completed_at IS NULL
            WHERE (p.status='queued' OR (p.id IS NULL AND s.next_run_at<=?))
              AND NOT EXISTS (SELECT 1 FROM system_task_passes
                  WHERE status='running' AND task IN (SELECT task FROM maintenance_schedules))
            ORDER BY coalesce(p.priority,0) DESC,coalesce(p.created_at,s.next_run_at),s.task LIMIT 1",
            [at]).await?.next().await? else {return Ok(None)};
        let task=row.get::<String>(0)?;
        let queued=row.get::<Option<String>>(1)?;
        drop(row);
        let id=if let Some(id)=queued {
            if tx.execute("UPDATE system_task_passes SET status='running',started_at=?
                WHERE task=? AND id=? AND status='queued'",params![at,task.as_str(),id.as_str()]).await? != 1{
                return Err(conflict());
            }
            id
        }else{
            let id=Uuid::new_v4().to_string();
            tx.execute("INSERT INTO system_task_passes(id,task,status,created_at,started_at)
                VALUES(?,?,'running',?,?)",params![id.as_str(),task.as_str(),at,at]).await?;
            id
        };
        Ok(Some(Pass{id,task}))
    }.await;
    finish(tx, result).await
}

async fn complete(
    c: &Connection,
    pass: &Pass,
    at: i64,
    completed: i64,
    result: Result<Report>,
) -> Result<()> {
    let (status, delay, detail) = match result {
        Ok(report) => (
            if report.failed_groups > 0 {
                "failed"
            } else {
                "succeeded"
            },
            if report.more_pending || report.failed_groups > 0 {
                BACKLOG_INTERVAL_SECONDS
            } else {
                interval(&pass.task)
            },
            format!(
                "{} rows {}, {} groups failed{}",
                report.deleted(),
                match pass.task.as_str() {
                    "clear-cache" => "expired",
                    "trim-commands" => "pruned",
                    _ => "cleaned",
                },
                report.failed_groups,
                if report.more_pending {
                    ", more pending"
                } else {
                    ""
                }
            ),
        ),
        Err(_) => (
            "failed",
            BACKLOG_INTERVAL_SECONDS,
            "Could not finish maintenance.".to_owned(),
        ),
    };
    let due = completed.saturating_add(delay);
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await?;
    let result=async {
        // A cancellation that won the lock also owns its durable result.
        if tx.execute("UPDATE system_task_passes SET status=?,completed_at=?,next_run_at=?,detail=?
            WHERE id=? AND task=? AND status='running'",
            params![status,completed,due,detail,pass.id.as_str(),pass.task.as_str()]).await?==1 {
            tx.execute("UPDATE maintenance_schedules SET next_run_at=?,last_run_at=?,last_result=?,last_id=?
                WHERE task=?",params![due,at,status,pass.id.as_str(),pass.task.as_str()]).await?;
        }
        Ok(())
    }.await;
    finish(tx, result).await
}

pub(crate) async fn worker_tick(db: &Database, policy: &Policy, at: i64) -> Result<()> {
    let c = connection(db).await?;
    if let Some(pass) = claim(&c, at).await? {
        let started = Instant::now();
        let result = run(&c, &pass.task, Some(&pass.id), policy, at).await;
        // The injected clock marks the claim. Completion must never precede
        // it, including when the system clock steps backwards during a pass.
        let completed = at.saturating_add(started.elapsed().as_secs() as i64);
        complete(&c, &pass, at, completed, result).await?;
        if let Err(e) = failures::release_orphans(db).await {
            eprintln!("event=orphaned_downloads_failed level=ERROR error={}", e.1);
        }
        // File audit/removal stays outside the pass's transactions; a failure retries next pass.
        if pass.task == "housekeeping" {
            if let Err(e) =
                crate::artwork::audit_corrupt_cache(db, crate::artwork::PURGE_BATCH).await
            {
                eprintln!("event=artwork_cache_audit_failed level=ERROR error={e}");
            }
            let log_cutoff = at.saturating_sub(policy.retention_seconds);
            if let Err(e) = crate::logging::prune_global_expired_logs(log_cutoff) {
                eprintln!("event=log_retention_prune_failed level=ERROR error={e}");
            }
        }
        if let Err(e) = crate::artwork::purge_retired(db, crate::artwork::PURGE_BATCH).await {
            eprintln!("event=artwork_cache_purge_failed level=ERROR error={e}");
        }
    }
    Ok(())
}

#[cfg(test)]
#[path = "schedule_tests.rs"]
mod tests;
