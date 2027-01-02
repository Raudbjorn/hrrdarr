//! Movie discovery sources end to end (issue #122): recommendations persisted by a catalog add,
//! the RefreshDiscovery command running in the real worker against a loopback metadata peer, the
//! deduplicated native and V3 feeds, and the write-side guards of discovery batches.
use axum::{
    Json, Router,
    extract::{Path, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{get, post},
};
use hrrdarr::{
    api::MediaDomain,
    commands,
    db::{Database, Error},
    library,
    metadata::MetadataClient,
    providers, v3,
};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};

struct Scratch(std::path::PathBuf);
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
struct Task(tokio::task::JoinHandle<()>);
impl Drop for Task {
    fn drop(&mut self) {
        self.0.abort();
    }
}
/// {"movie":{id:body}, "trending":[..]|"unavailable", "popular":[..]|"unavailable", "bulk":[[ids]]}
type Peer = Arc<Mutex<Value>>;
fn film(id: i64, title: &str, year: i64) -> Value {
    json!({"tmdbId":id,"title":title,"year":year,
        "images":[{"coverType":"poster","url":format!("https://image.tmdb.org/t/p/original/{id}.jpg")}]})
}
fn listing(p: &Peer, key: &str) -> Response {
    match p.lock().unwrap()[key].clone() {
        Value::String(s) if s == "unavailable" => StatusCode::SERVICE_UNAVAILABLE.into_response(),
        v => Json(v).into_response(),
    }
}
async fn movie(State(p): State<Peer>, Path(id): Path<i64>) -> Response {
    match p.lock().unwrap()["movie"][id.to_string()].clone() {
        Value::Null => StatusCode::NOT_FOUND.into_response(),
        v => Json(v).into_response(),
    }
}
async fn bulk(State(p): State<Peer>, Json(ids): Json<Vec<i64>>) -> Response {
    let mut p = p.lock().unwrap();
    p["bulk"].as_array_mut().unwrap().push(json!(ids));
    let known = p["known"].clone();
    if known == "unavailable" {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    Json(
        ids.iter()
            .filter_map(|id| known.get(id.to_string()).cloned())
            .collect::<Vec<_>>(),
    )
    .into_response()
}
struct H {
    _files: Scratch,
    db: Arc<Database>,
    peer: Peer,
    client: Arc<MetadataClient>,
    refresh: providers::RefreshClient,
    api: String,
    http: reqwest::Client,
    _tasks: Vec<Task>,
}
async fn serve(router: Router) -> (String, Task) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    (
        origin,
        Task(tokio::spawn(async move {
            axum::serve(listener, router).await.unwrap()
        })),
    )
}
async fn harness() -> Result<H, Error> {
    let files = Scratch(std::env::temp_dir().join(format!(
        "hrrdarr-discovery-sources-{}",
        uuid::Uuid::new_v4()
    )));
    std::fs::create_dir(&files.0).unwrap();
    let peer: Peer = Arc::new(Mutex::new(
        json!({"movie":{},"trending":[],"popular":[],"bulk":[],"known":{}}),
    ));
    let (origin, upstream) = serve(
        Router::new()
            .route("/movie/bulk", post(bulk))
            .route("/movie/{id}", get(movie))
            .route("/movie/collection/950",get(|| async {Json(json!({"tmdbId":950,"name":"Twice","parts":[{"tmdbId":503,"title":"Twice","year":2003},{"tmdbId":951,"title":"Again","year":2004}]}))}))
            .route(
                "/list/tmdb/trending",
                get(|State(p): State<Peer>| async move { listing(&p, "trending") }),
            )
            .route(
                "/list/tmdb/popular",
                get(|State(p): State<Peer>| async move { listing(&p, "popular") }),
            )
            .with_state(peer.clone()),
    )
    .await;
    let client = Arc::new(MetadataClient::with_origins(
        &format!("{origin}/"),
        &format!("{origin}/"),
    )?);
    let db = Arc::new(Database::open_local(files.0.join("db")).await?);
    // No release key: admitted searches could never run, so admission must keep intents pending.
    let (_, refresh) = providers::router_with_refresh(db.clone(), None);
    let routes = library::metadata_router(db.clone(), client.clone())
        .merge(library::router(db.clone()))
        .merge(commands::router(db.clone()))
        .nest("/radarr", v3::router(db.clone(), MediaDomain::Movies));
    let (api, app) = serve(routes).await;
    Ok(H {
        _files: files,
        db,
        peer,
        client,
        refresh,
        api,
        http: reqwest::Client::builder()
            .no_proxy()
            .timeout(std::time::Duration::from_secs(30))
            .build()?,
        _tasks: vec![upstream, app],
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
    async fn get(&self, path: &str) -> Value {
        let (status, body) = self.call("GET", path, None).await;
        assert_eq!(status, 200, "{path}: {body}");
        body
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
    /// Queues a manual refresh and runs the worker until that refresh settles.
    async fn refresh_feed(&self, expected: &str) -> Value {
        let (status, queued) = self
            .call(
                "POST",
                "/api/v1/movies/discover/refresh-commands",
                Some(json!({})),
            )
            .await;
        assert_eq!(status, 202, "{queued}");
        let driver = commands::start_driven_with_metadata(
            self.db.clone(),
            self.refresh.clone(),
            self.client.clone(),
        )
        .await
        .unwrap();
        let path = format!(
            "/api/v1/movies/discover/refresh-commands/{}",
            queued["id"].as_str().unwrap()
        );
        // Scheduled maintenance can win the shared claim first.
        for _ in 0..8 {
            driver.step().await.unwrap();
            let run = self.get(&path).await;
            if run["status"] == expected {
                return run;
            }
        }
        panic!("discovery refresh did not settle as {expected}");
    }
    fn ids(page: &Value) -> Vec<i64> {
        page["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| m["tmdb_id"].as_i64().unwrap())
            .collect()
    }
}
const LIST: &str = "00000000-0000-0000-0000-000000000001";
async fn seed(h: &H) -> Result<(), Error> {
    let c = h.db.connect().await?;
    c.execute_batch(&format!(
        "INSERT INTO root_folders(id,media_type,path) VALUES(1,'movies','/films');
         INSERT INTO quality_profiles(id,media_type,name) VALUES(2,'movies','HD');
         INSERT INTO tags(id,media_type,label) VALUES(3,'movies','picked');
         INSERT INTO import_lists(id,media_type,name,implementation,enabled,enable_automatic_add,minimum_availability,series_type,season_folder,settings_json,created_at,updated_at)
           VALUES('{LIST}','movies','A','tmdb',1,0,'released',NULL,NULL,'{{}}',1,1);
         INSERT INTO import_list_items(list_id,key,seq,tmdb_id,title,year,updated_at) VALUES
           ('{LIST}','tmdb:501',1,501,'Shared',2001,1),('{LIST}','tmdb:502',2,502,'Listed',2002,1),
           ('{LIST}','tmdb:101',3,101,'Library A',2000,1);"
    ))
    .await?;
    {
        let mut p = h.peer.lock().unwrap();
        // Library A recommends 501 and 503 (and itself, which is dropped); B recommends 503, 504.
        p["movie"]["101"] = json!({"tmdbId":101,"title":"Library A","year":2000,
            "recommendations":[{"tmdbId":501},{"tmdbId":503},{"tmdbId":101}]});
        p["movie"]["102"] = json!({"tmdbId":102,"title":"Library B","year":2000,
            "recommendations":[{"tmdbId":503},{"tmdbId":504},{"tmdbId":101}]});
        p["trending"] = json!([film(501, "Shared", 2001), film(505, "Trend", 2005)]);
        p["popular"] = json!([film(505, "Trend", 2005), film(506, "Popular", 2006)]);
        p["known"] = json!({"501":film(501,"Shared",2001),"503":film(503,"Twice",2003),"504":film(504,"Once",2004)});
    }
    for (id, title) in [(101, "Library A"), (102, "Library B")] {
        let (status, added) = h
            .call(
                "POST",
                "/api/v1/movies/lookup",
                Some(json!({"tmdb_id":id,"path":format!("/films/{title}"),"settings":{"monitored":true,"quality_profile_id":2}})),
            )
            .await;
        assert_eq!(status, 201, "{added}");
    }
    Ok(())
}

#[tokio::test]
async fn remote_sources_dedupe_with_lists_through_an_explicit_refresh() -> Result<(), Error> {
    let h = harness().await?;
    seed(&h).await?;
    // Catalog adds persist the service's recommendation order without the movie itself.
    let c = h.db.connect().await?;
    let order: String = c
        .query("SELECT group_concat(tmdb_id,',') FROM (SELECT r.tmdb_id FROM movie_recommendations r JOIN movie_metadata d ON d.id=r.metadata_id WHERE d.tmdb_id=101 ORDER BY r.position)", ())
        .await?
        .next()
        .await?
        .unwrap()
        .get(0)?;
    assert_eq!(order, "501,503");

    // Page reads never fetch: before a refresh only list candidates exist and the feed is stale.
    let before = h.get("/api/v1/movies/discover").await;
    assert_eq!(H::ids(&before), [502, 501]);
    assert_eq!(before["feed"]["revision"], 0);
    assert_eq!(before["feed"]["stale"], true);
    assert!(before["feed"]["refresh"].is_null());
    assert_eq!(h.peer.lock().unwrap()["bulk"], json!([]));

    // Artwork ownership: a trending library title keeps the sources its own refresh recorded, a
    // candidate keeps covers recorded elsewhere, and an unreferenced stale owner is swept. Review
    // threads 14 and 20: 505 has catalog-only metadata (as a collection member without images
    // leaves) and still receives the feed's poster, because it is not a library title.
    h.peer.lock().unwrap()["trending"] = json!([
        film(501, "Shared", 2001),
        film(505, "Trend", 2005),
        film(101, "Library A", 2000)
    ]);
    c.execute_batch(
        "INSERT INTO artwork_sources(domain,owner_id,cover_type,remote_url,observed_at) VALUES
           ('movie',101,'banner','https://image.tmdb.org/t/p/original/101-banner.jpg',unixepoch()),
           ('movie',506,'logo','https://image.tmdb.org/t/p/original/506-logo.png',unixepoch()),
           ('movie',999,'poster','https://image.tmdb.org/t/p/original/999.jpg',0);
         INSERT INTO movie_metadata(tmdb_id,title,year) VALUES(505,'Trend',2005);",
    )
    .await?;
    let run = h.refresh_feed("succeeded").await;
    assert_eq!(run["trending"], 3);
    let sources = |owner: i64| {
        format!(
            "SELECT group_concat(cover_type||'='||remote_url,' ') FROM (SELECT cover_type,remote_url FROM artwork_sources WHERE domain='movie' AND owner_id={owner} ORDER BY cover_type)"
        )
    };
    let text = |sql: String| {
        let c = &c;
        async move {
            c.query(&sql, ())
                .await
                .unwrap()
                .next()
                .await
                .unwrap()
                .unwrap()
                .get::<Option<String>>(0)
                .unwrap()
        }
    };
    assert_eq!(
        text(sources(505)).await.as_deref(),
        Some("poster=https://image.tmdb.org/t/p/original/505.jpg")
    );
    assert_eq!(
        text(sources(101)).await.as_deref(),
        Some("banner=https://image.tmdb.org/t/p/original/101-banner.jpg")
    );
    assert_eq!(
        text(sources(506)).await.as_deref(),
        Some(
            "logo=https://image.tmdb.org/t/p/original/506-logo.png poster=https://image.tmdb.org/t/p/original/506.jpg"
        )
    );
    let later = h.scalar("SELECT unixepoch()+8*24*60*60").await;
    hrrdarr::artwork::retire_orphans(&c, later, 100).await?;
    assert_eq!(
        text(sources(999)).await,
        None,
        "unreferenced stale owner is swept"
    );
    assert!(
        text(sources(505)).await.is_some(),
        "a listed candidate stays referenced past the orphan retention"
    );
    assert_eq!(run["popular"], 2);
    assert_eq!(run["recommendations"], 3);
    // Library titles are never resolved; the strongest recommendation is requested first.
    assert_eq!(h.peer.lock().unwrap()["bulk"], json!([[503, 501, 504]]));

    let page = h.get("/api/v1/movies/discover?sort=title").await;
    assert_eq!(page["feed"]["revision"], 1);
    assert_eq!(page["feed"]["stale"], false);
    assert!(page["feed"]["trending_at"].is_i64());
    // 501 is on a list, trending and recommended: one candidate with every flag. Library A (101)
    // is on the list too but stays hidden.
    assert_eq!(H::ids(&page), [502, 504, 506, 501, 505, 503]);
    assert_eq!(page["total"], 6);
    let shared = &page["items"][3];
    assert_eq!(shared["list_count"], 1);
    assert_eq!(shared["trending"], true);
    assert_eq!(shared["popular"], false);
    assert_eq!(shared["recommended"], true);
    assert_eq!(shared["recommended_by"], 1);
    let trend = &page["items"][4];
    assert_eq!(
        (&trend["trending"], &trend["popular"]),
        (&json!(true), &json!(true))
    );
    assert_eq!(page["items"][5]["recommended_by"], 2);
    // Remote image URLs stay private snapshot facts for the artwork cache.
    assert!(!page.to_string().contains("image.tmdb.org"));
    assert_eq!(
        h.scalar("SELECT count(*) FROM movie_discovery_candidates WHERE poster_url='https://image.tmdb.org/t/p/original/505.jpg'").await,
        1
    );

    // Source filters select candidates; each one still reports every source it belongs to.
    let only = |query: &str| format!("/api/v1/movies/discover?sort=title&{query}");
    let recommended = h
        .get(&only("lists=false&trending=false&popular=false"))
        .await;
    assert_eq!(H::ids(&recommended), [504, 501, 503]);
    let trending = h
        .get(&only("lists=false&popular=false&recommended=false"))
        .await;
    assert_eq!(H::ids(&trending), [501, 505]);
    // Best position in any source, then how many library movies recommend it.
    let ranked = h.get("/api/v1/movies/discover?sort=rank&limit=3").await;
    assert_eq!(H::ids(&ranked), [503, 501, 505]);
    // A page of an older revision is refused instead of shifting rows between pages.
    let (status, stale) = h
        .call("GET", "/api/v1/movies/discover?revision=0&offset=25", None)
        .await;
    assert_eq!(status, 409, "{stale}");
    assert_eq!(stale["error"]["code"], "discovery_feed_changed");
    assert_eq!(h.get(&only("revision=1")).await["total"], 6);

    // V3 lists library and excluded titles, marked, and only reports requested source flags.
    c.execute(
        "INSERT INTO import_list_exclusions(media_type,external_id,title,created_at) VALUES('movies',502,'Listed',1)",
        (),
    )
    .await?;
    assert_eq!(H::ids(&h.get("/api/v1/movies/discover").await).len(), 5);
    let wire = h
        .get("/radarr/api/v3/importlist/movie?includeTrending=true")
        .await;
    let by_id = |id: i64| {
        wire.as_array()
            .unwrap()
            .iter()
            .find(|m| m["tmdbId"] == id)
            .cloned()
            .unwrap_or(Value::Null)
    };
    assert_eq!(wire.as_array().unwrap().len(), 4, "{wire}");
    assert_eq!(by_id(101)["isExisting"], true);
    assert_eq!(by_id(502)["isExcluded"], true);
    assert_eq!(by_id(501)["isTrending"], true);
    assert_eq!(by_id(501)["isRecommendation"], false);
    assert_eq!(by_id(505)["isPopular"], false);
    assert!(by_id(506).is_null());
    let all = h
        .get("/radarr/api/v3/importlist/movie?includeTrending=true&includePopular=true&includeRecommendations=true")
        .await;
    assert_eq!(all.as_array().unwrap().len(), 7);
    let twice = all
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["tmdbId"] == 501)
        .unwrap();
    assert_eq!(
        (
            &twice["isTrending"],
            &twice["isRecommendation"],
            &twice["isPopular"]
        ),
        (&json!(true), &json!(true), &json!(false))
    );
    // A fresh snapshot queues nothing.
    assert_eq!(
        h.scalar("SELECT count(*) FROM discovery_refresh_commands WHERE status='queued'")
            .await,
        0
    );

    // A failed source keeps its previous rows and freshness; the others are replaced.
    let popular_at = page["feed"]["popular_at"].clone();
    {
        let mut p = h.peer.lock().unwrap();
        p["popular"] = json!("unavailable");
        p["trending"] = json!([film(507, "Newer", 2007)]);
    }
    tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
    let run = h.refresh_feed("succeeded").await;
    assert!(run["popular"].is_null(), "{run}");
    let after = h.get("/api/v1/movies/discover?sort=title").await;
    assert_eq!(after["feed"]["revision"], 2);
    assert_eq!(after["feed"]["popular_at"], popular_at);
    assert_ne!(after["feed"]["trending_at"], page["feed"]["trending_at"]);
    assert_eq!(H::ids(&after), [507, 504, 506, 501, 505, 503]);
    assert_eq!(after["items"][3]["trending"], false);
    assert_eq!(after["items"][4]["popular"], true);
    // Every source failing is an outage: the snapshot and its revision are untouched.
    {
        let mut p = h.peer.lock().unwrap();
        p["trending"] = json!("unavailable");
        p["known"] = json!("unavailable");
    }
    c.execute("DELETE FROM movie_recommendations", ()).await?;
    c.execute("INSERT INTO movie_recommendations(metadata_id,tmdb_id,position) SELECT id,900,0 FROM movie_metadata WHERE tmdb_id=101", ()).await?;
    let failed = h.refresh_feed("failed").await;
    assert_eq!(failed["error_code"], "metadata_unavailable");
    assert_eq!(
        h.get("/api/v1/movies/discover").await["feed"]["revision"],
        2
    );
    // Review thread 15: with nothing to recommend no bulk request is made, so an empty
    // recommendation set is not a successful fetch; the outage still fails and freshness holds.
    let refreshed_at = h.get("/api/v1/movies/discover").await["feed"]["refreshed_at"].clone();
    c.execute("DELETE FROM movie_recommendations", ()).await?;
    tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
    let failed = h.refresh_feed("failed").await;
    assert_eq!(failed["error_code"], "metadata_unavailable");
    let feed = h.get("/api/v1/movies/discover").await["feed"].clone();
    assert_eq!(
        (&feed["revision"], &feed["refreshed_at"]),
        (&json!(2), &refreshed_at)
    );
    // Review thread 12: a stale snapshot after a failed refresh is retried once per day, not on
    // every compatibility read.
    c.execute(
        "UPDATE movie_discovery_feed SET refreshed_at=refreshed_at-86400",
        (),
    )
    .await?;
    let queued = "SELECT count(*) FROM discovery_refresh_commands WHERE status='queued'";
    h.get("/radarr/api/v3/importlist/movie?includeTrending=true")
        .await;
    assert_eq!(h.scalar(queued).await, 0);
    c.execute(
        "UPDATE discovery_refresh_commands SET created_at=created_at-86400,started_at=started_at-86400,completed_at=completed_at-86400",
        (),
    )
    .await?;
    h.get("/radarr/api/v3/importlist/movie?includeTrending=true")
        .await;
    assert_eq!(h.scalar(queued).await, 1);
    Ok(())
}

#[tokio::test]
async fn discovery_batches_guard_revision_defaults_replays_and_searches() -> Result<(), Error> {
    let h = harness().await?;
    seed(&h).await?;
    h.refresh_feed("succeeded").await;
    let c = h.db.connect().await?;
    let feed = "/api/v1/movies/discover";
    let pick = |id: i64, title: &str, year: i64| json!({"tmdb_id":id,"title":title,"year":year});
    let add = |movies: Value, extra: Value| {
        let mut body = json!({"action":"add","revision":1,"root_folder_id":1,"quality_profile_id":2,
            "minimum_availability":"released","monitored":true,"tags":[3],"movies":movies});
        body.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        body
    };
    c.execute(
        "INSERT INTO root_folders(id,media_type,path) VALUES(4,'movies','/library')",
        (),
    )
    .await?;
    let movies = || h.scalar("SELECT count(*) FROM movies");
    let intents = || h.scalar("SELECT count(*) FROM collection_search_requests");
    let baseline = movies().await;

    // A selection from an older feed revision is refused before any write.
    let stale = add(json!([pick(505, "Trend", 2005)]), json!({"revision":0}));
    let (status, body) = h.call("POST", feed, Some(stale)).await;
    assert_eq!(
        (status, &body["error"]["code"]),
        (409, &json!("discovery_feed_changed"))
    );
    let exclude = json!({"action":"exclude","revision":0,"movies":[pick(506,"Popular",2006)]});
    assert_eq!(h.call("POST", feed, Some(exclude)).await.0, 409);
    // Search needs monitored movies; a request that cannot search is refused, not narrowed.
    let unmonitored = add(
        json!([pick(505, "Trend", 2005)]),
        json!({"monitored":false,"search_on_add":true}),
    );
    assert_eq!(h.call("POST", feed, Some(unmonitored)).await.0, 400);

    // Defaults are re-read under the writer lock: a tag or root removed after the preview fails
    // the whole batch rather than adding with other defaults.
    c.execute("DELETE FROM tags WHERE id=3", ()).await?;
    let batch = add(
        json!([pick(505, "Trend", 2005), pick(506, "Popular", 2006)]),
        json!({"search_on_add":true,"root_folder_id":4}),
    );
    assert_eq!(h.call("POST", feed, Some(batch.clone())).await.0, 400);
    c.execute(
        "INSERT INTO tags(id,media_type,label) VALUES(3,'movies','picked')",
        (),
    )
    .await?;
    c.execute("DELETE FROM root_folders WHERE id=4", ()).await?;
    assert_eq!(h.call("POST", feed, Some(batch.clone())).await.0, 404);
    c.execute(
        "INSERT INTO root_folders(id,media_type,path) VALUES(4,'movies','/library')",
        (),
    )
    .await?;
    // When both folder names of the second movie are taken, the first movie and both search
    // intents are rolled back too.
    c.execute(
        "INSERT INTO series(title,path) VALUES('Clash','/library/Popular (2006)'),('Clash','/library/Popular (2006) [tmdb-506]')",
        (),
    )
    .await?;
    assert_eq!(h.call("POST", feed, Some(batch.clone())).await.0, 409);
    assert_eq!((movies().await, intents().await), (baseline, 0));
    c.execute("DELETE FROM series WHERE title='Clash'", ())
        .await?;

    // Without search-on-add, nothing is queued; provenance is still recorded.
    h.peer.lock().unwrap()["movie"]["503"] = json!({"tmdbId":503,"title":"Twice","year":2003,"collection":{"tmdbId":950,"name":"Twice"}});
    let quiet = add(json!([pick(503, "Twice", 2003)]), json!({}));
    let (status, result) = h.call("POST", feed, Some(quiet)).await;
    assert_eq!(status, 200, "{result}");
    assert_eq!(result["searches"], json!([]));
    let quiet_id = result["added"][0].as_i64().unwrap();
    assert_eq!(
        h.scalar(&format!(
            "SELECT count(*) FROM metadata_refresh_commands WHERE movie_id={quiet_id}"
        ))
        .await,
        1
    );
    assert_eq!(intents().await, 0);
    let (_, item) = h
        .call("GET", &format!("/api/v1/movies/{quiet_id}"), None)
        .await;
    assert_eq!(item["tag_ids"], json!([3]));
    assert_eq!(item["path"], "/films/Twice (2003)");
    // The saved folder format names the folders of later additions (#452).
    c.execute("UPDATE naming_settings SET movie_folder_format='{Release Year} {Movie Title}',revision=revision+1 WHERE domain='movies'", ())
        .await?;

    // With search-on-add, each movie this commit added gets exactly one durable intent.
    let (status, result) = h.call("POST", feed, Some(batch.clone())).await;
    assert_eq!(status, 200, "{result}");
    assert_eq!(result["searches"], result["added"]);
    assert_eq!(result["added"].as_array().unwrap().len(), 2);
    assert_eq!(movies().await, baseline + 3);
    assert_eq!(
        h.scalar("SELECT count(*) FROM collection_search_requests WHERE status='pending' AND collection_id IS NULL AND refresh_command_id IS NULL").await,
        2
    );
    assert_eq!(
        h.scalar("SELECT count(*) FROM movie_discovery_additions WHERE search_on_add=1 AND feed_revision=1").await,
        2
    );
    // A lost acknowledgement replays the same batch: nothing is added or queued twice.
    let (status, replay) = h.call("POST", feed, Some(batch)).await;
    assert_eq!(
        (status, &replay["error"]["code"]),
        (409, &json!("discovery_changed"))
    );
    assert_eq!((movies().await, intents().await), (baseline + 3, 2));

    // Storage refuses a discovery intent that no discovery addition requested.
    assert!(
        c.execute(
            &format!("INSERT INTO collection_search_requests(movie_id,next_attempt_at,created_at) VALUES({quiet_id},0,0)"),
            (),
        )
        .await
        .is_err()
    );
    // The worker's admission picks the intents up; without a release key none becomes a search,
    // and the movie added without search-on-add is never searched.
    let driver =
        commands::start_driven_with_metadata(h.db.clone(), h.refresh.clone(), h.client.clone())
            .await
            .unwrap();
    // Discovery must fetch the collection even when no release search can run.
    let members = "SELECT count(*) FROM movie_collection_members m JOIN movie_collections c ON c.id=m.collection_id WHERE c.tmdb_id=950 AND c.graph_complete=1";
    for _ in 0..12 {
        driver.step().await.unwrap();
        if h.scalar(members).await == 2 {
            break;
        }
    }
    assert_eq!(h.scalar(members).await, 2);
    assert_eq!(h.scalar("SELECT count(*) FROM search_commands").await, 0);
    assert_eq!(
        h.scalar("SELECT count(*) FROM collection_search_requests WHERE status='pending' AND error_code='key_unavailable'").await,
        2
    );
    assert_eq!(
        h.scalar(&format!(
            "SELECT count(*) FROM collection_search_requests WHERE movie_id={quiet_id}"
        ))
        .await,
        0
    );

    // A list can hold a stand-in title without a year. The folder follows the catalog (#452).
    c.execute(
        &format!("INSERT INTO import_list_items(list_id,key,seq,tmdb_id,title,updated_at) VALUES('{LIST}','tmdb:507',9,507,'TMDb 507',1)"),
        (),
    )
    .await?;
    let page = h.get(&format!("{feed}?q=TMDb%20507")).await;
    assert_eq!(page["items"][0]["folder_final"], false, "{page}");
    let listed = add(
        json!([{"tmdb_id":507,"title":"TMDb 507","year":null}]),
        json!({}),
    );
    let before = movies().await;
    let (status, unknown) = h.call("POST", feed, Some(listed.clone())).await;
    assert_eq!(
        (status, &unknown["error"]["code"]),
        (422, &json!("discovery_movie_unknown"))
    );
    assert_eq!(movies().await, before);
    h.peer.lock().unwrap()["known"]["507"] = film(507, "Real: Name", 2007);
    let (status, result) = h.call("POST", feed, Some(listed)).await;
    assert_eq!(status, 200, "{result}");
    let (_, item) = h
        .call(
            "GET",
            &format!("/api/v1/movies/{}", result["added"][0]),
            None,
        )
        .await;
    assert_eq!(item["path"], "/films/2007 Real Name");
    Ok(())
}

#[tokio::test]
async fn an_interrupted_refresh_recovers_without_a_partial_snapshot() -> Result<(), Error> {
    let h = harness().await?;
    seed(&h).await?;
    h.refresh_feed("succeeded").await;
    let c = h.db.connect().await?;
    let before = h.get("/api/v1/movies/discover?sort=title").await;
    assert_eq!(before["feed"]["revision"], 1);
    h.peer.lock().unwrap()["trending"] =
        json!([film(501, "Shared", 2001), film(507, "Newer", 2007)]);
    // The snapshot write fails after the sources were fetched, as a crash before commit would.
    c.execute_batch(
        "CREATE TABLE interrupt_once(n INTEGER); INSERT INTO interrupt_once VALUES(1);
         CREATE TRIGGER interrupt_snapshot BEFORE INSERT ON movie_discovery_candidates
         WHEN EXISTS(SELECT 1 FROM interrupt_once) BEGIN SELECT RAISE(ABORT,'interrupted'); END;",
    )
    .await?;
    let (status, queued) = h
        .call(
            "POST",
            "/api/v1/movies/discover/refresh-commands",
            Some(json!({})),
        )
        .await;
    assert_eq!(status, 202, "{queued}");
    let path = format!(
        "/api/v1/movies/discover/refresh-commands/{}",
        queued["id"].as_str().unwrap()
    );
    let driver =
        commands::start_driven_with_metadata(h.db.clone(), h.refresh.clone(), h.client.clone())
            .await
            .unwrap();
    // Scheduled maintenance can win the shared claim first; the failed iteration recovers itself.
    let mut interrupted = Value::Null;
    for _ in 0..8 {
        let _ = driver.step().await;
        interrupted = h.get(&path).await;
        if interrupted["attempts"] == 1 {
            break;
        }
    }
    assert_eq!(interrupted["status"], "queued", "{interrupted}");
    assert_eq!(interrupted["attempts"], 1);
    // Nothing of the interrupted run is visible: same revision, same candidates.
    let during = h.get("/api/v1/movies/discover?sort=title").await;
    assert_eq!(during["feed"]["revision"], 1);
    assert_eq!(during["items"], before["items"]);
    assert_eq!(during["feed"]["refresh"]["status"], "queued");

    c.execute("DELETE FROM interrupt_once", ()).await?;
    let mut done = Value::Null;
    for _ in 0..8 {
        driver.step().await.unwrap();
        done = h.get(&path).await;
        if done["status"] == "succeeded" {
            break;
        }
    }
    assert_eq!(done["status"], "succeeded", "{done}");
    assert_eq!(done["attempts"], 2);
    let after = h.get("/api/v1/movies/discover?sort=title").await;
    assert_eq!(after["feed"]["revision"], 2);
    assert!(after["feed"]["refresh"].is_null());
    assert_eq!(H::ids(&after), [502, 507, 504, 506, 501, 505, 503]);
    assert_eq!(
        h.scalar("SELECT count(*)-count(DISTINCT tmdb_id) FROM movie_discovery_candidates")
            .await,
        0
    );
    assert_eq!(
        h.scalar(
            "SELECT count(*) FROM discovery_refresh_commands WHERE status IN ('queued','running')"
        )
        .await,
        0
    );
    // A day-old snapshot is refreshed automatically (once per day, even after an outage).
    driver.step().await.unwrap();
    let automatic = "SELECT count(*) FROM discovery_refresh_commands WHERE origin='automatic'";
    assert_eq!(h.scalar(automatic).await, 0);
    c.execute_batch(
        "UPDATE movie_discovery_feed SET refreshed_at=refreshed_at-86400;
         UPDATE discovery_refresh_commands SET created_at=created_at-86400,started_at=started_at-86400,completed_at=completed_at-86400;",
    )
    .await?;
    driver.step().await.unwrap();
    assert_eq!(h.scalar(automatic).await, 1);

    // Review thread 13: a refresh that recovery fails as interrupted is pruned like any settled
    // run, so the terminal history stays bounded.
    c.execute_batch(
        "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<25)
         INSERT INTO discovery_refresh_commands(id,name,origin,status,attempts,next_attempt_at,created_at,started_at,completed_at)
         SELECT printf('00000000-0000-0000-0000-%012d',i),'refresh_discovery','manual','succeeded',1,i,i,i,i FROM n;
         INSERT INTO interrupt_once VALUES(1);",
    )
    .await?;
    let terminal =
        "SELECT count(*) FROM discovery_refresh_commands WHERE status IN ('succeeded','failed')";
    assert!(h.scalar(terminal).await > 20);
    let (status, queued) = h
        .call(
            "POST",
            "/api/v1/movies/discover/refresh-commands",
            Some(json!({})),
        )
        .await;
    assert_eq!(status, 202, "{queued}");
    let mut gave_up = Value::Null;
    for _ in 0..16 {
        let _ = driver.step().await;
        gave_up = h
            .get("/api/v1/movies/discover/refresh-commands?limit=1")
            .await;
        if h.scalar(
            "SELECT count(*) FROM discovery_refresh_commands WHERE error_code='interrupted'",
        )
        .await
            == 1
        {
            break;
        }
    }
    assert_eq!(
        h.scalar("SELECT count(*) FROM discovery_refresh_commands WHERE error_code='interrupted' AND attempts=3")
            .await,
        1,
        "{gave_up}"
    );
    assert_eq!(h.scalar(terminal).await, 20);
    Ok(())
}

#[tokio::test]
async fn title_sort_ignores_leading_articles() -> Result<(), Error> {
    let h = harness().await?;
    seed(&h).await?;
    let c = h.db.connect().await?;
    c.execute_batch(&format!(
        "INSERT INTO import_list_items(list_id,key,seq,tmdb_id,title,year,updated_at) VALUES
           ('{LIST}','tmdb:601',601,601,'The Aardvark',2010,1),
           ('{LIST}','tmdb:602',602,602,'A Zebra',2010,1);"
    ))
    .await?;
    let ids = H::ids(&h.get("/api/v1/movies/discover?sort=title").await);
    assert_eq!(
        (ids.first(), ids.last()),
        (Some(&601), Some(&602)),
        "{ids:?}"
    );
    Ok(())
}

#[tokio::test]
async fn discovery_extended_sorts_custom_filters_and_rich_fields() -> Result<(), Error> {
    let h = harness().await?;
    let recent_cinema = (chrono::Utc::now() - chrono::Duration::days(30))
        .format("%Y-%m-%dT00:00:00Z")
        .to_string();
    let older_cinema = "2021-03-10T00:00:00Z";
    let older_digital = "2021-06-15T00:00:00Z";
    let newer_cinema = (chrono::Utc::now() - chrono::Duration::days(10))
        .format("%Y-%m-%dT00:00:00Z")
        .to_string();
    let newer_digital = (chrono::Utc::now() - chrono::Duration::days(2))
        .format("%Y-%m-%dT00:00:00Z")
        .to_string();
    // Producer-to-query path: populate rich facts strictly through candidate refresh (no movie_metadata insert).
    h.peer.lock().unwrap()["popular"] = json!([
        {
            "tmdbId": 702,
            "title": "Beta Short",
            "year": 2021,
            "overview": "Second film.",
            "runtime": 85,
            "inCinema": older_cinema,
            "digitalRelease": older_digital,
            "certification": "R",
            "studio": "Neon",
            "genres": ["Comedy"],
            "movieRatings": {
                "rottenTomatoes": { "value": 40.0, "count": 50, "type": "critic" }
            }
        },
        {
            "tmdbId": 701,
            "title": "Alpha Cinema",
            "year": 2024,
            "overview": "First film.",
            "runtime": 140,
            "inCinema": recent_cinema,
            "certification": "PG-13",
            "studio": "A24",
            "genres": ["Drama", "Sci-Fi"],
            "movieRatings": {
                "metacritic": { "value": 40.0, "count": 10, "type": "critic" },
                "tmdb": { "value": 8.5, "count": 500, "type": "user" }
            }
        },
        {
            "tmdbId": 703,
            "title": "Gamma Epic",
            "year": 2025,
            "overview": "Third film.",
            "runtime": 170,
            "inCinema": newer_cinema,
            "digitalRelease": newer_digital,
            "certification": "PG-13",
            "studio": "WB",
            "genres": ["Sci-Fi"],
            "movieRatings": {
                "rottenTomatoes": { "value": 91.0, "count": 200, "type": "critic" }
            }
        },
        {
            "tmdbId": 704,
            "title": "Delta Low Meta",
            "year": 2023,
            "overview": "Low metacritic score.",
            "runtime": 110,
            "inCinema": older_cinema,
            "digitalRelease": older_digital,
            "certification": "PG-13",
            "studio": "Indie",
            "genres": ["Sci-Fi"],
            "movieRatings": {
                "metacritic": { "value": 8.0, "count": 12, "type": "critic" }
            }
        }
    ]);

    let run = h.refresh_feed("succeeded").await;
    assert_eq!(run["popular"], 4, "{run}");
    assert_eq!(
        h.scalar("SELECT count(*) FROM movies").await,
        0,
        "discovery refresh must not add library movies"
    );
    assert_eq!(
        h.scalar("SELECT count(*) FROM movie_metadata WHERE tmdb_id IN (701,702,703,704)")
            .await,
        0,
        "candidate metadata stays scoped to movie_discovery_candidates"
    );

    let by_pop = h
        .get("/api/v1/movies/discover?sort=popularity&min_year=2020")
        .await;
    assert_eq!(H::ids(&by_pop), [702, 701, 703, 704], "{by_pop}");
    assert_eq!(by_pop["items"][0]["studio"], "Neon");
    assert_eq!(by_pop["items"][0]["runtime"], 85);

    // Ratings normalize to 0-10: Gamma (RT 91 -> 9.1) > Alpha (TMDB 8.5 over Metacritic 40) > Beta (RT 40 -> 4.0) > Delta (Metacritic 8 -> 0.8).
    let by_rating = h
        .get("/api/v1/movies/discover?sort=rating&min_year=2020")
        .await;
    assert_eq!(H::ids(&by_rating), [703, 701, 702, 704], "{by_rating}");
    assert_eq!(by_rating["items"][0]["rating"], 9.1);
    assert_eq!(by_rating["items"][1]["rating"], 8.5);
    assert_eq!(by_rating["items"][2]["rating"], 4.0);
    assert_eq!(by_rating["items"][3]["rating"], 0.8);
    assert_eq!(by_rating["items"][0]["overview"], "Third film.");
    assert_eq!(by_rating["items"][0]["genres"], json!(["Sci-Fi"]));

    // min_rating=7.0 excludes RT 40 (4.0) and Metacritic 8 (0.8), keeping only Gamma (9.1) and Alpha (8.5).
    let high_rated = h
        .get("/api/v1/movies/discover?min_rating=7.0&sort=rating")
        .await;
    assert_eq!(H::ids(&high_rated), [703, 701], "{high_rated}");

    let by_cinemas = h
        .get("/api/v1/movies/discover?sort=in_cinemas&min_year=2020")
        .await;
    assert_eq!(H::ids(&by_cinemas)[..2], [703, 701], "{by_cinemas}");

    let by_runtime_asc = h
        .get("/api/v1/movies/discover?sort=runtime&descending=false&min_year=2020")
        .await;
    assert_eq!(
        H::ids(&by_runtime_asc),
        [702, 704, 701, 703],
        "{by_runtime_asc}"
    );

    let filtered = h
        .get("/api/v1/movies/discover?min_rating=8.0&min_runtime=100&genre=Sci-Fi&certification=PG-13&status=in_cinemas")
        .await;
    assert_eq!(H::ids(&filtered), [701], "{filtered}");

    // Changing certification country invalidates stale US certifications, and explicitly empty
    // ratings (`[]`) clear previously cached scores instead of keeping stale values.
    {
        let c = h.db.connect().await?;
        c.execute(
            "UPDATE movie_certification_settings SET country='gb' WHERE id=1",
            (),
        )
        .await?;
    }
    h.peer.lock().unwrap()["popular"] = json!([
        {
            "tmdbId": 701,
            "title": "Alpha Cinema",
            "year": 2024,
            "certifications": [{"country": "US", "certification": "PG-13"}],
            "genres": [],
            "movieRatings": {}
        }
    ]);
    let run2 = h.refresh_feed("succeeded").await;
    assert_eq!(run2["popular"], 1, "{run2}");
    let after_change = h.get("/api/v1/movies/discover?q=Alpha").await;
    assert_eq!(H::ids(&after_change), [701], "{after_change}");
    // An explicit empty list replaces the cached genre and removes its filter match.
    // The API hides empty genre lists, so check the persisted replacement separately.
    assert!(after_change["items"][0]["genres"].is_null());
    let stored =
        h.db.connect()
            .await?
            .query(
                "SELECT genres_json FROM movie_discovery_candidates WHERE tmdb_id=701",
                (),
            )
            .await?
            .next()
            .await?
            .unwrap()
            .get::<String>(0)?;
    assert_eq!(stored, "[]");
    assert!(H::ids(&h.get("/api/v1/movies/discover?q=Alpha&genre=Sci-Fi").await).is_empty());
    assert!(
        after_change["items"][0]["certification"].is_null(),
        "stale US certification must not survive switch to GB: {after_change}"
    );
    assert!(
        after_change["items"][0]["rating"].is_null(),
        "explicitly empty ratings must clear previous score: {after_change}"
    );
    assert_eq!(
        H::ids(&h.get("/api/v1/movies/discover?certification=PG-13").await),
        Vec::<i64>::new()
    );
    assert_eq!(
        H::ids(&h.get("/api/v1/movies/discover?min_rating=7.0").await),
        Vec::<i64>::new()
    );

    assert_eq!(
        h.call("GET", "/api/v1/movies/discover?status=bogus", None)
            .await
            .0,
        400
    );
    assert_eq!(
        h.call("GET", "/api/v1/movies/discover?min_rating=15", None)
            .await
            .0,
        400
    );
    Ok(())
}
