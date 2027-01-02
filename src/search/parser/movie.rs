//! Movie release and folder parsing helpers: IMDb/TMDB ID extraction and yearless resolution.
use super::{number, quality, tv};

pub(super) struct MovieIds {
    pub(super) imdb_id: Option<String>,
    pub(super) tmdb_id: Option<u32>,
    pub(super) skip_indices: Vec<usize>,
    pub(super) first_index: Option<usize>,
}

pub(super) struct MovieIdentity {
    pub(super) boundary: usize,
    pub(super) identity_end: usize,
    pub(super) year: Option<i64>,
    pub(super) imdb_id: Option<String>,
    pub(super) tmdb_id: Option<u32>,
    pub(super) skip_title_indices: Vec<usize>,
    pub(super) allow_missing_title: bool,
}

/// Returns true if `token` is a bare lowercase IMDb identifier (`tt` + 7..=10 digits).
pub(super) fn is_imdb_bare(token: &str) -> bool {
    let Some(digits) = token.strip_prefix("tt") else {
        return false;
    };
    (7..=10).contains(&digits.len()) && digits.bytes().all(|b| b.is_ascii_digit())
}

fn parse_tmdb_digits(raw: &str) -> Option<u32> {
    if raw.is_empty() || raw.len() > 10 || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    raw.parse::<u32>()
        .ok()
        .filter(|id| *id >= 1 && *id <= i32::MAX as u32)
}

fn strip_id_prefix<'a>(token: &'a str, prefixes: &[&str]) -> Option<&'a str> {
    for prefix in prefixes {
        if let Some(rest) = token.strip_prefix(prefix)
            && let Some(tail) = rest
                .strip_prefix('-')
                .or_else(|| rest.strip_prefix('='))
                .or_else(|| rest.strip_prefix(':'))
        {
            return Some(tail);
        }
    }
    None
}

fn parse_imdb_token(token: &str) -> Option<String> {
    if is_imdb_bare(token) {
        return Some(token.to_owned());
    }
    let tail = strip_id_prefix(token, &["imdbid", "imdb"])?;
    is_imdb_bare(tail).then(|| tail.to_owned())
}

fn parse_tmdb_token(token: &str) -> Option<u32> {
    let tail = strip_id_prefix(token, &["tmdbid", "tmdb"])?;
    parse_tmdb_digits(tail)
}

/// Whether a lowercase token is a movie external-ID tag (`imdb-tt...`, `tmdb-...`, `tt...`).
pub(crate) fn is_movie_id_token(token: &str) -> bool {
    parse_imdb_token(token).is_some() || parse_tmdb_token(token).is_some()
}

/// Extracts `imdb_id` and `tmdb_id` from tokenized movie release or folder names.
/// Duplicate identical IDs are idempotent; conflicting IDs of the same kind fail explicitly.
pub(super) fn extract_movie_ids(lower: &[String]) -> Result<MovieIds, &'static str> {
    let mut imdb_id: Option<String> = None;
    let mut tmdb_id: Option<u32> = None;
    let mut skip_indices = Vec::new();
    let mut first_index = None;
    let mut i = 0;
    while i < lower.len() {
        let tok = lower[i].as_str();
        if let Some(id) = parse_imdb_token(tok) {
            if imdb_id.as_ref().is_some_and(|existing| existing != &id) {
                return Err("ambiguous_movie_id");
            }
            imdb_id = Some(id);
            skip_indices.push(i);
            first_index.get_or_insert(i);
            i += 1;
            continue;
        }
        if let Some(id) = parse_tmdb_token(tok) {
            if tmdb_id.is_some_and(|existing| existing != id) {
                return Err("ambiguous_movie_id");
            }
            tmdb_id = Some(id);
            skip_indices.push(i);
            first_index.get_or_insert(i);
            i += 1;
            continue;
        }
        // Two-token forms such as `Harbor.imdb.tt0133093` or `Harbor {tmdb 603}`.
        if matches!(tok, "imdb" | "imdbid")
            && let Some(next) = lower.get(i + 1)
            && is_imdb_bare(next)
        {
            if imdb_id.as_ref().is_some_and(|existing| existing != next) {
                return Err("ambiguous_movie_id");
            }
            imdb_id = Some(next.clone());
            skip_indices.push(i);
            skip_indices.push(i + 1);
            first_index.get_or_insert(i);
            i += 2;
            continue;
        }
        if matches!(tok, "tmdb" | "tmdbid")
            && let Some(next) = lower.get(i + 1)
            && let Some(id) = parse_tmdb_digits(next)
        {
            if tmdb_id.is_some_and(|existing| existing != id) {
                return Err("ambiguous_movie_id");
            }
            tmdb_id = Some(id);
            skip_indices.push(i);
            skip_indices.push(i + 1);
            first_index.get_or_insert(i);
            i += 2;
            continue;
        }
        i += 1;
    }
    Ok(MovieIds {
        imdb_id,
        tmdb_id,
        skip_indices,
        first_index,
    })
}

pub(super) fn parse_movie_identity(
    tokens: &[&str],
    lower: &[String],
) -> Result<MovieIdentity, &'static str> {
    if lower.iter().any(|s| tv::is_tv_numbering_token(s)) {
        return Err("wrong_media_numbering");
    }
    let ids = extract_movie_ids(lower)?;
    let has_id = ids.imdb_id.is_some() || ids.tmdb_id.is_some();
    let technical = lower
        .iter()
        .position(|s| quality::is_technical(s))
        .unwrap_or(tokens.len());
    // The rightmost year after the first non-ID title token handles numeric movie titles
    // (`1917.2019`, `{tmdb-530915} 1917 1080p`).
    let first_title = (0..technical).find(|i| !ids.skip_indices.contains(i));
    let mut year = None;
    let mut year_index = None;
    if let Some(first_title) = first_title {
        for (i, token) in tokens
            .iter()
            .enumerate()
            .take(technical)
            .skip(first_title + 1)
        {
            if ids.skip_indices.contains(&i) {
                continue;
            }
            if let Some(y) = number(token).filter(|y| (1870..=2199).contains(y)) {
                year = Some(y);
                year_index = Some(i);
            }
        }
    }
    if let Some(yi) = year_index {
        let boundary = match ids.first_index {
            Some(id_idx)
                if id_idx > 0
                    && id_idx < yi
                    && (id_idx..yi).all(|k| ids.skip_indices.contains(&k)) =>
            {
                id_idx
            }
            _ => yi,
        };
        return Ok(MovieIdentity {
            boundary,
            identity_end: yi + 1,
            year,
            imdb_id: ids.imdb_id,
            tmdb_id: ids.tmdb_id,
            skip_title_indices: ids.skip_indices,
            allow_missing_title: has_id,
        });
    }
    // Yearless movie: allow when an external ID tag or technical metadata marks it as a release/folder.
    if !has_id && technical == tokens.len() {
        return Err("missing_movie_year");
    }
    // Preserve an explicit year placed after technical metadata (`Harbor.1080p.2019.BluRay`)
    // so downstream year checks never treat a conflicting year as absent.
    let trailing_year = (technical..tokens.len()).find_map(|i| {
        if ids.skip_indices.contains(&i) {
            return None;
        }
        number(tokens[i]).filter(|y| (1870..=2199).contains(y))
    });
    // Only use an ID token as the title boundary when every token between it and technical
    // metadata is also an ID token; interior IDs (`The {tmdb-603} Matrix 1080p`) keep later words.
    let (boundary, identity_end) = match ids.first_index {
        Some(id_idx)
            if id_idx < technical && (id_idx..technical).all(|k| ids.skip_indices.contains(&k)) =>
        {
            (id_idx, technical)
        }
        _ => (technical, technical),
    };
    Ok(MovieIdentity {
        boundary,
        identity_end,
        year: trailing_year,
        imdb_id: ids.imdb_id,
        tmdb_id: ids.tmdb_id,
        skip_title_indices: ids.skip_indices,
        allow_missing_title: has_id,
    })
}
