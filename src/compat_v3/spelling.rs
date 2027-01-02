//! The reference applications match V3 paths in any letter case, and clients rely on it:
//! Overseerr and Jellyseerr read `/api/v3/qualityProfile`.
use axum::{
    Router,
    body::Body,
    extract::{OriginalUri, Request},
    http::Uri,
    response::Response,
};
use std::{
    convert::Infallible,
    future::Future,
    pin::Pin,
    task::{Context, Poll},
};
use tower_service::Service;

/// Segments up to the operation name, as in `sonarr/api/v3/queue/details`. Later ones can be file
/// or action names, whose case matters.
const NAMED_SEGMENTS: usize = 5;

/// The published spelling of a V3 path, or `None` when it needs no change. Applies only below the
/// two application mounts, never to the native API or the web interface.
fn published(uri: &Uri, base: &str) -> Option<Uri> {
    let rest = uri.path().strip_prefix(base)?.strip_prefix('/')?;
    let mut segments = rest.split('/').map(str::to_owned).collect::<Vec<_>>();
    let mounted = matches!(segments[0].as_str(), "sonarr" | "radarr")
        && segments
            .get(1)
            .is_some_and(|s| s.eq_ignore_ascii_case("api") || s.eq_ignore_ascii_case("signalr"));
    if !mounted {
        return None;
    }
    for segment in segments.iter_mut().take(NAMED_SEGMENTS) {
        segment.make_ascii_lowercase();
    }
    let path = format!("{base}/{}", segments.join("/"));
    if path == uri.path() {
        return None;
    }
    let query = uri.query().map(|q| format!("?{q}")).unwrap_or_default();
    format!("{path}{query}").parse().ok()
}

#[derive(Clone)]
struct AnyCase {
    app: Router,
    base: String,
}
impl Service<Request> for AnyCase {
    type Response = Response;
    type Error = Infallible;
    type Future = Pin<Box<dyn Future<Output = Result<Response, Infallible>> + Send>>;

    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), Infallible>> {
        Service::<Request<Body>>::poll_ready(&mut self.app, cx)
    }
    fn call(&mut self, mut request: Request) -> Self::Future {
        if let Some(uri) = published(request.uri(), &self.base) {
            // Authorization reads the original path, so it must see the spelling that is routed.
            request.extensions_mut().insert(OriginalUri(uri.clone()));
            *request.uri_mut() = uri;
        }
        let answer = self.app.call(request);
        Box::pin(answer)
    }
}

/// Wrap the complete application, including its authentication. `base` is the configured URL base.
pub fn any_case(app: Router, base: &str) -> Router {
    Router::new().fallback_service(AnyCase {
        app,
        base: base.to_owned(),
    })
}

fn normalized_signalr(uri: &Uri) -> Option<Uri> {
    let raw = uri.path();
    let trimmed = raw.strip_suffix('/').unwrap_or(raw);
    for prefix in ["/sonarr", "/radarr"] {
        if let Some(rest) = trimmed.strip_prefix(prefix) {
            let lower_rest = if rest.eq_ignore_ascii_case("/signalr/messages") {
                "/signalr/messages"
            } else if rest.eq_ignore_ascii_case("/signalr/messages/negotiate") {
                "/signalr/messages/negotiate"
            } else {
                return None;
            };
            let canonical = format!("{prefix}{lower_rest}");
            if canonical == raw {
                return None;
            }
            let query = uri.query().map(|q| format!("?{q}")).unwrap_or_default();
            return format!("{canonical}{query}").parse().ok();
        }
    }
    None
}

#[derive(Clone)]
struct SignalrCase(Router);
impl Service<Request> for SignalrCase {
    type Response = Response;
    type Error = Infallible;
    type Future = Pin<Box<dyn Future<Output = Result<Response, Infallible>> + Send>>;

    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), Infallible>> {
        Service::<Request<Body>>::poll_ready(&mut self.0, cx)
    }
    fn call(&mut self, mut request: Request) -> Self::Future {
        if let Some(uri) = normalized_signalr(request.uri()) {
            request.extensions_mut().insert(OriginalUri(uri.clone()));
            *request.uri_mut() = uri;
        }
        Box::pin(self.0.call(request))
    }
}

/// Normalize mixed-case `/signalr/*` paths outside `Auth::protect` so `.route_layer` still applies.
pub(crate) fn signalr_case(app: Router) -> Router {
    Router::new().fallback_service(SignalrCase(app))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{middleware, routing::get};

    #[test]
    fn only_named_v3_segments_change() {
        for (base, sent, expected) in [
            (
                "",
                "/radarr/api/v3/qualityProfile",
                Some("/radarr/api/v3/qualityprofile"),
            ),
            (
                "/media",
                "/media/sonarr/API/V3/Queue/Details?seriesId=1",
                Some("/media/sonarr/api/v3/queue/details?seriesId=1"),
            ),
            (
                "",
                "/sonarr/api/v3/Indexer/Action/newznabCategories",
                Some("/sonarr/api/v3/indexer/action/newznabCategories"),
            ),
            ("", "/sonarr/api/v3/log/file/App.txt", None),
            ("", "/sonarr/api/v3/series", None),
            ("", "/api/v1/Movies", None),
            ("", "/Radarr/api/v3/movie", None),
            ("/media", "/radarr/api/v3/qualityProfile", None),
            (
                "",
                "/sonarr/SignalR/Messages/Negotiate?negotiateVersion=1",
                Some("/sonarr/signalr/messages/negotiate?negotiateVersion=1"),
            ),
            (
                "/media",
                "/media/radarr/SIGNALR/Messages?access_token=abc",
                Some("/media/radarr/signalr/messages?access_token=abc"),
            ),
            ("", "/sonarr/signalr/messages", None),
        ] {
            let uri = published(&sent.parse().unwrap(), base);
            assert_eq!(uri.map(|u| u.to_string()).as_deref(), expected, "{sent}");
        }
    }

    // A differently spelled restore path must not reach its handler as an ordinary one.
    #[tokio::test]
    async fn authorization_sees_the_routed_spelling() {
        let app = Router::new()
            .nest(
                "/sonarr",
                Router::new().route("/api/v3/system/backup", get(|| async {})),
            )
            .layer(middleware::from_fn(
                |OriginalUri(uri): OriginalUri, _: Request, _: middleware::Next| async move {
                    uri.to_string()
                },
            ));
        let mut app = any_case(app, "");
        let request = Request::get("/sonarr/api/v3/System/Backup?x=Y")
            .body(Body::empty())
            .unwrap();
        let body = app.call(request).await.unwrap().into_body();
        let seen = axum::body::to_bytes(body, 1024).await.unwrap();
        assert_eq!(seen, "/sonarr/api/v3/system/backup?x=Y");
    }
}
