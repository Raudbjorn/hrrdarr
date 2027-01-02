//! Cross-indexer fan-out, TV season-pack coordination, and interactive grab override helpers.
use super::*;
use crate::search::{InteractiveGrabOverride, ReleaseTarget};
use std::collections::BTreeSet;

const MAX_OVERRIDE_BYTES: usize = 16_384;
const MAX_OVERRIDE_EPISODES: usize = 256;
const MAX_OVERRIDE_LANGUAGES: usize = 64;
const MAX_COMMAND_INDEXERS: usize = 128;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize, ts_rs::TS)]
#[ts(rename = "SearchIndexerSource")]
#[serde(deny_unknown_fields)]
pub struct IndexerRef {
    pub indexer_id: Uuid,
    pub indexer_revision: i64,
}

pub(super) async fn insert_command_indexers(
    c: &Connection,
    command_id: Uuid,
    sources: &[rss::RssTarget],
) -> Result<()> {
    if sources.len() <= 1 {
        return Ok(());
    }
    if sources.len() > MAX_COMMAND_INDEXERS {
        return Err(Error(StatusCode::PAYLOAD_TOO_LARGE, "search_source_limit"));
    }
    for (position, source) in sources.iter().enumerate() {
        c.execute(
            "INSERT INTO search_command_indexers(command_id,position,indexer_id,indexer_revision)
             VALUES(?,?,?,?)",
            params![
                command_id.to_string(),
                position as i64,
                source.indexer_id.to_string(),
                source.indexer_revision
            ],
        )
        .await?;
    }
    Ok(())
}

pub(super) async fn command_sources(
    c: &Connection,
    command: &SearchCommand,
) -> Result<Vec<rss::RssTarget>> {
    let mut rows = c
        .query(
            "SELECT indexer_id,indexer_revision FROM search_command_indexers
             WHERE command_id=? ORDER BY position LIMIT 129",
            [command.id.to_string()],
        )
        .await?;
    let mut out = Vec::new();
    while let Some(row) = rows.next().await? {
        out.push(rss::RssTarget {
            media_type: command.source.media_type,
            indexer_id: uuid(row.get(0)?)?,
            indexer_revision: row.get(1)?,
            selection_kind: command.source.selection_kind,
            client_id: command.source.client_id,
            client_revision: command.source.client_revision,
        });
    }
    if out.is_empty() {
        out.push(command.source);
    }
    Ok(out)
}

pub(super) async fn record_result_source(
    c: &Connection,
    result_id: Uuid,
    source: rss::RssTarget,
) -> Result<()> {
    c.execute(
        "INSERT INTO search_result_sources(result_id,indexer_id,indexer_revision) VALUES(?,?,?)",
        params![
            result_id.to_string(),
            source.indexer_id.to_string(),
            source.indexer_revision
        ],
    )
    .await?;
    Ok(())
}

pub(super) async fn result_source(
    c: &Connection,
    command: &SearchCommand,
    result_id: Uuid,
) -> Result<rss::RssTarget> {
    if let Some(row) = c
        .query(
            "SELECT indexer_id,indexer_revision FROM search_result_sources WHERE result_id=?",
            [result_id.to_string()],
        )
        .await?
        .next()
        .await?
    {
        return Ok(rss::RssTarget {
            media_type: command.source.media_type,
            indexer_id: uuid(row.get(0)?)?,
            indexer_revision: row.get(1)?,
            selection_kind: command.source.selection_kind,
            client_id: command.source.client_id,
            client_revision: command.source.client_revision,
        });
    }
    Ok(command.source)
}

/// Lists enabled indexers supporting `mode` (`automatic` or `interactive`) in priority order.
pub(super) async fn mode_sources(
    c: &Connection,
    media: MediaDomain,
    mode: SearchMode,
    selection_kind: rss::SelectionKind,
    client_id: Option<Uuid>,
    client_revision: Option<i64>,
    limit: i64,
) -> Result<Vec<rss::RssTarget>> {
    let flag = match mode {
        SearchMode::Automatic => "enable_automatic_search",
        SearchMode::Interactive => "enable_interactive_search",
    };
    let mut rows = c
        .query(
            &format!(
                "SELECT p.id,p.revision FROM providers p
                 JOIN provider_scopes s ON s.provider_id=p.id
                 JOIN provider_implementations i ON i.implementation=p.implementation
                 WHERE p.enabled=1 AND i.kind='indexer' AND s.media_type=? AND s.{flag}=1
                 ORDER BY p.priority,p.id LIMIT ?"
            ),
            params![domain(media), limit],
        )
        .await?;
    let mut sources = Vec::new();
    while let Some(row) = rows.next().await? {
        sources.push(rss::RssTarget {
            media_type: media,
            indexer_id: uuid(row.get(0)?)?,
            indexer_revision: row.get(1)?,
            selection_kind,
            client_id,
            client_revision,
        });
    }
    Ok(sources)
}

/// Resolves all usable indexers for one target, honoring tags, backoff, and client compatibility.
pub(super) async fn usable_for_target(
    c: &Connection,
    client: &RefreshClient,
    mode: SearchMode,
    target: &MediaTarget,
    selection_kind: rss::SelectionKind,
    client_id: Option<Uuid>,
    client_revision: Option<i64>,
    timestamp: i64,
) -> Result<Vec<rss::RssTarget>> {
    let (media, _, _) = target_parts(target);
    let owner = crate::providers::search_owner(c, media, target_id(target))
        .await?
        .ok_or(Error(StatusCode::CONFLICT, "target_changed"))?;
    let all = mode_sources(
        c,
        media,
        mode,
        selection_kind,
        client_id,
        client_revision,
        (MAX_COMMAND_INDEXERS + 1) as i64,
    )
    .await?;
    if all.len() > MAX_COMMAND_INDEXERS {
        return Err(Error(StatusCode::PAYLOAD_TOO_LARGE, "search_source_limit"));
    }
    let mut usable = Vec::new();
    let mut any_transient = false;
    for source in all {
        if !rss::valid_target(c, source, mode.operation()).await? {
            continue;
        }
        if rss::protocol_mismatch(c, source).await? {
            continue;
        }
        if c.query(
            "SELECT 1 FROM indexer_status WHERE provider_id=?1 AND media_type=?4
             AND config_revision=?2 AND disabled_until>?3",
            params![
                source.indexer_id.to_string(),
                source.indexer_revision,
                timestamp,
                domain(media)
            ],
        )
        .await?
        .next()
        .await?
        .is_some()
        {
            any_transient = true;
            continue;
        }
        if !crate::providers::indexer_matches_owner(c, source.indexer_id, media, owner).await? {
            continue;
        }
        if selection_kind == rss::SelectionKind::Default && mode == SearchMode::Automatic {
            match client
                .selection_plan(
                    c,
                    source.indexer_id,
                    target,
                    ClientSelection::Default {},
                    mode == SearchMode::Automatic,
                    timestamp,
                )
                .await
            {
                Ok(plan) if !plan.is_empty() => {}
                Ok(_) => {
                    any_transient = true;
                    continue;
                }
                Err(e)
                    if matches!(
                        e.code,
                        "download_client_unavailable" | "provider_unavailable"
                    ) =>
                {
                    any_transient = true;
                    continue;
                }
                Err(e)
                    if matches!(
                        e.code,
                        "provider_changed" | "protocol_mismatch" | "unsupported_target"
                    ) =>
                {
                    continue;
                }
                Err(e) => return Err(Error(StatusCode::SERVICE_UNAVAILABLE, e.code)),
            }
        }
        preflight(c, client, source, mode).await?;
        usable.push(source);
    }
    if usable.is_empty() {
        return Err(if any_transient {
            Error(StatusCode::SERVICE_UNAVAILABLE, "search_source_outage")
        } else {
            Error(StatusCode::CONFLICT, "search_source_unavailable")
        });
    }
    Ok(usable)
}

/// True when a sibling command in the same `tv_search_groups` or TV Wanted search batch has
/// already selected an active pack covering this episode, avoiding duplicate queries and downloads.
pub(super) async fn covered_by_group_pack(c: &Connection, command: &SearchCommand) -> Result<bool> {
    if command.mode != SearchMode::Automatic {
        return Ok(false);
    }
    if !matches!(command.target, MediaTarget::Episode(_)) {
        return Ok(false);
    }
    Ok(c.query(
        "SELECT 1
         FROM tv_search_members cur
         JOIN tv_search_members sib ON sib.group_id=cur.group_id AND sib.command_id!=cur.command_id
         JOIN search_results sr ON sr.command_id=sib.command_id AND sr.selected_candidate_id IS NOT NULL
         JOIN rss_candidates rc ON rc.id=sr.selected_candidate_id
         JOIN rss_candidate_episodes rce ON rce.candidate_id=rc.id AND rce.episode_id=cur.episode_id
         WHERE cur.command_id=?1
           AND rc.status IN ('pending','prepared','submitting','reconciling','observed')
           AND NOT EXISTS(SELECT 1 FROM download_failures f WHERE f.candidate_id=rc.id)
         UNION ALL
         SELECT 1
         FROM wanted_search_receipt_targets cur
         JOIN wanted_search_receipts wr ON wr.request_id=cur.request_id AND wr.media_type='tv'
         JOIN wanted_search_receipt_targets sib ON sib.request_id=cur.request_id AND sib.command_id!=cur.command_id
         JOIN search_results sr ON sr.command_id=sib.command_id AND sr.selected_candidate_id IS NOT NULL
         JOIN rss_candidates rc ON rc.id=sr.selected_candidate_id
         JOIN rss_candidate_episodes rce ON rce.candidate_id=rc.id AND rce.episode_id=cur.target_id
         WHERE cur.command_id=?1
           AND rc.status IN ('pending','prepared','submitting','reconciling','observed')
           AND NOT EXISTS(SELECT 1 FROM download_failures f WHERE f.candidate_id=rc.id)
         LIMIT 1",
        [command.id.to_string()],
    )
    .await?
    .next()
    .await?
    .is_some())
}

/// True when this automatic TV command belongs to a multi-episode season search group (either
/// `tv_search_groups` or a multi-episode TV Wanted batch for the same series+season) and no
/// sibling in that season has dispatched yet.
pub(super) async fn should_fetch_season_pack(
    c: &Connection,
    command: &SearchCommand,
) -> Result<bool> {
    if command.mode != SearchMode::Automatic {
        return Ok(false);
    }
    let MediaTarget::Episode(_) = command.target else {
        return Ok(false);
    };
    if let Some(row) = c
        .query(
            "SELECT
                (SELECT count(*) FROM episodes season_episodes
                 WHERE season_episodes.series_id=ce.series_id
                   AND season_episodes.season=ce.season),
                EXISTS(SELECT 1 FROM tv_search_members sib
                 JOIN episodes se ON se.id=sib.episode_id
                 JOIN search_commands sc ON sc.id=sib.command_id
                 WHERE sib.group_id=cur.group_id AND se.season=ce.season
                   AND sib.command_id!=cur.command_id AND sc.dispatch_completed_at IS NOT NULL)
             FROM tv_search_members cur
             JOIN episodes ce ON ce.id=cur.episode_id
             WHERE cur.command_id=?1",
            [command.id.to_string()],
        )
        .await?
        .next()
        .await?
    {
        return Ok(row.get::<i64>(0)? >= 2 && row.get::<i64>(1)? == 0);
    }
    let Some(row) = c
        .query(
            "SELECT
                EXISTS(SELECT 1 FROM wanted_search_receipt_targets sib
                 JOIN episodes se ON se.id=sib.target_id
                 WHERE sib.request_id=cur.request_id
                   AND se.series_id=ce.series_id AND se.season=ce.season
                   AND sib.command_id!=cur.command_id),
                EXISTS(SELECT 1 FROM wanted_search_receipt_targets sib
                 JOIN episodes se ON se.id=sib.target_id
                 JOIN search_commands sc ON sc.id=sib.command_id
                 WHERE sib.request_id=cur.request_id
                   AND se.series_id=ce.series_id AND se.season=ce.season
                   AND sib.command_id!=cur.command_id AND sc.dispatch_completed_at IS NOT NULL)
             FROM wanted_search_receipt_targets cur
             JOIN wanted_search_receipts wr ON wr.request_id=cur.request_id AND wr.media_type='tv'
             JOIN episodes ce ON ce.id=cur.target_id
             WHERE cur.command_id=?1 AND ce.season>=1
             LIMIT 1",
            [command.id.to_string()],
        )
        .await?
        .next()
        .await?
    else {
        return Ok(false);
    };
    Ok(row.get::<i64>(0)? != 0 && row.get::<i64>(1)? == 0)
}

/// True when this automatic TV command belongs to a multi-episode season batch (`tv_search_groups`
/// or a multi-episode TV Wanted search in the same series+season) where season packs should
/// outrank single episodes at equal quality/revision/CF rank.
pub(super) async fn is_multi_episode_group_season(
    c: &Connection,
    command: &SearchCommand,
) -> Result<bool> {
    if command.mode != SearchMode::Automatic {
        return Ok(false);
    }
    let MediaTarget::Episode(_) = command.target else {
        return Ok(false);
    };
    if let Some(row) = c
        .query(
            "SELECT count(*)
             FROM tv_search_members cur
             JOIN episodes ce ON ce.id=cur.episode_id
             JOIN tv_search_members sib ON sib.group_id=cur.group_id
             JOIN episodes se ON se.id=sib.episode_id AND se.season=ce.season
             WHERE cur.command_id=?1",
            [command.id.to_string()],
        )
        .await?
        .next()
        .await?
        && row.get::<i64>(0)? >= 2
    {
        return Ok(true);
    }
    let Some(row) = c
        .query(
            "SELECT count(*)
             FROM wanted_search_receipt_targets cur
             JOIN wanted_search_receipts wr ON wr.request_id=cur.request_id AND wr.media_type='tv'
             JOIN episodes ce ON ce.id=cur.target_id
             JOIN wanted_search_receipt_targets sib ON sib.request_id=cur.request_id
             JOIN episodes se ON se.id=sib.target_id AND se.series_id=ce.series_id AND se.season=ce.season
             WHERE cur.command_id=?1 AND ce.season>=1",
            [command.id.to_string()],
        )
        .await?
        .next()
        .await?
    else {
        return Ok(false);
    };
    Ok(row.get::<i64>(0)? >= 2)
}

/// Normalizes an interactive grab override into canonical form for storage and replay checks.
pub(super) fn canonical_override(
    spec: &InteractiveGrabOverride,
) -> Result<Option<(InteractiveGrabOverride, String)>> {
    if spec.is_empty() {
        return Ok(None);
    }
    let mut normalized = spec.clone();
    if let Some(ReleaseTarget::Tv { episode_ids, .. }) = &mut normalized.target {
        episode_ids.sort_unstable();
    }
    let json = serde_json::to_string(&normalized).map_err(|_| bad())?;
    if json.len() > MAX_OVERRIDE_BYTES {
        return Err(bad());
    }
    Ok(Some((normalized, json)))
}

/// Validates interactive grab override semantics against domain catalog and library rows.
pub(super) async fn validate_grab_override(
    c: &Connection,
    media: MediaDomain,
    spec: &InteractiveGrabOverride,
) -> Result<()> {
    let tv = matches!(media, MediaDomain::Tv);
    if let Some(target) = &spec.target {
        match (media, target) {
            (
                MediaDomain::Tv,
                ReleaseTarget::Tv {
                    series_id,
                    episode_ids,
                },
            ) => {
                if !(1..=MAX_REVISION).contains(series_id)
                    || episode_ids.is_empty()
                    || episode_ids.len() > MAX_OVERRIDE_EPISODES
                    || episode_ids
                        .iter()
                        .any(|id| !(1..=MAX_REVISION).contains(id))
                    || episode_ids.iter().copied().collect::<BTreeSet<_>>().len()
                        != episode_ids.len()
                {
                    return Err(bad());
                }
                let body = serde_json::to_string(episode_ids).map_err(|_| bad())?;
                let row = c
                    .query(
                        "SELECT count(*), count(DISTINCT season) FROM episodes WHERE series_id=?1 AND id IN (SELECT value FROM json_each(?2))",
                        params![*series_id, body],
                    )
                    .await?
                    .next()
                    .await?
                    .ok_or_else(bad)?;
                let found: i64 = row.get(0)?;
                let seasons: i64 = row.get(1)?;
                if found != episode_ids.len() as i64 {
                    return Err(Error(StatusCode::NOT_FOUND, "search_target_not_found"));
                }
                if seasons != 1 {
                    return Err(Error(
                        StatusCode::UNPROCESSABLE_ENTITY,
                        "search_override_multiple_seasons",
                    ));
                }
            }
            (MediaDomain::Movies, ReleaseTarget::Movies { movie_id }) => {
                if !(1..=MAX_REVISION).contains(movie_id) {
                    return Err(bad());
                }
                let exists = c
                    .query("SELECT 1 FROM movies WHERE id=?", [*movie_id])
                    .await?
                    .next()
                    .await?
                    .is_some();
                if !exists {
                    return Err(Error(StatusCode::NOT_FOUND, "search_target_not_found"));
                }
            }
            _ => return Err(bad()),
        }
    }
    if let Some(qid) = spec.quality_id {
        if !(1..=MAX_REVISION).contains(&qid) {
            return Err(bad());
        }
        let exists = c
            .query(
                "SELECT 1 FROM quality_definitions WHERE media_type=? AND quality_id=?",
                params![domain(media), qid],
            )
            .await?
            .next()
            .await?
            .is_some();
        if !exists {
            return Err(bad());
        }
    }
    if let Some(langs) = &spec.languages {
        let max_lang = crate::languages::max_language_id(tv);
        if langs.is_empty()
            || langs.len() > MAX_OVERRIDE_LANGUAGES
            || langs
                .iter()
                .any(|id| !(0..=max_lang).contains(&i64::from(*id)))
            || langs.iter().copied().collect::<BTreeSet<_>>().len() != langs.len()
        {
            return Err(bad());
        }
    }
    Ok(())
}
