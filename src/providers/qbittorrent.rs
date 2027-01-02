//! qBittorrent protocol operations. No scheduler, automatic retry, or local filesystem access.
use super::{
    ClientRetryKind, Credentials, DownloadScope, ProviderSettings,
    http::{HttpError, HttpOperation, HttpRequestBody, HttpResponse},
    seed_criteria::raised,
};
use crate::{api::MediaDomain, db::MediaTarget};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::atomic::{AtomicBool, AtomicU8, Ordering},
    time::Duration,
};

/// A new torrent usually leaves its checking state within a second or two.
const SETTLE_DELAY: Duration = Duration::from_millis(250);
const SETTLE_POLLS: u8 = 12;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QbitError {
    Http(HttpError),
    InvalidRequest,
    InvalidResponse,
    UnsupportedVersion,
    UnsupportedFeature,
    ScopeConflict,
    NotFound,
    Rejected,
    UnsafeRetention,
    MutationUnknown,
    /// The client's queue kept changing while it was enumerated, so the listing proves neither
    /// presence nor absence. Retryable; never evidence that a download is missing.
    Unstable,
    /// A folder-based client's own folder cannot be used. Retrying helps only after it is fixed.
    Folder(super::blackhole::FolderProblem),
}
impl From<HttpError> for QbitError {
    fn from(value: HttpError) -> Self {
        Self::Http(value)
    }
}
type Result<T> = std::result::Result<T, QbitError>;
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Version(u16, u16, u16);
impl Version {
    fn parse(raw: &[u8], legacy: bool) -> Result<Self> {
        let text = std::str::from_utf8(raw)
            .map_err(|_| QbitError::InvalidResponse)?
            .trim();
        if text.len() > 32 {
            return Err(QbitError::InvalidResponse);
        }
        if legacy && !text.contains('.') {
            let api = text
                .parse::<u16>()
                .map_err(|_| QbitError::InvalidResponse)?;
            return Ok(Self(1, api, 0));
        }
        let parts = text
            .split('.')
            .map(str::parse::<u16>)
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(|_| QbitError::InvalidResponse)?;
        if !(2..=3).contains(&parts.len()) {
            return Err(QbitError::InvalidResponse);
        }
        Ok(Self(parts[0], parts[1], *parts.get(2).unwrap_or(&0)))
    }
    fn text(self) -> String {
        format!("{}.{}.{}", self.0, self.1, self.2)
    }
}
#[derive(Serialize, ts_rs::TS)]
pub struct ClientTest {
    #[serde(skip)]
    pub(super) folders: Vec<(MediaDomain, Option<String>)>,
    pub api_version: String,
    pub application_version: String,
    pub domains: Vec<MediaDomain>,
    pub missing_categories: Vec<String>,
    pub queueing_enabled: bool,
}
#[derive(Deserialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
pub struct DownloadQuery {
    pub domain: MediaDomain,
    pub offset: u32,
    pub limit: u32,
    pub imported: bool,
}
#[derive(Serialize, ts_rs::TS)]
pub struct DownloadPage {
    pub domain: MediaDomain,
    pub offset: u32,
    pub limit: u32,
    pub next_offset: Option<u32>,
    pub items: Vec<DownloadItem>,
}
#[derive(Deserialize, Serialize, ts_rs::TS, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DownloadStatus {
    Queued,
    Downloading,
    Paused,
    Completed,
    Failed,
    Warning,
    Stalled,
    Unknown,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize, ts_rs::TS)]
#[serde(rename_all = "snake_case")]
pub enum DownloadDiagnostic {
    Error,
    MissingFiles,
    Stalled,
    Metadata,
    DhtDisabled,
    UnknownState,
    /// Usenet post-processing stages; the download itself has finished transferring.
    Verifying,
    Repairing,
    Extracting,
    Moving,
    PostProcessing,
    /// Unpacking stopped because the client reported a write error or full disk.
    DiskFull,
}
#[derive(Deserialize, Serialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
pub struct DownloadItem {
    pub hash: String,
    pub domain: MediaDomain,
    pub name: String,
    pub category: String,
    pub status: DownloadStatus,
    pub diagnostic: Option<DownloadDiagnostic>,
    /// The client's own reason for a failure or warning, when it gives one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub message: Option<String>,
    pub progress: f64,
    pub size_bytes: u64,
    pub remaining_bytes: Option<u64>,
    pub download_bytes_per_second: u64,
    pub upload_bytes_per_second: u64,
    pub eta_seconds: Option<u64>,
    pub ratio: f64,
    pub seeding_seconds: Option<u64>,
    pub completed: bool,
    /// Only a live client observation can attest that seeding has finished.
    #[serde(skip)]
    #[ts(skip)]
    pub(crate) cleanup_ready: bool,
}
/// Bound each client's failure text independently of the listing budget.
const MESSAGE_BYTES: usize = 200;
/// A client's failure text on one line, without addresses, because those can carry keys.
pub(crate) fn client_message(raw: &str) -> Option<String> {
    let words: Vec<_> = raw
        .split(|c: char| c.is_whitespace() || c.is_control())
        .filter(|word| !word.is_empty())
        .map(|word| {
            let lower = word.to_ascii_lowercase();
            if word.contains("://")
                || (word.contains('/') && word.contains('?'))
                || lower.contains("key=")
                || lower.contains("token=")
            {
                "(address)"
            } else {
                word
            }
        })
        .collect();
    let mut line = words.join(" ");
    if line.len() > MESSAGE_BYTES {
        let end = (0..=MESSAGE_BYTES)
            .rev()
            .find(|at| line.is_char_boundary(*at))
            .unwrap_or(0);
        line.truncate(end);
        line.push('…');
    }
    (!line.is_empty()).then_some(line)
}
/// Remote paths and remote preferences are private protocol facts, never a filesystem authority.
pub struct TorrentDetails {
    pub force_start: Option<bool>,
    pub item: DownloadItem,
    pub save_path: String,
    pub content_path: Option<String>,
    pub files: Vec<TorrentFile>,
    pub properties: Value,
    pub seed_policy: SeedPolicy,
}
/// Internal facts only: reaching a limit never authorizes removal or an import move.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SeedLimit<T> {
    Unavailable,
    Unknown,
    Inherit,
    Unlimited,
    Limited(T),
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SeedProvenance {
    Unknown,
    ObservedRaw,
    ObservedEffective,
    Unavailable,
}
fn legacy_seed_profile(version: Version) -> bool {
    version.0 == 1 && (6..=17).contains(&version.1)
}
fn unavailable_fields(value: &Value, fields: &[&str]) -> Result<()> {
    if fields.iter().any(|field| value.get(*field).is_some()) {
        return Err(QbitError::InvalidResponse);
    }
    Ok(())
}
fn unavailable_axis<T>() -> SeedAxis<T> {
    SeedAxis {
        provenance: SeedProvenance::Unavailable,
        raw: SeedLimit::Unavailable,
        global_enabled: None,
        global: SeedLimit::Unavailable,
        effective: SeedLimit::Unavailable,
        reached: Some(false),
    }
}
#[derive(Debug, PartialEq)]
pub struct SeedAxis<T> {
    pub provenance: SeedProvenance,
    pub raw: SeedLimit<T>,
    pub global_enabled: Option<bool>,
    pub global: SeedLimit<T>,
    pub effective: SeedLimit<T>,
    pub reached: Option<bool>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SeedAction {
    Stop,
    Remove,
    SuperSeed,
    DeleteFiles,
}
#[derive(Debug, PartialEq)]
pub struct SeedPolicy {
    pub ratio: SeedAxis<f64>,
    pub seeding_minutes: SeedAxis<u64>,
    pub inactive_minutes: SeedAxis<u64>,
    pub elapsed_seeding_seconds: Option<u64>,
    pub last_activity_unix_seconds: Option<u64>,
    pub limit_reached: Option<bool>,
    pub stopped_complete: bool,
    pub ready: Option<bool>,
    pub client_action: Option<SeedAction>,
}
impl SeedPolicy {
    /// Configured action only; this does not establish an enabled removal policy.
    pub fn client_removes_on_limit(&self) -> Option<bool> {
        self.client_action
            .map(|action| matches!(action, SeedAction::Remove | SeedAction::DeleteFiles))
    }
}
fn optional_bool(value: &Value, key: &str) -> Result<Option<bool>> {
    value
        .get(key)
        .map(|v| v.as_bool().ok_or(QbitError::InvalidResponse))
        .transpose()
}
// Both reference clients require completed downloads to remain available for import.
fn removes_completed_downloads(version: Version, preferences: &Value) -> Result<bool> {
    const MINIMUM_RETENTION_MINUTES: u64 = 14 * 24 * 60;
    if legacy_seed_profile(version) {
        unavailable_fields(
            preferences,
            &[
                "max_inactive_seeding_time_enabled",
                "max_inactive_seeding_time",
            ],
        )?;
    }
    let ratio_enabled =
        optional_bool(preferences, "max_ratio_enabled")?.ok_or(QbitError::InvalidResponse)?;
    let (time_enabled, short_time) = if legacy_seed_profile(version) && version < Version(1, 16, 0)
    {
        unavailable_fields(
            preferences,
            &[
                "max_seeding_time_enabled",
                "max_seeding_time",
                "max_inactive_seeding_time_enabled",
                "max_inactive_seeding_time",
            ],
        )?;
        (false, false)
    } else {
        let time_enabled = optional_bool(preferences, "max_seeding_time_enabled")?
            .ok_or(QbitError::InvalidResponse)?;
        let time = minutes_limit(preferences, "max_seeding_time", false)?;
        let short_time = match time {
            SeedLimit::Limited(minutes) => minutes < MINIMUM_RETENTION_MINUTES,
            // The reference retention guard uses the raw signed threshold.
            SeedLimit::Unlimited => true,
            _ if !time_enabled => false,
            _ => return Err(QbitError::InvalidResponse),
        };
        (time_enabled, short_time)
    };
    let removes = match preferences.get("max_ratio_act").and_then(Value::as_u64) {
        Some(0 | 2) => false,
        Some(1 | 3) => true,
        _ => return Err(QbitError::InvalidResponse),
    };
    Ok(removes && (ratio_enabled || (time_enabled && short_time)))
}
fn validate_retention(version: Version, preferences: &Value) -> Result<()> {
    if removes_completed_downloads(version, preferences)? {
        Err(QbitError::UnsafeRetention)
    } else {
        Ok(())
    }
}
fn ratio_limit(value: &Value, key: &str, inherit: bool) -> Result<SeedLimit<f64>> {
    let Some(value) = value.get(key) else {
        return Ok(SeedLimit::Unknown);
    };
    let value = value
        .as_f64()
        .filter(|n| n.is_finite())
        .ok_or(QbitError::InvalidResponse)?;
    match value {
        -2.0 if inherit => Ok(SeedLimit::Inherit),
        -1.0 => Ok(SeedLimit::Unlimited),
        n if (0.0..=1_000_000.0).contains(&n) => Ok(SeedLimit::Limited(n)),
        _ => Err(QbitError::InvalidResponse),
    }
}
fn minutes_limit(value: &Value, key: &str, inherit: bool) -> Result<SeedLimit<u64>> {
    let Some(value) = value.get(key) else {
        return Ok(SeedLimit::Unknown);
    };
    match value.as_i64().ok_or(QbitError::InvalidResponse)? {
        -2 if inherit => Ok(SeedLimit::Inherit),
        -1 => Ok(SeedLimit::Unlimited),
        n if (0..=i32::MAX as i64).contains(&n) => Ok(SeedLimit::Limited(n as u64)),
        _ => Err(QbitError::InvalidResponse),
    }
}
fn seed_axis<T: Copy>(
    raw: SeedLimit<T>,
    global_enabled: Option<bool>,
    global: SeedLimit<T>,
    evaluate: impl FnOnce(T) -> Option<bool>,
) -> SeedAxis<T> {
    let effective = match raw {
        SeedLimit::Inherit => match global_enabled {
            Some(true) => global,
            Some(false) => SeedLimit::Unlimited,
            None => SeedLimit::Unknown,
        },
        value => value,
    };
    let reached = match effective {
        SeedLimit::Limited(n) => evaluate(n),
        SeedLimit::Unlimited => Some(false),
        _ => None,
    };
    SeedAxis {
        provenance: if matches!(raw, SeedLimit::Unknown) {
            SeedProvenance::Unknown
        } else {
            SeedProvenance::ObservedRaw
        },
        raw,
        global_enabled,
        global,
        effective,
        reached,
    }
}
fn seed_seconds(value: &Value, key: &str) -> Result<Option<u64>> {
    match value.get(key) {
        None => Ok(None),
        Some(v) if v.as_i64() == Some(-1) => Ok(None),
        Some(_) => number(value, key).map(Some),
    }
}
fn seed_policy(
    version: Version,
    torrent: &Value,
    properties: &Value,
    preferences: &Value,
    completed: bool,
    now_seconds: u64,
) -> Result<SeedPolicy> {
    if !torrent.is_object() || !properties.is_object() || !preferences.is_object() {
        return Err(QbitError::InvalidResponse);
    }
    let elapsed_seeding_seconds = if torrent.get("seeding_time").is_some() {
        seed_seconds(torrent, "seeding_time")?
    } else {
        seed_seconds(properties, "seeding_time")?
    };
    let last_activity_unix_seconds = seed_seconds(torrent, "last_activity")?;
    let observed_ratio = fraction(torrent, "ratio", 1_000_000.0)?;
    let mut ratio = seed_axis(
        ratio_limit(torrent, "ratio_limit", true)?,
        optional_bool(preferences, "max_ratio_enabled")?,
        ratio_limit(preferences, "max_ratio", false)?,
        |limit| Some(observed_ratio + 0.001 >= limit),
    );
    let mut seeding_minutes = seed_axis(
        minutes_limit(torrent, "seeding_time_limit", true)?,
        optional_bool(preferences, "max_seeding_time_enabled")?,
        minutes_limit(preferences, "max_seeding_time", false)?,
        |minutes| {
            minutes
                .checked_mul(60)
                .and_then(|limit| elapsed_seeding_seconds.map(|elapsed| elapsed >= limit))
        },
    );
    let mut inactive_minutes = seed_axis(
        minutes_limit(torrent, "inactive_seeding_time_limit", true)?,
        optional_bool(preferences, "max_inactive_seeding_time_enabled")?,
        minutes_limit(preferences, "max_inactive_seeding_time", false)?,
        |minutes| {
            let last = last_activity_unix_seconds.filter(|last| *last > 0)?;
            let elapsed = now_seconds.checked_sub(last)?;
            Some(elapsed > minutes.checked_mul(60)?)
        },
    );
    if legacy_seed_profile(version) {
        unavailable_fields(
            torrent,
            &["seeding_time_limit", "inactive_seeding_time_limit"],
        )?;
        unavailable_fields(
            preferences,
            &[
                "max_inactive_seeding_time_enabled",
                "max_inactive_seeding_time",
            ],
        )?;
        let effective = ratio_limit(torrent, "ratio_limit", false)?;
        ratio.raw = SeedLimit::Unknown;
        ratio.effective = effective;
        ratio.provenance = if matches!(effective, SeedLimit::Unknown) {
            SeedProvenance::Unknown
        } else {
            SeedProvenance::ObservedEffective
        };
        ratio.reached = match effective {
            SeedLimit::Limited(limit) => Some(observed_ratio + 0.001 >= limit),
            SeedLimit::Unlimited => Some(false),
            _ => None,
        };
        inactive_minutes = unavailable_axis();
        if version < Version(1, 16, 0) {
            unavailable_fields(
                preferences,
                &["max_seeding_time_enabled", "max_seeding_time"],
            )?;
            seeding_minutes = unavailable_axis();
        }
    }
    let axes = [
        ratio.reached,
        seeding_minutes.reached,
        inactive_minutes.reached,
    ];
    let limit_reached = if axes.contains(&Some(true)) {
        Some(true)
    } else if axes.contains(&None) {
        None
    } else {
        Some(false)
    };
    let stopped_complete = completed
        && matches!(
            text(torrent, "state", 64)?.as_str(),
            "pausedUP" | "stoppedUP"
        );
    let ready = if stopped_complete {
        limit_reached
    } else {
        Some(false)
    };
    let client_action = preferences
        .get("max_ratio_act")
        .map(|value| match value.as_u64() {
            Some(0) => Ok(SeedAction::Stop),
            Some(1) => Ok(SeedAction::Remove),
            Some(2) => Ok(SeedAction::SuperSeed),
            Some(3) => Ok(SeedAction::DeleteFiles),
            _ => Err(QbitError::InvalidResponse),
        })
        .transpose()?;
    Ok(SeedPolicy {
        ratio,
        seeding_minutes,
        inactive_minutes,
        elapsed_seeding_seconds,
        last_activity_unix_seconds,
        limit_reached,
        stopped_complete,
        ready,
        client_action,
    })
}
pub struct TorrentFile {
    pub index: u32,
    pub name: String,
    pub size_bytes: u64,
    pub progress: f64,
    pub priority: u8,
}
fn scope(settings: &ProviderSettings, domain: MediaDomain) -> Result<&DownloadScope> {
    settings.validate().map_err(|_| QbitError::InvalidRequest)?;
    match settings {
        ProviderSettings::Qbittorrent { tv, movies, .. } => match domain {
            MediaDomain::Tv => tv.as_ref(),
            MediaDomain::Movies => movies.as_ref(),
        }
        .ok_or(QbitError::ScopeConflict),
        _ => Err(QbitError::InvalidRequest),
    }
}
/// A control operates on a client category, not a library ID. Tracked callers may
/// supply their validated media target; external jobs have only a domain.
pub trait ControlScope {
    fn control_domain(self) -> Result<MediaDomain>;
}
impl ControlScope for &MediaTarget {
    fn control_domain(self) -> Result<MediaDomain> {
        target_domain(self)
    }
}
impl ControlScope for MediaDomain {
    fn control_domain(self) -> Result<MediaDomain> {
        Ok(self)
    }
}

pub(crate) fn target_domain(target: &MediaTarget) -> Result<MediaDomain> {
    match target {
        MediaTarget::Episode(id) if *id > 0 => Ok(MediaDomain::Tv),
        MediaTarget::Movie(id) if *id > 0 => Ok(MediaDomain::Movies),
        _ => Err(QbitError::InvalidRequest),
    }
}
pub(crate) fn hash(value: &str) -> Result<String> {
    if ![40, 64].contains(&value.len()) || !value.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(QbitError::InvalidRequest);
    }
    Ok(value.to_ascii_lowercase())
}
fn text(value: &Value, key: &str, max: usize) -> Result<String> {
    let s = value
        .get(key)
        .and_then(Value::as_str)
        .ok_or(QbitError::InvalidResponse)?;
    if s.len() > max || s.chars().any(char::is_control) {
        return Err(QbitError::InvalidResponse);
    }
    Ok(s.to_owned())
}
fn number(value: &Value, key: &str) -> Result<u64> {
    value
        .get(key)
        .and_then(Value::as_u64)
        .filter(|v| *v <= 9_007_199_254_740_991)
        .ok_or(QbitError::InvalidResponse)
}
fn fraction(value: &Value, key: &str, max: f64) -> Result<f64> {
    value
        .get(key)
        .and_then(Value::as_f64)
        .filter(|n| n.is_finite() && *n >= 0.0 && *n <= max)
        .ok_or(QbitError::InvalidResponse)
}
fn observed_paused(state: &str) -> bool {
    matches!(state, "pausedDL" | "pausedUP" | "stoppedDL" | "stoppedUP")
}
fn observed_running(state: &str) -> bool {
    matches!(
        state,
        "downloading"
            | "forcedDL"
            | "metaDL"
            | "forcedMetaDL"
            | "queuedDL"
            | "stalledDL"
            | "uploading"
            | "forcedUP"
            | "queuedUP"
            | "stalledUP"
    )
}
/// States a torrent passes through on its own right after an add, before it runs or stops.
fn settling(state: &str) -> bool {
    matches!(
        state,
        "checkingResumeData" | "checkingDL" | "checkingUP" | "allocating" | "moving"
    )
}
/// `SID` until 5.1, `QBT_SID_<port>` from 5.2. The value is standard base64 there, so any octet a
/// cookie value may hold is accepted.
fn session_cookie(pair: &str) -> Option<(&str, &str)> {
    let (name, value) = pair.trim().split_once('=')?;
    let port = name.strip_prefix("QBT_SID_");
    let known = name == "SID"
        || port.is_some_and(|port| !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()));
    known.then_some((name, value))
}
fn cookie_octets(value: &str) -> bool {
    value
        .bytes()
        .all(|b| b.is_ascii_graphic() && !b"\",;\\".contains(&b))
}
/// From 5.2 a successful add reports counts instead of `Ok.`.
#[derive(Deserialize)]
struct AddReport {
    success_count: u64,
    #[serde(default)]
    pending_count: u64,
    failure_count: u64,
}
fn state(value: &str) -> DownloadStatus {
    match value {
        "pausedDL" | "stoppedDL" => DownloadStatus::Paused,
        "queuedDL" | "checkingDL" | "checkingUP" | "checkingResumeData" | "metaDL"
        | "forcedMetaDL" => DownloadStatus::Queued,
        "uploading" | "stalledUP" | "queuedUP" | "forcedUP" | "pausedUP" | "stoppedUP" => {
            DownloadStatus::Completed
        }
        "stalledDL" | "error" | "missingFiles" => DownloadStatus::Warning,
        "moving" | "downloading" | "forcedDL" => DownloadStatus::Downloading,
        _ => DownloadStatus::Unknown,
    }
}
fn apply_metadata_preferences(item: &mut DownloadItem, preferences: &Value) -> Result<()> {
    if item.diagnostic != Some(DownloadDiagnostic::Metadata) {
        return Ok(());
    }
    if !preferences.is_object() {
        return Err(QbitError::InvalidResponse);
    }
    let enabled = preferences
        .get("dht")
        .map(|value| value.as_bool().ok_or(QbitError::InvalidResponse))
        .transpose()?;
    if enabled == Some(false) {
        item.status = DownloadStatus::Warning;
        item.diagnostic = Some(DownloadDiagnostic::DhtDisabled);
    }
    Ok(())
}
#[derive(Clone, Copy)]
enum RequestContext {
    Probe,
    InitialLogin,
    Reauthentication,
    Api,
}

fn retry_kind(
    context: RequestContext,
    api_key: bool,
    legacy: bool,
    status: Option<u16>,
    error: Option<HttpError>,
) -> ClientRetryKind {
    use ClientRetryKind::{Authentication, Other, Unavailable};
    match context {
        RequestContext::InitialLogin => match (status, error) {
            (Some(403), _) | (Some(401), _) if !legacy || status == Some(403) => Authentication,
            (None, Some(HttpError::Transport | HttpError::Timeout)) => Unavailable,
            _ => Other,
        },
        RequestContext::Api if api_key && matches!(status, Some(401 | 403)) => Authentication,
        _ => Other,
    }
}

struct Session<'a, 'b> {
    operation: &'a HttpOperation<'b>,
    settings: &'a ProviderSettings,
    credentials: Option<&'a Credentials>,
    headers: Vec<(String, String)>,
    observed_sids: Vec<String>,
    version: Version,
    legacy: bool,
    authenticated: bool,
    retry_evidence: Option<&'a AtomicU8>,
}
impl<'a, 'b> Session<'a, 'b> {
    async fn connect(
        operation: &'a HttpOperation<'b>,
        settings: &'a ProviderSettings,
        credentials: Option<&'a Credentials>,
    ) -> Result<Self> {
        Self::connect_classified(operation, settings, credentials, None).await
    }
    async fn connect_classified(
        operation: &'a HttpOperation<'b>,
        settings: &'a ProviderSettings,
        credentials: Option<&'a Credentials>,
        retry_evidence: Option<&'a AtomicU8>,
    ) -> Result<Self> {
        settings.validate().map_err(|_| QbitError::InvalidRequest)?;
        if !matches!(settings, ProviderSettings::Qbittorrent { .. }) {
            return Err(QbitError::InvalidRequest);
        }
        let origin = url::Url::parse(settings.endpoint())
            .map_err(|_| QbitError::InvalidRequest)?
            .origin()
            .ascii_serialization();
        let mut session = Self {
            operation,
            settings,
            credentials,
            headers: vec![
                ("Referer".into(), origin.clone()),
                ("Origin".into(), origin),
            ],
            observed_sids: Vec::new(),
            version: Version(2, 0, 0),
            legacy: false,
            authenticated: false,
            retry_evidence,
        };
        if let Some(Credentials::ApiKey { api_key }) = credentials {
            if api_key.is_empty() || api_key.len() > 4096 || api_key.chars().any(char::is_control) {
                return Err(QbitError::InvalidRequest);
            }
            session
                .headers
                .push(("Authorization".into(), format!("Bearer {api_key}")));
        } else if matches!(credentials, Some(Credentials::Indexer { .. })) {
            return Err(QbitError::InvalidRequest);
        }
        // Only an unsupported endpoint permits protocol fallback, never authentication or network failure.
        let probe = session
            .request_client(
                "api/v2/app/webapiVersion",
                &[],
                HttpRequestBody::Empty,
                RequestContext::Probe,
            )
            .await;
        let response = match probe {
            Err(QbitError::Http(HttpError::Authentication))
                if matches!(credentials, Some(Credentials::UsernamePassword { .. })) =>
            {
                session.login().await?;
                session.get_raw("api/v2/app/webapiVersion", &[]).await?
            }
            Err(QbitError::Http(HttpError::Authentication))
                if matches!(credentials, Some(Credentials::ApiKey { .. })) =>
            {
                session.get_raw("api/v2/app/webapiVersion", &[]).await?
            }
            other => other?,
        };
        let response = if response.status == 404 {
            session.legacy = true;
            session.headers.retain(|(k, _)| k != "Cookie");
            match session
                .request_client(
                    "version/api",
                    &[],
                    HttpRequestBody::Empty,
                    RequestContext::Probe,
                )
                .await
            {
                Err(QbitError::Http(HttpError::Authentication))
                    if matches!(credentials, Some(Credentials::UsernamePassword { .. })) =>
                {
                    session.login().await?;
                    session.get_raw("version/api", &[]).await?
                }
                other => other?,
            }
        } else {
            response
        };
        check_status(response.status)?;
        session.version = Version::parse(&response.body, session.legacy)?;
        if (session.legacy && (session.version.0 != 1 || session.version < Version(1, 5, 0)))
            || (!session.legacy && session.version.0 != 2)
        {
            return Err(QbitError::UnsupportedVersion);
        }
        // Independently configured categories are mandatory for this shared client.
        if session.legacy && session.version < Version(1, 6, 0) {
            return Err(QbitError::UnsupportedFeature);
        }
        Ok(session)
    }
    fn endpoint(&self, path: &str) -> String {
        format!(
            "{}/{}",
            self.settings.endpoint().trim_end_matches('/'),
            path
        )
    }
    fn record_retry(&self, kind: ClientRetryKind) {
        if let Some(evidence) = self.retry_evidence {
            evidence.store(kind as u8, Ordering::Relaxed);
        }
    }
    async fn request_client(
        &self,
        path: &str,
        query: &[(String, String)],
        body: HttpRequestBody,
        context: RequestContext,
    ) -> Result<HttpResponse> {
        self.record_retry(ClientRetryKind::Other);
        let api_key = matches!(self.credentials, Some(Credentials::ApiKey { .. }));
        let certificate_trust_failure = AtomicBool::new(false);
        let response = self
            .operation
            .request_with_auth_status(
                &self.endpoint(path),
                query,
                &self.headers,
                body,
                &certificate_trust_failure,
            )
            .await
            .map_err(|error| {
                self.record_retry(
                    if matches!(context, RequestContext::Probe)
                        && !self.legacy
                        && certificate_trust_failure.load(Ordering::Relaxed)
                    {
                        ClientRetryKind::Unavailable
                    } else {
                        retry_kind(context, api_key, self.legacy, None, Some(error))
                    },
                );
                QbitError::Http(error)
            })?;
        self.record_retry(retry_kind(
            context,
            api_key,
            self.legacy,
            Some(response.status),
            None,
        ));
        // The support probe's 401 is a generic client error, not an authentication challenge.
        if matches!(context, RequestContext::Probe) && response.status == 401 {
            return Err(QbitError::Http(HttpError::Transport));
        }
        if matches!(response.status, 401 | 403) {
            return Err(QbitError::Http(HttpError::Authentication));
        }
        Ok(response)
    }
    async fn get_raw(&self, path: &str, query: &[(String, String)]) -> Result<HttpResponse> {
        self.request_client(path, query, HttpRequestBody::Empty, RequestContext::Api)
            .await
    }
    async fn login(&mut self) -> Result<()> {
        let Some(Credentials::UsernamePassword { username, password }) = self.credentials else {
            return Err(QbitError::Http(HttpError::Authentication));
        };
        if username.len() > 4096
            || password.len() > 4096
            || username.chars().any(char::is_control)
            || password.chars().any(char::is_control)
        {
            return Err(QbitError::InvalidRequest);
        }
        self.headers.retain(|(k, _)| k != "Cookie");
        let path = if self.legacy {
            "login"
        } else {
            "api/v2/auth/login"
        };
        let initial = !self.authenticated;
        let response = self
            .request_client(
                path,
                &[],
                HttpRequestBody::Form(vec![
                    ("username".into(), username.clone()),
                    ("password".into(), password.clone()),
                ]),
                if initial {
                    RequestContext::InitialLogin
                } else {
                    RequestContext::Reauthentication
                },
            )
            .await?;
        check_status(response.status)?;
        // 5.2 and later confirm a login with 204; the session cookie below is still required.
        let confirmed = response.status == 204 && response.body.is_empty();
        if response.body.is_empty() && !confirmed {
            // A successful but empty login response supplies no authentication rejection.
            self.record_retry(ClientRetryKind::Other);
            return Err(QbitError::InvalidResponse);
        }
        if !confirmed && response.body != b"Ok." {
            self.record_retry(if initial {
                ClientRetryKind::Authentication
            } else {
                ClientRetryKind::Other
            });
            return Err(QbitError::Http(HttpError::Authentication));
        }
        let mut cookies = response
            .set_cookies
            .iter()
            .filter_map(|c| c.split(';').next())
            .filter_map(session_cookie);
        let (name, sid) = cookies
            .next()
            .ok_or(QbitError::Http(HttpError::Authentication))?;
        if cookies.next().is_some() || sid.is_empty() || sid.len() > 1024 || !cookie_octets(sid) {
            return Err(QbitError::InvalidResponse);
        }
        if !self.observed_sids.iter().any(|known| known == sid) {
            // ponytail: eight session rotations per bounded operation; fail closed beyond this ceiling.
            if self.observed_sids.len() == 8 {
                return Err(QbitError::InvalidResponse);
            }
            self.observed_sids.push(sid.to_owned());
        }
        self.headers
            .push(("Cookie".into(), format!("{name}={sid}")));
        self.authenticated = true;
        Ok(())
    }
    async fn get(
        &mut self,
        modern: &str,
        legacy: &str,
        query: &[(String, String)],
    ) -> Result<Value> {
        let path = if self.legacy { legacy } else { modern };
        let response = match self.get_raw(path, query).await {
            Err(QbitError::Http(HttpError::Authentication))
                if matches!(self.credentials, Some(Credentials::UsernamePassword { .. })) =>
            {
                self.login().await?;
                self.get_raw(path, query).await?
            }
            other => other?,
        };
        check_status(response.status)?;
        serde_json::from_slice(&response.body).map_err(|_| QbitError::InvalidResponse)
    }
    async fn mutate(&self, modern: &str, legacy: &str, body: HttpRequestBody) -> Result<()> {
        let path = if self.legacy { legacy } else { modern };
        // No reauthentication/replay of a mutation: transport failure does not prove it was not applied.
        let response = self
            .request_client(path, &[], body, RequestContext::Api)
            .await
            .map_err(|e| match e {
                QbitError::Http(HttpError::InvalidRequest) => QbitError::InvalidRequest,
                QbitError::Http(
                    HttpError::Authentication
                    | HttpError::RateLimited { .. }
                    | HttpError::LocalUnavailable { .. }
                    | HttpError::Busy
                    | HttpError::ResponseTooLarge,
                ) => e,
                _ => QbitError::MutationUnknown,
            })?;
        if response.status >= 500 {
            return Err(QbitError::MutationUnknown);
        }
        check_status(response.status)?;
        match response.body.as_slice() {
            b"" | b"Ok." => Ok(()),
            b"Fails." | b"Fail." => Err(QbitError::Rejected),
            report if modern == "api/v2/torrents/add" => {
                match serde_json::from_slice::<AddReport>(report) {
                    // A pending torrent is looked up by the same readback as an added one.
                    Ok(report) if report.success_count > 0 || report.pending_count > 0 => Ok(()),
                    Ok(report) if report.failure_count > 0 => Err(QbitError::Rejected),
                    _ => Err(QbitError::MutationUnknown),
                }
            }
            _ => Err(QbitError::MutationUnknown),
        }
    }
    fn scope_field(&self) -> &'static str {
        if self.legacy && self.version < Version(1, 10, 0) {
            "label"
        } else {
            "category"
        }
    }
    fn category(&self, item: &Value) -> Result<String> {
        let field = self.scope_field();
        let category = text(item, field, 64)?;
        let other = if field == "label" {
            "category"
        } else {
            "label"
        };
        if item.get(other).is_some() && text(item, other, 64)? != category {
            return Err(QbitError::InvalidResponse);
        }
        Ok(category)
    }
    fn validate_scope_name(&self, name: &str) -> Result<()> {
        if self.scope_field() == "label"
            && (name.trim() != name
                || name == "."
                || name == ".."
                || name.contains(['/', '\\', ':', '*', '?', '"', '<', '>', '|']))
        {
            return Err(QbitError::UnsupportedFeature);
        }
        Ok(())
    }
    fn validate_add_options(&self, configured: &DownloadScope) -> Result<()> {
        if (configured.add_tags && self.version < Version(2, 3, 0))
            || (configured.use_inactive_seeding_time && self.version < Version(2, 9, 2))
            || (self.version < Version(1, 14, 0)
                && matches!(configured.initial_state, InitialState::Stopped))
            || (self.version < Version(1, 16, 0)
                && (!matches!(configured.content_layout, ContentLayout::Default)
                    || configured.sequential_order
                    || configured.first_last_first))
            || (matches!(configured.content_layout, ContentLayout::Original)
                && self.version < Version(2, 7, 0))
        {
            return Err(QbitError::UnsupportedFeature);
        }
        self.validate_scope_name(&configured.category)?;
        if let Some(imported) = &configured.imported_category {
            self.validate_scope_name(imported)?;
        }
        Ok(())
    }
    async fn categories(&mut self) -> Result<BTreeMap<String, String>> {
        let value = if self.version >= Version(2, 1, 1) {
            self.get("api/v2/torrents/categories", "", &[]).await?
        } else {
            self.get(
                "api/v2/sync/maindata",
                "sync/maindata",
                &[("rid".into(), "0".into())],
            )
            .await?
            .get(if self.scope_field() == "label" {
                "labels"
            } else {
                "categories"
            })
            .cloned()
            .ok_or(QbitError::InvalidResponse)?
        };
        let mut result = BTreeMap::new();
        match value {
            Value::Object(items) => {
                for (key, value) in items {
                    if key.len() > 64 || key.chars().any(char::is_control) {
                        return Err(QbitError::InvalidResponse);
                    }
                    if !value.is_object() {
                        return Err(QbitError::InvalidResponse);
                    }
                    let path = if value.get("savePath").is_some() {
                        text(&value, "savePath", 4096)?
                    } else {
                        String::new()
                    };
                    result.insert(key, path);
                }
            }
            Value::Array(items) => {
                for item in items {
                    let Some(name) = item
                        .as_str()
                        .filter(|s| s.len() <= 64 && !s.chars().any(char::is_control))
                    else {
                        return Err(QbitError::InvalidResponse);
                    };
                    result.insert(name.to_owned(), String::new());
                }
            }
            _ => return Err(QbitError::InvalidResponse),
        }
        if result.len() > 4096 {
            return Err(QbitError::InvalidResponse);
        }
        Ok(result)
    }
    async fn raw_list(&mut self, query: &[(String, String)]) -> Result<Vec<Value>> {
        let value = self
            .get("api/v2/torrents/info", "query/torrents", query)
            .await?;
        let Value::Array(items) = value else {
            return Err(QbitError::InvalidResponse);
        };
        if items.len() > 500 {
            return Err(QbitError::InvalidResponse);
        }
        Ok(items)
    }
    async fn find(&mut self, domain: MediaDomain, expected: &str) -> Result<Option<Value>> {
        let expected = hash(expected)?;
        let args = if self.version < Version(2, 0, 1) {
            vec![("limit".into(), "500".into())]
        } else {
            vec![
                ("hashes".into(), expected.clone()),
                ("limit".into(), "2".into()),
            ]
        };
        let items = self.raw_list(&args).await?;
        if self.version < Version(2, 0, 1) && items.len() == 500 {
            return Err(QbitError::UnsupportedFeature);
        }
        let mut found = None;
        for item in items {
            let actual = hash(&text(&item, "hash", 64)?).map_err(|_| QbitError::InvalidResponse)?;
            if actual != expected {
                if self.version >= Version(2, 0, 1) {
                    return Err(QbitError::InvalidResponse);
                }
                continue;
            }
            let configured = scope(self.settings, domain)?;
            let category = self.category(&item)?;
            if category != configured.category
                && configured.imported_category.as_ref() != Some(&category)
            {
                return Err(QbitError::ScopeConflict);
            }
            if found.replace(item).is_some() {
                return Err(QbitError::InvalidResponse);
            }
        }
        Ok(found)
    }
    async fn find_in_category(
        &mut self,
        domain: MediaDomain,
        expected: &str,
        category: &str,
    ) -> Result<Value> {
        let row = self
            .find(domain, expected)
            .await?
            .ok_or(QbitError::NotFound)?;
        if self.category(&row)? != category {
            return Err(QbitError::ScopeConflict);
        }
        Ok(row)
    }
    fn imported(
        &self,
        row: &Value,
        domain: MediaDomain,
        category: &str,
        require_complete: bool,
    ) -> Result<bool> {
        let item = self.item(row, domain)?;
        if require_complete && !item.completed {
            return Err(QbitError::Rejected);
        }
        Ok(item.category == category)
    }
    fn redact(&self, mut value: String) -> String {
        match self.credentials {
            Some(Credentials::ApiKey { api_key }) => {
                if !api_key.is_empty() {
                    value = value.replace(api_key, "[redacted]")
                }
            }
            Some(Credentials::UsernamePassword { username, password }) => {
                for secret in [username, password] {
                    if !secret.is_empty() {
                        value = value.replace(secret, "[redacted]")
                    }
                }
            }
            _ => {}
        }
        for sid in &self.observed_sids {
            value = value.replace(sid, "[redacted]");
        }
        value
    }
    fn item(&self, value: &Value, domain: MediaDomain) -> Result<DownloadItem> {
        let remote_state = text(value, "state", 64)?;
        let status = state(&remote_state);
        let diagnostic = match remote_state.as_str() {
            "error" => Some(DownloadDiagnostic::Error),
            "missingFiles" => Some(DownloadDiagnostic::MissingFiles),
            "stalledDL" => Some(DownloadDiagnostic::Stalled),
            "metaDL" | "forcedMetaDL" => Some(DownloadDiagnostic::Metadata),
            _ if status == DownloadStatus::Unknown => Some(DownloadDiagnostic::UnknownState),
            _ => None,
        };
        let completed = status == DownloadStatus::Completed
            && fraction(value, "progress", 1.0)? == 1.0
            && value
                .get("amount_left")
                .map(|_| number(value, "amount_left"))
                .transpose()?
                .is_none_or(|n| n == 0);
        const UNKNOWN_ETA_SECONDS: u64 = 8_640_000;
        const MAX_ETA_SECONDS: u64 = 365 * 24 * 60 * 60;
        let eta = if completed {
            Some(0)
        } else {
            value
                .get("eta")
                .and_then(Value::as_u64)
                .filter(|n| *n != UNKNOWN_ETA_SECONDS && *n <= MAX_ETA_SECONDS)
        };
        Ok(DownloadItem {
            hash: hash(&text(value, "hash", 64)?).map_err(|_| QbitError::InvalidResponse)?,
            domain,
            name: self.redact(text(value, "name", 1024)?),
            category: self.category(value)?,
            status,
            diagnostic,
            message: None,
            progress: fraction(value, "progress", 1.0)?,
            size_bytes: number(value, "size")?,
            remaining_bytes: value
                .get("amount_left")
                .map(|_| number(value, "amount_left"))
                .transpose()?,
            download_bytes_per_second: number(value, "dlspeed")?,
            upload_bytes_per_second: number(value, "upspeed")?,
            eta_seconds: eta,
            ratio: fraction(value, "ratio", 1_000_000.0)?,
            cleanup_ready: false,
            seeding_seconds: value
                .get("seeding_time")
                .map(|_| number(value, "seeding_time"))
                .transpose()?,
            completed,
        })
    }
}
fn check_status(status: u16) -> Result<()> {
    match status {
        200..=299 => Ok(()),
        404 => Err(QbitError::NotFound),
        400 | 409 | 415 | 422 => Err(QbitError::Rejected),
        401 | 403 => Err(QbitError::Http(HttpError::Authentication)),
        _ => Err(QbitError::Http(HttpError::Transport)),
    }
}

pub async fn test_connection(
    operation: &HttpOperation<'_>,
    settings: &ProviderSettings,
    credentials: Option<&Credentials>,
) -> Result<ClientTest> {
    let mut session = Session::connect(operation, settings, credentials).await?;
    let version_path = if session.legacy {
        "version/qbittorrent"
    } else {
        "api/v2/app/version"
    };
    let response = session.get_raw(version_path, &[]).await?;
    check_status(response.status)?;
    let application_version = std::str::from_utf8(&response.body)
        .ok()
        .filter(|v| {
            v.len() <= 64
                && v.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b".-_".contains(&b))
        })
        .ok_or(QbitError::InvalidResponse)?
        .to_owned();
    let preferences = session
        .get("api/v2/app/preferences", "query/preferences", &[])
        .await?;
    validate_retention(session.version, &preferences)?;
    let queueing_enabled = preferences
        .get("queueing_enabled")
        .and_then(Value::as_bool)
        .ok_or(QbitError::InvalidResponse)?;
    let categories = session.categories().await?;
    let mut domains = Vec::new();
    let mut folders = Vec::new();
    let mut missing_categories = Vec::new();
    for domain in [MediaDomain::Tv, MediaDomain::Movies] {
        let Ok(configured) = scope(settings, domain) else {
            continue;
        };
        session.validate_add_options(configured)?;
        if !queueing_enabled && (configured.recent_priority == 1 || configured.older_priority == 1)
        {
            return Err(QbitError::UnsupportedFeature);
        }
        for category in
            std::iter::once(&configured.category).chain(configured.imported_category.iter())
        {
            if !categories.contains_key(category) {
                missing_categories.push(category.clone())
            }
        }
        // Authentication must also authorize scoped torrent reads; caps/version alone is insufficient.
        let items = session
            .raw_list(&[
                (session.scope_field().into(), configured.category.clone()),
                ("limit".into(), "1".into()),
            ])
            .await?;
        if items
            .iter()
            .any(|v| session.category(v).as_ref() != Ok(&configured.category))
        {
            return Err(QbitError::ScopeConflict);
        }
        let folder = preferences
            .get("save_path")
            .and_then(Value::as_str)
            .and_then(|base| {
                remote_root(
                    base,
                    categories.get(&configured.category).map(String::as_str),
                )
                .ok()
            })
            .map(|(path, _)| session.redact(path));
        folders.push((domain, folder));
        domains.push(domain);
    }
    Ok(ClientTest {
        folders,
        api_version: session.version.text(),
        application_version: session.redact(application_version),
        domains,
        missing_categories,
        queueing_enabled,
    })
}
pub async fn query(
    operation: &HttpOperation<'_>,
    settings: &ProviderSettings,
    credentials: Option<&Credentials>,
    request: &DownloadQuery,
) -> Result<DownloadPage> {
    if !(1..=500).contains(&request.limit) || request.offset > i32::MAX as u32 {
        return Err(QbitError::InvalidRequest);
    }
    let configured = scope(settings, request.domain)?;
    if request.imported && configured.imported_category.is_none() {
        return Err(QbitError::ScopeConflict);
    }
    let mut session = Session::connect(operation, settings, credentials).await?;
    query_page(&mut session, settings, request).await
}

async fn query_page(
    session: &mut Session<'_, '_>,
    settings: &ProviderSettings,
    request: &DownloadQuery,
) -> Result<DownloadPage> {
    if !(1..=500).contains(&request.limit) || request.offset > i32::MAX as u32 {
        return Err(QbitError::InvalidRequest);
    }
    let configured = scope(settings, request.domain)?;
    let selected = if request.imported {
        configured
            .imported_category
            .as_ref()
            .ok_or(QbitError::ScopeConflict)?
    } else {
        &configured.category
    };
    let raw = session
        .raw_list(&[
            (session.scope_field().into(), selected.clone()),
            ("offset".into(), request.offset.to_string()),
            ("limit".into(), request.limit.to_string()),
            ("sort".into(), "hash".into()),
        ])
        .await?;
    if raw.len() > request.limit as usize {
        return Err(QbitError::InvalidResponse);
    }
    let preferences = if raw.iter().any(|value| {
        matches!(
            value.get("state").and_then(Value::as_str),
            Some("metaDL" | "forcedMetaDL" | "pausedUP" | "stoppedUP")
        )
    }) {
        Some(
            session
                .get("api/v2/app/preferences", "query/preferences", &[])
                .await?,
        )
    } else {
        None
    };
    let mut items = Vec::new();
    let mut hashes = BTreeSet::new();
    for value in raw {
        if session.category(&value)? != *selected {
            return Err(QbitError::ScopeConflict);
        }
        let mut item = session.item(&value, request.domain)?;
        if let Some(preferences) = &preferences {
            apply_metadata_preferences(&mut item, preferences)?;
            if item.completed && observed_paused(&text(&value, "state", 64)?) {
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_err(|_| QbitError::InvalidResponse)?
                    .as_secs();
                item.cleanup_ready = seed_policy(
                    session.version,
                    &value,
                    &serde_json::json!({}),
                    preferences,
                    true,
                    now,
                )
                .is_ok_and(|policy| policy.ready == Some(true));
            }
        }
        if !hashes.insert(item.hash.clone()) {
            return Err(QbitError::InvalidResponse);
        }
        items.push(item);
    }
    let next_offset = if items.len() == request.limit as usize {
        Some(
            request
                .offset
                .checked_add(request.limit)
                .ok_or(QbitError::InvalidRequest)?,
        )
    } else {
        None
    };
    Ok(DownloadPage {
        domain: request.domain,
        offset: request.offset,
        limit: request.limit,
        next_offset,
        items,
    })
}
/// Bounded observation across both categories; offset pagination is not an atomic absence proof.
pub async fn refresh_pages(
    operation: &HttpOperation<'_>,
    settings: &ProviderSettings,
    credentials: Option<&Credentials>,
    domain: MediaDomain,
) -> Result<Vec<DownloadItem>> {
    use super::{MAX_REFRESH_BYTES, MAX_REFRESH_ITEMS};
    const PAGE_ITEMS: u32 = 500;
    let configured = scope(settings, domain)?;
    let mut session = Session::connect(operation, settings, credentials).await?;
    let mut items = Vec::new();
    let mut hashes = BTreeSet::new();
    for imported in [false, true] {
        if imported && configured.imported_category.is_none() {
            break;
        }
        let mut offset = 0;
        loop {
            let page = query_page(
                &mut session,
                settings,
                &DownloadQuery {
                    domain,
                    offset,
                    limit: PAGE_ITEMS,
                    imported,
                },
            )
            .await?;
            for item in page.items {
                if items.len() == MAX_REFRESH_ITEMS {
                    return Err(HttpError::ResponseTooLarge.into());
                }
                if !hashes.insert(item.hash.clone()) {
                    return Err(QbitError::InvalidResponse);
                }
                items.push(item);
            }
            match page.next_offset {
                None => break,
                Some(next) if next > offset && next <= MAX_REFRESH_ITEMS as u32 => offset = next,
                _ => return Err(HttpError::ResponseTooLarge.into()),
            }
        }
    }
    // A later page can renew authentication. Redact earlier rows against every SID observed.
    for item in &mut items {
        item.name = session.redact(std::mem::take(&mut item.name));
    }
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

#[derive(Deserialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
pub struct DownloadFilesQuery {
    pub domain: MediaDomain,
    pub hash: String,
}
#[derive(Serialize, ts_rs::TS)]
pub struct DownloadFiles {
    pub domain: MediaDomain,
    pub hash: String,
    pub files: Vec<DownloadFile>,
}
#[derive(Serialize, ts_rs::TS)]
pub struct DownloadFile {
    pub index: u32,
    pub name: String,
    pub size_bytes: u64,
    pub progress: f64,
    pub priority: u8,
}
impl Session<'_, '_> {
    // The files endpoint returns no hash or category. Callers bracket it with scoped reads.
    async fn raw_files(&mut self, expected: &str) -> Result<Vec<TorrentFile>> {
        let path = format!("query/propertiesFiles/{expected}");
        let value = self
            .get(
                "api/v2/torrents/files",
                &path,
                &if self.legacy {
                    vec![]
                } else {
                    vec![("hash".into(), expected.into())]
                },
            )
            .await?;
        let Value::Array(values) = value else {
            return Err(QbitError::InvalidResponse);
        };
        if values.len() > 4096 {
            return Err(QbitError::InvalidResponse);
        }
        let mut indexes = BTreeSet::new();
        let mut files = Vec::new();
        for (position, value) in values.iter().enumerate() {
            let index = if self.version >= Version(2, 8, 2) {
                u32::try_from(number(value, "index")?).map_err(|_| QbitError::InvalidResponse)?
            } else {
                position as u32
            };
            if !indexes.insert(index) {
                return Err(QbitError::InvalidResponse);
            }
            let name = text(value, "name", 4096)?;
            // Remote names remain relative; a later path mapper decides filesystem ownership.
            if name.starts_with('/')
                || name.starts_with('\\')
                || name.contains(':')
                || name
                    .split(['/', '\\'])
                    .any(|part| matches!(part, "." | ".." | ""))
            {
                return Err(QbitError::InvalidResponse);
            }
            let priority =
                u8::try_from(number(value, "priority")?).map_err(|_| QbitError::InvalidResponse)?;
            if ![0, 1, 4, 6, 7].contains(&priority) {
                return Err(QbitError::InvalidResponse);
            }
            files.push(TorrentFile {
                index,
                name,
                size_bytes: number(value, "size")?,
                progress: fraction(value, "progress", 1.0)?,
                priority,
            });
        }
        Ok(files)
    }
}
pub async fn files(
    operation: &HttpOperation<'_>,
    settings: &ProviderSettings,
    credentials: Option<&Credentials>,
    request: &DownloadFilesQuery,
) -> Result<DownloadFiles> {
    scope(settings, request.domain)?;
    let expected = hash(&request.hash)?;
    let mut session = Session::connect(operation, settings, credentials).await?;
    let before = session
        .find(request.domain, &expected)
        .await?
        .ok_or(QbitError::NotFound)?;
    let category = session.category(&before)?;
    let files = session.raw_files(&expected).await?;
    session
        .find_in_category(request.domain, &expected, &category)
        .await?;
    let files = files
        .into_iter()
        .map(|file| DownloadFile {
            index: file.index,
            name: session.redact(file.name),
            size_bytes: file.size_bytes,
            progress: file.progress,
            priority: file.priority,
        })
        .collect();
    Ok(DownloadFiles {
        domain: request.domain,
        hash: expected,
        files,
    })
}
pub async fn details(
    operation: &HttpOperation<'_>,
    settings: &ProviderSettings,
    credentials: Option<&Credentials>,
    target: &MediaTarget,
    expected: &str,
) -> Result<TorrentDetails> {
    let domain = target_domain(target)?;
    scope(settings, domain)?;
    let expected = hash(expected)?;
    let mut session = Session::connect(operation, settings, credentials).await?;
    let before = session
        .find(domain, &expected)
        .await?
        .ok_or(QbitError::NotFound)?;
    let category = session.category(&before)?;
    let files = session.raw_files(&expected).await?;
    let path = format!("query/propertiesGeneral/{expected}");
    let properties = session
        .get(
            "api/v2/torrents/properties",
            &path,
            &if session.legacy {
                vec![]
            } else {
                vec![("hash".into(), expected.clone())]
            },
        )
        .await?;
    let value = session
        .find_in_category(domain, &expected, &category)
        .await?;
    if before.get("save_path") != value.get("save_path")
        || before.get("content_path") != value.get("content_path")
    {
        return Err(QbitError::Unstable);
    }
    let mut item = session.item(&value, domain)?;
    let save_path = if value.get("save_path").is_some() {
        text(&value, "save_path", 4096)?
    } else {
        text(&properties, "save_path", 4096)?
    };
    let content_path = if session.version >= Version(2, 6, 1) {
        let path = text(&value, "content_path", 4096)?;
        if item.completed
            && (path.is_empty()
                || path.trim_end_matches(['/', '\\']) == save_path.trim_end_matches(['/', '\\']))
        {
            return Err(QbitError::InvalidResponse);
        }
        (!path.is_empty()).then_some(path)
    } else if files.is_empty() {
        None
    } else {
        let roots = files
            .iter()
            .map(|f| f.name.split(['/', '\\']).next().unwrap_or(""))
            .collect::<BTreeSet<_>>();
        if roots.len() == 1 {
            Some(format!(
                "{}/{}",
                save_path.trim_end_matches(['/', '\\']),
                roots.first().unwrap()
            ))
        } else {
            None
        }
    };
    let preferences = session
        .get("api/v2/app/preferences", "query/preferences", &[])
        .await?;
    apply_metadata_preferences(&mut item, &preferences)?;
    let now_seconds = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|_| QbitError::InvalidResponse)?
        .as_secs();
    let seed_policy = seed_policy(
        session.version,
        &value,
        &properties,
        &preferences,
        item.completed,
        now_seconds,
    )?;
    Ok(TorrentDetails {
        force_start: value.get("force_start").and_then(Value::as_bool),
        item,
        save_path,
        content_path,
        files,
        properties,
        seed_policy,
    })
}
/// Private protocol facts: no serialization/debugging of remote filesystem paths.
#[derive(Clone)]
pub struct ClientStatus {
    pub domain: MediaDomain,
    pub remote_root: String,
    pub root_source: RootSource,
    pub locality: EndpointLocality,
    pub removes_completed_downloads: bool,
    pub(crate) sorting_mode: std::result::Result<Option<&'static str>, ()>,
}
/// A client can report retention and sorting even when its path is unusable.
/// Expose these settings without inventing an output path for import callers.
#[derive(Clone, Copy)]
pub(crate) struct StatusWithoutOutput {
    pub locality: EndpointLocality,
    pub removes_completed_downloads: bool,
    pub sorting_mode: std::result::Result<Option<&'static str>, ()>,
}
impl StatusWithoutOutput {
    pub fn new(locality: EndpointLocality, removes_completed_downloads: bool) -> Self {
        Self {
            locality,
            removes_completed_downloads,
            sorting_mode: Ok(None),
        }
    }
}
#[derive(Clone)]
pub(crate) enum ClientStatusSnapshot {
    Status(ClientStatus),
    OutputMissing(StatusWithoutOutput),
    OutputInvalid(StatusWithoutOutput),
}
impl ClientStatusSnapshot {
    fn into_status(self) -> Result<ClientStatus> {
        match self {
            Self::Status(status) => Ok(status),
            Self::OutputMissing(_) | Self::OutputInvalid(_) => Err(QbitError::InvalidResponse),
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RootSource {
    Default,
    Category,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EndpointLocality {
    Loopback,
    Unknown,
}
pub(crate) fn endpoint_locality(endpoint: &str) -> Result<EndpointLocality> {
    let url = url::Url::parse(endpoint).map_err(|_| QbitError::InvalidRequest)?;
    let loopback = match url.host() {
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        Some(url::Host::Domain(name)) => {
            name.trim_end_matches('.').eq_ignore_ascii_case("localhost")
        }
        _ => false,
    };
    Ok(if loopback {
        EndpointLocality::Loopback
    } else {
        EndpointLocality::Unknown
    })
}
pub(crate) fn validate_remote_path(path: &str) -> Result<()> {
    if path.is_empty()
        || path.len() > 4096
        || path.chars().any(char::is_control)
        || path
            .split(['/', '\\'])
            .any(|part| part == "." || part == "..")
    {
        return Err(QbitError::InvalidResponse);
    }
    // Drive-relative paths and device namespaces cannot be resolved without remote OS state.
    if path.contains(':')
        && !(path.len() >= 3
            && path.as_bytes()[0].is_ascii_alphabetic()
            && path.as_bytes()[1] == b':'
            && matches!(path.as_bytes()[2], b'/' | b'\\')
            && !path[2..].contains(':'))
    {
        return Err(QbitError::InvalidResponse);
    }
    if path.starts_with("\\\\") || path.starts_with("//") {
        let parts = path[2..]
            .split(['/', '\\'])
            .filter(|p| !p.is_empty())
            .collect::<Vec<_>>();
        if parts.len() < 2 || matches!(parts[0], "?" | ".") {
            return Err(QbitError::InvalidResponse);
        }
    } else if path.starts_with('\\') {
        return Err(QbitError::InvalidResponse);
    }
    Ok(())
}
pub(crate) fn remote_root(default: &str, category: Option<&str>) -> Result<(String, RootSource)> {
    validate_remote_path(default)?;
    let rooted = |p: &str| {
        p.starts_with('/') || p.starts_with("\\\\") || (p.len() >= 3 && p.as_bytes()[1] == b':')
    };
    if !rooted(default) {
        return Err(QbitError::InvalidResponse);
    }
    let Some(category) = category.filter(|p| !p.trim().is_empty()) else {
        return Ok((default.to_owned(), RootSource::Default));
    };
    validate_remote_path(category)?;
    let path = if rooted(category) {
        category.to_owned()
    } else {
        let separator = if default.contains('\\') { '\\' } else { '/' };
        let relative = category.replace(['/', '\\'], &separator.to_string());
        format!(
            "{}{separator}{relative}",
            default.trim_end_matches(['/', '\\'])
        )
    };
    validate_remote_path(&path)?;
    Ok((path, RootSource::Category))
}
pub async fn client_status(
    operation: &HttpOperation<'_>,
    settings: &ProviderSettings,
    credentials: Option<&Credentials>,
    domain: MediaDomain,
) -> Result<ClientStatus> {
    client_status_snapshot(operation, settings, credentials, domain)
        .await?
        .into_status()
}
pub(crate) async fn client_status_snapshot(
    operation: &HttpOperation<'_>,
    settings: &ProviderSettings,
    credentials: Option<&Credentials>,
    domain: MediaDomain,
) -> Result<ClientStatusSnapshot> {
    let configured = scope(settings, domain)?;
    let mut session = Session::connect(operation, settings, credentials).await?;
    let preferences = session
        .get("api/v2/app/preferences", "query/preferences", &[])
        .await?;
    let categories = if session.legacy {
        BTreeMap::new()
    } else {
        session.categories().await?
    };
    status_from_preferences(
        session.version,
        &preferences,
        categories.get(&configured.category).map(String::as_str),
        domain,
        endpoint_locality(settings.endpoint())?,
    )
}
fn status_from_preferences(
    version: Version,
    preferences: &Value,
    category: Option<&str>,
    domain: MediaDomain,
    locality: EndpointLocality,
) -> Result<ClientStatusSnapshot> {
    if !preferences.is_object() {
        return Err(QbitError::InvalidResponse);
    }
    // Unrelated malformed protocol fields must not become a path diagnosis.
    let removes_completed_downloads = removes_completed_downloads(version, preferences)?;
    let partial = StatusWithoutOutput::new(locality, removes_completed_downloads);
    match preferences.get("save_path") {
        None | Some(Value::Null) => return Ok(ClientStatusSnapshot::OutputMissing(partial)),
        Some(Value::String(value)) if value.is_empty() => {
            return Ok(ClientStatusSnapshot::OutputMissing(partial));
        }
        _ => {}
    }
    let Ok(default) = text(preferences, "save_path", 4096) else {
        return Ok(ClientStatusSnapshot::OutputInvalid(partial));
    };
    let Ok((remote_root, root_source)) = remote_root(&default, category) else {
        return Ok(ClientStatusSnapshot::OutputInvalid(partial));
    };
    Ok(ClientStatusSnapshot::Status(ClientStatus {
        sorting_mode: Ok(None),
        domain,
        remote_root,
        root_source,
        locality,
        removes_completed_downloads,
    }))
}
fn verify_tags(torrent: &Value, requested: &[String]) -> Result<()> {
    let raw = text(torrent, "tags", 16_384)?;
    let tags = if raw.is_empty() {
        Vec::new()
    } else {
        raw.split(',').map(str::trim).collect::<Vec<_>>()
    };
    if tags.len() > 256
        || tags.iter().any(|tag| tag.is_empty() || tag.len() > 256)
        || requested.iter().any(|tag| !tags.contains(&tag.as_str()))
    {
        return Err(QbitError::InvalidResponse);
    }
    Ok(())
}
pub use super::{DownloadContentLayout as ContentLayout, DownloadInitialState as InitialState};
#[derive(Default, Clone)]
pub struct FloodReleaseMetadata {
    pub quality: Option<String>,
    pub languages: Vec<String>,
    pub release_group: Option<String>,
    pub year: Option<i64>,
    pub indexer_id: uuid::Uuid,
}
#[derive(Default)]
pub struct QbitOptions {
    pub tags: Vec<String>,
    pub ratio_limit: Option<f64>,
    pub seeding_minutes: Option<i64>,
    pub inactive_seeding_minutes: Option<i64>,
    /// Limits of the indexer. They raise the release's own limits where the API has share
    /// limits, and are left out where it has none.
    pub preferred_ratio: Option<f64>,
    pub preferred_minutes: Option<i64>,
    pub flood_metadata: Option<FloodReleaseMetadata>,
}
/// A caller must persist target + identity + intent before invoking these external mutations.
/// Category membership proves domain, not association with a particular episode/movie.
pub enum Control {
    Pause,
    Resume,
    Remove {
        delete_files: bool,
    },
    Priority {
        first: bool,
    },
    MarkImported,
    ChangeCategory,
    ShareLimits {
        ratio: f64,
        seeding_minutes: i64,
        inactive_seeding_minutes: Option<i64>,
    },
    FilePriority {
        indexes: Vec<u32>,
        priority: u8,
    },
    ForceStart {
        enabled: bool,
    },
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
    let configured = scope(settings, domain)?;
    let expected = hash(expected)?;
    let mut session = Session::connect(operation, settings, credentials).await?;
    let item = session
        .find(domain, &expected)
        .await?
        .ok_or(QbitError::NotFound)?;
    let original_category = session.category(&item)?;
    let mut destination = original_category.as_str();
    let mut selected_files = BTreeMap::new();
    let action = match action {
        Control::ShareLimits {
            ratio,
            seeding_minutes,
            inactive_seeding_minutes: None,
        } if session.version >= Version(2, 9, 2) => {
            let preserved = item
                .get("inactive_seeding_time_limit")
                .and_then(Value::as_i64)
                .filter(|n| (-2..=i32::MAX as i64).contains(n))
                .ok_or(QbitError::InvalidResponse)?;
            Control::ShareLimits {
                ratio,
                seeding_minutes,
                inactive_seeding_minutes: Some(preserved),
            }
        }
        action => action,
    };
    let mut args = vec![("hashes".into(), expected.clone())];
    let (modern, legacy) = match &action {
        Control::Pause => {
            if session.legacy {
                args[0].0 = "hash".into()
            }
            (
                if session.version >= Version(2, 11, 0) {
                    "api/v2/torrents/stop"
                } else {
                    "api/v2/torrents/pause"
                },
                "command/pause",
            )
        }
        Control::Resume => {
            if session.legacy {
                args[0].0 = "hash".into()
            }
            (
                if session.version >= Version(2, 11, 0) {
                    "api/v2/torrents/start"
                } else {
                    "api/v2/torrents/resume"
                },
                "command/resume",
            )
        }
        Control::Remove { delete_files } => {
            if !session.legacy {
                args.push(("deleteFiles".into(), delete_files.to_string()))
            }
            (
                "api/v2/torrents/delete",
                if *delete_files {
                    "command/deletePerm"
                } else {
                    "command/delete"
                },
            )
        }
        Control::Priority { first } => {
            let preferences = session
                .get("api/v2/app/preferences", "query/preferences", &[])
                .await?;
            if preferences.get("queueing_enabled").and_then(Value::as_bool) != Some(true) {
                return Err(QbitError::UnsupportedFeature);
            }
            if *first {
                ("api/v2/torrents/topPrio", "command/topPrio")
            } else {
                ("api/v2/torrents/bottomPrio", "command/bottomPrio")
            }
        }
        Control::MarkImported | Control::ChangeCategory => {
            let category = configured
                .imported_category
                .as_ref()
                .ok_or(QbitError::UnsupportedFeature)?;
            if session.imported(
                &item,
                domain,
                category,
                matches!(action, Control::MarkImported),
            )? {
                return Ok(());
            }
            // Category changes can move files under automatic torrent management; caller intent is explicit.
            destination = category;
            session.ensure_category(category).await?;
            args.push((session.scope_field().into(), category.clone()));
            (
                "api/v2/torrents/setCategory",
                if session.scope_field() == "label" {
                    "command/setLabel"
                } else {
                    "command/setCategory"
                },
            )
        }
        Control::ShareLimits {
            ratio,
            seeding_minutes,
            inactive_seeding_minutes,
        } => {
            if session.version < Version(2, 0, 1)
                || !ratio.is_finite()
                || (*ratio < 0.0 && *ratio != -1.0 && *ratio != -2.0)
                || *ratio > 1_000_000.0
                || *seeding_minutes < -2
                || *seeding_minutes > i32::MAX as i64
            {
                return Err(QbitError::UnsupportedFeature);
            }
            args.push(("ratioLimit".into(), ratio.to_string()));
            args.push(("seedingTimeLimit".into(), seeding_minutes.to_string()));
            if let Some(minutes) = inactive_seeding_minutes {
                if session.version < Version(2, 9, 2) || !(-2..=i32::MAX as i64).contains(minutes) {
                    return Err(QbitError::UnsupportedFeature);
                }
                args.push(("inactiveSeedingTimeLimit".into(), minutes.to_string()));
            }
            // Newer versions require these too. Send back what the torrent has.
            for (since, parameter, field) in [
                (Version(2, 12, 0), "shareLimitAction", "share_limit_action"),
                (Version(2, 15, 3), "shareLimitsMode", "share_limits_mode"),
            ] {
                if session.version >= since {
                    args.push((parameter.into(), text(&item, field, 64)?));
                }
            }
            ("api/v2/torrents/setShareLimits", "")
        }
        Control::FilePriority { indexes, priority } => {
            if indexes.is_empty() || indexes.len() > 4096 || ![0, 1, 6, 7].contains(priority) {
                return Err(QbitError::InvalidRequest);
            }
            if indexes.len() > 1 && session.version < Version(2, 2, 0) {
                return Err(QbitError::UnsupportedFeature);
            }
            let requested = indexes.iter().copied().collect::<BTreeSet<_>>();
            if requested.len() != indexes.len() {
                return Err(QbitError::InvalidRequest);
            }
            for file in session.raw_files(&expected).await? {
                if requested.contains(&file.index) {
                    selected_files.insert(file.index, (file.name, file.size_bytes));
                }
            }
            if selected_files.len() != indexes.len() {
                return Err(QbitError::InvalidRequest);
            }
            args[0].0 = "hash".into();
            args.push((
                "id".into(),
                indexes
                    .iter()
                    .map(u32::to_string)
                    .collect::<Vec<_>>()
                    .join("|"),
            ));
            args.push(("priority".into(), priority.to_string()));
            ("api/v2/torrents/filePrio", "command/setFilePrio")
        }
        Control::ForceStart { enabled } => {
            args.push(("value".into(), enabled.to_string()));
            ("api/v2/torrents/setForceStart", "command/setForceStart")
        }
    };
    // Check again after any read needed to build the mutation; never trust category from an earlier page.
    let current = session
        .find(domain, &expected)
        .await?
        .ok_or(QbitError::NotFound)?;
    if matches!(action, Control::MarkImported | Control::ChangeCategory) {
        if session.imported(
            &current,
            domain,
            destination,
            matches!(action, Control::MarkImported),
        )? {
            return Ok(());
        }
    } else if session.category(&current)? != original_category {
        return Err(QbitError::ScopeConflict);
    }
    if matches!(action, Control::Pause | Control::Resume) {
        let state = text(&current, "state", 64)?;
        if !observed_paused(&state) && !observed_running(&state) {
            return Err(QbitError::Rejected);
        }
        if observed_paused(&state) == matches!(action, Control::Pause) {
            return Ok(());
        }
    }
    if matches!(action, Control::ShareLimits { .. })
        && item.get("inactive_seeding_time_limit") != current.get("inactive_seeding_time_limit")
    {
        return Err(QbitError::Unstable);
    }
    session
        .mutate(modern, legacy, HttpRequestBody::Form(args))
        .await?;
    if matches!(action, Control::Remove { .. }) {
        return match session.find(domain, &expected).await {
            Ok(None) => Ok(()),
            _ => Err(QbitError::MutationUnknown),
        };
    }
    let mut polls = 0;
    let after = loop {
        let after = session
            .find_in_category(domain, &expected, destination)
            .await
            .map_err(|_| QbitError::MutationUnknown)?;
        // The client publishes state on its own refresh timer (1.5 s by default), so an accepted
        // stop or start reads back as the old state at first.
        let state = after.get("state").and_then(Value::as_str).unwrap_or("");
        let stale = match action {
            Control::Pause => observed_running(state),
            Control::Resume => observed_paused(state),
            _ => false,
        };
        if !stale || polls == SETTLE_POLLS {
            break after;
        }
        polls += 1;
        tokio::time::sleep(SETTLE_DELAY).await;
    };
    if let Control::FilePriority { priority, .. } = action {
        let files = session
            .raw_files(&expected)
            .await
            .map_err(|_| QbitError::MutationUnknown)?;
        session
            .find_in_category(domain, &expected, destination)
            .await
            .map_err(|_| QbitError::MutationUnknown)?;
        for file in files {
            if let Some((name, size)) = selected_files.remove(&file.index)
                && (file.name != name
                    || file.size_bytes != size
                    || (file.priority != priority && !(priority == 1 && file.priority == 4)))
            {
                return Err(QbitError::MutationUnknown);
            }
        }
        return if selected_files.is_empty() {
            Ok(())
        } else {
            Err(QbitError::MutationUnknown)
        };
    }
    session
        .verify_control(domain, &expected, &action, &after)
        .await
        .map_err(|_| QbitError::MutationUnknown)
}
impl Session<'_, '_> {
    async fn verify_control(
        &mut self,
        domain: MediaDomain,
        expected: &str,
        action: &Control,
        after: &Value,
    ) -> Result<()> {
        let observed = match action {
            Control::Pause => observed_paused(&text(after, "state", 64)?),
            Control::Resume => {
                let state = text(after, "state", 64)?;
                observed_running(&state) || settling(&state)
            }
            Control::MarkImported => self.item(after, domain)?.completed,
            Control::ChangeCategory => true, // find_in_category verified the destination.
            Control::ForceStart { enabled } => {
                after.get("force_start").and_then(Value::as_bool) == Some(*enabled)
            }
            Control::ShareLimits {
                ratio,
                seeding_minutes,
                inactive_seeding_minutes,
            } => {
                after.get("ratio_limit").and_then(Value::as_f64) == Some(*ratio)
                    && after.get("seeding_time_limit").and_then(Value::as_i64)
                        == Some(*seeding_minutes)
                    && inactive_seeding_minutes.is_none_or(|n| {
                        after
                            .get("inactive_seeding_time_limit")
                            .and_then(Value::as_i64)
                            == Some(n)
                    })
            }
            Control::Priority { first } => {
                let priority = number(after, "priority")?;
                if *first {
                    priority == 1
                } else {
                    let last = self
                        .raw_list(&[
                            ("sort".into(), "priority".into()),
                            ("reverse".into(), "true".into()),
                            ("limit".into(), "1".into()),
                        ])
                        .await?;
                    last.len() == 1
                        && priority > 0
                        && number(&last[0], "priority")? == priority
                        && hash(&text(&last[0], "hash", 64)?)? == expected
                        && self.category(&last[0])? == self.category(after)?
                }
            }
            _ => false,
        };
        if observed {
            Ok(())
        } else {
            Err(QbitError::MutationUnknown)
        }
    }
}
/// Input is deliberately not Debug/Serialize: URLs and torrent metadata may contain passkeys.
pub enum AddSource {
    Magnet(String),
    Url(String),
    Torrent { filename: String, bytes: Vec<u8> },
}
#[derive(Debug, PartialEq, Eq)]
pub enum AddOutcome {
    AlreadyPresent {
        hash: String,
    },
    /// Identity/domain and explicitly checked options were observed, not filesystem layout.
    Observed {
        hash: String,
    },
    Pending {
        hashes: Vec<String>,
    },
}
pub(crate) fn digest_hex(algorithm: &'static ring::digest::Algorithm, data: &[u8]) -> String {
    ring::digest::digest(algorithm, data)
        .as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}
pub(crate) fn magnet_hashes(value: &str) -> Result<Vec<String>> {
    if value.len() > 16384 || value.chars().any(char::is_control) {
        return Err(QbitError::InvalidRequest);
    }
    let url = url::Url::parse(value).map_err(|_| QbitError::InvalidRequest)?;
    if url.scheme() != "magnet" || url.host_str().is_some() || url.fragment().is_some() {
        return Err(QbitError::InvalidRequest);
    }
    let mut identities = BTreeSet::new();
    for (_, xt) in url.query_pairs().filter(|(key, _)| key == "xt") {
        if let Some(v1) = xt.strip_prefix("urn:btih:") {
            if v1.len() == 40 {
                identities.insert(hash(v1)?);
            } else if v1.len() == 32 {
                let mut bits = 0u32;
                let mut count = 0;
                let mut bytes = Vec::new();
                for c in v1.bytes() {
                    let value = match c.to_ascii_uppercase() {
                        b'A'..=b'Z' => c.to_ascii_uppercase() - b'A',
                        b'2'..=b'7' => c - b'2' + 26,
                        _ => return Err(QbitError::InvalidRequest),
                    };
                    bits = (bits << 5) | u32::from(value);
                    count += 5;
                    if count >= 8 {
                        count -= 8;
                        bytes.push((bits >> count) as u8);
                        bits &= (1 << count) - 1;
                    }
                }
                identities.insert(bytes.iter().map(|b| format!("{b:02x}")).collect());
            } else {
                return Err(QbitError::InvalidRequest);
            }
        } else if let Some(v2) = xt.strip_prefix("urn:btmh:1220") {
            if v2.len() != 64 {
                return Err(QbitError::InvalidRequest);
            }
            identities.insert(hash(v2)?);
        } else {
            return Err(QbitError::InvalidRequest);
        }
    }
    if identities.is_empty()
        || identities.iter().filter(|id| id.len() == 40).count() > 1
        || identities.iter().filter(|id| id.len() == 64).count() > 1
    {
        return Err(QbitError::InvalidRequest);
    }
    Ok(identities.into_iter().collect())
}
#[derive(Clone, Copy, PartialEq)]
enum TorrentField {
    Other,
    Info,
    Files,
    Path,
    Name,
    Tree,
}

struct Decoder<'a> {
    bytes: &'a [u8],
    position: usize,
    nodes: usize,
}
impl<'a> Decoder<'a> {
    fn string(&mut self) -> Result<&'a [u8]> {
        let start = self.position;
        while self
            .bytes
            .get(self.position)
            .is_some_and(u8::is_ascii_digit)
        {
            self.position += 1;
        }
        if self.position == start
            || self.position - start > 8
            || self.bytes.get(self.position) != Some(&b':')
        {
            return Err(QbitError::InvalidRequest);
        }
        let digits = &self.bytes[start..self.position];
        if digits.len() > 1 && digits[0] == b'0' {
            return Err(QbitError::InvalidRequest);
        }
        let length = std::str::from_utf8(digits)
            .ok()
            .and_then(|s| s.parse::<usize>().ok())
            .ok_or(QbitError::InvalidRequest)?;
        self.position += 1;
        let end = self
            .position
            .checked_add(length)
            .filter(|n| *n <= self.bytes.len())
            .ok_or(QbitError::InvalidRequest)?;
        let slice = &self.bytes[self.position..end];
        self.position = end;
        Ok(slice)
    }
    fn value(&mut self, depth: usize) -> Result<()> {
        self.walk(depth, TorrentField::Other, &mut |_| {})
    }
    fn walk(
        &mut self,
        depth: usize,
        field: TorrentField,
        visit: &mut dyn FnMut(&[u8]),
    ) -> Result<()> {
        use TorrentField::*;
        self.nodes += 1;
        if depth > 32 || self.nodes > 20000 {
            return Err(QbitError::InvalidRequest);
        }
        match self.bytes.get(self.position).copied() {
            Some(b'0'..=b'9') => {
                let text = self.string()?;
                if field == Name {
                    visit(text);
                }
            }
            Some(b'i') => {
                self.position += 1;
                let start = self.position;
                while self.bytes.get(self.position).is_some_and(|b| *b != b'e') {
                    self.position += 1;
                    if self.position - start > 20 {
                        return Err(QbitError::InvalidRequest);
                    }
                }
                if self.bytes.get(self.position) != Some(&b'e') {
                    return Err(QbitError::InvalidRequest);
                }
                let raw = std::str::from_utf8(&self.bytes[start..self.position])
                    .map_err(|_| QbitError::InvalidRequest)?;
                if raw.parse::<i64>().is_err()
                    || raw == "-0"
                    || raw.starts_with('+')
                    || (raw.len() > 1 && raw.starts_with('0'))
                    || raw.starts_with("-0")
                {
                    return Err(QbitError::InvalidRequest);
                }
                self.position += 1;
            }
            Some(b'l') => {
                self.position += 1;
                while self.bytes.get(self.position) != Some(&b'e') {
                    if field == Path {
                        let name = self.string()?;
                        if self.bytes.get(self.position) == Some(&b'e') {
                            visit(name);
                        }
                    } else {
                        self.walk(depth + 1, field, visit)?;
                    }
                }
                self.position += 1;
            }
            Some(b'd') => {
                self.position += 1;
                let mut previous: Option<&[u8]> = None;
                while self.bytes.get(self.position) != Some(&b'e') {
                    let key = self.string()?;
                    if previous.is_some_and(|p| p >= key) {
                        return Err(QbitError::InvalidRequest);
                    }
                    let child = match (field, key) {
                        (Info, b"name" | b"name.utf-8") => Name,
                        (Info, b"files") => Files,
                        (Files, b"path" | b"path.utf-8") => Path,
                        (Info, b"file tree") => Tree,
                        (Tree, _) => {
                            if self.bytes[self.position..].starts_with(b"d0:") {
                                visit(key);
                            }
                            Tree
                        }
                        _ => Other,
                    };
                    previous = Some(key);
                    self.walk(depth + 1, child, visit)?;
                }
                self.position += 1;
            }
            _ => return Err(QbitError::InvalidRequest),
        }
        Ok(())
    }
}

pub(crate) fn torrent_has_blocked_file(
    bytes: &[u8],
    blocked: impl Fn(&[u8]) -> bool,
) -> Result<bool> {
    let mut decoder = Decoder {
        bytes,
        position: 1,
        nodes: 0,
    };
    let mut found = false;
    while bytes.get(decoder.position) != Some(&b'e') {
        if decoder.string()? == b"info" {
            decoder.walk(1, TorrentField::Info, &mut |name| found |= blocked(name))?;
            return Ok(found);
        }
        decoder.value(1)?;
    }
    Err(QbitError::InvalidRequest)
}

/// Walk bencode without reserializing: info hashes cover the original byte slice.
pub(crate) fn torrent_hashes(bytes: &[u8]) -> Result<Vec<String>> {
    if bytes.is_empty() || bytes.len() > super::http::MAX_BODY_BYTES || bytes[0] != b'd' {
        return Err(QbitError::InvalidRequest);
    }
    let mut decoder = Decoder {
        bytes,
        position: 1,
        nodes: 0,
    };
    let mut info = None;
    let mut previous: Option<Vec<u8>> = None;
    while decoder.bytes.get(decoder.position) != Some(&b'e') {
        let key = decoder.string()?.to_vec();
        if previous.as_ref().is_some_and(|p| p >= &key) {
            return Err(QbitError::InvalidRequest);
        }
        previous = Some(key.clone());
        let start = decoder.position;
        decoder.value(1)?;
        if key == b"info" {
            if bytes.get(start) != Some(&b'd') {
                return Err(QbitError::InvalidRequest);
            }
            info = Some(&bytes[start..decoder.position]);
        }
    }
    if decoder.position + 1 != bytes.len() {
        return Err(QbitError::InvalidRequest);
    }
    let info = info.ok_or(QbitError::InvalidRequest)?;
    let mut fields = Decoder {
        bytes: info,
        position: 1,
        nodes: 0,
    };
    let mut v1 = false;
    let mut v2 = false;
    while fields.bytes.get(fields.position) != Some(&b'e') {
        let key = fields.string()?.to_vec();
        let start = fields.position;
        fields.value(1)?;
        if key == b"pieces" {
            v1 = true;
        }
        if key == b"meta version" {
            if &info[start..fields.position] != b"i2e" {
                return Err(QbitError::InvalidRequest);
            }
            v2 = true;
        }
    }
    let mut result = Vec::new();
    if v1 {
        result.push(digest_hex(&ring::digest::SHA1_FOR_LEGACY_USE_ONLY, info));
    }
    if v2 {
        result.push(digest_hex(&ring::digest::SHA256, info));
    }
    if result.is_empty() {
        return Err(QbitError::InvalidRequest);
    }
    Ok(result)
}
/// The output name a torrent client takes from the metainfo: `info.name`, preferring its
/// `name.utf-8` variant. Naming input only; the info hashes remain the download identities.
pub(crate) fn torrent_content_name(bytes: &[u8]) -> Option<String> {
    struct Walk<'a> {
        bytes: &'a [u8],
        pos: usize,
        nodes: usize,
    }
    impl<'a> Walk<'a> {
        fn string(&mut self) -> Option<&'a [u8]> {
            let start = self.pos;
            while self.bytes.get(self.pos).is_some_and(u8::is_ascii_digit) {
                self.pos += 1;
            }
            if self.pos == start || self.pos - start > 8 || self.bytes.get(self.pos) != Some(&b':')
            {
                return None;
            }
            let length: usize = std::str::from_utf8(&self.bytes[start..self.pos])
                .ok()?
                .parse()
                .ok()?;
            self.pos += 1;
            let end = self
                .pos
                .checked_add(length)
                .filter(|n| *n <= self.bytes.len())?;
            let slice = &self.bytes[self.pos..end];
            self.pos = end;
            Some(slice)
        }
        fn skip(&mut self, depth: usize) -> Option<()> {
            self.nodes += 1;
            if depth > 32 || self.nodes > 20000 {
                return None;
            }
            match self.bytes.get(self.pos).copied()? {
                b'0'..=b'9' => {
                    self.string()?;
                }
                b'i' => {
                    self.pos += 1;
                    let start = self.pos;
                    while self.bytes.get(self.pos) != Some(&b'e') {
                        self.pos += 1;
                        if self.pos - start > 20 {
                            return None;
                        }
                    }
                    self.pos += 1;
                }
                b'l' => {
                    self.pos += 1;
                    while self.bytes.get(self.pos) != Some(&b'e') {
                        self.skip(depth + 1)?;
                    }
                    self.pos += 1;
                }
                b'd' => {
                    self.pos += 1;
                    while self.bytes.get(self.pos) != Some(&b'e') {
                        self.string()?;
                        self.skip(depth + 1)?;
                    }
                    self.pos += 1;
                }
                _ => return None,
            }
            Some(())
        }
    }
    if bytes.first() != Some(&b'd') {
        return None;
    }
    let mut walk = Walk {
        bytes,
        pos: 1,
        nodes: 0,
    };
    let mut info = None;
    while walk.bytes.get(walk.pos) != Some(&b'e') {
        let key = walk.string()?;
        let start = walk.pos;
        walk.skip(1)?;
        if key == b"info" && bytes.get(start) == Some(&b'd') {
            info = Some(&bytes[start..walk.pos]);
        }
    }
    let info = info?;
    let mut fields = Walk {
        bytes: info,
        pos: 1,
        nodes: 0,
    };
    let mut name = None;
    let mut utf8 = None;
    while fields.bytes.get(fields.pos) != Some(&b'e') {
        let key = fields.string()?;
        let start = fields.pos;
        fields.skip(1)?;
        if key == b"name" || key == b"name.utf-8" {
            let mut value = Walk {
                bytes: info,
                pos: start,
                nodes: 0,
            };
            // A legacy name in another encoding must not hide the UTF-8 variant.
            if let Some(raw) = value.string()
                && let Ok(text) = std::str::from_utf8(raw)
            {
                if key == b"name.utf-8" {
                    utf8 = Some(text.to_owned());
                } else {
                    name = Some(text.to_owned());
                }
            }
        }
    }
    utf8.or(name)
}
// None denotes an omitted field; Some("") explicitly advertises no such hash kind.
fn remote_alias(item: &Value, key: &str, length: usize) -> Result<Option<String>> {
    let Some(value) = item.get(key) else {
        return Ok(None);
    };
    let value = value.as_str().ok_or(QbitError::InvalidResponse)?;
    if value.is_empty() {
        return Ok(Some(String::new()));
    }
    if value.len() != length {
        return Err(QbitError::InvalidResponse);
    }
    hash(value)
        .map(Some)
        .map_err(|_| QbitError::InvalidResponse)
}
impl Session<'_, '_> {
    async fn find_identities(
        &mut self,
        domain: MediaDomain,
        identities: &[String],
    ) -> Result<Option<String>> {
        let requires_v2 = identities.iter().any(|id| id.len() == 64);
        if requires_v2 && self.version < Version(2, 8, 4) {
            return Err(QbitError::UnsupportedFeature);
        }
        // A v1 alias may belong to a hybrid whose API ID differs. Never filter by
        // an infohash on a v2-capable client: the wire filter accepts torrent IDs.
        let aliases_supported = self.version >= Version(2, 8, 4);
        let scan = self.version < Version(2, 0, 1) || aliases_supported;
        let args = if scan {
            vec![("limit".into(), "500".into())]
        } else {
            vec![
                ("hashes".into(), identities.join("|")),
                ("limit".into(), "3".into()),
            ]
        };
        let items = self.raw_list(&args).await?;
        if scan && items.len() == 500 {
            return Err(QbitError::UnsupportedFeature);
        }
        let mut found = None;
        let mut seen_ids = BTreeSet::new();
        let mut seen_aliases = BTreeSet::new();
        for item in items {
            let remote = hash(&text(&item, "hash", 64)?).map_err(|_| QbitError::InvalidResponse)?;
            if !seen_ids.insert(remote.clone()) {
                return Err(QbitError::InvalidResponse);
            }
            let v1 = remote_alias(&item, "infohash_v1", 40)?;
            let v2 = remote_alias(&item, "infohash_v2", 64)?;
            if aliases_supported && (v1.is_none() || v2.is_none()) {
                // An omitted field cannot establish a complete search for aliases.
                return Err(QbitError::UnsupportedFeature);
            }
            if aliases_supported && v1.as_deref() == Some("") && v2.as_deref() == Some("") {
                return Err(QbitError::InvalidResponse);
            }
            for alias in [v1.as_deref(), v2.as_deref()]
                .into_iter()
                .flatten()
                .filter(|s| !s.is_empty())
            {
                if !seen_aliases.insert(alias.to_owned()) {
                    return Err(QbitError::InvalidResponse);
                }
            }
            let any_match = identities
                .iter()
                .any(|id| v1.as_ref() == Some(id) || v2.as_ref() == Some(id) || *id == remote);
            if !any_match {
                if !scan {
                    return Err(QbitError::InvalidResponse);
                }
                continue;
            }
            let configured = scope(self.settings, domain)?;
            let category = self.category(&item)?;
            if category != configured.category
                && configured.imported_category.as_ref() != Some(&category)
            {
                return Err(QbitError::ScopeConflict);
            }
            for expected in identities {
                let alias = if expected.len() == 40 { &v1 } else { &v2 };
                if let Some(alias) = alias {
                    if alias != expected {
                        return Err(QbitError::InvalidResponse);
                    }
                } else if expected != &remote {
                    return Err(QbitError::UnsupportedFeature);
                }
            }
            if found.replace(remote).is_some() {
                return Err(QbitError::InvalidResponse);
            }
        }
        Ok(found)
    }
    async fn ensure_category(&mut self, name: &str) -> Result<()> {
        self.validate_scope_name(name)?;
        // Old labels are assigned by add/setLabel; no standalone create-label endpoint exists.
        if self.scope_field() == "label" {
            return Ok(());
        }
        if self.categories().await?.contains_key(name) {
            return Ok(());
        }
        self.mutate(
            "api/v2/torrents/createCategory",
            "command/addCategory",
            HttpRequestBody::Form(vec![("category".into(), name.into())]),
        )
        .await?;
        if !self
            .categories()
            .await
            .map_err(|error| {
                // Category creation cannot establish that torrent add ran. Preserve local
                // verification failures so they cannot grant client retry authority.
                if local_submission_failure(error) {
                    error
                } else {
                    QbitError::MutationUnknown
                }
            })?
            .contains_key(name)
        {
            return Err(QbitError::MutationUnknown);
        }
        Ok(())
    }
}
/// Read-only preparation. The caller must persist the identity and provider UUID/revision
/// before handing this non-cloneable payload to `submit`.
pub struct PreparedDownload {
    identity: SubmissionIdentity,
    pub(super) source: AddSource,
    recent: bool,
    options: QbitOptions,
}
impl PreparedDownload {
    pub fn identity(&self) -> &SubmissionIdentity {
        &self.identity
    }
    pub(crate) fn into_identity(self) -> SubmissionIdentity {
        self.identity
    }
}
/// Safe journal data: excludes URLs, torrent contents and credentials. This is not a durable journal.
#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SubmissionIdentity {
    version: u8,
    target: MediaTarget,
    /// Present and required on `version: 2` multi-episode packs; absent on `version: 1`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    series_id: Option<i64>,
    /// Strictly ascending, unique positive episode IDs (>= 2) on `version: 2`; absent on `version: 1`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    episode_ids: Option<Vec<i64>>,
    hashes: Vec<String>,
    settings_fingerprint: String,
    payload_sha256: String,
    // The release age that selected queue placement is unavailable after dispatch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) freebox_first: Option<bool>,
    // The stop ratio the release asked for, as a whole percent. A recovery needs it because
    // the client's own task configuration is the only place it can be applied.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) freebox_stop_ratio: Option<u32>,
    // The release age that selected Tribler queue placement is unavailable after dispatch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) tribler_first: Option<bool>,
    /// The user said that the download is theirs, so later edits of the client no longer matter.
    #[serde(skip)]
    adopted: bool,
}
impl Clone for SubmissionIdentity {
    fn clone(&self) -> Self {
        let target = match self.target {
            MediaTarget::Episode(id) => MediaTarget::Episode(id),
            MediaTarget::Movie(id) => MediaTarget::Movie(id),
        };
        Self {
            version: self.version,
            target,
            series_id: self.series_id,
            episode_ids: self.episode_ids.clone(),
            hashes: self.hashes.clone(),
            settings_fingerprint: self.settings_fingerprint.clone(),
            payload_sha256: self.payload_sha256.clone(),
            freebox_first: self.freebox_first,
            freebox_stop_ratio: self.freebox_stop_ratio,
            tribler_first: self.tribler_first,
            adopted: self.adopted,
        }
    }
}
impl SubmissionIdentity {
    /// Look the download up with the current settings of the client.
    pub(crate) fn adopt(&mut self) {
        self.adopted = true;
    }
    /// Whether the client is still set up as it was for the submission, as far as that matters.
    pub(crate) fn fits(&self, current_fingerprint: &str) -> bool {
        self.bound_to()
            .is_none_or(|fingerprint| fingerprint == current_fingerprint)
    }
    /// The settings that a lookup must still find, unless the user adopted the download.
    pub(crate) fn bound_to(&self) -> Option<&str> {
        (!self.adopted).then_some(&self.settings_fingerprint)
    }
    /// Whether a job that a client lists under `id` is this one. Clients shorten a v2 hash to 40
    /// digits. Usenet clients number their own jobs, so theirs never match.
    pub(crate) fn names(&self, id: &str) -> bool {
        self.hashes
            .iter()
            .any(|hash| hash == id || (id.len() == 40 && hash.len() == 64 && hash.starts_with(id)))
    }
    pub fn target(&self) -> &MediaTarget {
        &self.target
    }
    pub fn series_id(&self) -> Option<i64> {
        self.series_id
    }
    pub fn episode_ids(&self) -> Option<&[i64]> {
        self.episode_ids.as_deref()
    }
    pub fn hashes(&self) -> &[String] {
        &self.hashes
    }
    pub fn payload_sha256(&self) -> &str {
        &self.payload_sha256
    }
    pub(crate) fn settings_fingerprint(&self) -> &str {
        &self.settings_fingerprint
    }
    pub fn version(&self) -> u8 {
        self.version
    }
    /// Promotes a prepared single-episode v1 identity into a `version: 2` multi-episode pack
    /// identity keeping the exact immutable hash/settings/payload claims.
    pub fn with_multi_episode(&self, series_id: i64, episode_ids: &[i64]) -> Result<Self> {
        if !(1..=9_007_199_254_740_991).contains(&series_id)
            || episode_ids.len() < 2
            || episode_ids.len() > 10_000
            || episode_ids
                .iter()
                .any(|id| !(1..=9_007_199_254_740_991).contains(id))
            || !episode_ids.windows(2).all(|w| w[0] < w[1])
            || self.target != MediaTarget::Episode(episode_ids[0])
        {
            return Err(QbitError::InvalidRequest);
        }
        let mut promoted = self.clone();
        promoted.version = 2;
        promoted.series_id = Some(series_id);
        promoted.episode_ids = Some(episode_ids.to_vec());
        promoted.validate_target_shape()?;
        Ok(promoted)
    }
    /// Validates `version` (`1` single-target or `2` multi-episode pack) and target invariants.
    pub fn validate_target_shape(&self) -> Result<MediaDomain> {
        let domain = target_domain(&self.target)?;
        match self.version {
            1 => {
                if self.series_id.is_some() || self.episode_ids.is_some() {
                    return Err(QbitError::InvalidRequest);
                }
                Ok(domain)
            }
            2 => {
                let MediaTarget::Episode(anchor) = self.target else {
                    return Err(QbitError::InvalidRequest);
                };
                let Some(series_id) = self.series_id else {
                    return Err(QbitError::InvalidRequest);
                };
                let Some(episode_ids) = &self.episode_ids else {
                    return Err(QbitError::InvalidRequest);
                };
                if !(1..=9_007_199_254_740_991).contains(&series_id)
                    || episode_ids.len() < 2
                    || episode_ids.len() > 10_000
                    || episode_ids
                        .iter()
                        .any(|id| !(1..=9_007_199_254_740_991).contains(id))
                    || !episode_ids.windows(2).all(|w| w[0] < w[1])
                    || episode_ids[0] != anchor
                {
                    return Err(QbitError::InvalidRequest);
                }
                Ok(MediaDomain::Tv)
            }
            _ => Err(QbitError::InvalidRequest),
        }
    }
    /// Validates that this identity matches the authoritative candidate target membership.
    pub fn matches_target(
        &self,
        series_id: Option<i64>,
        episode_ids: &BTreeSet<i64>,
        movie_id: Option<i64>,
    ) -> bool {
        if self.validate_target_shape().is_err() {
            return false;
        }
        match self.version {
            1 => match (series_id, movie_id, &self.target) {
                (Some(_), None, MediaTarget::Episode(id)) => episode_ids.contains(id),
                (None, Some(movie), MediaTarget::Movie(id)) => movie == *id,
                _ => false,
            },
            2 => match (series_id, movie_id, self.series_id, &self.episode_ids) {
                (Some(expected_series), None, Some(actual_series), Some(actual_episodes)) => {
                    expected_series == actual_series
                        && actual_episodes.len() == episode_ids.len()
                        && actual_episodes.iter().eq(episode_ids.iter())
                }
                _ => false,
            },
            _ => false,
        }
    }
    /// Shared journal shape for client protocols whose identity is a caller-derived token.
    pub(crate) fn tokenized(
        target: MediaTarget,
        token: String,
        settings_fingerprint: String,
        payload_sha256: String,
    ) -> Self {
        Self {
            version: 1,
            target,
            series_id: None,
            episode_ids: None,
            hashes: vec![token],
            settings_fingerprint,
            payload_sha256,
            freebox_first: None,
            freebox_stop_ratio: None,
            tribler_first: None,
            adopted: false,
        }
    }
    fn validate(&self, settings: &ProviderSettings) -> Result<MediaDomain> {
        let domain = self.validate_target_shape()?;
        scope(settings, domain)?;
        if self.hashes.is_empty()
            || self.hashes.len() > 2
            || self.hashes.iter().any(|h| hash(h).as_ref() != Ok(h))
            || self.hashes.iter().filter(|h| h.len() == 40).count() > 1
            || self.hashes.iter().filter(|h| h.len() == 64).count() > 1
            || self.payload_sha256.len() != 64
            || hash(&self.payload_sha256).as_ref() != Ok(&self.payload_sha256)
        {
            return Err(QbitError::InvalidRequest);
        }
        if !self.fits(&settings_fingerprint(settings)?) {
            return Err(QbitError::ScopeConflict);
        }
        Ok(domain)
    }
}
fn settings_fingerprint(settings: &ProviderSettings) -> Result<String> {
    // Eligibility tags are not remote payload settings; preserve existing prepared identity hashes.
    let mut settings = settings.clone();
    if let ProviderSettings::Qbittorrent { tv, movies, .. } = &mut settings {
        for scope in tv.iter_mut().chain(movies.iter_mut()) {
            scope.tags = None;
        }
    }
    let bytes = serde_json::to_vec(&settings).map_err(|_| QbitError::InvalidRequest)?;
    Ok(digest_hex(&ring::digest::SHA256, &bytes))
}
/// Presence only: neither variant proves option follow-ups completed or permits retrying add.
#[derive(Debug, PartialEq, Eq)]
pub enum Reconciliation {
    Observed { hash: String },
    NotObserved,
}
pub async fn reconcile(
    operation: &HttpOperation<'_>,
    settings: &ProviderSettings,
    credentials: Option<&Credentials>,
    identity: &SubmissionIdentity,
) -> Result<Reconciliation> {
    let domain = identity.validate(settings)?;
    let mut session = Session::connect(operation, settings, credentials).await?;
    Ok(
        match session.find_identities(domain, &identity.hashes).await? {
            Some(hash) => Reconciliation::Observed { hash },
            None => Reconciliation::NotObserved,
        },
    )
}
/// Resolves a release URL into metainfo or a magnet and derives the
/// info-hash identities of a magnet or metainfo payload. Shared by every torrent client.
pub(crate) async fn resolve_source(
    operation: &HttpOperation<'_>,
    source: AddSource,
) -> Result<(AddSource, Vec<String>)> {
    let source = match source {
        AddSource::Url(value) => {
            if value.len() > 16384 || value.chars().any(char::is_control) {
                return Err(QbitError::InvalidRequest);
            }
            let url = url::Url::parse(&value).map_err(|_| QbitError::InvalidRequest)?;
            operation.get_torrent(&url, &[]).await?
        }
        source => source,
    };
    let identities = match &source {
        AddSource::Magnet(value) => magnet_hashes(value)?,
        AddSource::Torrent { filename, bytes } => {
            if filename.is_empty()
                || filename.len() > 128
                || filename.contains(['/', '\\', '"'])
                || filename.chars().any(char::is_control)
            {
                return Err(QbitError::InvalidRequest);
            }
            torrent_hashes(bytes)?
        }
        AddSource::Url(_) => return Err(QbitError::InvalidRequest),
    };
    Ok((source, identities))
}
pub async fn prepare(
    operation: &HttpOperation<'_>,
    settings: &ProviderSettings,
    target: MediaTarget,
    source: AddSource,
    recent: bool,
    mut options: QbitOptions,
) -> Result<PreparedDownload> {
    let domain = target_domain(&target)?;
    let configured = scope(settings, domain)?;
    if configured.use_inactive_seeding_time
        && let Some(minutes) = options.seeding_minutes.take()
    {
        if options.inactive_seeding_minutes.is_some() {
            return Err(QbitError::InvalidRequest);
        }
        options.inactive_seeding_minutes = Some(minutes);
    }
    if options.tags.len() > 64
        || options.tags.iter().any(|tag| {
            tag.is_empty()
                || tag.trim() != tag
                || tag.len() > 64
                || tag.contains(',')
                || tag.chars().any(char::is_control)
        })
        || options.tags.iter().collect::<BTreeSet<_>>().len() != options.tags.len()
    {
        return Err(QbitError::InvalidRequest);
    }
    if options
        .ratio_limit
        .is_some_and(|n| !n.is_finite() || n > 1_000_000.0 || (n < 0.0 && n != -1.0 && n != -2.0))
        || [options.seeding_minutes, options.inactive_seeding_minutes]
            .into_iter()
            .flatten()
            .any(|n| !(-2..=i32::MAX as i64).contains(&n))
    {
        return Err(QbitError::InvalidRequest);
    }
    let (source, identities) = resolve_source(operation, source).await?;
    let payload = match &source {
        AddSource::Magnet(value) => value.as_bytes(),
        AddSource::Torrent { bytes, .. } => bytes,
        AddSource::Url(_) => return Err(QbitError::InvalidRequest),
    };
    let identity = SubmissionIdentity {
        version: 1,
        target,
        series_id: None,
        episode_ids: None,
        hashes: identities,
        settings_fingerprint: settings_fingerprint(settings)?,
        payload_sha256: digest_hex(&ring::digest::SHA256, payload),
        freebox_first: None,
        freebox_stop_ratio: None,
        tribler_first: None,
        adopted: false,
    };
    Ok(PreparedDownload {
        identity,
        source,
        recent,
        options,
    })
}
/// Consumes one prepared value. This does not prove the caller committed its journal,
/// and callers must not prepare again to retry an ambiguous submission.
pub async fn submit(
    operation: &HttpOperation<'_>,
    settings: &ProviderSettings,
    credentials: Option<&Credentials>,
    prepared: PreparedDownload,
) -> Result<AddOutcome> {
    submit_classified(operation, settings, credentials, prepared)
        .await
        .map_err(|e| e.error)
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

#[derive(Debug)]
pub(crate) struct SubmissionError {
    pub error: QbitError,
    pub definitely_not_submitted: bool,
    pub client_retry_kind: ClientRetryKind,
    pub client_retry_eligible: bool,
}
pub(crate) async fn submit_classified(
    operation: &HttpOperation<'_>,
    settings: &ProviderSettings,
    credentials: Option<&Credentials>,
    prepared: PreparedDownload,
) -> std::result::Result<AddOutcome, SubmissionError> {
    let mut add_started = false;
    let retry_evidence = AtomicU8::new(ClientRetryKind::Other as u8);
    submit_inner(
        operation,
        settings,
        credentials,
        prepared,
        &mut add_started,
        &retry_evidence,
    )
    .await
    .map_err(|error| SubmissionError {
        error,
        definitely_not_submitted: !add_started,
        client_retry_kind: match retry_evidence.load(Ordering::Relaxed) {
            value if value == ClientRetryKind::Unavailable as u8 => ClientRetryKind::Unavailable,
            value if value == ClientRetryKind::Authentication as u8 => {
                ClientRetryKind::Authentication
            }
            _ => ClientRetryKind::Other,
        },
        client_retry_eligible: !local_submission_failure(error),
    })
}
async fn submit_inner(
    operation: &HttpOperation<'_>,
    settings: &ProviderSettings,
    credentials: Option<&Credentials>,
    prepared: PreparedDownload,
    add_started: &mut bool,
    retry_evidence: &AtomicU8,
) -> Result<AddOutcome> {
    let domain = prepared.identity.validate(settings)?;
    let configured = scope(settings, domain)?;
    let PreparedDownload {
        identity,
        source,
        recent,
        mut options,
    } = prepared;
    let identities = identity.hashes;
    let mut session =
        Session::connect_classified(operation, settings, credentials, Some(retry_evidence)).await?;
    let first = if recent {
        configured.recent_priority
    } else {
        configured.older_priority
    } == 1;
    session.validate_add_options(configured)?;
    if session.version >= Version(2, 0, 1) {
        options.ratio_limit = raised(options.ratio_limit, options.preferred_ratio);
        let minutes = if configured.use_inactive_seeding_time {
            &mut options.inactive_seeding_minutes
        } else {
            &mut options.seeding_minutes
        };
        *minutes = raised(*minutes, options.preferred_minutes);
    }
    if (session.legacy && session.version < Version(1, 7, 0))
        || ((options.ratio_limit.is_some() || options.seeding_minutes.is_some())
            && session.version < Version(2, 0, 1))
        || (options.inactive_seeding_minutes.is_some() && session.version < Version(2, 9, 2))
        || (identities.iter().any(|id| id.len() == 64) && session.version < Version(2, 8, 4))
    {
        return Err(QbitError::UnsupportedFeature);
    }
    if let Some(remote) = session.find_identities(domain, &identities).await? {
        return Ok(AddOutcome::AlreadyPresent { hash: remote });
    }
    let preferences = session
        .get("api/v2/app/preferences", "query/preferences", &[])
        .await?;
    if first && preferences.get("queueing_enabled").and_then(Value::as_bool) != Some(true) {
        return Err(QbitError::UnsupportedFeature);
    }
    if let AddSource::Magnet(value) = &source {
        let url = url::Url::parse(value).map_err(|_| QbitError::InvalidRequest)?;
        if !url.query_pairs().any(|(k, v)| k == "tr" && !v.is_empty())
            && preferences.get("dht").and_then(Value::as_bool) != Some(true)
        {
            return Err(QbitError::Rejected);
        }
    }
    session.ensure_category(&configured.category).await?;
    let mut fields = vec![(session.scope_field().into(), configured.category.clone())];
    if !session.legacy || session.version >= Version(1, 14, 0) {
        fields.push((
            if session.version >= Version(2, 11, 0) {
                "stopped"
            } else {
                "paused"
            }
            .into(),
            matches!(configured.initial_state, InitialState::Stopped).to_string(),
        ));
    }
    if !session.legacy || session.version >= Version(1, 16, 0) {
        fields.push((
            "sequentialDownload".into(),
            configured.sequential_order.to_string(),
        ));
        fields.push((
            "firstLastPiecePrio".into(),
            configured.first_last_first.to_string(),
        ));
    }
    if !matches!(configured.content_layout, ContentLayout::Default) {
        if session.version < Version(2, 7, 0) {
            fields.push(("root_folder".into(), "true".into()));
        } else {
            fields.push((
                "contentLayout".into(),
                if matches!(configured.content_layout, ContentLayout::Original) {
                    "Original"
                } else {
                    "Subfolder"
                }
                .into(),
            ));
        }
    }
    if configured.add_tags && !options.tags.is_empty() && session.version >= Version(2, 6, 2) {
        fields.push(("tags".into(), options.tags.join(",")))
    }
    if session.version >= Version(2, 8, 1) {
        if let Some(ratio) = options.ratio_limit {
            fields.push(("ratioLimit".into(), ratio.to_string()))
        }
        if let Some(minutes) = options.seeding_minutes {
            fields.push(("seedingTimeLimit".into(), minutes.to_string()))
        }
        if let Some(minutes) = options.inactive_seeding_minutes {
            fields.push(("inactiveSeedingTimeLimit".into(), minutes.to_string()))
        }
    }
    let (legacy, body) = match source {
        AddSource::Magnet(value) => {
            fields.push(("urls".into(), value));
            ("command/download", HttpRequestBody::Form(fields))
        }
        AddSource::Torrent { filename, bytes } => (
            "command/upload",
            HttpRequestBody::Multipart {
                fields,
                field_name: "torrents".into(),
                file_name: filename,
                file: bytes,
            },
        ),
        AddSource::Url(_) => return Err(QbitError::InvalidRequest),
    };
    // Category creation precedes this final collision check. An observed foreign hash is never reclassified.
    if let Some(remote) = session.find_identities(domain, &identities).await? {
        return Ok(AddOutcome::AlreadyPresent { hash: remote });
    }
    // Once add begins, even rejection-shaped failures cannot authorize another client.
    *add_started = true;
    operation.arm_add();
    session.mutate("api/v2/torrents/add", legacy, body).await?;
    operation.confirming_add();
    let Some(remote) = session
        .find_identities(domain, &identities)
        .await
        .map_err(|_| QbitError::MutationUnknown)?
    else {
        return Ok(AddOutcome::Pending { hashes: identities });
    };
    if configured.add_tags && !options.tags.is_empty() && session.version < Version(2, 6, 2) {
        session
            .find_in_category(domain, &remote, &configured.category)
            .await
            .map_err(|_| QbitError::MutationUnknown)?;
        session
            .mutate(
                "api/v2/torrents/addTags",
                "",
                HttpRequestBody::Form(vec![
                    ("hashes".into(), remote.clone()),
                    ("tags".into(), options.tags.join(",")),
                ]),
            )
            .await
            .map_err(|_| QbitError::MutationUnknown)?;
    }
    // All follow-up steps are explicit, bounded and non-retried. Failure after add requires reconciliation.
    let mut followups: Vec<(&str, &str, Vec<(String, String)>)> = Vec::new();
    if first {
        followups.push((
            "api/v2/torrents/topPrio",
            "command/topPrio",
            vec![("hashes".into(), remote.clone())],
        ))
    }
    if matches!(configured.initial_state, InitialState::Forced) {
        followups.push((
            "api/v2/torrents/setForceStart",
            "command/setForceStart",
            vec![
                ("hashes".into(), remote.clone()),
                ("value".into(), "true".into()),
            ],
        ))
    }
    if session.version < Version(2, 8, 1)
        && (options.ratio_limit.is_some() || options.seeding_minutes.is_some())
    {
        let args = vec![
            ("hashes".into(), remote.clone()),
            (
                "ratioLimit".into(),
                options.ratio_limit.unwrap_or(-2.0).to_string(),
            ),
            (
                "seedingTimeLimit".into(),
                options.seeding_minutes.unwrap_or(-2).to_string(),
            ),
        ];
        followups.push(("api/v2/torrents/setShareLimits", "", args));
    }
    for (modern, legacy, args) in followups {
        session
            .find_in_category(domain, &remote, &configured.category)
            .await
            .map_err(|_| QbitError::MutationUnknown)?;
        let action = match modern {
            "api/v2/torrents/topPrio" => Control::Priority { first: true },
            "api/v2/torrents/setForceStart" => Control::ForceStart { enabled: true },
            _ => Control::ShareLimits {
                ratio: options.ratio_limit.unwrap_or(-2.0),
                seeding_minutes: options.seeding_minutes.unwrap_or(-2),
                inactive_seeding_minutes: options.inactive_seeding_minutes,
            },
        };
        session
            .mutate(modern, legacy, HttpRequestBody::Form(args))
            .await
            .map_err(|_| QbitError::MutationUnknown)?;
        let after = session
            .find_in_category(domain, &remote, &configured.category)
            .await
            .map_err(|_| QbitError::MutationUnknown)?;
        session
            .verify_control(domain, &remote, &action, &after)
            .await
            .map_err(|_| QbitError::MutationUnknown)?;
    }
    let mut polls = 0;
    let (after, reached) = loop {
        let after = session
            .find_in_category(domain, &remote, &configured.category)
            .await
            .map_err(|_| QbitError::MutationUnknown)?;
        let reached = after
            .get("state")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        if !settling(&reached) || polls == SETTLE_POLLS {
            break (after, reached);
        }
        polls += 1;
        tokio::time::sleep(SETTLE_DELAY).await;
    };
    if configured.add_tags && !options.tags.is_empty() {
        verify_tags(&after, &options.tags).map_err(|_| QbitError::MutationUnknown)?;
    }
    // Checking a large download can outlast the wait; only a contradictory state is a failure.
    if matches!(configured.initial_state, InitialState::Started)
        && !observed_running(&reached)
        && !settling(&reached)
    {
        return Err(QbitError::MutationUnknown);
    }
    if after.get("seq_dl").and_then(Value::as_bool) != Some(configured.sequential_order)
        || after.get("f_l_piece_prio").and_then(Value::as_bool) != Some(configured.first_last_first)
        || options
            .ratio_limit
            .is_some_and(|n| after.get("ratio_limit").and_then(Value::as_f64) != Some(n))
        || options
            .seeding_minutes
            .is_some_and(|n| after.get("seeding_time_limit").and_then(Value::as_i64) != Some(n))
        || options.inactive_seeding_minutes.is_some_and(|n| {
            after
                .get("inactive_seeding_time_limit")
                .and_then(Value::as_i64)
                != Some(n)
        })
        || (matches!(configured.initial_state, InitialState::Stopped)
            && !observed_paused(&reached)
            && !settling(&reached))
    {
        return Err(QbitError::MutationUnknown);
    }
    Ok(AddOutcome::Observed { hash: remote })
}
#[cfg(test)]
mod tests {
    use super::*;
    fn retry_settings(endpoint: &str) -> ProviderSettings {
        serde_json::from_value(serde_json::json!({"implementation":"qbittorrent","endpoint":endpoint,"tv":{"category":"tv","imported_category":null,"recent_priority":0,"older_priority":0},"movies":null})).unwrap()
    }

    #[tokio::test]
    async fn submission_retry_classification_preserves_http_phase_and_auth_context() {
        use axum::{
            Router,
            extract::{Request, State},
            http::StatusCode,
            response::IntoResponse,
        };
        use std::sync::{Arc, atomic::AtomicUsize};
        // Each failure occurs before torrent add. The same authentication response has
        // different retry authority at the support probe, initial login and reauthentication.
        for (case, expected) in [
            (0, ClientRetryKind::Other),          // probe 503
            (1, ClientRetryKind::Other),          // login 503
            (2, ClientRetryKind::Authentication), // initial login rejection
            (3, ClientRetryKind::Other),          // probe 401, not an auth challenge
            (4, ClientRetryKind::Authentication), // API-key authenticated request
            (5, ClientRetryKind::Other),          // reauthentication rejection
            (6, ClientRetryKind::Other),          // empty successful login response
            (7, ClientRetryKind::Authentication), // nonempty Fails. login response
        ] {
            let adds = Arc::new(AtomicUsize::new(0));
            let logins = Arc::new(AtomicUsize::new(0));
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let settings = retry_settings(&format!("http://{}", listener.local_addr().unwrap()));
            let app = Router::new()
                .fallback(
                    |State((case, adds, logins)): State<(
                        u8,
                        Arc<AtomicUsize>,
                        Arc<AtomicUsize>,
                    )>,
                     request: Request| async move {
                        let response = match request.uri().path() {
                            "/api/v2/app/webapiVersion" if case == 0 => {
                                (StatusCode::SERVICE_UNAVAILABLE, "")
                            }
                            "/api/v2/app/webapiVersion" if case == 3 => {
                                (StatusCode::UNAUTHORIZED, "")
                            }
                            "/api/v2/app/webapiVersion"
                                if case == 4 || !request.headers().contains_key("cookie") =>
                            {
                                (StatusCode::FORBIDDEN, "")
                            }
                            "/api/v2/app/webapiVersion" => (StatusCode::OK, "2.8.0"),
                            "/api/v2/auth/login" => {
                                let n = logins.fetch_add(1, Ordering::SeqCst);
                                if case == 1 {
                                    (StatusCode::SERVICE_UNAVAILABLE, "")
                                } else if case == 6 {
                                    (StatusCode::OK, "")
                                } else if case == 7 {
                                    (StatusCode::OK, "Fails.")
                                } else if case == 2 || n > 0 {
                                    (StatusCode::FORBIDDEN, "")
                                } else {
                                    return ([("set-cookie", "SID=test")], "Ok.").into_response();
                                }
                            }
                            "/api/v2/torrents/add" => {
                                adds.fetch_add(1, Ordering::SeqCst);
                                (StatusCode::OK, "Ok.")
                            }
                            _ => (StatusCode::FORBIDDEN, ""),
                        };
                        response.into_response()
                    },
                )
                .with_state((case, adds.clone(), logins.clone()));
            let server = tokio::spawn(async move {
                axum::serve(listener, app).await.unwrap();
            });
            let transport = super::super::http::HttpClient::new().unwrap();
            let operation = transport.operation(uuid::Uuid::new_v4()).unwrap();
            let credentials = if case == 4 {
                Credentials::ApiKey {
                    api_key: "test".into(),
                }
            } else {
                Credentials::UsernamePassword {
                    username: "test".into(),
                    password: "test".into(),
                }
            };
            let prepared = prepare(
                &operation,
                &settings,
                MediaTarget::Episode(1),
                AddSource::Magnet(format!("magnet:?xt=urn:btih:{}", "1".repeat(40))),
                false,
                QbitOptions::default(),
            )
            .await
            .unwrap();
            let failure = submit_classified(&operation, &settings, Some(&credentials), prepared)
                .await
                .unwrap_err();
            assert!(failure.definitely_not_submitted, "case {case}");
            assert!(failure.client_retry_eligible, "case {case}");
            assert_eq!(failure.client_retry_kind, expected, "case {case}");
            if case == 6 {
                assert_eq!(failure.error, QbitError::InvalidResponse);
            }
            assert_eq!(adds.load(Ordering::SeqCst), 0);
            if case == 3 {
                assert_eq!(logins.load(Ordering::SeqCst), 0);
            }
            if case == 5 {
                assert_eq!(logins.load(Ordering::SeqCst), 2);
            }
            if case == 2 {
                let release_operation = transport.operation(uuid::Uuid::new_v4()).unwrap();
                let error = prepare(
                    &release_operation,
                    &settings,
                    MediaTarget::Episode(1),
                    AddSource::Url(format!("{}/release", settings.endpoint())),
                    false,
                    QbitOptions::default(),
                )
                .await
                .err()
                .unwrap();
                assert_eq!(error, QbitError::Http(HttpError::Authentication));
                let failure = super::super::preparation_error(error);
                assert_eq!(failure.error.code, "refresh_failed");
                assert_eq!(failure.error.client_retry_kind, ClientRetryKind::Other);
                assert!(
                    !failure.client_changed
                        && !failure.error.client_failure
                        && !failure.error.client_retry_eligible
                );
            }
            server.abort();
        }
    }

    #[tokio::test]
    async fn initial_login_transport_failure_is_unavailable_but_release_fetch_is_not() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let settings = retry_settings(&format!("http://{}", listener.local_addr().unwrap()));
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = [0; 4096];
            let count = stream.read(&mut request).await.unwrap();
            assert!(
                std::str::from_utf8(&request[..count])
                    .unwrap()
                    .starts_with("GET /api/v2/app/webapiVersion")
            );
            // Closing the listener before responding deterministically refuses the next login.
            drop(listener);
            stream
                .write_all(
                    b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                )
                .await
                .unwrap();
        });
        let transport = super::super::http::HttpClient::new().unwrap();
        let operation = transport.operation(uuid::Uuid::new_v4()).unwrap();
        let prepared = prepare(
            &operation,
            &settings,
            MediaTarget::Episode(1),
            AddSource::Magnet(format!("magnet:?xt=urn:btih:{}", "1".repeat(40))),
            false,
            QbitOptions::default(),
        )
        .await
        .unwrap();
        let credentials = Credentials::UsernamePassword {
            username: "test".into(),
            password: "test".into(),
        };
        let failure = submit_classified(&operation, &settings, Some(&credentials), prepared)
            .await
            .unwrap_err();
        assert!(failure.definitely_not_submitted && failure.client_retry_eligible);
        assert_eq!(failure.client_retry_kind, ClientRetryKind::Unavailable);
        server.await.unwrap();
        let operation = transport.operation(uuid::Uuid::new_v4()).unwrap();
        let error = prepare(
            &operation,
            &settings,
            MediaTarget::Episode(1),
            AddSource::Url(format!("{}/release", settings.endpoint())),
            false,
            QbitOptions::default(),
        )
        .await
        .err()
        .unwrap();
        let failure = super::super::preparation_error(error);
        assert!(
            !failure.client_changed
                && !failure.error.client_failure
                && !failure.error.client_retry_eligible
        );
        assert_eq!(failure.error.client_retry_kind, ClientRetryKind::Other);
        let error = prepare(
            &operation,
            &settings,
            MediaTarget::Episode(1),
            AddSource::Torrent {
                filename: "bad.torrent".into(),
                bytes: b"invalid torrent".to_vec(),
            },
            false,
            QbitOptions::default(),
        )
        .await
        .err()
        .unwrap();
        assert_eq!(
            super::super::preparation_error(error).error.code,
            "invalid_release"
        );
    }

    #[test]
    fn retry_categories_do_not_promote_local_failures_or_legacy_login_401() {
        for error in [
            HttpError::Busy,
            HttpError::LocalUnavailable { timeout: false },
            HttpError::LocalUnavailable { timeout: true },
            HttpError::InvalidRequest,
        ] {
            assert_eq!(
                retry_kind(
                    RequestContext::InitialLogin,
                    false,
                    false,
                    None,
                    Some(error)
                ),
                ClientRetryKind::Other
            );
        }
        assert_eq!(
            retry_kind(RequestContext::InitialLogin, false, true, Some(401), None),
            ClientRetryKind::Other
        );
        assert_eq!(
            retry_kind(RequestContext::InitialLogin, false, true, Some(403), None),
            ClientRetryKind::Authentication
        );
        assert_eq!(
            retry_kind(
                RequestContext::Reauthentication,
                false,
                false,
                None,
                Some(HttpError::Transport)
            ),
            ClientRetryKind::Other
        );
    }

    #[tokio::test]
    async fn untrusted_tls_certificate_is_unavailable_before_add() {
        // Independently generated, deliberately untrusted loopback-only certificate/key.
        const CERT: &[u8] = &[
            48, 130, 1, 78, 48, 130, 1, 0, 160, 3, 2, 1, 2, 2, 20, 42, 111, 64, 91, 179, 190, 89,
            5, 157, 46, 29, 101, 131, 34, 127, 106, 95, 247, 175, 231, 48, 5, 6, 3, 43, 101, 112,
            48, 20, 49, 18, 48, 16, 6, 3, 85, 4, 3, 12, 9, 108, 111, 99, 97, 108, 104, 111, 115,
            116, 48, 30, 23, 13, 50, 54, 49, 48, 49, 54, 50, 51, 53, 49, 49, 52, 90, 23, 13, 51,
            54, 49, 48, 49, 51, 50, 51, 53, 49, 49, 52, 90, 48, 20, 49, 18, 48, 16, 6, 3, 85, 4, 3,
            12, 9, 108, 111, 99, 97, 108, 104, 111, 115, 116, 48, 42, 48, 5, 6, 3, 43, 101, 112, 3,
            33, 0, 165, 16, 188, 81, 220, 219, 146, 47, 68, 239, 54, 69, 68, 200, 60, 202, 151, 7,
            180, 242, 101, 238, 51, 35, 55, 208, 241, 120, 253, 235, 185, 86, 163, 100, 48, 98, 48,
            29, 6, 3, 85, 29, 14, 4, 22, 4, 20, 232, 109, 146, 93, 17, 77, 51, 51, 107, 151, 15,
            94, 222, 181, 45, 178, 159, 133, 246, 199, 48, 31, 6, 3, 85, 29, 35, 4, 24, 48, 22,
            128, 20, 232, 109, 146, 93, 17, 77, 51, 51, 107, 151, 15, 94, 222, 181, 45, 178, 159,
            133, 246, 199, 48, 15, 6, 3, 85, 29, 19, 1, 1, 255, 4, 5, 48, 3, 1, 1, 255, 48, 15, 6,
            3, 85, 29, 17, 4, 8, 48, 6, 135, 4, 127, 0, 0, 1, 48, 5, 6, 3, 43, 101, 112, 3, 65, 0,
            226, 25, 45, 103, 196, 123, 183, 166, 184, 108, 212, 65, 117, 244, 46, 15, 60, 53, 184,
            138, 229, 1, 37, 14, 120, 175, 253, 61, 218, 68, 118, 213, 203, 181, 224, 188, 130,
            193, 82, 90, 130, 44, 216, 233, 140, 232, 186, 40, 49, 39, 77, 52, 76, 228, 80, 161,
            151, 235, 25, 241, 148, 127, 184, 4,
        ];
        const KEY: &[u8] = &[
            48, 46, 2, 1, 0, 48, 5, 6, 3, 43, 101, 112, 4, 34, 4, 32, 61, 172, 170, 47, 123, 220,
            190, 250, 95, 43, 13, 197, 154, 112, 124, 20, 135, 108, 187, 142, 107, 9, 60, 245, 20,
            194, 106, 169, 232, 21, 89, 202,
        ];
        let config = rustls::ServerConfig::builder_with_provider(std::sync::Arc::new(
            rustls::crypto::aws_lc_rs::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(
            vec![rustls::pki_types::CertificateDer::from(CERT.to_vec())],
            rustls::pki_types::PrivatePkcs8KeyDer::from(KEY.to_vec()).into(),
        )
        .unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let settings = retry_settings(&format!("https://{}", listener.local_addr().unwrap()));
        let server = tokio::spawn(async move {
            let (stream, _) =
                tokio::time::timeout(std::time::Duration::from_secs(5), listener.accept())
                    .await
                    .unwrap()
                    .unwrap();
            let mut stream = stream.into_std().unwrap();
            stream.set_nonblocking(false).unwrap();
            stream
                .set_read_timeout(Some(std::time::Duration::from_secs(5)))
                .unwrap();
            stream
                .set_write_timeout(Some(std::time::Duration::from_secs(5)))
                .unwrap();
            tokio::task::spawn_blocking(move || {
                let mut connection =
                    rustls::ServerConnection::new(std::sync::Arc::new(config)).unwrap();
                assert!(
                    connection.complete_io(&mut stream).is_err(),
                    "client must reject the untrusted certificate before HTTP"
                );
            })
            .await
            .unwrap();
        });
        let transport = super::super::http::HttpClient::new().unwrap();
        let operation = transport.operation(uuid::Uuid::new_v4()).unwrap();
        let prepared = prepare(
            &operation,
            &settings,
            MediaTarget::Episode(1),
            AddSource::Magnet(format!("magnet:?xt=urn:btih:{}", "1".repeat(40))),
            false,
            QbitOptions::default(),
        )
        .await
        .unwrap();
        let failure = submit_classified(&operation, &settings, None, prepared)
            .await
            .unwrap_err();
        assert!(failure.definitely_not_submitted && failure.client_retry_eligible);
        assert_eq!(failure.client_retry_kind, ClientRetryKind::Unavailable);
        assert_eq!(failure.error, QbitError::Http(HttpError::Transport));
        server.await.unwrap();
    }

    #[tokio::test]
    async fn category_verification_limit_is_safe_but_cannot_authorize_client_retry() {
        use axum::{
            Router,
            extract::{Request, State},
            response::IntoResponse,
        };
        use std::sync::{Arc, atomic::AtomicUsize};
        let categories = Arc::new(AtomicUsize::new(0));
        let creates = Arc::new(AtomicUsize::new(0));
        let adds = Arc::new(AtomicUsize::new(0));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let settings = retry_settings(&format!("http://{}", listener.local_addr().unwrap()));
        let app = Router::new()
            .fallback(
                |State((categories, creates, adds)): State<(
                    Arc<AtomicUsize>,
                    Arc<AtomicUsize>,
                    Arc<AtomicUsize>,
                )>,
                 request: Request| async move {
                    match request.uri().path() {
                        "/api/v2/app/webapiVersion" => "2.8.0".into_response(),
                        "/api/v2/torrents/info" => "[]".into_response(),
                        "/api/v2/app/preferences" => r#"{"dht":true}"#.into_response(),
                        "/api/v2/torrents/categories" => {
                            if categories.fetch_add(1, Ordering::SeqCst) == 0 {
                                "{}".into_response()
                            } else {
                                vec![b'x'; super::super::http::MAX_RESPONSE_BYTES + 1]
                                    .into_response()
                            }
                        }
                        "/api/v2/torrents/createCategory" => {
                            creates.fetch_add(1, Ordering::SeqCst);
                            "Ok.".into_response()
                        }
                        "/api/v2/torrents/add" => {
                            adds.fetch_add(1, Ordering::SeqCst);
                            "Ok.".into_response()
                        }
                        _ => axum::http::StatusCode::NOT_FOUND.into_response(),
                    }
                },
            )
            .with_state((categories.clone(), creates.clone(), adds.clone()));
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let transport = super::super::http::HttpClient::new().unwrap();
        let operation = transport.operation(uuid::Uuid::new_v4()).unwrap();
        let prepared = prepare(
            &operation,
            &settings,
            MediaTarget::Episode(1),
            AddSource::Magnet(format!("magnet:?xt=urn:btih:{}", "1".repeat(40))),
            false,
            QbitOptions::default(),
        )
        .await
        .unwrap();
        let failure = submit_classified(&operation, &settings, None, prepared)
            .await
            .unwrap_err();
        assert_eq!(failure.error, QbitError::Http(HttpError::ResponseTooLarge));
        assert!(failure.definitely_not_submitted);
        assert!(!failure.client_retry_eligible);
        assert_eq!(failure.client_retry_kind, ClientRetryKind::Other);
        assert_eq!(categories.load(Ordering::SeqCst), 2);
        assert_eq!(creates.load(Ordering::SeqCst), 1);
        assert_eq!(adds.load(Ordering::SeqCst), 0);
        server.abort();
    }

    #[test]
    fn eligibility_tags_preserve_legacy_submission_fingerprint() {
        let mut settings:ProviderSettings=serde_json::from_value(serde_json::json!({"implementation":"qbittorrent","endpoint":"http://127.0.0.1:1","tv":{"category":"tv","imported_category":null,"recent_priority":0,"older_priority":0},"movies":null})).unwrap();
        let legacy = digest_hex(
            &ring::digest::SHA256,
            &serde_json::to_vec(&settings).unwrap(),
        );
        if let ProviderSettings::Qbittorrent {
            tv: Some(scope), ..
        } = &mut settings
        {
            scope.tags = Some(vec![1, 2]);
        }
        assert_eq!(settings_fingerprint(&settings).unwrap(), legacy);
    }
    #[tokio::test]
    async fn rejected_before_add_is_safe_but_same_error_after_add_is_unknown() {
        use axum::{
            Router,
            extract::{Request, State},
            http::StatusCode,
        };
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };
        for pre_add in [true, false] {
            let adds = Arc::new(AtomicUsize::new(0));
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let endpoint = format!("http://{}", listener.local_addr().unwrap());
            let app =
                Router::new()
                    .fallback(
                        |State((pre_add, adds)): State<(bool, Arc<AtomicUsize>)>,
                         request: Request| async move {
                            match request.uri().path() {
                                "/api/v2/app/webapiVersion" => (StatusCode::OK, "2.8.0"),
                                "/api/v2/torrents/info" => (StatusCode::OK, "[]"),
                                "/api/v2/app/preferences" => (
                                    StatusCode::OK,
                                    if pre_add {
                                        r#"{"dht":false}"#
                                    } else {
                                        r#"{"dht":true}"#
                                    },
                                ),
                                "/api/v2/torrents/categories" => (
                                    StatusCode::OK,
                                    r#"{"tv":{"savePath":""},"movies":{"savePath":""}}"#,
                                ),
                                "/api/v2/torrents/add" => {
                                    adds.fetch_add(1, Ordering::SeqCst);
                                    (StatusCode::OK, "Fails.")
                                }
                                _ => (StatusCode::NOT_FOUND, ""),
                            }
                        },
                    )
                    .with_state((pre_add, adds.clone()));
            let server = tokio::spawn(async move {
                axum::serve(listener, app).await.unwrap();
            });
            let settings:ProviderSettings=serde_json::from_value(serde_json::json!({"implementation":"qbittorrent","endpoint":endpoint,"tv":{"category":"tv","imported_category":null,"recent_priority":0,"older_priority":0},"movies":{"category":"movies","imported_category":null,"recent_priority":0,"older_priority":0}})).unwrap();
            let transport = super::super::http::HttpClient::new().unwrap();
            for target in [MediaTarget::Episode(1), MediaTarget::Movie(1)] {
                let operation = transport.operation(uuid::Uuid::new_v4()).unwrap();
                let prepared = prepare(
                    &operation,
                    &settings,
                    target,
                    AddSource::Magnet(format!("magnet:?xt=urn:btih:{}", "1".repeat(40))),
                    false,
                    QbitOptions::default(),
                )
                .await
                .unwrap();
                let error = submit_classified(&operation, &settings, None, prepared)
                    .await
                    .unwrap_err();
                assert_eq!(error.error, QbitError::Rejected);
                assert_eq!(error.definitely_not_submitted, pre_add);
            }
            assert_eq!(adds.load(Ordering::SeqCst), if pre_add { 0 } else { 2 });
            server.abort();
        }
    }
    #[test]
    fn legacy_seed_provenance_keeps_absence_distinct_from_unavailable_and_effective() {
        let torrent = serde_json::json!({"state":"pausedUP","ratio":1.6,"ratio_limit":1.5});
        let prefs = serde_json::json!({"max_ratio_enabled":true,"max_ratio":2.0,"max_ratio_act":0});
        for api in 6..=17 {
            let version = Version(1, api, 0);
            let mut prefs = prefs.clone();
            if api >= 16 {
                prefs["max_seeding_time_enabled"] = serde_json::json!(false);
                prefs["max_seeding_time"] = serde_json::json!(-1);
            }
            let result =
                seed_policy(version, &torrent, &serde_json::json!({}), &prefs, true, 100).unwrap();
            assert_eq!(result.ratio.raw, SeedLimit::Unknown);
            assert_eq!(result.ratio.provenance, SeedProvenance::ObservedEffective);
            assert_eq!(result.ready, Some(true));
            let mut missing = torrent.clone();
            missing.as_object_mut().unwrap().remove("ratio_limit");
            let result =
                seed_policy(version, &missing, &serde_json::json!({}), &prefs, true, 100).unwrap();
            assert_eq!(result.ratio.provenance, SeedProvenance::Unknown);
            assert_eq!(result.ready, None);
            for invalid in [
                serde_json::Value::Null,
                serde_json::json!(-2),
                serde_json::json!("1.5"),
            ] {
                missing["ratio_limit"] = invalid;
                assert!(matches!(
                    seed_policy(version, &missing, &serde_json::json!({}), &prefs, true, 100),
                    Err(QbitError::InvalidResponse)
                ));
            }
            prefs["max_inactive_seeding_time_enabled"] = serde_json::json!(false);
            assert_eq!(
                removes_completed_downloads(version, &prefs),
                Err(QbitError::InvalidResponse)
            );
        }
        assert!(!legacy_seed_profile(Version(1, 18, 0)));
        assert_eq!(
            validate_retention(Version(2, 0, 0), &prefs),
            Err(QbitError::InvalidResponse)
        );
    }

    #[test]
    fn remote_roots_are_host_independent_and_locality_is_only_endpoint_evidence() {
        for (base, category, expected) in [
            ("/root", "child", "/root/child"),
            ("/", "child", "/child"),
            (r"C:\downloads", r"movies\new", r"C:\downloads\movies\new"),
            ("C:/downloads", "movies/new", "C:/downloads/movies/new"),
            ("/root", r"D:\films", r"D:\films"),
            ("/root", "//server/share", "//server/share"),
            ("/root", r"\\server\share", r"\\server\share"),
        ] {
            assert_eq!(
                remote_root(base, Some(category)).unwrap(),
                (expected.into(), RootSource::Category)
            );
        }
        for invalid in [
            "../escape",
            "C:relative",
            "//server",
            "\\relative",
            "bad\0path",
            "./child",
        ] {
            assert!(remote_root("/root", Some(invalid)).is_err());
        }
        assert!(remote_root("relative", None).is_err());
        assert!(remote_root(&format!("/{}", "x".repeat(4096)), None).is_err());
        assert!(remote_root(&format!("/{}", "x".repeat(4090)), Some("123456")).is_err());
        assert!(remote_root("bad\0default", None).is_err());
        assert!(remote_root("/root", Some(&"x".repeat(4097))).is_err());
        for endpoint in [
            "http://127.0.0.1:1",
            "http://[::1]:1",
            "http://localhost:1",
            "http://localhost.:1",
        ] {
            assert_eq!(
                endpoint_locality(endpoint).unwrap(),
                EndpointLocality::Loopback
            );
        }
        for endpoint in ["http://192.0.2.1:1", "http://example.invalid"] {
            assert_eq!(
                endpoint_locality(endpoint).unwrap(),
                EndpointLocality::Unknown
            );
        }
    }

    #[test]
    fn output_diagnosis_requires_exact_path_evidence() {
        let valid = serde_json::json!({"save_path":"/downloads", "max_ratio_enabled":false,
            "max_seeding_time_enabled":false, "max_seeding_time":-1, "max_ratio_act":0});
        for domain in [MediaDomain::Tv, MediaDomain::Movies] {
            let decode = |prefs: &Value, category: Option<&str>| {
                status_from_preferences(
                    Version(2, 11, 0),
                    prefs,
                    category,
                    domain,
                    EndpointLocality::Unknown,
                )
            };
            for value in [Value::Null, Value::String(String::new())] {
                let mut prefs = valid.clone();
                prefs["save_path"] = value;
                assert!(matches!(
                    decode(&prefs, None).unwrap(),
                    // Reasoning: missing output retains independently observed client settings.
                    ClientStatusSnapshot::OutputMissing(StatusWithoutOutput {
                        locality: EndpointLocality::Unknown,
                        removes_completed_downloads: false,
                        sorting_mode: Ok(None)
                    })
                ));
                assert!(matches!(
                    decode(&prefs, None).unwrap().into_status(),
                    Err(QbitError::InvalidResponse)
                ));
            }
            let mut retention_only = valid.clone();
            retention_only["save_path"] = Value::Null;
            retention_only["max_ratio_enabled"] = Value::Bool(true);
            retention_only["max_ratio_act"] = serde_json::json!(1);
            assert!(matches!(
                decode(&retention_only, None).unwrap(),
                ClientStatusSnapshot::OutputMissing(StatusWithoutOutput {
                    removes_completed_downloads: true,
                    ..
                })
            ));
            let mut absent = valid.clone();
            absent.as_object_mut().unwrap().remove("save_path");
            assert!(matches!(
                decode(&absent, None).unwrap(),
                ClientStatusSnapshot::OutputMissing(_)
            ));
            for value in [
                serde_json::json!(42),
                serde_json::json!("relative"),
                serde_json::json!("/private\u{0}path"),
                serde_json::json!("/../escape"),
                serde_json::json!(format!("/{}", "x".repeat(4096))),
            ] {
                let mut prefs = valid.clone();
                prefs["save_path"] = value;
                assert!(matches!(
                    decode(&prefs, None).unwrap(),
                    ClientStatusSnapshot::OutputInvalid(_)
                ));
            }
            assert!(matches!(
                decode(&valid, Some("../escape")).unwrap(),
                ClientStatusSnapshot::OutputInvalid(_)
            ));
            for category in [
                None,
                Some("movies/new"),
                Some(r"C:\downloads"),
                Some(r"\\server\share"),
            ] {
                let status = decode(&valid, category).unwrap().into_status().unwrap();
                assert_eq!(status.domain, domain);
                assert_eq!(status.locality, EndpointLocality::Unknown);
            }
            for key in [
                "max_ratio_enabled",
                "max_seeding_time_enabled",
                "max_seeding_time",
                "max_ratio_act",
            ] {
                let mut prefs = valid.clone();
                // The time value is required only when its policy is enabled.
                prefs["max_seeding_time_enabled"] = serde_json::json!(true);
                prefs.as_object_mut().unwrap().remove(key);
                assert!(matches!(
                    decode(&prefs, None),
                    Err(QbitError::InvalidResponse)
                ));
            }
            let mut disabled_time = valid.clone();
            disabled_time
                .as_object_mut()
                .unwrap()
                .remove("max_seeding_time");
            assert!(decode(&disabled_time, None).unwrap().into_status().is_ok());
            assert!(matches!(
                decode(&Value::Null, None),
                Err(QbitError::InvalidResponse)
            ));
        }
    }

    #[test]
    fn retention_validation_preserves_threshold_and_required_facts() {
        for action in 0..=3 {
            for (ratio, enabled, minutes, risk) in [
                (true, false, -1, true),
                (false, true, 20159, true),
                (false, true, 20160, false),
                (false, false, 0, false),
                (false, true, -1, true),
            ] {
                let prefs = serde_json::json!({"max_ratio_enabled":ratio,
                    "max_seeding_time_enabled":enabled,"max_seeding_time":minutes,
                    "max_ratio_act":action});
                assert_eq!(
                    validate_retention(Version(2, 11, 0), &prefs),
                    if risk && matches!(action, 1 | 3) {
                        Err(QbitError::UnsafeRetention)
                    } else {
                        Ok(())
                    }
                );
            }
        }
        let valid = serde_json::json!({"max_ratio_enabled":false,
            "max_seeding_time_enabled":true,"max_seeding_time":20160,"max_ratio_act":1});
        for key in [
            "max_ratio_enabled",
            "max_seeding_time_enabled",
            "max_seeding_time",
            "max_ratio_act",
        ] {
            let mut invalid = valid.clone();
            invalid.as_object_mut().unwrap().remove(key);
            assert_eq!(
                validate_retention(Version(2, 11, 0), &invalid),
                Err(QbitError::InvalidResponse)
            );
            invalid[key] = serde_json::Value::Null;
            assert_eq!(
                validate_retention(Version(2, 11, 0), &invalid),
                Err(QbitError::InvalidResponse)
            );
        }
    }

    #[test]
    fn seed_limits_preserve_unknowns_units_boundaries_and_policy_separation() {
        let base = serde_json::json!({"state":"pausedUP","ratio":1.9995,"ratio_limit":2.0,"seeding_time_limit":-1,"inactive_seeding_time_limit":-1,"seeding_time":3599,"last_activity":1000});
        let prefs = serde_json::json!({"max_ratio_enabled":true,"max_ratio":3.0,"max_seeding_time_enabled":true,"max_seeding_time":60,"max_inactive_seeding_time_enabled":false,"max_inactive_seeding_time":-1,"max_ratio_act":3});
        let evaluate = |torrent: &Value, global: &Value, now| {
            seed_policy(
                Version(2, 11, 0),
                torrent,
                &serde_json::json!({}),
                global,
                true,
                now,
            )
            .unwrap()
        };
        let result = evaluate(&base, &prefs, 4600);
        assert_eq!(result.ready, Some(true));
        assert_eq!(result.client_removes_on_limit(), Some(true));
        let mut torrent = base.clone();
        torrent["ratio"] = serde_json::json!(1.998);
        assert_eq!(evaluate(&torrent, &prefs, 4600).ready, Some(false));
        torrent["ratio_limit"] = serde_json::json!(-1);
        torrent["seeding_time_limit"] = serde_json::json!(-2);
        assert_eq!(
            evaluate(&torrent, &prefs, 4600).seeding_minutes.effective,
            SeedLimit::Limited(60)
        );
        assert_eq!(evaluate(&torrent, &prefs, 4600).ready, Some(false));
        torrent["seeding_time"] = serde_json::json!(3600);
        assert_eq!(evaluate(&torrent, &prefs, 4600).ready, Some(true));
        // An explicit unlimited axis overrides enabled global policy.
        torrent["seeding_time_limit"] = serde_json::json!(-1);
        assert_eq!(evaluate(&torrent, &prefs, 4600).ready, Some(false));
        torrent["inactive_seeding_time_limit"] = serde_json::json!(60);
        assert_eq!(evaluate(&torrent, &prefs, 4600).ready, Some(false));
        assert_eq!(evaluate(&torrent, &prefs, 4601).ready, Some(true));
        for timestamp in [serde_json::json!(0), serde_json::json!(5000)] {
            torrent["last_activity"] = timestamp;
            assert_eq!(evaluate(&torrent, &prefs, 4600).ready, None);
        }
        torrent.as_object_mut().unwrap().remove("last_activity");
        assert_eq!(evaluate(&torrent, &prefs, 4600).ready, None);
        // Any known reached axis wins OR even when another axis is unknown; zero is active.
        torrent["ratio_limit"] = serde_json::json!(0);
        assert_eq!(evaluate(&torrent, &prefs, 4600).ready, Some(true));
        for state in ["uploading", "forcedUP", "checkingUP", "downloading"] {
            torrent["state"] = serde_json::json!(state);
            assert_eq!(evaluate(&torrent, &prefs, 4600).ready, Some(false));
        }
        torrent["state"] = serde_json::json!("stoppedUP");
        assert_eq!(
            seed_policy(
                Version(2, 11, 0),
                &torrent,
                &serde_json::json!({}),
                &prefs,
                false,
                4600
            )
            .unwrap()
            .ready,
            Some(false)
        );
        torrent["ratio_limit"] = serde_json::json!(-2);
        torrent["inactive_seeding_time_limit"] = serde_json::json!(-1);
        let mut global = prefs.clone();
        global.as_object_mut().unwrap().remove("max_ratio_enabled");
        assert_eq!(evaluate(&torrent, &global, 4600).ready, None);
        global["max_ratio_enabled"] = serde_json::json!(false);
        global.as_object_mut().unwrap().remove("max_ratio");
        assert_eq!(evaluate(&torrent, &global, 4600).ready, Some(false));
        global["max_ratio_enabled"] = serde_json::json!(true);
        assert_eq!(evaluate(&torrent, &global, 4600).ready, None);
        torrent["ratio_limit"] = serde_json::json!(-1);
        torrent["seeding_time_limit"] = serde_json::json!(60);
        torrent.as_object_mut().unwrap().remove("seeding_time");
        assert_eq!(
            seed_policy(
                Version(2, 11, 0),
                &torrent,
                &serde_json::json!({"seeding_time":3600}),
                &prefs,
                true,
                4600
            )
            .unwrap()
            .ready,
            Some(true)
        );
        assert_eq!(
            seed_policy(
                Version(2, 11, 0),
                &torrent,
                &serde_json::json!({"seeding_time":-1}),
                &prefs,
                true,
                4600
            )
            .unwrap()
            .ready,
            None
        );
        for bad in [
            serde_json::json!(-3),
            serde_json::json!(1.5),
            Value::Null,
            serde_json::json!("60"),
            serde_json::json!(i64::MAX),
        ] {
            torrent["seeding_time_limit"] = bad;
            assert!(matches!(
                seed_policy(
                    Version(2, 11, 0),
                    &torrent,
                    &serde_json::json!({}),
                    &prefs,
                    true,
                    4600
                ),
                Err(QbitError::InvalidResponse)
            ));
        }
        torrent = base.clone();
        let mut bad = prefs.clone();
        bad["max_ratio_enabled"] = serde_json::json!(1);
        assert!(
            seed_policy(
                Version(2, 11, 0),
                &torrent,
                &serde_json::json!({}),
                &bad,
                true,
                4600
            )
            .is_err()
        );
    }
    #[test]
    fn optional_seeding_time_preserves_safe_integer_contract() {
        let client = super::super::http::HttpClient::new().unwrap();
        let operation = client.operation(uuid::Uuid::new_v4()).unwrap();
        let settings = ProviderSettings::Qbittorrent {
            endpoint: String::new(),
            tv: None,
            movies: None,
        };
        let session = Session {
            operation: &operation,
            settings: &settings,
            credentials: None,
            headers: Vec::new(),
            observed_sids: Vec::new(),
            version: Version(2, 11, 0),
            legacy: false,
            authenticated: false,
            retry_evidence: None,
        };
        let mut value = serde_json::json!({"hash":"1111111111111111111111111111111111111111","category":"tv","name":"item","state":"downloading","progress":0.5,"size":100,"amount_left":50,"dlspeed":1,"upspeed":0,"ratio":0.0});
        assert_eq!(
            session
                .item(&value, MediaDomain::Tv)
                .unwrap()
                .seeding_seconds,
            None
        );
        value["seeding_time"] = serde_json::json!(9_007_199_254_740_991u64);
        assert_eq!(
            session
                .item(&value, MediaDomain::Tv)
                .unwrap()
                .seeding_seconds,
            Some(9_007_199_254_740_991)
        );
        for invalid in [
            serde_json::json!(9_007_199_254_740_992u64),
            serde_json::json!(-1),
            serde_json::json!(1.5),
            serde_json::json!("60"),
            Value::Null,
        ] {
            value["seeding_time"] = invalid;
            assert!(matches!(
                session.item(&value, MediaDomain::Tv),
                Err(QbitError::InvalidResponse)
            ));
        }
    }
    #[test]
    fn torrent_and_magnet_identity_are_original_bytes_not_guessed_names() {
        let info = b"d6:lengthi1e4:name1:x12:piece lengthi16384e6:pieces20:12345678901234567890e";
        let mut torrent = b"d4:info".to_vec();
        torrent.extend(info);
        torrent.push(b'e');
        assert_eq!(
            torrent_hashes(&torrent).unwrap(),
            vec![digest_hex(&ring::digest::SHA1_FOR_LEGACY_USE_ONLY, info)]
        );
        let v2 = b"d9:file treede12:meta versioni2e4:name1:x12:piece lengthi16384ee";
        let mut torrent = b"d4:info".to_vec();
        torrent.extend(v2);
        torrent.push(b'e');
        assert_eq!(
            torrent_hashes(&torrent).unwrap(),
            vec![digest_hex(&ring::digest::SHA256, v2)]
        );
        assert_eq!(
            magnet_hashes("magnet:?xt=urn:btih:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA").unwrap(),
            vec!["0".repeat(40)]
        );
        let hybrid = format!(
            "magnet:?xt=urn:btih:{}&xt=urn:btmh:1220{}",
            "1".repeat(40),
            "2".repeat(64)
        );
        assert_eq!(magnet_hashes(&hybrid).unwrap().len(), 2);
        assert!(
            magnet_hashes(&format!(
                "magnet:?xt=urn:btih:{}&xt=urn:btih:{}",
                "1".repeat(40),
                "2".repeat(40)
            ))
            .is_err()
        );
        for bad in [
            b"d4:infode4:infodee".as_slice(),
            b"d4:infoi1ee",
            b"d4:infod6:pieces0:eejunk",
            b"d4:infod6:pieces03:abcee",
        ] {
            assert!(torrent_hashes(bad).is_err())
        }
        let mut deep = b"d4:info".to_vec();
        deep.extend(vec![b'l'; 40]);
        deep.extend(vec![b'e'; 41]);
        assert!(torrent_hashes(&deep).is_err());
    }

    #[test]
    fn content_name_prefers_utf8_and_skips_an_undecodable_legacy_name() {
        // A non-UTF-8 legacy name must not hide the UTF-8 variant; the metainfo itself
        // stays valid for hashing, so such a torrent is grabbable and needs its name.
        let mut torrent = b"d4:infod4:name2:".to_vec();
        torrent.extend([0xff, 0xfe]);
        torrent.extend(
            b"10:name.utf-813:Harbor.S01E0112:piece lengthi16384e6:pieces20:01234567890123456789ee",
        );
        assert!(torrent_hashes(&torrent).is_ok());
        assert_eq!(
            torrent_content_name(&torrent).as_deref(),
            Some("Harbor.S01E01")
        );
        let mut legacy = b"d4:infod4:name2:".to_vec();
        legacy.extend([0xff, 0xfe]);
        legacy.extend(b"12:piece lengthi16384e6:pieces20:01234567890123456789ee");
        assert_eq!(torrent_content_name(&legacy), None);
        let plain = b"d4:infod6:lengthi1e4:name5:x.mkv12:piece lengthi16384e6:pieces20:01234567890123456789ee";
        assert_eq!(torrent_content_name(plain).as_deref(), Some("x.mkv"));
    }

    #[test]
    fn a_listed_job_is_matched_by_its_full_or_shortened_hash() {
        let (v1, v2) = (
            "a".repeat(40),
            format!("{}{}", "b".repeat(40), "c".repeat(24)),
        );
        let mut identity = SubmissionIdentity::tokenized(
            MediaTarget::Movie(1),
            v2.clone(),
            String::new(),
            String::new(),
        );
        identity.hashes.push(v1.clone());
        for id in [v1.as_str(), &v2, &v2[..40]] {
            assert!(identity.names(id), "{id}");
        }
        for id in ["", "SABnzbd_nzo_1", &v1[..39], &v2[..41], &"c".repeat(40)] {
            assert!(!identity.names(id), "{id}");
        }
    }
}
