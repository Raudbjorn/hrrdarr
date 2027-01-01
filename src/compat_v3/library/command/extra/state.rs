//! State projection and cancellation for the 10 expanded V3 command families.
use super::*;
use crate::{commands::compat::State, import};
use uuid::Uuid;

/// Append states for the expanded command families not owned by `commands::compat` onto `out`.
pub(in crate::v3::library::command) async fn append_states(
    c: &Connection,
    media: &str,
    wire: Option<i64>,
    out: &mut BTreeMap<i64, Vec<Option<State>>>,
) -> Result<()> {
    const SIMPLE: [(&str, &str); 6] = [
        ("recycle", "recycle_bin_cleanup_commands"),
        ("housekeeping", "system_task_passes"),
        ("scene", "system_task_passes"),
        ("quality_reset", "quality_reset_commands"),
        ("manual_import", "manual_import_commands"),
        ("series_file_delete", "series_file_delete_commands"),
    ];
    for (family, table) in SIMPLE {
        let mut rows = c
            .query(
                &format!(
                    "SELECT m.wire_id,r.status,r.started_at,r.completed_at
                     FROM v3_command_batch_members m JOIN v3_command_batches b ON b.wire_id=m.wire_id
                     LEFT JOIN {table} r ON r.id=m.command_id
                     WHERE m.family=?1 AND b.media_type=?2 AND (?3 IS NULL OR m.wire_id=?3)
                     ORDER BY m.wire_id,m.position"
                ),
                params![family, media, wire],
            )
            .await?;
        while let Some(row) = rows.next().await? {
            let state = match row.get::<Option<String>>(1)? {
                Some(status) => Some(State {
                    status: CommandStatus::parse(&status).map_err(failure)?,
                    started_at: row.get(2)?,
                    completed_at: row.get(3)?,
                }),
                None => None,
            };
            out.entry(row.get(0)?).or_default().push(state);
        }
    }
    // Immediate synchronous families (`log_clear`, `update_install`).
    let mut rows = c
        .query(
            "SELECT m.wire_id,b.created_at
             FROM v3_command_batch_members m JOIN v3_command_batches b ON b.wire_id=m.wire_id
             WHERE m.family IN ('log_clear','update_install') AND b.media_type=?1 AND (?2 IS NULL OR m.wire_id=?2)
             ORDER BY m.wire_id,m.position",
            params![media, wire],
        )
        .await?;
    while let Some(row) = rows.next().await? {
        let at: i64 = row.get(1)?;
        out.entry(row.get(0)?).or_default().push(Some(State {
            status: CommandStatus::Succeeded,
            started_at: Some(at),
            completed_at: Some(at),
        }));
    }
    drop(rows);
    // Folder move batches (`move` -> `library_moves`).
    let mut rows = c
        .query(
            "SELECT m.wire_id,m.command_id
             FROM v3_command_batch_members m JOIN v3_command_batches b ON b.wire_id=m.wire_id
             WHERE m.family='move' AND b.media_type=?1 AND (?2 IS NULL OR m.wire_id=?2)
             ORDER BY m.wire_id,m.position",
            params![media, wire],
        )
        .await?;
    let mut move_members = Vec::new();
    while let Some(row) = rows.next().await? {
        move_members.push((row.get::<i64>(0)?, row.get::<String>(1)?));
    }
    drop(rows);
    for (wire_id, batch_id) in move_members {
        let mut phase_rows = c
            .query(
                "SELECT phase,created_at FROM library_moves WHERE batch_id=? AND media_type=?",
                params![batch_id, media],
            )
            .await?;
        let mut phases = Vec::new();
        let mut created = None;
        while let Some(pr) = phase_rows.next().await? {
            phases.push(pr.get::<String>(0)?);
            created = Some(pr.get::<i64>(1)?);
        }
        drop(phase_rows);
        let state = if phases.is_empty() {
            None
        } else {
            let status = if phases.iter().any(|p| p == "moving")
                || (phases.iter().any(|p| p == "queued") && phases.iter().any(|p| p != "queued"))
            {
                CommandStatus::Running
            } else if phases.iter().any(|p| p == "queued") {
                CommandStatus::Queued
            } else if phases.iter().any(|p| p == "attention") {
                CommandStatus::Failed
            } else if phases.iter().any(|p| p == "cancelled") {
                CommandStatus::Cancelled
            } else {
                CommandStatus::Succeeded
            };
            let terminal = matches!(
                status,
                CommandStatus::Succeeded | CommandStatus::Failed | CommandStatus::Cancelled
            );
            Some(State {
                status,
                started_at: (!matches!(status, CommandStatus::Queued))
                    .then_some(created.unwrap_or(0)),
                completed_at: terminal.then_some(created.unwrap_or(0)),
            })
        };
        out.entry(wire_id).or_default().push(state);
    }
    Ok(())
}

/// Project a V3 `Test` command's backing `diagnostic_commands` row.
pub(in crate::v3::library::command) async fn load_diagnostic_state(
    c: &Connection,
    raw: &Value,
    out: &mut Vec<Option<State>>,
) -> Result<()> {
    let Some(id) = raw.get(0).and_then(Value::as_str) else {
        return Ok(());
    };
    let state = match c
        .query(
            "SELECT status,started_at,completed_at FROM diagnostic_commands WHERE id=?",
            [id],
        )
        .await?
        .next()
        .await?
    {
        Some(row) => Some(State {
            status: CommandStatus::parse(&row.get::<String>(0)?).map_err(failure)?,
            started_at: row.get(1)?,
            completed_at: row.get(2)?,
        }),
        None => None,
    };
    out.push(state);
    Ok(())
}

/// Cancel owned members of the 10 expanded command families inside an active transaction.
pub(in crate::v3::library::command) async fn cancel(
    tx: &Connection,
    app: &Application,
    wire: i64,
) -> Result<()> {
    let mut rows = tx
        .query(
            "SELECT family,command_id FROM v3_command_batch_members WHERE wire_id=? AND owned=1",
            [wire],
        )
        .await?;
    let mut members = Vec::new();
    while let Some(row) = rows.next().await? {
        members.push((row.get::<String>(0)?, row.get::<String>(1)?));
    }
    drop(rows);
    let at = commands::now().map_err(failure)?;
    for (family, id) in members {
        match family.as_str() {
            "recycle" => {
                tx.execute(
                    "UPDATE recycle_bin_cleanup_commands SET status='cancelled',completed_at=?,error_code=NULL
                     WHERE id=? AND status IN ('queued','retry_wait')",
                    params![at, id],
                )
                .await?;
            }
            "housekeeping" => {
                if let Some(row) = tx
                    .query(
                        "SELECT task FROM system_task_passes WHERE id=? AND completed_at IS NULL",
                        [id.as_str()],
                    )
                    .await?
                    .next()
                    .await?
                {
                    let task: String = row.get(0)?;
                    drop(row);
                    if let Ok(uuid) = Uuid::parse_str(&id) {
                        let _ = commands::housekeeping::cancel(tx, &task, uuid, at).await;
                    }
                }
            }
            "scene" => {
                if let Some(row) = tx
                    .query(
                        "SELECT task,next_run_at FROM system_task_passes WHERE id=? AND status='queued'",
                        [id.as_str()],
                    )
                    .await?
                    .next()
                    .await?
                {
                    let task: String = row.get(0)?;
                    let previous: Option<i64> = row.get(1)?;
                    drop(row);
                    if let Some(series_id) =
                        task.strip_prefix("scene-").and_then(|s| s.parse::<i64>().ok())
                    {
                        tx.execute(
                            "UPDATE scene_refresh_schedules SET next_run_at=? WHERE series_id=? AND running=0",
                            params![previous, series_id],
                        )
                        .await?;
                    }
                    tx.execute(
                        "UPDATE system_task_passes SET status='cancelled',completed_at=? WHERE id=? AND status='queued'",
                        params![at, id],
                    )
                    .await?;
                }
            }
            "quality_reset" => {
                tx.execute(
                    "UPDATE quality_reset_commands SET status='cancelled',completed_at=?,error_code=NULL
                     WHERE id=? AND status IN ('queued','retry_wait')",
                    params![at, id],
                )
                .await?;
            }
            "series_file_delete" => {
                tx.execute(
                    "UPDATE series_file_delete_commands SET status='cancelled',completed_at=?,error_code=NULL
                     WHERE id=? AND status IN ('queued','retry_wait')",
                    params![at, id],
                )
                .await?;
            }
            "move" => {
                tx.execute(
                    "UPDATE library_moves SET phase='cancelled' WHERE batch_id=? AND media_type=? AND phase='queued'",
                    params![id, app.media()],
                )
                .await?;
            }
            "manual_import" => {
                if let Some(row) = tx
                    .query(
                        "SELECT m.operation_id,j.phase,j.path_failure_code
                         FROM manual_import_commands m JOIN import_journal j ON j.operation_id=m.operation_id
                         WHERE m.id=? AND m.status IN ('queued','retry_wait')",
                        [id.as_str()],
                    )
                    .await?
                    .next()
                    .await?
                {
                    let op_id: String = row.get(0)?;
                    let phase: String = row.get(1)?;
                    let failure_marker: Option<String> = row.get(2)?;
                    drop(row);
                    if phase == "preview"
                        && failure_marker.is_none()
                        && !import::operation_active(&op_id).unwrap_or(true)
                    {
                        tx.execute(
                            "UPDATE manual_import_commands SET status='cancelled',completed_at=?,error_code=NULL
                             WHERE id=? AND status IN ('queued','retry_wait')",
                            params![at, id],
                        )
                        .await?;
                    }
                }
            }
            _ => {}
        }
    }
    if let Some(row) = tx
        .query(
            "SELECT body_json FROM v3_command_batches WHERE wire_id=? AND media_type=?",
            params![wire, app.media()],
        )
        .await?
        .next()
        .await?
    {
        let body: Value =
            serde_json::from_str(&row.get::<String>(0)?).map_err(|_| unavailable())?;
        drop(row);
        if let Some(entry) = body.get(DIAGNOSTIC_MEMBER_KEY)
            && entry.get(1).and_then(Value::as_i64) == Some(1)
            && let Some(id) = entry.get(0).and_then(Value::as_str)
        {
            tx.execute(
                "UPDATE diagnostic_commands SET status='cancelled',completed_at=?
                 WHERE id=? AND name='diagnostic' AND completed_at IS NULL",
                params![at, id],
            )
            .await?;
        }
    }
    Ok(())
}
