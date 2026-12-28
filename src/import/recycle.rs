//! Upgrade retirement into the domain's recycle bin (Sonarr/Radarr move a replaced file into the
//! configured recycle bin instead of deleting it).
//!
//! Runs after every replaced original reached its private recovery artifact (`quarantined`) and
//! before the import may complete, inside the import's file-effect lease. Per original: decide
//! from the domain's settings (no bin: nothing is written and the artifact is retained exactly as
//! before) → journal intent with the artifact identity and the bin destination → one transfer
//! (same-device no-replace rename, or cross-device copy, verify, publish, then artifact removal)
//! → one transaction that records history and completes. A refused bin transfer can settle
//! as `retained` only with a verified artifact; uncertain identities never settle. A
//! crash anywhere is reconciled from the journal and observed disk state on the next run of the
//! same import or at worker startup. No transaction is held across a transfer.
use super::*;
use crate::{
    api::MediaDomain,
    recycle_bin::fsops::{self, FsError, Identity, Moved, Source},
};
use fs::OldFile;

pub(super) struct Retired {
    pub old: OldFile,
    pub checkpoint: fs::Retirement,
    pub targets: Vec<MediaTarget>,
}

impl Retired {
    fn source(&self, plan: &Plan) -> Result<Source> {
        plan.verify_original_root(&self.old)?;
        let dir = self
            .old
            .recovery_directory(&self.checkpoint)
            .map_err(|error| error.at(PathRole::Retirement))?;
        fsops::inspect_at(dir, "original".into()).map_err(source_error)
    }
    fn verify(&self, source: &fsops::Present) -> Result<fsops::Verified> {
        if source.identity.size != self.old.bin_identity().size {
            return Err(source_error(FsError::Changed));
        }
        fsops::Verified::open(source, self.old.digest()?).map_err(source_error)
    }
}

struct Row {
    id: Uuid,
    media: MediaDomain,
    old_file_id: i64,
    owner_id: i64,
    original_path: String,
    source: String,
    destination: Option<String>,
    identity: Option<Identity>,
    dest: Option<(u64, u64)>,
    phase: String,
}

fn bin_code(error: FsError) -> &'static str {
    match error {
        FsError::Missing => "recycle_bin_unavailable",
        FsError::Denied => "recycle_bin_unwritable",
        FsError::Unsafe | FsError::NotRegular => "recycle_bin_unsafe",
        FsError::Exists => "recycle_destination_exists",
        FsError::Limit => "transfer_limit",
        FsError::Changed => "recycle_source_changed",
        FsError::Io => "recycle_filesystem_error",
    }
}
fn source_code(error: FsError) -> &'static str {
    match error {
        FsError::Missing => "recycle_source_missing",
        FsError::Changed | FsError::NotRegular => "recycle_source_changed",
        FsError::Denied => "recycle_source_denied",
        FsError::Unsafe => "recycle_source_unsafe",
        FsError::Limit => "transfer_limit",
        _ => "recycle_filesystem_error",
    }
}
fn source_error(error: FsError) -> Error {
    let mut conflict = Error::conflict(
        source_code(error),
        "Cannot verify the replaced file or its recycled copy; inspect the retained journal",
    );
    conflict.path_kind = Some(match error {
        FsError::Missing => PathKind::Missing,
        FsError::Changed => PathKind::Changed,
        FsError::Denied => PathKind::Denied,
        FsError::NotRegular | FsError::Unsafe => PathKind::Invalid,
        _ => PathKind::Io,
    });
    conflict.at(PathRole::Retirement)
}
fn label(media: MediaDomain) -> &'static str {
    crate::recycle_bin::domain(media)
}
fn now() -> Result<i64> {
    crate::commands::now().map_err(|_| Error::internal())
}
fn settings_error(error: crate::recycle_bin::Error) -> Error {
    eprintln!(
        "{}",
        serde_json::json!({"level":"ERROR","component":"upgrade_recycle","condition":"settings_unavailable","code":error.code()})
    );
    Error::internal()
}

async fn verify_replacement(plan: &Plan, stage: &Stage, lease: &Arc<Permit>) -> Result<()> {
    let (p, s) = (plan.clone(), stage.clone());
    leased(lease, move || p.verify_destination(&s)).await
}

/// A resumed committed operation may already have quarantined every original. Verify the
/// live replacement again before relying on it, even if `retire` had nothing left to do.
pub(super) async fn settle(
    c: &Connection,
    opid: &str,
    target: &MediaTarget,
    plan: &Plan,
    stage: &Stage,
    lease: &Arc<Permit>,
) -> Result<()> {
    let media = super::media(target);
    let originals = owned::quarantined(c, opid, target).await?;
    if !originals.is_empty() {
        verify_replacement(plan, stage, lease).await?;
    }
    for retired in originals {
        let retired = Arc::new(retired);
        let row = match load(c, opid, media, retired.old.file_id).await? {
            Some(row) => row,
            None => match admit(c, opid, media, plan, &retired, lease).await? {
                Some(row) => row,
                None => continue,
            },
        };
        drive(c, row, retired, plan, lease).await?;
    }
    Ok(())
}

const COLUMNS: &str = "id,media_type,old_file_id,original_path,source,destination,source_dev,source_ino,source_size,source_mtime,source_mtime_ns,dest_dev,dest_ino,phase,owner_id";
fn parse_row(r: &libsql::Row) -> Result<Row> {
    let number = |v: Option<String>| -> Result<Option<u64>> {
        v.map(|s| s.parse::<u64>().map_err(|_| Error::internal()))
            .transpose()
    };
    let identity = match (
        number(r.get(6)?)?,
        number(r.get(7)?)?,
        r.get::<Option<i64>>(8)?,
        r.get::<Option<i64>>(9)?,
        r.get::<Option<i64>>(10)?,
    ) {
        (Some(dev), Some(ino), Some(size), Some(mtime), Some(mtime_ns)) => Some(Identity {
            dev,
            ino,
            size: u64::try_from(size).map_err(|_| Error::internal())?,
            mtime,
            mtime_ns,
        }),
        (None, None, None, None, None) => None,
        _ => return Err(Error::internal()),
    };
    let dest = match (number(r.get(11)?)?, number(r.get(12)?)?) {
        (Some(dev), Some(ino)) => Some((dev, ino)),
        (None, None) => None,
        _ => return Err(Error::internal()),
    };
    Ok(Row {
        id: Uuid::parse_str(&r.get::<String>(0)?).map_err(|_| Error::internal())?,
        media: MediaDomain::parse(&r.get::<String>(1)?).map_err(|_| Error::internal())?,
        old_file_id: r.get(2)?,
        original_path: r.get(3)?,
        source: r.get(4)?,
        destination: r.get(5)?,
        identity,
        dest,
        phase: r.get(13)?,
        owner_id: r.get(14)?,
    })
}
async fn load(
    c: &Connection,
    opid: &str,
    media: MediaDomain,
    old_file_id: i64,
) -> Result<Option<Row>> {
    let row = c
        .query(
            &format!("SELECT {COLUMNS} FROM upgrade_recycles WHERE operation_id=? AND media_type=? AND old_file_id=?"),
            params![opid, label(media), old_file_id],
        )
        .await?
        .next()
        .await?;
    row.as_ref().map(parse_row).transpose()
}
async fn reload(c: &Connection, id: Uuid) -> Result<Row> {
    let row = c
        .query(
            &format!("SELECT {COLUMNS} FROM upgrade_recycles WHERE id=?"),
            [id.to_string()],
        )
        .await?
        .next()
        .await?
        .ok_or_else(Error::internal)?;
    parse_row(&row)
}

async fn admit(
    c: &Connection,
    opid: &str,
    media: MediaDomain,
    plan: &Plan,
    retired: &Arc<Retired>,
    lease: &Arc<Permit>,
) -> Result<Option<Row>> {
    let settings = crate::recycle_bin::read(c, media)
        .await
        .map_err(settings_error)?;
    let old = &retired.old;
    let source = old.recovery_path()?;
    let identity = old.bin_identity();
    let (original, p, bin) = (Arc::clone(retired), plan.clone(), settings.path.clone());
    let prepared = leased(lease, move || {
        let Source::Present(present) = original.source(&p)? else {
            return Err(source_error(FsError::Missing));
        };
        if present.identity != identity {
            return Err(source_error(FsError::Changed));
        }
        original.verify(&present)?;
        let Some(bin) = bin else { return Ok(None) };
        let layout =
            crate::recycle_bin::deletion::layout(&p.root, &original.old.path).map_err(|e| e.code());
        Ok(Some(layout.and_then(|(folders, leaf)| {
            fsops::prepare_destination(&bin, &folders, &leaf)
                .map(|d| d.path)
                .map_err(bin_code)
        })))
    })
    .await?;
    // Without a bin the verified private artifact is the permanent retirement.
    let Some(prepared) = prepared else {
        return Ok(None);
    };
    let bin = settings.path.ok_or_else(Error::internal)?;
    let id = Uuid::new_v4();
    let (destination, phase, code) = match prepared {
        Ok(destination) => (Some(destination), "admitted", None),
        Err(code) => (None, "retained", Some(code)),
    };
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await?;
    let outcome = async {
        if load(&tx, opid, media, old.file_id).await?.is_some() {
            return Ok(false);
        }
        let current = crate::recycle_bin::read(&tx, media)
            .await
            .map_err(settings_error)?;
        if current.path.as_deref() != Some(bin.as_str()) {
            return Err(Error::conflict(
                "recycle_bin_changed",
                "Recycle bin settings changed while retiring the replaced file; retry the import",
            ));
        }
        let timestamp = now()?;
        // An unavailable bin retains the verified artifact without a destination.
        tx.execute(
            "INSERT INTO upgrade_recycles(id,operation_id,media_type,old_file_id,owner_id,original_path,source,bin_path,destination,source_dev,source_ino,source_size,source_mtime,source_mtime_ns,phase,error_code,created_at,updated_at) VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)",
            params![
                id.to_string(),
                opid,
                label(media),
                old.file_id,
                plan.owner_id,
                old.path.clone(),
                source,
                bin,
                destination,
                identity.dev.to_string(),
                identity.ino.to_string(),
                identity.size as i64,
                identity.mtime,
                identity.mtime_ns,
                phase,
                code,
                timestamp,
                timestamp
            ],
        )
        .await?;
        if code.is_some() {
            crate::health::recycle_bin_changed(&tx, media)
                .await
                .map_err(|_| Error::internal())?;
        }
        Ok(true)
    }
    .await;
    match outcome {
        Ok(inserted) => {
            tx.commit().await?;
            if let Some(code) = code.filter(|_| inserted) {
                log_retained(id, media, old.file_id, code);
            }
        }
        Err(error) => {
            tx.rollback().await?;
            return Err(error);
        }
    }
    load(c, opid, media, old.file_id).await
}
fn log_retained(id: Uuid, media: MediaDomain, file_id: i64, code: &str) {
    eprintln!(
        "{}",
        serde_json::json!({"level":"ERROR","component":"upgrade_recycle","event":"upgrade_recycle_retained","recycle_id":id,"media_type":label(media),"file_id":file_id,"code":code,"effect":"replaced file retained in its private recovery artifact"})
    );
}

/// The original proof is immutable in the producer sidecar, not inferred from the
/// recycle destination or regenerated from the bytes found at restart.
async fn drive(
    c: &Connection,
    row: Row,
    retired: Arc<Retired>,
    plan: &Plan,
    lease: &Arc<Permit>,
) -> Result<()> {
    if matches!(row.phase.as_str(), "complete" | "retained") {
        return Ok(());
    }
    let old = &retired.old;
    if plan.owner_id != row.owner_id
        || old.file_id != row.old_file_id
        || old.path != row.original_path
        || old.recovery_path()? != row.source
        || Some(old.bin_identity()) != row.identity
    {
        return Err(source_error(FsError::Changed));
    }
    old.digest().map_err(|e| e.at(PathRole::Retirement))?;
    let destination = row.destination.as_ref().ok_or_else(Error::internal)?;
    let (dev, ino) = match row.phase.as_str() {
        "copied" => row.dest.ok_or_else(Error::internal)?,
        "admitted" => {
            let (r, p, d, id) = (
                Arc::clone(&retired),
                plan.clone(),
                destination.clone(),
                row.id,
            );
            let moved = leased(lease, move || transfer(&r, &p, &d, id)).await?;
            match moved {
                Err(code) => return retain(c, &row, code).await,
                Ok(Moved::Copy { dev, ino }) => {
                    checkpoint_copied(c, &row, dev, ino).await?;
                    crash_point(&row.original_path)?;
                    (dev, ino)
                }
                Ok(method) => {
                    crash_point(&row.original_path)?;
                    let transfer = if method == Moved::Link {
                        "link"
                    } else {
                        "rename"
                    };
                    complete(c, &row, transfer, &retired.targets, None).await?;
                    tidy(row.id, retired, lease).await;
                    return Ok(());
                }
            }
        }
        _ => return Err(Error::internal()),
    };
    let (r, p, d) = (Arc::clone(&retired), plan.clone(), destination.clone());
    match leased(lease, move || finish_copy(&r, &p, &d, dev, ino)).await? {
        CopyOutcome::Missing => retain(c, &row, "recycled_copy_missing").await,
        CopyOutcome::Removed => {
            complete(c, &row, "copy", &retired.targets, None).await?;
            tidy(row.id, retired, lease).await;
            Ok(())
        }
        CopyOutcome::BothVerified => {
            complete(
                c,
                &row,
                "copy",
                &retired.targets,
                Some("recycle_source_retained"),
            )
            .await
        }
    }
}

/// The row is complete, so no retry reads the emptied directory again. A directory that cannot be
/// removed costs nothing but its name, and never fails the import.
async fn tidy(id: Uuid, retired: Arc<Retired>, lease: &Arc<Permit>) {
    let removed = leased(lease, move || {
        retired.old.remove_recovery_directory(&retired.checkpoint)
    })
    .await;
    if removed.is_err() {
        eprintln!(
            "{}",
            serde_json::json!({"level":"WARN","component":"upgrade_recycle","event":"recovery_directory_retained","recycle_id":id})
        );
    }
}

/// The retention timestamp changes on publication. A renamed/linked inode must still
/// have the captured length and digest; an unrelated destination is never adopted.
fn transfer(
    retired: &Retired,
    plan: &Plan,
    destination: &str,
    id: Uuid,
) -> Result<std::result::Result<Moved, &'static str>> {
    let identity = retired.old.bin_identity();
    let mut failure = None;
    loop {
        let source = retired.source(plan)?;
        let bin = fsops::inspect(destination);
        if let Ok(Source::Present(found)) = &bin
            && found.identity.same_inode(identity.dev, identity.ino)
        {
            let proof = retired.verify(found)?;
            let Source::Present(live) = fsops::inspect(destination).map_err(source_error)? else {
                return Err(source_error(FsError::Missing));
            };
            proof.recheck(&live).map_err(source_error)?;
            return match retired.source(plan)? {
                Source::Absent => Ok(Ok(Moved::Rename)),
                Source::Present(link) if link.identity == found.identity => {
                    // Both names must remain attached to the same verified handle.
                    proof.recheck(&link).map_err(source_error)?;
                    proof.recheck(&live).map_err(source_error)?;
                    fsops::unlink_source(&link).map_err(source_error)?;
                    Ok(Ok(Moved::Link))
                }
                _ => Err(source_error(FsError::Changed)),
            };
        }
        let Source::Present(present) = source else {
            return Err(source_error(FsError::Missing));
        };
        if present.identity != identity {
            return Err(source_error(FsError::Changed));
        }
        let proof = retired.verify(&present)?;
        match bin {
            Ok(Source::Absent) => {}
            Ok(Source::Present(_)) => return Ok(Err("recycle_destination_exists")),
            Err(error) => return Ok(Err(bin_code(error))),
        }
        if let Some(code) = failure {
            return Ok(Err(code));
        }
        let (parent, name) = fsops::split(destination).map_err(source_error)?;
        let dir = match fsops::open_dir(&parent) {
            Ok(dir) => dir,
            Err(error) => return Ok(Err(bin_code(error))),
        };
        let target = fsops::Destination {
            dir,
            name,
            path: destination.to_owned(),
        };
        // Only the transfer that exclusively created a partial may clean it up.
        // A prior uncheckpointed partial is not deletion authority.
        let Source::Present(live) = retired.source(plan)? else {
            return Err(source_error(FsError::Missing));
        };
        match proof.move_into_bin(&live, &target, &id.to_string()) {
            Ok(moved) => return Ok(Ok(moved)),
            Err(error) => {
                // A fallback link can publish before reporting failure. Observe once
                // more before deciding whether a verified original was retained.
                failure = Some(bin_code(error));
            }
        }
    }
}

enum CopyOutcome {
    Removed,
    Missing,
    BothVerified,
}

fn original_at_checkpoint(retired: &Retired, plan: &Plan) -> Result<fsops::Present> {
    let Source::Present(original) = retired.source(plan)? else {
        return Err(source_error(FsError::Missing));
    };
    if original.identity != retired.old.bin_identity() {
        return Err(source_error(FsError::Changed));
    }
    Ok(original)
}

fn finish_copy(
    retired: &Retired,
    plan: &Plan,
    destination: &str,
    dev: u64,
    ino: u64,
) -> Result<CopyOutcome> {
    let Source::Present(copy) = fsops::inspect(destination).map_err(source_error)? else {
        let original = original_at_checkpoint(retired, plan)?;
        let proof = retired.verify(&original)?;
        proof
            .recheck(&original_at_checkpoint(retired, plan)?)
            .map_err(source_error)?;
        return Ok(CopyOutcome::Missing);
    };
    if !copy.identity.same_inode(dev, ino) {
        return Err(source_error(FsError::Changed));
    }
    let copied = retired.verify(&copy)?;
    let Source::Present(original) = retired.source(plan)? else {
        // A crash after unlink is distinguishable from a missing or replaced parent.
        return Ok(CopyOutcome::Removed);
    };
    if original.identity != retired.old.bin_identity() {
        return Err(source_error(FsError::Changed));
    }
    let source = retired.verify(&original)?;
    // Resolve both names through their roots after the long reads and again
    // after a failed unlink, keeping both verified handles pinned throughout.
    let check_original = || -> Result<fsops::Present> {
        let live = original_at_checkpoint(retired, plan)?;
        source.recheck(&live).map_err(source_error)?;
        Ok(live)
    };
    let check_copy = || -> Result<bool> {
        let Source::Present(live) = fsops::inspect(destination).map_err(source_error)? else {
            return Ok(false);
        };
        copied.recheck(&live).map_err(source_error)?;
        Ok(true)
    };
    let live_original = check_original()?;
    if !check_copy()? {
        return Ok(CopyOutcome::Missing);
    }
    let unlink = fsops::remove_verified(
        &live_original.dir,
        &live_original.name,
        &live_original.identity,
    );
    if let Err(error) = unlink {
        if error != FsError::Denied {
            return Err(source_error(error));
        }
        check_original()?;
        if !check_copy()? {
            return Err(source_error(error));
        }
        return Ok(CopyOutcome::BothVerified);
    }
    // Once unlink succeeds the artifact is gone. A sync error must leave the
    // journal open, never report a retained source.
    live_original
        .dir
        .sync_all()
        .map_err(|_| source_error(FsError::Io))?;
    Ok(CopyOutcome::Removed)
}

async fn checkpoint_copied(c: &Connection, row: &Row, dev: u64, ino: u64) -> Result<()> {
    let changed = c
        .execute(
            "UPDATE upgrade_recycles SET phase='copied',transfer='copy',dest_dev=?,dest_ino=?,updated_at=? WHERE id=? AND phase='admitted'",
            params![dev.to_string(), ino.to_string(), now()?, row.id.to_string()],
        )
        .await?;
    if changed != 1 {
        return Err(Error::internal());
    }
    Ok(())
}
/// History for every target and the terminal phase commit together.
async fn complete(
    c: &Connection,
    row: &Row,
    transfer: &str,
    targets: &[MediaTarget],
    code: Option<&'static str>,
) -> Result<()> {
    let destination = row.destination.clone().ok_or_else(Error::internal)?;
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await?;
    let outcome = async {
        for target in targets {
            let (kind, episode, movie) = match target {
                MediaTarget::Episode(id) => ("episode", Some(*id), None),
                MediaTarget::Movie(id) => ("movie", None, Some(*id)),
            };
            tx.execute(
                "INSERT INTO upgrade_recycle_history(id,recycle_id,media_type,episode_id,movie_id,file_id,path,recycle_path,reason) VALUES(?,?,?,?,?,?,?,?,'upgrade')",
                params![
                    Uuid::new_v4().to_string(),
                    row.id.to_string(),
                    kind,
                    episode,
                    movie,
                    row.old_file_id,
                    row.original_path.clone(),
                    destination.clone()
                ],
            )
            .await?;
        }
        let changed = tx
            .execute(
                "UPDATE upgrade_recycles SET phase='complete',transfer=coalesce(transfer,?),error_code=?,updated_at=? WHERE id=? AND phase IN ('admitted','copied')",
                params![transfer, code, now()?, row.id.to_string()],
            )
            .await?;
        if changed != 1 {
            return Err(Error::internal());
        }
        Ok(())
    }
    .await;
    match outcome {
        Ok(()) => {
            tx.commit().await?;
            if let Some(code) = code {
                log_retained(row.id, row.media, row.old_file_id, code);
            }
            eprintln!(
                "{}",
                serde_json::json!({"level":"INFO","component":"upgrade_recycle","event":"replaced_file_recycled","recycle_id":row.id,"media_type":label(row.media),"file_id":row.old_file_id,"transfer":transfer,"targets":targets.len()})
            );
            Ok(())
        }
        Err(error) => {
            tx.rollback().await?;
            Err(error)
        }
    }
}
async fn retain(c: &Connection, row: &Row, code: &'static str) -> Result<()> {
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await?;
    let outcome = async {
        let changed = tx
            .execute(
                "UPDATE upgrade_recycles SET phase='retained',error_code=?,updated_at=? WHERE id=? AND phase IN ('admitted','copied')",
                params![code, now()?, row.id.to_string()],
            )
            .await?;
        if changed != 1 {
            return Err(Error::internal());
        }
        crate::health::recycle_bin_changed(&tx, row.media)
            .await
            .map_err(|_| Error::internal())
    }
    .await;
    match outcome {
        Ok(()) => {
            tx.commit().await?;
            log_retained(row.id, row.media, row.old_file_id, code);
            Ok(())
        }
        Err(error) => {
            tx.rollback().await?;
            Err(error)
        }
    }
}

/// Worker-startup roll-forward for rows a crash left between artifact and bin. The caller holds
/// the global file-effect permit, so no import owns these rows. The import itself still completes
/// on its next resume; this only finishes the recorded transfer.
pub(crate) async fn recover(db: &Database, guard: &DeletionGuard) -> Result<()> {
    const RECOVERY_INPUT_BYTES: u64 = 512 * 1024 * 1024;
    recover_with_budget(db, guard, RECOVERY_INPUT_BYTES).await
}

/// Bound checkpointed input bytes per permit. A single oversized row must
/// still make progress. Never cancel a partially completed filesystem effect.
pub(super) async fn recover_with_budget(
    db: &Database,
    guard: &DeletionGuard,
    mut remaining: u64,
) -> Result<()> {
    let lease = guard._permit.clone();
    let c = db.connect().await?;
    let mut rows =
        crate::recycle_bin::recovery_rows(&c, crate::recycle_bin::RecoveryJournal::Upgrade, now()?)
            .await?;
    let mut pending = Vec::new();
    while let Some(r) = rows.next().await? {
        let target = match r.get::<String>(2)?.as_str() {
            "episode" => MediaTarget::Episode(r.get(3)?),
            "movie" => MediaTarget::Movie(r.get(4)?),
            _ => return Err(Error::internal()),
        };
        pending.push((
            Uuid::parse_str(&r.get::<String>(0)?).map_err(|_| Error::internal())?,
            r.get::<String>(1)?,
            target,
        ));
    }
    drop(rows);
    for (index, (id, opid, target)) in pending.into_iter().enumerate() {
        // One unresolvable row never prevents the others from rolling forward.
        let outcome = async {
            let row = reload(&c, id).await?;
            let record = super::load(&c, &opid).await?;
            if record.phase != "committed" || row.media != super::media(&target) {
                return Err(source_error(FsError::Changed));
            }
            let plan = record.plan.ok_or_else(Error::internal)?;
            let stage = record.stage.ok_or_else(Error::internal)?;
            committed_owner(&c, &opid, &target, &plan).await?;
            let retired = owned::quarantined(&c, &opid, &target).await?;
            let Some(entry) = retired
                .into_iter()
                .find(|r| r.old.file_id == row.old_file_id)
            else {
                return Err(Error::conflict(
                    "retirement_missing",
                    "The recycled original is no longer a quarantined retirement",
                ));
            };
            let bytes = stage.size().saturating_add(entry.old.bin_identity().size);
            if index > 0 && bytes > remaining {
                // NULL is only selected at startup/deletion. Mark this row
                // immediately due so the worker continues on a fresh permit.
                c.execute("UPDATE upgrade_recycles SET recovery_next_at=0 WHERE id=? AND phase IN ('admitted','copied')", [id.to_string()]).await?;
                return Ok(false);
            }
            remaining = remaining.saturating_sub(bytes);
            verify_replacement(&plan, &stage, &lease).await?;
            drive(&c, row, Arc::new(entry), &plan, &lease).await?;
            Ok(true)
        }
        .await;
        if matches!(outcome, Ok(false)) {
            break;
        }
        // Whatever happened, a row still unsettled counts this attempt and backs off, so blocked
        // rows cannot fill every startup pass.
        c.execute(
            &format!(
                "UPDATE upgrade_recycles SET {} WHERE id=?4 AND phase IN ('admitted','copied')",
                crate::recycle_bin::RECOVERY_DEFER
            ),
            libsql::params![
                now()?,
                crate::recycle_bin::RECOVERY_BACKOFF_MAX_SECONDS,
                crate::recycle_bin::RECOVERY_BACKOFF_BASE_SECONDS,
                id.to_string()
            ],
        )
        .await?;
        if let Err(error) = outcome {
            eprintln!(
                "event=upgrade_recycle_recovery_failed recycle_id={id} code={}",
                error.code()
            );
        }
    }
    Ok(())
}

/// Operator-facing settlement summary for an operation, if any original was journaled.
pub(super) async fn summary(
    c: &Connection,
    opid: &str,
) -> Result<Option<(String, Option<String>)>> {
    let row = c
        .query(
            "SELECT phase,error_code FROM upgrade_recycles WHERE operation_id=? ORDER BY CASE phase WHEN 'retained' THEN 0 WHEN 'admitted' THEN 1 WHEN 'copied' THEN 1 ELSE 2 END,created_at,id LIMIT 1",
            [opid],
        )
        .await?
        .next()
        .await?;
    row.map(|r| Ok((r.get::<String>(0)?, r.get::<Option<String>>(1)?)))
        .transpose()
}

#[cfg(test)]
static CRASH_MARKERS: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());
/// Test-only simulated process death after the transfer, before the completing transaction.
#[cfg(test)]
pub(super) fn arm_crash(marker: &str) {
    CRASH_MARKERS.lock().unwrap().push(marker.to_owned());
}
#[cfg(test)]
pub(super) fn disarm_crash(marker: &str) {
    CRASH_MARKERS.lock().unwrap().retain(|m| m != marker);
}
fn crash_point(_path: &str) -> Result<()> {
    #[cfg(test)]
    if CRASH_MARKERS
        .lock()
        .map(|markers| markers.iter().any(|m| _path.contains(m.as_str())))
        .unwrap_or(false)
    {
        return Err(Error::internal());
    }
    Ok(())
}
