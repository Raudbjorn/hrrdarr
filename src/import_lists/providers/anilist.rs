//! AniList (TV only): a user's anime lists through the public GraphQL endpoint.
//!
//! `POST https://graphql.anilist.co` with a `MediaListCollection(userName, type: ANIME, ...)` query;
//! optional bearer authentication for private lists. `status` selects `all`, one status or `multiple`
//! (every `import_*` status ticked, sent as `status_in`). Entries are additionally filtered by the
//! show's airing status (`airing_*`): as in the reference, only ticked statuses are imported, so an
//! entry without an airing status is skipped. Lists saved before the airing filters existed carry
//! none of the keys and keep every entry. The English title is preferred over the romaji one;
//! `startDate.year` is the year. Movies and music formats are skipped (a TV list). A GraphQL `errors`
//! array, or a null collection (unknown or private user), is `rejected`; a response of the wrong
//! shape is `invalid_response`. Items carry no TVDB id, so the sync resolves them by exact title and
//! year, and leaves an ambiguous title unresolved.
use super::*;
use crate::import_lists::model::ListItem;
use serde_json::json;

const ORIGIN: &str = "https://graphql.anilist.co";
/// `multiple` imports the statuses ticked in [`LIST_STATUSES`].
const STATUSES: &[(&str, &str)] = &[
    ("all", "All"),
    ("current", "Current"),
    ("planning", "Planning"),
    ("completed", "Completed"),
    ("paused", "Paused"),
    ("dropped", "Dropped"),
    ("repeating", "Repeating"),
    ("multiple", "Multiple statuses"),
];
/// (setting, list status, default) for `status = multiple`; defaults follow the reference.
const LIST_STATUSES: &[(&str, &str, bool)] = &[
    ("import_current", "current", true),
    ("import_planning", "planning", true),
    ("import_completed", "completed", false),
    ("import_paused", "paused", false),
    ("import_dropped", "dropped", false),
    ("import_repeating", "repeating", false),
];
/// (setting, AniList `MediaStatus`, default for new lists).
const AIRING: &[(&str, &str, bool)] = &[
    ("airing_finished", "FINISHED", true),
    ("airing_releasing", "RELEASING", true),
    ("airing_not_yet_released", "NOT_YET_RELEASED", false),
    ("airing_cancelled", "CANCELLED", false),
    ("airing_hiatus", "HIATUS", false),
];
const MAX_LISTS: usize = 64;
const MAX_ENTRIES: usize = 20_000;
const SELECTION: &str = "lists { entries { status media { title { romaji english } startDate { year } format status } } }";

pub fn implementation() -> Implementation {
    Implementation {
        name: "anilist",
        label: "AniList",
        description: "An AniList user's anime lists filtered by list and airing status. AniList ids are not mapped to TVDB ids, so items are resolved by exact title; ambiguous titles stay unresolved.",
        domains: &[MediaDomain::Tv],
        default_interval_minutes: 720,
        min_interval_minutes: 720,
        fields: fields,
        discontinued: None,
    }
}
fn fields() -> Vec<Field> {
    let mut fields = vec![
        field(
            "username",
            "Username",
            FieldKind::Text,
            "The AniList user name.",
        )
        .required()
        .max_length(64),
        field(
            "access_token",
            "Access token",
            FieldKind::Text,
            "For private lists, paste this user's AniList OAuth access token without the Bearer prefix. Leave blank for public lists.",
        )
        .max_length(8192)
        .secret(),
        field(
            "status",
            "Status",
            FieldKind::Select,
            "Which list status to import; all imports every status; multiple imports every status ticked below.",
        )
        .options(STATUSES)
        .with_default(text_default("current")),
    ];
    let labels = [
        (
            "Import watching",
            "With status multiple: entries you are watching.",
        ),
        (
            "Import planning",
            "With status multiple: entries you plan to watch.",
        ),
        (
            "Import completed",
            "With status multiple: completed entries.",
        ),
        ("Import paused", "With status multiple: paused entries."),
        ("Import dropped", "With status multiple: dropped entries."),
        (
            "Import rewatching",
            "With status multiple: entries you are rewatching.",
        ),
    ];
    for ((name, _, default), (label, help)) in LIST_STATUSES.iter().zip(labels) {
        fields.push(
            field(name, label, FieldKind::Boolean, help).with_default(SettingValue::Bool(*default)),
        );
    }
    let labels = [
        ("Import finished shows", "Shows that have finished airing."),
        ("Import airing shows", "Shows that are currently airing."),
        (
            "Import unreleased shows",
            "Shows that have not started airing.",
        ),
        ("Import cancelled shows", "Shows that were cancelled."),
        ("Import shows on hiatus", "Shows that are on hiatus."),
    ];
    for ((name, _, default), (label, help)) in AIRING.iter().zip(labels) {
        fields.push(
            field(name, label, FieldKind::Boolean, help).with_default(SettingValue::Bool(*default)),
        );
    }
    fields
}

/// Cross-field rules for saved settings: `multiple` needs a list status and some airing status
/// must be importable, otherwise the list could never contain anything.
pub fn validate(settings: &BTreeMap<String, SettingValue>) -> Result<(), &'static str> {
    let on = |name: &str| matches!(settings.get(name), Some(SettingValue::Bool(true)));
    if matches!(settings.get("status"), Some(SettingValue::Text(s)) if s == "multiple")
        && !LIST_STATUSES.iter().any(|(name, _, _)| on(name))
    {
        return Err("Status multiple requires at least one ticked list status");
    }
    if !AIRING.iter().any(|(name, _, _)| on(name)) {
        return Err("At least one airing status must be imported");
    }
    Ok(())
}

/// A list saved before the airing filters existed has none of their keys and imports every entry.
/// An edit that submits none of them either (a bulk edit, or any edit that leaves the filters
/// alone) drops the defaults validation filled in, so the list stays unfiltered; submitting any
/// airing key opts the list into filtering.
pub fn keep_legacy_airing(
    previous: &BTreeMap<String, SettingValue>,
    submitted: &BTreeMap<String, SettingValue>,
    settings: &mut BTreeMap<String, SettingValue>,
) {
    let unset =
        |map: &BTreeMap<String, SettingValue>| AIRING.iter().all(|(n, _, _)| !map.contains_key(*n));
    if unset(previous) && unset(submitted) {
        for (name, _, _) in AIRING {
            settings.remove(*name);
        }
    }
}

/// Which list statuses to request: `None` is every status.
fn list_statuses(list: &ListRuntime) -> Result<Option<Vec<&'static str>>, FetchError> {
    match list.text("status").unwrap_or("current") {
        "all" => Ok(None),
        "multiple" => {
            let picked: Vec<&'static str> = LIST_STATUSES
                .iter()
                .filter(|(name, _, _)| list.flag(name))
                .map(|(_, status, _)| *status)
                .collect();
            if picked.is_empty() {
                Err(FetchError::InvalidSettings)
            } else {
                Ok(Some(picked))
            }
        }
        status => STATUSES
            .iter()
            .find(|(value, _)| *value == status)
            .map(|(value, _)| Some(vec![*value]))
            .ok_or(FetchError::InvalidSettings),
    }
}

/// AniList airing statuses the list imports, or `None` for a list saved before the airing filters
/// existed (it carries none of their keys): such a list keeps importing every entry, as it did.
/// A single absent key takes its default.
pub fn airing(settings: &BTreeMap<String, SettingValue>) -> Option<BTreeSet<&'static str>> {
    if AIRING
        .iter()
        .all(|(name, _, _)| !settings.contains_key(*name))
    {
        return None;
    }
    Some(
        AIRING
            .iter()
            .filter(|(name, _, default)| match settings.get(*name) {
                None => *default,
                Some(value) => *value == SettingValue::Bool(true),
            })
            .map(|(_, status, _)| *status)
            .collect(),
    )
}

/// The request body for a user and the list statuses (`None`: all).
pub fn request_body(username: &str, statuses: Option<&[&str]>) -> Value {
    match statuses {
        Some([status]) => json!({
            "query": format!("query ($userName: String, $status: MediaListStatus) {{ MediaListCollection(userName: $userName, type: ANIME, status: $status) {{ {SELECTION} }} }}"),
            "variables": {"userName": username, "status": status.to_ascii_uppercase()},
        }),
        Some(statuses) => json!({
            "query": format!("query ($userName: String, $statuses: [MediaListStatus]) {{ MediaListCollection(userName: $userName, type: ANIME, status_in: $statuses) {{ {SELECTION} }} }}"),
            "variables": {
                "userName": username,
                "statuses": statuses.iter().map(|s| s.to_ascii_uppercase()).collect::<Vec<_>>(),
            },
        }),
        None => json!({
            "query": format!("query ($userName: String) {{ MediaListCollection(userName: $userName, type: ANIME) {{ {SELECTION} }} }}"),
            "variables": {"userName": username},
        }),
    }
}

/// Entries of the requested list statuses (`None`: any) whose show has an imported airing status
/// (`None`: no airing filter, for lists saved before it existed).
pub fn parse(
    document: &Value,
    statuses: Option<&[&str]>,
    airing: Option<&BTreeSet<&str>>,
) -> Fetched {
    let root = document.as_object().ok_or(FetchError::InvalidResponse)?;
    match root.get("errors") {
        None | Some(Value::Null) => {}
        Some(Value::Array(errors)) if errors.is_empty() => {}
        Some(_) => return Err(FetchError::Rejected),
    }
    let data = match root.get("data") {
        Some(Value::Object(data)) => data,
        Some(Value::Null) | None => return Err(FetchError::Rejected),
        Some(_) => return Err(FetchError::InvalidResponse),
    };
    let collection = match data.get("MediaListCollection") {
        Some(Value::Object(collection)) => collection,
        Some(Value::Null) | None => return Err(FetchError::Rejected),
        Some(_) => return Err(FetchError::InvalidResponse),
    };
    let lists = match collection.get("lists") {
        Some(Value::Array(lists)) => lists,
        None | Some(Value::Null) => return Ok(Vec::new()),
        Some(_) => return Err(FetchError::InvalidResponse),
    };
    if lists.len() > MAX_LISTS {
        return Err(FetchError::ResourceLimit);
    }
    let (mut items, mut seen) = (Vec::new(), 0usize);
    for list in lists {
        let entries = match list.get("entries") {
            Some(Value::Array(entries)) => entries,
            None | Some(Value::Null) => continue,
            Some(_) => return Err(FetchError::InvalidResponse),
        };
        seen += entries.len();
        if seen > MAX_ENTRIES {
            return Err(FetchError::ResourceLimit);
        }
        for entry in entries {
            // Custom lists repeat entries of every status; the server filter is re-checked here.
            match entry.get("status") {
                None | Some(Value::Null) => {}
                Some(Value::String(status)) => {
                    if statuses.is_some_and(|wanted| {
                        !wanted.iter().any(|w| w.eq_ignore_ascii_case(status))
                    }) {
                        continue;
                    }
                }
                Some(_) => return Err(FetchError::InvalidResponse),
            }
            let media = match entry.get("media") {
                Some(Value::Object(media)) => media,
                Some(Value::Null) => continue,
                _ => return Err(FetchError::InvalidResponse),
            };
            match media.get("format") {
                None | Some(Value::Null) => {}
                Some(Value::String(format)) if matches!(format.as_str(), "MOVIE" | "MUSIC") => {
                    continue;
                }
                Some(Value::String(_)) => {}
                Some(_) => return Err(FetchError::InvalidResponse),
            }
            let (english, romaji) = match media.get("title") {
                Some(Value::Object(t)) => (title_of(t.get("english")), title_of(t.get("romaji"))),
                None | Some(Value::Null) => (String::new(), String::new()),
                Some(_) => return Err(FetchError::InvalidResponse),
            };
            let year = match media.get("startDate") {
                None | Some(Value::Null) => None,
                Some(Value::Object(date)) => year_of(date.get("year"))?,
                Some(_) => return Err(FetchError::InvalidResponse),
            };
            // Checked after the entry's shape, so a malformed entry fails rather than being skipped.
            match (media.get("status"), airing) {
                (None | Some(Value::Null) | Some(Value::String(_)), None) => {}
                (Some(Value::String(status)), Some(airing)) if airing.contains(status.as_str()) => {
                }
                // No airing status, or not a ticked one (including one this version does not
                // know): the reference imports only ticked statuses.
                (None | Some(Value::Null) | Some(Value::String(_)), Some(_)) => continue,
                (Some(_), _) => return Err(FetchError::InvalidResponse),
            }
            items.push(ListItem {
                tvdb_id: None,
                tmdb_id: None,
                imdb_id: None,
                title: if english.is_empty() { romaji } else { english },
                year,
            });
        }
    }
    Ok(items)
}

pub async fn fetch(transport: &Transport, list: &ListRuntime) -> Fetched {
    let username = list.need_text("username")?;
    let statuses = list_statuses(list)?;
    let airing = airing(&list.settings);
    if airing.as_ref().is_some_and(BTreeSet::is_empty) {
        return Err(FetchError::InvalidSettings);
    }
    let body = request_body(username, statuses.as_deref());
    let bearer = list.secret("access_token").map(|t| format!("Bearer {t}"));
    let auth = bearer.as_deref().map(|value| ("authorization", value));
    let document = post_json(transport, ORIGIN.to_owned(), auth.as_slice(), body).await?;
    finish(
        list.media,
        parse(&document, statuses.as_deref(), airing.as_ref())?,
    )
}
