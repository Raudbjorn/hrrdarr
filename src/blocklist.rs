//! Releases that searches skip: records imported from Sonarr and Radarr, and downloads that failed
//! here. Removing an entry makes the release available again.
use crate::{
    api::{ApiErrorEnvelope, ApiPage, MediaDomain},
    db::Database,
    snapshots::Application,
};
use axum::{
    Json, Router,
    extract::{
        DefaultBodyLimit, Path, Query, State,
        rejection::{JsonRejection, QueryRejection},
    },
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{delete, get},
};
use libsql::{Connection, TransactionBehavior, Value, params};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeSet, sync::Arc, time::Duration};
use uuid::Uuid;
const MAX_ID: i64 = 9007199254740991;
const MAX_BYTES: usize = 1024 * 1024;
#[derive(Debug)]
struct Error(StatusCode, &'static str);
type Result<T> = std::result::Result<T, Error>;
impl IntoResponse for Error {
    fn into_response(self) -> Response {
        (self.0, Json(ApiErrorEnvelope::new(self.1, self.1))).into_response()
    }
}
impl From<libsql::Error> for Error {
    fn from(error: libsql::Error) -> Self {
        eprintln!(
            "event=blocklist_storage_error kind={:?}",
            std::mem::discriminant(&error)
        );
        storage()
    }
}
fn bad() -> Error {
    Error(StatusCode::BAD_REQUEST, "invalid_blocklist_request")
}
fn positive(value: i64) -> Result<i64> {
    if (1..=MAX_ID).contains(&value) {
        Ok(value)
    } else {
        Err(storage())
    }
}
fn storage() -> Error {
    Error(StatusCode::INTERNAL_SERVER_ERROR, "blocklist_storage_error")
}
fn limit() -> Error {
    Error(StatusCode::PAYLOAD_TOO_LARGE, "blocklist_response_limit")
}
fn application(app: Application) -> &'static str {
    match app {
        Application::Sonarr => "sonarr",
        Application::Radarr => "radarr",
    }
}
/// An imported record, or the download that failed here.
#[derive(Clone, Deserialize, Serialize, ts_rs::TS)]
#[serde(untagged)]
pub enum BlocklistIdentity {
    Snapshot(BlocklistSnapshotIdentity),
    Failure(BlocklistFailureIdentity),
}
#[derive(Clone, Deserialize, Serialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
pub struct BlocklistFailureIdentity {
    pub receipt_id: Uuid,
}
#[derive(Clone, Deserialize, Serialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
pub struct BlocklistSnapshotIdentity {
    pub application: Application,
    pub fingerprint: String,
    pub source_id: i64,
}
impl BlocklistSnapshotIdentity {
    fn validate(&self) -> Result<()> {
        if !(1..=MAX_ID).contains(&self.source_id)
            || self.fingerprint.len() != 64
            || !self
                .fingerprint
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err(bad());
        }
        Ok(())
    }
}
#[derive(Serialize, ts_rs::TS)]
#[serde(tag = "media_type", rename_all = "lowercase")]
pub enum BlocklistTarget {
    Tv {
        series_id: i64,
        episode_ids: Vec<i64>,
    },
    Movies {
        movie_id: i64,
    },
}
#[derive(Clone, Copy, Deserialize, Serialize, ts_rs::TS)]
#[serde(rename_all = "snake_case")]
pub enum BlocklistProtocol {
    Unknown,
    Usenet,
    Torrent,
}
#[derive(Serialize, ts_rs::TS)]
#[serde(rename_all = "snake_case")]
pub enum BlocklistOrigin {
    SourceSnapshot,
    FailedDownload,
}
/// What a failed download keeps searches from taking.
#[derive(Clone, Copy, Serialize, ts_rs::TS)]
#[serde(rename_all = "snake_case")]
pub enum BlocklistScope {
    /// Every release with this title, from any indexer.
    Title,
    /// Every release with this title from the indexer it came from. Only a saved failure policy
    /// blocks the title at the others.
    TitleFromIndexer,
    /// Only this release from the indexer it came from.
    Release,
}
#[derive(Serialize, ts_rs::TS)]
pub struct BlocklistFailure {
    /// The user marked it, rather than the download client reporting it.
    pub manual: bool,
    pub scope: BlocklistScope,
    pub indexer: Option<String>,
}
#[derive(Serialize, ts_rs::TS)]
pub struct BlocklistEntry {
    pub id: BlocklistIdentity,
    pub origin: BlocklistOrigin,
    pub target: BlocklistTarget,
    pub occurred_at: String,
    pub published_at: Option<String>,
    pub source_title: String,
    pub protocol: Option<BlocklistProtocol>,
    pub size_bytes: Option<i64>,
    pub quality: Option<crate::media_files::FileQuality>,
    pub languages: Option<Vec<i64>>,
    pub library_title: String,
    pub episode_titles: Vec<String>,
    pub language_names: Vec<&'static str>,
    pub custom_formats: Option<Vec<String>>,
    /// Only for downloads that failed here.
    pub failure: Option<BlocklistFailure>,
}
#[derive(Clone, Copy, Default, Deserialize, ts_rs::TS)]
#[serde(rename_all = "snake_case")]
pub enum BlocklistSort {
    #[default]
    Date,
    SourceTitle,
    Quality,
    Languages,
    SizeBytes,
    PublishedAt,
    // V3-only keys; keep the native query and generated client unchanged.
    #[serde(skip)]
    #[ts(skip)]
    Indexer,
    #[serde(skip)]
    #[ts(skip)]
    Title,
}
#[derive(Clone, Copy, Default, Deserialize, ts_rs::TS)]
#[serde(rename_all = "lowercase")]
pub enum BlocklistSortDirection {
    Asc,
    #[default]
    Desc,
}
#[derive(Clone, Deserialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
#[ts(optional_fields)]
pub struct BlocklistQuery {
    pub media_type: Option<MediaDomain>,
    pub series_ids: Option<String>,
    pub movie_ids: Option<String>,
    pub protocols: Option<String>,
    pub q: Option<String>,
    #[serde(default)]
    #[ts(as = "Option<BlocklistSort>", optional)]
    pub sort: BlocklistSort,
    #[serde(default)]
    #[ts(as = "Option<BlocklistSortDirection>", optional)]
    pub sort_direction: BlocklistSortDirection,
    #[serde(default = "page_size")]
    #[ts(as = "Option<u16>", optional)]
    pub limit: u16,
    #[serde(default)]
    #[ts(as = "Option<u32>", optional)]
    pub offset: u32,
}
fn page_size() -> u16 {
    50
}
#[derive(Deserialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
pub struct BlocklistRemoval {
    pub ids: Vec<BlocklistIdentity>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Empty {}
pub fn router(db: Arc<Database>) -> Router {
    Router::new()
        .route("/api/v1/blocklist", get(list))
        .route("/api/v1/blocklist/bulk", delete(remove_bulk))
        .route(
            "/api/v1/blocklist/{application}/{fingerprint}/{source_id}",
            delete(remove_one),
        )
        .route(
            "/api/v1/blocklist/failures/{receipt_id}",
            delete(remove_failure),
        )
        .layer(DefaultBodyLimit::max(32 * 1024))
        .with_state(db)
}
fn ids(raw: &str) -> Result<Vec<Value>> {
    if raw.len() > 1800 {
        return Err(bad());
    }
    let mut ids = BTreeSet::new();
    for part in raw.split(',') {
        if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
            return Err(bad());
        }
        let id = part.parse::<i64>().map_err(|_| bad())?;
        if !(1..=MAX_ID).contains(&id) || !ids.insert(id) || ids.len() > 100 {
            return Err(bad());
        }
    }
    Ok(ids.into_iter().map(Value::Integer).collect())
}
fn predicate(q: &BlocklistQuery) -> Result<(String, Vec<Value>)> {
    if q.offset > 100_000
        || q.series_ids.is_some()
            && (q.movie_ids.is_some() || q.media_type != Some(MediaDomain::Tv))
        || q.movie_ids.is_some() && q.media_type != Some(MediaDomain::Movies)
    {
        return Err(bad());
    }
    let mut conditions = vec![];
    let mut values = vec![];
    if let Some(media) = q.media_type {
        conditions.push("media_type=?".into());
        values.push(Value::Text(
            match media {
                MediaDomain::Tv => "tv",
                MediaDomain::Movies => "movies",
            }
            .into(),
        ));
    }
    for (column, raw) in [("series_id", &q.series_ids), ("movie_id", &q.movie_ids)] {
        if let Some(raw) = raw {
            let selected = ids(raw)?;
            conditions.push(format!(
                "{column} IN ({})",
                vec!["?"; selected.len()].join(",")
            ));
            values.extend(selected)
        }
    }
    if let Some(raw) = &q.protocols {
        if raw.len() > 32 {
            return Err(bad());
        }
        let mut protocols = BTreeSet::new();
        for word in raw.split(',') {
            let value = match word {
                "unknown" => 0,
                "usenet" => 1,
                "torrent" => 2,
                _ => return Err(bad()),
            };
            if !protocols.insert(value) {
                return Err(bad());
            }
        }
        conditions.push(format!(
            "protocol IN ({})",
            vec!["?"; protocols.len()].join(",")
        ));
        values.extend(protocols.into_iter().map(Value::Integer));
    }
    if let Some(raw) = &q.q {
        if raw.chars().count() > 120 || raw.chars().any(char::is_control) {
            return Err(bad());
        }
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            // libSQL LOWER folds ASCII only. Preserve non-ASCII case on both sides.
            let escaped = trimmed
                .to_ascii_lowercase()
                .replace('\\', "\\\\")
                .replace('%', "\\%")
                .replace('_', "\\_");
            let pattern = format!("%{escaped}%");
            conditions.push(
                "(LOWER(b.source_title) LIKE ? ESCAPE '\\' \
                 OR (b.media_type='tv' AND EXISTS (SELECT 1 FROM series s WHERE s.id=b.series_id AND LOWER(s.title) LIKE ? ESCAPE '\\')) \
                 OR (b.media_type='movies' AND EXISTS (SELECT 1 FROM movies m JOIN movie_metadata md ON md.id=m.metadata_id WHERE m.id=b.movie_id AND LOWER(md.title) LIKE ? ESCAPE '\\')) \
                 OR (b.application='native' AND EXISTS (SELECT 1 FROM rss_candidates rc JOIN providers p ON p.id=rc.indexer_id WHERE rc.id=b.fingerprint AND LOWER(p.name) LIKE ? ESCAPE '\\')))"
                    .into(),
            );
            for _ in 0..4 {
                values.push(Value::Text(pattern.clone()));
            }
        }
    }
    Ok((
        if conditions.is_empty() {
            String::new()
        } else {
            format!("WHERE {}", conditions.join(" AND "))
        },
        values,
    ))
}
fn timestamp(raw: String) -> Result<String> {
    let value = chrono::NaiveDateTime::parse_from_str(&raw, "%Y-%m-%d %H:%M:%S%.f")
        .map_err(|_| storage())?
        .and_utc();
    if crate::history::canonical_timestamp(&value).as_deref() != Some(raw.as_str()) {
        return Err(storage());
    }
    Ok(value.to_rfc3339_opts(chrono::SecondsFormat::AutoSi, true))
}
/// Identities, filters and sort keys of both kinds of entry. A failure keeps its receipt in
/// `fingerprint`. The casts give both halves the same affinity, which lets a page read imported
/// records in index order instead of sorting all of them.
const SOURCE: &str = "(SELECT application,fingerprint,source_id,media_type,series_id,movie_id,occurred_at,source_title,protocol FROM blocklist_entries
 UNION ALL SELECT CAST('native' AS TEXT),r.id,CAST(0 AS INTEGER),r.media_type,r.series_id,r.movie_id,CAST(datetime(f.failed_at,'unixepoch') AS TEXT),r.title,
  CAST((SELECT CASE i.protocol WHEN 'usenet' THEN 1 ELSE 2 END FROM providers p JOIN provider_implementations i ON i.implementation=p.implementation WHERE p.id=r.client_id) AS INTEGER)
 FROM download_failures f JOIN rss_candidates r ON r.id=f.candidate_id WHERE f.allowed_at IS NULL
 UNION ALL SELECT CAST('history' AS TEXT),sf.id,CAST(0 AS INTEGER),sf.media_type,sf.series_id,sf.movie_id,CAST(datetime(sf.failed_at,'unixepoch') AS TEXT),sf.source_title,CAST(0 AS INTEGER)
 FROM snapshot_history_failures sf WHERE sf.allowed_at IS NULL)";
const SOURCE_FIELDS: &str = "(SELECT application,fingerprint,source_id,media_type,series_id,movie_id,occurred_at,source_title,protocol,quality_id,languages_json,size,published_at FROM blocklist_entries
 UNION ALL SELECT CAST('native' AS TEXT),r.id,CAST(0 AS INTEGER),r.media_type,r.series_id,r.movie_id,CAST(datetime(f.failed_at,'unixepoch') AS TEXT),r.title,
  CAST((SELECT CASE i.protocol WHEN 'usenet' THEN 1 ELSE 2 END FROM providers p JOIN provider_implementations i ON i.implementation=p.implementation WHERE p.id=r.client_id) AS INTEGER),
  r.release_quality_id,json_extract(r.comparison_facts_json,'$.languages'),coalesce(r.size_bytes,json_extract(r.comparison_facts_json,'$.size')),r.release_published_at
 FROM download_failures f JOIN rss_candidates r ON r.id=f.candidate_id WHERE f.allowed_at IS NULL
 UNION ALL SELECT CAST('history' AS TEXT),sf.id,CAST(0 AS INTEGER),sf.media_type,sf.series_id,sf.movie_id,CAST(datetime(sf.failed_at,'unixepoch') AS TEXT),sf.source_title,CAST(0 AS INTEGER),
  sf.quality_id,sf.languages_json,NULL,NULL
 FROM snapshot_history_failures sf WHERE sf.allowed_at IS NULL)";

async fn failure(
    c: &Connection,
    row: &libsql::Row,
) -> Result<(
    BlocklistIdentity,
    BlocklistTarget,
    BlocklistFailure,
    Vec<String>,
)> {
    let source = row.get::<String>(0)?;
    let receipt = row.get::<String>(1)?;
    let mut episode_titles = vec![];
    let target = match row.get::<String>(3)?.as_str() {
        "tv" => {
            let sql = if source == "history" {
                "SELECT sf.episode_id,e.title FROM snapshot_history_failures sf JOIN episodes e ON e.id=sf.episode_id WHERE sf.id=? ORDER BY sf.episode_id LIMIT 10001"
            } else {
                "SELECT episode_id,e.title FROM rss_candidate_episodes r JOIN episodes e ON e.id=r.episode_id WHERE candidate_id=? ORDER BY episode_id LIMIT 10001"
            };
            let mut episodes = c.query(sql, [receipt.as_str()]).await?;
            let mut episode_ids = vec![];
            while let Some(row) = episodes.next().await? {
                if episode_ids.len() == 10000 {
                    return Err(limit());
                }
                episode_ids.push(positive(row.get(0)?)?);
                episode_titles.push(row.get(1)?);
            }
            BlocklistTarget::Tv {
                series_id: positive(row.get(4)?)?,
                episode_ids,
            }
        }
        "movies" => BlocklistTarget::Movies {
            movie_id: positive(row.get(5)?)?,
        },
        _ => return Err(storage()),
    };
    Ok((
        BlocklistIdentity::Failure(BlocklistFailureIdentity {
            receipt_id: Uuid::parse_str(&receipt).map_err(|_| storage())?,
        }),
        target,
        BlocklistFailure {
            manual: row.get::<i64>(14)? == 1,
            scope: match row.get::<i64>(15)? {
                0 => BlocklistScope::Release,
                1 => BlocklistScope::TitleFromIndexer,
                _ => BlocklistScope::Title,
            },
            indexer: row.get(16)?,
        },
        episode_titles,
    ))
}

async fn snapshot(
    c: &Connection,
    row: &libsql::Row,
) -> Result<(BlocklistIdentity, BlocklistTarget, Vec<String>)> {
    let app = match row.get::<String>(0)?.as_str() {
        "sonarr" => Application::Sonarr,
        "radarr" => Application::Radarr,
        _ => return Err(storage()),
    };
    let id = BlocklistSnapshotIdentity {
        application: app,
        fingerprint: row.get(1)?,
        source_id: row.get(2)?,
    };
    id.validate().map_err(|_| storage())?;
    let mut episode_titles = vec![];
    let target = match row.get::<String>(3)?.as_str() {
        "tv" => {
            let series_id = positive(row.get(4)?)?;
            let mut episodes=c.query("SELECT episode_id,e.title FROM blocklist_episodes b JOIN episodes e ON e.id=b.episode_id WHERE application=? AND fingerprint=? AND source_id=? ORDER BY episode_id LIMIT 10001",params![application(app),id.fingerprint.clone(),id.source_id]).await?;
            let mut episode_ids = vec![];
            while let Some(row) = episodes.next().await? {
                if episode_ids.len() == 10000 {
                    return Err(limit());
                }
                episode_ids.push(positive(row.get(0)?)?);
                episode_titles.push(row.get(1)?);
            }
            BlocklistTarget::Tv {
                series_id,
                episode_ids,
            }
        }
        "movies" => BlocklistTarget::Movies {
            movie_id: positive(row.get(5)?)?,
        },
        _ => return Err(storage()),
    };
    Ok((BlocklistIdentity::Snapshot(id), target, episode_titles))
}

async fn entry(c: &Connection, row: libsql::Row) -> Result<BlocklistEntry> {
    let (id, target, origin, failure, episode_titles) =
        if matches!(row.get::<String>(0)?.as_str(), "native" | "history") {
            let (id, target, details, titles) = failure(c, &row).await?;
            (
                id,
                target,
                BlocklistOrigin::FailedDownload,
                Some(details),
                titles,
            )
        } else {
            let (id, target, titles) = snapshot(c, &row).await?;
            (id, target, BlocklistOrigin::SourceSnapshot, None, titles)
        };
    let revision = row
        .get::<Option<String>>(12)?
        .map(|s| serde_json::from_str(&s).map_err(|_| storage()))
        .transpose()?;
    let quality = row
        .get::<Option<i64>>(11)?
        .map(|quality_id| crate::media_files::FileQuality {
            quality_id,
            revision,
        });
    let protocol = match row.get::<Option<i64>>(9)? {
        None => None,
        Some(0) => Some(BlocklistProtocol::Unknown),
        Some(1) => Some(BlocklistProtocol::Usenet),
        Some(2) => Some(BlocklistProtocol::Torrent),
        _ => return Err(storage()),
    };
    Ok(BlocklistEntry {
        id,
        origin,
        target,
        occurred_at: timestamp(row.get(6)?)?,
        published_at: row.get::<Option<String>>(7)?.map(timestamp).transpose()?,
        source_title: row.get(8)?,
        protocol,
        size_bytes: row.get(10)?,
        quality,
        languages: row
            .get::<Option<String>>(13)?
            .map(|s| serde_json::from_str(&s).map_err(|_| storage()))
            .transpose()?,
        library_title: String::new(),
        episode_titles,
        language_names: vec![],
        custom_formats: None,
        failure,
    })
}
async fn describe(
    c: &Connection,
    item: &mut BlocklistEntry,
    saved: Option<String>,
    catalogs: &mut [Option<Vec<crate::custom_formats::Format>>; 2],
) -> Result<()> {
    use crate::{custom_formats as formats, search::parser};
    let (media, id, sql) = match item.target {
        BlocklistTarget::Tv { series_id, .. } => (
            MediaDomain::Tv,
            series_id,
            "SELECT title,original_language FROM series WHERE id=?",
        ),
        BlocklistTarget::Movies { movie_id } => (
            MediaDomain::Movies,
            movie_id,
            "SELECT d.title,d.original_language FROM movies m JOIN movie_metadata d ON d.id=m.metadata_id WHERE m.id=?",
        ),
    };
    let row = c
        .query(sql, [id])
        .await?
        .next()
        .await?
        .ok_or_else(storage)?;
    item.library_title = row.get(0)?;
    let original = row.get(1)?;
    let tv = matches!(media, MediaDomain::Tv);
    let catalog = &mut catalogs[usize::from(tv)];
    if catalog.is_none() {
        *catalog = Some(formats::catalog(c, media).await.map_err(|_| storage())?);
    }
    let formats = catalog.as_deref().unwrap_or_default();
    let saved = saved
        .as_deref()
        .map(serde_json::from_str::<formats::Evidence>)
        .transpose()
        .map_err(|_| storage())?;
    let parsed = if saved.is_none() && (!formats.is_empty() || item.languages.is_none()) {
        parser::parse(&item.source_title, tv).ok()
    } else {
        None
    };
    let mut facts = saved.or_else(|| {
        parsed
            .as_ref()
            .map(|p| formats::parsed(&item.source_title, p, tv, item.size_bytes.map(|n| n as u64)))
    });
    // A snapshot may have no parseable numbering/year while still carrying title,
    // language, quality and size evidence for the matcher.
    if facts.is_none() && !formats.is_empty() {
        facts = Some(formats::Evidence {
            version: 1,
            revision: None,
            title: item.source_title.clone(),
            filename: None,
            languages: None,
            release_group: parser::release_group(&item.source_title, tv).map(str::to_owned),
            indexer_flags: None,
            release_type: None,
            size: item.size_bytes.and_then(|n| n.try_into().ok()),
            year: None,
            edition: None,
            source: 0,
            resolution: 0,
            modifier: 0,
        });
    }
    if let Some(ids) = &item.languages {
        if let Some(facts) = &mut facts {
            facts.languages = Some(ids.iter().map(|&id| id as i32).collect());
        }
    } else if let Some(ids) = facts.as_ref().and_then(|f| f.languages.as_ref()) {
        item.languages = Some(ids.iter().copied().map(i64::from).collect());
    }
    if let Some(ids) = &item.languages {
        let choices = crate::languages::language_choices(media);
        item.language_names = ids
            .iter()
            .map(|&id| {
                choices
                    .iter()
                    .find(|(i, _)| i64::from(*i) == id)
                    .map_or("Unknown", |(_, name)| *name)
            })
            .collect();
    }
    if formats.is_empty() {
        item.custom_formats = Some(vec![]);
    } else if let Some(mut facts) = facts {
        if let Some(quality) = &item.quality {
            if let Some(q) = c.query("SELECT source,resolution,modifier FROM quality_definitions WHERE media_type=? AND quality_id=?",params![crate::search::domain(media),quality.quality_id]).await?.next().await? {
                (facts.source,facts.resolution,facts.modifier) = formats::structured_quality(&q.get::<String>(0)?,q.get(1)?,q.get::<Option<String>>(2)?.as_deref(),tv).map_err(|_| storage())?;
            }
        } else if let Some(p) = parsed {
            formats::populate_quality(c, &mut facts, p.quality_name.as_deref(), tv)
                .await
                .map_err(|_| storage())?;
        }
        // Missing or unsupported evidence must not prevent inspecting or removing a release.
        if let Ok(score) = formats::score(formats, media, facts, original, vec![], false).await {
            item.custom_formats = Some(
                formats
                    .iter()
                    .filter(|f| score.format_ids.contains(&f.id))
                    .map(|f| f.definition.name.clone())
                    .collect(),
            );
        }
    }
    Ok(())
}

pub(crate) fn page_sql(
    predicate: &str,
    sort: &BlocklistSort,
    direction: &BlocklistSortDirection,
) -> String {
    let title;
    let column = match sort {
        BlocklistSort::Date => "occurred_at",
        BlocklistSort::SourceTitle => "source_title",
        BlocklistSort::Quality => "quality_id",
        BlocklistSort::Languages => "languages_json",
        BlocklistSort::SizeBytes => "size",
        BlocklistSort::PublishedAt => "published_at",
        BlocklistSort::Indexer => {
            "CASE WHEN b.application='native' THEN (SELECT p.name FROM rss_candidates r JOIN providers p ON p.id=r.indexer_id WHERE r.id=b.fingerprint) ELSE '' END COLLATE NOCASE"
        }
        BlocklistSort::Title => {
            let sort = crate::library::sort_title_sql("title");
            title = format!(
                "CASE WHEN b.media_type='tv' THEN (SELECT {sort} FROM series WHERE id=b.series_id) ELSE (SELECT {sort} FROM movies m JOIN movie_metadata md ON md.id=m.metadata_id WHERE m.id=b.movie_id) END"
            );
            &title
        }
    };
    let direction = match direction {
        BlocklistSortDirection::Asc => "ASC",
        BlocklistSortDirection::Desc => "DESC",
    };
    // Sort/page compact identities before loading quality, languages and episode sets.
    let page = format!("ORDER BY sort_key {direction},application,fingerprint,source_id DESC");
    let source = match sort {
        BlocklistSort::Quality
        | BlocklistSort::Languages
        | BlocklistSort::SizeBytes
        | BlocklistSort::PublishedAt => SOURCE_FIELDS,
        _ => SOURCE,
    };
    format!(
        "WITH selected AS (SELECT application,fingerprint,source_id,{column} AS sort_key,occurred_at,protocol FROM {source} b {predicate} {page} LIMIT ? OFFSET ?)
         SELECT e.application AS application,e.fingerprint AS fingerprint,e.source_id AS source_id,e.media_type,e.series_id,e.movie_id,e.occurred_at,e.published_at,e.source_title,e.protocol,e.size,e.quality_id,e.quality_revision_json,e.languages_json,NULL,NULL,NULL,s.sort_key AS sort_key,NULL AS facts
         FROM selected s CROSS JOIN blocklist_entries e ON e.application=s.application AND e.fingerprint=s.fingerprint AND e.source_id=s.source_id
         UNION ALL SELECT s.application,s.fingerprint,s.source_id,r.media_type,r.series_id,r.movie_id,s.occurred_at,r.release_published_at,r.title,s.protocol,
         coalesce(r.size_bytes,json_extract(r.comparison_facts_json,'$.size')),r.release_quality_id,json_extract(r.comparison_facts_json,'$.revision.value'),json_extract(r.comparison_facts_json,'$.languages'),
         f.manual,f.blocklisted*(1+(f.policy_revision IS NOT NULL)),(SELECT name FROM providers WHERE id=r.indexer_id),s.sort_key,r.comparison_facts_json
         FROM selected s CROSS JOIN download_failures f ON f.candidate_id=s.fingerprint CROSS JOIN rss_candidates r ON r.id=f.candidate_id WHERE s.application='native'
        UNION ALL SELECT s.application,s.fingerprint,s.source_id,sf.media_type,sf.series_id,sf.movie_id,s.occurred_at,NULL,sf.source_title,s.protocol,
         NULL,sf.quality_id,sf.quality_revision_json,sf.languages_json,
         1,2,NULL,s.sort_key,NULL
         FROM selected s CROSS JOIN snapshot_history_failures sf ON sf.id=s.fingerprint WHERE s.application='history'
         {page}"
    )
}
/// Bytes one V3 page may hold before it is rendered.
const MAX_RANGE_BYTES: usize = 64 * 1024 * 1024;

/// One V3 page, up to the caller's own limit, from one snapshot.
pub(crate) async fn read_page(
    db: Arc<Database>,
    query: BlocklistQuery,
) -> std::result::Result<ApiPage<BlocklistEntry>, axum::response::Response> {
    read(db, query, MAX_RANGE_BYTES)
        .await
        .map(|page| page.0)
        .map_err(axum::response::IntoResponse::into_response)
}

async fn list(
    State(db): State<Arc<Database>>,
    query: std::result::Result<Query<BlocklistQuery>, QueryRejection>,
) -> Result<Json<ApiPage<BlocklistEntry>>> {
    let q = query.map_err(|_| bad())?.0;
    if !(1..=100).contains(&q.limit) {
        return Err(bad());
    }
    read(db, q, MAX_BYTES).await
}

async fn read(
    db: Arc<Database>,
    q: BlocklistQuery,
    max_bytes: usize,
) -> Result<Json<ApiPage<BlocklistEntry>>> {
    let (predicate, values) = predicate(&q)?;
    tokio::time::timeout(Duration::from_secs(5), async {
        let c = db.connect().await.map_err(|_| storage())?;
        let tx = c
            .transaction_with_behavior(TransactionBehavior::ReadOnly)
            .await?;
        let total = tx
            .query(
                &format!("SELECT count(*) FROM {SOURCE} b {predicate}"),
                values.clone(),
            )
            .await?
            .next()
            .await?
            .ok_or_else(storage)?
            .get(0)?;
        if !(0..=MAX_ID).contains(&total) {
            return Err(storage());
        }
        let mut page_values = values;
        page_values.extend([
            Value::Integer(i64::from(q.limit)),
            Value::Integer(i64::from(q.offset)),
        ]);
        let mut rows = tx
            .query(
                &page_sql(&predicate, &q.sort, &q.sort_direction),
                page_values,
            )
            .await?;
        let mut items = vec![];
        let mut bytes = 0;
        let mut catalogs = [None, None];
        // Decode while the source cursor is positioned on this row: libSQL Rows share statement state.
        while let Some(row) = rows.next().await? {
            let saved = row.get(18)?;
            let mut item = entry(&tx, row).await?;
            describe(&tx, &mut item, saved, &mut catalogs).await?;
            bytes += serde_json::to_vec(&item).map_err(|_| storage())?.len();
            if bytes > max_bytes {
                return Err(limit());
            }
            items.push(item);
        }
        drop(rows);
        tx.commit().await?;
        let page = ApiPage {
            items,
            total,
            limit: q.limit,
            offset: q.offset,
        };
        if serde_json::to_vec(&page).map_err(|_| storage())?.len() > max_bytes {
            return Err(limit());
        }
        Ok(Json(page))
    })
    .await
    .map_err(|_| Error(StatusCode::SERVICE_UNAVAILABLE, "blocklist_timeout"))?
}
async fn remove_one(
    State(db): State<Arc<Database>>,
    Path((app, fingerprint, source_id)): Path<(String, String, String)>,
    q: std::result::Result<Query<Empty>, QueryRejection>,
) -> Result<StatusCode> {
    q.map_err(|_| bad())?;
    let application = match app.as_str() {
        "sonarr" => Application::Sonarr,
        "radarr" => Application::Radarr,
        _ => return Err(bad()),
    };
    if source_id.is_empty() || !source_id.bytes().all(|b| b.is_ascii_digit()) {
        return Err(bad());
    }
    remove(
        &db,
        vec![BlocklistIdentity::Snapshot(BlocklistSnapshotIdentity {
            application,
            fingerprint,
            source_id: source_id.parse().map_err(|_| bad())?,
        })],
    )
    .await
}
async fn remove_failure(
    State(db): State<Arc<Database>>,
    Path(receipt_id): Path<String>,
    q: std::result::Result<Query<Empty>, QueryRejection>,
) -> Result<StatusCode> {
    q.map_err(|_| bad())?;
    let receipt_id = Uuid::parse_str(&receipt_id).map_err(|_| bad())?;
    let id = BlocklistIdentity::Failure(BlocklistFailureIdentity { receipt_id });
    remove(&db, vec![id]).await
}
/// Let searches take the failed releases of one domain again, or one release. The failure itself
/// stays as it is: it still counts towards the daily limit, and the user can still ask for a
/// replacement. It does not hold its title.
pub(crate) async fn allow(
    c: &Connection,
    media: Option<&str>,
    receipt: Option<&str>,
) -> libsql::Result<u64> {
    let native = c
        .execute(
            "UPDATE download_failures SET allowed_at=unixepoch()
             WHERE allowed_at IS NULL AND (?2 IS NULL OR candidate_id=?2)
             AND (?1 IS NULL OR candidate_id IN (SELECT id FROM rss_candidates WHERE media_type=?1))",
            params![media, receipt],
        )
        .await?;
    let snapshot = c
        .execute(
            "UPDATE snapshot_history_failures SET allowed_at=unixepoch()
             WHERE allowed_at IS NULL AND (?2 IS NULL OR id=?2)
             AND (?1 IS NULL OR media_type=?1)",
            params![media, receipt],
        )
        .await?;
    Ok(native + snapshot)
}
async fn remove_bulk(
    State(db): State<Arc<Database>>,
    q: std::result::Result<Query<Empty>, QueryRejection>,
    input: std::result::Result<Json<BlocklistRemoval>, JsonRejection>,
) -> Result<StatusCode> {
    q.map_err(|_| bad())?;
    let ids = input.map_err(|_| bad())?.0.ids;
    if ids.len() > 100 {
        return Err(bad());
    }
    remove(&db, ids).await
}
pub(crate) const MAX_SCOPED_REMOVAL: usize = 1000;

pub(crate) async fn remove_scoped(
    db: &Database,
    ids: Vec<BlocklistIdentity>,
) -> std::result::Result<(), axum::response::Response> {
    remove(db, ids)
        .await
        .map(|_| ())
        .map_err(axum::response::IntoResponse::into_response)
}

async fn remove(db: &Database, ids: Vec<BlocklistIdentity>) -> Result<StatusCode> {
    if ids.is_empty() || ids.len() > MAX_SCOPED_REMOVAL {
        return Err(bad());
    }
    let mut unique = BTreeSet::new();
    let (mut snapshots, mut failures) = (vec![], BTreeSet::new());
    for id in &ids {
        match id {
            BlocklistIdentity::Snapshot(id) => snapshots.push(id),
            BlocklistIdentity::Failure(id) => {
                if !failures.insert(id.receipt_id.to_string()) {
                    return Err(bad());
                }
            }
        }
    }
    for id in &snapshots {
        id.validate()?;
        if !unique.insert((application(id.application), &id.fingerprint, id.source_id)) {
            return Err(bad());
        }
    }
    tokio::time::timeout(Duration::from_secs(5),async{
        let c=db.connect().await.map_err(|_|storage())?;let tx=c.transaction_with_behavior(TransactionBehavior::Immediate).await?;
        let outcome=async{
            let mut removed=0;
            for id in &failures {
                let exists = tx
                    .query(
                        "SELECT 1 FROM download_failures WHERE candidate_id=?1
                         UNION ALL SELECT 1 FROM snapshot_history_failures WHERE id=?1 LIMIT 1",
                        [id.as_str()],
                    )
                    .await?
                    .next()
                    .await?
                    .is_some();
                if !exists {
                    return Err(Error(StatusCode::NOT_FOUND, "blocklist_not_found"));
                }
                removed += allow(&tx, None, Some(id)).await?;
            }
            let mut active=vec![];
            for id in snapshots {
                let row=tx.query("SELECT removed_at FROM snapshot_blocklist WHERE application=? AND fingerprint=? AND source_id=?",params![application(id.application),id.fingerprint.clone(),id.source_id]).await?.next().await?.ok_or(Error(StatusCode::NOT_FOUND,"blocklist_not_found"))?;
                if row.get::<Option<String>>(0)?.is_none(){active.push(id)}
            }
            for id in active {
                let changed=tx.execute("DELETE FROM blocklist_entries WHERE application=? AND fingerprint=? AND source_id=?",params![application(id.application),id.fingerprint.clone(),id.source_id]).await?;
                if changed!=1{return Err(Error(StatusCode::CONFLICT,"blocklist_state_conflict"))}removed+=1;
            }Ok(removed)
        }.await;
        match outcome{
            Ok(removed)=>{tx.commit().await?;eprintln!("event=blocklist_removed requested={} removed={removed}",ids.len());Ok(StatusCode::NO_CONTENT)},
            Err(error)=>{tx.rollback().await?;Err(error)}
        }
    }).await.map_err(|_|Error(StatusCode::SERVICE_UNAVAILABLE,"blocklist_timeout"))?
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn public_target_ids_reject_values_outside_javascript_integer_range() {
        assert!(positive(-1).is_err());
        assert!(positive(0).is_err());
        assert!(positive(MAX_ID + 1).is_err());
        assert_eq!(positive(MAX_ID).unwrap(), MAX_ID);
    }
}
