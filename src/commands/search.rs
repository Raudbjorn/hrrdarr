//! Durable targeted searches retain private offers separately from authorized submissions.
use super::*;
pub(crate) mod groups;
mod multi;
use crate::{
    db::MediaTarget,
    providers::{ClientSelection, RefreshClient, indexer},
    search::{Disposition, InteractiveGrabOverride, ReleaseDecision, SearchContext},
};
use futures_util::StreamExt;
#[derive(Clone, Copy, PartialEq, Eq, Deserialize, Serialize, ts_rs::TS)]
#[serde(rename_all = "snake_case")]
pub enum SearchMode {
    Automatic,
    Interactive,
}
impl SearchMode {
    pub(super) fn operation(self) -> crate::providers::IndexerOperation {
        match self {
            Self::Automatic => crate::providers::IndexerOperation::Automatic,
            Self::Interactive => crate::providers::IndexerOperation::Interactive,
        }
    }
    fn text(self) -> &'static str {
        match self {
            Self::Automatic => "automatic",
            Self::Interactive => "interactive",
        }
    }
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SearchCommandInput {
    pub request_id: Uuid,
    pub mode: SearchMode,
    pub target: MediaTarget,
    #[serde(default, deserialize_with = "super::present")]
    pub season: Option<u16>,
    pub indexer_id: Uuid,
    pub indexer_revision: i64,
    #[serde(default, deserialize_with = "super::present")]
    pub client_selection: Option<crate::providers::ClientSelection>,
    #[serde(default, deserialize_with = "super::present")]
    pub client_id: Option<Uuid>,
    #[serde(default, deserialize_with = "super::present")]
    pub client_revision: Option<i64>,
    pub priority: CommandPriority,
}
#[derive(Serialize, ts_rs::TS)]
pub struct SearchCommand {
    pub id: Uuid,
    pub mode: SearchMode,
    pub target: MediaTarget,
    pub season: Option<u16>,
    // The captured identity names a target that has since left the library.
    pub target_name: Option<names::TargetName>,
    pub source: rss::RssTarget,
    pub indexer_name: Option<String>,
    pub priority: CommandPriority,
    pub status: CommandStatus,
    pub attempts: u8,
    pub next_attempt_at: i64,
    pub created_at: i64,
    pub started_at: Option<i64>,
    pub completed_at: Option<i64>,
    pub error_code: Option<String>,
    pub fetched: u32,
    pub fetch_complete: bool,
    pub selected_client_id: Option<Uuid>,
    pub selected_client_name: Option<String>,
    pub selected_client_attempts: Vec<rss::ClientAttempt>,
    pub selected_candidate_id: Option<Uuid>,
    pub selected_candidate_status: Option<String>,
    pub selected_candidate_error_code: Option<String>,
    pub selected_candidate_reasons: Vec<String>,
    // Unix seconds when this command's indexer dispatch phase last completed (any attempt),
    // including a caught indexer failure; `null` until an eligible indexer request was issued.
    pub dispatch_completed_at: Option<i64>,
}
#[derive(Serialize, ts_rs::TS)]
pub struct SearchResult {
    pub id: Uuid,
    pub command_id: Uuid,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub indexer_id: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub indexer_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub protocol: Option<String>,
    pub metadata: indexer::ReleaseMetadata,
    pub decision: ReleaseDecision,
    pub expires_at: i64,
    pub selected_candidate_id: Option<Uuid>,
}
#[derive(Deserialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
pub struct SearchCommandQuery {
    #[ts(optional)]
    pub target_type: Option<String>,
    #[ts(optional)]
    pub target_id: Option<i64>,
    #[ts(optional)]
    pub status: Option<CommandStatus>,
    #[serde(default = "default_limit")]
    #[ts(as = "Option<u16>", optional)]
    pub limit: u16,
    #[serde(default)]
    #[ts(as = "Option<u32>", optional)]
    pub offset: u32,
}
#[derive(Serialize, ts_rs::TS)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CandidateOrigin {
    Rss,
    Search {
        command_id: Uuid,
        result_id: Uuid,
        mode: SearchMode,
    },
}

impl CandidateOrigin {
    pub(super) fn operation(&self) -> crate::providers::IndexerOperation {
        match self {
            Self::Rss => crate::providers::IndexerOperation::Rss,
            Self::Search { mode, .. } => mode.operation(),
        }
    }
}

#[derive(Clone)]
pub(crate) struct Context {
    pub(crate) db: Arc<Database>,
    pub(crate) client: RefreshClient,
}
const COLUMNS: &str = concat!(
    "c.id,c.mode,c.media_type,c.requested_episode_id,c.requested_movie_id,c.indexer_id,c.indexer_revision,c.client_id,c.client_revision,c.priority,c.status,c.attempts,c.next_attempt_at,c.created_at,c.started_at,c.completed_at,c.error_code,c.fetched,c.fetch_complete,(SELECT selected_candidate_id FROM search_results WHERE command_id=c.id AND selected_candidate_id IS NOT NULL),(SELECT r.status FROM search_results s JOIN rss_candidates r ON r.id=s.selected_candidate_id WHERE s.command_id=c.id),(SELECT r.error_code FROM search_results s JOIN rss_candidates r ON r.id=s.selected_candidate_id WHERE s.command_id=c.id),(SELECT r.decision_reasons_json FROM search_results s JOIN rss_candidates r ON r.id=s.selected_candidate_id WHERE s.command_id=c.id),c.selection_kind,(SELECT r.client_id FROM search_results s JOIN rss_candidates r ON r.id=s.selected_candidate_id WHERE s.command_id=c.id),coalesce((SELECT json_group_array(json_object('ordinal',a.ordinal,'selection_round',a.selection_round,'client_id',a.client_id,'client_name',(SELECT name FROM providers WHERE id=a.client_id),'client_revision',a.client_revision,'state',a.state,'error_code',a.error_code,'created_at',a.created_at,'updated_at',a.updated_at)) FROM (SELECT a.* FROM rss_client_attempts a JOIN search_results s ON s.selected_candidate_id=a.candidate_id WHERE s.command_id=c.id ORDER BY a.ordinal) a),'[]'),c.dispatch_completed_at,(SELECT name FROM providers WHERE id=c.indexer_id),(SELECT p.name FROM search_results s JOIN rss_candidates r ON r.id=s.selected_candidate_id JOIN providers p ON p.id=r.client_id WHERE s.command_id=c.id),coalesce(",
    names::target_name_sql!("c.requested_movie_id", "=c.requested_episode_id"),
    ",CASE WHEN json_type(c.captured_target_json,'$.title')='text' THEN json_object('title',json_extract(c.captured_target_json,'$.title'),'year',json_extract(c.captured_target_json,'$.year'),'episodes',CASE c.media_type WHEN 'tv' THEN json_array(json_object('season',json_extract(c.captured_target_json,'$.season'),'number',json_extract(c.captured_target_json,'$.number'),'title',NULL)) ELSE json_array() END) END)",
    ",c.interactive_season"
);
fn parse_mode(s: &str) -> Result<SearchMode> {
    match s {
        "automatic" => Ok(SearchMode::Automatic),
        "interactive" => Ok(SearchMode::Interactive),
        _ => Err(bad()),
    }
}
fn target_parts(t: &MediaTarget) -> (MediaDomain, Option<i64>, Option<i64>) {
    match t {
        MediaTarget::Episode(id) => (MediaDomain::Tv, Some(*id), None),
        MediaTarget::Movie(id) => (MediaDomain::Movies, None, Some(*id)),
    }
}
fn uuid(s: String) -> Result<Uuid> {
    Uuid::parse_str(&s).map_err(|_| bad())
}
fn command_row(r: libsql::Row) -> Result<SearchCommand> {
    let media = MediaDomain::parse(&r.get::<String>(2)?).map_err(|_| bad())?;
    Ok(SearchCommand {
        id: uuid(r.get(0)?)?,
        mode: parse_mode(&r.get::<String>(1)?)?,
        target: match media {
            MediaDomain::Tv => MediaTarget::Episode(r.get(3)?),
            MediaDomain::Movies => MediaTarget::Movie(r.get(4)?),
        },
        target_name: names::target(&r, 29)?,
        season: r.get::<Option<i64>>(30)?.map(|n| n as u16),
        indexer_name: r.get(27)?,
        selected_client_name: r.get(28)?,
        source: rss::RssTarget {
            media_type: media,
            indexer_id: uuid(r.get(5)?)?,
            indexer_revision: r.get(6)?,
            selection_kind: rss::SelectionKind::parse(&r.get::<String>(23)?)?,
            client_id: r.get::<Option<String>>(7)?.map(uuid).transpose()?,
            client_revision: r.get(8)?,
        },
        priority: if r.get::<i64>(9)? == 1 {
            CommandPriority::High
        } else {
            CommandPriority::Normal
        },
        status: CommandStatus::parse(&r.get::<String>(10)?)?,
        attempts: r.get::<i64>(11)? as u8,
        next_attempt_at: r.get(12)?,
        created_at: r.get(13)?,
        started_at: r.get(14)?,
        completed_at: r.get(15)?,
        error_code: r.get(16)?,
        fetched: r.get::<i64>(17)? as u32,
        fetch_complete: r.get::<i64>(18)? == 1,
        selected_client_id: r.get::<Option<String>>(24)?.map(uuid).transpose()?,
        selected_client_attempts: serde_json::from_str(&r.get::<String>(25)?).map_err(|_| bad())?,
        selected_candidate_id: r.get::<Option<String>>(19)?.map(uuid).transpose()?,
        selected_candidate_status: r.get(20)?,
        selected_candidate_error_code: r.get(21)?,
        selected_candidate_reasons: serde_json::from_str(
            &r.get::<Option<String>>(22)?.unwrap_or_else(|| "[]".into()),
        )
        .map_err(|_| bad())?,
        dispatch_completed_at: r.get(26)?,
    })
}
async fn read(c: &Connection, id: Uuid) -> Result<SearchCommand> {
    command_row(
        c.query(
            &format!("SELECT {COLUMNS} FROM search_commands c WHERE c.id=?"),
            [id.to_string()],
        )
        .await?
        .next()
        .await?
        .ok_or(Error(StatusCode::NOT_FOUND, "search_command_not_found"))?,
    )
}
pub(crate) async fn identity(c: &Connection, target: &MediaTarget) -> Result<String> {
    let value = match target {
        MediaTarget::Episode(id) => {
            let r=c.query("SELECT s.id,s.tvdb_id,s.title,e.season,e.number,l.series_type,l.use_scene_numbering FROM episodes e JOIN series s ON s.id=e.series_id LEFT JOIN library_settings l ON l.series_id=s.id WHERE e.id=?",[*id]).await?.next().await?.ok_or(Error(StatusCode::CONFLICT,"target_changed"))?;
            serde_json::json!({"media_type":"tv","series_id":r.get::<i64>(0)?,"episode_id":id,"tvdb_id":r.get::<Option<i64>>(1)?,"title":r.get::<String>(2)?,"season":r.get::<i64>(3)?,"number":r.get::<i64>(4)?,"series_type":r.get::<Option<String>>(5)?,"use_scene_numbering":r.get::<Option<i64>>(6)?})
        }
        MediaTarget::Movie(id) => {
            let r=c.query("SELECT d.id,d.tmdb_id,d.imdb_id,d.title,d.year FROM movies m JOIN movie_metadata d ON d.id=m.metadata_id WHERE m.id=?",[*id]).await?.next().await?.ok_or(Error(StatusCode::CONFLICT,"target_changed"))?;
            serde_json::json!({"media_type":"movies","movie_id":id,"metadata_id":r.get::<i64>(0)?,"tmdb_id":r.get::<Option<i64>>(1)?,"imdb_id":r.get::<Option<String>>(2)?,"title":r.get::<String>(3)?,"year":r.get::<Option<i64>>(4)?})
        }
    };
    serde_json::to_string(&value).map_err(|_| bad())
}
/// What a pushed release captured. One for several episodes also records each member's number.
pub(crate) async fn push_identity(
    c: &Connection,
    target: &crate::search::ReleaseTarget,
) -> Result<String> {
    let ids = match target {
        crate::search::ReleaseTarget::Movies { movie_id } => {
            return identity(c, &MediaTarget::Movie(*movie_id)).await;
        }
        crate::search::ReleaseTarget::Tv { episode_ids, .. } => episode_ids,
    };
    let first = identity(c, &MediaTarget::Episode(*ids.first().ok_or_else(bad)?)).await?;
    if ids.len() == 1 {
        return Ok(first);
    }
    let mut rows = c
        .query(
            "SELECT season,number FROM episodes WHERE id IN (SELECT value FROM json_each(?)) ORDER BY id",
            [serde_json::to_string(ids).map_err(|_| bad())?],
        )
        .await?;
    let mut members = Vec::new();
    while let Some(row) = rows.next().await? {
        members.push((row.get::<i64>(0)?, row.get::<i64>(1)?));
    }
    if members.len() != ids.len() {
        return Err(Error(StatusCode::CONFLICT, "target_changed"));
    }
    let mut value: serde_json::Value = serde_json::from_str(&first).map_err(|_| bad())?;
    value["episode_ids"] = serde_json::json!(ids);
    value["members"] = serde_json::json!(members);
    serde_json::to_string(&value).map_err(|_| bad())
}
async fn require_tags(c: &Connection, indexer: Uuid, target: &MediaTarget) -> Result<()> {
    let media = target_parts(target).0;
    let owner = crate::providers::search_owner(c, media, target_id(target))
        .await?
        .ok_or(Error(StatusCode::CONFLICT, "target_changed"))?;
    if !crate::providers::indexer_matches_owner(c, indexer, media, owner).await? {
        return Err(Error(StatusCode::CONFLICT, "tag_mismatch"));
    }
    Ok(())
}
async fn check_identity(c: &Connection, command: &SearchCommand) -> Result<()> {
    check_identity_for_indexer(c, command, None).await
}
async fn check_identity_for_indexer(
    c: &Connection,
    command: &SearchCommand,
    indexer_override: Option<Uuid>,
) -> Result<()> {
    let stored = c
        .query(
            "SELECT captured_target_json,
                 NOT EXISTS (SELECT 1 FROM download_failure_searches x JOIN download_failures f ON f.candidate_id=x.candidate_id JOIN tracked_downloads r ON r.id=f.candidate_id
                   LEFT JOIN download_failure_policies p ON p.provider_id=r.client_id AND p.media_type=r.media_type
                   WHERE x.command_id=search_commands.id AND CASE WHEN f.recovery_action='retry'
                     THEN p.revision IS NOT f.recovery_policy_revision
                     ELSE (p.revision IS f.policy_revision AND coalesce(p.retry,1)=1) IS NOT TRUE END),
                 EXISTS (SELECT 1 FROM download_failure_searches WHERE command_id=search_commands.id),
                 EXISTS (SELECT 1 FROM wanted_tv_scopes WHERE command_id=search_commands.id)
               FROM search_commands WHERE id=?",
            [command.id.to_string()],
        )
        .await?
        .next()
        .await?
        .ok_or_else(bad)?;
    // Policy and Wanted eligibility can stop dispatch, but cannot revoke an observed receipt.
    if command.selected_candidate_status.as_deref() != Some("observed") {
        if let Some(indexer) = indexer_override {
            require_tags(c, indexer, &command.target).await?;
        } else {
            let sources = multi::command_sources(c, command).await?;
            if sources.len() <= 1 {
                require_tags(c, command.source.indexer_id, &command.target).await?;
            } else {
                let mut any_match = false;
                for src in &sources {
                    if require_tags(c, src.indexer_id, &command.target)
                        .await
                        .is_ok()
                    {
                        any_match = true;
                        break;
                    }
                }
                if !any_match {
                    return Err(Error(StatusCode::CONFLICT, "tag_mismatch"));
                }
            }
        }
        if !stored.get::<bool>(1)? {
            return Err(Error(StatusCode::CONFLICT, "provider_changed"));
        }
        if stored.get::<bool>(3)?
            && !crate::wanted::scope_still_eligible(c, command.id, now()?).await?
        {
            return Err(Error(StatusCode::CONFLICT, "target_changed"));
        }
    }
    if (stored.get::<bool>(2)? && !super::failures::eligible(c, &command.target, now()?).await?)
        || identity(c, &command.target).await? != stored.get::<String>(0)?
    {
        return Err(Error(StatusCode::CONFLICT, "target_changed"));
    }
    Ok(())
}
pub(super) async fn origin(c: &Connection, id: Uuid) -> Result<CandidateOrigin> {
    let row=c.query("SELECT c.id,s.id,c.mode FROM rss_candidates r JOIN search_results s ON s.id=r.search_result_id JOIN search_commands c ON c.id=s.command_id WHERE r.id=?",[id.to_string()]).await?.next().await?;
    match row {
        Some(r) => Ok(CandidateOrigin::Search {
            command_id: uuid(r.get(0)?)?,
            result_id: uuid(r.get(1)?)?,
            mode: parse_mode(&r.get::<String>(2)?)?,
        }),
        None => Ok(CandidateOrigin::Rss),
    }
}
pub(crate) async fn authority(c: &Connection, id: Uuid) -> Result<SearchContext> {
    match origin(c, id).await? {
        CandidateOrigin::Rss => {
            if let Some(row) = c
                .query(
                    "SELECT captured_target_json FROM release_push_receipts WHERE candidate_id=?",
                    [id.to_string()],
                )
                .await?
                .next()
                .await?
            {
                let captured = row.get::<String>(0)?;
                let value: serde_json::Value =
                    serde_json::from_str(&captured).map_err(|_| bad())?;
                let target = match value["media_type"].as_str() {
                    Some("movies") => crate::search::ReleaseTarget::Movies {
                        movie_id: value["movie_id"].as_i64().ok_or_else(bad)?,
                    },
                    Some("tv") => crate::search::ReleaseTarget::Tv {
                        series_id: value["series_id"].as_i64().ok_or_else(bad)?,
                        episode_ids: match value.get("episode_ids") {
                            Some(ids) => serde_json::from_value(ids.clone()).map_err(|_| bad())?,
                            None => vec![value["episode_id"].as_i64().ok_or_else(bad)?],
                        },
                    },
                    _ => return Err(bad()),
                };
                if push_identity(c, &target).await? != captured {
                    return Err(Error(StatusCode::CONFLICT, "target_changed"));
                }
            }
            Ok(SearchContext::Rss)
        }
        CandidateOrigin::Search {
            command_id, mode, ..
        } => {
            let row = c
                .query(
                    "SELECT indexer_id,override_json FROM rss_candidates WHERE id=?",
                    [id.to_string()],
                )
                .await?
                .next()
                .await?;
            if let Some(row) = row {
                let candidate_indexer = uuid(row.get::<String>(0)?)?;
                let override_raw = row.get::<Option<String>>(1)?;
                if let Some(raw) = override_raw {
                    if mode != SearchMode::Interactive {
                        return Err(conflict());
                    }
                    let spec: InteractiveGrabOverride = serde_json::from_str(&raw)
                        .map_err(|_| Error(StatusCode::CONFLICT, "target_changed"))?;
                    let command = read(c, command_id).await?;
                    multi::validate_grab_override(c, command.source.media_type, &spec)
                        .await
                        .map_err(|_| Error(StatusCode::CONFLICT, "target_changed"))?;
                    let map_tag = |e: Error| {
                        if e.1 == "tag_mismatch" {
                            Error(StatusCode::CONFLICT, "target_changed")
                        } else {
                            e
                        }
                    };
                    if let Some(overridden) = &spec.target {
                        let target_ref = match overridden {
                            crate::search::ReleaseTarget::Tv { episode_ids, .. } => {
                                MediaTarget::Episode(episode_ids[0])
                            }
                            crate::search::ReleaseTarget::Movies { movie_id } => {
                                MediaTarget::Movie(*movie_id)
                            }
                        };
                        require_tags(c, candidate_indexer, &target_ref)
                            .await
                            .map_err(map_tag)?;
                    } else {
                        check_identity_for_indexer(c, &command, Some(candidate_indexer))
                            .await
                            .map_err(map_tag)?;
                    }
                    return Ok(SearchContext::InteractiveOverride(id));
                }
                let command = read(c, command_id).await?;
                check_identity_for_indexer(c, &command, Some(candidate_indexer)).await?;
                return decision_context(c, command_id).await;
            }
            let command = read(c, command_id).await?;
            check_identity(c, &command).await?;
            decision_context(c, command_id).await
        }
    }
}
/// Provenance is independent of list/collection/library lifetime: deleting any of them cannot
/// promote a background command (or its candidate) into the explicit user-search exception.
async fn decision_context(c: &Connection, id: Uuid) -> Result<SearchContext> {
    Ok(
        if c.query(
            "SELECT 1 FROM import_list_search_commands WHERE command_id=?1 UNION ALL SELECT 1 FROM collection_search_commands WHERE command_id=?1 UNION ALL SELECT 1 FROM download_failure_searches WHERE command_id=?1",
            [id.to_string()],
        )
        .await?
        .next()
        .await?
        .is_some()
        {
            SearchContext::Rss
        } else {
            SearchContext::UserSearch
        },
    )
}
fn matches_target(requested: &MediaTarget, actual: &Option<crate::search::ReleaseTarget>) -> bool {
    match (requested, actual) {
        // A pack covering the requested episode is one offer for it; the interactive
        // release preview already admits the same membership (`src/search/mod.rs`).
        (MediaTarget::Episode(id), Some(crate::search::ReleaseTarget::Tv { episode_ids, .. })) => {
            episode_ids.contains(id)
        }
        (MediaTarget::Movie(id), Some(crate::search::ReleaseTarget::Movies { movie_id })) => {
            id == movie_id
        }
        _ => false,
    }
}
fn decision_error(error: crate::search::SearchError, invalid: &'static str) -> Error {
    if matches!(
        error.0,
        "release_storage_error"
            | "delay_profile_storage_error"
            | "revision_policy_storage_error"
            | "release_profile_storage_error"
    ) {
        Error(StatusCode::INTERNAL_SERVER_ERROR, "storage_error")
    } else if matches!(
        error.0,
        "release_term_busy"
            | "release_term_timeout"
            | "release_term_worker_failed"
            | "release_term_state_changed"
    ) {
        Error(StatusCode::SERVICE_UNAVAILABLE, error.0)
    } else if error.0.starts_with("custom_format_") {
        Error(
            if matches!(
                error.0,
                "custom_format_busy" | "custom_format_timeout" | "custom_format_worker_failed"
            ) {
                StatusCode::SERVICE_UNAVAILABLE
            } else {
                StatusCode::CONFLICT
            },
            error.0,
        )
    } else {
        Error(StatusCode::CONFLICT, invalid)
    }
}
// The provider's age limit is scoped to a multi-episode search, not RSS or
// an explicit single-episode request. Use the latest requested air date in
// the matched season, not the publication date of the offered release.
pub(super) async fn season_pack_rule(
    c: &Connection,
    command: Uuid,
    indexer: Uuid,
    timestamp: i64,
    decision: &mut ReleaseDecision,
) -> Result<()> {
    let Some(crate::search::ReleaseTarget::Tv { .. }) = &decision.target else {
        return Ok(());
    };
    if matches!(
        decision.parsed.as_ref().and_then(|p| p.numbering.as_ref()),
        Some(crate::search::parser::Numbering::Season { .. })
    ) {
        return Ok(());
    }
    let mut rows = c.query(
        "SELECT p.season_search_age,e.air_date_utc FROM tv_search_members m
         JOIN episodes requested ON requested.id=m.episode_id
         JOIN library_settings l ON l.series_id=requested.series_id AND l.series_type='standard'
         JOIN transport_preferences p ON p.provider_id=?2 AND p.media_type='tv' AND p.season_search_age>0
         JOIN tv_search_members sibling ON sibling.group_id=m.group_id
         JOIN episodes e ON e.id=sibling.episode_id AND e.season=requested.season
         WHERE m.command_id=?1 AND EXISTS (SELECT 1 FROM tv_search_members other
             WHERE other.group_id=m.group_id AND other.episode_id!=m.episode_id)
         UNION ALL
         SELECT p.season_search_age,e.air_date_utc FROM wanted_search_receipt_targets m
         JOIN wanted_search_receipts wr ON wr.request_id=m.request_id AND wr.media_type='tv'
         JOIN episodes requested ON requested.id=m.target_id
         JOIN library_settings l ON l.series_id=requested.series_id AND l.series_type='standard'
         JOIN transport_preferences p ON p.provider_id=?2 AND p.media_type='tv' AND p.season_search_age>0
         JOIN wanted_search_receipt_targets sibling ON sibling.request_id=m.request_id
         JOIN episodes e ON e.id=sibling.target_id AND e.series_id=requested.series_id AND e.season=requested.season
         WHERE m.command_id=?1 AND requested.season>=1 AND EXISTS (
             SELECT 1 FROM wanted_search_receipt_targets other
             JOIN episodes oe ON oe.id=other.target_id
             WHERE other.request_id=m.request_id AND other.target_id!=m.target_id
               AND oe.series_id=requested.series_id AND oe.season=requested.season)",
        params![command.to_string(), indexer.to_string()],
    ).await?;
    let mut old = false;
    while let Some(row) = rows.next().await? {
        if let Some(date) = row
            .get::<Option<String>>(1)?
            .as_deref()
            .and_then(crate::search::stored_instant)
        {
            if date.timestamp() >= timestamp.saturating_sub(row.get::<i64>(0)? * 86400) {
                return Ok(());
            }
            old = true;
        }
    }
    if old {
        decision.deny("season_pack_required");
    }
    Ok(())
}

/// `SingleEpisodeSearchMatchSpecification` (TV): rejects full-season pack releases when a
/// search targets a single episode rather than a season/series search group or multi-episode
/// Wanted season batch.
pub(super) async fn single_episode_search_rule(
    c: &Connection,
    command: Uuid,
    decision: &mut ReleaseDecision,
) -> Result<()> {
    if !matches!(
        decision.parsed.as_ref().and_then(|p| p.numbering.as_ref()),
        Some(crate::search::parser::Numbering::Season { .. })
    ) {
        return Ok(());
    }
    let Some(row) = c
        .query(
            "SELECT media_type, requested_episode_id, interactive_season
             FROM search_commands WHERE id=?1",
            [command.to_string()],
        )
        .await?
        .next()
        .await?
    else {
        return Ok(());
    };
    let media: String = row.get(0)?;
    let episode_id: Option<i64> = row.get(1)?;
    let season: Option<i64> = row.get(2)?;
    if media != "tv" || episode_id.is_none() || season.is_some() {
        return Ok(());
    }
    drop(row);
    if c.query(
        "SELECT 1 FROM tv_search_members WHERE command_id=?1 LIMIT 1",
        [command.to_string()],
    )
    .await?
    .next()
    .await?
    .is_some()
    {
        return Ok(());
    }
    let wanted_batch = c
        .query(
            "SELECT count(*)
             FROM wanted_search_receipt_targets cur
             JOIN wanted_search_receipts wr ON wr.request_id=cur.request_id AND wr.media_type='tv'
             JOIN episodes ce ON ce.id=cur.target_id
             JOIN wanted_search_receipt_targets sib ON sib.request_id=cur.request_id
             JOIN episodes se ON se.id=sib.target_id AND se.series_id=ce.series_id AND se.season=ce.season
             WHERE cur.command_id=?1 AND ce.season>=1",
            [command.to_string()],
        )
        .await?
        .next()
        .await?
        .map(|r| r.get::<i64>(0))
        .transpose()?
        .unwrap_or(0);
    if wanted_batch >= 2 {
        return Ok(());
    }
    decision.deny("full_season_release");
    Ok(())
}

#[cfg(test)]
async fn evaluate(
    c: &Connection,
    command: &SearchCommand,
    release: &indexer::Release,
    operation: &mut crate::release_profile_terms::OperationEvidence,
) -> Result<ReleaseDecision> {
    evaluate_for_source(c, command, command.source, release, operation).await
}
async fn evaluate_for_source(
    c: &Connection,
    command: &SearchCommand,
    source: rss::RssTarget,
    release: &indexer::Release,
    operation: &mut crate::release_profile_terms::OperationEvidence,
) -> Result<ReleaseDecision> {
    let context = decision_context(c, command.id).await?;
    let mut decision = crate::search::evaluate_with_evidence(
        c,
        source.media_type,
        source.indexer_id,
        release,
        context,
        now()?,
        operation,
    )
    .await
    .map_err(|e| decision_error(e, "invalid_release"))?;
    // Capture only the public bitmask before rejected or expired offers lose private facts.
    decision.indexer_flags = Some(crate::custom_formats::release_flags(
        release,
        source.media_type == MediaDomain::Tv,
    ));
    if !matches_target(&command.target, &decision.target) {
        decision.deny("requested_target_mismatch")
    }
    // Torrent indexers must supply torrent facts; usenet releases are dispatched to usenet clients.
    if release.facts.torrent.is_none()
        && rss::indexer_protocol(c, source.indexer_id).await?
            != Some(crate::providers::Protocol::Usenet)
    {
        decision.deny("unsupported_protocol")
    }
    season_pack_rule(
        c,
        command.id,
        command.source.indexer_id,
        now()?,
        &mut decision,
    )
    .await?;
    single_episode_search_rule(c, command.id, &mut decision).await?;
    crate::search::deny_held(c, &mut decision)
        .await
        .map_err(|e| decision_error(e, "invalid_release"))?;
    // The command names one episode, but a pack also covers others that may have failed more often.
    if let Some(target) = &decision.target
        && super::failures::replacement_exhausted(c, command.id, source.indexer_id, target, now()?)
            .await?
    {
        decision.deny("failed_download_limit");
    }
    if context == SearchContext::UserSearch {
        decision.not_before = None;
    }
    Ok(decision)
}
async fn evaluate_with_override_for_source(
    c: &Connection,
    command: &SearchCommand,
    source: rss::RssTarget,
    release: &indexer::Release,
    spec: &InteractiveGrabOverride,
    operation: &mut crate::release_profile_terms::OperationEvidence,
) -> Result<ReleaseDecision> {
    let mut decision = crate::search::evaluate_with_override(
        c,
        source.media_type,
        source.indexer_id,
        release,
        spec,
        now()?,
        operation,
    )
    .await
    .map_err(|e| decision_error(e, "invalid_release"))?;
    decision.indexer_flags = Some(crate::custom_formats::release_flags(
        release,
        source.media_type == MediaDomain::Tv,
    ));
    if spec.target.is_none() && !matches_target(&command.target, &decision.target) {
        decision.deny("requested_target_mismatch")
    }
    if spec.target.is_none() {
        single_episode_search_rule(c, command.id, &mut decision).await?;
    }
    if release.facts.torrent.is_none()
        && rss::indexer_protocol(c, source.indexer_id).await?
            != Some(crate::providers::Protocol::Usenet)
    {
        decision.deny("unsupported_protocol")
    }
    crate::search::deny_held(c, &mut decision)
        .await
        .map_err(|e| decision_error(e, "invalid_release"))?;
    if let Some(target) = &decision.target
        && super::failures::replacement_exhausted(c, command.id, source.indexer_id, target, now()?)
            .await?
    {
        decision.deny("failed_download_limit");
    }
    decision.not_before = None;
    Ok(decision)
}
fn envelope_for_source(id: Uuid, command: &SearchCommand, source: rss::RssTarget) -> String {
    if matches!(source.selection_kind, rss::SelectionKind::LegacyFixed) {
        format!(
            "search-result/{}/{}/{}/{}/{}/{}/{}",
            id,
            command.id,
            source.indexer_id,
            source.indexer_revision,
            source.client_id.map(|v| v.to_string()).unwrap_or_default(),
            source.client_revision.unwrap_or_default(),
            domain(source.media_type)
        )
    } else {
        format!(
            "search-result-v2/{}/{}/{}/{}/{}/{}",
            id,
            command.id,
            source.indexer_id,
            source.indexer_revision,
            domain(source.media_type),
            source.selection_kind.text()
        )
    }
}
pub(crate) fn router(db: Arc<Database>, client: RefreshClient) -> Router {
    Router::new()
        .route(
            "/api/v1/tv/search/groups",
            get(groups::list).post(groups::create),
        )
        .route("/api/v1/tv/search/groups/{id}", get(groups::detail))
        .route("/api/v1/tv/search/groups/{id}/cancel", post(groups::cancel))
        .route("/api/v1/search/commands", get(list).post(create))
        .route("/api/v1/search/commands/{id}", get(detail).delete(delete))
        .route("/api/v1/search/commands/{id}/cancel", post(cancel))
        .route("/api/v1/search/commands/{id}/results", get(results))
        .route("/api/v1/search/results/{id}/grab", post(grab))
        .layer(DefaultBodyLimit::max(8192))
        .layer(axum::middleware::from_fn(deadline))
        .with_state(Context { db, client })
}
async fn deadline(request: axum::extract::Request, next: axum::middleware::Next) -> Response {
    match tokio::time::timeout(std::time::Duration::from_secs(5), next.run(request)).await {
        Ok(r) => r,
        Err(_) => Error(StatusCode::SERVICE_UNAVAILABLE, "search_request_timeout").into_response(),
    }
}
#[derive(Deserialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
#[ts(rename = "SearchCommandInput")]
pub struct CreateCommandPayload {
    pub request_id: Uuid,
    pub mode: SearchMode,
    pub target: MediaTarget,
    #[serde(default, deserialize_with = "super::present")]
    #[ts(optional)]
    pub season: Option<u16>,
    #[serde(default, deserialize_with = "super::present")]
    #[ts(optional)]
    pub indexer_id: Option<Uuid>,
    #[serde(default, deserialize_with = "super::present")]
    #[ts(optional)]
    pub indexer_revision: Option<i64>,
    #[serde(default, deserialize_with = "super::present")]
    #[ts(optional)]
    pub indexers: Option<Vec<multi::IndexerRef>>,
    #[serde(default, deserialize_with = "super::present")]
    #[ts(optional)]
    pub client_selection: Option<crate::providers::ClientSelection>,
    #[serde(default, deserialize_with = "super::present")]
    #[ts(optional)]
    pub client_id: Option<Uuid>,
    #[serde(default, deserialize_with = "super::present")]
    #[ts(optional)]
    pub client_revision: Option<i64>,
    pub priority: CommandPriority,
}

async fn validate_season(
    c: &Connection,
    mode: SearchMode,
    episode: Option<i64>,
    id: i64,
    season: Option<u16>,
) -> Result<()> {
    let Some(season) = season else {
        return Ok(());
    };
    if mode != SearchMode::Interactive || episode.is_none() {
        return Err(bad());
    }
    if c.query(
        "SELECT 1 FROM episodes WHERE id=? AND season=?",
        params![id, i64::from(season)],
    )
    .await?
    .next()
    .await?
    .is_none()
    {
        return Err(Error(StatusCode::CONFLICT, "target_changed"));
    }
    if crate::search::season_target_request(c, id, 0, 0, 100)
        .await
        .map_err(|e| decision_error(e, "invalid_search_target"))?
        .is_none()
    {
        return Err(Error(StatusCode::BAD_REQUEST, "unsupported_season_search"));
    }
    Ok(())
}

async fn create(
    State(s): State<Context>,
    q: std::result::Result<Query<Empty>, QueryRejection>,
    input: std::result::Result<Json<CreateCommandPayload>, JsonRejection>,
) -> Result<(StatusCode, Json<SearchCommand>)> {
    q.map_err(|_| bad())?;
    let input = input.map_err(|_| bad())?.0;
    match (input.indexer_id, input.indexer_revision, input.indexers) {
        (Some(indexer_id), Some(indexer_revision), None) => {
            admit(
                s,
                SearchCommandInput {
                    request_id: input.request_id,
                    mode: input.mode,
                    target: input.target,
                    season: input.season,
                    indexer_id,
                    indexer_revision,
                    client_selection: input.client_selection,
                    client_id: input.client_id,
                    client_revision: input.client_revision,
                    priority: input.priority,
                },
                None,
            )
            .await
        }
        (None, None, explicit_list) => {
            admit_multi(
                s,
                input.request_id,
                input.mode,
                input.target,
                input.season,
                explicit_list,
                input.client_selection,
                input.client_id,
                input.client_revision,
                input.priority,
            )
            .await
        }
        _ => Err(bad()),
    }
}

#[allow(clippy::too_many_arguments)]
async fn admit_multi(
    s: Context,
    request_id: Uuid,
    mode: SearchMode,
    target: MediaTarget,
    season: Option<u16>,
    explicit_list: Option<Vec<multi::IndexerRef>>,
    client_selection: Option<ClientSelection>,
    client_id: Option<Uuid>,
    client_revision: Option<i64>,
    priority: CommandPriority,
) -> Result<(StatusCode, Json<SearchCommand>)> {
    let (media, episode, movie) = target_parts(&target);
    let id = episode.or(movie).ok_or_else(bad)?;
    if !(1..=MAX_REVISION).contains(&id) {
        return Err(bad());
    }
    let selection = match (client_selection, client_id, client_revision) {
        (None, None, None) => (rss::SelectionKind::Default, None, None),
        (Some(ClientSelection::Default {}), None, None) => {
            (rss::SelectionKind::Default, None, None)
        }
        (
            Some(ClientSelection::Explicit {
                provider_id,
                provider_revision,
            }),
            None,
            None,
        ) if (1..=MAX_REVISION).contains(&provider_revision) => (
            rss::SelectionKind::Explicit,
            Some(provider_id),
            Some(provider_revision),
        ),
        (None, Some(cid), Some(crev)) if (1..=MAX_REVISION).contains(&crev) => {
            (rss::SelectionKind::LegacyFixed, Some(cid), Some(crev))
        }
        _ => return Err(bad()),
    };
    let validated_list = if let Some(list) = explicit_list {
        if list.is_empty() || list.len() > 128 {
            return Err(bad());
        }
        let mut seen = std::collections::BTreeSet::new();
        for item in &list {
            if !(1..=MAX_REVISION).contains(&item.indexer_revision) || !seen.insert(item.indexer_id)
            {
                return Err(bad());
            }
        }
        Some(list)
    } else {
        None
    };
    let c = connection(&s.db).await?;
    let tx = s.db.begin_write(&c).await?;
    let outcome = async {
        // Check idempotent replay before live preflight/backoff so receipt readback survives
        // provider edits or outages, matching single-indexer `admit`.
        match read(&tx, request_id).await {
            Ok(existing) => {
                if existing.mode != mode
                    || existing.season != season
                    || existing.target != target
                    || existing.source.selection_kind != selection.0
                    || existing.source.client_id != selection.1
                    || existing.source.client_revision != selection.2
                    || existing.priority.number() != priority.number()
                {
                    return Err(conflict());
                }
                if let Some(list) = &validated_list {
                    let existing_sources = multi::command_sources(&tx, &existing).await?;
                    if existing_sources.len() != list.len()
                        || !existing_sources.iter().zip(list).all(|(a, b)| {
                            a.indexer_id == b.indexer_id && a.indexer_revision == b.indexer_revision
                        })
                    {
                        return Err(conflict());
                    }
                }
                return bounded(existing);
            }
            Err(Error(StatusCode::NOT_FOUND, "search_command_not_found")) => (),
            Err(e) => return Err(e),
        }
        let timestamp = now()?;
        let sources = if let Some(list) = validated_list {
            let mut out = Vec::with_capacity(list.len());
            for item in list {
                let src = rss::RssTarget {
                    media_type: media,
                    indexer_id: item.indexer_id,
                    indexer_revision: item.indexer_revision,
                    selection_kind: selection.0,
                    client_id: selection.1,
                    client_revision: selection.2,
                };
                preflight(&tx, &s.client, src, mode).await?;
                require_tags(&tx, src.indexer_id, &target).await?;
                out.push(src);
            }
            out
        } else {
            multi::usable_for_target(
                &tx,
                &s.client,
                mode,
                &target,
                selection.0,
                selection.1,
                selection.2,
                timestamp,
            )
            .await?
        };
        let primary = sources[0];
        let captured = identity(&tx, &target).await?;
        validate_season(&tx, mode, episode, id, season).await?;
        if command_capacity(&tx).await? >= MAX_COMMANDS {
            return Err(Error(StatusCode::TOO_MANY_REQUESTS, "command_history_full"));
        }
        insert(
            &tx, request_id, mode, &target, &captured, primary, priority, timestamp, season,
        )
        .await?;
        multi::insert_command_indexers(&tx, request_id, &sources).await?;
        bounded(read(&tx, request_id).await?)
    }
    .await;
    Ok((StatusCode::ACCEPTED, finish(tx, outcome).await?))
}

pub(crate) async fn admit(
    s: Context,
    input: SearchCommandInput,
    expected_identity: Option<&str>,
) -> Result<(StatusCode, Json<SearchCommand>)> {
    let (media, episode, movie) = target_parts(&input.target);
    let id = episode.or(movie).ok_or_else(bad)?;
    if !(1..=MAX_REVISION).contains(&id) || !(1..=MAX_REVISION).contains(&input.indexer_revision) {
        return Err(bad());
    }
    let source = rss::RssTargetInput {
        media_type: media,
        indexer_id: input.indexer_id,
        indexer_revision: input.indexer_revision,
        client_selection: input.client_selection,
        client_id: input.client_id,
        client_revision: input.client_revision,
    }
    .normalize()?;
    let c = connection(&s.db).await?;
    let tx = s.db.begin_write(&c).await?;
    let outcome = async {
        match read(&tx, input.request_id).await {
            Ok(existing) => {
                if existing.mode != input.mode
                    || existing.season != input.season
                    || existing.target != input.target
                    || !same_source(&existing, source)
                    || multi::command_sources(&tx, &existing).await?.len() != 1
                    || existing.priority.number() != input.priority.number()
                {
                    return Err(conflict());
                }
                if expected_identity.is_some() {
                    check_identity(&tx, &existing).await?;
                }
                return bounded(existing);
            }
            Err(Error(StatusCode::NOT_FOUND, "search_command_not_found")) => (),
            Err(e) => return Err(e),
        }
        preflight(&tx, &s.client, source, input.mode).await?;
        require_tags(&tx, source.indexer_id, &input.target).await?;
        let captured = identity(&tx, &input.target).await?;
        validate_season(&tx, input.mode, episode, id, input.season).await?;
        // A refresh can land between computing the reuse key and acquiring the writer.
        if expected_identity.is_some_and(|expected| expected != captured) {
            return Err(Error(StatusCode::CONFLICT, "target_changed"));
        }
        let timestamp = now()?;
        if command_capacity(&tx).await? >= MAX_COMMANDS {
            return Err(Error(StatusCode::TOO_MANY_REQUESTS, "command_history_full"));
        }
        insert(
            &tx,
            input.request_id,
            input.mode,
            &input.target,
            &captured,
            source,
            input.priority,
            timestamp,
            input.season,
        )
        .await?;
        bounded(read(&tx, input.request_id).await?)
    }
    .await;
    Ok((StatusCode::ACCEPTED, finish(tx, outcome).await?))
}
fn same_source(existing: &SearchCommand, source: rss::RssTarget) -> bool {
    existing.source.media_type == source.media_type
        && existing.source.indexer_id == source.indexer_id
        && existing.source.indexer_revision == source.indexer_revision
        && existing.source.selection_kind == source.selection_kind
        && existing.source.client_id == source.client_id
        && existing.source.client_revision == source.client_revision
}
/// Provider scope, protocol and key readiness shared by single and Wanted admission.
async fn preflight(
    c: &Connection,
    client: &RefreshClient,
    source: rss::RssTarget,
    mode: SearchMode,
) -> Result<()> {
    if rss::protocol_mismatch(c, source).await? {
        return Err(rss::protocol_rejection());
    }
    if !rss::valid_target(c, source, mode.operation()).await? {
        return Err(Error(StatusCode::CONFLICT, "provider_changed"));
    }
    // A selected offer must never depend on an unencrypted locator fallback.
    client
        .seal_release("search-key-preflight", b"configured")
        .map_err(|e| Error(StatusCode::SERVICE_UNAVAILABLE, e.code))?;
    Ok(())
}
#[allow(clippy::too_many_arguments)]
pub(super) async fn insert(
    c: &Connection,
    id: Uuid,
    mode: SearchMode,
    target: &MediaTarget,
    captured: &str,
    source: rss::RssTarget,
    priority: CommandPriority,
    timestamp: i64,
    season: Option<u16>,
) -> Result<()> {
    let (media, episode, movie) = target_parts(target);
    c.execute("INSERT INTO search_commands(id,mode,decision_context,media_type,requested_episode_id,requested_movie_id,captured_target_json,indexer_id,indexer_revision,client_id,client_revision,priority,status,attempts,next_attempt_at,created_at,fetched,fetch_complete,selection_kind,interactive_season)VALUES(?,?,'user_search',?,?,?,?,?,?,?,?,?,'queued',0,?,?,0,0,?,?)",params![id.to_string(),mode.text(),domain(media),episode,movie,captured.to_owned(),source.indexer_id.to_string(),source.indexer_revision,source.client_id.map(|v|v.to_string()),source.client_revision,priority.number(),timestamp,timestamp,source.selection_kind.text(),season.map(i64::from)]).await?;
    Ok(())
}

/// Most targets one Wanted request may capture; it equals the shared active-command pool.
pub(crate) const MAX_WANTED_TARGETS: usize = MAX_COMMANDS as usize;
/// Wanted admission receipts (migration 0091) stay authoritative this long; after
/// `expires_at` the request UUID is explicitly expired and may be admitted again. These literals
/// are mirrored by the `wanted_search_receipts_admit` trigger.
pub(crate) const WANTED_RECEIPT_SECONDS: i64 = 7 * 24 * 60 * 60;
/// Unexpired receipts, and unexpired admitted targets across them; a full store refuses new
/// requests (429 `wanted_receipt_capacity`) instead of discarding an unexpired receipt.
pub(crate) const WANTED_RECEIPT_MAX: i64 = 4096;
pub(crate) const WANTED_RECEIPT_MAX_TARGETS: i64 = 65536;
/// Expired receipts removed per sweep; the rest wait for the next admission or housekeeping run.
pub(crate) const WANTED_RECEIPT_SWEEP: i64 = 256;

/// A list request whose whole capture fits the shared pool is still admitted at once. A larger
/// capture is admitted in whole-target chunks of at most this many commands.
pub(crate) const LIST_SEARCH_CHUNK: i64 = 256;
/// A chunk is admitted only while fewer active commands (of every kind) exist, so an oversized
/// capture never holds more than half of the shared pool and other work keeps its capacity.
pub(crate) const LIST_SEARCH_POOL_SHARE: i64 = MAX_COMMANDS / 2;
/// Retry delay recorded on a chunked request that waits for capacity, a key or an indexer.
const LIST_SEARCH_WAIT_SECONDS: i64 = 60;

/// Admit one durable list-add intent using ordinary search commands and the existing worker.
/// A capture of at most [`MAX_COMMANDS`] target×indexer commands is admitted all-or-nothing in one
/// transaction, as before. A larger capture is fixed (monitored targets whose IDs do not exceed the
/// largest at capture time) and admitted in whole-target chunks; every chunk commits its commands,
/// authority markers and the advanced cursor together, so a crash, retry or pruned command history
/// can neither repeat nor lose one. The outbox marker prevents re-admission even after completed
/// command history is removed.
pub(crate) async fn admit_import_list(
    db: &Database,
    key_available: bool,
    addition_id: i64,
) -> Result<()> {
    let c = connection(db).await?;
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await?;
    let outcome = async {
        let Some(row) = tx.query(
            "SELECT a.media_type,coalesce(a.series_id,a.movie_id),r.capture_max_target,r.cursor_target FROM import_list_search_requests r JOIN import_list_additions a ON a.id=r.addition_id WHERE r.addition_id=? AND r.status='pending'",
            [addition_id],
        ).await?.next().await? else { return Ok(()) };
        let media = MediaDomain::parse(&row.get::<String>(0)?).map_err(|_| bad())?;
        let owner: i64 = row.get(1)?;
        let timestamp = now()?;
        if let Some(capture) = row.get::<Option<i64>>(2)? {
            let cursor: i64 = row.get(3)?;
            return admit_list_chunk(&tx, addition_id, media, owner, cursor, capture, key_available, timestamp).await;
        }
        let targets = list_targets(&tx, media, owner, 0, MAX_REVISION, MAX_COMMANDS + 1).await?;
        let mut count = 0;
        if !targets.is_empty() {
            if !key_available {
                return Err(Error(StatusCode::SERVICE_UNAVAILABLE, "key_unavailable"));
            }
            let sources = list_sources(&tx, media, MAX_COMMANDS + 1).await?;
            if sources.is_empty() {
                return Err(Error(StatusCode::CONFLICT, "no_search_indexer"));
            }
            count = targets.len().saturating_mul(sources.len());
            if count > MAX_COMMANDS as usize {
                // Fix the capture once; it commits with the first chunk or with a recorded wait.
                let (total, capture) = list_capture(&tx, media, owner).await?;
                tx.execute(
                    "UPDATE import_list_search_requests SET chunked_at=?,capture_max_target=?,targets_total=? WHERE addition_id=? AND status='pending'",
                    params![timestamp, capture, total, addition_id],
                ).await?;
                return admit_list_chunk(&tx, addition_id, media, owner, 0, capture, key_available, timestamp).await;
            }
            if command_capacity(&tx).await? + count as i64 > MAX_COMMANDS {
                return Err(Error(StatusCode::TOO_MANY_REQUESTS, "command_history_full"));
            }
            for target in &targets {
                insert_list_search(&tx, addition_id, target, &sources, timestamp).await?;
            }
        }
        tx.execute(
            "UPDATE import_list_search_requests SET status='admitted',admitted_at=?,error_code=NULL,targets_total=?,targets_admitted=?,commands_admitted=? WHERE addition_id=? AND status='pending'",
            params![timestamp, targets.len() as i64, targets.len() as i64, count as i64, addition_id],
        ).await?;
        Ok(())
    }.await;
    finish(tx, outcome).await
}
/// Currently monitored targets of one addition with `after < id <= upto`, in ID order. TV targets
/// are individually monitored episodes of a monitored series, including season overrides.
async fn list_targets(
    c: &Connection,
    media: MediaDomain,
    owner: i64,
    after: i64,
    upto: i64,
    limit: i64,
) -> Result<Vec<MediaTarget>> {
    let sql = match media {
        MediaDomain::Tv => {
            "SELECT e.id FROM episodes e JOIN series s ON s.id=e.series_id WHERE s.id=? AND s.monitored=1 AND e.monitored=1 AND e.id>? AND e.id<=? ORDER BY e.id LIMIT ?"
        }
        MediaDomain::Movies => {
            "SELECT id FROM movies WHERE id=? AND monitored=1 AND id>? AND id<=? LIMIT ?"
        }
    };
    let mut rows = c.query(sql, params![owner, after, upto, limit]).await?;
    let mut targets = Vec::new();
    while let Some(row) = rows.next().await? {
        let id: i64 = row.get(0)?;
        targets.push(match media {
            MediaDomain::Tv => MediaTarget::Episode(id),
            MediaDomain::Movies => MediaTarget::Movie(id),
        });
    }
    Ok(targets)
}
/// Count and largest ID of the monitored targets, fixed when a capture becomes chunked.
async fn list_capture(c: &Connection, media: MediaDomain, owner: i64) -> Result<(i64, i64)> {
    let sql = match media {
        MediaDomain::Tv => {
            "SELECT count(*),coalesce(max(e.id),0) FROM episodes e JOIN series s ON s.id=e.series_id WHERE s.id=? AND s.monitored=1 AND e.monitored=1"
        }
        MediaDomain::Movies => {
            "SELECT count(*),coalesce(max(id),0) FROM movies WHERE id=? AND monitored=1"
        }
    };
    let row = c.query(sql, [owner]).await?.next().await?.ok_or_else(bad)?;
    Ok((row.get(0)?, row.get(1)?))
}
/// Enabled automatic-search indexers of the domain at their current revisions, in priority order.
async fn list_sources(
    c: &Connection,
    media: MediaDomain,
    limit: i64,
) -> Result<Vec<rss::RssTarget>> {
    let mut rows = c.query(
        "SELECT p.id,p.revision FROM providers p JOIN provider_scopes s ON s.provider_id=p.id JOIN provider_implementations i ON i.implementation=p.implementation WHERE p.enabled=1 AND i.kind='indexer' AND s.media_type=? AND s.enable_automatic_search=1 ORDER BY p.priority,p.id LIMIT ?",
        params![domain(media), limit],
    ).await?;
    let mut sources = Vec::new();
    while let Some(row) = rows.next().await? {
        sources.push(rss::RssTarget {
            media_type: media,
            indexer_id: uuid(row.get(0)?)?,
            indexer_revision: row.get(1)?,
            selection_kind: rss::SelectionKind::Default,
            client_id: None,
            client_revision: None,
        });
    }
    Ok(sources)
}
/// One automatic background search per source for `target`, each with its authority marker.
async fn insert_list_search(
    c: &Connection,
    addition_id: i64,
    target: &MediaTarget,
    sources: &[rss::RssTarget],
    timestamp: i64,
) -> Result<()> {
    let captured = identity(c, target).await?;
    for source in sources {
        if !rss::valid_target(c, *source, crate::providers::IndexerOperation::Automatic).await? {
            return Err(Error(StatusCode::CONFLICT, "provider_changed"));
        }
        let id = Uuid::new_v4();
        insert(
            c,
            id,
            SearchMode::Automatic,
            target,
            &captured,
            *source,
            CommandPriority::Normal,
            timestamp,
            None,
        )
        .await?;
        c.execute(
            "INSERT INTO import_list_search_commands(command_id,addition_id) VALUES(?,?)",
            params![id.to_string(), addition_id],
        )
        .await?;
    }
    Ok(())
}
/// Records why a chunked request cannot advance now; it is retried after the wait.
async fn list_search_wait(
    c: &Connection,
    addition_id: i64,
    code: &str,
    timestamp: i64,
) -> Result<()> {
    c.execute(
        "UPDATE import_list_search_requests SET error_code=?,next_attempt_at=? WHERE addition_id=? AND status='pending'",
        params![code, timestamp + LIST_SEARCH_WAIT_SECONDS, addition_id],
    ).await?;
    Ok(())
}
/// One bounded step of a chunked capture: the next whole targets after the cursor, each searched
/// on the indexers enabled for automatic search now. Waits are recorded on the request instead of
/// rolling back, so a capture fixed in the same transaction is kept.
#[allow(clippy::too_many_arguments)]
async fn admit_list_chunk(
    c: &Connection,
    addition_id: i64,
    media: MediaDomain,
    owner: i64,
    cursor: i64,
    capture: i64,
    key_available: bool,
    timestamp: i64,
) -> Result<()> {
    // An exhausted capture (every remaining target deleted or unmonitored) completes without
    // queueing anything, whatever the key, indexer or capacity state; it never waits on them.
    if list_targets(c, media, owner, cursor, capture, 1)
        .await?
        .is_empty()
    {
        c.execute(
            "UPDATE import_list_search_requests SET status='admitted',admitted_at=?,error_code=NULL WHERE addition_id=? AND status='pending'",
            params![timestamp, addition_id],
        )
        .await?;
        return Ok(());
    }
    if !key_available {
        return list_search_wait(c, addition_id, "key_unavailable", timestamp).await;
    }
    let sources = list_sources(c, media, LIST_SEARCH_CHUNK + 1).await?;
    if sources.is_empty() {
        return list_search_wait(c, addition_id, "no_search_indexer", timestamp).await;
    }
    let per_target = sources.len() as i64;
    if per_target > LIST_SEARCH_CHUNK {
        return list_search_wait(c, addition_id, "search_on_add_target_limit", timestamp).await;
    }
    // A request admitted all-or-nothing that is waiting for capacity goes first: a chunked capture
    // must not keep taking the slots it needs.
    if c.query(
        "SELECT 1 FROM import_list_search_requests WHERE status='pending' AND chunked_at IS NULL AND error_code='command_history_full' LIMIT 1",
        (),
    ).await?.next().await?.is_some() {
        return list_search_wait(c, addition_id, "command_history_full", timestamp).await;
    }
    let room = LIST_SEARCH_CHUNK.min(LIST_SEARCH_POOL_SHARE - command_capacity(c).await?);
    let fit = room / per_target;
    if fit < 1 {
        return list_search_wait(c, addition_id, "command_history_full", timestamp).await;
    }
    let mut targets = list_targets(c, media, owner, cursor, capture, fit + 1).await?;
    let more = targets.len() as i64 > fit;
    targets.truncate(fit as usize);
    for target in &targets {
        insert_list_search(c, addition_id, target, &sources, timestamp).await?;
    }
    let last = targets.last().map_or(cursor, target_id);
    let admitted = targets.len() as i64;
    if more {
        // Move behind other due requests so one capture cannot monopolise admission.
        c.execute(
            "UPDATE import_list_search_requests SET cursor_target=?,targets_admitted=targets_admitted+?,commands_admitted=commands_admitted+?,error_code=NULL,next_attempt_at=max(next_attempt_at+1,?) WHERE addition_id=? AND status='pending'",
            params![last, admitted, admitted * per_target, timestamp, addition_id],
        ).await?;
    } else {
        c.execute(
            "UPDATE import_list_search_requests SET cursor_target=?,targets_admitted=targets_admitted+?,commands_admitted=commands_admitted+?,status='admitted',admitted_at=?,error_code=NULL WHERE addition_id=? AND status='pending'",
            params![last, admitted, admitted * per_target, timestamp, addition_id],
        ).await?;
    }
    Ok(())
}

pub(crate) struct WantedChild {
    pub target: MediaTarget,
    pub command_id: Uuid,
}
pub(crate) struct WantedAdmission {
    pub replayed: bool,
    pub matched: Option<u32>,
    pub skipped_active: Option<u32>,
    /// Titles left out because a download holds them. They are not part of `matched`.
    pub skipped_held: Option<u32>,
    pub deferred: u32,
    pub children: Vec<WantedChild>,
}
fn sha256(parts: &[&[u8]]) -> [u8; 32] {
    let mut context = ring::digest::Context::new(&ring::digest::SHA256);
    for part in parts {
        context.update(&(part.len() as u64).to_be_bytes());
        context.update(part);
    }
    let mut out = [0u8; 32];
    out.copy_from_slice(context.finish().as_ref());
    out
}
/// Children of one Wanted request share a 64-bit prefix derived from the request UUID alone,
/// so an exact replay finds its original capture by an indexed range read. The suffix binds
/// the canonical request digest and target; a different body under the same UUID conflicts.
/// Version 1 children (admitted before ordered admission) are only read back for replay.
fn child_id(request: Uuid, digest: &[u8; 32], media: MediaDomain, target: i64) -> Uuid {
    let prefix = sha256(&[b"hrrdarr-wanted-request-v1", request.as_bytes()]);
    let suffix = sha256(&[
        b"hrrdarr-wanted-child-v1",
        request.as_bytes(),
        digest,
        domain(media).as_bytes(),
        &target.to_be_bytes(),
    ]);
    let mut bytes = [0u8; 16];
    bytes[..8].copy_from_slice(&prefix[..8]);
    bytes[8..].copy_from_slice(&suffix[..8]);
    bytes[6] = (bytes[6] & 0x0f) | 0x80;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    Uuid::from_bytes(bytes)
}
/// Version 2 children additionally carry their admission ordinal (oldest-searched-first,
/// 0..1023) in the ten bits after the variant. Children of one request share the prefix, so
/// the worker's `created_at,id` claim order runs them in admission order, and replay returns
/// them in that order. The hashed suffix also binds the ordinal.
fn ordered_child_id(
    request: Uuid,
    digest: &[u8; 32],
    media: MediaDomain,
    target: i64,
    ordinal: u16,
) -> Uuid {
    let prefix = sha256(&[b"hrrdarr-wanted-request-v2", request.as_bytes()]);
    let suffix = sha256(&[
        b"hrrdarr-wanted-child-v2",
        request.as_bytes(),
        digest,
        domain(media).as_bytes(),
        &target.to_be_bytes(),
        &ordinal.to_be_bytes(),
    ]);
    let mut bytes = [0u8; 16];
    bytes[..8].copy_from_slice(&prefix[..8]);
    bytes[6] = (bytes[6] & 0x0f) | 0x80;
    bytes[8] = 0x80 | ((ordinal >> 4) as u8 & 0x3f);
    bytes[9] = (((ordinal & 0x0f) as u8) << 4) | (suffix[0] & 0x0f);
    bytes[10..].copy_from_slice(&suffix[1..7]);
    Uuid::from_bytes(bytes)
}
fn child_ordinal(id: Uuid) -> u16 {
    let bytes = id.as_bytes();
    (u16::from(bytes[8] & 0x3f) << 4) | u16::from(bytes[9] >> 4)
}
fn child_range(request: Uuid, ordered: bool) -> (String, String) {
    let id = if ordered {
        ordered_child_id(request, &[0; 32], MediaDomain::Tv, 0, 0)
    } else {
        child_id(request, &[0; 32], MediaDomain::Tv, 0)
    };
    let prefix = id.to_string()[..18].to_owned();
    (
        format!("{prefix}-0000-000000000000"),
        format!("{prefix}-ffff-ffffffffffff"),
    )
}
fn target_id(target: &MediaTarget) -> i64 {
    match target {
        MediaTarget::Episode(id) | MediaTarget::Movie(id) => *id,
    }
}
/// Removes expired receipts (their targets cascade). Unexpired receipts are never touched.
pub(crate) async fn sweep_wanted_receipts(c: &Connection, now: i64, limit: i64) -> Result<u64> {
    Ok(c.execute(
        "DELETE FROM wanted_search_receipts WHERE request_id IN (SELECT request_id FROM wanted_search_receipts WHERE expires_at<=? ORDER BY expires_at,request_id LIMIT ?)",
        params![now, limit],
    )
    .await?)
}
/// The receipt for `request_id`, if one is still authoritative at `now`.
async fn wanted_receipt(
    c: &Connection,
    request_id: Uuid,
    digest: &[u8; 32],
    media: MediaDomain,
    now: i64,
) -> Result<Option<WantedAdmission>> {
    let Some(row) = c
        .query(
            "SELECT media_type,digest,matched,skipped_active,deferred,skipped_held FROM wanted_search_receipts WHERE request_id=? AND expires_at>?",
            params![request_id.to_string(), now],
        )
        .await?
        .next()
        .await?
    else {
        return Ok(None);
    };
    let stored_media: String = row.get(0)?;
    let stored_digest: Vec<u8> = row.get(1)?;
    // The digest already binds the domain; the stored domain is checked as well so a corrupt or
    // hand-edited receipt can never replay across domains.
    if stored_media != domain(media) || stored_digest.as_slice() != digest.as_slice() {
        return Err(conflict());
    }
    let (matched, skipped) = (row.get::<i64>(2)?, row.get::<i64>(3)?);
    let mut rows = c
        .query(
            "SELECT target_id,command_id FROM wanted_search_receipt_targets WHERE request_id=? ORDER BY target_id LIMIT ?",
            params![request_id.to_string(), MAX_WANTED_TARGETS as i64 + 1],
        )
        .await?;
    let mut children = Vec::new();
    while let Some(row) = rows.next().await? {
        let id: i64 = row.get(0)?;
        children.push(WantedChild {
            target: match media {
                MediaDomain::Tv => MediaTarget::Episode(id),
                MediaDomain::Movies => MediaTarget::Movie(id),
            },
            command_id: Uuid::parse_str(&row.get::<String>(1)?).map_err(|_| bad())?,
        });
    }
    if children.len() > MAX_WANTED_TARGETS || children.len() as i64 + skipped != matched {
        return Err(Error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "command_storage_error",
        ));
    }
    // Ordered admissions encode their ordinal in the child ID; legacy receipts retain target order.
    if children.iter().all(|child| {
        child.command_id
            == ordered_child_id(
                request_id,
                digest,
                media,
                target_id(&child.target),
                child_ordinal(child.command_id),
            )
    }) {
        children.sort_by_key(|child| child.command_id);
    }
    Ok(Some(WantedAdmission {
        replayed: true,
        matched: Some(matched as u32),
        skipped_active: Some(skipped as u32),
        skipped_held: Some(u32::try_from(row.get::<i64>(5)?).map_err(|_| bad())?),
        deferred: u32::try_from(row.get::<i64>(4)?).map_err(|_| bad())?,
        children,
    }))
}
/// Atomically admits every target `select` captures inside one Immediate transaction as
/// ordinary durable user-search commands (no batch table, no second worker). Whole requests
/// beyond the target bound or the remaining shared pool are refused; nothing is partially
/// admitted. `skip_active` omits targets that already have an active search command.
/// `select` returns targets in admission order (Wanted: oldest-searched-first); duplicates
/// keep their first position, and children are admitted, claimed and returned in that order.
#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub(crate) async fn admit_wanted<F>(
    db: &Database,
    client: &RefreshClient,
    request_id: Uuid,
    digest: [u8; 32],
    source: rss::RssTargetInput,
    priority: CommandPriority,
    skip_active: bool,
    select: F,
) -> Result<WantedAdmission>
where
    F: AsyncFnOnce(&Connection, i64) -> Result<Vec<i64>>,
{
    admit_wanted_scoped(
        db,
        client,
        request_id,
        digest,
        source,
        priority,
        skip_active,
        None,
        async move |c: &Connection, now| {
            Ok(crate::wanted::Captured {
                ids: select(c, now).await?,
                held: 0,
                total: None,
            })
        },
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn admit_wanted_scoped<F>(
    db: &Database,
    client: &RefreshClient,
    request_id: Uuid,
    digest: [u8; 32],
    source: rss::RssTargetInput,
    priority: CommandPriority,
    skip_active: bool,
    scope: Option<crate::wanted::TvScope>,
    select: F,
) -> Result<WantedAdmission>
where
    F: AsyncFnOnce(&Connection, i64) -> Result<crate::wanted::Captured>,
{
    let media = source.media_type;
    let source = source.normalize()?;
    let mode = SearchMode::Automatic;
    let c = connection(db).await?;
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await?;
    let outcome = async {
        let timestamp = now()?;
        // The durable receipt is the authority and is consulted before anything else, so a
        // retry never re-captures targets, re-reads providers or depends on child history.
        if let Some(replay) = wanted_receipt(&tx, request_id, &digest, media, timestamp).await? {
            return Ok(replay);
        }
        // Expired receipts make room before capacity is judged; unexpired ones never do.
        sweep_wanted_receipts(&tx, timestamp, WANTED_RECEIPT_SWEEP).await?;
        // Batches admitted before receipts existed (or whose receipt expired while child rows
        // remain) are still replayed from their deterministic child commands.
        let mut existing = Vec::new();
        let mut ordered = true;
        for version in [true, false] {
            let (low, high) = child_range(request_id, version);
            let mut rows = tx
                .query(
                    &format!("SELECT {COLUMNS} FROM search_commands c WHERE c.id BETWEEN ? AND ? ORDER BY c.id LIMIT ?"),
                    params![low, high, MAX_WANTED_TARGETS as i64 + 1],
                )
                .await?;
            while let Some(row) = rows.next().await? {
                existing.push(command_row(row)?);
            }
            drop(rows);
            if !existing.is_empty() {
                ordered = version;
                break;
            }
        }
        if !existing.is_empty() {
            let mut children = Vec::with_capacity(existing.len());
            for command in existing {
                let target = target_id(&command.target);
                let expected = if ordered {
                    ordered_child_id(request_id, &digest, media, target, child_ordinal(command.id))
                } else {
                    child_id(request_id, &digest, media, target)
                };
                if expected != command.id
                    || command.mode != mode
                    || !same_source(&command, source)
                    || command.priority.number() != priority.number()
                {
                    return Err(conflict());
                }
                children.push(WantedChild {
                    target: command.target,
                    command_id: command.id,
                });
            }
            // Ordered children already come back in admission order (`ORDER BY c.id`).
            if !ordered {
                children.sort_by_key(|child| target_id(&child.target));
            }
            return Ok(WantedAdmission {
                replayed: true,
                matched: None,
                skipped_active: None,
                skipped_held: None,
                deferred: 0,
                children,
            });
        }
        // The bounded sweep may leave this UUID behind; no retained children remain to replay.
        tx.execute(
            "DELETE FROM wanted_search_receipts WHERE request_id=? AND expires_at<=?",
            params![request_id.to_string(), timestamp],
        )
        .await?;
        preflight(&tx, client, source, mode).await?;
        let crate::wanted::Captured {
            mut ids,
            held,
            total: list_total,
        } = select(&*tx, timestamp).await?;
        let mut seen = std::collections::BTreeSet::new();
        ids.retain(|id| seen.insert(*id));
        if ids.len() > MAX_WANTED_TARGETS {
            return Err(Error(StatusCode::PAYLOAD_TOO_LARGE, "wanted_search_target_limit"));
        }
        if ids.iter().any(|id| !(1..=MAX_REVISION).contains(id)) {
            return Err(bad());
        }
        let matched = ids.len();
        if skip_active {
            let column = match media {
                MediaDomain::Tv => "requested_episode_id",
                MediaDomain::Movies => "requested_movie_id",
            };
            let mut rows = tx
                .query(
                    &format!("SELECT DISTINCT {column} FROM search_commands WHERE media_type=? AND status IN ('queued','running','retry_wait') AND {column} IS NOT NULL LIMIT ?"),
                    params![domain(media), MAX_COMMANDS + 1],
                )
                .await?;
            let mut active = std::collections::BTreeSet::new();
            while let Some(row) = rows.next().await? {
                active.insert(row.get::<i64>(0)?);
            }
            ids.retain(|id| !active.contains(id));
        }
        let skipped = matched - ids.len();
        let free = (MAX_COMMANDS - command_capacity(&tx).await?).max(0) as usize;
        if ids.len() > free {
            if list_total.is_none() || free == 0 {
                return Err(Error(StatusCode::TOO_MANY_REQUESTS, "command_history_full"));
            }
            ids.truncate(free);
        }
        let matched = skipped + ids.len();
        let deferred = list_total.unwrap_or(matched as u32) - matched as u32;
        let live = tx
            .query(
                "SELECT count(*),coalesce(sum(admitted),0) FROM wanted_search_receipts WHERE expires_at>?",
                [timestamp],
            )
            .await?
            .next()
            .await?
            .ok_or_else(bad)?;
        if live.get::<i64>(0)? >= WANTED_RECEIPT_MAX
            || live.get::<i64>(1)? + ids.len() as i64 > WANTED_RECEIPT_MAX_TARGETS
        {
            return Err(Error(StatusCode::TOO_MANY_REQUESTS, "wanted_receipt_capacity"));
        }
        let mut children = Vec::with_capacity(ids.len());
        for (ordinal, id) in ids.iter().enumerate() {
            let target = match media {
                MediaDomain::Tv => MediaTarget::Episode(*id),
                MediaDomain::Movies => MediaTarget::Movie(*id),
            };
            let captured = identity(&tx, &target).await?;
            // Bounded above: at most MAX_WANTED_TARGETS (1024) children, so ordinal <= 1023.
            let ordinal = u16::try_from(ordinal).map_err(|_| bad())?;
            let command_id = ordered_child_id(request_id, &digest, media, *id, ordinal);
            insert(&tx, command_id, mode, &target, &captured, source, priority, timestamp, None).await?;
            if let Some(scope)=scope{
                tx.execute("INSERT INTO wanted_tv_scopes(command_id,series_id,season,kind) VALUES(?,?,?,?)",
                    params![command_id.to_string(),scope.series_id,scope.season,match scope.kind{crate::wanted::WantedKind::Missing=>"missing",crate::wanted::WantedKind::Cutoff=>"cutoff"}]).await?;
            }
            children.push(WantedChild { target, command_id });
        }
        // Same transaction as the children: either the whole admission and its receipt exist, or
        // neither does. An empty result is recorded like any other.
        tx.execute(
            "INSERT INTO wanted_search_receipts(request_id,media_type,digest,matched,skipped_active,admitted,created_at,expires_at,deferred,skipped_held)VALUES(?,?,?,?,?,?,?,?,?,?)",
            params![
                request_id.to_string(),
                domain(media),
                digest.to_vec(),
                matched as i64,
                (matched - ids.len()) as i64,
                ids.len() as i64,
                timestamp,
                timestamp + WANTED_RECEIPT_SECONDS,
                i64::from(deferred),
                i64::from(held)
            ],
        )
        .await?;
        for child in &children {
            tx.execute(
                "INSERT INTO wanted_search_receipt_targets(request_id,target_id,command_id)VALUES(?,?,?)",
                params![request_id.to_string(), target_id(&child.target), child.command_id.to_string()],
            )
            .await?;
        }
        Ok(WantedAdmission {
            replayed: false,
            matched: Some(matched as u32),
            skipped_active: Some(skipped as u32),
            skipped_held: Some(held),
            deferred,
            children,
        })
    }
    .await;
    finish(tx, outcome).await
}

/// Multi-indexer Wanted admission when callers omit an explicit indexer: resolves all
/// compatible enabled indexers per target (honoring tags, backoff and client selection).
#[allow(clippy::too_many_arguments)]
pub(crate) async fn admit_wanted_multi<F>(
    db: &Database,
    client: &RefreshClient,
    request_id: Uuid,
    digest: [u8; 32],
    media: MediaDomain,
    client_selection: ClientSelection,
    priority: CommandPriority,
    skip_active: bool,
    scope: Option<crate::wanted::TvScope>,
    select: F,
) -> Result<WantedAdmission>
where
    F: AsyncFnOnce(&Connection, i64) -> Result<crate::wanted::Captured>,
{
    let (selection_kind, client_id, client_revision) = match client_selection {
        ClientSelection::Default {} => (rss::SelectionKind::Default, None, None),
        ClientSelection::Explicit {
            provider_id,
            provider_revision,
        } => {
            if !(1..=MAX_REVISION).contains(&provider_revision) {
                return Err(bad());
            }
            (
                rss::SelectionKind::Explicit,
                Some(provider_id),
                Some(provider_revision),
            )
        }
    };
    let mode = SearchMode::Automatic;
    let c = connection(db).await?;
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await?;
    let outcome = async {
        let timestamp = now()?;
        if let Some(replay) = wanted_receipt(&tx, request_id, &digest, media, timestamp).await? {
            return Ok(replay);
        }
        sweep_wanted_receipts(&tx, timestamp, WANTED_RECEIPT_SWEEP).await?;
        tx.execute(
            "DELETE FROM wanted_search_receipts WHERE request_id=? AND expires_at<=?",
            params![request_id.to_string(), timestamp],
        )
        .await?;
        let crate::wanted::Captured {
            mut ids,
            held,
            total: list_total,
        } = select(&*tx, timestamp).await?;
        let mut seen = std::collections::BTreeSet::new();
        ids.retain(|id| seen.insert(*id));
        if ids.len() > MAX_WANTED_TARGETS {
            return Err(Error(
                StatusCode::PAYLOAD_TOO_LARGE,
                "wanted_search_target_limit",
            ));
        }
        if ids.iter().any(|id| !(1..=MAX_REVISION).contains(id)) {
            return Err(bad());
        }
        let matched = ids.len();
        if skip_active {
            let column = match media {
                MediaDomain::Tv => "requested_episode_id",
                MediaDomain::Movies => "requested_movie_id",
            };
            let mut rows = tx
                .query(
                    &format!("SELECT DISTINCT {column} FROM search_commands WHERE media_type=? AND status IN ('queued','running','retry_wait') AND {column} IS NOT NULL LIMIT ?"),
                    params![domain(media), MAX_COMMANDS + 1],
                )
                .await?;
            let mut active = std::collections::BTreeSet::new();
            while let Some(row) = rows.next().await? {
                active.insert(row.get::<i64>(0)?);
            }
            ids.retain(|id| !active.contains(id));
        }
        let skipped = matched - ids.len();
        let free = (MAX_COMMANDS - command_capacity(&tx).await?).max(0) as usize;
        if ids.len() > free {
            if list_total.is_none() || free == 0 {
                return Err(Error(StatusCode::TOO_MANY_REQUESTS, "command_history_full"));
            }
            ids.truncate(free);
        }
        let matched = skipped + ids.len();
        let deferred = list_total.unwrap_or(matched as u32) - matched as u32;
        let live = tx
            .query(
                "SELECT count(*),coalesce(sum(admitted),0) FROM wanted_search_receipts WHERE expires_at>?",
                [timestamp],
            )
            .await?
            .next()
            .await?
            .ok_or_else(bad)?;
        if live.get::<i64>(0)? >= WANTED_RECEIPT_MAX
            || live.get::<i64>(1)? + ids.len() as i64 > WANTED_RECEIPT_MAX_TARGETS
        {
            return Err(Error(
                StatusCode::TOO_MANY_REQUESTS,
                "wanted_receipt_capacity",
            ));
        }
        let mut children = Vec::with_capacity(ids.len());
        for (ordinal, id) in ids.iter().enumerate() {
            let target = match media {
                MediaDomain::Tv => MediaTarget::Episode(*id),
                MediaDomain::Movies => MediaTarget::Movie(*id),
            };
            let sources = multi::usable_for_target(
                &tx,
                client,
                mode,
                &target,
                selection_kind,
                client_id,
                client_revision,
                timestamp,
            )
            .await?;
            let captured = identity(&tx, &target).await?;
            let ordinal = u16::try_from(ordinal).map_err(|_| bad())?;
            let command_id = ordered_child_id(request_id, &digest, media, *id, ordinal);
            insert(
                &tx,
                command_id,
                mode,
                &target,
                &captured,
                sources[0],
                priority,
                timestamp,
                None,
            )
            .await?;
            multi::insert_command_indexers(&tx, command_id, &sources).await?;
            if let Some(scope) = scope {
                tx.execute(
                    "INSERT INTO wanted_tv_scopes(command_id,series_id,season,kind) VALUES(?,?,?,?)",
                    params![
                        command_id.to_string(),
                        scope.series_id,
                        scope.season,
                        match scope.kind {
                            crate::wanted::WantedKind::Missing => "missing",
                            crate::wanted::WantedKind::Cutoff => "cutoff",
                        }
                    ],
                )
                .await?;
            }
            children.push(WantedChild { target, command_id });
        }
        tx.execute(
            "INSERT INTO wanted_search_receipts(request_id,media_type,digest,matched,skipped_active,admitted,created_at,expires_at,deferred,skipped_held)VALUES(?,?,?,?,?,?,?,?,?,?)",
            params![
                request_id.to_string(),
                domain(media),
                digest.to_vec(),
                matched as i64,
                (matched - ids.len()) as i64,
                ids.len() as i64,
                timestamp,
                timestamp + WANTED_RECEIPT_SECONDS,
                i64::from(deferred),
                i64::from(held)
            ],
        )
        .await?;
        for child in &children {
            tx.execute(
                "INSERT INTO wanted_search_receipt_targets(request_id,target_id,command_id)VALUES(?,?,?)",
                params![
                    request_id.to_string(),
                    target_id(&child.target),
                    child.command_id.to_string()
                ],
            )
            .await?;
        }
        Ok(WantedAdmission {
            replayed: false,
            matched: Some(matched as u32),
            skipped_active: Some(skipped as u32),
            skipped_held: Some(held),
            deferred,
            children,
        })
    }
    .await;
    finish(tx, outcome).await
}

#[cfg(test)]
mod wanted_child_tests {
    use super::*;
    #[test]
    fn ordered_children_sort_by_ordinal_and_bind_body_target_and_ordinal() {
        let request = Uuid::new_v4();
        let (low, high) = child_range(request, true);
        let ids: Vec<Uuid> = [(900, 0), (3, 1), (7, 15), (1, 16), (2, 1023)]
            .into_iter()
            .map(|(target, ordinal)| {
                ordered_child_id(request, &[1; 32], MediaDomain::Tv, target, ordinal)
            })
            .collect();
        let text: Vec<String> = ids.iter().map(Uuid::to_string).collect();
        let mut sorted = text.clone();
        sorted.sort();
        assert_eq!(sorted, text, "string order is admission order");
        for (id, ordinal) in ids.iter().zip([0, 1, 15, 16, 1023]) {
            assert_eq!(child_ordinal(*id), ordinal);
            let s = id.to_string();
            assert!(low.as_str() <= s.as_str() && s.as_str() <= high.as_str());
            assert_eq!(&s[14..15], "8");
            assert!(
                matches!(&s[19..20], "8" | "9" | "a" | "b"),
                "RFC variant kept"
            );
        }
        assert_ne!(
            ordered_child_id(request, &[1; 32], MediaDomain::Tv, 3, 1),
            ordered_child_id(request, &[2; 32], MediaDomain::Tv, 3, 1)
        );
        assert_ne!(
            ordered_child_id(request, &[1; 32], MediaDomain::Tv, 3, 1),
            ordered_child_id(request, &[1; 32], MediaDomain::Movies, 3, 1)
        );
        let (legacy_low, _) = child_range(request, false);
        assert_ne!(
            &legacy_low[..18],
            &low[..18],
            "v1 and v2 ranges never overlap"
        );
    }
    #[test]
    fn children_share_a_request_prefix_and_bind_body_and_target() {
        let request = Uuid::new_v4();
        let (low, high) = child_range(request, false);
        let a = child_id(request, &[1; 32], MediaDomain::Tv, 7).to_string();
        let b = child_id(request, &[1; 32], MediaDomain::Tv, 8).to_string();
        let c = child_id(request, &[2; 32], MediaDomain::Tv, 7).to_string();
        let movie = child_id(request, &[1; 32], MediaDomain::Movies, 7).to_string();
        for id in [&a, &b, &c, &movie] {
            assert!(
                low.as_str() <= id.as_str() && id.as_str() <= high.as_str(),
                "{id}"
            );
            assert_eq!(
                &id[14..15],
                "8",
                "version 8 never collides with client v4 ids"
            );
        }
        assert_ne!(a, b);
        assert_ne!(a, c);
        assert_ne!(a, movie);
        assert_eq!(
            a,
            child_id(request, &[1; 32], MediaDomain::Tv, 7).to_string()
        );
        let other = child_id(Uuid::new_v4(), &[1; 32], MediaDomain::Tv, 7).to_string();
        assert_ne!(&a[..18], &other[..18]);
    }
}

async fn detail(
    State(s): State<Context>,
    Path(id): Path<String>,
    q: std::result::Result<Query<Empty>, QueryRejection>,
) -> Result<Json<SearchCommand>> {
    q.map_err(|_| bad())?;
    bounded(read(&*connection(&s.db).await?, uuid(id)?).await?)
}
async fn list(
    State(s): State<Context>,
    q: std::result::Result<Query<SearchCommandQuery>, QueryRejection>,
) -> Result<Json<ApiPage<SearchCommand>>> {
    let q = q.map_err(|_| bad())?.0;
    if q.limit == 0
        || q.limit > 100
        || q.offset > 10000
        || q.target_id.is_some() != q.target_type.is_some()
        || q.target_id
            .is_some_and(|id| !(1..=MAX_REVISION).contains(&id))
        || q.target_type
            .as_deref()
            .is_some_and(|t| !matches!(t, "episode" | "movie"))
    {
        return Err(bad());
    }
    let c = connection(&s.db).await?;
    let tx = c
        .transaction_with_behavior(TransactionBehavior::ReadOnly)
        .await?;
    let outcome=async{let status=q.status.map(CommandStatus::text);let filter="(? IS NULL OR c.status=?) AND (? IS NULL OR (?='episode' AND c.requested_episode_id=?) OR (?='movie' AND c.requested_movie_id=?))";let params=||params![status,status,q.target_type.clone(),q.target_type.clone(),q.target_id,q.target_type.clone(),q.target_id];
 let total=tx.query(&format!("SELECT count(*) FROM search_commands c WHERE {filter}"),params()).await?.next().await?.ok_or_else(bad)?.get::<i64>(0)?;
 let mut rows=tx.query(&format!("SELECT {COLUMNS} FROM search_commands c WHERE {filter} ORDER BY created_at DESC,id DESC LIMIT ? OFFSET ?"),params![status,status,q.target_type.clone(),q.target_type.clone(),q.target_id,q.target_type.clone(),q.target_id,i64::from(q.limit),i64::from(q.offset)]).await?;let mut items=Vec::new();while let Some(row)=rows.next().await?{items.push(command_row(row)?)}bounded(ApiPage{items,total,limit:q.limit,offset:q.offset})}.await;
    finish(tx, outcome).await
}
async fn cancel(
    State(s): State<Context>,
    Path(id): Path<String>,
    q: std::result::Result<Query<Empty>, QueryRejection>,
) -> Result<Json<SearchCommand>> {
    q.map_err(|_| bad())?;
    let id = uuid(id)?;
    let c = connection(&s.db).await?;
    let tx = s.db.begin_write(&c).await?;
    let outcome=async{let command=read(&tx,id).await?;if !matches!(command.status,CommandStatus::Queued|CommandStatus::Running|CommandStatus::RetryWait){return Err(conflict())}tx.execute("UPDATE search_commands SET status='cancelled',completed_at=?,error_code=NULL WHERE id=?",params![now()?,id.to_string()]).await?;tx.execute("DELETE FROM search_fetch_pages WHERE command_id=?",[id.to_string()]).await?;bounded(read(&tx,id).await?)}.await;
    finish(tx, outcome).await
}
async fn delete(
    State(s): State<Context>,
    Path(id): Path<String>,
    q: std::result::Result<Query<Empty>, QueryRejection>,
) -> Result<StatusCode> {
    q.map_err(|_| bad())?;
    let id = uuid(id)?;
    let c = connection(&s.db).await?;
    let tx = s.db.begin_write(&c).await?;
    let outcome = async {
        let command = read(&tx, id).await?;
        if matches!(
            command.status,
            CommandStatus::Queued | CommandStatus::Running | CommandStatus::RetryWait
        ) || command.selected_candidate_id.is_some()
        {
            return Err(conflict());
        }
        tx.execute(
            "DELETE FROM search_results WHERE command_id=?",
            [id.to_string()],
        )
        .await?;
        tx.execute("DELETE FROM search_commands WHERE id=?", [id.to_string()])
            .await?;
        Ok(StatusCode::NO_CONTENT)
    }
    .await;
    finish(tx, outcome).await
}
fn result_row(r: libsql::Row) -> Result<SearchResult> {
    Ok(SearchResult {
        id: uuid(r.get(0)?)?,
        command_id: uuid(r.get(1)?)?,
        indexer_id: r.get::<Option<String>>(6)?.map(uuid).transpose()?,
        indexer_name: r.get(7)?,
        protocol: r.get(8)?,
        metadata: serde_json::from_str(&r.get::<String>(2)?).map_err(|_| bad())?,
        decision: serde_json::from_str(&r.get::<String>(3)?).map_err(|_| bad())?,
        expires_at: r.get(4)?,
        selected_candidate_id: r.get::<Option<String>>(5)?.map(uuid).transpose()?,
    })
}
pub(crate) async fn results(
    State(s): State<Context>,
    Path(id): Path<String>,
    q: std::result::Result<Query<CommandQuery>, QueryRejection>,
) -> Result<Json<ApiPage<SearchResult>>> {
    let id = uuid(id)?;
    let q = q.map_err(|_| bad())?.0;
    if q.limit == 0
        || q.limit > 100
        || q.offset > 10000
        || q.media_type.is_some()
        || q.status.is_some()
    {
        return Err(bad());
    }
    let c = connection(&s.db).await?;
    let tx = c
        .transaction_with_behavior(TransactionBehavior::ReadOnly)
        .await?;
    let outcome = async {
        read(&tx, id).await?;
        let total = tx
            .query(
                "SELECT count(*) FROM search_results WHERE command_id=?",
                [id.to_string()],
            )
            .await?
            .next()
            .await?
            .ok_or_else(bad)?
            .get::<i64>(0)?;
        let mut rows = tx
            .query(
                "SELECT r.id,r.command_id,r.metadata_json,r.decision_json,r.expires_at,r.selected_candidate_id,
                    coalesce(srs.indexer_id,c.indexer_id),
                    (SELECT name FROM providers WHERE id=coalesce(srs.indexer_id,c.indexer_id)),
                    (SELECT i.protocol FROM providers p JOIN provider_implementations i ON i.implementation=p.implementation WHERE p.id=coalesce(srs.indexer_id,c.indexer_id))
                 FROM search_results r
                 JOIN search_commands c ON c.id=r.command_id
                 LEFT JOIN search_result_sources srs ON srs.result_id=r.id
                 WHERE r.command_id=? ORDER BY r.ordinal,r.id LIMIT ? OFFSET ?",
                params![id.to_string(), i64::from(q.limit), i64::from(q.offset)],
            )
            .await?;
        let mut items = Vec::new();
        while let Some(r) = rows.next().await? {
            items.push(result_row(r)?);
        }
        bounded(ApiPage {
            items,
            total,
            limit: q.limit,
            offset: q.offset,
        })
    }
    .await;
    finish(tx, outcome).await
}
async fn grab(
    State(s): State<Context>,
    Path(id): Path<String>,
    q: std::result::Result<Query<Empty>, QueryRejection>,
    body: std::result::Result<Json<InteractiveGrabOverride>, JsonRejection>,
) -> Result<(StatusCode, Json<rss::RssCandidate>)> {
    q.map_err(|_| bad())?;
    let input = body.map_err(|_| bad())?.0;
    let should_override = input.should_override == Some(true);
    let override_spec = (!input.is_empty()).then_some(input);
    grab_with_options(s, uuid(id)?, None, override_spec, should_override, None).await
}

#[derive(Serialize, Deserialize)]
pub(crate) struct MovieMatch {
    pub movie_id: i64,
    pub quality_id: i64,
    pub quality_name: String,
    pub revision: Option<crate::media_files::FileRevision>,
    pub languages: Vec<i32>,
}

fn manual_policy_reason(reason: &str) -> bool {
    matches!(
        reason,
        "release_required_term_missing"
            | "release_ignored_term"
            | "quality_not_allowed"
            | "language_not_wanted"
            | "custom_format_minimum_score"
            | "cutoff_met"
            | "size_outside_profile"
            | "not_enough_seeders"
            | "required_indexer_flags"
            | "not_monitored"
            | "movie_unavailable"
            | "nuked_release"
            | "quality_unknown"
            | "original_language_unknown"
            | "quality_policy_unconfigured"
            | "quality_profile_unconfigured"
            | "upgrades_disabled"
            | "not_quality_upgrade"
            | "not_revision_upgrade"
            | "custom_format_not_upgrade"
            | "custom_format_upgrade_increment"
            | "revision_unknown"
            | "revision_upgrade_disabled"
            | "revision_age_unknown"
            | "revision_too_old"
            | "repack_upgrade_disabled"
            | "repack_group_mismatch"
            | "already_imported"
            | "grabbed_recently"
            | "episode_file_contains_more_episodes"
            | "full_season_release"
    )
}

// Only editorial rejections can be waived. Never waive transport, ownership,
// blocklist, provider scope, or identity failures on an ordinary manual pick.
pub(crate) fn manual_movie_allowed(d: &ReleaseDecision, rematch: bool) -> bool {
    (rematch || d.target.is_some())
        && d.reasons.iter().all(|reason| match reason.as_str() {
            "requested_target_mismatch" | "no_library_match" | "ambiguous_library_match" => rematch,
            "quality_policy_unconfigured"
            | "quality_profile_unconfigured"
            | "upgrades_disabled"
            | "not_quality_upgrade"
            | "not_revision_upgrade"
            | "custom_format_not_upgrade"
            | "custom_format_upgrade_increment"
            | "revision_unknown"
            | "revision_upgrade_disabled"
            | "revision_age_unknown"
            | "revision_too_old"
            | "repack_upgrade_disabled"
            | "repack_group_mismatch" => true,
            "blocklisted_release" => rematch,
            other => manual_policy_reason(other),
        })
}

pub(super) async fn apply_movie_grab(
    c: &Connection,
    result_id: Uuid,
    release: &indexer::Release,
    decision: &mut ReleaseDecision,
) -> Result<Option<MovieMatch>> {
    let Some(row) = c.query("SELECT g.captured_target_json,g.match_json,o.decision_json,coalesce(src.indexer_id,s.indexer_id) FROM search_movie_grabs g JOIN search_results o ON o.id=g.result_id JOIN search_commands s ON s.id=o.command_id LEFT JOIN search_result_sources src ON src.result_id=o.id WHERE g.result_id=?", [result_id.to_string()]).await?.next().await? else {
        return Ok(None);
    };
    let replacement: Option<MovieMatch> = row
        .get::<Option<String>>(1)?
        .map(|s| serde_json::from_str(&s).map_err(|_| bad()))
        .transpose()?;
    let listed: ReleaseDecision =
        serde_json::from_str(&row.get::<String>(2)?).map_err(|_| bad())?;
    if !manual_movie_allowed(decision, replacement.is_some())
        || decision.reasons.iter().any(|r| !listed.reasons.contains(r))
    {
        if decision.disposition != Disposition::Reject {
            decision.deny("release_rejected");
        }
        return Ok(None);
    }
    if let Some(m) = &replacement {
        if !crate::providers::indexer_matches_owner(c, uuid(row.get(3)?)?, MediaDomain::Movies, m.movie_id).await?
            || c.query("SELECT 1 FROM movies m JOIN movie_metadata d ON d.id=m.metadata_id WHERE m.id=? AND d.status IS NOT 'deleted'", [m.movie_id]).await?.next().await?.is_none() {
            decision.deny("target_changed");
            return Ok(None);
        }
        let mut parsed = match decision.parsed.take() {
            Some(parsed) => parsed,
            None => {
                crate::search::parser::parse(release.metadata.title.as_deref().unwrap_or(""), false)
                    .map_err(|_| rejected(false))?
            }
        };
        decision.upgrades.clear();
        decision.quality_id = Some(m.quality_id);
        parsed.quality_name = Some(m.quality_name.clone());
        parsed.revision.clone_from(&m.revision);
        parsed.revision_marker = m.revision.is_some();
        decision.parsed = Some(parsed);
        decision.target = Some(crate::search::ReleaseTarget::Movies {
            movie_id: m.movie_id,
        });
    }
    let target = decision.target.as_ref().ok_or_else(bad)?;
    if push_identity(c, target).await? != row.get::<String>(0)? {
        decision.deny("target_changed");
        return Ok(None);
    }
    decision.disposition = Disposition::Accept;
    decision.reasons.clear();
    decision.not_before = None;
    if replacement.is_some() {
        crate::search::check_space(c, release.metadata.size_bytes, decision)
            .await
            .map_err(|e| decision_error(e, "invalid_release"))?;
    }
    Ok(replacement)
}

pub(crate) async fn grab_with_client(
    s: Context,
    id: Uuid,
    selection: Option<ClientSelection>,
    override_spec: Option<InteractiveGrabOverride>,
    should_override: bool,
    replacement: Option<MovieMatch>,
) -> Result<(StatusCode, Json<rss::RssCandidate>)> {
    grab_with_options(
        s,
        id,
        selection,
        override_spec,
        should_override,
        replacement,
    )
    .await
}

async fn grab_with_options(
    s: Context,
    id: Uuid,
    selection: Option<ClientSelection>,
    override_spec: Option<InteractiveGrabOverride>,
    should_override: bool,
    replacement: Option<MovieMatch>,
) -> Result<(StatusCode, Json<rss::RssCandidate>)> {
    let normalized_override = match &override_spec {
        Some(spec) => multi::canonical_override(spec)?,
        None => None,
    };
    let c = connection(&s.db).await?;
    let mut operation = crate::search::operation_evidence(&s.db)
        .map_err(|e| Error(StatusCode::SERVICE_UNAVAILABLE, e.0))?;
    if let Some(row) = c
        .query(
            "SELECT command_id,private_payload FROM search_results WHERE id=? AND selected_candidate_id IS NULL",
            [id.to_string()],
        )
        .await?
        .next()
        .await?
    {
        if let Some(payload) = row.get::<Option<Vec<u8>>>(1)? {
            let command = read(&c, uuid(row.get::<String>(0)?)?).await?;
            let result_src = multi::result_source(&c, &command, id).await?;
            if let Some((spec, _)) = &normalized_override {
                multi::validate_grab_override(&c, command.source.media_type, spec).await?;
            }
            let mut bytes = s
                .client
                .open_release(&envelope_for_source(id, &command, result_src), &payload)
                .map_err(|e| Error(StatusCode::CONFLICT, e.code))?;
            let release = indexer::decode_private(&bytes);
            bytes.fill(0);
            let release = release.map_err(|_| Error(StatusCode::CONFLICT, "invalid_release"))?;
            if let Some((spec, _)) = &normalized_override {
                Box::pin(evaluate_with_override_for_source(
                    &c,
                    &command,
                    result_src,
                    &release,
                    spec,
                    &mut operation,
                ))
                .await?;
            } else {
                Box::pin(evaluate_for_source(
                    &c,
                    &command,
                    result_src,
                    &release,
                    &mut operation,
                ))
                .await?;
            }
        }
    }
    // A competing grab can yield for filesystem evidence while holding the writer.
    // Wait cooperatively so it can finish on a single-threaded runtime.
    let tx = s.db.begin_write(&c).await?;
    let outcome = async {
        let command_id = tx
            .query(
                "SELECT command_id FROM search_results WHERE id=?",
                [id.to_string()],
            )
            .await?
            .next()
            .await?
            .ok_or(Error(StatusCode::NOT_FOUND, "search_result_not_found"))?
            .get::<String>(0)?;
        let command = read(&tx, uuid(command_id)?).await?;
        if command.mode != SearchMode::Interactive {
            return Err(conflict());
        }
        let result_src = multi::result_source(&tx, &command, id).await?;
        let mut source = result_src;
        if let Some(intent) = selection {
            if source.selection_kind != rss::SelectionKind::Default {
                return Err(conflict());
            }
            source = rss::RssTargetInput {
                media_type: source.media_type,
                indexer_id: source.indexer_id,
                indexer_revision: source.indexer_revision,
                client_selection: Some(intent),
                client_id: None,
                client_revision: None,
            }
            .normalize()?;
        }
        if selection.is_some() && let MediaTarget::Movie(original) = command.target {
            let requested = replacement.as_ref().map(|m| serde_json::to_string(m).map_err(|_| bad())).transpose()?;
            if command.selected_candidate_id.is_some() {
                let prior = tx.query("SELECT match_json FROM search_movie_grabs WHERE result_id=?", [id.to_string()]).await?.next().await?;
                if prior.map(|r| r.get::<Option<String>>(0)).transpose()?.flatten() != requested {
                    return Err(conflict());
                }
            } else {
                let captured = match &replacement {
                    Some(m) if m.movie_id != original => Some(identity(&tx, &MediaTarget::Movie(m.movie_id)).await?),
                    _ => None,
                };
                tx.execute("INSERT INTO search_movie_grabs(result_id,captured_target_json,match_json) SELECT ?,coalesce(?,captured_target_json),? FROM search_commands WHERE id=?", params![id.to_string(), captured, requested, command.id.to_string()]).await?;
            }
        }
        let candidate_id = Box::pin(select(
            &tx,
            &s.client,
            &command,
            result_src,
            source,
            id,
            normalized_override.as_ref(),
            should_override && replacement.is_none(),
            &mut operation,
        ))
        .await?;
        let candidate = rss::public_candidate(&tx, candidate_id).await?;
        // Replays may observe a later provider revision, but cannot change the selected client.
        if selection.is_some()
            && (candidate.source.selection_kind != source.selection_kind
                || source.selection_kind == rss::SelectionKind::Explicit
                    && candidate.source.client_id != source.client_id)
        {
            return Err(conflict());
        }
        bounded(candidate)
    }
    .await;
    Ok((StatusCode::ACCEPTED, finish(tx, outcome).await?))
}

/// Refuses a grab. A release that only another download stands in the way of says so.
fn rejected(only_held: bool) -> Error {
    Error(
        StatusCode::CONFLICT,
        if only_held {
            "target_conflict"
        } else {
            "release_rejected"
        },
    )
}
// A manual choice can waive policy, never identity, protocol or an active claim.
pub(super) fn overridable(decision: &ReleaseDecision) -> bool {
    decision.target.is_some()
        && !decision.reasons.is_empty()
        && decision
            .reasons
            .iter()
            .all(|reason| reason == "blocklisted_release" || manual_policy_reason(reason))
}

#[allow(clippy::too_many_arguments)]
async fn select(
    c: &Connection,
    client: &RefreshClient,
    command: &SearchCommand,
    result_src: rss::RssTarget,
    source: rss::RssTarget,
    id: Uuid,
    override_spec: Option<&(InteractiveGrabOverride, String)>,
    should_override: bool,
    operation: &mut crate::release_profile_terms::OperationEvidence,
) -> Result<Uuid> {
    let row = c
        .query(
            "SELECT selected_candidate_id,expires_at,private_payload,fingerprint,title,json_extract(decision_json,'$.reasons') IS '[\"target_conflict\"]' FROM search_results WHERE id=? AND command_id=?",
            params![id.to_string(), command.id.to_string()],
        )
        .await?
        .next()
        .await?
        .ok_or(Error(StatusCode::NOT_FOUND, "search_result_not_found"))?;
    // Receipt readback survives expiry and mutable provider/library policy changes.
    if let Some(existing) = row.get::<Option<String>>(0)? {
        let existing_id = uuid(existing)?;
        let stored_override: Option<String> = c
            .query(
                "SELECT override_json FROM rss_candidates WHERE id=?",
                [existing_id.to_string()],
            )
            .await?
            .next()
            .await?
            .and_then(|r| r.get::<Option<String>>(0).ok())
            .flatten();
        let stored_parsed = stored_override
            .as_deref()
            .map(|raw| serde_json::from_str::<InteractiveGrabOverride>(raw).map_err(|_| bad()))
            .transpose()?;
        let requested_parsed = override_spec.map(|(spec, _)| spec);
        if stored_parsed.as_ref() != requested_parsed {
            return Err(conflict());
        }
        return Ok(existing_id);
    }
    if row.get::<i64>(1)? <= now()? {
        return Err(Error(StatusCode::CONFLICT, "result_expired"));
    }
    let payload: Vec<u8> = row
        .get::<Option<Vec<u8>>>(2)?
        .ok_or(rejected(row.get(5)?))?;
    let fingerprint: String = row.get(3)?;
    let title: String = row.get(4)?;
    drop(row);
    let current = read(c, command.id).await?;
    if !current.fetch_complete
        || current.selected_candidate_id.is_some()
        || !matches!(
            (current.mode, current.status),
            (SearchMode::Automatic, CommandStatus::Running)
                | (SearchMode::Interactive, CommandStatus::Succeeded)
        )
    {
        return Err(conflict());
    }
    if !rss::valid_target(c, source, command.mode.operation()).await? {
        return Err(Error(StatusCode::CONFLICT, "provider_changed"));
    }
    if let Some((spec, _)) = override_spec {
        multi::validate_grab_override(c, source.media_type, spec).await?;
        if let Some(overridden) = &spec.target {
            let target_ref = match overridden {
                crate::search::ReleaseTarget::Tv { episode_ids, .. } => {
                    MediaTarget::Episode(episode_ids[0])
                }
                crate::search::ReleaseTarget::Movies { movie_id } => MediaTarget::Movie(*movie_id),
            };
            require_tags(c, source.indexer_id, &target_ref).await?;
        } else {
            check_identity_for_indexer(c, command, Some(source.indexer_id)).await?;
        }
    } else {
        check_identity_for_indexer(c, command, Some(source.indexer_id)).await?;
    }
    let mut bytes = client
        .open_release(&envelope_for_source(id, command, result_src), &payload)
        .map_err(|e| Error(StatusCode::CONFLICT, e.code))?;
    let release =
        indexer::decode_private(&bytes).map_err(|_| Error(StatusCode::CONFLICT, "invalid_release"));
    bytes.fill(0);
    let release = release?;
    let mut decision = if let Some((spec, _)) = override_spec {
        Box::pin(evaluate_with_override_for_source(
            c, command, source, &release, spec, operation,
        ))
        .await?
    } else {
        Box::pin(evaluate_for_source(c, command, source, &release, operation)).await?
    };
    if command.mode == SearchMode::Interactive && matches!(command.target, MediaTarget::Movie(_)) {
        if apply_movie_grab(c, id, &release, &mut decision)
            .await?
            .is_some()
        {
            crate::search::deny_held(c, &mut decision)
                .await
                .map_err(|e| decision_error(e, "invalid_release"))?;
        }
    }
    let overridden = should_override && overridable(&decision);
    if !overridden
        && !matches!(decision.disposition, Disposition::Accept)
        && !(decision.disposition == Disposition::Delay
            && decision_context(c, command.id).await? == SearchContext::Rss)
    {
        return Err(rejected(decision.reasons == ["target_conflict"]));
    }
    let candidate_id = Uuid::new_v4();
    let stable_digest = rss::digest(
        release
            .guid
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or(&release.download_url)
            .as_bytes(),
    );
    let mut bytes = indexer::encode_private(release)
        .map_err(|_| Error(StatusCode::CONFLICT, "invalid_release"))?;
    let sealed = client.seal_release(&rss::payload_context(candidate_id, source), &bytes);
    bytes.fill(0);
    let sealed = sealed.map_err(|e| Error(StatusCode::CONFLICT, e.code))?;
    let (series, movie, episodes) = match decision.target.ok_or_else(bad)? {
        crate::search::ReleaseTarget::Tv {
            series_id,
            episode_ids,
        } => (Some(series_id), None, episode_ids),
        crate::search::ReleaseTarget::Movies { movie_id } => (None, Some(movie_id), Vec::new()),
    };
    let override_json = override_spec.map(|(_, json)| json.as_str());
    let timestamp = now()?;
    expire_payloads(c).await?;
    rss::check_dispatch_capacity(c, sealed.len() as i64 - payload.len() as i64).await?;
    let reasons = if overridden {
        serde_json::to_string(&decision.reasons).map_err(|_| bad())?
    } else {
        "[]".into()
    };
    c.execute(
        "INSERT INTO rss_candidates(id,command_id,search_result_id,media_type,indexer_id,indexer_revision,client_id,client_revision,fingerprint,title,private_payload,series_id,movie_id,status,decision_reasons_json,created_at,updated_at,selection_kind,override_json)VALUES(?,NULL,?,?,?,?,?,?,?,?,?,?,?,'pending',?,?,?,?,?)",
        params![
            candidate_id.to_string(),
            id.to_string(),
            domain(source.media_type),
            source.indexer_id.to_string(),
            source.indexer_revision,
            source.client_id.map(|v| v.to_string()),
            source.client_revision,
            fingerprint,
            title,
            sealed,
            series,
            movie,
            reasons,
            timestamp,
            timestamp,
            source.selection_kind.text(),
            override_json
        ],
    )
    .await?;
    c.execute(
        "INSERT INTO search_release_identities(candidate_id,digest) VALUES(?,?)",
        params![candidate_id.to_string(), stable_digest],
    )
    .await?;
    for episode in episodes {
        c.execute(
            "INSERT INTO rss_candidate_episodes(candidate_id,series_id,episode_id)VALUES(?,?,?)",
            params![candidate_id.to_string(), series, episode],
        )
        .await?;
    }
    Ok(candidate_id)
}
pub(super) async fn claim(c: &Connection, id: Uuid, timestamp: i64) -> Result<SearchCommand> {
    c.execute("UPDATE search_commands SET status='running',attempts=attempts+1,started_at=?,error_code=NULL WHERE id=? AND status IN ('queued','retry_wait')",params![timestamp,id.to_string()]).await?;
    read(c, id).await
}
/// Release expired ciphertext before reservation even if the terminal-row sweep has
/// not caught up. Never change a selected result or delete its provenance.
pub(super) async fn expire_payloads(c: &Connection) -> Result<()> {
    c.execute("UPDATE search_results SET private_payload=NULL WHERE selected_candidate_id IS NULL AND private_payload IS NOT NULL AND expires_at<=unixepoch()", ()).await?;
    Ok(())
}

pub(super) async fn expire_offers(
    c: &Connection,
    at: i64,
    media: Option<&str>,
    limit: i64,
) -> Result<u64> {
    Ok(c.execute(
        "DELETE FROM search_results WHERE id IN (
        SELECT r.id FROM search_results r JOIN search_commands s ON s.id=r.command_id
        WHERE r.selected_candidate_id IS NULL AND r.expires_at<=min(?1,unixepoch())
          AND (?2 IS NULL OR s.media_type=?2) AND s.status IN ('succeeded','failed','cancelled')
        ORDER BY r.expires_at,r.id LIMIT ?3)",
        params![at, media, limit],
    )
    .await?)
}

pub(super) async fn recover(c: &Connection, timestamp: i64, code: &str) -> Result<()> {
    // Recovery also runs before every claim. Only startup and the cache job own expiry.
    if code == "interrupted" {
        expire_offers(c, timestamp, None, 1024).await?;
    }
    c.execute("UPDATE search_commands SET status=CASE WHEN attempts<3 THEN 'retry_wait' ELSE 'failed' END,next_attempt_at=?,completed_at=CASE WHEN attempts<3 THEN NULL ELSE ? END,error_code=? WHERE status='running'",params![timestamp,timestamp,code]).await?;
    Ok(())
}
pub const MAX_CONCURRENT_INDEXERS: usize = 4;

struct FetchedRelease {
    source: rss::RssTarget,
    encoded: Vec<u8>,
}

struct SourceFetch {
    releases: Vec<FetchedRelease>,
    ok: bool,
    error: Option<Error>,
}

struct PersistedCursor {
    query_index: u32,
    offset: u32,
    pages_fetched: u32,
    done: bool,
}

fn fetch_page_envelope(
    command_id: Uuid,
    source: rss::RssTarget,
    query_phase: u8,
    page_ordinal: u32,
    item_ordinal: u32,
) -> String {
    format!(
        "search-fetch-page/{}/{}/{}/{}/{}/{}/{}",
        command_id,
        source.indexer_id,
        source.indexer_revision,
        domain(source.media_type),
        query_phase,
        page_ordinal,
        item_ordinal
    )
}

async fn load_fetch_state(
    c: &Connection,
    client: &RefreshClient,
    command_id: Uuid,
    src: rss::RssTarget,
    query_phase: u8,
    releases: &mut Vec<FetchedRelease>,
    bytes_total: &mut usize,
) -> Result<PersistedCursor> {
    let cursor = if let Some(row) = c
        .query(
            "SELECT cursor_query_index,cursor_offset,pages_fetched,cursor_done
             FROM search_fetch_cursors
             WHERE command_id=?1 AND indexer_id=?2 AND query_phase=?3",
            params![
                command_id.to_string(),
                src.indexer_id.to_string(),
                i64::from(query_phase)
            ],
        )
        .await?
        .next()
        .await?
    {
        PersistedCursor {
            query_index: u32::try_from(row.get::<i64>(0)?).map_err(|_| bad())?,
            offset: u32::try_from(row.get::<i64>(1)?).map_err(|_| bad())?,
            pages_fetched: u32::try_from(row.get::<i64>(2)?).map_err(|_| bad())?,
            done: row.get::<i64>(3)? == 1,
        }
    } else if query_phase == 0
        && let Some(row) = c
            .query(
                "SELECT cursor_query_index,cursor_offset,cursor_done
                 FROM search_command_indexers
                 WHERE command_id=?1 AND indexer_id=?2",
                params![command_id.to_string(), src.indexer_id.to_string()],
            )
            .await?
            .next()
            .await?
    {
        let query_index = u32::try_from(row.get::<i64>(0)?).map_err(|_| bad())?;
        let offset = u32::try_from(row.get::<i64>(1)?).map_err(|_| bad())?;
        let done = row.get::<i64>(2)? == 1;
        PersistedCursor {
            query_index,
            offset,
            pages_fetched: u32::from(query_index > 0 || offset > 0 || done),
            done,
        }
    } else {
        PersistedCursor {
            query_index: 0,
            offset: 0,
            pages_fetched: 0,
            done: false,
        }
    };
    let mut rows = c
        .query(
            "SELECT page_ordinal,item_ordinal,sealed_payload
             FROM search_fetch_pages
             WHERE command_id=?1 AND indexer_id=?2 AND query_phase=?3
             ORDER BY page_ordinal,item_ordinal",
            params![
                command_id.to_string(),
                src.indexer_id.to_string(),
                i64::from(query_phase)
            ],
        )
        .await?;
    while let Some(row) = rows.next().await? {
        let page_ordinal = u32::try_from(row.get::<i64>(0)?).map_err(|_| bad())?;
        let item_ordinal = u32::try_from(row.get::<i64>(1)?).map_err(|_| bad())?;
        let sealed: Vec<u8> = row.get(2)?;
        let encoded = client
            .open_release(
                &fetch_page_envelope(command_id, src, query_phase, page_ordinal, item_ordinal),
                &sealed,
            )
            .map_err(|e| Error(StatusCode::SERVICE_UNAVAILABLE, e.code))?;
        if releases.len() >= 1000 {
            return Err(Error(StatusCode::BAD_GATEWAY, "search_limit"));
        }
        *bytes_total += encoded.len();
        if *bytes_total > 4 * 1024 * 1024 {
            return Err(Error(StatusCode::PAYLOAD_TOO_LARGE, "search_limit"));
        }
        releases.push(FetchedRelease {
            source: src,
            encoded,
        });
    }
    Ok(cursor)
}

#[allow(clippy::too_many_arguments)]
async fn persist_fetch_page(
    db: &Database,
    c: &Connection,
    client: &RefreshClient,
    command_id: Uuid,
    src: rss::RssTarget,
    query_phase: u8,
    page_ordinal: u32,
    page_items: &[Vec<u8>],
    next_query_index: u32,
    next_offset: u32,
    done: bool,
) -> Result<()> {
    let mut sealed_items = Vec::with_capacity(page_items.len());
    for (item_ordinal, encoded) in page_items.iter().enumerate() {
        let sealed = client
            .seal_release(
                &fetch_page_envelope(
                    command_id,
                    src,
                    query_phase,
                    page_ordinal,
                    item_ordinal as u32,
                ),
                encoded,
            )
            .map_err(|e| Error(StatusCode::SERVICE_UNAVAILABLE, e.code))?;
        sealed_items.push((item_ordinal as i64, sealed));
    }
    let tx = db.begin_write(c).await?;
    let outcome = async {
        let running = tx
            .query(
                "SELECT 1 FROM search_commands WHERE id=? AND status='running'",
                [command_id.to_string()],
            )
            .await?
            .next()
            .await?
            .is_some();
        if !running {
            return Ok(());
        }
        for (item_ordinal, sealed) in sealed_items {
            tx.execute(
                "INSERT OR REPLACE INTO search_fetch_pages(
                    command_id,indexer_id,indexer_revision,query_phase,page_ordinal,item_ordinal,sealed_payload
                 ) VALUES(?1,?2,?3,?4,?5,?6,?7)",
                params![
                    command_id.to_string(),
                    src.indexer_id.to_string(),
                    src.indexer_revision,
                    i64::from(query_phase),
                    i64::from(page_ordinal),
                    item_ordinal,
                    sealed
                ],
            )
            .await?;
        }
        tx.execute(
            "INSERT INTO search_fetch_cursors(
                command_id,indexer_id,query_phase,cursor_query_index,cursor_offset,pages_fetched,cursor_done
             ) VALUES(?1,?2,?3,?4,?5,?6,?7)
             ON CONFLICT(command_id,indexer_id,query_phase) DO UPDATE SET
                cursor_query_index=excluded.cursor_query_index,
                cursor_offset=excluded.cursor_offset,
                pages_fetched=excluded.pages_fetched,
                cursor_done=excluded.cursor_done",
            params![
                command_id.to_string(),
                src.indexer_id.to_string(),
                i64::from(query_phase),
                i64::from(next_query_index),
                i64::from(next_offset),
                i64::from(page_ordinal + 1),
                i64::from(done)
            ],
        )
        .await?;
        if query_phase == 0 {
            tx.execute(
                "UPDATE search_command_indexers
                 SET cursor_query_index=?3,cursor_offset=?4,cursor_done=?5
                 WHERE command_id=?1 AND indexer_id=?2",
                params![
                    command_id.to_string(),
                    src.indexer_id.to_string(),
                    i64::from(next_query_index),
                    i64::from(next_offset),
                    i64::from(done)
                ],
            )
            .await?;
        }
        Ok(())
    }
    .await;
    finish(tx, outcome).await
}

async fn primary_cursor_done(c: &Connection, command_id: Uuid, indexer_id: Uuid) -> Result<bool> {
    if let Some(row) = c
        .query(
            "SELECT cursor_done FROM search_fetch_cursors
             WHERE command_id=?1 AND indexer_id=?2 AND query_phase=0",
            params![command_id.to_string(), indexer_id.to_string()],
        )
        .await?
        .next()
        .await?
    {
        return Ok(row.get::<i64>(0)? == 1);
    }
    if let Some(row) = c
        .query(
            "SELECT cursor_done FROM search_command_indexers
             WHERE command_id=?1 AND indexer_id=?2",
            params![command_id.to_string(), indexer_id.to_string()],
        )
        .await?
        .next()
        .await?
    {
        return Ok(row.get::<i64>(0)? == 1);
    }
    Ok(false)
}

#[allow(clippy::too_many_arguments)]
async fn fetch_request_pages(
    db: &Database,
    c: &Connection,
    client: &RefreshClient,
    command: &SearchCommand,
    src: rss::RssTarget,
    season_pack: bool,
    query_phase: u8,
    issued: &std::sync::atomic::AtomicBool,
    progress: &worker::FetchProgress,
    releases: &mut Vec<FetchedRelease>,
    bytes_total: &mut usize,
) -> Result<()> {
    let cursor = load_fetch_state(
        c,
        client,
        command.id,
        src,
        query_phase,
        releases,
        bytes_total,
    )
    .await?;
    if cursor.pages_fetched > 0 || cursor.done {
        issued.store(true, std::sync::atomic::Ordering::SeqCst);
    }
    if cursor.done {
        return Ok(());
    }
    let mut query_index = cursor.query_index;
    let mut offset = cursor.offset;
    for page_number in cursor.pages_fetched..worker::MAX_FETCH_PAGES {
        let mut request = if season_pack {
            let MediaTarget::Episode(ep_id) = command.target else {
                return Ok(());
            };
            let Some((req, _)) =
                crate::search::season_target_request(c, ep_id, offset, query_index, 100)
                    .await
                    .map_err(|e| decision_error(e, "invalid_search_target"))?
            else {
                if command.season.is_some() {
                    return Err(Error(StatusCode::CONFLICT, "target_changed"));
                }
                return Ok(());
            };
            req
        } else {
            crate::search::target_request(c, &command.target, offset, query_index, 100)
                .await
                .map_err(|e| decision_error(e, "invalid_search_target"))?
                .0
        };
        // Reserve one query for the primary title. Optional aliases must not
        // force the command to discard ten otherwise complete pages.
        match &mut request {
            crate::providers::indexer::IndexerSearch::Movie { aliases, .. }
            | crate::providers::indexer::IndexerSearch::Tv { aliases, .. } => {
                aliases.truncate(worker::MAX_FETCH_PAGES as usize - 1);
            }
            crate::providers::indexer::IndexerSearch::Rss { .. } => {}
        }
        let page = match client
            .raw_search_observed(
                &src.indexer_id.to_string(),
                src.indexer_revision,
                command.mode.operation(),
                &request,
                issued,
            )
            .await
        {
            Ok(p) => p,
            Err(e) => {
                if let Some(seconds) = e.retry_after_seconds {
                    c.execute(
                        "UPDATE search_commands SET next_attempt_at=? WHERE id=? AND status='running'",
                        params![now()? + i64::from(seconds.clamp(1, 86400)), command.id.to_string()],
                    )
                    .await?;
                }
                return Err(Error(StatusCode::BAD_GATEWAY, e.code));
            }
        };
        if !page.warnings.is_empty() && !page.tolerates_item_warnings {
            return Err(Error(StatusCode::BAD_GATEWAY, "invalid_release"));
        }
        if releases.len() + page.items.len() > 1000 {
            return Err(Error(StatusCode::BAD_GATEWAY, "search_limit"));
        }
        let mut page_encoded = Vec::with_capacity(page.items.len());
        for release in page.items {
            let encoded = indexer::encode_private(release)
                .map_err(|_| Error(StatusCode::BAD_GATEWAY, "invalid_release"))?;
            *bytes_total += encoded.len();
            if *bytes_total > 4 * 1024 * 1024 {
                return Err(Error(StatusCode::PAYLOAD_TOO_LARGE, "search_limit"));
            }
            page_encoded.push(encoded);
        }
        let Some(next) = page.next_query else {
            persist_fetch_page(
                db,
                c,
                client,
                command.id,
                src,
                query_phase,
                page_number,
                &page_encoded,
                query_index,
                offset,
                true,
            )
            .await?;
            for encoded in page_encoded {
                releases.push(FetchedRelease {
                    source: src,
                    encoded,
                });
            }
            return Ok(());
        };
        if page_number + 1 == worker::MAX_FETCH_PAGES
            || next.query_index < query_index
            || (next.query_index == query_index && next.offset <= offset)
        {
            return Err(Error(StatusCode::BAD_GATEWAY, "search_limit"));
        }
        persist_fetch_page(
            db,
            c,
            client,
            command.id,
            src,
            query_phase,
            page_number,
            &page_encoded,
            next.query_index,
            next.offset,
            false,
        )
        .await?;
        for encoded in page_encoded {
            releases.push(FetchedRelease {
                source: src,
                encoded,
            });
        }
        if page.next_window_paced {
            progress.paced_window();
        }
        query_index = next.query_index;
        offset = next.offset;
    }
    Err(Error(StatusCode::BAD_GATEWAY, "search_limit"))
}

async fn fetch(
    db: &Database,
    client: &RefreshClient,
    command: &SearchCommand,
    issued: &std::sync::atomic::AtomicBool,
    progress: worker::FetchProgress,
) -> Result<Vec<FetchedRelease>> {
    let c = connection(db).await?;
    check_identity(&c, command).await?;
    let sources = multi::command_sources(&c, command).await?;
    let want_season_pack = multi::should_fetch_season_pack(&c, command).await?;
    let mut releases = Vec::new();
    let mut bytes_total = 0usize;
    if sources.len() <= 1 {
        let src = sources[0];
        if !rss::valid_target(&c, src, command.mode.operation()).await? {
            return Err(Error(StatusCode::CONFLICT, "provider_changed"));
        }
        if want_season_pack {
            // Best-effort season-pack fetch; if the indexer does not support season queries,
            // fall through to the single-episode query without aborting the command.
            let _ = Box::pin(fetch_request_pages(
                db,
                &c,
                client,
                command,
                src,
                true,
                1,
                issued,
                &progress,
                &mut releases,
                &mut bytes_total,
            ))
            .await;
        }
        Box::pin(fetch_request_pages(
            db,
            &c,
            client,
            command,
            src,
            command.season.is_some(),
            0,
            issued,
            &progress,
            &mut releases,
            &mut bytes_total,
        ))
        .await?;
        return Ok(releases);
    }

    let timestamp = now()?;
    let mut eligible = Vec::new();
    let mut any_valid = false;
    let mut backoff = false;
    let mut last_error: Option<Error> = None;
    for src in sources {
        if !rss::valid_target(&c, src, command.mode.operation()).await? {
            continue;
        }
        if require_tags(&c, src.indexer_id, &command.target)
            .await
            .is_err()
        {
            continue;
        }
        let already_done = primary_cursor_done(&c, command.id, src.indexer_id).await?;
        if !already_done
            && c.query(
                "SELECT 1 FROM indexer_status WHERE provider_id=?1 AND media_type=?4
                 AND config_revision=?2 AND disabled_until>?3",
                params![
                    src.indexer_id.to_string(),
                    src.indexer_revision,
                    timestamp,
                    domain(src.media_type)
                ],
            )
            .await?
            .next()
            .await?
            .is_some()
        {
            backoff = true;
            last_error = Some(Error(StatusCode::BAD_GATEWAY, "provider_unavailable"));
            continue;
        }
        any_valid = true;
        eligible.push(src);
    }

    let outcomes = futures_util::stream::iter(eligible.into_iter().map(|src| {
        let progress = progress.clone();
        async move {
            let c = match connection(db).await {
                Ok(c) => c,
                Err(error) => {
                    return SourceFetch {
                        releases: Vec::new(),
                        ok: false,
                        error: Some(error),
                    };
                }
            };
            let mut releases = Vec::new();
            let mut bytes_total = 0usize;
            if want_season_pack {
                let _ = Box::pin(fetch_request_pages(
                    db,
                    &c,
                    client,
                    command,
                    src,
                    true,
                    1,
                    issued,
                    &progress,
                    &mut releases,
                    &mut bytes_total,
                ))
                .await;
            }
            let result = Box::pin(fetch_request_pages(
                db,
                &c,
                client,
                command,
                src,
                command.season.is_some(),
                0,
                issued,
                &progress,
                &mut releases,
                &mut bytes_total,
            ))
            .await;
            SourceFetch {
                releases,
                ok: result.is_ok(),
                error: result.err(),
            }
        }
    }))
    .buffered(MAX_CONCURRENT_INDEXERS)
    .collect::<Vec<_>>()
    .await;

    let mut any_ok = false;
    for outcome in outcomes {
        any_ok |= outcome.ok;
        if let Some(error) = outcome.error {
            last_error = Some(error);
        }
        releases.extend(outcome.releases);
    }
    if any_ok {
        return Ok(releases);
    }
    if !any_valid {
        if backoff {
            return Err(Error(StatusCode::BAD_GATEWAY, "provider_unavailable"));
        }
        return Err(Error(StatusCode::CONFLICT, "provider_changed"));
    }
    Err(last_error.unwrap_or(Error(StatusCode::BAD_GATEWAY, "provider_unavailable")))
}

pub(crate) fn envelope(id: Uuid, command: &SearchCommand) -> String {
    envelope_for_source(id, command, command.source)
}

#[cfg(test)]
async fn publish(
    db: &Database,
    client: &RefreshClient,
    command: &SearchCommand,
    releases: Vec<Vec<u8>>,
) -> Result<()> {
    let items = releases
        .into_iter()
        .map(|encoded| FetchedRelease {
            source: command.source,
            encoded,
        })
        .collect();
    publish_fetched(db, client, command, items).await
}

async fn publish_fetched(
    db: &Database,
    client: &RefreshClient,
    command: &SearchCommand,
    releases: Vec<FetchedRelease>,
) -> Result<()> {
    let c = connection(db).await?;
    let mut operation = crate::search::operation_evidence(db)
        .map_err(|e| Error(StatusCode::SERVICE_UNAVAILABLE, e.0))?;
    // Prepare bounded CPU decisions before taking the writer; exact-input cache hits guard inside.
    for item in &releases {
        let release = indexer::decode_private(&item.encoded)
            .map_err(|_| Error(StatusCode::BAD_GATEWAY, "invalid_release"))?;
        Box::pin(evaluate_for_source(
            &c,
            command,
            item.source,
            &release,
            &mut operation,
        ))
        .await?;
    }
    let tx = db.begin_write(&c).await?;
    let outcome = async {
        if !matches!(read(&tx, command.id).await?.status, CommandStatus::Running) {
            return Ok(());
        }
        let sources = multi::command_sources(&tx, command).await?;
        let mut any_valid = false;
        for src in &sources {
            if rss::valid_target(&tx, *src, command.mode.operation()).await? {
                any_valid = true;
                break;
            }
        }
        if !any_valid {
            return Err(Error(StatusCode::CONFLICT, "provider_changed"));
        }
        check_identity(&tx, command).await?;
        let background = decision_context(&tx, command.id).await? == SearchContext::Rss;
        let prefer_pack = multi::is_multi_episode_group_season(&tx, command).await?;
        let multi_source = sources.len() > 1;
        expire_payloads(&tx).await?;
        let timestamp = now()?;
        let mut seen = std::collections::BTreeSet::new();
        type AutoRank = (
            (usize, i64, i64, i64),
            bool,
            bool,
            u32,
            u32,
            i64,
        );
        let mut best: Option<(AutoRank, String, Uuid, rss::RssTarget)> = None;
        struct PendingRow {
            id: Uuid,
            source: rss::RssTarget,
            fingerprint: String,
            title: String,
            metadata: String,
            decision_json: String,
            payload: Option<Vec<u8>>,
            mandatory_payload: bool,
            rank: Option<(crate::search::revision::ReleasePreference, String)>,
            original_order: usize,
        }
        let mut rows_to_insert = Vec::with_capacity(releases.len());
        let target_json = serde_json::to_string(&command.target).map_err(|_| bad())?;
        for (original_order, mut item) in releases.into_iter().enumerate() {
            let src = item.source;
            let release = indexer::decode_private(&item.encoded);
            item.encoded.fill(0);
            let release = release.map_err(|_| Error(StatusCode::BAD_GATEWAY, "invalid_release"))?;
            let identity_key = release
                .guid
                .as_deref()
                .filter(|s| !s.is_empty())
                .unwrap_or(&release.download_url);
            let fingerprint = if src.indexer_id == command.source.indexer_id {
                rss::digest(
                    format!("user_search/{}/{target_json}/{identity_key}", command.id).as_bytes(),
                )
            } else {
                rss::digest(
                    format!(
                        "user_search/{}/{}/{target_json}/{identity_key}",
                        command.id, src.indexer_id
                    )
                    .as_bytes(),
                )
            };
            if !seen.insert(fingerprint.clone()) {
                continue;
            }
            let mut decision = Box::pin(evaluate_for_source(
                &tx,
                command,
                src,
                &release,
                &mut operation,
            ))
            .await?;
            let id = Uuid::new_v4();
            let title = release
                .metadata
                .title
                .clone()
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "(untitled release)".into());
            if title.len() > 1024 {
                return Err(Error(StatusCode::BAD_GATEWAY, "invalid_release"));
            }
            let metadata = serde_json::to_string(&release.metadata).map_err(|_| bad())?;
            let accepted = matches!(decision.disposition, Disposition::Accept)
                || (background && decision.disposition == Disposition::Delay);
            let mut rank = None;
            let (payload, mandatory_payload) = if accepted {
                let preference = crate::search::revision::release_preference(
                    &tx,
                    src.media_type,
                    src.indexer_id,
                    &release,
                    &decision,
                )
                .await
                .map_err(|error| decision_error(error, "invalid_release"))?;
                decision.preference = Some((preference, fingerprint.clone()));
                rank = Some((preference, fingerprint.clone()));
                let is_pack = prefer_pack
                    && matches!(
                        decision.parsed.as_ref().and_then(|p| p.numbering.as_ref()),
                        Some(crate::search::parser::Numbering::Season { .. })
                    )
                    && matches!(
                        &decision.target,
                        Some(crate::search::ReleaseTarget::Tv { episode_ids, .. })
                            if episode_ids.len() >= 2
                    );
                let auto_rank: AutoRank = (
                    preference.0,
                    is_pack,
                    preference.1,
                    preference.2,
                    preference.3,
                    preference.4,
                );
                if best
                    .as_ref()
                    .is_none_or(|(prior, f, _, _)| auto_rank > *prior || (auto_rank == *prior && fingerprint < *f))
                {
                    best = Some((auto_rank, fingerprint.clone(), id, src));
                }
                let mut bytes = indexer::encode_private(release)
                    .map_err(|_| Error(StatusCode::BAD_GATEWAY, "invalid_release"))?;
                let sealed = client.seal_release(&envelope_for_source(id, command, src), &bytes);
                bytes.fill(0);
                (
                    Some(sealed.map_err(|e| Error(StatusCode::SERVICE_UNAVAILABLE, e.code))?),
                    true,
                )
            } else if command.mode == SearchMode::Interactive
                && (release.facts.torrent.is_some()
                    || rss::indexer_protocol(&tx, src.indexer_id).await?
                        == Some(crate::providers::Protocol::Usenet))
            {
                // Retain rejected interactive offers when capacity allows so interactive
                // match overrides (`override_json`) can grab them cleanly.
                let mut bytes = indexer::encode_private(release)
                    .map_err(|_| Error(StatusCode::BAD_GATEWAY, "invalid_release"))?;
                let sealed = client.seal_release(&envelope_for_source(id, command, src), &bytes);
                bytes.fill(0);
                (sealed.ok(), false)
            } else {
                (None, false)
            };
            let decision_json = serde_json::to_string(&decision).map_err(|_| bad())?;
            rows_to_insert.push(PendingRow {
                id,
                source: src,
                fingerprint,
                title,
                metadata,
                decision_json,
                payload,
                mandatory_payload,
                rank,
                original_order,
            });
        }
        if command.mode == SearchMode::Interactive && multi_source {
            rows_to_insert.sort_by(|a, b| match (&a.rank, &b.rank) {
                (Some((pa, fa)), Some((pb, fb))) => pb.cmp(pa).then_with(|| fa.cmp(fb)),
                (Some(_), None) => std::cmp::Ordering::Less,
                (None, Some(_)) => std::cmp::Ordering::Greater,
                (None, None) => a.original_order.cmp(&b.original_order),
            });
        }
        let mut remaining_mandatory_slots: i64 = rows_to_insert
            .iter()
            .filter(|r| r.mandatory_payload && r.payload.is_some())
            .count() as i64;
        let mut remaining_mandatory_bytes: i64 = rows_to_insert
            .iter()
            .filter(|r| r.mandatory_payload)
            .filter_map(|r| r.payload.as_ref().map(|b| b.len() as i64))
            .sum();
        let mut count = 0i64;
        for row in rows_to_insert {
            let mut payload = row.payload;
            if let Some(bytes) = &payload {
                let len = bytes.len() as i64;
                if row.mandatory_payload {
                    let full = tx
                        .query(
                            "SELECT (SELECT count(*) FROM search_offer_slots)>=1024 OR bytes+?>16777216 FROM release_payload_usage",
                            [len],
                        )
                        .await?
                        .next()
                        .await?
                        .ok_or_else(bad)?
                        .get::<bool>(0)?;
                    if full {
                        return Err(Error(StatusCode::TOO_MANY_REQUESTS, "candidate_limit"));
                    }
                    remaining_mandatory_slots -= 1;
                    remaining_mandatory_bytes -= len;
                } else {
                    // Optional rejected interactive payloads persist only when both slot and
                    // byte headroom remain after reserving capacity for remaining mandatory offers.
                    let full = tx
                        .query(
                            "SELECT (SELECT count(*) FROM search_offer_slots)+?1>=1024 OR bytes+?2>16777216 FROM release_payload_usage",
                            params![
                                remaining_mandatory_slots,
                                len.saturating_add(remaining_mandatory_bytes)
                            ],
                        )
                        .await?
                        .next()
                        .await?
                        .ok_or_else(bad)?
                        .get::<bool>(0)?;
                    if full {
                        payload = None;
                    }
                }
            }
            tx.execute(
                "INSERT INTO search_results(id,command_id,ordinal,fingerprint,title,metadata_json,decision_json,private_payload,created_at,expires_at)VALUES(?,?,?,?,?,?,?,?,?,?)",
                params![
                    row.id.to_string(),
                    command.id.to_string(),
                    count,
                    row.fingerprint,
                    row.title,
                    row.metadata,
                    row.decision_json,
                    payload,
                    timestamp,
                    timestamp + 1800
                ],
            )
            .await?;
            multi::record_result_source(&tx, row.id, row.source).await?;
            count += 1;
        }
        tx.execute(
            "UPDATE search_commands SET fetched=?,fetch_complete=1 WHERE id=?",
            params![count, command.id.to_string()],
        )
        .await?;
        tx.execute(
            "DELETE FROM search_fetch_pages WHERE command_id=?",
            [command.id.to_string()],
        )
        .await?;
        if command.mode == SearchMode::Automatic {
            if let Some((_, _, id, src)) = best {
                Box::pin(select(
                    &tx,
                    client,
                    command,
                    src,
                    src,
                    id,
                    None,
                    false,
                    &mut operation,
                ))
                .await?;
            } else {
                tx.execute(
                    "UPDATE search_commands SET status='failed',completed_at=?,error_code='no_eligible_release' WHERE id=?",
                    params![timestamp, command.id.to_string()],
                )
                .await?;
                return Ok(());
            }
        }
        tx.execute(
            "UPDATE search_commands SET status='succeeded',completed_at=?,error_code=NULL WHERE id=?",
            params![timestamp, command.id.to_string()],
        )
        .await?;
        Ok(())
    }
    .await;
    finish(tx, outcome).await
}
/// Native last-search producer. The dispatch phase is over once `fetch` returned or hit the
/// command deadline; if at least one eligible indexer request was issued (success or a caught,
/// classified indexer failure), the target's last-search fact and this command's dispatch
/// progress are written in one transaction, before any release decision or grab. A command
/// that is no longer running (cancelled while dispatching) records nothing.
async fn record_dispatch(db: &Database, command: &SearchCommand) -> Result<bool> {
    let c = connection(db).await?;
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await?;
    let outcome = async {
        let timestamp = now()?;
        let progressed = tx
            .execute(
                "UPDATE search_commands SET dispatch_completed_at=max(coalesce(dispatch_completed_at,0),?) WHERE id=? AND status='running'",
                params![timestamp, command.id.to_string()],
            )
            .await?;
        if progressed != 1 {
            return Ok(false);
        }
        let (table, id) = match command.target {
            MediaTarget::Episode(id) => ("episodes", id),
            MediaTarget::Movie(id) => ("movies", id),
        };
        tx.execute(
            &format!("UPDATE {table} SET native_last_search_at=max(coalesce(native_last_search_at,0),?) WHERE id=?"),
            params![timestamp, id],
        )
        .await?;
        Ok(true)
    }
    .await;
    finish(tx, outcome).await
}
pub(super) async fn run(
    db: &Database,
    client: &RefreshClient,
    command: SearchCommand,
) -> Result<()> {
    // If a sibling member of the same SeasonSearch/SeriesSearch group already grabbed a
    // season pack covering this episode, settle cleanly without duplicate indexer requests.
    {
        let c = connection(db).await?;
        if multi::covered_by_group_pack(&c, &command).await? {
            let tx = c
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .await?;
            let settled = async {
                let timestamp = now()?;
                tx.execute(
                    "UPDATE search_commands SET fetched=0,fetch_complete=1 WHERE id=? AND status='running'",
                    [command.id.to_string()],
                )
                .await?;
                tx.execute(
                    "UPDATE search_commands SET status='succeeded',completed_at=?,error_code=NULL WHERE id=? AND status='running'",
                    params![timestamp, command.id.to_string()],
                )
                .await?;
                tx.execute(
                    "DELETE FROM search_fetch_pages WHERE command_id=?",
                    [command.id.to_string()],
                )
                .await?;
                Ok(())
            }
            .await;
            return finish(tx, settled).await;
        }
    }
    let issued = std::sync::atomic::AtomicBool::new(false);
    let mut indexer_ids = vec![command.source.indexer_id];
    if let Ok(conn) = connection(db).await
        && let Ok(mut rows) = conn
            .query(
                "SELECT indexer_id FROM search_command_indexers WHERE command_id=?",
                [command.id.to_string()],
            )
            .await
    {
        while let Ok(Some(row)) = rows.next().await {
            if let Ok(raw) = row.get::<String>(0)
                && let Ok(id) = Uuid::parse_str(&raw)
            {
                indexer_ids.push(id);
            }
        }
    }
    let timeout = worker::provider_timeout(db, &indexer_ids).await;
    let fetched = worker::with_fetch_deadline_for(timeout, |progress| {
        Box::pin(fetch(db, client, &command, &issued, progress))
    })
    .await;
    // Pre-dispatch refusals (identity, provider revision/policy, backoff) issued nothing.
    let recorded = if issued.load(std::sync::atomic::Ordering::SeqCst) {
        record_dispatch(db, &command).await.map(|recorded| {
            eprintln!(
                "event=search_dispatch_completed command_id={} recorded={recorded} fetch_ok={}",
                command.id,
                fetched.is_ok()
            );
        })
    } else {
        Ok(())
    };
    let outcome = match (recorded, fetched) {
        // The fact could not be stored with the command's progress: a retryable storage failure.
        (Err(e), _) => Err(e),
        (Ok(()), Ok(releases)) => {
            tracing::debug!(
                target: "hrrdarr::search",
                scope = domain(command.source.media_type),
                method = "search_command",
                command_id = %command.id,
                fetched = releases.len() as u64,
                "publishing search candidates"
            );
            Box::pin(publish_fetched(db, client, &command, releases)).await
        }
        (Ok(()), Err(e)) => Err(e),
    };
    if let Err(Error(_, code)) = outcome {
        tracing::warn!(
            target: "hrrdarr::search",
            scope = domain(command.source.media_type),
            method = "search_command",
            command_id = %command.id,
            error_code = code,
            "search command ended with error"
        );
        settle_failure(db, &command, code).await?;
    }
    Ok(())
}
async fn settle_failure(db: &Database, command: &SearchCommand, code: &str) -> Result<()> {
    // Durable enum remains coarse; exact static diagnostics and HTTP errors retain
    // matcher classification. A cold cache is retryable, never an invalid release.
    let code = if matches!(
        code,
        "release_term_busy"
            | "release_term_timeout"
            | "release_term_worker_failed"
            | "release_term_state_changed"
    ) {
        eprintln!(
            "event=search_admission_retry command_id={} code={}",
            command.id, code
        );
        "storage_error"
    } else {
        code
    };
    let code = match code {
        "command_storage_error" => "storage_error",
        // The durable error enum groups changes to target eligibility.
        "tag_mismatch" => "target_changed",
        "invalid_command_request" => "invalid_release",
        v @ ("interrupted"
        | "storage_error"
        | "provider_changed"
        | "provider_unavailable"
        | "refresh_timeout"
        | "refresh_limit"
        | "refresh_failed"
        | "key_unavailable"
        | "invalid_release"
        | "candidate_limit"
        | "target_changed"
        | "search_limit"
        | "no_eligible_release"
        | "result_expired"
        | "invalid_search_target") => v,
        _ => "invalid_release",
    };
    let retry = command.attempts < 3
        && matches!(
            code,
            "storage_error" | "refresh_timeout" | "refresh_failed" | "provider_unavailable"
        );
    let c = connection(db).await?;
    let timestamp = now()?;
    c.execute("UPDATE search_commands SET status=?,next_attempt_at=MAX(next_attempt_at,?),completed_at=?,error_code=? WHERE id=? AND status='running'",params![if retry{"retry_wait"}else{"failed"},timestamp+(1i64<<command.attempts),if retry{None}else{Some(timestamp)},code,command.id.to_string()]).await?;
    if !retry {
        c.execute(
            "DELETE FROM search_fetch_pages WHERE command_id=?",
            [command.id.to_string()],
        )
        .await?;
    }
    Ok(())
}

#[cfg(test)]
#[path = "search_restriction_tests.rs"]
mod restriction_tests;
