//! Explicit durable title removal.
//!
//! Owner directory safety (root-folder, sibling-overlap, and symlink refusal) and active
//! dependency checks run before admitting a durable `library_removals` journal row.
//! For `delete_files`, the journal row commits BEFORE any filesystem effect; tracked files
//! retire through the recycle-bin-respecting deletion engine (never falling back to permanent
//! deletion on recycle failure), and an interrupted removal between file retirement and DB
//! commit finishes cleanly on worker startup/recovery without duplicating side effects or
//! losing historical receipts/operations.
use super::*;
use std::{future::Future, os::unix::fs::MetadataExt, time::Duration};

use crate::{
    import_lists::{exclusions, model::ExclusionInput},
    recycle_bin::deletion,
};
use rustix::fs::{self as rfs, AtFlags, FileType, Mode, OFlags};
use uuid::Uuid;

#[derive(Clone, Deserialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
pub struct RemovalOwner {
    pub id: i64,
    pub path: String,
    pub external_id: Option<i64>,
    pub file_count: i64,
}

#[derive(Deserialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
pub struct MembershipRemoval {
    pub delete_files: bool,
    #[ts(optional)]
    pub ids: Option<Vec<i64>>,
    #[ts(optional)]
    pub mode: Option<deletion::Mode>,
    #[ts(optional)]
    pub exclude: Option<bool>,
    #[ts(optional)]
    pub owners: Option<Vec<RemovalOwner>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct OwnerDirIdentity {
    dev: u64,
    ino: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    generation: Option<crate::rename::DirGeneration>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct RemovalSnapshot {
    file_ids: Vec<i64>,
    files: Vec<(i64, String)>,
    tag_ids: Vec<i64>,
}

#[derive(Debug, Clone)]
struct OwnerAdmission {
    id: i64,
    external_id: Option<i64>,
    incarnation: i64,
    title: String,
    year: Option<i64>,
    path: String,
    dir_identity: Option<OwnerDirIdentity>,
    file_count: i64,
    snapshot: RemovalSnapshot,
}

#[derive(Debug, Clone)]
struct JournalRow {
    id: Uuid,
    batch_id: Uuid,
    domain: Domain,
    owner_id: i64,
    external_id: Option<i64>,
    owner_incarnation: i64,
    owner_title: String,
    owner_year: Option<i64>,
    owner_path: String,
    owner_dir_identity: Option<OwnerDirIdentity>,
    recycle_bin_revision: i64,
    recycle_bin_path: Option<String>,
    requested_mode: String,
    file_deletion_mode: Option<deletion::Mode>,
    add_import_exclusion: bool,
    snapshot: RemovalSnapshot,
    state: String,
}

fn now() -> Result<i64> {
    crate::commands::now().map_err(|_| dependency())
}

fn normalize_owner_path(raw: &str) -> Result<String> {
    if raw.len() > 4096
        || !raw.starts_with('/')
        || raw.contains('\0')
        || raw.contains('\\')
        || raw.chars().any(char::is_control)
        || raw.split('/').any(|part| matches!(part, "." | ".."))
    {
        return Err(Error(
            StatusCode::CONFLICT,
            "owner_path_unsafe",
            "The library folder path is unsafe; nothing was removed",
        ));
    }
    let trimmed = raw.trim_end_matches('/');
    if trimmed.is_empty() {
        return Err(Error(
            StatusCode::CONFLICT,
            "owner_path_is_root",
            "Cannot remove the filesystem root; nothing was removed",
        ));
    }
    Ok(trimmed.to_owned())
}

/// Walks every path component of `owner_path` without following symlinks.
/// Refuses any symlinked component (parent or leaf) and any non-directory leaf.
/// Returns `Ok(None)` when the directory (or an ancestor) does not exist on disk.
fn inspect_owner_dir_blocking(owner_path: &str) -> Result<Option<OwnerDirIdentity>> {
    let normalized = normalize_owner_path(owner_path)?;
    let components: Vec<&str> = normalized.split('/').filter(|s| !s.is_empty()).collect();
    if components.is_empty() {
        return Err(Error(
            StatusCode::CONFLICT,
            "owner_path_is_root",
            "Cannot remove the filesystem root; nothing was removed",
        ));
    }
    let mut current: std::fs::File = rfs::open(
        "/",
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(|_| {
        Error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "filesystem_error",
            "Could not inspect library folder; nothing was removed",
        )
    })?
    .into();
    for (idx, part) in components.iter().enumerate() {
        let is_leaf = idx + 1 == components.len();
        match rfs::statat(&current, *part, AtFlags::SYMLINK_NOFOLLOW) {
            Err(rustix::io::Errno::NOENT) => return Ok(None),
            Err(rustix::io::Errno::LOOP | rustix::io::Errno::NOTDIR) => {
                return Err(Error(
                    StatusCode::CONFLICT,
                    "owner_path_symlink",
                    "The library folder path traverses a symbolic link or non-directory; nothing was removed",
                ));
            }
            Err(_) => {
                return Err(Error(
                    StatusCode::CONFLICT,
                    "owner_path_unsafe",
                    "Could not verify library folder safely; nothing was removed",
                ));
            }
            Ok(stat) => {
                let kind = FileType::from_raw_mode(stat.st_mode);
                if kind == FileType::Symlink {
                    return Err(Error(
                        StatusCode::CONFLICT,
                        "owner_path_symlink",
                        "Cannot remove a symlinked library folder; nothing was removed",
                    ));
                }
                if kind != FileType::Directory {
                    return Err(Error(
                        StatusCode::CONFLICT,
                        "owner_path_unsafe",
                        "The library folder path is not a directory; nothing was removed",
                    ));
                }
                let next: std::fs::File = rfs::openat(
                    &current,
                    *part,
                    OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                    Mode::empty(),
                )
                .map_err(|e| {
                    if matches!(e, rustix::io::Errno::LOOP | rustix::io::Errno::NOTDIR) {
                        Error(
                            StatusCode::CONFLICT,
                            "owner_path_symlink",
                            "Cannot remove a symlinked library folder; nothing was removed",
                        )
                    } else {
                        Error(
                            StatusCode::CONFLICT,
                            "owner_path_unsafe",
                            "Could not open library folder safely; nothing was removed",
                        )
                    }
                })?
                .into();
                if is_leaf {
                    let meta = next.metadata().map_err(|_| {
                        Error(
                            StatusCode::CONFLICT,
                            "owner_path_unsafe",
                            "Could not inspect library folder identity; nothing was removed",
                        )
                    })?;
                    let generation = crate::rename::DirGeneration::read(&next)
                        .ok()
                        .and_then(|g| g.proven());
                    return Ok(Some(OwnerDirIdentity {
                        dev: meta.dev(),
                        ino: meta.ino(),
                        generation,
                    }));
                }
                current = next;
            }
        }
    }
    Ok(None)
}

/// Removes the owner folder ONLY if it still matches the captured `(dev, ino)` identity,
/// traverses no symlinks, and is now completely empty. Non-empty folders and missing folders
/// are left alone without error so unrelated user files are never deleted blindly.
fn remove_empty_owner_dir_blocking(owner_path: &str, expected: &OwnerDirIdentity) {
    let Ok(normalized) = normalize_owner_path(owner_path) else {
        return;
    };
    let Some((parent_path, leaf)) = normalized.rsplit_once('/') else {
        return;
    };
    if leaf.is_empty() {
        return;
    }
    let parent_path = if parent_path.is_empty() {
        "/"
    } else {
        parent_path
    };
    let Ok(parent) = crate::import::filesystem_directory(std::path::Path::new(parent_path)) else {
        return;
    };
    let Ok(dir_fd) = rfs::openat(
        &parent,
        leaf,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    ) else {
        return;
    };
    let dir_file: std::fs::File = dir_fd.into();
    let Ok(meta) = dir_file.metadata() else {
        return;
    };
    if meta.dev() != expected.dev || meta.ino() != expected.ino {
        return;
    }
    drop(dir_file);
    let _ = rfs::unlinkat(&parent, leaf, AtFlags::REMOVEDIR);
    let _ = parent.sync_all();
}

async fn inspect_owner_dirs(paths: Vec<String>) -> Result<Vec<Option<OwnerDirIdentity>>> {
    tokio::task::spawn_blocking(move || {
        let mut out = Vec::with_capacity(paths.len());
        for p in paths {
            out.push(inspect_owner_dir_blocking(&p)?);
        }
        Ok(out)
    })
    .await
    .map_err(|_| {
        Error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "filesystem_worker_failed",
            "Library folder check failed",
        )
    })?
}

async fn validate_owner_path_db(
    c: &Connection,
    d: Domain,
    owner_id: i64,
    owner_path: &str,
) -> Result<()> {
    let normalized = normalize_owner_path(owner_path)?;
    // Refuse removing a configured root folder itself or any ancestor of a root folder.
    let is_root = c
        .query(
            "SELECT 1 FROM root_folders
             WHERE rtrim(path,'/')=?1
                OR substr(rtrim(path,'/')||'/',1,length(?1)+1)=?1||'/'
             LIMIT 1",
            [normalized.as_str()],
        )
        .await?
        .next()
        .await?
        .is_some();
    if is_root {
        return Err(Error(
            StatusCode::CONFLICT,
            "owner_path_is_root",
            "Cannot remove a library root folder; nothing was removed",
        ));
    }
    // Refuse overlapping sibling library owner paths in either domain.
    let overlaps = c
        .query(
            "SELECT 1 FROM (
                SELECT 'tv' AS media_type, id, rtrim(path,'/') AS p FROM series
                UNION ALL
                SELECT 'movies' AS media_type, id, rtrim(path,'/') AS p FROM movies
             ) o
             WHERE NOT (o.media_type=?1 AND o.id=?2)
               AND (o.p=?3
                    OR substr(o.p||'/',1,length(?3)+1)=?3||'/'
                    OR substr(?3||'/',1,length(o.p)+1)=o.p||'/')
             LIMIT 1",
            params![d.name(), owner_id, normalized],
        )
        .await?
        .next()
        .await?
        .is_some();
    if overlaps {
        return Err(Error(
            StatusCode::CONFLICT,
            "owner_path_overlap",
            "The library folder overlaps another library title; nothing was removed",
        ));
    }
    Ok(())
}

async fn owner_tags(c: &Connection, d: Domain, owner_id: i64) -> Result<Vec<i64>> {
    let (table, col) = if d == Domain::Tv {
        ("series_tags", "series_id")
    } else {
        ("movie_tags", "movie_id")
    };
    let mut rows = c
        .query(
            &format!("SELECT tag_id FROM {table} WHERE {col}=? ORDER BY tag_id"),
            [owner_id],
        )
        .await?;
    let mut tags = Vec::new();
    while let Some(row) = rows.next().await? {
        tags.push(row.get(0)?);
    }
    Ok(tags)
}

async fn owner_incarnation(c: &Connection, d: Domain, owner_id: i64) -> Result<Option<i64>> {
    Ok(c.query(
        "SELECT id FROM library_move_incarnations WHERE media_type=?1 AND owner_id=?2",
        params![d.name(), owner_id],
    )
    .await?
    .next()
    .await?
    .map(|r| r.get(0))
    .transpose()?)
}

async fn load_admissions(
    c: &Connection,
    d: Domain,
    selected: &[i64],
) -> Result<Vec<OwnerAdmission>> {
    let mut admissions = Vec::with_capacity(selected.len());
    for group in selected.chunks(MAX_IDS) {
        let items = fetch(
            c,
            d,
            &format!("r.id IN ({})", placeholders(group.len())),
            group.iter().copied().map(Value::Integer).collect(),
            "r.id",
            MAX_IDS as i64,
            0,
            false,
        )
        .await?;
        if items.len() != group.len() {
            return Err(missing());
        }
        let files = owned_files(c, d, group).await?;
        for item in items {
            let incarnation = owner_incarnation(c, d, item.id)
                .await?
                .ok_or_else(missing)?;
            let owner_files: Vec<(i64, String)> = files
                .iter()
                .filter(|(_, owner, _)| *owner == item.id)
                .map(|(fid, _, p)| (*fid, p.clone()))
                .collect();
            let file_ids: Vec<i64> = owner_files.iter().map(|(fid, _)| *fid).collect();
            let tag_ids = owner_tags(c, d, item.id).await?;
            admissions.push(OwnerAdmission {
                id: item.id,
                external_id: item.tvdb_id.or(item.tmdb_id),
                incarnation,
                title: item.title,
                year: item.year,
                path: item.path,
                dir_identity: None,
                file_count: item.statistics.file_count,
                snapshot: RemovalSnapshot {
                    file_ids,
                    files: owner_files,
                    tag_ids,
                },
            });
        }
    }
    Ok(admissions)
}

fn confirm_matches(admissions: &[OwnerAdmission], owners: &[RemovalOwner]) -> Result<()> {
    if admissions.len() != owners.len() {
        return Err(missing());
    }
    for item in admissions {
        if !owners.iter().any(|o| {
            o.id == item.id
                && o.path == item.path
                && o.external_id == item.external_id
                && o.file_count == item.file_count
        }) {
            return Err(Error(
                StatusCode::CONFLICT,
                "library_changed",
                "The library changed. Reload and confirm again.",
            ));
        }
    }
    Ok(())
}

async fn insert_journal_row(
    c: &Connection,
    batch_id: Uuid,
    d: Domain,
    item: &OwnerAdmission,
    bin: &crate::recycle_bin::Settings,
    requested_mode: &str,
    file_mode: Option<deletion::Mode>,
    exclude: bool,
    timestamp: i64,
) -> Result<Uuid> {
    let id = Uuid::new_v4();
    let dir_json = item
        .dir_identity
        .as_ref()
        .map(serde_json::to_string)
        .transpose()
        .map_err(|_| bad("Invalid owner directory identity"))?;
    let snapshot_json =
        serde_json::to_string(&item.snapshot).map_err(|_| bad("Invalid removal snapshot"))?;
    let file_mode_text = file_mode.map(|m| match m {
        deletion::Mode::Recycle => "recycle",
        deletion::Mode::Permanent => "permanent",
    });
    c.execute(
        "INSERT INTO library_removals(
            id,batch_id,media_type,owner_id,external_id,owner_incarnation,
            owner_title,owner_year,owner_path,owner_dir_identity_json,
            recycle_bin_revision,recycle_bin_path,requested_mode,file_deletion_mode,
            add_import_exclusion,snapshot_json,state,created_at,updated_at
         ) VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,'admitted',?,?)",
        params![
            id.to_string(),
            batch_id.to_string(),
            d.name(),
            item.id,
            item.external_id,
            item.incarnation,
            item.title.clone(),
            item.year,
            item.path.clone(),
            dir_json,
            bin.revision,
            bin.path.clone(),
            requested_mode,
            file_mode_text,
            i64::from(exclude),
            snapshot_json,
            timestamp,
            timestamp
        ],
    )
    .await
    .map_err(storage)?;
    Ok(id)
}

async fn read_journal_row(c: &Connection, id: Uuid) -> Result<Option<JournalRow>> {
    let Some(row) = c
        .query(
            "SELECT id,batch_id,media_type,owner_id,external_id,owner_incarnation,
                    owner_title,owner_year,owner_path,owner_dir_identity_json,
                    recycle_bin_revision,recycle_bin_path,requested_mode,file_deletion_mode,
                    add_import_exclusion,snapshot_json,state
             FROM library_removals WHERE id=?",
            [id.to_string()],
        )
        .await?
        .next()
        .await?
    else {
        return Ok(None);
    };
    let domain = Domain::parse(&row.get::<String>(2)?).map_err(|_| dependency())?;
    let owner_dir_identity = row
        .get::<Option<String>>(9)?
        .map(|s| serde_json::from_str(&s).map_err(|_| dependency()))
        .transpose()?;
    let file_deletion_mode = match row.get::<Option<String>>(13)?.as_deref() {
        None => None,
        Some("recycle") => Some(deletion::Mode::Recycle),
        Some("permanent") => Some(deletion::Mode::Permanent),
        Some(_) => return Err(dependency()),
    };
    let snapshot: RemovalSnapshot =
        serde_json::from_str(&row.get::<String>(15)?).map_err(|_| dependency())?;
    Ok(Some(JournalRow {
        id: Uuid::parse_str(&row.get::<String>(0)?).map_err(|_| dependency())?,
        batch_id: Uuid::parse_str(&row.get::<String>(1)?).map_err(|_| dependency())?,
        domain,
        owner_id: row.get(3)?,
        external_id: row.get(4)?,
        owner_incarnation: row.get(5)?,
        owner_title: row.get(6)?,
        owner_year: row.get(7)?,
        owner_path: row.get(8)?,
        owner_dir_identity,
        recycle_bin_revision: row.get(10)?,
        recycle_bin_path: row.get(11)?,
        requested_mode: row.get(12)?,
        file_deletion_mode,
        add_import_exclusion: row.get::<i64>(14)? == 1,
        snapshot,
        state: row.get(16)?,
    }))
}

fn sanitize_error_code(code: &str) -> &str {
    if !code.is_empty()
        && code.len() <= 64
        && code
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
    {
        code
    } else {
        "library_removal_failed"
    }
}

async fn mark_failed(db: &Database, id: Uuid, code: &str, message: &str) {
    let Ok(c) = db.connect().await else {
        return;
    };
    let Ok(ts) = now() else {
        return;
    };
    let msg: String = message.chars().take(1024).collect();
    let _ = c
        .execute(
            "UPDATE library_removals
             SET state='failed',error_code=?1,error_message=?2,updated_at=max(updated_at,?3),completed_at=?3
             WHERE id=?4 AND state IN ('admitted','deleting_files','committing')",
            params![sanitize_error_code(code), msg, ts, id.to_string()],
        )
        .await;
}

/// Cancels an admitted removal BEFORE any filesystem or DB effect begins.
/// Refuses cancellation once the removal has entered `deleting_files` or `committing`.
#[allow(dead_code)]
pub(crate) async fn cancel_admitted(db: &Database, id: Uuid) -> Result<()> {
    let c = db.connect().await?;
    let tx = c
        .transaction_with_behavior(libsql::TransactionBehavior::Immediate)
        .await?;
    let Some(row) = read_journal_row(&tx, id).await? else {
        tx.rollback().await?;
        return Err(missing());
    };
    if row.state == "cancelled" {
        tx.commit().await?;
        return Ok(());
    }
    if row.state != "admitted" {
        tx.rollback().await?;
        return Err(Error(
            StatusCode::CONFLICT,
            "removal_already_started",
            "Cannot cancel a library removal after effects have started",
        ));
    }
    let ts = now()?;
    let changed = tx
        .execute(
            "UPDATE library_removals
             SET state='cancelled',error_code=NULL,error_message=NULL,updated_at=max(updated_at,?1),completed_at=?1
             WHERE id=?2 AND state='admitted'",
            params![ts, id.to_string()],
        )
        .await?;
    if changed != 1 {
        tx.rollback().await?;
        return Err(Error(
            StatusCode::CONFLICT,
            "removal_already_started",
            "Cannot cancel a library removal after effects have started",
        ));
    }
    tx.commit().await.map_err(storage)
}

pub(super) async fn handle(
    State(ctx): State<Context>,
    path: Option<Path<String>>,
    query: RawQuery,
    b: std::result::Result<Json<MembershipRemoval>, JsonRejection>,
) -> Result<StatusCode> {
    no_query(query)?;
    let request = body(b)?;
    if request.delete_files != request.mode.is_some() {
        return Err(bad("Explicit file deletion requires a matching mode"));
    }
    let selected = match (path, request.ids) {
        (Some(Path(id)), None) => vec![id.parse().map_err(|_| bad("Invalid library id"))?],
        (None, Some(ids)) => ids,
        _ => return Err(bad("Supply either one path ID or a bulk list of IDs")),
    };
    let exclude = request.exclude.unwrap_or(false);
    let Some(owners) = request.owners else {
        if request.delete_files || exclude {
            return Err(bad("Confirm the selected library titles"));
        }
        let selected = ids(selected)?;
        remove_keep_files(&ctx.db, ctx.domain, &selected, None, false).await?;
        return Ok(StatusCode::NO_CONTENT);
    };
    let selected = ids(selected)?;
    if !owners.iter().map(|o| o.id).eq(selected.iter().copied()) {
        return Err(bad("Confirm each selected title once"));
    }
    let d = ctx.domain;
    if let Some(mode) = request.mode {
        let removal_ids = admit_delete_files(
            &ctx.db,
            d,
            &selected,
            Some(&owners),
            Some(mode),
            exclude,
            true,
        )
        .await?;
        let db = ctx.db.clone();
        owned(async move {
            for removal_id in removal_ids {
                execute_removal(&db, removal_id, false, false).await?;
            }
            Ok(())
        })
        .await?;
    } else {
        remove_keep_files(&ctx.db, d, &selected, Some(&owners), exclude).await?;
    }
    Ok(StatusCode::NO_CONTENT)
}

/// Keeps going when the client disconnects: a title whose files are half deleted must not wait
/// for somebody to notice.
async fn owned(work: impl Future<Output = Result<()>> + Send + 'static) -> Result<()> {
    tokio::spawn(work).await.map_err(|_| dependency())?
}

/// How long a removal waits for another file operation to finish. Confirmed removals only wait once
/// they have deleted files: before that, the user can simply try again.
const FILE_PERMIT_WAIT: Duration = Duration::from_secs(30);

async fn remove_keep_files(
    db: &Database,
    d: Domain,
    selected: &[i64],
    confirmed: Option<&[RemovalOwner]>,
    exclude: bool,
) -> Result<()> {
    // 1. Inspect current owners and validate their directories off the async executor.
    let initial = {
        let c = db.connect().await?;
        load_admissions(&c, d, selected).await?
    };
    let dir_identities =
        inspect_owner_dirs(initial.iter().map(|a| a.path.clone()).collect()).await?;
    let dir_map: BTreeMap<i64, Option<OwnerDirIdentity>> =
        initial.iter().map(|a| a.id).zip(dir_identities).collect();

    // 2. Atomically validate, journal, exclude, reset list provenance, remove, and complete.
    let c = db.connect().await?;
    let tx = c
        .transaction_with_behavior(libsql::TransactionBehavior::Immediate)
        .await?;
    let batch_id = Uuid::new_v4();
    let outcome: Result<()> = async {
        let mut admissions = load_admissions(&tx, d, selected).await?;
        if let Some(owners) = confirmed {
            confirm_matches(&admissions, owners)?;
        }
        let bin = crate::recycle_bin::read(&tx, d)
            .await
            .map_err(|e| Error(e.0, e.1, e.2))?;
        let ts = now()?;
        let mut removal_ids = Vec::with_capacity(admissions.len());
        for item in &mut admissions {
            validate_owner_path_db(&tx, d, item.id, &item.path).await?;
            item.dir_identity = dir_map.get(&item.id).cloned().flatten();
            if exclude && item.external_id.is_none() {
                return Err(bad("Cannot exclude a title without an external ID"));
            }
            let rid = insert_journal_row(
                &tx,
                batch_id,
                d,
                item,
                &bin,
                "keep_files",
                None,
                exclude,
                ts,
            )
            .await?;
            tx.execute(
                "UPDATE library_removals SET state='committing',updated_at=?1 WHERE id=?2",
                params![ts, rid.to_string()],
            )
            .await
            .map_err(storage)?;
            removal_ids.push((rid, item.clone()));
        }
        for (_, item) in &removal_ids {
            if exclude {
                let external_id = item
                    .external_id
                    .ok_or_else(|| bad("Cannot exclude a title without an external ID"))?;
                let input = ExclusionInput {
                    media_type: d,
                    external_id,
                    title: item.title.clone(),
                    year: item.year,
                };
                exclusions::add_in(&tx, &input).await.map_err(|e| {
                    Error(
                        e.status,
                        e.code,
                        "Could not save the import-list exclusion",
                    )
                })?;
            }
        }
        for group in selected.chunks(MAX_IDS) {
            remove_in_tx(&tx, d, group, None, Some(&batch_id.to_string())).await?;
        }
        for (rid, _) in removal_ids {
            tx.execute(
                "UPDATE library_removals SET state='completed',error_code=NULL,error_message=NULL,updated_at=?1,completed_at=?1 WHERE id=?2",
                params![ts, rid.to_string()],
            )
            .await
            .map_err(storage)?;
        }
        Ok(())
    }
    .await;
    match outcome {
        Ok(()) => tx.commit().await.map_err(storage),
        Err(error) => {
            tx.rollback().await?;
            Err(error)
        }
    }
}

/// Validates every selected owner (directory safety, recycle bin mode, confirmation,
/// dependencies, and FK removability via rolled-back SAVEPOINT) and persists durable
/// `library_removals` rows BEFORE any filesystem effect happens.
async fn admit_delete_files(
    db: &Database,
    d: Domain,
    selected: &[i64],
    confirmed: Option<&[RemovalOwner]>,
    explicit_mode: Option<deletion::Mode>,
    exclude: bool,
    require_files: bool,
) -> Result<Vec<Uuid>> {
    // 1. Inspect current owners & validate owner directories off the async executor.
    let initial = {
        let c = db.connect().await?;
        load_admissions(&c, d, selected).await?
    };
    let dir_identities =
        inspect_owner_dirs(initial.iter().map(|a| a.path.clone()).collect()).await?;
    let dir_map: BTreeMap<i64, Option<OwnerDirIdentity>> =
        initial.iter().map(|a| a.id).zip(dir_identities).collect();

    // 2. All-or-none preflight + durable admission transaction.
    let c = db.connect().await?;
    let tx = c
        .transaction_with_behavior(libsql::TransactionBehavior::Immediate)
        .await?;
    let batch_id = Uuid::new_v4();
    let outcome: Result<Vec<Uuid>> = async {
        let mut admissions = load_admissions(&tx, d, selected).await?;
        if let Some(owners) = confirmed {
            confirm_matches(&admissions, owners)?;
        }
        let bin = crate::recycle_bin::read(&tx, d)
            .await
            .map_err(|e| Error(e.0, e.1, e.2))?;
        let mode = match (explicit_mode, &bin.path) {
            (Some(deletion::Mode::Recycle), None) => {
                return Err(Error(
                    StatusCode::CONFLICT,
                    "recycle_bin_not_configured",
                    "No recycle bin is configured; confirm permanent deletion instead",
                ));
            }
            (Some(deletion::Mode::Permanent), Some(_)) => {
                return Err(Error(
                    StatusCode::CONFLICT,
                    "recycle_bin_configured",
                    "A recycle bin is configured; files are recycled, not permanently deleted",
                ));
            }
            (Some(m), _) => m,
            (None, Some(_)) => deletion::Mode::Recycle,
            (None, None) => deletion::Mode::Permanent,
        };
        let mut total_files = 0usize;
        for item in &mut admissions {
            validate_owner_path_db(&tx, d, item.id, &item.path).await?;
            item.dir_identity = dir_map.get(&item.id).cloned().flatten();
            if exclude && item.external_id.is_none() {
                return Err(bad("Cannot exclude a title without an external ID"));
            }
            total_files += item.snapshot.file_ids.len();
        }
        if require_files && total_files == 0 {
            return Err(bad("No files to delete. Choose keep files."));
        }
        // Exercise every dependency, exclusion, and FK constraint before admitting any effect.
        tx.execute("SAVEPOINT owner_removal_preflight", ()).await?;
        let preflight: Result<()> = async {
            if exclude {
                for item in &admissions {
                    let external_id = item
                        .external_id
                        .ok_or_else(|| bad("Cannot exclude a title without an external ID"))?;
                    exclusions::add_in(
                        &tx,
                        &ExclusionInput {
                            media_type: d,
                            external_id,
                            title: item.title.clone(),
                            year: item.year,
                        },
                    )
                    .await
                    .map_err(|e| {
                        Error(e.status, e.code, "Could not save the import-list exclusion")
                    })?;
                }
            }
            for group in selected.chunks(MAX_IDS) {
                remove_in_tx(&tx, d, group, None, None).await?;
            }
            Ok(())
        }
        .await;
        tx.execute("ROLLBACK TO owner_removal_preflight", ())
            .await?;
        tx.execute("RELEASE owner_removal_preflight", ()).await?;
        preflight?;

        let ts = now()?;
        let mut removal_ids = Vec::with_capacity(admissions.len());
        for item in &admissions {
            let rid = insert_journal_row(
                &tx,
                batch_id,
                d,
                item,
                &bin,
                "delete_files",
                Some(mode),
                exclude,
                ts,
            )
            .await?;
            removal_ids.push(rid);
        }
        Ok(removal_ids)
    }
    .await;
    match outcome {
        Ok(removal_ids) => {
            tx.commit().await.map_err(storage)?;
            Ok(removal_ids)
        }
        Err(error) => {
            tx.rollback().await?;
            Err(error)
        }
    }
}

/// Executes or recovers one durable `library_removals` row from its persisted state.
/// Idempotent on `completed` and `cancelled` rows.
async fn execute_removal(
    db: &Arc<Database>,
    removal_id: Uuid,
    wait_for_permit: bool,
    recovering: bool,
) -> Result<()> {
    let Some(mut row) = ({
        let c = db.connect().await?;
        read_journal_row(&c, removal_id).await?
    }) else {
        return Ok(());
    };
    if matches!(row.state.as_str(), "completed" | "cancelled") {
        return Ok(());
    }
    if row.state == "failed" {
        return Err(Error(
            StatusCode::CONFLICT,
            "library_removal_failed",
            "The library removal previously failed",
        ));
    }

    // 1. Transition admitted -> deleting_files (or committing for keep_files).
    if row.state == "admitted" {
        // Re-verify owner directory safety before touching anything on disk.
        let path_for_check = row.owner_path.clone();
        let observed_dir = match inspect_owner_dirs(vec![path_for_check]).await {
            Ok(mut v) => v.pop().flatten(),
            Err(e) => {
                mark_failed(db, removal_id, e.1, e.2).await;
                return Err(e);
            }
        };
        if let (Some(expected), Some(current)) = (&row.owner_dir_identity, &observed_dir)
            && (expected.dev != current.dev || expected.ino != current.ino)
        {
            let e = Error(
                StatusCode::CONFLICT,
                "owner_folder_changed",
                "The library folder identity changed before removal; nothing was deleted",
            );
            mark_failed(db, removal_id, e.1, e.2).await;
            return Err(e);
        }
        let c = db.connect().await?;
        let tx = c
            .transaction_with_behavior(libsql::TransactionBehavior::Immediate)
            .await?;
        let Some(latest) = read_journal_row(&tx, removal_id).await? else {
            tx.rollback().await?;
            return Ok(());
        };
        if matches!(latest.state.as_str(), "completed" | "cancelled") {
            tx.rollback().await?;
            return Ok(());
        }
        if latest.state == "admitted" {
            let live_inc = owner_incarnation(&tx, row.domain, row.owner_id).await?;
            if live_inc != Some(row.owner_incarnation) {
                let ts = now()?;
                tx.execute(
                    "UPDATE library_removals SET state='failed',error_code='owner_changed',error_message='The library title changed before removal',updated_at=max(updated_at,?1),completed_at=?1 WHERE id=?2",
                    params![ts, removal_id.to_string()],
                )
                .await?;
                tx.commit().await.map_err(storage)?;
                return Err(Error(
                    StatusCode::CONFLICT,
                    "owner_changed",
                    "The library title changed before removal",
                ));
            }
            if row.requested_mode == "delete_files" {
                let bin = crate::recycle_bin::read(&tx, row.domain)
                    .await
                    .map_err(|e| Error(e.0, e.1, e.2))?;
                if bin.revision != row.recycle_bin_revision || bin.path != row.recycle_bin_path {
                    let ts = now()?;
                    tx.execute(
                        "UPDATE library_removals SET state='failed',error_code='recycle_bin_changed',error_message='Recycle bin settings changed before removal; nothing was deleted',updated_at=max(updated_at,?1),completed_at=?1 WHERE id=?2",
                        params![ts, removal_id.to_string()],
                    )
                    .await?;
                    tx.commit().await.map_err(storage)?;
                    return Err(Error(
                        StatusCode::CONFLICT,
                        "recycle_bin_changed",
                        "Recycle bin settings changed before removal; nothing was deleted",
                    ));
                }
            }
            let next_state = if row.requested_mode == "delete_files" {
                "deleting_files"
            } else {
                "committing"
            };
            let ts = now()?;
            tx.execute(
                "UPDATE library_removals SET state=?1,updated_at=max(updated_at,?2) WHERE id=?3 AND state='admitted'",
                params![next_state, ts, removal_id.to_string()],
            )
            .await
            .map_err(storage)?;
            tx.commit().await.map_err(storage)?;
            row.state = next_state.to_owned();
        } else {
            tx.rollback().await?;
            row = latest;
        }
    }

    // 2. Tracked file retirement phase (never falls back to permanent deletion on recycle failure).
    if row.state == "deleting_files" {
        let mode = row.file_deletion_mode.ok_or_else(dependency)?;
        let snapshot_ids: BTreeSet<i64> = row.snapshot.file_ids.iter().copied().collect();
        let remaining_files = {
            let c = db.connect().await?;
            let current = owned_files(&c, row.domain, &[row.owner_id]).await?;
            if current
                .iter()
                .any(|(fid, _, _)| !snapshot_ids.contains(fid))
            {
                let e = Error(
                    StatusCode::CONFLICT,
                    "library_files_changed",
                    "New files were imported while removing this title; reload and retry",
                );
                mark_failed(db, removal_id, e.1, e.2).await;
                return Err(e);
            }
            current
        };
        if !remaining_files.is_empty() {
            // Re-verify recycle bin revision/path has not changed before touching disk.
            let bin_matches = {
                let c = db.connect().await?;
                let bin = crate::recycle_bin::read(&c, row.domain)
                    .await
                    .map_err(|e| Error(e.0, e.1, e.2))?;
                bin.revision == row.recycle_bin_revision && bin.path == row.recycle_bin_path
            };
            if !bin_matches {
                let e = Error(
                    StatusCode::CONFLICT,
                    "recycle_bin_changed",
                    "Recycle bin settings changed during removal; nothing more was deleted",
                );
                mark_failed(db, removal_id, e.1, e.2).await;
                return Err(e);
            }
            if let Err(err) = delete_owned(
                db,
                row.domain,
                &[row.owner_id],
                remaining_files,
                mode,
                wait_for_permit || recovering,
            )
            .await
            {
                // During background recovery, keep `deleting_files` active on transient permit contention.
                if !(recovering && err.1 == "import_busy") {
                    mark_failed(db, removal_id, err.1, err.2).await;
                }
                return Err(err);
            }
        }
        // Best-effort safe removal of the now-empty owner directory when its identity still matches.
        if let Some(expected_dir) = row.owner_dir_identity.clone() {
            let owner_path = row.owner_path.clone();
            let _ = tokio::task::spawn_blocking(move || {
                remove_empty_owner_dir_blocking(&owner_path, &expected_dir);
            })
            .await;
        }
        let c = db.connect().await?;
        let ts = now()?;
        c.execute(
            "UPDATE library_removals SET state='committing',updated_at=max(updated_at,?1) WHERE id=?2 AND state='deleting_files'",
            params![ts, removal_id.to_string()],
        )
        .await
        .map_err(storage)?;
        row.state = "committing".to_owned();
    }

    // 3. Atomic DB commit of membership retirement, optional exclusion, list provenance, and completion.
    if row.state == "committing" {
        commit_journaled(db, removal_id, recovering).await?;
    }
    Ok(())
}

async fn commit_journaled(db: &Database, removal_id: Uuid, recovering: bool) -> Result<()> {
    let c = db.connect().await?;
    let tx = c
        .transaction_with_behavior(libsql::TransactionBehavior::Immediate)
        .await?;
    let outcome: Result<()> = async {
        let Some(row) = read_journal_row(&tx, removal_id).await? else {
            return Ok(());
        };
        if matches!(row.state.as_str(), "completed" | "cancelled") {
            return Ok(());
        }
        if row.state != "committing" {
            return Err(dependency());
        }
        let ts = now()?;
        let live_inc = owner_incarnation(&tx, row.domain, row.owner_id).await?;
        if let Some(inc) = live_inc {
            if inc != row.owner_incarnation {
                return Err(Error(
                    StatusCode::CONFLICT,
                    "owner_incarnation_changed",
                    "The library title incarnation changed before commit",
                ));
            }
            if row.add_import_exclusion {
                let external_id = row
                    .external_id
                    .ok_or_else(|| bad("Cannot exclude a title without an external ID"))?;
                exclusions::add_in(
                    &tx,
                    &ExclusionInput {
                        media_type: row.domain,
                        external_id,
                        title: row.owner_title.clone(),
                        year: row.owner_year,
                    },
                )
                .await
                .map_err(|e| {
                    Error(
                        e.status,
                        e.code,
                        "Could not save the import-list exclusion",
                    )
                })?;
            }
            let deleted_files =
                row.requested_mode == "delete_files" && !row.snapshot.file_ids.is_empty();
            let watermark = if deleted_files {
                Some(
                    tx.query(
                        "SELECT coalesce(max(sequence),0) FROM notification_events",
                        (),
                    )
                    .await?
                    .next()
                    .await?
                    .ok_or_else(dependency)?
                    .get::<i64>(0)?,
                )
            } else {
                None
            };
            remove_in_tx(
                &tx,
                row.domain,
                &[row.owner_id],
                Some(&row.id.to_string()),
                Some(&row.batch_id.to_string()),
            )
            .await?;
            if let Some(after) = watermark {
                tx.execute(
                    "UPDATE notification_events SET payload_json=json_set(payload_json,'$.deleted_files',1)
                     WHERE sequence>?1 AND kind='delete' AND scope=?2 AND subject_id=?3",
                    params![after, row.domain.name(), row.owner_id],
                )
                .await?;
            }
        } else {
            // Owner row already vanished before commit; still ensure exclusion & list provenance settle idempotently.
            if row.add_import_exclusion
                && let Some(external_id) = row.external_id
            {
                exclusions::add_in(
                    &tx,
                    &ExclusionInput {
                        media_type: row.domain,
                        external_id,
                        title: row.owner_title.clone(),
                        year: row.owner_year,
                    },
                )
                .await
                .map_err(|e| {
                    Error(
                        e.status,
                        e.code,
                        "Could not save the import-list exclusion",
                    )
                })?;
            }
            tx.execute(
                "UPDATE import_list_items SET library_id=NULL
                 WHERE library_id=?1 AND list_id IN (SELECT id FROM import_lists WHERE media_type=?2)",
                params![row.owner_id, row.domain.name()],
            )
            .await?;
        }
        tx.execute(
            "UPDATE library_removals
             SET state='completed',error_code=NULL,error_message=NULL,updated_at=max(updated_at,?1),completed_at=?1
             WHERE id=?2 AND state='committing'",
            params![ts, removal_id.to_string()],
        )
        .await
        .map_err(storage)?;
        Ok(())
    }
    .await;
    match outcome {
        Ok(()) => tx.commit().await.map_err(storage),
        Err(error) => {
            tx.rollback().await?;
            if !(recovering && error.1 == "library_in_use") {
                mark_failed(db, removal_id, error.1, error.2).await;
            }
            Err(error)
        }
    }
}

/// Startup reconciliation hook called by the command worker after `file_deletions::startup`.
/// Resumes any interrupted durable `library_removals` rows so crashes between file deletion
/// and DB commit finish cleanly without duplicating effects.
pub(crate) async fn startup(db: &Arc<Database>) -> std::result::Result<(), crate::commands::Error> {
    let ids = {
        let c = crate::commands::connection(db).await?;
        let mut rows = c
            .query(
                "SELECT id FROM library_removals
                 WHERE state IN ('admitted','deleting_files','committing')
                 ORDER BY CASE state WHEN 'committing' THEN 0 WHEN 'deleting_files' THEN 1 ELSE 2 END, created_at, id
                 LIMIT 64",
                (),
            )
            .await?;
        let mut out = Vec::new();
        while let Some(r) = rows.next().await? {
            let raw: String = r.get(0)?;
            if let Ok(id) = Uuid::parse_str(&raw) {
                out.push(id);
            }
        }
        out
    };
    for id in ids {
        if let Err(err) = execute_removal(db, id, true, true).await {
            eprintln!(
                "event=library_removal_startup_recovery_error removal_id={id} code={}",
                err.1
            );
        }
    }
    Ok(())
}

/// Per-step follow-up reconciliation hook for the command worker. Fast no-op when idle.
pub(crate) async fn recover_due(
    db: &Arc<Database>,
) -> std::result::Result<bool, crate::commands::Error> {
    let next_id = {
        let c = crate::commands::connection(db).await?;
        c.query(
            "SELECT id FROM library_removals
             WHERE state IN ('admitted','deleting_files','committing')
             ORDER BY CASE state WHEN 'committing' THEN 0 WHEN 'deleting_files' THEN 1 ELSE 2 END, created_at, id
             LIMIT 1",
            (),
        )
        .await?
        .next()
        .await?
        .and_then(|r| r.get::<String>(0).ok())
        .and_then(|s| Uuid::parse_str(&s).ok())
    };
    let Some(id) = next_id else {
        return Ok(false);
    };
    match execute_removal(db, id, true, true).await {
        Ok(()) => Ok(true),
        Err(err) if err.1 == "import_busy" || err.1 == "library_in_use" => Ok(false),
        Err(err) => {
            eprintln!(
                "event=library_removal_recovery_error removal_id={id} code={}",
                err.1
            );
            Ok(true)
        }
    }
}

/// Deletes the files in batches the deletion service accepts. Each batch first checks that the
/// titles own exactly the files still left, so nothing imported meanwhile is deleted unseen.
async fn delete_owned(
    db: &Arc<Database>,
    d: Domain,
    selected: &[i64],
    files: Vec<OwnedFile>,
    mode: deletion::Mode,
    mut started: bool,
) -> Result<()> {
    for first in (0..files.len()).step_by(deletion::MAX_DELETE_IDS) {
        let left = &files[first..];
        let batch: Vec<_> = left
            .iter()
            .take(deletion::MAX_DELETE_IDS)
            .map(|file| file.0)
            .collect();
        let deadline = tokio::time::Instant::now() + FILE_PERMIT_WAIT;
        loop {
            let (scope, left) = (selected.to_vec(), left.to_vec());
            let guard: deletion::Precondition = Box::new(move |c| {
                Box::pin(async move {
                    let current = owned_files(c, d, &scope)
                        .await
                        .map_err(|e| crate::recycle_bin::Error(e.0, e.1, e.2))?;
                    Ok((current != left).then_some("library_files_changed"))
                })
            });
            match deletion::delete_files_if(db.clone(), d, batch.clone(), mode, Some(guard)).await {
                Ok(_) => break,
                Err(e)
                    if started
                        && e.1 == "import_busy"
                        && tokio::time::Instant::now() < deadline =>
                {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
                Err(e) => return Err(Error(e.0, e.1, e.2)),
            }
        }
        started = true;
    }
    Ok(())
}

/// Removes any number of titles for a client that names only their IDs. Without file deletion
/// they go together or not at all. With it, every title is checked and journaled first, then
/// retired through the durable journal so files go to the recycle bin when one is configured.
pub(crate) async fn remove_titles(
    db: &Arc<Database>,
    d: Domain,
    selected: BTreeSet<i64>,
    delete_files: bool,
    exclude: bool,
) -> Result<()> {
    let selected: Vec<_> = selected.into_iter().collect();
    if selected.first().is_none_or(|id| *id <= 0) {
        return Err(bad("Expected distinct positive ids"));
    }
    if !delete_files {
        return remove_keep_files(db, d, &selected, None, exclude).await;
    }
    let removal_ids = admit_delete_files(db, d, &selected, None, None, exclude, false).await?;
    let db = db.clone();
    owned(async move {
        for removal_id in removal_ids {
            // V3 clients do not try again, so an import of another title must not refuse them.
            execute_removal(&db, removal_id, true, false).await?;
        }
        Ok(())
    })
    .await
}

/// A file's ID, its title's ID and its path.
type OwnedFile = (i64, i64, String);

async fn owned_files(c: &Connection, d: Domain, selected: &[i64]) -> Result<Vec<OwnedFile>> {
    let table = if d == Domain::Tv {
        "episode_files"
    } else {
        "movie_files"
    };
    let owner = d.target();
    let mut rows = c
        .query(
            &format!(
                "SELECT f.id,f.{owner},f.path FROM {table} f WHERE f.{owner} IN ({}) AND {} ORDER BY f.id",
                placeholders(selected.len()),
                crate::media_files::active_file_sql(d.name())
            ),
            libsql::params_from_iter(selected.iter().copied()),
        )
        .await?;
    let mut files = Vec::new();
    while let Some(row) = rows.next().await? {
        files.push((row.get(0)?, row.get(1)?, row.get(2)?));
    }
    Ok(files)
}

fn dependency() -> Error {
    in_use("Something in the library still depends on this title. Reload and try again.")
}

fn in_use(message: &'static str) -> Error {
    Error(StatusCode::CONFLICT, "library_in_use", message)
}

/// The first work still running for a guarded title, as the reason shown to the user.
fn busy(kind: &str) -> Error {
    in_use(match kind {
        "refresh" => "This title is being refreshed. Wait for it to finish, then remove it.",
        "rescan" => {
            "The files of this title are being rescanned. Wait for it to finish, then remove it."
        }
        "rename" => {
            "The files of this title are being renamed. Wait for it to finish, then remove it."
        }
        "move" => {
            "The folder of this title is being moved. Wait for the move to finish or settle it, then remove the title."
        }
        "search" => {
            "A search for this title is still running. Wait for it to finish or cancel it, then remove the title."
        }
        "delete" => {
            "A file of this title is still being deleted. Wait for it to finish, then remove the title."
        }
        "grab" => {
            "A release for this title is being sent to a download client. Wait for it to finish, then remove the title."
        }
        "import" => {
            "An import for this title has not finished. Wait for it, or retry it if it stopped with an error, then remove the title."
        }
        _ => return dependency(),
    })
}

fn storage(error: libsql::Error) -> Error {
    // Primary SQLITE_CONSTRAINT includes extended FK and trigger constraints.
    const CONSTRAINT: i32 = 19;
    match error {
        libsql::Error::SqliteFailure(code, _) if code & 0xff == CONSTRAINT => dependency(),
        libsql::Error::RemoteSqliteFailure(code, _, _) if code & 0xff == CONSTRAINT => dependency(),
        other => other.into(),
    }
}

async fn remove_in_tx(
    c: &Connection,
    d: Domain,
    selected: &[i64],
    active_removal_id: Option<&str>,
    active_batch_id: Option<&str>,
) -> Result<()> {
    let enabled = c
        .query("PRAGMA foreign_keys", ())
        .await?
        .next()
        .await?
        .ok_or_else(dependency)?;
    if enabled.get::<i64>(0)? != 1 {
        return Err(dependency());
    }
    // Even a DB modified by a foreign-key-disabled writer cannot broaden
    // the selection with stale guard rows.
    if c.query("SELECT 1 FROM membership_removal_guard LIMIT 1", ())
        .await?
        .next()
        .await?
        .is_some()
    {
        return Err(dependency());
    }
    let media = d.name();
    let owner = d.target();
    let table = d.table();
    let (files, ref_column) = if d == Domain::Tv {
        ("episode_files", "episode_file_id")
    } else {
        ("movie_files", "movie_file_id")
    };
    let json = serde_json::to_string(selected).map_err(|_| bad("Invalid membership selection"))?;
    let count=c.execute(&format!("INSERT INTO membership_removal_guard(media_type,owner_id) SELECT ?,id FROM {table} WHERE id IN (SELECT value FROM json_each(?))"),params![media,json]).await?;
    if count != selected.len() as u64 {
        return Err(missing());
    }
    let owners = "SELECT owner_id FROM membership_removal_guard";
    let search = if d == Domain::Tv {
        "s.requested_episode_id IN (SELECT id FROM episodes WHERE series_id IN (SELECT owner_id FROM membership_removal_guard)) OR s.id IN (SELECT command_id FROM wanted_tv_scopes WHERE series_id IN (SELECT owner_id FROM membership_removal_guard))"
    } else {
        "s.requested_movie_id IN (SELECT owner_id FROM membership_removal_guard)"
    };
    let import_target = if d == Domain::Tv {
        "o.episode_id IN (SELECT id FROM episodes WHERE series_id IN (SELECT owner_id FROM membership_removal_guard))"
    } else {
        "o.movie_id IN (SELECT owner_id FROM membership_removal_guard)"
    };
    let series_file_delete_clause = if d == Domain::Tv {
        "UNION ALL SELECT 'delete' FROM series_file_delete_commands WHERE series_id IN (SELECT owner_id FROM membership_removal_guard) AND status IN ('queued','running','retry_wait')"
    } else {
        ""
    };
    // Records of finished work keep the IDs of what they were about and never hold a title.
    // Only work that still needs the live rows does, and none of it is tied by a foreign key.
    let active = "('queued','running','retry_wait')";
    let dependencies = format!(
        "SELECT 'refresh' FROM metadata_refresh_commands WHERE {owner} IN ({owners}) AND status IN {active}
      UNION ALL SELECT 'move' FROM moving_owners WHERE media_type=?1 AND owner_id IN ({owners})
      UNION ALL SELECT 'rescan' FROM rescan_commands WHERE {owner} IN ({owners}) AND status IN {active}
      UNION ALL SELECT 'rename' FROM rename_command_targets t JOIN rename_commands r ON r.id=t.command_id WHERE t.{owner} IN ({owners}) AND r.status IN {active}
      UNION ALL SELECT 'rename' FROM rename_items WHERE {owner} IN ({owners}) AND state='planned'
      UNION ALL SELECT 'search' FROM search_commands s WHERE s.media_type=?1 AND s.status IN {active} AND ({search})
      UNION ALL SELECT 'delete' FROM file_deletions WHERE media_type=?1 AND owner_id IN ({owners}) AND phase NOT IN ('complete','aborted')
      UNION ALL SELECT 'delete' FROM upgrade_recycles WHERE media_type=?1 AND owner_id IN ({owners}) AND phase IN ('admitted','copied')
      UNION ALL SELECT 'delete' FROM library_removals WHERE media_type=?1 AND owner_id IN ({owners}) AND state IN ('admitted','deleting_files','committing') AND (?2 IS NULL OR id!=?2) AND (?3 IS NULL OR batch_id!=?3)
      {series_file_delete_clause}
      UNION ALL SELECT 'grab' FROM rss_candidates WHERE media_type=?1 AND {owner} IN ({owners}) AND status IN ('prepared','submitting','reconciling')
      UNION ALL SELECT 'import' FROM download_processing p JOIN rss_candidates r ON r.id=p.candidate_id WHERE r.media_type=?1 AND r.{owner} IN ({owners}) AND p.status IN ('checking','importing')
      UNION ALL SELECT 'import' FROM downloaded_scan_reserved_children WHERE {owner} IN ({owners})
      UNION ALL SELECT 'import' FROM downloaded_scan_commands ds WHERE ds.media_type=?1 AND ds.status IN {active} AND (
          (ds.candidate_id IS NOT NULL AND EXISTS(SELECT 1 FROM rss_candidates r WHERE r.id=ds.candidate_id AND r.media_type=?1 AND r.{owner} IN ({owners})))
          OR (ds.requested_provider_id IS NOT NULL AND ds.requested_remote_id IS NOT NULL AND EXISTS(SELECT 1 FROM rss_candidates r WHERE r.media_type=?1 AND r.client_id=ds.requested_provider_id AND r.observed_hash=ds.requested_remote_id AND r.{owner} IN ({owners})))
          OR (ds.predecessor_operation_id IS NOT NULL AND EXISTS(SELECT 1 FROM operations o WHERE o.id=ds.predecessor_operation_id AND ({import_target})))
          OR (ds.supersedes_command_id IS NOT NULL AND EXISTS(SELECT 1 FROM downloaded_scan_children sc WHERE sc.command_id=ds.supersedes_command_id AND sc.{owner} IN ({owners})))
          OR (ds.inventory_revision=0 AND ds.candidate_id IS NULL AND ds.requested_provider_id IS NULL)
      )
      UNION ALL SELECT 'import' FROM operations o JOIN import_journal j ON j.operation_id=o.id WHERE j.phase NOT IN ('preview','complete') AND {import_target}
      UNION ALL SELECT 'import' FROM operations o JOIN manual_import_commands m ON m.operation_id=o.id WHERE m.status IN {active} AND {import_target}
      LIMIT 1"
    );
    if let Some(row) = c
        .query(
            &dependencies,
            params![media, active_removal_id, active_batch_id],
        )
        .await?
        .next()
        .await?
    {
        return Err(busy(&row.get::<String>(0)?));
    }
    // A release waiting for its delay has not been sent anywhere. It goes with the title.
    c.execute(
        &format!("UPDATE rss_candidates SET status='cancelled',private_payload=NULL,not_before=NULL,error_code=NULL,updated_at=max(updated_at,unixepoch())
          WHERE media_type=? AND status='pending' AND {owner} IN ({owners})"),
        [media],
    )
    .await
    .map_err(storage)?;
    // Reset list-item provenance so cached list items no longer point at retired IDs.
    c.execute(
        &format!(
            "UPDATE import_list_items SET library_id=NULL
             WHERE library_id IN ({owners}) AND list_id IN (SELECT id FROM import_lists WHERE media_type=?1)"
        ),
        [media],
    )
    .await
    .map_err(storage)?;
    let mut steps = vec![
        format!("DELETE FROM blocklist_entries WHERE {owner} IN ({owners})"),
        // Their failed releases leave the blocklist too. The history of the downloads stays.
        format!(
            "UPDATE download_failures SET allowed_at=unixepoch() WHERE allowed_at IS NULL AND candidate_id IN (SELECT id FROM rss_candidates WHERE {owner} IN ({owners}))"
        ),
        format!(
            "UPDATE snapshot_history_failures SET allowed_at=unixepoch() WHERE allowed_at IS NULL AND {owner} IN ({owners})"
        ),
        format!("DELETE FROM library_settings WHERE {owner} IN ({owners})"),
        format!(
            "DELETE FROM file_metadata WHERE {ref_column} IN (SELECT id FROM {files} WHERE {owner} IN ({owners}))"
        ),
    ];
    if d == Domain::Tv {
        steps.push(format!(
            "DELETE FROM episodes WHERE series_id IN ({owners})"
        ));
        steps.push(format!("DELETE FROM seasons WHERE series_id IN ({owners})"));
    }
    steps.push(format!("DELETE FROM {files} WHERE {owner} IN ({owners})"));
    steps.push(format!("DELETE FROM {table} WHERE id IN ({owners})"));
    for step in steps {
        c.execute(&step, ()).await.map_err(storage)?;
    }
    c.execute(
        "DELETE FROM membership_removal_guard WHERE media_type=?",
        [media],
    )
    .await?;
    Ok(())
}

/// Called inside the generation's immediate transaction and owner savepoint for keep-files
/// removal, or by the cleanup worker once a claimed file removal has deleted every file.
/// Preserve addition evidence outside the membership cascade. A search
/// receipt is never discarded, even after its command was admitted.
pub(crate) async fn retire_list_movie(c: &Connection, id: i64, generation: i64) -> Result<()> {
    let copied=c.execute("UPDATE list_cleanup_effects SET provenance_json=(
        SELECT json_object('id',a.id,'list_id',a.list_id,'list_name',a.list_name,'run_id',a.run_id,'external_id',a.external_id,'added_at',a.added_at,'search_requested',a.search_requested)
        FROM import_list_additions a WHERE a.movie_id=?1)
        WHERE media_type='movies' AND generation=?2 AND owner_id=?1
          AND ((result='claimed' AND mode='remove_keep_files') OR (result='running' AND mode='remove_delete_files'))",params![id,generation]).await?;
    if copied != 1 {
        return Err(dependency());
    }
    c.execute("DELETE FROM import_list_additions WHERE movie_id=? AND search_requested=0 AND NOT EXISTS(SELECT 1 FROM import_list_search_requests r WHERE r.addition_id=import_list_additions.id)",[id]).await?;
    // Unlike a removal the user asked for, an automatic one must not discard what is left.
    if c.query("SELECT 1 FROM import_list_additions WHERE movie_id=?1 UNION ALL SELECT 1 FROM blocklist_entries WHERE movie_id=?1 LIMIT 1",[id]).await?.next().await?.is_some() {
        return Err(dependency());
    }
    // A file-removing retirement runs only after every claimed file was deleted. The flag tells
    // the movie-delete notification trigger (migration 0169) that this removal deleted the
    // files; it is raised only around this delete, so a manual removal while the effect is
    // still running is not mistaken for one.
    let flag = |on: i64| {
        c.execute(
            "UPDATE list_cleanup_effects SET files_retiring=?3 WHERE media_type='movies' AND generation=?2 AND owner_id=?1 AND result='running' AND mode='remove_delete_files'",
            params![id, generation, on],
        )
    };
    flag(1).await?;
    let removed = remove_in_tx(c, Domain::Movies, &[id], None, None).await;
    flag(0).await?;
    removed
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Scratch(std::path::PathBuf);
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[tokio::test]
    async fn cancel_admitted_before_effect_and_idempotent_replay() {
        let dir =
            Scratch(std::env::temp_dir().join(format!("hrrdarr-removal-unit-{}", Uuid::new_v4())));
        std::fs::create_dir_all(dir.0.join("tv/Show")).unwrap();
        let file_path = dir.0.join("tv/Show/S01E01.mkv");
        std::fs::write(&file_path, b"episode bytes").unwrap();
        let db = Arc::new(Database::open_local(dir.0.join("db")).await.unwrap());
        let c = db.connect().await.unwrap();
        c.execute(
            "INSERT INTO root_folders(media_type,path) VALUES('tv',?)",
            [dir.0.join("tv").to_str().unwrap()],
        )
        .await
        .unwrap();
        c.execute(
            "INSERT INTO series(id,tvdb_id,title,path) VALUES(1,101,'Show',?)",
            [dir.0.join("tv/Show").to_str().unwrap()],
        )
        .await
        .unwrap();
        c.execute("INSERT INTO seasons(series_id,number) VALUES(1,1)", ())
            .await
            .unwrap();
        c.execute(
            "INSERT INTO episode_files(id,series_id,path) VALUES(1,1,?)",
            [file_path.to_str().unwrap()],
        )
        .await
        .unwrap();
        c.execute(
            "INSERT INTO episodes(id,series_id,season,number,title,episode_file_id) VALUES(1,1,1,1,'Pilot',1)",
            (),
        )
        .await
        .unwrap();

        let ids = admit_delete_files(&db, Domain::Tv, &[1], None, None, false, true)
            .await
            .unwrap();
        assert_eq!(ids.len(), 1);
        let rid = ids[0];
        // Cancel before any effect runs -> owner and files stay completely intact.
        cancel_admitted(&db, rid).await.unwrap();
        // Duplicate cancellation replay is idempotent.
        cancel_admitted(&db, rid).await.unwrap();
        // Executing or recovering a cancelled removal is an idempotent no-op.
        execute_removal(&db, rid, true, true).await.unwrap();
        assert!(file_path.exists());
        assert_eq!(
            c.query("SELECT count(*) FROM series WHERE id=1", ())
                .await
                .unwrap()
                .next()
                .await
                .unwrap()
                .unwrap()
                .get::<i64>(0)
                .unwrap(),
            1
        );

        // Admit a second removal, execute it to completion, and verify replay is idempotent.
        let ids2 = admit_delete_files(&db, Domain::Tv, &[1], None, None, false, true)
            .await
            .unwrap();
        let rid2 = ids2[0];
        execute_removal(&db, rid2, true, false).await.unwrap();
        assert!(!file_path.exists());
        assert_eq!(
            c.query("SELECT count(*) FROM series WHERE id=1", ())
                .await
                .unwrap()
                .next()
                .await
                .unwrap()
                .unwrap()
                .get::<i64>(0)
                .unwrap(),
            0
        );
        // Cannot cancel once completed; duplicate execute_removal replay is idempotent.
        assert!(cancel_admitted(&db, rid2).await.is_err());
        execute_removal(&db, rid2, true, true).await.unwrap();
    }
}
