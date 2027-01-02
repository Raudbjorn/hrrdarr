use axum::{
    extract::{OriginalUri, State},
    http::{Method, StatusCode},
    response::{IntoResponse, Response},
};
use hrrdarr::{commands, db::Database, health, library, metadata::MetadataClient, providers};
use serde_json::{Value, json};
use std::{
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU8, Ordering},
    },
    time::Duration,
};
use tokio::task::JoinHandle;
struct Scratch(PathBuf);
impl Scratch {
    fn new() -> Self {
        let p = std::env::temp_dir().join(format!(
            "hrrdarr-metadata-commands-{}",
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir(&p).unwrap();
        Self(p)
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
struct Held404 {
    started: tokio::sync::oneshot::Sender<()>,
    release: tokio::sync::oneshot::Receiver<()>,
}
struct Remote {
    mode: AtomicU8,
    version: AtomicU8,
    calls: Mutex<Vec<String>>,
    started: tokio::sync::Notify,
    release: tokio::sync::Semaphore,
    held404: Mutex<Option<Held404>>,
}
impl Default for Remote {
    fn default() -> Self {
        Self {
            mode: AtomicU8::new(0),
            version: AtomicU8::new(0),
            calls: Mutex::new(vec![]),
            started: tokio::sync::Notify::new(),
            release: tokio::sync::Semaphore::new(0),
            held404: Mutex::new(None),
        }
    }
}
impl Remote {
    // Each held404 owns its gate: cancellation cannot bank a release for the next request.
    fn hold404(
        &self,
    ) -> (
        tokio::sync::oneshot::Receiver<()>,
        tokio::sync::oneshot::Sender<()>,
    ) {
        let (started, arrival) = tokio::sync::oneshot::channel();
        let (release, waiting) = tokio::sync::oneshot::channel();
        let mut slot = self.held404.lock().unwrap();
        assert!(slot.is_none(), "previous held404 has not arrived");
        *slot = Some(Held404 {
            started,
            release: waiting,
        });
        (arrival, release)
    }
}
async fn remote(
    State(s): State<Arc<Remote>>,
    method: Method,
    OriginalUri(uri): OriginalUri,
) -> Response {
    assert_eq!(
        method,
        Method::GET,
        "refresh must only read external services"
    );
    // The independent scene sweep shares this origin and runs again on startup.
    // Reasoning (#895): sweep also checks Sonarr Cloud scene/daily endpoints on the same mock origin.
    if matches!(
        uri.path(),
        "/map/all" | "/map/allNames" | "/v1/scenemapping" | "/v1/dailyseries"
    ) {
        return StatusCode::NOT_FOUND.into_response();
    }
    s.calls.lock().unwrap().push(uri.to_string());
    if uri.path().ends_with("webapiVersion") {
        return "2.8.3".into_response();
    }
    if uri.path().ends_with("torrents/info") {
        return axum::Json(json!([])).into_response();
    }
    // Health probes share the mock origin with metadata reads. An unhandled
    // qBittorrent request must not signal the metadata arrival or block the
    // worker before it claims the queued refresh after a database reopen.
    if matches!(uri.path(), "/search/de" | "/shows/de/101") {
        return StatusCode::BAD_REQUEST.into_response();
    }
    if matches!(uri.path(), "/search/is" | "/search/en") {
        return axum::Json(json!([{"tvdbId":101,"title":"Series 0","firstAired":"2020-01-01"}]))
            .into_response();
    }
    let series = matches!(uri.path(), "/shows/is/101" | "/shows/fr/101")
        || uri.path().starts_with("/shows/en/");
    if !series && !uri.path().starts_with("/movie/") {
        return StatusCode::NOT_FOUND.into_response();
    }
    let mode = s.mode.load(Ordering::SeqCst);
    if mode == 9 && series {
        return axum::Json(json!({"tvdbId":101,"title":"DVD","seasons":[{"seasonNumber":1}],
            "episodes":[{"tvdbId":501,"seasonNumber":1,"episodeNumber":1,"title":"Special","dvdSeason":0,"dvdEpisodeNumber":3}]
        })).into_response();
    }
    if mode == 8 && series {
        let episodes: Vec<_> = (1..=1600).map(|n| json!({"tvdbId":n,"seasonNumber":1,"episodeNumber":n,"title":"Episode","overview":"x".repeat(768)})).collect();
        let body = json!({"tvdbId":101,"title":"Long series","seasons":[{"seasonNumber":1}],"episodes":episodes});
        assert!(body.to_string().len() > 1024 * 1024);
        return axum::Json(body).into_response();
    }
    if mode == 7 {
        return "x".repeat(16 * 1024 * 1024 + 1).into_response();
    }
    if mode == 6 {
        let gate = s
            .held404
            .lock()
            .unwrap()
            .take()
            .expect("held404 request must be armed");
        let _ = gate.started.send(());
        let _ = gate.release.await;
    }
    if mode == 2 {
        s.started.notify_one();
        let permit = s.release.acquire().await.unwrap();
        permit.forget();
    }
    if mode == 5 || mode == 6 {
        return (StatusCode::NOT_FOUND, "PRIVATE_METADATA_ERROR").into_response();
    }
    if mode == 4 {
        return (
            StatusCode::TOO_MANY_REQUESTS,
            [("retry-after", "60")],
            "PRIVATE_METADATA_ERROR",
        )
            .into_response();
    }
    if mode == 1 {
        return (StatusCode::SERVICE_UNAVAILABLE, "PRIVATE_METADATA_ERROR").into_response();
    }
    let version = s.version.load(Ordering::SeqCst);
    let id = if mode == 3 { 999 } else { 101 };
    if series {
        let (title, episode) = if uri.path() == "/shows/fr/101" {
            (
                format!("Été:{version}/Nord?"),
                format!("Le phare {version}"),
            )
        } else {
            (format!("Series {version}"), format!("Episode {version}"))
        };
        axum::Json(json!({"tvdbId":id,"title":title,"firstAired":"2020-01-01","status":"continuing","seasons":[{"seasonNumber":1}],"episodes":[{"tvdbId":501,"seasonNumber":1,"episodeNumber":1,"title":episode,"airDate":"2020-01-01"}]})).into_response()
    } else {
        axum::Json(json!({"tmdbId":id,"title":format!("Movie {version}"),"year":2021}))
            .into_response()
    }
}
async fn serve(app: axum::Router) -> (String, JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    (
        address,
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() }),
    )
}
async fn request(base: &str, method: &str, path: &str, body: Value) -> (u16, Value) {
    let started = std::time::Instant::now();
    let response = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap()
        .request(method.parse().unwrap(), format!("{base}{path}"))
        .header("content-type", "application/json")
        .body(body.to_string())
        .send()
        .await
        .unwrap_or_else(|error| {
            panic!(
                "owned request failed: method={method} path={path} elapsed={:?} error={error:?}",
                started.elapsed()
            )
        });
    let code = response.status().as_u16();
    let text = response.text().await.unwrap_or_else(|error| panic!("owned response body failed: method={method} path={path} status={code} elapsed={:?} error={error:?}", started.elapsed()));
    assert!(!text.contains("PRIVATE_METADATA_ERROR"));
    (
        code,
        if code == 204 {
            Value::Null
        } else {
            serde_json::from_str(&text).unwrap_or_else(|_| panic!("{code}: {text}"))
        },
    )
}
async fn stop(task: JoinHandle<()>) {
    task.abort();
    let _ = task.await;
}
async fn app(
    db: Arc<Database>,
    client: Arc<MetadataClient>,
) -> (String, JoinHandle<()>, providers::RefreshClient) {
    let (providers, refresh) = providers::router_with_refresh(db.clone(), None);
    // Owned app reads only: path correlates sequential polls with until entry.
    let origin = std::time::Instant::now();
    let (base, server) = serve(
        providers
            .merge(commands::router(db.clone()))
            .merge(health::router(db.clone()))
            .merge(library::router(db.clone()))
            .merge(hrrdarr::metadata::tv_source::router(db.clone()))
            .merge(library::metadata_router(db, client))
            .layer(axum::middleware::from_fn(
                move |request: axum::extract::Request, next: axum::middleware::Next| async move {
                    let trace = request.method() == Method::GET
                        && (request.uri().path().starts_with("/api/v1/metadata-refresh/commands/")
                            || request.uri().path().starts_with("/api/v1/commands/"));
                    let path = request.uri().path().to_owned();
                    let arrived = std::time::Instant::now();
                    if trace { eprintln!("event=owned_metadata_read_arrived path={path} since_start={:?}", origin.elapsed()); }
                    let response = next.run(request).await;
                    if trace { eprintln!("event=owned_metadata_read_completed path={path} status={} elapsed={:?} since_start={:?}", response.status(), arrived.elapsed(), origin.elapsed()); }
                    response
                },
            )),
    )
    .await;
    (base, server, refresh)
}
async fn enqueue(base: &str, target: &Value, priority: &str) -> Value {
    let (code, value) = request(
        base,
        "POST",
        "/api/v1/metadata-refresh/commands",
        json!({"target":target,"priority":priority}),
    )
    .await;
    assert_eq!(code, 202, "{value}");
    value
}
async fn until(base: &str, id: &Value, status: &str) -> Value {
    eprintln!("event=owned_metadata_wait id={id} expected={status}");
    tokio::time::timeout(Duration::from_secs(16), async {
        loop {
            let (code, value) = request(
                base,
                "GET",
                &format!("/api/v1/metadata-refresh/commands/{}", id.as_str().unwrap()),
                Value::Null,
            )
            .await;
            assert_eq!(code, 200, "{value}");
            if value["status"] == status {
                return value;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("metadata command {id} did not reach {status}"))
}
async fn title(db: &Database, media: &str) -> String {
    let sql = if media == "tv" {
        "SELECT title FROM series WHERE id=1"
    } else {
        "SELECT title FROM movie_metadata WHERE id=1"
    };
    db.connect()
        .await
        .unwrap()
        .query(sql, ())
        .await
        .unwrap()
        .next()
        .await
        .unwrap()
        .unwrap()
        .get(0)
        .unwrap()
}
async fn seed(base: &str, scratch: &Scratch) -> [Value; 2] {
    let mut targets = vec![];
    for (route, media, key) in [
        ("tv/series", "tv", "tvdb_id"),
        ("movies", "movies", "tmdb_id"),
    ] {
        let path = scratch.0.join(media);
        std::fs::create_dir(&path).unwrap();
        let mut body = json!({"path":path,"settings":{"monitored":false}});
        body[key] = json!(101);
        let (code, item) = request(base, "POST", &format!("/api/v1/{route}/lookup"), body).await;
        assert_eq!(code, 201, "{item}");
        // Equal library IDs intentionally exercise typed command targets rather than shared integers.
        assert_eq!(item["id"], 1);
        targets.push(if media == "tv" {
            json!({"media_type":"tv","series_id":1})
        } else {
            json!({"media_type":"movies","movie_id":1})
        });
    }
    targets.try_into().unwrap()
}
#[tokio::test]
async fn targeted_dvd_refresh_moves_an_episode_to_specials() {
    let scratch = Scratch::new();
    let state = Arc::new(Remote::default());
    let (endpoint, upstream) = serve(
        axum::Router::new()
            .fallback(remote)
            .with_state(state.clone()),
    )
    .await;
    let client = Arc::new(
        MetadataClient::with_origins(&format!("{endpoint}/"), &format!("{endpoint}/")).unwrap(),
    );
    let db = Arc::new(Database::open_local(&scratch.0.join("db")).await.unwrap());
    let (base, server, refresh) = app(db.clone(), client.clone()).await;
    let targets = seed(&base, &scratch).await;
    let c = db.connect().await.unwrap();
    c.execute("UPDATE series SET episode_order='dvd' WHERE id=1", ())
        .await
        .unwrap();
    state.mode.store(9, Ordering::SeqCst);
    let driver = commands::start_driven_with_metadata(db.clone(), refresh, client)
        .await
        .unwrap();
    defer_backup_and_health(&db).await;
    let manual = enqueue(&base, &targets[0], "high").await;
    assert!(driver.step().await.unwrap());
    until(&base, &manual["id"], "succeeded").await;
    let row = c.query("SELECT e.season,e.number,s.monitored FROM episodes e JOIN seasons s ON s.series_id=e.series_id AND s.number=e.season WHERE e.tvdb_id=501",()).await.unwrap().next().await.unwrap().unwrap();
    assert_eq!(
        (
            row.get::<i64>(0).unwrap(),
            row.get::<i64>(1).unwrap(),
            row.get::<i64>(2).unwrap()
        ),
        (0, 3, 0)
    );
    stop(server).await;
    stop(upstream).await;
}

#[tokio::test]
async fn long_series_lookup_and_add_keep_all_episodes() {
    let scratch = Scratch::new();
    let state = Arc::new(Remote::default());
    let (endpoint, upstream) = serve(
        axum::Router::new()
            .fallback(remote)
            .with_state(state.clone()),
    )
    .await;
    let origin = format!("{endpoint}/");
    let client = Arc::new(MetadataClient::with_origins(&origin, &origin).unwrap());
    let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
    let (base, server, _) = app(db.clone(), client).await;
    let path = "/api/v1/tv/series/lookup/101";
    state.mode.store(8, Ordering::SeqCst);
    let (code, detail) = request(&base, "GET", path, Value::Null).await;
    assert_eq!(code, 200);
    assert_eq!(detail["episodes"].as_array().unwrap().len(), 1600);
    seed(&base, &scratch).await;
    let row = db
        .connect()
        .await
        .unwrap()
        .query("SELECT count(*) FROM episodes WHERE series_id=1", ())
        .await
        .unwrap()
        .next()
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row.get::<i64>(0).unwrap(), 1600);
    state.mode.store(7, Ordering::SeqCst);
    let (code, failure) = request(&base, "GET", path, Value::Null).await;
    assert_eq!(code, 502);
    assert_eq!(failure["error"]["code"], "metadata_response_too_large");
    stop(server).await;
    stop(upstream).await;
}

#[tokio::test]
async fn successful_refreshes_coalesce_title_rescans_and_failures_schedule_none() {
    let scratch = Scratch::new();
    let state = Arc::new(Remote::default());
    let (endpoint, upstream) = serve(
        axum::Router::new()
            .fallback(remote)
            .with_state(state.clone()),
    )
    .await;
    let client = Arc::new(
        MetadataClient::with_origins(&format!("{endpoint}/"), &format!("{endpoint}/")).unwrap(),
    );
    let db = Arc::new(Database::open_local(&scratch.0.join("db")).await.unwrap());
    let (base, server, refresh) = app(db.clone(), client.clone()).await;
    let targets = seed(&base, &scratch).await;
    defer_backup_and_health(&db).await;
    let c = db.connect().await.unwrap();
    // Keep the first scan pending while the same title refreshes again.
    c.execute_batch(
        "CREATE TRIGGER hold_rescan AFTER INSERT ON rescan_commands BEGIN
           UPDATE rescan_commands SET status='running',attempts=1,started_at=unixepoch() WHERE id=NEW.id;
           UPDATE rescan_commands SET status='retry_wait',error_code='interrupted',
             next_attempt_at=unixepoch()+3600 WHERE id=NEW.id;
         END;",
    )
    .await
    .unwrap();
    let runtime = commands::start_with_metadata(db.clone(), refresh, client)
        .await
        .unwrap();
    state.mode.store(3, Ordering::SeqCst);
    for target in &targets {
        let failed = enqueue(&base, target, "normal").await;
        until(&base, &failed["id"], "failed").await;
    }
    assert!(
        c.query("SELECT 1 FROM rescan_commands", ())
            .await
            .unwrap()
            .next()
            .await
            .unwrap()
            .is_none()
    );
    state.mode.store(0, Ordering::SeqCst);
    c.execute_batch(
        "CREATE TRIGGER refuse_rescan BEFORE INSERT ON rescan_commands BEGIN
           SELECT RAISE(ABORT, 'scan unavailable');
         END;",
    )
    .await
    .unwrap();
    let isolated = enqueue(&base, &targets[0], "normal").await;
    until(&base, &isolated["id"], "succeeded").await;
    c.execute_batch("DROP TRIGGER refuse_rescan;")
        .await
        .unwrap();
    for target in &targets {
        for _ in 0..2 {
            let command = enqueue(&base, target, "normal").await;
            until(&base, &command["id"], "succeeded").await;
        }
    }
    let mut scans = c
        .query(
            "SELECT media_type,series_id,movie_id,status FROM rescan_commands ORDER BY media_type",
            (),
        )
        .await
        .unwrap();
    for (media, series, movie) in [("movies", None, Some(1)), ("tv", Some(1), None)] {
        let row = scans.next().await.unwrap().unwrap();
        assert_eq!(row.get::<String>(0).unwrap(), media);
        assert_eq!(row.get::<Option<i64>>(1).unwrap(), series);
        assert_eq!(row.get::<Option<i64>>(2).unwrap(), movie);
        assert_eq!(row.get::<String>(3).unwrap(), "retry_wait");
    }
    assert!(scans.next().await.unwrap().is_none());
    runtime.shutdown().await;
    stop(server).await;
    stop(upstream).await;
}

#[tokio::test]
async fn metadata_commands_share_worker_preserve_targets_and_recover_atomic_updates() {
    let scratch = Scratch::new();
    let path = scratch.0.join("db");
    let state = Arc::new(Remote::default());
    let (endpoint, upstream) = serve(
        axum::Router::new()
            .fallback(remote)
            .with_state(state.clone()),
    )
    .await;
    let client = Arc::new(
        MetadataClient::with_origins(&format!("{endpoint}/"), &format!("{endpoint}/")).unwrap(),
    );
    let db = Arc::new(Database::open_local(&path).await.unwrap());
    let (base, server, refresh) = app(db.clone(), client.clone()).await;
    let targets = seed(&base, &scratch).await;
    let scope =
        json!({"category":"tv","imported_category":null,"recent_priority":0,"older_priority":1});
    let(code,provider)=request(&base,"POST","/api/v1/providers",json!({"name":"shared","enabled":true,"priority":1,"settings":{"implementation":"qbittorrent","endpoint":endpoint,"tv":scope,"movies":null},"credentials":null})).await;
    assert_eq!(code, 201, "{provider}");
    let(code,download)=request(&base,"POST","/api/v1/commands",json!({"name":"refresh_downloads","target":{"provider_id":provider["id"],"media_type":"tv"},"provider_revision":provider["revision"],"priority":"normal"})).await;
    assert_eq!(code, 202, "{download}");
    for input in [
        json!({"target":{"media_type":"tv","movie_id":1},"priority":"normal"}),
        json!({"target":{"media_type":"movies","movie_id":0},"priority":"normal"}),
        json!({"target":targets[0],"priority":"normal","name":"refresh_series"}),
    ] {
        assert_eq!(
            request(&base, "POST", "/api/v1/metadata-refresh/commands", input)
                .await
                .0,
            400
        );
    }
    let tv = enqueue(&base, &targets[0], "high").await;
    let movie = enqueue(&base, &targets[1], "normal").await;
    assert_eq!(enqueue(&base, &targets[0], "normal").await["id"], tv["id"]);
    assert_ne!(tv["id"], movie["id"]);
    assert_eq!(
        request(&base, "GET", "/api/v1/commands", Value::Null)
            .await
            .1["total"],
        1,
        "existing download history excludes metadata commands"
    );
    assert_eq!(
        request(
            &base,
            "DELETE",
            &format!(
                "/api/v1/metadata-refresh/commands/{}",
                tv["id"].as_str().unwrap()
            ),
            Value::Null
        )
        .await
        .0,
        409
    );
    for query in [
        "media_type=movies&series_id=1",
        "series_id=1",
        "media_type=tv&series_id=1&movie_id=1",
        "limit=101",
        "offset=1025",
    ] {
        assert_eq!(
            request(
                &base,
                "GET",
                &format!("/api/v1/metadata-refresh/commands?{query}"),
                Value::Null
            )
            .await
            .0,
            400
        )
    }
    let filtered = request(
        &base,
        "GET",
        "/api/v1/metadata-refresh/commands?media_type=tv&series_id=1",
        Value::Null,
    )
    .await
    .1;
    assert_eq!(filtered["total"], 1);
    assert_eq!(filtered["items"][0]["target"], targets[0]);
    state.version.store(1, Ordering::SeqCst);
    state.calls.lock().unwrap().clear();
    let runtime = commands::start_with_metadata(db.clone(), refresh.clone(), client.clone())
        .await
        .unwrap();
    let done = until(&base, &tv["id"], "succeeded").await;
    assert_eq!(done["records_updated"], 2);
    assert_eq!(done["attempts"], 1);
    until(&base, &movie["id"], "succeeded").await;
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let value = request(
                &base,
                "GET",
                &format!("/api/v1/commands/{}", download["id"].as_str().unwrap()),
                Value::Null,
            )
            .await
            .1;
            if value["status"] == "succeeded" {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap();
    // Empty query serialization may append ?; priority concerns the requested resource.
    assert_eq!(
        state.calls.lock().unwrap()[0].split('?').next().unwrap(),
        "/shows/en/101",
        "high priority metadata precedes queued normal download work"
    );
    for (media, target) in [("tv", &targets[0]), ("movies", &targets[1])] {
        assert_eq!(
            title(&db, media).await,
            if media == "tv" { "Series 1" } else { "Movie 1" }
        );
        let noop = enqueue(&base, target, "normal").await;
        assert_eq!(
            until(&base, &noop["id"], "succeeded").await["records_updated"],
            0
        );
    }
    // Stop between attempts so the worker cannot hit the fault twice before HTTP readback.
    runtime.drain().await;
    let driver = commands::start_driven_with_metadata(db.clone(), refresh.clone(), client.clone())
        .await
        .unwrap();
    // Fail settlement after writer changes: the same transaction must roll back every fact.
    let c = db.connect().await.unwrap();
    c.execute_batch("CREATE TRIGGER fixture_settlement_failure BEFORE UPDATE ON metadata_refresh_commands WHEN NEW.status='succeeded' BEGIN SELECT RAISE(ABORT,'owned fixture settlement failure'); END;").await.unwrap();
    state.version.store(2, Ordering::SeqCst);
    let retry = enqueue(&base, &targets[0], "normal").await;
    // Other scheduled work can win the first claim. Stop on the injected failure.
    tokio::time::timeout(Duration::from_secs(16), async {
        while driver.step().await.is_ok() {}
    })
    .await
    .expect("settlement fault was never reached");
    let retrying = until(&base, &retry["id"], "retry_wait").await;
    assert_eq!(retrying["attempts"], 1);
    assert_eq!(retrying["error_code"], "storage_error");
    assert_eq!(title(&db, "tv").await, "Series 1");
    c.execute_batch("DROP TRIGGER fixture_settlement_failure")
        .await
        .unwrap();
    drop(driver);
    let runtime = commands::start_with_metadata(db.clone(), refresh, client.clone())
        .await
        .unwrap();
    assert_eq!(until(&base, &retry["id"], "succeeded").await["attempts"], 2);
    assert_eq!(title(&db, "tv").await, "Series 2");
    runtime.shutdown().await;
    stop(server).await;
    drop(c);
    drop(db);
    // Both typed targets must survive a complete close/reopen from an actual running HTTP read.
    for (media, target) in [("tv", &targets[0]), ("movies", &targets[1])] {
        let db = Arc::new(Database::open_local(&path).await.unwrap());
        let (base, server, refresh) = app(db.clone(), client.clone()).await;
        let runtime = commands::start_with_metadata(db.clone(), refresh, client.clone())
            .await
            .unwrap();
        state.mode.store(2, Ordering::SeqCst);
        state.version.store(3, Ordering::SeqCst);
        let interrupted = enqueue(&base, target, "normal").await;
        tokio::time::timeout(Duration::from_secs(5), state.started.notified())
            .await
            .unwrap();
        assert_eq!(
            until(&base, &interrupted["id"], "running").await["attempts"],
            1
        );
        runtime.shutdown().await;
        stop(server).await;
        drop(db);
        state.mode.store(0, Ordering::SeqCst);
        let db = Arc::new(Database::open_local(&path).await.unwrap());
        let (base, server, refresh) = app(db.clone(), client.clone()).await;
        let runtime = commands::start_with_metadata(db.clone(), refresh, client.clone())
            .await
            .unwrap();
        let recovered = until(&base, &interrupted["id"], "succeeded").await;
        assert_eq!(recovered["id"], interrupted["id"]);
        assert_eq!(recovered["attempts"], 2);
        assert_eq!(recovered["target"], *target);
        assert_eq!(
            title(&db, media).await,
            if media == "tv" { "Series 3" } else { "Movie 3" }
        );
        assert_eq!(
            db.connect()
                .await
                .unwrap()
                .query(
                    if media == "tv" {
                        "SELECT monitored FROM series WHERE id=1"
                    } else {
                        "SELECT monitored FROM movies WHERE id=1"
                    },
                    ()
                )
                .await
                .unwrap()
                .next()
                .await
                .unwrap()
                .unwrap()
                .get::<i64>(0)
                .unwrap(),
            0
        );
        runtime.shutdown().await;
        stop(server).await;
        drop(db);
    }
    stop(upstream).await;
}
#[tokio::test]
async fn cancellation_stale_identity_and_remote_failures_never_publish_partial_metadata() {
    let scratch = Scratch::new();
    let state = Arc::new(Remote::default());
    let (endpoint, upstream) = serve(
        axum::Router::new()
            .fallback(remote)
            .with_state(state.clone()),
    )
    .await;
    let client = Arc::new(
        MetadataClient::with_origins(&format!("{endpoint}/"), &format!("{endpoint}/")).unwrap(),
    );
    let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
    let (base, server, refresh) = app(db.clone(), client.clone()).await;
    let targets = seed(&base, &scratch).await;
    let runtime = commands::start_with_metadata(db.clone(), refresh, client)
        .await
        .unwrap();
    state.version.store(1, Ordering::SeqCst);
    for (media, target) in [("tv", &targets[0]), ("movies", &targets[1])] {
        let original = title(&db, media).await;
        let original_statuses = lifecycle(&db).await;
        let generations = removed_generations(&db).await;
        state.mode.store(2, Ordering::SeqCst);
        let cancelled = enqueue(&base, target, "normal").await;
        tokio::time::timeout(Duration::from_secs(5), state.started.notified())
            .await
            .unwrap();
        assert_eq!(
            request(
                &base,
                "POST",
                &format!(
                    "/api/v1/metadata-refresh/commands/{}/cancel",
                    cancelled["id"].as_str().unwrap()
                ),
                Value::Null
            )
            .await
            .0,
            200
        );
        assert_eq!(
            request(
                &base,
                "DELETE",
                &format!(
                    "/api/v1/metadata-refresh/commands/{}",
                    cancelled["id"].as_str().unwrap()
                ),
                Value::Null
            )
            .await
            .0,
            204
        );
        // Keep the abandoned remote handler blocked: publication must not be needed for cancellation.
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(title(&db, media).await, original);
        assert_eq!(lifecycle(&db).await, original_statuses);
        assert_eq!(removed_generations(&db).await, generations);
        if media == "tv" {
            state.mode.store(7, Ordering::SeqCst);
            let oversized = enqueue(&base, target, "normal").await;
            let refused = until(&base, &oversized["id"], "failed").await;
            assert_eq!(refused["error_code"], "metadata_response_too_large");
            assert_eq!(refused["attempts"], 1);
            assert_eq!(title(&db, media).await, original);
        }
        state.mode.store(3, Ordering::SeqCst);
        let invalid = enqueue(&base, target, "normal").await;
        let failed = until(&base, &invalid["id"], "failed").await;
        assert_eq!(failed["error_code"], "invalid_metadata_response");
        assert_eq!(failed["attempts"], 1);
        assert_eq!(title(&db, media).await, original);
        assert_eq!(lifecycle(&db).await, original_statuses);
        assert_eq!(removed_generations(&db).await, generations);
        state.mode.store(1, Ordering::SeqCst);
        let unavailable = enqueue(&base, target, "normal").await;
        let retrying = until(&base, &unavailable["id"], "retry_wait").await;
        assert_eq!(retrying["error_code"], "metadata_unavailable");
        assert_eq!(title(&db, media).await, original);
        assert_eq!(lifecycle(&db).await, original_statuses);
        assert_eq!(removed_generations(&db).await, generations);
        state.mode.store(0, Ordering::SeqCst);
        assert_eq!(
            until(&base, &unavailable["id"], "succeeded").await["attempts"],
            2
        );
        // A successful refresh may restore lifecycle facts; later failures must preserve that result.
        let refreshed_statuses = lifecycle(&db).await;
        let refreshed_generations = removed_generations(&db).await;
        // A captured external identity changed while HTTP was pending must never apply old facts.
        state.mode.store(2, Ordering::SeqCst);
        let stale = enqueue(&base, target, "normal").await;
        tokio::time::timeout(Duration::from_secs(5), state.started.notified())
            .await
            .unwrap();
        let c = db.connect().await.unwrap();
        c.execute(
            if media == "tv" {
                "UPDATE series SET tvdb_id=102 WHERE id=1"
            } else {
                "UPDATE movie_metadata SET tmdb_id=102 WHERE id=1"
            },
            (),
        )
        .await
        .unwrap();
        // Release all outstanding fixture handlers, including cancelled reads, then settle stale work.
        state.release.add_permits(4);
        let failed = until(&base, &stale["id"], "failed").await;
        assert_eq!(failed["error_code"], "target_changed");
        assert_eq!(failed["attempts"], 1);
        assert_eq!(
            title(&db, media).await,
            if media == "tv" { "Series 1" } else { "Movie 1" }
        );
        c.execute(
            if media == "tv" {
                "UPDATE series SET tvdb_id=101 WHERE id=1"
            } else {
                "UPDATE movie_metadata SET tmdb_id=101 WHERE id=1"
            },
            (),
        )
        .await
        .unwrap();
        state
            .release
            .forget_permits(state.release.available_permits());
        state.mode.store(4, Ordering::SeqCst);
        let limited = enqueue(&base, target, "normal").await;
        let waiting = until(&base, &limited["id"], "retry_wait").await;
        assert_eq!(waiting["error_code"], "metadata_rate_limited");
        assert_eq!(lifecycle(&db).await, refreshed_statuses);
        assert_eq!(removed_generations(&db).await, refreshed_generations);
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;
        assert!(
            waiting["next_attempt_at"].as_i64().unwrap() >= now + 55,
            "remote cooldown must not be shortened to ordinary exponential retry"
        );
        c.execute(
            if media == "tv" {
                "UPDATE series SET tvdb_id=102 WHERE id=1"
            } else {
                "UPDATE movie_metadata SET tmdb_id=102 WHERE id=1"
            },
            (),
        )
        .await
        .unwrap();
        let calls = state.calls.lock().unwrap().len();
        let failed = until(&base, &limited["id"], "failed").await;
        assert_eq!(failed["error_code"], "target_changed");
        assert_eq!(failed["attempts"], 1);
        assert_eq!(
            state.calls.lock().unwrap().len(),
            calls,
            "stale future retry terminalizes without network or consuming another attempt"
        );
    }
    runtime.shutdown().await;
    stop(server).await;
    stop(upstream).await;
}

// Read every stored column except the two lifecycle facts this command may change.
async fn seed_clean_titles(db: &Database) {
    let c = db.connect().await.unwrap();
    // Precompute the same titles as the concurrent housekeeping pass so the
    // full-row comparison still catches any writes from a refresh.
    c.execute_batch(
        "UPDATE series SET clean_title='series0' WHERE id=1;
        UPDATE movie_metadata SET clean_title='movie0' WHERE id=1;",
    )
    .await
    .unwrap();
}

async fn preserved_metadata(db: &Database) -> Vec<Vec<Vec<libsql::Value>>> {
    let c = db.connect().await.unwrap();
    let mut snapshot = vec![];
    for table in [
        "series",
        "movie_metadata",
        "movies",
        "seasons",
        "episodes",
        "episode_files",
        "movie_files",
        "library_settings",
        "quality_profiles",
        "tags",
        "series_tags",
        "movie_tags",
        "movie_alternative_titles",
    ] {
        let mut columns = c
            .query(&format!("PRAGMA table_info({table})"), ())
            .await
            .unwrap();
        let mut names = vec![];
        while let Some(row) = columns.next().await.unwrap() {
            let name: String = row.get(1).unwrap();
            if name != "status" || !matches!(table, "series" | "movie_metadata") {
                names.push(name);
            }
        }
        let mut rows = c
            .query(
                &format!("SELECT {} FROM {table} ORDER BY rowid", names.join(",")),
                (),
            )
            .await
            .unwrap();
        let mut values = vec![];
        while let Some(row) = rows.next().await.unwrap() {
            values.push(
                (0..row.column_count())
                    .map(|i| row.get_value(i).unwrap())
                    .collect(),
            );
        }
        snapshot.push(values);
    }
    snapshot
}

async fn lifecycle(db: &Database) -> Vec<Option<String>> {
    let c = db.connect().await.unwrap();
    let mut rows = c
        .query("SELECT status FROM series ORDER BY id", ())
        .await
        .unwrap();
    let mut values = vec![];
    while let Some(row) = rows.next().await.unwrap() {
        values.push(row.get(0).unwrap());
    }
    let mut rows = c
        .query("SELECT status FROM movie_metadata ORDER BY id", ())
        .await
        .unwrap();
    while let Some(row) = rows.next().await.unwrap() {
        values.push(row.get(0).unwrap());
    }
    values
}

#[tokio::test]
async fn actual_404_publication_is_captured_atomic_and_preserves_library_rows() {
    let scratch = Scratch::new();
    let state = Arc::new(Remote::default());
    let (endpoint, upstream) = serve(
        axum::Router::new()
            .fallback(remote)
            .with_state(state.clone()),
    )
    .await;
    let client = Arc::new(
        MetadataClient::with_origins(&format!("{endpoint}/"), &format!("{endpoint}/")).unwrap(),
    );
    let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
    let (base, server, refresh) = app(db.clone(), client.clone()).await;
    let targets = seed(&base, &scratch).await;
    let c = db.connect().await.unwrap();
    seed_clean_titles(&db).await;
    // Movie library ID collides with TV ID, but its metadata ID deliberately differs.
    // Keep metadata 1 as a decoy: updating movie.id instead of captured metadata_id must fail.
    c.execute_batch("UPDATE movie_metadata SET tmdb_id=103,status='announced' WHERE id=1;
        INSERT INTO movie_metadata(id,tmdb_id,title,clean_title,year,status,studio,genres_json,keywords_json,runtime) VALUES(7,101,'Movie 0','movie0',2021,'released','Keep studio','[\"Drama\"]','[\"Keep keyword\"]',99);
        UPDATE movies SET metadata_id=7 WHERE id=1;
        UPDATE series SET status='ended',network='Keep network',original_country='ISL',genres_json='[\"Drama\"]' WHERE id=1;
        INSERT INTO episode_files(id,series_id,path) VALUES(7,1,'/fixture/episode.mkv');
        UPDATE episodes SET episode_file_id=7 WHERE series_id=1;
        INSERT INTO movie_files(id,movie_id,path) VALUES(8,1,'/fixture/movie.mkv');
        INSERT INTO tags(id,media_type,label) VALUES(1,'tv','keep-tv'),(2,'movies','keep-movie');
        INSERT INTO series_tags(series_id,tag_id) VALUES(1,1);
        INSERT INTO movie_tags(movie_id,tag_id) VALUES(1,2);").await.unwrap();
    let runtime = commands::start_with_metadata(db.clone(), refresh, client)
        .await
        .unwrap();
    let original = preserved_metadata(&db).await;
    let mut statuses = lifecycle(&db).await;
    assert_eq!(
        statuses,
        vec![
            Some("ended".into()),
            Some("announced".into()),
            Some("released".into())
        ]
    );
    for (index, target) in targets.iter().enumerate() {
        let generations = removed_generations(&db).await;
        let (arrival, release) = state.hold404();
        state.mode.store(6, Ordering::SeqCst); // actual HTTP404 held until cancellation/identity edit
        let cancelled = enqueue(&base, target, "normal").await;
        tokio::time::timeout(Duration::from_secs(5), arrival)
            .await
            .unwrap()
            .unwrap();
        let (code, cancellation) = request(
            &base,
            "POST",
            &format!(
                "/api/v1/metadata-refresh/commands/{}/cancel",
                cancelled["id"].as_str().unwrap()
            ),
            Value::Null,
        )
        .await;
        assert_eq!(code, 200, "{cancellation}");
        // A terminal failed command also returns200; prove cancellation won before releasing404.
        assert_eq!(cancellation["status"], "cancelled", "{cancellation}");
        let _ = release.send(()); // A cancelled upstream handler may already have been dropped.
        until(&base, &cancelled["id"], "cancelled").await;

        let (arrival, release) = state.hold404();
        let stale = enqueue(&base, target, "normal").await;
        // This request-specific arrival proves the worker left the cancelled command.
        tokio::time::timeout(Duration::from_secs(5), arrival)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(lifecycle(&db).await, statuses);
        assert_eq!(removed_generations(&db).await, generations);
        assert_eq!(preserved_metadata(&db).await, original);
        let (change, restore) = if index == 0 {
            (
                "UPDATE series SET tvdb_id=102 WHERE id=1",
                "UPDATE series SET tvdb_id=101 WHERE id=1",
            )
        } else {
            // Same external ID but a different metadata owner must also invalidate capture.
            c.execute_batch("INSERT INTO movie_metadata(id,tmdb_id,title,clean_title) VALUES(8,102,'Replacement','replacement'); UPDATE movie_metadata SET tmdb_id=104 WHERE id=7; UPDATE movie_metadata SET tmdb_id=101 WHERE id=8;").await.unwrap();
            (
                "UPDATE movies SET metadata_id=8 WHERE id=1",
                "UPDATE movies SET metadata_id=7 WHERE id=1; DELETE FROM movie_metadata WHERE id=8; UPDATE movie_metadata SET tmdb_id=101 WHERE id=7;",
            )
        };
        c.execute_batch(change).await.unwrap();
        let changed = preserved_metadata(&db).await;
        let changed_statuses = lifecycle(&db).await;
        release
            .send(())
            .expect("stale request must remain held until identity changes");
        assert_eq!(
            until(&base, &stale["id"], "failed").await["error_code"],
            "target_changed"
        );
        assert_eq!(lifecycle(&db).await, changed_statuses);
        assert_eq!(preserved_metadata(&db).await, changed);
        c.execute_batch(restore).await.unwrap();

        // Each actual404 reaches settlement after the deletion write, then rolls back.
        // Exhausting the bounded worker retries gives a stable terminal observation.
        c.execute_batch("CREATE TRIGGER fixture_404_settlement_failure BEFORE UPDATE ON metadata_refresh_commands WHEN NEW.status='failed' AND NEW.error_code='metadata_not_found' BEGIN SELECT RAISE(ABORT,'owned fixture 404 settlement failure'); END;").await.unwrap();
        state.mode.store(5, Ordering::SeqCst);
        let rollback = enqueue(&base, target, "normal").await;
        let recovered = until(&base, &rollback["id"], "failed").await;
        assert_eq!(recovered["error_code"], "storage_error");
        assert_eq!(recovered["attempts"], 3);
        assert_eq!(recovered["records_updated"], 0);
        assert_eq!(lifecycle(&db).await, statuses);
        assert_eq!(removed_generations(&db).await, generations);
        assert_eq!(preserved_metadata(&db).await, original);
        c.execute_batch("DROP TRIGGER fixture_404_settlement_failure")
            .await
            .unwrap();
        let missing = enqueue(&base, target, "normal").await;
        let failed = until(&base, &missing["id"], "failed").await;
        assert_eq!(failed["error_code"], "metadata_not_found");
        assert_eq!(failed["attempts"], 1);
        assert_eq!(failed["records_updated"], 0);
        let after = removed_generations(&db).await;
        assert_eq!(after[index], generations[index] + 1);
        assert_eq!(after[1 - index], generations[1 - index]);
        statuses[if index == 0 { 0 } else { 2 }] = Some("deleted".into());
        assert_eq!(lifecycle(&db).await, statuses);
        assert_eq!(preserved_metadata(&db).await, original);
    }
    runtime.shutdown().await;
    stop(server).await;
    stop(upstream).await;
}

#[tokio::test]
async fn successful_refresh_after_actual_404_restores_both_lifecycles() {
    let scratch = Scratch::new();
    let state = Arc::new(Remote::default());
    let (endpoint, upstream) = serve(
        axum::Router::new()
            .fallback(remote)
            .with_state(state.clone()),
    )
    .await;
    let client = Arc::new(
        MetadataClient::with_origins(&format!("{endpoint}/"), &format!("{endpoint}/")).unwrap(),
    );
    let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
    let (base, server, refresh) = app(db.clone(), client.clone()).await;
    let targets = seed(&base, &scratch).await;
    seed_clean_titles(&db).await;
    let runtime = commands::start_with_metadata(db.clone(), refresh, client.clone())
        .await
        .unwrap();
    state.mode.store(5, Ordering::SeqCst);
    for target in &targets {
        let command = enqueue(&base, target, "normal").await;
        assert_eq!(
            until(&base, &command["id"], "failed").await["error_code"],
            "metadata_not_found"
        );
    }
    assert_eq!(
        lifecycle(&db).await,
        vec![Some("deleted".into()), Some("deleted".into())]
    );
    let remote_calls = state.calls.lock().unwrap().len();
    let mut issues = Vec::new();
    for (media, source, compatibility) in [
        ("tv", "TVDB", "RemovedSeriesCheck"),
        ("movies", "TMDb", "RemovedMovieCheck"),
    ] {
        let snapshot = until_removed_health(&base, media, true).await;
        let issue = snapshot["issues"]
            .as_array()
            .unwrap()
            .iter()
            .find(|v| v["identity"]["check_key"] == "removed_metadata")
            .unwrap()
            .clone();
        assert_eq!(issue["severity"], "error");
        assert_eq!(issue["compatibility_type"], compatibility);
        assert!(
            issue["message"]
                .as_str()
                .unwrap()
                .contains(&format!("{source} ID 101"))
        );
        issues.push(issue);
    }
    assert_eq!(state.calls.lock().unwrap().len(), remote_calls);
    let preserved = preserved_metadata(&db).await;
    // Reopen the real file database; startup must re-observe persisted removals.
    runtime.shutdown().await;
    stop(server).await;
    drop(db);
    let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
    let (base, server, refresh) = app(db.clone(), client.clone()).await;
    let runtime = commands::start_with_metadata(db.clone(), refresh, client)
        .await
        .unwrap();
    for media in ["tv", "movies"] {
        until_removed_health(&base, media, true).await;
    }
    assert_eq!(state.calls.lock().unwrap().len(), remote_calls);
    state.mode.store(0, Ordering::SeqCst);
    for target in &targets {
        let command = enqueue(&base, target, "normal").await;
        until(&base, &command["id"], "succeeded").await;
    }
    // Requires iteration72 producer mapping: TV supplied status and movie date-derived status.
    assert_eq!(
        lifecycle(&db).await,
        vec![Some("continuing".into()), Some("announced".into())]
    );
    assert_eq!(preserved_metadata(&db).await, preserved);
    for media in ["tv", "movies"] {
        until_removed_health(&base, media, false).await;
    }
    let (code, transitions) =
        request(&base, "GET", "/api/v1/health/transitions", Value::Null).await;
    assert_eq!(code, 200);
    for issue in issues {
        let relevant: Vec<_> = transitions["items"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|v| v["issue"]["identity"] == issue["identity"])
            .collect();
        assert_eq!(relevant.len(), 2, "{transitions}");
        assert_eq!(relevant[0]["kind"], "issue");
        assert_eq!(relevant[1]["kind"], "restored");
        assert_eq!(relevant[1]["issue"], issue); // Immutable original diagnostic, not restored metadata.
    }
    runtime.shutdown().await;
    stop(server).await;
    stop(upstream).await;
}

async fn removed_generations(db: &Database) -> Vec<i64> {
    let c = db.connect().await.unwrap();
    let mut rows = c.query("SELECT generation FROM health_checks WHERE check_key='removed_metadata' ORDER BY CASE scope WHEN 'tv' THEN 0 ELSE 1 END", ()).await.unwrap();
    let mut values = Vec::new();
    while let Some(row) = rows.next().await.unwrap() {
        values.push(row.get(0).unwrap());
    }
    assert_eq!(values.len(), 2);
    values
}

async fn until_removed_health(base: &str, media: &str, has_issue: bool) -> Value {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(16);
    loop {
        let (code, value) = request(
            base,
            "GET",
            // 0153 places removed_metadata and its issue on the second page in both domains.
            &format!("/api/v1/health?scope={media}&offset=16"),
            Value::Null,
        )
        .await;
        assert_eq!(code, 200, "{value}");
        let check = value["checks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|v| v["identity"]["check_key"] == "removed_metadata")
            .unwrap();
        let issue = value["issues"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v["identity"]["check_key"] == "removed_metadata");
        if check["evaluation"] == "current" && issue == has_issue {
            assert_eq!(check["observed_generation"], check["generation"]);
            assert_eq!(check["pending_reasons"], 0);
            return value;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "health did not settle: {value}"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

#[tokio::test]
async fn rejected_tv_language_retries_in_english_without_changing_preferences() {
    let scratch = Scratch::new();
    let state = Arc::new(Remote::default());
    let (endpoint, upstream) = serve(
        axum::Router::new()
            .fallback(remote)
            .with_state(state.clone()),
    )
    .await;
    let origin = format!("{endpoint}/");
    let client = Arc::new(MetadataClient::with_origins(&origin, &origin).unwrap());
    let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
    let (base, server, refresh) = app(db.clone(), client.clone()).await;
    let global = "/api/v1/tv/metadata-source";
    assert_eq!(
        request(&base, "PUT", global, json!({"language":"de","revision":1}))
            .await
            .0,
        200
    );
    let (code, items) = request(
        &base,
        "GET",
        "/api/v1/tv/series/lookup?term=Series",
        Value::Null,
    )
    .await;
    assert_eq!(code, 200);
    assert_eq!(items[0]["external_id"], 101);
    let targets = seed(&base, &scratch).await;
    let runtime = commands::start_with_metadata(db.clone(), refresh, client)
        .await
        .unwrap();
    state.version.store(1, Ordering::SeqCst);
    let job = enqueue(&base, &targets[0], "normal").await;
    assert_eq!(until(&base, &job["id"], "succeeded").await["attempts"], 1);
    assert_eq!(title(&db, "tv").await, "Series 1");
    assert_eq!(
        request(&base, "GET", global, Value::Null).await.1["effective_language"],
        "de"
    );
    let calls = state.calls.lock().unwrap().clone();
    assert!(
        calls
            .windows(2)
            .any(|w| w[0] == "/search/de?term=Series" && w[1] == "/search/en?term=Series"),
        "{calls:?}"
    );
    for lang in ["de", "en"] {
        assert_eq!(
            calls
                .iter()
                .filter(|p| p.trim_end_matches('?') == format!("/shows/{lang}/101"))
                .count(),
            2,
            "{calls:?}"
        );
    }
    runtime.shutdown().await;
    stop(server).await;
    stop(upstream).await;
}

#[tokio::test]
async fn tv_language_settings_control_search_add_and_worker_refresh() {
    let scratch = Scratch::new();
    let state = Arc::new(Remote::default());
    let (endpoint, upstream) = serve(
        axum::Router::new()
            .fallback(remote)
            .with_state(state.clone()),
    )
    .await;
    let client = Arc::new(
        MetadataClient::with_origins(&format!("{endpoint}/"), &format!("{endpoint}/")).unwrap(),
    );
    let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
    let (base, server, refresh) = app(db.clone(), client.clone()).await;
    let global = "/api/v1/tv/metadata-source";
    let series = "/api/v1/tv/metadata-source/1";
    let (status, initial) = request(&base, "GET", global, Value::Null).await;
    assert_eq!(status, 200);
    assert_eq!(initial["effective_language"], "en");
    assert_eq!(request(&base, "GET", series, Value::Null).await.0, 404);
    for language in ["inherit", "xx", "../fr"] {
        assert_eq!(
            request(
                &base,
                "PUT",
                global,
                json!({"language":language,"revision":1})
            )
            .await
            .0,
            400
        );
    }
    assert_eq!(
        request(&base, "PUT", global, json!({"language":"is","revision":1}))
            .await
            .0,
        200
    );
    let (code, items) = request(
        &base,
        "GET",
        "/api/v1/tv/series/lookup?term=Series",
        Value::Null,
    )
    .await;
    assert_eq!(code, 200, "{items}");
    assert_eq!(items[0]["external_id"], 101);
    let targets = seed(&base, &scratch).await;
    assert!(
        state
            .calls
            .lock()
            .unwrap()
            .iter()
            // The shared HTTP builder can append a bare query delimiter to detail URLs.
            .any(|path| path.strip_suffix('?').unwrap_or(path) == "/shows/is/101")
    );
    assert_eq!(
        request(&base, "PUT", series, json!({"language":"fr","revision":2}))
            .await
            .0,
        200
    );
    assert_eq!(
        request(&base, "PUT", global, json!({"language":"en","revision":2}))
            .await
            .0,
        409
    );
    assert_eq!(
        request(&base, "PUT", global, json!({"language":"en","revision":3}))
            .await
            .0,
        200
    );
    let runtime = commands::start_with_metadata(db.clone(), refresh, client)
        .await
        .unwrap();
    state.version.store(1, Ordering::SeqCst);
    let job = enqueue(&base, &targets[0], "normal").await;
    until(&base, &job["id"], "succeeded").await;
    assert!(
        state
            .calls
            .lock()
            .unwrap()
            .iter()
            // The shared HTTP builder can append a bare query delimiter to detail URLs.
            .any(|path| path.strip_suffix('?').unwrap_or(path) == "/shows/fr/101")
    );
    // The localized fixture distinguishes a translated write from an English fallback.
    assert_eq!(title(&db, "tv").await, "Été:1/Nord?");
    let episode = db
        .connect()
        .await
        .unwrap()
        .query(
            "SELECT title FROM episodes WHERE series_id=1 AND tvdb_id=501",
            (),
        )
        .await
        .unwrap()
        .next()
        .await
        .unwrap()
        .unwrap();
    assert_eq!(episode.get::<String>(0).unwrap(), "Le phare 1");
    // The request already in flight will deliver French text after the override clears.
    state.mode.store(2, Ordering::SeqCst);
    state.version.store(2, Ordering::SeqCst);
    let stale = enqueue(&base, &targets[0], "normal").await;
    tokio::time::timeout(Duration::from_secs(5), state.started.notified())
        .await
        .unwrap();
    let (code, updated) = request(
        &base,
        "PUT",
        series,
        json!({"language":"inherit","revision":4}),
    )
    .await;
    assert_eq!(code, 200);
    assert_eq!(updated["effective_language"], "en");
    assert!(updated["override_language"].is_null());
    state.release.add_permits(1);
    assert_eq!(
        until(&base, &stale["id"], "failed").await["error_code"],
        "target_changed"
    );
    // Preserve the last published French title, even after the stale response arrives.
    assert_eq!(title(&db, "tv").await, "Été:1/Nord?");

    // Missing localized metadata must never mark the series deleted.
    assert_eq!(
        request(&base, "PUT", global, json!({"language":"is","revision":5}))
            .await
            .0,
        200
    );
    let original = lifecycle(&db).await;
    state.mode.store(5, Ordering::SeqCst);
    let missing = enqueue(&base, &targets[0], "normal").await;
    until(&base, &missing["id"], "retry_wait").await;
    assert_eq!(lifecycle(&db).await, original);
    runtime.shutdown().await;
    stop(server).await;
    stop(upstream).await;
}

#[tokio::test]
async fn tv_language_folder_preview_uses_draft_title_and_rejects_stale_results() {
    let scratch = Scratch::new();
    let state = Arc::new(Remote::default());
    let (endpoint, upstream) = serve(
        axum::Router::new()
            .fallback(remote)
            .with_state(state.clone()),
    )
    .await;
    let client = Arc::new(
        MetadataClient::with_origins(&format!("{endpoint}/"), &format!("{endpoint}/")).unwrap(),
    );
    let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
    let (base, server, _refresh) = app(db.clone(), client).await;
    seed(&base, &scratch).await;
    let c = db.connect().await.unwrap();
    c.execute(
        "INSERT INTO series(id,title,path) VALUES(2,'Legacy','/legacy')",
        (),
    )
    .await
    .unwrap();
    let source = "/api/v1/tv/metadata-source";
    let series = format!("{source}/1");
    let folder = format!("{series}/folder");
    state.calls.lock().unwrap().clear();
    for (selector, expected) in [
        ("1/folder", 400),
        ("1/folder?language=fr&revision=0", 400),
        ("1/folder?language=fr&revision=9007199254740992", 400),
        ("1/folder?language=fr&revision=2", 409),
        ("1/folder?language=..%2Ffr&revision=1", 400),
        ("1/folder?language=fr&revision=1&language=is", 400),
        ("1/folder?language=fr&revision=1&title=Override", 400),
        ("0/folder?language=fr&revision=1", 400),
        ("2/folder?language=fr&revision=1", 422),
        ("3/folder?language=fr&revision=1", 404),
    ] {
        let (status, _) = request(&base, "GET", &format!("{source}/{selector}"), Value::Null).await;
        assert_eq!(status, expected, "{selector}");
    }
    assert!(state.calls.lock().unwrap().is_empty());

    let draft = format!("{folder}?language=fr&revision=1");
    let (status, empty) = request(&base, "GET", &draft, Value::Null).await;
    assert_eq!(status, 200);
    assert_eq!(empty["title"], "Été:0/Nord?");
    assert!(
        empty["folder"].is_null(),
        "An unset format must not invent a destination"
    );
    c.execute("UPDATE naming_settings SET series_folder_format='TV - {Series Title}',
        colon_replacement='custom',custom_colon_replacement='+',revision=revision+1 WHERE domain='tv'", ()).await.unwrap();
    let (status, preview) = request(&base, "GET", &draft, Value::Null).await;
    assert_eq!(status, 200);
    assert_eq!(
        preview,
        json!({"series_id":1,"revision":1,"naming_revision":4,
        "language":"fr","title":"Été:0/Nord?","folder":"TV - Été+0-Nord"})
    );
    let (_, saved) = request(&base, "GET", &series, Value::Null).await;
    assert_eq!(saved["effective_language"], "en");
    assert_eq!(saved["revision"], 1);
    assert_eq!(
        request(&base, "PUT", source, json!({"language":"is","revision":1}))
            .await
            .0,
        200
    );
    assert_eq!(
        request(&base, "PUT", &series, json!({"language":"fr","revision":2}))
            .await
            .0,
        200
    );
    let (status, preview) = request(
        &base,
        "GET",
        &format!("{folder}?language=inherit&revision=3"),
        Value::Null,
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(preview["language"], "is");
    assert_eq!(preview["folder"], "TV - Series 0");

    // Neither a naming edit nor changing and restoring the language may revive a delayed read.
    state.mode.store(2, Ordering::SeqCst);
    let delayed = format!("{folder}?language=fr&revision=3");
    for change_language in [false, true] {
        let (response, ()) = tokio::join!(request(&base, "GET", &delayed, Value::Null), async {
            tokio::time::timeout(Duration::from_secs(4), state.started.notified())
                .await
                .unwrap();
            if change_language {
                for (revision, language) in [(3, "inherit"), (4, "fr")] {
                    assert_eq!(
                        request(
                            &base,
                            "PUT",
                            &series,
                            json!({ "revision":revision, "language":language })
                        )
                        .await
                        .0,
                        200
                    );
                }
            } else {
                c.execute("UPDATE naming_settings SET series_folder_format='{Series Title}',revision=revision+1 WHERE domain='tv'", ()).await.unwrap();
            }
            state.release.add_permits(1);
        });
        assert_eq!(response.0, 409);
        assert!(response.1.get("title").is_none());
    }
    state.mode.store(5, Ordering::SeqCst);
    let missing = format!("{folder}?language=fr&revision=5");
    assert_eq!(request(&base, "GET", &missing, Value::Null).await.0, 502);
    assert_eq!(title(&db, "tv").await, "Series 0");
    assert_eq!(title(&db, "movies").await, "Movie 0");
    assert!(scratch.0.join("tv").is_dir());
    assert_eq!(std::fs::read_dir(scratch.0.join("tv")).unwrap().count(), 0);
    stop(server).await;
    stop(upstream).await;
}

#[tokio::test]
async fn tv_language_changes_retire_only_affected_in_flight_refreshes_even_when_reversed() {
    let scratch = Scratch::new();
    let state = Arc::new(Remote::default());
    let (endpoint, upstream) = serve(
        axum::Router::new()
            .fallback(remote)
            .with_state(state.clone()),
    )
    .await;
    let client = Arc::new(
        MetadataClient::with_origins(&format!("{endpoint}/"), &format!("{endpoint}/")).unwrap(),
    );
    let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
    let (base, server, refresh) = app(db.clone(), client.clone()).await;
    let targets = seed(&base, &scratch).await;
    db.connect()
        .await
        .unwrap()
        .execute(
            "INSERT INTO series(id,tvdb_id,title,path) VALUES(2,102,'Other','/other')",
            (),
        )
        .await
        .unwrap();
    let global = "/api/v1/tv/metadata-source";
    let series = "/api/v1/tv/metadata-source/1";
    let other = "/api/v1/tv/metadata-source/2";
    let runtime = commands::start_with_metadata(db.clone(), refresh, client)
        .await
        .unwrap();
    assert_eq!(
        request(&base, "PUT", series, json!({"revision":1,"language":"fr"}))
            .await
            .0,
        200
    );
    state.mode.store(2, Ordering::SeqCst);
    let kept = enqueue(&base, &targets[0], "normal").await;
    tokio::time::timeout(Duration::from_secs(5), state.started.notified())
        .await
        .unwrap();
    // This read has its own override. A changed default and a different series do not affect it.
    for (path, revision) in [(global, 2), (other, 3)] {
        assert_eq!(
            request(
                &base,
                "PUT",
                path,
                json!({"revision":revision,"language":"is"})
            )
            .await
            .0,
            200
        );
    }
    state.release.add_permits(1);
    until(&base, &kept["id"], "succeeded").await;
    assert_eq!(title(&db, "tv").await, "Été:0/Nord?");

    state.version.store(1, Ordering::SeqCst);
    let stale = enqueue(&base, &targets[0], "normal").await;
    tokio::time::timeout(Duration::from_secs(5), state.started.notified())
        .await
        .unwrap();
    for (revision, language) in [(4, "inherit"), (5, "fr")] {
        assert_eq!(
            request(
                &base,
                "PUT",
                series,
                json!({"revision":revision,"language":language})
            )
            .await
            .0,
            200
        );
    }
    state.release.add_permits(1);
    assert_eq!(
        until(&base, &stale["id"], "failed").await["error_code"],
        "target_changed"
    );
    assert_eq!(title(&db, "tv").await, "Été:0/Nord?");

    // A delayed English 404 could mark a series deleted even if its default has been restored.
    for (path, revision, language) in [(series, 6, "inherit"), (global, 7, "en")] {
        assert_eq!(
            request(
                &base,
                "PUT",
                path,
                json!({"revision":revision,"language":language})
            )
            .await
            .0,
            200
        );
    }
    let lifecycle_before = lifecycle(&db).await;
    let (arrived, release) = state.hold404();
    state.mode.store(6, Ordering::SeqCst);
    let missing = enqueue(&base, &targets[0], "normal").await;
    tokio::time::timeout(Duration::from_secs(5), arrived)
        .await
        .unwrap()
        .unwrap();
    for (revision, language) in [(8, "is"), (9, "en")] {
        assert_eq!(
            request(
                &base,
                "PUT",
                global,
                json!({"revision":revision,"language":language})
            )
            .await
            .0,
            200
        );
    }
    let _ = release.send(());
    assert_eq!(
        until(&base, &missing["id"], "failed").await["error_code"],
        "target_changed"
    );
    runtime.shutdown().await;
    assert_eq!(lifecycle(&db).await, lifecycle_before);
    assert_eq!(title(&db, "tv").await, "Été:0/Nord?");
    stop(server).await;
    stop(upstream).await;
}

#[tokio::test]
async fn native_country_and_calendar_preferences_drive_certifications_and_survive_layout_saves() {
    let scratch = Scratch::new();
    let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
    let (source,peer)=serve(axum::Router::new().route("/movie/101", axum::routing::get(async || axum::Json(json!({
        "title":"Beacon","tmdbId":101,"year":2021,
        "translations":[{"language":"is","title":"Viti","overview":"Saga vitans"}],
        "certifications":[{"country":"US","certification":"PG"},{"country":"GB","certification":"12A"}]
    }))))).await;
    let client = Arc::new(
        MetadataClient::with_origins(&format!("{source}/"), &format!("{source}/")).unwrap(),
    );
    let (base, server, refresh) = app(db.clone(), client.clone()).await;
    let ui = "/api/v1/config/ui";
    let detail = "/api/v1/movies/lookup/101";
    let (_, initial) = request(&base, "GET", ui, Value::Null).await;
    assert_eq!(initial["certification_country"], "us");
    assert_eq!(
        request(&base, "GET", detail, Value::Null).await.1["certification"],
        "PG"
    );
    let mut next = initial.clone();
    next["certification_country"] = json!("gb");
    next["color_impaired_domains"] = json!(["movies"]);
    for (field, bad) in [
        ("certification_country", json!("zz")),
        ("color_impaired_domains", json!(["movies", "movies"])),
        ("color_impaired_domains", json!(["movie"])),
    ] {
        let mut invalid = next.clone();
        invalid[field] = bad;
        assert_eq!(request(&base, "PUT", ui, invalid).await.0, 400);
    }
    let (status, saved) = request(&base, "PUT", ui, next).await;
    assert_eq!(status, 200, "{saved}");
    assert_eq!(saved["certification_country"], "gb");
    assert_eq!(saved["color_impaired_domains"], json!(["movies"]));
    // Stale or layout-only writers cannot undo the separate domain settings.
    assert_eq!(request(&base, "PUT", ui, initial).await.0, 409);
    let legacy = json!({"revision":saved["revision"],"library":saved["library"]});
    let (status, mut latest) = request(&base, "PUT", ui, legacy).await;
    assert_eq!(status, 200);
    assert_eq!(latest["certification_country"], "gb");
    assert_eq!(latest["color_impaired_domains"], json!(["movies"]));
    assert_eq!(request(&base, "GET", ui, Value::Null).await.1, latest);
    assert_eq!(
        request(&base, "GET", detail, Value::Null).await.1["certification"],
        "12A"
    );
    let path = scratch.0.join("Beacon");
    std::fs::create_dir(&path).unwrap();
    let input = json!({"tmdb_id":101,"path":path,"settings":{"monitored":false,"minimum_availability":"released"}});
    let (status, added) = request(&base, "POST", "/api/v1/movies/lookup", input).await;
    assert_eq!(status, 201, "{added}");
    latest["color_impaired_domains"] = json!(["tv"]);
    latest["certification_country"] = json!("us");
    let (_, changed) = request(&base, "PUT", ui, latest).await;
    assert_eq!(changed["color_impaired_domains"], json!(["tv"]));
    assert_eq!(
        request(&base, "GET", detail, Value::Null).await.1["certification"],
        "PG"
    );
    // Changing the preference affects future fetches, never existing catalog rows.
    let c = db.connect().await.unwrap();
    let stored = || async {
        c.query(
            "SELECT certification FROM movie_metadata WHERE tmdb_id=101",
            (),
        )
        .await
        .unwrap()
        .next()
        .await
        .unwrap()
        .unwrap()
        .get::<String>(0)
        .unwrap()
    };
    assert_eq!(stored().await, "12A");
    // Writers can choose another country and language independently of the UI.
    let facts=c.query("SELECT json_extract(regional_certifications_json,'$.us'),json_extract(localized_plots_json,'$.is') FROM movie_metadata WHERE tmdb_id=101",()).await.unwrap().next().await.unwrap().unwrap();
    assert_eq!(facts.get::<String>(0).unwrap(), "PG");
    assert_eq!(facts.get::<String>(1).unwrap(), "Saga vitans");
    drop(facts); // Release the read snapshot before observing the worker commit.
    let runtime = commands::start_with_metadata(db.clone(), refresh, client)
        .await
        .unwrap();
    let target = json!({"media_type":"movies","movie_id":added["id"]});
    let job = enqueue(&base, &target, "normal").await;
    until(&base, &job["id"], "succeeded").await;
    assert_eq!(stored().await, "PG");
    // The next worker pass must also use a non-default region.
    let mut next = changed;
    next["certification_country"] = json!("gb");
    next["color_impaired_domains"] = json!([]);
    let (status, reset) = request(&base, "PUT", ui, next).await;
    assert_eq!(status, 200);
    assert!(reset.get("color_impaired_domains").is_none());
    let job = enqueue(&base, &target, "normal").await;
    until(&base, &job["id"], "succeeded").await;
    assert_eq!(stored().await, "12A");
    runtime.shutdown().await;
    stop(server).await;
    stop(peer).await;
}

// Keep a due backup or health sweep from consuming a worker turn under test.
async fn defer_backup_and_health(db: &Database) {
    db.connect().await.unwrap().execute_batch(
        "UPDATE backup_settings SET next_backup_at=unixepoch()+86400;
         UPDATE health_lifecycle SET grace_due_at=unixepoch()+86400,next_scheduled_at=unixepoch()+86400;
         UPDATE health_checks SET due_at=unixepoch()+86400 WHERE due_at IS NOT NULL;"
    ).await.unwrap();
}

#[tokio::test]
async fn scheduled_refresh_coalesces_missed_runs_and_resumes_both_libraries() {
    const SCHEDULES: &str = "/api/v1/metadata-refresh/schedules";
    async fn schedule(base: &str, media: &str) -> Value {
        let (code, rows) = request(base, "GET", SCHEDULES, Value::Null).await;
        assert_eq!(code, 200, "{rows}");
        let rows = rows.as_array().unwrap();
        assert_eq!(rows.len(), 2);
        rows.iter()
            .find(|row| row["media_type"] == media)
            .unwrap()
            .clone()
    }
    let scratch = Scratch::new();
    let path = scratch.0.join("db");
    let state = Arc::new(Remote::default());
    let (endpoint, upstream) = serve(
        axum::Router::new()
            .fallback(remote)
            .with_state(state.clone()),
    )
    .await;
    let client = Arc::new(
        MetadataClient::with_origins(&format!("{endpoint}/"), &format!("{endpoint}/")).unwrap(),
    );
    let db = Arc::new(Database::open_local(&path).await.unwrap());
    let (base, server, refresh) = app(db.clone(), client.clone()).await;
    let targets = seed(&base, &scratch).await;
    let driver = commands::start_driven_with_metadata(db.clone(), refresh, client.clone())
        .await
        .unwrap();
    defer_backup_and_health(&db).await;
    // The scheduled pass joins a targeted command; neither may reject a vanished
    // episode or leave its slot occupied when the surviving identity moves there.
    db.connect()
        .await
        .unwrap()
        .execute_batch(
            "UPDATE episodes SET number=2 WHERE tvdb_id=501;
         INSERT INTO episodes(series_id,tvdb_id,season,number,title) VALUES(1,502,1,1,'Gone');",
        )
        .await
        .unwrap();
    let before = schedule(&base, "tv").await;
    let manual = enqueue(&base, &targets[0], "high").await;
    assert_eq!(schedule(&base, "tv").await, before);
    state.version.store(1, Ordering::SeqCst);
    state.calls.lock().unwrap().clear();
    db.connect()
        .await
        .unwrap()
        .execute_batch(
            "INSERT INTO series(id,title,path) VALUES(2,'Legacy','/tv/legacy');
         UPDATE library_refresh_schedules SET next_run_at=0;",
        )
        .await
        .unwrap();
    assert!(driver.step().await.unwrap());
    // A due pass joins the high-priority manual request without resetting it or duplicating it.
    assert_eq!(
        until(&base, &manual["id"], "succeeded").await["attempts"],
        1
    );
    let active = schedule(&base, "movies").await;
    assert!(active["run_id"].is_string());
    assert!(active["next_run_at"].is_null());
    assert_eq!(schedule(&base, "tv").await["refreshed"], 1);
    let row = db
        .connect()
        .await
        .unwrap()
        .query(
            "SELECT tvdb_id,number,count(*) FROM episodes WHERE series_id=1",
            (),
        )
        .await
        .unwrap()
        .next()
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (
            row.get::<i64>(0).unwrap(),
            row.get::<i64>(1).unwrap(),
            row.get::<i64>(2).unwrap()
        ),
        (501, 1, 1)
    );
    drop(driver);
    stop(server).await;
    drop(db);

    let db = Arc::new(Database::open_local(&path).await.unwrap());
    let (base, server, refresh) = app(db.clone(), client.clone()).await;
    let driver = commands::start_driven_with_metadata(db.clone(), refresh, client)
        .await
        .unwrap();
    defer_backup_and_health(&db).await;
    assert_eq!(schedule(&base, "movies").await, active);
    // The next TV row has no TVDB identity. A later addition waits for the next pass.
    let c = db.connect().await.unwrap();
    c.execute(
        "INSERT INTO series(id,tvdb_id,title,path) VALUES(3,303,'New','/tv/new')",
        (),
    )
    .await
    .unwrap();
    for _ in 0..3 {
        driver.step().await.unwrap();
    }
    assert_eq!(state.calls.lock().unwrap().len(), 2);
    assert_eq!(title(&db, "tv").await, "Series 1");
    assert_eq!(title(&db, "movies").await, "Movie 1");
    for (media, interval, skipped) in [("tv", 43200, 1), ("movies", 86400, 0)] {
        let last = schedule(&base, media).await;
        assert_eq!(last["last_result"], "succeeded", "{last}");
        assert_eq!(last["refreshed"], 1);
        assert_eq!(last["skipped"], skipped);
        assert_eq!(
            last["next_run_at"].as_i64().unwrap() - last["completed_at"].as_i64().unwrap(),
            interval
        );
        let table = if media == "tv" { "series" } else { "movies" };
        assert_eq!(
            c.query(&format!("SELECT monitored FROM {table} WHERE id=1"), ())
                .await
                .unwrap()
                .next()
                .await
                .unwrap()
                .unwrap()
                .get::<i64>(0)
                .unwrap(),
            0
        );
    }

    // Cancellation targets a single run, even after a lost reply and a later tick.
    state.mode.store(1, Ordering::SeqCst);
    for reuse in [false, true] {
        c.execute(
            "UPDATE library_refresh_schedules SET next_run_at=0 WHERE media_type='movies'",
            (),
        )
        .await
        .unwrap();
        driver.step().await.unwrap();
        let run = schedule(&base, "movies").await;
        let id = run["run_id"].as_str().unwrap();
        let cancel = format!("{SCHEDULES}/{id}/cancel");
        let stale = format!("{SCHEDULES}/{}/cancel", active["run_id"].as_str().unwrap());
        assert_eq!(request(&base, "POST", &stale, Value::Null).await.0, 404);
        let child = c
            .query(
                "SELECT command_id FROM library_refresh_schedules WHERE media_type='movies'",
                (),
            )
            .await
            .unwrap()
            .next()
            .await
            .unwrap()
            .unwrap()
            .get::<String>(0)
            .unwrap();
        if reuse {
            assert_eq!(enqueue(&base, &targets[1], "normal").await["id"], child);
        }
        assert_eq!(
            request(&base, "POST", &cancel, Value::Null).await,
            (200, json!(id))
        );
        assert_eq!(schedule(&base, "movies").await["last_result"], "cancelled");
        let detail = request(
            &base,
            "GET",
            &format!("/api/v1/metadata-refresh/commands/{child}"),
            Value::Null,
        )
        .await
        .1;
        assert_eq!(
            detail["status"],
            if reuse { "retry_wait" } else { "cancelled" }
        );
    }
    drop(driver);
    stop(server).await;
    stop(upstream).await;
}

#[path = "../metadata_commands/scene.rs"]
mod scene;

#[tokio::test]
async fn media_management_refresh_rescan_and_empty_folders() {
    use hrrdarr::{
        api::MediaDomain,
        import_policy::{self, RescanAfterRefresh},
    };
    let _lock = crate::IMPORT_LOCK.lock().await;
    let scratch = Scratch::new();
    let (endpoint, upstream) = serve(
        axum::Router::new()
            .fallback(remote)
            .with_state(Arc::new(Remote::default())),
    )
    .await;
    let client = Arc::new(
        MetadataClient::with_origins(&format!("{endpoint}/"), &format!("{endpoint}/")).unwrap(),
    );
    let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
    let (base, server, refresh) = app(db.clone(), client.clone()).await;
    let targets = seed(&base, &scratch).await;
    defer_backup_and_health(&db).await;
    let c = db.connect().await.unwrap();
    let driver = commands::start_driven_with_metadata(db.clone(), refresh, client)
        .await
        .unwrap();
    for (target, domain, media) in [
        (&targets[0], MediaDomain::Tv, "tv"),
        (&targets[1], MediaDomain::Movies, "movies"),
    ] {
        let path = scratch.0.join(media);
        std::fs::remove_dir(&path).unwrap();
        let mut m = import_policy::read(&c, domain)
            .await
            .unwrap()
            .media_management;
        m.create_empty_folders = true;
        m.rescan_after_refresh = RescanAfterRefresh::Never;
        c.execute(
            "UPDATE import_policies SET media_management_json=? WHERE media_type=?",
            libsql::params![serde_json::to_string(&m).unwrap(), media],
        )
        .await
        .unwrap();
        let refresh = enqueue(&base, target, "high").await;
        assert!(driver.step().await.unwrap());
        until(&base, &refresh["id"], "succeeded").await;
        assert!(path.is_dir());
        let count = || async {
            c.query(
                "SELECT count(*) FROM rescan_commands WHERE media_type=?",
                [media],
            )
            .await
            .unwrap()
            .next()
            .await
            .unwrap()
            .unwrap()
            .get::<i64>(0)
            .unwrap()
        };
        assert_eq!(count().await, 0);
        m.rescan_after_refresh = RescanAfterRefresh::AfterManual;
        c.execute(
            "UPDATE import_policies SET media_management_json=? WHERE media_type=?",
            libsql::params![serde_json::to_string(&m).unwrap(), media],
        )
        .await
        .unwrap();
        let scheduled = enqueue(&base, target, "high").await;
        c.execute(
            "INSERT INTO library_refresh_children(command_id) VALUES(?)",
            [scheduled["id"].as_str().unwrap()],
        )
        .await
        .unwrap();
        assert!(driver.step().await.unwrap());
        until(&base, &scheduled["id"], "succeeded").await;
        assert_eq!(count().await, 0);
        // A manual library pass also owns private children. Its origin must survive until settlement.
        let manual = enqueue(&base, target, "high").await;
        let child = manual["id"].as_str().unwrap();
        c.execute(
            "INSERT INTO library_refresh_children(command_id) VALUES(?)",
            [child],
        )
        .await
        .unwrap();
        c.execute("UPDATE library_refresh_schedules SET run_id=?,upper_id=1,cursor_id=1,started_at=unixepoch(),command_id=?,manual_pass=1 WHERE media_type=?",libsql::params![uuid::Uuid::new_v4().to_string(),child,media]).await.unwrap();
        assert!(driver.step().await.unwrap());
        until(&base, &manual["id"], "succeeded").await;
        assert_eq!(count().await, 1);
        c.execute(
            "UPDATE library_refresh_schedules SET next_run_at=0 WHERE media_type=?",
            [media],
        )
        .await
        .unwrap();
        std::fs::remove_dir(&path).unwrap();
        // Normal-priority scans can queue behind other worker maintenance.
        for _ in 0..12 {
            if path.is_dir() {
                break;
            }
            if !driver.step().await.unwrap() {
                break;
            }
        }
        let scan = c
            .query(
                "SELECT status,skip_reason,error_code FROM rescan_commands WHERE media_type=?",
                [media],
            )
            .await
            .unwrap()
            .next()
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            scan.get::<String>(0).unwrap(),
            "succeeded",
            "{:?} {:?}",
            scan.get_value(1),
            scan.get_value(2)
        );
        // A retained libSQL row keeps this observer on the previous read snapshot.
        // Release it before checking the next scan committed by the worker connection.
        drop(scan);
        assert!(path.is_dir());
        m.create_empty_folders = false;
        m.delete_empty_folders = true;
        c.execute(
            "UPDATE import_policies SET media_management_json=? WHERE media_type=?",
            libsql::params![serde_json::to_string(&m).unwrap(), media],
        )
        .await
        .unwrap();
        if media == "tv" {
            std::fs::create_dir(path.join("Season 01")).unwrap();
            std::fs::create_dir(path.join("unrelated")).unwrap();
            std::fs::write(path.join("keep.txt"), b"keep").unwrap();
        }
        // Retry a refresh that found the target busy before this worker turn.
        let column = if media == "tv" {
            "series_id"
        } else {
            "movie_id"
        };
        c.execute(
            &format!("INSERT INTO pending_refresh_rescans({column},retry_at) VALUES(1,0)"),
            (),
        )
        .await
        .unwrap();
        // The worker may first run housekeeping or pass settlement. Wait for
        // both normal-priority scans to finish, not just a non-idle iteration.
        let completed = || async {
            c.query(
                "SELECT count(*) FROM rescan_commands WHERE media_type=? AND status='succeeded'",
                [media],
            )
            .await
            .unwrap()
            .next()
            .await
            .unwrap()
            .unwrap()
            .get::<i64>(0)
            .unwrap()
        };
        for _ in 0..12 {
            if completed().await == 2 || !driver.step().await.unwrap() {
                break;
            }
        }
        assert_eq!(completed().await, 2);
        assert!(
            c.query("SELECT 1 FROM pending_refresh_rescans", ())
                .await
                .unwrap()
                .next()
                .await
                .unwrap()
                .is_none()
        );
        if media == "tv" {
            assert!(!path.join("Season 01").exists());
            assert!(path.join("unrelated").is_dir());
            assert!(path.join("keep.txt").exists());
        } else {
            assert!(!path.exists())
        }
    }
    stop(server).await;
    stop(upstream).await;
}
