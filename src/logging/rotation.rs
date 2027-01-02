//! Multi-generation rotated disk log files with private 0600 permissions and
//! strict symlink/hard-link refusal via directory-pinned POSIX syscalls.
#[path = "rotation_fs.rs"]
mod fs_ops;

use fs_ops::{
    OpenHandle, atomic_rewrite_private, file_has_matching_line, is_private_regular, open_dir_walk,
    open_or_create_private_child, open_private_append, open_private_dir_walk, read_private_bytes,
    read_private_file, rotate_tier,
};
use rustix::fs::{self as rfs, AtFlags, Mode, OFlags};
use std::{
    collections::HashMap,
    io::{self, Write},
    os::fd::OwnedFd,
    path::Path,
    sync::Mutex,
};

pub const DEFAULT_MAX_FILE_BYTES: u64 = 1024 * 1024;
pub const MIN_MAX_FILE_BYTES: u64 = 4096;
pub const MAX_MAX_FILE_BYTES: u64 = 100 * 1024 * 1024;
pub const DEFAULT_MAX_ARCHIVE_FILES: usize = 5;
pub const MAX_ARCHIVE_FILES: usize = 50;
pub const MAX_READ_BYTES: u64 = MAX_MAX_FILE_BYTES + 64 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RotationConfig {
    pub max_file_bytes: u64,
    pub max_archive_files: usize,
}

impl Default for RotationConfig {
    fn default() -> Self {
        Self {
            max_file_bytes: DEFAULT_MAX_FILE_BYTES,
            max_archive_files: DEFAULT_MAX_ARCHIVE_FILES,
        }
    }
}

impl RotationConfig {
    pub fn validate(self) -> Result<Self, &'static str> {
        if !(MIN_MAX_FILE_BYTES..=MAX_MAX_FILE_BYTES).contains(&self.max_file_bytes) {
            return Err("invalid_log_max_bytes");
        }
        if !(1..=MAX_ARCHIVE_FILES).contains(&self.max_archive_files) {
            return Err("invalid_log_max_files");
        }
        Ok(self)
    }

    pub fn size_limit_mib(self) -> i64 {
        let mib = self.max_file_bytes.div_ceil(1024 * 1024).max(1);
        i64::try_from(mib).unwrap_or(1)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DiskStream {
    Application,
    Update,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DiskTier {
    Info,
    Debug,
    Trace,
    Update,
}

impl DiskTier {
    pub fn stream(self) -> DiskStream {
        match self {
            Self::Info | Self::Debug | Self::Trace => DiskStream::Application,
            Self::Update => DiskStream::Update,
        }
    }

    pub fn base_name(self) -> &'static str {
        match self {
            Self::Info => "hrrdarr",
            Self::Debug => "hrrdarr.debug",
            Self::Trace => "hrrdarr.trace",
            Self::Update => "update",
        }
    }

    pub fn active_filename(self) -> String {
        format!("{}.txt", self.base_name())
    }

    pub fn archive_filename(self, index: usize) -> String {
        format!("{}.{index}.txt", self.base_name())
    }

    fn sort_rank(self) -> u8 {
        match self {
            Self::Info => 0,
            Self::Debug => 1,
            Self::Trace => 2,
            Self::Update => 0,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiskLogFile {
    pub filename: String,
    pub last_write: i64,
    pub size_bytes: u64,
    pub rotated: bool,
}

/// Strict allowlist parser for managed rotated log filenames.
/// Returns `(tier, generation)` where `generation` is `None` for the active file
/// and `Some(n)` for rotated generation `n`.
pub fn parse_valid_filename(stream: DiskStream, name: &str) -> Option<(DiskTier, Option<usize>)> {
    if !name.is_ascii() || name.contains('/') || name.contains('\\') || name.contains('\0') {
        return None;
    }
    let tiers: &[DiskTier] = match stream {
        DiskStream::Application => &[DiskTier::Info, DiskTier::Debug, DiskTier::Trace],
        DiskStream::Update => &[DiskTier::Update],
    };
    for &tier in tiers {
        let base = tier.base_name();
        let Some(rest) = name.strip_prefix(base) else {
            continue;
        };
        if rest == ".txt" {
            return Some((tier, None));
        }
        let Some(middle) = rest.strip_prefix('.').and_then(|s| s.strip_suffix(".txt")) else {
            continue;
        };
        if middle.is_empty() || !middle.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let index: usize = middle.parse().ok()?;
        if index <= MAX_ARCHIVE_FILES && index.to_string() == middle {
            return Some((tier, Some(index)));
        }
    }
    None
}

struct PinnedFile {
    /// Open read-only descriptor pinning `(st_dev, st_ino)` against inode reuse
    /// until the file is unlinked/evicted or every referencing reservation ends.
    _fd: OwnedFd,
    /// Active clear `reservation_id -> pre-cutoff byte offset` in this file.
    cutoffs: HashMap<u64, u64>,
}

/// Worker-owned table of FD-pinned files and rebasable clear cutoffs per stream.
#[derive(Default)]
pub struct PendingCutoffs {
    app: HashMap<(u64, u64), PinnedFile>,
    update: HashMap<(u64, u64), PinnedFile>,
}

impl PendingCutoffs {
    fn map_for(&self, stream: DiskStream) -> &HashMap<(u64, u64), PinnedFile> {
        match stream {
            DiskStream::Application => &self.app,
            DiskStream::Update => &self.update,
        }
    }

    fn map_for_mut(&mut self, stream: DiskStream) -> &mut HashMap<(u64, u64), PinnedFile> {
        match stream {
            DiskStream::Application => &mut self.app,
            DiskStream::Update => &mut self.update,
        }
    }

    pub fn cancel(&mut self, reservation_id: u64) {
        for map in [&mut self.app, &mut self.update] {
            map.retain(|_, pinned| {
                pinned.cutoffs.remove(&reservation_id);
                !pinned.cutoffs.is_empty()
            });
        }
    }

    /// Coalesces any remaining unpruned cutoffs belonging to `reservation_id`
    /// into `recovery_id` (retaining `max` per pinned file) so failed committed
    /// clears stay strictly O(1)-bounded per stream without losing cleanup.
    pub fn coalesce_into_recovery(
        &mut self,
        stream: DiskStream,
        reservation_id: u64,
        recovery_id: u64,
    ) -> bool {
        let mut any = false;
        self.map_for_mut(stream).retain(|_, pinned| {
            if let Some(cutoff) = pinned.cutoffs.remove(&reservation_id) {
                let slot = pinned.cutoffs.entry(recovery_id).or_insert(0);
                *slot = (*slot).max(cutoff);
                any = true;
            }
            !pinned.cutoffs.is_empty()
        });
        any
    }

    pub(super) fn remove_file(&mut self, stream: DiskStream, key: (u64, u64)) {
        self.map_for_mut(stream).remove(&key);
    }

    fn record(
        &mut self,
        stream: DiskStream,
        key: (u64, u64),
        fd: OwnedFd,
        reservation_id: u64,
        cutoff: u64,
    ) {
        if cutoff == 0 {
            return;
        }
        let entry = self
            .map_for_mut(stream)
            .entry(key)
            .or_insert_with(|| PinnedFile {
                _fd: fd,
                cutoffs: HashMap::new(),
            });
        entry.cutoffs.insert(reservation_id, cutoff);
    }

    fn replace_file(
        &mut self,
        stream: DiskStream,
        old_key: (u64, u64),
        new_key: (u64, u64),
        new_fd: OwnedFd,
        rebased: HashMap<u64, u64>,
    ) {
        let map = self.map_for_mut(stream);
        map.remove(&old_key);
        if !rebased.is_empty() {
            map.insert(
                new_key,
                PinnedFile {
                    _fd: new_fd,
                    cutoffs: rebased,
                },
            );
        }
    }
}

fn rebase_cutoffs_after_prefix_strip(
    pinned: Option<&PinnedFile>,
    completed_reservation: u64,
    stripped_bytes: u64,
) -> HashMap<u64, u64> {
    let Some(pinned) = pinned else {
        return HashMap::new();
    };
    let mut rebased = HashMap::new();
    for (&res_id, &other_cutoff) in &pinned.cutoffs {
        if res_id == completed_reservation {
            continue;
        }
        if let Some(remaining) = other_cutoff.checked_sub(stripped_bytes)
            && remaining > 0
        {
            rebased.insert(res_id, remaining);
        }
    }
    rebased
}

pub struct RotatingDir {
    app_fd: OwnedFd,
    update_fd: OwnedFd,
    config: RotationConfig,
    handles: Mutex<HashMap<DiskTier, OpenHandle>>,
}

impl RotatingDir {
    /// Opens an existing absolute private (`0700`) log directory, refusing
    /// symlinks anywhere in the path. Ensures the private `update/` subdirectory.
    pub fn open_existing_private(path: &Path, config: RotationConfig) -> io::Result<Self> {
        let config = config
            .validate()
            .map_err(|msg| io::Error::new(io::ErrorKind::InvalidInput, msg))?;
        let app_fd = open_private_dir_walk(path)?;
        let update_fd = open_or_create_private_child(&app_fd, "update")?;
        Ok(Self {
            app_fd,
            update_fd,
            config,
            handles: Mutex::new(HashMap::new()),
        })
    }

    /// Creates or opens a private `0700` leaf directory under an existing
    /// absolute non-symlink parent directory (e.g. `<db_dir>/logs`).
    pub fn open_or_create_under(
        parent: &Path,
        leaf: &str,
        config: RotationConfig,
    ) -> io::Result<Self> {
        let config = config
            .validate()
            .map_err(|msg| io::Error::new(io::ErrorKind::InvalidInput, msg))?;
        if leaf.is_empty()
            || leaf.contains('/')
            || leaf.contains('\\')
            || leaf == "."
            || leaf == ".."
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid log directory name",
            ));
        }
        let parent_fd = open_dir_walk(parent)?;
        let app_fd = open_or_create_private_child(&parent_fd, leaf)?;
        let update_fd = open_or_create_private_child(&app_fd, "update")?;
        Ok(Self {
            app_fd,
            update_fd,
            config,
            handles: Mutex::new(HashMap::new()),
        })
    }

    pub fn config(&self) -> RotationConfig {
        self.config
    }

    fn dir_for(&self, stream: DiskStream) -> &OwnedFd {
        match stream {
            DiskStream::Application => &self.app_fd,
            DiskStream::Update => &self.update_fd,
        }
    }

    fn read_dir_names(&self, stream: DiskStream) -> io::Result<Vec<String>> {
        let dir_fd = self.dir_for(stream);
        let scan_fd = rfs::openat(
            dir_fd,
            ".",
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
            Mode::empty(),
        )?;
        let mut names = Vec::new();
        for entry in rfs::Dir::read_from(&scan_fd)? {
            let entry = entry?;
            let Ok(name) = entry.file_name().to_str() else {
                continue;
            };
            if matches!(name, "." | "..") {
                continue;
            }
            names.push(name.to_owned());
        }
        Ok(names)
    }

    pub fn write_line(&self, tier: DiskTier, line: &str) -> io::Result<()> {
        self.write_line_with_pending(tier, line, None)
    }

    pub fn write_line_with_pending(
        &self,
        tier: DiskTier,
        line: &str,
        pending: Option<&mut PendingCutoffs>,
    ) -> io::Result<()> {
        let mut handles = self
            .handles
            .lock()
            .map_err(|_| io::Error::other("log writer lock poisoned"))?;
        let dir_fd = self.dir_for(tier.stream());
        let active = tier.active_filename();
        let reopen = match handles.get(&tier) {
            None => true,
            Some(open) => match rfs::statat(dir_fd, active.as_str(), AtFlags::SYMLINK_NOFOLLOW) {
                Ok(stat) => {
                    stat.st_dev != open.dev || stat.st_ino != open.ino || !is_private_regular(&stat)
                }
                Err(_) => true,
            },
        };
        if reopen {
            handles.remove(&tier);
            let open = open_private_append(dir_fd, &active)?;
            handles.insert(tier, open);
        }
        let needed = line.len() as u64 + 1;
        let current_len = {
            let open = handles.get(&tier).expect("handle inserted above");
            let stat = rfs::fstat(&open.file)?;
            if !is_private_regular(&stat) {
                return Err(io::Error::other("expected a private regular log file"));
            }
            u64::try_from(stat.st_size).unwrap_or(0)
        };
        if current_len > 0 && current_len.saturating_add(needed) > self.config.max_file_bytes {
            handles.remove(&tier);
            rotate_tier(dir_fd, tier, self.config.max_archive_files, pending)?;
            let fresh = open_private_append(dir_fd, &active)?;
            handles.insert(tier, fresh);
        }
        let open = handles.get_mut(&tier).expect("handle present");
        writeln!(open.file, "{line}")?;
        open.file.flush()
    }

    pub fn list(&self, stream: DiskStream) -> io::Result<Vec<DiskLogFile>> {
        self.list_matching(stream, None)
    }

    pub fn list_matching(
        &self,
        stream: DiskStream,
        line_predicate: Option<&dyn Fn(&str) -> bool>,
    ) -> io::Result<Vec<DiskLogFile>> {
        let dir_fd = self.dir_for(stream);
        let mut entries: Vec<(DiskTier, Option<usize>, DiskLogFile)> = Vec::new();
        for name in self.read_dir_names(stream)? {
            let Some((tier, generation)) = parse_valid_filename(stream, &name) else {
                continue;
            };
            let Ok(stat) = rfs::statat(dir_fd, name.as_str(), AtFlags::SYMLINK_NOFOLLOW) else {
                continue;
            };
            if !is_private_regular(&stat) {
                continue;
            }
            if let Some(predicate) = line_predicate
                && !file_has_matching_line(dir_fd, &name, predicate)?
            {
                continue;
            }
            entries.push((
                tier,
                generation,
                DiskLogFile {
                    filename: name,
                    last_write: i64::try_from(stat.st_mtime).unwrap_or(0),
                    size_bytes: u64::try_from(stat.st_size).unwrap_or(0),
                    rotated: generation.is_some(),
                },
            ));
        }
        entries.sort_by(|a, b| {
            b.2.last_write
                .cmp(&a.2.last_write)
                .then_with(|| a.0.sort_rank().cmp(&b.0.sort_rank()))
                .then_with(|| a.1.is_some().cmp(&b.1.is_some()))
                .then_with(|| a.1.cmp(&b.1))
                .then_with(|| a.2.filename.cmp(&b.2.filename))
        });
        Ok(entries.into_iter().map(|(_, _, info)| info).collect())
    }

    pub fn read(&self, stream: DiskStream, filename: &str) -> io::Result<Option<String>> {
        if parse_valid_filename(stream, filename).is_none() {
            return Ok(None);
        }
        let dir_fd = self.dir_for(stream);
        read_private_file(dir_fd, filename)
    }

    /// Captures and FD-pins every valid private regular log file in `stream` at
    /// its current byte length for `reservation_id`, without mutating files.
    pub fn capture_cutoffs(
        &self,
        stream: DiskStream,
        reservation_id: u64,
        pending: &mut PendingCutoffs,
    ) -> io::Result<()> {
        {
            let mut handles = self
                .handles
                .lock()
                .map_err(|_| io::Error::other("log writer lock poisoned"))?;
            for (tier, open) in handles.iter_mut() {
                if tier.stream() == stream {
                    let _ = open.file.flush();
                }
            }
        }
        let dir_fd = self.dir_for(stream);
        for name in self.read_dir_names(stream)? {
            if parse_valid_filename(stream, &name).is_none() {
                continue;
            }
            let fd = match rfs::openat(
                dir_fd,
                name.as_str(),
                OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
                Mode::empty(),
            ) {
                Ok(fd) => fd,
                Err(rustix::io::Errno::NOENT) => continue,
                Err(err) => {
                    pending.cancel(reservation_id);
                    return Err(io::Error::from(err));
                }
            };
            let stat = match rfs::fstat(&fd) {
                Ok(stat) => stat,
                Err(err) => {
                    pending.cancel(reservation_id);
                    return Err(io::Error::from(err));
                }
            };
            if !is_private_regular(&stat) {
                pending.cancel(reservation_id);
                return Err(io::Error::other(
                    "refused to capture non-private or symlinked log file",
                ));
            }
            let size = u64::try_from(stat.st_size).unwrap_or(0);
            pending.record(stream, (stat.st_dev, stat.st_ino), fd, reservation_id, size);
        }
        Ok(())
    }

    /// Removes only the pre-cutoff byte prefixes belonging to `reservation_id`
    /// while preserving post-reservation bytes, rebasing any other pending
    /// reservations onto rewritten inodes, and releasing `reservation_id`'s
    /// pins once cleanup succeeds. On error, already-pruned files stay updated
    /// while remaining unpruned files stay pinned for worker recovery retries.
    pub fn prune_cutoffs(
        &self,
        stream: DiskStream,
        reservation_id: u64,
        pending: &mut PendingCutoffs,
    ) -> io::Result<usize> {
        let res = self.prune_cutoffs_inner(stream, reservation_id, pending);
        if res.is_ok() {
            pending.cancel(reservation_id);
        }
        res
    }

    fn prune_cutoffs_inner(
        &self,
        stream: DiskStream,
        reservation_id: u64,
        pending: &mut PendingCutoffs,
    ) -> io::Result<usize> {
        if !pending
            .map_for(stream)
            .values()
            .any(|pinned| pinned.cutoffs.contains_key(&reservation_id))
        {
            return Ok(0);
        }
        let mut handles = self
            .handles
            .lock()
            .map_err(|_| io::Error::other("log writer lock poisoned"))?;
        handles.retain(|tier, _| tier.stream() != stream);
        let dir_fd = self.dir_for(stream);
        let mut targets = Vec::new();
        for name in self.read_dir_names(stream)? {
            if parse_valid_filename(stream, &name).is_none() {
                continue;
            }
            let stat = rfs::statat(dir_fd, name.as_str(), AtFlags::SYMLINK_NOFOLLOW)?;
            if !is_private_regular(&stat) {
                return Err(io::Error::other(
                    "refused to prune non-private or symlinked log file",
                ));
            }
            let key = (stat.st_dev, stat.st_ino);
            if let Some(cutoff) = pending
                .map_for(stream)
                .get(&key)
                .and_then(|pinned| pinned.cutoffs.get(&reservation_id).copied())
            {
                let file_size = u64::try_from(stat.st_size).unwrap_or(0);
                targets.push((name, key, cutoff, file_size));
            }
        }
        let mut affected = 0usize;
        for (name, key, cutoff, file_size) in targets {
            if cutoff == 0 {
                continue;
            }
            if file_size <= cutoff {
                match rfs::unlinkat(dir_fd, name.as_str(), AtFlags::empty()) {
                    Ok(()) => {
                        pending.remove_file(stream, key);
                        affected += 1;
                    }
                    Err(rustix::io::Errno::NOENT) => pending.remove_file(stream, key),
                    Err(err) => return Err(io::Error::from(err)),
                }
                continue;
            }
            let Some(raw) = read_private_bytes(dir_fd, &name)? else {
                pending.remove_file(stream, key);
                continue;
            };
            let cut = usize::try_from(cutoff).unwrap_or(raw.len()).min(raw.len());
            if cut >= raw.len() {
                match rfs::unlinkat(dir_fd, name.as_str(), AtFlags::empty()) {
                    Ok(()) => {
                        pending.remove_file(stream, key);
                        affected += 1;
                    }
                    Err(rustix::io::Errno::NOENT) => pending.remove_file(stream, key),
                    Err(err) => return Err(io::Error::from(err)),
                }
            } else {
                let rebased = rebase_cutoffs_after_prefix_strip(
                    pending.map_for(stream).get(&key),
                    reservation_id,
                    cut as u64,
                );
                let pinned_new =
                    atomic_rewrite_private(dir_fd, &name, &raw[cut..], !rebased.is_empty())?;
                if let Some((new_key, new_fd)) = pinned_new {
                    pending.replace_file(stream, key, new_key, new_fd, rebased);
                } else {
                    pending.remove_file(stream, key);
                }
                affected += 1;
            }
        }
        Ok(affected)
    }

    /// Removes rotated archive log files (`generation.is_some()`) whose mtime is at or before
    /// `cutoff_unix`, leaving active log files untouched. Refuses symlinks and non-private files.
    pub fn prune_expired_archives(
        &self,
        stream: DiskStream,
        cutoff_unix: i64,
    ) -> io::Result<usize> {
        self.prune_expired_archives_with_cutoffs(stream, cutoff_unix, None)
    }

    pub(super) fn prune_expired_archives_with_cutoffs(
        &self,
        stream: DiskStream,
        cutoff_unix: i64,
        mut pending: Option<&mut PendingCutoffs>,
    ) -> io::Result<usize> {
        let dir_fd = self.dir_for(stream);
        let mut removed = 0usize;
        for name in self.read_dir_names(stream)? {
            let Some((_, Some(_generation))) = parse_valid_filename(stream, &name) else {
                continue;
            };
            let stat = match rfs::statat(dir_fd, name.as_str(), AtFlags::SYMLINK_NOFOLLOW) {
                Ok(s) => s,
                Err(rustix::io::Errno::NOENT) => continue,
                Err(err) => return Err(io::Error::from(err)),
            };
            if !is_private_regular(&stat) {
                continue;
            }
            let mtime = i64::try_from(stat.st_mtime).unwrap_or(i64::MAX);
            if mtime <= cutoff_unix {
                match rfs::unlinkat(dir_fd, name.as_str(), AtFlags::empty()) {
                    Ok(()) => {
                        if let Some(ref mut cutoffs) = pending {
                            cutoffs.remove_file(stream, (stat.st_dev, stat.st_ino));
                        }
                        removed += 1;
                    }
                    Err(rustix::io::Errno::NOENT) => {}
                    Err(err) => return Err(io::Error::from(err)),
                }
            }
        }
        Ok(removed)
    }

    /// Closes open writer handles for `stream` and removes every valid private
    /// regular log file belonging to `stream`. Refuses symlinks/non-regular slots.
    pub fn prune(&self, stream: DiskStream) -> io::Result<usize> {
        self.prune_filtered(stream, None)
    }

    pub fn prune_filtered(
        &self,
        stream: DiskStream,
        keep_line: Option<&dyn Fn(&str) -> bool>,
    ) -> io::Result<usize> {
        self.prune_filtered_with_pending(stream, keep_line, None)
    }

    /// Closes open writer handles for `stream` and either unlinks all managed
    /// files (`keep_line == None`) or rewrites each managed file atomically in
    /// place to keep only lines matching `keep_line`, rebasing any active
    /// `pending` cutoffs onto the replacement inodes.
    pub fn prune_filtered_with_pending(
        &self,
        stream: DiskStream,
        keep_line: Option<&dyn Fn(&str) -> bool>,
        mut pending: Option<&mut PendingCutoffs>,
    ) -> io::Result<usize> {
        let mut handles = self
            .handles
            .lock()
            .map_err(|_| io::Error::other("log writer lock poisoned"))?;
        handles.retain(|tier, _| tier.stream() != stream);
        let dir_fd = self.dir_for(stream);
        let mut targets = Vec::new();
        for name in self.read_dir_names(stream)? {
            if parse_valid_filename(stream, &name).is_none() {
                continue;
            }
            let stat = rfs::statat(dir_fd, name.as_str(), AtFlags::SYMLINK_NOFOLLOW)?;
            if !is_private_regular(&stat) {
                return Err(io::Error::other(
                    "refused to prune non-private or symlinked log file",
                ));
            }
            targets.push((name, (stat.st_dev, stat.st_ino)));
        }
        let mut affected = 0usize;
        for (name, key) in targets {
            if let Some(keep) = keep_line {
                let Some(raw) = read_private_bytes(dir_fd, &name)? else {
                    if let Some(p) = pending.as_deref_mut() {
                        p.remove_file(stream, key);
                    }
                    continue;
                };
                let existing: Vec<(u64, u64)> = pending
                    .as_deref()
                    .and_then(|p| p.map_for(stream).get(&key))
                    .map(|pinned| pinned.cutoffs.iter().map(|(&id, &off)| (id, off)).collect())
                    .unwrap_or_default();
                let mut rebased: HashMap<u64, u64> = HashMap::new();
                let mut kept = Vec::with_capacity(raw.len());
                let mut removed_any = false;
                let mut pos: u64 = 0;
                for chunk in raw.split_inclusive(|&b| b == b'\n') {
                    let chunk_len = chunk.len() as u64;
                    let text = String::from_utf8_lossy(chunk);
                    let trimmed = text.trim_end_matches(['\r', '\n']);
                    if keep(trimmed) {
                        kept.extend_from_slice(chunk);
                        for &(res_id, cutoff) in &existing {
                            if pos < cutoff {
                                let covered = (cutoff - pos).min(chunk_len);
                                *rebased.entry(res_id).or_insert(0) += covered;
                            }
                        }
                    } else {
                        removed_any = true;
                    }
                    pos += chunk_len;
                }
                if !removed_any {
                    continue;
                }
                if kept.is_empty() {
                    match rfs::unlinkat(dir_fd, name.as_str(), AtFlags::empty()) {
                        Ok(()) => {
                            if let Some(p) = pending.as_deref_mut() {
                                p.remove_file(stream, key);
                            }
                            affected += 1;
                        }
                        Err(rustix::io::Errno::NOENT) => {
                            if let Some(p) = pending.as_deref_mut() {
                                p.remove_file(stream, key);
                            }
                        }
                        Err(err) => return Err(io::Error::from(err)),
                    }
                } else {
                    rebased.retain(|_, off| *off > 0);
                    let pinned_new =
                        atomic_rewrite_private(dir_fd, &name, &kept, !rebased.is_empty())?;
                    if let Some(p) = pending.as_deref_mut() {
                        if let Some((new_key, new_fd)) = pinned_new {
                            p.replace_file(stream, key, new_key, new_fd, rebased);
                        } else {
                            p.remove_file(stream, key);
                        }
                    }
                    affected += 1;
                }
            } else {
                match rfs::unlinkat(dir_fd, name.as_str(), AtFlags::empty()) {
                    Ok(()) => {
                        if let Some(p) = pending.as_deref_mut() {
                            p.remove_file(stream, key);
                        }
                        affected += 1;
                    }
                    Err(rustix::io::Errno::NOENT) => {
                        if let Some(p) = pending.as_deref_mut() {
                            p.remove_file(stream, key);
                        }
                    }
                    Err(err) => return Err(io::Error::from(err)),
                }
            }
        }
        Ok(affected)
    }
}

#[cfg(test)]
#[path = "rotation_tests.rs"]
mod tests;
