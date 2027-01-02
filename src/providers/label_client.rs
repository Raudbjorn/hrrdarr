//! Shared engine for torrent clients that isolate TV from movies by a per-domain label
//! (category) and identify torrents by their info hash: Deluge, rTorrent, uTorrent and similar.
//!
//! Each protocol implements only [`Wire`]: connect/authenticate and version-gate, list and look up
//! torrents in a normalized shape, add, label and control. Ownership, status mapping, the
//! hash-reconciled never-double-submit flow, completed-download facts and output-root facts live
//! here once, mirroring the Transmission client. Requirements (settings that exist, label as
//! category, recent/older priority, add paused, completion detection) were inventoried from the
//! pinned Sonarr/Radarr references; nothing here translates their code.
//!
//! No scheduler, automatic mutation retry or local filesystem access happens here.
use super::{
    ClientRetryKind, Credentials, MAX_REFRESH_BYTES, ProviderSettings, TorrentLabelScope,
    TorrentQueuePriority,
    download::DownloadDetails,
    http::{HttpError, HttpOperation},
    qbittorrent::{
        self, AddOutcome, AddSource, ClientStatus, ClientStatusSnapshot, Control,
        DownloadDiagnostic, DownloadItem, DownloadPage, DownloadQuery, DownloadStatus, QbitError,
        QbitOptions, Reconciliation, RootSource, SubmissionError, SubmissionIdentity, TorrentFile,
        digest_hex, endpoint_locality, target_domain, validate_remote_path,
    },
};
use crate::{api::MediaDomain, db::MediaTarget};
use serde::Serialize;
use std::{collections::BTreeSet, future::Future};

pub mod aria2;
pub mod deluge;
pub mod downloadstation;
pub mod flood;
pub mod rtorrent;
pub mod utorrent;

pub type LabelError = QbitError;
type Result<T> = std::result::Result<T, LabelError>;

pub(crate) const MAX_LISTED_TORRENTS: usize = 8192;
pub(crate) const MAX_FILES: usize = 4096;
const MAX_DOMAIN_ITEMS: usize = 1000;
const MAX_ETA_SECONDS: u64 = 365 * 24 * 60 * 60;
const MAX_RATIO: f64 = 1_000_000.0;

/// Normalized torrent state; each wire maps its client's own state vocabulary onto this.
#[allow(dead_code)] // variants a given wire does not produce are used by other clients
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RawState {
    /// Metadata of a magnet has not been fetched yet.
    Metadata,
    Checking,
    Queued,
    Downloading,
    Stalled,
    Seeding,
    Paused,
    Error,
    Failed,
    Unknown,
}
/// One torrent as read from a client. `label` is empty when unlabelled.
#[derive(Clone, Debug)]
pub(crate) struct RawTorrent {
    /// Lowercase 40-hex v1 info hash.
    pub hash: String,
    pub name: String,
    pub label: String,
    pub save_path: String,
    pub size_bytes: u64,
    pub downloaded_bytes: u64,
    pub state: RawState,
    pub download_rate: u64,
    pub upload_rate: u64,
    pub eta_seconds: Option<u64>,
    pub ratio: f64,
    pub seeding_seconds: Option<u64>,
}
pub(crate) struct RawFile {
    /// Relative path inside the torrent's save path.
    pub path: String,
    pub size_bytes: u64,
    pub downloaded_bytes: u64,
    pub wanted: bool,
}
pub(crate) struct WireInfo {
    pub version: String,
    /// The client's default download directory; empty when the client does not report one.
    pub default_dir: String,
    /// Whether the client can hold labels at all (e.g. Deluge's Label plugin is enabled).
    pub labels_supported: bool,
}
pub(crate) struct AddRequest<'a> {
    pub scope: &'a TorrentLabelScope,
    /// The release's minimum seed ratio as a fraction (0.2 means 20%). Clients that can stop a
    /// task at a ratio use it; clients that cannot ignore it.
    pub ratio_limit: Option<f64>,
    pub seeding_minutes: Option<i64>,
    pub tags: &'a [String],
    pub source: &'a AddSource,
    pub hash: &'a str,
    pub label: &'a str,
    pub paused: bool,
    /// Move to the top of the queue after adding.
    pub first: bool,
    pub priority: TorrentQueuePriority,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AddReply {
    Added,
    /// The client already had the torrent.
    Duplicate,
}

/// Protocol side of a label client. Futures are `Send` so handlers can run them on a runtime.
pub(crate) trait Wire {
    /// Replaces configured secrets in a string that may be projected.
    fn redact(&self, value: String) -> String;
    /// Authenticates, enforces the supported version floor and reads static facts.
    fn connect(&mut self) -> impl Future<Output = Result<WireInfo>> + Send;
    /// Torrents carrying `label` (case-insensitive) when given, otherwise every torrent. A wire
    /// may over-return; the engine filters again.
    fn list(&mut self, label: Option<&str>)
    -> impl Future<Output = Result<Vec<RawTorrent>>> + Send;
    fn get(&mut self, hash: &str) -> impl Future<Output = Result<Option<RawTorrent>>> + Send;
    fn files(&mut self, hash: &str) -> impl Future<Output = Result<Vec<RawFile>>> + Send;
    /// Creates `label` if the client needs it declared first.
    fn ensure_label(&mut self, label: &str) -> impl Future<Output = Result<()>> + Send;
    /// Makes the destination the add will name exist, for clients that cannot create it. Runs
    /// before the add is dispatched, so a failure is a definite non-submission and, being
    /// idempotent, is safe to repeat on a retry.
    fn prepare_destination(
        &mut self,
        _label: &str,
        _hash: &str,
    ) -> impl Future<Output = Result<()>> + Send {
        async { Ok(()) }
    }
    /// Adds the torrent, then applies label, paused state and queue position.
    fn add(&mut self, request: &AddRequest<'_>) -> impl Future<Output = Result<AddReply>> + Send;
    fn control(&mut self, hash: &str, action: &Control) -> impl Future<Output = Result<()>> + Send;
    fn mark_imported(
        &mut self,
        _hash: &str,
        _scope: &TorrentLabelScope,
    ) -> impl Future<Output = Result<()>> + Send {
        async { Err(QbitError::UnsupportedFeature) }
    }
    fn nested_directory(&self) -> bool {
        false
    }
    fn output_root(&self, default_dir: String, scope: &TorrentLabelScope) -> String {
        scope
            .completed_directory
            .as_ref()
            .or(scope.directory.as_ref())
            .cloned()
            .unwrap_or(default_dir)
    }
    /// Repair a split add only after the journal and remote ownership checks.
    fn recover_add(
        &mut self,
        _observed: &RawTorrent,
        _scope: &TorrentLabelScope,
        _first: bool,
        _stop_ratio: Option<u32>,
    ) -> impl Future<Output = Result<()>> + Send {
        async { Err(QbitError::UnsupportedFeature) }
    }
    /// Called once after an operation, successful or not, to release a client session.
    fn finish(&mut self) -> impl Future<Output = ()> + Send {
        async {}
    }
}

#[derive(Serialize, ts_rs::TS, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum LabelTestWarning {
    /// A configured label is not declared in the client yet; the first grab creates it.
    LabelNotCreated,
}
#[derive(Serialize, ts_rs::TS, Debug)]
pub struct LabelClientTest {
    pub client_version: String,
    pub domains: Vec<MediaDomain>,
    pub warnings: Vec<LabelTestWarning>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LabelProblem {
    /// The client cannot hold labels (for example a disabled plugin), so domains cannot be isolated.
    LabelsUnavailable,
}
#[derive(Debug)]
pub struct LabelTestFailure {
    pub error: LabelError,
    pub problem: Option<LabelProblem>,
}
impl From<LabelError> for LabelTestFailure {
    fn from(error: LabelError) -> Self {
        Self {
            error,
            problem: None,
        }
    }
}

/// Retains the release payload in memory only; its identity is the journal-safe part.
pub struct PreparedTorrent {
    identity: SubmissionIdentity,
    pub(super) source: AddSource,
    first: bool,
    priority: TorrentQueuePriority,
    options: QbitOptions,
}
impl PreparedTorrent {
    pub fn identity(&self) -> &SubmissionIdentity {
        &self.identity
    }
    pub(crate) fn into_identity(self) -> SubmissionIdentity {
        self.identity
    }
}
pub struct LabelDetails {
    pub item: DownloadItem,
    pub save_path: String,
    pub files: Vec<TorrentFile>,
}
impl From<LabelDetails> for DownloadDetails {
    fn from(value: LabelDetails) -> Self {
        Self {
            item: value.item,
            save_path: value.save_path,
            files: value.files,
            own_folder: false,
        }
    }
}

fn scope(settings: &ProviderSettings, domain: MediaDomain) -> Result<&TorrentLabelScope> {
    settings.validate().map_err(|_| QbitError::InvalidRequest)?;
    settings.label_scope(domain).ok_or(QbitError::ScopeConflict)
}
/// Eligibility tags do not change remote submission behaviour; exclude them like the others.
pub(crate) fn settings_fingerprint(settings: &ProviderSettings) -> Result<String> {
    let stripped = settings
        .without_label_tags()
        .ok_or(QbitError::ScopeConflict)?;
    // Pending pre-0116 submissions hashed these fields in declaration order.
    #[derive(Serialize)]
    #[serde(tag = "implementation", rename = "tribler")]
    struct LegacyTribler {
        endpoint: String,
        tv: Option<TorrentLabelScope>,
        movies: Option<TorrentLabelScope>,
    }
    let bytes = match stripped {
        ProviderSettings::Tribler {
            endpoint,
            anonymity_level: 1,
            safe_seeding: true,
            directory: None,
            tv,
            movies,
        } => serde_json::to_vec(&LegacyTribler {
            endpoint,
            tv,
            movies,
        }),
        _ => serde_json::to_vec(&stripped),
    }
    .map_err(|_| QbitError::InvalidRequest)?;
    Ok(digest_hex(&ring::digest::SHA256, &bytes))
}
fn same_label(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}
fn rooted(path: &str) -> bool {
    path.starts_with('/')
        || path.starts_with("\\\\")
        || (path.len() >= 3
            && path.as_bytes()[0].is_ascii_alphabetic()
            && path.as_bytes()[1] == b':'
            && matches!(path.as_bytes()[2], b'/' | b'\\'))
}
pub(crate) fn valid_hash(value: &str) -> bool {
    value.len() == 40
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Maps one torrent into the shared download model. Names can carry tracker URLs with passkeys
/// in some clients, so they pass through the wire's redaction.
fn item<W: Wire>(wire: &W, torrent: &RawTorrent, domain: MediaDomain) -> Result<DownloadItem> {
    let size = torrent.size_bytes;
    let left = size.saturating_sub(torrent.downloaded_bytes);
    let data_complete = size > 0 && left == 0;
    let (status, diagnostic) = match torrent.state {
        RawState::Metadata => (DownloadStatus::Queued, Some(DownloadDiagnostic::Metadata)),
        RawState::Error => (DownloadStatus::Warning, Some(DownloadDiagnostic::Error)),
        RawState::Failed => (DownloadStatus::Failed, Some(DownloadDiagnostic::Error)),
        RawState::Checking | RawState::Queued => (DownloadStatus::Queued, None),
        RawState::Stalled if !data_complete => {
            (DownloadStatus::Warning, Some(DownloadDiagnostic::Stalled))
        }
        RawState::Paused if data_complete => (DownloadStatus::Completed, None),
        RawState::Seeding | RawState::Stalled if data_complete => (DownloadStatus::Completed, None),
        RawState::Paused => (DownloadStatus::Paused, None),
        RawState::Downloading | RawState::Seeding | RawState::Stalled => {
            (DownloadStatus::Downloading, None)
        }
        RawState::Unknown => (
            DownloadStatus::Unknown,
            Some(DownloadDiagnostic::UnknownState),
        ),
    };
    let completed = status == DownloadStatus::Completed;
    let progress = if size == 0 {
        0.0
    } else {
        (torrent.downloaded_bytes.min(size)) as f64 / size as f64
    };
    Ok(DownloadItem {
        hash: torrent.hash.clone(),
        domain,
        name: wire.redact(torrent.name.clone()),
        category: torrent.label.clone(),
        status,
        diagnostic,
        message: None,
        progress,
        size_bytes: size,
        remaining_bytes: Some(left),
        download_bytes_per_second: torrent.download_rate,
        upload_bytes_per_second: torrent.upload_rate,
        eta_seconds: if completed {
            Some(0)
        } else {
            torrent.eta_seconds.filter(|n| *n <= MAX_ETA_SECONDS)
        },
        ratio: if torrent.ratio.is_finite() && torrent.ratio > 0.0 {
            torrent.ratio.min(MAX_RATIO)
        } else {
            0.0
        },
        seeding_seconds: torrent.seeding_seconds,
        cleanup_ready: false,
        completed,
    })
}
fn checked(torrents: Vec<RawTorrent>) -> Result<Vec<RawTorrent>> {
    if torrents.len() > MAX_LISTED_TORRENTS {
        return Err(QbitError::InvalidResponse);
    }
    let mut seen = BTreeSet::new();
    for torrent in &torrents {
        if !valid_hash(&torrent.hash) || !seen.insert(torrent.hash.clone()) {
            return Err(QbitError::InvalidResponse);
        }
    }
    Ok(torrents)
}

fn matches_path(scope: &TorrentLabelScope, torrent: &RawTorrent) -> bool {
    let path = torrent.save_path.trim_end_matches(['/', '\\']);
    let same = |root: &String| path.split(['/', '\\']).eq(root.split(['/', '\\']));
    if torrent.size_bytes > 0
        && torrent.downloaded_bytes >= torrent.size_bytes
        && let Some(root) = &scope.completed_directory
    {
        return same(root);
    }
    scope.directory.as_ref().is_none_or(same)
}

fn owned_path(wire: &impl Wire, scope: &TorrentLabelScope, torrent: &RawTorrent) -> bool {
    matches_path(scope, torrent)
        || wire.nested_directory()
            && validate_remote_path(&torrent.save_path).is_ok()
            && scope.directory.as_ref().is_some_and(|root| {
                if rooted(root) {
                    super::transmission::within(&torrent.save_path, root)
                } else {
                    super::transmission::within(&torrent.save_path, &format!("/{root}"))
                }
            })
}

async fn observe<W: Wire>(
    wire: &mut W,
    settings: &ProviderSettings,
    domain: MediaDomain,
) -> Result<Vec<DownloadItem>> {
    let configured = scope(settings, domain)?;
    wire.connect().await?;
    let mut items = Vec::new();
    let filter = configured
        .imported_category
        .is_none()
        .then_some(configured.category.as_str());
    for torrent in checked(wire.list(filter).await?)? {
        if !(same_label(&torrent.label, &configured.category)
            || configured
                .imported_category
                .as_deref()
                .is_some_and(|name| same_label(name, &torrent.label)))
            || !owned_path(wire, configured, &torrent)
        {
            continue;
        }
        if items.len() == MAX_DOMAIN_ITEMS {
            return Err(HttpError::ResponseTooLarge.into());
        }
        let mut job = item(wire, &torrent, domain)?;
        job.cleanup_ready = job.completed
            && torrent.state == RawState::Paused
            && configured
                .seed_ratio_percent
                .is_some_and(|ratio| job.ratio * 100.0 >= f64::from(ratio));
        items.push(job);
    }
    Ok(items)
}
pub(crate) async fn refresh_pages_with<W: Wire>(
    operation: &HttpOperation<'_>,
    wire: &mut W,
    settings: &ProviderSettings,
    domain: MediaDomain,
) -> Result<Vec<DownloadItem>> {
    let items = observe(wire, settings, domain).await?;
    if serde_json::to_vec(&items)
        .map_err(|_| QbitError::InvalidResponse)?
        .len()
        > MAX_REFRESH_BYTES
    {
        return Err(HttpError::ResponseTooLarge.into());
    }
    operation.ensure_active()?;
    Ok(items)
}
pub(crate) async fn query_with<W: Wire>(
    operation: &HttpOperation<'_>,
    wire: &mut W,
    settings: &ProviderSettings,
    request: &DownloadQuery,
) -> Result<DownloadPage> {
    if !(1..=500).contains(&request.limit) || request.offset > i32::MAX as u32 {
        return Err(QbitError::InvalidRequest);
    }
    let configured = scope(settings, request.domain)?;
    let label = if request.imported {
        configured
            .imported_category
            .as_ref()
            .ok_or(QbitError::ScopeConflict)?
    } else {
        &configured.category
    };
    let mut all = refresh_pages_with(operation, wire, settings, request.domain).await?;
    all.retain(|item| same_label(&item.category, label));
    all.sort_by(|a, b| a.hash.cmp(&b.hash));
    let start = (request.offset as usize).min(all.len());
    let end = start.saturating_add(request.limit as usize).min(all.len());
    Ok(DownloadPage {
        domain: request.domain,
        offset: request.offset,
        limit: request.limit,
        next_offset: (end < all.len()).then_some(end as u32),
        items: all.into_iter().skip(start).take(end - start).collect(),
    })
}

/// Looks up one info hash. Present in this domain → `Some`; present under another label (or
/// unlabelled) is a visible conflict, never absence that could authorize another submission.
async fn find<W: Wire>(
    wire: &mut W,
    configured: &TorrentLabelScope,
    hash: &str,
) -> Result<Option<RawTorrent>> {
    match wire.get(hash).await? {
        None => Ok(None),
        Some(torrent) => {
            if torrent.hash != hash {
                return Err(QbitError::InvalidResponse);
            }
            if !same_label(&torrent.label, &configured.category)
                || !owned_path(wire, configured, &torrent)
            {
                return Err(QbitError::ScopeConflict);
            }
            Ok(Some(torrent))
        }
    }
}

pub(super) fn supports_priorities(settings: &ProviderSettings) -> bool {
    match settings {
        ProviderSettings::Flood { tv, movies, .. }
        | ProviderSettings::Downloadstation { tv, movies, .. } => {
            tv.iter().chain(movies).all(|s| {
                s.recent_priority == TorrentQueuePriority::Last
                    && s.older_priority == TorrentQueuePriority::Last
            })
        }
        _ => true,
    }
}

pub(crate) async fn test_with<W: Wire>(
    wire: &mut W,
    settings: &ProviderSettings,
) -> std::result::Result<LabelClientTest, LabelTestFailure> {
    settings.validate().map_err(|_| QbitError::InvalidRequest)?;
    if !supports_priorities(settings) {
        return Err(QbitError::UnsupportedFeature.into());
    }
    let info = wire.connect().await?;
    let mut domains = Vec::new();
    let mut warnings = Vec::new();
    for domain in [MediaDomain::Tv, MediaDomain::Movies] {
        let Some(configured) = settings.label_scope(domain) else {
            continue;
        };
        if !info.labels_supported {
            return Err(LabelTestFailure {
                error: QbitError::UnsupportedFeature,
                problem: Some(LabelProblem::LabelsUnavailable),
            });
        }
        // Authentication must also authorize torrent reads within this domain's label.
        let torrents = checked(wire.list(Some(&configured.category)).await?)?;
        if torrents
            .iter()
            .any(|t| same_label(&t.label, &configured.category) && t.name.is_empty())
        {
            return Err(QbitError::InvalidResponse.into());
        }
        domains.push(domain);
    }
    // Static label creation is deferred to the first grab; Test never mutates the client.
    let _ = &mut warnings;
    Ok(LabelClientTest {
        client_version: wire.redact(info.version),
        domains,
        warnings,
    })
}

/// Validates target/scope and payload, deriving the info-hash identity. Network I/O only fetches
/// a `.torrent` locator from the indexer; the download client is not contacted.
pub async fn prepare(
    operation: &HttpOperation<'_>,
    settings: &ProviderSettings,
    target: MediaTarget,
    source: AddSource,
    recent: bool,
    options: QbitOptions,
) -> Result<PreparedTorrent> {
    let domain = target_domain(&target)?;
    let configured = scope(settings, domain)?;
    if !supports_priorities(settings) {
        return Err(QbitError::UnsupportedFeature);
    }
    // Hadouken cannot configure inactive seeding time; Freebox configures a stop ratio
    // only. A release that demands more is refused here instead of being silently ignored.
    if matches!(settings, ProviderSettings::Hadouken { .. })
        && options.inactive_seeding_minutes.is_some()
    {
        return Err(QbitError::UnsupportedFeature);
    }
    if matches!(settings, ProviderSettings::Freebox { .. })
        && (options.seeding_minutes.is_some() || options.inactive_seeding_minutes.is_some())
    {
        return Err(QbitError::UnsupportedFeature);
    }
    // Flood v4.9.5 strict add-urls/add-files schemas accept no per-torrent seed-limit fields.
    if matches!(settings, ProviderSettings::Flood { .. })
        && (options.ratio_limit.is_some()
            || options.seeding_minutes.is_some()
            || options.inactive_seeding_minutes.is_some())
    {
        return Err(QbitError::UnsupportedFeature);
    }
    if options
        .ratio_limit
        .is_some_and(|n| !n.is_finite() || !(0.0..=MAX_RATIO).contains(&n))
        || options
            .seeding_minutes
            .is_some_and(|n| !(0..=i32::MAX as i64).contains(&n))
    {
        return Err(QbitError::InvalidRequest);
    }
    let (source, identities) = qbittorrent::resolve_source(operation, source).await?;
    let hash = identities
        .iter()
        .find(|id| id.len() == 40)
        .cloned()
        .ok_or(QbitError::UnsupportedFeature)?;
    let payload = match &source {
        AddSource::Magnet(value) => value.as_bytes(),
        AddSource::Torrent { bytes, .. } => bytes,
        AddSource::Url(_) => return Err(QbitError::InvalidRequest),
    };
    let priority = if recent {
        configured.recent_priority
    } else {
        configured.older_priority
    };
    let first = priority == TorrentQueuePriority::First;
    let mut identity = SubmissionIdentity::tokenized(
        target,
        hash,
        settings_fingerprint(settings)?,
        digest_hex(&ring::digest::SHA256, payload),
    );
    if matches!(settings, ProviderSettings::Freebox { .. }) {
        identity.freebox_first = Some(first);
        identity.freebox_stop_ratio = super::freebox::stop_ratio(options.ratio_limit)?;
    } else if matches!(settings, ProviderSettings::Tribler { .. }) {
        identity.tribler_first = Some(first);
    }
    Ok(PreparedTorrent {
        identity,
        source,
        first,
        priority,
        options,
    })
}
fn validate_identity(
    identity: &SubmissionIdentity,
    settings: &ProviderSettings,
) -> Result<(MediaDomain, String)> {
    let domain = identity.validate_target_shape()?;
    scope(settings, domain)?;
    let [hash] = identity.hashes() else {
        return Err(QbitError::InvalidRequest);
    };
    if !valid_hash(hash)
        || identity.payload_sha256().len() != 64
        || !identity
            .payload_sha256()
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return Err(QbitError::InvalidRequest);
    }
    if !identity.fits(&settings_fingerprint(settings)?) {
        return Err(QbitError::ScopeConflict);
    }
    Ok((domain, hash.clone()))
}
pub(crate) async fn reconcile_with<W: Wire>(
    wire: &mut W,
    settings: &ProviderSettings,
    identity: &SubmissionIdentity,
) -> Result<Reconciliation> {
    let (domain, hash) = validate_identity(identity, settings)?;
    let configured = scope(settings, domain)?;
    wire.connect().await?;
    Ok(match find(wire, configured, &hash).await? {
        Some(observed) => {
            if matches!(settings, ProviderSettings::Freebox { .. }) {
                let first = identity.freebox_first.ok_or(QbitError::MutationUnknown)?;
                wire.recover_add(&observed, configured, first, identity.freebox_stop_ratio)
                    .await?;
            } else if matches!(settings, ProviderSettings::Tribler { .. }) {
                let requires_first_fact = configured.recent_priority == TorrentQueuePriority::First
                    || configured.older_priority == TorrentQueuePriority::First;
                let first = match identity.tribler_first {
                    Some(v) => v,
                    None if requires_first_fact => return Err(QbitError::MutationUnknown),
                    None => false,
                };
                wire.recover_add(&observed, configured, first, None).await?;
            }
            Reconciliation::Observed { hash }
        }
        None => Reconciliation::NotObserved,
    })
}
fn local_submission_failure(error: QbitError) -> bool {
    matches!(
        error,
        QbitError::InvalidRequest
            | QbitError::Http(
                HttpError::InvalidRequest
                    | HttpError::LocalUnavailable { .. }
                    | HttpError::Busy
                    | HttpError::ResponseTooLarge
            )
    )
}
/// Never retried: once the add is dispatched any failure is `MutationUnknown`-class and the
/// caller must reconcile by info hash instead of submitting again.
pub(crate) async fn submit_with<W: Wire>(
    operation: &HttpOperation<'_>,
    wire: &mut W,
    settings: &ProviderSettings,
    prepared: PreparedTorrent,
) -> std::result::Result<AddOutcome, SubmissionError> {
    let mut add_started = false;
    submit_inner(operation, wire, settings, prepared, &mut add_started)
        .await
        .map_err(|error| SubmissionError {
            error,
            definitely_not_submitted: !add_started,
            client_retry_kind: match error {
                QbitError::Http(HttpError::Authentication) => ClientRetryKind::Authentication,
                QbitError::Http(HttpError::Transport | HttpError::Timeout) => {
                    ClientRetryKind::Unavailable
                }
                _ => ClientRetryKind::Other,
            },
            client_retry_eligible: !local_submission_failure(error),
        })
}
async fn submit_inner<W: Wire>(
    operation: &HttpOperation<'_>,
    wire: &mut W,
    settings: &ProviderSettings,
    prepared: PreparedTorrent,
    add_started: &mut bool,
) -> Result<AddOutcome> {
    let (domain, hash) = validate_identity(&prepared.identity, settings)?;
    let PreparedTorrent {
        identity,
        source,
        first,
        priority,
        options,
    } = prepared;
    let payload = match &source {
        AddSource::Magnet(value) => value.as_bytes(),
        AddSource::Torrent { bytes, .. } => bytes,
        AddSource::Url(_) => return Err(QbitError::InvalidRequest),
    };
    if identity.payload_sha256() != digest_hex(&ring::digest::SHA256, payload) {
        return Err(QbitError::InvalidRequest);
    }
    let configured = scope(settings, domain)?;
    let info = wire.connect().await?;
    if !info.labels_supported {
        return Err(QbitError::UnsupportedFeature);
    }
    if find(wire, configured, &hash).await?.is_some() {
        return Ok(AddOutcome::AlreadyPresent { hash });
    }
    // Declaring a label is idempotent and precedes the add, so a failure here is a definite
    // non-submission.
    wire.ensure_label(&configured.category).await?;
    wire.prepare_destination(&configured.category, &hash)
        .await?;
    operation.ensure_active()?;
    // Once add begins, even rejection-shaped failures cannot authorize another client.
    *add_started = true;
    operation.arm_add();
    let reply = wire
        .add(&AddRequest {
            scope: configured,
            ratio_limit: options.ratio_limit,
            seeding_minutes: options.seeding_minutes,
            tags: &options.tags,
            source: &source,
            hash: &hash,
            label: &configured.category,
            paused: configured.add_paused,
            first,
            priority,
        })
        .await;
    let reply = match reply {
        Ok(reply) => reply,
        Err(error @ QbitError::Http(HttpError::Authentication)) => return Err(error),
        Err(QbitError::Rejected) => {
            // The client may have refused because someone else already holds this hash under
            // another label: that is a visible conflict, anything else must be reconciled.
            return Err(match find(wire, configured, &hash).await {
                Err(QbitError::ScopeConflict) => QbitError::ScopeConflict,
                _ => QbitError::MutationUnknown,
            });
        }
        // A lost reply cannot prove that a concurrent, unlabelled job is ours.
        Err(_) => return Err(QbitError::MutationUnknown),
    };
    operation.confirming_add();
    let after = match find(wire, configured, &hash).await {
        Ok(Some(torrent)) => torrent,
        Err(QbitError::ScopeConflict) if reply == AddReply::Duplicate => {
            return Err(QbitError::ScopeConflict);
        }
        // The client said this add created nothing. An unknown outcome here would let
        // reconciliation adopt the other torrent later.
        _ if reply == AddReply::Duplicate => return Ok(AddOutcome::AlreadyPresent { hash }),
        Ok(None) => return Err(QbitError::MutationUnknown),
        Err(_) => return Err(QbitError::MutationUnknown),
    };
    if reply == AddReply::Duplicate {
        // Someone else added it between the lookup and add: never claim a torrent this call did
        // not create, but it is ours to track since it sits in this domain.
        return Ok(AddOutcome::AlreadyPresent { hash });
    }
    if configured.add_paused != (after.state == RawState::Paused) {
        return Err(QbitError::MutationUnknown);
    }
    Ok(AddOutcome::Observed { hash })
}

/// Completed-download facts for one torrent of this domain. Paths are remote; file names are
/// relative to `save_path`.
pub(crate) async fn details_with<W: Wire>(
    wire: &mut W,
    settings: &ProviderSettings,
    target: &MediaTarget,
    expected: &str,
) -> Result<LabelDetails> {
    let domain = target_domain(target)?;
    let configured = scope(settings, domain)?;
    let expected = qbittorrent::hash(expected)?;
    if !valid_hash(&expected) {
        return Err(QbitError::InvalidRequest);
    }
    wire.connect().await?;
    let torrent = find(wire, configured, &expected)
        .await?
        .ok_or(QbitError::NotFound)?;
    let item = item(wire, &torrent, domain)?;
    validate_remote_path(&torrent.save_path)?;
    if !rooted(&torrent.save_path) {
        return Err(QbitError::InvalidResponse);
    }
    let files = wire.files(&expected).await?;
    if files.len() > MAX_FILES {
        return Err(QbitError::InvalidResponse);
    }
    let mut result = Vec::with_capacity(files.len());
    for (index, file) in files.into_iter().enumerate() {
        let name = file.path.as_str();
        // Remote names remain relative; a later path mapper decides filesystem ownership.
        if name.is_empty()
            || name.len() > 4096
            || name.chars().any(char::is_control)
            || name.starts_with(['/', '\\'])
            || name.contains(':')
            || name
                .split(['/', '\\'])
                .any(|part| part.is_empty() || part == "." || part == "..")
        {
            return Err(QbitError::InvalidResponse);
        }
        let done = file.downloaded_bytes.min(file.size_bytes);
        result.push(TorrentFile {
            index: index as u32,
            // The private import path keeps the original remote name. The receipt evaluation and
            // the source-file lookup join this name to `save_path`, so a redaction marker here
            // would send the import at a file that does not exist. Redaction belongs to the
            // public projections, exactly as in the qBittorrent client.
            name: file.path,
            size_bytes: file.size_bytes,
            progress: if file.size_bytes == 0 {
                1.0
            } else {
                done as f64 / file.size_bytes as f64
            },
            priority: u8::from(file.wanted),
        });
    }
    Ok(LabelDetails {
        item,
        save_path: torrent.save_path,
        files: result,
    })
}

/// Private output-root facts for health: the client's default download directory. Label clients
/// keep finished torrents until removed, so retention is always safe.
pub(crate) async fn client_status_snapshot_with<W: Wire>(
    wire: &mut W,
    settings: &ProviderSettings,
    domain: MediaDomain,
) -> Result<ClientStatusSnapshot> {
    let configured = scope(settings, domain)?;
    let locality = endpoint_locality(settings.endpoint())?;
    let mut info = wire.connect().await?;
    info.default_dir = wire.output_root(info.default_dir, configured);
    if info.default_dir.is_empty() {
        return Ok(ClientStatusSnapshot::OutputMissing(
            super::qbittorrent::StatusWithoutOutput::new(locality, false),
        ));
    }
    if validate_remote_path(&info.default_dir).is_err() || !rooted(&info.default_dir) {
        return Ok(ClientStatusSnapshot::OutputInvalid(
            super::qbittorrent::StatusWithoutOutput::new(locality, false),
        ));
    }
    Ok(ClientStatusSnapshot::Status(ClientStatus {
        sorting_mode: Ok(None),
        domain,
        remote_root: info.default_dir.trim_end_matches(['/', '\\']).to_owned(),
        root_source: RootSource::Default,
        locality,
        removes_completed_downloads: false,
    }))
}

/// Explicit queue/state controls. A caller must persist target + identity + intent first.
pub(crate) async fn control_with<W: Wire>(
    wire: &mut W,
    settings: &ProviderSettings,
    target: impl crate::providers::qbittorrent::ControlScope,
    expected: &str,
    action: Control,
) -> Result<()> {
    let domain = target.control_domain()?;
    let configured = scope(settings, domain)?;
    let expected = qbittorrent::hash(expected)?;
    if !valid_hash(&expected) {
        return Err(QbitError::InvalidRequest);
    }
    if !matches!(
        action,
        Control::Pause
            | Control::Resume
            | Control::Remove { .. }
            | Control::Priority { .. }
            | Control::MarkImported
            | Control::ChangeCategory
    ) {
        return Err(QbitError::UnsupportedFeature);
    }
    let mark = matches!(action, Control::MarkImported | Control::ChangeCategory);
    if mark && configured.imported_category.is_none() {
        return Err(QbitError::UnsupportedFeature);
    }
    wire.connect().await?;
    let before = wire.get(&expected).await?.ok_or(QbitError::NotFound)?;
    let imported = configured.imported_category.as_deref();
    let already_imported = imported.is_some_and(|name| same_label(&before.label, name));
    if before.hash != expected
        || !owned_path(wire, configured, &before)
        || !(same_label(&before.label, &configured.category) || already_imported)
    {
        return Err(QbitError::ScopeConflict);
    }
    if mark {
        let label = imported.ok_or(QbitError::UnsupportedFeature)?;
        if !item(wire, &before, domain)?.completed && matches!(action, Control::MarkImported) {
            return Err(QbitError::ScopeConflict);
        }
        if already_imported {
            return Ok(());
        }
        wire.ensure_label(label).await?;
        wire.mark_imported(&expected, configured)
            .await
            .map_err(|e| match e {
                QbitError::UnsupportedFeature
                | QbitError::InvalidRequest
                | QbitError::ScopeConflict => e,
                _ => QbitError::MutationUnknown,
            })?;
        return match wire.get(&expected).await {
            Ok(Some(t))
                if t.hash == expected
                    && same_label(&t.label, label)
                    && owned_path(wire, configured, &t) =>
            {
                Ok(())
            }
            _ => Err(QbitError::MutationUnknown),
        };
    }
    wire.control(&expected, &action)
        .await
        .map_err(|error| match error {
            QbitError::UnsupportedFeature | QbitError::InvalidRequest => error,
            // An ownership conflict is a verdict about this job, not an unknown mutation.
            QbitError::ScopeConflict => error,
            QbitError::Http(
                HttpError::Authentication
                | HttpError::RateLimited { .. }
                | HttpError::LocalUnavailable { .. }
                | HttpError::Busy
                | HttpError::ResponseTooLarge
                | HttpError::InvalidRequest,
            ) => error,
            _ => QbitError::MutationUnknown,
        })?;
    let after = wire
        .get(&expected)
        .await
        .map_err(|_| QbitError::MutationUnknown)?;
    if after.as_ref().is_some_and(|t| {
        t.hash != expected
            || !same_label(&t.label, &before.label)
            || !owned_path(wire, configured, t)
    }) {
        return Err(QbitError::MutationUnknown);
    }
    let confirmed = match action {
        Control::Remove { .. } => after.is_none(),
        Control::Pause => after.is_some_and(|t| t.state == RawState::Paused),
        Control::Resume => after.is_some_and(|t| t.state != RawState::Paused),
        Control::Priority { .. } => after.is_some(),
        _ => false,
    };
    if confirmed {
        Ok(())
    } else {
        Err(QbitError::MutationUnknown)
    }
}

/// Builds the wire for the configured implementation and runs the body against it. One arm per
/// protocol; the engine functions above never name a concrete client.
macro_rules! with_wire {
    ($operation:expr, $settings:expr, $credentials:expr, |$wire:ident| $body:expr) => {
        match $settings {
            ProviderSettings::Deluge { endpoint, .. } => {
                let mut $wire = $crate::providers::label_client::deluge::DelugeWire::new(
                    $operation,
                    endpoint,
                    $credentials,
                )?;
                $body
            }
            ProviderSettings::Rtorrent { endpoint, .. } => {
                let mut $wire = $crate::providers::label_client::rtorrent::RtorrentWire::new(
                    $operation,
                    endpoint,
                    $credentials,
                )?;
                $body
            }
            ProviderSettings::Utorrent { endpoint, .. } => {
                let mut $wire = $crate::providers::label_client::utorrent::UtorrentWire::new(
                    $operation,
                    endpoint,
                    $credentials,
                )?;
                $body
            }
            ProviderSettings::Aria2 {
                endpoint,
                tv,
                movies,
            } => {
                let scopes = [tv, movies]
                    .into_iter()
                    .flatten()
                    .map(|scope| (scope.category.clone(), scope.directory.clone()))
                    .collect();
                let mut $wire = $crate::providers::label_client::aria2::Aria2Wire::new(
                    $operation,
                    endpoint,
                    $credentials,
                    scopes,
                )?;
                $body
            }
            ProviderSettings::Flood {
                endpoint,
                tv,
                movies,
            } => {
                let labels = [tv, movies]
                    .into_iter()
                    .flatten()
                    .map(
                        |scope| $crate::providers::label_client::flood::FloodScopeLabels {
                            active: scope.category.clone(),
                            extra: scope.extra_tags.clone(),
                            imported: scope.imported_category.clone(),
                            extra_imported: scope.extra_imported_tags.clone(),
                        },
                    )
                    .collect();
                let mut $wire = $crate::providers::label_client::flood::FloodWire::new(
                    $operation,
                    endpoint,
                    $credentials,
                    labels,
                )?;
                $body
            }
            ProviderSettings::Rqbit {
                endpoint,
                download_root,
                ..
            } => {
                let mut $wire = $crate::providers::rqbit::RqbitWire::new(
                    $operation,
                    endpoint,
                    download_root.as_deref(),
                    $credentials,
                )?;
                $body
            }
            ProviderSettings::Freebox {
                endpoint,
                directory,
                ..
            } => {
                let mut $wire = $crate::providers::freebox::FreeboxWire::new(
                    $operation,
                    endpoint,
                    directory.as_deref(),
                    $credentials,
                )?;
                let result = $body;
                $wire.finish().await;
                result
            }
            ProviderSettings::Hadouken { endpoint, .. } => {
                let mut $wire = $crate::providers::hadouken::HadoukenWire::new(
                    $operation,
                    endpoint,
                    $credentials,
                )?;
                $body
            }
            ProviderSettings::Tribler {
                endpoint,
                anonymity_level,
                safe_seeding,
                directory,
                ..
            } => {
                let mut $wire = $crate::providers::tribler::TriblerWire::new(
                    $operation,
                    endpoint,
                    $credentials,
                    *anonymity_level,
                    *safe_seeding,
                    directory.as_deref(),
                )?;
                $body
            }
            ProviderSettings::Downloadstation {
                endpoint,
                tv,
                movies,
            } => {
                let scopes = [tv, movies]
                    .into_iter()
                    .flatten()
                    .map(|scope| (scope.category.clone(), scope.directory.clone()))
                    .collect();
                let mut $wire =
                    $crate::providers::label_client::downloadstation::DownloadStationWire::new(
                        $operation,
                        endpoint,
                        $credentials,
                    )?
                    .with_scopes(scopes);
                let result = $body;
                $wire.finish().await;
                result
            }
            _ => Err(QbitError::ScopeConflict),
        }
    };
}

pub async fn refresh_pages(
    operation: &HttpOperation<'_>,
    settings: &ProviderSettings,
    credentials: Option<&Credentials>,
    domain: MediaDomain,
) -> Result<Vec<DownloadItem>> {
    with_wire!(operation, settings, credentials, |wire| {
        refresh_pages_with(operation, &mut wire, settings, domain).await
    })
}
pub async fn query(
    operation: &HttpOperation<'_>,
    settings: &ProviderSettings,
    credentials: Option<&Credentials>,
    request: &DownloadQuery,
) -> Result<DownloadPage> {
    with_wire!(operation, settings, credentials, |wire| {
        query_with(operation, &mut wire, settings, request).await
    })
}
pub async fn test_connection(
    operation: &HttpOperation<'_>,
    settings: &ProviderSettings,
    credentials: Option<&Credentials>,
) -> std::result::Result<LabelClientTest, LabelTestFailure> {
    let result: Result<std::result::Result<LabelClientTest, LabelTestFailure>> =
        with_wire!(operation, settings, credentials, |wire| {
            Ok(test_with(&mut wire, settings).await)
        });
    result?
}
pub(crate) async fn submit_classified(
    operation: &HttpOperation<'_>,
    settings: &ProviderSettings,
    credentials: Option<&Credentials>,
    prepared: PreparedTorrent,
) -> std::result::Result<AddOutcome, SubmissionError> {
    let result: Result<std::result::Result<AddOutcome, SubmissionError>> = async {
        with_wire!(operation, settings, credentials, |wire| {
            Ok(submit_with(operation, &mut wire, settings, prepared).await)
        })
    }
    .await;
    result.unwrap_or_else(|error| {
        Err(SubmissionError {
            error,
            definitely_not_submitted: true,
            client_retry_kind: ClientRetryKind::Other,
            client_retry_eligible: !local_submission_failure(error),
        })
    })
}
pub async fn submit(
    operation: &HttpOperation<'_>,
    settings: &ProviderSettings,
    credentials: Option<&Credentials>,
    prepared: PreparedTorrent,
) -> Result<AddOutcome> {
    submit_classified(operation, settings, credentials, prepared)
        .await
        .map_err(|e| e.error)
}
pub async fn reconcile(
    operation: &HttpOperation<'_>,
    settings: &ProviderSettings,
    credentials: Option<&Credentials>,
    identity: &SubmissionIdentity,
) -> Result<Reconciliation> {
    with_wire!(operation, settings, credentials, |wire| {
        reconcile_with(&mut wire, settings, identity).await
    })
}
pub async fn details(
    operation: &HttpOperation<'_>,
    settings: &ProviderSettings,
    credentials: Option<&Credentials>,
    target: &MediaTarget,
    expected: &str,
) -> Result<LabelDetails> {
    with_wire!(operation, settings, credentials, |wire| {
        details_with(&mut wire, settings, target, expected).await
    })
}
pub(crate) async fn client_status_snapshot(
    operation: &HttpOperation<'_>,
    settings: &ProviderSettings,
    credentials: Option<&Credentials>,
    domain: MediaDomain,
) -> Result<ClientStatusSnapshot> {
    with_wire!(operation, settings, credentials, |wire| {
        client_status_snapshot_with(&mut wire, settings, domain).await
    })
}
pub async fn control(
    operation: &HttpOperation<'_>,
    settings: &ProviderSettings,
    credentials: Option<&Credentials>,
    target: impl crate::providers::qbittorrent::ControlScope,
    expected: &str,
    action: Control,
) -> Result<()> {
    let domain = target.control_domain()?;
    with_wire!(operation, settings, credentials, |wire| {
        control_with(&mut wire, settings, domain, expected, action).await
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn tribler_pre_upgrade_receipts_accept_only_unchanged_submission_settings() {
        // These are the tag-free bytes hashed before migration 0116 added the three options.
        let legacy = br#"{"implementation":"tribler","endpoint":"http://127.0.0.1:1/","tv":{"category":"tribler","recent_priority":"last","older_priority":"last","add_paused":false},"movies":null}"#;
        let identity = SubmissionIdentity::tokenized(
            MediaTarget::Episode(7),
            "a".repeat(40),
            digest_hex(&ring::digest::SHA256, legacy),
            "b".repeat(64),
        );
        let settings: ProviderSettings = serde_json::from_slice(legacy).unwrap();
        validate_identity(&identity, &settings).unwrap();

        for (key, value) in [
            ("anonymity_level", serde_json::json!(2)),
            ("safe_seeding", serde_json::json!(false)),
            ("directory", serde_json::json!("/other")),
        ] {
            let mut changed = serde_json::to_value(&settings).unwrap();
            changed[key] = value;
            let config = serde_json::from_value(changed).unwrap();
            assert!(
                matches!(
                    validate_identity(&identity, &config),
                    Err(QbitError::ScopeConflict)
                ),
                "{key}"
            );
        }
    }
    #[test]
    fn hashes_and_roots_are_strict() {
        assert!(valid_hash(&"a".repeat(40)));
        assert!(!valid_hash(&"A".repeat(40)));
        assert!(!valid_hash("abc"));
        assert!(rooted("/data") && rooted("C:\\x") && rooted("\\\\srv\\share"));
        assert!(!rooted("data") && !rooted("C:"));
    }
}
