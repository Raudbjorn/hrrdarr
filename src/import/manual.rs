//! General manual replacement and multi-episode manual import execution helpers.
//! Keeps journal intent, atomic same-path exchange/restore, safe retirement/recycling,
//! and `operation_episodes` / `import_history_episodes` membership strictly isolated from
//! receipt-bound RSS and scan imports.
use super::*;
use crate::recycle_bin::fsops::{self as bin_fs, FsError, Source};
use fs::OldFile;
use std::collections::BTreeSet;

pub(super) const MAX_MANUAL_EPISODES: usize = 200;

/// Validated manual import preview selection before DB/filesystem preflight.
pub(super) struct ParsedRequest {
    pub quality_id: Option<i64>,
    pub languages: Option<Vec<i32>>,
    pub target: MediaTarget,
    /// For TV: 1..=200 distinct sorted episode IDs belonging to the same series (includes anchor).
    /// For Movies: empty.
    pub episode_ids: Vec<i64>,
    pub replace: bool,
    pub release_group: Option<String>,
    pub indexer_flags: Option<i64>,
    pub release_type: Option<i64>,
    pub download_id: Option<String>,
    pub source: String,
    pub mode: Mode,
    pub destination: String,
}

impl ParsedRequest {
    pub(super) fn from_input(input: ImportInput) -> Result<Self> {
        match input {
            ImportInput::Typed(r) => Self::validate(
                r.quality_id,
                r.languages,
                r.target,
                None,
                false,
                None,
                None,
                None,
                None,
                r.source,
                r.mode,
                r.destination,
            ),
            ImportInput::Extended(r) => Self::validate(
                r.quality_id,
                r.languages,
                r.target,
                r.episode_ids,
                r.replace,
                r.release_group,
                r.indexer_flags,
                r.release_type,
                r.download_id,
                r.source,
                r.mode,
                r.destination,
            ),
            ImportInput::Legacy(r) => Self::validate(
                None,
                None,
                MediaTarget::Episode(r.episode_id),
                None,
                false,
                None,
                None,
                None,
                None,
                r.source,
                match r.mode.as_str() {
                    "copy" => Mode::Copy,
                    "move" => Mode::Move,
                    "hardlink" => Mode::Hardlink,
                    _ => return Err(Error::bad("Mode must be copy, move or hardlink")),
                },
                r.destination,
            ),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn validate(
        quality_id: Option<i64>,
        languages: Option<Vec<i32>>,
        target: MediaTarget,
        episode_ids: Option<Vec<i64>>,
        replace: bool,
        release_group: Option<String>,
        indexer_flags: Option<i64>,
        release_type: Option<i64>,
        download_id: Option<String>,
        source: String,
        mode: Mode,
        destination: String,
    ) -> Result<Self> {
        let tv = matches!(target, MediaTarget::Episode(_));
        if let Some(ref group) = release_group
            && (group.len() > 1024 || group.contains('\0'))
        {
            return Err(Error::bad(
                "release_group must contain at most 1024 bytes and no NUL",
            ));
        }
        if let Some(flags) = indexer_flags {
            let max = if tv { 511 } else { 4095 };
            if !(0..=max).contains(&flags) {
                return Err(Error::bad("indexer_flags is outside the domain catalog"));
            }
        }
        if let Some(rt) = release_type {
            if !tv {
                return Err(Error::bad(
                    "release_type is only valid for TV episode imports",
                ));
            }
            if !(0..=3).contains(&rt) {
                return Err(Error::bad("release_type must be between 0 and 3"));
            }
        }
        let resolved_episodes = match (&target, episode_ids) {
            (MediaTarget::Movie(_), Some(_)) => {
                return Err(Error::bad(
                    "episode_ids is only valid for TV episode imports",
                ));
            }
            (MediaTarget::Movie(_), None) => Vec::new(),
            (MediaTarget::Episode(anchor), None) => {
                if *anchor <= 0 {
                    return Err(Error::bad("Target ID must be positive"));
                }
                vec![*anchor]
            }
            (MediaTarget::Episode(anchor), Some(ids)) => {
                if *anchor <= 0 || ids.is_empty() || ids.len() > MAX_MANUAL_EPISODES {
                    return Err(Error::bad(
                        "episode_ids must contain 1 to 200 distinct positive episode IDs",
                    ));
                }
                let mut seen = BTreeSet::new();
                for &ep in &ids {
                    if ep <= 0 || !seen.insert(ep) {
                        return Err(Error::bad(
                            "episode_ids must contain distinct positive episode IDs",
                        ));
                    }
                }
                if !seen.contains(anchor) {
                    return Err(Error::bad(
                        "episode_ids must include the target anchor episode ID",
                    ));
                }
                seen.into_iter().collect()
            }
        };
        Ok(Self {
            quality_id,
            languages,
            target,
            episode_ids: resolved_episodes,
            replace,
            release_group,
            indexer_flags,
            release_type,
            download_id,
            source,
            mode,
            destination,
        })
    }
}

pub(super) struct TargetState {
    pub owner_id: i64,
    pub root: String,
    pub members: Vec<(i64, Option<i64>)>,
    pub old_movie: Option<i64>,
    pub old_records: Vec<(i64, String, serde_json::Value)>,
}

async fn check_old_file_unreserved(c: &Connection, t: &MediaTarget, fid: i64) -> Result<()> {
    let media_name = crate::import_policy::domain(media(t));
    if c.query(
        "SELECT 1 FROM file_deletions WHERE media_type=? AND file_id=? AND phase IN ('admitted','copied','committed') LIMIT 1",
        params![media_name, fid],
    )
    .await?
    .next()
    .await?
    .is_some()
    {
        return Err(Error::conflict(
            "file_deletion_pending",
            "An earlier deletion of this file is in progress",
        ));
    }
    let reserved_sql = match t {
        MediaTarget::Episode(_) => {
            "SELECT EXISTS(SELECT 1 FROM rss_candidate_imports r JOIN import_journal j ON j.operation_id=r.operation_id WHERE r.old_episode_file_id=?1 AND j.phase!='complete') OR EXISTS(SELECT 1 FROM scan_import_replacements r JOIN import_journal j ON j.operation_id=r.operation_id WHERE r.old_episode_file_id=?1 AND j.phase!='complete')"
        }
        MediaTarget::Movie(_) => {
            "SELECT EXISTS(SELECT 1 FROM rss_candidate_imports r JOIN import_journal j ON j.operation_id=r.operation_id WHERE r.old_movie_file_id=?1 AND j.phase!='complete') OR EXISTS(SELECT 1 FROM scan_import_replacements r JOIN import_journal j ON j.operation_id=r.operation_id WHERE r.old_movie_file_id=?1 AND j.phase!='complete')"
        }
    };
    let reserved: i64 = c
        .query(reserved_sql, [fid])
        .await?
        .next()
        .await?
        .ok_or_else(Error::internal)?
        .get(0)?;
    if reserved == 1 {
        return Err(Error::conflict(
            "file_reserved_by_import",
            "Another import journal still references this file",
        ));
    }
    Ok(())
}

/// Inspects target ownership and existing file associations for manual preview.
pub(super) async fn inspect_target(c: &Connection, req: &ParsedRequest) -> Result<TargetState> {
    if id(&req.target) <= 0 {
        return Err(Error::bad("Target ID must be positive"));
    }
    match &req.target {
        MediaTarget::Episode(_) => {
            let mut owner_id: Option<i64> = None;
            let mut root = String::new();
            let mut members = Vec::with_capacity(req.episode_ids.len());
            let mut old_ids = BTreeSet::new();
            for &ep_id in &req.episode_ids {
                let row = c
                    .query(
                        "SELECT s.id,s.path,e.episode_file_id FROM episodes e JOIN series s ON s.id=e.series_id WHERE e.id=?1",
                        [ep_id],
                    )
                    .await?
                    .next()
                    .await?
                    .ok_or_else(Error::missing)?;
                let sid: i64 = row.get(0)?;
                if let Some(prev) = owner_id {
                    if prev != sid {
                        return Err(Error::conflict(
                            "mixed_series",
                            "All selected episodes must belong to the same series",
                        ));
                    }
                } else {
                    owner_id = Some(sid);
                    root = row.get(1)?;
                }
                let existing: Option<i64> = row.get(2)?;
                if let Some(fid) = existing {
                    old_ids.insert(fid);
                }
                members.push((ep_id, existing));
            }
            if !old_ids.is_empty() && !req.replace {
                return Err(Error::conflict(
                    "replacement_unsupported",
                    "Target already has a file; set replace=true to authorize replacement",
                ));
            }
            let mut old_records = Vec::with_capacity(old_ids.len());
            for fid in old_ids {
                check_old_file_unreserved(c, &req.target, fid).await?;
                let (path, meta) = owned::old_record(c, &req.target, fid).await?;
                old_records.push((fid, path, meta));
            }
            Ok(TargetState {
                owner_id: owner_id.ok_or_else(Error::missing)?,
                root,
                members,
                old_movie: None,
                old_records,
            })
        }
        MediaTarget::Movie(movie_id) => {
            let row = c
                .query(
                    "SELECT m.id,m.path,f.id FROM movies m LEFT JOIN movie_files f ON f.movie_id=m.id WHERE m.id=?1",
                    [*movie_id],
                )
                .await?
                .next()
                .await?
                .ok_or_else(Error::missing)?;
            let owner_id: i64 = row.get(0)?;
            let root: String = row.get(1)?;
            let old_movie: Option<i64> = row.get(2)?;
            let mut old_records = Vec::new();
            if let Some(fid) = old_movie {
                if !req.replace {
                    return Err(Error::conflict(
                        "replacement_unsupported",
                        "Target already has a file; set replace=true to authorize replacement",
                    ));
                }
                check_old_file_unreserved(c, &req.target, fid).await?;
                let (path, meta) = owned::old_record(c, &req.target, fid).await?;
                old_records.push((fid, path, meta));
            }
            Ok(TargetState {
                owner_id,
                root,
                members: Vec::new(),
                old_movie,
                old_records,
            })
        }
    }
}

/// Checks whether a manual replacement's destination is free or is an unshared same-path original.
pub(super) async fn check_destination_availability(
    c: &Connection,
    t: &MediaTarget,
    destination: &str,
    members: &[(i64, Option<i64>)],
    old_records: &[(i64, String)],
) -> Result<Option<i64>> {
    let matching: Vec<i64> = old_records
        .iter()
        .filter(|(_, p)| p == destination)
        .map(|(fid, _)| *fid)
        .collect();
    if matching.is_empty() {
        destination_free(c, destination).await?;
        return Ok(None);
    }
    if matching.len() > 1 {
        return Err(Error::conflict(
            "old_file_shared_path",
            "Multiple originals share the destination path",
        ));
    }
    let fid = matching[0];
    let (old_path, _) = owned::old_record(c, t, fid).await?;
    if old_path != destination {
        return Err(Error::conflict(
            "target_changed",
            "Original file path changed",
        ));
    }
    if let MediaTarget::Episode(_) = t {
        let selected: BTreeSet<i64> = members.iter().map(|(ep, _)| *ep).collect();
        let mut rows = c
            .query("SELECT id FROM episodes WHERE episode_file_id=?", [fid])
            .await?;
        while let Some(row) = rows.next().await? {
            let ep_id: i64 = row.get(0)?;
            if !selected.contains(&ep_id) {
                return Err(Error::conflict(
                    "shared_file_conflict",
                    "Same-path replacement would change an unselected episode's file",
                ));
            }
        }
    }
    Ok(Some(fid))
}

pub(super) fn is_manual_extended(plan: &Plan) -> bool {
    !plan.manual_old_files.is_empty()
        || !plan.manual_members.is_empty()
        || plan.manual_old_movie.is_some()
}

pub(super) fn same_path_old(plan: &Plan) -> Option<&OldFile> {
    plan.manual_old_files
        .iter()
        .find(|old| old.path == plan.destination)
}

pub(super) async fn operation_episode_members(c: &Connection, operation: &str) -> Result<Vec<i64>> {
    let mut rows = c
        .query(
            "SELECT episode_id FROM operation_episodes WHERE operation_id=? ORDER BY episode_id",
            [operation],
        )
        .await?;
    let mut ids = Vec::new();
    while let Some(row) = rows.next().await? {
        ids.push(row.get::<i64>(0)?);
    }
    Ok(ids)
}

/// Structural recheck for manual imports with replacement or multi-episode membership.
pub(super) async fn before(
    c: &Connection,
    operation: &str,
    t: &MediaTarget,
) -> Result<(i64, String, Option<i64>)> {
    let rec = load(c, operation).await?;
    let Some(plan) = rec.plan else {
        return owner(c, t).await;
    };
    if !is_manual_extended(&plan) {
        if let MediaTarget::Episode(anchor) = t {
            let op_eps = operation_episode_members(c, operation).await?;
            if !op_eps.is_empty() {
                let current = owned::ownership(c, t).await?;
                if !op_eps.contains(anchor) {
                    return Err(Error::conflict(
                        "target_changed",
                        "Operation anchor episode is missing from operation_episodes",
                    ));
                }
                for ep_id in &op_eps {
                    let row = c
                        .query(
                            "SELECT series_id,episode_file_id FROM episodes WHERE id=?",
                            [*ep_id],
                        )
                        .await?
                        .next()
                        .await?
                        .ok_or_else(|| {
                            Error::conflict("target_changed", "Selected episode no longer exists")
                        })?;
                    if row.get::<i64>(0)? != current.0 {
                        return Err(Error::conflict(
                            "target_changed",
                            "Selected episode belongs to another series",
                        ));
                    }
                    if row.get::<Option<i64>>(1)?.is_some() {
                        return Err(Error::conflict(
                            "replacement_unsupported",
                            "Target already has a file; replacement was not authorized",
                        ));
                    }
                }
                return Ok((current.0, current.1, current.2));
            }
        }
        return owner(c, t).await;
    }
    let current = owned::ownership(c, t).await?;
    match t {
        MediaTarget::Episode(_) => {
            for (ep_id, expected) in &plan.manual_members {
                let row = c
                    .query(
                        "SELECT series_id,episode_file_id FROM episodes WHERE id=?",
                        [*ep_id],
                    )
                    .await?
                    .next()
                    .await?
                    .ok_or_else(|| {
                        Error::conflict("target_changed", "Selected episode no longer exists")
                    })?;
                if row.get::<i64>(0)? != current.0 || row.get::<Option<i64>>(1)? != *expected {
                    return Err(Error::conflict(
                        "target_changed",
                        "Expected episode association changed",
                    ));
                }
            }
        }
        MediaTarget::Movie(_) => {
            if current.3 != plan.manual_old_movie {
                return Err(Error::conflict(
                    "target_changed",
                    "Expected movie file association changed",
                ));
            }
        }
    }
    for old in &plan.manual_old_files {
        let (path, metadata) = owned::old_record(c, t, old.file_id).await?;
        if path != old.path || metadata != old.metadata {
            return Err(Error::conflict(
                "target_changed",
                "Original file facts changed",
            ));
        }
    }
    Ok((current.0, current.1, current.2))
}

pub(super) async fn available(c: &Connection, t: &MediaTarget, plan: &Plan) -> Result<()> {
    let pairs: Vec<(i64, String)> = plan
        .manual_old_files
        .iter()
        .map(|o| (o.file_id, o.path.clone()))
        .collect();
    check_destination_availability(c, t, &plan.destination, &plan.manual_members, &pairs)
        .await
        .map(drop)
}

/// Checks `operation_episodes` membership after commit so source cleanup never runs on drifted state.
pub(super) async fn committed_members(c: &Connection, operation: &str) -> Result<()> {
    let count: i64 = c
        .query(
            "SELECT count(*) FROM operation_episodes WHERE operation_id=?",
            [operation],
        )
        .await?
        .next()
        .await?
        .ok_or_else(Error::internal)?
        .get(0)?;
    if count == 0 {
        return Ok(());
    }
    let mismatched: i64 = c
        .query(
            "SELECT count(*) FROM operation_episodes oe JOIN import_history h ON h.operation_id=oe.operation_id LEFT JOIN episodes e ON e.id=oe.episode_id LEFT JOIN import_history_episodes x ON x.operation_id=h.operation_id AND x.episode_id=oe.episode_id WHERE oe.operation_id=? AND (e.episode_file_id IS NOT h.episode_file_id OR x.episode_file_id IS NOT h.episode_file_id)",
            [operation],
        )
        .await?
        .next()
        .await?
        .ok_or_else(Error::internal)?
        .get(0)?;
    if mismatched != 0 {
        return Err(Error::conflict(
            "target_changed",
            "Committed multi-episode membership changed; source cleanup is paused",
        ));
    }
    Ok(())
}

/// Same-path atomic exchange for manual replacement, checkpointed in `import_journal.stage_json`.
pub(super) async fn install(
    c: &Connection,
    opid: &str,
    target: &MediaTarget,
    plan: &Plan,
    stage: &mut Stage,
    lease: &Arc<Permit>,
) -> Result<()> {
    let old = same_path_old(plan).ok_or_else(Error::internal)?.clone();
    before(c, opid, target).await?;
    available(c, target, plan).await?;
    if stage.manual_same_path.as_deref() == Some("restore_intent") {
        let (p, s, o) = (plan.clone(), stage.clone(), old.clone());
        leased(lease, move || p.restore_exchange(&s, &o)).await?;
        stage.manual_same_path = Some("restored".into());
        checkpoint(c, opid, "staged", Some(stage)).await?;
    }
    let installed = stage.manual_same_path.as_deref() == Some("installed");
    if !installed {
        stage.manual_same_path = Some("exchange_intent".into());
        checkpoint(c, opid, "staged", Some(stage)).await?;
    }
    let (p, s, o) = (plan.clone(), stage.clone(), old);
    leased(lease, move || {
        if installed {
            p.verify_destination(&s)?;
        }
        p.exchange(&s, &o)
    })
    .await?;
    if !installed {
        stage.manual_same_path = Some("installed".into());
        checkpoint(c, opid, "staged", Some(stage)).await?;
    }
    Ok(())
}

/// Reverses an uncommitted same-path manual replacement so the original file stays intact on disk.
pub(super) async fn restore_uncommitted(
    db: &Database,
    operation: &str,
    lease: &Arc<Permit>,
) -> Result<()> {
    let c = db.connect().await?;
    let record = load(&c, operation).await?;
    if matches!(record.phase.as_str(), "committed" | "complete")
        || c.query(
            "SELECT 1 FROM import_history WHERE operation_id=?",
            [operation],
        )
        .await?
        .next()
        .await?
        .is_some()
    {
        return Ok(());
    }
    let Some(plan) = record.plan else {
        return Ok(());
    };
    let Some(mut stage) = record.stage else {
        return Ok(());
    };
    let Some(old) = same_path_old(&plan).cloned() else {
        return Ok(());
    };
    if !matches!(
        stage.manual_same_path.as_deref(),
        Some("exchange_intent" | "installed" | "restore_intent")
    ) {
        return Ok(());
    }
    stage.manual_same_path = Some("restore_intent".into());
    checkpoint(&c, operation, &record.phase, Some(&stage)).await?;
    let (p, s) = (plan.clone(), stage.clone());
    leased(lease, move || p.restore_exchange(&s, &old)).await?;
    stage.manual_same_path = Some("restored".into());
    checkpoint(&c, operation, &record.phase, Some(&stage)).await?;
    Ok(())
}

/// Safely retires every replaced original file of a committed manual import:
/// shared TV files stay in place; unshared originals move into a verified private recovery
/// artifact and, when a recycle bin is configured for the domain, into the recycle bin.
pub(super) async fn retire(
    c: &Connection,
    opid: &str,
    target: &MediaTarget,
    plan: &Plan,
    stage: &mut Stage,
    lease: &Arc<Permit>,
) -> Result<()> {
    if plan.manual_old_files.is_empty() {
        return Ok(());
    }
    let tv = matches!(target, MediaTarget::Episode(_));
    let domain = media(target);
    for old in &plan.manual_old_files {
        if stage.manual_retired_ids.contains(&old.file_id) {
            continue;
        }
        committed_owner(c, opid, target, plan).await?;
        if tv
            && c.query(
                "SELECT 1 FROM episodes WHERE episode_file_id=? LIMIT 1",
                [old.file_id],
            )
            .await?
            .next()
            .await?
            .is_some()
        {
            stage.manual_retired_ids.push(old.file_id);
            checkpoint(c, opid, "committed", Some(stage)).await?;
            continue;
        }
        let checkpoint_dir = match stage.manual_retirements.get(&old.file_id).cloned() {
            Some(cp) => cp,
            None => {
                let (p, s, o) = (plan.clone(), stage.clone(), old.clone());
                let cp = leased(lease, move || {
                    p.verify_original_root(&o)?;
                    if o.path == p.destination {
                        o.prepare_exchange_retirement(&p, &s)
                    } else {
                        o.prepare_retirement()
                    }
                })
                .await?;
                stage.manual_retirements.insert(old.file_id, cp.clone());
                checkpoint(c, opid, "committed", Some(stage)).await?;
                cp
            }
        };
        committed_owner(c, opid, target, plan).await?;
        let (p, s, o, cp) = (
            plan.clone(),
            stage.clone(),
            old.clone(),
            checkpoint_dir.clone(),
        );
        leased(lease, move || {
            p.verify_destination(&s)?;
            p.verify_original_root(&o)?;
            if o.path == p.destination {
                o.retire_exchanged(&p, &s, &cp)
            } else {
                o.retire(&cp)
            }
        })
        .await?;
        if tv && old.path != plan.destination {
            let tx = c
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .await?;
            if tx
                .query(
                    "SELECT 1 FROM episodes WHERE episode_file_id=? LIMIT 1",
                    [old.file_id],
                )
                .await?
                .next()
                .await?
                .is_some()
            {
                tx.rollback().await?;
                return Err(Error::conflict(
                    "target_changed",
                    "Old file acquired another association during retirement",
                ));
            }
            let _ = tx
                .execute(
                    "UPDATE episode_files SET path=? WHERE id=? AND path=?",
                    params![old.recovery_path()?, old.file_id, old.path.clone()],
                )
                .await?;
            tx.commit().await?;
        }
        // When a recycle bin is configured, move the verified recovery artifact into the bin.
        let settings = crate::recycle_bin::read(c, domain)
            .await
            .map_err(|_| Error::internal())?;
        if let Some(bin) = settings.path {
            let (p, o, cp) = (plan.clone(), old.clone(), checkpoint_dir);
            let recycle_id = format!("{opid}-{}", o.file_id);
            let _ = leased(lease, move || {
                move_artifact_to_bin(&p, &o, &cp, &bin, &recycle_id)
            })
            .await?;
        }
        stage.manual_retired_ids.push(old.file_id);
        checkpoint(c, opid, "committed", Some(stage)).await?;
    }
    Ok(())
}

/// Moves a verified private recovery artifact into the domain's recycle bin.
/// If the bin is unavailable or unwritable, retains the verified artifact and logs a warning
/// rather than losing bytes or failing the committed import.
fn move_artifact_to_bin(
    plan: &Plan,
    old: &OldFile,
    checkpoint: &fs::Retirement,
    bin: &str,
    recycle_id: &str,
) -> Result<bool> {
    plan.verify_original_root(old)?;
    let dir = old
        .recovery_directory(checkpoint)
        .map_err(|e| e.at(PathRole::Retirement))?;
    let present = match bin_fs::inspect_at(dir, "original".into()) {
        Ok(Source::Present(p)) => p,
        Ok(Source::Absent) => return Ok(true),
        Err(err) => {
            eprintln!(
                "event=manual_replacement_recycle_skipped code={} file_id={}",
                err.code(),
                old.file_id
            );
            return Ok(false);
        }
    };
    let digest = old.digest()?;
    let proof = match bin_fs::Verified::open(&present, digest) {
        Ok(v) => v,
        Err(err) => {
            eprintln!(
                "event=manual_replacement_recycle_skipped code={} file_id={}",
                err.code(),
                old.file_id
            );
            return Ok(false);
        }
    };
    let Ok((folders, leaf)) = crate::recycle_bin::deletion::layout(&plan.root, &old.path) else {
        return Ok(false);
    };
    let dest = match bin_fs::prepare_destination(bin, &folders, &leaf) {
        Ok(d) => d,
        Err(err) => {
            eprintln!(
                "event=manual_replacement_recycle_retained code={} file_id={}",
                err.code(),
                old.file_id
            );
            return Ok(false);
        }
    };
    match proof.move_into_bin(&present, &dest, recycle_id) {
        Ok(bin_fs::Moved::Copy { .. }) => {
            // Cross-device copy succeeded and is verified; remove the quarantined source.
            if let Ok(dir) = old.recovery_directory(checkpoint)
                && let Ok(Source::Present(live)) = bin_fs::inspect_at(dir, "original".into())
                && bin_fs::Verified::open(&live, digest).is_ok()
            {
                let _ = bin_fs::remove_verified(&live.dir, &live.name, &live.identity);
                let _ = live.dir.sync_all();
            }
            let _ = old.remove_recovery_directory(checkpoint);
            Ok(true)
        }
        Ok(bin_fs::Moved::Rename | bin_fs::Moved::Link) => {
            let _ = old.remove_recovery_directory(checkpoint);
            Ok(true)
        }
        Err(
            FsError::Exists | FsError::Denied | FsError::Missing | FsError::Io | FsError::Limit,
        ) => {
            eprintln!(
                "event=manual_replacement_recycle_retained file_id={}",
                old.file_id
            );
            Ok(false)
        }
        Err(err) => {
            eprintln!(
                "event=manual_replacement_recycle_retained code={} file_id={}",
                err.code(),
                old.file_id
            );
            Ok(false)
        }
    }
}
