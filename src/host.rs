//! Deployment-controlled listener and HTTP authority policy; never client authentication.
use axum::{
    Json, Router,
    extract::{Request, State},
    http::{
        HeaderValue, StatusCode,
        header::{self, HOST, ORIGIN},
        uri::Authority,
    },
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::get,
};
pub mod auth;
pub(crate) mod credentials;
mod forwarding;
pub mod preferences;
pub mod tls;
pub use forwarding::EffectiveRequestContext;
use forwarding::{TrustedNetworks, format_authority};
use serde::Serialize;
use std::{
    collections::BTreeSet,
    net::{IpAddr, SocketAddr},
    path::PathBuf,
    sync::Arc,
};
use ts_rs::TS;

const DEFAULT_BIND: &str = "127.0.0.1:8760";
const MAX_BIND_BYTES: usize = 64;
const MAX_HOSTS: usize = 64;
const MAX_LIST_BYTES: usize = 16 * 1024;
const MAX_HOST_BYTES: usize = 253;
const MAX_AUTHORITY_BYTES: usize = MAX_HOST_BYTES + 7;

#[derive(Clone, Copy, Debug, Serialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum HostSettingSource {
    Default,
    Environment,
    Stored,
}
#[derive(Clone, Copy, Debug, Serialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum HostAuthentication {
    None,
    Forms,
    External,
}
#[derive(Clone, Copy, Debug, Serialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum HostAuthMethod {
    None,
    Forms,
    Basic,
    Oidc,
    External,
}
#[derive(Clone, Copy, Debug, Serialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum HostAuthRequired {
    Enabled,
    DisabledForLocalAddresses,
}
#[derive(Clone, Debug, Serialize, TS)]
pub struct HostOidcStatus {
    pub configured: bool,
    pub issuer: Option<String>,
    pub origin: Option<String>,
    pub client_id: Option<String>,
    pub subject_configured: bool,
    pub secret_configured: bool,
}
#[derive(Clone, Copy, Debug, Serialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum HostMutability {
    Deployment,
}
#[derive(Clone, Copy, Debug, Serialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum HostApplyMode {
    ProcessRestart,
}
#[derive(Clone, Debug, Serialize, TS)]
pub struct HostCapabilities {
    pub persisted_edits: bool,
    pub tls: bool,
    pub url_base: bool,
    pub trusted_forwarding: bool,
}
#[derive(Clone, Debug, Serialize, TS)]
pub struct HostSettings {
    pub authentication: HostAuthentication,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub auth_method: Option<HostAuthMethod>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub auth_required: Option<HostAuthRequired>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub oidc: Option<HostOidcStatus>,
    pub configured_bind: String,
    pub bound_address: String,
    pub bind_source: HostSettingSource,
    pub allowed_hosts: Vec<String>,
    pub allowed_hosts_source: HostSettingSource,
    pub filtering_enabled: bool,
    pub trusted_networks: Vec<String>,
    pub trusted_networks_source: HostSettingSource,
    pub forwarding_enabled: bool,
    pub mutability: HostMutability,
    pub apply_mode: HostApplyMode,
    pub capabilities: HostCapabilities,
}

#[derive(Clone, Debug)]
pub struct HostConfig {
    choices: preferences::Choices,
    sign_in: auth::SignIn,
    tls: Option<tls::TlsConfig>,
    deployment: Option<Arc<crate::health::deployment::Settings>>,
    bind: SocketAddr,
    installed_ui: bool,
    bind_source: HostSettingSource,
    allowed_hosts: Vec<String>,
    allowed_hosts_source: HostSettingSource,
    trusted_networks: TrustedNetworks,
    trusted_networks_source: HostSettingSource,
    log_dir: Option<PathBuf>,
    log_rotation: crate::logging::RotationConfig,
}

impl HostConfig {
    pub fn from_env() -> Result<Self, &'static str> {
        let bind = environment_value("HRRDARR_BIND")?;
        let hosts = environment_value("HRRDARR_ALLOWED_HOSTS")?;
        let networks = environment_value("HRRDARR_TRUSTED_NETWORKS")?;
        let mut config = Self::from_values_with_trusted_networks(
            bind.as_deref(),
            hosts.as_deref(),
            networks.as_deref(),
        )?;
        config.tls = tls::TlsConfig::from_env()?;
        config.choices.set_native_tls(config.tls.is_some());
        config.choices.capture()?;
        config.log_dir = match environment_value("HRRDARR_LOG_DIR")? {
            Some(dir) if dir.is_empty() || !std::path::Path::new(&dir).is_absolute() => {
                return Err("invalid_log_dir");
            }
            Some(dir) => Some(PathBuf::from(dir)),
            None => None,
        };
        let mut rotation = crate::logging::RotationConfig::default();
        if let Some(raw) = environment_value("HRRDARR_LOG_MAX_BYTES")? {
            rotation.max_file_bytes = raw.parse().map_err(|_| "invalid_log_max_bytes")?;
        }
        if let Some(raw) = environment_value("HRRDARR_LOG_MAX_FILES")? {
            rotation.max_archive_files = raw.parse().map_err(|_| "invalid_log_max_files")?;
        }
        config.log_rotation = rotation.validate()?;
        // The remaining OIDC fields may be stored in host preferences. Validate the
        // complete configuration after resolving environment overrides against that row.
        config.sign_in = auth::SignIn::from_env()?;
        config.sign_in.set_url_base(&config.choices.active.url_base);
        config.deployment = Some(Arc::new(crate::health::deployment::Settings::from_env(
            config.sign_in.clone(),
        )?));
        Ok(config)
    }

    /// Pure startup parser. Missing and explicitly empty lists preserve permissive behavior.
    pub fn from_values(bind: Option<&str>, hosts: Option<&str>) -> Result<Self, &'static str> {
        Self::from_values_with_trusted_networks(bind, hosts, None)
    }

    pub fn from_values_with_trusted_networks(
        bind: Option<&str>,
        hosts: Option<&str>,
        networks: Option<&str>,
    ) -> Result<Self, &'static str> {
        let trusted_networks = TrustedNetworks::parse(networks)?;
        let bind_value = bind.unwrap_or(DEFAULT_BIND);
        if bind_value.len() > MAX_BIND_BYTES {
            return Err("invalid_bind_address");
        }
        let bind_address = bind_value.parse().map_err(|_| "invalid_bind_address")?;
        let list = hosts.unwrap_or("");
        if list.len() > MAX_LIST_BYTES {
            return Err("allowed_hosts_limit_exceeded");
        }
        if list.bytes().any(|byte| byte.is_ascii_control()) {
            return Err("invalid_allowed_host");
        }
        let mut allowed_hosts = BTreeSet::new();
        if !list.trim_matches(' ').is_empty() {
            for (index, entry) in list.split(',').enumerate() {
                if index >= MAX_HOSTS {
                    return Err("allowed_hosts_limit_exceeded");
                }
                allowed_hosts
                    .insert(canonical_host(entry.trim_matches(' ')).ok_or("invalid_allowed_host")?);
            }
        }
        Ok(Self {
            choices: preferences::Choices::new(bind, hosts, networks),
            sign_in: auth::SignIn::default(),
            tls: None,
            deployment: None,
            bind: bind_address,
            installed_ui: false,
            bind_source: if bind.is_some() {
                HostSettingSource::Environment
            } else {
                HostSettingSource::Default
            },
            allowed_hosts: allowed_hosts.into_iter().collect(),
            trusted_networks,
            trusted_networks_source: if networks.is_some() {
                HostSettingSource::Environment
            } else {
                HostSettingSource::Default
            },
            allowed_hosts_source: if hosts.is_some() {
                HostSettingSource::Environment
            } else {
                HostSettingSource::Default
            },
            log_dir: None,
            log_rotation: crate::logging::RotationConfig::default(),
        })
    }

    /// Explicitly configure a private rotated log directory without mutating process env.
    pub fn with_log_dir(mut self, dir: PathBuf) -> Self {
        self.log_dir = Some(dir);
        self
    }

    /// Explicitly configure the active log level without mutating process env.
    pub fn with_log_level(mut self, level: crate::logging::LogLevel) -> Self {
        self.choices.active.log_level = level.as_str().to_owned();
        self
    }

    /// Explicitly configure log rotation size and generation bounds.
    pub fn with_log_rotation(
        mut self,
        rotation: crate::logging::RotationConfig,
    ) -> Result<Self, &'static str> {
        self.log_rotation = rotation.validate()?;
        Ok(self)
    }

    pub fn log_level(&self) -> crate::logging::LogLevel {
        crate::logging::LogLevel::parse(&self.choices.active.log_level).unwrap_or_default()
    }

    pub fn log_rotation(&self) -> crate::logging::RotationConfig {
        self.log_rotation
    }

    /// Initializes and attaches the rotated disk `LogStore` to `db` if configured
    /// via `HRRDARR_LOG_DIR`, `with_log_dir`, or active logging on a local database.
    pub async fn init_log_store(
        &self,
        db: &crate::db::Database,
    ) -> Result<Option<Arc<crate::logging::LogStore>>, crate::db::Error> {
        if let Some(existing) = db.log_store() {
            return Ok(Some(existing.clone()));
        }
        let configured_level = self.log_level();
        let rotation = self
            .log_rotation
            .validate()
            .map_err(|msg| std::io::Error::new(std::io::ErrorKind::InvalidInput, msg))?;
        let explicit_dir = match &self.log_dir {
            Some(dir) => Some(dir.clone()),
            None => environment_value("HRRDARR_LOG_DIR")?.map(PathBuf::from),
        };
        let store = if let Some(dir) = explicit_dir {
            let level = if configured_level == crate::logging::LogLevel::Off {
                crate::logging::LogLevel::Info
            } else {
                configured_level
            };
            Some(
                tokio::task::spawn_blocking(move || {
                    crate::logging::LogStore::open_existing_dir(&dir, level, rotation)
                })
                .await??,
            )
        } else if configured_level != crate::logging::LogLevel::Off {
            if let Some(local_path) = db.local_path() {
                let parent = match local_path.parent() {
                    Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
                    _ => PathBuf::from("."),
                };
                Some(
                    tokio::task::spawn_blocking(move || {
                        let abs_parent = if parent.is_absolute() {
                            parent
                        } else {
                            std::env::current_dir()?.join(parent)
                        };
                        let canonical_parent = std::fs::canonicalize(&abs_parent)?;
                        crate::logging::LogStore::open_or_create_under(
                            &canonical_parent,
                            "logs",
                            configured_level,
                            rotation,
                        )
                    })
                    .await??,
                )
            } else {
                Some(crate::logging::LogStore::in_memory(configured_level))
            }
        } else {
            None
        };
        if let Some(store) = &store {
            let _ = db.attach_log_store(store.clone());
        }
        Ok(store)
    }

    /// Explicitly allow a Basic exchange for a local administrator session.
    pub fn with_basic_login(mut self) -> Self {
        self.sign_in.basic = true;
        self
    }

    pub fn with_auth_method(mut self, method: auth::AuthMethod) -> Self {
        self.sign_in.method = method;
        self.sign_in.basic = method == auth::AuthMethod::Basic;
        self
    }

    pub fn with_auth_required(mut self, required: auth::AuthRequired) -> Self {
        self.sign_in.required = required;
        self
    }

    pub fn with_api_keys(
        mut self,
        sonarr: Option<&str>,
        radarr: Option<&str>,
    ) -> Result<Self, &'static str> {
        self.sign_in.api_keys = credentials::EnvKeys::from_values(sonarr, radarr)?;
        Ok(self)
    }

    /// Explicitly permit headless V3 API-key authorization on privileged admin
    /// routes (process control, host backup config, backup download/delete/restore,
    /// and admin V3 commands). Defaults to false (browser-operator required).
    pub fn with_v3_api_key_admin(mut self, enabled: bool) -> Self {
        self.sign_in.v3_api_key_admin = enabled;
        self
    }

    pub fn with_tls_pem(mut self, cert_pem: &[u8], key_pem: &[u8]) -> Result<Self, &'static str> {
        self.tls = Some(tls::TlsConfig::from_pem_bytes(cert_pem, key_pem)?);
        self.choices.set_native_tls(true);
        Ok(self)
    }

    pub fn with_tls_files(
        mut self,
        cert_path: &std::path::Path,
        key_path: &std::path::Path,
    ) -> Result<Self, &'static str> {
        self.tls = Some(tls::TlsConfig::from_pem_files(cert_path, key_path)?);
        self.choices.set_native_tls(true);
        Ok(self)
    }

    pub fn with_url_base(mut self, base: &str) -> Result<Self, &'static str> {
        self.choices.set_url_base(base)?;
        self.sign_in.set_url_base(&self.choices.active.url_base);
        Ok(self)
    }

    pub fn tls_acceptor(&self) -> Option<tokio_rustls::TlsAcceptor> {
        self.tls.as_ref().map(tls::TlsConfig::acceptor)
    }

    #[doc(hidden)]
    pub fn with_oidc_for_test(
        mut self,
        issuer: &str,
        origin: &str,
        client_id: &str,
        secret: &str,
        subject: &str,
        ca_cert_der: Vec<u8>,
    ) -> Result<Self, &'static str> {
        self.sign_in
            .set_oidc_for_test(issuer, origin, client_id, secret, subject, ca_cert_der)?;
        Ok(self)
    }

    /// Shorten how long a session lasts unused and at most, in seconds, for tests of expiry.
    #[doc(hidden)]
    pub fn with_session_limits(mut self, idle: i64, max: i64) -> Self {
        self.sign_in.session_limits = Some((idle, max));
        self
    }

    pub fn bind_address(&self) -> SocketAddr {
        self.bind
    }

    /// Exercise the same allowlist as an installed browser, without DNS or a network request.
    pub fn local_authority(&self, bound: SocketAddr) -> String {
        self.allowed_hosts.first().map_or_else(
            || bound.to_string(),
            |host| format_authority((host.clone(), Some(bound.port()))),
        )
    }

    /// Installed browser clients require authority and mutation-origin checks even when
    /// an API-only development listener would have no host list.
    pub fn for_installed_ui(mut self) -> Self {
        self.installed_ui = true;
        self
    }

    /// Apply last, after every application route, to cover fallback and mutation routes too.
    /// `bound` must be the actual listener.local_addr(), including its assigned ephemeral port.
    pub fn apply(self, app: Router, bound: SocketAddr) -> Router {
        self.layers(app, bound, None, None, None)
    }

    pub async fn apply_with_identity(
        mut self,
        app: Router,
        bound: SocketAddr,
        db: Arc<crate::db::Database>,
    ) -> Result<Router, crate::db::Error> {
        let api_keys = self.sign_in.api_keys.clone();
        let v3_api_key_admin = self.sign_in.v3_api_key_admin;
        let auth = auth::Auth::initialize_with(
            db.clone(),
            self.installed_ui,
            std::mem::take(&mut self.sign_in),
        )
        .await?;
        self.sign_in.api_keys = api_keys;
        self.sign_in.v3_api_key_admin = v3_api_key_admin;
        if let Some(settings) = self.deployment.take() {
            db.deployment
                .set(settings)
                .map_err(|_| "deployment already initialized")?;
        }
        if !self.url_base().is_empty() {
            db.url_base
                .set(self.url_base().to_owned())
                .map_err(|_| "URL base already initialized")?;
        }
        // Only an authenticated operator may request a local release check.
        let app = if auth.is_some() {
            let app = app.merge(preferences::router(db.clone(), self.choices.clone()));
            crate::diagnostics::releases::mount(app, &db, &self.choices.active.update_channel)
                .await?
        } else {
            app
        };
        // Wildcards are rejected by canonical_host. Warn whenever built-in
        // authentication is not mandatory (API-only anonymous, External, or
        // DisabledForLocalAddresses) and no explicit HRRDARR_ALLOWED_HOSTS list
        // was configured. Record the effective policy before command startup.
        let auth_mandatory = auth.as_ref().is_some_and(auth::Auth::is_mandatory);
        db.unfiltered_host.store(
            !auth_mandatory && self.allowed_hosts.is_empty(),
            std::sync::atomic::Ordering::Relaxed,
        );
        let log_store = self.init_log_store(&db).await?;
        let app = app.route(
            "/ping",
            get(crate::v3::instance_ping).with_state(db.clone()),
        );
        Ok(self.layers(app, bound, Some(db), auth, log_store))
    }

    fn layers(
        mut self,
        app: Router,
        bound: SocketAddr,
        db: Option<Arc<crate::db::Database>>,
        auth: Option<auth::Auth>,
        log_store: Option<Arc<crate::logging::LogStore>>,
    ) -> Router {
        let native_tls = self.tls.is_some();
        self.installed_ui |= auth.is_some();
        let local_default = self.installed_ui && self.allowed_hosts.is_empty();
        if local_default {
            self.allowed_hosts = vec![
                match bound.ip() {
                    IpAddr::V4(ip) => ip.to_string(),
                    IpAddr::V6(ip) => format!("[{ip}]"),
                },
                "localhost".into(),
            ];
            self.allowed_hosts_source = HostSettingSource::Default;
        }
        let settings = Arc::new(HostSettings {
            authentication: auth
                .as_ref()
                .map_or(HostAuthentication::None, auth::Auth::host_authentication),
            auth_method: auth.as_ref().map(auth::Auth::host_auth_method),
            auth_required: auth.as_ref().map(auth::Auth::host_auth_required),
            oidc: auth.as_ref().map(auth::Auth::host_oidc_status),
            configured_bind: self.bind.to_string(),
            bound_address: bound.to_string(),
            bind_source: self.bind_source,
            filtering_enabled: !self.allowed_hosts.is_empty(),
            trusted_networks: self.trusted_networks.strings(),
            trusted_networks_source: self.trusted_networks_source,
            forwarding_enabled: self.trusted_networks.enabled(),
            allowed_hosts: self.allowed_hosts,
            allowed_hosts_source: self.allowed_hosts_source,
            mutability: HostMutability::Deployment,
            apply_mode: HostApplyMode::ProcessRestart,
            capabilities: HostCapabilities {
                persisted_edits: auth.is_some(),
                tls: native_tls,
                url_base: auth.is_some() || !self.choices.active.url_base.is_empty(),
                trusted_forwarding: true,
            },
        });
        if let Some(db) = &db {
            let active = &self.choices.active;
            let mut runtime = serde_json::json!({
                "port":bound.port(),"bindAddress":bound.ip().to_string(),
                "enableSsl":native_tls,"logLevel":crate::logging::LogLevel::parse(&active.log_level).unwrap_or_default().as_str(),
                "proxyEnabled":!active.proxy.is_empty(),"branch":active.update_channel,
                "authenticationMethod":settings.auth_method.unwrap_or(HostAuthMethod::None),
                "authenticationRequired":settings.auth_required.unwrap_or(HostAuthRequired::Enabled)
            });
            if !active.instance_name.is_empty() {
                runtime["instanceName"] = serde_json::json!(active.instance_name);
            }
            // Keep credentials and proxy URLs out of both V3 projections.
            let _ = db.v3_host.set(runtime);
        }
        let app = app.merge(
            Router::new()
                .route("/api/v1/config/host", get(read_settings))
                .with_state(settings.clone()),
        );
        let app = match auth {
            Some(auth) => crate::v3::signalr_case(auth.protect(app)),
            None => match db {
                Some(db) => crate::v3::signalr_case(auth::mount_api_only_v3(
                    app,
                    db,
                    self.sign_in.api_keys,
                    self.sign_in.v3_api_key_admin,
                )),
                None => app,
            },
        };
        let app = app.layer(middleware::from_fn_with_state(
            Arc::new(HostPolicy {
                native_tls,
                require_https: self.choices.active.tls == "proxy",
                settings,
                local_port: local_default.then_some(bound.port()),
                installed_ui: self.installed_ui,
                trusted_networks: self.trusted_networks,
            }),
            enforce_authority,
        ));
        preferences::mount(app, self.choices.active, log_store)
            .layer(middleware::from_fn(browser_policy))
    }
}

/// Never substitute defaults for an explicitly supplied non-Unicode deployment value.
pub(crate) fn environment_value(name: &str) -> Result<Option<String>, &'static str> {
    match std::env::var(name) {
        Ok(value) => Ok(Some(value)),
        Err(std::env::VarError::NotPresent) => Ok(None),
        Err(std::env::VarError::NotUnicode(_)) => Err("invalid_environment_value"),
    }
}

async fn read_settings(State(settings): State<Arc<HostSettings>>) -> Json<HostSettings> {
    Json((*settings).clone())
}

fn canonical_host(value: &str) -> Option<String> {
    if value.is_empty() || value.len() > MAX_HOST_BYTES || !value.is_ascii() {
        return None;
    }
    if let Some(inner) = value.strip_prefix('[').and_then(|v| v.strip_suffix(']')) {
        return inner
            .parse::<std::net::Ipv6Addr>()
            .ok()
            .map(|ip| format!("[{ip}]"));
    }
    if let Ok(ip) = value.parse::<IpAddr>() {
        return match ip {
            IpAddr::V4(ip) => Some(ip.to_string()),
            IpAddr::V6(_) => None,
        };
    }
    let dns = value.strip_suffix('.').unwrap_or(value);
    // Reject ambiguous noncanonical numeric IP spellings rather than resolving them as DNS.
    if dns.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
        return None;
    }
    if !dns.split('.').all(|label| {
        !label.is_empty()
            && label.len() <= 63
            && label.as_bytes()[0].is_ascii_alphanumeric()
            && label.as_bytes()[label.len() - 1].is_ascii_alphanumeric()
            && label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
    }) {
        return None;
    }
    Some(dns.to_ascii_lowercase())
}

fn parse_authority(value: &str) -> Option<(String, Option<u16>)> {
    if value.len() > MAX_AUTHORITY_BYTES || value.contains('@') {
        return None;
    }
    let authority = value.parse::<Authority>().ok()?;
    let host = authority.host();
    let suffix = value.strip_prefix(host)?;
    let port = if suffix.is_empty() {
        None
    } else {
        let digits = suffix.strip_prefix(':')?;
        if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        Some(digits.parse::<u16>().ok()?)
    };
    Some((canonical_host(host)?, port))
}

fn default_port(scheme: &str) -> Option<u16> {
    match scheme {
        "http" => Some(80),
        "https" => Some(443),
        _ => None,
    }
}

// Browser origins omit scheme-default ports even when a proxy includes
// them in the effective authority. Keep the browser host spelling strict:
// DNS aliases such as a trailing dot are not interchangeable origins.
pub(super) fn same_origin(origin: &str, scheme: &str, authority: &str) -> bool {
    let Some((sender_scheme, sender)) = origin.split_once("://") else {
        return false;
    };
    if sender_scheme != scheme {
        return false;
    }
    let (Some(default), Some((host, port)), Some((sender_host, sender_port))) = (
        default_port(scheme),
        parse_authority(authority),
        parse_authority(sender),
    ) else {
        return false;
    };
    host == sender_host
        && port.unwrap_or(default) == sender_port.unwrap_or(default)
        && sender == format_authority((sender_host, sender_port))
}

fn request_authority(request: &Request) -> Option<(String, Option<u16>)> {
    let mut values = request.headers().get_all(HOST).iter();
    let header = values
        .next()
        .map(|v| v.to_str().ok().and_then(parse_authority));
    if values.next().is_some() {
        return None;
    }
    let header = match header {
        Some(Some(value)) => Some(value),
        Some(None) => return None,
        None => None,
    };
    let uri = match request.uri().authority() {
        Some(value) => Some(parse_authority(value.as_str())?),
        None => None,
    };
    match (uri, header) {
        (Some(uri), Some(header)) => {
            let default_port = request.uri().scheme_str().and_then(default_port);
            if uri.0 != header.0 || uri.1.or(default_port) != header.1.or(default_port) {
                return None;
            }
            Some(uri)
        }
        (Some(uri), None) => Some(uri),
        (None, Some(header)) => Some(header),
        (None, None) => None,
    }
}

#[derive(Clone, Copy)]
pub(crate) struct SameOrigin(pub bool);

struct HostPolicy {
    native_tls: bool,
    require_https: bool,
    settings: Arc<HostSettings>,
    local_port: Option<u16>,
    installed_ui: bool,
    trusted_networks: TrustedNetworks,
}

/// Outermost, so refusals carry the headers too. A handler's own value wins.
async fn browser_policy(request: Request, next: Next) -> Response {
    // Artwork is shown from blob URLs. Inline style attributes are not used; Svelte sets
    // properties instead.
    const PAGE: &str = "default-src 'self'; img-src 'self' blob: data:; object-src 'none'; \
        base-uri 'none'; frame-ancestors 'none'";
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    let html = headers
        .get(header::CONTENT_TYPE)
        .is_some_and(|value| value.as_bytes().starts_with(b"text/html"));
    let mut set = |name: &'static str, value: &'static str| {
        headers
            .entry(name)
            .or_insert(HeaderValue::from_static(value));
    };
    set("x-content-type-options", "nosniff");
    set("referrer-policy", "same-origin");
    if html {
        set("content-security-policy", PAGE);
        set("x-frame-options", "DENY");
    }
    response
}
async fn enforce_authority(
    State(policy): State<Arc<HostPolicy>>,
    mut request: Request,
    next: Next,
) -> Response {
    let settings = &policy.settings;
    let authority = request_authority(&request).map(format_authority);
    if (settings.filtering_enabled || settings.forwarding_enabled) && authority.is_none() {
        return host_error(
            StatusCode::BAD_REQUEST,
            "invalid_host_authority",
            "A single valid HTTP host authority is required",
        );
    }
    // Capture forwarding indicators before the trusted-proxy policy consumes headers.
    let forwarded = request.headers().keys().any(|name| {
        name == "forwarded"
            || name.as_str().starts_with("x-forwarded-")
            || name.as_str().starts_with("x-original-")
    });
    request.extensions_mut().insert(auth::Forwarded(forwarded));
    let context = match policy
        .trusted_networks
        .resolve(&mut request, authority, policy.native_tls)
    {
        Ok(context) => context,
        Err("transport_peer_unavailable") => {
            return host_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "transport_peer_unavailable",
                "HTTP transport peer information is unavailable",
            );
        }
        Err(_) => {
            return host_error(
                StatusCode::BAD_REQUEST,
                "invalid_forwarded_headers",
                "Forwarded headers are invalid or exceed supported bounds",
            );
        }
    };
    if policy.require_https && context.scheme != "https" {
        return host_error(
            StatusCode::FORBIDDEN,
            "https_required",
            "Use the trusted HTTPS proxy.",
        );
    }
    if settings.filtering_enabled {
        let scheme_default = default_port(&context.scheme).unwrap_or(80);
        let allowed = context
            .authority
            .as_deref()
            .and_then(parse_authority)
            .is_some_and(|(host, port)| {
                settings.allowed_hosts.contains(&host)
                    && policy
                        .local_port
                        .is_none_or(|expected| port.unwrap_or(scheme_default) == expected)
            });
        if !allowed {
            return host_error(
                StatusCode::FORBIDDEN,
                "host_not_allowed",
                "HTTP host authority is not allowed",
            );
        }
    }
    let mut same_origin_ok = false;
    if policy.installed_ui && !request.method().is_safe() {
        let mut origins = request.headers().get_all(ORIGIN).iter();
        if let Some(origin) = origins.next() {
            let authority = context.authority.as_deref().unwrap_or_default();
            let same = origins.next().is_none()
                && origin
                    .to_str()
                    .is_ok_and(|value| same_origin(value, &context.scheme, authority));
            same_origin_ok = same;
            if !same
                && (credentials::v3_domain(request.uri().path()).is_some()
                    || credentials::is_signalr(request.uri().path()))
            {
                // An API key alone authorizes cross-origin V3 and SignalR calls. Without the
                // cookie or CSRF proof, no operator action or session can ride on a browser.
                request.headers_mut().remove(header::COOKIE);
                request.headers_mut().remove("x-csrf-token");
            } else if !same {
                return host_error(
                    StatusCode::FORBIDDEN,
                    "origin_not_allowed",
                    "Cross-origin writes are not allowed",
                );
            }
        }
    }
    request.extensions_mut().insert(SameOrigin(same_origin_ok));
    request.extensions_mut().insert(context);
    next.run(request).await
}

fn host_error(status: StatusCode, code: &'static str, message: &'static str) -> Response {
    (
        status,
        Json(crate::api::ApiErrorEnvelope::new(code, message)),
    )
        .into_response()
}

#[cfg(test)]
fn request_host(request: &Request) -> Option<String> {
    request_authority(request).map(|(host, _)| host)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn readiness_authority_uses_the_configured_host_and_actual_bound_port() {
        let bound = "[::1]:51800".parse().unwrap();
        let local = HostConfig::from_values(Some("[::1]:0"), None).unwrap();
        assert_eq!(local.local_authority(bound), "[::1]:51800");
        let alias = HostConfig::from_values(Some("[::1]:0"), Some("Media.test.")).unwrap();
        assert_eq!(alias.local_authority(bound), "media.test:51800");
    }

    #[test]
    fn startup_and_authority_contract() {
        let default = HostConfig::from_values(None, None).unwrap();
        assert_eq!(default.bind_address().to_string(), DEFAULT_BIND);
        assert!(default.allowed_hosts.is_empty());
        assert!(
            HostConfig::from_values(None, Some("  "))
                .unwrap()
                .allowed_hosts
                .is_empty()
        );
        let configured = HostConfig::from_values(
            Some("[::1]:0"),
            Some("EXAMPLE.test.,[0:0:0:0:0:0:0:1],example.test,127.0.0.1"),
        )
        .unwrap();
        assert_eq!(
            configured.allowed_hosts,
            ["127.0.0.1", "[::1]", "example.test"]
        );
        for host in [
            "*",
            "*.example.test",
            ".example.test",
            "https://example.test",
            "example.test:80",
            "user@example.test",
            "example.test/path",
            "é.test",
            "bad_name",
            "::1",
            "127.1",
            "a,,b",
            "a,",
            "-host",
            "host-",
            "a\n.test",
            "a\n",
            "\r\n",
            "a\t",
            "\0",
            "\u{a0}a",
        ] {
            assert!(HostConfig::from_values(None, Some(host)).is_err(), "{host}");
        }
        assert!(HostConfig::from_values(Some("bad"), None).is_err());
        assert!(HostConfig::from_values(None, Some(&"a".repeat(MAX_LIST_BYTES + 1))).is_err());
        assert!(HostConfig::from_values(None, Some(&vec!["a"; MAX_HOSTS + 1].join(","))).is_err());
        assert_eq!(
            parse_authority("[::1]:8760"),
            Some(("[::1]".into(), Some(8760)))
        );
        for bad in [
            "a:", "a:65536", "a:bad", "a,b", "a:80:90", "a@b", " a", "a ",
        ] {
            assert!(parse_authority(bad).is_none(), "{bad}");
        }
        let make = |uri: &str, host: Option<&str>| {
            let mut request = Request::builder().uri(uri);
            if let Some(host) = host {
                request = request.header(HOST, host);
            }
            request.body(axum::body::Body::empty()).unwrap()
        };
        assert_eq!(
            request_host(&make("http://example.test/", Some("EXAMPLE.test:80"))),
            Some("example.test".into())
        );
        assert_eq!(
            request_host(&make("http://example.test:81/", Some("example.test:80"))),
            None
        );
        assert_eq!(
            request_host(&make("http://example.test/", Some("other.test"))),
            None
        );
        assert_eq!(
            request_host(&make("https://example.test/", None)),
            Some("example.test".into())
        );
        assert_eq!(request_host(&make("/", None)), None);
        let mut duplicate = make("/", Some("example.test"));
        duplicate
            .headers_mut()
            .append(HOST, "example.test".parse().unwrap());
        assert_eq!(request_host(&duplicate), None);
    }
}
