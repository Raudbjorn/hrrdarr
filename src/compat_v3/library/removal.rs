//! V3 membership removal requires an explicit keep-files decision. No
//! default is safe for clients that intended to recycle or exclude media.
use super::*;

fn exclusion(app: &Application) -> &'static str {
    if app.is_tv() {
        "addImportListExclusion"
    } else {
        "addImportExclusion"
    }
}

pub(in crate::v3) async fn one(
    State(app): State<Application>,
    Path(raw): Path<String>,
    query: RawQuery,
    body: axum::body::Bytes,
) -> Result {
    let mut q = Selectors::new(query)?;
    if !body.is_empty()
        || !q
            .single("deleteFiles")?
            .is_some_and(|v| v.eq_ignore_ascii_case("false"))
        || q.boolean(exclusion(&app))?
    {
        return Err(invalid());
    }
    q.finish()?;
    remove(&app, vec![positive(&raw)?.into()]).await
}

pub(in crate::v3) async fn many(
    State(app): State<Application>,
    query: RawQuery,
    input: Body,
) -> Result {
    Selectors::new(query)?.finish()?;
    let mut fields = body(input)?;
    let key = if app.is_tv() { "seriesIds" } else { "movieIds" };
    let ids = id_list(fields.remove(key).ok_or_else(invalid)?)?;
    if fields.remove("deleteFiles") != Some(Value::Bool(false))
        || fields.remove(exclusion(&app)).is_some_and(|v| v != false)
        || !fields.is_empty()
    {
        return Err(invalid());
    }
    remove(&app, ids).await
}

async fn remove(app: &Application, ids: Vec<i64>) -> Result {
    native::remove_memberships(&app.db, app.domain, ids)
        .await
        .map_err(|e| Failure(e.0))?;
    Ok(Json(Value::Null))
}
