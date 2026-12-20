//! Pre-update recovery for the local launcher. A drained server validates its
//! own schema. The bootstrap process may be older, so it verifies the sealed
//! bytes without opening or migrating either database.
use super::{BackupLimits, DATABASE_NAME, aliases::FolderAliases, lock_for_reset};
use crate::db::{self, Database, ExclusiveFileLock, SnapshotOpen};
use std::{
    fs::{self, File, Metadata, OpenOptions},
    io::{self, Read, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    time::Instant,
};
use uuid::Uuid;

const PROOF: &str = "snapshot.sha256";
const REPLACEMENT: &str = "replacement.partial";
const SIDECARS: [&str; 3] = ["-wal", "-shm", "-journal"];

fn unsafe_path() -> io::Error {
    io::Error::other("unsafe update database or recovery path")
}

fn owned(meta: &Metadata) -> bool {
    meta.uid() == rustix::process::geteuid().as_raw()
}

fn regular(meta: &Metadata) -> bool {
    meta.is_file() && meta.nlink() == 1 && owned(meta)
}

fn open_owned(path: &Path) -> io::Result<File> {
    use rustix::fs::OFlags;
    let file = OpenOptions::new()
        .read(true)
        .custom_flags((OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::NOCTTY).bits() as i32)
        .open(path)?;
    if !regular(&file.metadata()?) {
        return Err(unsafe_path());
    }
    Ok(file)
}

fn open(path: &Path) -> io::Result<File> {
    let file = open_owned(path)?;
    if file.metadata()?.mode() & 0o077 != 0 {
        return Err(unsafe_path());
    }
    Ok(file)
}

fn create(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
}

fn locked(database: &Path) -> io::Result<(File, ExclusiveFileLock)> {
    crate::import::validate_path(database.to_str().ok_or_else(unsafe_path)?)
        .map_err(|_| unsafe_path())?;
    let parent = crate::import::directory_io(database.parent().ok_or_else(unsafe_path)?)?;
    let meta = parent.metadata()?;
    if !owned(&meta) || meta.mode() & 0o022 != 0 {
        return Err(unsafe_path());
    }
    let lock = lock_for_reset(database)?;
    if !regular(&lock.file().metadata()?) {
        return Err(unsafe_path());
    }
    Ok((parent, lock))
}

async fn locked_live(db: &Database) -> io::Result<(PathBuf, File, ExclusiveFileLock)> {
    if !db.permits_private_snapshots() {
        return Err(unsafe_path());
    }
    let database = std::path::absolute(db.local_path().ok_or_else(unsafe_path)?)?;
    tokio::task::spawn_blocking(move || {
        let (parent, guard) = locked(&database)?;
        // The application already holds the exclusive lock. An unlocked leaf
        // means the path has changed since startup. Check before connecting.
        if !matches!(
            open(&database)?.try_lock(),
            Err(fs::TryLockError::WouldBlock)
        ) {
            return Err(unsafe_path());
        }
        Ok((database, parent, guard))
    })
    .await
    .map_err(io::Error::other)?
}

fn stage(database: &Path, id: Uuid) -> io::Result<PathBuf> {
    let name = database
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(unsafe_path)?;
    Ok(database.with_file_name(format!(".{name}.upgrade-{id}")))
}

fn private_dir(path: &Path) -> io::Result<File> {
    let dir = crate::import::directory_io(path)?;
    let meta = dir.metadata()?;
    if !owned(&meta) || meta.mode() & 0o077 != 0 {
        return Err(unsafe_path());
    }
    Ok(dir)
}

// A custom destination may be outside the launcher's data boundary. Keep
// recovery local in that case. Never follow a symlink at the default folder.
async fn publication(db: &Path, c: &libsql::Connection) -> io::Result<Option<String>> {
    let settings = super::read_settings(c).await.map_err(|_| unsafe_path())?;
    if settings.folder.is_none() {
        match fs::symlink_metadata(super::resolve_folder(db, None)?) {
            Ok(meta) if meta.is_dir() && owned(&meta) && meta.mode() & 0o022 == 0 => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            _ => return Err(unsafe_path()),
        }
    }
    Ok(settings.folder)
}

/// Check before staging the release and again after draining work. Include
/// configured backup paths even when the updater leaves publication to the operator.
pub async fn check_separation(db: &Database, app: &Path) -> io::Result<()> {
    let (database, _dir, _guard) = locked_live(db).await?;
    let c = db.connect().await.map_err(io::Error::other)?;
    let configured = publication(&database, &c).await?;
    let deadline = Instant::now() + std::time::Duration::from_secs(super::REQUEST_SECONDS);
    let check = super::aliases_media(&c, FolderAliases::new(app.to_owned()), deadline)
        .await
        .map_err(|_| unsafe_path())?;
    if let Some(folder) = configured {
        super::resolve_aliases(check, super::AliasPass::Compare(vec![folder]), deadline)
            .await
            .map_err(|_| unsafe_path())?;
    }
    Ok(())
}

// The snapshot and proof are in a new owner-only directory. Bind the recorded
// digest to the journal id and absolute destination, so copies cannot be mixed.
fn proof(file: &mut File, database: &Path, id: Uuid) -> io::Result<String> {
    let size = file.metadata()?.len();
    if size == 0 || size > BackupLimits::startup().max_database_bytes {
        return Err(io::Error::other("invalid update snapshot size"));
    }
    let digest =
        crate::import::hash_file(file).map_err(|_| io::Error::other("snapshot hash failed"))?;
    let target = db::sha256_hex(database.as_os_str().as_encoded_bytes());
    Ok(format!("{id} {target} {size} {digest}\n"))
}

/// Caller has stopped claims and drained outstanding activity. The live
/// Database owns its inode for the whole preparation, including publication.
pub async fn prepare(db: &Database, id: Uuid) -> io::Result<()> {
    let (database, parent, guard) = locked_live(db).await?;
    let c = db.connect().await.map_err(io::Error::other)?;
    let interrupt = c.clone();
    let limits = BackupLimits::startup();
    let work = tokio::task::spawn_blocking(move || {
        let dir = stage(&database, id)?;
        let snapshot = dir.join(DATABASE_NAME);
        let publish = tokio::runtime::Handle::current().block_on(async {
            let publish = publication(&database, &c).await?.is_none();
            let size = c
                .query(
                    "SELECT page_count * page_size FROM pragma_page_count(), pragma_page_size()",
                    (),
                )
                .await
                .map_err(io::Error::other)?
                .next()
                .await
                .map_err(io::Error::other)?
                .ok_or_else(unsafe_path)?
                .get::<i64>(0)
                .map_err(io::Error::other)?;
            if size <= 0 || size as u64 > limits.max_database_bytes {
                return Err(io::Error::other("database exceeds update backup limit"));
            }
            fs::DirBuilder::new().mode(0o700).create(&dir)?;
            db::vacuum_into(&c, &snapshot)
                .await
                .map_err(io::Error::other)?;
            db::inspect_snapshot(&snapshot, SnapshotOpen::SelfContained)
                .await
                .map_err(io::Error::other)?;
            Ok::<_, io::Error>(publish)
        })?;
        let mut copy = open_owned(&snapshot)?;
        copy.set_permissions(fs::Permissions::from_mode(0o600))?;
        copy.sync_all()?;
        let digest = proof(&mut copy, &database, id)?;
        let mut marker = create(&dir.join(PROOF))?;
        marker.write_all(digest.as_bytes())?;
        marker.sync_all()?;
        private_dir(&dir)?.sync_all()?;
        parent.sync_all()?;
        Ok::<_, io::Error>((guard, dir, publish))
    });
    let (_guard, dir, publish) = tokio::time::timeout(limits.budget, work)
        .await
        .map_err(|_| {
            let _ = interrupt.interrupt();
            io::Error::from(io::ErrorKind::TimedOut)
        })?
        .map_err(io::Error::other)??;
    if publish {
        super::publish_update(db, &dir)
            .await
            .map_err(io::Error::other)?;
    }
    Ok(())
}

fn removable(path: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(meta) if regular(&meta) => Ok(true),
        Ok(_) => Err(unsafe_path()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

/// Run only after the trial has exited. Rebuild the candidate on each retry,
/// including after an interrupted rename. The validated snapshot stays intact.
pub fn rollback(database: &Path, id: Uuid) -> io::Result<()> {
    let database = std::path::absolute(database)?;
    let (parent, _restore) = locked(&database)?;
    let live = ExclusiveFileLock::try_acquire(open(&database)?).map_err(io::Error::other)?;
    let dir = stage(&database, id)?;
    let staging = private_dir(&dir)?;
    let mut recorded = Vec::new();
    open(&dir.join(PROOF))?
        .take(256)
        .read_to_end(&mut recorded)?;
    let source = open(&dir.join(DATABASE_NAME))?;
    let limit = BackupLimits::startup().max_database_bytes;
    if source.metadata()?.len() > limit {
        return Err(io::Error::other("oversize rollback snapshot"));
    }
    let partial = dir.join(REPLACEMENT);
    if removable(&partial)? {
        fs::remove_file(&partial)?;
    }
    let mut output = create(&partial)?;
    io::copy(&mut source.take(limit + 1), &mut output)?;
    output.sync_all()?;
    if proof(&mut output, &database, id)?.as_bytes() != recorded {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "rollback snapshot mismatch",
        ));
    }
    // Hold both inode locks across the atomic replacement. Validate *all*
    // companion paths before retiring any, then persist their removal first.
    let replacement = ExclusiveFileLock::try_acquire(output).map_err(io::Error::other)?;
    for (path, held) in [(&database, &live), (&partial, &replacement)] {
        let current = fs::symlink_metadata(path)?;
        let locked = held.file().metadata()?;
        if !regular(&current) || (current.dev(), current.ino()) != (locked.dev(), locked.ino()) {
            return Err(unsafe_path());
        }
    }
    let mut sidecars = Vec::new();
    for suffix in SIDECARS {
        let mut path = database.as_os_str().to_owned();
        path.push(suffix);
        let path = PathBuf::from(path);
        if removable(&path)? {
            sidecars.push(path);
        }
    }
    for path in sidecars {
        fs::remove_file(path)?;
    }
    parent.sync_all()?;
    fs::rename(&partial, &database)?;
    parent.sync_all()?;
    staging.sync_all()
}

/// The launcher's durable journal decides when no rollback can be needed.
/// Never traverse a directory or touch a published archive during cleanup.
pub fn discard(database: &Path, id: Uuid) -> io::Result<()> {
    let database = std::path::absolute(database)?;
    let (parent, _restore) = locked(&database)?;
    let dir = stage(&database, id)?;
    let staging = match private_dir(&dir) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    for name in [
        PROOF,
        REPLACEMENT,
        DATABASE_NAME,
        "database.db-wal",
        "database.db-shm",
        "database.db-journal",
    ] {
        let path = dir.join(name);
        if removable(&path)? {
            fs::remove_file(path)?;
        }
    }
    staging.sync_all()?;
    fs::remove_dir(dir)?;
    parent.sync_all()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    struct Scratch(PathBuf);
    impl Scratch {
        fn new() -> Self {
            let root = std::env::temp_dir().join(format!("hrrdarr-upgrade-{}", Uuid::new_v4()));
            fs::DirBuilder::new().mode(0o700).create(&root).unwrap();
            Self(root)
        }
    }
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[tokio::test]
    async fn rollback_restores_both_domains_and_remains_restartable() -> Result<(), db::Error> {
        let scratch = Scratch::new();
        let path = scratch.0.join("library.db");
        let id = Uuid::new_v4();
        let dir = stage(&path, id)?;
        {
            let db = Database::open_local(&path).await?;
            let c = db.connect().await?;
            c.execute_batch(
                "INSERT INTO series(id,title,path) VALUES(1,'Series','/fictional/tv');
                 INSERT INTO movie_metadata(id,title,year) VALUES(1,'Film',2020);
                 INSERT INTO movies(id,metadata_id,path) VALUES(1,1,'/fictional/movie');",
            )
            .await?;
            prepare(&db, id).await?;
            assert!(
                prepare(&db, id).await.is_err(),
                "do not clobber an existing rollback"
            );
            assert!(
                rollback(&path, id).is_err(),
                "live ownership must exclude a rollback"
            );
            c.execute_batch(
                "UPDATE series SET title='Trial'; UPDATE movie_metadata SET title='Trial';",
            )
            .await?;
        }
        let archived = scratch.0.join("Backups/update");
        let archive = fs::read_dir(archived)?.next().unwrap()?.path();
        assert!(archive.is_file());
        assert!(open(&dir.join(PROOF)).is_ok());
        assert!(open(&dir.join(DATABASE_NAME)).is_ok());
        let guard = lock_for_reset(&path)?;
        assert!(rollback(&path, id).is_err());
        drop(guard);
        fs::write(dir.join(REPLACEMENT), b"interrupted copy")?;
        for suffix in SIDECARS {
            fs::write(
                scratch.0.join(format!("library.db{suffix}")),
                b"trial journal",
            )?;
        }
        rollback(&path, id)?;
        for suffix in SIDECARS {
            assert!(!scratch.0.join(format!("library.db{suffix}")).try_exists()?);
        }
        rollback(&path, id)?;
        let db = Database::open_local(&path).await?;
        let row=db.connect().await?.query("SELECT s.title,m.title FROM series s JOIN movie_metadata m ON m.id=s.id WHERE s.id=1",()).await?.next().await?.unwrap();
        assert_eq!(
            (row.get::<String>(0)?, row.get::<String>(1)?),
            ("Series".into(), "Film".into())
        );
        discard(&path, id)?;
        discard(&path, id)?;
        assert!(!dir.try_exists()?);
        assert!(archive.is_file());
        Ok(())
    }

    #[tokio::test]
    async fn corrupt_snapshot_or_unsafe_sidecar_leaves_trial_untouched() -> Result<(), db::Error> {
        let scratch = Scratch::new();
        let path = scratch.0.join("library.db");
        let custom = scratch.0.join("external");
        let id = Uuid::new_v4();
        {
            let db = Database::open_local(&path).await?;
            db.connect()
                .await?
                .execute(
                    "UPDATE backup_settings SET folder=? WHERE id=1",
                    [custom.to_str().unwrap()],
                )
                .await?;
            prepare(&db, id).await?;
        }
        assert!(!custom.try_exists()?);
        let wal = scratch.0.join("library.db-wal");
        let shm = scratch.0.join("library.db-shm");
        fs::write(&path, b"trial bytes")?;
        fs::write(&wal, b"must survive")?;
        symlink(&path, &shm)?;
        assert!(rollback(&path, id).is_err());
        assert_eq!(fs::read(&wal)?, b"must survive");
        fs::remove_file(shm)?;
        let copy = stage(&path, id)?.join(DATABASE_NAME);
        OpenOptions::new()
            .write(true)
            .open(&copy)?
            .write_all(b"damaged header")?;
        assert_eq!(
            rollback(&path, id).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        assert_eq!(fs::read(&path)?, b"trial bytes");
        assert_eq!(fs::read(&wal)?, b"must survive");
        Ok(())
    }

    #[tokio::test]
    async fn invalid_foreign_keys_never_publish_a_recovery_proof_or_archive()
    -> Result<(), db::Error> {
        let scratch = Scratch::new();
        let path = scratch.0.join("library.db");
        let db = Database::open_local(&path).await?;
        db.connect()
            .await?
            .execute_batch(
                "PRAGMA foreign_keys=OFF;
             INSERT INTO episodes(id,series_id,season,number,title) VALUES(99,999,1,1,'orphan');",
            )
            .await?;
        let id = Uuid::new_v4();
        assert!(prepare(&db, id).await.is_err());
        assert!(!stage(&path, id)?.join(PROOF).try_exists()?);
        assert!(!scratch.0.join("Backups/update").try_exists()?);
        discard(&path, id)?;
        Ok(())
    }

    #[tokio::test]
    async fn update_refuses_pending_restore_and_aliased_media() -> Result<(), db::Error> {
        let scratch = Scratch::new();
        let app = scratch.0.join("app");
        let alias = scratch.0.join("media");
        let path = scratch.0.join("library.db");
        let pending = scratch.0.join(".library.db.restore-pending");
        fs::create_dir(&app)?;
        let db = Database::open_local(&path).await?;
        check_separation(&db, &app).await?;
        fs::create_dir(&pending)?;
        assert!(check_separation(&db, &app).await.is_err());
        assert!(prepare(&db, Uuid::new_v4()).await.is_err());
        fs::remove_dir(&pending)?;
        let folder = scratch.0.join("Backups");
        symlink(&app, &folder)?;
        assert!(check_separation(&db, &app).await.is_err());
        fs::remove_file(folder)?;
        symlink(&app, &alias)?;
        let c = db.connect().await?;
        c.execute(
            "UPDATE recycle_bin_settings SET path=? WHERE media_type='movies'",
            [alias.to_str().unwrap()],
        )
        .await?;
        assert!(check_separation(&db, &app).await.is_err());
        c.execute(
            "UPDATE recycle_bin_settings SET path=NULL WHERE media_type='movies'",
            (),
        )
        .await?;
        check_separation(&db, &app).await?;
        c.execute(
            "INSERT INTO series(id,title,path) VALUES(1,'Series',?)",
            [alias.join("future").to_str().unwrap()],
        )
        .await?;
        assert!(check_separation(&db, &app).await.is_err());
        Ok(())
    }
}
