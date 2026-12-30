//! Complete lists are bounded one by one; this bounds how many of them are in memory together.
use super::*;
use axum::{
    body::Body as Bytes,
    extract::Request,
    http::{HeaderValue, Method, header::CONTENT_LENGTH},
    middleware::Next,
    response::Response,
};
use futures_util::StreamExt;
use tokio::sync::Semaphore;

/// Lists built or sent at the same time, shared by both applications in this process.
const LISTS: usize = 2;
/// Smaller answers give their slot back before they are sent, so a slow reader keeps nobody waiting.
const SMALL: u64 = 1024 * 1024;
static SLOTS: Semaphore = Semaphore::const_new(LISTS);

pub(in crate::v3) fn applies(path: &str) -> bool {
    matches!(
        path,
        "/api/v3/series"
            | "/api/v3/movie"
            | "/api/v3/credit"
            | "/api/v3/alttitle"
            | "/api/v3/extrafile"
            | "/api/v3/episode"
            | "/api/v3/episodefile"
            | "/api/v3/moviefile"
            | "/api/v3/collection"
            | "/api/v3/calendar"
            | "/api/v3/history"
            | "/api/v3/history/since"
            | "/api/v3/history/series"
            | "/api/v3/history/movie"
            | "/api/v3/blocklist"
            | "/api/v3/blocklist/movie"
            | "/api/v3/wanted/missing"
            | "/api/v3/wanted/cutoff"
            | "/api/v3/queue"
            | "/api/v3/queue/details"
    )
}

/// Wait for a slot within the ordinary request timeout, which answers 503 when none is free.
/// A large answer keeps its slot until the last byte is sent or the client disconnects.
pub(in crate::v3) async fn limit(request: Request, next: Next) -> Response {
    // A HEAD request builds the whole list too; only its body is dropped afterwards.
    if !matches!(*request.method(), Method::GET | Method::HEAD) {
        return next.run(request).await;
    }
    let Ok(slot) = SLOTS.acquire().await else {
        return unavailable().into_response();
    };
    let response = next.run(request).await;
    let size = axum::body::HttpBody::size_hint(response.body()).exact();
    if size.is_some_and(|size| size <= SMALL) {
        return response;
    }
    let (mut parts, body) = response.into_parts();
    if let Some(size) = size {
        parts
            .headers
            .insert(CONTENT_LENGTH, HeaderValue::from(size));
    }
    let body = body.into_data_stream().map(move |part| {
        let _held = &slot;
        part
    });
    Response::from_parts(parts, Bytes::from_stream(body))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{Router, body::to_bytes, http::StatusCode, middleware::from_fn, routing::get};
    use tower_service::Service;

    async fn fetch(app: &Router, path: &str) -> Response {
        let request = Request::get(path).body(Bytes::empty()).unwrap();
        app.clone().call(request).await.unwrap()
    }

    #[tokio::test]
    async fn large_lists_hold_a_slot_until_sent_and_small_ones_do_not() {
        let large = usize::try_from(SMALL).unwrap() + 1;
        let app = Router::new()
            .route("/large", get(move || async move { "x".repeat(large) }))
            .route("/small", get(async || "x"))
            .layer(from_fn(limit));
        let mut unread = vec![];
        for _ in 0..LISTS {
            drop(fetch(&app, "/small").await);
            unread.push(fetch(&app, "/large").await);
        }
        let wait = std::time::Duration::from_millis(50);
        assert!(
            tokio::time::timeout(wait, fetch(&app, "/small"))
                .await
                .is_err(),
            "a further list waits while the unread ones are in memory"
        );
        let mut head = Request::new(Bytes::empty());
        (*head.method_mut(), *head.uri_mut()) = (Method::HEAD, "/small".parse().unwrap());
        assert!(
            tokio::time::timeout(wait, app.clone().call(head))
                .await
                .is_err(),
            "a HEAD request builds the same list"
        );
        // Reading one to the end frees its slot; dropping the other does too.
        let read = unread.pop().unwrap();
        assert_eq!(read.headers()[CONTENT_LENGTH], large.to_string());
        assert_eq!(
            to_bytes(read.into_body(), large).await.unwrap().len(),
            large
        );
        assert_eq!(fetch(&app, "/small").await.status(), StatusCode::OK);
        drop(unread);
        let held = [fetch(&app, "/large").await, fetch(&app, "/large").await];
        assert_eq!(held.len(), LISTS);
    }
}
