//! Blocking, descriptor-relative rename primitives. Every traversed component and leaf is opened
//! without following symlinks (the same anchored walk the importer and recycle bin use). A move
//! is one `renameat2(RENAME_NOREPLACE)` inside a single filesystem, which is atomic: either the
//! old or the new name exists, never both and never neither. Cross-device moves are refused, not
//! emulated by copying.
use super::DirGeneration;
use crate::recycle_bin::fsops::{FsError, open_dir, split};
use rustix::fs::{self, AtFlags, Dir, FileType, Mode, OFlags, RenameFlags};
use serde::{Deserialize, Serialize};
use std::{
    fs::{File, Metadata},
    os::unix::fs::MetadataExt,
    time::SystemTime,
};

/// Entries read when searching a directory for sidecars; larger directories are refused.
pub(crate) const MAX_DIR_ENTRIES: usize = 50_000;
/// Sidecars moved together with one media file.
pub(crate) const MAX_SIDECARS: usize = 64;
/// Extensions treated as sidecars of a media file (same stem followed by a dot).
const SIDECAR_EXTENSIONS: &[&str] = &[
    "srt",
    "ass",
    "ssa",
    "sub",
    "idx",
    "sup",
    "vtt",
    "nfo",
    "xml",
    "jpg",
    "jpeg",
    "png",
    "tbn",
    "metathumb",
    "sfv",
    "md5",
    "cue",
    "smi",
    "rt",
    "aqt",
    "txt",
    "utf",
    "utf8",
    "jss",
    "psb",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MoveError {
    Missing,
    Exists,
    Changed,
    CrossDevice,
    Unsafe,
    Denied,
    NotRegular,
    TooLarge,
    Io,
}
impl MoveError {
    pub(crate) fn code(self) -> &'static str {
        match self {
            Self::Missing => "source_missing",
            Self::Exists => "destination_exists",
            Self::Changed => "source_changed",
            Self::CrossDevice => "cross_device",
            Self::Unsafe => "path_unsafe",
            Self::Denied => "permission_denied",
            Self::NotRegular => "file_not_regular",
            Self::TooLarge => "directory_too_large",
            Self::Io => "filesystem_error",
        }
    }
}
impl From<FsError> for MoveError {
    fn from(e: FsError) -> Self {
        match e {
            FsError::Missing => Self::Missing,
            FsError::Denied => Self::Denied,
            FsError::NotRegular => Self::NotRegular,
            FsError::Unsafe => Self::Unsafe,
            FsError::Changed => Self::Changed,
            FsError::Exists => Self::Exists,
            FsError::Limit => Self::TooLarge,
            FsError::Io => Self::Io,
        }
    }
}
fn errno(e: rustix::io::Errno) -> MoveError {
    match e {
        rustix::io::Errno::NOENT => MoveError::Missing,
        rustix::io::Errno::EXIST | rustix::io::Errno::NOTEMPTY => MoveError::Exists,
        rustix::io::Errno::XDEV => MoveError::CrossDevice,
        rustix::io::Errno::LOOP | rustix::io::Errno::NOTDIR => MoveError::Unsafe,
        rustix::io::Errno::ACCESS | rustix::io::Errno::PERM | rustix::io::Errno::ROFS => {
            MoveError::Denied
        }
        _ => MoveError::Io,
    }
}
type R<T> = std::result::Result<T, MoveError>;

/// Device and inode, stored as signed integers (bit casts) so they fit database columns.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Ident {
    pub dev: i64,
    pub ino: i64,
}
impl Ident {
    fn of(stat: &fs::Stat) -> Self {
        Self {
            dev: stat.st_dev as u64 as i64,
            ino: stat.st_ino as u64 as i64,
        }
    }
}

// Device/inode identify a live descriptor, not an incarnation across restarts. ctime
// changes on rename and directory mtime on unrelated siblings, so use birth time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
struct Directory {
    #[serde(flatten)]
    id: Ident,
    generation: DirGeneration,
}
fn generation(dir: &File) -> R<DirGeneration> {
    DirGeneration::read(dir).map_err(|_| MoveError::Io)
}
impl Directory {
    fn read(dir: &File) -> R<Self> {
        let m = dir.metadata().map_err(|_| MoveError::Io)?;
        Ok(Self {
            id: Ident {
                dev: m.dev() as i64,
                ino: m.ino() as i64,
            },
            generation: generation(dir)?,
        })
    }
    fn check(self, path: &str) -> R<()> {
        if Directory::read(&open_dir(path)?)? != self {
            return Err(MoveError::Changed);
        }
        Ok(())
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Proof {
    root: Directory,
    source: Directory,
    // Missing season folders may be created by the journaled move.
    #[serde(deserialize_with = "Deserialize::deserialize")]
    destination: Option<Directory>,
    content: Content,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Content {
    File { created: SystemTime, sha256: String },
    Directory(DirGeneration),
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Witness {
    #[serde(flatten)]
    pub id: Ident,
    // Old journals contain only (dev, ino). They are readable, not permission to move.
    proof: Option<Proof>,
}
impl Witness {
    pub(crate) fn unverified(id: Ident) -> Self {
        Self { id, proof: None }
    }
    pub(crate) fn verified(&self, kind: Kind) -> bool {
        self.proof
            .as_ref()
            .is_some_and(|p| match (kind, &p.content) {
                (Kind::File, Content::File { sha256, .. }) => {
                    sha256.len() == 64 && sha256.bytes().all(|b| b.is_ascii_hexdigit())
                }
                (Kind::Dir, Content::Directory(_)) => true,
                _ => false,
            })
    }
    pub(crate) fn needs_destination(&self) -> bool {
        self.proof.as_ref().is_some_and(|p| p.destination.is_none())
    }
    /// The journal is already durable. Seal a newly created season directory before
    /// the first file moves; after a crash an unsealed intent can only be at source.
    pub(crate) fn bind_destination(
        &mut self,
        root: &str,
        old: &str,
        new: &str,
        kind: Kind,
        sidecars: &mut [Sidecar],
    ) -> R<()> {
        let (op, _) = parent_and_name(old)?;
        let (np, _) = parent_and_name(new)?;
        let proof = self.proof.as_ref().ok_or(MoveError::Changed)?;
        if kind != Kind::File || !within(root, old) || !within(root, new) {
            return Err(MoveError::Unsafe);
        }
        proof.root.check(root)?;
        proof.source.check(&op)?;
        for (from, to, witness) in std::iter::once((old, new, &*self)).chain(
            sidecars
                .iter()
                .map(|s| (s.old.as_str(), s.new.as_str(), &s.ident)),
        ) {
            if !witness.verified(kind)
                || !witness.needs_destination()
                || parent_and_name(from)?.0 != op
                || parent_and_name(to)?.0 != np
                || pair_state(from, to, kind, witness.id)? != PairState::Source
            {
                return Err(MoveError::Changed);
            }
        }
        let dir = destination_parent(root, &np, proof.root)?;
        let id = Directory::read(&dir)?;
        id.check(&np)?;
        for witness in std::iter::once(self).chain(sidecars.iter_mut().map(|s| &mut s.ident)) {
            witness
                .proof
                .as_mut()
                .ok_or(MoveError::Changed)?
                .destination = Some(id);
        }
        Ok(())
    }
    /// A fresh intent must still be wholly at source. Only explicit legacy recovery
    /// may admit a group whose media or sidecars have already moved.
    pub(crate) fn admit(
        &mut self,
        root: &str,
        old: &str,
        new: &str,
        kind: Kind,
        sidecars: &mut [Sidecar],
        allow_moved: bool,
    ) -> R<()> {
        let entry = Opened::read(root, old, new, kind, self)?;
        if (!allow_moved && entry.state != PairState::Source)
            || (kind == Kind::Dir && !sidecars.is_empty())
        {
            return Err(MoveError::Changed);
        }
        for side in sidecars {
            let file = Opened::read(root, &side.old, &side.new, Kind::File, &side.ident)?;
            if (!allow_moved && file.state != PairState::Source)
                || entry.proof.root != file.proof.root
                || entry.proof.source != file.proof.source
                || entry.proof.destination != file.proof.destination
            {
                return Err(MoveError::Changed);
            }
            side.ident.proof = Some(file.proof);
        }
        entry.check_leaf()?;
        self.proof = Some(entry.proof);
        Ok(())
    }
}
/// Where an entry is parked for the middle of a two-step case-only rename. It depends only on
/// the journalled identity, so recovery can find the entry without any extra journal field, and
/// it stays short enough for any name length.
pub(crate) fn transit_name(ident: Ident) -> String {
    format!(
        ".hrrdarr-case-{:x}-{:x}",
        ident.dev as u64, ident.ino as u64
    )
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    File,
    Dir,
}
fn kind_ok(stat: &fs::Stat, kind: Kind) -> bool {
    let t = FileType::from_raw_mode(stat.st_mode);
    match kind {
        Kind::File => t == FileType::RegularFile,
        Kind::Dir => t == FileType::Directory,
    }
}
fn stat_in(dir: &File, name: &str) -> R<Option<fs::Stat>> {
    match fs::statat(dir, name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(s) => Ok(Some(s)),
        Err(rustix::io::Errno::NOENT) => Ok(None),
        Err(e) => Err(errno(e)),
    }
}
fn parent_and_name(path: &str) -> R<(String, String)> {
    split(path).map_err(MoveError::from)
}
/// Identity of a regular file or directory at `path`; `None` when absent. A symlink is never
/// followed and never accepted.
pub(crate) fn observe(path: &str, kind: Kind) -> R<Option<Ident>> {
    let (parent, name) = parent_and_name(path)?;
    let dir = match open_dir(&parent) {
        Ok(d) => d,
        Err(FsError::Missing) => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    leaf_id(&dir, &name, kind)
}
fn leaf_id(dir: &File, name: &str, kind: Kind) -> R<Option<Ident>> {
    match stat_in(dir, name)? {
        None => Ok(None),
        Some(s) if kind_ok(&s, kind) => Ok(Some(Ident::of(&s))),
        Some(_) => Err(MoveError::NotRegular),
    }
}
/// True when both paths are under `root` (exclusive) by whole components.
pub(crate) fn within(root: &str, path: &str) -> bool {
    let root = root.trim_end_matches('/');
    path.len() > root.len() + 1 && path.starts_with(root) && path.as_bytes()[root.len()] == b'/'
}
fn names(dir: &File) -> R<Vec<String>> {
    let mut out = vec![];
    let entries = Dir::read_from(dir).map_err(errno)?;
    for (seen, item) in entries.enumerate() {
        if seen >= MAX_DIR_ENTRIES {
            return Err(MoveError::TooLarge);
        }
        let item = item.map_err(errno)?;
        if let Ok(n) = item.file_name().to_str() {
            if !matches!(n, "." | "..") {
                out.push(n.to_owned());
            }
        }
    }
    Ok(out)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Probe {
    /// Source present, destination free (missing directories would be created).
    Ready,
    /// Names differ only by case and no distinct destination entry exists.
    CaseOnly,
    Exists,
    SourceMissing,
    Unsafe,
}
/// Read-only feasibility check shared by previews and execution.
pub(crate) fn probe(root: &str, old: &str, new: &str, kind: Kind) -> Probe {
    if !within(root, old) || !within(root, new) {
        return Probe::Unsafe;
    }
    let inner = || -> R<Probe> {
        let (op, on) = parent_and_name(old)?;
        let (np, nn) = parent_and_name(new)?;
        let od = open_dir(&op)?;
        match stat_in(&od, &on)? {
            None => return Ok(Probe::SourceMissing),
            Some(s) if !kind_ok(&s, kind) => return Err(MoveError::NotRegular),
            Some(_) => {}
        }
        // The deepest existing ancestor of the destination parent must be reachable without links.
        let mut ancestor = np.clone();
        let nd = loop {
            match open_dir(&ancestor) {
                Ok(d) => break d,
                Err(FsError::Missing) => {
                    let cut = ancestor.rfind('/').ok_or(MoveError::Unsafe)?;
                    if cut == 0 {
                        return Err(MoveError::Unsafe);
                    }
                    ancestor.truncate(cut);
                    if !within(root, &format!("{ancestor}/x"))
                        && ancestor != root.trim_end_matches('/')
                    {
                        return Err(MoveError::Unsafe);
                    }
                }
                Err(e) => return Err(e.into()),
            }
        };
        if ancestor != np {
            return Ok(Probe::Ready);
        }
        if stat_in(&nd, &nn)?.is_none() {
            return Ok(Probe::Ready);
        }
        if op == np && on != nn && on.to_lowercase() == nn.to_lowercase() {
            let listing = names(&nd)?;
            if !listing.iter().any(|n| *n == nn) {
                return Ok(Probe::CaseOnly);
            }
        }
        Ok(Probe::Exists)
    };
    match inner() {
        Ok(p) => p,
        Err(MoveError::Missing) => Probe::SourceMissing,
        Err(_) => Probe::Unsafe,
    }
}
fn open_or_create_dir(parent: &File, name: &str) -> R<File> {
    match fs::mkdirat(parent, name, Mode::from_bits_truncate(0o777)) {
        Ok(()) => parent.sync_all().map_err(|_| MoveError::Io)?,
        Err(rustix::io::Errno::EXIST) => {}
        Err(e) => return Err(errno(e)),
    }
    Ok(fs::openat(
        parent,
        name,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(errno)?
    .into())
}
/// Opens the destination parent, creating missing directories below `root` only.
fn destination_parent(root: &str, parent: &str, expected: Directory) -> R<File> {
    let mut dir = open_dir(root)?;
    if Directory::read(&dir)? != expected {
        return Err(MoveError::Changed);
    }
    let root = root.trim_end_matches('/');
    let tail = parent
        .strip_prefix(root)
        .and_then(|t| t.strip_prefix('/'))
        .ok_or(MoveError::Unsafe)?;
    for part in tail.split('/').filter(|p| !p.is_empty()) {
        dir = open_or_create_dir(&dir, part)?;
    }
    Ok(dir)
}

/// Keep the file descriptor through the rename. A descriptor detaches from its old
/// name on unlink; check the no-follow directory entry too, including after hashing.
struct Opened {
    file: File,
    metadata: Metadata,
    dir: File,
    name: String,
    state: PairState,
    proof: Proof,
}
impl Opened {
    fn read(root: &str, old: &str, new: &str, kind: Kind, expect: &Witness) -> R<Self> {
        if !within(root, old) || !within(root, new) {
            return Err(MoveError::Unsafe);
        }
        let (op, on) = parent_and_name(old)?;
        let (np, nn) = parent_and_name(new)?;
        let root_id = Directory::read(&open_dir(root)?)?;
        let source = open_dir(&op)?;
        let destination = match open_dir(&np) {
            Ok(dir) => Some(dir),
            Err(FsError::Missing) => None,
            Err(e) => return Err(e.into()),
        };
        let source_id = Directory::read(&source)?;
        let destination_id = destination.as_ref().map(Directory::read).transpose()?;
        if let Some(p) = &expect.proof
            && (root_id != p.root
                || source_id != p.source
                || (p.destination.is_some() && destination_id != p.destination))
        {
            return Err(MoveError::Changed);
        }
        let source_id_at_name = leaf_id(&source, &on, kind)?;
        let target_id_at_name = match &destination {
            Some(d) => leaf_id(d, &nn, kind)?,
            None => None,
        };
        let state = classify_pair(old, new, source_id_at_name, target_id_at_name, expect.id)?;
        let (dir, name) = match state {
            PairState::Source => (source, on),
            PairState::Moved => (destination.ok_or(MoveError::Missing)?, nn),
            PairState::Transit => (source, transit_name(expect.id)),
            PairState::Anomaly
                if source_id_at_name == Some(expect.id) && target_id_at_name.is_some() =>
            {
                return Err(MoveError::Exists);
            }
            PairState::Anomaly if source_id_at_name.is_none() && target_id_at_name.is_none() => {
                return Err(MoveError::Missing);
            }
            PairState::Anomaly => return Err(MoveError::Changed),
        };
        let stat = stat_in(&dir, &name)?.ok_or(MoveError::Missing)?;
        if !kind_ok(&stat, kind) || Ident::of(&stat) != expect.id {
            return Err(MoveError::Changed);
        }
        let mut file: File = fs::openat(
            &dir,
            name.as_str(),
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK,
            Mode::empty(),
        )
        .map_err(errno)?
        .into();
        let metadata = file.metadata().map_err(|_| MoveError::Io)?;
        if metadata.dev() as i64 != expect.id.dev
            || metadata.ino() as i64 != expect.id.ino
            || !(if kind == Kind::File {
                metadata.is_file()
            } else {
                metadata.is_dir()
            })
        {
            return Err(MoveError::Changed);
        }
        let content = match kind {
            Kind::Dir => Content::Directory(generation(&file)?),
            Kind::File => {
                // Filesystems without birth times still have the digest and the inode.
                let created = metadata.created().unwrap_or(SystemTime::UNIX_EPOCH);
                if let Some(Proof {
                    content:
                        Content::File {
                            created: expected, ..
                        },
                    ..
                }) = &expect.proof
                    && *expected != created
                {
                    return Err(MoveError::Changed);
                }
                let sha256 = crate::import::hash_file(&mut file).map_err(|e| match e.code() {
                    "identity_changed" => MoveError::Changed,
                    _ => MoveError::Io,
                })?;
                Content::File { created, sha256 }
            }
        };
        if expect.proof.as_ref().is_some_and(|p| p.content != content) {
            return Err(MoveError::Changed);
        }
        let entry = Self {
            file,
            metadata,
            dir,
            name,
            state,
            proof: Proof {
                root: root_id,
                source: source_id,
                destination: destination_id,
                content,
            },
        };
        entry.check_dirs(root, &op, &np)?;
        entry.check_leaf()?;
        Ok(entry)
    }
    fn check_dirs(&self, root: &str, op: &str, np: &str) -> R<()> {
        self.proof.root.check(root)?;
        self.proof.source.check(op)?;
        if let Some(destination) = self.proof.destination {
            destination.check(np)?;
        }
        Ok(())
    }
    fn check_leaf(&self) -> R<()> {
        let stat = stat_in(&self.dir, &self.name)?.ok_or(MoveError::Missing)?;
        if stat.st_dev != self.metadata.dev()
            || stat.st_ino != self.metadata.ino()
            || stat.st_ctime as i64 != self.metadata.ctime()
            || stat.st_ctime_nsec as i64 != self.metadata.ctime_nsec()
        {
            return Err(MoveError::Changed);
        }
        Ok(())
    }
    fn rename(&mut self, dir: File, name: String) -> R<()> {
        self.check_leaf()?;
        // Metadata checks can block after the last digest read. Both legs of a
        // case-only move (and rollback) pass this gate just before the syscall.
        if crate::import::WORKER_HASH
            .try_with(|tx| tx.is_closed())
            .unwrap_or(false)
        {
            return Err(MoveError::Changed);
        }
        fs::renameat_with(
            &self.dir,
            self.name.as_str(),
            &dir,
            name.as_str(),
            RenameFlags::NOREPLACE,
        )
        .map_err(errno)?;
        let now = self.file.metadata().map_err(|_| MoveError::Io)?;
        if now.len() != self.metadata.len()
            || now.mtime() != self.metadata.mtime()
            || now.mtime_nsec() != self.metadata.mtime_nsec()
        {
            return Err(MoveError::Changed);
        }
        self.metadata = now;
        self.dir.sync_all().map_err(|_| MoveError::Io)?;
        self.dir = dir;
        self.name = name;
        self.check_leaf()
    }
}

/// The pinned descriptor remains live while the rest of the group settles. The last
/// check catches writes or a detached parent during a later sidecar's potentially long hash.
pub(crate) struct Settled(Opened);
impl Settled {
    pub(crate) fn check(&self, root: &str, old: &str, new: &str) -> R<()> {
        let (op, _) = parent_and_name(old)?;
        let (np, _) = parent_and_name(new)?;
        self.0.check_dirs(root, &op, &np)?;
        self.0.check_leaf()
    }
}

/// Both directions use the same content and root checks, even when a crash left a pair
/// at its intended spelling already. Never infer move authority from a transit name.
pub(crate) fn move_path(
    root: &str,
    old: &str,
    new: &str,
    kind: Kind,
    expect: &Witness,
    forward: bool,
) -> R<Settled> {
    if !expect.verified(kind) {
        return Err(MoveError::Changed);
    }
    let mut entry = Opened::read(root, old, new, kind, expect)?;
    let (op, on) = parent_and_name(old)?;
    let (np, nn) = parent_and_name(new)?;
    let goal = if forward {
        PairState::Moved
    } else {
        PairState::Source
    };
    if expect.needs_destination() && (forward || entry.state != PairState::Source) {
        return Err(MoveError::Changed);
    }
    if entry.state != goal {
        let (parent, name) = if forward { (&np, &nn) } else { (&op, &on) };
        let target = open_dir(parent)?;
        let expected = if forward {
            entry.proof.destination
        } else {
            Some(entry.proof.source)
        };
        if Some(Directory::read(&target)?) != expected {
            return Err(MoveError::Changed);
        }
        if entry.state != PairState::Transit
            && op == np
            && on != nn
            && on.to_lowercase() == nn.to_lowercase()
            && let Some(alias) = stat_in(&target, name)?
        {
            if Ident::of(&alias) != expect.id || names(&target)?.contains(name) {
                return Err(MoveError::Exists);
            }
            // A same-inode rename on a folding mount is a no-op. If the second step
            // fails the normal, fully verified rollback handles the parked entry.
            entry.rename(
                target.try_clone().map_err(|_| MoveError::Io)?,
                transit_name(expect.id),
            )?;
        }
        entry.check_dirs(root, &op, &np)?;
        entry.rename(target, name.clone())?;
    }
    entry.dir.sync_all().map_err(|_| MoveError::Io)?;
    if pair_state(old, new, kind, expect.id)? != goal {
        return Err(MoveError::Changed);
    }
    Ok(Settled(entry))
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PairState {
    /// Old entry spelling present with the recorded identity and no distinct new entry.
    Source,
    /// New entry spelling present with the recorded identity and no distinct old entry.
    Moved,
    /// Neither spelling resolves, but the entry is parked under its transit name: a case-only
    /// rename was interrupted between its two steps.
    Transit,
    Anomaly,
}
pub(crate) fn pair_state(old: &str, new: &str, kind: Kind, expect: Ident) -> R<PairState> {
    let o = observe(old, kind)?;
    let n = observe(new, kind)?;
    classify_pair(old, new, o, n, expect)
}
fn classify_pair(
    old: &str,
    new: &str,
    o: Option<Ident>,
    n: Option<Ident>,
    expect: Ident,
) -> R<PairState> {
    Ok(match (o, n) {
        (Some(i), None) if i == expect => PairState::Source,
        (None, Some(i)) if i == expect => PairState::Moved,
        (None, None) => {
            let (op, on) = parent_and_name(old)?;
            let (np, nn) = parent_and_name(new)?;
            if op != np || on == nn || on.to_lowercase() != nn.to_lowercase() {
                return Ok(PairState::Anomaly);
            }
            let kind_of = |s: &fs::Stat| FileType::from_raw_mode(s.st_mode);
            match stat_in(&open_dir(&op)?, &transit_name(expect))? {
                Some(s)
                    if Ident::of(&s) == expect
                        && matches!(kind_of(&s), FileType::RegularFile | FileType::Directory) =>
                {
                    PairState::Transit
                }
                _ => PairState::Anomaly,
            }
        }
        (Some(o), Some(n)) if o == expect && n == expect => {
            let (op, on) = parent_and_name(old)?;
            let (np, nn) = parent_and_name(new)?;
            if op != np || on == nn || on.to_lowercase() != nn.to_lowercase() {
                return Ok(PairState::Anomaly);
            }
            // Case-insensitive lookup sees both aliases; the actual entry spelling records the move.
            let listing = names(&open_dir(&op)?)?;
            match (listing.contains(&on), listing.contains(&nn)) {
                (true, false) => PairState::Source,
                (false, true) => PairState::Moved,
                _ => PairState::Anomaly,
            }
        }
        _ => PairState::Anomaly,
    })
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Sidecar {
    pub old: String,
    pub new: String,
    pub ident: Witness,
}
/// Preserve dot-separated sidecar suffixes and the exact Kodi thumbnail suffix across renames.
pub(crate) fn discover_sidecars(
    old_media: &str,
    new_media: &str,
    tracked: &dyn Fn(&str) -> bool,
) -> R<Vec<Sidecar>> {
    let (op, on) = parent_and_name(old_media)?;
    let (np, nn) = parent_and_name(new_media)?;
    let (Some((old_stem, _)), Some((new_stem, _))) = (on.rsplit_once('.'), nn.rsplit_once('.'))
    else {
        return Ok(vec![]);
    };
    let dir = open_dir(&op)?;
    let mut out = vec![];
    let mut listing = names(&dir)?;
    listing.sort();
    for name in listing {
        let Some(suffix) = name.strip_prefix(old_stem) else {
            continue;
        };
        if name == on || (!suffix.starts_with('.') && suffix != "-thumb.jpg") {
            continue;
        }
        let ext = name.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
        if !SIDECAR_EXTENSIONS.contains(&ext.as_str()) {
            continue;
        }
        let old = format!("{op}/{name}");
        if tracked(&old) {
            continue;
        }
        let Some(stat) = stat_in(&dir, &name)? else {
            continue;
        };
        if !kind_ok(&stat, Kind::File) {
            continue;
        }
        if out.len() >= MAX_SIDECARS {
            return Err(MoveError::TooLarge);
        }
        out.push(Sidecar {
            old,
            new: format!("{np}/{new_stem}{suffix}"),
            ident: Witness::unverified(Ident::of(&stat)),
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn scratch() -> std::path::PathBuf {
        let p = std::env::temp_dir().join(format!("hrrdarr-fsops-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&p).unwrap();
        p
    }
    fn s(p: &std::path::Path, rel: &str) -> String {
        format!("{}/{rel}", p.display())
    }
    fn admitted(root: &str, old: &str, new: &str, kind: Kind) -> Witness {
        let mut ident = Witness::unverified(observe(old, kind).unwrap().unwrap());
        ident.admit(root, old, new, kind, &mut [], false).unwrap();
        ident
    }
    #[test]
    fn cancelled_after_verification_cannot_publish_either_rename_leg() {
        let d = scratch();
        let root = d.display().to_string();
        let old = s(&d, "old.mkv");
        let new = s(&d, "OLD.mkv");
        std::fs::write(&old, b"media").unwrap();
        let witness = admitted(&root, &old, &new, Kind::File);
        let mut entry = Opened::read(&root, &old, &new, Kind::File, &witness).unwrap();
        let transit = transit_name(witness.id);
        let (tx, rx) = tokio::sync::watch::channel(());
        drop(rx);
        for name in [transit, "OLD.mkv".to_owned()] {
            let target = d.join(&name);
            let result = crate::import::WORKER_HASH.sync_scope(tx.clone(), || {
                entry.rename(open_dir(&root).unwrap(), name.clone())
            });
            assert_eq!(result, Err(MoveError::Changed));
            assert!(!target.exists());
            let (live, _owner) = tokio::sync::watch::channel(());
            crate::import::WORKER_HASH
                .sync_scope(live, || entry.rename(open_dir(&root).unwrap(), name))
                .unwrap();
            assert_eq!(std::fs::read(target).unwrap(), b"media");
        }
        std::fs::remove_dir_all(d).unwrap();
    }
    #[test]
    fn within_requires_whole_components() {
        assert!(within("/a/b", "/a/b/c"));
        assert!(within("/a/b/", "/a/b/c/d"));
        assert!(!within("/a/b", "/a/bc/d"));
        assert!(!within("/a/b", "/a/b"));
    }
    #[test]
    fn move_never_replaces_and_creates_missing_directories_below_root() {
        let d = scratch();
        std::fs::write(d.join("a.mkv"), b"a").unwrap();
        std::fs::write(d.join("b.mkv"), b"b").unwrap();
        let root = d.display().to_string();
        let mut a = admitted(&root, &s(&d, "a.mkv"), &s(&d, "new/deep/a.mkv"), Kind::File);
        assert_eq!(
            probe(&root, &s(&d, "a.mkv"), &s(&d, "b.mkv"), Kind::File),
            Probe::Exists
        );
        assert_eq!(
            move_path(
                &root,
                &s(&d, "a.mkv"),
                &s(&d, "b.mkv"),
                Kind::File,
                &a,
                true
            )
            .err(),
            Some(MoveError::Exists)
        );
        assert_eq!(std::fs::read(d.join("b.mkv")).unwrap(), b"b");
        assert_eq!(
            probe(&root, &s(&d, "a.mkv"), &s(&d, "new/deep/a.mkv"), Kind::File),
            Probe::Ready
        );
        a.bind_destination(
            &root,
            &s(&d, "a.mkv"),
            &s(&d, "new/deep/a.mkv"),
            Kind::File,
            &mut [],
        )
        .unwrap();
        move_path(
            &root,
            &s(&d, "a.mkv"),
            &s(&d, "new/deep/a.mkv"),
            Kind::File,
            &a,
            true,
        )
        .unwrap();
        assert!(d.join("new/deep/a.mkv").exists() && !d.join("a.mkv").exists());
        assert_eq!(
            pair_state(&s(&d, "a.mkv"), &s(&d, "new/deep/a.mkv"), Kind::File, a.id),
            Ok(PairState::Moved)
        );
        // A changed source identity is refused.
        let b = admitted(&root, &s(&d, "b.mkv"), &s(&d, "c.mkv"), Kind::File);
        std::fs::remove_file(d.join("b.mkv")).unwrap();
        std::fs::write(d.join("b.mkv"), b"replaced").unwrap();
        let moved = move_path(
            &root,
            &s(&d, "b.mkv"),
            &s(&d, "c.mkv"),
            Kind::File,
            &b,
            true,
        );
        assert_eq!(moved.err(), Some(MoveError::Changed));
        assert_eq!(std::fs::read(d.join("b.mkv")).unwrap(), b"replaced");
        assert!(!d.join("c.mkv").exists());
        // Outside the root is unsafe.
        assert_eq!(
            probe(&root, &s(&d, "b.mkv"), "/tmp/elsewhere.mkv", Kind::File),
            Probe::Unsafe
        );
        std::fs::remove_dir_all(d).unwrap();
    }
    #[test]
    fn symlinked_components_are_refused() {
        let d = scratch();
        std::fs::create_dir(d.join("real")).unwrap();
        std::os::unix::fs::symlink(d.join("real"), d.join("link")).unwrap();
        std::fs::write(d.join("a.mkv"), b"a").unwrap();
        let root = d.display().to_string();
        let a = admitted(&root, &s(&d, "a.mkv"), &s(&d, "real/a.mkv"), Kind::File);
        assert_eq!(
            probe(&root, &s(&d, "a.mkv"), &s(&d, "link/a.mkv"), Kind::File),
            Probe::Unsafe
        );
        assert!(
            move_path(
                &root,
                &s(&d, "a.mkv"),
                &s(&d, "link/a.mkv"),
                Kind::File,
                &a,
                true
            )
            .is_err()
        );
        assert!(d.join("a.mkv").exists() && !d.join("real/a.mkv").exists());
        // A symlink leaf is never a media file.
        std::os::unix::fs::symlink(d.join("a.mkv"), d.join("sym.mkv")).unwrap();
        assert_eq!(
            observe(&s(&d, "sym.mkv"), Kind::File),
            Err(MoveError::NotRegular)
        );
        std::fs::remove_dir_all(d).unwrap();
    }
    #[test]
    fn reparenting_both_intact_directories_does_not_transfer_the_root_grant() {
        let d = scratch();
        let root = s(&d, "owner");
        let old = s(&d, "owner/one/old.mkv");
        let new = s(&d, "owner/two/new.mkv");
        std::fs::create_dir_all(d.join("owner/one")).unwrap();
        std::fs::create_dir(d.join("owner/two")).unwrap();
        std::fs::write(&old, b"media").unwrap();
        let witness = admitted(&root, &old, &new, Kind::File);
        std::fs::rename(&root, d.join("original")).unwrap();
        std::fs::create_dir(&root).unwrap();
        for subdir in ["one", "two"] {
            std::fs::rename(
                d.join("original").join(subdir),
                d.join("owner").join(subdir),
            )
            .unwrap();
        }
        assert_eq!(
            move_path(&root, &old, &new, Kind::File, &witness, true).err(),
            Some(MoveError::Changed)
        );
        assert_eq!(std::fs::read(old).unwrap(), b"media");
        assert!(!std::path::Path::new(&new).exists());
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn folder_recreation_does_not_authorize_a_different_tree() {
        let d = scratch();
        let root = d.to_str().unwrap();
        let old = s(&d, "old");
        let new = s(&d, "new");
        for _ in 0..16 {
            std::fs::create_dir(&old).unwrap();
            let original = admitted(root, &old, &new, Kind::Dir);
            std::fs::remove_dir(&old).unwrap();
            std::fs::create_dir(&old).unwrap();
            std::fs::write(d.join("old/unrelated.mkv"), b"other").unwrap();
            assert_eq!(
                move_path(root, &old, &new, Kind::Dir, &original, true).err(),
                Some(MoveError::Changed)
            );
            assert_eq!(
                std::fs::read(d.join("old/unrelated.mkv")).unwrap(),
                b"other"
            );
            assert!(!d.join("new").exists());
            std::fs::remove_dir_all(&old).unwrap();
        }
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn case_only_rename_and_sidecar_discovery() {
        let d = scratch();
        std::fs::write(d.join("show.mkv"), b"a").unwrap();
        std::fs::write(d.join("show.en.srt"), b"s").unwrap();
        std::fs::write(d.join("show2.srt"), b"x").unwrap();
        std::fs::write(d.join("show.mp4"), b"other media").unwrap();
        let root = d.display().to_string();
        let a = admitted(&root, &s(&d, "show.mkv"), &s(&d, "Show.mkv"), Kind::File);
        assert_eq!(
            probe(&root, &s(&d, "show.mkv"), &s(&d, "Show.mkv"), Kind::File),
            Probe::Ready
        );
        let side = discover_sidecars(&s(&d, "show.mkv"), &s(&d, "Show.mkv"), &|_| false).unwrap();
        assert_eq!(side.len(), 1);
        assert!(side[0].new.ends_with("/Show.en.srt"));
        let tracked = discover_sidecars(&s(&d, "show.mkv"), &s(&d, "Show.mkv"), &|p| {
            p.ends_with("show.en.srt")
        })
        .unwrap();
        assert!(tracked.is_empty());
        assert_eq!(
            pair_state(&s(&d, "show.mkv"), &s(&d, "Show.mkv"), Kind::File, a.id),
            Ok(PairState::Source)
        );
        move_path(
            &root,
            &s(&d, "show.mkv"),
            &s(&d, "Show.mkv"),
            Kind::File,
            &a,
            true,
        )
        .unwrap();
        assert_eq!(
            pair_state(&s(&d, "show.mkv"), &s(&d, "Show.mkv"), Kind::File, a.id),
            Ok(PairState::Moved)
        );
        let names: Vec<_> = std::fs::read_dir(&d)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        assert!(names.contains(&"Show.mkv".into()) && !names.contains(&"show.mkv".into()));
        std::fs::remove_dir_all(d).unwrap();
    }
    #[test]
    fn case_only_pair_state_tracks_file_and_folder_moves_and_rollback() {
        let d = scratch();
        let root = d.display().to_string();
        for (old_name, new_name, kind) in [
            ("show.mkv", "Show.mkv", Kind::File),
            ("folder", "Folder", Kind::Dir),
        ] {
            let old = s(&d, old_name);
            let new = s(&d, new_name);
            match kind {
                Kind::File => std::fs::write(&old, b"media").unwrap(),
                Kind::Dir => std::fs::create_dir(&old).unwrap(),
            }
            let witness = admitted(&root, &old, &new, kind);
            let ident = witness.id;
            assert_eq!(pair_state(&old, &new, kind, ident), Ok(PairState::Source));
            move_path(&root, &old, &new, kind, &witness, true).unwrap();
            assert_eq!(pair_state(&old, &new, kind, ident), Ok(PairState::Moved));
            move_path(&root, &old, &new, kind, &witness, false).unwrap();
            assert_eq!(pair_state(&old, &new, kind, ident), Ok(PairState::Source));
        }
        std::fs::remove_dir_all(d).unwrap();
    }
    #[test]
    fn case_insensitive_alias_observations_use_exact_spelling_and_reject_collisions() {
        let d = scratch();
        let old = s(&d, "show.mkv");
        let new = s(&d, "Show.mkv");
        std::fs::write(&old, b"media").unwrap();
        let ident = observe(&old, Kind::File).unwrap().unwrap();
        // Simulate case-insensitive lookup only; exact directory entries are read from disk.
        let classify = || classify_pair(&old, &new, Some(ident), Some(ident), ident);
        assert_eq!(classify(), Ok(PairState::Source));
        assert_eq!(
            classify_pair(&old, &old, Some(ident), Some(ident), ident),
            Ok(PairState::Anomaly)
        );
        assert_eq!(
            classify_pair(&old, &s(&d, "other.mkv"), Some(ident), Some(ident), ident),
            Ok(PairState::Anomaly)
        );
        assert_eq!(
            classify_pair(
                &old,
                &s(&d, "other/Show.mkv"),
                Some(ident),
                Some(ident),
                ident
            ),
            Ok(PairState::Anomaly)
        );
        assert_eq!(
            classify_pair(
                &old,
                &new,
                Some(ident),
                Some(ident),
                Ident {
                    ino: !ident.ino,
                    ..ident
                }
            ),
            Ok(PairState::Anomaly)
        );
        std::fs::rename(&old, &new).unwrap();
        assert_eq!(classify(), Ok(PairState::Moved));
        std::fs::rename(&new, &old).unwrap();
        assert_eq!(classify(), Ok(PairState::Source));

        // Two distinct directory entries sharing an inode must never be treated as a case alias.
        std::fs::hard_link(&old, &new).unwrap();
        assert_eq!(classify(), Ok(PairState::Anomaly));
        assert_eq!(
            pair_state(&old, &new, Kind::File, ident),
            Ok(PairState::Anomaly)
        );
        std::fs::remove_file(&old).unwrap();
        std::fs::remove_file(&new).unwrap();
        assert_eq!(classify(), Ok(PairState::Anomaly));
        std::fs::remove_dir_all(d).unwrap();
    }
    #[test]
    fn parked_entry_is_a_transit_state_that_settles_forward_or_back() {
        // Works on any filesystem: only the parked name matters, not case folding.
        let d = scratch();
        for kind in [Kind::File, Kind::Dir] {
            let (old, new) = (s(&d, "show"), s(&d, "Show"));
            match kind {
                Kind::File => std::fs::write(&old, b"a").unwrap(),
                Kind::Dir => std::fs::create_dir(&old).unwrap(),
            }
            let root = d.to_str().unwrap();
            let witness = admitted(root, &old, &new, kind);
            let ident = witness.id;
            let parked = s(&d, &transit_name(ident));
            let state = || pair_state(&old, &new, kind, ident).unwrap();
            assert_eq!(state(), PairState::Source);
            // Neither spelling resolves and nothing is parked: not a transit.
            std::fs::rename(&old, &parked).unwrap();
            assert_eq!(state(), PairState::Transit);
            move_path(root, &old, &new, kind, &witness, false).unwrap();
            assert_eq!(state(), PairState::Source);
            std::fs::rename(&old, &parked).unwrap();
            move_path(root, &old, &new, kind, &witness, true).unwrap();
            assert_eq!(state(), PairState::Moved);
            // A parked name that holds a different entry is never adopted.
            std::fs::rename(&new, &old).unwrap();
            std::fs::rename(&old, &parked).unwrap();
            let other = Ident {
                ino: ident.ino ^ 1,
                ..ident
            };
            assert_eq!(
                pair_state(&old, &new, kind, other).unwrap(),
                PairState::Anomaly
            );
            assert_eq!(
                move_path(
                    root,
                    &old,
                    &new,
                    kind,
                    &Witness {
                        id: other,
                        ..witness
                    },
                    true
                )
                .err(),
                Some(MoveError::Missing)
            );
            std::fs::rename(&parked, &old).unwrap();
            match kind {
                Kind::File => std::fs::remove_file(&old).unwrap(),
                Kind::Dir => std::fs::remove_dir(&old).unwrap(),
            }
        }
        std::fs::remove_dir_all(d).unwrap();
    }
    #[test]
    fn error_codes_are_closed_and_cross_device_is_distinct() {
        assert_eq!(errno(rustix::io::Errno::XDEV), MoveError::CrossDevice);
        assert_eq!(MoveError::CrossDevice.code(), "cross_device");
        assert_eq!(errno(rustix::io::Errno::EXIST), MoveError::Exists);
    }
    #[test]
    fn case_alias_journal_states_follow_directory_spelling() {
        let d = scratch();
        for kind in [Kind::File, Kind::Dir] {
            let old = s(&d, "show");
            let new = s(&d, "Show");
            match kind {
                Kind::File => std::fs::write(&old, b"a").unwrap(),
                Kind::Dir => std::fs::create_dir(&old).unwrap(),
            }
            let ident = observe(&old, kind).unwrap();
            // Simulate alias lookup on a case-insensitive mount; directory spelling is real.
            let state = || classify_pair(&old, &new, ident, ident, ident.unwrap()).unwrap();
            assert_eq!(state(), PairState::Source);
            std::fs::rename(&old, &new).unwrap();
            assert_eq!(state(), PairState::Moved);
            std::fs::rename(&new, &old).unwrap();
            assert_eq!(state(), PairState::Source);
            if kind == Kind::File {
                std::fs::hard_link(&old, &new).unwrap();
                assert_eq!(
                    pair_state(&old, &new, kind, ident.unwrap()).unwrap(),
                    PairState::Anomaly
                );
                std::fs::remove_file(&new).unwrap();
                std::fs::remove_file(&old).unwrap();
            } else {
                std::fs::remove_dir(&old).unwrap();
            }
            assert_eq!(state(), PairState::Anomaly);
        }
        std::fs::remove_dir_all(d).unwrap();
    }
}
