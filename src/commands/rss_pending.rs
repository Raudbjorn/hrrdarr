//! Bounded cross-command pending cohorts. External-action ownership is never reassigned.
use super::*;
use std::collections::HashMap;

pub(super) struct Pending {
    pub work: CandidateWork,
    pub release: indexer::Release,
    /// Oldest publication among the releases that overlap this one, itself included. It belongs
    /// to the candidate, not to the cohort it is compared in, so its delay is the same everywhere.
    pub oldest: Option<i64>,
}
/// The episodes or the movie of a target. Comparable only between targets of one title.
fn members(target: &ReleaseTarget) -> &[i64] {
    match target {
        ReleaseTarget::Tv { episode_ids, .. } => episode_ids,
        ReleaseTarget::Movies { movie_id } => std::slice::from_ref(movie_id),
    }
}
fn item_members(item: &Pending) -> &[i64] {
    item.work.public.target.as_ref().map_or(&[], members)
}
fn overlaps(a: &ReleaseTarget, b: &ReleaseTarget) -> bool {
    match (a, b) {
        (ReleaseTarget::Movies { movie_id: a }, ReleaseTarget::Movies { movie_id: b }) => a == b,
        (
            ReleaseTarget::Tv {
                series_id: a,
                episode_ids: ae,
            },
            ReleaseTarget::Tv {
                series_id: b,
                episode_ids: be,
            },
        ) => a == b && ae.iter().any(|id| be.contains(id)),
        _ => false,
    }
}
pub(super) fn decode(client: &RefreshClient, work: &CandidateWork) -> Result<indexer::Release> {
    let mut bytes = client
        .open_release(
            &payload_context(work.public.id, work.public.source),
            work.payload.as_deref().ok_or_else(bad)?,
        )
        .map_err(|error| Error(StatusCode::SERVICE_UNAVAILABLE, error.code))?;
    let decoded = indexer::decode_private(&bytes);
    bytes.fill(0);
    decoded.map_err(|_| bad())
}
// Preparation has already selected an owner. Continue that exact receipt before
// processing older pending siblings that still supply its publication-age evidence.
async fn prepared_owner(c: &Connection, target: &ReleaseTarget) -> Result<Option<CandidateWork>> {
    let (column, owner, media) = match target {
        ReleaseTarget::Tv { series_id, .. } => ("series_id", *series_id, "tv"),
        ReleaseTarget::Movies { movie_id } => ("movie_id", *movie_id, "movies"),
    };
    let mut rows = c.query(&format!("SELECT id FROM rss_candidates WHERE media_type=? AND {column}=? AND status='prepared' ORDER BY created_at,id"), params![media,owner]).await?;
    let mut ids = Vec::new();
    while let Some(row) = rows.next().await? {
        if ids.len() >= 1024 {
            return Err(Error(StatusCode::TOO_MANY_REQUESTS, "candidate_limit"));
        }
        ids.push(Uuid::parse_str(&row.get::<String>(0)?).map_err(|_| bad())?);
    }
    drop(rows);
    for id in ids {
        let work = match candidate(c, id).await {
            Ok(work) => work,
            Err(error) => {
                settle_due_error(c, id, error).await?;
                continue;
            }
        };
        if work
            .public
            .target
            .as_ref()
            .is_some_and(|other| overlaps(target, other))
        {
            // Preserve origin, including explicit UserSearch. process_candidate reads
            // that receipt's own authority and current policy/source/identity again.
            return Ok(Some(work));
        }
    }
    Ok(None)
}
pub(super) async fn cohort(
    c: &Connection,
    client: &RefreshClient,
    target: &ReleaseTarget,
) -> Result<Vec<Pending>> {
    let mut items = title_items(c, client, target).await?;
    items.retain(|item| {
        item.work
            .public
            .target
            .as_ref()
            .is_some_and(|other| overlaps(target, other))
    });
    Ok(items)
}
/// Every release that following winners from `target` can reach.
fn reachable(items: Vec<Pending>, target: &ReleaseTarget) -> Vec<Pending> {
    let mut holders: HashMap<i64, Vec<usize>> = HashMap::new();
    for (index, item) in items.iter().enumerate() {
        for member in item_members(item) {
            holders.entry(*member).or_default().push(index);
        }
    }
    let mut found = vec![false; items.len()];
    let mut open = members(target).to_vec();
    while let Some(member) = open.pop() {
        // Removing the entry visits each member once.
        for index in holders.remove(&member).unwrap_or_default() {
            if !std::mem::replace(&mut found[index], true) {
                open.extend(item_members(&items[index]));
            }
        }
    }
    items
        .into_iter()
        .zip(found)
        .filter_map(|(item, found)| found.then_some(item))
        .collect()
}
/// All pending RSS releases of the target's series or movie.
async fn title_items(
    c: &Connection,
    client: &RefreshClient,
    target: &ReleaseTarget,
) -> Result<Vec<Pending>> {
    let (column, owner, media) = match target {
        ReleaseTarget::Tv { series_id, .. } => ("series_id", *series_id, "tv"),
        ReleaseTarget::Movies { movie_id } => ("movie_id", *movie_id, "movies"),
    };
    // No LIMIT: the dispatch cap bounds all pending candidates, and truncating the set
    // could change either its oldest publication or its highest-ranked release.
    let mut rows = c.query(&format!("SELECT id FROM rss_candidates WHERE media_type=? AND {column}=? AND status='pending' ORDER BY id"), params![media,owner]).await?;
    let mut ids = Vec::new();
    while let Some(row) = rows.next().await? {
        if ids.len() >= 1024 {
            return Err(Error(StatusCode::TOO_MANY_REQUESTS, "candidate_limit"));
        }
        ids.push(Uuid::parse_str(&row.get::<String>(0)?).map_err(|_| bad())?);
    }
    drop(rows);
    let mut output = Vec::new();
    for id in ids {
        let work = match candidate(c, id).await {
            Ok(work) => work,
            Err(error) => {
                if transient_local_error(error.1) {
                    return Err(error);
                }
                eprintln!(
                    "event=rss_pending_invalid candidate_id={id} code={}",
                    error.1
                );
                if !c.is_autocommit() {
                    settle_due_error(c, id, error).await?;
                }
                continue;
            }
        };
        // Explicit search has already selected its offer; it is not an RSS delay candidate.
        if !matches!(
            work.public.origin,
            super::super::search::CandidateOrigin::Rss
        ) {
            continue;
        }
        match decode(client, &work) {
            Ok(release) => output.push(Pending {
                work,
                release,
                oldest: None,
            }),
            Err(error) => {
                // Do not discard an unrelated valid receipt because a sibling cannot
                // be decoded. Settle that exact row only under the current writer.
                eprintln!(
                    "event=rss_pending_unreadable candidate_id={id} code={}",
                    error.1
                );
                if !c.is_autocommit() {
                    settle_due_error(c, id, error).await?;
                }
            }
        }
    }
    let mut ages: HashMap<i64, i64> = HashMap::new();
    for item in &output {
        if let Some(age) = crate::search::timestamp(&item.release.metadata.published_at) {
            for member in item_members(item) {
                ages.entry(*member)
                    .and_modify(|oldest| *oldest = age.min(*oldest))
                    .or_insert(age);
            }
        }
    }
    for item in &mut output {
        item.oldest = item_members(item)
            .iter()
            .filter_map(|member| ages.get(member))
            .min()
            .copied();
    }
    Ok(output)
}
pub(super) fn oldest(items: &[Pending]) -> Option<i64> {
    items
        .iter()
        .filter_map(|item| crate::search::timestamp(&item.release.metadata.published_at))
        .min()
}
pub(super) async fn evaluate(
    c: &Connection,
    client: &RefreshClient,
    media: MediaDomain,
    indexer: Uuid,
    release: &indexer::Release,
    context: SearchContext,
    timestamp: i64,
    operation: &mut crate::release_profile_terms::OperationEvidence,
) -> Result<crate::search::ReleaseDecision> {
    let decision = crate::search::evaluate_with_evidence(
        c, media, indexer, release, context, timestamp, operation,
    )
    .await
    .map_err(|error| Error(StatusCode::INTERNAL_SERVER_ERROR, error.0))?;
    let Some(target) = decision.target.as_ref() else {
        return Ok(decision);
    };
    if context != SearchContext::Rss
        || !matches!(
            crate::search::delay::select(c, media, target)
                .await
                .map_err(|error| Error(StatusCode::INTERNAL_SERVER_ERROR, error.0))?,
            crate::delay_profiles::EffectiveDelay::Profile { .. }
        )
    {
        return Ok(decision);
    }
    let items = cohort(c, client, target).await?;
    crate::search::evaluate_with_pending(
        c,
        media,
        indexer,
        release,
        context,
        timestamp,
        oldest(&items),
        operation,
    )
    .await
    .map_err(|error| Error(StatusCode::INTERNAL_SERVER_ERROR, error.0))
}
pub(super) async fn best(
    c: &Connection,
    items: &[Pending],
    timestamp: i64,
    operation: &mut crate::release_profile_terms::OperationEvidence,
) -> Result<Option<Uuid>> {
    if c.is_autocommit() {
        return Err(bad());
    }
    let mut best: Option<((bool, crate::search::revision::ReleasePreference), Uuid)> = None;
    for item in items {
        let p = &item.work.public;
        if matches!(
            p.error_code.as_deref(),
            Some("download_client_unavailable" | "local_storage_retry")
        ) && p.not_before.is_some_and(|due| due > timestamp)
        {
            continue;
        }
        if !dispatchable(&p.target) || !valid_target(c, p.source, p.origin.operation()).await? {
            continue;
        }
        let mut decision = match crate::search::evaluate_with_pending(
            c,
            p.source.media_type,
            p.source.indexer_id,
            &item.release,
            SearchContext::Rss,
            timestamp,
            item.oldest,
            operation,
        )
        .await
        {
            Ok(decision) => decision,
            Err(error) => {
                // Attribute permanent validation failures to the sibling that caused
                // them. Transient catalog/storage failures abort this transaction.
                settle_due_error(c, p.id, Error(StatusCode::INTERNAL_SERVER_ERROR, error.0))
                    .await?;
                continue;
            }
        };
        grab::apply(p, &mut decision);
        if decision.disposition != Disposition::Accept || decision.target != p.target {
            continue;
        }
        let rank = match crate::search::revision::release_preference(
            c,
            p.source.media_type,
            &item.release,
            &decision,
        )
        .await
        {
            Ok(rank) => rank,
            Err(error) => {
                settle_due_error(c, p.id, Error(StatusCode::INTERNAL_SERVER_ERROR, error.0))
                    .await?;
                continue;
            }
        };
        let rank = (p.queue_grab_requested, rank);
        if best
            .as_ref()
            .is_none_or(|(prior, id)| rank > *prior || (rank == *prior && p.id < *id))
        {
            best = Some((rank, p.id));
        }
    }
    Ok(best.map(|(_, id)| id))
}
pub(super) async fn select_work(
    db: &Database,
    client: &RefreshClient,
    work: CandidateWork,
    operation: &mut crate::release_profile_terms::OperationEvidence,
) -> Result<CandidateWork> {
    if work.public.status != "pending"
        || !matches!(
            work.public.origin,
            super::super::search::CandidateOrigin::Rss
        )
    {
        return Ok(work);
    }
    let Some(target) = work.public.target.as_ref() else {
        return Ok(work);
    };
    let c = connection(db).await?;
    // Compile only outside the writer. Following a pack leads to releases that do not overlap the
    // first target, so everything reachable is warmed; it is all read afresh below.
    for item in reachable(title_items(&c, client, target).await?, target) {
        if let Err(error) = crate::search::evaluate_with_evidence(
            &c,
            item.work.public.source.media_type,
            item.work.public.source.indexer_id,
            &item.release,
            SearchContext::Rss,
            now()?,
            operation,
        )
        .await
        {
            if transient_local_error(error.0) {
                return Err(Error(StatusCode::INTERNAL_SERVER_ERROR, error.0));
            }
            // Prewarm is not a writer: defer permanent per-item settlement until
            // the current-policy evaluation inside the Immediate transaction.
            eprintln!(
                "event=rss_pending_prewarm_invalid candidate_id={} code={}",
                item.work.public.id, error.0
            );
        }
    }
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await?;
    let outcome = async {
        let current = candidate(&tx, work.public.id).await?;
        if current.public.status != "pending" || current.public.target.as_ref() != Some(target) {
            return Ok(current);
        }
        // A pack competes with releases for each of its episodes, so the winner here can lose
        // elsewhere. Follow it to the release that nothing overlapping beats. Eligibility and
        // rank belong to each candidate and the time is fixed, so every step from a winner ranks
        // higher and this ends. Stopping early would select the same losing pack forever.
        let timestamp = now()?;
        let mut current = current;
        loop {
            let Some(target) = current.public.target.clone() else {
                return Ok(current);
            };
            if let Some(owner) = prepared_owner(&tx, &target).await? {
                return Ok(owner);
            }
            let items = cohort(&tx, client, &target).await?;
            match best(&tx, &items, timestamp, operation).await? {
                Some(winner) if winner != current.public.id => {
                    current = candidate(&tx, winner).await?;
                }
                _ => return Ok(current),
            }
        }
    }
    .await;
    finish(tx, outcome).await
}
