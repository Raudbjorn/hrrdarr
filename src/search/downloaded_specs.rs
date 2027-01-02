//! Import Decision Engine specifications shared by single-receipt downloads and downloaded-folder
//! scans: `SameEpisodesImportSpecification` and `AbsoluteEpisodeNumberSpecification`.
use super::{SearchError, downloaded::ScanMember};
use libsql::{Connection, params};
use std::collections::BTreeSet;

/// 48-hour grace window matching Sonarr `AbsoluteEpisodeNumberSpecification`: recently-aired
/// or upcoming anime episodes whose absolute number has not yet landed from metadata are held.
const ANIME_ABSOLUTE_GRACE_SECONDS: i64 = 48 * 3600;

/// Returns the typed import rejection code for `MultiSeasonPackSpecification`, partial-season
/// packs, and `SplitEpisodeSpecification` when an observed numbering cannot be imported.
pub(super) fn unsupported_pack_or_split_reason(
    numbering: Option<&super::parser::DownloadedNumbering>,
) -> Option<&'static str> {
    use super::parser::DownloadedNumbering as N;
    match numbering {
        Some(N::MultiSeason { .. }) => Some("multi_season_pack"),
        Some(N::PartialSeason { .. }) => Some("partial_season_pack"),
        Some(N::SplitEpisode { .. }) => Some("split_episode"),
        _ => None,
    }
}

/// `SameEpisodesImportSpecification` / `SameEpisodesGrabSpecification` (TV): returns true when
/// any existing `episode_file_id` referenced by the incoming episode set is also attached to at
/// least one library episode outside `incoming_episode_ids`.
pub(super) async fn has_more_episodes_on_disk(
    c: &Connection,
    existing_file_ids: &[Option<i64>],
    incoming_episode_ids: &[i64],
) -> super::Result<bool> {
    let files: Vec<i64> = existing_file_ids
        .iter()
        .flatten()
        .copied()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    if files.is_empty() || incoming_episode_ids.is_empty() {
        return Ok(false);
    }
    let files_json =
        serde_json::to_string(&files).map_err(|_| SearchError("invalid_stored_target"))?;
    let episodes_json = serde_json::to_string(incoming_episode_ids)
        .map_err(|_| SearchError("invalid_stored_target"))?;
    Ok(c.query(
        "SELECT 1 FROM episodes
         WHERE episode_file_id IN (SELECT value FROM json_each(?1))
           AND id NOT IN (SELECT value FROM json_each(?2))
         LIMIT 1",
        params![files_json, episodes_json],
    )
    .await?
    .next()
    .await?
    .is_some())
}

async fn anime_naming_requires_absolute(c: &Connection) -> super::Result<bool> {
    let Some(row) = c
        .query(
            "SELECT rename_enabled, anime_episode_format FROM naming_settings WHERE domain='tv'",
            (),
        )
        .await?
        .next()
        .await?
    else {
        return Ok(false);
    };
    if row.get::<i64>(0)? != 1 {
        return Ok(false);
    }
    let Some(template) = row.get::<Option<String>>(1)? else {
        return Ok(false);
    };
    Ok(crate::naming::render::parse(
        crate::naming::render::TemplateField::AnimeEpisode,
        &template,
    )
    .is_ok_and(|parsed| parsed.uses_absolute()))
}

fn air_time_within_grace(air_date_utc: Option<&str>, air_date: Option<&str>, now: i64) -> bool {
    let threshold = now.saturating_sub(ANIME_ABSOLUTE_GRACE_SECONDS);
    if let Some(instant) = air_date_utc.and_then(super::restrictions::stored_instant) {
        return instant.timestamp() >= threshold;
    }
    if let Some(date) = air_date.and_then(super::timestamp) {
        return date >= threshold;
    }
    false
}

/// `AbsoluteEpisodeNumberSpecification` (TV): rejects importing regular (`season > 0`) episodes
/// of an `anime` series when an episode lacks `absolute_episode_number` and either:
/// - TV anime renaming is enabled with a template referencing `{absolute...}`,
/// - the episode aired within the last 48 hours (or has not yet aired), or
/// - other regular episodes of the same series already have `absolute_episode_number` populated.
///
/// Non-anime series and specials (`season == 0`) are always exempt.
pub(super) async fn missing_required_absolute_number(
    c: &Connection,
    series_id: i64,
    series_type: &str,
    members: &[ScanMember],
    now: i64,
) -> super::Result<bool> {
    if series_type != "anime" {
        return Ok(false);
    }
    let missing_ids: Vec<i64> = members
        .iter()
        .filter(|m| m.season > 0 && m.absolute.is_none())
        .map(|m| m.episode_id)
        .collect();
    if missing_ids.is_empty() {
        return Ok(false);
    }
    if anime_naming_requires_absolute(c).await? {
        return Ok(true);
    }
    let ids_json =
        serde_json::to_string(&missing_ids).map_err(|_| SearchError("invalid_stored_target"))?;
    let mut rows = c
        .query(
            "SELECT air_date_utc, air_date FROM episodes
             WHERE id IN (SELECT value FROM json_each(?1))",
            [ids_json],
        )
        .await?;
    while let Some(row) = rows.next().await? {
        let air_utc: Option<String> = row.get(0)?;
        let air_date: Option<String> = row.get(1)?;
        if air_time_within_grace(air_utc.as_deref(), air_date.as_deref(), now) {
            return Ok(true);
        }
    }
    drop(rows);
    let sibling_has_absolute = c
        .query(
            "SELECT 1 FROM episodes
             WHERE series_id=?1 AND season>0 AND absolute_episode_number IS NOT NULL
             LIMIT 1",
            [series_id],
        )
        .await?
        .next()
        .await?
        .is_some();
    Ok(sibling_has_absolute)
}

/// Singleton-receipt adapter for `AbsoluteEpisodeNumberSpecification` (`evaluate_bound`).
pub(super) async fn missing_required_absolute_single(
    c: &Connection,
    series_id: i64,
    series_type: &str,
    episode_id: i64,
    season: i64,
    absolute: Option<i64>,
    now: i64,
) -> super::Result<bool> {
    if series_type != "anime" || season <= 0 || absolute.is_some() {
        return Ok(false);
    }
    let member = ScanMember {
        episode_id,
        season,
        number: 0,
        title: String::new(),
        runtime: None,
        old_file_id: None,
        air_date: None,
        absolute: None,
        scene_season: None,
        scene_episode: None,
        scene_absolute: None,
        scene_coordinates: Vec::new(),
        unverified_scene: false,
    };
    missing_required_absolute_number(c, series_id, series_type, &[member], now).await
}
