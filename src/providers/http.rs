//! Bounded transport for provider operations. URLs, headers and bodies never enter errors.
#[path = "http_policy.rs"]
pub(crate) mod policy;
pub use policy::PushHostPolicy;
use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::{
    sync::{OwnedSemaphorePermit, Semaphore},
    time::Instant,
};
use uuid::Uuid;

/// RFC 7617 `Authorization: Basic` value, shared by providers and notifications.
pub fn basic_auth(user: &str, password: &str) -> String {
    use base64::Engine as _;
    format!(
        "Basic {}",
        base64::engine::general_purpose::STANDARD.encode(format!("{user}:{password}"))
    )
}
const MAX_OPERATIONS: usize = 8;
const MAX_LANES: usize = 256;
const LANE_IDLE: Duration = Duration::from_secs(60);
const MIN_REQUEST_INTERVAL: Duration = Duration::from_millis(100);
const PTP_REQUEST_INTERVAL: Duration = Duration::from_secs(4);
const OPERATION_TIMEOUT: Duration = Duration::from_secs(30);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(20);
const READ_TIMEOUT: Duration = Duration::from_secs(10);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
pub const MAX_HTTP_TIMEOUT_SECONDS: u16 = 300;
const MAX_OPERATION_TIMEOUT: Duration = Duration::from_secs(600);
const MAX_REDIRECTS: usize = 5;
const MAX_URL_BYTES: usize = 16 * 1024;
pub const MAX_RESPONSE_BYTES: usize = super::MAX_REFRESH_BYTES;
const STATUS_RESERVE: Duration = Duration::from_secs(5);
pub const MAX_BODY_BYTES: usize = 1024 * 1024;
const MAX_FIELD_BYTES: usize = 32 * 1024;
const MAX_MULTIPART_BYTES: u64 = (MAX_BODY_BYTES + MAX_FIELD_BYTES + 16 * 1024) as u64;
/// JSON request bodies may carry a base64-encoded `.torrent` of up to [`MAX_BODY_BYTES`].
pub const MAX_JSON_BYTES: usize = MAX_BODY_BYTES / 2 * 3 + 64 * 1024;
/// Transmission's CSRF token is an opaque printable string; anything larger is rejected.
const MAX_SESSION_ID_BYTES: usize = 128;
const SESSION_HEADER: &str = "x-transmission-session-id";
// Private protocol payloads must never acquire a Debug or public serialization implementation.
pub enum HttpRequestBody {
    /// Client protocols can mutate state with GET. Never replay these requests.
    Empty,
    Read,
    Download,
    TorrentDownload,
    /// Raw metainfo, magnet or empty action body.
    TorrentPost(Vec<u8>),
    /// Raw `.torrent` metainfo PUT with Tribler's literal `applications/x-bittorrent` content type.
    TriblerTorrentPut(Vec<u8>),
    Form(Vec<(String, String)>),
    Multipart {
        fields: Vec<(String, String)>,
        file_name: String,
        field_name: String,
        file: Vec<u8>,
    },
    /// A serialized JSON document POSTed as `application/json` (bounded by [`MAX_JSON_BYTES`]).
    Json(Vec<u8>),
    JsonPut(Vec<u8>),
    JsonPatch(Vec<u8>),
    JsonDelete(Vec<u8>),
    /// A serialized XML-RPC call POSTed as `text/xml` (bounded by [`MAX_JSON_BYTES`]).
    Xml(Vec<u8>),
}
pub struct HttpResponse {
    pub status: u16,
    magnet: Option<String>,
    pub body: Vec<u8>,
    pub set_cookies: Vec<String>,
    /// A bounded `X-Transmission-Session-Id` response header, when the server sent one.
    pub session_id: Option<String>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HttpError {
    InvalidRequest,
    /// Local state or pacing failed before a request could be observed.
    LocalUnavailable {
        timeout: bool,
    },
    Authentication,
    CloudflareChallenge,
    RateLimited {
        retry_after_seconds: Option<u32>,
    },
    Redirect,
    Transport,
    Timeout,
    Busy,
    ResponseTooLarge,
    InvalidResponse,
}
struct Lane {
    gate: Arc<Semaphore>,
    state: Mutex<LaneState>,
}
struct LaneState {
    next: Instant,
    used: Instant,
    cooldown: Option<Instant>,
}
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum CertificateValidation {
    #[default]
    Enabled,
    DisabledLocal,
    DisabledEverywhere,
}

impl std::str::FromStr for CertificateValidation {
    type Err = &'static str;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "" | "enabled" => Ok(Self::Enabled),
            "disabled-local" => Ok(Self::DisabledLocal),
            "disabled-everywhere" => Ok(Self::DisabledEverywhere),
            _ => Err("invalid_certificate_validation"),
        }
    }
}

// Never infer locality from a DNS suffix or a separate, rebindable lookup.
// The exception client pins localhost to loopback.
fn local_destination(url: &url::Url) -> bool {
    match url.host() {
        Some(url::Host::Domain("localhost")) => true,
        Some(url::Host::Ipv4(ip)) => ip.is_loopback() || ip.is_private() || ip.is_link_local(),
        Some(url::Host::Ipv6(ip)) => match ip.to_ipv4_mapped() {
            Some(ip) => ip.is_loopback() || ip.is_private() || ip.is_link_local(),
            None => ip.is_loopback() || ip.is_unique_local() || ip.is_unicast_link_local(),
        },
        _ => false,
    }
}

pub struct HttpClient {
    client: reqwest::Client,
    public_dns: reqwest::Client,
    allowlisted_dns: reqwest::Client,
    dns_delegation: crate::proxy::DnsDelegation,
    exception: Option<(CertificateValidation, reqwest::Client)>,
    gate: Arc<Semaphore>,
    lanes: Mutex<HashMap<Uuid, Arc<Lane>>>,
}
struct RevisionGuard<'a> {
    db: &'a crate::db::Database,
    provider: &'a super::Provider,
    indexer: Option<(Uuid, i64)>,
    receipt: Option<Uuid>,
    add_armed: AtomicBool,
    add_sent: AtomicBool,
    confirming: AtomicBool,
    refused: OnceLock<super::Error>,
}

pub struct HttpOperation<'a> {
    max_response_bytes: usize,
    request_timeout: Duration,
    read_timeout: Duration,
    push_host_policy: Option<PushHostPolicy>,
    client: &'a HttpClient,
    issued: Option<&'a AtomicBool>,
    revision_guard: Option<RevisionGuard<'a>>,
    lane: Arc<Lane>,
    _global: OwnedSemaphorePermit,
    _provider: OwnedSemaphorePermit,
    deadline: Instant,
}

#[derive(Clone, Copy)]
enum SenderMode {
    Default,
    PublicDns,
    AllowlistedDns,
}

#[cfg(test)]
use policy::non_public;

struct TestPublicResolver {
    public_routes: Vec<(String, std::net::IpAddr)>,
    rebind_hosts: Vec<(String, std::net::IpAddr)>,
}

impl reqwest::dns::Resolve for TestPublicResolver {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        let host = name.as_str().trim_end_matches('.').to_ascii_lowercase();
        if let Some((_, ip)) = self.public_routes.iter().find(|(h, _)| h == &host) {
            let addr = std::net::SocketAddr::new(*ip, 0);
            return Box::pin(
                async move { Ok(Box::new(std::iter::once(addr)) as reqwest::dns::Addrs) },
            );
        }
        if let Some((_, ip)) = self.rebind_hosts.iter().find(|(h, _)| h == &host) {
            let ip = *ip;
            return Box::pin(async move {
                if policy::non_public(ip) {
                    return Err(
                        Box::new(crate::notifications::transport::DeniedAddressError)
                            as Box<dyn std::error::Error + Send + Sync>,
                    );
                }
                let addr = std::net::SocketAddr::new(ip, 0);
                Ok(Box::new(std::iter::once(addr)) as reqwest::dns::Addrs)
            });
        }
        crate::notifications::transport::PolicyResolver(policy::non_public).resolve(name)
    }
}

impl HttpClient {
    pub fn new() -> Result<Self, HttpError> {
        Self::with_validation(CertificateValidation::Enabled)
    }

    /// Test seam: maps synthetic public hostnames to loopback fixtures while preserving
    /// production SSRF redirect validation and DNS-rebinding rejection for every other host.
    #[doc(hidden)]
    pub fn with_test_public_hosts(
        public_routes: &[(&str, std::net::IpAddr)],
        rebind_hosts: &[(&str, std::net::IpAddr)],
    ) -> Result<Self, HttpError> {
        let resolver = Arc::new(TestPublicResolver {
            public_routes: public_routes
                .iter()
                .map(|(h, ip)| (h.trim_end_matches('.').to_ascii_lowercase(), *ip))
                .collect(),
            rebind_hosts: rebind_hosts
                .iter()
                .map(|(h, ip)| (h.trim_end_matches('.').to_ascii_lowercase(), *ip))
                .collect(),
        });
        let builder = || {
            crate::proxy::builder()
                .redirect(reqwest::redirect::Policy::none())
                .retry(reqwest::retry::never())
                .referer(false)
                .connection_verbose(false)
                .timeout(Duration::from_secs(u64::from(MAX_HTTP_TIMEOUT_SECONDS)))
                .connect_timeout(CONNECT_TIMEOUT)
                .pool_max_idle_per_host(2)
                .pool_idle_timeout(Duration::from_secs(30))
                .user_agent(concat!("hrrdarr/", env!("CARGO_PKG_VERSION")))
        };
        let client = builder()
            .dns_resolver(resolver.clone())
            .build()
            .map_err(|_| HttpError::Transport)?;
        let public_dns = builder()
            .dns_resolver(resolver.clone())
            .build()
            .map_err(|_| HttpError::Transport)?;
        let allowlisted_dns = builder()
            .dns_resolver(resolver)
            .build()
            .map_err(|_| HttpError::Transport)?;
        Ok(Self {
            client,
            public_dns,
            allowlisted_dns,
            dns_delegation: crate::proxy::dns_delegation(),
            exception: None,
            gate: Arc::new(Semaphore::new(MAX_OPERATIONS)),
            lanes: Mutex::new(HashMap::new()),
        })
    }

    pub(super) fn with_validation(policy: CertificateValidation) -> Result<Self, HttpError> {
        let builder = || {
            crate::proxy::builder()
                .redirect(reqwest::redirect::Policy::none())
                .retry(reqwest::retry::never())
                .referer(false)
                .connection_verbose(false)
                .timeout(Duration::from_secs(u64::from(MAX_HTTP_TIMEOUT_SECONDS)))
                .connect_timeout(CONNECT_TIMEOUT)
                .pool_max_idle_per_host(2)
                .pool_idle_timeout(Duration::from_secs(30))
                .user_agent(concat!("hrrdarr/", env!("CARGO_PKG_VERSION")))
        };
        let client = builder().build().map_err(|_| HttpError::Transport)?;
        let exception = if policy == CertificateValidation::Enabled {
            None
        } else {
            let client = builder()
                .resolve_to_addrs(
                    "localhost",
                    &[
                        (std::net::Ipv4Addr::LOCALHOST, 0).into(),
                        (std::net::Ipv6Addr::LOCALHOST, 0).into(),
                    ],
                )
                .tls_danger_accept_invalid_certs(true)
                .build()
                .map_err(|_| HttpError::Transport)?;
            Some((policy, client))
        };
        let public_dns = builder()
            .tls_danger_accept_invalid_certs(policy == CertificateValidation::DisabledEverywhere)
            .dns_resolver(Arc::new(crate::notifications::transport::PolicyResolver(
                policy::non_public,
            )))
            .build()
            .map_err(|_| HttpError::Transport)?;
        let allowlisted_dns = builder()
            .tls_danger_accept_invalid_certs(policy == CertificateValidation::DisabledEverywhere)
            .dns_resolver(Arc::new(crate::notifications::transport::PolicyResolver(
                policy::always_denied_ip,
            )))
            .build()
            .map_err(|_| HttpError::Transport)?;
        Ok(Self {
            client,
            public_dns,
            allowlisted_dns,
            dns_delegation: crate::proxy::dns_delegation(),
            exception,
            gate: Arc::new(Semaphore::new(MAX_OPERATIONS)),
            lanes: Mutex::new(HashMap::new()),
        })
    }
    pub fn operation(&self, id: Uuid) -> Result<HttpOperation<'_>, HttpError> {
        self.acquire_operation(id, false)
    }
    /// Saved indexers enforce scoped, revision-fenced cooldown in durable storage.
    pub(super) fn indexer_operation(&self, id: Uuid) -> Result<HttpOperation<'_>, HttpError> {
        self.acquire_operation(id, true)
    }
    fn acquire_operation(
        &self,
        id: Uuid,
        persisted_backoff: bool,
    ) -> Result<HttpOperation<'_>, HttpError> {
        let global = self
            .gate
            .clone()
            .try_acquire_owned()
            .map_err(|_| HttpError::Busy)?;
        let mut lanes = self
            .lanes
            .lock()
            .map_err(|_| HttpError::LocalUnavailable { timeout: false })?;
        let now = Instant::now();
        // ponytail: bounded lanes reject excess active provider identities; raise this ceiling if measured demand needs it.
        lanes.retain(|_, lane| {
            Arc::strong_count(lane) > 1
                || lane.state.lock().map_or(true, |state| {
                    now.duration_since(state.used) < LANE_IDLE
                        || state.cooldown.is_some_and(|until| until > now)
                })
        });
        if !lanes.contains_key(&id) && lanes.len() >= MAX_LANES {
            return Err(HttpError::Busy);
        }
        let lane = lanes
            .entry(id)
            .or_insert_with(|| {
                Arc::new(Lane {
                    gate: Arc::new(Semaphore::new(1)),
                    state: Mutex::new(LaneState {
                        next: now,
                        used: now,
                        cooldown: None,
                    }),
                })
            })
            .clone();
        let provider = lane
            .gate
            .clone()
            .try_acquire_owned()
            .map_err(|_| HttpError::Busy)?;
        {
            let mut state = lane
                .state
                .lock()
                .map_err(|_| HttpError::LocalUnavailable { timeout: false })?;
            state.used = now;
            if let Some(until) = state
                .cooldown
                .filter(|until| !persisted_backoff && *until > now)
            {
                return Err(HttpError::RateLimited {
                    retry_after_seconds: Some(
                        until
                            .duration_since(now)
                            .as_secs()
                            .saturating_add(1)
                            .min(86400) as u32,
                    ),
                });
            }
        }
        Ok(HttpOperation {
            max_response_bytes: MAX_RESPONSE_BYTES,
            request_timeout: REQUEST_TIMEOUT,
            read_timeout: READ_TIMEOUT,
            push_host_policy: None,
            client: self,
            issued: None,
            revision_guard: None,
            lane,
            _global: global,
            _provider: provider,
            deadline: now + OPERATION_TIMEOUT,
        })
    }
}
pub(super) fn restrict_locator(endpoint: &url::Url, locator: &url::Url) -> Result<(), HttpError> {
    if endpoint.origin() != locator.origin() {
        return Err(HttpError::InvalidRequest);
    }
    Ok(())
}

impl<'a> HttpOperation<'a> {
    pub(crate) fn with_response_limit(mut self, bytes: usize) -> Self {
        self.max_response_bytes = bytes;
        self
    }

    pub fn with_timeout(mut self, timeout: Option<Duration>) -> Self {
        if let Some(timeout) = timeout {
            let clamped = timeout.clamp(
                Duration::from_secs(1),
                Duration::from_secs(u64::from(MAX_HTTP_TIMEOUT_SECONDS)),
            );
            self.request_timeout = clamped;
            self.read_timeout = clamped;
            let budget = clamped.saturating_mul(2).min(MAX_OPERATION_TIMEOUT);
            self.deadline = Instant::now() + budget + STATUS_RESERVE;
        }
        self
    }

    pub(super) fn with_push_host_policy(mut self, policy: PushHostPolicy) -> Self {
        self.push_host_policy = Some(policy);
        self
    }

    fn select_sender(&self, url: &url::Url, mode: SenderMode) -> &'a reqwest::Client {
        match mode {
            SenderMode::PublicDns => &self.client.public_dns,
            SenderMode::AllowlistedDns => &self.client.allowlisted_dns,
            SenderMode::Default => {
                if url.scheme() == "https"
                    && let Some((policy, client)) = &self.client.exception
                    && (*policy == CertificateValidation::DisabledEverywhere
                        || local_destination(url))
                {
                    client
                } else {
                    &self.client.client
                }
            }
        }
    }

    /// No local validation, unsupported operation or cancelled pacing wait counts as a send.
    pub(super) fn observe_dispatch(&mut self, issued: &'a AtomicBool) {
        self.issued = Some(issued);
    }

    // Login, paging and pacing can all outlive an edit. Recheck immediately
    // before each send, without holding a transaction across the network.
    pub(super) fn guard_revision(
        &mut self,
        db: &'a crate::db::Database,
        provider: &'a super::Provider,
        indexer: Option<(Uuid, i64)>,
    ) {
        self.revision_guard = Some(RevisionGuard {
            db,
            provider,
            indexer,
            receipt: None,
            add_armed: AtomicBool::new(false),
            add_sent: AtomicBool::new(false),
            confirming: AtomicBool::new(false),
            refused: OnceLock::new(),
        });
    }

    /// Journal this receipt's add immediately before it is sent.
    pub(super) fn journal_add(&mut self, receipt: Uuid) {
        if let Some(guard) = &mut self.revision_guard {
            guard.receipt = Some(receipt);
        }
    }

    // Login and presence probes are not an add. Only the transport can say
    // whether a mutation made it past the last revision check.
    pub(super) fn arm_add(&self) {
        if let Some(g) = &self.revision_guard {
            g.add_armed.store(true, Ordering::SeqCst);
        }
    }
    pub(super) fn confirming_add(&self) {
        if let Some(g) = &self.revision_guard {
            g.confirming.store(true, Ordering::SeqCst);
        }
    }
    pub(super) fn refused_before_add(&self) -> Option<&super::Error> {
        let guard = self.revision_guard.as_ref()?;
        if guard.add_sent.load(Ordering::SeqCst) {
            return None;
        }
        guard.refused.get()
    }

    pub fn deadline(&self) -> Instant {
        self.deadline
    }
    pub fn rate_limit(&self, seconds: Option<u32>) -> HttpError {
        let seconds = seconds.unwrap_or(60).clamp(1, 86400);
        let Ok(mut state) = self.lane.state.lock() else {
            return HttpError::LocalUnavailable { timeout: false };
        };
        let until = Instant::now() + Duration::from_secs(u64::from(seconds));
        state.cooldown = Some(state.cooldown.map_or(until, |previous| previous.max(until)));
        HttpError::RateLimited {
            retry_after_seconds: Some(seconds),
        }
    }
    pub fn ensure_active(&self) -> Result<(), HttpError> {
        if Instant::now() >= self.deadline {
            Err(HttpError::Timeout)
        } else {
            Ok(())
        }
    }

    pub async fn get(
        &self,
        endpoint: &str,
        query: &[(String, String)],
    ) -> Result<Vec<u8>, HttpError> {
        let response = self
            .request(endpoint, query, &[], HttpRequestBody::Read)
            .await?;
        if !(200..300).contains(&response.status) {
            return Err(HttpError::Transport);
        }
        Ok(response.body)
    }

    pub async fn request(
        &self,
        endpoint: &str,
        query: &[(String, String)],
        headers: &[(String, String)],
        body: HttpRequestBody,
    ) -> Result<HttpResponse, HttpError> {
        self.request_inner(
            endpoint,
            Some(query),
            headers,
            body,
            None,
            MIN_REQUEST_INTERVAL,
        )
        .await
    }

    /// Preserve the signed query, including bare selectors and separators.
    pub(super) async fn get_locator(
        &self,
        url: &url::Url,
        headers: &[(String, String)],
    ) -> Result<Vec<u8>, HttpError> {
        Ok(self
            .locator(url, headers, HttpRequestBody::Download)
            .await?
            .body)
    }

    pub(super) async fn get_torrent(
        &self,
        url: &url::Url,
        headers: &[(String, String)],
    ) -> Result<super::qbittorrent::AddSource, HttpError> {
        use super::qbittorrent::AddSource;
        let response = self
            .locator(url, headers, HttpRequestBody::TorrentDownload)
            .await?;
        Ok(match response.magnet {
            Some(magnet) => AddSource::Magnet(magnet),
            None => AddSource::Torrent {
                filename: "download.torrent".into(),
                bytes: response.body,
            },
        })
    }

    pub(super) async fn locator(
        &self,
        url: &url::Url,
        headers: &[(String, String)],
        kind: HttpRequestBody,
    ) -> Result<HttpResponse, HttpError> {
        let response = self
            .request_inner(
                url.as_str(),
                None,
                headers,
                kind,
                None,
                MIN_REQUEST_INTERVAL,
            )
            .await?;
        if response.magnet.is_none() && !(200..300).contains(&response.status) {
            return Err(HttpError::Transport);
        }
        Ok(response)
    }

    /// qBittorrent distinguishes initial probe 401 from 403 before authentication.
    /// Other consumers retain the existing sanitized authentication error contract.
    pub(super) async fn request_with_auth_status(
        &self,
        endpoint: &str,
        query: &[(String, String)],
        headers: &[(String, String)],
        body: HttpRequestBody,
        certificate_trust_failure: &AtomicBool,
    ) -> Result<HttpResponse, HttpError> {
        self.request_inner(
            endpoint,
            Some(query),
            headers,
            body,
            Some(certificate_trust_failure),
            MIN_REQUEST_INTERVAL,
        )
        .await
    }

    pub(super) async fn paced_request(
        &self,
        endpoint: &str,
        query: &[(String, String)],
        headers: &[(String, String)],
        body: HttpRequestBody,
        interval: Duration,
    ) -> Result<HttpResponse, HttpError> {
        self.request_inner(
            endpoint,
            Some(query),
            headers,
            body,
            None,
            interval.max(MIN_REQUEST_INTERVAL),
        )
        .await
    }

    async fn request_inner(
        &self,
        endpoint: &str,
        query: Option<&[(String, String)]>,
        headers: &[(String, String)],
        body: HttpRequestBody,
        certificate_trust_failure: Option<&AtomicBool>,
        interval: Duration,
    ) -> Result<HttpResponse, HttpError> {
        if endpoint.trim() != endpoint
            || endpoint.contains('\\')
            || endpoint.chars().any(char::is_control)
        {
            return Err(HttpError::InvalidRequest);
        }
        let mut url = url::Url::parse(endpoint).map_err(|_| HttpError::InvalidRequest)?;
        if !matches!(url.scheme(), "http" | "https")
            || url.host_str().is_none()
            || !url.username().is_empty()
            || url.password().is_some()
            || url.fragment().is_some()
        {
            return Err(HttpError::InvalidRequest);
        }
        // Signed indexer downloads need the same TLS policy, but DNS names must
        // still pass the locator resolver even when validation is disabled.
        let torrent = matches!(body, HttpRequestBody::TorrentDownload);
        let download = torrent || matches!(body, HttpRequestBody::Download);
        if download && policy::is_denied_literal_ip(&url) {
            return Err(HttpError::InvalidRequest);
        }
        let follow = download || matches!(body, HttpRequestBody::Read);
        let allowlisted_initial = query.is_none()
            && self
                .push_host_policy
                .as_ref()
                .is_some_and(|p| p.matches(&url));
        let initial_mode = if query.is_none() && url.domain().is_some() {
            if allowlisted_initial {
                SenderMode::AllowlistedDns
            } else {
                SenderMode::PublicDns
            }
        } else {
            SenderMode::Default
        };
        let mut public_seen = !allowlisted_initial && policy::is_public_host(&url);
        let mut hop_sender = self.select_sender(&url, initial_mode);
        if let Some(query) = query {
            if url.query().is_some() || query.len() > 64 {
                return Err(HttpError::InvalidRequest);
            }
            if !query.is_empty() {
                url.query_pairs_mut()
                    .extend_pairs(query.iter().map(|(k, v)| (k.as_str(), v.as_str())));
            }
        }
        if url.as_str().len() > MAX_URL_BYTES {
            return Err(HttpError::InvalidRequest);
        }
        let header_map = build_request_headers(headers, &url)?;
        // PTP's ApiUser/ApiKey applies to both listings and authenticated torrent downloads.
        let interval = if header_map.contains_key("apiuser") && header_map.contains_key("apikey") {
            interval.max(PTP_REQUEST_INTERVAL)
        } else {
            interval
        };
        let limit = if download {
            self.max_response_bytes.min(MAX_BODY_BYTES)
        } else {
            self.max_response_bytes
        };
        let mut request = build_http_request(
            &self.client.client,
            url,
            body,
            header_map,
            self.request_timeout,
        )?;
        let mut dispatched = false;
        let work = async {
            let mut redirects = 0;
            let mut cross_origin_seen = false;
            let mut response = loop {
                self.reserve_dispatch(interval).await?;
                dispatched = true;
                if let Some(guard) = &self.revision_guard
                    && guard.add_armed.load(Ordering::SeqCst)
                {
                    guard.add_sent.store(true, Ordering::SeqCst);
                }
                if let Some(issued) = self.issued {
                    issued.store(true, Ordering::SeqCst);
                }
                let headers = follow.then(|| request.headers().clone());
                let response = hop_sender.execute(request).await.map_err(|error| {
                    if let Some(evidence) = certificate_trust_failure {
                        evidence.store(is_certificate_trust_failure(&error), Ordering::Relaxed);
                    }
                    if redirects > 0 && policy::is_denied_address_error(&error) {
                        return HttpError::Redirect;
                    }
                    classify(error)
                })?;
                if !response.status().is_redirection() {
                    break response;
                }
                let mut headers = headers.ok_or(HttpError::Redirect)?;
                if redirects == MAX_REDIRECTS
                    || !matches!(response.status().as_u16(), 301 | 302 | 303 | 307 | 308)
                {
                    return Err(HttpError::Redirect);
                }
                let next = redirect_target(&response)?;
                if torrent && next.scheme() == "magnet" {
                    super::qbittorrent::magnet_hashes(next.as_str())
                        .map_err(|_| HttpError::Redirect)?;
                    return Ok(HttpResponse {
                        status: response.status().as_u16(),
                        magnet: Some(next.into()),
                        body: Vec::new(),
                        set_cookies: Vec::new(),
                        session_id: None,
                    });
                }
                let cross_origin = next.origin() != response.url().origin();
                public_seen = policy::validate_redirect_hop(
                    response.url(),
                    &next,
                    public_seen,
                    self.push_host_policy.as_ref(),
                )?;
                if cross_origin {
                    cross_origin_seen = true;
                    policy::strip_cross_origin_headers(&mut headers);
                }
                let next_mode = if next.domain().is_some() {
                    if !public_seen
                        && self
                            .push_host_policy
                            .as_ref()
                            .is_some_and(|p| p.matches(&next))
                    {
                        SenderMode::AllowlistedDns
                    } else if query.is_none() || (cross_origin_seen && public_seen) {
                        SenderMode::PublicDns
                    } else {
                        SenderMode::Default
                    }
                } else {
                    SenderMode::Default
                };
                // Remote-resolving proxies (HTTP/HTTPS, socks4a, socks5h) receive the hostname and
                // bypass PolicyResolver. Fail closed on any cross-origin hostname redirect
                // (including SenderMode::Default port switches on loopback/localhost) rather than
                // letting the proxy resolve an unverified internal destination.
                if cross_origin_seen && self.client.dns_delegation.delegates_dns(&next) {
                    return Err(HttpError::Redirect);
                }
                hop_sender = self.select_sender(&next, next_mode);
                request = hop_sender
                    .get(next)
                    .headers(headers)
                    .timeout(self.request_timeout)
                    .build()
                    .map_err(|_| HttpError::Redirect)?;
                redirects += 1;
            };
            self.finish_response(&mut response, limit, certificate_trust_failure)
                .await
        };
        let started = Instant::now();
        let outcome = tokio::time::timeout_at(self.deadline - STATUS_RESERVE, work)
            .await
            .map_err(|_| {
                if dispatched {
                    HttpError::Timeout
                } else {
                    HttpError::LocalUnavailable { timeout: true }
                }
            })
            .and_then(|res| res);
        let elapsed_ms = started.elapsed().as_millis() as u64;
        match &outcome {
            Ok(resp) => tracing::debug!(
                target: "hrrdarr::providers::http",
                method = "provider_http",
                status = resp.status,
                body_bytes = resp.body.len() as u64,
                elapsed_ms,
                "provider HTTP request completed"
            ),
            Err(err) => match err {
                HttpError::Authentication | HttpError::RateLimited { .. } | HttpError::Timeout => {
                    tracing::warn!(
                        target: "hrrdarr::providers::http",
                        method = "provider_http",
                        error_class = ?err,
                        elapsed_ms,
                        "provider HTTP request failed"
                    );
                }
                _ => {
                    tracing::debug!(
                        target: "hrrdarr::providers::http",
                        method = "provider_http",
                        error_class = ?err,
                        elapsed_ms,
                        "provider HTTP request rejected or errored"
                    );
                }
            },
        }
        outcome
    }

    async fn finish_response(
        &self,
        response: &mut reqwest::Response,
        limit: usize,
        certificate_trust_failure: Option<&AtomicBool>,
    ) -> Result<HttpResponse, HttpError> {
        let status = response.status();
        if status.as_u16() == 401 {
            if certificate_trust_failure.is_some() {
                return Ok(HttpResponse {
                    status: 401,
                    magnet: None,
                    body: Vec::new(),
                    set_cookies: Vec::new(),
                    session_id: None,
                });
            }
            return Err(HttpError::Authentication);
        }
        if !status.is_success() && policy::has_cloudflare_mitigated_header(response.headers()) {
            return Err(HttpError::CloudflareChallenge);
        }
        if status.as_u16() == 429 {
            return Err(self.rate_limit(
                response
                    .headers()
                    .get(reqwest::header::RETRY_AFTER)
                    .and_then(|v| v.to_str().ok())
                    .and_then(retry_after),
            ));
        }
        if status.as_u16() == 403 {
            if is_cloudflare_403_response(response, self.read_timeout).await? {
                return Err(HttpError::CloudflareChallenge);
            }
            if certificate_trust_failure.is_some() {
                return Ok(HttpResponse {
                    status: 403,
                    magnet: None,
                    body: Vec::new(),
                    set_cookies: Vec::new(),
                    session_id: None,
                });
            }
            return Err(HttpError::Authentication);
        }
        let resp_headers = response.headers().clone();
        let encoding = parse_content_encoding(&resp_headers)?;
        if response.content_length().is_some_and(|n| n > limit as u64) {
            return Err(HttpError::ResponseTooLarge);
        }
        let set_cookies = parse_set_cookies(&resp_headers)?;
        let session_id = parse_session_id(&resp_headers)?;
        let mut bytes = Vec::new();
        while let Some(chunk) = tokio::time::timeout(self.read_timeout, response.chunk())
            .await
            .map_err(|_| HttpError::Timeout)?
            .map_err(classify)?
        {
            if chunk.len() > limit - bytes.len() {
                return Err(HttpError::ResponseTooLarge);
            }
            bytes.extend_from_slice(&chunk);
        }
        if let Some(encoding) = encoding {
            bytes = tokio::task::spawn_blocking(move || decode(&bytes, encoding, limit))
                .await
                .map_err(|_| HttpError::LocalUnavailable { timeout: false })??;
        }
        if status.as_u16() == 503 && policy::is_cloudflare_challenge_body(&resp_headers, &bytes) {
            return Err(HttpError::CloudflareChallenge);
        }
        Ok(HttpResponse {
            status: status.as_u16(),
            magnet: None,
            body: bytes,
            set_cookies,
            session_id,
        })
    }

    async fn reserve_dispatch(&self, interval: Duration) -> Result<(), HttpError> {
        // The lane is exclusive to this operation. Reserve from actual send
        // time so a delayed validation cannot shorten the next interval.
        let unavailable = HttpError::LocalUnavailable { timeout: false };
        loop {
            let next = self.lane.state.lock().map_err(|_| unavailable)?.next;
            if next > Instant::now() {
                tokio::time::sleep_until(next).await;
            }
            if let Some(guard) = &self.revision_guard {
                if guard.refused.get().is_some() {
                    return Err(unavailable);
                }
                let indexer = guard
                    .indexer
                    .filter(|_| !guard.confirming.load(Ordering::SeqCst));
                if let Err(error) =
                    super::check_dispatch_revision(guard.db, guard.provider, indexer).await
                {
                    let _ = guard.refused.set(error);
                    return Err(unavailable);
                }
                // Without this row a later sighting could be someone else's download, so an
                // add that cannot be journaled is not sent.
                if let Some(receipt) = guard.receipt
                    && guard.add_armed.load(Ordering::SeqCst)
                    && !guard.add_sent.load(Ordering::SeqCst)
                    && let Err(error) =
                        super::journal_add_dispatch(guard.db, guard.provider, receipt).await
                {
                    let _ = guard.refused.set(error);
                    return Err(unavailable);
                }
            }
            let mut state = self.lane.state.lock().map_err(|_| unavailable)?;
            let now = Instant::now();
            if state.next <= now {
                state.next = now + interval;
                state.used = now;
                break;
            }
        }
        Ok(())
    }
}

fn redirect_target(response: &reqwest::Response) -> Result<url::Url, HttpError> {
    let mut locations = response.headers().get_all(reqwest::header::LOCATION).iter();
    let location = locations
        .next()
        .and_then(|v| v.to_str().ok())
        .ok_or(HttpError::Redirect)?;
    if locations.next().is_some()
        || location.is_empty()
        || location.len() > MAX_URL_BYTES
        || location.trim() != location
        || location.contains('\\')
        || location.chars().any(char::is_control)
    {
        return Err(HttpError::Redirect);
    }
    let url = response
        .url()
        .join(location)
        .map_err(|_| HttpError::Redirect)?;
    if url.as_str().len() > MAX_URL_BYTES
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
    {
        return Err(HttpError::Redirect);
    }
    Ok(url)
}

#[derive(Clone, Copy)]
enum Compression {
    Gzip,
    Deflate,
    Brotli,
}

fn build_request_headers(
    headers: &[(String, String)],
    url: &url::Url,
) -> Result<reqwest::header::HeaderMap, HttpError> {
    let mut header_map = reqwest::header::HeaderMap::new();
    if headers.len() > 16 {
        return Err(HttpError::InvalidRequest);
    }
    for (name, value) in headers {
        let name = reqwest::header::HeaderName::from_bytes(name.as_bytes())
            .map_err(|_| HttpError::InvalidRequest)?;
        if !matches!(
            name.as_str(),
            "cookie"
                | "referer"
                | "origin"
                | "authorization"
                | "apiuser"
                | "apikey"
                | "x-api-key"
                | "x-fbx-app-auth"
                | SESSION_HEADER
        ) || header_map.contains_key(&name)
            || value.len() > 4096
        {
            return Err(HttpError::InvalidRequest);
        }
        if matches!(name.as_str(), "referer" | "origin") {
            let source = url::Url::parse(value).map_err(|_| HttpError::InvalidRequest)?;
            if source.origin() != url.origin()
                || !source.username().is_empty()
                || source.password().is_some()
                || source.query().is_some()
                || source.fragment().is_some()
            {
                return Err(HttpError::InvalidRequest);
            }
        }
        let mut value =
            reqwest::header::HeaderValue::from_str(value).map_err(|_| HttpError::InvalidRequest)?;
        value.set_sensitive(true);
        header_map.insert(name, value);
    }
    Ok(header_map)
}

fn build_http_request(
    client: &reqwest::Client,
    url: url::Url,
    body: HttpRequestBody,
    header_map: reqwest::header::HeaderMap,
    request_timeout: Duration,
) -> Result<reqwest::Request, HttpError> {
    let length_limit = if matches!(
        body,
        HttpRequestBody::Json(_)
            | HttpRequestBody::JsonPut(_)
            | HttpRequestBody::JsonPatch(_)
            | HttpRequestBody::JsonDelete(_)
            | HttpRequestBody::Xml(_)
    ) {
        MAX_JSON_BYTES as u64
    } else {
        MAX_MULTIPART_BYTES
    };
    let json = |request: reqwest::RequestBuilder, bytes: Vec<u8>| {
        if bytes.is_empty() || bytes.len() > MAX_JSON_BYTES {
            return Err(HttpError::InvalidRequest);
        }
        Ok(request
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .body(bytes))
    };
    let request = match body {
        HttpRequestBody::Empty
        | HttpRequestBody::Read
        | HttpRequestBody::Download
        | HttpRequestBody::TorrentDownload => client.get(url),
        HttpRequestBody::TorrentPost(bytes) => {
            if bytes.len() > MAX_BODY_BYTES {
                return Err(HttpError::InvalidRequest);
            }
            client
                .post(url)
                .header(reqwest::header::CONTENT_TYPE, "application/octet-stream")
                .body(bytes)
        }
        HttpRequestBody::TriblerTorrentPut(bytes) => {
            if bytes.is_empty() || bytes.len() > MAX_BODY_BYTES {
                return Err(HttpError::InvalidRequest);
            }
            client
                .put(url)
                .header(reqwest::header::CONTENT_TYPE, "applications/x-bittorrent")
                .body(bytes)
        }
        HttpRequestBody::Form(fields) => {
            validate_fields(&fields)?;
            let encoded = url::form_urlencoded::Serializer::new(String::new())
                .extend_pairs(&fields)
                .finish();
            if encoded.len() > MAX_FIELD_BYTES {
                return Err(HttpError::InvalidRequest);
            }
            client
                .post(url)
                .header(
                    reqwest::header::CONTENT_TYPE,
                    "application/x-www-form-urlencoded",
                )
                .body(encoded)
        }
        HttpRequestBody::Multipart {
            fields,
            file_name,
            field_name,
            file,
        } => {
            validate_fields(&fields)?;
            if file.len() > MAX_BODY_BYTES
                || !safe_part_name(&file_name, 128)
                || !safe_part_name(&field_name, 64)
            {
                return Err(HttpError::InvalidRequest);
            }
            let mime = if file_name.ends_with(".nzb") {
                "application/x-nzb"
            } else {
                "application/x-bittorrent"
            };
            let part = reqwest::multipart::Part::bytes(file)
                .file_name(file_name)
                .mime_str(mime)
                .map_err(|_| HttpError::InvalidRequest)?;
            let mut form = reqwest::multipart::Form::new().part(field_name, part);
            for (name, value) in fields {
                form = form.text(name, value);
            }
            client.post(url).multipart(form)
        }
        HttpRequestBody::Json(bytes) => json(client.post(url), bytes)?,
        HttpRequestBody::JsonPut(bytes) => json(client.put(url), bytes)?,
        HttpRequestBody::JsonPatch(bytes) => json(client.patch(url), bytes)?,
        HttpRequestBody::JsonDelete(bytes) => json(client.delete(url), bytes)?,
        HttpRequestBody::Xml(bytes) => {
            if bytes.is_empty() || bytes.len() > MAX_JSON_BYTES {
                return Err(HttpError::InvalidRequest);
            }
            client
                .post(url)
                .header(reqwest::header::CONTENT_TYPE, "text/xml")
                .body(bytes)
        }
    }
    .headers(header_map)
    .header(reqwest::header::ACCEPT_ENCODING, "gzip, deflate, br")
    .timeout(request_timeout)
    .build()
    .map_err(|_| HttpError::InvalidRequest)?;
    if request
        .headers()
        .get(reqwest::header::CONTENT_LENGTH)
        .is_some_and(|value| {
            value
                .to_str()
                .ok()
                .and_then(|value| value.parse::<u64>().ok())
                .is_none_or(|size| size > length_limit)
        })
    {
        return Err(HttpError::InvalidRequest);
    }
    Ok(request)
}

fn parse_content_encoding(
    headers: &reqwest::header::HeaderMap,
) -> Result<Option<Compression>, HttpError> {
    let mut encodings = headers.get_all(reqwest::header::CONTENT_ENCODING).iter();
    let encoding = match encodings.next().map(|v| v.as_bytes().trim_ascii()) {
        None => None,
        Some(v) if v.eq_ignore_ascii_case(b"identity") => None,
        Some(v) if v.eq_ignore_ascii_case(b"gzip") => Some(Compression::Gzip),
        Some(v) if v.eq_ignore_ascii_case(b"deflate") => Some(Compression::Deflate),
        Some(v) if v.eq_ignore_ascii_case(b"br") => Some(Compression::Brotli),
        _ => return Err(HttpError::InvalidResponse),
    };
    if encodings.next().is_some() {
        return Err(HttpError::InvalidResponse);
    }
    Ok(encoding)
}

fn parse_set_cookies(headers: &reqwest::header::HeaderMap) -> Result<Vec<String>, HttpError> {
    let mut set_cookies = Vec::new();
    for value in headers.get_all(reqwest::header::SET_COOKIE) {
        if set_cookies.len() >= 8 || value.as_bytes().len() > 4096 {
            return Err(HttpError::InvalidResponse);
        }
        set_cookies.push(
            value
                .to_str()
                .map_err(|_| HttpError::InvalidResponse)?
                .to_owned(),
        );
    }
    Ok(set_cookies)
}

fn parse_session_id(headers: &reqwest::header::HeaderMap) -> Result<Option<String>, HttpError> {
    match headers.get(SESSION_HEADER) {
        None => Ok(None),
        Some(value) => {
            let value = value.to_str().map_err(|_| HttpError::InvalidResponse)?;
            if value.is_empty()
                || value.len() > MAX_SESSION_ID_BYTES
                || !value.bytes().all(|b| b.is_ascii_graphic())
            {
                return Err(HttpError::InvalidResponse);
            }
            Ok(Some(value.to_owned()))
        }
    }
}

async fn is_cloudflare_403_response(
    response: &mut reqwest::Response,
    read_timeout: Duration,
) -> Result<bool, HttpError> {
    let headers = response.headers().clone();
    let encoding = parse_content_encoding(&headers).ok().flatten();
    let mut raw = Vec::new();
    while raw.len() < policy::CLOUDFLARE_SNIPPET_BYTES {
        let Some(chunk) = tokio::time::timeout(read_timeout, response.chunk())
            .await
            .map_err(|_| HttpError::Timeout)?
            .map_err(classify)?
        else {
            break;
        };
        let remaining = policy::CLOUDFLARE_SNIPPET_BYTES - raw.len();
        raw.extend_from_slice(&chunk[..chunk.len().min(remaining)]);
    }
    let body = if let Some(encoding) = encoding {
        let limit = policy::CLOUDFLARE_SNIPPET_BYTES;
        tokio::task::spawn_blocking(move || decode_prefix(&raw, encoding, limit).unwrap_or(raw))
            .await
            .map_err(|_| HttpError::LocalUnavailable { timeout: false })?
    } else {
        raw
    };
    Ok(policy::is_cloudflare_challenge_body(&headers, &body))
}

fn decode_prefix(body: &[u8], encoding: Compression, limit: usize) -> Option<Vec<u8>> {
    use std::io::Read;
    let mut plain = Vec::new();
    let decoder: Box<dyn Read + '_> = match encoding {
        Compression::Gzip => Box::new(flate2::read::MultiGzDecoder::new(body)),
        Compression::Deflate => Box::new(flate2::read::ZlibDecoder::new(body)),
        Compression::Brotli => Box::new(brotli_decompressor::Decompressor::new(body, 4096)),
    };
    let _ = decoder.take(limit as u64).read_to_end(&mut plain);
    (!plain.is_empty()).then_some(plain)
}

fn decode(body: &[u8], encoding: Compression, limit: usize) -> Result<Vec<u8>, HttpError> {
    use std::io::Read;
    let mut plain = Vec::new();
    let decoder: Box<dyn Read + '_> = match encoding {
        Compression::Gzip => Box::new(flate2::read::MultiGzDecoder::new(body)),
        Compression::Deflate => Box::new(flate2::read::ZlibDecoder::new(body)),
        Compression::Brotli => Box::new(brotli_decompressor::Decompressor::new(body, 4096)),
    };
    decoder
        .take(limit as u64 + 1)
        .read_to_end(&mut plain)
        .map_err(|_| HttpError::InvalidResponse)?;
    if plain.len() > limit {
        return Err(HttpError::ResponseTooLarge);
    }
    Ok(plain)
}

fn safe_part_name(value: &str, limit: usize) -> bool {
    !value.is_empty()
        && value.len() <= limit
        && !value
            .chars()
            .any(|c| c.is_control() || matches!(c, '/' | '\\' | '"'))
}
fn validate_fields(fields: &[(String, String)]) -> Result<(), HttpError> {
    if fields.len() > 64
        || fields.iter().any(|(name, _)| !safe_part_name(name, 64))
        || fields
            .iter()
            .try_fold(0usize, |size, (name, value)| {
                size.checked_add(name.len())?.checked_add(value.len())
            })
            .is_none_or(|size| size > MAX_FIELD_BYTES)
    {
        return Err(HttpError::InvalidRequest);
    }
    Ok(())
}
fn is_certificate_trust_failure(error: &(dyn std::error::Error + 'static)) -> bool {
    const MAX_ERROR_SOURCE_DEPTH: usize = 16;
    let mut source = Some(error);
    for _ in 0..MAX_ERROR_SOURCE_DEPTH {
        let Some(error) = source else {
            return false;
        };
        if matches!(
            error.downcast_ref::<rustls::Error>(),
            Some(rustls::Error::InvalidCertificate(_))
        ) {
            return true;
        }
        source = error
            .downcast_ref::<std::io::Error>()
            .and_then(|error| {
                error
                    .get_ref()
                    .map(|inner| inner as &(dyn std::error::Error + 'static))
            })
            .or_else(|| error.source());
    }
    false
}

fn classify(error: reqwest::Error) -> HttpError {
    if error.is_timeout() {
        HttpError::Timeout
    } else {
        HttpError::Transport
    }
}

fn retry_after(value: &str) -> Option<u32> {
    if let Ok(seconds) = value.parse::<u64>() {
        return Some(seconds.min(86400) as u32);
    }
    let date = chrono::DateTime::parse_from_rfc2822(value)
        .ok()?
        .timestamp();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_secs();
    Some(
        date.saturating_sub(i64::try_from(now).ok()?)
            .clamp(1, 86400) as u32,
    )
}

#[cfg(test)]
mod tests {
    #[test]
    fn certificate_trust_detection_is_structured_and_bounded() {
        let certificate =
            rustls::Error::InvalidCertificate(rustls::CertificateError::UnknownIssuer);
        assert!(super::is_certificate_trust_failure(&certificate));
        let wrapped = std::io::Error::other(certificate);
        assert!(super::is_certificate_trust_failure(&wrapped));
        assert!(!super::is_certificate_trust_failure(
            &std::io::Error::other("invalid peer certificate: UnknownIssuer")
        ));
        assert!(!super::is_certificate_trust_failure(
            &rustls::Error::General("certificate text".into())
        ));
        let mut deep: Box<dyn std::error::Error + Send + Sync> = Box::new(wrapped);
        for _ in 0..20 {
            deep = Box::new(std::io::Error::other(deep));
        }
        assert!(
            !super::is_certificate_trust_failure(deep.as_ref()),
            "bounded traversal must stop"
        );
    }

    use super::*;
    use axum::{Router, response::IntoResponse, routing::get};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[test]
    fn local_certificate_exceptions_require_local_destinations() {
        for host in [
            "localhost",
            "127.0.0.1",
            "10.0.0.1",
            "172.16.0.1",
            "192.168.1.1",
            "[::1]",
            "[fd00::1]",
            "[::ffff:10.0.0.2]",
            "[fe80::1]",
            "169.254.1.2",
        ] {
            assert!(local_destination(
                &url::Url::parse(&format!("https://{host}")).unwrap()
            ));
        }
        for host in [
            "localhost.example",
            "example.local",
            "127.0.0.1.example",
            "8.8.8.8",
            "172.32.0.1",
            "0.0.0.0",
            "[::]",
            "[::ffff:8.8.8.8]",
            "[2001:db8::1]",
        ] {
            assert!(!local_destination(
                &url::Url::parse(&format!("https://{host}")).unwrap()
            ));
        }
    }

    #[tokio::test]
    async fn provider_certificate_policy_covers_api_and_signed_downloads() {
        use rustls::pki_types::{CertificateDer, PrivatePkcs8KeyDer};
        let config = rustls::ServerConfig::builder_with_provider(Arc::new(
            rustls::crypto::aws_lc_rs::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(
            vec![CertificateDer::from(
                include_bytes!("../../tests/fixtures/remote-tls/leaf.cert.der").to_vec(),
            )],
            PrivatePkcs8KeyDer::from(
                include_bytes!("../../tests/fixtures/remote-tls/leaf.key.der").to_vec(),
            )
            .into(),
        )
        .unwrap();
        let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(config));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("https://{}/", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            loop {
                let (socket, _) = listener.accept().await.unwrap();
                if let Ok(mut stream) = acceptor.accept(socket).await {
                    let mut buf = [0; 1024];
                    stream.read_exact(&mut buf[..3]).await.unwrap();
                    stream
                        .write_all(
                            b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok",
                        )
                        .await
                        .unwrap();
                    stream.shutdown().await.unwrap();
                }
            }
        });
        for policy in [
            CertificateValidation::Enabled,
            CertificateValidation::DisabledLocal,
            CertificateValidation::DisabledEverywhere,
        ] {
            let client = HttpClient::with_validation(policy).unwrap();
            let op = client.operation(Uuid::new_v4()).unwrap();
            let result = op.request(&url, &[], &[], HttpRequestBody::Empty).await;
            if policy == CertificateValidation::Enabled {
                assert!(matches!(result, Err(HttpError::Transport)));
            } else {
                assert_eq!(result.unwrap().body, b"ok");
            }
            let download = op.get_locator(&url.parse().unwrap(), &[]).await;
            if policy == CertificateValidation::Enabled {
                assert_eq!(download, Err(HttpError::Transport));
            } else {
                assert_eq!(download.unwrap(), b"ok");
            }
        }
        server.abort();
    }

    #[tokio::test]
    async fn private_post_payloads_status_and_cookie_bounds() {
        use axum::{
            body::Bytes,
            http::{HeaderMap, StatusCode},
            routing::post,
        };
        let app = Router::new()
            .route(
                "/form",
                post(|headers: HeaderMap, body: Bytes| async move {
                    assert_eq!(headers["cookie"], "SID=private");
                    assert_eq!(body, "password=a%26b%3D%2B&username=user");
                    (
                        StatusCode::CONFLICT,
                        [("set-cookie", "SID=secret; HttpOnly")],
                        "rejected",
                    )
                }),
            )
            .route(
                "/multipart",
                post(|headers: HeaderMap, body: Bytes| async move {
                    assert!(
                        headers["content-type"]
                            .to_str()
                            .unwrap()
                            .starts_with("multipart/form-data; boundary=")
                    );
                    let body = String::from_utf8(body.to_vec()).unwrap();
                    assert!(body.contains("name=\"torrents\"; filename=\"item.torrent\""));
                    assert!(body.contains("application/x-bittorrent"));
                    assert!(body.contains("TORRENT_BYTES"));
                    assert!(body.contains("name=\"category\""));
                    "accepted"
                }),
            )
            .route(
                "/cookies",
                get(|| async { ([("set-cookie", "s".repeat(4097))], "body") }),
            )
            .route(
                "/failure",
                get(|| async { (StatusCode::INTERNAL_SERVER_ERROR, "private") }),
            );
        let app = app.route("/status/{code}", get(|axum::extract::Path(code): axum::extract::Path<u16>, headers: HeaderMap| async move {
            assert!(headers.get("cookie").is_none(), "No ambient cookie jar after a SID response");
            StatusCode::from_u16(code).unwrap()
        }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let client = HttpClient::new().unwrap();
        let operation = client.operation(Uuid::new_v4()).unwrap();
        let response = operation
            .request(
                &format!("{base}/form"),
                &[],
                &[("Cookie".into(), "SID=private".into())],
                HttpRequestBody::Form(vec![
                    ("password".into(), "a&b=+".into()),
                    ("username".into(), "user".into()),
                ]),
            )
            .await
            .unwrap();
        assert_eq!(response.status, 409);
        assert_eq!(response.set_cookies, ["SID=secret; HttpOnly"]);
        let response = operation
            .request(
                &format!("{base}/multipart"),
                &[],
                &[],
                HttpRequestBody::Multipart {
                    fields: vec![("category".into(), "tv".into())],
                    file_name: "item.torrent".into(),
                    field_name: "torrents".into(),
                    file: b"TORRENT_BYTES".to_vec(),
                },
            )
            .await
            .unwrap();
        assert_eq!(response.status, 200);
        assert_eq!(
            operation
                .get(&format!("{base}/failure"), &[])
                .await
                .unwrap_err(),
            HttpError::Transport,
            "Indexer GET retains non-success classification while qbit can inspect rejection statuses"
        );
        assert!(matches!(
            operation
                .request(&format!("{base}/cookies"), &[], &[], HttpRequestBody::Empty)
                .await,
            Err(HttpError::InvalidResponse)
        ));
        for headers in [
            vec![("Host".into(), "other".into())],
            vec![("Origin".into(), "http://other.invalid".into())],
            vec![("Cookie".into(), "injected\r\nX-Header: value".into())],
        ] {
            assert!(matches!(
                operation
                    .request(
                        &format!("{base}/form"),
                        &[],
                        &headers,
                        HttpRequestBody::Empty
                    )
                    .await,
                Err(HttpError::InvalidRequest)
            ));
        }
        assert!(
            matches!(
                operation
                    .request(
                        &base,
                        &[],
                        &[],
                        HttpRequestBody::Form(vec![("p".into(), "&".repeat(MAX_FIELD_BYTES))])
                    )
                    .await,
                Err(HttpError::InvalidRequest)
            ),
            "Encoded form limit also covers percent expansion"
        );
        assert!(matches!(
            operation
                .request(
                    &base,
                    &[],
                    &[],
                    HttpRequestBody::Multipart {
                        fields: vec![],
                        file_name: "a.torrent".into(),
                        field_name: "torrents".into(),
                        file: vec![0; MAX_BODY_BYTES + 1]
                    }
                )
                .await,
            Err(HttpError::InvalidRequest)
        ));
        assert!(matches!(
            operation
                .request(
                    &base,
                    &[],
                    &[],
                    HttpRequestBody::Multipart {
                        fields: vec![("category".into(), "x".repeat(MAX_FIELD_BYTES + 1))],
                        file_name: "a.torrent".into(),
                        field_name: "torrents".into(),
                        file: vec![]
                    }
                )
                .await,
            Err(HttpError::InvalidRequest)
        ));
        for bytes in [Vec::new(), vec![0; MAX_JSON_BYTES + 1]] {
            assert!(matches!(
                operation
                    .request(&base, &[], &[], HttpRequestBody::JsonPatch(bytes))
                    .await,
                Err(HttpError::InvalidRequest)
            ));
        }
        for status in [400, 404] {
            let response = operation
                .request(
                    &format!("{base}/status/{status}"),
                    &[],
                    &[],
                    HttpRequestBody::Empty,
                )
                .await
                .unwrap();
            assert_eq!(response.status, status);
        }
        server.abort();
        let _ = server.await;
    }
    #[tokio::test]
    async fn private_locators_preserve_signed_queries_without_relaxing_endpoint_validation() {
        let app = Router::new().route(
            "/file",
            get(|uri: axum::http::Uri| async move { uri.query().unwrap_or_default().to_owned() }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let host = listener.local_addr().unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let client = HttpClient::new().unwrap();
        let operation = client.operation(Uuid::new_v4()).unwrap();
        let query = "signed=A%2fb%3D;48;download&bare&other=1+2";
        let url = url::Url::parse(&format!("http://{host}/file?{query}")).unwrap();
        assert_eq!(
            operation.get_locator(&url, &[]).await.unwrap(),
            query.as_bytes()
        );
        assert_eq!(
            operation.get(url.as_str(), &[]).await.unwrap_err(),
            HttpError::InvalidRequest
        );
        for invalid in [
            format!("http://user:pass@{host}/file"),
            format!("http://{host}/file#fragment"),
            format!("ftp://{host}/file"),
            format!("http://{host}/file?{}", "x".repeat(16384)),
        ] {
            assert_eq!(
                operation
                    .get_locator(&url::Url::parse(&invalid).unwrap(), &[])
                    .await
                    .unwrap_err(),
                HttpError::InvalidRequest
            );
        }
        server.abort();
    }

    #[test]
    fn indexer_locators_use_the_configured_origin_and_restricted_dns() {
        for address in [
            "127.0.0.1",
            "10.0.0.1",
            "169.254.1.1",
            "::1",
            "::ffff:192.168.0.1",
            "fd00::1",
        ] {
            assert!(non_public(address.parse().unwrap()));
        }
        assert!(!non_public("1.1.1.1".parse().unwrap()));
        let local = url::Url::parse("http://127.0.0.1:9117/api").unwrap();
        let remote = url::Url::parse("https://index.example/api").unwrap();
        assert!(restrict_locator(&remote, &local).is_err());
        restrict_locator(&local, &local.join("/download").unwrap()).unwrap();
        restrict_locator(&remote, &remote.join("/download").unwrap()).unwrap();
    }

    #[tokio::test]
    async fn redirect_scope_and_decoded_response_limits() {
        use axum::http::StatusCode;
        use std::io::Write;
        const MAGNET: &str = "magnet:?xt=urn:btih:0123456789012345678901234567890123456789&tr=https%3A%2F%2Ftracker.invalid";
        let app = Router::new()
            .route(
                "/magnet",
                get(|| async { (StatusCode::FOUND, [("location", MAGNET)]) }),
            )
            .route(
                "/loop",
                get(|| async { (StatusCode::TEMPORARY_REDIRECT, [("location", "/loop")]) }),
            )
            .route(
                "/ssrf-link-local",
                // Reasoning: #891 allows SSRF-safe cross-origin redirects on reads/downloads;
                // link-local and private IP redirects remain blocked with HttpError::Redirect.
                get(|| async {
                    (
                        StatusCode::MOVED_PERMANENTLY,
                        [("location", "http://169.254.169.254/latest/meta-data")],
                    )
                }),
            )
            .route(
                "/ssrf-private",
                get(|| async {
                    (
                        StatusCode::FOUND,
                        [("location", "http://10.0.0.1/internal")],
                    )
                }),
            )
            .route(
                "/bad",
                get(|| async { (StatusCode::FOUND, [("location", "magnet:?xt=no")]) }),
            )
            .route(
                "/file",
                get(|| async {
                    (
                        StatusCode::PERMANENT_REDIRECT,
                        [("location", "/gzip?token=A%2fb;raw")],
                    )
                }),
            )
            .route(
                "/gzip",
                get(
                    |uri: axum::http::Uri, headers: axum::http::HeaderMap| async move {
                        assert_eq!(uri.query(), Some("token=A%2fb;raw"));
                        assert_eq!(headers["cookie"], "private");
                        // Reasoning: #891 advertises Brotli (`br`) alongside gzip and deflate.
                        assert_eq!(headers["accept-encoding"], "gzip, deflate, br");
                        let mut encoder =
                            flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
                        encoder.write_all(&vec![b'a'; MAX_BODY_BYTES + 1]).unwrap();
                        ([("content-encoding", "GZip")], encoder.finish().unwrap())
                    },
                ),
            )
            .route(
                "/zlib",
                get(|| async {
                    let mut encoder =
                        flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
                    encoder.write_all(b"deflated").unwrap();
                    ([("content-encoding", "deflate")], encoder.finish().unwrap())
                }),
            )
            .route(
                "/brotli",
                get(|| async {
                    let mut out = Vec::new();
                    {
                        let mut encoder = brotli::CompressorWriter::new(&mut out, 4096, 4, 22);
                        encoder.write_all(b"brotli-decoded").unwrap();
                    }
                    ([("content-encoding", "br")], out)
                }),
            )
            .route(
                "/brotli-bomb",
                get(|| async {
                    let mut out = Vec::new();
                    {
                        let mut encoder = brotli::CompressorWriter::new(&mut out, 4096, 4, 22);
                        encoder.write_all(&vec![b'b'; MAX_BODY_BYTES + 1]).unwrap();
                    }
                    ([("content-encoding", "br")], out)
                }),
            )
            .route(
                "/brotli-bad",
                get(|| async { ([("content-encoding", "br")], b"not-valid-brotli".to_vec()) }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = url::Url::parse(&format!("http://{}", listener.local_addr().unwrap())).unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let client = HttpClient::new().unwrap();
        let operation = client.operation(Uuid::new_v4()).unwrap();
        let headers = [("cookie".into(), "private".into())];
        for path in ["loop", "ssrf-link-local", "ssrf-private", "bad"] {
            assert!(
                matches!(
                    operation
                        .get_torrent(&base.join(path).unwrap(), &headers)
                        .await,
                    Err(HttpError::Redirect)
                ),
                "{path}"
            );
        }
        let magnet = base.join("magnet").unwrap();
        assert!(
            matches!(operation.get_torrent(&magnet,&headers).await.unwrap(),crate::providers::qbittorrent::AddSource::Magnet(value) if value == MAGNET)
        );
        assert_eq!(
            operation.get_locator(&magnet, &headers).await.unwrap_err(),
            HttpError::Redirect
        );
        let file = base.join("file").unwrap();
        // The same gzip body is a valid listing but exceeds the metainfo ceiling after decoding.
        assert_eq!(
            operation.get_locator(&file, &headers).await.unwrap_err(),
            HttpError::ResponseTooLarge
        );
        assert_eq!(
            operation
                .request(file.as_str(), &[], &headers, HttpRequestBody::Read)
                .await
                .unwrap()
                .body
                .len(),
            MAX_BODY_BYTES + 1
        );
        assert_eq!(
            operation
                .get(base.join("zlib").unwrap().as_str(), &[])
                .await
                .unwrap(),
            b"deflated"
        );
        assert_eq!(
            operation
                .get(base.join("brotli").unwrap().as_str(), &[])
                .await
                .unwrap(),
            b"brotli-decoded"
        );
        assert_eq!(
            operation
                .get_locator(&base.join("brotli-bomb").unwrap(), &[])
                .await
                .unwrap_err(),
            HttpError::ResponseTooLarge
        );
        assert_eq!(
            operation
                .get(base.join("brotli-bad").unwrap().as_str(), &[])
                .await
                .unwrap_err(),
            HttpError::InvalidResponse
        );
        server.abort();
    }

    #[test]
    fn redirect_ssrf_guard_and_push_host_policy_rules() {
        let public_a = url::Url::parse("https://tracker.example/api").unwrap();
        let public_b = url::Url::parse("https://cdn.example/dl/file.torrent").unwrap();
        assert_eq!(
            policy::validate_redirect_hop(&public_a, &public_b, true, None),
            Ok(true)
        );
        for blocked in [
            "http://127.0.0.1:8080/secret",
            "http://[::1]:8080/secret",
            "http://localhost/secret",
            "http://sub.localhost/secret",
            "http://169.254.169.254/latest/meta-data",
            "http://[fe80::1]/",
            "http://[fd00:ec2::254]/",
            "http://10.0.0.1/internal",
            "http://172.16.0.1/internal",
            "http://192.168.1.1/router",
            "http://100.64.0.1/cgnat",
            "http://[fc00::1]/ula",
            "http://[::ffff:127.0.0.1]/mapped",
            "http://0.0.0.0/unspec",
            "ftp://cdn.example/file",
        ] {
            let target = url::Url::parse(blocked).unwrap();
            assert_eq!(
                policy::validate_redirect_hop(&public_a, &target, true, None),
                Err(HttpError::Redirect),
                "{blocked}"
            );
        }
        // Local -> public marks public_seen = true, so a later hop back to loopback is rejected.
        let local_a = url::Url::parse("http://127.0.0.1:9117/api").unwrap();
        let local_b = url::Url::parse("http://127.0.0.1:9118/dl").unwrap();
        assert_eq!(
            policy::validate_redirect_hop(&local_a, &local_b, false, None),
            Ok(false)
        );
        assert_eq!(
            policy::validate_redirect_hop(&local_a, &public_b, false, None),
            Ok(true)
        );
        assert_eq!(
            policy::validate_redirect_hop(&public_b, &local_a, true, None),
            Err(HttpError::Redirect)
        );
        // PushHostPolicy default allows public cross-origin hosts and rejects loopback/private/link-local.
        let default_policy = PushHostPolicy::default();
        assert!(default_policy.allows_download(&public_b, Some(&local_a)));
        assert!(default_policy.allows_download(&local_a.join("/dl").unwrap(), Some(&local_a)));
        assert!(!default_policy.allows_download(&local_b, Some(&local_a)));
        assert!(
            !default_policy
                .allows_download(&url::Url::parse("http://169.254.169.254/dl").unwrap(), None)
        );
        assert!(
            !default_policy.allows_download(&url::Url::parse("http://10.0.0.5/dl").unwrap(), None)
        );
        // Explicit host policy permits named local host:port while still refusing link-local.
        let custom = PushHostPolicy::from_entries(["127.0.0.1:9118", "proxy.lan"]).unwrap();
        assert!(custom.allows_download(&local_b, None));
        assert!(!custom.allows_download(&local_a, None));
        assert!(PushHostPolicy::from_entries(["169.254.169.254"]).is_err());
        assert!(PushHostPolicy::from_entries(["*"]).is_err());
    }

    #[tokio::test]
    async fn bounds_cooldowns_and_cancelled_leases_preserve_transport_safety() {
        let app = Router::new()
            .route("/ok", get(|| async { "okay" }))
            .route(
                "/redirect",
                get(|| async { (axum::http::StatusCode::FOUND, [("location", "/ok")]) }),
            )
            .route(
                "/rate",
                get(|| async {
                    (
                        axum::http::StatusCode::TOO_MANY_REQUESTS,
                        [("retry-after", "900000")],
                        "PRIVATE_BODY_SENTINEL",
                    )
                }),
            )
            .route(
                "/encoded",
                get(|| async { ([("content-encoding", "gzip")], "not decompressed") }),
            )
            .route(
                "/large",
                get(|| async { "x".repeat(MAX_RESPONSE_BYTES + 1).into_response() }),
            )
            .route(
                "/slow",
                get(|| async {
                    tokio::time::sleep(Duration::from_secs(1)).await;
                    "late"
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let client = Arc::new(HttpClient::new().unwrap());
        let id = Uuid::new_v4();
        let operation = client.operation(id).unwrap();
        assert!(matches!(client.operation(id), Err(HttpError::Busy)));
        assert_eq!(
            operation.get(&format!("{base}/ok"), &[]).await.unwrap(),
            b"okay"
        );
        // An explicitly read-only GET may follow a same-origin Location.
        assert_eq!(
            operation
                .get(&format!("{base}/redirect"), &[])
                .await
                .unwrap(),
            b"okay"
        );
        assert!(matches!(
            operation
                .request(
                    &format!("{base}/redirect"),
                    &[],
                    &[],
                    HttpRequestBody::Empty
                )
                .await,
            Err(HttpError::Redirect)
        ));
        assert_eq!(
            operation
                .get(&format!("{base}/encoded"), &[])
                .await
                .unwrap_err(),
            HttpError::InvalidResponse
        );
        assert_eq!(
            operation
                .get(&format!("{base}/large"), &[])
                .await
                .unwrap_err(),
            HttpError::ResponseTooLarge
        );
        drop(operation);
        let mut limited = client.operation(Uuid::new_v4()).unwrap();
        limited.deadline = Instant::now() + STATUS_RESERVE + Duration::from_millis(40);
        assert_eq!(
            limited.get(&format!("{base}/slow"), &[]).await.unwrap_err(),
            HttpError::Timeout
        );
        drop(limited);
        let (started, ready) = tokio::sync::oneshot::channel();
        let task_client = client.clone();
        let slow = format!("{base}/slow");
        let cancelled = tokio::spawn(async move {
            let operation = task_client.operation(id).unwrap();
            started.send(()).unwrap();
            operation.get(&slow, &[]).await
        });
        ready.await.unwrap();
        cancelled.abort();
        let _ = cancelled.await;
        let recovered = client.operation(id).unwrap();
        drop(recovered);
        let mut held = Vec::new();
        for _ in 0..MAX_OPERATIONS {
            held.push(client.operation(Uuid::new_v4()).unwrap());
        }
        assert!(matches!(
            client.operation(Uuid::new_v4()),
            Err(HttpError::Busy)
        ));
        held.clear();
        let rate_id = Uuid::new_v4();
        let rate = client.operation(rate_id).unwrap();
        assert_eq!(
            rate.get(&format!("{base}/rate"), &[]).await.unwrap_err(),
            HttpError::RateLimited {
                retry_after_seconds: Some(86400)
            }
        );
        drop(rate);
        assert!(matches!(
            client.operation(rate_id),
            Err(HttpError::RateLimited {
                retry_after_seconds: Some(86400)
            })
        ));
        assert_eq!(retry_after("999999999"), Some(86400));
        // Malformed syntax tests rejection without assuming a distant date's weekday.
        assert_eq!(retry_after("invalid date"), None);
        let future = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs()
            + 120;
        let date = chrono::DateTime::from_timestamp(future as i64, 0)
            .unwrap()
            .to_rfc2822();
        assert!((118..=121).contains(&retry_after(&date).unwrap()));
        server.abort();
        let _ = server.await;
        // Unknown-length chunked bodies must be bounded while streaming, independently of Content-Length.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let oversized = tokio::spawn(async move {
            let (mut stream, _) = tokio::time::timeout(Duration::from_secs(5), listener.accept())
                .await
                .unwrap()
                .unwrap();
            let send = async {
                let mut headers = Vec::new();
                let mut byte = [0u8; 1];
                while !headers.ends_with(b"\r\n\r\n") && headers.len() < 32768 {
                    stream.read_exact(&mut byte).await?;
                    headers.push(byte[0]);
                }
                stream.write_all(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n").await?;
                let chunk = vec![b'x'; 65536];
                for _ in 0..=MAX_RESPONSE_BYTES / chunk.len() {
                    stream.write_all(b"10000\r\n").await?;
                    stream.write_all(&chunk).await?;
                    stream.write_all(b"\r\n").await?;
                }
                stream.write_all(b"0\r\n\r\n").await
            };
            let _ = tokio::time::timeout(Duration::from_secs(5), send).await;
        });
        let operation = client.operation(Uuid::new_v4()).unwrap();
        assert_eq!(
            operation.get(&url, &[]).await.unwrap_err(),
            HttpError::ResponseTooLarge
        );
        oversized.await.unwrap();
    }
    #[tokio::test]
    async fn health_provenance_distinguishes_local_pacing_from_dispatched_timeout() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let entered = Arc::new(AtomicUsize::new(0));
        let reached = Arc::new(tokio::sync::Notify::new());
        let notify = reached.clone();
        let seen = entered.clone();
        let app = axum::Router::new().route(
            "/slow",
            axum::routing::get(move || {
                let seen = seen.clone();
                let notify = notify.clone();
                async move {
                    seen.fetch_add(1, Ordering::SeqCst);
                    notify.notify_one();
                    tokio::time::sleep(Duration::from_secs(10)).await;
                    "late"
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/slow", listener.local_addr().unwrap());
        let task = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let client = HttpClient::new().unwrap();
        let issued = AtomicBool::new(false);
        let mut operation = client.operation(Uuid::new_v4()).unwrap();
        operation.observe_dispatch(&issued);
        assert!(matches!(
            operation.get("invalid", &[]).await,
            Err(HttpError::InvalidRequest)
        ));
        assert!(!issued.load(Ordering::SeqCst));
        operation.deadline = Instant::now() + STATUS_RESERVE + Duration::from_millis(40);
        operation.lane.state.lock().unwrap().next = Instant::now() + Duration::from_secs(1);
        assert_eq!(
            operation.get(&url, &[]).await.unwrap_err(),
            HttpError::LocalUnavailable { timeout: true }
        );
        assert_eq!(
            entered.load(Ordering::SeqCst),
            0,
            "local pacing never dispatched"
        );
        assert!(!issued.load(Ordering::SeqCst));
        drop(operation);
        let mut operation = client.operation(Uuid::new_v4()).unwrap();
        operation.observe_dispatch(&issued);
        operation.deadline = Instant::now() + STATUS_RESERVE + Duration::from_secs(1);
        {
            let request = operation.get(&url, &[]);
            tokio::pin!(request);
            tokio::select! {
                outcome = &mut request => panic!("request ended before handler-entry evidence: {outcome:?}"),
                started = tokio::time::timeout(Duration::from_secs(5), reached.notified()) => started.unwrap(),
            }
            assert!(issued.load(Ordering::SeqCst));
            assert_eq!(request.await.unwrap_err(), HttpError::Timeout);
        }
        assert_eq!(
            entered.load(Ordering::SeqCst),
            1,
            "network timeout follows actual dispatch"
        );
        // A prior successful/failed request cannot bless a later undispatched timeout.
        operation.deadline = Instant::now() + STATUS_RESERVE + Duration::from_millis(40);
        operation.lane.state.lock().unwrap().next = Instant::now() + Duration::from_secs(1);
        assert_eq!(
            operation.get(&url, &[]).await.unwrap_err(),
            HttpError::LocalUnavailable { timeout: true }
        );
        assert_eq!(entered.load(Ordering::SeqCst), 1);
        assert!(issued.load(Ordering::SeqCst), "dispatch evidence is sticky");
        task.abort();
        let _ = task.await;
    }

    #[tokio::test]
    async fn remote_dns_proxy_fails_closed_on_cross_origin_hostname_redirect() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let proxy_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let proxy_addr = proxy_listener.local_addr().unwrap();
        let internal_hits = Arc::new(AtomicUsize::new(0));
        let hits = internal_hits.clone();
        let proxy_server = tokio::spawn(async move {
            for _ in 0..5 {
                let Ok((mut stream, _)) = proxy_listener.accept().await else {
                    break;
                };
                let mut req = Vec::new();
                while !req.ends_with(b"\r\n\r\n") {
                    if stream.read_buf(&mut req).await.unwrap() == 0 {
                        break;
                    }
                }
                let text = String::from_utf8_lossy(&req);
                let first = text.lines().next().unwrap_or("");
                let response = if first.contains("internal-name")
                    || first.contains("localhost:8002")
                {
                    hits.fetch_add(1, Ordering::SeqCst);
                    "HTTP/1.1 200 OK\r\nContent-Length: 6\r\nConnection: close\r\n\r\nsecret"
                } else if first.contains("/same-origin") {
                    "HTTP/1.1 302 Found\r\nLocation: http://provider.example/final\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                } else if first.contains("/final") {
                    "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok"
                } else if first.contains("localhost:8001") {
                    "HTTP/1.1 302 Found\r\nLocation: http://localhost:8002/secret\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                } else {
                    "HTTP/1.1 302 Found\r\nLocation: http://internal-name:8080/secret\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                };
                stream.write_all(response.as_bytes()).await.unwrap();
            }
        });

        let proxy_url = crate::proxy::origin(&format!("http://{proxy_addr}")).unwrap();
        let proxy = reqwest::Proxy::all(proxy_url.clone()).unwrap();
        let builder = || {
            reqwest::Client::builder()
                .no_proxy()
                .proxy(proxy.clone())
                .redirect(reqwest::redirect::Policy::none())
                .retry(reqwest::retry::never())
                .timeout(Duration::from_secs(5))
        };
        let client = HttpClient {
            client: builder().build().unwrap(),
            public_dns: builder()
                .dns_resolver(Arc::new(crate::notifications::transport::PolicyResolver(
                    policy::non_public,
                )))
                .build()
                .unwrap(),
            allowlisted_dns: builder()
                .dns_resolver(Arc::new(crate::notifications::transport::PolicyResolver(
                    policy::always_denied_ip,
                )))
                .build()
                .unwrap(),
            dns_delegation: crate::proxy::DnsDelegation::from_proxy(&proxy_url, None),
            exception: None,
            gate: Arc::new(Semaphore::new(MAX_OPERATIONS)),
            lanes: Mutex::new(HashMap::new()),
        };

        // Same-origin redirect through the HTTP proxy still succeeds.
        let op = client.operation(Uuid::new_v4()).unwrap();
        let ok = op
            .get("http://provider.example/same-origin", &[])
            .await
            .unwrap();
        assert_eq!(ok, b"ok");
        drop(op);

        // Cross-origin hostname redirect fails closed without contacting the proxy for internal-name.
        let op = client.operation(Uuid::new_v4()).unwrap();
        assert_eq!(
            op.get("http://provider.example/cross-origin", &[])
                .await
                .unwrap_err(),
            HttpError::Redirect
        );
        drop(op);

        // Query-bearing loopback/localhost redirect to another port (SenderMode::Default) also
        // fails closed under a remote-DNS proxy so the proxy never resolves local services.
        let op = client.operation(Uuid::new_v4()).unwrap();
        assert_eq!(
            op.get(
                "http://localhost:8001/api",
                &[("t".into(), "tvsearch".into())]
            )
            .await
            .unwrap_err(),
            HttpError::Redirect
        );
        assert_eq!(internal_hits.load(Ordering::SeqCst), 0);
        proxy_server.abort();
    }
}
