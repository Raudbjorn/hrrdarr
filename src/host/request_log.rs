//! A bounded, best-effort disk copy of the redacted request log.
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    sync::mpsc::{SyncSender, sync_channel},
};

const ROTATE_BYTES: u64 = 10 * 1024 * 1024;
const QUEUE: usize = 1024;

fn open(path: &Path) -> io::Result<File> {
    let file = OpenOptions::new()
        .append(true)
        .create(true)
        .mode(0o600)
        .custom_flags((rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK).bits() as i32)
        .open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() || meta.nlink() != 1 || meta.mode() & 0o077 != 0 {
        return Err(io::Error::other("expected a private request log"));
    }
    Ok(file)
}

fn append(file: &mut File, path: &Path, line: &str, limit: u64) -> io::Result<()> {
    if file.metadata()?.len() + line.len() as u64 + 1 > limit {
        fs::rename(path, path.with_extension("log.1"))?;
        *file = open(path)?;
    }
    writeln!(file, "{line}")
}

pub(super) fn start(dir: PathBuf) -> io::Result<SyncSender<String>> {
    let meta = dir.symlink_metadata()?;
    if !dir.is_absolute() || !meta.is_dir() || meta.mode() & 0o077 != 0 {
        return Err(io::Error::other(
            "expected a private absolute log directory",
        ));
    }
    let path = dir.join("requests.log");
    let mut file = open(&path)?;
    let (tx, rx) = sync_channel::<String>(QUEUE);
    std::thread::Builder::new()
        .name("request-log".into())
        .spawn(move || {
            for line in rx {
                if let Err(e) = append(&mut file, &path, &line, ROTATE_BYTES) {
                    eprintln!("event=request_log_failed kind={:?}", e.kind());
                    break;
                }
            }
        })?;
    Ok(tx)
}

#[test]
fn rotation_retains_one_generation_and_refuses_links() -> io::Result<()> {
    let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
    fs::create_dir(&dir)?;
    let path = dir.join("requests.log");
    let mut file = open(&path)?;
    for line in ["one", "two", "end"] {
        append(&mut file, &path, line, 4)?;
    }
    assert_eq!(fs::read_to_string(&path)?, "end\n");
    assert_eq!(fs::read_to_string(path.with_extension("log.1"))?, "two\n");
    let link = dir.join("link");
    std::os::unix::fs::symlink(&path, &link)?;
    assert!(open(&link).is_err());
    fs::remove_dir_all(dir)
}
