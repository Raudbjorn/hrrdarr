//! Resolved-ancestry guard for the backup folder. The lexical overlap check
//! ([`super::overlaps_media`]) misses a folder that reaches a library or recycle-bin path through a
//! symlink, and a protected path that is itself reached through one. Both sides are resolved here
//! component by component (every existing symlink followed, dangling ones included; the first
//! missing component and the rest appended lexically) and compared in lexical and resolved form.
//!
//! Limits: bind mounts and other mount aliases are not symlinks, so two paths naming one directory
//! through different mounts are not detected. Resolution observes the filesystem at one instant;
//! every check (including [`FolderAliases::recheck`]) resolves both sides again, but a symlink
//! swapped after the last check is not seen (the engine rechecks just before publishing).
use std::{
    collections::BTreeSet,
    ffi::OsString,
    fs, io,
    path::{Component, Path, PathBuf},
    time::Instant,
};

/// Symlinks followed while resolving one path (the Linux `SYMLOOP_MAX`-style bound).
const MAX_SYMLINK_HOPS: usize = 40;

fn push_components(pending: &mut Vec<OsString>, path: &Path) {
    // A stack: the first component is resolved first.
    for component in path.components().rev() {
        match component {
            Component::Normal(name) => pending.push(name.to_owned()),
            Component::ParentDir => pending.push("..".into()),
            Component::CurDir | Component::RootDir | Component::Prefix(_) => {}
        }
    }
}
fn append_lexically(resolved: &mut PathBuf, pending: &mut Vec<OsString>) {
    while let Some(part) = pending.pop() {
        if part == ".." {
            resolved.pop();
        } else {
            resolved.push(part);
        }
    }
}

/// Resolves an absolute `path` through the filesystem. Each existing component is examined with
/// `lstat`; symlinks (absolute or relative, dangling included) are replaced by their targets and
/// `..` is applied to the already-resolved prefix. The first missing component and everything
/// after it are appended lexically, so a folder that does not exist yet resolves to where creating
/// it would land. Other errors (permission, not-a-directory, a symlink loop) are returned when
/// `strict`; otherwise the remainder is appended unresolved as the best known location.
pub(crate) fn resolve(path: &Path, strict: bool) -> io::Result<PathBuf> {
    if !path.is_absolute() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "path must be absolute",
        ));
    }
    let mut resolved = PathBuf::from("/");
    let mut pending = Vec::new();
    push_components(&mut pending, path);
    let mut hops = 0usize;
    while let Some(part) = pending.pop() {
        if part == ".." {
            resolved.pop();
            continue;
        }
        let next = resolved.join(&part);
        let stopped = match fs::symlink_metadata(&next) {
            Ok(meta) if meta.file_type().is_symlink() => {
                hops += 1;
                let target = if hops > MAX_SYMLINK_HOPS {
                    Err(io::Error::other("too many levels of symbolic links"))
                } else {
                    fs::read_link(&next)
                };
                match target {
                    Ok(target) => {
                        if target.is_absolute() {
                            resolved = PathBuf::from("/");
                        }
                        push_components(&mut pending, &target);
                        continue;
                    }
                    Err(error) => error,
                }
            }
            Ok(_) => {
                resolved = next;
                continue;
            }
            Err(error) => error,
        };
        if strict && stopped.kind() != io::ErrorKind::NotFound {
            return Err(stopped);
        }
        resolved = next;
        append_lexically(&mut resolved, &mut pending);
    }
    Ok(resolved)
}

/// Equal, child or ancestor, by whole components.
fn related(a: &Path, b: &Path) -> bool {
    a.starts_with(b) || b.starts_with(a)
}

/// Overlap state for one candidate backup folder: the folder as configured, and every protected
/// path compared so far (as stored), so the last recheck before publication needs no database
/// read. Resolutions are never cached: a protected symlink retargeted between two checks is seen
/// by the second.
pub(crate) struct FolderAliases {
    folder: PathBuf,
    seen: BTreeSet<String>,
}
impl FolderAliases {
    pub(crate) fn new(folder: PathBuf) -> Self {
        Self {
            folder,
            seen: BTreeSet::new(),
        }
    }
    #[cfg(test)]
    pub(crate) fn folder(&self) -> &Path {
        &self.folder
    }
    /// Blocking. Whether the folder, lexically or resolved, equals, contains or lies inside any
    /// protected path, lexically or resolved; every path is resolved afresh. The folder itself is
    /// resolved strictly: a folder that cannot be resolved is refused by the caller (it could not
    /// be created or written either). `TimedOut` when `deadline` passes before every path was
    /// compared, or when a clean result arrives after it (checked before each path and before
    /// answering `false`; a single stalled syscall is not interrupted).
    pub(crate) fn overlaps(&mut self, protected: &[String], deadline: Instant) -> io::Result<bool> {
        self.seen.extend(protected.iter().cloned());
        let timed_out = || io::Error::new(io::ErrorKind::TimedOut, "alias check deadline");
        if Instant::now() > deadline {
            return Err(timed_out());
        }
        let real = resolve(&self.folder, true)?;
        for stored in protected {
            if Instant::now() > deadline {
                return Err(timed_out());
            }
            let lexical = Path::new(stored);
            if !lexical.is_absolute() {
                continue;
            }
            let resolved = resolve(lexical, false)?;
            for side in [self.folder.as_path(), real.as_path()] {
                if related(side, lexical) || related(side, &resolved) {
                    return Ok(true);
                }
            }
        }
        // A clean answer that arrives late is not trusted: the caller's budget is spent.
        if Instant::now() > deadline {
            return Err(timed_out());
        }
        Ok(false)
    }
    /// The protected paths in `protected` that no earlier check of this folder compared.
    pub(crate) fn unseen(&self, protected: Vec<String>) -> Vec<String> {
        protected
            .into_iter()
            .filter(|p| !self.seen.contains(p))
            .collect()
    }
    /// Blocking. Re-resolves the folder and every protected path already compared, without a
    /// database read (the last step before publication).
    pub(crate) fn recheck(&mut self, deadline: Instant) -> io::Result<bool> {
        let protected: Vec<String> = self.seen.iter().cloned().collect();
        self.overlaps(&protected, deadline)
    }
}

/// Test-only pause points inside blocking closures, keyed by backup folder so parallel tests
/// never observe each other's hooks.
#[cfg(test)]
pub(crate) mod hooks {
    use std::{
        path::{Path, PathBuf},
        sync::{Arc, Mutex},
    };
    type Hook = Arc<dyn Fn() + Send + Sync>;
    static HOOKS: Mutex<Vec<(PathBuf, &'static str, Hook)>> = Mutex::new(Vec::new());
    pub(crate) fn install(
        folder: &Path,
        point: &'static str,
        hook: impl Fn() + Send + Sync + 'static,
    ) {
        HOOKS
            .lock()
            .unwrap()
            .push((folder.to_owned(), point, Arc::new(hook)));
    }
    pub(crate) fn remove(folder: &Path) {
        HOOKS.lock().unwrap().retain(|(f, _, _)| f != folder);
    }
    pub(crate) fn run(folder: &Path, point: &'static str) {
        let hook = HOOKS
            .lock()
            .unwrap()
            .iter()
            .find(|(f, p, _)| f == folder && *p == point)
            .map(|(_, _, hook)| hook.clone());
        if let Some(hook) = hook {
            hook();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    struct Scratch(PathBuf);
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    fn scratch() -> Scratch {
        let base = std::env::temp_dir().join(format!("hrrdarr-aliases-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&base).unwrap();
        // The scratch base itself may sit below a symlinked temp directory.
        Scratch(fs::canonicalize(&base).unwrap())
    }

    #[test]
    fn resolves_symlinked_components_and_appends_missing_suffixes() {
        let s = scratch();
        let media = s.0.join("media");
        fs::create_dir_all(media.join("Show")).unwrap();
        symlink(&media, s.0.join("abs")).unwrap();
        symlink("media/Show", s.0.join("rel")).unwrap();
        symlink("..", s.0.join("media/Show/up")).unwrap();
        symlink(media.join("future"), s.0.join("dangling")).unwrap();
        for (input, expected) in [
            (s.0.join("media/Show"), media.join("Show")),
            (s.0.join("abs"), media.clone()),
            (s.0.join("abs/new/backups"), media.join("new/backups")),
            (s.0.join("rel/sub"), media.join("Show/sub")),
            (s.0.join("rel/up/Show"), media.join("Show")),
            (s.0.join("dangling/x"), media.join("future/x")),
            (s.0.join("missing/../media"), s.0.join("media")),
        ] {
            assert_eq!(resolve(&input, true).unwrap(), expected, "{input:?}");
        }
        assert!(
            !media.join("future").exists(),
            "resolution never creates anything"
        );
    }

    #[test]
    fn loops_and_blocked_components_fail_strictly_and_degrade_leniently() {
        let s = scratch();
        symlink(s.0.join("b"), s.0.join("a")).unwrap();
        symlink(s.0.join("a"), s.0.join("b")).unwrap();
        fs::write(s.0.join("file"), b"x").unwrap();
        assert!(resolve(&s.0.join("a/x"), true).is_err());
        assert!(resolve(&s.0.join("a/x"), false).unwrap().ends_with("x"));
        assert!(resolve(&s.0.join("file/sub"), true).is_err());
        assert_eq!(
            resolve(&s.0.join("file/sub"), false).unwrap(),
            s.0.join("file/sub")
        );
        assert!(resolve(Path::new("relative"), false).is_err());
    }

    #[test]
    fn aliases_compare_lexical_and_resolved_forms_on_both_sides() {
        let s = scratch();
        let media = s.0.join("media");
        let real_bin = s.0.join("real-bin");
        let elsewhere = s.0.join("elsewhere");
        for dir in [&media, &real_bin, &elsewhere] {
            fs::create_dir(dir).unwrap();
        }
        symlink(&media, s.0.join("alias")).unwrap();
        symlink(&real_bin, s.0.join("bin-link")).unwrap();
        symlink(&elsewhere, s.0.join("outside")).unwrap();
        let text = |p: PathBuf| p.to_str().unwrap().to_owned();
        let protected = vec![text(media.clone()), text(s.0.join("bin-link"))];
        let deadline = Instant::now() + std::time::Duration::from_secs(10);
        for (folder, overlaps) in [
            (s.0.join("alias"), true),
            (s.0.join("alias/child"), true),
            (s.0.join("real-bin/backups"), true),
            (s.0.clone(), true),
            (s.0.join("outside"), false),
            (s.0.join("outside/new"), false),
            (s.0.join("elsewhere"), false),
        ] {
            let mut check = FolderAliases::new(folder.clone());
            assert_eq!(
                check.overlaps(&protected, deadline).unwrap(),
                overlaps,
                "{folder:?}"
            );
            assert_eq!(check.recheck(deadline).unwrap(), overlaps, "{folder:?}");
        }
        // A legitimate alias swapped onto media after the first check is seen by the recheck.
        let mut check = FolderAliases::new(s.0.join("outside"));
        assert!(!check.overlaps(&protected, deadline).unwrap());
        fs::remove_file(s.0.join("outside")).unwrap();
        symlink(&media, s.0.join("outside")).unwrap();
        assert!(check.recheck(deadline).unwrap());
        // A protected symlink retargeted onto the folder after the first check is resolved
        // again by the recheck, not compared through its earlier resolution.
        let old_target = s.0.join("media-old");
        let backup_root = s.0.join("backup-root");
        fs::create_dir(&old_target).unwrap();
        fs::create_dir(&backup_root).unwrap();
        symlink(&old_target, s.0.join("library")).unwrap();
        let retargeted = vec![text(s.0.join("library"))];
        let mut check = FolderAliases::new(backup_root.clone());
        assert!(!check.overlaps(&retargeted, deadline).unwrap());
        assert!(!check.recheck(deadline).unwrap());
        fs::remove_file(s.0.join("library")).unwrap();
        symlink(&backup_root, s.0.join("library")).unwrap();
        assert!(check.recheck(deadline).unwrap());
        assert_eq!(
            check
                .overlaps(
                    &protected,
                    Instant::now() - std::time::Duration::from_secs(1)
                )
                .unwrap_err()
                .kind(),
            io::ErrorKind::TimedOut
        );
    }
}
