//! Wanted missing/cutoff lists and Wanted search admission over a real owned HTTP server.
//! Library rows are seeded in SQL (no metadata provider); profiles, providers and every
//! search command are created through the production HTTP routes. Only the last-search
//! producer test starts the command worker, and its indexer is an owned 127.0.0.1 peer that
//! answers 404 (a caught, classified indexer failure); no other test makes a provider request.
use hrrdarr::{db::Database, providers};
use serde_json::{Value, json};
use std::{path::PathBuf, sync::Arc, time::Duration};

struct Scratch(PathBuf);
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
struct Server(tokio::task::JoinHandle<()>);
impl Drop for Server {
    fn drop(&mut self) {
        self.0.abort();
    }
}
async fn serve(app: axum::Router) -> (String, Server) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    (
        base,
        Server(tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap()
        })),
    )
}
async fn request(base: &str, method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(20))
        .build()
        .unwrap();
    let mut builder = client.request(method.parse().unwrap(), format!("{base}{path}"));
    if let Some(body) = body {
        builder = builder
            .header("content-type", "application/json")
            .body(body.to_string());
    }
    let response = builder.send().await.unwrap();
    let status = response.status().as_u16();
    let text = response.text().await.unwrap();
    (
        status,
        if text.is_empty() {
            Value::Null
        } else {
            serde_json::from_str(&text).unwrap_or_else(|_| panic!("{status} {text}"))
        },
    )
}
async fn get(base: &str, path: &str) -> Value {
    let (status, body) = request(base, "GET", path, None).await;
    assert_eq!(status, 200, "{path}: {body}");
    body
}
fn ids(page: &Value) -> Vec<i64> {
    page["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["target"]["id"].as_i64().unwrap())
        .collect()
}
fn targets(page: &Value, kind: &str) -> bool {
    page["items"]
        .as_array()
        .unwrap()
        .iter()
        .all(|item| item["target"]["media_type"] == kind)
}
struct App {
    base: String,
    db: Arc<Database>,
    client: providers::RefreshClient,
    _server: Server,
    _remote: Server,
    remote: String,
    _scratch: Scratch,
}
async fn app() -> App {
    let scratch =
        Scratch(std::env::temp_dir().join(format!("hrrdarr-wanted-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir(&scratch.0).unwrap();
    let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
    let key = Arc::new(providers::CredentialKey::from_hex(&"21".repeat(32)).unwrap());
    let (router, client) = providers::router_with_refresh(db.clone(), Some(key));
    let (base, server) = serve(
        router
            .merge(hrrdarr::commands::router(db.clone()))
            .merge(hrrdarr::search::router(db.clone(), client.clone()))
            .merge(hrrdarr::wanted::router(db.clone(), client.clone()))
            .merge(hrrdarr::quality_profiles::router(db.clone()))
            .merge(hrrdarr::episodes::router(db.clone()))
            .merge(hrrdarr::media_files::router(db.clone())),
    )
    .await;
    // Owned peer that is never expected to be contacted (no worker is started).
    let (remote, remote_server) = serve(axum::Router::new()).await;
    App {
        base,
        db,
        client,
        _server: server,
        _remote: remote_server,
        remote,
        _scratch: scratch,
    }
}
async fn profile(base: &str, media: &str, name: &str, upgrade: bool, cutoff: Value) -> i64 {
    let leaf = |id: i64, allowed: bool| json!({"kind":"quality","quality_id":id,"allowed":allowed});
    let (status, body) = request(
        base,
        "POST",
        &format!("/api/v1/{media}/quality-profiles"),
        Some(json!({
            "name": name,
            "items": [
                leaf(1, false),
                leaf(4, true),
                {"kind":"group","name":"WEB 1080p","allowed":true,"items":[{"quality_id":3,"allowed":true},{"quality_id":15,"allowed":true}]},
                leaf(7, true),
            ],
            "policy": {"upgrade_allowed":upgrade,"cutoff":cutoff,"min_format_score":0,"cutoff_format_score":100,"min_upgrade_format_score":1,"language_id":if media=="tv"{Value::Null}else{json!(-1)},"format_items":[]}
        })),
    )
    .await;
    assert_eq!(status, 201, "{body}");
    body["id"].as_i64().unwrap()
}
fn ago(seconds: i64) -> String {
    (chrono::Utc::now() - chrono::Duration::seconds(seconds))
        .format("%Y-%m-%d %H:%M:%S")
        .to_string()
}
/// Episode and movie IDs deliberately collide (1..9); typed targets keep them apart.
async fn seed(app: &App) {
    let grouped = profile(
        &app.base,
        "tv",
        "Grouped",
        true,
        json!({"kind":"group","position":2}),
    )
    .await;
    let first_allowed = profile(
        &app.base,
        "tv",
        "No upgrades",
        false,
        json!({"kind":"quality","quality_id":7}),
    )
    .await;
    let movie_profile = profile(
        &app.base,
        "movies",
        "Grouped",
        true,
        json!({"kind":"group","position":2}),
    )
    .await;
    let c = app.db.connect().await.unwrap();
    c.execute_batch(&format!(
        "INSERT INTO series(id,tvdb_id,title,path,monitored,runtime) VALUES
          (1,101,'Harbor','/owned/harbor',1,30),(2,102,'anchor','/owned/anchor',0,30),
          (3,103,'Delta','/owned/delta',1,NULL),(4,104,'Echo Daily','/owned/echo',1,60);
         INSERT INTO seasons(series_id,number,monitored) VALUES(1,0,1),(1,1,1),(1,2,0),(2,1,1),(3,1,1),(4,1,1);
         INSERT INTO library_settings(media_type,series_id,quality_profile_id,series_type,use_scene_numbering) VALUES
          ('tv',1,{grouped},'standard',0),('tv',2,{grouped},'standard',0),('tv',3,{first_allowed},'anime',0),('tv',4,{first_allowed},'daily',0);
         INSERT INTO episode_files(id,series_id,path) VALUES(1,1,'/owned/harbor/s01e02e03.mkv'),(2,1,'/owned/harbor/s00e02.mkv'),
          (3,1,'/owned/harbor/s01e06.mkv'),(4,1,'/owned/harbor/s01e07.mkv'),(5,1,'/owned/harbor/s02e01.mkv'),
          (6,4,'/owned/echo/e1.mkv'),(7,4,'/owned/echo/e2.mkv'),(8,1,'/owned/harbor/s01e08.mkv'),(9,1,'/owned/harbor/s02e02.mkv');
         INSERT INTO file_metadata(media_type,episode_file_id,quality_id) VALUES('tv',1,4),('tv',2,1),('tv',3,15),('tv',4,7),('tv',5,1),('tv',6,4),('tv',7,1),('tv',8,9);
         INSERT INTO episodes(id,series_id,season,number,title,monitored,air_date_utc,episode_file_id,absolute_episode_number) VALUES
          (1,1,1,1,'Pilot',1,'2020-01-01T00:00:00Z',NULL,1),
          (2,1,1,2,'Shared A',1,'2020-01-08T00:00:00Z',1,2),
          (3,1,1,3,'Shared B',1,'2020-01-08T00:00:00Z',1,3),
          (4,1,1,4,'Future',1,'2099-01-01T00:00:00Z',NULL,4),
          (5,1,0,1,'Special aired',1,'2019-06-01T00:00:00Z',NULL,NULL),
          (6,1,0,2,'Special low file',1,'2019-06-02T00:00:00Z',2,NULL),
          (7,1,1,5,'Unmonitored episode',0,'2020-02-01T00:00:00Z',NULL,5),
          (8,2,1,1,'Unmonitored series',1,'2020-01-01T00:00:00Z',NULL,1),
          (9,3,1,1,'Unknown runtime',1,'2020-01-01T00:00:00Z',NULL,1),
          (10,3,1,2,'Unknown air',1,NULL,NULL,2),
          (11,1,1,6,'Grouped equal',1,'2020-01-09T00:00:00Z',3,6),
          (12,1,1,7,'Above cutoff',1,'2020-01-10T00:00:00Z',4,7),
          (13,1,2,1,'Disallowed lower',1,NULL,5,8),
          (14,4,1,1,'Daily first allowed',1,'2021-01-01T00:00:00Z',6,NULL),
          (15,4,1,2,'Daily below',1,'2021-01-02T00:00:00Z',7,NULL),
          (16,1,1,8,'Unknown profile quality',1,'2020-01-11T00:00:00Z',8,9),
          (17,1,1,9,'Airing now',1,'{airing}',NULL,10),
          (18,1,1,10,'Just ended',1,'{ended}',NULL,11),
          (19,1,2,2,'No file metadata',1,'2020-03-02T00:00:00Z',9,12);
         INSERT INTO movie_metadata(id,tmdb_id,title,year,in_cinemas,digital_release) VALUES
          (1,201,'Alpha',2020,'2020-01-01 00:00:00','2020-06-01 00:00:00'),(2,202,'Bravo',2099,NULL,'2099-06-01 00:00:00'),
          (3,203,'Charlie',NULL,NULL,NULL),(4,204,'delta',2019,NULL,'2019-06-01 00:00:00'),(5,205,'Echo',2018,NULL,NULL),
          (6,206,'Foxtrot',2018,NULL,NULL),(7,207,'Golf',2018,NULL,NULL),(8,208,'Hotel',2018,NULL,NULL),(9,209,'India',2017,NULL,NULL),
          (10,210,'Orphan catalog',2015,NULL,NULL);
         INSERT INTO movies(id,metadata_id,path,monitored) VALUES(1,1,'/owned/m1',1),(2,2,'/owned/m2',1),(3,3,'/owned/m3',1),(4,4,'/owned/m4',0),
          (5,5,'/owned/m5',1),(6,6,'/owned/m6',1),(7,7,'/owned/m7',1),(8,8,'/owned/m8',1),(9,9,'/owned/m9',1);
         INSERT INTO library_settings(media_type,movie_id,quality_profile_id,minimum_availability)
          SELECT 'movies',id,{movie_profile},'released' FROM movies;
         INSERT INTO movie_files(id,movie_id,path) VALUES(5,5,'/owned/m5/f.mkv'),(6,6,'/owned/m6/f.mkv'),(7,7,'/owned/m7/f.mkv'),(8,8,'/owned/m8/f.mkv'),(9,9,'/owned/m9/f.mkv');
         INSERT INTO file_metadata(media_type,movie_file_id,quality_id) VALUES('movies',5,4),('movies',6,15),('movies',7,7),('movies',8,1),('movies',9,9);
         INSERT INTO release_delay_policies VALUES('tv',0,0,0),('movies',0,0,0);",
        // Air end = air time + 30 runtime minutes: one minute in the future vs one minute past.
        airing = ago(29 * 60),
        ended = ago(31 * 60),
    ))
    .await
    .unwrap();
}
async fn data_version(c: &libsql::Connection) -> i64 {
    c.query("PRAGMA data_version", ())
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
async fn missing_and_cutoff_lists_classify_both_domains_without_writes() {
    let app = app().await;
    seed(&app).await;
    let base = &app.base;
    let observer = app.db.connect().await.unwrap();

    // TV file 6 uses the first allowed quality, movie file 6 meets its grouped cutoff.
    // File 8 is unranked for TV but below cutoff for movies.
    for (domain, expected) in [
        ("tv", json!([true, false, true, null, null])),
        ("movies", json!([true, false, false, true, null])),
    ] {
        let page = get(base, &format!("/api/v1/{domain}/files?file_ids=5,6,7,8,9")).await;
        let flags: Vec<_> = page["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|file| &file["quality_cutoff_not_met"])
            .collect();
        assert_eq!(json!(flags), expected, "{domain}");
        let detail = get(base, &format!("/api/v1/{domain}/files/8")).await;
        assert_eq!(detail["quality_cutoff_not_met"], expected[3]);
    }

    // TV missing: episode AND series monitored, aired end (air + series runtime) <= now,
    // specials included, future/in-progress/unknown excluded and counted.
    let missing = get(base, "/api/v1/tv/wanted/missing").await;
    assert_eq!(ids(&missing), [5, 1, 18], "{missing}");
    assert!(targets(&missing, "episode"));
    assert_eq!(
        (missing["total"].as_i64(), missing["limit"].as_i64()),
        (Some(3), Some(50))
    );
    assert_eq!(missing["sort"], "air_date");
    assert_eq!(missing["direction"], "asc");
    assert_eq!(missing["diagnostics"]["unknown_air_date"], 1, "{missing}");
    assert_eq!(missing["diagnostics"]["unknown_series_runtime"], 1);
    assert!(missing["diagnostics"]["unknown_year"].is_null());
    let pilot = &missing["items"][1];
    assert_eq!(pilot["series_title"], "Harbor");
    assert_eq!(pilot["effective_monitored"], true);
    assert!(pilot["file"].is_null() && pilot["cutoff"].is_null());
    assert_eq!(
        pilot["aired_end_at"], 1577838600,
        "2020-01-01T00:00Z + 30 minutes"
    );
    let unmonitored = get(base, "/api/v1/tv/wanted/missing?monitored=unmonitored").await;
    assert_eq!(
        ids(&unmonitored),
        [8, 7],
        "episode-or-series unmonitored partition"
    );
    assert_eq!(unmonitored["items"][0]["series_monitored"], false);
    assert_eq!(unmonitored["items"][0]["effective_monitored"], false);
    assert_eq!(
        ids(&get(base, "/api/v1/tv/wanted/missing?monitored=all").await),
        [5, 1, 8, 7, 18]
    );

    // TV cutoff: grouped qualities equal, disallowed lower below, upgrade-disabled profiles use
    // the first allowed item, specials excluded, a shared file yields one row per episode.
    let cutoff = get(base, "/api/v1/tv/wanted/cutoff").await;
    assert_eq!(
        ids(&cutoff),
        [2, 3, 15, 13],
        "null air date sorts last: {cutoff}"
    );
    assert_eq!(cutoff["diagnostics"]["unknown_cutoff"], 2, "{cutoff}");
    assert_eq!(cutoff["items"][0]["file"]["id"], 1);
    assert_eq!(cutoff["items"][1]["file"]["id"], 1);
    assert_eq!(cutoff["items"][0]["file"]["quality_id"], 4);
    assert_eq!(cutoff["items"][0]["cutoff"]["quality_rank"], 1);
    assert_eq!(cutoff["items"][0]["cutoff"]["threshold_rank"], 2);
    assert_eq!(cutoff["items"][0]["cutoff"]["basis"], "configured_cutoff");
    assert_eq!(cutoff["items"][2]["cutoff"]["basis"], "first_allowed");
    assert_eq!(cutoff["items"][2]["series_type"], "daily");
    assert_eq!(
        ids(&get(base, "/api/v1/tv/wanted/cutoff?direction=desc").await),
        [15, 2, 3, 13],
        "descending keeps nulls last and stable ascending ties"
    );
    assert_eq!(
        ids(&get(base, "/api/v1/tv/wanted/cutoff?sort=quality").await),
        [13, 15, 2, 3]
    );
    assert_eq!(
        ids(&get(
            base,
            "/api/v1/tv/wanted/cutoff?sort=series_title&direction=desc"
        )
        .await),
        [2, 3, 13, 15],
        "Harbor > Echo Daily case-insensitively; season/number ties"
    );
    assert_eq!(
        get(base, "/api/v1/tv/wanted/cutoff?monitored=unmonitored").await["total"],
        0
    );

    // Pagination is over every matching row; an offset past the end keeps the total.
    let first = get(base, "/api/v1/tv/wanted/missing?limit=2").await;
    assert_eq!(
        (ids(&first), first["total"].as_i64()),
        (vec![5, 1], Some(3))
    );
    let second = get(base, "/api/v1/tv/wanted/missing?limit=2&offset=2").await;
    assert_eq!(
        (ids(&second), second["offset"].as_i64()),
        (vec![18], Some(2))
    );
    let past = get(base, "/api/v1/tv/wanted/missing?limit=2&offset=10").await;
    assert_eq!((ids(&past), past["total"].as_i64()), (vec![], Some(3)));

    // Movies missing: library membership, no file, positive year; unreleased movies stay
    // listed by default and carry the background availability fact.
    let movies = get(base, "/api/v1/movies/wanted/missing").await;
    assert_eq!(ids(&movies), [1, 2], "{movies}");
    assert!(targets(&movies, "movie"));
    assert_eq!(movies["sort"], "title");
    assert_eq!(movies["items"][0]["availability"], "available");
    assert_eq!(movies["items"][1]["availability"], "unavailable");
    assert_eq!(movies["items"][1]["minimum_availability"], "released");
    assert_eq!(movies["diagnostics"]["unknown_year"], 1);
    assert!(movies["diagnostics"]["unknown_air_date"].is_null());
    assert_eq!(
        ids(&get(base, "/api/v1/movies/wanted/missing?availability=available").await),
        [1]
    );
    let unavailable = get(
        base,
        "/api/v1/movies/wanted/missing?availability=unavailable",
    )
    .await;
    assert_eq!(
        (ids(&unavailable), unavailable["total"].as_i64()),
        (vec![2], Some(1))
    );
    assert_eq!(
        ids(&get(base, "/api/v1/movies/wanted/missing?monitored=unmonitored").await),
        [4]
    );
    assert_eq!(
        ids(&get(
            base,
            "/api/v1/movies/wanted/missing?monitored=all&sort=year&direction=desc"
        )
        .await),
        [2, 1, 4]
    );
    assert_eq!(
        ids(&get(
            base,
            "/api/v1/movies/wanted/missing?monitored=all&sort=digital_release"
        )
        .await),
        [4, 1, 2]
    );
    assert_eq!(
        ids(&get(
            base,
            "/api/v1/movies/wanted/missing?monitored=all&sort=in_cinemas&direction=desc"
        )
        .await),
        [1, 2, 4],
        "unknown cinema dates stay last, ordered by movie id"
    );

    // Movies cutoff: same quality-only threshold; custom-format score never joins membership.
    let movie_cutoff = get(base, "/api/v1/movies/wanted/cutoff?sort=year").await;
    assert_eq!(ids(&movie_cutoff), [5, 8], "year ties order by movie id");
    assert_eq!(movie_cutoff["diagnostics"]["unknown_cutoff"], 1);
    assert_eq!(movie_cutoff["items"][1]["file"]["quality_id"], 1);
    assert_eq!(movie_cutoff["items"][0]["cutoff"]["threshold_rank"], 2);

    // Without a saved adjustment each movie is still rated by its own minimum availability (#337).
    observer
        .execute(
            "DELETE FROM release_delay_policies WHERE media_type='movies'",
            (),
        )
        .await
        .unwrap();
    let unsaved = get(base, "/api/v1/movies/wanted/missing").await;
    assert_eq!(unsaved["items"], movies["items"]);
    assert_eq!(
        ids(&get(base, "/api/v1/movies/wanted/missing?availability=available").await),
        [1] // Movie 2 has not reached its minimum availability even without a saved adjustment.
    );
    observer
        .execute(
            "INSERT INTO release_delay_policies VALUES('movies',0,0,0)",
            (),
        )
        .await
        .unwrap();
    let before = data_version(&observer).await;
    for path in [
        "/api/v1/tv/wanted/missing",
        "/api/v1/tv/wanted/cutoff",
        "/api/v1/movies/wanted/missing?availability=available",
        "/api/v1/movies/wanted/cutoff",
    ] {
        get(base, path).await;
    }
    assert_eq!(
        data_version(&observer).await,
        before,
        "GET never commits a write from any connection"
    );

    // An actual monitoring write moves the episode between partitions.
    let (status, body) = request(
        base,
        "PUT",
        "/api/v1/episodes/1",
        Some(json!({"monitored":false})),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(ids(&get(base, "/api/v1/tv/wanted/missing").await), [5, 18]);
    assert_eq!(
        ids(&get(base, "/api/v1/tv/wanted/missing?monitored=unmonitored").await),
        [1, 8, 7]
    );
}

#[tokio::test]
async fn invalid_queries_are_rejected_with_static_errors() {
    let app = app().await;
    for path in [
        "/api/v1/tv/wanted/missing?limit=1&limit=2",
        "/api/v1/tv/wanted/missing?limit=0",
        "/api/v1/tv/wanted/missing?limit=101",
        "/api/v1/tv/wanted/missing?offset=-1",
        "/api/v1/tv/wanted/missing?offset=2147483648",
        "/api/v1/tv/wanted/missing?offset=100001",
        "/api/v1/tv/wanted/missing?page=1",
        "/api/v1/tv/wanted/missing?monitored=",
        "/api/v1/tv/wanted/missing?monitored=true",
        "/api/v1/tv/wanted/missing?sort=title",
        "/api/v1/tv/wanted/missing?sort=quality",
        "/api/v1/tv/wanted/missing?availability=available",
        "/api/v1/tv/wanted/cutoff?direction=up",
        "/api/v1/movies/wanted/missing?sort=air_date",
        "/api/v1/movies/wanted/cutoff?availability=available",
        "/api/v1/movies/wanted/missing?include_specials=true",
    ] {
        let (status, body) = request(&app.base, "GET", path, None).await;
        assert_eq!(status, 400, "{path}: {body}");
        assert_eq!(body["error"]["code"], "invalid_wanted_query", "{path}");
        assert!(
            body["error"]["message"]
                .as_str()
                .is_some_and(|m| !m.contains("SELECT"))
        );
    }
    let long = format!(
        "/api/v1/movies/wanted/missing?monitored=all&x={}",
        "a".repeat(4200)
    );
    let (status, body) = request(&app.base, "GET", &long, None).await;
    assert_eq!(
        (status, &body["error"]["code"]),
        (400, &json!("invalid_wanted_query"))
    );
    let (status, _) = request(&app.base, "GET", "/api/v1/books/wanted/missing", None).await;
    assert_eq!(status, 404);
}

async fn providers(app: &App) -> (Value, Value) {
    let mut values = Vec::new();
    for settings in [
        json!({"implementation":"torznab","endpoint":app.remote,"tv":{"categories":[5030],"anime_categories":[]},"movies":{"categories":[2030]}}),
        json!({"implementation":"qbittorrent","endpoint":app.remote,"tv":{"category":"tv","imported_category":null,"recent_priority":0,"older_priority":0},"movies":{"category":"movies","imported_category":null,"recent_priority":0,"older_priority":0}}),
    ] {
        let (code, value) = request(
            &app.base,
            "POST",
            "/api/v1/providers",
            Some(json!({"name":"owned","enabled":true,"priority":1,"settings":settings})),
        )
        .await;
        assert_eq!(code, 201, "{value}");
        values.push(value)
    }
    (values.remove(0), values.remove(0))
}
fn search_body(
    request_id: &str,
    kind: &str,
    selection: Value,
    indexer: &Value,
    client: &Value,
) -> Value {
    json!({"request_id":request_id,"kind":kind,"selection":selection,"indexer_id":indexer["id"],"indexer_revision":indexer["revision"],"client_selection":{"kind":"explicit","provider_id":client["id"],"provider_revision":client["revision"]},"priority":"normal"})
}
async fn search_rows(c: &libsql::Connection) -> i64 {
    c.query("SELECT count(*) FROM search_commands", ())
        .await
        .unwrap()
        .next()
        .await
        .unwrap()
        .unwrap()
        .get(0)
        .unwrap()
}
fn command_targets(receipt: &Value) -> Vec<(String, i64)> {
    receipt["commands"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| {
            (
                c["target"]["media_type"].as_str().unwrap().to_owned(),
                c["target"]["id"].as_i64().unwrap(),
            )
        })
        .collect()
}

#[tokio::test]
async fn wanted_searches_admit_typed_existing_search_commands_atomically() {
    let app = app().await;
    seed(&app).await;
    let base = &app.base;
    let (indexer, client) = providers(&app).await;
    let c = app.db.connect().await.unwrap();

    // Selected episodes: duplicates removed; explicit intent ignores list membership.
    let selected = uuid::Uuid::new_v4().to_string();
    let body = search_body(
        &selected,
        "cutoff",
        json!({"kind":"ids","ids":[2,1,2]}),
        &indexer,
        &client,
    );
    let (status, receipt) =
        request(base, "POST", "/api/v1/tv/wanted/search", Some(body.clone())).await;
    assert_eq!(status, 202, "{receipt}");
    assert_eq!(
        command_targets(&receipt),
        [("episode".into(), 1), ("episode".into(), 2)]
    );
    assert_eq!(
        (
            receipt["matched"].as_i64(),
            receipt["skipped_active"].as_i64()
        ),
        (Some(2), Some(0))
    );
    assert_eq!(receipt["replayed"], false);
    for command in receipt["commands"].as_array().unwrap() {
        let (status, row) = request(
            base,
            "GET",
            &format!(
                "/api/v1/search/commands/{}",
                command["command_id"].as_str().unwrap()
            ),
            None,
        )
        .await;
        assert_eq!(status, 200, "{row}");
        assert_eq!(row["target"], command["target"]);
        assert_eq!(
            (row["mode"].as_str(), row["status"].as_str()),
            (Some("automatic"), Some("queued"))
        );
        assert_eq!(row["source"]["indexer_id"], indexer["id"]);
        assert_eq!(row["source"]["selection_kind"], "explicit");
        assert_eq!(row["source"]["client_id"], client["id"]);
    }
    // Exact replay returns the original capture; a different body under that UUID conflicts.
    let (status, replay) = request(base, "POST", "/api/v1/tv/wanted/search", Some(body)).await;
    assert_eq!(status, 202);
    assert_eq!(replay["replayed"], true);
    // Reasoning: the durable receipt (migration 0091) stores the original result counters, so a
    // replay now reports them instead of null; null remains only for pre-receipt batches.
    assert_eq!(
        (
            replay["matched"].as_i64(),
            replay["skipped_active"].as_i64(),
            replay["admitted"].as_i64()
        ),
        (Some(2), Some(0), Some(2))
    );
    assert_eq!(replay["commands"], receipt["commands"]);
    let changed = search_body(
        &selected,
        "cutoff",
        json!({"kind":"ids","ids":[1]}),
        &indexer,
        &client,
    );
    let (status, conflict) = request(base, "POST", "/api/v1/tv/wanted/search", Some(changed)).await;
    assert_eq!(
        (status, &conflict["error"]["code"]),
        (409, &json!("command_conflict"))
    );
    assert_eq!(search_rows(&c).await, 2);

    // Search all captures every current member and skips targets already being searched.
    let all = search_body(
        &uuid::Uuid::new_v4().to_string(),
        "missing",
        json!({"kind":"all","monitored":"monitored"}),
        &indexer,
        &client,
    );
    let (status, receipt) = request(base, "POST", "/api/v1/tv/wanted/search", Some(all)).await;
    assert_eq!(status, 202, "{receipt}");
    assert_eq!(
        (
            receipt["matched"].as_i64(),
            receipt["skipped_active"].as_i64()
        ),
        (Some(3), Some(1))
    );
    assert_eq!(
        command_targets(&receipt),
        [("episode".into(), 5), ("episode".into(), 18)]
    );

    // Movie 1 is distinct from episode 1 even though both are active with equal numbers.
    let movies = search_body(
        &uuid::Uuid::new_v4().to_string(),
        "missing",
        json!({"kind":"all","monitored":"monitored","availability":"available"}),
        &indexer,
        &client,
    );
    let (status, receipt) =
        request(base, "POST", "/api/v1/movies/wanted/search", Some(movies)).await;
    assert_eq!(status, 202, "{receipt}");
    assert_eq!(command_targets(&receipt), [("movie".into(), 1)]);
    let cutoff = search_body(
        &uuid::Uuid::new_v4().to_string(),
        "cutoff",
        json!({"kind":"all","monitored":"monitored"}),
        &indexer,
        &client,
    );
    let (status, receipt) =
        request(base, "POST", "/api/v1/movies/wanted/search", Some(cutoff)).await;
    assert_eq!(status, 202, "{receipt}");
    assert_eq!(
        command_targets(&receipt),
        [("movie".into(), 5), ("movie".into(), 8)]
    );
    let (_, page) = request(
        base,
        "GET",
        "/api/v1/search/commands?target_type=movie&target_id=1",
        None,
    )
    .await;
    assert_eq!(page["total"], 1);
    let (_, page) = request(
        base,
        "GET",
        "/api/v1/search/commands?target_type=episode&target_id=1",
        None,
    )
    .await;
    assert_eq!(page["total"], 1);

    // Invalid or wrong-domain requests admit nothing.
    let rows = search_rows(&c).await;
    for (path, body, code, expected) in [
        (
            "/api/v1/tv/wanted/search",
            search_body(
                &uuid::Uuid::new_v4().to_string(),
                "missing",
                json!({"kind":"ids","ids":[1,999]}),
                &indexer,
                &client,
            ),
            409,
            "target_changed",
        ),
        (
            "/api/v1/tv/wanted/search",
            search_body(
                &uuid::Uuid::new_v4().to_string(),
                "missing",
                json!({"kind":"ids","ids":[]}),
                &indexer,
                &client,
            ),
            400,
            "invalid_command_request",
        ),
        (
            "/api/v1/tv/wanted/search",
            search_body(
                &uuid::Uuid::new_v4().to_string(),
                "missing",
                json!({"kind":"all","monitored":"monitored","availability":"available"}),
                &indexer,
                &client,
            ),
            400,
            "invalid_command_request",
        ),
        (
            "/api/v1/movies/wanted/search",
            search_body(
                &uuid::Uuid::new_v4().to_string(),
                "cutoff",
                json!({"kind":"all","monitored":"monitored","availability":"available"}),
                &indexer,
                &client,
            ),
            400,
            "invalid_command_request",
        ),
        (
            "/api/v1/movies/wanted/search",
            search_body(
                &uuid::Uuid::new_v4().to_string(),
                "missing",
                json!({"kind":"ids","ids":(1..=1025).collect::<Vec<i64>>()}),
                &indexer,
                &client,
            ),
            413,
            "wanted_search_target_limit",
        ),
        (
            "/api/v1/movies/wanted/search",
            json!({"request_id":uuid::Uuid::new_v4(),"kind":"missing","selection":{"kind":"ids","ids":[1]},"indexer_id":indexer["id"],"indexer_revision":indexer["revision"],"client_selection":{"kind":"default"},"priority":"normal","mode":"interactive"}),
            400,
            "invalid_command_request",
        ),
        (
            "/api/v1/movies/wanted/search",
            json!({"request_id":uuid::Uuid::new_v4(),"kind":"missing","selection":{"kind":"ids","ids":[1]},"indexer_id":indexer["id"],"indexer_revision":indexer["revision"].as_i64().unwrap() + 1,"client_selection":{"kind":"default"},"priority":"normal"}),
            409,
            "provider_changed",
        ),
    ] {
        let (status, error) = request(base, "POST", path, Some(body)).await;
        assert_eq!(
            (status, error["error"]["code"].as_str()),
            (code, Some(expected)),
            "{error}"
        );
    }
    let (status, _) = request(
        base,
        "POST",
        "/api/v1/tv/wanted/search?dry_run=1",
        Some(search_body(
            &uuid::Uuid::new_v4().to_string(),
            "missing",
            json!({"kind":"ids","ids":[1]}),
            &indexer,
            &client,
        )),
    )
    .await;
    assert_eq!(status, 400);
    assert_eq!(
        search_rows(&c).await,
        rows,
        "rejected requests left no commands"
    );
}

#[tokio::test]
async fn search_all_batches_oldest_targets_and_explicit_requests_stay_atomic() {
    let app = app().await;
    let base = &app.base;
    let grouped = profile(
        base,
        "tv",
        "Grouped",
        true,
        json!({"kind":"group","position":2}),
    )
    .await;
    let (indexer, client) = providers(&app).await;
    let c = app.db.connect().await.unwrap();
    // 1025 aired, monitored, missing episodes plus two extra targets outside the filter.
    let mut sql = format!(
        "INSERT INTO series(id,title,path,monitored,runtime) VALUES(1,'Bulk','/owned/bulk',1,30);
         INSERT INTO seasons(series_id,number) VALUES(1,1);
         INSERT INTO library_settings(media_type,series_id,quality_profile_id,series_type,use_scene_numbering) VALUES('tv',1,{grouped},'standard',0);"
    );
    sql.push_str(
        "INSERT INTO episodes(id,series_id,season,number,title,monitored,air_date_utc) VALUES",
    );
    let rows: Vec<String> = (1..=1027)
        .map(|n| {
            format!(
                "({n},1,1,{n},'Episode {n}',{},'2020-01-01T00:00:00Z')",
                i64::from(n <= 1025)
            )
        })
        .collect();
    sql.push_str(&rows.join(","));
    sql.push(';');
    c.execute_batch(&sql).await.unwrap();
    let all = |id: &str| {
        search_body(
            id,
            "missing",
            json!({"kind":"all","monitored":"monitored"}),
            &indexer,
            &client,
        )
    };
    // A large list admits the oldest batch. Replay must not recapture the remaining member.
    let body = all(&uuid::Uuid::new_v4().to_string());
    for replay in [false, true] {
        let (status, receipt) =
            request(base, "POST", "/api/v1/tv/wanted/search", Some(body.clone())).await;
        assert_eq!(status, 202, "{receipt}");
        assert_eq!(receipt["replayed"], replay);
        assert_eq!(receipt["admitted"], 1024);
        assert_eq!(receipt["deferred"], 1);
        assert_eq!(command_targets(&receipt).last().unwrap().1, 1024);
        assert_eq!(search_rows(&c).await, 1024);
    }
    // Simulate completed dispatch timestamps with the command pool cleared.
    c.execute_batch(
        "UPDATE search_commands SET status='cancelled',completed_at=unixepoch();
        DELETE FROM search_commands; UPDATE episodes SET native_last_search_at=1 WHERE id<=1024;",
    )
    .await
    .unwrap();
    let (status, next) = request(
        base,
        "POST",
        "/api/v1/tv/wanted/search",
        Some(all(&uuid::Uuid::new_v4().to_string())),
    )
    .await;
    assert_eq!(status, 202);
    assert_eq!(command_targets(&next)[0].1, 1025);
    c.execute_batch(
        "UPDATE search_commands SET status='cancelled',completed_at=unixepoch();
        DELETE FROM search_commands; UPDATE episodes SET native_last_search_at=NULL;",
    )
    .await
    .unwrap();

    // Oldest-searched-first under the bound: the capture order is total (never searched, then
    // oldest instant, then ID), so a bounded read and the admission order are deterministic.
    c.execute_batch(
        "UPDATE episodes SET monitored=0 WHERE id IN (1024,1025);
         UPDATE episodes SET native_last_search_at=10 WHERE id=3;
         UPDATE episodes SET native_last_search_at=5 WHERE id=1000;
         UPDATE episodes SET last_search_time='1970-01-01 00:00:07Z' WHERE id=500;",
    )
    .await
    .unwrap();
    let (status, receipt) = request(
        base,
        "POST",
        "/api/v1/tv/wanted/search",
        Some(all(&uuid::Uuid::new_v4().to_string())),
    )
    .await;
    assert_eq!(status, 202, "{receipt}");
    assert_eq!(receipt["admitted"], 1023);
    assert_eq!(search_rows(&c).await, 1023);
    let order: Vec<i64> = command_targets(&receipt)
        .into_iter()
        .map(|(_, id)| id)
        .collect();
    assert_eq!(&order[..3], [1, 2, 4], "never searched first, by ID");
    assert_eq!(&order[1020..], [1000, 500, 3], "then oldest instant first");

    // One slot remains in the shared active pool: two targets are refused as a whole.
    let ids = |list: Vec<i64>| {
        search_body(
            &uuid::Uuid::new_v4().to_string(),
            "missing",
            json!({"kind":"ids","ids":list}),
            &indexer,
            &client,
        )
    };
    let (status, error) = request(
        base,
        "POST",
        "/api/v1/tv/wanted/search",
        Some(ids(vec![1026, 1027])),
    )
    .await;
    assert_eq!(
        (status, error["error"]["code"].as_str()),
        (429, Some("command_history_full"))
    );
    assert_eq!(search_rows(&c).await, 1023);
    let (status, receipt) = request(
        base,
        "POST",
        "/api/v1/tv/wanted/search",
        Some(ids(vec![1026])),
    )
    .await;
    assert_eq!(status, 202, "{receipt}");
    assert_eq!(search_rows(&c).await, 1024);
    // Every monitored member is already active: an empty, explained receipt.
    let (status, receipt) = request(
        base,
        "POST",
        "/api/v1/tv/wanted/search",
        Some(all(&uuid::Uuid::new_v4().to_string())),
    )
    .await;
    assert_eq!(status, 202, "{receipt}");
    assert_eq!(
        (
            receipt["matched"].as_i64(),
            receipt["skipped_active"].as_i64(),
            receipt["admitted"].as_i64()
        ),
        (Some(1023), Some(1023), Some(0))
    );
}

fn now() -> i64 {
    chrono::Utc::now().timestamp()
}
async fn receipts(c: &libsql::Connection) -> i64 {
    scalar(c, "SELECT count(*) FROM wanted_search_receipts").await
}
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
const TV: &str = "/api/v1/tv/wanted/search";
const MOVIES: &str = "/api/v1/movies/wanted/search";
fn all_missing(id: &str, indexer: &Value, client: &Value) -> Value {
    search_body(
        id,
        "missing",
        json!({"kind":"all","monitored":"monitored"}),
        indexer,
        client,
    )
}
fn counts(receipt: &Value) -> (Option<i64>, Option<i64>, Option<i64>) {
    (
        receipt["matched"].as_i64(),
        receipt["skipped_active"].as_i64(),
        receipt["admitted"].as_i64(),
    )
}

/// A search-all that matches nothing is an authoritative empty result: a retry replays it even
/// after targets become eligible, and a changed body or another domain conflicts.
#[tokio::test]
async fn zero_match_admissions_persist_receipts_and_reject_changed_retries() {
    let app = app().await;
    let base = &app.base;
    let (indexer, client) = providers(&app).await;
    let c = app.db.connect().await.unwrap();
    let (tv_id, movie_id) = (
        uuid::Uuid::new_v4().to_string(),
        uuid::Uuid::new_v4().to_string(),
    );
    let tv = all_missing(&tv_id, &indexer, &client);
    let movies = all_missing(&movie_id, &indexer, &client);
    for (path, body) in [(TV, &tv), (MOVIES, &movies)] {
        let (status, receipt) = request(base, "POST", path, Some(body.clone())).await;
        assert_eq!(status, 202, "{receipt}");
        assert_eq!(receipt["replayed"], false);
        assert_eq!(counts(&receipt), (Some(0), Some(0), Some(0)));
        assert_eq!(receipt["commands"], json!([]));
    }
    assert_eq!((search_rows(&c).await, receipts(&c).await), (0, 2));

    // Targets become eligible in both domains; the retries must not capture them.
    seed(&app).await;
    for (path, body) in [(TV, &tv), (MOVIES, &movies)] {
        let (status, replay) = request(base, "POST", path, Some(body.clone())).await;
        assert_eq!(status, 202, "{replay}");
        assert_eq!(replay["replayed"], true);
        assert_eq!(counts(&replay), (Some(0), Some(0), Some(0)));
        assert_eq!(replay["commands"], json!([]));
    }
    assert_eq!(search_rows(&c).await, 0, "retries created no commands");

    // Changed kind, filter, priority, provider revision or client selection under the same UUID.
    let mut priority = tv.clone();
    priority["priority"] = json!("high");
    let mut kind = tv.clone();
    kind["kind"] = json!("cutoff");
    let mut filter = tv.clone();
    filter["selection"] = json!({"kind":"all","monitored":"all"});
    let mut revision = tv.clone();
    revision["indexer_revision"] = json!(indexer["revision"].as_i64().unwrap() + 1);
    let mut selection = tv.clone();
    selection["client_selection"] = json!({"kind":"default"});
    for changed in [priority, kind, filter, revision, selection] {
        let (status, error) = request(base, "POST", TV, Some(changed)).await;
        assert_eq!(
            (status, error["error"]["code"].as_str()),
            (409, Some("command_conflict")),
            "{error}"
        );
    }
    // A UUID reused across media domains conflicts: the digest includes `media_type`.
    let mut reused = tv.clone();
    reused["request_id"] = json!(movie_id);
    let (status, error) = request(base, "POST", TV, Some(reused)).await;
    assert_eq!(
        (status, error["error"]["code"].as_str()),
        (409, Some("command_conflict"))
    );
    let mut reused = movies.clone();
    reused["request_id"] = json!(tv_id);
    let (status, error) = request(base, "POST", MOVIES, Some(reused)).await;
    assert_eq!(
        (status, error["error"]["code"].as_str()),
        (409, Some("command_conflict"))
    );
    assert_eq!((search_rows(&c).await, receipts(&c).await), (0, 2));

    // Deleting the provider after admission does not turn the retry into a fresh capture.
    let (status, _) = request(
        base,
        "DELETE",
        &format!(
            "/api/v1/providers/{}?revision={}",
            indexer["id"].as_str().unwrap(),
            indexer["revision"]
        ),
        None,
    )
    .await;
    assert!(matches!(status, 200 | 204), "{status}");
    let (status, replay) = request(base, "POST", TV, Some(tv.clone())).await;
    assert_eq!(status, 202, "{replay}");
    assert_eq!(replay["replayed"], true);
    assert_eq!(search_rows(&c).await, 0);
}

/// Every matched target already being searched is also an authoritative result, bound to its
/// own UUID: cancelling the first request's children later does not make the retry capture.
#[tokio::test]
async fn all_active_admissions_persist_receipts() {
    let app = app().await;
    seed(&app).await;
    let base = &app.base;
    let (indexer, client) = providers(&app).await;
    let c = app.db.connect().await.unwrap();
    let (a, b) = (
        uuid::Uuid::new_v4().to_string(),
        uuid::Uuid::new_v4().to_string(),
    );
    let (status, first) = request(base, "POST", TV, Some(all_missing(&a, &indexer, &client))).await;
    assert_eq!(status, 202, "{first}");
    assert_eq!(counts(&first), (Some(3), Some(0), Some(3)));
    let body_b = all_missing(&b, &indexer, &client);
    let (status, second) = request(base, "POST", TV, Some(body_b.clone())).await;
    assert_eq!(status, 202, "{second}");
    assert_eq!(counts(&second), (Some(3), Some(3), Some(0)));
    assert_eq!(second["commands"], json!([]));
    assert_eq!((search_rows(&c).await, receipts(&c).await), (3, 2));

    // Cancel A's children: they leave the active-target query, so a re-capture would admit.
    for command in first["commands"].as_array().unwrap() {
        let (status, cancelled) = request(
            base,
            "POST",
            &format!(
                "/api/v1/search/commands/{}/cancel",
                command["command_id"].as_str().unwrap()
            ),
            Some(json!({})),
        )
        .await;
        assert_eq!(status, 200, "{cancelled}");
    }
    let (status, replay) = request(base, "POST", TV, Some(body_b.clone())).await;
    assert_eq!(status, 202, "{replay}");
    assert_eq!(replay["replayed"], true);
    assert_eq!(counts(&replay), (Some(3), Some(3), Some(0)));
    assert_eq!(replay["commands"], json!([]));
    assert_eq!(search_rows(&c).await, 3, "no new children after the retry");
    let mut changed = body_b;
    changed["priority"] = json!("high");
    let (status, error) = request(base, "POST", TV, Some(changed)).await;
    assert_eq!(
        (status, error["error"]["code"].as_str()),
        (409, Some("command_conflict"))
    );
    assert_eq!(search_rows(&c).await, 3);
}

/// A non-empty receipt no longer depends on its child commands: terminal-history deletion and
/// housekeeping leave replay intact until the receipt itself expires.
#[tokio::test]
async fn receipts_outlive_child_history_and_expire_explicitly() {
    let app = app().await;
    seed(&app).await;
    let base = &app.base;
    let (indexer, client) = providers(&app).await;
    let c = app.db.connect().await.unwrap();
    let id = uuid::Uuid::new_v4().to_string();
    let body = search_body(
        &id,
        "missing",
        json!({"kind":"ids","ids":[1,5]}),
        &indexer,
        &client,
    );
    let (status, original) = request(base, "POST", TV, Some(body.clone())).await;
    assert_eq!(status, 202, "{original}");
    for command in original["commands"].as_array().unwrap() {
        request(
            base,
            "POST",
            &format!(
                "/api/v1/search/commands/{}/cancel",
                command["command_id"].as_str().unwrap()
            ),
            Some(json!({})),
        )
        .await;
    }
    // Child history is pruned (the commands are terminal), receipt retained.
    c.execute("DELETE FROM search_commands WHERE status='cancelled'", ())
        .await
        .unwrap();
    assert_eq!((search_rows(&c).await, receipts(&c).await), (0, 1));
    let (status, replay) = request(base, "POST", TV, Some(body.clone())).await;
    assert_eq!(status, 202, "{replay}");
    assert_eq!(replay["replayed"], true);
    assert_eq!(
        replay["commands"], original["commands"],
        "same identities as the original"
    );
    assert_eq!(
        search_rows(&c).await,
        0,
        "a pruned child never causes new external work"
    );

    // Housekeeping keeps an unexpired receipt even far beyond command-history retention...
    let policy = hrrdarr::commands::housekeeping::Policy {
        retention_seconds: 1,
        min_keep: 0,
        ..Default::default()
    };
    let before_expiry = now() + 6 * 24 * 60 * 60;
    let report = hrrdarr::commands::housekeeping::prune(&app.db, &policy, before_expiry)
        .await
        .unwrap();
    assert_eq!(report.deleted_from("wanted_search_receipts", "tv"), 0);
    assert_eq!(receipts(&c).await, 1);
    // ...and removes it, with its targets, only after the documented 7 days.
    assert_eq!(
        scalar(&c, "SELECT count(*) FROM wanted_search_receipt_targets").await,
        2
    );
    let after_expiry = now() + 7 * 24 * 60 * 60 + 5;
    let report = hrrdarr::commands::housekeeping::prune(&app.db, &policy, after_expiry)
        .await
        .unwrap();
    assert_eq!(report.deleted_from("wanted_search_receipts", "tv"), 1);
    assert_eq!(report.deleted_from("wanted_search_receipts", "movies"), 0);
    assert_eq!(
        (
            receipts(&c).await,
            scalar(&c, "SELECT count(*) FROM wanted_search_receipt_targets").await
        ),
        (0, 0)
    );
    // An expired identity is explicit: the UUID is a new request, not a replay of the old one.
    let (status, fresh) = request(base, "POST", TV, Some(body)).await;
    assert_eq!(status, 202, "{fresh}");
    assert_eq!(fresh["replayed"], false);
    assert_eq!(search_rows(&c).await, 2);
}

/// Concurrent duplicates capture once; a full store refuses instead of discarding an unexpired
/// receipt, expired ones make room, and a refused admission leaves no receipt behind.
#[tokio::test]
async fn concurrent_duplicates_capture_once_and_capacity_never_drops_unexpired_receipts() {
    let app = app().await;
    seed(&app).await;
    let base = app.base.clone();
    let (indexer, client) = providers(&app).await;
    let c = app.db.connect().await.unwrap();
    let id = uuid::Uuid::new_v4().to_string();
    let body = all_missing(&id, &indexer, &client);
    let mut pending = tokio::task::JoinSet::new();
    for _ in 0..8 {
        let (base, body) = (base.clone(), body.clone());
        pending.spawn(async move { request(&base, "POST", TV, Some(body)).await });
    }
    let mut replies = Vec::new();
    while let Some(reply) = pending.join_next().await {
        replies.push(reply.unwrap());
    }
    assert!(
        replies.iter().all(|(status, _)| *status == 202),
        "{replies:?}"
    );
    assert_eq!(
        replies
            .iter()
            .filter(|(_, r)| r["replayed"] == false)
            .count(),
        1
    );
    assert_eq!((search_rows(&c).await, receipts(&c).await), (3, 1));

    // Storage refuses a receipt beyond 4096 unexpired ones (and 65536 admitted targets).
    let t = now();
    c.execute(
        "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<4095) INSERT INTO wanted_search_receipts(request_id,media_type,digest,matched,skipped_active,admitted,created_at,expires_at) SELECT printf('00000000-0000-4000-8000-%012x',i),'movies',zeroblob(32),0,0,0,?1,?1+1000 FROM n",
        [t],
    )
    .await
    .unwrap();
    assert_eq!(receipts(&c).await, 4096);
    let raw = c
        .execute(
            "INSERT INTO wanted_search_receipts(request_id,media_type,digest,matched,skipped_active,admitted,created_at,expires_at)VALUES('11111111-1111-4111-8111-111111111111','tv',zeroblob(32),0,0,0,?1,?1+1000)",
            [t],
        )
        .await;
    assert!(raw.is_err());
    // The API reports the full store and writes nothing: no receipt, no child commands.
    let fresh = search_body(
        &uuid::Uuid::new_v4().to_string(),
        "missing",
        json!({"kind":"ids","ids":[11]}),
        &indexer,
        &client,
    );
    let (status, error) = request(&base, "POST", TV, Some(fresh.clone())).await;
    assert_eq!(
        (status, error["error"]["code"].as_str()),
        (429, Some("wanted_receipt_capacity"))
    );
    assert_eq!((search_rows(&c).await, receipts(&c).await), (3, 4096));
    // The unexpired receipts are all still there and still authoritative.
    let (status, replay) = request(&base, "POST", TV, Some(body)).await;
    assert_eq!((status, replay["replayed"].as_bool()), (202, Some(true)));

    // Expired receipts do not count and are swept at the next admission: ten synthetic receipts
    // are replaced by expired ones, then the same request is admitted and they disappear.
    c.execute("DELETE FROM wanted_search_receipts WHERE request_id BETWEEN '00000000-0000-4000-8000-000000000001' AND '00000000-0000-4000-8000-00000000000a'", ()).await.unwrap();
    let removed = 4096 - receipts(&c).await;
    assert_eq!(removed, 10);
    c.execute(
        "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<10) INSERT INTO wanted_search_receipts(request_id,media_type,digest,matched,skipped_active,admitted,created_at,expires_at) SELECT printf('00000000-0000-4000-8000-%012x',i),'movies',zeroblob(32),0,0,0,?1,?2 FROM n",
        [t - 100_000, t - 10],
    )
    .await
    .unwrap();
    assert_eq!(
        scalar(
            &c,
            &format!(
                "SELECT count(*) FROM wanted_search_receipts WHERE expires_at<={}",
                t - 10
            )
        )
        .await,
        10
    );
    let (status, receipt) = request(&base, "POST", TV, Some(fresh)).await;
    assert_eq!(status, 202, "{receipt}");
    assert_eq!(receipt["replayed"], false);
    assert_eq!(
        scalar(
            &c,
            &format!(
                "SELECT count(*) FROM wanted_search_receipts WHERE expires_at<={}",
                t - 10
            )
        )
        .await,
        0,
        "expired receipts were swept"
    );
    assert_eq!(
        receipts(&c).await,
        4096 - 10 + 1,
        "unexpired receipts all remain"
    );
}

#[tokio::test]
async fn expired_empty_receipt_outside_sweep_can_be_readmitted() {
    let app = app().await;
    let (indexer, client) = providers(&app).await;
    let c = app.db.connect().await.unwrap();
    for path in [TV, MOVIES] {
        let id = uuid::Uuid::new_v4().to_string();
        let body = all_missing(&id, &indexer, &client);
        let timestamp = now();
        c.execute(
            "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<300) INSERT INTO wanted_search_receipts(request_id,media_type,digest,matched,skipped_active,admitted,created_at,expires_at) SELECT printf('00000000-0000-4000-8000-%012x',i),'tv',zeroblob(32),0,0,0,?1-100,?1-50 FROM n",
            [timestamp],
        ).await.unwrap();
        c.execute(
            "INSERT INTO wanted_search_receipts(request_id,media_type,digest,matched,skipped_active,admitted,created_at,expires_at) VALUES(?,?,zeroblob(32),0,0,0,?,?)",
            libsql::params![
                id,
                if path == TV { "tv" } else { "movies" },
                timestamp - 20,
                timestamp - 10
            ],
        )
        .await
        .unwrap();
        let (status, fresh) = request(&app.base, "POST", path, Some(body.clone())).await;
        assert_eq!(status, 202, "{fresh}");
        assert_eq!(fresh["replayed"], false);
        assert_eq!(counts(&fresh), (Some(0), Some(0), Some(0)));
        let (status, replay) = request(&app.base, "POST", path, Some(body)).await;
        assert_eq!(status, 202, "{replay}");
        assert_eq!(replay["replayed"], true);
        assert_eq!(search_rows(&c).await, 0);
        c.execute("DELETE FROM wanted_search_receipts", ())
            .await
            .unwrap();
    }
}

fn item_by_id(page: &Value, id: i64) -> Value {
    page["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["target"]["id"] == id)
        .unwrap_or_else(|| panic!("{id} missing from {page}"))
        .clone()
}
fn command_ids(receipt: &Value) -> Vec<String> {
    receipt["commands"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["command_id"].as_str().unwrap().to_owned())
        .collect()
}
async fn native_count(c: &libsql::Connection, table: &str) -> i64 {
    c.query(
        &format!("SELECT count(*) FROM {table} WHERE native_last_search_at IS NOT NULL"),
        (),
    )
    .await
    .unwrap()
    .next()
    .await
    .unwrap()
    .unwrap()
    .get(0)
    .unwrap()
}
async fn native_at(c: &libsql::Connection, table: &str, id: i64) -> Option<i64> {
    c.query(
        &format!("SELECT native_last_search_at FROM {table} WHERE id=?"),
        [id],
    )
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
async fn last_search_sort_and_oldest_first_admission_in_both_domains() {
    let app = app().await;
    seed(&app).await;
    let base = &app.base;
    let c = app.db.connect().await.unwrap();
    // Native dispatch facts and imported snapshot text compete by instant; equal instants tie
    // by typed ID; an unparseable import counts as never searched. Episode 1 and movie 1 carry
    // different facts although their numeric IDs collide.
    c.execute_batch(
        "UPDATE episodes SET native_last_search_at=1700000000 WHERE id=1;
         UPDATE episodes SET last_search_time='2023-11-14 22:13:20Z' WHERE id=5;
         UPDATE episodes SET native_last_search_at=1600000000,last_search_time='2024-01-01T00:00:00Z' WHERE id=7;
         UPDATE episodes SET native_last_search_at=1800000000,last_search_time='2020-01-01 00:00:00' WHERE id=8;
         UPDATE episodes SET last_search_time='not a time' WHERE id=18;
         UPDATE movies SET native_last_search_at=1750000000 WHERE id=1;
         UPDATE movies SET native_last_search_at=1700000000 WHERE id=4;
         UPDATE movies SET native_last_search_at=1650000000 WHERE id IN (5,8);",
    )
    .await
    .unwrap();

    let tv = get(
        base,
        "/api/v1/tv/wanted/missing?monitored=all&sort=last_search",
    )
    .await;
    assert_eq!(tv["sort"], "last_search");
    assert_eq!(
        ids(&tv),
        [18, 1, 5, 7, 8],
        "never searched first, then oldest; 1 and 5 tie by ID: {tv}"
    );
    for (id, time, source) in [
        (18, Value::Null, Value::Null),
        (1, json!("2023-11-14T22:13:20Z"), json!("native")),
        (5, json!("2023-11-14T22:13:20Z"), json!("imported")),
        (7, json!("2024-01-01T00:00:00Z"), json!("imported")),
        (8, json!("2027-01-15T08:00:00Z"), json!("native")),
    ] {
        let item = item_by_id(&tv, id);
        assert_eq!(
            (&item["last_search_time"], &item["last_search_source"]),
            (&time, &source),
            "{item}"
        );
    }
    assert_eq!(
        ids(&get(
            base,
            "/api/v1/tv/wanted/missing?monitored=all&sort=last_search&direction=desc"
        )
        .await),
        [8, 7, 1, 5, 18],
        "never searched trails descending; equal instants stay ascending by ID"
    );
    assert_eq!(
        ids(&get(base, "/api/v1/tv/wanted/cutoff?sort=last_search").await),
        [2, 3, 13, 15],
        "all never searched: typed-ID ties"
    );
    let first = get(
        base,
        "/api/v1/tv/wanted/missing?monitored=all&sort=last_search&limit=2&offset=1",
    )
    .await;
    assert_eq!(
        (ids(&first), first["total"].as_i64()),
        (vec![1, 5], Some(5))
    );

    let movies = get(
        base,
        "/api/v1/movies/wanted/missing?monitored=all&sort=last_search",
    )
    .await;
    assert_eq!(ids(&movies), [2, 4, 1], "{movies}");
    assert_eq!(
        item_by_id(&movies, 1)["last_search_time"],
        "2025-06-15T15:06:40Z",
        "movie 1 has its own fact, not episode 1's"
    );
    assert_eq!(item_by_id(&movies, 1)["last_search_source"], "native");
    assert!(item_by_id(&movies, 2)["last_search_time"].is_null());
    assert_eq!(
        ids(&get(
            base,
            "/api/v1/movies/wanted/missing?monitored=all&sort=last_search&direction=desc"
        )
        .await),
        [1, 4, 2]
    );
    for direction in ["asc", "desc"] {
        assert_eq!(
            ids(&get(
                base,
                &format!("/api/v1/movies/wanted/cutoff?sort=last_search&direction={direction}")
            )
            .await),
            [5, 8],
            "equal instants keep ascending movie IDs ({direction})"
        );
    }
    assert_eq!(
        ids(&get(
            base,
            "/api/v1/movies/wanted/missing?sort=last_search&availability=all"
        )
        .await),
        [2, 1]
    );

    // Search all captures and admits oldest-searched-first; child IDs sort in admission order,
    // so the worker's (priority, created_at, id) claim order follows it. Replay keeps it.
    let (indexer, client) = providers(&app).await;
    let all = search_body(
        &uuid::Uuid::new_v4().to_string(),
        "missing",
        json!({"kind":"all","monitored":"all"}),
        &indexer,
        &client,
    );
    let (status, receipt) =
        request(base, "POST", "/api/v1/tv/wanted/search", Some(all.clone())).await;
    assert_eq!(status, 202, "{receipt}");
    assert_eq!(
        command_targets(&receipt),
        [18, 1, 5, 7, 8].map(|id| ("episode".to_owned(), id)),
        "{receipt}"
    );
    let order = command_ids(&receipt);
    let mut sorted = order.clone();
    sorted.sort();
    assert_eq!(sorted, order, "claim order equals admission order");
    let (status, replay) = request(base, "POST", "/api/v1/tv/wanted/search", Some(all)).await;
    assert_eq!((status, &replay["replayed"]), (202, &json!(true)));
    assert_eq!(replay["commands"], receipt["commands"]);
    assert_eq!(
        native_count(&c, "episodes").await,
        3,
        "admission writes no fact (only the three seeded native facts exist)"
    );

    // Explicit selections are ordered the same way (active targets are not skipped for IDs).
    let explicit = search_body(
        &uuid::Uuid::new_v4().to_string(),
        "missing",
        json!({"kind":"ids","ids":[8,1,18,8]}),
        &indexer,
        &client,
    );
    let (status, receipt) = request(base, "POST", "/api/v1/tv/wanted/search", Some(explicit)).await;
    assert_eq!(status, 202, "{receipt}");
    assert_eq!(
        command_targets(&receipt),
        [18, 1, 8].map(|id| ("episode".to_owned(), id))
    );

    let movie_all = search_body(
        &uuid::Uuid::new_v4().to_string(),
        "missing",
        json!({"kind":"all","monitored":"all"}),
        &indexer,
        &client,
    );
    let (status, receipt) = request(
        base,
        "POST",
        "/api/v1/movies/wanted/search",
        Some(movie_all.clone()),
    )
    .await;
    assert_eq!(status, 202, "{receipt}");
    assert_eq!(
        command_targets(&receipt),
        [2, 4, 1].map(|id| ("movie".to_owned(), id))
    );
    let order = command_ids(&receipt);
    let mut sorted = order.clone();
    sorted.sort();
    assert_eq!(sorted, order);
    let (status, replay) = request(base, "POST", MOVIES, Some(movie_all)).await;
    assert_eq!(status, 202, "{replay}");
    // Receipt replay must retain oldest-first order even when numeric target IDs differ.
    assert_eq!(replay["commands"], receipt["commands"]);
    let available = search_body(
        &uuid::Uuid::new_v4().to_string(),
        "missing",
        json!({"kind":"all","monitored":"all","availability":"available"}),
        &indexer,
        &client,
    );
    let (status, receipt) = request(
        base,
        "POST",
        "/api/v1/movies/wanted/search",
        Some(available),
    )
    .await;
    assert_eq!(status, 202, "{receipt}");
    assert_eq!(
        (
            receipt["matched"].as_i64(),
            receipt["skipped_active"].as_i64()
        ),
        (Some(2), Some(2)),
        "availability-filtered capture uses the same order: {receipt}"
    );
}

#[tokio::test]
async fn native_last_search_records_dispatch_with_caught_failure_never_admission_or_cancel() {
    let app = app().await;
    seed(&app).await;
    let base = &app.base;
    let (indexer, client) = providers(&app).await;
    let c = app.db.connect().await.unwrap();
    let admit = async |path: &str, ids: Value| {
        let (status, receipt) = request(
            base,
            "POST",
            path,
            Some(search_body(
                &uuid::Uuid::new_v4().to_string(),
                "missing",
                json!({"kind":"ids","ids":ids}),
                &indexer,
                &client,
            )),
        )
        .await;
        assert_eq!(status, 202, "{receipt}");
        receipt["commands"][0]["command_id"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    // Equal numeric targets in both domains, plus an episode whose search is cancelled before
    // any worker exists. Admission alone writes nothing.
    let episode = admit("/api/v1/tv/wanted/search", json!([1])).await;
    let movie = admit("/api/v1/movies/wanted/search", json!([1])).await;
    let cancelled = admit("/api/v1/tv/wanted/search", json!([18])).await;
    let (status, row) = request(
        base,
        "POST",
        &format!("/api/v1/search/commands/{cancelled}/cancel"),
        None,
    )
    .await;
    assert_eq!(
        (status, &row["status"]),
        (200, &json!("cancelled")),
        "{row}"
    );
    assert_eq!(native_count(&c, "episodes").await, 0);
    assert_eq!(native_count(&c, "movies").await, 0);
    assert!(
        item_by_id(&get(base, "/api/v1/tv/wanted/missing").await, 1)["last_search_time"].is_null()
    );

    // The owned indexer peer answers 404: the dispatch completes with a caught, classified
    // indexer failure, which still records the fact before the command settles.
    let runtime = hrrdarr::commands::start(app.db.clone(), app.client.clone())
        .await
        .unwrap();
    let read = async |id: &str| {
        let (status, row) =
            request(base, "GET", &format!("/api/v1/search/commands/{id}"), None).await;
        assert_eq!(status, 200, "{row}");
        row
    };
    let mut rows = Vec::new();
    for id in [&episode, &movie] {
        let row = tokio::time::timeout(Duration::from_secs(30), async {
            loop {
                let row = read(id).await;
                if !row["dispatch_completed_at"].is_null()
                    && row["status"] != "running"
                    && row["status"] != "queued"
                {
                    return row;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .expect("dispatch completion deadline");
        assert!(
            matches!(row["status"].as_str(), Some("retry_wait" | "failed")),
            "{row}"
        );
        // An indexer-side classification, not a pre-dispatch refusal or local failure.
        assert!(
            !matches!(
                row["error_code"].as_str(),
                None | Some("provider_changed" | "target_changed" | "storage_error")
            ),
            "{row}"
        );
        eprintln!("wanted_dispatch_failure_code={}", row["error_code"]);
        assert_eq!(row["fetch_complete"], false, "{row}");
        // Stop retries; a later attempt may still be in flight, so ignore a 409 here.
        request(
            base,
            "POST",
            &format!("/api/v1/search/commands/{id}/cancel"),
            None,
        )
        .await;
        rows.push(row);
    }
    runtime.shutdown().await;
    let episode_row = read(&episode).await;
    let movie_row = read(&movie).await;
    let episode_at = native_at(&c, "episodes", 1).await.expect("episode fact");
    let movie_at = native_at(&c, "movies", 1).await.expect("movie fact");
    assert_eq!(
        Some(episode_at),
        episode_row["dispatch_completed_at"].as_i64(),
        "fact and command progress commit together"
    );
    assert_eq!(Some(movie_at), movie_row["dispatch_completed_at"].as_i64());
    assert!(rows[0]["dispatch_completed_at"].as_i64().unwrap() <= episode_at);
    assert!(
        episode_row["started_at"].as_i64().unwrap() <= episode_at
            && episode_at >= episode_row["created_at"].as_i64().unwrap()
    );
    assert_eq!(
        (
            native_count(&c, "episodes").await,
            native_count(&c, "movies").await
        ),
        (1, 1),
        "only the dispatched typed targets"
    );
    let cancelled_row = read(&cancelled).await;
    assert!(cancelled_row["dispatch_completed_at"].is_null());
    assert!(cancelled_row["started_at"].is_null(), "{cancelled_row}");
    assert_eq!(native_at(&c, "episodes", 18).await, None);

    let expected = chrono::DateTime::from_timestamp(episode_at, 0)
        .unwrap()
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();
    let tv = get(base, "/api/v1/tv/wanted/missing?sort=last_search").await;
    assert_eq!(ids(&tv), [5, 18, 1], "{tv}");
    assert_eq!(item_by_id(&tv, 1)["last_search_time"], expected);
    assert_eq!(item_by_id(&tv, 1)["last_search_source"], "native");
    let movies = get(base, "/api/v1/movies/wanted/missing?sort=last_search").await;
    assert_eq!(ids(&movies), [2, 1], "{movies}");
    assert!(item_by_id(&movies, 1)["last_search_time"].is_string());
}

#[tokio::test]
async fn series_and_season_capture_monitored_aired_members_and_keep_group_progress() {
    let app = app().await;
    seed(&app).await;
    let (indexer, client) = providers(&app).await;
    let c = app.db.connect().await.unwrap();
    // Keep the boundary deterministic on loaded hosts and give the disabled season an aired member.
    c.execute_batch("UPDATE episodes SET air_date_utc='2099-01-01T00:00:00Z' WHERE id=17;
        INSERT INTO episodes(id,series_id,season,number,title,monitored,air_date_utc) VALUES(20,1,2,3,'Other season',1,'2019-02-03T00:00:00Z');").await.unwrap();
    let key = uuid::Uuid::new_v4().to_string();
    let body = search_body(
        &key,
        "missing",
        json!({"kind":"season","series_id":1,"season":1}),
        &indexer,
        &client,
    );
    let (status, v) = request(
        &app.base,
        "POST",
        "/api/v1/movies/wanted/search",
        Some(body.clone()),
    )
    .await;
    assert_eq!(status, 400, "{v}");
    let (status, season) = request(&app.base, "POST", TV, Some(body.clone())).await;
    assert_eq!(status, 202, "{season}");
    assert_eq!(
        command_targets(&season),
        [("episode".into(), 1), ("episode".into(), 18)]
    );
    let series = search_body(
        &uuid::Uuid::new_v4().to_string(),
        "missing",
        json!({"kind":"series","series_id":1}),
        &indexer,
        &client,
    );
    let (status, group) = request(&app.base, "POST", TV, Some(series)).await;
    assert_eq!(status, 202, "{group}");
    assert_eq!(counts(&group), (Some(3), Some(2), Some(1)));
    assert_eq!(command_targets(&group), [("episode".into(), 5)]);
    c.execute(
        "UPDATE seasons SET monitored=0 WHERE series_id=1 AND number=1",
        (),
    )
    .await
    .unwrap();
    let (code, replay) = request(&app.base, "POST", TV, Some(body)).await;
    assert_eq!(code, 202, "{replay}");
    assert_eq!(replay["commands"], season["commands"]);
    let path = format!("{TV}/{key}");
    let progress = get(&app.base, &path).await;
    assert_eq!(progress["commands"].as_array().unwrap().len(), 2);
    assert!(
        progress["commands"]
            .as_array()
            .unwrap()
            .iter()
            .all(|v| v["status"] == "queued")
    );
    assert_eq!(
        request(
            &app.base,
            "GET",
            &format!("/api/v1/movies/wanted/search/{key}"),
            None
        )
        .await
        .0,
        404
    );
    let command = season["commands"][0]["command_id"].as_str().unwrap();
    assert!(
        c.execute("DELETE FROM wanted_tv_scopes WHERE command_id=?", [command])
            .await
            .is_err()
    );
    let (status, v) = request(
        &app.base,
        "POST",
        &format!("/api/v1/search/commands/{command}/cancel"),
        Some(json!({})),
    )
    .await;
    assert_eq!(status, 200, "{v}");
    c.execute("DELETE FROM search_commands WHERE status='cancelled'", ())
        .await
        .unwrap();
    let after = get(&app.base, &path).await;
    assert!(
        after["commands"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["id"] == command && r["status"].is_null())
    );
    let cutoff = search_body(
        &uuid::Uuid::new_v4().to_string(),
        "cutoff",
        json!({"kind":"series","series_id":4}),
        &indexer,
        &client,
    );
    let (status, v) = request(&app.base, "POST", TV, Some(cutoff)).await;
    assert_eq!(status, 202, "{v}");
    assert_eq!(command_targets(&v), [("episode".into(), 15)]);
}

#[tokio::test]
async fn tv_search_groups_keep_membership_replay_and_cancellation_scoped() {
    const GROUPS: &str = "/api/v1/tv/search/groups";
    let app = app().await;
    seed(&app).await;
    let c = app.db.connect().await.unwrap();
    c.execute(
        "UPDATE episodes SET air_date_utc='2099-01-01T00:00:00Z' WHERE id=17",
        (),
    )
    .await
    .unwrap();
    let key = uuid::Uuid::new_v4();
    let input = json!({"request_id":key,"series_id":1,"season":1});
    // A missing source is a visible refusal, and cannot consume a replay key.
    assert_eq!(
        request(&app.base, "POST", GROUPS, Some(input.clone()))
            .await
            .0,
        409
    );
    let (indexer, _) = providers(&app).await;
    let (status, season) = request(&app.base, "POST", GROUPS, Some(input.clone())).await;
    assert_eq!(status, 202, "{season}");
    assert_eq!(season["indexer_id"], indexer["id"]);
    let path = format!("{GROUPS}/{}", season["id"].as_str().unwrap());
    let members = |group: &Value| {
        let mut ids = group["commands"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| m["episode_id"].as_i64().unwrap())
            .collect::<Vec<_>>();
        ids.sort_unstable();
        ids
    };
    // The two shared-file episodes are below cutoff. Future, unmonitored,
    // unknown-quality and at-cutoff episodes must not join this season.
    assert_eq!(members(&season), [1, 2, 3, 18]);
    assert_eq!(get(&app.base, &path).await, season);
    let summaries = get(&app.base, &format!("{GROUPS}?series_id=1")).await;
    assert_eq!(summaries[0]["id"], season["id"]);
    assert_eq!(summaries[0]["request_id"], key.to_string());
    assert_eq!(
        summaries[0]["commands"],
        json!([]),
        "history omits individual members"
    );
    assert_eq!(
        get(&app.base, &format!("{GROUPS}?series_id=2")).await,
        json!([])
    );
    assert_eq!(request(&app.base, "GET", GROUPS, None).await.0, 400);
    let changed = json!({"request_id":key,"series_id":1});
    assert_eq!(
        request(&app.base, "POST", GROUPS, Some(changed)).await.0,
        409
    );
    let series = json!({"request_id":uuid::Uuid::new_v4(),"series_id":1});
    let (status, rest) = request(&app.base, "POST", GROUPS, Some(series)).await;
    assert_eq!(status, 202, "{rest}");
    assert_eq!(
        members(&rest),
        [5],
        "active season children cannot be duplicated"
    );
    c.execute("UPDATE seasons SET monitored=0 WHERE series_id=1", ())
        .await
        .unwrap();
    let (status, cancelled) = request(&app.base, "POST", &format!("{path}/cancel"), None).await;
    assert_eq!(status, 200, "{cancelled}");
    assert_eq!(cancelled["cancelled"], 4);
    assert_eq!(cancelled["status"], "cancelled");
    assert_eq!(
        get(
            &app.base,
            &format!("{GROUPS}/{}", rest["id"].as_str().unwrap())
        )
        .await["status"],
        "queued"
    );
    c.execute("DELETE FROM search_commands WHERE status='cancelled'", ())
        .await
        .unwrap();
    let replay = request(&app.base, "POST", GROUPS, Some(input)).await;
    assert_eq!(
        replay,
        (202, cancelled),
        "terminal history pruning cannot recreate a child"
    );
    for series_id in [2, 3, 4] {
        // The fixtures respectively have an unmonitored series, unknown air
        // facts, and a low-quality file on a profile with upgrades disabled.
        assert_eq!(
            request(
                &app.base,
                "POST",
                GROUPS,
                Some(json!({"request_id":uuid::Uuid::new_v4(),"series_id":series_id}))
            )
            .await
            .0,
            409
        );
    }
    assert_eq!(search_rows(&c).await, 1);
}

#[tokio::test]
async fn tv_search_groups_report_skipped_indexers_and_refuse_a_total_outage() {
    const GROUPS: &str = "/api/v1/tv/search/groups";
    let app = app().await;
    seed(&app).await;
    let c = app.db.connect().await.unwrap();
    c.execute(
        "UPDATE episodes SET air_date_utc='2099-01-01T00:00:00Z' WHERE id=17",
        (),
    )
    .await
    .unwrap();
    let (preferred, _) = providers(&app).await;
    let (status, fallback) = request(
        &app.base,
        "POST",
        "/api/v1/providers",
        Some(json!({"name":"second","enabled":true,"priority":2,"settings":{"implementation":"torznab","endpoint":app.remote,"tv":{"categories":[5030],"anime_categories":[]},"movies":{"categories":[2030]}}})),
    )
    .await;
    assert_eq!(status, 201, "{fallback}");
    // One failed observation at the current revision keeps an indexer out of service.
    let backoff = |indexer: &Value| {
        format!(
            "INSERT INTO indexer_status(provider_id,media_type,config_revision,failure_count,initial_failure_at,last_failure_at,disabled_until) VALUES('{}','tv',{},1,unixepoch()-60,unixepoch(),unixepoch()+3600)",
            indexer["id"].as_str().unwrap(),
            indexer["revision"].as_i64().unwrap()
        )
    };
    c.execute(&backoff(&preferred), ()).await.unwrap();
    let input = json!({"request_id":uuid::Uuid::new_v4(),"series_id":1,"season":1});
    let (status, group) = request(&app.base, "POST", GROUPS, Some(input)).await;
    assert_eq!(status, 202, "{group}");
    assert_eq!(group["indexer_id"], fallback["id"]);
    let skipped = json!([{"indexer_id": preferred["id"], "reason": "indexer_backoff"}]);
    assert_eq!(group["skipped_sources"], skipped);
    // The degraded admission outlives the request that produced it.
    let path = format!("{GROUPS}/{}", group["id"].as_str().unwrap());
    assert_eq!(get(&app.base, &path).await["skipped_sources"], skipped);
    assert_eq!(
        get(&app.base, &format!("{GROUPS}?series_id=1")).await[0]["skipped_sources"],
        skipped
    );
    // With the fallback down too this is an outage to retry, not a permanent refusal.
    c.execute(&backoff(&fallback), ()).await.unwrap();
    let (status, outage) = request(
        &app.base,
        "POST",
        GROUPS,
        Some(json!({"request_id":uuid::Uuid::new_v4(),"series_id":1,"season":1})),
    )
    .await;
    assert_eq!(status, 503, "{outage}");
    assert_eq!(outage["error"]["code"], "search_source_outage");
    // A reason that cannot clear on its own keeps the original refusal.
    c.execute("DELETE FROM indexer_status", ()).await.unwrap();
    c.execute_batch(
        "INSERT INTO tags(id,media_type,label) VALUES(900,'tv','group-skip');
         INSERT INTO provider_scope_tags(provider_id,media_type,tag_id) SELECT id,'tv',900 FROM providers WHERE implementation='torznab';",
    )
    .await
    .unwrap();
    let (status, unavailable) = request(
        &app.base,
        "POST",
        GROUPS,
        Some(json!({"request_id":uuid::Uuid::new_v4(),"series_id":1,"season":1})),
    )
    .await;
    assert_eq!(status, 409, "{unavailable}");
    assert_eq!(unavailable["error"]["code"], "search_source_unavailable");
}

#[tokio::test]
async fn v3_tv_search_commands_share_native_members_and_never_cross_mounts() {
    use hrrdarr::{api::MediaDomain, v3};
    let app = app().await;
    seed(&app).await;
    providers(&app).await;
    let c = app.db.connect().await.unwrap();
    c.execute_batch("UPDATE episodes SET air_date_utc='2099-01-01T00:00:00Z' WHERE id=17;
        UPDATE seasons SET monitored=0 WHERE series_id=1;
        INSERT INTO episodes(id,series_id,season,number,title,monitored,air_date_utc) VALUES(20,1,2,3,'Other season',1,'2019-02-03T00:00:00Z');").await.unwrap();
    let (wire, _server) = serve(
        axum::Router::new()
            .nest("/sonarr", v3::router(app.db.clone(), MediaDomain::Tv))
            .nest("/radarr", v3::router(app.db.clone(), MediaDomain::Movies))
            .layer(axum::Extension(app.client.clone())),
    )
    .await;
    let route = "/sonarr/api/v3/command";
    let series = json!({"name":"SeriesSearch","seriesId":1});
    let season = json!({"name":"SeasonSearch","seriesId":1,"seasonNumber":0});
    for invalid in [
        json!({"name":"SeasonSearch","seriesId":1}),
        json!({"name":"SeasonSearch","seriesId":1,"seasonNumber":-1}),
        json!({"name":"SeriesSearch","seriesId":1,"seasonNumber":0}),
    ] {
        assert_eq!(request(&wire, "POST", route, Some(invalid)).await.0, 400);
    }
    assert_eq!(
        request(
            &wire,
            "POST",
            "/radarr/api/v3/command",
            Some(series.clone())
        )
        .await
        .0,
        400
    );
    // Like the pinned server, a search that selects nothing completes instead of failing (#336).
    let (status, nothing) = request(&wire, "POST", route, Some(season.clone())).await;
    assert_eq!(status, 201, "{nothing}");
    assert_eq!(nothing["status"], "completed");
    assert_eq!(nothing["body"], season);
    assert_eq!(nothing["message"], "No monitored episode needs a search");
    let (status, row) = request(&wire, "POST", route, Some(series.clone())).await;
    assert_eq!(status, 201, "{row}");
    assert_eq!(row["body"], series);
    let path = format!("{route}/{}", row["id"]);
    assert_eq!(get(&wire, &path).await, row);
    assert_eq!(
        // The nested body returned by GET is also a valid retry with the same members.
        request(
            &wire,
            "POST",
            route,
            Some(json!({"name":"SeriesSearch","body":series}))
        )
        .await,
        (201, row.clone())
    );
    assert_eq!(get(&wire, route).await, json!([row, nothing]));
    assert_eq!(get(&wire, "/radarr/api/v3/command").await, json!([]));
    let other = path.replace("sonarr", "radarr");
    assert_eq!(request(&wire, "DELETE", &other, None).await.0, 404);
    // With no monitored season, only aired, individually monitored missing
    // episodes remain. Cutoff work is intentionally excluded from fallback.
    let ids=c.query("SELECT group_concat(episode_id,',') FROM (SELECT episode_id FROM tv_search_members ORDER BY episode_id)",()).await.unwrap().next().await.unwrap().unwrap().get::<String>(0).unwrap();
    assert_eq!(ids, "1,5,18,20");
    assert_eq!(request(&wire, "DELETE", &path, None).await.0, 200);
    let cancelled = get(&wire, &path).await;
    assert_eq!(cancelled["status"], "cancelled");
    assert!(cancelled["ended"].is_string());
    assert!(cancelled.get("started").is_none());
    c.execute(
        "UPDATE seasons SET monitored=1 WHERE series_id=1 AND number=0",
        (),
    )
    .await
    .unwrap();
    let (status, specials) = request(&wire, "POST", route, Some(season.clone())).await;
    assert_eq!(status, 201, "{specials}");
    assert_eq!(specials["body"], season);
    assert_ne!(specials["id"], row["id"]);
    assert_eq!(search_rows(&c).await, 5);
}

#[tokio::test]
async fn title_sorts_ignore_leading_articles_in_both_domains() {
    let app = app().await;
    let c = app.db.connect().await.unwrap();
    c.execute_batch(
        "INSERT INTO series(id,title,path,runtime) VALUES
           (1,'The Wire','/tv/1',45),(2,'Severance','/tv/2',45),(3,'An Idiot Abroad','/tv/3',45);
         INSERT INTO seasons(series_id,number,monitored) VALUES(1,1,1),(2,1,1),(3,1,1);
         INSERT INTO episodes(id,series_id,season,number,title,monitored,air_date_utc) VALUES
           (11,1,1,1,'One',1,'2020-01-01T00:00:00Z'),
           (12,2,1,1,'One',1,'2020-01-01T00:00:00Z'),
           (13,3,1,1,'One',1,'2020-01-01T00:00:00Z');
         INSERT INTO movie_metadata(id,tmdb_id,title,year,status,digital_release) VALUES
           (1,1,'The Thing',1982,'released','2018-06-01 00:00:00'),
           (2,2,'Sicario',2015,'released','2018-06-01 00:00:00'),
           (3,3,'A Hard Day',2014,'released','2018-06-01 00:00:00');
         INSERT INTO movies(id,metadata_id,path,monitored) VALUES
           (21,1,'/movies/1',1),(22,2,'/movies/2',1),(23,3,'/movies/3',1);",
    )
    .await
    .unwrap();
    for (route, expected) in [
        (
            "tv/wanted/missing?monitored=all&sort=series_title",
            [13, 12, 11],
        ),
        (
            "movies/wanted/missing?monitored=all&sort=title",
            [23, 22, 21],
        ),
    ] {
        assert_eq!(
            ids(&get(&app.base, &format!("/api/v1/{route}")).await),
            expected,
            "{route}"
        );
    }
}

/// Both applications search a title right after a client adds it that way.
#[tokio::test]
async fn v3_additions_queue_the_requested_search() {
    use axum::{Json, routing::get as route};
    use hrrdarr::{api::MediaDomain, metadata::MetadataClient, v3};
    let app = app().await;
    let profiles = [
        profile(
            &app.base,
            "tv",
            "Shows",
            false,
            json!({"kind":"quality","quality_id":7}),
        )
        .await,
        profile(
            &app.base,
            "movies",
            "Films",
            false,
            json!({"kind":"quality","quality_id":7}),
        )
        .await,
    ];
    let (catalog, _catalog) = serve(
        axum::Router::new()
            .route("/shows/en/101", route(async || {
                Json(json!({"tvdbId":101,"title":"Signal","firstAired":"2020-01-01","runtime":30,"seasons":[{"seasonNumber":1}],
                    "episodes":[{"tvdbId":501,"seasonNumber":1,"episodeNumber":1,"title":"Aired","airDate":"2020-01-01","airDateUtc":"2020-01-01T12:00:00Z"},
                        {"tvdbId":502,"seasonNumber":1,"episodeNumber":2,"title":"Later","airDate":"2099-01-01","airDateUtc":"2099-01-01T12:00:00Z"}]}))
            }))
            .route("/movie/{id}", route(async |axum::extract::Path(id): axum::extract::Path<i64>| {
                // The second film is not out yet, so an unattended search must leave it alone.
                let digital = if id == 101 { "2020-01-01T00:00:00Z" } else { "2099-01-01T00:00:00Z" };
                Json(json!({"tmdbId":id,"title":format!("Film {id}"),"year":2020,"digitalRelease":digital}))
            })),
    )
    .await;
    let catalog = format!("{catalog}/");
    let metadata = std::sync::Arc::new(MetadataClient::with_origins(&catalog, &catalog).unwrap());
    let (wire, _server) = serve(
        axum::Router::new()
            .nest("/sonarr", v3::router(app.db.clone(), MediaDomain::Tv))
            .nest("/radarr", v3::router(app.db.clone(), MediaDomain::Movies))
            .layer(axum::Extension(metadata))
            .layer(axum::Extension(app.client.clone())),
    )
    .await;
    let c = app.db.connect().await.unwrap();
    c.execute(
        "INSERT INTO release_delay_policies VALUES('tv',0,0,0),('movies',0,0,0)",
        (),
    )
    .await
    .unwrap();
    let film = |id: i64| {
        json!({"tmdbId":id,"qualityProfileId":profiles[1],"path":format!("/films/{id}"),"monitored":true,
            "minimumAvailability":"released","addOptions":{"searchForMovie":true}})
    };
    // Without an indexer the title is still added; there is only nothing to search with.
    let (status, row) = request(&wire, "POST", "/radarr/api/v3/movie", Some(film(103))).await;
    assert_eq!(status, 201, "{row}");
    assert_eq!(search_rows(&c).await, 0);
    providers(&app).await;
    let series = json!({"tvdbId":101,"qualityProfileId":profiles[0],"path":"/tv/Signal","monitored":true,
        "seriesType":"standard","addOptions":{"monitor":"all","searchForMissingEpisodes":true}});
    let (status, row) = request(&wire, "POST", "/sonarr/api/v3/series", Some(series)).await;
    assert_eq!(status, 201, "{row}");
    assert_eq!(
        search_rows(&c).await,
        1,
        "only the aired episode is searched"
    );
    for (id, total) in [(101, 2), (102, 2)] {
        let (status, row) = request(&wire, "POST", "/radarr/api/v3/movie", Some(film(id))).await;
        assert_eq!(status, 201, "{row}");
        assert_eq!(search_rows(&c).await, total, "film {id}");
    }
}

#[tokio::test]
async fn v3_wanted_filters_before_admitting_more_than_256_titles() {
    use hrrdarr::{api::MediaDomain, v3};
    let app = app().await;
    seed(&app).await;
    providers(&app).await;
    let (wire, _server) = serve(
        axum::Router::new()
            .nest("/sonarr", v3::router(app.db.clone(), MediaDomain::Tv))
            .nest("/radarr", v3::router(app.db.clone(), MediaDomain::Movies))
            .layer(axum::Extension(app.client.clone())),
    )
    .await;
    let c = app.db.connect().await.unwrap();
    c.execute_batch(
        "INSERT INTO tags(id,media_type,label) VALUES(900,'tv','filter'),(901,'movies','filter');
         INSERT INTO series_tags(series_id,tag_id) VALUES(2,900);
         INSERT INTO movie_tags(movie_id,tag_id) VALUES(4,901);
         UPDATE movie_metadata SET digital_release='2018-06-01 00:00:00' WHERE id=5;",
    )
    .await
    .unwrap();
    let profile = async |owner: &str| -> i64 {
        c.query(
            &format!("SELECT quality_profile_id FROM library_settings WHERE {owner}=1"),
            (),
        )
        .await
        .unwrap()
        .next()
        .await
        .unwrap()
        .unwrap()
        .get(0)
        .unwrap()
    };
    let tv = profile("series_id").await;
    let movies = profile("movie_id").await;
    let send = async |mount: &str, body: Value| {
        request(
            &wire,
            "POST",
            &format!("/{mount}/api/v3/command"),
            Some(body),
        )
        .await
    };
    for (mount, body) in [
        (
            "sonarr",
            json!({"name":"MissingEpisodeSearch","movieIds":[1]}),
        ),
        (
            "radarr",
            json!({"name":"MissingMoviesSearch","seriesTags":[900]}),
        ),
        (
            "sonarr",
            json!({"name":"MissingEpisodeSearch","seriesIds":[0]}),
        ),
        (
            "radarr",
            json!({"name":"MissingMoviesSearch","monitored":"false"}),
        ),
    ] {
        assert_eq!(send(mount, body).await.0, 400);
    }
    for (mount, body) in [
        (
            "sonarr",
            json!({"name":"MissingEpisodeSearch","monitored":false,"seriesIds":[1,2],"seriesTags":[900],"qualityProfileIds":[tv]}),
        ),
        (
            "radarr",
            json!({"name":"MissingMoviesSearch","monitored":false,"movieIds":[4],"movieTags":[901],"qualityProfileIds":[movies]}),
        ),
        (
            "sonarr",
            json!({"name":"CutoffUnmetEpisodeSearch","seriesIds":[4],"qualityProfileIds":[tv]}),
        ),
        (
            "radarr",
            json!({"name":"CutoffUnmetMoviesSearch","movieIds":[5],"qualityProfileIds":[tv]}),
        ),
    ] {
        let (status, row) = send(mount, body.clone()).await;
        assert_eq!(status, 201, "{row}");
        assert_eq!(row["body"], body);
    }
    assert_eq!(search_rows(&c).await, 2);
    let mut rows = c.query("SELECT requested_episode_id,requested_movie_id FROM search_commands ORDER BY requested_episode_id", ()).await.unwrap();
    assert_eq!(
        rows.next().await.unwrap().unwrap().get::<i64>(1).unwrap(),
        4
    );
    assert_eq!(
        rows.next().await.unwrap().unwrap().get::<i64>(0).unwrap(),
        8
    );
    drop(rows);
    c.execute_batch(
        "WITH RECURSIVE n(i) AS (VALUES(100) UNION ALL SELECT i+1 FROM n WHERE i<356)
         INSERT INTO episodes(id,series_id,season,number,title,monitored,air_date_utc)
         SELECT i,2,1,i,'Another episode',0,'2020-01-01T00:00:00Z' FROM n;",
    )
    .await
    .unwrap();
    let (status, row) = send(
        "sonarr",
        json!({"name":"MissingEpisodeSearch","monitored":false,"seriesIds":[2]}),
    )
    .await;
    assert_eq!(status, 201, "{row}");
    assert_eq!(search_rows(&c).await, 259);
}

/// Every command name the pinned clients send reaches its native operation, in its own domain.
#[tokio::test]
async fn v3_commands_start_the_native_operation_they_name() {
    use hrrdarr::{api::MediaDomain, v3};
    let app = app().await;
    seed(&app).await;
    let (wire, _server) = serve(
        axum::Router::new()
            .nest("/sonarr", v3::router(app.db.clone(), MediaDomain::Tv))
            .nest("/radarr", v3::router(app.db.clone(), MediaDomain::Movies))
            .layer(axum::Extension(app.client.clone())),
    )
    .await;
    let c = app.db.connect().await.unwrap();
    let send = async |mount: &str, body: Value| {
        let route = format!("/{mount}/api/v3/command");
        request(&wire, "POST", &route, Some(body)).await
    };
    // An unusable search names the reason instead of a storage-style message.
    let (status, refused) = send("radarr", json!({"name":"MoviesSearch","movieIds":[1]})).await;
    assert_eq!(status, 409, "{refused}");
    assert_eq!(refused["errorCode"], "search_source_unavailable");
    assert!(refused["message"].as_str().unwrap().contains("indexer"));
    providers(&app).await;

    // Explicit searches cover unmonitored titles; episode 1 and movie 1 stay separate targets.
    for (mount, body, count) in [
        (
            "sonarr",
            json!({"name":"EpisodeSearch","episodeIds":[1,7]}),
            2,
        ),
        ("radarr", json!({"name":"MoviesSearch","movieIds":[1,4]}), 4),
    ] {
        let (status, row) = send(mount, body.clone()).await;
        assert_eq!(status, 201, "{row}");
        assert_eq!(row["name"], body["name"]);
        assert_eq!(row["body"], body);
        assert_eq!(row["status"], "queued");
        assert_eq!(search_rows(&c).await, count);
        // A repeat follows the active searches, and only their own command cancels them.
        let (status, repeat) = send(mount, body).await;
        assert_eq!(status, 201, "{repeat}");
        assert_eq!(search_rows(&c).await, count);
        let path = |row: &Value| format!("/{mount}/api/v3/command/{}", row["id"]);
        assert_eq!(request(&wire, "DELETE", &path(&repeat), None).await.0, 200);
        assert_eq!(get(&wire, &path(&row)).await, row);
        let other = path(&row).replace(
            mount,
            if mount == "sonarr" {
                "radarr"
            } else {
                "sonarr"
            },
        );
        assert_eq!(request(&wire, "GET", &other, None).await.0, 404);
        assert_eq!(request(&wire, "DELETE", &path(&row), None).await.0, 200);
        let cancelled = get(&wire, &path(&row)).await;
        assert_eq!(cancelled["status"], "cancelled");
        assert!(cancelled["ended"].is_string());
    }

    // Bulk searches select monitored, wanted and available titles only.
    c.execute("DELETE FROM search_commands", ()).await.unwrap();
    let targets = async |column: &str| {
        let sql = format!(
            "SELECT coalesce(group_concat(t,','),'') FROM (SELECT {column} AS t FROM search_commands WHERE {column} IS NOT NULL ORDER BY t)"
        );
        c.query(&sql, ())
            .await
            .unwrap()
            .next()
            .await
            .unwrap()
            .unwrap()
            .get::<String>(0)
            .unwrap()
    };
    let missing = json!({"name":"MissingEpisodeSearch","seriesId":4});
    let (status, row) = send("sonarr", missing).await;
    assert_eq!(status, 201, "{row}");
    assert_eq!(row["status"], "completed");
    assert_eq!(row["message"], "No monitored title needs a search");
    assert_eq!(targets("requested_episode_id").await, "");
    let (status, row) = send("radarr", json!({"name":"MissingMoviesSearch"})).await;
    assert_eq!(status, 201, "{row}");
    // Movie 2 is not released, movie 3 has no year and movie 4 is not monitored.
    assert_eq!(targets("requested_movie_id").await, "1");
    // Movies without release dates are not available yet, so a wanted one needs a date.
    c.execute(
        "UPDATE movie_metadata SET digital_release='2018-06-01 00:00:00' WHERE id=5",
        (),
    )
    .await
    .unwrap();
    for (mount, name) in [
        ("sonarr", "MissingEpisodeSearch"),
        ("sonarr", "CutoffUnmetEpisodeSearch"),
        ("radarr", "CutoffUnmetMoviesSearch"),
    ] {
        let before = search_rows(&c).await;
        let (status, row) = send(mount, json!({"name":name})).await;
        assert_eq!(status, 201, "{name}: {row}");
        assert_eq!(row["status"], "queued", "{name}: {row}");
        assert!(search_rows(&c).await > before, "{name}");
    }
    // Queued TV searches carry their scope, so an episode that stops being wanted is skipped.
    let unscoped = "SELECT count(*) FROM search_commands s WHERE s.media_type='tv' AND NOT EXISTS(SELECT 1 FROM wanted_tv_scopes w WHERE w.command_id=s.id)";
    let mut found = c.query(unscoped, ()).await.unwrap();
    let count: i64 = found.next().await.unwrap().unwrap().get(0).unwrap();
    assert_eq!(count, 0);
    // An open cursor would pin this connection to the rows it saw first.
    drop(found);

    let rows = async |table: &str| {
        c.query(&format!("SELECT count(*) FROM {table}"), ())
            .await
            .unwrap()
            .next()
            .await
            .unwrap()
            .unwrap()
            .get::<i64>(0)
            .unwrap()
    };
    // Unmonitored series: accepted, nothing searched, and the answer says why.
    let (status, row) = send("sonarr", json!({"name":"SeriesSearch","seriesId":2})).await;
    assert_eq!(status, 201, "{row}");
    assert_eq!(
        row["message"],
        "The series is not monitored, so nothing was searched"
    );
    let (tv, movies) = ("sonarr", "radarr");
    for (mount, body, table) in [
        (
            tv,
            json!({"name":"RenameSeries","seriesIds":[1]}),
            "rename_commands",
        ),
        (
            movies,
            json!({"name":"RenameMovie","movieIds":[1]}),
            "rename_commands",
        ),
        (
            tv,
            json!({"name":"RenameFiles","seriesId":1,"files":[1]}),
            "rename_commands",
        ),
        (
            tv,
            json!({"name":"DownloadedEpisodesScan","path":"/done/show"}),
            "downloaded_scan_commands",
        ),
        (
            movies,
            json!({"name":"DownloadedMoviesScan","path":"/done/film","importMode":"Move"}),
            "downloaded_scan_commands",
        ),
        // No schedule exists; the RSS switch of the indexer is enough.
        (tv, json!({"name":"RssSync"}), "rss_commands"),
        (movies, json!({"name":"RssSync"}), "rss_commands"),
        (tv, json!({"name":"CheckHealth"}), "health_commands"),
        (
            movies,
            json!({"name":"RefreshCollections"}),
            "collection_refresh_commands",
        ),
        (tv, json!({"name":"RefreshSeries"}), "system_task_passes"),
        (
            movies,
            json!({"name":"refreshmovie","movieIds":[]}),
            "system_task_passes",
        ),
    ] {
        let before = rows(table).await;
        let (status, row) = send(mount, body.clone()).await;
        assert_eq!(status, 201, "{body}: {row}");
        assert_eq!(rows(table).await, before + 1, "{body}");
        let path = format!("/{mount}/api/v3/command/{}", row["id"]);
        assert_eq!(get(&wire, &path).await, row);
        let listed = get(&wire, &format!("/{mount}/api/v3/command")).await;
        assert!(listed.as_array().unwrap().contains(&row), "{body}");
        if table == "rename_commands" {
            // One title has at most one rename waiting, and no worker runs here to finish it.
            assert_eq!(request(&wire, "DELETE", &path, None).await.0, 200);
            assert_eq!(get(&wire, &path).await["status"], "cancelled", "{body}");
        }
    }
    // Work both applications may wait for is shared rather than repeated.
    let (_, shared) = send(movies, json!({"name":"CheckHealth"})).await;
    assert_eq!(rows("health_commands").await, 1);
    let path = format!("/{movies}/api/v3/command/{}", shared["id"]);
    assert_eq!(request(&wire, "DELETE", &path, None).await.0, 200);
    assert_eq!(get(&wire, &path).await["status"], shared["status"]);

    // Asking for a refresh that already runs on schedule hurries it along. It stays the schedule's.
    let refresh = json!({"name":"RefreshMonitoredDownloads"});
    let (status, own) = send(tv, refresh.clone()).await;
    assert_eq!((status, rows("commands").await), (201, 1), "{own}");
    let path = format!("/{tv}/api/v3/command/{}", own["id"]);
    assert_eq!(request(&wire, "DELETE", &path, None).await.0, 200);
    assert_eq!(get(&wire, &path).await["status"], "cancelled");
    let scheduled = uuid::Uuid::new_v4().to_string();
    c.execute(
        "INSERT INTO commands(id,name,provider_id,media_type,provider_revision,priority,status,attempts,next_attempt_at,created_at,items_observed,origin,manual_bypass)
         SELECT ?,name,provider_id,media_type,provider_revision,priority,'queued',0,created_at,created_at,0,'automatic',0 FROM commands",
        [scheduled.as_str()],
    )
    .await
    .unwrap();
    let (status, followed) = send(tv, refresh).await;
    assert_eq!((status, rows("commands").await), (201, 2), "{followed}");
    let path = format!("/{tv}/api/v3/command/{}", followed["id"]);
    assert_eq!(request(&wire, "DELETE", &path, None).await.0, 200);
    let mut found = c
        .query(
            "SELECT status,manual_bypass FROM commands WHERE id=?",
            [scheduled],
        )
        .await
        .unwrap();
    let found = found.next().await.unwrap().unwrap();
    assert_eq!(found.get::<String>(0).unwrap(), "queued");
    assert_eq!(found.get::<i64>(1).unwrap(), 1);

    // A backup needs the signed-in administrator, whom this router never has.
    let (status, row) = send(tv, json!({"name":"backup"})).await;
    assert_eq!(status, 403, "{row}");
    assert_eq!(rows("backup_commands").await, 0);

    // Nothing configured is a completed command, not an error.
    c.execute("UPDATE provider_scopes SET enable_rss=0", ())
        .await
        .unwrap();
    for name in ["ImportListSync", "RssSync"] {
        let (status, row) = send(tv, json!({"name":name})).await;
        assert_eq!(status, 201, "{row}");
        assert_eq!(row["status"], "completed", "{row}");
        assert!(row["message"].is_string());
    }
    for (mount, body, property) in [
        (tv, json!({"name":"MoviesSearch","movieIds":[1]}), "name"),
        (tv, json!({"name":"Unknown"}), "name"),
        (tv, json!({"name":"EpisodeSearch"}), "episodeIds"),
        (
            tv,
            json!({"name":"EpisodeSearch","episodeIds":[1,1]}),
            "episodeIds",
        ),
        (movies, json!({"name":"RssSync","indexer":1}), "indexer"),
        (movies, json!({"name":"DownloadedMoviesScan"}), "path"),
    ] {
        let (status, row) = send(mount, body.clone()).await;
        assert_eq!(status, 400, "{body}: {row}");
        assert_eq!(row[0]["propertyName"], property, "{body}");
    }
    let (_, row) = send(tv, json!({"name":"Unknown"})).await;
    assert_eq!(row[0]["errorMessage"], "Unsupported command 'Unknown'");
}

/// A receipt that holds `target` in the state a finished submission leaves, like a real grab.
async fn submitting(
    c: &libsql::Connection,
    media: &str,
    target: i64,
    indexer: &Value,
    client: &Value,
) -> (String, String) {
    let id = uuid::Uuid::new_v4().to_string();
    let command = format!(
        "00000000-0000-4000-8000-00000000000{}",
        u8::from(media == "tv")
    );
    c.execute(
        "INSERT OR IGNORE INTO rss_commands(id,name,media_type,next_attempt_at,created_at,indexer_id,indexer_revision,client_id,client_revision)
         VALUES(?,'rss_sync',?,0,1,?,?,?,?)",
        libsql::params![
            command.clone(),
            media,
            indexer["id"].as_str().unwrap(),
            indexer["revision"].as_i64().unwrap(),
            client["id"].as_str().unwrap(),
            client["revision"].as_i64().unwrap()
        ],
    )
    .await
    .unwrap();
    let hash = format!("{:0>40}", id.replace('-', ""));
    let (series, movie, kind) = match media {
        "tv" => (
            "(SELECT series_id FROM episodes WHERE id=?3)",
            "NULL",
            "episode",
        ),
        _ => ("NULL", "?3", "movie"),
    };
    c.execute(
        &format!(
            "INSERT INTO rss_candidates(id,command_id,media_type,indexer_id,indexer_revision,client_id,client_revision,
               fingerprint,title,private_payload,series_id,movie_id,status,decision_reasons_json,created_at,updated_at)
             SELECT ?1,id,media_type,indexer_id,indexer_revision,client_id,client_revision,
               lower(hex(randomblob(32))),?2||' release '||?3,zeroblob(29),{series},{movie},'pending','[]',1,1
             FROM rss_commands WHERE id=?4"
        ),
        libsql::params![id.clone(), media, target, command],
    )
    .await
    .unwrap();
    if media == "tv" {
        c.execute(
            "INSERT INTO rss_candidate_episodes(candidate_id,series_id,episode_id) SELECT ?,series_id,id FROM episodes WHERE id=?",
            libsql::params![id.clone(), target],
        )
        .await
        .unwrap();
    }
    c.execute_batch(&format!(
        "UPDATE rss_candidates SET status='prepared',submission_identity_json=json_object('version',1,
           'target',json_object('media_type','{kind}','id',{target}),'hashes',json_array('{hash}'),
           'settings_fingerprint',printf('%064x',1),'payload_sha256',fingerprint) WHERE id='{id}';
         INSERT INTO rss_hash_claims(client_id,hash,candidate_id) SELECT client_id,'{hash}',id FROM rss_candidates WHERE id='{id}';
         UPDATE rss_candidates SET status='submitting',private_payload=NULL WHERE id='{id}';"
    ))
    .await
    .unwrap();
    (id, hash)
}

async fn hold(
    c: &libsql::Connection,
    media: &str,
    target: i64,
    indexer: &Value,
    client: &Value,
) -> String {
    let (id, _) = submitting(c, media, target, indexer, client).await;
    c.execute(
        "UPDATE rss_candidates SET status='needs_attention',error_code='presence_unconfirmed' WHERE id=?",
        [id.clone()],
    )
    .await
    .unwrap();
    id
}

#[tokio::test]
async fn v3_downloaded_scans_bind_only_the_named_domains_receipt() {
    use hrrdarr::{api::MediaDomain, v3};
    let app = app().await;
    seed(&app).await;
    let (indexer, client) = providers(&app).await;
    let c = app.db.connect().await.unwrap();
    let (wire, _server) = serve(
        axum::Router::new()
            .nest("/sonarr", v3::router(app.db.clone(), MediaDomain::Tv))
            .nest("/radarr", v3::router(app.db.clone(), MediaDomain::Movies)),
    )
    .await;
    for (media, mount, name, other, wrong) in [
        (
            "tv",
            "sonarr",
            "DownloadedEpisodesScan",
            "radarr",
            "DownloadedMoviesScan",
        ),
        (
            "movies",
            "radarr",
            "DownloadedMoviesScan",
            "sonarr",
            "DownloadedEpisodesScan",
        ),
    ] {
        let (id, hash) = submitting(&c, media, 1, &indexer, &client).await;
        c.execute(
            "UPDATE rss_candidates SET status='observed',observed_hash=? WHERE id=?",
            libsql::params![hash.clone(), id],
        )
        .await
        .unwrap();
        let route = format!("/{mount}/api/v3/command");
        for (case, download) in [
            ("known", Some(hash.to_ascii_uppercase())),
            ("missing", None),
            ("unknown", Some("f".repeat(40))),
        ] {
            let path = format!("/done/{media}/{case}");
            let mut body = json!({"name":name,"path":path});
            if let Some(download) = download {
                body["downloadClientId"] = json!(download);
            }
            let (status, row) = request(&wire, "POST", &route, Some(body.clone())).await;
            assert_eq!(status, 201, "{row}");
            assert_eq!(row["body"], body);
            assert_eq!(get(&wire, &format!("{route}/{}", row["id"])).await, row);
            let saved = c.query(
                "SELECT requested_provider_id,requested_remote_id FROM downloaded_scan_commands WHERE source_path=?",
                [path],
            ).await.unwrap().next().await.unwrap().unwrap();
            let known = case == "known";
            assert_eq!(
                saved.get::<Option<String>>(0).unwrap(),
                known.then(|| client["id"].as_str().unwrap().to_owned())
            );
            assert_eq!(
                saved.get::<Option<String>>(1).unwrap(),
                known.then(|| hash.clone())
            );
        }
        for (mount, body) in [
            (
                other,
                json!({"name":wrong,"path":"/done/rejected","downloadClientId":hash}),
            ),
            (
                mount,
                json!({"name":name,"path":"/done/rejected","downloadClientId":42}),
            ),
        ] {
            let route = format!("/{mount}/api/v3/command");
            let (status, row) = request(&wire, "POST", &route, Some(body)).await;
            assert_eq!(status, 400, "{row}");
        }
    }
}

// #380: a title that a download holds cannot take another release. The lists name that download,
// and no search asks an indexer for it, whether the title was selected or not.
#[tokio::test]
async fn held_titles_name_their_download_and_are_never_searched() {
    let app = app().await;
    seed(&app).await;
    let (indexer, client) = providers(&app).await;
    let c = app.db.connect().await.unwrap();
    // Episode 1 and movie 1 are held by different downloads although their IDs are equal. Movie 2
    // is held too, but it is not available yet.
    let episode = hold(&c, "tv", 1, &indexer, &client).await;
    let movie = hold(&c, "movies", 1, &indexer, &client).await;
    hold(&c, "movies", 2, &indexer, &client).await;
    for (media, receipt, free) in [("tv", &episode, 18), ("movies", &movie, 4)] {
        for filter in ["monitored=all", "monitored=all&availability=available"] {
            if media == "tv" && filter.contains("availability") {
                continue;
            }
            let page = get(
                &app.base,
                &format!("/api/v1/{media}/wanted/missing?{filter}"),
            )
            .await;
            assert_eq!(
                item_by_id(&page, 1)["held_by"],
                json!({"receipt_id":receipt,"title":format!("{media} release 1")}),
                "{page}"
            );
            assert!(item_by_id(&page, free)["held_by"].is_null(), "{page}");
        }
    }
    let search = async |media: &str, kind: &str, selection: Value| {
        let body = search_body(
            &uuid::Uuid::new_v4().to_string(),
            kind,
            selection,
            &indexer,
            &client,
        );
        let path = format!("/api/v1/{media}/wanted/search");
        let (status, receipt) = request(&app.base, "POST", &path, Some(body.clone())).await;
        assert_eq!(status, 202, "{receipt}");
        // A replay reports the same reason.
        let (status, replay) = request(&app.base, "POST", &path, Some(body)).await;
        assert_eq!(status, 202, "{replay}");
        assert_eq!(replay["skipped_held"], receipt["skipped_held"]);
        let (matched, skipped, admitted) = counts(&receipt);
        assert_eq!(skipped, Some(0), "{receipt}");
        assert_eq!(matched, admitted, "{receipt}");
        let mut ids: Vec<i64> = command_targets(&receipt).iter().map(|t| t.1).collect();
        ids.sort_unstable();
        c.execute(
            "UPDATE search_commands SET status='cancelled',completed_at=unixepoch() WHERE status='queued'",
            (),
        )
        .await
        .unwrap();
        (
            ids,
            receipt["skipped_held"].as_i64().unwrap(),
            receipt["deferred"].as_i64().unwrap(),
        )
    };
    // Selected titles, on their own and next to one that is free.
    assert_eq!(
        search("tv", "missing", json!({"kind":"ids","ids":[1]})).await,
        (vec![], 1, 0)
    );
    assert_eq!(
        search("tv", "missing", json!({"kind":"ids","ids":[1,18]})).await,
        (vec![18], 1, 0)
    );
    assert_eq!(
        search("movies", "missing", json!({"kind":"ids","ids":[1,4]})).await,
        (vec![4], 1, 0)
    );
    // Whole lists. Held titles are not work that a later batch could reach.
    assert_eq!(
        search(
            "tv",
            "missing",
            json!({"kind":"all","monitored":"monitored"})
        )
        .await,
        (vec![5, 18], 1, 0)
    );
    assert_eq!(
        search("movies", "missing", json!({"kind":"all","monitored":"all"})).await,
        (vec![4], 2, 0)
    );
    assert_eq!(
        search(
            "movies",
            "missing",
            json!({"kind":"all","monitored":"all","availability":"available"})
        )
        .await,
        (vec![4], 1, 0)
    );
    // Series and season groups.
    assert_eq!(
        search("tv", "missing", json!({"kind":"series","series_id":1})).await,
        (vec![5, 18], 1, 0)
    );
    assert_eq!(
        search(
            "tv",
            "missing",
            json!({"kind":"season","series_id":1,"season":0})
        )
        .await,
        (vec![5], 0, 0)
    );
    // A download that failed holds nothing any more.
    c.execute(
        "UPDATE rss_candidates SET status='cancelled',decision_reasons_json='[\"released_by_user\"]',error_code=NULL WHERE id=?",
        [episode],
    )
    .await
    .unwrap();
    assert!(item_by_id(&get(&app.base, "/api/v1/tv/wanted/missing").await, 1)["held_by"].is_null());
    assert_eq!(
        search("tv", "missing", json!({"kind":"ids","ids":[1]})).await,
        (vec![1], 0, 0)
    );

    // V3 searches say why nothing starts, for one series as well as for the whole library.
    use hrrdarr::{api::MediaDomain, v3};
    let (wire, _server) = serve(
        axum::Router::new()
            .nest("/sonarr", v3::router(app.db.clone(), MediaDomain::Tv))
            .nest("/radarr", v3::router(app.db.clone(), MediaDomain::Movies))
            .layer(axum::Extension(app.client.clone())),
    )
    .await;
    for id in [1, 5, 18] {
        hold(&c, "tv", id, &indexer, &client).await;
    }
    for (mount, body) in [
        (
            "sonarr",
            json!({"name":"MissingEpisodeSearch","seriesId":1}),
        ),
        ("sonarr", json!({"name":"MissingEpisodeSearch"})),
        ("radarr", json!({"name":"MissingMoviesSearch"})),
    ] {
        let path = format!("/{mount}/api/v3/command");
        let (status, row) = request(&wire, "POST", &path, Some(body.clone())).await;
        assert_eq!(status, 201, "{body}: {row}");
        assert_eq!(row["status"], "completed", "{body}: {row}");
        assert_eq!(
            row["message"], "Every monitored title that needs a search already has a download",
            "{body}: {row}"
        );
    }
}

#[tokio::test]
async fn wanted_search_and_v3_commands_support_multi_indexer_and_tagged_indexer_union() {
    let app = app().await;
    seed(&app).await;
    let c = app.db.connect().await.unwrap();
    // Make series 3 episode 9 aired with known runtime so two distinct series (1 & 3) are missing.
    // Make movie 4 monitored so two distinct movies (1 & 4) are missing.
    c.execute_batch(
        "UPDATE series SET runtime=30 WHERE id=3;
         UPDATE movies SET monitored=1 WHERE id=4;
         UPDATE movie_metadata SET digital_release='2018-06-01 00:00:00' WHERE id=5;
         INSERT INTO tags(id,media_type,label) VALUES
            (1,'tv','tag-a'),(2,'tv','tag-b'),
            (3,'movies','tag-a'),(4,'movies','tag-b');
         INSERT INTO series_tags(series_id,tag_id) VALUES(1,1),(3,2);
         INSERT INTO movie_tags(movie_id,tag_id) VALUES(1,3),(4,4),(5,3);",
    )
    .await
    .unwrap();

    // Register 3 indexers (Tag 1, Tag 2, Untagged) + 1 download client.
    let add_provider = |name: &str, settings: Value, priority: i64| {
        let base = app.base.clone();
        let name = name.to_owned();
        async move {
            let (status, value) = request(
                &base,
                "POST",
                "/api/v1/providers",
                Some(json!({
                    "name": name,
                    "enabled": true,
                    "priority": priority,
                    "settings": settings
                })),
            )
            .await;
            assert_eq!(status, 201, "{value}");
            value
        }
    };
    let torznab = json!({
        "implementation": "torznab",
        "endpoint": app.remote,
        "tv": {"categories": [5030], "anime_categories": []},
        "movies": {"categories": [2030]}
    });
    let idx_tag_a = add_provider("Idx Tag A", torznab.clone(), 1).await;
    let idx_tag_b = add_provider("Idx Tag B", torznab.clone(), 2).await;
    let idx_global = add_provider("Idx Global", torznab, 3).await;
    let _client = add_provider(
        "Owned qBit",
        json!({
            "implementation": "qbittorrent",
            "endpoint": app.remote,
            "tv": {"category": "tv", "imported_category": null, "recent_priority": 0, "older_priority": 0},
            "movies": {"category": "movies", "imported_category": null, "recent_priority": 0, "older_priority": 0}
        }),
        1,
    )
    .await;
    c.execute_batch(&format!(
        "INSERT INTO provider_scope_tags(provider_id,media_type,tag_id) VALUES
            ('{}','tv',1),('{}','movies',3),
            ('{}','tv',2),('{}','movies',4);",
        idx_tag_a["id"].as_str().unwrap(),
        idx_tag_a["id"].as_str().unwrap(),
        idx_tag_b["id"].as_str().unwrap(),
        idx_tag_b["id"].as_str().unwrap(),
    ))
    .await
    .unwrap();

    // Native multi-indexer Wanted search (omitted `indexer_id`/`indexer_revision`) applies the
    // tagged-indexer union per target: tag-a targets get [Idx Tag A, Idx Global], tag-b targets
    // get [Idx Tag B, Idx Global].
    for (media, target_a, target_b) in [("tv", 1i64, 9i64), ("movies", 1i64, 4i64)] {
        let req_id = uuid::Uuid::new_v4().to_string();
        let body = json!({
            "request_id": req_id,
            "kind": "missing",
            "selection": {"kind": "ids", "ids": [target_a, target_b]},
            "priority": "normal"
        });
        let path = format!("/api/v1/{media}/wanted/search");
        let (status, receipt) = request(&app.base, "POST", &path, Some(body.clone())).await;
        assert_eq!(status, 202, "{media}: {receipt}");
        assert_eq!(receipt["admitted"], 2, "{media}: {receipt}");

        // Replay with same request_id + body succeeds idempotently; changed body conflicts 409.
        let (status, replay) = request(&app.base, "POST", &path, Some(body.clone())).await;
        assert_eq!(status, 202, "{replay}");
        assert_eq!(replay["commands"], receipt["commands"]);
        let mut mutated = body;
        mutated["selection"] = json!({"kind": "ids", "ids": [target_a]});
        assert_eq!(
            request(&app.base, "POST", &path, Some(mutated)).await.0,
            409
        );

        let cmds = receipt["commands"].as_array().unwrap();
        for (target_id, expected_tagged) in [
            (target_a, idx_tag_a["id"].as_str().unwrap()),
            (target_b, idx_tag_b["id"].as_str().unwrap()),
        ] {
            let cmd = cmds
                .iter()
                .find(|entry| entry["target"]["id"].as_i64() == Some(target_id))
                .expect("target admitted");
            let cmd_id = cmd["command_id"].as_str().unwrap();
            let mut rows = c
                .query(
                    "SELECT indexer_id FROM search_command_indexers WHERE command_id=? ORDER BY position",
                    [cmd_id],
                )
                .await
                .unwrap();
            let mut indexers = Vec::new();
            while let Some(r) = rows.next().await.unwrap() {
                indexers.push(r.get::<String>(0).unwrap());
            }
            assert_eq!(
                indexers,
                vec![
                    expected_tagged.to_owned(),
                    idx_global["id"].as_str().unwrap().to_owned()
                ],
                "{media} target {target_id} gets tagged + global indexer union"
            );
        }
        c.execute(
            "UPDATE search_commands SET status='cancelled',completed_at=unixepoch() WHERE status='queued'",
            (),
        )
        .await
        .unwrap();
    }

    // V3 search commands (`EpisodeSearch`, `MoviesSearch`, `MissingEpisodeSearch`,
    // `CutoffUnmetEpisodeSearch`, `MissingMoviesSearch`, `CutoffUnmetMoviesSearch`) fan out
    // across all compatible indexers via `search_command_indexers`.
    use hrrdarr::{api::MediaDomain, v3};
    let (wire, _server) = serve(
        axum::Router::new()
            .nest("/sonarr", v3::router(app.db.clone(), MediaDomain::Tv))
            .nest("/radarr", v3::router(app.db.clone(), MediaDomain::Movies))
            .layer(axum::Extension(app.client.clone())),
    )
    .await;
    for (mount, body) in [
        (
            "sonarr",
            json!({"name": "EpisodeSearch", "episodeIds": [1]}),
        ),
        ("radarr", json!({"name": "MoviesSearch", "movieIds": [1]})),
        (
            "sonarr",
            json!({"name": "MissingEpisodeSearch", "seriesId": 1}),
        ),
        (
            "sonarr",
            json!({"name": "CutoffUnmetEpisodeSearch", "seriesId": 1}),
        ),
        ("radarr", json!({"name": "MissingMoviesSearch"})),
        ("radarr", json!({"name": "CutoffUnmetMoviesSearch"})),
    ] {
        let (status, row) = request(
            &wire,
            "POST",
            &format!("/{mount}/api/v3/command"),
            Some(body.clone()),
        )
        .await;
        assert_eq!(status, 201, "{body}: {row}");
        let mut rows = c
            .query(
                "SELECT count(*) FROM search_command_indexers WHERE command_id IN (SELECT id FROM search_commands WHERE status='queued')",
                (),
            )
            .await
            .unwrap();
        let count = rows.next().await.unwrap().unwrap().get::<i64>(0).unwrap();
        assert!(
            count >= 2,
            "{body} must populate search_command_indexers with all compatible indexers (got {count})"
        );
        c.execute(
            "UPDATE search_commands SET status='cancelled',completed_at=unixepoch() WHERE status='queued'",
            (),
        )
        .await
        .unwrap();
    }
}
