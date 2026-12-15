//! Opt-in selected-add readiness. Pin the directory (or the parent of a missing
//! leaf) across the metadata request; neither a path string nor a root ID is a lease.
use super::{Domain, Error, Result, bad, check_path};
use crate::{
    db::Database,
    import,
    root_folders::{BUDGET, OBSERVERS},
};
use axum::http::StatusCode;
use libsql::{Connection, params};
use rustix::fs::{self, Access, AtFlags, Mode, OFlags};
use std::{
    fs::File,
    path::{Path, PathBuf},
    sync::Arc,
    time::Instant,
};

struct Root {
    domain: Domain,
    id: i64,
    path: String,
}

pub(super) struct Pending {
    root: Root,
    path: PathBuf,
    pinned: File,
    create: bool,
}

pub(super) struct Ready {
    root: Root,
    _directory: File,
    _guard: Option<import::ResumeGuard>,
}

fn unavailable() -> Error {
    Error(
        StatusCode::UNPROCESSABLE_ENTITY,
        "library_folder_unavailable",
        "Choose a readable, writable directory under the selected root without symbolic links",
    )
}
fn changed() -> Error {
    Error(
        StatusCode::CONFLICT,
        "library_folder_changed",
        "The library folder changed; check the destination again",
    )
}
fn timeout() -> Error {
    Error(
        StatusCode::GATEWAY_TIMEOUT,
        "filesystem_timeout",
        "Folder check timed out; verify the directory before retrying",
    )
}

async fn worker<T: Send + 'static>(
    action: impl FnOnce(Instant) -> Result<T> + Send + 'static,
) -> Result<T> {
    let permit = OBSERVERS.try_acquire().map_err(|_| {
        Error(
            StatusCode::SERVICE_UNAVAILABLE,
            "filesystem_busy",
            "Filesystem checks are busy; retry shortly",
        )
    })?;
    let deadline = Instant::now() + BUDGET;
    let job = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        if Instant::now() >= deadline {
            return Err(timeout());
        }
        action(deadline)
    });
    tokio::time::timeout(BUDGET, job)
        .await
        .map_err(|_| timeout())?
        .map_err(|_| {
            Error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "filesystem_worker_failed",
                "Library folder check failed",
            )
        })?
}

fn writable(dir: &File) -> Result<()> {
    fs::accessat(
        dir,
        ".",
        Access::READ_OK | Access::WRITE_OK | Access::EXEC_OK,
        AtFlags::EACCESS,
    )
    .map_err(|_| unavailable())
}
fn verify(path: &Path, pinned: &File) -> Result<()> {
    let current = import::filesystem_directory(path).map_err(|_| changed())?;
    let old = fs::fstat(pinned).map_err(|_| unavailable())?;
    let new = fs::fstat(&current).map_err(|_| unavailable())?;
    if (old.st_dev, old.st_ino) != (new.st_dev, new.st_ino) {
        return Err(changed());
    }
    writable(&current)
}

impl Root {
    async fn check(&self, c: &Connection) -> Result<()> {
        if c.query(
            "SELECT 1 FROM root_folders WHERE id=? AND media_type=? AND path=?",
            params![self.id, self.domain.name(), self.path.as_str()],
        )
        .await?
        .next()
        .await?
        .is_none()
        {
            return Err(Error(
                StatusCode::CONFLICT,
                "root_changed",
                "The selected root changed; choose a root again",
            ));
        }
        Ok(())
    }
}

impl Pending {
    pub(super) async fn capture(
        db: &Database,
        domain: Domain,
        id: i64,
        path: &str,
        create: bool,
    ) -> Result<Self> {
        if !db.permits_local_imports() {
            return Err(Error(
                StatusCode::SERVICE_UNAVAILABLE,
                "local_owner_required",
                "Checking a library folder requires a locally owned database",
            ));
        }
        let c = db.connect().await?;
        let root = Root {
            domain,
            id,
            path: c
                .query(
                    "SELECT path FROM root_folders WHERE id=? AND media_type=?",
                    params![id, domain.name()],
                )
                .await?
                .next()
                .await?
                .ok_or(Error(
                    StatusCode::NOT_FOUND,
                    "root_not_found",
                    "Choose a root in this media domain",
                ))?
                .get(0)?,
        };
        if !path
            .strip_prefix(&root.path)
            .is_some_and(|tail| tail.starts_with('/'))
        {
            return Err(bad("Choose a dedicated directory inside the selected root"));
        }
        check_path(&c, path).await?;
        let path = PathBuf::from(path);
        worker(move |_| {
            let (pinned, create) = match import::filesystem_directory(&path) {
                Ok(dir) => (dir, false),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    let parent = import::filesystem_directory(path.parent().ok_or_else(unavailable)?).map_err(|_| unavailable())?;
                    if !create {
                        return Err(Error(StatusCode::UNPROCESSABLE_ENTITY, "library_folder_missing",
                            "The folder does not exist. Choose an existing folder or enable folder creation"));
                    }
                    (parent, true)
                }
                Err(_) => return Err(unavailable()),
            };
            writable(&pinned)?;
            Ok(Self { root, path, pinned, create })
        }).await
    }

    pub(super) async fn finish(
        self,
        db: &Arc<Database>,
        c: &Connection,
        preflight: impl Future<Output = Result<()>>,
    ) -> Result<Ready> {
        // The blocking worker owns the file-effect permit even if its HTTP waiter disappears.
        let guard = if self.create {
            Some(import::acquire_resume_guard(db).map_err(|_| {
                Error(
                    StatusCode::CONFLICT,
                    "import_busy",
                    "Another file operation is running; retry shortly",
                )
            })?)
        } else {
            None
        };
        if self.create {
            preflight.await?;
        }
        self.root.check(c).await?;
        worker(move |deadline| {
            let directory = if self.create {
                let name = self.path.file_name().ok_or_else(unavailable)?;
                verify(self.path.parent().ok_or_else(unavailable)?, &self.pinned)?;
                if Instant::now() >= deadline {
                    return Err(timeout());
                }
                fs::mkdirat(&self.pinned, name, Mode::from_bits_truncate(0o755)).map_err(|e| {
                    if e == rustix::io::Errno::EXIST {
                        changed()
                    } else {
                        unavailable()
                    }
                })?;
                // A failed later check or DB commit never authorizes removing a directory.
                self.pinned.sync_all().map_err(|_| unavailable())?;
                File::from(
                    fs::openat(
                        &self.pinned,
                        name,
                        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                        Mode::empty(),
                    )
                    .map_err(|_| changed())?,
                )
            } else {
                self.pinned
            };
            verify(&self.path, &directory)?;
            Ok(Ready {
                root: self.root,
                _directory: directory,
                _guard: guard,
            })
        })
        .await
    }
}

impl Ready {
    pub(super) async fn check_root(&self, c: &Connection) -> Result<()> {
        self.root.check(c).await
    }
}
