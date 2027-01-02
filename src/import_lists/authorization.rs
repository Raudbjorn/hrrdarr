//! Account grants for import lists: Trakt device authorization, plex.tv and Simkl PINs, and the
//! MyAnimeList authorization code grant (PKCE), with durable refresh-token rotation where the
//! service has refresh tokens (Trakt, MyAnimeList). Plex and Simkl tokens do not expire; their
//! connections store a never-due refresh time and are never refreshed.
//!
//! Every grant is per list and per provider: its tokens are sealed under the list's identity and a
//! provider-specific context, so a blob cannot be opened for another list or another provider, and
//! the database only admits connections and sessions for implementations that have a grant flow.
//! A MyAnimeList list with a user name only accepts (and only uses) a grant for that account.
//!
//! A list without a connection keeps the static-token behaviour. Once a device authorization is
//! approved, the list's connection (`import_list_oauth_connections`) is the only credential its
//! syncs use: the access/refresh pair is sealed with the import-list key under its own context, and
//! its expiry comes from the service's `expires_in`.
//!
//! Refresh tokens are single-use, so a refresh is serialised twice: an in-process lock per list
//! keeps concurrent syncs of one process waiting for the first refresh instead of failing, and a
//! revision-checked claim in the database (`state='refreshing'`) admits exactly one claimant across
//! processes. The claimant's exchange runs in its own task, so cancelling the caller cannot leave a
//! half-handled answer behind. The replacement pair, its expiry and the next refresh time are
//! stored by one revision-checked UPDATE. An answer that was lost or cannot be trusted (timeout
//! after sending, server error, unreadable success, crash before the write) becomes
//! `reconnect_required` and the spent-or-not token is dropped, never replayed.
//!
//! Device polling is driven by the settings panel but paced here: `next_poll_at` is advanced by a
//! compare-and-set before each poll, so the service is contacted at most once per interval, never
//! after the session's expiry, and a slow-down answer widens the interval. The poll claim is held
//! (`poll_claimed_at`) until the outcome is recorded, so a slow exchange that consumed an approved
//! code cannot be overtaken by a later poll. Start, cancel and disconnect of one list are
//! serialised in-process, so a slow start never replaces a newer or abandoned session.
//!
//! Refreshes always use the saved list's application credentials, never a draft's, and every
//! refresh write is keyed by the grant (`connection_id`) as well as the revision.
use super::{
    catalog,
    error::{ApiError, Result},
    model::{Authorization, AuthorizationSession, AuthorizationState, SessionStatus},
    providers::{
        FetchError, Fetched, ListRuntime,
        grant::{Issued, PollOutcome, Started},
        mal_auth, plex_auth, simkl_auth,
        trakt_auth::{self, App, Poll, Refresh},
    },
    store::{Store, now},
};
use crate::notifications::transport::Transport;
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

/// Implementations with an account grant flow (the database admits exactly these).
pub const DEVICE_IMPLEMENTATIONS: &[&str] = &["trakt", "plex", "simkl", "mal"];
/// Stored expiry and refresh time of a grant that never expires (the largest stored integer).
const NEVER: i64 = 9_007_199_254_740_991;

/// The service a grant belongs to.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Provider {
    Trakt,
    Plex,
    Simkl,
    Mal,
}
impl Provider {
    pub fn of(implementation: &str) -> Option<Self> {
        match implementation {
            "trakt" => Some(Self::Trakt),
            "plex" => Some(Self::Plex),
            "simkl" => Some(Self::Simkl),
            "mal" => Some(Self::Mal),
            _ => None,
        }
    }
    /// How the user completes it: `device` (enter a code), `pin` (sign in on a page that already
    /// carries the code) or `redirect` (approve, then the service redirects back with a code).
    pub fn method(self) -> &'static str {
        match self {
            Self::Trakt | Self::Simkl => "device",
            Self::Plex => "pin",
            Self::Mal => "redirect",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Trakt => "Trakt",
            Self::Plex => "Plex",
            Self::Simkl => "Simkl",
            Self::Mal => "MyAnimeList",
        }
    }
    /// Sealing contexts, distinct per provider and from the list's own secrets, so blobs cannot be
    /// swapped between providers or into the list's static credentials.
    pub(crate) fn token_context(self) -> &'static str {
        match self {
            Self::Trakt => "trakt-oauth-tokens",
            Self::Plex => "plex-oauth-tokens",
            Self::Simkl => "simkl-oauth-tokens",
            Self::Mal => "mal-oauth-tokens",
        }
    }
    fn device_context(self) -> &'static str {
        match self {
            Self::Trakt => "trakt-oauth-device",
            Self::Plex => "plex-oauth-pin",
            Self::Simkl => "simkl-oauth-pin",
            Self::Mal => "mal-oauth-pkce",
        }
    }
    /// The runtime secret a provider fetch reads its token from.
    fn token_secret(self) -> &'static str {
        match self {
            Self::Plex => "token",
            Self::Trakt | Self::Simkl | Self::Mal => "access_token",
        }
    }
    fn refreshable(self) -> bool {
        matches!(self, Self::Trakt | Self::Mal)
    }
}
/// A refresh claim older than this has lost its outcome (crash, cancellation, a stuck write).
pub const CLAIM_STALE_SECONDS: i64 = 120;
/// Last-resort bound on one refresh exchange, well inside the claim's lifetime. The transport
/// already bounds its queue wait (reported as not sent) and the request itself, so this only fires
/// if both of those bounds failed; it is treated as an unknown outcome.
const REFRESH_DEADLINE: Duration = Duration::from_secs(60);
/// A device poll claim older than this has lost its outcome; another poll may proceed.
const POLL_CLAIM_STALE_SECONDS: i64 = 120;
/// Refresh at most this long before expiry, and never later than half of the token's lifetime.
const REFRESH_MARGIN_SECONDS: i64 = 86_400;
/// A rejected token issued this recently is not refreshed reactively (a 403 for an inaccessible list
/// would otherwise rotate the pair on every sync).
const REACTIVE_REFRESH_MIN_AGE_SECONDS: i64 = 3600;

pub fn supported(implementation: &str) -> bool {
    Provider::of(implementation).is_some()
}
/// The grant method a saved list of this implementation offers, if any.
pub fn method(implementation: &str) -> Option<&'static str> {
    Provider::of(implementation).map(Provider::method)
}

/// The sealed grant. Never `Debug`, never logged. Trakt pairs sealed before other providers
/// existed always carry a refresh token and no account.
#[derive(Serialize, Deserialize)]
struct Pair {
    access_token: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    refresh_token: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    account: Option<String>,
}

/// A stable plex.tv client identifier for this install, derived from the credential key so it
/// needs no stored state and changes only with the key.
fn plex_identifier(store: &Store) -> Result<String> {
    let key = store.key.as_ref().ok_or_else(ApiError::key_unavailable)?;
    Ok(format!(
        "hrrdarr-{}",
        key.delivery_part_id(b"hrrdarr/import-lists/plex-client-identifier/v1")
    ))
}

/// When a token issued at `issued` with the service's `expires_in` is refreshed and expires.
pub fn schedule(issued: i64, expires_in: i64) -> (i64, i64) {
    let expires_at = issued.saturating_add(expires_in);
    let margin = REFRESH_MARGIN_SECONDS.min(expires_in / 2);
    (expires_at - margin, expires_at)
}
/// The stored schedule of a grant: a non-expiring token is never due.
fn schedule_of(issued: i64, expires_in: Option<i64>) -> (i64, i64) {
    expires_in.map_or((NEVER, NEVER), |e| schedule(issued, e))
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
            "SELECT revision,state,reason,credentials,expires_at,refresh_after,refresh_claimed_at,connected_at,refreshed_at,connection_id FROM import_list_oauth_connections WHERE list_id=?",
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
            "SELECT session_id,status,device_code,user_code,verification_url,interval_seconds,expires_at,next_poll_at,error_code,created_at,poll_claimed_at FROM import_list_oauth_sessions WHERE list_id=?",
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
    key.seal_import_list(id, context, plain)
        .map_err(|_| ApiError::key_unavailable())
}
fn open(store: &Store, id: &str, context: &str, blob: &[u8]) -> Option<Vec<u8>> {
    store.key.as_ref()?.open_import_list(id, context, blob).ok()
}
fn open_pair(store: &Store, provider: Provider, id: &str, blob: Option<&[u8]>) -> Option<Pair> {
    let pair: Pair =
        serde_json::from_slice(&open(store, id, provider.token_context(), blob?)?).ok()?;
    // A refreshable provider's grant without its refresh token cannot be renewed: unusable.
    (!provider.refreshable() || pair.refresh_token.is_some()).then_some(pair)
}
fn seal_pair(store: &Store, provider: Provider, id: &str, pair: &Pair) -> Result<Vec<u8>> {
    let plain = serde_json::to_vec(pair).map_err(|_| ApiError::key_unavailable())?;
    seal(store, id, provider.token_context(), &plain)
}
fn issued_from(tokens: trakt_auth::Tokens) -> Issued {
    Issued {
        access_token: tokens.access_token,
        refresh_token: Some(tokens.refresh_token),
        expires_in: Some(tokens.expires_in),
        account: None,
    }
}

/// Application credentials from the list's decrypted secrets and settings. Plex needs none (its
/// client identifier is per install); the others need the user's client id, and MyAnimeList also
/// the redirect URL registered for that client.
struct OwnedApp {
    provider: Provider,
    client_id: String,
    client_secret: Option<String>,
    redirect_uri: String,
    /// The account a MyAnimeList list names, if any.
    account: Option<String>,
}
impl OwnedApp {
    fn of(provider: Provider, runtime: &ListRuntime) -> Option<Self> {
        let client_id = match provider {
            Provider::Plex => String::new(),
            _ => runtime.secret("client_id")?.to_owned(),
        };
        let redirect_uri = match provider {
            Provider::Trakt => runtime
                .text("redirect_uri")
                .unwrap_or(trakt_auth::DEFAULT_REDIRECT_URI)
                .to_owned(),
            Provider::Mal => runtime
                .text("redirect_uri")
                .filter(|u| mal_auth::redirect_ok(u))?
                .to_owned(),
            Provider::Plex | Provider::Simkl => String::new(),
        };
        Some(Self {
            provider,
            client_id,
            client_secret: runtime.secret("client_secret").map(str::to_owned),
            redirect_uri,
            account: (provider == Provider::Mal)
                .then(|| runtime.text("username").map(str::to_owned))
                .flatten(),
        })
    }
    fn app(&self) -> App<'_> {
        App {
            client_id: &self.client_id,
            client_secret: self.client_secret.as_deref(),
        }
    }
    fn mal(&self) -> mal_auth::App<'_> {
        mal_auth::App {
            client_id: &self.client_id,
            client_secret: self.client_secret.as_deref(),
        }
    }
}

/// Whether a granted account is the one a list names (MyAnimeList user names are
/// case-insensitive). A list that names no account accepts any grant.
fn same_account(named: Option<&str>, granted: Option<&str>) -> bool {
    match (named, granted) {
        (Some(named), Some(granted)) => named.eq_ignore_ascii_case(granted),
        (Some(_), None) => false,
        (None, _) => true,
    }
}

/// What an in-process per-list lock serialises.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum LockKind {
    /// Token refreshes of the list's connection.
    Refresh,
    /// Start, cancel and disconnect of the list's authorization.
    Session,
}
/// One in-process lock per list identity and kind. Entries live only while a caller holds them.
fn list_lock(kind: LockKind, id: Uuid) -> Arc<tokio::sync::Mutex<()>> {
    type Locks = HashMap<(LockKind, Uuid), Weak<tokio::sync::Mutex<()>>>;
    static LOCKS: LazyLock<Mutex<Locks>> = LazyLock::new(|| Mutex::new(HashMap::new()));
    let mut locks = LOCKS.lock().unwrap_or_else(|p| p.into_inner());
    locks.retain(|_, lock| lock.strong_count() > 0);
    if let Some(lock) = locks.get(&(kind, id)).and_then(Weak::upgrade) {
        return lock;
    }
    let lock = Arc::new(tokio::sync::Mutex::new(()));
    locks.insert((kind, id), Arc::downgrade(&lock));
    lock
}

fn session_lock(id: &str) -> Arc<tokio::sync::Mutex<()>> {
    // `id` is validated by `parse_id`; the nil fallback is unreachable but stays harmless.
    list_lock(LockKind::Session, Uuid::parse_str(id).unwrap_or_default())
}

fn with_token(runtime: &ListRuntime, provider: Provider, token: &str) -> ListRuntime {
    let mut secrets = runtime.secrets.clone();
    secrets.insert(provider.token_secret().into(), token.to_owned());
    ListRuntime {
        id: runtime.id,
        media: runtime.media,
        implementation: runtime.implementation.clone(),
        settings: runtime.settings.clone(),
        secrets,
    }
}

/// Fetches a list with its current credentials. Lists without a connection fetch exactly as
/// before. A connected list refreshes first when due and, when the service rejects a token that is
/// not brand new, refreshes once more and retries once (services with refresh tokens only; a
/// rejected non-expiring token is reported and the grant kept, so a transient rejection never
/// drops it). A MyAnimeList list that names an account is never read with another account's grant.
/// The outer error is a storage failure.
pub async fn fetch(
    store: &Arc<Store>,
    transport: &Arc<Transport>,
    runtime: &ListRuntime,
) -> Result<Fetched> {
    let provider = match Provider::of(&runtime.implementation) {
        Some(provider) if !runtime.id.is_nil() => provider,
        _ => return Ok(catalog::fetch(transport, runtime).await),
    };
    let connected = {
        let c = store.db.connect().await?;
        load_connection(&c, &runtime.id.to_string())
            .await?
            .is_some()
    };
    if !connected {
        return Ok(catalog::fetch(transport, runtime).await);
    }
    let current = match access(store, transport, runtime, provider, None).await? {
        Ok(found) => found,
        Err(error) => return Ok(Err(error)),
    };
    // Checked on every use: a draft or an edit may name another account than the one granted.
    let named = (provider == Provider::Mal)
        .then(|| runtime.text("username"))
        .flatten();
    if !same_account(named, current.account.as_deref()) {
        return Ok(Err(FetchError::InvalidSettings));
    }
    let first = catalog::fetch(transport, &with_token(runtime, provider, &current.token)).await;
    if !provider.refreshable() || !matches!(first, Err(FetchError::Authentication)) {
        return Ok(first);
    }
    match access(store, transport, runtime, provider, Some(current.revision)).await? {
        Ok(fresh) if fresh.revision != current.revision => {
            // The grant may have been replaced meanwhile: the retry is held to the same account.
            if !same_account(named, fresh.account.as_deref()) {
                return Ok(Err(FetchError::InvalidSettings));
            }
            Ok(catalog::fetch(transport, &with_token(runtime, provider, &fresh.token)).await)
        }
        Ok(_) => Ok(first),
        Err(error) => Ok(Err(error)),
    }
}

/// The token to use now, the connection revision it was read at and the granted account.
struct Current {
    token: String,
    revision: i64,
    account: Option<String>,
}
type Access = std::result::Result<Current, FetchError>;

/// The access token to use now, refreshing first when due. `rejected` is the revision whose token
/// the service just refused.
async fn access(
    store: &Arc<Store>,
    transport: &Arc<Transport>,
    runtime: &ListRuntime,
    provider: Provider,
    rejected: Option<i64>,
) -> Result<Access> {
    let id = runtime.id.to_string();
    let lock = list_lock(LockKind::Refresh, runtime.id);
    let _serial = lock.lock().await;
    let c = store.db.connect().await?;
    // Two passes: a claim lost to a concurrent writer re-reads once.
    for _ in 0..2 {
        let Some(row) = load_connection(&c, &id).await? else {
            return Ok(Err(FetchError::ReconnectRequired));
        };
        let t = now();
        match row.state.as_str() {
            "reconnect_required" => return Ok(Err(FetchError::ReconnectRequired)),
            "refreshing" => {
                if t - row.refresh_claimed_at.unwrap_or(0) < CLAIM_STALE_SECONDS {
                    return Ok(Err(FetchError::AuthorizationBusy));
                }
                // The claimant's outcome is lost: the token may be spent, so it is not replayed.
                if give_up(
                    &c,
                    &id,
                    &row.connection_id,
                    row.revision,
                    "refresh_interrupted",
                )
                .await?
                {
                    return Ok(Err(FetchError::ReconnectRequired));
                }
                continue;
            }
            _ => {}
        }
        // Sealed under this provider's context: another provider's (or list's) grant never opens.
        let Some(pair) = open_pair(store, provider, &id, row.credentials.as_deref()) else {
            if give_up(
                &c,
                &id,
                &row.connection_id,
                row.revision,
                "credentials_unreadable",
            )
            .await?
            {
                return Ok(Err(FetchError::ReconnectRequired));
            }
            continue;
        };
        let due = t >= row.refresh_after.unwrap_or(0);
        let issued = row.refreshed_at.unwrap_or(row.connected_at);
        let reactive =
            rejected == Some(row.revision) && t - issued >= REACTIVE_REFRESH_MIN_AGE_SECONDS;
        let Some(refresh_token) = pair
            .refresh_token
            .clone()
            .filter(|_| provider.refreshable())
        else {
            return Ok(Ok(Current {
                token: pair.access_token,
                revision: row.revision,
                account: pair.account,
            }));
        };
        if !due && !reactive {
            return Ok(Ok(Current {
                token: pair.access_token,
                revision: row.revision,
                account: pair.account,
            }));
        }
        // The saved list's application credentials, never a draft's: a test of unsaved edits must
        // not be able to spend (or get rejected) the saved connection's refresh token.
        let app = match app_of(store, &c, &id).await {
            Ok(app) => app,
            Err(error) if error.status == StatusCode::BAD_REQUEST => {
                return Ok(Err(FetchError::InvalidSettings));
            }
            Err(error) => return Err(error),
        };
        if !claim(&c, &id, &row.connection_id, row.revision, t).await? {
            continue;
        }
        // Owned by its own task: dropping this caller cannot abandon a sent refresh half-handled.
        let task = tokio::spawn(rotate(
            store.clone(),
            transport.clone(),
            app,
            id.clone(),
            row.connection_id.clone(),
            row.revision + 1,
            refresh_token,
            pair.account,
        ));
        return match task.await {
            Ok(result) => result,
            // A panicked rotation leaves its claim, which goes stale into reconnect_required.
            Err(_) => Ok(Err(FetchError::AuthorizationBusy)),
        };
    }
    Ok(Err(FetchError::AuthorizationBusy))
}

async fn claim(c: &Connection, id: &str, grant: &str, revision: i64, t: i64) -> Result<bool> {
    Ok(c.execute(
        "UPDATE import_list_oauth_connections SET state='refreshing',refresh_claimed_at=?,updated_at=?,revision=revision+1 WHERE list_id=? AND connection_id=? AND revision=? AND state='connected'",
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
        "UPDATE import_list_oauth_connections SET state='reconnect_required',reason=?,credentials=NULL,expires_at=NULL,refresh_after=NULL,refresh_claimed_at=NULL,updated_at=?,revision=revision+1 WHERE list_id=? AND connection_id=? AND revision=? AND state!='reconnect_required'",
        params![reason, now(), id, grant, revision],
    )
    .await?
        == 1;
    if changed {
        eprintln!("event=import_list_reconnect_required list_id={id} reason={reason}");
    }
    Ok(changed)
}

/// Sends the claimed refresh once and records its outcome under the claimed revision.
#[allow(clippy::too_many_arguments)]
async fn rotate(
    store: Arc<Store>,
    transport: Arc<Transport>,
    app: OwnedApp,
    id: String,
    grant: String,
    claimed: i64,
    refresh_token: String,
    account: Option<String>,
) -> Result<Access> {
    let exchange = async {
        match app.provider {
            Provider::Mal => mal_auth::refresh(&transport, &app.mal(), &refresh_token).await,
            _ => {
                trakt_auth::refresh(&transport, &app.app(), &app.redirect_uri, &refresh_token).await
            }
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
                refresh_token: Some(tokens.refresh_token),
                account,
            };
            let blob = seal_pair(&store, app.provider, &id, &pair)?;
            let stored = c.execute(
                "UPDATE import_list_oauth_connections SET state='connected',credentials=?,expires_at=?,refresh_after=?,refresh_claimed_at=NULL,refreshed_at=?,updated_at=?,revision=revision+1 WHERE list_id=? AND connection_id=? AND revision=? AND state='refreshing'",
                params![blob, expires_at, refresh_after, t, t, id.clone(), grant, claimed],
            )
            .await?;
            if stored == 1 {
                eprintln!("event=import_list_token_refreshed list_id={id}");
                Ok(Ok(Current {
                    token: pair.access_token,
                    revision: claimed + 1,
                    account: pair.account,
                }))
            } else {
                // Disconnected or reconnected meanwhile: the user's action wins; the pair is dropped.
                eprintln!("event=import_list_token_refresh_superseded list_id={id}");
                Ok(Err(FetchError::AuthorizationBusy))
            }
        }
        Refresh::Rejected => {
            give_up(&c, &id, &grant, claimed, "refresh_rejected").await?;
            Ok(Err(FetchError::ReconnectRequired))
        }
        Refresh::Ambiguous => {
            give_up(&c, &id, &grant, claimed, "refresh_ambiguous").await?;
            Ok(Err(FetchError::ReconnectRequired))
        }
        Refresh::NotConsumed(error) => {
            // The service never processed it: the stored token is still the valid one.
            c.execute(
                "UPDATE import_list_oauth_connections SET state='connected',refresh_claimed_at=NULL,updated_at=?,revision=revision+1 WHERE list_id=? AND connection_id=? AND revision=? AND state='refreshing'",
                params![now(), id, grant, claimed],
            )
            .await?;
            Ok(Err(error))
        }
    }
}

fn parse_id(id: &str) -> Result<String> {
    Uuid::parse_str(id)
        .map(|u| u.to_string())
        .map_err(|_| ApiError::invalid("Import list ID must be a UUID"))
}
fn unsupported() -> ApiError {
    ApiError::new(
        StatusCode::BAD_REQUEST,
        "authorization_unsupported",
        "This import list has no authorization flow",
    )
}
/// A shown expiry: a grant that never expires has none.
fn shown(at: Option<i64>) -> Option<i64> {
    at.filter(|at| *at != NEVER)
}

/// Status of one list; no network access.
pub async fn status(store: &Store, id: &str) -> Result<Authorization> {
    let id = parse_id(id)?;
    let c = store.db.connect().await?;
    read_status(&c, &id).await
}

async fn read_status(c: &Connection, id: &str) -> Result<Authorization> {
    let list = super::store::read(c, id)
        .await?
        .ok_or_else(ApiError::not_found)?;
    let connection = load_connection(c, id).await?;
    let session = load_session(c, id).await?;
    let state = match connection.as_ref().map(|r| r.state.as_str()) {
        None => AuthorizationState::None,
        Some("connected") => AuthorizationState::Connected,
        Some("refreshing") => AuthorizationState::Refreshing,
        Some(_) => AuthorizationState::ReconnectRequired,
    };
    Ok(Authorization {
        list_id: list.id,
        method: method(&list.implementation).map(str::to_owned),
        state,
        reason: connection.as_ref().and_then(|r| r.reason.clone()),
        connected_at: connection.as_ref().map(|r| r.connected_at),
        refreshed_at: connection.as_ref().and_then(|r| r.refreshed_at),
        expires_at: shown(connection.as_ref().and_then(|r| r.expires_at)),
        refresh_after: shown(connection.as_ref().and_then(|r| r.refresh_after)),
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

/// Loads a list that supports authorization, with its decrypted application credentials.
async fn app_of(store: &Store, c: &Connection, id: &str) -> Result<OwnedApp> {
    let (list, runtime) = store
        .runtime(c, id)
        .await?
        .ok_or_else(ApiError::not_found)?;
    let provider = Provider::of(&list.implementation).ok_or_else(unsupported)?;
    OwnedApp::of(provider, &runtime).ok_or_else(|| {
        ApiError::invalid(match provider {
            Provider::Trakt => "Save the list with its Trakt client id before authorizing",
            Provider::Simkl => "Save the list with its Simkl client id before authorizing",
            Provider::Mal => {
                "Save the list with its MyAnimeList client id and registered redirect URL before authorizing"
            }
            Provider::Plex => "Save the list before authorizing",
        })
    })
}

/// The MyAnimeList session secret: the PKCE verifier and the state it was issued with.
#[derive(Serialize, Deserialize)]
struct Pkce {
    verifier: String,
    state: String,
}

/// Asks the provider to start an authorization (MyAnimeList starts locally).
async fn begin(store: &Store, transport: &Transport, app: &OwnedApp, id: &str) -> Result<Started> {
    let failed = |error: FetchError| {
        let message = match (error, app.provider) {
            // Trakt and Simkl start with the list's own client id; a rejection names what to fix,
            // as a rejected client on a later check does.
            (FetchError::Authentication, Provider::Trakt | Provider::Simkl) => format!(
                "{} rejected this list's client id. Check it, save the list, and start again.",
                app.provider.label()
            ),
            (error, _) => format!(
                "The service did not start an authorization ({})",
                error.code()
            ),
        };
        ApiError::new(
            StatusCode::BAD_GATEWAY,
            "authorization_start_failed",
            message,
        )
    };
    match app.provider {
        Provider::Trakt => {
            let device = trakt_auth::device_code(transport, &app.app())
                .await
                .map_err(failed)?;
            Ok(Started {
                secret: device.device_code,
                user_code: device.user_code,
                verification_url: device.verification_url,
                expires_in: device.expires_in,
                interval: device.interval,
            })
        }
        Provider::Simkl => simkl_auth::start(transport, &app.client_id)
            .await
            .map_err(failed),
        Provider::Plex => plex_auth::start(transport, &plex_identifier(store)?)
            .await
            .map_err(failed),
        Provider::Mal => {
            let list = Uuid::parse_str(id)
                .map_err(|_| ApiError::invalid("Import list ID must be a UUID"))?;
            let (verifier, state) = mal_auth::new_session(list);
            let verification_url =
                mal_auth::authorize_url(&app.client_id, &app.redirect_uri, &state, &verifier);
            if verification_url.len() > 512 {
                return Err(ApiError::invalid(
                    "The MyAnimeList client id and redirect URL are too long to authorize with",
                ));
            }
            let secret = serde_json::to_string(&Pkce { verifier, state })
                .map_err(|_| ApiError::key_unavailable())?;
            Ok(Started {
                secret,
                user_code: mal_auth::USER_CODE.to_owned(),
                verification_url,
                expires_in: mal_auth::LIFETIME_SECONDS,
                interval: mal_auth::STATUS_INTERVAL_SECONDS,
            })
        }
    }
}

/// Starts (or restarts) an authorization. An existing connection keeps working until the new
/// authorization is approved.
pub async fn start(store: &Store, transport: &Transport, id: &str) -> Result<Authorization> {
    let id = parse_id(id)?;
    // Held across the start exchange: a cancel, disconnect or newer start issued meanwhile
    // takes effect after this one, so a slow start can never resurrect or replace a later action.
    let lock = session_lock(&id);
    let _serial = lock.lock().await;
    let c = store.db.connect().await?;
    if super::store::read(&c, &id).await?.is_none() {
        return Err(ApiError::not_found());
    }
    if store.key.is_none() {
        return Err(ApiError::key_unavailable());
    }
    let app = app_of(store, &c, &id).await?;
    let started = begin(store, transport, &app, &id).await?;
    let sealed = seal(
        store,
        &id,
        app.provider.device_context(),
        started.secret.as_bytes(),
    )?;
    let t = now();
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await?;
    tx.execute(
        "DELETE FROM import_list_oauth_sessions WHERE list_id=?",
        [id.clone()],
    )
    .await?;
    tx.execute(
        "INSERT INTO import_list_oauth_sessions(list_id,session_id,status,device_code,user_code,verification_url,interval_seconds,expires_at,next_poll_at,created_at,updated_at) VALUES(?,?,'pending',?,?,?,?,?,?,?,?)",
        params![
            id.clone(),
            Uuid::new_v4().to_string(),
            sealed,
            started.user_code,
            started.verification_url,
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
        "event=import_list_authorization_started list_id={id} provider={}",
        app.provider.label()
    );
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
        "UPDATE import_list_oauth_sessions SET status=?,device_code=NULL,error_code=?,poll_claimed_at=NULL,updated_at=? WHERE list_id=? AND session_id=? AND status='pending'",
        params![status, error, now(), id, session_id],
    )
    .await?;
    Ok(())
}

fn from_trakt(poll: Poll) -> PollOutcome {
    match poll {
        Poll::Approved(tokens) => PollOutcome::Approved(issued_from(tokens)),
        Poll::Pending => PollOutcome::Pending,
        Poll::SlowDown => PollOutcome::SlowDown,
        Poll::Denied => PollOutcome::Denied,
        Poll::Expired => PollOutcome::Expired,
        Poll::AlreadyUsed => PollOutcome::Failed("already_used"),
        Poll::InvalidCode => PollOutcome::Failed("invalid_code"),
        Poll::ClientRejected => PollOutcome::Failed("client_rejected"),
        Poll::InvalidResponse => PollOutcome::Failed("invalid_response"),
        Poll::Unavailable(code) => PollOutcome::Unavailable(code),
    }
}

/// Polls the service once if the session is pending and its interval has elapsed; otherwise only
/// reports. Never polls after expiry. A MyAnimeList session is completed by its redirect, so its
/// poll only reports (and expires it).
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
    // A poll still in flight owns the session: its exchange may have consumed an approved code, so
    // neither a second poll nor a local expiry may record an outcome before it does.
    let stale = t - POLL_CLAIM_STALE_SECONDS;
    if session.poll_claimed_at.is_some_and(|at| at >= stale) {
        return read_status(&c, &id).await;
    }
    if t >= session.expires_at {
        c.execute(
            "UPDATE import_list_oauth_sessions SET status='expired',device_code=NULL,error_code=NULL,poll_claimed_at=NULL,updated_at=? WHERE list_id=? AND session_id=? AND status='pending' AND (poll_claimed_at IS NULL OR poll_claimed_at<?)",
            params![t, id.clone(), session.session_id.clone(), stale],
        )
        .await?;
        return read_status(&c, &id).await;
    }
    let provider = super::store::read(&c, &id)
        .await?
        .and_then(|list| Provider::of(&list.implementation));
    if t < session.next_poll_at || matches!(provider, None | Some(Provider::Mal)) {
        return read_status(&c, &id).await;
    }
    // Claim this poll until its outcome is recorded: concurrent callers that read the same
    // `next_poll_at`, or that arrive while it is in flight, lose.
    let claimed = c.execute(
        "UPDATE import_list_oauth_sessions SET next_poll_at=?,poll_claimed_at=?,polls=polls+1,updated_at=? WHERE list_id=? AND session_id=? AND status='pending' AND next_poll_at=? AND (poll_claimed_at IS NULL OR poll_claimed_at<?)",
        params![t + session.interval_seconds, t, t, id.clone(), session.session_id.clone(), session.next_poll_at, stale],
    )
    .await?;
    if claimed != 1 {
        return read_status(&c, &id).await;
    }
    let app = match app_of(store, &c, &id).await {
        Ok(app) => app,
        Err(error) if error.status == StatusCode::BAD_REQUEST => {
            finish_session(
                &c,
                &id,
                &session.session_id,
                "failed",
                Some("invalid_settings"),
            )
            .await?;
            return read_status(&c, &id).await;
        }
        Err(error) => return Err(error),
    };
    let secret = session
        .device_code
        .as_deref()
        .and_then(|blob| open(store, &id, app.provider.device_context(), blob))
        .and_then(|plain| String::from_utf8(plain).ok());
    let Some(secret) = secret else {
        finish_session(
            &c,
            &id,
            &session.session_id,
            "failed",
            Some("credentials_unreadable"),
        )
        .await?;
        return read_status(&c, &id).await;
    };
    let outcome = match app.provider {
        Provider::Trakt => from_trakt(trakt_auth::poll(transport, &app.app(), &secret).await),
        Provider::Simkl => simkl_auth::poll(transport, &app.client_id, &secret).await,
        Provider::Plex => plex_auth::poll(transport, &plex_identifier(store)?, &secret).await,
        Provider::Mal => PollOutcome::Pending,
    };
    let session_id = session.session_id.as_str();
    match outcome {
        PollOutcome::Approved(issued) => {
            approve(store, &c, app.provider, &id, session_id, &issued).await?
        }
        PollOutcome::Pending => {
            c.execute(
                "UPDATE import_list_oauth_sessions SET error_code=NULL,poll_claimed_at=NULL WHERE list_id=? AND session_id=? AND status='pending'",
                params![id.clone(), session_id],
            )
            .await?;
        }
        PollOutcome::SlowDown => {
            let interval = (session.interval_seconds + trakt_auth::SLOW_DOWN_STEP_SECONDS)
                .min(trakt_auth::MAX_POLL_INTERVAL_SECONDS);
            c.execute(
                "UPDATE import_list_oauth_sessions SET interval_seconds=?,next_poll_at=?,error_code='slow_down',poll_claimed_at=NULL,updated_at=? WHERE list_id=? AND session_id=? AND status='pending'",
                params![interval, now() + interval, now(), id.clone(), session_id],
            )
            .await?;
        }
        PollOutcome::Denied => finish_session(&c, &id, session_id, "denied", None).await?,
        PollOutcome::Expired => finish_session(&c, &id, session_id, "expired", None).await?,
        PollOutcome::Failed(code) => {
            finish_session(&c, &id, session_id, "failed", Some(code)).await?
        }
        PollOutcome::Unavailable(code) => {
            c.execute(
                "UPDATE import_list_oauth_sessions SET error_code=?,poll_claimed_at=NULL WHERE list_id=? AND session_id=? AND status='pending'",
                params![code, id.clone(), session_id],
            )
            .await?;
        }
    }
    read_status(&c, &id).await
}

/// Completes a MyAnimeList authorization from the redirect's `state` and `code`. The state names
/// one list and is accepted once: the session is claimed before the code is exchanged and closed
/// whatever the outcome, and a state for another list, an expired or finished session, or a
/// mismatching state is refused without contacting MyAnimeList. A claimed session whose completion
/// never finished fails rather than being reclaimed: its code is never exchanged twice. A grant for another account than
/// the list names is discarded and leaves the list unchanged.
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
    let list = mal_auth::state_list(state).ok_or_else(invalid)?;
    if !mal_auth::code_ok(code) {
        return Err(invalid());
    }
    let id = list.to_string();
    let c = store.db.connect().await?;
    let provider = super::store::read(&c, &id)
        .await?
        .and_then(|list| Provider::of(&list.implementation));
    if provider != Some(Provider::Mal) {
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
            c.execute(
                "UPDATE import_list_oauth_sessions SET status='failed',device_code=NULL,error_code='completion_interrupted',poll_claimed_at=NULL,updated_at=? WHERE list_id=? AND session_id=? AND status='pending' AND poll_claimed_at=?",
                params![t, id.clone(), session.session_id.clone(), claimed_at],
            )
            .await?;
        }
        return Err(invalid());
    }
    let pkce: Option<Pkce> = session
        .device_code
        .as_deref()
        .and_then(|blob| open(store, &id, Provider::Mal.device_context(), blob))
        .and_then(|plain| serde_json::from_slice(&plain).ok());
    let Some(pkce) = pkce else {
        return Err(invalid());
    };
    if !bool::from(pkce.state.as_bytes().ct_eq(state.as_bytes())) {
        return Err(invalid());
    }
    // Single use: only the caller that claims the unclaimed pending session exchanges its code.
    let claimed = c.execute(
        "UPDATE import_list_oauth_sessions SET poll_claimed_at=?,polls=polls+1,updated_at=? WHERE list_id=? AND session_id=? AND status='pending' AND poll_claimed_at IS NULL",
        params![t, t, id.clone(), session.session_id.clone()],
    )
    .await?;
    if claimed != 1 {
        return Err(invalid());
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
    let tokens = match mal_auth::exchange(
        transport,
        &app.mal(),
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
    let account = match mal_auth::account(transport, &tokens.access_token).await {
        Ok(account) => account,
        Err(_) => {
            finish_session(&c, &id, session_id, "failed", Some("account_unavailable")).await?;
            return read_status(&c, &id).await;
        }
    };
    if !same_account(app.account.as_deref(), Some(&account)) {
        eprintln!("event=import_list_authorization_account_mismatch list_id={id}");
        finish_session(&c, &id, session_id, "failed", Some("account_mismatch")).await?;
        return read_status(&c, &id).await;
    }
    let mut issued = issued_from(tokens);
    issued.account = Some(account);
    approve(store, &c, Provider::Mal, &id, session_id, &issued).await?;
    read_status(&c, &id).await
}

/// Stores an approved grant as the list's connection and closes the session, atomically. A session
/// replaced meanwhile (restarted or cancelled) discards the grant.
async fn approve(
    store: &Store,
    c: &Connection,
    provider: Provider,
    id: &str,
    session_id: &str,
    issued: &Issued,
) -> Result<()> {
    let blob = seal_pair(
        store,
        provider,
        id,
        &Pair {
            access_token: issued.access_token.clone(),
            refresh_token: issued.refresh_token.clone(),
            account: issued.account.clone(),
        },
    )?;
    // A new grant identity: refreshes claimed against any earlier grant can no longer match.
    let grant = Uuid::new_v4().to_string();
    let t = now();
    let (refresh_after, expires_at) = schedule_of(t, issued.expires_in);
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await?;
    let closed = tx.execute(
        "UPDATE import_list_oauth_sessions SET status='approved',device_code=NULL,error_code=NULL,poll_claimed_at=NULL,updated_at=? WHERE list_id=? AND session_id=? AND status='pending'",
        params![t, id, session_id],
    )
    .await?;
    if closed != 1 {
        tx.rollback().await?;
        eprintln!("event=import_list_authorization_superseded list_id={id}");
        return Ok(());
    }
    let updated = tx.execute(
        "UPDATE import_list_oauth_connections SET connection_id=?,state='connected',reason=NULL,credentials=?,expires_at=?,refresh_after=?,refresh_claimed_at=NULL,connected_at=?,refreshed_at=NULL,updated_at=?,revision=revision+1 WHERE list_id=?",
        params![grant.clone(), blob.clone(), expires_at, refresh_after, t, t, id],
    )
    .await?;
    if updated == 0 {
        tx.execute(
            "INSERT INTO import_list_oauth_connections(list_id,connection_id,state,credentials,expires_at,refresh_after,connected_at,updated_at) VALUES(?,?,'connected',?,?,?,?,?)",
            params![id, grant, blob, expires_at, refresh_after, t, t],
        )
        .await?;
    }
    tx.commit().await?;
    eprintln!(
        "event=import_list_authorized list_id={id} provider={}",
        provider.label()
    );
    Ok(())
}

/// Abandons a device authorization; an existing connection is untouched. Local only.
pub async fn cancel(store: &Store, id: &str) -> Result<Authorization> {
    let id = parse_id(id)?;
    let lock = session_lock(&id);
    let _serial = lock.lock().await;
    let c = store.db.connect().await?;
    if super::store::read(&c, &id).await?.is_none() {
        return Err(ApiError::not_found());
    }
    c.execute(
        "DELETE FROM import_list_oauth_sessions WHERE list_id=?",
        [id.clone()],
    )
    .await?;
    read_status(&c, &id).await
}

/// Forgets the connection and any session; the list returns to its static token (if any). The
/// service-side grant is not revoked here (that is a network side effect the user performs in the
/// service's own application settings). List membership and library data are untouched.
pub async fn disconnect(store: &Store, id: &str) -> Result<Authorization> {
    let id = parse_id(id)?;
    let lock = session_lock(&id);
    let _serial = lock.lock().await;
    let c = store.db.connect().await?;
    if super::store::read(&c, &id).await?.is_none() {
        return Err(ApiError::not_found());
    }
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await?;
    tx.execute(
        "DELETE FROM import_list_oauth_sessions WHERE list_id=?",
        [id.clone()],
    )
    .await?;
    tx.execute(
        "DELETE FROM import_list_oauth_connections WHERE list_id=?",
        [id.clone()],
    )
    .await?;
    tx.commit().await?;
    eprintln!("event=import_list_disconnected list_id={id}");
    read_status(&c, &id).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refresh_is_scheduled_from_the_service_lifetime() {
        // Seven days: one day of margin.
        assert_eq!(
            schedule(1000, 604_800),
            (1000 + 604_800 - 86_400, 1000 + 604_800)
        );
        // Short lifetimes refresh at half-life, never after expiry.
        assert_eq!(schedule(1000, 60), (1030, 1060));
        assert_eq!(schedule(1000, 1), (1001, 1001));
        // Plex and Simkl grants do not expire: never due, and shown without an expiry.
        assert_eq!(schedule_of(1000, None), (NEVER, NEVER));
        assert_eq!(schedule_of(1000, Some(60)), (1030, 1060));
        assert_eq!((shown(Some(NEVER)), shown(Some(5))), (None, Some(5)));
    }

    #[test]
    fn grant_implementations_match_their_providers_and_the_database_trigger() {
        let trigger = include_str!("../../migrations/0163_import_list_account_grants.sql");
        for name in DEVICE_IMPLEMENTATIONS {
            let provider = Provider::of(name).unwrap();
            assert!(trigger.contains(&format!("'{name}'")), "{name}");
            assert!(supported(name) && method(name) == Some(provider.method()));
        }
        for name in ["anilist", "imdb", "tmdb_tv_account", "rss", ""] {
            assert!(
                Provider::of(name).is_none() && method(name).is_none(),
                "{name}"
            );
        }
        // Every provider seals under its own contexts.
        let providers = [
            Provider::Trakt,
            Provider::Plex,
            Provider::Simkl,
            Provider::Mal,
        ];
        let contexts: std::collections::HashSet<_> = providers
            .iter()
            .flat_map(|p| [p.token_context(), p.device_context()])
            .collect();
        assert_eq!(contexts.len(), providers.len() * 2);
    }

    #[test]
    fn a_list_naming_an_account_accepts_only_that_account() {
        assert!(same_account(None, None) && same_account(None, Some("a")));
        assert!(same_account(Some("Alice"), Some("alice")));
        assert!(!same_account(Some("alice"), Some("bob")));
        assert!(!same_account(Some("alice"), None));
    }
}
