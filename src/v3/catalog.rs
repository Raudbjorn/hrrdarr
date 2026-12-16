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
