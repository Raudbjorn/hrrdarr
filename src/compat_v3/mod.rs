//! Application-specific client contracts. Mount inside the authenticated router,
//! separately under /sonarr and /radarr. The caller fixes the media domain.
use crate::{api::MediaDomain, db::Database};
use axum::{
    Json, Router,
    extract::Request,
    http::StatusCode,
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use failure::Failure;
use serde_json::{Value, json};
use std::{sync::Arc, time::Duration};

mod activity;
mod auto_tags;
mod catalog;
mod config;
mod decision;
mod diagnostics;
mod exclusions;
mod failure;
mod formats;
mod ids;
mod library;
mod mappings;
mod preferences;
mod providers;
mod query;
mod release_facts;
mod releases;
mod signalr;
mod spelling;
mod system;
mod tag_details;
mod transport;
pub(crate) use activity::sentence;
pub use spelling::any_case;
pub(crate) use spelling::signalr_case;
pub(crate) use system::{instance_ping, reported_version};

#[derive(Clone)]
struct Application {
    db: Arc<Database>,
    domain: MediaDomain,
    paths: RoutePaths,
    started: chrono::DateTime<chrono::Utc>,
}
impl Application {
    fn media(&self) -> &'static str {
        match self.domain {
            MediaDomain::Tv => "tv",
            MediaDomain::Movies => "movies",
        }
    }
    fn application_path(&self) -> &'static str {
        if self.is_tv() { "/sonarr" } else { "/radarr" }
    }
    fn prefix(&self) -> String {
        let base = self.db.url_base.get().map_or("", String::as_str);
        format!("{base}{}", self.application_path())
    }
    fn is_tv(&self) -> bool {
        self.domain == MediaDomain::Tv
    }
}
type Result<T = Json<Value>> = std::result::Result<T, Failure>;
fn parse_id(raw: &str) -> Result<i32> {
    raw.parse::<i32>()
        .map_err(|_| Failure::new(StatusCode::BAD_REQUEST))
}
fn wire_id(value: i64) -> Result<i32> {
    i32::try_from(value).map_err(|_| Failure::new(StatusCode::SERVICE_UNAVAILABLE))
}
fn missing() -> Failure {
    Failure::new(StatusCode::NOT_FOUND)
}

// The pinned clients publish title-case filenames. Keep the lower-case link
// usable without double-counting the same subscription in route diagnostics.
pub(crate) fn calendar_paths(domain: MediaDomain) -> [&'static str; 2] {
    match domain {
        MediaDomain::Tv => [
            "/feed/v3/calendar/Sonarr.ics",
            "/feed/v3/calendar/sonarr.ics",
        ],
        MediaDomain::Movies => [
            "/feed/v3/calendar/Radarr.ics",
            "/feed/v3/calendar/radarr.ics",
        ],
    }
}

async fn calendar_feed(
    axum::extract::State(app): axum::extract::State<Application>,
    axum::extract::RawQuery(raw): axum::extract::RawQuery,
) -> Result<Response> {
    crate::calendar::client_feed(&app.db, app.domain, raw.as_deref())
        .await
        .map_err(Failure::native)
}

// Only handlers validating their own selectors may receive a query string.
fn accepts_query(path: &str) -> bool {
    path.starts_with("/MediaCoverProxy/")
        || library::accepts_query(path)
        || activity::accepts_query(path)
        || calendar_paths(MediaDomain::Tv).contains(&path)
        || calendar_paths(MediaDomain::Movies).contains(&path)
        || decision::accepts_query(path)
        || path == "/api/v3/log"
        || path.starts_with("/api/v3/log/file/")
        || path.starts_with("/logfile/")
        || path.starts_with("/updatelogfile/")
        || path == "/api/v3/importlist/movie"
        || path == "/api/v3/config/naming/examples"
        || matches!(
            path,
            "/api/v3/importlistexclusion/paged" | "/api/v3/exclusions/paged"
        )
        || providers::accepts_query(path)
}
async fn boundary(domain: MediaDomain, mut request: Request, next: Next) -> Response {
    let path = request.uri().path().trim_end_matches('/').to_owned();
    let path = path.as_str();
    if let Err(failure) = query::normalize(&mut request, domain, accepts_query(path)) {
        return failure.into_response();
    }
    // Interactive search waits for the indexers, so it needs longer than a stored read. So does a
    // removal, which can move files to another disk.
    let limit = if path == "/api/v3/release" {
        releases::WAIT + Duration::from_secs(8)
    } else if request.method() == axum::http::Method::DELETE && library::removes_titles(path) {
        library::REMOVAL_WAIT
    } else {
        Duration::from_secs(8)
    };
    match tokio::time::timeout(limit, next.run(request)).await {
        Ok(response) => response,
        Err(_) => Failure::new(StatusCode::SERVICE_UNAVAILABLE).into_response(),
    }
}

/// Supply only the configured metadata client. Plain routers perform no
/// provider requests, including when the request contains a provider ID.
pub fn router_with_metadata(
    db: Arc<Database>,
    domain: MediaDomain,
    metadata: Arc<crate::metadata::MetadataClient>,
) -> Router {
    router(db, domain).layer(axum::Extension(metadata))
}

pub fn router(db: Arc<Database>, domain: MediaDomain) -> Router {
    router_with_inventory(db, domain).0
}

pub(crate) type RoutePaths = Arc<Vec<(&'static str, &'static str)>>;

// RestPutById accepts an omitted path segment. Re-route the original bytes so
// detail-specific validation, body limits and domain extensions still apply.
async fn body_update(mut detail: Router, collection: &'static str, request: Request) -> Response {
    use tower_service::Service;
    #[derive(serde::Deserialize)]
    struct Identity {
        id: i32,
    }
    let (mut parts, body) = request.into_parts();
    let Ok(bytes) = axum::body::to_bytes(body, 2 * 1024 * 1024).await else {
        return Failure::new(StatusCode::PAYLOAD_TOO_LARGE).into_response();
    };
    let Ok(Identity { id }) = serde_json::from_slice(&bytes) else {
        return Failure::new(StatusCode::BAD_REQUEST).into_response();
    };
    let query = parts.uri.query().map_or(String::new(), |q| format!("?{q}"));
    parts.uri = format!("{collection}/{id}{query}")
        .parse()
        .expect("valid request URI");
    detail
        .call(Request::from_parts(parts, axum::body::Body::from(bytes)))
        .await
        .unwrap()
}

pub(crate) fn router_with_inventory(
    db: Arc<Database>,
    domain: MediaDomain,
) -> (Router, RoutePaths) {
    use axum::extract::DefaultBodyLimit;
    let [feed, alias] = calendar_paths(domain);
    let mut routes = vec![
        (feed, get(calendar_feed)),
        ("/initialize.json", get(system::initialize)),
        ("/docs/v3/openapi.json", get(system::openapi)),
        (
            "/MediaCoverProxy/{id}/{filename}",
            get(library::covers::read),
        ),
        (
            "/api/v3/command",
            get(library::command::list)
                .post(library::command::start)
                .layer(DefaultBodyLimit::max(8192)),
        ),
        (
            "/api/v3/command/{id}",
            get(library::command::one).delete(library::command::cancel),
        ),
        (
            "/api/v3/autotagging",
            get(preferences::tags).post(preferences::save_tags),
        ),
        (
            "/api/v3/autotagging/{id}",
            get(preferences::tags)
                .put(preferences::save_tags)
                .delete(preferences::delete_tags),
        ),
        ("/api/v3/autotagging/schema", get(preferences::schema)),
        (
            "/api/v3/customfilter",
            get(preferences::filters).post(preferences::save_filter),
        ),
        (
            "/api/v3/customfilter/{id}",
            get(preferences::filters)
                .put(preferences::save_filter)
                .delete(preferences::delete_filter),
        ),
        ("/api", get(system::discovery)),
        ("/ping", get(system::ping)),
        ("/api/v3/system/status", get(system::status)),
        ("/api/v3/system/routes", get(system::routes)),
        ("/api/v3/system/routes/duplicate", get(system::duplicates)),
        ("/api/v3/health", get(system::health)),
        ("/api/v3/diskspace", get(system::disks)),
        (
            "/api/v3/rootfolder",
            get(system::roots).post(library::create_root),
        ),
        (
            "/api/v3/remotepathmapping",
            get(mappings::read).post(mappings::save),
        ),
        (
            "/api/v3/remotepathmapping/{id}",
            get(mappings::read)
                .put(mappings::save)
                .delete(mappings::remove),
        ),
        (
            "/api/v3/rootfolder/{id}",
            get(system::root).delete(library::delete_root),
        ),
        ("/api/v3/language", get(catalog::languages)),
        ("/api/v3/language/{id}", get(catalog::language)),
        ("/api/v3/tag", get(catalog::tags).post(catalog::create_tag)),
        ("/api/v3/tag/detail", get(tag_details::read)),
        ("/api/v3/tag/detail/{id}", get(tag_details::read)),
        (
            "/api/v3/tag/{id}",
            get(catalog::tag)
                .put(catalog::update_tag)
                .delete(catalog::delete_tag),
        ),
    ];
    if matches!(domain, MediaDomain::Movies) {
        routes.push((
            "/api/v3/importlist/movie",
            get(library::discovery::feed).post(library::discovery::add),
        ));
    }
    routes.extend(library::routes(domain));
    routes.extend(diagnostics::routes());
    routes.extend(exclusions::routes(domain));
    routes.extend(providers::routes(domain));
    routes.extend(config::routes(domain));
    routes.extend(activity::routes(domain));
    routes.extend(decision::routes());
    const ARCHIVE: &str = "/api/v3/system/backup/{id}";
    const RESTORE: &str = "/api/v3/system/backup/restore/{id}";
    const UPLOAD: &str = "/api/v3/system/backup/restore/upload";
    const RESTART: &str = "/api/v3/system/restart";
    const SHUTDOWN: &str = "/api/v3/system/shutdown";
    let mut inventory: Vec<_> = routes
        .iter()
        .filter(|(path, _)| {
            !activity::write_only(path)
                && !library::write_only(path)
                && !decision::write_only(path)
                && !transport::write_only(path)
                && !providers::write_only(path)
                && !exclusions::write_only(path)
        })
        .map(|(path, _)| ("GET", *path))
        .chain(
            matches!(domain, MediaDomain::Movies).then_some(("POST", "/api/v3/importlist/movie")),
        )
        .chain(activity::WRITES)
        .chain(library::writes(domain))
        .chain(decision::WRITES)
        .chain(transport::WRITES)
        .chain(providers::WRITES)
        .chain(exclusions::writes(domain))
        .chain([
            ("POST", "/api/v3/autotagging"),
            ("PUT", "/api/v3/autotagging/{id}"),
            ("DELETE", "/api/v3/autotagging/{id}"),
            ("POST", "/api/v3/tag"),
            ("PUT", "/api/v3/tag/{id}"),
            ("DELETE", "/api/v3/tag/{id}"),
            ("DELETE", ARCHIVE),
            ("POST", RESTORE),
            ("POST", UPLOAD),
            ("POST", RESTART),
            ("POST", SHUTDOWN),
            ("POST", "/api/v3/remotepathmapping"),
            ("PUT", "/api/v3/remotepathmapping/{id}"),
            ("DELETE", "/api/v3/remotepathmapping/{id}"),
            ("POST", "/api/v3/command"),
            ("DELETE", "/api/v3/command/{id}"),
            ("POST", "/api/v3/customfilter"),
            ("PUT", "/api/v3/customfilter/{id}"),
            ("DELETE", "/api/v3/customfilter/{id}"),
        ])
        .chain(config::writes(domain))
        .collect();
    let mut aliases = Vec::new();
    for &(method, path) in &inventory {
        if method != "PUT" {
            continue;
        }
        if let Some(collection) = path.strip_suffix("/{id}")
            && inventory.contains(&("GET", collection))
            && !inventory.contains(&("PUT", collection))
        {
            let (_, handler) = routes.iter().find(|(p, _)| *p == path).unwrap();
            let detail = Router::new().route(path, handler.clone());
            aliases.push((collection, detail));
        }
    }
    inventory.extend(aliases.iter().map(|(path, _)| ("PUT", *path)));
    let paths = Arc::new(inventory);
    let mut app = Router::new()
        .route(alias, get(calendar_feed))
        .route("/logfile/{filename}", get(diagnostics::app_text))
        .route("/logfile/{filename}/", get(diagnostics::app_text))
        .route("/updatelogfile/{filename}", get(diagnostics::update_text))
        .route("/updatelogfile/{filename}/", get(diagnostics::update_text))
        .route(
            RESTART,
            post(|control, query| async move {
                let (status, Json(restarting)) = crate::lifecycle::restart(control, query).await;
                (status, Json(json!({"restarting": restarting})))
            }),
        )
        .route(
            SHUTDOWN,
            post(|control, query| async move {
                let (status, Json(shutting_down)) =
                    crate::lifecycle::shutdown(control, query).await;
                (status, Json(json!({"shuttingDown": shutting_down})))
            }),
        );
    for (collection, detail) in aliases {
        app = app.route(
            collection,
            axum::routing::put(move |axum::extract::State(state), request: Request| {
                body_update(detail.with_state(state), collection, request)
            }),
        );
    }
    // The literal movie endpoint must never bind to Sonarr's importlist/{id}.
    if domain == MediaDomain::Tv {
        app = app.route(
            "/api/v3/importlist/movie",
            axum::routing::any(|| async { StatusCode::NOT_FOUND }),
        );
    }
    if domain == MediaDomain::Movies {
        app = app.route(
            "/MediaCover/{kind}/{id}/{cover}",
            get(library::covers::catalog),
        );
    }
    for (path, handler) in routes {
        // The reference routes also answer with a trailing slash, which Bazarr always sends.
        // Keep these real routes: the caller authenticates routes, not a fallback. They are
        // spellings of a published route, so the route inventory lists only that one.
        if let Some(cover) = path.strip_prefix("/api/v3/mediacover") {
            // Published cover links are relative to the application, in this case.
            app = app
                .route(&format!("/MediaCover{cover}"), handler.clone())
                .route(&format!("/api/v3/MediaCover{cover}"), handler.clone());
        }
        app = app
            .route(&format!("{path}/"), handler.clone())
            .route(path, handler);
    }
    // Restore staging has its own streaming budget and can outlast the
    // ordinary eight-second V3 request timeout. Validate queries separately.
    let mounted = app
        .layer(middleware::from_fn(move |request, next| {
            boundary(domain, request, next)
        }))
        .route("/signalr/messages/negotiate", post(signalr::negotiate))
        .route("/signalr/messages/negotiate/", post(signalr::negotiate))
        .route("/signalr/messages", get(signalr::connect))
        .route("/signalr/messages/", get(signalr::connect))
        .route(
            "/backup/{backup_type}/{name}",
            get(system::download_archive),
        )
        .route(
            "/backup/{backup_type}/{name}/",
            get(system::download_archive),
        )
        .route(ARCHIVE, axum::routing::delete(system::delete_archive))
        .route(RESTORE, post(system::restore_archive))
        .route(
            UPLOAD,
            post(system::restore_upload).layer(DefaultBodyLimit::max(system::FORM_LIMIT)),
        )
        .with_state(Application {
            db,
            domain,
            paths: paths.clone(),
            started: chrono::Utc::now(),
        });
    (mounted, paths)
}
