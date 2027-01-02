//! Daily date/part and anime absolute (ranges, dashless, decimals, Ep prefix) TV helpers.
use super::tv::{MAX_ABSOLUTE_RANGE, TvMatch, partial_season_part};
use super::{Numbering, number, quality, version_suffix};

pub(super) fn joined_by_dot(value: &str, a: &str, b: &str) -> bool {
    let base = value.as_ptr() as usize;
    let a_end = (a.as_ptr() as usize - base) + a.len();
    let b_start = b.as_ptr() as usize - base;
    b_start == a_end + 1 && value.as_bytes().get(a_end) == Some(&b'.')
}

fn is_square_bracketed(value: &str, token: &str) -> bool {
    let start = token.as_ptr() as usize - value.as_ptr() as usize;
    let end = start + token.len();
    value.as_bytes().get(start.wrapping_sub(1)) == Some(&b'[')
        && value.as_bytes().get(end) == Some(&b']')
}

fn token_enclosed(value: &str, token: &str) -> bool {
    let offset = token.as_ptr() as usize - value.as_ptr() as usize;
    let mut square = 0usize;
    let mut round = 0usize;
    for byte in &value.as_bytes()[..offset] {
        match byte {
            b'[' => square += 1,
            b']' => square = square.saturating_sub(1),
            b'(' => round += 1,
            b')' => round = round.saturating_sub(1),
            _ => {}
        }
    }
    square > 0 || round > 0
}

pub(super) enum DailyHit {
    Valid {
        date: String,
        width: usize,
        part: Option<i64>,
    },
    Invalid,
    None,
}

fn parse_valid_date(year: &str, month: &str, day: &str, compact: bool) -> DailyHit {
    let all_digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    if year.len() != 4 || !(1..=2).contains(&month.len()) || !(1..=2).contains(&day.len()) {
        return DailyHit::None;
    }
    if !all_digits(year) || !all_digits(month) || !all_digits(day) {
        return DailyHit::None;
    }
    let Ok(y) = year.parse::<i64>() else {
        return DailyHit::None;
    };
    if compact && !(1900..=2199).contains(&y) {
        return DailyHit::None;
    }
    let text = format!("{year}-{month}-{day}");
    match chrono::NaiveDate::parse_from_str(&text, "%Y-%m-%d") {
        Ok(date) => DailyHit::Valid {
            date: date.to_string(),
            width: 0,
            part: None,
        },
        Err(_) => DailyHit::Invalid,
    }
}

pub(super) fn daily_part_suffix(rest: &[String]) -> Option<(i64, usize)> {
    if let Ok(Some((part, width))) = partial_season_part(rest) {
        return Some((part, width));
    }
    let first = rest.first()?;
    let (base, _) = version_suffix(first);
    if let Some(tail) = base.strip_prefix('p').or_else(|| base.strip_prefix('e'))
        && (1..=2).contains(&tail.len())
        && let Some(part) = number(tail).filter(|p| (1..=99).contains(p))
    {
        return Some((part, 1));
    }
    // A bare single digit right after a daily date counts as DailyPart only at end-of-title
    // or directly before technical metadata (never an episode title like `5 Things...`).
    if base.len() == 1
        && let Some(part) = number(base).filter(|p| (1..=9).contains(p))
        && rest.get(1).is_none_or(|next| quality::is_technical(next))
    {
        return Some((part, 1));
    }
    None
}

pub(super) fn daily_date_at(
    value: &str,
    tokens: &[&str],
    lower: &[String],
    index: usize,
    technical: usize,
) -> DailyHit {
    let token = &lower[index];
    let (base, _) = version_suffix(token);
    // 1. YYYY-MM-DD or YYYY-MM-DD-P
    if matches!(base.len(), 10 | 12) && base.as_bytes()[4] == b'-' && base.as_bytes()[7] == b'-' {
        let inline_part = if base.len() == 12 {
            if base.as_bytes()[10] != b'-' {
                return DailyHit::None;
            }
            let Some(p) = number(&base[11..12]).filter(|p| (1..=9).contains(p)) else {
                return DailyHit::None;
            };
            Some(p)
        } else {
            None
        };
        return match parse_valid_date(&base[0..4], &base[5..7], &base[8..10], false) {
            DailyHit::Valid { date, .. } => DailyHit::Valid {
                date,
                width: 1,
                part: inline_part,
            },
            other => other,
        };
    }
    // 2. DD-MM-YYYY
    if base.len() == 10 && base.as_bytes()[2] == b'-' && base.as_bytes()[5] == b'-' {
        return match parse_valid_date(&base[6..10], &base[3..5], &base[0..2], false) {
            DailyHit::Valid { date, .. } => DailyHit::Valid {
                date,
                width: 1,
                part: None,
            },
            other => other,
        };
    }
    // 3. YYYYMMDD or YYYYMMDD-P (never confuse a trailing bracketed CRC-32 hash).
    let (compact, inline_part) = if base.len() == 10 && base.as_bytes()[8] == b'-' {
        (
            &base[..8],
            number(&base[9..10]).filter(|p| (1..=9).contains(p)),
        )
    } else if base.len() == 8 {
        (base, None)
    } else {
        ("", None)
    };
    if compact.len() == 8
        && compact.bytes().all(|b| b.is_ascii_digit())
        && (base.len() == 8 || inline_part.is_some())
        && !(inline_part.is_none()
            && is_square_bracketed(value, tokens[index])
            && (index >= technical || index + 1 == tokens.len()))
    {
        return match parse_valid_date(&compact[0..4], &compact[4..6], &compact[6..8], true) {
            DailyHit::Valid { date, .. } => DailyHit::Valid {
                date,
                width: 1,
                part: inline_part,
            },
            other => other,
        };
    }
    // 4. Three-token forms: YYYY.MM.DD or DD.MM.YYYY
    if let (Some(a), Some(b), Some(c)) =
        (lower.get(index), lower.get(index + 1), lower.get(index + 2))
    {
        let (c_base, _) = version_suffix(c);
        if a.len() == 4 && (1..=2).contains(&b.len()) && (1..=2).contains(&c_base.len()) {
            return match parse_valid_date(a, b, c_base, false) {
                DailyHit::Valid { date, .. } => DailyHit::Valid {
                    date,
                    width: 3,
                    part: None,
                },
                other => other,
            };
        }
        if a.len() == 2 && b.len() == 2 && c_base.len() == 4 {
            return match parse_valid_date(c_base, b, a, false) {
                DailyHit::Valid { date, .. } => DailyHit::Valid {
                    date,
                    width: 3,
                    part: None,
                },
                other => other,
            };
        }
    }
    DailyHit::None
}

pub(super) fn scan_daily(
    value: &str,
    tokens: &[&str],
    lower: &[String],
    technical: usize,
) -> Result<(Option<TvMatch>, bool), &'static str> {
    let mut found: Option<TvMatch> = None;
    let mut saw_invalid = false;
    let mut i = 1;
    while i < tokens.len() {
        match daily_date_at(value, tokens, lower, i, technical) {
            DailyHit::Valid {
                date,
                mut width,
                mut part,
            } => {
                if part.is_none()
                    && let Some((p, extra)) = daily_part_suffix(&lower[i + width..])
                {
                    part = Some(p);
                    width += extra;
                }
                if found.is_some() {
                    return Err("ambiguous_numbering");
                }
                found = Some(TvMatch {
                    boundary: i,
                    identity_end: i + width,
                    numbering: Numbering::Daily { date, part },
                });
                i += width;
            }
            DailyHit::Invalid => {
                saw_invalid = true;
                i += 1;
            }
            DailyHit::None => {
                i += 1;
            }
        }
    }
    Ok((found, saw_invalid))
}

fn parse_absolute_range(token: &str) -> Option<Vec<i64>> {
    let (base, _) = version_suffix(token);
    let (first, last) = base.split_once('-').or_else(|| base.split_once('~'))?;
    let last = last.strip_prefix("ep").unwrap_or(last);
    let a = number(first)?;
    let b = number(last)?;
    if b <= a || b - a >= MAX_ABSOLUTE_RANGE as i64 {
        return None;
    }
    Some((a..=b).collect())
}

pub(super) fn parse_decimal_special(
    value: &str,
    tokens: &[&str],
    lower: &[String],
    index: usize,
) -> Option<(f64, String)> {
    let first = tokens.get(index)?;
    let second = tokens.get(index + 1)?;
    if !joined_by_dot(value, first, second) {
        return None;
    }
    let whole = number(&lower[index])?;
    let (frac_str, _) = version_suffix(&lower[index + 1]);
    if frac_str.len() != 1 {
        return None;
    }
    let frac = frac_str.as_bytes()[0];
    if !(b'1'..=b'9').contains(&frac) {
        return None;
    }
    let canonical = format!("{whole}.{frac_str}");
    let decimal = canonical.parse::<f64>().ok()?;
    Some((decimal, canonical))
}

pub(super) fn spaced_range_tail_ends_range(
    value: &str,
    tokens: &[&str],
    lower: &[String],
    after: usize,
) -> bool {
    let Some(next) = lower.get(after) else {
        return true;
    };
    quality::is_technical(next)
        || token_enclosed(value, tokens[after])
        || matches!(
            next.as_str(),
            "batch" | "complete" | "end" | "final" | "dual" | "multi"
        )
}

fn parse_absolute_expr(
    value: &str,
    tokens: &[&str],
    lower: &[String],
    start: usize,
) -> Result<Option<(Numbering, usize)>, &'static str> {
    if let Some((decimal, _)) = parse_decimal_special(value, tokens, lower, start) {
        return Ok(Some((
            Numbering::Absolute {
                episodes: Vec::new(),
                special_episode: Some(decimal),
            },
            start + 2,
        )));
    }
    let Some(raw) = lower.get(start) else {
        return Ok(None);
    };
    if let Some(episodes) = parse_absolute_range(raw) {
        return Ok(Some((
            Numbering::Absolute {
                episodes,
                special_episode: None,
            },
            start + 1,
        )));
    }
    // Spaced range: `01 - 12` or `01 ~ 12` (or `01 ~ Ep12v2`). Only treat the second number as
    // a range end when `~` separates them or release metadata/end-of-string immediately follows
    // (so episode titles like `Show - 05 - 12 Angry Men` keep episode 5).
    if let (Some(a), Some(sep), Some(b_raw)) = (
        number(raw),
        lower.get(start + 1).map(String::as_str),
        lower.get(start + 2),
    ) && matches!(sep, "-" | "~")
        && let (b_base, _) = version_suffix(b_raw)
        && let b_digits = b_base.strip_prefix("ep").unwrap_or(b_base)
        && let Some(b) = number(b_digits)
        && !is_year_like(b, b_digits)
        && (sep == "~" || spaced_range_tail_ends_range(value, tokens, lower, start + 3))
    {
        if b <= a || b - a >= MAX_ABSOLUTE_RANGE as i64 {
            return Err("unsupported_numbering");
        }
        return Ok(Some((
            Numbering::Absolute {
                episodes: (a..=b).collect(),
                special_episode: None,
            },
            start + 3,
        )));
    }
    let Some(ep) = number(version_suffix(raw).0) else {
        return Ok(None);
    };
    Ok(Some((
        Numbering::Absolute {
            episodes: vec![ep],
            special_episode: None,
        },
        start + 1,
    )))
}

pub(super) fn scan_ep_prefix(
    value: &str,
    tokens: &[&str],
    lower: &[String],
    technical: usize,
) -> Result<Option<TvMatch>, &'static str> {
    let limit = if technical < tokens.len() {
        technical
    } else {
        tokens.len()
    };
    for i in 1..limit {
        let tok = &lower[i];
        // Defer when `EpNN` is the right-hand endpoint of an enclosing dash spaced range
        // (e.g. `[Sub] Show - 01 ~ Ep12v2 [1080p]`) so the range scanner consumes `01 ~ Ep12v2`.
        let is_dash_range_endpoint = i >= 3
            && lower[i - 3] == "-"
            && number(&lower[i - 2]).is_some()
            && matches!(lower[i - 1].as_str(), "-" | "~");
        if is_dash_range_endpoint {
            continue;
        }
        // Separate keyword: `Ep 05`, `Ep.05`, `Episode 05`, `Ep 01-12`, `Ep 12.5`
        if matches!(tok.as_str(), "ep" | "eps" | "episode" | "episodes") {
            let offset = usize::from(lower.get(i + 1).is_some_and(|s| s == "-"));
            if let Some((numbering, end)) =
                parse_absolute_expr(value, tokens, lower, i + 1 + offset)?
            {
                let boundary = if i > 1 && lower[i - 1] == "-" {
                    i - 1
                } else {
                    i
                };
                return Ok(Some(TvMatch {
                    boundary,
                    identity_end: end,
                    numbering,
                }));
            }
            continue;
        }
        // Attached form: `Ep05`, `Ep-05`, `Ep01-12`, `Ep12.5`
        if let Some(tail) = tok
            .strip_prefix("ep-")
            .or_else(|| tok.strip_prefix("ep"))
            .filter(|t| t.as_bytes().first().is_some_and(u8::is_ascii_digit))
        {
            let boundary = if i > 1 && lower[i - 1] == "-" {
                i - 1
            } else {
                i
            };
            if let Some(whole) = number(tail)
                && let Some(next_tok) = tokens.get(i + 1)
                && joined_by_dot(value, tokens[i], next_tok)
            {
                let (frac_str, _) = version_suffix(&lower[i + 1]);
                if frac_str.len() == 1
                    && (b'1'..=b'9').contains(&frac_str.as_bytes()[0])
                    && let Ok(decimal) = format!("{whole}.{frac_str}").parse::<f64>()
                {
                    return Ok(Some(TvMatch {
                        boundary,
                        identity_end: i + 2,
                        numbering: Numbering::Absolute {
                            episodes: Vec::new(),
                            special_episode: Some(decimal),
                        },
                    }));
                }
            }
            if let Some(episodes) = parse_absolute_range(tail) {
                return Ok(Some(TvMatch {
                    boundary,
                    identity_end: i + 1,
                    numbering: Numbering::Absolute {
                        episodes,
                        special_episode: None,
                    },
                }));
            }
            let (tail_base, _) = version_suffix(tail);
            if let Some((first, last)) = tail_base
                .split_once('-')
                .or_else(|| tail_base.split_once('~'))
                && number(first).is_some()
                && number(last.strip_prefix("ep").unwrap_or(last)).is_some()
            {
                return Err("unsupported_numbering");
            }
            if let Some(ep) = number(tail_base) {
                return Ok(Some(TvMatch {
                    boundary,
                    identity_end: i + 1,
                    numbering: Numbering::Absolute {
                        episodes: vec![ep],
                        special_episode: None,
                    },
                }));
            }
        }
    }
    Ok(None)
}

pub(super) fn scan_dash_absolute(
    value: &str,
    tokens: &[&str],
    lower: &[String],
) -> Result<Option<TvMatch>, &'static str> {
    for i in 1..lower.len().saturating_sub(1) {
        if lower[i] != "-" {
            continue;
        }
        if let Some((numbering, end)) = parse_absolute_expr(value, tokens, lower, i + 1)? {
            return Ok(Some(TvMatch {
                boundary: i,
                identity_end: end,
                numbering,
            }));
        }
    }
    Ok(None)
}

fn is_audio_prefix(word: &str) -> bool {
    matches!(
        word,
        "dd" | "ddp"
            | "ac3"
            | "eac3"
            | "aac"
            | "dts"
            | "flac"
            | "opus"
            | "truehd"
            | "atmos"
            | "pcm"
            | "lpcm"
            | "mp3"
            | "ch"
            | "audio"
    )
}

fn is_year_like(n: i64, raw: &str) -> bool {
    raw.len() == 4 && (1900..=2099).contains(&n)
}

pub(super) fn scan_dashless_absolute(
    value: &str,
    tokens: &[&str],
    lower: &[String],
    technical: usize,
    has_leading_group: bool,
) -> Option<TvMatch> {
    if has_leading_group {
        // Scan right-to-left over unbracketed tokens before technical metadata so numeric
        // titles like `[Sub] Mob Psycho 100 01 [1080p]` select `01` and `12.5` stays intact.
        for i in (1..technical).rev() {
            if token_enclosed(value, tokens[i]) {
                continue;
            }
            if i >= 2
                && !token_enclosed(value, tokens[i - 1])
                && !is_audio_prefix(&lower[i - 2])
                && let Some((decimal, _)) = parse_decimal_special(value, tokens, lower, i - 1)
            {
                return Some(TvMatch {
                    boundary: i - 1,
                    identity_end: i + 1,
                    numbering: Numbering::Absolute {
                        episodes: Vec::new(),
                        special_episode: Some(decimal),
                    },
                });
            }
            if let Some(episodes) = parse_absolute_range(&lower[i]) {
                return Some(TvMatch {
                    boundary: i,
                    identity_end: i + 1,
                    numbering: Numbering::Absolute {
                        episodes,
                        special_episode: None,
                    },
                });
            }
            let (base, _) = version_suffix(&lower[i]);
            if let Some(ep) = number(base)
                && !is_year_like(ep, base)
                && !matches!((lower[i - 1].as_str(), base), ("h" | "x", "264" | "265"))
            {
                return Some(TvMatch {
                    boundary: i,
                    identity_end: i + 1,
                    numbering: Numbering::Absolute {
                        episodes: vec![ep],
                        special_episode: None,
                    },
                });
            }
        }
        return None;
    }
    // Without a leading fansub group, require technical metadata directly following the
    // episode token so plain titles/sequels (`Harbor 2`, `Harbor 2 1080p`) stay rejected.
    if technical == tokens.len() || technical < 2 {
        return None;
    }
    if technical >= 3
        && !token_enclosed(value, tokens[technical - 2])
        && !token_enclosed(value, tokens[technical - 1])
        && !is_audio_prefix(&lower[technical - 3])
        && let Some((decimal, _)) = parse_decimal_special(value, tokens, lower, technical - 2)
    {
        return Some(TvMatch {
            boundary: technical - 2,
            identity_end: technical,
            numbering: Numbering::Absolute {
                episodes: Vec::new(),
                special_episode: Some(decimal),
            },
        });
    }
    let idx = technical - 1;
    if token_enclosed(value, tokens[idx]) {
        return None;
    }
    if let Some(episodes) = parse_absolute_range(&lower[idx]) {
        return Some(TvMatch {
            boundary: idx,
            identity_end: technical,
            numbering: Numbering::Absolute {
                episodes,
                special_episode: None,
            },
        });
    }
    let (base, _) = version_suffix(&lower[idx]);
    if base.len() >= 2
        && let Some(ep) = number(base)
        && !is_year_like(ep, base)
        && !matches!((lower[idx - 1].as_str(), base), ("h" | "x", "264" | "265"))
    {
        return Some(TvMatch {
            boundary: idx,
            identity_end: technical,
            numbering: Numbering::Absolute {
                episodes: vec![ep],
                special_episode: None,
            },
        });
    }
    None
}
