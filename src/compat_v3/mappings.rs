//! Translate mapping resources without exposing or accepting native revision
//! fields. Path checks and health invalidation remain in the native writer.
use super::*;
use crate::remote_paths as native;
use axum::{
    Extension,
    extract::{Path, Query, State, rejection::JsonRejection},
    http::{HeaderMap, header::IF_MATCH},
};
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Input {
    id: Option<i32>,
    #[serde(default)]
    revision: Option<i64>,
    host: String,
    remote_path: String,
    local_path: String,
}
fn invalid() -> Failure {
    Failure::new(StatusCode::BAD_REQUEST)
}
fn error(e: native::Error) -> Failure {
    Failure::native(e)
}
fn output(value: native::Mapping) -> Result<Value> {
    Ok(
        json!({"id":wire_id(value.id)?,"host":value.host,"remotePath":value.remote_path,"localPath":value.local_path}),
    )
}
async fn current(app: &Application, raw: &str) -> Result<native::Mapping> {
    let id = parse_id(raw)?;
    if id <= 0 {
        return Err(invalid());
    }
    native::read(&*app.db.connect().await?, app.domain, id.into())
        .await
        .map_err(error)
}
pub(super) async fn read(
    State(app): State<Application>,
    path: Option<Path<String>>,
) -> Result<(HeaderMap, Json<Value>)> {
    if let Some(Path(raw)) = path {
        let row = current(&app, &raw).await?;
        let headers = catalog::etag_header(
            &app,
            "remotepathmapping",
            wire_id(row.id)?,
            &row.revision.to_string(),
        )?;
        return Ok((headers, Json(output(row)?)));
    }
    let rows = native::all(&app.db, app.domain).await.map_err(error)?;
    Ok((
        HeaderMap::new(),
        Json(Value::Array(
            rows.into_iter().map(output).collect::<Result<Vec<_>>>()?,
        )),
    ))
}
pub(super) async fn save(
    State(app): State<Application>,
    path: Option<Path<String>>,
    headers: HeaderMap,
    body: std::result::Result<Json<Input>, JsonRejection>,
) -> Result<(StatusCode, HeaderMap, Json<Value>)> {
    let Json(input) = body.map_err(Failure::json)?;
    if path.is_none() {
        catalog::reject_if_match_on_create(&headers)?;
        if input.revision.is_some() {
            return Err(invalid());
        }
    }
    let previous = if let Some(Path(raw)) = path {
        let old = current(&app, &raw).await?;
        let expected_etag = catalog::entity_etag(
            &app,
            "remotepathmapping",
            wire_id(old.id)?,
            &old.revision.to_string(),
        )?;
        catalog::check_if_match(&headers, &expected_etag)?;
        if input.revision.is_some_and(|rev| rev != old.revision) {
            return Err(Failure::conflict(
                "The remote path mapping changed since it was read; reload it and try again",
            ));
        }
        Some((old.id, old.revision))
    } else {
        None
    };
    if input
        .id
        .is_some_and(|id| i64::from(id) != previous.map_or(0, |v| v.0))
    {
        return Err(invalid());
    }
    let value = native::MappingInput {
        host: input.host,
        remote_path: input.remote_path,
        local_path: input.local_path,
    };
    let saved = native::write(&app.db, app.domain, value, previous, i64::from(i32::MAX))
        .await
        .map_err(error)?;
    let out_headers = catalog::etag_header(
        &app,
        "remotepathmapping",
        wire_id(saved.id)?,
        &saved.revision.to_string(),
    )?;
    let status = if previous.is_none() {
        StatusCode::CREATED
    } else if app.is_tv() {
        StatusCode::ACCEPTED
    } else {
        StatusCode::OK
    };
    Ok((status, out_headers, Json(output(saved)?)))
}
pub(super) async fn remove(
    State(app): State<Application>,
    Path(raw): Path<String>,
    headers: HeaderMap,
) -> Result<StatusCode> {
    let old = current(&app, &raw).await?;
    if headers.contains_key(IF_MATCH) {
        let expected_etag = catalog::entity_etag(
            &app,
            "remotepathmapping",
            wire_id(old.id)?,
            &old.revision.to_string(),
        )?;
        catalog::check_if_match(&headers, &expected_etag)?;
    }
    native::delete(
        State(app.db),
        Extension(app.domain),
        Path(raw),
        Ok(Query(native::MappingRevision {
            revision: old.revision,
        })),
    )
    .await
    .map_err(error)?;
    Ok(StatusCode::OK)
}
