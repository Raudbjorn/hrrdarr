use super::*;

#[derive(Deserialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
pub(crate) struct ExternalRemoval {
    target: RefreshTarget,
    provider_revision: i64,
    command_id: Uuid,
    hash: String,
    action: ClientControlAction,
}

// A receipt hidden by a revision change, a pending submission or a live scan is not an
// external job. Check again at dispatch, after any newer observation or ownership change.
async fn external(
    c: &Connection,
    provider: String,
    media: MediaDomain,
    revision: i64,
    hash: String,
) -> Result<Option<Owner>> {
    let Some(row) = c.query("SELECT p.implementation FROM providers p JOIN provider_scopes s ON s.provider_id=p.id
        WHERE p.enabled=1 AND p.id=?1 AND p.revision=?2 AND s.media_type=?3
        AND NOT EXISTS (SELECT 1 FROM queue_choices q JOIN download_refresh_snapshots d
            ON d.provider_id=q.provider_id AND d.media_type=q.media_type
            WHERE q.provider_id=?1 AND q.media_type=?3 AND q.hash=?4
            AND (q.status IN ('pending','running') OR q.command_id=d.command_id))
        AND NOT EXISTS (SELECT 1 FROM rss_hash_claims h JOIN rss_candidates r ON r.id=h.candidate_id
            WHERE h.client_id=p.id AND (h.hash=?4 OR r.observed_hash=?4))
        AND NOT EXISTS (SELECT 1 FROM downloaded_scan_commands WHERE requested_provider_id=p.id AND requested_remote_id=?4
            AND status IN ('queued','running','retry_wait'))",params![provider.clone(),revision,domain(media),hash.clone()]).await?.next().await? else {return Ok(None)};
    Ok(Some(Owner {
        provider,
        revision,
        media,
        hash,
        implementation: row.get(0)?,
        imported: false,
        imported_category: None,
        unclaimed: true,
    }))
}

pub(in crate::commands) async fn project_external(
    c: &Connection,
    provider: Uuid,
    revision: i64,
    command: Uuid,
    item: &mut QueueObservation,
) -> Result<()> {
    let Some(o) = external(
        c,
        provider.to_string(),
        item.download.domain,
        revision,
        item.download.hash.clone(),
    )
    .await?
    else {
        return Ok(());
    };
    if let Some(row)=c.query("SELECT action,status,command_id FROM queue_removals WHERE provider_id=? AND media_type=? AND hash=? AND revision=?",params![provider.to_string(),domain(o.media),o.hash.clone(),revision]).await?.next().await? {
        let status=match row.get::<String>(1)?.as_str(){
            "pending"|"running"=>ClientControlStatus::Pending,
            "confirmed"=>ClientControlStatus::Confirmed,
            "unknown"=>ClientControlStatus::Unknown,
            "rejected"=>ClientControlStatus::Rejected,
            _=>return Err(bad()),
        };
        let consumed=matches!(status,ClientControlStatus::Pending)||row.get::<String>(2)?==command.to_string();
        item.last_control=Some(ClientControlResult{action:ClientControlAction::parse(&row.get::<String>(0)?)?,status});
        if consumed {return Ok(())}
    }
    item.client_actions = o.actions(&item.download);
    item.client_actions.retain(|a| {
        matches!(
            a,
            ClientControlAction::RemoveKeep | ClientControlAction::RemoveDelete
        )
    });
    Ok(())
}

async fn checked(c: &Connection, input: &ExternalRemoval) -> Result<Option<Owner>> {
    if !matches!(
        input.action,
        ClientControlAction::RemoveKeep | ClientControlAction::RemoveDelete
    ) {
        return Err(bad());
    }
    let Some(o) = external(
        c,
        input.target.provider_id.to_string(),
        input.target.media_type,
        input.provider_revision,
        input.hash.clone(),
    )
    .await?
    else {
        return Ok(None);
    };
    Ok((authorized(c, &o, input.action).await? == Some(input.command_id.to_string())).then_some(o))
}

pub(in crate::commands) async fn remove_external(
    State(db): State<Arc<Database>>,
    Json(input): Json<ExternalRemoval>,
) -> Result<Json<ClientControlResult>> {
    let c = connection(&db).await?;
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await?;
    let result=async {
        let o=checked(&tx,&input).await?.ok_or_else(conflict)?;
        if tx.execute("INSERT INTO queue_removals(provider_id,media_type,revision,hash,command_id,action) VALUES(?,?,?,?,?,?)
            ON CONFLICT(provider_id,media_type,hash) DO UPDATE SET revision=excluded.revision,command_id=excluded.command_id,action=excluded.action,status='pending'
            WHERE command_id!=excluded.command_id AND status NOT IN ('pending','running')",params![o.provider,domain(o.media),o.revision,o.hash,input.command_id.to_string(),input.action.name()]).await?!=1 {return Err(conflict())}
        Ok(Json(ClientControlResult{action:input.action,status:ClientControlStatus::Pending}))
    }.await;
    finish(tx, result).await
}

pub(super) async fn claim(c: &Connection) -> Result<Option<Claim>> {
    let Some(row)=c.query("SELECT id,provider_id,media_type,revision,hash,command_id,action FROM queue_removals WHERE status='pending' ORDER BY id LIMIT 1",()).await?.next().await? else {return Ok(None)};
    let id = row.get::<i64>(0)?;
    let input = ExternalRemoval {
        target: RefreshTarget {
            provider_id: row.get::<String>(1)?.parse().map_err(|_| bad())?,
            media_type: match row.get::<String>(2)?.as_str() {
                "tv" => MediaDomain::Tv,
                "movies" => MediaDomain::Movies,
                _ => return Err(bad()),
            },
        },
        provider_revision: row.get(3)?,
        hash: row.get(4)?,
        command_id: row.get::<String>(5)?.parse().map_err(|_| bad())?,
        action: ClientControlAction::parse(&row.get::<String>(6)?)?,
    };
    let owner = checked(c, &input).await?;
    c.execute(
        "UPDATE queue_removals SET status='running' WHERE id=?",
        [id],
    )
    .await?;
    Ok(Some(Claim {
        id,
        source: Source::External,
        owner,
        action: input.action,
    }))
}
