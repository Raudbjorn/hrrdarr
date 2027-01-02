//! Resolve the exact imported identity, including its immutable snapshot
//! fingerprint. The native removal owns validation, tombstones and atomicity.
use super::*;
use crate::snapshots::Application as Source;
use axum::extract::Path;
use blocklist::{BlocklistFailureIdentity, BlocklistIdentity, BlocklistSnapshotIdentity};
use std::collections::BTreeSet;

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Batch {
    pub(super) ids: Vec<i32>,
}

pub(super) async fn one(
    State(app): State<Application>,
    Path(raw): Path<String>,
    query: Filters,
) -> Result<StatusCode> {
    Args::new(query)?.finish()?;
    remove(&app, vec![parse_id(&raw)?]).await
}

pub(super) async fn bulk(
    State(app): State<Application>,
    query: Filters,
    input: std::result::Result<Json<Batch>, axum::extract::rejection::JsonRejection>,
) -> Result<StatusCode> {
    Args::new(query)?.finish()?;
    let Json(batch) = input.map_err(Failure::json)?;
    remove(&app, batch.ids).await
}

async fn remove(app: &Application, requested: Vec<i32>) -> Result<StatusCode> {
    if requested.is_empty()
        || requested.len() > blocklist::MAX_SCOPED_REMOVAL
        || requested.iter().any(|id| *id <= 0)
    {
        return Err(bad());
    }
    let c = app.db.connect().await?;
    let mut rows=c.query("SELECT identity_hash FROM v3_wire_ids WHERE resource='blocklist' AND media_type=? AND id IN (SELECT value FROM json_each(?))",libsql::params![app.media(),serde_json::to_string(&requested).map_err(|_|bad())?]).await?;
    let mut keys = BTreeSet::new();
    while let Some(row) = rows.next().await? {
        keys.insert(row.get::<String>(0)?);
    }
    drop(rows);
    if requested.iter().collect::<BTreeSet<_>>().len() != requested.len() {
        return Err(bad());
    }
    if keys.len() != requested.len() {
        return Err(missing());
    }
    let (application, label) = if app.is_tv() {
        (Source::Sonarr, "sonarr")
    } else {
        (Source::Radarr, "radarr")
    };
    // Include removed provenance for safe retries. Never default to the
    // first matching source ID or scan an unbounded snapshot collection.
    const MAX_IDENTITIES: i64 = 10_000;
    let mut rows=c.query("SELECT fingerprint,source_id FROM snapshot_blocklist WHERE application=? ORDER BY fingerprint,source_id LIMIT ?",libsql::params![label,MAX_IDENTITIES+1]).await?;
    let mut ids = vec![];
    let mut seen = 0;
    while let Some(row) = rows.next().await? {
        seen += 1;
        if seen > MAX_IDENTITIES {
            return Err(unavailable());
        }
        let identity = BlocklistIdentity::Snapshot(BlocklistSnapshotIdentity {
            application,
            fingerprint: row.get(0)?,
            source_id: row.get(1)?,
        });
        if keys.remove(&ids::digest(&identity)?) {
            ids.push(identity);
            if keys.is_empty() {
                break;
            }
        }
    }
    drop(rows);
    if !keys.is_empty() {
        let mut rows = c
            .query(
                "SELECT f.candidate_id FROM download_failures f JOIN rss_candidates r ON r.id=f.candidate_id
                 WHERE r.media_type=? ORDER BY f.failed_at DESC",
                [app.media()],
            )
            .await?;
        // The blocklist also lists old failures, so this reads until every ID is found.
        while !keys.is_empty()
            && let Some(row) = rows.next().await?
        {
            let receipt_id =
                uuid::Uuid::parse_str(&row.get::<String>(0)?).map_err(|_| unavailable())?;
            let identity = BlocklistIdentity::Failure(BlocklistFailureIdentity { receipt_id });
            if keys.remove(&ids::digest(&identity)?) {
                ids.push(identity);
            }
        }
    }
    if !keys.is_empty() {
        let mut rows = c
            .query(
                "SELECT id FROM snapshot_history_failures WHERE media_type=? ORDER BY failed_at DESC",
                [app.media()],
            )
            .await?;
        while !keys.is_empty()
            && let Some(row) = rows.next().await?
        {
            let receipt_id =
                uuid::Uuid::parse_str(&row.get::<String>(0)?).map_err(|_| unavailable())?;
            let identity = BlocklistIdentity::Failure(BlocklistFailureIdentity { receipt_id });
            if keys.remove(&ids::digest(&identity)?) {
                ids.push(identity);
            }
        }
    }
    drop(c);
    if !keys.is_empty() {
        return Err(missing());
    }
    blocklist::remove_scoped(&app.db, ids)
        .await
        .map_err(Failure::native)?;
    Ok(StatusCode::OK)
}
