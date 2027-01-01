//! Per-application preferences. Expose the native evaluator's available
//! conditions through V3 fields. Unsupported evaluator names fail closed.
use super::*;
use crate::{autotagging as native, custom_filters};
use axum::{
    Extension,
    extract::{Path, State, rejection::JsonRejection},
    http::{HeaderMap, header::IF_MATCH},
};
use libsql::TransactionBehavior;
use serde::Deserialize;
use serde_json::Map;

fn invalid() -> Failure {
    Failure::new(StatusCode::BAD_REQUEST)
}
fn error(e: crate::qualities::Error) -> Failure {
    Failure::native(e)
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
fn saved_status(created: bool) -> StatusCode {
    if created {
        StatusCode::CREATED
    } else {
        StatusCode::ACCEPTED
    }
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Rule {
    id: Option<i32>,
    #[serde(default)]
    revision: Option<String>,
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
    #[serde(default)]
    fields: Vec<Field>,
}
#[derive(Deserialize)]
struct Field {
    name: String,
    value: Value,
}
impl Specification {
    fn convert(
        self,
        schema: &[native::SchemaEntry],
        tv: bool,
    ) -> Result<native::SpecificationInput> {
        let name: String = self
            .name
            .chars()
            .filter(|c| !c.is_control())
            .take(64)
            .collect();
        let mut fields = Map::new();
        for field in self.fields {
            if fields.insert(field.name, field.value).is_some() {
                return Err(invalid());
            }
        }
        let condition = auto_tags::decode(schema, tv, &self.implementation, fields)
            .map_err(|failure| failure.within(&format!("Condition '{name}'")))?;
        Ok(native::SpecificationInput {
            name: self.name,
            negate: self.negate,
            required: self.required,
            condition,
        })
    }
}
pub(super) async fn schema(State(app): State<Application>) -> Json<Value> {
    let entries = native::schema(app.domain)
        .iter()
        .map(|e| {
            let (label, implementation) = auto_tags::names(e.implementation);
            json!({
                "name": label, "implementationName": label, "implementation": implementation,
                "negate": false, "required": false,
                "fields": auto_tags::fields(e, app.is_tv(), &Value::Null)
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
            .map_err(|_| Failure::new(StatusCode::INTERNAL_SERVER_ERROR))?;
        let entry = schema
            .iter()
            .find(|e| condition["implementation"] == e.implementation)
            .ok_or(Failure::new(StatusCode::INTERNAL_SERVER_ERROR))?;
        let (label, implementation) = auto_tags::names(entry.implementation);
        // Upstream can only test for monitored titles, so "not monitored" is its negation.
        let negate = spec.negate != (condition["value"] == false);
        specs.push(
            json!({"id":wire_id(spec.id)?,"name":spec.name,"implementation":implementation,
            "implementationName":label,"negate":negate,"required":spec.required,
            "fields":auto_tags::fields(entry, rule.media_type == MediaDomain::Tv, &condition)}),
        );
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
pub(super) async fn tags(
    State(app): State<Application>,
    path: Option<Path<String>>,
) -> Result<(HeaderMap, Json<Value>)> {
    let id = checked_id(path, None)?;
    let rows = native::load_rules(&*app.db.connect().await?, app.domain, id.map(i64::from))
        .await
        .map_err(error)?;
    if let Some(key) = id {
        let rule = rows.into_iter().next().ok_or_else(missing)?;
        let headers = catalog::etag_header(&app, "autotagging", key, &rule.revision)?;
        return Ok((headers, Json(output(rule)?)));
    }
    Ok((
        HeaderMap::new(),
        Json(Value::Array(
            rows.into_iter().map(output).collect::<Result<Vec<_>>>()?,
        )),
    ))
}
pub(super) async fn save_tags(
    State(app): State<Application>,
    path: Option<Path<String>>,
    headers: HeaderMap,
    body: std::result::Result<Json<Rule>, JsonRejection>,
) -> Result<(StatusCode, HeaderMap, Json<Value>)> {
    let Json(rule) = body.map_err(Failure::json)?;
    let id = checked_id(path, rule.id)?;
    if id.is_none() {
        catalog::reject_if_match_on_create(&headers)?;
        if rule.revision.is_some() {
            return Err(invalid());
        }
    }
    let supplied_revision = rule.revision;
    let schema = native::schema(app.domain);
    let input = native::Input {
        name: rule.name,
        remove_tags_automatically: rule.remove_tags_automatically,
        tag_ids: rule.tags.into_iter().map(i64::from).collect(),
        specifications: rule
            .specifications
            .into_iter()
            .map(|spec| spec.convert(&schema, app.is_tv()))
            .collect::<Result<Vec<_>>>()?,
    };
    let domain = Extension(app.media().to_owned());
    let status = saved_status(id.is_none());
    let Json(saved) = if let Some(id) = id {
        let current =
            native::load_rules(&*app.db.connect().await?, app.domain, Some(i64::from(id)))
                .await
                .map_err(error)?
                .into_iter()
                .next()
                .ok_or_else(missing)?;
        let expected_etag = catalog::entity_etag(&app, "autotagging", id, &current.revision)?;
        catalog::check_if_match(&headers, &expected_etag)?;
        let expected = supplied_revision.unwrap_or(current.revision);
        native::replace_rule(&app.db, app.domain, i64::from(id), input, Some(&expected))
            .await
            .map_err(error)?
    } else {
        native::create(State(app.db.clone()), domain, Ok(Json(input)))
            .await
            .map_err(error)?
            .1
    };
    let out_headers =
        catalog::etag_header(&app, "autotagging", wire_id(saved.id)?, &saved.revision)?;
    Ok((status, out_headers, Json(output(saved)?)))
}
pub(super) async fn delete_tags(
    State(app): State<Application>,
    Path(raw): Path<String>,
    headers: HeaderMap,
) -> Result<StatusCode> {
    let id = positive(&raw)?;
    if headers.contains_key(IF_MATCH) {
        let current =
            native::load_rules(&*app.db.connect().await?, app.domain, Some(i64::from(id)))
                .await
                .map_err(error)?
                .into_iter()
                .next()
                .ok_or_else(missing)?;
        let expected_etag = catalog::entity_etag(&app, "autotagging", id, &current.revision)?;
        catalog::check_if_match(&headers, &expected_etag)?;
    }
    let domain = Extension(app.media().to_owned());
    native::remove(State(app.db), domain, Path(id.to_string()))
        .await
        .map_err(error)?;
    Ok(StatusCode::OK)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct FilterInput {
    id: Option<i32>,
    #[serde(default)]
    revision: Option<String>,
    #[serde(rename = "type")]
    view: String,
    label: String,
    filters: Vec<Map<String, Value>>,
}

fn filter_revision(filter: &custom_filters::Filter) -> Result<String> {
    let bytes =
        serde_json::to_vec(filter).map_err(|_| Failure::new(StatusCode::INTERNAL_SERVER_ERROR))?;
    Ok(crate::api::sha256_hex(&bytes))
}

pub(super) async fn filters(
    State(app): State<Application>,
    path: Option<Path<String>>,
) -> Result<(HeaderMap, Json<Value>)> {
    let id = checked_id(path, None)?;
    let mut rows = custom_filters::read(&app.db, app.domain, id)
        .await
        .map_err(error)?;
    if let Some(key) = id {
        let filter = rows.pop().ok_or_else(missing)?;
        let rev = filter_revision(&filter)?;
        let headers = catalog::etag_header(&app, "customfilter", key, &rev)?;
        return Ok((headers, Json(json!(filter))));
    }
    Ok((HeaderMap::new(), Json(json!(rows))))
}
pub(super) async fn save_filter(
    State(app): State<Application>,
    path: Option<Path<String>>,
    headers: HeaderMap,
    body: std::result::Result<Json<FilterInput>, JsonRejection>,
) -> Result<(StatusCode, HeaderMap, Json<custom_filters::Filter>)> {
    let Json(input) = body.map_err(Failure::json)?;
    let id = checked_id(path, input.id)?;
    if id.is_none() {
        catalog::reject_if_match_on_create(&headers)?;
        if input.revision.is_some() {
            return Err(invalid());
        }
    }
    let supplied_revision = input.revision;
    let filter = custom_filters::Filter {
        id: input.id,
        view: input.view,
        label: input.label,
        filters: input.filters,
    };
    let saved = if let Some(key) = id {
        let c = app.db.connect().await?;
        let tx = c
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .await?;
        let current = custom_filters::read_on(&tx, app.domain, Some(key))
            .await
            .map_err(error)?
            .pop()
            .ok_or_else(missing)?;
        let current_rev = filter_revision(&current)?;
        let expected_etag = catalog::entity_etag(&app, "customfilter", key, &current_rev)?;
        catalog::check_if_match(&headers, &expected_etag)?;
        if supplied_revision
            .as_deref()
            .is_some_and(|rev| rev != current_rev)
        {
            return Err(Failure::conflict(
                "The custom filter changed since it was read; reload it and try again",
            ));
        }
        let saved = custom_filters::save_on(&tx, app.domain, Some(key), filter)
            .await
            .map_err(error)?;
        tx.commit().await?;
        saved
    } else {
        custom_filters::save(&app.db, app.domain, None, filter)
            .await
            .map_err(error)?
    };
    let saved_id = saved
        .id
        .ok_or(Failure::new(StatusCode::INTERNAL_SERVER_ERROR))?;
    let out_headers =
        catalog::etag_header(&app, "customfilter", saved_id, &filter_revision(&saved)?)?;
    Ok((saved_status(id.is_none()), out_headers, Json(saved)))
}
pub(super) async fn delete_filter(
    State(app): State<Application>,
    Path(raw): Path<String>,
    headers: HeaderMap,
) -> Result<StatusCode> {
    let id = positive(&raw)?;
    if headers.contains_key(IF_MATCH) {
        let c = app.db.connect().await?;
        let tx = c
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .await?;
        let current = custom_filters::read_on(&tx, app.domain, Some(id))
            .await
            .map_err(error)?
            .pop()
            .ok_or_else(missing)?;
        let current_rev = filter_revision(&current)?;
        let expected_etag = catalog::entity_etag(&app, "customfilter", id, &current_rev)?;
        catalog::check_if_match(&headers, &expected_etag)?;
        custom_filters::remove_on(&tx, app.domain, id)
            .await
            .map_err(error)?;
        tx.commit().await?;
    } else {
        custom_filters::remove(&app.db, app.domain, id)
            .await
            .map_err(error)?;
    }
    Ok(StatusCode::OK)
}
