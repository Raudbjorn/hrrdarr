//! Upstream names and field shapes of auto tagging conditions. The native rules keep lists
//! where upstream holds one number, so a list with several values is sent as an array.
use super::*;
use crate::autotagging::{Condition, SchemaEntry};
use serde_json::Map;

/// Enum values by their upstream number.
type Numbers = &'static [(i64, &'static str)];
const SERIES_TYPES: Numbers = &[(0, "standard"), (1, "daily"), (2, "anime")];
const TV_STATUSES: Numbers = &[
    (-1, "deleted"),
    (0, "continuing"),
    (1, "ended"),
    (2, "upcoming"),
];
const MOVIE_STATUSES: Numbers = &[
    (-1, "deleted"),
    (0, "tba"),
    (1, "announced"),
    (2, "in_cinemas"),
    (3, "released"),
];

enum Shape {
    /// `min` and `max`, named alike on both sides.
    Range,
    /// The condition itself is the test; there is no field.
    Bare,
    Path,
    Words,
    Ids(&'static str),
    Enum(&'static str, Numbers),
}
fn shape(kind: &str, tv: bool) -> Shape {
    match kind {
        "year" | "runtime" => Shape::Range,
        "monitored" => Shape::Bare,
        "root_folder" => Shape::Path,
        "quality_profile" => Shape::Ids("qualityProfile"),
        "tag" if tv => Shape::Ids("seriesTag"),
        "tag" => Shape::Ids("movieTag"),
        "original_language" | "collection" => Shape::Ids("number"),
        "series_type" => Shape::Enum("value", SERIES_TYPES),
        "status" if tv => Shape::Enum("status", TV_STATUSES),
        "status" => Shape::Enum("status", MOVIE_STATUSES),
        _ => Shape::Words,
    }
}

/// `original_country` is `Original Country` for people and `OriginalCountrySpecification` in bodies.
pub(super) fn names(kind: &str) -> (String, String) {
    let words = kind
        .split('_')
        .map(|word| {
            let (first, rest) = word.split_at(1);
            first.to_ascii_uppercase() + rest
        })
        .collect::<Vec<_>>();
    (words.join(" "), words.concat() + "Specification")
}

fn refuse(property: &str, message: impl Into<String>) -> Failure {
    Failure::because(
        StatusCode::BAD_REQUEST,
        "invalid_field",
        message,
        Some(property),
    )
}
/// Upstream sends one value; a list is what this adapter returns for several.
fn list(value: Value) -> Vec<Value> {
    match value {
        Value::Array(values) => values,
        value => vec![value],
    }
}

pub(super) fn decode(
    schema: &[SchemaEntry],
    tv: bool,
    implementation: &str,
    mut fields: Map<String, Value>,
) -> Result<Condition> {
    let kind = schema
        .iter()
        .map(|entry| entry.implementation)
        .find(|kind| names(kind).1 == implementation)
        .ok_or_else(|| refuse("implementation", "Unsupported condition type"))?;
    let mut take = |key: &str| {
        fields
            .remove(key)
            .ok_or_else(|| refuse(key, format!("The field '{key}' is required")))
    };
    let mut native = Map::from_iter([("implementation".to_owned(), json!(kind))]);
    let property = match shape(kind, tv) {
        Shape::Range => {
            native.insert("min".into(), take("min")?);
            native.insert("max".into(), take("max")?);
            "min"
        }
        Shape::Bare => {
            native.insert("value".into(), json!(true));
            "value"
        }
        Shape::Path => {
            native.insert("path".into(), take("value")?);
            "value"
        }
        Shape::Words => {
            native.insert("values".into(), take("value")?);
            "value"
        }
        Shape::Ids(_) => {
            native.insert("values".into(), Value::Array(list(take("value")?)));
            "value"
        }
        Shape::Enum(key, numbers) => {
            let values = list(take(key)?)
                .iter()
                .map(|value| {
                    numbers
                        .iter()
                        .find(|(number, _)| value.as_i64() == Some(*number))
                        .map(|(_, name)| json!(name))
                        .ok_or_else(|| refuse(key, "Unsupported value"))
                })
                .collect::<Result<Vec<_>>>()?;
            native.insert("values".into(), Value::Array(values));
            key
        }
    };
    if !fields.is_empty() {
        return Err(Failure::unknown("field", fields.keys()));
    }
    serde_json::from_value(Value::Object(native)).map_err(|e| Failure::value(e).on(property))
}

/// Fields of a stored condition, or of an empty one for the schema.
pub(super) fn fields(entry: &SchemaEntry, tv: bool, condition: &Value) -> Vec<Value> {
    let field = |order: usize, name: &str, label: &str, kind: &str, value: Value| json!({"order":order,"name":name,"label":label,"type":kind,"value":value,"advanced":false});
    // One value is sent the way upstream does.
    let one = |values: Value| match values {
        Value::Array(mut values) if values.len() == 1 => values.remove(0),
        values => values,
    };
    let label = entry.fields.first().map_or("", |field| field.label);
    match shape(entry.implementation, tv) {
        Shape::Range => entry
            .fields
            .iter()
            .enumerate()
            .map(|(order, f)| {
                field(
                    order + 1,
                    f.name,
                    f.label,
                    "number",
                    condition[f.name].clone(),
                )
            })
            .collect(),
        Shape::Bare => vec![],
        Shape::Path => vec![field(
            1,
            "value",
            label,
            "rootFolder",
            condition["path"].clone(),
        )],
        Shape::Words => vec![field(1, "value", label, "tag", condition["values"].clone())],
        Shape::Ids(kind) => vec![field(
            1,
            "value",
            label,
            kind,
            one(condition["values"].clone()),
        )],
        Shape::Enum(key, numbers) => {
            let values = condition["values"].as_array().map(|values| {
                let number = |value: &Value| {
                    numbers
                        .iter()
                        .find(|(_, name)| value == name)
                        .map(|(number, _)| json!(number))
                };
                one(values.iter().filter_map(number).collect())
            });
            let mut field = field(1, key, label, "select", values.unwrap_or(Value::Null));
            field["selectOptions"] = numbers
                .iter()
                .enumerate()
                .map(|(order, (value, name))| json!({"order":order,"name":name,"value":value}))
                .collect();
            vec![field]
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::autotagging::schema;

    #[test]
    fn every_condition_survives_the_upstream_shape() {
        for media in [MediaDomain::Tv, MediaDomain::Movies] {
            let tv = media == MediaDomain::Tv;
            let schema = schema(media);
            for entry in &schema {
                let kind = entry.implementation;
                let samples = match shape(kind, tv) {
                    Shape::Range => vec![json!({"min":5,"max":9}), json!({"min":null,"max":9})],
                    Shape::Bare => vec![json!({"value":true})],
                    Shape::Path => vec![json!({"path":"/media"})],
                    Shape::Words => {
                        vec![json!({"values":["One"]}), json!({"values":["One","Two"]})]
                    }
                    Shape::Ids(_) => vec![json!({"values":[3]}), json!({"values":[3,4]})],
                    Shape::Enum(_, numbers) => vec![
                        json!({"values":[numbers[0].1]}),
                        json!({"values":[numbers[1].1,numbers[2].1]}),
                    ],
                };
                for mut stored in samples {
                    stored["implementation"] = json!(kind);
                    let wire = fields(entry, tv, &stored)
                        .into_iter()
                        .map(|mut f| {
                            let name = f["name"].as_str().unwrap().to_owned();
                            (name, f["value"].take())
                        })
                        .collect();
                    let back = decode(&schema, tv, &names(kind).1, wire).unwrap();
                    assert_eq!(serde_json::to_value(back).unwrap(), stored);
                }
            }
        }
    }
}
