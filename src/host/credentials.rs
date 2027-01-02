//! Explicitly issued application keys. Only their application-bound digest
//! and a revision survive the issuing response. All administration routes
//! live behind the administrator session and mutation-origin checks.
use super::{
    EffectiveRequestContext,
    auth::{Auth, Forwarded},
    host_error,
};
use crate::db::{Database, sha256_hex};
use axum::{
    Extension, Json, Router,
    extract::{DefaultBodyLimit, Path, State},
    http::{HeaderMap, StatusCode},
    response::Response,
    routing::{get, post},
};
use libsql::params;
use ring::rand::{SecureRandom, SystemRandom};
use serde::{Deserialize, Serialize};
use std::{sync::Arc, time::Duration};
use subtle::ConstantTimeEq;
use ts_rs::TS;

const KEY_BYTES: usize = 16;
pub(crate) const ISSUED_KEY_CHARS: usize = 2 * KEY_BYTES;
const DB_TIMEOUT: Duration = Duration::from_secs(5);
const KEY_HEADER: &str = "x-api-key";
const MAX_REVISION: i64 = 9_007_199_254_740_991;

#[derive(Clone, Copy, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
pub(crate) enum KeyApplication {
    Native,
    Sonarr,
    Radarr,
}

impl KeyApplication {
    fn name(self) -> &'static str {
        match self {
            Self::Native => "native",
            Self::Sonarr => "sonarr",
            Self::Radarr => "radarr",
        }
    }
    fn parse(value: &str) -> Option<Self> {
        match value {
            "native" => Some(Self::Native),
            "sonarr" => Some(Self::Sonarr),
            "radarr" => Some(Self::Radarr),
            _ => None,
        }
    }
    fn digest(self, key: &str) -> String {
        sha256_hex(format!("hrrdarr:api-key:v1:{}:{key}", self.name()).as_bytes())
    }
}

/// Optional deployment-provided scoped V3 API key digests for headless/API-only mode.
#[derive(Clone, Default)]
pub(crate) struct EnvKeys {
    sonarr: Option<String>,
    radarr: Option<String>,
    // Keep only a health signal. Application-bound digests cannot detect cross-scope reuse.
    unsafe_pattern: bool,
}

impl std::fmt::Debug for EnvKeys {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EnvKeys")
            .field("sonarr", &self.sonarr.is_some())
            .field("radarr", &self.radarr.is_some())
            .finish()
    }
}

impl EnvKeys {
    pub(super) fn from_env() -> Result<Self, &'static str> {
        let sonarr = super::environment_value("HRRDARR_SONARR_API_KEY")?;
        let radarr = super::environment_value("HRRDARR_RADARR_API_KEY")?;
        Self::from_values(sonarr.as_deref(), radarr.as_deref())
    }

    pub(super) fn from_values(
        sonarr: Option<&str>,
        radarr: Option<&str>,
    ) -> Result<Self, &'static str> {
        let parse =
            |app: KeyApplication, raw: Option<&str>| -> Result<Option<String>, &'static str> {
                let Some(key) = raw else {
                    return Ok(None);
                };
                if key.len() != ISSUED_KEY_CHARS || !key.bytes().all(|b| b.is_ascii_hexdigit()) {
                    return Err("invalid_api_key_configuration");
                }
                Ok(Some(app.digest(key)))
            };
        Ok(Self {
            sonarr: parse(KeyApplication::Sonarr, sonarr)?,
            radarr: parse(KeyApplication::Radarr, radarr)?,
            unsafe_pattern: sonarr
                .zip(radarr)
                .is_some_and(|(a, b)| bool::from(a.as_bytes().ct_eq(b.as_bytes())))
                || [sonarr, radarr]
                    .into_iter()
                    .flatten()
                    .any(|s| s.as_bytes().windows(2).all(|w| w[0] == w[1])),
        })
    }

    fn digest(&self, application: KeyApplication) -> Option<&str> {
        match application {
            KeyApplication::Sonarr => self.sonarr.as_deref(),
            KeyApplication::Radarr => self.radarr.as_deref(),
            KeyApplication::Native => None,
        }
    }

    fn has(&self, application: KeyApplication) -> bool {
        self.digest(application).is_some()
    }
}

/// Database-issued secrets have fixed random length. Validate the live credential registry
/// without retrieving any digest or treating an intentionally revoked key as a finding.
pub(crate) async fn needs_rotation(
    sign_in: &super::auth::SignIn,
    c: &libsql::Connection,
) -> libsql::Result<bool> {
    let mut rows=c.query("SELECT count(*) FROM application_credentials WHERE application IN ('native','sonarr','radarr')
        AND (key_digest IS NULL OR (revision>0 AND length(key_digest)=64 AND key_digest NOT GLOB '*[^0-9a-f]*'))",()).await?;
    let valid = rows.next().await?.map(|r| r.get::<i64>(0)).transpose()? == Some(3);
    Ok(!valid || sign_in.api_keys.unsafe_pattern)
}

#[derive(Serialize, TS)]
pub(crate) struct ApplicationKeyStatus {
    application: KeyApplication,
    revision: i64,
    configured: bool,
    managed_by_environment: bool,
}
#[derive(Serialize, TS)]
pub(crate) struct ApplicationKeyList {
    items: Vec<ApplicationKeyStatus>,
}
#[derive(Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub(crate) struct ApplicationKeyChange {
    expected_revision: i64,
}
// Deliberately no Debug or Deserialize. Issued only as the successful rotation response.
#[derive(Serialize, TS)]
pub(crate) struct ApplicationKeyIssued {
    application: KeyApplication,
    revision: i64,
    key: String,
}

pub(super) fn router(auth: Auth) -> Router {
    Router::new()
        .route("/api/v1/auth/keys", get(list))
        .route("/api/v1/auth/keys/{application}/rotate", post(rotate))
        .route("/api/v1/auth/keys/{application}/revoke", post(revoke))
        .layer(DefaultBodyLimit::max(1024))
        .with_state(auth)
}

fn unavailable() -> Response {
    host_error(
        StatusCode::SERVICE_UNAVAILABLE,
        "application_keys_unavailable",
        "Application key state could not be confirmed",
    )
}

fn managed_by_environment() -> Response {
    host_error(
        StatusCode::CONFLICT,
        "application_key_managed_by_environment",
        "Application key is managed by the deployment environment",
    )
}

async fn list(State(auth): State<Auth>) -> Result<Json<ApplicationKeyList>, Response> {
    tokio::time::timeout(DB_TIMEOUT, async {
        let c=auth.database().connect().await.map_err(|_|unavailable())?;
        let sql="SELECT application,revision,key_digest IS NOT NULL FROM application_credentials ORDER BY application";
        let mut rows=c.query(sql,()).await.map_err(|_|unavailable())?;
        let mut items=Vec::with_capacity(3);
        while let Some(row)=rows.next().await.map_err(|_|unavailable())?{
            let application=KeyApplication::parse(&row.get::<String>(0).map_err(|_|unavailable())?).ok_or_else(unavailable)?;
            let managed_by_environment=auth.env_keys().has(application);
            items.push(ApplicationKeyStatus{
                application,
                revision:row.get(1).map_err(|_|unavailable())?,
                configured:row.get::<i64>(2).map_err(|_|unavailable())?==1 || managed_by_environment,
                managed_by_environment,
            });
        }
        if items.len()!=3{return Err(unavailable());}
        Ok(Json(ApplicationKeyList{items}))
    }).await.map_err(|_|unavailable())?
}

async fn change(
    auth: &Auth,
    ctx: &EffectiveRequestContext,
    proxied: Forwarded,
    headers: &HeaderMap,
    application: KeyApplication,
    input: ApplicationKeyChange,
    digest: Option<String>,
) -> Result<i64, Response> {
    if !(0..MAX_REVISION).contains(&input.expected_revision) {
        return Err(host_error(
            StatusCode::BAD_REQUEST,
            "invalid_key_revision",
            "Invalid application key revision",
        ));
    }
    let _guard = auth.key_write(ctx, proxied, headers).await?;
    if auth.env_keys().has(application) {
        return Err(managed_by_environment());
    }
    let sql = if auth.requires_local_admin() {
        "UPDATE application_credentials SET revision=revision+1,key_digest=?1
         WHERE application=?2 AND revision=?3 AND (?1 IS NOT NULL OR key_digest IS NOT NULL)
         AND EXISTS(SELECT 1 FROM administrator WHERE singleton=1 AND password_hash IS NOT NULL)"
    } else {
        "UPDATE application_credentials SET revision=revision+1,key_digest=?1
         WHERE application=?2 AND revision=?3 AND (?1 IS NOT NULL OR key_digest IS NOT NULL)"
    };
    let changed = tokio::time::timeout(DB_TIMEOUT, async {
        let c = auth.database().connect().await?;
        c.execute(
            sql,
            params![digest, application.name(), input.expected_revision],
        )
        .await
    })
    .await
    .map_err(|_| unavailable())?
    .map_err(|_| unavailable())?;
    if changed != 1 {
        return Err(host_error(
            StatusCode::CONFLICT,
            "application_key_changed",
            "Reload application key status before continuing",
        ));
    }
    Ok(input.expected_revision + 1)
}

fn new_key() -> Result<String, Response> {
    let mut bytes = [0u8; KEY_BYTES];
    SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| unavailable())?;
    Ok(uuid::Uuid::from_bytes(bytes).simple().to_string())
}

async fn rotate(
    State(auth): State<Auth>,
    Extension(ctx): Extension<EffectiveRequestContext>,
    Extension(proxied): Extension<Forwarded>,
    headers: HeaderMap,
    Path(application): Path<KeyApplication>,
    Json(input): Json<ApplicationKeyChange>,
) -> Result<Json<ApplicationKeyIssued>, Response> {
    let key = new_key()?;
    let revision = change(
        &auth,
        &ctx,
        proxied,
        &headers,
        application,
        input,
        Some(application.digest(&key)),
    )
    .await?;
    Ok(Json(ApplicationKeyIssued {
        application,
        revision,
        key,
    }))
}
async fn revoke(
    State(auth): State<Auth>,
    Extension(ctx): Extension<EffectiveRequestContext>,
    Extension(proxied): Extension<Forwarded>,
    headers: HeaderMap,
    Path(application): Path<KeyApplication>,
    Json(input): Json<ApplicationKeyChange>,
) -> Result<Json<ApplicationKeyStatus>, Response> {
    let revision = change(&auth, &ctx, proxied, &headers, application, input, None).await?;
    Ok(Json(ApplicationKeyStatus {
        application,
        revision,
        configured: false,
        managed_by_environment: false,
    }))
}

/// The V3 `ResetApiKey` command (and operator capability marker for privileged
/// V3 commands), granted either when the operator is signed in alongside the
/// application's key or when `HRRDARR_V3_API_KEY_ADMIN=true` is enabled.
/// The key is stored as a digest, so the command's reply is the only place
/// the new key ever appears, as with native rotation.
#[derive(Clone)]
pub(crate) struct OperatorKeyReset {
    mode: ResetMode,
    application: KeyApplication,
}

#[derive(Clone)]
enum ResetMode {
    Installed {
        auth: Auth,
        ctx: EffectiveRequestContext,
        proxied: Forwarded,
        api_key_admin: bool,
    },
    ApiOnly {
        db: Arc<Database>,
        env_keys: EnvKeys,
    },
}

fn command_application(path: &str) -> Option<KeyApplication> {
    match path.trim_end_matches('/') {
        "/sonarr/api/v3/command" => Some(KeyApplication::Sonarr),
        "/radarr/api/v3/command" => Some(KeyApplication::Radarr),
        _ => None,
    }
}

impl OperatorKeyReset {
    pub(super) fn for_path(
        auth: &Auth,
        ctx: &EffectiveRequestContext,
        proxied: Forwarded,
        path: &str,
        api_key_admin: bool,
    ) -> Option<Self> {
        let application = command_application(path)?;
        Some(Self {
            mode: ResetMode::Installed {
                auth: auth.clone(),
                ctx: ctx.clone(),
                proxied,
                api_key_admin,
            },
            application,
        })
    }

    pub(super) fn for_api_only(db: Arc<Database>, env_keys: EnvKeys, path: &str) -> Option<Self> {
        let application = command_application(path)?;
        Some(Self {
            mode: ResetMode::ApiOnly { db, env_keys },
            application,
        })
    }

    /// Replaces this application's key whatever its revision, like the pinned command. The
    /// operator is rechecked after the body is read, under the same lock as account recovery.
    pub(crate) async fn reset(&self, headers: &HeaderMap) -> Result<(i64, String), Response> {
        let key = new_key()?;
        let digest = self.application.digest(&key);
        let (db, require_admin, _guard) = match &self.mode {
            ResetMode::Installed {
                auth,
                ctx,
                proxied,
                api_key_admin,
            } => {
                let guard = auth
                    .key_write_with_admin(ctx, *proxied, headers, *api_key_admin)
                    .await?;
                if auth.env_keys().has(self.application) {
                    return Err(managed_by_environment());
                }
                (auth.database(), auth.requires_local_admin(), Some(guard))
            }
            ResetMode::ApiOnly { db, env_keys } => {
                if env_keys.has(self.application) {
                    return Err(managed_by_environment());
                }
                (db.as_ref(), false, None)
            }
        };
        let sql = if require_admin {
            "UPDATE application_credentials SET revision=revision+1,key_digest=?1
             WHERE application=?2 AND revision<?3
             AND EXISTS(SELECT 1 FROM administrator WHERE singleton=1 AND password_hash IS NOT NULL)
             RETURNING revision"
        } else {
            "UPDATE application_credentials SET revision=revision+1,key_digest=?1
             WHERE application=?2 AND revision<?3
             RETURNING revision"
        };
        let revision = tokio::time::timeout(DB_TIMEOUT, async {
            let c = db.connect().await?;
            let mut rows = c
                .query(sql, params![digest, self.application.name(), MAX_REVISION])
                .await?;
            rows.next().await?.map(|r| r.get::<i64>(0)).transpose()
        })
        .await
        .map_err(|_| unavailable())?
        .map_err(|_| unavailable())?;
        let revision = revision.ok_or_else(|| {
            host_error(
                StatusCode::CONFLICT,
                "application_key_changed",
                "Reload application key status before continuing",
            )
        })?;
        Ok((revision, key))
    }
}

pub(super) fn key_present(headers: &HeaderMap) -> bool {
    headers.contains_key(KEY_HEADER)
}
pub(super) fn requires_client_key(path: &str) -> bool {
    matches!(path.split('/').nth(1), Some("sonarr" | "radarr"))
}

/// `/sonarr` or `/radarr` when the path is under that application's V3 API.
pub(super) fn v3_domain(path: &str) -> Option<crate::api::MediaDomain> {
    let (app, rest) = path.strip_prefix('/')?.split_once('/')?;
    let domain = match app {
        "sonarr" => crate::api::MediaDomain::Tv,
        "radarr" => crate::api::MediaDomain::Movies,
        _ => return None,
    };
    (rest == "api/v3" || rest.starts_with("api/v3/")).then_some(domain)
}
/// Liveness for container health checks and monitors, which should not have to hold a key.
pub(super) fn is_ping(path: &str) -> bool {
    matches!(path, "/ping" | "/sonarr/ping" | "/radarr/ping")
}

pub(super) fn is_signalr_rest(rest: &str) -> bool {
    let rest = rest.strip_suffix('/').unwrap_or(rest);
    rest.eq_ignore_ascii_case("/signalr/messages")
        || rest.eq_ignore_ascii_case("/signalr/messages/negotiate")
}

pub(super) fn signalr_application(path: &str) -> Option<&'static str> {
    for app in ["sonarr", "radarr"] {
        if let Some(rest) = path.strip_prefix('/').and_then(|p| p.strip_prefix(app))
            && is_signalr_rest(rest)
        {
            return Some(app);
        }
    }
    None
}

pub(super) fn is_signalr(path: &str) -> bool {
    signalr_application(path).is_some()
}

fn application_for(path: &str) -> Option<KeyApplication> {
    if let Some(rest) = path.strip_prefix("/api/v1/") {
        return (rest != "auth" && !rest.starts_with("auth/")).then_some(KeyApplication::Native);
    }
    for (app, domain) in [
        (KeyApplication::Sonarr, crate::api::MediaDomain::Tv),
        (KeyApplication::Radarr, crate::api::MediaDomain::Movies),
    ] {
        if let Some(rest) = path
            .strip_prefix('/')
            .and_then(|p| p.strip_prefix(app.name()))
            && (matches!(rest, "/api" | "/api/v3")
                || rest.starts_with("/api/v3/")
                || matches!(
                    rest.trim_end_matches('/'),
                    "/initialize.json" | "/docs/v3/openapi.json"
                )
                || rest.starts_with("/MediaCoverProxy/")
                || rest.starts_with("/MediaCover/")
                || rest.starts_with("/backup/")
                || rest.starts_with("/logfile/")
                || rest.starts_with("/updatelogfile/")
                || is_signalr_rest(rest)
                || crate::v3::calendar_paths(domain).contains(&rest))
        {
            return Some(app);
        }
    }
    None
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum KeySource {
    Database { require_admin: bool },
    Environment,
}

#[derive(Clone, Copy)]
pub(crate) struct KeyRevision {
    pub(crate) revision: i64,
    pub(crate) source: KeySource,
}

pub(super) async fn authorize(
    db: &Database,
    env_keys: &EnvKeys,
    path: &str,
    headers: &HeaderMap,
    require_admin: bool,
) -> Result<Option<KeyRevision>, Response> {
    let Some(application) = application_for(path) else {
        return Ok(None);
    };
    let authorization = !matches!(application, KeyApplication::Native) && !key_present(headers);
    let mut keys = headers
        .get_all(if authorization {
            "authorization"
        } else {
            KEY_HEADER
        })
        .iter();
    let Some(key) = keys.next().and_then(|v| v.to_str().ok()) else {
        return Ok(None);
    };
    let key = match key.split_once(' ') {
        Some((scheme, value)) if authorization && scheme.eq_ignore_ascii_case("bearer") => value,
        _ => key,
    };
    if keys.next().is_some()
        || key.len() != 2 * KEY_BYTES
        || !key.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return Ok(None);
    }
    let supplied = application.digest(key);
    if let Some(expected) = env_keys.digest(application) {
        return Ok(
            bool::from(expected.as_bytes().ct_eq(supplied.as_bytes())).then_some(KeyRevision {
                revision: 0,
                source: KeySource::Environment,
            }),
        );
    }
    let sql = if require_admin {
        "SELECT key_digest,revision FROM application_credentials
         WHERE application=? AND key_digest IS NOT NULL
         AND EXISTS(SELECT 1 FROM administrator WHERE singleton=1 AND password_hash IS NOT NULL)"
    } else {
        "SELECT key_digest,revision FROM application_credentials
         WHERE application=? AND key_digest IS NOT NULL"
    };
    let stored = tokio::time::timeout(DB_TIMEOUT, async {
        let c = db.connect().await?;
        let mut rows = c.query(sql, [application.name()]).await?;
        rows.next()
            .await?
            .map(|r| Ok::<_, libsql::Error>((r.get::<String>(0)?, r.get::<i64>(1)?)))
            .transpose()
    })
    .await
    .map_err(|_| unavailable())?
    .map_err(|_| unavailable())?;
    Ok(stored.and_then(|(expected, revision)| {
        bool::from(expected.as_bytes().ct_eq(supplied.as_bytes())).then_some(KeyRevision {
            revision,
            source: KeySource::Database { require_admin },
        })
    }))
}

#[cfg(test)]
mod key_health_tests {
    use super::*;
    #[test]
    fn deployment_key_health_reports_reuse_without_retaining_raw_values() {
        let a = uuid::Uuid::new_v4().simple().to_string();
        let b = uuid::Uuid::new_v4().simple().to_string();
        let reused = EnvKeys::from_values(Some(&a), Some(&a)).unwrap();
        assert!(reused.unsafe_pattern);
        assert!(!format!("{reused:?}").contains(&a));
        assert!(
            !EnvKeys::from_values(Some(&a), Some(&b))
                .unwrap()
                .unsafe_pattern
        );
        assert!(
            EnvKeys::from_values(Some(&"a".repeat(ISSUED_KEY_CHARS)), None)
                .unwrap()
                .unsafe_pattern
        );
        assert!(EnvKeys::from_values(Some("invalid"), None).is_err());
    }
}
