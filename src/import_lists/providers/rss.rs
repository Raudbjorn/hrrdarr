//! RSS/Atom list (Sonarr "RSS List" / Radarr "RSS List Import"): the entries of a feed are the items.
//!
//! For each entry the title is parsed like a release title when it looks like one (`Show.Name.S01E01`
//! or `Movie.Name.2020.1080p`), otherwise used as is with a trailing `(YYYY)` split into the year.
//! An IMDb id (`tt1234567`) found in the entry's link, id or description becomes the identity.
//! The document is bounded in size and nesting; a document that is not RSS or Atom fails the fetch.
//!
//! Movie feeds follow the movie RSS import: entries titled as a TV series, mini-series or TV
//! episode are skipped. The `imdb_list` and `imdb_watchlist` presets read `rss.imdb.com`, which IMDb
//! closed; a saved list may still have one, but it is never fetched.
use super::*;
use crate::import_lists::model::ListItem;
use roxmltree::{Document, Node};

const MAX_DEPTH: usize = 24;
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
        description: "Titles from an RSS or Atom feed; release-style titles are parsed to a name and year.",
        domains: &[MediaDomain::Tv, MediaDomain::Movies],
        default_interval_minutes: TV_MINIMUM_MINUTES,
        min_interval_minutes: TV_MINIMUM_MINUTES,
        fields: fields,
        discontinued: None,
    }
}
fn fields() -> Vec<Field> {
    vec![
        field(
            "preset",
            "Preset",
            FieldKind::Select,
            "custom reads the feed URL. IMDb closed the feeds that the other presets read.",
        )
        .options(PRESETS)
        .discontinued_options(&["imdb_list", "imdb_watchlist"])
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

// Skip the declaration without resolving external resources or defining custom entities.
fn doctype_len(input: &str) -> Option<usize> {
    let mut rest = input.strip_prefix("<!DOCTYPE")?;
    if !rest.starts_with(char::is_whitespace)
        || !rest
            .trim_start()
            .starts_with(|c: char| c.is_alphabetic() || matches!(c, '_' | ':'))
    {
        return None;
    }
    let mut subset = false;
    while let Some(i) = rest.find(['\'', '"', '[', ']', '<', '>']) {
        rest = &rest[i..];
        let ch = rest.as_bytes()[0];
        rest = &rest[1..];
        match ch {
            b'\'' | b'"' => rest = rest.split_once(char::from(ch))?.1,
            b'[' if !subset => subset = true,
            b']' if subset => subset = false,
            b'<' if subset && rest.starts_with("!--") => rest = rest.split_once("-->")?.1,
            b'<' | b'>' if subset => {}
            b'>' => return Some(input.len() - rest.len()),
            _ => return None,
        }
    }
    None
}

fn feed_xml(input: &str) -> Result<std::borrow::Cow<'_, str>, FetchError> {
    use std::borrow::Cow;
    use std::fmt::Write;

    if input.len() > MAX_BODY_BYTES {
        return Err(FetchError::InvalidResponse);
    }
    let mut output = String::new();
    let mut copied = 0;
    let mut pos = 0;
    let mut prolog = true;
    while let Some(offset) = input[pos..].find(['<', '&']) {
        let start = pos + offset;
        let rest = &input[start..];
        let end = if rest.starts_with("<!--") {
            Some("-->")
        } else if rest.starts_with("<?") {
            Some("?>")
        } else if rest.starts_with("<![CDATA[") {
            Some("]]>")
        } else {
            None
        };
        if let Some(end) = end {
            pos = start + rest.find(end).ok_or(FetchError::InvalidResponse)? + end.len();
            continue;
        }
        if prolog && rest.starts_with("<!DOCTYPE") {
            pos = start + doctype_len(rest).ok_or(FetchError::InvalidResponse)?;
            output.push_str(&input[copied..start]);
            copied = pos;
            prolog = false;
            continue;
        }
        pos = start + 1;
        if rest.starts_with('<') {
            prolog = false;
            continue;
        }
        // Only convert named HTML references. XML escapes and invalid references
        // stay with the XML parser; numeric escapes cannot introduce markup.
        let name = &rest[1..];
        let len = name.bytes().take_while(u8::is_ascii_alphanumeric).count();
        if !name[len..].starts_with(';')
            || matches!(&name[..len], "amp" | "lt" | "gt" | "quot" | "apos")
        {
            continue;
        }
        if let Ok(index) = html_escape::NAMED_ENTITIES
            .binary_search_by_key(&&name.as_bytes()[..len], |&(key, _)| key)
        {
            output.push_str(&input[copied..start]);
            for ch in html_escape::NAMED_ENTITIES[index].1.chars() {
                write!(output, "&#{};", ch as u32).unwrap();
            }
            pos = start + len + 2;
            copied = pos;
        }
    }
    if copied == 0 {
        return Ok(Cow::Borrowed(input));
    }
    output.push_str(&input[copied..]);
    Ok(Cow::Owned(output))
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

/// Enforce `MAX_DEPTH` iteratively before `roxmltree`, whose element parser recurses per nested tag
/// and overflows a 2 MiB debug thread stack on deeply nested feeds.
fn check_xml_depth(input: &str) -> Result<(), FetchError> {
    let bytes = input.as_bytes();
    let mut i = 0;
    let mut depth = 0usize;
    while let Some(offset) = input[i..].find('<') {
        i += offset;
        let rest = &input[i..];
        if let Some(after) = rest.strip_prefix("<!--") {
            let end = after.find("-->").ok_or(FetchError::InvalidResponse)?;
            i += 4 + end + 3;
        } else if let Some(after) = rest.strip_prefix("<![CDATA[") {
            let end = after.find("]]>").ok_or(FetchError::InvalidResponse)?;
            i += 9 + end + 3;
        } else if let Some(after) = rest.strip_prefix("<?") {
            let end = after.find("?>").ok_or(FetchError::InvalidResponse)?;
            i += 2 + end + 2;
        } else if rest.starts_with("<!") {
            // Valid prolog DOCTYPEs were stripped by `feed_xml`; `allow_dtd: false` refuses the rest.
            return Err(FetchError::InvalidResponse);
        } else if let Some(after) = rest.strip_prefix("</") {
            let end = after.find('>').ok_or(FetchError::InvalidResponse)?;
            depth = depth.checked_sub(1).ok_or(FetchError::InvalidResponse)?;
            i += 2 + end + 1;
        } else {
            let mut j = i + 1;
            let mut quote = None;
            let close = loop {
                if j >= bytes.len() {
                    return Err(FetchError::InvalidResponse);
                }
                let b = bytes[j];
                if let Some(q) = quote {
                    if b == q {
                        quote = None;
                    }
                } else if b == b'"' || b == b'\'' {
                    quote = Some(b);
                } else if b == b'<' {
                    return Err(FetchError::InvalidResponse);
                } else if b == b'>' {
                    break j;
                }
                j += 1;
            };
            let self_closing = close > i + 1 && bytes[close - 1] == b'/';
            let next_depth = depth + 1;
            if next_depth > MAX_DEPTH {
                return Err(FetchError::InvalidResponse);
            }
            if !self_closing {
                depth = next_depth;
            }
            i = close + 1;
        }
    }
    Ok(())
}

fn document(input: &str) -> Result<Document<'_>, FetchError> {
    check_xml_depth(input)?;
    let options = roxmltree::ParsingOptions {
        allow_dtd: false,
        nodes_limit: 200_000,
        ..roxmltree::ParsingOptions::default()
    };
    let doc =
        Document::parse_with_options(input, options).map_err(|_| FetchError::InvalidResponse)?;
    if doc
        .descendants()
        .filter(Node::is_element)
        .any(|node| node.ancestors().nth(MAX_DEPTH + 1).is_some())
    {
        return Err(FetchError::InvalidResponse);
    }
    Ok(doc)
}

pub fn parse(media: MediaDomain, input: &str) -> Fetched {
    let xml = feed_xml(input)?;
    let doc = document(&xml)?;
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
            ..Default::default()
        });
    }
    finish(media, items)
}

pub async fn fetch(transport: &Transport, list: &ListRuntime) -> Fetched {
    let body = get(transport, list.need_text("url")?.to_owned(), &[]).await?;
    let text = std::str::from_utf8(&body).map_err(|_| FetchError::InvalidResponse)?;
    parse(list.media, text)
}

/// Unlike ordinary RSS, the URL itself is a bearer capability. Keep it sealed.
pub fn plex_watchlist() -> Implementation {
    Implementation {
        name: "plex_rss",
        label: "Plex Watchlist RSS",
        description: "A private Plex RSS feed with explicit provider identifiers. TV entries without a TVDB ID use TMDb or IMDb to find it.",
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
        discontinued: None,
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
    let xml = feed_xml(input)?;
    let doc = document(&xml)?;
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
        // Both references keep only the items whose category matches the list's domain;
        // a mixed watchlist feed must not fail the fetch or cross domains.
        let expected = if media == MediaDomain::Tv {
            "show"
        } else {
            "movie"
        };
        if child_text(entry, "category").as_deref() != Some(expected) {
            continue;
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
            ..Default::default()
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quoted_tag_end_does_not_change_feed_depth() {
        let siblings = r#"<a value=">" />"#.repeat(MAX_DEPTH);
        let nested = r#"<a value="/>">"#.repeat(MAX_DEPTH);
        assert!(check_xml_depth(&format!("<rss>{siblings}</rss>")).is_ok());
        assert!(
            check_xml_depth(&format!("<rss>{nested}{}</rss>", "</a>".repeat(MAX_DEPTH))).is_err()
        );
    }

    #[test]
    fn cdata_html_does_not_add_xml_depth() {
        let mut feed = String::from("<rss><channel>");
        for i in 0..32 {
            feed.push_str(&format!(
                "<item><title>Film {i}</title><description><![CDATA[<br>tt10000{i:02}]]></description></item>"
            ));
        }
        feed.push_str("</channel></rss>");
        let items = parse(MediaDomain::Movies, &feed).unwrap();
        assert_eq!(items.len(), 32);
        assert_eq!(items[31].imdb_id.as_deref(), Some("tt1000031"));
    }

    #[test]
    fn html_entities_preserve_xml_escaping_and_cdata() {
        let feed =
            "<rss><item><title>One&nbsp;&amp; Two &copy; <![CDATA[&copy;]]></title></item></rss>";
        let items = parse(MediaDomain::Movies, feed).unwrap();
        assert_eq!(items[0].title, "One & Two © &copy;");
    }

    #[test]
    fn ignores_doctype_without_expanding_custom_entities() {
        let feed = "<!DOCTYPE rss [<!ENTITY label 'not a title'>]><rss><item><title>Film</title></item></rss>";
        assert_eq!(parse(MediaDomain::Movies, feed).unwrap()[0].title, "Film");
        assert!(parse(MediaDomain::Movies, &feed.replace("Film", "&label;")).is_err());
    }

    #[test]
    fn malformed_feed_is_still_rejected() {
        for feed in [
            "<rss><item><title>One&nbsp;Two</item></rss>",
            "<rss><item><title>One & Two</title></item></rss>",
            "<rss><!DOCTYPE rss></rss>",
            "<!DOCTYPE rss<rss/>",
        ] {
            assert!(matches!(
                parse(MediaDomain::Movies, feed),
                Err(FetchError::InvalidResponse)
            ));
        }
    }

    #[test]
    fn nesting_depth_limit_is_enforced_iteratively() {
        // Exact depth 24 (<rss> + 21 <a> + <item> + <title>/<leaf/>), with quoted `>` in attributes.
        let ok = format!(
            "<?xml version=\"1.0\"?><!-- <a><b><c> --><rss attr=\"1>2/3\">{}{}{}</rss>",
            "<a>".repeat(MAX_DEPTH - 3),
            "<item><title>Film</title><leaf a='>'/></item>",
            "</a>".repeat(MAX_DEPTH - 3),
        );
        assert_eq!(parse(MediaDomain::Movies, &ok).unwrap()[0].title, "Film");
        // Depth 25 (including self-closing leaf) and deep nesting must fail without stack overflow.
        let leaf_too_deep = format!(
            "<rss>{}<leaf/>{}</rss>",
            "<a>".repeat(MAX_DEPTH - 1),
            "</a>".repeat(MAX_DEPTH - 1),
        );
        assert!(matches!(
            parse(MediaDomain::Movies, &leaf_too_deep),
            Err(FetchError::InvalidResponse)
        ));
        for extra in [MAX_DEPTH, 200, 2000] {
            let deep = format!("<rss>{}{}</rss>", "<a>".repeat(extra), "</a>".repeat(extra));
            assert!(matches!(
                parse(MediaDomain::Movies, &deep),
                Err(FetchError::InvalidResponse)
            ));
        }
    }
}
