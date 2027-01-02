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
        max_file_bytes: MIN_MAX_FILE_BYTES,
        max_archive_files: 3,
    };
    let rot = RotatingDir::open_existing_private(&dir.0, config)?;
    let pad = "x".repeat(2500);
    for i in 0..6 {
        rot.write_line(DiskTier::Info, &format!("line-{i:02}-{pad}"))?;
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
        Some(format!("line-05-{pad}\n").as_str())
    );
    assert_eq!(
        rot.read(DiskStream::Application, "hrrdarr.0.txt")?
            .as_deref(),
        Some(format!("line-04-{pad}\n").as_str())
    );
    assert_eq!(
        rot.read(DiskStream::Application, "hrrdarr.2.txt")?
            .as_deref(),
        Some(format!("line-02-{pad}\n").as_str())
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
fn rejects_invalid_config_preserves_large_reads_and_scoped_prunes() -> io::Result<()> {
    let dir = TempDir::private()?;
    for bad in [
        RotationConfig {
            max_file_bytes: MIN_MAX_FILE_BYTES,
            max_archive_files: 0,
        },
        RotationConfig {
            max_file_bytes: MIN_MAX_FILE_BYTES,
            max_archive_files: MAX_ARCHIVE_FILES + 1,
        },
        RotationConfig {
            max_file_bytes: MIN_MAX_FILE_BYTES - 1,
            max_archive_files: 1,
        },
        RotationConfig {
            max_file_bytes: MAX_MAX_FILE_BYTES + 1,
            max_archive_files: 1,
        },
    ] {
        assert_eq!(
            RotatingDir::open_existing_private(&dir.0, bad)
                .err()
                .map(|e| e.kind()),
            Some(io::ErrorKind::InvalidInput)
        );
        assert_eq!(
            RotatingDir::open_or_create_under(&dir.0, "sub", bad)
                .err()
                .map(|e| e.kind()),
            Some(io::ErrorKind::InvalidInput)
        );
    }

    // Write a >4 KiB file under a larger limit, reopen with a smaller limit,
    // and confirm the tail is never silently truncated.
    let large = RotatingDir::open_existing_private(
        &dir.0,
        RotationConfig {
            max_file_bytes: 128 * 1024,
            max_archive_files: 2,
        },
    )?;
    let big_body = "p".repeat(1000);
    for i in 0..80 {
        large.write_line(
            DiskTier::Info,
            &format!("2027-01-01T00:00:00.000Z|Info|tv|hrrdarr::test|row-{i:02}-{big_body}"),
        )?;
    }
    large.write_line(
        DiskTier::Info,
        "2027-01-01T00:00:01.000Z|Info|movies|hrrdarr::test|TAIL_MARKER",
    )?;
    drop(large);

    let smaller = RotatingDir::open_existing_private(
        &dir.0,
        RotationConfig {
            max_file_bytes: MIN_MAX_FILE_BYTES,
            max_archive_files: 2,
        },
    )?;
    let full = smaller
        .read(DiskStream::Application, "hrrdarr.txt")?
        .expect("full file");
    assert!(full.contains("row-00-"));
    assert!(full.contains("TAIL_MARKER"));

    // Scoped prune removes TV lines while keeping movie lines intact in 0600 files.
    let keep_movies = |line: &str| !line.contains("|tv|");
    assert_eq!(
        smaller.prune_filtered(DiskStream::Application, Some(&keep_movies))?,
        1
    );
    let remaining = smaller
        .read(DiskStream::Application, "hrrdarr.txt")?
        .expect("movie line survives");
    assert!(!remaining.contains("|tv|"));
    assert!(remaining.contains("TAIL_MARKER"));
    assert_eq!(
        std::fs::symlink_metadata(dir.0.join("hrrdarr.txt"))?.mode() & 0o777,
        0o600
    );
    // Pruning the last remaining scope unlinks the empty file.
    let keep_none = |_: &str| false;
    assert_eq!(
        smaller.prune_filtered(DiskStream::Application, Some(&keep_none))?,
        1
    );
    assert!(smaller.list(DiskStream::Application)?.is_empty());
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
