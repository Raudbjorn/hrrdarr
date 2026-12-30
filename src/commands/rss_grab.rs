//! Queue grabs wake existing receipts. Only the worker can submit to a client.
use super::*;
use axum::Extension;
use std::collections::BTreeSet;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Batch {
    ids: Vec<Uuid>,
}

pub(super) fn routes() -> Router<Arc<Database>> {
    let mut routes = Router::new();
    for media in [MediaDomain::Tv, MediaDomain::Movies] {
        let base = format!("/api/v1/{}/queue/grab", domain(media));
        routes = routes
            .route(&format!("{base}/{{id}}"), post(one).layer(Extension(media)))
            .route(&format!("{base}/bulk"), post(bulk).layer(Extension(media)))
            .route(
                &format!("/api/v1/{}/queue/remove-pending", domain(media)),
                post(remove).layer(Extension(media)),
            );
    }
    routes
}

#[derive(Deserialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
pub(crate) struct PendingRemoval {
    ids: Vec<Uuid>,
    blocklist: bool,
}

async fn remove(
    State(db): State<Arc<Database>>,
    Extension(media): Extension<MediaDomain>,
    Json(input): Json<PendingRemoval>,
) -> Result<Json<usize>> {
    let ids = input.ids;
    if ids.is_empty() || ids.len() > 100 || ids.iter().collect::<BTreeSet<_>>().len() != ids.len() {
        return Err(bad());
    }
    let c = connection(&db).await?;
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await?;
    let result = async {
        for &id in &ids {
            cancel_pending_in_transaction(&tx, id, media).await?;
            if input.blocklist {
                tx.execute("INSERT INTO download_failures(candidate_id,failed_at,manual,blocklisted,replacement) VALUES(?,?,1,1,'disabled')",params![id.to_string(),now()?]).await?;
            }
        }
        Ok(Json(ids.len()))
    }.await;
    finish(tx, result).await
}

async fn one(
    State(db): State<Arc<Database>>,
    Extension(media): Extension<MediaDomain>,
    Path(id): Path<Uuid>,
) -> Result<(StatusCode, Json<usize>)> {
    admit(&db, media, vec![id]).await
}

async fn bulk(
    State(db): State<Arc<Database>>,
    Extension(media): Extension<MediaDomain>,
    input: std::result::Result<Json<Batch>, JsonRejection>,
) -> Result<(StatusCode, Json<usize>)> {
    let Json(batch) = input.map_err(|e| Error(e.status(), "invalid_queue_grab"))?;
    admit(&db, media, batch.ids).await
}

async fn admit(
    db: &Database,
    media: MediaDomain,
    ids: Vec<Uuid>,
) -> Result<(StatusCode, Json<usize>)> {
    if ids.is_empty() || ids.len() > 100 || ids.iter().collect::<BTreeSet<_>>().len() != ids.len() {
        return Err(bad());
    }
    let c = connection(db).await?;
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await?;
    let result = async {
        for &id in &ids {
            request(&tx, id, media).await?;
        }
        Ok((StatusCode::ACCEPTED, Json(ids.len())))
    }
    .await;
    finish(tx, result).await
}

pub(crate) async fn request(c: &Connection, id: Uuid, media: MediaDomain) -> Result<()> {
    if c.is_autocommit() {
        return Err(conflict());
    }
    let work = candidate(c, id).await?;
    let p = work.public;
    if p.source.media_type != media {
        return Err(Error(StatusCode::NOT_FOUND, "rss_candidate_not_found"));
    }
    if p.status != "pending"
        || !matches!(p.origin, super::super::search::CandidateOrigin::Rss)
        || !dispatchable(&p.target)
        || !p.client_attempts.is_empty()
        || p.attempts != 0
        || work.identity.is_some()
        || work.payload.is_none()
        || p.error_code.is_some()
        || !(p.reasons.is_empty() || p.reasons == ["configured_delay"])
    {
        return Err(conflict());
    }
    if p.queue_grab_requested {
        return Ok(());
    }
    if c.execute("UPDATE rss_candidates SET queue_grab_requested=1,not_before=NULL,
        decision_reasons_json='[]',updated_at=? WHERE id=? AND status='pending'
        AND search_result_id IS NULL AND NOT EXISTS(SELECT 1 FROM rss_hash_claims WHERE candidate_id=rss_candidates.id)",
        params![now()?,id.to_string()]).await? != 1 {return Err(conflict());}
    Ok(())
}

pub(super) fn apply(p: &RssCandidate, decision: &mut crate::search::ReleaseDecision) {
    if p.queue_grab_requested
        && matches!(p.origin, super::super::search::CandidateOrigin::Rss)
        && decision.disposition == Disposition::Delay
        && decision.reasons == ["configured_delay"]
    {
        decision.disposition = Disposition::Accept;
        decision.reasons.clear();
        decision.not_before = None;
    }
}
