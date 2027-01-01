//! Only metadata goes to the native transactional writer. File selection always uses the
//! application domain and never a client-supplied path.
use super::*;

fn parse_scene_name(value: Value) -> Result<Value> {
    match value {
        Value::Null => Ok(Value::Null),
        Value::String(s) if s.is_empty() => Ok(Value::Null),
        Value::String(s) if s.len() <= 4096 && !s.contains('\0') && !s.trim().is_empty() => {
            Ok(Value::String(s))
        }
        _ => Err(invalid()),
    }
}

fn patch(app: &Application, mut fields: Fields, current: Option<&Value>) -> Result<Value> {
    let mut update = json!({});
    if let Some(raw) = fields.remove("sceneName") {
        update["scene_name"] = parse_scene_name(raw)?;
    }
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
    if let Some(flags) = fields.remove("indexerFlags") {
        update["indexer_flags"] = flags;
    }
    if app.is_tv()
        && let Some(release) = fields.remove("releaseType")
    {
        update["release_type"] = release;
    }
    // Derived facts are recomputed on every read. They are not editable and not stored.
    fields.remove("customFormats");
    fields.remove("customFormatScore");
    // Permit the exact immutable projection from GET, refuse changed or
    // unknown fields instead of acknowledging an unsupported rename.
    if fields
        .iter()
        .any(|(key, v)| current.and_then(|row| row.get(key)) != Some(v))
    {
        return Err(invalid());
    }
    Ok(update)
}

async fn resources(
    app: &Application,
    rows: Vec<Fields>,
    cas: Option<(&HeaderMap, Option<&str>)>,
) -> Result<Vec<i64>> {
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
    let records = file_records(&tx, app, select("f.id", ids.clone()), false).await?;
    let mut changes = Vec::with_capacity(rows.len());
    for (id, row) in ids.clone().into_iter().zip(rows) {
        let current = records.iter().find(|f| f["id"] == id).ok_or_else(missing)?;
        if let Some((headers, supplied_revision)) = cas {
            let current_rev = file_revision(current)?;
            let expected_etag =
                catalog::entity_etag(app, file_kind(app), wire_id(id)?, &current_rev)?;
            catalog::check_if_match(headers, &expected_etag)?;
            if supplied_revision.is_some_and(|rev| rev != current_rev) {
                return Err(Failure::conflict(
                    "The file changed since it was read; reload it and try again",
                ));
            }
        }
        changes.push((id, patch(app, row, Some(current))?));
    }
    let domain = files::domain(app.media()).map_err(|_| unavailable())?;
    files::persist_in(tx, domain, changes)
        .await
        .map_err(Failure::native)?;
    Ok(ids)
}

pub(super) async fn one(
    State(app): State<Application>,
    Path(raw): Path<String>,
    query: RawQuery,
    headers: HeaderMap,
    input: Body,
) -> Result<axum::response::Response> {
    Selectors::new(query)?.finish()?;
    let id = positive(&raw)?;
    let mut row = body(input)?;
    let supplied_revision = match row.remove("revision") {
        None | Some(Value::Null) => None,
        Some(Value::String(rev)) if !rev.is_empty() => Some(rev),
        Some(_) => return Err(invalid()),
    };
    if row
        .insert("id".into(), json!(id))
        .is_some_and(|value| value != id)
    {
        return Err(invalid());
    }
    resources(
        &app,
        vec![row],
        Some((&headers, supplied_revision.as_deref())),
    )
    .await?;
    let tv = app.is_tv();
    let (out_headers, Json(body)) = file(State(app), Some(Path(raw)), RawQuery(None)).await?;
    let status = if tv {
        StatusCode::OK
    } else {
        // The movie reference answers an accepted update with 202.
        StatusCode::ACCEPTED
    };
    Ok(axum::response::IntoResponse::into_response((
        status,
        out_headers,
        Json(body),
    )))
}

pub(super) async fn bulk(
    State(app): State<Application>,
    query: RawQuery,
    headers: HeaderMap,
    input: std::result::Result<Json<Vec<Fields>>, axum::extract::rejection::JsonRejection>,
) -> Result {
    Selectors::new(query)?.finish()?;
    catalog::reject_if_match_on_create(&headers)?;
    let Json(rows) = input.map_err(Failure::json)?;
    let ids = resources(&app, rows, None).await?;
    // The reference answers a bulk edit with the files it changed.
    super::file_rows(&app, ids).await
}

pub(super) async fn editor(
    State(app): State<Application>,
    query: RawQuery,
    headers: HeaderMap,
    input: Body,
) -> Result {
    Selectors::new(query)?.finish()?;
    catalog::reject_if_match_on_create(&headers)?;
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
    let update = patch(&app, fields, None)?;
    if update.as_object().is_none_or(|o| o.is_empty()) {
        return Err(invalid());
    }
    let domain = files::domain(app.media()).map_err(|_| unavailable())?;
    let changes = ids.into_iter().map(|id| (id, update.clone())).collect();
    files::persist(&app.db, domain, changes)
        .await
        .map_err(Failure::native)?;
    Ok(Json(Value::Null))
}
