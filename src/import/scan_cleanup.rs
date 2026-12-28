//! Anchored, bounded removal of directories a downloaded-folder scan emptied by moving files.
//!
//! Nothing here deletes a file or recurses into an unknown directory. Only directories whose
//! path, device/inode and generation were recorded in the published inventory (or the private
//! `.hrrdarr-move-{operation}` directory of an imported child, matched by name AND recorded
//! identity) are candidates, and each is removed with `rmdir` semantics (`AT_REMOVEDIR`), which
//! the kernel refuses for a non-empty directory. Everything else is retained and classified.
//! Call from a blocking thread; the deadline is checked between syscalls.
use super::scan_fs::DirIdentity;
use rustix::fs::{self, AtFlags, Dir, FileType, Mode as Permissions, OFlags};
use std::{
    collections::{HashMap, HashSet},
    fs::File,
    path::Path,
    time::Instant,
};

const MAX_DEPTH: usize = 32;
const MAX_VISITED: usize = 20_000;

/// Everything the removal may rely on; all of it comes from durable scan evidence.
#[derive(Clone)]
pub(crate) struct CleanupPlan {
    pub source_path: String,
    pub root: DirIdentity,
    pub parent: DirIdentity,
    /// Exact relative paths of inventory directories and journaled private move directories.
    pub known_dirs: HashMap<String, DirIdentity>,
    /// Relative paths of known directories that are entered but never removed, because they
    /// hold releases instead of being one. The scanned folder itself is the empty path.
    pub keep: HashSet<String>,
    /// Inventory files that are media the scan did not import (by device/inode).
    pub unimported_media: HashSet<(u64, u64)>,
    /// False on the first execution after `remove_intent`; true for an explicit resume, where an
    /// absent root under the same parent is the result of the earlier, uncertain removal.
    pub resumed: bool,
    pub deadline: Instant,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum CleanupOutcome {
    /// Every emptied directory this scan may remove is gone, and nothing else was left behind.
    Complete { removed: u64 },
    /// Known leftovers remain; `reason` is one of the static retained codes.
    Retained { reason: &'static str, removed: u64 },
}

/// A failure after the intent was recorded whose effect is not known; it stays pending until an
/// explicit resume. `removed` counts directories this attempt did remove before failing.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Uncertain {
    pub code: &'static str,
    pub removed: u64,
}

/// Neither an old inventory nor a fresh observation of an unproven parent conveys authority.
pub(crate) fn observe(
    source_path: &str,
    root: DirIdentity,
    parent: DirIdentity,
) -> std::result::Result<DirIdentity, &'static str> {
    let (dir, name) = source_parent(source_path, parent)?;
    checked_dir(&dir, name, root)?;
    Ok(parent)
}

fn source_parent(path: &str, expected: DirIdentity) -> Result<(File, &str), &'static str> {
    let path = Path::new(path);
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or("path_invalid")?;
    let parent =
        super::fs::directory_io(path.parent().ok_or("path_invalid")?).map_err(classify_io)?;
    if expected.generation.is_none() || DirIdentity::read(&parent).map_err(classify_io)? != expected
    {
        return Err("identity_changed");
    }
    Ok((parent, name))
}

fn checked_dir(parent: &File, name: &str, expected: DirIdentity) -> Result<File, &'static str> {
    if expected.generation.is_none() {
        return Err("identity_changed");
    }
    let dir = open_dir(parent, name).map_err(|e| match e {
        rustix::io::Errno::NOTDIR | rustix::io::Errno::LOOP => "identity_changed",
        _ => classify_errno(e),
    })?;
    if DirIdentity::read(&dir).map_err(classify_io)? != expected {
        return Err("identity_changed");
    }
    Ok(dir)
}

fn classify_io(error: std::io::Error) -> &'static str {
    match error.kind() {
        std::io::ErrorKind::PermissionDenied => "path_denied",
        std::io::ErrorKind::NotFound => "identity_changed",
        std::io::ErrorKind::NotADirectory | std::io::ErrorKind::InvalidInput => "path_invalid",
        _ if error.raw_os_error() == Some(rustix::io::Errno::LOOP.raw_os_error()) => "path_invalid",
        _ => "cleanup_io",
    }
}

fn classify_errno(errno: rustix::io::Errno) -> &'static str {
    classify_io(errno.into())
}

fn open_dir(parent: &File, name: &str) -> std::result::Result<File, rustix::io::Errno> {
    fs::openat(
        parent,
        name,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Permissions::empty(),
    )
    .map(File::from)
}

const ARCHIVE_EXTENSIONS: &[&str] = &["rar", "zip", "7z", "tar", "gz", "bz2", "xz", "zst"];
fn archive(name: &str) -> bool {
    let Some((_, ext)) = name.rsplit_once('.') else {
        return false;
    };
    let ext = ext.to_ascii_lowercase();
    ARCHIVE_EXTENSIONS.contains(&ext.as_str())
        || (ext.len() == 3 && ext.starts_with('r') && ext[1..].bytes().all(|b| b.is_ascii_digit()))
}

struct Walk<'a> {
    plan: &'a CleanupPlan,
    visited: usize,
    removed: u64,
    denied: bool,
    unimported: bool,
    archives: bool,
    unknown: bool,
}

impl Walk<'_> {
    fn over_budget(&mut self) -> bool {
        self.visited += 1;
        self.visited > MAX_VISITED || Instant::now() >= self.plan.deadline
    }

    // Reopen through the recorded chain: a held directory can itself have been moved outside
    // the scan while we pruned its children. Keep the original descriptors live through rmdir.
    fn recheck(&self, relative: &str) -> Result<(), &'static str> {
        if Instant::now() >= self.plan.deadline {
            return Err("unknown_leftovers");
        }
        let (parent, root_name) = source_parent(&self.plan.source_path, self.plan.parent)?;
        let mut dir = checked_dir(&parent, root_name, self.plan.root)?;
        let mut len = 0;
        for component in relative.split_terminator('/') {
            len += component.len();
            let expected = self
                .plan
                .known_dirs
                .get(&relative[..len])
                .ok_or("identity_changed")?;
            dir = checked_dir(&dir, component, *expected)?;
            len += 1;
        }
        Ok(())
    }

    /// Post-order: returns true when `dir` is empty after pruning its removable directories.
    fn prune(
        &mut self,
        dir: &File,
        prefix: &str,
        depth: usize,
    ) -> std::result::Result<bool, Uncertain> {
        let mut names = Vec::new();
        let entries = Dir::read_from(dir).map_err(|e| self.failed(e))?;
        for item in entries {
            let item = item.map_err(|e| self.failed(e))?;
            let Ok(name) = item.file_name().to_str() else {
                // A non-UTF-8 name was never part of the inventory: it is retained.
                self.unknown = true;
                return Ok(false);
            };
            if matches!(name, "." | "..") {
                continue;
            }
            if self.over_budget() {
                // Bounded: what was not visited is kept, so this directory is not empty.
                self.unknown = true;
                return Ok(false);
            }
            names.push(name.to_owned());
        }
        let mut empty = true;
        for name in names {
            if Instant::now() >= self.plan.deadline {
                self.unknown = true;
                return Ok(false);
            }
            let stat = match fs::statat(dir, name.as_str(), AtFlags::SYMLINK_NOFOLLOW) {
                Ok(stat) => stat,
                Err(rustix::io::Errno::NOENT) => continue,
                Err(rustix::io::Errno::ACCESS | rustix::io::Errno::PERM) => {
                    self.denied = true;
                    empty = false;
                    continue;
                }
                Err(e) => return Err(self.failed(e)),
            };
            let key = (stat.st_dev, stat.st_ino);
            if FileType::from_raw_mode(stat.st_mode) != FileType::Directory {
                empty = false;
                if self.plan.unimported_media.contains(&key) {
                    self.unimported = true;
                } else if archive(&name) {
                    self.archives = true;
                } else {
                    self.unknown = true;
                }
                continue;
            }
            let relative = if prefix.is_empty() {
                name.clone()
            } else {
                format!("{prefix}/{name}")
            };
            let expected = self.plan.known_dirs.get(&relative);
            if depth + 1 >= MAX_DEPTH
                || !expected.is_some_and(|id| id.generation.is_some() && (id.dev, id.ino) == key)
            {
                // Never descend into a directory the scan did not record.
                self.unknown = true;
                empty = false;
                continue;
            }
            let nested = match open_dir(dir, &name) {
                Ok(nested) => nested,
                Err(rustix::io::Errno::NOENT) => continue,
                Err(rustix::io::Errno::ACCESS | rustix::io::Errno::PERM) => {
                    self.denied = true;
                    empty = false;
                    continue;
                }
                Err(rustix::io::Errno::NOTDIR | rustix::io::Errno::LOOP) => {
                    self.unknown = true;
                    empty = false;
                    continue;
                }
                Err(e) => return Err(self.failed(e)),
            };
            let opened = DirIdentity::read(&nested).map_err(|e| self.failed(e))?;
            if Some(&opened) != expected {
                // Replaced between stat and open: not ours.
                self.unknown = true;
                empty = false;
                continue;
            }
            if !self.prune(&nested, &relative, depth + 1)? {
                empty = false;
                continue;
            }
            if self.plan.keep.contains(&relative) {
                empty = false;
                continue;
            }
            if let Err(reason) = self.recheck(&relative) {
                if reason == "cleanup_io" {
                    return Err(Uncertain {
                        code: reason,
                        removed: self.removed,
                    });
                }
                self.denied |= reason == "path_denied";
                self.unknown = true;
                empty = false;
                continue;
            }
            match fs::unlinkat(dir, name.as_str(), AtFlags::REMOVEDIR) {
                Ok(()) => self.removed += 1,
                Err(rustix::io::Errno::NOENT) => {}
                // Something appeared after the walk; rmdir refused it, so it is retained.
                Err(rustix::io::Errno::NOTEMPTY | rustix::io::Errno::EXIST) => {
                    self.unknown = true;
                    empty = false;
                }
                Err(rustix::io::Errno::ACCESS | rustix::io::Errno::PERM) => {
                    self.denied = true;
                    empty = false;
                }
                Err(e) => return Err(self.failed(e)),
            }
        }
        Ok(empty)
    }

    fn failed(&self, error: impl Into<std::io::Error>) -> Uncertain {
        let error: std::io::Error = error.into();
        eprintln!(
            "event=downloaded_scan_cleanup_io kind={:?} os_code={:?}",
            error.kind(),
            error.raw_os_error()
        );
        Uncertain {
            code: "cleanup_io",
            removed: self.removed,
        }
    }

    /// Whether anything other than a kept container stopped the removal.
    fn leftovers(&self) -> bool {
        self.denied || self.unimported || self.archives || self.unknown
    }

    fn retained(&self) -> &'static str {
        if self.denied {
            "path_denied"
        } else if self.unimported {
            "unimported_media"
        } else if self.archives {
            "archive_leftovers"
        } else {
            "unknown_leftovers"
        }
    }
}

/// Removes the emptied directories, then the scanned folder itself if it became empty.
/// Deterministic refusals are settled outcomes; only unexplained I/O stays uncertain.
pub(crate) fn remove(plan: &CleanupPlan) -> std::result::Result<CleanupOutcome, Uncertain> {
    let retained = |reason| Ok(CleanupOutcome::Retained { reason, removed: 0 });
    if plan.root.generation.is_none() || plan.parent.generation.is_none() {
        return retained("identity_changed");
    }
    let (parent, name) = match source_parent(&plan.source_path, plan.parent) {
        Ok(pair) => pair,
        Err("cleanup_io") => {
            return Err(Uncertain {
                code: "cleanup_io",
                removed: 0,
            });
        }
        Err(reason) => return retained(reason),
    };
    let stat = match fs::statat(&parent, name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(stat) => stat,
        // Same parent, no replacement, and our own retained intent: the earlier attempt
        // removed it. On a first attempt an absent root was removed by someone else.
        Err(rustix::io::Errno::NOENT) if plan.resumed => {
            return Ok(CleanupOutcome::Complete { removed: 0 });
        }
        Err(rustix::io::Errno::NOENT) => return retained("identity_changed"),
        Err(e) => {
            return match classify_errno(e) {
                "cleanup_io" => Err(Uncertain {
                    code: "cleanup_io",
                    removed: 0,
                }),
                reason => retained(reason),
            };
        }
    };
    if FileType::from_raw_mode(stat.st_mode) != FileType::Directory
        || (stat.st_dev, stat.st_ino) != (plan.root.dev, plan.root.ino)
    {
        return retained("identity_changed");
    }
    let root = match checked_dir(&parent, name, plan.root) {
        Ok(root) => root,
        Err("cleanup_io") => {
            return Err(Uncertain {
                code: "cleanup_io",
                removed: 0,
            });
        }
        Err(reason) => return retained(reason),
    };
    let mut walk = Walk {
        plan,
        visited: 0,
        removed: 0,
        denied: false,
        unimported: false,
        archives: false,
        unknown: false,
    };
    let empty = walk.prune(&root, "", 0)?;
    if !walk.leftovers() && (!empty || plan.keep.contains("")) {
        return Ok(CleanupOutcome::Complete {
            removed: walk.removed,
        });
    }
    if !empty {
        return Ok(CleanupOutcome::Retained {
            reason: walk.retained(),
            removed: walk.removed,
        });
    }
    if let Err(reason) = walk.recheck("") {
        return if reason == "cleanup_io" {
            Err(Uncertain {
                code: reason,
                removed: walk.removed,
            })
        } else {
            Ok(CleanupOutcome::Retained {
                reason,
                removed: walk.removed,
            })
        };
    }
    match fs::unlinkat(&parent, name, AtFlags::REMOVEDIR) {
        Ok(()) => Ok(CleanupOutcome::Complete {
            removed: walk.removed + 1,
        }),
        Err(rustix::io::Errno::NOTEMPTY | rustix::io::Errno::EXIST) => {
            Ok(CleanupOutcome::Retained {
                reason: "unknown_leftovers",
                removed: walk.removed,
            })
        }
        Err(rustix::io::Errno::ACCESS | rustix::io::Errno::PERM) => Ok(CleanupOutcome::Retained {
            reason: "path_denied",
            removed: walk.removed,
        }),
        Err(e) => Err(walk.failed(e)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    struct Scratch(std::path::PathBuf);
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    fn key(path: &Path) -> DirIdentity {
        DirIdentity::read(&File::open(path).unwrap()).unwrap()
    }
    fn plan(root: &Path, known: &[&Path], resumed: bool) -> CleanupPlan {
        let captured = key(root);
        let parent = observe(
            root.to_str().unwrap(),
            captured,
            key(root.parent().unwrap()),
        )
        .unwrap();
        CleanupPlan {
            source_path: root.to_str().unwrap().into(),
            root: captured,
            parent,
            known_dirs: known
                .iter()
                .map(|p| {
                    (
                        p.strip_prefix(root).unwrap().to_str().unwrap().to_owned(),
                        key(p),
                    )
                })
                .collect(),
            keep: HashSet::new(),
            unimported_media: HashSet::new(),
            resumed,
            deadline: Instant::now() + Duration::from_secs(10),
        }
    }

    #[test]
    fn removes_only_recorded_empty_directories_and_keeps_files_and_unknown_dirs() {
        let base = std::env::temp_dir().join(format!("hrrdarr-cleanup-{}", uuid::Uuid::new_v4()));
        let _scratch = Scratch(base.clone());
        let root = base.join("Release");
        let empty = root.join("Subs");
        let keep = root.join("Sample");
        let unknown = root.join("Later");
        for d in [&empty, &keep, &unknown] {
            std::fs::create_dir_all(d).unwrap();
        }
        std::fs::write(keep.join("sample.mkv"), b"x").unwrap();
        let p = plan(&root, &[&empty, &keep], false);
        // `Later` was never recorded: never entered, never removed.
        assert_eq!(
            remove(&p),
            Ok(CleanupOutcome::Retained {
                reason: "unknown_leftovers",
                removed: 1
            })
        );
        assert!(!empty.exists());
        assert!(keep.join("sample.mkv").exists());
        assert!(unknown.exists());
        // Without the unknown directory the sample file alone still keeps its directory.
        std::fs::remove_dir(&unknown).unwrap();
        assert_eq!(
            remove(&plan(&root, &[&keep], false)),
            Ok(CleanupOutcome::Retained {
                reason: "unknown_leftovers",
                removed: 0
            })
        );
        std::fs::remove_file(keep.join("sample.mkv")).unwrap();
        let p = plan(&root, &[&keep], false);
        assert_eq!(remove(&p), Ok(CleanupOutcome::Complete { removed: 2 }));
        assert!(!root.exists());
        // An absent root is complete only for an explicit resume of retained intent.
        assert_eq!(
            remove(&CleanupPlan { resumed: true, ..p }),
            Ok(CleanupOutcome::Complete { removed: 0 })
        );
    }

    #[test]
    fn container_directories_are_entered_but_never_removed() {
        let base = std::env::temp_dir().join(format!("hrrdarr-cleanup-{}", uuid::Uuid::new_v4()));
        let _scratch = Scratch(base.clone());
        let root = base.join("downloads");
        let category = root.join("tv");
        let release = category.join("Harbor.S01E01.1080p.WEB-DL");
        let idle = root.join("incomplete");
        for d in [&release, &idle] {
            std::fs::create_dir_all(d).unwrap();
        }
        let mut p = plan(&root, &[&category, &release, &idle], false);
        p.keep = ["", "tv", "incomplete"].map(str::to_owned).into();
        assert_eq!(remove(&p), Ok(CleanupOutcome::Complete { removed: 1 }));
        assert!(!release.exists());
        assert!(category.is_dir() && idle.is_dir());
        // An otherwise empty container is still not the scan's to remove.
        std::fs::remove_dir(&category).unwrap();
        std::fs::remove_dir(&idle).unwrap();
        let mut p = plan(&root, &[], false);
        p.keep = [String::new()].into();
        assert_eq!(remove(&p), Ok(CleanupOutcome::Complete { removed: 0 }));
        assert!(root.is_dir());
        // Real leftovers are still reported, not hidden by the container.
        std::fs::write(root.join("notes.txt"), b"x").unwrap();
        assert_eq!(
            remove(&p),
            Ok(CleanupOutcome::Retained {
                reason: "unknown_leftovers",
                removed: 0
            })
        );
    }

    #[test]
    fn a_reused_inode_in_the_same_birth_tick_and_missing_proof_never_grant_removal() {
        let base = std::env::temp_dir().join(format!("hrrdarr-cleanup-{}", uuid::Uuid::new_v4()));
        let _scratch = Scratch(base.clone());
        let root = base.join("Release");
        let child = root.join("Subs");
        std::fs::create_dir_all(&child).unwrap();
        let original = plan(&root, &[&child], true);
        // Hold dev and ino constant. Even on tmpfs (which lacks GETVERSION) replaying a
        // previously available version must not degrade to a weaker time-only check.
        let faults: [fn(&mut DirIdentity); 3] = [
            |id| id.generation = None,
            |id| id.generation.as_mut().unwrap().created += Duration::from_nanos(1),
            |id| {
                let g = id.generation.as_mut().unwrap();
                g.inode_version = Some(g.inode_version.unwrap_or(0) ^ 1);
            },
        ];
        for invalidate in faults {
            for parent in [false, true] {
                let mut p = original.clone();
                invalidate(if parent { &mut p.parent } else { &mut p.root });
                assert_eq!(
                    remove(&p),
                    Ok(CleanupOutcome::Retained {
                        reason: "identity_changed",
                        removed: 0
                    })
                );
                assert!(child.is_dir());
            }
            let mut p = original.clone();
            invalidate(p.known_dirs.get_mut("Subs").unwrap());
            assert_eq!(
                remove(&p),
                Ok(CleanupOutcome::Retained {
                    reason: "unknown_leftovers",
                    removed: 0
                })
            );
            assert!(child.is_dir());
        }
        assert_eq!(
            remove(&original),
            Ok(CleanupOutcome::Complete { removed: 2 })
        );
    }

    #[test]
    fn replaced_root_or_parent_is_identity_changed_and_archives_are_classified() {
        let base = std::env::temp_dir().join(format!("hrrdarr-cleanup-{}", uuid::Uuid::new_v4()));
        let _scratch = Scratch(base.clone());
        let root = base.join("Release");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("release.r00"), b"x").unwrap();
        let p = plan(&root, &[], false);
        assert_eq!(
            remove(&p),
            Ok(CleanupOutcome::Retained {
                reason: "archive_leftovers",
                removed: 0
            })
        );
        std::fs::remove_dir_all(&root).unwrap();
        std::fs::create_dir(&root).unwrap();
        for resumed in [false, true] {
            assert_eq!(
                remove(&CleanupPlan {
                    resumed,
                    ..p.clone()
                }),
                Ok(CleanupOutcome::Retained {
                    reason: "identity_changed",
                    removed: 0
                })
            );
        }
        assert!(root.exists(), "a replacement is never removed");
    }
}
