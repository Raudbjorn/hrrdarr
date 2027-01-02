//! Scoped read adapters for application and updater diagnostics.
use super::*;
use crate::diagnostics::{self as native, Stream};
use axum::{
    extract::{Path, Query, RawQuery, State, rejection::QueryRejection},
    routing::MethodRouter,
};
use serde::Deserialize;

pub(super) fn routes() -> Vec<(&'static str, MethodRouter<Application>)> {
    vec![
        ("/api/v3/log", get(events)),
        ("/api/v3/log/file", get(application)),
        ("/api/v3/log/file/update", get(updater)),
        ("/api/v3/log/file/update/{filename}", get(update_text)),
        ("/api/v3/log/file/{filename}", get(app_text)),
        ("/api/v3/update", get(updates)),
    ]
}
fn error(e: native::Error) -> Failure {
    Failure::native(e)
}
fn invalid() -> Failure {
    Failure::new(StatusCode::BAD_REQUEST)
}
fn empty(raw: RawQuery) -> Result<()> {
    if raw.0.is_some_and(|q| !q.is_empty()) {
        return Err(invalid());
    }
    Ok(())
}
fn timestamp(value: i64) -> Result<String> {
    chrono::DateTime::from_timestamp(value, 0)
        .map(|time| time.to_rfc3339_opts(chrono::SecondsFormat::Secs, true))
        .ok_or(Failure::new(StatusCode::SERVICE_UNAVAILABLE))
}
#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Page {
    page: Option<u32>,
    page_size: Option<u16>,
    sort_key: Option<String>,
    sort_direction: Option<String>,
    level: Option<String>,
}
async fn events(
    State(app): State<Application>,
    query: std::result::Result<Query<Page>, QueryRejection>,
) -> Result {
    let Query(q) = query.map_err(Failure::query)?;
    let page = q.page.unwrap_or(1);
    let size = q.page_size.unwrap_or(10);
    let offset = page
        .checked_sub(1)
        .and_then(|p| p.checked_mul(u32::from(size)))
        .ok_or_else(invalid)?;
    if page > i32::MAX as u32 {
        return Err(invalid());
    }
    let key = q.sort_key.as_deref().unwrap_or("time");
    let ascending = match q.sort_direction.as_deref() {
        None | Some("descending") => false,
        Some("ascending") => true,
        _ => return Err(invalid()),
    };
    let level = q
        .level
        .map(|s| s.to_ascii_lowercase())
        .filter(|s| !s.is_empty() && s != "all");
    let result = native::events(
        &app.db,
        native::EventQuery {
            search: None,
            scope: Some(app.media().to_owned()),
            level,
            offset: Some(offset),
            limit: Some(size),
            ascending: Some(ascending),
        },
        native::EventView::V3,
        key,
    )
    .await
    .map_err(error)?;
    let mut records = Vec::new();
    for e in result.items {
        let mut record = json!({
            "id": wire_id(e.id)?,
            "time": timestamp(e.recorded_at)?,
            "level": e.level,
            "logger": e.component.unwrap_or(e.source),
            "message": e.message,
        });
        if let Some(method) = e.method {
            record["method"] = json!(method);
        }
        if let Some(exception) = e.exception {
            record["exception"] = json!(exception);
        }
        if let Some(exception_type) = e.exception_type {
            record["exceptionType"] = json!(exception_type);
        }
        records.push(record);
    }
    Ok(Json(json!({"page":page,"pageSize":size,"sortKey":key,
 "sortDirection":if ascending{"ascending"}else{"descending"},
 "totalRecords":result.total,"records":records})))
}
async fn list(app: Application, raw: RawQuery, stream: Stream, suffix: &str) -> Result {
    empty(raw)?;
    let log = native::catalog(&app.db, stream, Some(app.media()))
        .await
        .map_err(error)?;
    let mut items = Vec::with_capacity(log.files.len());
    for (idx, file) in log.files.into_iter().enumerate() {
        let url = format!("{}/api/v3/log/file/{suffix}{}", app.prefix(), file.filename);
        items.push(json!({
            "id": wire_id(idx as i64 + 1)?,
            "filename": file.filename,
            "lastWriteTime": timestamp(file.last_write)?,
            "contentsUrl": url,
            "downloadUrl": format!("{url}?download=true"),
        }));
    }
    Ok(Json(Value::Array(items)))
}
async fn application(State(app): State<Application>, raw: RawQuery) -> Result {
    list(app, raw, Stream::Application, "").await
}
async fn updater(State(app): State<Application>, raw: RawQuery) -> Result {
    list(app, raw, Stream::Update, "update/").await
}
type Download = std::result::Result<Query<native::Download>, QueryRejection>;
async fn read(app: Application, stream: Stream, path: String, q: Download) -> Result<Response> {
    native::contents(
        &app.db,
        stream,
        Some(app.media()),
        &path,
        q.map_err(Failure::query)?.0.download,
    )
    .await
    .map_err(error)
}
pub(super) async fn app_text(
    State(app): State<Application>,
    Path(path): Path<String>,
    q: Download,
) -> Result<Response> {
    read(app, Stream::Application, path, q).await
}
pub(super) async fn update_text(
    State(app): State<Application>,
    Path(path): Path<String>,
    q: Download,
) -> Result<Response> {
    read(app, Stream::Update, path, q).await
}
async fn updates(
    State(app): State<Application>,
    checker: Option<axum::Extension<std::sync::Arc<native::releases::Checker>>>,
    control: Option<axum::Extension<crate::lifecycle::Control>>,
    raw: RawQuery,
) -> Result {
    empty(raw)?;
    let mut releases = Vec::new();
    if let Some(axum::Extension(checker)) = checker
        && let Some(latest) = checker.latest(control).await
    {
        releases.push(latest);
    }
    if releases.first().is_none_or(|r| r["installed"] != true) {
        let info = native::updates(&app.db).await.map_err(error)?;
        releases.push(json!({"id":1,"version":info.version,"installed":true,"installable":false}));
    }
    Ok(Json(Value::Array(releases)))
}
