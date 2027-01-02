//! Native release evaluation shared by interactive search and durable RSS.
mod decision;
mod decision_specs;
pub(crate) mod delay;
pub(crate) mod downloaded;
mod downloaded_specs;
pub mod parser;
mod quality;
mod restrictions;
pub(crate) use decision::check_space;
pub(crate) use restrictions::{operation as operation_evidence, stored_instant};
pub(crate) mod revision;
use crate::api::MediaDomain;
use crate::{
    db::Database,
    providers::{
        RefreshClient,
        indexer::{IndexerSearch, TvNumbering, TvSearchMode},
    },
};
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Path, State, rejection::JsonRejection},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{get, post},
};
pub use decision::evaluate;
pub(crate) use decision::target_ranks;
pub(crate) use decision::{MovieReleaseFacts, movie_availability_delay, movie_available};
pub(crate) use decision::{evaluate_with_evidence, evaluate_with_override, evaluate_with_pending};
use libsql::Connection;
use serde::{Deserialize, Serialize};
use std::sync::Arc;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
#[serde(tag = "media_type", rename_all = "snake_case", deny_unknown_fields)]
pub enum ReleaseTarget {
    Tv {
        series_id: i64,
        episode_ids: Vec<i64>,
    },
    Movies {
        movie_id: i64,
    },
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchContext {
    Rss,
    UserSearch,
    #[doc(hidden)]
    InteractiveOverride(uuid::Uuid),
}
/// User-supplied interactive grab match overrides persisted on `rss_candidates.override_json`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
#[ts(rename = "SearchGrabInput")]
pub struct InteractiveGrabOverride {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub target: Option<ReleaseTarget>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub quality_id: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub languages: Option<Vec<i32>>,
    /// Explicitly waive policy rejection for this interactive grab.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub should_override: Option<bool>,
}
impl InteractiveGrabOverride {
    pub fn is_empty(&self) -> bool {
        self.target.is_none()
            && self.quality_id.is_none()
            && self.languages.is_none()
            && self.should_override != Some(true)
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
#[serde(rename_all = "snake_case")]
pub enum Disposition {
    Accept,
    Reject,
    Delay,
}
#[derive(Debug, Serialize, Deserialize, ts_rs::TS)]
pub struct ReleaseDecision {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub indexer_flags: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub(crate) preference: Option<(revision::ReleasePreference, String)>,
    pub target: Option<ReleaseTarget>,
    pub disposition: Disposition,
    pub reasons: Vec<String>,
    pub not_before: Option<i64>,
    pub quality_id: Option<i64>,
    pub parsed: Option<parser::ParsedRelease>,
    #[serde(default)]
    pub custom_formats: Option<crate::custom_formats::Score>,
    /// The download that already covers the target, when that is a reason for the rejection.
    #[serde(default)]
    pub held_by: Option<TargetHolder>,
    // Recomputed under the writer; never trust a prior offer to waive a claim.
    #[serde(skip)]
    #[ts(skip)]
    pub(crate) upgrades: Vec<String>,
}
/// A download that holds an episode or movie until it is imported or fails.
#[derive(Debug, Clone, Serialize, Deserialize, ts_rs::TS)]
pub struct TargetHolder {
    pub receipt_id: uuid::Uuid,
    pub title: String,
}
/// Whether the receipt `c` still holds its targets. Every reader of that question shares this text.
pub(crate) const HOLDS_TARGET_SQL: &str = "c.status IN ('prepared','submitting','reconciling','observed','needs_attention')
         AND NOT EXISTS(SELECT 1 FROM download_failures f WHERE f.candidate_id=c.id)
         AND NOT EXISTS(SELECT 1 FROM rss_candidate_imports i JOIN import_journal j ON j.operation_id=i.operation_id
             JOIN import_history h ON h.operation_id=j.operation_id WHERE i.candidate_id=c.id AND j.phase='complete')
         AND NOT EXISTS(SELECT 1 FROM downloaded_scan_complete_coverage v WHERE v.candidate_id=c.id)
         AND NOT EXISTS(SELECT 1 FROM manual_import_complete_coverage v WHERE v.candidate_id=c.id)";
/// The receipt other than `except` that holds any part of `target`.
pub(crate) async fn target_holder(
    c: &libsql::Connection,
    except: Option<uuid::Uuid>,
    target: &ReleaseTarget,
) -> Result<Option<TargetHolder>> {
    blocking_holder(c, except, target, &[]).await
}

async fn holders(
    c: &Connection,
    except: Option<uuid::Uuid>,
    target: &ReleaseTarget,
) -> Result<libsql::Rows> {
    let (source, key): (&str, libsql::Value) = match target {
        ReleaseTarget::Movies { movie_id } => {
            ("rss_candidates c WHERE c.movie_id=?1", (*movie_id).into())
        }
        ReleaseTarget::Tv { episode_ids, .. } => (
            "rss_candidate_episodes e JOIN rss_candidates c ON c.id=e.candidate_id WHERE e.episode_id IN (SELECT value FROM json_each(?1))",
            serde_json::to_string(episode_ids)
                .map_err(|_| SearchError("invalid_stored_target"))?
                .into(),
        ),
    };
    let sql = format!(
        "SELECT DISTINCT c.id,c.title,c.status,
            CASE WHEN c.status='observed' AND NOT EXISTS(SELECT 1 FROM download_processing p WHERE p.candidate_id=c.id)
                 THEN c.comparison_facts_json END,c.created_at FROM {source}
         AND c.id IS NOT ?2 AND {HOLDS_TARGET_SQL}"
    );
    Ok(
        c.query(&sql, libsql::params![key, except.map(|id| id.to_string())])
            .await?,
    )
}

pub(crate) async fn blocking_holder(
    c: &Connection,
    except: Option<uuid::Uuid>,
    target: &ReleaseTarget,
    upgrades: &[String],
) -> Result<Option<TargetHolder>> {
    let mut rows = holders(c, except, target).await?;
    while let Some(row) = rows.next().await? {
        let id = row.get::<String>(0)?;
        if !upgrades.contains(&id) {
            return Ok(Some(TargetHolder {
                receipt_id: id
                    .parse()
                    .map_err(|_| SearchError("invalid_stored_target"))?,
                title: row.get(1)?,
            }));
        }
    }
    Ok(None)
}
/// An offer for a target that another download holds would be refused, so say so up front.
pub(crate) async fn deny_held(
    c: &libsql::Connection,
    decision: &mut ReleaseDecision,
) -> Result<()> {
    let Some(target) = &decision.target else {
        return Ok(());
    };
    if let Some(holder) = blocking_holder(c, None, target, &decision.upgrades).await? {
        decision.deny("target_conflict");
        decision.held_by = Some(holder);
    }
    Ok(())
}
impl ReleaseDecision {
    fn reject(code: &str) -> Self {
        Self {
            target: None,
            disposition: Disposition::Reject,
            reasons: vec![code.into()],
            not_before: None,
            quality_id: None,
            parsed: None,
            indexer_flags: None,
            preference: None,
            custom_formats: None,
            held_by: None,
            upgrades: Vec::new(),
        }
    }
    pub(crate) fn deny(&mut self, code: &str) {
        self.disposition = Disposition::Reject;
        self.reasons.push(code.into());
    }
}
#[derive(Debug)]
pub struct SearchError(pub &'static str);
impl IntoResponse for SearchError {
    fn into_response(self) -> Response {
        eprintln!("event=release_request_error code={}", self.0);
        (
            match self.0 {
                "delay_profile_storage_error"
                | "revision_policy_storage_error"
                | "release_profile_storage_error"
                | "release_term_busy"
                | "release_term_timeout"
                | "release_term_worker_failed"
                | "release_term_state_changed" => StatusCode::SERVICE_UNAVAILABLE,
                "release_storage_error"
                | "release_profile_error"
                | "delay_profile_invariant"
                | "release_profile_invariant"
                | "revision_policy_missing"
                | "revision_policy_invalid" => StatusCode::INTERNAL_SERVER_ERROR,
                "release_search_timeout" | "release_policy_timeout" => StatusCode::GATEWAY_TIMEOUT,
                "release_target_missing" => StatusCode::NOT_FOUND,
                code if code.starts_with("provider_") || code.starts_with("refresh_") => {
                    StatusCode::BAD_GATEWAY
                }
                _ => StatusCode::BAD_REQUEST,
            },
            Json(crate::api::ApiErrorEnvelope::new(
                self.0,
                "Release operation could not be completed",
            )),
        )
            .into_response()
    }
}
impl From<libsql::Error> for SearchError {
    fn from(_: libsql::Error) -> Self {
        Self("release_storage_error")
    }
}
pub type Result<T> = std::result::Result<T, SearchError>;
pub fn domain(media: MediaDomain) -> &'static str {
    match media {
        MediaDomain::Tv => "tv",
        MediaDomain::Movies => "movies",
    }
}
#[derive(Debug, Clone, Serialize, Deserialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
pub struct ReleasePolicy {
    pub torrent_delay_minutes: u32,
    pub usenet_delay_minutes: u32,
    pub availability_delay_days: i32,
}
pub(crate) fn timestamp(value: &str) -> Option<i64> {
    chrono::DateTime::parse_from_rfc3339(value)
        .ok()
        .map(|t| t.timestamp())
        .or_else(|| {
            chrono::NaiveDateTime::parse_from_str(value, "%Y-%m-%d %H:%M:%S%.f")
                .ok()
                .map(|t| t.and_utc().timestamp())
        })
        .or_else(|| {
            chrono::NaiveDate::parse_from_str(value, "%Y-%m-%d")
                .ok()
                .and_then(|d| d.and_hms_opt(0, 0, 0))
                .map(|t| t.and_utc().timestamp())
        })
}

#[derive(Deserialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
pub struct ReleaseSearchInput {
    pub provider_id: uuid::Uuid,
    pub provider_revision: i64,
    pub target: crate::db::MediaTarget,
    pub offset: u32,
    pub query_index: u32,
    pub limit: u32,
}
#[derive(Serialize, ts_rs::TS)]
pub struct EvaluatedRelease {
    pub metadata: crate::providers::indexer::ReleaseMetadata,
    pub decision: ReleaseDecision,
}
#[derive(Serialize, ts_rs::TS)]
pub struct ReleaseSearchPage {
    pub items: Vec<EvaluatedRelease>,
    pub next_query: Option<crate::providers::indexer::IndexerContinuation>,
}
#[derive(Clone)]
struct SearchState {
    db: Arc<Database>,
    client: RefreshClient,
}
pub fn router(db: Arc<Database>, client: RefreshClient) -> Router {
    let commands = crate::commands::search::router(db.clone(), client.clone());
    let push = crate::commands::rss::push_router(db.clone(), client.clone());
    Router::new()
        .route("/api/v1/release-search", post(search))
        .route(
            "/api/v1/release-policies/{media_type}",
            get(get_policy).put(put_policy),
        )
        .layer(DefaultBodyLimit::max(8192))
        .with_state(SearchState { db, client })
        .merge(commands)
        .merge(push)
}
fn media(value: &str) -> Result<MediaDomain> {
    match value {
        "tv" => Ok(MediaDomain::Tv),
        "movies" => Ok(MediaDomain::Movies),
        _ => Err(SearchError("invalid_media_type")),
    }
}
async fn get_policy(
    State(s): State<SearchState>,
    Path(value): Path<String>,
    axum::extract::Query(query): axum::extract::Query<std::collections::BTreeMap<String, String>>,
) -> Result<Json<Option<ReleasePolicy>>> {
    if !query.is_empty() {
        return Err(SearchError("invalid_query"));
    }
    let m = media(&value)?;
    tokio::time::timeout(std::time::Duration::from_secs(5),async {
    let c =
        s.db.connect()
            .await
            .map_err(|_| SearchError("release_storage_error"))?;
    let row=c.query("SELECT torrent_delay_minutes,usenet_delay_minutes,availability_delay_days FROM release_delay_policies WHERE media_type=?",[domain(m)]).await?.next().await?;
    Ok(Json(
        row.map(|r| {
            Ok::<_, SearchError>(ReleasePolicy {
                torrent_delay_minutes: r.get::<i64>(0)? as u32,
                usenet_delay_minutes: r.get::<i64>(1)? as u32,
                availability_delay_days: r.get::<i64>(2)? as i32,
            })
        })
        .transpose()?,
    ))
    }).await.map_err(|_|SearchError("release_policy_timeout"))?
}
async fn put_policy(
    State(s): State<SearchState>,
    Path(value): Path<String>,
    axum::extract::Query(query): axum::extract::Query<std::collections::BTreeMap<String, String>>,
    body: std::result::Result<Json<ReleasePolicy>, JsonRejection>,
) -> Result<Json<ReleasePolicy>> {
    if !query.is_empty() {
        return Err(SearchError("invalid_query"));
    }
    let m = media(&value)?;
    let Json(p) = body.map_err(|_| SearchError("invalid_release_policy"))?;
    if p.torrent_delay_minutes > 10080
        || p.usenet_delay_minutes > 10080
        || !(-365..=365).contains(&p.availability_delay_days)
        || (matches!(m, MediaDomain::Tv) && p.availability_delay_days != 0)
    {
        return Err(SearchError("invalid_release_policy"));
    }
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        let c =
            s.db.connect()
                .await
                .map_err(|_| SearchError("release_storage_error"))?;
        let tx = c
            .transaction_with_behavior(libsql::TransactionBehavior::Immediate)
            .await?;
        match crate::delay_profiles::write_legacy(&tx, m, &p).await {
            Ok(()) => tx.commit().await?,
            Err(_) => {
                tx.rollback().await?;
                return Err(SearchError("release_policy_update_failed"));
            }
        }
        Ok(Json(p))
    })
    .await
    .map_err(|_| SearchError("release_policy_timeout"))?
}
async fn search(
    State(s): State<SearchState>,
    axum::extract::Query(query): axum::extract::Query<std::collections::BTreeMap<String, String>>,
    body: std::result::Result<Json<ReleaseSearchInput>, JsonRejection>,
) -> Result<Json<ReleaseSearchPage>> {
    if !query.is_empty() {
        return Err(SearchError("invalid_query"));
    }
    let Json(input) = body.map_err(|_| SearchError("invalid_release_search"))?;
    let target_id = match input.target {
        crate::db::MediaTarget::Episode(id) | crate::db::MediaTarget::Movie(id) => id,
    };
    if !(1..=9_007_199_254_740_991).contains(&target_id)
        || input.provider_revision < 1
        || input.limit == 0
        || input.limit > 100
        || input.offset > 10000
        || input.query_index > 128
    {
        return Err(SearchError("invalid_release_search"));
    }
    tokio::time::timeout(std::time::Duration::from_secs(40), async {
        let c =
            s.db.connect()
                .await
                .map_err(|_| SearchError("release_storage_error"))?;
        let (request, media) = target_request(
            &c,
            &input.target,
            input.offset,
            input.query_index,
            input.limit,
        )
        .await?;
        let owner = crate::providers::search_owner(&c, media, target_id)
            .await?
            .ok_or(SearchError("release_target_missing"))?;
        if !crate::providers::indexer_matches_owner(&c, input.provider_id, media, owner).await? {
            return Err(SearchError("tag_mismatch"));
        }
        let page = s
            .client
            .raw_search(
                &input.provider_id.to_string(),
                input.provider_revision,
                crate::providers::IndexerOperation::Interactive,
                &request,
            )
            .await
            .map_err(|e| SearchError(e.code))?;
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(|_| SearchError("clock_error"))?
            .as_secs() as i64;
        let mut items = Vec::new();
        for release in page.items {
            let mut operation = operation_evidence(&s.db)?;
            let mut decision = evaluate_with_evidence(
                &c,
                media,
                input.provider_id,
                &release,
                SearchContext::UserSearch,
                now,
                &mut operation,
            )
            .await?;
            drop(operation);
            let matches = match (&input.target, &decision.target) {
                (
                    crate::db::MediaTarget::Episode(id),
                    Some(ReleaseTarget::Tv { episode_ids, .. }),
                ) => episode_ids.contains(id),
                (crate::db::MediaTarget::Movie(id), Some(ReleaseTarget::Movies { movie_id })) => {
                    id == movie_id
                }
                _ => false,
            };
            if !matches {
                decision.deny("requested_target_mismatch")
            }
            if matches!(input.target, crate::db::MediaTarget::Episode(_))
                && matches!(
                    decision.parsed.as_ref().and_then(|p| p.numbering.as_ref()),
                    Some(parser::Numbering::Season { .. })
                )
            {
                decision.deny("full_season_release");
            }
            deny_held(&c, &mut decision).await?;
            if decision.disposition == Disposition::Accept {
                let preference =
                    revision::release_preference(&c, media, input.provider_id, &release, &decision)
                        .await?;
                decision.preference = Some((preference, String::new()));
            }
            items.push(EvaluatedRelease {
                metadata: release.metadata,
                decision,
            });
        }
        let result = ReleaseSearchPage {
            items,
            next_query: page.next_query,
        };
        if serde_json::to_vec(&result)
            .map_err(|_| SearchError("release_storage_error"))?
            .len()
            > 1024 * 1024
        {
            return Err(SearchError("release_result_limit"));
        }
        Ok(Json(result))
    })
    .await
    .map_err(|_| SearchError("release_search_timeout"))?
}

pub(crate) async fn target_request(
    c: &Connection,
    target: &crate::db::MediaTarget,
    offset: u32,
    query_index: u32,
    limit: u32,
) -> Result<(IndexerSearch, MediaDomain)> {
    Ok(match target {
        crate::db::MediaTarget::Episode(id) => {
            let r=c.query("SELECT s.title,s.tvdb_id,e.season,e.number,l.series_type,e.air_date,e.absolute_episode_number,l.use_scene_numbering,s.imdb_id,e.scene_season_number,e.scene_episode_number,e.scene_absolute_episode_number,s.id,s.tvmaze_id FROM episodes e JOIN series s ON s.id=e.series_id LEFT JOIN library_settings l ON l.series_id=s.id WHERE e.id=?",[*id]).await?.next().await?.ok_or(SearchError("release_target_missing"))?;
            let title: String = r.get(0)?;
            let series_id = r.get::<i64>(12)?;
            let mut season = u32::try_from(r.get::<i64>(2)?)
                .map_err(|_| SearchError("invalid_episode_number"))?;
            let mut episode = u32::try_from(r.get::<i64>(3)?)
                .map_err(|_| SearchError("invalid_episode_number"))?;
            let mut absolute = r.get::<Option<i64>>(6)?;
            // Scene numbering searches the numbers scene releases carry. Without a known
            // mapping the episode's own numbers remain the target, as in the reference.
            if r.get::<Option<i64>>(7)? == Some(1) {
                if let (Some(s), Some(e)) = (r.get::<Option<i64>>(9)?, r.get::<Option<i64>>(10)?) {
                    season = u32::try_from(s).map_err(|_| SearchError("invalid_episode_number"))?;
                    episode =
                        u32::try_from(e).map_err(|_| SearchError("invalid_episode_number"))?;
                }
                if let Some(a) = r.get::<Option<i64>>(11)? {
                    absolute = Some(a);
                }
            }
            let has_standard_pair = season > 0 && episode > 0;
            let numbering = match r.get::<Option<String>>(4)?.as_deref() {
                Some("standard") => TvNumbering::Episode { season, episode },
                Some("daily") => TvNumbering::Daily {
                    date: r
                        .get::<Option<String>>(5)?
                        .ok_or(SearchError("daily_date_unknown"))?,
                },
                Some("anime") => TvNumbering::Anime {
                    absolute_episode: u32::try_from(
                        absolute.ok_or(SearchError("absolute_number_unknown"))?,
                    )
                    .map_err(|_| SearchError("invalid_episode_number"))?,
                    season: has_standard_pair.then_some(season),
                    episode: has_standard_pair.then_some(episode),
                },
                _ => return Err(SearchError("series_type_unconfigured")),
            };
            let aliases = crate::metadata::scene::series_search_aliases(
                c,
                series_id,
                &title,
                Some(i64::from(season)),
                16,
            )
            .await?;
            (
                IndexerSearch::Tv {
                    title,
                    aliases,
                    tvdb_id: r.get::<Option<i64>>(1)?.and_then(|v| u32::try_from(v).ok()),
                    tvmaze_id: r
                        .get::<Option<i64>>(13)?
                        .and_then(|v| u32::try_from(v).ok()),
                    rage_id: None,
                    imdb_id: r.get(8)?,
                    tmdb_id: None,
                    numbering,
                    search_mode: TvSearchMode::Default,
                    offset,
                    query_index,
                    limit,
                },
                MediaDomain::Tv,
            )
        }
        crate::db::MediaTarget::Movie(id) => {
            let r=c.query("SELECT d.title,d.year,d.tmdb_id,d.imdb_id,d.id FROM movies m JOIN movie_metadata d ON d.id=m.metadata_id WHERE m.id=?",[*id]).await?.next().await?.ok_or(SearchError("release_target_missing"))?;
            // A catalog may hold 64 alternatives; only optional aliases fitting
            // the public tracker budget are candidates. Keep the primary lookup.
            let mut aliases = Vec::new();
            let mut rows=c.query("SELECT title FROM movie_alternative_titles WHERE metadata_id=? AND length(CAST(title AS BLOB))<=256 AND title<>? ORDER BY title LIMIT 16",libsql::params![r.get::<i64>(4)?,r.get::<String>(0)?]).await?;
            while let Some(a) = rows.next().await? {
                aliases.push(a.get(0)?)
            }
            (
                IndexerSearch::Movie {
                    title: r.get(0)?,
                    aliases,
                    year: r.get::<Option<i64>>(1)?.and_then(|v| u16::try_from(v).ok()),
                    tmdb_id: r.get::<Option<i64>>(2)?.and_then(|v| u32::try_from(v).ok()),
                    imdb_id: r.get(3)?,
                    offset,
                    query_index,
                    limit,
                },
                MediaDomain::Movies,
            )
        }
    })
}

/// Builds a season-pack indexer query (`TvNumbering::Season`) for standard/anime series
/// when running `SeasonSearch` or `SeriesSearch`. Returns `None` for daily or scene-numbered series.
pub(crate) async fn season_target_request(
    c: &Connection,
    episode_id: i64,
    offset: u32,
    query_index: u32,
    limit: u32,
) -> Result<Option<(IndexerSearch, MediaDomain)>> {
    let r = c
        .query(
            "SELECT s.title,s.tvdb_id,e.season,l.series_type,l.use_scene_numbering,s.imdb_id,s.id,s.tvmaze_id
             FROM episodes e JOIN series s ON s.id=e.series_id
             LEFT JOIN library_settings l ON l.series_id=s.id WHERE e.id=?",
            [episode_id],
        )
        .await?
        .next()
        .await?
        .ok_or(SearchError("release_target_missing"))?;
    if r.get::<Option<i64>>(4)? == Some(1) {
        return Ok(None);
    }
    let series_type = r.get::<Option<String>>(3)?;
    let season_i64 = r.get::<i64>(2)?;
    let season = u32::try_from(season_i64).map_err(|_| SearchError("invalid_episode_number"))?;
    if !matches!(series_type.as_deref(), Some("standard" | "anime"))
        || (series_type.as_deref() == Some("anime") && season == 0)
    {
        return Ok(None);
    }
    let title: String = r.get(0)?;
    let series_id = r.get::<i64>(6)?;
    let aliases =
        crate::metadata::scene::series_search_aliases(c, series_id, &title, Some(season_i64), 16)
            .await?;
    Ok(Some((
        IndexerSearch::Tv {
            title,
            aliases,
            tvdb_id: r.get::<Option<i64>>(1)?.and_then(|v| u32::try_from(v).ok()),
            tvmaze_id: r.get::<Option<i64>>(7)?.and_then(|v| u32::try_from(v).ok()),
            rage_id: None,
            imdb_id: r.get(5)?,
            tmdb_id: None,
            numbering: TvNumbering::Season { season },
            search_mode: TvSearchMode::Default,
            offset,
            query_index,
            limit,
        },
        MediaDomain::Tv,
    )))
}
