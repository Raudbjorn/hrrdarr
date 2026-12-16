//! Per-application preferences. Expose the native evaluator's available
//! conditions through V3 fields. Unsupported evaluator names fail closed.
use super::*;
use crate::{autotagging as native, custom_filters};
use axum::{
    Extension,
    extract::{Path, State, rejection::JsonRejection},
};
use serde::Deserialize;
use serde_json::Map;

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
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Rule {
    id: Option<i32>,
    name: String,
    #[serde(default)]
    remove_tags_automatically: bool,
    tags: Vec<i32>,
    specifications: Vec<Specification>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Specification {
    #[serde(rename = "id")]
    _id: Option<i32>,
    name: String,
    implementation: String,
    #[serde(rename = "implementationName")]
    _label: Option<String>,
    #[serde(default)]
    negate: bool,
    #[serde(default)]
    required: bool,
    fields: Vec<Field>,
}
#[derive(Deserialize)]
struct Field {
    name: String,
    value: Value,
}
impl Specification {
    fn convert(self) -> Result<native::SpecificationInput> {
        let mut object = Map::new();
        object.insert("implementation".into(), Value::String(self.implementation));
        for field in self.fields {
            if object.insert(field.name, field.value).is_some() {
                return Err(invalid());
            }
        }
        Ok(native::SpecificationInput {
            name: self.name,
            negate: self.negate,
            required: self.required,
            condition: serde_json::from_value(Value::Object(object)).map_err(|_| invalid())?,
        })
    }
}
fn fields(entry: &native::SchemaEntry, values: &Value) -> Vec<Value> {
    use native::FieldKind::*;
    entry
        .fields
        .iter()
        .enumerate()
        .map(|(order, f)| {
            let kind = match f.kind {
                Integer => "number",
                Boolean => "checkbox",
                EnumList => "select",
                IntegerList | TextList => "tag",
                Text => "textbox",
            };
            let mut field = json!({
                "order": order, "label": f.label, "name": f.name,
                "type": kind, "value": values[f.name]
            });
            if matches!(f.kind, EnumList) {
                let options = f
                    .options
                    .iter()
                    .enumerate()
                    .map(|(i, o)| json!({"order": i, "name": o, "value": o}))
                    .collect::<Vec<_>>();
                field["selectOptions"] = Value::Array(options);
            }
            field
        })
        .collect()
}
pub(super) async fn schema(State(app): State<Application>) -> Json<Value> {
    let entries = native::schema(app.domain)
        .iter()
        .map(|e| {
            json!({
                "name": e.label, "implementationName": e.label, "implementation": e.implementation,
                "negate": false, "required": false, "fields": fields(e, &Value::Null)
            })
        })
        .collect();
    Json(Value::Array(entries))
}
fn output(rule: native::Rule) -> Result<Value> {
    let schema = native::schema(rule.media_type);
    let mut specs = Vec::new();
    for spec in rule.specifications {
        let condition = serde_json::to_value(spec.condition)
            .map_err(|_| Failure(StatusCode::INTERNAL_SERVER_ERROR))?;
        let entry = schema
            .iter()
            .find(|e| condition["implementation"] == e.implementation)
            .ok_or(Failure(StatusCode::INTERNAL_SERVER_ERROR))?;
        specs.push(json!({"id":wire_id(spec.id)?,"name":spec.name,"implementation":entry.implementation,"implementationName":entry.label,"negate":spec.negate,"required":spec.required,"fields":fields(entry,&condition)}));
    }
    let tags = rule
        .tag_ids
        .into_iter()
        .map(wire_id)
        .collect::<Result<Vec<_>>>()?;
    Ok(
        json!({"id":wire_id(rule.id)?,"name":rule.name,"tags":tags,"removeTagsAutomatically":rule.remove_tags_automatically,"specifications":specs}),
    )
}
pub(super) async fn tags(State(app): State<Application>, path: Option<Path<String>>) -> Result {
    let id = checked_id(path, None)?;
    let rows = native::load_rules(&app.db.connect().await?, app.domain, id.map(i64::from))
        .await
        .map_err(error)?;
    if id.is_some() {
        return Ok(Json(output(rows.into_iter().next().ok_or_else(missing)?)?));
    }
    Ok(Json(Value::Array(
        rows.into_iter().map(output).collect::<Result<Vec<_>>>()?,
    )))
}
pub(super) async fn save_tags(
    State(app): State<Application>,
    path: Option<Path<String>>,
    body: std::result::Result<Json<Rule>, JsonRejection>,
) -> Result<(StatusCode, Json<Value>)> {
    let Json(rule) = body.map_err(|_| invalid())?;
    let id = checked_id(path, rule.id)?;
    let input = native::Input {
        name: rule.name,
        remove_tags_automatically: rule.remove_tags_automatically,
        tag_ids: rule.tags.into_iter().map(i64::from).collect(),
        specifications: rule
            .specifications
            .into_iter()
            .map(Specification::convert)
            .collect::<Result<Vec<_>>>()?,
    };
    let domain = Extension(app.media().to_owned());
    let status = saved_status(&app, id.is_none());
    let Json(saved) = if let Some(id) = id {
        native::replace(State(app.db), domain, Path(id.to_string()), Ok(Json(input)))
            .await
            .map_err(error)?
    } else {
        native::create(State(app.db), domain, Ok(Json(input)))
            .await
            .map_err(error)?
            .1
    };
    Ok((status, Json(output(saved)?)))
}
pub(super) async fn delete_tags(
    State(app): State<Application>,
    Path(raw): Path<String>,
) -> Result<StatusCode> {
    let id = positive(&raw)?;
    let domain = Extension(app.media().to_owned());
    native::remove(State(app.db), domain, Path(id.to_string()))
        .await
        .map_err(error)?;
    Ok(StatusCode::OK)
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
