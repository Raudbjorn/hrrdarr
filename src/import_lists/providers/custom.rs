//! Custom list (Sonarr "Custom Lists"): any HTTP(S) endpoint that returns a JSON array of objects.
//!
//! Accepted keys per object (snake_case or camelCase): `tvdb_id`, `tmdb_id`, `imdb_id`, `title`,
//! `year`. An optional bearer token is sent as `Authorization: Bearer`. The whole document must be
//! a JSON array of objects: any other shape, or a present-but-malformed identity, fails the fetch
//! so a corrupt document never authorises additions. A TV item without a TVDB id is resolved by its
//! TMDb, then IMDb id through the catalog (see the sync), never by its title; ids that map to
//! different series leave it unresolved.
use super::*;
use crate::import_lists::model::{ListItem, SettingValue};

pub fn implementation() -> Implementation {
    Implementation {
        name: "custom",
        label: "Custom list",
        description: "A JSON array of items from any HTTP(S) URL, with tvdb_id/tmdb_id/imdb_id/title/year keys.",
        domains: &[MediaDomain::Tv, MediaDomain::Movies],
        // The custom list import's six hour minimum.
        default_interval_minutes: 360,
        min_interval_minutes: 360,
        fields: fields,
        discontinued: None,
    }
}
/// Bare IDs are explicitly opt-in. Other custom endpoints often expose a
/// database row ID that has no relationship to either media catalog.
pub fn radarr() -> Implementation {
    Implementation {
        name: "radarr_custom",
        label: "Custom Radarr list",
        description: "Movie JSON array with a numeric TMDb id in each id field.",
        domains: &[MediaDomain::Movies],
        default_interval_minutes: 720,
        min_interval_minutes: 720,
        ..implementation()
    }
}
fn fields() -> Vec<Field> {
    vec![
        field(
            "url",
            "List URL",
            FieldKind::Url,
            "Returns a JSON array of items.",
        )
        .required()
        .max_length(2048),
        field(
            "bearer_token",
            "Bearer token",
            FieldKind::Text,
            "Optional; sent as Authorization: Bearer.",
        )
        .secret(),
    ]
}

fn pick<'a>(
    object: &'a serde_json::Map<String, Value>,
    snake: &str,
    camel: &str,
) -> Option<&'a Value> {
    object.get(snake).or_else(|| object.get(camel))
}

pub fn parse(media: MediaDomain, document: &Value) -> Fetched {
    let array = document.as_array().ok_or(FetchError::InvalidResponse)?;
    let mut items = Vec::with_capacity(array.len().min(MAX_ITEMS_HINT));
    for value in array {
        let object = value.as_object().ok_or(FetchError::InvalidResponse)?;
        let item = ListItem {
            tvdb_id: id_of(pick(object, "tvdb_id", "tvdbId"))?,
            tmdb_id: id_of(pick(object, "tmdb_id", "tmdbId"))?,
            imdb_id: imdb_of(pick(object, "imdb_id", "imdbId"))?,
            title: title_of(object.get("title")),
            year: year_of(object.get("year"))?,
        };
        // A skipped row could otherwise turn partial source data into
        // positive evidence that a previously listed owner disappeared.
        if item.tvdb_id.is_none()
            && item.tmdb_id.is_none()
            && item.imdb_id.is_none()
            && item.title.is_empty()
        {
            return Err(FetchError::InvalidResponse);
        }
        items.push(item);
    }
    finish(media, items)
}
const MAX_ITEMS_HINT: usize = 1024;

pub async fn fetch(transport: &Transport, list: &ListRuntime) -> Fetched {
    let url = list.need_text("url")?.to_owned();
    let bearer = list.secret("bearer_token").map(|t| format!("Bearer {t}"));
    let mut request = Outgoing::get(url).header("accept", "application/json");
    if let Some(value) = bearer {
        request = request.header("authorization", value);
    }
    let response = transport.send_limited(&request, MAX_BODY_BYTES).await?;
    // A partial response can still be a syntactically valid JSON array.
    if response.status != 200 {
        return Err(FetchError::InvalidResponse);
    }
    let mut document: Value =
        serde_json::from_slice(&response.body).map_err(|_| FetchError::InvalidResponse)?;
    if list.implementation == "radarr_custom" {
        let rows = document.as_array_mut().ok_or(FetchError::InvalidResponse)?;
        for (index, row) in rows.iter_mut().enumerate() {
            let object = row.as_object_mut().ok_or(FetchError::InvalidResponse)?;
            let id = match object.get("id") {
                None | Some(Value::Null) => 0,
                Some(value) => value
                    .as_i64()
                    .filter(|n| *n <= MAX_SAFE)
                    .ok_or(FetchError::InvalidResponse)?,
            };
            if ["tmdb_id", "tmdbId"]
                .iter()
                .any(|key| object.get(*key).is_some_and(|v| v.as_i64() != Some(id)))
                || object.get("media_type").is_some_and(|kind| kind != "movie")
                || object.contains_key("tvdb_id")
                || object.contains_key("tvdbId")
            {
                return Err(FetchError::InvalidResponse);
            }
            if id <= 0 {
                // Keep a distinct unresolved row so cleanup cannot treat a partial list
                // as proof of removal. Never resolve it by title or another identifier.
                object.clear();
                object.insert(
                    "title".into(),
                    Value::from(format!("Radarr row {}", index + 1)),
                );
            } else {
                object.insert("tmdb_id".into(), Value::from(id));
            }
        }
    }
    parse(list.media, &document)
}

#[allow(dead_code)]
fn _unused(_: SettingValue) {}
