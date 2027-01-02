//! Linux descriptor-relative transfers. No path component may be a symlink.
pub(super) mod post;
pub(crate) mod scan;
use super::{Error, Mode, PathKind, PathRole, Result, owned::LibraryRoot};
use ring::digest::{Context, SHA256};
use rustix::fs::{self, AtFlags, Mode as Permissions, OFlags, RenameFlags};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    fs::File,
    io::{Read, Seek, Write},
    os::unix::fs::MetadataExt,
    path::{Component, Path},
    sync::{LazyLock, Mutex, PoisonError},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const MAX_FILE_BYTES: u64 = 256 * 1024 * 1024 * 1024;
const TRANSFER_LIMIT: Duration = Duration::from_secs(30 * 60);
/// Recorded instead of a SHA-256 for a hardlink. The link is the source file itself, so its contents
/// are not read, and its device, inode, size and modification time show whether it changed.
pub(crate) const UNREAD_DIGEST: &str =
    "0000000000000000000000000000000000000000000000000000000000000000";
/// Bounded process-wide digest cache sized so concurrent imports and parallel unit tests do not
/// evict active entries while keeping memory strictly bounded (~600 KiB).
const KNOWN_DIGESTS: usize = 4096;
/// The coarsest file timestamps in use (one tick at 100 Hz), doubled.
const TIMESTAMP_GRAIN: Duration = Duration::from_millis(20);
#[derive(Default)]
struct DigestCache {
    entries: HashMap<(u64, u64), (Identity, String, u64)>,
    tick: u64,
}
impl DigestCache {
    fn next_tick(&mut self) -> u64 {
        self.tick = self.tick.wrapping_add(1);
        self.tick
    }
}
/// Digests of files this process has read to the end. An entry holds only while the file's whole
/// identity, including its change time, stays the same. It is never persisted: an import resumed
/// after a restart reads its files again.
static DIGESTS: LazyLock<Mutex<DigestCache>> = LazyLock::new(|| Mutex::new(DigestCache::default()));
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Identity {
    dev: u64,
    ino: u64,
    size: u64,
    mtime: i64,
    mtime_ns: i64,
    ctime: i64,
    ctime_ns: i64,
}
/// The current metadata of an open file. FUSE pools such as mergerfs, and network mounts, answer from
/// attributes that can be a second old. Linking a file changes its change time, so an identity read
/// right after a link would otherwise record the old time and look like another file later.
fn current_metadata(f: &File) -> std::io::Result<std::fs::Metadata> {
    // This only refreshes the kernel's copy. Systems without statx keep the ordinary answer.
    let _ = fs::statx(
        f,
        "",
        AtFlags::EMPTY_PATH | AtFlags::STATX_FORCE_SYNC,
        fs::StatxFlags::BASIC_STATS,
    );
    f.metadata()
}
impl Identity {
    fn read(f: &File) -> Result<Self> {
        let m = current_metadata(f).map_err(io)?;
        Ok(Self {
            dev: m.dev(),
            ino: m.ino(),
            size: m.len(),
            mtime: m.mtime(),
            mtime_ns: m.mtime_nsec(),
            ctime: m.ctime(),
            ctime_ns: m.ctime_nsec(),
        })
    }
    fn same(&self, other: &Self) -> bool {
        self.dev == other.dev && self.ino == other.ino
    }
    fn content(&self, other: &Self) -> bool {
        self.same(other)
            && self.size == other.size
            && self.mtime == other.mtime
            && self.mtime_ns == other.mtime_ns
    }
    fn unchanged(&self, other: &Self) -> bool {
        self.content(other) && self.ctime == other.ctime && self.ctime_ns == other.ctime_ns
    }
}
// Preserve the original identity fields when decoding an existing plan. A directory
// can have the same device and inode as its predecessor even across a path swap.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Parent {
    #[serde(flatten)]
    identity: Identity,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    generation: Option<scan::DirGeneration>,
}
impl Parent {
    fn read(dir: &File) -> Result<Self> {
        Ok(Self {
            identity: Identity::read(dir)?,
            generation: Some(scan::DirGeneration::read(dir).map_err(io)?),
        })
    }
    fn verify(&self, dir: &File) -> Result<()> {
        let actual = scan::DirIdentity::read(dir).map_err(io)?;
        check(self.identity.dev == actual.dev && self.identity.ino == actual.ino)?;
        // Without evidence, device and inode decide alone.
        let Some(generation) = actual.generation else {
            return Ok(());
        };
        if let Some(expected) = self.generation {
            return check(expected == generation);
        }
        // A directory created after a legacy journal's ctime cannot be its original
        // parent. Never write a new witness into the existing journal on readback.
        let born = generation
            .created
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(|_| changed())?;
        check(
            (born.as_secs() as i64, i64::from(born.subsec_nanos()))
                <= (self.identity.ctime, self.identity.ctime_ns),
        )
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Plan {
    pub owner_id: i64,
    pub root: String,
    pub source: String,
    pub destination: String,
    pub mode: Mode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) quality_id: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) languages: Option<Vec<i32>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) release_group: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) indexer_flags: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) release_type: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) download_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) manual_old_files: Vec<OldFile>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) manual_members: Vec<(i64, Option<i64>)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) manual_old_movie: Option<i64>,
    root_identity: Parent,
    source_parent: Parent,
    destination_parent: Parent,
    source_identity: Identity,
    stage_name: String,
    quarantine_name: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Stage {
    directory: Identity,
    file: Identity,
    pub sha256: Option<String>,
    quarantine: Option<Identity>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    quarantine_generation: Option<scan::DirGeneration>,
    source_retired: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) manual_same_path: Option<String>,
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub(super) manual_retirements: std::collections::BTreeMap<i64, Retirement>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) manual_retired_ids: Vec<i64>,
}
impl Stage {
    pub fn size(&self) -> u64 {
        self.file.size
    }
}
fn io(error: impl Into<std::io::Error>) -> Error {
    let error = error.into();
    let mut result = Error::conflict(
        "filesystem_error",
        "File operation failed; retained files and journal require retry or inspection",
    );
    result.path_kind = Some(match error.kind() {
        std::io::ErrorKind::NotFound => PathKind::Missing,
        std::io::ErrorKind::PermissionDenied => PathKind::Denied,
        std::io::ErrorKind::InvalidInput | std::io::ErrorKind::NotADirectory => PathKind::Invalid,
        _ if error.raw_os_error() == Some(rustix::io::Errno::LOOP.raw_os_error()) => {
            PathKind::Invalid
        }
        _ => PathKind::Io,
    });
    result.diagnostic = Some(format!(
        "kind={:?}, os_code={:?}",
        error.kind(),
        error.raw_os_error()
    ));
    result
}
fn changed() -> Error {
    let mut error = Error::conflict(
        "identity_changed",
        "A path or file changed since preview; retained or quarantined files require inspection",
    );
    error.path_kind = Some(PathKind::Changed);
    error
}
fn invalid() -> Error {
    let mut error = changed();
    error.path_kind = Some(PathKind::Invalid);
    error
}
fn ambiguous(error: impl Into<std::io::Error>) -> Error {
    let mut error = io(error);
    error.path_kind = None;
    error
}
fn unowned() -> Error {
    let mut error = Error::conflict(
        "unowned_artifact",
        "An unrecorded staging artifact exists; it is retained for inspection",
    );
    error.path_kind = Some(PathKind::Invalid);
    error
}
fn check(ok: bool) -> Result<()> {
    if ok { Ok(()) } else { Err(changed()) }
}
fn parts(path: &str) -> Result<(&Path, &str)> {
    let p = Path::new(path);
    Ok((
        p.parent().ok_or_else(changed)?,
        p.file_name().and_then(|s| s.to_str()).ok_or_else(changed)?,
    ))
}
pub fn validate_path(path: &str) -> Result<()> {
    let normalized: std::path::PathBuf = Path::new(path).components().collect();
    if normalized.to_str() != Some(path)
        || path.len() > 4096
        || path.contains('\0')
        || !Path::new(path).is_absolute()
        || Path::new(path)
            .components()
            .any(|c| !matches!(c, Component::RootDir | Component::Normal(_)))
    {
        return Err(Error::bad(
            "Paths must be absolute, normalized, UTF-8 paths of at most 4096 bytes",
        ));
    }
    Ok(())
}
pub(super) fn directory(path: &Path) -> Result<File> {
    directory_io(path).map_err(io)
}
/// Create a title's missing folder below its configured root folder. The root itself is never
/// created: an absent root, or an empty one whose library has files, is probably unmounted.
/// The reference creates the season folder during import. Only a single season component
/// directly below the series root is created here; deeper destinations keep the existing
/// missing-destination refusal instead of inventing a directory tree. The series root
/// itself must already exist (ownership verified it); an existing entry of another kind
/// fails the later destination-parent verification.
pub(super) fn create_season_folder(root: &str, destination: &str) -> Result<()> {
    let parent = parts(destination)?.0;
    if parent == Path::new(root) {
        return Ok(());
    }
    let below = parent.strip_prefix(root).map_err(|_| invalid())?;
    let mut components = below.components();
    let (Some(Component::Normal(name)), None) = (components.next(), components.next()) else {
        return Ok(());
    };
    let dir = directory(Path::new(root)).map_err(|e| e.at(PathRole::Root))?;
    match fs::mkdirat(&dir, name, Permissions::from_bits_truncate(0o777)) {
        Ok(()) => sync(&dir).map_err(|e| e.at(PathRole::Root)),
        Err(rustix::io::Errno::EXIST) => Ok(()),
        Err(e) => Err(io(e).at(PathRole::Root)),
    }
}
pub(super) fn create_title_folder(library: &LibraryRoot, title: &str) -> Result<()> {
    match directory(Path::new(title)) {
        Err(e) if matches!(e.path_kind, Some(PathKind::Missing)) => {}
        Err(e) => return Err(e.at(PathRole::Root)),
        Ok(_) => return Ok(()),
    }
    (|| {
        let mut dir = directory(Path::new(&library.path))?;
        if library.has_files {
            let mut entries = fs::Dir::read_from(&dir).map_err(io)?;
            let occupied = entries.any(|entry| {
                entry.is_ok_and(|entry| !matches!(entry.file_name().to_bytes(), b"." | b".."))
            });
            if !occupied {
                return Err(io(std::io::Error::from(std::io::ErrorKind::NotFound)));
            }
        }
        let below = Path::new(title)
            .strip_prefix(&library.path)
            .map_err(|_| invalid())?;
        for component in below.components() {
            let Component::Normal(name) = component else {
                return Err(invalid());
            };
            match fs::mkdirat(&dir, name, Permissions::from_bits_truncate(0o777)) {
                Ok(()) => sync(&dir)?,
                Err(rustix::io::Errno::EXIST) => {}
                Err(e) => return Err(io(e)),
            }
            dir = fs::openat(
                &dir,
                name,
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Permissions::empty(),
            )
            .map_err(io)?
            .into();
        }
        Ok(())
    })()
    .map_err(|e: Error| e.at(PathRole::Root))
}
pub(crate) fn directory_io(path: &Path) -> std::io::Result<File> {
    let mut fd: File = fs::open(
        "/",
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Permissions::empty(),
    )?
    .into();
    for c in path.components() {
        match c {
            Component::RootDir => {}
            Component::Normal(name) => {
                fd = fs::openat(
                    &fd,
                    name,
                    OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                    Permissions::empty(),
                )?
                .into()
            }
            _ => return Err(std::io::Error::from(std::io::ErrorKind::InvalidInput)),
        }
    }
    Ok(fd)
}
fn child(dir: &File, name: &str, flags: OFlags) -> Result<File> {
    let f: File = fs::openat(
        dir,
        name,
        flags | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK,
        // Only a stage creates files, and its directory is private. Publishing links this inode,
        // so the umask decides who can read the imported file.
        Permissions::from_bits_truncate(0o666),
    )
    .map_err(io)?
    .into();
    if !f.metadata().map_err(io)?.is_file() {
        return Err(invalid());
    }
    Ok(f)
}
fn optional(dir: &File, name: &str) -> Result<Option<File>> {
    match fs::openat(
        dir,
        name,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK,
        Permissions::empty(),
    ) {
        Ok(fd) => {
            let f: File = fd.into();
            if !f.metadata().map_err(io)?.is_file() {
                return Err(invalid());
            }
            Ok(Some(f))
        }
        Err(rustix::io::Errno::NOENT) => Ok(None),
        Err(e) => Err(io(e)),
    }
}
fn sync(dir: &File) -> Result<()> {
    dir.sync_all().map_err(io)
}
/// The transfer that works for this file. An automatic import must not fail because a link cannot be
/// made or a source cannot be removed, so it copies instead. Device numbers do not tell: two mounts
/// of one filesystem share them and refuse links, and so does a file of another user. A link is
/// therefore tried once, before anything is recorded. Any other error is left to the import.
pub(super) fn usable_mode(mode: Mode, source: &str, destination: &str, id: &str) -> Mode {
    use rustix::io::Errno;
    let refused = match mode {
        Mode::Copy => false,
        Mode::Move => Path::new(source).parent().is_some_and(|p| {
            !p.to_str().is_some_and(can_remove_from) || held_by_sticky_folder(p, Path::new(source))
        }),
        Mode::Hardlink => {
            let attempt = || {
                let (from, name) = parts(source)?;
                let (to, _) = parts(destination)?;
                let (from, to) = (directory(from)?, directory(to)?);
                let probe = format!(".hrrdarr-link-{id}");
                let linked = fs::linkat(&from, name, &to, probe.as_str(), AtFlags::empty());
                if linked.is_ok() {
                    fs::unlinkat(&to, probe.as_str(), AtFlags::empty()).map_err(io)?;
                }
                // Some layered filesystems link a file whose device differs from its new folder's.
                // The import checks devices, so such a file is copied.
                let device = std::fs::symlink_metadata(source).map_err(io)?.dev();
                if linked.is_ok() && device != Identity::read(&to)?.dev {
                    return Ok(Err(Errno::XDEV));
                }
                Ok::<_, Error>(linked)
            };
            matches!(
                attempt(),
                Ok(Err(Errno::XDEV
                    | Errno::PERM
                    | Errno::ACCESS
                    | Errno::OPNOTSUPP
                    | Errno::NOSYS
                    | Errno::MLINK))
            )
        }
    };
    if refused { Mode::Copy } else { mode }
}
/// In a sticky folder, such as `/tmp`, only the owner of the file or of the folder can remove it.
fn held_by_sticky_folder(folder: &Path, file: &Path) -> bool {
    let (Ok(folder), Ok(file)) = (std::fs::metadata(folder), std::fs::symlink_metadata(file))
    else {
        return false;
    };
    let user = rustix::process::geteuid().as_raw();
    sticky_refuses(folder.mode(), folder.uid(), file.uid(), user)
}
pub(super) fn sticky_refuses(folder_mode: u32, folder_owner: u32, owner: u32, user: u32) -> bool {
    const STICKY: u32 = 0o1000;
    folder_mode & STICKY != 0 && user != 0 && user != folder_owner && user != owner
}
/// Whether files can be removed from a folder. A missing folder is not a refusal.
fn can_remove_from(folder: &str) -> bool {
    use rustix::{fs::Access, io::Errno};
    !matches!(
        fs::accessat(
            fs::CWD,
            folder,
            Access::WRITE_OK | Access::EXEC_OK,
            AtFlags::EACCESS
        ),
        Err(Errno::ACCESS | Errno::PERM | Errno::ROFS)
    )
}
impl Plan {
    pub(super) fn preview_replacement(
        owner_id: i64,
        root: String,
        source: String,
        destination: String,
        mode: Mode,
        id: &str,
        old: Option<&OldFile>,
    ) -> Result<Self> {
        (|| {
            for path in [&root, &source, &destination] {
                validate_path(path)?;
            }
            check(
                Path::new(&destination).starts_with(&root)
                    && destination != root
                    && source != destination,
            )?;
            let root_fd = directory(Path::new(&root)).map_err(|e| e.at(PathRole::Root))?;
            let (sp, sn) = parts(&source)?;
            let (dp, dn) = parts(&destination)?;
            let source_parent = directory(sp).map_err(|e| e.at(PathRole::Source))?;
            let destination_parent = directory(dp)?;
            if let Some(old) = old {
                check(old.path == destination)?;
                old.verify_original(PathRole::Destination)?;
            } else {
                check(optional(&destination_parent, dn)?.is_none())?;
            }
            let source_fd =
                child(&source_parent, sn, OFlags::RDONLY).map_err(|e| e.at(PathRole::Source))?;
            let source_identity = Identity::read(&source_fd).map_err(|e| e.at(PathRole::Source))?;
            if let Some(old) = old {
                check(!source_identity.same(&old.file))?;
            }
            check(source_identity.size > 0 && source_identity.size <= MAX_FILE_BYTES).map_err(
                |mut e| {
                    e.path_kind = Some(PathKind::Invalid);
                    e.at(PathRole::Source)
                },
            )?;
            if mode == Mode::Hardlink {
                check(source_identity.dev == Identity::read(&destination_parent)?.dev)?;
            }
            Ok(Self {
                owner_id,
                root,
                source,
                destination,
                mode,
                quality_id: None,
                languages: None,
                release_group: None,
                indexer_flags: None,
                release_type: None,
                download_id: None,
                manual_old_files: Vec::new(),
                manual_members: Vec::new(),
                manual_old_movie: None,
                root_identity: Parent::read(&root_fd).map_err(|e| e.at(PathRole::Root))?,
                source_parent: Parent::read(&source_parent).map_err(|e| e.at(PathRole::Source))?,
                destination_parent: Parent::read(&destination_parent)?,
                source_identity,
                stage_name: format!(".hrrdarr-import-{id}"),
                quarantine_name: format!(".hrrdarr-move-{id}"),
            })
        })()
        .map_err(|e: Error| e.at(PathRole::Destination))
    }
    fn verify_root(&self) -> Result<()> {
        let root = directory(Path::new(&self.root)).map_err(|e| e.at(PathRole::Root))?;
        self.root_identity
            .verify(&root)
            .map_err(|e| e.at(PathRole::Root))
    }
    pub(super) fn verify_original_root(&self, old: &OldFile) -> Result<()> {
        validate_path(&old.path)?;
        check(Path::new(&old.path).starts_with(&self.root) && old.path != self.root)?;
        self.verify_root()
    }
    fn parents(&self) -> Result<(File, File)> {
        self.verify_root()?;
        let s = directory(parts(&self.source)?.0).map_err(|e| e.at(PathRole::Source))?;
        let d = directory(parts(&self.destination)?.0).map_err(|e| e.at(PathRole::Destination))?;
        self.source_parent
            .verify(&s)
            .map_err(|e| e.at(PathRole::Source))?;
        self.destination_parent
            .verify(&d)
            .map_err(|e| e.at(PathRole::Destination))?;
        Ok((s, d))
    }
    fn stage_dir(&self, stage: &Stage, d: &File) -> Result<File> {
        (|| {
            let f: File = fs::openat(
                d,
                self.stage_name.as_str(),
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Permissions::empty(),
            )
            .map_err(io)?
            .into();
            check(stage.directory.same(&Identity::read(&f)?))?;
            Ok(f)
        })()
        .map_err(|e: Error| e.at(PathRole::Stage))
    }
    // mkdir precedes the journal checkpoint. A missing checkpoint alone cannot
    // prove that no bytes were written, even after a recorded failure.
    pub(super) fn stage_absent(&self, operation: &str) -> Result<bool> {
        self.verify_root()?;
        let parent = directory(parts(&self.destination)?.0)?;
        self.destination_parent.verify(&parent)?;
        Ok(self.stage_name == format!(".hrrdarr-import-{operation}")
            && matches!(
                fs::statat(&parent, self.stage_name.as_str(), AtFlags::SYMLINK_NOFOLLOW),
                Err(rustix::io::Errno::NOENT)
            ))
    }
    pub fn create_stage(&self) -> Result<Stage> {
        (|| {
            let (s, d) = self.parents()?;
            let source = child(&s, parts(&self.source)?.1, OFlags::RDONLY)
                .map_err(|e| e.at(PathRole::Source))?;
            // Not the change time: another link, or a client that sets permissions, moves it without
            // touching the contents. The transfer compares the same facts.
            check(
                self.source_identity
                    .content(&Identity::read(&source).map_err(|e| e.at(PathRole::Source))?),
            )
            .map_err(|e| e.at(PathRole::Source))?;
            fs::mkdirat(
                &d,
                self.stage_name.as_str(),
                Permissions::from_bits_truncate(0o700),
            )
            .map_err(|e| {
                if e == rustix::io::Errno::EXIST {
                    unowned()
                } else {
                    io(e)
                }
            })?;
            sync(&d).map_err(|e| e.at(PathRole::Destination))?;
            let dir: File = fs::openat(
                &d,
                self.stage_name.as_str(),
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Permissions::empty(),
            )
            .map_err(io)?
            .into();
            if self.mode == Mode::Hardlink {
                fs::linkat(&s, parts(&self.source)?.1, &dir, "media", AtFlags::empty())
                    .map_err(ambiguous)?;
            }
            let file = if self.mode == Mode::Hardlink {
                child(&dir, "media", OFlags::RDONLY)?
            } else {
                child(&dir, "media", OFlags::RDWR | OFlags::CREATE | OFlags::EXCL)?
            };
            if self.mode == Mode::Hardlink {
                check(self.source_identity.content(&Identity::read(&file)?))?;
            }
            sync(&dir)?;
            // A new file can reuse the inode of one that an earlier test deleted.
            #[cfg(test)]
            if self.mode != Mode::Hardlink {
                let new = Identity::read(&file)?;
                BYTES_READ.lock().unwrap().remove(&(new.dev, new.ino));
            }
            Ok(Stage {
                directory: Identity::read(&dir)?,
                file: Identity::read(&file)?,
                sha256: None,
                quarantine: None,
                quarantine_generation: None,
                source_retired: false,
                manual_same_path: None,
                manual_retirements: std::collections::BTreeMap::new(),
                manual_retired_ids: Vec::new(),
            })
        })()
        .map_err(|e: Error| e.at(PathRole::Stage))
    }
    pub fn transfer(&self, mut stage: Stage) -> Result<Stage> {
        (|| {
            let (s, d) = self.parents()?;
            let dir = self.stage_dir(&stage, &d)?;
            let mut source = child(&s, parts(&self.source)?.1, OFlags::RDONLY)
                .map_err(|e| e.at(PathRole::Source))?;
            let before = Identity::read(&source).map_err(|e| e.at(PathRole::Source))?;
            check(self.source_identity.content(&before)).map_err(|e| e.at(PathRole::Source))?;
            let mut file = child(
                &dir,
                "media",
                if self.mode == Mode::Hardlink {
                    OFlags::RDONLY
                } else {
                    OFlags::RDWR
                },
            )?;
            check(stage.file.same(&Identity::read(&file)?))?;
            let digest = if self.mode == Mode::Hardlink {
                UNREAD_DIGEST.to_owned()
            } else {
                file.set_len(0).map_err(io)?;
                stream(&mut source, Some(&mut file))?
            };
            check(before.unchanged(&Identity::read(&source).map_err(|e| e.at(PathRole::Source))?))
                .map_err(|e| e.at(PathRole::Source))?;
            if self.mode != Mode::Hardlink {
                #[cfg(test)]
                count_read(&before);
                remember(&source, &before, &digest);
            }
            file.sync_all().map_err(io)?;
            sync(&dir)?;
            stage.file = Identity::read(&file)?;
            check(stage.file.size == self.source_identity.size)?;
            stage.sha256 = Some(digest);
            Ok(stage)
        })()
        .map_err(|e: Error| e.at(PathRole::Stage))
    }
    pub fn publish(&self, stage: &Stage) -> Result<()> {
        (|| {
            let (_, d) = self.parents()?;
            let dir = self.stage_dir(stage, &d)?;
            let mut media =
                child(&dir, "media", OFlags::RDONLY).map_err(|e| e.at(PathRole::Stage))?;
            verify(&mut media, stage).map_err(|e| e.at(PathRole::Stage))?;
            let name = parts(&self.destination)?.1;
            match relink(&[&media], || {
                fs::linkat(&dir, "media", &d, name, AtFlags::empty())
            }) {
                Ok(()) => {}
                Err(rustix::io::Errno::EXIST) => {}
                Err(e) => return Err(ambiguous(e)),
            }
            verify(
                &mut child(&d, parts(&self.destination)?.1, OFlags::RDONLY)?,
                stage,
            )?;
            sync(&d)
        })()
        .map_err(|e: Error| e.at(PathRole::Destination))
    }
    pub fn verify_destination(&self, stage: &Stage) -> Result<()> {
        self.verify_and_probe(stage, None).map(drop)
    }
    pub(super) fn verify_and_probe(
        &self,
        stage: &Stage,
        scope: Option<&str>,
    ) -> Result<Option<String>> {
        (|| {
            let (_, d) = self.parents()?;
            let mut file = child(&d, parts(&self.destination)?.1, OFlags::RDONLY)?;
            verify(&mut file, stage)?;
            let Some(scope) = scope else { return Ok(None) };
            let before = Identity::read(&file)?;
            let info = super::probe::manual(&file, scope);
            // Recheck the anchored path after the potentially slow external read.
            let (_, parent) = self.parents()?;
            let current = child(&parent, parts(&self.destination)?.1, OFlags::RDONLY)?;
            check(before.unchanged(&Identity::read(&current)?))?;
            Ok(info)
        })()
        .map_err(|e: Error| e.at(PathRole::Destination))
    }
    pub fn prepare_cleanup(&self, mut stage: Stage) -> Result<Stage> {
        (|| {
            if self.mode != Mode::Move || stage.quarantine.is_some() {
                return Ok(stage);
            }
            let (s, _) = self.parents()?;
            fs::mkdirat(
                &s,
                self.quarantine_name.as_str(),
                Permissions::from_bits_truncate(0o700),
            )
            .map_err(|e| {
                if e == rustix::io::Errno::EXIST {
                    unowned()
                } else {
                    io(e)
                }
            })?;
            sync(&s)?;
            let dir: File = fs::openat(
                &s,
                self.quarantine_name.as_str(),
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Permissions::empty(),
            )
            .map_err(io)?
            .into();
            stage.quarantine = Some(Identity::read(&dir)?);
            stage.quarantine_generation = Some(scan::DirGeneration::read(&dir).map_err(io)?);
            Ok(stage)
        })()
        .map_err(|e: Error| e.at(PathRole::Source))
    }
    fn quarantine_dir(&self, stage: &Stage, s: &File) -> Result<File> {
        (|| {
            let dir: File = fs::openat(
                s,
                self.quarantine_name.as_str(),
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Permissions::empty(),
            )
            .map_err(io)?
            .into();
            let expected = stage.quarantine.as_ref().ok_or_else(Error::internal)?;
            let observed = Identity::read(&dir)?;
            let generation = scan::DirGeneration::read(&dir).map_err(io)?;
            check(
                expected.same(&observed)
                    && stage
                        .quarantine_generation
                        .is_some_and(|recorded| generation.admits(recorded)),
            )?;
            Ok(dir)
        })()
        .map_err(|e: Error| e.at(PathRole::Source))
    }
    /// Whether the imported file is still at its original path.
    pub fn source_in_place(&self, stage: &Stage) -> bool {
        !stage.source_retired
            && (|| {
                let (folder, name) = parts(&self.source)?;
                let file = child(&directory(folder)?, name, OFlags::RDONLY)?;
                check(self.source_identity.content(&Identity::read(&file)?))
            })()
            .is_ok()
    }
    pub fn retire_source(&self, mut stage: Stage) -> Result<Stage> {
        (|| {
            if self.mode != Mode::Move || stage.source_retired {
                return Ok(stage);
            }
            self.verify_destination(&stage)?;
            let (s, _) = self.parents()?;
            let dir = self.quarantine_dir(&stage, &s)?;
            if optional(&dir, "source")?.is_none() {
                let mut original = child(&s, parts(&self.source)?.1, OFlags::RDONLY)?;
                check(self.source_identity.content(&Identity::read(&original)?))?;
                check(
                    digest_of(&mut original)?
                        == *stage.sha256.as_ref().ok_or_else(Error::internal)?,
                )?;
                let name = parts(&self.source)?.1;
                relink(&[&original], || {
                    fs::renameat_with(&s, name, &dir, "source", RenameFlags::NOREPLACE)
                })
                .map_err(io)?;
                sync(&s)?;
                sync(&dir)?;
            }
            let mut retired = child(&dir, "source", OFlags::RDONLY)?;
            check(self.source_identity.content(&Identity::read(&retired)?))?;
            check(digest_of(&mut retired)? == *stage.sha256.as_ref().ok_or_else(Error::internal)?)?;
            stage.source_retired = true;
            Ok(stage)
        })()
        .map_err(|e: Error| e.at(PathRole::Source))
    }
    pub fn cleanup(&self, stage: &Stage) -> Result<()> {
        (|| {
            self.verify_destination(stage)?;
            let (s, d) = self.parents()?;
            if self.mode == Mode::Move {
                if !stage.source_retired {
                    return Err(Error::internal());
                }
                let dir = self.quarantine_dir(stage, &s)?;
                if let Some(mut file) = optional(&dir, "source")? {
                    check(self.source_identity.content(&Identity::read(&file)?))?;
                    check(
                        digest_of(&mut file)?
                            == *stage.sha256.as_ref().ok_or_else(Error::internal)?,
                    )?;
                    fs::unlinkat(&dir, "source", AtFlags::empty()).map_err(io)?;
                    sync(&dir)?;
                }
            }
            // The destination was verified above, so an absent stage means an earlier cleanup
            // finished without recording it.
            let dir = match self.stage_dir(stage, &d) {
                Err(e) if matches!(e.path_kind, Some(PathKind::Missing)) => return Ok(()),
                dir => dir?,
            };
            if let Some(file) = optional(&dir, "media").map_err(|e| e.at(PathRole::Stage))? {
                check(
                    stage
                        .file
                        .same(&Identity::read(&file).map_err(|e| e.at(PathRole::Stage))?),
                )
                .map_err(|e| e.at(PathRole::Stage))?;
                fs::unlinkat(&dir, "media", AtFlags::empty())
                    .map_err(|e| io(e).at(PathRole::Stage))?;
                sync(&dir).map_err(|e| e.at(PathRole::Stage))?;
            }
            match fs::unlinkat(&d, self.stage_name.as_str(), AtFlags::REMOVEDIR) {
                // Something else was put in it: that is not this import's to delete.
                Ok(()) | Err(rustix::io::Errno::NOTEMPTY | rustix::io::Errno::EXIST) => sync(&d),
                Err(e) => Err(io(e).at(PathRole::Stage)),
            }
        })()
        .map_err(|e: Error| e.at(PathRole::Source))
    }
}
fn verify(file: &mut File, stage: &Stage) -> Result<()> {
    let expected = stage.sha256.as_ref().ok_or_else(Error::internal)?;
    check(stage.file.content(&Identity::read(file)?))?;
    if expected == UNREAD_DIGEST {
        return Ok(());
    }
    check(&digest_of(file)? == expected)
}
fn known(identity: &Identity) -> Option<String> {
    let mut cache = DIGESTS.lock().unwrap_or_else(PoisonError::into_inner);
    let key = (identity.dev, identity.ino);
    if !cache
        .entries
        .get(&key)
        .is_some_and(|(id, _, _)| id.unchanged(identity))
    {
        return None;
    }
    let tick = cache.next_tick();
    let entry = cache.entries.get_mut(&key)?;
    entry.2 = tick;
    Some(entry.1.clone())
}
/// Remembers the digest of an open file that had `identity` when its last byte was read.
fn remember(file: &File, identity: &Identity, digest: &str) {
    // A later write in the same timestamp tick would leave the change time as it is. Let the tick
    // pass first, so that every later write shows.
    let changed = UNIX_EPOCH
        + Duration::from_secs(identity.ctime.try_into().unwrap_or(0))
        + Duration::from_nanos(identity.ctime_ns.try_into().unwrap_or(0));
    let age = SystemTime::now().duration_since(changed);
    std::thread::sleep(TIMESTAMP_GRAIN.saturating_sub(age.unwrap_or_default()));
    if !Identity::read(file).is_ok_and(|now| identity.unchanged(&now)) {
        return;
    }
    let mut cache = DIGESTS.lock().unwrap_or_else(PoisonError::into_inner);
    let key = (identity.dev, identity.ino);
    if !cache.entries.contains_key(&key)
        && cache.entries.len() >= KNOWN_DIGESTS
        && let Some((&oldest, _)) = cache.entries.iter().min_by_key(|(_, (_, _, used))| *used)
    {
        cache.entries.remove(&oldest);
    }
    let tick = cache.next_tick();
    cache
        .entries
        .insert(key, (identity.clone(), digest.to_owned(), tick));
}
/// The SHA-256 of an open file. Reads it only if it changed since this process last read it.
pub(crate) fn digest_of(file: &mut File) -> Result<String> {
    match known(&Identity::read(file)?) {
        Some(digest) => Ok(digest),
        None => hash(file),
    }
}
/// Links or renames open files. That changes their change time but not their contents, so what is
/// known about them is kept. A writer that changes a file between the two looks around this one
/// call, and also restores its size and modification time, is not noticed. Reading the file again
/// would leave the same gap after that read.
fn relink(
    files: &[&File],
    operation: impl FnOnce() -> rustix::io::Result<()>,
) -> rustix::io::Result<()> {
    let known = files.iter().map(|file| {
        let before = Identity::read(file).ok()?;
        let digest = known(&before)?;
        Some((*file, before, digest))
    });
    let known: Vec<_> = known.collect();
    operation()?;
    for (file, before, digest) in known.into_iter().flatten() {
        if let Ok(after) = Identity::read(file)
            && before.content(&after)
        {
            remember(file, &after, &digest);
        }
    }
    Ok(())
}
/// Forgets one file's digest, as a restart forgets all of them.
#[cfg(test)]
pub(super) fn forget_digest(dev: u64, ino: u64) {
    let mut cache = DIGESTS.lock().unwrap();
    cache.entries.remove(&(dev, ino));
}
/// Bytes read from each file, by device and inode, so that tests notice an extra pass.
#[cfg(test)]
pub(super) static BYTES_READ: Mutex<std::collections::BTreeMap<(u64, u64), u64>> =
    Mutex::new(std::collections::BTreeMap::new());
#[cfg(test)]
fn count_read(identity: &Identity) {
    *BYTES_READ
        .lock()
        .unwrap()
        .entry((identity.dev, identity.ino))
        .or_default() += identity.size;
}
pub(crate) fn hash(file: &mut File) -> Result<String> {
    let before = Identity::read(file)?;
    if before.size > MAX_FILE_BYTES {
        return Err(invalid());
    }
    file.rewind().map_err(io)?;
    let digest = stream(file, None)?;
    #[cfg(test)]
    count_read(&before);
    check(before.unchanged(&Identity::read(file)?))?;
    file.rewind().map_err(io)?;
    remember(file, &before, &digest);
    Ok(digest)
}
fn stream(source: &mut impl Read, mut destination: Option<&mut File>) -> Result<String> {
    let started = Instant::now();
    let mut digest = Context::new(&SHA256);
    let mut buffer = vec![0u8; 1024 * 1024];
    let mut total = 0u64;
    loop {
        if started.elapsed() > TRANSFER_LIMIT {
            return Err(Error::conflict(
                "transfer_timeout",
                "Transfer time budget exceeded; source is retained",
            ));
        }
        if destination.is_none()
            && super::WORKER_HASH
                .try_with(|tx| tx.is_closed())
                .unwrap_or(false)
        {
            return Err(Error::conflict(
                "verification_cancelled",
                "File verification interrupted",
            ));
        }
        let n = source.read(&mut buffer).map_err(|e| {
            if destination.is_some() {
                io(e).at(PathRole::Source)
            } else {
                io(e)
            }
        })?;
        // On shutdown an abandoned verifier must release its permit after the current read.
        if destination.is_none()
            && super::WORKER_HASH
                .try_with(|tx| tx.send(()).is_err())
                .unwrap_or(false)
        {
            return Err(Error::conflict(
                "verification_cancelled",
                "File verification interrupted",
            ));
        }
        if n == 0 {
            break;
        }
        total += n as u64;
        if total > MAX_FILE_BYTES {
            return Err(if destination.is_some() {
                invalid().at(PathRole::Source)
            } else {
                invalid()
            });
        }
        digest.update(&buffer[..n]);
        if let Some(d) = destination.as_mut() {
            d.write_all(&buffer[..n])
                .map_err(|e| io(e).at(PathRole::Stage))?;
        }
    }
    Ok(digest
        .finish()
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}

/// Immutable original-file evidence for an owned replacement. Recovery artifacts are retained.
#[test]
fn abandoned_verification_stops_before_read_and_at_eof() {
    struct CancelAtEof(Option<tokio::sync::watch::Receiver<()>>);
    impl Read for CancelAtEof {
        fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
            // Simulate worker timeout while the last filesystem read is blocked.
            drop(
                self.0
                    .take()
                    .expect("cancelled verifier must not start another read"),
            );
            Ok(0)
        }
    }
    for before in [false, true] {
        let (tx, rx) = tokio::sync::watch::channel(());
        let mut source = CancelAtEof(Some(rx));
        if before {
            drop(source.0.take());
        }
        let err = super::WORKER_HASH
            .sync_scope(tx, || stream(&mut source, None))
            .unwrap_err();
        assert_eq!(err.code(), "verification_cancelled");
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct OldFile {
    pub version: u8,
    pub file_id: i64,
    pub path: String,
    pub metadata: serde_json::Value,
    parent: Parent,
    file: Identity,
    // Pre-digest version-1 journals remain readable, never authority to move observed bytes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sha256: Option<String>,
    quarantine_name: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct Retirement {
    directory: Identity,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    generation: Option<scan::DirGeneration>,
}
impl Plan {
    pub(super) fn source_size(&self) -> u64 {
        self.source_identity.size
    }
    /// True when the previewed source is the same inode with the same content facts
    /// (size and modification time) as a previously captured scan inventory identity.
    pub(super) fn source_matches(&self, captured: &serde_json::Value) -> bool {
        let field = |name: &str| captured.get(name).and_then(serde_json::Value::as_i64);
        let unsigned = |name: &str| captured.get(name).and_then(serde_json::Value::as_u64);
        unsigned("dev") == Some(self.source_identity.dev)
            && unsigned("ino") == Some(self.source_identity.ino)
            && unsigned("size") == Some(self.source_identity.size)
            && field("mtime") == Some(self.source_identity.mtime)
            && field("mtime_ns") == Some(self.source_identity.mtime_ns)
    }
}
impl OldFile {
    pub(super) fn capture(
        file_id: i64,
        path: String,
        metadata: serde_json::Value,
        root: &str,
        operation: &str,
    ) -> Result<Self> {
        Self::capture_named(
            file_id,
            path,
            metadata,
            root,
            format!(".hrrdarr-replaced-{operation}"),
        )
    }
    /// A scan operation can replace several originals in one directory, so its recovery
    /// artifact name carries the typed old-file identity as well as the operation.
    pub(super) fn capture_scan(
        file_id: i64,
        path: String,
        metadata: serde_json::Value,
        root: &str,
        operation: &str,
    ) -> Result<Self> {
        Self::capture_named(
            file_id,
            path,
            metadata,
            root,
            format!(".hrrdarr-replaced-{operation}-{file_id}"),
        )
    }
    fn capture_named(
        file_id: i64,
        path: String,
        metadata: serde_json::Value,
        root: &str,
        quarantine_name: String,
    ) -> Result<Self> {
        (|| {
            validate_path(root)?;
            validate_path(&path)?;
            check(Path::new(&path).starts_with(root) && path != root)?;
            let (parent, name) = parts(&path)?;
            let dir = directory(parent)?;
            let mut file = child(&dir, name, OFlags::RDONLY)?;
            let identity = Identity::read(&file)?;
            let sha256 = hash(&mut file)?;
            let anchor = Parent::read(&dir)?;
            let current = directory(parent)?;
            anchor.verify(&current)?;
            check(identity.unchanged(&Identity::read(&child(&current, name, OFlags::RDONLY)?)?))?;
            Ok(Self {
                version: 1,
                file_id,
                path,
                metadata,
                parent: anchor,
                file: identity,
                sha256: Some(sha256),
                quarantine_name,
            })
        })()
        .map_err(|e: Error| e.at(PathRole::Destination))
    }
    fn parent(&self, role: PathRole) -> Result<File> {
        (|| {
            let dir = directory(parts(&self.path)?.0)?;
            self.parent.verify(&dir)?;
            Ok(dir)
        })()
        .map_err(|e: Error| e.at(role))
    }
    pub(super) fn lacks_legacy_digest(&self) -> bool {
        self.version == 1 && self.sha256.is_none()
    }

    /// An unselected episode keeps this pathname. Verify the recorded identity
    /// without creating any authority for exchange, retirement or deletion.
    pub(super) fn check_retained_legacy(&self) -> Result<()> {
        let role = PathRole::Destination;
        (|| {
            check(self.lacks_legacy_digest())?;
            let file = child(&self.parent(role)?, parts(&self.path)?.1, OFlags::RDONLY)?;
            check(self.file.unchanged(&Identity::read(&file)?))
        })()
        .map_err(|e: Error| e.at(role))
    }
    pub(super) fn digest(&self) -> Result<&str> {
        self.sha256
            .as_deref()
            .filter(|digest| self.version == 1 && digest.len() == 64)
            .ok_or_else(changed)
    }
    fn verify(&self, file: &mut File, role: PathRole) -> Result<()> {
        (|| {
            let expected = self.digest()?;
            check(self.file.content(&Identity::read(file)?))?;
            check(digest_of(file)? == expected)
        })()
        .map_err(|e: Error| e.at(role))
    }
    pub(super) fn verify_original(&self, role: PathRole) -> Result<()> {
        (|| {
            let name = parts(&self.path)?.1;
            let mut file = child(&self.parent(role)?, name, OFlags::RDONLY)?;
            let before = Identity::read(&file)?;
            self.verify(&mut file, role)?;
            check(before.unchanged(&Identity::read(&child(
                &self.parent(role)?,
                name,
                OFlags::RDONLY,
            )?)?))
        })()
        .map_err(|e: Error| e.at(role))
    }
    pub(super) fn prepare_retirement(&self) -> Result<Retirement> {
        self.verify_original(PathRole::Retirement)?;
        self.prepare_retirement_directory()
    }
    fn prepare_retirement_directory(&self) -> Result<Retirement> {
        (|| {
            let parent = self.parent(PathRole::Retirement)?;
            fs::mkdirat(
                &parent,
                self.quarantine_name.as_str(),
                Permissions::from_bits_truncate(0o700),
            )
            .map_err(|e| {
                if e == rustix::io::Errno::EXIST {
                    unowned()
                } else {
                    io(e)
                }
            })?;
            sync(&parent)?;
            let dir: File = fs::openat(
                &parent,
                self.quarantine_name.as_str(),
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Permissions::empty(),
            )
            .map_err(io)?
            .into();
            Ok(Retirement {
                directory: Identity::read(&dir)?,
                generation: Some(scan::DirGeneration::read(&dir).map_err(io)?),
            })
        })()
        .map_err(|e: Error| e.at(PathRole::Retirement))
    }
    /// Renames preserve these facts. They never replace the original digest check.
    pub(super) fn bin_identity(&self) -> crate::recycle_bin::fsops::Identity {
        crate::recycle_bin::fsops::Identity {
            dev: self.file.dev,
            ino: self.file.ino,
            size: self.file.size,
            mtime: self.file.mtime,
            mtime_ns: self.file.mtime_ns,
        }
    }
    /// `<dir>/.hrrdarr-replaced-…/original`: migration 0172's `metadata_files_episode_file_moved`
    /// matches this shape to retire a replaced episode file's metadata documents.
    pub(super) fn recovery_path(&self) -> Result<String> {
        let path = parts(&self.path)?
            .0
            .join(&self.quarantine_name)
            .join("original");
        let path = path.to_str().ok_or_else(changed)?.to_owned();
        validate_path(&path)?;
        Ok(path)
    }
    pub(super) fn recovery_directory(&self, checkpoint: &Retirement) -> Result<File> {
        let dir: File = fs::openat(
            self.parent(PathRole::Retirement)?,
            self.quarantine_name.as_str(),
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Permissions::empty(),
        )
        .map_err(io)?
        .into();
        let generation = scan::DirGeneration::read(&dir).map_err(io)?;
        check(
            checkpoint.directory.same(&Identity::read(&dir)?)
                && checkpoint
                    .generation
                    .is_some_and(|recorded| generation.admits(recorded)),
        )?;
        Ok(dir)
    }
    /// Removes the recovery directory after its original went to the recycle bin. Anything else
    /// put in it stays, and so does the directory.
    pub(super) fn remove_recovery_directory(&self, checkpoint: &Retirement) -> Result<()> {
        (|| {
            self.recovery_directory(checkpoint)?;
            let parent = self.parent(PathRole::Retirement)?;
            match fs::unlinkat(&parent, self.quarantine_name.as_str(), AtFlags::REMOVEDIR) {
                Ok(()) | Err(rustix::io::Errno::NOTEMPTY | rustix::io::Errno::EXIST) => {
                    sync(&parent)
                }
                Err(e) => Err(io(e)),
            }
        })()
        .map_err(|e: Error| e.at(PathRole::Retirement))
    }
    pub(super) fn retire(&self, checkpoint: &Retirement) -> Result<()> {
        (|| {
            let dir = self.recovery_directory(checkpoint)?;
            if optional(&dir, "original")?.is_none() {
                let parent = self.parent(PathRole::Retirement)?;
                let name = parts(&self.path)?.1;
                let mut original = child(&parent, name, OFlags::RDONLY)?;
                self.verify(&mut original, PathRole::Retirement)?;
                check(self.file.unchanged(&Identity::read(&child(
                    &parent,
                    name,
                    OFlags::RDONLY,
                )?)?))?;
                relink(&[&original], || {
                    fs::renameat_with(&parent, name, &dir, "original", RenameFlags::NOREPLACE)
                })
                .map_err(io)?;
                sync(&parent)?;
                sync(&dir)?;
            }
            // A re-created original pathname is never touched on retry.
            self.verify(
                &mut child(&dir, "original", OFlags::RDONLY)?,
                PathRole::Retirement,
            )
        })()
        .map_err(|e: Error| e.at(PathRole::Retirement))
    }
}

impl Plan {
    /// Stage/media remains the immutable new-byte witness throughout the exchange.
    pub(super) fn exchange(&self, stage: &Stage, old: &OldFile) -> Result<()> {
        (|| {
            check(old.path == self.destination)?;
            let (_, parent) = self.parents()?;
            let dir = self.stage_dir(stage, &parent)?;
            let mut media =
                child(&dir, "media", OFlags::RDONLY).map_err(|e| e.at(PathRole::Stage))?;
            verify(&mut media, stage).map_err(|e| e.at(PathRole::Stage))?;
            let mut destination = child(&parent, parts(&self.destination)?.1, OFlags::RDONLY)?;
            let current = Identity::read(&destination)?;
            if stage.file.same(&current) {
                verify(&mut destination, stage)?;
                old.verify(
                    &mut child(&dir, "original", OFlags::RDONLY)
                        .map_err(|e| e.at(PathRole::Stage))?,
                    PathRole::Stage,
                )?;
                sync(&dir).map_err(|e| e.at(PathRole::Stage))?;
                return sync(&parent);
            }
            old.verify(&mut destination, PathRole::Destination)?;
            if optional(&dir, "original")
                .map_err(|e| e.at(PathRole::Stage))?
                .is_none()
            {
                relink(&[&media], || {
                    fs::linkat(&dir, "media", &dir, "original", AtFlags::empty())
                })
                .map_err(|e| io(e).at(PathRole::Stage))?;
                sync(&dir).map_err(|e| e.at(PathRole::Stage))?;
            }
            verify(
                &mut child(&dir, "original", OFlags::RDONLY).map_err(|e| e.at(PathRole::Stage))?,
                stage,
            )
            .map_err(|e| e.at(PathRole::Stage))?;
            // Re-open the name while the verified inode is still pinned by `destination`.
            check(current.unchanged(&Identity::read(&child(
                &parent,
                parts(&self.destination)?.1,
                OFlags::RDONLY,
            )?)?))?;
            let name = parts(&self.destination)?.1;
            relink(&[&media, &destination], || {
                fs::renameat_with(&dir, "original", &parent, name, RenameFlags::EXCHANGE)
            })
            .map_err(ambiguous)?;
            sync(&dir).map_err(|e| e.at(PathRole::Stage))?;
            sync(&parent)?;
            verify(
                &mut child(&parent, parts(&self.destination)?.1, OFlags::RDONLY)?,
                stage,
            )?;
            old.verify(
                &mut child(&dir, "original", OFlags::RDONLY).map_err(|e| e.at(PathRole::Stage))?,
                PathRole::Stage,
            )
        })()
        .map_err(|e: Error| e.at(PathRole::Destination))
    }
    pub(super) fn restore_exchange(&self, stage: &Stage, old: &OldFile) -> Result<()> {
        (|| {
            check(old.path == self.destination)?;
            let (_, parent) = self.parents()?;
            let dir = self.stage_dir(stage, &parent)?;
            verify(
                &mut child(&dir, "media", OFlags::RDONLY).map_err(|e| e.at(PathRole::Stage))?,
                stage,
            )
            .map_err(|e| e.at(PathRole::Stage))?;
            let mut destination = child(&parent, parts(&self.destination)?.1, OFlags::RDONLY)?;
            if old.file.same(&Identity::read(&destination)?) {
                old.verify(&mut destination, PathRole::Destination)?;
                if let Some(mut original) =
                    optional(&dir, "original").map_err(|e| e.at(PathRole::Stage))?
                {
                    verify(&mut original, stage).map_err(|e| e.at(PathRole::Stage))?;
                }
                sync(&dir).map_err(|e| e.at(PathRole::Stage))?;
                return sync(&parent);
            }
            let mut original =
                child(&dir, "original", OFlags::RDONLY).map_err(|e| e.at(PathRole::Stage))?;
            let before = Identity::read(&original).map_err(|e| e.at(PathRole::Stage))?;
            let current = Identity::read(&destination)?;
            verify(&mut destination, stage)?;
            old.verify(&mut original, PathRole::Stage)?;
            check(before.unchanged(&Identity::read(&child(&dir, "original", OFlags::RDONLY)?)?))
                .map_err(|e| e.at(PathRole::Stage))?;
            check(current.unchanged(&Identity::read(&child(
                &parent,
                parts(&self.destination)?.1,
                OFlags::RDONLY,
            )?)?))?;
            let name = parts(&self.destination)?.1;
            relink(&[&original, &destination], || {
                fs::renameat_with(&dir, "original", &parent, name, RenameFlags::EXCHANGE)
            })
            .map_err(ambiguous)?;
            sync(&dir).map_err(|e| e.at(PathRole::Stage))?;
            sync(&parent)?;
            old.verify(
                &mut child(&parent, parts(&self.destination)?.1, OFlags::RDONLY)?,
                PathRole::Destination,
            )?;
            verify(
                &mut child(&dir, "original", OFlags::RDONLY).map_err(|e| e.at(PathRole::Stage))?,
                stage,
            )
            .map_err(|e| e.at(PathRole::Stage))
        })()
        .map_err(|e: Error| e.at(PathRole::Destination))
    }
}
impl OldFile {
    pub(super) fn prepare_exchange_retirement(
        &self,
        plan: &Plan,
        stage: &Stage,
    ) -> Result<Retirement> {
        (|| {
            let (_, parent) = plan.parents()?;
            let dir = plan.stage_dir(stage, &parent)?;
            self.verify(
                &mut child(&dir, "original", OFlags::RDONLY).map_err(|e| e.at(PathRole::Stage))?,
                PathRole::Stage,
            )?;
            self.prepare_retirement_directory()
        })()
        .map_err(|e: Error| e.at(PathRole::Retirement))
    }
    pub(super) fn retire_exchanged(
        &self,
        plan: &Plan,
        stage: &Stage,
        checkpoint: &Retirement,
    ) -> Result<()> {
        (|| {
            let (_, parent) = plan.parents()?;
            let source = plan.stage_dir(stage, &parent)?;
            let destination = self.recovery_directory(checkpoint)?;
            if optional(&destination, "original")?.is_none() {
                let mut original = child(&source, "original", OFlags::RDONLY)
                    .map_err(|e| e.at(PathRole::Stage))?;
                let before = Identity::read(&original).map_err(|e| e.at(PathRole::Stage))?;
                self.verify(&mut original, PathRole::Stage)?;
                check(before.unchanged(&Identity::read(&child(
                    &source,
                    "original",
                    OFlags::RDONLY,
                )?)?))
                .map_err(|e| e.at(PathRole::Stage))?;
                relink(&[&original], || {
                    fs::renameat_with(
                        &source,
                        "original",
                        &destination,
                        "original",
                        RenameFlags::NOREPLACE,
                    )
                })
                .map_err(ambiguous)?;
            }
            sync(&source).map_err(|e| e.at(PathRole::Stage))?;
            sync(&destination)?;
            self.verify(
                &mut child(&destination, "original", OFlags::RDONLY)?,
                PathRole::Retirement,
            )?;
            check(
                optional(&source, "original")
                    .map_err(|e| e.at(PathRole::Stage))?
                    .is_none(),
            )
            .map_err(|e| e.at(PathRole::Stage))
        })()
        .map_err(|e: Error| e.at(PathRole::Retirement))
    }
}

#[cfg(test)]
mod diagnostic_tests {
    use super::*;
    use crate::import::PathBoundary;

    #[test]
    fn title_folders_are_created_only_below_a_present_library_root() {
        let scratch = std::env::temp_dir().join(format!("hrrdarr-title-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&scratch).unwrap();
        let library = |has_files| LibraryRoot {
            path: scratch.join("library").to_str().unwrap().into(),
            has_files,
        };
        let title = scratch.join("library/A/Harbor (2020)");
        let create = |has_files| {
            create_title_folder(&library(has_files), title.to_str().unwrap())
                .map_err(|e| e.prepare_failure_code())
        };
        assert_eq!(create(false), Err(Some("hc021_root_missing_prepare")));
        assert!(!scratch.join("library").exists());
        // An empty root whose library has recorded files is an unmounted disk, not a new library.
        std::fs::create_dir(scratch.join("library")).unwrap();
        assert_eq!(create(true), Err(Some("hc021_root_missing_prepare")));
        assert!(!scratch.join("library/A").exists());
        std::fs::create_dir(scratch.join("library/Other")).unwrap();
        assert_eq!(create(true), Ok(()));
        assert!(title.is_dir());
        assert_eq!(create(true), Ok(()));
        std::fs::remove_dir_all(scratch.join("library/A")).unwrap();
        std::os::unix::fs::symlink(&scratch, scratch.join("library/A")).unwrap();
        assert_eq!(create(false), Err(Some("hc021_root_invalid_prepare")));
        assert!(!scratch.join("Harbor (2020)").exists());
        std::fs::remove_dir_all(&scratch).unwrap();
    }
    #[test]
    fn syscall_classification_and_ambiguous_endpoints_preserve_public_codes() {
        for (errno, expected) in [
            (rustix::io::Errno::NOENT, "source_missing_precommit"),
            (rustix::io::Errno::ACCESS, "source_denied_precommit"),
            (rustix::io::Errno::LOOP, "source_invalid_precommit"),
            (rustix::io::Errno::NOTDIR, "source_invalid_precommit"),
            (rustix::io::Errno::IO, "source_io_precommit"),
        ] {
            let error = io(errno)
                .at(PathRole::Source)
                .boundary(PathBoundary::Precommit);
            assert_eq!(error.code(), "filesystem_error");
            assert_eq!(error.path_failure_code(), Some(expected));
        }
        let error = ambiguous(rustix::io::Errno::ACCESS)
            .at(PathRole::Destination)
            .boundary(PathBoundary::Precommit);
        assert_eq!(error.code(), "filesystem_error");
        assert!(error.path_failure_code().is_none());
        assert!(error.prepare_failure_code().is_none());
        let error = changed()
            .at(PathRole::Stage)
            .at(PathRole::Retirement)
            .boundary(PathBoundary::Cleanup);
        assert_eq!(error.path_failure_code(), Some("stage_changed_cleanup"));
        assert_eq!(
            unowned()
                .at(PathRole::Stage)
                .boundary(PathBoundary::Precommit)
                .path_failure_code(),
            Some("stage_invalid_precommit")
        );
    }
}
