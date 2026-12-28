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
use serde_json::{Value, json};
use std::{sync::Arc, time::Duration};

mod activity;
mod catalog;
mod config;
mod decision;
mod diagnostics;
mod exclusions;
mod formats;
mod ids;
mod library;
mod mappings;
mod preferences;
mod providers;
mod releases;
mod system;
mod tag_details;
mod transport;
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
#[derive(Debug)]
enum Failure {
    Failure(StatusCode),
    Busy,
    Field(&'static str, String, &'static str),
    Detail(StatusCode, &'static str, String),
}
use self::Failure::*;
type Result<T = Json<Value>> = std::result::Result<T, Failure>;
impl From<libsql::Error> for Failure {
    fn from(error: libsql::Error) -> Self {
        if crate::db::is_busy(&error) {
            return Busy;
        }
        Failure(StatusCode::SERVICE_UNAVAILABLE)
    }
}
impl IntoResponse for Failure {
    fn into_response(self) -> Response {
        let status = match self {
            Busy => {
                return (
                    StatusCode::SERVICE_UNAVAILABLE,
                    [(axum::http::header::RETRY_AFTER, "1")],
                    Json(json!({"message":"Database is busy. Try again shortly."})),
                )
                    .into_response();
            }
            Failure(status) => status,
            Self::Detail(status, code, message) => {
                return (status, Json(json!({"message":message,"errorCode":code}))).into_response();
            }
            Self::Field(code, message, property) => {
                let body = json!([{
                    "propertyName":property, "errorCode":code, "errorMessage":message,
                    "isWarning":false, "severity":"error"
                }]);
                return (StatusCode::BAD_REQUEST, Json(body)).into_response();
            }
        };
        let message = match status {
            StatusCode::BAD_REQUEST => "Invalid request",
            StatusCode::NOT_FOUND => "Resource not found",
            StatusCode::PAYLOAD_TOO_LARGE => {
                "The request or its result exceeds the size limit; narrow the selection"
            }
            _ => "Unable to read this resource",
        };
        (status, Json(json!({"message":message}))).into_response()
    }
}
fn parse_id(raw: &str) -> Result<i32> {
    raw.parse::<i32>()
        .map_err(|_| Failure(StatusCode::BAD_REQUEST))
}
fn wire_id(value: i64) -> Result<i32> {
    i32::try_from(value).map_err(|_| Failure(StatusCode::SERVICE_UNAVAILABLE))
}
fn missing() -> Failure {
    Failure(StatusCode::NOT_FOUND)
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
        .map_err(Failure)
}

// Only handlers validating their own selectors may receive a query string.
async fn boundary(request: Request, next: Next) -> Response {
    let path = request.uri().path();
    if !library::accepts_query(path)
        && !activity::accepts_query(path)
        && !calendar_paths(MediaDomain::Tv).contains(&path)
        && !calendar_paths(MediaDomain::Movies).contains(&path)
        && !decision::accepts_query(path)
        && path != "/api/v3/log"
        && !path.starts_with("/api/v3/log/file/")
        && path != "/api/v3/importlist/movie"
        && path != "/api/v3/config/naming/examples"
        && !matches!(
            path,
            "/api/v3/importlistexclusion/paged" | "/api/v3/exclusions/paged"
        )
        && !providers::accepts_query(path)
        && request.uri().query().is_some_and(|q| !q.is_empty())
    {
        return Failure(StatusCode::BAD_REQUEST).into_response();
    }
    match tokio::time::timeout(Duration::from_secs(8), next.run(request)).await {
        Ok(response) => response,
        Err(_) => Failure(StatusCode::SERVICE_UNAVAILABLE).into_response(),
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

pub(crate) fn router_with_inventory(
    db: Arc<Database>,
    domain: MediaDomain,
) -> (Router, RoutePaths) {
    use axum::extract::DefaultBodyLimit;
    let [feed, alias] = calendar_paths(domain);
    let mut routes = vec![
        (feed, get(calendar_feed)),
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
    let paths: RoutePaths = Arc::new(
        routes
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
                matches!(domain, MediaDomain::Movies)
                    .then_some(("POST", "/api/v3/importlist/movie")),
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
            .collect(),
    );
    let mut app = Router::new()
        .route(alias, get(calendar_feed))
        .route(RESTART, post(crate::lifecycle::restart))
        .route(SHUTDOWN, post(crate::lifecycle::shutdown));
    // The literal movie endpoint must never bind to Sonarr's importlist/{id}.
    if domain == MediaDomain::Tv {
        app = app.route(
            "/api/v3/importlist/movie",
            axum::routing::any(|| async { StatusCode::NOT_FOUND }),
        );
    }
    for (path, handler) in routes {
        app = app.route(path, handler);
    }
    // Restore staging has its own streaming budget and can outlast the
    // ordinary eight-second V3 request timeout. Validate queries separately.
    let mounted = app
        .layer(middleware::from_fn(boundary))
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
