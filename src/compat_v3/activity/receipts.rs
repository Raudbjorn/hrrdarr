//! Fail and blocklist any grabbed history record: live client observations
//! follow the live failure policy, while grabs that already left the download
//! client (or came from a Sonarr/Radarr snapshot) are still manually failed
//! and blocklisted.
use super::*;
use crate::{
    commands::failures::{
        MarkFailedInput, mark_history_grab_failed, mark_observed_failed, mark_snapshot_grab_failed,
    },
    history::SourceHistoryIdentity,
    snapshots::Application as SourceApp,
};
use axum::extract::Path;
use libsql::params;
use uuid::Uuid;

const MAX_ROWS: i64 = 4096;
const OBSERVATIONS: &str = "
 SELECT r.id,r.client_id,r.tracking_revision,r.movie_id,e.episode_id,r.series_id,
        s.command_id,p.revision
 FROM tracked_downloads r
 LEFT JOIN rss_candidate_episodes e ON e.candidate_id=r.id
 LEFT JOIN download_refresh_snapshots s ON s.provider_id=r.client_id
    AND s.media_type=r.media_type AND s.provider_revision=r.tracking_revision
 LEFT JOIN download_failure_policies p ON p.provider_id=r.client_id AND p.media_type=r.media_type
 WHERE r.status='observed' AND r.media_type=?1
 AND (EXISTS (SELECT 1 FROM download_failures f WHERE f.candidate_id=r.id)
      OR EXISTS (SELECT 1 FROM rss_hash_claims h WHERE h.candidate_id=r.id AND h.client_id=r.client_id))
 ORDER BY r.id,e.episode_id LIMIT ?2";

struct Receipt {
    key: String,
    receipt_id: Uuid,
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
    let command = row.get::<Option<String>>(6)?.map(parse).transpose()?;
    let policy_revision = row.get(7)?;
    let key = ids::digest(&("receipt", receipt_id, &target))?;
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
    Ok(Receipt {
        key,
        receipt_id,
        input,
    })
}

pub(super) async fn fail(
    State(app): State<Application>,
    Path(raw): Path<String>,
    query: Filters,
    _body: axum::body::Bytes,
) -> Result<StatusCode> {
    Args::new(query)?.finish()?;
    let id = parse_id(&raw)?;
    if id <= 0 {
        return Err(bad());
    }
    let c = app.db.connect().await?;
    let key: String = c
        .query(
            "SELECT identity_hash FROM v3_wire_ids WHERE id=? AND resource='history' AND media_type=?",
            params![id, app.media()],
        )
        .await?
        .next()
        .await?
        .ok_or_else(missing)?
        .get(0)?;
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
            if let Some(input) = observed.input {
                match mark_observed_failed(app.db.clone(), input).await {
                    Ok(_) => return Ok(StatusCode::OK),
                    Err(error) if error.0 == StatusCode::CONFLICT => {}
                    Err(error) => return Err(Failure::native(error)),
                }
            }
            mark_history_grab_failed(app.db, observed.receipt_id, app.domain)
                .await
                .map_err(Failure::native)?;
            return Ok(StatusCode::OK);
        }
    }
    drop(rows);

    let (source_app, label) = if app.is_tv() {
        (SourceApp::Sonarr, "sonarr")
    } else {
        (SourceApp::Radarr, "radarr")
    };
    let mut snap_rows = c
        .query(
            "SELECT fingerprint,source_id FROM snapshot_history_events
             WHERE application=?1 AND event_type='grabbed'
             ORDER BY occurred_at DESC,fingerprint ASC,source_id DESC LIMIT ?2",
            params![label, MAX_ROWS + 1],
        )
        .await?;
    let mut snap_count = 0;
    while let Some(row) = snap_rows.next().await? {
        snap_count += 1;
        if snap_count > MAX_ROWS {
            return Err(unavailable());
        }
        let fingerprint: String = row.get(0)?;
        let source_id: i64 = row.get(1)?;
        let identity = SourceHistoryIdentity {
            application: source_app,
            fingerprint: fingerprint.clone(),
            source_id,
        };
        if ids::digest(&("snapshot", &identity))? == key {
            drop(snap_rows);
            drop(c);
            mark_snapshot_grab_failed(app.db, label, &fingerprint, source_id, app.domain)
                .await
                .map_err(Failure::native)?;
            return Ok(StatusCode::OK);
        }
    }
    Err(missing())
}
