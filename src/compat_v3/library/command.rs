//! Native command families share a domain-scoped V3 command namespace.
mod batch;
mod batches;
mod extra;
mod rescan;
mod search;
use super::*;
use crate::commands::{
    self, CommandPriority, CommandStatus,
    metadata::{self, MetadataCommand, MetadataRefreshTarget as Target},
};
use crate::v3::ids::{self, Resource};
use axum::http::header::LOCATION;
use libsql::{Connection, TransactionBehavior, params};

/// Native command errors carry only a code; the frequent refusals get a sentence people can use.
fn failure(e: commands::Error) -> Failure {
    let message = match e.1 {
        "search_source_unavailable" => {
            "No enabled indexer with a matching download client can search this title"
        }
        "search_source_outage" => {
            "The indexers or download clients for this title are not available now; try again later"
        }
        "search_target_not_found" | "rename_target_not_found" => {
            "One of the titles is not in the library"
        }
        "command_history_full" => "Too many commands are waiting; try again later",
        _ => return Failure::native(e),
    };
    Failure::because(e.0, e.1, message, None)
}
fn timestamp(seconds: i64) -> Result<String> {
    chrono::DateTime::from_timestamp(seconds, 0)
        .map(|d| d.to_rfc3339_opts(chrono::SecondsFormat::Secs, true))
        .ok_or_else(unavailable)
}
fn status_result(status: CommandStatus) -> (&'static str, &'static str) {
    match status {
        CommandStatus::Queued | CommandStatus::RetryWait => ("queued", "unknown"),
        CommandStatus::Running => ("started", "unknown"),
        CommandStatus::Succeeded => ("completed", "successful"),
        CommandStatus::Failed => ("failed", "unsuccessful"),
        CommandStatus::Cancelled => ("cancelled", "unknown"),
    }
}

fn progress(
    row: &mut Value,
    started: Option<i64>,
    ended: Option<i64>,
    error: Option<&str>,
) -> Result<()> {
    if let Some(start) = started {
        row["started"] = json!(timestamp(start)?);
    }
    if let Some(end) = ended {
        row["ended"] = json!(timestamp(end)?);
    }
    if let Some(error) = error {
        row["message"] = json!(error);
    }
    row["trigger"] = json!("manual");
    row["stateChangeTime"] = ended
        .or(started)
        .and_then(|t| timestamp(t).ok())
        .map(Value::String)
        .unwrap_or(Value::Null);
    row["duration"] = match (started, ended) {
        (Some(start), Some(end)) if end >= start => {
            let secs = end - start;
            json!(format!(
                "{:02}:{:02}:{:02}",
                secs / 3600,
                (secs % 3600) / 60,
                secs % 60
            ))
        }
        _ => Value::Null,
    };
    Ok(())
}

fn refresh_fields(app: &Application) -> (&'static str, &'static str, &'static str) {
    if app.is_tv() {
        ("RefreshSeries", "Refresh Series", "seriesIds")
    } else {
        ("RefreshMovie", "Refresh Movie", "movieIds")
    }
}

fn refresh(
    app: &Application,
    id: i32,
    owners: &[i32],
    state: CommandStatus,
    priority: CommandPriority,
    created: i64,
) -> Result<Value> {
    let (name, label, key) = refresh_fields(app);
    let (status, result) = status_result(state);
    Ok(
        json!({"id":id,"name":name,"commandName":label,"body":{"name":name,key:owners},
        "status":status,"result":result,"priority":priority,"queued":timestamp(created)?}),
    )
}

fn resource(app: &Application, id: i32, command: &MetadataCommand) -> Result<Value> {
    let target = match command.target {
        Target::Tv { series_id } => series_id,
        Target::Movies { movie_id } => movie_id,
    };
    let mut row = refresh(
        app,
        id,
        &[wire_id(target)?],
        command.status,
        command.priority,
        command.created_at,
    )?;
    progress(
        &mut row,
        command.started_at,
        command.completed_at,
        command.error_code.as_deref(),
    )?;
    Ok(row)
}

pub(in crate::v3) async fn start(
    State(app): State<Application>,
    raw: RawQuery,
    client: Option<axum::Extension<crate::providers::RefreshClient>>,
    checker: Option<axum::Extension<Arc<crate::diagnostics::releases::Checker>>>,
    operator: Option<axum::Extension<crate::host::credentials::OperatorKeyReset>>,
    control: Option<axum::Extension<crate::lifecycle::Control>>,
    headers: axum::http::HeaderMap,
    input: Body,
) -> Result<axum::response::Response> {
    Selectors::new(raw)?.finish()?;
    let mut fields = body(input)?;
    fields.remove("sendUpdatesToClient");
    // Both pinned controllers choose priority by command type. A client
    // cannot promote a refresh by replaying another resource's priority.
    if let Some(value) = fields.remove("priority")
        && !matches!(value.as_str(), Some("normal" | "high" | "low"))
    {
        return Err(invalid());
    }
    let Value::String(name) = fields.remove("name").ok_or_else(invalid)? else {
        return Err(invalid());
    };
    // The V3 resource echoes its target in a nested body. Accept the same
    // shape for resubmission, but never combine two sets of selectors.
    if let Some(nested) = fields.remove("body") {
        if !fields.is_empty() {
            return Err(Failure::unknown("field", fields.keys()));
        }
        let Value::Object(mut body) = nested else {
            return Err(invalid());
        };
        if let Some(inner) = body.remove("name")
            && !inner
                .as_str()
                .is_some_and(|v| v.eq_ignore_ascii_case(&name))
        {
            return Err(invalid());
        }
        body.remove("sendUpdatesToClient");
        fields = body;
    }
    if name.eq_ignore_ascii_case(RESET_API_KEY) {
        return reset_api_key(&app, operator, &headers, &fields).await;
    }
    if app.is_tv() {
        let season = name.eq_ignore_ascii_case("SeasonSearch");
        if season || name.eq_ignore_ascii_case("SeriesSearch") {
            return search::start(&app, fields, season, client).await;
        }
    }
    // An archive holds both libraries and the administrator's password hash, and manual archives
    // are never pruned. Like the other backup writes, an application key alone is not enough.
    if name.eq_ignore_ascii_case("Backup") && operator.is_none() {
        return Err(Failure::because(
            StatusCode::FORBIDDEN,
            "operator_required",
            "Only the signed-in administrator can start a backup",
            Some("name"),
        ));
    }
    if let Some(response) = batches::start(
        &app,
        &name,
        fields.clone(),
        client,
        checker.clone(),
        operator.is_some(),
    )
    .await
    {
        return response;
    }
    if let Some(response) =
        extra::start(&app, &name, fields.clone(), operator, control, checker).await
    {
        return response;
    }
    if name.eq_ignore_ascii_case(if app.is_tv() {
        "RescanSeries"
    } else {
        "RescanMovie"
    }) {
        return rescan::start(&app, fields).await;
    }
    let (expected, _, key) = refresh_fields(&app);
    if !name.eq_ignore_ascii_case(expected) {
        let name: String = name.chars().filter(|c| !c.is_control()).take(64).collect();
        return Err(Failure::because(
            StatusCode::BAD_REQUEST,
            "unsupported_command",
            format!("Unsupported command '{name}'"),
            Some("name"),
        ));
    }
    // Without a title, or with an empty/null list or null seriesId, both applications refresh the whole library.
    let single_absent = !app.is_tv() || fields.get("seriesId").is_none_or(Value::is_null);
    let everything = single_absent
        && fields
            .get(key)
            .is_none_or(|ids| ids.is_null() || ids.as_array().is_some_and(Vec::is_empty));
    if everything {
        if app.is_tv() {
            fields.remove("seriesId");
        }
        fields.remove(key);
        if !fields.is_empty() {
            return Err(Failure::unknown("field", fields.keys()));
        }
        let c = commands::connection(&app.db).await.map_err(failure)?;
        let tx = c
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .await?;
        let admission = commands::compat::refresh_all(&tx, app.domain)
            .await
            .map_err(failure)?;
        let body = Fields::from_iter([("name".to_owned(), json!(expected))]);
        let response = batches::save(&tx, &app, body, admission).await?;
        tx.commit().await?;
        return Ok(response);
    }
    let owners = if app.is_tv() && fields.contains_key("seriesId") {
        vec![id_field(fields.remove("seriesId").ok_or_else(invalid)?)?]
    } else {
        id_list(fields.remove(key).ok_or_else(invalid)?)?
    };
    if !fields.is_empty()
        || owners.is_empty()
        || owners.iter().collect::<BTreeSet<_>>().len() != owners.len()
    {
        return Err(invalid());
    }
    let c = commands::connection(&app.db).await.map_err(failure)?;
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await?;
    let (id, row) = batch::admit(&tx, &app, &owners).await?;
    let location = format!("{}/api/v3/command/{id}", app.prefix());
    tx.commit().await?;
    Ok((StatusCode::CREATED, [(LOCATION, location)], Json(row)).into_response())
}

const RESET_API_KEY: &str = "ResetApiKey";

/// Both pinned servers replace the application key and show it again in their host settings.
/// hrrdarr keeps only a digest, so the new key is returned once in the completed command's body
/// and the command is not kept: the caller's old key stops working at once. Only the operator,
/// signed in alongside this application's key, may reset it.
async fn reset_api_key(
    app: &Application,
    operator: Option<axum::Extension<crate::host::credentials::OperatorKeyReset>>,
    headers: &axum::http::HeaderMap,
    fields: &Fields,
) -> Result<axum::response::Response> {
    if !fields.is_empty() {
        return Err(Failure::unknown("field", fields.keys()));
    }
    let axum::Extension(operator) = operator.ok_or(Failure::new(StatusCode::FORBIDDEN))?;
    // Prepare everything that can fail before the key changes: a reply that fails after the
    // replacement would leave the caller with neither the old key nor the new one.
    let now = timestamp(commands::now().map_err(failure)?)?;
    let attempt = uuid::Uuid::new_v4();
    let id = ids::resolve(
        app,
        Resource::Command,
        &[ids::digest(&("auth/reset-api-key", attempt))?],
    )
    .await?
    .into_iter()
    .next()
    .ok_or_else(unavailable)?;
    let (_, key) = operator.reset(headers).await.map_err(Failure::native)?;
    let row = json!({"id":id,"name":RESET_API_KEY,"commandName":"Reset API Key",
        "body":{"name":RESET_API_KEY,"apiKey":key},"status":"completed","result":"successful",
        "priority":"normal","queued":now,"started":now,"ended":now});
    Ok((StatusCode::CREATED, Json(row)).into_response())
}

pub(in crate::v3) async fn list(State(app): State<Application>, raw: RawQuery) -> Result {
    Selectors::new(raw)?.finish()?;
    let c = commands::connection(&app.db).await.map_err(failure)?;
    let rows = metadata::scoped_commands(&c, app.media())
        .await
        .map_err(failure)?;
    // The active and recent history window exceeds the wire allocator's batch limit.
    let mut items = Vec::with_capacity(rows.len());
    for batch in rows.chunks(1000) {
        let keys = batch
            .iter()
            .map(|cmd| ids::digest(&cmd.id))
            .collect::<Result<Vec<_>>>()?;
        let assigned = ids::resolve(&app, Resource::Command, &keys).await?;
        for (cmd, id) in batch.iter().zip(assigned) {
            items.push((
                cmd.status,
                cmd.priority,
                cmd.created_at,
                resource(&app, id, cmd)?,
            ));
        }
    }
    for group in batch::read(&c, &app, None).await? {
        items.push((
            group.status,
            CommandPriority::Normal,
            group.created,
            group.resource(&app)?,
        ));
    }
    for group in batches::read(&c, &app, None).await? {
        items.push((
            group.status(),
            CommandPriority::Normal,
            group.created,
            group.resource(&app)?,
        ));
    }
    rescan::append(&c, &app, &mut items).await?;
    search::append(&c, &app, &mut items).await?;
    // Order all command families together, with active work first.
    items.sort_by_key(|(status, priority, created, _)| {
        let group = match status {
            CommandStatus::Running => 0,
            CommandStatus::Queued | CommandStatus::RetryWait => 1,
            CommandStatus::Succeeded => 2,
            CommandStatus::Failed => 3,
            CommandStatus::Cancelled => 4,
        };
        (
            group,
            std::cmp::Reverse(priority.number()),
            std::cmp::Reverse(*created),
        )
    });
    Ok(Json(Value::Array(
        items.into_iter().map(|(_, _, _, row)| row).collect(),
    )))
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
    if let Some(group) = batch::read(&c, &app, Some(id)).await?.pop() {
        return Ok(Json(group.resource(&app)?));
    }
    if let Some(group) = batches::read(&c, &app, Some(id)).await?.pop() {
        return Ok(Json(group.resource(&app)?));
    }
    if let Some(cmd) = rescan::lookup(&c, &app, id).await? {
        return Ok(Json(rescan::resource(id, &cmd)?));
    }
    if let Some(group) = search::lookup(&c, &app, id).await? {
        return Ok(Json(search::resource(id, &group)?));
    }
    let cmd = lookup(&c, &app, id).await?;
    Ok(Json(resource(&app, id, &cmd)?))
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
    if batch::read(&tx, &app, Some(id)).await?.pop().is_some() {
        tx.execute(
            "UPDATE metadata_refresh_commands SET status='cancelled',completed_at=?,error_code=NULL
             WHERE completed_at IS NULL AND media_type=? AND id IN
               (SELECT command_id FROM v3_refresh_members WHERE wire_id=?)",
            params![commands::now().map_err(failure)?, app.media(), id],
        )
        .await?;
    } else if batches::read(&tx, &app, Some(id)).await?.pop().is_some() {
        commands::compat::cancel(&tx, i64::from(id))
            .await
            .map_err(failure)?;
        extra::cancel(&tx, &app, i64::from(id)).await?;
        rescan::cancel_batch(&tx, &app, i64::from(id)).await?;
    } else if let Some(cmd) = rescan::lookup(&tx, &app, id).await? {
        rescan::cancel(&tx, &app, &cmd).await?;
    } else if let Some(group) = search::lookup(&tx, &app, id).await? {
        commands::search::groups::cancel_in(&tx, group.id)
            .await
            .map_err(failure)?;
    } else {
        let cmd = lookup(&tx, &app, id).await?;
        let _cancelled = metadata::cancel_in(&tx, cmd.id).await.map_err(failure)?;
    }
    tx.commit().await?;
    Ok(StatusCode::OK)
}
