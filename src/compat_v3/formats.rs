//! Custom-format wire fields are metadata plus one typed value per condition
//! parameter. Native validation, bounded regex preparation and writes stay shared.
use super::*;
use crate::{
    custom_formats as native,
    db::custom_formats::{Condition as C, Specification},
};
use axum::{
    Extension,
    extract::{Path, State, rejection::JsonRejection},
    http::{HeaderMap, header::IF_MATCH},
};
use serde::Deserialize;
use std::collections::BTreeMap;

fn invalid() -> Failure {
    Failure::new(StatusCode::BAD_REQUEST)
}
type Body<T> = std::result::Result<Json<T>, JsonRejection>;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Format {
    id: Option<i32>,
    #[serde(default)]
    revision: Option<String>,
    name: String,
    // Upstream binds an absent flag to false.
    #[serde(default)]
    include_custom_format_when_renaming: bool,
    #[serde(default)]
    specifications: Vec<Spec>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Spec {
    name: String,
    implementation: String,
    #[serde(default)]
    negate: bool,
    #[serde(default)]
    required: bool,
    #[serde(default)]
    fields: Vec<Field>,
    // These are display metadata supplied by the schema, never evaluator inputs.
    #[serde(rename = "implementationName")]
    _implementation_name: Option<String>,
    #[serde(rename = "infoLink")]
    _info_link: Option<String>,
    #[serde(rename = "id")]
    _id: Option<i32>,
    #[serde(rename = "presets")]
    _presets: Option<Vec<Value>>,
}
#[derive(Deserialize)]
struct Field {
    name: String,
    value: Value,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Batch {
    ids: Vec<i32>,
    include_custom_format_when_renaming: Option<bool>,
}
fn take<T: serde::de::DeserializeOwned>(
    fields: &mut BTreeMap<String, Value>,
    key: &str,
) -> Result<T> {
    let value = fields
        .remove(key)
        .ok_or_else(|| refuse(key, format!("The field '{key}' is required")))?;
    serde_json::from_value(value).map_err(|e| Failure::value(e).on(key))
}
/// Guides and sync tools leave out fields that keep their upstream default.
fn take_or_default<T: serde::de::DeserializeOwned + Default>(
    fields: &mut BTreeMap<String, Value>,
    key: &str,
) -> Result<T> {
    if fields.contains_key(key) {
        take(fields, key)
    } else {
        Ok(T::default())
    }
}
fn refuse(property: &str, message: String) -> Failure {
    Failure::because(
        StatusCode::BAD_REQUEST,
        "invalid_field",
        message,
        Some(property),
    )
}
impl Spec {
    fn convert(self) -> Result<Specification> {
        let name: String = self
            .name
            .chars()
            .filter(|c| !c.is_control())
            .take(64)
            .collect();
        self.condition()
            .map_err(|failure| failure.within(&format!("Condition '{name}'")))
    }
    fn condition(self) -> Result<Specification> {
        let mut fields = BTreeMap::new();
        for field in self.fields {
            if fields.insert(field.name, field.value).is_some() {
                return Err(refuse("fields", "A field is given twice".into()));
            }
        }
        let condition = match self.implementation.as_str() {
            "ReleaseTitleSpecification" => C::ReleaseTitle {
                pattern: take(&mut fields, "value")?,
            },
            "ReleaseGroupSpecification" => C::ReleaseGroup {
                pattern: take(&mut fields, "value")?,
            },
            "EditionSpecification" => C::Edition {
                pattern: take(&mut fields, "value")?,
            },
            "LanguageSpecification" => C::Language {
                value: take(&mut fields, "value")?,
                except_language: take_or_default(&mut fields, "exceptLanguage")?,
            },
            "SizeSpecification" => C::Size {
                min_gib: take_or_default(&mut fields, "min")?,
                max_gib: take(&mut fields, "max")?,
            },
            "YearSpecification" => C::Year {
                min: take(&mut fields, "min")?,
                max: take(&mut fields, "max")?,
            },
            "SourceSpecification" => C::Source {
                value: take(&mut fields, "value")?,
            },
            "ResolutionSpecification" => C::Resolution {
                value: take(&mut fields, "value")?,
            },
            "QualityModifierSpecification" => C::QualityModifier {
                value: take(&mut fields, "value")?,
            },
            "IndexerFlagSpecification" => C::IndexerFlag {
                value: take(&mut fields, "value")?,
            },
            "ReleaseTypeSpecification" => C::ReleaseType {
                value: take(&mut fields, "value")?,
            },
            _ => {
                return Err(refuse(
                    "implementation",
                    "Unsupported condition type".into(),
                ));
            }
        };
        if !fields.is_empty() {
            return Err(Failure::unknown("field", fields.keys()));
        }
        Ok(Specification {
            name: self.name,
            negate: self.negate,
            required: self.required,
            condition,
        })
    }
}

fn field(name: &str, value: Value, kind: &str, order: usize, label: &str) -> Value {
    json!({"name":name,"label":label,"value":value,"type":kind,"order":order,"advanced":false})
}

/// The reference's presentation of one condition kind: its implementation, the
/// name it shows and the labels of its fields.
fn presentation(
    condition: &C,
) -> (
    &'static str,
    &'static str,
    &'static str,
    Option<&'static str>,
) {
    match condition {
        C::ReleaseTitle { .. } => (
            "ReleaseTitleSpecification",
            "Release Title",
            "Regular Expression",
            None,
        ),
        C::ReleaseGroup { .. } => (
            "ReleaseGroupSpecification",
            "Release Group",
            "Regular Expression",
            None,
        ),
        C::Edition { .. } => (
            "EditionSpecification",
            "Edition",
            "Regular Expression",
            None,
        ),
        C::Language { .. } => (
            "LanguageSpecification",
            "Language",
            "Language",
            Some("Except Language"),
        ),
        C::Size { .. } => (
            "SizeSpecification",
            "Size",
            "Minimum Size",
            Some("Maximum Size"),
        ),
        C::Year { .. } => (
            "YearSpecification",
            "Year",
            "Minimum Year",
            Some("Maximum Year"),
        ),
        C::Source { .. } => ("SourceSpecification", "Source", "Source", None),
        C::Resolution { .. } => ("ResolutionSpecification", "Resolution", "Resolution", None),
        C::QualityModifier { .. } => (
            "QualityModifierSpecification",
            "Quality Modifier",
            "Quality Modifier",
            None,
        ),
        C::IndexerFlag { .. } => ("IndexerFlagSpecification", "Indexer Flag", "Flag", None),
        C::ReleaseType { .. } => (
            "ReleaseTypeSpecification",
            "Release Type",
            "Release Type",
            None,
        ),
    }
}

/// The reference's documentation link for the conditions of this application.
fn info_link(app: &Application) -> &'static str {
    if app.is_tv() {
        "https://wiki.servarr.com/sonarr/settings#custom-formats-2"
    } else {
        "https://wiki.servarr.com/radarr/settings#custom-formats-2"
    }
}
fn specification(spec: &Specification, choices: Option<&[native::Choice]>, link: &str) -> Value {
    let (implementation, implementation_name, label, extra) = presentation(&spec.condition);
    let single = |v: i32| vec![field("value", json!(v), "select", 0, label)];
    let pattern = |v: &str| vec![field("value", json!(v), "textbox", 0, label)];
    let mut fields = match &spec.condition {
        C::ReleaseTitle { pattern: v } => pattern(v),
        C::ReleaseGroup { pattern: v } => pattern(v),
        C::Edition { pattern: v } => pattern(v),
        C::Language {
            value,
            except_language,
        } => vec![
            field("value", json!(value), "select", 0, label),
            field(
                "exceptLanguage",
                json!(except_language),
                "checkbox",
                1,
                extra.unwrap_or(label),
            ),
        ],
        C::Size { min_gib, max_gib } => vec![
            field("min", json!(min_gib), "number", 0, label),
            field("max", json!(max_gib), "number", 1, extra.unwrap_or(label)),
        ],
        C::Year { min, max } => vec![
            field("min", json!(min), "number", 0, label),
            field("max", json!(max), "number", 1, extra.unwrap_or(label)),
        ],
        C::Source { value } => single(*value),
        C::Resolution { value } => single(*value),
        C::QualityModifier { value } => single(*value),
        C::IndexerFlag { value } => single(*value),
        C::ReleaseType { value } => single(*value),
    };
    if let Some(values) = choices {
        fields[0]["selectOptions"] = Value::Array(
            values
                .iter()
                .enumerate()
                .map(|(i, v)| json!({"order":i,"name":v.label,"value":v.value}))
                .collect(),
        );
    }
    if implementation == "SizeSpecification" {
        for f in &mut fields {
            f["isFloat"] = json!(true);
            f["unit"] = json!("GB");
        }
    }
    json!({"implementation":implementation,"implementationName":implementation_name,"infoLink":link,
        "name":spec.name,"required":spec.required,"negate":spec.negate,"fields":fields})
}
fn output(format: native::Format, link: &str) -> Result<Value> {
    let def = format.definition;
    let specs = def
        .specifications
        .iter()
        .map(|spec| specification(spec, None, link))
        .collect::<Vec<_>>();
    Ok(
        json!({"id":wire_id(format.id)?,"name":def.name,"includeCustomFormatWhenRenaming":def.include_when_renaming,"specifications":specs}),
    )
}

pub(super) async fn schema(State(app): State<Application>) -> Result {
    let media = app.media().to_owned();
    let link = info_link(&app);
    let Json(schema) = native::schema(State(app.db.clone()), Extension(media))
        .await
        .map_err(Failure::native)?;
    let mut result = Vec::new();
    for condition in schema.conditions {
        let key = native::condition_kind(&condition);
        let mut item = specification(
            &Specification {
                name: key.replace('_', " "),
                negate: false,
                required: false,
                condition,
            },
            schema.choices.get(key).map(Vec::as_slice),
            link,
        );
        let presets = schema
            .presets
            .get(key)
            .into_iter()
            .flatten()
            .map(|p| {
                let mut preset = specification(&p.specification, None, link);
                preset["name"] = json!(p.label);
                preset
            })
            .collect();
        item["presets"] = Value::Array(presets);
        result.push(item);
    }
    Ok(Json(Value::Array(result)))
}
fn id(raw: &str) -> Result<i64> {
    let id = parse_id(raw)?;
    if id <= 0 {
        return Err(invalid());
    }
    Ok(i64::from(id))
}
pub(super) async fn read(
    State(app): State<Application>,
    path: Option<Path<String>>,
) -> Result<(HeaderMap, Json<Value>)> {
    let selected = path.map(|Path(raw)| id(&raw)).transpose()?;
    let all = native::catalog(&*app.db.connect().await?, app.domain)
        .await
        .map_err(Failure::native)?;
    let link = info_link(&app);
    if let Some(id) = selected {
        let format = all.into_iter().find(|v| v.id == id).ok_or_else(missing)?;
        let headers =
            catalog::etag_header(&app, "customformat", wire_id(format.id)?, &format.revision)?;
        return Ok((headers, Json(output(format, link)?)));
    }
    Ok((
        HeaderMap::new(),
        Json(Value::Array(
            all.into_iter()
                .map(|format| output(format, link))
                .collect::<Result<Vec<_>>>()?,
        )),
    ))
}
pub(super) async fn save(
    State(app): State<Application>,
    path: Option<Path<String>>,
    headers: HeaderMap,
    body: Body<Format>,
) -> Result<(StatusCode, HeaderMap, Json<Value>)> {
    let Json(input) = body.map_err(Failure::json)?;
    let selected = path.map(|Path(raw)| id(&raw)).transpose()?;
    if selected.is_none() {
        catalog::reject_if_match_on_create(&headers)?;
        if input.revision.is_some() {
            return Err(invalid());
        }
    }
    if input
        .id
        .is_some_and(|v| i64::from(v) != selected.unwrap_or(0))
    {
        return Err(invalid());
    }
    let supplied_revision = input.revision;
    let definition = native::Input {
        name: input.name,
        include_when_renaming: input.include_custom_format_when_renaming,
        specifications: input
            .specifications
            .into_iter()
            .map(Spec::convert)
            .collect::<Result<Vec<_>>>()?,
    };
    let expected_revision = if let Some(target_id) = selected {
        let current = native::catalog(&*app.db.connect().await?, app.domain)
            .await
            .map_err(Failure::native)?
            .into_iter()
            .find(|v| v.id == target_id)
            .ok_or_else(missing)?;
        let expected_etag = catalog::entity_etag(
            &app,
            "customformat",
            wire_id(current.id)?,
            &current.revision,
        )?;
        catalog::check_if_match(&headers, &expected_etag)?;
        Some(supplied_revision.unwrap_or(current.revision))
    } else {
        None
    };
    let saved = native::save_bounded(
        &app.db,
        app.domain,
        selected,
        definition,
        i64::from(i32::MAX),
        expected_revision.as_deref(),
    )
    .await
    .map_err(Failure::native)?;
    let out_headers =
        catalog::etag_header(&app, "customformat", wire_id(saved.id)?, &saved.revision)?;
    Ok((
        if selected.is_some() {
            StatusCode::ACCEPTED
        } else {
            StatusCode::CREATED
        },
        out_headers,
        Json(output(saved, info_link(&app))?),
    ))
}
async fn change(app: &Application, body: Batch, delete: bool) -> Result<Vec<native::Format>> {
    let input = native::Bulk {
        ids: body.ids.into_iter().map(i64::from).collect(),
        include_when_renaming: body.include_custom_format_when_renaming,
    };
    native::mutate(&app.db, app.domain, input, delete)
        .await
        .map_err(Failure::native)
}
pub(super) async fn update_many(
    State(app): State<Application>,
    body: Body<Batch>,
) -> Result<(StatusCode, Json<Value>)> {
    let Json(input) = body.map_err(Failure::json)?;
    if input.include_custom_format_when_renaming.is_none() {
        return Err(invalid());
    }
    let changed = change(&app, input, false).await?;
    Ok((
        if app.is_tv() {
            StatusCode::ACCEPTED
        } else {
            StatusCode::OK
        },
        Json(Value::Array(
            changed
                .into_iter()
                .map(|format| output(format, info_link(&app)))
                .collect::<Result<Vec<_>>>()?,
        )),
    ))
}
pub(super) async fn remove_many(State(app): State<Application>, body: Body<Batch>) -> Result {
    let Json(input) = body.map_err(Failure::json)?;
    change(&app, input, true).await?;
    Ok(Json(json!({})))
}
pub(super) async fn remove(
    State(app): State<Application>,
    Path(raw): Path<String>,
    headers: HeaderMap,
) -> Result<StatusCode> {
    let target_id = id(&raw)?;
    if headers.contains_key(IF_MATCH) {
        let current = native::catalog(&*app.db.connect().await?, app.domain)
            .await
            .map_err(Failure::native)?
            .into_iter()
            .find(|v| v.id == target_id)
            .ok_or_else(missing)?;
        let expected_etag = catalog::entity_etag(
            &app,
            "customformat",
            wire_id(current.id)?,
            &current.revision,
        )?;
        catalog::check_if_match(&headers, &expected_etag)?;
    }
    native::mutate(
        &app.db,
        app.domain,
        native::Bulk {
            ids: vec![target_id],
            include_when_renaming: None,
        },
        true,
    )
    .await
    .map_err(Failure::native)?;
    Ok(StatusCode::OK)
}
