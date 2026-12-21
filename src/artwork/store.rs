//! Private artwork directory: blocking filesystem work only, run on the blocking pool.
//!
//! Files are named by 32 lowercase hex digits and opened relative to the directory descriptor
//! without following links, so neither the database nor a request can steer a read or delete
//! outside the directory. A write is staged in a hidden temporary file, synced, then renamed.
use super::fetch::MAX_IMAGE_BYTES;
use rustix::fs::{self, AtFlags, FileType, Mode, OFlags};
use std::{
    ffi::OsStr,
    fs::File,
    io::{self, Read, Write},
    os::{fd::OwnedFd, unix::ffi::OsStrExt},
    path::Path,
    time::{Duration, SystemTime},
};

const TEMP_PREFIX: &str = ".tmp-";
const NAME_LENGTH: usize = 32;

pub(super) fn valid_name(name: &str) -> bool {
    name.len() == NAME_LENGTH
        && name
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn open_dir(path: &Path, create: bool) -> io::Result<OwnedFd> {
    if create {
        match fs::mkdirat(fs::CWD, path, Mode::from_raw_mode(0o700)) {
            Ok(()) | Err(rustix::io::Errno::EXIST) => {}
            Err(e) => return Err(e.into()),
        }
    }
    let dir = fs::openat(
        fs::CWD,
        path,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )?;
    let stat = fs::fstat(&dir)?;
    if FileType::from_raw_mode(stat.st_mode) != FileType::Directory {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    Ok(dir)
}

/// Removes the staged file unless the write completed.
struct Staged<'a> {
    dir: &'a OwnedFd,
    name: String,
    done: bool,
}
impl Drop for Staged<'_> {
    fn drop(&mut self) {
        if !self.done {
            let _ = fs::unlinkat(self.dir, self.name.as_str(), AtFlags::empty());
        }
    }
}

/// Atomically publishes `bytes` under a fresh name and returns that name.
pub(super) fn write(dir: &Path, bytes: &[u8]) -> io::Result<String> {
    if bytes.is_empty() || bytes.len() > MAX_IMAGE_BYTES {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let dir = open_dir(dir, true)?;
    let name = uuid::Uuid::new_v4().simple().to_string();
    let mut staged = Staged {
        dir: &dir,
        name: format!("{TEMP_PREFIX}{name}"),
        done: false,
    };
    let mut file: File = fs::openat(
        &dir,
        staged.name.as_str(),
        OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::from_raw_mode(0o600),
    )?
    .into();
    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);
    fs::renameat_with(
        &dir,
        staged.name.as_str(),
        &dir,
        name.as_str(),
        fs::RenameFlags::NOREPLACE,
    )?;
    staged.done = true;
    fs::fsync(&dir)?;
    Ok(name)
}

/// Reads a cache file only when it is a single-link regular file of the recorded length and
/// digest. Any mismatch is `Ok(None)`: the entry is unusable, not an I/O failure.
pub(super) fn read(
    dir: &Path,
    name: &str,
    length: u64,
    sha256: &str,
) -> io::Result<Option<Vec<u8>>> {
    if !valid_name(name) || length == 0 || length > MAX_IMAGE_BYTES as u64 {
        return Ok(None);
    }
    let dir = match open_dir(dir, false) {
        Ok(dir) => dir,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let file: File = match fs::openat(
        &dir,
        name,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC | OFlags::NOCTTY,
        Mode::empty(),
    ) {
        Ok(fd) => fd.into(),
        Err(rustix::io::Errno::NOENT | rustix::io::Errno::LOOP) => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    let stat = fs::fstat(&file)?;
    if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile
        || stat.st_nlink != 1
        || u64::try_from(stat.st_size).ok() != Some(length)
    {
        return Ok(None);
    }
    let mut bytes = Vec::with_capacity(length as usize);
    (&file).take(length + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 != length || crate::db::sha256_hex(&bytes) != sha256 {
        return Ok(None);
    }
    Ok(Some(bytes))
}

/// Deletes one cache file; an already absent file counts as removed.
pub(super) fn remove(dir: &Path, name: &str) -> io::Result<()> {
    if !valid_name(name) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let dir = match open_dir(dir, false) {
        Ok(dir) => dir,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    match fs::unlinkat(&dir, name, AtFlags::empty()) {
        Ok(()) | Err(rustix::io::Errno::NOENT) => Ok(()),
        Err(e) => Err(e.into()),
    }
}

/// Directory entries one scan reads at most. Names are cheap to read; only the `limit` selected
/// per pass are inspected further. A directory beyond this has its readdir tail unseen.
const MAX_SCANNED_ENTRIES: usize = 1 << 21;

/// One bounded pass over the cache directory.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Strays {
    /// Old published names for the caller to check against the database.
    pub(super) names: Vec<String>,
    /// Where the next pass continues; `None` once the pass reached the end of the name order.
    pub(super) next: Option<String>,
}

/// Files older than `age` among the first `limit` cache names ordered after `after`: staged
/// leftovers of an interrupted write (removed here) and published names for the caller to check
/// against the database. Younger files may belong to a write whose row is not committed yet.
/// Passing each result's `next` back as `after` visits the whole directory across passes.
pub(super) fn strays(
    dir: &Path,
    age: Duration,
    limit: usize,
    after: Option<&str>,
) -> io::Result<Strays> {
    let dir = match open_dir(dir, false) {
        Ok(dir) => dir,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Strays::default()),
        Err(e) => return Err(e),
    };
    let cutoff = SystemTime::now()
        .checked_sub(age)
        .and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs() as i64);
    // The `limit` smallest cache names after the cursor; readdir order is arbitrary but stable,
    // so a fixed prefix of it would hide everything behind live files forever.
    let mut selected = std::collections::BinaryHeap::with_capacity(limit.saturating_add(1));
    let mut more = false;
    for entry in fs::Dir::read_from(&dir)?.take(MAX_SCANNED_ENTRIES) {
        let entry = entry?;
        let Some(name) = OsStr::from_bytes(entry.file_name().to_bytes()).to_str() else {
            continue;
        };
        let cache = name.strip_prefix(TEMP_PREFIX).is_some_and(valid_name) || valid_name(name);
        if !cache || after.is_some_and(|after| name <= after) {
            continue;
        }
        if selected.len() < limit {
            selected.push(name.to_owned());
        } else {
            more = true;
            if selected
                .peek()
                .is_some_and(|largest: &String| name < largest.as_str())
            {
                selected.pop();
                selected.push(name.to_owned());
            }
        }
    }
    let selected = selected.into_sorted_vec();
    let next = more.then(|| selected.last().cloned()).flatten();
    let mut names = Vec::new();
    for name in selected {
        let Ok(stat) = fs::statat(&dir, &name, AtFlags::SYMLINK_NOFOLLOW) else {
            continue;
        };
        if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile
            || i64::try_from(stat.st_mtime).unwrap_or(i64::MAX) > cutoff
        {
            continue;
        }
        if name.starts_with(TEMP_PREFIX) {
            let _ = fs::unlinkat(&dir, &name, AtFlags::empty());
        } else {
            names.push(name);
        }
    }
    Ok(Strays { names, next })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_atomically_and_reads_only_verified_files() {
        let root = std::env::temp_dir().join(format!("artwork-store-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&root).unwrap();
        let dir = root.join("cache");
        let bytes = b"image-bytes".to_vec();
        let digest = crate::db::sha256_hex(&bytes);
        let name = write(&dir, &bytes).unwrap();
        assert!(valid_name(&name));
        assert_eq!(
            read(&dir, &name, bytes.len() as u64, &digest).unwrap(),
            Some(bytes.clone())
        );
        // Length, digest and name mismatches are unusable entries, never errors or partial reads.
        assert_eq!(read(&dir, &name, 3, &digest).unwrap(), None);
        assert_eq!(
            read(&dir, &name, bytes.len() as u64, &"0".repeat(64)).unwrap(),
            None
        );
        assert_eq!(read(&dir, "../cache", 1, &digest).unwrap(), None);
        // A link in place of a cache file is never followed.
        let outside = root.join("outside");
        std::fs::write(&outside, &bytes).unwrap();
        let linked = "f".repeat(32);
        std::os::unix::fs::symlink(&outside, dir.join(&linked)).unwrap();
        assert_eq!(
            read(&dir, &linked, bytes.len() as u64, &digest).unwrap(),
            None
        );
        remove(&dir, &linked).unwrap();
        assert!(outside.exists());
        // Only staged leftovers and published names are reported; fresh files are kept.
        std::fs::write(dir.join(format!("{TEMP_PREFIX}{}", "a".repeat(32))), b"x").unwrap();
        std::fs::write(dir.join("unrelated"), b"x").unwrap();
        assert!(
            strays(&dir, Duration::from_secs(3600), 100, None)
                .unwrap()
                .names
                .is_empty()
        );
        let old = strays(&dir, Duration::ZERO, 100, None).unwrap();
        assert_eq!(
            old,
            Strays {
                names: vec![name.clone()],
                next: None
            }
        );
        assert!(
            !dir.join(format!("{TEMP_PREFIX}{}", "a".repeat(32)))
                .exists()
        );
        assert!(dir.join("unrelated").exists());
        remove(&dir, &name).unwrap();
        remove(&dir, &name).unwrap();
        assert_eq!(
            read(&dir, &name, bytes.len() as u64, &digest).unwrap(),
            None
        );
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn stray_scans_continue_past_the_first_page() {
        let dir = std::env::temp_dir().join(format!("artwork-strays-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&dir).unwrap();
        let names = (0..5).map(|i| format!("{i:032x}")).collect::<Vec<_>>();
        for name in &names {
            std::fs::write(dir.join(name), b"x").unwrap();
        }
        // Two names per pass: the cursor walks the whole directory, then starts over.
        let mut seen = Vec::new();
        let mut after = None;
        for _ in 0..3 {
            let pass = strays(&dir, Duration::ZERO, 2, after.as_deref()).unwrap();
            assert!(pass.names.len() <= 2);
            seen.extend(pass.names);
            after = pass.next;
        }
        assert_eq!(seen, names);
        assert_eq!(after, None);
        let again = strays(&dir, Duration::ZERO, 2, None).unwrap();
        assert_eq!(again.names, names[..2]);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
