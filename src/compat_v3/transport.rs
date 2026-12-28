//! Resolve wire IDs in the requesting domain. Native writers check the
//! captured revisions, sibling settings and live references under lock.
use super::*;
mod connection;
mod credentials;
pub(super) use credentials::{MASK, mask};
mod settings;
use crate::providers::{
    self as native,
    administration::{self as admin, ProviderKind as Kind},
};
use axum::{
    Extension,
    extract::{Path, RawQuery, State, rejection::JsonRejection},
    http::{HeaderMap, HeaderValue, Method, header::IF_MATCH},
};
use libsql::params;
use serde::Deserialize;
pub(super) use settings::{action, save, test};
use std::collections::BTreeMap;
use uuid::Uuid;

pub(super) const WRITES: [(&str, &str); 16] = [
    ("POST", "/api/v3/indexer/action/{name}"),
    ("POST", "/api/v3/downloadclient/action/{name}"),
    ("POST", "/api/v3/indexer"),
    ("POST", "/api/v3/downloadclient"),
    ("PUT", "/api/v3/indexer/{id}"),
    ("PUT", "/api/v3/downloadclient/{id}"),
    ("POST", "/api/v3/indexer/test"),
    ("POST", "/api/v3/downloadclient/test"),
    ("DELETE", "/api/v3/indexer/{id}"),
    ("DELETE", "/api/v3/downloadclient/{id}"),
    ("DELETE", "/api/v3/indexer/bulk"),
    ("DELETE", "/api/v3/downloadclient/bulk"),
    ("PUT", "/api/v3/indexer/bulk"),
    ("PUT", "/api/v3/downloadclient/bulk"),
    ("POST", "/api/v3/indexer/testall"),
    ("POST", "/api/v3/downloadclient/testall"),
];
pub(super) fn write_only(path: &str) -> bool {
    WRITES.iter().any(|(_, p)| {
        *p == path
            && (p.ends_with("/bulk")
                || p.ends_with("/testall")
                || p.ends_with("/test")
                || p.ends_with("/action/{name}"))
    })
}
fn invalid() -> Failure {
    Failure(StatusCode::BAD_REQUEST)
}
fn conflict() -> Failure {
    Failure(StatusCode::CONFLICT)
}
fn unavailable() -> Failure {
    Failure(StatusCode::SERVICE_UNAVAILABLE)
}
fn error(e: native::Error) -> Failure {
    match e {
        native::Error::Plain(status, ..) => Failure(status),
        native::Error::RateLimited(_) => Failure(StatusCode::TOO_MANY_REQUESTS),
    }
}
fn context(
    app: &Application,
    client: Option<Extension<native::RefreshClient>>,
) -> Result<State<native::Context>> {
    let Extension(client) = client.ok_or_else(unavailable)?;
    if !client.matches_database(&app.db) {
        return Err(unavailable());
    }
    Ok(State(client.mounted_context(app.domain)))
}

// Resolve only issued wire IDs, then capture native revisions in the same
// snapshot. Native mutations check them again inside their write transaction.
pub(super) async fn select(
    app: &Application,
    kind: Kind,
    ids: &[i32],
) -> Result<admin::ProviderSelection> {
    if ids.is_empty()
        || ids.len() > 100
        || ids.iter().any(|id| *id <= 0)
        || ids.iter().collect::<std::collections::BTreeSet<_>>().len() != ids.len()
    {
        return Err(invalid());
    }
    let c = app.db.connect().await?;
    let tx = c.transaction().await?;
    let mut rows=tx.query("SELECT p.id,p.revision
 FROM providers p JOIN provider_scopes s ON s.provider_id=p.id JOIN provider_implementations i ON i.implementation=p.implementation
 WHERE s.media_type=? AND i.kind=? LIMIT ?",params![app.media(),kind.database(),(providers::MAX_PROVIDERS+1) as i64]).await?;
    let mut pool = BTreeMap::new();
    while let Some(row) = rows.next().await? {
        if pool.len() >= providers::MAX_PROVIDERS {
            return Err(unavailable());
        }
        let id = Uuid::parse_str(&row.get::<String>(0)?).map_err(|_| unavailable())?;
        pool.insert(
            ids::digest(&id)?,
            admin::ProviderSelectionItem {
                id,
                revision: row.get(1)?,
            },
        );
    }
    drop(rows);
    let mut items = Vec::new();
    for id in ids {
        let hash=tx.query("SELECT identity_hash FROM v3_wire_ids WHERE media_type=? AND resource='provider' AND id=?",params![app.media(),i64::from(*id)]).await?.next().await?.ok_or_else(missing)?.get::<String>(0)?;
        items.push(pool.remove(&hash).ok_or_else(missing)?);
    }
    tx.commit().await?;
    Ok(admin::ProviderSelection {
        media_type: app.domain,
        kind,
        items,
    })
}

// A reference may point to a provider shared with the other application.
pub(super) async fn reference(
    app: &Application,
    kind: Kind,
    id: i32,
) -> Result<admin::ProviderSelectionItem> {
    select(app, kind, &[id])
        .await?
        .items
        .pop()
        .ok_or_else(missing)
}

// The same physical provider has a different wire ID on each mount.
pub(super) fn etag(id: i32, owner: Uuid, revision: i64) -> Result<HeaderValue> {
    format!(r#""{}""#, ids::digest(&(id, owner, revision))?)
        .parse()
        .map_err(|_| unavailable())
}

fn if_match(headers: &HeaderMap, id: i32, owner: Uuid, revision: i64) -> Result<()> {
    let mut values = headers.get_all(IF_MATCH).iter();
    if let Some(value) = values.next()
        && (values.next().is_some() || (value != "*" && value != etag(id, owner, revision)?))
    {
        return Err(Failure(StatusCode::PRECONDITION_FAILED));
    }
    Ok(())
}

pub(super) async fn remove(
    State(app): State<Application>,
    Extension(kind): Extension<Kind>,
    client: Option<Extension<native::RefreshClient>>,
    Path(raw): Path<String>,
    query: RawQuery,
    headers: HeaderMap,
) -> Result {
    providers::no_parameters(query)?;
    let id = parse_id(&raw)?;
    let selection = select(&app, kind, &[id]).await?;
    let item = selection.items.first().ok_or_else(missing)?;
    if_match(&headers, id, item.id, item.revision)?;
    admin::delete(context(&app, client)?, Ok(Json(selection)))
        .await
        .map_err(error)?;
    Ok(Json(json!({})))
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Bulk {
    #[serde(flatten)]
    preferences: native::TransportPreferences,
    ids: Vec<i32>,
    enable: Option<bool>,
    priority: Option<u8>,
    tags: Option<Vec<i64>>,
    apply_tags: Option<crate::tags::Mode>,
    enable_rss: Option<bool>,
    enable_automatic_search: Option<bool>,
    enable_interactive_search: Option<bool>,
}
pub(super) async fn bulk(
    State(app): State<Application>,
    Extension(kind): Extension<Kind>,
    client: Option<Extension<native::RefreshClient>>,
    method: Method,
    query: RawQuery,
    input: std::result::Result<Json<Bulk>, JsonRejection>,
) -> Result<Response> {
    providers::no_parameters(query)?;
    let Json(body) = input.map_err(|_| invalid())?;
    body.preferences.validate(app.domain, kind).map_err(error)?;
    let flags = admin::IndexerFlags {
        rss: body.enable_rss,
        automatic: body.enable_automatic_search,
        interactive: body.enable_interactive_search,
    };
    if body.priority.is_some_and(|p| !(1..=50).contains(&p))
        || (body.tags.is_none() && body.apply_tags.is_some())
        || (kind == Kind::Indexer && body.enable.is_some())
        || (kind == Kind::DownloadClient && !flags.is_empty())
    {
        return Err(invalid());
    }
    let selection = select(&app, kind, &body.ids).await?;
    let state = context(&app, client)?;
    if method == Method::DELETE {
        if body.enable.is_some()
            || body.priority.is_some()
            || body.tags.is_some()
            || !flags.is_empty()
            || body.preferences != native::TransportPreferences::default()
        {
            return Err(invalid());
        }
        admin::delete(state, Ok(Json(selection)))
            .await
            .map_err(error)?;
        return Ok(Json(json!({})).into_response());
    }
    let changes = admin::ProviderChanges {
        enabled: body.enable,
        priority: body.priority,
        tags: body.tags.map(|ids| crate::tags::Assignment {
            mode: body.apply_tags.unwrap_or(crate::tags::Mode::Add),
            ids,
        }),
    };
    let _ = admin::update_selected(
        state.0,
        admin::ProviderBulkUpdate { selection, changes },
        flags,
        body.preferences,
    )
    .await
    .map_err(error)?;
    let (_, Json(Value::Array(mut rows))) = providers::records(&app, kind, None).await? else {
        return Err(unavailable());
    };
    rows.retain(|row| body.ids.iter().any(|id| row["id"] == *id));
    Ok((providers::bulk_status(&app), Json(rows)).into_response())
}
const TEST_WARNING: &str =
    "Check client version, history retention or queue settings before saving";

pub(super) async fn test_all(
    State(app): State<Application>,
    Extension(kind): Extension<Kind>,
    client: Option<Extension<native::RefreshClient>>,
    query: RawQuery,
) -> Result<Response> {
    providers::no_parameters(query)?;
    let filter = admin::ProviderFilter {
        kind,
        media_type: app.domain,
    };
    let Json(result) = admin::test_all(context(&app, client)?, Ok(Json(filter)))
        .await
        .map_err(error)?;
    let hashes = result
        .items
        .iter()
        .map(|item| ids::digest(&item.provider_id))
        .collect::<Result<Vec<_>>>()?;
    let ids = ids::resolve(&app, ids::Resource::Provider, &hashes).await?;
    let mut status = StatusCode::OK;
    let mut rows = Vec::new();
    for (item, id) in result.items.into_iter().zip(ids) {
        let valid = matches!(item.outcome, admin::ProviderBatchOutcome::Success { .. });
        let mut failures = vec![];
        if !valid {
            status = StatusCode::BAD_REQUEST;
            let warning = matches!(&item.outcome, admin::ProviderBatchOutcome::Failure{code,..} if code == "provider_test_warning");
            failures.push(json!({"errorMessage":if warning {TEST_WARNING} else {"Provider test failed"},"isWarning":warning}));
        }
        rows.push(json!({"id":id,"isValid":valid,"validationFailures":failures}));
    }
    Ok((status, Json(rows)).into_response())
}
