//! TMDb movie lists (Radarr "TMDb Popular/List/Person/Company/Keyword") over the TMDb v3 API.
//!
//! Authentication is a TMDb v4 "API Read Access Token" sent as `Authorization: Bearer` (never in the
//! URL). Pages are requested with `page`; fetching stops at `limit` items, at `total_pages`, or on an
//! empty page. A list needing more than [`MAX_PAGES`] requests before reaching the limit fails with
//! `resource_limit`. Custom lists and person, company and keyword sources skip undated movies;
//! charts keep them without a year. TMDb lists poll at most every 12 hours.
//!
//! The chart lists (popular, top rated, now playing, upcoming) read TMDb's dedicated endpoints. With
//! any filter set (minimum rating or votes, a US certification, included or excluded genres, an
//! original language) they read `/3/discover/movie` instead: popular sorts by popularity, top rated
//! by rating, and now playing and upcoming select primary release dates from three months ago to
//! today and from today to three months ahead (UTC).
//!
//! `/3/discover/movie` results (person, company, keyword and filtered charts) are read strictly: each
//! page must echo its number and keep the announced `total_pages`/`total_results`, an empty page is
//! accepted only as the whole of an empty result (never one announcing results), and a page
//! repeating an earlier page's movies fails the fetch with `invalid_response` instead of being
//! counted again.
use super::*;
use crate::import_lists::model::{ListItem, SettingValue};
use chrono::{Months, NaiveDate, Utc};

pub(super) const ORIGIN: &str = "https://api.themoviedb.org";
pub(super) const LIMIT_MAX: i64 = 1000;
/// TMDb returns 20 titles per page. Bound requests even for mixed or sparse lists.
pub(super) const MAX_PAGES: usize = LIMIT_MAX as usize / 20;
const MAX_SAFE: i64 = 9_007_199_254_740_991;
/// Radarr's TMDb lists refresh at most every 12 hours.
const MIN_INTERVAL_MINUTES: i64 = 12 * 60;
const CHARTS: &[&str] = &["popular", "top_rated", "upcoming", "now_playing"];
/// Release window of the filtered now-playing and upcoming lists.
const RELEASE_WINDOW_MONTHS: u32 = 3;
const CERTIFICATIONS: &[(&str, &str)] = &[
    ("NR", "Not rated"),
    ("G", "G"),
    ("PG", "PG"),
    ("PG-13", "PG-13"),
    ("R", "R"),
    ("NC-17", "NC-17"),
];
const GENRE_IDS_MAX: usize = 50;
const VOTE_COUNT_MAX: i64 = 1_000_000_000;
/// Chart-only discover filters.
const CHART_ONLY_FILTERS: &[&str] = &[
    "vote_average_min",
    "vote_count_min",
    "certification",
    "with_genres",
    "without_genres",
    "original_language",
];
/// Company discover filters supported on chart lists and company lists.
const COMPANY_FILTERS: &[&str] = &["with_companies", "without_companies"];

pub fn implementation() -> Implementation {
    Implementation {
        name: "tmdb",
        label: "TMDb",
        description: "Popular, top rated, upcoming or now-playing movies, a TMDb list, or movies by person, company or keyword. \
            Needs a TMDb v4 read access token.",
        domains: &[MediaDomain::Movies],
        default_interval_minutes: MIN_INTERVAL_MINUTES,
        min_interval_minutes: MIN_INTERVAL_MINUTES,
        fields: fields,
        discontinued: None,
    }
}
fn fields() -> Vec<Field> {
    vec![
        field(
            "list_type",
            "List type",
            FieldKind::Select,
            "Which TMDb collection to import.",
        )
        .options(&[
            ("popular", "Popular"),
            ("top_rated", "Top rated"),
            ("upcoming", "Upcoming"),
            ("now_playing", "Now playing"),
            ("list", "Custom list"),
            ("person", "Person"),
            ("company", "Company"),
            ("keyword", "Keyword"),
        ])
        .with_default(text_default("popular")),
        field(
            "target_id",
            "Target ID",
            FieldKind::Number,
            "TMDb list, person, company or keyword id; required for those list types.",
        )
        .range(1, MAX_SAFE),
        field(
            "limit",
            "Item limit",
            FieldKind::Number,
            "Maximum movies to import. Custom, person, company and keyword lists skip movies without a release date.",
        )
        .range(1, LIMIT_MAX)
        .with_default(SettingValue::Int(LIMIT_MAX)),
        field(
            "vote_average_min",
            "Minimum rating",
            FieldKind::Text,
            "Chart lists: minimum TMDb vote average from 0 to 10 with at most one decimal, for example 6.5.",
        )
        .max_length(4),
        field(
            "vote_count_min",
            "Minimum votes",
            FieldKind::Number,
            "Chart lists: minimum number of TMDb votes.",
        )
        .range(1, VOTE_COUNT_MAX),
        field(
            "certification",
            "Certification",
            FieldKind::Select,
            "Chart lists: one US certification.",
        )
        .options(CERTIFICATIONS),
        field(
            "with_genres",
            "Include genre IDs",
            FieldKind::Text,
            "Chart lists: TMDb genre IDs separated by commas (all must match) or pipes (any may match).",
        )
        .max_length(512),
        field(
            "without_genres",
            "Exclude genre IDs",
            FieldKind::Text,
            "Chart lists: TMDb genre IDs separated by commas or pipes; movies with any of them are left out.",
        )
        .max_length(512),
        field(
            "with_companies",
            "Include company IDs",
            FieldKind::Text,
            "Chart and company lists: TMDb production company IDs separated by commas (all must match) or pipes (any may match).",
        )
        .max_length(512),
        field(
            "without_companies",
            "Exclude company IDs",
            FieldKind::Text,
            "Chart and company lists: TMDb production company IDs separated by commas or pipes; movies from them are left out.",
        )
        .max_length(512),
        field(
            "original_language",
            "Original language",
            FieldKind::Text,
            "Chart lists: two lowercase letters (ISO 639-1), for example en or is.",
        )
        .max_length(2),
        field(
            "access_token",
            "Read access token",
            FieldKind::Text,
            "TMDb v4 API read access token; sent as a bearer token. Optional when HRRDARR_TMDB_ACCESS_TOKEN is configured.",
        )
        .required()
        .secret(),
    ]
}

fn text<'a>(settings: &'a BTreeMap<String, SettingValue>, key: &str) -> Option<&'a str> {
    match settings.get(key) {
        Some(SettingValue::Text(t)) if !t.is_empty() => Some(t),
        _ => None,
    }
}
fn has_any(settings: &BTreeMap<String, SettingValue>, keys: &[&str]) -> bool {
    keys.iter().any(|key| match settings.get(*key) {
        Some(SettingValue::Text(t)) => !t.is_empty(),
        Some(_) => true,
        None => false,
    })
}
fn filtered(settings: &BTreeMap<String, SettingValue>) -> bool {
    has_any(settings, CHART_ONLY_FILTERS) || has_any(settings, COMPANY_FILTERS)
}
/// `0` to `10` with at most one decimal and no leading zero (`6`, `6.5`, `10`, `0.5`).
fn valid_vote_average(value: &str) -> bool {
    let (whole, fraction) = value.split_once('.').unwrap_or((value, ""));
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    digits(whole)
        && (whole == "0" || !whole.starts_with('0'))
        && ((fraction.is_empty() && !value.ends_with('.'))
            || (fraction.len() == 1 && digits(fraction)))
        && value
            .parse::<f64>()
            .is_ok_and(|n| (0.0..=10.0).contains(&n))
}
/// Positive TMDb IDs joined by one kind of separator, `,` (all) or `|` (any), without repeats.
fn valid_tmdb_ids(value: &str) -> bool {
    let separator = if value.contains('|') { '|' } else { ',' };
    let mut seen = BTreeSet::new();
    value.split(separator).all(|id| {
        id.bytes().all(|b| b.is_ascii_digit())
            && id
                .parse::<i64>()
                .ok()
                .filter(|n| (1..=MAX_SAFE).contains(n) && id == n.to_string())
                .is_some_and(|n| seen.insert(n))
    }) && seen.len() <= GENRE_IDS_MAX
}

/// Combinations and formats the field schema cannot express. Run when a list is saved and again
/// before every fetch.
pub fn validate(settings: &BTreeMap<String, SettingValue>) -> Result<(), &'static str> {
    let list_type = text(settings, "list_type").unwrap_or("popular");
    if has_any(settings, CHART_ONLY_FILTERS) && !CHARTS.contains(&list_type) {
        return Err(
            "Rating, vote, certification, genre and language filters apply to popular, top_rated, now_playing and upcoming",
        );
    }
    if has_any(settings, COMPANY_FILTERS) && !CHARTS.contains(&list_type) && list_type != "company"
    {
        return Err(
            "Company filters apply to popular, top_rated, now_playing, upcoming and company",
        );
    }
    if list_type == "company"
        && settings.get("target_id").is_none()
        && text(settings, "with_companies").is_none()
        && text(settings, "without_companies").is_some()
    {
        return Err("Company lists require a TMDb company ID or include company IDs");
    }
    if text(settings, "vote_average_min").is_some_and(|v| !valid_vote_average(v)) {
        return Err("Minimum rating must be from 0 to 10 with at most one decimal");
    }
    for key in ["with_genres", "without_genres"] {
        if text(settings, key).is_some_and(|v| !valid_tmdb_ids(v)) {
            return Err(
                "Genre IDs must be distinct positive TMDb IDs separated by commas or by pipes (at most 50)",
            );
        }
    }
    for key in ["with_companies", "without_companies"] {
        if text(settings, key).is_some_and(|v| !valid_tmdb_ids(v)) {
            return Err(
                "Company IDs must be distinct positive TMDb IDs separated by commas or by pipes (at most 50)",
            );
        }
    }
    if list_type == "company"
        && let (Some(SettingValue::Int(primary)), Some(extra)) =
            (settings.get("target_id"), text(settings, "with_companies"))
    {
        let sep = if extra.contains('|') { '|' } else { ',' };
        let mut seen = BTreeSet::from([*primary]);
        for part in extra.split(sep) {
            if let Ok(id) = part.parse::<i64>() {
                seen.insert(id);
            }
        }
        if seen.len() > GENRE_IDS_MAX {
            return Err("Company IDs (including target_id) must have at most 50 distinct TMDb IDs");
        }
    }
    if text(settings, "original_language")
        .is_some_and(|v| v.len() != 2 || !v.bytes().all(|b| b.is_ascii_lowercase()))
    {
        return Err("Original language must be two lowercase letters");
    }
    Ok(())
}

/// The discover query for a filtered chart list, without `page` and `sort_by`, ending in `&`.
fn chart_query(
    list: &ListRuntime,
    list_type: &str,
    today: NaiveDate,
) -> Result<String, FetchError> {
    let window = Months::new(RELEASE_WINDOW_MONTHS);
    let (from, to) = match list_type {
        "now_playing" => (today.checked_sub_months(window), Some(today)),
        "upcoming" => (Some(today), today.checked_add_months(window)),
        _ => (None, None),
    };
    let mut query = String::new();
    if matches!(list_type, "now_playing" | "upcoming") {
        let (from, to) = from.zip(to).ok_or(FetchError::InvalidSettings)?;
        query.push_str(&format!(
            "primary_release_date.gte={from}&primary_release_date.lte={to}&"
        ));
    }
    if let Some(value) = list.text("vote_average_min") {
        query.push_str(&format!("vote_average.gte={}&", encode(value)));
    }
    if let Some(value) = list.int("vote_count_min") {
        query.push_str(&format!("vote_count.gte={value}&"));
    }
    if let Some(value) = list.text("certification") {
        query.push_str(&format!(
            "certification_country=US&certification={}&",
            encode(value)
        ));
    }
    for (setting, param) in [
        ("with_genres", "with_genres"),
        ("without_genres", "without_genres"),
        ("with_companies", "with_companies"),
        ("without_companies", "without_companies"),
        ("original_language", "with_original_language"),
    ] {
        if let Some(value) = list.text(setting) {
            query.push_str(&format!("{param}={}&", encode(value)));
        }
    }
    Ok(query)
}

fn company_query(list: &ListRuntime) -> Result<String, FetchError> {
    let primary = match list.int("target_id") {
        Some(id) if (1..=MAX_SAFE).contains(&id) => Some(id),
        Some(_) => return Err(FetchError::InvalidSettings),
        None => None,
    };
    let extra = list.text("with_companies");
    let include = match (primary, extra) {
        (Some(id), None) => id.to_string(),
        (None, Some(ids)) => ids.to_owned(),
        (Some(id), Some(ids)) => {
            let sep = if ids.contains('|') { '|' } else { ',' };
            let mut parts = vec![id.to_string()];
            let mut seen = BTreeSet::from([id]);
            for part in ids.split(sep) {
                let n = part
                    .parse::<i64>()
                    .map_err(|_| FetchError::InvalidSettings)?;
                if seen.insert(n) {
                    if seen.len() > GENRE_IDS_MAX {
                        return Err(FetchError::InvalidSettings);
                    }
                    parts.push(part.to_owned());
                }
            }
            parts.join(&sep.to_string())
        }
        (None, None) => return Err(FetchError::InvalidSettings),
    };
    let mut query = format!("with_companies={}&", encode(&include));
    if let Some(excluded) = list.text("without_companies") {
        query.push_str(&format!("without_companies={}&", encode(excluded)));
    }
    Ok(query)
}

/// Request path, fixed query (ending in `&` when present), the `sort_by` value, and whether the
/// endpoint is `/3/discover/movie` (read strictly).
struct Endpoint {
    path: String,
    fixed: String,
    sort: Option<&'static str>,
    discover: bool,
}
fn endpoint(list: &ListRuntime, list_type: &str, today: NaiveDate) -> Result<Endpoint, FetchError> {
    let target = || match list.int("target_id") {
        Some(id) if (1..=MAX_SAFE).contains(&id) => Ok(id),
        _ => Err(FetchError::InvalidSettings),
    };
    let discover = |fixed: String, sort: &'static str| Endpoint {
        path: "/3/discover/movie".into(),
        fixed,
        sort: Some(sort),
        discover: true,
    };
    Ok(match list_type {
        "popular" | "top_rated" | "upcoming" | "now_playing" if filtered(&list.settings) => {
            let sort = if list_type == "top_rated" {
                "vote_average.desc"
            } else {
                "popularity.desc"
            };
            discover(chart_query(list, list_type, today)?, sort)
        }
        "popular" | "top_rated" | "upcoming" | "now_playing" => Endpoint {
            path: format!("/3/movie/{list_type}"),
            fixed: String::new(),
            sort: None,
            discover: false,
        },
        "list" => Endpoint {
            path: format!("/3/list/{}", target()?),
            fixed: String::new(),
            sort: None,
            discover: false,
        },
        "person" => discover(format!("with_cast={}&", target()?), "popularity.desc"),
        "company" => discover(company_query(list)?, "popularity.desc"),
        "keyword" => discover(format!("with_keywords={}&", target()?), "popularity.desc"),
        _ => return Err(FetchError::InvalidSettings),
    })
}

fn year_from_date(value: Option<&Value>) -> Result<Option<i64>, FetchError> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) if s.is_empty() => Ok(None),
        Some(Value::String(s)) => {
            let year = s.get(..4).filter(|y| y.bytes().all(|b| b.is_ascii_digit()));
            match year.and_then(|y| y.parse::<i64>().ok()) {
                Some(y) if (1..=9999).contains(&y) => Ok(Some(y)),
                _ => Err(FetchError::InvalidResponse),
            }
        }
        Some(_) => Err(FetchError::InvalidResponse),
    }
}

/// One page: the movies, `total_pages` when present, and the raw entry count.
pub fn parse_page(document: &Value) -> Result<(Vec<ListItem>, Option<i64>, usize), FetchError> {
    let object = document.as_object().ok_or(FetchError::InvalidResponse)?;
    let entries = object
        .get("results")
        .or_else(|| object.get("items"))
        .and_then(Value::as_array)
        .ok_or(FetchError::InvalidResponse)?;
    let total_pages = match object.get("total_pages") {
        None | Some(Value::Null) => None,
        Some(Value::Number(n)) => Some(
            n.as_i64()
                .filter(|n| *n >= 0)
                .ok_or(FetchError::InvalidResponse)?,
        ),
        Some(_) => return Err(FetchError::InvalidResponse),
    };
    let mut items = Vec::with_capacity(entries.len());
    for entry in entries {
        let entry = entry.as_object().ok_or(FetchError::InvalidResponse)?;
        match entry.get("media_type") {
            None | Some(Value::Null) => {}
            Some(Value::String(kind)) if kind == "movie" => {}
            Some(Value::String(_)) => continue,
            Some(_) => return Err(FetchError::InvalidResponse),
        }
        items.push(ListItem {
            tvdb_id: None,
            tmdb_id: id_of(entry.get("id"))?,
            imdb_id: None,
            title: title_of(entry.get("title")),
            year: year_from_date(entry.get("release_date"))?,
            ..Default::default()
        });
    }
    Ok((items, total_pages, entries.len()))
}

/// Strict page accounting for `/3/discover/movie`: the page echoes its number, the announced totals
/// stay put, an empty page ends nothing but an empty result, and no page repeats an earlier one.
#[derive(Default)]
struct DiscoverPages {
    total_pages: Option<i64>,
    total_results: Option<i64>,
    pages: BTreeSet<Vec<Option<i64>>>,
}
impl DiscoverPages {
    fn check(
        &mut self,
        page: usize,
        document: &Value,
        items: &[ListItem],
        raw: usize,
    ) -> Result<(), FetchError> {
        let number = |key: &str| match document.get(key) {
            Some(Value::Number(n)) => n.as_i64().filter(|n| *n >= 0),
            _ => None,
        };
        if number("page") != Some(page as i64) {
            return Err(FetchError::InvalidResponse);
        }
        let total = number("total_pages").ok_or(FetchError::InvalidResponse)?;
        if self.total_pages.replace(total).is_some_and(|t| t != total) {
            return Err(FetchError::InvalidResponse);
        }
        if let Some(value) = document.get("total_results") {
            let results = match value {
                Value::Number(n) => n.as_i64().filter(|n| *n >= 0),
                _ => None,
            }
            .ok_or(FetchError::InvalidResponse)?;
            if self
                .total_results
                .replace(results)
                .is_some_and(|r| r != results)
            {
                return Err(FetchError::InvalidResponse);
            }
            // A page and its announced count must agree on whether there is anything at all: an
            // empty page claiming results would otherwise replace the snapshot with nothing.
            if (raw == 0) != (results == 0) {
                return Err(FetchError::InvalidResponse);
            }
        }
        if (raw == 0 && (page > 1 || total > 1)) || (raw > 0 && total == 0) {
            return Err(FetchError::InvalidResponse);
        }
        let mut ids: Vec<Option<i64>> = items.iter().map(|i| i.tmdb_id).collect();
        ids.sort_unstable();
        if raw > 0 && !self.pages.insert(ids) {
            return Err(FetchError::InvalidResponse);
        }
        Ok(())
    }
}

pub async fn fetch(transport: &Transport, list: &ListRuntime) -> Fetched {
    validate(&list.settings).map_err(|_| FetchError::InvalidSettings)?;
    let token = list.need_secret("access_token")?;
    let limit = list.int("limit").unwrap_or(LIMIT_MAX);
    if !(1..=LIMIT_MAX).contains(&limit) {
        return Err(FetchError::InvalidSettings);
    }
    let limit = limit as usize;
    let list_type = list.text("list_type").unwrap_or("popular");
    let require_date = !CHARTS.contains(&list_type);
    let Endpoint {
        path,
        fixed,
        sort,
        discover,
    } = endpoint(list, list_type, Utc::now().date_naive())?;
    let bearer = format!("Bearer {token}");
    let sort = sort.map_or(String::new(), |s| format!("&sort_by={s}"));
    let mut pages = DiscoverPages::default();
    let mut items: Vec<ListItem> = Vec::new();
    for page in 1..=MAX_PAGES {
        let url = format!("{ORIGIN}{path}?{fixed}page={page}{sort}");
        let document = get_json(transport, url, &[("authorization", &bearer)]).await?;
        let (parsed, total_pages, raw) = parse_page(&document)?;
        if discover {
            pages.check(page, &document, &parsed, raw)?;
        }
        items.extend(
            parsed
                .into_iter()
                .filter(|item| !require_date || item.year.is_some()),
        );
        let last = total_pages.is_some_and(|total| page as i64 >= total);
        if items.len() >= limit || raw == 0 || last {
            items.truncate(limit);
            return finish(list.media, items);
        }
    }
    Err(FetchError::ResourceLimit)
}
