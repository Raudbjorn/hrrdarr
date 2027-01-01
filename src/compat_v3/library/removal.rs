//! V3 title removal. As upstream, files are kept unless `deleteFiles` asks for them, and go to the
//! recycle bin when one is configured.
use super::*;

/// Upstream has no limit; this one only bounds a single request's work.
const MAX_TITLES: usize = 10_000;

/// Sonarr and Radarr name the option differently, and clients of both send either name.
const EXCLUSION: [&str; 2] = ["addImportListExclusion", "addImportExclusion"];

pub(in crate::v3) async fn one(
    State(app): State<Application>,
    Path(raw): Path<String>,
    query: RawQuery,
    headers: HeaderMap,
) -> Result {
    let mut q = Selectors::new(query)?;
    let delete_files = q.boolean("deleteFiles")?;
    let exclude = q.boolean(EXCLUSION[0])? | q.boolean(EXCLUSION[1])?;
    q.finish()?;
    let wire = positive(&raw)?;
    let id = i64::from(wire);
    let _guard = title_edit_lock(app.domain, wire).lock().await;
    if headers.contains_key(axum::http::header::IF_MATCH) {
        let current = membership_output(&app, select("r.id", vec![id]), Some(wire))
            .await?
            .0;
        let current_rev = title_revision(&app, &current)?;
        let expected_etag = catalog::entity_etag(&app, title_kind(&app), wire, &current_rev)?;
        catalog::check_if_match(&headers, &expected_etag)?;
    }
    remove(&app, BTreeSet::from([id]), delete_files, exclude).await
}

pub(in crate::v3) async fn many(
    State(app): State<Application>,
    query: RawQuery,
    input: Body,
) -> Result {
    Selectors::new(query)?.finish()?;
    let mut fields = body(input)?;
    let key = if app.is_tv() { "seriesIds" } else { "movieIds" };
    let Some(Value::Array(ids)) = fields.remove(key) else {
        return Err(Failure::because(
            StatusCode::BAD_REQUEST,
            "invalid_ids",
            format!("'{key}' must be a list of IDs"),
            Some(key),
        ));
    };
    if ids.len() > MAX_TITLES {
        return Err(Failure::because(
            StatusCode::BAD_REQUEST,
            "too_many_ids",
            format!("'{key}' may list at most {MAX_TITLES} IDs"),
            Some(key),
        ));
    }
    let ids = ids.into_iter().map(id_field).collect::<Result<_>>()?;
    let mut flag = |name: &str| match fields.remove(name) {
        None => Ok(false),
        Some(Value::Bool(on)) => Ok(on),
        Some(_) => Err(Failure::because(
            StatusCode::BAD_REQUEST,
            "invalid_flag",
            format!("'{name}' must be true or false"),
            Some(name),
        )),
    };
    let delete_files = flag("deleteFiles")?;
    let exclude = flag(EXCLUSION[0])? | flag(EXCLUSION[1])?;
    // Clients send the whole editor resource. The other fields only matter to an edit.
    remove(&app, ids, delete_files, exclude).await
}

async fn remove(
    app: &Application,
    ids: BTreeSet<i64>,
    delete_files: bool,
    exclude: bool,
) -> Result {
    native::remove_titles(&app.db, app.domain, ids, delete_files, exclude)
        .await
        .map_err(Failure::native)?;
    Ok(Json(Value::Null))
}
