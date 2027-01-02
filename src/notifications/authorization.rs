//! Account authorization for notifications: the Trakt device flow (`trakt`) and the X OAuth 2.0
//! authorization code grant with PKCE (`twitter`), durable single-use refresh-token rotation and the
//! reconnect state machine. The protocols (requests and response classification) are
//! `import_lists::providers::trakt_auth` and `notifications::x_auth`; this module owns persistence
//! and follows the durability design of `import_lists::authorization`, with its own tables, seal
//! contexts and locks, so a notification grant and an import-list grant never mix. Each provider
//! seals under its own contexts, so a Trakt blob never opens as an X one.
//!
//! A notification without a connection keeps its pasted static token. Once a device
//! authorization is approved, the connection (`notification_oauth_connections`) is the only token
//! its deliveries and tests use: the access/refresh pair is sealed with the notification key under
//! a context distinct from the notification's own secrets (`trakt-oauth-tokens`), and its expiry
//! comes from the service's `expires_in`.
//!
//! Refresh tokens are single-use, so a refresh is serialised twice: an in-process lock per
//! notification keeps concurrent deliveries of one process waiting for the first refresh, and a
//! revision-checked claim in the database (`state='refreshing'`) admits exactly one claimant across
//! processes. The claimant's exchange runs in its own task, so cancelling the caller cannot leave a
//! half-handled answer behind. The replacement pair, its expiry and the next refresh time are
//! stored by one revision-checked UPDATE keyed by the grant (`connection_id`). An answer that was
//! lost or cannot be trusted (timeout after sending, server error, unreadable success, crash before
//! the write) becomes `reconnect_required` and the spent-or-not token is dropped, never replayed.
//!
//! An X authorization is completed by its redirect: the browser returns to the callback URL saved
//! on the notification, and the settings UI relays the answer's `state` and `code` to
//! `complete`. The state names one notification and is accepted once, before it expires; the PKCE
//! verifier stays sealed server-side. X sessions are never polled remotely.
//!
//! Device polling is driven by the settings panel but paced here: `next_poll_at` is advanced by a
//! compare-and-set before each poll, so Trakt is contacted at most once per interval and never after
//! the session's expiry, and a slow-down answer widens the interval. The poll claim is held
//! (`poll_claimed_at`) until the outcome is recorded. Start, cancel and disconnect of one
//! notification are serialised in-process. Refreshes always use the saved notification's
//! application credentials, never a draft's.
use super::{
    dispatcher::{DeliveryError, now},
    error::{ApiError, Result},
    model::{Authorization, AuthorizationSession, AuthorizationState, SessionStatus},
    store::Store,
    transport::Transport,
    x_auth,
};
use crate::import_lists::providers::{
    FetchError,
    trakt_auth::{self, App, Poll, Refresh},
};
use axum::http::StatusCode;
use libsql::{Connection, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    sync::{Arc, LazyLock, Mutex, Weak},
    time::Duration,
};
use subtle::ConstantTimeEq;
use uuid::Uuid;

/// Implementations backed by the OAuth tables (the database triggers admit exactly these).
pub const IMPLEMENTATIONS: [&str; 2] = ["trakt", "twitter"];

/// The service a notification grant belongs to.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Provider {
    Trakt,
    X,
    Plex,
}
impl Provider {
    pub fn of(implementation: &str) -> Option<Self> {
        match implementation {
            "trakt" => Some(Self::Trakt),
            "twitter" => Some(Self::X),
            "plex" => Some(Self::Plex),
            _ => None,
        }
    }
    /// How the user completes it: `device` (enter a code on the service's site) or `redirect`
    /// (approve, then the service sends the browser back with a code).
    pub fn method(self) -> &'static str {
        match self {
            Self::Trakt | Self::Plex => "device",
            Self::X => "redirect",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Trakt => "Trakt",
            Self::X => "X",
            Self::Plex => "Plex",
        }
    }
    /// Sealing contexts: distinct from the notification's own secrets (sealed under its
    /// implementation name), from each other and between providers.
    pub(crate) fn token_context(self) -> &'static str {
        match self {
            Self::Trakt => "trakt-oauth-tokens",
            Self::X => "x-oauth-tokens",
            Self::Plex => "plex-oauth-tokens",
        }
    }
    fn session_context(self) -> &'static str {
        match self {
            Self::Trakt => "trakt-oauth-device",
            Self::X => "x-oauth-pkce",
            Self::Plex => "plex-oauth-pin",
        }
    }
}
/// A refresh claim older than this has lost its outcome (crash, cancellation, a stuck write).
pub const CLAIM_STALE_SECONDS: i64 = 120;
/// Last-resort bound on one refresh exchange, well inside the claim's lifetime. The transport
/// already bounds the request; this is treated as an unknown outcome.
const REFRESH_DEADLINE: Duration = Duration::from_secs(60);
/// A device poll claim older than this has lost its outcome; another poll may proceed.
const POLL_CLAIM_STALE_SECONDS: i64 = 120;
/// Refresh at most this long before expiry, and never later than half of the token's lifetime.
const REFRESH_MARGIN_SECONDS: i64 = 86_400;
/// A rejected token issued this recently is not refreshed reactively.
const REACTIVE_REFRESH_MIN_AGE_SECONDS: i64 = 3600;

/// The secrets that identify the application a grant was approved for.
pub(crate) const APP_SECRETS: [&str; 2] = ["client_id", "client_secret"];
/// Settings a grant depends on, by implementation: saving a change to one ends the connection
/// (X grants are approved for the scopes of one delivery mode).
pub(crate) fn grant_settings(implementation: &str) -> &'static [&'static str] {
    match Provider::of(implementation) {
        Some(Provider::X) => &["delivery"],
        Some(Provider::Plex) => &["url"],
        _ => &[],
    }
}
/// Settings a pending authorization depends on: saving a change to one ends the session only
/// (an X code is exchanged with the redirect URL it was issued for).
pub(crate) fn session_settings(implementation: &str) -> &'static [&'static str] {
    match Provider::of(implementation) {
        Some(Provider::X) => &["redirect_uri"],
        _ => &[],
    }
}

pub fn supported(implementation: &str) -> bool {
    Provider::of(implementation).is_some()
}
/// The authorization method a saved notification of this implementation offers, if any.
pub fn method(implementation: &str) -> Option<&'static str> {
    Provider::of(implementation).map(Provider::method)
}

/// When a token issued at `issued` with the service's `expires_in` is refreshed and expires.
pub fn schedule(issued: i64, expires_in: i64) -> (i64, i64) {
    let expires_at = issued.saturating_add(expires_in);
    let margin = REFRESH_MARGIN_SECONDS.min(expires_in / 2);
    (expires_at - margin, expires_at)
}

/// The sealed grant. Never `Debug`, never logged.
#[derive(Serialize, Deserialize)]
struct Pair {
    access_token: String,
    refresh_token: String,
}

struct ConnectionRow {
    connection_id: String,
    revision: i64,
    state: String,
    reason: Option<String>,
    credentials: Option<Vec<u8>>,
    expires_at: Option<i64>,
    refresh_after: Option<i64>,
    refresh_claimed_at: Option<i64>,
    connected_at: i64,
    refreshed_at: Option<i64>,
}
async fn load_connection(c: &Connection, id: &str) -> Result<Option<ConnectionRow>> {
    let mut rows = c
        .query(
            "SELECT revision,state,reason,credentials,expires_at,refresh_after,refresh_claimed_at,connected_at,refreshed_at,connection_id FROM notification_oauth_connections WHERE notification_id=?",
            [id.to_owned()],
        )
        .await?;
    let Some(r) = rows.next().await? else {
        return Ok(None);
    };
    Ok(Some(ConnectionRow {
        revision: r.get(0)?,
        state: r.get(1)?,
        reason: r.get(2)?,
        credentials: r.get(3)?,
        expires_at: r.get(4)?,
        refresh_after: r.get(5)?,
        refresh_claimed_at: r.get(6)?,
        connected_at: r.get(7)?,
        refreshed_at: r.get(8)?,
        connection_id: r.get(9)?,
    }))
}

struct SessionRow {
    session_id: String,
    status: String,
    device_code: Option<Vec<u8>>,
    user_code: String,
    verification_url: String,
    interval_seconds: i64,
    expires_at: i64,
    next_poll_at: i64,
    error_code: Option<String>,
    created_at: i64,
    poll_claimed_at: Option<i64>,
    authorize_url: Option<String>,
}
async fn load_session(c: &Connection, id: &str) -> Result<Option<SessionRow>> {
    let mut rows = c
        .query(
            "SELECT session_id,status,device_code,user_code,verification_url,interval_seconds,expires_at,next_poll_at,error_code,created_at,poll_claimed_at,authorize_url FROM notification_oauth_sessions WHERE notification_id=?",
            [id.to_owned()],
        )
        .await?;
    let Some(r) = rows.next().await? else {
        return Ok(None);
    };
    Ok(Some(SessionRow {
        session_id: r.get(0)?,
        status: r.get(1)?,
        device_code: r.get(2)?,
        user_code: r.get(3)?,
        verification_url: r.get(4)?,
        interval_seconds: r.get(5)?,
        expires_at: r.get(6)?,
        next_poll_at: r.get(7)?,
        error_code: r.get(8)?,
        created_at: r.get(9)?,
        poll_claimed_at: r.get(10)?,
        authorize_url: r.get(11)?,
    }))
}

fn seal(store: &Store, id: &str, context: &str, plain: &[u8]) -> Result<Vec<u8>> {
    let key = store.key.as_ref().ok_or_else(ApiError::key_unavailable)?;
    key.seal_notification(id, context, plain)
        .map_err(|_| ApiError::key_unavailable())
}
fn open(store: &Store, id: &str, context: &str, blob: &[u8]) -> Option<Vec<u8>> {
    store
        .key
        .as_ref()?
        .open_notification(id, context, blob)
        .ok()
}
fn open_pair(store: &Store, provider: Provider, id: &str, blob: Option<&[u8]>) -> Option<Pair> {
    serde_json::from_slice(&open(store, id, provider.token_context(), blob?)?).ok()
}
fn seal_pair(store: &Store, provider: Provider, id: &str, pair: &Pair) -> Result<Vec<u8>> {
    let plain = serde_json::to_vec(pair).map_err(|_| ApiError::key_unavailable())?;
    seal(store, id, provider.token_context(), &plain)
}

/// Application credentials from the saved notification's decrypted secrets and settings. X also
/// needs the callback URL registered for the client and the scopes of the saved delivery mode.
/// Never `Debug`.
#[derive(PartialEq, Eq)]
struct OwnedApp {
    provider: Provider,
    client_id: String,
    client_secret: Option<String>,
    redirect_uri: String,
    scope: &'static str,
}
impl OwnedApp {
    fn app(&self) -> App<'_> {
        App {
            client_id: &self.client_id,
            client_secret: self.client_secret.as_deref(),
        }
    }
    fn x(&self) -> x_auth::App<'_> {
        x_auth::App {
            client_id: &self.client_id,
            client_secret: self.client_secret.as_deref(),
        }
    }
}

/// What an in-process per-notification lock serialises.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum LockKind {
    Refresh,
    Session,
}
/// One in-process lock per notification and kind. Entries live only while a caller holds them.
fn lock(kind: LockKind, id: &str) -> Arc<tokio::sync::Mutex<()>> {
    type Locks = HashMap<(LockKind, Uuid), Weak<tokio::sync::Mutex<()>>>;
    static LOCKS: LazyLock<Mutex<Locks>> = LazyLock::new(|| Mutex::new(HashMap::new()));
    // `id` is validated by `parse_id`; the nil fallback is unreachable but stays harmless.
    let id = Uuid::parse_str(id).unwrap_or_default();
    let mut locks = LOCKS.lock().unwrap_or_else(|p| p.into_inner());
    locks.retain(|_, lock| lock.strong_count() > 0);
    if let Some(lock) = locks.get(&(kind, id)).and_then(Weak::upgrade) {
        return lock;
    }
    let lock = Arc::new(tokio::sync::Mutex::new(()));
    locks.insert((kind, id), Arc::downgrade(&lock));
    lock
}

/// The token to use now and the connection revision it was read at.
pub struct Current {
    pub token: String,
    pub revision: i64,
}
/// `Ok(None)`: no connection, so the static token applies. `Err`: a stable, redacted delivery class.
pub type Access = std::result::Result<Option<Current>, DeliveryError>;

fn failure(error: FetchError) -> DeliveryError {
    DeliveryError {
        code: error.code(),
        retryable: error.retryable(),
        retry_after: None,
    }
}

/// The access token a delivery or test of saved notification `id` must use, refreshing first when
/// due. `rejected` is the revision whose token Trakt just refused: it is refreshed once more if it
/// is not brand new. The outer error is a storage failure.
pub async fn access(
    store: &Arc<Store>,
    transport: &Arc<Transport>,
    id: &str,
    rejected: Option<i64>,
) -> Result<Access> {
    let serial = lock(LockKind::Refresh, id);
    let _serial = serial.lock().await;
    let c = store.db.connect().await?;
    let Some(provider) = implementation(&c, id).await?.and_then(|i| Provider::of(&i)) else {
        return Ok(Ok(None));
    };
    if provider == Provider::Plex {
        // Plex account tokens do not expire or rotate; a reactive refresh is not applicable.
        if rejected.is_some() {
            return Ok(Ok(None));
        }
        return Ok(Ok(super::plex_auth::token(store, &c, id)
            .await?
            .map(|token| Current { token, revision: 1 })));
    }
    // Two passes: a claim lost to a concurrent writer re-reads once.
    for _ in 0..2 {
        let Some(row) = load_connection(&c, id).await? else {
            return Ok(Ok(None));
        };
        let t = now();
        match row.state.as_str() {
            "reconnect_required" => return Ok(Err(failure(FetchError::ReconnectRequired))),
            "refreshing" => {
                if t - row.refresh_claimed_at.unwrap_or(0) < CLAIM_STALE_SECONDS {
                    return Ok(Err(failure(FetchError::AuthorizationBusy)));
                }
                // The claimant's outcome is lost: the token may be spent, so it is not replayed.
                if give_up(
                    &c,
                    id,
                    &row.connection_id,
                    row.revision,
                    "refresh_interrupted",
                )
                .await?
                {
                    return Ok(Err(failure(FetchError::ReconnectRequired)));
                }
                continue;
            }
            _ => {}
        }
        let Some(pair) = open_pair(store, provider, id, row.credentials.as_deref()) else {
            if give_up(
                &c,
                id,
                &row.connection_id,
                row.revision,
                "credentials_unreadable",
            )
            .await?
            {
                return Ok(Err(failure(FetchError::ReconnectRequired)));
            }
            continue;
        };
        let due = t >= row.refresh_after.unwrap_or(0);
        let issued = row.refreshed_at.unwrap_or(row.connected_at);
        let reactive =
            rejected == Some(row.revision) && t - issued >= REACTIVE_REFRESH_MIN_AGE_SECONDS;
        if !due && !reactive {
            return Ok(Ok(Some(Current {
                token: pair.access_token,
                revision: row.revision,
            })));
        }
        // The saved notification's application credentials, never a draft's.
        let app = match app_of(store, &c, id, Purpose::Refresh).await {
            Ok(app) => app,
            Err(error) if error.status == StatusCode::BAD_REQUEST => {
                return Ok(Err(failure(FetchError::InvalidSettings)));
            }
            Err(error) => return Err(error),
        };
        if !claim(&c, id, &row.connection_id, row.revision, t).await? {
            continue;
        }
        // Owned by its own task: dropping this caller cannot abandon a sent refresh half-handled.
        let task = tokio::spawn(rotate(
            store.clone(),
            transport.clone(),
            app,
            id.to_owned(),
            row.connection_id.clone(),
            row.revision + 1,
            pair.refresh_token,
        ));
        return match task.await {
            Ok(result) => result,
            // A panicked rotation leaves its claim, which goes stale into reconnect_required.
            Err(_) => Ok(Err(failure(FetchError::AuthorizationBusy))),
        };
    }
    Ok(Err(failure(FetchError::AuthorizationBusy)))
}

async fn claim(c: &Connection, id: &str, grant: &str, revision: i64, t: i64) -> Result<bool> {
    Ok(c.execute(
        "UPDATE notification_oauth_connections SET state='refreshing',refresh_claimed_at=?,updated_at=?,revision=revision+1 WHERE notification_id=? AND connection_id=? AND revision=? AND state='connected'",
        params![t, t, id, grant, revision],
    )
    .await?
        == 1)
}

/// Moves the grant's connection at `revision` to `reconnect_required` and drops its pair.
async fn give_up(
    c: &Connection,
    id: &str,
    grant: &str,
    revision: i64,
    reason: &str,
) -> Result<bool> {
    let changed = c.execute(
        "UPDATE notification_oauth_connections SET state='reconnect_required',reason=?,credentials=NULL,expires_at=NULL,refresh_after=NULL,refresh_claimed_at=NULL,updated_at=?,revision=revision+1 WHERE notification_id=? AND connection_id=? AND revision=? AND state!='reconnect_required'",
        params![reason, now(), id, grant, revision],
    )
    .await?
        == 1;
    if changed {
        eprintln!("event=notification_reconnect_required notification_id={id} reason={reason}");
    }
    Ok(changed)
}

/// Sends the claimed refresh once and records its outcome under the claimed revision.
async fn rotate(
    store: Arc<Store>,
    transport: Arc<Transport>,
    app: OwnedApp,
    id: String,
    grant: String,
    claimed: i64,
    refresh_token: String,
) -> Result<Access> {
    let exchange = async {
        match app.provider {
            Provider::Trakt => {
                trakt_auth::refresh(
                    &transport,
                    &app.app(),
                    trakt_auth::DEFAULT_REDIRECT_URI,
                    &refresh_token,
                )
                .await
            }
            Provider::X => x_auth::refresh(&transport, &app.x(), &refresh_token).await,
            Provider::Plex => Refresh::Rejected,
        }
    };
    let outcome = tokio::time::timeout(REFRESH_DEADLINE, exchange)
        .await
        .unwrap_or(Refresh::Ambiguous);
    let c = store.db.connect().await?;
    match outcome {
        Refresh::Rotated(tokens) => {
            let t = now();
            let (refresh_after, expires_at) = schedule(t, tokens.expires_in);
            let pair = Pair {
                access_token: tokens.access_token,
                refresh_token: tokens.refresh_token,
            };
            let blob = seal_pair(&store, app.provider, &id, &pair)?;
            let stored = c.execute(
                "UPDATE notification_oauth_connections SET state='connected',credentials=?,expires_at=?,refresh_after=?,refresh_claimed_at=NULL,refreshed_at=?,updated_at=?,revision=revision+1 WHERE notification_id=? AND connection_id=? AND revision=? AND state='refreshing'",
                params![blob, expires_at, refresh_after, t, t, id.clone(), grant, claimed],
            )
            .await?;
            if stored == 1 {
                eprintln!(
                    "event=notification_token_refreshed notification_id={id} provider={}",
                    app.provider.label()
                );
                Ok(Ok(Some(Current {
                    token: pair.access_token,
                    revision: claimed + 1,
                })))
            } else {
                // Disconnected or reconnected meanwhile: the user's action wins; the pair is dropped.
                eprintln!("event=notification_token_refresh_superseded notification_id={id}");
                Ok(Err(failure(FetchError::AuthorizationBusy)))
            }
        }
        Refresh::Rejected => {
            give_up(&c, &id, &grant, claimed, "refresh_rejected").await?;
            Ok(Err(failure(FetchError::ReconnectRequired)))
        }
        Refresh::Ambiguous => {
            give_up(&c, &id, &grant, claimed, "refresh_ambiguous").await?;
            Ok(Err(failure(FetchError::ReconnectRequired)))
        }
        Refresh::NotConsumed(error) => {
            // Trakt never processed it: the stored token is still the valid one.
            c.execute(
                "UPDATE notification_oauth_connections SET state='connected',refresh_claimed_at=NULL,updated_at=?,revision=revision+1 WHERE notification_id=? AND connection_id=? AND revision=? AND state='refreshing'",
                params![now(), id, grant, claimed],
            )
            .await?;
            Ok(Err(failure(error)))
        }
    }
}

fn parse_id(id: &str) -> Result<String> {
    Uuid::parse_str(id)
        .map(|u| u.to_string())
        .map_err(|_| ApiError::invalid("Notification ID must be a UUID"))
}
fn unsupported() -> ApiError {
    ApiError::new(
        StatusCode::BAD_REQUEST,
        "authorization_unsupported",
        "This notification has no authorization flow",
    )
}
async fn implementation(c: &Connection, id: &str) -> Result<Option<String>> {
    let mut rows = c
        .query(
            "SELECT implementation FROM notifications WHERE id=?",
            [id.to_owned()],
        )
        .await?;
    Ok(match rows.next().await? {
        Some(r) => Some(r.get(0)?),
        None => None,
    })
}

/// The connection state shown in the notification read model; null without a flow.
pub async fn state(
    c: &Connection,
    id: &str,
    implementation: &str,
) -> Result<Option<AuthorizationState>> {
    state_with_key(c, None, id, implementation).await
}

pub(crate) async fn state_with_key(
    c: &Connection,
    key: Option<&crate::providers::CredentialKey>,
    id: &str,
    implementation: &str,
) -> Result<Option<AuthorizationState>> {
    if !supported(implementation) {
        return Ok(None);
    }
    if implementation == "plex" {
        return super::plex_auth::state(c, key, id).await;
    }
    let mut rows = c
        .query(
            "SELECT state FROM notification_oauth_connections WHERE notification_id=?",
            [id.to_owned()],
        )
        .await?;
    let state = match rows.next().await? {
        Some(r) => r.get::<String>(0)?,
        None => return Ok(Some(AuthorizationState::None)),
    };
    Ok(Some(parse_state(&state)))
}
fn parse_state(state: &str) -> AuthorizationState {
    match state {
        "connected" => AuthorizationState::Connected,
        "refreshing" => AuthorizationState::Refreshing,
        _ => AuthorizationState::ReconnectRequired,
    }
}

/// Status of one notification; no network access.
pub async fn status(store: &Store, id: &str) -> Result<Authorization> {
    let id = parse_id(id)?;
    let c = store.db.connect().await?;
    if implementation(&c, &id).await?.as_deref() == Some("plex") {
        return super::plex_auth::status(store, &c, &id).await;
    }
    read_status(&c, &id).await
}

async fn read_status(c: &Connection, id: &str) -> Result<Authorization> {
    // One read snapshot: an approval landing between the connection and session reads would
    // otherwise report an approved session beside no connection.
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Deferred)
        .await?;
    let implementation = implementation(&tx, id)
        .await?
        .ok_or_else(ApiError::not_found)?;
    let connection = load_connection(&tx, id).await?;
    let session = load_session(&tx, id).await?;
    tx.commit().await?;
    Ok(Authorization {
        notification_id: Uuid::parse_str(id).map_err(|_| ApiError::not_found())?,
        method: method(&implementation).map(str::to_owned),
        state: connection
            .as_ref()
            .map_or(AuthorizationState::None, |r| parse_state(&r.state)),
        reason: connection.as_ref().and_then(|r| r.reason.clone()),
        connected_at: connection.as_ref().map(|r| r.connected_at),
        refreshed_at: connection.as_ref().and_then(|r| r.refreshed_at),
        expires_at: connection.as_ref().and_then(|r| r.expires_at),
        refresh_after: connection.as_ref().and_then(|r| r.refresh_after),
        session: session.map(|s| AuthorizationSession {
            status: SessionStatus::parse(&s.status),
            user_code: s.user_code,
            // X: the full authorization address while pending (it never carries the verifier).
            verification_url: s.authorize_url.unwrap_or(s.verification_url),
            interval_seconds: s.interval_seconds,
            expires_at: s.expires_at,
            next_poll_at: s.next_poll_at,
            error_code: s.error_code,
            created_at: s.created_at,
        }),
        server_time: now(),
    })
}

/// Loads a notification that supports authorization, with its decrypted application credentials.
/// What the saved application is read for. Starting or completing an authorization needs the
/// callback URL and scopes it is issued with; a refresh sends only the client credentials and
/// the refresh token, so a connection survives a later save that clears the callback URL.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Purpose {
    Authorize,
    Refresh,
}

async fn app_of(store: &Store, c: &Connection, id: &str, purpose: Purpose) -> Result<OwnedApp> {
    let runtime = store
        .runtime(c, id)
        .await?
        .ok_or_else(ApiError::not_found)?;
    let Some(provider) = Provider::of(&runtime.notification.implementation) else {
        return Err(unsupported());
    };
    let client_id = runtime
        .secrets
        .get("client_id")
        .filter(|v| !v.is_empty())
        .cloned()
        .ok_or_else(|| {
            ApiError::invalid(match provider {
                Provider::Trakt => {
                    "Save the notification with its Trakt client id before authorizing"
                }
                Provider::X => "Save the notification with its X client id before authorizing",
                Provider::Plex => "Plex sign-in uses the PIN flow directly",
            })
        })?;
    let (redirect_uri, scope) = match (provider, purpose) {
        (Provider::Trakt | Provider::Plex, _) | (Provider::X, Purpose::Refresh) => {
            (String::new(), "")
        }
        (Provider::X, Purpose::Authorize) => {
            let config = super::catalog::Config {
                settings: &runtime.notification.settings,
                secrets: &runtime.secrets,
            };
            let redirect = config
                .opt("redirect_uri")
                .filter(|u| x_auth::redirect_ok(u))
                .ok_or_else(|| {
                    ApiError::invalid(
                        "Save the notification with the callback URL registered for its X app before authorizing",
                    )
                })?;
            let scope = x_auth::scopes(config.text("delivery")).ok_or_else(|| {
                ApiError::invalid("Save the notification with a delivery mode before authorizing")
            })?;
            (redirect.to_owned(), scope)
        }
    };
    Ok(OwnedApp {
        provider,
        client_id,
        client_secret: runtime
            .secrets
            .get("client_secret")
            .filter(|v| !v.is_empty())
            .cloned(),
        redirect_uri,
        scope,
    })
}

/// The X session secret: the PKCE verifier and the state it was issued with. Never `Debug`.
#[derive(Serialize, Deserialize)]
struct Pkce {
    verifier: String,
    state: String,
}

/// A started X authorization: nothing is sent to X until its redirect is completed.
fn begin_x(app: &OwnedApp, id: &str) -> Result<(String, String)> {
    let notification =
        Uuid::parse_str(id).map_err(|_| ApiError::invalid("Notification ID must be a UUID"))?;
    let (verifier, state) = x_auth::new_session(notification);
    let url = x_auth::authorize_url(
        &app.client_id,
        &app.redirect_uri,
        app.scope,
        &state,
        &verifier,
    );
    if url.len() > x_auth::MAX_AUTHORIZE_URL_BYTES {
        return Err(ApiError::invalid(
            "The X client id and callback URL are too long to authorize with",
        ));
    }
    let secret = serde_json::to_string(&Pkce { verifier, state })
        .map_err(|_| ApiError::key_unavailable())?;
    Ok((secret, url))
}

/// Starts (or restarts) a device authorization. An existing connection keeps working until the
/// new authorization is approved.
pub async fn start(store: &Store, transport: &Transport, id: &str) -> Result<Authorization> {
    let id = parse_id(id)?;
    // Held across the start exchange: a cancel, disconnect or newer start issued meanwhile takes
    // effect after this one, so a slow start never resurrects or replaces a later action.
    let serial = lock(LockKind::Session, &id);
    let _serial = serial.lock().await;
    let c = store.db.connect().await?;
    let implementation = implementation(&c, &id)
        .await?
        .ok_or_else(ApiError::not_found)?;
    if !supported(&implementation) {
        return Err(unsupported());
    }
    if store.key.is_none() {
        return Err(ApiError::key_unavailable());
    }
    if implementation == "plex" {
        return super::plex_auth::start(store, transport, &c, &id).await;
    }
    let app = app_of(store, &c, &id, Purpose::Authorize).await?;
    let started = match app.provider {
        Provider::Plex => unreachable!("handled above"),
        Provider::Trakt => {
            let device = trakt_auth::device_code(transport, &app.app())
                .await
                .map_err(|error| {
                    let message = match error {
                        FetchError::Authentication => {
                            "Trakt rejected this notification's client id. Check it, save the notification, and start again.".to_owned()
                        }
                        error => format!(
                            "Trakt did not start an authorization ({})",
                            error.code()
                        ),
                    };
                    ApiError::new(StatusCode::BAD_GATEWAY, "authorization_start_failed", message)
                })?;
            Started {
                secret: device.device_code,
                user_code: device.user_code,
                verification_url: device.verification_url,
                authorize_url: None,
                expires_in: device.expires_in,
                interval: device.interval,
            }
        }
        Provider::X => {
            let (secret, url) = begin_x(&app, &id)?;
            Started {
                secret,
                user_code: x_auth::USER_CODE.to_owned(),
                verification_url: x_auth::AUTHORIZE_URL.to_owned(),
                authorize_url: Some(url),
                expires_in: x_auth::LIFETIME_SECONDS,
                interval: x_auth::STATUS_INTERVAL_SECONDS,
            }
        }
    };
    let sealed = seal(
        store,
        &id,
        app.provider.session_context(),
        started.secret.as_bytes(),
    )?;
    let t = now();
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await?;
    // A save that changed the application during the exchange has already ended this
    // notification's authorization; a code issued to the previous application must not revive it.
    if app_of(store, &tx, &id, Purpose::Authorize).await? != app {
        tx.rollback().await?;
        eprintln!("event=notification_authorization_start_superseded notification_id={id}");
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "notification_changed",
            format!(
                "The notification's {} application changed while the authorization was starting. Start again.",
                app.provider.label()
            ),
        ));
    }
    tx.execute(
        "DELETE FROM notification_oauth_sessions WHERE notification_id=?",
        [id.clone()],
    )
    .await?;
    tx.execute(
        "INSERT INTO notification_oauth_sessions(notification_id,session_id,status,device_code,user_code,verification_url,authorize_url,interval_seconds,expires_at,next_poll_at,created_at,updated_at) VALUES(?,?,'pending',?,?,?,?,?,?,?,?,?)",
        params![
            id.clone(),
            Uuid::new_v4().to_string(),
            sealed,
            started.user_code,
            started.verification_url,
            started.authorize_url,
            started.interval,
            t + started.expires_in,
            t + started.interval,
            t,
            t
        ],
    )
    .await?;
    tx.commit().await?;
    eprintln!(
        "event=notification_authorization_started notification_id={id} provider={}",
        app.provider.label()
    );
    read_status(&c, &id).await
}

/// A started session, before it is sealed and stored. Never `Debug`.
struct Started {
    /// Trakt's device code, or X's PKCE verifier with its state.
    secret: String,
    user_code: String,
    verification_url: String,
    authorize_url: Option<String>,
    expires_in: i64,
    interval: i64,
}

async fn finish_session(
    c: &Connection,
    id: &str,
    session_id: &str,
    status: &str,
    error: Option<&str>,
) -> Result<()> {
    c.execute(
        "UPDATE notification_oauth_sessions SET status=?,device_code=NULL,authorize_url=NULL,error_code=?,poll_claimed_at=NULL,updated_at=? WHERE notification_id=? AND session_id=? AND status='pending'",
        params![status, error, now(), id, session_id],
    )
    .await?;
    Ok(())
}

/// Fails an X session whose completion claim went stale: the exchange may already have spent the
/// code, so its answer is never exchanged again and a new authorization is needed.
async fn fail_interrupted_completion(
    c: &Connection,
    id: &str,
    session_id: &str,
    claimed_at: i64,
    t: i64,
) -> Result<()> {
    c.execute(
        "UPDATE notification_oauth_sessions SET status='failed',device_code=NULL,authorize_url=NULL,error_code='completion_interrupted',poll_claimed_at=NULL,updated_at=? WHERE notification_id=? AND session_id=? AND status='pending' AND poll_claimed_at=?",
        params![t, id.to_owned(), session_id.to_owned(), claimed_at],
    )
    .await?;
    Ok(())
}

/// Polls Trakt once if the session is pending and its interval has elapsed; otherwise only
/// reports. Never polls after expiry.
pub async fn poll(store: &Store, transport: &Transport, id: &str) -> Result<Authorization> {
    let id = parse_id(id)?;
    let c = store.db.connect().await?;
    if implementation(&c, &id).await?.as_deref() == Some("plex") {
        let serial = lock(LockKind::Session, &id);
        let _serial = serial.lock().await;
        return super::plex_auth::poll(store, transport, &c, &id).await;
    }
    let Some(session) = load_session(&c, &id).await? else {
        return read_status(&c, &id).await;
    };
    if session.status != "pending" {
        return read_status(&c, &id).await;
    }
    let t = now();
    // A poll still in flight owns the session: its exchange may have consumed an approved code.
    let stale = t - POLL_CLAIM_STALE_SECONDS;
    if session.poll_claimed_at.is_some_and(|at| at >= stale) {
        return read_status(&c, &id).await;
    }
    if t >= session.expires_at {
        c.execute(
            "UPDATE notification_oauth_sessions SET status='expired',device_code=NULL,authorize_url=NULL,error_code=NULL,poll_claimed_at=NULL,updated_at=? WHERE notification_id=? AND session_id=? AND status='pending' AND (poll_claimed_at IS NULL OR poll_claimed_at<?)",
            params![t, id.clone(), session.session_id.clone(), stale],
        )
        .await?;
        return read_status(&c, &id).await;
    }
    // An X session is completed by its redirect: its poll only reports (and expires it). A
    // completion claim still held here is stale (a fresh one returned above): its outcome was
    // lost, so the session fails now rather than offering approval until it expires.
    let provider = implementation(&c, &id)
        .await?
        .and_then(|i| Provider::of(&i));
    if provider == Some(Provider::X) {
        if let Some(claimed_at) = session.poll_claimed_at {
            fail_interrupted_completion(&c, &id, &session.session_id, claimed_at, t).await?;
        }
        return read_status(&c, &id).await;
    }
    if t < session.next_poll_at || provider != Some(Provider::Trakt) {
        return read_status(&c, &id).await;
    }
    // Claim this poll until its outcome is recorded: concurrent callers that read the same
    // `next_poll_at`, or that arrive while it is in flight, lose.
    let claimed = c.execute(
        "UPDATE notification_oauth_sessions SET next_poll_at=?,poll_claimed_at=?,polls=polls+1,updated_at=? WHERE notification_id=? AND session_id=? AND status='pending' AND next_poll_at=? AND (poll_claimed_at IS NULL OR poll_claimed_at<?)",
        params![t + session.interval_seconds, t, t, id.clone(), session.session_id.clone(), session.next_poll_at, stale],
    )
    .await?;
    if claimed != 1 {
        return read_status(&c, &id).await;
    }
    let session_id = session.session_id.as_str();
    let app = match app_of(store, &c, &id, Purpose::Authorize).await {
        Ok(app) => app,
        Err(error) if error.status == StatusCode::BAD_REQUEST => {
            finish_session(&c, &id, session_id, "failed", Some("invalid_settings")).await?;
            return read_status(&c, &id).await;
        }
        Err(error) => return Err(error),
    };
    let secret = session
        .device_code
        .as_deref()
        .and_then(|blob| open(store, &id, Provider::Trakt.session_context(), blob))
        .and_then(|plain| String::from_utf8(plain).ok());
    let Some(secret) = secret else {
        finish_session(
            &c,
            &id,
            session_id,
            "failed",
            Some("credentials_unreadable"),
        )
        .await?;
        return read_status(&c, &id).await;
    };
    match trakt_auth::poll(transport, &app.app(), &secret).await {
        Poll::Approved(tokens) => {
            approve(
                store,
                &c,
                Provider::Trakt,
                &id,
                session_id,
                Pair {
                    access_token: tokens.access_token,
                    refresh_token: tokens.refresh_token,
                },
                tokens.expires_in,
            )
            .await?
        }
        Poll::Pending => {
            c.execute(
                "UPDATE notification_oauth_sessions SET error_code=NULL,poll_claimed_at=NULL WHERE notification_id=? AND session_id=? AND status='pending'",
                params![id.clone(), session_id],
            )
            .await?;
        }
        Poll::SlowDown => {
            let interval = (session.interval_seconds + trakt_auth::SLOW_DOWN_STEP_SECONDS)
                .min(trakt_auth::MAX_POLL_INTERVAL_SECONDS);
            c.execute(
                "UPDATE notification_oauth_sessions SET interval_seconds=?,next_poll_at=?,error_code='slow_down',poll_claimed_at=NULL,updated_at=? WHERE notification_id=? AND session_id=? AND status='pending'",
                params![interval, now() + interval, now(), id.clone(), session_id],
            )
            .await?;
        }
        Poll::Denied => finish_session(&c, &id, session_id, "denied", None).await?,
        Poll::Expired => finish_session(&c, &id, session_id, "expired", None).await?,
        Poll::AlreadyUsed => {
            finish_session(&c, &id, session_id, "failed", Some("already_used")).await?
        }
        Poll::InvalidCode => {
            finish_session(&c, &id, session_id, "failed", Some("invalid_code")).await?
        }
        Poll::ClientRejected => {
            finish_session(&c, &id, session_id, "failed", Some("client_rejected")).await?
        }
        Poll::InvalidResponse => {
            finish_session(&c, &id, session_id, "failed", Some("invalid_response")).await?
        }
        Poll::Unavailable(code) => {
            c.execute(
                "UPDATE notification_oauth_sessions SET error_code=?,poll_claimed_at=NULL WHERE notification_id=? AND session_id=? AND status='pending'",
                params![code, id.clone(), session_id],
            )
            .await?;
        }
    }
    read_status(&c, &id).await
}

/// Stores an approved grant as the notification's connection and closes the session, atomically.
/// A session replaced meanwhile (restarted or cancelled) discards the grant.
async fn approve(
    store: &Store,
    c: &Connection,
    provider: Provider,
    id: &str,
    session_id: &str,
    pair: Pair,
    expires_in: i64,
) -> Result<()> {
    let blob = seal_pair(store, provider, id, &pair)?;
    // A new grant identity: refreshes claimed against any earlier grant can no longer match.
    let grant = Uuid::new_v4().to_string();
    let t = now();
    let (refresh_after, expires_at) = schedule(t, expires_in);
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await?;
    let closed = tx.execute(
        "UPDATE notification_oauth_sessions SET status='approved',device_code=NULL,authorize_url=NULL,error_code=NULL,poll_claimed_at=NULL,updated_at=? WHERE notification_id=? AND session_id=? AND status='pending'",
        params![t, id, session_id],
    )
    .await?;
    if closed != 1 {
        tx.rollback().await?;
        eprintln!("event=notification_authorization_superseded notification_id={id}");
        return Ok(());
    }
    let updated = tx.execute(
        "UPDATE notification_oauth_connections SET connection_id=?,state='connected',reason=NULL,credentials=?,expires_at=?,refresh_after=?,refresh_claimed_at=NULL,connected_at=?,refreshed_at=NULL,updated_at=?,revision=revision+1 WHERE notification_id=?",
        params![grant.clone(), blob.clone(), expires_at, refresh_after, t, t, id],
    )
    .await?;
    if updated == 0 {
        tx.execute(
            "INSERT INTO notification_oauth_connections(notification_id,connection_id,state,credentials,expires_at,refresh_after,connected_at,updated_at) VALUES(?,?,'connected',?,?,?,?,?)",
            params![id, grant, blob, expires_at, refresh_after, t, t],
        )
        .await?;
    }
    tx.commit().await?;
    eprintln!(
        "event=notification_authorized notification_id={id} provider={}",
        provider.label()
    );
    Ok(())
}

/// Completes an X authorization from the redirect's `state` and `code`. The state names one
/// notification and is accepted once: the session is claimed before the code is exchanged and
/// closed whatever the outcome, and a state for another notification, an expired or finished
/// session, or a mismatching state is refused without contacting X. A claimed session whose
/// completion never finished fails rather than being reclaimed: its code is never exchanged twice.
pub async fn complete(
    store: &Store,
    transport: &Transport,
    state: &str,
    code: &str,
) -> Result<Authorization> {
    let invalid = || {
        ApiError::new(
            StatusCode::BAD_REQUEST,
            "authorization_state_invalid",
            "This authorization answer is not valid, has expired or was already used. Start again.",
        )
    };
    let notification = x_auth::state_notification(state).ok_or_else(invalid)?;
    if !x_auth::code_ok(code) {
        return Err(invalid());
    }
    let id = notification.to_string();
    let c = store.db.connect().await?;
    let provider = implementation(&c, &id)
        .await?
        .and_then(|i| Provider::of(&i));
    if provider != Some(Provider::X) {
        return Err(invalid());
    }
    let Some(session) = load_session(&c, &id).await? else {
        return Err(invalid());
    };
    let t = now();
    if session.status != "pending" || t >= session.expires_at {
        return Err(invalid());
    }
    if let Some(claimed_at) = session.poll_claimed_at {
        // A completion owns the session. Once its claim is stale its outcome is lost, but its
        // exchange may already have spent the code: the session fails and the answer is never
        // exchanged again, so a new authorization is needed.
        if t - claimed_at >= POLL_CLAIM_STALE_SECONDS {
            fail_interrupted_completion(&c, &id, &session.session_id, claimed_at, t).await?;
        }
        return Err(invalid());
    }
    let pkce: Option<Pkce> = session
        .device_code
        .as_deref()
        .and_then(|blob| open(store, &id, Provider::X.session_context(), blob))
        .and_then(|plain| serde_json::from_slice(&plain).ok());
    let Some(pkce) = pkce else {
        return Err(invalid());
    };
    if !bool::from(pkce.state.as_bytes().ct_eq(state.as_bytes())) {
        return Err(invalid());
    }
    // Single use: only the caller that claims the unclaimed pending session exchanges its code.
    let claimed = c.execute(
        "UPDATE notification_oauth_sessions SET poll_claimed_at=?,polls=polls+1,updated_at=? WHERE notification_id=? AND session_id=? AND status='pending' AND poll_claimed_at IS NULL",
        params![t, t, id.clone(), session.session_id.clone()],
    )
    .await?;
    if claimed != 1 {
        return Err(invalid());
    }
    let session_id = session.session_id.as_str();
    let app = match app_of(store, &c, &id, Purpose::Authorize).await {
        Ok(app) => app,
        Err(error) if error.status == StatusCode::BAD_REQUEST => {
            finish_session(&c, &id, session_id, "failed", Some("invalid_settings")).await?;
            return read_status(&c, &id).await;
        }
        Err(error) => return Err(error),
    };
    let tokens = match x_auth::exchange(
        transport,
        &app.x(),
        code,
        &pkce.verifier,
        &app.redirect_uri,
    )
    .await
    {
        Ok(tokens) => tokens,
        Err(error) => {
            finish_session(&c, &id, session_id, "failed", Some(error)).await?;
            return read_status(&c, &id).await;
        }
    };
    approve(
        store,
        &c,
        Provider::X,
        &id,
        session_id,
        Pair {
            access_token: tokens.access_token,
            refresh_token: tokens.refresh_token,
        },
        tokens.expires_in,
    )
    .await?;
    read_status(&c, &id).await
}

/// Abandons a device authorization; an existing connection is untouched. Local only.
pub async fn cancel(store: &Store, id: &str) -> Result<Authorization> {
    let id = parse_id(id)?;
    let serial = lock(LockKind::Session, &id);
    let _serial = serial.lock().await;
    let c = store.db.connect().await?;
    let imp = implementation(&c, &id)
        .await?
        .ok_or_else(ApiError::not_found)?;
    if imp == "plex" {
        return super::plex_auth::cancel(store, &c, &id).await;
    }
    c.execute(
        "DELETE FROM notification_oauth_sessions WHERE notification_id=?",
        [id.clone()],
    )
    .await?;
    read_status(&c, &id).await
}

/// Forgets the connection and any session; the notification returns to its static token (if any).
/// The grant is not revoked at Trakt (the user does that in Trakt's connected applications).
pub async fn disconnect(store: &Store, id: &str) -> Result<Authorization> {
    let id = parse_id(id)?;
    let serial = lock(LockKind::Session, &id);
    let _serial = serial.lock().await;
    let c = store.db.connect().await?;
    let imp = implementation(&c, &id)
        .await?
        .ok_or_else(ApiError::not_found)?;
    if imp == "plex" {
        return super::plex_auth::disconnect(store, &c, &id).await;
    }
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await?;
    tx.execute(
        "DELETE FROM notification_oauth_sessions WHERE notification_id=?",
        [id.clone()],
    )
    .await?;
    tx.execute(
        "DELETE FROM notification_oauth_connections WHERE notification_id=?",
        [id.clone()],
    )
    .await?;
    tx.commit().await?;
    eprintln!("event=notification_disconnected notification_id={id}");
    read_status(&c, &id).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refresh_is_scheduled_from_the_service_lifetime() {
        assert_eq!(
            schedule(1000, 604_800),
            (1000 + 604_800 - 86_400, 1000 + 604_800)
        );
        assert_eq!(schedule(1000, 60), (1030, 1060));
        assert_eq!(schedule(1000, 1), (1001, 1001));
    }

    #[test]
    fn trakt_and_x_have_flows_and_the_database_admits_exactly_them() {
        // 0170 replaced 0168's Trakt-only triggers with ones admitting exactly these for the
        // OAuth tables; Plex PIN sign-in seals its session/token inside notifications.credentials.
        let migration = include_str!("../../migrations/0170_notification_x_authorization.sql");
        assert_eq!(migration.matches("NOT IN ('trakt','twitter')").count(), 2);
        assert_eq!(IMPLEMENTATIONS, ["trakt", "twitter"]);
        assert_eq!(method("trakt"), Some("device"));
        assert_eq!(method("twitter"), Some("redirect"));
        assert_eq!(method("plex"), Some("device"));
        assert!(supported("plex"));
        // Reasoning: Plex gained PIN sign-in (ntf.011); non-OAuth implementations stay unsupported.
        for other in ["webhook", "mal", ""] {
            assert!(!supported(other) && method(other).is_none(), "{other}");
        }
        // Sealed apart from each other, between providers and from the notification's own
        // secrets (sealed under the implementation name).
        let contexts = [Provider::Trakt, Provider::X, Provider::Plex]
            .iter()
            .flat_map(|p| [p.token_context(), p.session_context()])
            .collect::<Vec<_>>();
        let unique = contexts.iter().collect::<std::collections::BTreeSet<_>>();
        assert_eq!(unique.len(), contexts.len());
        assert!(contexts.iter().all(|c| !IMPLEMENTATIONS.contains(c)));
    }
}
