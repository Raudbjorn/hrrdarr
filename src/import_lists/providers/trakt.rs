//! Trakt lists (Sonarr "Trakt List/Popular/User", Radarr equivalents) over the public Trakt v2 API.
//!
//! Authentication is a Trakt application client id (`trakt-api-key`) plus an optional OAuth access
//! token (`Authorization: Bearer`) that private lists and watchlists need. The token is either a
//! static one the user supplies, or, once the list is connected through Trakt's device
//! authorization, the connection's current token, which `import_lists::authorization` refreshes and
//! injects as `access_token` before this fetch runs (protocol in [`super::trakt_auth`]).
//!
//! List types: the chart lists (popular, trending, anticipated, watched and recommended with an
//! optional period, movie box office), a user's watchlist (optionally sorted), watched history
//! (TV optionally narrowed by watch progress) or collection, a named user list and a Smart List.
//! Chart lists take the years, rating, genres and (movies) certification filters as Trakt query
//! parameters; TV watchlists, watched history and named lists take years, rating and genres (Trakt
//! ignores them on collections, so those refuse them). TV Smart Lists take rating and genres.
//! [`validate`] rejects every other
//! combination when the list is saved, and the fetch re-checks it.
//!
//! Shows prefer TVDB, otherwise use TMDb like movies. Both retain the IMDb id. Pages
//! are requested with `page`/`limit`; fetching stops at `limit` items or at the first short page, a
//! full page that repeats only already-seen entries fails with `invalid_response` (a service that
//! ignores paging must not be read as a longer list), and a list needing more than
//! [`MAX_REQUESTS`] requests fails with `resource_limit`. Every Trakt list polls at most every 12 h.
use super::*;
use crate::import_lists::model::{ListItem, SettingValue};

const ORIGIN: &str = "https://api.trakt.tv";
const API_VERSION: &str = "2";
const PAGE_SIZE_MAX: usize = 100;
const LIMIT_DEFAULT: i64 = 100;
const LIMIT_MAX: i64 = 1000;
const NAME_MAX_BYTES: usize = 128;
/// Trakt asks clients not to poll its lists more often than twice a day.
const MIN_INTERVAL_MINUTES: i64 = 12 * 60;
const FILTER_MAX_BYTES: u32 = 256;
/// Chart lists: the shared `/{shows|movies}/{type}` endpoints that accept Trakt's filters.
const CHARTS: &[&str] = &[
    "popular",
    "trending",
    "anticipated",
    "watched",
    "recommended",
    "boxoffice",
];
/// TV user lists whose Trakt routes apply years, rating and genres (as Sonarr sends them). The
/// collection route is left out: Trakt never reads those filters there (trakt/trakt-api#1077), so
/// sending them would import the whole collection as if it were filtered.
const FILTERED_USER_LISTS: &[&str] = &["user_watchlist", "user_watched", "user_list"];
const PERIODS: &[(&str, &str)] = &[("weekly", "Weekly"), ("monthly", "Monthly"), ("all", "All")];
const WATCHLIST_SORTS: &[(&str, &str)] = &[
    ("rank", "Rank"),
    ("added", "Date added"),
    ("title", "Title"),
    ("released", "Release date"),
];
const WATCHED_PROGRESS: &[(&str, &str)] = &[
    ("all", "All"),
    ("in_progress", "In progress"),
    ("completed", "Completed"),
];
/// US movie certifications Trakt filters by (sent lowercase).
const CERTIFICATIONS: &[&str] = &["g", "pg", "pg-13", "r", "nc-17", "nr"];

pub fn implementation() -> Implementation {
    Implementation {
        name: "trakt",
        label: "Trakt",
        description: "Popular, trending, anticipated, most-watched, recommended or box-office lists, a user's watchlist, watched history \
            or collection, a custom list or a Smart List from Trakt. Uses a Trakt client id. Private lists and watchlists need \
            authorization: connect the saved list with Trakt (device code; the token is refreshed automatically), or supply a \
            static OAuth access token that you renew by hand. Trakt lists refresh at most every 12 hours.",
        domains: &[MediaDomain::Tv, MediaDomain::Movies],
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
            "Which Trakt list to import.",
        )
        .options(&[
            ("popular", "Popular"),
            ("trending", "Trending"),
            ("anticipated", "Most anticipated"),
            ("watched", "Most watched"),
            ("recommended", "Recommended"),
            ("boxoffice", "Box office"),
            ("user_watchlist", "User watchlist"),
            ("user_watched", "User watch history"),
            ("user_collection", "User collection"),
            ("user_list", "User list"),
            ("smart_list", "Smart list"),
        ])
        .option_minimum("smart_list", 720)
        .with_default(text_default("popular")),
        field(
            "period",
            "Period",
            FieldKind::Select,
            "For watched and recommended: weekly, monthly or all time (Trakt's default is weekly). Trakt no longer serves yearly lists.",
        )
        .options(PERIODS),
        field(
            "watchlist_sort",
            "Watchlist sorting",
            FieldKind::Select,
            "For user_watchlist: rank, added, title or released (Trakt's default is rank).",
        )
        .options(WATCHLIST_SORTS),
        field(
            "watched_progress",
            "Watched progress",
            FieldKind::Select,
            "For TV user_watched: all shows, those still in progress, or those completely watched (aired episodes, specials excluded).",
        )
        .options(WATCHED_PROGRESS),
        field(
            "years",
            "Years",
            FieldKind::Text,
            "A year (2020) or an inclusive range (2015-2020). Chart lists, and TV watchlists, watched history and named lists.",
        )
        .max_length(9),
        field(
            "rating",
            "Rating",
            FieldKind::Text,
            "Trakt rating range from 0 to 100, for example 70-100. Chart lists and TV watchlists, watched history, named and Smart Lists.",
        )
        .max_length(7),
        field(
            "genres",
            "Genres",
            FieldKind::Text,
            "Comma-separated Trakt genre slugs, for example action,science-fiction. Chart lists and TV watchlists, watched history, named and Smart Lists.",
        )
        .max_length(FILTER_MAX_BYTES),
        field(
            "certifications",
            "Certifications",
            FieldKind::Text,
            "Movie chart lists only: comma-separated US certifications from g, pg, pg-13, r, nc-17 and nr.",
        )
        .max_length(64),
        field(
            "additional_parameters",
            "Additional parameters",
            FieldKind::Text,
            "Extra Trakt filters, e.g. networks=HBO&languages=en,fr&countries=us. Enter plain values, not credentials or options already provided above.",
        )
        .max_length(FILTER_MAX_BYTES),
        field(
            "username",
            "Username",
            FieldKind::Text,
            "Trakt user slug. Leave blank to use the connected account or static token owner.",
        )
        .max_length(NAME_MAX_BYTES as u32),
        field(
            "list_slug",
            "List slug",
            FieldKind::Text,
            "Slug of the custom list; required for user_list.",
        )
        .max_length(NAME_MAX_BYTES as u32),
        field("smart_list_id","Smart List ID",FieldKind::Text,"For smart_list, use the lowercase slug and connect the saved list to Trakt or supply a static access token.").max_length(NAME_MAX_BYTES as u32),
        field(
            "limit",
            "Item limit",
            FieldKind::Number,
            "Total items to import (page size is at most 100).",
        )
        .range(1, LIMIT_MAX)
        .with_default(SettingValue::Int(LIMIT_DEFAULT)),
        field(
            "client_id",
            "Client ID",
            FieldKind::Text,
            "Trakt application client id; sent as trakt-api-key. Optional when HRRDARR_TRAKT_CLIENT_ID is configured.",
        )
        .required()
        .secret(),
        field(
            "client_secret",
            "Client secret",
            FieldKind::Text,
            "Optional Trakt application client secret (or HRRDARR_TRAKT_CLIENT_SECRET), sent only to Trakt's authorization endpoints (device code, device polls and refreshes).",
        )
        .secret(),
        field(
            "redirect_uri",
            "Redirect URI",
            FieldKind::Text,
            "Redirect URI registered for the Trakt application; sent with token refreshes.",
        )
        .max_length(512)
        .with_default(text_default(super::trakt_auth::DEFAULT_REDIRECT_URI)),
        field(
            "access_token",
            "Access token",
            FieldKind::Text,
            "Optional static OAuth access token for private lists and watchlists; ignored while the list is connected with Trakt.",
        )
        .secret(),
    ]
}

/// Percent-encodes one path segment (a space is `%20`, a literal `+` is `%2B`).
fn segment(value: &str) -> String {
    encode(value).replace('+', "%20")
}

fn name_of(list: &ListRuntime, key: &str) -> Result<String, FetchError> {
    let value = list.need_text(key)?;
    if value.len() > NAME_MAX_BYTES || value.chars().any(char::is_control) {
        return Err(FetchError::InvalidSettings);
    }
    Ok(segment(value))
}

fn text<'a>(settings: &'a BTreeMap<String, SettingValue>, key: &str) -> Option<&'a str> {
    match settings.get(key) {
        Some(SettingValue::Text(t)) if !t.is_empty() => Some(t),
        _ => None,
    }
}

/// Four digits, 1000 to 9999.
fn year(token: &str) -> Option<u16> {
    (token.len() == 4 && token.bytes().all(|b| b.is_ascii_digit()))
        .then(|| token.parse::<u16>().ok())
        .flatten()
        .filter(|y| *y >= 1000)
}
fn valid_years(value: &str) -> bool {
    match value.split_once('-') {
        None => year(value).is_some(),
        Some((from, to)) => matches!((year(from), year(to)), (Some(a), Some(b)) if a <= b),
    }
}
/// `min-max`, each 0 to 100 written without leading zeros or signs, min not above max.
fn valid_rating(value: &str) -> bool {
    let bound = |token: &str| {
        token
            .parse::<u8>()
            .ok()
            .filter(|n| *n <= 100 && token == n.to_string())
    };
    match value.split_once('-') {
        Some((from, to)) => matches!((bound(from), bound(to)), (Some(a), Some(b)) if a <= b),
        None => false,
    }
}
/// Comma-separated slugs of ASCII letters, digits and hyphens, no empty or repeated entries.
fn valid_genres(value: &str) -> bool {
    let mut seen = BTreeSet::new();
    value.split(',').all(|slug| {
        !slug.is_empty()
            && slug.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
            && seen.insert(slug.to_ascii_lowercase())
    })
}
fn valid_certifications(value: &str) -> bool {
    let mut seen = BTreeSet::new();
    value.split(',').all(|c| {
        let c = c.to_ascii_lowercase();
        CERTIFICATIONS.contains(&c.as_str()) && seen.insert(c)
    })
}

/// Plain filter pairs only. Pagination, built-in filters and credentials have dedicated fields.
fn valid_parameters(value: &str) -> bool {
    let mut seen = BTreeSet::new();
    value.len() <= FILTER_MAX_BYTES as usize
        && value.split('&').all(|pair| {
            let Some((key, value)) = pair.split_once('=') else {
                return false;
            };
            !key.is_empty()
                && key
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
                && !matches!(
                    key,
                    "page"
                        | "limit"
                        | "extended"
                        | "years"
                        | "ratings"
                        | "rating"
                        | "genres"
                        | "certifications"
                        | "authorization"
                        | "client_id"
                        | "password"
                )
                && !key
                    .split('_')
                    .any(|part| matches!(part, "key" | "token" | "secret"))
                && seen.insert(key)
                && !value.trim().is_empty()
                && !value.contains(['#', '?', '%', '='])
                && !value.chars().any(char::is_control)
        })
}

/// Settings combinations the stored option values cannot express on their own. Run when a list is
/// saved and again before every fetch.
pub fn validate(
    media: MediaDomain,
    settings: &BTreeMap<String, SettingValue>,
) -> Result<(), &'static str> {
    let list_type = text(settings, "list_type").unwrap_or("popular");
    let tv = media == MediaDomain::Tv;
    if list_type == "smart_list" {
        let Some(slug) = text(settings, "smart_list_id") else {
            return Err("Enter a Smart List ID");
        };
        if slug.len() > NAME_MAX_BYTES
            || !slug
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        {
            return Err("Smart List IDs use lowercase letters, numbers and hyphens");
        }
    }
    if list_type == "boxoffice" && tv {
        return Err("Box office is a movie list");
    }
    if text(settings, "period").is_some() && !matches!(list_type, "watched" | "recommended") {
        return Err("Period applies only to watched and recommended lists");
    }
    if text(settings, "watchlist_sort").is_some() && list_type != "user_watchlist" {
        return Err("Watchlist sorting applies only to user_watchlist");
    }
    if text(settings, "watched_progress").is_some() && !(tv && list_type == "user_watched") {
        return Err("Watched progress applies only to TV user_watched lists");
    }
    let filtered = ["years", "rating", "genres"]
        .iter()
        .any(|key| text(settings, key).is_some());
    let chart = CHARTS.contains(&list_type);
    let smart_filters = tv && list_type == "smart_list" && text(settings, "years").is_none();
    if filtered && !(chart || (tv && FILTERED_USER_LISTS.contains(&list_type)) || smart_filters) {
        return Err(
            "Years, rating and genres apply to chart lists and to TV watchlists, watched history and named lists; Trakt ignores them on collections",
        );
    }
    if text(settings, "additional_parameters").is_some_and(|v| !valid_parameters(v)) {
        return Err(
            "Additional parameters must be distinct extra filters such as languages=en&countries=us",
        );
    }
    if text(settings, "certifications").is_some() && !(chart && !tv) {
        return Err("Certifications apply only to movie chart lists");
    }
    if text(settings, "years").is_some_and(|v| !valid_years(v)) {
        return Err("Years must be a year or a range such as 2015-2020");
    }
    if text(settings, "rating").is_some_and(|v| !valid_rating(v)) {
        return Err("Rating must be a range from 0 to 100, such as 70-100");
    }
    if text(settings, "genres").is_some_and(|v| !valid_genres(v)) {
        return Err("Genres must be distinct comma-separated Trakt genre slugs");
    }
    if text(settings, "certifications").is_some_and(|v| !valid_certifications(v)) {
        return Err("Certifications must be distinct values from g, pg, pg-13, r, nc-17 and nr");
    }
    Ok(())
}

fn endpoint(list: &ListRuntime, list_type: &str, kind: &str) -> Result<String, FetchError> {
    let user = || {
        if list.text("username").is_none() && list.secret("access_token").is_some() {
            Ok("me".to_owned())
        } else {
            name_of(list, "username")
        }
    };
    match list_type {
        "popular" | "trending" | "anticipated" | "boxoffice" => Ok(format!("/{kind}/{list_type}")),
        "watched" | "recommended" => Ok(match list.text("period") {
            Some(period) => format!("/{kind}/{list_type}/{period}"),
            None => format!("/{kind}/{list_type}"),
        }),
        "smart_list" => {
            if list.secret("access_token").is_none() {
                return Err(FetchError::ReconnectRequired);
            }
            Ok(format!(
                "/smart-lists/{}/items/{kind}",
                name_of(list, "smart_list_id")?
            ))
        }
        "user_watchlist" => Ok(match list.text("watchlist_sort") {
            Some(sort) => format!("/users/{}/watchlist/{kind}/{sort}", user()?),
            None => format!("/users/{}/watchlist/{kind}", user()?),
        }),
        "user_watched" => Ok(format!("/users/{}/watched/{kind}", user()?)),
        "user_collection" => Ok(format!("/users/{}/collection/{kind}", user()?)),
        "user_list" => {
            let types = if list.media == MediaDomain::Tv {
                "show,season,episode"
            } else {
                kind
            };
            Ok(format!(
                "/users/{}/lists/{}/items/{types}",
                user()?,
                name_of(list, "list_slug")?
            ))
        }
        _ => Err(FetchError::InvalidSettings),
    }
}

/// Query parameters after `page` and `limit`: the validated filters, and the season progress that
/// watched-progress filtering reads. Since Trakt's watched-endpoint change (trakt/trakt-api
/// discussion #775, enforced after 2026-06-30) seasons come back only with `extended=progress`;
/// `extended=full` no longer has any effect there, and progress pages hold at most 100 entries,
/// which is also this provider's largest page.
fn filter_query(list: &ListRuntime, progress: Progress) -> String {
    let mut query = String::new();
    for (setting, param) in [
        ("years", "years"),
        ("rating", "ratings"),
        ("genres", "genres"),
        ("certifications", "certifications"),
    ] {
        if let Some(value) = list.text(setting) {
            query.push_str(&format!("&{param}={}", encode(&value.to_ascii_lowercase())));
        }
    }
    if progress != Progress::All {
        query.push_str("&extended=progress");
    }
    if let Some(extra) = list.text("additional_parameters") {
        for (key, value) in extra.split('&').filter_map(|pair| pair.split_once('=')) {
            query.push_str(&format!("&{key}={}", encode(value)));
        }
    }
    query
}

/// Watch-progress narrowing of a TV watched history.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Progress {
    All,
    InProgress,
    Completed,
}
impl Progress {
    fn of(list: &ListRuntime) -> Self {
        match list.text("watched_progress") {
            Some("in_progress") => Self::InProgress,
            Some("completed") => Self::Completed,
            _ => Self::All,
        }
    }
}

fn count(value: Option<&Value>) -> Result<u64, FetchError> {
    value
        .and_then(Value::as_u64)
        .ok_or(FetchError::InvalidResponse)
}
/// Whether a watched-history entry passes the progress filter: episodes watched in regular seasons
/// (season 0 holds specials) against the show's `aired_episodes`. Absent seasons are a response
/// without progress data, not a show with nothing watched, so they fail the fetch.
fn keeps(
    progress: Progress,
    object: &serde_json::Map<String, Value>,
    node: &serde_json::Map<String, Value>,
) -> Result<bool, FetchError> {
    if progress == Progress::All {
        return Ok(true);
    }
    let aired = count(node.get("aired_episodes"))?;
    let seasons: &[Value] = match object.get("seasons") {
        Some(Value::Array(seasons)) => seasons,
        _ => return Err(FetchError::InvalidResponse),
    };
    let mut watched = 0_u64;
    for season in seasons {
        let season = season.as_object().ok_or(FetchError::InvalidResponse)?;
        let number = count(season.get("number"))?;
        let episodes = season
            .get("episodes")
            .and_then(Value::as_array)
            .ok_or(FetchError::InvalidResponse)?;
        if number > 0 {
            watched += episodes.len() as u64;
        }
    }
    Ok(match progress {
        Progress::InProgress => watched < aired,
        _ => watched >= aired,
    })
}

/// One entry of a response: `Ok(None)` is an entry of the other media kind; otherwise the item and
/// whether it passes the watched-progress filter.
fn parse_entry(
    media: MediaDomain,
    list_type: &str,
    progress: Progress,
    entry: &Value,
) -> Result<Option<(ListItem, bool)>, FetchError> {
    let object = entry.as_object().ok_or(FetchError::InvalidResponse)?;
    let (singular, tv) = match media {
        MediaDomain::Tv => ("show", true),
        MediaDomain::Movies => ("movie", false),
    };
    let node = if list_type == "popular" {
        object
    } else {
        match object.get("type") {
            None | Some(Value::Null) => {}
            Some(Value::String(t)) if t == singular => {}
            Some(Value::String(t))
                if tv && list_type == "user_list" && matches!(t.as_str(), "season" | "episode") => {
            }
            Some(Value::String(_)) => return Ok(None),
            Some(_) => return Err(FetchError::InvalidResponse),
        }
        match object.get(singular) {
            Some(Value::Object(node)) => node,
            None | Some(Value::Null) => return Ok(None),
            Some(_) => return Err(FetchError::InvalidResponse),
        }
    };
    let ids = match node.get("ids") {
        None | Some(Value::Null) => None,
        Some(Value::Object(ids)) => Some(ids),
        Some(_) => return Err(FetchError::InvalidResponse),
    };
    let id = |name: &str| ids.and_then(|ids| ids.get(name));
    let tvdb_id = if tv { id_of(id("tvdb"))? } else { None };
    let item = ListItem {
        tvdb_id,
        tmdb_id: if tvdb_id.is_none() {
            id_of(id("tmdb"))?
        } else {
            None
        },
        imdb_id: imdb_of(id("imdb"))?,
        title: title_of(node.get("title")),
        year: year_of(node.get("year"))?,
        ..Default::default()
    };
    Ok(Some((item, keeps(progress, object, node)?)))
}

/// Parses one page: the top level must be an array. Returns the page's raw entry count and its
/// entries of the requested kind, each with whether it passes the watched-progress filter.
pub fn parse_page(
    media: MediaDomain,
    list_type: &str,
    progress: Progress,
    document: &Value,
) -> Result<(usize, Vec<(ListItem, bool)>), FetchError> {
    let array = document.as_array().ok_or(FetchError::InvalidResponse)?;
    let mut entries = Vec::new();
    for entry in array {
        entries.extend(parse_entry(media, list_type, progress, entry)?);
    }
    Ok((array.len(), entries))
}

pub async fn fetch(transport: &Transport, list: &ListRuntime) -> Fetched {
    validate(list.media, &list.settings).map_err(|_| FetchError::InvalidSettings)?;
    let client_id = list.need_secret("client_id")?;
    let list_type = list.text("list_type").unwrap_or("popular");
    let limit = list.int("limit").unwrap_or(LIMIT_DEFAULT);
    if !(1..=LIMIT_MAX).contains(&limit) {
        return Err(FetchError::InvalidSettings);
    }
    let limit = limit as usize;
    let kind = match list.media {
        MediaDomain::Tv => "shows",
        MediaDomain::Movies => "movies",
    };
    let path = endpoint(list, list_type, kind)?;
    let progress = Progress::of(list);
    let filters = filter_query(list, progress);
    let bearer = list.secret("access_token").map(|t| format!("Bearer {t}"));
    let mut headers: Vec<(&str, &str)> = vec![
        ("trakt-api-version", API_VERSION),
        ("trakt-api-key", client_id),
    ];
    if let Some(value) = &bearer {
        headers.push(("authorization", value));
    }
    let page_size = limit.min(PAGE_SIZE_MAX);
    let mut items: Vec<ListItem> = Vec::new();
    let mut seen = BTreeSet::new();
    let mut seen_children = BTreeSet::new();
    for page in 1..=MAX_REQUESTS {
        let url = format!("{ORIGIN}{path}?page={page}&limit={page_size}{filters}");
        let document = get_json(transport, url, &headers).await?;
        let (raw, entries) = parse_page(list.media, list_type, progress, &document)?;
        let of_kind = entries.len();
        let mut fresh = 0;
        for (item, kept) in entries {
            if seen.insert(item_key(list.media, &item)) {
                fresh += 1;
                if kept {
                    items.push(item);
                }
            }
        }
        // Different seasons or episodes can fill a whole page without adding a new parent.
        if list_type == "user_list" && list.media == MediaDomain::Tv && raw >= page_size {
            for entry in document.as_array().ok_or(FetchError::InvalidResponse)? {
                let child = match entry["type"].as_str() {
                    Some("season") => "season",
                    Some("episode") => "episode",
                    _ => continue,
                };
                if let Some(id) = entry[child]["ids"]["trakt"].as_u64()
                    && seen_children.insert((child, id))
                {
                    fresh += 1;
                }
            }
        }
        // A full page that brings nothing new is a service repeating itself (or ignoring paging):
        // continuing would inflate the request count, stopping would truncate. Smart Lists hold
        // only their own kind, so for them even a full page of other entries is a repeat.
        if raw >= page_size && fresh == 0 && (of_kind > 0 || list_type == "smart_list") {
            return Err(FetchError::InvalidResponse);
        }
        if items.len() >= limit || raw < page_size {
            items.truncate(limit);
            return finish(list.media, items);
        }
    }
    Err(FetchError::ResourceLimit)
}
