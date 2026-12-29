//! Plex.tv OAuth PIN sign-in for Plex Media Server notifications (`ntf.011`).
//!
//! Reuses the plex.tv v2 strong-PIN protocol from `crate::import_lists::providers::plex_auth`
//! (`POST https://plex.tv/api/v2/pins?strong=true`, `GET https://plex.tv/api/v2/pins/{id}`).
//! Sealed PIN sessions and approved account tokens live inside the notification's AEAD-encrypted
//! `notifications.credentials` envelope under reserved internal keys excluded from `secret_names`,
//! keeping pasted static server tokens (`auth_token`) completely separate and preserving
//! disconnect fallback without requiring additional OAuth tables.
use super::{
    dispatcher::now,
    error::{ApiError, Result},
    model::{Authorization, AuthorizationSession, AuthorizationState, SessionStatus},
    store::Store,
    transport::Transport,
};
use crate::{
    import_lists::providers::{FetchError, grant::PollOutcome, plex_auth as wire},
    providers::CredentialKey,
};
use axum::http::StatusCode;
use libsql::{Connection, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use uuid::Uuid;

pub(crate) const INTERNAL_TOKEN_KEY: &str = "_plex_oauth_token";
pub(crate) const INTERNAL_CONNECTED_AT_KEY: &str = "_plex_oauth_connected_at";
pub(crate) const INTERNAL_SESSION_KEY: &str = "_plex_oauth_session";

pub(crate) fn is_internal_secret(name: &str) -> bool {
    matches!(
        name,
        INTERNAL_TOKEN_KEY | INTERNAL_CONNECTED_AT_KEY | INTERNAL_SESSION_KEY
    )
}

#[derive(Clone, Serialize, Deserialize)]
struct PlexSession {
    session_id: String,
    pin_id: Option<String>,
    status: String,
    user_code: String,
    verification_url: String,
    interval_seconds: i64,
    expires_at: i64,
    next_poll_at: i64,
    error_code: Option<String>,
    created_at: i64,
}

fn client_identifier(key: &CredentialKey) -> String {
    format!(
        "hrrdarr-{}",
        key.delivery_part_id(b"hrrdarr/notifications/plex-client-identifier/v1")
    )
}

async fn load_secrets(
    c: &Connection,
    key: &CredentialKey,
    id: &str,
) -> Result<Option<BTreeMap<String, String>>> {
    let mut rows = c
        .query(
            "SELECT implementation,credentials FROM notifications WHERE id=?",
            [id.to_owned()],
        )
        .await?;
    let Some(row) = rows.next().await? else {
        return Ok(None);
    };
    let implementation: String = row.get(0)?;
    if implementation != "plex" {
        return Ok(None);
    }
    let blob: Option<Vec<u8>> = row.get(1)?;
    let map = match blob {
        Some(blob) => {
            let plain = key.open_notification(id, "plex", &blob).map_err(|_| {
                ApiError::new(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "notification_credentials_locked",
                    "Notification credentials cannot be unlocked; check the independently stored key",
                )
            })?;
            serde_json::from_slice(&plain).map_err(|_| {
                ApiError::new(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "notification_credentials_locked",
                    "Notification credentials cannot be unlocked; check the independently stored key",
                )
            })?
        }
        None => BTreeMap::new(),
    };
    Ok(Some(map))
}

async fn save_secrets(
    tx: &Connection,
    key: &CredentialKey,
    id: &str,
    map: &BTreeMap<String, String>,
) -> Result<()> {
    let blob = if map.is_empty() {
        None
    } else {
        let plain =
            serde_json::to_vec(map).map_err(|_| ApiError::invalid("Secrets cannot be encoded"))?;
        Some(
            key.seal_notification(id, "plex", &plain)
                .map_err(|_| ApiError::key_unavailable())?,
        )
    };
    tx.execute(
        "UPDATE notifications SET credentials=?,revision=revision+1,updated_at=? WHERE id=? AND implementation='plex'",
        params![blob, now(), id.to_owned()],
    )
    .await?;
    Ok(())
}

fn parse_session(map: &BTreeMap<String, String>) -> Option<PlexSession> {
    map.get(INTERNAL_SESSION_KEY)
        .and_then(|raw| serde_json::from_str::<PlexSession>(raw).ok())
}

fn build_authorization(id: &str, map: &BTreeMap<String, String>) -> Result<Authorization> {
    let connected = map
        .get(INTERNAL_TOKEN_KEY)
        .is_some_and(|token| !token.is_empty());
    let connected_at = if connected {
        map.get(INTERNAL_CONNECTED_AT_KEY)
            .and_then(|v| v.parse::<i64>().ok())
    } else {
        None
    };
    let session = parse_session(map).map(|s| AuthorizationSession {
        status: SessionStatus::parse(&s.status),
        user_code: s.user_code,
        verification_url: s.verification_url,
        interval_seconds: s.interval_seconds,
        expires_at: s.expires_at,
        next_poll_at: s.next_poll_at,
        error_code: s.error_code,
        created_at: s.created_at,
    });
    Ok(Authorization {
        notification_id: Uuid::parse_str(id).map_err(|_| ApiError::not_found())?,
        method: Some("device".to_owned()),
        state: if connected {
            AuthorizationState::Connected
        } else {
            AuthorizationState::None
        },
        reason: None,
        connected_at,
        refreshed_at: None,
        expires_at: None,
        refresh_after: None,
        session,
        server_time: now(),
    })
}

pub(crate) async fn state(
    c: &Connection,
    key: Option<&CredentialKey>,
    id: &str,
) -> Result<Option<AuthorizationState>> {
    let Some(key) = key else {
        return Ok(Some(AuthorizationState::None));
    };
    let Some(map) = load_secrets(c, key, id).await? else {
        return Ok(Some(AuthorizationState::None));
    };
    let connected = map
        .get(INTERNAL_TOKEN_KEY)
        .is_some_and(|token| !token.is_empty());
    Ok(Some(if connected {
        AuthorizationState::Connected
    } else {
        AuthorizationState::None
    }))
}

pub(crate) async fn token(store: &Store, c: &Connection, id: &str) -> Result<Option<String>> {
    let Some(key) = store.key.as_deref() else {
        return Ok(None);
    };
    let Some(map) = load_secrets(c, key, id).await? else {
        return Ok(None);
    };
    Ok(map
        .get(INTERNAL_TOKEN_KEY)
        .filter(|v| !v.is_empty())
        .cloned())
}

pub(crate) async fn status(store: &Store, c: &Connection, id: &str) -> Result<Authorization> {
    let Some(key) = store.key.as_deref() else {
        return Ok(Authorization {
            notification_id: Uuid::parse_str(id).map_err(|_| ApiError::not_found())?,
            method: Some("device".to_owned()),
            state: AuthorizationState::None,
            reason: None,
            connected_at: None,
            refreshed_at: None,
            expires_at: None,
            refresh_after: None,
            session: None,
            server_time: now(),
        });
    };
    let map = load_secrets(c, key, id)
        .await?
        .ok_or_else(ApiError::not_found)?;
    build_authorization(id, &map)
}

pub(crate) async fn start(
    store: &Store,
    transport: &Transport,
    c: &Connection,
    id: &str,
) -> Result<Authorization> {
    let key = store.key.as_deref().ok_or_else(ApiError::key_unavailable)?;
    let client_id = client_identifier(key);
    let started = wire::start(transport, &client_id).await.map_err(|error| {
        let message = match error {
            FetchError::Authentication => {
                "Plex.tv rejected the sign-in request. Retry shortly.".to_owned()
            }
            error => format!("Plex.tv did not start sign-in ({})", error.code()),
        };
        ApiError::new(
            StatusCode::BAD_GATEWAY,
            "authorization_start_failed",
            message,
        )
    })?;
    let t = now();
    let session = PlexSession {
        session_id: Uuid::new_v4().to_string(),
        pin_id: Some(started.secret),
        status: "pending".to_owned(),
        user_code: started.user_code,
        verification_url: started.verification_url,
        interval_seconds: started.interval,
        expires_at: t + started.expires_in,
        next_poll_at: t + started.interval,
        error_code: None,
        created_at: t,
    };
    let encoded = serde_json::to_string(&session).map_err(|_| ApiError::key_unavailable())?;
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await?;
    let mut map = load_secrets(&tx, key, id)
        .await?
        .ok_or_else(ApiError::not_found)?;
    map.insert(INTERNAL_SESSION_KEY.to_owned(), encoded);
    save_secrets(&tx, key, id, &map).await?;
    tx.commit().await?;
    build_authorization(id, &map)
}

pub(crate) async fn poll(
    store: &Store,
    transport: &Transport,
    c: &Connection,
    id: &str,
) -> Result<Authorization> {
    let key = store.key.as_deref().ok_or_else(ApiError::key_unavailable)?;
    let map = load_secrets(c, key, id)
        .await?
        .ok_or_else(ApiError::not_found)?;
    let Some(mut session) = parse_session(&map) else {
        return build_authorization(id, &map);
    };
    if session.status != "pending" {
        return build_authorization(id, &map);
    }
    let t = now();
    if t >= session.expires_at {
        session.status = "expired".to_owned();
        session.pin_id = None;
        session.error_code = None;
        return persist_session(c, key, id, &session.session_id.clone(), session, None).await;
    }
    if t < session.next_poll_at {
        return build_authorization(id, &map);
    }
    let Some(pin_id) = session.pin_id.clone() else {
        session.status = "failed".to_owned();
        session.error_code = Some("credentials_unreadable".to_owned());
        return persist_session(c, key, id, &session.session_id.clone(), session, None).await;
    };
    let client_id = client_identifier(key);
    let session_id = session.session_id.clone();
    let outcome = wire::poll(transport, &client_id, &pin_id).await;
    let now_after = now();
    let mut approved_token = None;
    match outcome {
        PollOutcome::Approved(issued) => {
            session.status = "approved".to_owned();
            session.pin_id = None;
            session.error_code = None;
            approved_token = Some(issued.access_token);
        }
        PollOutcome::Pending => {
            session.error_code = None;
            session.next_poll_at = now_after + session.interval_seconds;
        }
        PollOutcome::SlowDown => {
            session.interval_seconds = (session.interval_seconds + 5).min(60);
            session.next_poll_at = now_after + session.interval_seconds;
            session.error_code = Some("slow_down".to_owned());
        }
        PollOutcome::Denied => {
            session.status = "denied".to_owned();
            session.pin_id = None;
            session.error_code = None;
        }
        PollOutcome::Expired => {
            session.status = "expired".to_owned();
            session.pin_id = None;
            session.error_code = None;
        }
        PollOutcome::Failed(code) => {
            session.status = "failed".to_owned();
            session.pin_id = None;
            session.error_code = Some(code.to_owned());
        }
        PollOutcome::Unavailable(code) => {
            session.next_poll_at = now_after + session.interval_seconds;
            session.error_code = Some(code.to_owned());
        }
    }
    persist_session(c, key, id, &session_id, session, approved_token).await
}

async fn persist_session(
    c: &Connection,
    key: &CredentialKey,
    id: &str,
    expected_session_id: &str,
    session: PlexSession,
    approved_token: Option<String>,
) -> Result<Authorization> {
    let encoded = serde_json::to_string(&session).map_err(|_| ApiError::key_unavailable())?;
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await?;
    let mut map = load_secrets(&tx, key, id)
        .await?
        .ok_or_else(ApiError::not_found)?;
    // If the session was cancelled or replaced while polling, do not overwrite the newer state.
    if parse_session(&map).is_none_or(|current| current.session_id != expected_session_id) {
        tx.rollback().await?;
        return build_authorization(id, &map);
    }
    map.insert(INTERNAL_SESSION_KEY.to_owned(), encoded);
    if let Some(token) = approved_token {
        map.insert(INTERNAL_TOKEN_KEY.to_owned(), token);
        map.insert(INTERNAL_CONNECTED_AT_KEY.to_owned(), now().to_string());
    }
    save_secrets(&tx, key, id, &map).await?;
    tx.commit().await?;
    build_authorization(id, &map)
}

pub(crate) async fn cancel(store: &Store, c: &Connection, id: &str) -> Result<Authorization> {
    let key = store.key.as_deref().ok_or_else(ApiError::key_unavailable)?;
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await?;
    let mut map = load_secrets(&tx, key, id)
        .await?
        .ok_or_else(ApiError::not_found)?;
    map.remove(INTERNAL_SESSION_KEY);
    save_secrets(&tx, key, id, &map).await?;
    tx.commit().await?;
    build_authorization(id, &map)
}

pub(crate) async fn disconnect(store: &Store, c: &Connection, id: &str) -> Result<Authorization> {
    let key = store.key.as_deref().ok_or_else(ApiError::key_unavailable)?;
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await?;
    let mut map = load_secrets(&tx, key, id)
        .await?
        .ok_or_else(ApiError::not_found)?;
    map.remove(INTERNAL_SESSION_KEY);
    map.remove(INTERNAL_TOKEN_KEY);
    map.remove(INTERNAL_CONNECTED_AT_KEY);
    save_secrets(&tx, key, id, &map).await?;
    tx.commit().await?;
    build_authorization(id, &map)
}

/// Test-only helper to advance `next_poll_at` without touching sealed tokens directly.
#[doc(hidden)]
pub async fn force_poll_due_for_tests(
    db: &crate::db::Database,
    key: &CredentialKey,
    id: &str,
) -> Result<()> {
    let c = db.connect().await?;
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await?;
    let mut map = load_secrets(&tx, key, id)
        .await?
        .ok_or_else(ApiError::not_found)?;
    if let Some(mut session) = parse_session(&map) {
        session.next_poll_at = 0;
        map.insert(
            INTERNAL_SESSION_KEY.to_owned(),
            serde_json::to_string(&session).map_err(|_| ApiError::key_unavailable())?,
        );
        save_secrets(&tx, key, id, &map).await?;
    }
    tx.commit().await?;
    Ok(())
}
