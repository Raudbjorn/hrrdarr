//! Installed local administrator. A session ends on process restart unless it was started with
//! "keep me signed in". A restore ends every session.
use super::{EffectiveRequestContext, credentials, host_error};
use crate::db::{Database, sha256_hex};
use argon2::{Argon2, PasswordHash, PasswordHasher, PasswordVerifier, password_hash::SaltString};
use axum::{
    Extension, Json, Router,
    extract::{DefaultBodyLimit, OriginalUri, Query, Request, State},
    http::{
        HeaderMap, StatusCode,
        header::{AUTHORIZATION, COOKIE, ORIGIN, SET_COOKIE, WWW_AUTHENTICATE},
    },
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use libsql::params;
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, VecDeque},
    io::{self, Read, Write},
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};
use subtle::ConstantTimeEq;
use tokio::sync::{Mutex, RwLock, Semaphore};
use ts_rs::TS;
use uuid::Uuid;

mod oidc;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AuthMethod {
    #[default]
    Default,
    Forms,
    Basic,
    Oidc,
    External,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AuthRequired {
    #[default]
    Enabled,
    DisabledForLocalAddresses,
}

pub(crate) fn is_local_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_loopback() || v4.is_private() || v4.is_link_local(),
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => v4.is_loopback() || v4.is_private() || v4.is_link_local(),
            None => v6.is_loopback() || v6.is_unique_local() || v6.is_unicast_link_local(),
        },
    }
}

#[derive(Clone, Default)]
pub(crate) struct SignIn {
    pub(super) method: AuthMethod,
    pub(super) required: AuthRequired,
    pub(super) basic: bool,
    pub(super) oidc: Option<oidc::Config>,
    pub(super) api_keys: credentials::EnvKeys,
    /// Explicit opt-in allowing scoped V3 API keys to call privileged admin endpoints
    /// (backups, host backup config, process control, and admin commands) without a browser session.
    pub(super) v3_api_key_admin: bool,
    /// Idle and maximum session age in seconds, when a test shortens them.
    pub(super) session_limits: Option<(i64, i64)>,
    /// The URL base the instance is mounted under, empty at the root.
    url_base: String,
}

impl std::fmt::Debug for SignIn {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SignIn")
            .field("method", &self.method)
            .field("required", &self.required)
            .field("basic", &self.basic)
            .field("oidc", &self.oidc.is_some())
            .field("api_keys", &self.api_keys)
            .field("v3_api_key_admin", &self.v3_api_key_admin)
            .field("session_limits", &self.session_limits)
            .finish()
    }
}

impl SignIn {
    pub(super) fn set_url_base(&mut self, base: &str) {
        self.url_base = base.into();
        if let Some(oidc) = &mut self.oidc {
            oidc.url_base = base.into();
        }
    }
    pub(crate) async fn discovery_failed(&self) -> bool {
        let Some(config) = self.oidc.clone() else {
            return false;
        };
        let provider = oidc::Provider::new(config);
        !provider.healthy().await
    }

    pub(super) fn validate(&self) -> Result<(), &'static str> {
        if self.method == AuthMethod::Basic && !self.basic {
            return Err("invalid_auth_configuration");
        }
        if self.method == AuthMethod::Oidc && self.oidc.is_none() {
            return Err("invalid_oidc_configuration");
        }
        if self.method == AuthMethod::External && (self.basic || self.oidc.is_some()) {
            return Err("invalid_auth_configuration");
        }
        Ok(())
    }

    pub(super) fn from_env() -> Result<Self, &'static str> {
        let method = match super::environment_value("HRRDARR_AUTH_METHOD")?.as_deref() {
            None => AuthMethod::Default,
            Some("forms") => AuthMethod::Forms,
            Some("basic") => AuthMethod::Basic,
            Some("oidc") => AuthMethod::Oidc,
            Some("external") => AuthMethod::External,
            Some(_) => return Err("invalid_auth_configuration"),
        };
        let required = match super::environment_value("HRRDARR_AUTH_REQUIRED")?.as_deref() {
            None | Some("enabled") => AuthRequired::Enabled,
            Some(
                "disabled_for_local_addresses"
                | "disabled-for-local-addresses"
                | "disabledForLocalAddresses",
            ) => AuthRequired::DisabledForLocalAddresses,
            Some(_) => return Err("invalid_auth_configuration"),
        };
        let mut basic = match super::environment_value("HRRDARR_BASIC_LOGIN")?.as_deref() {
            None | Some("false") => false,
            Some("true") => true,
            _ => return Err("invalid_basic_login_configuration"),
        };
        let oidc = oidc::Config::from_env()?;
        let api_keys = credentials::EnvKeys::from_env()?;
        let v3_api_key_admin =
            match super::environment_value("HRRDARR_V3_API_KEY_ADMIN")?.as_deref() {
                None | Some("false") => false,
                Some("true") => true,
                _ => return Err("invalid_v3_api_key_admin_configuration"),
            };
        if method == AuthMethod::Basic {
            basic = true;
        }
        let sign_in = Self {
            method,
            required,
            basic,
            oidc,
            api_keys,
            v3_api_key_admin,
            session_limits: None,
            url_base: String::new(),
        };
        Ok(sign_in)
    }

    pub(super) fn apply_preferences(
        &mut self,
        method_str: &str,
        required_str: &str,
        oidc_issuer: &str,
        oidc_origin: &str,
        oidc_client_id: &str,
        oidc_subject: &str,
        url_base: &str,
    ) -> Result<(), &'static str> {
        let method = match method_str {
            "" => self.method,
            "forms" => AuthMethod::Forms,
            "basic" => AuthMethod::Basic,
            "oidc" => AuthMethod::Oidc,
            "external" => AuthMethod::External,
            _ => return Err("invalid_auth_configuration"),
        };
        let required = match required_str {
            "" => self.required,
            "enabled" => AuthRequired::Enabled,
            "disabled_for_local_addresses" => AuthRequired::DisabledForLocalAddresses,
            _ => return Err("invalid_auth_configuration"),
        };
        let basic = self.basic || method == AuthMethod::Basic;
        let has_resolved_oidc = !oidc_issuer.is_empty()
            || !oidc_origin.is_empty()
            || !oidc_client_id.is_empty()
            || !oidc_subject.is_empty();
        // Preserve test-injected OIDC configs when no stored/env OIDC fields are set;
        // otherwise validate any resolved fields together with HRRDARR_OIDC_CLIENT_SECRET
        // so an orphaned env secret fails closed at startup.
        let oidc = if has_resolved_oidc {
            oidc::Config::from_resolved(oidc_issuer, oidc_origin, oidc_client_id, oidc_subject)?
        } else if self.oidc.is_some() {
            self.oidc.clone()
        } else {
            oidc::Config::from_resolved("", "", "", "")?
        };
        let mut next = Self {
            method,
            required,
            basic,
            oidc,
            api_keys: self.api_keys.clone(),
            v3_api_key_admin: self.v3_api_key_admin,
            session_limits: self.session_limits,
            url_base: String::new(),
        };
        next.set_url_base(url_base);
        next.validate()?;
        *self = next;
        Ok(())
    }

    #[doc(hidden)]
    pub(super) fn set_oidc_for_test(
        &mut self,
        issuer: &str,
        origin: &str,
        client_id: &str,
        secret: &str,
        subject: &str,
        ca_cert_der: Vec<u8>,
    ) -> Result<(), &'static str> {
        let mut cfg =
            oidc::Config::for_test(issuer, origin, client_id, secret, subject, ca_cert_der)?;
        cfg.url_base.clone_from(&self.url_base);
        self.oidc = Some(cfg);
        Ok(())
    }
}

/// How long a session lasts without a request, and at most from sign-in, in seconds.
#[derive(Clone, Copy)]
struct Limits {
    idle: i64,
    max: i64,
}
const HOUR: i64 = 3600;
const DAY: i64 = 24 * HOUR;
const SESSION: Limits = Limits {
    idle: 8 * HOUR,
    max: 7 * DAY,
};
pub(crate) const KEPT_SESSION_IDLE_SECONDS: i64 = 30 * DAY;
pub(crate) const KEPT_SESSION_MAX_SECONDS: i64 = 180 * DAY;
/// With "keep me signed in".
const KEPT_SESSION: Limits = Limits {
    idle: KEPT_SESSION_IDLE_SECONDS,
    max: KEPT_SESSION_MAX_SECONDS,
};
/// The stored use of a kept session may lag this many seconds behind the real one.
const SAVE_USE_EVERY: i64 = HOUR;
const MAX_SESSIONS: usize = 32;
/// Bounded single-use SignalR WebSocket tickets bound to an authenticated admin session.
const MAX_SIGNALR_TICKETS: usize = 64;
const SIGNALR_TICKET_TTL: Duration = Duration::from_secs(60);
/// Sign-in attempts (setup, password, Basic, external) each client may start per window.
const ATTEMPTS_PER_CLIENT: usize = 12;
const ATTEMPT_WINDOW: Duration = Duration::from_secs(60);
/// Clients remembered at once; past this, the one whose last attempt is oldest is forgotten.
const MAX_ATTEMPT_CLIENTS: usize = 1024;
/// Concurrent password hashes, the global bound on sign-in work.
const MAX_HASHES: usize = 2;
const USERNAME_LIMIT: usize = 64;
const PASSWORD_LIMIT: usize = 256;
const COOKIE_NAME: &str = "hrrdarr_session";

/// Where the session cookie lives. Under a URL base it is limited to that path and named after
/// it, so instances sharing a host under different bases (or one at the root) never overwrite
/// or shadow each other's sessions.
struct SessionCookie {
    name: String,
    path: String,
}
impl SessionCookie {
    fn new(url_base: &str) -> Self {
        if url_base.is_empty() {
            return Self {
                name: COOKIE_NAME.into(),
                path: "/".into(),
            };
        }
        let scope = &sha256_hex(format!("hrrdarr:session-cookie:v1:{url_base}").as_bytes())[..16];
        Self {
            name: format!("{COOKIE_NAME}_{scope}"),
            path: url_base.into(),
        }
    }
    fn header(&self, ctx: &EffectiveRequestContext, value: &str, seconds: u64) -> String {
        let secure = if ctx.scheme == "https" {
            "; Secure"
        } else {
            ""
        };
        let Self { name, path } = self;
        format!("{name}={value}; Path={path}; Max-Age={seconds}; HttpOnly; SameSite=Strict{secure}")
    }
}

#[derive(Serialize, TS)]
pub struct AuthStatus {
    basic: bool,
    oidc: bool,
    configured: bool,
    authenticated: bool,
    session: bool,
    username: Option<String>,
    csrf_token: Option<String>,
}
#[derive(Serialize, TS)]
pub struct OidcStart {
    authorization_url: String,
    csrf_token: String,
}

#[derive(Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct AuthSetup {
    setup_token: String,
    username: String,
    password: String,
}
#[derive(Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct AuthLogin {
    username: String,
    password: String,
    /// Stay signed in across restarts and for longer.
    #[serde(default)]
    #[ts(as = "Option<bool>", optional)]
    keep: bool,
}
/// The same choice for the sign-in methods without a JSON body.
#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Keep {
    #[serde(default)]
    keep: bool,
}

/// The signed-in administrator's new username, new password, or both.
#[derive(Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct AccountChange {
    current_password: String,
    /// Left out to keep the current username, which another tab may have changed.
    #[serde(default)]
    #[ts(optional)]
    username: Option<String>,
    /// Left out to keep the current password.
    #[serde(default)]
    #[ts(optional)]
    new_password: Option<String>,
}

/// Only digests of the token and its proof are kept, in memory as in the database.
struct Session {
    token: String,
    proof: String,
    name: String,
    kept: bool,
    external: bool,
    oidc_sid_digest: Option<String>,
    created: i64,
    used: i64,
    saved: i64,
}
/// A sign-in that was accepted.
struct Grant {
    name: String,
    proof: String,
    keep: bool,
    external: bool,
    sid: Option<String>,
    oidc_generation: Option<u64>,
}
impl Grant {
    fn local(name: String, keep: bool) -> Self {
        Self {
            name,
            proof: token(),
            keep,
            external: false,
            sid: None,
            oidc_generation: None,
        }
    }
}
struct SignalrTicket {
    id: Uuid,
    application: &'static str,
    token_digest: String,
    issued_at: Instant,
}
struct Service {
    method: AuthMethod,
    required: AuthRequired,
    basic: bool,
    oidc: Option<oidc::Provider>,
    api_keys: credentials::EnvKeys,
    v3_api_key_admin: bool,
    bypass_proof: String,
    db: Arc<Database>,
    sessions: Mutex<VecDeque<Session>>,
    signalr_tickets: Mutex<VecDeque<SignalrTicket>>,
    oidc_logout_generation: AtomicU64,
    credentials: RwLock<u64>,
    attempts: Mutex<HashMap<IpAddr, VecDeque<Instant>>>,
    hashing: Arc<Semaphore>,
    session_limits: Option<(i64, i64)>,
    cookie: SessionCookie,
}
#[derive(Clone)]
pub struct Auth(Arc<Service>);

/// How the SignalR hub request was authenticated. Live connections recheck this on every tick.
#[derive(Clone)]
pub(crate) enum HubAuth {
    ApiKey(credentials::KeyRevision),
    AdminSession { auth: Auth, token_digest: String },
}

pub(crate) const TOKEN_CHARS: usize = 2 * uuid::fmt::Simple::LENGTH;
fn token() -> String {
    format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple())
}
fn setup_path(db: &Database) -> Result<PathBuf, crate::db::Error> {
    Ok(db
        .backup_path()
        .ok_or("local data required for setup")?
        .with_added_extension("setup"))
}
// An older database restore must not silently return an installed host to API-only access.
async fn identity_required(db: &Database, required: bool) -> Result<bool, crate::db::Error> {
    let Some(db_path) = db.backup_path() else {
        return Ok(required);
    };
    let marker = db_path.with_added_extension("identity-required");
    match tokio::fs::symlink_metadata(&marker).await {
        Ok(meta) if meta.is_file() && meta.len() == 0 => return Ok(true),
        Ok(_) => return Err("invalid identity marker".into()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    if required {
        tokio::fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(marker)
            .await?
            .sync_all()
            .await?;
    }
    Ok(required)
}

fn setup_digest(path: &Path) -> io::Result<Option<String>> {
    let flags = rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK;
    let file = match std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(flags.bits() as i32)
        .open(path)
    {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let meta = file.metadata()?;
    if !meta.is_file()
        || meta.uid() != rustix::process::geteuid().as_raw()
        || meta.nlink() != 1
        || meta.mode() & 0o777 != 0o600
    {
        return Err(io::Error::other("expected a private setup file"));
    }
    let mut bytes = Vec::new();
    file.take(66).read_to_end(&mut bytes)?;
    if bytes.len() != 65 || bytes[64] != b'\n' || !bytes[..64].iter().all(u8::is_ascii_hexdigit) {
        return Err(io::Error::other("invalid setup file"));
    }
    Ok(Some(sha256_hex(&bytes[..64])))
}

async fn prepare_setup(
    db: &Database,
    c: &libsql::Connection,
    pending: Option<String>,
) -> Result<(), crate::db::Error> {
    let path = setup_path(db)?;
    let check_path = path.clone();
    if let Some(digest) = tokio::task::spawn_blocking(move || setup_digest(&check_path)).await?? {
        if pending.as_ref() != Some(&digest) {
            return Err("setup file does not match the pending administrator".into());
        }
        return Ok(());
    }
    // Reserve the digest first. A missing file after interruption can be reissued on restart.
    let secret = token();
    let digest = sha256_hex(secret.as_bytes());
    let changed = match pending {
        Some(previous) => {
            c.execute(
                "UPDATE administrator SET setup_digest=? WHERE singleton=1 AND setup_digest=?",
                params![digest, previous],
            )
            .await?
        }
        None => {
            c.execute(
                "INSERT INTO administrator(singleton,setup_digest) VALUES(1,?)",
                [digest],
            )
            .await?
        }
    };
    if changed != 1 {
        return Err("administrator changed during setup".into());
    }
    write_token(path, secret).await
}

async fn write_token(path: PathBuf, secret: String) -> Result<(), crate::db::Error> {
    tokio::task::spawn_blocking(move || -> io::Result<()> {
        let mut file = std::fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(path)?;
        writeln!(file, "{secret}")?;
        file.sync_all()
    })
    .await??;
    Ok(())
}

async fn retire_token(path: PathBuf, expected: String) -> Result<(), Response> {
    tokio::task::spawn_blocking(move || {
        if setup_digest(&path).map_err(|_| forbidden())? != Some(expected) {
            return Err(forbidden());
        }
        let parent = path.parent().ok_or_else(unavailable)?;
        let dir = if parent.as_os_str().is_empty() {
            Path::new(".")
        } else {
            parent
        };
        let dir = std::fs::File::open(dir).map_err(|_| unavailable())?;
        std::fs::remove_file(path).map_err(|_| unavailable())?;
        dir.sync_all().map_err(|_| unavailable())
    })
    .await
    .map_err(|_| unavailable())?
}

const RESET_SECONDS: i64 = 15 * 60;

/// Only the offline operator command can issue a local reset. The database lock
/// prevents a running server from accepting a partially published request.
pub async fn issue_reset(path: &Path) -> Result<(), crate::db::Error> {
    issue_reset_for(path, None).await
}

/// Use the installed worker binding. Recovery must never bootstrap an empty identity.
pub async fn issue_managed_reset(
    identity: &Path,
    url: String,
    token: String,
) -> Result<(), crate::db::Error> {
    tokio::time::timeout(
        std::time::Duration::from_secs(60),
        issue_reset_for(identity, Some((url, token))),
    )
    .await?
}

async fn issue_reset_for(
    path: &Path,
    managed: Option<(String, String)>,
) -> Result<(), crate::db::Error> {
    let meta = tokio::fs::symlink_metadata(path).await?;
    if !meta.is_file()
        || meta.uid() != rustix::process::geteuid().as_raw()
        || meta.nlink() != 1
        || (managed.is_some() && meta.len() == 0)
    {
        return Err("expected an existing locally owned database or worker identity".into());
    }
    let db_path = path.to_path_buf();
    let _restore =
        tokio::task::spawn_blocking(move || crate::backup::lock_for_reset(&db_path)).await??;
    // Recovery never bootstraps or migrates a remote. Check the binding in the reset transaction.
    let (db, owner) = match managed {
        Some((url, token)) => {
            let (db, id) = Database::remote_for_reset(url, token, path.to_owned()).await?;
            (db, Some(id))
        }
        None => (Database::open_local(path).await?, None),
    };
    let c = db.connect().await?;
    let target = path.with_added_extension("reset");
    let secret = token();
    let digest = sha256_hex(secret.as_bytes());
    let tx = c
        .transaction_with_behavior(libsql::TransactionBehavior::Immediate)
        .await?;
    if let Some(id) = owner {
        crate::db::require_remote_owner(&tx, &id).await?;
    }
    let updated=tx.execute(
        "INSERT INTO administrator_reset(singleton,digest,expires_at)
         SELECT singleton,?,unixepoch()+? FROM administrator WHERE singleton=1 AND password_hash IS NOT NULL
         ON CONFLICT(singleton) DO UPDATE SET digest=excluded.digest,expires_at=excluded.expires_at",
        params![digest,RESET_SECONDS]
    ).await?;
    if updated != 1 {
        return Err("no local administrator".into());
    }
    write_token(target, secret).await?;
    tx.commit().await?;
    Ok(())
}

async fn recover_account(
    c: &libsql::Connection,
    expected: &str,
    username: &str,
    hash: &str,
) -> Result<bool, libsql::Error> {
    let tx = c
        .transaction_with_behavior(libsql::TransactionBehavior::Immediate)
        .await?;
    let consumed=tx.execute("DELETE FROM administrator_reset WHERE singleton=1 AND digest=? AND expires_at>unixepoch()",[expected]).await?;
    if consumed!=1 || tx.execute(
        "UPDATE administrator SET username=?,password_hash=? WHERE singleton=1 AND password_hash IS NOT NULL",
        params![username,hash]).await?!=1 {
        tx.rollback().await?;
        return Ok(false)
    }
    tx.execute("DELETE FROM administrator_sessions", ()).await?;
    tx.execute("UPDATE application_credentials SET revision=revision+1,key_digest=NULL WHERE key_digest IS NOT NULL",()).await?;
    tx.commit().await?;
    Ok(true)
}

/// The account and the end of every other kept session commit together.
async fn replace_account(
    c: &libsql::Connection,
    username: Option<&str>,
    hash: &str,
    current: &str,
    session: &str,
) -> Result<bool, libsql::Error> {
    let tx = c
        .transaction_with_behavior(libsql::TransactionBehavior::Immediate)
        .await?;
    let changed = tx
        .execute(
            "UPDATE administrator SET username=coalesce(?,username),password_hash=? WHERE singleton=1 AND password_hash=?",
            params![username, hash, current],
        )
        .await?;
    if changed != 1 {
        tx.rollback().await?;
        return Ok(false);
    }
    tx.execute(
        "DELETE FROM administrator_sessions WHERE token_digest!=?",
        [session],
    )
    .await?;
    tx.commit().await?;
    Ok(true)
}

fn check_account(username: &str, password: Option<&str>) -> Result<(), Response> {
    if username.trim() != username
        || !(1..=USERNAME_LIMIT).contains(&username.len())
        || username.chars().any(char::is_control)
        || password.is_some_and(|p| !(12..=PASSWORD_LIMIT).contains(&p.len()))
    {
        return Err(host_error(
            StatusCode::BAD_REQUEST,
            "invalid_administrator",
            "Enter a username and a password of 12 to 256 bytes",
        ));
    }
    Ok(())
}
fn hash_password(password: &str) -> Option<String> {
    let salt = SaltString::encode_b64(Uuid::new_v4().as_bytes()).ok()?;
    let hash = Argon2::default().hash_password(password.as_bytes(), &salt);
    Some(hash.ok()?.to_string())
}
fn password_matches(hash: &str, password: &str) -> bool {
    PasswordHash::new(hash).is_ok_and(|parsed| {
        Argon2::default()
            .verify_password(password.as_bytes(), &parsed)
            .is_ok()
    })
}

/// Not a 401: the session is fine, and the browser would take one as its end.
fn wrong_password() -> Response {
    host_error(
        StatusCode::FORBIDDEN,
        "wrong_password",
        "The current password is not correct",
    )
}
fn denied() -> Response {
    host_error(
        StatusCode::UNAUTHORIZED,
        "authentication_required",
        "Sign in to continue",
    )
}
fn forbidden() -> Response {
    host_error(StatusCode::FORBIDDEN, "request_refused", "Request refused")
}
fn unavailable() -> Response {
    host_error(
        StatusCode::SERVICE_UNAVAILABLE,
        "identity_unavailable",
        "Identity service unavailable",
    )
}
fn limited() -> Response {
    host_error(
        StatusCode::TOO_MANY_REQUESTS,
        "login_limited",
        "Try again later",
    )
}

impl Auth {
    pub async fn initialize(
        db: Arc<Database>,
        installed: bool,
    ) -> Result<Option<Self>, crate::db::Error> {
        Self::initialize_with(db, installed, SignIn::default()).await
    }

    pub(super) async fn initialize_with(
        db: Arc<Database>,
        installed: bool,
        options: SignIn,
    ) -> Result<Option<Self>, crate::db::Error> {
        options.validate()?;
        let SignIn {
            method,
            required,
            basic,
            oidc,
            api_keys,
            v3_api_key_admin,
            session_limits,
            url_base,
        } = options;
        let c = db.connect().await?;
        let row = c
            .query(
                "SELECT setup_digest FROM administrator WHERE singleton=1",
                (),
            )
            .await?
            .next()
            .await?;
        let explicit = !matches!(method, AuthMethod::Default)
            || required == AuthRequired::DisabledForLocalAddresses
            || basic
            || oidc.is_some();
        if !identity_required(&db, installed || row.is_some() || explicit).await? {
            return Ok(None);
        }
        if method != AuthMethod::External {
            match row {
                None => prepare_setup(&db, &c, None).await?,
                Some(row) => {
                    if let Some(pending) = row.get::<Option<String>>(0)? {
                        prepare_setup(&db, &c, Some(pending)).await?;
                    }
                }
            }
        }
        let oidc = oidc.map(oidc::Provider::new);
        let identity = oidc.as_ref().map(oidc::Provider::identity);
        let sessions = if method == AuthMethod::External {
            VecDeque::new()
        } else {
            kept_sessions(&c, identity).await?
        };
        Ok(Some(Self(Arc::new(Service {
            method,
            required,
            basic,
            oidc,
            api_keys,
            v3_api_key_admin,
            bypass_proof: token(),
            db,
            sessions: Mutex::new(sessions),
            signalr_tickets: Mutex::default(),
            oidc_logout_generation: AtomicU64::new(0),
            credentials: RwLock::default(),
            attempts: Mutex::default(),
            hashing: Arc::new(Semaphore::new(MAX_HASHES)),
            session_limits,
            cookie: SessionCookie::new(&url_base),
        }))))
    }
    pub(super) fn host_authentication(&self) -> super::HostAuthentication {
        if self.0.method == AuthMethod::External {
            super::HostAuthentication::External
        } else {
            super::HostAuthentication::Forms
        }
    }
    pub(super) fn host_auth_method(&self) -> super::HostAuthMethod {
        match self.0.method {
            AuthMethod::Default | AuthMethod::Forms => super::HostAuthMethod::Forms,
            AuthMethod::Basic => super::HostAuthMethod::Basic,
            AuthMethod::Oidc => super::HostAuthMethod::Oidc,
            AuthMethod::External => super::HostAuthMethod::External,
        }
    }
    pub(super) fn host_auth_required(&self) -> super::HostAuthRequired {
        match self.0.required {
            AuthRequired::Enabled => super::HostAuthRequired::Enabled,
            AuthRequired::DisabledForLocalAddresses => {
                super::HostAuthRequired::DisabledForLocalAddresses
            }
        }
    }
    pub(super) fn host_oidc_status(&self) -> super::HostOidcStatus {
        match &self.0.oidc {
            Some(provider) => super::HostOidcStatus {
                configured: true,
                issuer: Some(provider.issuer_str().to_owned()),
                origin: Some(provider.origin_str().to_owned()),
                client_id: Some(provider.client_id_str().to_owned()),
                subject_configured: provider.has_subject(),
                secret_configured: provider.has_secret(),
            },
            None => super::HostOidcStatus {
                configured: false,
                issuer: None,
                origin: None,
                client_id: None,
                subject_configured: false,
                secret_configured: false,
            },
        }
    }
    pub(super) fn is_mandatory(&self) -> bool {
        self.0.method != AuthMethod::External && self.0.required == AuthRequired::Enabled
    }
    pub(super) fn requires_local_admin(&self) -> bool {
        self.0.method != AuthMethod::External
    }
    pub(super) fn oidc_logout_generation(&self) -> u64 {
        self.0.oidc_logout_generation.load(Ordering::Acquire)
    }
    pub(super) fn env_keys(&self) -> &credentials::EnvKeys {
        &self.0.api_keys
    }
    fn is_local_bypass_client(&self, ctx: &EffectiveRequestContext, proxied: Forwarded) -> bool {
        if self.0.required != AuthRequired::DisabledForLocalAddresses {
            return false;
        }
        if (proxied.0 || ctx.trusted_peer) && ctx.forwarded_hops == 0 {
            return false;
        }
        ctx.client_ip.is_some_and(is_local_ip)
    }
    /// Returns the authenticated username when bypass applies: always `"external"` in External
    /// mode, or the enrolled local administrator's username for verified local addresses once
    /// local setup has completed (keeping enrollment reachable on fresh installs).
    async fn bypass_identity(
        &self,
        ctx: &EffectiveRequestContext,
        proxied: Forwarded,
    ) -> Result<Option<String>, Response> {
        if self.0.method == AuthMethod::External {
            return Ok(Some("external".into()));
        }
        if !self.is_local_bypass_client(ctx, proxied) {
            return Ok(None);
        }
        let c = self.0.db.connect().await.map_err(|_| unavailable())?;
        let mut rows = c
            .query(
                "SELECT username FROM administrator WHERE singleton=1 AND password_hash IS NOT NULL",
                (),
            )
            .await
            .map_err(|_| unavailable())?;
        let Some(row) = rows.next().await.map_err(|_| unavailable())? else {
            return Ok(None);
        };
        let name: String = row.get(0).map_err(|_| unavailable())?;
        Ok(Some(name))
    }
    async fn allows_bypass(
        &self,
        ctx: &EffectiveRequestContext,
        proxied: Forwarded,
    ) -> Result<bool, Response> {
        Ok(self.bypass_identity(ctx, proxied).await?.is_some())
    }
    pub(super) fn protect(self, app: Router) -> Router {
        let routes = Router::new()
            .route("/api/v1/auth/status", get(status))
            .route("/api/v1/auth/setup", post(setup))
            .route("/api/v1/auth/reset", post(setup))
            .route("/api/v1/auth/login", post(login))
            .route("/api/v1/auth/basic", post(basic))
            .route("/api/v1/auth/oidc", post(oidc::start))
            .route("/api/v1/auth/oidc/callback", get(oidc::callback))
            .route("/api/v1/auth/logout", post(logout))
            .route("/api/v1/auth/logout-everywhere", post(logout_everywhere))
            .route("/api/v1/auth/account", post(change_account))
            .layer(DefaultBodyLimit::max(4096))
            .with_state(self.clone());
        let backchannel = Router::new()
            .route("/logout/backchannel", post(oidc::backchannel_logout))
            .layer(DefaultBodyLimit::max(16 * 1024))
            .with_state(self.clone());
        use crate::api::MediaDomain;
        let (sonarr, tv) = crate::v3::router_with_inventory(self.0.db.clone(), MediaDomain::Tv);
        let (radarr, movies) =
            crate::v3::router_with_inventory(self.0.db.clone(), MediaDomain::Movies);
        let app = app
            .route("/api/v1/system/restart", post(crate::lifecycle::restart))
            .route("/api/v1/system/shutdown", post(crate::lifecycle::shutdown))
            .route(
                "/api/v1/system/restart/available",
                get(crate::lifecycle::restart_available),
            )
            .nest("/sonarr", sonarr)
            .nest("/radarr", radarr)
            .merge(credentials::router(self.clone()))
            .route_layer(middleware::from_fn_with_state(self.clone(), require))
            .merge(routes)
            .merge(backchannel)
            .layer(middleware::from_fn(no_store))
            .layer(middleware::from_fn(v3_clients));
        crate::root_folders::with_route_inventory(app, tv, movies)
    }
    fn allows_basic(&self, ctx: &EffectiveRequestContext, proxied: Forwarded) -> bool {
        self.0.method != AuthMethod::External
            && self.0.basic
            && (ctx.scheme == "https"
                || (!proxied.0
                    && ctx.forwarded_hops == 0
                    && ctx
                        .transport_peer
                        .is_some_and(|addr| addr.ip().is_loopback())))
    }

    fn allows_oidc(&self, ctx: &EffectiveRequestContext) -> bool {
        self.0.method != AuthMethod::External
            && self.0.oidc.as_ref().is_some_and(|p| p.accepts(ctx))
    }

    fn limits(&self, kept: bool) -> Limits {
        match self.0.session_limits {
            Some((idle, max)) => Limits { idle, max },
            None if kept => KEPT_SESSION,
            None => SESSION,
        }
    }
    fn alive(&self, s: &Session, now: i64) -> bool {
        let Limits { idle, max } = self.limits(s.kept);
        now - s.used < idle && now - s.created < max
    }

    /// The session of this request. A request extends it.
    async fn identify(&self, headers: &HeaderMap) -> Option<AuthStatus> {
        self.identify_with_digest(headers)
            .await
            .map(|(status, _)| status)
    }

    async fn identify_with_digest(&self, headers: &HeaderMap) -> Option<(AuthStatus, String)> {
        if self.0.method == AuthMethod::External {
            return None;
        }
        let supplied = sha256_hex(unique_cookie(headers, &self.0.cookie.name)?.as_bytes());
        // Cookies span ports. Require the browser's separate proof even for status and reads.
        let mut proofs = headers.get_all("x-csrf-token").iter();
        let proof = proofs.next()?.to_str().ok()?;
        if proofs.next().is_some() {
            return None;
        }
        let now = unix_now();
        let mut sessions = self.0.sessions.lock().await;
        sessions.retain(|s| self.alive(s, now));
        let s = sessions
            .iter_mut()
            .find(|s| bool::from(s.token.as_bytes().ct_eq(supplied.as_bytes())))?;
        if !bool::from(
            sha256_hex(proof.as_bytes())
                .as_bytes()
                .ct_eq(s.proof.as_bytes()),
        ) {
            return None;
        }
        s.used = now;
        let save = s.kept && now - s.saved >= SAVE_USE_EVERY;
        if save {
            s.saved = now;
        }
        let username = s.name.clone();
        drop(sessions);
        // Without this the session only ends earlier after a restart.
        if save && !self.save_use(&supplied, now).await {
            eprintln!("event=session_use_not_saved");
        }
        Some((
            AuthStatus {
                basic: self.0.basic,
                oidc: self.0.oidc.is_some(),
                configured: true,
                authenticated: true,
                session: true,
                username: Some(username),
                csrf_token: Some(proof.to_owned()),
            },
            supplied,
        ))
    }

    /// Whether the administrator session identified by `token_digest` is still active.
    pub(crate) async fn session_active(&self, token_digest: &str) -> bool {
        if self.0.method == AuthMethod::External {
            return false;
        }
        let now = unix_now();
        let mut sessions = self.0.sessions.lock().await;
        sessions.retain(|s| self.alive(s, now));
        sessions
            .iter()
            .any(|s| bool::from(s.token.as_bytes().ct_eq(token_digest.as_bytes())))
    }

    /// Bind a single-use SignalR connection token issued by `negotiate` to the admin session.
    pub(crate) async fn register_signalr_ticket(
        &self,
        id: Uuid,
        application: &'static str,
        token_digest: String,
    ) {
        let now = Instant::now();
        let mut tickets = self.0.signalr_tickets.lock().await;
        tickets.retain(|t| now.duration_since(t.issued_at) < SIGNALR_TICKET_TTL);
        while tickets.len() >= MAX_SIGNALR_TICKETS {
            tickets.pop_front();
        }
        tickets.push_back(SignalrTicket {
            id,
            application,
            token_digest,
            issued_at: now,
        });
    }

    /// Authenticate a SignalR WebSocket upgrade using the administrator session cookie plus
    /// either `x-csrf-token` or a single-use `id` ticket negotiated by the same session.
    async fn identify_signalr_ws(
        &self,
        application: &'static str,
        query: Option<&str>,
        headers: &HeaderMap,
    ) -> Option<String> {
        if self.0.method == AuthMethod::External {
            return None;
        }
        if let Some((_, digest)) = self.identify_with_digest(headers).await {
            return Some(digest);
        }
        let supplied = sha256_hex(unique_cookie(headers, &self.0.cookie.name)?.as_bytes());
        let ticket_id = query?
            .split('&')
            .filter_map(|part| url::form_urlencoded::parse(part.as_bytes()).next())
            .find(|(name, _)| name == "id")
            .and_then(|(_, value)| Uuid::parse_str(&value).ok())?;
        if !self.session_active(&supplied).await {
            return None;
        }
        let now = Instant::now();
        let mut tickets = self.0.signalr_tickets.lock().await;
        tickets.retain(|t| now.duration_since(t.issued_at) < SIGNALR_TICKET_TTL);
        let pos = tickets.iter().position(|t| {
            t.id == ticket_id
                && t.application == application
                && bool::from(t.token_digest.as_bytes().ct_eq(supplied.as_bytes()))
        })?;
        tickets.remove(pos);
        Some(supplied)
    }
    async fn save_use(&self, token: &str, now: i64) -> bool {
        let Ok(c) = self.0.db.connect().await else {
            return false;
        };
        c.execute(
            "UPDATE administrator_sessions SET used_at=? WHERE token_digest=?",
            params![now, token],
        )
        .await
        .is_ok()
    }

    async fn issue(
        &self,
        grant: Grant,
        ctx: &EffectiveRequestContext,
    ) -> Result<Response, Response> {
        let secret = token();
        let now = unix_now();
        let external_identity = self
            .0
            .oidc
            .as_ref()
            .filter(|_| grant.external)
            .map(oidc::Provider::identity);
        let sid_digest = external_identity
            .as_deref()
            .zip(grant.sid.as_deref())
            .map(|(identity, sid)| oidc_sid_digest(identity, sid));
        let session = Session {
            token: sha256_hex(secret.as_bytes()),
            proof: sha256_hex(grant.proof.as_bytes()),
            name: grant.name.clone(),
            kept: grant.keep,
            external: grant.external,
            oidc_sid_digest: sid_digest.clone(),
            created: now,
            used: now,
            saved: now,
        };
        // The browser forgets the cookie at the maximum age. The server ends an unused session.
        let max = self.limits(grant.keep).max.unsigned_abs();
        let cookie = self.0.cookie.header(ctx, &secret, max);
        let mut sessions = self.0.sessions.lock().await;
        if let Some(expected) = grant.oidc_generation
            && self.0.oidc_logout_generation.load(Ordering::Acquire) != expected
        {
            return Err(denied());
        }
        let mut dropped = Vec::new();
        while sessions.len() >= MAX_SESSIONS {
            dropped.extend(sessions.pop_front().filter(|s| s.kept).map(|s| s.token));
        }
        if grant.keep || !dropped.is_empty() {
            let c = self.0.db.connect().await.map_err(|_| unavailable())?;
            for token in dropped {
                forget_session(&c, &token).await?;
            }
            if grant.keep {
                c.execute(
                    "INSERT INTO administrator_sessions(token_digest,proof_digest,created_at,used_at,external_identity,oidc_sid_digest) VALUES(?1,?2,?3,?3,?4,?5)",
                    params![session.token.clone(), session.proof.clone(), now, external_identity, sid_digest],
                )
                .await
                .map_err(|_| unavailable())?;
            }
        }
        sessions.push_back(session);
        let response = AuthStatus {
            basic: self.0.basic,
            oidc: self.0.oidc.is_some(),
            configured: true,
            authenticated: true,
            session: true,
            username: Some(grant.name),
            csrf_token: Some(grant.proof),
        };
        Ok(([(SET_COOKIE, cookie)], Json(response)).into_response())
    }

    /// End this request's session, or every session. The stored ones go first: one that stayed
    /// would sign somebody in again after a restart.
    async fn end(&self, headers: &HeaderMap, everywhere: bool) -> Result<(), Response> {
        self.identify(headers).await.ok_or_else(denied)?;
        let supplied = unique_cookie(headers, &self.0.cookie.name).ok_or_else(denied)?;
        let supplied = sha256_hex(supplied.as_bytes());
        let mut sessions = self.0.sessions.lock().await;
        let ends = |s: &Session| everywhere || s.token == supplied;
        if everywhere || sessions.iter().any(|s| s.kept && ends(s)) {
            let c = self.0.db.connect().await.map_err(|_| unavailable())?;
            if everywhere {
                c.execute("DELETE FROM administrator_sessions", ())
                    .await
                    .map_err(|_| unavailable())?;
            } else {
                forget_session(&c, &supplied).await?;
            }
        }
        sessions.retain(|s| !ends(s));
        Ok(())
    }
    pub(super) fn database(&self) -> &Database {
        &self.0.db
    }

    /// Atomically persists the logout token's `jti` digest through its acceptance window and,
    /// when `revoke` is `Some((sub, sid))`, revokes matching OIDC sessions in the same SQLite
    /// transaction before updating in-memory sessions. Returns `Ok(false)` on duplicate `jti`.
    pub(super) async fn apply_oidc_backchannel_logout(
        &self,
        external_identity: &str,
        jti: &str,
        replay_until: i64,
        now: i64,
        revoke: Option<(Option<&str>, Option<&str>)>,
    ) -> Result<bool, Response> {
        let jti_digest = oidc_jti_digest(external_identity, jti);
        let mut sessions = self.0.sessions.lock().await;
        let c = self.0.db.connect().await.map_err(|_| unavailable())?;
        let tx = c
            .transaction_with_behavior(libsql::TransactionBehavior::Immediate)
            .await
            .map_err(|_| unavailable())?;
        let step: Result<Option<Option<(Option<String>, bool)>>, libsql::Error> = async {
            tx.execute("DELETE FROM oidc_logout_jti WHERE expires_at<=?1", [now])
                .await?;
            let claimed = tx
                .execute(
                    "INSERT OR IGNORE INTO oidc_logout_jti(jti_digest,expires_at) VALUES(?1,?2)",
                    params![jti_digest, replay_until],
                )
                .await?;
            if claimed == 0 {
                return Ok(None);
            }
            let retain_predicate = match revoke {
                None => None,
                Some((_, None)) => {
                    tx.execute(
                        "DELETE FROM administrator_sessions WHERE external_identity=?",
                        [external_identity],
                    )
                    .await?;
                    Some((None, false))
                }
                Some((sub, Some(target_sid))) => {
                    let target_digest = oidc_sid_digest(external_identity, target_sid);
                    let match_missing_sid = sub.is_some();
                    tx.execute(
                        "DELETE FROM administrator_sessions
                         WHERE external_identity=?1
                         AND (oidc_sid_digest=?2 OR (?3=1 AND oidc_sid_digest IS NULL))",
                        params![
                            external_identity,
                            target_digest.as_str(),
                            i64::from(match_missing_sid),
                        ],
                    )
                    .await?;
                    Some((Some(target_digest), match_missing_sid))
                }
            };
            Ok(Some(retain_predicate))
        }
        .await;
        let retain_predicate = match step {
            Ok(Some(pred)) => pred,
            Ok(None) => {
                let _ = tx.rollback().await;
                return Ok(false);
            }
            Err(_) => {
                let _ = tx.rollback().await;
                return Err(unavailable());
            }
        };
        if tx.commit().await.is_err() {
            return Err(unavailable());
        }
        if let Some((target_digest, match_missing_sid)) = retain_predicate {
            match target_digest {
                None => sessions.retain(|s| !s.external),
                Some(target_digest) => {
                    sessions.retain(|s| {
                        !(s.external
                            && (s.oidc_sid_digest.as_deref() == Some(target_digest.as_str())
                                || (match_missing_sid && s.oidc_sid_digest.is_none())))
                    });
                }
            }
            self.0
                .oidc_logout_generation
                .fetch_add(1, Ordering::Release);
        }
        Ok(true)
    }

    pub(super) async fn key_write(
        &self,
        ctx: &EffectiveRequestContext,
        proxied: Forwarded,
        headers: &HeaderMap,
    ) -> Result<impl Drop + '_, Response> {
        self.key_write_with_admin(ctx, proxied, headers, false)
            .await
    }

    pub(super) async fn key_write_with_admin(
        &self,
        ctx: &EffectiveRequestContext,
        proxied: Forwarded,
        headers: &HeaderMap,
        api_key_admin: bool,
    ) -> Result<impl Drop + '_, Response> {
        // Recheck after body extraction and exclude account replacement through the write.
        let guard = self.0.credentials.read().await;
        if api_key_admin
            || self.identify(headers).await.is_some()
            || (headers.contains_key(ORIGIN) && self.allows_bypass(ctx, proxied).await?)
        {
            return Ok(guard);
        }
        Err(denied())
    }

    /// Budget sign-in work per client, so one client exhausting its attempts cannot lock the
    /// operator out from elsewhere. The hashing permits bound the total work.
    async fn begin(
        &self,
        ctx: &EffectiveRequestContext,
    ) -> Result<tokio::sync::OwnedSemaphorePermit, Response> {
        let client = attempt_client(ctx);
        let now = Instant::now();
        let mut attempts = self.0.attempts.lock().await;
        attempts.retain(|_, window| {
            window.retain(|when| now.duration_since(*when) < ATTEMPT_WINDOW);
            !window.is_empty()
        });
        if !attempts.contains_key(&client)
            && attempts.len() >= MAX_ATTEMPT_CLIENTS
            && let Some(stalest) = attempts
                .iter()
                .min_by_key(|(_, window)| window.back().copied())
                .map(|(client, _)| *client)
        {
            attempts.remove(&stalest);
        }
        let window = attempts.entry(client).or_default();
        if window.len() >= ATTEMPTS_PER_CLIENT {
            return Err(limited());
        }
        window.push_back(now);
        drop(attempts);
        self.0
            .hashing
            .clone()
            .try_acquire_owned()
            .map_err(|_| limited())
    }
}
async fn forget_session(c: &libsql::Connection, token: &str) -> Result<(), Response> {
    c.execute(
        "DELETE FROM administrator_sessions WHERE token_digest=?",
        [token],
    )
    .await
    .map_err(|_| unavailable())?;
    Ok(())
}
fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

fn oidc_sid_digest(external_identity: &str, sid: &str) -> String {
    sha256_hex(format!("hrrdarr:oidc:sid:v1:{external_identity}:{sid}").as_bytes())
}

fn oidc_jti_digest(external_identity: &str, jti: &str) -> String {
    sha256_hex(format!("hrrdarr:oidc:jti:v1:{external_identity}:{jti}").as_bytes())
}

/// The kept sessions that are still valid, oldest first. Those of an external identity that is
/// no longer configured are ended, because removing it from the environment revokes it.
async fn kept_sessions(
    c: &libsql::Connection,
    identity: Option<String>,
) -> Result<VecDeque<Session>, libsql::Error> {
    let now = unix_now();
    let Limits { idle, max } = KEPT_SESSION;
    c.execute(
        "DELETE FROM administrator_sessions WHERE used_at<=?1 OR created_at<=?2 OR (external_identity IS NOT NULL AND external_identity IS NOT ?3)
         OR NOT EXISTS(SELECT 1 FROM administrator WHERE singleton=1 AND password_hash IS NOT NULL)",
        params![now - idle, now - max, identity],
    )
    .await?;
    let mut rows = c
        .query(
            "SELECT s.token_digest,s.proof_digest,a.username,s.created_at,s.used_at,s.external_identity IS NOT NULL,s.oidc_sid_digest FROM administrator_sessions s JOIN administrator a ON a.singleton=1
             ORDER BY s.created_at DESC,s.rowid DESC LIMIT ?",
            [MAX_SESSIONS as i64],
        )
        .await?;
    let mut sessions = VecDeque::new();
    while let Some(row) = rows.next().await? {
        let used = row.get(4)?;
        sessions.push_front(Session {
            token: row.get(0)?,
            proof: row.get(1)?,
            name: row.get(2)?,
            kept: true,
            external: row.get::<i64>(5)? != 0,
            oidc_sid_digest: row.get(6)?,
            created: row.get(3)?,
            used,
            saved: used,
        });
    }
    Ok(sessions)
}
/// The effective client, after trusted forwarding. IPv6 clients are grouped by their /64, the
/// smallest block a single host is usually given.
fn attempt_client(ctx: &EffectiveRequestContext) -> IpAddr {
    match ctx.client_ip.or(ctx.transport_peer.map(|peer| peer.ip())) {
        Some(IpAddr::V6(v6)) => match v6.to_ipv4_mapped() {
            Some(v4) => IpAddr::V4(v4),
            None => IpAddr::V6(Ipv6Addr::from_bits(v6.to_bits() & !((1u128 << 64) - 1))),
        },
        Some(v4) => v4,
        None => IpAddr::V4(Ipv4Addr::UNSPECIFIED),
    }
}

fn unique_cookie<'a>(headers: &'a HeaderMap, key: &str) -> Option<&'a str> {
    let mut values = headers
        .get_all(COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|kv| kv.trim().split_once('='))
        .filter_map(|(name, v)| (name == key).then_some(v));
    let supplied = values.next()?;
    if values.next().is_some() {
        return None;
    }
    Some(supplied)
}
/// Browser dashboards call the V3 API with a key from their own origin, as they do upstream.
/// Only a key authorizes these paths, and `enforce_authority` drops the session cookie from
/// cross-origin writes, so any origin may read the reply.
async fn v3_clients(OriginalUri(uri): OriginalUri, request: Request, next: Next) -> Response {
    use axum::http::HeaderValue;
    let Some(domain) = credentials::v3_domain(uri.path()) else {
        return next.run(request).await;
    };
    let preflight = request.method() == axum::http::Method::OPTIONS
        && request
            .headers()
            .contains_key("access-control-request-method");
    let mut response = if preflight {
        (
            StatusCode::NO_CONTENT,
            [
                ("access-control-allow-methods", "GET, POST, PUT, DELETE"),
                (
                    "access-control-allow-headers",
                    "x-api-key, authorization, content-type",
                ),
                ("access-control-max-age", "86400"),
            ],
        )
            .into_response()
    } else {
        next.run(request).await
    };
    let headers = response.headers_mut();
    for (name, value) in [
        ("access-control-allow-origin", "*"),
        ("access-control-expose-headers", "x-application-version"),
        ("x-application-version", crate::v3::reported_version(domain)),
    ] {
        headers.insert(name, HeaderValue::from_static(value));
    }
    response
}
async fn no_store(OriginalUri(uri): OriginalUri, request: Request, next: Next) -> Response {
    let sensitive = uri.path().starts_with("/api/")
        || uri.path() == "/logout/backchannel"
        || credentials::requires_client_key(uri.path());
    let mut res = next.run(request).await;
    if sensitive {
        res.headers_mut().insert(
            "cache-control",
            axum::http::HeaderValue::from_static("no-store"),
        );
    }
    res
}
// Preserve unrelated filters byte-for-byte, including repeated parameters. The
// nested router and OriginalUri must both lose the key before any handler runs.
fn client_query(request: &mut Request, uri: &axum::http::Uri) -> Result<(), Response> {
    let Some(query) = uri.query() else {
        return Ok(());
    };
    let mut key = None;
    let mut kept = Vec::new();
    for part in query.split('&') {
        if let Some((name, value)) = url::form_urlencoded::parse(part.as_bytes()).next() {
            if (name.eq_ignore_ascii_case("apikey")
                || (name.eq_ignore_ascii_case("access_token")
                    && credentials::is_signalr(uri.path())))
                && credentials::requires_client_key(uri.path())
            {
                if key.replace(value).is_some() {
                    return Err(denied());
                }
                continue;
            }
            if ["apikey", "api_key", "api-key", "x-api-key"]
                .iter()
                .any(|k| name.eq_ignore_ascii_case(k))
            {
                return Err(forbidden());
            }
        }
        kept.push(part);
    }
    let Some(key) = key else { return Ok(()) };
    let value = axum::http::HeaderValue::from_bytes(key.as_bytes()).map_err(|_| denied())?;
    request.headers_mut().insert("x-api-key", value);
    let suffix = if kept.is_empty() {
        String::new()
    } else {
        format!("?{}", kept.join("&"))
    };
    let strip = |path: &str| {
        format!("{path}{suffix}")
            .parse::<axum::http::Uri>()
            .map_err(|_| forbidden())
    };
    *request.uri_mut() = strip(request.uri().path())?;
    request
        .extensions_mut()
        .insert(OriginalUri(strip(uri.path())?));
    Ok(())
}

fn same_origin_if_present(headers: &HeaderMap, ctx: Option<&EffectiveRequestContext>) -> bool {
    let mut origins = headers.get_all(ORIGIN).iter();
    let Some(origin) = origins.next() else {
        return true;
    };
    if origins.next().is_some() {
        return false;
    }
    let Some(ctx) = ctx else {
        return false;
    };
    let authority = ctx.authority.as_deref().unwrap_or_default();
    origin
        .to_str()
        .is_ok_and(|value| super::same_origin(value, &ctx.scheme, authority))
}

// Issued only after BOTH the scoped application and the operator are checked.
#[derive(Clone, Copy)]
pub(crate) struct ConfirmedBackupOperation;

fn is_privileged_v3_op(path: &str, safe: bool) -> (bool, bool) {
    let path = path.trim_end_matches('/');
    let backup_write = (!safe
        && (path.starts_with("/sonarr/api/v3/system/backup/")
            || path.starts_with("/radarr/api/v3/system/backup/")
            || path == "/sonarr/api/v3/config/host"
            || path.starts_with("/sonarr/api/v3/config/host/")
            || path == "/radarr/api/v3/config/host"
            || path.starts_with("/radarr/api/v3/config/host/")
            || path.starts_with("/api/v1/system/backups/")
            || path == "/api/v1/system/backup-commands"
            || path.starts_with("/api/v1/system/restore")
            || path == "/api/v1/system/backup-settings"))
        || path.starts_with("/sonarr/backup/")
        || path.starts_with("/radarr/backup/")
        || (path.starts_with("/api/v1/system/backups/") && path.ends_with("/download"));
    let process_control = matches!(
        path,
        "/sonarr/api/v3/system/restart"
            | "/sonarr/api/v3/system/shutdown"
            | "/radarr/api/v3/system/restart"
            | "/radarr/api/v3/system/shutdown"
    );
    (backup_write, process_control)
}

#[derive(Clone)]
struct ApiOnlyV3 {
    db: Arc<Database>,
    api_keys: credentials::EnvKeys,
    v3_api_key_admin: bool,
}

/// Mount `/sonarr/*` and `/radarr/*` in headless API-only mode with scoped API-key auth active.
pub(super) fn mount_api_only_v3(
    app: Router,
    db: Arc<Database>,
    api_keys: credentials::EnvKeys,
    v3_api_key_admin: bool,
) -> Router {
    use crate::api::MediaDomain;
    let (sonarr, tv) = crate::v3::router_with_inventory(db.clone(), MediaDomain::Tv);
    let (radarr, movies) = crate::v3::router_with_inventory(db.clone(), MediaDomain::Movies);
    let state = ApiOnlyV3 {
        db,
        api_keys,
        v3_api_key_admin,
    };
    let app = app
        .nest("/sonarr", sonarr)
        .nest("/radarr", radarr)
        .route_layer(middleware::from_fn_with_state(state, require_api_only_v3))
        .layer(middleware::from_fn(no_store))
        .layer(middleware::from_fn(v3_clients));
    crate::root_folders::with_route_inventory(app, tv, movies)
}

async fn require_api_only_v3(
    State(state): State<ApiOnlyV3>,
    OriginalUri(uri): OriginalUri,
    mut request: Request,
    next: Next,
) -> Response {
    let path = uri.path();
    if !credentials::requires_client_key(path) {
        return next.run(request).await;
    }
    if credentials::is_ping(path) && request.method().is_safe() {
        return next.run(request).await;
    }
    if let Err(response) = client_query(&mut request, &uri) {
        return response;
    }
    match credentials::authorize(&state.db, &state.api_keys, path, request.headers(), false).await {
        Ok(Some(revision)) => {
            let safe = request.method().is_safe();
            let (backup_write, process_control) = is_privileged_v3_op(path, safe);
            if (backup_write || process_control) && !state.v3_api_key_admin {
                return forbidden();
            }
            if backup_write {
                request.extensions_mut().insert(ConfirmedBackupOperation);
            }
            if !safe
                && state.v3_api_key_admin
                && let Some(reset) = credentials::OperatorKeyReset::for_api_only(
                    state.db.clone(),
                    state.api_keys.clone(),
                    path,
                )
            {
                request.extensions_mut().insert(reset);
            }
            request.extensions_mut().insert(revision);
            request.extensions_mut().insert(HubAuth::ApiKey(revision));
            request.headers_mut().remove("x-api-key");
            request.headers_mut().remove(AUTHORIZATION);
            next.run(request).await
        }
        Ok(None) => denied(),
        Err(error) => error,
    }
}

async fn require(
    State(auth): State<Auth>,
    OriginalUri(uri): OriginalUri,
    mut request: Request,
    next: Next,
) -> Response {
    // A nested client router sees a stripped path. Authorize using the original
    // application prefix, never the relative path or a caller-selected domain.
    let path = uri.path();
    if credentials::is_ping(path) && request.method().is_safe() {
        return next.run(request).await;
    }
    if let Err(response) = client_query(&mut request, &uri) {
        return response;
    }
    let ctx = request
        .extensions()
        .get::<EffectiveRequestContext>()
        .cloned()
        .unwrap_or_else(|| EffectiveRequestContext {
            transport_peer: None,
            client_ip: None,
            scheme: "http".into(),
            authority: None,
            forwarded_hops: 0,
            trusted_peer: false,
        });
    let proxied = request
        .extensions()
        .get::<Forwarded>()
        .copied()
        .unwrap_or(Forwarded(false));
    let same_origin_ok = request
        .extensions()
        .get::<super::SameOrigin>()
        .is_some_and(|flag| flag.0);
    // Keep restore authorization current through publication, including the
    // interval before the staging code acquires its filesystem lock.
    let _restore = if !request.method().is_safe() && path.split('/').any(|part| part == "restore") {
        Some(auth.0.credentials.read().await)
    } else {
        None
    };
    let key_supplied = credentials::key_present(request.headers())
        || request.headers().contains_key(AUTHORIZATION);
    if !key_supplied && let Some(signalr_app) = credentials::signalr_application(path) {
        let ctx = request.extensions().get::<EffectiveRequestContext>();
        if !same_origin_if_present(request.headers(), ctx) {
            return forbidden();
        }
        let digest = if !request.method().is_safe() {
            let Some((_, digest)) = auth.identify_with_digest(request.headers()).await else {
                return denied();
            };
            if !request.headers().contains_key(ORIGIN) {
                return forbidden();
            }
            Some(digest)
        } else {
            auth.identify_signalr_ws(signalr_app, request.uri().query(), request.headers())
                .await
        };
        let Some(token_digest) = digest else {
            return denied();
        };
        request.extensions_mut().insert(HubAuth::AdminSession {
            auth: auth.clone(),
            token_digest,
        });
        return next.run(request).await;
    }
    if credentials::requires_client_key(path) || credentials::key_present(request.headers()) {
        match credentials::authorize(
            &auth.0.db,
            &auth.0.api_keys,
            path,
            request.headers(),
            auth.requires_local_admin(),
        )
        .await
        {
            Ok(Some(revision)) => {
                request.extensions_mut().insert(revision);
                request.extensions_mut().insert(HubAuth::ApiKey(revision));
                // Backups and process controls affect both libraries. A backup also holds the
                // administrator's password hash, so neither downloading one nor staging a
                // restore may rest on an application key alone: together they would let a key
                // install its own administrator.
                let safe = request.method().is_safe();
                let (backup_write, process_control) = is_privileged_v3_op(path, safe);
                let operator_confirmed = request.headers().contains_key(ORIGIN)
                    && (auth.identify(request.headers()).await.is_some()
                        || (same_origin_ok
                            && auth.allows_bypass(&ctx, proxied).await.unwrap_or(false)));
                let privileged_allowed = operator_confirmed || auth.0.v3_api_key_admin;
                if (backup_write || process_control) && !privileged_allowed {
                    return forbidden();
                }
                if backup_write {
                    request.extensions_mut().insert(ConfirmedBackupOperation);
                }
                // Resetting a V3 key needs the operator (or explicit v3_api_key_admin opt-in).
                // The command name is in the body, so offer the capability here and let the
                // command handler decide whether to use it.
                if !safe
                    && privileged_allowed
                    && let Some(reset) = credentials::OperatorKeyReset::for_path(
                        &auth,
                        &ctx,
                        proxied,
                        path,
                        auth.0.v3_api_key_admin,
                    )
                {
                    request.extensions_mut().insert(reset);
                }
                request.headers_mut().remove("x-api-key");
                request.headers_mut().remove(AUTHORIZATION);
                return next.run(request).await;
            }
            Ok(None) => return denied(),
            Err(error) => return error,
        }
    }
    if matches!(path, "/" | "/index.html") || path.starts_with("/assets/") {
        return next.run(request).await;
    }
    if auth.identify(request.headers()).await.is_none() {
        match auth.allows_bypass(&ctx, proxied).await {
            Ok(true) => {}
            Ok(false) => return denied(),
            Err(response) => return response,
        }
    }
    if !request.method().is_safe() && !request.headers().contains_key(ORIGIN) {
        return forbidden();
    }
    request
        .extensions_mut()
        .insert(crate::import_lists::cleanup::AuthenticatedOperator);
    next.run(request).await
}
async fn status(
    State(auth): State<Auth>,
    Extension(ctx): Extension<EffectiveRequestContext>,
    Extension(proxied): Extension<Forwarded>,
    headers: HeaderMap,
) -> Result<Json<AuthStatus>, Response> {
    if let Some(mut session) = auth.identify(&headers).await {
        session.basic = auth.allows_basic(&ctx, proxied);
        session.oidc = auth.allows_oidc(&ctx);
        return Ok(Json(session));
    }
    if let Some(username) = auth.bypass_identity(&ctx, proxied).await? {
        return Ok(Json(AuthStatus {
            basic: auth.allows_basic(&ctx, proxied),
            oidc: auth.allows_oidc(&ctx),
            configured: true,
            authenticated: true,
            session: false,
            username: Some(username),
            csrf_token: Some(auth.0.bypass_proof.clone()),
        }));
    }
    let c = auth.0.db.connect().await.map_err(|_| unavailable())?;
    let row = c
        .query(
            "SELECT 1 FROM administrator WHERE singleton=1 AND password_hash IS NOT NULL",
            (),
        )
        .await
        .map_err(|_| unavailable())?
        .next()
        .await
        .map_err(|_| unavailable())?;
    Ok(Json(AuthStatus {
        basic: auth.allows_basic(&ctx, proxied),
        oidc: auth.allows_oidc(&ctx),
        configured: row.is_some(),
        authenticated: false,
        session: false,
        username: None,
        csrf_token: None,
    }))
}
async fn setup(
    OriginalUri(uri): OriginalUri,
    State(auth): State<Auth>,
    Extension(ctx): Extension<EffectiveRequestContext>,
    Extension(proxied): Extension<Forwarded>,
    headers: HeaderMap,
    Json(input): Json<AuthSetup>,
) -> Result<Response, Response> {
    if auth.0.method == AuthMethod::External
        || !headers.contains_key(ORIGIN)
        || proxied.0
        || !ctx
            .transport_peer
            .is_some_and(|addr| addr.ip().is_loopback())
        || ctx.forwarded_hops != 0
    {
        return Err(forbidden());
    }
    check_account(&input.username, Some(&input.password))?;
    let permit = auth.begin(&ctx).await?;
    let c = auth.0.db.connect().await.map_err(|_| unavailable())?;
    let reset = uri.path() == "/api/v1/auth/reset";
    let sql = if reset {
        "SELECT digest FROM administrator_reset WHERE singleton=1 AND expires_at>unixepoch()"
    } else {
        "SELECT setup_digest FROM administrator WHERE singleton=1 AND setup_digest IS NOT NULL"
    };
    let expected = c
        .query(sql, ())
        .await
        .map_err(|_| unavailable())?
        .next()
        .await
        .map_err(|_| unavailable())?
        .ok_or_else(forbidden)?
        .get::<String>(0)
        .map_err(|_| unavailable())?;
    if !bool::from(
        expected
            .as_bytes()
            .ct_eq(sha256_hex(input.setup_token.as_bytes()).as_bytes()),
    ) {
        return Err(forbidden());
    }
    let hash = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        hash_password(&input.password)
    })
    .await
    .map_err(|_| unavailable())?
    .ok_or_else(unavailable)?;
    let db_path = auth
        .0
        .db
        .backup_path()
        .ok_or_else(unavailable)?
        .to_path_buf();
    let path = db_path.with_added_extension(if reset { "reset" } else { "setup" });
    // A slow restore upload must not keep a reset waiting until its token expires.
    let mut generation = if reset {
        auth.0.credentials.try_write().map_err(|_| unavailable())?
    } else {
        auth.0.credentials.write().await
    };
    if reset {
        let _restore = tokio::task::spawn_blocking(move || crate::backup::lock_for_reset(&db_path))
            .await
            .map_err(|_| unavailable())?
            .map_err(|_| unavailable())?;
        // A restore can bring back the pending digest. Retire the file before committing.
        retire_token(path, expected.clone()).await?;
        // There must be no cancellation point between commit and session revocation.
        let mut sessions = auth.0.sessions.lock().await;
        if !recover_account(&c, &expected, &input.username, &hash)
            .await
            .map_err(|_| unavailable())?
        {
            return Err(forbidden());
        }
        *generation += 1;
        sessions.clear();
        drop(sessions);
        if let Some(provider) = &auth.0.oidc {
            provider.clear().await;
        }
    } else {
        if c.execute(
            "UPDATE administrator SET setup_digest=NULL,username=?,password_hash=? WHERE singleton=1 AND setup_digest=?",
            params![input.username.clone(),hash,expected.clone()],
        ).await.map_err(|_|unavailable())?!=1 {
            return Err(forbidden());
        }
        if retire_token(path, expected).await.is_err() {
            eprintln!("event=spent_setup_file_retained");
        }
    }
    auth.issue(Grant::local(input.username, false), &ctx).await
}
#[derive(Clone, Copy)]
pub(super) struct Forwarded(pub bool);

// Basic is exchanged once for a normal session. Browser-cached credentials
// must never authorize a mutation or substitute for an application key.
async fn basic(
    State(auth): State<Auth>,
    Extension(ctx): Extension<EffectiveRequestContext>,
    Extension(proxied): Extension<Forwarded>,
    Query(Keep { keep }): Query<Keep>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    if !headers.contains_key(ORIGIN)
        || credentials::key_present(&headers)
        || !auth.allows_basic(&ctx, proxied)
    {
        return Err(forbidden());
    }
    let mut values = headers.get_all(AUTHORIZATION).iter();
    let Some(value) = values.next() else {
        let mut response = denied();
        response.headers_mut().insert(
            WWW_AUTHENTICATE,
            axum::http::HeaderValue::from_static(r#"Basic realm="hrrdarr", charset="UTF-8""#),
        );
        return Err(response);
    };
    use base64::{Engine, engine::general_purpose::STANDARD};
    let (scheme, payload) = value
        .to_str()
        .ok()
        .and_then(|v| v.split_once(' '))
        .ok_or_else(denied)?;
    if values.next().is_some()
        || !scheme.eq_ignore_ascii_case("Basic")
        || payload.len() > (USERNAME_LIMIT + 1 + PASSWORD_LIMIT).div_ceil(3) * 4
    {
        return Err(denied());
    }
    let decoded = STANDARD.decode(payload).map_err(|_| denied())?;
    let (name, password) = std::str::from_utf8(&decoded)
        .ok()
        .and_then(|v| v.split_once(':'))
        .ok_or_else(denied)?;
    login(
        State(auth),
        Extension(ctx),
        headers,
        Json(AuthLogin {
            username: name.into(),
            password: password.into(),
            keep,
        }),
    )
    .await
}

async fn login(
    State(auth): State<Auth>,
    Extension(ctx): Extension<EffectiveRequestContext>,
    headers: HeaderMap,
    Json(input): Json<AuthLogin>,
) -> Result<Response, Response> {
    if auth.0.method == AuthMethod::External
        || !headers.contains_key(ORIGIN)
        || input.password.len() > PASSWORD_LIMIT
    {
        return Err(forbidden());
    }
    let _read = auth.0.credentials.read().await;
    let permit = auth.begin(&ctx).await?;
    let c = auth.0.db.connect().await.map_err(|_| unavailable())?;
    let row=c.query("SELECT username,password_hash FROM administrator WHERE singleton=1 AND password_hash IS NOT NULL",()).await.map_err(|_|unavailable())?.next().await.map_err(|_|unavailable())?.ok_or_else(denied)?;
    let name: String = row.get(0).map_err(|_| unavailable())?;
    let hash: String = row.get(1).map_err(|_| unavailable())?;
    let valid = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        password_matches(&hash, &input.password)
    })
    .await
    .map_err(|_| unavailable())?;
    if !valid || name != input.username {
        return Err(denied());
    }
    auth.issue(Grant::local(name, input.keep), &ctx).await
}
/// How long a change waits for requests that hold the current credentials, such as a restore upload.
const ACCOUNT_WAIT: Duration = Duration::from_secs(5);

/// Change the username or password of the signed-in administrator. The current password is asked
/// for again, so an unattended tab cannot take the account over. Every other session ends.
async fn change_account(
    State(auth): State<Auth>,
    Extension(ctx): Extension<EffectiveRequestContext>,
    Extension(proxied): Extension<Forwarded>,
    headers: HeaderMap,
    Json(input): Json<AccountChange>,
) -> Result<Json<AuthStatus>, Response> {
    // An application key never stands in for the administrator here.
    if auth.0.method == AuthMethod::External
        || !headers.contains_key(ORIGIN)
        || credentials::key_present(&headers)
    {
        return Err(forbidden());
    }
    let session = auth.identify(&headers).await.ok_or_else(denied)?;
    if input.username.is_none() && input.new_password.is_none() {
        return Err(host_error(
            StatusCode::BAD_REQUEST,
            "invalid_administrator",
            "Enter a new username or a new password",
        ));
    }
    let name = input.username.as_deref().or(session.username.as_deref());
    check_account(name.unwrap_or_default(), input.new_password.as_deref())?;
    if input.current_password.len() > PASSWORD_LIMIT {
        return Err(wrong_password());
    }
    let permit = auth.begin(&ctx).await?;
    let c = auth.0.db.connect().await.map_err(|_| unavailable())?;
    let current: String = c
        .query(
            "SELECT password_hash FROM administrator WHERE singleton=1 AND password_hash IS NOT NULL",
            (),
        )
        .await
        .map_err(|_| unavailable())?
        .next()
        .await
        .map_err(|_| unavailable())?
        .ok_or_else(denied)?
        .get(0)
        .map_err(|_| unavailable())?;
    let AccountChange {
        current_password,
        username,
        new_password,
    } = input;
    let password_changed = new_password.is_some();
    let verified = current.clone();
    let hash = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        if !password_matches(&verified, &current_password) {
            return Err(wrong_password());
        }
        match new_password {
            Some(new) => hash_password(&new).ok_or_else(unavailable),
            None => Ok(verified),
        }
    })
    .await
    .map_err(|_| unavailable())??;
    let _write = tokio::time::timeout(ACCOUNT_WAIT, auth.0.credentials.write())
        .await
        .map_err(|_| {
            host_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "account_busy",
                "Another operation is using the account. Nothing was changed; try again when it ends",
            )
        })?;
    // The account may have been reset, or this session ended, while the password was checked.
    let mut status = auth.identify(&headers).await.ok_or_else(denied)?;
    let supplied = unique_cookie(&headers, &auth.0.cookie.name).ok_or_else(denied)?;
    let supplied = sha256_hex(supplied.as_bytes());
    let mut sessions = auth.0.sessions.lock().await;
    // Sign the others out first: a cancelled request must not leave them on a changed password.
    sessions.retain(|s| bool::from(s.token.as_bytes().ct_eq(supplied.as_bytes())));
    if !replace_account(&c, username.as_deref(), &hash, &current, &supplied)
        .await
        .map_err(|_| unavailable())?
    {
        return Err(unavailable());
    }
    if let Some(username) = username {
        for session in sessions.iter_mut() {
            session.name.clone_from(&username);
        }
        status.username = Some(username);
    }
    drop(sessions);
    eprintln!("event=administrator_changed password_changed={password_changed}");
    status.basic = auth.allows_basic(&ctx, proxied);
    status.oidc = auth.allows_oidc(&ctx);
    Ok(Json(status))
}
async fn logout(
    State(auth): State<Auth>,
    Extension(proxied): Extension<Forwarded>,
    Extension(ctx): Extension<EffectiveRequestContext>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    sign_out(&auth, proxied, &ctx, &headers, false).await
}
async fn logout_everywhere(
    State(auth): State<Auth>,
    Extension(proxied): Extension<Forwarded>,
    Extension(ctx): Extension<EffectiveRequestContext>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    sign_out(&auth, proxied, &ctx, &headers, true).await
}
async fn sign_out(
    auth: &Auth,
    proxied: Forwarded,
    ctx: &EffectiveRequestContext,
    headers: &HeaderMap,
    everywhere: bool,
) -> Result<Response, Response> {
    if auth.0.method == AuthMethod::External || !headers.contains_key(ORIGIN) {
        return Err(forbidden());
    }
    auth.end(headers, everywhere).await?;
    let status = AuthStatus {
        basic: auth.allows_basic(ctx, proxied),
        oidc: auth.allows_oidc(ctx),
        configured: true,
        authenticated: false,
        session: false,
        username: None,
        csrf_token: None,
    };
    let cookie = auth.0.cookie.header(ctx, "", 0);
    Ok(([(SET_COOKIE, cookie)], Json(status)).into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn migration_0288_ends_pre_upgrade_oidc_sessions_and_keeps_local_sessions() {
        let dir = std::env::temp_dir().join(format!("hrrdarr-m0288-{}", Uuid::new_v4()));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("db");
        {
            // Reasoning: seed a real pre-0288 prefix via open_local_before so subsequent
            // migrations (0289_signalr_broadcasters, 0290_download_client_parity, etc.)
            // do not leave later rows in schema_migrations and trigger a history mismatch.
            let db = crate::db::open_local_before(&path, "oidc_session_sid")
                .await
                .unwrap();
            let c = db.connect().unwrap();
            let local_tok = sha256_hex(b"local-tok");
            let local_proof = sha256_hex(b"local-proof");
            let oidc_tok = sha256_hex(b"oidc-tok");
            let oidc_proof = sha256_hex(b"oidc-proof");
            let ext_id = sha256_hex(b"ext-id");
            let now = unix_now();
            c.execute(
                "INSERT INTO administrator_sessions(token_digest,proof_digest,created_at,used_at,external_identity) VALUES(?1,?2,?3,?3,NULL)",
                params![local_tok, local_proof, now],
            )
            .await
            .unwrap();
            c.execute(
                "INSERT INTO administrator_sessions(token_digest,proof_digest,created_at,used_at,external_identity) VALUES(?1,?2,?3,?3,?4)",
                params![oidc_tok, oidc_proof, now, ext_id],
            )
            .await
            .unwrap();
        }
        // Reopening applies migration 0288: OIDC row is deleted, local row survives.
        let db = Database::open_local(&path).await.unwrap();
        let c = db.connect().await.unwrap();
        let mut rows = c
            .query(
                "SELECT token_digest, external_identity FROM administrator_sessions",
                (),
            )
            .await
            .unwrap();
        let kept = rows
            .next()
            .await
            .unwrap()
            .expect("local session must survive");
        assert_eq!(kept.get::<String>(0).unwrap(), sha256_hex(b"local-tok"));
        assert!(kept.get::<Option<String>>(1).unwrap().is_none());
        assert!(rows.next().await.unwrap().is_none());
        let jti_count: i64 = c
            .query("SELECT count(*) FROM oidc_logout_jti", ())
            .await
            .unwrap()
            .next()
            .await
            .unwrap()
            .unwrap()
            .get(0)
            .unwrap();
        assert_eq!(jti_count, 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn auth_builders_validate_and_replace_mechanisms_consistently() {
        let dir = std::env::temp_dir().join(format!("hrrdarr-auth-val-{}", Uuid::new_v4()));
        std::fs::create_dir(&dir).unwrap();
        let db = Arc::new(Database::open_local(dir.join("db")).await.unwrap());

        let switched = super::super::HostConfig::from_values(None, None)
            .unwrap()
            .with_auth_method(AuthMethod::Basic)
            .with_auth_method(AuthMethod::Forms);
        let auth = Auth::initialize_with(db.clone(), true, switched.sign_in)
            .await
            .unwrap()
            .unwrap();
        assert!(!auth.0.basic);
        assert_eq!(auth.0.method, AuthMethod::Forms);

        let missing_oidc = super::super::HostConfig::from_values(None, None)
            .unwrap()
            .with_auth_method(AuthMethod::Oidc);
        assert!(
            Auth::initialize_with(db.clone(), true, missing_oidc.sign_in)
                .await
                .is_err()
        );

        let invalid_external = super::super::HostConfig::from_values(None, None)
            .unwrap()
            .with_auth_method(AuthMethod::External)
            .with_basic_login();
        assert!(
            Auth::initialize_with(db, true, invalid_external.sign_in)
                .await
                .is_err()
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn oidc_logout_jti_persists_without_evicting_unexpired_entries() {
        let dir = std::env::temp_dir().join(format!("hrrdarr-jti-{}", Uuid::new_v4()));
        std::fs::create_dir(&dir).unwrap();
        let db = Arc::new(Database::open_local(dir.join("db")).await.unwrap());
        let auth = Auth::initialize_with(db.clone(), true, SignIn::default())
            .await
            .unwrap()
            .unwrap();
        let ext_id = sha256_hex(b"ext-id");
        let now = unix_now();
        let replay_until = now + 3600;
        for i in 0..300 {
            let claimed = auth
                .apply_oidc_backchannel_logout(
                    &ext_id,
                    &format!("jti-{i}"),
                    replay_until,
                    now,
                    None,
                )
                .await
                .unwrap();
            assert!(claimed, "jti-{i} must claim on first use");
        }
        // Unexpired earliest entry must never be evicted past 256 entries, even after re-init.
        let auth2 = Auth::initialize_with(db, true, SignIn::default())
            .await
            .unwrap()
            .unwrap();
        assert!(
            !auth2
                .apply_oidc_backchannel_logout(&ext_id, "jti-0", replay_until, now + 60, None)
                .await
                .unwrap()
        );
        // Once past its replay window, expired markers are pruned.
        assert!(
            auth2
                .apply_oidc_backchannel_logout(
                    &ext_id,
                    "jti-0",
                    replay_until + 600,
                    replay_until,
                    None
                )
                .await
                .unwrap()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
