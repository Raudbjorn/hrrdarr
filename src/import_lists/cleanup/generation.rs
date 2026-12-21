use super::*;
use crate::import_lists::model::{ImportList, ListItem};

async fn veto(c: &Connection, media: &str, reason: &str) -> Result<()> {
    c.execute(
        "UPDATE list_cleanup_domains SET epoch=epoch+1,reason=? WHERE media_type=?",
        params![reason, media],
    )
    .await?;
    Ok(())
}

/// In the snapshot replacement transaction, before the old keys disappear.
/// Only full-document providers with direct domain identities are accepted.
/// Server-capped feeds and ambiguous title/IMDb lookups cannot prove absence.
pub(in crate::import_lists) async fn capture(
    c: &Connection,
    run: &str,
    list: &ImportList,
    items: &[ListItem],
    at: i64,
) -> Result<()> {
    let media = domain_name(list.media_type);
    // Any successful fetch that names an owner is positive presence, even before the next
    // complete union forms. An unclaimed file removal for that owner is no longer wanted.
    let named: BTreeSet<i64> = items
        .iter()
        .filter_map(|item| {
            if list.media_type == MediaDomain::Tv {
                item.tvdb_id
            } else {
                item.tmdb_id
            }
        })
        .collect();
    if !named.is_empty() {
        let named = serde_json::to_string(&named).map_err(|_| stale())?;
        c.execute("UPDATE list_cleanup_effects SET result='cancelled',reason='present_again',updated_at=?3
            WHERE media_type=?1 AND result='admitted' AND external_id IN (SELECT value FROM json_each(?2))",params![media.clone(),named.clone(),at]).await?;
        // A claimed removal may be waiting (busy, held or interrupted). Mark it; the worker
        // stops it before touching another file, and retirement refuses a marked effect.
        c.execute("UPDATE list_cleanup_effects SET reason='present_again',updated_at=?3
            WHERE media_type=?1 AND result='running' AND reason IS NULL AND external_id IN (SELECT value FROM json_each(?2))",params![media,named,at]).await?;
    }
    let ids = items
        .iter()
        .map(|item| {
            if list.media_type == MediaDomain::Tv {
                item.tvdb_id
            } else {
                item.tmdb_id
            }
        })
        .collect::<Option<BTreeSet<i64>>>();
    let Some(ids) = ids.filter(|s| !s.is_empty() && s.iter().all(|i| *i > 0)) else {
        return veto(c, media, "empty_or_unresolved").await;
    };
    if !matches!(list.implementation.as_str(), "custom" | "radarr_custom") {
        return veto(c, media, "completeness_unproven").await;
    }
    let members = serde_json::to_string(&ids).map_err(|_| stale())?;
    let changed=c.execute("UPDATE list_cleanup_runs SET members=?,fetched_at=? WHERE run_id=? AND list_id=? AND revision=? AND members IS NULL AND generation IS NULL",params![members,at,run,list.id.to_string(),list.revision]).await?;
    if changed != 1 {
        return veto(c, media, "stale_run").await;
    }
    Ok(())
}

pub(super) struct Evidence {
    pub members: BTreeSet<i64>,
    pub hash: String,
}

/// A completed generation qualifies only while every participant still
/// names that revision and no later run or replacement snapshot exists.
pub(super) async fn evidence(c: &Connection, media: &str, generation: i64) -> Result<Evidence> {
    if generation<1 || scalar(c,"SELECT count(*) FROM list_cleanup_runs WHERE media_type=? AND generation IS NULL",[media]).await?!=0 ||
        scalar(c,"SELECT count(*) FROM import_list_runs WHERE media_type=? AND status IN ('queued','running')",[media]).await?!=0 {
        return Err(stale())
    }
    let mut rows=c.query("SELECT l.id,l.revision,o.run_id,o.grant_id,o.members FROM import_lists l
        JOIN list_cleanup_domains d ON d.media_type=l.media_type
        LEFT JOIN list_cleanup_policies p ON p.list_id=l.id
        LEFT JOIN list_cleanup_runs o ON o.list_id=l.id AND o.generation=?1 AND o.epoch=d.epoch AND o.revision=l.revision AND o.grant_id IS p.grant_id AND o.ready=1
        AND o.fetched_at BETWEEN ?2-l.interval_minutes*60 AND ?2
        WHERE l.media_type=?3 AND l.enabled=1 ORDER BY l.id",params![generation,now(),media]).await?;
    let mut participants = Vec::new();
    let mut members = BTreeSet::new();
    while let Some(row) = rows.next().await? {
        let run = row.get::<Option<String>>(2)?.ok_or_else(stale)?;
        let json: String = row.get(4)?;
        let included: Vec<i64> = serde_json::from_str(&json).map_err(|_| stale())?;
        if included.is_empty() {
            return Err(stale());
        }
        members.extend(included);
        participants.push((
            row.get::<String>(0)?,
            row.get::<i64>(1)?,
            run,
            row.get::<Option<String>>(3)?,
            digest(&json)?,
        ));
    }
    if participants.is_empty() {
        return Err(stale());
    }
    Ok(Evidence {
        members,
        hash: digest(&participants)?,
    })
}

/// Called before the successful run commits, under its immediate writer
/// lock. A cleanup veto never changes the original provider result.
pub(in crate::import_lists) async fn complete(c: &Connection, run: &str) -> Result<()> {
    let Some(row)=c.query("SELECT l.media_type,l.id,d.epoch,d.generation+1 FROM list_cleanup_runs o
        JOIN import_lists l ON l.id=o.list_id JOIN list_cleanup_domains d ON d.media_type=l.media_type
        WHERE o.run_id=? AND o.epoch=d.epoch AND o.generation IS NULL",[run]).await?.next().await? else {return Ok(())};
    let media: String = row.get(0)?;
    let list: String = row.get(1)?;
    let epoch: i64 = row.get(2)?;
    let generation: i64 = row.get(3)?;
    let changed=c.execute("UPDATE list_cleanup_runs SET ready=1 WHERE run_id=?1 AND members IS NOT NULL
        AND EXISTS(SELECT 1 FROM import_list_runs r JOIN import_lists l ON l.id=r.list_id
           WHERE r.id=?1 AND r.status='succeeded' AND r.attempts=0 AND r.failed=0 AND r.unresolved=0 AND r.items_fetched>0 AND r.fetched_at IS NOT NULL
             AND l.enabled=1 AND l.revision=list_cleanup_runs.revision
             AND r.items_fetched=(SELECT count(*) FROM import_list_items i WHERE i.list_id=l.id)
             AND NOT EXISTS(SELECT 1 FROM import_list_items i WHERE i.list_id=l.id AND (i.state IN ('failed','unresolved') OR (i.state='pending' AND l.enable_automatic_add=1))))",[run]).await?;
    if changed != 1
        || scalar(
            c,
            "SELECT count(*) FROM list_cleanup_runs WHERE list_id=? AND generation IS NULL",
            [list],
        )
        .await?
            != 1
    {
        return veto(c, &media, "incomplete_or_repeated_run").await;
    }
    if scalar(c,"SELECT count(*) FROM import_lists l WHERE l.media_type=? AND l.enabled=1 AND NOT EXISTS(SELECT 1 FROM list_cleanup_runs o WHERE o.list_id=l.id AND o.generation IS NULL AND o.ready=1)",[media.clone()]).await?!=0 {
        c.execute("UPDATE list_cleanup_domains SET reason='awaiting_participants' WHERE media_type=?",[media]).await?;
        return Ok(())
    }
    c.execute("UPDATE list_cleanup_runs SET generation=? WHERE media_type=? AND generation IS NULL AND ready=1",params![generation,media.clone()]).await?;
    let evidence = match evidence(c, &media, generation).await {
        Ok(value) => value,
        Err(e) if e.status == StatusCode::CONFLICT => {
            c.execute(
                "DELETE FROM list_cleanup_runs WHERE media_type=? AND generation=?",
                params![media.clone(), generation],
            )
            .await?;
            return veto(c, &media, "stale_generation").await;
        }
        Err(e) => return Err(e),
    };
    c.execute(
        "UPDATE list_cleanup_domains SET generation=?,reason='complete' WHERE media_type=?",
        params![generation, media.clone()],
    )
    .await?;
    c.execute(
        "DELETE FROM list_cleanup_runs WHERE media_type=? AND generation<?",
        params![media.clone(), generation - 1],
    )
    .await?;
    let domain = if media == "tv" {
        MediaDomain::Tv
    } else {
        MediaDomain::Movies
    };
    owners::assess(c, domain, epoch, generation, &evidence.members).await?;
    Ok(())
}
