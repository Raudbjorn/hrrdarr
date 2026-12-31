//! AutoTagging (api.002): per-domain rules that add (and optionally remove) tags from library items
//! using stored catalog facts. Every `required` specification must match, as must at least one
//! optional specification of each optional type present. A fact that is unknown
//! (NULL) never matches, even when the specification is negated: absence of evidence is not evidence.
//! Rules are applied inside the caller's transaction on add, metadata refresh and library update.
use crate::{
    api::MediaDomain,
    db::Database,
    qualities::{Error, Result, invalid},
};
use axum::{
    Extension, Json, Router,
    extract::{DefaultBodyLimit, Path, State, rejection::JsonRejection},
    http::StatusCode,
    routing::get,
};
use libsql::{Connection, params};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    sync::Arc,
};

pub const MAX_RULES: usize = 256;
pub const MAX_SPECIFICATIONS: usize = 64;
pub const MAX_RULE_TAGS: usize = 64;
const MAX_VALUES: usize = 64;
const MAX_TEXT_BYTES: usize = 256;
const MAX_ID: i64 = 9_007_199_254_740_991;
const MAX_YEAR: i64 = 9999;
const MAX_RUNTIME_MINUTES: i64 = 10_080;
const MAX_BODY_BYTES: usize = 64 * 1024;
const MAX_ASSIGNED_TAGS: usize = crate::tags::MAX_ASSIGNMENTS;

const TV_STATUSES: [&str; 4] = ["continuing", "ended", "upcoming", "deleted"];
const MOVIE_STATUSES: [&str; 5] = ["tba", "announced", "in_cinemas", "released", "deleted"];
const SERIES_TYPES: [&str; 3] = ["standard", "daily", "anime"];
const AVAILABILITIES: [&str; 4] = ["tba", "announced", "in_cinemas", "released"];

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
#[ts(rename = "AutoTagTextValues")]
pub struct TextValues {
    pub values: Vec<String>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
#[ts(rename = "AutoTagIntegerValues")]
pub struct IntegerValues {
    pub values: Vec<i64>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
#[ts(rename = "AutoTagRange", optional_fields = nullable)]
pub struct Range {
    pub min: Option<i64>,
    pub max: Option<i64>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
#[ts(rename = "AutoTagRootFolder")]
pub struct RootFolderValue {
    pub path: String,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
#[ts(rename = "AutoTagFlag")]
pub struct Flag {
    pub value: bool,
}

/// Matching is case-insensitive for text; text lists match when any value equals the fact.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
#[serde(tag = "implementation", rename_all = "snake_case")]
#[ts(rename = "AutoTagCondition")]
pub enum Condition {
    Genre(TextValues),
    Keyword(TextValues),
    Network(TextValues),
    Studio(TextValues),
    Certification(TextValues),
    OriginalCountry(TextValues),
    Year(Range),
    Runtime(Range),
    RootFolder(RootFolderValue),
    OriginalLanguage(IntegerValues),
    QualityProfile(IntegerValues),
    SeriesType(TextValues),
    Status(TextValues),
    MinimumAvailability(TextValues),
    Monitored(Flag),
    Collection(IntegerValues),
    /// Tags the item already has when the rules run.
    Tag(IntegerValues),
}
impl Condition {
    fn allowed(&self, d: MediaDomain) -> bool {
        match self {
            Self::Network(_) | Self::OriginalCountry(_) | Self::SeriesType(_) => {
                d == MediaDomain::Tv
            }
            Self::Keyword(_)
            | Self::Studio(_)
            | Self::Certification(_)
            | Self::MinimumAvailability(_)
            | Self::Collection(_) => d == MediaDomain::Movies,
            _ => true,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
#[ts(rename = "AutoTagSpecificationInput")]
pub struct SpecificationInput {
    pub name: String,
    pub negate: bool,
    pub required: bool,
    pub condition: Condition,
}
#[derive(Clone, Debug, Serialize, ts_rs::TS)]
#[ts(rename = "AutoTagSpecification")]
pub struct Specification {
    pub id: i64,
    pub name: String,
    pub negate: bool,
    pub required: bool,
    pub condition: Condition,
}
#[derive(Clone, Debug, Serialize, Deserialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
#[ts(rename = "AutoTagInput")]
pub struct Input {
    pub name: String,
    pub remove_tags_automatically: bool,
    pub tag_ids: Vec<i64>,
    pub specifications: Vec<SpecificationInput>,
}
#[derive(Deserialize, ts_rs::TS)]
#[ts(rename = "AutoTagUpdate")]
pub(crate) struct Update {
    revision: String,
    #[serde(flatten)]
    input: Input,
}
#[derive(Clone, Debug, Serialize, ts_rs::TS)]
#[ts(rename = "AutoTag")]
pub struct Rule {
    pub revision: String,
    pub id: i64,
    pub media_type: MediaDomain,
    pub name: String,
    pub remove_tags_automatically: bool,
    pub tag_ids: Vec<i64>,
    pub specifications: Vec<Specification>,
}

#[derive(Clone, Copy, Debug, Serialize, ts_rs::TS)]
#[serde(rename_all = "snake_case")]
#[ts(rename = "AutoTagFieldKind")]
pub enum FieldKind {
    TextList,
    IntegerList,
    Integer,
    Text,
    Boolean,
    EnumList,
}
#[derive(Clone, Debug, Serialize, ts_rs::TS)]
#[ts(rename = "AutoTagSchemaField")]
pub struct SchemaField {
    pub name: &'static str,
    pub label: &'static str,
    pub kind: FieldKind,
    pub required: bool,
    pub options: Vec<&'static str>,
}
#[derive(Clone, Debug, Serialize, ts_rs::TS)]
#[ts(rename = "AutoTagSchemaEntry")]
pub struct SchemaEntry {
    pub implementation: &'static str,
    pub label: &'static str,
    pub fields: Vec<SchemaField>,
}

fn field(
    name: &'static str,
    label: &'static str,
    kind: FieldKind,
    options: &[&'static str],
) -> SchemaField {
    SchemaField {
        name,
        label,
        kind,
        required: !matches!(name, "min" | "max"),
        options: options.to_vec(),
    }
}
/// Implementations offered for a domain.
pub fn schema(d: MediaDomain) -> Vec<SchemaEntry> {
    use FieldKind::*;
    let statuses: &[&str] = if d == MediaDomain::Tv {
        &TV_STATUSES
    } else {
        &MOVIE_STATUSES
    };
    let mut all = vec![
        (
            "genre",
            "Genre",
            vec![field("values", "Genres", TextList, &[])],
        ),
        (
            "keyword",
            "Keyword",
            vec![field("values", "Keywords", TextList, &[])],
        ),
        (
            "network",
            "Network",
            vec![field("values", "Networks", TextList, &[])],
        ),
        (
            "certification",
            "Certification",
            vec![field("values", "Certifications", TextList, &[])],
        ),
        (
            "studio",
            "Studio",
            vec![field("values", "Studios", TextList, &[])],
        ),
        (
            "original_country",
            "Original country",
            vec![field(
                "values",
                "ISO 3166 alpha-3 codes (for example ISL)",
                TextList,
                &[],
            )],
        ),
        (
            "year",
            "Year",
            vec![
                field("min", "From year", Integer, &[]),
                field("max", "To year", Integer, &[]),
            ],
        ),
        (
            "runtime",
            "Runtime (minutes)",
            vec![
                field("min", "Minimum", Integer, &[]),
                field("max", "Maximum", Integer, &[]),
            ],
        ),
        (
            "root_folder",
            "Root folder",
            vec![field("path", "Root folder path", Text, &[])],
        ),
        (
            "original_language",
            "Original language",
            vec![field("values", "Language IDs", IntegerList, &[])],
        ),
        (
            "quality_profile",
            "Quality profile",
            vec![field("values", "Quality profile IDs", IntegerList, &[])],
        ),
        (
            "series_type",
            "Series type",
            vec![field("values", "Series types", EnumList, &SERIES_TYPES)],
        ),
        (
            "status",
            "Status",
            vec![field("values", "Statuses", EnumList, statuses)],
        ),
        (
            "minimum_availability",
            "Minimum availability",
            vec![field("values", "Availability", EnumList, &AVAILABILITIES)],
        ),
        (
            "monitored",
            "Monitored",
            vec![field("value", "Monitored", Boolean, &[])],
        ),
        (
            "collection",
            "Collection",
            vec![field("values", "Collection TMDB IDs", IntegerList, &[])],
        ),
        (
            "tag",
            "Tag",
            vec![field("values", "Tag IDs", IntegerList, &[])],
        ),
    ];
    all.retain(|(implementation, _, _)| {
        sample(implementation).is_some_and(|condition| condition.allowed(d))
    });
    all.into_iter()
        .map(|(implementation, label, fields)| SchemaEntry {
            implementation,
            label,
            fields,
        })
        .collect()
}
fn sample(implementation: &str) -> Option<Condition> {
    let text = || TextValues { values: vec![] };
    let ints = || IntegerValues { values: vec![] };
    let range = || Range {
        min: None,
        max: None,
    };
    Some(match implementation {
        "genre" => Condition::Genre(text()),
        "keyword" => Condition::Keyword(text()),
        "network" => Condition::Network(text()),
        "certification" => Condition::Certification(text()),
        "studio" => Condition::Studio(text()),
        "original_country" => Condition::OriginalCountry(text()),
        "year" => Condition::Year(range()),
        "runtime" => Condition::Runtime(range()),
        "root_folder" => Condition::RootFolder(RootFolderValue {
            path: String::new(),
        }),
        "original_language" => Condition::OriginalLanguage(ints()),
        "quality_profile" => Condition::QualityProfile(ints()),
        "series_type" => Condition::SeriesType(text()),
        "status" => Condition::Status(text()),
        "minimum_availability" => Condition::MinimumAvailability(text()),
        "monitored" => Condition::Monitored(Flag { value: true }),
        "collection" => Condition::Collection(ints()),
        "tag" => Condition::Tag(ints()),
        _ => return None,
    })
}

fn clean_text(raw: &str, limit: usize) -> std::result::Result<String, &'static str> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > limit
        || trimmed.chars().any(|c| c.is_control())
        || trimmed.contains('\0')
    {
        return Err("AutoTagging text must be 1 to 256 bytes without control characters");
    }
    Ok(trimmed.to_owned())
}
fn clean_values(
    values: &[String],
    allowed: Option<&[&str]>,
) -> std::result::Result<Vec<String>, &'static str> {
    if values.is_empty() || values.len() > MAX_VALUES {
        return Err("AutoTagging conditions require 1 to 64 values");
    }
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for value in values {
        let value = clean_text(value, MAX_TEXT_BYTES)?;
        let key = value.to_lowercase();
        if let Some(allowed) = allowed {
            if !allowed.contains(&key.as_str()) {
                return Err("AutoTagging condition value is not supported in this media domain");
            }
        }
        if seen.insert(key.clone()) {
            out.push(if allowed.is_some() { key } else { value });
        }
    }
    Ok(out)
}
fn clean_ints(values: &[i64]) -> std::result::Result<Vec<i64>, &'static str> {
    if values.is_empty()
        || values.len() > MAX_VALUES
        || values.iter().any(|v| !(0..=MAX_ID).contains(v))
    {
        return Err("AutoTagging conditions require 1 to 64 non-negative integer values");
    }
    Ok(values
        .iter()
        .copied()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect())
}
fn clean_range(r: &Range, max: i64, min_floor: i64) -> std::result::Result<Range, &'static str> {
    if r.min.is_none() && r.max.is_none() {
        return Err("Range conditions require a minimum, a maximum or both");
    }
    for v in [r.min, r.max].into_iter().flatten() {
        if !(min_floor..=max).contains(&v) {
            return Err("Range condition bound is out of range");
        }
    }
    if let (Some(a), Some(b)) = (r.min, r.max) {
        if a > b {
            return Err("Range minimum exceeds its maximum");
        }
    }
    Ok(r.clone())
}
fn normalize_condition(
    d: MediaDomain,
    condition: &Condition,
) -> std::result::Result<Condition, &'static str> {
    if !condition.allowed(d) {
        return Err("This AutoTagging condition is not available in this media domain");
    }
    let statuses: &[&str] = if d == MediaDomain::Tv {
        &TV_STATUSES
    } else {
        &MOVIE_STATUSES
    };
    Ok(match condition {
        Condition::Genre(v) => Condition::Genre(TextValues {
            values: clean_values(&v.values, None)?,
        }),
        Condition::Keyword(v) => Condition::Keyword(TextValues {
            values: clean_values(&v.values, None)?,
        }),
        Condition::Network(v) => Condition::Network(TextValues {
            values: clean_values(&v.values, None)?,
        }),
        Condition::Certification(v) => Condition::Certification(TextValues {
            values: clean_values(&v.values, None)?,
        }),
        Condition::Studio(v) => Condition::Studio(TextValues {
            values: clean_values(&v.values, None)?,
        }),
        Condition::OriginalCountry(v) => {
            let values = clean_values(&v.values, None)?
                .into_iter()
                .map(|c| c.to_ascii_uppercase())
                .collect::<Vec<_>>();
            if values
                .iter()
                .any(|c| c.len() != 3 || !c.bytes().all(|b| b.is_ascii_uppercase()))
            {
                return Err("Original country values are three-letter ISO codes");
            }
            Condition::OriginalCountry(TextValues { values })
        }
        Condition::Year(r) => Condition::Year(clean_range(r, MAX_YEAR, 1)?),
        Condition::Runtime(r) => Condition::Runtime(clean_range(r, MAX_RUNTIME_MINUTES, 0)?),
        Condition::RootFolder(v) => {
            let path = clean_text(&v.path, 4096)?;
            let path = path.trim_end_matches('/').to_owned();
            if !path.starts_with('/') || path.len() < 2 {
                return Err("Root folder conditions require an absolute root folder path");
            }
            Condition::RootFolder(RootFolderValue { path })
        }
        Condition::OriginalLanguage(v) => Condition::OriginalLanguage(IntegerValues {
            values: clean_ints(&v.values)?,
        }),
        Condition::QualityProfile(v) => Condition::QualityProfile(IntegerValues {
            values: clean_ints(&v.values)?,
        }),
        Condition::Collection(v) => Condition::Collection(IntegerValues {
            values: clean_ints(&v.values)?,
        }),
        Condition::Tag(v) => Condition::Tag(IntegerValues {
            values: clean_ints(&v.values)?,
        }),
        Condition::SeriesType(v) => Condition::SeriesType(TextValues {
            values: clean_values(&v.values, Some(&SERIES_TYPES))?,
        }),
        Condition::Status(v) => Condition::Status(TextValues {
            values: clean_values(&v.values, Some(statuses))?,
        }),
        Condition::MinimumAvailability(v) => Condition::MinimumAvailability(TextValues {
            values: clean_values(&v.values, Some(&AVAILABILITIES))?,
        }),
        Condition::Monitored(v) => Condition::Monitored(v.clone()),
    })
}

/// Validated, normalized input. Tag existence is checked against storage by the writer.
pub(crate) fn normalize(d: MediaDomain, input: &Input) -> Result<Input> {
    let name = clean_text(&input.name, MAX_TEXT_BYTES).map_err(invalid)?;
    if input.tag_ids.is_empty()
        || input.tag_ids.len() > MAX_RULE_TAGS
        || input.tag_ids.iter().any(|id| !(1..=MAX_ID).contains(id))
    {
        return Err(invalid("AutoTagging rules require 1 to 64 tag IDs"));
    }
    if input.specifications.is_empty() || input.specifications.len() > MAX_SPECIFICATIONS {
        return Err(invalid("AutoTagging rules require 1 to 64 specifications"));
    }
    let mut specifications = Vec::new();
    for spec in &input.specifications {
        specifications.push(SpecificationInput {
            name: clean_text(&spec.name, MAX_TEXT_BYTES).map_err(invalid)?,
            negate: spec.negate,
            required: spec.required,
            condition: normalize_condition(d, &spec.condition).map_err(invalid)?,
        });
    }
    Ok(Input {
        name,
        remove_tags_automatically: input.remove_tags_automatically,
        tag_ids: input
            .tag_ids
            .iter()
            .copied()
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect(),
        specifications,
    })
}

/// Stored catalog facts for one library item. `None` is unknown, never "empty".
#[derive(Clone, Debug, Default)]
pub struct Facts {
    pub genres: Option<Vec<String>>,
    pub keywords: Option<Vec<String>>,
    pub network: Option<String>,
    pub studio: Option<String>,
    pub certification: Option<String>,
    /// Regional movie certifications keyed by lowercase ISO 3166-1 alpha-2 country code.
    pub regional_certifications: Option<BTreeMap<String, String>>,
    /// Configured certification country (lowercase ISO 3166-1 alpha-2) for movies.
    pub certification_country: Option<String>,
    pub original_country: Option<String>,
    pub year: Option<i64>,
    pub runtime: Option<i64>,
    pub root_folder: Option<String>,
    pub original_language: Option<i64>,
    pub quality_profile_id: Option<i64>,
    pub series_type: Option<String>,
    pub status: Option<String>,
    pub minimum_availability: Option<String>,
    pub monitored: Option<bool>,
    pub collection_ids: Option<Vec<i64>>,
    pub tag_ids: Option<Vec<i64>>,
}
fn any_text(values: &[String], fact: &Option<Vec<String>>) -> Option<bool> {
    let fact = fact.as_ref()?;
    Some(
        fact.iter()
            .any(|f| values.iter().any(|v| v.to_lowercase() == f.to_lowercase())),
    )
}
fn one_text(values: &[String], fact: &Option<String>) -> Option<bool> {
    let fact = fact.as_ref()?.to_lowercase();
    Some(values.iter().any(|v| v.to_lowercase() == fact))
}
/// Matches movie certification values against geographic regional ratings (or explicit scalar).
/// A value prefixed with `CC:` (two ASCII country letters) tests that region's certification;
/// an unprefixed value tests the configured country's certification. Unknown regions never match.
fn match_certification(values: &[String], facts: &Facts) -> Option<bool> {
    let mut any_known = false;
    for value in values {
        let candidate = if let Some((cc, rating)) = value.split_once(':')
            && cc.len() == 2
            && cc.bytes().all(|b| b.is_ascii_alphabetic())
            && !rating.trim().is_empty()
        {
            let region = cc.to_ascii_lowercase();
            let actual = match &facts.regional_certifications {
                Some(map) => map.get(&region),
                None if facts.certification_country.as_deref() == Some(region.as_str()) => {
                    facts.certification.as_ref()
                }
                None => None,
            };
            actual.map(|a| a.eq_ignore_ascii_case(rating.trim()))
        } else {
            facts
                .certification
                .as_ref()
                .map(|a| a.eq_ignore_ascii_case(value))
        };
        if let Some(matched) = candidate {
            any_known = true;
            if matched {
                return Some(true);
            }
        }
    }
    any_known.then_some(false)
}
fn in_range(r: &Range, fact: Option<i64>) -> Option<bool> {
    let fact = fact?;
    Some(r.min.is_none_or(|m| fact >= m) && r.max.is_none_or(|m| fact <= m))
}
/// Raw (pre-negation) outcome; `None` means the needed fact is unknown.
fn raw(condition: &Condition, facts: &Facts) -> Option<bool> {
    match condition {
        Condition::Genre(v) => any_text(&v.values, &facts.genres),
        Condition::Keyword(v) => any_text(&v.values, &facts.keywords),
        Condition::Network(v) => one_text(&v.values, &facts.network),
        Condition::Certification(v) => match_certification(&v.values, facts),
        Condition::Studio(v) => one_text(&v.values, &facts.studio),
        Condition::OriginalCountry(v) => one_text(&v.values, &facts.original_country),
        Condition::SeriesType(v) => one_text(&v.values, &facts.series_type),
        Condition::Status(v) => one_text(&v.values, &facts.status),
        Condition::MinimumAvailability(v) => one_text(&v.values, &facts.minimum_availability),
        Condition::Year(r) => in_range(r, facts.year),
        Condition::Runtime(r) => in_range(r, facts.runtime),
        Condition::RootFolder(v) => facts.root_folder.as_ref().map(|f| *f == v.path),
        Condition::OriginalLanguage(v) => facts
            .original_language
            .map(|language| v.values.contains(&language)),
        Condition::QualityProfile(v) => facts
            .quality_profile_id
            .map(|profile| v.values.contains(&profile)),
        Condition::Collection(v) => facts
            .collection_ids
            .as_ref()
            .map(|ids| ids.iter().any(|id| v.values.contains(id))),
        Condition::Tag(v) => facts
            .tag_ids
            .as_ref()
            .map(|ids| ids.iter().any(|id| v.values.contains(id))),
        Condition::Monitored(v) => facts.monitored.map(|m| m == v.value),
    }
}
fn spec_matches(spec: &Specification, facts: &Facts) -> bool {
    raw(&spec.condition, facts).is_some_and(|hit| hit != spec.negate)
}
pub fn rule_matches(rule: &Rule, facts: &Facts) -> bool {
    if rule.specifications.is_empty() {
        return false;
    }
    let mut optional = HashMap::new();
    for spec in &rule.specifications {
        if spec.required {
            if !spec_matches(spec, facts) {
                return false;
            }
        } else {
            let matched = optional
                .entry(std::mem::discriminant(&spec.condition))
                .or_insert(false);
            *matched = *matched || spec_matches(spec, facts);
        }
    }
    optional.values().all(|&matched| matched)
}
/// Final tag set after applying all rules to the existing assignment (add, then remove losers).
pub fn plan(rules: &[Rule], facts: &Facts, existing: &BTreeSet<i64>) -> BTreeSet<i64> {
    let mut add = BTreeSet::new();
    let mut remove = BTreeSet::new();
    for rule in rules {
        if rule_matches(rule, facts) {
            add.extend(rule.tag_ids.iter().copied());
        } else if rule.remove_tags_automatically {
            remove.extend(rule.tag_ids.iter().copied());
        }
    }
    let mut next = existing.clone();
    next.extend(add.iter().copied());
    for id in remove.difference(&add) {
        next.remove(id);
    }
    next
}

fn storage_invariant() -> Error {
    Error(
        StatusCode::INTERNAL_SERVER_ERROR,
        "autotagging_invariant",
        "Stored AutoTagging rule is invalid",
    )
}
fn json_set(raw: Option<String>) -> Result<Option<Vec<String>>> {
    raw.map(|json| serde_json::from_str::<Vec<String>>(&json).map_err(|_| storage_invariant()))
        .transpose()
}
async fn load_facts(c: &Connection, d: MediaDomain, id: i64) -> Result<Option<Facts>> {
    let sql = if d == MediaDomain::Tv {
        "SELECT r.genres_json,NULL,r.network,NULL,r.original_country,r.year,r.runtime,r.path,r.original_language,s.quality_profile_id,s.series_type,r.status,NULL,r.monitored,NULL,NULL,NULL FROM series r LEFT JOIN library_settings s ON s.series_id=r.id AND s.media_type='tv' WHERE r.id=?"
    } else {
        "SELECT m.genres_json,m.keywords_json,NULL,m.studio,NULL,m.year,m.runtime,r.path,m.original_language,s.quality_profile_id,NULL,m.status,s.minimum_availability,r.monitored,r.metadata_id,m.certification,m.regional_certifications_json FROM movies r JOIN movie_metadata m ON m.id=r.metadata_id LEFT JOIN library_settings s ON s.movie_id=r.id AND s.media_type='movies' WHERE r.id=?"
    };
    let Some(row) = c.query(sql, [id]).await?.next().await? else {
        return Ok(None);
    };
    let path: String = row.get(7)?;
    let scalar_certification: Option<String> = row.get(15)?;
    let regional_raw: Option<String> = row.get(16)?;
    let mut facts = Facts {
        genres: json_set(row.get(0)?)?,
        keywords: json_set(row.get(1)?)?,
        network: row.get(2)?,
        studio: row.get(3)?,
        certification: scalar_certification.clone(),
        original_country: row.get(4)?,
        year: row.get(5)?,
        runtime: row.get(6)?,
        original_language: row.get(8)?,
        quality_profile_id: row.get(9)?,
        series_type: row.get(10)?,
        status: row.get(11)?,
        minimum_availability: row.get(12)?,
        monitored: Some(row.get::<i64>(13)? != 0),
        ..Facts::default()
    };
    let metadata_id: Option<i64> = row.get(14)?;
    drop(row);
    if d == MediaDomain::Movies {
        let country = c
            .query(
                "SELECT country FROM movie_certification_settings WHERE id=1",
                (),
            )
            .await?
            .next()
            .await?
            .map(|r| r.get::<String>(0))
            .transpose()?
            .unwrap_or_else(|| "us".to_owned());
        let regional: Option<BTreeMap<String, String>> = regional_raw
            .map(|raw| {
                serde_json::from_str::<BTreeMap<String, String>>(&raw)
                    .map(|map| {
                        map.into_iter()
                            .map(|(k, v)| (k.to_ascii_lowercase(), v))
                            .collect()
                    })
                    .map_err(|_| storage_invariant())
            })
            .transpose()?;
        if let Some(map) = &regional {
            // Strict regional selection: never substitute another country's rating.
            facts.certification = map.get(&country).cloned();
        }
        facts.regional_certifications = regional;
        facts.certification_country = Some(country);
    }
    if let Some(metadata_id) = metadata_id {
        let mut rows = c
            .query(
                "SELECT c.tmdb_id FROM movie_collection_members m JOIN movie_collections c ON c.id=m.collection_id WHERE m.metadata_id=? AND c.tmdb_id IS NOT NULL ORDER BY c.tmdb_id LIMIT 16",
                [metadata_id],
            )
            .await?;
        let mut ids = vec![];
        while let Some(r) = rows.next().await? {
            ids.push(r.get(0)?);
        }
        // Absence of a stored membership is unknown (it may simply not be fetched yet), not "none".
        facts.collection_ids = (!ids.is_empty()).then_some(ids);
    }
    let mut rows = c
        .query(
            "SELECT path FROM root_folders WHERE media_type=? ORDER BY length(path) DESC,id",
            [names(d)],
        )
        .await?;
    while let Some(r) = rows.next().await? {
        let root: String = r.get(0)?;
        if path == root || path.starts_with(&format!("{root}/")) {
            facts.root_folder = Some(root);
            break;
        }
    }
    Ok(Some(facts))
}
fn names(d: MediaDomain) -> &'static str {
    match d {
        MediaDomain::Tv => "tv",
        MediaDomain::Movies => "movies",
    }
}
pub(crate) async fn load_rules(
    c: &Connection,
    d: MediaDomain,
    only: Option<i64>,
) -> Result<Vec<Rule>> {
    let mut rows = c
        .query(
            "SELECT id,name,remove_tags_automatically FROM autotagging_rules WHERE media_type=?1 AND (?2 IS NULL OR id=?2) ORDER BY name,id LIMIT 257",
            params![names(d), only],
        )
        .await?;
    let mut rules = vec![];
    while let Some(r) = rows.next().await? {
        if rules.len() == MAX_RULES {
            return Err(storage_invariant());
        }
        rules.push(Rule {
            revision: String::new(),
            id: r.get(0)?,
            media_type: d,
            name: r.get(1)?,
            remove_tags_automatically: r.get::<i64>(2)? != 0,
            tag_ids: vec![],
            specifications: vec![],
        });
    }
    drop(rows);
    for rule in &mut rules {
        let mut rows = c
            .query(
                "SELECT tag_id FROM autotagging_rule_tags WHERE rule_id=? ORDER BY tag_id LIMIT 65",
                [rule.id],
            )
            .await?;
        while let Some(r) = rows.next().await? {
            rule.tag_ids.push(r.get(0)?);
        }
        drop(rows);
        let mut rows = c
            .query(
                "SELECT id,name,negate,required,condition_json FROM autotagging_specifications WHERE rule_id=? ORDER BY position LIMIT 65",
                [rule.id],
            )
            .await?;
        while let Some(r) = rows.next().await? {
            rule.specifications.push(Specification {
                id: r.get(0)?,
                name: r.get(1)?,
                negate: r.get::<i64>(2)? != 0,
                required: r.get::<i64>(3)? != 0,
                condition: serde_json::from_str(&r.get::<String>(4)?)
                    .map_err(|_| storage_invariant())?,
            });
        }
        if rule.tag_ids.len() > MAX_RULE_TAGS || rule.specifications.len() > MAX_SPECIFICATIONS {
            return Err(storage_invariant());
        }
        rule.revision = crate::qualities::settings_revision(rule)?;
    }
    Ok(rules)
}

/// Applies every rule of the item's domain inside the caller's transaction. Returns whether the
/// tag assignment changed. Automatic assignments are not recorded as local user edits.
pub(crate) async fn apply_item(c: &Connection, d: MediaDomain, id: i64) -> Result<bool> {
    let rules = load_rules(c, d, None).await?;
    apply_rules(c, d, id, &rules).await
}

async fn apply_rules(c: &Connection, d: MediaDomain, id: i64, rules: &[Rule]) -> Result<bool> {
    if rules.is_empty() {
        return Ok(false);
    }
    let Some(mut facts) = load_facts(c, d, id).await? else {
        return Ok(false);
    };
    let existing = crate::tags::assigned(c, d, id)
        .await?
        .into_iter()
        .collect::<BTreeSet<_>>();
    facts.tag_ids = Some(existing.iter().copied().collect());
    let next = plan(rules, &facts, &existing);
    if next == existing {
        return Ok(false);
    }
    if next.len() > MAX_ASSIGNED_TAGS {
        return Err(invalid(
            "AutoTagging would exceed the 200 tag assignment limit",
        ));
    }
    crate::tags::assign(
        c,
        d,
        id,
        &crate::tags::Assignment {
            mode: crate::tags::Mode::Replace,
            ids: next.into_iter().collect(),
        },
        false,
    )
    .await?;
    Ok(true)
}

fn domain(s: &str) -> Result<MediaDomain> {
    MediaDomain::parse(s).map_err(invalid)
}
fn rule_id(s: &str) -> Result<i64> {
    s.parse::<i64>()
        .ok()
        .filter(|id| (1..=MAX_ID).contains(id))
        .ok_or_else(|| invalid("Invalid AutoTagging rule ID"))
}
fn missing() -> Error {
    Error(
        StatusCode::NOT_FOUND,
        "autotagging_not_found",
        "AutoTagging rule does not exist in this media domain",
    )
}
fn conflict() -> Error {
    Error(
        StatusCode::CONFLICT,
        "autotagging_conflict",
        "An AutoTagging rule with this name already exists",
    )
}
fn body(v: std::result::Result<Json<Input>, JsonRejection>) -> Result<Input> {
    v.map(|v| v.0)
        .map_err(|_| invalid("Expected a valid AutoTagging rule object"))
}

#[derive(Serialize, ts_rs::TS)]
pub struct AutoTagPreview {
    rules: Vec<Rule>,
    revision: String,
    through_id: i64,
    total: i64,
}

#[derive(Deserialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
pub struct AutoTagReapply {
    revision: String,
    through_id: i64,
    after_id: i64,
}

#[derive(Serialize, ts_rs::TS)]
pub struct AutoTagProgress {
    examined: usize,
    changed: usize,
    next_after_id: Option<i64>,
}

fn revision(d: MediaDomain, through: i64, rules: &[Rule]) -> Result<String> {
    let bytes = serde_json::to_vec(&(d, through, rules)).map_err(|_| storage_invariant())?;
    Ok(crate::db::sha256_hex(&bytes))
}

async fn preview(
    State(db): State<Arc<Database>>,
    Extension(m): Extension<String>,
) -> Result<Json<AutoTagPreview>> {
    let d = domain(&m)?;
    let c = db.connect().await?;
    let tx = c.transaction().await?;
    let rules = load_rules(&tx, d, None).await?;
    let sql = format!("SELECT coalesce(max(id),0),count(*) FROM {}", d.table());
    let row = tx
        .query(&sql, ())
        .await?
        .next()
        .await?
        .ok_or_else(storage_invariant)?;
    let through_id = row.get(0)?;
    let total = row.get(1)?;
    drop(row);
    tx.commit().await?;
    Ok(Json(AutoTagPreview {
        revision: revision(d, through_id, &rules)?,
        rules,
        through_id,
        total,
    }))
}

// Commit short batches independently. Never apply edited rules under an old confirmation.
async fn reapply(
    State(db): State<Arc<Database>>,
    Extension(m): Extension<String>,
    input: std::result::Result<Json<AutoTagReapply>, JsonRejection>,
) -> Result<Json<AutoTagProgress>> {
    const BATCH: usize = 25;
    let d = domain(&m)?;
    let Json(input) = input.map_err(|_| invalid("Expected a rule revision and library cursor"))?;
    if !(0..=MAX_ID).contains(&input.through_id)
        || !(0..=input.through_id).contains(&input.after_id)
    {
        return Err(invalid("Invalid library cursor"));
    }
    let c = db.connect().await?;
    let tx = c
        .transaction_with_behavior(libsql::TransactionBehavior::Immediate)
        .await?;
    let outcome = async {
        let rules = load_rules(&tx, d, None).await?;
        if input.revision != revision(d, input.through_id, &rules)? {
            return Err(Error(
                StatusCode::CONFLICT,
                "autotagging_changed",
                "Rules changed. Review them before continuing.",
            ));
        }
        let sql = format!(
            "SELECT id FROM {} WHERE id>? AND id<=? ORDER BY id LIMIT ?",
            d.table()
        );
        let mut rows = tx
            .query(
                &sql,
                params![input.after_id, input.through_id, (BATCH + 1) as i64],
            )
            .await?;
        let mut ids = Vec::with_capacity(BATCH + 1);
        while let Some(row) = rows.next().await? {
            ids.push(row.get::<i64>(0)?);
        }
        drop(rows);
        let next_after_id = (ids.len() > BATCH).then(|| ids[BATCH - 1]);
        ids.truncate(BATCH);
        let mut changed = 0;
        for &id in &ids {
            changed += usize::from(apply_rules(&tx, d, id, &rules).await?);
        }
        Ok(AutoTagProgress {
            examined: ids.len(),
            changed,
            next_after_id,
        })
    }
    .await;
    match outcome {
        Ok(progress) => {
            tx.commit().await?;
            Ok(Json(progress))
        }
        Err(e) => {
            tx.rollback().await?;
            Err(e)
        }
    }
}

pub fn router(db: Arc<Database>) -> Router {
    let mut r = Router::new();
    for d in ["tv", "movies"] {
        let p = format!("/api/v1/{d}/autotagging");
        r = r.merge(
            Router::new()
                .route(&p, get(list).post(create))
                .route(&format!("{p}/schema"), get(schema_route))
                .route(&format!("{p}/reapply"), get(preview).post(reapply))
                .route(
                    &format!("{p}/{{id}}"),
                    get(read).put(replace).delete(remove),
                )
                .layer(Extension(d.to_owned()))
                .layer(DefaultBodyLimit::max(MAX_BODY_BYTES))
                .with_state(db.clone()),
        );
    }
    r
}
async fn list(
    State(db): State<Arc<Database>>,
    Extension(m): Extension<String>,
) -> Result<Json<Vec<Rule>>> {
    Ok(Json(
        load_rules(&*db.connect().await?, domain(&m)?, None).await?,
    ))
}
async fn schema_route(Extension(m): Extension<String>) -> Result<Json<Vec<SchemaEntry>>> {
    Ok(Json(schema(domain(&m)?)))
}
async fn read(
    State(db): State<Arc<Database>>,
    Extension(m): Extension<String>,
    Path(raw): Path<String>,
) -> Result<Json<Rule>> {
    let d = domain(&m)?;
    load_rules(&*db.connect().await?, d, Some(rule_id(&raw)?))
        .await?
        .into_iter()
        .next()
        .map(Json)
        .ok_or_else(missing)
}
pub(crate) async fn write_rule(
    tx: &Connection,
    d: MediaDomain,
    id: i64,
    input: &Input,
) -> Result<()> {
    let assigned = input.tag_ids.iter().copied().collect::<BTreeSet<_>>();
    let tested = input
        .specifications
        .iter()
        .filter_map(|spec| match &spec.condition {
            Condition::Tag(tested) => Some(tested.values.clone()),
            _ => None,
        })
        .flatten()
        .collect::<BTreeSet<_>>();
    for (table, tags) in [
        ("autotagging_rule_tags", assigned),
        ("autotagging_tested_tags", tested),
    ] {
        for tag in tags {
            if tx
                .query(
                    "SELECT 1 FROM tags WHERE id=? AND media_type=?",
                    params![tag, names(d)],
                )
                .await?
                .next()
                .await?
                .is_none()
            {
                return Err(invalid("Tag does not exist in this media domain"));
            }
            tx.execute(
                &format!("INSERT INTO {table}(rule_id,media_type,tag_id)VALUES(?,?,?)"),
                params![id, names(d), tag],
            )
            .await?;
        }
    }
    for (position, spec) in input.specifications.iter().enumerate() {
        let json = serde_json::to_string(&spec.condition).map_err(|_| storage_invariant())?;
        tx.execute(
            "INSERT INTO autotagging_specifications(rule_id,position,name,negate,required,condition_json)VALUES(?,?,?,?,?,?)",
            params![
                id,
                position as i64,
                spec.name.clone(),
                i64::from(spec.negate),
                i64::from(spec.required),
                json
            ],
        )
        .await?;
    }
    Ok(())
}
async fn name_taken(tx: &Connection, d: MediaDomain, name: &str, except: i64) -> Result<bool> {
    Ok(tx
        .query(
            "SELECT 1 FROM autotagging_rules WHERE media_type=? AND name=? AND id<>?",
            params![names(d), name, except],
        )
        .await?
        .next()
        .await?
        .is_some())
}
pub(crate) async fn create(
    State(db): State<Arc<Database>>,
    Extension(m): Extension<String>,
    v: std::result::Result<Json<Input>, JsonRejection>,
) -> Result<(StatusCode, Json<Rule>)> {
    let d = domain(&m)?;
    let input = normalize(d, &body(v)?)?;
    let c = db.connect().await?;
    let tx = c
        .transaction_with_behavior(libsql::TransactionBehavior::Immediate)
        .await?;
    let outcome = async {
        if name_taken(&tx, d, &input.name, 0).await? {
            return Err(conflict());
        }
        let count = tx
            .query(
                "SELECT count(*) FROM autotagging_rules WHERE media_type=?",
                [names(d)],
            )
            .await?
            .next()
            .await?
            .ok_or_else(missing)?
            .get::<i64>(0)?;
        if count as usize >= MAX_RULES {
            return Err(invalid("AutoTagging rule limit reached"));
        }
        tx.execute(
            "INSERT INTO autotagging_rules(media_type,name,remove_tags_automatically)VALUES(?,?,?)",
            params![
                names(d),
                input.name.clone(),
                i64::from(input.remove_tags_automatically)
            ],
        )
        .await?;
        let id = tx.last_insert_rowid();
        write_rule(&tx, d, id, &input).await?;
        load_rules(&tx, d, Some(id))
            .await?
            .into_iter()
            .next()
            .ok_or_else(missing)
    }
    .await;
    match outcome {
        Ok(rule) => {
            tx.commit().await?;
            Ok((StatusCode::CREATED, Json(rule)))
        }
        Err(e) => {
            tx.rollback().await?;
            Err(e)
        }
    }
}
async fn replace(
    State(db): State<Arc<Database>>,
    Extension(m): Extension<String>,
    Path(raw): Path<String>,
    v: std::result::Result<Json<Update>, JsonRejection>,
) -> Result<Json<Rule>> {
    let Json(update) = v.map_err(|_| invalid("Expected an AutoTagging rule and saved revision"))?;
    replace_rule(
        &db,
        domain(&m)?,
        rule_id(&raw)?,
        update.input,
        Some(&update.revision),
    )
    .await
}

pub(crate) async fn replace_rule(
    db: &Database,
    d: MediaDomain,
    id: i64,
    input: Input,
    expected: Option<&str>,
) -> Result<Json<Rule>> {
    let input = normalize(d, &input)?;
    let c = db.connect().await?;
    let tx = c
        .transaction_with_behavior(libsql::TransactionBehavior::Immediate)
        .await?;
    let outcome = async {
        let current = load_rules(&tx, d, Some(id))
            .await?
            .into_iter()
            .next()
            .ok_or_else(missing)?;
        if let Some(expected) = expected {
            crate::qualities::check_settings_revision(&current.revision, expected)?;
        }
        if name_taken(&tx, d, &input.name, id).await? {
            return Err(conflict());
        }
        tx.execute(
            "UPDATE autotagging_rules SET name=?,remove_tags_automatically=? WHERE id=?",
            params![
                input.name.clone(),
                i64::from(input.remove_tags_automatically),
                id
            ],
        )
        .await?;
        for table in ["autotagging_rule_tags", "autotagging_tested_tags"] {
            tx.execute(&format!("DELETE FROM {table} WHERE rule_id=?"), [id])
                .await?;
        }
        tx.execute(
            "DELETE FROM autotagging_specifications WHERE rule_id=?",
            [id],
        )
        .await?;
        write_rule(&tx, d, id, &input).await?;
        load_rules(&tx, d, Some(id))
            .await?
            .into_iter()
            .next()
            .ok_or_else(missing)
    }
    .await;
    match outcome {
        Ok(rule) => {
            tx.commit().await?;
            Ok(Json(rule))
        }
        Err(e) => {
            tx.rollback().await?;
            Err(e)
        }
    }
}
pub(crate) async fn remove(
    State(db): State<Arc<Database>>,
    Extension(m): Extension<String>,
    Path(raw): Path<String>,
) -> Result<StatusCode> {
    let d = domain(&m)?;
    let id = rule_id(&raw)?;
    let c = db.connect().await?;
    let changed = c
        .execute(
            "DELETE FROM autotagging_rules WHERE id=? AND media_type=?",
            params![id, names(d)],
        )
        .await?;
    if changed == 0 {
        return Err(missing());
    }
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(remove: bool, tags: &[i64], specs: Vec<(bool, bool, Condition)>) -> Rule {
        Rule {
            revision: String::new(),
            id: 1,
            media_type: MediaDomain::Movies,
            name: "r".into(),
            remove_tags_automatically: remove,
            tag_ids: tags.to_vec(),
            specifications: specs
                .into_iter()
                .enumerate()
                .map(|(i, (negate, required, condition))| Specification {
                    id: i as i64,
                    name: "s".into(),
                    negate,
                    required,
                    condition,
                })
                .collect(),
        }
    }
    fn genre(v: &[&str]) -> Condition {
        Condition::Genre(TextValues {
            values: v.iter().map(|s| s.to_string()).collect(),
        })
    }

    #[test]
    fn tag_conditions_read_the_tags_an_item_had_before_the_rules_ran() {
        let has = |id| Condition::Tag(IntegerValues { values: vec![id] });
        let facts = Facts {
            tag_ids: Some(vec![7]),
            ..Facts::default()
        };
        let rules = [
            rule(false, &[8], vec![(false, false, has(7))]),
            // The tag added by the rule above is not seen in the same run.
            rule(false, &[9], vec![(false, false, has(8))]),
            rule(false, &[10], vec![(true, false, has(8))]),
        ];
        let next = plan(&rules, &facts, &BTreeSet::from([7]));
        assert_eq!(next, BTreeSet::from([7, 8, 10]));
    }

    #[test]
    fn optional_conditions_match_any_within_each_type() {
        let rules = [rule(
            false,
            &[7],
            vec![
                (false, false, genre(&["Drama"])),
                (false, false, Condition::Monitored(Flag { value: true })),
                (false, false, genre(&["Comedy"])),
            ],
        )];
        for (genre, monitored, expected) in [
            ("Drama", true, true),
            ("Comedy", true, true),
            ("Drama", false, false),
            ("Horror", true, false),
        ] {
            let facts = Facts {
                genres: Some(vec![genre.into()]),
                monitored: Some(monitored),
                ..Facts::default()
            };
            assert_eq!(
                plan(&rules, &facts, &BTreeSet::new()).contains(&7),
                expected
            );
        }
    }

    #[test]
    fn required_and_optional_semantics() {
        let facts = Facts {
            genres: Some(vec!["Drama".into()]),
            year: Some(1999),
            ..Facts::default()
        };
        let year = |a, b| {
            Condition::Year(Range {
                min: Some(a),
                max: Some(b),
            })
        };
        // required drama AND (optional: any of year 2000+ or year 1990s)
        let r = rule(
            false,
            &[1],
            vec![
                (false, true, genre(&["drama"])),
                (false, false, year(2000, 2100)),
                (false, false, year(1990, 1999)),
            ],
        );
        assert!(rule_matches(&r, &facts));
        let r = rule(false, &[1], vec![(false, true, genre(&["horror"]))]);
        assert!(!rule_matches(&r, &facts));
        let r = rule(
            false,
            &[1],
            vec![
                (false, true, genre(&["drama"])),
                (false, false, year(2000, 2100)),
            ],
        );
        assert!(!rule_matches(&r, &facts), "an optional group needs one hit");
        let r = rule(false, &[1], vec![(true, true, genre(&["horror"]))]);
        assert!(rule_matches(&r, &facts), "negation flips a known fact");
        assert!(!rule_matches(&rule(false, &[1], vec![]), &facts));
    }

    #[test]
    fn unknown_facts_never_match_even_when_negated() {
        let facts = Facts::default();
        for negate in [false, true] {
            let r = rule(false, &[1], vec![(negate, true, genre(&["drama"]))]);
            assert!(!rule_matches(&r, &facts));
        }
        let empty_known = Facts {
            genres: Some(vec![]),
            ..Facts::default()
        };
        let r = rule(false, &[1], vec![(true, true, genre(&["drama"]))]);
        assert!(rule_matches(&r, &empty_known));
    }

    #[test]
    fn plan_adds_removes_and_protects_manual_tags() {
        let facts = Facts {
            genres: Some(vec!["Anime".into()]),
            ..Facts::default()
        };
        let hit = rule(true, &[1], vec![(false, true, genre(&["anime"]))]);
        let miss = rule(true, &[2], vec![(false, true, genre(&["horror"]))]);
        let miss_keep = rule(false, &[3], vec![(false, true, genre(&["horror"]))]);
        let existing = [2, 3, 9].into_iter().collect();
        let next = plan(&[hit, miss, miss_keep], &facts, &existing);
        assert_eq!(next, [1, 3, 9].into_iter().collect());
        // A tag that one rule adds is never removed by another rule's non-match.
        let a = rule(false, &[5], vec![(false, true, genre(&["anime"]))]);
        let b = rule(true, &[5], vec![(false, true, genre(&["horror"]))]);
        assert!(plan(&[a, b], &facts, &BTreeSet::new()).contains(&5));
    }

    #[test]
    fn domain_scoped_conditions_and_normalization() {
        let input = |condition| Input {
            name: " Rule ".into(),
            remove_tags_automatically: false,
            tag_ids: vec![2, 1, 2],
            specifications: vec![SpecificationInput {
                name: "s".into(),
                negate: false,
                required: true,
                condition,
            }],
        };
        let network = Condition::Network(TextValues {
            values: vec!["BBC".into()],
        });
        assert!(normalize(MediaDomain::Movies, &input(network.clone())).is_err());
        let ok = normalize(MediaDomain::Tv, &input(network)).unwrap();
        assert_eq!(ok.name, "Rule");
        assert_eq!(ok.tag_ids, [1, 2]);
        let studio = Condition::Studio(TextValues {
            values: vec!["A24".into()],
        });
        assert!(normalize(MediaDomain::Tv, &input(studio)).is_err());
        let bad_range = Condition::Year(Range {
            min: Some(2000),
            max: Some(1990),
        });
        assert!(normalize(MediaDomain::Tv, &input(bad_range)).is_err());
        let status = Condition::Status(TextValues {
            values: vec!["Released".into()],
        });
        assert!(normalize(MediaDomain::Tv, &input(status.clone())).is_err());
        assert!(normalize(MediaDomain::Movies, &input(status)).is_ok());
        let country = Condition::OriginalCountry(TextValues {
            values: vec!["isl".into()],
        });
        assert!(matches!(
            normalize(MediaDomain::Tv, &input(country)).unwrap().specifications[0].condition,
            Condition::OriginalCountry(ref v) if v.values == ["ISL"]
        ));
    }

    #[test]
    fn schema_limits_certification_to_movies() {
        let tv: Vec<_> = schema(MediaDomain::Tv)
            .iter()
            .map(|e| e.implementation)
            .collect();
        let movies: Vec<_> = schema(MediaDomain::Movies)
            .iter()
            .map(|e| e.implementation)
            .collect();
        assert!(tv.contains(&"network") && !tv.contains(&"studio"));
        assert!(movies.contains(&"studio") && movies.contains(&"collection"));
        // Only movie metadata supplies a certification.
        assert!(movies.contains(&"certification"));
        assert!(!movies.contains(&"network") && !tv.contains(&"certification"));
    }

    #[test]
    fn geographic_certification_selects_configured_country_and_explicit_region_prefix() {
        let cert = |values: &[&str]| {
            Condition::Certification(TextValues {
                values: values.iter().map(|s| (*s).to_owned()).collect(),
            })
        };
        let mut regional = BTreeMap::new();
        regional.insert("us".into(), "PG-13".into());
        regional.insert("gb".into(), "12A".into());
        regional.insert("de".into(), "12".into());
        let facts = Facts {
            certification: Some("12A".into()),
            regional_certifications: Some(regional),
            certification_country: Some("gb".into()),
            ..Facts::default()
        };
        // Unprefixed values match the configured country (GB = 12A), not US (PG-13).
        assert!(rule_matches(
            &rule(false, &[1], vec![(false, true, cert(&["12a"]))]),
            &facts
        ));
        assert!(!rule_matches(
            &rule(false, &[1], vec![(false, true, cert(&["PG-13"]))]),
            &facts
        ));
        // Explicit CC:RATING tests the named region even when another country is configured.
        assert!(rule_matches(
            &rule(false, &[1], vec![(false, true, cert(&["US:PG-13"]))]),
            &facts
        ));
        assert!(rule_matches(
            &rule(false, &[1], vec![(false, true, cert(&["de:12"]))]),
            &facts
        ));
        assert!(!rule_matches(
            &rule(false, &[1], vec![(false, true, cert(&["DE:16"]))]),
            &facts
        ));
        // A region absent from the movie's regional map is unknown and never matches, even negated.
        for negate in [false, true] {
            assert!(!rule_matches(
                &rule(false, &[1], vec![(negate, true, cert(&["FR:U"]))]),
                &facts
            ));
        }
        // Scalar fallback when no regional map is stored matches only the configured country.
        let scalar = Facts {
            certification: Some("PG-13".into()),
            regional_certifications: None,
            certification_country: Some("us".into()),
            ..Facts::default()
        };
        assert!(rule_matches(
            &rule(false, &[1], vec![(false, true, cert(&["US:PG-13"]))]),
            &scalar
        ));
        assert!(!rule_matches(
            &rule(false, &[1], vec![(true, true, cert(&["GB:12A"]))]),
            &scalar
        ));
    }

    #[tokio::test]
    async fn load_facts_and_apply_item_use_regional_certifications_strictly() {
        let dir =
            std::env::temp_dir().join(format!("hrrdarr-autotag-geo-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&dir).unwrap();
        let db = Database::open_local(dir.join("db")).await.unwrap();
        let c = db.connect().await.unwrap();
        c.execute_batch(
            "INSERT INTO tags(id,media_type,label) VALUES (1,'movies','gb-12a'),(2,'movies','us-pg13'),(3,'movies','de-12');
             INSERT INTO movie_metadata(id,tmdb_id,title,year,certification,regional_certifications_json)
               VALUES (10,1010,'Regional Film',2024,'PG-13','{\"us\":\"PG-13\",\"gb\":\"12A\",\"de\":\"12\"}'),
                      (11,1011,'Scalar Film',2024,'R',NULL);
             INSERT INTO movies(id,metadata_id,path,monitored) VALUES (1,10,'/movies/Regional',1),(2,11,'/movies/Scalar',1);
             INSERT INTO movie_certification_settings(id,country) VALUES (1,'gb')
               ON CONFLICT(id) DO UPDATE SET country='gb';",
        )
        .await
        .unwrap();
        for (id, name, remove, tag, values) in [
            (1, "Configured 12A", true, 1, vec!["12A".to_owned()]),
            (2, "Configured PG-13", true, 2, vec!["PG-13".to_owned()]),
            (3, "Explicit DE 12", true, 3, vec!["DE:12".to_owned()]),
        ] {
            c.execute(
                "INSERT INTO autotagging_rules(id,media_type,name,remove_tags_automatically) VALUES (?1,'movies',?2,?3)",
                params![id, name, i64::from(remove)],
            )
            .await
            .unwrap();
            let input = Input {
                name: name.to_owned(),
                remove_tags_automatically: remove,
                tag_ids: vec![tag],
                specifications: vec![SpecificationInput {
                    name: "cert".into(),
                    negate: false,
                    required: true,
                    condition: Condition::Certification(TextValues { values }),
                }],
            };
            write_rule(&c, MediaDomain::Movies, id, &input)
                .await
                .unwrap();
        }
        // Under GB: plain "12A" and explicit "DE:12" match; plain "PG-13" does NOT cross-substitute.
        let tx = c.transaction().await.unwrap();
        assert!(apply_item(&tx, MediaDomain::Movies, 1).await.unwrap());
        tx.commit().await.unwrap();
        assert_eq!(
            crate::tags::assigned(&c, MediaDomain::Movies, 1)
                .await
                .unwrap(),
            vec![1, 3]
        );
        // Switching configured country to US flips plain selection to US without touching DE:12.
        c.execute(
            "UPDATE movie_certification_settings SET country='us' WHERE id=1",
            (),
        )
        .await
        .unwrap();
        let tx = c.transaction().await.unwrap();
        assert!(apply_item(&tx, MediaDomain::Movies, 1).await.unwrap());
        tx.commit().await.unwrap();
        assert_eq!(
            crate::tags::assigned(&c, MediaDomain::Movies, 1)
                .await
                .unwrap(),
            vec![2, 3]
        );
        // Switching to a region absent from the regional map leaves plain rating unknown (no fallback to scalar).
        c.execute(
            "UPDATE movie_certification_settings SET country='fr' WHERE id=1",
            (),
        )
        .await
        .unwrap();
        let tx = c.transaction().await.unwrap();
        assert!(apply_item(&tx, MediaDomain::Movies, 1).await.unwrap());
        tx.commit().await.unwrap();
        assert_eq!(
            crate::tags::assigned(&c, MediaDomain::Movies, 1)
                .await
                .unwrap(),
            vec![3]
        );
        // Movie without regional_certifications_json retains scalar certification fallback.
        let scalar_facts = load_facts(&c, MediaDomain::Movies, 2)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(scalar_facts.certification.as_deref(), Some("R"));
        assert!(scalar_facts.regional_certifications.is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
