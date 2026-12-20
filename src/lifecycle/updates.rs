//! The original launcher never moves. A single durable decision selects the
//! worker and its sibling web directory. Only a trial can modify the live DB
//! before that decision, while its rollback snapshot is still protected.
use crate::{
    backup::upgrade,
    db::Database,
    diagnostics::{
        VERSION,
        releases::{Package, Source, numeric},
    },
};
use rustix::fs::{Access, AtFlags, accessat};
use serde::{Deserialize, Serialize};
use std::{
    env,
    fs::{self, File},
    io::{self, Read, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    sync::Arc,
};
use uuid::Uuid;

const UPDATES: &str = ".hrrdarr-updates";
const JOURNAL: &str = "state.json";
const MAX_HISTORY: usize = 32;
const MAX_STATE_BYTES: u64 = 64 * 1024;
const BAD_TARGET: &str = "Installation requires separate, writable application and data directories owned by the service.";

#[derive(Clone, Serialize, ts_rs::TS)]
#[serde(rename_all = "snake_case")]
enum InstallationState {
    Pending,
    Failed,
    Restored,
    Installed,
}

#[derive(Clone, Serialize, ts_rs::TS)]
pub struct ReleaseInstallation {
    version: String,
    previous_version: String,
    at: i64,
    state: InstallationState,
    message: &'static str,
}

#[derive(Clone, Copy, Serialize, Deserialize, PartialEq, Debug)]
#[serde(rename_all = "snake_case")]
enum Phase {
    Preparing,
    Trial,
    Rejected,
    BackupFailed,
    Interrupted,
    Restored,
    Installed,
}

#[derive(Serialize, Deserialize)]
struct Attempt {
    id: Uuid,
    version: String,
    previous_version: String,
    at: i64,
    phase: Phase,
}

impl Attempt {
    fn view(&self) -> ReleaseInstallation {
        use InstallationState as State;
        let (state, message) = match self.phase {
            Phase::Preparing => (
                State::Pending,
                "Draining work, staging the signed release and validating the backup.",
            ),
            Phase::Trial => (
                State::Pending,
                "Checking the database, API and browser bundle with workers paused.",
            ),
            Phase::Rejected => (
                State::Failed,
                "Release or installation target changed, or staging failed. Check the signed files and permissions.",
            ),
            Phase::BackupFailed => (
                State::Failed,
                "Could not validate the rollback backup. Check free space and pending restores.",
            ),
            Phase::Interrupted => (
                State::Failed,
                "Installation stopped before trial startup. The current version is unchanged.",
            ),
            Phase::Restored => (
                State::Restored,
                "Trial startup failed or was interrupted. Restored the previous application, browser bundle and database.",
            ),
            Phase::Installed => (
                State::Installed,
                "Startup checks passed. The release is active.",
            ),
        };
        ReleaseInstallation {
            version: self.version.clone(),
            previous_version: self.previous_version.clone(),
            at: self.at,
            state,
            message,
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Journal {
    database: PathBuf,
    active: Option<(Uuid, String)>,
    attempts: Vec<Attempt>,
}

#[derive(Clone)]
pub(crate) struct Launcher {
    pub(super) app: PathBuf,
    database: PathBuf,
}

fn invalid() -> io::Error {
    io::ErrorKind::InvalidData.into()
}

fn directory(path: &Path) -> io::Result<File> {
    let dir = crate::import::filesystem_directory(path)?;
    let m = dir.metadata()?;
    if m.uid() != rustix::process::geteuid().as_raw() || m.mode() & 0o722 != 0o700 {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    accessat(
        &dir,
        ".",
        Access::WRITE_OK | Access::EXEC_OK,
        AtFlags::EACCESS,
    )?;
    Ok(dir)
}

fn private(path: &Path) -> io::Result<()> {
    fs::DirBuilder::new().mode(0o700).create(path)?;
    File::open(path.parent().ok_or_else(invalid)?)?.sync_all()
}

impl Launcher {
    fn configured(app: &Path) -> io::Result<Self> {
        let database = PathBuf::from(env::var_os("HRRDARR_DATABASE_PATH").ok_or_else(invalid)?);
        let data = database.parent().ok_or_else(invalid)?;
        if !cfg!(all(target_os = "linux", target_env = "gnu"))
            || !database.is_absolute()
            || database.to_str().is_none()
            || database.file_name().is_none()
            || data.canonicalize()? != data
            || data.starts_with(app)
            || app.starts_with(data)
            || env::var_os("TURSO_DATABASE_URL").is_some()
            || env::var_os("TURSO_AUTH_TOKEN").is_some()
        {
            return Err(invalid());
        }
        directory(data)?;
        directory(app)?;
        Ok(Self {
            app: app.to_owned(),
            database,
        })
    }

    // A read-only package install can still use the ordinary restart protocol.
    // Once a journal exists, never silently boot an old worker on a newer DB.
    pub(super) fn supervisor(exe: &Path) -> io::Result<Option<(Self, File)>> {
        let app = exe.parent().ok_or_else(invalid)?;
        let existing = app.join(UPDATES).try_exists()?;
        if !existing && env::var_os("HRRDARR_UPDATE_DIRECTORY").is_none() {
            return Ok(None);
        }
        let launcher = match Self::configured(app) {
            Ok(l) if exe == app.join("hrrdarr") => l,
            _ if !existing => return Ok(None),
            _ => return Err(invalid()),
        };
        let guard = directory(app)?;
        guard.try_lock()?;
        launcher.recover()?;
        Ok(Some((launcher, guard)))
    }

    pub(super) fn worker(app: &Path, trial: bool) -> io::Result<Self> {
        let launcher = Self::configured(app)?;
        let (binary, expected) = launcher.worker_path(trial)?;
        if binary != env::current_exe()? || expected.as_ref().is_some_and(|v| v != VERSION) {
            return Err(invalid());
        }
        Ok(launcher)
    }

    pub(super) fn check_standalone() -> io::Result<()> {
        let binary = env::current_exe()?;
        if binary.with_file_name(UPDATES).join(JOURNAL).try_exists()?
            || binary
                .parent()
                .and_then(Path::parent)
                .is_some_and(|dir| dir.ends_with(UPDATES))
        {
            return Err(io::Error::other(
                "start managed applications with --supervise",
            ));
        }
        Ok(())
    }

    fn root(&self) -> PathBuf {
        self.app.join(UPDATES)
    }
    fn slot(&self, id: Uuid) -> PathBuf {
        self.root().join(id.to_string())
    }

    fn read(&self) -> io::Result<Journal> {
        let path = self.root();
        if path.try_exists()? {
            directory(&path)?;
            let file = match File::options()
                .read(true)
                .custom_flags(
                    (rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK).bits() as i32,
                )
                .open(path.join(JOURNAL))
            {
                Ok(file) => Some(file),
                Err(e) if e.kind() == io::ErrorKind::NotFound => None,
                Err(e) => return Err(e),
            };
            if let Some(file) = file {
                let m = file.metadata()?;
                if !m.is_file() || m.len() > MAX_STATE_BYTES || m.nlink() != 1 {
                    return Err(invalid());
                }
                let journal: Journal = serde_json::from_reader(file.take(MAX_STATE_BYTES))?;
                if journal.database != self.database
                    || journal
                        .active
                        .as_ref()
                        .is_some_and(|(_, v)| numeric(v).is_none())
                    || !(1..=MAX_HISTORY).contains(&journal.attempts.len())
                    || journal.attempts.iter().any(|a| {
                        numeric(&a.version).is_none() || numeric(&a.previous_version).is_none()
                    })
                {
                    return Err(invalid());
                }
                return Ok(journal);
            }
        }
        Ok(Journal {
            database: self.database.clone(),
            active: None,
            attempts: Vec::new(),
        })
    }

    fn write(&self, journal: &Journal) -> io::Result<()> {
        let root = self.root();
        let dir = directory(&root)?;
        let tmp = root.join("state.next");
        match fs::remove_file(&tmp) {
            Ok(()) => (),
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            Err(e) => return Err(e),
        }
        let mut out = File::options()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp)?;
        out.write_all(&serde_json::to_vec(journal)?)?;
        out.sync_all()?;
        fs::rename(tmp, root.join(JOURNAL))?;
        dir.sync_all()?;
        let attempt = &journal.attempts[0];
        println!(
            "event=release_install id={} version={} phase={:?}",
            attempt.id, attempt.version, attempt.phase
        );
        Ok(())
    }

    pub(crate) fn history(&self) -> io::Result<Vec<ReleaseInstallation>> {
        Ok(self.read()?.attempts.iter().map(Attempt::view).collect())
    }

    pub(crate) fn available(&self, source: &Source) -> Result<(), &'static str> {
        source.separate(&self.app)?;
        Self::configured(&self.app).map_err(|_| BAD_TARGET)?;
        let meta = self.database.symlink_metadata().map_err(|_| BAD_TARGET)?;
        if !meta.is_file()
            || meta.nlink() != 1
            || meta.mode() & 0o677 != 0o600
            || meta.uid() != rustix::process::geteuid().as_raw()
            || !self
                .app
                .join("web")
                .symlink_metadata()
                .is_ok_and(|m| m.is_dir())
        {
            return Err(BAD_TARGET);
        }
        Ok(())
    }

    fn binary(&self, id: Uuid) -> io::Result<PathBuf> {
        let slot = self.slot(id);
        let dir = directory(&slot)?;
        let binary = slot.join("hrrdarr");
        let file = binary.symlink_metadata()?;
        if !file.is_file()
            || file.uid() != rustix::process::geteuid().as_raw()
            || file.mode() & 0o7777 != 0o700
            || file.nlink() != 1
        {
            return Err(invalid());
        }
        accessat(&dir, "hrrdarr", Access::EXEC_OK, AtFlags::EACCESS)?;
        Ok(binary)
    }

    pub(super) fn worker_path(&self, trial: bool) -> io::Result<(PathBuf, Option<String>)> {
        let journal = self.read()?;
        if trial {
            let latest = journal
                .attempts
                .first()
                .filter(|a| a.phase == Phase::Trial)
                .ok_or_else(invalid)?;
            return Ok((self.binary(latest.id)?, Some(latest.version.clone())));
        }
        Ok(match journal.active {
            None => (self.app.join("hrrdarr"), None),
            Some((id, version)) => (self.binary(id)?, Some(version)),
        })
    }

    pub(super) fn trial(&self) -> io::Result<bool> {
        Ok(self
            .read()?
            .attempts
            .first()
            .is_some_and(|a| a.phase == Phase::Trial))
    }

    pub(super) fn previous(&self) -> io::Result<String> {
        self.read()?
            .attempts
            .into_iter()
            .next()
            .filter(|a| a.phase == Phase::Trial)
            .map(|a| a.previous_version)
            .ok_or_else(invalid)
    }

    pub(super) fn begin(self: Arc<Self>, package: Package) -> io::Result<Upgrade> {
        let mut journal = self.read()?;
        if journal
            .attempts
            .first()
            .is_some_and(|a| matches!(a.phase, Phase::Trial | Phase::Preparing))
        {
            return Err(invalid());
        }
        if !self.root().try_exists()? {
            private(&self.root())?;
        }
        // A detached worker may still be draining when a new supervisor arrives.
        let guard = directory(&self.root())?;
        guard.try_lock()?;
        let id = Uuid::new_v4();
        journal.attempts.insert(
            0,
            Attempt {
                id,
                version: package.version().to_owned(),
                previous_version: VERSION.to_owned(),
                phase: Phase::Preparing,
                at: chrono::Utc::now().timestamp(),
            },
        );
        journal.attempts.truncate(MAX_HISTORY);
        self.write(&journal)?;
        Ok(Upgrade {
            launcher: self,
            package,
            guard,
            id,
        })
    }

    fn set(&self, phase: Phase) -> io::Result<()> {
        let mut journal = self.read()?;
        let latest = journal.attempts.first_mut().ok_or_else(invalid)?;
        let id = latest.id;
        let prior = journal.active.as_ref().map(|(id, _)| *id);
        match (latest.phase, phase) {
            (Phase::Trial, Phase::Installed) => journal.active = Some((id, latest.version.clone())),
            (Phase::Trial, Phase::Restored)
            | (
                Phase::Preparing,
                Phase::Trial | Phase::Rejected | Phase::BackupFailed | Phase::Interrupted,
            ) => (),
            _ => return Err(invalid()),
        }
        latest.phase = phase;
        latest.at = chrono::Utc::now().timestamp();
        self.write(&journal)?;
        if phase != Phase::Trial {
            if upgrade::discard(&self.database, id).is_err() {
                eprintln!("event=update_snapshot_cleanup_failed id={id}");
            }
            let obsolete = if phase == Phase::Installed {
                prior
            } else {
                Some(id)
            };
            if let Some(slot) = obsolete
                && !journal.active.as_ref().is_some_and(|(id, _)| *id == slot)
                && let Err(e) = fs::remove_dir_all(self.slot(slot))
                && e.kind() != io::ErrorKind::NotFound
            {
                eprintln!("event=update_slot_cleanup_failed id={slot}");
            }
        }
        Ok(())
    }

    pub(super) fn commit(&self) -> io::Result<()> {
        self.set(Phase::Installed)
    }

    pub(super) fn recover(&self) -> io::Result<()> {
        if !self.root().try_exists()? {
            return Ok(());
        }
        let guard = directory(&self.root())?;
        guard.try_lock()?;
        match self.read()?.attempts.first() {
            Some(a) if a.phase == Phase::Trial => {
                upgrade::rollback(&self.database, a.id)?;
                self.set(Phase::Restored)
            }
            Some(a) if a.phase == Phase::Preparing => self.set(Phase::Interrupted),
            _ => Ok(()),
        }
    }
}

pub struct Upgrade {
    launcher: Arc<Launcher>,
    package: Package,
    guard: File,
    id: Uuid,
}

impl Upgrade {
    /// Called only after all requests and workers have drained with the DB lock held.
    pub async fn prepare(self, db: &Database) -> io::Result<()> {
        let Self {
            launcher,
            package,
            guard,
            id,
        } = self;
        let app = launcher.app.clone();
        let destination = launcher.slot(id);
        let phase = if upgrade::check_separation(db, &app).await.is_err()
            || !tokio::task::spawn_blocking(move || {
                private(&destination)?;
                package.stage(&app, &destination).map_err(io::Error::other)
            })
            .await
            .is_ok_and(|result| result.is_ok())
        {
            Phase::Rejected
        } else if upgrade::prepare(db, id).await.is_err() {
            Phase::BackupFailed
        } else {
            Phase::Trial
        };
        tokio::task::spawn_blocking(move || {
            let _guard = guard;
            launcher.set(phase)
        })
        .await?
    }
}
