//! `hrrdarr convert-premerge-pr32`: the explicit offline conversion of pre-merge PR #32 databases (#47)
//! through the real binary. Row-level mapping is covered by the library tests; this pins the
//! operator contract: it converts, never overwrites, never touches the source, and reports.
use hrrdarr::db::{Database, Error, premerge_ledger};
use libsql::{TransactionBehavior, params};
use std::path::PathBuf;
use std::process::Command;

struct Scratch(PathBuf);
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn checksum(sql: &str) -> String {
    ring::digest::digest(&ring::digest::SHA256, sql.as_bytes())
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

#[tokio::test]
async fn operator_converts_once_and_never_overwrites() -> Result<(), Error> {
    let dir = std::env::temp_dir().join(format!("hrrdarr-convert-cli-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir(&dir)?;
    let scratch = Scratch(dir.clone());
    let (source, destination) = (dir.join("old.db"), dir.join("new.db"));
    {
        let raw = libsql::Builder::new_local(&source).build().await?;
        let c = raw.connect()?;
        c.execute_batch("PRAGMA foreign_keys=OFF; CREATE TABLE schema_migrations (version INTEGER PRIMARY KEY, name TEXT NOT NULL, checksum TEXT NOT NULL, sql TEXT NOT NULL, applied_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP);").await?;
        let tx = c
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .await?;
        for (i, (name, sql)) in premerge_ledger().into_iter().enumerate() {
            tx.execute_batch(sql).await?;
            tx.execute(
                "INSERT INTO schema_migrations(version,name,checksum,sql) VALUES(?,?,?,?)",
                params![i as i64 + 1, name, checksum(sql), sql],
            )
            .await?;
        }
        tx.commit().await?;
        c.execute(
            "INSERT INTO quality_profiles(id,media_type,name) VALUES(60,'movies','Kept')",
            (),
        )
        .await?;
    }
    let before = std::fs::read(&source)?;
    let run = |args: &[&PathBuf]| {
        Command::new(env!("CARGO_BIN_EXE_hrrdarr"))
            .arg("convert-premerge-pr32")
            .args(args)
            .output()
    };

    let output = run(&[&source, &destination])?;
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: serde_json::Value = serde_json::from_slice(&output.stdout)?;
    assert_eq!(report["event"], "premerge_pr32_converted");
    assert_eq!(report["report"]["source_version"], 76);
    assert_eq!(
        std::fs::read(&source)?,
        before,
        "the source is never modified"
    );

    let db = Database::open_local(&destination).await?;
    assert!(db.migration_backup().is_none());
    let c = db.connect().await?;
    let name: String = c
        .query("SELECT name FROM quality_profiles WHERE id=60", ())
        .await?
        .next()
        .await?
        .ok_or("profile lost")?
        .get(0)?;
    assert_eq!(name, "Kept");
    drop((c, db));

    let again = run(&[&source, &destination])?;
    assert!(!again.status.success());
    assert!(String::from_utf8_lossy(&again.stderr).contains("never overwrites"));
    let usage = Command::new(env!("CARGO_BIN_EXE_hrrdarr"))
        .arg("convert-premerge-pr32")
        .output()?;
    assert!(!usage.status.success());
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStringExt;
        // Unix path bytes are passed intact to conversion; only JSON display is lossy.
        let raw_source = dir.join(std::ffi::OsString::from_vec(b"old-\xff.db".to_vec()));
        let raw_destination = dir.join(std::ffi::OsString::from_vec(b"new-\xfe.db".to_vec()));
        std::fs::copy(&source, &raw_source)?;
        let output = run(&[&raw_source, &raw_destination])?;
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let report: serde_json::Value = serde_json::from_slice(&output.stdout)?;
        assert_eq!(report["source"], raw_source.to_string_lossy().as_ref());
        assert_eq!(
            report["destination"],
            raw_destination.to_string_lossy().as_ref()
        );
        assert_eq!(std::fs::read(&raw_source)?, before);
        // libSQL requires UTF-8 paths, so inspect a byte-identical copy under an ASCII filename.
        let inspect = dir.join("inspect.db");
        std::fs::copy(&raw_destination, &inspect)?;
        let db = Database::open_local(&inspect).await?;
        let c = db.connect().await?;
        assert_eq!(
            c.query("SELECT name FROM quality_profiles WHERE id=60", ())
                .await?
                .next()
                .await?
                .ok_or("profile lost at non-UTF-8 destination")?
                .get::<String>(0)?,
            "Kept"
        );
        drop((c, db));
        non_utf8_directories(&dir, &source, &before).await?;
    }
    drop(scratch);
    Ok(())
}

/// Copy `path` to an ASCII name and open it with the normal runner; libSQL itself cannot open the
/// byte-named original, so the copy is compared byte for byte before it is trusted.
#[cfg(unix)]
async fn kept_profile(path: &std::path::Path, inspect: &std::path::Path) -> Result<String, Error> {
    std::fs::copy(path, inspect)?;
    assert_eq!(std::fs::read(path)?, std::fs::read(inspect)?);
    let db = Database::open_local(inspect).await?;
    assert!(db.migration_backup().is_none(), "already canonical");
    let c = db.connect().await?;
    Ok(c.query("SELECT name FROM quality_profiles WHERE id=60", ())
        .await?
        .next()
        .await?
        .ok_or("profile lost at non-UTF-8 destination")?
        .get::<String>(0)?)
}

/// Non-UTF-8 bytes in both parent directories and both basenames (#66). Linux converts through a
/// procfs descriptor alias for the private work directory; other Unix platforms refuse clearly.
/// Either way the source is untouched, an existing destination is never replaced and no private
/// work directory survives.
#[cfg(unix)]
async fn non_utf8_directories(
    dir: &std::path::Path,
    template: &std::path::Path,
    before: &[u8],
) -> Result<(), Error> {
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;
    let raw = |bytes: &[u8]| OsString::from_vec(bytes.to_vec());
    let source_parent = dir.join(raw(b"source-\xfd"));
    let destination_parent = dir.join(raw(b"directory-\xff"));
    std::fs::create_dir(&source_parent)?;
    std::fs::create_dir(&destination_parent)?;
    let source = source_parent.join(raw(b"old-\xfc.db"));
    let destination = destination_parent.join(raw(b"new-\xfe.db"));
    std::fs::copy(template, &source)?;
    let entries = |path: &std::path::Path| -> std::io::Result<Vec<OsString>> {
        let mut names = std::fs::read_dir(path)?
            .map(|e| e.map(|e| e.file_name()))
            .collect::<std::io::Result<Vec<_>>>()?;
        names.sort();
        Ok(names)
    };
    let run = |from: &std::path::Path, to: &std::path::Path| {
        Command::new(env!("CARGO_BIN_EXE_hrrdarr"))
            .arg("convert-premerge-pr32")
            .arg(from)
            .arg(to)
            .output()
    };

    let output = run(&source, &destination)?;
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(!stderr.contains("panicked"), "{stderr}");
    assert_eq!(
        std::fs::read(&source)?,
        before,
        "the source is never modified"
    );
    assert_eq!(entries(&source_parent)?, [raw(b"old-\xfc.db")]);
    if cfg!(any(target_os = "linux", target_os = "android")) {
        assert!(output.status.success(), "{stderr}");
        let report: serde_json::Value = serde_json::from_slice(&output.stdout)?;
        assert_eq!(report["event"], "premerge_pr32_converted");
        assert_eq!(report["source"], source.to_string_lossy().as_ref());
        assert_eq!(
            report["destination"],
            destination.to_string_lossy().as_ref()
        );
        assert_eq!(report["report"]["source_version"], 76);
        assert_eq!(
            entries(&destination_parent)?,
            [raw(b"new-\xfe.db")],
            "only the published database remains; no work directory or WAL"
        );
        assert_eq!(
            kept_profile(&destination, &dir.join("inspect-raw.db")).await?,
            "Kept"
        );
        let published = std::fs::read(&destination)?;

        // A second run fails before creating a work directory and keeps the destination.
        let again = run(&source, &destination)?;
        assert!(!again.status.success());
        assert!(String::from_utf8_lossy(&again.stderr).contains("never overwrites"));
        assert_eq!(std::fs::read(&destination)?, published);

        // A failure after the work directory exists (an unsupported source ledger is only detected
        // inside it) publishes nothing and removes the private directory from the byte-named parent.
        let unsupported = source_parent.join(raw(b"empty-\xfb.db"));
        std::fs::write(&unsupported, b"")?; // a valid, empty SQLite database with no ledger
        let unsupported_before = std::fs::read(&unsupported)?;
        let refused_at = destination_parent.join(raw(b"refused-\xfa.db"));
        let refused = run(&unsupported, &refused_at)?;
        let error = String::from_utf8_lossy(&refused.stderr);
        assert!(!refused.status.success());
        assert!(error.contains("premerge_pr32_conversion_failed"), "{error}");
        assert!(!error.contains("panicked"), "{error}");
        assert_eq!(std::fs::read(&unsupported)?, unsupported_before);
        assert_eq!(entries(&destination_parent)?, [raw(b"new-\xfe.db")]);
        assert_eq!(std::fs::read(&destination)?, published);
    } else {
        // No supported descriptor path alias: refuse, name the cause, publish nothing.
        assert!(!output.status.success());
        assert!(
            stderr.contains("premerge_pr32_conversion_failed"),
            "{stderr}"
        );
        assert!(stderr.contains("not UTF-8"), "{stderr}");
        assert!(
            stderr.contains("choose a UTF-8 destination directory"),
            "{stderr}"
        );
        assert!(entries(&destination_parent)?.is_empty());
    }
    Ok(())
}

#[cfg(unix)]
#[test]
fn other_maintenance_commands_reject_non_unicode_without_panicking() {
    use std::os::unix::ffi::OsStringExt;
    for command in ["recover-collection-policy", "convert-draft-database"] {
        let output = Command::new(env!("CARGO_BIN_EXE_hrrdarr"))
            .arg(command)
            .arg(std::ffi::OsString::from_vec(vec![0xff]))
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1));
        assert!(output.stdout.is_empty());
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(
            error.contains("maintenance command arguments must be UTF-8"),
            "{error}"
        );
        assert!(!error.contains("panicked"), "{error}");
    }
}
