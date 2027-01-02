//! Multi-generation rotated disk log files with private 0600 permissions and
//! strict symlink/hard-link refusal via directory-pinned POSIX syscalls.
use rustix::fs::{self as rfs, AtFlags, FileType, Mode, OFlags};
use std::{
    collections::HashMap,
    fs::File,
    io::{self, BufRead, BufReader, Read, Write},
    os::fd::OwnedFd,
    path::{Component, Path},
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

struct OpenHandle {
    file: File,
    dev: u64,
    ino: u64,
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
            rotate_tier(dir_fd, tier, self.config.max_archive_files)?;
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

    /// Snapshots `(st_dev, st_ino) -> st_size` for every private regular log
    /// file currently in `stream` without mutating, rotating, or unlinking files.
    pub fn snapshot_offsets(&self, stream: DiskStream) -> io::Result<HashMap<(u64, u64), u64>> {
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
        let mut offsets = HashMap::new();
        for name in self.read_dir_names(stream)? {
            if parse_valid_filename(stream, &name).is_none() {
                continue;
            }
            let Ok(stat) = rfs::statat(dir_fd, name.as_str(), AtFlags::SYMLINK_NOFOLLOW) else {
                continue;
            };
            if !is_private_regular(&stat) {
                continue;
            }
            offsets.insert(
                (stat.st_dev, stat.st_ino),
                u64::try_from(stat.st_size).unwrap_or(0),
            );
        }
        Ok(offsets)
    }

    /// Removes only the pre-cutoff byte prefixes of files matching `cutoffs`
    /// by `(st_dev, st_ino)`: files entirely within `cutoff` are unlinked,
    /// files with post-cutoff bytes appended are atomically rewritten in `0600`
    /// mode keeping only `bytes[cutoff..]`, and newly created files are untouched.
    pub fn prune_cutoffs(
        &self,
        stream: DiskStream,
        cutoffs: &HashMap<(u64, u64), u64>,
    ) -> io::Result<usize> {
        if cutoffs.is_empty() {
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
            if let Some(&cutoff) = cutoffs.get(&(stat.st_dev, stat.st_ino)) {
                let file_size = u64::try_from(stat.st_size).unwrap_or(0);
                targets.push((name, cutoff, file_size));
            }
        }
        let mut affected = 0usize;
        for (name, cutoff, file_size) in targets {
            if cutoff == 0 {
                continue;
            }
            if file_size <= cutoff {
                match rfs::unlinkat(dir_fd, name.as_str(), AtFlags::empty()) {
                    Ok(()) => affected += 1,
                    Err(rustix::io::Errno::NOENT) => {}
                    Err(err) => return Err(io::Error::from(err)),
                }
                continue;
            }
            let Some(raw) = read_private_bytes(dir_fd, &name)? else {
                continue;
            };
            let cut = usize::try_from(cutoff).unwrap_or(raw.len()).min(raw.len());
            if cut >= raw.len() {
                match rfs::unlinkat(dir_fd, name.as_str(), AtFlags::empty()) {
                    Ok(()) => affected += 1,
                    Err(rustix::io::Errno::NOENT) => {}
                    Err(err) => return Err(io::Error::from(err)),
                }
            } else {
                atomic_rewrite_private(dir_fd, &name, &raw[cut..])?;
                affected += 1;
            }
        }
        Ok(affected)
    }

    /// Closes open writer handles for `stream` and removes every valid private
    /// regular log file belonging to `stream`. Refuses symlinks/non-regular slots.
    pub fn prune(&self, stream: DiskStream) -> io::Result<usize> {
        self.prune_filtered(stream, None)
    }

    /// Closes open writer handles for `stream` and either unlinks all managed
    /// files (`keep_line == None`) or rewrites each managed file atomically in
    /// place to keep only lines matching `keep_line`, unlinking files that
    /// become empty. Refuses symlinks, hard links, and non-0600 files.
    pub fn prune_filtered(
        &self,
        stream: DiskStream,
        keep_line: Option<&dyn Fn(&str) -> bool>,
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
            targets.push(name);
        }
        let mut affected = 0usize;
        for name in targets {
            if let Some(keep) = keep_line {
                let Some(raw) = read_private_file(dir_fd, &name)? else {
                    continue;
                };
                let mut kept = String::with_capacity(raw.len());
                let mut removed_any = false;
                for line in raw.lines() {
                    if keep(line) {
                        kept.push_str(line);
                        kept.push('\n');
                    } else {
                        removed_any = true;
                    }
                }
                if !removed_any {
                    continue;
                }
                if kept.is_empty() {
                    match rfs::unlinkat(dir_fd, name.as_str(), AtFlags::empty()) {
                        Ok(()) => affected += 1,
                        Err(rustix::io::Errno::NOENT) => {}
                        Err(err) => return Err(io::Error::from(err)),
                    }
                } else {
                    atomic_rewrite_private(dir_fd, &name, kept.as_bytes())?;
                    affected += 1;
                }
            } else {
                match rfs::unlinkat(dir_fd, name.as_str(), AtFlags::empty()) {
                    Ok(()) => affected += 1,
                    Err(rustix::io::Errno::NOENT) => {}
                    Err(err) => return Err(io::Error::from(err)),
                }
            }
        }
        Ok(affected)
    }
}

fn read_private_bytes(dir_fd: &OwnedFd, filename: &str) -> io::Result<Option<Vec<u8>>> {
    let fd = match rfs::openat(
        dir_fd,
        filename,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    ) {
        Ok(fd) => fd,
        Err(rustix::io::Errno::NOENT) => return Ok(None),
        Err(err) => return Err(io::Error::from(err)),
    };
    let stat = rfs::fstat(&fd)?;
    if !is_private_regular(&stat) {
        return Err(io::Error::other(
            "refused non-private or non-regular log file",
        ));
    }
    let file_size = u64::try_from(stat.st_size).unwrap_or(0);
    if file_size > MAX_READ_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "log file exceeds maximum readable size",
        ));
    }
    let file = File::from(fd);
    let mut bytes = Vec::with_capacity(file_size as usize);
    file.take(MAX_READ_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_READ_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "log file exceeds maximum readable size",
        ));
    }
    Ok(Some(bytes))
}

fn read_private_file(dir_fd: &OwnedFd, filename: &str) -> io::Result<Option<String>> {
    Ok(read_private_bytes(dir_fd, filename)?
        .map(|bytes| String::from_utf8_lossy(&bytes).into_owned()))
}

fn file_has_matching_line(
    dir_fd: &OwnedFd,
    filename: &str,
    predicate: &dyn Fn(&str) -> bool,
) -> io::Result<bool> {
    let fd = match rfs::openat(
        dir_fd,
        filename,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    ) {
        Ok(fd) => fd,
        Err(rustix::io::Errno::NOENT) => return Ok(false),
        Err(err) => return Err(io::Error::from(err)),
    };
    let stat = rfs::fstat(&fd)?;
    if !is_private_regular(&stat) {
        return Ok(false);
    }
    let mut reader = BufReader::new(File::from(fd));
    let mut line = String::new();
    loop {
        line.clear();
        let read = reader.read_line(&mut line)?;
        if read == 0 {
            return Ok(false);
        }
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if predicate(trimmed) {
            return Ok(true);
        }
    }
}

fn atomic_rewrite_private(dir_fd: &OwnedFd, target: &str, bytes: &[u8]) -> io::Result<()> {
    let tmp = format!(".prune-{}.tmp", uuid::Uuid::new_v4());
    let fd = rfs::openat(
        dir_fd,
        tmp.as_str(),
        OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::from_raw_mode(0o600),
    )?;
    let write_res = (|| -> io::Result<()> {
        let mut file = File::from(fd);
        file.write_all(bytes)?;
        file.flush()?;
        let _ = verify_slot_regular_if_present(dir_fd, target)?;
        rfs::renameat(dir_fd, tmp.as_str(), dir_fd, target)?;
        Ok(())
    })();
    if write_res.is_err() {
        let _ = rfs::unlinkat(dir_fd, tmp.as_str(), AtFlags::empty());
    }
    write_res
}

fn is_private_regular(stat: &rfs::Stat) -> bool {
    FileType::from_raw_mode(stat.st_mode) == FileType::RegularFile
        && stat.st_nlink == 1
        && (stat.st_mode & 0o077) == 0
        && stat.st_uid == rustix::process::geteuid().as_raw()
}

fn is_private_dir(stat: &rfs::Stat) -> bool {
    FileType::from_raw_mode(stat.st_mode) == FileType::Directory
        && (stat.st_mode & 0o077) == 0
        && stat.st_uid == rustix::process::geteuid().as_raw()
}

fn open_dir_walk(path: &Path) -> io::Result<OwnedFd> {
    if !path.is_absolute() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected an absolute log directory path",
        ));
    }
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let mut dir = rfs::open("/", flags, Mode::empty())?;
    for part in path.components() {
        match part {
            Component::RootDir => continue,
            Component::Normal(name) => {
                dir = rfs::openat(&dir, name, flags, Mode::empty())?;
            }
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "expected a canonical absolute log directory",
                ));
            }
        }
    }
    Ok(dir)
}

fn open_private_dir_walk(path: &Path) -> io::Result<OwnedFd> {
    let dir = open_dir_walk(path)?;
    let stat = rfs::fstat(&dir)?;
    if !is_private_dir(&stat) {
        return Err(io::Error::other(
            "expected a private (0700) owned log directory",
        ));
    }
    Ok(dir)
}

fn open_or_create_private_child(parent: &OwnedFd, leaf: &str) -> io::Result<OwnedFd> {
    match rfs::mkdirat(parent, leaf, Mode::from_raw_mode(0o700)) {
        Ok(()) | Err(rustix::io::Errno::EXIST) => {}
        Err(err) => return Err(io::Error::from(err)),
    }
    let dir = rfs::openat(
        parent,
        leaf,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )?;
    let stat = rfs::fstat(&dir)?;
    if !is_private_dir(&stat) {
        return Err(io::Error::other(
            "expected a private (0700) owned log directory",
        ));
    }
    Ok(dir)
}

fn open_private_append(dir_fd: &OwnedFd, name: &str) -> io::Result<OpenHandle> {
    let fd = rfs::openat(
        dir_fd,
        name,
        OFlags::WRONLY
            | OFlags::APPEND
            | OFlags::CREATE
            | OFlags::NOFOLLOW
            | OFlags::NONBLOCK
            | OFlags::CLOEXEC,
        Mode::from_raw_mode(0o600),
    )?;
    let stat = rfs::fstat(&fd)?;
    if !is_private_regular(&stat) {
        return Err(io::Error::other(
            "expected a private (0600) regular log file",
        ));
    }
    Ok(OpenHandle {
        file: File::from(fd),
        dev: stat.st_dev,
        ino: stat.st_ino,
    })
}

fn verify_slot_regular_if_present(dir_fd: &OwnedFd, name: &str) -> io::Result<bool> {
    match rfs::statat(dir_fd, name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(stat) => {
            if !is_private_regular(&stat) {
                return Err(io::Error::other(
                    "refused to rotate over non-private or symlinked file",
                ));
            }
            Ok(true)
        }
        Err(rustix::io::Errno::NOENT) => Ok(false),
        Err(err) => Err(io::Error::from(err)),
    }
}

fn rotate_tier(dir_fd: &OwnedFd, tier: DiskTier, max_archives: usize) -> io::Result<()> {
    if max_archives == 0 {
        return Ok(());
    }
    let oldest = tier.archive_filename(max_archives - 1);
    if verify_slot_regular_if_present(dir_fd, &oldest)? {
        rfs::unlinkat(dir_fd, oldest.as_str(), AtFlags::empty())?;
    }
    for idx in (1..max_archives).rev() {
        let src = tier.archive_filename(idx - 1);
        let dst = tier.archive_filename(idx);
        if verify_slot_regular_if_present(dir_fd, &src)? {
            let _ = verify_slot_regular_if_present(dir_fd, &dst)?;
            rfs::renameat(dir_fd, src.as_str(), dir_fd, dst.as_str())?;
        }
    }
    let active = tier.active_filename();
    let first = tier.archive_filename(0);
    if verify_slot_regular_if_present(dir_fd, &active)? {
        let _ = verify_slot_regular_if_present(dir_fd, &first)?;
        rfs::renameat(dir_fd, active.as_str(), dir_fd, first.as_str())?;
    }
    Ok(())
}

#[cfg(test)]
#[path = "rotation_tests.rs"]
mod tests;
