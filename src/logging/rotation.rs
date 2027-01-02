//! Multi-generation rotated disk log files with private 0600 permissions and
//! strict symlink/hard-link refusal via directory-pinned POSIX syscalls.
use rustix::fs::{self as rfs, AtFlags, FileType, Mode, OFlags};
use std::{
    collections::HashMap,
    fs::File,
    io::{self, Read, Write},
    os::fd::OwnedFd,
    path::{Component, Path},
    sync::Mutex,
};

pub const DEFAULT_MAX_FILE_BYTES: u64 = 1024 * 1024;
pub const MIN_MAX_FILE_BYTES: u64 = 4096;
pub const MAX_MAX_FILE_BYTES: u64 = 100 * 1024 * 1024;
pub const DEFAULT_MAX_ARCHIVE_FILES: usize = 5;
pub const MAX_ARCHIVE_FILES: usize = 50;
pub const MAX_READ_BYTES: u64 = 16 * 1024 * 1024;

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
        let file = File::from(fd);
        let cap = self
            .config
            .max_file_bytes
            .saturating_add(64 * 1024)
            .min(MAX_READ_BYTES);
        let mut bytes = Vec::new();
        file.take(cap + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > cap {
            bytes.truncate(cap as usize);
        }
        Ok(Some(String::from_utf8_lossy(&bytes).into_owned()))
    }

    /// Closes open writer handles for `stream` and removes every valid private
    /// regular log file belonging to `stream`. Refuses symlinks/non-regular slots.
    pub fn prune(&self, stream: DiskStream) -> io::Result<usize> {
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
        let mut removed = 0usize;
        for name in targets {
            match rfs::unlinkat(dir_fd, name.as_str(), AtFlags::empty()) {
                Ok(()) => removed += 1,
                Err(rustix::io::Errno::NOENT) => {}
                Err(err) => return Err(io::Error::from(err)),
            }
        }
        Ok(removed)
    }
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
mod tests {
    use super::*;
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
    use std::path::PathBuf;

    struct TempDir(PathBuf);
    impl TempDir {
        fn private() -> io::Result<Self> {
            let path = std::env::temp_dir().join(format!("hrrdarr-rot-{}", uuid::Uuid::new_v4()));
            std::fs::DirBuilder::new().mode(0o700).create(&path)?;
            Ok(Self(path))
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn rotates_multiple_generations_enforces_0600_and_prunes_cleanly() -> io::Result<()> {
        let dir = TempDir::private()?;
        let config = RotationConfig {
            max_file_bytes: 20,
            max_archive_files: 3,
        };
        let rot = RotatingDir::open_existing_private(&dir.0, config)?;
        for i in 0..6 {
            rot.write_line(DiskTier::Info, &format!("line-{i:02}-payload-xx"))?;
        }
        rot.write_line(DiskTier::Debug, "debug-entry-1")?;
        rot.write_line(DiskTier::Trace, "trace-entry-1")?;
        rot.write_line(DiskTier::Update, "update-entry-1")?;

        let app_files = rot.list(DiskStream::Application)?;
        let names: Vec<_> = app_files.iter().map(|f| f.filename.as_str()).collect();
        // Active + 3 archives for Info (4 files), plus 1 Debug and 1 Trace = 6 files total.
        assert_eq!(names.len(), 6, "{names:?}");
        assert!(names.contains(&"hrrdarr.txt"));
        assert!(names.contains(&"hrrdarr.0.txt"));
        assert!(names.contains(&"hrrdarr.1.txt"));
        assert!(names.contains(&"hrrdarr.2.txt"));
        assert!(!names.contains(&"hrrdarr.3.txt"));
        assert!(names.contains(&"hrrdarr.debug.txt"));
        assert!(names.contains(&"hrrdarr.trace.txt"));

        for name in &names {
            let mode = std::fs::symlink_metadata(dir.0.join(name))?
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600, "{name} must be 0600");
        }
        assert_eq!(
            rot.read(DiskStream::Application, "hrrdarr.txt")?.as_deref(),
            Some("line-05-payload-xx\n")
        );
        assert_eq!(
            rot.read(DiskStream::Application, "hrrdarr.0.txt")?
                .as_deref(),
            Some("line-04-payload-xx\n")
        );
        assert_eq!(
            rot.read(DiskStream::Application, "hrrdarr.2.txt")?
                .as_deref(),
            Some("line-02-payload-xx\n")
        );
        assert!(
            rot.read(DiskStream::Application, "../etc/passwd")?
                .is_none()
        );
        assert!(rot.read(DiskStream::Application, "update.txt")?.is_none());

        let update_files = rot.list(DiskStream::Update)?;
        assert_eq!(update_files.len(), 1);
        assert_eq!(update_files[0].filename, "update.txt");

        let removed = rot.prune(DiskStream::Application)?;
        assert_eq!(removed, 6);
        assert!(rot.list(DiskStream::Application)?.is_empty());
        // Update logs stay untouched when application logs are pruned.
        assert_eq!(rot.list(DiskStream::Update)?.len(), 1);

        // Next write after prune recreates a fresh 0600 file cleanly.
        rot.write_line(DiskTier::Info, "after-prune")?;
        assert_eq!(
            rot.read(DiskStream::Application, "hrrdarr.txt")?.as_deref(),
            Some("after-prune\n")
        );
        assert_eq!(
            std::fs::symlink_metadata(dir.0.join("hrrdarr.txt"))?.mode() & 0o777,
            0o600
        );
        Ok(())
    }

    #[test]
    fn refuses_symlinks_hardlinks_and_group_readable_files_or_dirs() -> io::Result<()> {
        let dir = TempDir::private()?;
        let link_dir = dir.0.with_extension("symlink");
        std::os::unix::fs::symlink(&dir.0, &link_dir)?;
        assert!(RotatingDir::open_existing_private(&link_dir, RotationConfig::default()).is_err());
        let _ = std::fs::remove_file(&link_dir);

        // World/group readable directory is refused.
        let public = TempDir::private()?;
        std::fs::set_permissions(&public.0, std::fs::Permissions::from_mode(0o755))?;
        assert!(RotatingDir::open_existing_private(&public.0, RotationConfig::default()).is_err());

        // Symlinked active log file is refused for write, read, list, and prune.
        let target = dir.0.join("outside.txt");
        std::fs::write(&target, "sensitive")?;
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o600))?;
        std::os::unix::fs::symlink(&target, dir.0.join("hrrdarr.txt"))?;
        let rot = RotatingDir::open_existing_private(&dir.0, RotationConfig::default())?;
        assert!(rot.write_line(DiskTier::Info, "hello").is_err());
        assert!(rot.list(DiskStream::Application)?.is_empty());
        assert!(rot.read(DiskStream::Application, "hrrdarr.txt").is_err());
        assert!(rot.prune(DiskStream::Application).is_err());
        assert_eq!(std::fs::read_to_string(&target)?, "sensitive");
        std::fs::remove_file(dir.0.join("hrrdarr.txt"))?;

        // Hard-linked log file is refused.
        std::fs::hard_link(&target, dir.0.join("hrrdarr.txt"))?;
        assert!(rot.write_line(DiskTier::Info, "hello").is_err());
        assert!(rot.read(DiskStream::Application, "hrrdarr.txt").is_err());
        std::fs::remove_file(dir.0.join("hrrdarr.txt"))?;

        // Mode 0644 file is refused.
        std::fs::write(dir.0.join("hrrdarr.txt"), "public\n")?;
        std::fs::set_permissions(
            dir.0.join("hrrdarr.txt"),
            std::fs::Permissions::from_mode(0o644),
        )?;
        assert!(rot.write_line(DiskTier::Info, "hello").is_err());
        assert!(rot.read(DiskStream::Application, "hrrdarr.txt").is_err());
        Ok(())
    }
}
