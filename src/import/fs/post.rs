//! Post-import POSIX permissions (chmod/chown) and file-date (mtime) rewriting.
//! Every filesystem operation opens descriptors without following symlinks and logs
//! unprivileged chown/permission warnings without failing an already-committed import.
use chrono::{DateTime, Local, NaiveDate, TimeZone};
use rustix::fs::{self, Gid, Mode as Permissions, OFlags, Timespec, Timestamps, UTIME_OMIT};
use std::{
    fs::File,
    io::Read,
    path::{Path, PathBuf},
};

const MAX_ETC_GROUP_BYTES: u64 = 1024 * 1024;

/// Resolves a POSIX group name or numeric GID string to a numeric GID.
pub(crate) fn resolve_gid(group: &str) -> Option<u32> {
    if group.bytes().all(|b| b.is_ascii_digit()) {
        return group.parse::<u32>().ok();
    }
    let file = File::open("/etc/group").ok()?;
    let mut contents = String::new();
    file.take(MAX_ETC_GROUP_BYTES)
        .read_to_string(&mut contents)
        .ok()?;
    resolve_gid_from(group, &contents)
}

fn resolve_gid_from(group: &str, etc_group: &str) -> Option<u32> {
    for line in etc_group.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut fields = line.split(':');
        let name = fields.next()?;
        let _passwd = fields.next()?;
        let gid = fields.next()?;
        if name == group {
            return gid.parse::<u32>().ok();
        }
    }
    None
}

/// Converts a numeric POSIX GID into `rustix::fs::Gid`, rejecting the `-1` sentinel (`u32::MAX`).
fn raw_gid(raw: u32) -> Option<Gid> {
    if raw == u32::MAX {
        return None;
    }
    // SAFETY: POSIX `fchown` treats `(gid_t)-1` (`u32::MAX`) as "do not change group";
    // we rejected `u32::MAX` above so every remaining `u32` is a valid raw group ID.
    Some(unsafe { Gid::from_raw(raw) })
}

/// Applies POSIX mode and optional group ownership to an imported media file and its
/// parent directories up to (and including) `root`. Failures (such as unprivileged `chown`)
/// are reported cleanly via structured log events and never fail a committed import.
pub(crate) fn apply_permissions(
    root: &str,
    destination: &str,
    chmod_folder: &str,
    chown_group: Option<&str>,
    operation: &str,
) {
    let Some((folder_mode, file_mode)) = crate::import_policy::parse_chmod_modes(chmod_folder)
    else {
        return;
    };
    let gid = match chown_group {
        Some(group) => {
            let resolved = resolve_gid(group);
            if resolved.is_none() {
                eprintln!(
                    "{}",
                    serde_json::json!({
                        "level": "WARN",
                        "component": "import_permissions",
                        "event": "chown_group_not_found",
                        "operation_id": operation,
                        "group": group
                    })
                );
            }
            resolved.and_then(raw_gid)
        }
        None => None,
    };
    if let Ok((parent, leaf)) = super::parts(destination)
        && let Ok(dir) = super::directory(parent)
        && let Ok(file) = super::child(&dir, leaf, OFlags::RDONLY)
    {
        if let Err(err) = fs::fchmod(&file, Permissions::from_bits_truncate(file_mode)) {
            eprintln!(
                "{}",
                serde_json::json!({
                    "level": "WARN",
                    "component": "import_permissions",
                    "event": "chmod_failed",
                    "role": "file",
                    "operation_id": operation,
                    "errno": err.raw_os_error()
                })
            );
        }
        if let Some(gid) = gid
            && let Err(err) = fs::fchown(&file, None, Some(gid))
        {
            eprintln!(
                "{}",
                serde_json::json!({
                    "level": "WARN",
                    "component": "import_permissions",
                    "event": "chown_failed",
                    "role": "file",
                    "operation_id": operation,
                    "errno": err.raw_os_error()
                })
            );
        }
    }
    apply_dir_chain(destination, root, folder_mode, gid, operation, true);
}

/// Applies POSIX file mode and optional group ownership to an already-open directory's leaf file.
pub(crate) fn apply_file_permissions(
    dir: &File,
    leaf: &str,
    chmod_folder: &str,
    chown_group: Option<&str>,
    operation: &str,
) {
    let Some((_, file_mode)) = crate::import_policy::parse_chmod_modes(chmod_folder) else {
        return;
    };
    let gid = chown_group.and_then(resolve_gid).and_then(raw_gid);
    if let Ok(file) = super::child(dir, leaf, OFlags::RDONLY) {
        if let Err(err) = fs::fchmod(&file, Permissions::from_bits_truncate(file_mode)) {
            eprintln!(
                "{}",
                serde_json::json!({
                    "level": "WARN",
                    "component": "import_permissions",
                    "event": "chmod_failed",
                    "role": "extra_file",
                    "operation_id": operation,
                    "errno": err.raw_os_error()
                })
            );
        }
        if let Some(gid) = gid
            && let Err(err) = fs::fchown(&file, None, Some(gid))
        {
            eprintln!(
                "{}",
                serde_json::json!({
                    "level": "WARN",
                    "component": "import_permissions",
                    "event": "chown_failed",
                    "role": "extra_file",
                    "operation_id": operation,
                    "errno": err.raw_os_error()
                })
            );
        }
    }
}

/// Applies folder permissions to directories strictly below `root_boundary` up to `target_dir`.
pub(crate) fn apply_created_folder_permissions(
    root_boundary: &str,
    target_dir: &str,
    chmod_folder: &str,
    chown_group: Option<&str>,
) {
    let Some((folder_mode, _)) = crate::import_policy::parse_chmod_modes(chmod_folder) else {
        return;
    };
    let gid = chown_group.and_then(resolve_gid).and_then(raw_gid);
    let mut dirs = Vec::new();
    let boundary = Path::new(root_boundary);
    let mut cursor = PathBuf::from(target_dir);
    while cursor != boundary && cursor.starts_with(boundary) {
        dirs.push(cursor.clone());
        if !cursor.pop() {
            break;
        }
    }
    for dir_path in dirs {
        if let Ok(dir) = super::directory(&dir_path) {
            let _ = fs::fchmod(&dir, Permissions::from_bits_truncate(folder_mode));
            if let Some(gid) = gid {
                let _ = fs::fchown(&dir, None, Some(gid));
            }
        }
    }
}

fn apply_dir_chain(
    destination: &str,
    root: &str,
    folder_mode: u32,
    gid: Option<Gid>,
    operation: &str,
    include_root: bool,
) {
    let root_path = Path::new(root);
    let mut cursor = match Path::new(destination).parent() {
        Some(p) => p.to_path_buf(),
        None => return,
    };
    let mut visited = 0usize;
    while cursor.starts_with(root_path) && visited < 64 {
        visited += 1;
        if !include_root && cursor == root_path {
            break;
        }
        if let Ok(dir) = super::directory(&cursor) {
            if let Err(err) = fs::fchmod(&dir, Permissions::from_bits_truncate(folder_mode)) {
                eprintln!(
                    "{}",
                    serde_json::json!({
                        "level": "WARN",
                        "component": "import_permissions",
                        "event": "chmod_failed",
                        "role": "directory",
                        "operation_id": operation,
                        "errno": err.raw_os_error()
                    })
                );
            }
            if let Some(gid) = gid
                && let Err(err) = fs::fchown(&dir, None, Some(gid))
            {
                eprintln!(
                    "{}",
                    serde_json::json!({
                        "level": "WARN",
                        "component": "import_permissions",
                        "event": "chown_failed",
                        "role": "directory",
                        "operation_id": operation,
                        "errno": err.raw_os_error()
                    })
                );
            }
        }
        if cursor == root_path || !cursor.pop() {
            break;
        }
    }
}

/// Parses an ISO-8601 date (`YYYY-MM-DD`) or RFC3339 timestamp into Unix seconds.
/// Returns `None` for invalid or pre-epoch dates.
pub(crate) fn parse_file_date_timestamp(raw: &str, local: bool) -> Option<i64> {
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    let ts = if let Ok(dt) = DateTime::parse_from_rfc3339(raw) {
        dt.timestamp()
    } else if raw.len() >= 10 {
        let date = NaiveDate::parse_from_str(&raw[..10], "%Y-%m-%d").ok()?;
        let ndt = date.and_hms_opt(0, 0, 0)?;
        if local {
            Local
                .from_local_datetime(&ndt)
                .earliest()
                .map(|dt| dt.timestamp())
                .unwrap_or_else(|| ndt.and_utc().timestamp())
        } else {
            ndt.and_utc().timestamp()
        }
    } else {
        return None;
    };
    (ts >= 0).then_some(ts)
}

/// Rewrites the modification time (`mtime`) of an imported regular file without following symlinks.
pub(crate) fn apply_file_date(destination: &str, unix_secs: i64, operation: &str) {
    let Ok((parent, leaf)) = super::parts(destination) else {
        return;
    };
    let Ok(dir) = super::directory(parent) else {
        return;
    };
    let Ok(file) = super::child(&dir, leaf, OFlags::RDONLY) else {
        return;
    };
    let timestamps = Timestamps {
        last_access: Timespec {
            tv_sec: 0,
            tv_nsec: UTIME_OMIT,
        },
        last_modification: Timespec {
            tv_sec: unix_secs,
            tv_nsec: 0,
        },
    };
    if let Err(err) = fs::futimens(&file, &timestamps) {
        eprintln!(
            "{}",
            serde_json::json!({
                "level": "WARN",
                "component": "import_file_date",
                "event": "futimens_failed",
                "operation_id": operation,
                "errno": err.raw_os_error()
            })
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::MetadataExt;

    #[test]
    fn group_resolution_parses_numeric_and_etc_group_lines() {
        let sample = "# comment\nroot:x:0:\nmedia:x:1050:user1,user2\nbadline\n";
        assert_eq!(resolve_gid_from("root", sample), Some(0));
        assert_eq!(resolve_gid_from("media", sample), Some(1050));
        assert_eq!(resolve_gid_from("missing", sample), None);
        assert_eq!(resolve_gid("1234"), Some(1234));
    }

    #[test]
    fn file_date_parsing_handles_utc_rfc3339_and_plain_dates() {
        assert_eq!(
            parse_file_date_timestamp("2024-05-14T20:30:00Z", false),
            Some(1715718600)
        );
        assert_eq!(
            parse_file_date_timestamp("2024-05-14", false),
            Some(1715644800)
        );
        assert!(parse_file_date_timestamp("2024-05-14", true).is_some());
        assert_eq!(parse_file_date_timestamp("", false), None);
        assert_eq!(parse_file_date_timestamp("not-a-date", false), None);
        assert_eq!(parse_file_date_timestamp("1960-01-01", false), None);
    }

    #[test]
    fn permissions_and_mtime_apply_to_real_files_and_ignore_unprivileged_chown() {
        let root = std::env::temp_dir().join(format!("hrrdarr-post-{}", uuid::Uuid::new_v4()));
        let sub = root.join("Season 01");
        std::fs::create_dir_all(&sub).unwrap();
        let file = sub.join("ep.mkv");
        std::fs::write(&file, b"video").unwrap();
        apply_permissions(
            root.to_str().unwrap(),
            file.to_str().unwrap(),
            "0750",
            Some("nonexistent_hrrdarr_group_xyz"),
            "test-op",
        );
        assert_eq!(std::fs::metadata(&file).unwrap().mode() & 0o777, 0o640);
        assert_eq!(std::fs::metadata(&sub).unwrap().mode() & 0o777, 0o750);
        assert_eq!(std::fs::metadata(&root).unwrap().mode() & 0o777, 0o750);

        apply_file_date(file.to_str().unwrap(), 1715644800, "test-op");
        assert_eq!(std::fs::metadata(&file).unwrap().mtime(), 1715644800);
        let _ = std::fs::remove_dir_all(&root);
    }
}
