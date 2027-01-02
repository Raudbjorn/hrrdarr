//! Low-level private (`0700` dir / `0600` file) POSIX filesystem helpers for
//! `rotation.rs`, refusing symlinks, hard links, and group/world-readable modes.
use super::{DiskTier, MAX_READ_BYTES, PendingCutoffs};
use rustix::fs::{self as rfs, AtFlags, FileType, Mode, OFlags};
use std::{
    fs::File,
    io::{self, BufRead, BufReader, Read, Write},
    os::fd::OwnedFd,
    path::{Component, Path},
};

pub(super) struct OpenHandle {
    pub(super) file: File,
    pub(super) dev: u64,
    pub(super) ino: u64,
}

pub(super) fn read_private_bytes(dir_fd: &OwnedFd, filename: &str) -> io::Result<Option<Vec<u8>>> {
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

pub(super) fn read_private_file(dir_fd: &OwnedFd, filename: &str) -> io::Result<Option<String>> {
    Ok(read_private_bytes(dir_fd, filename)?
        .map(|bytes| String::from_utf8_lossy(&bytes).into_owned()))
}

pub(super) fn file_has_matching_line(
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

/// Atomically replaces `target` with a fresh `0600` file containing `bytes`.
/// When `pin_new` is true, returns the replacement file's `(st_dev, st_ino)`
/// and an open read-only descriptor pinning that inode against reuse.
pub(super) fn atomic_rewrite_private(
    dir_fd: &OwnedFd,
    target: &str,
    bytes: &[u8],
    pin_new: bool,
) -> io::Result<Option<((u64, u64), OwnedFd)>> {
    let tmp = format!(".prune-{}.tmp", uuid::Uuid::new_v4());
    let fd = rfs::openat(
        dir_fd,
        tmp.as_str(),
        OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::from_raw_mode(0o600),
    )?;
    let write_res = (|| -> io::Result<Option<((u64, u64), OwnedFd)>> {
        let mut file = File::from(fd);
        file.write_all(bytes)?;
        file.flush()?;
        let pinned = if pin_new {
            let ro_fd = rfs::openat(
                dir_fd,
                tmp.as_str(),
                OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
                Mode::empty(),
            )?;
            let stat = rfs::fstat(&ro_fd)?;
            if !is_private_regular(&stat) {
                return Err(io::Error::other(
                    "refused non-private temporary log file during rewrite",
                ));
            }
            Some(((stat.st_dev, stat.st_ino), ro_fd))
        } else {
            None
        };
        let _ = verify_slot_regular_if_present(dir_fd, target)?;
        rfs::renameat(dir_fd, tmp.as_str(), dir_fd, target)?;
        Ok(pinned)
    })();
    if write_res.is_err() {
        let _ = rfs::unlinkat(dir_fd, tmp.as_str(), AtFlags::empty());
    }
    write_res
}

pub(super) fn is_private_regular(stat: &rfs::Stat) -> bool {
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

pub(super) fn open_dir_walk(path: &Path) -> io::Result<OwnedFd> {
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

pub(super) fn open_private_dir_walk(path: &Path) -> io::Result<OwnedFd> {
    let dir = open_dir_walk(path)?;
    let stat = rfs::fstat(&dir)?;
    if !is_private_dir(&stat) {
        return Err(io::Error::other(
            "expected a private (0700) owned log directory",
        ));
    }
    Ok(dir)
}

pub(super) fn open_or_create_private_child(parent: &OwnedFd, leaf: &str) -> io::Result<OwnedFd> {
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

pub(super) fn open_private_append(dir_fd: &OwnedFd, name: &str) -> io::Result<OpenHandle> {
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

pub(super) fn verify_slot_regular_if_present(
    dir_fd: &OwnedFd,
    name: &str,
) -> io::Result<Option<rfs::Stat>> {
    match rfs::statat(dir_fd, name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(stat) => {
            if !is_private_regular(&stat) {
                return Err(io::Error::other(
                    "refused to rotate over non-private or symlinked file",
                ));
            }
            Ok(Some(stat))
        }
        Err(rustix::io::Errno::NOENT) => Ok(None),
        Err(err) => Err(io::Error::from(err)),
    }
}

pub(super) fn rotate_tier(
    dir_fd: &OwnedFd,
    tier: DiskTier,
    max_archives: usize,
    mut pending: Option<&mut PendingCutoffs>,
) -> io::Result<()> {
    if max_archives == 0 {
        return Ok(());
    }
    let stream = tier.stream();
    let oldest = tier.archive_filename(max_archives - 1);
    if let Some(stat) = verify_slot_regular_if_present(dir_fd, &oldest)? {
        rfs::unlinkat(dir_fd, oldest.as_str(), AtFlags::empty())?;
        if let Some(p) = pending.as_deref_mut() {
            p.remove_file(stream, (stat.st_dev, stat.st_ino));
        }
    }
    for idx in (1..max_archives).rev() {
        let src = tier.archive_filename(idx - 1);
        let dst = tier.archive_filename(idx);
        if verify_slot_regular_if_present(dir_fd, &src)?.is_some() {
            let overwritten = verify_slot_regular_if_present(dir_fd, &dst)?;
            rfs::renameat(dir_fd, src.as_str(), dir_fd, dst.as_str())?;
            if let Some(dst_stat) = overwritten
                && let Some(p) = pending.as_deref_mut()
            {
                p.remove_file(stream, (dst_stat.st_dev, dst_stat.st_ino));
            }
        }
    }
    let active = tier.active_filename();
    let first = tier.archive_filename(0);
    if verify_slot_regular_if_present(dir_fd, &active)?.is_some() {
        let overwritten = verify_slot_regular_if_present(dir_fd, &first)?;
        rfs::renameat(dir_fd, active.as_str(), dir_fd, first.as_str())?;
        if let Some(dst_stat) = overwritten
            && let Some(p) = pending
        {
            p.remove_file(stream, (dst_stat.st_dev, dst_stat.st_ino));
        }
    }
    Ok(())
}
