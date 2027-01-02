//! Command/worker integration tests for #895 metadata parity:
//! - TV metadata refresh passing persisted `season_type` to SkyHook v2 & invalidating on change
//! - Sonarr Cloud `v1/scenemapping` & `v1/dailyseries` + TheXEM partial/shared/`scene_2` preservation
//! - Incremental `movie/changed?since=` scheduled refresh with full-pass fallback
use axum::{
    Json, Router,
    extract::{OriginalUri, Path, Query, State},
    http::StatusCode,
    response::IntoResponse,
    routing::get,
};
use hrrdarr::{commands, db::Database, library, metadata::MetadataClient, parse, providers};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU8, Ordering},
    },
    time::Duration,
};
use tokio::task::JoinHandle;

struct Scratch(PathBuf);
impl Scratch {
    fn new(tag: &str) -> Self {
        let p = std::env::temp_dir().join(format!("hrrdarr-{tag}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&p).unwrap();
        Self(p)
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

async fn serve(app: Router) -> (String, JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (base, task)
}

async fn send(method: &str, url: &str, body: Value) -> (u16, Value) {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .build()
        .unwrap();
    let req = client.request(method.parse().unwrap(), url);
    let req = if body.is_null() {
        req
    } else {
        req.header("content-type", "application/json")
            .body(body.to_string())
    };
    let resp = req.send().await.unwrap();
    let code = resp.status().as_u16();
    let text = resp.text().await.unwrap();
    let parsed = if text.is_empty() {
        Value::Null
    } else {
        serde_json::from_str(&text).unwrap_or(Value::String(text))
    };
    (code, parsed)
}

async fn defer_non_metadata_jobs(db: &Database) {
    db.connect()
        .await
        .unwrap()
        .execute_batch(
            "UPDATE backup_settings SET next_backup_at=unixepoch()+86400;
             UPDATE health_lifecycle SET grace_due_at=unixepoch()+86400,next_scheduled_at=unixepoch()+86400;
             UPDATE health_checks SET due_at=unixepoch()+86400 WHERE due_at IS NOT NULL;
             UPDATE library_refresh_schedules SET next_run_at=unixepoch()+86400;",
        )
        .await
        .unwrap();
}

struct SeasonOrderMock {
    calls: Mutex<Vec<String>>,
    hold_next: AtomicBool,
    started: tokio::sync::Notify,
    release: tokio::sync::Semaphore,
}

impl Default for SeasonOrderMock {
    fn default() -> Self {
        Self {
            calls: Mutex::new(Vec::new()),
            hold_next: AtomicBool::new(false),
            started: tokio::sync::Notify::new(),
            release: tokio::sync::Semaphore::new(0),
        }
    }
}

#[tokio::test]
async fn tv_refresh_passes_persisted_season_type_and_invalidates_in_flight_on_change() {
    let scratch = Scratch::new("cmd-season-type");
    let tv_dir = scratch.0.join("tv");
    std::fs::create_dir(&tv_dir).unwrap();
    let mock = Arc::new(SeasonOrderMock::default());
    let (mock_origin, mock_task) = serve(
        Router::new()
            .route(
                "/v2/tvdb/shows/eng/101/{order}",
                get(
                    |State(s): State<Arc<SeasonOrderMock>>, Path(order): Path<String>| async move {
                        s.calls.lock().unwrap().push(order.clone());
                        if s.hold_next.swap(false, Ordering::SeqCst) {
                            s.started.notify_one();
                            s.release.acquire().await.unwrap().forget();
                        }
                        let (season, num, title) = match order.as_str() {
                            "absolute" => (1, 14, "Absolute Ep 14"),
                            "dvd" => (2, 1, "DVD Ep 1"),
                            _ => (1, 1, "Official Pilot"),
                        };
                        // SkyHook v2 returns episodes already ordered in the requested seasonType
                        // without legacy dvdSeason/dvdEpisodeNumber fields.
                        Json(json!({
                            "tvdbId": 101,
                            "title": format!("Show ({order})"),
                            "seasonTypes":[{"type":"dvd","name":"DVD","seasonNumbers":[2],"episodeCount":1}],
                            "seasons": [{"seasonNumber": season, "title": format!("Season {order}")}],
                            "episodes": [{"tvdbId": 501, "seasonNumber": season, "episodeNumber": num, "title": title}]
                        }))
                    },
                ),
            )
            .with_state(mock.clone()),
    )
    .await;

    let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
    let client = Arc::new(
        MetadataClient::with_origins(
            &format!("{mock_origin}/v2/tvdb/"),
            &format!("{mock_origin}/"),
        )
        .unwrap(),
    );
    let (providers_router, refresh) = providers::router_with_refresh(db.clone(), None);
    let (base, app_task) = serve(
        providers_router
            .merge(commands::router(db.clone()))
            .merge(library::router(db.clone()))
            .merge(library::metadata_router(db.clone(), client.clone())),
    )
    .await;
    let driver = Arc::new(
        commands::start_driven_with_metadata(db.clone(), refresh, client)
            .await
            .unwrap(),
    );
    defer_non_metadata_jobs(&db).await;

    // Add series with alternate season_type='absolute'.
    let (code, added) = send(
        "POST",
        &format!("{base}/api/v1/tv/series/lookup"),
        json!({"tvdb_id": 101, "path": tv_dir, "settings": {"season_type": "absolute"}}),
    )
    .await;
    assert_eq!(code, 201, "{added}");

    // Targeted refresh requests `/v2/tvdb/shows/eng/101/absolute` and reconciles cleanly.
    let (q_code, cmd) = send(
        "POST",
        &format!("{base}/api/v1/metadata-refresh/commands"),
        json!({"target": {"media_type": "tv", "series_id": 1}, "priority": "high"}),
    )
    .await;
    assert_eq!(q_code, 202, "{cmd}");
    assert!(driver.step().await.unwrap());
    let (_, status) = send(
        "GET",
        &format!(
            "{base}/api/v1/metadata-refresh/commands/{}",
            cmd["id"].as_str().unwrap()
        ),
        Value::Null,
    )
    .await;
    assert_eq!(status["status"], "succeeded");
    let c = db.connect().await.unwrap();
    let row = c
        .query(
            "SELECT season,number,title FROM episodes WHERE tvdb_id=501",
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
            row.get::<String>(2).unwrap()
        ),
        (1, 14, "Absolute Ep 14".to_owned())
    );
    drop(row);

    // Exercise the existing editor payload while an old-order refresh is running.
    c.execute(
        r#"UPDATE series SET season_types_json='[{"type": "dvd"}]' WHERE id=1"#,
        (),
    )
    .await
    .unwrap();
    mock.hold_next.store(true, Ordering::SeqCst);
    let (_, inflight) = send(
        "POST",
        &format!("{base}/api/v1/metadata-refresh/commands"),
        json!({"target": {"media_type": "tv", "series_id": 1}, "priority": "high"}),
    )
    .await;
    let job = driver.clone();
    let handle = tokio::spawn(async move { job.step().await.unwrap() });
    tokio::time::timeout(Duration::from_secs(8), mock.started.notified())
        .await
        .unwrap();
    let (u_code, _) = send(
        "PUT",
        &format!("{base}/api/v1/tv/series/1"),
        json!({"episode_order": "dvd"}),
    )
    .await;
    assert_eq!(u_code, 200);
    mock.release.add_permits(1);
    assert!(handle.await.unwrap());
    let (_, cancelled_status) = send(
        "GET",
        &format!(
            "{base}/api/v1/metadata-refresh/commands/{}",
            inflight["id"].as_str().unwrap()
        ),
        Value::Null,
    )
    .await;
    assert_eq!(cancelled_status["status"], "failed");
    assert_eq!(cancelled_status["error_code"], "target_changed");

    // A rescan from the prior refresh may precede the editor's normal-priority job.
    for _ in 0..4 {
        assert!(driver.step().await.unwrap());
        if mock
            .calls
            .lock()
            .unwrap()
            .iter()
            .any(|order| order == "dvd")
        {
            break;
        }
    }
    let row = c
        .query(
            "SELECT season,number,title FROM episodes WHERE tvdb_id=501",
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
            row.get::<String>(2).unwrap()
        ),
        (2, 1, "DVD Ep 1".to_owned())
    );
    assert!(mock.calls.lock().unwrap().contains(&"dvd".to_owned()));

    app_task.abort();
    mock_task.abort();
}

#[tokio::test]
async fn sonarr_cloud_scene_daily_and_thexem_partial_shared_scene2_refresh() {
    let scratch = Scratch::new("cmd-scene-cloud");
    let daily_dir = scratch.0.join("daily");
    std::fs::create_dir(&daily_dir).unwrap();
    let (mock_origin, mock_task) = serve(
        Router::new()
            .route(
                "/v1/scenemapping",
                get(|| async {
                    Json(json!([
                        {
                            "tvdbId": 101,
                            "title": "Signal Scene Alias",
                            "searchTerm": "Signal Cloud",
                            "seasonNumber": 1,
                            "sceneSeasonNumber": 2,
                            "sceneOrigin": "tvdb",
                            "comment": "community mapping"
                        }
                    ]))
                }),
            )
            .route(
                "/v1/dailyseries",
                get(|| async { Json(json!([{"tvdbId": 202}])) }),
            )
            .route(
                "/map/all",
                get(|| async {
                    // Mix valid, shared (two TVDB -> one scene), scene_2, scene: null, and tvdb: null rows.
                    Json(json!({
                        "result": "success",
                        "data": [
                            {
                                "tvdb": {"season": 1, "episode": 1, "absolute": 1},
                                "scene": {"season": 2, "episode": 1, "absolute": 10},
                                "scene_2": {"season": 5, "episode": 7}
                            },
                            {
                                "tvdb": {"season": 1, "episode": 2, "absolute": 2},
                                "scene": {"season": 2, "episode": 1}
                            },
                            {
                                "tvdb": {"season": 1, "episode": 3, "absolute": 99},
                                "scene": {"season": 2, "episode": 3},
                                "scene_2": {"season": 5, "episode": 8}
                            },
                            {
                                "tvdb": null,
                                "scene": {"season": 2, "episode": 9}
                            }
                        ]
                    }))
                }),
            )
            .route(
                "/map/allNames",
                get(|| async {
                    Json(json!({"result": "success", "data": [{"101": ["Signal XEM"]}]}))
                }),
            )
            .route(
                "/v2/tvdb/shows/eng/202/official",
                get(|| async {
                    Json(json!({
                        "tvdbId": 202,
                        "title": "Nightly News",
                        "seasons": [{"seasonNumber": 1}],
                        "episodes": [{"tvdbId": 601, "seasonNumber": 1, "episodeNumber": 1, "title": "Monday"}]
                    }))
                }),
            ),
    )
    .await;

    let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
    let client = Arc::new(
        MetadataClient::with_origins(
            &format!("{mock_origin}/v2/tvdb/"),
            &format!("{mock_origin}/"),
        )
        .unwrap(),
    );
    let c = db.connect().await.unwrap();
    c.execute_batch(
        "INSERT INTO series(id,tvdb_id,title,path) VALUES(1,101,'Signal','/tv/Signal');
         INSERT INTO library_settings(media_type,series_id,use_scene_numbering) VALUES('tv',1,1);
         INSERT INTO seasons(series_id,number,monitored) VALUES(1,1,1);
         INSERT INTO episodes(id,series_id,season,number,title,absolute_episode_number)
           VALUES(1,1,1,1,'One',1),(2,1,1,2,'Two',2),(3,1,1,3,'Three',3);",
    )
    .await
    .unwrap();

    // Sync Sonarr Cloud scene mappings + daily catalog.
    let (providers_router, refresh) = providers::router_with_refresh(db.clone(), None);
    let (base, app_task) = serve(
        providers_router
            .merge(commands::router(db.clone()))
            .merge(library::router(db.clone()))
            .merge(library::metadata_router(db.clone(), client.clone()))
            .merge(parse::router(db.clone())),
    )
    .await;
    let driver = commands::start_driven_with_metadata(db.clone(), refresh, client.clone())
        .await
        .unwrap();
    defer_non_metadata_jobs(&db).await;

    // Enable dedicated scene refresh for series 1 and execute it.
    let (_, status) = send(
        "GET",
        &format!("{base}/api/v1/tv/scene-refresh/1"),
        Value::Null,
    )
    .await;
    let (e_code, _) = send(
        "PUT",
        &format!("{base}/api/v1/tv/scene-refresh/1"),
        json!({"enabled": true, "tvdb_id": 101, "revision": status["revision"]}),
    )
    .await;
    assert_eq!(e_code, 200);
    c.execute(
        "UPDATE scene_refresh_schedules SET next_run_at=0 WHERE series_id=1",
        (),
    )
    .await
    .unwrap();
    assert!(driver.step().await.unwrap());
    let (_, after) = send(
        "GET",
        &format!("{base}/api/v1/tv/scene-refresh/1"),
        Value::Null,
    )
    .await;
    assert_eq!(after["outcome"], "succeeded");
    assert_eq!(after["mapped"], 2);

    // Episodes 1 & 2 share scene (2,1); episode 3 (contradictory absolute) stays unmapped; scene_2 (5,7) is stored.
    let shared: i64 = c
        .query(
            "SELECT count(*) FROM episodes WHERE series_id=1 AND scene_season_number=2 AND scene_episode_number=1",
            (),
        )
        .await
        .unwrap()
        .next()
        .await
        .unwrap()
        .unwrap()
        .get(0)
        .unwrap();
    assert_eq!(shared, 2);
    let scene2_rows: i64 = c
        .query(
            "SELECT count(*) FROM series_scene_coordinates WHERE series_id=1 AND slot='scene_2' AND scene_season=5 AND scene_episode=7 AND tvdb_season=1 AND tvdb_episode=1",
            (),
        )
        .await
        .unwrap()
        .next()
        .await
        .unwrap()
        .unwrap()
        .get(0)
        .unwrap();
    assert_eq!(scene2_rows, 1);

    // Neither slot of the contradictory row may leak into automation.
    let rejected = c
        .query(
            "SELECT count(*) FROM series_scene_coordinates WHERE episode_id=3",
            (),
        )
        .await
        .unwrap()
        .next()
        .await
        .unwrap()
        .unwrap();
    assert_eq!(rejected.get::<i64>(0).unwrap(), 0);
    drop(rejected);

    // Sonarr Cloud aliases are written to series_scene_aliases with source='sonarr'.
    let sonarr_alias_count: i64 = c
        .query(
            "SELECT count(*) FROM series_scene_aliases WHERE series_id=1 AND source='sonarr'",
            (),
        )
        .await
        .unwrap()
        .next()
        .await
        .unwrap()
        .unwrap()
        .get(0)
        .unwrap();
    assert!(sonarr_alias_count >= 1);

    // Release parser resolves scene_2 S05E07 to TVDB S01E01 via series_scene_coordinates,
    // AND combining primary + scene_2 matches never suppresses alternate matches.
    let (p_code, parsed) = send(
        "GET",
        &format!("{base}/api/v1/tv/parse?title=Signal.S05E07.1080p.WEB-DL"),
        Value::Null,
    )
    .await;
    assert_eq!(p_code, 200, "{parsed}");
    assert_eq!(parsed["episodes"][0]["id"], 1, "{parsed}");
    // A primary hit for a second episode must not hide the persisted alternate.
    c.execute(
        "UPDATE episodes SET scene_season_number=5,scene_episode_number=7 WHERE id=2",
        (),
    )
    .await
    .unwrap();
    let (code, shared) = send(
        "GET",
        &format!("{base}/api/v1/tv/parse?title=Signal.S05E07.1080p.WEB-DL"),
        Value::Null,
    )
    .await;
    assert_eq!(code, 200, "{shared}");
    assert_eq!(
        shared["episodes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|ep| ep["id"].as_i64().unwrap())
            .collect::<Vec<_>>(),
        [1, 2]
    );

    // A local swap must preserve the scene_2 association with the first provider episode.
    c.execute_batch(r#"UPDATE episodes SET tvdb_id=500+id,scene_season_number=NULL,scene_episode_number=NULL WHERE series_id=1;
        UPDATE series SET dvd_mapping='{"coordinates":{"501":[1,1,1,2],"502":[1,2,1,1],"503":[1,3,1,3]},"extra_seasons":[]}' WHERE id=1;"#).await.unwrap();
    let url = format!("{base}/api/v1/tv/series/1");
    let (status, saved) = send("PUT", &url, json!({"episode_order":"dvd"})).await;
    assert_eq!(status, 200, "{saved}");
    let (_, swapped) = send(
        "GET",
        &format!("{base}/api/v1/tv/parse?title=Signal.S05E07.1080p.WEB-DL"),
        Value::Null,
    )
    .await;
    assert_eq!(swapped["episodes"][0]["id"], 1, "{swapped}");
    // A legacy DVD map cannot provide absolute order. A provider refresh must be queued.
    let (status, saved) = send("PUT", &url, json!({"season_type":"absolute"})).await;
    assert_eq!(status, 200, "{saved}");
    let queued = c
        .query(
            "SELECT count(*) FROM metadata_refresh_commands WHERE series_id=1 AND status='queued'",
            (),
        )
        .await
        .unwrap()
        .next()
        .await
        .unwrap()
        .unwrap();
    assert_eq!(queued.get::<i64>(0).unwrap(), 1);
    drop(queued);

    // Sync Sonarr Cloud daily catalog directly and confirm new add defaults series_type='daily'.
    commands::sync_sonarr_cloud(&db, &client).await.unwrap();
    let daily_count: i64 = c
        .query(
            "SELECT count(*) FROM daily_series_catalog WHERE tvdb_id=202",
            (),
        )
        .await
        .unwrap()
        .next()
        .await
        .unwrap()
        .unwrap()
        .get(0)
        .unwrap();
    assert_eq!(daily_count, 1);
    let (d_code, daily_added) = send(
        "POST",
        &format!("{base}/api/v1/tv/series/lookup"),
        json!({"tvdb_id": 202, "path": daily_dir}),
    )
    .await;
    assert_eq!(d_code, 201, "{daily_added}");
    assert_eq!(daily_added["settings"]["series_type"], "daily");

    app_task.abort();
    mock_task.abort();
}

#[derive(Default)]
struct MovieChangedMock {
    changed_mode: AtomicU8,
    calls: Mutex<Vec<String>>,
}

#[tokio::test]
async fn incremental_movie_changed_refresh_skips_unchanged_and_falls_back_cleanly() {
    let scratch = Scratch::new("cmd-movie-changed");
    let mock = Arc::new(MovieChangedMock::default());
    let (mock_origin, mock_task) = serve(
        Router::new()
            .route(
                "/movie/changed",
                get(
                    |State(s): State<Arc<MovieChangedMock>>,
                     Query(q): Query<HashMap<String, String>>| async move {
                        s.calls.lock().unwrap().push(format!(
                            "changed:{}",
                            q.get("since").cloned().unwrap_or_default()
                        ));
                        match s.changed_mode.load(Ordering::SeqCst) {
                            1 => StatusCode::SERVICE_UNAVAILABLE.into_response(),
                            _ => Json(json!([202])).into_response(),
                        }
                    },
                ),
            )
            .route(
                "/movie/{id}",
                get(
                    |State(s): State<Arc<MovieChangedMock>>, Path(id): Path<i64>| async move {
                        s.calls.lock().unwrap().push(format!("movie:{id}"));
                        Json(json!({"tmdbId": id, "title": format!("Movie {id}"), "year": 2022}))
                    },
                ),
            )
            .fallback(|OriginalUri(_): OriginalUri| async { StatusCode::NOT_FOUND })
            .with_state(mock.clone()),
    )
    .await;

    let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
    let client = Arc::new(
        MetadataClient::with_origins(
            &format!("{mock_origin}/v2/tvdb/"),
            &format!("{mock_origin}/"),
        )
        .unwrap(),
    );
    let c = db.connect().await.unwrap();
    c.execute_batch(
        "INSERT INTO movie_metadata(id,tmdb_id,title) VALUES(1,101,'Old 101'),(2,202,'Old 202');
         INSERT INTO movies(id,metadata_id,path) VALUES(1,1,'/movies/101'),(2,2,'/movies/202');",
    )
    .await
    .unwrap();
    let (_, refresh) = providers::router_with_refresh(db.clone(), None);
    let driver = commands::start_driven_with_metadata(db.clone(), refresh, client)
        .await
        .unwrap();
    defer_non_metadata_jobs(&db).await;

    // Pass 1: no watermark yet -> full pass refreshes both 101 and 202 and records watermark.
    c.execute(
        "UPDATE library_refresh_schedules SET next_run_at=0 WHERE media_type='movies'",
        (),
    )
    .await
    .unwrap();
    for _ in 0..4 {
        driver.step().await.unwrap();
    }
    let pass1 = mock.calls.lock().unwrap().clone();
    assert!(pass1.contains(&"movie:101".to_owned()) && pass1.contains(&"movie:202".to_owned()));
    assert!(!pass1.iter().any(|x| x.starts_with("changed:")));

    // Pass 2: watermark present -> calls /movie/changed?since=..., refreshes ONLY 202, skips 101!
    mock.calls.lock().unwrap().clear();
    c.execute(
        "UPDATE library_refresh_schedules SET next_run_at=0 WHERE media_type='movies'",
        (),
    )
    .await
    .unwrap();
    for _ in 0..4 {
        driver.step().await.unwrap();
    }
    let pass2 = mock.calls.lock().unwrap().clone();
    assert!(pass2.iter().any(|x| x.starts_with("changed:")), "{pass2:?}");
    assert!(pass2.contains(&"movie:202".to_owned()), "{pass2:?}");
    assert!(
        !pass2.contains(&"movie:101".to_owned()),
        "unchanged movie 101 should be skipped: {pass2:?}"
    );

    // Pass 3: /movie/changed returns 503 -> gracefully falls back to refreshing both 101 and 202.
    mock.calls.lock().unwrap().clear();
    mock.changed_mode.store(1, Ordering::SeqCst);
    c.execute(
        "UPDATE library_refresh_schedules SET next_run_at=0 WHERE media_type='movies'",
        (),
    )
    .await
    .unwrap();
    for _ in 0..4 {
        driver.step().await.unwrap();
    }
    let pass3 = mock.calls.lock().unwrap().clone();
    assert!(pass3.contains(&"movie:101".to_owned()) && pass3.contains(&"movie:202".to_owned()));

    // Pass 4: stale watermark (>14 days) skips /movie/changed and falls back to full pass.
    mock.calls.lock().unwrap().clear();
    mock.changed_mode.store(0, Ordering::SeqCst);
    c.execute(
        "UPDATE library_refresh_schedules SET next_run_at=0, last_changed_sync_at=1000 WHERE media_type='movies'",
        (),
    )
    .await
    .unwrap();
    for _ in 0..4 {
        driver.step().await.unwrap();
    }
    let pass4 = mock.calls.lock().unwrap().clone();
    assert!(
        !pass4.iter().any(|x| x.starts_with("changed:")),
        "{pass4:?}"
    );
    assert!(pass4.contains(&"movie:101".to_owned()) && pass4.contains(&"movie:202".to_owned()));

    // A saved probe can precede a restart. The pass must keep the older coverage
    // boundary even when no movie matches. Completion must drop the persisted index.
    c.execute("UPDATE library_refresh_schedules SET next_run_at=0,last_changed_sync_at=1100,changed_checked_at=1200,changed_ids_json='[909,909]' WHERE media_type='movies'", ()).await.unwrap();
    let indexed = c
        .query(
            "SELECT count(*) FROM library_refresh_changed_movies WHERE tmdb_id=909",
            (),
        )
        .await
        .unwrap()
        .next()
        .await
        .unwrap()
        .unwrap();
    assert_eq!(indexed.get::<i64>(0).unwrap(), 1);
    // Release the libSQL read snapshot before the worker commits on a different connection.
    drop(indexed);
    driver.step().await.unwrap();
    let done = c.query("SELECT last_changed_sync_at,(SELECT count(*) FROM library_refresh_changed_movies) FROM library_refresh_schedules WHERE media_type='movies'", ()).await.unwrap().next().await.unwrap().unwrap();
    assert_eq!(done.get::<i64>(0).unwrap(), 1200);
    assert_eq!(done.get::<i64>(1).unwrap(), 0);

    mock_task.abort();
}
