//! SSRF host classification, redirect hop policy, release-push host allowlists,
//! and Cloudflare challenge classification for provider HTTP transport.
use super::HttpError;
use std::{collections::HashMap, net::IpAddr, time::Duration};

pub(super) const CLOUDFLARE_SNIPPET_BYTES: usize = 64 * 1024;
const SESSION_HEADER: &str = "x-transmission-session-id";
const PUSH_DNS_TIMEOUT: Duration = Duration::from_secs(2);

/// Rejects every IP address that is not globally routable unicast.
pub(crate) fn non_public(ip: IpAddr) -> bool {
    let ip = ip.to_canonical();
    if crate::notifications::transport::ip_denied(ip) || ip.is_loopback() {
        return true;
    }
    match ip {
        IpAddr::V4(addr) => {
            addr.is_private()
                || addr.is_documentation()
                || matches!(
                    addr.octets(),
                    [0 | 240..=255, ..]
                        | [100, 64..=127, ..]
                        | [192, 0, 0, _]
                        | [192, 88, 99, _]
                        | [198, 18..=19, ..]
                )
        }
        // Permit global unicast only, excluding special-use, documentation and 6to4.
        IpAddr::V6(addr) => {
            !matches!(addr.segments(), [0x2000..=0x3fff, ..])
                || matches!(
                    addr.segments(),
                    [0x2001, 0..=0x1ff | 0xdb8, ..] | [0x2002 | 0x3fff, ..]
                )
        }
    }
}

/// Addresses never permitted on redirect hops or cross-origin pushed URLs, even with
/// an explicit local host allowlist (link-local/cloud metadata, unspecified/0.0.0.0/8,
/// multicast, broadcast).
pub(crate) fn always_denied_ip(ip: IpAddr) -> bool {
    let ip = ip.to_canonical();
    if crate::notifications::transport::ip_denied(ip) {
        return true;
    }
    matches!(ip, IpAddr::V4(v4) if v4.octets()[0] == 0)
}

pub(crate) fn is_localhost_domain(host: &str) -> bool {
    let trimmed = host.trim_end_matches('.');
    trimmed.eq_ignore_ascii_case("localhost")
        || trimmed
            .rsplit_once('.')
            .is_some_and(|(_, suffix)| suffix.eq_ignore_ascii_case("localhost"))
}

pub(crate) fn is_public_host(url: &url::Url) -> bool {
    match url.host() {
        Some(url::Host::Ipv4(ip)) => !non_public(IpAddr::V4(ip)),
        Some(url::Host::Ipv6(ip)) => !non_public(IpAddr::V6(ip)),
        Some(url::Host::Domain(domain)) => !is_localhost_domain(domain),
        None => false,
    }
}

pub(super) fn is_loopback_host(url: &url::Url) -> bool {
    match url.host() {
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.to_canonical().is_loopback(),
        Some(url::Host::Domain(domain)) => is_localhost_domain(domain),
        None => false,
    }
}

pub(crate) fn is_denied_literal_ip(url: &url::Url) -> bool {
    match url.host() {
        Some(url::Host::Ipv4(ip)) => always_denied_ip(IpAddr::V4(ip)),
        Some(url::Host::Ipv6(ip)) => always_denied_ip(IpAddr::V6(ip)),
        _ => false,
    }
}

/// Validates one HTTP redirect hop (`current` -> `next`) under the SSRF guard.
/// Returns `Ok(next_public_seen)` indicating whether this hop or any earlier hop
/// crossed a public host (requiring `public_dns` and forbidding any later return
/// to loopback, link-local, or private IP ranges).
pub(super) fn validate_redirect_hop(
    current: &url::Url,
    next: &url::Url,
    public_seen: bool,
    allowlisted: Option<&PushHostPolicy>,
) -> Result<bool, HttpError> {
    if !matches!(next.scheme(), "http" | "https") || next.host().is_none() {
        return Err(HttpError::Redirect);
    }
    if is_denied_literal_ip(next) {
        return Err(HttpError::Redirect);
    }
    if next.origin() == current.origin() {
        return Ok(
            public_seen || (allowlisted.is_none_or(|p| !p.matches(next)) && is_public_host(next))
        );
    }
    let from_allowlisted = !public_seen && allowlisted.is_some_and(|p| p.matches(current));
    let next_allowlisted = allowlisted.is_some_and(|p| p.matches(next));
    let from_public = public_seen || (!from_allowlisted && is_public_host(current));
    let next_public = !next_allowlisted && is_public_host(next);
    if from_public {
        if !is_public_host(next) {
            return Err(HttpError::Redirect);
        }
        return Ok(true);
    }
    if next_allowlisted {
        return Ok(false);
    }
    if next_public {
        return Ok(true);
    }
    if (is_loopback_host(current) && is_loopback_host(next)) || current.host() == next.host() {
        return Ok(false);
    }
    Err(HttpError::Redirect)
}

/// Strips authentication, cookie, API key, session, and origin-bound headers when
/// following a redirect across an origin boundary.
pub(super) fn strip_cross_origin_headers(headers: &mut reqwest::header::HeaderMap) {
    for name in [
        "authorization",
        "proxy-authorization",
        "cookie",
        "apiuser",
        "apikey",
        "x-api-key",
        "x-fbx-app-auth",
        SESSION_HEADER,
        "origin",
        "referer",
    ] {
        headers.remove(name);
    }
}

pub(super) fn is_denied_address_error(error: &(dyn std::error::Error + 'static)) -> bool {
    const MAX_ERROR_SOURCE_DEPTH: usize = 16;
    let mut source = Some(error);
    for _ in 0..MAX_ERROR_SOURCE_DEPTH {
        let Some(error) = source else {
            return false;
        };
        if error
            .downcast_ref::<crate::notifications::transport::DeniedAddressError>()
            .is_some()
        {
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

/// One validated host (with optional port) explicitly allowed by [`PushHostPolicy`].
#[derive(Clone, Debug, PartialEq, Eq)]
struct PushHostEntry {
    host: String,
    port: Option<u16>,
}

/// Explicit host policy governing cross-origin HTTP `.torrent`/`.nzb` URLs and
/// magnet `&tr=` trackers accepted on `POST /api/v3/release/push`.
///
/// By default (`PushHostPolicy::default()`), cross-origin push downloads and trackers
/// are permitted only for public hosts (SSRF-guarded against loopback, private, and
/// link-local ranges). Operators running local cross-origin proxies (such as Jackett,
/// Prowlarr, or Autobrr on loopback/LAN) may explicitly allow specific `host` or
/// `host:port` entries via `HRRDARR_PUSH_ALLOWED_HOSTS`; link-local/metadata,
/// unspecified, multicast, and broadcast addresses are always denied.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PushHostPolicy {
    allowed_hosts: Vec<PushHostEntry>,
    test_dns: HashMap<String, Vec<IpAddr>>,
}

impl PushHostPolicy {
    pub fn from_env() -> Self {
        let Ok(raw) = std::env::var("HRRDARR_PUSH_ALLOWED_HOSTS") else {
            return Self::default();
        };
        let entries = raw
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .filter_map(|item| parse_host_entry(item).ok())
            .collect();
        Self {
            allowed_hosts: entries,
            test_dns: HashMap::new(),
        }
    }

    pub fn from_entries<I, S>(entries: I) -> Result<Self, &'static str>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let mut allowed_hosts = Vec::new();
        for entry in entries {
            allowed_hosts.push(parse_host_entry(entry.as_ref())?);
        }
        Ok(Self {
            allowed_hosts,
            test_dns: HashMap::new(),
        })
    }

    /// Test seam: supplies deterministic DNS answers for delegated URL / tracker checks.
    #[doc(hidden)]
    pub fn with_test_dns(mut self, entries: &[(&str, &[IpAddr])]) -> Self {
        for (host, ips) in entries {
            self.test_dns.insert(
                host.trim_end_matches('.').to_ascii_lowercase(),
                ips.to_vec(),
            );
        }
        self
    }

    async fn resolve_host(&self, host: &str, port: u16) -> Option<Vec<IpAddr>> {
        let key = host.trim_end_matches('.').to_ascii_lowercase();
        if let Some(ips) = self.test_dns.get(&key) {
            return Some(ips.clone());
        }
        let lookup = tokio::time::timeout(
            PUSH_DNS_TIMEOUT,
            tokio::net::lookup_host((host.to_owned(), port)),
        )
        .await
        .ok()?
        .ok()?;
        let ips: Vec<IpAddr> = lookup.map(|addr| addr.ip()).collect();
        (!ips.is_empty()).then_some(ips)
    }

    async fn verify_resolved_host(&self, url: &url::Url, default_port: u16) -> bool {
        let Some(host) = url.domain() else {
            return true;
        };
        let port = url.port_or_known_default().unwrap_or(default_port);
        let Some(ips) = self.resolve_host(host, port).await else {
            return false;
        };
        if self.matches(url) {
            ips.into_iter().all(|ip| !always_denied_ip(ip))
        } else {
            ips.into_iter().all(|ip| !non_public(ip))
        }
    }

    /// Validates an HTTP(S) `.torrent`/`.nzb` URL received on V3 release push,
    /// including DNS resolution for cross-origin hostnames before delegated fetches.
    pub(crate) async fn verify_download(
        &self,
        url: &url::Url,
        configured_endpoint: Option<&url::Url>,
    ) -> bool {
        if !self.allows_download(url, configured_endpoint) {
            return false;
        }
        if configured_endpoint.is_some_and(|ep| ep.origin() == url.origin()) {
            return true;
        }
        self.verify_resolved_host(url, 80).await
    }

    /// Validates a `&tr=` tracker URL carried on a pushed `magnet:` URI, including
    /// DNS resolution so non-allowlisted hostnames cannot target private/metadata IPs.
    pub(crate) async fn verify_magnet_tracker(
        &self,
        tracker: &url::Url,
        configured_endpoint: Option<&url::Url>,
    ) -> bool {
        if !self.allows_magnet_tracker(tracker, configured_endpoint) {
            return false;
        }
        if configured_endpoint.is_some_and(|ep| {
            matches!(tracker.scheme(), "http" | "https") && ep.origin() == tracker.origin()
        }) {
            return true;
        }
        let default_port = match tracker.scheme() {
            "https" => 443,
            "udp" => 80,
            _ => 80,
        };
        self.verify_resolved_host(tracker, default_port).await
    }

    pub(crate) fn matches(&self, url: &url::Url) -> bool {
        if is_denied_literal_ip(url) {
            return false;
        }
        let Some(host) = normalized_url_host(url) else {
            return false;
        };
        let port = url.port_or_known_default();
        self.allowed_hosts
            .iter()
            .any(|entry| entry.host == host && entry.port.is_none_or(|p| port == Some(p)))
    }

    /// Validates an HTTP(S) `.torrent`/`.nzb` URL received on V3 release push.
    pub(crate) fn allows_download(
        &self,
        url: &url::Url,
        configured_endpoint: Option<&url::Url>,
    ) -> bool {
        if !matches!(url.scheme(), "http" | "https")
            || url.host().is_none()
            || !url.username().is_empty()
            || url.password().is_some()
            || url.fragment().is_some()
            || is_denied_literal_ip(url)
        {
            return false;
        }
        if configured_endpoint.is_some_and(|ep| ep.origin() == url.origin()) {
            return true;
        }
        is_public_host(url) || self.matches(url)
    }

    /// Validates a `&tr=` tracker URL carried on a pushed `magnet:` URI.
    pub(crate) fn allows_magnet_tracker(
        &self,
        tracker: &url::Url,
        configured_endpoint: Option<&url::Url>,
    ) -> bool {
        if !matches!(tracker.scheme(), "https" | "http" | "udp")
            || tracker.host().is_none()
            || !tracker.username().is_empty()
            || tracker.password().is_some()
            || tracker.fragment().is_some()
            || is_denied_literal_ip(tracker)
        {
            return false;
        }
        if configured_endpoint.is_some_and(|ep| {
            matches!(tracker.scheme(), "http" | "https") && ep.origin() == tracker.origin()
        }) {
            return true;
        }
        is_public_host(tracker) || self.matches(tracker)
    }
}

fn normalized_url_host(url: &url::Url) -> Option<String> {
    match url.host()? {
        url::Host::Ipv4(ip) => Some(ip.to_string()),
        url::Host::Ipv6(ip) => Some(ip.to_string()),
        url::Host::Domain(domain) => Some(domain.trim_end_matches('.').to_ascii_lowercase()),
    }
}

fn parse_host_entry(raw: &str) -> Result<PushHostEntry, &'static str> {
    let raw = raw.trim();
    if raw.is_empty()
        || raw.len() > 260
        || raw.contains('*')
        || raw.contains('/')
        || raw.contains('\\')
        || raw.contains('@')
        || raw.chars().any(char::is_control)
    {
        return Err("invalid_push_allowed_host");
    }
    let parsed =
        url::Url::parse(&format!("http://{raw}")).map_err(|_| "invalid_push_allowed_host")?;
    if !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.path() != "/"
        || parsed.query().is_some()
        || parsed.fragment().is_some()
        || is_denied_literal_ip(&parsed)
    {
        return Err("invalid_push_allowed_host");
    }
    let host = normalized_url_host(&parsed).ok_or("invalid_push_allowed_host")?;
    // Only capture an explicit port when the entry wrote `:port` (ignore http default 80).
    let has_port = if raw.starts_with('[') {
        raw.rsplit_once("]:").is_some()
    } else {
        raw.contains(':')
    };
    let port = if has_port {
        let p = parsed
            .port_or_known_default()
            .filter(|p| *p != 0)
            .ok_or("invalid_push_allowed_host")?;
        Some(p)
    } else {
        None
    };
    Ok(PushHostEntry { host, port })
}

/// True when `cf-mitigated` indicates a Cloudflare challenge response.
pub(super) fn has_cloudflare_mitigated_header(headers: &reqwest::header::HeaderMap) -> bool {
    headers.get_all("cf-mitigated").iter().any(|value| {
        value.to_str().is_ok_and(|text| {
            text.split(',')
                .any(|part| part.trim().eq_ignore_ascii_case("challenge"))
        })
    })
}

fn has_cloudflare_server_headers(headers: &reqwest::header::HeaderMap) -> bool {
    headers.contains_key("cf-ray")
        || headers
            .get_all(reqwest::header::SERVER)
            .iter()
            .any(|value| {
                value
                    .to_str()
                    .is_ok_and(|text| text.to_ascii_lowercase().contains("cloudflare"))
            })
}

/// Inspects a bounded decoded response snippet from a 403/503 response for Cloudflare
/// interstitial/JS/Turnstile challenge signatures.
pub(super) fn is_cloudflare_challenge_body(
    headers: &reqwest::header::HeaderMap,
    body: &[u8],
) -> bool {
    if body.is_empty() {
        return false;
    }
    let snippet = &body[..body.len().min(CLOUDFLARE_SNIPPET_BYTES)];
    let text = String::from_utf8_lossy(snippet).to_ascii_lowercase();
    if text.contains("/cdn-cgi/challenge-platform/")
        || text.contains("__cf_chl_opt")
        || text.contains("__cf_chl_tk")
        || text.contains("cf-browser-verification")
        || text.contains("cf-challenge")
        || text.contains("cf_chl_prog")
        || (text.contains("jschl_vc") && text.contains("jschl_answer"))
        || text.contains("<title>just a moment...</title>")
        || text.contains("attention required! | cloudflare")
    {
        return true;
    }
    let cf_hint = has_cloudflare_server_headers(headers) || text.contains("cloudflare");
    cf_hint
        && (text.contains("checking your browser before accessing")
            || text.contains("enable javascript and cookies to continue")
            || (text.contains("verify you are human") && text.contains("ray id")))
}
