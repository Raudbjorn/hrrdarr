//! Local, non-destructive torrent/NZB handoff. Only a durable, scoped receipt
//! can give an output directory authority. Disappearance never proves success.
mod pneumatic;
use super::{
    ClientRetryKind, ProviderSettings,
    download::{DownloadDetails, ReleaseSource},
    http::HttpOperation,
    qbittorrent::{
        self as qb, AddOutcome, AddSource, ClientStatus, ClientStatusSnapshot, DownloadItem,
        DownloadPage, DownloadQuery, DownloadStatus, EndpointLocality, QbitError as Error,
        Reconciliation, RootSource, SubmissionError, SubmissionIdentity, TorrentFile,
    },
};
use crate::{api::MediaDomain, db::MediaTarget};
use rustix::fs::{self, AtFlags, Mode, OFlags, RenameFlags};
use serde::{Deserialize, Serialize};
use std::{
    fs::File,
    io::{Read, Write},
    os::{fd::AsRawFd, unix::fs::MetadataExt},
    path::Path,
    time::{Duration, Instant},
};
use uuid::Uuid;

type Result<T> = std::result::Result<T, Error>;
pub(super) const GRACE_SECONDS: u32 = 30;
const MAX_ENTRIES: usize = 10000;
const MAX_OUTPUTS: usize = 1000;
const MAX_RECEIPT_BYTES: u64 = 4096;
const MAX_FILE_BYTES: u64 = 9_007_199_254_740_991;

pub(super) fn default_magnet_extension() -> String {
    ".magnet".to_owned()
}
pub(super) fn default_read_only() -> bool {
    true
}
pub(crate) fn valid_magnet_extension(ext: &str) -> bool {
    let Some(tail) = ext.strip_prefix('.') else {
        return false;
    };
    if tail.is_empty() || ext.len() > 16 || !tail.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return false;
    }
    !matches!(
        ext.to_ascii_lowercase().as_str(),
        ".torrent"
            | ".receipt"
            | ".claim"
            | ".nzb"
            | ".strm"
            | ".exe"
            | ".bat"
            | ".cmd"
            | ".sh"
            | ".com"
            | ".scr"
            | ".msi"
            | ".ps1"
    )
}

#[derive(Serialize, ts_rs::TS)]
pub struct FolderTest {
    pub read_only: bool,
    pub grace_seconds: u32,
    pub domains: Vec<MediaDomain>,
}
pub(crate) struct Prepared {
    pub(super) identity: SubmissionIdentity,
    pub(super) payload: Vec<u8>,
    title: Option<String>,
    pub(super) extension: String,
    is_magnet: bool,
    /// Public handoff file name stem, cleaned from the release title. `None` keeps the
    /// legacy token name (Pneumatic, whose Kodi pointer references `<token>.nzb`).
    file_stem: Option<String>,
    /// Cleaned names the downloader may give the finished output, matched against the
    /// watch folder's directories and loose video files.
    output_names: Vec<String>,
}

const MAX_TITLE_BYTES: usize = 512;
const MAX_STEM_BYTES: usize = 200;
const MAX_NAME_BYTES: usize = 255;
const MAX_OUTPUT_DEPTH: usize = 6;

/// The reference's default file-name cleaning: smart colon replacement, illegal-character
/// substitution, then trimming leading spaces/dots and trailing spaces.
fn clean_file_name(name: &str) -> String {
    let mut result = name.replace(": ", " - ").replace(':', "-");
    for (bad, good) in [
        ('\\', "+"),
        ('/', "+"),
        ('<', ""),
        ('>', ""),
        ('?', "!"),
        ('*', "-"),
        ('|', ""),
        ('"', ""),
    ] {
        result = result.replace(bad, good);
    }
    result
        .trim_start_matches([' ', '.'])
        .trim_end_matches(' ')
        .to_owned()
}

fn naming_title(title: &str) -> Result<()> {
    if title.trim().is_empty()
        || title.len() > MAX_TITLE_BYTES
        || title.chars().any(char::is_control)
        || clean_file_name(title).is_empty()
    {
        return Err(Error::InvalidRequest);
    }
    Ok(())
}

/// A file name stem that fits the filesystem's per-entry limit together with its extension.
fn handoff_stem(title: &str) -> String {
    let cleaned = clean_file_name(title);
    let mut end = cleaned.len().min(MAX_STEM_BYTES);
    while !cleaned.is_char_boundary(end) {
        end -= 1;
    }
    cleaned[..end].to_owned()
}

/// Every cleaned name the finished output may carry: the release title, the torrent's own
/// content name or magnet display name, and the (possibly shortened) handoff stem.
fn observation_names(title: &str, extra: &[String], stem: &str) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for raw in std::iter::once(title).chain(extra.iter().map(String::as_str)) {
        let cleaned = clean_file_name(raw);
        if !cleaned.is_empty()
            && cleaned.len() <= MAX_NAME_BYTES
            && !cleaned.chars().any(char::is_control)
            && !names.contains(&cleaned)
        {
            names.push(cleaned);
        }
    }
    if !stem.is_empty() && !names.iter().any(|n| n == stem) {
        names.push(stem.to_owned());
    }
    names
}

async fn fetch_nzb(operation: &HttpOperation<'_>, url: &str) -> Result<Vec<u8>> {
    let address = url::Url::parse(url).map_err(|_| Error::InvalidRequest)?;
    if !matches!(address.scheme(), "http" | "https")
        || !address.username().is_empty()
        || address.password().is_some()
        || address.fragment().is_some()
    {
        return Err(Error::InvalidRequest);
    }
    // Preserve the signed NZB query and apply the locator DNS policy.
    let bytes = operation.get_locator(&address, &[]).await?;
    nzb(&bytes)?;
    Ok(bytes)
}

pub(crate) fn overlap(a: &str, b: &str) -> bool {
    Path::new(a).starts_with(b) || Path::new(b).starts_with(a)
}
pub(super) fn validate(settings: &ProviderSettings) -> Result<()> {
    let (handoff, watch) = match settings {
        ProviderSettings::TorrentBlackhole {
            handoff_folder,
            watch_folder,
            magnet_file_extension,
            ..
        } => {
            if !valid_magnet_extension(magnet_file_extension) {
                return Err(Error::InvalidRequest);
            }
            (handoff_folder, watch_folder)
        }
        ProviderSettings::Pneumatic {
            handoff_folder,
            watch_folder,
            ..
        }
        | ProviderSettings::UsenetBlackhole {
            handoff_folder,
            watch_folder,
            ..
        } => (handoff_folder, watch_folder),
        _ => return Err(Error::InvalidRequest),
    };
    if overlap(handoff, watch)
        || [handoff, watch].iter().any(|p| {
            p.len() > 2048
                || p.chars().any(char::is_control)
                || p.contains('\\')
                || crate::import::validate_path(p).is_err()
        })
    {
        return Err(Error::InvalidRequest);
    }
    Ok(())
}

/// Which of a client's two folders cannot be used, and why.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FolderProblem {
    role: Role,
    cause: Cause,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Role {
    Handoff,
    Watch,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Cause {
    Missing,
    CategoryMissing,
    NotFolder,
    Denied,
}
impl FolderProblem {
    pub(super) fn describe(self) -> (&'static str, &'static str) {
        match (self.role, self.cause) {
            (Role::Handoff, Cause::Missing) => (
                "handoff_folder_missing",
                "The handoff folder does not exist on the server; create it or correct the path",
            ),
            (Role::Watch, Cause::Missing) => (
                "watch_folder_missing",
                "The watch folder does not exist on the server; create it or correct the path",
            ),
            (Role::Handoff, Cause::CategoryMissing) => (
                "handoff_category_missing",
                "The handoff folder has no subfolder named after the category; create it, or save the client to have it created",
            ),
            (Role::Watch, Cause::CategoryMissing) => (
                "watch_category_missing",
                "The watch folder has no subfolder named after the category; create it, or save the client to have it created",
            ),
            (Role::Handoff, Cause::NotFolder) => (
                "handoff_folder_invalid",
                "The handoff path contains a file or a symbolic link where a folder is needed; use the real folder path",
            ),
            (Role::Watch, Cause::NotFolder) => (
                "watch_folder_invalid",
                "The watch path contains a file or a symbolic link where a folder is needed; use the real folder path",
            ),
            (Role::Handoff, Cause::Denied) => (
                "handoff_folder_denied",
                "The service account may not use the handoff folder; check its permissions",
            ),
            (Role::Watch, Cause::Denied) => (
                "watch_folder_denied",
                "The service account may not use the watch folder; check its permissions",
            ),
        }
    }
}
/// Opens `<base>/<category>`. Only a failure that names no cause stays a retryable change.
fn open_folder(base: &str, category: &str, role: Role) -> Result<File> {
    let problem = |cause| Error::Folder(FolderProblem { role, cause });
    crate::import::directory_io(&Path::new(base).join(category)).map_err(|error| {
        match rustix::io::Errno::from_io_error(&error) {
            Some(rustix::io::Errno::NOENT) => {
                problem(if crate::import::directory_io(Path::new(base)).is_ok() {
                    Cause::CategoryMissing
                } else {
                    Cause::Missing
                })
            }
            Some(rustix::io::Errno::NOTDIR | rustix::io::Errno::LOOP) => problem(Cause::NotFolder),
            Some(rustix::io::Errno::ACCESS | rustix::io::Errno::PERM) => problem(Cause::Denied),
            _ => io(error),
        }
    })
}

/// Creates each configured category's folder below both roots when a client is saved. The roots
/// themselves are never created: a missing root is more likely a typing error or an absent mount.
/// A folder that cannot be created does not undo the save; the client's test names it.
pub(super) async fn create_category_folders(settings: &ProviderSettings) {
    if !settings.is_blackhole() {
        return;
    }
    for domain in [MediaDomain::Tv, MediaDomain::Movies] {
        if !settings.client_scoped(domain) {
            continue;
        }
        let Ok(folders) = folder(settings, domain) else {
            continue;
        };
        let created = blocking(move || {
            for base in [&folders.handoff_base, &folders.watch_base] {
                let root = crate::import::directory_io(Path::new(base)).map_err(io)?;
                match fs::mkdirat(&root, folders.category.as_str(), Mode::from_raw_mode(0o755)) {
                    Ok(()) | Err(rustix::io::Errno::EXIST) => {}
                    Err(error) => return Err(io(error)),
                }
            }
            Ok(())
        })
        .await;
        if created.is_err() {
            eprintln!("event=category_folder_not_created media={domain:?}");
        }
    }
}

struct Folders {
    domain: MediaDomain,
    category: String,
    handoff_base: String,
    watch_base: String,
    handoff: String,
    watch: String,
    magnets: bool,
    magnet_extension: String,
    read_only: bool,
    pneumatic: bool,
}
fn folder(settings: &ProviderSettings, domain: MediaDomain) -> Result<Folders> {
    settings.validate().map_err(|_| Error::InvalidRequest)?;
    let (handoff, watch, tv, movies, magnets, magnet_extension, read_only) = match settings {
        ProviderSettings::TorrentBlackhole {
            handoff_folder,
            watch_folder,
            save_magnet_files,
            magnet_file_extension,
            read_only,
            tv,
            movies,
        } => (
            handoff_folder,
            watch_folder,
            tv,
            movies,
            *save_magnet_files,
            magnet_file_extension
                .strip_prefix('.')
                .unwrap_or("magnet")
                .to_owned(),
            *read_only,
        ),
        ProviderSettings::Pneumatic {
            handoff_folder,
            watch_folder,
            tv,
            movies,
        } => (
            handoff_folder,
            watch_folder,
            tv,
            movies,
            false,
            "magnet".to_owned(),
            false,
        ),
        ProviderSettings::UsenetBlackhole {
            handoff_folder,
            watch_folder,
            tv,
            movies,
        } => (
            handoff_folder,
            watch_folder,
            tv,
            movies,
            false,
            "magnet".to_owned(),
            true,
        ),
        _ => return Err(Error::InvalidRequest),
    };
    let scope = match domain {
        MediaDomain::Tv => tv,
        MediaDomain::Movies => movies,
    }
    .as_ref()
    .ok_or(Error::ScopeConflict)?;
    Ok(Folders {
        domain,
        category: scope.category.clone(),
        pneumatic: matches!(settings, ProviderSettings::Pneumatic { .. }),
        handoff_base: handoff.clone(),
        watch_base: watch.clone(),
        handoff: format!("{handoff}/{}", scope.category),
        watch: format!("{watch}/{}", scope.category),
        magnets,
        magnet_extension,
        read_only,
    })
}
fn io(_: impl std::fmt::Debug) -> Error {
    Error::Unstable
}
fn hash(bytes: &[u8]) -> String {
    qb::digest_hex(&ring::digest::SHA256, bytes)
}
async fn blocking<T: Send + 'static>(f: impl FnOnce() -> Result<T> + Send + 'static) -> Result<T> {
    tokio::task::spawn_blocking(f).await.map_err(io)?
}

pub(super) fn in_scope(settings: &ProviderSettings, domain: MediaDomain, path: &str) -> bool {
    crate::import::validate_path(path).is_ok()
        && folder(settings, domain).is_ok_and(|paths| Path::new(path).starts_with(paths.watch))
}

struct OpenFolders {
    paths: Folders,
    handoff: File,
    watch: File,
    fingerprint: String,
}
impl Folders {
    fn open(self, provider: Uuid) -> Result<OpenFolders> {
        let handoff = open_folder(&self.handoff_base, &self.category, Role::Handoff)?;
        let watch = open_folder(&self.watch_base, &self.category, Role::Watch)?;
        let a = handoff.metadata().map_err(io)?;
        let b = watch.metadata().map_err(io)?;
        let owner = rustix::process::geteuid().as_raw();
        if (a.dev(), a.ino()) == (b.dev(), b.ino())
            || a.uid() != owner
            || b.uid() != owner
            || (a.mode() | b.mode()) & 0o022 != 0
        {
            return Err(Error::ScopeConflict);
        }
        // Bind receipts to the directory inodes as well as the configured names.
        let fingerprint = hash(
            &serde_json::to_vec(&(
                provider,
                self.domain,
                &self.handoff,
                &self.watch,
                a.dev(),
                a.ino(),
                b.dev(),
                b.ino(),
            ))
            .map_err(io)?,
        );
        let fingerprint = if self.pneumatic {
            hash(format!("pneumatic:{fingerprint}").as_bytes())
        } else {
            fingerprint
        };
        Ok(OpenFolders {
            paths: self,
            handoff,
            watch,
            fingerprint,
        })
    }
}
pub async fn test(settings: &ProviderSettings) -> Result<FolderTest> {
    let mut domains = vec![];
    for domain in [MediaDomain::Tv, MediaDomain::Movies] {
        if settings.client_scoped(domain) {
            let paths = folder(settings, domain)?;
            blocking(move || {
                let dirs = paths.open(Uuid::nil())?;
                // Probe the same anonymous staging support as dispatch without
                // ever exposing a test file to the downloader.
                if dirs.paths.pneumatic || !dirs.paths.read_only {
                    writable(&dirs.watch, Role::Watch)?;
                }
                writable(&dirs.handoff, Role::Handoff)?;
                Ok(())
            })
            .await?;
            domains.push(domain);
        }
    }
    if domains.is_empty() {
        return Err(Error::InvalidRequest);
    }
    let read_only = match settings {
        ProviderSettings::TorrentBlackhole { read_only, .. } => *read_only,
        ProviderSettings::Pneumatic { .. } => false,
        _ => true,
    };
    Ok(FolderTest {
        read_only,
        grace_seconds: if matches!(settings, ProviderSettings::Pneumatic { .. }) {
            0
        } else {
            GRACE_SECONDS
        },
        domains,
    })
}
pub(super) async fn status(
    settings: &ProviderSettings,
    domain: MediaDomain,
) -> Result<ClientStatusSnapshot> {
    let paths = folder(settings, domain)?;
    let dirs = blocking(move || paths.open(Uuid::nil())).await?;
    Ok(ClientStatusSnapshot::Status(ClientStatus {
        sorting_mode: Ok(None),
        domain,
        remote_root: dirs.paths.watch,
        root_source: RootSource::Category,
        locality: EndpointLocality::Loopback,
        removes_completed_downloads: false,
    }))
}

fn nzb(bytes: &[u8]) -> Result<()> {
    let text = std::str::from_utf8(bytes).map_err(|_| Error::InvalidResponse)?;
    let doc = roxmltree::Document::parse_with_options(
        text,
        roxmltree::ParsingOptions {
            nodes_limit: 100000,
            ..Default::default()
        },
    )
    .map_err(|_| Error::InvalidResponse)?;
    if !doc.root_element().has_tag_name("nzb")
        || !doc.descendants().any(|n| {
            n.has_tag_name("segment")
                && n.parent().is_some_and(|p| {
                    p.has_tag_name("segments") && p.parent().is_some_and(|f| f.has_tag_name("file"))
                })
                && n.text().is_some_and(|s| !s.trim().is_empty())
        })
    {
        return Err(Error::InvalidResponse);
    }
    Ok(())
}
pub(super) async fn prepare_source(
    provider: Uuid,
    operation: &HttpOperation<'_>,
    settings: &ProviderSettings,
    target: MediaTarget,
    source: ReleaseSource,
) -> Result<Prepared> {
    let paths = folder(settings, qb::target_domain(&target)?)?;
    let mut title = None;
    let mut file_stem = None;
    let mut output_names = Vec::new();
    let (payload, extension, is_magnet) = match (settings, source) {
        (
            ProviderSettings::TorrentBlackhole { .. },
            ReleaseSource::Torrent {
                source,
                options,
                title: name,
            },
        ) => {
            if !options.tags.is_empty()
                || options.ratio_limit.is_some()
                || options.seeding_minutes.is_some()
                || options.inactive_seeding_minutes.is_some()
            {
                return Err(Error::UnsupportedFeature);
            }
            naming_title(&name)?;
            let (bytes, extension, is_magnet, extra) =
                match qb::resolve_source(operation, source).await?.0 {
                    AddSource::Torrent { bytes, .. } => {
                        let extra = qb::torrent_content_name(&bytes)
                            .into_iter()
                            .collect::<Vec<_>>();
                        (bytes, "torrent".to_owned(), false, extra)
                    }
                    AddSource::Magnet(link) if paths.magnets => {
                        let extra = url::Url::parse(&link)
                            .ok()
                            .and_then(|u| {
                                u.query_pairs()
                                    .find(|(k, _)| k == "dn")
                                    .map(|(_, v)| v.into_owned())
                            })
                            .into_iter()
                            .collect::<Vec<_>>();
                        (
                            link.into_bytes(),
                            paths.magnet_extension.clone(),
                            true,
                            extra,
                        )
                    }
                    _ => return Err(Error::UnsupportedFeature),
                };
            let stem = handoff_stem(&name);
            output_names = observation_names(&name, &extra, &stem);
            file_stem = Some(stem);
            (bytes, extension, is_magnet)
        }
        (ProviderSettings::Pneumatic { .. }, ReleaseSource::Usenet { url, title: name }) => {
            pneumatic::validate_title(&name, paths.domain)?;
            output_names.push(handoff_stem(&name));
            title = Some(name);
            (fetch_nzb(operation, &url).await?, "nzb".to_owned(), false)
        }
        (ProviderSettings::UsenetBlackhole { .. }, ReleaseSource::Usenet { url, title: name }) => {
            naming_title(&name)?;
            let stem = handoff_stem(&name);
            output_names = observation_names(&name, &[], &stem);
            file_stem = Some(stem);
            (fetch_nzb(operation, &url).await?, "nzb".to_owned(), false)
        }
        _ => return Err(Error::ScopeConflict),
    };
    let dirs = blocking(move || paths.open(provider)).await?;
    let digest = pneumatic::digest(&payload, title.as_deref());
    let token = hash(&serde_json::to_vec(&(&target, &digest, &dirs.fingerprint)).map_err(io)?);
    let identity = SubmissionIdentity::tokenized(target, token, dirs.fingerprint, digest);
    Ok(Prepared {
        identity,
        title,
        payload,
        extension,
        is_magnet,
        file_stem,
        output_names,
    })
}

fn token(identity: &SubmissionIdentity) -> Result<&str> {
    let [id] = identity.hashes() else {
        return Err(Error::InvalidRequest);
    };
    if identity.validate_target_shape().is_err()
        || id.len() != 64
        || !id.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return Err(Error::InvalidRequest);
    }
    Ok(id)
}
/// The public handoff file name: the cleaned release title, or the legacy token stem.
fn published_name(id: &str, stem: Option<&str>, extension: &str) -> String {
    match stem {
        Some(stem) => format!("{stem}.{extension}"),
        None => format!("{id}.{extension}"),
    }
}
fn exists(dir: &File, name: &str) -> Result<bool> {
    match fs::statat(dir, name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(_) => Ok(true),
        Err(rustix::io::Errno::NOENT) => Ok(false),
        Err(e) => Err(io(e)),
    }
}
// No pathname exists during a write. Even a process kill or short write
// releases the unfinished inode without relying on Rust cleanup.
fn anonymous(dir: &File) -> Result<File> {
    fs::openat(
        dir,
        ".",
        OFlags::TMPFILE | OFlags::WRONLY | OFlags::CLOEXEC,
        Mode::RUSR | Mode::WUSR,
    )
    .map(File::from)
    .map_err(io)
}

/// Whether the service can create files in a folder, without leaving one behind.
fn writable(dir: &File, role: Role) -> Result<()> {
    use rustix::io::Errno;
    match fs::openat(
        dir,
        ".",
        OFlags::TMPFILE | OFlags::WRONLY | OFlags::CLOEXEC,
        Mode::RUSR | Mode::WUSR,
    ) {
        Ok(_) => Ok(()),
        Err(Errno::ACCESS | Errno::PERM | Errno::ROFS) => Err(Error::Folder(FolderProblem {
            role,
            cause: Cause::Denied,
        })),
        Err(e) => Err(io(e)),
    }
}

fn stage(mut file: File, data: &[u8]) -> Result<File> {
    file.write_all(data).map_err(io)?;
    file.sync_all().map_err(io)?;
    Ok(file)
}

fn install(dir: &File, name: &str, file: File) -> Result<()> {
    // linkat never replaces a competing entry, including a dangling symlink.
    let source = format!("/proc/self/fd/{}", file.as_raw_fd());
    fs::linkat(fs::CWD, source.as_str(), dir, name, AtFlags::SYMLINK_FOLLOW).map_err(
        |e| match e {
            rustix::io::Errno::EXIST => Error::ScopeConflict,
            _ => io(e),
        },
    )?;
    dir.sync_all().map_err(io)
}

fn read_private(dir: &File, name: &str, max: u64, expected: Option<(u64, u64)>) -> Result<Vec<u8>> {
    let file: File = fs::openat(
        dir,
        name,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(io)?
    .into();
    let stat = file.metadata().map_err(io)?;
    if !stat.is_file()
        // Imported pointers may be hardlinked into the library. Their entire
        // contents are authenticated against the receipt and NZB below.
        || (stat.nlink() != 1 && !name.ends_with(".strm"))
        || stat.len() > max
        || stat.mode() & 0o077 != 0
        || stat.uid() != rustix::process::geteuid().as_raw()
        || expected.is_some_and(|id| id != (stat.dev(), stat.ino()))
    {
        return Err(Error::ScopeConflict);
    }
    let mut data = Vec::with_capacity(stat.len() as usize);
    file.take(max + 1).read_to_end(&mut data).map_err(io)?;
    if data.len() as u64 != stat.len() {
        return Err(Error::Unstable);
    }
    Ok(data)
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Claim {
    identity: SubmissionIdentity,
    extension: String,
    device: u64,
    inode: u64,
    // Receipts written before title-named handoffs carry neither field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    file_stem: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    output_names: Vec<String>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Marker {
    Bound(Claim),
    // Existing finalized receipts predate the staged-inode witness.
    Legacy(SubmissionIdentity),
}

/// What a durable receipt authorizes: the journaled identity, plus the names under which
/// the finished output may appear. Legacy receipts only authorize the token directory.
pub(super) struct Receipt {
    pub(super) identity: SubmissionIdentity,
    file_stem: Option<String>,
    output_names: Vec<String>,
}

impl OpenFolders {
    fn check_locations(&self) -> Result<()> {
        for (path, pinned) in [
            (&self.paths.handoff, &self.handoff),
            (&self.paths.watch, &self.watch),
        ] {
            let current = crate::import::directory_io(Path::new(path)).map_err(io)?;
            let now = current.metadata().map_err(io)?;
            let old = pinned.metadata().map_err(io)?;
            if (now.dev(), now.ino()) != (old.dev(), old.ino())
                || now.uid() != rustix::process::geteuid().as_raw()
                || now.mode() & 0o022 != 0
            {
                return Err(Error::ScopeConflict);
            }
        }
        Ok(())
    }

    fn receipt(&self, id: &str) -> Result<Receipt> {
        let mut name = format!(".hrrdarr-{id}.receipt");
        let pending = !exists(&self.handoff, &name)?;
        if pending {
            name = format!(".hrrdarr-{id}.claim");
            if !exists(&self.handoff, &name)? {
                return Err(Error::NotFound);
            }
        }
        let data = read_private(&self.handoff, &name, MAX_RECEIPT_BYTES, None)?;
        let marker: Marker = serde_json::from_slice(&data).map_err(|_| Error::InvalidResponse)?;
        let (receipt, file_stem, output_names) = match marker {
            Marker::Bound(claim) => {
                // A kill between link and receipt rename leaves a claim. A
                // matching filename alone (or a copy of the bytes) is not proof.
                if pending && !self.paths.pneumatic {
                    if !matches!(claim.extension.as_str(), "torrent" | "nzb")
                        && !valid_magnet_extension(&format!(".{}", claim.extension))
                    {
                        return Err(Error::ScopeConflict);
                    }
                    let dest = published_name(id, claim.file_stem.as_deref(), &claim.extension);
                    if !exists(&self.handoff, &dest)? {
                        return Err(Error::NotFound);
                    }
                    let payload = read_private(
                        &self.handoff,
                        &dest,
                        super::http::MAX_BODY_BYTES as u64,
                        Some((claim.device, claim.inode)),
                    )?;
                    if hash(&payload) != claim.identity.payload_sha256() {
                        return Err(Error::ScopeConflict);
                    }
                }
                (claim.identity, claim.file_stem, claim.output_names)
            }
            Marker::Legacy(_) if pending && !self.paths.pneumatic => return Err(Error::NotFound),
            Marker::Legacy(identity) => (identity, None, Vec::new()),
        };
        // The token covers the provider and the folders as they were at the handoff. The database
        // knows its downloads by that token, so an edit of the client does not make a receipt
        // foreign, and a receipt that was made for something else never matches one of them.
        if token(&receipt)? != id
            || qb::target_domain(receipt.target())? != self.paths.domain
            || hash(
                &serde_json::to_vec(&(
                    receipt.target(),
                    receipt.payload_sha256(),
                    receipt.settings_fingerprint(),
                ))
                .map_err(io)?,
            ) != id
        {
            return Err(Error::ScopeConflict);
        }
        // A receipt is read back as authority over file names; never let one name a path.
        if let Some(stem) = &file_stem
            && (stem.is_empty()
                || stem.len() > MAX_STEM_BYTES
                || stem.contains(['/', '\\'])
                || stem.chars().any(char::is_control))
        {
            return Err(Error::ScopeConflict);
        }
        if output_names.len() > 8
            || output_names.iter().any(|n| {
                n.is_empty()
                    || n.len() > MAX_NAME_BYTES
                    || n.contains(['/', '\\'])
                    || n.chars().any(char::is_control)
            })
        {
            return Err(Error::ScopeConflict);
        }
        Ok(Receipt {
            identity: receipt,
            file_stem,
            output_names,
        })
    }
    fn publish(self, prepared: Prepared) -> Result<AddOutcome> {
        let id = token(&prepared.identity)?;
        let dir = &self.handoff;
        let receipt = format!(".hrrdarr-{id}.receipt");
        let claim = format!(".hrrdarr-{id}.claim");
        let dest = published_name(id, prepared.file_stem.as_deref(), &prepared.extension);
        if prepared.identity.settings_fingerprint() != self.fingerprint
            || self.paths.pneumatic != prepared.title.is_some()
            || self.paths.pneumatic == prepared.file_stem.is_some()
            || (!self.paths.pneumatic && prepared.output_names.is_empty())
            || pneumatic::digest(&prepared.payload, prepared.title.as_deref())
                != prepared.identity.payload_sha256()
        {
            return Err(Error::ScopeConflict);
        }
        if exists(dir, &receipt)? {
            let prior = self.receipt(id)?;
            if self.paths.pneumatic {
                self.verify_pair(id, &prior.identity, &prior.output_names)?;
            }
            return Ok(AddOutcome::AlreadyPresent {
                hash: id.to_owned(),
            });
        }
        // A format change only restricts new handoffs, never receipt observation.
        if prepared.is_magnet && !self.paths.magnets {
            return Err(Error::ScopeConflict);
        }
        if exists(dir, &claim)? {
            return Err(Error::ScopeConflict);
        }
        // Another pending handoff already reserves one of these output names; two receipts
        // must never authorize the same download's files. Observation also refuses an
        // ambiguous name, covering receipts published before this check or racing it.
        let mut reserve_budget = MAX_ENTRIES;
        let others = self.pending_receipts(
            &mut reserve_budget,
            Instant::now() + Duration::from_secs(10),
        )?;
        if others.iter().any(|other| {
            other
                .output_names
                .iter()
                .any(|name| prepared.output_names.contains(name))
        }) {
            return Ok(AddOutcome::AlreadyPresent {
                hash: id.to_owned(),
            });
        }
        // Output already on disk under an authorized name belongs to an earlier handoff.
        // Publishing would adopt it as this submission's completed data, so ask the user.
        let pointer_name = prepared
            .title
            .as_ref()
            .map(|_| pneumatic::filename(id, &prepared.output_names));
        let output_present = if let Some(name) = &pointer_name {
            exists(&self.watch, name)?
        } else {
            let mut watch_budget = MAX_ENTRIES;
            let watch = watch_listing(&self.watch, &mut watch_budget)?;
            authorized_output(
                &watch,
                id,
                &prepared.output_names,
                self.paths.domain == MediaDomain::Tv,
                &[],
            )?
            .is_some()
        };
        if output_present || exists(dir, &dest)? {
            return Ok(AddOutcome::AlreadyPresent {
                hash: id.to_owned(),
            });
        }
        // Reserve the actual inode before writing its bytes. A durable claim
        // blocks replay even if the daemon collects the job before we return.
        let file = anonymous(dir)?;
        let stat = file.metadata().map_err(io)?;
        let record = Claim {
            identity: prepared.identity,
            extension: prepared.extension.to_owned(),
            device: stat.dev(),
            inode: stat.ino(),
            file_stem: prepared.file_stem,
            output_names: prepared.output_names,
        };
        let id = token(&record.identity)?;
        let encoded = serde_json::to_vec(&record).map_err(io)?;
        install(dir, &claim, stage(anonymous(dir)?, &encoded)?)?;
        if exists(dir, &receipt)? {
            return Err(Error::ScopeConflict);
        }
        let staged = stage(file, &prepared.payload)?;
        let pointer = prepared
            .title
            .as_deref()
            .map(|title| self.stage_pointer(id, title))
            .transpose()?;
        self.check_locations()?;
        let output_present = if let Some(name) = &pointer_name {
            exists(&self.watch, name)?
        } else {
            let mut watch_budget = MAX_ENTRIES;
            let watch = watch_listing(&self.watch, &mut watch_budget)?;
            authorized_output(
                &watch,
                id,
                &record.output_names,
                self.paths.domain == MediaDomain::Tv,
                &[],
            )?
            .is_some()
        };
        if output_present {
            return Ok(AddOutcome::AlreadyPresent {
                hash: id.to_owned(),
            });
        }
        match install(dir, &dest, staged) {
            Err(Error::ScopeConflict) => {
                return Ok(AddOutcome::AlreadyPresent {
                    hash: id.to_owned(),
                });
            }
            result => result?,
        }
        if let Some((file, name)) = pointer.zip(pointer_name) {
            install(&self.watch, &name, file)?;
            self.verify_pair(id, &record.identity, &record.output_names)?;
        }
        fs::renameat_with(
            dir,
            claim.as_str(),
            dir,
            receipt.as_str(),
            RenameFlags::NOREPLACE,
        )
        .map_err(io)?;
        dir.sync_all().map_err(io)?;
        self.check_locations()?;
        Ok(AddOutcome::Observed {
            hash: id.to_owned(),
        })
    }
}
pub(super) async fn submit(
    provider: Uuid,
    settings: &ProviderSettings,
    prepared: Prepared,
) -> std::result::Result<AddOutcome, SubmissionError> {
    let result = async {
        let paths = folder(settings, qb::target_domain(prepared.identity.target())?)?;
        blocking(move || paths.open(provider)?.publish(prepared)).await
    }
    .await;
    result.map_err(|error| SubmissionError {
        error,
        definitely_not_submitted: false,
        client_retry_kind: ClientRetryKind::Other,
        client_retry_eligible: false,
    })
}
pub(super) async fn reconcile(
    provider: Uuid,
    settings: &ProviderSettings,
    identity: &SubmissionIdentity,
) -> Result<Reconciliation> {
    let id = token(identity)?.to_owned();
    let paths = folder(settings, qb::target_domain(identity.target())?)?;
    let expected = serde_json::to_vec(identity).map_err(io)?;
    let bound = identity.bound_to().map(str::to_owned);
    blocking(move || {
        let dirs = paths.open(provider)?;
        // Without the user's word, only the folders of the handoff itself confirm it.
        if bound.is_some_and(|fingerprint| fingerprint != dirs.fingerprint) {
            return Err(Error::ScopeConflict);
        }
        let recorded = match dirs.receipt(&id) {
            Err(Error::NotFound) => return Ok(Reconciliation::NotObserved),
            result => result?,
        };
        if dirs.paths.pneumatic {
            dirs.verify_pair(&id, &recorded.identity, &recorded.output_names)?;
        }
        if serde_json::to_vec(&recorded.identity).map_err(io)? != expected {
            return Err(Error::ScopeConflict);
        }
        Ok(Reconciliation::Observed { hash: id })
    })
    .await
}

fn entries(dir: &File, remaining: &mut usize) -> Result<Vec<String>> {
    let mut names = vec![];
    for entry in fs::Dir::read_from(dir).map_err(io)? {
        let entry = entry.map_err(io)?;
        let name = entry.file_name().to_str().map_err(io)?;
        if matches!(name, "." | "..") {
            continue;
        }
        *remaining = remaining.checked_sub(1).ok_or(Error::Unstable)?;
        names.push(name.to_owned());
    }
    names.sort_unstable();
    Ok(names)
}

struct WatchEntry {
    name: String,
    kind: fs::FileType,
}

/// One bounded listing of the watch folder, shared by every receipt of a refresh.
fn watch_listing(dir: &File, remaining: &mut usize) -> Result<Vec<WatchEntry>> {
    let mut listing = Vec::new();
    for name in entries(dir, remaining)? {
        let meta = fs::statat(dir, name.as_str(), AtFlags::SYMLINK_NOFOLLOW).map_err(io)?;
        listing.push(WatchEntry {
            name,
            kind: fs::FileType::from_raw_mode(meta.st_mode),
        });
    }
    Ok(listing)
}

/// The watch entry a receipt authorizes: its token directory first, else a job folder or
/// loose video file named after the handoff. A link or special file under an authorized
/// name is an error; it never becomes a partial "complete" listing. Entries claimed by
/// more than one pending receipt (`ambiguous`) authorize none of them.
fn authorized_output<'a>(
    watch: &'a [WatchEntry],
    id: &str,
    names: &[String],
    tv: bool,
    ambiguous: &[String],
) -> Result<Option<(&'a str, bool)>> {
    let mut folder: Option<&str> = None;
    let mut loose: Option<&str> = None;
    for entry in watch {
        // The original token-directory convention keeps its exact authority.
        if entry.name == id {
            if entry.kind == fs::FileType::Directory {
                return Ok(Some((&entry.name, true)));
            }
            return Err(Error::Unstable);
        }
        if names.is_empty() || ambiguous.contains(&entry.name) {
            continue;
        }
        let cleaned = clean_file_name(&entry.name);
        let video = entry.name.rsplit_once('.').is_some_and(|(stem, ext)| {
            crate::search::downloaded::scan_extension_supported(ext, tv)
                && (names.contains(&cleaned) || names.contains(&clean_file_name(stem)))
        });
        let named = names.contains(&cleaned);
        if !named && !video {
            continue;
        }
        if entry.kind == fs::FileType::Directory {
            if folder.is_none() && named {
                folder = Some(&entry.name);
            }
        } else if entry.kind == fs::FileType::RegularFile {
            if loose.is_none() && video {
                loose = Some(&entry.name);
            }
        } else {
            return Err(Error::Unstable);
        }
    }
    Ok(folder
        .map(|name| (name, true))
        .or(loose.map(|name| (name, false))))
}

/// Watch entries claimed by more than one pending receipt. Two handoffs can share a
/// content name (for example two torrents whose `info.name` is `Season 1`); one
/// download's files must never complete an unrelated submission.
fn ambiguous_entries(receipts: &[Receipt], watch: &[WatchEntry], tv: bool) -> Vec<String> {
    let mut ambiguous = Vec::new();
    for entry in watch {
        if entry.kind != fs::FileType::Directory && entry.kind != fs::FileType::RegularFile {
            continue;
        }
        let cleaned = clean_file_name(&entry.name);
        let stem = entry.name.rsplit_once('.').map(|(s, _)| clean_file_name(s));
        let video_ext = entry
            .name
            .rsplit_once('.')
            .is_some_and(|(_, ext)| crate::search::downloaded::scan_extension_supported(ext, tv));
        let mut claims = 0;
        for receipt in receipts {
            let matches = if entry.kind == fs::FileType::Directory {
                receipt.output_names.contains(&cleaned)
            } else {
                video_ext
                    && (receipt.output_names.contains(&cleaned)
                        || stem
                            .as_ref()
                            .is_some_and(|s| receipt.output_names.contains(s)))
            };
            if matches {
                claims += 1;
                if claims > 1 {
                    break;
                }
            }
        }
        if claims > 1 {
            ambiguous.push(entry.name.clone());
        }
    }
    ambiguous
}

fn partial_artifact(name: &str) -> bool {
    name.starts_with('.')
        || [".part", ".partial", ".tmp", ".!qb"]
            .iter()
            .any(|suffix| name.to_ascii_lowercase().ends_with(suffix))
}

/// Collects the regular files below a job directory, recursing through the downloader's
/// own subfolders. Links and special files are skipped, as in the import scan; they never
/// turn into partial "complete" listings.
#[allow(clippy::too_many_arguments)]
fn walk_output(
    dir: &File,
    prefix: &str,
    depth: usize,
    remaining: &mut usize,
    cutoff: i64,
    files: &mut Vec<TorrentFile>,
    size: &mut u64,
    settled: &mut bool,
) -> Result<()> {
    for name in entries(dir, remaining)? {
        if name.contains('\\') || name.chars().any(char::is_control) {
            return Err(Error::InvalidResponse);
        }
        let meta = fs::statat(dir, name.as_str(), AtFlags::SYMLINK_NOFOLLOW).map_err(io)?;
        let kind = fs::FileType::from_raw_mode(meta.st_mode);
        let relative = if prefix.is_empty() {
            name.clone()
        } else {
            format!("{prefix}/{name}")
        };
        if kind == fs::FileType::Directory {
            // An import that moves a file out leaves its own folder here, now empty.
            if name.starts_with(".hrrdarr-move-") {
                continue;
            }
            if depth + 1 >= MAX_OUTPUT_DEPTH {
                return Err(Error::InvalidResponse);
            }
            let sub: File = fs::openat(
                dir,
                name.as_str(),
                OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::DIRECTORY | OFlags::CLOEXEC,
                Mode::empty(),
            )
            .map_err(io)?
            .into();
            // A change inside an existing subfolder only touches that folder's timestamps;
            // an old multiply linked file moved into it must still start the wait again.
            let sub_meta = sub.metadata().map_err(io)?;
            if sub_meta.ctime().max(sub_meta.mtime()) > cutoff {
                *settled = false;
            }
            walk_output(
                &sub,
                &relative,
                depth + 1,
                remaining,
                cutoff,
                files,
                size,
                settled,
            )?;
            continue;
        }
        if kind != fs::FileType::RegularFile {
            continue;
        }
        if files.len() >= 2048 {
            return Err(Error::InvalidResponse);
        }
        let bytes = u64::try_from(meta.st_size).map_err(io)?;
        *size = size
            .checked_add(bytes)
            .filter(|v| *v <= MAX_FILE_BYTES)
            .ok_or(Error::InvalidResponse)?;
        // Importing with a hardlink adds a link to this file and changes its ctime, but not its
        // contents or its mtime. Without a second link, a new ctime means that it was rewritten.
        let changed = if meta.st_nlink > 1 {
            meta.st_mtime
        } else {
            meta.st_ctime.max(meta.st_mtime)
        };
        if bytes == 0 || i128::from(changed) > i128::from(cutoff) || partial_artifact(&name) {
            *settled = false;
        }
        files.push(TorrentFile {
            index: files.len() as u32,
            name: relative,
            size_bytes: bytes,
            progress: 1.0,
            priority: 1,
        });
    }
    Ok(())
}

impl OpenFolders {
    /// Every durable receipt of this handoff folder, in name order, bounded like a refresh.
    fn pending_receipts(&self, remaining: &mut usize, deadline: Instant) -> Result<Vec<Receipt>> {
        let mut receipts = Vec::new();
        for name in entries(&self.handoff, remaining)? {
            if Instant::now() >= deadline {
                return Err(Error::Unstable);
            }
            let Some(stem) = name.strip_prefix(".hrrdarr-") else {
                continue;
            };
            let id = if let Some(id) = stem.strip_suffix(".receipt") {
                id
            } else if let Some(id) = stem.strip_suffix(".claim") {
                if exists(&self.handoff, &format!(".hrrdarr-{id}.receipt"))? {
                    continue;
                }
                id
            } else {
                continue;
            };
            if receipts.len() >= MAX_OUTPUTS {
                return Err(Error::Unstable);
            }
            match self.receipt(id) {
                Err(Error::NotFound) if name.ends_with(".claim") => continue,
                Ok(receipt)
                    if self.paths.pneumatic
                        && name.ends_with(".claim")
                        && !exists(
                            &self.watch,
                            &pneumatic::filename(id, &receipt.output_names),
                        )? =>
                {
                    continue;
                }
                result => receipts.push(result?),
            }
        }
        Ok(receipts)
    }

    // A durable receipt authorizes completed data under its token directory (the original
    // convention) or under a name the downloader took from the handoff: a job folder named
    // after the torrent or NZB, or a loose video file. The reference lists every folder and
    // loose video file in the watch folder; matching by name keeps the receipt the authority.
    fn inspect(
        &self,
        receipt: &Receipt,
        watch: &[WatchEntry],
        ambiguous: &[String],
        remaining: &mut usize,
        now: i64,
    ) -> Result<DownloadDetails> {
        let id = token(&receipt.identity)?;
        if self.paths.pneumatic {
            return self.pneumatic_details(id, receipt);
        }
        let cutoff = now - i64::from(GRACE_SECONDS);
        let chosen = authorized_output(
            watch,
            id,
            &receipt.output_names,
            self.paths.domain == MediaDomain::Tv,
            ambiguous,
        )?;
        let mut files = Vec::new();
        let mut size = 0u64;
        let mut settled = false;
        let mut own_folder = true;
        let mut save_path = format!(
            "{}/{}",
            self.paths.watch,
            receipt.file_stem.as_deref().unwrap_or(id)
        );
        let mut name = receipt
            .file_stem
            .clone()
            .unwrap_or_else(|| format!("Blackhole {}", &id[..12]));
        if let Some((entry, true)) = chosen {
            let dir: File = fs::openat(
                &self.watch,
                entry,
                OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::DIRECTORY | OFlags::CLOEXEC,
                Mode::empty(),
            )
            .map_err(io)?
            .into();
            let before = dir.metadata().map_err(io)?;
            settled = before.ctime().max(before.mtime()) <= cutoff;
            walk_output(
                &dir,
                "",
                0,
                remaining,
                cutoff,
                &mut files,
                &mut size,
                &mut settled,
            )?;
            let after = dir.metadata().map_err(io)?;
            let current = fs::statat(&self.watch, entry, AtFlags::SYMLINK_NOFOLLOW).map_err(io)?;
            if current.st_ino != after.ino() || current.st_dev != after.dev() {
                return Err(Error::Unstable);
            }
            if (before.ctime(), before.ctime_nsec()) != (after.ctime(), after.ctime_nsec()) {
                return Err(Error::Unstable);
            }
            settled &= !files.is_empty();
            save_path = format!("{}/{}", self.paths.watch, entry);
            name = if entry == id {
                format!("Blackhole {}", &id[..12])
            } else {
                clean_file_name(entry)
            };
        } else if let Some((entry, false)) = chosen {
            let meta = fs::statat(&self.watch, entry, AtFlags::SYMLINK_NOFOLLOW).map_err(io)?;
            let bytes = u64::try_from(meta.st_size).map_err(io)?;
            if bytes > MAX_FILE_BYTES {
                return Err(Error::InvalidResponse);
            }
            let changed = if meta.st_nlink > 1 {
                meta.st_mtime
            } else {
                meta.st_ctime.max(meta.st_mtime)
            };
            settled =
                bytes > 0 && i128::from(changed) <= i128::from(cutoff) && !partial_artifact(entry);
            size = bytes;
            files.push(TorrentFile {
                index: 0,
                name: entry.to_owned(),
                size_bytes: bytes,
                progress: 1.0,
                priority: 1,
            });
            // A loose file shares the watch folder with other downloads; the scan takes only it.
            save_path = self.paths.watch.clone();
            own_folder = false;
            name = clean_file_name(entry);
        }
        if !settled {
            files.clear();
        }
        let item = DownloadItem {
            hash: id.to_owned(),
            domain: self.paths.domain,
            name,
            category: self.paths.category.clone(),
            status: if settled {
                DownloadStatus::Completed
            } else {
                DownloadStatus::Queued
            },
            diagnostic: None,
            message: None,
            progress: if settled { 1.0 } else { 0.0 },
            size_bytes: size,
            remaining_bytes: settled.then_some(0),
            download_bytes_per_second: 0,
            upload_bytes_per_second: 0,
            eta_seconds: settled.then_some(0),
            ratio: 0.0,
            seeding_seconds: None,
            cleanup_ready: false,
            completed: settled,
        };
        Ok(DownloadDetails {
            item,
            save_path,
            files,
            own_folder,
        })
    }
}

pub(super) async fn details(
    provider: Uuid,
    settings: &ProviderSettings,
    target: &MediaTarget,
    id: &str,
) -> Result<DownloadDetails> {
    if id.len() != 64 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(Error::InvalidRequest);
    }
    let paths = folder(settings, qb::target_domain(target)?)?;
    let key = serde_json::to_vec(target).map_err(io)?;
    let id = id.to_owned();
    blocking(move || {
        let dirs = paths.open(provider)?;
        let receipt = dirs.receipt(&id)?;
        if serde_json::to_vec(receipt.identity.target()).map_err(io)? != key {
            return Err(Error::ScopeConflict);
        }
        let mut remaining = MAX_ENTRIES;
        let watch = watch_listing(&dirs.watch, &mut remaining)?;
        let receipts =
            dirs.pending_receipts(&mut remaining, Instant::now() + Duration::from_secs(10))?;
        let ambiguous = ambiguous_entries(&receipts, &watch, dirs.paths.domain == MediaDomain::Tv);
        dirs.inspect(
            &receipt,
            &watch,
            &ambiguous,
            &mut remaining,
            chrono::Utc::now().timestamp(),
        )
    })
    .await
}

pub(super) async fn refresh(
    provider: Uuid,
    settings: &ProviderSettings,
    domain: MediaDomain,
) -> Result<Vec<DownloadItem>> {
    let paths = folder(settings, domain)?;
    blocking(move || {
        let dirs = paths.open(provider)?;
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut remaining = MAX_ENTRIES;
        let receipts = dirs.pending_receipts(&mut remaining, deadline)?;
        let watch = watch_listing(&dirs.watch, &mut remaining)?;
        let ambiguous = ambiguous_entries(&receipts, &watch, dirs.paths.domain == MediaDomain::Tv);
        let mut items = vec![];
        for receipt in &receipts {
            if Instant::now() >= deadline {
                return Err(Error::Unstable);
            }
            items.push(
                dirs.inspect(
                    receipt,
                    &watch,
                    &ambiguous,
                    &mut remaining,
                    chrono::Utc::now().timestamp(),
                )?
                .item,
            );
        }
        Ok(items)
    })
    .await
}

pub async fn query(
    provider: Uuid,
    settings: &ProviderSettings,
    input: &DownloadQuery,
) -> Result<DownloadPage> {
    if !(1..=500).contains(&input.limit) || input.imported || input.offset > i32::MAX as u32 {
        return Err(Error::InvalidRequest);
    }
    let items = refresh(provider, settings, input.domain).await?;
    let next = input.offset + input.limit;
    let next_offset = (next < items.len() as u32).then_some(next);
    Ok(DownloadPage {
        domain: input.domain,
        offset: input.offset,
        limit: input.limit,
        next_offset,
        items: items
            .into_iter()
            .skip(input.offset as usize)
            .take(input.limit as usize)
            .collect(),
    })
}

#[cfg(test)]
#[path = "../../tests/support/watch_folder_interrupt.rs"]
mod interruption;

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    struct Scratch(std::path::PathBuf);
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[tokio::test]
    async fn torrent_pickup_before_ack_and_read_only_stability() {
        let root =
            Scratch(std::env::temp_dir().join(format!("hrrdarr-torrent-{}", Uuid::new_v4())));
        for parent in ["in", "out"] {
            let path = root.0.join(parent).join("tv");
            std::fs::create_dir_all(&path).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        let settings:ProviderSettings=serde_json::from_value(serde_json::json!({
            "implementation":"torrentblackhole","handoff_folder":root.0.join("in"),"watch_folder":root.0.join("out"),
            "tv":{"category":"tv"},"movies":null,"save_magnet_files":false
        })).unwrap();
        let provider = Uuid::new_v4();
        let client = super::super::http::HttpClient::new().unwrap();
        let operation = client.operation(provider).unwrap();
        let metainfo=b"d4:infod6:lengthi1e4:name5:x.mkv12:piece lengthi16384e6:pieces20:01234567890123456789ee";
        let title = "Harbor.S01E01.1080p.WEB-DL";
        let source = || ReleaseSource::Torrent {
            source: AddSource::Torrent {
                filename: "ignored.torrent".into(),
                bytes: metainfo.to_vec(),
            },
            options: Default::default(),
            title: title.into(),
        };
        let target = || MediaTarget::Episode(1);
        let prepared = prepare_source(provider, &operation, &settings, target(), source())
            .await
            .unwrap();
        let id = token(&prepared.identity).unwrap().to_owned();
        let journal = serde_json::to_vec(&prepared.identity).unwrap();
        // Drop the reply as though submission timed out immediately after publication.
        let _ = submit(provider, &settings, prepared).await.unwrap();
        let handoff = root.0.join("in/tv").join(format!("{title}.torrent"));
        assert_eq!(std::fs::read(&handoff).unwrap(), metainfo);
        std::fs::remove_file(&handoff).unwrap();
        let identity = serde_json::from_slice(&journal).unwrap();
        // A format preference must not hide an earlier pickup or cause resubmission.
        let mut settings = settings;
        let ProviderSettings::TorrentBlackhole {
            save_magnet_files, ..
        } = &mut settings
        else {
            unreachable!()
        };
        *save_magnet_files = true;
        assert_eq!(
            refresh(provider, &settings, MediaDomain::Tv)
                .await
                .unwrap()
                .len(),
            1
        );
        assert_eq!(
            reconcile(provider, &settings, &identity).await.unwrap(),
            Reconciliation::Observed { hash: id.clone() }
        );
        let retry = prepare_source(provider, &operation, &settings, target(), source())
            .await
            .unwrap();
        assert_eq!(
            submit(provider, &settings, retry).await.unwrap(),
            AddOutcome::AlreadyPresent { hash: id.clone() }
        );
        assert!(!handoff.exists());
        assert!(
            details(provider, &settings, &MediaTarget::Episode(2), &id)
                .await
                .is_err()
        );
        assert!(
            reconcile(Uuid::new_v4(), &settings, &identity)
                .await
                .is_err()
        );

        // Revoking opt-in after preparation still prevents a new magnet handoff.
        let magnet = prepare_source(
            provider,
            &operation,
            &settings,
            target(),
            ReleaseSource::Torrent {
                source: AddSource::Magnet(format!("magnet:?xt=urn:btih:{}", "a".repeat(40))),
                options: Default::default(),
                title: title.into(),
            },
        )
        .await
        .unwrap();
        let path = root.0.join("in/tv").join(format!("{title}.magnet"));
        if let ProviderSettings::TorrentBlackhole {
            save_magnet_files, ..
        } = &mut settings
        {
            *save_magnet_files = false;
        }
        assert!(submit(provider, &settings, magnet).await.is_err());
        assert!(!path.exists());
        assert_eq!(
            refresh(provider, &settings, MediaDomain::Tv)
                .await
                .unwrap()
                .len(),
            1
        );

        let output = root.0.join("out/tv").join(&id);
        std::fs::create_dir(&output).unwrap();
        std::fs::set_permissions(&output, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::write(output.join("x.mkv"), b"x").unwrap();
        std::fs::set_permissions(output.join("x.mkv"), std::fs::Permissions::from_mode(0o600))
            .unwrap();
        // The folder of an import that moved a file out does not stop the client from being read.
        let moved = output.join(".hrrdarr-move-1");
        std::fs::create_dir(&moved).unwrap();
        let listed = refresh(provider, &settings, MediaDomain::Tv).await.unwrap();
        assert_eq!(listed.len(), 1);
        std::fs::remove_dir(&moved).unwrap();
        let dirs = folder(&settings, MediaDomain::Tv)
            .unwrap()
            .open(provider)
            .unwrap();
        let mut budget = MAX_ENTRIES;
        let inspect = |dirs: &OpenFolders, budget: &mut usize, at: i64| {
            let receipt = dirs.receipt(&id).unwrap();
            let watch = watch_listing(&dirs.watch, budget).unwrap();
            dirs.inspect(&receipt, &watch, &[], budget, at).unwrap()
        };
        let now = output.metadata().unwrap().ctime();
        let settled = now + i64::from(GRACE_SECONDS) + 1;
        assert!(!inspect(&dirs, &mut budget, now).item.completed);
        let ready = inspect(&dirs, &mut budget, settled);
        assert!(ready.item.completed);
        assert_eq!(ready.files[0].name, "x.mkv");
        std::thread::sleep(Duration::from_millis(1100));
        let modified = std::time::UNIX_EPOCH + Duration::from_secs(now as u64);
        std::fs::File::options()
            .write(true)
            .open(output.join("x.mkv"))
            .unwrap()
            .set_modified(modified)
            .unwrap();
        // A rewrite that restores the old modification time still starts the wait again.
        let rewritten = inspect(&dirs, &mut budget, settled - 1);
        assert!(!rewritten.item.completed);
        // An import that links the file into the library, even just now, leaves it complete.
        std::fs::hard_link(output.join("x.mkv"), root.0.join("library.mkv")).unwrap();
        assert!(output.join("x.mkv").metadata().unwrap().ctime() > now);
        let linked = inspect(&dirs, &mut budget, settled - 1);
        assert!(linked.item.completed);
        std::fs::remove_file(root.0.join("library.mkv")).unwrap();
        std::fs::write(output.join("active.part"), b"unfinished").unwrap();
        std::fs::set_permissions(
            output.join("active.part"),
            std::fs::Permissions::from_mode(0o600),
        )
        .unwrap();
        assert!(!inspect(&dirs, &mut budget, settled).item.completed);
        std::fs::rename(root.0.join("out/tv"), root.0.join("out/original")).unwrap();
        std::fs::create_dir(root.0.join("out/tv")).unwrap();
        assert!(reconcile(provider, &settings, &identity).await.is_err());
    }

    /// #644: a torrent client names the finished job after the torrent, not after the receipt
    /// token. The handoff carries the release title, and the watch scan matches folders and
    /// loose video files by name, including nested folders and group-writable files.
    #[tokio::test]
    async fn output_named_after_the_torrent_is_found_and_listed() {
        let root = Scratch(std::env::temp_dir().join(format!("hrrdarr-named-{}", Uuid::new_v4())));
        for parent in ["in", "out"] {
            for category in ["tv", "movies"] {
                let path = root.0.join(parent).join(category);
                std::fs::create_dir_all(&path).unwrap();
                std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
            }
        }
        let settings: ProviderSettings = serde_json::from_value(serde_json::json!({
            "implementation":"torrentblackhole","handoff_folder":root.0.join("in"),"watch_folder":root.0.join("out"),
            "tv":{"category":"tv"},"movies":{"category":"movies"},"save_magnet_files":false
        }))
        .unwrap();
        let provider = Uuid::new_v4();
        let client = super::super::http::HttpClient::new().unwrap();
        let operation = client.operation(provider).unwrap();
        // A multi-file torrent: the client creates a folder named after the content name.
        let metainfo = b"d4:infod5:filesld6:lengthi1e4:pathl8:subs.srteed6:lengthi2e4:pathl10:Harbor.mkveee4:name26:Harbor.S01E01.1080p.WEB-DL12:piece lengthi16384e6:pieces20:01234567890123456789ee";
        let prepared = prepare_source(
            provider,
            &operation,
            &settings,
            MediaTarget::Episode(1),
            ReleaseSource::Torrent {
                source: AddSource::Torrent {
                    filename: "ignored.torrent".into(),
                    bytes: metainfo.to_vec(),
                },
                options: Default::default(),
                title: "Harbor.S01E01.1080p.WEB-DL".into(),
            },
        )
        .await
        .unwrap();
        let id = token(&prepared.identity).unwrap().to_owned();
        submit(provider, &settings, prepared).await.unwrap();
        let handoff = root.0.join("in/tv/Harbor.S01E01.1080p.WEB-DL.torrent");
        assert!(handoff.is_file());
        std::fs::remove_file(&handoff).unwrap();

        let watch = root.0.join("out/tv");
        let job = watch.join("Harbor.S01E01.1080p.WEB-DL");
        std::fs::create_dir(&job).unwrap();
        std::fs::set_permissions(&job, std::fs::Permissions::from_mode(0o775)).unwrap();
        std::fs::create_dir(job.join("Subs")).unwrap();
        std::fs::write(job.join("Harbor.mkv"), b"aa").unwrap();
        std::fs::write(job.join("Subs/subs.srt"), b"s").unwrap();
        // The downloader's umask leaves group-writable files; they must not fail the queue.
        for path in [job.join("Harbor.mkv"), job.join("Subs/subs.srt")] {
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o664)).unwrap();
        }
        // A folder of another program is never listed.
        std::fs::create_dir(watch.join("Unrelated.Show")).unwrap();
        std::fs::write(watch.join("Unrelated.Show/other.mkv"), b"z").unwrap();

        let listed = refresh(provider, &settings, MediaDomain::Tv).await.unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].hash, id);
        assert_eq!(listed[0].name, "Harbor.S01E01.1080p.WEB-DL");
        let dirs = folder(&settings, MediaDomain::Tv)
            .unwrap()
            .open(provider)
            .unwrap();
        let receipt = dirs.receipt(&id).unwrap();
        let mut budget = MAX_ENTRIES;
        let listing = watch_listing(&dirs.watch, &mut budget).unwrap();
        let now = job.metadata().unwrap().ctime();
        let at = now + i64::from(GRACE_SECONDS) + 1;
        let ready = dirs
            .inspect(&receipt, &listing, &[], &mut budget, at)
            .unwrap();
        assert!(ready.item.completed);
        assert_eq!(ready.save_path, job.to_str().unwrap());
        assert!(ready.own_folder);
        let names: Vec<_> = ready.files.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, ["Harbor.mkv", "Subs/subs.srt"]);

        // A single-file torrent finishes as a loose video file named after the content name.
        let single = b"d4:infod6:lengthi2e4:name14:Movie.2020.mkv12:piece lengthi16384e6:pieces20:01234567890123456789ee";
        let prepared = prepare_source(
            provider,
            &operation,
            &settings,
            MediaTarget::Movie(1),
            ReleaseSource::Torrent {
                source: AddSource::Torrent {
                    filename: "ignored.torrent".into(),
                    bytes: single.to_vec(),
                },
                options: Default::default(),
                title: "Movie.2020.1080p.WEB-DL".into(),
            },
        )
        .await
        .unwrap();
        let movie_id = token(&prepared.identity).unwrap().to_owned();
        submit(provider, &settings, prepared).await.unwrap();
        std::fs::remove_file(root.0.join("in/movies/Movie.2020.1080p.WEB-DL.torrent")).unwrap();
        let loose = root.0.join("out/movies/Movie.2020.mkv");
        std::fs::write(&loose, b"mm").unwrap();
        std::fs::set_permissions(&loose, std::fs::Permissions::from_mode(0o664)).unwrap();
        let dirs = folder(&settings, MediaDomain::Movies)
            .unwrap()
            .open(provider)
            .unwrap();
        let receipt = dirs.receipt(&movie_id).unwrap();
        let mut budget = MAX_ENTRIES;
        let listing = watch_listing(&dirs.watch, &mut budget).unwrap();
        let at = loose.metadata().unwrap().ctime() + i64::from(GRACE_SECONDS) + 1;
        let ready = dirs
            .inspect(&receipt, &listing, &[], &mut budget, at)
            .unwrap();
        assert!(ready.item.completed);
        assert!(!ready.own_folder);
        assert_eq!(ready.save_path, root.0.join("out/movies").to_str().unwrap());
        assert_eq!(ready.files[0].name, "Movie.2020.mkv");
        // A loose file still awaits the grace period right after it appears.
        let fresh = dirs
            .inspect(
                &receipt,
                &listing,
                &[],
                &mut budget,
                at - i64::from(GRACE_SECONDS) - 1,
            )
            .unwrap();
        assert!(!fresh.item.completed);
    }

    /// Review of #644: output already on disk under an authorized name belongs to an earlier
    /// handoff. Publication must ask the user instead of writing a receipt that adopts it.
    #[tokio::test]
    async fn preexisting_named_output_is_not_adopted_by_a_new_handoff() {
        let root = Scratch(std::env::temp_dir().join(format!("hrrdarr-pre-{}", Uuid::new_v4())));
        for parent in ["in", "out"] {
            let path = root.0.join(parent).join("tv");
            std::fs::create_dir_all(&path).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        let settings: ProviderSettings = serde_json::from_value(serde_json::json!({
            "implementation":"torrentblackhole","handoff_folder":root.0.join("in"),"watch_folder":root.0.join("out"),
            "tv":{"category":"tv"},"movies":null,"save_magnet_files":false
        }))
        .unwrap();
        let provider = Uuid::new_v4();
        let client = super::super::http::HttpClient::new().unwrap();
        let operation = client.operation(provider).unwrap();
        let metainfo = b"d4:infod6:lengthi1e4:name26:Harbor.S01E01.1080p.WEB-DL12:piece lengthi16384e6:pieces20:01234567890123456789ee";
        let source = || ReleaseSource::Torrent {
            source: AddSource::Torrent {
                filename: "ignored.torrent".into(),
                bytes: metainfo.to_vec(),
            },
            options: Default::default(),
            title: "Harbor.S01E01.1080p.WEB-DL".into(),
        };
        // A settled folder named after the torrent is already in the watch folder.
        let job = root.0.join("out/tv/Harbor.S01E01.1080p.WEB-DL");
        std::fs::create_dir(&job).unwrap();
        std::fs::write(job.join("old.mkv"), b"stale").unwrap();
        let prepared = prepare_source(
            provider,
            &operation,
            &settings,
            MediaTarget::Episode(1),
            source(),
        )
        .await
        .unwrap();
        let id = token(&prepared.identity).unwrap().to_owned();
        assert_eq!(
            submit(provider, &settings, prepared).await.unwrap(),
            AddOutcome::AlreadyPresent { hash: id.clone() }
        );
        // No receipt, claim or request file was written; the stale media is untouched.
        assert_eq!(std::fs::read_dir(root.0.join("in/tv")).unwrap().count(), 0);
        assert_eq!(std::fs::read(job.join("old.mkv")).unwrap(), b"stale");
        assert!(
            refresh(provider, &settings, MediaDomain::Tv)
                .await
                .unwrap()
                .is_empty()
        );
        // The same holds for a loose video file named after a single-file torrent.
        std::fs::remove_dir_all(&job).unwrap();
        let single = b"d4:infod6:lengthi1e4:name10:Harbor.mkv12:piece lengthi16384e6:pieces20:01234567890123456789ee";
        let prepared = prepare_source(
            provider,
            &operation,
            &settings,
            MediaTarget::Episode(1),
            ReleaseSource::Torrent {
                source: AddSource::Torrent {
                    filename: "ignored.torrent".into(),
                    bytes: single.to_vec(),
                },
                options: Default::default(),
                title: "Harbor.S01E01.1080p.WEB-DL".into(),
            },
        )
        .await
        .unwrap();
        let loose = root.0.join("out/tv/Harbor.mkv");
        std::fs::write(&loose, b"stale").unwrap();
        assert!(matches!(
            submit(provider, &settings, prepared).await.unwrap(),
            AddOutcome::AlreadyPresent { .. }
        ));
        assert_eq!(std::fs::read_dir(root.0.join("in/tv")).unwrap().count(), 0);
        assert_eq!(std::fs::read(&loose).unwrap(), b"stale");
    }

    /// Review of #644: a change inside an existing subfolder only touches that folder's
    /// timestamps, so the grace period must apply to every traversed directory.
    #[tokio::test]
    async fn a_nested_folder_change_restarts_the_wait() {
        let root = Scratch(std::env::temp_dir().join(format!("hrrdarr-nest-{}", Uuid::new_v4())));
        for parent in ["in", "out"] {
            let path = root.0.join(parent).join("tv");
            std::fs::create_dir_all(&path).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        let settings: ProviderSettings = serde_json::from_value(serde_json::json!({
            "implementation":"torrentblackhole","handoff_folder":root.0.join("in"),"watch_folder":root.0.join("out"),
            "tv":{"category":"tv"},"movies":null,"save_magnet_files":false
        }))
        .unwrap();
        let provider = Uuid::new_v4();
        let client = super::super::http::HttpClient::new().unwrap();
        let operation = client.operation(provider).unwrap();
        let metainfo = b"d4:infod6:lengthi1e4:name26:Harbor.S01E01.1080p.WEB-DL12:piece lengthi16384e6:pieces20:01234567890123456789ee";
        let prepared = prepare_source(
            provider,
            &operation,
            &settings,
            MediaTarget::Episode(1),
            ReleaseSource::Torrent {
                source: AddSource::Torrent {
                    filename: "ignored.torrent".into(),
                    bytes: metainfo.to_vec(),
                },
                options: Default::default(),
                title: "Harbor.S01E01.1080p.WEB-DL".into(),
            },
        )
        .await
        .unwrap();
        let id = token(&prepared.identity).unwrap().to_owned();
        submit(provider, &settings, prepared).await.unwrap();
        std::fs::remove_file(root.0.join("in/tv/Harbor.S01E01.1080p.WEB-DL.torrent")).unwrap();
        let job = root.0.join("out/tv/Harbor.S01E01.1080p.WEB-DL");
        std::fs::create_dir(&job).unwrap();
        std::fs::create_dir(job.join("Subs")).unwrap();
        std::fs::write(job.join("Harbor.mkv"), b"aa").unwrap();
        let dirs = folder(&settings, MediaDomain::Tv)
            .unwrap()
            .open(provider)
            .unwrap();
        let receipt = dirs.receipt(&id).unwrap();
        let mut budget = MAX_ENTRIES;
        let listing = watch_listing(&dirs.watch, &mut budget).unwrap();
        let now = job.metadata().unwrap().ctime();
        let at = now + i64::from(GRACE_SECONDS) + 1;
        assert!(
            dirs.inspect(&receipt, &listing, &[], &mut budget, at)
                .unwrap()
                .item
                .completed
        );
        // An old, multiply linked file moved into the existing subfolder: the file's own
        // mtime is old and the job folder is unchanged, but the subfolder just changed.
        let outside = root.0.join("old.mkv");
        std::fs::write(&outside, b"mm").unwrap();
        std::fs::hard_link(&outside, root.0.join("link.mkv")).unwrap();
        let old = std::time::UNIX_EPOCH + Duration::from_secs((now - 3600) as u64);
        std::fs::File::options()
            .write(true)
            .open(&outside)
            .unwrap()
            .set_modified(old)
            .unwrap();
        // Let the move land past the job folder's own settling cutoff.
        std::thread::sleep(Duration::from_millis(2200));
        std::fs::rename(&outside, job.join("Subs/old.mkv")).unwrap();
        let changed = dirs
            .inspect(&receipt, &listing, &[], &mut budget, at)
            .unwrap();
        assert!(!changed.item.completed);
    }

    /// Review of #644: two torrents can share a content name (`Season 1`). The second
    /// handoff is refused while the first reserves the name, and even if two receipts
    /// coexist, the shared output completes neither of them.
    #[tokio::test]
    async fn overlapping_output_names_reserve_and_never_double_complete() {
        let root = Scratch(std::env::temp_dir().join(format!("hrrdarr-dup-{}", Uuid::new_v4())));
        for parent in ["in", "out"] {
            let path = root.0.join(parent).join("tv");
            std::fs::create_dir_all(&path).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        let settings: ProviderSettings = serde_json::from_value(serde_json::json!({
            "implementation":"torrentblackhole","handoff_folder":root.0.join("in"),"watch_folder":root.0.join("out"),
            "tv":{"category":"tv"},"movies":null,"save_magnet_files":false
        }))
        .unwrap();
        let provider = Uuid::new_v4();
        let client = super::super::http::HttpClient::new().unwrap();
        let operation = client.operation(provider).unwrap();
        let metainfo = b"d4:infod6:lengthi1e4:name8:Season 112:piece lengthi16384e6:pieces20:01234567890123456789ee";
        let prepare = |title: &str| {
            prepare_source(
                provider,
                &operation,
                &settings,
                MediaTarget::Episode(1),
                ReleaseSource::Torrent {
                    source: AddSource::Torrent {
                        filename: "ignored.torrent".into(),
                        bytes: metainfo.to_vec(),
                    },
                    options: Default::default(),
                    title: title.into(),
                },
            )
        };
        let first = prepare("Show.A.S01E01.1080p.WEB-DL").await.unwrap();
        let id = token(&first.identity).unwrap().to_owned();
        assert_eq!(
            submit(provider, &settings, first).await.unwrap(),
            AddOutcome::Observed { hash: id.clone() }
        );
        // The second release reserves the same content name; its handoff is refused.
        let second = prepare("Show.B.S01E01.1080p.WEB-DL").await.unwrap();
        assert!(matches!(
            submit(provider, &settings, second).await.unwrap(),
            AddOutcome::AlreadyPresent { .. }
        ));
        assert_eq!(std::fs::read_dir(root.0.join("in/tv")).unwrap().count(), 2);
        // Even with two coexisting receipts (a race or an older publication), the shared
        // output authorizes neither of them.
        let second = prepare("Show.B.S01E01.1080p.WEB-DL").await.unwrap();
        let dirs = folder(&settings, MediaDomain::Tv)
            .unwrap()
            .open(provider)
            .unwrap();
        let ra = dirs.receipt(&id).unwrap();
        let rb = Receipt {
            identity: second.identity,
            file_stem: second.file_stem,
            output_names: second.output_names,
        };
        let job = root.0.join("out/tv/Season 1");
        std::fs::create_dir(&job).unwrap();
        std::fs::write(job.join("a.mkv"), b"aa").unwrap();
        let mut budget = MAX_ENTRIES;
        let listing = watch_listing(&dirs.watch, &mut budget).unwrap();
        let ambiguous = ambiguous_entries(&[ra, rb], &listing, true);
        assert_eq!(ambiguous, ["Season 1"]);
        let ra = dirs.receipt(&id).unwrap();
        let at = job.metadata().unwrap().ctime() + i64::from(GRACE_SECONDS) + 1;
        let blocked = dirs
            .inspect(&ra, &listing, &ambiguous, &mut budget, at)
            .unwrap();
        assert!(!blocked.item.completed);
        // A single receipt still completes against the same output.
        let alone = dirs.inspect(&ra, &listing, &[], &mut budget, at).unwrap();
        assert!(alone.item.completed);
    }

    #[test]
    fn file_name_cleaning_matches_the_reference_defaults() {
        assert_eq!(clean_file_name("Show: The Movie?"), "Show - The Movie!");
        assert_eq!(clean_file_name("A/B\\C<D>E|F*G\"H"), "A+B+CDEF-GH");
        assert_eq!(clean_file_name(" .dots and spaces "), "dots and spaces");
        assert_eq!(clean_file_name("Colon:Space"), "Colon-Space");
    }

    #[test]
    fn nzb_requires_actual_segment_data() {
        for bad in [
            "",
            "<html>login</html>",
            "<nzb/>",
            "<nzb><file><segments><segment/></segments></file></nzb>",
        ] {
            assert!(nzb(bad.as_bytes()).is_err());
        }
    }
}

#[cfg(test)]
mod folder_problem_tests {
    use super::*;
    use std::os::unix::fs::{PermissionsExt, symlink};

    #[tokio::test]
    async fn an_unusable_folder_is_named_instead_of_reported_as_a_changing_queue() {
        let root = std::env::temp_dir().join(format!("blackhole-folders-{}", Uuid::new_v4()));
        let private = std::fs::Permissions::from_mode(0o700);
        for folder in ["in/tv", "out/tv", "bare", "closed/tv"] {
            std::fs::create_dir_all(root.join(folder)).unwrap();
            std::fs::set_permissions(root.join(folder), private.clone()).unwrap();
        }
        std::fs::write(root.join("file"), b"").unwrap();
        symlink(root.join("out"), root.join("link")).unwrap();
        std::fs::set_permissions(
            root.join("closed/tv"),
            std::fs::Permissions::from_mode(0o500),
        )
        .unwrap();
        let mut cases = vec![
            ("in", "out", None),
            ("gone", "out", Some("handoff_folder_missing")),
            ("in", "gone", Some("watch_folder_missing")),
            ("bare", "out", Some("handoff_category_missing")),
            ("in", "bare", Some("watch_category_missing")),
            ("file", "out", Some("handoff_folder_invalid")),
            ("in", "link", Some("watch_folder_invalid")),
        ];
        if !rustix::process::geteuid().is_root() {
            cases.push(("closed", "out", Some("handoff_folder_denied")));
        }
        for kind in ["torrentblackhole", "usenetblackhole", "pneumatic"] {
            for (handoff, watch, expected) in &cases {
                let mut settings = serde_json::json!({
                    "implementation": kind,
                    "handoff_folder": root.join(handoff),
                    "watch_folder": root.join(watch),
                    "tv": {"category": "tv"},
                    "movies": null,
                });
                if kind == "torrentblackhole" {
                    settings["save_magnet_files"] = serde_json::json!(false);
                }
                let settings = serde_json::from_value(settings).unwrap();
                let code = match test(&settings).await {
                    Ok(_) => None,
                    Err(Error::Folder(problem)) => Some(problem.describe().0),
                    Err(other) => panic!("{kind} {handoff} {watch}: {other:?}"),
                };
                assert_eq!(code, *expected, "{kind} {handoff} {watch}");
            }
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn saving_creates_category_folders_but_never_the_roots() {
        let root = std::env::temp_dir().join(format!("blackhole-create-{}", Uuid::new_v4()));
        for folder in ["in", "out"] {
            std::fs::create_dir_all(root.join(folder)).unwrap();
        }
        let settings = |watch: &str| {
            serde_json::from_value(serde_json::json!({
                "implementation": "usenetblackhole",
                "handoff_folder": root.join("in"),
                "watch_folder": root.join(watch),
                "tv": {"category": "tv"},
                "movies": {"category": "films"},
            }))
            .unwrap()
        };
        create_category_folders(&settings("gone")).await;
        assert!(!root.join("gone").exists());
        // Saving again keeps folders that already exist and leaves a client that passes its test.
        for _ in 0..2 {
            create_category_folders(&settings("out")).await;
            assert!(test(&settings("out")).await.is_ok());
        }
        for folder in ["in/tv", "in/films", "out/tv", "out/films"] {
            assert!(root.join(folder).is_dir(), "{folder}");
        }
        std::fs::remove_dir_all(root).unwrap();
    }
}
