//! Paths are declarations unless a selected catalog add explicitly names a local root.
pub(crate) mod covers;
pub mod discovery;
pub(crate) mod display;
pub(crate) use display::{movie_info_language, set_ui_language, ui_interface_language};
mod fields;
mod filters;
use fields::LibrarySort;
pub use filters::{LibraryFilterDelete, LibraryFilterInput, LibrarySavedFilter};
mod episode_order;
mod folder;
pub mod moves;
pub mod refresh;
pub(crate) mod removal;
mod season_revision;
mod sort_title;
use crate::db::Database;
use axum::{
    Json, Router,
    extract::{
        DefaultBodyLimit, Path, Query, RawQuery, State,
        rejection::{JsonRejection, QueryRejection},
    },
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{get, put},
};
use libsql::{Connection, Value, params};
pub use removal::{MembershipRemoval, RemovalOwner};
pub(crate) use removal::{remove_titles, retire_list_movie};
use serde::{Deserialize, Serialize};
pub(crate) use sort_title::sort_title_sql;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};
const MAX_IDS: usize = 200;
const MAX_SEASONS: usize = 1000;
const MAX_RESPONSE: usize = 8 * 1024 * 1024;
#[derive(Debug)]
pub(crate) struct Error(
    pub(crate) StatusCode,
    pub(crate) &'static str,
    pub(crate) &'static str,
);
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
impl From<libsql::Error> for Error {
    fn from(error: libsql::Error) -> Self {
        if crate::db::is_busy(&error) {
            return Self(
                StatusCode::SERVICE_UNAVAILABLE,
                "database_busy",
                "Database is busy. Try again shortly.",
            );
        }
        Self(
            StatusCode::INTERNAL_SERVER_ERROR,
            "database_error",
            "Library operation failed; no partial write committed",
        )
    }
}
fn bad(s: &'static str) -> Error {
    Error(StatusCode::BAD_REQUEST, "invalid_request", s)
}
fn conflict() -> Error {
    Error(
        StatusCode::CONFLICT,
        "library_conflict",
        "Catalog identity or library path conflicts with existing records",
    )
}
fn missing() -> Error {
    Error(
        StatusCode::NOT_FOUND,
        "library_not_found",
        "One or more library records or seasons do not exist",
    )
}
use crate::api::MediaDomain as Domain;
impl Domain {
    fn name(self) -> &'static str {
        if self == Self::Tv { "tv" } else { "movies" }
    }
    pub(crate) fn table(self) -> &'static str {
        if self == Self::Tv { "series" } else { "movies" }
    }
    fn target(self) -> &'static str {
        if self == Self::Tv {
            "series_id"
        } else {
            "movie_id"
        }
    }
}
#[derive(Clone)]
struct Context {
    db: Arc<Database>,
    domain: Domain,
}
pub use crate::api::Change;
pub(crate) use crate::api::change;
#[derive(Clone, Debug, Deserialize, Serialize, ts_rs::TS)]
#[serde(rename_all = "snake_case")]
#[ts(rename = "SeriesType")]
pub enum SeriesType {
    Standard,
    Daily,
    Anime,
}
#[derive(Clone, Debug, Deserialize, Serialize, ts_rs::TS)]
#[serde(rename_all = "snake_case")]
#[ts(rename = "MonitorNewItems")]
pub enum NewItems {
    All,
    None,
}
#[derive(Clone, Debug, Deserialize, Serialize, ts_rs::TS)]
#[serde(rename_all = "snake_case")]
#[ts(rename = "MinimumAvailability")]
pub enum Availability {
    Tba,
    Announced,
    InCinemas,
    Released,
}
#[derive(Clone, Copy, Deserialize, Serialize, ts_rs::TS)]
#[serde(rename_all = "snake_case")]
#[ts(rename = "EpisodeMonitoringPreset")]
pub enum EpisodeMonitor {
    All,
    None,
    Future,
    Recent,
    Missing,
    Existing,
    Pilot,
    FirstSeason,
    LastSeason,
    MonitorSpecials,
    UnmonitorSpecials,
    #[serde(skip)]
    #[ts(skip)]
    Legacy {
        with_files: bool,
        without_files: bool,
    },
}

async fn apply_episode_monitor(c: &Connection, id: i64, mode: EpisodeMonitor) -> Result<()> {
    use EpisodeMonitor::*;
    let predicate = match mode {
        All => "1",
        None => "0",
        Future => "air_date_utc IS NULL OR julianday(air_date_utc)>=julianday('now')",
        Recent => "air_date_utc IS NULL OR julianday(air_date_utc)>=julianday('now','-90 days')",
        Missing => "episode_file_id IS NULL",
        Existing => "episode_file_id IS NOT NULL",
        Pilot => {
            "number=1 AND season=(SELECT min(number) FROM seasons WHERE series_id=?1 AND number>0)"
        }
        FirstSeason => "season=(SELECT min(number) FROM seasons WHERE series_id=?1 AND number>0)",
        LastSeason => "season=(SELECT max(number) FROM seasons WHERE series_id=?1)",
        Legacy {
            with_files,
            without_files,
        } => {
            c.execute(
                "UPDATE episodes SET monitored=CASE
                    WHEN season IN (SELECT number FROM seasons WHERE series_id=?1 AND monitored=0) THEN 0
                    WHEN episode_file_id IS NOT NULL THEN ?2
                    WHEN julianday(air_date_utc)<julianday('now') THEN ?3
                    ELSE monitored END WHERE series_id=?1",
                params![id, i64::from(with_files), i64::from(without_files)],
            ).await?;
            c.execute(
                "UPDATE seasons SET monitored=0 WHERE series_id=?1
                 AND number<(SELECT max(number) FROM seasons WHERE series_id=?1)
                 AND number NOT IN (SELECT season FROM episodes WHERE series_id=?1 AND monitored=1)",
                [id],
            ).await?;
            return Ok(());
        }
        MonitorSpecials | UnmonitorSpecials => {
            let enabled = i64::from(matches!(mode, MonitorSpecials));
            c.execute(
                "UPDATE episodes SET monitored=? WHERE series_id=? AND season=0",
                params![enabled, id],
            )
            .await?;
            c.execute(
                "UPDATE seasons SET monitored=? WHERE series_id=? AND number=0",
                params![enabled, id],
            )
            .await?;
            return Ok(());
        }
    };
    c.execute(&format!("UPDATE episodes SET monitored=CASE WHEN season>0 AND ({predicate}) THEN 1 ELSE 0 END WHERE series_id=?1"),[id]).await?;
    // Pilot opts in one episode without subscribing to newly discovered siblings.
    let reserve_latest = match mode {
        All => true,
        Future => c
            .query(
                "SELECT 1 FROM series WHERE id=? AND status IN ('continuing','upcoming')",
                [id],
            )
            .await?
            .next()
            .await?
            .is_some(),
        _ => false,
    };
    c.execute(
        "UPDATE seasons SET monitored=(
        (?2 AND number>0 AND number=(SELECT max(number) FROM seasons WHERE series_id=?1))
        OR (?3 AND number IN (SELECT season FROM episodes WHERE series_id=?1 AND monitored=1))
    ) WHERE series_id=?1",
        params![
            id,
            i64::from(reserve_latest),
            i64::from(!matches!(mode, Pilot))
        ],
    )
    .await?;
    Ok(())
}

#[derive(Clone, Default, Deserialize, Serialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
#[ts(rename = "LibraryPatch")]
pub struct Patch {
    #[serde(
        default,
        deserialize_with = "change",
        skip_serializing_if = "Change::is_missing"
    )]
    #[ts(as = "Option<String>", optional)]
    pub episode_order: Change<String>,
    #[serde(
        default,
        deserialize_with = "change",
        skip_serializing_if = "Change::is_missing"
    )]
    #[ts(as = "Option<String>", optional)]
    pub season_type: Change<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional=nullable)]
    pub episode_monitor: Option<EpisodeMonitor>,
    #[serde(
        default,
        deserialize_with = "change",
        skip_serializing_if = "Change::is_missing"
    )]
    #[ts(as = "Option<crate::tags::Assignment>", optional)]
    pub tags: Change<crate::tags::Assignment>,
    #[serde(
        default,
        deserialize_with = "change",
        skip_serializing_if = "Change::is_missing"
    )]
    #[ts(as = "Option<bool>", optional)]
    pub monitored: Change<bool>,
    #[serde(
        default,
        deserialize_with = "change",
        skip_serializing_if = "Change::is_missing"
    )]
    #[ts(as="Option<i64>", optional = nullable)]
    pub quality_profile_id: Change<i64>,
    #[serde(
        default,
        deserialize_with = "change",
        skip_serializing_if = "Change::is_missing"
    )]
    #[ts(as="Option<SeriesType>", optional = nullable)]
    pub series_type: Change<SeriesType>,
    #[serde(
        default,
        deserialize_with = "change",
        skip_serializing_if = "Change::is_missing"
    )]
    #[ts(as="Option<bool>", optional = nullable)]
    pub season_folder: Change<bool>,
    #[serde(
        default,
        deserialize_with = "change",
        skip_serializing_if = "Change::is_missing"
    )]
    #[ts(as="Option<bool>", optional = nullable)]
    pub use_scene_numbering: Change<bool>,
    #[serde(
        default,
        deserialize_with = "change",
        skip_serializing_if = "Change::is_missing"
    )]
    #[ts(as="Option<NewItems>", optional = nullable)]
    pub monitor_new_items: Change<NewItems>,
    #[serde(
        default,
        deserialize_with = "change",
        skip_serializing_if = "Change::is_missing"
    )]
    #[ts(as="Option<Availability>", optional = nullable)]
    pub minimum_availability: Change<Availability>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional=nullable)]
    pub seasons: Option<Vec<SeasonInput>>,
}
#[derive(Clone, Deserialize, Serialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
#[ts(rename = "LibrarySeasonInput")]
pub struct SeasonInput {
    pub number: i64,
    pub monitored: bool,
}
#[derive(Deserialize, Serialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
#[ts(rename="LibraryCreate",optional_fields=nullable)]
pub struct Create {
    pub title: Option<String>,
    pub year: Option<i64>,
    pub tvdb_id: Option<i64>,
    pub tmdb_id: Option<i64>,
    pub imdb_id: Option<String>,
    pub metadata_id: Option<i64>,
    pub path: String,
    #[serde(default)]
    #[ts(as = "Option<Patch>", optional)]
    pub settings: Patch,
}
#[derive(Deserialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
#[ts(rename = "LibraryBulk")]
pub struct Bulk {
    items: Vec<Update>,
}
#[derive(Deserialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
#[ts(rename = "LibraryUpdate")]
pub struct Update {
    id: i64,
    patch: Patch,
    #[serde(default, deserialize_with = "change")]
    #[ts(as = "Option<String>", optional)]
    expected_season_revision: Change<String>,
}
impl Update {
    fn plain(id: i64, patch: Patch) -> Self {
        Self {
            id,
            patch,
            expected_season_revision: Change::Missing,
        }
    }
}
#[derive(Deserialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
#[ts(rename = "LibraryEditor")]
pub struct Editor {
    ids: Vec<i64>,
    patch: Patch,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
#[serde(rename_all = "snake_case")]
pub enum LibraryFilterPreset {
    All,
    Monitored,
    Unmonitored,
    Continuing,
    Ended,
    Missing,
    Cutoff,
    Wanted,
    Released,
    InCinemas,
    Announced,
}

impl LibraryFilterPreset {
    fn validate(self, d: Domain) -> Result<()> {
        let valid = match self {
            Self::All | Self::Monitored | Self::Unmonitored | Self::Missing | Self::Cutoff => true,
            Self::Continuing | Self::Ended => d == Domain::Tv,
            Self::Wanted | Self::Released | Self::InCinemas | Self::Announced => {
                d == Domain::Movies
            }
        };
        valid
            .then_some(())
            .ok_or_else(|| bad("Filter preset unavailable in this library"))
    }

    async fn apply(self, c: &Connection, d: Domain, filter: &mut String) -> Result<()> {
        self.validate(d)?;
        let clause = match (d, self) {
            (_, Self::All) => return Ok(()),
            (_, Self::Monitored) => "r.monitored=1".to_owned(),
            (_, Self::Unmonitored) => "r.monitored=0".to_owned(),
            (Domain::Tv, Self::Continuing) => {
                "lower(coalesce(r.status,''))='continuing'".to_owned()
            }
            (Domain::Tv, Self::Ended) => "lower(coalesce(r.status,''))='ended'".to_owned(),
            (Domain::Tv, Self::Missing) => {
                let sql = LibrarySort::Missing.sql(c, Domain::Tv).await?;
                format!("({sql}>0)")
            }
            (Domain::Movies, Self::Missing) => LibrarySort::Missing.sql(c, Domain::Movies).await?,
            (Domain::Tv, Self::Cutoff) => {
                let ranks = crate::wanted::tv_cutoff_ranks(c).await?;
                let active = crate::media_files::active_file_sql("tv");
                format!(
                    "EXISTS({ranks} SELECT 1 FROM episodes e JOIN episode_files f ON f.id=e.episode_file_id AND f.series_id=r.id AND {active} JOIN file_metadata fm ON fm.episode_file_id=f.id AND fm.media_type='tv' JOIN ranks k ON k.profile_id=s.quality_profile_id AND k.quality_id=fm.quality_id WHERE e.series_id=r.id AND k.rank<k.threshold)"
                )
            }
            (Domain::Movies, Self::Cutoff) => {
                LibrarySort::CutoffUnmet.sql(c, Domain::Movies).await?
            }
            (Domain::Movies, Self::Wanted) => LibrarySort::Wanted.sql(c, Domain::Movies).await?,
            (Domain::Movies, Self::Released) => {
                "lower(coalesce(m.status,''))='released'".to_owned()
            }
            (Domain::Movies, Self::InCinemas) => {
                "lower(coalesce(m.status,''))='in_cinemas'".to_owned()
            }
            (Domain::Movies, Self::Announced) => {
                "lower(coalesce(m.status,''))='announced'".to_owned()
            }
            _ => unreachable!(),
        };
        filter.push_str(" AND ");
        filter.push_str(&clause);
        Ok(())
    }
}

#[derive(Deserialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
#[ts(rename = "LibraryQuery", optional_fields)]
pub struct Page {
    limit: Option<u16>,
    offset: Option<u32>,
    ids: Option<String>,
    include_seasons: Option<bool>,
    tvdb_id: Option<i64>,
    tmdb_id: Option<i64>,
    q: Option<String>,
    preset: Option<LibraryFilterPreset>,
    saved_filter: Option<i32>,
    filter_revision: Option<String>,
    path: Option<String>,
    sort: Option<LibrarySort>,
    columns: Option<String>,
    descending: Option<bool>,
}
#[derive(Debug, Serialize, ts_rs::TS)]
#[ts(rename = "LibrarySettings")]
pub struct Settings {
    pub episode_order: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub season_type: Option<String>,
    pub dvd_available: bool,
    pub quality_profile_id: Option<i64>,
    pub profile_name: Option<String>,
    pub series_type: Option<String>,
    pub season_folder: Option<bool>,
    pub use_scene_numbering: Option<bool>,
    pub monitor_new_items: Option<String>,
    pub minimum_availability: Option<String>,
    pub added: Option<String>,
}
#[derive(Debug, Serialize, ts_rs::TS)]
#[ts(rename = "LibraryStatistics")]
pub struct Statistics {
    pub total_episode_count: Option<i64>,
    pub episode_count: Option<i64>,
    pub episode_file_count: Option<i64>,
    pub file_count: i64,
    pub known_size_file_count: i64,
    pub size_on_disk: Option<i64>,
    pub season_count: Option<i64>,
}
impl Statistics {
    fn empty(d: Domain) -> Self {
        let tv = d == Domain::Tv;
        Self {
            total_episode_count: tv.then_some(0),
            episode_count: tv.then_some(0),
            episode_file_count: tv.then_some(0),
            file_count: 0,
            known_size_file_count: 0,
            size_on_disk: Some(0),
            season_count: tv.then_some(0),
        }
    }
}
#[derive(Debug, Serialize, ts_rs::TS)]
#[ts(rename = "LibrarySeason")]
pub struct Season {
    pub number: i64,
    pub monitored: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub title: Option<String>,
    pub statistics: Statistics,
}
#[derive(Debug, Serialize, ts_rs::TS)]
pub struct SeriesAlternateTitle {
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub scene_season: Option<i64>,
    pub source: String,
}
#[derive(Debug, Serialize, ts_rs::TS)]
pub struct SeriesFacts {
    pub overview: Option<String>,
    pub first_aired: Option<String>,
    pub next_airing: Option<String>,
    pub network: Option<String>,
    pub status: Option<String>,
    pub genres: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub alternate_titles: Option<Vec<SeriesAlternateTitle>>,
}
#[derive(Debug, Serialize, ts_rs::TS)]
#[ts(rename = "LibraryItem")]
pub struct LibraryItem {
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub columns: Option<BTreeMap<String, Option<String>>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub collection_metadata_pending: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub series_facts: Option<SeriesFacts>,
    pub runtime: Option<i64>,
    pub tag_ids: Vec<i64>,
    pub id: i64,
    pub media_type: Domain,
    pub metadata_id: Option<i64>,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub translated_title: Option<String>,
    pub year: Option<i64>,
    pub tvdb_id: Option<i64>,
    pub tmdb_id: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub tvmaze_id: Option<i64>,
    pub imdb_id: Option<String>,
    pub path: String,
    pub poster: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub overview: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub fanart: Option<String>,
    pub monitored: bool,
    pub settings: Settings,
    pub statistics: Statistics,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub seasons: Option<Vec<Season>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub season_revision: Option<String>,
    pub is_available: Option<bool>,
}
#[derive(Serialize, ts_rs::TS)]
#[ts(rename = "LibraryPage")]
pub struct LibraryPage {
    pub items: Vec<LibraryItem>,
    pub total: i64,
    pub limit: u16,
    pub offset: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub letter_offsets: Option<BTreeMap<String, u32>>,
}
#[derive(Serialize, ts_rs::TS)]
#[ts(rename = "LegacySeries")]
pub struct LegacySeries {
    pub id: i64,
    pub title: String,
    pub year: Option<i64>,
    pub path: String,
    pub poster: Option<String>,
}

pub fn router(db: Arc<Database>) -> Router {
    let tv = Router::new()
        .merge(moves::routes(Domain::Tv))
        .route("/api/v1/config/ui", get(ui_settings).put(save_ui_settings))
        .route(
            "/api/v1/tv/custom-filters",
            get(filters::catalog).post(filters::save),
        )
        .route(
            "/api/v1/tv/custom-filters/{id}",
            put(filters::save).delete(filters::remove),
        )
        .route("/api/v1/library/statistics", get(aggregate))
        .route("/api/v1/tv/statistics", get(statistics))
        .route("/api/v1/tv/statistics/series", get(list::<true>))
        .route("/api/v1/tv/series", get(list::<false>).post(create))
        .route("/api/v1/tv/series/bulk", put(bulk).delete(removal::handle))
        .route("/api/v1/tv/series/editor", put(editor))
        .route(
            "/api/v1/tv/series/{id}",
            get(detail).put(update).delete(removal::handle),
        )
        .route(
            "/api/v1/tv/series/{id}/artwork/{filename}",
            get(covers::read),
        )
        .route("/api/v1/series", get(legacy))
        .with_state(Context {
            db: db.clone(),
            domain: Domain::Tv,
        });
    let movies = Router::new()
        .merge(moves::routes(Domain::Movies))
        .route(
            "/api/v1/movies/custom-filters",
            get(filters::catalog).post(filters::save),
        )
        .route(
            "/api/v1/movies/custom-filters/{id}",
            put(filters::save).delete(filters::remove),
        )
        .route("/api/v1/movies/discover", get(discovery::page))
        .route("/api/v1/movies/statistics", get(statistics))
        .route("/api/v1/movies", get(list::<false>).post(create))
        .route("/api/v1/movies/bulk", put(bulk).delete(removal::handle))
        .route("/api/v1/movies/editor", put(editor))
        .route(
            "/api/v1/movies/{id}/alternative-titles",
            get(alternative_titles),
        )
        .route(
            "/api/v1/movies/{id}",
            get(detail).put(update).delete(removal::handle),
        )
        .route("/api/v1/movies/{id}/artwork/{filename}", get(covers::read))
        .with_state(Context {
            db,
            domain: Domain::Movies,
        });
    tv.merge(movies).layer(DefaultBodyLimit::max(256 * 1024))
}
#[derive(Serialize, Deserialize, ts_rs::TS)]
#[serde(rename_all = "snake_case")]
enum LibraryLayout {
    Table,
    Posters,
    Overview,
}
#[derive(Serialize, Deserialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
struct LibraryView {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    display: Option<display::LibraryDisplay>,
    layout: LibraryLayout,
    limit: u16,
    sort: LibrarySort,
    descending: bool,
    filters: Vec<String>,
    // Defaults offered when adding a title. Either may later be deleted; clients ignore an ID
    // that no longer resolves, so these are suggestions rather than foreign keys.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    quality_profile_id: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    root_folder_id: Option<i64>,
}
impl Default for LibraryView {
    fn default() -> Self {
        Self {
            display: None,
            layout: LibraryLayout::Table,
            limit: 25,
            sort: LibrarySort::Title,
            descending: false,
            filters: Vec::new(),
            quality_profile_id: None,
            root_folder_id: None,
        }
    }
}
#[derive(Serialize, Deserialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
struct LibraryPreferences {
    default_domain: Domain,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    theme: Option<display::Theme>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    language: Option<display::InterfaceLanguage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    header_color: Option<display::HeaderColor>,
    tv: LibraryView,
    movies: LibraryView,
}
impl LibraryPreferences {
    fn validate(&self) -> Result<()> {
        for (domain, view) in [(Domain::Tv, &self.tv), (Domain::Movies, &self.movies)] {
            view.sort.validate(domain)?;
            if let Some(display) = &view.display {
                display.validate(domain)?;
            }
            if !matches!(view.limit, 10 | 25 | 50 | 100) {
                return Err(bad("Choose 10, 25, 50 or 100 titles per page"));
            }
            if [view.quality_profile_id, view.root_folder_id]
                .into_iter()
                .flatten()
                .any(|id| !(1..=9_007_199_254_740_991).contains(&id))
            {
                return Err(bad("Invalid default profile or library folder"));
            }
            let mut seen = BTreeSet::new();
            if view.filters.len() > 32
                || view.filters.iter().any(|q| {
                    q.is_empty()
                        || q.trim() != q
                        || q.chars().any(char::is_control)
                        || q.encode_utf16().count() > 120
                        || !seen.insert(q.to_ascii_lowercase())
                })
            {
                return Err(bad(
                    "Use at most 32 distinct title filters of 1 to 120 characters per library",
                ));
            }
        }
        Ok(())
    }
}
#[derive(Serialize, Deserialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
pub struct UiSettings {
    // Older library editors can omit both fields without resetting either preference.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    certification_country: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    color_impaired_domains: Option<Vec<Domain>>,
    revision: i64,
    library: LibraryPreferences,
}
async fn color_impaired_domains(c: &Connection) -> Result<Option<Vec<Domain>>> {
    let mut rows=c.query("SELECT media_type FROM ui_accessibility_settings WHERE color_impaired=1 ORDER BY media_type",()).await?;
    let mut active = Vec::new();
    while let Some(row) = rows.next().await? {
        active.push(match row.get::<String>(0)?.as_str() {
            "tv" => Domain::Tv,
            "movies" => Domain::Movies,
            _ => return Err(bad("Invalid stored UI media domain")),
        });
    }
    Ok((!active.is_empty()).then_some(active))
}
async fn ui_settings(query: RawQuery, State(ctx): State<Context>) -> Result<Json<UiSettings>> {
    no_query(query)?;
    let c = ctx.db.connect().await?;
    let tx = c.transaction().await?;
    let settings = read_ui_settings(&tx).await?;
    tx.commit().await?;
    Ok(Json(settings))
}

// Read the revision and all three preference tables from the same snapshot.
async fn read_ui_settings(c: &Connection) -> Result<UiSettings> {
    let country = c
        .query(
            "SELECT country FROM movie_certification_settings WHERE id=1",
            (),
        )
        .await?
        .next()
        .await?
        .ok_or_else(missing)?
        .get::<String>(0)?;
    let color_impaired_domains = color_impaired_domains(c).await?;
    let Some(row) = c
        .query(
            "SELECT revision,settings FROM library_preferences WHERE id=1",
            (),
        )
        .await?
        .next()
        .await?
    else {
        return Ok(UiSettings {
            certification_country: Some(country),
            color_impaired_domains,
            revision: 0,
            library: LibraryPreferences {
                default_domain: Domain::Tv,
                theme: None,
                language: None,
                header_color: None,
                tv: LibraryView::default(),
                movies: LibraryView::default(),
            },
        });
    };
    let invalid = || {
        Error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "ui_settings_invalid",
            "Stored library preferences are invalid",
        )
    };
    let library: LibraryPreferences =
        serde_json::from_str(&row.get::<String>(1)?).map_err(|_| invalid())?;
    library.validate().map_err(|_| invalid())?;
    Ok(UiSettings {
        certification_country: Some(country),
        color_impaired_domains,
        revision: row.get(0)?,
        library,
    })
}
async fn save_ui_settings(
    query: RawQuery,
    State(ctx): State<Context>,
    b: std::result::Result<Json<UiSettings>, JsonRejection>,
) -> Result<Json<UiSettings>> {
    no_query(query)?;
    let settings = body(b)?;
    settings.library.validate()?;
    if settings
        .certification_country
        .as_deref()
        .is_some_and(|country| {
            !matches!(
                country,
                "au" | "br"
                    | "ca"
                    | "fr"
                    | "de"
                    | "gb"
                    | "in"
                    | "ie"
                    | "it"
                    | "nz"
                    | "ro"
                    | "es"
                    | "us"
            )
        })
    {
        return Err(bad("Unknown movie certification country"));
    }
    if settings
        .color_impaired_domains
        .as_ref()
        .is_some_and(|domains| {
            domains.len() > 2 || (domains.len() == 2 && domains[0] == domains[1])
        })
    {
        return Err(bad("Choose each Calendar domain once"));
    }
    if !(0..9_007_199_254_740_991).contains(&settings.revision) {
        return Err(bad("Invalid settings revision"));
    }
    let c = ctx.db.connect().await?;
    let tx = c
        .transaction_with_behavior(libsql::TransactionBehavior::Immediate)
        .await?;
    let result = write_ui_settings(&tx, settings).await;
    match result {
        Ok(updated) => {
            tx.commit().await?;
            Ok(Json(updated))
        }
        Err(error) => {
            tx.rollback().await?;
            Err(error)
        }
    }
}

// V3 writes share the native editor's revision, including before the first layout save.
pub(crate) async fn advance_ui_revision(c: &Connection) -> Result<()> {
    let current = read_ui_settings(c).await?;
    let json =
        serde_json::to_string(&current.library).map_err(|_| bad("Invalid library preferences"))?;
    c.execute(
        "INSERT INTO library_preferences(id,revision,settings) VALUES(1,1,?)
         ON CONFLICT(id) DO UPDATE SET revision=revision+1",
        [json],
    )
    .await?;
    Ok(())
}

async fn write_ui_settings(c: &Connection, mut settings: UiSettings) -> Result<UiSettings> {
    // Older editors omit display and global appearance settings. Merge only inside the revision-checked write.
    let library = &mut settings.library;
    if settings.revision != 0
        && (library.tv.display.is_none()
            || library.movies.display.is_none()
            || library.theme.is_none()
            || library.language.is_none()
            || library.header_color.is_none())
    {
        let old = read_ui_settings(c).await?.library;
        // An explicit language edit in a pair of scoped displays switches out of
        // global mode. Legacy writes that omit the key and leave languages alone
        // must retain the global setting.
        let scoped_edit = library.language.is_none()
            && library.tv.display.is_some()
            && library.movies.display.is_some()
            && [(&library.tv, &old.tv), (&library.movies, &old.movies)]
                .iter()
                .any(|(new, previous)| {
                    new.display.as_ref().map(|d| d.language)
                        != previous
                            .display
                            .as_ref()
                            .map(|d| d.language)
                            .or(old.language)
                });
        library.tv.display = library.tv.display.take().or(old.tv.display);
        library.movies.display = library.movies.display.take().or(old.movies.display);
        library.theme = library.theme.take().or(old.theme);
        if !scoped_edit {
            library.language = library.language.or(old.language);
        }
        library.header_color = library.header_color.take().or(old.header_color);
    }
    let json = serde_json::to_string(library).map_err(|_| bad("Invalid library preferences"))?;
    let changed = if settings.revision == 0 {
        c.execute(
            "INSERT INTO library_preferences(id,revision,settings) VALUES(1,1,?)
             ON CONFLICT(id) DO NOTHING",
            [json],
        )
        .await?
    } else {
        c.execute(
            "UPDATE library_preferences SET revision=revision+1,settings=? WHERE id=1 AND revision=?",
            params![json,settings.revision],
        ).await?
    };
    if changed != 1 {
        return Err(Error(
            StatusCode::CONFLICT,
            "ui_settings_conflict",
            "Library preferences changed. Reload before saving.",
        ));
    }
    if let Some(country) = settings.certification_country
        && c.execute(
            "UPDATE movie_certification_settings SET country=? WHERE id=1",
            [country],
        )
        .await?
            != 1
    {
        return Err(missing());
    }
    if let Some(domains) = settings.color_impaired_domains
        && c.execute(
            "UPDATE ui_accessibility_settings SET color_impaired=
             CASE media_type WHEN 'tv' THEN ? ELSE ? END",
            params![
                domains.contains(&Domain::Tv),
                domains.contains(&Domain::Movies)
            ],
        )
        .await?
            != 2
    {
        return Err(missing());
    }
    read_ui_settings(c).await
}

fn no_query(query: RawQuery) -> Result<()> {
    if query.0.is_some_and(|q| !q.is_empty()) {
        return Err(bad(
            "This library route does not accept query parameters or effect flags",
        ));
    }
    Ok(())
}
fn body<T>(b: std::result::Result<Json<T>, JsonRejection>) -> Result<T> {
    b.map(|b| b.0).map_err(|e| {
        if e.status() == StatusCode::PAYLOAD_TOO_LARGE {
            Error(
                StatusCode::PAYLOAD_TOO_LARGE,
                "body_too_large",
                "Library request exceeds 256 KiB",
            )
        } else {
            bad("Expected documented library JSON fields and types")
        }
    })
}
fn positive(id: i64) -> Result<i64> {
    if id > 0 {
        Ok(id)
    } else {
        Err(bad("Ids must be positive"))
    }
}
fn ids(ids: Vec<i64>) -> Result<Vec<i64>> {
    if ids.is_empty()
        || ids.len() > MAX_IDS
        || ids.iter().any(|v| *v <= 0)
        || ids.iter().copied().collect::<BTreeSet<_>>().len() != ids.len()
    {
        return Err(bad("Expected 1 to 200 distinct positive ids"));
    }
    Ok(ids)
}
fn placeholders(n: usize) -> String {
    vec!["?"; n].join(",")
}
fn budget<T: Serialize>(value: &T) -> Result<()> {
    let bytes = serde_json::to_vec(value)
        .map_err(|_| bad("Invalid stored library data"))?
        .len();
    if bytes + 1024 > MAX_RESPONSE {
        return Err(Error(
            StatusCode::CONFLICT,
            "pagination_required",
            "Library response exceeds 8 MiB; use a smaller selection",
        ));
    }
    Ok(())
}
// Legacy rows can have repeated or trailing slashes. Mark each slash with a control
// character (forbidden in a path), remove adjacent boundaries, then remove the marks.
pub(crate) const STORED_PATH: &str = "CASE WHEN instr(r.path,'//')=0 THEN rtrim(r.path,'/')
    ELSE rtrim(replace(replace(replace(r.path,'/','/'||char(1)),char(1)||'/',''),char(1),''),'/') END";

#[derive(Serialize, ts_rs::TS)]
pub struct LibraryTotals {
    media_type: Domain,
    titles: i64,
    monitored: i64,
    episodes: Option<i64>,
    seasons: Option<i64>,
    completed_seasons: Option<i64>,
    completed_series: Option<i64>,
    monitored_episodes: Option<i64>,
    downloaded_episodes: Option<i64>,
    missing_episodes: Option<i64>,
    unaired_episodes: Option<i64>,
    files: i64,
    bytes: Option<i64>,
    profiles: Vec<LibraryBreakdown>,
    qualities: Vec<LibraryBreakdown>,
    tags: Vec<LibraryBreakdown>,
    statuses: Vec<LibraryBreakdown>,
    series_types: Vec<LibraryBreakdown>,
    roots: Vec<LibraryBreakdown>,
}

#[derive(Serialize, ts_rs::TS)]
pub struct LibraryBreakdown {
    id: Option<i64>,
    name: Option<String>,
    titles: i64,
    files: i64,
    bytes: Option<i64>,
}

#[derive(Default, Deserialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
pub struct LibraryTotalsQuery {
    #[ts(optional)]
    preset: Option<LibraryFilterPreset>,
    #[ts(optional)]
    saved_filter: Option<i32>,
    #[ts(optional)]
    filter_revision: Option<String>,
    #[ts(optional)]
    q: Option<String>,
}

fn title_filter(domain: Domain, parameter: usize) -> String {
    match domain {
        Domain::Tv => format!("instr(lower(r.title),lower(?{parameter}))>0"),
        Domain::Movies => format!(
            "(instr(lower(m.title),lower(?{parameter}))>0 OR EXISTS(
            SELECT 1 FROM movie_alternative_titles a WHERE a.metadata_id=m.id
            AND instr(lower(a.title),lower(?{parameter}))>0))"
        ),
    }
}

// Walk the title's strict ancestors, probing the (media_type, path) index
// per component instead of scanning every configured root for each title.
// Titles in nested roots contribute only to the deepest match. Configured
// roots have at most 4096 bytes, so the first 4096 characters after the
// leading slash include every possible root boundary even for long imports.
pub(crate) const STATISTICS_ROOT: &str = "WITH RECURSIVE parents(prefix,tail) AS (
    SELECT '',substr(t.path,2,4096) WHERE substr(t.path,1,1)='/'
    UNION ALL
    SELECT prefix||'/'||substr(tail,1,instr(tail,'/')-1),substr(tail,instr(tail,'/')+1)
    FROM parents WHERE instr(tail,'/')>0
)
SELECT f.id FROM parents CROSS JOIN root_folders f
WHERE f.media_type=?2 AND f.path=parents.prefix
ORDER BY length(f.path) DESC LIMIT 1";

async fn statistics(
    State(ctx): State<Context>,
    q: std::result::Result<Query<LibraryTotalsQuery>, QueryRejection>,
) -> Result<Json<LibraryTotals>> {
    let query = q.map_err(|_| bad("Invalid statistics query"))?.0;
    if let Some(value) = &query.q {
        title(Some(value))?;
    }
    let connection = ctx.db.connect().await?;
    let tx = connection.transaction().await?;
    let result = totals(&tx, ctx.domain, query).await?;
    tx.commit().await?;
    budget(&result)?;
    Ok(Json(result))
}

#[derive(Serialize, ts_rs::TS)]
pub struct AggregateStatistics {
    tv: LibraryTotals,
    movies: LibraryTotals,
}

async fn aggregate(
    State(ctx): State<Context>,
    RawQuery(query): RawQuery,
) -> Result<Json<AggregateStatistics>> {
    if query.is_some_and(|q| !q.is_empty()) {
        return Err(bad("Unexpected statistics query"));
    }
    let connection = ctx.db.connect().await?;
    let tx = connection.transaction().await?;
    let result = AggregateStatistics {
        tv: totals(&tx, Domain::Tv, LibraryTotalsQuery::default()).await?,
        movies: totals(&tx, Domain::Movies, LibraryTotalsQuery::default()).await?,
    };
    tx.commit().await?;
    budget(&result)?;
    Ok(Json(result))
}

async fn totals(tx: &Connection, d: Domain, query: LibraryTotalsQuery) -> Result<LibraryTotals> {
    let (join, status, series_type, files, key) = match d {
        Domain::Tv => (
            "",
            "r.status",
            "s.series_type",
            "episode_files",
            "episode_file_id",
        ),
        Domain::Movies => (
            "JOIN movie_metadata m ON m.id=r.metadata_id",
            "m.status",
            "NULL",
            "movie_files",
            "movie_file_id",
        ),
    };
    // Resolve the saved revision and compute every group in the same snapshot.

    let mut filter = format!("(?1 IS NULL OR {})", title_filter(d, 1));
    let mut values = vec![
        query.q.map_or(Value::Null, Value::Text),
        Value::Text(d.name().to_owned()),
    ];
    if let Some(preset) = query.preset {
        preset.apply(tx, d, &mut filter).await?;
    }
    filters::apply(
        tx,
        d,
        query.saved_filter,
        query.filter_revision,
        true,
        &mut filter,
        &mut values,
    )
    .await?;
    // Specials affect series progress but are not counted as a season.
    let tv_rollup = if d == Domain::Tv {
        "WITH progress AS (
           SELECT e.series_id,e.season,count(*) episodes,sum(e.monitored) monitored,
             count(e.episode_file_id) downloaded,
             count(*) FILTER (WHERE e.episode_file_id IS NULL AND e.monitored=1
               AND julianday(e.air_date_utc)<=julianday('now')) pending,
             o.monitored AS series_monitored,
             count(*) FILTER (WHERE e.episode_file_id IS NULL AND
               (julianday(e.air_date_utc) IS NULL OR julianday(e.air_date_utc)>julianday('now'))) unaired
           FROM episodes e JOIN owners o ON o.id=e.series_id GROUP BY e.series_id,e.season
         )
         SELECT coalesce(sum(episodes),0),count(*) FILTER (WHERE season>0),
           count(*) FILTER (WHERE season>0 AND downloaded>0 AND pending=0),
           coalesce(sum(monitored),0),coalesce(sum(downloaded),0),
           coalesce(sum(pending) FILTER (WHERE series_monitored=1),0),coalesce(sum(unaired),0),
           (SELECT count(*) FROM (SELECT series_id FROM progress GROUP BY series_id
             HAVING sum(downloaded)>0 AND sum(pending)=0))
         FROM progress"
    } else {
        "SELECT NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL"
    };
    // Aggregate files before joining tags. A shared file counts once per tag and once overall.
    const MAX_GROUPS: usize = 4096;
    let sql = format!(
        "WITH owners AS (
            SELECT r.id,r.monitored,s.quality_profile_id,{status} status,{series_type} series_type,
                   {STORED_PATH} AS path FROM {table} r {join}
            LEFT JOIN library_settings s ON s.{owner}=r.id AND s.media_type=?2
            WHERE {filter}
        ), active AS (
            SELECT f.{owner} AS owner,meta.quality_id,meta.size FROM {files} f
            JOIN owners ON owners.id=f.{owner}
            LEFT JOIN file_metadata meta ON meta.{key}=f.id AND meta.media_type=?2
            WHERE {active}
        ), per_title AS (
            SELECT o.id,o.path,o.monitored,o.quality_profile_id,o.status,o.series_type,count(a.owner) AS files,
                   CASE WHEN count(a.owner)=count(a.size) THEN coalesce(sum(a.size),0) END AS bytes
            FROM owners o LEFT JOIN active a ON a.owner=o.id GROUP BY o.id
        )
        SELECT groups.*,tv.* FROM (
        SELECT 'all' AS kind,NULL AS id,NULL AS name,count(*) AS titles,
               coalesce(sum(files),0),CASE WHEN count(*)=count(bytes) THEN coalesce(sum(bytes),0) END,
               coalesce(sum(monitored),0) FROM per_title
        UNION ALL
        SELECT 'profile',p.id,p.name,count(*),sum(t.files),{size},NULL FROM per_title t
            LEFT JOIN quality_profiles p ON p.id=t.quality_profile_id AND p.media_type=?2 GROUP BY p.id
        UNION ALL
        SELECT 'quality',q.quality_id,q.title,count(DISTINCT a.owner),count(*),
               CASE WHEN count(*)=count(a.size) THEN sum(a.size) END,NULL FROM active a
            LEFT JOIN quality_definitions q ON q.quality_id=a.quality_id AND q.media_type=?2 GROUP BY q.quality_id
        UNION ALL
        SELECT 'tag',g.id,g.label,count(*),sum(t.files),{size},NULL FROM per_title t
            LEFT JOIN {tags} x ON x.{owner}=t.id
            LEFT JOIN tags g ON g.id=x.tag_id AND g.media_type=?2 GROUP BY g.id
        UNION ALL
        SELECT 'root',root.id,root.path,count(*),sum(t.files),{size},NULL FROM per_title t
            LEFT JOIN root_folders root ON root.id=({STATISTICS_ROOT}) GROUP BY root.id
        UNION ALL
        SELECT 'status',NULL,t.status,count(*),sum(t.files),{size},NULL FROM per_title t GROUP BY t.status
        UNION ALL
        SELECT 'type',NULL,t.series_type,count(*),sum(t.files),{size},NULL FROM per_title t
            WHERE ?2='tv' GROUP BY t.series_type
        ) AS groups CROSS JOIN ({tv_rollup}) tv
        ORDER BY kind,name,id LIMIT {limit}",
        table=d.table(),
        owner=d.target(),
        active=crate::media_files::active_file_sql(d.name()),
        tags=if d == Domain::Tv { "series_tags" } else { "movie_tags" },
        size="CASE WHEN count(*)=count(t.bytes) THEN sum(t.bytes) END",
        limit=MAX_GROUPS+2,
    );
    let mut rows = tx.query(&sql, values).await?;
    let row = rows.next().await?.ok_or_else(missing)?;
    let mut result = LibraryTotals {
        media_type: d,
        titles: row.get(3)?,
        monitored: row.get(6)?,
        episodes: row.get(7)?,
        seasons: row.get(8)?,
        completed_seasons: row.get(9)?,
        monitored_episodes: row.get(10)?,
        downloaded_episodes: row.get(11)?,
        missing_episodes: row.get(12)?,
        unaired_episodes: row.get(13)?,
        completed_series: row.get(14)?,
        files: row.get(4)?,
        bytes: row.get(5)?,
        profiles: Vec::new(),
        qualities: Vec::new(),
        tags: Vec::new(),
        statuses: Vec::new(),
        series_types: Vec::new(),
        roots: Vec::new(),
    };
    while let Some(row) = rows.next().await? {
        if result.profiles.len()
            + result.qualities.len()
            + result.tags.len()
            + result.statuses.len()
            + result.series_types.len()
            + result.roots.len()
            >= MAX_GROUPS
        {
            return Err(Error(
                StatusCode::CONFLICT,
                "statistics_group_limit",
                "Too many groups. Narrow the title filter.",
            ));
        }
        let groups = match row.get::<String>(0)?.as_str() {
            "profile" => &mut result.profiles,
            "quality" => &mut result.qualities,
            "tag" => &mut result.tags,
            "status" => &mut result.statuses,
            "type" => &mut result.series_types,
            "root" => &mut result.roots,
            _ => return Err(bad("Invalid statistics group")),
        };
        groups.push(LibraryBreakdown {
            id: row.get(1)?,
            name: row.get(2)?,
            titles: row.get(3)?,
            files: row.get(4)?,
            bytes: row.get(5)?,
        });
    }
    drop(rows);
    Ok(result)
}

// A Statistics-only saved view must never feed the editable library collection.
async fn list<const STATISTICS: bool>(
    State(ctx): State<Context>,
    q: std::result::Result<Query<Page>, QueryRejection>,
) -> Result<Json<LibraryPage>> {
    let q = q.map_err(|_| bad("Invalid library query"))?.0;
    let limit = q.limit.unwrap_or(100);
    let offset = q.offset.unwrap_or(0);
    if limit == 0 || limit > 500 {
        return Err(bad("Limit must be 1 to 500"));
    }
    if (ctx.domain == Domain::Tv && q.tmdb_id.is_some())
        || (ctx.domain == Domain::Movies && q.tvdb_id.is_some())
        || usize::from(q.ids.is_some())
            + usize::from(q.tvdb_id.is_some())
            + usize::from(q.tmdb_id.is_some())
            + usize::from(q.path.is_some())
            > 1
    {
        return Err(bad(
            "Choose at most one domain-appropriate library selector",
        ));
    }
    let include_seasons = q.include_seasons.unwrap_or(false);
    if include_seasons && (ctx.domain != Domain::Tv || q.ids.is_none()) {
        return Err(bad("Select TV series IDs to include seasons"));
    }
    let has_direct_selector =
        q.ids.is_some() || q.tvdb_id.is_some() || q.tmdb_id.is_some() || q.path.is_some();
    let (mut filter, mut values) = if let Some(raw) = q.ids {
        if raw.len() > 4200 || raw.split(',').count() > MAX_IDS {
            return Err(bad("Too many library ids"));
        }
        let selected = ids(raw
            .split(',')
            .map(|v| v.parse().map_err(|_| bad("Invalid library ids")))
            .collect::<Result<_>>()?)?;
        if include_seasons && selected.len() > season_revision::MAX_SERIES {
            return Err(bad("Select up to 25 series to include seasons"));
        }
        (
            format!("r.id IN ({})", placeholders(selected.len())),
            selected.into_iter().map(Value::Integer).collect(),
        )
    } else if let Some(id) = q.tvdb_id {
        ("r.tvdb_id=?".into(), vec![Value::Integer(positive(id)?)])
    } else if let Some(id) = q.tmdb_id {
        ("m.tmdb_id=?".into(), vec![Value::Integer(positive(id)?)])
    } else if let Some(raw) = q.path {
        (format!("{STORED_PATH}=?"), vec![Value::Text(path(&raw)?)])
    } else {
        ("1=1".into(), vec![])
    };
    if let Some(term) = q.q {
        title(Some(&term))?;
        filter.push_str(" AND ");
        filter.push_str(&title_filter(ctx.domain, values.len() + 1));
        values.push(Value::Text(term));
    }
    let direction = if q.descending.unwrap_or(false) {
        "DESC"
    } else {
        "ASC"
    };
    let c = ctx.db.connect().await?;
    let tx = c.transaction().await?;
    let order = match q.sort {
        Some(field) => {
            let key = field.order(&tx, ctx.domain).await?;
            format!("{key} {direction} NULLS LAST,r.id")
        }
        None => format!("r.id {direction}"),
    };
    if let Some(preset) = q.preset {
        preset.apply(&tx, ctx.domain, &mut filter).await?;
    }
    filters::apply(
        &tx,
        ctx.domain,
        q.saved_filter,
        q.filter_revision,
        STATISTICS,
        &mut filter,
        &mut values,
    )
    .await?;
    let join_meta = if ctx.domain == Domain::Movies {
        "JOIN movie_metadata m ON m.id=r.metadata_id"
    } else {
        ""
    };
    let count_sql = format!(
        "SELECT count(*) FROM {} r {join_meta} LEFT JOIN library_settings s ON s.{}=r.id AND s.media_type='{}' WHERE {filter}",
        ctx.domain.table(),
        ctx.domain.target(),
        ctx.domain.name()
    );
    let total = tx
        .query(&count_sql, values.clone())
        .await?
        .next()
        .await?
        .ok_or_else(missing)?
        .get(0)?;
    let letter_offsets = if q.sort == Some(LibrarySort::Title) && total > 0 && !has_direct_selector
    {
        let title_col = LibrarySort::Title.sql(&tx, ctx.domain).await?;
        let normalized = sort_title_sql(&title_col);
        let jump_sql = format!(
            "WITH ordered AS (
                SELECT CASE WHEN substr(upper({normalized}),1,1) BETWEEN 'A' AND 'Z' THEN substr(upper({normalized}),1,1) ELSE '#' END AS bucket,
                       row_number() OVER (ORDER BY {order}) - 1 AS pos
                FROM {} r {join_meta}
                LEFT JOIN library_settings s ON s.{}=r.id AND s.media_type='{}'
                LEFT JOIN quality_profiles p ON p.id=s.quality_profile_id AND p.media_type=s.media_type
                WHERE {filter}
            )
            SELECT bucket, min(pos) FROM ordered GROUP BY bucket ORDER BY bucket",
            ctx.domain.table(),
            ctx.domain.target(),
            ctx.domain.name()
        );
        let mut jump_rows = tx.query(&jump_sql, values.clone()).await?;
        let mut map = BTreeMap::new();
        while let Some(row) = jump_rows.next().await? {
            let bucket: String = row.get(0)?;
            let pos: i64 = row.get(1)?;
            if let Ok(offset) = u32::try_from(pos) {
                map.insert(bucket, offset);
            }
        }
        (!map.is_empty()).then_some(map)
    } else {
        None
    };
    let mut items = fetch(
        &tx,
        ctx.domain,
        &filter,
        values,
        &order,
        i64::from(limit),
        i64::from(offset),
        include_seasons,
    )
    .await?;
    if let Some(columns) = q.columns {
        fields::project(&tx, ctx.domain, &columns, &mut items).await?;
    }
    if include_seasons {
        let selected = items.iter().map(|item| item.id).collect::<Vec<_>>();
        let mut revisions = season_revision::revisions(&tx, &selected).await?;
        for item in &mut items {
            item.season_revision = Some(revisions.remove(&item.id).ok_or_else(missing)?);
        }
    }
    tx.commit().await?;
    let result = LibraryPage {
        items,
        total,
        limit,
        offset,
        letter_offsets,
    };
    budget(&result)?;
    Ok(Json(result))
}
async fn detail(
    query: RawQuery,
    State(ctx): State<Context>,
    Path(raw): Path<String>,
) -> Result<Json<LibraryItem>> {
    no_query(query)?;
    let id = positive(raw.parse().map_err(|_| bad("Invalid library id"))?)?;
    let c = ctx.db.connect().await?;
    let tx = c.transaction().await?;
    let mut item = fetch(
        &tx,
        ctx.domain,
        "r.id=?",
        vec![Value::Integer(id)],
        "r.id",
        1,
        0,
        true,
    )
    .await?
    .pop()
    .ok_or_else(missing)?;
    if ctx.domain == Domain::Tv {
        let row = tx.query(
            "SELECT overview,first_aired,network,status,genres_json,imdb_id,
             (SELECT air_date_utc FROM episodes WHERE series_id=?1 AND julianday(air_date_utc)>julianday('now')
              ORDER BY julianday(air_date_utc),id LIMIT 1) FROM series WHERE id=?1",
            [id],
        ).await?.next().await?.ok_or_else(missing)?;
        item.imdb_id = row.get(5)?;
        let mut seen_aliases = BTreeSet::new();
        let alternate_titles: Vec<SeriesAlternateTitle> =
            crate::metadata::scene::list_aliases(&tx, id)
                .await?
                .into_iter()
                .filter(|entry| {
                    seen_aliases.insert((
                        entry.alias.clone(),
                        entry.scene_season,
                        entry.source.clone(),
                    ))
                })
                .map(|entry| SeriesAlternateTitle {
                    title: entry.alias,
                    scene_season: entry.scene_season,
                    source: entry.source,
                })
                .collect();
        item.series_facts = Some(SeriesFacts {
            overview: row.get(0)?,
            first_aired: row.get(1)?,
            network: row.get(2)?,
            status: row.get(3)?,
            genres: row
                .get::<Option<String>>(4)?
                .map(|json| serde_json::from_str(&json))
                .transpose()
                .map_err(|_| {
                    Error(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "invalid_series_genres",
                        "Invalid stored series genres",
                    )
                })?
                .unwrap_or_default(),
            next_airing: row.get(6)?,
            alternate_titles: (!alternate_titles.is_empty()).then_some(alternate_titles),
        });
    }
    let (fanart_kind, fanart_owner) = match ctx.domain {
        Domain::Tv => ("series", item.tvdb_id),
        Domain::Movies => ("movie", item.tmdb_id),
    };
    if let Some(owner_id) = fanart_owner {
        let has_fanart = tx
            .query(
                "SELECT EXISTS(SELECT 1 FROM artwork_sources WHERE domain=?1 AND owner_id=?2 AND cover_type='fanart')",
                libsql::params![fanart_kind, owner_id],
            )
            .await?
            .next()
            .await?
            .is_some_and(|r| r.get::<i64>(0).unwrap_or(0) != 0);
        if has_fanart {
            item.fanart = crate::collections::artwork_path(fanart_kind, Some(owner_id), "fanart");
        }
    }
    tx.commit().await?;
    Ok(Json(item))
}
async fn alternative_titles(
    query: RawQuery,
    State(ctx): State<Context>,
    Path(raw): Path<String>,
) -> Result<Json<Vec<String>>> {
    no_query(query)?;
    let id = positive(raw.parse().map_err(|_| bad("Invalid library id"))?)?;
    let c = ctx.db.connect().await?;
    // The left join distinguishes a movie without aliases from a missing library movie.
    let mut rows = c
        .query(
            "SELECT a.title FROM movies m LEFT JOIN movie_alternative_titles a
             ON a.metadata_id=m.metadata_id WHERE m.id=? ORDER BY a.title LIMIT 65",
            [id],
        )
        .await?;
    let mut titles = Vec::new();
    while let Some(row) = rows.next().await? {
        let Some(title) = row.get::<Option<String>>(0)? else {
            return Ok(Json(titles));
        };
        if titles.len() == 64 {
            return Err(Error(
                StatusCode::CONFLICT,
                "movie_alias_limit",
                "Movie has more than 64 alternative titles",
            ));
        }
        titles.push(title);
    }
    if titles.is_empty() {
        return Err(missing());
    }
    Ok(Json(titles))
}
async fn legacy(query: RawQuery, State(ctx): State<Context>) -> Result<Json<Vec<LegacySeries>>> {
    no_query(query)?;
    let c = ctx.db.connect().await?;
    let mut rows = c
        .query(
            &format!(
                "SELECT id,title,year,path,poster FROM series ORDER BY {},id LIMIT 10001",
                sort_title_sql("title")
            ),
            (),
        )
        .await?;
    let mut items = vec![];
    let mut bytes = 1024;
    while let Some(r) = rows.next().await? {
        if items.len() == 10000 {
            return Err(Error(
                StatusCode::CONFLICT,
                "pagination_required",
                "Use the paged TV library route for more than 10000 series",
            ));
        }
        let item = LegacySeries {
            id: r.get(0)?,
            title: r.get(1)?,
            year: r.get(2)?,
            path: r.get(3)?,
            poster: r.get(4)?,
        };
        bytes += serde_json::to_vec(&item)
            .map_err(|_| bad("Invalid stored series"))?
            .len()
            + 1;
        if bytes > MAX_RESPONSE {
            return Err(Error(
                StatusCode::CONFLICT,
                "pagination_required",
                "Legacy series response exceeds 8 MiB; use the paged route",
            ));
        }
        items.push(item);
    }
    Ok(Json(items))
}

pub(crate) async fn fetch(
    c: &Connection,
    d: Domain,
    filter: &str,
    mut values: Vec<Value>,
    order: &str,
    limit: i64,
    offset: i64,
    include_seasons: bool,
) -> Result<Vec<LibraryItem>> {
    // The artwork route serves a poster only when metadata recorded a source for it.
    let core = if d == Domain::Tv {
        "r.id,NULL,r.title,r.year,r.tvdb_id,r.tmdb_id,NULL,r.path,EXISTS(SELECT 1 FROM artwork_sources a WHERE a.domain='series' AND a.owner_id=r.tvdb_id AND a.cover_type='poster'),r.monitored"
    } else {
        "r.id,r.metadata_id,m.title,m.year,NULL,m.tmdb_id,m.imdb_id,r.path,EXISTS(SELECT 1 FROM artwork_sources a WHERE a.domain='movie' AND a.owner_id=m.tmdb_id AND a.cover_type='poster'),r.monitored"
    };
    let runtime = if d == Domain::Tv {
        "r.runtime,NULL,r.tvmaze_id,r.episode_order,r.dvd_mapping IS NOT NULL,r.overview,r.season_type,r.season_types_json"
    } else {
        "m.runtime,EXISTS(SELECT 1 FROM collection_movie_refreshes f WHERE f.movie_id=r.id),NULL,m.translations_json,NULL,m.overview"
    };
    let sql = format!(
        "SELECT {core},s.quality_profile_id,p.name,s.series_type,s.season_folder,s.use_scene_numbering,s.monitor_new_items,s.minimum_availability,s.added,{runtime} FROM {} r {} LEFT JOIN library_settings s ON s.{}=r.id AND s.media_type='{}' LEFT JOIN quality_profiles p ON p.id=s.quality_profile_id AND p.media_type=s.media_type WHERE {filter} ORDER BY {order} LIMIT ? OFFSET ?",
        d.table(),
        if d == Domain::Movies {
            "JOIN movie_metadata m ON m.id=r.metadata_id"
        } else {
            ""
        },
        d.target(),
        d.name()
    );
    values.push(Value::Integer(limit));
    values.push(Value::Integer(offset));
    let language = if d == Domain::Movies {
        Some(movie_info_language(c).await?)
    } else {
        None
    };
    let mut rows = c.query(&sql, values).await?;
    let mut items = vec![];
    let mut bytes = 1024;
    while let Some(r) = rows.next().await? {
        let (kind, artwork_id) = match d {
            Domain::Tv => ("series", r.get(4)?),
            Domain::Movies => ("movie", r.get(5)?),
        };
        let poster = (r.get::<i64>(8)? != 0)
            .then(|| crate::collections::artwork_path(kind, artwork_id, "poster"))
            .flatten();
        let title: String = r.get(2)?;
        let translated_title = if let Some(code) = &language {
            r.get::<Option<String>>(21)?
                .and_then(|json| crate::metadata::description::parse_translations(&json))
                .and_then(|titles| {
                    crate::metadata::description::translated_title(&titles, code, &title)
                })
        } else {
            None
        };
        let item = LibraryItem {
            columns: None,
            collection_metadata_pending: (r.get::<Option<i64>>(19)? == Some(1)).then_some(true),
            series_facts: None,
            runtime: r.get(18)?,
            tag_ids: crate::tags::assigned(c, d, r.get(0)?)
                .await
                .map_err(tag_error)?,
            id: r.get(0)?,
            media_type: d,
            metadata_id: r.get(1)?,
            title,
            translated_title,
            year: r.get(3)?,
            tvdb_id: r.get(4)?,
            tmdb_id: r.get(5)?,
            tvmaze_id: r.get(20)?,
            imdb_id: r.get(6)?,
            path: r.get(7)?,
            poster,
            overview: r
                .get::<Option<String>>(23)?
                .filter(|s| !s.trim().is_empty()),
            fanart: None,
            monitored: r.get::<i64>(9)? != 0,
            settings: Settings {
                episode_order: if d == Domain::Tv { r.get(21)? } else { None },
                season_type: if d == Domain::Tv { r.get(24)? } else { None },
                dvd_available: d == Domain::Tv
                    && (r.get::<i64>(22)? != 0
                        || episode_order::dvd_advertised(r.get::<Option<String>>(25)?.as_deref())),
                quality_profile_id: r.get(10)?,
                profile_name: r.get(11)?,
                series_type: r.get(12)?,
                season_folder: r.get::<Option<i64>>(13)?.map(|v| v != 0),
                use_scene_numbering: r.get::<Option<i64>>(14)?.map(|v| v != 0),
                monitor_new_items: r.get(15)?,
                minimum_availability: r.get(16)?,
                added: r.get(17)?,
            },
            statistics: Statistics::empty(d),
            season_revision: None,
            seasons: if include_seasons && d == Domain::Tv {
                Some(vec![])
            } else {
                None
            },
            is_available: None,
        };
        bytes += serde_json::to_vec(&item)
            .map_err(|_| bad("Invalid stored library data"))?
            .len()
            + 1;
        if bytes > MAX_RESPONSE {
            return Err(Error(
                StatusCode::CONFLICT,
                "pagination_required",
                "Library response exceeds 8 MiB; use a smaller selection",
            ));
        }
        items.push(item);
    }
    drop(rows);
    if items.is_empty() {
        return Ok(items);
    }
    let selected: Vec<Value> = items.iter().map(|i| Value::Integer(i.id)).collect();
    let placeholders = placeholders(selected.len());
    let positions: BTreeMap<_, _> = items.iter().enumerate().map(|(i, r)| (r.id, i)).collect();
    if d == Domain::Tv {
        let mut rows=c.query(&format!("SELECT series_id,count(*),sum(episode_file_id IS NOT NULL),sum(episode_file_id IS NOT NULL OR (monitored=1 AND julianday(air_date_utc)<=julianday('now'))) FROM episodes WHERE series_id IN ({placeholders}) GROUP BY series_id"),selected.clone()).await?;
        while let Some(r) = rows.next().await? {
            let stats = &mut items[positions[&r.get::<i64>(0)?]].statistics;
            stats.total_episode_count = Some(r.get(1)?);
            stats.episode_file_count = Some(r.get(2)?);
            stats.episode_count = Some(r.get::<Option<i64>>(3)?.unwrap_or(0));
        }
        let mut rows=c.query(&format!("SELECT series_id,sum(number>0) FROM seasons WHERE series_id IN ({placeholders}) GROUP BY series_id"),selected.clone()).await?;
        while let Some(r) = rows.next().await? {
            items[positions[&r.get::<i64>(0)?]].statistics.season_count = Some(r.get(1)?);
        }
    }
    let file_table = if d == Domain::Tv {
        "episode_files"
    } else {
        "movie_files"
    };
    let target = if d == Domain::Tv {
        "episode_file_id"
    } else {
        "movie_file_id"
    };
    let mut rows=c.query(&format!("SELECT f.{owner},count(*),count(m.size),CASE WHEN count(*)=count(m.size) THEN sum(m.size) ELSE NULL END FROM {file_table} f LEFT JOIN file_metadata m ON m.{target}=f.id AND m.media_type=? WHERE f.{owner} IN ({placeholders}) AND {active} GROUP BY f.{owner}",owner=d.target(),active=crate::media_files::active_file_sql(d.name())),std::iter::once(Value::Text(d.name().into())).chain(selected.clone()).collect::<Vec<_>>()).await?;
    while let Some(r) = rows.next().await? {
        let stats = &mut items[positions[&r.get::<i64>(0)?]].statistics;
        stats.file_count = r.get(1)?;
        stats.known_size_file_count = r.get(2)?;
        stats.size_on_disk = r.get(3)?;
    }
    if include_seasons && d == Domain::Tv {
        let mut rows=c.query(&format!("SELECT s.series_id,s.number,s.monitored,s.title,count(e.id),count(e.episode_file_id),coalesce(sum(e.episode_file_id IS NOT NULL OR (e.monitored=1 AND julianday(e.air_date_utc)<=julianday('now'))),0) FROM seasons s LEFT JOIN episodes e ON e.series_id=s.series_id AND e.season=s.number WHERE s.series_id IN ({placeholders}) GROUP BY s.series_id,s.number ORDER BY s.series_id,s.number"),selected.clone()).await?;
        while let Some(r) = rows.next().await? {
            let seasons = items[positions[&r.get::<i64>(0)?]]
                .seasons
                .as_mut()
                .unwrap();
            if seasons.len() >= MAX_SEASONS {
                return Err(Error(
                    StatusCode::CONFLICT,
                    "pagination_required",
                    "Series detail exceeds 1000 seasons",
                ));
            }
            let mut statistics = Statistics::empty(d);
            statistics.total_episode_count = Some(r.get(4)?);
            statistics.episode_file_count = Some(r.get(5)?);
            statistics.episode_count = Some(r.get(6)?);
            statistics.season_count = None;
            seasons.push(Season {
                number: r.get(1)?,
                monitored: r.get::<i64>(2)? != 0,
                title: r.get(3)?,
                statistics,
            });
        }
        let mut rows=c.query(&format!("SELECT series_id,season,count(*),count(size),CASE WHEN count(*)=count(size) THEN sum(size) ELSE NULL END FROM (SELECT DISTINCT e.series_id,e.season,f.id,m.size FROM episodes e JOIN episode_files f ON f.id=e.episode_file_id AND f.series_id=e.series_id LEFT JOIN file_metadata m ON m.episode_file_id=f.id AND m.media_type='tv' WHERE e.series_id IN ({placeholders})) GROUP BY series_id,season"),selected).await?;
        while let Some(r) = rows.next().await? {
            let item = &mut items[positions[&r.get::<i64>(0)?]];
            let season_number = r.get::<i64>(1)?;
            if let Some(season) = item
                .seasons
                .as_mut()
                .unwrap()
                .iter_mut()
                .find(|s| s.number == season_number)
            {
                season.statistics.file_count = r.get(2)?;
                season.statistics.known_size_file_count = r.get(3)?;
                season.statistics.size_on_disk = r.get(4)?;
            }
        }
    }
    budget(&items)?;
    Ok(items)
}

fn season_ids(seasons: &[SeasonInput]) -> Result<()> {
    if seasons.len() > MAX_SEASONS
        || seasons.iter().any(|s| s.number < 0)
        || seasons
            .iter()
            .map(|s| s.number)
            .collect::<BTreeSet<_>>()
            .len()
            != seasons.len()
    {
        return Err(bad(
            "Expected at most 1000 distinct nonnegative season numbers",
        ));
    }
    Ok(())
}
fn changed<T>(value: &Change<T>) -> bool {
    !matches!(value, Change::Missing)
}
fn enum_value<T: Serialize>(value: &Change<T>) -> Option<Value> {
    match value {
        Change::Missing => None,
        Change::Null => Some(Value::Null),
        Change::Value(v) => Some(Value::Text(
            serde_json::to_value(v)
                .unwrap()
                .as_str()
                .unwrap()
                .to_owned(),
        )),
    }
}
fn boolean_value(value: &Change<bool>) -> Option<Value> {
    match value {
        Change::Missing => None,
        Change::Null => Some(Value::Null),
        Change::Value(v) => Some(Value::Integer(i64::from(*v))),
    }
}
fn tag_error(e: crate::qualities::Error) -> Error {
    Error(e.0, e.1, e.2)
}
fn patch_fields(d: Domain, p: &Patch) -> Result<Vec<(&'static str, Value)>> {
    match &p.episode_order {
        Change::Missing => {}
        Change::Value(order) if d == Domain::Tv && matches!(order.as_str(), "aired" | "dvd") => {}
        _ => return Err(bad("Episode order must be aired or dvd for a TV series")),
    }
    match &p.season_type {
        Change::Missing => {}
        Change::Value(order) if d == Domain::Tv && crate::metadata::valid_order(order) => {}
        _ => return Err(bad("Season type must be a valid TV order identifier")),
    }
    if let (Change::Value(ep_order), Change::Value(st)) = (&p.episode_order, &p.season_type) {
        let expected = if st == "dvd" { "dvd" } else { "aired" };
        if ep_order != expected {
            return Err(bad("Conflicting episode_order and season_type"));
        }
    }
    if p.episode_monitor.is_some() && (d != Domain::Tv || p.seasons.is_some()) {
        return Err(bad(
            "An episode preset requires TV and cannot override explicit seasons",
        ));
    }
    match &p.tags {
        Change::Null => {
            return Err(bad(
                "Tags cannot be null; use replace with an empty ID array",
            ));
        }
        Change::Value(a) => crate::tags::validate(a).map_err(bad)?,
        Change::Missing => {}
    }
    if matches!(p.monitored, Change::Null) {
        return Err(bad("Monitoring cannot be null"));
    }
    if (d == Domain::Tv && changed(&p.minimum_availability))
        || (d == Domain::Movies
            && (changed(&p.series_type)
                || changed(&p.season_folder)
                || changed(&p.use_scene_numbering)
                || changed(&p.monitor_new_items)
                || p.seasons.is_some()))
    {
        return Err(bad("Library setting belongs to another domain"));
    }
    let mut fields = vec![];
    if let Some(v) = enum_value(&p.series_type) {
        fields.push(("series_type", v));
    }
    if let Some(v) = enum_value(&p.monitor_new_items) {
        fields.push(("monitor_new_items", v));
    }
    if let Some(v) = enum_value(&p.minimum_availability) {
        fields.push(("minimum_availability", v));
    }
    if let Some(v) = boolean_value(&p.season_folder) {
        fields.push(("season_folder", v));
    }
    if let Some(v) = boolean_value(&p.use_scene_numbering) {
        fields.push(("use_scene_numbering", v));
    }
    match p.quality_profile_id {
        Change::Missing => {}
        Change::Null => fields.push(("quality_profile_id", Value::Null)),
        Change::Value(id) => fields.push(("quality_profile_id", Value::Integer(positive(id)?))),
    }
    if let Some(seasons) = &p.seasons {
        season_ids(seasons)?;
    }
    Ok(fields)
}
async fn patch(c: &Connection, d: Domain, id: i64, p: &Patch, creating: bool) -> Result<()> {
    let fields = patch_fields(d, p)?;
    if let Change::Value(season_type) = &p.season_type {
        episode_order::select_season_type(c, id, season_type).await?;
    } else if let Change::Value(order) = &p.episode_order {
        episode_order::select(c, id, order).await?;
    }
    if let Change::Value(a) = &p.tags {
        crate::tags::assign(c, d, id, a, true)
            .await
            .map_err(tag_error)?;
    } else if creating && matches!(p.tags, Change::Missing) {
        // Native creation owns its initial empty set, even if an old snapshot mapping reuses an ID.
        crate::tags::assign(
            c,
            d,
            id,
            &crate::tags::Assignment {
                mode: crate::tags::Mode::Replace,
                ids: vec![],
            },
            true,
        )
        .await
        .map_err(tag_error)?;
    }
    if let Change::Value(profile) = p.quality_profile_id {
        let mut rows = c
            .query(
                "SELECT id FROM quality_profiles WHERE id=? AND media_type=?",
                params![profile, d.name()],
            )
            .await?;
        if rows.next().await?.is_none() {
            return Err(bad("Quality profile does not exist in this media domain"));
        }
    }
    if !creating
        && fields.is_empty()
        && !changed(&p.episode_order)
        && !changed(&p.season_type)
        && !changed(&p.monitored)
        && p.episode_monitor.is_none()
        && !changed(&p.tags)
        && p.seasons.as_ref().is_none_or(Vec::is_empty)
    {
        return Err(bad("Update requires a supported setting"));
    }
    c.execute(
        &format!(
            "INSERT INTO library_settings(media_type,{}) VALUES(?,?) ON CONFLICT({}) DO NOTHING",
            d.target(),
            d.target()
        ),
        params![d.name(), id],
    )
    .await?;
    for (column, value) in fields {
        c.execute(
            &format!(
                "UPDATE library_settings SET {column}=? WHERE {}=?",
                d.target()
            ),
            vec![value, Value::Integer(id)],
        )
        .await?;
    }
    if let Change::Value(monitored) = p.monitored {
        c.execute(
            &format!("UPDATE {} SET monitored=? WHERE id=?", d.table()),
            params![i64::from(monitored), id],
        )
        .await?;
    }
    if let Some(mode) = p.episode_monitor {
        apply_episode_monitor(c, id, mode).await?;
    }
    if let Some(seasons) = &p.seasons {
        for season in seasons {
            if creating {
                c.execute(
                    "INSERT INTO seasons(series_id,number,monitored)VALUES(?,?,?)",
                    params![id, season.number, i64::from(season.monitored)],
                )
                .await?;
            } else {
                let old = c
                    .query(
                        "SELECT monitored FROM seasons WHERE series_id=? AND number=?",
                        params![id, season.number],
                    )
                    .await?
                    .next()
                    .await?
                    .ok_or_else(missing)?
                    .get::<i64>(0)?;
                if old != i64::from(season.monitored) {
                    c.execute(
                        "UPDATE seasons SET monitored=? WHERE series_id=? AND number=?",
                        params![i64::from(season.monitored), id, season.number],
                    )
                    .await?;
                    c.execute(
                        "UPDATE episodes SET monitored=? WHERE series_id=? AND season=?",
                        params![i64::from(season.monitored), id, season.number],
                    )
                    .await?;
                }
            }
        }
    }
    Ok(())
}
async fn update(
    query: RawQuery,
    State(ctx): State<Context>,
    Path(raw): Path<String>,
    b: std::result::Result<Json<Patch>, JsonRejection>,
) -> Result<Json<LibraryItem>> {
    no_query(query)?;
    let id = positive(raw.parse().map_err(|_| bad("Invalid library id"))?)?;
    let mut result = persist(&ctx, vec![Update::plain(id, body(b)?)]).await?;
    Ok(Json(result.remove(0)))
}
async fn bulk(
    query: RawQuery,
    State(ctx): State<Context>,
    b: std::result::Result<Json<Bulk>, JsonRejection>,
) -> Result<Json<Vec<LibraryItem>>> {
    no_query(query)?;
    Ok(Json(persist(&ctx, body(b)?.items).await?))
}
async fn editor(
    query: RawQuery,
    State(ctx): State<Context>,
    b: std::result::Result<Json<Editor>, JsonRejection>,
) -> Result<Json<Vec<LibraryItem>>> {
    no_query(query)?;
    let req = body(b)?;
    let items = ids(req.ids)?
        .into_iter()
        .map(|id| Update::plain(id, req.patch.clone()))
        .collect();
    Ok(Json(persist(&ctx, items).await?))
}
pub(crate) async fn edit_memberships(
    db: Arc<Database>,
    domain: Domain,
    ids: &[i64],
    settings: &Patch,
) -> Result<()> {
    let c = db.connect().await?;
    let tx = db.begin_write(&c).await?;
    // V3 returns its own paged view. Keep one write transaction even across native batches.
    let outcome = async {
        for batch in ids.chunks(MAX_IDS) {
            let count = tx
                .query(
                    &format!(
                        "SELECT count(*) FROM {} WHERE id IN ({})",
                        domain.table(),
                        placeholders(batch.len())
                    ),
                    libsql::params_from_iter(batch.iter().copied()),
                )
                .await?
                .next()
                .await?
                .ok_or_else(missing)?
                .get::<i64>(0)?;
            if count != batch.len() as i64 {
                return Err(missing());
            }
            for &id in batch {
                apply_update(&tx, domain, id, settings, None).await?;
            }
        }
        Ok(())
    }
    .await;
    match outcome {
        Ok(()) => tx.commit().await?,
        Err(e) => {
            tx.rollback().await?;
            return Err(e);
        }
    }
    Ok(())
}

async fn apply_update(
    c: &Connection,
    domain: Domain,
    id: i64,
    settings: &Patch,
    preset: Option<EpisodeMonitor>,
) -> Result<()> {
    patch(c, domain, id, settings, false).await?;
    // V3 season passes validate and apply explicit seasons before the episode preset.
    if let Some(mode) = preset.filter(|_| settings.seasons.is_some()) {
        apply_episode_monitor(c, id, mode).await?;
    }
    // An explicit tag assignment in the same request is the user's decision for that request.
    if !changed(&settings.tags) {
        crate::autotagging::apply_item(c, domain, id)
            .await
            .map_err(tag_error)?;
    }
    Ok(())
}
pub(crate) async fn edit_tv_monitoring(
    db: Arc<Database>,
    edits: Vec<(i64, Patch)>,
    preset: Option<EpisodeMonitor>,
) -> Result<()> {
    let updates = edits
        .into_iter()
        .map(|(id, mut patch)| {
            if patch.seasons.is_none() {
                patch.episode_monitor = preset;
            }
            Update::plain(id, patch)
        })
        .collect();
    persist_with_season_pass(
        &Context {
            db,
            domain: Domain::Tv,
        },
        updates,
        preset,
    )
    .await
    .map(|_| ())
}

async fn persist(ctx: &Context, items: Vec<Update>) -> Result<Vec<LibraryItem>> {
    persist_with_season_pass(ctx, items, None).await
}

async fn persist_with_season_pass(
    ctx: &Context,
    items: Vec<Update>,
    preset: Option<EpisodeMonitor>,
) -> Result<Vec<LibraryItem>> {
    let selected = ids(items.iter().map(|i| i.id).collect())?;
    for i in &items {
        patch_fields(ctx.domain, &i.patch)?;
    }
    let c = ctx.db.connect().await?;
    let tx = ctx.db.begin_write(&c).await?;
    let outcome = async {
        season_revision::verify(&tx, ctx.domain, &selected, &items).await?;
        for item in items {
            let mut rows = tx
                .query(
                    &format!("SELECT id FROM {} WHERE id=?", ctx.domain.table()),
                    [item.id],
                )
                .await?;
            if rows.next().await?.is_none() {
                return Err(missing());
            }
            drop(rows);
            apply_update(&tx, ctx.domain, item.id, &item.patch, preset).await?;
        }
        let include = selected.len() == 1;
        fetch(
            &tx,
            ctx.domain,
            &format!("r.id IN ({})", placeholders(selected.len())),
            selected.into_iter().map(Value::Integer).collect(),
            "r.id",
            MAX_IDS as i64,
            0,
            include,
        )
        .await
    }
    .await;
    match outcome {
        Ok(items) => {
            tx.commit().await?;
            Ok(items)
        }
        Err(e) => {
            tx.rollback().await?;
            Err(e)
        }
    }
}

pub(crate) fn normalized_path(raw: &str) -> Option<String> {
    path(raw).ok()
}

fn path(raw: &str) -> Result<String> {
    if raw.len() > 4096
        || !raw.starts_with('/')
        || raw.contains('\\')
        || raw.chars().any(char::is_control)
        || raw.split('/').any(|s| matches!(s, "." | ".."))
    {
        return Err(bad(
            "Path must be an absolute POSIX directory without traversal or control characters",
        ));
    }
    let value = format!(
        "/{}",
        raw.split('/')
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("/")
    );
    if value == "/" {
        return Err(bad("A library item needs a dedicated directory"));
    }
    Ok(value)
}
fn title(raw: Option<&str>) -> Result<&str> {
    raw.filter(|s| !s.trim().is_empty() && s.len() <= 1024 && !s.chars().any(char::is_control))
        .ok_or_else(|| bad("Title must contain 1 to 1024 bytes without control characters"))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct HttpCreate {
    title: Option<String>,
    year: Option<i64>,
    tvdb_id: Option<i64>,
    tmdb_id: Option<i64>,
    tvmaze_id: Option<i64>,
    imdb_id: Option<String>,
    metadata_id: Option<i64>,
    path: String,
    #[serde(default)]
    settings: Patch,
}
async fn create(
    query: RawQuery,
    State(ctx): State<Context>,
    b: std::result::Result<Json<HttpCreate>, JsonRejection>,
) -> Result<(StatusCode, Json<LibraryItem>)> {
    no_query(query)?;
    let input = body(b)?;
    let tvmaze_id = match (ctx.domain, input.tvmaze_id) {
        (Domain::Movies, Some(_)) => return Err(bad("Catalog identity belongs to another domain")),
        (Domain::Tv, Some(id)) => Some(positive(id)?),
        (_, None) => None,
    };
    let req = Create {
        title: input.title,
        year: input.year,
        tvdb_id: input.tvdb_id,
        tmdb_id: input.tmdb_id,
        imdb_id: input.imdb_id,
        metadata_id: input.metadata_id,
        path: input.path,
        settings: input.settings,
    };
    let item =
        store_memberships_with_tvmaze(&ctx.db, ctx.domain, vec![(req, tvmaze_id)], i64::MAX, false)
            .await?
            .pop()
            .ok_or_else(missing)?;
    Ok((StatusCode::CREATED, Json(item)))
}

pub(crate) async fn add_membership(
    db: &Database,
    d: Domain,
    req: Create,
    max_id: i64,
) -> Result<LibraryItem> {
    store_memberships(db, d, vec![req], max_id, false)
        .await?
        .pop()
        .ok_or_else(missing)
}

/// Admit titles that already have a folder and queue the metadata refresh of each one. A movie
/// the catalog knows keeps its stored facts; the declared ones only name a new entry.
pub(crate) async fn import_memberships(
    db: &Database,
    d: Domain,
    requests: Vec<Create>,
    max_id: i64,
) -> Result<Vec<LibraryItem>> {
    store_memberships(db, d, requests, max_id, true).await
}

/// Point an imported movie at its catalog entry when there is one.
async fn reuse_catalog(c: &Connection, req: &mut Create) -> Result<()> {
    let Some(tmdb) = req.tmdb_id else {
        return Ok(());
    };
    let known = c
        .query("SELECT id FROM movie_metadata WHERE tmdb_id=?", [tmdb])
        .await?
        .next()
        .await?;
    if let Some(row) = known {
        req.metadata_id = Some(row.get(0)?);
        (req.title, req.year, req.tmdb_id, req.imdb_id) = (None, None, None, None);
    }
    Ok(())
}

async fn queue_refresh(c: &Connection, d: Domain, id: i64) -> Result<()> {
    use crate::commands::{self, CommandPriority, metadata};
    let target = match d {
        Domain::Tv => metadata::MetadataRefreshTarget::Tv { series_id: id },
        Domain::Movies => metadata::MetadataRefreshTarget::Movies { movie_id: id },
    };
    let queued =
        async { metadata::enqueue(c, target, CommandPriority::Normal, commands::now()?).await };
    queued.await.map(|_| ()).map_err(|error: commands::Error| {
        Error(error.0, error.1, "The metadata refresh could not be queued")
    })
}

/// Admit a bounded set of declared library memberships in one transaction.
/// No source files are transferred or provider requests made.
async fn store_memberships(
    db: &Database,
    d: Domain,
    requests: Vec<Create>,
    max_id: i64,
    import: bool,
) -> Result<Vec<LibraryItem>> {
    store_memberships_with_tvmaze(
        db,
        d,
        requests.into_iter().map(|req| (req, None)).collect(),
        max_id,
        import,
    )
    .await
}

async fn store_memberships_with_tvmaze(
    db: &Database,
    d: Domain,
    requests: Vec<(Create, Option<i64>)>,
    max_id: i64,
    import: bool,
) -> Result<Vec<LibraryItem>> {
    if requests.is_empty() || requests.len() > MAX_IDS {
        return Err(bad("Invalid membership batch size"));
    }
    let paths = requests
        .iter()
        .map(|(req, _)| validate_create(d, req))
        .collect::<Result<Vec<_>>>()?;
    let c = db.connect().await?;
    let tx = c
        .transaction_with_behavior(libsql::TransactionBehavior::Immediate)
        .await?;
    let outcome: Result<Vec<LibraryItem>> = async {
        let mut items = Vec::with_capacity(requests.len());
        for ((mut req, tvmaze_id), path) in requests.into_iter().zip(paths) {
            if import {
                reuse_catalog(&tx, &mut req).await?;
            }
            let item = create_record_with_tvmaze(&tx, d, &mut req, &path, tvmaze_id).await?;
            if item.id > max_id {
                return Err(conflict());
            }
            if import {
                queue_refresh(&tx, d, item.id).await?;
            }
            items.push(item);
        }
        Ok(items)
    }
    .await;
    match outcome {
        Ok(item) => {
            tx.commit().await?;
            Ok(item)
        }
        Err(e) => {
            tx.rollback().await?;
            Err(e)
        }
    }
}

fn validate_create(d: Domain, req: &Create) -> Result<String> {
    let path = path(&req.path)?;
    if req.year.is_some_and(|v| !(1..=9999).contains(&v)) {
        return Err(bad("Year must be 1 to 9999 or null"));
    }
    if req.imdb_id.as_ref().is_some_and(|s| {
        !s.starts_with("tt")
            || s.len() < 3
            || s.len() > 32
            || !s[2..].bytes().all(|b| b.is_ascii_digit())
    }) {
        return Err(bad("IMDb id must be tt followed by digits"));
    }
    if d == Domain::Tv
        && (req.tmdb_id.is_some() || req.imdb_id.is_some() || req.metadata_id.is_some())
        || d == Domain::Movies && req.tvdb_id.is_some()
    {
        return Err(bad("Catalog identity belongs to another domain"));
    }
    patch_fields(d, &req.settings)?;
    Ok(path)
}

/// The path of a title that is added below `root` without a person choosing its folder.
pub(crate) async fn title_path(
    c: &Connection,
    domain: Domain,
    root: &str,
    title: &str,
    item: crate::naming::render::ItemNamingFacts,
) -> Result<String> {
    let named = async {
        crate::naming::plan::TitleFolders::read(c, domain)
            .await?
            .path(c, root, title, item)
            .await
    };
    named.await.map_err(|e| Error(e.0, e.1, e.2))
}

async fn check_path(c: &Connection, path: &str) -> Result<()> {
    let sql = format!("SELECT 1 FROM (
        SELECT {STORED_PATH} AS path FROM (SELECT path FROM series UNION ALL SELECT path FROM movies) r
    ) WHERE path=?1 OR substr(path,1,length(?1)+1)=?1||'/'
      OR substr(?1,1,length(path)+1)=path||'/' LIMIT 1");
    if c.query(&sql, [path]).await?.next().await?.is_some() {
        return Err(conflict());
    }
    Ok(())
}

async fn create_record(
    c: &Connection,
    d: Domain,
    req: &mut Create,
    path: &str,
) -> Result<LibraryItem> {
    create_record_with_tvmaze(c, d, req, path, None).await
}

async fn create_record_with_tvmaze(
    c: &Connection,
    d: Domain,
    req: &mut Create,
    path: &str,
    tvmaze_id: Option<i64>,
) -> Result<LibraryItem> {
    check_path(c, path).await?;
    let id = if d == Domain::Tv {
        let tvdb_id = positive(req.tvdb_id.ok_or_else(|| bad("TVDB id is required"))?)?;
        let title = title(req.title.as_deref())?;
        if c.query("SELECT id FROM series WHERE tvdb_id=?", [tvdb_id])
            .await?
            .next()
            .await?
            .is_some()
        {
            return Err(conflict());
        }
        c.execute(
            &crate::db::resource_ids::insert_sql(
                "series",
                "tvdb_id,tvmaze_id,title,year,path",
                "?,?,?,?,?",
            ),
            params![tvdb_id, tvmaze_id, title, req.year, path],
        )
        .await?;
        c.last_insert_rowid()
    } else {
        let metadata = if let Some(metadata) = req.metadata_id {
            if req.title.is_some()
                || req.year.is_some()
                || req.tmdb_id.is_some()
                || req.imdb_id.is_some()
            {
                return Err(bad(
                    "Choose metadata_id or explicit catalog facts, not both",
                ));
            }
            positive(metadata)?;
            if c.query("SELECT id FROM movie_metadata WHERE id=?", [metadata])
                .await?
                .next()
                .await?
                .is_none()
            {
                return Err(missing());
            }
            metadata
        } else {
            let tmdb = positive(
                req.tmdb_id
                    .ok_or_else(|| bad("TMDB id or metadata_id is required"))?,
            )?;
            let title = title(req.title.as_deref())?;
            let existing = c
                .query(
                    "SELECT id,title,year,imdb_id FROM movie_metadata WHERE tmdb_id=?",
                    [tmdb],
                )
                .await?
                .next()
                .await?;
            if let Some(row) = existing {
                if row.get::<String>(1)? != title
                    || row.get::<Option<i64>>(2)? != req.year
                    || row.get::<Option<String>>(3)? != req.imdb_id
                {
                    return Err(conflict());
                }
                row.get(0)?
            } else {
                if let Some(imdb) = &req.imdb_id {
                    if c.query(
                        "SELECT id FROM movie_metadata WHERE imdb_id=?",
                        [imdb.clone()],
                    )
                    .await?
                    .next()
                    .await?
                    .is_some()
                    {
                        return Err(conflict());
                    }
                }
                c.execute(
                    &crate::db::resource_ids::insert_sql(
                        "movie_metadata",
                        "tmdb_id,imdb_id,title,year",
                        "?,?,?,?",
                    ),
                    params![tmdb, req.imdb_id.clone(), title, req.year],
                )
                .await?;
                c.last_insert_rowid()
            }
        };
        if c.query("SELECT id FROM movies WHERE metadata_id=?", [metadata])
            .await?
            .next()
            .await?
            .is_some()
        {
            return Err(conflict());
        }
        c.execute(
            &crate::db::resource_ids::insert_sql("movies", "metadata_id,path", "?,?"),
            params![metadata, path],
        )
        .await?;
        c.last_insert_rowid()
    };
    // Explicit native creation defaults apply only to newly created membership, never upgrades.
    if d == Domain::Tv {
        if matches!(req.settings.series_type, Change::Missing) {
            let daily = match req.tvdb_id {
                Some(tvdb_id) => crate::metadata::scene_cloud::is_daily_series(c, tvdb_id)
                    .await
                    .unwrap_or(false),
                None => false,
            };
            req.settings.series_type = Change::Value(if daily {
                SeriesType::Daily
            } else {
                SeriesType::Standard
            });
        }
        if matches!(req.settings.season_folder, Change::Missing) {
            req.settings.season_folder = Change::Value(true);
        }
        if matches!(req.settings.use_scene_numbering, Change::Missing) {
            req.settings.use_scene_numbering = Change::Value(false);
        }
        if matches!(req.settings.monitor_new_items, Change::Missing) {
            req.settings.monitor_new_items = Change::Value(NewItems::All);
        }
    } else if matches!(req.settings.minimum_availability, Change::Missing) {
        req.settings.minimum_availability = Change::Value(Availability::Released);
    }
    patch(c, d, id, &req.settings, true).await?;
    c.execute(
        &format!(
            "UPDATE library_settings SET added=strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE {}=?",
            d.target()
        ),
        [id],
    )
    .await?;
    crate::autotagging::apply_item(c, d, id)
        .await
        .map_err(tag_error)?;
    fetch(c, d, "r.id=?", vec![Value::Integer(id)], "r.id", 1, 0, true)
        .await?
        .pop()
        .ok_or_else(missing)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn patch_serialization_preserves_omission_null_and_native_enum_values() {
        for value in [
            serde_json::json!({}),
            serde_json::json!({"quality_profile_id":null}),
            serde_json::json!({"series_type":"anime","monitored":false}),
        ] {
            let patch: Patch = serde_json::from_value(value.clone()).unwrap();
            assert_eq!(serde_json::to_value(patch).unwrap(), value);
        }
    }
}

#[derive(Clone)]
struct MetadataContext {
    db: Arc<Database>,
    client: Arc<crate::metadata::MetadataClient>,
    domain: Domain,
}
#[derive(Deserialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
#[ts(rename = "MetadataLookupQuery")]
pub struct LookupQuery {
    pub term: String,
    #[serde(default)]
    #[ts(optional)]
    pub season_type: Option<String>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DetailOrderQuery {
    #[serde(default)]
    season_type: Option<String>,
}
#[derive(Deserialize, Serialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
#[ts(rename = "SeriesLookupAdd")]
pub struct SeriesLookupAdd {
    pub tvdb_id: i64,
    pub path: String,
    #[serde(
        default,
        deserialize_with = "change",
        skip_serializing_if = "Change::is_missing"
    )]
    #[ts(as = "Option<i64>", optional)]
    pub root_folder_id: Change<i64>,
    #[serde(
        default,
        deserialize_with = "change",
        skip_serializing_if = "Change::is_missing"
    )]
    #[ts(as = "Option<bool>", optional)]
    pub create_folder: Change<bool>,
    #[serde(default)]
    #[ts(as = "Option<Patch>", optional)]
    pub settings: Patch,
}
#[derive(Deserialize, Serialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
#[ts(rename = "MovieLookupAdd")]
pub struct MovieLookupAdd {
    #[ts(optional)]
    pub member_of: Option<i64>,
    #[serde(default)]
    #[ts(as = "Option<bool>", optional)]
    pub search_on_add: bool,
    pub tmdb_id: i64,
    pub path: String,
    #[serde(
        default,
        deserialize_with = "change",
        skip_serializing_if = "Change::is_missing"
    )]
    #[ts(as = "Option<i64>", optional)]
    pub root_folder_id: Change<i64>,
    #[serde(
        default,
        deserialize_with = "change",
        skip_serializing_if = "Change::is_missing"
    )]
    #[ts(as = "Option<bool>", optional)]
    pub create_folder: Change<bool>,
    #[serde(default)]
    #[ts(as = "Option<Patch>", optional)]
    pub settings: Patch,
    #[serde(default)]
    #[ts(as = "Option<crate::collections::CollectionMonitoring>", optional)]
    pub monitor: crate::collections::CollectionMonitoring,
    #[ts(optional = nullable)]
    pub collection_expected_revision: Option<i64>,
}

type LookupHttp<T> = std::result::Result<T, Response>;
/// Inject one bounded metadata client; fixed production origins or owned loopback test origins.
pub fn metadata_router(db: Arc<Database>, client: Arc<crate::metadata::MetadataClient>) -> Router {
    Router::new()
        .route("/api/v1/metadata/origins", get(metadata_origins))
        .route(
            "/api/v1/tv/series/lookup",
            get(metadata_search).post(selected_tv),
        )
        .route("/api/v1/tv/series/lookup/{id}", get(metadata_detail))
        .with_state(MetadataContext {
            db: db.clone(),
            client: client.clone(),
            domain: Domain::Tv,
        })
        .merge(crate::metadata::tv_source::folder_router(
            db.clone(),
            client.clone(),
        ))
        .merge(
            Router::new()
                .route(
                    "/api/v1/movies/lookup",
                    get(metadata_search).post(selected_movie),
                )
                .route("/api/v1/movies/lookup/{id}", get(metadata_detail))
                .route(
                    "/api/v1/movies/discover",
                    axum::routing::post(discovery::change),
                )
                .with_state(MetadataContext {
                    db,
                    client,
                    domain: Domain::Movies,
                }),
        )
        .layer(DefaultBodyLimit::max(256 * 1024))
}
async fn metadata_origins(
    State(ctx): State<MetadataContext>,
    query: RawQuery,
) -> LookupHttp<Json<crate::metadata::MetadataOriginStatus>> {
    no_query(query).map_err(IntoResponse::into_response)?;
    Ok(Json(ctx.client.config_status()))
}
async fn metadata_search(
    State(ctx): State<MetadataContext>,
    query: std::result::Result<Query<LookupQuery>, QueryRejection>,
) -> LookupHttp<Json<Vec<crate::metadata::LookupResult>>> {
    let query = query
        .map_err(|_| bad("Expected one bounded metadata lookup term").into_response())?
        .0;
    let result = match ctx.domain {
        Domain::Tv => {
            ctx.client
                .lookup_tv_order(
                    &ctx.db,
                    &query.term,
                    query.season_type.as_deref().unwrap_or("official"),
                )
                .await
        }
        Domain::Movies => {
            if query.season_type.is_some() {
                return Err(bad("season_type applies only to TV lookups").into_response());
            }
            ctx.client.lookup_movie(&query.term).await
        }
    };
    let mut results = result.map_err(IntoResponse::into_response)?;
    // The catalogue answered. A storage problem here must not hide its results.
    if let Err(error) = identify_results(&ctx.db, ctx.domain, &mut results).await {
        eprintln!("event=lookup_enrichment_failed error={error}");
    }
    Ok(Json(results))
}
/// Whether the recorded artwork of an owner has a poster; `None` when nothing is recorded.
async fn recorded_poster(
    c: &libsql::Connection,
    owner: crate::artwork::ArtworkOwner,
) -> libsql::Result<Option<bool>> {
    let mut rows = c
        .query(
            "SELECT max(cover_type='poster') FROM artwork_sources WHERE domain=? AND owner_id=?",
            params![owner.domain().as_str(), owner.id()],
        )
        .await?;
    match rows.next().await? {
        Some(row) => Ok(row.get::<Option<i64>>(0)?.map(|poster| poster == 1)),
        None => Ok(None),
    }
}
/// Marks results that are already in the library and makes posters loadable. Posters of titles
/// nobody adds are retired by housekeeping like any other unreferenced artwork.
async fn identify_results(
    db: &Database,
    domain: Domain,
    results: &mut [crate::metadata::LookupResult],
) -> std::result::Result<(), crate::db::Error> {
    use crate::artwork::{ArtworkOwner, CoverType, record_sources};
    let c = db.connect().await?;
    let mut fresh = Vec::new();
    for result in results.iter_mut() {
        let (sql, owner) = match domain {
            Domain::Tv => (
                "SELECT id FROM series WHERE tvdb_id=? LIMIT 1",
                ArtworkOwner::series(result.external_id),
            ),
            Domain::Movies => (
                "SELECT m.id FROM movies m JOIN movie_metadata d ON d.id=m.metadata_id WHERE d.tmdb_id=? LIMIT 1",
                ArtworkOwner::movie(result.external_id),
            ),
        };
        let mut rows = c.query(sql, [result.external_id]).await?;
        result.library_id = match rows.next().await? {
            Some(row) => Some(row.get(0)?),
            None => None,
        };
        drop(rows);
        let Some(owner) = owner else { continue };
        let poster = result
            .images
            .take()
            .unwrap_or_default()
            .into_iter()
            .find(|(cover, _)| *cover == CoverType::Poster);
        let known = recorded_poster(&c, owner).await?;
        let route = format!(
            "/api/v1/artwork/{}/{}/poster",
            owner.domain().as_str(),
            owner.id()
        );
        match (known, poster) {
            (Some(true), _) => result.poster = Some(route),
            // Recorded sources of a refreshed title are complete; a search never replaces them.
            (None, Some(poster)) => {
                result.poster = Some(route);
                fresh.push((owner, poster));
            }
            _ => {}
        }
    }
    if fresh.is_empty() {
        return Ok(());
    }
    let mut without_poster = Vec::new();
    let saved = async {
        let tx = c
            .transaction_with_behavior(libsql::TransactionBehavior::Immediate)
            .await?;
        for (owner, poster) in &fresh {
            // A refresh may have recorded the complete set since the lookup above, and recording
            // only a poster would delete the rest of it.
            match recorded_poster(&tx, *owner).await? {
                None => {
                    record_sources(&tx, *owner, std::slice::from_ref(poster)).await?;
                }
                Some(true) => {}
                Some(false) => without_poster.push(owner.id()),
            }
        }
        tx.commit().await
    }
    .await;
    if saved.is_err() {
        without_poster = fresh.iter().map(|(owner, _)| owner.id()).collect();
    }
    // Without its source the route could only answer 404.
    for result in results.iter_mut() {
        if without_poster.contains(&result.external_id) {
            result.poster = None;
        }
    }
    Ok(saved?)
}
async fn metadata_detail(
    State(ctx): State<MetadataContext>,
    Path(raw): Path<String>,
    query: std::result::Result<Query<DetailOrderQuery>, QueryRejection>,
) -> LookupHttp<Response> {
    let order = query
        .map_err(|_| bad("Invalid metadata detail query").into_response())?
        .0
        .season_type;
    let id = raw
        .parse::<i64>()
        .ok()
        .filter(|id| (1..=9007199254740991).contains(id))
        .ok_or_else(|| bad("Invalid selected metadata identity").into_response())?;
    match ctx.domain {
        Domain::Tv => ctx
            .client
            .series_configured_order(&ctx.db, id, order.as_deref().unwrap_or("official"))
            .await
            .map(|detail| Json(detail).into_response())
            .map_err(IntoResponse::into_response),
        Domain::Movies => {
            if order.is_some() {
                return Err(bad("season_type applies only to TV lookups").into_response());
            }
            ctx.client
                .configured_movie(&ctx.db, id)
                .await
                .map(|detail| Json(detail).into_response())
                .map_err(IntoResponse::into_response)
        }
    }
}
async fn selected_tv(
    State(ctx): State<MetadataContext>,
    query: RawQuery,
    payload: std::result::Result<Json<SeriesLookupAdd>, JsonRejection>,
) -> LookupHttp<(StatusCode, Json<LibraryItem>)> {
    no_query(query).map_err(IntoResponse::into_response)?;
    let input = body(payload).map_err(IntoResponse::into_response)?;
    selected(
        ctx,
        input.tvdb_id,
        input.path,
        input.settings,
        None,
        None,
        input.root_folder_id,
        input.create_folder,
    )
    .await
}
async fn selected_movie(
    State(ctx): State<MetadataContext>,
    query: RawQuery,
    payload: std::result::Result<Json<MovieLookupAdd>, JsonRejection>,
) -> LookupHttp<(StatusCode, Json<LibraryItem>)> {
    no_query(query).map_err(IntoResponse::into_response)?;
    let input = body(payload).map_err(IntoResponse::into_response)?;
    let mut settings = input.settings;
    let enable = match input.monitor {
        crate::collections::CollectionMonitoring::MovieAndCollection => {
            settings.monitored = Change::Value(true);
            Some(input.collection_expected_revision)
        }
        crate::collections::CollectionMonitoring::None => {
            if input.collection_expected_revision.is_some() {
                return Err(
                    bad("Collection revision requires collection monitoring").into_response()
                );
            }
            settings.monitored = Change::Value(false);
            None
        }
        crate::collections::CollectionMonitoring::MovieOnly => {
            if input.collection_expected_revision.is_some() {
                return Err(
                    bad("Collection revision requires collection monitoring").into_response()
                );
            }
            None
        }
    };
    if input
        .collection_expected_revision
        .is_some_and(|r| !(1..=9007199254740991).contains(&r))
    {
        return Err(bad("Invalid collection revision").into_response());
    }
    if input
        .member_of
        .is_some_and(|id| !(1..=9007199254740991).contains(&id) || enable.is_some())
        || input.search_on_add && input.member_of.is_none()
    {
        return Err(bad("Choose a single collection member for search on add").into_response());
    }
    selected(
        ctx,
        input.tmdb_id,
        input.path,
        settings,
        enable,
        input.member_of.map(|id| (id, input.search_on_add)),
        input.root_folder_id,
        input.create_folder,
    )
    .await
}
async fn selected(
    ctx: MetadataContext,
    external_id: i64,
    rawpath: String,
    settings: Patch,
    collection_enable: Option<Option<i64>>,
    member: Option<(i64, bool)>,
    root_folder_id: Change<i64>,
    create_folder: Change<bool>,
) -> LookupHttp<(StatusCode, Json<LibraryItem>)> {
    let destination = match (root_folder_id, create_folder) {
        (Change::Missing, Change::Missing) => None,
        (
            Change::Value(id @ 1..=9_007_199_254_740_991),
            create @ (Change::Missing | Change::Value(_)),
        ) => Some((id, matches!(create, Change::Value(true)))),
        _ => {
            return Err(
                bad("Choose a valid root folder before requesting a library directory")
                    .into_response(),
            );
        }
    };
    add_inner(
        &ctx.db,
        &ctx.client,
        ctx.domain,
        external_id,
        rawpath,
        settings,
        None,
        collection_enable,
        member,
        destination,
        None,
    )
    .await
    .map(|item| (StatusCode::CREATED, Json(item)))
}

/// Which seasons start monitored when a list adds a series.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SeasonMonitor {
    All,
    None,
    FirstSeason,
    LastSeason,
    /// Exactly the supplied season overrides (a source instance's monitoring): every other catalog
    /// season starts unmonitored, and overrides for seasons the catalog lacks are ignored.
    Source,
}

/// Provenance and list policy for an add that originates from an import list. The exclusion check
/// and the provenance row run inside the same write transaction as the library insert.
pub struct ListAdd {
    pub list_id: String,
    pub list_name: String,
    pub run_id: String,
    pub season_monitor: SeasonMonitor,
    pub monitor_collection: bool,
    pub search_requested: bool,
}

pub enum AddFailure {
    /// The item is on the domain's import-list exclusion list.
    Excluded,
    /// Any other failure, already shaped as the HTTP response the manual add would return.
    Response(Response),
}

/// The one catalog-backed add path: manual "add selected result" and import-list sync both land
/// here. Every external request completes before the write transaction opens. A list add passes the
/// root folder as `rawpath`; the title's folder below it is named from the catalog facts.
pub async fn add_from_catalog(
    db: &Arc<Database>,
    client: &crate::metadata::MetadataClient,
    domain: Domain,
    external_id: i64,
    rawpath: String,
    settings: Patch,
    list: Option<&ListAdd>,
) -> std::result::Result<LibraryItem, AddFailure> {
    add_inner(
        db,
        client,
        domain,
        external_id,
        rawpath,
        settings,
        list,
        None,
        None,
        None,
        None,
    )
    .await
    .map_err(AddFailure::from)
}
impl From<Response> for AddFailure {
    fn from(response: Response) -> Self {
        if response.status() == StatusCode::LOCKED {
            Self::Excluded
        } else {
            Self::Response(response)
        }
    }
}
/// Only the external ID selects a title. Clients know it from other catalogs under another name or
/// year, so what they send besides the ID is not compared, as in the reference applications.
/// Keep both provider and generated IDs representable by the client.
pub(crate) struct CatalogSelection {
    pub max_id: i64,
    /// The submitted path is a root folder; the saved format names the title folder under it.
    pub under_root: bool,
    /// Also monitor the movie's collection, when it belongs to one.
    pub collection: bool,
}

pub(crate) async fn add_selected(
    db: &Arc<Database>,
    client: &crate::metadata::MetadataClient,
    domain: Domain,
    external_id: i64,
    path: String,
    settings: Patch,
    selection: CatalogSelection,
) -> LookupHttp<LibraryItem> {
    add_inner(
        db,
        client,
        domain,
        external_id,
        path,
        settings,
        None,
        None,
        None,
        None,
        Some(selection),
    )
    .await
}

async fn add_inner(
    db: &Arc<Database>,
    client: &crate::metadata::MetadataClient,
    domain: Domain,
    external_id: i64,
    rawpath: String,
    settings: Patch,
    list: Option<&ListAdd>,
    collection_enable: Option<Option<i64>>,
    member: Option<(i64, bool)>,
    destination: Option<(i64, bool)>,
    selection: Option<CatalogSelection>,
) -> LookupHttp<LibraryItem> {
    if !(1..=9007199254740991).contains(&external_id) {
        return Err(bad("Invalid selected metadata identity").into_response());
    }
    let mut req = Create {
        title: None,
        year: None,
        tvdb_id: None,
        tmdb_id: None,
        imdb_id: None,
        metadata_id: None,
        path: rawpath,
        settings,
    };
    let mut path = validate_create(domain, &req).map_err(IntoResponse::into_response)?;
    let folder = match destination {
        Some((id, create)) => Some(
            folder::Pending::capture(db, domain, id, &path, create)
                .await
                .map_err(IntoResponse::into_response)?,
        ),
        None => None,
    };
    // Every external request completes before opening the write transaction.
    let mut episodes = Vec::new();
    let mut monitoring = BTreeMap::new();
    let preset = req.settings.episode_monitor.take();
    let mut movie_facts = None;
    let mut collection = crate::metadata::CollectionAssociation::Absent;
    let mut tv_facts = None;
    let requested_season_type =
        match std::mem::replace(&mut req.settings.season_type, Change::Missing) {
            Change::Value(order) => {
                if domain != Domain::Tv || !crate::metadata::valid_order(&order) {
                    return Err(
                        bad("Season type must be a valid TV order identifier").into_response()
                    );
                }
                Some(order)
            }
            Change::Null => {
                return Err(bad("Season type cannot be null").into_response());
            }
            Change::Missing => None,
        };
    let legacy_dvd = matches!(&req.settings.episode_order, Change::Value(order) if order == "dvd");
    if let (Some(st), Change::Value(ep_order)) =
        (&requested_season_type, &req.settings.episode_order)
    {
        let expected = if st == "dvd" { "dvd" } else { "aired" };
        if ep_order != expected {
            return Err(bad("Conflicting episode_order and season_type").into_response());
        }
    }
    req.settings.episode_order = Change::Missing;
    let season_type = requested_season_type.unwrap_or_else(|| {
        if legacy_dvd {
            "dvd".to_owned()
        } else {
            "official".to_owned()
        }
    });
    let dvd = season_type == "dvd";
    match domain {
        Domain::Tv => {
            let mut detail = client
                .series_configured_order(db, external_id, &season_type)
                .await
                .map_err(IntoResponse::into_response)?;
            if dvd && !detail.order_from_provider {
                detail
                    .use_dvd()
                    .map_err(|_| bad(episode_order::UNAVAILABLE).into_response())?;
            }
            req.title = Some(detail.title.clone());
            req.year = detail.year;
            req.tvdb_id = Some(detail.tvdb_id);
            monitoring.extend(
                std::mem::take(&mut detail.seasons)
                    .into_iter()
                    // Specials are opt-in, as in the `all` preset and on refresh.
                    .map(|number| (number, number > 0)),
            );
            let source = list.is_some_and(|list| list.season_monitor == SeasonMonitor::Source);
            if source {
                monitoring.values_mut().for_each(|flag| *flag = false);
            }
            for season in req.settings.seasons.take().unwrap_or_default() {
                match monitoring.get_mut(&season.number) {
                    Some(flag) => *flag = season.monitored,
                    None if source => {}
                    None => {
                        return Err(
                            bad("Season override is absent from selected catalog").into_response()
                        );
                    }
                }
            }
            if let Some(list) = list {
                apply_season_monitor(&mut monitoring, list.season_monitor);
            }
            req.settings.seasons = Some(
                monitoring
                    .iter()
                    .map(|(number, monitored)| SeasonInput {
                        number: *number,
                        monitored: *monitored,
                    })
                    .collect(),
            );
            episodes = std::mem::take(&mut detail.episodes);
            tv_facts = Some(detail);
        }
        Domain::Movies => {
            let detail = client
                .configured_movie_with_collection(db, external_id)
                .await
                .map_err(IntoResponse::into_response)?;
            collection = detail.collection;
            let detail = detail.movie;
            req.title = Some(detail.title.clone());
            req.year = detail.year;
            req.tmdb_id = Some(detail.tmdb_id);
            req.imdb_id = detail.imdb_id.clone();
            movie_facts = Some(detail);
        }
    }
    if let Some(expected) = &selection {
        if external_id > expected.max_id
            || episodes
                .iter()
                .any(|episode| episode.tvdb_id > expected.max_id)
        {
            return Err(conflict().into_response());
        }
    }
    let c = db
        .connect()
        .await
        .map_err(|error| Error::from(error).into_response())?;
    let item_facts = crate::naming::render::ItemNamingFacts {
        year: req.year,
        tvdb_id: req.tvdb_id,
        tmdb_id: req.tmdb_id,
        imdb_id: match &tv_facts {
            Some(series) => series.imdb_id.clone(),
            None => req.imdb_id.clone(),
        },
    };
    if selection.as_ref().is_some_and(|s| s.under_root) {
        let name = crate::naming::plan::TitleFolders::read(&c, domain)
            .await
            .map_err(|e| Error(e.0, e.1, e.2).into_response())?
            .name(
                &c,
                req.title.as_deref().unwrap_or_default(),
                item_facts.clone(),
            )
            .await
            .map_err(|e| Error(e.0, e.1, e.2).into_response())?;
        req.path = format!("{}/{name}", path.trim_end_matches('/'));
    }
    path = validate_create(domain, &req).map_err(IntoResponse::into_response)?;
    let mut admit = async |tx: &Connection,
                           collection: crate::metadata::CollectionAssociation,
                           episodes: &[crate::metadata::EpisodeDetails]|
           -> Result<LibraryItem> {
        // Legacy rows need not be globally unique, but a new series must not
        // adopt an external episode already present in any library series.
        for chunk in episodes.chunks(MAX_IDS) {
            let values = chunk
                .iter()
                .map(|episode| Value::Integer(episode.tvdb_id))
                .collect::<Vec<_>>();
            if tx
                .query(
                    &format!(
                        "SELECT 1 FROM episodes WHERE tvdb_id IN ({}) LIMIT 1",
                        placeholders(values.len())
                    ),
                    values,
                )
                .await?
                .next()
                .await?
                .is_some()
            {
                return Err(conflict());
            }
        }
        if list.is_some() {
            if crate::import_lists::excluded(&tx, domain, external_id).await? {
                return Err(Error(
                    StatusCode::LOCKED,
                    "import_list_excluded",
                    "Item is on the import list exclusion list",
                ));
            }
        }
        if let Some((id, _)) = member
            && !crate::collections::available_member(tx, id, external_id)
                .await
                .map_err(|e| Error(e.0, e.1, e.2))?
        {
            return Err(Error(
                StatusCode::CONFLICT,
                "member_unavailable",
                "Collection membership changed. Reload the collection.",
            ));
        }
        let named = match (&list, &req.title) {
            (Some(_), Some(title)) => {
                Some(title_path(tx, domain, &path, title, item_facts.clone()).await?)
            }
            _ => None,
        };
        let path = named.as_ref().unwrap_or(&path);
        let item = create_record(&tx, domain, &mut req, path).await?;
        if selection
            .as_ref()
            .is_some_and(|expected| item.id > expected.max_id)
        {
            return Err(conflict());
        }
        if let Some(list) = list {
            crate::import_lists::record_addition(&tx, domain, item.id, external_id, list).await?;
        }
        if let Some(detail) = &tv_facts {
            episode_order::record(tx, item.id, detail, &season_type, dvd).await?;
            for (&number, title) in &detail.season_titles {
                if let Some(title) = title.as_deref() {
                    tx.execute(
                        "UPDATE seasons SET title=? WHERE series_id=? AND number=?",
                        params![title, item.id, number],
                    )
                    .await?;
                }
            }
            refresh::series_facts(tx, item.id, detail, false)
                .await
                .map_err(|error| match error {
                    refresh::Error::Storage => Error(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "database_error",
                        "Library operation failed; no partial write committed",
                    ),
                    _ => conflict(),
                })?;
        }
        if let Some(detail) = &movie_facts {
            refresh::movie_facts(tx, item.metadata_id.ok_or_else(conflict)?, detail, false)
                .await
                .map_err(|error| match error {
                    refresh::Error::Storage => Error(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "database_error",
                        "Library operation failed; no partial write committed",
                    ),
                    _ => conflict(),
                })?;
        }
        if domain == Domain::Movies {
            let enable = match &collection {
                crate::metadata::CollectionAssociation::Present(summary)
                    if selection.as_ref().is_some_and(|s| s.collection)
                        || list.is_some_and(|l| l.monitor_collection) =>
                {
                    let row = tx
                        .query(
                            "SELECT s.settings_revision FROM movie_collection_settings s
                             JOIN movie_collections c ON c.id=s.collection_id WHERE c.tmdb_id=?",
                            [summary.tmdb_id],
                        )
                        .await?
                        .next()
                        .await?;
                    Some(row.map(|row| row.get::<i64>(0)).transpose()?)
                }
                _ => collection_enable,
            };
            crate::collections::repository::adopt(
                &tx,
                item.id,
                item.metadata_id.ok_or_else(conflict)?,
                collection,
                enable,
            )
            .await
            .map_err(|error| match error {
                refresh::Error::Storage => Error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "database_error",
                    "Library operation failed; no partial write committed",
                ),
                _ => conflict(),
            })?;
        }
        if let Some((id, true)) = member {
            if !item.monitored {
                return Err(bad("Monitor the movie to search on add"));
            }
            tx.execute("INSERT INTO collection_search_requests(movie_id,collection_id,single_member,next_attempt_at,created_at) VALUES(?,?,1,0,unixepoch())",params![item.id,id]).await?;
        }
        // Catalog facts now exist, so rules that depend on them can be evaluated for the new item.
        crate::autotagging::apply_item(tx, domain, item.id)
            .await
            .map_err(tag_error)?;
        Ok(item)
    };
    let ready = if let Some(folder) = folder {
        // Check the real identity, policy, episode and collection admission rules under
        // the file-effect permit. Roll back before mkdir, then check again at commit.
        let preflight = async {
            let tx = c
                .transaction_with_behavior(libsql::TransactionBehavior::Immediate)
                .await?;
            let result = admit(&tx, collection.clone(), &episodes).await;
            tx.rollback().await?;
            result.map(|_| ())
        };
        Some(
            folder
                .finish(db, &c, preflight)
                .await
                .map_err(IntoResponse::into_response)?,
        )
    } else {
        None
    };
    let tx = c
        .transaction_with_behavior(libsql::TransactionBehavior::Immediate)
        .await
        .map_err(|error| Error::from(error).into_response())?;
    let outcome:Result<LibraryItem>=async {
        if let Some(ready) = &ready {
            ready.check_root(&tx).await?;
        }
        let item = admit(&tx, collection, &episodes).await?;
        for episode in episodes {
            let monitored=monitoring.get(&episode.season).ok_or_else(||bad("Episode season is absent from selected catalog"))?;
            tx.execute(&crate::db::resource_ids::insert_sql("episodes", "series_id,season,number,title,monitored,tvdb_id,air_date,air_date_utc,absolute_episode_number,runtime,overview,finale_type,aired_after_season_number,aired_before_season_number,aired_before_episode_number", "?,?,?,?,?,?,?,?,?,?,?,?,?,?,?"),params![item.id,episode.season,episode.number,episode.title,i64::from(*monitored),episode.tvdb_id,episode.air_date,episode.air_date_utc,episode.absolute_episode_number,episode.runtime,episode.overview,episode.finale_type,episode.aired_after_season_number,episode.aired_before_season_number,episode.aired_before_episode_number]).await?;
            if selection.as_ref().is_some_and(|expected| tx.last_insert_rowid() > expected.max_id) {
                return Err(conflict());
            }
        }
        if let Some(detail) = &tv_facts {
            crate::artwork::record_tv_sources(&tx, item.id, &detail.season_posters, &detail.episode_stills).await?;
        }
        if let Some(mode) = preset {
            apply_episode_monitor(&tx,item.id,mode).await?;
        }
        // Refresh association-based counts only after every episode has been inserted.
        fetch(&tx,domain,"r.id=?",vec![item.id.into()],"r.id",1,0,true).await?.pop().ok_or_else(missing)
    }.await;
    match outcome {
        Ok(item) => {
            tx.commit()
                .await
                .map_err(|error| Error::from(error).into_response())?;
            Ok(item)
        }
        Err(error) => {
            tx.rollback()
                .await
                .map_err(|error| Error::from(error).into_response())?;
            Err(error.into_response())
        }
    }
}
fn apply_season_monitor(monitoring: &mut BTreeMap<i64, bool>, mode: SeasonMonitor) {
    let regular: Vec<i64> = monitoring.keys().copied().filter(|n| *n >= 1).collect();
    let keep = match mode {
        SeasonMonitor::All | SeasonMonitor::Source => return,
        SeasonMonitor::None => None,
        SeasonMonitor::FirstSeason => regular.first().copied(),
        SeasonMonitor::LastSeason => regular.last().copied(),
    };
    for (number, flag) in monitoring.iter_mut() {
        *flag = Some(*number) == keep;
    }
}

#[cfg(test)]
mod episode_monitor_tests {
    use super::*;

    /// Verifies `apply_episode_monitor` against pinned Sonarr
    /// (`5c6c271fdabaf3f6dda17511672f1f2ad7596ec5`: `EpisodeMonitoredService.cs` +
    /// `EpisodeRepository.cs:194-269`):
    /// - Every non-special preset (`All`, `None`, `Future`, `Recent`, `Missing`, `Existing`,
    ///   `Pilot`, `FirstSeason`, `LastSeason`) unmonitors `season = 0` episodes and season `0`,
    ///   even when specials have future/null/recent air dates or existing/missing files.
    /// - `MonitorSpecials` / `UnmonitorSpecials` toggle ONLY `season = 0` without altering regular
    ///   episodes or reserved empty regular seasons.
    /// - `Future` reserves an empty latest regular season for `continuing`/`upcoming` series only.
    /// - `Pilot` monitors episode 1 of the first regular season while keeping every season off.
    #[tokio::test]
    async fn apply_episode_monitor_matches_pinned_sonarr_specials_and_regular_presets() {
        let dir =
            std::env::temp_dir().join(format!("hrrdarr-lib-ep-monitor-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&dir).unwrap();
        let db = Database::open_local(dir.join("lib.db")).await.unwrap();
        let c = db.connect().await.unwrap();

        // Series 1 (continuing): season 0 (3 specials: old missing, future missing, old with file),
        // season 1 (ep1 old missing, ep2 old with file, ep3 recent missing, ep4 future missing, ep5 TBA missing),
        // season 2 (empty latest season, to verify All/Future reservation).
        // Series 2 (ended): season 0 (1 special), season 1 (old missing), season 2 (empty latest season).
        c.execute_batch(
            "INSERT INTO series(id,title,path,status) VALUES
                (1,'Continuing','/synthetic/c','continuing'),
                (2,'Ended','/synthetic/e','ended');
             INSERT INTO seasons(series_id,number,monitored) VALUES
                (1,0,1),(1,1,0),(1,2,0),
                (2,0,1),(2,1,0),(2,2,0);
             INSERT INTO episode_files(id,series_id,path) VALUES
                (10,1,'/synthetic/c/s00e03.mkv'),
                (11,1,'/synthetic/c/s01e02.mkv');
             INSERT INTO episodes(id,series_id,season,number,title,monitored,air_date_utc,episode_file_id) VALUES
                (1,1,0,1,'Sp Old Missing',1,'2001-01-01 00:00:00',NULL),
                (2,1,0,2,'Sp Future',1,'2999-01-01 00:00:00',NULL),
                (3,1,0,3,'Sp Existing',1,'2001-01-01 00:00:00',10),
                (4,1,1,1,'S1E1 Pilot Old Missing',0,'2001-01-01 00:00:00',NULL),
                (5,1,1,2,'S1E2 Old Existing',0,'2001-01-01 00:00:00',11),
                (6,1,1,3,'S1E3 Recent Missing',0,datetime('now','-10 days'),NULL),
                (7,1,1,4,'S1E4 Future Missing',0,'2999-01-01 00:00:00',NULL),
                (8,1,1,5,'S1E5 TBA Missing',0,NULL,NULL),
                (9,2,0,1,'Ended Special',1,NULL,NULL),
                (10,2,1,1,'Ended S1E1',0,'2001-01-01 00:00:00',NULL);",
        )
        .await
        .unwrap();

        let state = async |series_id: i64| -> (Vec<i64>, Vec<i64>) {
            let mut eps = Vec::new();
            let mut rows = c
                .query(
                    "SELECT id FROM episodes WHERE series_id=? AND monitored=1 ORDER BY id",
                    [series_id],
                )
                .await
                .unwrap();
            while let Some(r) = rows.next().await.unwrap() {
                eps.push(r.get(0).unwrap());
            }
            let mut seasons = Vec::new();
            let mut rows = c
                .query(
                    "SELECT number FROM seasons WHERE series_id=? AND monitored=1 ORDER BY number",
                    [series_id],
                )
                .await
                .unwrap();
            while let Some(r) = rows.next().await.unwrap() {
                seasons.push(r.get(0).unwrap());
            }
            (eps, seasons)
        };

        use EpisodeMonitor::*;
        for (preset, expected_eps, expected_seasons) in [
            // All non-special presets clear season=0 even when specials start monitored.
            (All, vec![4, 5, 6, 7, 8], vec![1, 2]),
            (MonitorSpecials, vec![1, 2, 3, 4, 5, 6, 7, 8], vec![0, 1, 2]),
            (Future, vec![7, 8], vec![1, 2]),
            (MonitorSpecials, vec![1, 2, 3, 7, 8], vec![0, 1, 2]),
            (Recent, vec![6, 7, 8], vec![1]),
            (MonitorSpecials, vec![1, 2, 3, 6, 7, 8], vec![0, 1]),
            (Missing, vec![4, 6, 7, 8], vec![1]),
            (MonitorSpecials, vec![1, 2, 3, 4, 6, 7, 8], vec![0, 1]),
            (Existing, vec![5], vec![1]),
            (MonitorSpecials, vec![1, 2, 3, 5], vec![0, 1]),
            (Pilot, vec![4], vec![]),
            (MonitorSpecials, vec![1, 2, 3, 4], vec![0]),
            (UnmonitorSpecials, vec![4], vec![]),
            (FirstSeason, vec![4, 5, 6, 7, 8], vec![1]),
            (MonitorSpecials, vec![1, 2, 3, 4, 5, 6, 7, 8], vec![0, 1]),
            // Series 1 season 2 is empty, so LastSeason monitors zero episodes and zero seasons.
            (LastSeason, vec![], vec![]),
            (MonitorSpecials, vec![1, 2, 3], vec![0]),
            (None, vec![], vec![]),
        ] {
            apply_episode_monitor(&c, 1, preset).await.unwrap();
            let (eps, seasons) = state(1).await;
            assert_eq!(eps, expected_eps, "series 1 episodes for preset");
            assert_eq!(seasons, expected_seasons, "series 1 seasons for preset");
        }

        // Ended series: Future does NOT reserve the empty latest season (unlike continuing/upcoming),
        // while All DOES reserve the latest regular season, and both unmonitor specials.
        apply_episode_monitor(&c, 2, MonitorSpecials).await.unwrap();
        assert_eq!(state(2).await, (vec![9], vec![0]));
        apply_episode_monitor(&c, 2, Future).await.unwrap();
        assert_eq!(state(2).await, (vec![], vec![]));
        apply_episode_monitor(&c, 2, All).await.unwrap();
        assert_eq!(state(2).await, (vec![10], vec![1, 2]));

        // Legacy preset respects unmonitored seasons, with_files/without_files, and leaves future/TBA untouched.
        c.execute_batch(
            "UPDATE seasons SET monitored=1 WHERE series_id=1;
             UPDATE seasons SET monitored=0 WHERE series_id=1 AND number=0;
             UPDATE episodes SET monitored=1 WHERE series_id=1 AND id IN (1, 7, 8);
             UPDATE episodes SET monitored=0 WHERE series_id=1 AND id IN (4, 5);",
        )
        .await
        .unwrap();
        apply_episode_monitor(
            &c,
            1,
            Legacy {
                with_files: true,
                without_files: false,
            },
        )
        .await
        .unwrap();
        // Season 0 was unmonitored -> all specials (1,2,3) forced to 0;
        // S1E1 (4) & S1E3 (6) aired without file -> 0 (without_files=false);
        // S1E2 (5) has file -> 1 (with_files=true);
        // S1E4 (7) future & S1E5 (8) TBA -> preserved as 1!
        assert_eq!(state(1).await, (vec![5, 7, 8], vec![1, 2]));

        drop(c);
        drop(db);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
