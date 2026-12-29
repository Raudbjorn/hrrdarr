//! Runs file-removing cleanup outside the sync that admitted it. Deleting files cannot share the
//! sync's write transaction, so the generation only admits the effect; the worker revalidates
//! and claims it here, deletes the owner's files through the journaled file-deletion path, then
//! retires the owner. An admitted or running effect is resumed on a later turn, including after
//! a restart: file deletions are journaled per file and the owner is retired only once none
//! remain.
use super::*;
use crate::{
    db::Database,
    recycle_bin::deletion::{self, Mode},
};

/// How long a claimed removal waits for a command holding its owner before trying again.
const RETRY_SECONDS: i64 = 300;
/// Deferrals before a removal whose claimed files remain stops as blocked, keeping them: two
/// hours of waiting at `RETRY_SECONDS`.
const MAX_DEFERRALS: i64 = 24;
/// Deferrals before a removal whose files are already gone stops as blocked: seven days. Nothing
/// destructive is left, so it waits out any hold that ends.
const MAX_RETIRE_DEFERRALS: i64 = 2016;

struct Pending {
    generation: i64,
    owner: i64,
    list: String,
    grant: Option<String>,
    epoch: Option<i64>,
    digest: Option<String>,
    file_mode: Option<String>,
    running: bool,
    /// Set by the `list_cleanup_file_replaced` trigger when an owner's file record is rewritten
    /// in place after admission.
    changed: Option<String>,
}

/// One effect per worker turn. Returns whether there was work. Public for tests, which drive
/// the worker's step directly.
#[doc(hidden)]
pub async fn execute_due(db: &Arc<Database>) -> Result<bool> {
    let c = db.connect().await?;
    let Some(row) = c
        .query(
            "SELECT generation,owner_id,list_id,grant_id,epoch,digest,file_mode,result,reason FROM list_cleanup_effects
             WHERE media_type='movies' AND result IN ('admitted','running') AND (retry_at IS NULL OR retry_at<=?)
             ORDER BY result='running' DESC,generation,owner_id LIMIT 1",
            [now()],
        )
        .await?
        .next()
        .await?
    else {
        return Ok(false);
    };
    let p = Pending {
        generation: row.get(0)?,
        owner: row.get(1)?,
        list: row.get(2)?,
        grant: row.get(3)?,
        epoch: row.get(4)?,
        digest: row.get(5)?,
        file_mode: row.get(6)?,
        running: row.get::<String>(7)? == "running",
        changed: row.get(8)?,
    };
    drop(row);
    drop(c);
    if let Some(reason) = p.changed.as_deref() {
        let result = if p.running { "blocked" } else { "cancelled" };
        finish(db, &p, result, reason).await?;
        return Ok(true);
    }
    if !p.running
        && let Some(reason) = claim(db, &p).await?
    {
        finish(db, &p, "cancelled", reason).await?;
        return Ok(true);
    }
    let mode = match p.file_mode.as_deref() {
        Some("recycle") => Mode::Recycle,
        Some("permanent") => Mode::Permanent,
        _ => {
            finish(db, &p, "blocked", "file_mode_unknown").await?;
            return Ok(true);
        }
    };
    // Each batch removes its files' records, so the claimed files remaining shrink every turn.
    // The bound stops a batch that keeps reporting success without removing anything.
    let mut batches = 0;
    loop {
        let ids = match files(db, &p).await? {
            Some(ids) => ids,
            None => {
                finish(db, &p, "blocked", "claimed_files_unknown").await?;
                return Ok(true);
            }
        };
        if ids.is_empty() {
            break;
        }
        batches += 1;
        if batches > super::MAX_OWNERS.div_ceil(deletion::MAX_DELETE_IDS) + 1 {
            finish(db, &p, "blocked", "file_removal_stalled").await?;
            return Ok(true);
        }
        // Rechecked under the file-operation permit, where no import can run between the check
        // and the deletion: a same-path replacement keeps the file's id and path, so only the
        // trigger's mark tells it apart, and a dependency that appeared since the claim (a
        // queued refresh, search or rescan) would refuse retirement once the files are gone.
        let (generation, owner) = (p.generation, p.owner);
        let still: deletion::Precondition = Box::new(move |c| {
            // A check that cannot complete refuses the batch under its own code.
            Box::pin(async move {
                Ok(removable(c, generation, owner)
                    .await
                    .unwrap_or_else(|e| Some(e.code)))
            })
        });
        match deletion::delete_files_if(db.clone(), MediaDomain::Movies, ids, mode, Some(still))
            .await
        {
            Ok(_) => {}
            // Another import or file operation holds the permit. Try again on a later turn.
            Err(error) if error.code() == "import_busy" => return Ok(false),
            // A command admitted since the claim holds the owner. It ends on its own; wait.
            Err(error) if error.code() == "owner_dependency" => {
                defer(db, &p).await?;
                return Ok(true);
            }
            Err(error) => {
                finish(db, &p, "blocked", error.code()).await?;
                return Ok(true);
            }
        }
    }
    retire(db, &p).await?;
    Ok(true)
}

/// Everything the admission relied on must still hold when the work is claimed. Any change
/// cancels the unclaimed effect: revoking or replacing the grant, any later epoch (a failed or
/// interrupted run, a changed participant, root folder or bin), a missing administrator, or any
/// change to the owner, its path, files, tags or source.
async fn claim(db: &Database, p: &Pending) -> Result<Option<&'static str>> {
    let c = db.connect().await?;
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await?;
    let policies = owners::policies(&tx, MediaDomain::Movies, None).await?;
    let Some(policy) = policies.get(&p.list) else {
        return Ok(Some("consent_revoked"));
    };
    if Some(&policy.grant_id) != p.grant.as_ref()
        || policy.request.mode != CleanupMode::RemoveDeleteFiles
    {
        return Ok(Some("consent_revoked"));
    }
    if Some(
        scalar(
            &tx,
            "SELECT epoch FROM list_cleanup_domains WHERE media_type='movies'",
            (),
        )
        .await?,
    ) != p.epoch
    {
        return Ok(Some("evidence_changed"));
    }
    // Each list's fetch counts as evidence only within its interval, as when the generation was
    // admitted. A worker resuming after those windows closed must wait for fresh fetches.
    if scalar(
        &tx,
        "SELECT count(*) FROM import_lists l JOIN list_cleanup_domains d ON d.media_type=l.media_type
         WHERE l.media_type='movies' AND l.enabled=1 AND NOT EXISTS(SELECT 1 FROM list_cleanup_runs o
           WHERE o.list_id=l.id AND o.generation=?1 AND o.epoch=d.epoch AND o.revision=l.revision AND o.ready=1
             AND o.fetched_at BETWEEN ?2-l.interval_minutes*60 AND ?2)",
        params![p.generation, now()],
    )
    .await?
        != 0
    {
        return Ok(Some("evidence_expired"));
    }
    if scalar(
        &tx,
        "SELECT count(*) FROM administrator WHERE singleton=1 AND password_hash IS NOT NULL",
        (),
    )
    .await?
        != 1
    {
        return Ok(Some("operator_required"));
    }
    let recycle = scalar(
        &tx,
        "SELECT count(*) FROM recycle_bin_settings WHERE media_type='movies' AND path IS NOT NULL",
        (),
    )
    .await?
        == 1;
    if p.file_mode.as_deref() != Some(if recycle { "recycle" } else { "permanent" }) {
        return Ok(Some("bin_changed"));
    }
    let all = match owners::inventory(&tx, MediaDomain::Movies).await {
        Ok(all) => all,
        Err(e) if e.status == StatusCode::CONFLICT => {
            return Ok(Some("owner_inventory_incomplete"));
        }
        Err(e) => return Err(e),
    };
    let Some(candidate) = all.iter().find(|c| c.owner.id == p.owner) else {
        return Ok(Some("owner_missing"));
    };
    if Some(digest(&(candidate, &policy.request, &p.list))?) != p.digest {
        return Ok(Some("owner_changed"));
    }
    let claimed = tx
        .execute(
            "UPDATE list_cleanup_effects SET result='running',updated_at=?,
               claimed_files=(SELECT json_group_array(json_array(id,path)) FROM (SELECT id,path FROM movie_files WHERE movie_id=?3 ORDER BY id))
             WHERE media_type='movies' AND generation=?2 AND owner_id=?3 AND result='admitted' AND reason IS NULL",
            params![now(), p.generation, p.owner],
        )
        .await?;
    if claimed != 1 {
        return Ok(Some("effect_changed"));
    }
    // Retirement runs only after the files are gone, so prove now, with the same code, that
    // nothing (a retained search request, a blocklist entry, an active command) will refuse it.
    // The dry run is rolled back either way.
    tx.execute("SAVEPOINT list_cleanup_preflight", ()).await?;
    let retirable = crate::library::retire_list_movie(&tx, p.owner, p.generation)
        .await
        .is_ok();
    tx.execute("ROLLBACK TO list_cleanup_preflight", ()).await?;
    tx.execute("RELEASE list_cleanup_preflight", ()).await?;
    if !retirable {
        return Ok(Some("owner_dependency"));
    }
    tx.commit().await?;
    println!(
        "event=list_cleanup_removal_claimed media=movies generation={} owner_id={}",
        p.generation, p.owner
    );
    Ok(None)
}

/// The claimed files still recorded for the owner under the same id and path. `None` when the
/// effect has no claimed set, so nothing may be deleted.
async fn files(db: &Database, p: &Pending) -> Result<Option<Vec<i64>>> {
    let c = db.connect().await?;
    let claimed: Option<String> = c
        .query(
            "SELECT claimed_files FROM list_cleanup_effects WHERE media_type='movies' AND generation=? AND owner_id=?",
            params![p.generation, p.owner],
        )
        .await?
        .next()
        .await?
        .map(|row| row.get(0))
        .transpose()?
        .flatten();
    let Some(claimed) = claimed else {
        return Ok(None);
    };
    let mut rows = c
        .query(
            &format!(
                "SELECT f.id FROM movie_files f JOIN json_each(?2) j
                   ON f.id=json_extract(j.value,'$[0]') AND f.path=json_extract(j.value,'$[1]')
                 WHERE f.movie_id=?1 ORDER BY f.id LIMIT {}",
                deletion::MAX_DELETE_IDS
            ),
            params![p.owner, claimed],
        )
        .await?;
    let mut ids = Vec::new();
    while let Some(row) = rows.next().await? {
        ids.push(row.get(0)?);
    }
    Ok(Some(ids))
}

async fn retire(db: &Database, p: &Pending) -> Result<()> {
    let c = db.connect().await?;
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await?;
    // A list naming the owner again, or a rewritten file record, stops the retirement too.
    if let Some(reason) = marked(&tx, p.generation, p.owner).await? {
        tx.rollback().await?;
        return finish(db, p, "blocked", reason).await;
    }
    // A file the claim did not see (a replacement imported meanwhile) means the owner is wanted
    // again or changed; keep it and the owner. Counted in the retiring transaction, since
    // retirement cascades every remaining file record.
    if scalar(
        &tx,
        "SELECT count(*) FROM movie_files WHERE movie_id=?",
        [p.owner],
    )
    .await?
        != 0
    {
        tx.rollback().await?;
        return finish(db, p, "blocked", "owner_changed").await;
    }
    match crate::library::retire_list_movie(&tx, p.owner, p.generation).await {
        Ok(()) => {
            tx.execute(
                "UPDATE list_cleanup_effects SET result='applied',updated_at=? WHERE media_type='movies' AND generation=? AND owner_id=? AND result='running'",
                params![now(), p.generation, p.owner],
            )
            .await?;
            tx.commit().await?;
            println!(
                "event=list_cleanup_removal_applied media=movies generation={} owner_id={}",
                p.generation, p.owner
            );
            Ok(())
        }
        Err(_) => {
            tx.rollback().await?;
            defer(db, p).await
        }
    }
}

/// Waits for a command holding the claimed owner (its files may already be gone), then tries
/// again; after `MAX_DEFERRALS` (or `MAX_RETIRE_DEFERRALS` once no claimed file remains) the
/// removal stops as blocked and stays visible in the status.
async fn defer(db: &Database, p: &Pending) -> Result<()> {
    let limit = match files(db, p).await? {
        Some(ids) if ids.is_empty() => MAX_RETIRE_DEFERRALS,
        _ => MAX_DEFERRALS,
    };
    let c = db.connect().await?;
    let at = now();
    let deferred = c
        .execute(
            "UPDATE list_cleanup_effects SET deferrals=deferrals+1,retry_at=?1,updated_at=?2
             WHERE media_type='movies' AND generation=?3 AND owner_id=?4 AND result='running' AND deferrals<?5",
            params![at + RETRY_SECONDS, at, p.generation, p.owner, limit],
        )
        .await?;
    drop(c);
    if deferred != 1 {
        return finish(db, p, "blocked", "owner_dependency").await;
    }
    println!(
        "event=list_cleanup_removal_deferred media=movies generation={} owner_id={} retry_in_s={RETRY_SECONDS}",
        p.generation, p.owner
    );
    Ok(())
}

/// Ends an effect that did not apply. Its owner may be considered again by a later generation.
async fn finish(db: &Database, p: &Pending, result: &str, reason: &str) -> Result<()> {
    let c = db.connect().await?;
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await?;
    tx.execute(
        "UPDATE list_cleanup_effects SET result=?,reason=?,updated_at=? WHERE media_type='movies' AND generation=? AND owner_id=? AND result IN ('admitted','running')",
        params![result, reason, now(), p.generation, p.owner],
    )
    .await?;
    tx.execute(
        "UPDATE list_cleanup_candidates SET applied=0 WHERE media_type='movies' AND owner_id=?",
        [p.owner],
    )
    .await?;
    if result == "blocked" || reason == "owner_dependency" {
        tx.execute(
            "UPDATE list_cleanup_domains SET reason='owner_blocked' WHERE media_type='movies'",
            (),
        )
        .await?;
    }
    tx.commit().await?;
    println!(
        "event=list_cleanup_removal_{result} media=movies generation={} owner_id={} reason={reason}",
        p.generation, p.owner
    );
    Ok(())
}

/// Whether a claimed removal may still delete files: the effect is running and unmarked, and
/// the owner would retire now. The dry run is rolled back either way.
async fn removable(c: &Connection, generation: i64, owner: i64) -> Result<Option<&'static str>> {
    if let Some(code) = marked(c, generation, owner).await? {
        return Ok(Some(code));
    }
    let tx = c.transaction().await?;
    let retirable = crate::library::retire_list_movie(&tx, owner, generation)
        .await
        .is_ok();
    tx.rollback().await?;
    Ok((!retirable).then_some("owner_dependency"))
}

/// Why a claimed removal may no longer act, if it may not: it is no longer running, or a list
/// named its owner again (`present_again`) or its file record was rewritten (`owner_changed`).
async fn marked(c: &Connection, generation: i64, owner: i64) -> Result<Option<&'static str>> {
    let row = c
        .query(
            "SELECT result,reason FROM list_cleanup_effects WHERE media_type='movies' AND generation=? AND owner_id=?",
            params![generation, owner],
        )
        .await?
        .next()
        .await?;
    let Some(row) = row else {
        return Ok(Some("owner_changed"));
    };
    let (result, reason): (String, Option<String>) = (row.get(0)?, row.get(1)?);
    Ok(match (result.as_str(), reason.as_deref()) {
        ("running", None) => None,
        (_, Some("present_again")) => Some("present_again"),
        _ => Some("owner_changed"),
    })
}
