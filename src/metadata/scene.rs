//! TheXEM scene coordinate and alias catalog, TVDB origin only. A failed response
//! never supplies mappings. Supports partial/shared scene coordinate indexing and
//! normalized alias persistence/lookup backed by `series_scene_aliases`.
use super::{MetadataClient, MetadataError, Result, input_id};
use libsql::{Connection, params};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};

pub(crate) const MAX_ALIASES_PER_SERIES: usize = 256;
const MAX_ALIAS_BYTES: usize = 512;
const MAX_SOURCE_BYTES: usize = 64;

#[derive(Deserialize)]
struct Envelope {
    result: String,
    data: Option<Vec<Mapping>>,
}

/// One TheXEM coordinate mapping entry. Accepts optional alternate scene mapping
/// (`scene_2`) and ignores non-scene catalog origins (`anidb`, `rage`, `trakt`, `master`)
/// while refusing malformed coordinate values.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct Mapping {
    pub tvdb: Option<Number>,
    pub scene: Option<Number>,
    #[serde(default)]
    pub scene_2: Option<Number>,
    #[serde(default)]
    pub tvdb_2: Option<Number>,
    #[serde(default)]
    pub anidb: Option<serde_json::Value>,
    #[serde(default)]
    pub rage: Option<serde_json::Value>,
    #[serde(default)]
    pub trakt: Option<serde_json::Value>,
    #[serde(default)]
    pub master: Option<serde_json::Value>,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Number {
    pub season: u16,
    pub episode: u16,
    pub absolute: Option<u32>,
}

/// Validated scene title alias ready to store in `series_scene_aliases`.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct SceneAlias {
    pub alias: String,
    pub normalized_alias: String,
    pub scene_season: Option<i64>,
    pub source: String,
}

/// Stored row from `series_scene_aliases`.
#[derive(Clone, Debug, PartialEq, Eq)]
#[allow(dead_code)]
pub(crate) struct SceneAliasEntry {
    pub series_id: i64,
    pub alias: String,
    pub normalized_alias: String,
    pub scene_season: Option<i64>,
    pub source: String,
}

/// Validates and normalizes a raw alias title according to `series_scene_aliases` bounds.
pub(crate) fn normalize_alias(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > MAX_ALIAS_BYTES
        || trimmed.contains('\0')
        || trimmed.chars().any(char::is_control)
    {
        return None;
    }
    let normalized = crate::search::parser::normalize(trimmed);
    if normalized.is_empty() || normalized.len() > MAX_ALIAS_BYTES {
        return None;
    }
    Some(normalized)
}

/// Validates source tag format (`[a-z0-9_-]{1,64}`).
fn valid_source(source: &str) -> bool {
    (1..=MAX_SOURCE_BYTES).contains(&source.len())
        && source
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-'))
}

/// Builds a validated `SceneAlias` matching all `series_scene_aliases` SQL constraints.
pub(crate) fn validate_alias(
    raw: &str,
    scene_season: Option<i64>,
    source: &str,
) -> Option<SceneAlias> {
    if !valid_source(source) {
        return None;
    }
    if scene_season.is_some_and(|s| !(-1..=65535).contains(&s)) {
        return None;
    }
    let trimmed = raw.trim();
    let normalized_alias = normalize_alias(trimmed)?;
    Some(SceneAlias {
        alias: trimmed.to_owned(),
        normalized_alias,
        scene_season,
        source: source.to_owned(),
    })
}

fn parse_season_value(value: &serde_json::Value) -> Result<i64> {
    let season = match value {
        serde_json::Value::Number(n) => n.as_i64().ok_or(MetadataError::InvalidResponse)?,
        serde_json::Value::String(s) => s
            .trim()
            .parse::<i64>()
            .map_err(|_| MetadataError::InvalidResponse)?,
        _ => return Err(MetadataError::InvalidResponse),
    };
    if !(-1..=65535).contains(&season) {
        return Err(MetadataError::InvalidResponse);
    }
    Ok(season)
}

/// Decodes a TheXEM `map/allNames` envelope for one TVDB series ID.
/// Accepts both map-by-tvdb-id (`{"101": [...]}`) and direct list (`[...]`) payloads,
/// with items as plain strings or `{alias: scene_season}` maps (`-1` = all seasons).
pub(crate) fn parse_xem_aliases(tvdb: i64, body: &serde_json::Value) -> Result<Vec<SceneAlias>> {
    let object = body.as_object().ok_or(MetadataError::InvalidResponse)?;
    let status = object
        .get("result")
        .and_then(serde_json::Value::as_str)
        .ok_or(MetadataError::InvalidResponse)?;
    match status {
        "success" => {}
        "failure" => return Err(MetadataError::NotFound),
        _ => return Err(MetadataError::InvalidResponse),
    }
    let data = object.get("data").ok_or(MetadataError::InvalidResponse)?;
    let items = match data {
        serde_json::Value::Array(list) => list.as_slice(),
        serde_json::Value::Object(map) => match map.get(&tvdb.to_string()) {
            Some(serde_json::Value::Array(list)) => list.as_slice(),
            Some(_) => return Err(MetadataError::InvalidResponse),
            None => return Ok(Vec::new()),
        },
        _ => return Err(MetadataError::InvalidResponse),
    };
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for item in items {
        match item {
            serde_json::Value::String(raw) => {
                if let Some(entry) = validate_alias(raw, None, "xem")
                    && seen.insert((entry.normalized_alias.clone(), entry.scene_season))
                {
                    out.push(entry);
                }
            }
            serde_json::Value::Object(entries) => {
                for (raw, season_val) in entries {
                    let season = parse_season_value(season_val)?;
                    if let Some(entry) = validate_alias(raw, Some(season), "xem")
                        && seen.insert((entry.normalized_alias.clone(), entry.scene_season))
                    {
                        out.push(entry);
                    }
                }
            }
            _ => return Err(MetadataError::InvalidResponse),
        }
        if out.len() >= MAX_ALIASES_PER_SERIES {
            break;
        }
    }
    out.sort();
    Ok(out)
}

/// Which TheXEM scene coordinate slot produced a mapping entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum SceneSlot {
    Primary,
    Alternate,
}

impl SceneSlot {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Primary => "scene",
            Self::Alternate => "scene_2",
        }
    }
}

/// One validated TVDB <-> scene coordinate pair retained by [`CoordinateIndex`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct CoordinateRow {
    pub tvdb: Number,
    pub scene: Number,
    pub slot: SceneSlot,
}

/// Partial and shared scene coordinate index built from TheXEM mappings.
/// Retains partial rows (missing `scene`, `tvdb`, or `absolute`), shared scene
/// coordinates (combined/split episodes), and alternate `scene_2` mappings per row
/// without aborting the series.
#[derive(Clone, Debug, Default)]
pub(crate) struct CoordinateIndex {
    by_scene: BTreeMap<(u16, u16), Vec<Number>>,
    by_scene_absolute: BTreeMap<u32, Vec<Number>>,
    by_tvdb: BTreeMap<(u16, u16), Vec<Number>>,
    primary_by_tvdb: BTreeMap<(u16, u16), (Number, Number)>,
    rows: Vec<CoordinateRow>,
    partial_rows: usize,
}

impl CoordinateIndex {
    pub(crate) fn from_mappings(rows: &[Mapping]) -> Self {
        let mut index = Self::default();
        for row in rows {
            let Some(tvdb) = row.tvdb.filter(|n| n.episode > 0) else {
                index.partial_rows += 1;
                continue;
            };
            let mut matched_any = false;
            for (slot, maybe_scene) in [
                (SceneSlot::Primary, row.scene),
                (SceneSlot::Alternate, row.scene_2),
            ] {
                let Some(scene) = maybe_scene else {
                    continue;
                };
                if scene.episode == 0 || scene.absolute == Some(0) {
                    index.partial_rows += 1;
                    continue;
                }
                matched_any = true;
                if scene.absolute.is_none() {
                    index.partial_rows += 1;
                }
                push_unique(
                    index
                        .by_scene
                        .entry((scene.season, scene.episode))
                        .or_default(),
                    tvdb,
                );
                if let Some(abs) = scene.absolute {
                    push_unique(index.by_scene_absolute.entry(abs).or_default(), tvdb);
                }
                push_unique(
                    index
                        .by_tvdb
                        .entry((tvdb.season, tvdb.episode))
                        .or_default(),
                    scene,
                );
                index
                    .primary_by_tvdb
                    .entry((tvdb.season, tvdb.episode))
                    .or_insert((tvdb, scene));
                let entry = CoordinateRow { tvdb, scene, slot };
                if !index.rows.contains(&entry) {
                    index.rows.push(entry);
                }
            }
            if !matched_any {
                index.partial_rows += 1;
            }
        }
        index
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    pub(crate) fn primary_by_tvdb(&self, season: u16, episode: u16) -> Option<(Number, Number)> {
        self.primary_by_tvdb.get(&(season, episode)).copied()
    }

    pub(crate) fn stored_rows(&self) -> impl Iterator<Item = &CoordinateRow> {
        self.rows.iter()
    }

    #[allow(dead_code)]
    pub(crate) fn by_scene(&self, season: u16, episode: u16) -> &[Number] {
        self.by_scene
            .get(&(season, episode))
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    #[allow(dead_code)]
    pub(crate) fn by_scene_absolute(&self, absolute: u32) -> &[Number] {
        self.by_scene_absolute
            .get(&absolute)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    #[allow(dead_code)]
    pub(crate) fn by_scene_season(&self, season: u16) -> Vec<Number> {
        let mut result = Vec::new();
        for (&(s, _), tvdb_rows) in &self.by_scene {
            if s == season {
                for &n in tvdb_rows {
                    push_unique(&mut result, n);
                }
            }
        }
        result
    }

    #[allow(dead_code)]
    pub(crate) fn by_tvdb(&self, season: u16, episode: u16) -> &[Number] {
        self.by_tvdb
            .get(&(season, episode))
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    #[allow(dead_code)]
    pub(crate) fn is_shared_scene(&self, season: u16, episode: u16) -> bool {
        self.by_scene(season, episode).len() > 1
    }

    #[allow(dead_code)]
    pub(crate) fn has_partial_rows(&self) -> bool {
        self.partial_rows > 0
    }
}

fn push_unique(list: &mut Vec<Number>, value: Number) {
    if !list.contains(&value) {
        list.push(value);
    }
}

/// Checks whether a stored `scene_season` applies to a release with parsed `season`.
/// `None` and `Some(-1)` apply to every season; a non-negative `scene_season` applies
/// when the release has that season or has no season coordinate (daily/absolute).
pub(crate) fn alias_season_matches(scene_season: Option<i64>, release_season: Option<i64>) -> bool {
    match (scene_season, release_season) {
        (None | Some(-1), _) => true,
        (Some(_), None) => true,
        (Some(alias_season), Some(parsed_season)) => alias_season == parsed_season,
    }
}

/// Resolves a unique series candidate from alias entries `(item, series_id, scene_season)`.
/// Exact season-specific matches win over wildcard matches if they select a unique series;
/// otherwise returns `Some` only when all compatible entries belong to one distinct series.
pub(crate) fn select_alias_match<T: Clone>(
    entries: &[(T, i64, Option<i64>)],
    release_season: Option<i64>,
) -> Option<T> {
    let mut exact: Vec<(&T, i64)> = Vec::new();
    let mut compatible: Vec<(&T, i64)> = Vec::new();
    for (item, series_id, scene_season) in entries {
        if !alias_season_matches(*scene_season, release_season) {
            continue;
        }
        if let (Some(alias_s), Some(rel_s)) = (*scene_season, release_season)
            && alias_s >= 0
            && alias_s == rel_s
            && !exact.iter().any(|(_, id)| *id == *series_id)
        {
            exact.push((item, *series_id));
        }
        if !compatible.iter().any(|(_, id)| *id == *series_id) {
            compatible.push((item, *series_id));
        }
    }
    if let [(only, _)] = exact.as_slice() {
        return Some((*only).clone());
    }
    if exact.len() > 1 {
        return None;
    }
    match compatible.as_slice() {
        [(only, _)] => Some((*only).clone()),
        _ => None,
    }
}

/// Atomically replaces one source's alias rows for `series_id`, skipping writes when identical.
pub(crate) async fn replace_aliases(
    c: &Connection,
    series_id: i64,
    source: &str,
    aliases: &[SceneAlias],
) -> std::result::Result<usize, libsql::Error> {
    let mut desired: Vec<(String, String, Option<i64>)> = aliases
        .iter()
        .take(MAX_ALIASES_PER_SERIES)
        .map(|a| (a.alias.clone(), a.normalized_alias.clone(), a.scene_season))
        .collect();
    desired.sort();
    desired.dedup();
    let mut rows = c
        .query(
            "SELECT alias,normalized_alias,scene_season FROM series_scene_aliases
             WHERE series_id=? AND source=? ORDER BY alias,normalized_alias,scene_season",
            params![series_id, source],
        )
        .await?;
    let mut current = Vec::new();
    while let Some(row) = rows.next().await? {
        current.push((
            row.get::<String>(0)?,
            row.get::<String>(1)?,
            row.get::<Option<i64>>(2)?,
        ));
    }
    drop(rows);
    current.sort();
    if current == desired {
        return Ok(desired.len());
    }
    c.execute(
        "DELETE FROM series_scene_aliases WHERE series_id=? AND source=?",
        params![series_id, source],
    )
    .await?;
    for (alias, normalized, season) in &desired {
        c.execute(
            "INSERT INTO series_scene_aliases(series_id,alias,normalized_alias,scene_season,source)
             VALUES(?,?,?,?,?)",
            params![
                series_id,
                alias.as_str(),
                normalized.as_str(),
                *season,
                source
            ],
        )
        .await?;
    }
    Ok(desired.len())
}

/// Returns distinct series IDs matching `title` via `series_scene_aliases` for `release_season`.
pub(crate) async fn lookup_series_ids_by_alias(
    c: &Connection,
    title: &str,
    release_season: Option<i64>,
) -> std::result::Result<Vec<i64>, libsql::Error> {
    let Some(normalized) = normalize_alias(title) else {
        return Ok(Vec::new());
    };
    let mut rows = c
        .query(
            "SELECT series_id,scene_season FROM series_scene_aliases
             WHERE normalized_alias=? ORDER BY series_id,id LIMIT 128",
            [normalized],
        )
        .await?;
    let mut exact = Vec::new();
    let mut compatible = Vec::new();
    while let Some(row) = rows.next().await? {
        let series_id: i64 = row.get(0)?;
        let scene_season: Option<i64> = row.get(1)?;
        if !alias_season_matches(scene_season, release_season) {
            continue;
        }
        if let (Some(a), Some(r)) = (scene_season, release_season)
            && a >= 0
            && a == r
            && !exact.contains(&series_id)
        {
            exact.push(series_id);
        }
        if !compatible.contains(&series_id) {
            compatible.push(series_id);
        }
    }
    Ok(if !exact.is_empty() { exact } else { compatible })
}

/// Lists stored aliases for a series from `series_scene_aliases`.
pub(crate) async fn list_aliases(
    c: &Connection,
    series_id: i64,
) -> std::result::Result<Vec<SceneAliasEntry>, libsql::Error> {
    let mut rows = c
        .query(
            "SELECT series_id,alias,normalized_alias,scene_season,source
             FROM series_scene_aliases
             WHERE series_id=? AND length(CAST(alias AS BLOB))<=256
             ORDER BY alias,id LIMIT 256",
            [series_id],
        )
        .await?;
    let mut out = Vec::new();
    while let Some(row) = rows.next().await? {
        out.push(SceneAliasEntry {
            series_id: row.get(0)?,
            alias: row.get(1)?,
            normalized_alias: row.get(2)?,
            scene_season: row.get(3)?,
            source: row.get(4)?,
        });
    }
    Ok(out)
}

/// Returns up to `limit` unique display aliases for one series compatible with `season`.
pub(crate) async fn series_search_aliases(
    c: &Connection,
    series_id: i64,
    primary_title: &str,
    season: Option<i64>,
    limit: usize,
) -> std::result::Result<Vec<String>, libsql::Error> {
    let entries = list_aliases(c, series_id).await?;
    let primary_norm = crate::search::parser::normalize(primary_title);
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for entry in entries {
        if !alias_season_matches(entry.scene_season, season) {
            continue;
        }
        if entry.normalized_alias.is_empty()
            || entry.normalized_alias == primary_norm
            || !seen.insert(entry.normalized_alias)
        {
            continue;
        }
        out.push(entry.alias);
        if out.len() >= limit {
            break;
        }
    }
    Ok(out)
}

impl MetadataClient {
    fn scene_origin(&self) -> &str {
        &self.config.xem_origin
    }

    pub(crate) async fn scene_mappings(&self, tvdb: i64) -> Result<Vec<Mapping>> {
        input_id(tvdb)?;
        let origin = self.scene_origin();
        let response: Envelope = self
            .fetch_service(
                3,
                &format!("{origin}map/all"),
                &[
                    ("origin".into(), "tvdb".into()),
                    ("id".into(), tvdb.to_string()),
                ],
                crate::providers::http::MAX_BODY_BYTES,
                None,
            )
            .await?;
        match response.result.as_str() {
            "success" => response.data.ok_or(MetadataError::InvalidResponse),
            "failure" => Err(MetadataError::NotFound),
            _ => Err(MetadataError::InvalidResponse),
        }
    }

    pub(crate) async fn scene_aliases(&self, tvdb: i64) -> Result<Vec<SceneAlias>> {
        input_id(tvdb)?;
        let origin = self.scene_origin();
        let body: serde_json::Value = self
            .fetch_service(
                3,
                &format!("{origin}map/allNames"),
                &[
                    ("origin".into(), "tvdb".into()),
                    ("seasonNumbers".into(), "true".into()),
                    ("defaultNames".into(), "true".into()),
                    ("id".into(), tvdb.to_string()),
                ],
                crate::providers::http::MAX_BODY_BYTES,
                None,
            )
            .await?;
        parse_xem_aliases(tvdb, &body)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn xem_alias_parser_handles_map_and_list_with_season_scoping() {
        let body = json!({
            "result": "success",
            "data": {
                "101": [
                    {"Harbor: Second Season": 2},
                    {"Harbor Global": -1},
                    "Harbor Plain",
                    {"harbor.global": -1},
                    {"  ": 1}
                ]
            }
        });
        let aliases = parse_xem_aliases(101, &body).unwrap();
        assert_eq!(aliases.len(), 3);
        assert!(aliases.iter().any(|a| a.alias == "Harbor: Second Season"
            && a.normalized_alias == "harborsecondseason"
            && a.scene_season == Some(2)));
        assert!(aliases.iter().any(|a| a.alias == "Harbor Global"
            && a.normalized_alias == "harborglobal"
            && a.scene_season == Some(-1)));
        assert!(aliases.iter().any(|a| a.alias == "Harbor Plain"
            && a.normalized_alias == "harborplain"
            && a.scene_season.is_none()));
        assert!(parse_xem_aliases(999, &body).unwrap().is_empty());

        let direct = json!({
            "result": "success",
            "data": [{"Harbor Alt": "3"}, "Harbor Bare"]
        });
        let parsed = parse_xem_aliases(101, &direct).unwrap();
        assert_eq!(parsed.len(), 2);
        assert!(parsed.iter().any(|a| a.scene_season == Some(3)));

        let bad_season = json!({"result": "success", "data": [{"Bad": -2}]});
        assert!(matches!(
            parse_xem_aliases(101, &bad_season),
            Err(MetadataError::InvalidResponse)
        ));
        let failed = json!({"result": "failure", "message": "not found"});
        assert!(matches!(
            parse_xem_aliases(101, &failed),
            Err(MetadataError::NotFound)
        ));
    }

    #[test]
    fn coordinate_index_supports_partial_shared_and_alternate_scene_coordinates() {
        let rows: Vec<Mapping> = serde_json::from_value(json!([
            {
                "tvdb": {"season": 1, "episode": 1, "absolute": 1},
                "scene": {"season": 2, "episode": 1, "absolute": null},
                "scene_2": {"season": 3, "episode": 1, "absolute": 21},
                "anidb": {"season": 1, "episode": 1}
            },
            {
                "tvdb": {"season": 1, "episode": 2, "absolute": 2},
                "scene": {"season": 2, "episode": 1, "absolute": null}
            },
            {
                "tvdb": {"season": 1, "episode": 3, "absolute": 3},
                "scene": null
            }
        ]))
        .unwrap();
        let index = CoordinateIndex::from_mappings(&rows);
        assert!(index.has_partial_rows());
        assert!(index.is_shared_scene(2, 1));
        assert_eq!(index.by_scene(2, 1).len(), 2);
        assert_eq!(index.by_scene(3, 1).len(), 1);
        assert_eq!(index.by_scene_absolute(21).len(), 1);
        assert_eq!(index.by_tvdb(1, 1).len(), 2);
        assert_eq!(index.by_scene_season(2).len(), 2);
        assert!(index.by_tvdb(1, 3).is_empty());
    }

    #[test]
    fn select_alias_match_prefers_exact_season_and_never_guesses_ambiguity() {
        let entries = vec![(10i64, 10i64, Some(1)), (20i64, 20i64, Some(2))];
        assert_eq!(select_alias_match(&entries, Some(1)), Some(10));
        assert_eq!(select_alias_match(&entries, Some(2)), Some(20));
        assert_eq!(select_alias_match(&entries, Some(3)), None);
        assert_eq!(select_alias_match(&entries, None), None);

        let mixed = vec![(10i64, 10i64, Some(-1)), (20i64, 20i64, Some(2))];
        assert_eq!(select_alias_match(&mixed, Some(2)), Some(20));
        assert_eq!(select_alias_match(&mixed, Some(1)), Some(10));
    }

    #[tokio::test]
    async fn replace_and_lookup_aliases_in_storage() {
        let dir =
            std::env::temp_dir().join(format!("hrrdarr-scene-alias-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&dir).unwrap();
        {
            let db = crate::db::Database::open_local(dir.join("db"))
                .await
                .unwrap();
            let c = db.connect().await.unwrap();
            c.execute_batch(
                "INSERT INTO series(id,title,path) VALUES(1,'Harbor','/tv/a'),(2,'Beacon','/tv/b');",
            )
            .await
            .unwrap();
            let a1 = validate_alias("Harbor Alt", Some(-1), "xem").unwrap();
            let a2 = validate_alias("Shared Title", Some(2), "xem").unwrap();
            let manual = validate_alias("Manual Alias", None, "manual").unwrap();
            assert_eq!(
                replace_aliases(&c, 1, "xem", &[a1.clone(), a2])
                    .await
                    .unwrap(),
                2
            );
            assert_eq!(
                replace_aliases(&c, 1, "manual", &[manual]).await.unwrap(),
                1
            );
            let b1 = validate_alias("Shared Title", Some(1), "xem").unwrap();
            assert_eq!(replace_aliases(&c, 2, "xem", &[b1]).await.unwrap(), 1);

            assert_eq!(
                lookup_series_ids_by_alias(&c, "harbor.alt", Some(1))
                    .await
                    .unwrap(),
                vec![1]
            );
            assert_eq!(
                lookup_series_ids_by_alias(&c, "Shared.Title", Some(1))
                    .await
                    .unwrap(),
                vec![2]
            );
            assert_eq!(
                lookup_series_ids_by_alias(&c, "Shared.Title", Some(2))
                    .await
                    .unwrap(),
                vec![1]
            );
            // Replacing 'xem' leaves 'manual' aliases untouched.
            assert_eq!(replace_aliases(&c, 1, "xem", &[a1]).await.unwrap(), 1);
            assert_eq!(
                lookup_series_ids_by_alias(&c, "Manual Alias", Some(1))
                    .await
                    .unwrap(),
                vec![1]
            );
            assert_eq!(
                series_search_aliases(&c, 1, "Harbor", Some(1), 16)
                    .await
                    .unwrap(),
                vec!["Harbor Alt".to_owned(), "Manual Alias".to_owned()]
            );
        }
        std::fs::remove_dir_all(dir).unwrap();
    }
}
