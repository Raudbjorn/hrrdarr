//! Notifications (Sonarr "Connections"): registry, durable event outbox, dispatcher and
//! provider implementations. See `docs/notifications.md` for the contract and its limits.
pub mod api;
pub mod authorization;
pub mod catalog;
pub mod dispatcher;
pub mod error;
pub mod events;
pub mod model;
pub mod plex_auth;
pub mod script;
pub mod store;
pub mod transport;
pub mod x_auth;

use crate::{db::Database, providers::CredentialKey};
use std::sync::Arc;

/// Registry and test routes only; delivery runs in [`start`]. `script_allowlist` is the parsed
/// [`script::ALLOWED_SCRIPT_PATHS_ENV`] value; empty refuses every custom script.
pub fn router(
    db: Arc<Database>,
    key: Option<Arc<CredentialKey>>,
    script_allowlist: Vec<String>,
) -> axum::Router {
    api::router(Arc::new(dispatcher::Dispatcher::new_with_script_allowlist(
        db,
        key,
        transport::Transport::new().expect("static HTTP client configuration"),
        script_allowlist,
    )))
}

/// Starts the outbox worker. Every server process may run one: fan-out is idempotent and a
/// delivery is claimed under a lease, so processes that share a database do not duplicate a send.
/// A process whose `script_allowlist` lacks a custom script's path holds that delivery for one
/// that lists it.
pub fn start(
    db: Arc<Database>,
    key: Option<Arc<CredentialKey>>,
    script_allowlist: Vec<String>,
) -> dispatcher::Handle {
    dispatcher::start(dispatcher::Dispatcher::new_with_script_allowlist(
        db,
        key,
        transport::Transport::new().expect("static HTTP client configuration"),
        script_allowlist,
    ))
}
