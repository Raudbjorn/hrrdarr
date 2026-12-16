//! Single-target refresh commands backed by the shared durable metadata queue.
use super::*;
use crate::commands::{
    self, CommandPriority, CommandStatus,
    metadata::{self, MetadataCommand, MetadataRefreshTarget as Target},
};
use crate::v3::ids::{self, Resource};
use axum::http::{HeaderName, header::LOCATION};
use libsql::{Connection, TransactionBehavior, params};

fn failure(e: commands::Error) -> Failure {
    Failure(e.0)
}
fn timestamp(seconds: i64) -> Result<String> {
    chrono::DateTime::from_timestamp(seconds, 0)
        .map(|d| d.to_rfc3339_opts(chrono::SecondsFormat::Secs, true))
        .ok_or_else(unavailable)
}
fn resource(id: i32, command: &MetadataCommand) -> Result<Value> {
    let (name, label, body) = match command.target {
        Target::Tv { series_id } => (
            "RefreshSeries",
            "Refresh Series",
            json!({"name":"RefreshSeries","seriesIds":[wire_id(series_id)?]}),
        ),
        Target::Movies { movie_id } => (
            "RefreshMovie",
            "Refresh Movie",
            json!({"name":"RefreshMovie","movieIds":[wire_id(movie_id)?]}),
        ),
    };
    let (status, result) = match command.status {
        CommandStatus::Queued | CommandStatus::RetryWait => ("queued", "unknown"),
        CommandStatus::Running => ("started", "unknown"),
        CommandStatus::Succeeded => ("completed", "successful"),
        CommandStatus::Failed => ("failed", "unsuccessful"),
        CommandStatus::Cancelled => ("cancelled", "unknown"),
    };
    let mut row = json!({"id":id,"name":name,"commandName":label,"body":body,"status":status,"result":result,"priority":command.priority,"queued":timestamp(command.created_at)?});
    if let Some(start) = command.started_at {
        row["started"] = json!(timestamp(start)?);
    }
    if let Some(end) = command.completed_at {
        row["ended"] = json!(timestamp(end)?);
    }
    if let Some(error) = &command.error_code {
        row["message"] = json!(error);
    }
    Ok(row)
}
pub(in crate::v3) async fn start(
    State(app): State<Application>,
    raw: RawQuery,
    input: Body,
) -> Result<(StatusCode, [(HeaderName, String); 1], Json<Value>)> {
    Selectors::new(raw)?.finish()?;
    let mut fields = body(input)?;
    // Both pinned controllers choose priority by command type. A client
    // cannot promote a refresh by replaying another resource's priority.
    if let Some(value) = fields.remove("priority")
        && !matches!(value.as_str(), Some("normal" | "high" | "low"))
    {
        return Err(invalid());
    }
    let (name, key) = if app.is_tv() {
        ("RefreshSeries", "seriesIds")
    } else {
        ("RefreshMovie", "movieIds")
    };
    if !fields
        .remove("name")
        .and_then(|v| v.as_str().map(|s| s.eq_ignore_ascii_case(name)))
        .unwrap_or(false)
    {
        return Err(invalid());
    }
    // The V3 resource echoes its target in a nested body. Accept the same
    // shape for resubmission, but never combine two sets of selectors.
    if let Some(nested) = fields.remove("body") {
        if !fields.is_empty() {
            return Err(invalid());
        }
        let Value::Object(mut body) = nested else {
            return Err(invalid());
        };
        if let Some(inner) = body.remove("name")
            && !inner.as_str().is_some_and(|v| v.eq_ignore_ascii_case(name))
        {
            return Err(invalid());
        }
        fields = body;
    }
    let id = if app.is_tv() && fields.contains_key("seriesId") {
        id_field(fields.remove("seriesId").ok_or_else(invalid)?)?
    } else {
        let selected = id_list(fields.remove(key).ok_or_else(invalid)?)?;
        let [id] = selected.as_slice() else {
            return Err(invalid());
        };
        *id
    };
    if !fields.is_empty() {
        return Err(invalid());
    }
    let target = if app.is_tv() {
        Target::Tv { series_id: id }
    } else {
        Target::Movies { movie_id: id }
    };
    let c = commands::connection(&app.db).await.map_err(failure)?;
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await?;
    let cmd = metadata::enqueue(
        &tx,
        target,
        CommandPriority::Normal,
        commands::now().map_err(failure)?,
    )
    .await
    .map_err(failure)?;
    let keys = [ids::digest(&cmd.id)?];
    let assigned = ids::resolve_in(&tx, &app, Resource::Command, &keys).await?;
    let id = *assigned.first().ok_or_else(unavailable)?;
    let row = resource(id, &cmd)?;
    let location = format!("{}/api/v3/command/{id}", app.prefix());
    tx.commit().await?;
    Ok((StatusCode::CREATED, [(LOCATION, location)], Json(row)))
}

pub(in crate::v3) async fn list(State(app): State<Application>, raw: RawQuery) -> Result {
    Selectors::new(raw)?.finish()?;
    let c = commands::connection(&app.db).await.map_err(failure)?;
    let mut rows = metadata::scoped_commands(&c, app.media())
        .await
        .map_err(failure)?;
    // V3 lists active work first, then orders each status by priority.
    // Keep native newest-first history for entries tied on both fields.
    rows.sort_by_key(|cmd| {
        let group = match cmd.status {
            CommandStatus::Running => 0,
            CommandStatus::Queued | CommandStatus::RetryWait => 1,
            CommandStatus::Succeeded => 2,
            CommandStatus::Failed => 3,
            CommandStatus::Cancelled => 4,
        };
        (group, std::cmp::Reverse(cmd.priority.number()))
    });
    // Native history is already bounded. Respect the wire allocator's
    // smaller batch limit without dropping older commands from the list.
    let mut items = Vec::with_capacity(rows.len());
    for batch in rows.chunks(1000) {
        let keys = batch
            .iter()
            .map(|cmd| ids::digest(&cmd.id))
            .collect::<Result<Vec<_>>>()?;
        let assigned = ids::resolve(&app, Resource::Command, &keys).await?;
        for (cmd, id) in batch.iter().zip(assigned) {
            items.push(resource(id, cmd)?);
        }
    }
    Ok(Json(Value::Array(items)))
}

async fn lookup(tx: &Connection, app: &Application, id: i32) -> Result<MetadataCommand> {
    // Only compare identities in this application's bounded native command
    // history. A deleted command's retained mapping must never be reused.
    let hash = tx
        .query(
            "SELECT identity_hash FROM v3_wire_ids
         WHERE media_type=? AND resource='command' AND id=?",
            params![app.media(), i64::from(id)],
        )
        .await?
        .next()
        .await?
        .ok_or_else(missing)?
        .get::<String>(0)?;
    for cmd in metadata::scoped_commands(tx, app.media())
        .await
        .map_err(failure)?
    {
        if ids::digest(&cmd.id)? == hash {
            return Ok(cmd);
        }
    }
    Err(missing())
}

pub(in crate::v3) async fn one(
    State(app): State<Application>,
    Path(key): Path<String>,
    raw: RawQuery,
) -> Result {
    Selectors::new(raw)?.finish()?;
    let id = positive(&key)?;
    let c = commands::connection(&app.db).await.map_err(failure)?;
    let cmd = lookup(&c, &app, id).await?;
    Ok(Json(resource(id, &cmd)?))
}

pub(in crate::v3) async fn cancel(
    State(app): State<Application>,
    Path(key): Path<String>,
    raw: RawQuery,
) -> Result<StatusCode> {
    Selectors::new(raw)?.finish()?;
    let id = positive(&key)?;
    let c = commands::connection(&app.db).await.map_err(failure)?;
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await?;
    let cmd = lookup(&tx, &app, id).await?;
    let _cancelled = metadata::cancel_in(&tx, cmd.id).await.map_err(failure)?;
    tx.commit().await?;
    Ok(StatusCode::OK)
}
