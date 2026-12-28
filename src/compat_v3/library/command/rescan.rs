//! Native rescans use one queue entry per library owner.
use super::*;
use crate::commands::rescan::{self as native, RescanCommand, RescanInput, RescanStatus};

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
) -> Result<(StatusCode, [(HeaderName, String); 1], Json<Value>)> {
    let field = if app.is_tv() { "seriesId" } else { "movieId" };
    let target = id_field(fields.remove(field).ok_or_else(invalid)?)?;
    if !fields.is_empty() {
        return Err(Failure::unknown("field", fields.keys()));
    }
    let c = commands::connection(&app.db).await.map_err(failure)?;
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await?;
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
    Ok((StatusCode::CREATED, [(LOCATION, location)], Json(row)))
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
