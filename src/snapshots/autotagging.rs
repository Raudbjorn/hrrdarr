//! Import Sonarr and Radarr `AutoTagging` rules into per-domain `autotagging_rules`.
//! Remaps referenced tag and quality-profile IDs through `snapshot_mappings`; rules whose
//! specifications or references cannot be represented cleanly stay archived and reported in
//! `unsupported`. Never retroactively re-tags existing library items on import.
use super::*;
use crate::{
    api::MediaDomain,
    autotagging::{
        self as native, Condition, Flag, Input, IntegerValues, MAX_RULE_TAGS, MAX_RULES,
        MAX_SPECIFICATIONS, Range, RootFolderValue, SpecificationInput, TextValues,
    },
};
use serde_json::{Map, Value as Json};
use std::collections::BTreeSet;

const INVALID: ImportError = ImportError("invalid source auto-tagging rules");
const MAX_ID: i64 = 9_007_199_254_740_991;
const REQUIRED: &[&str] = &[
    "Id",
    "Name",
    "RemoveTagsAutomatically",
    "Tags",
    "Specifications",
];

#[derive(Default)]
pub(super) struct AutoTagPlan {
    rules: Vec<PendingRule>,
}

struct PendingRule {
    source_id: i64,
    name: String,
    remove_tags_automatically: bool,
    source_tag_ids: Vec<i64>,
    specifications: Vec<PendingSpec>,
}

struct PendingSpec {
    name: String,
    negate: bool,
    required: bool,
    condition: PendingCondition,
}

enum PendingCondition {
    Ready(Condition),
    QualityProfile(Vec<i64>),
    Tag(Vec<i64>),
}

fn consume(u: &mut Vec<Unsupported>, table: &str, fields: &[&str]) {
    for item in u.iter_mut().filter(|v| v.table == table) {
        item.columns.retain(|c| !fields.contains(&c.as_str()));
    }
    u.retain(|v| !v.columns.is_empty());
}

fn normalize_root_path(path: &str) -> Option<String> {
    let trimmed = path.trim();
    if !trimmed.starts_with('/')
        || trimmed.contains('\\')
        || trimmed.contains('\0')
        || trimmed.chars().any(char::is_control)
        || trimmed.split('/').any(|p| matches!(p, "." | ".."))
    {
        return None;
    }
    let normalized = format!(
        "/{}",
        trimmed
            .split('/')
            .filter(|p| !p.is_empty())
            .collect::<Vec<_>>()
            .join("/")
    );
    (normalized.len() >= 2 && normalized.len() <= 4096).then_some(normalized)
}

/// Extract specification fields from either SQLite object form (`{"value": ...}`) or V3 array form
/// (`[{"name": "value", "value": ...}]`).
fn extract_fields(raw: Option<&Json>) -> std::result::Result<Map<String, Json>, ()> {
    match raw {
        None | Some(Json::Null) => Ok(Map::new()),
        Some(Json::Object(map)) => Ok(map.clone()),
        Some(Json::Array(items)) => {
            let mut map = Map::new();
            for item in items {
                let obj = item.as_object().ok_or(())?;
                let name = obj.get("name").and_then(Json::as_str).ok_or(())?;
                let value = obj.get("value").cloned().unwrap_or(Json::Null);
                if map.insert(name.to_owned(), value).is_some() {
                    return Err(());
                }
            }
            Ok(map)
        }
        _ => Err(()),
    }
}

fn string_list(value: &Json) -> Option<Vec<String>> {
    match value {
        Json::String(s) => Some(vec![s.clone()]),
        Json::Array(items) => items
            .iter()
            .map(|v| v.as_str().map(str::to_owned))
            .collect(),
        _ => None,
    }
}

fn int_list(value: &Json) -> Option<Vec<i64>> {
    match value {
        Json::Number(n) => n.as_i64().map(|v| vec![v]),
        Json::Array(items) => items.iter().map(Json::as_i64).collect(),
        _ => None,
    }
}

fn opt_bound(value: Option<&Json>) -> std::result::Result<Option<i64>, ()> {
    match value {
        None | Some(Json::Null) => Ok(None),
        Some(Json::Number(n)) => n.as_i64().map(Some).ok_or(()),
        _ => Err(()),
    }
}

fn map_enum(value: &Json, table: &[(i64, &str)]) -> Option<Vec<String>> {
    let items: Vec<&Json> = match value {
        Json::Array(arr) => arr.iter().collect(),
        other => vec![other],
    };
    if items.is_empty() {
        return None;
    }
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let mapped = match item {
            Json::Number(n) => {
                let code = n.as_i64()?;
                table
                    .iter()
                    .find(|(c, _)| *c == code)
                    .map(|(_, name)| (*name).to_owned())?
            }
            Json::String(s) => {
                let normalized = s.trim().to_ascii_lowercase().replace(' ', "_");
                table
                    .iter()
                    .find(|(_, name)| *name == normalized)
                    .map(|(_, name)| (*name).to_owned())?
            }
            _ => return None,
        };
        out.push(mapped);
    }
    Some(out)
}

fn decode_spec(spec: &Json, tv: bool) -> std::result::Result<Option<PendingSpec>, ImportError> {
    let obj = spec.as_object().ok_or(INVALID)?;
    let name = obj
        .get("name")
        .and_then(Json::as_str)
        .filter(|s| !s.trim().is_empty() && s.len() <= 256 && !s.chars().any(char::is_control))
        .ok_or(INVALID)?
        .trim()
        .to_owned();
    let implementation = obj
        .get("implementation")
        .and_then(Json::as_str)
        .ok_or(INVALID)?;
    let negate = match obj.get("negate") {
        None => false,
        Some(Json::Bool(v)) => *v,
        _ => return Err(INVALID),
    };
    let required = match obj.get("required") {
        None => false,
        Some(Json::Bool(v)) => *v,
        _ => return Err(INVALID),
    };
    let mut fields = extract_fields(obj.get("fields")).map_err(|_| INVALID)?;
    let mut take = |key: &str| fields.remove(key);
    let condition = match implementation {
        "GenreSpecification" => {
            let Some(values) = take("value").and_then(|v| string_list(&v)) else {
                return Ok(None);
            };
            PendingCondition::Ready(Condition::Genre(TextValues { values }))
        }
        "KeywordSpecification" if !tv => {
            let Some(values) = take("value").and_then(|v| string_list(&v)) else {
                return Ok(None);
            };
            PendingCondition::Ready(Condition::Keyword(TextValues { values }))
        }
        "NetworkSpecification" if tv => {
            let Some(values) = take("value").and_then(|v| string_list(&v)) else {
                return Ok(None);
            };
            PendingCondition::Ready(Condition::Network(TextValues { values }))
        }
        "StudioSpecification" if !tv => {
            let Some(values) = take("value").and_then(|v| string_list(&v)) else {
                return Ok(None);
            };
            PendingCondition::Ready(Condition::Studio(TextValues { values }))
        }
        "CertificationSpecification" if !tv => {
            let Some(values) = take("value").and_then(|v| string_list(&v)) else {
                return Ok(None);
            };
            PendingCondition::Ready(Condition::Certification(TextValues { values }))
        }
        "OriginalCountrySpecification" if tv => {
            let Some(values) = take("value").and_then(|v| string_list(&v)) else {
                return Ok(None);
            };
            PendingCondition::Ready(Condition::OriginalCountry(TextValues { values }))
        }
        "YearSpecification" => {
            let (Ok(min), Ok(max)) = (
                opt_bound(take("min").as_ref()),
                opt_bound(take("max").as_ref()),
            ) else {
                return Ok(None);
            };
            PendingCondition::Ready(Condition::Year(Range { min, max }))
        }
        "RuntimeSpecification" => {
            let (Ok(min), Ok(max)) = (
                opt_bound(take("min").as_ref()),
                opt_bound(take("max").as_ref()),
            ) else {
                return Ok(None);
            };
            PendingCondition::Ready(Condition::Runtime(Range { min, max }))
        }
        "RootFolderSpecification" => {
            let Some(path) = take("value")
                .and_then(|v| v.as_str().map(str::to_owned))
                .and_then(|p| normalize_root_path(&p))
            else {
                return Ok(None);
            };
            PendingCondition::Ready(Condition::RootFolder(RootFolderValue { path }))
        }
        "OriginalLanguageSpecification" => {
            let Some(values) = take("value").and_then(|v| int_list(&v)) else {
                return Ok(None);
            };
            PendingCondition::Ready(Condition::OriginalLanguage(IntegerValues { values }))
        }
        "QualityProfileSpecification" => {
            let Some(values) = take("value").and_then(|v| int_list(&v)) else {
                return Ok(None);
            };
            if values.is_empty() || values.iter().any(|id| !(1..=MAX_ID).contains(id)) {
                return Ok(None);
            }
            PendingCondition::QualityProfile(values)
        }
        "SeriesTypeSpecification" if tv => {
            let table = [(0, "standard"), (1, "daily"), (2, "anime")];
            let Some(values) = take("value").and_then(|v| map_enum(&v, &table)) else {
                return Ok(None);
            };
            PendingCondition::Ready(Condition::SeriesType(TextValues { values }))
        }
        "StatusSpecification" => {
            let table: &[(i64, &str)] = if tv {
                &[
                    (-1, "deleted"),
                    (0, "continuing"),
                    (1, "ended"),
                    (2, "upcoming"),
                ]
            } else {
                &[
                    (-1, "deleted"),
                    (0, "tba"),
                    (1, "announced"),
                    (2, "in_cinemas"),
                    (3, "released"),
                ]
            };
            let raw_val = take("status").or_else(|| take("value"));
            let Some(values) = raw_val.and_then(|v| map_enum(&v, table)) else {
                return Ok(None);
            };
            PendingCondition::Ready(Condition::Status(TextValues { values }))
        }
        "MinimumAvailabilitySpecification" if !tv => {
            let table = [
                (-1, "tba"),
                (0, "tba"),
                (1, "announced"),
                (2, "in_cinemas"),
                (3, "released"),
            ];
            let Some(values) = take("value").and_then(|v| map_enum(&v, &table)) else {
                return Ok(None);
            };
            PendingCondition::Ready(Condition::MinimumAvailability(TextValues { values }))
        }
        "MonitoredSpecification" => {
            let value = match take("value") {
                None | Some(Json::Null) => true,
                Some(Json::Bool(v)) => v,
                _ => return Ok(None),
            };
            PendingCondition::Ready(Condition::Monitored(Flag { value }))
        }
        "CollectionSpecification" if !tv => {
            let Some(values) = take("value").and_then(|v| int_list(&v)) else {
                return Ok(None);
            };
            PendingCondition::Ready(Condition::Collection(IntegerValues { values }))
        }
        "TagSpecification" => {
            let Some(values) = take("value").and_then(|v| int_list(&v)) else {
                return Ok(None);
            };
            if values.is_empty() || values.iter().any(|id| !(1..=MAX_ID).contains(id)) {
                return Ok(None);
            }
            PendingCondition::Tag(values)
        }
        _ => return Ok(None),
    };
    // Any remaining non-null/non-empty field means upstream semantics we cannot preserve faithfully.
    if fields
        .values()
        .any(|v| !v.is_null() && !matches!(v, Json::String(s) if s.is_empty()))
    {
        return Ok(None);
    }
    Ok(Some(PendingSpec {
        name,
        negate,
        required,
        condition,
    }))
}

pub(super) fn read(
    source: &Source,
    app: Application,
    u: &mut Vec<Unsupported>,
) -> Result<AutoTagPlan> {
    let Some(table) = source.tables.get("AutoTagging") else {
        return Ok(AutoTagPlan::default());
    };
    if REQUIRED
        .iter()
        .any(|col| !table.columns.iter().any(|actual| actual == col))
    {
        return Err(INVALID);
    }
    if table.rows.len() > MAX_RULES {
        return Err(ImportError("source auto-tagging rules exceed 256 entries"));
    }
    consume(u, "AutoTagging", REQUIRED);
    let tv = matches!(app, Application::Sonarr);
    let mut seen_ids = BTreeSet::new();
    let mut seen_names = BTreeSet::new();
    let mut rules = Vec::new();
    for row in &table.rows {
        let source_id = positive(row, "Id")?;
        if source_id > MAX_ID || !seen_ids.insert(source_id) {
            return Err(INVALID);
        }
        let name = text(row, "Name")?.trim().to_owned();
        if name.len() > 256
            || name.chars().any(char::is_control)
            || !seen_names.insert(name.clone())
        {
            return Err(INVALID);
        }
        let remove_tags_automatically = boolean(row, "RemoveTagsAutomatically")? == 1;
        let raw_tags = text(row, "Tags")?;
        let parsed_tags: Json = serde_json::from_str(raw_tags).map_err(|_| INVALID)?;
        let Some(tag_values) = parsed_tags.as_array() else {
            return Err(INVALID);
        };
        if tag_values.is_empty() || tag_values.len() > MAX_RULE_TAGS {
            profiles::issue(
                u,
                "AutoTagging",
                "Tags (empty or oversized tag assignment; rule not reconstructed)",
            );
            continue;
        }
        let mut source_tag_ids = Vec::with_capacity(tag_values.len());
        let mut tags_ok = true;
        for val in tag_values {
            match val.as_i64() {
                Some(id) if (1..=MAX_ID).contains(&id) => source_tag_ids.push(id),
                _ => {
                    tags_ok = false;
                    break;
                }
            }
        }
        if !tags_ok {
            return Err(INVALID);
        }
        let raw_specs = text(row, "Specifications")?;
        let parsed_specs: Json = serde_json::from_str(raw_specs).map_err(|_| INVALID)?;
        let Some(spec_array) = parsed_specs.as_array() else {
            return Err(INVALID);
        };
        if spec_array.is_empty() || spec_array.len() > MAX_SPECIFICATIONS {
            profiles::issue(
                u,
                "AutoTagging",
                "Specifications (empty or oversized specification list; rule not reconstructed)",
            );
            continue;
        }
        let mut specifications = Vec::with_capacity(spec_array.len());
        let mut supported = true;
        for spec in spec_array {
            match decode_spec(spec, tv)? {
                Some(decoded) => specifications.push(decoded),
                None => {
                    supported = false;
                    break;
                }
            }
        }
        if !supported {
            profiles::issue(
                u,
                "AutoTagging",
                "Specifications (unsupported specification; rule not reconstructed)",
            );
            continue;
        }
        rules.push(PendingRule {
            source_id,
            name,
            remove_tags_automatically,
            source_tag_ids,
            specifications,
        });
    }
    Ok(AutoTagPlan { rules })
}

fn rule_equals(existing: &native::Rule, wanted: &Input) -> bool {
    existing.name == wanted.name
        && existing.remove_tags_automatically == wanted.remove_tags_automatically
        && existing.tag_ids == wanted.tag_ids
        && existing.specifications.len() == wanted.specifications.len()
        && existing
            .specifications
            .iter()
            .zip(&wanted.specifications)
            .all(|(a, b)| {
                a.name == b.name
                    && a.negate == b.negate
                    && a.required == b.required
                    && a.condition == b.condition
            })
}

pub(super) async fn write(c: &Connection, plan: &AutoTagPlan, report: &mut Report) -> Result<()> {
    if plan.rules.is_empty() {
        return Ok(());
    }
    if c.query(
        "SELECT 1 FROM sqlite_schema WHERE type='table' AND name='autotagging_rules'",
        (),
    )
    .await?
    .next()
    .await?
    .is_none()
    {
        return Ok(());
    }
    let app = report.application.name();
    let domain = if matches!(report.application, Application::Sonarr) {
        MediaDomain::Tv
    } else {
        MediaDomain::Movies
    };
    let domain_name = match domain {
        MediaDomain::Tv => "tv",
        MediaDomain::Movies => "movies",
    };
    let mut tag_map = BTreeMap::new();
    let mut rows = c
        .query(
            "SELECT m.source_id,t.id FROM snapshot_mappings m JOIN tags t ON t.id=m.destination_id AND t.media_type=? WHERE m.application=? AND m.fingerprint=? AND m.destination_table='tags'",
            params![domain_name, app, report.fingerprint.as_str()],
        )
        .await?;
    while let Some(r) = rows.next().await? {
        tag_map.insert(r.get::<i64>(0)?, r.get::<i64>(1)?);
    }
    drop(rows);
    let mut profile_map = BTreeMap::new();
    let mut rows = c
        .query(
            "SELECT m.source_id,p.id FROM snapshot_mappings m JOIN quality_profiles p ON p.id=m.destination_id AND p.media_type=? WHERE m.application=? AND m.fingerprint=? AND m.destination_table='quality_profiles'",
            params![domain_name, app, report.fingerprint.as_str()],
        )
        .await?;
    while let Some(r) = rows.next().await? {
        profile_map.insert(r.get::<i64>(0)?, r.get::<i64>(1)?);
    }
    drop(rows);

    for pending in &plan.rules {
        let Some(tag_ids) = pending
            .source_tag_ids
            .iter()
            .map(|id| tag_map.get(id).copied())
            .collect::<Option<Vec<_>>>()
        else {
            profiles::issue(
                &mut report.unsupported,
                "AutoTagging",
                "Tags (unmapped source tag; rule not reconstructed)",
            );
            continue;
        };
        let mut specs = Vec::with_capacity(pending.specifications.len());
        let mut resolved = true;
        for spec in &pending.specifications {
            let condition = match &spec.condition {
                PendingCondition::Ready(cond) => cond.clone(),
                PendingCondition::QualityProfile(ids) => {
                    let Some(mapped) = ids
                        .iter()
                        .map(|id| profile_map.get(id).copied())
                        .collect::<Option<Vec<_>>>()
                    else {
                        resolved = false;
                        break;
                    };
                    Condition::QualityProfile(IntegerValues { values: mapped })
                }
                PendingCondition::Tag(ids) => {
                    let Some(mapped) = ids
                        .iter()
                        .map(|id| tag_map.get(id).copied())
                        .collect::<Option<Vec<_>>>()
                    else {
                        resolved = false;
                        break;
                    };
                    Condition::Tag(IntegerValues { values: mapped })
                }
            };
            specs.push(SpecificationInput {
                name: spec.name.clone(),
                negate: spec.negate,
                required: spec.required,
                condition,
            });
        }
        if !resolved {
            profiles::issue(
                &mut report.unsupported,
                "AutoTagging",
                "Specifications (unmapped tag or quality profile; rule not reconstructed)",
            );
            continue;
        }
        let Ok(input) = native::normalize(
            domain,
            &Input {
                name: pending.name.clone(),
                remove_tags_automatically: pending.remove_tags_automatically,
                tag_ids,
                specifications: specs,
            },
        ) else {
            profiles::issue(
                &mut report.unsupported,
                "AutoTagging",
                "Specifications (unrepresentable condition values; rule not reconstructed)",
            );
            continue;
        };
        let prior = c
            .query(
                "SELECT destination_id FROM snapshot_mappings WHERE application=? AND fingerprint=? AND destination_table='autotagging_rules' AND source_id=?",
                params![app, report.fingerprint.as_str(), pending.source_id],
            )
            .await?
            .next()
            .await?
            .map(|r| r.get::<i64>(0))
            .transpose()?;
        let existing_id = c
            .query(
                "SELECT id FROM autotagging_rules WHERE media_type=? AND name=?",
                params![domain_name, input.name.clone()],
            )
            .await?
            .next()
            .await?
            .map(|r| r.get::<i64>(0))
            .transpose()?;
        let id = match (prior, existing_id) {
            (_, Some(dest_id)) if prior.is_none_or(|p| p == dest_id) => {
                let Some(existing) = native::load_rules(c, domain, Some(dest_id))
                    .await
                    .map_err(|_| INVALID)?
                    .into_iter()
                    .next()
                else {
                    report.conflicts += 1;
                    continue;
                };
                if rule_equals(&existing, &input) {
                    report.duplicates += 1;
                    dest_id
                } else {
                    report.conflicts += 1;
                    continue;
                }
            }
            (None, None) => {
                let count: i64 = c
                    .query(
                        "SELECT count(*) FROM autotagging_rules WHERE media_type=?",
                        [domain_name],
                    )
                    .await?
                    .next()
                    .await?
                    .ok_or(INVALID)?
                    .get(0)?;
                if count as usize >= MAX_RULES {
                    report.conflicts += 1;
                    continue;
                }
                c.execute(
                    "INSERT INTO autotagging_rules(media_type,name,remove_tags_automatically) VALUES(?,?,?)",
                    params![
                        domain_name,
                        input.name.clone(),
                        i64::from(input.remove_tags_automatically)
                    ],
                )
                .await?;
                let id = c.last_insert_rowid();
                native::write_rule(c, domain, id, &input)
                    .await
                    .map_err(|_| INVALID)?;
                report.mapped += 1;
                id
            }
            _ => {
                report.conflicts += 1;
                continue;
            }
        };
        c.execute(
            "INSERT INTO snapshot_mappings(application,fingerprint,destination_table,source_id,destination_id) VALUES(?,?,'autotagging_rules',?,?) ON CONFLICT DO NOTHING",
            params![app, report.fingerprint.as_str(), pending.source_id, id],
        )
        .await?;
    }
    Ok(())
}
