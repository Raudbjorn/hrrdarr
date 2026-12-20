//! The operator sees method/template pairs from this host. This is independent
//! of traffic, so identifiers, query strings and headers never enter the list.
use crate::{api::MediaDomain, v3};
use axum::{
    Extension, Router,
    extract::{MatchedPath, Request},
    http::{StatusCode, header::ALLOW},
    middleware::{self, Next},
    response::{IntoResponse, Response},
};
use std::{collections::BTreeMap, sync::Arc};
use tokio::sync::OnceCell;
use tower_service::Service;

// Axum exposes no path iterator. These are candidates only: a reduced router
// must never advertise a missing path, or a method it does not actually serve.
// Refresh templates with python3 tools/native_routes.py after changing routes.
const NATIVE: &str = include_str!("native_routes.txt");

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, serde::Serialize, ts_rs::TS)]
struct SystemRoute {
    method: String,
    path: String,
}

#[derive(Clone, serde::Serialize, ts_rs::TS)]
struct DuplicateRoute {
    method: String,
    path: String,
    count: u32,
}

#[derive(Clone, serde::Serialize, ts_rs::TS)]
pub(super) struct SystemRoutes {
    items: Vec<SystemRoute>,
    duplicates: Vec<DuplicateRoute>,
}

#[derive(Clone)]
pub(super) struct MountedRoutes {
    app: Router,
    tv: v3::RoutePaths,
    movies: v3::RoutePaths,
    cached: Arc<OnceCell<SystemRoutes>>,
}

pub(crate) fn with_route_inventory(
    app: Router,
    tv: v3::RoutePaths,
    movies: v3::RoutePaths,
) -> Router {
    let mounted = MountedRoutes {
        app: app.clone(),
        tv,
        movies,
        cached: Arc::default(),
    };
    app.layer(Extension(mounted))
}

// This terminal layer never calls the inner service, including catch-all
// fallbacks. Axum adds Allow after this layer for an unmatched method.
async fn matched(path: Option<MatchedPath>, _: Request, _: Next) -> Response {
    let mut response = StatusCode::NO_CONTENT.into_response();
    if let Some(path) = path {
        response.extensions_mut().insert(path);
    }
    response
}

async fn native_methods(app: &Router, templates: &[&str]) -> Vec<SystemRoute> {
    let mut probe = app.clone().layer(middleware::from_fn(matched));
    let mut rows = Vec::new();
    for path in templates {
        let uri = path
            .split('/')
            .map(|part| {
                if part.starts_with('{') {
                    "__template__"
                } else {
                    part
                }
            })
            .collect::<Vec<_>>()
            .join("/");
        let request = Request::builder()
            // A private method avoids selecting a registered OPTIONS handler,
            // which would suppress Axum's automatic Allow header.
            .method("INVENTORY")
            .uri(uri)
            .body(axum::body::Body::empty())
            .expect("static route template");
        let Ok(response) = probe.call(request).await;
        if response
            .extensions()
            .get::<MatchedPath>()
            .map(MatchedPath::as_str)
            != Some(*path)
        {
            continue;
        }
        if let Some(methods) = response
            .headers()
            .get(ALLOW)
            .and_then(|value| value.to_str().ok())
        {
            for method in methods
                .split(',')
                .map(str::trim)
                .filter(|m| !matches!(*m, "" | "HEAD" | "OPTIONS"))
            {
                rows.push(SystemRoute {
                    method: method.to_owned(),
                    path: (*path).to_owned(),
                });
            }
        }
    }
    rows
}

fn group(rows: Vec<SystemRoute>) -> SystemRoutes {
    let mut counts = BTreeMap::new();
    for row in rows {
        *counts.entry(row).or_insert(0u32) += 1;
    }
    let duplicates = counts
        .iter()
        .filter(|(_, count)| **count > 1)
        .map(|(route, &count)| DuplicateRoute {
            method: route.method.clone(),
            path: route.path.clone(),
            count,
        })
        .collect();
    SystemRoutes {
        items: counts.into_keys().collect(),
        duplicates,
    }
}

impl MountedRoutes {
    pub(super) async fn report(&self) -> SystemRoutes {
        self.cached
            .get_or_init(|| async {
                let mut rows = native_methods(&self.app, &NATIVE.lines().collect::<Vec<_>>()).await;
                for (prefix, domain, paths) in [
                    ("/sonarr", MediaDomain::Tv, &self.tv),
                    ("/radarr", MediaDomain::Movies, &self.movies),
                ] {
                    // The scoped V3 graph folds the lowercase calendar alias. Show
                    // its distinct mounted template here alongside the canonical URL.
                    let alias = v3::calendar_paths(domain)[1];
                    for (method, path) in paths.iter().copied().chain([("GET", alias)]) {
                        rows.push(SystemRoute {
                            method: method.to_owned(),
                            path: format!("{prefix}{path}"),
                        });
                    }
                }
                group(rows)
            })
            .await
            .clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::routing::{get, post};

    #[tokio::test]
    async fn inventory_is_terminal_and_uses_actual_templates_and_methods() {
        async fn forbidden() -> StatusCode {
            panic!("route handlers must never run during inventory")
        }
        let app = Router::new()
            .route("/api/v1/system/tasks/{key}", get(forbidden).post(forbidden))
            .route("/api/v1/system/restart", post(forbidden).options(forbidden))
            .route("/api/v1/system/shutdown", axum::routing::options(forbidden))
            .fallback(forbidden);
        let mut templates: Vec<_> = NATIVE.lines().collect();
        templates.push("/api/v1/system/tasks/shadowed");
        let rows = native_methods(&app, &templates).await;
        let methods = rows
            .iter()
            .map(|row| (row.method.as_str(), row.path.as_str()))
            .collect::<Vec<_>>();
        assert_eq!(
            methods.len(),
            3,
            "missing routes and literal paths shadowed by a parameter must be excluded"
        );
        assert!(methods.contains(&("GET", "/api/v1/system/tasks/{key}")));
        assert!(methods.contains(&("POST", "/api/v1/system/tasks/{key}")));
        assert!(methods.contains(&("POST", "/api/v1/system/restart")));
    }

    #[test]
    fn duplicate_diagnostics_keep_methods_and_mounts_distinct() {
        let route = |method: &str, prefix: &str| SystemRoute {
            method: method.into(),
            path: format!("/{prefix}/api/v3/tag"),
        };
        let report = group(vec![
            route("GET", "sonarr"),
            route("GET", "radarr"),
            route("POST", "sonarr"),
            route("GET", "sonarr"),
        ]);
        assert_eq!(report.items.len(), 3);
        assert_eq!(report.duplicates.len(), 1);
        let d = &report.duplicates[0];
        assert_eq!(
            (d.method.as_str(), d.path.as_str(), d.count),
            ("GET", "/sonarr/api/v3/tag", 2)
        );
    }
}
