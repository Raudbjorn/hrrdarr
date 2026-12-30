use axum::{
    Json, Router,
    extract::{OriginalUri, Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::get,
};
use hrrdarr::{db::Database, episodes, import, library, providers};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU8, Ordering},
    },
    time::Duration,
};

struct Scratch(PathBuf);
impl Scratch {
    fn new() -> Self {
        let path =
            std::env::temp_dir().join(format!("hrrdarr-metadata-http-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&path).unwrap();
        Self(path)
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).unwrap();
    }
}
#[derive(Default)]
struct Mock {
    mode: AtomicU8,
    requests: Mutex<Vec<String>>,
}
fn show() -> Value {
    json!({"tvdbId":101,"title":"Fixture series","firstAired":"2020-01-01","imdbId":"tt1234567","seasons":[{"seasonNumber":0},{"seasonNumber":1}],"episodes":[{"tvdbId":501,"seasonNumber":0,"episodeNumber":1,"title":"Special","airDate":"2020-01-01","airDateUtc":"2020-01-01T12:00:00Z"},{"tvdbId":502,"seasonNumber":1,"episodeNumber":1,"title":"Pilot","airDate":"2020-01-02","airDateUtc":"2020-01-02T12:00:00Z","absoluteEpisodeNumber":1}]})
}
fn film() -> Value {
    json!({"tmdbId":101,"title":"Fixture movie","year":2021,"imdbId":"tt7654321"})
}
async fn tv_detail(State(s): State<Arc<Mock>>, Path(id): Path<String>) -> Response {
    s.requests.lock().unwrap().push(format!("tv:{id}"));
    match s.mode.load(Ordering::SeqCst) {
        1 => (StatusCode::BAD_GATEWAY, "PRIVATE_UPSTREAM_ERROR").into_response(),
        2 => {
            let mut body = show();
            body["tvdbId"] = json!(999);
            Json(body).into_response()
        }
        3 => {
            let mut body = show();
            body["episodes"][1] = body["episodes"][0].clone();
            Json(body).into_response()
        }
        6 => {
            let mut body = show();
            body.as_object_mut().unwrap().remove("episodes");
            Json(body).into_response()
        }
        7 => {
            let mut body = show();
            body.as_object_mut().unwrap().remove("seasons");
            Json(body).into_response()
        }
        _ if id == "303" => {
            let mut body = show();
            body["tvdbId"] = json!(303);
            body["title"] = json!("Upcoming");
            body["seasons"] = json!([]);
            body["episodes"] = json!([]);
            Json(body).into_response()
        }
        _ if id == "202" => {
            let mut body = show();
            body["tvdbId"] = json!(202);
            body["title"] = json!("Other series");
            Json(body).into_response()
        }
        _ if id == "101" => Json(show()).into_response(),
        _ => StatusCode::NOT_FOUND.into_response(),
    }
}
async fn movie_detail(State(s): State<Arc<Mock>>, Path(id): Path<String>) -> Response {
    s.requests.lock().unwrap().push(format!("movie:{id}"));
    if s.mode.load(Ordering::SeqCst) == 1 {
        return (StatusCode::BAD_GATEWAY, "PRIVATE_UPSTREAM_ERROR").into_response();
    }
    if id == "101" {
        Json(film()).into_response()
    } else {
        StatusCode::NOT_FOUND.into_response()
    }
}
async fn tv_search(
    State(s): State<Arc<Mock>>,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    s.requests.lock().unwrap().push(format!(
        "tv-search:{}",
        q.get("term").map(String::as_str).unwrap_or("")
    ));
    if s.mode.load(Ordering::SeqCst) == 4 {
        return Json(json!([show(), show()])).into_response();
    }
    if s.mode.load(Ordering::SeqCst) == 5 {
        return Json(Value::Array(
            (1..=101)
                .map(|id| {
                    let mut v = show();
                    v["tvdbId"] = json!(id);
                    v
                })
                .collect(),
        ))
        .into_response();
    }
    if q.get("term").is_some_and(|v| v == "empty") {
        Json(json!([])).into_response()
    } else {
        Json(json!([show()])).into_response()
    }
}
async fn movie_search(
    State(s): State<Arc<Mock>>,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    s.requests.lock().unwrap().push(format!(
        "movie-search:{}",
        q.get("q").map(String::as_str).unwrap_or("")
    ));
    if s.mode.load(Ordering::SeqCst) == 4 {
        return Json(json!([film(), film()])).into_response();
    }
    if s.mode.load(Ordering::SeqCst) == 5 {
        return Json(Value::Array(
            (1..=101)
                .map(|id| {
                    let mut v = film();
                    v["tmdbId"] = json!(id);
                    v
                })
                .collect(),
        ))
        .into_response();
    }
    if q.get("q").is_some_and(|v| v == "empty") {
        Json(json!([])).into_response()
    } else {
        Json(json!([film()])).into_response()
    }
}
const PROVIDER_SECRET: &str = "GATE_PROVIDER_PRIVATE_SENTINEL";
#[derive(Default)]
struct ProviderMock {
    fail: AtomicU8,
    requests: Mutex<Vec<(String, HashMap<String, String>)>>,
}
async fn provider_upstream(
    State(s): State<Arc<ProviderMock>>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
) -> Response {
    let params: HashMap<String, String> =
        url::form_urlencoded::parse(uri.query().unwrap_or("").as_bytes())
            .into_owned()
            .collect();
    s.requests
        .lock()
        .unwrap()
        .push((uri.path().into(), params.clone()));
    if matches!(uri.path(), "/torznab" | "/newznab") {
        assert_eq!(
            params.get("apikey").map(String::as_str),
            Some(PROVIDER_SECRET)
        );
        if params.get("t").is_some_and(|v| v == "caps") {
            return ([("content-type","application/xml")],r#"<caps><limits max="100" default="10"/><searching><search available="yes" supportedParams="q"/><tv-search available="yes" supportedParams="q,tvdbid,season,ep"/><movie-search available="yes" supportedParams="q,imdbid,tmdbid"/></searching><categories><category id="5000"><subcat id="5030"/></category><category id="2000"/></categories></caps>"#).into_response();
        }
        if s.fail.load(Ordering::SeqCst) == 1 {
            return (
                [("content-type", "application/xml")],
                format!("<error code=\"100\" description=\"{PROVIDER_SECRET}\"/>"),
            )
                .into_response();
        }
        return ([("content-type","application/xml")],r#"<rss xmlns:x="http://www.newznab.com/DTD/2010/feeds/attributes/"><channel><x:response offset="0" total="0"/></channel></rss>"#).into_response();
    }
    assert_eq!(
        headers.get("authorization").unwrap(),
        &format!("Bearer {PROVIDER_SECRET}")
    );
    if s.fail.load(Ordering::SeqCst) == 1 {
        return (StatusCode::UNAUTHORIZED, PROVIDER_SECRET).into_response();
    }
    match uri.path() {
        "/api/v2/app/webapiVersion" => "2.8.3".into_response(),
        "/api/v2/app/version" => "v4.6.0".into_response(),
        "/api/v2/torrents/info" => Json(json!([])).into_response(),
        "/api/v2/app/preferences" => Json(json!({"queueing_enabled":true,"max_ratio_enabled":false,"max_ratio":-1,"max_seeding_time_enabled":false,"max_seeding_time":-1,"max_ratio_act":0})).into_response(),
        "/api/v2/torrents/categories" => Json(json!({"tv":{"savePath":"/private/tv"},"movies":{"savePath":"/private/movies"}})).into_response(),
        _ => StatusCode::NOT_FOUND.into_response(),
    }
}
async fn serve(app: Router) -> (String, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (base, task)
}
async fn request(
    client: &reqwest::Client,
    base: &str,
    method: &str,
    path: &str,
    body: Option<Value>,
) -> (u16, Value) {
    let mut req = client.request(method.parse().unwrap(), format!("{base}{path}"));
    if let Some(body) = body {
        req = req
            .header("Content-Type", "application/json")
            .body(body.to_string());
    }
    let response = req.send().await.unwrap();
    let status = response.status().as_u16();
    let text = response.text().await.unwrap();
    assert!(!text.contains("PRIVATE_UPSTREAM_ERROR"));
    assert!(!text.contains(PROVIDER_SECRET));
    (
        status,
        serde_json::from_str(&text).unwrap_or_else(|_| panic!("non-JSON {status}: {text}")),
    )
}
async fn count(c: &libsql::Connection, table: &str) -> i64 {
    c.query(&format!("SELECT count(*) FROM {table}"), ())
        .await
        .unwrap()
        .next()
        .await
        .unwrap()
        .unwrap()
        .get(0)
        .unwrap()
}

#[tokio::test]
async fn selected_add_validates_the_scoped_folder_before_creation_without_changing_declarations() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let scratch = Scratch::new();
    let tv = scratch.0.join("tv");
    let movies = scratch.0.join("movies");
    let outside = scratch.0.join("tv-other");
    for root in [&tv, &movies, &outside] {
        std::fs::create_dir(root).unwrap();
    }
    std::fs::create_dir(tv.join("existing")).unwrap();
    std::fs::create_dir(tv.join("denied")).unwrap();
    std::fs::create_dir(movies.join("nested")).unwrap();
    std::fs::write(tv.join("file"), b"keep").unwrap();
    symlink(&outside, tv.join("link")).unwrap();
    symlink(&tv, scratch.0.join("alias")).unwrap();
    let db = Arc::new(
        Database::open_local(scratch.0.join("library.db"))
            .await
            .unwrap(),
    );
    let c = db.connect().await.unwrap();
    c.execute(
        "INSERT INTO root_folders(id,media_type,path) VALUES (1,'tv',?),(2,'movies',?),(3,'tv',?)",
        [
            tv.to_str().unwrap(),
            movies.to_str().unwrap(),
            scratch.0.join("alias").to_str().unwrap(),
        ],
    )
    .await
    .unwrap();
    c.execute(
        "INSERT INTO quality_profiles(id,media_type,name) VALUES(1,'tv','TV'),(2,'movies','Films')",
        (),
    )
    .await
    .unwrap();
    let mock = Arc::new(Mock::default());
    let (origin, upstream) = serve(
        Router::new()
            .route("/shows/en/{id}", get(tv_detail))
            .route("/movie/{id}", get(movie_detail))
            .with_state(mock.clone()),
    )
    .await;
    let metadata = Arc::new(
        hrrdarr::metadata::MetadataClient::with_origins(
            &format!("{origin}/"),
            &format!("{origin}/"),
        )
        .unwrap(),
    );
    let (base, server) =
        serve(library::router(db.clone()).merge(library::metadata_router(db, metadata))).await;
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(10))
        .build()
        .unwrap();
    let series = "/api/v1/tv/series/lookup";
    let film = "/api/v1/movies/lookup";
    let add = |root, path: PathBuf, create| {
        json!({
            "tvdb_id":101, "path":path, "root_folder_id":root, "create_folder":create
        })
    };
    std::fs::set_permissions(tv.join("denied"), std::fs::Permissions::from_mode(0o000)).unwrap();
    // Some privileged test runners can still open a mode-000 directory. Do not
    // submit a valid addition in that case, since it would consume the fixture.
    match std::fs::read_dir(tv.join("denied")) {
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
            let (status, error) = request(
                &client,
                &base,
                "POST",
                series,
                Some(add(1, tv.join("denied"), false)),
            )
            .await;
            assert_eq!(status, 422);
            assert_eq!(error["error"]["code"], "library_folder_unavailable");
            assert!(!error.to_string().contains(scratch.0.to_str().unwrap()));
        }
        Err(e) => panic!("permission probe failed: {e}"),
        Ok(_) => eprintln!("permission denial unavailable for this process"),
    }
    for (route, body, status, code) in [
        (
            series,
            add(1, tv.join("missing"), false),
            422,
            "library_folder_missing",
        ),
        (
            series,
            add(1, tv.join("unknown/child"), true),
            422,
            "library_folder_unavailable",
        ),
        (
            series,
            add(1, tv.join("file"), true),
            422,
            "library_folder_unavailable",
        ),
        (
            series,
            add(1, tv.join("link"), true),
            422,
            "library_folder_unavailable",
        ),
        (
            series,
            add(1, tv.join("link/escape"), true),
            422,
            "library_folder_unavailable",
        ),
        (
            series,
            add(3, scratch.0.join("alias/escape"), true),
            422,
            "library_folder_unavailable",
        ),
        (series, add(1, tv.clone(), true), 400, "invalid_request"),
        (
            series,
            add(1, outside.join("prefix"), true),
            400,
            "invalid_request",
        ),
        (
            series,
            add(1, tv.join("../escape"), true),
            400,
            "invalid_request",
        ),
        (
            series,
            add(2, movies.join("wrong"), true),
            404,
            "root_not_found",
        ),
        (
            series,
            add(99, tv.join("unknown"), true),
            404,
            "root_not_found",
        ),
        (
            series,
            add(0, tv.join("unknown"), true),
            400,
            "invalid_request",
        ),
        (
            series,
            json!({"tvdb_id":101,"path":tv.join("missing"),"create_folder":true}),
            400,
            "invalid_request",
        ),
        (
            series,
            json!({"tvdb_id":101,"path":tv.join("missing"),"root_folder_id":null}),
            400,
            "invalid_request",
        ),
        (
            film,
            json!({"tmdb_id":101,"path":tv.join("wrong"),"root_folder_id":1,"create_folder":true}),
            404,
            "root_not_found",
        ),
    ] {
        let (actual, error) = request(&client, &base, "POST", route, Some(body.clone())).await;
        assert_eq!(actual, status, "{body}: {error}");
        assert_eq!(error["error"]["code"], code, "{body}: {error}");
        assert!(!error.to_string().contains(scratch.0.to_str().unwrap()));
    }
    std::fs::set_permissions(tv.join("denied"), std::fs::Permissions::from_mode(0o700)).unwrap();
    assert!(mock.requests.lock().unwrap().is_empty());
    assert_eq!(count(&c, "series").await, 0);
    assert_eq!(count(&c, "movies").await, 0);
    for path in [
        tv.join("missing"),
        tv.join("unknown"),
        tv.join("escape"),
        outside.join("escape"),
        outside.join("prefix"),
        movies.join("wrong"),
        tv.join("wrong"),
        scratch.0.join("escape"),
    ] {
        assert!(!path.exists(), "{path:?}");
    }
    assert_eq!(std::fs::read(tv.join("file")).unwrap(), b"keep");

    // A conflicting movie declaration owns its (not yet created) path across both domains.
    let (status, _) = request(
        &client,
        &base,
        "POST",
        "/api/v1/movies",
        Some(json!({
            "title":"Other","tmdb_id":777,"path":tv.join("occupied")
        })),
    )
    .await;
    assert_eq!(status, 201);
    let (status, error) = request(
        &client,
        &base,
        "POST",
        series,
        Some(add(1, tv.join("occupied"), true)),
    )
    .await;
    assert_eq!(status, 409, "{error}");
    assert_eq!(error["error"]["code"], "library_conflict");
    assert!(!tv.join("occupied").exists());
    let mut invalid = add(1, tv.join("bad-profile"), true);
    invalid["settings"] = json!({"quality_profile_id":2});
    assert_eq!(
        request(&client, &base, "POST", series, Some(invalid))
            .await
            .0,
        400
    );
    assert!(!tv.join("bad-profile").exists());
    let mut existing = add(1, tv.join("existing"), false);
    existing["settings"] = json!({"quality_profile_id":1,"monitored":false});
    let (status, item) = request(&client, &base, "POST", series, Some(existing)).await;
    assert_eq!(status, 201, "{item}");
    assert_eq!(item["settings"]["quality_profile_id"], 1);
    assert_eq!(item["monitored"], false);
    for id in [101, 202] {
        // 101 duplicates the owner, 202 duplicates external episodes on a different owner.
        let mut duplicate = add(1, tv.join("duplicate"), true);
        duplicate["tvdb_id"] = json!(id);
        assert_eq!(
            request(&client, &base, "POST", series, Some(duplicate))
                .await
                .0,
            409
        );
        assert!(!tv.join("duplicate").exists());
    }
    let leaf = movies.join("nested/Movie");
    let payload = json!({"tmdb_id":101,"root_folder_id":2,"create_folder":true,
        "path":format!("{}//nested/Movie/",movies.display()),"settings":{"quality_profile_id":2}});
    let (status, item) = request(&client, &base, "POST", film, Some(payload)).await;
    assert_eq!(status, 201, "{item}");
    assert_eq!(item["path"], leaf.to_str().unwrap());
    assert_eq!(item["settings"]["quality_profile_id"], 2);
    assert!(leaf.is_dir());
    let declared = tv.join("declaration-only");
    let (status, item) = request(
        &client,
        &base,
        "POST",
        series,
        Some(json!({"tvdb_id":303,"path":declared})),
    )
    .await;
    assert_eq!(status, 201, "{item}");
    assert!(!declared.exists());
    assert_eq!(count(&c, "series").await, 2);
    assert_eq!(count(&c, "movies").await, 2);
    server.abort();
    upstream.abort();
}

#[tokio::test]
async fn lookup_does_not_create_under_a_reassigned_or_replaced_root() {
    let scratch = Scratch::new();
    let root = scratch.0.join("root");
    std::fs::create_dir(&root).unwrap();
    let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
    let c = db.connect().await.unwrap();
    c.execute(
        "INSERT INTO root_folders(id,media_type,path) VALUES (1,'tv',?)",
        [root.to_str().unwrap()],
    )
    .await
    .unwrap();
    let replace = root.clone();
    let parent = scratch.0.clone();
    let writer = c.clone();
    let (origin, upstream) = serve(
        Router::new()
            .route(
                "/shows/en/101",
                get(move || {
                    let writer = writer.clone();
                    let parent = parent.clone();
                    async move {
                        // The target is still under this path. Checking containment alone is not a fence.
                        writer
                            .execute(
                                "UPDATE root_folders SET path=? WHERE id=1",
                                [parent.to_str().unwrap()],
                            )
                            .await
                            .unwrap();
                        Json(show())
                    }
                }),
            )
            .route(
                "/shows/en/202",
                get(move || {
                    let replace = replace.clone();
                    async move {
                        std::fs::rename(&replace, replace.with_file_name("retired")).unwrap();
                        std::fs::create_dir(&replace).unwrap();
                        let mut body = show();
                        body["tvdbId"] = json!(202);
                        Json(body)
                    }
                }),
            ),
    )
    .await;
    let metadata = Arc::new(
        hrrdarr::metadata::MetadataClient::with_origins(
            &format!("{origin}/"),
            &format!("{origin}/"),
        )
        .unwrap(),
    );
    let (base, server) = serve(library::metadata_router(db, metadata)).await;
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(10))
        .build()
        .unwrap();
    for id in [101, 202] {
        c.execute(
            "UPDATE root_folders SET path=? WHERE id=1",
            [root.to_str().unwrap()],
        )
        .await
        .unwrap();
        let (status, error) = request(
            &client,
            &base,
            "POST",
            "/api/v1/tv/series/lookup",
            Some(json!({
                "tvdb_id":id,"path":root.join("leaf"),"root_folder_id":1,"create_folder":true
            })),
        )
        .await;
        assert_eq!(status, 409, "{error}");
        assert!(!root.join("leaf").exists());
        assert!(!scratch.0.join("retired/leaf").exists());
        assert_eq!(count(&c, "series").await, 0);
    }
    server.abort();
    upstream.abort();
}

#[tokio::test]
async fn lookup_selected_add_and_safe_import_create_both_domain_targets() {
    let scratch = Scratch::new();
    let mock = Arc::new(Mock::default());
    let upstream = Router::new()
        .route("/shows/en/{id}", get(tv_detail))
        .route("/search/en", get(tv_search))
        .route("/movie/{id}", get(movie_detail))
        .route("/search", get(movie_search))
        .with_state(mock.clone());
    let (origin, upstream_task) = serve(upstream).await;
    let metadata = Arc::new(
        hrrdarr::metadata::MetadataClient::with_origins(
            &format!("{origin}/"),
            &format!("{origin}/"),
        )
        .unwrap(),
    );
    let path = scratch.0.join("library.db");
    let db = Arc::new(Database::open_local(&path).await.unwrap());
    let c = db.connect().await.unwrap();
    let provider_mock = Arc::new(ProviderMock::default());
    let (provider_origin, provider_task) = serve(
        Router::new()
            .fallback(provider_upstream)
            .with_state(provider_mock.clone()),
    )
    .await;
    let key = Arc::new(providers::CredentialKey::from_hex(&"42".repeat(32)).unwrap());
    let app = library::router(db.clone())
        .merge(library::metadata_router(db.clone(), metadata))
        .merge(episodes::router(db.clone()))
        .merge(import::router(db.clone()))
        .merge(providers::router(db.clone(), Some(key.clone())));
    let (base, api_task) = serve(app).await;
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(15))
        .build()
        .unwrap();
    let mut provider_results = Vec::new();
    for implementation in ["torznab", "newznab", "qbittorrent"] {
        let endpoint = if implementation == "qbittorrent" {
            provider_origin.clone()
        } else {
            format!("{provider_origin}/{implementation}")
        };
        let settings = if implementation == "qbittorrent" {
            let scope = |category| json!({"category":category,"imported_category":null,"recent_priority":0,"older_priority":1});
            json!({"implementation":implementation,"endpoint":endpoint,"tv":scope("tv"),"movies":scope("movies")})
        } else {
            json!({"implementation":implementation,"endpoint":endpoint,"tv":{"categories":[5030],"anime_categories":[]},"movies":{"categories":[2000]}})
        };
        let (status,created)=request(&client,&base,"POST","/api/v1/providers",Some(json!({"name":implementation,"enabled":true,"priority":1,"settings":settings,"credentials":{"kind":"api_key","api_key":PROVIDER_SECRET}}))).await;
        assert_eq!(status, 201, "{created}");
        assert_eq!(created["test_status"], "never_tested");
        let route = format!("/api/v1/providers/{}", created["id"].as_str().unwrap());
        provider_mock.fail.store(1, Ordering::SeqCst);
        let (status, error) = request(&client, &base, "POST", &format!("{route}/test"), None).await;
        assert_eq!(status, 502, "{error}");
        let (_, failed) = request(&client, &base, "GET", &route, None).await;
        assert_eq!(failed["test_status"], "failure");
        assert_eq!(failed["revision"], 1);
        provider_mock.fail.store(0, Ordering::SeqCst);
        let (status, tested) =
            request(&client, &base, "POST", &format!("{route}/test"), None).await;
        assert_eq!(status, 200, "{tested}");
        assert_eq!(tested["result"]["domains"], json!(["tv", "movies"]));
        let (_, saved) = request(&client, &base, "GET", &route, None).await;
        assert_eq!(saved["test_status"], "success");
        assert_eq!(saved["last_test"]["revision"], 1);
        provider_results.push((route, saved));
    }
    {
        let requests = provider_mock.requests.lock().unwrap();
        for implementation in ["torznab", "newznab"] {
            for category in ["5030", "2000"] {
                assert!(
                    requests
                        .iter()
                        .any(|(path, q)| path == &format!("/{implementation}")
                            && q.get("cat").is_some_and(|v| v == category)),
                    "missing {implementation}/{category} authenticated feed probe"
                );
            }
        }
        assert!(
            requests
                .iter()
                .any(|(path, _)| path == "/api/v2/torrents/categories")
        );
        for category in ["tv", "movies"] {
            assert!(
                requests
                    .iter()
                    .any(|(path, q)| path == "/api/v2/torrents/info"
                        && q.get("category").is_some_and(|v| v == category)),
                "missing client scope probe {category}"
            );
        }
    }
    let tv_root = scratch.0.join("tv");
    let movie_root = scratch.0.join("movie");
    let incoming = scratch.0.join("incoming");
    for root in [&tv_root, &movie_root, &incoming] {
        std::fs::create_dir(root).unwrap();
    }
    let tv_add = json!({"tvdb_id":101,"path":tv_root,"settings":{"monitored":false,"seasons":[{"number":0,"monitored":false},{"number":1,"monitored":true}]}});
    let movie_add = json!({"tmdb_id":101,"path":movie_root,"settings":{"monitored":false,"minimum_availability":"released"}});
    for endpoint in ["/api/v1/tv/series/lookup", "/api/v1/movies/lookup"] {
        let (status, found) = request(
            &client,
            &base,
            "GET",
            &format!("{endpoint}?term=Fixture"),
            None,
        )
        .await;
        assert_eq!(status, 200, "{found}");
        assert_eq!(found.as_array().unwrap().len(), 1);
        assert_eq!(found[0]["external_id"], 101);
        assert_eq!(
            found[0]["media_type"],
            if endpoint.contains("tv/series") {
                "tv"
            } else {
                "movies"
            }
        );
        assert_eq!(
            found[0]["title"],
            if endpoint.contains("tv/series") {
                "Fixture series"
            } else {
                "Fixture movie"
            }
        );
        let (status, empty) = request(
            &client,
            &base,
            "GET",
            &format!("{endpoint}?term=empty"),
            None,
        )
        .await;
        assert_eq!(status, 200, "{empty}");
        assert_eq!(empty, json!([]));
        for mode in [4, 5] {
            mock.mode.store(mode, Ordering::SeqCst);
            assert_eq!(
                request(
                    &client,
                    &base,
                    "GET",
                    &format!("{endpoint}?term=Fixture"),
                    None
                )
                .await
                .0,
                502
            );
        }
        mock.mode.store(0, Ordering::SeqCst);
        let requests = mock.requests.lock().unwrap().len();
        assert_eq!(
            request(
                &client,
                &base,
                "GET",
                &format!("{endpoint}?term={}", "x".repeat(257)),
                None
            )
            .await
            .0,
            400
        );
        assert_eq!(mock.requests.lock().unwrap().len(), requests);
        for suffix in ["?term=", "?term=x&unknown=true", "/0", "/-1"] {
            let (status, error) =
                request(&client, &base, "GET", &format!("{endpoint}{suffix}"), None).await;
            assert_eq!(status, 400, "{error}");
        }
        let (status, error) =
            request(&client, &base, "GET", &format!("{endpoint}/9999"), None).await;
        assert_eq!(status, 404, "{error}");
    }
    for mode in [1, 2, 3, 6, 7] {
        mock.mode.store(mode, Ordering::SeqCst);
        let (status, error) = request(
            &client,
            &base,
            "POST",
            "/api/v1/tv/series/lookup",
            Some(tv_add.clone()),
        )
        .await;
        assert!(status >= 400, "{error}");
        if mode == 1 {
            let (status, error) = request(
                &client,
                &base,
                "POST",
                "/api/v1/movies/lookup",
                Some(movie_add.clone()),
            )
            .await;
            assert_eq!(status, 502, "{error}");
        }
        for table in [
            "series",
            "seasons",
            "episodes",
            "library_settings",
            "movies",
            "movie_metadata",
        ] {
            assert_eq!(count(&c, table).await, 0);
        }
    }
    mock.mode.store(0, Ordering::SeqCst);
    let mut forged = tv_add.clone();
    forged["episodes"] = json!([]);
    assert_eq!(
        request(
            &client,
            &base,
            "POST",
            "/api/v1/tv/series/lookup",
            Some(forged)
        )
        .await
        .0,
        400
    );
    for (route, body, table) in [
        ("/api/v1/tv/series/lookup", tv_add.clone(), "episodes"),
        (
            "/api/v1/movies/lookup",
            movie_add.clone(),
            "library_settings",
        ),
    ] {
        c.execute_batch(&format!("CREATE TRIGGER late_failure BEFORE INSERT ON {table} BEGIN SELECT RAISE(ABORT,'PRIVATE_UPSTREAM_ERROR');END;")).await.unwrap();
        assert_eq!(
            request(&client, &base, "POST", route, Some(body)).await.0,
            500
        );
        for table in [
            "series",
            "seasons",
            "episodes",
            "library_settings",
            "movies",
            "movie_metadata",
        ] {
            assert_eq!(count(&c, table).await, 0);
        }
        c.execute("DROP TRIGGER late_failure", ()).await.unwrap();
    }
    let (status, tv) = request(
        &client,
        &base,
        "POST",
        "/api/v1/tv/series/lookup",
        Some(tv_add.clone()),
    )
    .await;
    assert_eq!(status, 201, "{tv}");
    assert_eq!(tv["title"], "Fixture series");
    assert_eq!(tv["monitored"], false);
    let tv_id = tv["id"].as_i64().unwrap();
    let (status, movie) = request(
        &client,
        &base,
        "POST",
        "/api/v1/movies/lookup",
        Some(movie_add.clone()),
    )
    .await;
    assert_eq!(status, 201, "{movie}");
    assert_eq!(movie["title"], "Fixture movie");
    assert_eq!(movie["monitored"], false);
    let movie_id = movie["id"].as_i64().unwrap();
    let (status, episode_page) = request(
        &client,
        &base,
        "GET",
        &format!("/api/v1/episodes?series_id={tv_id}"),
        None,
    )
    .await;
    assert_eq!(status, 200, "{episode_page}");
    let episode_items = episode_page["items"].as_array().unwrap();
    assert_eq!(episode_items.len(), 2);
    let special = episode_items.iter().find(|e| e["season"] == 0).unwrap();
    let pilot = episode_items.iter().find(|e| e["season"] == 1).unwrap();
    assert_eq!(special["monitored"], false);
    assert_eq!(pilot["monitored"], true);
    let episode_id = special["id"].as_i64().unwrap();
    assert_eq!(episode_id, movie_id);
    for (domain, id, root, read_path) in [
        (
            "episode",
            episode_id,
            &tv_root,
            format!("/api/v1/tv/series/{tv_id}"),
        ),
        (
            "movie",
            movie_id,
            &movie_root,
            format!("/api/v1/movies/{movie_id}"),
        ),
    ] {
        let source = incoming.join(format!("{domain}.mkv"));
        let destination = root.join("imported.mkv");
        let bytes = format!("isolated {domain} media").into_bytes();
        std::fs::write(&source, &bytes).unwrap();
        let (status,preview)=request(&client,&base,"POST","/api/v1/imports",Some(json!({"target":{"media_type":domain,"id":id},"source":source,"destination":destination,"mode":"copy"}))).await;
        assert_eq!(status, 202, "{preview}");
        let execute = format!(
            "/api/v1/imports/{}/execute",
            preview["id"].as_str().unwrap()
        );
        let (status, result) = request(&client, &base, "POST", &execute, None).await;
        assert_eq!(status, 200, "{result}");
        assert_eq!(result["status"], "complete");
        assert_eq!(std::fs::read(&source).unwrap(), bytes);
        assert_eq!(std::fs::read(&destination).unwrap(), bytes);
        let (_, before) = request(&client, &base, "GET", &read_path, None).await;
        assert_eq!(before["statistics"]["file_count"], 1);
        assert_eq!(before["monitored"], false);
        let (route, body) = if domain == "episode" {
            ("/api/v1/tv/series/lookup", tv_add.clone())
        } else {
            ("/api/v1/movies/lookup", movie_add.clone())
        };
        assert_eq!(
            request(&client, &base, "POST", route, Some(body)).await.0,
            409
        );
        assert_eq!(
            request(&client, &base, "GET", &read_path, None).await.1,
            before
        );
        assert_eq!(std::fs::read(&destination).unwrap(), bytes);
    }
    let (status, error) = request(
        &client,
        &base,
        "POST",
        "/api/v1/tv/series/lookup",
        Some(json!({"tvdb_id":202,"path":scratch.0.join("other-series")})),
    )
    .await;
    assert_eq!(status, 409, "{error}");
    assert_eq!(count(&c, "series").await, 1);
    assert_eq!(count(&c, "episodes").await, 2);
    let (status, upcoming) = request(
        &client,
        &base,
        "POST",
        "/api/v1/tv/series/lookup",
        Some(json!({"tvdb_id":303,"path":scratch.0.join("upcoming")})),
    )
    .await;
    assert_eq!(status, 201, "{upcoming}");
    assert_eq!(upcoming["statistics"]["total_episode_count"], 0);
    assert_eq!(count(&c, "import_history").await, 2);
    api_task.abort();
    let _ = api_task.await;
    drop(c);
    drop(db);
    let reopened = Arc::new(Database::open_local(&path).await.unwrap());
    let c = reopened.connect().await.unwrap();
    for (table, expected) in [
        ("series", 2),
        ("movies", 1),
        ("episodes", 2),
        ("episode_files", 1),
        ("movie_files", 1),
        ("import_history", 2),
    ] {
        assert_eq!(count(&c, table).await, expected);
    }
    let (reopened_base, reopened_task) = serve(
        providers::router(reopened.clone(), Some(key)).merge(library::router(reopened.clone())),
    )
    .await;
    for (route, expected) in provider_results {
        assert_eq!(
            request(&client, &reopened_base, "GET", &route, None).await,
            (200, expected)
        );
    }
    for route in [
        format!("/api/v1/tv/series/{tv_id}"),
        format!("/api/v1/movies/{movie_id}"),
    ] {
        let (status, item) = request(&client, &reopened_base, "GET", &route, None).await;
        assert_eq!(status, 200);
        assert_eq!(item["statistics"]["file_count"], 1);
        assert_eq!(item["monitored"], false);
    }
    assert_eq!(
        std::fs::read(tv_root.join("imported.mkv")).unwrap(),
        b"isolated episode media"
    );
    assert_eq!(
        std::fs::read(movie_root.join("imported.mkv")).unwrap(),
        b"isolated movie media"
    );
    reopened_task.abort();
    let _ = reopened_task.await;
    provider_task.abort();
    let _ = provider_task.await;
    upstream_task.abort();
    let _ = upstream_task.await;
}

#[tokio::test]
async fn tv_original_language_survives_lookup_add_refresh_failure_and_reopen() {
    async fn scalar(c: &libsql::Connection, sql: &str) -> i64 {
        c.query(sql, ())
            .await
            .unwrap()
            .next()
            .await
            .unwrap()
            .unwrap()
            .get(0)
            .unwrap()
    }
    use hrrdarr::library::refresh::{self, Details, Target};
    let scratch = Scratch::new();
    let source = Arc::new(Mutex::new(show()));
    source.lock().unwrap()["originalLanguage"] = json!("ara");
    source.lock().unwrap()["network"] = json!(" RÚV ");
    source.lock().unwrap()["runtime"] = json!(0);
    source.lock().unwrap()["originalCountry"] = json!("isl");
    source.lock().unwrap()["status"] = json!("Ended");
    source.lock().unwrap()["genres"] = json!(["Drama", "drama", "Comedy"]);
    let upstream = Router::new()
        .route(
            "/shows/en/{id}",
            get(|State(source): State<Arc<Mutex<Value>>>| async move {
                Json(source.lock().unwrap().clone())
            }),
        )
        .with_state(source.clone());
    let (origin, upstream_task) = serve(upstream).await;
    let metadata = Arc::new(
        hrrdarr::metadata::MetadataClient::with_origins(
            &format!("{origin}/"),
            &format!("{origin}/"),
        )
        .unwrap(),
    );
    let path = scratch.0.join("db");
    let db = Arc::new(Database::open_local(&path).await.unwrap());
    let (base, api_task) = serve(
        library::router(db.clone()).merge(library::metadata_router(db.clone(), metadata.clone())),
    )
    .await;
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(15))
        .build()
        .unwrap();
    let root = scratch.0.join("tv");
    std::fs::create_dir(&root).unwrap();
    let (status, added) = request(
        &client,
        &base,
        "POST",
        "/api/v1/tv/series/lookup",
        Some(json!({"tvdb_id":101,"path":root,"settings":{"monitored":false}})),
    )
    .await;
    assert_eq!(status, 201, "{added}");
    let id = added["id"].as_i64().unwrap();
    assert_eq!(added["runtime"], 0);
    let c = db.connect().await.unwrap();
    assert_eq!(scalar(&c, "SELECT original_language FROM series").await, 26); // TV Arabic is 26; movies use 31.
    assert_eq!(scalar(&c, "SELECT count(*) FROM series WHERE network=' RÚV ' AND original_country='ISL' AND status='ended' AND genres_json='[\"Comedy\",\"Drama\"]'").await, 1);
    c.execute_batch("INSERT INTO tags(id,media_type,label) VALUES(1,'tv','keep'); INSERT INTO series_tags(series_id,tag_id) SELECT id,1 FROM series;").await.unwrap();
    c.execute(
        "INSERT INTO episode_files(id,series_id,path)VALUES(1,?,'/owned-fixture/original.mkv')",
        [id],
    )
    .await
    .unwrap();
    c.execute(
        "UPDATE episodes SET episode_file_id=1 WHERE tvdb_id=502",
        (),
    )
    .await
    .unwrap();
    let captured = refresh::capture(&c, Target::Tv { series_id: id })
        .await
        .unwrap();
    for wire in [
        Some(json!("ISL")),
        None,
        Some(Value::Null),
        Some(json!("zz")),
        Some(json!("English")),
        Some(json!("")),
    ] {
        let mut body = show();
        if let Some(wire) = wire {
            body["originalLanguage"] = wire;
        }
        *source.lock().unwrap() = body;
        let detail = metadata.series(101).await.unwrap();
        let tx = c.transaction().await.unwrap();
        refresh::apply(&tx, &captured, Details::Series(detail))
            .await
            .unwrap();
        tx.commit().await.unwrap();
        assert_eq!(scalar(&c, "SELECT original_language FROM series").await, 9);
        assert_eq!(scalar(&c, "SELECT runtime FROM series").await, 0);
        assert_eq!(scalar(&c, "SELECT monitored FROM series").await, 0);
        assert_eq!(
            scalar(&c, "SELECT episode_file_id FROM episodes WHERE tvdb_id=502").await,
            1
        );
    }
    // Series runtime is minutes; zero is supplied data, and null/absent retains it.
    for wire in [Some(json!(i64::from(i32::MAX))), None, Some(Value::Null)] {
        let mut body = show();
        if let Some(wire) = wire {
            body["runtime"] = wire;
        }
        *source.lock().unwrap() = body;
        let tx = c.transaction().await.unwrap();
        refresh::apply(
            &tx,
            &captured,
            Details::Series(metadata.series(101).await.unwrap()),
        )
        .await
        .unwrap();
        tx.commit().await.unwrap();
        assert_eq!(
            scalar(&c, "SELECT runtime FROM series").await,
            i64::from(i32::MAX)
        );
        let (status, projected) = request(
            &client,
            &base,
            "GET",
            &format!("/api/v1/tv/series/{id}"),
            None,
        )
        .await;
        assert_eq!(status, 200);
        assert_eq!(projected["runtime"], i64::from(i32::MAX));
    }
    for runtime in [
        json!(-1),
        json!(i64::from(i32::MAX) + 1),
        json!(0.5),
        json!("45"),
    ] {
        source.lock().unwrap()["runtime"] = runtime;
        assert!(metadata.series(101).await.is_err());
        assert_eq!(
            scalar(&c, "SELECT runtime FROM series").await,
            i64::from(i32::MAX)
        );
    }
    source
        .lock()
        .unwrap()
        .as_object_mut()
        .unwrap()
        .remove("runtime");
    // All sparse language-only responses also preserve the other known facts.
    assert_eq!(scalar(&c, "SELECT count(*) FROM series WHERE network=' RÚV ' AND original_country='ISL' AND status='ended' AND genres_json='[\"Comedy\",\"Drama\"]'").await, 1);
    // A successful supplied status restores an owner previously marked deleted.
    c.execute("UPDATE series SET status='deleted' WHERE tvdb_id=101", ())
        .await
        .unwrap();
    for genres in [json!([]), Value::Null] {
        let mut body = show();
        body["genres"] = genres;
        body["network"] = json!("New network");
        body["status"] = json!("Novel running status");
        *source.lock().unwrap() = body;
        let tx = c.transaction().await.unwrap();
        refresh::apply(
            &tx,
            &captured,
            Details::Series(metadata.series(101).await.unwrap()),
        )
        .await
        .unwrap();
        tx.commit().await.unwrap();
        assert_eq!(scalar(&c, "SELECT count(*) FROM series WHERE network='New network' AND status='continuing' AND original_country='ISL' AND genres_json='[]'").await, 1);
        assert_eq!(
            scalar(&c, "SELECT count(*) FROM series_tags WHERE tag_id=1").await,
            1
        );
    }
    // Invalid producer values never enter the write transaction.
    for wire in [
        json!(31),
        json!({"id":26}),
        json!("ar/private"),
        json!("x".repeat(33)),
    ] {
        source.lock().unwrap()["originalLanguage"] = wire;
        assert!(metadata.series(101).await.is_err());
        assert_eq!(scalar(&c, "SELECT original_language FROM series").await, 9);
    }
    source.lock().unwrap()["originalLanguage"] = json!("ar");
    source.lock().unwrap()["title"] = json!("Must roll back");
    source.lock().unwrap()["runtime"] = json!(0);
    source.lock().unwrap()["network"] = json!("Rollback network");
    source.lock().unwrap()["genres"] = json!(["Rollback"]);
    c.execute_batch("CREATE TRIGGER fixture_metadata_failure BEFORE UPDATE ON episodes BEGIN SELECT RAISE(ABORT,'fixture late failure'); END;").await.unwrap();
    source.lock().unwrap()["episodes"][1]["title"] = json!("Changed");
    let tx = c.transaction().await.unwrap();
    assert!(
        refresh::apply(
            &tx,
            &captured,
            Details::Series(metadata.series(101).await.unwrap())
        )
        .await
        .is_err()
    );
    tx.rollback().await.unwrap();
    assert_eq!(
        scalar(&c, "SELECT runtime FROM series").await,
        i64::from(i32::MAX)
    );
    assert_eq!(scalar(&c, "SELECT count(*) FROM series WHERE network='New network' AND genres_json='[]' AND status='continuing'").await, 1);
    assert_eq!(scalar(&c, "SELECT original_language FROM series").await, 9);
    assert_eq!(
        scalar(
            &c,
            "SELECT count(*) FROM series WHERE title='Fixture series'"
        )
        .await,
        1
    );
    c.execute("DROP TRIGGER fixture_metadata_failure", ())
        .await
        .unwrap();
    // New library with absent metadata remains NULL, not English or inherited from the first series.
    let mut absent = show();
    absent["tvdbId"] = json!(303);
    absent["episodes"] = json!([]);
    absent["seasons"] = json!([]);
    *source.lock().unwrap() = absent;
    let root = scratch.0.join("absent");
    std::fs::create_dir(&root).unwrap();
    let (status, added) = request(
        &client,
        &base,
        "POST",
        "/api/v1/tv/series/lookup",
        Some(json!({"tvdb_id":303,"path":root})),
    )
    .await;
    assert_eq!(status, 201, "{added}");
    assert!(added["runtime"].is_null());
    assert_eq!(
        scalar(
            &c,
            "SELECT count(*) FROM series WHERE tvdb_id=303 AND original_language IS NULL"
        )
        .await,
        1
    );
    api_task.abort();
    let _ = api_task.await;
    upstream_task.abort();
    let _ = upstream_task.await;
    drop(c);
    drop(db);
    let db = Database::open_local(&path).await.unwrap();
    let c = db.connect().await.unwrap();
    assert_eq!(
        scalar(&c, "SELECT runtime FROM series WHERE tvdb_id=101").await,
        i64::from(i32::MAX)
    );
    assert_eq!(
        scalar(
            &c,
            "SELECT count(*) FROM series WHERE tvdb_id=303 AND runtime IS NULL"
        )
        .await,
        1
    );
    assert_eq!(scalar(&c, "SELECT count(*) FROM series WHERE tvdb_id=101 AND network='New network' AND genres_json='[]' AND status='continuing'").await, 1);
    assert_eq!(
        scalar(&c, "SELECT count(*) FROM series_tags WHERE tag_id=1").await,
        1
    );
    assert_eq!(
        scalar(&c, "SELECT original_language FROM series WHERE tvdb_id=101").await,
        9
    );
    assert_eq!(
        scalar(
            &c,
            "SELECT count(*) FROM series WHERE tvdb_id=303 AND original_language IS NULL"
        )
        .await,
        1
    );
    assert_eq!(
        scalar(&c, "SELECT episode_file_id FROM episodes WHERE tvdb_id=502").await,
        1
    );
}

#[tokio::test]
async fn dvd_order_add_refresh_and_edit_preserve_episode_identity() {
    let scratch = Scratch::new();
    let upstream = Router::new().route(
        "/shows/en/101",
        get(|| async {
            let mut body = show();
            for (index, episode) in body["episodes"]
                .as_array_mut()
                .unwrap()
                .iter_mut()
                .enumerate()
            {
                episode["dvdSeason"] = json!(1 - index);
                episode["dvdEpisodeNumber"] = json!(1);
            }
            Json(body)
        }),
    );
    let (origin, upstream_task) = serve(upstream).await;
    let origin = format!("{origin}/");
    let metadata =
        Arc::new(hrrdarr::metadata::MetadataClient::with_origins(&origin, &origin).unwrap());
    let db = Arc::new(
        Database::open_local(&scratch.0.join("library.db"))
            .await
            .unwrap(),
    );
    let (base, api_task) = serve(
        library::router(db.clone()).merge(library::metadata_router(db.clone(), metadata.clone())),
    )
    .await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let body =
        json!({"tvdb_id":101,"path":scratch.0.join("tv"),"settings":{"episode_order":"dvd"}});
    let (status, added) = request(
        &client,
        &base,
        "POST",
        "/api/v1/tv/series/lookup",
        Some(body),
    )
    .await;
    assert_eq!(status, 201, "{added}");
    assert_eq!(added["settings"]["episode_order"], "dvd");
    let id = added["id"].as_i64().unwrap();
    let c = db.connect().await.unwrap();
    let sql = "SELECT id,season,monitored FROM episodes WHERE tvdb_id=501";
    let row = c
        .query(sql, ())
        .await
        .unwrap()
        .next()
        .await
        .unwrap()
        .unwrap();
    let episode = row.get::<i64>(0).unwrap();
    assert_eq!(row.get::<i64>(1).unwrap(), 1);
    drop(row);
    let target = library::refresh::capture(&c, library::refresh::Target::Tv { series_id: id })
        .await
        .unwrap();
    let detail = metadata.series(101).await.unwrap();
    let tx = c.transaction().await.unwrap();
    library::refresh::apply(&tx, &target, library::refresh::Details::Series(detail))
        .await
        .unwrap();
    tx.commit().await.unwrap();
    drop(c);
    let path = format!("/api/v1/tv/series/{id}");
    for (order, season) in [("aired", 0), ("dvd", 1)] {
        let (status, saved) = request(
            &client,
            &base,
            "PUT",
            &path,
            Some(json!({"episode_order":order})),
        )
        .await;
        assert_eq!(status, 200, "{saved}");
        assert_eq!(saved["settings"]["episode_order"], order);
        let c = db.connect().await.unwrap();
        let row = c
            .query(sql, ())
            .await
            .unwrap()
            .next()
            .await
            .unwrap()
            .unwrap();
        assert_eq!(row.get::<i64>(0).unwrap(), episode);
        assert_eq!(row.get::<i64>(1).unwrap(), season);
        assert_eq!(row.get::<i64>(2).unwrap(), 1);
    }
    assert_eq!(
        request(
            &client,
            &base,
            "PUT",
            &path,
            Some(json!({"episode_order":"unknown"}))
        )
        .await
        .0,
        400
    );
    api_task.abort();
    upstream_task.abort();
}

#[tokio::test]
async fn a_default_add_leaves_specials_off_until_they_are_chosen() {
    for (settings, specials) in [
        (json!({}), false),
        (json!({"episode_monitor":"monitor_specials"}), true),
        (json!({"seasons":[{"number":0,"monitored":true}]}), true),
    ] {
        let scratch = Scratch::new();
        let upstream = Router::new()
            .route("/shows/en/{id}", get(tv_detail))
            .with_state(Arc::new(Mock::default()));
        let (origin, upstream_task) = serve(upstream).await;
        let origin = format!("{origin}/");
        let metadata = hrrdarr::metadata::MetadataClient::with_origins(&origin, &origin).unwrap();
        let path = scratch.0.join("library.db");
        let db = Arc::new(Database::open_local(&path).await.unwrap());
        let app = library::router(db.clone())
            .merge(library::metadata_router(db.clone(), Arc::new(metadata)));
        let (base, api_task) = serve(app).await;
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let body = json!({"tvdb_id":101,"path":scratch.0.join("tv"),"settings":settings});
        let route = "/api/v1/tv/series/lookup";
        let (status, added) = request(&client, &base, "POST", route, Some(body)).await;
        assert_eq!(status, 201, "{added}");
        assert_eq!(added["monitored"], true);
        let c = db.connect().await.unwrap();
        let mut rows = c
            .query(
                "SELECT s.number,s.monitored,e.monitored FROM seasons s JOIN episodes e ON e.series_id=s.series_id AND e.season=s.number ORDER BY s.number",
                (),
            )
            .await
            .unwrap();
        let mut flags = Vec::new();
        while let Some(row) = rows.next().await.unwrap() {
            let flag = |column| row.get::<i64>(column).unwrap() == 1;
            flags.push((row.get::<i64>(0).unwrap(), flag(1), flag(2)));
        }
        assert_eq!(
            flags,
            [(0, specials, specials), (1, true, true)],
            "{settings}"
        );
        api_task.abort();
        upstream_task.abort();
    }
}

#[tokio::test]
async fn lookup_results_identify_titles_and_mark_the_ones_already_in_the_library() {
    let scratch = Scratch::new();
    let poster = "https://artworks.thetvdb.com/banners/posters/1.jpg";
    let shows = json!([
        {"tvdbId":101,"title":"Same name","firstAired":"2006-01-01","network":"Harbor Net","status":"Ended",
         "overview":"x".repeat(500),"images":[{"coverType":"Poster","url":poster},{"coverType":"Banner","url":"https://artworks.thetvdb.com/banners/b.jpg"}]},
        {"tvdbId":102,"title":"Same name","images":"unexpected","overview":7},
        {"tvdbId":103,"title":"Owned","images":[{"coverType":"Poster","url":poster}]},
    ]);
    let upstream = Router::new().route(
        "/search/en",
        get(move || async move { Json(shows.clone()) }),
    );
    let (origin, upstream_task) = serve(upstream).await;
    let origin = format!("{origin}/");
    let metadata = hrrdarr::metadata::MetadataClient::with_origins(&origin, &origin).unwrap();
    let db = Arc::new(
        Database::open_local(scratch.0.join("library.db"))
            .await
            .unwrap(),
    );
    let c = db.connect().await.unwrap();
    // Refreshed titles own their complete source set; a search must not reduce it to a poster.
    c.execute_batch(
        "INSERT INTO series(id,tvdb_id,title,path) VALUES(7,103,'Owned','/tv/Owned');
         INSERT INTO artwork_sources(domain,owner_id,cover_type,remote_url,observed_at)
          VALUES('series',103,'fanart','https://artworks.thetvdb.com/f.jpg',0);",
    )
    .await
    .unwrap();
    let app = library::metadata_router(db.clone(), Arc::new(metadata));
    let (base, api_task) = serve(app).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let route = "/api/v1/tv/series/lookup?term=Same";
    let (status, found) = request(&client, &base, "GET", route, None).await;
    assert_eq!(status, 200, "{found}");
    assert_eq!(found[0]["studio"], "Harbor Net");
    assert_eq!(found[0]["status"], "ended");
    assert_eq!(found[0]["overview"], format!("{}…", "x".repeat(400)));
    assert_eq!(found[0]["poster"], "/api/v1/artwork/series/101/poster");
    assert_eq!(found[0]["library_id"], Value::Null);
    assert!(found[0].get("images").is_none(), "{found}");
    // An unexpected shape costs the fact, never the result.
    for field in ["overview", "studio", "status", "poster", "library_id"] {
        assert_eq!(found[1][field], Value::Null, "{field}");
    }
    assert_eq!(found[2]["library_id"], 7);
    assert_eq!(found[2]["poster"], Value::Null);
    let mut rows = c
        .query(
            "SELECT owner_id,cover_type FROM artwork_sources ORDER BY owner_id",
            (),
        )
        .await
        .unwrap();
    let mut sources = Vec::new();
    while let Some(row) = rows.next().await.unwrap() {
        sources.push((row.get::<i64>(0).unwrap(), row.get::<String>(1).unwrap()));
    }
    assert_eq!(sources, [(101, "poster".into()), (103, "fanart".into())]);
    // Searching again keeps the recorded source as it is.
    let (_, again) = request(&client, &base, "GET", route, None).await;
    assert_eq!(again[0]["poster"], found[0]["poster"]);
    assert_eq!(count(&c, "artwork_sources").await, 2);
    // A refresh that records the complete set while a search waits to write keeps all of it.
    c.execute_batch(
        "DELETE FROM artwork_sources WHERE owner_id=101;
         BEGIN IMMEDIATE;
         INSERT INTO artwork_sources(domain,owner_id,cover_type,remote_url,observed_at)
          VALUES('series',101,'fanart','https://artworks.thetvdb.com/g.jpg',0);",
    )
    .await
    .unwrap();
    let search = tokio::spawn({
        let (client, base) = (client.clone(), base.clone());
        async move { request(&client, &base, "GET", route, None).await }
    });
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    c.execute_batch("COMMIT").await.unwrap();
    let (status, raced) = search.await.unwrap();
    assert_eq!(status, 200, "{raced}");
    assert_eq!(raced[0]["poster"], Value::Null);
    assert_eq!(
        count(
            &c,
            "artwork_sources WHERE owner_id=101 AND cover_type='fanart'"
        )
        .await,
        1
    );
    assert_eq!(count(&c, "artwork_sources").await, 2);
    api_task.abort();
    upstream_task.abort();
}
