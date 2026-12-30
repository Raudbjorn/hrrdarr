//! Native rescans use one queue entry per library owner.
use super::*;
use crate::commands::{
    compat::State,
    rescan::{self as native, RescanCommand, RescanInput, RescanStatus},
};

pub(super) const BATCH_MEMBERS_KEY: &str = "__rescanMembers";

fn key(cmd: &RescanCommand) -> Result<String> {
    ids::digest(&("rescan", cmd.id))
}

fn status(cmd: &RescanCommand) -> CommandStatus {
    match cmd.status {
        RescanStatus::Queued => CommandStatus::Queued,
        RescanStatus::Running => CommandStatus::Running,
        RescanStatus::RetryWait => CommandStatus::RetryWait,
        RescanStatus::Succeeded | RescanStatus::Skipped => CommandStatus::Succeeded,
        RescanStatus::Failed => CommandStatus::Failed,
        RescanStatus::Cancelled => CommandStatus::Cancelled,
    }
}

pub(super) fn resource(id: i32, cmd: &RescanCommand) -> Result<Value> {
    let (name, label, field, target) = match (cmd.series_id, cmd.movie_id) {
        (Some(id), None) => ("RescanSeries", "Rescan Series", "seriesId", id),
        (None, Some(id)) => ("RescanMovie", "Rescan Movie", "movieId", id),
        _ => return Err(unavailable()),
    };
    let (state, result) = match cmd.status {
        // A missing or empty root completed the command without scanning any files.
        RescanStatus::Skipped => ("completed", "unknown"),
        _ => status_result(status(cmd)),
    };
    let mut row = json!({"id":id,"name":name,"commandName":label,
        "body":{"name":name,field:wire_id(target)?},"status":state,"result":result,
        "priority":cmd.priority,"queued":timestamp(cmd.created_at)?});
    progress(
        &mut row,
        cmd.started_at,
        cmd.completed_at,
        cmd.error_code.as_deref().or(cmd.skip_reason.as_deref()),
    )?;
    Ok(row)
}

pub(super) async fn start(
    app: &Application,
    mut fields: Fields,
) -> Result<axum::response::Response> {
    let (name, field) = if app.is_tv() {
        ("RescanSeries", "seriesId")
    } else {
        ("RescanMovie", "movieId")
    };
    let target = match fields.remove(field) {
        None | Some(Value::Null) => None,
        Some(value) => Some(id_field(value)?),
    };
    if !fields.is_empty() {
        return Err(Failure::unknown("field", fields.keys()));
    }
    let c = commands::connection(&app.db).await.map_err(failure)?;
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await?;
    if let Some(target) = target {
        let Json(batch) = native::enqueue(
            &tx,
            app.domain,
            RescanInput {
                target_id: Some(target),
                priority: CommandPriority::Normal,
            },
        )
        .await
        .map_err(failure)?;
        let [cmd] = batch.commands.as_slice() else {
            return Err(unavailable());
        };
        let assigned = ids::resolve_in(&tx, app, Resource::Command, &[key(cmd)?]).await?;
        let id = *assigned.first().ok_or_else(unavailable)?;
        let row = resource(id, cmd)?;
        let location = format!("{}/api/v3/command/{id}", app.prefix());
        tx.commit().await?;
        return Ok((StatusCode::CREATED, [(LOCATION, location)], Json(row)).into_response());
    }
    // Selector-less RescanSeries/RescanMovie rescans the whole library as one V3 batch.
    let newest: i64 = tx
        .query("SELECT coalesce(max(rowid),0) FROM rescan_commands", ())
        .await?
        .next()
        .await?
        .ok_or_else(unavailable)?
        .get(0)?;
    let Json(batch) = native::enqueue(
        &tx,
        app.domain,
        RescanInput {
            target_id: None,
            priority: CommandPriority::Normal,
        },
    )
    .await
    .map_err(failure)?;
    if batch.commands.is_empty() && !batch.busy_target_ids.is_empty() {
        tx.rollback().await?;
        return Err(Failure::because(
            StatusCode::CONFLICT,
            "rescan_target_busy",
            "Every title is already being rescanned",
            None,
        ));
    }
    let mut member_rows = Vec::with_capacity(batch.commands.len());
    for cmd in &batch.commands {
        let rowid: i64 = tx
            .query(
                "SELECT rowid FROM rescan_commands WHERE id=?",
                [cmd.id.to_string()],
            )
            .await?
            .next()
            .await?
            .ok_or_else(unavailable)?
            .get(0)?;
        member_rows.push(json!([rowid, i64::from(rowid > newest)]));
    }
    let mut body = Fields::new();
    body.insert("name".into(), json!(name));
    if !member_rows.is_empty() {
        body.insert(BATCH_MEMBERS_KEY.into(), Value::Array(member_rows));
    }
    let message = if batch.commands.is_empty() {
        Some("No titles in the library to rescan".into())
    } else if !batch.busy_target_ids.is_empty() {
        Some(format!(
            "Rescanning {} titles; skipped {} busy titles",
            batch.commands.len(),
            batch.busy_target_ids.len()
        ))
    } else {
        None
    };
    let response = batches::save_extra(
        &tx,
        app,
        body,
        extra::ExtraAdmission {
            members: vec![],
            message,
        },
    )
    .await?;
    tx.commit().await?;
    Ok(response)
}

pub(super) async fn load_batch_states(
    c: &Connection,
    app: &Application,
    raw: &Value,
    out: &mut Vec<Option<State>>,
) -> Result<()> {
    let Some(entries) = raw.as_array() else {
        return Ok(());
    };
    let mut rowids = Vec::with_capacity(entries.len());
    for entry in entries {
        if let Some(rowid) = entry.get(0).and_then(Value::as_i64) {
            rowids.push(rowid);
        }
    }
    if rowids.is_empty() {
        return Ok(());
    }
    let mut found = BTreeMap::new();
    for chunk in rowids.chunks(200) {
        let placeholders = vec!["?"; chunk.len()].join(",");
        let mut values = vec![Sql::Text(app.media().to_owned())];
        values.extend(chunk.iter().copied().map(Sql::Integer));
        let mut rows = c
            .query(
                &format!(
                    "SELECT rowid,status,started_at,completed_at FROM rescan_commands
                     WHERE media_type=? AND rowid IN ({placeholders})"
                ),
                values,
            )
            .await?;
        while let Some(row) = rows.next().await? {
            let rid: i64 = row.get(0)?;
            let status_raw: String = row.get(1)?;
            let status = if status_raw == "skipped" {
                CommandStatus::Succeeded
            } else {
                CommandStatus::parse(&status_raw).map_err(failure)?
            };
            found.insert(
                rid,
                State {
                    status,
                    started_at: row.get(2)?,
                    completed_at: row.get(3)?,
                },
            );
        }
    }
    for rid in rowids {
        out.push(found.get(&rid).copied());
    }
    Ok(())
}

pub(super) async fn cancel_batch(tx: &Connection, app: &Application, wire: i64) -> Result<()> {
    let Some(row) = tx
        .query(
            "SELECT body_json FROM v3_command_batches WHERE wire_id=? AND media_type=?",
            params![wire, app.media()],
        )
        .await?
        .next()
        .await?
    else {
        return Ok(());
    };
    let body: Value = serde_json::from_str(&row.get::<String>(0)?).map_err(|_| unavailable())?;
    drop(row);
    let Some(entries) = body.get(BATCH_MEMBERS_KEY).and_then(Value::as_array) else {
        return Ok(());
    };
    let at = commands::now().map_err(failure)?;
    for entry in entries {
        let Some(rowid) = entry.get(0).and_then(Value::as_i64) else {
            continue;
        };
        let owned = entry.get(1).and_then(Value::as_i64) == Some(1);
        if !owned {
            continue;
        }
        tx.execute(
            "UPDATE rescan_commands SET status='cancelled',completed_at=?,error_code=NULL
             WHERE rowid=? AND media_type=? AND status IN ('queued','retry_wait')",
            params![at, rowid, app.media()],
        )
        .await?;
    }
    Ok(())
}

pub(super) async fn append(
    c: &Connection,
    app: &Application,
    out: &mut Vec<(CommandStatus, CommandPriority, i64, Value)>,
) -> Result<()> {
    let commands = native::scoped_commands(c, app.domain)
        .await
        .map_err(failure)?;
    for batch in commands.chunks(1000) {
        let keys = batch.iter().map(key).collect::<Result<Vec<_>>>()?;
        let assigned = ids::resolve(app, Resource::Command, &keys).await?;
        for (cmd, id) in batch.iter().zip(assigned) {
            out.push((
                status(cmd),
                cmd.priority,
                cmd.created_at,
                resource(id, cmd)?,
            ));
        }
    }
    Ok(())
}

pub(super) async fn lookup(
    c: &Connection,
    app: &Application,
    id: i32,
) -> Result<Option<RescanCommand>> {
    let hash = c.query(
        "SELECT identity_hash FROM v3_wire_ids WHERE media_type=? AND resource='command' AND id=?",
        params![app.media(), i64::from(id)],
    ).await?.next().await?.ok_or_else(missing)?.get::<String>(0)?;
    for cmd in native::scoped_commands(c, app.domain)
        .await
        .map_err(failure)?
    {
        if key(&cmd)? == hash {
            return Ok(Some(cmd));
        }
    }
    Ok(None)
}

pub(super) async fn cancel(tx: &Connection, app: &Application, cmd: &RescanCommand) -> Result<()> {
    let _ = native::cancel_in(tx, cmd.id, app.domain)
        .await
        .map_err(failure)?;
    Ok(())
}
