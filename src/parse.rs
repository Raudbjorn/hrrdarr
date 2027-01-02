//! Read-only "how would this release title or path parse and match" diagnostic. No writes,
//! no filesystem access, ever.
//!
//! Calls the same `crate::search::parser::parse`/`normalize`, `crate::metadata::scene`
//! alias catalog, `crate::search::downloaded` episode resolvers, and `crate::custom_formats`
//! scorer that the real decision engine uses.
use crate::{
    api::MediaDomain,
    db::Database,
    metadata::scene,
    search::{
        downloaded::{absolute_range_candidates, daily_candidates},
        parser::{self, Numbering, ParsedRelease},
    },
};
use axum::{
    Json, Router,
    extract::{Query, State, rejection::QueryRejection},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::get,
};
use libsql::{Connection, params};
use serde::{Deserialize, Serialize};
use std::{collections::HashMap, sync::Arc};

const SCAN_LIMIT: i64 = 10_000;
const EPISODE_LIMIT: i64 = 1_000;
const ALIAS_LIMIT: i64 = 50_000;
const MAX_PATH_BYTES: usize = 4096;

#[derive(Debug)]
struct Error(StatusCode, &'static str, &'static str);
type Result<T> = std::result::Result<T, Error>;
impl IntoResponse for Error {
    fn into_response(self) -> Response {
        (
            self.0,
            Json(crate::api::ApiErrorEnvelope::new(self.1, self.2)),
        )
            .into_response()
    }
}
impl From<crate::search::SearchError> for Error {
    fn from(error: crate::search::SearchError) -> Self {
        Error(
            StatusCode::INTERNAL_SERVER_ERROR,
            error.0,
            "Episode match could not be resolved",
        )
    }
}
impl From<libsql::Error> for Error {
    fn from(_: libsql::Error) -> Self {
        Self(
            StatusCode::INTERNAL_SERVER_ERROR,
            "database_error",
            "Parse diagnostic lookup failed",
        )
    }
}
fn bad(message: &'static str) -> Error {
    Error(StatusCode::BAD_REQUEST, "invalid_request", message)
}
fn scan_limit() -> Error {
    Error(
        StatusCode::INTERNAL_SERVER_ERROR,
        "library_match_limit",
        "Too many library rows to scan for a diagnostic match",
    )
}

#[derive(Debug, Deserialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
pub struct ParseQuery {
    #[serde(default)]
    #[ts(optional)]
    pub title: Option<String>,
    #[serde(default)]
    #[ts(optional)]
    pub path: Option<String>,
}

enum ParseInput {
    Title(String),
    Path(String),
}

fn parse_input(
    query: std::result::Result<Query<ParseQuery>, QueryRejection>,
) -> Result<ParseInput> {
    let q = query
        .map_err(|_| bad("Query must include either a title or path parameter"))?
        .0;
    match (q.title, q.path) {
        (Some(title), None) => {
            if title.is_empty() {
                return Err(bad("title must not be empty"));
            }
            Ok(ParseInput::Title(title))
        }
        (None, Some(path)) => {
            if path.trim().is_empty() {
                return Err(bad("path must not be empty"));
            }
            Ok(ParseInput::Path(path))
        }
        _ => Err(bad("Query must include exactly one of title or path")),
    }
}

#[derive(Clone, Debug, Serialize, ts_rs::TS)]
pub struct MatchedSeries {
    pub id: i64,
    pub title: String,
}
#[derive(Debug, Serialize, ts_rs::TS)]
pub struct MatchedEpisode {
    pub id: i64,
    pub season: i64,
    pub number: i64,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, ts_rs::TS)]
pub struct MatchedCustomFormat {
    pub id: i64,
    pub name: String,
    pub score: i64,
}
#[derive(Debug, Serialize, ts_rs::TS)]
pub struct TvParseResult {
    pub title: String,
    pub parsed: Option<ParsedRelease>,
    pub series: Option<MatchedSeries>,
    pub episodes: Vec<MatchedEpisode>,
    pub languages: Vec<String>,
    pub custom_formats: Vec<MatchedCustomFormat>,
    pub custom_format_score: i64,
}
#[derive(Clone, Debug, Serialize, ts_rs::TS)]
pub struct MatchedMovie {
    pub id: i64,
    pub title: String,
    pub year: Option<i64>,
}
#[derive(Debug, Serialize, ts_rs::TS)]
pub struct MovieParseResult {
    pub title: String,
    pub parsed: Option<ParsedRelease>,
    pub movie: Option<MatchedMovie>,
    pub languages: Vec<String>,
    pub custom_formats: Vec<MatchedCustomFormat>,
    pub custom_format_score: i64,
}

struct ParsedPathContext {
    effective_title: String,
    filename: Option<String>,
    parsed: ParsedRelease,
}

fn strip_media_extension(leaf: &str) -> &str {
    match leaf.rsplit_once('.') {
        Some((stem, ext))
            if !stem.is_empty()
                && matches!(
                    ext.to_ascii_lowercase().as_str(),
                    "mkv"
                        | "mp4"
                        | "avi"
                        | "m4v"
                        | "mov"
                        | "ts"
                        | "webm"
                        | "wmv"
                        | "flv"
                        | "mpg"
                        | "mpeg"
                        | "m2ts"
                        | "iso"
                        | "nfo"
                        | "srt"
                ) =>
        {
            stem
        }
        _ => leaf,
    }
}

fn is_season_folder(segment: &str) -> Option<i64> {
    let lower = segment.trim().to_ascii_lowercase();
    if lower == "specials" {
        return Some(0);
    }
    let digits = lower.strip_prefix("season").map(str::trim).or_else(|| {
        lower
            .strip_prefix('s')
            .filter(|rest| rest.bytes().all(|b| b.is_ascii_digit()))
    })?;
    if !digits.is_empty() && digits.len() <= 4 && digits.bytes().all(|b| b.is_ascii_digit()) {
        return digits.parse::<i64>().ok();
    }
    None
}

fn enrich_from_parent(parsed: &mut ParsedRelease, parent: &ParsedRelease) {
    let same_or_empty = parsed.title.is_empty()
        || (!parent.title.is_empty()
            && parser::normalize(&parsed.title) == parser::normalize(&parent.title));
    let years_compatible = match (parsed.year, parent.year) {
        (Some(a), Some(b)) => a == b,
        _ => true,
    };
    let ids_compatible = parsed
        .tmdb_id
        .zip(parent.tmdb_id)
        .is_none_or(|(a, b)| a == b)
        && parsed
            .imdb_id
            .as_deref()
            .zip(parent.imdb_id.as_deref())
            .is_none_or(|(a, b)| a.eq_ignore_ascii_case(b));
    if same_or_empty && years_compatible && ids_compatible {
        if parsed.year.is_none() {
            parsed.year = parent.year;
        }
        if parsed.imdb_id.is_none() {
            parsed.imdb_id.clone_from(&parent.imdb_id);
        }
        if parsed.tmdb_id.is_none() {
            parsed.tmdb_id = parent.tmdb_id;
        }
    }
    if parsed.quality_name.is_none() {
        parsed.quality_name.clone_from(&parent.quality_name);
    }
    if parsed.edition.is_none() {
        parsed.edition.clone_from(&parent.edition);
    }
    if !parsed.revision_marker && parent.revision_marker {
        parsed.revision.clone_from(&parent.revision);
        parsed.revision_marker = true;
    }
    if parsed.video_codec.is_none() {
        parsed.video_codec.clone_from(&parent.video_codec);
    }
    if parsed.audio_codec.is_none() {
        parsed.audio_codec.clone_from(&parent.audio_codec);
    }
    for lang in &parent.languages {
        if !parsed.languages.contains(lang) {
            parsed.languages.push(lang.clone());
        }
    }
}

/// Pure string path parser combining filename and parent/grandparent directory context.
/// Never touches the filesystem; rejects traversal (`..`), NUL/control bytes, or oversized paths.
fn parse_path_string(raw: &str, tv: bool) -> Option<ParsedPathContext> {
    if raw.len() > MAX_PATH_BYTES || raw.chars().any(char::is_control) {
        return None;
    }
    let segments: Vec<&str> = raw
        .split(['/', '\\'])
        .filter(|s| !s.is_empty() && *s != ".")
        .collect();
    if segments.is_empty() || segments.contains(&"..") {
        return None;
    }
    let leaf = *segments.last()?;
    let parents = &segments[..segments.len() - 1];
    let stem = strip_media_extension(leaf);
    let parent = parents.last().copied();
    let grandparent = parents
        .len()
        .checked_sub(2)
        .and_then(|idx| parents.get(idx).copied());

    // 1. Direct filename stem parse; enrich missing technical facts from release parent folder.
    // For movies, defer a generic yearless/ID-less filename (`movie.1080p.BluRay.mkv`) to an
    // identifying parent folder (`Harbor (1982)` / `Harbor {tmdb-101}`) when their titles differ.
    if let Ok(mut parsed) = parser::parse(stem, tv) {
        let defer_to_movie_folder = !tv
            && parsed.year.is_none()
            && parsed.imdb_id.is_none()
            && parsed.tmdb_id.is_none()
            && parent.is_some_and(|dir| {
                parser::parse(dir, false).is_ok_and(|dir_parsed| {
                    (dir_parsed.year.is_some()
                        || dir_parsed.imdb_id.is_some()
                        || dir_parsed.tmdb_id.is_some())
                        && parser::normalize(&parsed.title) != parser::normalize(&dir_parsed.title)
                })
            });
        if !defer_to_movie_folder {
            if let Some(dir) = parent
                && let Ok(parent_parsed) = parser::parse_downloaded(dir, tv)
                && (parser::names_release(dir, tv)
                    || parser::adds_release_facts(dir, Some(&parsed.title), tv))
            {
                enrich_from_parent(&mut parsed, &parent_parsed.parsed);
            }
            return Some(ParsedPathContext {
                effective_title: stem.to_owned(),
                filename: Some(leaf.to_owned()),
                parsed,
            });
        }
    }

    if tv {
        // 2a. Filename carries numbering without series title (e.g. `/tv/Harbor/Season 1/S01E02.1080p.mkv`).
        let series_folder = match (parent, grandparent) {
            (Some(p), Some(gp)) if is_season_folder(p).is_some() => Some(gp),
            (Some(p), _) if is_season_folder(p).is_none() => Some(p),
            _ => None,
        };
        if let Some(folder) = series_folder {
            let folder_title = parser::parse_downloaded(folder, true)
                .ok()
                .map(|p| p.parsed.title)
                .filter(|t| !t.trim().is_empty())
                .unwrap_or_else(|| folder.to_owned());
            let combined = format!("{folder_title} {stem}");
            if let Ok(mut parsed) = parser::parse(&combined, true) {
                if let Some(dir) = parent
                    && let Ok(parent_parsed) = parser::parse_downloaded(dir, true)
                    && (parser::names_release(dir, true)
                        || parser::adds_release_facts(dir, Some(&parsed.title), true))
                {
                    enrich_from_parent(&mut parsed, &parent_parsed.parsed);
                }
                return Some(ParsedPathContext {
                    effective_title: combined,
                    filename: Some(leaf.to_owned()),
                    parsed,
                });
            }
            // Season folder + episode-only filename (e.g. `/tv/Harbor/Season 1/E02.1080p.WEB-DL.mkv`).
            if let Some(season) = parent.and_then(is_season_folder) {
                let with_season = format!("{folder_title} S{season:02} {stem}");
                if let Ok(parsed) = parser::parse(&with_season, true) {
                    return Some(ParsedPathContext {
                        effective_title: with_season,
                        filename: Some(leaf.to_owned()),
                        parsed,
                    });
                }
            }
        }
        // 2b. Obfuscated filename inside a release folder (`/downloads/Harbor.S01E02.1080p.WEB-DL-GRP/abc.mkv`).
        if let Some(dir) = parent
            && let Ok(parsed) = parser::parse(dir, true)
        {
            return Some(ParsedPathContext {
                effective_title: dir.to_owned(),
                filename: Some(leaf.to_owned()),
                parsed,
            });
        }
    } else if let Some(dir) = parent {
        // 2c. Movie folder carries title + year/ID (`/movies/Harbor (1982)/Harbor.1080p.BluRay.mkv`,
        // `/movies/Harbor {tmdb-101}/movie.mkv`, or `/downloads/Harbor.1982.1080p.BluRay-GRP/movie.mkv`).
        if let Ok(mut dir_parsed) = parser::parse(dir, false) {
            if let Ok(file_parsed) = parser::parse_downloaded(stem, false) {
                let mut merged = file_parsed.parsed;
                if merged.title.is_empty()
                    || parser::normalize(&merged.title) != parser::normalize(&dir_parsed.title)
                {
                    enrich_from_parent(&mut dir_parsed, &merged);
                    return Some(ParsedPathContext {
                        effective_title: dir.to_owned(),
                        filename: Some(leaf.to_owned()),
                        parsed: dir_parsed,
                    });
                }
                merged.year = merged.year.or(dir_parsed.year);
                merged.imdb_id = merged.imdb_id.or(dir_parsed.imdb_id.clone());
                merged.tmdb_id = merged.tmdb_id.or(dir_parsed.tmdb_id);
                enrich_from_parent(&mut merged, &dir_parsed);
                return Some(ParsedPathContext {
                    effective_title: format!("{dir} {stem}"),
                    filename: Some(leaf.to_owned()),
                    parsed: merged,
                });
            }
            return Some(ParsedPathContext {
                effective_title: dir.to_owned(),
                filename: Some(leaf.to_owned()),
                parsed: dir_parsed,
            });
        }
    }
    None
}

#[derive(Clone)]
struct MovieEntry {
    movie: MatchedMovie,
    secondary_year: Option<i64>,
    imdb_id: Option<String>,
    tmdb_id: Option<u32>,
}

/// The titles of one domain by their normalized form. Loading reads the whole bounded title
/// list, so callers that match several releases load it once.
pub(crate) struct Titles {
    conn: crate::db::PooledConnection,
    series: HashMap<String, Vec<MatchedSeries>>,
    series_aliases: HashMap<String, Vec<(MatchedSeries, i64, Option<i64>)>>,
    movies: HashMap<String, Vec<MovieEntry>>,
    movie_aliases: HashMap<String, Vec<MovieEntry>>,
    movies_by_imdb: HashMap<String, Vec<MovieEntry>>,
    movies_by_tmdb: HashMap<u32, Vec<MovieEntry>>,
}
impl Titles {
    pub(crate) async fn load(db: &Database, tv: bool) -> std::result::Result<Self, Response> {
        Self::read(db, tv)
            .await
            .map_err(IntoResponse::into_response)
    }
    async fn read(db: &Database, tv: bool) -> Result<Self> {
        let mut titles = Self {
            conn: db.connect().await?,
            series: HashMap::new(),
            series_aliases: HashMap::new(),
            movies: HashMap::new(),
            movie_aliases: HashMap::new(),
            movies_by_imdb: HashMap::new(),
            movies_by_tmdb: HashMap::new(),
        };
        let sql = if tv {
            "SELECT id,title FROM series ORDER BY id LIMIT 10001"
        } else {
            "SELECT m.id,d.title,d.year,d.secondary_year,d.id,d.imdb_id,d.tmdb_id FROM movies m JOIN movie_metadata d ON d.id=m.metadata_id ORDER BY m.id LIMIT 10001"
        };
        let mut series_by_id: HashMap<i64, MatchedSeries> = HashMap::new();
        let mut movies_by_meta: HashMap<i64, Vec<MovieEntry>> = HashMap::new();
        let mut rows = titles.conn.query(sql, ()).await?;
        let mut scanned = 0i64;
        while let Some(row) = rows.next().await? {
            scanned += 1;
            if scanned > SCAN_LIMIT {
                return Err(scan_limit());
            }
            let (id, title) = (row.get(0)?, row.get::<String>(1)?);
            let key = parser::normalize(&title);
            if tv {
                let matched = MatchedSeries { id, title };
                series_by_id.insert(id, matched.clone());
                titles.series.entry(key).or_default().push(matched);
            } else {
                let year = row.get(2)?;
                let secondary_year = row.get(3)?;
                let metadata_id: i64 = row.get(4)?;
                let imdb_id = row
                    .get::<Option<String>>(5)?
                    .map(|s| s.to_ascii_lowercase());
                let tmdb_id = row
                    .get::<Option<i64>>(6)?
                    .and_then(|v| u32::try_from(v).ok());
                let entry = MovieEntry {
                    movie: MatchedMovie { id, title, year },
                    secondary_year,
                    imdb_id: imdb_id.clone(),
                    tmdb_id,
                };
                if let Some(imdb) = imdb_id {
                    titles
                        .movies_by_imdb
                        .entry(imdb)
                        .or_default()
                        .push(entry.clone());
                }
                if let Some(tmdb) = tmdb_id {
                    titles
                        .movies_by_tmdb
                        .entry(tmdb)
                        .or_default()
                        .push(entry.clone());
                }
                titles.movies.entry(key).or_default().push(entry.clone());
                movies_by_meta.entry(metadata_id).or_default().push(entry);
            }
        }
        drop(rows);
        if tv {
            let mut aliases = titles
                .conn
                .query(
                    "SELECT series_id,normalized_alias,scene_season FROM series_scene_aliases ORDER BY id LIMIT ?",
                    [ALIAS_LIMIT + 1],
                )
                .await?;
            let mut alias_scanned = 0i64;
            while let Some(row) = aliases.next().await? {
                alias_scanned += 1;
                if alias_scanned > ALIAS_LIMIT {
                    return Err(scan_limit());
                }
                let series_id: i64 = row.get(0)?;
                let normalized: String = row.get(1)?;
                let scene_season: Option<i64> = row.get(2)?;
                if let Some(series) = series_by_id.get(&series_id) {
                    titles.series_aliases.entry(normalized).or_default().push((
                        series.clone(),
                        series_id,
                        scene_season,
                    ));
                }
            }
        } else {
            let mut aliases = titles
                .conn
                .query(
                    "SELECT metadata_id,title FROM movie_alternative_titles ORDER BY metadata_id,title LIMIT ?",
                    [ALIAS_LIMIT + 1],
                )
                .await?;
            let mut alias_scanned = 0i64;
            while let Some(row) = aliases.next().await? {
                alias_scanned += 1;
                if alias_scanned > ALIAS_LIMIT {
                    return Err(scan_limit());
                }
                let metadata_id: i64 = row.get(0)?;
                let alt_title: String = row.get(1)?;
                let key = parser::normalize(&alt_title);
                if key.is_empty() {
                    continue;
                }
                if let Some(list) = movies_by_meta.get(&metadata_id) {
                    let bucket = titles.movie_aliases.entry(key).or_default();
                    for item in list {
                        if !bucket.iter().any(|m| m.movie.id == item.movie.id) {
                            bucket.push(item.clone());
                        }
                    }
                }
            }
        }
        Ok(titles)
    }

    /// Matches primary `series.title` first, then `series_scene_aliases` (respecting `scene_season`).
    /// Never picks arbitrarily when multiple distinct series match.
    fn match_series(&self, parsed: &ParsedRelease) -> Option<MatchedSeries> {
        let key = parser::normalize(&parsed.title);
        if let Some(primary) = self.series.get(&key) {
            return match primary.as_slice() {
                [only] => Some(only.clone()),
                _ => None,
            };
        }
        let release_season = match &parsed.numbering {
            Some(
                Numbering::Episodes { season, .. }
                | Numbering::SplitEpisode { season, .. }
                | Numbering::Season { season }
                | Numbering::PartialSeason { season, .. },
            ) => Some(*season),
            Some(Numbering::MultiSeason { seasons, .. }) => seasons.first().copied(),
            _ => None,
        };
        let entries = self.series_aliases.get(&key)?;
        scene::select_alias_match(entries, release_season)
    }

    fn entry_ids_agree(entry: &MovieEntry, parsed: &ParsedRelease) -> bool {
        parsed
            .tmdb_id
            .is_none_or(|id| entry.tmdb_id.is_none_or(|stored| stored == id))
            && parsed
                .imdb_id
                .as_deref()
                .is_none_or(|id| entry.imdb_id.as_deref().is_none_or(|stored| stored == id))
    }

    fn disambiguate_movies(matches: &[MovieEntry], parsed: &ParsedRelease) -> Option<MatchedMovie> {
        let eligible: Vec<&MovieEntry> = matches
            .iter()
            .filter(|entry| Self::entry_ids_agree(entry, parsed))
            .collect();
        if let [only] = eligible.as_slice() {
            return Some(only.movie.clone());
        }
        let parsed_year = parsed.year?;
        let mut by_year = eligible.into_iter().filter(|entry| {
            entry.movie.year == Some(parsed_year) || entry.secondary_year == Some(parsed_year)
        });
        let first = by_year.next()?;
        by_year.next().is_none().then(|| first.movie.clone())
    }

    fn match_movie(&self, parsed: &ParsedRelease) -> Option<MatchedMovie> {
        let tmdb_list = parsed.tmdb_id.and_then(|id| self.movies_by_tmdb.get(&id));
        let imdb_list = parsed
            .imdb_id
            .as_deref()
            .and_then(|id| self.movies_by_imdb.get(&id.to_ascii_lowercase()));
        let tmdb_hit = tmdb_list.and_then(|list| match list.as_slice() {
            [only] if Self::entry_ids_agree(only, parsed) => Some(only.movie.clone()),
            _ => None,
        });
        let imdb_hit = imdb_list.and_then(|list| match list.as_slice() {
            [only] if Self::entry_ids_agree(only, parsed) => Some(only.movie.clone()),
            _ => None,
        });
        match (tmdb_hit, imdb_hit) {
            (Some(a), Some(b)) => return (a.id == b.id).then_some(a),
            (Some(hit), None) if imdb_list.is_none() => return Some(hit),
            (None, Some(hit)) if tmdb_list.is_none() => return Some(hit),
            (None, None) if tmdb_list.is_none() && imdb_list.is_none() => {}
            _ => return None,
        }
        let key = parser::normalize(&parsed.title);
        if key.is_empty() {
            return None;
        }
        if let Some(matches) = self.movies.get(&key) {
            return Self::disambiguate_movies(matches, parsed);
        }
        let aliases = self.movie_aliases.get(&key)?;
        Self::disambiguate_movies(aliases, parsed)
    }

    async fn score_custom_formats(
        &self,
        media: MediaDomain,
        effective_title: &str,
        filename: Option<&str>,
        parsed: &ParsedRelease,
        matched_id: Option<i64>,
    ) -> Result<(Vec<MatchedCustomFormat>, i64)> {
        let tv = matches!(media, MediaDomain::Tv);
        let formats = match crate::custom_formats::catalog(&self.conn, media).await {
            Ok(list) => list,
            Err(_) => return Ok((Vec::new(), 0)),
        };
        if formats.is_empty() {
            return Ok((Vec::new(), 0));
        }
        let mut evidence = crate::custom_formats::parsed(effective_title, parsed, tv, None);
        if let Some(name) = filename {
            evidence.filename = Some(name.to_owned());
        }
        let parsed_langs = parser::parse_language_ids(
            effective_title,
            parsed.technical_start.unwrap_or(effective_title.len()),
            tv,
        );
        if !parsed_langs.is_empty() {
            let langs = evidence.languages.get_or_insert_with(Vec::new);
            for id in parsed_langs {
                if !langs.contains(&id) {
                    langs.push(id);
                }
            }
        }
        crate::custom_formats::populate_quality(
            &self.conn,
            &mut evidence,
            parsed.quality_name.as_deref(),
            tv,
        )
        .await?;
        let (profile_id, original_language) = match matched_id {
            Some(id) if tv => {
                let row = self
                    .conn
                    .query(
                        "SELECT l.quality_profile_id,s.original_language FROM series s
                         LEFT JOIN library_settings l ON l.series_id=s.id AND l.media_type='tv'
                         WHERE s.id=?",
                        [id],
                    )
                    .await?
                    .next()
                    .await?;
                match row {
                    Some(r) => (r.get::<Option<i64>>(0)?, r.get::<Option<i64>>(1)?),
                    None => (None, None),
                }
            }
            Some(id) => {
                let row = self
                    .conn
                    .query(
                        "SELECT l.quality_profile_id,d.original_language FROM movies m
                         JOIN movie_metadata d ON d.id=m.metadata_id
                         LEFT JOIN library_settings l ON l.movie_id=m.id AND l.media_type='movies'
                         WHERE m.id=?",
                        [id],
                    )
                    .await?
                    .next()
                    .await?;
                match row {
                    Some(r) => (r.get::<Option<i64>>(0)?, r.get::<Option<i64>>(1)?),
                    None => (None, None),
                }
            }
            None => (None, None),
        };
        if !tv || evidence.languages.is_none() {
            crate::custom_formats::assume_original(&mut evidence.languages, original_language);
        }
        let format_items = if let Some(pid) = profile_id {
            crate::quality_profiles::fetch(&self.conn, crate::search::domain(media), pid)
                .await
                .ok()
                .and_then(|p| p.policy)
                .map(|p| p.format_items)
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        let format_scores: HashMap<i64, i64> = format_items
            .iter()
            .map(|item| (item.format_id, i64::from(item.score)))
            .collect();
        let scored = crate::custom_formats::score(
            &formats,
            media,
            evidence,
            original_language,
            format_items,
            false,
        )
        .await?;
        let matched_formats = scored
            .format_ids
            .iter()
            .filter_map(|id| {
                formats
                    .iter()
                    .find(|f| f.id == *id)
                    .map(|f| MatchedCustomFormat {
                        id: f.id,
                        name: f.definition.name.clone(),
                        score: format_scores.get(&f.id).copied().unwrap_or(0),
                    })
            })
            .collect();
        Ok((matched_formats, scored.score))
    }

    async fn parse_tv_context(
        &self,
        title: String,
        effective_title: &str,
        filename: Option<&str>,
        parsed: ParsedRelease,
    ) -> Result<TvParseResult> {
        let series = self.match_series(&parsed);
        let mut episodes = Vec::new();
        if let (Some(matched), Some(numbering)) = (&series, &parsed.numbering) {
            episodes = match_episodes(&self.conn, matched.id, numbering).await?;
        }
        let (custom_formats, custom_format_score) = self
            .score_custom_formats(
                MediaDomain::Tv,
                effective_title,
                filename,
                &parsed,
                series.as_ref().map(|s| s.id),
            )
            .await?;
        Ok(TvParseResult {
            title,
            languages: parsed.languages.clone(),
            parsed: Some(parsed),
            series,
            episodes,
            custom_formats,
            custom_format_score,
        })
    }

    async fn parse_movie_context(
        &self,
        title: String,
        effective_title: &str,
        filename: Option<&str>,
        parsed: ParsedRelease,
    ) -> Result<MovieParseResult> {
        let movie = self.match_movie(&parsed);
        let (custom_formats, custom_format_score) = self
            .score_custom_formats(
                MediaDomain::Movies,
                effective_title,
                filename,
                &parsed,
                movie.as_ref().map(|m| m.id),
            )
            .await?;
        Ok(MovieParseResult {
            title,
            languages: parsed.languages.clone(),
            parsed: Some(parsed),
            movie,
            custom_formats,
            custom_format_score,
        })
    }

    pub(crate) async fn tv(&self, title: String) -> std::result::Result<TvParseResult, Response> {
        match parser::parse(&title, true) {
            Ok(parsed) => {
                let effective = title.clone();
                self.parse_tv_context(title, &effective, None, parsed)
                    .await
                    .map_err(IntoResponse::into_response)
            }
            Err(_) => Ok(TvParseResult::unparsed(title)),
        }
    }

    pub(crate) async fn movie(
        &self,
        title: String,
    ) -> std::result::Result<MovieParseResult, Response> {
        match parser::parse(&title, false) {
            Ok(parsed) => self
                .parse_movie_context(title.clone(), &title, None, parsed)
                .await
                .map_err(IntoResponse::into_response),
            Err(_) => Ok(MovieParseResult::unparsed(title)),
        }
    }
}
impl TvParseResult {
    fn unparsed(title: String) -> Self {
        Self {
            title,
            parsed: None,
            series: None,
            episodes: Vec::new(),
            languages: Vec::new(),
            custom_formats: Vec::new(),
            custom_format_score: 0,
        }
    }
}
impl MovieParseResult {
    fn unparsed(title: String) -> Self {
        Self {
            title,
            parsed: None,
            movie: None,
            languages: Vec::new(),
            custom_formats: Vec::new(),
            custom_format_score: 0,
        }
    }
}
/// Resolves every numbering kind through the resolvers `search::decision` and the
/// downloaded-file matcher already share, so this diagnostic cannot disagree with a real
/// grab decision. A coordinate that resolves to no episode, or only through an unverified
/// scene override, stays unresolved rather than being guessed; more than one episode that
/// shares a resolved coordinate is returned in full instead of picking one.
async fn match_episodes(
    conn: &Connection,
    series_id: i64,
    numbering: &Numbering,
) -> Result<Vec<MatchedEpisode>> {
    let settings = conn
        .query(
            "SELECT series_type,use_scene_numbering FROM library_settings WHERE series_id=? AND media_type='tv'",
            [series_id],
        )
        .await?
        .next()
        .await?;
    let (series_type, scene) = match settings {
        Some(row) => (
            row.get::<Option<String>>(0)?,
            row.get::<Option<i64>>(1)? == Some(1),
        ),
        None => (None, false),
    };
    let (season, wanted) = match numbering {
        Numbering::Episodes { season, episodes } => (*season, Some(episodes.as_slice())),
        Numbering::SplitEpisode {
            season, episode, ..
        } => (*season, Some(std::slice::from_ref(episode))),
        Numbering::Season { season } => (*season, None),
        Numbering::PartialSeason { .. } | Numbering::MultiSeason { .. } => {
            return Ok(Vec::new());
        }
        Numbering::Daily { date, .. } => {
            if !matches!(series_type.as_deref(), Some(kind) if kind != "standard") {
                return Ok(Vec::new());
            }
            return episodes_by_id(
                conn,
                series_id,
                daily_candidates(conn, series_id, date).await?,
            )
            .await;
        }
        Numbering::Absolute {
            episodes,
            special_episode,
        } => {
            if episodes.is_empty() && special_episode.is_some() {
                return Ok(Vec::new());
            }
            let by_ep = absolute_range_candidates(conn, series_id, scene, episodes).await?;
            let mut ids = Vec::new();
            for episode in episodes {
                let Some(hits) = by_ep.get(episode) else {
                    return Ok(Vec::new());
                };
                if hits.unverified_scene || hits.ids.is_empty() {
                    return Ok(Vec::new());
                }
                for id in &hits.ids {
                    if !ids.contains(id) {
                        ids.push(*id);
                    }
                }
            }
            return episodes_by_id(conn, series_id, ids).await;
        }
    };
    // A scene-numbered series is matched only through its scene coordinates.
    let (season_column, number_column) = if scene {
        ("scene_season_number", "scene_episode_number")
    } else {
        ("season", "number")
    };
    let mut rows = conn
        .query(
            &format!(
                "SELECT id,season,number,{number_column},unverified_scene_numbering FROM episodes
                 WHERE series_id=? AND {season_column}=? ORDER BY number LIMIT 1001"
            ),
            params![series_id, season],
        )
        .await?;
    let mut result = Vec::new();
    let mut unverified = false;
    let mut scanned = 0i64;
    while let Some(row) = rows.next().await? {
        scanned += 1;
        if scanned > EPISODE_LIMIT {
            return Err(scan_limit());
        }
        let number: Option<i64> = if scene {
            row.get(3)?
        } else {
            Some(row.get(2)?)
        };
        if number.is_some_and(|n| wanted.is_none_or(|numbers| numbers.contains(&n))) {
            unverified |= scene && row.get::<Option<i64>>(4)? == Some(1);
            result.push(MatchedEpisode {
                id: row.get(0)?,
                season: row.get(1)?,
                number: row.get(2)?,
            });
        }
    }
    if unverified {
        return Ok(Vec::new());
    }
    // Always combine persisted coordinate-table matches (`scene` + `scene_2`) with primary
    // column matches so multi-episode or shared coordinates are never suppressed by a primary hit.
    if scene {
        let mut seen: std::collections::BTreeSet<i64> = result.iter().map(|e| e.id).collect();
        if let Some(numbers) = wanted {
            for &ep_num in numbers {
                for (id, tvdb_season, tvdb_ep, is_unverified) in
                    crate::metadata::scene_cloud::resolve_scene_episodes(
                        conn, series_id, season, ep_num,
                    )
                    .await?
                {
                    if is_unverified {
                        return Ok(Vec::new());
                    }
                    if seen.insert(id) {
                        result.push(MatchedEpisode {
                            id,
                            season: tvdb_season,
                            number: tvdb_ep,
                        });
                    }
                }
            }
        } else {
            let mut rows = conn
                .query(
                    "SELECT DISTINCT e.id,e.season,e.number,coalesce(e.unverified_scene_numbering,0)
                     FROM series_scene_coordinates sc
                     JOIN episodes e ON e.series_id=sc.series_id AND e.season=sc.tvdb_season AND e.number=sc.tvdb_episode
                     WHERE sc.series_id=?1 AND sc.scene_season=?2
                     ORDER BY e.season,e.number LIMIT 1001",
                    params![series_id, season],
                )
                .await?;
            while let Some(row) = rows.next().await? {
                if row.get::<i64>(3)? == 1 {
                    return Ok(Vec::new());
                }
                let id = row.get::<i64>(0)?;
                if seen.insert(id) {
                    result.push(MatchedEpisode {
                        id,
                        season: row.get(1)?,
                        number: row.get(2)?,
                    });
                }
            }
        }
        result.sort_by_key(|e| (e.season, e.number, e.id));
    }
    Ok(result)
}
async fn episodes_by_id(
    conn: &Connection,
    series_id: i64,
    ids: Vec<i64>,
) -> Result<Vec<MatchedEpisode>> {
    let body = serde_json::to_string(&ids).map_err(|_| scan_limit())?;
    let mut rows = conn
        .query(
            "SELECT e.id,e.season,e.number FROM episodes e JOIN json_each(?1) j ON e.id=j.value
             WHERE e.series_id=?2 ORDER BY e.id LIMIT 1001",
            params![body, series_id],
        )
        .await?;
    let mut result = Vec::new();
    while let Some(row) = rows.next().await? {
        if result.len() as i64 >= EPISODE_LIMIT {
            return Err(scan_limit());
        }
        result.push(MatchedEpisode {
            id: row.get(0)?,
            season: row.get(1)?,
            number: row.get(2)?,
        });
    }
    Ok(result)
}

#[derive(Clone)]
struct Context {
    db: Arc<Database>,
}
pub fn router(db: Arc<Database>) -> Router {
    Router::new()
        .route("/api/v1/tv/parse", get(parse_tv))
        .route("/api/v1/movies/parse", get(parse_movies))
        .with_state(Context { db })
}
async fn parse_tv(
    State(ctx): State<Context>,
    query: std::result::Result<Query<ParseQuery>, QueryRejection>,
) -> Result<Json<TvParseResult>> {
    match parse_input(query)? {
        ParseInput::Title(title) => Ok(Json(match parser::parse(&title, true) {
            Ok(parsed) => {
                let effective = title.clone();
                Titles::read(&ctx.db, true)
                    .await?
                    .parse_tv_context(title, &effective, None, parsed)
                    .await?
            }
            Err(_) => TvParseResult::unparsed(title),
        })),
        ParseInput::Path(path) => Ok(Json(match parse_path_string(&path, true) {
            Some(parsed_path) => {
                Titles::read(&ctx.db, true)
                    .await?
                    .parse_tv_context(
                        path,
                        &parsed_path.effective_title,
                        parsed_path.filename.as_deref(),
                        parsed_path.parsed,
                    )
                    .await?
            }
            None => TvParseResult::unparsed(path),
        })),
    }
}
async fn parse_movies(
    State(ctx): State<Context>,
    query: std::result::Result<Query<ParseQuery>, QueryRejection>,
) -> Result<Json<MovieParseResult>> {
    match parse_input(query)? {
        ParseInput::Title(title) => Ok(Json(match parser::parse(&title, false) {
            Ok(parsed) => {
                let effective = title.clone();
                Titles::read(&ctx.db, false)
                    .await?
                    .parse_movie_context(title, &effective, None, parsed)
                    .await?
            }
            Err(_) => MovieParseResult::unparsed(title),
        })),
        ParseInput::Path(path) => Ok(Json(match parse_path_string(&path, false) {
            Some(parsed_path) => {
                Titles::read(&ctx.db, false)
                    .await?
                    .parse_movie_context(
                        path,
                        &parsed_path.effective_title,
                        parsed_path.filename.as_deref(),
                        parsed_path.parsed,
                    )
                    .await?
            }
            None => MovieParseResult::unparsed(path),
        })),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::extract::Query as Q;
    use std::path::PathBuf;

    struct Sandbox(PathBuf);
    impl Sandbox {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!("hrrdarr-parse-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir(&path).unwrap();
            Self(path)
        }
    }
    impl Drop for Sandbox {
        fn drop(&mut self) {
            std::fs::remove_dir_all(&self.0).unwrap();
        }
    }
    async fn ctx() -> (Sandbox, Context) {
        let sandbox = Sandbox::new();
        let db = Arc::new(Database::open_local(sandbox.0.join("db")).await.unwrap());
        (sandbox, Context { db })
    }
    fn q_title(title: &str) -> Q<ParseQuery> {
        Q(ParseQuery {
            title: Some(title.into()),
            path: None,
        })
    }
    fn q_path(path: &str) -> Q<ParseQuery> {
        Q(ParseQuery {
            title: None,
            path: Some(path.into()),
        })
    }

    #[tokio::test]
    async fn tv_parse_matches_series_and_episode() {
        let (_s, ctx) = ctx().await;
        let c = ctx.db.connect().await.unwrap();
        c.execute_batch("INSERT INTO series(id,title,path) VALUES(1,'Harbor','/tv/harbor');INSERT INTO seasons(series_id,number) VALUES(1,1);INSERT INTO episodes(id,series_id,season,number,title) VALUES(1,1,1,2,'Two');").await.unwrap();
        let result = parse_tv(State(ctx), Ok(q_title("Harbor.S01E02.1080p.WEB-DL")))
            .await
            .unwrap()
            .0;
        assert!(result.parsed.is_some());
        let series = result.series.unwrap();
        assert_eq!(series.id, 1);
        assert_eq!(series.title, "Harbor");
        assert_eq!(result.episodes.len(), 1);
        assert_eq!(result.episodes[0].id, 1);
        assert_eq!(result.episodes[0].season, 1);
        assert_eq!(result.episodes[0].number, 2);
    }

    #[tokio::test]
    async fn tv_parse_matches_scene_aliases_and_path_mode() {
        let (_s, ctx) = ctx().await;
        let c = ctx.db.connect().await.unwrap();
        c.execute_batch(
            "INSERT INTO series(id,title,path) VALUES(1,'Harbor','/tv/harbor'),(2,'Beacon','/tv/beacon');
             INSERT INTO seasons(series_id,number) VALUES(1,1),(1,2),(2,1);
             INSERT INTO episodes(id,series_id,season,number,title) VALUES(1,1,1,2,'Two'),(2,1,2,3,'Three'),(3,2,1,1,'One');
             INSERT INTO series_scene_aliases(series_id,alias,normalized_alias,scene_season,source) VALUES
                (1,'Harbor Alt','harboralt',-1,'xem'),
                (1,'Shared Name','sharedname',2,'xem'),
                (2,'Shared Name','sharedname',1,'xem');",
        )
        .await
        .unwrap();
        let alt = parse_tv(
            State(ctx.clone()),
            Ok(q_title("Harbor.Alt.S01E02.1080p.WEB-DL")),
        )
        .await
        .unwrap()
        .0;
        assert_eq!(alt.series.unwrap().id, 1);
        assert_eq!(alt.episodes[0].id, 1);

        let s2 = parse_tv(
            State(ctx.clone()),
            Ok(q_title("Shared.Name.S02E03.1080p.WEB-DL")),
        )
        .await
        .unwrap()
        .0;
        assert_eq!(s2.series.unwrap().id, 1);
        assert_eq!(s2.episodes[0].id, 2);

        let s1 = parse_tv(
            State(ctx.clone()),
            Ok(q_title("Shared.Name.S01E01.1080p.WEB-DL")),
        )
        .await
        .unwrap()
        .0;
        assert_eq!(s1.series.unwrap().id, 2);
        assert_eq!(s1.episodes[0].id, 3);

        let path_match = parse_tv(
            State(ctx.clone()),
            Ok(q_path("/tv/Harbor/Season 01/S01E02.1080p.WEB-DL.x265.mkv")),
        )
        .await
        .unwrap()
        .0;
        assert_eq!(path_match.series.unwrap().id, 1);
        assert_eq!(path_match.episodes[0].id, 1);
        assert_eq!(
            path_match.parsed.as_ref().unwrap().video_codec.as_deref(),
            Some("x265")
        );

        let traversal = parse_tv(State(ctx), Ok(q_path("/tv/../Harbor/S01E02.mkv")))
            .await
            .unwrap()
            .0;
        assert!(traversal.parsed.is_none());
    }

    #[tokio::test]
    async fn tv_parse_succeeds_with_no_library_match() {
        let (_s, ctx) = ctx().await;
        let result = parse_tv(State(ctx), Ok(q_title("Harbor.S01E02.1080p.WEB-DL")))
            .await
            .unwrap()
            .0;
        assert!(result.parsed.is_some());
        assert!(result.series.is_none());
        assert!(result.episodes.is_empty());
    }

    #[tokio::test]
    async fn tv_parse_ambiguous_series_title_resolves_to_no_match() {
        let (_s, ctx) = ctx().await;
        let c = ctx.db.connect().await.unwrap();
        c.execute_batch(
            "INSERT INTO series(id,title,path) VALUES(1,'Harbor','/tv/a'),(2,'Harbor','/tv/b');",
        )
        .await
        .unwrap();
        let result = parse_tv(State(ctx), Ok(q_title("Harbor.S01E02.1080p.WEB-DL")))
            .await
            .unwrap()
            .0;
        assert!(result.series.is_none(), "must not pick either arbitrarily");
        assert!(result.episodes.is_empty());
    }

    #[tokio::test]
    async fn tv_parse_daily_absolute_and_scene_coordinates_follow_the_decision_resolvers() {
        let (_s, ctx) = ctx().await;
        let c = ctx.db.connect().await.unwrap();
        c.execute_batch("INSERT INTO series(id,title,path) VALUES(1,'Harbor','/tv/harbor');INSERT INTO seasons(series_id,number) VALUES(1,1);INSERT INTO episodes(id,series_id,season,number,title) VALUES(1,1,1,23,'Twenty Three');").await.unwrap();
        let resolve = async |title: &str| {
            parse_tv(State(ctx.clone()), Ok(q_title(title)))
                .await
                .unwrap()
                .0
        };
        for title in ["Harbor.2026.09.24.720p.HDTV", "Harbor - 023 1080p WEB-DL"] {
            let result = resolve(title).await;
            assert!(result.parsed.is_some(), "{title}");
            assert!(result.series.is_some(), "{title}");
            assert!(result.episodes.is_empty(), "{title}");
        }
        c.execute_batch("INSERT INTO library_settings(media_type,series_id,series_type,use_scene_numbering) VALUES('tv',1,'daily',0);UPDATE episodes SET air_date='2026-09-24' WHERE id=1;").await.unwrap();
        let daily = resolve("Harbor.2026.09.24.720p.HDTV").await;
        assert_eq!(daily.episodes.len(), 1);
        assert_eq!(daily.episodes[0].id, 1);
        c.execute("UPDATE library_settings SET series_type='standard'", ())
            .await
            .unwrap();
        assert!(
            resolve("Harbor.2026.09.24.720p.HDTV")
                .await
                .episodes
                .is_empty()
        );
        c.execute_batch(
            "UPDATE library_settings SET series_type='anime',use_scene_numbering=1;
             UPDATE episodes SET absolute_episode_number=23,scene_absolute_episode_number=99,
                scene_season_number=6,scene_episode_number=7,unverified_scene_numbering=0;",
        )
        .await
        .unwrap();
        for title in [
            "Harbor - 099 1080p WEB-DL",
            "Harbor - 023 1080p WEB-DL",
            "Harbor.S06E07.1080p.WEB-DL",
        ] {
            let result = resolve(title).await;
            assert_eq!(result.episodes.len(), 1, "{title}");
            assert_eq!(result.episodes[0].id, 1, "{title}");
        }
        assert!(
            resolve("Harbor.S01E23.1080p.WEB-DL")
                .await
                .episodes
                .is_empty()
        );
        c.execute("UPDATE episodes SET unverified_scene_numbering=1", ())
            .await
            .unwrap();
        for title in ["Harbor - 099 1080p WEB-DL", "Harbor.S06E07.1080p.WEB-DL"] {
            assert!(resolve(title).await.episodes.is_empty(), "{title}");
        }
    }

    #[tokio::test]
    async fn tv_parse_failure_returns_title_only() {
        let (_s, ctx) = ctx().await;
        let result = parse_tv(State(ctx), Ok(q_title("Harbor 1080p WEB-DL")))
            .await
            .unwrap()
            .0;
        assert_eq!(result.title, "Harbor 1080p WEB-DL");
        assert!(result.parsed.is_none());
        assert!(result.series.is_none());
        assert!(result.episodes.is_empty());
    }

    #[tokio::test]
    async fn tv_empty_title_is_a_clean_400() {
        let (_s, ctx) = ctx().await;
        let err = parse_tv(State(ctx), Ok(q_title(""))).await.unwrap_err();
        assert_eq!(err.0, StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn movie_parse_matches_by_title_and_year() {
        let (_s, ctx) = ctx().await;
        let c = ctx.db.connect().await.unwrap();
        c.execute_batch("INSERT INTO movie_metadata(id,title,year) VALUES(1,'Harbor',1982);INSERT INTO movies(id,metadata_id,path) VALUES(1,1,'/movies/harbor');").await.unwrap();
        let result = parse_movies(State(ctx), Ok(q_title("Harbor.1982.1080p.Bluray")))
            .await
            .unwrap()
            .0;
        assert!(result.parsed.is_some());
        let movie = result.movie.unwrap();
        assert_eq!(movie.id, 1);
        assert_eq!(movie.year, Some(1982));
    }

    #[tokio::test]
    async fn movie_parse_succeeds_with_no_library_match() {
        let (_s, ctx) = ctx().await;
        let result = parse_movies(State(ctx), Ok(q_title("Harbor.1982.1080p.Bluray")))
            .await
            .unwrap()
            .0;
        assert!(result.parsed.is_some());
        assert!(result.movie.is_none());
    }

    #[tokio::test]
    async fn movie_year_disambiguates_same_title_candidates() {
        let (_s, ctx) = ctx().await;
        let c = ctx.db.connect().await.unwrap();
        c.execute_batch("INSERT INTO movie_metadata(id,title,year) VALUES(1,'Harbor',1982),(2,'Harbor',2011);INSERT INTO movies(id,metadata_id,path) VALUES(1,1,'/movies/harbor-1982'),(2,2,'/movies/harbor-2011');").await.unwrap();
        let old = parse_movies(State(ctx.clone()), Ok(q_title("Harbor.1982.1080p.Bluray")))
            .await
            .unwrap()
            .0;
        assert_eq!(old.movie.unwrap().id, 1);
        let new = parse_movies(
            State(ctx.clone()),
            Ok(q_title("Harbor.2011.Extended.2160p.WEB-DL")),
        )
        .await
        .unwrap()
        .0;
        assert_eq!(new.movie.unwrap().id, 2);
        let neither = parse_movies(State(ctx), Ok(q_title("Harbor.1999.1080p.Bluray")))
            .await
            .unwrap()
            .0;
        assert!(neither.movie.is_none());
    }

    #[tokio::test]
    async fn movie_same_title_and_year_stays_ambiguous() {
        let (_s, ctx) = ctx().await;
        let c = ctx.db.connect().await.unwrap();
        c.execute_batch("INSERT INTO movie_metadata(id,title,year) VALUES(1,'Harbor',1982),(2,'Harbor',1982);INSERT INTO movies(id,metadata_id,path) VALUES(1,1,'/movies/harbor-a'),(2,2,'/movies/harbor-b');").await.unwrap();
        let result = parse_movies(State(ctx), Ok(q_title("Harbor.1982.1080p.Bluray")))
            .await
            .unwrap()
            .0;
        assert!(
            result.movie.is_none(),
            "must not pick either duplicate arbitrarily"
        );
    }

    #[tokio::test]
    async fn movie_parse_failure_returns_title_only() {
        let (_s, ctx) = ctx().await;
        let result = parse_movies(State(ctx), Ok(q_title("Harbor.S01E02.1080p.WEB-DL")))
            .await
            .unwrap()
            .0;
        assert_eq!(result.title, "Harbor.S01E02.1080p.WEB-DL");
        assert!(result.parsed.is_none());
        assert!(result.movie.is_none());
    }

    #[tokio::test]
    async fn movie_empty_title_is_a_clean_400() {
        let (_s, ctx) = ctx().await;
        let err = parse_movies(State(ctx), Ok(q_title(""))).await.unwrap_err();
        assert_eq!(err.0, StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn missing_or_both_query_params_are_clean_400() {
        let (_s, ctx) = ctx().await;
        let err = parse_tv(
            State(ctx.clone()),
            Ok(Q(ParseQuery {
                title: None,
                path: None,
            })),
        )
        .await
        .unwrap_err();
        assert_eq!(err.0, StatusCode::BAD_REQUEST);
        let err = parse_tv(
            State(ctx),
            Ok(Q(ParseQuery {
                title: Some("a".into()),
                path: Some("/a.mkv".into()),
            })),
        )
        .await
        .unwrap_err();
        assert_eq!(err.0, StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn hostile_oversized_and_control_character_titles_parse_cleanly_to_no_match() {
        let (_s, ctx) = ctx().await;
        for title in [
            "x".repeat(2000),
            format!("Harbor.S01E02.1080p.WEB-DL{}", '\u{0}'),
        ] {
            let result = parse_tv(State(ctx.clone()), Ok(q_title(&title)))
                .await
                .unwrap()
                .0;
            assert_eq!(result.title, title);
            assert!(result.parsed.is_none(), "{title:?}");
            assert!(result.series.is_none());
            assert!(result.episodes.is_empty());
        }
    }

    #[tokio::test]
    async fn movie_path_fallback_parent_year_conflict_and_id_conflict_guards() {
        let (_s, ctx) = ctx().await;
        let c = ctx.db.connect().await.unwrap();
        c.execute_batch(
            "INSERT INTO movie_metadata(id,tmdb_id,imdb_id,title,year) VALUES
                (1,101,'tt0000001','Harbor',1982),
                (2,102,'tt0000002','Harbor',2020),
                (3,NULL,NULL,'Harbor',NULL);
             INSERT INTO movies(id,metadata_id,path) VALUES
                (1,1,'/movies/harbor-1982'),
                (2,2,'/movies/harbor-2020'),
                (3,3,'/movies/harbor-untagged');",
        )
        .await
        .unwrap();

        // Generic yearless filenames inside an identifying movie folder fall back to the folder.
        for path in [
            "/movies/Harbor (1982)/movie.1080p.BluRay.mkv",
            "/movies/Harbor (1982)/abc.1080p.mkv",
        ] {
            let res = parse_movies(State(ctx.clone()), Ok(q_path(path)))
                .await
                .unwrap()
                .0;
            assert_eq!(res.movie.as_ref().map(|m| m.id), Some(1), "{path}");
            assert!(
                res.parsed.as_ref().unwrap().quality_name.is_some(),
                "{path}"
            );
        }

        // Conflicting filename year must NOT inherit parent's external ID.
        let conflict_year = parse_movies(
            State(ctx.clone()),
            Ok(q_path(
                "/movies/Harbor (1982) {tmdb-101}/Harbor.2020.1080p.WEB-DL.mkv",
            )),
        )
        .await
        .unwrap()
        .0;
        assert_eq!(conflict_year.parsed.as_ref().unwrap().year, Some(2020));
        assert_eq!(conflict_year.parsed.as_ref().unwrap().tmdb_id, None);
        assert_eq!(conflict_year.movie.as_ref().map(|m| m.id), Some(2));

        // Conflicting known movie IDs must NOT fall back to an ID-less movie with the same title.
        let conflict_ids = parse_movies(
            State(ctx),
            Ok(q_title("Harbor {tmdb-101} {imdb-tt0000002}")),
        )
        .await
        .unwrap()
        .0;
        assert!(
            conflict_ids.movie.is_none(),
            "conflicting known IDs must never match an unrelated ID-less movie"
        );
    }

    #[tokio::test]
    async fn tv_absolute_range_with_missing_member_returns_no_episodes() {
        let (_s, ctx) = ctx().await;
        let c = ctx.db.connect().await.unwrap();
        c.execute_batch(
            "INSERT INTO series(id,title,path) VALUES(1,'Harbor','/tv/harbor');
             INSERT INTO seasons(series_id,number) VALUES(1,1);
             INSERT INTO episodes(id,series_id,season,number,title,absolute_episode_number) VALUES
                (1,1,1,1,'One',1),
                (3,1,1,3,'Three',3);
             INSERT INTO library_settings(media_type,series_id,series_type,use_scene_numbering)
                VALUES('tv',1,'anime',0);",
        )
        .await
        .unwrap();
        let res = parse_tv(State(ctx), Ok(q_title("[Sub] Harbor - 01-03 [1080p]")))
            .await
            .unwrap()
            .0;
        assert_eq!(res.series.as_ref().map(|s| s.id), Some(1));
        assert!(
            res.episodes.is_empty(),
            "incomplete absolute range must return no episodes: {:?}",
            res.episodes
        );
    }
}
