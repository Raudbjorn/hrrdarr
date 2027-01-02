//! Native grabs, failures, blocked and finished imports, file deletions and provenance-tagged
//! source events; none of them proves completed cleanup.
use crate::{
    api::{ApiErrorEnvelope, ApiPage, MediaDomain},
    commands::names::TargetName,
    db::{Database, MediaTarget},
};
use axum::{
    Json, Router,
    extract::{Query, State, rejection::QueryRejection},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::get,
};
use chrono::{DateTime, Datelike, NaiveDateTime, Utc};
use libsql::{TransactionBehavior, Value};
use serde::{Deserialize, Serialize};
use std::{sync::Arc, time::Duration};
use uuid::Uuid;
const MAX_INTEGER: i64 = 9007199254740991;
const MAX_RESPONSE_BYTES: usize = 1024 * 1024;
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
            "event=history_storage_error kind={:?}",
            std::mem::discriminant(&error)
        );
        storage()
    }
}
fn bad() -> Error {
    Error(StatusCode::BAD_REQUEST, "invalid_history_query")
}
fn storage() -> Error {
    Error(StatusCode::INTERNAL_SERVER_ERROR, "history_storage_error")
}
#[derive(Clone, Copy, PartialEq, Eq, Deserialize, ts_rs::TS)]
#[serde(rename_all = "snake_case")]
pub enum HistoryOrigin {
    NativeImport,
    NativeDeletion,
    NativeGrab,
    NativeFailure,
    NativeRename,
    NativeIgnored,
    NativeBlocked,
    SourceSnapshot,
}
#[derive(Clone, Default, Deserialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
#[ts(optional_fields)]
pub struct HistoryQuery {
    pub media_type: Option<MediaDomain>,
    pub episode_id: Option<i64>,
    pub movie_id: Option<i64>,
    pub series_id: Option<i64>,
    pub season: Option<i64>,
    pub from: Option<String>,
    pub to: Option<String>,
    pub origin: Option<HistoryOrigin>,
    pub source_event: Option<SourceHistoryEventType>,
    pub quality_id: Option<i64>,
    pub language_id: Option<i64>,
    pub oldest_first: Option<bool>,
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
#[derive(Serialize, ts_rs::TS)]
#[serde(rename_all = "snake_case")]
pub enum HistoryEventType {
    FileImported,
}
#[derive(Serialize, ts_rs::TS)]
pub struct HistoricalFile {
    pub media_type: MediaDomain,
    pub id: i64,
}
#[derive(Serialize, ts_rs::TS)]
pub struct NativeHistoryEvent {
    pub id: Uuid,
    pub event_type: HistoryEventType,
    pub target: MediaTarget,
    pub file: HistoricalFile,
    pub source: String,
    pub destination: String,
    pub size_bytes: i64,
    /// Null for a hardlink, whose contents an import does not read.
    pub sha256: Option<String>,
    pub imported_at: String,
    /// The user chose to import the file although the profile refused it.
    pub import_anyway: bool,
}
#[derive(Serialize, ts_rs::TS)]
#[serde(rename_all = "snake_case")]
pub enum DeletionEventType {
    FileDeleted,
}
#[derive(Serialize, ts_rs::TS)]
#[serde(rename_all = "snake_case")]
pub enum DeletionReason {
    // An explicit file deletion request.
    Manual,
    // An import replaced the file and moved the original into the domain's recycle bin.
    Upgrade,
}
/// One explicit file deletion (reason `manual`) or upgrade recycle (reason `upgrade`) as it
/// affected one target; a shared multi-episode file yields one event per detached episode, all
/// with the same `deletion_id` (the upgrade recycle journal ID for reason `upgrade`).
#[derive(Serialize, ts_rs::TS)]
pub struct NativeDeletionEvent {
    pub id: Uuid,
    pub deletion_id: Uuid,
    pub event_type: DeletionEventType,
    pub reason: DeletionReason,
    pub target: MediaTarget,
    pub file: HistoricalFile,
    pub path: String,
    // Where the file was moved; null for permanent deletion or an already-missing file.
    pub recycle_path: Option<String>,
    pub deleted_at: String,
}
/// One retained native download receipt: an observed, hash-claimed grab pinned
/// to the client revision, refresh command and failure policy that authorized it.
/// `failed_at` is set only on the `native_failure` origin; the matching
/// `native_grab` event keeps the original observation instant.
#[derive(Serialize, ts_rs::TS)]
pub struct NativeReceiptEvent {
    pub receipt_id: Uuid,
    pub client_id: Uuid,
    pub client_revision: i64,
    pub target: MediaTarget,
    pub hash: String,
    pub title: String,
    pub command_id: Option<Uuid>,
    pub policy_revision: Option<i64>,
    pub observed_at: String,
    pub failed_at: Option<String>,
    pub can_mark_failed: bool,
    /// The client stopped listing the job. Nothing says that it failed.
    pub vanished: bool,
    /// The client never confirmed the grab, and the user released the title.
    pub released: bool,
    /// Null once the indexer or client has been deleted.
    pub indexer: Option<String>,
    pub client: Option<String>,
}
/// A finished download that waits because it could not be imported. This is its current state:
/// the event goes away once the download is imported or dismissed.
#[derive(Serialize, ts_rs::TS)]
pub struct NativeBlockedEvent {
    #[serde(flatten)]
    pub receipt: NativeReceiptEvent,
    pub blocked_at: String,
    pub error_code: String,
    pub reasons: Vec<String>,
}
#[derive(Serialize, ts_rs::TS)]
pub struct NativeRenameEvent {
    pub version: i64,
    pub id: i64,
    pub target: MediaTarget,
    pub title: String,
    pub occurred_at: String,
    pub old_path: String,
    pub new_path: String,
    pub folder: bool,
    #[serde(skip)]
    #[ts(skip)]
    pub(crate) root: String,
}
#[derive(Serialize, ts_rs::TS)]
pub struct NativeIgnoredEvent {
    pub version: i64,
    pub id: i64,
    pub target: MediaTarget,
    pub title: String,
    pub occurred_at: String,
    pub receipt_id: Uuid,
    pub download_id: String,
    pub release_title: String,
    pub reason: String,
}
#[derive(Serialize, ts_rs::TS)]
#[serde(tag = "origin", rename_all = "snake_case")]
pub enum HistoryEvent {
    NativeImport(NativeHistoryEvent),
    SourceSnapshot(SourceHistoryEvent),
    NativeDeletion(NativeDeletionEvent),
    NativeGrab(NativeReceiptEvent),
    NativeFailure(NativeReceiptEvent),
    NativeBlocked(NativeBlockedEvent),
    NativeRename(NativeRenameEvent),
    NativeIgnored(NativeIgnoredEvent),
}
impl HistoryEvent {
    pub(crate) fn target(&self) -> &MediaTarget {
        match self {
            Self::NativeImport(e) => &e.target,
            Self::SourceSnapshot(e) => &e.target,
            Self::NativeDeletion(e) => &e.target,
            Self::NativeRename(e) => &e.target,
            Self::NativeIgnored(e) => &e.target,
            Self::NativeGrab(e) | Self::NativeFailure(e) => &e.target,
            Self::NativeBlocked(e) => &e.receipt.target,
        }
    }
}
#[derive(Serialize, ts_rs::TS)]
pub struct NamedHistoryEvent {
    #[serde(flatten)]
    pub event: HistoryEvent,
    /// Null when the target is no longer in the library.
    pub target_name: Option<TargetName>,
    pub release_facts: HistoryReleaseFacts,
}

#[derive(Serialize, ts_rs::TS)]
pub struct HistoryReleaseFacts {
    quality: Option<String>,
    languages: Option<Vec<String>>,
    custom_formats: Option<Vec<String>>,
    release_group: Option<String>,
}
#[derive(Serialize, ts_rs::TS)]
pub struct SourceHistoryIdentity {
    pub application: crate::snapshots::Application,
    pub fingerprint: String,
    pub source_id: i64,
}
#[derive(Clone, Copy, Deserialize, Serialize, ts_rs::TS)]
#[serde(rename_all = "snake_case")]
pub enum SourceHistoryEventType {
    Grabbed,
    SeriesFolderImported,
    DownloadFolderImported,
    DownloadFailed,
    FileDeleted,
    FileRenamed,
    DownloadIgnored,
    MovieFolderImported,
}
#[derive(Serialize, ts_rs::TS)]
pub struct SourceHistoryEvent {
    pub id: SourceHistoryIdentity,
    pub event_type: SourceHistoryEventType,
    pub source_event_type: i64,
    pub target: MediaTarget,
    pub occurred_at: String,
    pub source_title: Option<String>,
    pub download_id: Option<String>,
    pub quality: Option<crate::media_files::FileQuality>,
    pub languages: Option<Vec<i64>>,
}
/// Storage and query bounds share one canonical representation. Trailing fractional zeroes
/// would otherwise make equal instants compare differently in SQLite's text ordering.
pub(crate) fn canonical_timestamp(value: &DateTime<Utc>) -> Option<String> {
    if !(0..=9999).contains(&value.year()) || value.timestamp_subsec_nanos() >= 1_000_000_000 {
        return None;
    }
    let text = value.format("%Y-%m-%d %H:%M:%S%.f").to_string();
    Some(if text.contains('.') {
        text.trim_end_matches('0').trim_end_matches('.').to_string()
    } else {
        text
    })
}
fn date(raw: &str) -> Result<DateTime<Utc>> {
    if raw.len() > 40
        || raw.split_once('.').is_some_and(|(_, fraction)| {
            fraction.bytes().take_while(u8::is_ascii_digit).count() > 9
        })
    {
        return Err(bad());
    }
    let value = DateTime::parse_from_rfc3339(raw)
        .map_err(|_| bad())?
        .with_timezone(&Utc);
    if canonical_timestamp(&value).is_none() {
        return Err(bad());
    }
    Ok(value)
}
fn filter(q: &HistoryQuery, download: Option<String>) -> Result<(String, Vec<Value>)> {
    if !(1..=100).contains(&q.limit) || q.offset > 100_000 {
        return Err(bad());
    }
    if [q.episode_id, q.movie_id, q.series_id]
        .into_iter()
        .flatten()
        .any(|v| !(1..=MAX_INTEGER).contains(&v))
        || [q.season, q.quality_id, q.language_id]
            .into_iter()
            .flatten()
            .any(|v| !(0..=MAX_INTEGER).contains(&v))
        || (q
            .origin
            .is_some_and(|origin| origin != HistoryOrigin::SourceSnapshot)
            && (q.source_event.is_some() || q.quality_id.is_some() || q.language_id.is_some()))
    {
        return Err(bad());
    }
    let tv = q.episode_id.is_some() || q.series_id.is_some() || q.season.is_some();
    if (tv && (q.movie_id.is_some() || q.media_type == Some(MediaDomain::Movies)))
        || (q.movie_id.is_some() && q.media_type == Some(MediaDomain::Tv))
        || (q.season.is_some() && q.series_id.is_none())
    {
        return Err(bad());
    }
    let from = q.from.as_deref().map(date).transpose()?;
    let to = q.to.as_deref().map(date).transpose()?;
    if from.zip(to).is_some_and(|(from, to)| from >= to) {
        return Err(bad());
    }
    let mut conditions = Vec::new();
    let mut values = Vec::new();
    if let Some(media) = q.media_type {
        conditions.push("h.media_type=?".to_string());
        values.push(Value::Text(
            if media == MediaDomain::Tv {
                "episode"
            } else {
                "movie"
            }
            .into(),
        ));
    }
    if let Some(id) = download {
        conditions.push("h.download_id=? COLLATE NOCASE".into());
        values.push(Value::Text(id));
    }
    for (column, value) in [("h.episode_id", q.episode_id), ("h.movie_id", q.movie_id)] {
        if let Some(value) = value {
            conditions.push(format!("{column}=?"));
            values.push(Value::Integer(value));
        }
    }
    if let Some(series) = q.series_id {
        let mut sql =
            "EXISTS(SELECT 1 FROM episodes e WHERE e.id=h.episode_id AND e.series_id=?".to_string();
        values.push(Value::Integer(series));
        if let Some(season) = q.season {
            sql.push_str(" AND e.season=?");
            values.push(Value::Integer(season));
        }
        sql.push(')');
        conditions.push(sql);
    }
    for (comparison, value) in [(">=", from), ("<", to)] {
        if let Some(value) = value {
            conditions.push(format!("h.imported_at{comparison}?"));
            values.push(Value::Text(canonical_timestamp(&value).ok_or_else(bad)?));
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
fn positive(value: i64) -> Result<i64> {
    if (1..=MAX_INTEGER).contains(&value) {
        Ok(value)
    } else {
        Err(storage())
    }
}
fn native_event(row: libsql::Row) -> Result<NativeHistoryEvent> {
    let id = Uuid::parse_str(&row.get::<String>(0)?).map_err(|_| storage())?;
    let media = row.get::<String>(1)?;
    let (target, file) = match media.as_str() {
        "episode" => (
            MediaTarget::Episode(positive(row.get(2)?)?),
            HistoricalFile {
                media_type: MediaDomain::Tv,
                id: positive(row.get(4)?)?,
            },
        ),
        "movie" => (
            MediaTarget::Movie(positive(row.get(3)?)?),
            HistoricalFile {
                media_type: MediaDomain::Movies,
                id: positive(row.get(5)?)?,
            },
        ),
        _ => return Err(storage()),
    };
    let size_bytes = row.get::<i64>(8)?;
    if !(0..=MAX_INTEGER).contains(&size_bytes) {
        return Err(storage());
    }
    let raw = row.get::<String>(10)?;
    let timestamp =
        NaiveDateTime::parse_from_str(&raw, "%Y-%m-%d %H:%M:%S").map_err(|_| storage())?;
    if !(0..=9999).contains(&timestamp.year())
        || timestamp.format("%Y-%m-%d %H:%M:%S").to_string() != raw
    {
        return Err(storage());
    }
    Ok(NativeHistoryEvent {
        id,
        event_type: HistoryEventType::FileImported,
        target,
        file,
        source: row.get(6)?,
        destination: row.get(7)?,
        size_bytes,
        sha256: Some(row.get::<String>(9)?).filter(|v| v != crate::import::UNREAD_DIGEST),
        import_anyway: row.get(row.column_count() - 1)?,
        imported_at: timestamp
            .and_utc()
            .to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
    })
}

fn source_event(row: libsql::Row) -> Result<SourceHistoryEvent> {
    let application = match row.get::<String>(12)?.as_str() {
        "sonarr" => crate::snapshots::Application::Sonarr,
        "radarr" => crate::snapshots::Application::Radarr,
        _ => return Err(storage()),
    };
    let target = match row.get::<String>(1)?.as_str() {
        "episode" => MediaTarget::Episode(positive(row.get(2)?)?),
        "movie" => MediaTarget::Movie(positive(row.get(3)?)?),
        _ => return Err(storage()),
    };
    let raw = row.get::<String>(10)?;
    let timestamp = NaiveDateTime::parse_from_str(&raw, "%Y-%m-%d %H:%M:%S%.f")
        .map_err(|_| storage())?
        .and_utc();
    if canonical_timestamp(&timestamp).as_deref() != Some(raw.as_str()) {
        return Err(storage());
    }
    let event_type =
        serde_json::from_value(serde_json::Value::String(row.get(15)?)).map_err(|_| storage())?;
    let quality_id = row.get::<Option<i64>>(19)?;
    let revision = row
        .get::<Option<String>>(20)?
        .map(|value| serde_json::from_str(&value).map_err(|_| storage()))
        .transpose()?;
    let quality = quality_id.map(|quality_id| crate::media_files::FileQuality {
        quality_id,
        revision,
    });
    let languages = row
        .get::<Option<String>>(21)?
        .map(|value| serde_json::from_str(&value).map_err(|_| storage()))
        .transpose()?;
    Ok(SourceHistoryEvent {
        id: SourceHistoryIdentity {
            application,
            fingerprint: row.get(13)?,
            source_id: positive(row.get(14)?)?,
        },
        event_type,
        source_event_type: row.get(16)?,
        target,
        occurred_at: timestamp.to_rfc3339_opts(chrono::SecondsFormat::AutoSi, true),
        source_title: row.get(17)?,
        download_id: row.get(18)?,
        quality,
        languages,
    })
}
fn deletion_event(row: libsql::Row, reason: DeletionReason) -> Result<NativeDeletionEvent> {
    let id = Uuid::parse_str(&row.get::<String>(0)?).map_err(|_| storage())?;
    let (target, media_type) = match row.get::<String>(1)?.as_str() {
        "episode" => (
            MediaTarget::Episode(positive(row.get(2)?)?),
            MediaDomain::Tv,
        ),
        "movie" => (
            MediaTarget::Movie(positive(row.get(3)?)?),
            MediaDomain::Movies,
        ),
        _ => return Err(storage()),
    };
    let raw = row.get::<String>(10)?;
    let timestamp =
        NaiveDateTime::parse_from_str(&raw, "%Y-%m-%d %H:%M:%S").map_err(|_| storage())?;
    if !(0..=9999).contains(&timestamp.year())
        || timestamp.format("%Y-%m-%d %H:%M:%S").to_string() != raw
    {
        return Err(storage());
    }
    Ok(NativeDeletionEvent {
        id,
        deletion_id: Uuid::parse_str(&row.get::<String>(22)?).map_err(|_| storage())?,
        event_type: DeletionEventType::FileDeleted,
        reason,
        target,
        file: HistoricalFile {
            media_type,
            id: positive(row.get(23)?)?,
        },
        path: row.get(24)?,
        recycle_path: row.get(25)?,
        deleted_at: timestamp
            .and_utc()
            .to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
    })
}
fn epoch(seconds: i64) -> Result<String> {
    let time = DateTime::from_timestamp(seconds, 0).ok_or_else(storage)?;
    if !(0..=9999).contains(&time.year()) {
        return Err(storage());
    }
    Ok(time.to_rfc3339_opts(chrono::SecondsFormat::AutoSi, true))
}
fn receipt_event(row: libsql::Row, failed: bool) -> Result<NativeReceiptEvent> {
    let receipt_id = Uuid::parse_str(&row.get::<String>(26)?).map_err(|_| storage())?;
    let client_id = Uuid::parse_str(&row.get::<String>(27)?).map_err(|_| storage())?;
    let client_revision = positive(row.get(28)?)?;
    let target = match row.get::<String>(1)?.as_str() {
        "episode" => MediaTarget::Episode(positive(row.get(2)?)?),
        "movie" => MediaTarget::Movie(positive(row.get(3)?)?),
        _ => return Err(storage()),
    };
    let command_id = row
        .get::<Option<String>>(32)?
        .map(|raw| Uuid::parse_str(&raw))
        .transpose()
        .map_err(|_| storage())?;
    let policy_revision = row.get::<Option<i64>>(33)?.map(positive).transpose()?;
    let failed_at = if failed {
        Some(epoch(row.get::<Option<i64>>(34)?.ok_or_else(storage)?)?)
    } else {
        None
    };
    Ok(NativeReceiptEvent {
        receipt_id,
        client_id,
        client_revision,
        target,
        hash: row.get(29)?,
        title: row.get(30)?,
        command_id,
        policy_revision,
        observed_at: epoch(row.get(31)?)?,
        failed_at,
        vanished: failed && row.get(40)?,
        released: failed && row.get(41)?,
        can_mark_failed: !failed && command_id.is_some() && row.get(42)?,
        indexer: row.get(35)?,
        client: row.get(36)?,
    })
}
fn blocked_event(row: libsql::Row) -> Result<NativeBlockedEvent> {
    let blocked_at = epoch(row.get(37)?)?;
    let error_code = row.get(38)?;
    let reasons = serde_json::from_str(&row.get::<String>(39)?).map_err(|_| storage())?;
    Ok(NativeBlockedEvent {
        receipt: receipt_event(row, false)?,
        blocked_at,
        error_code,
        reasons,
    })
}
fn action_event(row: libsql::Row) -> Result<HistoryEvent> {
    // Action columns follow the optional receipt projection and precede import_anyway.
    let start = row.column_count() - 15;
    let id = positive(row.get(start)?)?;
    let version = row.get(start + 1)?;
    let target = match row.get::<String>(start + 2)?.as_str() {
        "episode" => MediaTarget::Episode(positive(row.get(start + 3)?)?),
        "movie" => MediaTarget::Movie(positive(row.get(start + 4)?)?),
        _ => return Err(storage()),
    };
    let title = row.get(start + 5)?;
    let occurred_at = NaiveDateTime::parse_from_str(&row.get::<String>(10)?, "%Y-%m-%d %H:%M:%S")
        .map_err(|_| storage())?
        .and_utc()
        .to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    if let Some(receipt) = row.get::<Option<String>>(start + 6)? {
        Ok(HistoryEvent::NativeIgnored(NativeIgnoredEvent {
            version,
            id,
            target,
            title,
            occurred_at,
            receipt_id: Uuid::parse_str(&receipt).map_err(|_| storage())?,
            download_id: row.get(start + 7)?,
            release_title: row.get(start + 8)?,
            reason: row.get(start + 9)?,
        }))
    } else {
        Ok(HistoryEvent::NativeRename(NativeRenameEvent {
            version,
            id,
            target,
            title,
            occurred_at,
            root: row.get(start + 10)?,
            old_path: row.get(start + 11)?,
            new_path: row.get(start + 12)?,
            folder: row.get(start + 13)?,
        }))
    }
}
fn event(row: libsql::Row) -> Result<HistoryEvent> {
    match row.get::<i64>(11)? {
        0 => native_event(row).map(HistoryEvent::NativeImport),
        1 => source_event(row).map(HistoryEvent::SourceSnapshot),
        2 => deletion_event(row, DeletionReason::Manual).map(HistoryEvent::NativeDeletion),
        3 => deletion_event(row, DeletionReason::Upgrade).map(HistoryEvent::NativeDeletion),
        4 => receipt_event(row, false).map(HistoryEvent::NativeGrab),
        5 => receipt_event(row, true).map(HistoryEvent::NativeFailure),
        6 => blocked_event(row).map(HistoryEvent::NativeBlocked),
        7 => action_event(row),
        _ => Err(storage()),
    }
}
/// Which download receipts a feed lists.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Receipts {
    None,
    /// Grabs and failures, the event types that upstream clients know.
    Settled,
    /// Also finished downloads that could not be imported.
    All,
}
impl Receipts {
    /// How many times the receipt filters are bound.
    fn branches(self) -> usize {
        match self {
            Self::None => 0,
            Self::Settled => 2,
            Self::All => 3,
        }
    }
}
// Observed, hash-claimed receipts only: the same admission rule as the
// download-filtered V3 history feed. One row per episode for TV packs.
const RECEIPT_ROWS: &str = "
 SELECT r.id AS candidate_id,e.episode_id,r.movie_id,coalesce(r.observed_hash,json_extract(r.submission_identity_json,'$.hashes[0]')) AS download_id,
        CASE r.media_type WHEN 'tv' THEN 'episode' ELSE 'movie' END AS media_type,
        CASE r.status WHEN 'observed' THEN strftime('%Y-%m-%d %H:%M:%S',r.updated_at,'unixepoch') END AS grabbed_at,
        CASE WHEN f.imported_operation IS NULL AND NOT EXISTS(SELECT 1 FROM history_actions ha WHERE ha.candidate_id=r.id) THEN strftime('%Y-%m-%d %H:%M:%S',CASE r.status WHEN 'cancelled' THEN r.updated_at ELSE f.failed_at END,'unixepoch') END AS failed_at,
        strftime('%Y-%m-%d %H:%M:%S',p.updated_at,'unixepoch') AS blocked_at
 FROM rss_candidates r
 LEFT JOIN rss_candidate_episodes e ON e.candidate_id=r.id
 LEFT JOIN download_failures f ON f.candidate_id=r.id
 LEFT JOIN download_processing p ON p.candidate_id=r.id AND f.candidate_id IS NULL AND (p.status='blocked' OR (p.status='importing' AND p.error_code IS NOT NULL))
 WHERE (r.status='cancelled' AND json_extract(r.decision_reasons_json,'$[0]')='released_by_user')
  OR r.status='observed' AND (f.candidate_id IS NOT NULL OR EXISTS(SELECT 1 FROM rss_hash_claims cl INDEXED BY rss_hash_claims_candidate WHERE cl.candidate_id=r.id AND cl.client_id=r.client_id))
 UNION ALL
 SELECT sf.id AS candidate_id,sf.episode_id,sf.movie_id,coalesce(sf.download_id,'') AS download_id,
        CASE sf.media_type WHEN 'tv' THEN 'episode' ELSE 'movie' END AS media_type,
        NULL AS grabbed_at,
        strftime('%Y-%m-%d %H:%M:%S',sf.failed_at,'unixepoch') AS failed_at,
        NULL AS blocked_at
 FROM snapshot_history_failures sf";
// History event-type integers shared by the Sonarr and Radarr enums for the
// origins this union produces natively. Snapshot events carry their own
// source_event_type integer and are filtered on that column directly.
const ET_GRABBED: i64 = 1;
const ET_IMPORTED: i64 = 3;
const ET_FAILED: i64 = 4;
const ET_EPISODE_DELETED: i64 = 5;
const ET_MOVIE_DELETED: i64 = 6;
// A fixed-type origin is dropped entirely when the requested event types exclude
// it; `AND 0` (or `WHERE 0` for an otherwise unfiltered branch) keeps the LIMIT
// parameter position stable. The integers are validated before reaching here.
fn et_fixed(predicate: &str, event_types: Option<&[i64]>, origin_type: i64) -> String {
    match event_types {
        Some(types) if !types.contains(&origin_type) => {
            if predicate.is_empty() {
                " WHERE 0".to_string()
            } else {
                format!("{predicate} AND 0")
            }
        }
        _ => predicate.to_string(),
    }
}
fn et_source(predicate: &str, event_types: Option<&[i64]>) -> String {
    match event_types {
        Some(types) => {
            let list = types
                .iter()
                .map(i64::to_string)
                .collect::<Vec<_>>()
                .join(",");
            if predicate.is_empty() {
                format!(" WHERE h.source_event_type IN ({list})")
            } else {
                format!("{predicate} AND h.source_event_type IN ({list})")
            }
        }
        None => predicate.to_string(),
    }
}
/// Filters on facts that only snapshot events carry.
fn snapshot_facts(q: &HistoryQuery) -> bool {
    q.source_event.is_some() || q.quality_id.is_some() || q.language_id.is_some()
}
/// Predicates over `RECEIPT_ROWS` for grabs, failures and blocked imports.
fn receipt_predicates(
    predicate: &str,
    event_types: Option<&[i64]>,
    q: &HistoryQuery,
) -> [String; 3] {
    let on = |column: &str, origin| {
        let mut sql = predicate.replace("h.imported_at", column);
        let mut constrain = |clause: &str| {
            sql.push_str(if sql.is_empty() { " WHERE " } else { " AND " });
            sql.push_str(clause);
        };
        constrain(&format!("{column} IS NOT NULL"));
        if q.origin.is_some_and(|v| v != origin) || snapshot_facts(q) {
            constrain("0");
        }
        sql
    };
    [
        et_fixed(
            &on("h.grabbed_at", HistoryOrigin::NativeGrab),
            event_types,
            ET_GRABBED,
        ),
        et_fixed(
            &on("h.failed_at", HistoryOrigin::NativeFailure),
            event_types,
            ET_FAILED,
        ),
        on("h.blocked_at", HistoryOrigin::NativeBlocked),
    ]
}
fn action_predicate(
    predicate: &str,
    event_types: Option<&[i64]>,
    q: &HistoryQuery,
    receipts: Receipts,
) -> String {
    let mut sql = predicate.replace("h.imported_at", "h.occurred_at");
    let mut constrain = |clause: &str| {
        sql.push_str(if sql.is_empty() { " WHERE " } else { " AND " });
        sql.push_str(clause);
    };
    if snapshot_facts(q) {
        constrain("0");
    }
    match q.origin {
        Some(HistoryOrigin::NativeRename) => constrain("h.rename_id IS NOT NULL"),
        Some(HistoryOrigin::NativeIgnored) => constrain("h.candidate_id IS NOT NULL"),
        Some(_) => constrain("0"),
        None => (),
    }
    if let Some(types) = event_types {
        let (rename, ignored) = if q.media_type == Some(MediaDomain::Movies) {
            (8, 9)
        } else {
            (6, 7)
        };
        if !types.contains(&rename) {
            constrain("h.rename_id IS NULL");
        }
        if !types.contains(&ignored) {
            constrain("h.candidate_id IS NULL");
        }
    }
    // V3 defines file renames, not library folder moves.
    if receipts == Receipts::Settled {
        constrain(
            "NOT EXISTS(SELECT 1 FROM rename_events re WHERE re.id=h.rename_id AND re.kind='folder')",
        );
    }
    sql
}
// Apply the same predicates to the count and each compact identity scan. Source-only
// facts never match native events where those facts were not recorded.
fn branch_predicates(
    predicate: &str,
    event_types: Option<&[i64]>,
    q: &HistoryQuery,
) -> (String, String, String) {
    let mut source_predicate = et_source(
        &predicate.replace("h.imported_at", "h.occurred_at"),
        event_types,
    );
    let mut deletion_predicate = et_fixed(
        &predicate
            .replace("h.imported_at", "h.deleted_at")
            .replace("h.download_id", "NULL"),
        event_types,
        if q.media_type == Some(MediaDomain::Movies) {
            ET_MOVIE_DELETED
        } else {
            ET_EPISODE_DELETED
        },
    );
    // Only an immutable operation link can associate a download with an import.
    // Deletions above have no such link. Keep one bound parameter in every branch.
    let mut import_predicate = et_fixed(predicate, event_types, ET_IMPORTED).replace(
        "h.download_id",
        "(SELECT r.observed_hash FROM rss_candidates r WHERE r.id=coalesce(
            (SELECT candidate_id FROM rss_candidate_imports WHERE operation_id=h.operation_id),
            (SELECT d.candidate_id FROM scan_import_facts f JOIN downloaded_scan_commands d ON d.id=f.command_id WHERE f.operation_id=h.operation_id))
            AND r.media_type=CASE h.media_type WHEN 'episode' THEN 'tv' ELSE 'movies' END)",
    );
    let constrain = |sql: &mut String, clause: &str| {
        sql.push_str(if sql.is_empty() { " WHERE " } else { " AND " });
        sql.push_str(clause);
    };
    let excluded = |origin| q.origin.is_some_and(|v| v != origin) || snapshot_facts(q);
    if excluded(HistoryOrigin::NativeImport) {
        constrain(&mut import_predicate, "0");
    }
    if excluded(HistoryOrigin::NativeDeletion) {
        constrain(&mut deletion_predicate, "0");
    }
    if q.origin.is_some_and(|v| v != HistoryOrigin::SourceSnapshot) {
        constrain(&mut source_predicate, "0");
    }
    if let Some(event) = &q.source_event {
        use SourceHistoryEventType::*;
        let value = match event {
            Grabbed => "grabbed",
            SeriesFolderImported => "series_folder_imported",
            DownloadFolderImported => "download_folder_imported",
            DownloadFailed => "download_failed",
            FileDeleted => "file_deleted",
            FileRenamed => "file_renamed",
            DownloadIgnored => "download_ignored",
            MovieFolderImported => "movie_folder_imported",
        };
        constrain(&mut source_predicate, &format!("h.event_type='{value}'"));
    }
    if let Some(id) = q.quality_id {
        constrain(&mut source_predicate, &format!("h.quality_id={id}"));
    }
    if let Some(id) = q.language_id {
        constrain(
            &mut source_predicate,
            &format!("EXISTS (SELECT 1 FROM json_each(h.languages_json) WHERE value={id})"),
        );
    }
    (import_predicate, deletion_predicate, source_predicate)
}
#[cfg(test)]
pub(crate) fn page_sql(predicate: &str, receipts: Receipts, event_types: Option<&[i64]>) -> String {
    ordered_page_sql(predicate, receipts, event_types, &HistoryQuery::default())
}
// Bound compact identities before combining origins; fetching paths/metadata before LIMIT
// made SQLite materialize and sort the entire historical payload in the measured union plan.
fn ordered_page_sql(
    predicate: &str,
    receipts: Receipts,
    event_types: Option<&[i64]>,
    q: &HistoryQuery,
) -> String {
    let (import_predicate, deletion_predicate, source_predicate) =
        branch_predicates(predicate, event_types, q);
    let action_predicate = action_predicate(predicate, event_types, q, receipts);
    let direction = if q.oldest_first.unwrap_or(false) {
        "ASC"
    } else {
        "DESC"
    };
    let (
        receipt_ctes,
        extra,
        receipt_union,
        extra_order,
        receipt_media,
        receipt_episode,
        receipt_movie,
        receipt_columns,
        receipt_joins,
    ) = if receipts != Receipts::None {
        let [grabs, failures, blocked] = receipt_predicates(predicate, event_types, q);
        let mut branches = vec![
            (4, "grab_keys", "grabbed_at", grabs),
            (5, "failure_keys", "failed_at", failures),
        ];
        if receipts == Receipts::All {
            branches.push((6, "blocked_keys", "blocked_at", blocked));
        }
        let keys = branches.iter().map(|(_, name, at, filter)| format!(", {name} AS (
        SELECT h.candidate_id AS native_id,h.episode_id AS extra_id,h.{at} AS event_at FROM receipt_rows h {filter}
        ORDER BY h.{at} {direction},h.candidate_id DESC,h.episode_id DESC LIMIT ?
    )")).collect::<String>();
        let union = branches.iter().map(|(rank, name, ..)| format!(" UNION ALL SELECT {rank},native_id,event_at,NULL,NULL,NULL,extra_id FROM {name}")).collect::<String>();
        (
            format!(", receipt_rows AS ({RECEIPT_ROWS}){keys}"),
            ",NULL AS extra_id".to_string(),
            union,
            ",extra_id DESC".to_string(),
            ",CASE WHEN r.id IS NOT NULL THEN CASE r.media_type WHEN 'tv' THEN 'episode' ELSE 'movie' END WHEN sf.id IS NOT NULL THEN CASE sf.media_type WHEN 'tv' THEN 'episode' ELSE 'movie' END END".to_string(),
            ",s.extra_id".to_string(),
            ",coalesce(r.movie_id,sf.movie_id)".to_string(),
            ",coalesce(r.id,sf.id),coalesce(r.client_id,'00000000-0000-0000-0000-000000000000'),coalesce(r.tracking_revision,1),coalesce(r.observed_hash,json_extract(r.submission_identity_json,'$.hashes[0]'),sf.download_id,''),coalesce(r.title,sf.source_title),coalesce(r.updated_at,sf.failed_at),rs.command_id,rp.revision,coalesce(rf.failed_at,sf.failed_at,r.updated_at),(SELECT name FROM providers WHERE id=r.indexer_id),(SELECT name FROM providers WHERE id=r.client_id),pb.updated_at,pb.error_code,pb.reasons_json,coalesce(rf.vanished,0),coalesce(r.status='cancelled',0),
             coalesce(r.status='observed',0) AND rf.candidate_id IS NULL
             AND NOT EXISTS(SELECT 1 FROM downloaded_scan_commands WHERE candidate_id=r.id)
             AND NOT EXISTS(SELECT 1 FROM download_processing WHERE candidate_id=r.id)".to_string(),
            " LEFT JOIN tracked_downloads r ON s.origin_rank IN (4,5,6) AND r.id=s.native_id LEFT JOIN snapshot_history_failures sf ON s.origin_rank=5 AND sf.id=s.native_id LEFT JOIN download_refresh_snapshots rs ON rs.provider_id=r.client_id AND rs.media_type=r.media_type AND rs.provider_revision=r.tracking_revision LEFT JOIN download_failure_policies rp ON rp.provider_id=r.client_id AND rp.media_type=r.media_type LEFT JOIN download_failures rf ON rf.candidate_id=r.id LEFT JOIN download_processing pb ON s.origin_rank=6 AND pb.candidate_id=r.id".to_string(),
        )
    } else {
        (
            String::new(),
            String::new(),
            String::new(),
            String::new(),
            String::new(),
            String::new(),
            String::new(),
            String::new(),
            String::new(),
        )
    };
    format!("WITH native_keys AS (
        SELECT h.operation_id AS native_id,h.imported_at AS event_at FROM import_history h {import_predicate}
        ORDER BY h.imported_at {direction},h.operation_id DESC LIMIT ?
    ), deletion_keys AS (
        SELECT h.id AS native_id,h.deleted_at AS event_at FROM file_deletion_history h {deletion_predicate}
        ORDER BY h.deleted_at {direction},h.id DESC LIMIT ?
    ), recycle_keys AS (
        SELECT h.id AS native_id,h.deleted_at AS event_at FROM upgrade_recycle_history h {deletion_predicate}
        ORDER BY h.deleted_at {direction},h.id DESC LIMIT ?
    ), source_keys AS (
        SELECT h.application,h.fingerprint,h.source_id,h.occurred_at AS event_at FROM snapshot_history_events h {source_predicate}
        ORDER BY h.occurred_at {direction},h.application ASC,h.fingerprint ASC,h.source_id DESC LIMIT ?
    ), action_keys AS (
        SELECT h.id AS native_id,h.occurred_at AS event_at FROM history_actions h {action_predicate}
        ORDER BY h.occurred_at {direction},h.id DESC LIMIT ?
    ){receipt_ctes}, selected AS (
        SELECT * FROM (
            SELECT 0 AS origin_rank,native_id,event_at,NULL AS application,NULL AS fingerprint,NULL AS source_id{extra} FROM native_keys
            UNION ALL
            SELECT 1,NULL,event_at,application,fingerprint,source_id{extra} FROM source_keys
            UNION ALL
            SELECT 2,native_id,event_at,NULL,NULL,NULL{extra} FROM deletion_keys
            UNION ALL
            SELECT 3,native_id,event_at,NULL,NULL,NULL{extra} FROM recycle_keys
            UNION ALL SELECT 7,native_id,event_at,NULL,NULL,NULL{extra} FROM action_keys{receipt_union}
        ) ORDER BY event_at {direction},origin_rank ASC,native_id DESC{extra_order},application ASC,fingerprint ASC,source_id DESC LIMIT ? OFFSET ?
    ) SELECT COALESCE(n.operation_id,d.id,u.id),COALESCE(n.media_type,e.media_type,d.media_type,u.media_type{receipt_media}),COALESCE(n.episode_id,e.episode_id,d.episode_id,u.episode_id{receipt_episode}),COALESCE(n.movie_id,e.movie_id,d.movie_id,u.movie_id{receipt_movie}),
        n.episode_file_id,n.movie_file_id,n.source,n.destination,n.size,n.sha256,s.event_at,s.origin_rank,
        e.application,e.fingerprint,e.source_id,e.event_type,e.source_event_type,e.source_title,e.download_id,e.quality_id,e.quality_revision_json,e.languages_json,
        COALESCE(d.deletion_id,u.recycle_id),COALESCE(d.file_id,u.file_id),COALESCE(d.path,u.path),COALESCE(d.recycle_path,u.recycle_path){receipt_columns},
        a.id,a.version,a.media_type,a.episode_id,a.movie_id,a.title,a.candidate_id,a.download_id,a.release_title,a.reason,a.root,re.old_path,re.new_path,re.kind='folder',
        EXISTS(SELECT 1 FROM rss_candidate_imports a JOIN download_processing o ON o.candidate_id=a.candidate_id WHERE a.operation_id=n.operation_id AND o.import_anyway=1)
    FROM selected s
    LEFT JOIN import_history n ON s.origin_rank=0 AND n.operation_id=s.native_id
    LEFT JOIN snapshot_history_events e ON s.origin_rank=1 AND e.application=s.application AND e.fingerprint=s.fingerprint AND e.source_id=s.source_id
    LEFT JOIN file_deletion_history d ON s.origin_rank=2 AND d.id=s.native_id
    LEFT JOIN upgrade_recycle_history u ON s.origin_rank=3 AND u.id=s.native_id{receipt_joins}
    LEFT JOIN history_actions a ON s.origin_rank=7 AND a.id=s.native_id
    LEFT JOIN rename_events re ON re.id=a.rename_id
    ORDER BY s.event_at {direction},s.origin_rank ASC,s.native_id DESC{extra_order},s.application ASC,s.fingerprint ASC,s.source_id DESC")
}
fn count_sql(
    predicate: &str,
    receipts: Receipts,
    event_types: Option<&[i64]>,
    q: &HistoryQuery,
) -> String {
    let (import_predicate, deletion_predicate, source_predicate) =
        branch_predicates(predicate, event_types, q);
    let action_predicate = action_predicate(predicate, event_types, q, receipts);
    let base = format!(
        "SELECT (SELECT count(*) FROM import_history h {import_predicate}) + (SELECT count(*) FROM snapshot_history_events h {source_predicate}) + (SELECT count(*) FROM file_deletion_history h {deletion_predicate}) + (SELECT count(*) FROM upgrade_recycle_history h {deletion_predicate}) + (SELECT count(*) FROM history_actions h {action_predicate})"
    );
    if receipts == Receipts::None {
        return base;
    }
    let counts = receipt_predicates(predicate, event_types, q)
        .iter()
        .take(receipts.branches())
        .map(|filter| format!(" + (SELECT count(*) FROM receipt_rows h {filter})"))
        .collect::<String>();
    format!("WITH receipt_rows AS ({RECEIPT_ROWS}) {base}{counts}")
}
pub fn router(db: Arc<Database>) -> Router {
    Router::new()
        .route("/api/v1/history", get(list))
        .with_state(db)
}
/// Bytes one V3 page may hold before it is rendered.
const MAX_RANGE_BYTES: usize = 64 * 1024 * 1024;

/// One V3 page, up to the caller's own limit. It is read in one snapshot: smaller reads would
/// repeat or skip events when something is recorded between them. Blocked imports are left out,
/// because upstream has no event type for them.
pub(crate) async fn read_page_with_receipts(
    db: Arc<Database>,
    query: HistoryQuery,
    event_types: Option<Vec<i64>>,
    download: Option<String>,
    parents: Vec<i64>,
) -> std::result::Result<ApiPage<HistoryEvent>, axum::response::Response> {
    read(
        db,
        query,
        Receipts::Settled,
        event_types.as_deref(),
        download,
        &parents,
    )
    .await
    .map(|(page, _)| page)
    .map_err(axum::response::IntoResponse::into_response)
}

async fn list(
    State(db): State<Arc<Database>>,
    query: std::result::Result<Query<HistoryQuery>, QueryRejection>,
) -> Result<Json<ApiPage<NamedHistoryEvent>>> {
    use HistoryOrigin::*;
    let q = query.map_err(|_| bad())?.0;
    // Receipts cost a join per grab, so a feed that cannot show them does not read them.
    let receipts = if snapshot_facts(&q)
        || matches!(
            q.origin,
            Some(NativeImport | NativeDeletion | SourceSnapshot)
        ) {
        Receipts::None
    } else {
        Receipts::All
    };
    let (page, names) = read(db, q, receipts, None, None, &[]).await?;
    bounded(
        ApiPage {
            items: page
                .items
                .into_iter()
                .zip(names)
                .map(|(event, (target_name, release_facts))| NamedHistoryEvent {
                    event,
                    target_name,
                    release_facts,
                })
                .collect(),
            total: page.total,
            limit: page.limit,
            offset: page.offset,
        },
        MAX_RESPONSE_BYTES,
    )
    .map(Json)
}

// Native pages can mix domains. V3 blocklist keys instead use the mount's domain (?2).
pub(crate) const RELEASE_FACTS: &str = "WITH page AS (SELECT value->>0 AS ordinal,value->>1 AS operation,value->>2 AS receipt,value->>3 AS target,coalesce(value->>4,?2) AS media FROM json_each(?1))
                SELECT page.ordinal,json_object(
                    'series',coalesce(e.series_id,sf.series_id,r.series_id),'profile',l.quality_profile_id,
                    'title',coalesce(r.title,sf.source_title),'hash',coalesce(r.observed_hash,sf.download_id),'indexer',i.name,'client',p.name,'manual',coalesce(fail.manual,CASE WHEN sf.id IS NOT NULL THEN 1 END),
                    'quality',coalesce(a.quality_id,f.quality_id,json_extract(g.match_json,'$.quality_id'),json_extract(s.decision_json,'$.quality_id'),sf.quality_id),
                    'revision',json(coalesce(a.revision_json,f.revision_json,json_extract(r.comparison_facts_json,'$.revision.value'),sf.quality_revision_json)),
                    'evidence',json(coalesce(f.comparison_facts_json,json_extract(a.provenance_json,'$.comparison_facts'),r.comparison_facts_json)),
                    'matched',json_type(s.decision_json,'$.custom_formats.format_ids')='array',
                    'score',json_extract(s.decision_json,'$.custom_formats.score'),
                    'formats',(SELECT json_group_array(json_object('id',cf.id,'name',cf.name))
                        FROM json_each(s.decision_json,'$.custom_formats.format_ids') j
                        JOIN custom_formats cf ON cf.id=j.value AND cf.media_type=page.media))
                FROM page
                LEFT JOIN episodes e ON page.media='tv' AND e.id=page.target
                LEFT JOIN library_settings l ON l.media_type=page.media AND
                    ((page.media='tv' AND l.series_id=e.series_id) OR (page.media='movies' AND l.movie_id=page.target))
                LEFT JOIN rss_candidate_imports a ON a.operation_id=page.operation
                LEFT JOIN scan_import_facts f ON f.operation_id=page.operation
                LEFT JOIN downloaded_scan_commands d ON d.id=f.command_id
                LEFT JOIN rss_candidates r ON r.id=coalesce(page.receipt,a.candidate_id,d.candidate_id) AND r.media_type=page.media
                LEFT JOIN snapshot_history_failures sf ON sf.id=page.receipt AND sf.media_type=page.media
                LEFT JOIN search_results s ON s.id=r.search_result_id
                LEFT JOIN search_movie_grabs g ON g.result_id=s.id
                LEFT JOIN providers i ON i.id=r.indexer_id
                LEFT JOIN providers p ON p.id=r.client_id
                LEFT JOIN download_failures fail ON fail.candidate_id=r.id";

pub(crate) fn release_keys(events: &[HistoryEvent]) -> Vec<serde_json::Value> {
    let mut keys = Vec::with_capacity(events.len());
    for (index, event) in events.iter().enumerate() {
        let (target, operation, receipt) = match event {
            HistoryEvent::NativeImport(e) => (&e.target, Some(e.id), None),
            HistoryEvent::NativeBlocked(e) => (&e.receipt.target, None, Some(e.receipt.receipt_id)),
            HistoryEvent::NativeGrab(e) | HistoryEvent::NativeFailure(e) => {
                (&e.target, None, Some(e.receipt_id))
            }
            HistoryEvent::NativeDeletion(e) => (&e.target, None, None),
            HistoryEvent::NativeRename(e) => (&e.target, None, None),
            HistoryEvent::NativeIgnored(e) => (&e.target, None, Some(e.receipt_id)),
            HistoryEvent::SourceSnapshot(e) => (&e.target, None, None),
        };
        let id = match target {
            MediaTarget::Movie(id) | MediaTarget::Episode(id) => id,
        };
        let media = match target {
            MediaTarget::Episode(_) => "tv",
            MediaTarget::Movie(_) => "movies",
        };
        keys.push(serde_json::json!([index, operation, receipt, id, media]));
    }
    keys
}

const NAMES: &str = concat!(
    "SELECT ",
    crate::commands::names::target_name_sql!(
        "json_extract(t.value,'$[1]')",
        "=json_extract(t.value,'$[0]')"
    ),
    " FROM json_each(?) t ORDER BY t.key"
);
type EventDetails = (Option<TargetName>, HistoryReleaseFacts);

async fn details(c: &libsql::Connection, items: &[HistoryEvent]) -> Result<Vec<EventDetails>> {
    if items.is_empty() {
        return Ok(Vec::new());
    }
    let targets: Vec<_> = items
        .iter()
        .map(|event| match event.target() {
            MediaTarget::Episode(id) => (Some(*id), None),
            MediaTarget::Movie(id) => (None, Some(*id)),
        })
        .collect();
    let targets = serde_json::to_string(&targets).map_err(|_| storage())?;
    let mut rows = c.query(NAMES, [targets]).await?;
    let mut names = Vec::with_capacity(items.len());
    while let Some(row) = rows.next().await? {
        names.push(crate::commands::names::target(&row, 0).map_err(|_| storage())?);
    }
    drop(rows);
    let keys = serde_json::to_string(&release_keys(items)).map_err(|_| storage())?;
    let mut rows = c.query(RELEASE_FACTS, libsql::params![keys, ""]).await?;
    let mut catalogs = std::collections::BTreeMap::new();
    let mut details = Vec::with_capacity(items.len());
    while let Some(row) = rows.next().await? {
        let index = row.get::<i64>(0)? as usize;
        let event = items.get(index).ok_or_else(storage)?;
        let tv = matches!(event.target(), MediaTarget::Episode(_));
        let (qualities, languages) = match catalogs.entry(tv) {
            std::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
            std::collections::btree_map::Entry::Vacant(entry) => entry.insert((
                crate::qualities::fetch(c, if tv { "tv" } else { "movies" }, false)
                    .await
                    .map_err(|_| storage())?,
                crate::languages::language_choices(if tv {
                    MediaDomain::Tv
                } else {
                    MediaDomain::Movies
                }),
            )),
        };
        let facts: serde_json::Value =
            serde_json::from_str(&row.get::<String>(1)?).map_err(|_| storage())?;
        let evidence = &facts["evidence"];
        let mut quality = facts["quality"].as_i64();
        let mut ids: Option<Vec<i64>> =
            serde_json::from_value(evidence["languages"].clone()).map_err(|_| storage())?;
        let title = match event {
            HistoryEvent::SourceSnapshot(e) => {
                quality = e.quality.as_ref().map(|q| q.quality_id);
                ids = e.languages.clone();
                e.source_title.as_deref().unwrap_or_default()
            }
            HistoryEvent::NativeGrab(e) | HistoryEvent::NativeFailure(e) => &e.title,
            HistoryEvent::NativeBlocked(e) => &e.receipt.title,
            HistoryEvent::NativeImport(e) => facts["title"]
                .as_str()
                .or_else(|| evidence["title"].as_str())
                .unwrap_or(&e.source),
            HistoryEvent::NativeDeletion(e) => &e.path,
            HistoryEvent::NativeRename(e) => &e.old_path,
            HistoryEvent::NativeIgnored(e) => &e.release_title,
        };
        let title = std::path::Path::new(title)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or_default();
        let quality = quality
            .map(|id| {
                qualities
                    .iter()
                    .find(|d| d.quality.id == id)
                    .map_or_else(|| format!("Quality ID {id}"), |d| d.title.clone())
            })
            .or_else(|| crate::search::parser::parse(title, tv).ok()?.quality_name);
        let languages = ids.map(|ids| {
            ids.into_iter()
                .map(|id| {
                    languages
                        .iter()
                        .find(|(value, _)| i64::from(*value) == id)
                        .map_or_else(|| format!("ID {id}"), |(_, name)| (*name).to_owned())
                })
                .collect()
        });
        let custom_formats = (facts["matched"] == 1).then(|| {
            facts["formats"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|format| format["name"].as_str().map(str::to_owned))
                .collect()
        });
        let release_group = evidence["release_group"]
            .as_str()
            .or_else(|| crate::search::parser::release_group(title, tv))
            .map(str::to_owned);
        details.push((
            index,
            HistoryReleaseFacts {
                quality,
                languages,
                custom_formats,
                release_group,
            },
        ));
    }
    details.sort_unstable_by_key(|(index, _)| *index);
    if details.len() != items.len()
        || names.len() != items.len()
        || details
            .iter()
            .enumerate()
            .any(|(i, (index, _))| i != *index)
    {
        return Err(storage());
    }
    Ok(names
        .into_iter()
        .zip(details.into_iter().map(|(_, facts)| facts))
        .collect())
}

async fn read(
    db: Arc<Database>,
    q: HistoryQuery,
    receipts: Receipts,
    event_types: Option<&[i64]>,
    download: Option<String>,
    parents: &[i64],
) -> Result<(ApiPage<HistoryEvent>, Vec<EventDetails>)> {
    // Only V3 asks for settled receipts; its callers set their own page size and need no names.
    let v3 = receipts == Receipts::Settled;
    let (predicate, values) = if v3 {
        let (mut predicate, mut values) = filter(
            &HistoryQuery {
                limit: q.limit.min(100),
                ..q.clone()
            },
            download,
        )?;
        // V3 records name a live series or movie, and upstream drops the history of removed ones.
        predicate.push_str(if predicate.is_empty() {
            " WHERE "
        } else {
            " AND "
        });
        predicate.push_str(
            "(h.movie_id IS NULL OR EXISTS(SELECT 1 FROM movies WHERE id=h.movie_id))
             AND (h.episode_id IS NULL OR EXISTS(SELECT 1 FROM episodes WHERE id=h.episode_id))",
        );
        if !parents.is_empty() {
            predicate.push_str(if q.media_type == Some(MediaDomain::Tv) {
                " AND h.episode_id IN (SELECT id FROM episodes WHERE series_id IN (SELECT value FROM json_each(?)))"
            } else {
                " AND h.movie_id IN (SELECT value FROM json_each(?))"
            });
            values.push(Value::Text(serde_json::json!(parents).to_string()));
        }
        (predicate, values)
    } else {
        filter(&q, download)?
    };
    let max_bytes = if v3 {
        MAX_RANGE_BYTES
    } else {
        MAX_RESPONSE_BYTES
    };
    tokio::time::timeout(Duration::from_secs(5), async {
        let c = db.connect().await?;
        let tx = c
            .transaction_with_behavior(TransactionBehavior::ReadOnly)
            .await?;
        let result = async {
            let branches = 5 + receipts.branches();
            let count_values = (0..branches)
                .flat_map(|_| values.iter().cloned())
                .collect::<Vec<_>>();
            let total = tx
                .query(
                    &count_sql(&predicate, receipts, event_types, &q),
                    count_values,
                )
                .await?
                .next()
                .await?
                .ok_or_else(storage)?
                .get::<i64>(0)?;
            if !(0..=MAX_INTEGER).contains(&total) {
                return Err(storage());
            }
            let candidate_limit = i64::from(q.offset) + i64::from(q.limit);
            // Parameter order follows the CTEs: native, deletion, upgrade recycle, source,
            // action, then (when enabled) grab, failure and blocked keys.
            let mut page_values = Vec::new();
            for _ in 0..branches {
                page_values.extend(values.clone());
                page_values.push(Value::Integer(candidate_limit));
            }
            page_values.push(Value::Integer(i64::from(q.limit)));
            page_values.push(Value::Integer(i64::from(q.offset)));
            let mut rows = tx
                .query(
                    &ordered_page_sql(&predicate, receipts, event_types, &q),
                    page_values,
                )
                .await?;
            let mut items = Vec::new();
            while let Some(row) = rows.next().await? {
                items.push(event(row)?)
            }
            drop(rows);
            let names = if v3 {
                vec![]
            } else {
                details(&tx, &items).await?
            };
            let page = ApiPage {
                items,
                total,
                limit: q.limit,
                offset: q.offset,
            };
            Ok((bounded(page, max_bytes)?, names))
        }
        .await;
        match result {
            Ok(page) => {
                tx.commit().await?;
                Ok(page)
            }
            Err(error) => {
                tx.rollback().await?;
                Err(error)
            }
        }
    })
    .await
    .map_err(|_| Error(StatusCode::SERVICE_UNAVAILABLE, "history_timeout"))?
}

fn bounded<T: Serialize>(page: ApiPage<T>, max_bytes: usize) -> Result<ApiPage<T>> {
    if serde_json::to_vec(&page).map_err(|_| storage())?.len() > max_bytes {
        return Err(Error(
            StatusCode::PAYLOAD_TOO_LARGE,
            "history_response_limit",
        ));
    }
    Ok(page)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn every_origin_is_limited_in_the_requested_direction() {
        // An origin limited to its newest rows would leave the oldest ones out of the page.
        for (oldest_first, wrong) in [(true, "_at DESC"), (false, "_at ASC")] {
            let q = HistoryQuery {
                oldest_first: Some(oldest_first),
                ..HistoryQuery::default()
            };
            let sql = ordered_page_sql("", Receipts::All, None, &q);
            assert!(!sql.contains(wrong), "{sql}");
        }
    }
    #[test]
    fn escaped_history_paths_respect_serialized_response_limit() {
        let page = |length| ApiPage {
            items: (0..100)
                .map(|_| {
                    HistoryEvent::NativeImport(NativeHistoryEvent {
                        id: Uuid::new_v4(),
                        event_type: HistoryEventType::FileImported,
                        target: MediaTarget::Movie(1),
                        file: HistoricalFile {
                            media_type: MediaDomain::Movies,
                            id: 1,
                        },
                        source: "\"".repeat(length),
                        destination: "\"".repeat(length),
                        size_bytes: 1,
                        sha256: Some("a".repeat(64)),
                        import_anyway: false,
                        imported_at: "2026-09-25T00:00:00Z".into(),
                    })
                })
                .collect(),
            total: 100,
            limit: 100,
            offset: 0,
        };
        assert!(bounded(page(64), MAX_RESPONSE_BYTES).is_ok());
        // Each path fits its storage byte limit; JSON escaping can still exceed the page limit.
        assert!(matches!(
            bounded(page(4096), MAX_RESPONSE_BYTES),
            Err(Error(
                StatusCode::PAYLOAD_TOO_LARGE,
                "history_response_limit"
            ))
        ));
    }
}
