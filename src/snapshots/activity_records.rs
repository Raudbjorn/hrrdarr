//! Snapshot adapters for `PendingReleases` and `DownloadHistory` across Sonarr and Radarr.
//! Credential-like JSON keys and URL query strings are scrubbed before persistence into active tables.
use super::{
    sidecars::{consume, map_id, opt_text, source_owners},
    *,
};
use serde_json::{Map, Value as Json};
use std::collections::BTreeSet;

const PENDING: &str = "PendingReleases";
const DL_HISTORY: &str = "DownloadHistory";

pub(super) struct PendingReleaseEntry {
    source_id: i64,
    owner_source_id: i64,
    title: String,
    added: String,
    reason: i64,
    release_json: String,
    parsed_info_json: Option<String>,
    additional_info_json: Option<String>,
}

pub(super) struct DownloadHistoryEntry {
    source_id: i64,
    event_type: i64,
    owner_source_id: i64,
    download_id: String,
    source_title: String,
    occurred_at: String,
    protocol: Option<i64>,
    indexer_id: Option<i64>,
    download_client_id: Option<i64>,
    release_json: Option<String>,
    data_json: Option<String>,
}

#[derive(Default)]
pub(super) struct ActivityPlan {
    pending_releases: Vec<PendingReleaseEntry>,
    download_history: Vec<DownloadHistoryEntry>,
}

/// Strips credential-like fields and URL query strings so passkeys/API keys never enter
/// active `pending_releases` or `download_history` rows (full raw rows stay in `snapshot_records`).
fn sanitize_json_payload(raw: &str) -> Option<String> {
    let parsed: Json = serde_json::from_str(raw).ok()?;
    let sanitized = scrub_json(parsed);
    let encoded = serde_json::to_string(&sanitized).ok()?;
    (encoded.len() <= 65_536).then_some(encoded)
}

fn strip_url_query(s: &str, force_url_field: bool) -> String {
    let lower_prefix = s.get(..8).unwrap_or(s).to_ascii_lowercase();
    let looks_like_http_url =
        lower_prefix.starts_with("http://") || lower_prefix.starts_with("https://");
    if (force_url_field || looks_like_http_url)
        && let Some((prefix, _)) = s.split_once('?')
    {
        return prefix.to_owned();
    }
    s.to_owned()
}

fn scrub_json(val: Json) -> Json {
    match val {
        Json::Object(map) => {
            let mut clean = Map::new();
            for (k, v) in map {
                let lower = k.to_ascii_lowercase();
                if lower.contains("apikey")
                    || lower.contains("api_key")
                    || lower.contains("passkey")
                    || lower.contains("password")
                    || lower.contains("secret")
                    || lower.contains("token")
                    || lower.contains("cookie")
                {
                    continue;
                }
                let is_url_field = lower.ends_with("url")
                    || lower.ends_with("uri")
                    || lower == "guid"
                    || lower == "link";
                let next = match v {
                    Json::String(s) => Json::String(strip_url_query(&s, is_url_field)),
                    other => scrub_json(other),
                };
                clean.insert(k, next);
            }
            Json::Object(clean)
        }
        Json::Array(arr) => Json::Array(arr.into_iter().map(scrub_json).collect()),
        Json::String(s) => Json::String(strip_url_query(&s, false)),
        other => other,
    }
}

fn read_pending_releases(
    source: &Source,
    tv: bool,
    owners: &BTreeSet<i64>,
    unsupported: &mut Vec<Unsupported>,
) -> Result<Vec<PendingReleaseEntry>> {
    let Some(tbl) = source.tables.get(PENDING) else {
        return Ok(Vec::new());
    };
    if tbl.rows.len() > 20_000 {
        return Err(ImportError("snapshot exceeds pending releases row limit"));
    }
    let owner_col = if tv { "SeriesId" } else { "MovieId" };
    let parsed_col = if tv {
        "ParsedEpisodeInfo"
    } else {
        "ParsedMovieInfo"
    };
    for req in ["Id", owner_col, "Title", "Added", "Release"] {
        if !tbl.columns.iter().any(|c| c == req) {
            return Err(ImportError(
                "source PendingReleases schema does not match supported layout",
            ));
        }
    }
    consume(
        unsupported,
        PENDING,
        &[
            "Id",
            owner_col,
            "Title",
            "Added",
            "Release",
            parsed_col,
            "AdditionalInfo",
            "Reason",
        ],
    );
    let mut seen_ids = BTreeSet::new();
    let mut out = Vec::new();
    for row in &tbl.rows {
        let source_id = positive(row, "Id")?;
        if !seen_ids.insert(source_id) {
            return Err(ImportError("duplicate source pending release id"));
        }
        let owner_source_id = integer(row, owner_col)?;
        if owner_source_id <= 0 || !owners.contains(&owner_source_id) {
            profiles::issue(unsupported, PENDING, "target.unresolved");
            continue;
        }
        let Some(title) = opt_text(row, "Title", 1024)? else {
            profiles::issue(unsupported, PENDING, "Title.unsupported");
            continue;
        };
        let added = history::date(text(row, "Added")?)?;
        let reason = match row.get("Reason") {
            None | Some(Value::Null) => 0,
            Some(Value::Integer(n)) if (0..=16).contains(n) => *n,
            _ => {
                profiles::issue(unsupported, PENDING, "Reason.unsupported");
                continue;
            }
        };
        let Some(release_json) =
            opt_text(row, "Release", 65_536)?.and_then(|raw| sanitize_json_payload(&raw))
        else {
            profiles::issue(unsupported, PENDING, "Release.unsupported");
            continue;
        };
        let parsed_info_json =
            opt_text(row, parsed_col, 65_536)?.and_then(|raw| sanitize_json_payload(&raw));
        let additional_info_json =
            opt_text(row, "AdditionalInfo", 65_536)?.and_then(|raw| sanitize_json_payload(&raw));
        out.push(PendingReleaseEntry {
            source_id,
            owner_source_id,
            title,
            added,
            reason,
            release_json,
            parsed_info_json,
            additional_info_json,
        });
    }
    Ok(out)
}

fn read_download_history(
    source: &Source,
    tv: bool,
    owners: &BTreeSet<i64>,
    unsupported: &mut Vec<Unsupported>,
) -> Result<Vec<DownloadHistoryEntry>> {
    let Some(tbl) = source.tables.get(DL_HISTORY) else {
        return Ok(Vec::new());
    };
    if tbl.rows.len() > 100_000 {
        return Err(ImportError("snapshot exceeds download history row limit"));
    }
    let owner_col = if tv { "SeriesId" } else { "MovieId" };
    for req in [
        "Id",
        "EventType",
        owner_col,
        "DownloadId",
        "SourceTitle",
        "Date",
    ] {
        if !tbl.columns.iter().any(|c| c == req) {
            return Err(ImportError(
                "source DownloadHistory schema does not match supported layout",
            ));
        }
    }
    consume(
        unsupported,
        DL_HISTORY,
        &[
            "Id",
            "EventType",
            owner_col,
            "DownloadId",
            "SourceTitle",
            "Date",
            "Protocol",
            "IndexerId",
            "DownloadClientId",
            "Release",
            "Data",
        ],
    );
    let mut seen_ids = BTreeSet::new();
    let mut out = Vec::new();
    for row in &tbl.rows {
        let source_id = positive(row, "Id")?;
        if !seen_ids.insert(source_id) {
            return Err(ImportError("duplicate source download history id"));
        }
        let event_type = integer(row, "EventType")?;
        if !(0..=16).contains(&event_type) {
            profiles::issue(unsupported, DL_HISTORY, "EventType.unsupported");
            continue;
        }
        let owner_source_id = integer(row, owner_col)?;
        if owner_source_id <= 0 || !owners.contains(&owner_source_id) {
            profiles::issue(unsupported, DL_HISTORY, "target.unresolved");
            continue;
        }
        let Some(download_id) =
            opt_text(row, "DownloadId", 256)?.filter(|s| !s.chars().any(char::is_control))
        else {
            profiles::issue(unsupported, DL_HISTORY, "DownloadId.unsupported");
            continue;
        };
        let Some(source_title) = opt_text(row, "SourceTitle", 1024)? else {
            profiles::issue(unsupported, DL_HISTORY, "SourceTitle.unsupported");
            continue;
        };
        let occurred_at = history::date(text(row, "Date")?)?;
        let protocol = match row.get("Protocol") {
            None | Some(Value::Null) => None,
            Some(Value::Integer(n)) if (0..=2).contains(n) => Some(*n),
            _ => None,
        };
        let indexer_id = match row.get("IndexerId") {
            None | Some(Value::Null) => None,
            Some(Value::Integer(n)) if *n >= 0 => Some(*n),
            _ => None,
        };
        let download_client_id = match row.get("DownloadClientId") {
            None | Some(Value::Null) => None,
            Some(Value::Integer(n)) if *n >= 0 => Some(*n),
            _ => None,
        };
        let release_json =
            opt_text(row, "Release", 65_536)?.and_then(|raw| sanitize_json_payload(&raw));
        let data_json = opt_text(row, "Data", 65_536)?.and_then(|raw| sanitize_json_payload(&raw));
        out.push(DownloadHistoryEntry {
            source_id,
            event_type,
            owner_source_id,
            download_id,
            source_title,
            occurred_at,
            protocol,
            indexer_id,
            download_client_id,
            release_json,
            data_json,
        });
    }
    Ok(out)
}

pub(super) fn read(
    source: &Source,
    app: Application,
    unsupported: &mut Vec<Unsupported>,
) -> Result<ActivityPlan> {
    let tv = matches!(app, Application::Sonarr);
    let owners = source_owners(source, tv)?;
    Ok(ActivityPlan {
        pending_releases: read_pending_releases(source, tv, &owners, unsupported)?,
        download_history: read_download_history(source, tv, &owners, unsupported)?,
    })
}

pub(super) async fn write(
    conn: &Connection,
    plan: &ActivityPlan,
    report: &mut Report,
) -> Result<()> {
    write_pending_releases(conn, &plan.pending_releases, report).await?;
    write_download_history(conn, &plan.download_history, report).await
}

async fn write_pending_releases(
    conn: &Connection,
    items: &[PendingReleaseEntry],
    report: &mut Report,
) -> Result<()> {
    let app = report.application.name();
    let tv = matches!(report.application, Application::Sonarr);
    let (media, owner_table, owner_col) = if tv {
        ("tv", "series", "series_id")
    } else {
        ("movies", "movies", "movie_id")
    };
    for item in items {
        let Some(owner_id) = map_id(conn, report, owner_table, item.owner_source_id).await? else {
            report.conflicts += 1;
            continue;
        };
        let existing = conn
            .query(
                &format!(
                    "SELECT id,{owner_col},title,added,reason,release_json,parsed_info_json,additional_info_json
                     FROM pending_releases WHERE application=?1 AND fingerprint=?2 AND source_id=?3"
                ),
                params![app, report.fingerprint.clone(), item.source_id],
            )
            .await?
            .next()
            .await?;
        let dest_id = if let Some(row) = existing {
            let id: i64 = row.get(0)?;
            let same = row.get::<i64>(1)? == owner_id
                && row.get::<String>(2)? == item.title
                && row.get::<String>(3)? == item.added
                && row.get::<i64>(4)? == item.reason
                && row.get::<String>(5)? == item.release_json
                && row.get::<Option<String>>(6)? == item.parsed_info_json
                && row.get::<Option<String>>(7)? == item.additional_info_json;
            if same {
                report.duplicates += 1;
                id
            } else {
                report.conflicts += 1;
                continue;
            }
        } else {
            conn.execute(
                &format!(
                    "INSERT INTO pending_releases(application,fingerprint,source_id,media_type,{owner_col},title,added,reason,release_json,parsed_info_json,additional_info_json)
                     VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)"
                ),
                params![
                    app,
                    report.fingerprint.clone(),
                    item.source_id,
                    media,
                    owner_id,
                    item.title.clone(),
                    item.added.clone(),
                    item.reason,
                    item.release_json.clone(),
                    item.parsed_info_json.clone(),
                    item.additional_info_json.clone()
                ],
            )
            .await?;
            report.mapped += 1;
            conn.last_insert_rowid()
        };
        conn.execute(
            "INSERT INTO snapshot_mappings(application,fingerprint,destination_table,source_id,destination_id)
             VALUES(?1,?2,'pending_releases',?3,?4) ON CONFLICT DO NOTHING",
            params![app, report.fingerprint.clone(), item.source_id, dest_id],
        )
        .await?;
    }
    Ok(())
}

async fn write_download_history(
    conn: &Connection,
    items: &[DownloadHistoryEntry],
    report: &mut Report,
) -> Result<()> {
    let app = report.application.name();
    let tv = matches!(report.application, Application::Sonarr);
    let (media, owner_table, owner_col) = if tv {
        ("tv", "series", "series_id")
    } else {
        ("movies", "movies", "movie_id")
    };
    for item in items {
        let Some(owner_id) = map_id(conn, report, owner_table, item.owner_source_id).await? else {
            report.conflicts += 1;
            continue;
        };
        let existing = conn
            .query(
                &format!(
                    "SELECT id,event_type,{owner_col},download_id,source_title,occurred_at,protocol,indexer_id,download_client_id,release_json,data_json
                     FROM download_history WHERE application=?1 AND fingerprint=?2 AND source_id=?3"
                ),
                params![app, report.fingerprint.clone(), item.source_id],
            )
            .await?
            .next()
            .await?;
        let dest_id = if let Some(row) = existing {
            let id: i64 = row.get(0)?;
            let same = row.get::<i64>(1)? == item.event_type
                && row.get::<i64>(2)? == owner_id
                && row.get::<String>(3)? == item.download_id
                && row.get::<String>(4)? == item.source_title
                && row.get::<String>(5)? == item.occurred_at
                && row.get::<Option<i64>>(6)? == item.protocol
                && row.get::<Option<i64>>(7)? == item.indexer_id
                && row.get::<Option<i64>>(8)? == item.download_client_id
                && row.get::<Option<String>>(9)? == item.release_json
                && row.get::<Option<String>>(10)? == item.data_json;
            if same {
                report.duplicates += 1;
                id
            } else {
                report.conflicts += 1;
                continue;
            }
        } else {
            conn.execute(
                &format!(
                    "INSERT INTO download_history(application,fingerprint,source_id,media_type,event_type,{owner_col},download_id,source_title,occurred_at,protocol,indexer_id,download_client_id,release_json,data_json)
                     VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14)"
                ),
                params![
                    app,
                    report.fingerprint.clone(),
                    item.source_id,
                    media,
                    item.event_type,
                    owner_id,
                    item.download_id.clone(),
                    item.source_title.clone(),
                    item.occurred_at.clone(),
                    item.protocol,
                    item.indexer_id,
                    item.download_client_id,
                    item.release_json.clone(),
                    item.data_json.clone()
                ],
            )
            .await?;
            report.mapped += 1;
            conn.last_insert_rowid()
        };
        conn.execute(
            "INSERT INTO snapshot_mappings(application,fingerprint,destination_table,source_id,destination_id)
             VALUES(?1,?2,'download_history',?3,?4) ON CONFLICT DO NOTHING",
            params![app, report.fingerprint.clone(), item.source_id, dest_id],
        )
        .await?;
    }
    Ok(())
}
