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
const MAX_RECEIPT_BYTES: u64 = 2048;
const MAX_FILE_BYTES: u64 = 9_007_199_254_740_991;

#[derive(Serialize, ts_rs::TS)]
pub struct FolderTest {
    pub read_only: bool,
    pub grace_seconds: u32,
    pub domains: Vec<MediaDomain>,
}
pub(crate) struct Prepared {
    pub(super) identity: SubmissionIdentity,
    payload: Vec<u8>,
    title: Option<String>,
    extension: &'static str,
}

pub(crate) fn overlap(a: &str, b: &str) -> bool {
    Path::new(a).starts_with(b) || Path::new(b).starts_with(a)
}
pub(super) fn validate(settings: &ProviderSettings) -> Result<()> {
    let (handoff, watch) = match settings {
        ProviderSettings::TorrentBlackhole {
            handoff_folder,
            watch_folder,
            ..
        }
        | ProviderSettings::Pneumatic {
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
    pneumatic: bool,
}
fn folder(settings: &ProviderSettings, domain: MediaDomain) -> Result<Folders> {
    settings.validate().map_err(|_| Error::InvalidRequest)?;
    let (handoff, watch, tv, movies) = match settings {
        ProviderSettings::TorrentBlackhole {
            handoff_folder,
            watch_folder,
            tv,
            movies,
            ..
        }
        | ProviderSettings::Pneumatic {
            handoff_folder,
            watch_folder,
            tv,
            movies,
        }
        | ProviderSettings::UsenetBlackhole {
            handoff_folder,
            watch_folder,
            tv,
            movies,
        } => (handoff_folder, watch_folder, tv, movies),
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
        magnets: matches!(
            settings,
            ProviderSettings::TorrentBlackhole {
                save_magnet_files: true,
                ..
            }
        ),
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
                if dirs.paths.pneumatic {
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
    Ok(FolderTest {
        read_only: !matches!(settings, ProviderSettings::Pneumatic { .. }),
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
        sorting_applies: Some(false),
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
    let (payload, extension) = match (settings, source) {
        (ProviderSettings::TorrentBlackhole { .. }, ReleaseSource::Torrent { source, options }) => {
            if !options.tags.is_empty()
                || options.ratio_limit.is_some()
                || options.seeding_minutes.is_some()
                || options.inactive_seeding_minutes.is_some()
            {
                return Err(Error::UnsupportedFeature);
            }
            match qb::resolve_source(operation, source).await?.0 {
                AddSource::Torrent { bytes, .. } => (bytes, "torrent"),
                AddSource::Magnet(link) if paths.magnets => (link.into_bytes(), "magnet"),
                _ => return Err(Error::UnsupportedFeature),
            }
        }
        (
            ProviderSettings::UsenetBlackhole { .. } | ProviderSettings::Pneumatic { .. },
            ReleaseSource::Usenet { url, title: name },
        ) => {
            if paths.pneumatic {
                pneumatic::validate_title(&name, paths.domain)?;
                title = Some(name);
            }
            let address = url::Url::parse(&url).map_err(|_| Error::InvalidRequest)?;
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
            (bytes, "nzb")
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
    })
}

fn token(identity: &SubmissionIdentity) -> Result<&str> {
    let [id] = identity.hashes() else {
        return Err(Error::InvalidRequest);
    };
    if identity.version() != 1 || id.len() != 64 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(Error::InvalidRequest);
    }
    Ok(id)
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
        || stat.nlink() != 1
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
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Marker {
    Bound(Claim),
    // Existing finalized receipts predate the staged-inode witness.
    Legacy(SubmissionIdentity),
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

    fn receipt(&self, id: &str) -> Result<SubmissionIdentity> {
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
        let receipt = match marker {
            Marker::Bound(claim) => {
                // A kill between link and receipt rename leaves a claim. A
                // matching filename alone (or a copy of the bytes) is not proof.
                if pending && !self.paths.pneumatic {
                    if !matches!(claim.extension.as_str(), "torrent" | "magnet" | "nzb") {
                        return Err(Error::ScopeConflict);
                    }
                    let dest = format!("{id}.{}", claim.extension);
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
                claim.identity
            }
            Marker::Legacy(_) if pending && !self.paths.pneumatic => return Err(Error::NotFound),
            Marker::Legacy(identity) => identity,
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
        Ok(receipt)
    }
    fn publish(self, prepared: Prepared) -> Result<AddOutcome> {
        let id = token(&prepared.identity)?;
        let dir = &self.handoff;
        let receipt = format!(".hrrdarr-{id}.receipt");
        let claim = format!(".hrrdarr-{id}.claim");
        let dest = format!("{id}.{}", prepared.extension);
        if prepared.identity.settings_fingerprint() != self.fingerprint
            || self.paths.pneumatic != prepared.title.is_some()
            || pneumatic::digest(&prepared.payload, prepared.title.as_deref())
                != prepared.identity.payload_sha256()
        {
            return Err(Error::ScopeConflict);
        }
        if exists(dir, &receipt)? {
            let prior = self.receipt(id)?;
            if self.paths.pneumatic {
                self.verify_pair(id, &prior)?;
            }
            return Ok(AddOutcome::AlreadyPresent {
                hash: id.to_owned(),
            });
        }
        // A format change only restricts new handoffs, never receipt observation.
        if prepared.extension == "magnet" && !self.paths.magnets {
            return Err(Error::ScopeConflict);
        }
        if exists(dir, &claim)? {
            return Err(Error::ScopeConflict);
        }
        if (self.paths.pneumatic && exists(&self.watch, &format!("{id}.strm"))?)
            || exists(dir, &dest)?
            || exists(&self.watch, id)?
        {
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
        if exists(&self.watch, id)? {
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
        if let Some(file) = pointer {
            install(&self.watch, &format!("{id}.strm"), file)?;
            self.verify_pair(id, &record.identity)?;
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
            dirs.verify_pair(&id, &recorded)?;
        }
        if serde_json::to_vec(&recorded).map_err(io)? != expected {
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

impl OpenFolders {
    // Only a directory with the exact receipt stem may supply completed data.
    // Unsupported trees and links never turn into partial "complete" listings.
    fn inspect(&self, id: &str, remaining: &mut usize, now: i64) -> Result<DownloadDetails> {
        if self.paths.pneumatic {
            return self.pneumatic_details(id);
        }
        let mut files = Vec::new();
        let mut size = 0u64;
        let mut settled = false;
        let cutoff = now - i64::from(GRACE_SECONDS);
        let target = format!("{}/{}", self.paths.watch, id);
        if exists(&self.watch, id)? {
            let dir: File = fs::openat(
                &self.watch,
                id,
                OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::DIRECTORY | OFlags::CLOEXEC,
                Mode::empty(),
            )
            .map_err(io)?
            .into();
            let before = dir.metadata().map_err(io)?;
            if before.uid() != rustix::process::geteuid().as_raw() || before.mode() & 0o022 != 0 {
                return Err(Error::ScopeConflict);
            }
            settled = before.ctime().max(before.mtime()) <= cutoff;
            for name in entries(&dir, remaining)? {
                if files.len() >= 2048 || name.contains('\\') || name.chars().any(char::is_control)
                {
                    return Err(Error::InvalidResponse);
                }
                let meta =
                    fs::statat(&dir, name.as_str(), AtFlags::SYMLINK_NOFOLLOW).map_err(io)?;
                let kind = fs::FileType::from_raw_mode(meta.st_mode);
                // An import that moves a file out leaves its own folder here, now empty.
                if kind == fs::FileType::Directory && name.starts_with(".hrrdarr-move-") {
                    continue;
                }
                if kind != fs::FileType::RegularFile
                    || meta.st_uid != before.uid()
                    || meta.st_mode & 0o022 != 0
                {
                    return Err(Error::ScopeConflict);
                }
                let bytes = u64::try_from(meta.st_size).map_err(io)?;
                size = size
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
                if bytes == 0
                    || i128::from(changed) > i128::from(cutoff)
                    || name.starts_with('.')
                    || [".part", ".partial", ".tmp", ".!qb"]
                        .iter()
                        .any(|suffix| name.to_ascii_lowercase().ends_with(suffix))
                {
                    settled = false
                }
                files.push(TorrentFile {
                    index: files.len() as u32,
                    name,
                    size_bytes: bytes,
                    progress: 1.0,
                    priority: 1,
                });
            }
            let after = dir.metadata().map_err(io)?;
            let current = fs::statat(&self.watch, id, AtFlags::SYMLINK_NOFOLLOW).map_err(io)?;
            if current.st_ino != after.ino() || current.st_dev != after.dev() {
                return Err(Error::Unstable);
            }
            if (before.ctime(), before.ctime_nsec()) != (after.ctime(), after.ctime_nsec()) {
                return Err(Error::Unstable);
            }
            settled &= !files.is_empty();
        }
        if !settled {
            files.clear();
        }
        let item = DownloadItem {
            hash: id.to_owned(),
            domain: self.paths.domain,
            name: format!("Blackhole {}", &id[..12]),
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
            completed: settled,
        };
        Ok(DownloadDetails {
            item,
            save_path: target,
            files,
            own_folder: true,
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
        if serde_json::to_vec(dirs.receipt(&id)?.target()).map_err(io)? != key {
            return Err(Error::ScopeConflict);
        }
        let mut remaining = MAX_ENTRIES;
        dirs.inspect(&id, &mut remaining, chrono::Utc::now().timestamp())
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
        let mut items = vec![];
        for name in entries(&dirs.handoff, &mut remaining)? {
            if Instant::now() >= deadline {
                return Err(Error::Unstable);
            }
            let Some(stem) = name.strip_prefix(".hrrdarr-") else {
                continue;
            };
            let id = if let Some(id) = stem.strip_suffix(".receipt") {
                id
            } else if let Some(id) = stem.strip_suffix(".claim") {
                if (dirs.paths.pneumatic && !exists(&dirs.watch, &format!("{id}.strm"))?)
                    || exists(&dirs.handoff, &format!(".hrrdarr-{id}.receipt"))?
                {
                    continue;
                }
                id
            } else {
                continue;
            };
            if items.len() >= MAX_OUTPUTS {
                return Err(Error::Unstable);
            }
            match dirs.receipt(id) {
                Err(Error::NotFound) if name.ends_with(".claim") => continue,
                result => result?,
            };
            items.push(
                dirs.inspect(id, &mut remaining, chrono::Utc::now().timestamp())?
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
        let source = || ReleaseSource::Torrent {
            source: AddSource::Torrent {
                filename: "ignored.torrent".into(),
                bytes: metainfo.to_vec(),
            },
            options: Default::default(),
        };
        let target = || MediaTarget::Episode(1);
        let prepared = prepare_source(provider, &operation, &settings, target(), source())
            .await
            .unwrap();
        let id = token(&prepared.identity).unwrap().to_owned();
        let journal = serde_json::to_vec(&prepared.identity).unwrap();
        // Drop the reply as though submission timed out immediately after publication.
        let _ = submit(provider, &settings, prepared).await.unwrap();
        let handoff = root.0.join("in/tv").join(format!("{id}.torrent"));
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
            },
        )
        .await
        .unwrap();
        let path = root
            .0
            .join("in/tv")
            .join(format!("{}.magnet", token(&magnet.identity).unwrap()));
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
        let now = output.metadata().unwrap().ctime();
        let settled = now + i64::from(GRACE_SECONDS) + 1;
        assert!(!dirs.inspect(&id, &mut budget, now).unwrap().item.completed);
        let ready = dirs.inspect(&id, &mut budget, settled).unwrap();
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
        let rewritten = dirs.inspect(&id, &mut budget, settled - 1).unwrap();
        assert!(!rewritten.item.completed);
        // An import that links the file into the library, even just now, leaves it complete.
        std::fs::hard_link(output.join("x.mkv"), root.0.join("library.mkv")).unwrap();
        assert!(output.join("x.mkv").metadata().unwrap().ctime() > now);
        let linked = dirs.inspect(&id, &mut budget, settled - 1).unwrap();
        assert!(linked.item.completed);
        std::fs::remove_file(root.0.join("library.mkv")).unwrap();
        std::fs::write(output.join("active.part"), b"unfinished").unwrap();
        std::fs::set_permissions(
            output.join("active.part"),
            std::fs::Permissions::from_mode(0o600),
        )
        .unwrap();
        assert!(
            !dirs
                .inspect(&id, &mut budget, settled)
                .unwrap()
                .item
                .completed
        );
        std::fs::rename(root.0.join("out/tv"), root.0.join("out/original")).unwrap();
        std::fs::create_dir(root.0.join("out/tv")).unwrap();
        assert!(reconcile(provider, &settings, &identity).await.is_err());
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
