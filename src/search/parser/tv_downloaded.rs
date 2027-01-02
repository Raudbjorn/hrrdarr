//! Downloaded TV filename/folder numbering parser (multi-date, extended ranges,
//! partial/multi-season packs, split episodes, and title-less absolute filenames).
use super::tv::{
    DownloadedTvMatch, MAX_ABSOLUTE_RANGE, TvMatch, is_episode_token, multi_season_token,
    numbering_token, partial_season_part, scan_word_season_or_complete, separated_multi_season,
    strip_pack_prefix,
};
use super::tv_daily_anime::{
    DailyHit, daily_date_at, daily_part_suffix, parse_decimal_special, scan_dashless_absolute,
    scan_ep_prefix, spaced_range_tail_ends_range,
};
use super::{DownloadedNumbering, MAX_DOWNLOADED_MEMBERS, Numbering, quality};
use std::collections::BTreeSet;

pub(super) type ScanCoordinateFn =
    fn(&str) -> Result<Option<(i64, Option<Vec<i64>>)>, &'static str>;
pub(super) type ScanNumbersFn = fn(&str) -> Result<Vec<i64>, &'static str>;

fn downloaded_from_tv_match(found: TvMatch) -> DownloadedTvMatch {
    let complete = match &found.numbering {
        Numbering::Episodes { season, episodes } => DownloadedNumbering::Episodes {
            season: *season,
            episodes: episodes.clone(),
        },
        Numbering::SplitEpisode {
            season,
            episode,
            part,
        } => DownloadedNumbering::SplitEpisode {
            season: *season,
            episode: *episode,
            part: part.clone(),
        },
        Numbering::Season { season } => DownloadedNumbering::Season { season: *season },
        Numbering::PartialSeason { season, part } => DownloadedNumbering::PartialSeason {
            season: *season,
            part: *part,
        },
        Numbering::MultiSeason {
            seasons,
            is_multi_season,
        } => DownloadedNumbering::MultiSeason {
            seasons: seasons.clone(),
            is_multi_season: *is_multi_season,
        },
        Numbering::Daily { date, part } => DownloadedNumbering::Daily {
            dates: vec![date.clone()],
            part: *part,
        },
        Numbering::Absolute {
            episodes,
            special_episode,
        } => DownloadedNumbering::Absolute {
            episodes: episodes.clone(),
            special_episode: special_episode.map(|v| format!("{v}")),
        },
    };
    DownloadedTvMatch {
        boundary: found.boundary,
        end: found.identity_end,
        compatible: Some(found.numbering),
        complete,
    }
}

fn scan_downloaded_single_token(lower: &[String]) -> Option<DownloadedTvMatch> {
    for (i, token) in lower.iter().enumerate() {
        if let Some(seasons) = multi_season_token(token) {
            return Some(DownloadedTvMatch {
                boundary: strip_pack_prefix(lower, i),
                end: i + 1,
                compatible: Some(Numbering::MultiSeason {
                    seasons: seasons.clone(),
                    is_multi_season: true,
                }),
                complete: DownloadedNumbering::MultiSeason {
                    seasons,
                    is_multi_season: true,
                },
            });
        }
        if let Some(Numbering::SplitEpisode {
            season,
            episode,
            part,
        }) = numbering_token(token)
        {
            return Some(DownloadedTvMatch {
                boundary: i,
                end: i + 1,
                compatible: Some(Numbering::SplitEpisode {
                    season,
                    episode,
                    part: part.clone(),
                }),
                complete: DownloadedNumbering::SplitEpisode {
                    season,
                    episode,
                    part,
                },
            });
        }
    }
    None
}

fn scan_downloaded_season_episodes(
    lower: &[String],
    scan_coordinate: ScanCoordinateFn,
    scan_numbers: ScanNumbersFn,
) -> Result<Option<DownloadedTvMatch>, &'static str> {
    if let Some(found) = scan_downloaded_single_token(lower) {
        return Ok(Some(found));
    }
    let mut boundary = None;
    let mut end = 0;
    let mut season = None;
    let mut episodes = BTreeSet::new();
    let mut pack = false;
    for (i, token) in lower.iter().enumerate() {
        if let Some((s, numbers)) = scan_coordinate(token)? {
            if numbers.is_none()
                && season.is_none()
                && let Some((seasons, width)) = separated_multi_season(s, &lower[i + 1..])?
            {
                return Ok(Some(DownloadedTvMatch {
                    boundary: strip_pack_prefix(lower, i),
                    end: i + 1 + width,
                    compatible: Some(Numbering::MultiSeason {
                        seasons: seasons.clone(),
                        is_multi_season: true,
                    }),
                    complete: DownloadedNumbering::MultiSeason {
                        seasons,
                        is_multi_season: true,
                    },
                }));
            }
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
        } else if let Some(current_season) = season
            && is_episode_token(token)
            && (i == end || (pack && i == end + 1 && lower[end] == "-"))
        {
            if let Some(Numbering::SplitEpisode {
                season: s,
                episode,
                part,
            }) = numbering_token(&format!("s{current_season}{token}"))
            {
                return Ok(Some(DownloadedTvMatch {
                    boundary: boundary.unwrap(),
                    end: i + 1,
                    compatible: Some(Numbering::SplitEpisode {
                        season: s,
                        episode,
                        part: part.clone(),
                    }),
                    complete: DownloadedNumbering::SplitEpisode {
                        season: s,
                        episode,
                        part,
                    },
                }));
            }
            episodes.extend(scan_numbers(&token[1..])?);
            pack = false;
            end = i + 1;
        }
        if episodes.len() > MAX_DOWNLOADED_MEMBERS {
            return Err("numbering_limit");
        }
    }
    let Some(s) = season else {
        return Ok(None);
    };
    if pack && !episodes.is_empty() {
        return Err("ambiguous_numbering");
    }
    let b = boundary.unwrap();
    if pack && let Some((part, width)) = partial_season_part(&lower[end..])? {
        return Ok(Some(DownloadedTvMatch {
            boundary: b,
            end: end + width,
            compatible: Some(Numbering::PartialSeason { season: s, part }),
            complete: DownloadedNumbering::PartialSeason { season: s, part },
        }));
    }
    let (boundary, complete, compatible) = if pack {
        (
            strip_pack_prefix(lower, b),
            DownloadedNumbering::Season { season: s },
            Numbering::Season { season: s },
        )
    } else {
        let list: Vec<i64> = episodes.into_iter().collect();
        (
            b,
            DownloadedNumbering::Episodes {
                season: s,
                episodes: list.clone(),
            },
            Numbering::Episodes {
                season: s,
                episodes: list,
            },
        )
    };
    Ok(Some(DownloadedTvMatch {
        boundary,
        end,
        compatible: Some(compatible),
        complete,
    }))
}

fn scan_downloaded_daily(
    value: &str,
    tokens: &[&str],
    lower: &[String],
    technical: usize,
) -> Option<DownloadedTvMatch> {
    let mut boundary = None;
    let mut end = 0;
    let mut dates = BTreeSet::new();
    let mut daily_part = None;
    let mut i = 0;
    while i < tokens.len() {
        if let DailyHit::Valid {
            date,
            mut width,
            mut part,
        } = daily_date_at(value, tokens, lower, i, technical)
        {
            if part.is_none()
                && let Some((p, extra)) = daily_part_suffix(&lower[i + width..])
            {
                part = Some(p);
                width += extra;
            }
            boundary.get_or_insert(i);
            end = i + width;
            dates.insert(date);
            daily_part = daily_part.or(part);
            i += width;
        } else {
            i += 1;
        }
    }
    if dates.is_empty() {
        return None;
    }
    let compatible = (dates.len() == 1).then(|| Numbering::Daily {
        date: dates.first().unwrap().clone(),
        part: daily_part,
    });
    Some(DownloadedTvMatch {
        boundary: boundary.unwrap(),
        end,
        compatible,
        complete: DownloadedNumbering::Daily {
            dates: dates.into_iter().collect(),
            part: daily_part,
        },
    })
}

fn parse_downloaded_spaced_range(
    value: &str,
    tokens: &[&str],
    lower: &[String],
    start: usize,
    scan_numbers: ScanNumbersFn,
) -> Result<Option<(Vec<i64>, usize)>, &'static str> {
    let Some(raw) = lower.get(start) else {
        return Ok(None);
    };
    let (Some(sep), Some(end_raw)) = (
        lower.get(start + 1).map(String::as_str),
        lower.get(start + 2),
    ) else {
        return Ok(None);
    };
    if !matches!(sep, "-" | "~")
        || !raw.bytes().all(|b| b.is_ascii_digit())
        || end_raw.ends_with('p')
    {
        return Ok(None);
    }
    let (end_base, _) = super::version_suffix(end_raw);
    let end_digits = end_base.strip_prefix("ep").unwrap_or(end_base);
    if end_digits.is_empty()
        || !end_digits.bytes().all(|b| b.is_ascii_digit())
        || (end_digits.len() == 4
            && end_digits
                .parse::<i64>()
                .is_ok_and(|y| (1900..=2099).contains(&y)))
    {
        return Ok(None);
    }
    // Only treat the second number as a range end when `~` separates them or release metadata /
    // end-of-string immediately follows (so `Show - 05 - 12 Angry Men` stays episode 5).
    if sep != "~" && !spaced_range_tail_ends_range(value, tokens, lower, start + 3) {
        return Ok(None);
    }
    let (Ok(a), Ok(b)) = (raw.parse::<i64>(), end_digits.parse::<i64>()) else {
        return Err("invalid_numbering");
    };
    if b <= a {
        return Err("invalid_numbering");
    }
    let numbers = scan_numbers(&format!("{raw}-{end_digits}"))?;
    Ok(Some((numbers, start + 3)))
}

fn downloaded_absolute_at(
    value: &str,
    tokens: &[&str],
    lower: &[String],
    start: usize,
    scan_numbers: ScanNumbersFn,
) -> Result<Option<DownloadedTvMatch>, &'static str> {
    let title_end = start.saturating_sub(1);
    if let Some((decimal, canonical)) = parse_decimal_special(value, tokens, lower, start) {
        return Ok(Some(DownloadedTvMatch {
            boundary: title_end,
            end: start + 2,
            compatible: Some(Numbering::Absolute {
                episodes: Vec::new(),
                special_episode: Some(decimal),
            }),
            complete: DownloadedNumbering::Absolute {
                episodes: Vec::new(),
                special_episode: Some(canonical),
            },
        }));
    }
    if let Some((numbers, end)) =
        parse_downloaded_spaced_range(value, tokens, lower, start, scan_numbers)?
    {
        let compatible = (numbers.len() <= MAX_ABSOLUTE_RANGE).then(|| Numbering::Absolute {
            episodes: numbers.clone(),
            special_episode: None,
        });
        return Ok(Some(DownloadedTvMatch {
            boundary: title_end,
            end,
            compatible,
            complete: DownloadedNumbering::Absolute {
                episodes: numbers,
                special_episode: None,
            },
        }));
    }
    if let Some(raw) = lower
        .get(start)
        .filter(|s| s.as_bytes().first().is_some_and(u8::is_ascii_digit) && !s.ends_with('p'))
    {
        let numbers = scan_numbers(raw)?;
        let compatible = (numbers.len() <= MAX_ABSOLUTE_RANGE).then(|| Numbering::Absolute {
            episodes: numbers.clone(),
            special_episode: None,
        });
        return Ok(Some(DownloadedTvMatch {
            boundary: title_end,
            end: start + 1,
            compatible,
            complete: DownloadedNumbering::Absolute {
                episodes: numbers,
                special_episode: None,
            },
        }));
    }
    Ok(None)
}

fn scan_downloaded_absolute(
    value: &str,
    tokens: &[&str],
    lower: &[String],
    technical: usize,
    has_leading_group: bool,
    scan_numbers: ScanNumbersFn,
) -> Result<Option<DownloadedTvMatch>, &'static str> {
    let numbered = |s: &&str| s.as_bytes().first().is_some_and(u8::is_ascii_digit);
    let dash = tokens
        .windows(2)
        .position(|pair| pair[0] == "-" && numbered(&pair[1]))
        .or_else(|| tokens.iter().position(|s| *s == "-"));
    if let Some(i) = dash
        && let Some(found) = downloaded_absolute_at(value, tokens, lower, i + 1, scan_numbers)?
    {
        return Ok(Some(found));
    }
    // Keep title-less decimal specials (`[Sub] 12.5 [1080p]`, `12.5.mkv`) ahead of dashless so
    // `12.5` is not read as title `12`, episode `5`.
    if dash.is_none()
        && let Some((decimal, canonical)) = parse_decimal_special(value, tokens, lower, 0)
    {
        return Ok(Some(DownloadedTvMatch {
            boundary: 0,
            end: 2,
            compatible: Some(Numbering::Absolute {
                episodes: Vec::new(),
                special_episode: Some(decimal),
            }),
            complete: DownloadedNumbering::Absolute {
                episodes: Vec::new(),
                special_episode: Some(canonical),
            },
        }));
    }
    // Try title-aware dashless parsing before the title-less token-0 fallback so numeric titles
    // (`[Sub] 86 01 [1080p]`, `24 Hours 10 1080p`) keep their titles intact.
    if let Some(found) = scan_dashless_absolute(value, tokens, lower, technical, has_leading_group)
    {
        return Ok(Some(downloaded_from_tv_match(found)));
    }
    if dash.is_none() {
        return downloaded_absolute_at(value, tokens, lower, 0, scan_numbers);
    }
    Ok(None)
}

pub(super) fn parse_downloaded_tv(
    value: &str,
    tokens: &[&str],
    lower: &[String],
    has_leading_group: bool,
    scan_coordinate: ScanCoordinateFn,
    scan_numbers: ScanNumbersFn,
) -> Result<Option<DownloadedTvMatch>, &'static str> {
    if let Some(found) = scan_downloaded_season_episodes(lower, scan_coordinate, scan_numbers)? {
        return Ok(Some(found));
    }
    let technical = lower
        .iter()
        .position(|s| quality::is_technical(s))
        .unwrap_or(tokens.len());
    if let Some(found) = scan_downloaded_daily(value, tokens, lower, technical) {
        return Ok(Some(found));
    }
    if let Some(found) = scan_word_season_or_complete(tokens, lower)? {
        return Ok(Some(downloaded_from_tv_match(found)));
    }
    if let Some(found) = scan_ep_prefix(value, tokens, lower, technical)? {
        return Ok(Some(downloaded_from_tv_match(found)));
    }
    scan_downloaded_absolute(
        value,
        tokens,
        lower,
        technical,
        has_leading_group,
        scan_numbers,
    )
}
