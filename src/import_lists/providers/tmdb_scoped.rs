//! Domain-specific TMDb lists. A TV TMDb ID is a stable source identity,
//! never the TVDB ID used to add a series. Resolve the latter per pending
//! item, so one unavailable mapping cannot discard the complete snapshot.
use super::tmdb::{LIMIT_MAX, MAX_PAGES, ORIGIN};
use super::*;
use chrono::{Days, NaiveDate, Utc};

pub const TV_ACCOUNT: &str = "tmdb_tv_account";
pub const MOVIE_USER: &str = "tmdb_movie_user";
pub const TV_LIST: &str = "tmdb_tv_list";
pub const TV_DISCOVER: &str = "tmdb_tv_discover";
pub const TV_PERSON: &str = "tmdb_tv_person";
pub const MOVIE_PERSON: &str = "tmdb_movie_person";
const MAX_FILTER_IDS: usize = 50;
const MAX_DAYS: i64 = 36525;
const TV_MINUTES: i64 = 360;
const MOVIE_MINUTES: i64 = 720;
const SORT: &[(&str, &str)] = &[
    ("popularity.desc", "Popularity (descending)"),
    ("popularity.asc", "Popularity (ascending)"),
    ("first_air_date.asc", "First air date (ascending)"),
    ("first_air_date.desc", "First air date (descending)"),
    ("name.asc", "Name (ascending)"),
    ("name.desc", "Name (descending)"),
    ("original_name.asc", "Original name (ascending)"),
    ("original_name.desc", "Original name (descending)"),
    ("vote_average.asc", "Average rating (ascending)"),
    ("vote_average.desc", "Average rating (descending)"),
    ("vote_count.asc", "Vote count (ascending)"),
    ("vote_count.desc", "Vote count (descending)"),
];
const CREW: &[(&str, &str)] = &[
    ("directing", "Directing"),
    ("production", "Production"),
    ("sound", "Sound"),
    ("writing", "Writing"),
    ("art", "Art"),
    ("camera", "Camera"),
    ("costume_makeup", "Costume & Make-Up"),
    ("crew", "Crew"),
    ("editing", "Editing"),
    ("lighting", "Lighting"),
    ("visual_effects", "Visual Effects"),
];

pub fn tv_source(name: &str) -> bool {
    matches!(name, TV_ACCOUNT | TV_LIST | TV_DISCOVER | TV_PERSON)
}
pub fn implementations() -> [Implementation; 6] {
    let tv = |name, label, description, fields| Implementation {
        name,
        label,
        description,
        domains: &[MediaDomain::Tv],
        default_interval_minutes: TV_MINUTES,
        min_interval_minutes: TV_MINUTES,
        fields,
        discontinued: None,
    };
    [
        tv(
            TV_ACCOUNT,
            "TMDb TV account",
            "Series from an authorized TMDb account.",
            (|| account_fields(true)) as fn() -> Vec<Field>,
        ),
        Implementation {
            name: MOVIE_USER,
            label: "TMDb movie user",
            description: "Movies from an authorized TMDb account.",
            domains: &[MediaDomain::Movies],
            default_interval_minutes: MOVIE_MINUTES,
            min_interval_minutes: MOVIE_MINUTES,
            fields: || account_fields(false),
            discontinued: None,
        },
        tv(
            TV_LIST,
            "TMDb TV list",
            "Series from a TMDb v4 list. Choose one list ID. Movies are skipped.",
            list_fields as fn() -> Vec<Field>,
        ),
        tv(
            TV_DISCOVER,
            "TMDb TV Discover",
            "Filter series by airing dates, networks, votes and genres. Dates move with each sync.",
            discover_fields,
        ),
        tv(
            TV_PERSON,
            "TMDb TV credits",
            "Series featuring a person in the cast or selected crew departments.",
            person_fields,
        ),
        Implementation {
            name: MOVIE_PERSON,
            label: "TMDb movie credits",
            description: "Movies with a release date featuring a person in the cast or selected crew departments.",
            domains: &[MediaDomain::Movies],
            default_interval_minutes: MOVIE_MINUTES,
            min_interval_minutes: MOVIE_MINUTES,
            fields: person_fields,
            discontinued: None,
        },
    ]
}
fn common(mut fields: Vec<Field>) -> Vec<Field> {
    fields.push(
        field(
            "limit",
            "Item limit",
            FieldKind::Number,
            "Maximum distinct matching titles to keep.",
        )
        .range(1, LIMIT_MAX)
        .with_default(SettingValue::Int(LIMIT_MAX)),
    );
    fields.push(
        field(
            "access_token",
            "Read access token",
            FieldKind::Text,
            "TMDb bearer token with read access to this source. Read-token lists fall back to HRRDARR_TMDB_ACCESS_TOKEN; account lists require a user grant token.",
        )
        .required()
        .secret(),
    );
    fields
}
fn account_fields(tv: bool) -> Vec<Field> {
    let kind = if tv {
        field("account_list_type", "TV list", FieldKind::Number, "")
            .range(0, 3)
            .options(&[
                ("0", "Favorites"),
                ("1", "Rated"),
                ("2", "Recommendations"),
                ("3", "Watchlist"),
            ])
            .with_default(SettingValue::Int(3))
    } else {
        field("list_type", "Movie list", FieldKind::Number, "")
            .range(1, 4)
            .options(&[
                ("1", "Watchlist"),
                ("2", "Recommendations"),
                ("3", "Rated"),
                ("4", "Favorites"),
            ])
            .with_default(SettingValue::Int(1))
    };
    common(vec![
        field(
            "account_id",
            "Account ID",
            FieldKind::Text,
            "TMDb v4 account ID from your user grant",
        )
        .required()
        .max_length(128),
        kind,
    ])
}
fn valid_account(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
}

#[derive(serde::Serialize)]
pub(crate) struct AccountList {
    pub(crate) id: i64,
    pub(crate) name: String,
    pub(crate) item_count: u64,
}

pub(crate) async fn account_lists(
    transport: &Transport,
    account: &str,
    access: &str,
) -> Result<Vec<AccountList>, FetchError> {
    if !valid_account(account) || token(Some(access)).is_err() {
        return Err(FetchError::InvalidSettings);
    }
    let bearer = format!("Bearer {access}");
    let mut choices = Vec::new();
    let mut seen = BTreeSet::new();
    let mut announced = None;
    for page in 1..=MAX_PAGES {
        let doc = get_json(
            transport,
            format!("{ORIGIN}/4/account/{account}/lists?page={page}"),
            &[("authorization", bearer.as_str())],
        )
        .await?;
        let total = doc["total_pages"]
            .as_u64()
            .ok_or(FetchError::InvalidResponse)?;
        let rows = doc["results"]
            .as_array()
            .ok_or(FetchError::InvalidResponse)?;
        if total > MAX_PAGES as u64 || choices.len() + rows.len() > LIMIT_MAX as usize {
            return Err(FetchError::ResourceLimit);
        }
        if doc["page"].as_u64() != Some(page as u64)
            || announced.replace(total).is_some_and(|old| old != total)
            || (rows.is_empty() && (total > 1 || page > 1))
            || (total == 0 && !rows.is_empty())
        {
            return Err(FetchError::InvalidResponse);
        }
        for row in rows {
            let id = identity(row)?;
            let name = row["name"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty() && s.len() <= 1024)
                .ok_or(FetchError::InvalidResponse)?;
            let item_count = row["item_count"]
                .as_u64()
                .filter(|&n| n <= MAX_SAFE as u64)
                .ok_or(FetchError::InvalidResponse)?;
            if !seen.insert(id) {
                return Err(FetchError::InvalidResponse);
            }
            choices.push(AccountList {
                id,
                name: name.to_owned(),
                item_count,
            });
        }
        if page as u64 >= total {
            return Ok(choices);
        }
    }
    Err(FetchError::ResourceLimit)
}

fn account_url(list: &ListRuntime) -> Result<String, FetchError> {
    let account = list.need_text("account_id")?;
    let tv = list.media == MediaDomain::Tv;
    let id = list
        .int(if tv { "account_list_type" } else { "list_type" })
        .ok_or(FetchError::InvalidSettings)?;
    let endpoint = match (tv, id) {
        (true, 0) | (false, 4) => "favorites",
        (true, 1) | (false, 3) => "rated",
        (_, 2) => "recommendations",
        (true, 3) | (false, 1) => "watchlist",
        _ => return Err(FetchError::InvalidSettings),
    };
    let sort = if endpoint == "recommendations" {
        ""
    } else {
        "sort_by=created_at.desc&"
    };
    let domain = if tv { "tv" } else { "movie" };
    Ok(format!(
        "{ORIGIN}/4/account/{account}/{domain}/{endpoint}?{sort}"
    ))
}
fn list_fields() -> Vec<Field> {
    common(vec![
        field(
            "list_id",
            "Manual list ID",
            FieldKind::Number,
            "Enter a v4 list ID here or supply the ID selected from your account below.",
        )
        .range(1, MAX_SAFE),
        field(
            "account_list_id",
            "List ID from account",
            FieldKind::Number,
            "Load your account lists with a TMDb v4 account ID and user access token.",
        )
        .range(1, MAX_SAFE),
    ])
}
fn person_fields() -> Vec<Field> {
    let mut fields = vec![
        field("person_id", "TMDb person ID", FieldKind::Number, "")
            .range(1, MAX_SAFE)
            .required(),
        field(
            "include_cast",
            "Include cast appearances",
            FieldKind::Boolean,
            "",
        )
        .with_default(SettingValue::Bool(true)),
    ];
    fields.extend(CREW.iter().map(|&(name, label)| {
        field(name, label, FieldKind::Boolean, "").with_default(SettingValue::Bool(false))
    }));
    common(fields)
}
fn discover_fields() -> Vec<Field> {
    let mut fields=vec![
        field("sort_by","Sort by",FieldKind::Select,"").options(SORT).with_default(text_default(SORT[0].0)),
        field("air_date_min_days","Earliest air date (days from today)",FieldKind::Number,"Use negative numbers for past dates, zero for today and positive numbers for future dates.").range(-MAX_DAYS,MAX_DAYS),
        field("air_date_max_days","Latest air date (days from today)",FieldKind::Number,"Both endpoints are inclusive and use UTC.").range(-MAX_DAYS,MAX_DAYS),
        field("include_null_first_air_dates","Include unknown premieres",FieldKind::Boolean,"").with_default(SettingValue::Bool(false)),
        field("original_language","Original language",FieldKind::Text,"Two lowercase letters, for example is or en.").max_length(2),
        field("vote_average_min","Minimum rating",FieldKind::Text,"From 0 to 10, for example 7.5.").max_length(6),
        field("vote_count_min","Minimum votes",FieldKind::Number,"").range(0,MAX_SAFE),
    ];
    for (name, label) in [
        ("with_genres", "Genre IDs"),
        ("with_networks", "Network IDs"),
        ("with_keywords", "Keyword IDs"),
        ("with_companies", "Production company IDs"),
    ] {
        fields.push(field(
            name,
            label,
            FieldKind::Text,
            "Use commas to match all IDs or pipes (|) to match any. Up to 50 distinct TMDb IDs.",
        ));
    }
    common(fields)
}

pub fn validate(name: &str, settings: &BTreeMap<String, SettingValue>) -> Result<(), &'static str> {
    let integer = |key: &str| match settings.get(key) {
        Some(SettingValue::Int(n)) => Some(*n),
        _ => None,
    };
    let selected = |key: &str| matches!(settings.get(key), Some(SettingValue::Bool(true)));
    match name {
        TV_ACCOUNT | MOVIE_USER if !matches!(settings.get("account_id"),Some(SettingValue::Text(id)) if valid_account(id)) => {
            Err("Use a TMDb v4 account ID")
        }
        TV_LIST if integer("list_id").is_some() == integer("account_list_id").is_some() => {
            Err("Choose exactly one TMDb list ID")
        }
        TV_PERSON | MOVIE_PERSON
            if !selected("include_cast") && !CREW.iter().any(|(key, _)| selected(key)) =>
        {
            Err("Choose cast or at least one crew department")
        }
        TV_DISCOVER => {
            if let (Some(min), Some(max)) =
                (integer("air_date_min_days"), integer("air_date_max_days"))
                && min > max
            {
                return Err("Earliest air date must not exceed latest air date");
            }
            for (key, value) in settings {
                let SettingValue::Text(text) = value else {
                    continue;
                };
                match key.as_str() {
                    "original_language"
                        if text.len() != 2 || !text.bytes().all(|b| b.is_ascii_lowercase()) =>
                    {
                        return Err("Use a two-letter lowercase language code");
                    }
                    "vote_average_min"
                        if !text.bytes().all(|b| b.is_ascii_digit() || b == b'.')
                            || !text.parse::<f64>().is_ok_and(|n| (0.0..=10.0).contains(&n)) =>
                    {
                        return Err("Minimum rating must be between 0 and 10");
                    }
                    "with_genres" | "with_networks" | "with_companies" | "with_keywords" => {
                        filter_ids(text)?;
                    }
                    _ => {}
                }
            }
            Ok(())
        }
        _ => Ok(()),
    }
}
fn filter_ids(text: &str) -> Result<String, &'static str> {
    let mut ids = BTreeSet::new();
    let separator = if text.contains('|') { "|" } else { "," };
    for id in text.split(separator).map(str::trim) {
        if !id.bytes().all(|b| b.is_ascii_digit()) {
            return Err("Separate positive TMDb IDs with commas or pipes, not both");
        }
        let n = id
            .parse::<i64>()
            .ok()
            .filter(|n| (1..=MAX_SAFE).contains(n))
            .ok_or("Invalid TMDb ID")?;
        if !ids.insert(n) || ids.len() > MAX_FILTER_IDS {
            return Err("Use at most 50 distinct TMDb IDs per field");
        }
    }
    Ok(ids
        .into_iter()
        .map(|n| n.to_string())
        .collect::<Vec<_>>()
        .join(separator))
}
fn discover(list: &ListRuntime, today: NaiveDate) -> Result<String, FetchError> {
    let mut query = url::form_urlencoded::Serializer::new(String::new());
    query.append_pair(
        "include_null_first_air_dates",
        if list.flag("include_null_first_air_dates") {
            "true"
        } else {
            "false"
        },
    );
    query.append_pair("sort_by", list.need_text("sort_by")?);
    for (key, param) in [
        ("air_date_min_days", "air_date.gte"),
        ("air_date_max_days", "air_date.lte"),
    ] {
        if let Some(offset) = list.int(key) {
            let days = Days::new(offset.unsigned_abs());
            let date = if offset < 0 {
                today.checked_sub_days(days)
            } else {
                today.checked_add_days(days)
            }
            .ok_or(FetchError::InvalidSettings)?;
            query.append_pair(param, &date.to_string());
        }
    }
    if let Some(lang) = list.text("original_language") {
        query.append_pair("with_original_language", lang);
    }
    if let Some(v) = list.text("vote_average_min") {
        query.append_pair("vote_average.gte", v);
    }
    if let Some(v) = list.int("vote_count_min") {
        query.append_pair("vote_count.gte", &v.to_string());
    }
    for key in [
        "with_genres",
        "with_networks",
        "with_keywords",
        "with_companies",
    ] {
        if let Some(ids) = list.text(key) {
            query.append_pair(
                key,
                &filter_ids(ids).map_err(|_| FetchError::InvalidSettings)?,
            );
        }
    }
    Ok(format!("{ORIGIN}/3/discover/tv?{}&", query.finish()))
}
fn identity(v: &Value) -> Result<i64, FetchError> {
    id_of(v.get("id"))?.ok_or(FetchError::InvalidResponse)
}
fn item(v: &Value, tv: bool) -> Result<ListItem, FetchError> {
    let (name, date) = if tv {
        ("name", "first_air_date")
    } else {
        ("title", "release_date")
    };
    let year = match v.get(date) {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) if s.is_empty() => None,
        Some(Value::String(s)) => {
            use chrono::Datelike;
            let parsed = NaiveDate::parse_from_str(s, "%Y-%m-%d")
                .map_err(|_| FetchError::InvalidResponse)?;
            if parsed.year() < 1 || s.len() != 10 {
                return Err(FetchError::InvalidResponse);
            }
            Some(i64::from(parsed.year()))
        }
        _ => return Err(FetchError::InvalidResponse),
    };
    let title = title_of(v.get(name));
    if title.is_empty() {
        return Err(FetchError::InvalidResponse);
    }
    Ok(ListItem {
        tmdb_id: Some(identity(v)?),
        tvdb_id: None,
        imdb_id: None,
        title,
        year,
        ..Default::default()
    })
}
fn credits(list: &ListRuntime, doc: &Value, id: i64, limit: usize) -> Fetched {
    if identity(doc)? != id {
        return Err(FetchError::InvalidResponse);
    }
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    let departments: BTreeSet<_> = CREW
        .iter()
        .filter_map(|&(key, label)| list.flag(key).then_some(label))
        .collect();
    for (kind, enabled) in [
        ("cast", list.flag("include_cast")),
        ("crew", !departments.is_empty()),
    ] {
        if !enabled {
            continue;
        }
        for entry in doc[kind].as_array().ok_or(FetchError::InvalidResponse)? {
            if kind == "crew"
                && !departments.contains(
                    entry["department"]
                        .as_str()
                        .ok_or(FetchError::InvalidResponse)?,
                )
            {
                continue;
            }
            let parsed = item(entry, list.media == MediaDomain::Tv)?;
            if list.media == MediaDomain::Movies && parsed.year.is_none() {
                continue;
            }
            if seen.insert(parsed.tmdb_id) {
                out.push(parsed);
            }
            if out.len() == limit {
                return Ok(out);
            }
        }
    }
    Ok(out)
}
pub async fn fetch(transport: &Transport, list: &ListRuntime) -> Fetched {
    validate(&list.implementation, &list.settings).map_err(|_| FetchError::InvalidSettings)?;
    let bearer = format!("Bearer {}", list.need_secret("access_token")?);
    let headers = [("authorization", bearer.as_str())];
    let limit = list
        .int("limit")
        .filter(|n| (1..=LIMIT_MAX).contains(n))
        .ok_or(FetchError::InvalidSettings)? as usize;
    let list_id = list.int("list_id").or_else(|| list.int("account_list_id"));
    let base = match list.implementation.as_str() {
        TV_ACCOUNT | MOVIE_USER => account_url(list)?,
        TV_DISCOVER => discover(list, Utc::now().date_naive())?,
        TV_LIST => format!(
            "{ORIGIN}/4/list/{}?",
            list_id.ok_or(FetchError::InvalidSettings)?
        ),
        TV_PERSON | MOVIE_PERSON => {
            let id = list.int("person_id").ok_or(FetchError::InvalidSettings)?;
            let kind = if list.media == MediaDomain::Tv {
                "tv"
            } else {
                "movie"
            };
            let doc = get_json(
                transport,
                format!("{ORIGIN}/3/person/{id}/{kind}_credits"),
                &headers,
            )
            .await?;
            return credits(list, &doc, id, limit);
        }
        _ => return Err(FetchError::Unsupported),
    };
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    let tv = list.media == MediaDomain::Tv;
    let mut announced = None;
    let mut previous_pages = BTreeSet::new();
    let mut expected_rows = None;
    let mut retrieved = 0_u64;
    for page in 1..=MAX_PAGES {
        let doc = get_json(transport, format!("{base}page={page}"), &headers).await?;
        if doc["page"].as_u64() != Some(page as u64) {
            return Err(FetchError::InvalidResponse);
        }
        if let Some(id) = list_id
            && identity(&doc)? != id
        {
            return Err(FetchError::InvalidResponse);
        }
        let total = doc["total_pages"]
            .as_u64()
            .ok_or(FetchError::InvalidResponse)?;
        let rows = doc["results"]
            .as_array()
            .ok_or(FetchError::InvalidResponse)?;
        if rows.len() > MAX_ITEMS {
            return Err(FetchError::ResourceLimit);
        }
        retrieved += rows.len() as u64;
        if let Some(count) = doc.get("total_results") {
            let count = count.as_u64().ok_or(FetchError::InvalidResponse)?;
            if expected_rows
                .replace(count)
                .is_some_and(|previous| previous != count)
            {
                return Err(FetchError::InvalidResponse);
            }
        }
        if announced.replace(total).is_some_and(|old| old != total)
            || (rows.is_empty() && (page > 1 || total > 1))
            || expected_rows
                .is_some_and(|n| retrieved > n || (page as u64 >= total && retrieved != n))
            || (total == 0 && !rows.is_empty())
        {
            return Err(FetchError::InvalidResponse);
        }
        let mut page_ids = Vec::new();
        for row in rows {
            let kind = match row.get("media_type") {
                None if list_id.is_none() => {
                    if tv {
                        "tv"
                    } else {
                        "movie"
                    }
                }
                Some(Value::String(s)) if matches!(s.as_str(), "tv" | "movie") => s,
                _ => return Err(FetchError::InvalidResponse),
            };
            let id = identity(row)?;
            page_ids.push((kind == "tv", id));
            if (kind == "tv") != tv && list_id.is_none() {
                return Err(FetchError::InvalidResponse);
            }
            if (kind == "tv") == tv && seen.insert(id) {
                out.push(item(row, tv)?);
            }
            if out.len() == limit {
                return Ok(out);
            }
        }
        page_ids.sort_unstable();
        if !previous_pages.insert(page_ids) {
            return Err(FetchError::InvalidResponse);
        }
        if page as u64 >= total {
            return Ok(out);
        }
    }
    Err(FetchError::ResourceLimit)
}
pub async fn tvdb(
    transport: &Transport,
    list: &ListRuntime,
    tmdb: i64,
) -> Result<Option<i64>, FetchError> {
    let bearer = format!("Bearer {}", list.need_secret("access_token")?);
    let doc = get_json(
        transport,
        format!("{ORIGIN}/3/tv/{tmdb}/external_ids"),
        &[("authorization", &bearer)],
    )
    .await?;
    if identity(&doc)? != tmdb || doc.get("tvdb_id").is_none() {
        return Err(FetchError::InvalidResponse);
    }
    id_of(doc.get("tvdb_id"))
}

// The app token authorizes this exchange only. Only the granted user
// token is persisted in the list's encrypted secret storage.
fn token(value: Option<&str>) -> Result<&str, FetchError> {
    value
        .filter(|s| !s.is_empty() && s.len() <= 1024 && s.bytes().all(|b| b.is_ascii_graphic()))
        .ok_or(FetchError::InvalidResponse)
}
async fn exchange(
    transport: &Transport,
    app: &str,
    route: &str,
    payload: Value,
) -> Result<Value, FetchError> {
    let bearer = format!(
        "Bearer {}",
        token(Some(app)).map_err(|_| FetchError::InvalidSettings)?
    );
    let doc = post_json(
        transport,
        format!("{ORIGIN}/4/auth/{route}"),
        &[("authorization", &bearer)],
        payload,
    )
    .await?;
    if doc["success"] != true {
        return Err(FetchError::Authentication);
    }
    Ok(doc)
}
pub async fn request_token(transport: &Transport, app: &str) -> Result<String, FetchError> {
    let doc = exchange(transport, app, "request_token", serde_json::json!({})).await?;
    Ok(token(doc["request_token"].as_str())?.to_owned())
}
pub async fn grant(
    transport: &Transport,
    app: &str,
    request: &str,
) -> Result<(String, String), FetchError> {
    let request = token(Some(request)).map_err(|_| FetchError::InvalidSettings)?;
    let doc = exchange(
        transport,
        app,
        "access_token",
        serde_json::json!({"request_token":request}),
    )
    .await?;
    let account = doc["account_id"]
        .as_str()
        .filter(|s| valid_account(s))
        .ok_or(FetchError::InvalidResponse)?;
    let access = token(doc["access_token"].as_str())?;
    Ok((account.to_owned(), access.to_owned()))
}
