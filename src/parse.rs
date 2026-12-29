//! Read-only "how would this release title parse and match" diagnostic. No writes, ever.
//!
//! Requirements shape only, read for a single `GET` action per domain from
//! `Sonarr.Api.V3/Parse/ParseController.cs` and `Radarr.Api.V3/Parse/ParseController.cs`
//! (both under `.do-not-commit/`, git-ignored, not committed). This module is an
//! independent implementation: it calls the same `crate::search::parser::parse`/`normalize`
//! primitives the real decision engine (`src/search/decision.rs`) and downloaded-file
//! matcher (`src/search/downloaded.rs`) already use, but its own matching/disambiguation
//! logic and response DTOs are original, not a port. See docs/parse-api.md for the
//! deliberate simplifications versus `decision.rs`.
use crate::db::Database;
use crate::search::{
    downloaded::{absolute_candidates, daily_candidates},
    parser::{self, Numbering, ParsedRelease},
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
    pub title: String,
}
fn title_param(query: std::result::Result<Query<ParseQuery>, QueryRejection>) -> Result<String> {
    let title = query
        .map_err(|_| bad("Query must include a title parameter"))?
        .0
        .title;
    if title.is_empty() {
        return Err(bad("title must not be empty"));
    }
    Ok(title)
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
#[derive(Debug, Serialize, ts_rs::TS)]
pub struct TvParseResult {
    pub title: String,
    pub parsed: Option<ParsedRelease>,
    pub series: Option<MatchedSeries>,
    pub episodes: Vec<MatchedEpisode>,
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
}

/// The titles of one domain by their normalized form. Loading reads the whole bounded title
/// list, so callers that match several releases load it once.
pub(crate) struct Titles {
    conn: crate::db::PooledConnection,
    series: HashMap<String, Vec<MatchedSeries>>,
    movies: HashMap<String, Vec<MatchedMovie>>,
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
            movies: HashMap::new(),
        };
        let sql = if tv {
            "SELECT id,title FROM series ORDER BY id LIMIT 10001"
        } else {
            "SELECT m.id,d.title,d.year FROM movies m JOIN movie_metadata d ON d.id=m.metadata_id ORDER BY m.id LIMIT 10001"
        };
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
                let entry = titles.series.entry(key).or_default();
                entry.push(MatchedSeries { id, title });
            } else {
                let year = row.get(2)?;
                let entry = titles.movies.entry(key).or_default();
                entry.push(MatchedMovie { id, title, year });
            }
        }
        Ok(titles)
    }
    /// Returns `None`, never an arbitrary pick, when zero or more than one series shares the
    /// normalized title (no alias/alternate-title data exists to disambiguate further; see
    /// docs/parse-api.md).
    fn match_series(&self, parsed: &ParsedRelease) -> Option<MatchedSeries> {
        match self
            .series
            .get(&parser::normalize(&parsed.title))?
            .as_slice()
        {
            [only] => Some(only.clone()),
            _ => None,
        }
    }
    /// A single title match is returned regardless of year (a deliberate simplification versus
    /// `search::decision`'s stricter `year`/`secondary_year` check on every candidate, see
    /// docs/parse-api.md). When more than one title matches, `parsed.year` (always present on a
    /// successful movie parse) disambiguates only if it selects exactly one of them; otherwise
    /// the match stays ambiguous and `None` is returned rather than an arbitrary pick.
    fn match_movie(&self, parsed: &ParsedRelease) -> Option<MatchedMovie> {
        let matches = self.movies.get(&parser::normalize(&parsed.title))?;
        if let [only] = matches.as_slice() {
            return Some(only.clone());
        }
        let mut by_year = matches.iter().filter(|movie| movie.year == parsed.year);
        let first = by_year.next()?;
        by_year.next().is_none().then(|| first.clone())
    }
    async fn parse_tv(&self, title: String, parsed: ParsedRelease) -> Result<TvParseResult> {
        let series = self.match_series(&parsed);
        let mut episodes = Vec::new();
        if let (Some(matched), Some(numbering)) = (&series, &parsed.numbering) {
            episodes = match_episodes(&self.conn, matched.id, numbering).await?;
        }
        Ok(TvParseResult {
            title,
            parsed: Some(parsed),
            series,
            episodes,
        })
    }
    pub(crate) async fn tv(&self, title: String) -> std::result::Result<TvParseResult, Response> {
        match parser::parse(&title, true) {
            Ok(parsed) => self
                .parse_tv(title, parsed)
                .await
                .map_err(IntoResponse::into_response),
            Err(_) => Ok(TvParseResult::unparsed(title)),
        }
    }
    pub(crate) fn movie(&self, title: String) -> MovieParseResult {
        let parsed = parser::parse(&title, false).ok();
        let movie = parsed.as_ref().and_then(|parsed| self.match_movie(parsed));
        MovieParseResult {
            title,
            parsed,
            movie,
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
        // Without a configured type the decision engine resolves no daily release and
        // reads the ordinary coordinates; this diagnostic does the same.
        None => (None, false),
    };
    let (season, wanted) = match numbering {
        Numbering::Episodes { season, episodes } => (*season, Some(episodes.as_slice())),
        Numbering::Season { season } => (*season, None),
        Numbering::Daily { date } => {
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
        Numbering::Absolute { episode } => {
            let hits = absolute_candidates(conn, series_id, scene, *episode).await?;
            return if hits.unverified_scene {
                Ok(Vec::new())
            } else {
                episodes_by_id(conn, series_id, hits.ids).await
            };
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
    // An unverified override authorizes no grab decision, so it resolves nothing here.
    if unverified {
        return Ok(Vec::new());
    }
    Ok(result)
}
/// Rows of one series for resolved episode IDs, in ID order. `json_each` keeps the
/// statement static; the bound is the same per-series episode cap as the scan above.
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
    let title = title_param(query)?;
    // A title that does not parse needs no library read.
    Ok(Json(match parser::parse(&title, true) {
        Ok(parsed) => {
            Titles::read(&ctx.db, true)
                .await?
                .parse_tv(title, parsed)
                .await?
        }
        Err(_) => TvParseResult::unparsed(title),
    }))
}
async fn parse_movies(
    State(ctx): State<Context>,
    query: std::result::Result<Query<ParseQuery>, QueryRejection>,
) -> Result<Json<MovieParseResult>> {
    let title = title_param(query)?;
    Ok(Json(match parser::parse(&title, false) {
        Ok(_) => Titles::read(&ctx.db, false).await?.movie(title),
        Err(_) => MovieParseResult {
            title,
            parsed: None,
            movie: None,
        },
    }))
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

    #[tokio::test]
    async fn tv_parse_matches_series_and_episode() {
        let (_s, ctx) = ctx().await;
        let c = ctx.db.connect().await.unwrap();
        c.execute_batch("INSERT INTO series(id,title,path) VALUES(1,'Harbor','/tv/harbor');INSERT INTO seasons(series_id,number) VALUES(1,1);INSERT INTO episodes(id,series_id,season,number,title) VALUES(1,1,1,2,'Two');").await.unwrap();
        let result = parse_tv(
            State(ctx),
            Ok(Q(ParseQuery {
                title: "Harbor.S01E02.1080p.WEB-DL".into(),
            })),
        )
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
    async fn tv_parse_succeeds_with_no_library_match() {
        let (_s, ctx) = ctx().await;
        let result = parse_tv(
            State(ctx),
            Ok(Q(ParseQuery {
                title: "Harbor.S01E02.1080p.WEB-DL".into(),
            })),
        )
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
        let result = parse_tv(
            State(ctx),
            Ok(Q(ParseQuery {
                title: "Harbor.S01E02.1080p.WEB-DL".into(),
            })),
        )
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
            parse_tv(
                State(ctx.clone()),
                Ok(Q(ParseQuery {
                    title: title.into(),
                })),
            )
            .await
            .unwrap()
            .0
        };
        // No configured type, air date or absolute number: nothing can resolve.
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
        // A standard series resolves no daily release, exactly like a grab decision.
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
        // Scene coordinates replace the ordinary ones instead of extending them.
        assert!(
            resolve("Harbor.S01E23.1080p.WEB-DL")
                .await
                .episodes
                .is_empty()
        );
        // An unverified override resolves nothing, here or in a grab decision.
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
        let result = parse_tv(
            State(ctx),
            Ok(Q(ParseQuery {
                title: "Harbor 1080p WEB-DL".into(),
            })),
        )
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
        let err = parse_tv(
            State(ctx),
            Ok(Q(ParseQuery {
                title: String::new(),
            })),
        )
        .await
        .unwrap_err();
        assert_eq!(err.0, StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn movie_parse_matches_by_title_and_year() {
        let (_s, ctx) = ctx().await;
        let c = ctx.db.connect().await.unwrap();
        c.execute_batch("INSERT INTO movie_metadata(id,title,year) VALUES(1,'Harbor',1982);INSERT INTO movies(id,metadata_id,path) VALUES(1,1,'/movies/harbor');").await.unwrap();
        let result = parse_movies(
            State(ctx),
            Ok(Q(ParseQuery {
                title: "Harbor.1982.1080p.Bluray".into(),
            })),
        )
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
        let result = parse_movies(
            State(ctx),
            Ok(Q(ParseQuery {
                title: "Harbor.1982.1080p.Bluray".into(),
            })),
        )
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
        let old = parse_movies(
            State(ctx.clone()),
            Ok(Q(ParseQuery {
                title: "Harbor.1982.1080p.Bluray".into(),
            })),
        )
        .await
        .unwrap()
        .0;
        assert_eq!(old.movie.unwrap().id, 1);
        let new = parse_movies(
            State(ctx.clone()),
            Ok(Q(ParseQuery {
                title: "Harbor.2011.Extended.2160p.WEB-DL".into(),
            })),
        )
        .await
        .unwrap()
        .0;
        assert_eq!(new.movie.unwrap().id, 2);
        // A parsed year matching neither candidate stays an unresolved (not arbitrary) match.
        let neither = parse_movies(
            State(ctx),
            Ok(Q(ParseQuery {
                title: "Harbor.1999.1080p.Bluray".into(),
            })),
        )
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
        let result = parse_movies(
            State(ctx),
            Ok(Q(ParseQuery {
                title: "Harbor.1982.1080p.Bluray".into(),
            })),
        )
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
        let result = parse_movies(
            State(ctx),
            Ok(Q(ParseQuery {
                title: "Harbor.S01E02.1080p.WEB-DL".into(),
            })),
        )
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
        let err = parse_movies(
            State(ctx),
            Ok(Q(ParseQuery {
                title: String::new(),
            })),
        )
        .await
        .unwrap_err();
        assert_eq!(err.0, StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn missing_title_query_param_is_a_clean_400() {
        let (_s, ctx) = ctx().await;
        let rejection = Q::<ParseQuery>::try_from_uri(&"/x".parse().unwrap()).unwrap_err();
        let err = parse_tv(State(ctx), Err(rejection)).await.unwrap_err();
        assert_eq!(err.0, StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn hostile_oversized_and_control_character_titles_parse_cleanly_to_no_match() {
        let (_s, ctx) = ctx().await;
        for title in [
            "x".repeat(2000),
            format!("Harbor.S01E02.1080p.WEB-DL{}", '\u{0}'),
        ] {
            let result = parse_tv(
                State(ctx.clone()),
                Ok(Q(ParseQuery {
                    title: title.clone(),
                })),
            )
            .await
            .unwrap()
            .0;
            assert_eq!(result.title, title);
            assert!(result.parsed.is_none(), "{title:?}");
            assert!(result.series.is_none());
            assert!(result.episodes.is_empty());
        }
    }
}
