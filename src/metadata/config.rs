//! Operator-configurable metadata origins, mirror URLs, and direct API-key fallback settings.
//! Secrets are never formatted into Debug output, logs, HTTP errors, or API status payloads.
use super::{MetadataError, Result};
use serde::{Deserialize, Serialize};
use std::env;

pub(super) const TV_ORIGIN: &str = "https://skyhook.sonarr.tv/v2/tvdb/";
pub(super) const MOVIE_ORIGIN: &str = "https://api.radarr.video/v1/";
pub(super) const THEXEM_ORIGIN: &str = "https://thexem.info/";
pub(super) const SONARR_SERVICES_ORIGIN: &str = "https://services.sonarr.tv/v1/";
pub(super) const TVDB_DIRECT_ORIGIN: &str = "https://api4.thetvdb.com/v4/";
pub(super) const TMDB_DIRECT_ORIGIN: &str = "https://api.themoviedb.org/3/";

pub const ENV_TV_METADATA_ORIGIN: &str = "HRRDARR_TV_METADATA_ORIGIN";
pub const ENV_MOVIE_METADATA_ORIGIN: &str = "HRRDARR_MOVIE_METADATA_ORIGIN";
pub const ENV_THEXEM_ORIGIN: &str = "HRRDARR_THEXEM_ORIGIN";
pub const ENV_SONARR_SERVICES_ORIGIN: &str = "HRRDARR_SONARR_SERVICES_ORIGIN";
pub const ENV_TVDB_ORIGIN: &str = "HRRDARR_TVDB_ORIGIN";
pub const ENV_TMDB_ORIGIN: &str = "HRRDARR_TMDB_ORIGIN";
pub const ENV_TVDB_API_KEY: &str = "HRRDARR_TVDB_API_KEY";
pub const ENV_TMDB_API_KEY: &str = "HRRDARR_TMDB_API_KEY";
pub const ENV_METADATA_FALLBACK_MODE: &str = "HRRDARR_METADATA_FALLBACK_MODE";

const MAX_ORIGIN_BYTES: usize = 2048;
const MAX_API_KEY_BYTES: usize = 512;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
#[serde(rename_all = "snake_case")]
pub enum MetadataFallbackMode {
    #[default]
    ProxyOnly,
    ProxyWithFallback,
    DirectOnly,
}

impl MetadataFallbackMode {
    pub fn parse(raw: &str) -> Result<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "proxy_only" => Ok(Self::ProxyOnly),
            "proxy_with_fallback" => Ok(Self::ProxyWithFallback),
            "direct_only" => Ok(Self::DirectOnly),
            _ => Err(MetadataError::InvalidInput),
        }
    }
}

/// Non-secret summary of active metadata origins and fallback readiness.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
pub struct MetadataOriginStatus {
    pub tv_origin: String,
    pub movie_origin: String,
    pub xem_origin: String,
    pub sonarr_services_origin: String,
    pub fallback_mode: MetadataFallbackMode,
    pub tvdb_api_key_configured: bool,
    pub tmdb_api_key_configured: bool,
}

#[derive(Clone)]
pub struct MetadataOriginConfig {
    pub tv_origin: String,
    pub movie_origin: String,
    pub xem_origin: String,
    pub sonarr_services_origin: String,
    pub tvdb_direct_origin: String,
    pub tmdb_direct_origin: String,
    pub tvdb_api_key: Option<String>,
    pub tmdb_api_key: Option<String>,
    pub fallback_mode: MetadataFallbackMode,
}

impl std::fmt::Debug for MetadataOriginConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MetadataOriginConfig")
            .field("tv_origin", &self.tv_origin)
            .field("movie_origin", &self.movie_origin)
            .field("xem_origin", &self.xem_origin)
            .field("sonarr_services_origin", &self.sonarr_services_origin)
            .field("tvdb_direct_origin", &self.tvdb_direct_origin)
            .field("tmdb_direct_origin", &self.tmdb_direct_origin)
            .field(
                "tvdb_api_key",
                &self.tvdb_api_key.as_ref().map(|_| "[redacted]"),
            )
            .field(
                "tmdb_api_key",
                &self.tmdb_api_key.as_ref().map(|_| "[redacted]"),
            )
            .field("fallback_mode", &self.fallback_mode)
            .finish()
    }
}

impl Default for MetadataOriginConfig {
    fn default() -> Self {
        Self {
            tv_origin: TV_ORIGIN.into(),
            movie_origin: MOVIE_ORIGIN.into(),
            xem_origin: THEXEM_ORIGIN.into(),
            sonarr_services_origin: SONARR_SERVICES_ORIGIN.into(),
            tvdb_direct_origin: TVDB_DIRECT_ORIGIN.into(),
            tmdb_direct_origin: TMDB_DIRECT_ORIGIN.into(),
            tvdb_api_key: None,
            tmdb_api_key: None,
            fallback_mode: MetadataFallbackMode::ProxyOnly,
        }
    }
}

fn env_optional(key: &str) -> Result<Option<String>> {
    match env::var(key) {
        Ok(value) => {
            let trimmed = value.trim();
            if trimmed.is_empty() {
                Ok(None)
            } else {
                Ok(Some(trimmed.to_owned()))
            }
        }
        Err(env::VarError::NotPresent) => Ok(None),
        Err(_) => Err(MetadataError::InvalidInput),
    }
}

/// Validates an operator-configured metadata origin or mirror URL.
/// Requires `https://` for remote hosts; permits `http://` only for explicit loopback addresses.
pub fn validate_operator_origin(raw: &str) -> Result<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > MAX_ORIGIN_BYTES
        || trimmed.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return Err(MetadataError::InvalidInput);
    }
    let mut url = url::Url::parse(trimmed).map_err(|_| MetadataError::InvalidInput)?;
    if !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(MetadataError::InvalidInput);
    }
    let loopback = match url.host() {
        Some(url::Host::Domain(host)) => host.eq_ignore_ascii_case("localhost"),
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        None => return Err(MetadataError::InvalidInput),
    };
    match url.scheme() {
        "https" => {
            if url.port() == Some(0) {
                return Err(MetadataError::InvalidInput);
            }
        }
        "http" if loopback && url.port().is_some_and(|p| p > 0) => {}
        _ => return Err(MetadataError::InvalidInput),
    }
    if !url.path().ends_with('/') {
        let path = format!("{}/", url.path());
        url.set_path(&path);
    }
    Ok(url.into())
}

pub fn validate_api_key(raw: &str) -> Result<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > MAX_API_KEY_BYTES
        || trimmed.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return Err(MetadataError::InvalidInput);
    }
    Ok(trimmed.to_owned())
}

/// Derives the root `http://127.0.0.1:PORT/` from a loopback TV origin (stripping `/v2/tvdb/`).
pub(super) fn loopback_root(origin: &str) -> String {
    origin.strip_suffix("v2/tvdb/").unwrap_or(origin).to_owned()
}

impl MetadataOriginConfig {
    pub fn from_env() -> Result<Self> {
        let mut cfg = Self::default();
        if let Some(v) = env_optional(ENV_TV_METADATA_ORIGIN)? {
            cfg.tv_origin = validate_operator_origin(&v)?;
        }
        if let Some(v) = env_optional(ENV_MOVIE_METADATA_ORIGIN)? {
            cfg.movie_origin = validate_operator_origin(&v)?;
        }
        if let Some(v) = env_optional(ENV_THEXEM_ORIGIN)? {
            cfg.xem_origin = validate_operator_origin(&v)?;
        }
        if let Some(v) = env_optional(ENV_SONARR_SERVICES_ORIGIN)? {
            cfg.sonarr_services_origin = validate_operator_origin(&v)?;
        }
        if let Some(v) = env_optional(ENV_TVDB_ORIGIN)? {
            cfg.tvdb_direct_origin = validate_operator_origin(&v)?;
        }
        if let Some(v) = env_optional(ENV_TMDB_ORIGIN)? {
            cfg.tmdb_direct_origin = validate_operator_origin(&v)?;
        }
        if let Some(v) = env_optional(ENV_TVDB_API_KEY)? {
            cfg.tvdb_api_key = Some(validate_api_key(&v)?);
        }
        if let Some(v) = env_optional(ENV_TMDB_API_KEY)? {
            cfg.tmdb_api_key = Some(validate_api_key(&v)?);
        }
        cfg.fallback_mode = match env_optional(ENV_METADATA_FALLBACK_MODE)? {
            Some(mode) => MetadataFallbackMode::parse(&mode)?,
            None if cfg.tvdb_api_key.is_some() || cfg.tmdb_api_key.is_some() => {
                MetadataFallbackMode::ProxyWithFallback
            }
            None => MetadataFallbackMode::ProxyOnly,
        };
        cfg.validated()
    }

    pub fn validated(mut self) -> Result<Self> {
        self.tv_origin = validate_operator_origin(&self.tv_origin)?;
        self.movie_origin = validate_operator_origin(&self.movie_origin)?;
        self.xem_origin = validate_operator_origin(&self.xem_origin)?;
        self.sonarr_services_origin = validate_operator_origin(&self.sonarr_services_origin)?;
        self.tvdb_direct_origin = validate_operator_origin(&self.tvdb_direct_origin)?;
        self.tmdb_direct_origin = validate_operator_origin(&self.tmdb_direct_origin)?;
        self.tvdb_api_key = self
            .tvdb_api_key
            .as_deref()
            .map(validate_api_key)
            .transpose()?;
        self.tmdb_api_key = self
            .tmdb_api_key
            .as_deref()
            .map(validate_api_key)
            .transpose()?;
        Ok(self)
    }

    pub fn status(&self) -> MetadataOriginStatus {
        MetadataOriginStatus {
            tv_origin: self.tv_origin.clone(),
            movie_origin: self.movie_origin.clone(),
            xem_origin: self.xem_origin.clone(),
            sonarr_services_origin: self.sonarr_services_origin.clone(),
            fallback_mode: self.fallback_mode,
            tvdb_api_key_configured: self.tvdb_api_key.is_some(),
            tmdb_api_key_configured: self.tmdb_api_key.is_some(),
        }
    }

    pub(super) fn uses_tv_proxy(&self) -> bool {
        self.fallback_mode != MetadataFallbackMode::DirectOnly
    }

    pub(super) fn uses_movie_proxy(&self) -> bool {
        self.fallback_mode != MetadataFallbackMode::DirectOnly
    }

    pub(super) fn allows_tv_direct(&self) -> bool {
        self.tvdb_api_key.is_some()
            && matches!(
                self.fallback_mode,
                MetadataFallbackMode::ProxyWithFallback | MetadataFallbackMode::DirectOnly
            )
    }

    pub(super) fn allows_movie_direct(&self) -> bool {
        self.tmdb_api_key.is_some()
            && matches!(
                self.fallback_mode,
                MetadataFallbackMode::ProxyWithFallback | MetadataFallbackMode::DirectOnly
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn operator_origin_validation_and_secret_redaction() {
        assert_eq!(
            validate_operator_origin("https://mirror.example.org/v2/tvdb").unwrap(),
            "https://mirror.example.org/v2/tvdb/"
        );
        assert_eq!(
            validate_operator_origin("http://127.0.0.1:9000/v2/tvdb").unwrap(),
            "http://127.0.0.1:9000/v2/tvdb/"
        );
        for bad in [
            "",
            "http://mirror.example.org/v2/tvdb/",
            "http://127.0.0.1:0/",
            "https://user:pass@mirror.example.org/",
            "https://mirror.example.org/?q=1",
            "https://mirror.example.org/#frag",
            "ftp://mirror.example.org/",
        ] {
            assert!(validate_operator_origin(bad).is_err(), "{bad}");
        }
        let cfg = MetadataOriginConfig {
            tvdb_api_key: Some("SUPER_SECRET_TVDB".into()),
            tmdb_api_key: Some("SUPER_SECRET_TMDB".into()),
            fallback_mode: MetadataFallbackMode::ProxyWithFallback,
            ..Default::default()
        }
        .validated()
        .unwrap();
        let debug = format!("{cfg:?}");
        assert!(!debug.contains("SUPER_SECRET_TVDB"));
        assert!(!debug.contains("SUPER_SECRET_TMDB"));
        let status = cfg.status();
        assert!(status.tvdb_api_key_configured);
        assert!(status.tmdb_api_key_configured);
    }
}
