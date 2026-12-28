//! MyAnimeList (TV only): a user's anime list through the v2 API.
//!
//! Signed in (an account grant, see `mal_auth`), the list is the granted account's own
//! (`/v2/users/@me/animelist`, `Authorization: Bearer`). Otherwise it is a public list:
//! `GET https://api.myanimelist.net/v2/users/{username}/animelist` with the client id in the
//! `X-MAL-CLIENT-ID` header. Either way: 100 entries per page, following `paging.next` by advancing
//! `offset` (the URL MAL returns is never fetched), and a minimum score (0 to 10, MAL's own scale;
//! an unscored entry scores 0) drops lower-scored entries. Items carry title and start year only:
//! MAL ids are not mapped to TVDB ids, so the sync resolves them by exact title, and a title that
//! matches more than one show stays unresolved.
use super::*;
use crate::import_lists::model::ListItem;

const ORIGIN: &str = "https://api.myanimelist.net";
const PAGE_SIZE: usize = 100;
const MAX_SCORE: i64 = 10;
const STATUSES: &[(&str, &str)] = &[
    ("all", "All"),
    ("watching", "Watching"),
    ("completed", "Completed"),
    ("on_hold", "On hold"),
    ("dropped", "Dropped"),
    ("plan_to_watch", "Plan to watch"),
];

pub fn implementation() -> Implementation {
    Implementation {
        name: "mal",
        label: "MyAnimeList",
        description: "A MyAnimeList user's anime list filtered by status. Entries carry title and year only; MAL ids are not mapped to TVDB ids, so items are resolved by exact title.",
        domains: &[MediaDomain::Tv],
        default_interval_minutes: 360,
        // Sonarr's MinRefreshInterval for MyAnimeList (6 h).
        min_interval_minutes: 360,
        fields: fields,
        discontinued: None,
    }
}
fn fields() -> Vec<Field> {
    vec![
        field(
            "username",
            "Username",
            FieldKind::Text,
            "The MyAnimeList user name of a public list. Optional once signed in; when set, it must name the signed-in account.",
        )
        .max_length(64),
        field(
            "status",
            "Status",
            FieldKind::Select,
            "Which list status to import; all imports every status.",
        )
        .options(STATUSES)
        .with_default(text_default("watching")),
        field(
            "min_score",
            "Minimum score",
            FieldKind::Number,
            "Import only entries scored at least this (0 to 10); unscored entries count as 0.",
        )
        .range(0, MAX_SCORE)
        .with_default(SettingValue::Int(0)),
        field(
            "client_id",
            "Client ID",
            FieldKind::Text,
            "A MyAnimeList API client id; sent as X-MAL-CLIENT-ID for public lists and used to sign in.",
        )
        .required()
        .secret(),
        field(
            "client_secret",
            "Client secret",
            FieldKind::Text,
            "Only for a MAL client of type web; sent when signing in and renewing.",
        )
        .secret(),
        field(
            "redirect_uri",
            "Redirect URL",
            FieldKind::Text,
            "The App Redirect URL registered for the client, for example this server's address ending in /. Needed to sign in.",
        )
        .max_length(mal_auth::MAX_REDIRECT_URI_BYTES as u32),
    ]
}

/// Save-time checks: a redirect URL, when given, is an absolute http(s) URL without user info or
/// fragment, as MAL registers it. It is never fetched here, so no outbound address policy applies.
pub fn validate(settings: &BTreeMap<String, SettingValue>) -> Result<(), &'static str> {
    match settings.get("redirect_uri") {
        None => Ok(()),
        Some(SettingValue::Text(uri)) if uri.is_empty() || mal_auth::redirect_ok(uri) => Ok(()),
        Some(_) => Err(
            "Redirect URL must be an absolute http(s) URL without user name, password or fragment",
        ),
    }
}

/// The request URL for one page. The user name is percent-encoded as a single path segment.
pub fn page_url(
    username: &str,
    status: Option<&str>,
    offset: usize,
    with_scores: bool,
) -> Result<String, FetchError> {
    if username.is_empty() || username == "." || username == ".." {
        return Err(FetchError::InvalidSettings);
    }
    let mut url = url::Url::parse(ORIGIN).map_err(|_| FetchError::InvalidSettings)?;
    url.path_segments_mut()
        .map_err(|_| FetchError::InvalidSettings)?
        .extend(["v2", "users", username, "animelist"]);
    // Scores are requested only when they filter, so an unfiltered request is unchanged.
    let fields = if with_scores {
        "start_season,list_status"
    } else {
        "start_season"
    };
    let mut query = format!(
        "limit={PAGE_SIZE}&offset={offset}&fields={}",
        encode(fields)
    );
    if let Some(status) = status {
        query.push_str("&status=");
        query.push_str(&encode(status));
    }
    url.set_query(Some(&query));
    Ok(url.into())
}

/// An entry's own score: `list_status.score`, 0 when unscored.
fn score_of(entry: &Value) -> Result<i64, FetchError> {
    let status = match entry.get("list_status") {
        None | Some(Value::Null) => return Ok(0),
        Some(Value::Object(status)) => status,
        Some(_) => return Err(FetchError::InvalidResponse),
    };
    match status.get("score") {
        None | Some(Value::Null) => Ok(0),
        Some(v) => v
            .as_i64()
            .filter(|s| (0..=MAX_SCORE).contains(s))
            .ok_or(FetchError::InvalidResponse),
    }
}

/// Items of one page (entries scored below `min_score` dropped), the raw row count, and whether
/// MAL announced a further page.
pub fn parse_page(
    document: &Value,
    min_score: i64,
) -> Result<(Vec<ListItem>, usize, bool), FetchError> {
    let object = document.as_object().ok_or(FetchError::InvalidResponse)?;
    let data = object
        .get("data")
        .and_then(Value::as_array)
        .ok_or(FetchError::InvalidResponse)?;
    let next = match object.get("paging") {
        None | Some(Value::Null) => false,
        Some(Value::Object(paging)) => match paging.get("next") {
            None | Some(Value::Null) => false,
            Some(Value::String(s)) => !s.is_empty(),
            Some(_) => return Err(FetchError::InvalidResponse),
        },
        Some(_) => return Err(FetchError::InvalidResponse),
    };
    let mut items = Vec::with_capacity(data.len());
    for entry in data {
        let node = entry
            .get("node")
            .and_then(Value::as_object)
            .ok_or(FetchError::InvalidResponse)?;
        id_of(node.get("id"))?;
        let year = match node.get("start_season") {
            None | Some(Value::Null) => None,
            Some(Value::Object(season)) => year_of(season.get("year"))?,
            Some(_) => return Err(FetchError::InvalidResponse),
        };
        if min_score > 0 && score_of(entry)? < min_score {
            continue;
        }
        items.push(ListItem {
            tvdb_id: None,
            tmdb_id: None,
            imdb_id: None,
            title: title_of(node.get("title")),
            year,
        });
    }
    Ok((items, data.len(), next))
}

pub async fn fetch(transport: &Transport, list: &ListRuntime) -> Fetched {
    // An account grant reads the granted account's own list; the authorization layer has already
    // checked that a configured user name names that account.
    let bearer = list.secret("access_token").map(|t| format!("Bearer {t}"));
    let (username, header): (&str, (&str, &str)) = match &bearer {
        Some(bearer) => ("@me", ("authorization", bearer.as_str())),
        None => (
            list.need_text("username")?,
            ("x-mal-client-id", list.need_secret("client_id")?),
        ),
    };
    let min_score = list.int("min_score").unwrap_or(0);
    if !(0..=MAX_SCORE).contains(&min_score) {
        return Err(FetchError::InvalidSettings);
    }
    let status = list.text("status").unwrap_or("watching");
    if !STATUSES.iter().any(|&(value, _)| value == status) {
        return Err(FetchError::InvalidSettings);
    }
    let status = (status != "all").then_some(status);
    let mut all = Vec::new();
    let mut offset = 0usize;
    for _ in 0..MAX_REQUESTS {
        let url = page_url(username, status, offset, min_score > 0)?;
        let document = get_json(transport, url, &[header]).await?;
        let (items, rows, next) = parse_page(&document, min_score)?;
        all.extend(items);
        if all.len() > MAX_ITEMS * 2 {
            return Err(FetchError::ResourceLimit);
        }
        if !next {
            return finish(list.media, all);
        }
        // A "next" page after an empty one would loop without progress.
        if rows == 0 {
            return Err(FetchError::InvalidResponse);
        }
        offset += rows;
    }
    Err(FetchError::ResourceLimit)
}
