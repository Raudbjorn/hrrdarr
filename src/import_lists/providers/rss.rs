//! RSS/Atom list (Sonarr "RSS List" / Radarr "RSS List Import"): the entries of a feed are the items.
//!
//! For each entry the title is parsed like a release title when it looks like one (`Show.Name.S01E01`
//! or `Movie.Name.2020.1080p`), otherwise used as is with a trailing `(YYYY)` split into the year.
//! An IMDb id (`tt1234567`) found in the entry's link, id or description becomes the identity.
//! The document is bounded in size and nesting; a document that is not RSS or Atom fails the fetch.
//!
//! Movie feeds follow the movie RSS import: entries titled as a TV series, mini-series or TV
//! episode are skipped. The `imdb_list` and `imdb_watchlist` presets (movies only) build the IMDb
//! RSS URL from a list (`ls…`) or user (`ur…`) id instead of a configured URL; their entries are
//! RSS 2.0 `channel/item`s whose IMDb id comes only from the title or the `link` (`tt` + 7 or 8
//! digits). An entry without such an id keeps its title and is resolved by it.
use super::*;
use crate::import_lists::model::ListItem;
use roxmltree::{Document, Node};

const MAX_DEPTH: usize = 24;
const IMDB_RSS: &str = "https://rss.imdb.com";
const PRESETS: &[(&str, &str)] = &[
    ("custom", "Custom feed"),
    ("imdb_list", "IMDb list"),
    ("imdb_watchlist", "IMDb watchlist"),
];
/// The TV RSS list import's 6 hour minimum, the lower of the two domains' references.
const TV_MINIMUM_MINUTES: i64 = 360;
/// Movie RSS imports may not poll more often than every 12 hours. The catalog applies it per
/// domain; the IMDb presets, which are movie-only, also declare it through their options.
const MOVIE_MINIMUM_MINUTES: u32 = 720;

pub fn implementation() -> Implementation {
    Implementation {
        name: "rss",
        label: "RSS list",
        description: "Titles from an RSS or Atom feed, or (movies) an IMDb list or watchlist RSS preset; release-style titles are parsed to a name and year.",
        domains: &[MediaDomain::Tv, MediaDomain::Movies],
        default_interval_minutes: TV_MINIMUM_MINUTES,
        min_interval_minutes: TV_MINIMUM_MINUTES,
        fields: fields,
        available: true,
    }
}
fn fields() -> Vec<Field> {
    vec![
        field(
            "preset",
            "Preset",
            FieldKind::Select,
            "custom reads the feed URL; imdb_list and imdb_watchlist (movies) read IMDb's RSS for the IMDb ID below.",
        )
        .options(PRESETS)
        .option_minimum("imdb_list", MOVIE_MINIMUM_MINUTES)
        .option_minimum("imdb_watchlist", MOVIE_MINIMUM_MINUTES)
        .with_default(text_default("custom")),
        field(
            "url",
            "Feed URL",
            FieldKind::Url,
            "An RSS 2.0 or Atom feed; required for the custom preset.",
        )
        .max_length(2048),
        field(
            "imdb_id",
            "IMDb ID",
            FieldKind::Text,
            "The list id (ls…) for imdb_list, or the user id (ur…) for imdb_watchlist.",
        )
        .max_length(32),
    ]
}

/// `prefix` followed by 1 to 12 digits.
fn imdb_scoped_id(value: &str, prefix: &str) -> bool {
    value.strip_prefix(prefix).is_some_and(|digits| {
        (1..=12).contains(&digits.len()) && digits.bytes().all(|b| b.is_ascii_digit())
    })
}

/// Cross-field rules: the custom preset needs a URL, an IMDb preset a matching IMDb id, a movie list
/// and no URL of its own.
pub fn validate(
    media: MediaDomain,
    settings: &BTreeMap<String, SettingValue>,
) -> Result<(), &'static str> {
    let text = |name: &str| match settings.get(name) {
        Some(SettingValue::Text(t)) if !t.is_empty() => Some(t.as_str()),
        _ => None,
    };
    match text("preset").unwrap_or("custom") {
        "custom" if text("url").is_none() => Err("Setting url is required"),
        "custom" if text("imdb_id").is_some() => Err("IMDb ID applies only to the IMDb presets"),
        "custom" => Ok(()),
        _ if media != MediaDomain::Movies => Err("IMDb presets apply to movie lists"),
        _ if text("url").is_some() => Err("Feed URL applies only to the custom preset"),
        "imdb_list" if text("imdb_id").is_some_and(|id| imdb_scoped_id(id, "ls")) => Ok(()),
        "imdb_list" => Err("IMDb list preset requires a list id (ls followed by digits)"),
        "imdb_watchlist" if text("imdb_id").is_some_and(|id| imdb_scoped_id(id, "ur")) => Ok(()),
        "imdb_watchlist" => Err("IMDb watchlist preset requires a user id (ur followed by digits)"),
        _ => Err("Unknown preset"),
    }
}

/// The feed URL a list reads, and whether it is an IMDb preset.
pub fn feed_url(list: &ListRuntime) -> Result<(String, bool), FetchError> {
    let id = || {
        list.text("imdb_id")
            .filter(|_| list.media == MediaDomain::Movies && list.text("url").is_none())
            .ok_or(FetchError::InvalidSettings)
    };
    match list.text("preset").unwrap_or("custom") {
        "custom" => Ok((list.need_text("url")?.to_owned(), false)),
        "imdb_list" => match id()? {
            id if imdb_scoped_id(id, "ls") => Ok((format!("{IMDB_RSS}/list/{id}"), true)),
            _ => Err(FetchError::InvalidSettings),
        },
        "imdb_watchlist" => match id()? {
            id if imdb_scoped_id(id, "ur") => Ok((format!("{IMDB_RSS}/user/{id}/watchlist"), true)),
            _ => Err(FetchError::InvalidSettings),
        },
        _ => Err(FetchError::InvalidSettings),
    }
}

fn depth_ok(input: &str) -> bool {
    let (mut depth, mut max) = (0usize, 0usize);
    let bytes = input.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'<' {
            match bytes.get(i + 1) {
                Some(b'/') => depth = depth.saturating_sub(1),
                Some(b'?') | Some(b'!') => {}
                _ => {
                    // A self-closing tag does not nest.
                    let end = input[i..].find('>').map_or(bytes.len(), |n| i + n);
                    if !input[i..end].ends_with('/') {
                        depth += 1;
                        max = max.max(depth);
                    }
                }
            }
        }
        i += 1;
    }
    max <= MAX_DEPTH
}

fn child_text<'a>(node: Node<'a, 'a>, name: &str) -> Option<String> {
    node.children()
        .find(|c| c.is_element() && c.tag_name().name() == name)
        .map(|c| {
            c.descendants()
                .filter(|d| d.is_text())
                .filter_map(|d| d.text())
                .collect::<String>()
        })
}
fn atom_link(node: Node<'_, '_>) -> Option<String> {
    node.children()
        .find(|c| c.is_element() && c.tag_name().name() == "link")
        .and_then(|c| c.attribute("href").map(str::to_owned))
}

/// First `tt` + digits run in the text.
fn find_imdb(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut i = 0;
    while i + 3 < bytes.len() {
        if bytes[i] == b't'
            && bytes[i + 1] == b't'
            && (i == 0 || !bytes[i - 1].is_ascii_alphanumeric())
        {
            let digits = bytes[i + 2..]
                .iter()
                .take_while(|b| b.is_ascii_digit())
                .count();
            let after = bytes.get(i + 2 + digits);
            if (6..=12).contains(&digits) && after.is_none_or(|b| !b.is_ascii_alphanumeric()) {
                return Some(text[i..i + 2 + digits].to_owned());
            }
        }
        i += 1;
    }
    None
}

/// An IMDb title id the way the movie RSS import reads one: `tt` and 7 or 8 digits, not part of a
/// longer word or number.
fn find_strict_imdb(text: &str) -> Option<String> {
    find_imdb(text).filter(|id| (9..=10).contains(&id.len()))
}

/// Titles the movie RSS import treats as television rather than a movie.
fn is_tv_title(title: &str) -> bool {
    let lower = title.to_lowercase();
    ["tv series", "mini-series", "tv episode"]
        .iter()
        .any(|marker| lower.contains(marker))
}

/// Name and year from a feed title.
fn name_and_year(media: MediaDomain, raw: &str) -> (String, Option<i64>) {
    let tv = media == MediaDomain::Tv;
    if let Ok(parsed) = crate::search::parser::parse(raw, tv) {
        // A bare name parses to itself; a release title yields its leading name and year.
        let looks_like_release = parsed.numbering.is_some()
            || parsed.quality_name.is_some()
            || (parsed.year.is_some() && raw.contains(['.', '_']));
        if looks_like_release && !parsed.title.is_empty() {
            return (clean_title(&parsed.title), parsed.year);
        }
    }
    // "Name (2020)" or "Name [2020]".
    let trimmed = raw.trim();
    for (open, close) in [('(', ')'), ('[', ']')] {
        if let Some(rest) = trimmed.strip_suffix(close) {
            if let Some(idx) = rest.rfind(open) {
                let year = &rest[idx + 1..];
                if year.len() == 4 && year.bytes().all(|b| b.is_ascii_digit()) {
                    if let Ok(year) = year.parse::<i64>() {
                        return (clean_title(rest[..idx].trim()), Some(year));
                    }
                }
            }
        }
    }
    (clean_title(trimmed), None)
}

fn document(input: &str) -> Result<Document<'_>, FetchError> {
    if input.len() > MAX_BODY_BYTES || !depth_ok(input) {
        return Err(FetchError::InvalidResponse);
    }
    let options = roxmltree::ParsingOptions {
        allow_dtd: false,
        nodes_limit: 200_000,
        ..roxmltree::ParsingOptions::default()
    };
    Document::parse_with_options(input, options).map_err(|_| FetchError::InvalidResponse)
}

/// An IMDb list or watchlist feed: RSS 2.0 `channel/item` entries, IMDb ids from the title or link.
pub fn parse_imdb(input: &str) -> Fetched {
    let doc = document(input)?;
    let root = doc.root_element();
    if !root.has_tag_name("rss") {
        return Err(FetchError::InvalidResponse);
    }
    let channel = root
        .children()
        .find(|n| n.has_tag_name("channel"))
        .ok_or(FetchError::InvalidResponse)?;
    let mut items = Vec::new();
    for entry in channel.children().filter(|n| n.has_tag_name("item")) {
        let title = child_text(entry, "title").unwrap_or_default();
        if is_tv_title(&title) {
            continue;
        }
        let imdb = find_strict_imdb(&title)
            .or_else(|| child_text(entry, "link").and_then(|link| find_strict_imdb(&link)));
        let (name, year) = name_and_year(MediaDomain::Movies, &title);
        items.push(ListItem {
            tvdb_id: None,
            tmdb_id: None,
            imdb_id: imdb,
            title: name,
            year,
        });
    }
    finish(MediaDomain::Movies, items)
}

pub fn parse(media: MediaDomain, input: &str) -> Fetched {
    let doc = document(input)?;
    let root = doc.root_element();
    let entries: Vec<Node<'_, '_>> = match root.tag_name().name() {
        "rss" | "RDF" => doc
            .descendants()
            .filter(|n| n.is_element() && n.tag_name().name() == "item")
            .collect(),
        "feed" => root
            .children()
            .filter(|n| n.is_element() && n.tag_name().name() == "entry")
            .collect(),
        _ => return Err(FetchError::InvalidResponse),
    };
    let mut items = Vec::with_capacity(entries.len().min(1024));
    for entry in entries {
        let Some(title) = child_text(entry, "title") else {
            continue;
        };
        if media == MediaDomain::Movies && is_tv_title(&title) {
            continue;
        }
        let (name, year) = name_and_year(media, &title);
        let mut imdb = None;
        for candidate in [
            child_text(entry, "link"),
            atom_link(entry),
            child_text(entry, "guid"),
            child_text(entry, "id"),
            child_text(entry, "description"),
            child_text(entry, "summary"),
        ]
        .into_iter()
        .flatten()
        {
            if let Some(id) = find_imdb(&candidate) {
                imdb = Some(id);
                break;
            }
        }
        items.push(ListItem {
            tvdb_id: None,
            tmdb_id: None,
            imdb_id: imdb,
            title: name,
            year,
        });
    }
    finish(media, items)
}

pub async fn fetch(transport: &Transport, list: &ListRuntime) -> Fetched {
    let (url, imdb) = feed_url(list)?;
    let body = get(transport, url, &[]).await?;
    let text = std::str::from_utf8(&body).map_err(|_| FetchError::InvalidResponse)?;
    if imdb {
        parse_imdb(text)
    } else {
        parse(list.media, text)
    }
}

/// Unlike ordinary RSS, the URL itself is a bearer capability. Keep it sealed.
pub fn plex_watchlist() -> Implementation {
    Implementation {
        name: "plex_rss",
        label: "Plex Watchlist RSS",
        description: "A private Plex RSS feed with explicit provider identifiers. TV TMDb-only entries require a TVDB mapping and remain unresolved.",
        domains: &[MediaDomain::Tv, MediaDomain::Movies],
        default_interval_minutes: 360,
        min_interval_minutes: 360,
        fields: || {
            vec![
                field(
                    "url",
                    "Watchlist RSS URL",
                    FieldKind::Url,
                    "Private feed URL. Stored encrypted.",
                )
                .required()
                .secret()
                .max_length(2048),
            ]
        },
        available: true,
    }
}

pub async fn fetch_plex(transport: &Transport, list: &ListRuntime) -> Fetched {
    let body = get(transport, list.need_secret("url")?.to_owned(), &[]).await?;
    parse_plex(
        list.media,
        std::str::from_utf8(&body).map_err(|_| FetchError::InvalidResponse)?,
    )
}

fn parse_plex(media: MediaDomain, input: &str) -> Fetched {
    let doc = document(input)?;
    let root = doc.root_element();
    if !root.has_tag_name("rss") {
        return Err(FetchError::InvalidResponse);
    }
    let mut channels = root.children().filter(|n| n.has_tag_name("channel"));
    let channel = channels.next().ok_or(FetchError::InvalidResponse)?;
    if channels.next().is_some() {
        return Err(FetchError::InvalidResponse);
    }
    let mut items = Vec::new();
    let mut seen = BTreeSet::new();
    for (index, entry) in channel
        .children()
        .filter(|n| n.has_tag_name("item"))
        .enumerate()
    {
        if index >= MAX_ITEMS {
            return Err(FetchError::ResourceLimit);
        }
        let mut guids = entry.children().filter(|n| n.has_tag_name("guid"));
        let guid = guids.next().ok_or(FetchError::InvalidResponse)?;
        if guids.next().is_some() || guid.children().any(|n| n.is_element()) {
            return Err(FetchError::InvalidResponse);
        }
        let (scheme, raw) = guid
            .text()
            .and_then(|v| v.trim().split_once("://"))
            .ok_or(FetchError::InvalidResponse)?;
        let title = child_text(entry, "title")
            .map(|v| clean_title(&v))
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| "Unknown".into());
        let mut item = ListItem {
            tvdb_id: None,
            tmdb_id: None,
            imdb_id: None,
            title,
            year: None,
        };
        let numeric = || {
            raw.parse::<i32>()
                .ok()
                .filter(|v| *v > 0 && raw.bytes().all(|c| c.is_ascii_digit()))
                .map(i64::from)
                .ok_or(FetchError::InvalidResponse)
        };
        match scheme {
            "tvdb" if media == MediaDomain::Tv => item.tvdb_id = Some(numeric()?),
            "tmdb" => item.tmdb_id = Some(numeric()?),
            "imdb" => {
                item.imdb_id = Some(
                    valid_imdb(raw)
                        .filter(|s| (8..=14).contains(&s.len()))
                        .ok_or(FetchError::InvalidResponse)?
                        .to_owned(),
                )
            }
            _ => return Err(FetchError::InvalidResponse),
        }
        // Two different TMDb shows with the same display title are distinct.
        if seen.insert((item.tvdb_id, item.tmdb_id, item.imdb_id.clone())) {
            items.push(item);
        }
    }
    Ok(items)
}
