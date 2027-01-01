//! Independently implemented token grammar. Unrecognized numbering never becomes a guess.
use super::quality;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ts_rs::TS)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Numbering {
    Episodes { season: i64, episodes: Vec<i64> },
    Season { season: i64 },
    Daily { date: String },
    Absolute { episode: i64 },
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ts_rs::TS)]
pub struct ParsedRelease {
    pub title: String,
    pub year: Option<i64>,
    pub numbering: Option<Numbering>,
    pub quality_name: Option<String>,
    pub edition: Option<String>,
    #[serde(default, deserialize_with = "revision_field")]
    pub revision: Option<crate::media_files::FileRevision>,
    #[serde(default)]
    pub revision_marker: bool,
    #[serde(default)]
    pub technical_start: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub video_codec: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub audio_codec: Option<String>,
    #[serde(default)]
    pub languages: Vec<String>,
}
fn revision_field<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<Option<crate::media_files::FileRevision>, D::Error> {
    let value = serde_json::Value::deserialize(d)?;
    if value.is_null() || matches!(value.as_u64(), Some(1 | 2)) {
        // Historical numeric facts cannot distinguish PROPER from REPACK or REAL.
        return Ok(None);
    }
    let revision: crate::media_files::FileRevision =
        serde_json::from_value(value).map_err(serde::de::Error::custom)?;
    revision.validate().map_err(serde::de::Error::custom)?;
    Ok(Some(revision))
}
fn version_suffix(token: &str) -> (&str, Option<&str>) {
    match token.rsplit_once('v') {
        Some((base, version))
            if base.bytes().last().is_some_and(|c| c.is_ascii_digit())
                && !version.is_empty()
                && version.bytes().all(|c| c.is_ascii_digit()) =>
        {
            (base, Some(version))
        }
        _ => (token, None),
    }
}
fn revision_tokens(
    tokens: &[String],
    attached: Option<&str>,
    tv: bool,
) -> Result<(crate::media_files::FileRevision, bool), &'static str> {
    let mut value = crate::media_files::FileRevision {
        version: 1,
        real: 0,
        is_repack: false,
    };
    let mut marker = false;
    let mut version_specified = attached.is_some();
    let revision_number = |s: &str, minimum: i64| {
        s.parse::<i64>()
            .ok()
            .filter(|v| (minimum..=i64::from(i32::MAX)).contains(v))
            .ok_or("invalid_revision")
    };
    if let Some(version) = attached {
        value.version = revision_number(version, 0)?;
        marker = true;
    }
    for token in tokens {
        if token == "-" {
            break;
        }
        // Preserve recognized source compounds, then stop at the group suffix.
        // Dotted words inside that suffix cannot become technical revision facts.
        let source_compound = ["web-dl", "blu-ray"]
            .into_iter()
            .find(|source| token.as_str() == *source || token.starts_with(&format!("{source}-")));
        let (token, group_follows) = if let Some(source) = source_compound {
            (source, token.len() > source.len())
        } else {
            token
                .split_once('-')
                .map_or((token.as_str(), false), |(head, _)| (head, true))
        };
        if token == "proper" {
            value.version = value.version.max(2);
            version_specified = true;
            marker = true;
        } else if token == "real" {
            value.real += 1;
            marker = true;
        } else if let Some(n) = token
            .strip_prefix("repack")
            .or_else(|| token.strip_prefix("rerip"))
        {
            if n.is_empty() || n.bytes().all(|c| c.is_ascii_digit()) {
                let number = if n.is_empty() {
                    1
                } else {
                    revision_number(n, 1)?
                };
                value.version = value.version.max(
                    number
                        .checked_add(1)
                        .filter(|v| *v <= i64::from(i32::MAX))
                        .ok_or("invalid_revision")?,
                );
                value.is_repack = true;
                version_specified = true;
                marker = true;
            }
        } else if tv
            && let Some(n) = token
                .strip_prefix('v')
                .filter(|n| !n.is_empty() && n.bytes().all(|c| c.is_ascii_digit()))
        {
            let version = revision_number(n, 0)?;
            // An explicit v0 replaces the implicit baseline, but never a higher marker.
            value.version = if version_specified {
                value.version.max(version)
            } else {
                version
            };
            version_specified = true;
            marker = true;
        }
        if group_follows {
            break;
        }
    }
    value.validate().map_err(|_| "invalid_revision")?;
    Ok((value, marker))
}
pub fn normalize(value: &str) -> String {
    value
        .chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}
fn number(value: &str) -> Option<i64> {
    (!value.is_empty() && value.len() <= 4 && value.bytes().all(|b| b.is_ascii_digit()))
        .then(|| value.parse::<i64>().ok())
        .flatten()
}
const MAX_RELEASE_EPISODES: usize = 32;
fn numbering(value: &str) -> Option<Numbering> {
    let (value, _) = version_suffix(value);
    let (season, span, separator) = if let Some(tail) = value.strip_prefix('s') {
        let Some((season, span)) = tail.split_once('e') else {
            return Some(Numbering::Season {
                season: number(tail)?,
            });
        };
        (number(season)?, span, 'e')
    } else {
        // Width excludes resolution tokens such as 1920x1080.
        let (season, span) = value.split_once('x')?;
        if season.len() > 2 {
            return None;
        }
        (number(season)?, span, 'x')
    };
    let episodes = if let Some((first, last)) = span.split_once('-') {
        let first = number(first)?;
        let last = number(last.strip_prefix(separator).unwrap_or(last))?;
        if last <= first || last - first >= MAX_RELEASE_EPISODES as i64 {
            return None;
        }
        (first..=last).collect()
    } else {
        span.split(separator)
            .map(number)
            .collect::<Option<Vec<_>>>()?
    };
    if episodes.len() > MAX_RELEASE_EPISODES || episodes.windows(2).any(|p| p[0] >= p[1]) {
        return None;
    }
    Some(Numbering::Episodes { season, episodes })
}

fn is_episode_token(token: &str) -> bool {
    token.starts_with('e') && token.as_bytes().get(1).is_some_and(u8::is_ascii_digit)
}
/// `S01.Part.1` holds an unknown share of the season, so it is never a season pack.
fn partial_season(rest: &[String]) -> bool {
    let numbered = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    rest.first().is_some_and(|word| {
        word.strip_prefix("part").is_some_and(|tail| {
            numbered(tail) || (tail.is_empty() && rest.get(1).is_some_and(|s| numbered(s)))
        })
    })
}
/// Episodes written apart from their season: `S01 E07`, `S01.E07.E08` and `S01 - E07`.
/// Returns the combined numbering and how many of the following tokens it used.
fn separated_episodes(
    season: &str,
    rest: &[String],
) -> Result<Option<(Numbering, usize)>, &'static str> {
    let start = usize::from(rest.first().is_some_and(|s| s == "-"));
    if !rest.get(start).is_some_and(|s| is_episode_token(s)) {
        return Ok(None);
    }
    let mut joined = format!("{season}{}", rest[start]);
    let mut found = numbering(&joined).ok_or("unsupported_numbering")?;
    let mut width = start + 1;
    while let Some(next) = rest.get(width).filter(|s| is_episode_token(s)) {
        joined.push_str(next);
        // A later word such as `E3` in an episode title does not continue the list.
        let Some(longer) = numbering(&joined) else {
            break;
        };
        found = longer;
        width += 1;
    }
    Ok(Some((found, width)))
}

fn daily_date(tokens: &[&str]) -> Option<(String, usize)> {
    let (text, width) = match tokens {
        [day, ..] if day.len() == 10 && day.contains('-') => (day.to_string(), 1),
        [year, month, day, ..] if year.len() == 4 => (format!("{year}-{month}-{day}"), 3),
        _ => return None,
    };
    let date = chrono::NaiveDate::parse_from_str(&text, "%Y-%m-%d").ok()?;
    Some((date.to_string(), width))
}

fn edition_phrase(tokens: &[String], allow_short: bool) -> usize {
    let word = |i: usize| tokens.get(i).map(String::as_str).unwrap_or("");
    let suffix = |i| matches!(word(i), "cut" | "edition" | "version");
    let label = |i| {
        let first = word(i);
        let digits = first.strip_suffix("th").unwrap_or(first);
        if word(i + 1) == "anniversary"
            && (2..=3).contains(&digits.len())
            && digits.bytes().all(|b| b.is_ascii_digit())
        {
            return 2 + usize::from(suffix(i + 2) || word(i + 2) == "remastered");
        }
        match first {
            "director's" | "directors" | "collector's" | "collectors" | "theatrical"
            | "ultimate" | "extended" | "despecialized" => 1 + usize::from(suffix(i + 1)),
            "special" | "rouge" | "final" | "assembly" | "imperial" | "diamond" | "signature"
            | "hunter" | "rekall"
                if suffix(i + 1) =>
            {
                2
            }
            _ => 0,
        }
    };
    match (word(0), word(1), word(2)) {
        ("ultimate" | "limited" | "special", "collector's" | "collectors", "edition")
        | ("special", "extended", "edition")
        | ("criterion", "collection", "edition")
        | ("black", "and", "chrome" | "white") => return 3,
        _ => {}
    }
    match (word(0), word(1)) {
        ("recut", _) => match label(1) {
            0 => 0,
            width => width + 1,
        },
        (
            "director's" | "directors" | "final" | "assembly" | "extended" | "theatrical"
            | "unrated" | "uncut" | "ultimate" | "alternate" | "rogue" | "producer's" | "producers"
            | "rough",
            "cut",
        )
        | (
            "special" | "extended" | "diamond" | "signature" | "collector's" | "collectors"
            | "ultimate" | "anniversary" | "limited" | "deluxe" | "definitive" | "platinum"
            | "remastered" | "restored" | "unrated" | "uncut" | "theatrical" | "alternate"
            | "international" | "superbit" | "imax",
            "edition",
        )
        | (
            "theatrical" | "extended" | "unrated" | "uncut" | "international" | "alternate"
            | "censored" | "uncensored",
            "version",
        )
        | ("criterion", "collection")
        | ("imax", "enhanced")
        | ("fan", "edit")
        | ("open", "matte")
        | ("3d", "hsbs" | "sbs" | "hou" | "ou") => 2,
        (
            "unrated" | "uncut" | "imax" | "restored" | "remastered" | "fanedit" | "redux" | "2in1"
            | "criterion" | "uncensored" | "superbit" | "hybrid" | "openmatte" | "encore" | "3in1"
            | "4in1",
            _,
        ) => 1,
        ("dc", _) if allow_short => 1,
        _ => label(0),
    }
}

/// Resolves scene/release language tokens from the technical section of a release name.
/// Stops at the trailing `-GROUP` boundary and never inspects words before `technical_start`.
pub(crate) fn parse_language_ids(value: &str, technical_start: usize, tv: bool) -> Vec<i32> {
    let media = if tv {
        crate::api::MediaDomain::Tv
    } else {
        crate::api::MediaDomain::Movies
    };
    let tail = value.get(technical_start..).unwrap_or("");
    let mut ids = Vec::new();
    let mut push = |id: Option<i32>| {
        if let Some(id) = id.filter(|v| *v > 0)
            && !ids.contains(&id)
        {
            ids.push(id);
        }
    };
    // 1. Explicit bracketed tags like `[EN]`, `[JA]`, `[PT-BR]`, `[ES-MX]`.
    let mut rest = tail;
    while let Some(open) = rest.find('[') {
        let after = &rest[open + 1..];
        let Some(close) = after.find(']') else { break };
        let inside = after[..close].trim();
        for part in inside.split([',', '/', '+', ' ']).filter(|s| !s.is_empty()) {
            push(crate::languages::iso_language_id(media, part));
            push(crate::languages::language_id(media, part));
            push(scene_language_tag(media, part));
        }
        rest = &after[close + 1..];
    }
    // 2. Technical tokens up to trailing `-GROUP` (preserving hyphenated region tags and sources).
    let raw_tokens: Vec<&str> = tail
        .split(|c: char| c.is_whitespace() || matches!(c, '.' | '_' | '(' | ')' | '[' | ']'))
        .filter(|s| !s.is_empty())
        .collect();
    let lower: Vec<String> = raw_tokens.iter().map(|s| s.to_ascii_lowercase()).collect();
    let mut words: Vec<String> = Vec::new();
    for token in &lower {
        if token == "-" {
            break;
        }
        let region_tag = matches!(
            token.as_str(),
            "pt-br" | "es-mx" | "zh-cn" | "en-us" | "en-gb" | "fr-fr" | "de-de" | "pt-pt"
        );
        let compound = [
            "web-dl", "web-rip", "blu-ray", "br-disk", "raw-hd", "dvd-r", "mpeg-2", "vc-1",
            "dts-hd", "dts-x", "e-ac-3", "ac-3",
        ]
        .into_iter()
        .find(|c| token.as_str() == *c || token.starts_with(&format!("{c}-")));
        if region_tag {
            words.push(token.clone());
        } else if let Some(c) = compound {
            words.push(c.to_owned());
            if token.len() > c.len() {
                break;
            }
        } else if let Some((head, _)) = token.split_once('-') {
            if !head.is_empty() {
                words.push(head.to_owned());
            }
            break;
        } else {
            words.push(token.clone());
        }
    }
    for (i, w) in words.iter().enumerate() {
        let next = words.get(i + 1).map(String::as_str).unwrap_or("");
        match (w.as_str(), next) {
            ("pt", "br") => {
                push(crate::languages::language_id(media, "Portuguese (Brazil)"));
                continue;
            }
            ("es", "mx") => {
                push(crate::languages::language_id(media, "Spanish (Latino)"));
                continue;
            }
            ("zh", "cn") => {
                push(crate::languages::language_id(media, "Chinese"));
                continue;
            }
            ("en", "us" | "gb") => {
                push(crate::languages::language_id(media, "English"));
                continue;
            }
            _ => {}
        }
        if w.contains('-') {
            push(crate::languages::iso_language_id(media, w));
            continue;
        }
        if let Some(id) = scene_language_tag(media, w) {
            push(Some(id));
            continue;
        }
        if w.len() > 2 {
            push(
                crate::languages::language_id(media, w)
                    .or_else(|| crate::languages::iso_language_id(media, w)),
            );
        }
    }
    ids
}

fn scene_language_tag(media: crate::api::MediaDomain, token: &str) -> Option<i32> {
    let lower = token.to_ascii_lowercase();
    let name = match lower.as_str() {
        "vostfr" | "truefrench" | "subfrench" | "vff" | "vfq" | "vf2" | "vfi" => "French",
        "latino" | "lat" => "Spanish (Latino)",
        "espanol" | "castellano" => "Spanish",
        "ptbr" | "dublado" | "nacional" => "Portuguese (Brazil)",
        "deutsch" => "German",
        "jap" => "Japanese",
        "mandarin" | "cantonese" | "chs" | "cht" => "Chinese",
        "pldub" | "lektor" => "Polish",
        _ => return None,
    };
    crate::languages::language_id(media, name)
}

/// Human-readable canonical language labels recognized from a release title.
pub(crate) fn parse_language_names(value: &str, technical_start: usize, tv: bool) -> Vec<String> {
    let media = if tv {
        crate::api::MediaDomain::Tv
    } else {
        crate::api::MediaDomain::Movies
    };
    let choices = crate::languages::language_choices(media);
    parse_language_ids(value, technical_start, tv)
        .into_iter()
        .filter_map(|id| {
            choices
                .iter()
                .find(|(choice_id, _)| *choice_id == id)
                .map(|(_, label)| (*label).to_owned())
        })
        .collect()
}

fn tokenize(value: &str) -> Vec<&str> {
    value
        .split(|c: char| c.is_whitespace() || matches!(c, '.' | '_' | '(' | ')' | '[' | ']'))
        .filter(|s| !s.is_empty())
        .collect()
}

/// Splits a leading `[Group]` tag from a television name. A movie title can itself be
/// bracketed, so callers never use this for movies.
fn leading_group(value: &str) -> Option<(&str, &str)> {
    let trimmed = value.trim_start();
    let (rest, close) = match trimmed.chars().next()? {
        '[' => (&trimmed[1..], ']'),
        '【' => (&trimmed['【'.len_utf8()..], '】'),
        _ => return None,
    };
    let (group, rest) = rest.split_once(close)?;
    let named = group.chars().any(char::is_alphanumeric) && !group.contains(['[', '【']);
    // The remainder must still start with a title, not with another tag or the numbering.
    let first = tokenize(rest).into_iter().find(|s| *s != "-")?;
    let titled = !rest.trim_start().starts_with(['[', '【'])
        && scan_coordinate(first).is_ok_and(|found| found.is_none());
    (named && titled).then_some((group.trim(), rest))
}
fn title_tokens(value: &str, tv: bool) -> Vec<&str> {
    tokenize(match leading_group(value) {
        Some((_, rest)) if tv => rest,
        _ => value,
    })
}
/// Prefer a compound group after a technical token, then the last suffix or leading tag.
pub(crate) fn release_group(value: &str, tv: bool) -> Option<&str> {
    let valid = |group: &str| {
        !group.is_empty()
            && group.len() <= 64
            && group.bytes().any(|c| c.is_ascii_alphabetic())
            && group.split(['.', '-']).all(|part| {
                !part.is_empty()
                    && part.bytes().all(|c| c.is_ascii_alphanumeric())
                    && !matches!(part.to_ascii_lowercase().as_str(), "dl" | "ray")
                    && !quality::is_technical(&part.to_ascii_lowercase())
            })
    };
    for (index, _) in value
        .match_indices('-')
        .filter(|(i, _)| value.len() - i <= 65)
    {
        let group = &value[index + 1..];
        let before = value[..index]
            .rsplit(['.', ' ', '_'])
            .next()
            .unwrap_or_default();
        if quality::is_technical(&before.to_ascii_lowercase()) && valid(group) {
            return Some(group);
        }
    }
    value
        .rsplit_once('-')
        .map(|(_, s)| s)
        .filter(|s| valid(s))
        .or_else(|| {
            leading_group(value)
                .filter(|(group, _)| tv && group.len() <= 64)
                .map(|(group, _)| group)
        })
}
#[test]
fn compound_scene_groups_keep_their_separators() {
    for tv in [true, false] {
        assert_eq!(
            release_group("Harbor.WEB-DL.x265-D-Z0N3", tv),
            Some("D-Z0N3")
        );
        assert_eq!(
            release_group("Harbor.1080p.BluRay-YTS.MX", tv),
            Some("YTS.MX")
        );
        assert_eq!(release_group("Harbor.WEB-DL-GRP", tv), Some("GRP"));
        assert_eq!(release_group("Harbor.Blu-Ray.1080p", tv), None);
    }
}
/// The CRC-32 that fansub names carry as their last bracketed tag, e.g. `[ABCD1234]`.
pub(crate) fn release_hash(value: &str) -> Option<&str> {
    let (head, _) = value.rsplit_once(']')?;
    let (_, tag) = head.rsplit_once('[')?;
    (tag.len() == 8 && tag.bytes().all(|b| b.is_ascii_hexdigit())).then_some(tag)
}

/// Consider only complete edition phrases. Each cut leaves at least one title token.
fn movie_title_ends(lower: &[String], year: usize) -> impl Iterator<Item = usize> + '_ {
    std::iter::successors(Some(year), |&end| {
        // Longest phrase: Recut 25th Anniversary Edition.
        (end.saturating_sub(4).max(1)..end)
            .find(|&start| edition_phrase(&lower[start..end], false) == end - start)
    })
}

fn movie_edition(
    tokens: &[&str],
    lower: &[String],
    title_end: usize,
    year: usize,
) -> Option<String> {
    let mut words = tokens[title_end..year].to_vec();
    let mut cursor = year + 1;
    while cursor < lower.len() {
        let width = edition_phrase(&lower[cursor..], true);
        if width == 0 {
            if !words.is_empty() {
                break;
            }
            cursor += 1;
        } else {
            words.extend_from_slice(&tokens[cursor..cursor + width]);
            cursor += width;
        }
    }
    match words.as_slice() {
        [word] if word.eq_ignore_ascii_case("extended") => Some("Extended".into()),
        [word] if word.eq_ignore_ascii_case("unrated") => Some("Unrated".into()),
        [] => None,
        _ => Some(words.join(" ")),
    }
}

/// The public parse is a lexical guess. A library may own a longer identity,
/// e.g. "The Final Cut", or "The Final Cut" followed by another edition tag.
/// Rank only complete pre-year phrases, never words following the year.
pub(super) struct TitleChoices {
    choices: Vec<(String, String, Option<String>)>,
}
impl TitleChoices {
    pub(super) fn new(value: &str, parsed: Option<&ParsedRelease>) -> Self {
        let title = parsed.map_or(value, |p| p.title.as_str());
        let mut choices = vec![(
            normalize(title),
            title.to_owned(),
            parsed.and_then(|p| p.edition.clone()),
        )];
        if let Some(p) = parsed.filter(|p| p.year.is_some() && p.edition.is_some()) {
            let tokens = tokenize(value);
            let lower: Vec<_> = tokens.iter().map(|s| s.to_ascii_lowercase()).collect();
            // The parser already selected the year. Begin after its stripped
            // title so numeric titles, including repeated years, stay intact.
            let base = title.split_whitespace().count();
            if let Some(year) = (base..tokens.len()).find(|&i| number(tokens[i]) == p.year) {
                let mut ends = movie_title_ends(&lower, year)
                    .take_while(|&i| i > base)
                    .collect::<Vec<_>>();
                while let Some(end) = ends.pop() {
                    let text = tokens[..end].join(" ");
                    choices.push((
                        normalize(&text),
                        text,
                        movie_edition(&tokens, &lower, end, year),
                    ));
                }
            }
        }
        Self { choices }
    }
    pub(super) fn rank(&self, name: &str) -> Option<usize> {
        let key = normalize(name);
        self.choices
            .iter()
            .rposition(|(candidate, _, _)| *candidate == key)
    }
    pub(super) fn full_rank(&self) -> usize {
        self.choices.len() - 1
    }
    pub(super) fn apply(&self, rank: usize, parsed: &mut ParsedRelease) {
        let (_, title, edition) = &self.choices[rank];
        parsed.title.clone_from(title);
        parsed.edition.clone_from(edition);
    }
}

pub fn parse(value: &str, tv: bool) -> Result<ParsedRelease, &'static str> {
    if value.is_empty() || value.len() > 1024 || value.chars().any(char::is_control) {
        return Err("invalid_release_title");
    }
    let tokens = title_tokens(value, tv);
    let lower: Vec<String> = tokens.iter().map(|s| s.to_ascii_lowercase()).collect();
    let mut boundary = tokens.len();
    let mut parsed_numbering = None;
    let mut identity_end = None;
    let mut year = None;
    if tv {
        for (i, token) in lower.iter().enumerate() {
            if let Some(mut n) = numbering(token) {
                if parsed_numbering.is_some() {
                    return Err("ambiguous_numbering");
                }
                boundary = i;
                if matches!(n, Numbering::Season { .. }) {
                    let rest = &lower[i + 1..];
                    if partial_season(rest) {
                        return Err("unsupported_numbering");
                    }
                    if let Some((episodes, width)) = separated_episodes(token, rest)? {
                        n = episodes;
                        identity_end = Some(i + 1 + width);
                    }
                }
                parsed_numbering = Some(n);
            }
        }
        if parsed_numbering.is_none() {
            for i in 1..tokens.len() {
                if let Some((date, width)) = daily_date(&tokens[i..]) {
                    if parsed_numbering.is_some() {
                        return Err("ambiguous_numbering");
                    }
                    boundary = i;
                    identity_end = Some(i + width);
                    parsed_numbering = Some(Numbering::Daily { date });
                }
            }
        }
        if parsed_numbering.is_none()
            && let Some(i) = lower.iter().position(|s| s == "season")
            && let Some(season) = tokens.get(i + 1).and_then(|s| number(s))
        {
            let tail = &lower[i + 2..];
            boundary = i;
            if tail.first().is_some_and(|s| s == "episode") {
                let episode = tail
                    .get(1)
                    .and_then(|s| number(s))
                    .ok_or("unsupported_numbering")?;
                parsed_numbering = Some(Numbering::Episodes {
                    season,
                    episodes: vec![episode],
                });
                identity_end = Some(i + 4);
            } else if !partial_season(tail)
                && (tail.is_empty()
                    || tail
                        .first()
                        .is_some_and(|s| s == "complete" || quality::is_technical(s))
                    || tail.iter().any(|s| quality::is_technical(s)))
            {
                if i > 1 && lower[i - 1] == "complete" {
                    boundary = i - 1;
                }
                parsed_numbering = Some(Numbering::Season { season });
                identity_end = Some(i + 2);
            }
        }
        if parsed_numbering.is_none()
            && let Some((i, episode)) = lower.windows(2).enumerate().find_map(|(i, pair)| {
                (pair[0] == "-")
                    .then(|| number(version_suffix(&pair[1]).0))
                    .flatten()
                    .map(|episode| (i, episode))
            })
        {
            boundary = i;
            parsed_numbering = Some(Numbering::Absolute { episode });
        }
        if parsed_numbering.is_none() {
            return Err("unsupported_numbering");
        }
    } else {
        if lower.iter().any(|s| numbering(s).is_some()) {
            return Err("wrong_media_numbering");
        }
        // The rightmost year before technical metadata handles numeric movie titles.
        let technical = lower
            .iter()
            .position(|s| quality::is_technical(s))
            .unwrap_or(tokens.len());
        for (i, token) in tokens.iter().enumerate().take(technical).skip(1) {
            if let Some(y) = number(token).filter(|y| (1870..=2199).contains(y)) {
                year = Some(y);
                boundary = i;
            }
        }
        if year.is_none() {
            return Err("missing_movie_year");
        }
    }
    finish_parse(
        value,
        tv,
        tokens,
        lower,
        boundary,
        parsed_numbering,
        year,
        identity_end,
        false,
    )
}
fn finish_parse(
    value: &str,
    tv: bool,
    tokens: Vec<&str>,
    lower: Vec<String>,
    boundary: usize,
    parsed_numbering: Option<Numbering>,
    year: Option<i64>,
    end: Option<usize>,
    allow_missing_title: bool,
) -> Result<ParsedRelease, &'static str> {
    if boundary == 0 && !allow_missing_title {
        return Err("missing_release_title");
    }
    let (title_end, edition) = if !tv && year.is_some() {
        let end = movie_title_ends(&lower, boundary)
            .last()
            .unwrap_or(boundary);
        (end, movie_edition(&tokens, &lower, end, boundary))
    } else {
        (boundary, None)
    };
    let title = tokens[..title_end].join(" ");
    let identity_tokens =
        end.map(|end| end - boundary)
            .unwrap_or_else(|| match &parsed_numbering {
                Some(Numbering::Daily { .. }) => 3,
                Some(Numbering::Absolute { .. }) => 2,
                _ => 1,
            });
    let quality_name = quality::name(&lower, boundary + identity_tokens, tv)?;
    let technical_start = Some(
        tokens
            .get(boundary + identity_tokens)
            .map_or(value.len(), |token| {
                token.as_ptr() as usize - value.as_ptr() as usize
            }),
    );
    let attached = if tv {
        lower
            .get((boundary + identity_tokens).saturating_sub(1))
            .and_then(|token| version_suffix(token).1)
    } else {
        None
    };
    for (index, token) in tokens.iter().enumerate().skip(boundary + identity_tokens) {
        let start = token.as_ptr() as usize - value.as_ptr() as usize;
        let end = start + token.len();
        if value.as_bytes().get(start.wrapping_sub(1)) == Some(&b'[')
            && value.as_bytes().get(end) == Some(&b']')
            && revision_tokens(&lower[index..index + 1], None, tv)?.1
        {
            // A bracketed revision-like group and a bracketed revision marker are
            // indistinguishable in this bounded grammar. Never assert either fact.
            return Err("ambiguous_revision_marker");
        }
    }
    let (revision, revision_marker) =
        revision_tokens(&lower[boundary + identity_tokens..], attached, tv)?;
    let tail = &lower[(boundary + identity_tokens).min(lower.len())..];
    let video_codec = quality::parse_video_codec(tail);
    let audio_codec = quality::parse_audio_codec(tail);
    let languages = parse_language_names(value, technical_start.unwrap_or(value.len()), tv);
    Ok(ParsedRelease {
        technical_start,
        title,
        year,
        numbering: parsed_numbering,
        quality_name,
        edition,
        revision: Some(revision),
        revision_marker,
        video_codec,
        audio_codec,
        languages,
    })
}

/// Complete downloaded-file numbering. Release search/rescan keep their existing
/// public grammar; this internal representation cannot be mistaken for one anchor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum DownloadedNumbering {
    Episodes { season: i64, episodes: Vec<i64> },
    Daily { dates: Vec<String> },
    Absolute { episodes: Vec<i64> },
    Season { season: i64 },
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ParsedFile {
    pub parsed: ParsedRelease,
    pub numbering: Option<DownloadedNumbering>,
}
pub(crate) const MAX_DOWNLOADED_MEMBERS: usize = 20_000;
fn scan_number(s: &str) -> Result<i64, &'static str> {
    if s.is_empty() || s.len() > 10 || !s.bytes().all(|b| b.is_ascii_digit()) {
        return Err("invalid_numbering");
    }
    s.parse::<i64>()
        .ok()
        .filter(|n| *n <= i64::from(i32::MAX))
        .ok_or("invalid_numbering")
}
/// `-` is an inclusive range, `+` and repeated E/x are explicit list boundaries.
fn scan_numbers(raw: &str) -> Result<Vec<i64>, &'static str> {
    let mut values = std::collections::BTreeSet::new();
    let raw = raw.to_ascii_lowercase();
    let (raw, _) = version_suffix(&raw);
    let bytes = raw.as_bytes();
    let mut cursor = 0;
    let mut previous = None;
    let mut range = false;
    while cursor < bytes.len() {
        let start = cursor;
        while cursor < bytes.len() && bytes[cursor].is_ascii_digit() {
            cursor += 1;
        }
        if start == cursor {
            return Err("invalid_numbering");
        }
        let current = scan_number(&raw[start..cursor])?;
        if range {
            let first = previous.ok_or("invalid_numbering")?;
            if current < first || current - first >= MAX_DOWNLOADED_MEMBERS as i64 {
                return Err("numbering_limit");
            }
            for number in first..=current {
                values.insert(number);
            }
        } else {
            values.insert(current);
        }
        if values.len() > MAX_DOWNLOADED_MEMBERS {
            return Err("numbering_limit");
        }
        previous = Some(current);
        if cursor == bytes.len() {
            break;
        }
        range = match bytes[cursor] {
            b'-' => true,
            b'+' | b'e' | b'x' => false,
            _ => return Err("invalid_numbering"),
        };
        cursor += 1;
        if cursor < bytes.len() && matches!(bytes[cursor], b'e' | b'x') {
            cursor += 1;
        }
        if cursor == bytes.len() {
            return Err("invalid_numbering");
        }
    }
    if values.is_empty() {
        return Err("invalid_numbering");
    }
    Ok(values.into_iter().collect())
}
fn scan_coordinate(raw: &str) -> Result<Option<(i64, Option<Vec<i64>>)>, &'static str> {
    let lower = raw.to_ascii_lowercase();
    let (raw, _) = version_suffix(&lower);
    if let Some(rest) = raw
        .strip_prefix('s')
        .filter(|s| s.as_bytes().first().is_some_and(u8::is_ascii_digit))
    {
        if let Some((season, episodes)) = rest.split_once('e') {
            return Ok(Some((scan_number(season)?, Some(scan_numbers(episodes)?))));
        }
        return Ok(Some((scan_number(rest)?, None)));
    }
    if let Some((season, episodes)) = raw
        .split_once('x')
        // Width excludes picture dimensions such as 1920x1080.
        .filter(|(s, _)| (1..=2).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit()))
    {
        return Ok(Some((scan_number(season)?, Some(scan_numbers(episodes)?))));
    }
    Ok(None)
}
/// Reuses the release parser's technical fact parser without prepending an invented
/// owner title. Missing filename identity remains explicit for folder/receipt matching.
pub(crate) fn parse_downloaded(value: &str, tv: bool) -> Result<ParsedFile, &'static str> {
    if value.is_empty() || value.len() > 1024 || value.chars().any(char::is_control) {
        return Err("invalid_release_title");
    }
    let tokens = title_tokens(value, tv);
    let lower = tokens
        .iter()
        .map(|s| s.to_ascii_lowercase())
        .collect::<Vec<_>>();
    if !tv {
        // Preserve ordinary movie parsing; downloaded folder/receipt identity can
        // supply an absent year/title, but never overwrite a contradictory one.
        if let Ok(parsed) = parse(value, false) {
            return Ok(ParsedFile {
                parsed,
                numbering: None,
            });
        }
        for token in &lower {
            if scan_coordinate(token)?.is_some() {
                return Err("wrong_media_numbering");
            }
        }
        let technical = lower
            .iter()
            .position(|s| quality::is_technical(s))
            .unwrap_or(tokens.len());
        let year = (0..technical).rev().find_map(|i| {
            scan_number(tokens[i])
                .ok()
                .filter(|y| (1870..=2199).contains(y))
                .map(|y| (i, y))
        });
        let boundary = year.map_or(technical, |(i, _)| i);
        let end = year.map_or(technical, |(i, _)| i + 1);
        let parsed = finish_parse(
            value,
            false,
            tokens,
            lower,
            boundary,
            None,
            year.map(|(_, y)| y),
            Some(end),
            true,
        )?;
        return Ok(ParsedFile {
            parsed,
            numbering: None,
        });
    }
    let mut boundary = None;
    let mut end = 0;
    let mut season = None;
    let mut episodes = std::collections::BTreeSet::new();
    let mut pack = false;
    for (i, token) in lower.iter().enumerate() {
        if let Some((s, numbers)) = scan_coordinate(token)? {
            if season.is_some_and(|old| old != s) {
                return Err("cross_season_numbering");
            }
            season = Some(s);
            boundary.get_or_insert(i);
            end = i + 1;
            if let Some(numbers) = numbers {
                episodes.extend(numbers);
            } else {
                pack = true;
            }
        } else if season.is_some()
            && is_episode_token(token)
            && (i == end || (pack && i == end + 1 && lower[end] == "-"))
        {
            episodes.extend(scan_numbers(&token[1..])?);
            // The season was written apart from this episode, so it was not a pack.
            pack = false;
            end = i + 1;
        }
        if episodes.len() > MAX_DOWNLOADED_MEMBERS {
            return Err("numbering_limit");
        }
    }
    if let Some(s) = season {
        if pack && !episodes.is_empty() {
            return Err("ambiguous_numbering");
        }
        let complete = if pack {
            DownloadedNumbering::Season { season: s }
        } else {
            DownloadedNumbering::Episodes {
                season: s,
                episodes: episodes.iter().copied().collect(),
            }
        };
        let compatible = if pack {
            Numbering::Season { season: s }
        } else {
            Numbering::Episodes {
                season: s,
                episodes: episodes.into_iter().collect(),
            }
        };
        let parsed = finish_parse(
            value,
            true,
            tokens,
            lower,
            boundary.unwrap(),
            Some(compatible),
            None,
            Some(end),
            true,
        )?;
        return Ok(ParsedFile {
            parsed,
            numbering: Some(complete),
        });
    }
    let mut dates = std::collections::BTreeSet::new();
    let mut i = 0;
    while i < tokens.len() {
        if let Some((date, consumed)) = daily_date(&tokens[i..]) {
            boundary.get_or_insert(i);
            end = i + consumed;
            dates.insert(date);
            i += consumed;
        } else {
            i += 1;
        }
    }
    if !dates.is_empty() {
        let compatible = if dates.len() == 1 {
            Some(Numbering::Daily {
                date: dates.first().unwrap().clone(),
            })
        } else {
            None
        };
        let parsed = finish_parse(
            value,
            true,
            tokens,
            lower,
            boundary.unwrap(),
            compatible,
            None,
            Some(end),
            true,
        )?;
        return Ok(ParsedFile {
            parsed,
            numbering: Some(DownloadedNumbering::Daily {
                dates: dates.into_iter().collect(),
            }),
        });
    }
    // Absolute syntax explicitly separates the title and numeric span with ` - `;
    // a number-only filename is also identifiable using a trusted folder/receipt.
    let numbered = |s: &&str| s.as_bytes().first().is_some_and(u8::is_ascii_digit);
    let dash = tokens
        .windows(2)
        .position(|pair| pair[0] == "-" && numbered(&pair[1]))
        .or_else(|| tokens.iter().position(|s| *s == "-"));
    let start = if let Some(i) = dash { i + 1 } else { 0 };
    if let Some(raw) = lower
        .get(start)
        .filter(|s| s.as_bytes().first().is_some_and(u8::is_ascii_digit) && !s.ends_with('p'))
    {
        let numbers = scan_numbers(raw)?;
        let compatible = if numbers.len() == 1 {
            Some(Numbering::Absolute {
                episode: numbers[0],
            })
        } else {
            None
        };
        let title_end = if start > 0 { start - 1 } else { 0 };
        let parsed = finish_parse(
            value,
            true,
            tokens,
            lower,
            title_end,
            compatible,
            None,
            Some(start + 1),
            true,
        )?;
        return Ok(ParsedFile {
            parsed,
            numbering: Some(DownloadedNumbering::Absolute { episodes: numbers }),
        });
    }
    // A folder may carry identity or technical facts without numbering. Keep that
    // absence explicit; the complete-file resolver must obtain a real member set.
    let boundary = lower
        .iter()
        .position(|s| quality::is_technical(s))
        .unwrap_or(tokens.len());
    let parsed = finish_parse(
        value,
        true,
        tokens,
        lower,
        boundary,
        None,
        None,
        Some(boundary),
        true,
    )?;
    Ok(ParsedFile {
        parsed,
        numbering: None,
    })
}

/// Whether a folder name identifies one release: a title plus numbering or a year. A category
/// or container folder (`tv`, `complete`, `Season 1`) does not.
pub(crate) fn names_release(folder: &str, tv: bool) -> bool {
    parse_downloaded(folder, tv).is_ok_and(|p| {
        !p.parsed.title.is_empty() && (p.numbering.is_some() || p.parsed.year.is_some())
    })
}
/// Whether a folder without numbering or a year still describes the file in it: it adds a quality or
/// a revision, and names the same title. The title keeps categories (`Movies 1080p`) out.
pub(crate) fn adds_release_facts(folder: &str, file_title: Option<&str>, tv: bool) -> bool {
    parse_downloaded(folder, tv).is_ok_and(|p| {
        let title = normalize(&p.parsed.title);
        !title.is_empty()
            && (p.parsed.quality_name.is_some() || p.parsed.revision_marker)
            && file_title.is_none_or(|file| normalize(file) == title)
    })
}
/// Whether two folder names carry the same, non-empty title.
pub(crate) fn same_title(a: &str, b: &str, tv: bool) -> bool {
    let title = |name| parse_downloaded(name, tv).map(|p| normalize(&p.parsed.title));
    matches!((title(a), title(b)), (Ok(a), Ok(b)) if !a.is_empty() && a == b)
}
/// Whether a folder name carries no release fact at all, only words. A name that cannot be
/// parsed is not plain: it stays an observation the evaluator must refuse.
pub(crate) fn plain_folder(folder: &str, tv: bool) -> bool {
    parse_downloaded(folder, tv).is_ok_and(|p| {
        p.numbering.is_none()
            && p.parsed.year.is_none()
            && p.parsed.quality_name.is_none()
            && !p.parsed.revision_marker
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn container_folders_are_not_release_identities() {
        for (name, tv) in [
            ("Harbor.S01E05.720p.HDTV.x264-GRP", true),
            ("Harbor.S01.1080p.WEB-DL", true),
            ("Harbor.2020.1080p.WEB-DL", false),
            ("Harbor (2020)", false),
        ] {
            assert!(names_release(name, tv), "{name}");
            assert!(!plain_folder(name, tv), "{name}");
        }
        for name in ["downloads", "complete", "tv", "Season 1", "Subs", "xtra"] {
            for tv in [true, false] {
                assert!(!names_release(name, tv), "{name} tv={tv}");
            }
        }
        for name in ["downloads", "complete", "Harbor"] {
            for tv in [true, false] {
                assert!(plain_folder(name, tv), "{name} tv={tv}");
            }
        }
        // An explicit revision is a release fact: dropping it would import a PROPER as version 1.
        for name in ["Harbor.1080p.PROPER", "Harbor.1080p.REPACK"] {
            for tv in [true, false] {
                assert!(!plain_folder(name, tv), "{name} tv={tv}");
            }
        }
        // Quality alone is a release fact, although it names no title.
        assert!(!plain_folder("1080p.WEB-DL", false));
        assert!(!names_release("1080p.WEB-DL", false));
    }
    #[test]
    fn separated_episode_tokens_are_not_a_season_pack() {
        for (name, episodes) in [
            ("Harbor S01 E07 720p HDTV x264-GRP", vec![7]),
            ("Harbor.S01.E07.720p.HDTV.x264-GRP", vec![7]),
            ("Harbor_S01_E07_720p_HDTV_x264-GRP", vec![7]),
            ("Harbor - S01 - E07 - Pilot", vec![7]),
            ("Harbor.S01.E01E02.720p.HDTV", vec![1, 2]),
            ("Harbor.S01.E01-E03.720p.HDTV", vec![1, 2, 3]),
            ("Harbor.S01.E01.E02.720p.HDTV", vec![1, 2]),
            ("Harbor.S01.E05.E3.Special.720p.HDTV", vec![5]),
        ] {
            let parsed = parse(name, true).unwrap();
            assert_eq!(parsed.title.trim_end_matches(" -"), "Harbor", "{name}");
            assert_eq!(
                parsed.numbering,
                Some(Numbering::Episodes {
                    season: 1,
                    episodes: episodes.clone()
                }),
                "{name}"
            );
            if name.contains("E05") {
                continue;
            }
            assert_eq!(
                parse_downloaded(name, true).unwrap().numbering,
                Some(DownloadedNumbering::Episodes {
                    season: 1,
                    episodes
                }),
                "{name}"
            );
        }
        let revised = parse("Harbor S01 E07v2 720p HDTV", true).unwrap();
        assert_eq!(revised.revision.unwrap().version, 2);
        for name in ["Harbor.S01.Part.1.720p.HDTV", "Harbor.S01.Part1.720p.HDTV"] {
            assert_eq!(parse(name, true).unwrap_err(), "unsupported_numbering");
        }
        assert_eq!(
            parse("Harbor.S01.COMPLETE.720p.HDTV", true)
                .unwrap()
                .numbering,
            Some(Numbering::Season { season: 1 })
        );
    }
    #[test]
    fn leading_group_tags_are_not_part_of_the_title() {
        for (name, group, hash) in [
            (
                "[SubsPlease] One Piece - 1150 (1080p) [ABCD1234]",
                "SubsPlease",
                Some("ABCD1234"),
            ),
            (
                "[Judas] One Piece - 1150 [1080p][HEVC x265 10bit][Multi-Subs] (Weekly)",
                "Judas",
                None,
            ),
            (
                "[Erai-raws] One Piece - 1150 [1080p][Multiple Subtitle]",
                "Erai-raws",
                None,
            ),
            ("【Fansub】One Piece - 1150v2 [1080p]", "Fansub", None),
        ] {
            let parsed = parse(name, true).unwrap();
            assert_eq!(parsed.title, "One Piece", "{name}");
            assert_eq!(
                parsed.numbering,
                Some(Numbering::Absolute { episode: 1150 })
            );
            assert_eq!(parsed.quality_name.as_deref(), Some("HDTV-1080p"), "{name}");
            assert_eq!(release_group(name, true), Some(group));
            assert_eq!(release_hash(name), hash);
            let file = parse_downloaded(name, true).unwrap();
            assert_eq!(file.parsed.title, "One Piece", "{name}");
            assert_eq!(
                file.numbering,
                Some(DownloadedNumbering::Absolute {
                    episodes: vec![1150]
                })
            );
        }
        // A suffix group is more specific than a leading site tag.
        assert_eq!(
            release_group("[site.example] Harbor.S01E01.720p.HDTV.x264-GRP", true),
            Some("GRP")
        );
        assert_eq!(release_group("Harbor.S01E01.1080p.WEB-DL", true), None);
        // Bracketed titles keep their words when nothing else can be the title.
        assert_eq!(parse("[Harbor] S01E01 720p", true).unwrap().title, "Harbor");
        assert_eq!(
            parse("[REC].2007.1080p.BluRay.x264-GRP", false)
                .unwrap()
                .title,
            "REC"
        );
        assert_eq!(
            parse("Harbor - Night Shift - 05 [720p]", true)
                .unwrap()
                .numbering,
            Some(Numbering::Absolute { episode: 5 })
        );
    }
    #[test]
    fn revision_facts_and_legacy_decode() {
        for (suffix, version, real, repack) in [
            ("", 1, 0, false),
            ("PROPER", 2, 0, false),
            ("REPACK", 2, 0, true),
            ("RERIP2", 3, 0, true),
            ("REAL.REAL.PROPER", 2, 2, false),
            ("v3", 3, 0, false),
            ("v0", 0, 0, false),
            ("REAL.v0", 0, 1, false),
            ("v0.PROPER", 2, 0, false),
            ("PROPER.v0", 2, 0, false),
            ("v0.REPACK", 2, 0, true),
            ("REPACK.v0", 2, 0, true),
            ("v1.v0", 1, 0, false),
            ("v0.v1", 1, 0, false),
        ] {
            let parsed = parse(
                &format!("Real.Proper.Harbor.S01E02.1080p.WEB-DL.{suffix}"),
                true,
            )
            .unwrap();
            let revision = parsed.revision.as_ref().unwrap();
            assert_eq!(
                (revision.version, revision.real, revision.is_repack),
                (version, real, repack)
            );
            assert_eq!(parsed.revision_marker, !suffix.is_empty());
        }
        let parsed = parse("Harbor - 023v4 1080p WEB-DL-GROUP", true).unwrap();
        assert_eq!(parsed.numbering, Some(Numbering::Absolute { episode: 23 }));
        assert_eq!(parsed.revision.unwrap().version, 4);
        for title in [
            "Harbor - 023v0 1080p WEB-DL-GROUP",
            "Harbor.S01E02v0.1080p.WEB-DL",
        ] {
            let parsed = parse(title, true).unwrap();
            assert_eq!(parsed.revision.unwrap().version, 0);
            assert!(parsed.revision_marker);
        }
        for suffix in ["v2147483648", "REPACK0"] {
            assert_eq!(
                parse(&format!("Harbor.S01E02.1080p.{suffix}"), true).unwrap_err(),
                "invalid_revision"
            );
        }
        assert!(
            !parse("Proper.2020.1080p.WEB-DL-PROPER", false)
                .unwrap()
                .revision_marker
        );
        for suffix in [
            "WEB-DL-GROUP.PROPER",
            "Blu-Ray-REAL.REPACK2",
            "HDTV-TEAM.v3",
        ] {
            assert!(
                !parse(&format!("Harbor.S01E02.1080p.{suffix}"), true)
                    .unwrap()
                    .revision_marker,
                "{suffix}"
            );
        }
        for source in ["WEB-DL", "Blu-Ray"] {
            assert!(
                parse(
                    &format!("Harbor.S01E02.1080p.{source}.PROPER-GROUP.REAL"),
                    true
                )
                .unwrap()
                .revision_marker
            );
            assert_eq!(
                parse(
                    &format!("Harbor.S01E02.1080p.{source}.PROPER-GROUP.REAL"),
                    true
                )
                .unwrap()
                .revision
                .unwrap()
                .real,
                0
            );
        }
        assert!(parse("Harbor.S01E02.REPACK2147483647", true).is_err());
        assert!(
            !parse("[REAL] Harbor.S01E02.1080p.WEB-DL - PROPER", true)
                .unwrap()
                .revision_marker
        );
        assert_eq!(
            parse("Harbor.S01E02.1080p.WEB-DL.[REPACK]", true).unwrap_err(),
            "ambiguous_revision_marker"
        );

        let mut old =
            serde_json::to_value(parse("Harbor.2020.1080p.WEB-DL", false).unwrap()).unwrap();
        old["revision"] = serde_json::json!(2);
        old.as_object_mut().unwrap().remove("revision_marker");
        let decoded: ParsedRelease = serde_json::from_value(old).unwrap();
        assert!(decoded.revision.is_none());
        assert!(!decoded.revision_marker);
    }
    #[test]
    fn iso_daily_and_specials_preserve_technical_suffix() {
        let daily = parse("Harbor.2024-02-29.1080p.HDTV.PROPER", true).unwrap();
        assert_eq!(
            daily.numbering,
            Some(Numbering::Daily {
                date: "2024-02-29".into()
            })
        );
        assert!(daily.revision_marker);
        assert!(parse("Harbor.2023-02-29.1080p.HDTV", true).is_err());
        let special = parse("Harbor.Season.0.Episode.2.720p.WEB-DL", true).unwrap();
        assert_eq!(
            special.numbering,
            Some(Numbering::Episodes {
                season: 0,
                episodes: vec![2]
            })
        );
    }
    #[test]
    fn movie_editions_respect_title_year_and_domain() {
        for (input, title, edition) in [
            (
                "Haven.Directors.Cut.2020.1080p.Bluray",
                "Haven",
                Some("Directors Cut"),
            ),
            (
                "Haven.2020.Extended.Theatrical.Version.IMAX.1080p.Bluray",
                "Haven",
                Some("Extended Theatrical Version IMAX"),
            ),
            (
                "1917.2019.Open.Matte.1080p.WEB-DL",
                "1917",
                Some("Open Matte"),
            ),
            (
                "The.Christmas.Edition.1941.1080p.WEB-DL",
                "The Christmas Edition",
                None,
            ),
            ("Uncut.Gems.2019.1080p.WEB-DL", "Uncut Gems", None),
            (
                "Haven.Ultimate.Edition.2020",
                "Haven",
                Some("Ultimate Edition"),
            ),
            (
                "Haven.2020.25th.Anniversary.Edition",
                "Haven",
                Some("25th Anniversary Edition"),
            ),
            (
                "Haven.100.Anniversary.2020",
                "Haven",
                Some("100 Anniversary"),
            ),
            (
                "Haven.Uncensored.2020.3in1",
                "Haven",
                Some("Uncensored 3in1"),
            ),
            (
                "Haven.2020.Imperial.Edition",
                "Haven",
                Some("Imperial Edition"),
            ),
            ("Haven.2020.4in1", "Haven", Some("4in1")),
            ("The.Imperial.2020.5in1", "The Imperial", None),
            (
                "Haven.25x.Anniversary.Edition.2020",
                "Haven 25x",
                Some("Anniversary Edition"),
            ),
            ("Haven.25x.Anniversary.2020", "Haven 25x Anniversary", None),
            (
                "Haven.Recut.25th.Anniversary.Edition.2020",
                "Haven",
                Some("Recut 25th Anniversary Edition"),
            ),
            ("Haven.2020.UncensoredStory.13in1", "Haven", None),
        ] {
            let parsed = parse(input, false).unwrap();
            assert_eq!(parsed.title, title);
            assert_eq!(parsed.edition.as_deref(), edition);
        }
        assert_eq!(
            parse("Unrated.S01E01.1080p.WEB-DL", true).unwrap().edition,
            None
        );
    }
    #[test]
    fn independent_tv_and_movie_corpora() {
        for name in [
            "Harbor.S01E02.1080p.WEB-DL",
            "Harbor S00E01 720p HDTV",
            "Harbor.S01E02E03.1080p.WEBRip",
            "Harbor S02 1080p Bluray",
            "Harbor.2026.09.24.720p.HDTV",
            "Harbor - 023 1080p WEB-DL",
        ] {
            assert!(parse(name, true).is_ok(), "{name}");
        }
        for name in [
            "Harbor.1982.1080p.Bluray",
            "Harbor (2011) Extended 2160p WEB-DL",
            "1917.2019.1080p.Bluray",
            "2001.A.Space.Voyage.1968.1080p.Bluray",
        ] {
            assert!(parse(name, false).is_ok(), "{name}");
        }
        assert_eq!(
            parse("1917.2019.1080p.Bluray", false).unwrap().title,
            "1917"
        );
        assert_eq!(
            parse("Harbor.S01E02.1080p.WEB-DL", false).unwrap_err(),
            "wrong_media_numbering"
        );
        for name in [
            "Harbor S01E02E01 1080p WEB-DL",
            "Harbor S01E02 S02E04",
            "Harbor 1080p WEB-DL",
        ] {
            assert!(parse(name, true).is_err());
        }
        assert!(parse("Harbor.1080p.WEB-DL", false).is_err());
        let multi = parse("Harbor.S01E02E03.1080p.WEB-DL", true).unwrap();
        assert_eq!(
            multi.numbering,
            Some(Numbering::Episodes {
                season: 1,
                episodes: vec![2, 3]
            })
        );
        assert_eq!(multi.quality_name.as_deref(), Some("WEBDL-1080p"));
        assert_eq!(
            parse("Harbor.2026.09.24.720p.HDTV", true)
                .unwrap()
                .numbering,
            Some(Numbering::Daily {
                date: "2026-09-24".into()
            })
        );
        assert_eq!(
            parse("Harbor - 023 1080p WEB-DL", true).unwrap().numbering,
            Some(Numbering::Absolute { episode: 23 })
        );
        assert_eq!(
            parse("Harbor.S01E02.1080p.720p.WEB-DL", true).unwrap_err(),
            "ambiguous_quality"
        );
    }
}

#[cfg(test)]
mod downloaded_tests {
    use super::*;
    #[test]
    fn downloaded_complete_sets_include_noncanonical_release_forms() {
        for (input, expected) in [
            ("Harbor.S01E01-E03.1080p.WEB-DL", vec![1, 2, 3]),
            ("Harbor.S01E03E01E03.1080p.WEB-DL", vec![1, 3]),
            ("Harbor.S01E01-02+E04.1080p.WEB-DL", vec![1, 2, 4]),
            ("Harbor.1x01-03.1080p.WEB-DL", vec![1, 2, 3]),
            ("Harbor S01E01 - S01E03 1080p WEB-DL", vec![1, 3]),
        ] {
            let p = parse_downloaded(input, true).unwrap();
            assert_eq!(
                p.numbering,
                Some(DownloadedNumbering::Episodes {
                    season: 1,
                    episodes: expected
                }),
                "{input}"
            );
            assert_eq!(p.parsed.title, "Harbor");
            assert_eq!(p.parsed.quality_name.as_deref(), Some("WEBDL-1080p"));
        }
        // Public releases now accept bounded inclusive ranges, never a truncated anchor.
        assert_eq!(
            parse("Harbor.S01E01-E03.1080p.WEB-DL", true)
                .unwrap()
                .numbering,
            Some(Numbering::Episodes {
                season: 1,
                episodes: vec![1, 2, 3]
            })
        );
        for bad in [
            "Harbor.S01E03-01",
            "Harbor.S01E01-E33",
            "Harbor.1920x1080",
            "Harbor.Season.1.Part.2",
            "Harbor.2024-02-29.2024-03-01",
        ] {
            assert!(parse(bad, true).is_err(), "{bad}");
        }
        for input in [
            "Harbor.S01E03-01",
            "Harbor.S01E01-20002",
            "Harbor.S01E01.S02E01",
            "Harbor.S01E01+",
            "Harbor.S01E2147483648",
        ] {
            assert!(parse_downloaded(input, true).is_err(), "{input}");
        }
    }
    #[test]
    fn downloaded_daily_absolute_and_missing_identity_are_explicit() {
        let p = parse_downloaded("Harbor.2026.09.24.2026.09.25.720p.HDTV", true).unwrap();
        assert_eq!(
            p.numbering,
            Some(DownloadedNumbering::Daily {
                dates: vec!["2026-09-24".into(), "2026-09-25".into()]
            })
        );
        assert!(p.parsed.numbering.is_none()); // Never collapse an extended set to one public member.
        let p = parse_downloaded("Harbor - 047-049v0 1080p WEB-DL", true).unwrap();
        assert_eq!(
            p.numbering,
            Some(DownloadedNumbering::Absolute {
                episodes: vec![47, 48, 49]
            })
        );
        assert_eq!(p.parsed.revision.unwrap().version, 0);
        assert!(
            parse_downloaded("S01E01.1080p.WEB-DL", true)
                .unwrap()
                .parsed
                .title
                .is_empty()
        );
        assert!(
            parse_downloaded("Harbor", true)
                .unwrap()
                .numbering
                .is_none()
        );
        assert_eq!(
            parse_downloaded("Harbor.1080p.WEB-DL", false)
                .unwrap()
                .parsed
                .year,
            None
        );
        assert_eq!(
            parse_downloaded("Harbor.S01E01", false).unwrap_err(),
            "wrong_media_numbering"
        );
        assert!(parse_downloaded("Harbor.S01Ebad", false).is_err());
    }
}
