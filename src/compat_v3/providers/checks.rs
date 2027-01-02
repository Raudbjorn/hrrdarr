//! Only explicit test requests run provider tests. Use the host's bounded
//! native transport and never surface the remote response or delivery details.
use super::{edits::*, *};
use axum::Extension;
use notify::{dispatcher::Dispatcher, model::TestStatus};

#[derive(Clone, Copy)]
pub(super) enum Kind {
    List,
    Notification,
}
pub(super) type Service = Option<Extension<Arc<Dispatcher>>>;
pub(super) fn service(app: &Application, service: Service) -> Result<Arc<Dispatcher>> {
    let Extension(d) = service.ok_or_else(unavailable)?;
    if !Arc::ptr_eq(&d.store.db, &app.db) {
        return Err(unavailable());
    }
    Ok(d)
}

async fn check(app: &Application, kind: Kind, d: &Arc<Dispatcher>, input: Resource) -> Result<()> {
    let id = input.id.filter(|n| *n != 0);
    match kind {
        Kind::Notification => {
            let old = if let Some(id) = id {
                Some(notification::lookup(app, &d.store, id).await?)
            } else {
                None
            };
            let mut draft = notification::draft(app, input, old.as_ref(), d.script_allowlist())?;
            // Isolate test delivery to the mounted domain so shared connections
            // never emit synthetic test messages into the opposite library.
            if app.is_tv() {
                draft.movies = None;
            } else {
                draft.tv = None;
            }
            let req = notify::model::TestInput {
                draft,
                existing_id: old.map(|v| v.id),
            };
            let Json(report) = notify::api::test_draft(State(d.clone()), Ok(Json(req)))
                .await
                .map_err(Failure::native)?;
            if !matches!(report.results.as_slice(),[result] if result.media_type==app.domain && matches!(result.status,TestStatus::Delivered))
            {
                return Err(invalid());
            }
        }
        Kind::List => {
            let store = Arc::new(lists::store::Store {
                db: app.db.clone(),
                key: d.store.key.clone(),
            });
            let old = if let Some(id) = id {
                Some(list::owned(app, &store, id).await?)
            } else {
                None
            };
            let draft = list::draft(app, input, old.as_ref()).await?;
            let runtime = store
                .draft_runtime(&draft, old.map(|l| l.id))
                .await
                .map_err(Failure::native)?;
            lists::authorization::fetch(&store, &d.transport, &runtime)
                .await
                .map_err(Failure::native)?
                .map_err(|_| invalid())?;
        }
    }
    Ok(())
}
pub(super) async fn test(
    State(app): State<Application>,
    Extension(kind): Extension<Kind>,
    dispatcher: Service,
    query: RawQuery,
    input: Input,
) -> Result<Response> {
    operation_flag(query, "forceTest")?;
    let input = body(input)?;
    let d = service(&app, dispatcher)?;
    check(&app, kind, &d, input).await?;
    Ok(tested(&app))
}
pub(super) async fn all(
    State(app): State<Application>,
    Extension(kind): Extension<Kind>,
    dispatcher: Service,
    query: RawQuery,
) -> Result<Response> {
    no_parameters(query)?;
    let d = service(&app, dispatcher)?;
    let Json(items) = match kind {
        Kind::Notification => notifications(State(app.clone()), None, RawQuery(None)).await?,
        Kind::List => import_lists(State(app.clone()), None, RawQuery(None)).await?,
    };
    let mut enabled = std::collections::BTreeSet::new();
    match kind {
        Kind::Notification => {
            for n in d.store.list().await.map_err(Failure::native)? {
                if n.enabled {
                    enabled.insert(ids::digest(&("notification", n.id))?);
                }
            }
        }
        Kind::List => {
            let store = lists::store::Store {
                db: app.db.clone(),
                key: d.store.key.clone(),
            };
            for list in store.list().await.map_err(Failure::native)? {
                if list.enabled {
                    enabled.insert(ids::digest(&("importlist", list.id))?);
                }
            }
        }
    }
    let mut status = StatusCode::OK;
    let mut rows = Vec::new();
    for item in items.as_array().ok_or_else(unavailable)? {
        let input: Resource = serde_json::from_value(item.clone()).map_err(|_| unavailable())?;
        let id = input.id.ok_or_else(unavailable)?;
        if !enabled.contains(&hash(&app, id).await?) {
            continue;
        }
        let valid = check(&app, kind, &d, input).await.is_ok();
        let mut failures = Vec::new();
        if !valid {
            status = StatusCode::BAD_REQUEST;
            failures.push(json!({"errorMessage":"Provider test failed or unsupported"}))
        }
        rows.push(json!({"id":id,"isValid":valid,"validationFailures":failures}));
    }
    Ok((status, Json(rows)).into_response())
}
