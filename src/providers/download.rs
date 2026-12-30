//! Protocol-aware download-client seam. Callers hold these closed enums and dispatch through
//! [`super::RefreshClient`]; each concrete client keeps its own wire protocol module.
//!
//! Adding a client: give it a `ProviderSettings` variant, register it in the
//! `provider_implementations` table with its kind/protocol, and add one arm to each match below
//! and in `RefreshClient`. Grab, refresh, completed-download processing and health consumers do
//! not name concrete clients.
use super::{label_client, nzbget, qbittorrent, sabnzbd, transmission};
use std::time::{Duration, Instant};

/// Authority for a provider-supplied locator, never a caller-supplied release push.
pub(crate) struct LocatorOwner {
    pub id: uuid::Uuid,
    pub revision: i64,
    pub operation: super::IndexerOperation,
}

/// What the grab pipeline hands to a client. The variant must match the client's protocol; a
/// torrent source is shared by every torrent client (qBittorrent, Transmission).
pub(crate) enum ReleaseSource {
    Torrent {
        source: qbittorrent::AddSource,
        options: qbittorrent::QbitOptions,
        /// The release title, for clients that name a handoff file after it.
        title: String,
    },
    Usenet {
        url: String,
        title: String,
    },
}
impl ReleaseSource {
    pub(crate) fn protocol(&self) -> super::Protocol {
        match self {
            Self::Torrent { .. } => super::Protocol::Torrent,
            Self::Usenet { .. } => super::Protocol::Usenet,
        }
    }
}
/// A prepared, not yet dispatched, submission. Its identity must be journaled before submit.
pub(crate) enum PreparedSubmission {
    Torrent(qbittorrent::PreparedDownload),
    Usenet(sabnzbd::PreparedNzb),
    Nzbget(nzbget::PreparedNzb),
    Transmission(transmission::PreparedTorrent),
    Label(label_client::PreparedTorrent),
    Blackhole(super::blackhole::Prepared),
}
impl PreparedSubmission {
    pub(crate) fn metainfo(&self) -> Option<&[u8]> {
        let source = match self {
            Self::Torrent(item) => &item.source,
            Self::Transmission(item) => &item.source,
            Self::Label(item) => &item.source,
            Self::Blackhole(item) if item.extension == "torrent" => return Some(&item.payload),
            _ => return None,
        };
        match source {
            qbittorrent::AddSource::Torrent { bytes, .. } => Some(bytes),
            _ => None,
        }
    }

    pub(crate) fn identity(&self) -> &qbittorrent::SubmissionIdentity {
        match self {
            Self::Torrent(prepared) => prepared.identity(),
            Self::Usenet(prepared) => prepared.identity(),
            Self::Nzbget(prepared) => prepared.identity(),
            Self::Transmission(prepared) => prepared.identity(),
            Self::Label(prepared) => prepared.identity(),
            Self::Blackhole(prepared) => &prepared.identity,
        }
    }
    pub(crate) fn into_identity(self) -> qbittorrent::SubmissionIdentity {
        match self {
            Self::Torrent(prepared) => prepared.into_identity(),
            Self::Usenet(prepared) => prepared.into_identity(),
            Self::Nzbget(prepared) => prepared.into_identity(),
            Self::Transmission(prepared) => prepared.into_identity(),
            Self::Label(prepared) => prepared.into_identity(),
            Self::Blackhole(prepared) => prepared.identity,
        }
    }
}
/// Protocol-neutral completed-download facts consumed by owned processing. Paths are remote.
pub(crate) struct DownloadDetails {
    pub item: qbittorrent::DownloadItem,
    pub save_path: String,
    pub files: Vec<qbittorrent::TorrentFile>,
    /// `save_path` is this download's own folder, never one it shares with other downloads.
    pub own_folder: bool,
}
impl From<qbittorrent::TorrentDetails> for DownloadDetails {
    fn from(value: qbittorrent::TorrentDetails) -> Self {
        Self {
            item: value.item,
            save_path: value.save_path,
            files: value.files,
            own_folder: false,
        }
    }
}
impl From<transmission::TransmissionDetails> for DownloadDetails {
    fn from(value: transmission::TransmissionDetails) -> Self {
        Self {
            item: value.item,
            save_path: value.save_path,
            files: value.files,
            own_folder: false,
        }
    }
}

const MAX_OUTPUT_FILES: usize = 2048;
const MAX_OUTPUT_DEPTH: usize = 6;
const MAX_OUTPUT_ENTRIES: usize = 10_000;
const OUTPUT_LISTING_TIMEOUT: Duration = Duration::from_secs(30);
pub(crate) enum LocalListing {
    /// Relative `/`-separated names and sizes beneath a directory output.
    Directory(Vec<(String, u64)>),
    /// The output itself is a single regular file.
    File(u64),
    Missing,
}
/// Whether a file or folder of the path carries `claimed`, the token of this download's submission.
/// hrrdarr names each Usenet job that way, so a client cannot point such a path at files of another
/// program or job. Download Station names the folder with the `bare` token.
pub(crate) fn in_job_output(path: &str, claimed: &str, bare: bool) -> bool {
    path.split('/').any(|part| {
        let token = match part.rsplit_once(sabnzbd::TOKEN_MARKER) {
            Some((_, token)) => token,
            None if bare => part,
            None => return false,
        };
        // A client adds `.1` when the name is taken, and a job's only file keeps its extension.
        let (token, rest) = token
            .split_at_checked(sabnzbd::TOKEN_HEX)
            .unwrap_or(("", ""));
        sabnzbd::hex_token(token) && token == claimed && (rest.is_empty() || rest.starts_with('.'))
    })
}
/// Bounded enumeration of a locally mapped completed output. Symlinks and special files are
/// skipped; nothing is opened for reading. Must run on a blocking thread.
pub(crate) fn list_local_output(root: &std::path::Path) -> std::io::Result<LocalListing> {
    list_local_output_until(root, Instant::now() + OUTPUT_LISTING_TIMEOUT)
}

fn list_local_output_until(
    root: &std::path::Path,
    deadline: Instant,
) -> std::io::Result<LocalListing> {
    // shortcut: filesystem calls cannot be preempted, use process isolation if mounts can hang.
    let check_deadline = || {
        if Instant::now() >= deadline {
            Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "output listing deadline",
            ))
        } else {
            Ok(())
        }
    };
    check_deadline()?;
    let metadata = std::fs::symlink_metadata(root);
    check_deadline()?;
    let metadata = match metadata {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(LocalListing::Missing);
        }
        Err(error) => return Err(error),
    };
    if metadata.is_file() {
        return Ok(LocalListing::File(metadata.len()));
    }
    if !metadata.is_dir() {
        return Ok(LocalListing::Missing);
    }
    let mut files = Vec::new();
    let mut visited = 0;
    let mut pending = vec![(root.to_path_buf(), String::new(), 0usize)];
    while let Some((directory, prefix, depth)) = pending.pop() {
        check_deadline()?;
        for entry in std::fs::read_dir(&directory)? {
            check_deadline()?;
            if visited == MAX_OUTPUT_ENTRIES {
                return Err(std::io::Error::other("output entry limit"));
            }
            visited += 1;
            let entry = entry?;
            let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            let relative = if prefix.is_empty() {
                name
            } else {
                format!("{prefix}/{name}")
            };
            let kind = entry.file_type()?;
            check_deadline()?;
            if kind.is_dir() {
                if depth + 1 >= MAX_OUTPUT_DEPTH {
                    // A directory below the cap hides files from the caller, and a partial
                    // listing would let the preflight judge incomplete evidence. Refuse it.
                    return Err(std::io::Error::other("output depth limit"));
                }
                pending.push((entry.path(), relative, depth + 1));
            } else if kind.is_file() {
                if files.len() == MAX_OUTPUT_FILES {
                    return Err(std::io::Error::other("output file limit"));
                }
                files.push((relative, entry.metadata()?.len()));
            }
            check_deadline()?;
        }
    }
    files.sort();
    check_deadline()?;
    Ok(LocalListing::Directory(files))
}

#[test]
fn only_a_submission_token_marks_a_job_output() {
    let token = "0a".repeat(20);
    for path in [
        format!("/dl/Show.S01.hrrdarr-{token}"),
        format!("/dl/Show.S01.hrrdarr-{token}.1/sub/a.mkv"),
        format!("/dl/Show.S01E01.hrrdarr-{token}.mkv"),
    ] {
        assert!(in_job_output(&path, &token, false), "{path}");
    }
    for path in [
        "/dl/Show.S01/a.mkv".to_owned(),
        "/dl/Show.hrrdarr-0a0a/a.mkv".to_owned(),
        format!("/dl/Show.hrrdarr-{token}0/a.mkv"),
        format!("/dl/{token}/a.mkv"),
        // The folder of another job.
        format!("/dl/Other.hrrdarr-{}/Show.S01/a.mkv", "0b".repeat(20)),
    ] {
        assert!(!in_job_output(&path, &token, false), "{path}");
    }
    assert!(in_job_output(&format!("/dl/{token}/a.mkv"), &token, true));
    assert!(!in_job_output("/dl/Show.S01/a.mkv", &token, true));
}
#[cfg(test)]
mod tests {
    use super::*;

    struct Scratch(std::path::PathBuf);
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    fn scratch() -> Scratch {
        let path = std::env::temp_dir().join(format!("hrrdarr-download-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&path).unwrap();
        Scratch(path)
    }

    #[test]
    fn listing_within_the_depth_cap_returns_every_file() {
        let s = scratch();
        let deep = s.0.join("a/b/c/d/e");
        std::fs::create_dir_all(&deep).unwrap();
        std::fs::write(deep.join("movie.mkv"), b"bytes").unwrap();
        std::fs::write(s.0.join("top.mkv"), b"bytes").unwrap();
        match list_local_output(&s.0).unwrap() {
            LocalListing::Directory(files) => assert_eq!(
                files,
                vec![
                    ("a/b/c/d/e/movie.mkv".to_owned(), 5),
                    ("top.mkv".to_owned(), 5)
                ]
            ),
            _ => panic!("expected a directory listing"),
        }
    }

    #[test]
    fn a_directory_below_the_depth_cap_is_refused_instead_of_truncated() {
        let s = scratch();
        let deep = s.0.join("a/b/c/d/e/f");
        std::fs::create_dir_all(&deep).unwrap();
        std::fs::write(deep.join("movie.mkv"), b"bytes").unwrap();
        std::fs::write(s.0.join("top.mkv"), b"bytes").unwrap();
        // The deep file is invisible to a truncated listing, so the listing is refused rather
        // than letting the preflight judge incomplete evidence.
        let error = match list_local_output(&s.0) {
            Ok(_) => panic!("expected the listing to be refused"),
            Err(error) => error,
        };
        assert_eq!(error.to_string(), "output depth limit");
    }
    #[test]
    fn depth_limit_fails_closed() {
        let root =
            std::env::temp_dir().join(format!("hrrdarr-output-depth-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&root).unwrap();
        let mut current = root.clone();
        for depth in 0..MAX_OUTPUT_DEPTH {
            current.push(format!("level-{depth}"));
            std::fs::create_dir(&current).unwrap();
        }

        let result = list_local_output(&root);
        std::fs::remove_dir_all(&root).unwrap();
        assert!(result.is_err());
    }

    #[test]
    fn broad_directories_and_skipped_entries_consume_the_listing_budget() {
        for directories in [true, false] {
            let s = scratch();
            for index in 0..=MAX_OUTPUT_ENTRIES {
                let path = s.0.join(index.to_string());
                if directories {
                    std::fs::create_dir(path).unwrap();
                } else {
                    std::os::unix::fs::symlink("missing", path).unwrap();
                }
            }
            // Neither case produces regular files, but both must bound traversal and its queue.
            let error = match list_local_output(&s.0) {
                Ok(_) => panic!("expected the entry budget to refuse an incomplete listing"),
                Err(error) => error,
            };
            assert_eq!(error.to_string(), "output entry limit");
        }
    }

    #[test]
    fn an_expired_deadline_refuses_even_an_empty_directory() {
        let s = scratch();
        let error = match list_local_output_until(&s.0, Instant::now()) {
            Ok(_) => panic!("expected an expired listing to fail"),
            Err(error) => error,
        };
        assert_eq!(error.kind(), std::io::ErrorKind::TimedOut);
    }
}
