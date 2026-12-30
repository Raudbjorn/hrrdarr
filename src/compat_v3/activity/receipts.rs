//! A snapshot download ID is not authority to fail a live job. Only expose
//! actionable IDs for native observations, pinned to the retained refresh
//! command, client revision, failure policy, receipt and typed target.
use super::*;
use crate::commands::failures::{MarkFailedInput, mark_observed_failed};
use axum::extract::Path;
use libsql::params;
use uuid::Uuid;

const MAX_ROWS: i64 = 4096;
const OBSERVATIONS: &str = "
 SELECT r.id,r.client_id,r.tracking_revision,r.movie_id,e.episode_id,r.series_id,
        r.observed_hash,s.command_id,p.revision
 FROM tracked_downloads r
 LEFT JOIN rss_candidate_episodes e ON e.candidate_id=r.id
 LEFT JOIN download_refresh_snapshots s ON s.provider_id=r.client_id
    AND s.media_type=r.media_type AND s.provider_revision=r.tracking_revision
 LEFT JOIN download_failure_policies p ON p.provider_id=r.client_id AND p.media_type=r.media_type
 WHERE r.status='observed' AND r.media_type=?1
 AND EXISTS (SELECT 1 FROM rss_hash_claims h WHERE h.candidate_id=r.id AND h.client_id=r.client_id)
 ORDER BY r.id,e.episode_id LIMIT ?2";

struct Receipt {
    key: String,
    input: Option<MarkFailedInput>,
}
fn parse(raw: String) -> Result<Uuid> {
    raw.parse().map_err(|_| unavailable())
}

fn receipt(row: libsql::Row, app: &Application) -> Result<Receipt> {
    let receipt_id = parse(row.get(0)?)?;
    let provider_id = parse(row.get(1)?)?;
    let provider_revision: i64 = row.get(2)?;
    let movie = row.get(3)?;
    let episode = row.get(4)?;
    let series: Option<i64> = row.get(5)?;
    let target = match (app.is_tv(), series, episode, movie) {
        (true, Some(_), Some(id), None) => MediaTarget::Episode(id),
        (false, None, None, Some(id)) => MediaTarget::Movie(id),
        _ => return Err(unavailable()),
    };
    let hash: String = row.get(6)?;
    let command = row.get::<Option<String>>(7)?.map(parse).transpose()?;
    let policy_revision = row.get(8)?;
    let key = ids::digest(&(
        "receipt",
        receipt_id,
        provider_id,
        provider_revision,
        &target,
        &hash,
        command,
        policy_revision,
    ))?;
    let input = command.map(|command_id| MarkFailedInput {
        receipt_id,
        provider_id,
        provider_revision,
        media_type: app.domain,
        target,
        command_id,
        policy_revision,
        confirm: true,
        history_search: None,
    });
    Ok(Receipt { key, input })
}

pub(super) async fn fail(
    State(app): State<Application>,
    Path(raw): Path<String>,
    query: Filters,
    body: axum::body::Bytes,
) -> Result<StatusCode> {
    Args::new(query)?.finish()?;
    let id = parse_id(&raw)?;
    if id <= 0 || !body.is_empty() {
        return Err(bad());
    }
    let c = app.db.connect().await?;
    let key:String=c.query("SELECT identity_hash FROM v3_wire_ids WHERE id=? AND resource='history' AND media_type=?",params![id,app.media()]).await?.next().await?.ok_or_else(missing)?.get(0)?;
    let mut rows = c
        .query(OBSERVATIONS, params![app.media(), MAX_ROWS + 1])
        .await?;
    let mut count = 0;
    while let Some(row) = rows.next().await? {
        count += 1;
        if count > MAX_ROWS {
            return Err(unavailable());
        }
        let observed = receipt(row, &app)?;
        if observed.key == key {
            drop(rows);
            drop(c);
            let input = observed.input.ok_or(Failure::conflict(
                "This download is not linked to a grab that can be marked as failed",
            ))?;
            mark_observed_failed(app.db, input)
                .await
                .map_err(Failure::native)?;
            return Ok(StatusCode::OK);
        }
    }
    Err(missing())
}
