use super::*;
use crate::{
    languages::language_choices,
    qualities::{self, Definition},
};
use axum::extract::{Path, State};

fn language_item((id, name): (i32, &str)) -> Value {
    json!({"id":id,"name":name,"nameLower":name.to_lowercase()})
}
pub(super) async fn languages(State(app): State<Application>) -> Json<Value> {
    let mut choices = language_choices(app.domain);
    choices.sort_by_key(|&(id, name)| (id > 0, name));
    Json(Value::Array(
        choices.into_iter().map(language_item).collect(),
    ))
}
pub(super) async fn language(State(app): State<Application>, Path(raw): Path<String>) -> Result {
    let id = parse_id(&raw)?;
    let item = language_choices(app.domain)
        .into_iter()
        .find(|(key, _)| *key == id)
        .ok_or_else(missing)?;
    Ok(Json(language_item(item)))
}

async fn read_tags(app: &Application) -> Result<Vec<crate::tags::Tag>> {
    crate::tags::catalog(&app.db.connect().await?, app.domain)
        .await
        .map_err(|e| Failure(e.0))
}
fn tag_item(t: crate::tags::Tag) -> Result<Value> {
    Ok(json!({"id":wire_id(t.id)?,"label":t.label}))
}
pub(super) async fn tags(State(app): State<Application>) -> Result {
    let rows = read_tags(&app)
        .await?
        .into_iter()
        .map(tag_item)
        .collect::<Result<Vec<_>>>()?;
    Ok(Json(Value::Array(rows)))
}
pub(super) async fn tag(State(app): State<Application>, Path(raw): Path<String>) -> Result {
    let id = i64::from(parse_id(&raw)?);
    let tag = read_tags(&app)
        .await?
        .into_iter()
        .find(|tag| tag.id == id)
        .ok_or_else(missing)?;
    Ok(Json(tag_item(tag)?))
}

async fn definitions(app: &Application) -> Result<Vec<Definition>> {
    qualities::fetch(&app.db.connect().await?, app.media(), false)
        .await
        .map_err(|e| Failure(e.0))
}
fn definition(d: Definition) -> Result<Value> {
    Ok(
        json!({"id":wire_id(d.id)?,"quality":d.quality,"title":d.title,"weight":d.weight,
        "minSize":d.min_size,"maxSize":d.max_size,"preferredSize":d.preferred_size}),
    )
}
pub(super) async fn qualities(State(app): State<Application>) -> Result {
    let rows = definitions(&app)
        .await?
        .into_iter()
        .map(definition)
        .collect::<Result<Vec<_>>>()?;
    Ok(Json(Value::Array(rows)))
}
pub(super) async fn quality(State(app): State<Application>, Path(raw): Path<String>) -> Result {
    let id = i64::from(parse_id(&raw)?);
    let item = definitions(&app)
        .await?
        .into_iter()
        .find(|d| d.id == id)
        .ok_or_else(missing)?;
    Ok(Json(definition(item)?))
}
pub(super) async fn limits(State(app): State<Application>) -> Result {
    let max = qualities::domain(app.media()).map_err(|e| Failure(e.0))? as i64;
    Ok(Json(json!({"min":0,"max":max})))
}

fn invalid() -> Failure {
    Failure(StatusCode::BAD_REQUEST)
}
fn positive(raw: &str) -> Result<i32> {
    let id = parse_id(raw)?;
    if id < 1 {
        return Err(invalid());
    }
    Ok(id)
}

type Input<T> = std::result::Result<Json<T>, axum::extract::rejection::JsonRejection>;
fn input<T>(value: Input<T>) -> Result<T> {
    value.map(|Json(body)| body).map_err(|error| {
        Failure(if error.status() == StatusCode::PAYLOAD_TOO_LARGE {
            error.status()
        } else {
            StatusCode::BAD_REQUEST
        })
    })
}
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct TagInput {
    id: Option<i32>,
    label: String,
}

pub(super) async fn create_tag(
    State(app): State<Application>,
    body: Input<TagInput>,
) -> Result<(StatusCode, Json<Value>)> {
    let body = input(body)?;
    if body.id.unwrap_or(0) != 0 {
        return Err(invalid());
    }
    let label = crate::tags::label(&body.label).map_err(|_| invalid())?;
    let c = app.db.connect().await?;
    let tx = c
        .transaction_with_behavior(libsql::TransactionBehavior::Immediate)
        .await?;
    // Check the public identifier before committing. Native IDs can exceed i32.
    let id = wire_id(
        crate::tags::insert(&tx, app.domain, &label)
            .await
            .map_err(|e| Failure(e.0))?,
    )?;
    tx.commit().await?;
    Ok((StatusCode::CREATED, Json(json!({"id":id,"label":label}))))
}
pub(super) async fn update_tag(
    State(app): State<Application>,
    Path(raw): Path<String>,
    body: Input<TagInput>,
) -> Result<(StatusCode, Json<Value>)> {
    let id = positive(&raw)?;
    let body = input(body)?;
    if body.id.is_some_and(|key| key != id) {
        return Err(invalid());
    }
    let domain = axum::Extension(app.media().to_owned());
    let Json(tag) = crate::tags::rename(
        State(app.db),
        domain,
        Path(raw),
        Ok(Json(crate::tags::Input { label: body.label })),
    )
    .await
    .map_err(|e| Failure(e.0))?;
    Ok((StatusCode::ACCEPTED, Json(tag_item(tag)?)))
}
pub(super) async fn delete_tag(
    State(app): State<Application>,
    Path(raw): Path<String>,
) -> Result<StatusCode> {
    positive(&raw)?;
    let domain = axum::Extension(app.media().to_owned());
    crate::tags::delete(State(app.db), domain, Path(raw))
        .await
        .map_err(|e| Failure(e.0))?;
    Ok(StatusCode::OK)
}
