use super::{
    render::{self, Plan},
    sidecars, *,
};
use crate::import::scan_fs::DirIdentity;
use ring::digest::{SHA256, digest};
use rustix::{
    fs::{self, AtFlags, Mode, OFlags},
    io::Errno,
};
use std::{
    fs::File,
    io::{Read, Write},
    os::{fd::AsRawFd, unix::fs::MetadataExt},
    path::Path as FsPath,
    time::Duration,
};

const BUDGET: Duration = Duration::from_secs(10);
fn unavailable() -> Error {
    Error(
        StatusCode::SERVICE_UNAVAILABLE,
        "metadata_consumer_filesystem_unavailable",
    )
}
fn timeout() -> Error {
    Error(
        StatusCode::GATEWAY_TIMEOUT,
        "metadata_consumer_timeout_recheck_destination",
    )
}

fn pin(path: &str) -> Result<(File, DirIdentity)> {
    let file = import::filesystem_directory(FsPath::new(path)).map_err(|_| conflict())?;
    let identity = DirIdentity::read(&file).map_err(|_| unavailable())?;
    if identity.generation.is_none() {
        return Err(unavailable());
    }
    Ok((file, identity))
}

// Existing content is never authority to mutate or delete a file. Equal,
// single-link regular files allow a read-only, idempotent outcome.
fn unchanged(dir: &File, plan: &Plan) -> Result<bool> {
    let file: File = match fs::openat(
        dir,
        plan.leaf.as_str(),
        OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK,
        Mode::empty(),
    ) {
        Ok(fd) => fd.into(),
        Err(Errno::NOENT) => return Ok(false),
        Err(_) => return Err(conflict()),
    };
    let metadata = file.metadata().map_err(|_| unavailable())?;
    if !metadata.is_file() || metadata.nlink() != 1 || metadata.len() != plan.content.len() as u64 {
        return Err(conflict());
    }
    let mut bytes = Vec::with_capacity(plan.content.len());
    file.take((render::MAX_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|_| unavailable())?;
    if bytes != plan.content.as_bytes() {
        return Err(conflict());
    }
    Ok(true)
}

// File-backed exports bind the existing regular media inode without reading
// its contents. A missing, renamed or replaced episode requires a new preview.
#[derive(Serialize, PartialEq)]
struct MediaIdentity(u64, u64, u64, i64, i64);
fn media_identity(dir: &File, plan: &Plan) -> Result<Option<MediaIdentity>> {
    let Some(name) = plan.media_leaf.as_deref() else {
        return Ok(None);
    };
    let media: File = fs::openat(
        dir,
        name,
        OFlags::PATH | OFlags::CLOEXEC | OFlags::NOFOLLOW,
        Mode::empty(),
    )
    .map_err(|_| conflict())?
    .into();
    let m = media.metadata().map_err(|_| unavailable())?;
    if !m.is_file() {
        return Err(conflict());
    }
    Ok(Some(MediaIdentity(
        m.dev(),
        m.ino(),
        m.size(),
        m.ctime(),
        m.ctime_nsec(),
    )))
}
struct Prepared {
    media: Option<MediaIdentity>,
    library: DirIdentity,
    plan: Plan,
    root: DirIdentity,
    folder: DirIdentity,
    dir: File,
    staged: Option<File>,
    proof: String,
    unchanged: bool,
}
impl Prepared {
    fn prepare(plan: Plan, expected: Option<String>) -> Result<Self> {
        let (_, root) = pin(&plan.root)?;
        let (_, library) = pin(&plan.library)?;
        let (dir, folder) = pin(&plan.folder)?;
        let media = media_identity(&dir, &plan)?;
        let unchanged = unchanged(&dir, &plan)?;
        // Freshness token, not an authentication credential. The write
        // endpoint reconstructs data from storage and accepts no raw paths.
        let witness = serde_json::to_vec(&(&plan, root, library, folder, &media, unchanged))
            .map_err(|_| invalid())?;
        let proof: String = digest(&SHA256, &witness)
            .as_ref()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let staged = if let Some(expected) = expected {
            if expected != proof {
                return Err(conflict());
            }
            if unchanged {
                None
            } else {
                // An anonymous inode leaves no partial pathname on failure.
                let mut file: File = fs::openat(
                    &dir,
                    ".",
                    OFlags::TMPFILE | OFlags::WRONLY | OFlags::CLOEXEC,
                    Mode::RUSR | Mode::WUSR | Mode::RGRP,
                )
                .map_err(|_| unavailable())?
                .into();
                file.write_all(plan.content.as_bytes())
                    .and_then(|_| file.sync_all())
                    .map_err(|_| unavailable())?;
                Some(file)
            }
        } else {
            None
        };
        Ok(Self {
            plan,
            media,
            library,
            root,
            folder,
            dir,
            staged,
            proof,
            unchanged,
        })
    }
    /// `linked` is set once `linkat` may have installed the file (it did, or its error leaves that
    /// open); a refusal before the link, or a name already taken, leaves it false.
    fn publish(
        self,
        receiver: &tokio::sync::oneshot::Sender<()>,
        linked: &mut bool,
    ) -> Result<ConsumerOutcome> {
        if pin(&self.plan.root)?.1 != self.root
            || pin(&self.plan.library)?.1 != self.library
            || pin(&self.plan.folder)?.1 != self.folder
            || media_identity(&self.dir, &self.plan)? != self.media
        {
            return Err(conflict());
        }
        if let Some(file) = self.staged {
            let source = format!("/proc/self/fd/{}", file.as_raw_fd());
            if receiver.is_closed() {
                return Err(timeout());
            }
            // linkat installs one complete inode or fails without replacing
            // any competing name (including a dangling symbolic link).
            let link = fs::linkat(
                fs::CWD,
                source.as_str(),
                &self.dir,
                self.plan.leaf.as_str(),
                AtFlags::SYMLINK_FOLLOW,
            );
            // EXIST: another file holds the name, so this request linked nothing.
            *linked = !matches!(link, Err(Errno::EXIST));
            link.map_err(|e| {
                if e == Errno::EXIST {
                    conflict()
                } else {
                    unavailable()
                }
            })?;
            self.dir.sync_all().map_err(|_| unavailable())?;
        } else if !unchanged(&self.dir, &self.plan)? {
            return Err(conflict());
        }
        Ok(ConsumerOutcome {
            file_name: self.plan.file_name.to_string(),
            created: !self.unchanged,
        })
    }
}

async fn prepare(
    db: &Arc<Database>,
    consumer: Consumer,
    target: ConsumerTarget,
    proof: Option<String>,
) -> Result<(Prepared, import::ResumeGuard)> {
    if !db.permits_local_imports() {
        return Err(unavailable());
    }
    let guard = import::acquire_resume_guard(db).map_err(|_| busy())?;
    let plan = render::plan(db, consumer, target).await?;
    tokio::task::spawn_blocking(move || Ok((Prepared::prepare(plan, proof)?, guard)))
        .await
        .map_err(|_| unavailable())?
}

pub(super) async fn preview(
    State(db): State<Arc<Database>>,
    Extension(consumer): Extension<Consumer>,
    Path(key): Path<String>,
    body: std::result::Result<Json<ConsumerTarget>, JsonRejection>,
) -> Result<Json<ConsumerPreview>> {
    let consumer = consumer.select(&key)?;
    let Json(target) = body.map_err(|_| invalid())?;
    let (prepared, _guard) = tokio::time::timeout(BUDGET, prepare(&db, consumer, target, None))
        .await
        .map_err(|_| timeout())??;
    Ok(Json(ConsumerPreview {
        file_name: prepared.plan.file_name.to_owned(),
        content: prepared.plan.content,
        proof: prepared.proof,
        unchanged: prepared.unchanged,
    }))
}

pub(super) async fn write(
    State(db): State<Arc<Database>>,
    Extension(consumer): Extension<Consumer>,
    Path(key): Path<String>,
    body: std::result::Result<Json<ConsumerWrite>, JsonRejection>,
) -> Result<Json<ConsumerOutcome>> {
    let consumer = consumer.select(&key)?;
    let Json(input) = body.map_err(|_| invalid())?;
    if input.proof.len() != 64 || !input.proof.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(invalid());
    }
    let target_owner = input.target.library_id;
    tokio::time::timeout(BUDGET, async {
        let target = input.target.clone();
        let (prepared, guard) = prepare(&db, consumer, input.target, Some(input.proof)).await?;
        // Re-read the database after staging. No transaction or connection
        // remains open during either filesystem step.
        if render::plan(&db, consumer, target).await? != prepared.plan {
            return Err(conflict());
        }
        let (sender, _receiver) = tokio::sync::oneshot::channel();
        let path = FsPath::new(&prepared.plan.folder).join(&prepared.plan.leaf);
        let path = path.to_str().ok_or_else(invalid)?.to_owned();
        let content = prepared.plan.content.clone();
        let media_path = sidecars::media_path_of(&prepared.plan);
        // The export's intent is recorded before anything is linked, so a request cancelled (or a
        // storage error) after publication still leaves the file recognizably hrrdarr's.
        let held = sidecars::intend(
            &db,
            consumer,
            target_owner,
            &path,
            media_path.clone(),
            &content,
        )
        .await?;
        // The closure holds the library permit, so a cancelled request cannot release it while the
        // publication still runs; it hands the permit back so adoption is recorded under it too
        // (a folder move between the two would otherwise leave the record at the old path).
        let (folder, leaf, expected) = (
            prepared.plan.folder.clone(),
            prepared.plan.leaf.clone(),
            content.clone(),
        );
        let (guard, outcome, keep_intent) = tokio::task::spawn_blocking(move || {
            let mut linked = false;
            let outcome = prepared.publish(&sender, &mut linked);
            // A failure after the link (a directory sync) still left the file: look before
            // withdrawing the intent. `None` (the path cannot be read now) keeps the intent too:
            // withdraw only on a conclusive "not there". A refusal before any link withdraws even
            // when identical bytes are there: those are the user's, not this export's.
            let keep_intent = outcome.is_err()
                && linked
                && sidecars::holds(&folder, &leaf, expected.as_bytes()) != Some(false);
            (guard, outcome, keep_intent)
        })
        .await
        .map_err(|_| unavailable())?;
        let outcome = match outcome {
            Ok(outcome) => outcome,
            Err(e) => {
                // Nothing of ours was published (a file in the way, a changed folder): withdraw the
                // intent. A file that did land keeps it, for the next pass to settle.
                // A claim that was already there (an earlier interrupted write of the same bytes)
                // is not this request's, so it stays for the next pass to settle.
                if !keep_intent && !held {
                    sidecars::withdraw(&db, &path, &content).await?;
                }
                return Err(e);
            }
        };
        // The exported file (created, or found identical) is now hrrdarr's to keep current.
        sidecars::adopt(&db, consumer, target_owner, &path, media_path, &content).await?;
        drop(guard);
        Ok(Json(outcome))
    })
    .await
    .map_err(|_| timeout())?
}
