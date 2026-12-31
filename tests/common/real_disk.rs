//! Verified non-tmpfs real-disk scratch directory helper for filesystem-sensitive tests.
#![allow(dead_code)]

use std::{
    fs::File,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};

pub const TMPFS_MAGIC: u64 = 0x0102_1994;
pub const RAMFS_MAGIC: u64 = 0x8584_58f6;
pub const FUSE_SUPER_MAGIC: u64 = 0x6573_5546;

#[cfg(target_os = "linux")]
pub fn fs_type(path: &Path) -> std::io::Result<u64> {
    let dir = File::open(path)?;
    Ok(rustix::fs::fstatfs(&dir)?.f_type as u32 as u64)
}

#[cfg(not(target_os = "linux"))]
pub fn fs_type(_path: &Path) -> std::io::Result<u64> {
    Ok(0)
}

pub fn is_non_tmpfs_block_fs(magic: u64) -> bool {
    magic != TMPFS_MAGIC && magic != RAMFS_MAGIC && magic != FUSE_SUPER_MAGIC
}

pub struct RealDiskScratch {
    path: PathBuf,
    magic: u64,
    dev: u64,
}

impl RealDiskScratch {
    /// Allocates a unique temporary directory on a verified non-tmpfs local block filesystem.
    ///
    /// Search order:
    /// 1. `HRRDARR_REAL_DISK_SCRATCH` (strict: must exist, be writable, and be non-tmpfs/non-FUSE).
    /// 2. `CARGO_TARGET_DIR` parent (then `CARGO_TARGET_DIR` itself).
    /// 3. `CARGO_MANIFEST_DIR` parent.
    /// 4. `/var/tmp`.
    pub fn new(prefix: &str) -> Self {
        if let Some(explicit) = std::env::var_os("HRRDARR_REAL_DISK_SCRATCH") {
            let base = PathBuf::from(explicit);
            let magic = fs_type(&base).unwrap_or_else(|e| {
                panic!(
                    "HRRDARR_REAL_DISK_SCRATCH ({}) statfs failed: {e}",
                    base.display()
                )
            });
            assert!(
                is_non_tmpfs_block_fs(magic),
                "HRRDARR_REAL_DISK_SCRATCH ({}) must be a non-tmpfs local block filesystem, got f_type=0x{magic:x}",
                base.display()
            );
            return Self::create_under(&base, prefix).unwrap_or_else(|e| {
                panic!(
                    "failed to create real-disk scratch under HRRDARR_REAL_DISK_SCRATCH ({}): {e}",
                    base.display()
                )
            });
        }

        let mut candidates: Vec<PathBuf> = Vec::new();
        if let Some(target_dir) = std::env::var_os("CARGO_TARGET_DIR") {
            let target = PathBuf::from(target_dir);
            if let Some(parent) = target.parent() {
                candidates.push(parent.to_path_buf());
            }
            candidates.push(target);
        }
        if let Some(manifest_parent) = Path::new(env!("CARGO_MANIFEST_DIR")).parent() {
            candidates.push(manifest_parent.to_path_buf());
        }
        candidates.push(PathBuf::from("/var/tmp"));

        let mut tried = Vec::new();
        for base in candidates {
            if !base.is_dir() {
                tried.push(format!("{} (missing)", base.display()));
                continue;
            }
            let magic = match fs_type(&base) {
                Ok(m) => m,
                Err(e) => {
                    tried.push(format!("{} (statfs err: {e})", base.display()));
                    continue;
                }
            };
            if !is_non_tmpfs_block_fs(magic) {
                tried.push(format!("{} (f_type=0x{magic:x}, skipped)", base.display()));
                continue;
            }
            match Self::create_under(&base, prefix) {
                Ok(scratch) => return scratch,
                Err(e) => tried.push(format!("{} (create err: {e})", base.display())),
            }
        }
        panic!(
            "no writable non-tmpfs block filesystem found for real-disk scratch (set HRRDARR_REAL_DISK_SCRATCH). Tried: {}",
            tried.join(", ")
        );
    }

    fn create_under(base: &Path, prefix: &str) -> std::io::Result<Self> {
        let dir = base.join(format!("{prefix}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&dir)?;
        let magic = match fs_type(&dir) {
            Ok(magic) if is_non_tmpfs_block_fs(magic) => magic,
            Ok(magic) => {
                let _ = std::fs::remove_dir_all(&dir);
                return Err(std::io::Error::other(format!(
                    "created scratch {} is not on a non-tmpfs block filesystem (f_type=0x{magic:x})",
                    dir.display()
                )));
            }
            Err(e) => {
                let _ = std::fs::remove_dir_all(&dir);
                return Err(e);
            }
        };
        let dev = match std::fs::metadata(&dir) {
            Ok(m) => m.dev(),
            Err(e) => {
                let _ = std::fs::remove_dir_all(&dir);
                return Err(e);
            }
        };
        Ok(Self {
            path: dir,
            magic,
            dev,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn fs_type(&self) -> u64 {
        self.magic
    }

    pub fn dev(&self) -> u64 {
        self.dev
    }
}

impl Drop for RealDiskScratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}
