//! Persist only administrator choices. Environment inputs are captured at startup.
use super::*;
use crate::{db::Database, import_lists::cleanup::AuthenticatedOperator};
use axum::{
    Extension,
    extract::{DefaultBodyLimit, RawQuery, rejection::JsonRejection},
};
use serde::Deserialize;
use std::collections::BTreeMap;

#[derive(Clone, Default, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct HostValues {
    bind: String,
    allowed_hosts: String,
    trusted_networks: String,
    pub(super) url_base: String,
    pub(super) proxy: String,
    pub(super) tls: String,
    #[serde(default)]
    certificate_validation: String,
    pub(super) log_level: String,
    pub(super) update_channel: String,
    #[serde(default)]
    pub(super) instance_name: String,
    #[serde(default)]
    authentication_method: String,
    #[serde(default)]
    authentication_required: String,
    #[serde(default)]
    oidc_issuer: String,
    #[serde(default)]
    oidc_origin: String,
    #[serde(default)]
    oidc_client_id: String,
    #[serde(default)]
    oidc_subject: String,
    #[serde(default)]
    proxy_username: String,
    #[serde(default)]
    proxy_bypass_filter: String,
    #[serde(default)]
    proxy_bypass_local_addresses: String,
    #[serde(default)]
    analytics_enabled: String,
    #[serde(default)]
    launch_browser: String,
}

#[derive(Serialize, TS)]
struct HostSources {
    bind: HostSettingSource,
    allowed_hosts: HostSettingSource,
    trusted_networks: HostSettingSource,
    url_base: HostSettingSource,
    proxy: HostSettingSource,
    tls: HostSettingSource,
    certificate_validation: HostSettingSource,
    log_level: HostSettingSource,
    update_channel: HostSettingSource,
    instance_name: HostSettingSource,
    authentication_method: HostSettingSource,
    authentication_required: HostSettingSource,
    oidc_issuer: HostSettingSource,
    oidc_origin: HostSettingSource,
    oidc_client_id: HostSettingSource,
    oidc_subject: HostSettingSource,
    proxy_username: HostSettingSource,
    proxy_bypass_filter: HostSettingSource,
    proxy_bypass_local_addresses: HostSettingSource,
    analytics_enabled: HostSettingSource,
    launch_browser: HostSettingSource,
}

#[derive(Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct HostWrite {
    revision: i64,
    stored: HostValues,
}

#[derive(Serialize, TS)]
pub struct HostPreferences {
    revision: i64,
    stored: HostValues,
    effective: HostValues,
    active: HostValues,
    sources: HostSources,
    restart_required: bool,
}

#[derive(Clone, Default)]
pub(super) struct Choices {
    env: BTreeMap<&'static str, String>,
    pub(super) active: HostValues,
    probe: bool,
    native_tls: bool,
}

impl std::fmt::Debug for Choices {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("HostChoices")
    }
}

type Valid<T> = Result<T, &'static str>;

fn validate(values: &HostValues, stored: bool, probe: bool, native_tls: bool) -> Valid<HostConfig> {
    let parsed = HostConfig::from_values_with_trusted_networks(
        (!values.bind.is_empty()).then_some(&values.bind),
        Some(&values.allowed_hosts),
        Some(&values.trusted_networks),
    )?;
    if stored && (!parsed.bind.ip().is_loopback() || parsed.bind.port() == 0) {
        return Err("invalid_stored_bind");
    }
    values
        .certificate_validation
        .parse::<crate::providers::http::CertificateValidation>()?;
    let base = &values.url_base;
    if !base.is_empty()
        && (base.len() > 128
            || !base.starts_with('/')
            || base[1..].split('/').any(|s| {
                s.is_empty()
                    || !s
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
            }))
    {
        return Err("invalid_url_base");
    }
    if !matches!(values.tls.as_str(), "" | "off" | "proxy")
        || (native_tls && values.tls == "proxy")
        || (!stored
            && values.tls == "proxy"
            && (!parsed.trusted_networks.enabled() || parsed.allowed_hosts.is_empty()))
    {
        return Err("invalid_tls_policy");
    }
    if !matches!(
        values.log_level.as_str(),
        "" | "off" | "error" | "warn" | "info" | "debug" | "trace"
    ) {
        return Err("invalid_log_level");
    }
    if !matches!(values.update_channel.as_str(), "" | "stable" | "preview") {
        return Err("invalid_update_channel");
    }
    if !values.proxy.is_empty() {
        crate::health::deployment::proxy_url(&values.proxy, stored || probe)?;
    }
    let clean_text =
        |value: &str, max: usize| value.len() <= max && !value.chars().any(char::is_control);
    if !clean_text(&values.instance_name, 100) {
        return Err("invalid_instance_name");
    }
    if !matches!(
        values.authentication_method.as_str(),
        "" | "forms" | "basic" | "oidc" | "external"
    ) {
        return Err("invalid_authentication_method");
    }
    if !matches!(
        values.authentication_required.as_str(),
        "" | "enabled" | "disabled_for_local_addresses"
    ) {
        return Err("invalid_authentication_required");
    }
    if !values.oidc_issuer.is_empty() {
        if !clean_text(&values.oidc_issuer, 2048) {
            return Err("invalid_oidc_issuer");
        }
        let parsed_url = url::Url::parse(&values.oidc_issuer).map_err(|_| "invalid_oidc_issuer")?;
        if parsed_url.scheme() != "https"
            || !parsed_url.username().is_empty()
            || parsed_url.password().is_some()
            || parsed_url.query().is_some()
            || parsed_url.fragment().is_some()
        {
            return Err("invalid_oidc_issuer");
        }
    }
    if !values.oidc_origin.is_empty() {
        if !clean_text(&values.oidc_origin, 512) {
            return Err("invalid_oidc_origin");
        }
        let parsed_url = url::Url::parse(&values.oidc_origin).map_err(|_| "invalid_oidc_origin")?;
        if parsed_url.scheme() != "https"
            || !parsed_url.username().is_empty()
            || parsed_url.password().is_some()
            || parsed_url.query().is_some()
            || parsed_url.fragment().is_some()
            || parsed_url.origin().ascii_serialization() != values.oidc_origin
        {
            return Err("invalid_oidc_origin");
        }
    }
    if !clean_text(&values.oidc_client_id, 512)
        || (!values.oidc_client_id.is_empty() && values.oidc_client_id.trim().is_empty())
    {
        return Err("invalid_oidc_client_id");
    }
    if !clean_text(&values.oidc_subject, 512)
        || (!values.oidc_subject.is_empty() && values.oidc_subject.trim().is_empty())
    {
        return Err("invalid_oidc_subject");
    }
    if !clean_text(&values.proxy_username, 255) || values.proxy_username.contains(':') {
        return Err("invalid_proxy_username");
    }
    if !clean_text(&values.proxy_bypass_filter, 4096)
        || crate::proxy::validate_bypass_list(&values.proxy_bypass_filter).is_err()
    {
        return Err("invalid_proxy_bypass_filter");
    }
    if !stored {
        let oidc_fields = [
            !values.oidc_issuer.is_empty(),
            !values.oidc_origin.is_empty(),
            !values.oidc_client_id.is_empty(),
            !values.oidc_subject.is_empty(),
        ];
        let any_oidc = oidc_fields.iter().any(|&v| v);
        let all_oidc = oidc_fields.iter().all(|&v| v);
        if values.authentication_method == "oidc" && !all_oidc {
            return Err("invalid_oidc_configuration");
        }
        if any_oidc && !all_oidc {
            return Err("invalid_oidc_configuration");
        }
        if values.authentication_method == "external" && any_oidc {
            return Err("invalid_auth_configuration");
        }
        // Allow the operator to stage non-secret settings before provisioning
        // credentials. Startup validates complete pairs before installing either service.
        if !values.proxy_username.is_empty()
            && environment_value("HRRDARR_PROXY")
                .map_err(|_| "invalid_proxy_configuration")?
                .is_none_or(|v| v.is_empty())
        {
            return Err("invalid_proxy_configuration");
        }
    }
    for (flag, code) in [
        (
            &values.proxy_bypass_local_addresses,
            "invalid_proxy_bypass_local_addresses",
        ),
        (&values.analytics_enabled, "invalid_analytics_enabled"),
        (&values.launch_browser, "invalid_launch_browser"),
    ] {
        if !matches!(flag.as_str(), "" | "true" | "false") {
            return Err(code);
        }
    }
    Ok(parsed)
}

impl Choices {
    pub(super) fn new(bind: Option<&str>, hosts: Option<&str>, networks: Option<&str>) -> Self {
        let mut this = Self::default();
        for (field, value) in [
            ("bind", bind),
            ("allowed_hosts", hosts),
            ("trusted_networks", networks),
        ] {
            if let Some(value) = value {
                this.env.insert(field, value.to_owned());
            }
        }
        this.active = this.resolve(&HostValues::default()).0;
        this
    }
    pub(super) fn set_native_tls(&mut self, active: bool) {
        self.native_tls = active;
    }

    pub(super) fn set_url_base(&mut self, base: &str) -> Valid<()> {
        let mut candidate = self.active.clone();
        candidate.url_base = base.to_owned();
        candidate.bind.clear();
        validate(&candidate, true, self.probe, self.native_tls)?;
        self.env.insert("url_base", base.to_owned());
        self.active.url_base = base.to_owned();
        Ok(())
    }

    pub(super) fn capture(&mut self) -> Valid<()> {
        for (field, key) in [
            ("url_base", "HRRDARR_URL_BASE"),
            ("proxy", "HRRDARR_PROXY"),
            ("tls", "HRRDARR_TLS"),
            ("certificate_validation", "HRRDARR_CERTIFICATE_VALIDATION"),
            ("log_level", "HRRDARR_LOG_LEVEL"),
            ("update_channel", "HRRDARR_UPDATE_CHANNEL"),
            ("instance_name", "HRRDARR_INSTANCE_NAME"),
            ("authentication_method", "HRRDARR_AUTH_METHOD"),
            ("authentication_required", "HRRDARR_AUTH_REQUIRED"),
            ("oidc_issuer", "HRRDARR_OIDC_ISSUER"),
            ("oidc_origin", "HRRDARR_OIDC_ORIGIN"),
            ("oidc_client_id", "HRRDARR_OIDC_CLIENT_ID"),
            ("oidc_subject", "HRRDARR_OIDC_SUBJECT"),
            ("proxy_username", "HRRDARR_PROXY_USERNAME"),
            ("proxy_bypass_filter", "HRRDARR_PROXY_BYPASS"),
            (
                "proxy_bypass_local_addresses",
                "HRRDARR_PROXY_BYPASS_LOCAL_ADDRESSES",
            ),
            ("analytics_enabled", "HRRDARR_ANALYTICS_ENABLED"),
            ("launch_browser", "HRRDARR_LAUNCH_BROWSER"),
        ] {
            if let Some(mut value) = environment_value(key)? {
                // Only stored enum choices use an empty string to request the default.
                if value.is_empty()
                    && matches!(
                        field,
                        "tls"
                            | "certificate_validation"
                            | "log_level"
                            | "update_channel"
                            | "authentication_method"
                            | "authentication_required"
                            | "proxy_bypass_local_addresses"
                            | "analytics_enabled"
                            | "launch_browser"
                    )
                {
                    return Err("invalid_environment_value");
                }
                // `HRRDARR_TLS=native` is validated together with cert/key paths by `TlsConfig`.
                if field == "tls" && value == "native" {
                    if !self.native_tls {
                        return Err("invalid_tls_policy");
                    }
                    continue;
                }
                if field == "authentication_required"
                    && matches!(
                        value.as_str(),
                        "disabled-for-local-addresses" | "disabledForLocalAddresses"
                    )
                {
                    value = "disabled_for_local_addresses".to_owned();
                }
                self.env.insert(field, value);
            }
        }
        self.probe = std::env::var_os("HRRDARR_HEALTH_URL").is_some();
        self.active = self.resolve(&HostValues::default()).0;
        // A stored allowlist may supply the other half of an environment TLS policy.
        let mut input = self.active.clone();
        input.bind.clear();
        validate(&input, true, self.probe, self.native_tls)?;
        Ok(())
    }
    fn resolve(&self, stored: &HostValues) -> (HostValues, HostSources) {
        let pick = |key: &str, value: &str, fallback: &str| {
            if let Some(v) = self.env.get(key) {
                (v.clone(), HostSettingSource::Environment)
            } else if !value.is_empty() {
                (value.to_owned(), HostSettingSource::Stored)
            } else {
                (fallback.to_owned(), HostSettingSource::Default)
            }
        };
        let (bind, b) = pick("bind", &stored.bind, DEFAULT_BIND);
        let (allowed_hosts, h) = pick("allowed_hosts", &stored.allowed_hosts, "");
        let (trusted_networks, n) = pick("trusted_networks", &stored.trusted_networks, "");
        let (url_base, u) = pick("url_base", &stored.url_base, "");
        let (proxy, p) = pick("proxy", &stored.proxy, "");
        let (tls, t) = pick("tls", &stored.tls, "off");
        let (certificate_validation, validation_source) = pick(
            "certificate_validation",
            &stored.certificate_validation,
            "enabled",
        );
        let (log_level, l) = pick("log_level", &stored.log_level, "off");
        let (update_channel, c) = pick("update_channel", &stored.update_channel, "stable");
        let (instance_name, in_s) = pick("instance_name", &stored.instance_name, "hrrdarr");
        let (authentication_method, am_s) = pick(
            "authentication_method",
            &stored.authentication_method,
            "forms",
        );
        let (authentication_required, ar_s) = pick(
            "authentication_required",
            &stored.authentication_required,
            "enabled",
        );
        let (oidc_issuer, oi_s) = pick("oidc_issuer", &stored.oidc_issuer, "");
        let (oidc_origin, oo_s) = pick("oidc_origin", &stored.oidc_origin, "");
        let (oidc_client_id, oc_s) = pick("oidc_client_id", &stored.oidc_client_id, "");
        let (oidc_subject, os_s) = pick("oidc_subject", &stored.oidc_subject, "");
        let (proxy_username, pu_s) = pick("proxy_username", &stored.proxy_username, "");
        let (proxy_bypass_filter, pb_s) =
            pick("proxy_bypass_filter", &stored.proxy_bypass_filter, "");
        let (proxy_bypass_local_addresses, pl_s) = pick(
            "proxy_bypass_local_addresses",
            &stored.proxy_bypass_local_addresses,
            "false",
        );
        let (analytics_enabled, ae_s) =
            pick("analytics_enabled", &stored.analytics_enabled, "false");
        let (launch_browser, lb_s) = pick("launch_browser", &stored.launch_browser, "false");
        (
            HostValues {
                bind,
                allowed_hosts,
                trusted_networks,
                url_base,
                proxy,
                tls,
                certificate_validation,
                log_level,
                update_channel,
                instance_name,
                authentication_method,
                authentication_required,
                oidc_issuer,
                oidc_origin,
                oidc_client_id,
                oidc_subject,
                proxy_username,
                proxy_bypass_filter,
                proxy_bypass_local_addresses,
                analytics_enabled,
                launch_browser,
            },
            HostSources {
                bind: b,
                allowed_hosts: h,
                trusted_networks: n,
                url_base: u,
                proxy: p,
                tls: t,
                certificate_validation: validation_source,
                log_level: l,
                update_channel: c,
                instance_name: in_s,
                authentication_method: am_s,
                authentication_required: ar_s,
                oidc_issuer: oi_s,
                oidc_origin: oo_s,
                oidc_client_id: oc_s,
                oidc_subject: os_s,
                proxy_username: pu_s,
                proxy_bypass_filter: pb_s,
                proxy_bypass_local_addresses: pl_s,
                analytics_enabled: ae_s,
                launch_browser: lb_s,
            },
        )
    }
    fn view(&self, revision: i64, stored: HostValues) -> Valid<HostPreferences> {
        validate(&stored, true, self.probe, self.native_tls)?;
        let (effective, sources) = self.resolve(&stored);
        validate(&effective, false, self.probe, self.native_tls)?;
        Ok(HostPreferences {
            revision,
            stored,
            restart_required: self.active != effective,
            effective,
            sources,
            active: self.active.clone(),
        })
    }
}

async fn read(db: &Database) -> Result<HostWrite, crate::db::Error> {
    let c = db.connect().await?;
    read_on(&c).await
}
pub(crate) async fn read_on(c: &libsql::Connection) -> Result<HostWrite, crate::db::Error> {
    let row = c
        .query(
            "SELECT revision,settings FROM host_preferences WHERE id=1",
            (),
        )
        .await?
        .next()
        .await?
        .ok_or("missing host preferences")?;
    Ok(HostWrite {
        revision: row.get(0)?,
        stored: serde_json::from_str(&row.get::<String>(1)?)?,
    })
}

impl HostWrite {
    pub(crate) fn project(&self, item: &mut serde_json::Value) {
        for (field, value) in [
            ("instanceName", &self.stored.instance_name),
            ("branch", &self.stored.update_channel),
            ("logLevel", &self.stored.log_level),
        ] {
            if !value.is_empty() {
                item[field] = serde_json::json!(value);
            }
        }
    }

    // V3 shares the native restart-required preferences but cannot change access policy.
    pub(crate) fn patch(
        mut self,
        fields: &serde_json::Map<String, serde_json::Value>,
        current: &serde_json::Value,
    ) -> Valid<Option<(i64, String)>> {
        let mut changed = false;
        for (key, target) in [
            ("instanceName", &mut self.stored.instance_name),
            ("branch", &mut self.stored.update_channel),
            ("logLevel", &mut self.stored.log_level),
        ] {
            if let Some(value) = fields.get(key).filter(|v| **v != current[key]) {
                *target = value.as_str().ok_or("invalid_host_value")?.to_owned();
                changed = true;
            }
        }
        if !changed {
            return Ok(None);
        }
        validate(&self.stored, true, false, false)?;
        Ok(Some((
            self.revision,
            serde_json::to_string(&self.stored).map_err(|_| "invalid_host_value")?,
        )))
    }
}

impl HostConfig {
    pub async fn load_preferences(&mut self, db: &Database) -> Result<(), crate::db::Error> {
        let row = read(db).await?;
        let next = self.choices.view(row.revision, row.stored)?;
        let parsed = validate(
            &next.effective,
            false,
            self.choices.probe,
            self.choices.native_tls,
        )?;
        self.bind = parsed.bind;
        self.allowed_hosts = parsed.allowed_hosts;
        self.trusted_networks = parsed.trusted_networks;
        self.bind_source = next.sources.bind;
        self.allowed_hosts_source = next.sources.allowed_hosts;
        self.trusted_networks_source = next.sources.trusted_networks;
        // The forms display default must not opt an API-only host into interactive setup.
        let method_default = matches!(
            next.sources.authentication_method,
            HostSettingSource::Default
        );
        let required_default = matches!(
            next.sources.authentication_required,
            HostSettingSource::Default
        );
        self.choices.active = next.effective;
        self.sign_in.apply_preferences(
            if method_default {
                ""
            } else {
                &self.choices.active.authentication_method
            },
            if required_default {
                ""
            } else {
                &self.choices.active.authentication_required
            },
            &self.choices.active.oidc_issuer,
            &self.choices.active.oidc_origin,
            &self.choices.active.oidc_client_id,
            &self.choices.active.oidc_subject,
            &self.choices.active.url_base,
        )?;
        if let Some(settings) = &mut self.deployment {
            let dep = Arc::make_mut(settings);
            dep.set_sign_in(self.sign_in.clone());
            dep.set_proxy(
                &self.choices.active.proxy,
                &self.choices.active.proxy_username,
            )?;
        }
        Ok(())
    }

    /// Install once, after loading stored settings and before constructing any network clients.
    pub fn install_outbound_proxy(&self) -> Result<(), &'static str> {
        let user = (!self.choices.active.proxy_username.is_empty())
            .then_some(self.choices.active.proxy_username.as_str());
        let bypass = (!self.choices.active.proxy_bypass_filter.is_empty())
            .then_some(self.choices.active.proxy_bypass_filter.as_str());
        let bypass_local = self.choices.active.proxy_bypass_local_addresses == "true";
        crate::proxy::install_with(&self.choices.active.proxy, user, bypass, bypass_local)
    }

    pub fn certificate_validation(&self) -> crate::providers::http::CertificateValidation {
        self.choices
            .active
            .certificate_validation
            .parse()
            .unwrap_or_default()
    }

    pub fn url_base(&self) -> &str {
        &self.choices.active.url_base
    }
    pub(crate) fn trial_proxy(&self) -> Option<IpAddr> {
        if self.choices.active.tls == "proxy" {
            self.trusted_networks.probe_peer()
        } else {
            None
        }
    }
}

#[derive(Clone)]
struct Store {
    db: Arc<Database>,
    choices: Choices,
}
type Operator = Option<Extension<AuthenticatedOperator>>;
type Reply = Result<Json<HostPreferences>, Response>;

pub(super) fn router(db: Arc<Database>, choices: Choices) -> Router {
    Router::new()
        .route("/api/v1/config/host/preferences", get(show).put(save))
        .layer(DefaultBodyLimit::max(65536))
        .with_state(Store { db, choices })
}
fn access(operator: Operator, raw: Option<String>) -> Result<(), Response> {
    if operator.is_none() {
        return Err(host_error(
            StatusCode::FORBIDDEN,
            "administrator_required",
            "Sign in as an administrator.",
        ));
    }
    if raw.is_some() {
        return Err(invalid("invalid_host_query"));
    }
    Ok(())
}
fn invalid(code: &'static str) -> Response {
    host_error(
        StatusCode::BAD_REQUEST,
        code,
        "Check every host setting and its deployment constraints.",
    )
}
fn unavailable() -> Response {
    host_error(
        StatusCode::SERVICE_UNAVAILABLE,
        "host_preferences_unavailable",
        "Could not verify the host settings.",
    )
}
async fn show(State(store): State<Store>, op: Operator, RawQuery(query): RawQuery) -> Reply {
    access(op, query)?;
    let value = read(&store.db).await.map_err(|_| unavailable())?;
    store
        .choices
        .view(value.revision, value.stored)
        .map(Json)
        .map_err(|_| unavailable())
}
async fn save(
    State(store): State<Store>,
    op: Operator,
    RawQuery(query): RawQuery,
    body: Result<Json<HostWrite>, JsonRejection>,
) -> Reply {
    access(op, query)?;
    let Json(write) = body.map_err(|_| invalid("invalid_host_preferences"))?;
    if !(1..9007199254740991).contains(&write.revision) {
        return Err(invalid("invalid_host_revision"));
    }
    let next = store
        .choices
        .view(write.revision + 1, write.stored)
        .map_err(invalid)?;
    // An API write must not redirect a provisioned client secret to another
    // issuer. Rotate an active registration through deployment overrides.
    if environment_value("HRRDARR_OIDC_CLIENT_SECRET")
        .map_err(invalid)?
        .is_some()
        && (next.effective.oidc_issuer != next.active.oidc_issuer
            || next.effective.oidc_origin != next.active.oidc_origin
            || next.effective.oidc_client_id != next.active.oidc_client_id)
    {
        return Err(invalid("invalid_oidc_configuration"));
    }
    let data = serde_json::to_string(&next.stored).map_err(|_| unavailable())?;
    let c = store.db.connect().await.map_err(|_| unavailable())?;
    let changed = c
        .execute(
            "UPDATE host_preferences SET revision=revision+1,settings=? WHERE id=1 AND revision=?",
            libsql::params![data, write.revision],
        )
        .await
        .map_err(|_| unavailable())?;
    if changed != 1 {
        return Err(host_error(
            StatusCode::CONFLICT,
            "host_preferences_changed",
            "Reload before saving. The host settings changed.",
        ));
    }
    Ok(Json(next))
}

// Strip the deployment prefix once, before either application chooses its credential scope.
type Disk = Option<Arc<crate::logging::LogStore>>;
pub(super) fn mount(app: Router, values: HostValues, disk: Disk) -> Router {
    if values.url_base.is_empty() && values.log_level == "off" && disk.is_none() {
        return app;
    }
    Router::new()
        .fallback_service(app)
        .layer(middleware::from_fn_with_state(
            (Arc::new(values), disk),
            dispatch,
        ))
}

const MAX_REDIRECT_LOCATION_BYTES: usize = 8192;

fn url_base_redirect(url_base: &str, path: &axum::http::uri::PathAndQuery) -> Response {
    let raw_path = path.path();
    if !raw_path.starts_with('/') {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let mut target = String::with_capacity(url_base.len() + path.as_str().len());
    target.push_str(url_base);
    target.push_str(raw_path);
    if let Some(query) = path.query() {
        target.push('?');
        target.push_str(query);
    }
    if target.len() > MAX_REDIRECT_LOCATION_BYTES {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let Ok(location) = HeaderValue::from_str(&target) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    (
        StatusCode::TEMPORARY_REDIRECT,
        [
            (header::LOCATION, location),
            (header::CACHE_CONTROL, HeaderValue::from_static("no-store")),
        ],
    )
        .into_response()
}

fn allowlisted_method(method: &axum::http::Method) -> &'static str {
    match *method {
        axum::http::Method::GET => "GET",
        axum::http::Method::POST => "POST",
        axum::http::Method::PUT => "PUT",
        axum::http::Method::DELETE => "DELETE",
        axum::http::Method::PATCH => "PATCH",
        axum::http::Method::HEAD => "HEAD",
        axum::http::Method::OPTIONS => "OPTIONS",
        _ => "OTHER",
    }
}

fn is_log_inspection_read(method: &str, path: &str) -> bool {
    if method != "GET" {
        return false;
    }
    path == "/api/v1/system/events"
        || path.starts_with("/api/v1/system/logs/")
        || matches!(
            path,
            "/sonarr/api/v3/log"
                | "/radarr/api/v3/log"
                | "/sonarr/api/v3/log/file"
                | "/radarr/api/v3/log/file"
                | "/sonarr/api/v3/log/file/update"
                | "/radarr/api/v3/log/file/update"
        )
        || path.starts_with("/sonarr/api/v3/log/file/")
        || path.starts_with("/radarr/api/v3/log/file/")
        || path.starts_with("/sonarr/logfile/")
        || path.starts_with("/radarr/logfile/")
        || path.starts_with("/sonarr/updatelogfile/")
        || path.starts_with("/radarr/updatelogfile/")
}

async fn dispatch(
    State((config, disk)): State<(Arc<HostValues>, Disk)>,
    req: Request,
    next: Next,
) -> Response {
    let method = allowlisted_method(req.method());
    let prepared = if !config.url_base.is_empty() {
        let (mut parts, body) = req.into_parts();
        let mut uri = parts.uri.into_parts();
        let Some(path) = uri.path_and_query.as_ref() else {
            return StatusCode::NOT_FOUND.into_response();
        };
        let matched = path
            .path()
            .strip_prefix(&config.url_base)
            .filter(|rest| rest.is_empty() || rest.starts_with('/'));
        if let Some(rest) = matched {
            let mut relative = if rest.is_empty() {
                "/".to_owned()
            } else {
                rest.to_owned()
            };
            if let Some(query) = path.query() {
                relative.push('?');
                relative.push_str(query);
            }
            let Ok(suffix) = relative.parse() else {
                return StatusCode::BAD_REQUEST.into_response();
            };
            uri.path_and_query = Some(suffix);
            let Ok(uri) = axum::http::Uri::from_parts(uri) else {
                return StatusCode::BAD_REQUEST.into_response();
            };
            parts.uri = uri.clone();
            parts.extensions.insert(axum::extract::OriginalUri(uri));
            Ok(Request::from_parts(parts, body))
        } else {
            Err(url_base_redirect(&config.url_base, path))
        }
    } else {
        Ok(req)
    };
    let started = std::time::Instant::now();
    let (scope, path_for_filter, response) = match prepared {
        Err(redirect) => ("system", String::new(), redirect),
        Ok(req) => {
            let path_for_filter = req.uri().path().to_owned();
            let scope = match path_for_filter.split('/').nth(1) {
                Some("sonarr") => "tv",
                Some("radarr") => "movies",
                Some("api") => "system",
                _ => "system",
            };
            (scope, path_for_filter, next.run(req).await)
        }
    };
    let status = response.status();
    let suppress_store = response
        .extensions()
        .get::<crate::logging::SuppressDiskHttpLog>()
        .is_some()
        || (status.is_success() && is_log_inspection_read(method, &path_for_filter));
    let configured_level = crate::logging::LogLevel::parse(&config.log_level).unwrap_or_default();
    let store_level = disk
        .as_ref()
        .map_or(crate::logging::LogLevel::Off, |store| store.level());
    let entry_level = if status.is_server_error() {
        crate::logging::LogLevel::Error
    } else if status.is_client_error() {
        crate::logging::LogLevel::Warn
    } else {
        crate::logging::LogLevel::Info
    };
    let emit_stderr =
        configured_level != crate::logging::LogLevel::Off && entry_level <= configured_level;
    let emit_store = !suppress_store
        && store_level != crate::logging::LogLevel::Off
        && entry_level <= store_level;
    if emit_stderr || emit_store {
        // No target path, user-supplied method, headers, cookies, query or body enters the log.
        let effective = configured_level.max(store_level);
        let elapsed_us = started.elapsed().as_micros();
        let mut line = format!(
            "event=http_response method={method} status={}",
            status.as_u16()
        );
        if effective >= crate::logging::LogLevel::Debug {
            line.push_str(&format!(" scope={scope} elapsed_us={elapsed_us}"));
        }
        if effective >= crate::logging::LogLevel::Trace {
            line.push_str(&format!(" request_id={}", uuid::Uuid::new_v4()));
        }
        if emit_stderr {
            eprintln!("{line}");
        }
        if emit_store && let Some(store) = disk {
            let (exception_type, exception) = if status.is_server_error() {
                (
                    Some(format!("http_{}", status.as_u16())),
                    Some(format!("HTTP {method} returned {}", status.as_u16())),
                )
            } else {
                (None, None)
            };
            store.record(crate::logging::NewLogEntry {
                scope: scope.to_owned(),
                level: entry_level,
                component: "hrrdarr::http".to_owned(),
                method: Some(method.to_owned()),
                message: line,
                exception,
                exception_type,
                command_id: None,
                library_id: None,
                subject: None,
            });
        }
    }
    response
}

#[test]
fn disabling_a_stored_proxy_allows_removing_the_health_endpoint() {
    let mut choices = Choices::new(None, None, None);
    let mut stored = HostValues {
        proxy: "http://127.0.0.1:8118".to_owned(),
        ..Default::default()
    };
    assert!(choices.view(1, stored.clone()).is_err());
    choices.env.insert("proxy", String::new());
    let disabled = choices.view(1, stored.clone()).unwrap();
    assert!(disabled.effective.proxy.is_empty());
    assert!(matches!(
        disabled.sources.proxy,
        HostSettingSource::Environment
    ));
    assert_eq!(disabled.stored.proxy, stored.proxy);
    // Shadowed values still have to be valid origins without credentials.
    stored.proxy = "https://user@proxy.invalid".into();
    assert!(choices.view(1, stored).is_err());
}

#[test]
fn setting_url_base_preserves_previously_loaded_preferences() {
    let mut choices = Choices::new(None, Some("media.example"), Some("127.0.0.1/32"));
    choices.active.tls = "proxy".into();
    choices.active.log_level = "info".into();
    choices.set_url_base("/media").unwrap();
    assert_eq!(choices.active.url_base, "/media");
    assert_eq!(choices.active.tls, "proxy");
    assert_eq!(choices.active.log_level, "info");
}
