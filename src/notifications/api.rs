//! HTTP surface: `/api/v1/notifications` (the Sonarr "Connections" resource, domain-qualified).
use super::{
    dispatcher::{self, Dispatcher},
    error::{ApiError, Result},
    model::*,
    store::{self, Runtime},
};
use crate::api::MediaDomain;
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Path, Query, State, rejection::JsonRejection},
    http::StatusCode,
    routing::{delete, get, post},
};
use serde::Deserialize;
use std::{collections::BTreeSet, sync::Arc};
use uuid::Uuid;

const MAX_BODY_BYTES: usize = 64 * 1024;
const MAX_DELIVERIES: i64 = 200;

fn body<T>(v: std::result::Result<Json<T>, JsonRejection>) -> Result<T> {
    v.map(|j| j.0)
        .map_err(|_| ApiError::invalid("Expected a valid notification JSON object"))
}

pub fn router(dispatcher: Arc<Dispatcher>) -> Router {
    Router::new()
        .route("/api/v1/notifications", get(list).post(create))
        .route("/api/v1/notifications/schema", get(schema))
        .route("/api/v1/notifications/test", post(test_draft))
        .route("/api/v1/notifications/testall", post(test_all))
        .route("/api/v1/notifications/deliveries", get(deliveries))
        .route(
            "/api/v1/notifications/{id}",
            get(detail).put(update).delete(remove),
        )
        .route("/api/v1/notifications/{id}/test", post(test_saved))
        .route(
            "/api/v1/notifications/{id}/authorization",
            get(authorization_status)
                .post(authorization_start)
                .delete(authorization_disconnect),
        )
        .route(
            "/api/v1/notifications/{id}/authorization/poll",
            post(authorization_poll),
        )
        .route(
            "/api/v1/notifications/{id}/authorization/session",
            delete(authorization_cancel),
        )
        .route(
            "/api/v1/notifications/authorization/complete",
            post(authorization_complete),
        )
        .layer(DefaultBodyLimit::max(MAX_BODY_BYTES))
        .with_state(dispatcher)
}

type State_ = State<Arc<Dispatcher>>;

async fn list(State(d): State_) -> Result<Json<NotificationList>> {
    let mut items = Vec::new();
    let c = d.store.db.connect().await?;
    for notification in d.store.list().await? {
        let mut n = d.describe_script(notification).await;
        if !n.enabled || n.script_warning.as_deref() == Some("script_not_allowed") {
            let mut rows = c.query(
                "SELECT count(*), min(created_at) FROM notification_deliveries WHERE notification_id=? AND state='pending'",
                [n.id.to_string()],
            ).await?;
            if let Some(row) = rows.next().await? {
                n.held_count = Some(row.get(0)?);
                n.oldest_held_at = row.get(1)?;
            }
        }
        items.push(n);
    }
    Ok(Json(NotificationList { items }))
}
async fn schema() -> Json<ImplementationList> {
    Json(ImplementationList {
        items: super::catalog::schemas(),
    })
}
async fn detail(State(d): State_, Path(id): Path<String>) -> Result<Json<Notification>> {
    Ok(Json(d.describe_script(d.store.get(&id).await?).await))
}
async fn create(
    State(d): State_,
    input: std::result::Result<Json<NotificationInput>, JsonRejection>,
) -> Result<(StatusCode, Json<Notification>)> {
    Ok((
        StatusCode::CREATED,
        Json(
            d.describe_script(d.store.create(&body(input)?).await?)
                .await,
        ),
    ))
}
async fn update(
    State(d): State_,
    Path(id): Path<String>,
    input: std::result::Result<Json<NotificationInput>, JsonRejection>,
) -> Result<Json<Notification>> {
    Ok(Json(
        d.describe_script(d.store.update(&id, &body(input)?).await?)
            .await,
    ))
}
async fn remove(State(d): State_, Path(id): Path<String>) -> Result<StatusCode> {
    d.store.delete(&id).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn authorization_status(
    State(d): State_,
    Path(id): Path<String>,
) -> Result<Json<Authorization>> {
    Ok(Json(super::authorization::status(&d.store, &id).await?))
}
/// Starts an authorization: a Trakt device code (one request to Trakt), or an X authorization
/// address (nothing is sent to X); `201` with what to show.
async fn authorization_start(
    State(d): State_,
    Path(id): Path<String>,
) -> Result<(StatusCode, Json<Authorization>)> {
    Ok((
        StatusCode::CREATED,
        Json(super::authorization::start(&d.store, &d.transport, &id).await?),
    ))
}
/// Polls Trakt at most once per interval it asked for; earlier calls, and X sessions, only report.
async fn authorization_poll(
    State(d): State_,
    Path(id): Path<String>,
) -> Result<Json<Authorization>> {
    Ok(Json(
        super::authorization::poll(&d.store, &d.transport, &id).await?,
    ))
}
/// The X redirect's answer, relayed by the settings UI: X sends the browser back without this
/// server's session cookie (it is `SameSite=Strict`), so the page the user returns to posts the
/// `state` and `code` here from the authenticated UI. The state alone selects the notification.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AuthorizationAnswer {
    state: String,
    code: String,
}
async fn authorization_complete(
    State(d): State_,
    input: std::result::Result<Json<AuthorizationAnswer>, JsonRejection>,
) -> Result<impl axum::response::IntoResponse> {
    let answer = body(input)?;
    let status =
        super::authorization::complete(&d.store, &d.transport, &answer.state, &answer.code).await?;
    Ok((
        [(axum::http::header::CACHE_CONTROL, "no-store")],
        Json(status),
    ))
}
async fn authorization_cancel(
    State(d): State_,
    Path(id): Path<String>,
) -> Result<Json<Authorization>> {
    Ok(Json(super::authorization::cancel(&d.store, &id).await?))
}
async fn authorization_disconnect(
    State(d): State_,
    Path(id): Path<String>,
) -> Result<Json<Authorization>> {
    Ok(Json(super::authorization::disconnect(&d.store, &id).await?))
}

async fn test_saved(State(d): State_, Path(id): Path<String>) -> Result<Json<TestResult>> {
    let id =
        Uuid::parse_str(&id).map_err(|_| ApiError::invalid("Notification ID must be a UUID"))?;
    let c = d.store.db.connect().await?;
    let rt = d
        .store
        .runtime(&c, &id.to_string())
        .await?
        .ok_or_else(ApiError::not_found)?;
    Ok(Json(run_test(&d, &rt).await))
}

async fn run_test(d: &Dispatcher, rt: &Runtime) -> TestResult {
    TestResult {
        id: Some(rt.notification.id).filter(|i| !i.is_nil()),
        name: rt.notification.name.clone(),
        results: d.test(rt).await,
    }
}

pub(crate) async fn test_draft(
    State(d): State_,
    input: std::result::Result<Json<TestInput>, JsonRejection>,
) -> Result<Json<TestResult>> {
    let input = body(input)?;
    let c = d.store.db.connect().await?;
    let (mut secrets, stored, id, previous) = match input.existing_id {
        Some(id) => {
            let rt = d
                .store
                .runtime(&c, &id.to_string())
                .await?
                .ok_or_else(ApiError::not_found)?;
            if input
                .draft
                .revision
                .is_some_and(|rev| rev != rt.notification.revision)
            {
                return Err(ApiError::new(
                    StatusCode::CONFLICT,
                    "notification_changed",
                    "Notification changed",
                ));
            }
            if rt.notification.implementation != input.draft.implementation {
                return Err(ApiError::invalid(
                    "The implementation of a notification cannot change",
                ));
            }
            let names: BTreeSet<String> = rt.secrets.keys().cloned().collect();
            (rt.secrets, names, id, Some(rt.notification.settings))
        }
        None => (Default::default(), BTreeSet::new(), Uuid::nil(), None),
    };
    let v = store::validate(&input.draft, &stored)?;
    if let Some(previous) = &previous {
        store::check_destination(&v, previous)?;
        if v.implementation == "plex" && previous.get("url") != v.settings.get("url") {
            secrets.clear();
        }
    }
    for (name, change) in &v.secret_changes {
        match change {
            Some(value) => {
                secrets.insert(name.clone(), value.clone());
            }
            None => {
                secrets.remove(name);
            }
        }
    }
    // A draft that edits the application, a setting its grant depends on (X's delivery mode) or
    // its static token is tested with what it would send once saved: a saved change of either
    // ends the account connection, so no connection token.
    let grant_setting_changed = previous.as_ref().is_some_and(|previous| {
        super::authorization::grant_settings(v.implementation)
            .iter()
            .any(|name| previous.get(*name) != v.settings.get(*name))
    });
    let id = if grant_setting_changed
        || v.secret_changes.keys().any(|name| {
            name == "access_token"
                || (v.implementation == "plex" && name == "auth_token")
                || super::authorization::APP_SECRETS.contains(&name.as_str())
        }) {
        Uuid::nil()
    } else {
        id
    };
    let rt = Runtime {
        notification: Notification {
            id,
            name: v.name.clone(),
            implementation: v.implementation.to_owned(),
            enabled: v.enabled,
            revision: 0,
            settings: v.settings.clone(),
            secrets_configured: secrets.keys().cloned().collect(),
            tv: v.tv.clone(),
            movies: v.movies.clone(),
            authorization: None,
            script_warning: None,
            held_count: None,
            oldest_held_at: None,
            created_at: 0,
            updated_at: 0,
        },
        secrets,
    };
    Ok(Json(run_test(&d, &rt).await))
}

/// Tests every enabled notification concurrently (bounded by the dispatcher's test slots) within
/// one overall deadline, so the request ends before the client gives up. A notification that has
/// not finished by then reports `timeout`; its send may still have been delivered.
async fn test_all(State(d): State_) -> Result<Json<TestAllResult>> {
    let deadline = tokio::time::Instant::now() + dispatcher::TEST_ALL_DEADLINE;
    let c = d.store.db.connect().await?;
    let enabled: Vec<Notification> = d
        .store
        .list()
        .await?
        .into_iter()
        .filter(|n| n.enabled)
        .collect();
    let mut items: Vec<TestResult> = enabled
        .iter()
        .map(|n| TestResult {
            id: Some(n.id),
            name: n.name.clone(),
            results: dispatcher::failed_notification_tests(n, "timeout"),
        })
        .collect();
    let mut tasks = tokio::task::JoinSet::new();
    for (index, n) in enabled.iter().enumerate() {
        match d.store.runtime(&c, &n.id.to_string()).await {
            Ok(Some(rt)) => {
                let d = d.clone();
                tasks.spawn(async move { (index, d.test_until(&rt, deadline).await) });
            }
            _ => {
                items[index].results =
                    dispatcher::failed_notification_tests(n, "credentials_unavailable")
            }
        }
    }
    // Each task stops itself at the deadline; a task that panicked keeps its timeout entry.
    while let Some(joined) = tasks.join_next().await {
        if let Ok((index, results)) = joined {
            items[index].results = results;
        }
    }
    Ok(Json(TestAllResult { items }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DeliveryQuery {
    limit: Option<i64>,
}
async fn deliveries(
    State(d): State_,
    Query(q): Query<DeliveryQuery>,
) -> Result<Json<DeliveryList>> {
    let limit = q.limit.unwrap_or(50);
    if !(1..=MAX_DELIVERIES).contains(&limit) {
        return Err(ApiError::invalid("limit must be between 1 and 200"));
    }
    let c = d.store.db.connect().await?;
    let mut rows = c
        .query(
            &format!("SELECT d.id,d.event_sequence,d.notification_id,{},d.media_type,d.state,d.attempts,d.next_attempt_at,d.last_error,d.created_at,d.completed_at FROM notification_deliveries d JOIN notification_events e ON e.sequence=d.event_sequence ORDER BY d.id DESC LIMIT ?",super::events::completion::EVENT_KIND_SQL),
            [limit],
        )
        .await?;
    let mut items = Vec::new();
    while let Some(r) = rows.next().await? {
        items.push(Delivery {
            id: r.get(0)?,
            event_sequence: r.get(1)?,
            notification_id: Uuid::parse_str(&r.get::<String>(2)?).unwrap_or_default(),
            event_kind: r.get(3)?,
            media_type: MediaDomain::parse(&r.get::<String>(4)?).ok(),
            state: r.get(5)?,
            attempts: r.get(6)?,
            next_attempt_at: r.get(7)?,
            last_error: r.get(8)?,
            created_at: r.get(9)?,
            completed_at: r.get(10)?,
        });
    }
    Ok(Json(DeliveryList { items }))
}
