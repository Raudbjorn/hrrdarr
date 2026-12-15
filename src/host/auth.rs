//! Installed local administrator. Sessions expire on process restart, including after restore.
use super::{EffectiveRequestContext, host_error};
use crate::db::{Database, sha256_hex};
use argon2::{Argon2, PasswordHash, PasswordHasher, PasswordVerifier, password_hash::SaltString};
use axum::{
    Extension, Json, Router,
    extract::{DefaultBodyLimit, Request, State},
    http::{
        HeaderMap, StatusCode,
        header::{COOKIE, ORIGIN, SET_COOKIE},
    },
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use libsql::params;
use serde::{Deserialize, Serialize};
use std::{
    collections::VecDeque,
    io::Write,
    os::unix::fs::OpenOptionsExt,
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};
use subtle::ConstantTimeEq;
use tokio::sync::{Mutex, Semaphore};
use ts_rs::TS;
use uuid::Uuid;

const SESSION_SECONDS: u64 = 8 * 3600;
const MAX_SESSIONS: usize = 32;
const PASSWORD_LIMIT: usize = 256;
const COOKIE_NAME: &str = "hrrdarr_session";

#[derive(Serialize, TS)]
pub struct AuthStatus {
    configured: bool,
    authenticated: bool,
    username: Option<String>,
    csrf_token: Option<String>,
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
}

struct Session {
    token: String,
    csrf: String,
    name: String,
    expires: Instant,
}
struct Service {
    db: Arc<Database>,
    sessions: Mutex<VecDeque<Session>>,
    attempts: Mutex<VecDeque<Instant>>,
    hashing: Arc<Semaphore>,
}
#[derive(Clone)]
pub struct Auth(Arc<Service>);

fn token() -> String {
    format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple())
}
fn setup_path(db: &Database) -> Result<PathBuf, crate::db::Error> {
    Ok(db
        .local_path()
        .ok_or("local data required for setup")?
        .with_added_extension("setup"))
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
        let c = db.connect().await?;
        let row = c
            .query(
                "SELECT setup_digest FROM administrator WHERE singleton=1",
                (),
            )
            .await?
            .next()
            .await?;
        if row.is_none() {
            if !installed {
                return Ok(None);
            }
            let path = setup_path(&db)?;
            let secret = token();
            let digest = sha256_hex(secret.as_bytes());
            tokio::task::spawn_blocking(move || -> std::io::Result<()> {
                let mut file = std::fs::OpenOptions::new()
                    .create_new(true)
                    .write(true)
                    .mode(0o600)
                    .open(path)?;
                writeln!(file, "{secret}")?;
                file.sync_all()
            })
            .await??;
            c.execute(
                "INSERT INTO administrator(singleton,setup_digest) VALUES(1,?)",
                [digest],
            )
            .await?;
        }
        Ok(Some(Self(Arc::new(Service {
            db,
            sessions: Mutex::default(),
            attempts: Mutex::default(),
            hashing: Arc::new(Semaphore::new(2)),
        }))))
    }
    pub(super) fn protect(self, app: Router) -> Router {
        let routes = Router::new()
            .route("/api/v1/auth/status", get(status))
            .route("/api/v1/auth/setup", post(setup))
            .route("/api/v1/auth/login", post(login))
            .route("/api/v1/auth/logout", post(logout))
            .layer(DefaultBodyLimit::max(4096))
            .with_state(self.clone());
        app.route_layer(middleware::from_fn_with_state(self.clone(), require))
            .merge(routes)
            .layer(middleware::from_fn(no_store))
    }
    async fn identify(&self, headers: &HeaderMap, logout: bool) -> Option<AuthStatus> {
        let mut values = headers
            .get_all(COOKIE)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .flat_map(|v| v.split(';'))
            .filter_map(|kv| kv.trim().split_once('='))
            .filter_map(|(name, v)| (name == COOKIE_NAME).then_some(v));
        let supplied = values.next()?;
        if values.next().is_some() {
            return None;
        }
        let mut sessions = self.0.sessions.lock().await;
        sessions.retain(|s| s.expires > Instant::now());
        let i = sessions
            .iter()
            .position(|s| bool::from(s.token.as_bytes().ct_eq(supplied.as_bytes())))?;
        let s = &sessions[i];
        let result = AuthStatus {
            configured: true,
            authenticated: true,
            username: Some(s.name.clone()),
            csrf_token: Some(s.csrf.clone()),
        };
        if logout {
            sessions.remove(i);
        }
        Some(result)
    }
    async fn issue(&self, name: String, ctx: &EffectiveRequestContext) -> Response {
        let session = Session {
            token: token(),
            csrf: token(),
            name: name.clone(),
            expires: Instant::now() + Duration::from_secs(SESSION_SECONDS),
        };
        let cookie = cookie(ctx, &session.token, SESSION_SECONDS);
        let response = AuthStatus {
            configured: true,
            authenticated: true,
            username: Some(name),
            csrf_token: Some(session.csrf.clone()),
        };
        let mut sessions = self.0.sessions.lock().await;
        while sessions.len() >= MAX_SESSIONS {
            sessions.pop_front();
        }
        sessions.push_back(session);
        ([(SET_COOKIE, cookie)], Json(response)).into_response()
    }
    async fn begin(&self) -> Result<tokio::sync::OwnedSemaphorePermit, Response> {
        let mut attempts = self.0.attempts.lock().await;
        attempts.retain(|when| when.elapsed() < Duration::from_secs(60));
        if attempts.len() >= 12 {
            return Err(limited());
        }
        attempts.push_back(Instant::now());
        self.0
            .hashing
            .clone()
            .try_acquire_owned()
            .map_err(|_| limited())
    }
}
fn cookie(ctx: &EffectiveRequestContext, value: &str, seconds: u64) -> String {
    let secure = if ctx.scheme == "https" {
        "; Secure"
    } else {
        ""
    };
    format!("{COOKIE_NAME}={value}; Path=/; Max-Age={seconds}; HttpOnly; SameSite=Strict{secure}")
}
fn csrf(headers: &HeaderMap, status: &AuthStatus) -> bool {
    let mut values = headers.get_all("x-csrf-token").iter();
    headers.contains_key(ORIGIN)
        && values
            .next()
            .zip(status.csrf_token.as_ref())
            .is_some_and(|(v, expected)| bool::from(v.as_bytes().ct_eq(expected.as_bytes())))
        && values.next().is_none()
}
async fn no_store(request: Request, next: Next) -> Response {
    let sensitive = request.uri().path().starts_with("/api/");
    let mut res = next.run(request).await;
    if sensitive {
        res.headers_mut().insert(
            "cache-control",
            axum::http::HeaderValue::from_static("no-store"),
        );
    }
    res
}
async fn require(State(auth): State<Auth>, request: Request, next: Next) -> Response {
    let path = request.uri().path();
    if matches!(path, "/" | "/index.html") || path.starts_with("/assets/") {
        return next.run(request).await;
    }
    let Some(session) = auth.identify(request.headers(), false).await else {
        return denied();
    };
    if !request.method().is_safe() && !csrf(request.headers(), &session) {
        return forbidden();
    }
    next.run(request).await
}
async fn status(
    State(auth): State<Auth>,
    headers: HeaderMap,
) -> Result<Json<AuthStatus>, Response> {
    if let Some(session) = auth.identify(&headers, false).await {
        return Ok(Json(session));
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
        configured: row.is_some(),
        authenticated: false,
        username: None,
        csrf_token: None,
    }))
}
async fn setup(
    State(auth): State<Auth>,
    Extension(ctx): Extension<EffectiveRequestContext>,
    Extension(proxied): Extension<Forwarded>,
    headers: HeaderMap,
    Json(input): Json<AuthSetup>,
) -> Result<Response, Response> {
    if !headers.contains_key(ORIGIN)
        || proxied.0
        || !ctx
            .transport_peer
            .is_some_and(|addr| addr.ip().is_loopback())
        || ctx.forwarded_hops != 0
    {
        return Err(forbidden());
    }
    if input.username.trim() != input.username
        || !(1..=64).contains(&input.username.len())
        || input.username.chars().any(char::is_control)
        || !(12..=PASSWORD_LIMIT).contains(&input.password.len())
    {
        return Err(host_error(
            StatusCode::BAD_REQUEST,
            "invalid_administrator",
            "Enter a username and a password of 12 to 256 bytes",
        ));
    }
    let permit = auth.begin().await?;
    let c = auth.0.db.connect().await.map_err(|_| unavailable())?;
    let expected = c
        .query(
            "SELECT setup_digest FROM administrator WHERE singleton=1 AND setup_digest IS NOT NULL",
            (),
        )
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
        let salt = SaltString::encode_b64(Uuid::new_v4().as_bytes()).ok()?;
        Some(
            Argon2::default()
                .hash_password(input.password.as_bytes(), &salt)
                .ok()?
                .to_string(),
        )
    })
    .await
    .map_err(|_| unavailable())?
    .ok_or_else(unavailable)?;
    if c.execute("UPDATE administrator SET setup_digest=NULL,username=?,password_hash=? WHERE singleton=1 AND setup_digest=?",params![input.username.clone(),hash,expected]).await.map_err(|_|unavailable())?!=1 { return Err(forbidden()); }
    if let Ok(path) = setup_path(&auth.0.db)
        && tokio::fs::remove_file(path).await.is_err()
    {
        eprintln!("event=spent_setup_file_retained");
    }
    Ok(auth.issue(input.username, &ctx).await)
}
#[derive(Clone, Copy)]
pub(super) struct Forwarded(pub bool);

async fn login(
    State(auth): State<Auth>,
    Extension(ctx): Extension<EffectiveRequestContext>,
    headers: HeaderMap,
    Json(input): Json<AuthLogin>,
) -> Result<Response, Response> {
    if !headers.contains_key(ORIGIN) || input.password.len() > PASSWORD_LIMIT {
        return Err(forbidden());
    }
    let permit = auth.begin().await?;
    let c = auth.0.db.connect().await.map_err(|_| unavailable())?;
    let row=c.query("SELECT username,password_hash FROM administrator WHERE singleton=1 AND password_hash IS NOT NULL",()).await.map_err(|_|unavailable())?.next().await.map_err(|_|unavailable())?.ok_or_else(denied)?;
    let name: String = row.get(0).map_err(|_| unavailable())?;
    let hash: String = row.get(1).map_err(|_| unavailable())?;
    let valid = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        PasswordHash::new(&hash).is_ok_and(|parsed| {
            Argon2::default()
                .verify_password(input.password.as_bytes(), &parsed)
                .is_ok()
        })
    })
    .await
    .map_err(|_| unavailable())?;
    if !valid || name != input.username {
        return Err(denied());
    }
    Ok(auth.issue(name, &ctx).await)
}
async fn logout(
    State(auth): State<Auth>,
    Extension(ctx): Extension<EffectiveRequestContext>,
    headers: HeaderMap,
) -> Response {
    let Some(session) = auth.identify(&headers, false).await else {
        return denied();
    };
    if !csrf(&headers, &session) {
        return forbidden();
    }
    auth.identify(&headers, true).await;
    (
        [(SET_COOKIE, cookie(&ctx, "", 0))],
        Json(AuthStatus {
            configured: true,
            authenticated: false,
            username: None,
            csrf_token: None,
        }),
    )
        .into_response()
}
