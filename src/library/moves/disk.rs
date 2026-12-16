//! Descriptor-relative walks; never unlink, overwrite, follow links or adopt
//! an unrecorded staging directory. Cross-device originals remain recoverable.
use super::{Plan, Result, changed};
use rustix::fs::{self, AtFlags, Dir, FileType, Mode, OFlags, RenameFlags};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs::File,
    io::{Read, Write},
    os::{fd::AsRawFd, unix::fs::MetadataExt},
    path::Path,
    time::{Duration, Instant},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Id(u64, u64, Option<crate::rename::DirGeneration>);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Proof {
    old_parent: Id,
    new_parent: Id,
    original: Id,
    entries: BTreeMap<String, Stamp>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Stamp {
    id: Id,
    directory: bool,
    bytes: u64,
    ctime: (i64, i64),
    mtime: (i64, i64),
}

const MAX_ENTRIES: usize = 1024;
const MAX_DEPTH: usize = 12;
const MAX_BYTES: u64 = 1 << 40;
const COPY_TIMEOUT: Duration = Duration::from_secs(6 * 3600);
const FLAGS: OFlags = OFlags::CLOEXEC
    .union(OFlags::NOFOLLOW)
    .union(OFlags::NONBLOCK);

fn failure<T>(_: T) -> super::Error {
    changed()
}
fn heartbeat(end: Instant) -> Result<()> {
    if Instant::now() >= end
        || crate::import::WORKER_HASH
            .try_with(|s| s.send(()).is_err())
            .unwrap_or(false)
    {
        return Err(changed());
    }
    Ok(())
}
fn id(f: &File) -> Result<Id> {
    let m = f.metadata().map_err(failure)?;
    let generation = if m.is_dir() {
        Some(
            crate::rename::DirGeneration::read(f)
                .map_err(failure)?
                .ok_or_else(changed)?,
        )
    } else {
        None
    };
    Ok(Id(m.dev(), m.ino(), generation))
}
fn split(path: &str) -> Result<(&str, &str)> {
    path.rsplit_once('/')
        .filter(|(p, n)| !p.is_empty() && !n.is_empty())
        .ok_or_else(changed)
}
fn parent(path: &str) -> Result<File> {
    crate::import::filesystem_directory(Path::new(split(path)?.0)).map_err(failure)
}
fn child(dir: &File, name: &str, flags: OFlags) -> Result<File> {
    Ok(
        fs::openat(dir, name, FLAGS | flags, Mode::from_raw_mode(0o600))
            .map_err(failure)?
            .into(),
    )
}
fn directory(dir: &File, name: &str) -> Result<File> {
    child(dir, name, OFlags::RDONLY | OFlags::DIRECTORY)
}
fn observe(dir: &File, name: &str) -> Result<Option<Id>> {
    match fs::statat(dir, name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(m) if FileType::from_raw_mode(m.st_mode) == FileType::Directory => {
            Ok(Some(id(&directory(dir, name)?)?))
        }
        Err(rustix::io::Errno::NOENT) => Ok(None),
        _ => Err(changed()),
    }
}
fn walk(
    dir: &File,
    root: Id,
    prefix: &str,
    entries: &mut BTreeMap<String, Stamp>,
    end: Instant,
) -> Result<()> {
    if prefix.matches('/').count() > MAX_DEPTH {
        return Err(changed());
    }
    for item in Dir::read_from(dir).map_err(failure)? {
        heartbeat(end)?;
        let item = item.map_err(failure)?;
        let name = item.file_name().to_str().map_err(failure)?;
        if matches!(name, "." | "..") {
            continue;
        }
        let path = format!("{prefix}{name}");
        if entries.len() >= MAX_ENTRIES
            || path.len() > 2048
            || name.contains('\\')
            || name.chars().any(char::is_control)
        {
            return Err(changed());
        }
        let stat = fs::statat(dir, name, AtFlags::SYMLINK_NOFOLLOW).map_err(failure)?;
        let is_dir = match FileType::from_raw_mode(stat.st_mode) {
            FileType::Directory => true,
            FileType::RegularFile => false,
            _ => return Err(changed()),
        };
        let f = child(dir, name, OFlags::RDONLY)?;
        let m = f.metadata().map_err(failure)?;
        if root.0 != m.dev()
            || m.ino() != stat.st_ino as u64
            || !(m.is_dir() || m.is_file())
            || m.is_dir() != is_dir
        {
            return Err(changed());
        }
        let stamp = Stamp {
            id: id(&f)?,
            directory: is_dir,
            bytes: if is_dir { 0 } else { m.len() },
            ctime: (m.ctime(), m.ctime_nsec()),
            mtime: (m.mtime(), m.mtime_nsec()),
        };
        entries.insert(path.clone(), stamp);
        if is_dir {
            walk(&f, root, &format!("{path}/"), entries, end)?;
        }
    }
    Ok(())
}
fn tree(dir: &File, end: Instant) -> Result<BTreeMap<String, Stamp>> {
    let mut tree = BTreeMap::new();
    walk(dir, id(dir)?, "", &mut tree, end)?;
    Ok(tree)
}
impl Proof {
    pub(super) fn cross(&self) -> bool {
        self.old_parent.0 != self.new_parent.0
    }
    pub(super) fn bytes(&self) -> Result<u64> {
        self.entries.values().try_fold(0u64, |n, s| {
            n.checked_add(s.bytes)
                .filter(|v| *v <= MAX_BYTES)
                .ok_or_else(changed)
        })
    }
    pub(super) fn contains(&self, name: &str) -> bool {
        self.entries.get(name).is_some_and(|s| !s.directory)
    }
    pub(super) fn count(&self) -> usize {
        self.entries.values().filter(|s| !s.directory).count()
    }
}
pub(super) fn inspect(old: &str, new: &str) -> Result<Proof> {
    let src = parent(old)?;
    let dst = parent(new)?;
    let original = directory(&src, split(old)?.1)?;
    for dir in [&src, &dst] {
        fs::accessat(
            dir,
            ".",
            fs::Access::READ_OK | fs::Access::WRITE_OK | fs::Access::EXEC_OK,
            AtFlags::EACCESS,
        )
        .map_err(failure)?;
    }
    if observe(&dst, split(new)?.1)?.is_some() || id(&original)?.0 != id(&src)?.0 {
        return Err(changed());
    }
    let proof = Proof {
        old_parent: id(&src)?,
        new_parent: id(&dst)?,
        original: id(&original)?,
        entries: tree(&original, Instant::now() + Duration::from_secs(15))?,
    };
    proof.bytes()?;
    // A bound destination inside the source could recursively copy the stage.
    if proof.original == proof.new_parent
        || proof
            .entries
            .values()
            .any(|s| s.directory && s.id == proof.new_parent)
    {
        return Err(changed());
    }
    if proof.cross() {
        // Probe anonymous staging support before admitting any visible effect.
        let _probe = fs::openat(
            &dst,
            ".",
            OFlags::TMPFILE | OFlags::WRONLY | OFlags::CLOEXEC,
            Mode::RUSR | Mode::WUSR,
        )
        .map_err(failure)?;
    }
    Ok(proof)
}

fn checked(dir: &File, name: &str, expected: Id) -> Result<File> {
    let f = directory(dir, name)?;
    if id(&f)? != expected {
        return Err(changed());
    }
    Ok(f)
}
fn create(dir: &File, name: &str) -> Result<File> {
    fs::mkdirat(dir, name, Mode::from_raw_mode(0o700)).map_err(failure)?;
    dir.sync_all().map_err(failure)?;
    directory(dir, name)
}
fn rename(from: &File, old: &str, to: &File, new: &str, expected: Id) -> Result<()> {
    checked(from, old, expected)?;
    fs::renameat_with(from, old, to, new, RenameFlags::NOREPLACE).map_err(failure)?;
    to.sync_all().map_err(failure)?;
    from.sync_all().map_err(failure)?;
    checked(to, new, expected)?;
    Ok(())
}
fn parents(p: &Plan) -> Result<(File, File)> {
    let src = parent(&p.source)?;
    let dst = parent(&p.destination)?;
    if id(&src)? != p.proof.old_parent || id(&dst)? != p.proof.new_parent {
        return Err(changed());
    }
    Ok((src, dst))
}
pub(super) fn stage(p: &Plan) -> Result<Id> {
    let (src, dst) = parents(p)?;
    let old = split(&p.source)?.1;
    let retained = split(p.recovery.as_deref().ok_or_else(changed)?)?.1;
    if observe(&src, old)? != Some(p.proof.original) || observe(&src, retained)?.is_some() {
        return Err(changed());
    }
    if observe(&dst, split(&p.destination)?.1)?.is_some() {
        return Err(changed());
    }
    id(&create(&dst, &p.stage)?)
}

fn nested(root: &File, path: &str) -> Result<File> {
    let mut dir = root.try_clone().map_err(failure)?;
    if let Some((parent, _)) = path.rsplit_once('/') {
        for name in parent.split('/') {
            dir = directory(&dir, name)?;
        }
    }
    Ok(dir)
}

// An interrupted file copy leaves no partial pathname. Never append to a
// pre-existing stage entry, even when the bytes look like a valid prefix.
fn transfer(
    src: &File,
    dst: &File,
    name: &str,
    stamp: &Stamp,
    existing: Option<&Stamp>,
    copy: bool,
    end: Instant,
) -> Result<()> {
    let mut from = child(src, name, OFlags::RDONLY)?;
    if id(&from)? != stamp.id || from.metadata().map_err(failure)?.len() != stamp.bytes {
        return Err(changed());
    }
    let mut buffer = vec![0; 256 * 1024];
    let mut left = stamp.bytes;
    if let Some(saved) = existing {
        let mut file = child(dst, name, OFlags::RDONLY)?;
        let meta = file.metadata().map_err(failure)?;
        if id(&file)? != saved.id
            || saved.bytes != stamp.bytes
            || !meta.is_file()
            || meta.len() != stamp.bytes
            || meta.nlink() != 1
        {
            return Err(changed());
        }
        let mut other = vec![0; buffer.len()];
        while left > 0 {
            heartbeat(end)?;
            let n = left.min(buffer.len() as u64) as usize;
            from.read_exact(&mut buffer[..n]).map_err(failure)?;
            file.read_exact(&mut other[..n]).map_err(failure)?;
            if buffer[..n] != other[..n] {
                return Err(changed());
            }
            left -= n as u64;
        }
    } else if copy {
        let mut temp: File = fs::openat(
            dst,
            ".",
            OFlags::TMPFILE | OFlags::WRONLY | OFlags::CLOEXEC,
            Mode::RUSR | Mode::WUSR,
        )
        .map_err(failure)?
        .into();
        while left > 0 {
            heartbeat(end)?;
            let n = left.min(buffer.len() as u64) as usize;
            from.read_exact(&mut buffer[..n]).map_err(failure)?;
            temp.write_all(&buffer[..n]).map_err(failure)?;
            left -= n as u64;
        }
        temp.sync_all().map_err(failure)?;
        heartbeat(end)?;
        let link = format!("/proc/self/fd/{}", temp.as_raw_fd());
        fs::linkat(fs::CWD, link.as_str(), dst, name, AtFlags::SYMLINK_FOLLOW).map_err(failure)?;
        dst.sync_all().map_err(failure)?;
    } else {
        return Err(changed());
    }
    Ok(())
}
fn mirror(src: &File, dst: &File, proof: &Proof, copy: bool, end: Instant) -> Result<()> {
    let current = tree(dst, end)?;
    if current.iter().any(|(path, stamp)| {
        proof
            .entries
            .get(path)
            .is_none_or(|s| s.directory != stamp.directory)
    }) {
        return Err(changed());
    }
    for (path, stamp) in &proof.entries {
        heartbeat(end)?;
        let name = path.rsplit('/').next().ok_or_else(changed)?;
        let parent = nested(dst, path)?;
        if stamp.directory {
            if !current.contains_key(path) {
                if !copy {
                    return Err(changed());
                }
                create(&parent, name)?;
            }
        } else {
            transfer(
                &nested(src, path)?,
                &parent,
                name,
                stamp,
                current.get(path),
                copy,
                end,
            )?;
        }
    }
    if !copy && tree(dst, end)? != current {
        return Err(changed());
    }
    dst.sync_all().map_err(failure)
}
pub(super) fn execute(p: &Plan, stage: Option<Id>) -> Result<()> {
    let end = Instant::now() + COPY_TIMEOUT;
    let (src, dst) = parents(p)?;
    let old = split(&p.source)?.1;
    let new = split(&p.destination)?.1;
    let before = observe(&src, old)?;
    let after = observe(&dst, new)?;
    let proof = &p.proof;
    if !proof.cross() {
        if before == Some(proof.original) && after.is_none() {
            let source = checked(&src, old, proof.original)?;
            if tree(&source, end)? != proof.entries {
                return Err(changed());
            }
            rename(&src, old, &dst, new, proof.original)?;
        }
        let (a, b) = parents(p)?;
        if observe(&a, old)?.is_some()
            || tree(&checked(&b, new, proof.original)?, end)? != proof.entries
        {
            return Err(changed());
        }
        return Ok(());
    }
    let expected = stage.ok_or_else(changed)?;
    let retained = split(p.recovery.as_deref().ok_or_else(changed)?)?.1;
    let owner = match (before, observe(&src, retained)?) {
        (Some(v), None) if v == proof.original => old,
        (None, Some(v)) if v == proof.original && after == Some(expected) => retained,
        _ => return Err(changed()),
    };
    let source = checked(&src, owner, proof.original)?;
    if tree(&source, end)? != proof.entries {
        return Err(changed());
    }
    match (observe(&dst, &p.stage)?, after) {
        (Some(v), None) if v == expected => {
            let stage = checked(&dst, &p.stage, expected)?;
            mirror(&source, &stage, proof, true, end)?;
            mirror(&source, &stage, proof, false, end)?;
            if tree(&source, end)? != proof.entries {
                return Err(changed());
            }
            parents(p)?;
            rename(&dst, &p.stage, &dst, new, expected)?;
        }
        (None, Some(v)) if v == expected => {
            mirror(&source, &checked(&dst, new, expected)?, proof, false, end)?
        }
        _ => return Err(changed()),
    }
    if owner == old {
        parents(p)?;
        checked(&dst, new, expected)?;
        if tree(&source, end)? != proof.entries {
            return Err(changed());
        }
        rename(&src, old, &src, retained, proof.original)?;
    }
    let (a, b) = parents(p)?;
    checked(&a, retained, proof.original)?;
    checked(&b, new, expected)?;
    if observe(&a, old)?.is_some() {
        return Err(changed());
    }
    Ok(())
}
