//! Sonarr Cloud services (`services.sonarr.tv/v1/scenemapping`, `/v1/dailyseries`)
//! and per-row scene coordinate persistence (`series_scene_coordinates`).
use super::{
    CamelDocument, MetadataClient, MetadataError, Result,
    scene::{CoordinateIndex, SceneAlias, normalize_alias, replace_aliases, validate_alias},
};
use libsql::{Connection, params};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};

const MAX_SONARR_MAPPINGS: usize = 50_000;
const MAX_DAILY_SERIES: usize = 50_000;
const MAX_CLOUD_BYTES: usize = 8 * 1024 * 1024;
const MAX_COORDINATES_PER_SERIES: usize = 20_000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SonarrSceneMapping {
    pub tvdb_id: i64,
    pub title: String,
    pub normalized_title: String,
    pub search_term: Option<String>,
    pub season_number: Option<i64>,
    pub scene_season_number: Option<i64>,
    pub scene_origin: Option<String>,
    pub filter_regex: Option<String>,
    pub comment: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireSonarrSceneMapping {
    tvdb_id: Option<i64>,
    title: Option<String>,
    search_term: Option<String>,
    season_number: Option<i64>,
    scene_season_number: Option<i64>,
    scene_origin: Option<String>,
    filter_regex: Option<String>,
    comment: Option<String>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum WireDailyEntry {
    Object {
        #[serde(alias = "tvdbId", alias = "TvdbId")]
        tvdb_id: i64,
    },
    Number(i64),
}

fn opt_text(raw: Option<String>, max: usize) -> Option<String> {
    let value = raw?;
    let trimmed = value.trim();
    if trimmed.is_empty()
        || trimmed.len() > max
        || trimmed.contains('\0')
        || trimmed.chars().any(char::is_control)
    {
        return None;
    }
    Some(trimmed.to_owned())
}

fn opt_season(value: Option<i64>) -> Option<i64> {
    value.filter(|s| (-1..=65535).contains(s))
}

pub(crate) fn parse_sonarr_scene_mappings(
    body: &serde_json::Value,
) -> Result<Vec<SonarrSceneMapping>> {
    let items = body.as_array().ok_or(MetadataError::InvalidResponse)?;
    if items.len() > MAX_SONARR_MAPPINGS {
        return Err(MetadataError::InvalidResponse);
    }
    let mut out = Vec::new();
    let mut dropped = 0usize;
    for item in items {
        let wire = serde_json::from_value::<WireSonarrSceneMapping>(item.clone())
            .map_err(|_| MetadataError::InvalidResponse)?;
        let Some(tvdb_id) = wire
            .tvdb_id
            .filter(|id| (1..=i64::from(i32::MAX)).contains(id))
        else {
            dropped += 1;
            continue;
        };
        let Some(title) = opt_text(wire.title, 512) else {
            dropped += 1;
            continue;
        };
        let Some(normalized_title) = normalize_alias(&title) else {
            dropped += 1;
            continue;
        };
        out.push(SonarrSceneMapping {
            tvdb_id,
            title,
            normalized_title,
            search_term: opt_text(wire.search_term, 512),
            season_number: opt_season(wire.season_number),
            scene_season_number: opt_season(wire.scene_season_number),
            scene_origin: opt_text(wire.scene_origin, 64),
            filter_regex: opt_text(wire.filter_regex, 512),
            comment: opt_text(wire.comment, 1024),
        });
    }
    // Never treat a non-empty malformed catalog (where every entry was dropped) as a valid empty
    // catalog that would destructively clear existing Sonarr scene aliases.
    if !items.is_empty() && out.is_empty() && dropped > 0 {
        return Err(MetadataError::InvalidResponse);
    }
    Ok(out)
}

pub(crate) fn parse_daily_series(body: &serde_json::Value) -> Result<Vec<i64>> {
    let items = body.as_array().ok_or(MetadataError::InvalidResponse)?;
    if items.len() > MAX_DAILY_SERIES {
        return Err(MetadataError::InvalidResponse);
    }
    let mut ids = BTreeSet::new();
    for item in items {
        let entry: WireDailyEntry =
            serde_json::from_value(item.clone()).map_err(|_| MetadataError::InvalidResponse)?;
        let tvdb_id = match entry {
            WireDailyEntry::Object { tvdb_id } | WireDailyEntry::Number(tvdb_id) => tvdb_id,
        };
        if !(1..=i64::from(i32::MAX)).contains(&tvdb_id) {
            return Err(MetadataError::InvalidResponse);
        }
        ids.insert(tvdb_id);
    }
    Ok(ids.into_iter().collect())
}

/// Converts Sonarr Cloud mappings for a single TVDB series into validated `series_scene_aliases`.
pub(crate) fn aliases_for_tvdb(mappings: &[SonarrSceneMapping], tvdb_id: i64) -> Vec<SceneAlias> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for entry in mappings.iter().filter(|m| m.tvdb_id == tvdb_id) {
        let season = entry.scene_season_number.or(entry.season_number);
        for candidate in std::iter::once(entry.title.as_str()).chain(entry.search_term.as_deref()) {
            if let Some(alias) = validate_alias(candidate, season, "sonarr")
                && seen.insert((alias.normalized_alias.clone(), alias.scene_season))
            {
                out.push(alias);
            }
        }
    }
    out.sort();
    out
}

/// Atomically replaces `sonarr_scene_mappings` and syncs `source='sonarr'` rows in
/// `series_scene_aliases` for all library series with a TVDB identity.
pub(crate) async fn replace_sonarr_scene_mappings(
    c: &Connection,
    mappings: &[SonarrSceneMapping],
) -> std::result::Result<usize, libsql::Error> {
    c.execute("DELETE FROM sonarr_scene_mappings", ()).await?;
    for m in mappings.iter().take(MAX_SONARR_MAPPINGS) {
        c.execute(
            "INSERT INTO sonarr_scene_mappings(tvdb_id,title,normalized_title,search_term,season_number,scene_season_number,scene_origin,filter_regex,comment)
             VALUES(?,?,?,?,?,?,?,?,?)",
            params![
                m.tvdb_id,
                m.title.as_str(),
                m.normalized_title.as_str(),
                m.search_term.as_deref(),
                m.season_number,
                m.scene_season_number,
                m.scene_origin.as_deref(),
                m.filter_regex.as_deref(),
                m.comment.as_deref(),
            ],
        )
        .await?;
    }
    let mut series_rows = c
        .query(
            "SELECT id,tvdb_id FROM series WHERE tvdb_id BETWEEN 1 AND 2147483647 ORDER BY id",
            (),
        )
        .await?;
    let mut library = Vec::new();
    while let Some(row) = series_rows.next().await? {
        library.push((row.get::<i64>(0)?, row.get::<i64>(1)?));
    }
    drop(series_rows);
    let mut by_tvdb: BTreeMap<i64, Vec<&SonarrSceneMapping>> = BTreeMap::new();
    for m in mappings {
        by_tvdb.entry(m.tvdb_id).or_default().push(m);
    }
    for (series_id, tvdb_id) in library {
        let mut seen = BTreeSet::new();
        let mut aliases = Vec::new();
        if let Some(entries) = by_tvdb.get(&tvdb_id) {
            for entry in entries {
                let season = entry.scene_season_number.or(entry.season_number);
                for candidate in
                    std::iter::once(entry.title.as_str()).chain(entry.search_term.as_deref())
                {
                    if let Some(alias) = validate_alias(candidate, season, "sonarr")
                        && seen.insert((alias.normalized_alias.clone(), alias.scene_season))
                    {
                        aliases.push(alias);
                    }
                }
            }
        }
        aliases.sort();
        replace_aliases(c, series_id, "sonarr", &aliases).await?;
    }
    Ok(mappings.len())
}

/// Atomically replaces `daily_series_catalog` when the TVDB ID set changed.
pub(crate) async fn replace_daily_series(
    c: &Connection,
    tvdb_ids: &[i64],
    updated_at: i64,
) -> std::result::Result<usize, libsql::Error> {
    let mut desired: Vec<i64> = tvdb_ids.iter().copied().take(MAX_DAILY_SERIES).collect();
    desired.sort_unstable();
    desired.dedup();
    let mut rows = c
        .query(
            "SELECT tvdb_id FROM daily_series_catalog ORDER BY tvdb_id",
            (),
        )
        .await?;
    let mut current = Vec::new();
    while let Some(row) = rows.next().await? {
        current.push(row.get::<i64>(0)?);
    }
    drop(rows);
    if current == desired {
        return Ok(desired.len());
    }
    c.execute("DELETE FROM daily_series_catalog", ()).await?;
    for tvdb_id in &desired {
        c.execute(
            "INSERT INTO daily_series_catalog(tvdb_id,updated_at) VALUES(?,?)",
            params![*tvdb_id, updated_at],
        )
        .await?;
    }
    Ok(desired.len())
}

pub(crate) async fn is_daily_series(
    c: &Connection,
    tvdb_id: i64,
) -> std::result::Result<bool, libsql::Error> {
    Ok(c.query(
        "SELECT 1 FROM daily_series_catalog WHERE tvdb_id=? LIMIT 1",
        [tvdb_id],
    )
    .await?
    .next()
    .await?
    .is_some())
}

/// Atomically replaces per-row `series_scene_coordinates` for `(series_id, source)` from a
/// `CoordinateIndex`, preserving partial, shared, and `scene_2` mappings without churn.
pub(crate) async fn replace_scene_coordinates(
    c: &Connection,
    series_id: i64,
    source: &str,
    index: &CoordinateIndex,
) -> std::result::Result<usize, libsql::Error> {
    let mut desired: Vec<(i64, i64, Option<i64>, i64, i64, Option<i64>, String)> = index
        .stored_rows()
        .take(MAX_COORDINATES_PER_SERIES)
        .map(|row| {
            (
                i64::from(row.tvdb.season),
                i64::from(row.tvdb.episode),
                row.tvdb.absolute.map(i64::from),
                i64::from(row.scene.season),
                i64::from(row.scene.episode),
                row.scene.absolute.map(i64::from),
                row.slot.as_str().to_owned(),
            )
        })
        .collect();
    desired.sort();
    desired.dedup();
    let mut rows = c
        .query(
            "SELECT tvdb_season,tvdb_episode,tvdb_absolute,scene_season,scene_episode,scene_absolute,slot
             FROM series_scene_coordinates WHERE series_id=? AND source=?
             ORDER BY tvdb_season,tvdb_episode,scene_season,scene_episode,slot",
            params![series_id, source],
        )
        .await?;
    let mut current = Vec::new();
    while let Some(row) = rows.next().await? {
        current.push((
            row.get::<i64>(0)?,
            row.get::<i64>(1)?,
            row.get::<Option<i64>>(2)?,
            row.get::<i64>(3)?,
            row.get::<i64>(4)?,
            row.get::<Option<i64>>(5)?,
            row.get::<String>(6)?,
        ));
    }
    drop(rows);
    current.sort();
    if current == desired {
        return Ok(desired.len());
    }
    c.execute(
        "DELETE FROM series_scene_coordinates WHERE series_id=? AND source=?",
        params![series_id, source],
    )
    .await?;
    for (ts, te, ta, ss, se, sa, slot) in &desired {
        c.execute(
            "INSERT INTO series_scene_coordinates(series_id,tvdb_season,tvdb_episode,tvdb_absolute,scene_season,scene_episode,scene_absolute,slot,source)
             VALUES(?,?,?,?,?,?,?,?,?)",
            params![series_id, *ts, *te, *ta, *ss, *se, *sa, slot.as_str(), source],
        )
        .await?;
    }
    Ok(desired.len())
}

/// Resolves all TVDB `(season, episode)` coordinates mapped from a scene `(season, episode)`
/// across both primary `scene` and alternate `scene_2` rows.
pub(crate) async fn lookup_scene_coordinates(
    c: &Connection,
    series_id: i64,
    scene_season: i64,
    scene_episode: i64,
) -> std::result::Result<Vec<(i64, i64)>, libsql::Error> {
    let mut rows = c
        .query(
            "SELECT DISTINCT tvdb_season,tvdb_episode FROM series_scene_coordinates
             WHERE series_id=? AND scene_season=? AND scene_episode=?
             ORDER BY tvdb_season,tvdb_episode LIMIT 64",
            params![series_id, scene_season, scene_episode],
        )
        .await?;
    let mut out = Vec::new();
    while let Some(row) = rows.next().await? {
        out.push((row.get::<i64>(0)?, row.get::<i64>(1)?));
    }
    Ok(out)
}

/// Loads all persisted scene coordinate mappings for a series: `(tvdb_season, tvdb_episode)` ->
/// list of `(scene_season, scene_episode)` across both primary `scene` and alternate `scene_2`.
pub(crate) async fn series_scene_coordinate_map(
    c: &Connection,
    series_id: i64,
) -> std::result::Result<BTreeMap<(i64, i64), Vec<(i64, i64)>>, libsql::Error> {
    let mut rows = c
        .query(
            "SELECT DISTINCT tvdb_season,tvdb_episode,scene_season,scene_episode
             FROM series_scene_coordinates
             WHERE series_id=?
             ORDER BY tvdb_season,tvdb_episode,scene_season,scene_episode
             LIMIT 20000",
            [series_id],
        )
        .await?;
    let mut out: BTreeMap<(i64, i64), Vec<(i64, i64)>> = BTreeMap::new();
    while let Some(row) = rows.next().await? {
        out.entry((row.get(0)?, row.get(1)?))
            .or_default()
            .push((row.get(2)?, row.get(3)?));
    }
    Ok(out)
}

/// Resolves all distinct persisted episode IDs matching a scene `(season, episode)` via either
/// primary `episodes.scene_*` columns or `series_scene_coordinates` (`scene` / `scene_2`).
/// Returns `(episode_id, season, number, unverified_scene_numbering)`.
pub(crate) async fn resolve_scene_episodes(
    c: &Connection,
    series_id: i64,
    scene_season: i64,
    scene_episode: i64,
) -> std::result::Result<Vec<(i64, i64, i64, bool)>, libsql::Error> {
    let mut rows = c
        .query(
            "SELECT e.id,e.season,e.number,coalesce(e.unverified_scene_numbering,0)
             FROM episodes e
             WHERE e.series_id=?1 AND (
                 (e.scene_season_number=?2 AND e.scene_episode_number=?3)
                 OR EXISTS (
                     SELECT 1 FROM series_scene_coordinates sc
                     WHERE sc.series_id=e.series_id
                       AND sc.tvdb_season=e.season
                       AND sc.tvdb_episode=e.number
                       AND sc.scene_season=?2
                       AND sc.scene_episode=?3
                 )
             )
             ORDER BY e.id LIMIT 65",
            params![series_id, scene_season, scene_episode],
        )
        .await?;
    let mut out = Vec::new();
    while let Some(row) = rows.next().await? {
        out.push((
            row.get(0)?,
            row.get(1)?,
            row.get(2)?,
            row.get::<i64>(3)? == 1,
        ));
    }
    Ok(out)
}

impl MetadataClient {
    pub(crate) async fn sonarr_scene_mappings(&self) -> Result<Vec<SonarrSceneMapping>> {
        let CamelDocument(body) = self
            .fetch_service(
                4,
                &format!("{}scenemapping", self.config.sonarr_services_origin),
                &[],
                MAX_CLOUD_BYTES,
                None,
            )
            .await?;
        parse_sonarr_scene_mappings(&body)
    }

    pub(crate) async fn daily_series(&self) -> Result<Vec<i64>> {
        let CamelDocument(body) = self
            .fetch_service(
                4,
                &format!("{}dailyseries", self.config.sonarr_services_origin),
                &[],
                MAX_CLOUD_BYTES,
                None,
            )
            .await?;
        parse_daily_series(&body)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_sonarr_cloud_scene_mappings_and_daily_series() {
        let body = json!([
            {
                "title": "Harbor Scene",
                "searchTerm": "Harbor Search",
                "seasonNumber": 2,
                "sceneSeasonNumber": 1,
                "tvdbId": 101,
                "sceneOrigin": "tvdb",
                "comment": "split season"
            },
            {
                "title": "Ignored Bad Id",
                "tvdbId": 0
            }
        ]);
        let mappings = parse_sonarr_scene_mappings(&body).unwrap();
        assert_eq!(mappings.len(), 1);
        assert_eq!(mappings[0].tvdb_id, 101);
        assert_eq!(mappings[0].normalized_title, "harborscene");
        assert_eq!(mappings[0].scene_season_number, Some(1));
        let aliases = aliases_for_tvdb(&mappings, 101);
        assert_eq!(aliases.len(), 2);
        assert!(aliases.iter().all(|a| a.source == "sonarr"));

        let daily =
            parse_daily_series(&json!([{"tvdbId": 71256}, {"tvdbId": 75692}, {"tvdbId": 71256}]))
                .unwrap();
        assert_eq!(daily, vec![71256, 75692]);
        assert!(parse_daily_series(&json!([{"tvdbId": 0}])).is_err());
        // Non-empty malformed scene mapping catalogs must be rejected rather than clearing aliases.
        assert!(parse_sonarr_scene_mappings(&json!([{}])).is_err());
        assert!(parse_sonarr_scene_mappings(&json!([{"tvdbId": "bad"}])).is_err());
        assert!(parse_sonarr_scene_mappings(&json!([])).unwrap().is_empty());
    }
}
