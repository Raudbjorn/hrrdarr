//! Movie collections (api.036). Catalog membership is adopted from movie metadata and the
//! RefreshCollections command; the per-collection policy decides whether missing members are added
//! to the library. There is no TV counterpart. With search-on-add, every addition commits a durable
//! search intent in the same transaction; the command worker admits it as background searches.
pub mod repository;

#[derive(Clone, Copy, Default, serde::Deserialize, serde::Serialize, ts_rs::TS)]
#[serde(rename_all = "snake_case")]
pub enum CollectionMonitoring {
    #[default]
    MovieOnly,
    MovieAndCollection,
    None,
}

use crate::{
    api::{ApiErrorEnvelope, ApiPage, MediaDomain},
    db::Database,
    library::sort_title_sql,
    metadata::CollectionDetails,
};
use axum::{
    Json, Router,
    extract::{
        DefaultBodyLimit, Path, Query, State,
        rejection::{JsonRejection, PathRejection, QueryRejection},
    },
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::get,
};
use libsql::{Connection, params};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeSet, sync::Arc};

const MAX_ID: i64 = 9_007_199_254_740_991;
const DEFAULT_LIMIT: u16 = 50;
const MAX_LIMIT: u16 = 200;
const MAX_BULK: usize = 200;
const MAX_TAGS: usize = crate::tags::MAX_ASSIGNMENTS;

#[derive(Debug)]
pub struct Error(pub StatusCode, pub &'static str, pub &'static str);
pub type Result<T> = std::result::Result<T, Error>;
impl IntoResponse for Error {
    fn into_response(self) -> Response {
        (self.0, Json(ApiErrorEnvelope::new(self.1, self.2))).into_response()
    }
}
impl From<libsql::Error> for Error {
    fn from(_: libsql::Error) -> Self {
        Error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "database_error",
            "Collection operation failed; no partial write committed",
        )
    }
}
fn bad(message: &'static str) -> Error {
    Error(StatusCode::BAD_REQUEST, "invalid_request", message)
}
fn missing() -> Error {
    Error(
        StatusCode::NOT_FOUND,
        "collection_not_found",
        "Collection does not exist",
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, ts_rs::TS)]
#[serde(rename_all = "snake_case")]
#[ts(rename = "CollectionSearchStatus")]
pub enum SearchStatus {
    /// Awaiting admission; `error_code` explains a deferral.
    Pending,
    /// Admitted as automatic background searches, one per eligible indexer.
    Admitted,
    /// Settled without searching: the movie changed after it was added, or its metadata could not
    /// be refreshed.
    Skipped,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, ts_rs::TS)]
#[serde(rename_all = "snake_case")]
#[ts(rename = "CollectionSearchSkipReason")]
pub enum SkipReason {
    NotMonitored,
    Excluded,
    /// The movie's metadata could not be refreshed: gone upstream, or five failed refreshes.
    MetadataUnavailable,
}
/// The durable search-on-add intent a collection committed when it added this movie.
#[derive(Clone, Debug, Serialize, ts_rs::TS)]
#[ts(rename = "CollectionSearchRequest")]
pub struct SearchRequest {
    pub status: SearchStatus,
    pub skip_reason: Option<SkipReason>,
    /// Last admission failure while pending, e.g. `no_search_indexer`, `command_history_full`
    /// or `key_unavailable`; admission is retried at `next_attempt_at` (Unix seconds).
    pub error_code: Option<String>,
    pub next_attempt_at: Option<i64>,
    /// Admitted searches that are still queued, running or waiting to retry.
    pub active_searches: i64,
}
/// Where a member stands relative to the library. Every member has exactly one state.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, ts_rs::TS)]
#[serde(rename_all = "snake_case")]
#[ts(rename = "CollectionMemberState")]
pub enum MemberState {
    /// In the library with a movie file.
    Downloaded,
    /// In the library without a movie file.
    NoFile,
    /// Not in the library and blocked by an import-list or imported exclusion.
    Excluded,
    /// Not in the library; the latest graph marks it announced.
    Announced,
    /// Not in the library; the latest graph marks it in cinemas or released.
    Available,
    /// Not in the library and no release state is known (legacy or discovery-only membership).
    Unknown,
}
/// The exclusions that keep a member out of automatic additions.
#[derive(Clone, Debug, Serialize, ts_rs::TS)]
#[ts(rename = "CollectionMemberExclusion")]
pub struct MemberExclusion {
    /// Import-list exclusion id; remove it with `DELETE /api/v1/importlist/exclusions/{id}`.
    pub list_exclusion_id: Option<i64>,
    /// An exclusion imported from a Radarr snapshot. It has no edit API and is shown read-only.
    pub imported: bool,
}
#[derive(Clone, Debug, Serialize, ts_rs::TS)]
#[ts(rename = "CollectionMovie")]
pub struct Member {
    pub metadata_id: i64,
    pub tmdb_id: Option<i64>,
    pub title: String,
    pub year: Option<i64>,
    /// Release state at the last collection refresh. Missing for older snapshots.
    pub release_status: Option<String>,
    /// Library movie id when the movie is in the library; null for catalog-only members.
    pub movie_id: Option<i64>,
    pub monitored: Option<bool>,
    /// Present when a collection added this movie with search-on-add enabled.
    pub search_request: Option<SearchRequest>,
    pub state: MemberState,
    pub has_file: bool,
    pub exclusion: Option<MemberExclusion>,
    /// Facts below come from the latest collection graph; null when that graph did not supply them.
    pub original_title: Option<String>,
    /// Title in the movie information language, when the graph translated it.
    pub translated_title: Option<String>,
    pub overview: Option<String>,
    /// For the configured certification country.
    pub certification: Option<String>,
    pub ratings: Vec<crate::metadata::MovieRating>,
    /// Artwork route for the member poster; it may answer 404 until artwork is cached.
    pub poster: Option<String>,
}
/// Member counts by [`MemberState`]; the six state counts sum to `total`.
#[derive(Clone, Debug, Default, Serialize, ts_rs::TS)]
#[ts(rename = "CollectionProgress")]
pub struct Progress {
    pub total: i64,
    pub in_library: i64,
    /// Library members that are monitored.
    pub monitored: i64,
    pub downloaded: i64,
    pub no_file: i64,
    pub excluded: i64,
    pub announced: i64,
    pub available: i64,
    pub unknown: i64,
}
#[derive(Clone, Debug, Serialize, ts_rs::TS)]
#[ts(rename = "MovieCollection")]
pub struct Collection {
    pub id: i64,
    pub tmdb_id: Option<i64>,
    pub title: String,
    /// Collection title in the movie information language, when the latest graph translated it.
    pub translated_title: Option<String>,
    pub overview: Option<String>,
    pub monitored: bool,
    pub settings_revision: Option<i64>,
    pub search_on_add: bool,
    pub policy_complete: bool,
    pub quality_profile_id: Option<i64>,
    pub root_folder_id: Option<i64>,
    pub root_folder_path: Option<String>,
    pub minimum_availability: Option<String>,
    pub tag_ids: Vec<i64>,
    pub last_info_sync: Option<String>,
    pub graph_complete: bool,
    pub refresh_failed: bool,
    pub movie_count: i64,
    pub library_movie_count: i64,
    pub missing_movie_count: i64,
    /// Search-on-add intents this collection committed that are still awaiting admission or whose
    /// admitted searches have not finished.
    pub searches_pending: i64,
    pub progress: Progress,
    /// Artwork routes; they may answer 404 until artwork is cached.
    pub poster: Option<String>,
    pub fanart: Option<String>,
    /// Members are listed by the detail endpoint only; list responses carry an empty array.
    pub movies: Vec<Member>,
}

fn nullable<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(
    d: D,
) -> std::result::Result<Option<Option<T>>, D::Error> {
    Option::<T>::deserialize(d).map(Some)
}
#[derive(Clone, Debug, Default, Deserialize, Serialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
#[ts(rename = "CollectionPatch")]
pub struct Patch {
    #[serde(default)]
    #[ts(optional)]
    pub monitored: Option<bool>,
    #[serde(default)]
    #[ts(optional)]
    pub search_on_add: Option<bool>,
    #[serde(default, deserialize_with = "nullable")]
    #[ts(as = "Option<i64>", optional = nullable)]
    pub quality_profile_id: Option<Option<i64>>,
    #[serde(default, deserialize_with = "nullable")]
    #[ts(as = "Option<i64>", optional = nullable)]
    pub root_folder_id: Option<Option<i64>>,
    #[serde(default, deserialize_with = "nullable")]
    #[ts(as = "Option<crate::library::Availability>", optional = nullable)]
    pub minimum_availability: Option<Option<crate::library::Availability>>,
    /// Replaces the complete tag set applied to movies this collection adds.
    #[serde(default)]
    #[ts(optional)]
    pub tag_ids: Option<Vec<i64>>,
    /// One-shot bulk action: set monitoring on movies of this collection already in the library.
    #[serde(default)]
    #[ts(optional)]
    pub monitor_movies: Option<bool>,
}
#[derive(Debug, Deserialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
#[ts(rename = "CollectionBulkPatch")]
pub struct BulkPatch {
    pub ids: Vec<i64>,
    pub patch: Patch,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize, ts_rs::TS)]
#[serde(rename_all = "snake_case")]
pub enum CollectionSort {
    Title,
    MovieCount,
    MissingCount,
    Monitored,
    LastSync,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize, ts_rs::TS)]
#[serde(rename_all = "snake_case")]
pub enum CollectionFilter {
    All,
    Monitored,
    Unmonitored,
    Missing,
    Complete,
    IncompletePolicy,
}

#[derive(Debug, Deserialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
#[ts(rename = "CollectionQuery", optional_fields)]
pub struct ListQuery {
    limit: Option<u16>,
    offset: Option<u32>,
    monitored: Option<bool>,
    filter: Option<CollectionFilter>,
    sort: Option<CollectionSort>,
    descending: Option<bool>,
    q: Option<String>,
}

pub fn router(db: Arc<Database>) -> Router {
    Router::new()
        .route("/api/v1/movies/collections", get(list).put(bulk))
        .route("/api/v1/movies/collections/{id}", get(detail).put(update))
        .layer(DefaultBodyLimit::max(64 * 1024))
        .with_state(db)
}

fn positive(id: i64) -> Result<i64> {
    if (1..=MAX_ID).contains(&id) {
        Ok(id)
    } else {
        Err(bad("Identifiers must be positive integers"))
    }
}

/// A search-on-add intent `q` is outstanding until it settles and none of its admitted searches is
/// queued, running or waiting to retry. Shared with the RefreshCollections progress counter.
pub(crate) const OUTSTANDING_SEARCH: &str = "(q.status='pending' OR EXISTS(SELECT 1 FROM collection_search_commands k JOIN search_commands sc ON sc.id=k.command_id WHERE k.movie_id=q.movie_id AND sc.status IN ('queued','running','retry_wait')))";
const ACTIVE_SEARCHES: &str = "(SELECT count(*) FROM collection_search_commands k JOIN search_commands sc ON sc.id=k.command_id WHERE k.movie_id=q.movie_id AND sc.status IN ('queued','running','retry_wait'))";
/// Exclusion evidence for member `d` (catalog metadata); shared by detail, progress and adds.
const LIST_EXCLUSION: &str = "(SELECT x.id FROM import_list_exclusions x WHERE x.media_type='movies' AND x.external_id=d.tmdb_id)";
const IMPORTED_EXCLUSION: &str =
    "EXISTS(SELECT 1 FROM movie_import_exclusions x WHERE x.tmdb_id=d.tmdb_id AND x.excluded=1)";
/// [`MemberState`] of member `m` with catalog row `d` and optional library movie `mv`.
pub(crate) async fn available_member(c: &Connection, collection: i64, tmdb: i64) -> Result<bool> {
    Ok(c.query(&format!("SELECT 1 FROM movie_collection_members m JOIN movie_metadata d ON d.id=m.metadata_id
        LEFT JOIN movies mv ON mv.metadata_id=d.id WHERE m.collection_id=? AND d.tmdb_id=? AND ({})='available'", member_state_sql()),
        params![collection,tmdb]).await?.next().await?.is_some())
}

fn member_state_sql() -> String {
    format!(
        "CASE WHEN mv.id IS NOT NULL THEN CASE WHEN EXISTS(SELECT 1 FROM movie_files f WHERE f.movie_id=mv.id) THEN 'downloaded' ELSE 'no_file' END WHEN {LIST_EXCLUSION} IS NOT NULL OR {IMPORTED_EXCLUSION} THEN 'excluded' WHEN m.release_status='announced' THEN 'announced' WHEN m.release_status IN ('in_cinemas','released') THEN 'available' ELSE 'unknown' END"
    )
}
pub(crate) fn artwork_path(kind: &str, tmdb_id: Option<i64>, cover: &str) -> Option<String> {
    tmdb_id.map(|id| format!("/api/v1/artwork/{kind}/{id}/{cover}"))
}
fn corrupt() -> Error {
    Error(
        StatusCode::INTERNAL_SERVER_ERROR,
        "database_error",
        "Collection member facts are unreadable",
    )
}
fn member_state(value: &str) -> Result<MemberState> {
    Ok(match value {
        "downloaded" => MemberState::Downloaded,
        "no_file" => MemberState::NoFile,
        "excluded" => MemberState::Excluded,
        "announced" => MemberState::Announced,
        "available" => MemberState::Available,
        "unknown" => MemberState::Unknown,
        _ => {
            return Err(Error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "database_error",
                "Collection member has an unknown state",
            ));
        }
    })
}
async fn progress(c: &Connection, id: i64) -> Result<Progress> {
    let row = c
        .query(
            &format!(
                "SELECT count(*),count(mv.id),COALESCE(sum(mv.monitored),0),COALESCE(sum(s='downloaded'),0),COALESCE(sum(s='no_file'),0),COALESCE(sum(s='excluded'),0),COALESCE(sum(s='announced'),0),COALESCE(sum(s='available'),0),COALESCE(sum(s='unknown'),0) FROM (SELECT {} AS s,mv.id,mv.monitored FROM movie_collection_members m JOIN movie_metadata d ON d.id=m.metadata_id LEFT JOIN movies mv ON mv.metadata_id=d.id WHERE m.collection_id=?) mv",
                member_state_sql()
            ),
            [id],
        )
        .await?
        .next()
        .await?
        .ok_or_else(missing)?;
    Ok(Progress {
        total: row.get(0)?,
        in_library: row.get(1)?,
        monitored: row.get(2)?,
        downloaded: row.get(3)?,
        no_file: row.get(4)?,
        excluded: row.get(5)?,
        announced: row.get(6)?,
        available: row.get(7)?,
        unknown: row.get(8)?,
    })
}

fn select() -> String {
    format!(
        "SELECT c.id,c.tmdb_id,c.title,c.overview,COALESCE(s.monitored,0),COALESCE(s.search_on_add,0),s.quality_profile_id,s.root_folder_id,r.path,s.minimum_availability,c.last_info_sync,(SELECT count(*) FROM movie_collection_members m WHERE m.collection_id=c.id),(SELECT count(*) FROM movie_collection_members m JOIN movies mv ON mv.metadata_id=m.metadata_id WHERE m.collection_id=c.id),s.settings_revision,(SELECT count(*) FROM collection_search_requests q WHERE q.collection_id=c.id AND {OUTSTANDING_SEARCH}),c.translations_json,c.graph_complete,c.refresh_failed,(s.quality_profile_id IS NOT NULL AND s.root_folder_id IS NOT NULL AND s.minimum_availability IS NOT NULL AND s.search_on_add IS NOT NULL) FROM movie_collections c LEFT JOIN movie_collection_settings s ON s.collection_id=c.id LEFT JOIN root_folders r ON r.id=s.root_folder_id"
    )
}

fn search_request(r: &libsql::Row, offset: i32) -> Result<Option<SearchRequest>> {
    let Some(status) = r.get::<Option<String>>(offset)? else {
        return Ok(None);
    };
    let corrupt = || {
        Error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "database_error",
            "Collection search intent has an unknown state",
        )
    };
    let status = match status.as_str() {
        "pending" => SearchStatus::Pending,
        "admitted" => SearchStatus::Admitted,
        "skipped" => SearchStatus::Skipped,
        _ => return Err(corrupt()),
    };
    let skip_reason = match r.get::<Option<String>>(offset + 1)?.as_deref() {
        None => None,
        Some("not_monitored") => Some(SkipReason::NotMonitored),
        Some("excluded") => Some(SkipReason::Excluded),
        Some("metadata_unavailable") => Some(SkipReason::MetadataUnavailable),
        Some(_) => return Err(corrupt()),
    };
    Ok(Some(SearchRequest {
        status,
        skip_reason,
        error_code: r.get(offset + 2)?,
        next_attempt_at: (status == SearchStatus::Pending)
            .then(|| r.get::<i64>(offset + 3))
            .transpose()?,
        active_searches: r.get(offset + 4)?,
    }))
}

async fn movie_info_language(c: &Connection) -> Result<String> {
    crate::library::movie_info_language(c).await.map_err(|_| {
        Error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "database_error",
            "Movie information language could not be read.",
        )
    })
}
async fn decode(
    c: &Connection,
    row: &libsql::Row,
    with_members: bool,
    language: &str,
) -> Result<Collection> {
    let id: i64 = row.get(0)?;
    let total: i64 = row.get(11)?;
    let library: i64 = row.get(12)?;
    let mut tag_ids = vec![];
    let mut rows = c
        .query(
            "SELECT tag_id FROM movie_collection_tags WHERE collection_id=? ORDER BY tag_id LIMIT 201",
            [id],
        )
        .await?;
    while let Some(r) = rows.next().await? {
        tag_ids.push(r.get(0)?);
    }
    drop(rows);
    let mut movies = vec![];
    if with_members {
        let mut rows = c
            .query(
                &format!("SELECT d.id,d.tmdb_id,d.title,d.year,mv.id,mv.monitored,q.status,q.skip_reason,q.error_code,q.next_attempt_at,{ACTIVE_SEARCHES},m.release_status,{state},EXISTS(SELECT 1 FROM movie_files f WHERE f.movie_id=mv.id),{LIST_EXCLUSION},{IMPORTED_EXCLUSION},m.original_title,m.overview,m.certification,m.ratings_json,m.translations_json FROM movie_collection_members m JOIN movie_metadata d ON d.id=m.metadata_id LEFT JOIN movies mv ON mv.metadata_id=d.id LEFT JOIN collection_search_requests q ON q.movie_id=mv.id WHERE m.collection_id=? ORDER BY d.year IS NULL,d.year,d.title,d.id LIMIT 1001", state = member_state_sql()),
                [id],
            )
            .await?;
        while let Some(r) = rows.next().await? {
            let tmdb_id: Option<i64> = r.get(1)?;
            let title: String = r.get(2)?;
            let list_exclusion_id: Option<i64> = r.get(14)?;
            let imported = r.get::<i64>(15)? != 0;
            let translations = r
                .get::<Option<String>>(20)?
                .map(|v| crate::metadata::description::parse_translations(&v).ok_or_else(corrupt))
                .transpose()?
                .unwrap_or_default();
            movies.push(Member {
                metadata_id: r.get(0)?,
                tmdb_id,
                translated_title: crate::metadata::description::translated_title(
                    &translations,
                    language,
                    &title,
                ),
                title,
                year: r.get(3)?,
                movie_id: r.get(4)?,
                monitored: r.get::<Option<i64>>(5)?.map(|v| v != 0),
                search_request: search_request(&r, 6)?,
                release_status: r.get(11)?,
                state: member_state(&r.get::<String>(12)?)?,
                has_file: r.get::<i64>(13)? != 0,
                exclusion: (list_exclusion_id.is_some() || imported).then_some(MemberExclusion {
                    list_exclusion_id,
                    imported,
                }),
                original_title: r.get(16)?,
                overview: r.get(17)?,
                certification: r.get(18)?,
                ratings: r
                    .get::<Option<String>>(19)?
                    .map(|v| crate::metadata::description::parse_ratings(&v).ok_or_else(corrupt))
                    .transpose()?
                    .unwrap_or_default(),
                poster: artwork_path("movie", tmdb_id, "poster"),
            });
        }
    }
    let tmdb_id: Option<i64> = row.get(1)?;
    let title: String = row.get(2)?;
    let translations = row
        .get::<Option<String>>(15)?
        .map(|v| crate::metadata::description::parse_translations(&v).ok_or_else(corrupt))
        .transpose()?
        .unwrap_or_default();
    Ok(Collection {
        id,
        tmdb_id,
        translated_title: crate::metadata::description::translated_title(
            &translations,
            language,
            &title,
        ),
        title,
        overview: row.get(3)?,
        monitored: row.get::<i64>(4)? != 0,
        settings_revision: row.get(13)?,
        search_on_add: row.get::<i64>(5)? != 0,
        policy_complete: row.get::<i64>(18)? != 0,
        quality_profile_id: row.get(6)?,
        root_folder_id: row.get(7)?,
        root_folder_path: row.get(8)?,
        minimum_availability: row.get(9)?,
        tag_ids,
        last_info_sync: row.get(10)?,
        graph_complete: row.get::<i64>(16)? != 0,
        refresh_failed: row.get::<i64>(17)? != 0,
        movie_count: total,
        library_movie_count: library,
        missing_movie_count: total - library,
        searches_pending: row.get(14)?,
        progress: progress(c, id).await?,
        poster: artwork_path("collection", tmdb_id, "poster"),
        fanart: artwork_path("collection", tmdb_id, "fanart"),
        movies,
    })
}
pub(crate) async fn read(c: &Connection, id: i64, with_members: bool) -> Result<Collection> {
    let row = c
        .query(&format!("{} WHERE c.id=?", select()), [id])
        .await?
        .next()
        .await?
        .ok_or_else(missing)?;
    decode(c, &row, with_members, &movie_info_language(c).await?).await
}

async fn list(
    State(db): State<Arc<Database>>,
    query: std::result::Result<Query<ListQuery>, QueryRejection>,
) -> Result<Json<ApiPage<Collection>>> {
    let q = query.map_err(|_| bad("Invalid collection query"))?.0;
    let limit = q.limit.unwrap_or(DEFAULT_LIMIT);
    let offset = q.offset.unwrap_or(0);
    if limit == 0 || limit > MAX_LIMIT {
        return Err(bad("Limit must be 1 to 200"));
    }
    let needle = q.q.as_deref().map(str::trim).filter(|s| !s.is_empty());
    if needle.is_some_and(|s| s.len() > 128) {
        return Err(bad("Search text is limited to 128 bytes"));
    }
    let pattern = needle.map(|s| {
        format!(
            "%{}%",
            s.replace('\\', "\\\\")
                .replace('%', "\\%")
                .replace('_', "\\_")
        )
    });
    let monitored = q.monitored.map(i64::from);
    let extra_filter = match q.filter.unwrap_or(CollectionFilter::All) {
        CollectionFilter::All => "1=1",
        CollectionFilter::Monitored => "COALESCE(s.monitored,0)=1",
        CollectionFilter::Unmonitored => "COALESCE(s.monitored,0)=0",
        CollectionFilter::Missing => {
            "((SELECT count(*) FROM movie_collection_members m WHERE m.collection_id=c.id) > (SELECT count(*) FROM movie_collection_members m JOIN movies mv ON mv.metadata_id=m.metadata_id WHERE m.collection_id=c.id))"
        }
        CollectionFilter::Complete => {
            "(c.graph_complete=1 AND (SELECT count(*) FROM movie_collection_members m WHERE m.collection_id=c.id) > 0 AND (SELECT count(*) FROM movie_collection_members m WHERE m.collection_id=c.id) = (SELECT count(*) FROM movie_collection_members m JOIN movies mv ON mv.metadata_id=m.metadata_id WHERE m.collection_id=c.id))"
        }
        CollectionFilter::IncompletePolicy => {
            "(s.quality_profile_id IS NULL OR s.root_folder_id IS NULL OR s.minimum_availability IS NULL OR s.search_on_add IS NULL)"
        }
    };
    let dir = if q.descending.unwrap_or(false) {
        "DESC"
    } else {
        "ASC"
    };
    let title_order = format!(
        "coalesce(nullif(lower(trim(c.sort_title)),''),{})",
        sort_title_sql("c.title")
    );
    let order = match q.sort.unwrap_or(CollectionSort::Title) {
        CollectionSort::Title => format!("{title_order} {dir},c.id"),
        CollectionSort::MovieCount => format!(
            "(SELECT count(*) FROM movie_collection_members m WHERE m.collection_id=c.id) {dir},{title_order},c.id"
        ),
        CollectionSort::MissingCount => format!(
            "((SELECT count(*) FROM movie_collection_members m WHERE m.collection_id=c.id)-(SELECT count(*) FROM movie_collection_members m JOIN movies mv ON mv.metadata_id=m.metadata_id WHERE m.collection_id=c.id)) {dir},{title_order},c.id"
        ),
        CollectionSort::Monitored => format!("COALESCE(s.monitored,0) {dir},{title_order},c.id"),
        CollectionSort::LastSync => format!("c.last_info_sync {dir} NULLS LAST,{title_order},c.id"),
    };
    let c = db.connect().await?;
    let filter = format!(
        "WHERE (?1 IS NULL OR COALESCE(s.monitored,0)=?1) AND (?2 IS NULL OR c.title LIKE ?2 ESCAPE '\\') AND ({extra_filter})"
    );
    let total = c
        .query(
            &format!("SELECT count(*) FROM movie_collections c LEFT JOIN movie_collection_settings s ON s.collection_id=c.id {filter}"),
            params![monitored, pattern.clone()],
        )
        .await?
        .next()
        .await?
        .ok_or_else(missing)?
        .get::<i64>(0)?;
    let mut rows = c
        .query(
            &format!("{} {filter} ORDER BY {order} LIMIT ?3 OFFSET ?4", select()),
            params![monitored, pattern, i64::from(limit), i64::from(offset)],
        )
        .await?;
    let language = movie_info_language(&c).await?;
    let mut items = vec![];
    while let Some(row) = rows.next().await? {
        items.push(decode(&c, &row, false, &language).await?);
    }
    Ok(Json(ApiPage {
        items,
        total,
        limit,
        offset,
    }))
}
async fn detail(
    State(db): State<Arc<Database>>,
    id: std::result::Result<Path<i64>, PathRejection>,
) -> Result<Json<Collection>> {
    let id = positive(id.map_err(|_| bad("Invalid collection id"))?.0)?;
    Ok(Json(read(&*db.connect().await?, id, true).await?))
}
async fn update(
    State(db): State<Arc<Database>>,
    id: std::result::Result<Path<i64>, PathRejection>,
    body: std::result::Result<Json<Patch>, JsonRejection>,
) -> Result<Json<Collection>> {
    let id = positive(id.map_err(|_| bad("Invalid collection id"))?.0)?;
    let patch = body
        .map_err(|_| bad("Expected a collection patch object"))?
        .0;
    let c = db.connect().await?;
    let tx = c
        .transaction_with_behavior(libsql::TransactionBehavior::Immediate)
        .await?;
    let outcome = async {
        apply_patch(&tx, id, &patch).await?;
        read(&tx, id, true).await
    }
    .await;
    finish(tx, outcome).await.map(Json)
}
async fn bulk(
    State(db): State<Arc<Database>>,
    body: std::result::Result<Json<BulkPatch>, JsonRejection>,
) -> Result<Json<Vec<Collection>>> {
    let req = body.map_err(|_| bad("Expected a bulk collection patch"))?.0;
    let ids: BTreeSet<i64> = req.ids.iter().copied().collect();
    if ids.is_empty() || ids.len() != req.ids.len() || ids.len() > MAX_BULK {
        return Err(bad("Choose 1 to 200 distinct collection ids"));
    }
    let c = db.connect().await?;
    let tx = c
        .transaction_with_behavior(libsql::TransactionBehavior::Immediate)
        .await?;
    let outcome = async {
        let mut out = vec![];
        for id in &ids {
            positive(*id)?;
            apply_patch(&tx, *id, &req.patch).await?;
            out.push(read(&tx, *id, false).await?);
        }
        Ok(out)
    }
    .await;
    finish(tx, outcome).await.map(Json)
}
async fn finish<T>(tx: libsql::Transaction, r: Result<T>) -> Result<T> {
    match r {
        Ok(v) => {
            tx.commit().await?;
            Ok(v)
        }
        Err(e) => {
            tx.rollback().await?;
            Err(e)
        }
    }
}

/// Validates and writes one patch inside the caller's transaction.
pub(crate) async fn apply_patch(tx: &Connection, id: i64, p: &Patch) -> Result<()> {
    let current = read(tx, id, false).await?;
    if let Some(Some(profile)) = p.quality_profile_id {
        if tx
            .query(
                "SELECT 1 FROM quality_profiles WHERE id=? AND media_type='movies'",
                [positive(profile)?],
            )
            .await?
            .next()
            .await?
            .is_none()
        {
            return Err(bad("Quality profile does not exist in the movies domain"));
        }
    }
    if let Some(Some(root)) = p.root_folder_id {
        if tx
            .query(
                "SELECT 1 FROM root_folders WHERE id=? AND media_type='movies'",
                [positive(root)?],
            )
            .await?
            .next()
            .await?
            .is_none()
        {
            return Err(bad("Root folder does not exist in the movies domain"));
        }
    }
    let monitored = p.monitored.unwrap_or(current.monitored);
    let search = p.search_on_add.unwrap_or(current.search_on_add);
    let profile = p.quality_profile_id.unwrap_or(current.quality_profile_id);
    let root = p.root_folder_id.unwrap_or(current.root_folder_id);
    let availability = match &p.minimum_availability {
        Some(value) => value.as_ref().map(|a| {
            serde_json::to_value(a)
                .ok()
                .and_then(|v| v.as_str().map(str::to_owned))
                .unwrap_or_default()
        }),
        None => current.minimum_availability,
    };
    if monitored && (profile.is_none() || root.is_none() || availability.is_none()) {
        return Err(Error(
            StatusCode::CONFLICT,
            "collection_policy_incomplete",
            "Monitoring a collection requires a quality profile, root folder and minimum availability",
        ));
    }
    tx.execute("INSERT INTO movie_collection_settings(collection_id,monitored,search_on_add,quality_profile_id,root_folder_id,minimum_availability,local_edit) VALUES(?,?,?,?,?,?,1) ON CONFLICT(collection_id) DO UPDATE SET monitored=excluded.monitored,search_on_add=excluded.search_on_add,quality_profile_id=excluded.quality_profile_id,root_folder_id=excluded.root_folder_id,minimum_availability=excluded.minimum_availability,local_edit=1,settings_revision=settings_revision+1",params![id,i64::from(monitored),i64::from(search),profile,root,availability]).await?;
    tx.execute("INSERT INTO movie_collection_intents(tmdb_id,local_edit) SELECT tmdb_id,1 FROM movie_collections WHERE id=? AND tmdb_id IS NOT NULL ON CONFLICT(tmdb_id) DO UPDATE SET local_edit=1,revision=revision+1",[id]).await?;
    if let Some(tags) = &p.tag_ids {
        let set: BTreeSet<i64> = tags.iter().copied().collect();
        if set.len() != tags.len() || set.len() > MAX_TAGS {
            return Err(bad("Tags require at most 200 distinct ids"));
        }
        for tag in &set {
            if tx
                .query(
                    "SELECT 1 FROM tags WHERE id=? AND media_type='movies'",
                    [positive(*tag)?],
                )
                .await?
                .next()
                .await?
                .is_none()
            {
                return Err(bad("Tag does not exist in the movies domain"));
            }
        }
        tx.execute(
            "DELETE FROM movie_collection_tags WHERE collection_id=?",
            [id],
        )
        .await?;
        for tag in set {
            tx.execute(
                "INSERT INTO movie_collection_tags(collection_id,tag_id)VALUES(?,?)",
                params![id, tag],
            )
            .await?;
        }
    }
    if let Some(v) = p.monitor_movies {
        tx.execute(
            "UPDATE movies SET monitored=? WHERE metadata_id IN (SELECT metadata_id FROM movie_collection_members WHERE collection_id=?)",
            params![i64::from(v), id],
        )
        .await?;
    }
    // A monitored collection with complete policy adopts its already-known missing members now;
    // with search-on-add each addition commits its search intent in this transaction.
    if p.monitored == Some(true) {
        add_missing(tx, id, None).await?;
    }
    crate::health::collection_roots_changed(tx)
        .await
        .map_err(|e| Error(e.0, e.1, "Collection root health invalidation failed"))?;
    Ok(())
}

/// Adds catalog-only members of a monitored, fully configured collection to the library.
/// Returns (movies added, search intents committed). With search-on-add, each added movie gets a
/// durable pending search intent in the caller's transaction, attributed to `refresh_command` when
/// a RefreshCollections run made the addition. Existing library movies and excluded members
/// are skipped, never replaced, so replaying the addition never creates an intent.
pub(crate) async fn add_missing(
    c: &Connection,
    id: i64,
    refresh_command: Option<&str>,
) -> Result<(i64, i64)> {
    let Some(row) = c
        .query(
            "SELECT c.quality_profile_id,r.path,c.minimum_availability,c.search_on_add FROM movie_collection_settings c JOIN root_folders r ON r.id=c.root_folder_id AND r.media_type='movies' WHERE c.collection_id=? AND c.monitored=1 AND c.quality_profile_id IS NOT NULL AND c.minimum_availability IS NOT NULL AND NOT EXISTS(SELECT 1 FROM movie_collection_intents i JOIN movie_collections m ON m.tmdb_id=i.tmdb_id WHERE m.id=c.collection_id AND i.removed=1)",
            [id],
        )
        .await?
        .next()
        .await?
    else {
        return Ok((0, 0));
    };
    let profile: i64 = row.get(0)?;
    let root: String = row.get(1)?;
    let availability: String = row.get(2)?;
    let search = row.get::<i64>(3)? != 0;
    drop(row);
    let mut tag_ids = vec![];
    let mut rows = c
        .query(
            "SELECT tag_id FROM movie_collection_tags WHERE collection_id=? ORDER BY tag_id",
            [id],
        )
        .await?;
    while let Some(r) = rows.next().await? {
        tag_ids.push(r.get::<i64>(0)?);
    }
    drop(rows);
    let mut candidates = vec![];
    let mut rows = c
        .query(
            "SELECT d.id,d.title,d.year,d.tmdb_id,d.imdb_id FROM movie_collection_members m
             JOIN movie_metadata d ON d.id=m.metadata_id
             JOIN movie_collections g ON g.id=m.collection_id AND g.metadata_revision=m.metadata_revision
             WHERE m.collection_id=? AND g.graph_complete=1 AND m.origin='graph'
               AND unixepoch(g.last_info_sync) BETWEEN unixepoch('now','-15 days') AND unixepoch()
               AND m.release_status IN ('in_cinemas','released')
               AND NOT EXISTS(SELECT 1 FROM movies mv WHERE mv.metadata_id=d.id)
               AND NOT EXISTS(SELECT 1 FROM movie_import_exclusions x WHERE x.tmdb_id=d.tmdb_id AND x.excluded=1)
               AND NOT EXISTS(SELECT 1 FROM import_list_exclusions x WHERE x.media_type='movies' AND x.external_id=d.tmdb_id)
             ORDER BY d.id LIMIT 1000",
            [id],
        )
        .await?;
    while let Some(r) = rows.next().await? {
        candidates.push((
            r.get::<i64>(0)?,
            r.get::<String>(1)?,
            r.get::<Option<i64>>(2)?,
            r.get::<i64>(3)?,
            r.get::<Option<String>>(4)?,
        ));
    }
    drop(rows);
    if candidates.is_empty() {
        return Ok((0, 0));
    }
    let folders = crate::naming::plan::TitleFolders::read(c, MediaDomain::Movies)
        .await
        .map_err(|e| Error(e.0, e.1, e.2))?;
    let mut added = 0;
    for (metadata_id, title, year, tmdb_id, imdb_id) in candidates {
        let facts = crate::naming::render::ItemNamingFacts {
            year,
            tvdb_id: None,
            tmdb_id: Some(tmdb_id),
            imdb_id,
        };
        let path = match folders.path(c, &root, &title, facts).await {
            Ok(path) => path,
            // One title without a usable folder does not hold back the rest of the collection.
            Err(e) if matches!(e.1, "title_folder_unavailable" | "title_folder_in_use") => {
                eprintln!(
                    "event=collection_member_skipped collection_id={id} tmdb_id={tmdb_id} code={}",
                    e.1
                );
                continue;
            }
            Err(e) => return Err(Error(e.0, e.1, e.2)),
        };
        c.execute(
            &crate::db::resource_ids::insert_sql("movies", "metadata_id,path,monitored", "?,?,1"),
            params![metadata_id, path],
        )
        .await?;
        let movie_id = c.last_insert_rowid();
        c.execute(
            "INSERT INTO library_settings(media_type,movie_id,quality_profile_id,minimum_availability,added)VALUES('movies',?,?,?,strftime('%Y-%m-%dT%H:%M:%fZ','now'))",
            params![movie_id, profile, availability.clone()],
        )
        .await?;
        let tags = crate::tags::Assignment {
            mode: crate::tags::Mode::Replace,
            ids: tag_ids.clone(),
        };
        crate::tags::assign(c, MediaDomain::Movies, movie_id, &tags, false)
            .await
            .map_err(|e| Error(e.0, e.1, e.2))?;
        crate::autotagging::apply_item(c, MediaDomain::Movies, movie_id)
            .await
            .map_err(|e| Error(e.0, e.1, e.2))?;
        c.execute(
            "INSERT INTO collection_movie_refreshes(movie_id) VALUES(?)",
            [movie_id],
        )
        .await?;
        if search {
            c.execute(
                "INSERT INTO collection_search_requests(movie_id,collection_id,refresh_command_id,next_attempt_at,created_at)VALUES(?,?,?,0,unixepoch())",
                params![movie_id, id, refresh_command.map(str::to_owned)],
            )
            .await?;
        }
        added += 1;
    }
    Ok((added, if search { added } else { 0 }))
}

// User removals survive rediscovery; lifecycle removals may be restored by fresh metadata.
async fn restore_discovered_collection(c: &Connection, tmdb_id: i64) -> libsql::Result<bool> {
    if c.query("SELECT 1 FROM movie_collection_intents WHERE tmdb_id=? AND removed=1 AND removal_reason='user'", [tmdb_id]).await?.next().await?.is_some() {
        return Ok(false);
    }
    c.execute("UPDATE movie_collection_intents SET removed=0,removal_reason=NULL,revision=revision+1 WHERE tmdb_id=? AND removed=1 AND removal_reason='metadata_missing'", [tmdb_id]).await?;
    Ok(true)
}

/// Applies a fetched collection graph. Returns (movies added, search intents committed).
pub(crate) async fn apply_graph(
    c: &Connection,
    id: i64,
    graph: &CollectionDetails,
    refresh_command: Option<&str>,
) -> Result<(i64, i64)> {
    let tmdb: Option<i64> = c
        .query("SELECT tmdb_id FROM movie_collections WHERE id=?", [id])
        .await?
        .next()
        .await?
        .ok_or_else(missing)?
        .get(0)?;
    if tmdb != Some(graph.tmdb_id) {
        return Err(Error(
            StatusCode::CONFLICT,
            "collection_changed",
            "Collection identity changed during refresh",
        ));
    }
    if !restore_discovered_collection(c, graph.tmdb_id).await? {
        return Ok((0, 0));
    }
    c.execute(
        "UPDATE movie_collections SET title=?,overview=?,translations_json=?,last_info_sync=strftime('%Y-%m-%dT%H:%M:%SZ','now'),metadata_revision=metadata_revision+1,graph_complete=1,refresh_failed=0 WHERE id=?",
        params![
            graph.title.clone(),
            graph.overview.clone(),
            graph
                .translations
                .as_deref()
                .and_then(crate::metadata::description::translations_json),
            id
        ],
    )
    .await?;
    // Provider artwork is recorded, never exposed here; a refresh is its invalidation point.
    if let (Some(images), Some(owner)) = (
        &graph.images,
        crate::artwork::ArtworkOwner::collection(graph.tmdb_id),
    ) {
        crate::artwork::record_sources(
            c,
            owner,
            &crate::metadata::collections::artwork_sources(images),
        )
        .await?;
    }
    // Replace the complete graph atomically, freeing capacity before admitting new members.
    c.execute(
        "DELETE FROM movie_collection_members WHERE collection_id=?",
        [id],
    )
    .await?;
    for member in &graph.movies {
        let part = &member.movie;
        if let (Some(images), Some(owner)) = (
            &member.images,
            crate::artwork::ArtworkOwner::movie(part.tmdb_id),
        ) {
            crate::artwork::record_sources(
                c,
                owner,
                &crate::metadata::collections::artwork_sources(images),
            )
            .await?;
        }
        let existing = c
            .query(
                "SELECT id FROM movie_metadata WHERE tmdb_id=?",
                [part.tmdb_id],
            )
            .await?
            .next()
            .await?
            .map(|r| r.get::<i64>(0))
            .transpose()?;
        let metadata_id = if let Some(existing) = existing {
            existing
        } else {
            // An IMDb id already claimed by a different catalog row is dropped, never reassigned.
            let imdb = match &part.imdb_id {
                Some(imdb)
                    if c.query(
                        "SELECT 1 FROM movie_metadata WHERE imdb_id=?",
                        [imdb.clone()],
                    )
                    .await?
                    .next()
                    .await?
                    .is_none() =>
                {
                    Some(imdb.clone())
                }
                _ => None,
            };
            c.execute(
                &crate::db::resource_ids::insert_sql(
                    "movie_metadata",
                    "tmdb_id,imdb_id,title,year",
                    "?,?,?,?",
                ),
                params![part.tmdb_id, imdb, part.title.clone(), part.year],
            )
            .await?;
            c.last_insert_rowid()
        };
        c.execute(
            "DELETE FROM movie_collection_members WHERE metadata_id=? AND collection_id<>? AND collection_id IN (SELECT id FROM movie_collections WHERE tmdb_id IS NOT NULL)",
            params![metadata_id, id],
        )
        .await?;
        let facts = &part.description;
        c.execute(
            "INSERT INTO movie_collection_members(collection_id,metadata_id,origin,metadata_revision,release_status,original_title,overview,certification,ratings_json,translations_json)
             SELECT ?1,?2,'graph',metadata_revision,?3,?4,?5,?6,?7,?8 FROM movie_collections WHERE id=?1
             ON CONFLICT(collection_id,metadata_id) DO UPDATE SET origin='graph',metadata_revision=excluded.metadata_revision,release_status=excluded.release_status,original_title=excluded.original_title,overview=excluded.overview,certification=excluded.certification,ratings_json=excluded.ratings_json,translations_json=excluded.translations_json",
            params![
                id,
                metadata_id,
                part.status.clone(),
                facts.original_title.clone(),
                facts.overview.clone(),
                part.certification.clone(),
                facts
                    .ratings
                    .as_deref()
                    .and_then(crate::metadata::description::ratings_json),
                facts
                    .translations
                    .as_deref()
                    .and_then(crate::metadata::description::translations_json)
            ],
        )
        .await?;
    }
    let added = add_missing(c, id, refresh_command).await?;
    // The collection title in the root diagnostic can change even without new members.
    crate::health::collection_roots_changed(c)
        .await
        .map_err(|e| Error(e.0, e.1, "Collection root health invalidation failed"))?;
    Ok(added)
}

/// Collections with a metadata identity after `cursor`, in id order.
pub(crate) async fn refreshable(
    c: &Connection,
    cursor: i64,
    target: Option<i64>,
    limit: i64,
) -> Result<Vec<(i64, i64)>> {
    let mut rows = c
        .query(
            "SELECT id,tmdb_id FROM movie_collections c WHERE tmdb_id IS NOT NULL AND id>?1 AND (?2 IS NULL OR id=?2) AND NOT EXISTS(SELECT 1 FROM movie_collection_intents i WHERE i.tmdb_id=c.tmdb_id AND i.removed=1 AND i.removal_reason='user') ORDER BY id LIMIT ?3",
            params![cursor, target, limit],
        )
        .await?;
    let mut out = vec![];
    while let Some(r) = rows.next().await? {
        out.push((r.get(0)?, r.get(1)?));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    #[tokio::test]
    async fn collection_policy_health_invalidation_commits_and_rolls_back_with_settings()
    -> Result<(), crate::db::Error> {
        let dir = std::env::temp_dir().join(format!(
            "hrrdarr-collection-health-{}",
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir(&dir)?;
        let db = crate::db::Database::open_local(dir.join("db")).await?;
        let c = db.connect().await?;
        c.execute_batch(
            "INSERT INTO root_folders(id,media_type,path) VALUES(1,'movies','/movies');
            INSERT INTO movie_collections(id,tmdb_id,title) VALUES(1,10,'Saga');",
        )
        .await?;
        let patch = super::Patch {
            root_folder_id: Some(Some(1)),
            ..Default::default()
        };
        for commit in [false, true] {
            let tx = c.transaction().await?;
            super::apply_patch(&tx, 1, &patch).await.unwrap();
            let invalidated: i64 = tx.query("SELECT count(*) FROM health_checks WHERE scope='movies' AND check_key='collection_root_folder' AND generation=1 AND pending_reasons=8",()).await?.next().await?.unwrap().get(0)?;
            assert_eq!(
                invalidated, 1,
                "collection policy invalidates the collection root check in the same transaction"
            );
            // A collection's root policy cannot change whether declared roots exist.
            let untouched: i64 = tx.query("SELECT count(*) FROM health_checks WHERE check_key='root_folder' AND generation=0 AND pending_reasons=0",()).await?.next().await?.unwrap().get(0)?;
            assert_eq!(untouched, 2, "domain root checks stay valid");
            if commit {
                tx.commit().await?;
            } else {
                tx.rollback().await?;
            }
            let policy: i64 = c.query("SELECT count(*) FROM movie_collection_settings WHERE collection_id=1 AND root_folder_id=1",()).await?.next().await?.unwrap().get(0)?;
            let health: i64 = c.query("SELECT count(*) FROM health_checks WHERE scope='movies' AND check_key='collection_root_folder' AND generation=1 AND pending_reasons=8",()).await?.next().await?.unwrap().get(0)?;
            assert_eq!((policy, health), if commit { (1, 1) } else { (0, 0) });
        }
        drop(c);
        drop(db);
        std::fs::remove_dir_all(dir)?;
        Ok(())
    }

    #[tokio::test]
    async fn refresh_records_collection_and_member_artwork_and_retires_changed_urls()
    -> Result<(), crate::db::Error> {
        let dir = std::env::temp_dir().join(format!(
            "hrrdarr-collection-artwork-{}",
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir(&dir)?;
        let db = crate::db::Database::open_local(dir.join("db")).await?;
        let c = db.connect().await?;
        c.execute(
            "INSERT INTO movie_collections(id,tmdb_id,title) VALUES(1,2344,'The Matrix Collection')",
            (),
        )
        .await?;
        // Shaped on the live metadata proxy collection 2344, after key normalization.
        let graph = |poster: &str| {
            crate::metadata::collections::decode_collection(
                &serde_json::json!({"tmdbId":2344,"name":"The Matrix Collection","images":[
                    {"coverType":"Poster","url":poster},
                    {"coverType":"Fanart","url":"https://image.tmdb.org/t/p/original/bRm2DEgUiYciDw3myHuYFInD7la.jpg"}],
                  "parts":[{"tmdbId":603,"title":"The Matrix","year":1999,"images":[
                    {"coverType":"Poster","url":"https://image.tmdb.org/t/p/original/dXNAPwY7VrqMAo51EKhhCJfaGb5.jpg"},
                    {"coverType":"ClearLogo","url":"https://image.tmdb.org/t/p/w500/xslT5YyQOaqcVKAZxcoq2YbcbEf.svg"},
                    {"coverType":"Screenshot","url":"https://image.tmdb.org/t/p/original/s.jpg"}]}]})
                .to_string(),
                2344,
            )
            .unwrap()
        };
        let sources = |c: crate::db::PooledConnection| async move {
            let mut rows = c
                .query(
                    "SELECT domain,owner_id,cover_type,remote_url FROM artwork_sources ORDER BY domain,owner_id,cover_type",
                    (),
                )
                .await
                .unwrap();
            let mut out = Vec::new();
            while let Some(r) = rows.next().await.unwrap() {
                out.push(format!(
                    "{} {} {} {}",
                    r.get::<String>(0).unwrap(),
                    r.get::<i64>(1).unwrap(),
                    r.get::<String>(2).unwrap(),
                    r.get::<String>(3).unwrap()
                ));
            }
            out
        };
        let first = "https://image.tmdb.org/t/p/original/bV9qTVHTVf0gkW0j7p7M0ILD4pG.jpg";
        let tx = c.transaction().await?;
        super::apply_graph(&tx, 1, &graph(first), None)
            .await
            .unwrap();
        tx.commit().await?;
        assert_eq!(
            sources(db.connect().await?).await,
            [
                "collection 2344 fanart https://image.tmdb.org/t/p/original/bRm2DEgUiYciDw3myHuYFInD7la.jpg".to_owned(),
                format!("collection 2344 poster {first}"),
                // The live ClearLogo is an SVG, which is never recorded.
                "movie 603 poster https://image.tmdb.org/t/p/original/dXNAPwY7VrqMAo51EKhhCJfaGb5.jpg".into(),
            ]
        );
        // A cached copy of the first poster, as the artwork route would have published it.
        c.execute(
            "INSERT INTO artwork_cache(domain,owner_id,cover_type,source_url,file_name,content_sha256,byte_length,mime,fetched_at,validated_at)
             VALUES('collection',2344,'poster',?1,?2,?3,10,'image/jpeg',0,0)",
            libsql::params![first, "a".repeat(32), "b".repeat(64)],
        )
        .await?;
        let next = "https://image.tmdb.org/t/p/original/next.jpg";
        let tx = c.transaction().await?;
        super::apply_graph(&tx, 1, &graph(next), None)
            .await
            .unwrap();
        tx.commit().await?;
        let row = c
            .query("SELECT remote_url,revision FROM artwork_sources WHERE domain='collection' AND cover_type='poster'", ())
            .await?
            .next()
            .await?
            .unwrap();
        assert_eq!(
            (row.get::<String>(0)?, row.get::<i64>(1)?),
            (next.to_owned(), 2)
        );
        let retired: i64 = c
            .query("SELECT retired FROM artwork_cache", ())
            .await?
            .next()
            .await?
            .unwrap()
            .get(0)?;
        assert_eq!(retired, 1, "a changed graph URL retires the cached copy");
        drop(c);
        drop(db);
        std::fs::remove_dir_all(dir)?;
        Ok(())
    }

    #[tokio::test]
    async fn complete_graph_at_capacity_can_refresh_and_replace_a_member()
    -> Result<(), crate::db::Error> {
        use crate::metadata::{CollectionAssociation, CollectionDetails, CollectionMember};
        let dir = std::env::temp_dir().join(format!(
            "hrrdarr-collection-capacity-{}",
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir(&dir)?;
        let db = crate::db::Database::open_local(dir.join("db")).await?;
        let c = db.connect().await?;
        c.execute(
            "INSERT INTO movie_collections(id,tmdb_id,title) VALUES(1,10,'Complete graph')",
            (),
        )
        .await?;
        for first in [1, 1, 2] {
            let graph = CollectionDetails {
                tmdb_id: 10,
                title: "Complete graph".into(),
                overview: None,
                translations: None,
                images: None,
                movies: (first..first + 1000)
                    .map(|id| CollectionMember {
                        movie: serde_json::from_value(
                            serde_json::json!({"tmdb_id":id,"title":format!("Movie {id}")}),
                        )
                        .unwrap(),
                        collection: CollectionAssociation::Absent,
                        original_title: None,
                        overview: None,
                        images: None,
                        ratings: None,
                        legacy_ratings: None,
                    })
                    .collect(),
            };
            let tx = c.transaction().await?;
            super::apply_graph(&tx, 1, &graph, None).await.unwrap();
            tx.commit().await?;
            let row=c.query("SELECT count(*),min(d.tmdb_id),max(d.tmdb_id) FROM movie_collection_members m JOIN movie_metadata d ON d.id=m.metadata_id WHERE m.collection_id=1",()).await?.next().await?.unwrap();
            assert_eq!(
                (row.get::<i64>(0)?, row.get::<i64>(1)?, row.get::<i64>(2)?),
                (1000, first, first + 999)
            );
            let stale=c.query("SELECT count(*) FROM movie_collection_members m JOIN movie_collections c ON c.id=m.collection_id WHERE m.metadata_revision!=c.metadata_revision OR m.origin!='graph'",()).await?.next().await?.unwrap().get::<i64>(0)?;
            assert_eq!(stale, 0);
        }
        drop(c);
        drop(db);
        std::fs::remove_dir_all(dir)?;
        Ok(())
    }
}
