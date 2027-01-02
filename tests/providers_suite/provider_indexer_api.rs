use hrrdarr::{
    db::{Database, Error},
    providers,
};
use serde_json::{Value, json};
use std::{
    io::{Read, Write},
    net::SocketAddr,
    path::PathBuf,
    sync::Arc,
    time::Duration,
};

struct Sandbox(PathBuf);
impl Sandbox {
    fn new() -> Self {
        let path =
            std::env::temp_dir().join(format!("hrrdarr-indexer-api-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&path).unwrap();
        Self(path)
    }
}
impl Drop for Sandbox {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).unwrap();
    }
}
async fn request(addr: SocketAddr, method: &str, path: &str, body: &str) -> (u16, Value) {
    let request = format!(
        "{method} {path} HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    tokio::task::spawn_blocking(move || {
        let mut stream =
            std::net::TcpStream::connect_timeout(&addr, Duration::from_secs(5)).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        stream
            .set_write_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        stream.write_all(request.as_bytes()).unwrap();
        let mut bytes = Vec::new();
        stream
            .take(9 * 1024 * 1024)
            .read_to_end(&mut bytes)
            .unwrap();
        let response = String::from_utf8(bytes).unwrap();
        let (headers, body) = response.split_once("\r\n\r\n").unwrap();
        let status: u16 = headers.split_whitespace().nth(1).unwrap().parse().unwrap();
        (
            status,
            if status == 204 {
                assert!(body.is_empty());
                Value::Null
            } else {
                serde_json::from_str(body).expect("provider response must be JSON")
            },
        )
    })
    .await
    .unwrap()
}
use axum::{
    extract::{OriginalUri, State},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use std::sync::{
    Mutex,
    atomic::{AtomicU8, Ordering},
};
const SECRET: &str = "INDEXER_PRIVATE_SENTINEL";
const CAPS: &str = r#"<caps><limits max="100" default="10"/><searching><search available="yes" supportedParams="q"/><tv-search available="yes" supportedParams="q,tvdbid,season,ep"/><movie-search available="yes" supportedParams="q,imdbid,tmdbid"/></searching><categories><category id="5000"><subcat id="5030"/></category><category id="2000"/></categories></caps>"#;
#[derive(Default)]
struct Upstream {
    mode: AtomicU8,
    queries: Mutex<Vec<String>>,
    started: tokio::sync::Notify,
    release: tokio::sync::Notify,
}
async fn fixture(State(state): State<Arc<Upstream>>, OriginalUri(uri): OriginalUri) -> Response {
    let query = uri.query().unwrap_or("").to_owned();
    state.queries.lock().unwrap().push(query.clone());
    let values: std::collections::HashMap<_, _> = url::form_urlencoded::parse(query.as_bytes())
        .into_owned()
        .collect();
    let caps = values.get("t").is_some_and(|s| s == "caps");
    let mode = state.mode.load(Ordering::SeqCst);
    if mode == 6 {
        return (
            StatusCode::TOO_MANY_REQUESTS,
            [("retry-after", "7200")],
            "rate limited",
        )
            .into_response();
    }
    if mode == 2 {
        return (
            StatusCode::FOUND,
            // Reasoning: #891 allows SSRF-safe cross-origin redirects; target a link-local
            // SSRF destination so this test keeps covering redirect_rejected and secret redaction.
            [(
                "location",
                format!("http://169.254.169.254/unexpected?apikey={SECRET}"),
            )],
            "",
        )
            .into_response();
    }
    if mode == 3 && caps {
        state.started.notify_one();
        state.release.notified().await;
    }
    if caps {
        return ([("content-type", "application/xml")], CAPS).into_response();
    }
    if mode == 1 {
        return (
            [("content-type", "application/xml")],
            format!("<error code=\"100\" description=\"{SECRET}\"/>"),
        )
            .into_response();
    }
    if mode == 4 && (values.contains_key("tmdbid") || values.contains_key("imdbid")) {
        return ([("content-type", "application/xml")], r#"<rss xmlns:x="http://www.newznab.com/DTD/2010/feeds/attributes/"><channel><x:response offset="0" total="0"/></channel></rss>"#).into_response();
    }
    let offset = values.get("offset").map(String::as_str).unwrap_or("0");
    let category = values
        .get("cat")
        .and_then(|s| s.split(',').next())
        .unwrap_or("5030");
    let namespace = if uri.path() == "/torznab" {
        "http://torznab.com/schemas/2015/feed"
    } else {
        "http://www.newznab.com/DTD/2010/feeds/attributes/"
    };
    let mime = if uri.path() == "/torznab" {
        "application/x-bittorrent"
    } else {
        "application/x-nzb"
    };
    let total = if mode == 4 { "1" } else { "20" };
    if mode == 5 {
        let xml = format!(
            r#"<rss xmlns:x="{namespace}"><channel><x:response offset="{offset}" total="10"/><item><pubDate>Tue, 01 Sep 2026 00:00:00 +0000</pubDate><enclosure url="http://localhost/download?apikey={SECRET}" type="{mime}"/><comments>http://localhost/info?token={SECRET}</comments><x:attr name="info" value="http://localhost/private?token={SECRET}"/><x:attr name="language" value="{SECRET}"/><x:attr name="unknown_private" value="{SECRET}"/></item><item><title>Invalid {SECRET}</title><guid>{SECRET}</guid><pubDate>Tue, 01 Sep 2026 00:00:00 +0000</pubDate><enclosure url="file:///{SECRET}" type="{mime}"/></item></channel></rss>"#
        );
        return ([("content-type", "application/xml")], xml).into_response();
    }
    let xml = format!(
        r#"<rss xmlns:x="{namespace}"><channel><x:response offset="{offset}" total="{total}"/><item><title>Example {SECRET}</title><guid>private-{SECRET}</guid><pubDate>Tue, 01 Sep 2026 00:00:00 +0000</pubDate><enclosure url="http://localhost/download?apikey={SECRET}" length="1234" type="{mime}"/><x:attr name="category" value="{category}"/><x:attr name="seeders" value="3"/><x:attr name="language" value="{SECRET}"/><x:attr name="unknown_private" value="{SECRET}"/></item></channel></rss>"#
    );
    ([("content-type", "application/xml")], xml).into_response()
}
#[tokio::test]
async fn indexer_api_transport_status_staleness_and_redaction() -> Result<(), Error> {
    let scratch = Sandbox::new();
    let db_path = scratch.0.join("db");
    let db = Arc::new(Database::open_local(&db_path).await?);
    let key = Arc::new(providers::CredentialKey::from_hex(&"42".repeat(32)).unwrap());
    let upstream = Arc::new(Upstream::default());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let upstream_address = listener.local_addr()?;
    let app = axum::Router::new()
        .route("/torznab", axum::routing::get(fixture))
        .route("/newznab", axum::routing::get(fixture))
        .route("/unexpected", axum::routing::get(fixture))
        .with_state(upstream.clone());
    let upstream_task = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let app = providers::router(db.clone(), Some(key.clone()));
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let mut providers_created = Vec::new();
    for implementation in ["torznab", "newznab"] {
        let config = json!({"name":implementation,"enabled":true,"priority":1,"settings":{"implementation":implementation,"endpoint":format!("http://{upstream_address}/{implementation}"),"tv":{"categories":[5030],"anime_categories":[]},"movies":{"categories":[2000]}},"credentials":{"kind":"api_key","api_key":SECRET}});
        let (status, provider) =
            request(address, "POST", "/api/v1/providers", &config.to_string()).await;
        assert_eq!(status, 201, "{provider}");
        let id = provider["id"].as_str().unwrap().to_owned();
        let path = format!("/api/v1/providers/{id}");
        let (status, tested) = request(address, "POST", &format!("{path}/test"), "").await;
        assert_eq!(status, 200, "{tested}");
        assert_eq!(tested["result"]["domains"], json!(["tv", "movies"]));
        assert!(!tested.to_string().contains(SECRET));
        let (_, read) = request(address, "GET", &path, "").await;
        assert_eq!(read["test_status"], "success");
        assert_eq!(read["last_test"]["revision"], 1);
        for (query, media, category) in [
            (
                json!({"kind":"tv","title":"Show & title","tvdb_id":12,"numbering":{"kind":"episode","season":1,"episode":2},"offset":0,"limit":5}),
                "tv",
                "5030",
            ),
            (
                json!({"kind":"movie","title":"Movie","tmdb_id":34,"imdb_id":"tt1234567","offset":5,"limit":5}),
                "movies",
                "2000",
            ),
        ] {
            let (status, result) = request(
                address,
                "POST",
                &format!("{path}/search"),
                &query.to_string(),
            )
            .await;
            assert_eq!(status, 200, "{result}");
            assert_eq!(result["page"]["media_type"], media);
            assert_eq!(result["page"]["items"][0]["size_bytes"], 1234);
            assert!(!result.to_string().contains(SECRET));
            let item = &result["page"]["items"][0];
            assert!(item.get("download_url").is_none());
            assert!(item.get("guid").is_none());
            assert!(item.get("attributes").is_none());
            let last = upstream.queries.lock().unwrap().last().unwrap().clone();
            let params: std::collections::HashMap<_, _> =
                url::form_urlencoded::parse(last.as_bytes())
                    .into_owned()
                    .collect();
            assert_eq!(params.get("apikey").unwrap(), SECRET);
            assert_eq!(params.get("cat").unwrap(), category);
            assert_eq!(
                params.get("t").unwrap(),
                if media == "tv" { "tvsearch" } else { "movie" }
            );
            if media == "tv" {
                assert_eq!(params.get("tvdbid").unwrap(), "12");
                assert_eq!(params.get("season").unwrap(), "1");
                assert_eq!(params.get("ep").unwrap(), "2");
            } else {
                // Explicit supportedParams advertises aggregate ID queries: send both supported IDs.
                assert_eq!(params.get("imdbid").unwrap(), "1234567");
                assert_eq!(params.get("tmdbid").unwrap(), "34");
                assert_eq!(params.get("offset").unwrap(), "5");
            }
        }
        providers_created.push((id, config));
    }
    let (id, config) = &providers_created[0];
    let path = format!("/api/v1/providers/{id}");
    upstream.mode.store(5, Ordering::SeqCst);
    for (provider_id, _) in &providers_created {
        for media in ["tv", "movies"] {
            let query = json!({"kind":"rss","media_type":media,"offset":4,"limit":2});
            let (status, result) = request(
                address,
                "POST",
                &format!("/api/v1/providers/{provider_id}/search"),
                &query.to_string(),
            )
            .await;
            assert_eq!(status, 200, "{result}");
            let page = &result["page"];
            assert_eq!(page["media_type"], media);
            assert_eq!(page["items"].as_array().unwrap().len(), 1);
            let item = &page["items"][0];
            assert_eq!(item.get("title"), Some(&Value::Null));
            assert_eq!(item.get("size_bytes"), Some(&Value::Null));
            assert_eq!(item["categories"], json!([]));
            // Remote offsets count all received items, including the rejected second item.
            assert_eq!(page["offset"], 4);
            assert_eq!(page["total"], 10);
            assert_eq!(page["next_offset"], 6);
            assert_eq!(page["next_query"], json!({"query_index":0,"offset":6}));
            assert_eq!(page["warnings"], json!([{"index":5,"code":"invalid_item"}]));
            assert!(!result.to_string().contains(SECRET));
            for private_field in [
                "guid",
                "download_url",
                "attributes",
                "facts",
                "comments_url",
                "info_url",
            ] {
                assert!(item.get(private_field).is_none(), "{private_field}: {item}");
            }
        }
    }
    // With no ID results, movie provider fallback uses generic title/year search, not movie&q.
    // The explicit cursor then advances to the next caller-supplied alias without replaying IDs.
    upstream.mode.store(4, Ordering::SeqCst);
    let fallback = json!({"kind":"movie","title":"Original Movie","aliases":["Alternate Movie"],"year":2020,"tmdb_id":34,"imdb_id":"tt1234567","limit":5});
    let before = upstream.queries.lock().unwrap().len();
    let (status, result) = request(
        address,
        "POST",
        &format!("{path}/search"),
        &fallback.to_string(),
    )
    .await;
    assert_eq!(status, 200, "{result}");
    assert_eq!(result["page"]["query_index"], 1);
    assert_eq!(result["page"]["query_count"], 3);
    assert_eq!(
        result["page"]["next_query"],
        json!({"query_index":2,"offset":0})
    );
    let recorded = upstream.queries.lock().unwrap()[before..].to_vec();
    assert_eq!(
        recorded.len(),
        3,
        "caps, empty ID query, then title fallback"
    );
    let parsed: std::collections::HashMap<_, _> =
        url::form_urlencoded::parse(recorded[2].as_bytes())
            .into_owned()
            .collect();
    assert_eq!(parsed.get("t").unwrap(), "search");
    assert_eq!(parsed.get("q").unwrap(), "Original Movie 2020");
    let mut continuation = fallback.clone();
    continuation["query_index"] = json!(2);
    continuation["offset"] = json!(0);
    let (status, result) = request(
        address,
        "POST",
        &format!("{path}/search"),
        &continuation.to_string(),
    )
    .await;
    assert_eq!(status, 200, "{result}");
    assert_eq!(result["page"]["query_index"], 2);
    assert!(result["page"]["next_query"].is_null());
    let last = upstream.queries.lock().unwrap().last().unwrap().clone();
    let parsed: std::collections::HashMap<_, _> = url::form_urlencoded::parse(last.as_bytes())
        .into_owned()
        .collect();
    assert_eq!(parsed.get("q").unwrap(), "Alternate Movie 2020");
    assert_eq!(parsed.get("t").unwrap(), "search");
    // Public caps can succeed while authenticated RSS fails: this must persist failure.
    upstream.mode.store(1, Ordering::SeqCst);
    let (status, error) = request(address, "POST", &format!("{path}/test"), "").await;
    assert_eq!(status, 502, "{error}");
    assert_eq!(error["error"]["code"], "authentication");
    assert!(!error.to_string().contains(SECRET));
    let (_, read) = request(address, "GET", &path, "").await;
    assert_eq!(read["test_status"], "failure");
    assert_eq!(read["last_test"]["error_code"], "authentication");
    upstream.mode.store(2, Ordering::SeqCst);
    let before = upstream.queries.lock().unwrap().len();
    let (status, error) = request(address, "POST", &format!("{path}/test"), "").await;
    assert_eq!(status, 502);
    assert_eq!(error["error"]["code"], "redirect_rejected");
    assert!(!error.to_string().contains(SECRET));
    assert_eq!(upstream.queries.lock().unwrap().len(), before + 1);
    let before_stale = upstream.queries.lock().unwrap().len();
    upstream.mode.store(3, Ordering::SeqCst);
    let route = format!("{path}/test");
    let in_flight = tokio::spawn(async move { request(address, "POST", &route, "").await });
    tokio::time::timeout(Duration::from_secs(3), upstream.started.notified())
        .await
        .unwrap();
    let mut update = config.clone();
    update.as_object_mut().unwrap().remove("credentials");
    update["revision"] = json!(1);
    update["name"] = json!("Changed while testing");
    let (status, updated) = request(address, "PUT", &path, &update.to_string()).await;
    assert_eq!(status, 200, "{updated}");
    // A rename retains the last completed failure while invalidating the in-flight probe.
    assert_eq!(updated["test_status"], "failure");
    assert_eq!(updated["last_test"]["revision"], 2);
    assert_eq!(updated["last_test"]["error_code"], "redirect_rejected");
    upstream.mode.store(0, Ordering::SeqCst);
    upstream.release.notify_one();
    let (status, error) = in_flight.await.unwrap();
    assert_eq!(status, 409, "{error}");
    // Changing the saved revision during CAPS must prevent the old authenticated
    // RSS request, not merely discard its result once it has already been sent.
    assert_eq!(upstream.queries.lock().unwrap().len(), before_stale + 1);
    let (_, read) = request(address, "GET", &path, "").await;
    assert_eq!(read["revision"], 2);
    assert_eq!(read["test_status"], "failure");
    server.abort();
    let _ = server.await;
    drop(db);
    let reopened = Arc::new(Database::open_local(&db_path).await?);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let app = providers::router(reopened, Some(key));
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let (_, read) = request(
        address,
        "GET",
        &format!("/api/v1/providers/{}", providers_created[1].0),
        "",
    )
    .await;
    assert_eq!(read["test_status"], "success");
    assert_eq!(read["last_test"]["revision"], 1);
    let (_, read) = request(address, "GET", &path, "").await;
    assert_eq!(read["test_status"], "failure");
    assert_eq!(read["last_test"], updated["last_test"]);
    server.abort();
    let _ = server.await;
    upstream_task.abort();
    let _ = upstream_task.await;
    Ok(())
}

#[tokio::test]
async fn global_indexer_options_are_revision_checked_and_domain_scoped() -> Result<(), Error> {
    let scratch = Sandbox::new();
    let db = Arc::new(Database::open_local(scratch.0.join("global.db")).await?);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let app = providers::router(db, None);
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let tv = "/api/v1/tv/config/indexer";
    let movies = "/api/v1/movies/config/indexer";
    let (_, original) = request(address, "GET", tv, "").await;
    let mut draft = original.clone();
    draft["minimum_age_minutes"] = json!(17);
    draft["retention_days"] = json!(20);
    draft["maximum_size_mib"] = json!(4096);
    draft["prefer_indexer_flags"] = json!(true);
    draft["whitelisted_hardcoded_subs"] = json!("KORSUB");
    let body = draft.to_string();
    assert_eq!(request(address, "PUT", tv, &body).await.0, 400);
    let (code, saved) = request(address, "PUT", movies, &body).await;
    assert_eq!(code, 200, "{saved}");
    draft["revision"] = json!(original["revision"].as_i64().unwrap() + 1);
    assert_eq!(saved, draft);
    assert_eq!(request(address, "PUT", movies, &body).await.0, 409);
    assert_eq!(request(address, "GET", movies, "").await.1, saved);
    assert_eq!(request(address, "GET", tv, "").await.1, original);
    server.abort();
    Ok(())
}

#[tokio::test]
async fn indexer_filters_roundtrip_only_on_their_supported_scopes() -> Result<(), Error> {
    let scratch = Sandbox::new();
    let db = Arc::new(Database::open_local(scratch.0.join("options.db")).await?);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let app = providers::router(db.clone(), None);
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let path = "/api/v1/providers";
    for (kind, tv, movies) in [
        (
            "hdbits",
            json!({"codecs":[5,1],"mediums":[3,6]}),
            json!({"codecs":[2],"required_flags":[32,1]}),
        ),
        (
            "filelist",
            json!({"anime_categories":[24,25]}),
            json!({"required_flags":[1]}),
        ),
        (
            "nyaa",
            json!({"anime_standard_format_search":true}),
            json!({"required_flags":[2]}),
        ),
        (
            "torznab",
            json!({"categories":[5030],"anime_categories":[],"minimum_seeders":3}),
            json!({"categories":[2000],"required_flags":[1,128],"minimum_seeders":9}),
        ),
        (
            "torrentrss",
            json!({"allow_zero_size":false}),
            json!({"allow_zero_size":true,"required_flags":[1]}),
        ),
    ] {
        let create = json!({"name":kind,"enabled":false,"priority":1,
            "settings":{"implementation":kind,"endpoint":"https://fixture.invalid/","tv":tv,"movies":movies}});
        let (status, created) = request(address, "POST", path, &create.to_string()).await;
        assert_eq!(status, 201, "{kind} {created}");
        let resource = format!("{path}/{}", created["id"].as_str().unwrap());
        let (_, saved) = request(address, "GET", &resource, "").await;
        for domain in ["tv", "movies"] {
            for (field, value) in create["settings"][domain].as_object().unwrap() {
                assert_eq!(
                    &saved["settings"][domain][field], value,
                    "{kind} {domain} {field}"
                );
            }
        }
        for (domain, field, value) in [
            ("movies", "required_flags", json!([3])),
            ("movies", "required_flags", json!([1, 1])),
            ("tv", "required_flags", json!([1])),
            ("movies", "mediums", json!([2])),
            ("movies", "codecs", json!([6])),
            ("movies", "anime_standard_format_search", json!(true)),
            ("tv", "minimum_seeders", json!(1000001)),
        ] {
            let mut edit = editable(&saved);
            edit["settings"][domain][field] = value;
            assert_eq!(
                request(address, "PUT", &resource, &edit.to_string())
                    .await
                    .0,
                400,
                "{kind} {domain} {field}"
            );
        }
        // A replacement must drop old policy along with the old scope, not inherit it.
        let mut edit = editable(&saved);
        edit["settings"]["movies"] = Value::Null;
        let (status, updated) = request(address, "PUT", &resource, &edit.to_string()).await;
        assert_eq!(status, 200, "{updated}");
        assert!(updated["settings"]["movies"].is_null());
        assert_eq!(updated["settings"]["tv"], saved["settings"]["tv"]);
    }
    server.abort();
    Ok(())
}

#[tokio::test]
async fn scoped_operation_policy_precedes_http_and_survives_toggle_and_reopen() -> Result<(), Error>
{
    let scratch = Sandbox::new();
    let path = scratch.0.join("policy.db");
    let db = Arc::new(Database::open_local(&path).await?);
    let upstream = Arc::new(Upstream::default());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let upstream_address = listener.local_addr()?;
    let app = axum::Router::new()
        .route("/torznab", axum::routing::get(fixture))
        .with_state(upstream.clone());
    let peer = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let app = providers::router(db.clone(), None);
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let mut config = json!({"name":"Policy","enabled":true,"priority":1,"settings":{"implementation":"torznab","endpoint":format!("http://{upstream_address}/torznab"),"tv":{"categories":[5030],"anime_categories":[],"enable_rss":false,"enable_automatic_search":false,"enable_interactive_search":true},"movies":{"categories":[2000],"enable_rss":true,"enable_automatic_search":true,"enable_interactive_search":false}}});
    let (status, created) =
        request(address, "POST", "/api/v1/providers", &config.to_string()).await;
    assert_eq!(status, 201, "{created}");
    config["settings"] = created["settings"].clone();
    let resource = format!("/api/v1/providers/{}", created["id"].as_str().unwrap());
    let targeted = |domain| {
        if domain == "tv" {
            json!({"kind":"tv","title":"Show","numbering":{"kind":"episode","season":1,"episode":1}})
        } else {
            // The fixture advertises tmdbid; title-only movie fallback requires a year.
            json!({"kind":"movie","title":"Film","tmdb_id":34})
        }
    };
    // Reverse the two domain policies on the same provider to prove independent scopes.
    for reverse in [false, true] {
        if reverse {
            for (domain, rss) in [("tv", true), ("movies", false)] {
                config["settings"][domain]["enable_rss"] = rss.into();
                config["settings"][domain]["enable_interactive_search"] = (!rss).into();
            }
            config["revision"] = 1.into();
            let (status, updated) = request(address, "PUT", &resource, &config.to_string()).await;
            assert_eq!(status, 200, "{updated}");
        }
        for domain in ["tv", "movies"] {
            for (query, allowed) in [
                (
                    json!({"kind":"rss","media_type":domain}),
                    (domain == "movies") != reverse,
                ),
                (targeted(domain), (domain == "tv") != reverse),
            ] {
                let before = upstream.queries.lock().unwrap().len();
                let (status, result) = request(
                    address,
                    "POST",
                    &format!("{resource}/search"),
                    &query.to_string(),
                )
                .await;
                assert_eq!(status, if allowed { 200 } else { 409 }, "{result}");
                let after = upstream.queries.lock().unwrap().len();
                if allowed {
                    assert!(after > before);
                } else {
                    assert_eq!(
                        after, before,
                        "Disabled policy must send neither CAPS nor query"
                    );
                }
            }
        }
    }
    for (enabled, revision) in [(false, 2), (true, 3)] {
        config["enabled"] = enabled.into();
        config["revision"] = revision.into();
        let (status, updated) = request(address, "PUT", &resource, &config.to_string()).await;
        assert_eq!(status, 200, "{updated}");
        assert_eq!(updated["settings"], config["settings"]);
        if !enabled {
            for domain in ["tv", "movies"] {
                for query in [targeted(domain), json!({"kind":"rss","media_type":domain})] {
                    let before = upstream.queries.lock().unwrap().len();
                    assert_eq!(
                        request(
                            address,
                            "POST",
                            &format!("{resource}/search"),
                            &query.to_string()
                        )
                        .await
                        .0,
                        409
                    );
                    assert_eq!(upstream.queries.lock().unwrap().len(), before);
                }
            }
            let before = upstream.queries.lock().unwrap().len();
            let (status, tested) = request(address, "POST", &format!("{resource}/test"), "").await;
            assert_eq!(status, 200, "{tested}");
            assert!(
                upstream.queries.lock().unwrap().len() > before,
                "Diagnostic Test is exempt"
            );
        }
    }
    server.abort();
    let _ = server.await;
    drop(db);
    let reopened = Arc::new(Database::open_local(&path).await?);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let app = providers::router(reopened, None);
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let (status, saved) = request(address, "GET", &resource, "").await;
    assert_eq!(status, 200);
    assert_eq!(saved["settings"], config["settings"]);
    server.abort();
    let _ = server.await;
    peer.abort();
    let _ = peer.await;
    Ok(())
}

fn editable(provider: &Value) -> Value {
    json!({"name":provider["name"],"enabled":provider["enabled"],"priority":provider["priority"],"revision":provider["revision"],"settings":provider["settings"]})
}
async fn generations(c: &libsql::Connection) -> Vec<(String, String, i64)> {
    let mut rows = c
        .query(
            "SELECT scope,check_key,generation FROM health_checks ORDER BY scope,check_key",
            (),
        )
        .await
        .unwrap();
    let mut values = vec![];
    while let Some(row) = rows.next().await.unwrap() {
        values.push((
            row.get(0).unwrap(),
            row.get(1).unwrap(),
            row.get(2).unwrap(),
        ));
    }
    values
}
// Reasoning: 0053 adds scoped path diagnostics. Compare all eleven identities
// per domain so unexpected sibling markers fail; client saves invalidate their path check too.
// Reasoning: 0060 adds recycle_bin per domain; provider edits never mark it.
// Reasoning: 0080 adds root_folder/mount_read_only per domain and movies collection_root_folder (24 -> 29); provider edits never mark them.
// 0127 adds list roots, Slack and Jackett checks. Only Jackett follows indexer edits.
// system_health_scope registers installation checks once, under system.
// 0129 adds scoped outage checks. Provider edits must leave these generations alone.
// 0136 adds six readiness checks. These fixtures do not change PassThePopcorn settings.
// 0153 adds deployment checks and two client-status predicates per scope.
// 0181 adds a TV-only naming warning independent of provider writes.
const IDENTITIES: [(&str, &str); 56] = [
    ("movies", "collection_root_folder"),
    ("movies", "completed_download_handling"),
    ("movies", "download_client_automatic_removal"),
    ("movies", "download_client_backoff"),
    ("movies", "download_client_communication"),
    ("movies", "download_client_root_folder"),
    ("movies", "download_client_sorting"),
    ("movies", "import_list_root"),
    ("movies", "import_list_status"),
    ("movies", "indexer_download_client"),
    ("movies", "indexer_failures"),
    ("movies", "indexer_rss"),
    ("movies", "indexer_search"),
    ("movies", "indexer_status"),
    ("movies", "jackett_all"),
    ("movies", "mount_read_only"),
    ("movies", "movie_folder_naming"),
    ("movies", "notification_status"),
    ("movies", "ptp_old_settings"),
    ("movies", "recycle_bin"),
    ("movies", "remote_path_mapping"),
    ("movies", "removed_metadata"),
    ("movies", "root_folder"),
    ("movies", "slack_url"),
    ("system", "allowed_hosts"),
    ("system", "api_key"),
    ("system", "app_data_location"),
    ("system", "oidc"),
    ("system", "package_message"),
    ("system", "password_reset_token"),
    ("system", "proxy"),
    ("system", "release_branch"),
    ("system", "sqlite_version"),
    ("system", "system_time"),
    ("system", "update"),
    ("tv", "completed_download_handling"),
    ("tv", "download_client_automatic_removal"),
    ("tv", "download_client_backoff"),
    ("tv", "download_client_communication"),
    ("tv", "download_client_root_folder"),
    ("tv", "download_client_sorting"),
    ("tv", "import_list_root"),
    ("tv", "import_list_status"),
    ("tv", "indexer_download_client"),
    ("tv", "indexer_failures"),
    ("tv", "indexer_rss"),
    ("tv", "indexer_search"),
    ("tv", "indexer_status"),
    ("tv", "jackett_all"),
    ("tv", "mount_read_only"),
    ("tv", "notification_status"),
    ("tv", "recycle_bin"),
    ("tv", "remote_path_mapping"),
    ("tv", "removed_metadata"),
    ("tv", "root_folder"),
    ("tv", "season_folder_naming"),
];
/// Indexer edits invalidate capability, binding and backoff checks for their domain.
fn indexer_keys(domains: &[&'static str]) -> Vec<(&'static str, &'static str)> {
    domains
        .iter()
        .flat_map(|d| {
            [
                (*d, "indexer_download_client"),
                (*d, "indexer_failures"),
                (*d, "indexer_rss"),
                (*d, "indexer_search"),
                (*d, "indexer_status"),
                (*d, "jackett_all"),
            ]
        })
        .collect()
}
/// Client edits invalidate the client checks for their domain.
fn client_keys(domains: &[&'static str]) -> Vec<(&'static str, &'static str)> {
    domains
        .iter()
        .flat_map(|d| {
            [
                (*d, "completed_download_handling"),
                (*d, "download_client_automatic_removal"),
                (*d, "download_client_backoff"),
                (*d, "download_client_sorting"),
                (*d, "download_client_communication"),
                (*d, "download_client_root_folder"),
                // 0053: client configuration also invalidates its scoped path evidence.
                (*d, "remote_path_mapping"),
            ]
        })
        .collect()
}
fn marked(
    before: &[(String, String, i64)],
    after: &[(String, String, i64)],
    keys: &[(&str, &str)],
) {
    assert_eq!(
        before.len(),
        IDENTITIES.len(),
        "All native health identities must be compared"
    );
    assert_eq!(after.len(), before.len());
    assert_eq!(
        before
            .iter()
            .map(|(scope, key, _)| (scope.as_str(), key.as_str()))
            .collect::<Vec<_>>(),
        IDENTITIES.to_vec()
    );
    for ((scope, key, old), (new_scope, new_key, new)) in before.iter().zip(after) {
        assert_eq!((scope, key), (new_scope, new_key));
        assert_eq!(
            *new,
            old + i64::from(keys.contains(&(scope.as_str(), key.as_str()))),
            "{scope}/{key}"
        );
    }
}
#[tokio::test]
async fn client_preferences_are_scoped_validated_retained_and_marked_atomically()
-> Result<(), Error> {
    let scratch = Sandbox::new();
    let db_path = scratch.0.join("bindings.db");
    let db = Arc::new(Database::open_local(&db_path).await?);
    let c = db.connect().await?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let app = providers::router(db.clone(), None);
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let client_config = |name, movies| json!({"name":name,"enabled":false,"priority":1,"settings":{"implementation":"qbittorrent","endpoint":"http://example.invalid","tv":{"category":"tv","imported_category":null,"recent_priority":0,"older_priority":0},"movies":if movies {json!({"category":"movies","imported_category":null,"recent_priority":0,"older_priority":0})} else {Value::Null}}});
    let (status, tv_client) = request(
        address,
        "POST",
        "/api/v1/providers",
        &client_config("TV", false).to_string(),
    )
    .await;
    assert_eq!(status, 201, "{tv_client}");
    let (status, both_client) = request(
        address,
        "POST",
        "/api/v1/providers",
        &client_config("Both", true).to_string(),
    )
    .await;
    assert_eq!(status, 201, "{both_client}");
    let mut config = json!({"name":"Indexer","enabled":true,"priority":1,"settings":{"implementation":"torznab","endpoint":"http://example.invalid/api","tv":{"categories":[5030],"anime_categories":[],"download_client_id":tv_client["id"]},"movies":{"categories":[2000],"download_client_id":both_client["id"]}}});
    let mut unbound = config.clone();
    unbound["name"] = "Newznab".into();
    unbound["settings"]["implementation"] = "newznab".into();
    for domain in ["tv", "movies"] {
        unbound["settings"][domain]
            .as_object_mut()
            .unwrap()
            .remove("download_client_id");
    }
    let (status, newznab) =
        request(address, "POST", "/api/v1/providers", &unbound.to_string()).await;
    assert_eq!(status, 201, "{newznab}");
    for domain in ["tv", "movies"] {
        assert_eq!(
            newznab["settings"][domain].get("download_client_id"),
            Some(&Value::Null)
        );
    }
    let newznab_path = format!("/api/v1/providers/{}", newznab["id"].as_str().unwrap());
    let mut bound = editable(&newznab);
    bound["settings"]["tv"]["download_client_id"] = tv_client["id"].clone();
    bound["settings"]["movies"]["download_client_id"] = both_client["id"].clone();
    let (status, newznab) = request(address, "PUT", &newznab_path, &bound.to_string()).await;
    assert_eq!(
        status, 200,
        "Usenet-to-torrent mismatch is a dispatch check, not erased configuration: {newznab}"
    );
    assert_eq!(newznab["settings"], bound["settings"]);
    assert_eq!(
        request(
            address,
            "DELETE",
            &format!("{newznab_path}?revision={}", newznab["revision"]),
            ""
        )
        .await
        .0,
        204
    );
    let before = generations(&c).await;
    let (status, mut indexer) =
        request(address, "POST", "/api/v1/providers", &config.to_string()).await;
    assert_eq!(
        status, 201,
        "Disabled existing clients are valid preferences: {indexer}"
    );
    marked(
        &before,
        &generations(&c).await,
        &indexer_keys(&["tv", "movies"]),
    );
    let indexer_path = format!("/api/v1/providers/{}", indexer["id"].as_str().unwrap());
    let both_path = format!("/api/v1/providers/{}", both_client["id"].as_str().unwrap());
    // Type/existence/domain checks are atomic; wrong transport is a later dispatch rule.
    for (domain, invalid) in [
        ("tv", json!(uuid::Uuid::new_v4())),
        ("tv", indexer["id"].clone()),
        ("movies", tv_client["id"].clone()),
        ("tv", json!("malformed")),
    ] {
        let before = generations(&c).await;
        let mut bad = editable(&indexer);
        bad["settings"][domain]["download_client_id"] = invalid;
        assert_eq!(
            request(address, "PUT", &indexer_path, &bad.to_string())
                .await
                .0,
            400
        );
        assert_eq!(generations(&c).await, before);
        assert_eq!(
            request(address, "GET", &indexer_path, "").await.1["revision"],
            indexer["revision"]
        );
    }
    for enabled in [false, true] {
        let mut update = editable(&indexer);
        update["enabled"] = enabled.into();
        let (status, saved) = request(address, "PUT", &indexer_path, &update.to_string()).await;
        assert_eq!(status, 200, "{saved}");
        assert_eq!(saved["settings"], indexer["settings"]);
        indexer = saved;
    }
    config["name"] = "Peer".into();
    let (status, peer) = request(address, "POST", "/api/v1/providers", &config.to_string()).await;
    assert_eq!(status, 201, "{peer}");
    // Removing the client's movie scope invalidates all referencing indexers once, without erasing preferences.
    let mut update = editable(&both_client);
    update["settings"]["movies"] = Value::Null;
    let before = generations(&c).await;
    let (status, both_client) = request(address, "PUT", &both_path, &update.to_string()).await;
    assert_eq!(status, 200, "{both_client}");
    marked(
        &before,
        &generations(&c).await,
        // Reasoning: the client change marks its own client checks in both domains it served, plus only
        // the binding check of the domain where an indexer references it (movies). Since #332 it also
        // marks the other indexer checks, because a feed that no client serves is an indexer finding.
        &[
            client_keys(&["tv", "movies"]),
            indexer_keys(&["tv", "movies"])
                .into_iter()
                .filter(|key| *key != ("tv", "indexer_download_client"))
                .collect(),
        ]
        .concat(),
    );
    assert_eq!(
        request(address, "GET", &indexer_path, "").await.1["settings"]["movies"]["download_client_id"],
        both_client["id"]
    );
    assert_eq!(
        request(
            address,
            "PUT",
            &indexer_path,
            &editable(&indexer).to_string()
        )
        .await
        .0,
        400
    );
    let before = generations(&c).await;
    assert_eq!(
        request(
            address,
            "DELETE",
            &format!("{both_path}?revision={}", both_client["revision"]),
            ""
        )
        .await
        .0,
        204
    );
    // The deleted client had only TV left; reverse references still require the movies marker.
    marked(
        &before,
        &generations(&c).await,
        // Reasoning: the client had only TV left (client checks for tv), yet the movies reference to it still
        // exists, so the binding check in movies is marked once. The other TV indexer checks follow the
        // client, as above.
        &[
            client_keys(&["tv"]),
            indexer_keys(&["tv"])
                .into_iter()
                .filter(|key| *key != ("tv", "indexer_download_client"))
                .collect(),
            vec![("movies", "indexer_download_client")],
        ]
        .concat(),
    );
    let selection = json!({"media_type":"tv","kind":"indexer","items":[{"id":indexer["id"],"revision":indexer["revision"]},{"id":peer["id"],"revision":peer["revision"]}]});
    let mut bulk = selection.clone();
    bulk["changes"] = json!({"enabled":false});
    let before = generations(&c).await;
    let (status, disabled) =
        request(address, "PUT", "/api/v1/providers/bulk", &bulk.to_string()).await;
    assert_eq!(
        status, 200,
        "Bulk disable repairs operational enable without clearing a broken reference: {disabled}"
    );
    marked(
        &before,
        &generations(&c).await,
        &indexer_keys(&["tv", "movies"]),
    );
    indexer = disabled["items"][0].clone();
    assert_eq!(
        indexer["settings"]["movies"]["download_client_id"],
        both_client["id"]
    );
    let broken_peer = disabled["items"][1].clone();
    let before = generations(&c).await;
    let delete = json!({"media_type":"tv","kind":"indexer","items":[{"id":broken_peer["id"],"revision":broken_peer["revision"]}]});
    assert_eq!(
        request(
            address,
            "DELETE",
            "/api/v1/providers/bulk",
            &delete.to_string()
        )
        .await
        .0,
        204
    );
    marked(
        &before,
        &generations(&c).await,
        &indexer_keys(&["tv", "movies"]),
    );
    let mut repair = editable(&indexer);
    repair["settings"]["movies"]["download_client_id"] = Value::Null;
    let (status, repaired) = request(address, "PUT", &indexer_path, &repair.to_string()).await;
    assert_eq!(status, 200, "{repaired}");
    let (_, defaults) = request(
        address,
        "GET",
        "/api/v1/providers/schema?kind=indexer&media_type=tv",
        "",
    )
    .await;
    assert!(defaults["templates"][0]["defaults"]["tv"]["download_client_id"].is_null());
    // Marker exhaustion must roll back binding and revision changes, not leave stale health authority.
    c.execute(
        "DELETE FROM health_checks WHERE scope='tv' AND check_key='indexer_download_client'",
        (),
    )
    .await?;
    c.execute("INSERT INTO health_checks(scope,check_key,startup,scheduled,generation,compatibility_type) VALUES('tv','indexer_download_client',1,1,9007199254740991,'IndexerDownloadClientCheck')",()).await?;
    let mut repair = editable(&repaired);
    repair["settings"]["tv"]["download_client_id"] = Value::Null;
    let before = generations(&c).await;
    assert_eq!(
        request(address, "PUT", &indexer_path, &repair.to_string())
            .await
            .0,
        409
    );
    assert_eq!(generations(&c).await, before);
    assert_eq!(
        request(address, "GET", &indexer_path, "").await.1["settings"],
        repaired["settings"]
    );
    server.abort();
    let _ = server.await;
    drop(c);
    drop(db);
    let reopened = Arc::new(Database::open_local(&db_path).await?);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let app = providers::router(reopened, None);
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    assert_eq!(
        request(address, "GET", &indexer_path, "").await.1["settings"],
        repaired["settings"]
    );
    server.abort();
    let _ = server.await;
    Ok(())
}

#[tokio::test]
async fn saved_indexer_backoff_survives_reopen_and_test_recovers_both_scopes() -> Result<(), Error>
{
    let scratch = Sandbox::new();
    let db_path = scratch.0.join("backoff.db");
    let db = Arc::new(Database::open_local(&db_path).await?);
    let upstream = Arc::new(Upstream::default());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let upstream_address = listener.local_addr()?;
    let app = axum::Router::new()
        .route("/torznab", axum::routing::get(fixture))
        .with_state(upstream.clone());
    let upstream_task = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let app = providers::router(db.clone(), None);
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let config = json!({"name":"Backoff fixture","enabled":true,"priority":1,"settings":{"implementation":"torznab","endpoint":format!("http://{upstream_address}/torznab"),"tv":{"categories":[5030],"anime_categories":[]},"movies":{"categories":[2000]}}});
    let (status, provider) =
        request(address, "POST", "/api/v1/providers", &config.to_string()).await;
    assert_eq!(status, 201, "{provider}");
    let id = provider["id"].as_str().unwrap();
    let path = format!("/api/v1/providers/{id}");
    let query = |media| json!({"kind":"rss","media_type":media,"offset":0,"limit":1}).to_string();
    upstream.mode.store(1, Ordering::SeqCst);
    assert_eq!(
        request(address, "POST", &format!("{path}/search"), &query("tv"))
            .await
            .0,
        502
    );
    let c = db.connect().await?;
    let row = c
        .query("SELECT media_type,failure_count FROM indexer_status", ())
        .await?
        .next()
        .await?
        .unwrap();
    assert_eq!(row.get::<String>(0)?, "tv");
    assert_eq!(row.get::<i64>(1)?, 1);
    // libSQL rows own their cursor; release the read lock before HTTP writes.
    drop(row);
    let before = upstream.queries.lock().unwrap().len();
    assert_eq!(
        request(address, "POST", &format!("{path}/search"), &query("tv"))
            .await
            .0,
        429
    );
    assert_eq!(
        upstream.queries.lock().unwrap().len(),
        before,
        "blocked read sends no requests"
    );
    assert_eq!(
        c.query("SELECT failure_count FROM indexer_status", ())
            .await?
            .next()
            .await?
            .unwrap()
            .get::<i64>(0)?,
        1,
        "blocked admission does not escalate"
    );
    upstream.mode.store(0, Ordering::SeqCst);
    let (status, response) =
        request(address, "POST", &format!("{path}/search"), &query("movies")).await;
    assert_eq!(status, 200, "{response}");
    server.abort();
    let _ = server.await;
    drop(c);
    drop(db);
    let db = Arc::new(Database::open_local(&db_path).await?);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let app = providers::router(db.clone(), None);
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let before = upstream.queries.lock().unwrap().len();
    assert_eq!(
        request(address, "POST", &format!("{path}/search"), &query("tv"))
            .await
            .0,
        429
    );
    assert_eq!(
        upstream.queries.lock().unwrap().len(),
        before,
        "restart retains durable cooldown"
    );
    assert_eq!(
        request(address, "POST", &format!("{path}/test"), "")
            .await
            .0,
        200
    );
    let c = db.connect().await?;
    assert!(
        c.query("SELECT 1 FROM indexer_status", ())
            .await?
            .next()
            .await?
            .is_none()
    );
    // A failure after public caps belongs to TV only; the unattempted movie scope stays healthy.
    upstream.mode.store(1, Ordering::SeqCst);
    assert_eq!(
        request(address, "POST", &format!("{path}/test"), "")
            .await
            .0,
        502
    );
    let row = c
        .query("SELECT count(*),min(media_type) FROM indexer_status", ())
        .await?
        .next()
        .await?
        .unwrap();
    assert_eq!(row.get::<i64>(0)?, 1);
    assert_eq!(row.get::<String>(1)?, "tv");
    drop(row);
    // Common caps failure affects both scopes and honors the remote retry interval.
    upstream.mode.store(6, Ordering::SeqCst);
    assert_eq!(
        request(address, "POST", &format!("{path}/test"), "")
            .await
            .0,
        429
    );
    let row = c
        .query(
            "SELECT count(*),min(disabled_until-last_failure_at) FROM indexer_status",
            (),
        )
        .await?
        .next()
        .await?
        .unwrap();
    assert_eq!(row.get::<i64>(0)?, 2);
    assert_eq!(row.get::<i64>(1)?, 7200);
    drop(row);
    upstream.mode.store(0, Ordering::SeqCst);
    assert_eq!(
        request(address, "POST", &format!("{path}/test"), "")
            .await
            .0,
        200,
        "saved Test bypasses active transport cooldown"
    );
    assert!(
        c.query("SELECT 1 FROM indexer_status", ())
            .await?
            .next()
            .await?
            .is_none()
    );
    // Reconfiguration resets durable authority; an older in-flight failed search cannot restore it.
    upstream.mode.store(3, Ordering::SeqCst);
    let route = format!("{path}/search");
    let body = query("movies");
    let in_flight = tokio::spawn(async move { request(address, "POST", &route, &body).await });
    tokio::time::timeout(Duration::from_secs(3), upstream.started.notified())
        .await
        .unwrap();
    let mut changed = config.clone();
    changed["revision"] = json!(1);
    changed["name"] = json!("Revision two");
    assert_eq!(
        request(address, "PUT", &path, &changed.to_string()).await.0,
        200
    );
    upstream.mode.store(1, Ordering::SeqCst);
    upstream.release.notify_one();
    assert_eq!(in_flight.await.unwrap().0, 409);
    assert!(
        c.query("SELECT 1 FROM indexer_status", ())
            .await?
            .next()
            .await?
            .is_none()
    );
    server.abort();
    let _ = server.await;
    upstream_task.abort();
    let _ = upstream_task.await;
    Ok(())
}
