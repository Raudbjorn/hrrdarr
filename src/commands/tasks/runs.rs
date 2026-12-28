//! Each lookup binds the requested receipt to the actual schedule target.
//! A first-page command list is never evidence for a particular run.
use super::*;

pub(super) async fn read(
    c: &Connection,
    checks: &Checks,
    key: &str,
    id: Option<Uuid>,
) -> Result<Option<SystemTaskRun>> {
    let (source, target, summary) = match key {
        "diagnostic" => return diagnostic::read(c,id).await,
        "releases" if checks.as_ref().is_some_and(|checker|checker.enabled()) => ("release_check_runs r","1","r.detail"),
        "lists" => ("import_list_cycles r","1","r.detail"),
        "health" => ("health_commands r", "1",
            "coalesce(error_code,printf('%d checks',(SELECT count(*) FROM health_command_checks WHERE command_id=r.id)))"),
        "backup" => ("backup_commands r", "1",
            "coalesce(error_code,CASE WHEN size_bytes IS NOT NULL THEN printf('%d bytes, %d pruned',size_bytes,pruned) ELSE backup_type END)"),
        "collections" => ("collection_refresh_commands r","1",
            "coalesce(error_code,printf('%d checked, %d failed, %d movies added, %d searches requested',collections_checked,collections_failed,movies_added,searches_pending))"),
        _ if housekeeping::is_task(key)=> ("system_task_passes r",
            "(task=?2 OR (?2='housekeeping' AND ?1 IS NOT NULL AND task='trim-commands' AND legacy=1))","detail"),
        "metadata-tv"|"metadata-movies" => ("system_task_passes r","task=?2","detail"),
        _ if key.starts_with("scene-") => ("system_task_passes r","task=?2","detail"),
        _ if key.starts_with("recycle-") => ("recycle_bin_cleanup_commands r","r.media_type=substr(?2,9)",
            "coalesce(error_code,printf('%d files removed, %d skipped, %d failed',files_removed,entries_skipped,entries_failed))"),
        _ if key.starts_with("list-") => ("import_list_runs r","r.list_id=substr(?2,6)",
            "coalesce(error_code,printf('%d fetched, %d added, %d unresolved, %d failed',items_fetched,added,unresolved,failed))"),
        _ if key.starts_with("downloads-") => (
            "download_refresh_schedules s JOIN commands r ON r.provider_id=s.provider_id AND r.media_type=s.media_type
                AND r.provider_revision=s.provider_revision",
            "s.provider_id=substr(?2,-36) AND 'downloads-'||s.media_type||'-'||s.provider_id=?2",
            "coalesce(r.error_code,printf('%d items observed',items_observed))"),
        _ if key.starts_with("rss-") => (
            "rss_schedules s JOIN rss_commands r ON r.media_type=s.media_type AND r.indexer_id=s.indexer_id
                AND r.indexer_revision=s.indexer_revision AND r.selection_kind=s.selection_kind
                AND r.client_id IS s.client_id AND r.client_revision IS s.client_revision",
            "s.id=substr(?2,5)",
            "coalesce(r.error_code,printf('%d fetched, %d evaluated',fetched,evaluated))"),
        _ => return Err(missing()),
    };
    // Only fixed fragments above enter SQL. The key and receipt ID are parameters.
    let predicate = if id.is_some() {
        "r.id=?1"
    } else {
        "?1 IS NULL"
    };
    let priority = match key {
        "backup" | "collections" => "0",
        _ if key.starts_with("list-") => "r.origin='manual'",
        _ => "r.priority",
    };
    // A pre-upgrade housekeeping link may follow an old trim pass. Only the new owner can cancel it.
    let owned = if housekeeping::is_task(key) {
        "r.task=?2"
    } else {
        "1"
    };
    let sql = format!(
        "SELECT r.id,r.status,r.started_at,r.completed_at,{summary},{priority},{owned}
        FROM {source} WHERE {predicate} AND ?2 IS NOT NULL AND {target}
        ORDER BY r.completed_at IS NULL DESC,r.rowid DESC LIMIT 1"
    );
    let Some(row) = c
        .query(&sql, params![id.map(|v| v.to_string()), key])
        .await?
        .next()
        .await?
    else {
        return Ok(None);
    };
    let status = CommandStatus::parse(&row.get::<String>(1)?)?;
    let cancellable = match key.split_once('-').map_or(key, |v| v.0) {
        "rss" | "downloads" | "health" | "metadata" => row.get::<Option<i64>>(3)?.is_none(),
        _ if housekeeping::is_task(key) => {
            row.get::<i64>(6)? == 1
                && matches!(status, CommandStatus::Queued | CommandStatus::Running)
        }
        "backup" | "scene" | "collections" => {
            matches!(status, CommandStatus::Queued)
        }
        "recycle" => matches!(status, CommandStatus::Queued | CommandStatus::RetryWait),
        // List claims may have already produced durable library and search effects.
        _ => false,
    };
    Ok(Some(SystemTaskRun {
        id: Uuid::parse_str(&row.get::<String>(0)?).map_err(|_| bad())?,
        status,
        priority: if row.get::<i64>(5)? == 1 {
            CommandPriority::High
        } else {
            CommandPriority::Normal
        },
        progress: (key == "lists").then_some(100),
        started_at: row.get(2)?,
        completed_at: row.get(3)?,
        detail: row.get(4)?,
        cancellable,
    }))
}

pub(super) async fn start(
    c: &Connection,
    checks: &Checks,
    task: SystemTask,
    at: i64,
) -> Result<Uuid> {
    let key = task.key.as_str();
    let priority = CommandPriority::High;
    match key {
        "diagnostic" => diagnostic::enqueue(c, priority, at).await,
        "releases" => checks
            .as_ref()
            .ok_or_else(conflict)?
            .reserve(c, true, at)
            .await?
            .ok_or_else(conflict),
        "lists" => sync::Engine::cycle_in(c, at)
            .await
            .map_err(|e| Error(e.status, e.code)),
        "backup" => Ok(backup::enqueue(c, "manual", at).await?.id),
        "collections" => Ok(collection_refresh::enqueue(c, "manual", at, None).await?.id),
        "health" => {
            use health::{HealthAdmission::*, HealthCommandInput, HealthScope};
            let input = HealthCommandInput {
                scope: HealthScope::All,
                priority,
            };
            match health::manual(c, input, at).await? {
                Queued { command_id, .. } | CoalescedQueued { command_id, .. } => Ok(command_id),
                Pending { .. } => Err(conflict()),
            }
        }
        "metadata-tv" | "metadata-movies" => {
            Ok(
                metadata::begin_pass(c, domain(task.media_type.ok_or_else(bad)?), at)
                    .await?
                    .0,
            )
        }
        _ if housekeeping::is_task(key) => housekeeping::enqueue(c, key, at).await,
        _ if key.starts_with("scene-") => {
            if let Some(series) = key.strip_prefix("scene-")
                && c.execute(
                    "UPDATE scene_refresh_schedules SET next_run_at=?
                     WHERE series_id=? AND tvdb_id IS NOT NULL AND running=0",
                    params![at, series],
                )
                .await?
                    != 1
            {
                return Err(conflict());
            }
            let id = Uuid::new_v4();
            c.execute("INSERT INTO system_task_passes(id,task,status,created_at,next_run_at) VALUES(?,?,'queued',?,?)",
                params![id.to_string(),key,at,task.next_run_at]).await?;
            Ok(id)
        }
        _ if key.starts_with("recycle-") => Ok(recycle_cleanup::enqueue(
            c,
            task.media_type.ok_or_else(bad)?,
            priority,
            "manual",
            at,
        )
        .await?
        .id),
        _ if key.starts_with("list-") => {
            let (run, _) = sync::Engine::enqueue_in(c, key[5..].to_string(), "manual")
                .await
                .map_err(|e| Error(e.status, e.code))?;
            Ok(run.id)
        }
        _ if key.starts_with("downloads-") => {
            let media_type = task.media_type.ok_or_else(bad)?;
            let provider_id = Uuid::parse_str(
                key.strip_prefix(&format!("downloads-{}-", domain(media_type)))
                    .ok_or_else(bad)?,
            )
            .map_err(|_| bad())?;
            let target = RefreshTarget {
                provider_id,
                media_type,
            };
            let current = read_schedule(c, target).await?.ok_or_else(missing)?;
            let input = CommandInput {
                name: CommandInputName::RefreshDownloads,
                target,
                provider_revision: current.provider_revision,
                priority,
            };
            Ok(enqueue(c, input, at).await?.id)
        }
        _ if key.starts_with("rss-") => {
            let sql = format!(
                "SELECT {} FROM rss_schedules WHERE id=? AND enabled=1",
                rss::SCHEDULE_COLUMNS
            );
            let row = c
                .query(&sql, [&key[4..]])
                .await?
                .next()
                .await?
                .ok_or_else(missing)?;
            let schedule = rss::schedule_row(row)?;
            Ok(rss::enqueue_target(c, schedule.target, priority, at)
                .await?
                .id)
        }
        _ => Err(missing()),
    }
}

pub(super) async fn cancel(c: &Connection, key: &str, id: Uuid, at: i64) -> Result<()> {
    match key {
        "diagnostic" => diagnostic::cancel(c, id, at).await?,
        _ if housekeeping::is_task(key) => housekeeping::cancel(c, key, id, at).await?,
        "health" => {
            health::cancel(c, id, at).await?;
        }
        "metadata-tv" | "metadata-movies" => {
            let _ = metadata::cancel_pass_in_transaction(c, id).await?;
        }
        _ if key.starts_with("downloads-") => {
            let _ = cancel_in_transaction(c, id).await?;
        }
        _ if key.starts_with("rss-") => {
            let _ = rss::cancel_in_transaction(c, id).await?;
        }
        _ if key.starts_with("recycle-") => {
            let _ = recycle_cleanup::cancel_in_transaction(c, id).await?;
        }
        _ => {
            let table = match key {
                "backup" => "backup_commands",
                "collections" => "collection_refresh_commands",
                _ if key.starts_with("scene-") => {
                    // Undo only the manual advance. Preserve the worker's natural deadline.
                    c.execute("UPDATE scene_refresh_schedules SET next_run_at=(SELECT next_run_at FROM system_task_passes WHERE id=?)
                        WHERE series_id=? AND running=0",params![id.to_string(),&key[6..]]).await?;
                    "system_task_passes"
                }
                _ => return Err(conflict()),
            };
            if c.execute(&format!("UPDATE {table} SET status='cancelled',completed_at=? WHERE id=? AND status='queued'"),
                params![at,id.to_string()]).await?!=1{return Err(conflict())}
        }
    }
    Ok(())
}
