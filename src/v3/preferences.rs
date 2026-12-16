//! Application-scoped saved filter records.
use super::*;
use crate::custom_filters;
use axum::extract::{Path, State, rejection::JsonRejection};

fn invalid() -> Failure {
    Failure(StatusCode::BAD_REQUEST)
}
fn error(e: crate::qualities::Error) -> Failure {
    Failure(e.into_response().status())
}
fn positive(raw: &str) -> Result<i32> {
    let id = parse_id(raw)?;
    if id <= 0 {
        return Err(invalid());
    }
    Ok(id)
}
fn checked_id(path: Option<Path<String>>, body: Option<i32>) -> Result<Option<i32>> {
    let id = path.map(|Path(raw)| positive(&raw)).transpose()?;
    if body.is_some_and(|n| n != id.unwrap_or_default()) {
        return Err(invalid());
    }
    Ok(id)
}
fn saved_status(app: &Application, created: bool) -> StatusCode {
    if created {
        StatusCode::CREATED
    } else if app.is_tv() {
        StatusCode::ACCEPTED
    } else {
        StatusCode::OK
    }
}

pub(super) async fn filters(State(app): State<Application>, path: Option<Path<String>>) -> Result {
    let id = checked_id(path, None)?;
    let mut rows = custom_filters::read(&app.db, app.domain, id)
        .await
        .map_err(error)?;
    if id.is_some() {
        return Ok(Json(json!(rows.pop().ok_or_else(missing)?)));
    }
    Ok(Json(json!(rows)))
}
pub(super) async fn save_filter(
    State(app): State<Application>,
    path: Option<Path<String>>,
    body: std::result::Result<Json<custom_filters::Filter>, JsonRejection>,
) -> Result<(StatusCode, Json<custom_filters::Filter>)> {
    let Json(filter) = body.map_err(|_| invalid())?;
    let id = checked_id(path, filter.id)?;
    let saved = custom_filters::save(&app.db, app.domain, id, filter)
        .await
        .map_err(error)?;
    Ok((saved_status(&app, id.is_none()), Json(saved)))
}
pub(super) async fn delete_filter(
    State(app): State<Application>,
    Path(raw): Path<String>,
) -> Result<StatusCode> {
    custom_filters::remove(&app.db, app.domain, positive(&raw)?)
        .await
        .map_err(error)?;
    Ok(StatusCode::OK)
}
