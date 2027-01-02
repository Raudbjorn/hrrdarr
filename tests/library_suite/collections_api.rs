//! Collections end to end: metadata adoption on add, REST policy, and the RefreshCollections command
//! running in the real worker against a mock metadata peer on 127.0.0.1:0.
use axum::{
    Json, Router,
    extract::{Path, State},
    http::StatusCode,
    routing::get,
};
use hrrdarr::{
    autotagging, collections, commands,
    db::{Database, Error},
    library,
    metadata::MetadataClient,
    providers, tags,
};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};

struct Scratch(std::path::PathBuf);
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
type Peer = Arc<Mutex<Value>>; // {"movie":{id:body}, "collection":{id:body|null}}
async fn movie(State(p): State<Peer>, Path(id): Path<i64>) -> (StatusCode, Json<Value>) {
    match p.lock().unwrap()["movie"][id.to_string()].clone() {
        Value::Null => (StatusCode::NOT_FOUND, Json(Value::Null)),
        // Test sentinel for a transient upstream outage.
        Value::String(s) if s == "unavailable" => {
            (StatusCode::SERVICE_UNAVAILABLE, Json(Value::Null))
        }
        v => (StatusCode::OK, Json(v)),
    }
}
async fn collection(State(p): State<Peer>, Path(id): Path<i64>) -> axum::response::Response {
    use axum::response::IntoResponse;
    let (limited, body) = {
        let p = p.lock().unwrap();
        let body = &p["collection"][id.to_string()];
        (
            body["rate_limit"]
                .as_i64()
                .or_else(|| p["rate_limit"].as_i64()),
            body.clone(),
        )
    };
    // A per-collection Retry-After lets a slice make progress before the first 429.
    if let Some(seconds) = limited {
        return (
            StatusCode::TOO_MANY_REQUESTS,
            [("retry-after", seconds.to_string())],
        )
            .into_response();
    }
    match body {
        Value::Null => (StatusCode::NOT_FOUND, Json(Value::Null)).into_response(),
        Value::String(s) if s == "unavailable" => StatusCode::SERVICE_UNAVAILABLE.into_response(),
        v => (StatusCode::OK, Json(v)).into_response(),
    }
}
async fn server(app: Router) -> (String, tokio::task::JoinHandle<()>) {
    server_until(app, std::future::pending()).await
}
async fn server_until(
    app: Router,
    stop: impl Future<Output = ()> + Send + 'static,
) -> (String, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    (
        format!("http://{address}"),
        tokio::spawn(async move {
            axum::serve(listener, app)
                .with_graceful_shutdown(stop)
                .await
                .unwrap()
        }),
    )
}
fn film(id: i64, title: &str, year: i64, collection: Value) -> Value {
    json!({"tmdbId":id,"title":title,"year":year,"runtime":100,"collection":collection})
}
struct H {
    files: Arc<Scratch>,
    stop_api: Arc<tokio::sync::Notify>,
    db: Arc<Database>,
    peer: Peer,
    client: Arc<MetadataClient>,
    refresh: providers::RefreshClient,
    api: String,
    http: reqwest::Client,
    worker: Option<commands::Runtime>,
    tasks: Vec<tokio::task::JoinHandle<()>>,
}
impl Drop for H {
    fn drop(&mut self) {
        for t in &self.tasks {
            t.abort();
        }
    }
}
async fn harness() -> Result<H, Error> {
    harness_with(None).await
}
/// With a release key the providers API is served too, so tests can configure indexers and the
/// worker can seal search offers.
async fn harness_with(key: Option<&str>) -> Result<H, Error> {
    let mut h = idle_harness(key).await?;
    h.worker = Some(
        commands::start_with_metadata(h.db.clone(), h.refresh.clone(), h.client.clone())
            .await
            .unwrap(),
    );
    Ok(h)
}
async fn idle_harness(key: Option<&str>) -> Result<H, Error> {
    let dir = std::env::temp_dir().join(format!("hrrdarr-collections-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir(&dir)?;
    let peer: Peer = Arc::new(Mutex::new(json!({"movie":{},"collection":{}})));
    open_harness(Arc::new(Scratch(dir)), peer, key).await
}
async fn open_harness(files: Arc<Scratch>, peer: Peer, key: Option<&str>) -> Result<H, Error> {
    let (origin, up) = server(
        Router::new()
            .route("/movie/{id}", get(movie))
            .route("/movie/collection/{id}", get(collection))
            .with_state(peer.clone()),
    )
    .await;
    let client = Arc::new(MetadataClient::with_origins(
        &format!("{origin}/"),
        &format!("{origin}/"),
    )?);
    let db = Arc::new(Database::open_local(files.0.join("db")).await?);
    let (provider_api, refresh_client) = providers::router_with_refresh(
        db.clone(),
        key.map(|hex| Arc::new(providers::CredentialKey::from_hex(hex).unwrap())),
    );
    let mut routes = library::metadata_router(db.clone(), client.clone())
        .merge(library::router(db.clone()))
        .merge(tags::router(db.clone()))
        .merge(autotagging::router(db.clone()))
        .merge(collections::router(db.clone()))
        .merge(commands::router(db.clone()));
    if key.is_some() {
        routes = routes.merge(provider_api);
    }
    let stop_api = Arc::new(tokio::sync::Notify::new());
    let (api, app) = server_until(routes, stop_api.clone().notified_owned()).await;
    Ok(H {
        files,
        stop_api,
        db,
        peer,
        client,
        refresh: refresh_client,
        api,
        http: reqwest::Client::builder()
            // Reasoning: 5s was raised to 30s when the search-on-add tests joined this binary.
            // Run in parallel on an oversubscribed host, local requests exceeded 5s while the
            // same tests passed serially; the timeout only bounds a hung request.
            .timeout(std::time::Duration::from_secs(30))
            .build()?,
        worker: None,
        tasks: vec![up, app],
    })
}
impl H {
    async fn call(&self, method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
        let mut r = self.http.request(
            reqwest::Method::from_bytes(method.as_bytes()).unwrap(),
            format!("{}{path}", self.api),
        );
        if let Some(b) = body {
            r = r
                .header("content-type", "application/json")
                .body(b.to_string());
        }
        let resp = r.send().await.unwrap();
        let status = resp.status().as_u16();
        let bytes = resp.bytes().await.unwrap();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }
    async fn scalar(&self, sql: &str) -> i64 {
        let c = self.db.connect().await.unwrap();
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
    /// Polls `sql` until it yields `expected` (up to 20 seconds); returns the last value.
    async fn wait(&self, sql: &str, expected: i64) -> i64 {
        let mut value = self.scalar(sql).await;
        for _ in 0..200 {
            if value == expected {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            value = self.scalar(sql).await;
        }
        value
    }
    async fn finish(mut self) {
        if let Some(w) = self.worker.take() {
            w.shutdown().await;
        }
    }
}

#[tokio::test]
async fn adoption_policy_validation_and_refresh_command() -> Result<(), Error> {
    let h = harness().await?;
    let saga = json!({"tmdbId":900,"name":"Saga"});
    {
        let mut p = h.peer.lock().unwrap();
        p["movie"]["101"] = film(101, "Saga One", 2001, saga.clone());
        p["collection"]["900"] = json!({"tmdbId":900,"name":"Saga","overview":"Three films","parts":[
            {"tmdbId":101,"title":"Saga One","year":2001},
            {"tmdbId":102,"title":"Saga: Two?","digitalRelease":"2018-01-01T00:00:00Z","year":2003,"imdbId":"tt0000102"},
            {"tmdbId":103,"title":"Saga Three","digitalRelease":"2018-01-01T00:00:00Z","year":2005}]});
    }
    let c = h.db.connect().await?;
    c.execute(
        "INSERT INTO root_folders(media_type,path) VALUES('movies','/library/movies')",
        (),
    )
    .await?;
    let root_id = h.scalar("SELECT id FROM root_folders").await;
    c.execute("INSERT INTO quality_profiles VALUES(2,'movies','HD')", ())
        .await?;
    let profile = h
        .scalar("SELECT id FROM quality_profiles WHERE media_type='movies' ORDER BY id LIMIT 1")
        .await;

    // Adoption from metadata on add.
    let (s, added) = h
        .call(
            "POST",
            "/api/v1/movies/lookup",
            Some(json!({"tmdb_id":101,"path":"/library/movies/Saga One (2001)"})),
        )
        .await;
    assert_eq!(s, 201, "{added}");
    let (s, page) = h.call("GET", "/api/v1/movies/collections", None).await;
    assert_eq!(s, 200);
    assert_eq!(page["total"], 1);
    let id = page["items"][0]["id"].as_i64().unwrap();
    assert_eq!(page["items"][0]["tmdb_id"], 900);
    assert_eq!(
        (
            page["items"][0]["movie_count"].as_i64(),
            page["items"][0]["library_movie_count"].as_i64()
        ),
        (Some(1), Some(1))
    );
    assert_eq!(page["items"][0]["monitored"], false);
    assert_eq!(
        h.call("GET", "/api/v1/movies/collections?monitored=true", None)
            .await
            .1["total"],
        0
    );
    assert_eq!(
        h.call("GET", "/api/v1/movies/collections?q=sag", None)
            .await
            .1["total"],
        1
    );
    assert_eq!(
        h.call("GET", "/api/v1/movies/collections?q=%25", None)
            .await
            .1["total"],
        0
    );

    // Policy validation: cannot monitor without a complete policy; foreign ids and unknown fields rejected.
    let path = format!("/api/v1/movies/collections/{id}");
    assert_eq!(
        h.call("PUT", &path, Some(json!({"monitored":true})))
            .await
            .0,
        409
    );
    assert_eq!(
        h.call("PUT", &path, Some(json!({"root_folder_id":9999})))
            .await
            .0,
        400
    );
    assert_eq!(
        h.call("PUT", &path, Some(json!({"tag_ids":[1234]})))
            .await
            .0,
        400
    );
    assert_eq!(
        h.call("PUT", &path, Some(json!({"surprise":1}))).await.0,
        400
    );
    assert_eq!(
        h.call("GET", "/api/v1/movies/collections/9999", None)
            .await
            .0,
        404
    );

    // Tags + full policy; the collection tag set protects the tag from deletion.
    let (_, tag) = h
        .call("POST", "/api/v1/movies/tags", Some(json!({"label":"saga"})))
        .await;
    let tag_id = tag["id"].as_i64().unwrap();
    let (s, configured) = h
        .call(
            "PUT",
            &path,
            Some(
                json!({"quality_profile_id":profile,"root_folder_id":root_id,
        "minimum_availability":"released","search_on_add":true,"tag_ids":[tag_id]}),
            ),
        )
        .await;
    assert_eq!(s, 200, "{configured}");
    assert_eq!(configured["root_folder_path"], "/library/movies");
    assert_eq!(configured["tag_ids"], json!([tag_id]));
    assert_eq!(
        h.call("DELETE", &format!("/api/v1/movies/tags/{tag_id}"), None)
            .await
            .0,
        409
    );
    // Nothing is added by merely configuring an unmonitored collection.
    assert_eq!(h.scalar("SELECT count(*) FROM movies").await, 1);
    // Clearing the policy of a monitored collection is rejected; so is a bulk patch that would.
    assert_eq!(
        h.call(
            "PUT",
            &path,
            Some(json!({"monitored":true,"root_folder_id":null}))
        )
        .await
        .0,
        409
    );

    // RefreshCollections via the real worker adds missing members only after monitoring.
    let (s, cmd) = h
        .call(
            "POST",
            "/api/v1/movies/collections/refresh-commands",
            Some(json!({})),
        )
        .await;
    assert_eq!(s, 202, "{cmd}");
    let command_id = cmd["id"].as_str().unwrap().to_owned();
    let mut settled = Value::Null;
    for _ in 0..100 {
        let (_, v) = h
            .call(
                "GET",
                &format!("/api/v1/movies/collections/refresh-commands/{command_id}"),
                None,
            )
            .await;
        if v["status"] == "succeeded" || v["status"] == "failed" {
            settled = v;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert_eq!(settled["status"], "succeeded", "{settled}");
    assert_eq!(
        (
            settled["collections_checked"].as_i64(),
            settled["movies_added"].as_i64()
        ),
        (Some(1), Some(0))
    );
    let (_, detail) = h.call("GET", &path, None).await;
    assert_eq!(
        (
            detail["movie_count"].as_i64(),
            detail["library_movie_count"].as_i64(),
            detail["missing_movie_count"].as_i64()
        ),
        (Some(3), Some(1), Some(2))
    );
    assert_eq!(detail["overview"], "Three films");
    assert_eq!(detail["movies"].as_array().unwrap().len(), 3);
    assert!(detail["last_info_sync"].is_string());
    assert_eq!(h.scalar("SELECT count(*) FROM movies").await, 1);

    // Past release dates on the graph distinguish eligible missing films from announcements.
    // Monitoring adopts the already-known missing members with the configured policy, and
    // search-on-add commits one durable intent per addition in the same transaction.
    let (s, mon) = h.call("PUT", &path, Some(json!({"monitored":true}))).await;
    assert_eq!(s, 200, "{mon}");
    assert_eq!(mon["library_movie_count"], 3);
    assert_eq!(mon["searches_pending"], 2);
    assert_eq!(
        h.scalar("SELECT count(*) FROM collection_search_requests WHERE status='pending' AND refresh_command_id IS NULL")
            .await,
        2
    );
    assert_eq!(
        h.scalar("SELECT count(*) FROM movies WHERE path='/library/movies/Saga Two (2003)'")
            .await,
        1
    );
    assert_eq!(
        h.scalar(&format!(
            "SELECT count(*) FROM movie_tags WHERE tag_id={tag_id}"
        ))
        .await,
        2
    );
    assert_eq!(h.scalar(&format!("SELECT count(*) FROM library_settings WHERE quality_profile_id={profile} AND minimum_availability='released'")).await, 2);

    // A later refresh that removes a member from the graph removes it from the collection only.
    {
        let mut p = h.peer.lock().unwrap();
        p["collection"]["900"]["parts"] = json!([{"tmdbId":101,"title":"Saga One","year":2001},{"tmdbId":102,"title":"Saga: Two?","digitalRelease":"2018-01-01T00:00:00Z","year":2003},{"tmdbId":104,"title":"Saga Four","digitalRelease":"2018-01-01T00:00:00Z","year":2010}]);
    }
    let (_, cmd) = h
        .call(
            "POST",
            "/api/v1/movies/collections/refresh-commands",
            Some(json!({})),
        )
        .await;
    let command_id = cmd["id"].as_str().unwrap().to_owned();
    for _ in 0..100 {
        let (_, v) = h
            .call(
                "GET",
                &format!("/api/v1/movies/collections/refresh-commands/{command_id}"),
                None,
            )
            .await;
        if v["status"] == "succeeded" {
            assert_eq!(v["movies_added"], 1);
            assert_eq!(v["searches_requested"], 1);
            // Reasoning: this harness has no release key, so the durable intent is deferred
            // (`key_unavailable`) and remains outstanding rather than counted as phantom work.
            assert_eq!(v["searches_pending"], 1);
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    let (_, after) = h.call("GET", &path, None).await;
    assert_eq!(after["movie_count"], 3);
    assert_eq!(after["searches_pending"], 3);
    let deferred = h
        .wait(
            "SELECT count(*) FROM collection_search_requests WHERE status='pending' AND error_code='key_unavailable'",
            3,
        )
        .await;
    assert_eq!(
        deferred, 3,
        "key unavailability stays visible on every intent"
    );
    let (_, after) = h.call("GET", &path, None).await;
    let deferred_member = after["movies"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["tmdb_id"] == 104)
        .unwrap()
        .clone();
    assert_eq!(
        deferred_member["search_request"]["error_code"],
        "key_unavailable"
    );
    assert_eq!(deferred_member["search_request"]["status"], "pending");
    assert_eq!(h.scalar("SELECT count(*) FROM search_commands").await, 0);
    assert_eq!(
        h.scalar("SELECT count(*) FROM movies").await,
        4,
        "library movies are never deleted"
    );

    // monitor_movies bulk toggles monitoring of library members only.
    let (s, _) = h
        .call("PUT", &path, Some(json!({"monitor_movies":false})))
        .await;
    assert_eq!(s, 200);
    assert_eq!(
        h.scalar("SELECT count(*) FROM movies WHERE monitored=1")
            .await,
        1
    );
    // Bulk endpoint, and unmonitoring is always allowed.
    let (s, bulk) = h
        .call(
            "PUT",
            "/api/v1/movies/collections",
            Some(json!({"ids":[id],"patch":{"monitored":false}})),
        )
        .await;
    assert_eq!((s, &bulk[0]["monitored"]), (200, &json!(false)));
    assert_eq!(
        h.call(
            "PUT",
            "/api/v1/movies/collections",
            Some(json!({"ids":[id,id],"patch":{}}))
        )
        .await
        .0,
        400
    );
    h.finish().await;
    Ok(())
}

#[tokio::test]
async fn clear_removes_membership_and_unavailable_peer_fails_the_command() -> Result<(), Error> {
    let h = harness().await?;
    {
        let mut p = h.peer.lock().unwrap();
        p["movie"]["101"] = film(101, "Saga One", 2001, json!({"tmdbId":900,"name":"Saga"}));
    }
    let (s, _) = h
        .call(
            "POST",
            "/api/v1/movies/lookup",
            Some(json!({"tmdb_id":101,"path":"/m/Saga One"})),
        )
        .await;
    assert_eq!(s, 201);
    assert_eq!(
        h.scalar("SELECT count(*) FROM movie_collection_members")
            .await,
        1
    );
    // The collection endpoint 404s: the command records the failure per collection, not a crash.
    let (_, cmd) = h
        .call(
            "POST",
            "/api/v1/movies/collections/refresh-commands",
            Some(json!({})),
        )
        .await;
    let command_id = cmd["id"].as_str().unwrap().to_owned();
    let mut settled = Value::Null;
    for _ in 0..100 {
        let (_, v) = h
            .call(
                "GET",
                &format!("/api/v1/movies/collections/refresh-commands/{command_id}"),
                None,
            )
            .await;
        if v["status"] == "succeeded" || v["status"] == "failed" {
            settled = v;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert_eq!(settled["status"], "succeeded", "{settled}");
    assert_eq!(
        (
            settled["collections_checked"].as_i64(),
            settled["collections_failed"].as_i64()
        ),
        (Some(0), Some(1))
    );
    assert!(settled["error_code"].is_null());
    // A real outage, unlike the 404 above, means the run could not verify any collection.
    h.peer.lock().unwrap()["collection"]["900"] = json!("unavailable");
    let outage = h.refresh_collections().await;
    assert_eq!(outage["status"], "failed", "{outage}");
    assert_eq!(outage["error_code"], "metadata_unavailable");
    assert_eq!(outage["collections_failed"], 1);
    assert_eq!(outage["collections_checked"], 0);
    // Explicit null clears membership and retires a collection with no library members; the movie remains.
    h.peer.lock().unwrap()["movie"]["101"] = film(101, "Saga One", 2001, Value::Null);
    let c = h.db.connect().await?;
    let detail = h.client.movie(101).await.unwrap();
    let target = library::refresh::capture(&c, library::refresh::Target::Movies { movie_id: 1 })
        .await
        .unwrap();
    let tx = c.transaction().await.unwrap();
    library::refresh::apply(&tx, &target, library::refresh::Details::Movie(detail))
        .await
        .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(
        h.scalar("SELECT count(*) FROM movie_collection_members")
            .await,
        0
    );
    // Reasoning: main's lifecycle retirement retains removal intent instead of an empty live collection.
    assert_eq!(h.scalar("SELECT count(*) FROM movie_collections").await, 0);
    assert_eq!(
        h.scalar("SELECT count(*) FROM movie_collection_settings")
            .await,
        0
    );
    assert_eq!(h.scalar("SELECT count(*) FROM movie_collection_intents WHERE tmdb_id=900 AND removed=1 AND removal_reason='metadata_missing'").await,1);
    assert_eq!(h.scalar("SELECT count(*) FROM movies").await, 1);
    h.finish().await;
    Ok(())
}

#[tokio::test]
async fn a_rate_limited_refresh_is_requeued_and_completes_once_the_peer_recovers()
-> Result<(), Error> {
    let h = harness().await?;
    {
        let mut p = h.peer.lock().unwrap();
        let saga = json!({"tmdbId":900,"name":"Saga"});
        p["movie"]["101"] = film(101, "Saga One", 2001, saga);
        p["collection"]["900"] = json!({"tmdbId":900,"name":"Saga","overview":"One film","parts":[
            {"tmdbId":101,"title":"Saga One","year":2001}]});
    }
    let (s, _) = h
        .call(
            "POST",
            "/api/v1/movies/lookup",
            Some(json!({"tmdb_id":101,"path":"/m/Saga One"})),
        )
        .await;
    assert_eq!(s, 201);
    h.peer.lock().unwrap()["rate_limit"] = json!(1);
    let (s, cmd) = h
        .call(
            "POST",
            "/api/v1/movies/collections/refresh-commands",
            Some(json!({})),
        )
        .await;
    assert_eq!(s, 202, "{cmd}");
    let command_id = cmd["id"].as_str().unwrap().to_owned();
    // The throttled collection is not counted as failed: the run goes back to the queue.
    let mut requeued = false;
    for _ in 0..200 {
        if h.scalar("SELECT count(*) FROM collection_refresh_commands WHERE status='queued' AND attempts>=1")
            .await
            == 1
        {
            requeued = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    assert!(requeued, "a 429 must requeue the command");
    assert_eq!(
        h.scalar(
            "SELECT collections_failed+collections_checked+cursor FROM collection_refresh_commands"
        )
        .await,
        0
    );
    h.peer.lock().unwrap()["rate_limit"] = Value::Null;
    let mut settled = Value::Null;
    for _ in 0..200 {
        let (_, v) = h
            .call(
                "GET",
                &format!("/api/v1/movies/collections/refresh-commands/{command_id}"),
                None,
            )
            .await;
        if v["status"] == "succeeded" || v["status"] == "failed" {
            settled = v;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert_eq!(settled["status"], "succeeded", "{settled}");
    assert_eq!(
        (
            settled["collections_checked"].as_i64(),
            settled["collections_failed"].as_i64()
        ),
        (Some(1), Some(0))
    );
    h.finish().await;
    Ok(())
}

// Run the real scheduler one slice at a time. Sparse local IDs distinguish a cursor from a
// result count, and the upstream IDs are deliberately different from both.
async fn queued_refresh(size: i64) -> Result<(H, String), Error> {
    let h = idle_harness(None).await?;
    h.db.connect()
        .await?
        .execute(
            "WITH RECURSIVE n(x) AS (VALUES(1) UNION ALL SELECT x+1 FROM n WHERE x<?)
         INSERT INTO movie_collections(id,tmdb_id,title) SELECT 10*x,1000+x,'Series '||x FROM n",
            [size],
        )
        .await?;
    let id = h.enqueue_refresh().await;
    Ok((h, id))
}

impl H {
    async fn reopen_refresh(mut self) -> Result<Self, Error> {
        // Drain the API connections before releasing the exclusive local database owner.
        let files = self.files.clone();
        let peer = self.peer.clone();
        self.stop_api.notify_one();
        self.tasks.pop().unwrap().await?;
        drop(self);
        open_harness(files, peer, None).await
    }

    async fn refresh_slice(
        &self,
        id: &str,
        attempt: i64,
        status: &str,
        checked: i64,
        failed: i64,
    ) -> Result<Value, Error> {
        let driver = commands::start_driven_with_metadata(
            self.db.clone(),
            self.refresh.clone(),
            self.client.clone(),
        )
        .await
        .unwrap();
        if attempt > 1 {
            // Skip only the wait. Claims, counters and cursor transitions belong to the worker.
            assert_eq!(self.db.connect().await?.execute(
                "UPDATE collection_refresh_commands SET next_attempt_at=0 WHERE id=? AND status='queued'",
                [id],
            ).await?, 1);
        }
        let path = format!("/api/v1/movies/collections/refresh-commands/{id}");
        // A scheduled backup or health command can win the shared claim first.
        for _ in 0..8 {
            driver.step().await.unwrap();
            let (s, run) = self.call("GET", &path, None).await;
            assert_eq!(s, 200, "{run}");
            if run["attempts"] != attempt {
                continue;
            }
            assert_eq!(run["status"], status, "{run}");
            if status == "failed" {
                assert_eq!(run["error_code"], "metadata_unavailable", "{run}");
            } else {
                assert!(run["error_code"].is_null(), "{run}");
            }
            assert_eq!(run["collections_checked"], checked, "{run}");
            assert_eq!(run["collections_failed"], failed, "{run}");
            assert_eq!(
                self.scalar("SELECT cursor FROM collection_refresh_commands")
                    .await,
                10 * (checked + failed),
                "{run}"
            );
            return Ok(run);
        }
        panic!("refresh {id} did not reach attempt {attempt}");
    }

    async fn assert_retry_delay(&self, before: i64, seconds: i64) {
        let next = self
            .scalar("SELECT next_attempt_at FROM collection_refresh_commands")
            .await;
        assert!(
            (before + seconds..=chrono::Utc::now().timestamp() + seconds).contains(&next),
            "wrong delay for queued refresh: {next}"
        );
    }
}

#[tokio::test]
async fn zero_success_refresh_remembers_outages_across_slice_boundaries_and_reopen()
-> Result<(), Error> {
    // Outage prefix + 404 tail used to succeed because only the final slice was consulted.
    // Reverse the sequence and also put the only outage after a full slice of 404s.
    for outages in [1..=50, 2..=51, 51..=51] {
        let (h, id) = queued_refresh(51).await?;
        {
            let mut p = h.peer.lock().unwrap();
            for n in outages.clone() {
                p["collection"][(1000 + n).to_string()] = json!("unavailable");
            }
        }
        h.refresh_slice(&id, 1, "queued", 0, 50).await?;
        let h = h.reopen_refresh().await?;
        h.refresh_slice(&id, 2, "failed", 0, 51).await?;
        assert_eq!(
            h.scalar("SELECT unavailable FROM collection_refresh_commands")
                .await,
            outages.count() as i64
        );
    }
    Ok(())
}

#[tokio::test]
async fn busy_lane_preserves_the_outage_and_retries_the_throttled_collection() -> Result<(), Error>
{
    let (h, id) = queued_refresh(2).await?;
    {
        let mut p = h.peer.lock().unwrap();
        p["collection"]["1001"] = json!("unavailable");
        p["collection"]["1002"] = json!({"rate_limit":86400});
    }
    let before = chrono::Utc::now().timestamp();
    h.refresh_slice(&id, 1, "queued", 0, 1).await?;
    h.assert_retry_delay(before, 3600).await;
    let h = h.reopen_refresh().await?;
    h.peer.lock().unwrap()["collection"]["1002"] = Value::Null;
    {
        // Poll a real request once to acquire the shared movie lane; hold it without driving
        // its response until the worker has offered the same collection again.
        let mut held = std::pin::pin!(h.client.movie(204));
        tokio::select! {
            biased;
            _ = &mut held => panic!("movie request did not wait for the peer"),
            _ = std::future::ready(()) => {}
        }
        assert!(matches!(
            h.client.movie(205).await,
            Err(hrrdarr::metadata::MetadataError::Busy)
        ));
        let before = chrono::Utc::now().timestamp();
        h.refresh_slice(&id, 2, "queued", 0, 1).await?;
        h.assert_retry_delay(before, 30).await;
    }
    h.refresh_slice(&id, 3, "failed", 0, 2).await?;
    assert_eq!(
        h.scalar("SELECT unavailable FROM collection_refresh_commands")
            .await,
        1
    );
    Ok(())
}

#[tokio::test]
async fn partial_refresh_does_not_replay_additions_or_searches_and_exhausted_429_fails()
-> Result<(), Error> {
    for exhausted in [false, true] {
        let (h, id) = queued_refresh(4).await?;
        h.db.connect()
            .await?
            .execute_batch(
                "INSERT INTO root_folders(media_type,path) VALUES('movies','/library/movies');
             INSERT INTO quality_profiles VALUES(2,'movies','HD');",
            )
            .await?;
        h.policy("/api/v1/movies/collections/10", true).await;
        {
            let mut p = h.peer.lock().unwrap();
            p["collection"]["1001"] = json!({"tmdbId":1001,"name":"Saga","parts":[
                {"tmdbId":204,"title":"Delta Film","digitalRelease":"2018-01-01T00:00:00Z","year":2010}]});
            p["collection"]["1002"] = json!("unavailable");
            p["collection"]["1003"] = json!({"rate_limit":60});
            p["collection"]["1004"] = json!("unavailable");
        }
        let first = h.refresh_slice(&id, 1, "queued", 1, 1).await?;
        assert_eq!(first["movies_added"], 1);
        assert_eq!(first["searches_requested"], 1);
        assert_eq!(first["searches_pending"], 1);
        let h = h.reopen_refresh().await?;
        // A second fetch of the settled prefix would add a different member and intent.
        h.peer.lock().unwrap()["collection"]["1001"]["parts"] = json!([{"tmdbId":205,"title":"Epsilon Film","digitalRelease":"2018-01-01T00:00:00Z","year":2012}]);
        let settled = if exhausted {
            // Simulate a seven-hour-old run. A remaining throttle wins even over prior success.
            h.db.connect().await?.execute(
                "UPDATE collection_refresh_commands SET started_at=unixepoch()-7*3600 WHERE id=?",
                [id.as_str()],
            ).await?;
            h.refresh_slice(&id, 2, "failed", 1, 1).await?
        } else {
            h.peer.lock().unwrap()["collection"]["1003"] = Value::Null;
            h.refresh_slice(&id, 2, "succeeded", 1, 3).await?
        };
        assert_eq!(
            h.scalar("SELECT unavailable FROM collection_refresh_commands")
                .await,
            if exhausted { 1 } else { 2 }
        );
        assert_eq!(settled["movies_added"], 1);
        assert_eq!(settled["searches_requested"], 1);
        assert_eq!(settled["searches_pending"], 1);
        assert_eq!(h.scalar("SELECT count(*) FROM movies").await, 1);
        assert_eq!(
            h.scalar("SELECT count(*) FROM collection_search_requests")
                .await,
            1
        );
        let movie = h.movie_id(204).await;
        assert_eq!(
            h.scalar(&format!(
                "SELECT count(*) FROM collection_search_requests WHERE movie_id={movie}
             AND collection_id=10 AND refresh_command_id='{id}' AND status='pending'"
            ))
            .await,
            1
        );
    }
    Ok(())
}

#[tokio::test]
async fn collection_tag_readback_matches_the_accepted_capacity_and_exposes_revision()
-> Result<(), Error> {
    let h = harness().await?;
    let c = h.db.connect().await?;
    let tx = c.transaction().await?;
    tx.execute(
        "INSERT INTO movie_collections(id,title) VALUES(1,'Tags')",
        (),
    )
    .await?;
    for id in 1..=201 {
        tx.execute(
            "INSERT INTO tags(id,media_type,label) VALUES(?,'movies',?)",
            libsql::params![id, format!("tag-{id}")],
        )
        .await?;
    }
    tx.commit().await?;
    let path = "/api/v1/movies/collections/1";
    let (_, before) = h.call("GET", path, None).await;
    assert!(before["settings_revision"].is_null());
    let ids: Vec<i64> = (1..=200).collect();
    let (status, saved) = h.call("PUT", path, Some(json!({"tag_ids":ids}))).await;
    assert_eq!(status, 200, "{saved}");
    assert_eq!(saved["tag_ids"], json!(ids));
    assert_eq!(
        saved["settings_revision"].as_i64(),
        Some(
            h.scalar(
                "SELECT settings_revision FROM movie_collection_settings WHERE collection_id=1"
            )
            .await
        )
    );
    let (_, readback) = h.call("GET", path, None).await;
    assert_eq!(readback, saved);
    let too_many: Vec<i64> = (1..=201).collect();
    assert_eq!(
        h.call("PUT", path, Some(json!({"tag_ids":too_many})))
            .await
            .0,
        400
    );
    assert_eq!(h.call("GET", path, None).await.1, saved);
    h.finish().await;
    Ok(())
}

#[tokio::test]
async fn collection_discovery_preserves_removed_and_local_edit_intents() -> Result<(), Error> {
    let mut h = harness().await?;
    h.worker.take().unwrap().shutdown().await;
    let c = h.db.connect().await?;
    c.execute_batch("INSERT INTO movie_collection_intents(tmdb_id,local_edit,removed,removal_reason) VALUES(900,1,1,'user'),(901,1,1,'metadata_missing');").await?;
    {
        let mut p = h.peer.lock().unwrap();
        p["movie"]["101"] = film(
            101,
            "Removed",
            2001,
            json!({"tmdbId":900,"name":"Removed Collection"}),
        );
        p["movie"]["102"] = film(
            102,
            "Restored",
            2002,
            json!({"tmdbId":901,"name":"Restored Collection"}),
        );
    }
    for id in [101, 102] {
        let (status, body) = h
            .call(
                "POST",
                "/api/v1/movies/lookup",
                Some(json!({"tmdb_id":id,"path":format!("/library/movies/{id}")})),
            )
            .await;
        assert_eq!(status, 201, "{body}");
    }
    assert_eq!(
        h.scalar("SELECT count(*) FROM movie_collections WHERE tmdb_id=900")
            .await,
        0
    );
    assert_eq!(h.scalar("SELECT count(*) FROM movie_collection_intents WHERE tmdb_id=900 AND removed=1 AND local_edit=1 AND removal_reason='user' AND revision=1").await, 1);
    assert_eq!(h.scalar("SELECT count(*) FROM movie_collection_members m JOIN movie_collections c ON c.id=m.collection_id WHERE c.tmdb_id=901").await, 1);
    // Restoration clears lifecycle removal, but the independent snapshot fence must survive.
    assert_eq!(h.scalar("SELECT count(*) FROM movie_collection_intents WHERE tmdb_id=901 AND removed=0 AND local_edit=1 AND removal_reason IS NULL AND revision=2").await, 1);
    // A rediscovered removed collection must also detach an outdated association.
    h.peer.lock().unwrap()["movie"]["102"] = film(
        102,
        "Restored",
        2002,
        json!({"tmdbId":900,"name":"Removed Collection"}),
    );
    let movie_id = h.scalar("SELECT m.id FROM movies m JOIN movie_metadata d ON d.id=m.metadata_id WHERE d.tmdb_id=102").await;
    let target = library::refresh::capture(&c, library::refresh::Target::Movies { movie_id })
        .await
        .unwrap();
    let detail = h.client.movie(102).await.unwrap();
    let tx = c.transaction().await?;
    library::refresh::apply(&tx, &target, library::refresh::Details::Movie(detail))
        .await
        .unwrap();
    tx.commit().await?;
    assert_eq!(
        h.scalar("SELECT count(*) FROM movie_collection_members")
            .await,
        0
    );
    assert_eq!(
        h.scalar("SELECT count(*) FROM movie_collections WHERE tmdb_id=900")
            .await,
        0
    );
    h.finish().await;
    Ok(())
}

// --- Collection search-on-add (issue #55): durable intents, admission and execution. ---

const KEY_HEX: &str = "000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f";
const CAPS: &str = r#"<caps><limits max="100" default="100"/><searching><search available="yes" supportedParams="q"/><tv-search available="yes" supportedParams="q,tvdbid,season,ep"/><movie-search available="yes" supportedParams="q,tmdbid"/></searching><categories><category id="5000"><subcat id="5030"/></category><category id="2000"><subcat id="2030"/></category></categories></caps>"#;

/// Owned Torznab peer: records every movie search and answers with a release for the film the
/// request names (by TMDB id or title), so decisions evaluate the requested target.
#[derive(Clone, Default)]
struct Indexer {
    searches: Arc<Mutex<Vec<String>>>,
}
async fn indexer(
    State(state): State<Indexer>,
    axum::extract::Query(q): axum::extract::Query<std::collections::HashMap<String, String>>,
) -> String {
    if q.get("t").is_some_and(|t| t == "caps") {
        return CAPS.to_owned();
    }
    let tmdb = q.get("tmdbid").cloned().unwrap_or_default();
    let text = q.get("q").cloned().unwrap_or_default();
    state
        .searches
        .lock()
        .unwrap()
        .push(format!("{tmdb}|{text}"));
    let title = if tmdb == "202" || text.contains("Beta") {
        "Beta.Film.2003.1080p.WEB-DL"
    } else if tmdb == "204" || text.contains("Delta") {
        "Delta.Film.2010.1080p.WEB-DL"
    } else {
        "Unrelated.Film.1999.1080p.WEB-DL"
    };
    let published = chrono::Utc::now().to_rfc2822();
    format!(
        r#"<rss xmlns:torznab="http://torznab.com/schemas/2015/feed"><channel><item><title>{title}</title><guid>fixture-{title}</guid><pubDate>{published}</pubDate><link>https://fixture.invalid/file.torrent</link><torznab:attr name="category" value="2030"/><torznab:attr name="size" value="1073741824"/><torznab:attr name="seeders" value="10"/></item></channel></rss>"#
    )
}
impl Indexer {
    fn searched(&self, tmdb: &str) -> usize {
        self.searches
            .lock()
            .unwrap()
            .iter()
            .filter(|s| s.starts_with(&format!("{tmdb}|")))
            .count()
    }
}
impl H {
    async fn create_indexer(&self) -> Indexer {
        let remote = Indexer::default();
        let (endpoint, task) =
            server(Router::new().fallback(indexer).with_state(remote.clone())).await;
        // Dropping the handle detaches the peer; it lives until the test's runtime ends.
        drop(task);
        let (status, body) = self
            .call(
                "POST",
                "/api/v1/providers",
                Some(json!({"name":"search","enabled":true,"priority":1,"settings":{"implementation":"torznab","endpoint":endpoint,
                    "tv":{"categories":[5030],"anime_categories":[],"enable_rss":false},
                    "movies":{"categories":[2030],"enable_rss":false}}})),
            )
            .await;
        assert_eq!(status, 201, "{body}");
        remote
    }
    /// Library member 201 adopts collection 700; a refresh learns catalog-only member 202.
    async fn trilogy(&self) -> (i64, String) {
        {
            let mut p = self.peer.lock().unwrap();
            p["movie"]["201"] = film(
                201,
                "Alpha Film",
                2001,
                json!({"tmdbId":700,"name":"Trilogy"}),
            );
            // Members the collection adds only become known through its graph; their full facts
            // come from the metadata refresh search-on-add runs before searching. Beta is
            // unreleased on the newer independent lookup, despite prior graph evidence.
            // This keeps the separate background-search availability check covered.
            p["movie"]["202"] = json!({"tmdbId":202,"title":"Beta Film","year":2003,"runtime":100,
                "digitalRelease":"2998-01-01T00:00:00Z","physicalRelease":"2998-01-01T00:00:00Z",
                "collection":{"tmdbId":700,"name":"Trilogy"}});
            p["movie"]["204"] = json!({"tmdbId":204,"title":"Delta Film","year":2010,"runtime":100,
                "inCinemas":"2010-03-01T00:00:00Z","digitalRelease":"2010-06-01T00:00:00Z",
                "collection":{"tmdbId":700,"name":"Trilogy"}});
            p["collection"]["700"] = json!({"tmdbId":700,"name":"Trilogy","parts":[
                {"tmdbId":201,"title":"Alpha Film","year":2001},
                {"tmdbId":202,"title":"Beta Film","digitalRelease":"2018-01-01T00:00:00Z","year":2003}]});
        }
        let c = self.db.connect().await.unwrap();
        c.execute_batch("INSERT INTO root_folders(media_type,path) VALUES('movies','/library/movies'); INSERT INTO quality_profiles VALUES(2,'movies','HD');")
            .await
            .unwrap();
        let (s, added) = self
            .call(
                "POST",
                "/api/v1/movies/lookup",
                Some(json!({"tmdb_id":201,"path":"/library/movies/Alpha Film (2001)"})),
            )
            .await;
        assert_eq!(s, 201, "{added}");
        let id = self
            .scalar("SELECT id FROM movie_collections WHERE tmdb_id=700")
            .await;
        let settled = self.refresh_collections().await;
        assert_eq!(settled["movies_added"], 0, "{settled}");
        assert_eq!(
            self.scalar("SELECT count(*) FROM movie_collection_members")
                .await,
            2
        );
        (id, format!("/api/v1/movies/collections/{id}"))
    }
    async fn enqueue_refresh(&self) -> String {
        let (s, cmd) = self
            .call(
                "POST",
                "/api/v1/movies/collections/refresh-commands",
                Some(json!({})),
            )
            .await;
        assert_eq!(s, 202, "{cmd}");
        cmd["id"].as_str().unwrap().to_owned()
    }
    async fn refresh_collections(&self) -> Value {
        let id = self.enqueue_refresh().await;
        for _ in 0..200 {
            let (_, v) = self
                .call(
                    "GET",
                    &format!("/api/v1/movies/collections/refresh-commands/{id}"),
                    None,
                )
                .await;
            if v["status"] == "succeeded" || v["status"] == "failed" {
                return v;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        panic!("refresh {id} did not settle");
    }
    async fn policy(&self, path: &str, search_on_add: bool) -> Value {
        let profile = 2;
        let root = self.scalar("SELECT id FROM root_folders").await;
        let (s, body) = self
            .call(
                "PUT",
                path,
                Some(json!({"quality_profile_id":profile,"root_folder_id":root,
                    "minimum_availability":"released","search_on_add":search_on_add,"monitored":true})),
            )
            .await;
        assert_eq!(s, 200, "{body}");
        body
    }
    async fn movie_id(&self, tmdb: i64) -> i64 {
        self.scalar(&format!("SELECT m.id FROM movies m JOIN movie_metadata d ON d.id=m.metadata_id WHERE d.tmdb_id={tmdb}"))
            .await
    }
}
fn member(collection: &Value, tmdb: i64) -> Value {
    collection["movies"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["tmdb_id"] == tmdb)
        .unwrap_or_else(|| panic!("member {tmdb} missing: {collection}"))
        .clone()
}

#[tokio::test]
async fn monitoring_and_refresh_additions_admit_and_execute_background_searches()
-> Result<(), Error> {
    let h = harness_with(Some(KEY_HEX)).await?;
    let remote = h.create_indexer().await;
    let (id, path) = h.trilogy().await;
    // Unreleased everywhere: the background availability rule must reject what a user search
    // would be allowed to consider.
    h.db.connect().await?.execute_batch("UPDATE movie_metadata SET runtime=100,digital_release='2999-01-01T00:00:00Z',physical_release='2999-01-01T00:00:00Z',in_cinemas='2999-01-01T00:00:00Z' WHERE tmdb_id=202; UPDATE quality_definitions SET min_size=0; INSERT OR REPLACE INTO release_delay_policies VALUES('movies',0,0,0);").await?;

    // Immediate path: monitoring adds the known missing member and commits its intent with it.
    let monitored = h.policy(&path, true).await;
    let beta = h.movie_id(202).await;
    assert_eq!(member(&monitored, 202)["movie_id"], beta);
    assert_eq!(
        member(&monitored, 202)["search_request"]["status"],
        "pending"
    );
    assert!(member(&monitored, 201)["search_request"].is_null());
    assert_eq!(monitored["searches_pending"], 1);
    assert_eq!(h.scalar(&format!("SELECT count(*) FROM collection_search_requests WHERE movie_id={beta} AND collection_id={id} AND refresh_command_id IS NULL")).await, 1);
    // Admission: one automatic command per eligible indexer, with background authority.
    assert_eq!(
        h.wait(
            "SELECT count(*) FROM collection_search_requests WHERE status='admitted'",
            1
        )
        .await,
        1
    );
    assert_eq!(h.scalar(&format!("SELECT count(*) FROM search_commands s JOIN collection_search_commands k ON k.command_id=s.id WHERE s.mode='automatic' AND s.media_type='movies' AND s.requested_movie_id={beta} AND k.movie_id={beta}")).await, 1);
    // Execution: the worker runs the search against the indexer and evaluates the result with
    // the RSS/background policy (minimum availability applies; no user-search exception).
    assert_eq!(
        h.wait(&format!("SELECT count(*) FROM search_commands WHERE requested_movie_id={beta} AND fetch_complete=1 AND status IN ('succeeded','failed')"), 1)
            .await,
        1
    );
    assert_eq!(remote.searched("202"), 1);
    // The search waited for a successful metadata refresh made for this intent: the peer's 2998
    // date replaced the 2999 written above before the decision ran.
    assert_eq!(h.scalar(&format!("SELECT count(*) FROM collection_search_requests r JOIN metadata_refresh_commands m ON m.id=r.metadata_command_id WHERE r.movie_id={beta} AND m.status='succeeded' AND m.completed_at<=(SELECT min(created_at) FROM search_commands WHERE requested_movie_id={beta})")).await, 1);
    assert_eq!(h.scalar("SELECT count(*) FROM movie_metadata WHERE tmdb_id=202 AND digital_release LIKE '2998-%'").await, 1);
    assert_eq!(h.scalar(&format!("SELECT count(*) FROM search_results s JOIN search_commands c ON c.id=s.command_id WHERE c.requested_movie_id={beta} AND s.decision_json LIKE '%movie_unavailable%'")).await, 1);
    assert_eq!(
        h.scalar("SELECT count(*) FROM rss_candidates WHERE media_type='movies'")
            .await,
        0,
        "an unavailable movie is not grabbed by a background search"
    );
    let (_, detail) = h.call("GET", &path, None).await;
    assert_eq!(detail["searches_pending"], 0, "{detail}");
    assert_eq!(member(&detail, 202)["search_request"]["status"], "admitted");
    assert_eq!(member(&detail, 202)["search_request"]["active_searches"], 0);
    // Background authority outlives the intent's lifecycle and cannot be removed directly.
    assert!(
        h.db.connect()
            .await?
            .execute("DELETE FROM collection_search_commands", ())
            .await
            .is_err()
    );

    // Refresh path: a new graph member is added and its intent is attributed to the run.
    h.peer.lock().unwrap()["collection"]["700"]["parts"] = json!([
        {"tmdbId":201,"title":"Alpha Film","year":2001},
        {"tmdbId":202,"title":"Beta Film","digitalRelease":"2018-01-01T00:00:00Z","year":2003},
        {"tmdbId":204,"title":"Delta Film","digitalRelease":"2018-01-01T00:00:00Z","year":2010}]);
    let run = h.refresh_collections().await;
    assert_eq!(run["status"], "succeeded", "{run}");
    assert_eq!(
        (
            run["movies_added"].as_i64(),
            run["searches_requested"].as_i64()
        ),
        (Some(1), Some(1))
    );
    let delta = h.movie_id(204).await;
    let run_id = run["id"].as_str().unwrap();
    assert_eq!(h.scalar(&format!("SELECT count(*) FROM collection_search_requests WHERE movie_id={delta} AND collection_id={id} AND refresh_command_id='{run_id}'")).await, 1);
    assert_eq!(
        h.wait(&format!("SELECT count(*) FROM search_commands s JOIN collection_search_commands k ON k.command_id=s.id WHERE s.requested_movie_id={delta} AND s.fetch_complete=1 AND s.status IN ('succeeded','failed')"), 1)
            .await,
        1
    );
    assert_eq!(remote.searched("204"), 1);
    // Regression (review of #93): the graph only gave Delta's title and year. Its release facts
    // were refreshed before the search, so the background availability and size rules accepted
    // an already-released movie instead of rejecting unknown facts.
    assert_eq!(h.scalar("SELECT count(*) FROM movie_metadata WHERE tmdb_id=204 AND digital_release LIKE '2010-%' AND runtime=100").await, 1);
    assert!(h.scalar(&format!("SELECT count(*) FROM search_results s JOIN search_commands c ON c.id=s.command_id WHERE c.requested_movie_id={delta}")).await > 0);
    assert_eq!(h.scalar(&format!("SELECT count(*) FROM search_results s JOIN search_commands c ON c.id=s.command_id WHERE c.requested_movie_id={delta} AND (s.decision_json LIKE '%movie_unavailable%' OR s.decision_json LIKE '%size_or_runtime_unknown%')")).await, 0);
    // The run's pending count is derived from durable work and settles once the search ran.
    let mut pending = Value::Null;
    for _ in 0..100 {
        let (_, v) = h
            .call(
                "GET",
                &format!("/api/v1/movies/collections/refresh-commands/{run_id}"),
                None,
            )
            .await;
        pending = v["searches_pending"].clone();
        if pending == 0 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert_eq!(pending, 0);

    // Replays: refreshing the same graph or re-enabling monitoring creates no intent or search;
    // the existing library member 201 and an excluded new member are never searched.
    h.db.connect()
        .await?
        .execute(
            "INSERT INTO movie_import_exclusions(tmdb_id,title) VALUES(205,'Epsilon Film')",
            (),
        )
        .await?;
    h.peer.lock().unwrap()["collection"]["700"]["parts"]
        .as_array_mut()
        .unwrap()
        .push(json!({"tmdbId":205,"title":"Epsilon Film","digitalRelease":"2018-01-01T00:00:00Z","year":2012}));
    let replay = h.refresh_collections().await;
    assert_eq!(
        (
            replay["status"].as_str(),
            replay["movies_added"].as_i64(),
            replay["searches_requested"].as_i64(),
            replay["searches_pending"].as_i64()
        ),
        (Some("succeeded"), Some(0), Some(0), Some(0))
    );
    h.policy(&path, true).await;
    tokio::time::sleep(std::time::Duration::from_millis(2500)).await;
    assert_eq!(
        h.scalar("SELECT count(*) FROM collection_search_requests")
            .await,
        2
    );
    assert_eq!(h.scalar("SELECT count(*) FROM search_commands").await, 2);
    assert_eq!(h.scalar("SELECT count(*) FROM movie_metadata d JOIN movies m ON m.metadata_id=d.id WHERE d.tmdb_id=205").await, 0);
    assert_eq!(remote.searched("201"), 0);
    h.finish().await;
    Ok(())
}

#[tokio::test]
async fn single_member_search_does_not_monitor_collection() -> Result<(), Error> {
    let h = harness_with(Some(KEY_HEX)).await?;
    let (id, path) = h.trilogy().await;
    for (collection, expected) in [(id + 1, 409), (id, 201)] {
        let (s,body)=h.call("POST","/api/v1/movies/lookup",Some(json!({"tmdb_id":202,"path":"/library/movies/Beta Film (2003)","member_of":collection,"search_on_add":true,"settings":{"monitored":true,"quality_profile_id":2}}))).await;
        assert_eq!(s, expected, "{body}");
    }
    let (_, detail) = h.call("GET", &path, None).await;
    assert_eq!(detail["monitored"], false);
    assert_eq!(member(&detail, 202)["search_request"]["status"], "pending");
    Ok(())
}

#[tokio::test]
async fn disabled_search_on_add_commits_no_intent_on_either_path() -> Result<(), Error> {
    let h = harness_with(Some(KEY_HEX)).await?;
    let remote = h.create_indexer().await;
    let (id, path) = h.trilogy().await;
    let monitored = h.policy(&path, false).await;
    assert!(member(&monitored, 202)["movie_id"].is_i64());
    assert!(member(&monitored, 202)["search_request"].is_null());
    h.peer.lock().unwrap()["collection"]["700"]["parts"] = json!([
        {"tmdbId":201,"title":"Alpha Film","year":2001},
        {"tmdbId":202,"title":"Beta Film","digitalRelease":"2018-01-01T00:00:00Z","year":2003},
        {"tmdbId":204,"title":"Delta Film","digitalRelease":"2018-01-01T00:00:00Z","year":2010}]);
    let run = h.refresh_collections().await;
    assert_eq!(
        (
            run["movies_added"].as_i64(),
            run["searches_requested"].as_i64(),
            run["searches_pending"].as_i64()
        ),
        (Some(1), Some(0), Some(0))
    );
    // Monitoring and later graph additions both load facts without any search intent.
    assert_eq!(h.wait("SELECT count(*) FROM movie_metadata d JOIN movies m ON m.metadata_id=d.id WHERE d.runtime=100 AND ((d.tmdb_id=202 AND d.digital_release LIKE '2998-%') OR (d.tmdb_id=204 AND d.digital_release LIKE '2010-%'))",2).await,2);
    assert_eq!(
        h.scalar("SELECT count(*) FROM collection_movie_refreshes")
            .await,
        0
    );
    assert_eq!(h.scalar("SELECT count(*) FROM metadata_refresh_commands WHERE external_id IN (202,204) AND status='succeeded'").await,2);
    assert_eq!(
        h.scalar("SELECT count(*) FROM collection_search_requests")
            .await,
        0
    );
    assert_eq!(h.scalar("SELECT count(*) FROM search_commands").await, 0);
    assert!(remote.searches.lock().unwrap().is_empty());
    // Storage refuses an intent the collection policy did not request.
    let beta = h.movie_id(202).await;
    assert!(
        h.db.connect()
            .await?
            .execute(
                "INSERT INTO collection_search_requests(movie_id,collection_id,next_attempt_at,created_at) VALUES(?,?,0,0)",
                libsql::params![beta, id],
            )
            .await
            .is_err()
    );
    h.finish().await;
    Ok(())
}

#[tokio::test]
async fn intents_survive_restart_unavailability_pressure_and_interrupted_admission()
-> Result<(), Error> {
    let mut h = harness_with(Some(KEY_HEX)).await?;
    let (_, path) = h.trilogy().await;
    // The process stops right after the addition commits: nothing has been dispatched yet.
    h.worker.take().unwrap().shutdown().await;
    let monitored = h.policy(&path, true).await;
    assert_eq!(
        member(&monitored, 202)["search_request"]["status"],
        "pending"
    );
    let beta = h.movie_id(202).await;
    let detail = h
        .call("GET", &format!("/api/v1/movies/{beta}"), None)
        .await
        .1;
    assert_eq!(detail["collection_metadata_pending"], true);
    let alpha = h.movie_id(201).await;
    let ours = format!("SELECT count(*) FROM search_commands WHERE requested_movie_id={beta}");
    let reset =
        format!("UPDATE collection_search_requests SET next_attempt_at=0 WHERE movie_id={beta}");
    let c = h.db.connect().await?;

    // Restart without any automatic-search indexer: the intent stays pending and says why.
    let driver =
        commands::start_driven_with_metadata(h.db.clone(), h.refresh.clone(), h.client.clone())
            .await
            .unwrap();
    driver.step().await.unwrap();
    let (_, detail) = h.call("GET", &path, None).await;
    let request = member(&detail, 202)["search_request"].clone();
    assert_eq!(
        (request["status"].as_str(), request["error_code"].as_str()),
        (Some("pending"), Some("no_search_indexer")),
        "{request}"
    );
    assert!(request["next_attempt_at"].as_i64().unwrap() > 0);
    assert_eq!(detail["searches_pending"], 1);
    assert_eq!(h.scalar(&ours).await, 0);

    // First refresh no longer waits for an indexer. Its result is reused when admission resumes.
    assert_eq!(h.scalar(&format!("SELECT count(*) FROM collection_search_requests r JOIN metadata_refresh_commands m ON m.id=r.metadata_command_id WHERE r.movie_id={beta} AND r.status='pending' AND r.error_code='no_search_indexer'")).await, 1);
    for _ in 0..4 {
        if h.scalar(&format!("SELECT count(*) FROM metadata_refresh_commands WHERE movie_id={beta} AND status='succeeded'")).await == 1 {
            break;
        }
        driver.step().await.unwrap();
    }
    assert_eq!(h.scalar(&format!("SELECT count(*) FROM metadata_refresh_commands WHERE movie_id={beta} AND status='succeeded'")).await, 1);

    // Queue pressure: collection searches may use only three quarters of the shared 1024-command
    // pool. With 768 active commands the whole intent is deferred and nothing is admitted, although
    // the pool itself still has 256 free slots for scheduled download refreshes, RSS syncs and user
    // actions. (A plain pool check would admit here: 768 + 1 <= 1024.) The fillers are due in 2100,
    // so the worker never claims them and the active count stays exact.
    let remote = h.create_indexer().await;
    c.execute_batch(&format!("WITH RECURSIVE n(x) AS (VALUES(1) UNION ALL SELECT x+1 FROM n WHERE x<768) INSERT INTO search_commands(id,mode,decision_context,media_type,requested_movie_id,captured_target_json,indexer_id,indexer_revision,priority,status,attempts,next_attempt_at,created_at,fetched,fetch_complete,selection_kind) SELECT printf('%08x-0000-4000-8000-%012x',x,x),'automatic','user_search','movies',m.id,json_object('media_type','movies','movie_id',m.id,'metadata_id',m.metadata_id),(SELECT id FROM providers WHERE name='search'),1,0,'queued',0,4102444800,0,0,0,'default' FROM n CROSS JOIN movies m WHERE m.id={alpha}; {reset};")).await?;
    driver.step().await.unwrap();
    assert_eq!(h.scalar(&ours).await, 0);
    assert_eq!(h.scalar(&format!("SELECT count(*) FROM collection_search_requests WHERE movie_id={beta} AND status='pending' AND error_code='command_history_full'")).await, 1);
    assert_eq!(
        h.scalar(
            "SELECT count(*) FROM search_commands WHERE status IN ('queued','running','retry_wait')"
        )
        .await,
        768,
        "the reserved quarter of the pool stays free"
    );
    c.execute_batch(&format!("UPDATE search_commands SET status='cancelled',completed_at=unixepoch(),error_code=NULL WHERE status IN ('queued','retry_wait'); {reset};")).await?;

    // An admission interrupted before its commit leaves no partial commands or markers behind.
    c.execute_batch(&format!("CREATE TRIGGER interrupt_admission BEFORE UPDATE ON collection_search_requests WHEN NEW.status='admitted' BEGIN SELECT RAISE(ABORT,'simulated interruption'); END; {reset};")).await?;
    driver.step().await.unwrap();
    assert_eq!(h.scalar(&ours).await, 0);
    assert_eq!(
        h.scalar("SELECT count(*) FROM collection_search_commands")
            .await,
        0
    );
    assert_eq!(h.scalar(&format!("SELECT count(*) FROM collection_search_requests WHERE movie_id={beta} AND status='pending' AND error_code IS NOT NULL")).await, 1);
    c.execute_batch(&format!("DROP TRIGGER interrupt_admission; {reset};"))
        .await?;

    // After another restart the recovered intent is admitted exactly once and executed.
    drop(driver);
    let driver =
        commands::start_driven_with_metadata(h.db.clone(), h.refresh.clone(), h.client.clone())
            .await
            .unwrap();
    for _ in 0..8 {
        driver.step().await.unwrap();
        if h.scalar(&format!("{ours} AND fetch_complete=1")).await == 1 {
            break;
        }
    }
    assert_eq!(h.scalar(&ours).await, 1);
    assert_eq!(h.scalar(&format!("{ours} AND fetch_complete=1")).await, 1);
    assert_eq!(remote.searched("202"), 1);
    assert_eq!(h.scalar(&format!("SELECT count(*) FROM collection_search_requests WHERE movie_id={beta} AND status='admitted' AND error_code IS NULL")).await, 1);

    // Restarts and loss of command history never re-admit a settled intent.
    drop(driver);
    let driver =
        commands::start_driven_with_metadata(h.db.clone(), h.refresh.clone(), h.client.clone())
            .await
            .unwrap();
    for _ in 0..3 {
        driver.step().await.unwrap();
    }
    assert_eq!(h.scalar(&ours).await, 1);
    c.execute_batch(&format!("DELETE FROM search_results WHERE command_id IN (SELECT id FROM search_commands WHERE requested_movie_id={beta}); DELETE FROM search_commands WHERE requested_movie_id={beta};")).await?;
    assert_eq!(
        h.scalar("SELECT count(*) FROM collection_search_commands")
            .await,
        0
    );
    for _ in 0..3 {
        driver.step().await.unwrap();
    }
    assert_eq!(h.scalar(&ours).await, 0);
    assert_eq!(remote.searched("202"), 1);
    drop(driver);
    Ok(())
}

/// Drives the worker until the intent for `movie` settles; returns the (failures, seconds to next
/// refresh) pairs seen each time a failed refresh was counted. Intent waits are skipped by resetting
/// `next_attempt_at`; a metadata command's own retry delays are real (storage refuses rewinding
/// them), so the first refresh fails through its real retries. With `cancel_after_first`, later
/// refreshes are cancelled through the public API, which counts as a failure.
async fn drive_metadata_failures(
    h: &H,
    driver: &commands::Driver,
    movie: i64,
    cancel_after_first: bool,
) -> Vec<(i64, i64)> {
    let mut seen = Vec::new();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(90);
    while std::time::Instant::now() < deadline {
        driver.step().await.unwrap();
        // A fresh connection per round: under WAL a retained snapshot could not write after the
        // worker's commits.
        let c = h.db.connect().await.unwrap();
        let row = c
            .query(&format!("SELECT r.status,r.metadata_attempts,r.next_attempt_at-unixepoch(),r.error_code,m.id,m.status FROM collection_search_requests r LEFT JOIN metadata_refresh_commands m ON m.id=r.metadata_command_id WHERE r.movie_id={movie}"), ())
            .await
            .unwrap()
            .next()
            .await
            .unwrap()
            .unwrap();
        let (status, failures, wait, code, command, command_status): (
            String,
            i64,
            i64,
            Option<String>,
            Option<String>,
            Option<String>,
        ) = (
            row.get(0).unwrap(),
            row.get(1).unwrap(),
            row.get(2).unwrap(),
            row.get(3).unwrap(),
            row.get(4).unwrap(),
            row.get(5).unwrap(),
        );
        drop(row);
        drop(c);
        if status != "pending" {
            break;
        }
        if code.as_deref() == Some("metadata_refresh_failed")
            && seen.last().is_none_or(|(n, _)| *n != failures)
        {
            seen.push((failures, wait));
        }
        match (command, command_status.as_deref()) {
            (Some(id), Some("queued" | "retry_wait")) if cancel_after_first && failures >= 1 => {
                let (s, body) = h
                    .call(
                        "POST",
                        &format!("/api/v1/metadata-refresh/commands/{id}/cancel"),
                        None,
                    )
                    .await;
                assert!(s == 200 || s == 202, "{s} {body}");
            }
            (Some(_), Some("retry_wait")) => {
                tokio::time::sleep(std::time::Duration::from_millis(500)).await;
            }
            _ => {}
        }
        h.db.connect()
            .await
            .unwrap()
            .execute(&format!("UPDATE collection_search_requests SET next_attempt_at=0 WHERE movie_id={movie} AND status='pending'"), ())
            .await
            .unwrap();
    }
    seen
}

#[tokio::test]
async fn metadata_gone_upstream_settles_the_intent_without_retrying() -> Result<(), Error> {
    let mut h = harness_with(Some(KEY_HEX)).await?;
    let remote = h.create_indexer().await;
    let (_, path) = h.trilogy().await;
    h.worker.take().unwrap().shutdown().await;
    // The metadata service no longer knows Beta: the refresh fails with metadata_not_found.
    h.peer.lock().unwrap()["movie"]["202"] = Value::Null;
    h.policy(&path, true).await;
    let beta = h.movie_id(202).await;
    let driver =
        commands::start_driven_with_metadata(h.db.clone(), h.refresh.clone(), h.client.clone())
            .await
            .unwrap();
    let counted = drive_metadata_failures(&h, &driver, beta, false).await;
    assert!(
        counted.is_empty(),
        "a permanent failure is not retried: {counted:?}"
    );
    assert_eq!(h.scalar(&format!("SELECT count(*) FROM collection_search_requests WHERE movie_id={beta} AND status='skipped' AND skip_reason='metadata_unavailable' AND metadata_attempts=1 AND error_code IS NULL")).await, 1);
    assert_eq!(h.scalar(&format!("SELECT count(*) FROM metadata_refresh_commands WHERE movie_id={beta} AND status='failed' AND error_code='metadata_not_found'")).await, 1);
    for _ in 0..3 {
        driver.step().await.unwrap();
    }
    assert_eq!(
        h.scalar(&format!(
            "SELECT count(*) FROM metadata_refresh_commands WHERE movie_id={beta}"
        ))
        .await,
        1
    );
    assert_eq!(h.scalar("SELECT count(*) FROM search_commands").await, 0);
    assert_eq!(remote.searched("202"), 0);
    let (_, detail) = h.call("GET", &path, None).await;
    let request = member(&detail, 202)["search_request"].clone();
    assert_eq!(
        (request["status"].as_str(), request["skip_reason"].as_str()),
        (Some("skipped"), Some("metadata_unavailable")),
        "{request}"
    );
    assert_eq!(detail["searches_pending"], 0);
    drop(driver);
    Ok(())
}

#[tokio::test]
async fn repeated_metadata_failures_back_off_and_settle_after_five_refreshes() -> Result<(), Error>
{
    let mut h = harness_with(Some(KEY_HEX)).await?;
    let remote = h.create_indexer().await;
    let (_, path) = h.trilogy().await;
    h.worker.take().unwrap().shutdown().await;
    // A lasting outage: the metadata service answers 503 for Beta.
    h.peer.lock().unwrap()["movie"]["202"] = json!("unavailable");
    h.policy(&path, true).await;
    let beta = h.movie_id(202).await;
    let driver =
        commands::start_driven_with_metadata(h.db.clone(), h.refresh.clone(), h.client.clone())
            .await
            .unwrap();
    // The first refresh exhausts its own retries against the 503; the next four are cancelled,
    // which counts the same way.
    let counted = drive_metadata_failures(&h, &driver, beta, true).await;
    // Each counted failure waits 60 s doubling before the next refresh (allowing clock drift
    // within a step); the fifth settles the intent instead of waiting.
    assert_eq!(
        counted.iter().map(|(n, _)| *n).collect::<Vec<_>>(),
        [1, 2, 3, 4],
        "{counted:?}"
    );
    for ((_, wait), expected) in counted.iter().zip([60, 120, 240, 480]) {
        assert!((expected - 3..=expected).contains(wait), "{counted:?}");
    }
    assert_eq!(h.scalar(&format!("SELECT count(*) FROM collection_search_requests WHERE movie_id={beta} AND status='skipped' AND skip_reason='metadata_unavailable' AND metadata_attempts=5")).await, 1);
    assert_eq!(h.scalar(&format!("SELECT count(*) FROM metadata_refresh_commands WHERE movie_id={beta} AND status='failed' AND error_code='metadata_unavailable'")).await, 1);
    assert_eq!(h.scalar(&format!("SELECT count(*) FROM metadata_refresh_commands WHERE movie_id={beta} AND status='cancelled'")).await, 4);
    // Settled: further steps neither refresh nor search.
    for _ in 0..3 {
        driver.step().await.unwrap();
    }
    assert_eq!(
        h.scalar(&format!(
            "SELECT count(*) FROM metadata_refresh_commands WHERE movie_id={beta}"
        ))
        .await,
        5
    );
    assert_eq!(h.scalar("SELECT count(*) FROM search_commands").await, 0);
    assert_eq!(remote.searched("202"), 0);
    let (_, detail) = h.call("GET", &path, None).await;
    assert_eq!(
        member(&detail, 202)["search_request"]["skip_reason"],
        "metadata_unavailable"
    );
    assert_eq!(detail["searches_pending"], 0);
    drop(driver);
    Ok(())
}

#[tokio::test]
async fn monitoring_waits_for_fresh_released_members() -> Result<(), Error> {
    let h = harness().await?;
    let (id, path) = h.trilogy().await;
    let c = h.db.connect().await?;
    // Keep the revision current so only the age of an otherwise eligible graph prevents admission.
    c.execute("UPDATE movie_collections SET last_info_sync=strftime('%Y-%m-%dT%H:%M:%SZ','now','-16 days'), metadata_revision=metadata_revision+1 WHERE id=?", [id]).await?;
    c.execute("UPDATE movie_collection_members SET metadata_revision=metadata_revision+1 WHERE collection_id=?", [id]).await?;
    let stale = h.policy(&path, true).await;
    assert!(member(&stale, 202)["movie_id"].is_null());
    assert_eq!(stale["searches_pending"], 0);
    h.peer.lock().unwrap()["collection"]["700"]["parts"] = json!([
        {"tmdbId":201,"title":"Alpha Film","year":2001},
        {"tmdbId":202,"title":"Beta Film","year":2003,"status":"released","inCinema":"2998-01-01T00:00:00Z"},
        {"tmdbId":204,"title":"Delta Film","year":2010}
    ]);
    let run = h.refresh_collections().await;
    assert_eq!(run["movies_added"], 0, "{run}");
    let pending = h.policy(&path, true).await;
    assert_eq!(member(&pending, 202)["release_status"], "announced");
    assert!(member(&pending, 204)["movie_id"].is_null());
    assert_eq!(pending["searches_pending"], 0);
    let cinema = (chrono::Utc::now() - chrono::Duration::days(1)).to_rfc3339();
    h.peer.lock().unwrap()["collection"]["700"]["parts"][1]["inCinema"] = json!(cinema);
    let run = h.refresh_collections().await;
    assert_eq!(run["movies_added"], 1, "{run}");
    assert_eq!(run["searches_requested"], 1);
    assert_eq!(h.refresh_collections().await["movies_added"], 0);
    assert_eq!(
        h.scalar("SELECT count(*) FROM collection_search_requests")
            .await,
        1
    );
    h.finish().await;
    Ok(())
}

// ---- Collection and movie detail (#122): facts, progress, artwork routes and exclusions ----

/// Serves the import-list exclusion API and the movie facts route beside the harness API.
async fn detail_api(h: &H) -> (String, tokio::task::JoinHandle<()>) {
    server(
        hrrdarr::import_lists::router(
            h.db.clone(),
            None,
            hrrdarr::import_lists::Deps::production(h.client.clone()),
        )
        .merge(hrrdarr::movie_facts::router(h.db.clone())),
    )
    .await
}
async fn call_at(h: &H, base: &str, method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
    let mut r = h.http.request(
        reqwest::Method::from_bytes(method.as_bytes()).unwrap(),
        format!("{base}{path}"),
    );
    if let Some(b) = body {
        r = r
            .header("content-type", "application/json")
            .body(b.to_string());
    }
    let resp = r.send().await.unwrap();
    let status = resp.status().as_u16();
    let bytes = resp.bytes().await.unwrap();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}
async fn refresh_collections(h: &H) -> Value {
    let (s, cmd) = h
        .call(
            "POST",
            "/api/v1/movies/collections/refresh-commands",
            Some(json!({})),
        )
        .await;
    assert_eq!(s, 202, "{cmd}");
    let path = format!(
        "/api/v1/movies/collections/refresh-commands/{}",
        cmd["id"].as_str().unwrap()
    );
    for _ in 0..200 {
        let (_, v) = h.call("GET", &path, None).await;
        if v["status"] == "succeeded" || v["status"] == "failed" {
            return v;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    panic!("collection refresh did not settle");
}
fn detail_member(detail: &Value, tmdb: i64) -> &Value {
    detail["movies"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["tmdb_id"] == tmdb)
        .unwrap()
}
/// Rows any read or exclusion edit must leave untouched: no additions, searches or commands.
async fn side_effects(h: &H) -> [i64; 5] {
    [
        h.scalar("SELECT count(*) FROM movies").await,
        h.scalar("SELECT count(*) FROM search_commands").await,
        h.scalar("SELECT count(*) FROM collection_search_requests")
            .await,
        h.scalar("SELECT count(*) FROM collection_refresh_commands")
            .await,
        h.scalar("SELECT count(*) FROM movie_collection_members")
            .await,
    ]
}
async fn revision(h: &H, id: i64) -> i64 {
    h.scalar(&format!(
        "SELECT metadata_revision FROM movie_collections WHERE id={id}"
    ))
    .await
}
fn arc_graph(overview: &str, tmdb_votes: i64) -> Value {
    json!({"tmdbId":950,"name":"Arc","overview":"Five films",
        "translations":[{"title":"Bogasafn","language":"is-IS","overview":"Fimm"}],"parts":[
        {"tmdbId":201,"title":"Arc One","year":2001,"digitalRelease":"2018-01-01T00:00:00Z",
         "originalTitle":"Arco Uno","overview":overview,
         "certifications":[{"country":"US","certification":"PG"},{"country":"GB","certification":"12A"}],
         "movieRatings":{"tmdb":{"count":tmdb_votes,"value":7.5,"type":"user"},"imdb":{"count":2000,"value":7.9,"type":"user"},"rottenTomatoes":null},
         "translations":[{"title":"Boginn eitt","language":"is-IS","overview":"Fyrst"},{"title":"Arc One","language":"en-US"}]},
        {"tmdbId":202,"title":"Arc Two","year":2003,"digitalRelease":"2018-01-01T00:00:00Z"},
        {"tmdbId":203,"title":"Arc Three","year":2005,"digitalRelease":"2018-01-01T00:00:00Z"},
        {"tmdbId":204,"title":"Arc Four","year":2030},
        {"tmdbId":205,"title":"Arc Five","year":2009,"digitalRelease":"2018-01-01T00:00:00Z","ratings":[{"count":3,"value":6.0}]}]})
}

#[tokio::test]
async fn detail_exposes_member_facts_progress_artwork_and_an_exclusion_round_trip()
-> Result<(), Error> {
    let h = harness().await?;
    let (extra, extra_task) = detail_api(&h).await;
    let arc = json!({"tmdbId":950,"name":"Arc"});
    {
        let mut p = h.peer.lock().unwrap();
        let mut one = film(201, "Arc One", 2001, arc.clone());
        one["originalTitle"] = json!("Arco Uno");
        one["originalLanguage"] = json!("it");
        one["overview"] = json!("The first arc.");
        one["certifications"] = json!([{"country":"GB","certification":"12A"}]);
        one["movieRatings"] = json!({"tmdb":{"count":10,"value":7.5,"type":"user"}});
        one["translations"] = json!([
            {"title":"Boginn eitt","language":"is"},
            {"title":"Arco uno","language":"es","overview":"El primer arco."}
        ]);
        p["movie"]["201"] = one;
        p["movie"]["202"] = film(202, "Arc Two", 2003, arc.clone());
        p["collection"]["950"] = arc_graph("First", 10);
    }
    // GB certification and the Icelandic movies interface drive certification and translations.
    let (_, mut ui) = h.call("GET", "/api/v1/config/ui", None).await;
    ui["certification_country"] = json!("gb");
    ui["library"]["movies"]["display"] = json!({"language":"is","locale":"is-IS","time_zone":"UTC",
        "date_style":"short","time_style":"twenty_four","theme":"dark","columns":[],"unmonitored":true,
        "release_types":["digital"]});
    let (s, ui) = h.call("PUT", "/api/v1/config/ui", Some(ui)).await;
    assert_eq!(s, 200, "{ui}");
    for (tmdb, title) in [(201, "Arc One (2001)"), (202, "Arc Two (2003)")] {
        let (s, added) = h
            .call(
                "POST",
                "/api/v1/movies/lookup",
                Some(json!({"tmdb_id":tmdb,"path":format!("/library/movies/{title}")})),
            )
            .await;
        assert_eq!(s, 201, "{added}");
    }
    let one = h
        .scalar("SELECT m.id FROM movies m JOIN movie_metadata d ON d.id=m.metadata_id WHERE d.tmdb_id=201")
        .await;
    h.db.connect()
        .await?
        .execute(
            "INSERT INTO movie_files(movie_id,path) VALUES(?,'/library/movies/Arc One (2001)/a.mkv')",
            [one],
        )
        .await?;
    let (s, excluded) = call_at(
        &h,
        &extra,
        "POST",
        "/api/v1/importlist/exclusions",
        Some(json!({"media_type":"movies","external_id":203,"title":"Arc Three","year":2005})),
    )
    .await;
    assert_eq!(s, 201, "{excluded}");
    let settled = refresh_collections(&h).await;
    assert_eq!(settled["status"], "succeeded", "{settled}");

    let id = h
        .scalar("SELECT id FROM movie_collections WHERE tmdb_id=950")
        .await;
    let path = format!("/api/v1/movies/collections/{id}");
    let before = side_effects(&h).await;
    let (s, detail) = h.call("GET", &path, None).await;
    assert_eq!(s, 200, "{detail}");
    assert_eq!(
        detail["progress"],
        json!({"total":5,"in_library":2,"monitored":2,"downloaded":1,"no_file":1,"excluded":1,
            "announced":1,"available":1,"unknown":0})
    );
    // Existing counters keep their meaning.
    assert_eq!(
        (
            &detail["movie_count"],
            &detail["library_movie_count"],
            &detail["missing_movie_count"]
        ),
        (&json!(5), &json!(2), &json!(3))
    );
    assert_eq!(detail["poster"], "/api/v1/artwork/collection/950/poster");
    // Region-qualified translations match the interface language by primary subtag.
    assert_eq!(detail["translated_title"], "Bogasafn");
    assert_eq!(detail["fanart"], "/api/v1/artwork/collection/950/fanart");
    let first = detail_member(&detail, 201);
    assert_eq!(
        (&first["state"], &first["has_file"], &first["exclusion"]),
        (&json!("downloaded"), &json!(true), &Value::Null)
    );
    assert_eq!(first["original_title"], "Arco Uno");
    assert_eq!(first["translated_title"], "Boginn eitt");
    assert_eq!(first["overview"], "First");
    assert_eq!(first["certification"], "12A");
    assert_eq!(first["poster"], "/api/v1/artwork/movie/201/poster");
    assert_eq!(
        first["ratings"],
        json!([{"source":"imdb","value":7.9,"votes":2000,"rating_type":"user"},
            {"source":"tmdb","value":7.5,"votes":10,"rating_type":"user"}])
    );
    assert_eq!(detail_member(&detail, 202)["state"], "no_file");
    assert_eq!(detail_member(&detail, 202)["has_file"], false);
    let third = detail_member(&detail, 203);
    assert_eq!(third["state"], "excluded");
    assert_eq!(
        third["exclusion"],
        json!({"list_exclusion_id":excluded["id"],"imported":false})
    );
    let fourth = detail_member(&detail, 204);
    assert_eq!(
        (
            &fourth["state"],
            &fourth["release_status"],
            &fourth["ratings"]
        ),
        (&json!("announced"), &json!("announced"), &json!([]))
    );
    assert_eq!(fourth["translated_title"], Value::Null);
    // The legacy rating list stands in for a missing keyed TMDb rating.
    assert_eq!(
        detail_member(&detail, 205)["ratings"],
        json!([{"source":"tmdb","value":6.0,"votes":3,"rating_type":null}])
    );
    assert_eq!(detail_member(&detail, 205)["state"], "available");
    let (_, page) = h.call("GET", "/api/v1/movies/collections", None).await;
    assert_eq!(page["items"][0]["progress"], detail["progress"]);
    assert_eq!(page["items"][0]["movies"], json!([]));

    h.db.connect()
        .await?
        .execute_batch(&format!(
            "INSERT INTO tags(id,media_type,label) VALUES(701,'movies','festival'),(702,'movies','archive');
             INSERT INTO movie_tags(movie_id,tag_id) VALUES({one},701),({one},702);"
        ))
        .await?;
    // Membership and labels are local; descriptive facts come from the movie refresh.
    let (s, facts) = call_at(
        &h,
        &extra,
        "GET",
        &format!("/api/v1/movies/{one}/facts"),
        None,
    )
    .await;
    assert_eq!(s, 200, "{facts}");
    assert_eq!(
        (
            &facts["original_title"],
            &facts["translated_title"],
            &facts["language"]
        ),
        (&json!("Arco Uno"), &json!("Boginn eitt"), &json!("is"))
    );
    assert_eq!(facts["overview"], "The first arc.");
    assert_eq!(facts["original_language"], "Italian");
    assert_eq!(facts["collections"], json!([[id, "Arc"]]));
    assert_eq!(facts["tags"], json!(["archive", "festival"]));
    // The information language overrides navigation without renaming the library movie.
    let mut settings = ui.clone();
    settings["library"]["movies"]["display"]["movie_info_language"] = json!("es");
    let (status, saved) = h.call("PUT", "/api/v1/config/ui", Some(settings)).await;
    assert_eq!(status, 200, "{saved}");
    let (_, localized) = call_at(
        &h,
        &extra,
        "GET",
        &format!("/api/v1/movies/{one}/facts"),
        None,
    )
    .await;
    assert_eq!(localized["translated_title"], "Arco uno");
    assert_eq!(localized["overview"], "El primer arco.");
    let (_, item) = h.call("GET", &format!("/api/v1/movies/{one}"), None).await;
    assert_eq!(item["title"], "Arc One");
    assert_eq!(item["translated_title"], "Arco uno");
    let mut restore = saved;
    restore["library"]["movies"]["display"] = ui["library"]["movies"]["display"].clone();
    assert_eq!(
        h.call("PUT", "/api/v1/config/ui", Some(restore)).await.0,
        200
    );
    assert_eq!(facts["certification"], "12A");
    assert_eq!(
        facts["ratings"],
        json!([{"source":"tmdb","value":7.5,"votes":10,"rating_type":"user"}])
    );
    assert_eq!(facts["poster"], "/api/v1/artwork/movie/201/poster");
    assert_eq!(
        call_at(&h, &extra, "GET", "/api/v1/movies/999999/facts", None)
            .await
            .0,
        404
    );
    assert_eq!(
        call_at(
            &h,
            &extra,
            "GET",
            &format!("/api/v1/movies/{one}/facts?x=1"),
            None
        )
        .await
        .0,
        400
    );

    // Exclusion editor round trip through the existing import-list exclusion API.
    let (s, added) = call_at(
        &h,
        &extra,
        "POST",
        "/api/v1/importlist/exclusions",
        Some(json!({"media_type":"movies","external_id":204,"title":"Arc Four","year":2030})),
    )
    .await;
    assert_eq!(s, 201, "{added}");
    let (_, detail) = h.call("GET", &path, None).await;
    assert_eq!(detail_member(&detail, 204)["state"], "excluded");
    assert_eq!(
        detail_member(&detail, 204)["exclusion"]["list_exclusion_id"],
        added["id"]
    );
    assert_eq!(
        (
            &detail["progress"]["excluded"],
            &detail["progress"]["announced"]
        ),
        (&json!(2), &json!(0))
    );
    for removed in [&added, &excluded] {
        let (s, _) = call_at(
            &h,
            &extra,
            "DELETE",
            &format!("/api/v1/importlist/exclusions/{}", removed["id"]),
            None,
        )
        .await;
        assert_eq!(s, 204);
    }
    let (_, detail) = h.call("GET", &path, None).await;
    assert_eq!(detail_member(&detail, 204)["state"], "announced");
    assert_eq!(detail_member(&detail, 203)["state"], "available");
    assert_eq!(detail_member(&detail, 203)["exclusion"], Value::Null);
    assert_eq!(detail["progress"]["excluded"], 0);
    // An imported (snapshot) exclusion is reported read-only.
    h.db.connect()
        .await?
        .execute(
            "INSERT INTO movie_import_exclusions(tmdb_id,title,year) VALUES(205,'Arc Five',2009)",
            (),
        )
        .await?;
    let (_, detail) = h.call("GET", &path, None).await;
    assert_eq!(
        detail_member(&detail, 205)["exclusion"],
        json!({"list_exclusion_id":null,"imported":true})
    );
    // Reads and exclusion edits neither add movies, search, queue refreshes nor duplicate members.
    assert_eq!(side_effects(&h).await, before);
    assert_eq!(
        h.scalar("SELECT count(*) FROM (SELECT metadata_id FROM movie_collection_members GROUP BY metadata_id HAVING count(*)>1)")
            .await,
        0
    );
    extra_task.abort();
    h.finish().await;
    Ok(())
}

#[tokio::test]
async fn member_facts_follow_the_graph_revision_and_an_interrupted_refresh_keeps_the_old_set()
-> Result<(), Error> {
    let h = harness().await?;
    let arc = json!({"tmdbId":950,"name":"Arc"});
    {
        let mut p = h.peer.lock().unwrap();
        p["movie"]["201"] = film(201, "Arc One", 2001, arc);
        p["collection"]["950"] = arc_graph("First", 10);
    }
    let (s, added) = h
        .call(
            "POST",
            "/api/v1/movies/lookup",
            Some(json!({"tmdb_id":201,"path":"/library/movies/Arc One (2001)"})),
        )
        .await;
    assert_eq!(s, 201, "{added}");
    assert_eq!(refresh_collections(&h).await["status"], "succeeded");
    let id = h
        .scalar("SELECT id FROM movie_collections WHERE tmdb_id=950")
        .await;
    let path = format!("/api/v1/movies/collections/{id}");
    let first = revision(&h, id).await;
    assert_eq!(
        detail_member(&h.call("GET", &path, None).await.1, 201)["certification"],
        "PG"
    );

    // A newer graph replaces every member's facts at the next revision.
    h.peer.lock().unwrap()["collection"]["950"] = arc_graph("First, revised", 11);
    assert_eq!(refresh_collections(&h).await["status"], "succeeded");
    let second = revision(&h, id).await;
    assert_eq!(second, first + 1);
    let (_, detail) = h.call("GET", &path, None).await;
    assert_eq!(detail_member(&detail, 201)["overview"], "First, revised");
    assert_eq!(detail_member(&detail, 201)["ratings"][1]["votes"], 11);
    assert_eq!(
        h.scalar(&format!("SELECT count(*) FROM movie_collection_members WHERE collection_id={id} AND metadata_revision!={second}"))
            .await,
        0
    );
    // A graph without a fact clears it rather than keeping a stale value from an older graph.
    {
        let mut p = h.peer.lock().unwrap();
        let parts = p["collection"]["950"]["parts"].as_array_mut().unwrap();
        for key in ["overview", "originalTitle", "movieRatings", "translations"] {
            parts[0].as_object_mut().unwrap().remove(key);
        }
    }
    assert_eq!(refresh_collections(&h).await["status"], "succeeded");
    let (_, detail) = h.call("GET", &path, None).await;
    let cleared = detail_member(&detail, 201);
    assert_eq!(
        (
            &cleared["overview"],
            &cleared["original_title"],
            &cleared["ratings"],
            &cleared["translated_title"]
        ),
        (&Value::Null, &Value::Null, &json!([]), &Value::Null)
    );
    let third = revision(&h, id).await;
    assert_eq!(third, second + 1);

    // Storage fences: member facts cannot be rewritten at a stale revision, and malformed
    // rating or translation JSON is refused by the element triggers.
    let c = h.db.connect().await?;
    let stale = c
        .execute(
            &format!("UPDATE movie_collection_members SET overview='forged',metadata_revision={second} WHERE collection_id={id}"),
            (),
        )
        .await;
    assert!(
        stale
            .unwrap_err()
            .to_string()
            .contains("collection_member_revision")
    );
    for (column, value, code) in [
        (
            "ratings_json",
            r#"[{"source":"TMDB","value":1,"votes":1}]"#,
            "movie_ratings",
        ),
        (
            "ratings_json",
            r#"[{"source":"tmdb","value":101,"votes":1}]"#,
            "movie_ratings",
        ),
        (
            "ratings_json",
            r#"[{"source":"tmdb","value":1,"votes":1},{"source":"tmdb","value":2,"votes":1}]"#,
            "movie_ratings",
        ),
        (
            "translations_json",
            r#"[{"language":"is","title":"a","x":1}]"#,
            "movie_translations",
        ),
        (
            "translations_json",
            r#"[{"language":"IS","title":"a"}]"#,
            "movie_translations",
        ),
    ] {
        for table in ["movie_collection_members", "movie_metadata"] {
            let err = c
                .execute(&format!("UPDATE {table} SET {column}=?"), [value])
                .await
                .unwrap_err();
            assert!(
                err.to_string().contains(code),
                "{table} {column} {value}: {err}"
            );
        }
    }
    c.execute(
        "UPDATE movie_metadata SET ratings_json='[{\"source\":\"rotten_tomatoes\",\"value\":91,\"votes\":0,\"type\":\"critic\"}]',translations_json='[{\"language\":\"pt-br\",\"title\":\"T\"}]' WHERE tmdb_id=201",
        (),
    )
    .await?;

    // An interrupted graph application rolls back: no member carries facts from the new graph.
    c.execute_batch(
        "CREATE TRIGGER test_interrupt_member BEFORE INSERT ON movie_collection_members
         WHEN NEW.metadata_id=(SELECT id FROM movie_metadata WHERE tmdb_id=205)
         BEGIN SELECT RAISE(ABORT,'injected'); END;",
    )
    .await?;
    h.peer.lock().unwrap()["collection"]["950"] = arc_graph("Interrupted", 99);
    refresh_collections(&h).await;
    assert_eq!(revision(&h, id).await, third);
    let (_, detail) = h.call("GET", &path, None).await;
    assert_eq!(detail_member(&detail, 201)["overview"], Value::Null);
    assert_eq!(detail["movies"].as_array().unwrap().len(), 5);
    assert_eq!(
        h.scalar("SELECT count(*) FROM movie_collection_members WHERE overview='Interrupted' OR ratings_json LIKE '%99%'")
            .await,
        0
    );
    c.execute_batch("DROP TRIGGER test_interrupt_member;")
        .await?;
    assert_eq!(refresh_collections(&h).await["status"], "succeeded");
    assert_eq!(revision(&h, id).await, third + 1);
    let (_, detail) = h.call("GET", &path, None).await;
    assert_eq!(detail_member(&detail, 201)["overview"], "Interrupted");
    h.finish().await;
    Ok(())
}

#[tokio::test]
async fn collection_first_fetch_coalesces_and_can_retry_one_failed_graph() -> Result<(), Error> {
    let h = idle_harness(None).await?;
    let c = h.db.connect().await?;
    c.execute_batch("INSERT INTO collection_refresh_commands(id,name,origin,status,next_attempt_at,created_at,started_at,completed_at) VALUES('00000000-0000-0000-0000-000000000001','refresh_collections','manual','succeeded',0,0,0,unixepoch());
    INSERT INTO movie_collections(id,tmdb_id,title,graph_complete) VALUES(1,800,'Existing',1);").await?;
    for id in [101, 102] {
        let title = format!("Saga {id}");
        h.peer.lock().unwrap()["movie"][id.to_string()] =
            film(id, &title, 2001, json!({"tmdbId":900,"name":"Saga"}));
        let (status, body) = h
            .call(
                "POST",
                "/api/v1/movies/lookup",
                Some(json!({"tmdb_id":id,"path":format!("/library/{title}")})),
            )
            .await;
        assert_eq!(status, 201, "{body}");
    }
    let id = h
        .scalar("SELECT id FROM movie_collections WHERE tmdb_id=900")
        .await;
    let path = format!("/api/v1/movies/collections/{id}");
    let read = || h.call("GET", &path, None);
    assert_eq!(read().await.1["graph_complete"], false);
    // A malformed target must never expand a scoped request to the whole library.
    assert_eq!(
        h.call(
            "POST",
            "/api/v1/movies/collections/refresh-commands",
            Some(json!({"collection_id":null}))
        )
        .await
        .0,
        400
    );
    // Fill the history with newer targeted jobs. Pruning must retain the full sweep deadline.
    c.execute_batch("WITH RECURSIVE jobs(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM jobs WHERE n<100)
        INSERT INTO collection_refresh_commands(id,name,origin,status,next_attempt_at,created_at,started_at,completed_at,collection_id)
        SELECT printf('12345678-0000-0000-0000-%012d',n),'refresh_collections','manual','succeeded',0,n,n,n,1 FROM jobs").await?;
    let worker =
        commands::start_driven_with_metadata(h.db.clone(), h.refresh.clone(), h.client.clone())
            .await
            .unwrap();
    for _ in 0..4 {
        worker.step().await.unwrap();
    }
    assert_eq!(
        h.scalar("SELECT count(*) FROM collection_refresh_commands")
            .await,
        100
    );
    assert_eq!(h.scalar("SELECT count(*) FROM collection_refresh_commands WHERE collection_id IS NULL AND created_at=0").await,1);
    let failed = read().await.1;
    assert_eq!(failed["refresh_failed"], true, "{failed}");
    assert_eq!(failed["movies"].as_array().unwrap().len(), 2);
    assert_eq!(
        h.scalar("SELECT count(*) FROM collection_refresh_commands WHERE origin='automatic'")
            .await,
        1
    );
    h.peer.lock().unwrap()["collection"]["900"] = json!({"tmdbId":900,"name":"Saga","parts":[{"tmdbId":101,"title":"Saga 101","year":2001},{"tmdbId":102,"title":"Saga 102","year":2001},{"tmdbId":103,"title":"Another","year":2002}]});
    let (status, job) = h
        .call(
            "POST",
            "/api/v1/movies/collections/refresh-commands",
            Some(json!({"collection_id":id})),
        )
        .await;
    assert_eq!(status, 202, "{job}");
    assert_eq!(job["collection_id"], id);
    worker.step().await.unwrap();
    let saved = read().await.1;
    assert_eq!(saved["graph_complete"], true, "{saved}");
    assert_eq!(saved["refresh_failed"], false);
    assert_eq!(saved["missing_movie_count"], 1);
    assert_eq!(
        h.scalar("SELECT refresh_failed FROM movie_collections WHERE id=1")
            .await,
        0
    );
    Ok(())
}

#[tokio::test]
async fn collections_sort_without_articles_and_keep_imported_sort_titles() -> Result<(), Error> {
    let h = idle_harness(None).await?;
    let c = h.db.connect().await?;
    c.execute_batch(
        "INSERT INTO movie_collections(id,tmdb_id,title,sort_title) VALUES
           (1,901,'The Saga',NULL),(2,902,'Quest',NULL),(3,903,'A Bridge','zz bridge'),
           (4,904,'An Arc',''),(5,905,'the matrix',NULL);",
    )
    .await?;
    let mut seen = Vec::new();
    for offset in 0..5 {
        let path = format!("/api/v1/movies/collections?limit=1&offset={offset}");
        let (status, page) = h.call("GET", &path, None).await;
        assert_eq!(status, 200, "{page}");
        seen.push(page["items"][0]["title"].as_str().unwrap().to_owned());
    }
    assert_eq!(
        seen,
        ["An Arc", "the matrix", "Quest", "The Saga", "A Bridge"]
    );
    h.finish().await;
    Ok(())
}

#[tokio::test]
async fn collections_support_extended_sort_and_filter_queries() -> Result<(), Error> {
    let h = idle_harness(None).await?;
    let c = h.db.connect().await?;
    c.execute_batch(
        "INSERT INTO quality_profiles(id,media_type,name) VALUES (1,'movies','HD');
         INSERT INTO root_folders(id,media_type,path) VALUES (1,'movies','/movies');
         INSERT INTO movie_metadata(id,tmdb_id,title,year) VALUES
           (1,1001,'Alpha 1',2020),(2,1002,'Alpha 2',2021),(3,1003,'Beta 1',2022),(4,1004,'Gamma 1',2023),(5,1005,'Gamma 2',2024),(6,1006,'Gamma 3',2025);
         INSERT INTO movies(id,metadata_id,path,monitored) VALUES
           (1,1,'/movies/a1',1),(2,2,'/movies/a2',1),(3,3,'/movies/b1',1);
         INSERT INTO movie_collections(id,tmdb_id,title,graph_complete,last_info_sync) VALUES
           (1,910,'Alpha Complete',1,'2026-01-02T00:00:00Z'),
           (2,911,'Beta Complete Unconfigured',1,'2026-01-01T00:00:00Z'),
           (3,912,'Gamma Missing Three',1,'2026-01-03T00:00:00Z');
         INSERT INTO movie_collection_members(collection_id,metadata_id) VALUES
           (1,1),(1,2),(2,3),(3,4),(3,5),(3,6);
         INSERT INTO movie_collection_settings(collection_id,monitored,quality_profile_id,root_folder_id,minimum_availability,search_on_add) VALUES
           (1,1,1,1,'released',1),(2,0,1,1,'released',NULL),(3,0,1,1,'released',0);",
    )
    .await?;

    let titles = |page: &Value| -> Vec<String> {
        page["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["title"].as_str().unwrap().to_owned())
            .collect()
    };

    let (s, missing) = h
        .call("GET", "/api/v1/movies/collections?filter=missing", None)
        .await;
    assert_eq!(s, 200, "{missing}");
    assert_eq!(titles(&missing), ["Gamma Missing Three"]);
    assert_eq!(missing["items"][0]["policy_complete"], true);

    let (s, complete) = h
        .call("GET", "/api/v1/movies/collections?filter=complete", None)
        .await;
    assert_eq!(s, 200, "{complete}");
    assert_eq!(
        titles(&complete),
        ["Alpha Complete", "Beta Complete Unconfigured"]
    );
    assert_eq!(complete["items"][0]["policy_complete"], true);
    assert_eq!(complete["items"][1]["policy_complete"], false);

    let (s, incomplete_policy) = h
        .call(
            "GET",
            "/api/v1/movies/collections?filter=incomplete_policy",
            None,
        )
        .await;
    assert_eq!(s, 200, "{incomplete_policy}");
    assert_eq!(titles(&incomplete_policy), ["Beta Complete Unconfigured"]);
    assert_eq!(incomplete_policy["items"][0]["policy_complete"], false);

    let (s, by_count_desc) = h
        .call(
            "GET",
            "/api/v1/movies/collections?sort=movie_count&descending=true",
            None,
        )
        .await;
    assert_eq!(s, 200, "{by_count_desc}");
    assert_eq!(
        titles(&by_count_desc),
        [
            "Gamma Missing Three",
            "Alpha Complete",
            "Beta Complete Unconfigured"
        ]
    );

    let (s, by_missing_desc) = h
        .call(
            "GET",
            "/api/v1/movies/collections?sort=missing_count&descending=true",
            None,
        )
        .await;
    assert_eq!(s, 200, "{by_missing_desc}");
    assert_eq!(by_missing_desc["items"][0]["title"], "Gamma Missing Three");

    let (s, by_sync_desc) = h
        .call(
            "GET",
            "/api/v1/movies/collections?sort=last_sync&descending=true",
            None,
        )
        .await;
    assert_eq!(s, 200, "{by_sync_desc}");
    assert_eq!(
        titles(&by_sync_desc),
        [
            "Gamma Missing Three",
            "Alpha Complete",
            "Beta Complete Unconfigured"
        ]
    );

    h.finish().await;
    Ok(())
}
