//! TV release numbering grammar helpers (standard, multi-season, partial-season,
//! split-episode, word-based season/complete packs, and TV parser dispatch).
use super::tv_daily_anime::{
    scan_daily, scan_dash_absolute, scan_dashless_absolute, scan_ep_prefix,
};
use super::{DownloadedNumbering, Numbering, number, quality, version_suffix};

pub(super) const MAX_RELEASE_EPISODES: usize = 32;
pub(super) const MAX_MULTI_SEASONS: usize = 64;
pub(super) const MAX_ABSOLUTE_RANGE: usize = 100;

pub(super) struct TvMatch {
    pub(super) boundary: usize,
    pub(super) identity_end: usize,
    pub(super) numbering: Numbering,
}

pub(super) struct DownloadedTvMatch {
    pub(super) boundary: usize,
    pub(super) end: usize,
    pub(super) compatible: Option<Numbering>,
    pub(super) complete: DownloadedNumbering,
}

fn season_number(value: &str) -> Option<i64> {
    number(value).filter(|n| (0..=999).contains(n))
}

fn split_episode_span(span: &str) -> Option<(i64, String)> {
    let last = span.as_bytes().last().copied()?;
    if !(b'a'..=b'd').contains(&last) {
        return None;
    }
    let digits = &span[..span.len() - 1];
    let episode = number(digits)?;
    Some((episode, (last as char).to_string()))
}

pub(super) fn numbering_token(value: &str) -> Option<Numbering> {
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
    if let Some((episode, part)) = split_episode_span(span) {
        return Some(Numbering::SplitEpisode {
            season,
            episode,
            part,
        });
    }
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

/// Parses single-token multi-season spans such as `S01-S05`, `S01-05`, or `S01+S02+S03`.
pub(super) fn multi_season_token(value: &str) -> Option<Vec<i64>> {
    let (value, _) = version_suffix(value);
    let tail = value.strip_prefix('s')?;
    if tail.contains('e') {
        return None;
    }
    if let Some((first, second)) = tail.split_once('-') {
        let start = season_number(first)?;
        let end = season_number(second.strip_prefix('s').unwrap_or(second))?;
        if end <= start || end - start >= MAX_MULTI_SEASONS as i64 {
            return None;
        }
        return Some((start..=end).collect());
    }
    if tail.contains('+') {
        let mut seasons = Vec::new();
        for part in value.split('+') {
            let s = season_number(part.strip_prefix('s')?)?;
            seasons.push(s);
        }
        if seasons.len() < 2
            || seasons.len() > MAX_MULTI_SEASONS
            || seasons.windows(2).any(|p| p[0] >= p[1])
        {
            return None;
        }
        return Some(seasons);
    }
    None
}

/// Detects malformed `SxxEyy...` or `Sxx-Syy` tokens so fallbacks cannot misread them.
fn looks_like_malformed_season_ep(token: &str) -> bool {
    let (value, _) = version_suffix(token);
    let Some(tail) = value.strip_prefix('s') else {
        return false;
    };
    if let Some((s, e)) = tail.split_once('e') {
        return !s.is_empty()
            && s.bytes().all(|b| b.is_ascii_digit())
            && e.as_bytes().first().is_some_and(u8::is_ascii_digit);
    }
    if let Some((first, second)) = tail.split_once('-') {
        let second_digits = second.strip_prefix('s').unwrap_or(second);
        return !first.is_empty()
            && first.bytes().all(|b| b.is_ascii_digit())
            && !second_digits.is_empty()
            && second_digits.bytes().all(|b| b.is_ascii_digit());
    }
    false
}

pub(super) fn is_tv_numbering_token(token: &str) -> bool {
    numbering_token(token).is_some() || multi_season_token(token).is_some()
}

pub(super) fn is_episode_token(token: &str) -> bool {
    token.starts_with('e') && token.as_bytes().get(1).is_some_and(u8::is_ascii_digit)
}

/// Parses partial season suffixes such as `Part.1`, `Part1`, `Pt.2`, `- Part 1`.
/// Distinguishes an absent suffix (`Ok(None)`) from an explicit out-of-range numeric part (`Err`).
pub(super) fn partial_season_part(rest: &[String]) -> Result<Option<(i64, usize)>, &'static str> {
    let offset = usize::from(rest.first().is_some_and(|s| s == "-"));
    let Some(word) = rest.get(offset) else {
        return Ok(None);
    };
    let Some(tail) = word
        .strip_prefix("part")
        .or_else(|| word.strip_prefix("pt"))
    else {
        return Ok(None);
    };
    if !tail.is_empty() {
        let (digits, _) = version_suffix(tail);
        if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) {
            let part = number(digits)
                .filter(|p| (1..=999).contains(p))
                .ok_or("unsupported_numbering")?;
            return Ok(Some((part, offset + 1)));
        }
        return Ok(None);
    }
    let Some(next) = rest.get(offset + 1) else {
        return Ok(None);
    };
    let (digits, _) = version_suffix(next);
    if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) {
        let part = number(digits)
            .filter(|p| (1..=999).contains(p))
            .ok_or("unsupported_numbering")?;
        return Ok(Some((part, offset + 2)));
    }
    Ok(None)
}

/// Episodes written apart from their season: `S01 E07`, `S01.E07.E08`, `S01 - E07`, `S01 E01a`.
fn separated_episodes(
    season: &str,
    rest: &[String],
) -> Result<Option<(Numbering, usize)>, &'static str> {
    let start = usize::from(rest.first().is_some_and(|s| s == "-"));
    if !rest.get(start).is_some_and(|s| is_episode_token(s)) {
        return Ok(None);
    }
    let mut joined = format!("{season}{}", rest[start]);
    let mut found = numbering_token(&joined).ok_or("unsupported_numbering")?;
    let mut width = start + 1;
    if matches!(found, Numbering::SplitEpisode { .. }) {
        return Ok(Some((found, width)));
    }
    while let Some(next) = rest.get(width).filter(|s| is_episode_token(s)) {
        joined.push_str(next);
        // A later word such as `E3` in an episode title does not continue the list.
        let Some(longer) = numbering_token(&joined) else {
            break;
        };
        if matches!(longer, Numbering::SplitEpisode { .. }) {
            break;
        }
        found = longer;
        width += 1;
    }
    Ok(Some((found, width)))
}

pub(super) fn strip_pack_prefix(lower: &[String], mut boundary: usize) -> usize {
    if boundary > 2 && lower[boundary - 2] == "complete" && lower[boundary - 1] == "series" {
        boundary -= 2;
        if boundary > 1 && lower[boundary - 1] == "the" {
            boundary -= 1;
        }
        if boundary > 1 && lower[boundary - 1] == "-" {
            boundary -= 1;
        }
    } else if boundary > 1 && lower[boundary - 1] == "complete" {
        boundary -= 1;
        if boundary > 1 && lower[boundary - 1] == "the" {
            boundary -= 1;
        }
    }
    boundary
}

pub(super) fn separated_multi_season(
    start: i64,
    rest: &[String],
) -> Result<Option<(Vec<i64>, usize)>, &'static str> {
    let Some(sep) = rest.first().map(String::as_str) else {
        return Ok(None);
    };
    if !matches!(sep, "-" | "to" | "thru") {
        return Ok(None);
    }
    let Some(second) = rest.get(1) else {
        return Ok(None);
    };
    let end = match numbering_token(second) {
        Some(Numbering::Season { season }) => Some(season),
        _ if matches!(sep, "to" | "thru") => season_number(second),
        _ => None,
    };
    let Some(end) = end else {
        return Ok(None);
    };
    if end <= start || end - start >= MAX_MULTI_SEASONS as i64 {
        return Err("unsupported_numbering");
    }
    Ok(Some(((start..=end).collect(), 2)))
}

fn scan_explicit_season_episode(lower: &[String]) -> Result<Option<TvMatch>, &'static str> {
    let mut found: Option<TvMatch> = None;
    let mut i = 0;
    while i < lower.len() {
        let token = &lower[i];
        if let Some(seasons) = multi_season_token(token) {
            if found.is_some() {
                return Err("ambiguous_numbering");
            }
            found = Some(TvMatch {
                boundary: strip_pack_prefix(lower, i),
                identity_end: i + 1,
                numbering: Numbering::MultiSeason {
                    seasons,
                    is_multi_season: true,
                },
            });
            i += 1;
            continue;
        }
        if let Some(mut n) = numbering_token(token) {
            if found.is_some() {
                return Err("ambiguous_numbering");
            }
            let mut boundary = i;
            let mut end = i + 1;
            if let Numbering::Season { season: start } = n {
                let rest = &lower[i + 1..];
                if let Some((seasons, width)) = separated_multi_season(start, rest)? {
                    n = Numbering::MultiSeason {
                        seasons,
                        is_multi_season: true,
                    };
                    end = i + 1 + width;
                    boundary = strip_pack_prefix(lower, boundary);
                } else if let Some((part, width)) = partial_season_part(rest)? {
                    n = Numbering::PartialSeason {
                        season: start,
                        part,
                    };
                    end = i + 1 + width;
                } else if let Some((episodes, width)) = separated_episodes(token, rest)? {
                    n = episodes;
                    end = i + 1 + width;
                } else {
                    boundary = strip_pack_prefix(lower, boundary);
                }
            }
            found = Some(TvMatch {
                boundary,
                identity_end: end,
                numbering: n,
            });
            i = end;
            continue;
        }
        if looks_like_malformed_season_ep(token) {
            return Err("unsupported_numbering");
        }
        i += 1;
    }
    Ok(found)
}

fn scan_word_season_range(lower: &[String], i: usize) -> Result<Option<TvMatch>, &'static str> {
    if let Some(next) = lower.get(i + 1)
        && let Some((first, second)) = next.split_once('-')
        && let (Some(start), Some(end)) = (
            season_number(first),
            season_number(second.strip_prefix('s').unwrap_or(second)),
        )
    {
        if end <= start || end - start >= MAX_MULTI_SEASONS as i64 {
            return Err("unsupported_numbering");
        }
        return Ok(Some(TvMatch {
            boundary: strip_pack_prefix(lower, i),
            identity_end: i + 2,
            numbering: Numbering::MultiSeason {
                seasons: (start..=end).collect(),
                is_multi_season: true,
            },
        }));
    }
    let Some(season) = lower.get(i + 1).and_then(|s| season_number(s)) else {
        return Ok(None);
    };
    let tail = &lower[i + 2..];
    if let Some(sep) = tail.first().map(String::as_str)
        && matches!(sep, "-" | "to" | "thru")
    {
        // A bare number after singular `Season N -` (`[Sub] Show Season 2 - 05 [1080p]`) is
        // an anime episode number, not a season range; require explicit season-range context
        // (plural `Seasons`, `to`/`thru`, repeated `Season`, or `S`-prefixed endpoint).
        let (end_opt, consumed) = if tail.get(1).is_some_and(|s| s == "season") {
            (tail.get(2).and_then(|s| season_number(s)), 3)
        } else if sep != "-"
            || lower[i] == "seasons"
            || tail.get(1).is_some_and(|s| s.starts_with('s'))
        {
            (
                tail.get(1)
                    .and_then(|s| season_number(s.strip_prefix('s').unwrap_or(s))),
                2,
            )
        } else {
            (None, 0)
        };
        if let Some(end) = end_opt {
            if end <= season || end - season >= MAX_MULTI_SEASONS as i64 {
                return Err("unsupported_numbering");
            }
            return Ok(Some(TvMatch {
                boundary: strip_pack_prefix(lower, i),
                identity_end: i + 2 + consumed,
                numbering: Numbering::MultiSeason {
                    seasons: (season..=end).collect(),
                    is_multi_season: true,
                },
            }));
        }
    }
    Ok(None)
}

pub(super) fn scan_word_season_or_complete(
    tokens: &[&str],
    lower: &[String],
) -> Result<Option<TvMatch>, &'static str> {
    if let Some(i) = lower
        .iter()
        .position(|s| matches!(s.as_str(), "season" | "seasons"))
    {
        if let Some(range) = scan_word_season_range(lower, i)? {
            return Ok(Some(range));
        }
        if lower[i] == "season"
            && let Some(season) = tokens.get(i + 1).and_then(|s| season_number(s))
        {
            let tail = &lower[i + 2..];
            if tail.first().is_some_and(|s| s == "episode") {
                let raw = tail.get(1).ok_or("unsupported_numbering")?;
                let (ep_base, _) = version_suffix(raw);
                if let Some((episode, part)) = split_episode_span(ep_base) {
                    return Ok(Some(TvMatch {
                        boundary: i,
                        identity_end: i + 4,
                        numbering: Numbering::SplitEpisode {
                            season,
                            episode,
                            part,
                        },
                    }));
                }
                if let Some((first, last)) = ep_base.split_once('-')
                    && let (Some(a), Some(b)) = (number(first), number(last))
                    && b > a
                    && b - a < MAX_RELEASE_EPISODES as i64
                {
                    return Ok(Some(TvMatch {
                        boundary: i,
                        identity_end: i + 4,
                        numbering: Numbering::Episodes {
                            season,
                            episodes: (a..=b).collect(),
                        },
                    }));
                }
                let episode = number(ep_base).ok_or("unsupported_numbering")?;
                return Ok(Some(TvMatch {
                    boundary: i,
                    identity_end: i + 4,
                    numbering: Numbering::Episodes {
                        season,
                        episodes: vec![episode],
                    },
                }));
            }
            if let Some((part, width)) = partial_season_part(tail)? {
                return Ok(Some(TvMatch {
                    boundary: i,
                    identity_end: i + 2 + width,
                    numbering: Numbering::PartialSeason { season, part },
                }));
            }
            let followed_by_dash_episode = tail.first().is_some_and(|s| s == "-")
                && tail
                    .get(1)
                    .is_some_and(|s| s.as_bytes().first().is_some_and(u8::is_ascii_digit));
            if !followed_by_dash_episode
                && (tail.is_empty()
                    || tail
                        .first()
                        .is_some_and(|s| s == "complete" || quality::is_technical(s))
                    || tail.iter().any(|s| quality::is_technical(s)))
            {
                return Ok(Some(TvMatch {
                    boundary: strip_pack_prefix(lower, i),
                    identity_end: i + 2,
                    numbering: Numbering::Season { season },
                }));
            }
        }
    }
    for i in 1..lower.len().saturating_sub(1) {
        if lower[i] == "complete" && lower[i + 1] == "series" {
            let mut boundary = i;
            if boundary > 1 && lower[boundary - 1] == "the" {
                boundary -= 1;
            }
            if boundary > 1 && lower[boundary - 1] == "-" {
                boundary -= 1;
            }
            return Ok(Some(TvMatch {
                boundary,
                identity_end: i + 2,
                numbering: Numbering::MultiSeason {
                    seasons: Vec::new(),
                    is_multi_season: true,
                },
            }));
        }
    }
    Ok(None)
}

pub(super) fn parse_tv_numbering(
    value: &str,
    tokens: &[&str],
    lower: &[String],
    has_leading_group: bool,
) -> Result<TvMatch, &'static str> {
    if let Some(found) = scan_explicit_season_episode(lower)? {
        return Ok(found);
    }
    let technical = lower
        .iter()
        .position(|s| quality::is_technical(s))
        .unwrap_or(tokens.len());
    let (daily, saw_invalid_date) = scan_daily(value, tokens, lower, technical)?;
    if let Some(found) = daily {
        return Ok(found);
    }
    if let Some(found) = scan_word_season_or_complete(tokens, lower)? {
        return Ok(found);
    }
    if let Some(found) = scan_ep_prefix(value, tokens, lower, technical)? {
        return Ok(found);
    }
    if !saw_invalid_date {
        if let Some(found) = scan_dash_absolute(value, tokens, lower)? {
            return Ok(found);
        }
        if let Some(found) =
            scan_dashless_absolute(value, tokens, lower, technical, has_leading_group)
        {
            return Ok(found);
        }
    }
    Err("unsupported_numbering")
}
