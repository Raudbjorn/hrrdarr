//! Translate only completely understood criteria into bound library predicates.
//! Validate the selected revision in the same snapshot as the count and page.
use super::*;
use crate::custom_filters::{self, Filter};

#[derive(Serialize, ts_rs::TS)]
pub struct LibrarySavedFilter {
    id: i32,
    label: String,
    view: String,
    revision: String,
    criteria: Vec<String>,
    conditions: Vec<Predicate>,
    unsupported: Option<String>,
}

#[derive(Serialize, Deserialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
pub struct LibraryFilterInput {
    label: String,
    #[ts(optional)]
    view: Option<String>,
    revision: Option<String>,
    conditions: Vec<Predicate>,
}
#[derive(Deserialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
pub struct LibraryFilterDelete {
    revision: String,
}

#[derive(Serialize, Deserialize, ts_rs::TS)]
#[serde(
    tag = "operator",
    content = "value",
    rename_all = "snake_case",
    deny_unknown_fields
)]
#[ts(rename = "LibraryFilterCondition")]
enum Predicate {
    TitleContains(String),
    TitleEquals(String),
    TitleExcludes(String),
    Monitored(bool),
    Year(i64),
    YearBefore(i64),
    YearAfter(i64),
    RootIncludes(Vec<String>),
    RootExcludes(Vec<String>),
    ProfileIncludes(Vec<i64>),
    ProfileExcludes(Vec<i64>),
    TagIncludes(Vec<i64>),
    TagExcludes(Vec<i64>),
    TypeIncludes(Vec<String>),
    TypeExcludes(Vec<String>),
}

// V3 criteria may contain a scalar or an array. Reject the entire criterion
// if any value is invalid, including when the condition is negated.
fn choices<T: Ord>(
    value: &serde_json::Value,
    parse: impl Fn(&serde_json::Value) -> Option<T>,
) -> std::result::Result<Vec<T>, &'static str> {
    let entries = value
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_else(|| std::slice::from_ref(value));
    if entries.is_empty() || entries.len() > MAX_IDS {
        return Err("Choose 1 to 200 distinct values.");
    }
    let selected = entries
        .iter()
        .map(parse)
        .collect::<Option<Vec<_>>>()
        .ok_or("Invalid filter selection.")?;
    if selected.iter().collect::<BTreeSet<_>>().len() != selected.len() {
        return Err("Duplicate filter selection.");
    }
    Ok(selected)
}

fn decode(d: Domain, saved: &Filter) -> std::result::Result<Vec<Predicate>, &'static str> {
    match (d, saved.view.as_str()) {
        (_, "statistics")
        | (Domain::Tv, "series" | "seriesIndex")
        | (Domain::Movies, "movie" | "movies" | "movieIndex") => {}
        _ => return Err("This filter is for a different view."),
    }
    saved
        .filters
        .iter()
        .map(|item| {
            if item.len() != 3 || !item.contains_key("value") {
                return Err("A criterion has missing or unsupported fields.");
            }
            let value = &item["value"];
            match (
                item.get("key").and_then(|v| v.as_str()),
                item.get("type").and_then(|v| v.as_str()),
            ) {
                (Some("title"), Some(op @ ("contains" | "equal" | "notContains"))) => {
                    let term = value
                        .as_str()
                        .filter(|s| {
                            !s.trim().is_empty()
                                && s.len() <= 120
                                && !s.chars().any(char::is_control)
                        })
                        .ok_or("Expected a non-empty title of at most 120 bytes.")?;
                    Ok(match op {
                        "contains" => Predicate::TitleContains(term.to_owned()),
                        "notContains" => Predicate::TitleExcludes(term.to_owned()),
                        _ => Predicate::TitleEquals(term.to_owned()),
                    })
                }
                (Some("rootFolderPath"), Some(op @ ("equal" | "notEqual"))) => {
                    let paths = choices(value, |entry| path(entry.as_str()?).ok())?;
                    Ok(if op == "equal" {
                        Predicate::RootIncludes(paths)
                    } else {
                        Predicate::RootExcludes(paths)
                    })
                }
                (Some("seriesType"), Some(op @ ("equal" | "notEqual"))) if d == Domain::Tv => {
                    let types = choices(value, |entry| {
                        entry
                            .as_str()
                            .filter(|v| matches!(*v, "standard" | "anime" | "daily"))
                            .map(str::to_owned)
                    })?;
                    Ok(if op == "equal" {
                        Predicate::TypeIncludes(types)
                    } else {
                        Predicate::TypeExcludes(types)
                    })
                }
                (Some("qualityProfileId"), Some(op @ ("equal" | "notEqual")))
                | (Some("tags"), Some(op @ ("contains" | "notContains"))) => {
                    let ids = choices(value, |entry| {
                        entry
                            .as_i64()
                            .filter(|id| (1..=9_007_199_254_740_991).contains(id))
                    })?;
                    Ok(match op {
                        "equal" => Predicate::ProfileIncludes(ids),
                        "notEqual" => Predicate::ProfileExcludes(ids),
                        "contains" => Predicate::TagIncludes(ids),
                        _ => Predicate::TagExcludes(ids),
                    })
                }
                (Some("monitored"), Some(op @ ("equal" | "notEqual"))) => {
                    let values = choices(value, serde_json::Value::as_bool)?;
                    match values.as_slice() {
                        [value] => Ok(Predicate::Monitored(if op == "equal" {
                            *value
                        } else {
                            !*value
                        })),
                        _ => Err("Expected one monitoring choice."),
                    }
                }
                (Some("year"), Some(op @ ("equal" | "lessThan" | "greaterThan"))) => value
                    .as_i64()
                    .filter(|v| (1..=9999).contains(v))
                    .map(|v| match op {
                        "lessThan" => Predicate::YearBefore(v),
                        "greaterThan" => Predicate::YearAfter(v),
                        _ => Predicate::Year(v),
                    })
                    .ok_or("Expected a year from 1 to 9999."),
                _ => Err("This filter uses an unsupported field or comparison."),
            }
        })
        .collect()
}
fn revision(value: &Filter) -> Result<String> {
    let bytes = serde_json::to_vec(value).map_err(|_| bad("Invalid saved filter"))?;
    Ok(ring::digest::digest(&ring::digest::SHA256, &bytes)
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}
fn storage(err: crate::qualities::Error) -> Error {
    Error(
        err.0,
        "saved_filter_read_failed",
        "Could not load saved filters",
    )
}
pub(super) async fn catalog(
    State(ctx): State<Context>,
    query: RawQuery,
) -> Result<Json<Vec<LibrarySavedFilter>>> {
    no_query(query)?;
    let mut output = Vec::new();
    for saved in custom_filters::read(&ctx.db, ctx.domain, None)
        .await
        .map_err(storage)?
    {
        output.push(summary(ctx.domain, saved)?);
    }
    budget(&output)?;
    Ok(Json(output))
}
fn summary(domain: Domain, saved: Filter) -> Result<LibrarySavedFilter> {
    let parsed = decode(domain, &saved);
    let unsupported = parsed.as_ref().err().map(|s| s.to_string());
    let conditions = parsed.unwrap_or_default();
    let criteria = conditions
        .iter()
        .map(|p| match p {
            Predicate::RootIncludes(v) => format!("Under {}", v.join(", ")),
            Predicate::RootExcludes(v) => format!("Outside {}", v.join(", ")),
            Predicate::TagIncludes(v) => format!("Has any tag {v:?}"),
            Predicate::TagExcludes(v) => format!("Has none of tags {v:?}"),
            Predicate::ProfileIncludes(v) => format!("Profile in {v:?}"),
            Predicate::ProfileExcludes(v) => format!("Profile outside {v:?}"),
            Predicate::TypeIncludes(v) => format!("Type in {}", v.join(", ")),
            Predicate::TypeExcludes(v) => format!("Type outside {}", v.join(", ")),
            Predicate::TitleContains(v) => format!("Title contains “{v}”"),
            Predicate::TitleEquals(v) => format!("Title equals “{v}”"),
            Predicate::Year(v) => format!("Year is {v}"),
            Predicate::YearBefore(v) => format!("Year before {v}"),
            Predicate::YearAfter(v) => format!("Year after {v}"),
            Predicate::TitleExcludes(v) => format!("Title excludes “{v}”"),
            Predicate::Monitored(v) => if *v { "Monitored" } else { "Unmonitored" }.to_owned(),
        })
        .collect();
    Ok(LibrarySavedFilter {
        id: saved.id.ok_or_else(missing)?,
        revision: revision(&saved)?,
        label: saved.label,
        view: saved.view,
        criteria,
        conditions,
        unsupported,
    })
}
pub(super) async fn apply(
    c: &Connection,
    d: Domain,
    id: Option<i32>,
    expected: Option<String>,
    statistics: bool,
    filter: &mut String,
    values: &mut Vec<Value>,
) -> Result<()> {
    let (id, expected) = match (id, expected) {
        (None, None) => return Ok(()),
        (Some(id), Some(expected))
            if id > 0
                && expected.len() == 64
                && expected.bytes().all(|b| b.is_ascii_hexdigit()) =>
        {
            (id, expected)
        }
        _ => return Err(bad("Choose a saved filter and its revision together")),
    };
    let saved = current(c, d, id, &expected).await?;
    if saved.view == "statistics" && !statistics {
        return Err(bad("This filter is for statistics only."));
    }
    let facts = if d == Domain::Tv { "r" } else { "m" };
    let (media, tags, owner) = crate::tags::names(d);
    for predicate in decode(d, &saved).map_err(bad)? {
        let exclude = matches!(
            &predicate,
            Predicate::RootExcludes(_)
                | Predicate::TagExcludes(_)
                | Predicate::ProfileExcludes(_)
                | Predicate::TypeExcludes(_)
        );
        // EXISTS keeps unassigned owners in exclusions and avoids multiplying a
        // title when two selected tags match. Every list is bound as one value.
        let (clause, value) = match predicate {
            Predicate::RootIncludes(v) | Predicate::RootExcludes(v) => (
                format!("EXISTS(SELECT 1 FROM json_each(?) selected
                    WHERE substr(({STORED_PATH}),1,length(selected.value)+1)=selected.value||'/')"),
                selection(v)?,
            ),
            Predicate::TagIncludes(v) | Predicate::TagExcludes(v) => (
                format!("EXISTS(SELECT 1 FROM {tags} link
                    WHERE link.{owner}=r.id AND link.media_type='{media}'
                    AND link.tag_id IN (SELECT value FROM json_each(?)))"),
                selection(v)?,
            ),
            Predicate::ProfileIncludes(v) | Predicate::ProfileExcludes(v) => (
                format!("EXISTS(SELECT 1 FROM library_settings ls
                    WHERE ls.{owner}=r.id AND ls.media_type='{media}'
                    AND ls.quality_profile_id IN (SELECT value FROM json_each(?)))"),
                selection(v)?,
            ),
            Predicate::TypeIncludes(v) | Predicate::TypeExcludes(v) => (
                "EXISTS(SELECT 1 FROM library_settings ls WHERE ls.series_id=r.id AND ls.media_type='tv'
                    AND ls.series_type IN (SELECT value FROM json_each(?)))".to_owned(),
                selection(v)?,
            ),
            Predicate::TitleContains(term) => (
                format!("instr(lower({facts}.title),lower(?))>0"),
                Value::Text(term),
            ),
            Predicate::TitleExcludes(term) => (
                format!("instr(lower({facts}.title),lower(?))=0"),
                Value::Text(term),
            ),
            Predicate::YearBefore(v) => (format!("{facts}.year<?"), Value::Integer(v)),
            Predicate::YearAfter(v) => (format!("{facts}.year>?"), Value::Integer(v)),
            Predicate::TitleEquals(term) => {
                (format!("lower({facts}.title)=lower(?)"), Value::Text(term))
            }
            Predicate::Monitored(v) => ("r.monitored=?".to_owned(), Value::Integer(i64::from(v))),
            Predicate::Year(v) => (format!("{facts}.year=?"), Value::Integer(v)),
        };
        filter.push_str(if exclude { " AND NOT " } else { " AND " });
        filter.push_str(&clause);
        values.push(value);
    }
    Ok(())
}

fn selection(values: impl Serialize) -> Result<Value> {
    serde_json::to_string(&values)
        .map(Value::Text)
        .map_err(|_| bad("Invalid filter selection"))
}

async fn current(c: &Connection, d: Domain, id: i32, expected: &str) -> Result<Filter> {
    let saved = custom_filters::read_on(c, d, Some(id))
        .await
        .map_err(storage)?
        .pop()
        .ok_or(Error(
            StatusCode::NOT_FOUND,
            "saved_filter_missing",
            "Saved filter no longer exists. Reload filters.",
        ))?;
    if revision(&saved)? != expected {
        return Err(Error(
            StatusCode::CONFLICT,
            "saved_filter_changed",
            "Saved filter changed. Reload filters before applying it again.",
        ));
    }
    Ok(saved)
}

impl Predicate {
    fn encode(self) -> serde_json::Map<String, serde_json::Value> {
        use serde_json::Value as JsonValue;
        let (key, op, value) = match self {
            Self::RootIncludes(v) => ("rootFolderPath", "equal", serde_json::json!(v)),
            Self::RootExcludes(v) => ("rootFolderPath", "notEqual", serde_json::json!(v)),
            Self::TagIncludes(v) => ("tags", "contains", serde_json::json!(v)),
            Self::TagExcludes(v) => ("tags", "notContains", serde_json::json!(v)),
            Self::ProfileIncludes(v) => ("qualityProfileId", "equal", serde_json::json!(v)),
            Self::ProfileExcludes(v) => ("qualityProfileId", "notEqual", serde_json::json!(v)),
            Self::TypeIncludes(v) => ("seriesType", "equal", serde_json::json!(v)),
            Self::TypeExcludes(v) => ("seriesType", "notEqual", serde_json::json!(v)),
            Self::TitleContains(v) => ("title", "contains", JsonValue::String(v)),
            Self::TitleEquals(v) => ("title", "equal", JsonValue::String(v)),
            Self::TitleExcludes(v) => ("title", "notContains", JsonValue::String(v)),
            Self::Year(v) => ("year", "equal", JsonValue::from(v)),
            Self::YearBefore(v) => ("year", "lessThan", JsonValue::from(v)),
            Self::YearAfter(v) => ("year", "greaterThan", JsonValue::from(v)),
            Self::Monitored(v) => ("monitored", "equal", JsonValue::Bool(v)),
        };
        [
            ("key".into(), JsonValue::from(key)),
            ("type".into(), JsonValue::from(op)),
            ("value".into(), value),
        ]
        .into_iter()
        .collect()
    }
}
fn write_error(err: crate::qualities::Error) -> Error {
    if err.0.is_client_error() {
        Error(err.0, err.1, err.2)
    } else {
        Error(
            err.0,
            "saved_filter_write_failed",
            "Could not save list filter",
        )
    }
}
async fn editable(c: &Connection, d: Domain, id: i32, expected: &str) -> Result<Filter> {
    let old = current(c, d, id, expected).await?;
    decode(d, &old).map_err(bad)?;
    Ok(old)
}
pub(super) async fn save(
    State(ctx): State<Context>,
    query: RawQuery,
    path: Option<Path<i32>>,
    payload: std::result::Result<Json<LibraryFilterInput>, JsonRejection>,
) -> Result<(StatusCode, Json<LibrarySavedFilter>)> {
    no_query(query)?;
    let input = body(payload)?;
    let id = path.map(|Path(id)| id);
    let c = ctx.db.connect().await?;
    let tx = c
        .transaction_with_behavior(libsql::TransactionBehavior::Immediate)
        .await?;
    let result = async {
        let view = match (id, input.revision, input.view) {
            (None, None, Some(view)) if view == "statistics" => view,
            (None, None, None) => if ctx.domain == Domain::Tv {
                "series"
            } else {
                "movie"
            }
            .to_owned(),
            (Some(id), Some(revision), None) if id > 0 => {
                editable(&tx, ctx.domain, id, &revision).await?.view
            }
            _ => {
                return Err(bad(
                    "Set statistics view only on creation and supply a revision only when editing",
                ));
            }
        };
        let value = Filter {
            id,
            view,
            label: input.label,
            filters: input
                .conditions
                .into_iter()
                .map(Predicate::encode)
                .collect(),
        };
        decode(ctx.domain, &value).map_err(bad)?;
        let saved = custom_filters::save_on(&tx, ctx.domain, id, value)
            .await
            .map_err(write_error)?;
        summary(ctx.domain, saved)
    }
    .await;
    match result {
        Ok(saved) => {
            tx.commit().await?;
            Ok((
                if id.is_none() {
                    StatusCode::CREATED
                } else {
                    StatusCode::OK
                },
                Json(saved),
            ))
        }
        Err(err) => {
            tx.rollback().await?;
            Err(err)
        }
    }
}
pub(super) async fn remove(
    State(ctx): State<Context>,
    Path(id): Path<i32>,
    query: std::result::Result<Query<LibraryFilterDelete>, QueryRejection>,
) -> Result<StatusCode> {
    let Query(input) = query.map_err(|_| bad("Supply a filter revision"))?;
    let c = ctx.db.connect().await?;
    let tx = c
        .transaction_with_behavior(libsql::TransactionBehavior::Immediate)
        .await?;
    let result = async {
        editable(&tx, ctx.domain, id, &input.revision).await?;
        custom_filters::remove_on(&tx, ctx.domain, id)
            .await
            .map_err(write_error)
    }
    .await;
    match result {
        Ok(()) => {
            tx.commit().await?;
            Ok(StatusCode::NO_CONTENT)
        }
        Err(err) => {
            tx.rollback().await?;
            Err(err)
        }
    }
}
