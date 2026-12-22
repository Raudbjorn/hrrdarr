//! Trakt account authorization for the `trakt` notification: the device flow, durable single-use
//! refresh-token rotation and the reconnect state machine. The protocol (requests and response
//! classification) is `import_lists::providers::trakt_auth`; this module owns persistence and
//! follows the durability design of `import_lists::authorization`, with its own tables, seal
//! contexts and locks, so a notification grant and an import-list grant never mix.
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
use uuid::Uuid;

/// The only implementation with an authorization flow (the database admits exactly this one).
pub const IMPLEMENTATION: &str = "trakt";
/// How the user completes it: enter a code on the service's site.
pub const METHOD: &str = "device";
/// Sealing contexts: distinct from the notification's own secrets (sealed under its
/// implementation name) and from each other.
const TOKEN_CONTEXT: &str = "trakt-oauth-tokens";
const DEVICE_CONTEXT: &str = "trakt-oauth-device";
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

pub fn supported(implementation: &str) -> bool {
    implementation == IMPLEMENTATION
}
/// The authorization method a saved notification of this implementation offers, if any.
pub fn method(implementation: &str) -> Option<&'static str> {
    supported(implementation).then_some(METHOD)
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
}
async fn load_session(c: &Connection, id: &str) -> Result<Option<SessionRow>> {
    let mut rows = c
        .query(
            "SELECT session_id,status,device_code,user_code,verification_url,interval_seconds,expires_at,next_poll_at,error_code,created_at,poll_claimed_at FROM notification_oauth_sessions WHERE notification_id=?",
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
fn open_pair(store: &Store, id: &str, blob: Option<&[u8]>) -> Option<Pair> {
    serde_json::from_slice(&open(store, id, TOKEN_CONTEXT, blob?)?).ok()
}
fn seal_pair(store: &Store, id: &str, pair: &Pair) -> Result<Vec<u8>> {
    let plain = serde_json::to_vec(pair).map_err(|_| ApiError::key_unavailable())?;
    seal(store, id, TOKEN_CONTEXT, &plain)
}

/// Application credentials from the saved notification's decrypted secrets. Never `Debug`.
#[derive(PartialEq, Eq)]
struct OwnedApp {
    client_id: String,
    client_secret: Option<String>,
}
impl OwnedApp {
    fn app(&self) -> App<'_> {
        App {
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
        let Some(pair) = open_pair(store, id, row.credentials.as_deref()) else {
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
        let app = match app_of(store, &c, id).await {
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
    let credentials = app.app();
    let exchange = trakt_auth::refresh(
        &transport,
        &credentials,
        trakt_auth::DEFAULT_REDIRECT_URI,
        &refresh_token,
    );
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
            let blob = seal_pair(&store, &id, &pair)?;
            let stored = c.execute(
                "UPDATE notification_oauth_connections SET state='connected',credentials=?,expires_at=?,refresh_after=?,refresh_claimed_at=NULL,refreshed_at=?,updated_at=?,revision=revision+1 WHERE notification_id=? AND connection_id=? AND revision=? AND state='refreshing'",
                params![blob, expires_at, refresh_after, t, t, id.clone(), grant, claimed],
            )
            .await?;
            if stored == 1 {
                eprintln!("event=notification_token_refreshed notification_id={id}");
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
    if !supported(implementation) {
        return Ok(None);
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
            verification_url: s.verification_url,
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
async fn app_of(store: &Store, c: &Connection, id: &str) -> Result<OwnedApp> {
    let runtime = store
        .runtime(c, id)
        .await?
        .ok_or_else(ApiError::not_found)?;
    if !supported(&runtime.notification.implementation) {
        return Err(unsupported());
    }
    let client_id = runtime
        .secrets
        .get("client_id")
        .filter(|v| !v.is_empty())
        .cloned()
        .ok_or_else(|| {
            ApiError::invalid("Save the notification with its Trakt client id before authorizing")
        })?;
    Ok(OwnedApp {
        client_id,
        client_secret: runtime
            .secrets
            .get("client_secret")
            .filter(|v| !v.is_empty())
            .cloned(),
    })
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
    let app = app_of(store, &c, &id).await?;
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
    let sealed = seal(store, &id, DEVICE_CONTEXT, device.device_code.as_bytes())?;
    let t = now();
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await?;
    // A save that changed the application during the exchange has already ended this
    // notification's authorization; a code issued to the previous application must not revive it.
    if app_of(store, &tx, &id).await? != app {
        tx.rollback().await?;
        eprintln!("event=notification_authorization_start_superseded notification_id={id}");
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "notification_changed",
            "The notification's Trakt application changed while the authorization was starting. Start again.",
        ));
    }
    tx.execute(
        "DELETE FROM notification_oauth_sessions WHERE notification_id=?",
        [id.clone()],
    )
    .await?;
    tx.execute(
        "INSERT INTO notification_oauth_sessions(notification_id,session_id,status,device_code,user_code,verification_url,interval_seconds,expires_at,next_poll_at,created_at,updated_at) VALUES(?,?,'pending',?,?,?,?,?,?,?,?)",
        params![
            id.clone(),
            Uuid::new_v4().to_string(),
            sealed,
            device.user_code,
            device.verification_url,
            device.interval,
            t + device.expires_in,
            t + device.interval,
            t,
            t
        ],
    )
    .await?;
    tx.commit().await?;
    eprintln!("event=notification_authorization_started notification_id={id}");
    read_status(&c, &id).await
}

async fn finish_session(
    c: &Connection,
    id: &str,
    session_id: &str,
    status: &str,
    error: Option<&str>,
) -> Result<()> {
    c.execute(
        "UPDATE notification_oauth_sessions SET status=?,device_code=NULL,error_code=?,poll_claimed_at=NULL,updated_at=? WHERE notification_id=? AND session_id=? AND status='pending'",
        params![status, error, now(), id, session_id],
    )
    .await?;
    Ok(())
}

/// Polls Trakt once if the session is pending and its interval has elapsed; otherwise only
/// reports. Never polls after expiry.
pub async fn poll(store: &Store, transport: &Transport, id: &str) -> Result<Authorization> {
    let id = parse_id(id)?;
    let c = store.db.connect().await?;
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
            "UPDATE notification_oauth_sessions SET status='expired',device_code=NULL,error_code=NULL,poll_claimed_at=NULL,updated_at=? WHERE notification_id=? AND session_id=? AND status='pending' AND (poll_claimed_at IS NULL OR poll_claimed_at<?)",
            params![t, id.clone(), session.session_id.clone(), stale],
        )
        .await?;
        return read_status(&c, &id).await;
    }
    if t < session.next_poll_at {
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
    let app = match app_of(store, &c, &id).await {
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
        .and_then(|blob| open(store, &id, DEVICE_CONTEXT, blob))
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
    id: &str,
    session_id: &str,
    pair: Pair,
    expires_in: i64,
) -> Result<()> {
    let blob = seal_pair(store, id, &pair)?;
    // A new grant identity: refreshes claimed against any earlier grant can no longer match.
    let grant = Uuid::new_v4().to_string();
    let t = now();
    let (refresh_after, expires_at) = schedule(t, expires_in);
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await?;
    let closed = tx.execute(
        "UPDATE notification_oauth_sessions SET status='approved',device_code=NULL,error_code=NULL,poll_claimed_at=NULL,updated_at=? WHERE notification_id=? AND session_id=? AND status='pending'",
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
    eprintln!("event=notification_authorized notification_id={id}");
    Ok(())
}

/// Abandons a device authorization; an existing connection is untouched. Local only.
pub async fn cancel(store: &Store, id: &str) -> Result<Authorization> {
    let id = parse_id(id)?;
    let serial = lock(LockKind::Session, &id);
    let _serial = serial.lock().await;
    let c = store.db.connect().await?;
    implementation(&c, &id)
        .await?
        .ok_or_else(ApiError::not_found)?;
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
    implementation(&c, &id)
        .await?
        .ok_or_else(ApiError::not_found)?;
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
    fn only_trakt_has_a_flow_and_the_database_admits_only_trakt() {
        let migration = include_str!("../../migrations/0168_notification_trakt_authorization.sql");
        assert_eq!(migration.matches("IS NOT 'trakt'").count(), 2);
        assert!(supported("trakt") && method("trakt") == Some("device"));
        for other in ["webhook", "twitter", "plex", ""] {
            assert!(!supported(other) && method(other).is_none(), "{other}");
        }
        // Sealed apart from each other and from the notification's own secrets.
        assert_ne!(TOKEN_CONTEXT, DEVICE_CONTEXT);
        assert!(![TOKEN_CONTEXT, DEVICE_CONTEXT].contains(&IMPLEMENTATION));
    }
}
