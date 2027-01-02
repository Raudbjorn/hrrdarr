//! Process-wide outbound routing, frozen after stored host overrides are loaded.
use crate::host::environment_value;
use reqwest::{Client, ClientBuilder, NoProxy, Proxy};
use std::sync::OnceLock;
use url::Url;

const INVALID: &str = "invalid_proxy_configuration";
static ROUTE: OnceLock<Option<ConfiguredRoute>> = OnceLock::new();
pub(crate) const LOCAL_BYPASS_ENTRIES: &str = "localhost,.localhost,127.0.0.0/8,::1,10.0.0.0/8,172.16.0.0/12,192.168.0.0/16,169.254.0.0/16,fc00::/7,fe80::/10";

struct ConfiguredRoute {
    proxy: Proxy,
    delegation: DnsDelegation,
}

#[derive(Clone, Default)]
pub(crate) struct DnsDelegation {
    remote_dns: bool,
    bypass_domains: Vec<String>,
}

impl DnsDelegation {
    pub(crate) fn from_proxy(url: &Url, bypass: Option<&str>) -> Self {
        let remote_dns = matches!(url.scheme(), "http" | "https" | "socks4a" | "socks5h");
        let bypass_domains = bypass
            .filter(|s| !s.is_empty())
            .map(|list| {
                list.split(',')
                    .map(str::trim)
                    .filter(|entry| {
                        !entry.is_empty()
                            && entry.parse::<ipnet::IpNet>().is_err()
                            && entry.parse::<std::net::IpAddr>().is_err()
                    })
                    .map(|entry| {
                        entry
                            .strip_prefix('.')
                            .unwrap_or(entry)
                            .to_ascii_lowercase()
                    })
                    .collect()
            })
            .unwrap_or_default();
        Self {
            remote_dns,
            bypass_domains,
        }
    }

    /// True when `reqwest` forwards `url`'s hostname to a remote-resolving proxy rather than
    /// resolving it locally through `PolicyResolver`.
    pub(crate) fn delegates_dns(&self, url: &Url) -> bool {
        if !self.remote_dns {
            return false;
        }
        let Some(domain) = url.domain() else {
            return false;
        };
        // Match hyper-util NoProxy domain rules without stripping trailing dots so a proxied
        // hostname is never misclassified as locally bypassed.
        let bypassed = self.bypass_domains.iter().any(|entry| {
            domain.eq_ignore_ascii_case(entry)
                || (domain.len() > entry.len()
                    && domain.as_bytes()[domain.len() - entry.len() - 1] == b'.'
                    && domain[domain.len() - entry.len()..].eq_ignore_ascii_case(entry))
        });
        !bypassed
    }
}

pub(crate) fn origin(raw: &str) -> Result<Url, &'static str> {
    let mut url = Url::parse(raw).map_err(|_| INVALID)?;
    let (_, authority) = raw.split_once("://").ok_or(INVALID)?;
    let authority = authority.strip_suffix('/').unwrap_or(authority);
    if raw.len() > 2048
        || raw.chars().any(|c| c.is_whitespace() || c.is_control())
        || authority.contains(['/', '@', '\\', '%', '?', '#'])
        || authority.ends_with(':')
        || url.host().is_none()
        || url.port() == Some(0)
    {
        return Err(INVALID);
    }
    match url.scheme() {
        "http" | "https" => {}
        "socks4" | "socks4a" | "socks5" | "socks5h" => {
            if url.port().is_none() {
                url.set_port(Some(1080)).map_err(|_| INVALID)?;
            }
        }
        _ => return Err(INVALID),
    }
    validate_uri(&url)?;
    Ok(url)
}

// The underlying matcher silently ignores unparseable proxy URIs.
fn validate_uri(url: &Url) -> Result<(), &'static str> {
    url.as_str()
        .parse::<axum::http::Uri>()
        .map_err(|_| INVALID)?;
    Ok(())
}

pub(crate) fn validate_bypass_list(list: &str) -> Result<(), &'static str> {
    if list.is_empty() {
        return Ok(());
    }
    if list.len() > 8192 {
        return Err(INVALID);
    }
    for entry in list.split(',').map(str::trim) {
        if entry.is_empty() {
            return Err(INVALID);
        }
        if entry.parse::<ipnet::IpNet>().is_err()
            && entry.parse::<std::net::IpAddr>().is_err()
            && !entry
                .strip_prefix('.')
                .unwrap_or(entry)
                .split('.')
                .all(|label| {
                    !label.is_empty()
                        && label
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
                })
        {
            return Err(INVALID);
        }
    }
    Ok(())
}

pub(crate) fn merge_bypass_rules(filter: Option<&str>, bypass_local: bool) -> Option<String> {
    let mut parts = Vec::new();
    if let Some(list) = filter.filter(|s| !s.is_empty()) {
        parts.push(list);
    }
    if bypass_local {
        parts.push(LOCAL_BYPASS_ENTRIES);
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join(","))
    }
}

fn configured(
    mut url: Url,
    user: Option<&str>,
    password: Option<&str>,
    bypass: Option<&str>,
) -> Result<Proxy, &'static str> {
    match (user, password) {
        (None, None) => {}
        (Some(user), Some(password))
            if !url.scheme().starts_with("socks4")
                && !user.contains(':')
                && [user, password]
                    .iter()
                    .all(|s| (1..=255).contains(&s.len()) && !s.chars().any(char::is_control)) =>
        {
            // URL setters preserve existing percent escapes. These are literal secrets.
            url.set_username(&user.replace('%', "%25"))
                .map_err(|_| INVALID)?;
            url.set_password(Some(&password.replace('%', "%25")))
                .map_err(|_| INVALID)?;
            validate_uri(&url)?;
        }
        _ => return Err(INVALID),
    }
    let mut proxy = Proxy::all(url).map_err(|_| INVALID)?;
    if let Some(list) = bypass.filter(|s| !s.is_empty()) {
        validate_bypass_list(list)?;
        proxy = proxy.no_proxy(NoProxy::from_string(&list.to_ascii_lowercase()));
    }
    Ok(proxy)
}

fn login(resolved_user: Option<&str>) -> Result<(Option<String>, Option<String>), &'static str> {
    let env_user = environment_value("HRRDARR_PROXY_USERNAME")?;
    let user = env_user.or_else(|| {
        resolved_user
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
    });
    let password = environment_value("HRRDARR_PROXY_PASSWORD")?;
    // Mutable stored settings must never redirect deployment secrets: require an
    // environment-pinned proxy origin whenever a proxy password is supplied.
    if password.is_some() && environment_value("HRRDARR_PROXY")?.is_none_or(|v| v.is_empty()) {
        return Err(INVALID);
    }
    if user.is_some()
        && password.is_none()
        && environment_value("HRRDARR_PROXY_USERNAME")?.is_some()
        && environment_value("HRRDARR_PROXY")?.is_none_or(|v| v.is_empty())
    {
        return Err(INVALID);
    }
    Ok((user, password))
}

pub(crate) fn install_with(
    raw: &str,
    resolved_user: Option<&str>,
    resolved_bypass: Option<&str>,
    bypass_local: bool,
) -> Result<(), &'static str> {
    let (user, password) = login(resolved_user)?;
    let env_bypass = environment_value("HRRDARR_PROXY_BYPASS")?;
    let base_bypass = env_bypass
        .as_deref()
        .or_else(|| resolved_bypass.filter(|s| !s.is_empty()));
    let effective_bypass = merge_bypass_rules(base_bypass, bypass_local);
    let route = if raw.is_empty() {
        None
    } else {
        let url = origin(raw)?;
        let delegation = DnsDelegation::from_proxy(&url, effective_bypass.as_deref());
        let proxy = configured(
            url,
            user.as_deref(),
            password.as_deref(),
            effective_bypass.as_deref(),
        )?;
        Some(ConfiguredRoute { proxy, delegation })
    };
    ROUTE.set(route).map_err(|_| INVALID)
}

pub(crate) fn builder() -> ClientBuilder {
    let client = Client::builder().no_proxy();
    match ROUTE.get() {
        Some(Some(route)) => client.proxy(route.proxy.clone()),
        _ => client,
    }
}

pub(crate) fn dns_delegation() -> DnsDelegation {
    ROUTE
        .get()
        .and_then(|route| route.as_ref().map(|entry| entry.delegation.clone()))
        .unwrap_or_default()
}

pub(crate) fn probe(url: &Url, username: &str) -> Result<Proxy, &'static str> {
    let (user, password) = login(Some(username))?;
    configured(url.clone(), user.as_deref(), password.as_deref(), None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[test]
    fn local_bypass_extends_configured_domains_and_preserves_opt_out() {
        let list = merge_bypass_rules(Some(".direct.example"), true).unwrap();
        validate_bypass_list(&list).unwrap();
        assert!(list.starts_with(".direct.example,"));
        assert!(list.contains("10.0.0.0/8"));
        let delegation =
            DnsDelegation::from_proxy(&origin("http://proxy.example").unwrap(), Some(&list));
        assert!(!delegation.delegates_dns(&Url::parse("https://cdn.direct.example").unwrap()));
        assert!(!delegation.delegates_dns(&Url::parse("http://localhost").unwrap()));
        assert!(delegation.delegates_dns(&Url::parse("https://public.example").unwrap()));
        assert_eq!(merge_bypass_rules(None, false), None);
    }

    #[tokio::test]
    async fn authenticated_proxy_bypass_and_refusal() {
        let peer = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = peer.local_addr().unwrap();
        let url = origin(&format!("http://{address}")).unwrap();
        let proxy = configured(url, Some("user"), Some("p@ss"), Some("127.0.0.1")).unwrap();
        let client = Client::builder()
            .no_proxy()
            .proxy(proxy)
            .timeout(std::time::Duration::from_secs(2))
            .build()
            .unwrap();
        let server = tokio::spawn(async move {
            for proxied in [true, false] {
                let (mut stream, _) = peer.accept().await.unwrap();
                let mut request = Vec::new();
                while !request.ends_with(b"\r\n\r\n") {
                    assert_ne!(stream.read_buf(&mut request).await.unwrap(), 0);
                }
                let request = String::from_utf8(request).unwrap().to_ascii_lowercase();
                assert_eq!(request.starts_with("get http://catalog.invalid/"), proxied);
                assert_eq!(request.contains("proxy-authorization: basic "), proxied);
                stream
                    .write_all(b"HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n")
                    .await
                    .unwrap();
            }
        });
        for target in [
            "http://catalog.invalid/".to_owned(),
            format!("http://{address}/"),
        ] {
            assert_eq!(client.get(target).send().await.unwrap().status(), 204);
        }
        server.await.unwrap();
        // A reachable target must not be contacted if its proxy is down.
        let target = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let client = Client::builder()
            .no_proxy()
            .proxy(
                configured(
                    origin(&format!("http://{address}")).unwrap(),
                    None,
                    None,
                    None,
                )
                .unwrap(),
            )
            .timeout(std::time::Duration::from_secs(2))
            .build()
            .unwrap();
        assert!(
            client
                .get(format!("http://{}/", target.local_addr().unwrap()))
                .send()
                .await
                .is_err()
        );
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(20), target.accept())
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn socks5h_authenticates_and_sends_the_hostname() {
        let peer = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = origin(&format!("socks5h://{}", peer.local_addr().unwrap())).unwrap();
        let proxy = configured(url, Some("u"), Some("p%40"), None).unwrap();
        let server = tokio::spawn(async move {
            let (mut stream, _) = peer.accept().await.unwrap();
            assert_eq!(stream.read_u8().await.unwrap(), 5);
            let mut methods = vec![0; stream.read_u8().await.unwrap() as usize];
            stream.read_exact(&mut methods).await.unwrap();
            assert!(methods.contains(&2));
            stream.write_all(&[5, 2]).await.unwrap();
            let mut login = [0; 8];
            stream.read_exact(&mut login).await.unwrap();
            assert_eq!(&login, b"\x01\x01u\x04p%40");
            stream.write_all(&[1, 0]).await.unwrap();
            let mut connect = [0; 22];
            stream.read_exact(&mut connect).await.unwrap();
            assert_eq!(&connect, b"\x05\x01\x00\x03\x0fcatalog.invalid\x00\x50");
            stream
                .write_all(&[5, 0, 0, 1, 127, 0, 0, 1, 0, 80])
                .await
                .unwrap();
            let mut request = Vec::new();
            while !request.ends_with(b"\r\n\r\n") {
                assert_ne!(stream.read_buf(&mut request).await.unwrap(), 0);
            }
            assert!(
                !String::from_utf8(request)
                    .unwrap()
                    .to_ascii_lowercase()
                    .contains("proxy-authorization")
            );
            stream
                .write_all(b"HTTP/1.1 204 No Content\r\n\r\n")
                .await
                .unwrap();
        });
        let client = Client::builder()
            .no_proxy()
            .proxy(proxy)
            .timeout(std::time::Duration::from_secs(2))
            .build()
            .unwrap();
        assert_eq!(
            client
                .get("http://catalog.invalid/")
                .send()
                .await
                .unwrap()
                .status(),
            204
        );
        server.await.unwrap();
    }

    #[test]
    fn rejects_ambiguous_routes_and_partial_logins() {
        for raw in [
            "http://user:secret@host",
            "http://host:0",
            "socks5://host/path",
            "ftp://host",
            "socks5://bad%20host",
            "http://host?key",
        ] {
            assert!(origin(raw).is_err());
        }
        for scheme in ["http", "https", "socks4", "socks4a", "socks5", "socks5h"] {
            let url = origin(&format!("{scheme}://localhost:1080")).unwrap();
            assert!(configured(url.clone(), None, None, Some("example.org,10.0.0.0/8")).is_ok());
            assert!(configured(url.clone(), Some("user"), None, None).is_err());
            assert!(configured(url.clone(), None, None, Some("*")).is_err());
            assert_eq!(
                configured(url, Some("user"), Some("secret"), None).is_ok(),
                !scheme.starts_with("socks4")
            );
        }
    }

    #[test]
    fn dns_delegation_distinguishes_remote_proxies_and_bypass_rules() {
        let internal = Url::parse("http://internal-name:8080/secret").unwrap();
        let bypassed = Url::parse("http://cdn.direct.example/file.torrent").unwrap();
        let trailing_dot = Url::parse("http://direct.example./file.torrent").unwrap();
        let literal_ip = Url::parse("http://93.184.216.34/file.torrent").unwrap();

        for scheme in ["http", "https", "socks4a", "socks5h"] {
            let proxy = origin(&format!("{scheme}://127.0.0.1:8080")).unwrap();
            let delegation = DnsDelegation::from_proxy(&proxy, Some(".direct.example,10.0.0.0/8"));
            assert!(delegation.delegates_dns(&internal), "{scheme}");
            assert!(!delegation.delegates_dns(&bypassed), "{scheme}");
            assert!(delegation.delegates_dns(&trailing_dot), "{scheme}");
            assert!(!delegation.delegates_dns(&literal_ip), "{scheme}");
        }
        for scheme in ["socks4", "socks5"] {
            let proxy = origin(&format!("{scheme}://127.0.0.1:1080")).unwrap();
            let delegation = DnsDelegation::from_proxy(&proxy, None);
            assert!(!delegation.delegates_dns(&internal), "{scheme}");
        }
    }
}
