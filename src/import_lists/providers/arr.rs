//! Another Sonarr (TV) or Radarr (movies) instance as a list source.
//!
//! `GET {url}/api/v3/series` (Sonarr) or `{url}/api/v3/movie?excludeLocalCovers=true` (Radarr) with
//! the instance's API key in `X-Api-Key`; one JSON array, no paging. The base URL keeps any URL-base
//! prefix. Redirects are never followed (so the key cannot leave the configured host): a wrong URL
//! base surfaces as `redirect`. Optional filters combine with AND; inside one filter any value
//! matches (quality profile id membership, any shared tag, case-insensitive root-path substring).
//! The remote row `id` is never an identity; the TVDB/TMDb id is. Remote "monitored" is ignored,
//! except that a Sonarr list with `sync_season_monitoring` copies each added series' per-season
//! monitoring from the source: [`source_seasons`] reads it (`GET {url}/api/v3/series?tvdbId=N`) when
//! the series is about to be added, because the snapshot stores identities only.
use super::*;
use crate::import_lists::model::ListItem;

pub fn sonarr() -> Implementation {
    Implementation {
        name: "sonarr",
        label: "Sonarr (another instance)",
        description: "Series of another Sonarr instance, optionally filtered by quality profile, language profile, tag and root folder, optionally copying its per-season monitoring.",
        domains: &[MediaDomain::Tv],
        default_interval_minutes: 360,
        min_interval_minutes: 5,
        fields: sonarr_fields,
        discontinued: None,
    }
}
pub fn radarr() -> Implementation {
    Implementation {
        name: "radarr",
        label: "Radarr (another instance)",
        description: "Movies of another Radarr instance, optionally filtered by quality profile, tag and movie path.",
        domains: &[MediaDomain::Movies],
        default_interval_minutes: 360,
        min_interval_minutes: 15,
        fields: radarr_fields,
        discontinued: None,
    }
}
fn common(root_label: &'static str, root_help: &'static str) -> Vec<Field> {
    vec![
        field("url", "URL", FieldKind::Url, "Base URL of the other instance, including any URL base.")
            .required()
            .max_length(2048),
        field("quality_profile_ids", "Quality profile IDs", FieldKind::Text, "Remote quality profile ids, comma or space separated; empty means any.")
            .max_length(256),
        field("tag_ids", "Tag IDs", FieldKind::Text, "Remote tag ids, comma or space separated; an item needs at least one; empty means any.")
            .max_length(256),
        field("root_folder_filter", root_label, FieldKind::Text, root_help).max_length(512),
        field("api_key", "API key", FieldKind::Text, "The other instance's API key; sent as X-Api-Key.")
            .required()
            .secret(),
    ]
}
fn sonarr_fields() -> Vec<Field> {
    let mut fields = common(
        "Root folder filter",
        "Comma separated text; a series matches when its root folder contains any of them (case-insensitive); empty means any.",
    );
    fields.insert(
        1,
        field(
            "sync_season_monitoring",
            "Sync season monitoring",
            FieldKind::Boolean,
            "Added series monitor exactly the seasons monitored on the other instance; off applies this list's monitor setting.",
        )
        .with_default(SettingValue::Bool(false)),
    );
    fields.insert(
        3,
        field(
            "language_profile_ids",
            "Language profile IDs",
            FieldKind::Text,
            "Remote Sonarr language profile ids, comma or space separated; empty means any.",
        )
        .max_length(256),
    );
    fields
}
fn radarr_fields() -> Vec<Field> {
    common(
        "Path filter",
        "Comma separated text; a movie matches when its path contains any of them (case-insensitive); empty means any.",
    )
}

pub(crate) enum PeerField {
    Profiles,
    LanguageProfiles,
    Tags,
    Roots,
}

pub(crate) async fn choices(
    transport: &Transport,
    list: &ListRuntime,
    field: PeerField,
) -> Result<Vec<Value>, FetchError> {
    let (path, label) = match field {
        PeerField::Profiles => ("api/v3/qualityprofile", "name"),
        PeerField::LanguageProfiles => ("api/v3/languageprofile", "name"),
        PeerField::Tags => ("api/v3/tag", "label"),
        PeerField::Roots => ("api/v3/rootfolder", "path"),
    };
    let url = join(list.need_text("url")?, path);
    let key = list.need_secret("api_key")?;
    let data = get_json(transport, url, &[("x-api-key", key)]).await?;
    let rows = data
        .as_array()
        .filter(|rows| rows.len() <= 1000)
        .ok_or(FetchError::InvalidResponse)?;
    let mut options = Vec::with_capacity(rows.len());
    for row in rows {
        let name = row[label]
            .as_str()
            .filter(|s| {
                !s.trim().is_empty()
                    && s.len() <= 512
                    && !s.chars().any(char::is_control)
                    && !s.contains(key)
                    && !s.contains("://")
            })
            .ok_or(FetchError::InvalidResponse)?;
        let value = if matches!(field, PeerField::Roots) {
            Value::from(name)
        } else {
            Value::from(
                row["id"]
                    .as_i64()
                    .filter(|v| *v > 0 && *v <= i64::from(i32::MAX))
                    .ok_or(FetchError::InvalidResponse)?,
            )
        };
        options.push(serde_json::json!({"name":name,"value":value}));
    }
    options.sort_by_cached_key(|r| r["name"].as_str().unwrap_or_default().to_lowercase());
    Ok(options)
}

/// Remote filters; an empty one accepts everything.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Filters {
    pub profiles: Vec<i64>,
    pub language_profiles: Vec<i64>,
    pub tags: Vec<i64>,
    pub roots: Vec<String>,
}
impl Filters {
    pub fn from_list(list: &ListRuntime) -> Result<Self, FetchError> {
        Ok(Self {
            profiles: int_list(list.text("quality_profile_ids"))?,
            language_profiles: if list.media == MediaDomain::Tv {
                int_list(list.text("language_profile_ids"))?
            } else {
                Vec::new()
            },
            tags: int_list(list.text("tag_ids"))?,
            roots: list
                .text("root_folder_filter")
                .map(|raw| {
                    raw.split(',')
                        .map(|s| s.trim().to_lowercase())
                        .filter(|s| !s.is_empty())
                        .collect()
                })
                .unwrap_or_default(),
        })
    }
}

pub fn validate(settings: &BTreeMap<String, SettingValue>) -> Result<(), &'static str> {
    if let Some(SettingValue::Text(raw)) = settings.get("language_profile_ids") {
        let ids = int_list(Some(raw)).map_err(
            |_| "Language profile IDs must be comma or space separated positive integers",
        )?;
        if ids.len() > 100 || ids.iter().any(|id| *id <= 0 || *id > i64::from(i32::MAX)) {
            return Err("Language profile IDs must contain at most 100 positive 32-bit integers");
        }
    }
    Ok(())
}

fn sentinel_id(value: Option<&Value>) -> Result<Option<i64>, FetchError> {
    // Both services use 0 for "no id"; that is absence, not corruption.
    match value {
        Some(Value::Number(n)) if n.as_i64() == Some(0) => Ok(None),
        other => id_of(other),
    }
}

pub fn parse(media: MediaDomain, filters: &Filters, document: &Value) -> Fetched {
    let rows = document.as_array().ok_or(FetchError::InvalidResponse)?;
    let path_key = match media {
        MediaDomain::Tv => "rootFolderPath",
        MediaDomain::Movies => "path",
    };
    let mut items = Vec::new();
    for row in rows {
        let object = row.as_object().ok_or(FetchError::InvalidResponse)?;
        let profile = match object.get("qualityProfileId") {
            None | Some(Value::Null) => None,
            other => id_of(other)?,
        };
        let language_profile = if media == MediaDomain::Tv {
            sentinel_id(object.get("languageProfileId"))?
        } else {
            None
        };
        let tags: Vec<i64> = match object.get("tags") {
            None | Some(Value::Null) => Vec::new(),
            Some(Value::Array(tags)) => tags
                .iter()
                .map(|t| t.as_i64().ok_or(FetchError::InvalidResponse))
                .collect::<Result<_, _>>()?,
            Some(_) => return Err(FetchError::InvalidResponse),
        };
        let root = match object.get(path_key) {
            None | Some(Value::Null) => String::new(),
            Some(Value::String(s)) => s.to_lowercase(),
            Some(_) => return Err(FetchError::InvalidResponse),
        };
        let keep = (filters.profiles.is_empty()
            || profile.is_some_and(|p| filters.profiles.contains(&p)))
            && (filters.language_profiles.is_empty()
                || language_profile.is_some_and(|p| filters.language_profiles.contains(&p)))
            && (filters.tags.is_empty() || tags.iter().any(|t| filters.tags.contains(t)))
            && (filters.roots.is_empty()
                || filters.roots.iter().any(|f| root.contains(f.as_str())));
        let tvdb_id = if media == MediaDomain::Tv {
            sentinel_id(object.get("tvdbId"))?
        } else {
            None
        };
        let item = ListItem {
            tvdb_id,
            tmdb_id: if tvdb_id.is_none() {
                sentinel_id(object.get("tmdbId"))?
            } else {
                None
            },
            imdb_id: if tvdb_id.is_none() {
                imdb_of(object.get("imdbId"))?
            } else {
                None
            },
            title: title_of(object.get("title")),
            year: match year_of(object.get("year")) {
                Ok(Some(y)) => Some(y),
                // Sonarr/Radarr report year 0 for "unknown".
                _ if object.get("year").and_then(Value::as_i64) == Some(0) => None,
                Ok(None) => None,
                Err(e) => return Err(e),
            },
            ..Default::default()
        };
        if keep {
            items.push(item);
        }
    }
    finish(media, items)
}

pub async fn fetch(transport: &Transport, list: &ListRuntime) -> Fetched {
    let base = list.need_text("url")?;
    let key = list.need_secret("api_key")?;
    let path = match list.implementation.as_str() {
        "sonarr" if list.media == MediaDomain::Tv => "api/v3/series",
        "radarr" if list.media == MediaDomain::Movies => "api/v3/movie?excludeLocalCovers=true",
        _ => return Err(FetchError::Unsupported),
    };
    let filters = Filters::from_list(list)?;
    let document = get_json(transport, join(base, path), &[("x-api-key", key)]).await?;
    parse(list.media, &filters, &document)
}

/// Most seasons accepted for one source series.
const MAX_SEASONS: usize = 1000;

/// Per-season monitoring of series `tvdb` in a Sonarr series document: `Ok(None)` when the document
/// has no such series. Season numbers must be distinct non-negative integers with a boolean flag;
/// anything else is a corrupt document.
pub fn parse_seasons(document: &Value, tvdb: i64) -> Result<Option<Vec<(i64, bool)>>, FetchError> {
    let rows = document.as_array().ok_or(FetchError::InvalidResponse)?;
    let mut found = None;
    for row in rows {
        let object = row.as_object().ok_or(FetchError::InvalidResponse)?;
        if sentinel_id(object.get("tvdbId"))? != Some(tvdb) {
            continue;
        }
        if found.is_some() {
            // Two source rows claim the same series: which monitoring to copy is unknowable.
            return Err(FetchError::InvalidResponse);
        }
        let seasons = match object.get("seasons") {
            None | Some(Value::Null) => Vec::new(),
            Some(Value::Array(seasons)) if seasons.len() <= MAX_SEASONS => seasons
                .iter()
                .map(|season| {
                    let number = season
                        .get("seasonNumber")
                        .and_then(Value::as_i64)
                        .filter(|n| (0..=MAX_SAFE).contains(n));
                    let monitored = season.get("monitored").and_then(Value::as_bool);
                    number.zip(monitored).ok_or(FetchError::InvalidResponse)
                })
                .collect::<Result<Vec<_>, _>>()?,
            Some(Value::Array(_)) => return Err(FetchError::ResourceLimit),
            Some(_) => return Err(FetchError::InvalidResponse),
        };
        let distinct: BTreeSet<i64> = seasons.iter().map(|(n, _)| *n).collect();
        if distinct.len() != seasons.len() {
            return Err(FetchError::InvalidResponse);
        }
        found = Some(seasons);
    }
    Ok(found)
}

/// Reads the source's current per-season monitoring for one series (Sonarr lists only).
pub async fn source_seasons(
    transport: &Transport,
    list: &ListRuntime,
    tvdb: i64,
) -> Result<Option<Vec<(i64, bool)>>, FetchError> {
    if list.implementation != "sonarr" || list.media != MediaDomain::Tv {
        return Err(FetchError::Unsupported);
    }
    let base = list.need_text("url")?;
    let key = list.need_secret("api_key")?;
    let url = join(base, &format!("api/v3/series?tvdbId={tvdb}"));
    let document = get_json(transport, url, &[("x-api-key", key)]).await?;
    parse_seasons(&document, tvdb)
}
