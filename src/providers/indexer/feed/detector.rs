//! Auto-detection of generic torrent RSS feed conventions (`TorrentRssSettingsDetector`),
//! custom size-element lookup (`SizeElementName`), and `<description>` seeder/peer parsing
//! (`ParseSeedersInDescription`).
use super::{
    DUBLIN_CORE, EZRSS, FEED_MAX_ITEMS, IndexerError, NYAA, Result, attributes, byte_size, child,
    description_size, field_text, first_text, scalar, valid_text, xml,
};
use crate::providers::valid_size_element_name;
use roxmltree::Node;

/// Parser settings for a generic Torrent RSS feed, configured or auto-detected.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TorrentRssParserSettings {
    /// Custom or detected XML element local name carrying the torrent size.
    pub size_element_name: Option<String>,
    /// Parse seeder/leecher/peer counts from `<description>` when absent from XML elements.
    pub parse_seeders_in_description: bool,
    /// Parse release size from `<description>` when absent from XML elements and enclosures.
    pub parse_size_in_description: bool,
}

/// Seeder/leecher/peer counts extracted from an RSS `<description>` body.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct DescriptionPeers {
    pub seeders: Option<u32>,
    pub leechers: Option<u32>,
    pub peers: Option<u32>,
}

/// Inspects an RSS 2.0 feed document to detect custom size elements and description-embedded
/// seeder/size conventions without modifying any stored configuration.
pub struct TorrentRssSettingsDetector;

impl TorrentRssSettingsDetector {
    pub fn detect(
        input: &str,
        configured: &TorrentRssParserSettings,
    ) -> Result<TorrentRssParserSettings> {
        let doc = xml(input.strip_prefix('\u{feff}').unwrap_or(input))?;
        let root = doc.root_element();
        if root.tag_name().name() != "rss" || root.tag_name().namespace().is_some() {
            return Err(IndexerError::InvalidResponse);
        }
        let channel = child(root, "channel")?.ok_or(IndexerError::InvalidResponse)?;
        let mut detected = configured.clone();
        let mut saw_missing_structured_description_seeders = false;
        let mut saw_missing_structured_description_size = false;

        for (index, item) in channel
            .children()
            .filter(|n| n.has_tag_name("item"))
            .enumerate()
        {
            if index >= FEED_MAX_ITEMS {
                return Err(IndexerError::InvalidResponse);
            }
            let item_has_size = has_structured_size(item);
            if !item_has_size
                && detected.size_element_name.is_none()
                && let Some(name) = detect_size_element(item)
            {
                detected.size_element_name = Some(name);
            }
            let item_has_custom_size = detected
                .size_element_name
                .as_deref()
                .and_then(|name| size_element_text(item, name).ok().flatten())
                .and_then(|value| byte_size(&value).ok())
                .is_some_and(|n| n > 0);
            let item_has_seeders = has_structured_seeders(item);
            if (!item_has_seeders || (!item_has_size && !item_has_custom_size))
                && let Ok(Some(desc)) = field_text(item, &[""], "description")
            {
                if !item_has_seeders
                    && !saw_missing_structured_description_seeders
                    && description_seeders(&desc).seeders.is_some()
                {
                    saw_missing_structured_description_seeders = true;
                }
                if !item_has_size
                    && !item_has_custom_size
                    && !saw_missing_structured_description_size
                    && description_size(&desc).is_some()
                {
                    saw_missing_structured_description_size = true;
                }
            }
        }
        if !detected.parse_seeders_in_description && saw_missing_structured_description_seeders {
            detected.parse_seeders_in_description = true;
        }
        if !detected.parse_size_in_description && saw_missing_structured_description_size {
            detected.parse_size_in_description = true;
        }
        Ok(detected)
    }
}

/// Reads an item child element matching `element_name` (case-insensitive local name, any namespace).
pub(super) fn size_element_text(item: Node<'_, '_>, element_name: &str) -> Result<Option<String>> {
    let mut matches = item
        .children()
        .filter(|n| n.is_element() && n.tag_name().name().eq_ignore_ascii_case(element_name));
    let Some(node) = matches.next() else {
        return Ok(None);
    };
    if matches.next().is_some() || node.children().any(|n| n.is_element()) {
        return Err(IndexerError::InvalidResponse);
    }
    let text = node.children().filter_map(|n| n.text()).collect::<String>();
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if !valid_text(trimmed, 8192) {
        return Err(IndexerError::InvalidResponse);
    }
    Ok(Some(trimmed.to_string()))
}

fn has_structured_size(item: Node<'_, '_>) -> bool {
    if let Ok(attrs) = attributes(item)
        && scalar(&attrs, "size")
            .ok()
            .flatten()
            .and_then(|v| byte_size(v).ok())
            .is_some_and(|n| n > 0)
    {
        return true;
    }
    if first_text(
        item,
        &[
            (&[EZRSS], "contentLength"),
            (&[NYAA], "size"),
            (&[""], "size"),
        ],
    )
    .ok()
    .flatten()
    .and_then(|v| byte_size(&v).ok())
    .is_some_and(|n| n > 0)
    {
        return true;
    }
    item.children().any(|n| {
        n.is_element()
            && n.tag_name().name() == "enclosure"
            && n.tag_name().namespace().is_none()
            && n.attribute("length")
                .and_then(|v| byte_size(v).ok())
                .is_some_and(|len| len > 0)
    })
}

fn has_structured_seeders(item: Node<'_, '_>) -> bool {
    if let Ok(attrs) = attributes(item)
        && scalar(&attrs, "seeders")
            .ok()
            .flatten()
            .and_then(|v| v.trim().parse::<u32>().ok())
            .is_some()
    {
        return true;
    }
    first_text(
        item,
        &[
            (&[EZRSS], "seeds"),
            (&[NYAA], "seeders"),
            (&[""], "seeders"),
        ],
    )
    .ok()
    .flatten()
    .and_then(|v| v.trim().parse::<u32>().ok())
    .is_some()
}

fn is_standard_non_size_element(name_lower: &str) -> bool {
    matches!(
        name_lower,
        "title"
            | "link"
            | "guid"
            | "pubdate"
            | "date"
            | "description"
            | "category"
            | "comments"
            | "enclosure"
            | "author"
            | "source"
            | "seeders"
            | "seeds"
            | "leechers"
            | "peers"
            | "infohash"
            | "magneturi"
            | "attr"
            | "verified"
            | "filename"
            | "grabs"
            | "downloads"
    )
}

fn detect_size_element(item: Node<'_, '_>) -> Option<String> {
    let mut fallback = None;
    for child in item.children().filter(|n| n.is_element()) {
        if child.children().any(|n| n.is_element()) {
            continue;
        }
        let local = child.tag_name().name();
        let ns = child.tag_name().namespace().unwrap_or("");
        if ns == DUBLIN_CORE || !valid_size_element_name(local) {
            continue;
        }
        let lower = local.to_ascii_lowercase();
        if is_standard_non_size_element(&lower) {
            continue;
        }
        let is_standard_already = (ns == EZRSS && lower == "contentlength")
            || (ns == NYAA && lower == "size")
            || (ns.is_empty() && lower == "size");
        if is_standard_already {
            continue;
        }
        let text = child
            .children()
            .filter_map(|n| n.text())
            .collect::<String>();
        let trimmed = text.trim();
        if trimmed.is_empty() || byte_size(trimmed).ok().is_none_or(|n| n == 0) {
            continue;
        }
        if matches!(
            lower.as_str(),
            "contentlength"
                | "size"
                | "filesize"
                | "file_size"
                | "torrentsize"
                | "torrent_size"
                | "length"
                | "bytes"
                | "size_bytes"
        ) {
            return Some(local.to_string());
        }
        if fallback.is_none() && (lower.contains("size") || lower.contains("length")) {
            fallback = Some(local.to_string());
        }
    }
    fallback
}

/// Strips HTML tags (replacing each tag with whitespace) after decoding HTML entities.
fn plain_description(description: &str) -> String {
    let decoded = html_escape::decode_html_entities(description);
    let mut out = String::with_capacity(decoded.len());
    let mut in_tag = false;
    for ch in decoded.chars() {
        match ch {
            '<' => {
                in_tag = true;
                out.push(' ');
            }
            '>' => {
                in_tag = false;
                out.push(' ');
            }
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    out
}

fn scan_count_prefix(s: &str) -> (Option<u32>, usize) {
    let bytes = s.as_bytes();
    let mut i = 0;
    let mut has_digit = false;
    let mut value: Option<u32> = Some(0);
    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_digit() {
            has_digit = true;
            value = value.and_then(|acc| {
                acc.checked_mul(10)
                    .and_then(|v| v.checked_add(u32::from(b - b'0')))
            });
            i += 1;
        } else if b == b','
            && has_digit
            && i + 3 < bytes.len()
            && bytes[i + 1..i + 4].iter().all(u8::is_ascii_digit)
        {
            i += 1;
        } else {
            break;
        }
    }
    if !has_digit
        || s[i..]
            .chars()
            .next()
            .is_some_and(|c| c.is_alphanumeric() || c == '_')
    {
        return (None, i);
    }
    (value, i)
}

fn parse_count_prefix(s: &str) -> Option<(u32, usize)> {
    let (value, consumed) = scan_count_prefix(s);
    value.map(|n| (n, consumed))
}

fn skip_sep(s: &str, require_punct: bool) -> Option<&str> {
    let mut rest = s.trim_start();
    let mut saw_punct = false;
    if let Some(after) = rest.strip_prefix(':').or_else(|| rest.strip_prefix('=')) {
        saw_punct = true;
        rest = after.trim_start();
    }
    if require_punct && !saw_punct {
        return None;
    }
    Some(rest)
}

fn word_boundary_before(text: &str, pos: usize) -> bool {
    text[..pos]
        .chars()
        .next_back()
        .is_none_or(|c| !c.is_alphanumeric() && c != '_')
}

fn word_boundary_after(text: &str, end: usize) -> bool {
    text[end..]
        .chars()
        .next()
        .is_none_or(|c| !c.is_alphanumeric() && c != '_')
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PeerMetric {
    Seeders,
    Leechers,
    Peers,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct LabelMeta {
    metric: PeerMetric,
    allow_unpunctuated_after: bool,
    allow_before: bool,
    punct_after: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DescToken {
    Count(u32),
    Label(LabelMeta),
    Other,
}

fn classify_label(word: &str) -> Option<(PeerMetric, bool, bool)> {
    match word {
        "seeders" | "seeder" | "seeds" => Some((PeerMetric::Seeders, true, true)),
        "seeding" => Some((PeerMetric::Seeders, true, false)),
        "seed" | "s" => Some((PeerMetric::Seeders, false, false)),
        "leechers" | "leecher" | "leech" => Some((PeerMetric::Leechers, true, true)),
        "leeching" => Some((PeerMetric::Leechers, true, false)),
        "l" => Some((PeerMetric::Leechers, false, false)),
        "peers" => Some((PeerMetric::Peers, true, true)),
        "peer" => Some((PeerMetric::Peers, false, true)),
        "p" => Some((PeerMetric::Peers, false, false)),
        _ => None,
    }
}

fn tokenize_description(lower: &str) -> Vec<DescToken> {
    let mut tokens = Vec::new();
    let mut chars = lower.char_indices().peekable();
    while let Some(&(start, ch)) = chars.peek() {
        if ch.is_whitespace() {
            chars.next();
            continue;
        }
        if ch.is_ascii_digit() {
            let (value, consumed) = scan_count_prefix(&lower[start..]);
            let end = start + consumed;
            while chars.peek().is_some_and(|&(idx, _)| idx < end) {
                chars.next();
            }
            if let Some(n) = value {
                tokens.push(DescToken::Count(n));
            } else {
                while chars
                    .peek()
                    .is_some_and(|&(_, c)| c.is_alphanumeric() || c == '_')
                {
                    chars.next();
                }
                tokens.push(DescToken::Other);
            }
            continue;
        }
        if ch.is_alphanumeric() || ch == '_' {
            let mut end = start;
            while let Some(&(idx, c)) = chars.peek() {
                if c.is_alphanumeric() || c == '_' {
                    end = idx + c.len_utf8();
                    chars.next();
                } else {
                    break;
                }
            }
            let word = &lower[start..end];
            if let Some((metric, allow_unpunctuated_after, allow_before)) = classify_label(word) {
                let mut punct_after = false;
                let mut look = chars.clone();
                while look.peek().is_some_and(|&(_, c)| c.is_whitespace()) {
                    look.next();
                }
                if look.peek().is_some_and(|&(_, c)| c == ':' || c == '=') {
                    punct_after = true;
                    look.next();
                    chars = look;
                }
                tokens.push(DescToken::Label(LabelMeta {
                    metric,
                    allow_unpunctuated_after,
                    allow_before,
                    punct_after,
                }));
            } else {
                tokens.push(DescToken::Other);
            }
            continue;
        }
        chars.next();
        tokens.push(DescToken::Other);
    }
    tokens
}

fn parse_token_metrics(lower: &str) -> (Option<u32>, Option<u32>, Option<u32>) {
    let tokens = tokenize_description(lower);
    let mut used = vec![false; tokens.len()];
    let mut seeders = None;
    let mut leechers = None;
    let mut peers = None;
    let mut record = |metric: PeerMetric, n: u32| match metric {
        PeerMetric::Seeders => {
            seeders.get_or_insert(n);
        }
        PeerMetric::Leechers => {
            leechers.get_or_insert(n);
        }
        PeerMetric::Peers => {
            peers.get_or_insert(n);
        }
    };

    // Pass 1: explicit punctuated `Label: Count` or `Label=Count` always binds forward.
    for i in 0..tokens.len().saturating_sub(1) {
        if !used[i]
            && !used[i + 1]
            && let (DescToken::Label(meta), DescToken::Count(n)) = (tokens[i], tokens[i + 1])
            && meta.punct_after
        {
            record(meta.metric, n);
            used[i] = true;
            used[i + 1] = true;
        }
    }

    // Pass 2: left-to-right non-overlapping pairing disambiguates `100 seeders 4 leechers`
    // from `Seeders 42 Leechers 5` without stealing another metric's count.
    let mut i = 0;
    while i + 1 < tokens.len() {
        if used[i] || used[i + 1] {
            i += 1;
            continue;
        }
        match (tokens[i], tokens[i + 1]) {
            (DescToken::Count(n), DescToken::Label(meta)) if meta.allow_before => {
                record(meta.metric, n);
                used[i] = true;
                used[i + 1] = true;
                i += 2;
            }
            (DescToken::Label(meta), DescToken::Count(n)) if meta.allow_unpunctuated_after => {
                record(meta.metric, n);
                used[i] = true;
                used[i + 1] = true;
                i += 2;
            }
            _ => i += 1,
        }
    }

    (seeders, leechers, peers)
}

fn find_sl_pair(lower: &str) -> Option<(u32, u32)> {
    let mut offset = 0;
    while let Some(rel) = lower[offset..].find("s/l") {
        let start = offset + rel;
        let end = start + 3;
        offset = end;
        if !word_boundary_before(lower, start) || !word_boundary_after(lower, end) {
            continue;
        }
        let Some(rest) = skip_sep(&lower[end..], false) else {
            continue;
        };
        let Some((seeders, consumed)) = parse_count_prefix(rest) else {
            continue;
        };
        let after = rest[consumed..].trim_start();
        let Some(after_slash) = after.strip_prefix('/') else {
            continue;
        };
        if let Some((leechers, _)) = parse_count_prefix(after_slash.trim_start()) {
            return Some((seeders, leechers));
        }
    }
    None
}

/// Extracts optional seeder, leecher, and peer counts from a human-readable RSS description.
pub(super) fn description_seeders(description: &str) -> DescriptionPeers {
    let plain = plain_description(description);
    let lower = plain.to_ascii_lowercase();
    let sl = find_sl_pair(&lower);
    let (tok_seeders, tok_leechers, peers_raw) = parse_token_metrics(&lower);
    let seeders = sl.map(|(s, _)| s).or(tok_seeders);
    let leechers_raw = sl.map(|(_, l)| l).or(tok_leechers);
    let peers = peers_raw.or_else(|| {
        seeders
            .zip(leechers_raw)
            .and_then(|(s, l)| s.checked_add(l))
    });
    let leechers = leechers_raw.or_else(|| peers.zip(seeders).and_then(|(p, s)| p.checked_sub(s)));
    DescriptionPeers {
        seeders,
        leechers,
        peers,
    }
}
