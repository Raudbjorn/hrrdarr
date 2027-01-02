//! Persisted first-pair configuration. Saving configuration performs no network requests.
pub mod administration;
pub(crate) mod backoff;
pub mod blackhole;
pub mod categories;
mod client_options;
mod credentials;
pub(crate) mod download;
pub mod draft;
pub mod freebox;
pub mod hadouken;
pub mod http;
pub mod indexer;
mod indexer_backoff;
pub(crate) use indexer_backoff::is_blocked as indexer_is_blocked;
pub mod indexer_options;
pub mod label_client;
pub mod nzbget;
pub mod nzbvortex;
pub mod qbittorrent;
pub mod rqbit;
pub mod sabnzbd;
pub(crate) mod selection;
pub mod transmission;
pub mod tribler;
pub mod usenet_downloadstation;
mod vuze;
use crate::{
    api::{ApiPage, Change, MediaDomain, change},
    db::Database,
};
use axum::{
    Json, Router,
    extract::{
        DefaultBodyLimit, Path, Query, State,
        rejection::{JsonRejection, QueryRejection},
    },
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{get, post},
};
pub use credentials::{CredentialKey, Credentials, IndexerAccess, IndexerParameter};
use libsql::{Connection, params};
pub use selection::ClientSelection;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeSet, sync::Arc};
use uuid::Uuid;

mod dto;
mod error;
mod mounted;
pub(crate) use mounted::TransportPreferences;
pub(crate) fn valid_selection(ids: &[u32], tv: bool, languages: bool) -> bool {
    let range = if languages {
        1..=crate::languages::max_language_id(tv) as u32
    } else {
        0..=if tv { 2 } else { 1 }
    };
    let mut seen = 0_u64;
    ids.iter().all(|&id| {
        if !range.contains(&id) || seen & (1 << id) != 0 {
            return false;
        }
        seen |= 1 << id;
        true
    })
}

mod seed_criteria;
pub use seed_criteria::SeedCriteria;
pub(crate) use seed_criteria::{MAX_MINUTES, MAX_RATIO, SeedLimits};
mod scopes;
mod settings;
#[cfg(test)]
mod tests;
pub(crate) use crate::api::MAX_DOMAIN_CLIENTS;
pub use dto::*;
pub(crate) use error::{Error, Result};
use error::{
    bad, bad_endpoint, capacity, conflict, corrupt, credentials_required, invalid, locked, missing,
};
pub use scopes::*;
pub use settings::*;

/// Refuse a download-client scope when the media domain already holds the maximum number
/// of other download-client scopes across all client implementations and enabled states.
/// Replacing an existing client's scope within a <= 128 domain does not consume an extra slot.
async fn check_client_capacity(
    conn: &Connection,
    id: &str,
    domains: [(&str, bool); 2],
) -> Result<()> {
    for (media, present) in domains {
        if !present {
            continue;
        }
        let others: i64 = conn
            .query(
                "SELECT count(*) FROM provider_scopes s JOIN provider_implementations r ON r.implementation=s.implementation WHERE r.kind='download_client' AND s.media_type=? AND s.provider_id<>?",
                params![media, id],
            )
            .await?
            .next()
            .await?
            .ok_or_else(corrupt)?
            .get(0)?;
        if others >= MAX_DOMAIN_CLIENTS as i64 {
            return Err(capacity());
        }
    }
    Ok(())
}
#[derive(Clone)]
pub(crate) struct Context {
    mounted_domain: Option<MediaDomain>,
    db: Arc<Database>,
    key: Option<Arc<CredentialKey>>,
    transport: Arc<std::result::Result<http::HttpClient, http::HttpError>>,
    push_host_policy: Arc<http::PushHostPolicy>,
    backoff_started: std::time::Instant,
    selection_cursor: Arc<std::sync::Mutex<[Option<String>; 2]>>,
}
pub fn router(db: Arc<Database>, key: Option<Arc<CredentialKey>>) -> Router {
    router_with_refresh(db, key).0
}

/// HTTP requests and durable refreshes share connection pools, provider lanes and cooldowns.
pub fn router_with_refresh(
    db: Arc<Database>,
    key: Option<Arc<CredentialKey>>,
) -> (Router, RefreshClient) {
    router_with_validation(db, key, http::CertificateValidation::Enabled)
}

pub fn router_with_validation(
    db: Arc<Database>,
    key: Option<Arc<CredentialKey>>,
    policy: http::CertificateValidation,
) -> (Router, RefreshClient) {
    let context = Context {
        mounted_domain: None,
        db,
        key,
        transport: Arc::new(http::HttpClient::with_validation(policy)),
        push_host_policy: Arc::new(http::PushHostPolicy::from_env()),
        backoff_started: std::time::Instant::now(),
        selection_cursor: Arc::new(std::sync::Mutex::new([None, None])),
    };
    let router = Router::new()
        .route("/api/v1/providers", get(list).post(create))
        .route(
            "/api/v1/{media_type}/config/indexer",
            get(indexer_options::show).put(indexer_options::update),
        )
        .route("/api/v1/providers/schema", get(administration::schema))
        .route(
            "/api/v1/providers/bulk",
            axum::routing::put(administration::update).delete(administration::delete),
        )
        .route("/api/v1/providers/testall", post(administration::test_all))
        .route("/api/v1/providers/test-draft", post(draft::test))
        .route(
            "/api/v1/providers/indexer-categories",
            post(categories::discover),
        )
        .route(
            "/api/v1/providers/{id}",
            get(detail).put(update).delete(delete),
        )
        .route("/api/v1/providers/{id}/test", post(test))
        .route(
            "/api/v1/providers/{id}/waiting-downloads",
            get(waiting_downloads),
        )
        .route("/api/v1/providers/{id}/search", post(search))
        .route("/api/v1/providers/{id}/downloads", post(downloads))
        .route("/api/v1/providers/{id}/files", post(files))
        .route("/api/v1/providers/{id}/path-preview", post(path_preview))
        .layer(DefaultBodyLimit::max(32 * 1024))
        .with_state(context.clone());
    (router, RefreshClient(context, None))
}

// Scoped to one serial health command. Keep only protocol observations, never
// settings, credentials, provider names or transport sessions. The provider and
// revision are reloaded on every use so edits cannot reuse an earlier observation.
type HealthStatusCache = std::sync::Mutex<
    std::collections::BTreeMap<
        (Uuid, i64, &'static str),
        std::result::Result<qbittorrent::ClientStatusSnapshot, RefreshError>,
    >,
>;

#[derive(Clone)]
pub struct RefreshClient(Context, Option<Arc<HealthStatusCache>>);

impl RefreshClient {
    pub(crate) fn for_health_attempt(&self) -> Self {
        Self(self.0.clone(), Some(Arc::new(HealthStatusCache::default())))
    }

    pub fn with_push_host_policy(&self, policy: http::PushHostPolicy) -> Self {
        let mut context = self.0.clone();
        context.push_host_policy = Arc::new(policy);
        Self(context, self.1.clone())
    }

    pub(crate) fn push_host_policy(&self) -> &http::PushHostPolicy {
        self.0.push_host_policy.as_ref()
    }

    pub(crate) async fn inspect_client_setting(
        &self,
        provider_id: &str,
        revision: i64,
        domain: MediaDomain,
        sorting: bool,
    ) -> std::result::Result<Option<&'static str>, AutomationError> {
        let (_, status, _) = self
            .inspect_client_status_snapshot(provider_id, revision, domain)
            .await?;
        use qbittorrent::ClientStatusSnapshot;
        let (removes, sorts) = match status {
            ClientStatusSnapshot::Status(s) => (s.removes_completed_downloads, s.sorting_mode),
            ClientStatusSnapshot::OutputMissing(s) | ClientStatusSnapshot::OutputInvalid(s) => {
                (s.removes_completed_downloads, s.sorting_mode)
            }
        };
        if sorting {
            sorts.map_err(|_| RefreshError::new("status_unavailable", false))
        } else {
            Ok(removes.then_some("automatic removal"))
        }
    }
}

impl RefreshClient {
    pub(crate) async fn control_download(
        &self,
        provider_id: &str,
        revision: i64,
        target: MediaDomain,
        expected: &str,
        action: qbittorrent::Control,
    ) -> std::result::Result<(), qbittorrent::QbitError> {
        use qbittorrent::QbitError;
        let (provider, credentials) = network_snapshot(&self.0, provider_id)
            .await
            .map_err(|_| QbitError::ScopeConflict)?;
        if !provider.enabled || provider.revision != revision {
            return Err(QbitError::ScopeConflict);
        }
        let mut op = self
            .0
            .transport
            .as_ref()
            .as_ref()
            .map_err(|e| QbitError::Http(*e))?
            .operation(provider.id)?
            .with_timeout(provider.http_timeout());
        op.guard_revision(&self.0.db, &provider, None);
        let settings = &provider.settings;
        let credentials = credentials.as_ref();
        match settings {
            ProviderSettings::Qbittorrent { .. } => {
                qbittorrent::control(&op, settings, credentials, target, expected, action).await
            }
            ProviderSettings::Transmission { .. } | ProviderSettings::Vuze { .. } => {
                transmission::control(&op, settings, credentials, target, expected, action).await
            }
            ProviderSettings::Sabnzbd { .. } => {
                sabnzbd::control(&op, settings, credentials, target, expected, action).await
            }
            ProviderSettings::Nzbget { .. } => {
                nzbget::control(&op, settings, credentials, target, expected, action).await
            }
            ProviderSettings::NzbVortex { .. } => {
                nzbvortex::control(&op, settings, credentials, target, expected, action).await
            }
            ProviderSettings::UsenetDownloadStation { .. } => {
                usenet_downloadstation::control(
                    &op,
                    settings,
                    credentials,
                    target,
                    expected,
                    action,
                )
                .await
            }
            settings if settings.is_label_torrent() => {
                label_client::control(&op, settings, credentials, target, expected, action).await
            }
            _ => Err(QbitError::UnsupportedFeature),
        }
    }
    pub(crate) fn mounted_context(mut self, domain: MediaDomain) -> Context {
        self.0.mounted_domain = Some(domain);
        self.0
    }
}

impl Context {
    fn mounted_scopes(&self) -> Option<(&'static str, &'static str)> {
        self.mounted_domain.map(|domain| match domain {
            MediaDomain::Tv => ("tv", "movies"),
            MediaDomain::Movies => ("movies", "tv"),
        })
    }

    /// Native probes visit every configured category. Hide the other domain
    /// before probing and signal that the result covers only part of the provider.
    fn limit_probe(&self, settings: &mut ProviderSettings) -> Result<bool> {
        let Some((media, other)) = self.mounted_scopes() else {
            return Ok(false);
        };
        let mut value = serde_json::to_value(&*settings).map_err(|_| corrupt())?;
        if !value[media].is_object() {
            return Err(conflict());
        }
        if value[other].is_null() {
            return Ok(false);
        }
        value[other] = serde_json::Value::Null;
        *settings = serde_json::from_value(value).map_err(|_| corrupt())?;
        Ok(true)
    }

    /// Compare all transport settings except the mounted scope, including any
    /// implementation-specific connection options that the V3 resource exposes.
    fn guard_mounted_update(&self, old: &Provider, input: &ProviderInput) -> Result<()> {
        let Some((media, other)) = self.mounted_scopes() else {
            return Ok(());
        };
        let mut before = serde_json::to_value(&old.settings).map_err(|_| corrupt())?;
        let after = serde_json::to_value(&input.settings).map_err(|_| corrupt())?;
        if after[media].is_null() || before[other] != after[other] {
            return Err(conflict());
        }
        if !before[other].is_null() {
            before[media] = after[media].clone();
            if before != after
                || old.name != input.name
                || old.priority != input.priority
                || old.enabled != input.enabled
                || !input.credentials.is_missing()
            {
                return Err(conflict());
            }
        }
        Ok(())
    }

    /// A revision bump fences work in both domains (0059). Cached observations
    /// expire normally, refresh policies reconcile and the worker renews RSS schedules, but pinned
    /// work must survive.
    async fn guard_mounted_write(&self, tx: &Connection, id: &str, deleting: bool) -> Result<()> {
        let Some((media, _)) = self.mounted_scopes() else {
            return Ok(());
        };
        let blocked = tx.query(
            "SELECT 1 WHERE
                NOT EXISTS (SELECT 1 FROM provider_scopes WHERE provider_id=?1 AND media_type=?2)
                OR (?3 AND EXISTS (SELECT 1 FROM provider_scopes WHERE download_client_id=?1 AND media_type=?2))
                OR (?3 AND EXISTS (SELECT 1 FROM release_profile_indexers WHERE provider_id=?1 AND media_type=?2))
                OR EXISTS (SELECT 1 FROM indexer_status WHERE provider_id=?1 AND media_type<>?2)
                OR EXISTS (SELECT 1 FROM download_failure_policies f JOIN providers p ON p.id=f.provider_id
                           WHERE p.id=?1 AND f.media_type<>?2 AND f.provider_revision=p.revision AND (f.blocklist OR f.retry))
                OR EXISTS (SELECT 1 FROM commands WHERE provider_id=?1 AND status IN ('queued','running','retry_wait'))
                OR EXISTS (SELECT 1 FROM rss_commands WHERE (indexer_id=?1 OR client_id=?1) AND status IN ('queued','running','retry_wait'))
                OR EXISTS (SELECT 1 FROM search_commands WHERE (indexer_id=?1 OR client_id=?1) AND status IN ('queued','running','retry_wait'))
                OR EXISTS (
                    SELECT 1 FROM rss_candidates r
                    WHERE (r.client_id=?1 OR r.indexer_id=?1)
                    AND (r.status IN ('pending','prepared','submitting','reconciling','needs_attention')
                         OR EXISTS (SELECT 1 FROM client_controls cc WHERE cc.candidate_id=r.id AND cc.status IN ('pending','running','unknown'))
                         -- Match receipt ownership in failed_downloads_free_targets. A cancelled preflight can still resume.
                         OR (r.status='observed'
                             AND NOT EXISTS (SELECT 1 FROM download_failures f WHERE f.candidate_id=r.id)
                             AND NOT EXISTS (SELECT 1 FROM rss_candidate_imports i
                                             JOIN import_journal j ON j.operation_id=i.operation_id
                                             JOIN import_history h ON h.operation_id=j.operation_id
                                             WHERE i.candidate_id=r.id AND j.phase='complete')
                             AND NOT EXISTS(SELECT 1 FROM downloaded_scan_complete_coverage v WHERE v.candidate_id=r.id)
                             AND NOT EXISTS(SELECT 1 FROM manual_import_complete_coverage v WHERE v.candidate_id=r.id)))
                )",
            params![id, media, i64::from(deleting)],
        ).await?.next().await?.is_some();
        if blocked {
            return Err(conflict());
        }
        Ok(())
    }
}

#[derive(Clone, Debug)]
pub(crate) struct RefreshError {
    pub code: &'static str,
    pub retryable: bool,
    pub retry_after_seconds: Option<u32>,
    pub client_failure: bool,
    pub definitely_not_submitted: bool,
    pub client_retry_kind: ClientRetryKind,
    pub client_retry_eligible: bool,
}
/// Pending-release policy, independent of add safety and health attribution.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum ClientRetryKind {
    #[default]
    Other = 0,
    Unavailable = 1,
    Authentication = 2,
}
pub(crate) type AutomationError = RefreshError;
#[derive(Debug)]
pub(crate) struct PreparationError {
    pub error: AutomationError,
    pub identity: Option<qbittorrent::SubmissionIdentity>,
    pub client_changed: bool,
    pub local_storage_failure: bool,
}
impl PreparationError {
    fn release(error: AutomationError) -> Self {
        Self {
            error,
            identity: None,
            client_changed: false,
            local_storage_failure: false,
        }
    }
    fn lookup(error: Error) -> Self {
        let local_storage_failure = matches!(&error, Error::Plain(_, "provider_database_error", _));
        let mut failure = Self::configuration(refresh_error(error));
        failure.local_storage_failure = local_storage_failure;
        failure
    }
    fn configuration(error: AutomationError) -> Self {
        let client_changed = matches!(error.code, "provider_changed" | "provider_unavailable");
        Self {
            error,
            identity: None,
            client_changed,
            local_storage_failure: false,
        }
    }
}

// Keep local storage provenance at the lookup boundary; release/client HTTP
// failures can share refresh_failed and must never acquire this classification.
fn automation_lookup_error(error: Error) -> AutomationError {
    if matches!(&error, Error::Plain(_, "provider_database_error", _)) {
        RefreshError::new("provider_database_error", true)
    } else {
        refresh_error(error)
    }
}
fn preparation_error(error: qbittorrent::QbitError) -> PreparationError {
    let mapped = match error {
        qbittorrent::QbitError::InvalidRequest => RefreshError::new("invalid_release", false),
        // These requests fetch release bytes, never communicate with the download client.
        qbittorrent::QbitError::Http(error) => {
            let mut mapped = refresh_error(http_error(error).0);
            if mapped.code == "provider_unavailable" {
                mapped.code = "refresh_failed";
            }
            mapped
        }
        other => refresh_error(qbit_error(other).0),
    };
    PreparationError::release(mapped)
}

impl RefreshError {
    fn new(code: &'static str, retryable: bool) -> Self {
        Self {
            code,
            retryable,
            retry_after_seconds: None,
            client_failure: false,
            definitely_not_submitted: false,
            client_retry_kind: ClientRetryKind::Other,
            client_retry_eligible: false,
        }
    }
}
fn refresh_error(error: Error) -> RefreshError {
    match error {
        Error::RateLimited(seconds) => RefreshError {
            code: "refresh_failed",
            retryable: true,
            retry_after_seconds: Some(seconds.clamp(1, 86400)),
            client_failure: false,
            definitely_not_submitted: false,
            client_retry_kind: ClientRetryKind::Other,
            client_retry_eligible: false,
        },
        Error::Plain(_, "provider_revision_conflict", _) => {
            RefreshError::new("provider_changed", false)
        }
        Error::Plain(
            _,
            code @ ("download_client_unavailable"
            | "unsupported_target"
            | "refresh_limit"
            | "protocol_mismatch"),
            _,
        ) => RefreshError::new(code, false),
        Error::Plain(_, "timeout", _) => RefreshError::new("refresh_timeout", true),
        Error::Plain(_, "response_too_large", _) => RefreshError::new("refresh_limit", false),
        Error::Plain(status, code, _)
            if status == StatusCode::NOT_FOUND
                || status == StatusCode::SERVICE_UNAVAILABLE
                || code == "authentication"
                || status == StatusCode::BAD_REQUEST
                || status == StatusCode::UNPROCESSABLE_ENTITY =>
        {
            RefreshError::new("provider_unavailable", false)
        }
        Error::Plain(_, "provider_busy", _) => RefreshError {
            code: "refresh_failed",
            retryable: true,
            retry_after_seconds: Some(1),
            client_failure: false,
            definitely_not_submitted: false,
            client_retry_kind: ClientRetryKind::Other,
            client_retry_eligible: false,
        },
        _ => RefreshError::new("refresh_failed", true),
    }
}
/// Private health distinction, before lossy public automation error mapping.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum CommunicationProbeError {
    RemoteFailure,
    Unevaluated(&'static str),
    /// A cached cooldown refused dispatch; remaining seconds until a request may be sent.
    Cooldown(u32),
}
fn communication_error(error: qbittorrent::QbitError) -> CommunicationProbeError {
    use CommunicationProbeError::{RemoteFailure, Unevaluated};
    use http::HttpError as H;
    use qbittorrent::QbitError as Q;
    match error {
        Q::Http(H::LocalUnavailable { timeout: true }) => Unevaluated("check_timeout"),
        Q::Http(
            H::LocalUnavailable { timeout: false }
            | H::Busy
            | H::InvalidRequest
            | H::ResponseTooLarge,
        )
        | Q::InvalidRequest
        | Q::ScopeConflict
        | Q::UnsupportedFeature
        | Q::UnsafeRetention
        | Q::MutationUnknown
        | Q::Unstable => Unevaluated("check_failed"),
        Q::Http(
            H::Authentication
            | H::CloudflareChallenge
            | H::RateLimited { .. }
            | H::Redirect
            | H::Transport
            | H::Timeout
            | H::InvalidResponse,
        )
        | Q::Folder(_)
        // The item-list probe only yields NotFound from an HTTP 404: a rejected route is remote.
        | Q::NotFound
        | Q::InvalidResponse
        | Q::UnsupportedVersion
        | Q::Rejected => RemoteFailure,
    }
}
// Identity mapping is valid only for local POSIX syntax; never reinterpret an unmapped UNC.
fn local_download_root(path: &str) -> Option<String> {
    if path.starts_with("//") {
        return None;
    }
    if path == "/" {
        return Some(path.into());
    }
    crate::library::normalized_path(path)
}

/// Private download paths and file facts; never directly serialize these into an API response.
pub(crate) struct OwnedDownloadDetails {
    pub local_watch: bool,
    pub details: download::DownloadDetails,
    pub host: String,
}
pub(crate) enum PathOutput {
    Local(String),
    Missing,
    Invalid(Option<String>),
}
pub(crate) struct PathOutputFacts {
    pub locality: qbittorrent::EndpointLocality,
    pub output: PathOutput,
}
impl RefreshClient {
    pub(crate) fn backoff_grace_elapsed(&self) -> bool {
        self.0.backoff_started.elapsed() >= backoff::STARTUP_GRACE
    }
    /// Read the actual scoped item list; connection/version success alone is insufficient.
    pub(crate) async fn probe_download_communication(
        &self,
        id: &str,
        revision: i64,
        domain: MediaDomain,
    ) -> std::result::Result<(), CommunicationProbeError> {
        use CommunicationProbeError::Unevaluated;
        let context = &self.0;
        let (provider, credentials) = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            network_snapshot(context, id),
        )
        .await
        .map_err(|_| Unevaluated("check_timeout"))?
        .map_err(|error| match error {
            Error::Plain(_, "provider_database_error", _) => Unevaluated("storage_error"),
            _ => Unevaluated("check_failed"),
        })?;
        let scoped = provider.settings.client_scoped(domain);
        if provider.revision != revision || !provider.enabled || !scoped {
            return Err(Unevaluated("check_failed"));
        }
        provider
            .settings
            .validate()
            .map_err(|_| Unevaluated("check_failed"))?;
        let transport = context
            .transport
            .as_ref()
            .as_ref()
            .map_err(|_| Unevaluated("check_failed"))?;
        // Acquisition cooldown is old evidence; an HTTP429 returned by the probe is new evidence.
        let operation = transport
            .operation(provider.id)
            .map_err(|error| match error {
                http::HttpError::RateLimited {
                    retry_after_seconds,
                } => CommunicationProbeError::Cooldown(retry_after_seconds.unwrap_or(60)),
                _ => Unevaluated("check_failed"),
            })?
            .with_timeout(provider.http_timeout());
        let work = async {
            let result = refresh_items(
                provider.id,
                &operation,
                &provider.settings,
                credentials.as_ref(),
                domain,
            )
            .await
            .map(|_| ())
            .map_err(communication_error);
            current_revision(&context.db, &provider)
                .await
                .map_err(|error| match error {
                    Error::Plain(_, "provider_database_error", _) => Unevaluated("storage_error"),
                    _ => Unevaluated("check_failed"),
                })?;
            operation
                .ensure_active()
                .map_err(|_| Unevaluated("check_timeout"))?;
            result
        };
        tokio::time::timeout_at(operation.deadline(), work)
            .await
            .map_err(|_| Unevaluated("check_timeout"))?
    }
    /// Fresh, revision-fenced status for health; never exposes remote paths or credentials.
    pub(crate) async fn inspect_client_status(
        &self,
        provider_id: &str,
        revision: i64,
        domain: MediaDomain,
    ) -> std::result::Result<qbittorrent::EndpointLocality, AutomationError> {
        self.inspect_client_status_snapshot(provider_id, revision, domain)
            .await
            .and_then(|(_, status, _)| match status {
                qbittorrent::ClientStatusSnapshot::Status(status) => Ok(status.locality),
                _ => Err(refresh_error(
                    qbit_error(qbittorrent::QbitError::InvalidResponse).0,
                )),
            })
    }

    /// Fresh active-scope output directories in the configured local path namespace.
    /// Private facts only: the health engine owns comparisons, invalidation and publication.
    pub(crate) async fn inspect_download_roots(
        &self,
        provider_id: &str,
        revision: i64,
        domain: MediaDomain,
    ) -> std::result::Result<Vec<String>, AutomationError> {
        let (provider, status, deadline) = self
            .inspect_client_status_snapshot(provider_id, revision, domain)
            .await?;
        let qbittorrent::ClientStatusSnapshot::Status(status) = status else {
            return Err(refresh_error(
                qbit_error(qbittorrent::QbitError::InvalidResponse).0,
            ));
        };
        let output = self
            .resolve_download_root(&provider, status.remote_root, domain, deadline)
            .await?;
        match output {
            PathOutput::Local(path) => Ok(vec![path]),
            _ => Err(RefreshError::new("download_root_unresolved", false)),
        }
    }

    pub(crate) async fn inspect_path_output(
        &self,
        provider_id: &str,
        revision: i64,
        domain: MediaDomain,
    ) -> std::result::Result<PathOutputFacts, AutomationError> {
        use qbittorrent::ClientStatusSnapshot;
        let (provider, status, deadline) = self
            .inspect_client_status_snapshot(provider_id, revision, domain)
            .await?;
        let (locality, output) = match status {
            ClientStatusSnapshot::OutputMissing(status) => (status.locality, PathOutput::Missing),
            ClientStatusSnapshot::OutputInvalid(status) => {
                (status.locality, PathOutput::Invalid(None))
            }
            ClientStatusSnapshot::Status(status) => (
                status.locality,
                self.resolve_download_root(&provider, status.remote_root, domain, deadline)
                    .await?,
            ),
        };
        Ok(PathOutputFacts { locality, output })
    }

    async fn resolve_download_root(
        &self,
        provider: &Provider,
        remote_root: String,
        domain: MediaDomain,
        deadline: tokio::time::Instant,
    ) -> std::result::Result<PathOutput, AutomationError> {
        if provider.settings.is_blackhole() {
            return Ok(PathOutput::Local(remote_root));
        }
        let endpoint = url::Url::parse(provider.settings.endpoint())
            .map_err(|_| RefreshError::new("provider_unavailable", false))?;
        let host = crate::remote_paths::host(
            endpoint
                .host_str()
                .ok_or_else(|| RefreshError::new("provider_unavailable", false))?,
        )
        .map_err(|_| RefreshError::new("provider_unavailable", false))?;
        let work = async {
            // No DB connection or transaction spans the remote status request above.
            let connection = self
                .0
                .db
                .connect()
                .await
                .map_err(|_| RefreshError::new("storage_error", true))?;
            let resolution = crate::remote_paths::resolve(
                &connection,
                domain,
                crate::remote_paths::ResolveInput {
                    host,
                    path: remote_root,
                    direction: crate::remote_paths::Direction::RemoteToLocal,
                },
            )
            .await
            .map_err(|_| RefreshError::new("download_root_mapping_failed", false))?;
            let output = local_download_root(&resolution.output).map_or_else(
                || PathOutput::Invalid(Some(resolution.output)),
                PathOutput::Local,
            );
            current_revision(&self.0.db, provider)
                .await
                .map_err(refresh_error)?;
            Ok::<_, AutomationError>(output)
        };
        tokio::time::timeout_at(deadline, work)
            .await
            .map_err(|_| RefreshError::new("refresh_timeout", true))?
    }

    async fn inspect_client_status_snapshot(
        &self,
        provider_id: &str,
        revision: i64,
        domain: MediaDomain,
    ) -> std::result::Result<
        (
            Provider,
            qbittorrent::ClientStatusSnapshot,
            tokio::time::Instant,
        ),
        AutomationError,
    > {
        let context = &self.0;
        let (provider, credentials) = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            network_snapshot(context, provider_id),
        )
        .await
        .map_err(|_| RefreshError::new("refresh_timeout", true))?
        .map_err(refresh_error)?;
        if provider.revision != revision {
            return Err(RefreshError::new("provider_changed", false));
        }
        if !provider.enabled || !provider.settings.is_download_client() {
            return Err(RefreshError::new("provider_unavailable", false));
        }
        let key = (
            provider.id,
            revision,
            match domain {
                MediaDomain::Tv => "tv",
                MediaDomain::Movies => "movies",
            },
        );
        if let Some(cache) = &self.1
            && let Some(status) = cache
                .lock()
                .map_err(|_| RefreshError::new("status_unavailable", false))?
                .get(&key)
                .cloned()
        {
            // Mapping resolution still gets a fresh bounded database deadline.
            return Ok((
                provider,
                status?,
                tokio::time::Instant::now() + std::time::Duration::from_secs(5),
            ));
        }
        let transport = context
            .transport
            .as_ref()
            .as_ref()
            .map_err(|e| refresh_error(http_error(*e).0))?;
        let operation = transport
            .operation(provider.id)
            .map_err(|e| refresh_error(http_error(e).0))?
            .with_timeout(provider.http_timeout());
        let work = async {
            let status = match &provider.settings {
                settings if settings.is_blackhole() => blackhole::status(settings, domain).await,
                ProviderSettings::NzbVortex { .. } => {
                    nzbvortex::client_status_snapshot(
                        &operation,
                        &provider.settings,
                        credentials.as_ref(),
                        domain,
                    )
                    .await
                }
                ProviderSettings::UsenetDownloadStation { .. } => {
                    usenet_downloadstation::client_status_snapshot(
                        &operation,
                        &provider.settings,
                        credentials.as_ref(),
                        domain,
                    )
                    .await
                }
                ProviderSettings::Sabnzbd { .. } => {
                    sabnzbd::client_status_snapshot(
                        &operation,
                        &provider.settings,
                        credentials.as_ref(),
                        domain,
                    )
                    .await
                }
                ProviderSettings::Nzbget { .. } => {
                    nzbget::client_status_snapshot(
                        &operation,
                        &provider.settings,
                        credentials.as_ref(),
                        domain,
                    )
                    .await
                }
                settings if settings.is_label_torrent() => {
                    label_client::client_status_snapshot(
                        &operation,
                        &provider.settings,
                        credentials.as_ref(),
                        domain,
                    )
                    .await
                }
                ProviderSettings::Transmission { .. } | ProviderSettings::Vuze { .. } => {
                    transmission::client_status_snapshot(
                        &operation,
                        &provider.settings,
                        credentials.as_ref(),
                        domain,
                    )
                    .await
                }
                _ => {
                    qbittorrent::client_status_snapshot(
                        &operation,
                        &provider.settings,
                        credentials.as_ref(),
                        domain,
                    )
                    .await
                }
            }
            .map_err(|e| refresh_error(qbit_error(e).0))?;
            current_revision(&context.db, &provider)
                .await
                .map_err(refresh_error)?;
            operation
                .ensure_active()
                .map_err(|e| refresh_error(http_error(e).0))?;
            Ok::<_, AutomationError>(status)
        };
        let deadline = operation.deadline();
        let status = tokio::time::timeout_at(deadline, work)
            .await
            .map_err(|_| RefreshError::new("refresh_timeout", true))
            .and_then(|result| result);
        if let Some(cache) = &self.1 {
            let mut cache = cache
                .lock()
                .map_err(|_| RefreshError::new("status_unavailable", false))?;
            // Two scopes, each limited to 256 clients. Churn cannot grow the cache.
            if cache.len() < 512 {
                cache.insert(key, status.clone());
            }
        }
        Ok((provider, status?, deadline))
    }
    pub(crate) async fn inspect_download(
        &self,
        provider_id: &str,
        revision: i64,
        target: &crate::db::MediaTarget,
        remote_id: &str,
    ) -> std::result::Result<OwnedDownloadDetails, AutomationError> {
        let context = &self.0;
        let (provider, credentials) = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            network_snapshot(context, provider_id),
        )
        .await
        .map_err(|_| RefreshError::new("refresh_timeout", true))?
        .map_err(refresh_error)?;
        if provider.revision != revision {
            return Err(RefreshError::new("provider_changed", false));
        }
        if !provider.enabled || !provider.settings.is_download_client() {
            return Err(RefreshError::new("provider_unavailable", false));
        }
        let host = if provider.settings.is_blackhole() {
            "localhost".to_string()
        } else {
            let endpoint = url::Url::parse(provider.settings.endpoint())
                .map_err(|_| RefreshError::new("provider_unavailable", false))?;
            let host = crate::remote_paths::host(
                endpoint
                    .host_str()
                    .ok_or(RefreshError::new("provider_unavailable", false))?,
            )
            .map_err(|_| RefreshError::new("provider_unavailable", false))?;
            host
        };
        let transport = context
            .transport
            .as_ref()
            .as_ref()
            .map_err(|e| refresh_error(http_error(*e).0))?;
        let operation = transport
            .operation(provider.id)
            .map_err(|e| refresh_error(http_error(e).0))?
            .with_timeout(provider.http_timeout());
        let work = async {
            let result = match &provider.settings {
                settings if settings.is_blackhole() => {
                    blackhole::details(provider.id, settings, target, remote_id)
                        .await
                        .map_err(|e| refresh_error(qbit_error(e).0))
                }
                ProviderSettings::NzbVortex { .. } => {
                    match nzbvortex::job(
                        &operation,
                        &provider.settings,
                        credentials.as_ref(),
                        target,
                        remote_id,
                    )
                    .await
                    {
                        Ok(job) => self.usenet_details(job, &host, target).await,
                        Err(e) => Err(refresh_error(qbit_error(e).0)),
                    }
                }
                ProviderSettings::UsenetDownloadStation { .. } => {
                    match usenet_downloadstation::job(
                        &operation,
                        &provider.settings,
                        credentials.as_ref(),
                        target,
                        remote_id,
                    )
                    .await
                    {
                        Ok(job) => self.usenet_details(job, &host, target).await,
                        Err(e) => Err(refresh_error(qbit_error(e).0)),
                    }
                }
                ProviderSettings::Sabnzbd { .. } => {
                    match sabnzbd::job(
                        &operation,
                        &provider.settings,
                        credentials.as_ref(),
                        target,
                        remote_id,
                    )
                    .await
                    {
                        Ok(job) => self.usenet_details(job, &host, target).await,
                        Err(e) => Err(refresh_error(qbit_error(e).0)),
                    }
                }
                ProviderSettings::Nzbget { .. } => {
                    match nzbget::job(
                        &operation,
                        &provider.settings,
                        credentials.as_ref(),
                        target,
                        remote_id,
                    )
                    .await
                    {
                        Ok(job) => self.usenet_details(job, &host, target).await,
                        Err(e) => Err(refresh_error(qbit_error(e).0)),
                    }
                }
                settings if settings.is_label_torrent() => label_client::details(
                    &operation,
                    &provider.settings,
                    credentials.as_ref(),
                    target,
                    remote_id,
                )
                .await
                .map(download::DownloadDetails::from)
                .map_err(|e| refresh_error(qbit_error(e).0)),
                ProviderSettings::Transmission { .. } | ProviderSettings::Vuze { .. } => {
                    transmission::details(
                        &operation,
                        &provider.settings,
                        credentials.as_ref(),
                        target,
                        remote_id,
                    )
                    .await
                    .map(download::DownloadDetails::from)
                    .map_err(|e| refresh_error(qbit_error(e).0))
                }
                _ => qbittorrent::details(
                    &operation,
                    &provider.settings,
                    credentials.as_ref(),
                    target,
                    remote_id,
                )
                .await
                .map(download::DownloadDetails::from)
                .map_err(|e| refresh_error(qbit_error(e).0)),
            };
            current_revision(&context.db, &provider)
                .await
                .map_err(refresh_error)?;
            operation
                .ensure_active()
                .map_err(|e| refresh_error(http_error(e).0))?;
            Ok(OwnedDownloadDetails {
                local_watch: provider.settings.is_blackhole(),
                details: result?,
                host,
            })
        };
        tokio::time::timeout_at(operation.deadline(), work)
            .await
            .map_err(|_| RefreshError::new("refresh_timeout", true))?
    }
    pub(crate) fn credential_key(&self) -> Option<Arc<CredentialKey>> {
        self.0.key.clone()
    }

    pub(crate) fn notification_store(&self) -> crate::notifications::store::Store {
        crate::notifications::store::Store {
            db: self.0.db.clone(),
            key: self.credential_key(),
        }
    }

    pub(crate) fn matches_database(&self, db: &Database) -> bool {
        std::ptr::eq(self.0.db.as_ref(), db)
    }

    pub(crate) fn seal_release(
        &self,
        context: &str,
        plain: &[u8],
    ) -> std::result::Result<Vec<u8>, AutomationError> {
        self.0
            .key
            .as_ref()
            .ok_or_else(|| RefreshError::new("key_unavailable", false))?
            .seal_release(context, plain)
            .map_err(|code| RefreshError::new(code, false))
    }
    pub(crate) fn open_release(
        &self,
        context: &str,
        envelope: &[u8],
    ) -> std::result::Result<Vec<u8>, AutomationError> {
        self.0
            .key
            .as_ref()
            .ok_or_else(|| RefreshError::new("key_unavailable", false))?
            .open_release(context, envelope)
            .map_err(|code| RefreshError::new(code, false))
    }
    async fn run_until_deadline<T, F: std::future::Future<Output = T>>(
        deadline: tokio::time::Instant,
        work: F,
    ) -> Option<T> {
        tokio::pin!(work);
        let sleep = tokio::time::sleep_until(deadline);
        tokio::pin!(sleep);
        let mut heartbeat = tokio::time::interval(std::time::Duration::from_secs(20));
        heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        heartbeat.tick().await;
        loop {
            tokio::select! {
                biased;
                _ = &mut sleep => return None,
                value = &mut work => return Some(value),
                _ = heartbeat.tick() => {
                    let _ = crate::import::WORKER_HASH.try_with(|w| w.send_replace(()));
                },
            }
        }
    }
    // Resolve private locators on the indexer's own lane. Only metainfo or a validated magnet crosses into
    // client preparation; neither the feed query nor its secret headers are client options.
    async fn prepare_indexer_source(
        &self,
        transport: &http::HttpClient,
        owner: download::LocatorOwner,
        target: &crate::db::MediaTarget,
        release: &mut download::ReleaseSource,
    ) -> std::result::Result<(), PreparationError> {
        let locator = match release {
            download::ReleaseSource::Usenet { url, .. } => url,
            download::ReleaseSource::Torrent {
                source: qbittorrent::AddSource::Url(url),
                ..
            } => url,
            _ => return Ok(()),
        };
        let lookup = |error| {
            let mut failure = PreparationError::lookup(error);
            // A failed indexer lookup cannot authorize a second client attempt.
            failure.client_changed = false;
            failure
        };
        let context = &self.0;
        let (indexer, credentials) = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            network_snapshot(context, &owner.id.to_string()),
        )
        .await
        .map_err(|_| PreparationError::release(RefreshError::new("refresh_timeout", true)))?
        .map_err(lookup)?;
        let media = qbittorrent::target_domain(target).map_err(preparation_error)?;
        if indexer.revision != owner.revision
            || !indexer_operation_enabled(&indexer, media, owner.operation)
        {
            return Err(lookup(conflict()));
        }
        let invalid = || preparation_error(qbittorrent::QbitError::InvalidRequest);
        let url = url::Url::parse(locator).map_err(|_| invalid())?;
        let endpoint = url::Url::parse(indexer.settings.endpoint()).map_err(|_| invalid())?;
        http::restrict_locator(&endpoint, &url).map_err(|_| invalid())?;
        // NZB clients retain the validated URL for identity and fetch it at submission.
        let download::ReleaseSource::Torrent { source, .. } = release else {
            return Ok(());
        };
        let headers = match (&indexer.settings, credentials) {
            (
                ProviderSettings::Torrentrss { .. } | ProviderSettings::Iptorrents { .. },
                Some(Credentials::Feed { cookie, .. }),
            ) => cookie.into_iter().map(|v| ("cookie".into(), v)).collect(),
            (
                ProviderSettings::Passthepopcorn { .. },
                Some(Credentials::UsernamePassword { username, password }),
            ) => vec![("apiuser".into(), username), ("apikey".into(), password)],
            (ProviderSettings::Passthepopcorn { .. }, _) => return Err(lookup(locked())),
            _ => Vec::new(),
        };
        let indexer_timeout = indexer.http_timeout();
        let mut operation = transport
            .indexer_operation(indexer.id)
            .map_err(|e| preparation_error(e.into()))?
            .with_timeout(indexer_timeout);
        operation.guard_revision(&context.db, &indexer, None);
        let admitted_backoff = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            indexer_backoff::admit_observed(&context.db, &indexer, media),
        )
        .await
        .map_err(|_| PreparationError::release(RefreshError::new("refresh_timeout", true)))?
        .map_err(lookup)?;
        let outcome =
            Self::run_until_deadline(operation.deadline(), operation.get_torrent(&url, &headers))
                .await;
        match outcome {
            Some(Ok(resolved)) => {
                tokio::time::timeout(
                    std::time::Duration::from_secs(5),
                    indexer_backoff::record(
                        &context.db,
                        &indexer,
                        media,
                        Some(indexer_backoff::Observation::SuccessIfUnchanged(
                            admitted_backoff,
                        )),
                    ),
                )
                .await
                .map_err(|_| PreparationError::release(RefreshError::new("refresh_timeout", true)))?
                .map_err(lookup)?;
                *source = resolved;
                Ok(())
            }
            Some(Err(error)) => {
                let observation = indexer_backoff::observation(&Err::<(), _>(error.into()));
                tokio::time::timeout(
                    std::time::Duration::from_secs(5),
                    indexer_backoff::record(&context.db, &indexer, media, observation),
                )
                .await
                .map_err(|_| PreparationError::release(RefreshError::new("refresh_timeout", true)))?
                .map_err(lookup)?;
                Err(preparation_error(error.into()))
            }
            None => {
                let observation =
                    indexer_backoff::observation(&Err::<(), _>(http::HttpError::Timeout.into()));
                let _ = tokio::time::timeout(
                    std::time::Duration::from_secs(5),
                    indexer_backoff::record(&context.db, &indexer, media, observation),
                )
                .await;
                Err(PreparationError::release(RefreshError::new(
                    "refresh_timeout",
                    true,
                )))
            }
        }
    }

    pub(crate) async fn prepare_download(
        &self,
        provider_id: &str,
        revision: i64,
        target: crate::db::MediaTarget,
        mut source: download::ReleaseSource,
        limits: SeedLimits,
        owner: Option<download::LocatorOwner>,
        recent: bool,
    ) -> std::result::Result<download::PreparedSubmission, PreparationError> {
        let context = &self.0;
        let (provider, _credentials) = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            network_snapshot(context, provider_id),
        )
        .await
        .map_err(|_| PreparationError::release(RefreshError::new("refresh_timeout", true)))?
        .map_err(PreparationError::lookup)?;
        if provider.revision != revision {
            return Err(PreparationError::configuration(RefreshError::new(
                "provider_changed",
                false,
            )));
        }
        if !provider.enabled || !provider.settings.is_download_client() {
            return Err(PreparationError::configuration(RefreshError::new(
                "provider_unavailable",
                false,
            )));
        }
        // Selection is protocol-aware; a mismatch here is a visible terminal rejection, stored
        // with the closed candidate vocabulary's `unsupported_target` code.
        if source.protocol() != provider.settings.protocol() {
            return Err(PreparationError::release(RefreshError::new(
                "unsupported_target",
                false,
            )));
        }
        if let download::ReleaseSource::Torrent { options, .. } = &mut source {
            limits.apply(&provider.settings, options);
        }
        if let ProviderSettings::Qbittorrent {
            tv: Some(scope), ..
        } = &provider.settings
            && scope.add_tags
            && let crate::db::MediaTarget::Episode(id) = &target
            && let download::ReleaseSource::Torrent { options, .. } = &mut source
        {
            options.tags = client_options::series_tags(&context.db, *id)
                .await
                .map_err(PreparationError::lookup)?;
        }
        if let ProviderSettings::Flood { .. } = &provider.settings
            && let Ok(domain) = qbittorrent::target_domain(&target)
            && let Some(scope) = provider.settings.label_scope(domain)
            && !scope.additional_tags.is_empty()
            && let download::ReleaseSource::Torrent { options, .. } = &mut source
        {
            let resolved = client_options::flood_additional_tags(
                &context.db,
                &target,
                &scope.additional_tags,
                options.flood_metadata.as_ref(),
            )
            .await
            .map_err(PreparationError::lookup)?;
            for tag in resolved {
                if !options.tags.iter().any(|t| t.eq_ignore_ascii_case(&tag)) {
                    options.tags.push(tag);
                }
            }
        }
        let transport = context
            .transport
            .as_ref()
            .as_ref()
            .map_err(|e| PreparationError::release(refresh_error(http_error(*e).0)))?;
        let unconfigured = owner.is_none();
        // Run indexer-owned torrent resolution under the indexer's own HTTP timeout budget before
        // starting the download client's operation deadline.
        if let Some(owner) = owner {
            self.prepare_indexer_source(transport, owner, &target, &mut source)
                .await?;
        }
        let client_timeout = provider.http_timeout();
        let mut operation = transport
            .operation(provider.id)
            .map_err(|e| PreparationError::release(refresh_error(http_error(e).0)))?
            .with_timeout(client_timeout);
        if unconfigured {
            operation = operation.with_push_host_policy(context.push_host_policy.as_ref().clone());
        }
        let work = async {
            let prepared = match source {
                source if provider.settings.is_blackhole() => blackhole::prepare_source(
                    provider.id,
                    &operation,
                    &provider.settings,
                    target,
                    source,
                )
                .await
                .map(download::PreparedSubmission::Blackhole),
                download::ReleaseSource::Torrent {
                    source, options, ..
                } if provider.settings.is_label_torrent() => label_client::prepare(
                    &operation,
                    &provider.settings,
                    target,
                    source,
                    recent,
                    options,
                )
                .await
                .map(download::PreparedSubmission::Label),
                download::ReleaseSource::Torrent {
                    source, options, ..
                } if matches!(
                    provider.settings,
                    ProviderSettings::Transmission { .. } | ProviderSettings::Vuze { .. }
                ) =>
                {
                    transmission::prepare(
                        &operation,
                        &provider.settings,
                        target,
                        source,
                        recent,
                        options,
                    )
                    .await
                    .map(download::PreparedSubmission::Transmission)
                }
                download::ReleaseSource::Torrent {
                    source, options, ..
                } => qbittorrent::prepare(
                    &operation,
                    &provider.settings,
                    target,
                    source,
                    recent,
                    options,
                )
                .await
                .map(download::PreparedSubmission::Torrent),
                download::ReleaseSource::Usenet { url, title }
                    if matches!(provider.settings, ProviderSettings::Nzbget { .. }) =>
                {
                    nzbget::prepare(provider.id, &provider.settings, target, url, &title, recent)
                        .map(download::PreparedSubmission::Nzbget)
                }
                download::ReleaseSource::Usenet { url, title } => {
                    sabnzbd::prepare(provider.id, &provider.settings, target, url, &title, recent)
                        .map(download::PreparedSubmission::Usenet)
                }
            }
            .map_err(preparation_error)?;
            if let Err(error) = current_revision(&context.db, &provider).await {
                let mut failure = PreparationError::lookup(error);
                failure.identity = Some(prepared.into_identity());
                return Err(failure);
            }
            if let Err(error) = operation.ensure_active() {
                return Err(PreparationError {
                    error: refresh_error(http_error(error).0),
                    identity: Some(prepared.into_identity()),
                    client_changed: false,
                    local_storage_failure: false,
                });
            }
            Ok(prepared)
        };
        Self::run_until_deadline(operation.deadline(), work)
            .await
            .ok_or_else(|| PreparationError::release(RefreshError::new("refresh_timeout", true)))?
    }
    pub(crate) async fn submit_download(
        &self,
        provider_id: &str,
        revision: i64,
        indexer: (Uuid, i64),
        receipt: Uuid,
        prepared: download::PreparedSubmission,
    ) -> std::result::Result<qbittorrent::AddOutcome, AutomationError> {
        fn before_add(mut error: AutomationError) -> AutomationError {
            error.definitely_not_submitted = true;
            if matches!(error.code, "provider_changed" | "provider_unavailable") {
                error.client_retry_eligible = true;
                error.client_retry_kind = ClientRetryKind::Unavailable;
            }
            error
        }
        let context = &self.0;
        let (provider, credentials) = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            network_snapshot(context, provider_id),
        )
        .await
        .map_err(|_| before_add(RefreshError::new("refresh_timeout", true)))?
        .map_err(|e| before_add(automation_lookup_error(e)))?;
        if provider.revision != revision {
            return Err(before_add(RefreshError::new("provider_changed", false)));
        }
        if !provider.enabled || !provider.settings.is_download_client() {
            return Err(before_add(RefreshError::new("provider_unavailable", false)));
        }
        let transport = context
            .transport
            .as_ref()
            .as_ref()
            .map_err(|e| before_add(refresh_error(http_error(*e).0)))?;
        let mut operation = transport
            .operation(provider.id)
            .map_err(|e| before_add(refresh_error(http_error(e).0)))?
            .with_timeout(provider.http_timeout());
        operation.guard_revision(
            &context.db,
            &provider,
            (!indexer.0.is_nil()).then_some(indexer),
        );
        operation.journal_add(receipt);
        let work = async {
            let result = match (&provider.settings, prepared) {
                (settings, download::PreparedSubmission::Blackhole(prepared))
                    if settings.is_blackhole() =>
                {
                    blackhole::submit(provider.id, settings, prepared).await
                }
                (
                    ProviderSettings::Qbittorrent { .. },
                    download::PreparedSubmission::Torrent(prepared),
                ) => {
                    qbittorrent::submit_classified(
                        &operation,
                        &provider.settings,
                        credentials.as_ref(),
                        prepared,
                    )
                    .await
                }
                (
                    ProviderSettings::Sabnzbd { .. }
                    | ProviderSettings::UsenetDownloadStation { .. }
                    | ProviderSettings::NzbVortex { .. },
                    download::PreparedSubmission::Usenet(prepared),
                ) => {
                    sabnzbd::submit_classified(
                        &operation,
                        &provider.settings,
                        credentials.as_ref(),
                        prepared,
                    )
                    .await
                }
                (
                    ProviderSettings::Nzbget { .. },
                    download::PreparedSubmission::Nzbget(prepared),
                ) => {
                    nzbget::submit_classified(
                        &operation,
                        &provider.settings,
                        credentials.as_ref(),
                        prepared,
                    )
                    .await
                }
                (settings, download::PreparedSubmission::Label(prepared))
                    if settings.is_label_torrent() =>
                {
                    label_client::submit_classified(
                        &operation,
                        &provider.settings,
                        credentials.as_ref(),
                        prepared,
                    )
                    .await
                }
                (
                    ProviderSettings::Transmission { .. } | ProviderSettings::Vuze { .. },
                    download::PreparedSubmission::Transmission(prepared),
                ) => {
                    transmission::submit_classified(
                        &operation,
                        &provider.settings,
                        credentials.as_ref(),
                        prepared,
                    )
                    .await
                }
                _ => Err(qbittorrent::SubmissionError {
                    error: qbittorrent::QbitError::ScopeConflict,
                    definitely_not_submitted: true,
                    client_retry_kind: ClientRetryKind::Other,
                    client_retry_eligible: false,
                }),
            }
            .map_err(|e| {
                let attributable = matches!(
                    communication_error(e.error),
                    CommunicationProbeError::RemoteFailure
                );
                let mut mapped = refresh_error(qbit_error(e.error).0);
                mapped.definitely_not_submitted = e.definitely_not_submitted;
                mapped.client_retry_kind = e.client_retry_kind;
                mapped.client_retry_eligible = e.client_retry_eligible;
                mapped.client_failure = attributable;
                mapped
            });
            if let Some(reason) = operation.refused_before_add() {
                // A stale credential must not unlock fallback. A failed DB read
                // instead parks the same attempt with its original identity.
                let storage = matches!(reason, Error::Plain(_, "provider_database_error", _));
                let mut failure = RefreshError::new(
                    if storage {
                        "provider_database_error"
                    } else {
                        "provider_changed"
                    },
                    storage,
                );
                failure.definitely_not_submitted = true;
                return Err(failure);
            }
            let safe = result.as_ref().is_err_and(|e| e.definitely_not_submitted);
            let preserve_phase = |mut error: AutomationError| {
                error.definitely_not_submitted = safe;
                if safe { before_add(error) } else { error }
            };
            current_revision(&context.db, &provider)
                .await
                .map_err(|e| preserve_phase(automation_lookup_error(e)))?;
            operation
                .ensure_active()
                .map_err(|e| preserve_phase(refresh_error(http_error(e).0)))?;
            result
        };
        let outcome = Self::run_until_deadline(operation.deadline(), work)
            .await
            .ok_or_else(|| RefreshError::new("refresh_timeout", true))?;
        match &outcome {
            Ok(_) => tracing::info!(
                target: "hrrdarr::providers::download",
                method = "submit_download",
                provider_id = %provider.id,
                receipt = %receipt,
                "download submitted to client"
            ),
            Err(err) => tracing::warn!(
                target: "hrrdarr::providers::download",
                method = "submit_download",
                provider_id = %provider.id,
                receipt = %receipt,
                error_code = err.code,
                retryable = err.retryable,
                "download submission failed"
            ),
        }
        outcome
    }
    pub(crate) async fn reconcile_download(
        &self,
        provider_id: &str,
        revision: i64,
        identity: &qbittorrent::SubmissionIdentity,
    ) -> std::result::Result<qbittorrent::Reconciliation, AutomationError> {
        let context = &self.0;
        let (provider, credentials) = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            network_snapshot(context, provider_id),
        )
        .await
        .map_err(|_| RefreshError::new("refresh_timeout", true))?
        .map_err(refresh_error)?;
        if provider.revision != revision {
            return Err(RefreshError::new("provider_changed", false));
        }
        if !provider.enabled || !provider.settings.is_download_client() {
            return Err(RefreshError::new("provider_unavailable", false));
        }
        let transport = context
            .transport
            .as_ref()
            .as_ref()
            .map_err(|e| refresh_error(http_error(*e).0))?;
        let operation = transport
            .operation(provider.id)
            .map_err(|e| refresh_error(http_error(e).0))?
            .with_timeout(provider.http_timeout());
        let work = async {
            let result = match &provider.settings {
                settings if settings.is_blackhole() => {
                    blackhole::reconcile(provider.id, settings, identity).await
                }

                ProviderSettings::NzbVortex { .. } => {
                    nzbvortex::reconcile(
                        &operation,
                        &provider.settings,
                        credentials.as_ref(),
                        identity,
                    )
                    .await
                }
                ProviderSettings::UsenetDownloadStation { .. } => {
                    usenet_downloadstation::reconcile(
                        &operation,
                        &provider.settings,
                        credentials.as_ref(),
                        identity,
                    )
                    .await
                }
                ProviderSettings::Sabnzbd { .. } => {
                    sabnzbd::reconcile(
                        &operation,
                        &provider.settings,
                        credentials.as_ref(),
                        identity,
                    )
                    .await
                }
                ProviderSettings::Nzbget { .. } => {
                    nzbget::reconcile(
                        &operation,
                        &provider.settings,
                        credentials.as_ref(),
                        identity,
                    )
                    .await
                }
                settings if settings.is_label_torrent() => {
                    label_client::reconcile(
                        &operation,
                        &provider.settings,
                        credentials.as_ref(),
                        identity,
                    )
                    .await
                }
                ProviderSettings::Transmission { .. } | ProviderSettings::Vuze { .. } => {
                    transmission::reconcile(
                        &operation,
                        &provider.settings,
                        credentials.as_ref(),
                        identity,
                    )
                    .await
                }
                _ => {
                    qbittorrent::reconcile(
                        &operation,
                        &provider.settings,
                        credentials.as_ref(),
                        identity,
                    )
                    .await
                }
            }
            .map_err(|e| refresh_error(qbit_error(e).0));
            current_revision(&context.db, &provider)
                .await
                .map_err(refresh_error)?;
            operation
                .ensure_active()
                .map_err(|e| refresh_error(http_error(e).0))?;
            result
        };
        tokio::time::timeout_at(operation.deadline(), work)
            .await
            .map_err(|_| RefreshError::new("refresh_timeout", true))?
    }
    /// Raw release facts are internal; callers must project/redact before exposing them.
    pub(crate) async fn raw_search(
        &self,
        provider_id: &str,
        revision: i64,
        operation: IndexerOperation,
        request: &indexer::IndexerSearch,
    ) -> std::result::Result<indexer::RawIndexerPage, AutomationError> {
        let issued = std::sync::atomic::AtomicBool::new(false);
        self.raw_search_observed(provider_id, revision, operation, request, &issued)
            .await
    }
    /// `raw_search` that also reports dispatch: `issued` becomes true only after provider
    /// revision, operation policy, transport and indexer backoff admission all passed, right
    /// before the indexer request is sent. It stays true whatever the outcome (success, caught
    /// indexer/network failure or the operation deadline), so callers can tell an actual
    /// eligible indexer query from a pre-dispatch refusal. It never resets to false.
    pub(crate) async fn raw_search_observed(
        &self,
        provider_id: &str,
        revision: i64,
        operation: IndexerOperation,
        request: &indexer::IndexerSearch,
        issued: &std::sync::atomic::AtomicBool,
    ) -> std::result::Result<indexer::RawIndexerPage, AutomationError> {
        let context = &self.0;
        let (provider, credentials) = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            network_snapshot(context, provider_id),
        )
        .await
        .map_err(|_| RefreshError::new("refresh_timeout", true))?
        .map_err(refresh_error)?;
        if provider.revision != revision {
            return Err(RefreshError::new("provider_changed", false));
        }
        if !request_policy(&provider, operation, request) {
            return Err(RefreshError::new("provider_unavailable", false));
        }
        let transport = context
            .transport
            .as_ref()
            .as_ref()
            .map_err(|e| refresh_error(http_error(*e).0))?;
        let mut operation = transport
            .indexer_operation(provider.id)
            .map_err(|e| refresh_error(http_error(e).0))?
            .with_timeout(provider.http_timeout());
        operation.guard_revision(&context.db, &provider, None);
        operation.observe_dispatch(issued);
        let work = async {
            indexer_backoff::admit(&context.db, &provider, indexer_backoff::domain(request))
                .await
                .map_err(refresh_error)?;
            let result = indexer::raw_search(
                &operation,
                &provider.settings,
                &IndexerAccess::from_credentials(&credentials),
                request,
            )
            .await;
            current_revision(&context.db, &provider)
                .await
                .map_err(refresh_error)?;
            operation
                .ensure_active()
                .map_err(|e| refresh_error(http_error(e).0))?;
            indexer_backoff::record(
                &context.db,
                &provider,
                indexer_backoff::domain(request),
                indexer_backoff::observation(&result),
            )
            .await
            .map_err(refresh_error)?;
            result.map_err(|e| refresh_error(indexer_error(e, &operation).0))
        };
        let outcome = Self::run_until_deadline(operation.deadline(), work)
            .await
            .ok_or_else(|| RefreshError::new("refresh_timeout", true))?;
        let scope = match indexer_backoff::domain(request) {
            MediaDomain::Tv => "tv",
            MediaDomain::Movies => "movies",
        };
        match &outcome {
            Ok(page) => tracing::debug!(
                target: "hrrdarr::providers::indexer",
                scope,
                method = "raw_search",
                provider_id = %provider.id,
                items = page.items.len() as u64,
                warnings = page.warnings.len() as u64,
                "indexer query completed"
            ),
            Err(err) => tracing::warn!(
                target: "hrrdarr::providers::indexer",
                scope,
                method = "raw_search",
                provider_id = %provider.id,
                error_code = err.code,
                retryable = err.retryable,
                "indexer query failed"
            ),
        }
        outcome
    }

    /// A bounded observation, not proof of remote absence: client pagination is not atomic.
    pub(crate) async fn refresh(
        &self,
        id: Uuid,
        revision: i64,
        domain: MediaDomain,
    ) -> std::result::Result<Listing, RefreshError> {
        let context = &self.0;
        let (provider, credentials) = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            network_snapshot(context, &id.to_string()),
        )
        .await
        .map_err(|_| RefreshError::new("refresh_timeout", true))?
        .map_err(refresh_error)?;
        if provider.revision != revision {
            return Err(RefreshError::new("provider_changed", false));
        }
        if !provider.enabled || !provider.settings.client_scoped(domain) {
            return Err(RefreshError::new("provider_unavailable", false));
        }
        let transport = context
            .transport
            .as_ref()
            .as_ref()
            .map_err(|e| refresh_error(http_error(*e).0))?;
        let operation = transport
            .operation(id)
            .map_err(|e| refresh_error(http_error(e).0))?
            .with_timeout(provider.http_timeout());
        let work = async {
            let result = refresh_items(
                provider.id,
                &operation,
                &provider.settings,
                credentials.as_ref(),
                domain,
            )
            .await
            .map_err(|error| {
                let client_failure =
                    communication_error(error) == CommunicationProbeError::RemoteFailure;
                let mut mapped = refresh_error(qbit_error(error).0);
                mapped.client_failure = client_failure;
                mapped
            });
            // Changed configuration invalidates failed observations too.
            current_revision(&context.db, &provider)
                .await
                .map_err(refresh_error)?;
            operation
                .ensure_active()
                .map_err(|e| refresh_error(http_error(e).0))?;
            result
        };
        let outcome = Self::run_until_deadline(operation.deadline(), work)
            .await
            .ok_or_else(|| RefreshError::new("refresh_timeout", true))?;
        let scope = match domain {
            MediaDomain::Tv => "tv",
            MediaDomain::Movies => "movies",
        };
        match &outcome {
            Ok(listing) => tracing::debug!(
                target: "hrrdarr::providers::download",
                scope,
                method = "refresh",
                provider_id = %id,
                items = listing.items.len() as u64,
                complete = listing.complete,
                "download client refresh completed"
            ),
            Err(err) => tracing::warn!(
                target: "hrrdarr::providers::download",
                scope,
                method = "refresh",
                provider_id = %id,
                error_code = err.code,
                retryable = err.retryable,
                "download client refresh failed"
            ),
        }
        outcome
    }
}
// Match the durable command count and snapshot constraints in migration 0269.
pub(crate) const MAX_REFRESH_ITEMS: usize = 10_000;
pub(crate) const MAX_REFRESH_BYTES: usize = 8 * 1024 * 1024;

/// The jobs of one client that belong to a media type.
pub struct Listing {
    pub items: Vec<qbittorrent::DownloadItem>,
    /// Whether a job that is not listed is gone. A client that returns only its newest history
    /// entries cannot tell once that page is full.
    pub complete: bool,
}
/// Bounded scoped item observation for any configured download client.
async fn refresh_items(
    provider_id: Uuid,
    operation: &http::HttpOperation<'_>,
    settings: &ProviderSettings,
    credentials: Option<&Credentials>,
    domain: MediaDomain,
) -> std::result::Result<Listing, qbittorrent::QbitError> {
    let items = match settings {
        ProviderSettings::NzbVortex { .. } => {
            return nzbvortex::refresh_listing(operation, settings, credentials, domain).await;
        }
        ProviderSettings::UsenetDownloadStation { .. } => {
            usenet_downloadstation::refresh_pages(operation, settings, credentials, domain).await
        }
        ProviderSettings::Sabnzbd { .. } => {
            return sabnzbd::refresh_listing(operation, settings, credentials, domain).await;
        }
        ProviderSettings::Nzbget { .. } => {
            nzbget::refresh_pages(operation, settings, credentials, domain).await
        }
        settings if settings.is_blackhole() => {
            blackhole::refresh(provider_id, settings, domain).await
        }
        settings if settings.is_label_torrent() => {
            label_client::refresh_pages(operation, settings, credentials, domain).await
        }
        ProviderSettings::Transmission { .. } | ProviderSettings::Vuze { .. } => {
            transmission::refresh_pages(operation, settings, credentials, domain).await
        }
        _ => qbittorrent::refresh_pages(operation, settings, credentials, domain).await,
    }?;
    Ok(Listing {
        items,
        complete: true,
    })
}
impl RefreshClient {
    /// SABnzbd reports only a completed job's final folder. The files beneath it are listed from
    /// the mapped local path, or the same path when no mapping covers it and this host has it.
    /// Any other unmapped output is a visible blocker, never a guess.
    async fn usenet_details(
        &self,
        job: sabnzbd::UsenetJob,
        host: &str,
        target: &crate::db::MediaTarget,
    ) -> std::result::Result<download::DownloadDetails, AutomationError> {
        let Some(storage) = job.storage else {
            return Ok(download::DownloadDetails {
                item: job.item,
                save_path: String::new(),
                files: Vec::new(),
                own_folder: false,
            });
        };
        let domain = match target {
            crate::db::MediaTarget::Episode(_) => MediaDomain::Tv,
            crate::db::MediaTarget::Movie(_) => MediaDomain::Movies,
        };
        let connection = self
            .0
            .db
            .connect()
            .await
            .map_err(|_| RefreshError::new("storage_error", true))?;
        let resolution = crate::remote_paths::resolve(
            &connection,
            domain,
            crate::remote_paths::ResolveInput {
                host: host.to_owned(),
                path: storage.clone(),
                direction: crate::remote_paths::Direction::RemoteToLocal,
            },
        )
        .await
        .map_err(|_| RefreshError::new("path_mapping_missing", false))?;
        drop(connection);
        if resolution.mapping_id.is_none()
            && !crate::remote_paths::exists_unmapped(host, &resolution.output).await
        {
            return Err(RefreshError::new("path_mapping_missing", false));
        }
        let local = local_download_root(&resolution.output)
            .ok_or_else(|| RefreshError::new("path_mapping_missing", false))?;
        let listing = tokio::task::spawn_blocking(move || {
            download::list_local_output(std::path::Path::new(&local))
        })
        .await
        .map_err(|_| RefreshError::new("download_unavailable", true))?
        .map_err(|_| RefreshError::new("download_unavailable", true))?;
        let separator = if storage.contains('\\') && !storage.starts_with('/') {
            '\\'
        } else {
            '/'
        };
        let file = |index: usize, name: String, size_bytes: u64| qbittorrent::TorrentFile {
            index: index as u32,
            name,
            size_bytes,
            progress: 1.0,
            priority: 1,
        };
        let folder = matches!(listing, download::LocalListing::Directory(_));
        if job.single_file && folder {
            return Err(RefreshError::new("download_unavailable", false));
        }
        let own_folder = job.own_folder && folder;
        let (save_path, files) = match listing {
            download::LocalListing::Directory(entries) => (
                storage,
                entries
                    .into_iter()
                    .enumerate()
                    .map(|(i, (name, size))| file(i, name, size))
                    .collect(),
            ),
            download::LocalListing::File(size) => {
                let trimmed = storage.trim_end_matches(['/', '\\']);
                let (parent, name) = trimmed
                    .rsplit_once(separator)
                    .ok_or_else(|| RefreshError::new("download_unavailable", false))?;
                (parent.to_owned(), vec![file(0, name.to_owned(), size)])
            }
            download::LocalListing::Missing => {
                return Err(RefreshError::new("download_unavailable", true));
            }
        };
        Ok(download::DownloadDetails {
            item: job.item,
            save_path,
            files,
            own_folder,
        })
    }
}
fn id(value: String) -> Result<String> {
    Uuid::parse_str(&value)
        .map(|v| v.to_string())
        .map_err(|_| bad())
}
fn validate(input: &ProviderInput) -> Result<()> {
    if input.name.trim().is_empty()
        || input.name.len() > 128
        || input.name.chars().any(char::is_control)
    {
        return Err(invalid(
            "Name: use 1 to 128 bytes without control characters",
        ));
    }
    if !(1..=100).contains(&input.priority) {
        return Err(invalid("Priority: use a number from 1 to 100"));
    }
    if let Change::Value(seconds) = input.http_timeout_seconds
        && !(1..=http::MAX_HTTP_TIMEOUT_SECONDS).contains(&seconds)
    {
        return Err(invalid(
            "HTTP timeout: use a whole number of seconds from 1 to 300",
        ));
    }
    input.settings.validate()?;
    input.validate_transport_preferences()?;
    // Older versions accepted an ignored queue position. Keep those configurations
    // readable so they can be corrected, but refuse to save or test them anew.
    if !label_client::supports_priorities(&input.settings) {
        return Err(invalid(
            "Queue priority: this client cannot set one; choose Last",
        ));
    }
    if let Change::Value(c) = &input.credentials
        && !c.valid(input.settings.implementation())
    {
        return Err(invalid(
            "Credentials: incomplete, too long or not the kind this provider uses",
        ));
    }
    Ok(())
}
fn stored_bool(value: i64) -> Result<bool> {
    match value {
        0 => Ok(false),
        1 => Ok(true),
        _ => Err(corrupt()),
    }
}
async fn read(conn: &Connection, id: &str) -> Result<(Provider, Option<Vec<u8>>)> {
    read_configuration(conn, id, true).await
}

/// The client projection has no access to sealed bytes. Only the owning
/// native path may retrieve the encrypted payload for operational use.
pub(crate) async fn read_public(conn: &Connection, id: &str) -> Result<Provider> {
    Ok(read_configuration(conn, id, false).await?.0)
}

async fn read_configuration(
    conn: &Connection,
    id: &str,
    include_credentials: bool,
) -> Result<(Provider, Option<Vec<u8>>)> {
    let sql = if include_credentials {
        "SELECT p.implementation,p.name,p.enabled,p.priority,p.revision,p.endpoint,p.credentials,p.credentials IS NOT NULL,h.timeout_seconds FROM providers p LEFT JOIN provider_http_options h ON h.provider_id=p.id WHERE p.id=?"
    } else {
        "SELECT p.implementation,p.name,p.enabled,p.priority,p.revision,p.endpoint,NULL,p.credentials IS NOT NULL,h.timeout_seconds FROM providers p LEFT JOIN provider_http_options h ON h.provider_id=p.id WHERE p.id=?"
    };
    let row = conn
        .query(sql, [id])
        .await?
        .next()
        .await?
        .ok_or_else(missing)?;
    let implementation: String = row.get(0)?;
    let endpoint: String = row.get(5)?;
    let mut scopes=conn.query("SELECT s.media_type,s.categories,s.anime_categories,s.category,s.imported_category,s.recent_priority,s.older_priority,s.anime_standard_format_search,s.remove_year,s.initial_state,s.content_layout,s.sequential_order,s.first_last_first,s.add_tags,s.enable_rss,s.enable_automatic_search,s.enable_interactive_search,s.download_client_id,s.minimum_seeders,
        o.minimum_seeders,o.required_flags,coalesce(o.allow_zero_size,1),o.anime_categories,coalesce(o.anime_standard_format_search,0),o.codecs,o.mediums,
        x.imported_category,x.directory,x.completed_directory,x.seed_ratio_percent,x.utorrent_initial_state,coalesce(x.use_inactive_seeding_time,0),coalesce(x.upload_nzb,0),
        s.multi_languages,s.fail_downloads,s.reject_blocklisted_hashes,s.reject_blocked_extensions,x.station_directory,
        f.extra_tags,f.extra_imported_tags,f.additional_tags,
        coalesce(o.parse_seeders_in_description,0),o.size_element_name
        FROM provider_scopes s LEFT JOIN indexer_release_options o USING(provider_id,media_type)
        LEFT JOIN download_scope_options x USING(provider_id,media_type)
        LEFT JOIN flood_scope_tags f USING(provider_id,media_type) WHERE s.provider_id=?",[id]).await?;
    let mut tv_feed = None;
    let mut movie_feed = None;
    let tracker_kind = TrackerKind::from_name(&implementation);
    let mut tv_tracker = None;
    let mut movie_tracker = None;
    let mut tv_index = None;
    let mut movie_index = None;
    let mut tv_client = None;
    let mut movie_client = None;
    let mut tv_usenet = None;
    let mut movie_usenet = None;
    let mut tv_nzbget = None;
    let mut movie_nzbget = None;
    let mut tv_torrent = None;
    let mut movie_torrent = None;
    let mut tv_label = None;
    let mut movie_label = None;
    while let Some(scope) = scopes.next().await? {
        let media: String = scope.get(0)?;
        let list = |column| -> Result<Vec<u32>> {
            scope
                .get::<Option<String>>(column)?
                .map(|raw| serde_json::from_str(&raw).map_err(|_| corrupt()))
                .transpose()
                .map(Option::unwrap_or_default)
        };
        let minimum = |column| -> Result<Option<u32>> {
            scope
                .get::<Option<i64>>(column)?
                .map(|n| u32::try_from(n).map_err(|_| corrupt()))
                .transpose()
        };
        if implementation == "torrentrss" {
            // Search flags are storage-guarded to 0 for feeds; any other stored value is corruption.
            if stored_bool(scope.get(15)?)? || stored_bool(scope.get(16)?)? {
                return Err(corrupt());
            }
            let item = FeedScope {
                enable_rss: stored_bool(scope.get(14)?)?,
                download_client_id: scope
                    .get::<Option<String>>(17)?
                    .map(|id| Uuid::parse_str(&id).map_err(|_| corrupt()))
                    .transpose()?,
                minimum_seeders: minimum(18)?,
                allow_zero_size: stored_bool(scope.get(21)?)?,
                parse_seeders_in_description: stored_bool(scope.get(41)?)?,
                size_element_name: scope.get(42)?,
                required_flags: list(20)?,
                multi_languages: list(33)?,
                fail_downloads: list(34)?,
                reject_blocklisted_hashes: stored_bool(scope.get(35)?)?,
                reject_blocked_extensions: stored_bool(scope.get(36)?)?,
            };
            if media == "tv" {
                tv_feed = Some(item)
            } else {
                movie_feed = Some(item)
            }
        } else if tracker_kind.is_some() {
            let options = conn
                .query(
                    "SELECT categories,minimum_seeders FROM tracker_scope_options WHERE provider_id=? AND media_type=?",
                    params![id, media.clone()],
                )
                .await?
                .next()
                .await?
                .ok_or_else(corrupt)?;
            let item = TrackerScope {
                enable_rss: stored_bool(scope.get(14)?)?,
                enable_automatic_search: Some(stored_bool(scope.get(15)?)?),
                enable_interactive_search: Some(stored_bool(scope.get(16)?)?),
                download_client_id: scope
                    .get::<Option<String>>(17)?
                    .map(|id| Uuid::parse_str(&id).map_err(|_| corrupt()))
                    .transpose()?,
                minimum_seeders: options
                    .get::<Option<i64>>(1)?
                    .map(|n| u32::try_from(n).map_err(|_| corrupt()))
                    .transpose()?,
                categories: serde_json::from_str(&options.get::<String>(0)?)
                    .map_err(|_| corrupt())?,
                required_flags: list(20)?,
                anime_categories: list(22)?,
                anime_standard_format_search: stored_bool(scope.get(23)?)?,
                codecs: list(24)?,
                mediums: list(25)?,
                multi_languages: list(33)?,
                fail_downloads: list(34)?,
                reject_blocklisted_hashes: stored_bool(scope.get(35)?)?,
                reject_blocked_extensions: stored_bool(scope.get(36)?)?,
            };
            if media == "tv" {
                tv_tracker = Some(item)
            } else {
                movie_tracker = Some(item)
            }
        } else if matches!(implementation.as_str(), "transmission" | "vuze") {
            let directory: Option<String> = conn
                .query(
                    "SELECT directory FROM provider_scope_directories WHERE provider_id=? AND media_type=?",
                    params![id, media.clone()],
                )
                .await?
                .next()
                .await?
                .map(|row| row.get(0))
                .transpose()?;
            let placement = match (scope.get::<Option<String>>(3)?, directory) {
                (Some(category), None) => TorrentPlacement::Category { category },
                (None, Some(directory)) => TorrentPlacement::Directory { directory },
                _ => return Err(corrupt()),
            };
            let item = TransmissionScope {
                imported_category: scope.get(26)?,
                placement,
                recent_priority: TorrentQueuePriority::stored(scope.get::<i64>(5)?)?,
                older_priority: TorrentQueuePriority::stored(scope.get::<i64>(6)?)?,
                add_paused: match scope.get::<String>(9)?.as_str() {
                    "started" => false,
                    "stopped" => true,
                    _ => return Err(corrupt()),
                },
                tags: Some(selection::read_tags(conn, id, &media).await?),
            };
            if media == "tv" {
                tv_torrent = Some(item)
            } else {
                movie_torrent = Some(item)
            }
        } else if LABEL_IMPLEMENTATIONS.contains(&implementation.as_str()) {
            let string_list = |column| -> Result<Vec<String>> {
                scope
                    .get::<Option<String>>(column)?
                    .map(|raw| serde_json::from_str(&raw).map_err(|_| corrupt()))
                    .transpose()
                    .map(Option::unwrap_or_default)
            };
            let byte_list = |column| -> Result<Vec<u8>> {
                scope
                    .get::<Option<String>>(column)?
                    .map(|raw| serde_json::from_str(&raw).map_err(|_| corrupt()))
                    .transpose()
                    .map(Option::unwrap_or_default)
            };
            let item = TorrentLabelScope {
                imported_category: scope.get(26)?,
                directory: scope.get(27)?,
                completed_directory: scope.get(28)?,
                seed_ratio_percent: scope
                    .get::<Option<i64>>(29)?
                    .map(|n| u32::try_from(n).map_err(|_| corrupt()))
                    .transpose()?,
                utorrent_initial_state: scope.get(30)?,
                extra_tags: string_list(38)?,
                extra_imported_tags: string_list(39)?,
                additional_tags: byte_list(40)?,
                category: scope.get(3)?,
                recent_priority: TorrentQueuePriority::stored(scope.get::<i64>(5)?)?,
                older_priority: TorrentQueuePriority::stored(scope.get::<i64>(6)?)?,
                add_paused: match scope.get::<String>(9)?.as_str() {
                    "started" => false,
                    "stopped" => true,
                    _ => return Err(corrupt()),
                },
                tags: Some(selection::read_tags(conn, id, &media).await?),
            };
            if media == "tv" {
                tv_label = Some(item)
            } else {
                movie_label = Some(item)
            }
        } else if implementation == "nzbget" {
            let item = NzbgetScope {
                upload_nzb: stored_bool(scope.get(32)?)?,
                category: scope.get(3)?,
                recent_priority: NzbgetPriority::stored(scope.get::<i64>(5)?)?,
                older_priority: NzbgetPriority::stored(scope.get::<i64>(6)?)?,
                add_paused: match scope.get::<String>(9)?.as_str() {
                    "started" => false,
                    "stopped" => true,
                    _ => return Err(corrupt()),
                },
                tags: Some(selection::read_tags(conn, id, &media).await?),
            };
            if media == "tv" {
                tv_nzbget = Some(item)
            } else {
                movie_nzbget = Some(item)
            }
        } else if matches!(
            implementation.as_str(),
            "sabnzbd"
                | "nzbvortex"
                | "usenetdownloadstation"
                | "torrentblackhole"
                | "usenetblackhole"
                | "pneumatic"
        ) {
            let item = UsenetScope {
                directory: scope.get(37)?,
                upload_nzb: stored_bool(scope.get(32)?)?,
                category: scope.get(3)?,
                recent_priority: UsenetPriority::stored(scope.get::<i64>(5)?)?,
                older_priority: UsenetPriority::stored(scope.get::<i64>(6)?)?,
                tags: Some(selection::read_tags(conn, id, &media).await?),
            };
            if media == "tv" {
                tv_usenet = Some(item)
            } else {
                movie_usenet = Some(item)
            }
        } else if implementation == "qbittorrent" {
            let item = DownloadScope {
                category: scope.get(3)?,
                imported_category: scope.get(4)?,
                recent_priority: scope.get::<i64>(5)?.try_into().map_err(|_| corrupt())?,
                older_priority: scope.get::<i64>(6)?.try_into().map_err(|_| corrupt())?,
                initial_state: match scope.get::<String>(9)?.as_str() {
                    "started" => DownloadInitialState::Started,
                    "stopped" => DownloadInitialState::Stopped,
                    "forced" => DownloadInitialState::Forced,
                    _ => return Err(corrupt()),
                },
                content_layout: match scope.get::<String>(10)?.as_str() {
                    "default" => DownloadContentLayout::Default,
                    "original" => DownloadContentLayout::Original,
                    "subfolder" => DownloadContentLayout::Subfolder,
                    _ => return Err(corrupt()),
                },
                sequential_order: stored_bool(scope.get(11)?)?,
                first_last_first: stored_bool(scope.get(12)?)?,
                add_tags: stored_bool(scope.get(13)?)?,
                use_inactive_seeding_time: stored_bool(scope.get(31)?)?,
                tags: Some(selection::read_tags(conn, id, &media).await?),
            };
            if media == "tv" {
                tv_client = Some(item)
            } else {
                movie_client = Some(item)
            }
        } else {
            let cats: Vec<u32> =
                serde_json::from_str(&scope.get::<String>(1)?).map_err(|_| corrupt())?;
            if media == "tv" {
                tv_index = Some(TvIndexerScope {
                    multi_languages: list(33)?,
                    fail_downloads: list(34)?,
                    reject_blocklisted_hashes: stored_bool(scope.get(35)?)?,
                    reject_blocked_extensions: stored_bool(scope.get(36)?)?,
                    enable_rss: stored_bool(scope.get(14)?)?,
                    enable_automatic_search: stored_bool(scope.get(15)?)?,
                    enable_interactive_search: stored_bool(scope.get(16)?)?,
                    download_client_id: scope
                        .get::<Option<String>>(17)?
                        .map(|id| Uuid::parse_str(&id).map_err(|_| corrupt()))
                        .transpose()?,
                    categories: cats,
                    anime_standard_format_search: stored_bool(scope.get::<i64>(7)?)?,
                    minimum_seeders: minimum(19)?,
                    anime_categories: serde_json::from_str(&scope.get::<String>(2)?)
                        .map_err(|_| corrupt())?,
                })
            } else {
                movie_index = Some(MovieIndexerScope {
                    multi_languages: list(33)?,
                    fail_downloads: list(34)?,
                    reject_blocklisted_hashes: stored_bool(scope.get(35)?)?,
                    enable_rss: stored_bool(scope.get(14)?)?,
                    enable_automatic_search: stored_bool(scope.get(15)?)?,
                    enable_interactive_search: stored_bool(scope.get(16)?)?,
                    download_client_id: scope
                        .get::<Option<String>>(17)?
                        .map(|id| Uuid::parse_str(&id).map_err(|_| corrupt()))
                        .transpose()?,
                    categories: cats,
                    remove_year: stored_bool(scope.get::<i64>(8)?)?,
                    minimum_seeders: minimum(19)?,
                    required_flags: list(20)?,
                })
            }
        }
    }
    let settings = match implementation.as_str() {
        "torznab" => ProviderSettings::Torznab {
            endpoint,
            tv: tv_index,
            movies: movie_index,
        },
        "newznab" => ProviderSettings::Newznab {
            endpoint,
            tv: tv_index,
            movies: movie_index,
        },
        "qbittorrent" => ProviderSettings::Qbittorrent {
            endpoint,
            tv: tv_client,
            movies: movie_client,
        },
        "torrentrss" => ProviderSettings::Torrentrss {
            endpoint,
            tv: tv_feed,
            movies: movie_feed,
        },
        "sabnzbd" => ProviderSettings::Sabnzbd {
            endpoint,
            tv: tv_usenet,
            movies: movie_usenet,
        },
        "usenetdownloadstation" => ProviderSettings::UsenetDownloadStation {
            endpoint,
            tv: tv_usenet,
            movies: movie_usenet,
        },
        "nzbvortex" => ProviderSettings::NzbVortex {
            endpoint,
            tv: tv_usenet,
            movies: movie_usenet,
        },
        "nzbget" => ProviderSettings::Nzbget {
            endpoint,
            tv: tv_nzbget,
            movies: movie_nzbget,
        },
        "transmission" => ProviderSettings::Transmission {
            endpoint,
            tv: tv_torrent,
            movies: movie_torrent,
        },
        "vuze" => ProviderSettings::Vuze {
            endpoint,
            tv: tv_torrent,
            movies: movie_torrent,
        },
        _ if tracker_kind.is_some() => ProviderSettings::from_tracker_parts(
            tracker_kind.ok_or_else(corrupt)?,
            endpoint,
            tv_tracker,
            movie_tracker,
        ),
        "torrentblackhole" | "usenetblackhole" | "pneumatic" => {
            let root = conn.query("SELECT watch_folder,save_magnet_files,magnet_file_extension,read_only FROM blackhole_roots WHERE provider_id=?",[id]).await?.next().await?.ok_or_else(corrupt)?;
            if implementation == "torrentblackhole" {
                ProviderSettings::TorrentBlackhole {
                    handoff_folder: endpoint,
                    watch_folder: root.get(0)?,
                    save_magnet_files: stored_bool(root.get(1)?)?,
                    magnet_file_extension: root.get(2)?,
                    read_only: stored_bool(root.get(3)?)?,
                    tv: tv_usenet,
                    movies: movie_usenet,
                }
            } else if implementation == "pneumatic" {
                ProviderSettings::Pneumatic {
                    handoff_folder: endpoint,
                    watch_folder: root.get(0)?,
                    tv: tv_usenet,
                    movies: movie_usenet,
                }
            } else {
                ProviderSettings::UsenetBlackhole {
                    handoff_folder: endpoint,
                    watch_folder: root.get(0)?,
                    tv: tv_usenet,
                    movies: movie_usenet,
                }
            }
        }
        "freebox" => {
            let options = conn
                .query(
                    "SELECT directory FROM freebox_settings WHERE provider_id=?",
                    [id],
                )
                .await?
                .next()
                .await?
                .ok_or_else(corrupt)?;
            ProviderSettings::Freebox {
                endpoint,
                tv: tv_label,
                movies: movie_label,
                directory: options.get(0)?,
            }
        }
        "tribler" => {
            let options=conn.query("SELECT anonymity_level,safe_seeding,directory FROM tribler_settings WHERE provider_id=?",[id]).await?.next().await?.ok_or_else(corrupt)?;
            ProviderSettings::Tribler {
                endpoint,
                tv: tv_label,
                movies: movie_label,
                anonymity_level: i32::try_from(options.get::<i64>(0)?).map_err(|_| corrupt())?,
                safe_seeding: options.get::<i64>(1)? == 1,
                directory: options.get(2)?,
            }
        }
        "rqbit" => {
            let download_root = conn
                .query(
                    "SELECT download_root FROM rqbit_roots WHERE provider_id=?",
                    [id],
                )
                .await?
                .next()
                .await?
                .map(|row| row.get(0))
                .transpose()?;
            ProviderSettings::Rqbit {
                endpoint,
                download_root,
                tv: tv_label,
                movies: movie_label,
            }
        }
        label => ProviderSettings::from_label_parts(label, endpoint, tv_label, movie_label)
            .ok_or_else(corrupt)?,
    };
    settings.validate().map_err(|_| corrupt())?;
    let credentials: Option<Vec<u8>> = row.get(6)?;
    let revision: i64 = row.get(4)?;
    let last_test=conn.query("SELECT config_revision,tested_at,status,error_code FROM provider_tests WHERE provider_id=? AND config_revision=?",params![id,revision]).await?.next().await?.map(|r|->Result<ProviderTestObservation>{Ok(ProviderTestObservation{revision:r.get(0)?,tested_at:r.get(1)?,status:match r.get::<String>(2)?.as_str(){"success"=>TestStatus::Success,"failure"=>TestStatus::Failure,_=>return Err(corrupt())},error_code:r.get(3)?})}).transpose()?;
    let test_status = last_test
        .as_ref()
        .map_or(TestStatus::NeverTested, |t| t.status);

    let http_timeout_seconds = row
        .get::<Option<i64>>(8)?
        .map(|seconds| u16::try_from(seconds).map_err(|_| corrupt()))
        .transpose()?;
    if http_timeout_seconds
        .is_some_and(|seconds| !(1..=http::MAX_HTTP_TIMEOUT_SECONDS).contains(&seconds))
    {
        return Err(corrupt());
    }

    let (
        remove_completed_downloads,
        remove_failed_downloads,
        season_search_maximum_single_episode_age,
        seed_criteria,
    ) = read_native_preferences(conn, id, &settings).await?;

    Ok((
        Provider {
            id: Uuid::parse_str(id).map_err(|_| corrupt())?,
            revision: row.get(4)?,
            name: row.get(1)?,
            enabled: row.get::<i64>(2)? == 1,
            priority: row.get::<i64>(3)?.try_into().map_err(|_| corrupt())?,
            http_timeout_seconds,
            remove_completed_downloads,
            remove_failed_downloads,
            season_search_maximum_single_episode_age,
            seed_criteria,
            settings,
            has_credentials: row.get::<i64>(7)? != 0,
            test_supported: true,
            test_status,
            last_test,
        },
        credentials,
    ))
}

async fn read_native_preferences(
    conn: &Connection,
    id: &str,
    settings: &ProviderSettings,
) -> Result<(
    Option<bool>,
    Option<bool>,
    Option<i32>,
    Option<SeedCriteria>,
)> {
    if settings.is_download_client() {
        let mut domains = settings.client_domains().into_iter();
        let Some(first) = domains.next() else {
            return Ok((None, None, None, None));
        };
        let read_domain = |d: MediaDomain| async move {
            let media = match d {
                MediaDomain::Tv => "tv",
                MediaDomain::Movies => "movies",
            };
            TransportPreferences::read(conn, id, media).await
        };
        let first_prefs = read_domain(first).await?;
        let mut remove_completed = first_prefs.remove_completed_downloads;
        let mut remove_failed = first_prefs.remove_failed_downloads;
        // If TV and Movies hold distinct per-domain values (e.g., set separately through V3),
        // omit the divergent field so an unchanged native GET -> PUT round-trip preserves both.
        for domain in domains {
            let other = read_domain(domain).await?;
            if other.remove_completed_downloads != remove_completed {
                remove_completed = None;
            }
            if other.remove_failed_downloads != remove_failed {
                remove_failed = None;
            }
        }
        return Ok((remove_completed, remove_failed, None, None));
    }
    let (serves_tv, serves_movies) = settings.indexer_domains();
    let tv = if serves_tv {
        TransportPreferences::read(conn, id, "tv").await?
    } else {
        TransportPreferences::default()
    };
    let movies = if serves_movies {
        TransportPreferences::read(conn, id, "movies").await?
    } else {
        TransportPreferences::default()
    };
    let seed = match (serves_tv, serves_movies) {
        (true, false) => tv.seed,
        (false, true) => movies.seed,
        (true, true) => {
            let movie_view = |s: Option<SeedCriteria>| {
                s.map(|v| v.for_domain(MediaDomain::Movies))
                    .filter(|v| *v != SeedCriteria::default())
            };
            if movie_view(tv.seed) == movie_view(movies.seed) {
                tv.seed
            } else {
                None
            }
        }
        (false, false) => None,
    };
    Ok((
        None,
        None,
        tv.season_search_maximum_single_episode_age,
        seed,
    ))
}
/// An indexer may only name a download client that serves the same media domain. The check is a
/// configuration fact: a later disabled or removed client stays a stored preference that health
/// reports, and a protocol mismatch is stored too, because selection rejects it at dispatch.
pub(crate) async fn validate_client_bindings(
    conn: &Connection,
    settings: &ProviderSettings,
) -> Result<()> {
    let (tv, movies) = settings.indexer_client_bindings();
    for (domain, client) in [("tv", tv), ("movies", movies)] {
        if let Some(client) = client
            && conn.query("SELECT 1 FROM providers p JOIN provider_scopes s ON s.provider_id=p.id WHERE p.id=? AND p.implementation IN (SELECT implementation FROM provider_implementations WHERE kind='download_client') AND s.media_type=?", params![client.to_string(), domain]).await?.next().await?.is_none()
        {
            return Err(bad());
        }
    }
    Ok(())
}

async fn write_http_options(
    conn: &Connection,
    id: &str,
    timeout_seconds: Option<u16>,
) -> Result<()> {
    conn.execute(
        "DELETE FROM provider_http_options WHERE provider_id=?",
        [id],
    )
    .await?;
    if let Some(seconds) = timeout_seconds {
        conn.execute(
            "INSERT INTO provider_http_options(provider_id,timeout_seconds) VALUES(?,?)",
            params![id, i64::from(seconds)],
        )
        .await?;
    }
    Ok(())
}

async fn write_scopes(conn: &Connection, id: &str, settings: &ProviderSettings) -> Result<()> {
    let implementation = settings.implementation();
    let encode = |v: &[u32]| serde_json::to_string(v).map_err(|_| bad());
    validate_client_bindings(conn, settings).await?;
    let mut retained_tags = std::collections::BTreeMap::new();
    let client_tags: [(&str, Option<&Option<Vec<i64>>>); 2] = match settings {
        ProviderSettings::Qbittorrent { tv, movies, .. } => [
            ("tv", tv.as_ref().map(|s| &s.tags)),
            ("movies", movies.as_ref().map(|s| &s.tags)),
        ],
        ProviderSettings::Sabnzbd { tv, movies, .. }
        | ProviderSettings::TorrentBlackhole { tv, movies, .. }
        | ProviderSettings::UsenetBlackhole { tv, movies, .. }
        | ProviderSettings::Pneumatic { tv, movies, .. }
        | ProviderSettings::UsenetDownloadStation { tv, movies, .. }
        | ProviderSettings::NzbVortex { tv, movies, .. } => [
            ("tv", tv.as_ref().map(|s| &s.tags)),
            ("movies", movies.as_ref().map(|s| &s.tags)),
        ],
        ProviderSettings::Nzbget { tv, movies, .. } => [
            ("tv", tv.as_ref().map(|s| &s.tags)),
            ("movies", movies.as_ref().map(|s| &s.tags)),
        ],
        ProviderSettings::Transmission { tv, movies, .. }
        | ProviderSettings::Vuze { tv, movies, .. } => [
            ("tv", tv.as_ref().map(|s| &s.tags)),
            ("movies", movies.as_ref().map(|s| &s.tags)),
        ],
        ProviderSettings::Deluge { tv, movies, .. }
        | ProviderSettings::Rtorrent { tv, movies, .. }
        | ProviderSettings::Downloadstation { tv, movies, .. }
        | ProviderSettings::Freebox { tv, movies, .. }
        | ProviderSettings::Hadouken { tv, movies, .. }
        | ProviderSettings::Tribler { tv, movies, .. }
        | ProviderSettings::Rqbit { tv, movies, .. }
        | ProviderSettings::Flood { tv, movies, .. }
        | ProviderSettings::Aria2 { tv, movies, .. }
        | ProviderSettings::Utorrent { tv, movies, .. } => [
            ("tv", tv.as_ref().map(|s| &s.tags)),
            ("movies", movies.as_ref().map(|s| &s.tags)),
        ],
        _ => [("tv", None), ("movies", None)],
    };
    if settings.is_download_client() {
        check_client_capacity(
            conn,
            id,
            [
                ("tv", client_tags[0].1.is_some()),
                ("movies", client_tags[1].1.is_some()),
            ],
        )
        .await?;
        for (media, scope) in client_tags {
            if let Some(scope_tags) = scope {
                let tags = match scope_tags {
                    Some(tags) => tags.clone(),
                    None => selection::read_tags(conn, id, media).await?,
                };
                selection::validate_tags(conn, media, &tags).await?;
                retained_tags.insert(media, tags);
            }
        }
    }
    if let ProviderSettings::TorrentBlackhole {
        watch_folder,
        tv,
        movies,
        ..
    }
    | ProviderSettings::Pneumatic {
        watch_folder,
        tv,
        movies,
        ..
    }
    | ProviderSettings::UsenetBlackhole {
        watch_folder,
        tv,
        movies,
        ..
    } = settings
    {
        // Compare the actual scoped folders. Two disabled snapshot clients
        // may legitimately use different categories below the same parent.
        let mut existing = conn
            .query(
                "SELECT p.endpoint,r.watch_folder,s.category FROM blackhole_roots r
             JOIN providers p ON p.id=r.provider_id JOIN provider_scopes s ON s.provider_id=p.id
             WHERE r.provider_id<>?",
                [id],
            )
            .await?;
        while let Some(row) = existing.next().await? {
            let category = row.get::<String>(2)?;
            for other in [row.get::<String>(0)?, row.get::<String>(1)?] {
                let owned = format!("{other}/{category}");
                for scope in tv.iter().chain(movies.iter()) {
                    if blackhole::overlap(
                        &format!("{}/{}", settings.endpoint(), scope.category),
                        &owned,
                    ) || blackhole::overlap(
                        &format!("{watch_folder}/{}", scope.category),
                        &owned,
                    ) {
                        return Err(bad());
                    }
                }
            }
        }
        drop(existing);
        let (magnet, magnet_ext, read_only) = match settings {
            ProviderSettings::TorrentBlackhole {
                save_magnet_files,
                magnet_file_extension,
                read_only,
                ..
            } => (
                *save_magnet_files,
                magnet_file_extension.as_str(),
                *read_only,
            ),
            _ => (false, ".magnet", true),
        };
        conn.execute("INSERT INTO blackhole_roots(provider_id,watch_folder,save_magnet_files,magnet_file_extension,read_only) VALUES(?,?,?,?,?) ON CONFLICT(provider_id) DO UPDATE SET watch_folder=excluded.watch_folder,save_magnet_files=excluded.save_magnet_files,magnet_file_extension=excluded.magnet_file_extension,read_only=excluded.read_only", params![id,watch_folder.clone(),i64::from(magnet),magnet_ext,i64::from(read_only)]).await?;
    }
    conn.execute("DELETE FROM freebox_settings WHERE provider_id=?", [id])
        .await?;
    if let ProviderSettings::Freebox { directory, .. } = settings {
        conn.execute(
            "INSERT INTO freebox_settings(provider_id,directory) VALUES(?,?)",
            params![id, directory.clone()],
        )
        .await?;
    }
    conn.execute("DELETE FROM tribler_settings WHERE provider_id=?", [id])
        .await?;
    if let ProviderSettings::Tribler {
        anonymity_level,
        safe_seeding,
        directory,
        ..
    } = settings
    {
        conn.execute("INSERT INTO tribler_settings(provider_id,anonymity_level,safe_seeding,directory) VALUES(?,?,?,?)",params![id,i64::from(*anonymity_level),i64::from(*safe_seeding),directory.clone()]).await?;
    }
    conn.execute("DELETE FROM rqbit_roots WHERE provider_id=?", [id])
        .await?;
    if let ProviderSettings::Rqbit {
        download_root: Some(download_root),
        ..
    } = settings
    {
        conn.execute(
            "INSERT INTO rqbit_roots(provider_id,download_root) VALUES(?,?)",
            params![id, download_root.clone()],
        )
        .await?;
    }
    // Directory placements reference their scope row; remove them explicitly before the scopes.
    conn.execute(
        "DELETE FROM provider_scope_directories WHERE provider_id=?",
        [id],
    )
    .await?;
    // Scope tags cascade with their scope row; capture them so an accepted edit that
    // keeps a domain keeps its tags. Bounded by the 64-per-domain trigger.
    // Scope rows are replaced below. Retain only preferences of surviving domains.
    let preferences = [
        ("tv", TransportPreferences::read(conn, id, "tv").await?),
        (
            "movies",
            TransportPreferences::read(conn, id, "movies").await?,
        ),
    ];
    let mut kept_tags = Vec::new();
    let mut rows = conn
        .query(
            "SELECT media_type,tag_id FROM provider_scope_tags WHERE provider_id=? ORDER BY media_type,tag_id",
            [id],
        )
        .await?;
    while let Some(row) = rows.next().await? {
        kept_tags.push((row.get::<String>(0)?, row.get::<i64>(1)?));
    }
    drop(rows);
    conn.execute("DELETE FROM provider_scopes WHERE provider_id=?", [id])
        .await?;
    match settings {
        ProviderSettings::Torznab { tv, movies, .. }
        | ProviderSettings::Newznab { tv, movies, .. } => {
            for (
                domain,
                categories,
                anime,
                standard,
                remove_year,
                rss,
                automatic,
                interactive,
                client,
            ) in tv
                .iter()
                .map(|s| {
                    (
                        "tv",
                        &s.categories,
                        s.anime_categories.as_slice(),
                        Some(i64::from(s.anime_standard_format_search)),
                        None::<i64>,
                        i64::from(s.enable_rss),
                        i64::from(s.enable_automatic_search),
                        i64::from(s.enable_interactive_search),
                        s.download_client_id.map(|id| id.to_string()),
                    )
                })
                .chain(movies.iter().map(|s| {
                    (
                        "movies",
                        &s.categories,
                        &[][..],
                        None,
                        Some(i64::from(s.remove_year)),
                        i64::from(s.enable_rss),
                        i64::from(s.enable_automatic_search),
                        i64::from(s.enable_interactive_search),
                        s.download_client_id.map(|id| id.to_string()),
                    )
                }))
            {
                let categories = serde_json::to_string(categories).map_err(|_| bad())?;
                let anime = serde_json::to_string(anime).map_err(|_| bad())?;
                let (minimum, flags, languages, failures, hashes, extensions) = if domain == "tv" {
                    let s = tv.as_ref().ok_or_else(bad)?;
                    (
                        s.minimum_seeders,
                        &[][..],
                        &s.multi_languages,
                        &s.fail_downloads,
                        s.reject_blocklisted_hashes,
                        s.reject_blocked_extensions,
                    )
                } else {
                    let s = movies.as_ref().ok_or_else(bad)?;
                    (
                        s.minimum_seeders,
                        s.required_flags.as_slice(),
                        &s.multi_languages,
                        &s.fail_downloads,
                        s.reject_blocklisted_hashes,
                        false,
                    )
                };
                conn.execute("INSERT INTO provider_scopes(provider_id,implementation,media_type,categories,anime_categories,anime_standard_format_search,remove_year,enable_rss,enable_automatic_search,enable_interactive_search,download_client_id,multi_languages,fail_downloads,reject_blocklisted_hashes,reject_blocked_extensions) VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)",params![id,implementation,domain,categories,anime,standard,remove_year,rss,automatic,interactive,client,encode(languages)?,encode(failures)?,i64::from(hashes),i64::from(extensions)]).await?;
                if minimum.is_some() || !flags.is_empty() {
                    conn.execute("INSERT INTO indexer_release_options(provider_id,media_type,implementation,minimum_seeders,required_flags) VALUES(?,?,?,?,?)",params![id,domain,implementation,minimum.map(i64::from),encode(flags)?]).await?;
                }
            }
        }
        ProviderSettings::Torrentrss { tv, movies, .. } => {
            for (domain, s) in tv
                .iter()
                .map(|s| ("tv", s))
                .chain(movies.iter().map(|s| ("movies", s)))
            {
                let client = s.download_client_id.map(|id| id.to_string());
                let extensions = domain == "tv" && s.reject_blocked_extensions;
                conn.execute("INSERT INTO provider_scopes(provider_id,implementation,media_type,enable_rss,enable_automatic_search,enable_interactive_search,download_client_id,minimum_seeders,multi_languages,fail_downloads,reject_blocklisted_hashes,reject_blocked_extensions) VALUES(?,?,?,?,0,0,?,?,?,?,?,?)",params![id,implementation,domain,i64::from(s.enable_rss),client,s.minimum_seeders.map(i64::from),encode(&s.multi_languages)?,encode(&s.fail_downloads)?,i64::from(s.reject_blocklisted_hashes),i64::from(extensions)]).await?;
                conn.execute("INSERT INTO indexer_release_options(provider_id,media_type,implementation,allow_zero_size,required_flags,parse_seeders_in_description,size_element_name) VALUES(?,?,?,?,?,?,?)",params![id,domain,implementation,i64::from(s.allow_zero_size),encode(&s.required_flags)?,i64::from(s.parse_seeders_in_description),s.size_element_name.clone()]).await?;
            }
        }
        ProviderSettings::Nyaa { .. }
        | ProviderSettings::Fanzub { .. }
        | ProviderSettings::Iptorrents { .. }
        | ProviderSettings::Torrentleech { .. }
        | ProviderSettings::Broadcasthenet { .. }
        | ProviderSettings::Filelist { .. }
        | ProviderSettings::Hdbits { .. }
        | ProviderSettings::Passthepopcorn { .. }
        | ProviderSettings::Torrentpotato { .. } => {
            let (kind, tv, movies) = settings.tracker_parts().ok_or_else(bad)?;
            for (domain, s) in tv
                .iter()
                .map(|s| ("tv", s))
                .chain(movies.iter().map(|s| ("movies", s)))
            {
                // RSS-only trackers store both search flags as 0 (storage-guarded).
                let search =
                    |flag: Option<bool>| i64::from(kind.searchable() && flag.unwrap_or(true));
                let client = s.download_client_id.map(|id| id.to_string());
                let extensions = domain == "tv" && s.reject_blocked_extensions;
                conn.execute("INSERT INTO provider_scopes(provider_id,implementation,media_type,enable_rss,enable_automatic_search,enable_interactive_search,download_client_id,multi_languages,fail_downloads,reject_blocklisted_hashes,reject_blocked_extensions) VALUES(?,?,?,?,?,?,?,?,?,?,?)",params![id,implementation,domain,i64::from(s.enable_rss),search(s.enable_automatic_search),search(s.enable_interactive_search),client,encode(&s.multi_languages)?,encode(&s.fail_downloads)?,i64::from(s.reject_blocklisted_hashes),i64::from(extensions)]).await?;
                let categories = serde_json::to_string(&s.categories).map_err(|_| bad())?;
                conn.execute("INSERT INTO tracker_scope_options(provider_id,media_type,implementation,categories,minimum_seeders) VALUES(?,?,?,?,?)",params![id,domain,implementation,categories,s.minimum_seeders.map(i64::from)]).await?;
                if s.anime_standard_format_search
                    || !s.anime_categories.is_empty()
                    || !s.required_flags.is_empty()
                    || !s.codecs.is_empty()
                    || !s.mediums.is_empty()
                {
                    conn.execute("INSERT INTO indexer_release_options(provider_id,media_type,implementation,anime_categories,anime_standard_format_search,codecs,mediums,required_flags) VALUES(?,?,?,?,?,?,?,?)",params![id,domain,implementation,encode(&s.anime_categories)?,i64::from(s.anime_standard_format_search),encode(&s.codecs)?,encode(&s.mediums)?,encode(&s.required_flags)?]).await?;
                }
            }
        }
        ProviderSettings::Qbittorrent { tv, movies, .. } => {
            for (domain, s) in tv
                .iter()
                .map(|s| ("tv", s))
                .chain(movies.iter().map(|s| ("movies", s)))
            {
                conn.execute("INSERT INTO provider_scopes(provider_id,implementation,media_type,category,imported_category,recent_priority,older_priority,initial_state,content_layout,sequential_order,first_last_first,add_tags) VALUES(?,?,?,?,?,?,?,?,?,?,?,?)",params![id,implementation,domain,s.category.clone(),s.imported_category.clone(),i64::from(s.recent_priority),i64::from(s.older_priority),match s.initial_state { DownloadInitialState::Started => "started", DownloadInitialState::Stopped => "stopped", DownloadInitialState::Forced => "forced" },match s.content_layout { DownloadContentLayout::Default => "default", DownloadContentLayout::Original => "original", DownloadContentLayout::Subfolder => "subfolder" },i64::from(s.sequential_order),i64::from(s.first_last_first),i64::from(s.add_tags)]).await?;
            }
        }
        ProviderSettings::Sabnzbd { tv, movies, .. }
        | ProviderSettings::TorrentBlackhole { tv, movies, .. }
        | ProviderSettings::UsenetBlackhole { tv, movies, .. }
        | ProviderSettings::Pneumatic { tv, movies, .. }
        | ProviderSettings::UsenetDownloadStation { tv, movies, .. }
        | ProviderSettings::NzbVortex { tv, movies, .. } => {
            for (domain, s) in tv
                .iter()
                .map(|s| ("tv", s))
                .chain(movies.iter().map(|s| ("movies", s)))
            {
                conn.execute("INSERT INTO provider_scopes(provider_id,implementation,media_type,category,recent_priority,older_priority) VALUES(?,?,?,?,?,?)",params![id,implementation,domain,s.category.clone(),s.recent_priority.wire(),s.older_priority.wire()]).await?;
            }
        }
        ProviderSettings::Nzbget { tv, movies, .. } => {
            for (domain, s) in tv
                .iter()
                .map(|s| ("tv", s))
                .chain(movies.iter().map(|s| ("movies", s)))
            {
                let state = if s.add_paused { "stopped" } else { "started" };
                conn.execute("INSERT INTO provider_scopes(provider_id,implementation,media_type,category,recent_priority,older_priority,initial_state) VALUES(?,?,?,?,?,?,?)",params![id,implementation,domain,s.category.clone(),s.recent_priority.code(),s.older_priority.code(),state]).await?;
            }
        }
        ProviderSettings::Deluge { tv, movies, .. }
        | ProviderSettings::Rtorrent { tv, movies, .. }
        | ProviderSettings::Downloadstation { tv, movies, .. }
        | ProviderSettings::Freebox { tv, movies, .. }
        | ProviderSettings::Hadouken { tv, movies, .. }
        | ProviderSettings::Tribler { tv, movies, .. }
        | ProviderSettings::Rqbit { tv, movies, .. }
        | ProviderSettings::Flood { tv, movies, .. }
        | ProviderSettings::Aria2 { tv, movies, .. }
        | ProviderSettings::Utorrent { tv, movies, .. } => {
            for (domain, s) in tv
                .iter()
                .map(|s| ("tv", s))
                .chain(movies.iter().map(|s| ("movies", s)))
            {
                let state = if s.add_paused { "stopped" } else { "started" };
                conn.execute("INSERT INTO provider_scopes(provider_id,implementation,media_type,category,recent_priority,older_priority,initial_state) VALUES(?,?,?,?,?,?,?)",params![id,implementation,domain,s.category.clone(),s.recent_priority.wire(),s.older_priority.wire(),state]).await?;
            }
        }
        ProviderSettings::Transmission { tv, movies, .. }
        | ProviderSettings::Vuze { tv, movies, .. } => {
            for (domain, s) in tv
                .iter()
                .map(|s| ("tv", s))
                .chain(movies.iter().map(|s| ("movies", s)))
            {
                let category = match &s.placement {
                    TorrentPlacement::Category { category } => Some(category.clone()),
                    TorrentPlacement::Directory { .. } => None,
                };
                let state = if s.add_paused { "stopped" } else { "started" };
                conn.execute("INSERT INTO provider_scopes(provider_id,implementation,media_type,category,recent_priority,older_priority,initial_state) VALUES(?,?,?,?,?,?,?)",params![id,implementation,domain,category,s.recent_priority.wire(),s.older_priority.wire(),state]).await?;
                if let TorrentPlacement::Directory { directory } = &s.placement {
                    conn.execute("INSERT INTO provider_scope_directories(provider_id,media_type,implementation,directory) VALUES(?,?,?,?)",params![id,domain,implementation,directory.clone()]).await?;
                }
            }
        }
    }
    if settings.is_download_client() {
        client_options::store(conn, id, settings).await?;
        for (media, tags) in retained_tags {
            for tag in tags {
                conn.execute(
                    "INSERT INTO download_client_tags(provider_id,media_type,tag_id) VALUES(?,?,?)",
                    params![id, media, tag],
                )
                .await?;
            }
        }
        backoff::reconcile(conn, id).await?;
    }
    for (media, preferences) in preferences {
        preferences.store(conn, id, media).await?;
    }
    // A domain dropped by this edit loses its tags with its scope.
    for (domain, tag) in kept_tags {
        conn.execute(
            "INSERT INTO provider_scope_tags(provider_id,media_type,tag_id) SELECT ?1,?2,?3 WHERE EXISTS(SELECT 1 FROM provider_scopes WHERE provider_id=?1 AND media_type=?2)",
            params![id, domain, tag],
        )
        .await?;
    }
    Ok(())
}
fn credentials(
    context: &Context,
    id: &str,
    implementation: &str,
    old: Option<Vec<u8>>,
    change: &Change<Credentials>,
) -> Result<Option<Vec<u8>>> {
    // Authenticate before *any* mutation of a credential-bearing row: a wrong key cannot erase it.
    if let Some(bytes) = &old {
        context
            .key
            .as_ref()
            .ok_or_else(locked)?
            .open(id, implementation, bytes)
            .map_err(|_| locked())?;
    }
    match change {
        Change::Missing => Ok(old),
        Change::Null => Ok(None),
        Change::Value(c) => context
            .key
            .as_ref()
            .ok_or_else(locked)?
            .seal(id, implementation, c)
            .map(Some)
            .map_err(|_| locked()),
    }
}
// One collector per writer transaction deduplicates bulk/import invalidation. The old and new
// scope union and the indexer references to a client are captured before replacement/deletion.
#[derive(Default)]
pub(crate) struct HealthConfigurationChanges {
    // Indexer edits affect capability checks (0048) and the download-client binding check.
    indexers: [bool; 2],
    // Client edits affect client checks; the binding check is marked through `referenced`.
    clients: [bool; 2],
    // Domains where some indexer references the changed client; only the binding check applies.
    referenced: [bool; 2],
}
impl HealthConfigurationChanges {
    async fn capture(
        &mut self,
        c: &Connection,
        id: &str,
        old: Option<&ProviderSettings>,
        new: Option<&ProviderSettings>,
    ) -> Result<()> {
        let mut client = false;
        for settings in [old, new].into_iter().flatten() {
            let (selected, tv, movies) = match settings {
                ProviderSettings::Torznab { tv, movies, .. }
                | ProviderSettings::Newznab { tv, movies, .. } => {
                    (&mut self.indexers, tv.is_some(), movies.is_some())
                }
                // Feeds count toward the indexer capability checks (RSS) but are never bound.
                ProviderSettings::Torrentrss { tv, movies, .. } => {
                    (&mut self.indexers, tv.is_some(), movies.is_some())
                }
                ProviderSettings::Nyaa { .. }
                | ProviderSettings::Fanzub { .. }
                | ProviderSettings::Iptorrents { .. }
                | ProviderSettings::Torrentleech { .. }
                | ProviderSettings::Broadcasthenet { .. }
                | ProviderSettings::Filelist { .. }
                | ProviderSettings::Hdbits { .. }
                | ProviderSettings::Passthepopcorn { .. }
                | ProviderSettings::Torrentpotato { .. } => {
                    let (_, tv, movies) = settings.tracker_parts().ok_or_else(corrupt)?;
                    (&mut self.indexers, tv.is_some(), movies.is_some())
                }
                ProviderSettings::Qbittorrent { tv, movies, .. } => {
                    client = true;
                    (&mut self.clients, tv.is_some(), movies.is_some())
                }
                ProviderSettings::Sabnzbd { tv, movies, .. }
                | ProviderSettings::TorrentBlackhole { tv, movies, .. }
                | ProviderSettings::UsenetBlackhole { tv, movies, .. }
                | ProviderSettings::Pneumatic { tv, movies, .. }
                | ProviderSettings::UsenetDownloadStation { tv, movies, .. }
                | ProviderSettings::NzbVortex { tv, movies, .. } => {
                    client = true;
                    (&mut self.clients, tv.is_some(), movies.is_some())
                }
                ProviderSettings::Nzbget { tv, movies, .. } => {
                    client = true;
                    (&mut self.clients, tv.is_some(), movies.is_some())
                }
                ProviderSettings::Transmission { tv, movies, .. }
                | ProviderSettings::Vuze { tv, movies, .. } => {
                    client = true;
                    (&mut self.clients, tv.is_some(), movies.is_some())
                }
                ProviderSettings::Deluge { tv, movies, .. }
                | ProviderSettings::Rtorrent { tv, movies, .. }
                | ProviderSettings::Downloadstation { tv, movies, .. }
                | ProviderSettings::Freebox { tv, movies, .. }
                | ProviderSettings::Hadouken { tv, movies, .. }
                | ProviderSettings::Tribler { tv, movies, .. }
                | ProviderSettings::Rqbit { tv, movies, .. }
                | ProviderSettings::Flood { tv, movies, .. }
                | ProviderSettings::Aria2 { tv, movies, .. }
                | ProviderSettings::Utorrent { tv, movies, .. } => {
                    client = true;
                    (&mut self.clients, tv.is_some(), movies.is_some())
                }
            };
            selected[0] |= tv;
            selected[1] |= movies;
        }
        if client {
            // The client may already lack a referenced domain, so read references before mutation.
            let mut rows = c
                .query(
                    "SELECT DISTINCT media_type FROM provider_scopes WHERE download_client_id=?",
                    [id],
                )
                .await?;
            while let Some(row) = rows.next().await? {
                match row.get::<String>(0)?.as_str() {
                    "tv" => self.referenced[0] = true,
                    "movies" => self.referenced[1] = true,
                    _ => return Err(corrupt()),
                }
            }
        }
        Ok(())
    }
    async fn mark(self, c: &Connection) -> Result<()> {
        let recorded = |e: crate::health::Error| {
            Error::Plain(e.0, e.1, "Health configuration could not be recorded")
        };
        for (i, domain) in [MediaDomain::Tv, MediaDomain::Movies]
            .into_iter()
            .enumerate()
        {
            // A feed that no client can serve is a finding about the indexer.
            if self.indexers[i] || self.clients[i] {
                crate::health::indexer_configuration_changed(c, domain)
                    .await
                    .map_err(recorded)?;
            }
            if self.indexers[i] || self.referenced[i] {
                crate::health::indexer_client_configuration_changed(c, domain)
                    .await
                    .map_err(recorded)?;
            }
            if self.clients[i] {
                crate::health::provider_configuration_changed(c, domain)
                    .await
                    .map_err(recorded)?;
            }
        }
        Ok(())
    }
    pub(crate) async fn finish(self, c: &Connection) -> std::result::Result<(), &'static str> {
        self.mark(c)
            .await
            .map_err(|_| "provider health configuration could not be recorded")
    }
}
pub(crate) async fn create(
    State(context): State<Context>,
    input: std::result::Result<Json<ProviderInput>, JsonRejection>,
) -> Result<(StatusCode, Json<Provider>)> {
    create_with_options(
        context,
        input.map_err(|_| bad())?.0,
        None,
        TransportPreferences::default(),
    )
    .await
}
fn name_conflict() -> Error {
    Error::Plain(
        StatusCode::CONFLICT,
        "provider_name_conflict",
        "Name: another provider already uses this name",
    )
}

/// Indexers and download clients are picked and reported by name, so each kind keeps its own
/// unique names. Older databases may hold duplicates, which is why storage does not enforce it.
/// V3 checks only the mounted domain: one manager may sync the same name to both
/// applications, and neither application can see the other's entry.
async fn name_available(
    context: &Context,
    conn: &Connection,
    id: &str,
    implementation: &str,
    name: &str,
) -> Result<()> {
    let taken: i64 = conn
        .query(
            "SELECT EXISTS(
                SELECT 1 FROM providers p JOIN provider_implementations i USING(implementation)
                WHERE p.id<>?1 AND trim(p.name)=trim(?3) COLLATE NOCASE
                AND i.kind=(SELECT kind FROM provider_implementations WHERE implementation=?2)
                AND (?4 IS NULL OR EXISTS(
                    SELECT 1 FROM provider_scopes WHERE provider_id=p.id AND media_type=?4
                ))
            )",
            params![
                id,
                implementation,
                name,
                context.mounted_scopes().map(|(media, _)| media)
            ],
        )
        .await?
        .next()
        .await?
        .ok_or_else(bad)?
        .get(0)?;
    if taken != 0 {
        return Err(name_conflict());
    }
    Ok(())
}
pub(crate) async fn create_with_options(
    context: Context,
    input: ProviderInput,
    tags: Option<Vec<i64>>,
    preferences: TransportPreferences,
) -> Result<(StatusCode, Json<Provider>)> {
    validate(&input)?;
    let id = Uuid::new_v4().to_string();
    let secret = credentials(
        &context,
        &id,
        input.settings.implementation(),
        None,
        &input.credentials,
    )?;
    let conn = context.db.connect().await?;
    let tx = conn
        .transaction_with_behavior(libsql::TransactionBehavior::Immediate)
        .await?;
    let http_timeout_seconds = input.resolved_http_timeout_seconds(None);
    let outcome = async {
    name_available(&context, &tx, &id, input.settings.implementation(), &input.name).await?;
    let mut changes = HealthConfigurationChanges::default();
    changes.capture(&tx, &id, None, Some(&input.settings)).await?;
    tx.execute("INSERT INTO providers(id,implementation,name,enabled,priority,revision,settings_version,endpoint,credentials) VALUES(?,?,?,?,?,1,1,?,?)",params![id.clone(),input.settings.implementation(),input.name.clone(),i64::from(input.enabled),i64::from(input.priority),input.settings.endpoint(),secret]).await?;
    write_http_options(&tx, &id, http_timeout_seconds).await?;
    write_scopes(&tx, &id, &input.settings).await?;
    context.save_native_preferences(&tx, &id, &input).await?;
    context.save_mounted(&tx,&id,tags,preferences).await?;
    crate::completed_download_handling::reconcile(&tx, Some(&id), None).await.map_err(|e| Error::Plain(e.0,e.1,"Completed download handling reconciliation failed"))?;
    changes.mark(&tx).await?;
    Ok((StatusCode::CREATED, bounded(read(&tx, &id).await?.0)?))
    }.await;
    let saved = finish(tx, outcome).await?;
    blackhole::create_category_folders(&input.settings).await;
    Ok(saved)
}
pub(crate) async fn update(
    State(context): State<Context>,
    Path(value): Path<String>,
    input: std::result::Result<Json<ProviderUpdate>, JsonRejection>,
) -> Result<Json<Provider>> {
    update_with_options(
        context,
        value,
        input.map_err(|_| bad())?.0,
        None,
        TransportPreferences::default(),
    )
    .await
}
pub(crate) async fn update_with_options(
    context: Context,
    value: String,
    input: ProviderUpdate,
    tags: Option<Vec<i64>>,
    preferences: TransportPreferences,
) -> Result<Json<Provider>> {
    let id = id(value)?;
    validate(&input.config)?;
    if !(1..9007199254740991).contains(&input.revision) {
        return Err(bad());
    }
    let conn = context.db.connect().await?;
    let tx = conn
        .transaction_with_behavior(libsql::TransactionBehavior::Immediate)
        .await?;
    let outcome = async {
    let (old, secret) = read(&tx, &id).await?;
    context.guard_mounted_update(&old, &input.config)?;
    context.guard_mounted_write(&tx, &id, false).await?;
    if old.revision != input.revision
        || old.settings.implementation() != input.config.settings.implementation()
    {
        return Err(conflict());
    }
    // Entries that already share a name stay editable; only a new name has to be free.
    if !old.name.trim_matches(' ').eq_ignore_ascii_case(input.config.name.trim_matches(' ')) {
        name_available(&context, &tx, &id, old.settings.implementation(), &input.config.name).await?;
    }
    let secret = credentials(
        &context,
        &id,
        old.settings.implementation(),
        secret,
        &input.config.credentials,
    )?;
    release_profile_references(&tx,&id,Some(&input.config.settings)).await?;
    let moved = moved_usenet_client(&tx, &old, &input.config.settings).await?;
    if moved {
        release_downloads(&tx, &id, None).await?;
    }
    // Nothing refreshes a library that the client no longer serves.
    for media in ["tv", "movies"] {
        if serves(&old.settings, media)? && !serves(&input.config.settings, media)? {
            release_downloads(&tx, &id, Some(media)).await?;
        }
    }
    let mut changes = HealthConfigurationChanges::default();
    changes.capture(&tx, &id, Some(&old.settings), Some(&input.config.settings)).await?;
    let changed=tx.execute("UPDATE providers SET name=?,enabled=?,priority=?,revision=revision+1,endpoint=?,credentials=? WHERE id=? AND revision=?",params![input.config.name.clone(),i64::from(input.config.enabled),i64::from(input.config.priority),input.config.settings.endpoint(),secret,id.clone(),input.revision]).await?;
    if changed != 1 {
        return Err(conflict());
    }
    if moved {
        tx.execute("INSERT INTO moved_clients(provider_id,revision) SELECT id,revision FROM providers WHERE id=? ON CONFLICT(provider_id) DO UPDATE SET revision=excluded.revision",[id.clone()]).await?;
    }
    write_http_options(
        &tx,
        &id,
        input
            .config
            .resolved_http_timeout_seconds(old.http_timeout_seconds),
    )
    .await?;
    write_scopes(&tx, &id, &input.config.settings).await?;
    context.save_native_preferences(&tx, &id, &input.config).await?;
    context.save_mounted(&tx,&id,tags,preferences).await?;
    if matches!(input.config.credentials, Change::Missing) {
        keep_test(&tx, &id, &old).await?;
    }
    crate::completed_download_handling::reconcile(&tx, Some(&id), None).await.map_err(|e| Error::Plain(e.0,e.1,"Completed download handling reconciliation failed"))?;
    changes.mark(&tx).await?;
    bounded(read(&tx, &id).await?.0)
    }.await;
    let saved = finish(tx, outcome).await?;
    blackhole::create_category_folders(&input.config.settings).await;
    Ok(saved)
}
/// Every edit starts a new revision, and saved tests are bound to one. When the edit left the
/// settings and credentials as they were tested (a rename, a priority, enabling), the last test
/// still describes them: move it to the new revision instead of reporting "never tested".
async fn keep_test(tx: &Connection, id: &str, old: &Provider) -> Result<()> {
    let Some(test) = &old.last_test else {
        return Ok(());
    };
    let (new, _) = read(tx, id).await?;
    let text = |settings: &ProviderSettings| serde_json::to_string(settings).map_err(|_| corrupt());
    if text(&new.settings)? != text(&old.settings)?
        || new.http_timeout_seconds != old.http_timeout_seconds
    {
        return Ok(());
    }
    let status = match test.status {
        TestStatus::Success => "success",
        TestStatus::Failure => "failure",
        TestStatus::NeverTested => return Ok(()),
    };
    tx.execute("INSERT INTO provider_tests(provider_id,config_revision,tested_at,status,error_code) VALUES(?,?,?,?,?) ON CONFLICT(provider_id) DO UPDATE SET config_revision=excluded.config_revision,tested_at=excluded.tested_at,status=excluded.status,error_code=excluded.error_code",params![id,new.revision,test.tested_at,status,test.error_code.clone()]).await?;
    Ok(())
}
#[derive(Serialize, ts_rs::TS)]
pub struct WaitingDownloads {
    /// Downloads of this client that hold a title and are not being imported yet.
    count: i64,
}
async fn waiting_downloads(
    State(context): State<Context>,
    Path(value): Path<String>,
) -> Result<Json<WaitingDownloads>> {
    let id = id(value)?;
    let conn = context.db.connect().await?;
    read_public(&conn, &id).await?;
    let count = crate::commands::failures::waiting(&conn, &id).await?;
    Ok(Json(WaitingDownloads { count }))
}
async fn release_downloads(tx: &Connection, id: &str, media: Option<&str>) -> Result<()> {
    crate::commands::failures::release_client(tx, id, media)
        .await
        .map_err(|status| {
            Error::Plain(
                status,
                "downloads_not_released",
                "The downloads of this client could not be released",
            )
        })
}
fn serves(settings: &ProviderSettings, media: &str) -> Result<bool> {
    let settings = serde_json::to_value(settings).map_err(|_| corrupt())?;
    Ok(!settings[media].is_null())
}
/// A Usenet client numbers its own jobs, so another server can reuse the ID of a tracked one.
/// Torrents keep their hash everywhere, and a watch folder uses the token of the handoff.
async fn moved_usenet_client(
    tx: &Connection,
    old: &Provider,
    new: &ProviderSettings,
) -> Result<bool> {
    Ok(old.settings.endpoint() != new.endpoint()
        && !new.is_blackhole()
        && tx
            .query(
                "SELECT 1 FROM provider_implementations WHERE implementation=? AND kind='download_client' AND protocol='usenet'",
                [old.settings.implementation()],
            )
            .await?
            .next()
            .await?
            .is_some())
}
async fn detail(
    State(context): State<Context>,
    Path(value): Path<String>,
) -> Result<Json<Provider>> {
    let id = id(value)?;
    let conn = context.db.connect().await?;
    let tx = conn.transaction().await?;
    let result = read(&tx, &id).await?.0;
    tx.commit().await?;
    bounded(result)
}
// Bind ?1 to the domain, ?2 to the series or movie ID. The provider alias is p.
pub(crate) fn indexer_tag_filter(media: MediaDomain) -> String {
    let (table, key) = match media {
        MediaDomain::Tv => ("series_tags", "series_id"),
        MediaDomain::Movies => ("movie_tags", "movie_id"),
    };
    format!(
        "(NOT EXISTS(SELECT 1 FROM provider_scope_tags WHERE provider_id=p.id AND media_type=?1)
        OR EXISTS(SELECT 1 FROM provider_scope_tags pt JOIN {table} t ON t.tag_id=pt.tag_id
            WHERE pt.provider_id=p.id AND pt.media_type=?1 AND t.{key}=?2))"
    )
}

pub(crate) async fn indexer_matches_owner(
    c: &Connection,
    indexer: uuid::Uuid,
    media: MediaDomain,
    owner: i64,
) -> libsql::Result<bool> {
    let filter = indexer_tag_filter(media);
    Ok(c.query(
        &format!("SELECT 1 FROM (SELECT ?3 AS id) p WHERE {filter}"),
        params![crate::search::domain(media), owner, indexer.to_string()],
    )
    .await?
    .next()
    .await?
    .is_some())
}

pub(crate) async fn search_owner(
    c: &Connection,
    media: MediaDomain,
    target: i64,
) -> libsql::Result<Option<i64>> {
    let sql = match media {
        MediaDomain::Tv => "SELECT series_id FROM episodes WHERE id=?",
        MediaDomain::Movies => "SELECT id FROM movies WHERE id=?",
    };
    c.query(sql, [target])
        .await?
        .next()
        .await?
        .map(|row| row.get(0))
        .transpose()
}

async fn list(
    State(context): State<Context>,
    query: std::result::Result<Query<ProviderQuery>, QueryRejection>,
) -> Result<Json<ApiPage<Provider>>> {
    let query = query.map_err(|_| bad())?.0;
    if !(1..=100).contains(&query.limit) {
        return Err(bad());
    }
    let domain = query.media_type.map(|d| match d {
        MediaDomain::Tv => "tv",
        MediaDomain::Movies => "movies",
    });
    let conn = context.db.connect().await?;
    let tx = conn.transaction().await?;
    let (owner, tags) = match (query.media_type, query.search_target_id) {
        (Some(media), Some(id)) if id > 0 => (
            Some(search_owner(&tx, media, id).await?.ok_or_else(bad)?),
            indexer_tag_filter(media),
        ),
        (_, Some(_)) => return Err(bad()),
        (_, None) => (None, "?2 IS NULL".to_owned()),
    };
    let kind_filter = query.kind.map(|k| match k {
        administration::ProviderKind::Indexer => "indexer",
        administration::ProviderKind::DownloadClient => "download_client",
    });
    let filter = format!("FROM providers p WHERE {tags} AND
        (?1 IS NULL OR EXISTS(SELECT 1 FROM provider_scopes s WHERE s.provider_id=p.id AND s.media_type=?1))
        AND (?3=0 OR (p.enabled=1 AND p.implementation IN
            (SELECT implementation FROM provider_implementations WHERE kind='download_client')))
        AND (?4 IS NULL OR p.implementation IN
            (SELECT implementation FROM provider_implementations WHERE kind=?4))");
    let clients = i64::from(query.enabled_clients);
    let total = tx
        .query(
            &format!("SELECT count(*) {filter}"),
            params![domain, owner, clients, kind_filter],
        )
        .await?
        .next()
        .await?
        .ok_or_else(corrupt)?
        .get(0)?;
    let mut rows = tx
        .query(
            &format!("SELECT p.id {filter} ORDER BY p.priority,p.name,p.id LIMIT ? OFFSET ?"),
            params![
                domain,
                owner,
                clients,
                kind_filter,
                i64::from(query.limit),
                i64::from(query.offset)
            ],
        )
        .await?;
    let mut items = Vec::new();
    while let Some(row) = rows.next().await? {
        items.push(read(&tx, &row.get::<String>(0)?).await?.0);
    }
    tx.commit().await?;
    bounded(ApiPage {
        items,
        total,
        limit: query.limit,
        offset: query.offset,
    })
}
async fn release_profile_references(
    c: &Connection,
    id: &str,
    settings: Option<&ProviderSettings>,
) -> Result<()> {
    crate::release_profiles::provider_scopes_allowed(c, id, settings)
        .await
        .map_err(|error| {
            if error.code() == "provider_in_use" {
                Error::Plain(
                    StatusCode::CONFLICT,
                    "provider_in_use",
                    "Unassign release profiles before removing this provider scope",
                )
            } else {
                Error::Plain(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "release_profile_storage_error",
                    "Release profile references could not be checked",
                )
            }
        })
}
async fn delete(
    State(context): State<Context>,
    Path(value): Path<String>,
    query: std::result::Result<Query<ProviderRevision>, QueryRejection>,
) -> Result<StatusCode> {
    let id = id(value)?;
    let revision = query.map_err(|_| bad())?.0.revision;
    let conn = context.db.connect().await?;
    let tx = conn
        .transaction_with_behavior(libsql::TransactionBehavior::Immediate)
        .await?;
    let outcome = async {
        let (old, secret) = read(&tx, &id).await?;
        if old.revision != revision {
            return Err(conflict());
        }
        credentials(
            &context,
            &id,
            old.settings.implementation(),
            secret,
            &Change::Null,
        )?;
        release_profile_references(&tx, &id, None).await?;
        release_downloads(&tx, &id, None).await?;
        let mut changes = HealthConfigurationChanges::default();
        changes.capture(&tx, &id, Some(&old.settings), None).await?;
        if tx
            .execute(
                "DELETE FROM providers WHERE id=? AND revision=?",
                params![id, revision],
            )
            .await?
            != 1
        {
            return Err(conflict());
        }
        crate::completed_download_handling::reconcile_pending(&tx)
            .await
            .map_err(|e| {
                Error::Plain(
                    e.0,
                    e.1,
                    "Completed download handling reconciliation failed",
                )
            })?;
        changes.mark(&tx).await?;
        Ok(StatusCode::NO_CONTENT)
    }
    .await;
    finish(tx, outcome).await
}
// Bound serialization too, so future configuration fields cannot silently expand responses.
fn bounded<T: Serialize>(value: T) -> Result<Json<T>> {
    const MAX_RESPONSE_BYTES: usize = 1024 * 1024;
    if serde_json::to_vec(&value).map_err(|_| corrupt())?.len() > MAX_RESPONSE_BYTES {
        return Err(Error::Plain(
            StatusCode::INTERNAL_SERVER_ERROR,
            "provider_response_too_large",
            "Provider response exceeds the size limit",
        ));
    }
    Ok(Json(value))
}
async fn finish<T>(tx: libsql::Transaction, outcome: Result<T>) -> Result<T> {
    match outcome {
        Ok(value) => {
            tx.commit().await?;
            Ok(value)
        }
        Err(error) => {
            tx.rollback().await?;
            Err(error)
        }
    }
}

fn unsupported_operation() -> Error {
    Error::Plain(
        StatusCode::UNPROCESSABLE_ENTITY,
        "unsupported",
        "Provider does not support this operation",
    )
}
async fn network_snapshot(context: &Context, id: &str) -> Result<(Provider, Option<Credentials>)> {
    let conn = context.db.connect().await?;
    let tx = conn.transaction().await?;
    let (provider, bytes) = read(&tx, id).await?;
    tx.commit().await?;
    let credentials = unlock(context, &provider, bytes)?;
    Ok((provider, credentials))
}
fn unlock(
    context: &Context,
    provider: &Provider,
    bytes: Option<Vec<u8>>,
) -> Result<Option<Credentials>> {
    let credentials = bytes
        .map(|bytes| {
            context
                .key
                .as_ref()
                .ok_or_else(locked)?
                .open(
                    &provider.id.to_string(),
                    provider.settings.implementation(),
                    &bytes,
                )
                .map_err(|_| locked())
        })
        .transpose()?;
    if credentials
        .as_ref()
        .is_some_and(|c| !c.valid(provider.settings.implementation()))
    {
        return Err(locked());
    }
    Ok(credentials)
}

fn http_error(error: http::HttpError) -> (Error, &'static str) {
    use http::HttpError as H;
    match error {
        H::InvalidRequest => (bad(), "invalid_request"),
        H::LocalUnavailable { timeout } => {
            http_error(if timeout { H::Timeout } else { H::Transport })
        }
        H::Authentication => (
            Error::Plain(
                StatusCode::BAD_GATEWAY,
                "authentication",
                "Provider rejected authentication",
            ),
            "authentication",
        ),
        H::CloudflareChallenge => (
            Error::Plain(
                StatusCode::BAD_GATEWAY,
                "cloudflare_challenge",
                "Provider request was blocked by a Cloudflare challenge",
            ),
            "cloudflare_challenge",
        ),
        H::RateLimited {
            retry_after_seconds,
        } => (
            Error::RateLimited(retry_after_seconds.unwrap_or(60)),
            "rate_limited",
        ),
        H::Busy => (
            Error::Plain(
                StatusCode::TOO_MANY_REQUESTS,
                "provider_busy",
                "Provider operation capacity is busy; retry later",
            ),
            "rate_limited",
        ),
        H::Timeout => (
            Error::Plain(
                StatusCode::GATEWAY_TIMEOUT,
                "timeout",
                "Provider operation timed out",
            ),
            "timeout",
        ),
        H::Redirect => (
            Error::Plain(
                StatusCode::BAD_GATEWAY,
                "redirect_rejected",
                "Provider redirect was rejected",
            ),
            "redirect_rejected",
        ),
        H::ResponseTooLarge => (
            Error::Plain(
                StatusCode::BAD_GATEWAY,
                "response_too_large",
                "Provider response exceeds the size limit",
            ),
            "response_too_large",
        ),
        H::InvalidResponse => (
            Error::Plain(
                StatusCode::BAD_GATEWAY,
                "invalid_response",
                "Provider response is invalid",
            ),
            "invalid_response",
        ),
        H::Transport => (
            Error::Plain(
                StatusCode::BAD_GATEWAY,
                "transport_error",
                "Provider connection failed",
            ),
            "transport_error",
        ),
    }
}
fn indexer_error(
    error: indexer::IndexerError,
    operation: &http::HttpOperation<'_>,
) -> (Error, &'static str) {
    use indexer::IndexerError as I;
    match error {
        I::InvalidRequest => (bad(), "invalid_request"),
        I::Unsupported => (
            Error::Plain(
                StatusCode::UNPROCESSABLE_ENTITY,
                "unsupported",
                "Provider does not support the requested scope or search",
            ),
            "unsupported",
        ),
        I::Authentication => http_error(http::HttpError::Authentication),
        I::RateLimited {
            retry_after_seconds,
        } => http_error(operation.rate_limit(retry_after_seconds)),
        I::TooManyItems => (
            Error::Plain(
                StatusCode::BAD_GATEWAY,
                "response_too_large",
                "Indexer response exceeds the 500-item limit",
            ),
            "response_too_large",
        ),
        I::InvalidResponse => http_error(http::HttpError::InvalidResponse),
        I::Transport(error) => http_error(error),
    }
}
async fn current_revision(db: &Database, provider: &Provider) -> Result<()> {
    check_dispatch_revision(db, provider, None).await
}

async fn check_dispatch_revision(
    db: &Database,
    provider: &Provider,
    indexer: Option<(Uuid, i64)>,
) -> Result<()> {
    let conn = db.connect().await?;
    if conn
        .query(
            "SELECT 1 FROM providers WHERE id=?1 AND revision=?2 AND enabled=?3 AND
             (?4 IS NULL OR EXISTS(SELECT 1 FROM providers WHERE id=?4 AND revision=?5 AND enabled=1))",
            params![provider.id.to_string(), provider.revision,i64::from(provider.enabled),indexer.map(|i|i.0.to_string()),indexer.map(|i|i.1)],
        )
        .await?
        .next()
        .await?
        .is_none()
    {
        return Err(conflict());
    }
    Ok(())
}
/// Durable evidence that the add for `receipt` was reached, so its adapter had just found the
/// download absent. Repeated sends within one add keep the first row.
async fn journal_add_dispatch(db: &Database, provider: &Provider, receipt: Uuid) -> Result<()> {
    db.connect()
        .await?
        .execute(
            "INSERT INTO rss_add_dispatches(candidate_id,client_id,client_revision,dispatched_at)
             VALUES(?,?,?,unixepoch()) ON CONFLICT(candidate_id) DO NOTHING",
            params![
                receipt.to_string(),
                provider.id.to_string(),
                provider.revision
            ],
        )
        .await?;
    Ok(())
}
fn scoped_indexer_observations(
    settings: &ProviderSettings,
    observation: Option<indexer_backoff::Observation>,
    failed_domain: Option<MediaDomain>,
) -> Vec<(MediaDomain, indexer_backoff::Observation)> {
    let Some(obs) = observation else {
        return Vec::new();
    };
    [MediaDomain::Tv, MediaDomain::Movies]
        .into_iter()
        .filter(|&media| {
            indexer_backoff::has_scope(settings, media)
                && failed_domain.is_none_or(|domain| domain == media)
        })
        .map(|media| (media, obs))
        .collect()
}

async fn record_test(
    db: &Database,
    provider: &Provider,
    partial: bool,
    code: Option<&'static str>,
    indexer_observations: Vec<(MediaDomain, indexer_backoff::Observation)>,
    client_observation: Option<backoff::Observation>,
    grace_elapsed: bool,
) -> Result<i64> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|_| corrupt())?
        .as_secs();
    let tested_at = i64::try_from(now).map_err(|_| corrupt())?;
    // provider_tests has one row per physical transport. A scoped probe cannot
    // establish (or overwrite) the result of a full native test, but still persists
    // durable backoff observations for the domain(s) it actually tested.
    if partial {
        if indexer_observations.is_empty() {
            current_revision(db, provider).await?;
            return Ok(tested_at);
        }
        let conn = db.connect().await?;
        let tx = conn
            .transaction_with_behavior(libsql::TransactionBehavior::Immediate)
            .await?;
        let exists = tx
            .query(
                "SELECT 1 FROM providers WHERE id=? AND revision=?",
                params![provider.id.to_string(), provider.revision],
            )
            .await?
            .next()
            .await?
            .is_some();
        if !exists {
            return Err(conflict());
        }
        for (media, observation) in indexer_observations {
            if indexer_backoff::has_scope(&provider.settings, media) {
                indexer_backoff::apply(&tx, provider, media, Some(observation), tested_at).await?;
            }
        }
        tx.commit().await?;
        return Ok(tested_at);
    }
    let conn = db.connect().await?;
    let status = if code.is_none() { "success" } else { "failure" };
    let tx = conn
        .transaction_with_behavior(libsql::TransactionBehavior::Immediate)
        .await?;
    let previous = tx.query("SELECT status,error_code FROM provider_tests WHERE provider_id=? AND config_revision=?", params![provider.id.to_string(),provider.revision]).await?.next().await?
        .map(|row| -> Result<(String,Option<String>)> { Ok((row.get(0)?,row.get(1)?)) }).transpose()?;
    let changed=tx.execute("INSERT INTO provider_tests(provider_id,config_revision,tested_at,status,error_code) SELECT id,revision,?,?,? FROM providers WHERE id=? AND revision=? ON CONFLICT(provider_id) DO UPDATE SET config_revision=excluded.config_revision,tested_at=excluded.tested_at,status=excluded.status,error_code=excluded.error_code",params![tested_at,status,code,provider.id.to_string(),provider.revision]).await?;
    if changed != 1 {
        return Err(conflict());
    }
    let different = previous
        .as_ref()
        .is_none_or(|(old_status, old_code)| old_status != status || old_code.as_deref() != code);
    if different {
        for domain in provider.settings.client_domains() {
            crate::health::communication_status_changed(&tx, domain)
                .await
                .map_err(|e| Error::Plain(e.0, e.1, "Health observation could not be recorded"))?;
        }
    }
    for (media, observation) in indexer_observations {
        if indexer_backoff::has_scope(&provider.settings, media) {
            indexer_backoff::apply(&tx, provider, media, Some(observation), tested_at).await?;
        }
    }
    if let Some(observation) = client_observation {
        for domain in provider.settings.client_domains() {
            backoff::apply(
                &tx,
                &provider.id.to_string(),
                provider.revision,
                domain,
                observation,
                tested_at,
                grace_elapsed,
            )
            .await?;
        }
    }
    tx.commit().await?;
    eprintln!(
        "{}",
        serde_json::json!({"level":if code.is_none(){"INFO"}else{"ERROR"},"event":"provider_test_completed","provider_id":provider.id,"revision":provider.revision,"result":status,"error_code":code,"correlation_id":Uuid::new_v4()})
    );
    let target = if provider.settings.is_download_client() {
        "hrrdarr::providers::download"
    } else {
        "hrrdarr::providers::indexer"
    };
    if let Some(err_code) = code {
        tracing::error!(
            target: "hrrdarr::providers",
            component = target,
            method = "provider_test",
            provider_id = %provider.id,
            error_code = err_code,
            exception = err_code,
            "provider test failed"
        );
    } else {
        tracing::info!(
            target: "hrrdarr::providers",
            component = target,
            method = "provider_test",
            provider_id = %provider.id,
            result = status,
            "provider test succeeded"
        );
    }
    Ok(tested_at)
}
async fn test(
    State(context): State<Context>,
    Path(value): Path<String>,
) -> Result<Json<ProviderTestResult>> {
    let id = id(value)?;
    let (provider, credentials) = network_snapshot(&context, &id).await?;
    run_test(&context, provider, credentials).await
}
async fn probe(
    operation: &http::HttpOperation<'_>,
    settings: &ProviderSettings,
    credentials: &Option<Credentials>,
) -> std::result::Result<ProviderTestOutcome, (Error, &'static str)> {
    if credentials.is_none() && settings.requires_credentials() {
        return Err((credentials_required(), "invalid_request"));
    }
    if settings.is_blackhole() {
        blackhole::test(settings)
            .await
            .map(ProviderTestOutcome::WatchFolder)
            .map_err(qbit_error)
    } else if matches!(settings, ProviderSettings::Sabnzbd { .. }) {
        sabnzbd::test_connection(operation, settings, credentials.as_ref())
            .await
            .map(ProviderTestOutcome::UsenetClient)
            .map_err(sab_test_error)
    } else if matches!(settings, ProviderSettings::Nzbget { .. }) {
        nzbget::test_connection(operation, settings, credentials.as_ref())
            .await
            .map(ProviderTestOutcome::NzbgetClient)
            .map_err(nzbget_test_error)
    } else if matches!(settings, ProviderSettings::NzbVortex { .. }) {
        nzbvortex::test_connection(operation, settings, credentials.as_ref())
            .await
            .map(ProviderTestOutcome::NzbVortexClient)
            .map_err(qbit_error)
    } else if matches!(settings, ProviderSettings::UsenetDownloadStation { .. }) {
        usenet_downloadstation::test_connection(operation, settings, credentials.as_ref())
            .await
            .map(ProviderTestOutcome::LabelClient)
            .map_err(label_test_error)
    } else if settings.is_label_torrent() {
        label_client::test_connection(operation, settings, credentials.as_ref())
            .await
            .map(ProviderTestOutcome::LabelClient)
            .map_err(label_test_error)
    } else if matches!(
        settings,
        ProviderSettings::Transmission { .. } | ProviderSettings::Vuze { .. }
    ) {
        transmission::test_connection(operation, settings, credentials.as_ref())
            .await
            .map(ProviderTestOutcome::TorrentClient)
            .map_err(transmission_test_error)
    } else if matches!(settings, ProviderSettings::Qbittorrent { .. }) {
        qbittorrent::test_connection(operation, settings, credentials.as_ref())
            .await
            .map(ProviderTestOutcome::DownloadClient)
            .map_err(qbit_error)
    } else if settings.is_feed_like() {
        indexer::test_feed(
            operation,
            settings,
            &IndexerAccess::from_credentials(credentials),
        )
        .await
        .map(ProviderTestOutcome::Feed)
        .map_err(|e| indexer_error(e, operation))
    } else {
        indexer::test(
            operation,
            settings,
            &IndexerAccess::from_credentials(credentials),
        )
        .await
        .map(ProviderTestOutcome::Indexer)
        .map_err(|e| indexer_error(e, operation))
    }
}
async fn unresolved_folders(
    db: &Database,
    settings: &ProviderSettings,
    result: &ProviderTestOutcome,
) -> Result<Vec<(MediaDomain, Option<String>)>> {
    let folders = match result {
        ProviderTestOutcome::DownloadClient(test) => &test.folders,
        ProviderTestOutcome::UsenetClient(test) => &test.folders,
        ProviderTestOutcome::NzbgetClient(test) => &test.folders,
        _ => return Ok(Vec::new()),
    };
    let endpoint = url::Url::parse(settings.endpoint()).map_err(|_| bad())?;
    let host =
        crate::remote_paths::host(endpoint.host_str().ok_or_else(bad)?).map_err(|_| bad())?;
    let mut warnings = Vec::new();
    for (domain, folder) in folders {
        if let Some(path) = folder {
            let input = crate::remote_paths::ResolveInput {
                host: host.clone(),
                path: path.clone(),
                direction: crate::remote_paths::Direction::RemoteToLocal,
            };
            let mapped = crate::remote_paths::resolve(&*db.connect().await?, *domain, input).await;
            if let Ok(mapped) = mapped
                && (mapped.mapping_id.is_some() || crate::remote_paths::loopback(&host))
                && let Some(local) = local_download_root(&mapped.output)
                && crate::health::accessible_output(local).await
            {
                continue;
            }
        }
        warnings.push((*domain, folder.clone()));
    }
    Ok(warnings)
}

async fn run_test(
    context: &Context,
    mut provider: Provider,
    credentials: Option<Credentials>,
) -> Result<Json<ProviderTestResult>> {
    let transport = context
        .transport
        .as_ref()
        .as_ref()
        .map_err(|e| http_error(*e).0)?;
    let partial = context.limit_probe(&mut provider.settings)?;
    let is_indexer = !provider.settings.is_download_client();
    let mut operation = if is_indexer {
        transport.indexer_operation(provider.id)
    } else {
        transport.operation(provider.id)
    }
    .map_err(|e| http_error(e).0)?
    .with_timeout(provider.http_timeout());
    operation.guard_revision(&context.db, &provider, None);
    let work = async {
        let (result, observation, client_observation) =
            if matches!(provider.settings, ProviderSettings::Torrentrss { .. }) {
                // A feed has no capability document: every configured scope is fetched and parsed.
                // Its failures feed the shared durable indexer backoff like Torznab/Newznab and trackers.
                let scoped = indexer::test_feed_with_scope(
                    &operation,
                    &provider.settings,
                    &IndexerAccess::from_credentials(&credentials),
                )
                .await;
                let (result, observations) = match scoped {
                    Ok(test) => {
                        let obs = scoped_indexer_observations(
                            &provider.settings,
                            Some(indexer_backoff::Observation::Success),
                            None,
                        );
                        (Ok(test), obs)
                    }
                    Err((error, succeeded, failed_domain)) => {
                        let mut obs: Vec<_> = succeeded
                            .into_iter()
                            .map(|d| (d, indexer_backoff::Observation::Success))
                            .collect();
                        let res: std::result::Result<indexer::FeedTest, _> = Err(error);
                        obs.extend(scoped_indexer_observations(
                            &provider.settings,
                            indexer_backoff::observation(&res),
                            failed_domain,
                        ));
                        (res, obs)
                    }
                };
                (
                    result
                        .map(ProviderTestOutcome::Feed)
                        .map_err(|error| indexer_error(error, &operation)),
                    observations,
                    None,
                )
            } else if provider.settings.tracker_parts().is_some() {
                // A tracker has no capability document: each configured scope is fetched and parsed.
                // Its failures feed the shared durable indexer backoff like Torznab/Newznab.
                let scoped = indexer::test_tracker_with_scope(
                    &operation,
                    &provider.settings,
                    &IndexerAccess::from_credentials(&credentials),
                )
                .await;
                let failed_domain = scoped.as_ref().err().and_then(|(_, domain)| *domain);
                let result = scoped.map_err(|(error, _)| error);
                let observations = scoped_indexer_observations(
                    &provider.settings,
                    indexer_backoff::observation(&result),
                    failed_domain,
                );
                (
                    result
                        .map(ProviderTestOutcome::Feed)
                        .map_err(|error| indexer_error(error, &operation)),
                    observations,
                    None,
                )
            } else if is_indexer {
                let scoped = indexer::test_with_scope(
                    &operation,
                    &provider.settings,
                    &IndexerAccess::from_credentials(&credentials),
                )
                .await;
                let failed_domain = scoped.as_ref().err().and_then(|(_, domain)| *domain);
                let result = scoped.map_err(|(error, _)| error);
                let observations = scoped_indexer_observations(
                    &provider.settings,
                    indexer_backoff::observation(&result),
                    failed_domain,
                );
                (
                    result
                        .map(ProviderTestOutcome::Indexer)
                        .map_err(|error| indexer_error(error, &operation)),
                    observations,
                    None,
                )
            } else if matches!(provider.settings, ProviderSettings::Nzbget { .. }) {
                let result =
                    nzbget::test_connection(&operation, &provider.settings, credentials.as_ref())
                        .await;
                let observation = match result.as_ref() {
                    Ok(_) => Some(backoff::Observation::Success),
                    Err(failure)
                        if communication_error(failure.error)
                            == CommunicationProbeError::RemoteFailure =>
                    {
                        Some(backoff::Observation::Failure)
                    }
                    Err(_) => None,
                };
                (
                    result
                        .map(ProviderTestOutcome::NzbgetClient)
                        .map_err(nzbget_test_error),
                    Vec::new(),
                    observation,
                )
            } else if provider.settings.is_blackhole() {
                let result = blackhole::test(&provider.settings).await;
                let observation = if result.is_ok() {
                    backoff::Observation::Success
                } else {
                    backoff::Observation::Failure
                };
                (
                    result
                        .map(ProviderTestOutcome::WatchFolder)
                        .map_err(qbit_error),
                    Vec::new(),
                    Some(observation),
                )
            } else if provider.settings.is_label_torrent() {
                let result = label_client::test_connection(
                    &operation,
                    &provider.settings,
                    credentials.as_ref(),
                )
                .await;
                let observation = match result.as_ref() {
                    Ok(_) => Some(backoff::Observation::Success),
                    Err(failure)
                        if communication_error(failure.error)
                            == CommunicationProbeError::RemoteFailure =>
                    {
                        Some(backoff::Observation::Failure)
                    }
                    Err(_) => None,
                };
                (
                    result
                        .map(ProviderTestOutcome::LabelClient)
                        .map_err(label_test_error),
                    Vec::new(),
                    observation,
                )
            } else if matches!(provider.settings, ProviderSettings::NzbVortex { .. }) {
                let result = nzbvortex::test_connection(
                    &operation,
                    &provider.settings,
                    credentials.as_ref(),
                )
                .await;
                let observation = match result.as_ref() {
                    Ok(_) => Some(backoff::Observation::Success),
                    Err(failure)
                        if communication_error(*failure)
                            == CommunicationProbeError::RemoteFailure =>
                    {
                        Some(backoff::Observation::Failure)
                    }
                    Err(_) => None,
                };
                (
                    result
                        .map(ProviderTestOutcome::NzbVortexClient)
                        .map_err(qbit_error),
                    Vec::new(),
                    observation,
                )
            } else if matches!(
                provider.settings,
                ProviderSettings::UsenetDownloadStation { .. }
            ) {
                let result = usenet_downloadstation::test_connection(
                    &operation,
                    &provider.settings,
                    credentials.as_ref(),
                )
                .await;
                let observation = match result.as_ref() {
                    Ok(_) => Some(backoff::Observation::Success),
                    Err(failure)
                        if communication_error(failure.error)
                            == CommunicationProbeError::RemoteFailure =>
                    {
                        Some(backoff::Observation::Failure)
                    }
                    Err(_) => None,
                };
                (
                    result
                        .map(ProviderTestOutcome::LabelClient)
                        .map_err(label_test_error),
                    Vec::new(),
                    observation,
                )
            } else if matches!(
                provider.settings,
                ProviderSettings::Transmission { .. } | ProviderSettings::Vuze { .. }
            ) {
                let result = transmission::test_connection(
                    &operation,
                    &provider.settings,
                    credentials.as_ref(),
                )
                .await;
                let observation = match result.as_ref() {
                    Ok(_) => Some(backoff::Observation::Success),
                    Err(failure)
                        if communication_error(failure.error)
                            == CommunicationProbeError::RemoteFailure =>
                    {
                        Some(backoff::Observation::Failure)
                    }
                    Err(_) => None,
                };
                (
                    result
                        .map(ProviderTestOutcome::TorrentClient)
                        .map_err(transmission_test_error),
                    Vec::new(),
                    observation,
                )
            } else if matches!(provider.settings, ProviderSettings::Sabnzbd { .. }) {
                let result =
                    sabnzbd::test_connection(&operation, &provider.settings, credentials.as_ref())
                        .await;
                let observation = match result.as_ref() {
                    Ok(_) => Some(backoff::Observation::Success),
                    Err(failure)
                        if communication_error(failure.error)
                            == CommunicationProbeError::RemoteFailure =>
                    {
                        Some(backoff::Observation::Failure)
                    }
                    Err(_) => None,
                };
                (
                    result
                        .map(ProviderTestOutcome::UsenetClient)
                        .map_err(sab_test_error),
                    Vec::new(),
                    observation,
                )
            } else {
                let result = qbittorrent::test_connection(
                    &operation,
                    &provider.settings,
                    credentials.as_ref(),
                )
                .await;
                let observation = match result.as_ref() {
                    Ok(_) => Some(backoff::Observation::Success),
                    Err(error)
                        if communication_error(*error)
                            == CommunicationProbeError::RemoteFailure =>
                    {
                        Some(backoff::Observation::Failure)
                    }
                    Err(_) => None,
                };
                (
                    result
                        .map(ProviderTestOutcome::DownloadClient)
                        .map_err(qbit_error),
                    Vec::new(),
                    observation,
                )
            };
        operation.ensure_active().map_err(|e| http_error(e).0)?;
        match result {
            Ok(result) => {
                let unresolved_folders =
                    unresolved_folders(&context.db, &provider.settings, &result).await?;
                let tested_at = record_test(
                    &context.db,
                    &provider,
                    partial,
                    None,
                    observation,
                    client_observation,
                    context.backoff_started.elapsed() >= backoff::STARTUP_GRACE,
                )
                .await?;
                bounded(ProviderTestResult {
                    unresolved_folders,
                    provider_id: provider.id,
                    revision: provider.revision,
                    tested_at,
                    result,
                })
            }
            Err(error) => {
                let (error, code) = error;
                record_test(
                    &context.db,
                    &provider,
                    partial,
                    Some(code),
                    observation,
                    client_observation,
                    context.backoff_started.elapsed() >= backoff::STARTUP_GRACE,
                )
                .await?;
                Err(error)
            }
        }
    };
    tokio::time::timeout_at(operation.deadline(), work)
        .await
        .map_err(|_| http_error(http::HttpError::Timeout).0)?
}
async fn search(
    State(context): State<Context>,
    Path(value): Path<String>,
    input: std::result::Result<Json<indexer::IndexerSearch>, JsonRejection>,
) -> Result<Json<ProviderSearchResult>> {
    let id = id(value)?;
    let input = input.map_err(|_| bad())?.0;
    let (provider, credentials) = network_snapshot(&context, &id).await?;
    if provider.settings.is_download_client() {
        return Err(unsupported_operation());
    }
    let intent = match &input {
        indexer::IndexerSearch::Rss { .. } => IndexerOperation::Rss,
        _ => IndexerOperation::Interactive,
    };
    if !request_policy(&provider, intent, &input) {
        return Err(Error::Plain(
            StatusCode::CONFLICT,
            "provider_unavailable",
            "Provider operation is disabled or out of scope",
        ));
    }
    let transport = context
        .transport
        .as_ref()
        .as_ref()
        .map_err(|e| http_error(*e).0)?;
    let mut operation = transport
        .indexer_operation(provider.id)
        .map_err(|e| http_error(e).0)?
        .with_timeout(provider.http_timeout());
    operation.guard_revision(&context.db, &provider, None);
    let work = async {
        indexer_backoff::admit(&context.db, &provider, indexer_backoff::domain(&input)).await?;
        let result = indexer::search(
            &operation,
            &provider.settings,
            &IndexerAccess::from_credentials(&credentials),
            &input,
        )
        .await;
        operation.ensure_active().map_err(|e| http_error(e).0)?;
        current_revision(&context.db, &provider).await?;
        indexer_backoff::record(
            &context.db,
            &provider,
            indexer_backoff::domain(&input),
            indexer_backoff::observation(&result),
        )
        .await?;
        bounded(ProviderSearchResult {
            provider_id: provider.id,
            revision: provider.revision,
            page: result.map_err(|e| indexer_error(e, &operation).0)?,
        })
    };
    tokio::time::timeout_at(operation.deadline(), work)
        .await
        .map_err(|_| http_error(http::HttpError::Timeout).0)?
}

/// Usenet test problems keep the stored static code set while giving an actionable message.
fn sab_test_error(failure: sabnzbd::SabTestFailure) -> (Error, &'static str) {
    use sabnzbd::SabnzbdProblem as P;
    let (code, message) = match failure.problem {
        None => return qbit_error(failure.error),
        Some(P::CategoryMissing) => (
            "sabnzbd_category_missing",
            "A configured SABnzbd category does not exist; create it in SABnzbd",
        ),
        Some(P::JobFoldersDisabled) => (
            "sabnzbd_job_folders_disabled",
            "A configured SABnzbd category does not create job folders; enable them",
        ),
        Some(P::SortingEnabled) => (
            "sabnzbd_sorting_enabled",
            "SABnzbd sorting applies to a configured category; disable it so imports find completed files",
        ),
    };
    (
        Error::Plain(StatusCode::UNPROCESSABLE_ENTITY, code, message),
        "unsupported",
    )
}
/// NZBGet test problems keep the stored static code set while giving an actionable message.
fn nzbget_test_error(failure: nzbget::NzbgetTestFailure) -> (Error, &'static str) {
    use nzbget::NzbgetProblem as P;
    let (code, message) = match failure.problem {
        None => return qbit_error(failure.error),
        Some(P::CategoryMissing) => (
            "nzbget_category_missing",
            "A configured NZBGet category does not exist; create it in NZBGet",
        ),
        Some(P::KeepHistoryZero) => (
            "nzbget_keep_history_zero",
            "NZBGet KeepHistory is 0; completed downloads vanish before they can be imported",
        ),
        Some(P::KeepHistoryOverMax) => (
            "nzbget_keep_history_over_max",
            "NZBGet KeepHistory exceeds 25000 days; lower it",
        ),
    };
    (
        Error::Plain(StatusCode::UNPROCESSABLE_ENTITY, code, message),
        "unsupported",
    )
}
/// Label-client test problems keep the stored static code set while giving an actionable message.
fn label_test_error(failure: label_client::LabelTestFailure) -> (Error, &'static str) {
    use label_client::LabelProblem as P;
    let (code, message) = match failure.problem {
        None => return qbit_error(failure.error),
        Some(P::LabelsUnavailable) => (
            "label_plugin_unavailable",
            "The client cannot hold labels; enable its Label plugin so TV and movies stay isolated",
        ),
    };
    (
        Error::Plain(StatusCode::UNPROCESSABLE_ENTITY, code, message),
        "unsupported",
    )
}
/// Transmission test problems keep the stored static code set while giving an actionable message.
fn transmission_test_error(
    failure: transmission::TransmissionTestFailure,
) -> (Error, &'static str) {
    use transmission::TransmissionProblem as P;
    let (code, message) = match failure.problem {
        None => return qbit_error(failure.error),
        Some(P::DownloadDirInvalid) => (
            "transmission_download_dir_invalid",
            "A category scope needs Transmission's download directory, which is missing or not an absolute path",
        ),
        Some(P::DomainsOverlap) => (
            "transmission_domains_overlap",
            "TV and movie download locations overlap on this Transmission client; use separate categories or directories",
        ),
    };
    (
        Error::Plain(StatusCode::UNPROCESSABLE_ENTITY, code, message),
        "unsupported",
    )
}
fn qbit_error(error: qbittorrent::QbitError) -> (Error, &'static str) {
    use qbittorrent::QbitError as Q;
    match error {
        Q::Http(e) => http_error(e),
        Q::InvalidRequest | Q::ScopeConflict => (bad(), "invalid_request"),
        Q::UnsafeRetention => (
            Error::Plain(
                StatusCode::UNPROCESSABLE_ENTITY,
                "unsafe_retention",
                "Client is configured to remove downloads before completed download handling can retain them",
            ),
            "unsupported",
        ),
        Q::UnsupportedVersion | Q::UnsupportedFeature => (
            Error::Plain(
                StatusCode::UNPROCESSABLE_ENTITY,
                "unsupported",
                "Client does not support the requested operation",
            ),
            "unsupported",
        ),
        Q::NotFound => (
            Error::Plain(
                StatusCode::NOT_FOUND,
                "not_found",
                "Download was not found in the requested scope",
            ),
            "invalid_request",
        ),
        Q::InvalidResponse | Q::Rejected | Q::MutationUnknown => {
            http_error(http::HttpError::InvalidResponse)
        }
        // A 502, so a refresh keeps its last snapshot and recovers once the folder is back.
        Q::Folder(problem) => {
            let (code, message) = problem.describe();
            (
                Error::Plain(StatusCode::BAD_GATEWAY, code, message),
                "transport_error",
            )
        }
        // Retryable (a 502 maps to `refresh_failed`) and distinct from every absence outcome.
        Q::Unstable => (
            Error::Plain(
                StatusCode::BAD_GATEWAY,
                "listing_unstable",
                "The download client's queue kept changing while it was listed; retry later",
            ),
            // The stored test-result category set is constrained (migration 0010).
            "transport_error",
        ),
    }
}

async fn downloads(
    State(context): State<Context>,
    Path(value): Path<String>,
    input: std::result::Result<Json<qbittorrent::DownloadQuery>, JsonRejection>,
) -> Result<Json<ProviderDownloadResult>> {
    let id = id(value)?;
    let input = input.map_err(|_| bad())?.0;
    let (provider, credentials) = network_snapshot(&context, &id).await?;
    if !provider.settings.is_download_client() {
        return Err(unsupported_operation());
    }
    let transport = context
        .transport
        .as_ref()
        .as_ref()
        .map_err(|e| http_error(*e).0)?;
    let operation = transport
        .operation(provider.id)
        .map_err(|e| http_error(e).0)?
        .with_timeout(provider.http_timeout());
    let work = async {
        let result = match &provider.settings {
            ProviderSettings::NzbVortex { .. } => {
                nzbvortex::query(&operation, &provider.settings, credentials.as_ref(), &input).await
            }
            ProviderSettings::UsenetDownloadStation { .. } => {
                usenet_downloadstation::query(
                    &operation,
                    &provider.settings,
                    credentials.as_ref(),
                    &input,
                )
                .await
            }
            ProviderSettings::Sabnzbd { .. } => {
                sabnzbd::query(&operation, &provider.settings, credentials.as_ref(), &input).await
            }
            ProviderSettings::Nzbget { .. } => {
                nzbget::query(&operation, &provider.settings, credentials.as_ref(), &input).await
            }
            settings if settings.is_blackhole() => {
                blackhole::query(provider.id, settings, &input).await
            }
            settings if settings.is_label_torrent() => {
                label_client::query(&operation, &provider.settings, credentials.as_ref(), &input)
                    .await
            }
            ProviderSettings::Transmission { .. } | ProviderSettings::Vuze { .. } => {
                transmission::query(&operation, &provider.settings, credentials.as_ref(), &input)
                    .await
            }
            _ => {
                qbittorrent::query(&operation, &provider.settings, credentials.as_ref(), &input)
                    .await
            }
        };
        operation.ensure_active().map_err(|e| http_error(e).0)?;
        current_revision(&context.db, &provider).await?;
        bounded(ProviderDownloadResult {
            provider_id: provider.id,
            revision: provider.revision,
            page: result.map_err(|e| qbit_error(e).0)?,
        })
    };
    tokio::time::timeout_at(operation.deadline(), work)
        .await
        .map_err(|_| http_error(http::HttpError::Timeout).0)?
}

async fn files(
    State(context): State<Context>,
    Path(value): Path<String>,
    input: std::result::Result<Json<qbittorrent::DownloadFilesQuery>, JsonRejection>,
) -> Result<Json<ProviderFilesResult>> {
    let id = id(value)?;
    let input = input.map_err(|_| bad())?.0;
    let (provider, credentials) = network_snapshot(&context, &id).await?;
    if !matches!(provider.settings, ProviderSettings::Qbittorrent { .. }) {
        return Err(unsupported_operation());
    }
    let transport = context
        .transport
        .as_ref()
        .as_ref()
        .map_err(|e| http_error(*e).0)?;
    let operation = transport
        .operation(provider.id)
        .map_err(|e| http_error(e).0)?
        .with_timeout(provider.http_timeout());
    let work = async {
        let result =
            qbittorrent::files(&operation, &provider.settings, credentials.as_ref(), &input).await;
        operation.ensure_active().map_err(|e| http_error(e).0)?;
        current_revision(&context.db, &provider).await?;
        bounded(ProviderFilesResult {
            provider_id: provider.id,
            revision: provider.revision,
            result: result.map_err(|e| qbit_error(e).0)?,
        })
    };
    tokio::time::timeout_at(operation.deadline(), work)
        .await
        .map_err(|_| http_error(http::HttpError::Timeout).0)?
}

/// Result of reconciling one archived source provider against destination configurations.
pub(crate) enum ImportOutcome {
    /// An exactly equal existing configuration, or a newly created disabled one.
    Mapped {
        id: String,
        revision: i64,
        created: bool,
    },
    /// Nothing was written. `candidates` counts the destination configurations examined.
    Conflict {
        reason: crate::snapshots::ProviderConflictReason,
        candidates: usize,
    },
}

/// The source row being reconciled. Destinations mapped to its sibling rows are never candidates.
pub(crate) struct ImportSource<'a> {
    pub application: &'a str,
    pub fingerprint: &'a str,
    pub table: &'a str,
    pub id: i64,
    pub indexer_tags: &'a [i64],
}

// Candidates compared per source row; a snapshot reconstructs at most this many providers too.
const IMPORT_CANDIDATES: usize = 256;
const IMPORT_FAILED: &str = "provider reconstruction failed; transaction not committed";
const IMPORT_LOCKED: &str = "provider reconstruction requires the matching credential key";

/// Exact equality on every reconstructed field and credential. Enabled state, test observations and
/// revision are local operation, not configuration, so they never prevent a match.
/// Plain and credential-presence differences are decided without the key.
async fn import_matches(
    conn: &Connection,
    key: Option<&CredentialKey>,
    id: &str,
    input: &ProviderInput,
    settings: &ProviderSettings,
    wanted_secret: Option<&Credentials>,
) -> std::result::Result<Option<i64>, &'static str> {
    let (existing, cipher) = read(conn, id).await.map_err(|_| IMPORT_FAILED)?;
    let plain = existing.name == input.name
        && existing.priority == input.priority
        && cipher.is_some() == wanted_secret.is_some()
        && serde_json::to_value(&existing.settings).map_err(|_| IMPORT_FAILED)?
            == serde_json::to_value(settings).map_err(|_| IMPORT_FAILED)?;
    let equal = match (plain, &cipher, wanted_secret) {
        (true, Some(bytes), Some(wanted)) => {
            let secret = key
                .ok_or(IMPORT_LOCKED)?
                .open(id, existing.settings.implementation(), bytes)
                .map_err(|_| IMPORT_LOCKED)?;
            serde_json::to_value(&secret).map_err(|_| IMPORT_FAILED)?
                == serde_json::to_value(wanted).map_err(|_| IMPORT_FAILED)?
        }
        (plain, _, _) => plain,
    };
    Ok(equal.then_some(existing.revision))
}

/// Snapshot writer supplies the transaction; no updates, network calls or independent commit.
pub(crate) async fn import_configuration(
    conn: &Connection,
    key: Option<&CredentialKey>,
    input: &ProviderInput,
    download_client_id: Option<Uuid>,
    download_client_tags: Option<Vec<i64>>,
    changes: &mut HealthConfigurationChanges,
    source: &ImportSource<'_>,
    mapped: Option<&str>,
) -> std::result::Result<ImportOutcome, &'static str> {
    use crate::snapshots::ProviderConflictReason as Reason;
    const INVALID: &str = "invalid source provider configuration";
    const FAILED: &str = IMPORT_FAILED;
    const LOCKED: &str = IMPORT_LOCKED;
    validate(input).map_err(|_| INVALID)?;
    let mut settings = input.settings.clone();
    if !settings.set_indexer_download_client_id(download_client_id) && download_client_id.is_some()
    {
        return Err(INVALID);
    }
    if let ProviderSettings::Qbittorrent { tv, movies, .. } = &mut settings {
        let scope = tv.as_mut().or(movies.as_mut()).ok_or(INVALID)?;
        scope.tags = download_client_tags;
    } else if let ProviderSettings::Nzbget { tv, movies, .. } = &mut settings {
        tv.as_mut().or(movies.as_mut()).ok_or(INVALID)?.tags = download_client_tags;
    } else if let ProviderSettings::Transmission { tv, movies, .. }
    | ProviderSettings::Vuze { tv, movies, .. } = &mut settings
    {
        tv.as_mut().or(movies.as_mut()).ok_or(INVALID)?.tags = download_client_tags;
    } else if let ProviderSettings::Hadouken { tv, movies, .. }
    | ProviderSettings::Aria2 { tv, movies, .. }
    | ProviderSettings::Freebox { tv, movies, .. }
    | ProviderSettings::Rqbit { tv, movies, .. }
    | ProviderSettings::Deluge { tv, movies, .. }
    | ProviderSettings::Flood { tv, movies, .. }
    | ProviderSettings::Rtorrent { tv, movies, .. }
    | ProviderSettings::Utorrent { tv, movies, .. }
    | ProviderSettings::Downloadstation { tv, movies, .. }
    | ProviderSettings::Tribler { tv, movies, .. } = &mut settings
    {
        tv.as_mut().or(movies.as_mut()).ok_or(INVALID)?.tags = download_client_tags;
    } else if let ProviderSettings::NzbVortex { tv, movies, .. }
    | ProviderSettings::Sabnzbd { tv, movies, .. }
    | ProviderSettings::UsenetDownloadStation { tv, movies, .. }
    | ProviderSettings::TorrentBlackhole { tv, movies, .. }
    | ProviderSettings::UsenetBlackhole { tv, movies, .. }
    | ProviderSettings::Pneumatic { tv, movies, .. } = &mut settings
    {
        tv.as_mut().or(movies.as_mut()).ok_or(INVALID)?.tags = download_client_tags;
    }
    if input.enabled {
        return Err(INVALID);
    }
    let implementation = settings.implementation();
    let wanted_secret = match &input.credentials {
        Change::Value(value) => Some(value),
        Change::Null => None,
        Change::Missing => return Err(INVALID),
    };
    if wanted_secret.is_some() && key.is_none() {
        return Err(LOCKED);
    }
    let domain = match &settings {
        ProviderSettings::Torznab {
            tv: Some(_),
            movies: None,
            ..
        }
        | ProviderSettings::Newznab {
            tv: Some(_),
            movies: None,
            ..
        }
        | ProviderSettings::Torrentrss {
            tv: Some(_),
            movies: None,
            ..
        } => "tv",
        ProviderSettings::Torznab {
            tv: None,
            movies: Some(_),
            ..
        }
        | ProviderSettings::Newznab {
            tv: None,
            movies: Some(_),
            ..
        }
        | ProviderSettings::Torrentrss {
            tv: None,
            movies: Some(_),
            ..
        } => "movies",
        s if s.is_download_client() => {
            let mut domains = s.client_domains();
            match (domains.next(), domains.next()) {
                (Some(MediaDomain::Tv), None) => "tv",
                (Some(MediaDomain::Movies), None) => "movies",
                _ => return Err(INVALID),
            }
        }
        _ => match settings.tracker_parts() {
            Some((_, Some(_), None)) => "tv",
            Some((_, None, Some(_))) => "movies",
            _ => return Err(INVALID),
        },
    };
    // Implementation + exact endpoint + source domain select candidates; only an exact match binds.
    // Never merge independent TV/movie configurations or pick among several exact matches.
    let mut rows = if let Some(id) = mapped {
        conn.query("SELECT id FROM providers WHERE id=?", [id])
            .await
            .map_err(|_| FAILED)?
    } else {
        // A destination already mapped to another row of this snapshot belongs to that sibling.
        conn.query("SELECT DISTINCT p.id FROM providers p JOIN provider_scopes s ON s.provider_id=p.id WHERE p.implementation=? AND p.endpoint=? AND s.media_type=? AND NOT EXISTS (SELECT 1 FROM snapshot_provider_mappings m WHERE m.provider_id=p.id AND m.application=? AND m.fingerprint=? AND NOT (m.source_table=? AND m.source_id=?)) ORDER BY p.id LIMIT ?", params![implementation,settings.endpoint(),domain,source.application,source.fingerprint,source.table,source.id,i64::try_from(IMPORT_CANDIDATES + 1).map_err(|_| FAILED)?]).await.map_err(|_| FAILED)?
    };
    let mut ids = Vec::new();
    while let Some(row) = rows.next().await.map_err(|_| FAILED)? {
        ids.push(row.get::<String>(0).map_err(|_| FAILED)?);
    }
    // The statement must be fully released before another statement uses the connection.
    drop(rows);
    let candidates = ids.len();
    if candidates > IMPORT_CANDIDATES {
        return Ok(ImportOutcome::Conflict {
            reason: Reason::Ambiguous,
            candidates,
        });
    }
    let mut equal = Vec::new();
    for id in ids {
        if !settings.is_download_client() {
            let mut rows = conn.query("SELECT tag_id FROM provider_scope_tags WHERE provider_id=? AND media_type=? ORDER BY tag_id",params![id.as_str(),domain]).await.map_err(|_|FAILED)?;
            let mut tags = Vec::new();
            while let Some(row) = rows.next().await.map_err(|_| FAILED)? {
                tags.push(row.get::<i64>(0).map_err(|_| FAILED)?);
            }
            if tags != source.indexer_tags {
                continue;
            }
        }
        if let Some(revision) =
            import_matches(conn, key, &id, input, &settings, wanted_secret).await?
        {
            equal.push((id, revision));
        }
    }
    if let [(id, revision)] = equal.as_slice() {
        return Ok(ImportOutcome::Mapped {
            id: id.clone(),
            revision: *revision,
            created: false,
        });
    }
    let reason = match (equal.len(), mapped) {
        // No candidate and no stored mapping: create below.
        (0, None) if candidates == 0 => None,
        (0, Some(_)) => Some(Reason::MappingChanged),
        (0, None) => Some(Reason::Differs),
        _ => Some(Reason::Ambiguous),
    };
    if let Some(reason) = reason {
        return Ok(ImportOutcome::Conflict { reason, candidates });
    }
    let id = Uuid::new_v4().to_string();
    let encrypted = wanted_secret
        .map(|value| {
            key.ok_or(LOCKED)?
                .seal(&id, implementation, value)
                .map_err(|_| LOCKED)
        })
        .transpose()?;
    changes
        .capture(conn, &id, None, Some(&settings))
        .await
        .map_err(|_| FAILED)?;
    const CAPACITY: &str = "download client capacity exceeded; transaction not committed";
    conn.execute("INSERT INTO providers(id,implementation,name,enabled,priority,revision,settings_version,endpoint,credentials) VALUES(?,?,?,0,?,1,1,?,?)",params![id.clone(),implementation,input.name.clone(),i64::from(input.priority),settings.endpoint(),encrypted]).await.map_err(|_| FAILED)?;
    write_scopes(conn, &id, &settings)
        .await
        .map_err(|e| match e {
            Error::Plain(_, "download_client_capacity", _) => CAPACITY,
            _ => FAILED,
        })?;
    crate::completed_download_handling::reconcile(conn, Some(&id), None)
        .await
        .map_err(|_| FAILED)?;
    Ok(ImportOutcome::Mapped {
        id,
        revision: 1,
        created: true,
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PathPreviewQuery {}

async fn path_preview(
    State(context): State<Context>,
    Path(value): Path<String>,
    query: std::result::Result<Query<PathPreviewQuery>, QueryRejection>,
    input: std::result::Result<Json<crate::remote_paths::ProviderPathInput>, JsonRejection>,
) -> std::result::Result<Json<crate::remote_paths::ProviderPathPreview>, Response> {
    let id = id(value).map_err(IntoResponse::into_response)?;
    query.map_err(|_| bad().into_response())?;
    let input = input.map_err(|_| bad().into_response())?.0;
    let c = context
        .db
        .connect()
        .await
        .map_err(|_| corrupt().into_response())?;
    let tx = c
        .transaction()
        .await
        .map_err(|_| corrupt().into_response())?;
    let (provider, _) = read(&tx, &id).await.map_err(IntoResponse::into_response)?;
    if !provider.settings.client_scoped(input.media_type) {
        return Err(bad().into_response());
    }
    let local_watch = provider.settings.is_blackhole();
    let host = if local_watch {
        if !blackhole::in_scope(&provider.settings, input.media_type, &input.remote_path) {
            return Err(bad().into_response());
        }
        "localhost".to_owned()
    } else {
        let url =
            url::Url::parse(provider.settings.endpoint()).map_err(|_| bad().into_response())?;
        url.host_str()
            .ok_or_else(|| bad().into_response())?
            .to_owned()
    };
    let resolution = crate::remote_paths::resolve(
        &tx,
        input.media_type,
        crate::remote_paths::ResolveInput {
            host,
            path: input.remote_path,
            direction: crate::remote_paths::Direction::RemoteToLocal,
        },
    )
    .await
    .map_err(IntoResponse::into_response)?;
    if local_watch && resolution.input != resolution.output {
        return Err(bad().into_response());
    }
    tx.commit().await.map_err(|_| corrupt().into_response())?;
    Ok(Json(crate::remote_paths::ProviderPathPreview {
        provider_id: provider.id,
        provider_revision: provider.revision,
        resolution,
    }))
}
