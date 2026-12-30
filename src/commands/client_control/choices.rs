//! Queue choices that need only an observed job, not a local submission.
use super::*;

async fn resolve(
    c: &Connection,
    provider: &str,
    media: MediaDomain,
    hash: &str,
    receipt: Option<&str>,
) -> Result<Option<(Owner, String, DownloadItem)>> {
    let o = if let Some(id) = receipt {
        let Some(o) = owner(c, id).await? else {
            return Ok(None);
        };
        if o.provider != provider || o.media != media || o.hash != hash || !o.unclaimed || c.query("SELECT 1 FROM client_controls WHERE candidate_id=? AND status IN ('pending','running')", [id]).await?.next().await?.is_some() {
            return Ok(None);
        }
        o
    } else {
        let Some(row) = c.query("SELECT p.revision,p.implementation,coalesce(s.imported_category,o.imported_category)
            FROM providers p JOIN provider_scopes s ON s.provider_id=p.id
            LEFT JOIN download_scope_options o ON o.provider_id=p.id AND o.media_type=s.media_type
            WHERE p.enabled=1 AND p.id=?1 AND s.media_type=?2
              AND NOT EXISTS(SELECT 1 FROM queue_removals WHERE provider_id=?1 AND media_type=?2 AND hash=?3)
              AND NOT EXISTS(SELECT 1 FROM rss_hash_claims h JOIN rss_candidates r ON r.id=h.candidate_id
                  WHERE h.client_id=?1 AND (h.hash=?3 OR r.observed_hash=?3))
              AND NOT EXISTS(SELECT 1 FROM tracked_downloads WHERE client_id=?1 AND observed_hash=?3)
              AND NOT EXISTS(SELECT 1 FROM downloaded_scan_commands WHERE requested_provider_id=?1 AND requested_remote_id=?3 AND status IN ('queued','running','retry_wait'))",
            params![provider,domain(media),hash]).await?.next().await? else {return Ok(None)};
        Owner {
            provider: provider.to_owned(),
            revision: row.get(0)?,
            media,
            hash: hash.to_owned(),
            implementation: row.get(1)?,
            imported: false,
            imported_category: row.get(2)?,
            unclaimed: true,
        }
    };
    Ok(listed(c, &o)
        .await?
        .filter(|(_, item)| item.domain == media)
        .map(|(command, item)| (o, command, item)))
}

pub(crate) enum QueueChoice {
    Remove,
    Category { blocklist: bool, search: bool },
    Ignore,
}
pub(crate) async fn queue_choice(
    c: &Connection,
    provider: &str,
    media: MediaDomain,
    hash: &str,
    receipt: Option<&str>,
    choice: QueueChoice,
) -> Result<()> {
    let (o, command, item) = resolve(c, provider, media, hash, receipt)
        .await?
        .ok_or_else(conflict)?;
    let (action, status, blocklist, search) = match choice {
        QueueChoice::Remove => {
            let actions = o.actions(&item);
            let action = [
                ClientControlAction::RemoveDelete,
                ClientControlAction::RemoveKeep,
            ]
            .into_iter()
            .find(|a| actions.contains(a))
            .ok_or(Error(StatusCode::CONFLICT, "download_not_removable"))?;
            (action.name(), "pending", false, false)
        }
        QueueChoice::Category { blocklist, search } => {
            if o.imported_category.is_none() {
                return Err(Error(StatusCode::BAD_REQUEST, "category_not_configured"));
            }
            ("mark_imported", "pending", blocklist, search)
        }
        QueueChoice::Ignore => {
            if let Some(id) = receipt
                && !failures::give_up(
                    c,
                    id,
                    GivenUp::Removed {
                        blocklist: false,
                        search: false,
                    },
                )
                .await?
            {
                return Err(conflict());
            }
            ("ignore", "confirmed", false, false)
        }
    };
    let changed=c.execute("INSERT INTO queue_choices(provider_id,revision,media_type,hash,command_id,candidate_id,action,status,blocklist,search)
        VALUES(?,?,?,?,?,?,?,?,?,?) ON CONFLICT(provider_id,revision,media_type,hash) DO UPDATE SET
        command_id=excluded.command_id,candidate_id=excluded.candidate_id,action=excluded.action,status=excluded.status,blocklist=excluded.blocklist,search=excluded.search
        WHERE queue_choices.status NOT IN ('pending','running') AND queue_choices.command_id!=excluded.command_id",
        params![provider,o.revision,domain(media),hash,command.as_str(),receipt,action,status,i64::from(blocklist),i64::from(search)]).await?;
    if changed == 0 && c.query(
        "SELECT 1 FROM queue_choices WHERE provider_id=? AND revision=? AND media_type=? AND hash=?
         AND candidate_id IS ? AND action=? AND status!='rejected' AND blocklist=? AND search=?",
        params![provider,o.revision,domain(media),hash,receipt,action,i64::from(blocklist),i64::from(search)]
    ).await?.next().await?.is_none() {
        return Err(conflict());
    }
    Ok(())
}

pub(super) async fn claim(c: &Connection) -> Result<Option<Claim>> {
    let Some(row)=c.query("SELECT id,provider_id,revision,media_type,hash,candidate_id,command_id,action FROM queue_choices WHERE status='pending' ORDER BY id LIMIT 1",()).await?.next().await? else {return Ok(None)};
    let id = row.get(0)?;
    let media = match row.get::<String>(3)?.as_str() {
        "tv" => MediaDomain::Tv,
        "movies" => MediaDomain::Movies,
        _ => return Err(bad()),
    };
    let action = ClientControlAction::parse(&row.get::<String>(7)?)?;
    let revision: i64 = row.get(2)?;
    let command: String = row.get(6)?;
    let owner = resolve(
        c,
        &row.get::<String>(1)?,
        media,
        &row.get::<String>(4)?,
        row.get::<Option<String>>(5)?.as_deref(),
    )
    .await?
    .filter(|(o, current, item)| {
        o.revision == revision
            && *current == command
            && if action == ClientControlAction::MarkImported {
                o.imported_category.is_some()
            } else {
                o.actions(item).contains(&action)
            }
    })
    .map(|(o, _, _)| o);
    if c.execute(
        "UPDATE queue_choices SET status='running' WHERE id=? AND status='pending'",
        [id],
    )
    .await?
        != 1
    {
        return Err(conflict());
    }
    Ok(Some(Claim {
        id,
        source: Source::Choice,
        owner,
        action,
    }))
}

pub(super) async fn complete(c: &Connection, id: i64, status: &str) -> Result<()> {
    if c.execute(
        "UPDATE queue_choices SET status=? WHERE id=? AND status='running'",
        params![status, id],
    )
    .await?
        != 1
    {
        return Err(conflict());
    }
    if status=="confirmed" && let Some(row)=c.query("SELECT candidate_id,blocklist,search FROM queue_choices WHERE id=? AND candidate_id IS NOT NULL",[id]).await?.next().await? {
        failures::give_up(c,&row.get::<String>(0)?,GivenUp::Removed{blocklist:row.get(1)?,search:row.get(2)?}).await?;
    }
    Ok(())
}
