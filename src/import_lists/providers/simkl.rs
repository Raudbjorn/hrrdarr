//! Simkl (shows, movies and anime): the account's items in one list status.
//!
//! `GET https://api.simkl.com/sync/all-items/{shows|movies|anime}/{status}` with the app's client id
//! in the `simkl-api-key` header and the user's OAuth token as `Authorization: Bearer` (a pasted
//! token, or the grant from a Simkl PIN sign-in, see `simkl_auth`). Simkl answers an empty list with
//! `null`, `{}` or an empty body, all of which are a successful empty list. TV uses `ids.tvdb`,
//! movies `ids.tmdb`; both keep `ids.imdb`.
//!
//! The anime catalog mixes series and films under `anime` rows (`show` objects with an
//! `anime_type`). A TV list keeps only series-shaped anime (`tv`, `ona`, `ova`, `special`) and a
//! movie list only `movie` anime, as Sonarr and Radarr do; music videos and unknown types are never
//! imported. An anime row's `tmdb` id is a TV id for series, so a TV list never uses it, and a
//! movie list uses it only for `movie` rows. An anime series without a TVDB id carries no identity
//! the library can use, so the sync can only match its exact title, and a title that matches more
//! than one show stays unresolved rather than guessed.
use super::*;
use crate::import_lists::model::ListItem;

const ORIGIN: &str = "https://api.simkl.com";
const STATUSES: &[(&str, &str)] = &[
    ("watching", "Watching"),
    ("plantowatch", "Plan to watch"),
    ("completed", "Completed"),
    ("hold", "On hold"),
    ("dropped", "Dropped"),
];
const CATALOGS: &[(&str, &str)] = &[("standard", "Standard"), ("anime", "Anime")];
/// Anime types that are series (TV lists) and films (movie lists).
const ANIME_SERIES: &[&str] = &["tv", "ona", "ova", "special"];
const ANIME_FILMS: &[&str] = &["movie"];

pub fn implementation() -> Implementation {
    Implementation {
        name: "simkl",
        label: "Simkl",
        description: "A Simkl account's shows, movies or anime in one list status, read with your Simkl app's client id after signing in with a Simkl PIN (or with a pasted access token).",
        domains: &[MediaDomain::Tv, MediaDomain::Movies],
        default_interval_minutes: 360,
        // Sonarr's and Radarr's MinRefreshInterval for Simkl (6 h).
        min_interval_minutes: 360,
        fields: fields,
        discontinued: None,
    }
}
fn fields() -> Vec<Field> {
    vec![
        field(
            "list_status",
            "List status",
            FieldKind::Select,
            "Which Simkl list to import.",
        )
        .options(STATUSES)
        .with_default(text_default("plantowatch")),
        field(
            "catalog",
            "Catalog",
            FieldKind::Select,
            "standard reads shows (TV lists) or movies (movie lists); anime reads the anime catalog, keeping series for TV lists and films for movie lists.",
        )
        .options(CATALOGS)
        .with_default(text_default("standard")),
        field(
            "client_id",
            "Client ID",
            FieldKind::Text,
            "The Simkl app client id; sent as simkl-api-key and used to sign in.",
        )
        .required()
        .secret(),
        field(
            "access_token",
            "Access token",
            FieldKind::Text,
            "Optional when signed in with a Simkl PIN: the account's OAuth access token, sent as a Bearer token.",
        )
        .secret(),
    ]
}

/// Anime films carry no identity but their TMDb id: like Radarr, a movie list of the anime catalog
/// never resolves one by IMDb id or title, so a film without a TMDb id stays unresolved.
pub fn needs_tmdb(list: &ListRuntime) -> bool {
    list.implementation == "simkl"
        && list.media == MediaDomain::Movies
        && list.text("catalog") == Some("anime")
}

pub fn parse(media: MediaDomain, document: &Value) -> Fetched {
    parse_catalog(media, false, document)
}

/// Parses one answer; `anime` selects the anime catalog's rows and type rules.
pub fn parse_catalog(media: MediaDomain, anime: bool, document: &Value) -> Fetched {
    let (key, inner) = match (anime, media) {
        (true, _) => ("anime", "show"),
        (false, MediaDomain::Tv) => ("shows", "show"),
        (false, MediaDomain::Movies) => ("movies", "movie"),
    };
    let rows = match document {
        Value::Null => return Ok(Vec::new()),
        Value::Object(object) => match object.get(key) {
            None | Some(Value::Null) => return Ok(Vec::new()),
            Some(Value::Array(rows)) => rows,
            Some(_) => return Err(FetchError::InvalidResponse),
        },
        _ => return Err(FetchError::InvalidResponse),
    };
    let mut items = Vec::with_capacity(rows.len().min(1024));
    for row in rows {
        if anime {
            let wanted = match media {
                MediaDomain::Tv => ANIME_SERIES,
                MediaDomain::Movies => ANIME_FILMS,
            };
            let kind = match row.get("anime_type") {
                None | Some(Value::Null) => None,
                Some(Value::String(kind)) => Some(kind.to_ascii_lowercase()),
                Some(_) => return Err(FetchError::InvalidResponse),
            };
            // The other domain's anime, music videos and unknown types are never this list's.
            if !kind.is_some_and(|k| wanted.contains(&k.as_str())) {
                continue;
            }
        }
        let media_object = row
            .get(inner)
            .and_then(Value::as_object)
            .ok_or(FetchError::InvalidResponse)?;
        let ids = match media_object.get("ids") {
            None | Some(Value::Null) => None,
            Some(Value::Object(ids)) => Some(ids),
            Some(_) => return Err(FetchError::InvalidResponse),
        };
        let id = |name: &str| ids.and_then(|ids| ids.get(name));
        items.push(ListItem {
            tvdb_id: if media == MediaDomain::Tv {
                id_of(id("tvdb"))?
            } else {
                None
            },
            tmdb_id: if media == MediaDomain::Movies {
                id_of(id("tmdb"))?
            } else {
                None
            },
            imdb_id: imdb_of(id("imdb"))?,
            title: title_of(media_object.get("title")),
            year: year_of(media_object.get("year"))?,
        });
    }
    finish(media, items)
}

pub async fn fetch(transport: &Transport, list: &ListRuntime) -> Fetched {
    let client_id = list.need_secret("client_id")?;
    let token = list.need_secret("access_token")?;
    let status = list.text("list_status").unwrap_or("plantowatch");
    if !STATUSES.iter().any(|&(value, _)| value == status) {
        return Err(FetchError::InvalidSettings);
    }
    let anime = match list.text("catalog").unwrap_or("standard") {
        "standard" => false,
        "anime" => true,
        _ => return Err(FetchError::InvalidSettings),
    };
    let kind = match (anime, list.media) {
        (true, _) => "anime",
        (false, MediaDomain::Tv) => "shows",
        (false, MediaDomain::Movies) => "movies",
    };
    let bearer = format!("Bearer {token}");
    let out = Outgoing::get(format!("{ORIGIN}/sync/all-items/{kind}/{status}"))
        .header("accept", "application/json")
        .header("simkl-api-key", client_id)
        .header("authorization", bearer);
    let body = transport.send_limited(&out, MAX_BODY_BYTES).await?.body;
    if body.iter().all(u8::is_ascii_whitespace) {
        return Ok(Vec::new());
    }
    let document: Value = serde_json::from_slice(&body).map_err(|_| FetchError::InvalidResponse)?;
    parse_catalog(list.media, anime, &document)
}
