//! Only metadata goes to the native transactional writer (plus `scene_name` in the same
//! transaction). File selection always uses the application domain and never a client-supplied path.
use super::*;

struct ParsedPatch {
    native: Value,
    scene_name: Option<Option<String>>,
}

fn parse_scene_name(value: Value) -> Result<Option<String>> {
    match value {
        Value::Null => Ok(None),
        Value::String(s) if s.is_empty() => Ok(None),
        Value::String(s) if s.len() <= 4096 && !s.contains('\0') && !s.trim().is_empty() => {
            Ok(Some(s))
        }
        _ => Err(invalid()),
    }
}

fn patch(app: &Application, mut fields: Fields, current: Option<&Value>) -> Result<ParsedPatch> {
    let mut update = json!({});
    let scene_name = match fields.remove("sceneName") {
        None => None,
        Some(raw) => Some(parse_scene_name(raw)?),
    };
    if let Some(group) = fields.remove("releaseGroup") {
        update["release_group"] = group;
    }
    if !app.is_tv()
        && let Some(edition) = fields.remove("edition")
    {
        update["edition"] = edition;
    }
    if let Some(languages) = fields.remove("languages") {
        update["languages"] = match languages {
            Value::Null => Value::Null,
            Value::Array(items) => Value::Array(
                items
                    .into_iter()
                    .map(|v| v.get("id").cloned().ok_or_else(invalid))
                    .collect::<Result<Vec<_>>>()?,
            ),
            _ => return Err(invalid()),
        };
    }
    if let Some(model) = fields.remove("quality") {
        update["quality"] = if model.is_null() {
            Value::Null
        } else {
            let id = model.pointer("/quality/id").ok_or_else(invalid)?;
            let revision = match model.get("revision") {
                None | Some(Value::Null) => Value::Null,
                Some(r) => {
                    json!({"version":r["version"],"real":r["real"],"is_repack":r["isRepack"]})
                }
            };
            json!({"quality_id":id,"revision":revision})
        };
    }
    // Permit the exact immutable projection from GET, refuse changed or
    // unknown fields instead of acknowledging an unsupported rename.
    if fields
        .iter()
        .any(|(key, v)| current.and_then(|row| row.get(key)) != Some(v))
    {
        return Err(invalid());
    }
    Ok(ParsedPatch {
        native: update,
        scene_name,
    })
}

async fn write_scene_names(
    tx: &Connection,
    app: &Application,
    updates: &[(i64, Option<String>)],
) -> Result<()> {
    if updates.is_empty() {
        return Ok(());
    }
    let target = if app.is_tv() {
        "episode_file_id"
    } else {
        "movie_file_id"
    };
    for (id, scene) in updates {
        tx.execute(
            &format!(
                "INSERT INTO file_metadata(media_type,{target}) VALUES(?,?) ON CONFLICT({target}) DO NOTHING"
            ),
            libsql::params![app.media(), *id],
        )
        .await?;
        tx.execute(
            &format!("UPDATE file_metadata SET scene_name=? WHERE {target}=? AND media_type=?"),
            libsql::params![scene.as_deref(), *id, app.media()],
        )
        .await?;
    }
    Ok(())
}

async fn apply_batch(
    tx: libsql::Transaction,
    app: &Application,
    changes: Vec<(i64, ParsedPatch)>,
) -> Result<()> {
    let mut native_changes = Vec::new();
    let mut scene_changes = Vec::new();
    for (id, item) in changes {
        let has_native = item.native.as_object().is_some_and(|o| !o.is_empty());
        if let Some(scene) = item.scene_name {
            scene_changes.push((id, scene));
        }
        if has_native {
            native_changes.push((id, item.native));
        } else if scene_changes.last().map(|(s_id, _)| *s_id) != Some(id) {
            // Preserve native empty-patch rejection when a row supplies neither native nor sceneName edits.
            native_changes.push((id, item.native));
        }
    }
    write_scene_names(&tx, app, &scene_changes).await?;
    if native_changes.is_empty() {
        tx.commit().await?;
        return Ok(());
    }
    let domain = files::domain(app.media()).map_err(|_| unavailable())?;
    files::persist_in(tx, domain, native_changes)
        .await
        .map_err(Failure::native)?;
    Ok(())
}

async fn resources(app: &Application, rows: Vec<Fields>) -> Result<()> {
    if rows.is_empty() || rows.len() > MAX_SELECTORS {
        return Err(invalid());
    }
    let ids = rows
        .iter()
        .map(|v| id_field(v.get("id").cloned().ok_or_else(invalid)?))
        .collect::<Result<Vec<_>>>()?;
    if ids.iter().collect::<BTreeSet<_>>().len() != ids.len() {
        return Err(invalid());
    }
    let c = app.db.connect().await?;
    // File IDs and their owners must remain the ones observed when checking
    // the caller's immutable fields, including in a multi-file request.
    let tx = c
        .transaction_with_behavior(libsql::TransactionBehavior::Immediate)
        .await?;
    let records = file_records(&tx, app, select("f.id", ids.clone())).await?;
    let mut changes = Vec::with_capacity(rows.len());
    for (id, row) in ids.into_iter().zip(rows) {
        let current = records.iter().find(|f| f["id"] == id).ok_or_else(missing)?;
        changes.push((id, patch(app, row, Some(current))?));
    }
    apply_batch(tx, app, changes).await
}

pub(super) async fn one(
    State(app): State<Application>,
    Path(raw): Path<String>,
    query: RawQuery,
    input: Body,
) -> Result {
    Selectors::new(query)?.finish()?;
    let id = positive(&raw)?;
    let mut row = body(input)?;
    if row
        .insert("id".into(), json!(id))
        .is_some_and(|value| value != id)
    {
        return Err(invalid());
    }
    resources(&app, vec![row]).await?;
    file(State(app), Some(Path(raw)), RawQuery(None)).await
}

pub(super) async fn bulk(
    State(app): State<Application>,
    query: RawQuery,
    input: std::result::Result<Json<Vec<Fields>>, axum::extract::rejection::JsonRejection>,
) -> Result {
    Selectors::new(query)?.finish()?;
    let Json(rows) = input.map_err(Failure::json)?;
    resources(&app, rows).await?;
    Ok(Json(Value::Null))
}

pub(super) async fn editor(State(app): State<Application>, query: RawQuery, input: Body) -> Result {
    Selectors::new(query)?.finish()?;
    let mut fields = body(input)?;
    let key = if app.is_tv() {
        "episodeFileIds"
    } else {
        "movieFileIds"
    };
    let ids = id_list(fields.remove(key).ok_or_else(invalid)?)?;
    if ids.is_empty() || ids.iter().collect::<BTreeSet<_>>().len() != ids.len() {
        return Err(invalid());
    }
    let parsed = patch(&app, fields, None)?;
    if parsed.native.as_object().is_none_or(|o| o.is_empty()) && parsed.scene_name.is_none() {
        return Err(invalid());
    }
    let c = app.db.connect().await?;
    let tx = c
        .transaction_with_behavior(libsql::TransactionBehavior::Immediate)
        .await?;
    let records = file_records(&tx, &app, select("f.id", ids.clone())).await?;
    if records.len() != ids.len() {
        return Err(missing());
    }
    let changes = ids
        .into_iter()
        .map(|id| {
            (
                id,
                ParsedPatch {
                    native: parsed.native.clone(),
                    scene_name: parsed.scene_name.clone(),
                },
            )
        })
        .collect();
    apply_batch(tx, &app, changes).await?;
    Ok(Json(Value::Null))
}
