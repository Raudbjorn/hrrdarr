//! Native import receipts, explicit file-deletion events and provenance-tagged source events;
//! none of them proves completed cleanup.
use crate::{
    api::{ApiErrorEnvelope, ApiPage, MediaDomain},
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
}
#[derive(Serialize, ts_rs::TS)]
#[serde(tag = "origin", rename_all = "snake_case")]
pub enum HistoryEvent {
    NativeImport(NativeHistoryEvent),
    SourceSnapshot(SourceHistoryEvent),
    NativeDeletion(NativeDeletionEvent),
    NativeGrab(NativeReceiptEvent),
    NativeFailure(NativeReceiptEvent),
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
        conditions.push("h.download_id=?".into());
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
    })
}
fn event(row: libsql::Row) -> Result<HistoryEvent> {
    match row.get::<i64>(11)? {
        0 => native_event(row).map(HistoryEvent::NativeImport),
        1 => source_event(row).map(HistoryEvent::SourceSnapshot),
        2 => deletion_event(row, DeletionReason::Manual).map(HistoryEvent::NativeDeletion),
        3 => deletion_event(row, DeletionReason::Upgrade).map(HistoryEvent::NativeDeletion),
        4 => receipt_event(row, false).map(HistoryEvent::NativeGrab),
        5 => receipt_event(row, true).map(HistoryEvent::NativeFailure),
        _ => Err(storage()),
    }
}
// Observed, hash-claimed receipts only: the same admission rule as the
// download-filtered V3 history feed. One row per episode for TV packs.
const RECEIPT_ROWS: &str = "
 SELECT r.id AS candidate_id,e.episode_id,r.movie_id,r.observed_hash AS download_id,
        CASE r.media_type WHEN 'tv' THEN 'episode' ELSE 'movie' END AS media_type,
        strftime('%Y-%m-%d %H:%M:%S',r.updated_at,'unixepoch') AS grabbed_at,
        strftime('%Y-%m-%d %H:%M:%S',f.failed_at,'unixepoch') AS failed_at
 FROM rss_candidates r
 LEFT JOIN rss_candidate_episodes e ON e.candidate_id=r.id
 LEFT JOIN download_failures f ON f.candidate_id=r.id
 WHERE r.status='observed' AND EXISTS(SELECT 1 FROM rss_hash_claims cl INDEXED BY rss_hash_claims_candidate WHERE cl.candidate_id=r.id AND cl.client_id=r.client_id)";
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
    let source_only = q.origin == Some(HistoryOrigin::SourceSnapshot)
        || q.source_event.is_some()
        || q.quality_id.is_some()
        || q.language_id.is_some();
    if source_only || q.origin == Some(HistoryOrigin::NativeDeletion) {
        constrain(&mut import_predicate, "0");
    }
    if source_only || q.origin == Some(HistoryOrigin::NativeImport) {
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
pub(crate) fn page_sql(predicate: &str, receipts: bool, event_types: Option<&[i64]>) -> String {
    ordered_page_sql(predicate, receipts, event_types, &HistoryQuery::default())
}
// Bound compact identities before combining origins; fetching paths/metadata before LIMIT
// made SQLite materialize and sort the entire historical payload in the measured union plan.
fn ordered_page_sql(
    predicate: &str,
    receipts: bool,
    event_types: Option<&[i64]>,
    q: &HistoryQuery,
) -> String {
    let (import_predicate, deletion_predicate, source_predicate) =
        branch_predicates(predicate, event_types, q);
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
    ) = if receipts {
        let grab_predicate = et_fixed(
            &predicate.replace("h.imported_at", "h.grabbed_at"),
            event_types,
            ET_GRABBED,
        );
        let failure_predicate = predicate.replace("h.imported_at", "h.failed_at");
        let failure_filter = et_fixed(
            &if predicate.is_empty() {
                "WHERE h.failed_at IS NOT NULL".to_string()
            } else {
                format!("{failure_predicate} AND h.failed_at IS NOT NULL")
            },
            event_types,
            ET_FAILED,
        );
        (
            format!(
                ", receipt_rows AS ({RECEIPT_ROWS}), grab_keys AS (
        SELECT h.candidate_id AS native_id,h.episode_id AS extra_id,h.grabbed_at AS event_at FROM receipt_rows h {grab_predicate}
        ORDER BY h.grabbed_at {direction},h.candidate_id DESC,h.episode_id DESC LIMIT ?
    ), failure_keys AS (
        SELECT h.candidate_id AS native_id,h.episode_id AS extra_id,h.failed_at AS event_at FROM receipt_rows h {failure_filter}
        ORDER BY h.failed_at {direction},h.candidate_id DESC,h.episode_id DESC LIMIT ?
    )"
            ),
            ",NULL AS extra_id".to_string(),
            " UNION ALL SELECT 4,native_id,event_at,NULL,NULL,NULL,extra_id FROM grab_keys UNION ALL SELECT 5,native_id,event_at,NULL,NULL,NULL,extra_id FROM failure_keys".to_string(),
            ",extra_id DESC".to_string(),
            ",CASE WHEN r.id IS NOT NULL THEN CASE r.media_type WHEN 'tv' THEN 'episode' ELSE 'movie' END END".to_string(),
            ",s.extra_id".to_string(),
            ",r.movie_id".to_string(),
            ",r.id,r.client_id,r.tracking_revision,r.observed_hash,r.title,r.updated_at,rs.command_id,rp.revision,rf.failed_at".to_string(),
            " LEFT JOIN tracked_downloads r ON s.origin_rank IN (4,5) AND r.id=s.native_id LEFT JOIN download_refresh_snapshots rs ON rs.provider_id=r.client_id AND rs.media_type=r.media_type AND rs.provider_revision=r.tracking_revision LEFT JOIN download_failure_policies rp ON rp.provider_id=r.client_id AND rp.media_type=r.media_type LEFT JOIN download_failures rf ON rf.candidate_id=r.id".to_string(),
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
    ){receipt_ctes}, selected AS (
        SELECT * FROM (
            SELECT 0 AS origin_rank,native_id,event_at,NULL AS application,NULL AS fingerprint,NULL AS source_id{extra} FROM native_keys
            UNION ALL
            SELECT 1,NULL,event_at,application,fingerprint,source_id{extra} FROM source_keys
            UNION ALL
            SELECT 2,native_id,event_at,NULL,NULL,NULL{extra} FROM deletion_keys
            UNION ALL
            SELECT 3,native_id,event_at,NULL,NULL,NULL{extra} FROM recycle_keys{receipt_union}
        ) ORDER BY event_at {direction},origin_rank ASC,native_id DESC{extra_order},application ASC,fingerprint ASC,source_id DESC LIMIT ? OFFSET ?
    ) SELECT COALESCE(n.operation_id,d.id,u.id),COALESCE(n.media_type,e.media_type,d.media_type,u.media_type{receipt_media}),COALESCE(n.episode_id,e.episode_id,d.episode_id,u.episode_id{receipt_episode}),COALESCE(n.movie_id,e.movie_id,d.movie_id,u.movie_id{receipt_movie}),
        n.episode_file_id,n.movie_file_id,n.source,n.destination,n.size,n.sha256,s.event_at,s.origin_rank,
        e.application,e.fingerprint,e.source_id,e.event_type,e.source_event_type,e.source_title,e.download_id,e.quality_id,e.quality_revision_json,e.languages_json,
        COALESCE(d.deletion_id,u.recycle_id),COALESCE(d.file_id,u.file_id),COALESCE(d.path,u.path),COALESCE(d.recycle_path,u.recycle_path){receipt_columns}
    FROM selected s
    LEFT JOIN import_history n ON s.origin_rank=0 AND n.operation_id=s.native_id
    LEFT JOIN snapshot_history_events e ON s.origin_rank=1 AND e.application=s.application AND e.fingerprint=s.fingerprint AND e.source_id=s.source_id
    LEFT JOIN file_deletion_history d ON s.origin_rank=2 AND d.id=s.native_id
    LEFT JOIN upgrade_recycle_history u ON s.origin_rank=3 AND u.id=s.native_id{receipt_joins}
    ORDER BY s.event_at {direction},s.origin_rank ASC,s.native_id DESC{extra_order},s.application ASC,s.fingerprint ASC,s.source_id DESC")
}
fn count_sql(
    predicate: &str,
    receipts: bool,
    event_types: Option<&[i64]>,
    q: &HistoryQuery,
) -> String {
    let (import_predicate, deletion_predicate, source_predicate) =
        branch_predicates(predicate, event_types, q);
    let base = format!(
        "SELECT (SELECT count(*) FROM import_history h {import_predicate}) + (SELECT count(*) FROM snapshot_history_events h {source_predicate}) + (SELECT count(*) FROM file_deletion_history h {deletion_predicate}) + (SELECT count(*) FROM upgrade_recycle_history h {deletion_predicate})"
    );
    if !receipts {
        return base;
    }
    let grab_predicate = et_fixed(
        &predicate.replace("h.imported_at", "h.grabbed_at"),
        event_types,
        ET_GRABBED,
    );
    let failure_predicate = predicate.replace("h.imported_at", "h.failed_at");
    let failure_filter = et_fixed(
        &if predicate.is_empty() {
            "WHERE h.failed_at IS NOT NULL".to_string()
        } else {
            format!("{failure_predicate} AND h.failed_at IS NOT NULL")
        },
        event_types,
        ET_FAILED,
    );
    format!(
        "WITH receipt_rows AS ({RECEIPT_ROWS}) {base} + (SELECT count(*) FROM receipt_rows h {grab_predicate}) + (SELECT count(*) FROM receipt_rows h {failure_filter})"
    )
}
pub fn router(db: Arc<Database>) -> Router {
    Router::new()
        .route("/api/v1/history", get(list))
        .with_state(db)
}
/// V3 activity feeds additionally expose retained native grab and failure
/// receipts. The native HTTP contract keeps the three provenance origins.
/// Bytes one V3 page may hold before it is rendered.
const MAX_RANGE_BYTES: usize = 64 * 1024 * 1024;

/// One V3 page, up to the caller's own limit. It is read in one snapshot: smaller reads would
/// repeat or skip events when something is recorded between them.
pub(crate) async fn read_page_with_receipts(
    db: Arc<Database>,
    query: HistoryQuery,
    event_types: Option<Vec<i64>>,
    download: Option<String>,
) -> std::result::Result<ApiPage<HistoryEvent>, axum::response::Response> {
    read(db, query, true, event_types.as_deref(), download)
        .await
        .map(|page| page.0)
        .map_err(axum::response::IntoResponse::into_response)
}

async fn list(
    State(db): State<Arc<Database>>,
    query: std::result::Result<Query<HistoryQuery>, QueryRejection>,
) -> Result<Json<ApiPage<HistoryEvent>>> {
    let q = query.map_err(|_| bad())?.0;
    read(db, q, false, None, None).await
}

async fn read(
    db: Arc<Database>,
    q: HistoryQuery,
    receipts: bool,
    event_types: Option<&[i64]>,
    download: Option<String>,
) -> Result<Json<ApiPage<HistoryEvent>>> {
    let (predicate, values) = if receipts {
        let (mut predicate, values) = filter(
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
        (predicate, values)
    } else {
        filter(&q, download)?
    };
    let max_bytes = if receipts {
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
            let mut count_values = values
                .iter()
                .chain(values.iter())
                .chain(values.iter())
                .chain(values.iter())
                .cloned()
                .collect::<Vec<_>>();
            if receipts {
                count_values.extend(values.iter().chain(values.iter()).cloned());
            }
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
            // then (when enabled) grab and failure keys.
            let mut page_values = Vec::new();
            for _ in 0..if receipts { 6 } else { 4 } {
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
            let page = ApiPage {
                items,
                total,
                limit: q.limit,
                offset: q.offset,
            };
            bounded(page, max_bytes)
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

fn bounded(page: ApiPage<HistoryEvent>, max_bytes: usize) -> Result<Json<ApiPage<HistoryEvent>>> {
    if serde_json::to_vec(&page).map_err(|_| storage())?.len() > max_bytes {
        return Err(Error(
            StatusCode::PAYLOAD_TOO_LARGE,
            "history_response_limit",
        ));
    }
    Ok(Json(page))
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
            let sql = ordered_page_sql("", true, None, &q);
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
