//! Rename planning, execution, journal recovery, events and HTTP surface (cmd.011/012, api.044).
//! Real files in a private scratch directory, a real database and the real command worker.
#[path = "../common/real_disk.rs"]
mod real_disk;
use axum::Router;
use hrrdarr::{commands, db::Database, naming, providers, rename::events};
use libsql::{Connection, params};
use serde_json::{Value, json};
use std::{
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
type R<T = ()> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

struct Scratch(PathBuf);
impl Scratch {
    fn new() -> Self {
        let p = std::env::temp_dir().join(format!("hrrdarr-rename-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&p).unwrap();
        Self(p)
    }
    fn s(&self, rel: &str) -> String {
        format!("{}/{rel}", self.0.display())
    }
    fn write(&self, rel: &str) {
        let p = self.0.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, rel.as_bytes()).unwrap();
    }
    fn exists(&self, rel: &str) -> bool {
        self.0.join(rel).exists()
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
struct Api {
    origin: String,
    task: tokio::task::JoinHandle<()>,
    shutdown: Arc<tokio::sync::Notify>,
    http: reqwest::Client,
    client: providers::RefreshClient,
}
impl Api {
    async fn start(db: Arc<Database>) -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let (p, client) = providers::router_with_refresh(db.clone(), None);
        let router = Router::new()
            .merge(p)
            .merge(naming::router(db.clone()))
            .merge(hrrdarr::library::router(db.clone()))
            .nest(
                "/sonarr",
                hrrdarr::v3::router(db.clone(), hrrdarr::api::MediaDomain::Tv),
            )
            .nest(
                "/radarr",
                hrrdarr::v3::router(db.clone(), hrrdarr::api::MediaDomain::Movies),
            )
            .merge(commands::router(db));
        let shutdown = Arc::new(tokio::sync::Notify::new());
        let stop = shutdown.clone().notified_owned();
        Self {
            origin,
            shutdown,
            task: tokio::spawn(async move {
                axum::serve(listener, router)
                    .with_graceful_shutdown(stop)
                    .await
                    .unwrap()
            }),
            http: reqwest::Client::builder()
                .no_proxy()
                .timeout(Duration::from_secs(10))
                .build()
                .unwrap(),
            client,
        }
    }
    async fn stop(mut self) -> R {
        // Drain the listener and its keep-alive connections before reacquiring the DB lock.
        self.shutdown.notify_one();
        tokio::time::timeout(Duration::from_secs(5), &mut self.task).await??;
        Ok(())
    }
    async fn call(&self, method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
        let mut r = self
            .http
            .request(method.parse().unwrap(), format!("{}{path}", self.origin));
        if let Some(b) = body {
            r = r
                .header("content-type", "application/json")
                .body(b.to_string());
        }
        let r = r.send().await.unwrap();
        let status = r.status().as_u16();
        let text = r.text().await.unwrap();
        (status, serde_json::from_str(&text).unwrap_or(Value::Null))
    }
    async fn ok(&self, method: &str, path: &str, body: Option<Value>, expect: u16) -> Value {
        let (status, v) = self.call(method, path, body).await;
        assert_eq!(status, expect, "{method} {path}: {v}");
        v
    }
}
impl Drop for Api {
    fn drop(&mut self) {
        self.task.abort();
    }
}
async fn naming_tv(
    c: &Connection,
    enabled: bool,
    std: &str,
    season: Option<&str>,
    style: Option<i64>,
) {
    c.execute("UPDATE naming_settings SET rename_enabled=?,standard_episode_format=?,season_folder_format=?,specials_folder_format='Specials',series_folder_format='{Series Title}',multi_episode_style=?,revision=revision+1 WHERE domain='tv'", params![i64::from(enabled), std, season, style]).await.unwrap();
}
async fn naming_movies(c: &Connection, enabled: bool, std: &str, folder: Option<&str>) {
    c.execute("UPDATE naming_settings SET rename_enabled=?,standard_movie_format=?,movie_folder_format=?,revision=revision+1 WHERE domain='movies'", params![i64::from(enabled), std, folder]).await.unwrap();
}
async fn revision(c: &Connection, d: &str) -> i64 {
    c.query("SELECT revision FROM naming_settings WHERE domain=?", [d])
        .await
        .unwrap()
        .next()
        .await
        .unwrap()
        .unwrap()
        .get(0)
        .unwrap()
}
async fn seed_series(c: &Connection, id: i64, title: &str, path: &str, season_folder: Option<i64>) {
    c.execute(
        "INSERT INTO series(id,title,path) VALUES(?,?,?)",
        params![id, title, path],
    )
    .await
    .unwrap();
    c.execute("INSERT INTO library_settings(media_type,series_id,series_type,season_folder) VALUES('tv',?,'standard',?)", params![id, season_folder]).await.unwrap();
}
async fn seed_episode(
    c: &Connection,
    id: i64,
    series: i64,
    season: i64,
    number: i64,
    title: &str,
    file: Option<i64>,
) {
    c.execute(
        "INSERT OR IGNORE INTO seasons(series_id,number) VALUES(?,?)",
        params![series, season],
    )
    .await
    .unwrap();
    c.execute("INSERT INTO episodes(id,series_id,season,number,title,episode_file_id) VALUES(?,?,?,?,?,?)", params![id, series, season, number, title, file]).await.unwrap();
}
async fn seed_file(c: &Connection, id: i64, series: i64, path: &str) {
    c.execute(
        "INSERT INTO episode_files(id,series_id,path) VALUES(?,?,?)",
        params![id, series, path],
    )
    .await
    .unwrap();
}
async fn seed_movie(c: &Connection, id: i64, title: &str, path: &str, file: Option<(i64, &str)>) {
    c.execute(
        "INSERT INTO movie_metadata(id,tmdb_id,title,year) VALUES(?,?,?,2020)",
        params![id + 1000, id + 9000, title],
    )
    .await
    .unwrap();
    c.execute(
        "INSERT INTO movies(id,metadata_id,path) VALUES(?,?,?)",
        params![id, id + 1000, path],
    )
    .await
    .unwrap();
    c.execute(
        "INSERT INTO library_settings(media_type,movie_id) VALUES('movies',?)",
        [id],
    )
    .await
    .unwrap();
    if let Some((fid, p)) = file {
        c.execute(
            "INSERT INTO movie_files(id,movie_id,path) VALUES(?,?,?)",
            params![fid, id, p],
        )
        .await
        .unwrap();
    }
}
async fn path_of(c: &Connection, table: &str, id: i64) -> String {
    c.query(&format!("SELECT path FROM {table} WHERE id=?"), [id])
        .await
        .unwrap()
        .next()
        .await
        .unwrap()
        .unwrap()
        .get(0)
        .unwrap()
}
async fn wait(api: &Api, id: &str) -> Value {
    for _ in 0..200 {
        let v = api
            .ok("GET", &format!("/api/v1/rename/commands/{id}"), None, 200)
            .await;
        if matches!(
            v["status"].as_str(),
            Some("succeeded" | "failed" | "cancelled")
        ) {
            return v;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("command did not finish")
}
async fn command(api: &Api, body: Value) -> Value {
    let created = api
        .ok("POST", "/api/v1/rename/commands", Some(body), 202)
        .await;
    wait(api, created["id"].as_str().unwrap()).await
}
static SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
async fn setup() -> R<(
    tokio::sync::MutexGuard<'static, ()>,
    Scratch,
    Arc<Database>,
    hrrdarr::db::PooledConnection,
    Api,
)> {
    // The import/file-operation permit is process-wide; tests using the worker must not overlap.
    let lock = SERIAL.lock().await;
    let s = Scratch::new();
    std::fs::create_dir(s.0.join("db"))?;
    let db = Arc::new(Database::open_local(s.0.join("db/h")).await?);
    let c = db.connect().await?;
    let api = Api::start(db.clone()).await;
    Ok((lock, s, db, c, api))
}
fn worker(db: &Arc<Database>, api: &Api) -> impl std::future::Future<Output = commands::Runtime> {
    let (db, client) = (db.clone(), api.client.clone());
    async move { commands::start(db, client).await.unwrap() }
}

/// #447: the default formats name every series type, and a missing one is called missing.
#[tokio::test]
async fn preview_uses_default_formats_for_every_series_type_and_names_a_missing_one() -> R {
    let (_lock, s, _db, c, api) = setup().await?;
    for (id, kind) in [(1, "standard"), (2, "daily"), (3, "anime")] {
        let folder = format!("lib/Show {id}");
        seed_series(&c, id, "Show", &s.s(&folder), None).await;
        s.write(&format!("{folder}/raw.mkv"));
        seed_file(&c, id, id, &s.s(&format!("{folder}/raw.mkv"))).await;
        seed_episode(&c, id, id, 1, 1, "One", Some(id)).await;
        c.execute("DELETE FROM library_settings WHERE series_id=?", [id])
            .await?;
        c.execute(
            "INSERT INTO library_settings(media_type,series_id,series_type) VALUES('tv',?,?)",
            params![id, kind],
        )
        .await?;
    }
    c.execute("UPDATE episodes SET air_date='2024-05-14' WHERE id=2", ())
        .await?;
    let first = async |id: i64| {
        let path = format!("/api/v1/tv/rename-preview?series_id={id}");
        api.ok("GET", &path, None, 200).await["items"][0].clone()
    };
    let set = async |change: &str| {
        let sql =
            format!("UPDATE naming_settings SET {change},revision=revision+1 WHERE domain='tv'");
        c.execute(&sql, ()).await.unwrap();
    };
    let shown = async |id: i64| {
        first(id).await["new_path"]
            .as_str()
            .unwrap_or("")
            .to_owned()
    };
    set("rename_enabled=1").await;
    assert!(shown(1).await.starts_with("Show - S01E01 - One"));
    assert!(shown(2).await.starts_with("Show - 2024-05-14 - One"));
    assert!(shown(3).await.starts_with("Show - S01E01 - One"));
    // A daily episode without an air date cannot use a format that needs one.
    c.execute("UPDATE episodes SET air_date=NULL WHERE id=2", ())
        .await?;
    assert!(shown(2).await.starts_with("Show - S01E01 - One"));
    set("daily_episode_format=NULL,anime_episode_format=NULL").await;
    assert!(shown(2).await.starts_with("Show - S01E01 - One"));
    assert!(shown(3).await.starts_with("Show - S01E01 - One"));
    set("standard_episode_format=NULL").await;
    for id in [1, 2, 3] {
        assert_eq!(
            first(id).await["reasons"],
            json!(["episode_format_missing"])
        );
    }
    Ok(())
}

#[tokio::test]
async fn previews_use_stored_season_hash_views_and_collapse_parts() -> R {
    let (_lock, s, _db, c, api) = setup().await?;
    seed_series(&c, 1, "Show", &s.s("lib/Show"), Some(1)).await;
    s.write("lib/Show/pair.mkv");
    seed_file(&c, 1, 1, &s.s("lib/Show/pair.mkv")).await;
    seed_episode(&c, 1, 1, 1, 1, "Pilot (1)", Some(1)).await;
    seed_episode(&c, 2, 1, 1, 2, "Pilot Part 2", Some(1)).await;
    c.execute(
        "UPDATE seasons SET title='Winter, Snow' WHERE series_id=1 AND number=1",
        (),
    )
    .await?;
    c.execute(r#"INSERT INTO file_metadata(media_type,episode_file_id,original_file_path,original_release_title,release_hash,media_info_json) VALUES('tv',1,'/incoming/Original.mkv','Show [ABCD1234]','DEADBEEF','{"video_multi_view_count":2}')"#,()).await?;
    naming_tv(
        &c,
        true,
        "S{season:00}E{episode:00}-{Season CleanTitle}-{Episode Title}-{Release Hash}-{Original Filename}",
        Some("{Season Title}"),
        Some(4),
    )
    .await;
    let v = api
        .ok("GET", "/api/v1/tv/rename-preview?series_id=1", None, 200)
        .await;
    assert_eq!(
        v["items"][0]["new_path"], "Winter, Snow/S01E01-02-Winter Snow-Pilot-DEADBEEF-Original.mkv",
        "{v}"
    );
    // Ordinary words ending in "part" must survive and distinct titles stay ordered.
    c.execute(
        "UPDATE episodes SET title='Counterpart '||id WHERE series_id=1",
        (),
    )
    .await?;
    let v = api
        .ok("GET", "/api/v1/tv/rename-preview?series_id=1", None, 200)
        .await;
    assert_eq!(
        v["items"][0]["new_path"],
        "Winter, Snow/S01E01-02-Winter Snow-Counterpart 1 + Counterpart 2-DEADBEEF-Original.mkv",
        "{v}"
    );
    seed_movie(
        &c,
        1,
        "Film",
        &s.s("lib/Film"),
        Some((1, &s.s("lib/Film/flat.mkv"))),
    )
    .await;
    s.write("lib/Film/flat.mkv");
    c.execute(r#"INSERT INTO file_metadata(media_type,movie_file_id,release_hash,media_info_json) VALUES('movies',1,'ABCD1234','{"video_multi_view_count":2}')"#,()).await?;
    naming_movies(
        &c,
        true,
        "{Movie Title}-{Release Hash}-{MediaInfo 3D}",
        None,
    )
    .await;
    let v = api
        .ok(
            "GET",
            "/api/v1/movies/rename-preview?movie_ids=1",
            None,
            200,
        )
        .await;
    assert_eq!(v["items"][0]["new_path"], "Film-ABCD1234-3D.mkv", "{v}");
    Ok(())
}
#[tokio::test]
async fn tv_preview_groups_files_places_season_folders_and_reports_collisions() -> R {
    let (_lock, s, _db, c, api) = setup().await?;
    seed_series(&c, 1, "Show", &s.s("lib/Show"), Some(1)).await;
    s.write("lib/Show/old one.mkv");
    s.write("lib/Show/old one.en.srt");
    s.write("lib/Show/pair.mkv");
    s.write("lib/Show/orphan.mkv");
    s.write("lib/Show/Season 02/Show - S02E01-Pilot.mkv");
    s.write("lib/Show/special.mkv");
    s.write("lib/Show/taken.mkv");
    s.write("lib/Show/Season 01/Show - S01E04-Four.mkv");
    seed_file(&c, 1, 1, &s.s("lib/Show/old one.mkv")).await;
    seed_file(&c, 2, 1, &s.s("lib/Show/pair.mkv")).await;
    seed_file(&c, 3, 1, &s.s("lib/Show/orphan.mkv")).await;
    seed_file(&c, 4, 1, &s.s("lib/Show/Season 02/Show - S02E01-Pilot.mkv")).await;
    seed_file(&c, 5, 1, &s.s("lib/Show/special.mkv")).await;
    seed_file(&c, 6, 1, &s.s("lib/Show/taken.mkv")).await;
    seed_file(&c, 7, 1, &s.s("lib/Show/Season 01/Show - S01E04-Four.mkv")).await;
    seed_episode(&c, 1, 1, 1, 1, "One", Some(1)).await;
    seed_episode(&c, 2, 1, 1, 2, "Two", Some(2)).await;
    seed_episode(&c, 3, 1, 1, 3, "Three", Some(2)).await;
    seed_episode(&c, 4, 1, 2, 1, "Pilot", Some(4)).await;
    seed_episode(&c, 5, 1, 0, 1, "Special", Some(5)).await;
    seed_episode(&c, 6, 1, 1, 4, "Four", Some(7)).await;
    seed_episode(&c, 7, 1, 1, 5, "Five", Some(6)).await;
    s.write("lib/Show/Season 01/Show - S01E05-Five.mkv");
    naming_tv(
        &c,
        true,
        "{Series Title} - S{season:00}E{episode:00}-{Episode Title}",
        Some("Season {season:00}"),
        Some(4),
    )
    .await;
    let before: Vec<_> = std::fs::read_dir(s.0.join("lib/Show"))?
        .map(|e| e.unwrap().file_name())
        .collect();
    let v = api
        .ok("GET", "/api/v1/tv/rename-preview?series_id=1", None, 200)
        .await;
    assert_eq!(v["rename_enabled"], true);
    assert_eq!(v["files_considered"], 7);
    let items = v["items"].as_array().unwrap();
    let by = |id: i64| items.iter().find(|i| i["episode_file_id"] == id).unwrap();
    assert_eq!(by(1)["new_path"], "Season 01/Show - S01E01-One.mkv");
    assert_eq!(by(1)["existing_path"], "old one.mkv");
    // Two episodes in one physical file: one item with the complete numbering, range style.
    assert_eq!(
        by(2)["new_path"],
        "Season 01/Show - S01E02-03-Two + Three.mkv"
    );
    assert_eq!(by(2)["episode_numbers"], json!([2, 3]));
    assert_eq!(by(3)["status"], "unavailable");
    assert_eq!(by(3)["reasons"], json!(["no_linked_episodes"]));
    assert_eq!(by(5)["new_path"], "Specials/Show - S00E01-Special.mkv");
    assert_eq!(by(6)["status"], "blocked");
    assert_eq!(by(6)["reasons"], json!(["destination_exists"]));
    assert!(
        items.iter().all(|i| i["episode_file_id"] != 4),
        "already correct file is unchanged"
    );
    assert_eq!(v["unchanged_count"], 2);
    assert_eq!(v["blocked_count"], 1);
    // Season filter and bulk selector, read-only.
    let season = api
        .ok(
            "GET",
            "/api/v1/tv/rename-preview?series_id=1&season=2",
            None,
            200,
        )
        .await;
    assert_eq!(season["items"].as_array().unwrap().len(), 0);
    api.ok("GET", "/api/v1/tv/rename-preview?series_ids=1", None, 200)
        .await;
    for bad in [
        "",
        "?series_id=0",
        "?series_id=1,2",
        "?movie_ids=1",
        "?series_id=1&series_ids=1",
        "?series_id=x",
        "?series_ids=1,1",
    ] {
        api.ok("GET", &format!("/api/v1/tv/rename-preview{bad}"), None, 400)
            .await;
    }
    api.ok("GET", "/api/v1/tv/rename-preview?series_id=99", None, 404)
        .await;
    let after: Vec<_> = std::fs::read_dir(s.0.join("lib/Show"))?
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(
        before.len(),
        after.len(),
        "preview never changes the filesystem"
    );
    assert_eq!(
        path_of(&c, "episode_files", 1).await,
        s.s("lib/Show/old one.mkv")
    );
    Ok(())
}

#[tokio::test]
async fn rename_files_moves_media_and_sidecars_commits_db_and_event_then_is_idempotent() -> R {
    let (_lock, s, db, c, api) = setup().await?;
    seed_series(&c, 1, "Show", &s.s("lib/Show"), Some(1)).await;
    s.write("lib/Show/old one.mkv");
    s.write("lib/Show/old one.en.srt");
    s.write("lib/Show/old one.nfo");
    s.write("lib/Show/old one-thumb.jpg");
    s.write("lib/Show/old one.metathumb");
    s.write("lib/Show/old one-other.jpg");
    s.write("lib/Show/old one2.srt");
    s.write("lib/Show/two.mkv");
    seed_file(&c, 1, 1, &s.s("lib/Show/old one.mkv")).await;
    seed_file(&c, 2, 1, &s.s("lib/Show/two.mkv")).await;
    seed_episode(&c, 1, 1, 1, 1, "One", Some(1)).await;
    seed_episode(&c, 2, 1, 1, 2, "Two", Some(2)).await;
    naming_tv(
        &c,
        true,
        "{Series Title} - S{season:00}E{episode:00}",
        Some("Season {season:00}"),
        None,
    )
    .await;
    let rev = revision(&c, "tv").await;
    // Stale revision fence.
    let (st, _) = api.call("POST", "/api/v1/rename/commands", Some(json!({"name":"rename_files","target":{"media_type":"tv","series_ids":[1],"file_ids":[1]},"expected_naming_revision":rev-1,"priority":"normal"}))).await;
    assert_eq!(st, 409);
    let runtime = worker(&db, &api).await;
    let done = command(&api, json!({"name":"rename_files","target":{"media_type":"tv","series_ids":[1],"file_ids":[1]},"expected_naming_revision":rev,"priority":"normal"})).await;
    assert_eq!(done["status"], "succeeded", "{done}");
    assert_eq!(done["items_renamed"], 1);
    assert_eq!(done["items"][0]["state"], "committed");
    // Both thumbnail conventions travel with the subtitle and NFO.
    assert_eq!(done["items"][0]["sidecar_count"], 4);
    for suffix in ["-thumb.jpg", ".metathumb"] {
        assert!(s.exists(&format!("lib/Show/Season 01/Show - S01E01{suffix}")));
        assert!(!s.exists(&format!("lib/Show/old one{suffix}")));
    }
    assert!(s.exists("lib/Show/old one-other.jpg"));
    assert!(s.exists("lib/Show/Season 01/Show - S01E01.mkv"));
    assert!(s.exists("lib/Show/Season 01/Show - S01E01.en.srt"));
    assert!(s.exists("lib/Show/Season 01/Show - S01E01.nfo"));
    let tracked: String = c
        .query(
            "SELECT relative_path FROM subtitle_files WHERE episode_file_id=1",
            (),
        )
        .await?
        .next()
        .await?
        .unwrap()
        .get(0)?;
    assert_eq!(tracked, "Season 01/Show - S01E01.en.srt");
    assert!(!s.exists("lib/Show/old one.mkv") && !s.exists("lib/Show/old one.en.srt"));
    assert!(
        s.exists("lib/Show/old one2.srt"),
        "a different stem is not a sidecar"
    );
    assert!(s.exists("lib/Show/two.mkv"), "unselected file untouched");
    assert_eq!(
        path_of(&c, "episode_files", 1).await,
        s.s("lib/Show/Season 01/Show - S01E01.mkv")
    );
    // Durable, domain-typed event with the same transaction.
    let ev = api
        .ok("GET", "/api/v1/rename/events?media_type=tv", None, 200)
        .await;
    assert_eq!(ev["total"], 1);
    assert_eq!(ev["items"][0]["event_type"], "rename");
    assert_eq!(ev["items"][0]["owner"], json!({"media_type":"tv","id":1}));
    assert_eq!(ev["items"][0]["sidecar_count"], 4);
    let pending = events::pending(&c, 10).await?;
    assert_eq!(pending.len(), 1);
    assert_eq!(
        events::mark_dispatched(&c, &[pending[0].id.clone()]).await?,
        1
    );
    assert_eq!(events::pending(&c, 10).await?.len(), 0);
    // Rename the rest: previously renamed file now counts as unchanged; rerun is a no-op.
    let all = command(&api, json!({"name":"rename_series","target":{"media_type":"tv","series_ids":[1]},"priority":"normal"})).await;
    assert_eq!(all["items_renamed"], 1);
    assert_eq!(all["items_unchanged"], 1);
    let again = command(&api, json!({"name":"rename_series","target":{"media_type":"tv","series_ids":[1]},"priority":"normal"})).await;
    assert_eq!(
        (
            again["items_renamed"].as_i64(),
            again["items_unchanged"].as_i64()
        ),
        (Some(0), Some(2))
    );
    assert_eq!(again["status"], "succeeded");
    assert!(s.exists("lib/Show/Season 01/Show - S01E02.mkv"));
    // A foreign file ID is not accepted for this owner.
    let (st, _) = api.call("POST", "/api/v1/rename/commands", Some(json!({"name":"rename_files","target":{"media_type":"tv","series_ids":[1],"file_ids":[99]},"priority":"normal"}))).await;
    assert_eq!(st, 404);
    runtime.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn collisions_and_unsafe_paths_fail_the_item_without_partial_state() -> R {
    let (_lock, s, db, c, api) = setup().await?;
    seed_series(&c, 1, "Show", &s.s("lib/Show"), Some(1)).await;
    s.write("lib/Show/a.mkv");
    s.write("lib/Show/a.srt");
    s.write("lib/Show/b.mkv");
    s.write("lib/Show/Season 01/Show - S01E02.srt");
    s.write("lib/Show/c.mkv");
    s.write("outside/c-real.mkv");
    seed_file(&c, 1, 1, &s.s("lib/Show/a.mkv")).await;
    seed_file(&c, 2, 1, &s.s("lib/Show/b.mkv")).await;
    seed_file(&c, 3, 1, &s.s("lib/Show/c.mkv")).await;
    seed_episode(&c, 1, 1, 1, 1, "One", Some(1)).await;
    seed_episode(&c, 2, 1, 1, 2, "Two", Some(2)).await;
    seed_episode(&c, 3, 1, 1, 3, "Three", Some(3)).await;
    naming_tv(
        &c,
        true,
        "{Series Title} - S{season:00}E{episode:00}",
        Some("Season {season:00}"),
        None,
    )
    .await;
    // b's sidecar destination is occupied: the whole group is refused, nothing moved.
    s.write("lib/Show/b.srt");
    // c's season directory is replaced by a symlink after planning input exists.
    std::fs::remove_dir_all(s.0.join("lib/Show/Season 01")).ok();
    s.write("lib/Show/Season 01/Show - S01E02.srt");
    let runtime = worker(&db, &api).await;
    let done = command(&api, json!({"name":"rename_series","target":{"media_type":"tv","series_ids":[1]},"priority":"normal"})).await;
    let item = |file: i64| {
        done["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["file_id"] == file)
            .unwrap()
            .clone()
    };
    assert_eq!(item(2)["state"], "failed");
    assert_eq!(item(2)["error_code"], "destination_exists");
    assert!(
        s.exists("lib/Show/b.mkv") && s.exists("lib/Show/b.srt"),
        "refused group is unmoved"
    );
    assert_eq!(path_of(&c, "episode_files", 2).await, s.s("lib/Show/b.mkv"));
    assert_eq!(item(1)["state"], "committed");
    assert_eq!(item(3)["state"], "committed");
    assert_eq!(done["items_failed"], 1);
    // A symlinked destination directory is refused and nothing is written through it.
    runtime.shutdown().await;
    std::fs::remove_dir_all(s.0.join("lib/Show/Season 01"))?;
    std::os::unix::fs::symlink(s.0.join("outside"), s.0.join("lib/Show/Season 01"))?;
    let runtime = worker(&db, &api).await;
    s.write("lib/Show/d.mkv");
    seed_file(&c, 4, 1, &s.s("lib/Show/d.mkv")).await;
    seed_episode(&c, 4, 1, 1, 4, "Four", Some(4)).await;
    let done = command(&api, json!({"name":"rename_files","target":{"media_type":"tv","series_ids":[1],"file_ids":[4]},"priority":"normal"})).await;
    assert_eq!(done["status"], "failed");
    assert_eq!(done["items"][0]["error_code"], "path_unsafe");
    assert!(s.exists("lib/Show/d.mkv"));
    assert!(!s.0.join("outside/Show - S01E04.mkv").exists());
    runtime.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn case_only_rename_and_movie_files_with_folder_rename() -> R {
    let (_lock, s, db, c, api) = setup().await?;
    seed_movie(
        &c,
        1,
        "Big Film",
        &s.s("lib/old folder"),
        Some((1, &s.s("lib/old folder/nested/big film.MKV"))),
    )
    .await;
    s.write("lib/old folder/nested/big film.MKV");
    s.write("lib/old folder/nested/big film.en.srt");
    seed_series(&c, 1, "Show", &s.s("lib/show"), Some(0)).await;
    s.write("lib/show/ep.mkv");
    seed_file(&c, 1, 1, &s.s("lib/show/ep.mkv")).await;
    seed_episode(&c, 1, 1, 1, 1, "One", Some(1)).await;
    naming_movies(
        &c,
        true,
        "{Movie Title}",
        Some("{Movie Title} ({Release Year})"),
    )
    .await;
    naming_tv(&c, true, "ep", None, None).await;
    let runtime = worker(&db, &api).await;
    // Movie file preview (existing route) and execution agree on the filename.
    let preview = api
        .ok(
            "GET",
            "/api/v1/movies/rename-preview?movie_ids=1",
            None,
            200,
        )
        .await;
    assert_eq!(preview["items"][0]["new_path"], "Big Film.MKV");
    let done = command(&api, json!({"name":"rename_movie","target":{"media_type":"movies","movie_ids":[1]},"priority":"normal"})).await;
    assert_eq!(done["status"], "succeeded", "{done}");
    assert!(s.exists("lib/old folder/Big Film.MKV") && s.exists("lib/old folder/Big Film.en.srt"));
    let tracked: String = c
        .query(
            "SELECT relative_path FROM subtitle_files WHERE movie_file_id=1",
            (),
        )
        .await?
        .next()
        .await?
        .unwrap()
        .get(0)?;
    assert_eq!(tracked, "Big Film.en.srt");
    assert_eq!(
        path_of(&c, "movie_files", 1).await,
        s.s("lib/old folder/Big Film.MKV")
    );
    // Folder preview and rename: files follow the folder in the same transaction.
    let fp = api
        .ok(
            "GET",
            "/api/v1/movies/rename-folder-preview?movie_ids=1",
            None,
            200,
        )
        .await;
    assert_eq!(fp["items"][0]["new_path"], s.s("lib/Big Film (2020)"));
    let done = command(&api, json!({"name":"rename_movie_folder","target":{"media_type":"movies","movie_ids":[1]},"priority":"normal"})).await;
    assert_eq!(done["status"], "succeeded", "{done}");
    assert!(s.exists("lib/Big Film (2020)/Big Film.MKV") && !s.exists("lib/old folder"));
    assert_eq!(path_of(&c, "movies", 1).await, s.s("lib/Big Film (2020)"));
    assert_eq!(
        path_of(&c, "movie_files", 1).await,
        s.s("lib/Big Film (2020)/Big Film.MKV")
    );
    // Case-only series folder rename ("show" -> "Show").
    let done = command(&api, json!({"name":"rename_series_folder","target":{"media_type":"tv","series_ids":[1]},"priority":"normal"})).await;
    assert_eq!(done["status"], "succeeded", "{done}");
    assert_eq!(path_of(&c, "series", 1).await, s.s("lib/Show"));
    assert_eq!(
        path_of(&c, "episode_files", 1).await,
        s.s("lib/Show/ep.mkv")
    );
    let names: Vec<_> = std::fs::read_dir(s.0.join("lib"))?
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    assert!(names.contains(&"Show".to_owned()) && !names.contains(&"show".to_owned()));
    // Case-only file rename.
    naming_tv(&c, true, "EP", None, None).await;
    let done = command(&api, json!({"name":"rename_series","target":{"media_type":"tv","series_ids":[1]},"priority":"normal"})).await;
    assert_eq!(done["items_renamed"], 1, "{done}");
    assert!(std::fs::read_dir(s.0.join("lib/Show"))?.any(|e| e.unwrap().file_name() == "EP.mkv"));
    let ev = api.ok("GET", "/api/v1/rename/events", None, 200).await;
    assert_eq!(ev["total"], 4);
    assert!(
        ev["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["kind"] == "folder" && e["owner"]["media_type"] == "movies")
    );
    runtime.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn admission_validation_cancel_and_duplicate_protection() -> R {
    let (_lock, s, _db, c, api) = setup().await?;
    seed_series(&c, 1, "Show", &s.s("lib/Show"), None).await;
    seed_movie(&c, 1, "Same Id", &s.s("lib/Movie"), None).await;
    let post = |body: Value| api.call("POST", "/api/v1/rename/commands", Some(body));
    for body in [
        json!({"name":"rename_series","target":{"media_type":"movies","movie_ids":[1]},"priority":"normal"}),
        json!({"name":"rename_movie","target":{"media_type":"tv","series_ids":[1]},"priority":"normal"}),
        json!({"name":"rename_series","target":{"media_type":"tv","series_ids":[1],"movie_ids":[1]},"priority":"normal"}),
        json!({"name":"rename_series","target":{"media_type":"tv","series_ids":[]},"priority":"normal"}),
        json!({"name":"rename_series","target":{"media_type":"tv","series_ids":[1,1]},"priority":"normal"}),
        json!({"name":"rename_files","target":{"media_type":"tv","series_ids":[1]},"priority":"normal"}),
        json!({"name":"rename_series","target":{"media_type":"tv","series_ids":[1],"file_ids":[1]},"priority":"normal"}),
        json!({"name":"rename_series","target":{"media_type":"tv","series_ids":[1]},"priority":"normal","surprise":1}),
    ] {
        assert_eq!(post(body.clone()).await.0, 400, "{body}");
    }
    assert_eq!(post(json!({"name":"rename_series","target":{"media_type":"tv","series_ids":[7]},"priority":"normal"})).await.0, 404);
    // Equal numeric IDs in different domains are distinct targets.
    let tv = post(json!({"name":"rename_series","target":{"media_type":"tv","series_ids":[1]},"priority":"normal"})).await;
    assert_eq!(tv.0, 202);
    let movie = post(json!({"name":"rename_movie","target":{"media_type":"movies","movie_ids":[1]},"priority":"normal"})).await;
    assert_eq!(movie.0, 202);
    assert_eq!(post(json!({"name":"rename_series_folder","target":{"media_type":"tv","series_ids":[1]},"priority":"normal"})).await.0, 409);
    let id = tv.1["id"].as_str().unwrap();
    let cancelled = api
        .ok(
            "POST",
            &format!("/api/v1/rename/commands/{id}/cancel"),
            None,
            200,
        )
        .await;
    assert_eq!(cancelled["status"], "cancelled");
    assert_eq!(post(json!({"name":"rename_series_folder","target":{"media_type":"tv","series_ids":[1]},"priority":"normal"})).await.0, 202);
    let page = api
        .ok(
            "GET",
            "/api/v1/rename/commands?media_type=movies",
            None,
            200,
        )
        .await;
    assert_eq!(page["total"], 1);
    Ok(())
}

// Independent journal fixture for a move within its owner's directory. The interrupted
// fixtures must record evidence before moving anything, not recover it from the new path.
fn journal_identity(path: &Path) -> Value {
    let m = std::fs::metadata(path).unwrap();
    let p = std::fs::metadata(path.parent().unwrap()).unwrap();
    let generation = |path: &Path| {
        hrrdarr::rename::DirGeneration::read(&std::fs::File::open(path).unwrap()).unwrap()
    };
    let directory = json!({"dev":p.dev() as i64,"ino":p.ino() as i64,"generation":generation(path.parent().unwrap())});
    let content = if m.is_file() {
        let digest = ring::digest::digest(&ring::digest::SHA256, &std::fs::read(path).unwrap());
        let sha256 = digest
            .as_ref()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>();
        json!({"file":{"created":m.created().unwrap(),"sha256":sha256}})
    } else {
        json!({"directory":generation(path)})
    };
    json!({"dev":m.dev() as i64,"ino":m.ino() as i64,"proof":{
        "content":content,
        "root":directory,"source":directory,"destination":directory
    }})
}

#[tokio::test]
async fn interrupted_groups_roll_forward_or_back_from_the_journal_at_startup() -> R {
    let (_lock, s, db, c, api) = setup().await?;
    seed_series(&c, 1, "Show", &s.s("lib/Show"), Some(0)).await;
    for n in 1..=2 {
        s.write(&format!("lib/Show/old{n}.mkv"));
        s.write(&format!("lib/Show/old{n}.srt"));
        seed_file(&c, n, 1, &s.s(&format!("lib/Show/old{n}.mkv"))).await;
        seed_episode(&c, n, 1, 1, n, "T", Some(n)).await;
    }
    naming_tv(&c, true, "x", None, None).await;
    c.execute("INSERT INTO rename_commands(id,name,media_type,priority,status,attempts,next_attempt_at,created_at) VALUES('00000000-0000-4000-8000-000000000001','rename_series','tv',0,'queued',0,0,0)", ()).await?;
    c.execute("INSERT INTO rename_command_targets(command_id,ordinal,series_id) VALUES('00000000-0000-4000-8000-000000000001',0,1)", ()).await?;
    let ident = |rel: &str| journal_identity(&s.0.join(rel));
    // Group 1: crashed after the media file moved, before the sidecar. Roll forward.
    let (i1m, i1s) = (ident("lib/Show/old1.mkv"), ident("lib/Show/old1.srt"));
    std::fs::rename(s.0.join("lib/Show/old1.mkv"), s.0.join("lib/Show/new1.mkv"))?;
    // Group 2: new name was taken by an unrelated file after the crash. Anomaly -> roll back.
    let (i2m, i2s) = (ident("lib/Show/old2.mkv"), ident("lib/Show/old2.srt"));
    std::fs::rename(s.0.join("lib/Show/old2.mkv"), s.0.join("lib/Show/new2.mkv"))?;
    s.write("lib/Show/old2.mkv.placeholder");
    std::fs::write(s.0.join("lib/Show/old2.mkv"), b"intruder")?;
    for (n, m, sc) in [(1, i1m, i1s), (2, i2m, i2s)] {
        c.execute("INSERT INTO rename_items(command_id,kind,series_id,file_id,old_path,new_path,identity_json,sidecars_json,state) VALUES('00000000-0000-4000-8000-000000000001','file',1,?,?,?,?,?,'planned')",
            params![n, s.s(&format!("lib/Show/old{n}.mkv")), s.s(&format!("lib/Show/new{n}.mkv")), m.to_string(), json!([{"old": s.s(&format!("lib/Show/old{n}.srt")), "new": s.s(&format!("lib/Show/new{n}.srt")), "ident": sc}]).to_string()]).await?;
    }
    // Follow real transitions so the fixture is terminal and only startup recovery can finish it.
    c.execute("UPDATE rename_commands SET status='running',attempts=1,started_at=1 WHERE id='00000000-0000-4000-8000-000000000001'", ()).await?;
    c.execute("UPDATE rename_commands SET status='failed',completed_at=2,error_code='interrupted' WHERE id='00000000-0000-4000-8000-000000000001'", ()).await?;
    let runtime = worker(&db, &api).await;
    let states: Vec<(i64, String, Option<String>)> = {
        let mut rows = c
            .query(
                "SELECT file_id,state,error_code FROM rename_items ORDER BY id",
                (),
            )
            .await?;
        let mut v = vec![];
        while let Some(r) = rows.next().await? {
            v.push((r.get(0)?, r.get(1)?, r.get(2)?));
        }
        v
    };
    assert_eq!(states[0], (1, "committed".into(), None), "{states:?}");
    assert!(
        s.exists("lib/Show/new1.mkv")
            && s.exists("lib/Show/new1.srt")
            && !s.exists("lib/Show/old1.srt")
    );
    assert_eq!(
        path_of(&c, "episode_files", 1).await,
        s.s("lib/Show/new1.mkv")
    );
    // A collision prevents rollback; retain the planned journal until that obstacle is removed.
    assert_eq!(
        states[1],
        (2, "planned".into(), Some("rollback_incomplete".into()))
    );
    assert_eq!(
        path_of(&c, "episode_files", 2).await,
        s.s("lib/Show/old2.mkv")
    );
    assert!(s.exists("lib/Show/old2.srt") && !s.exists("lib/Show/new2.srt"));
    assert_eq!(std::fs::read(s.0.join("lib/Show/old2.mkv"))?, b"intruder");
    runtime.shutdown().await;
    // Repeated recovery attempts neither discard the journal nor inflate terminal item failures.
    worker(&db, &api).await.shutdown().await;
    let failures: i64 = c
        .query("SELECT items_failed FROM rename_commands", ())
        .await?
        .next()
        .await?
        .unwrap()
        .get(0)?;
    assert_eq!(failures, 0);
    let policy = commands::housekeeping::Policy {
        retention_seconds: 1000,
        min_keep: 0,
        ..Default::default()
    };
    let pruned = commands::housekeeping::prune(&db, &policy, 2_000_000_000).await?;
    assert_eq!(
        pruned.deleted_from("rename_commands", "tv"),
        0,
        "pending journal protects terminal history"
    );

    // Start while blocked, then remove the obstacle: a newly enqueued command must recover its
    // terminal predecessor, without another restart or resetting the predecessor's status.
    let runtime = worker(&db, &api).await;
    std::fs::remove_file(s.0.join("lib/Show/old2.mkv"))?;
    naming_tv(&c, false, "x", None, None).await;
    let retry = command(&api, json!({"name":"rename_series","target":{"media_type":"tv","series_ids":[1]},"priority":"normal"})).await;
    assert_eq!(
        retry["status"], "succeeded",
        "disabled naming leaves recovered files unchanged instead of planning another move"
    );
    assert_eq!(retry["items_unchanged"], 2);
    assert_eq!(retry["items_renamed"], 0);
    runtime.shutdown().await;
    assert_eq!(
        path_of(&c, "episode_files", 2).await,
        s.s("lib/Show/new2.mkv")
    );
    assert!(s.exists("lib/Show/new2.mkv") && s.exists("lib/Show/new2.srt"));
    assert!(!s.exists("lib/Show/old2.mkv") && !s.exists("lib/Show/old2.srt"));
    let committed: i64 = c
        .query(
            "SELECT count(*) FROM rename_items WHERE state='committed' AND error_code IS NULL",
            (),
        )
        .await?
        .next()
        .await?
        .unwrap()
        .get(0)?;
    assert_eq!(committed, 2);
    let row = c
        .query("SELECT items_renamed,items_failed FROM rename_commands WHERE id='00000000-0000-4000-8000-000000000001'", ())
        .await?
        .next()
        .await?
        .unwrap();
    assert_eq!((row.get::<i64>(0)?, row.get::<i64>(1)?), (2, 0));
    let pruned = commands::housekeeping::prune(&db, &policy, 2_000_000_000).await?;
    assert_eq!(
        pruned.deleted_from("rename_commands", "tv"),
        2,
        "settled journals no longer pin either command's history"
    );
    Ok(())
}

/// Older binaries settled an unrestorable group as `failed`/`rollback_incomplete` and counted it
/// as a failed item. These rows are reopened only by an explicit, validated request; the media
/// recovery itself is still the worker's journal recovery.
#[tokio::test]
async fn legacy_failed_rollback_journals_reopen_only_on_explicit_request() -> R {
    use std::os::unix::fs::MetadataExt;
    const TV_CMD: &str = "00000000-0000-4000-8000-0000000000a1";
    const MOVIE_CMD: &str = "00000000-0000-4000-8000-0000000000a2";
    let (_lock, s, db, c, api) = setup().await?;
    // Series 1 and movie 1 deliberately share a numeric ID.
    seed_series(&c, 1, "Show", &s.s("lib/Show"), Some(0)).await;
    seed_movie(
        &c,
        1,
        "Film",
        &s.s("lib/Film"),
        Some((1, &s.s("lib/Film/old.mkv"))),
    )
    .await;
    for n in 1..=5 {
        s.write(&format!("lib/Show/old{n}.mkv"));
        seed_file(&c, n, 1, &s.s(&format!("lib/Show/old{n}.mkv"))).await;
    }
    s.write("lib/Show/old1.srt");
    s.write("lib/Film/old.mkv");
    let ident = |rel: &str| {
        let m = std::fs::metadata(s.0.join(rel)).unwrap();
        json!({"dev": m.dev() as i64, "ino": m.ino() as i64})
    };
    for (id, name, media) in [
        (TV_CMD, "rename_series", "tv"),
        (MOVIE_CMD, "rename_movie", "movies"),
    ] {
        c.execute("INSERT INTO rename_commands(id,name,media_type,priority,status,attempts,next_attempt_at,created_at) VALUES(?,?,?,0,'queued',0,0,0)", params![id, name, media]).await?;
        c.execute(
            &format!(
                "INSERT INTO rename_command_targets(command_id,ordinal,{}) VALUES(?,0,1)",
                if media == "tv" {
                    "series_id"
                } else {
                    "movie_id"
                }
            ),
            [id],
        )
        .await?;
    }
    // 1: media moved, sidecar not yet (partial). 2: media moved, unrelated file at the old name.
    // 3: nothing moved (layout verifiably original). 4: unrelated failure, not the legacy class.
    // 5: invalid identity evidence. Movie 1: media moved.
    let (i1m, i1s) = (ident("lib/Show/old1.mkv"), ident("lib/Show/old1.srt"));
    std::fs::rename(s.0.join("lib/Show/old1.mkv"), s.0.join("lib/Show/new1.mkv"))?;
    let i2m = ident("lib/Show/old2.mkv");
    std::fs::rename(s.0.join("lib/Show/old2.mkv"), s.0.join("lib/Show/new2.mkv"))?;
    std::fs::write(s.0.join("lib/Show/old2.mkv"), b"intruder")?;
    let i3m = ident("lib/Show/old3.mkv");
    let i4m = ident("lib/Show/old4.mkv");
    let imm = ident("lib/Film/old.mkv");
    std::fs::rename(s.0.join("lib/Film/old.mkv"), s.0.join("lib/Film/new.mkv"))?;
    let tv = |n: i64, ident: &Value, sidecars: Value, state: &str, code: &str| {
        let (old, new) = (
            s.s(&format!("lib/Show/old{n}.mkv")),
            s.s(&format!("lib/Show/new{n}.mkv")),
        );
        (
            n,
            old,
            new,
            ident.to_string(),
            sidecars.to_string(),
            state.to_owned(),
            code.to_owned(),
        )
    };
    let side1 =
        json!([{"old": s.s("lib/Show/old1.srt"), "new": s.s("lib/Show/new1.srt"), "ident": i1s}]);
    for (n, old, new, identity, sidecars, state, code) in [
        tv(1, &i1m, side1, "failed", "rollback_incomplete"),
        tv(2, &i2m, json!([]), "failed", "rollback_incomplete"),
        tv(3, &i3m, json!([]), "failed", "rollback_incomplete"),
        tv(4, &i4m, json!([]), "failed", "destination_exists"),
        tv(
            5,
            &json!({"unexpected": true}),
            json!([]),
            "failed",
            "rollback_incomplete",
        ),
    ] {
        c.execute("INSERT INTO rename_items(command_id,kind,series_id,file_id,old_path,new_path,identity_json,sidecars_json,state,error_code) VALUES(?,'file',1,?,?,?,?,?,?,?)",
            params![TV_CMD, n, old, new, identity, sidecars, state, code]).await?;
    }
    c.execute("INSERT INTO rename_items(command_id,kind,movie_id,file_id,old_path,new_path,identity_json,sidecars_json,state,error_code) VALUES(?,'file',1,1,?,?,?,'[]','failed','rollback_incomplete')",
        params![MOVIE_CMD, s.s("lib/Film/old.mkv"), s.s("lib/Film/new.mkv"), imm.to_string()]).await?;
    // Valid transitions; the old binary counted each incomplete attempt as one failed item.
    for (id, failed) in [(TV_CMD, 5), (MOVIE_CMD, 1)] {
        c.execute(
            "UPDATE rename_commands SET status='running',attempts=1,started_at=1 WHERE id=?",
            [id],
        )
        .await?;
        c.execute(
            "UPDATE rename_commands SET items_failed=? WHERE id=?",
            params![failed, id],
        )
        .await?;
        c.execute("UPDATE rename_commands SET status='failed',completed_at=2,error_code='items_failed' WHERE id=?", [id]).await?;
    }
    let ids: Vec<i64> = {
        let mut rows = c
            .query("SELECT id FROM rename_items ORDER BY id", ())
            .await?;
        let mut v = vec![];
        while let Some(r) = rows.next().await? {
            v.push(r.get(0)?);
        }
        v
    };
    let (item1, item2, item3, item4, item5, movie) =
        (ids[0], ids[1], ids[2], ids[3], ids[4], ids[5]);
    let snapshot = || async {
        let mut rows = c
            .query(
                "SELECT state,coalesce(error_code,'') FROM rename_items ORDER BY id",
                (),
            )
            .await
            .unwrap();
        let mut v = vec![];
        while let Some(r) = rows.next().await.unwrap() {
            v.push((r.get::<String>(0).unwrap(), r.get::<String>(1).unwrap()));
        }
        v
    };
    let counters = |id: &'static str| {
        let c = c.clone();
        async move {
            let r = c
                .query(
                    "SELECT items_renamed,items_failed,status FROM rename_commands WHERE id=?",
                    [id],
                )
                .await
                .unwrap()
                .next()
                .await
                .unwrap()
                .unwrap();
            (
                r.get::<i64>(0).unwrap(),
                r.get::<i64>(1).unwrap(),
                r.get::<String>(2).unwrap(),
            )
        }
    };
    let before = snapshot().await;
    let policy = commands::housekeeping::Policy {
        retention_seconds: 1000,
        min_keep: 0,
        ..Default::default()
    };

    // The failed legacy class pins its command's history, but no new binary recovers it by itself.
    assert_eq!(
        commands::housekeeping::prune(&db, &policy, 2_000_000_000)
            .await?
            .deleted_from("rename_commands", "tv"),
        0
    );
    worker(&db, &api).await.shutdown().await;
    assert_eq!(
        snapshot().await,
        before,
        "startup recovery ignores historical failed rows"
    );

    // Inventory lists exactly the legacy class (not item 4), typed per domain.
    let page = api
        .ok("GET", "/api/v1/rename/legacy-recovery", None, 200)
        .await;
    assert_eq!(page["total"], 5);
    let listed: Vec<i64> = page["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["item_id"].as_i64().unwrap())
        .collect();
    assert_eq!(listed, vec![item1, item2, item3, item5, movie]);
    let tv_only = api
        .ok(
            "GET",
            "/api/v1/rename/legacy-recovery?media_type=movies",
            None,
            200,
        )
        .await;
    assert_eq!(tv_only["total"], 1);
    assert_eq!(tv_only["items"][0]["media_type"], "movies");

    // Dry run reports effects and changes nothing; the flag has no default.
    let post = |dry: bool, items: Vec<i64>| json!({"dry_run": dry, "item_ids": items});
    api.ok(
        "POST",
        "/api/v1/rename/legacy-recovery",
        Some(json!({"item_ids": [item1]})),
        400,
    )
    .await;
    let dry = api
        .ok(
            "POST",
            "/api/v1/rename/legacy-recovery",
            Some(post(true, vec![item1, item2, item3, item4, item5, movie])),
            200,
        )
        .await;
    let by = |report: &Value, id: i64| {
        report["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["item_id"] == id)
            .unwrap()
            .clone()
    };
    let one = by(&dry, item1);
    assert_eq!(
        (
            one["layout"].as_str(),
            one["action"].as_str(),
            one["items_failed_delta"].as_i64(),
            one["command_items_failed"].as_i64()
        ),
        (Some("partial"), Some("roll_forward"), Some(-1), Some(5))
    );
    assert_eq!(one["sidecars"][0]["new_path"], s.s("lib/Show/new1.srt"));
    assert_eq!(one["reopened"], false);
    assert_eq!(
        (
            by(&dry, item2)["layout"].as_str(),
            by(&dry, item2)["refusal"].as_str()
        ),
        (Some("conflict"), Some("layout_conflict"))
    );
    assert_eq!(
        (
            by(&dry, item3)["layout"].as_str(),
            by(&dry, item3)["action"].as_str()
        ),
        (Some("at_source"), Some("settle_restored"))
    );
    assert_eq!(by(&dry, item4)["refusal"], "not_legacy");
    assert_eq!(by(&dry, item5)["refusal"], "journal_invalid");
    let film = by(&dry, movie);
    assert_eq!(
        (
            film["media_type"].as_str(),
            film["owner_id"].as_i64(),
            film["layout"].as_str()
        ),
        (Some("movies"), Some(1), Some("moved"))
    );
    assert_eq!(snapshot().await, before);
    assert_eq!(counters(TV_CMD).await, (0, 5, "failed".into()));
    assert!(!s.exists("lib/Show/new1.srt") && s.exists("lib/Show/new1.mkv"));

    // Unknown IDs reject the whole request before any write.
    api.ok(
        "POST",
        "/api/v1/rename/legacy-recovery",
        Some(post(false, vec![item1, 999_999])),
        404,
    )
    .await;
    assert_eq!(snapshot().await, before);

    // Explicit admission of the movie alone cannot touch the series that shares its ID.
    let applied = api
        .ok(
            "POST",
            "/api/v1/rename/legacy-recovery",
            Some(post(false, vec![movie])),
            200,
        )
        .await;
    assert_eq!(by(&applied, movie)["reopened"], true);
    assert_eq!(counters(MOVIE_CMD).await, (0, 0, "failed".into()));
    assert_eq!(counters(TV_CMD).await, (0, 5, "failed".into()));
    let rerun = api
        .ok(
            "POST",
            "/api/v1/rename/legacy-recovery",
            Some(post(false, vec![movie])),
            200,
        )
        .await;
    assert_eq!(
        (
            by(&rerun, movie)["refusal"].as_str(),
            by(&rerun, movie)["reopened"].clone()
        ),
        (Some("not_legacy"), json!(false))
    );
    assert_eq!(
        counters(MOVIE_CMD).await,
        (0, 0, "failed".into()),
        "a rerun cannot decrement twice"
    );

    // The series items: refused ones stay untouched, the verified-original one settles without a
    // media change, the partial one reopens.
    let applied = api
        .ok(
            "POST",
            "/api/v1/rename/legacy-recovery",
            Some(post(false, vec![item1, item2, item3, item4, item5])),
            200,
        )
        .await;
    assert_eq!(
        [item1, item2, item3, item4, item5].map(|i| by(&applied, i)["reopened"].as_bool().unwrap()),
        [true, false, true, false, false]
    );
    let after = snapshot().await;
    assert_eq!(after[0], ("planned".into(), "rollback_incomplete".into()));
    assert_eq!(after[1], ("failed".into(), "rollback_incomplete".into()));
    assert_eq!(
        after[2],
        ("rolled_back".into(), "legacy_rollback_verified".into())
    );
    assert_eq!(after[3], ("failed".into(), "destination_exists".into()));
    assert_eq!(after[4], ("failed".into(), "rollback_incomplete".into()));
    assert_eq!(counters(TV_CMD).await, (0, 4, "failed".into()));
    // Persisting the transition touched no media.
    assert!(
        !s.exists("lib/Show/new1.srt")
            && s.exists("lib/Show/old1.srt")
            && s.exists("lib/Show/new1.mkv")
    );
    // Reopened journals are protected as current recovery handles.
    assert_eq!(
        commands::housekeeping::prune(&db, &policy, 2_000_000_000)
            .await?
            .deleted_from("rename_commands", "movies"),
        0
    );

    // The worker's existing journal recovery finishes both reopened groups.
    worker(&db, &api).await.shutdown().await;
    assert!(s.exists("lib/Show/new1.srt") && !s.exists("lib/Show/old1.srt"));
    assert_eq!(
        path_of(&c, "episode_files", 1).await,
        s.s("lib/Show/new1.mkv")
    );
    assert_eq!(path_of(&c, "movie_files", 1).await, s.s("lib/Film/new.mkv"));
    assert_eq!(
        path_of(&c, "episode_files", 3).await,
        s.s("lib/Show/old3.mkv")
    );
    assert_eq!(counters(MOVIE_CMD).await, (1, 0, "failed".into()));
    assert_eq!(counters(TV_CMD).await, (1, 4, "failed".into()));
    let events: i64 = c
        .query("SELECT count(*) FROM rename_events", ())
        .await?
        .next()
        .await?
        .unwrap()
        .get(0)?;
    assert_eq!(
        events, 2,
        "one event per recovered rename, none for the settled item"
    );
    worker(&db, &api).await.shutdown().await;
    assert_eq!(
        counters(TV_CMD).await,
        (1, 4, "failed".into()),
        "repeated recovery is idempotent"
    );

    // The collision stays a refusal until the unrelated file is removed; then it is admissible.
    let blocked = api
        .ok(
            "POST",
            "/api/v1/rename/legacy-recovery",
            Some(post(true, vec![item2])),
            200,
        )
        .await;
    assert_eq!(by(&blocked, item2)["refusal"], "layout_conflict");
    assert_eq!(std::fs::read(s.0.join("lib/Show/old2.mkv"))?, b"intruder");
    std::fs::remove_file(s.0.join("lib/Show/old2.mkv"))?;
    let applied = api
        .ok(
            "POST",
            "/api/v1/rename/legacy-recovery",
            Some(post(false, vec![item2])),
            200,
        )
        .await;
    assert_eq!(by(&applied, item2)["reopened"], true);
    worker(&db, &api).await.shutdown().await;
    assert_eq!(
        path_of(&c, "episode_files", 2).await,
        s.s("lib/Show/new2.mkv")
    );
    assert_eq!(counters(TV_CMD).await, (2, 3, "failed".into()));

    // A command that is still active for the owner blocks reopening; a counter that cannot be
    // decremented is reported, not made negative.
    c.execute(
        "UPDATE rename_commands SET items_failed=0 WHERE id=?",
        [TV_CMD],
    )
    .await?;
    c.execute("UPDATE rename_items SET new_path=?,state='failed',error_code='rollback_incomplete' WHERE id=?", params![s.s("lib/Show/new4.mkv"), item4]).await?;
    std::fs::rename(s.0.join("lib/Show/old4.mkv"), s.0.join("lib/Show/new4.mkv"))?;
    let stuck = api
        .ok(
            "POST",
            "/api/v1/rename/legacy-recovery",
            Some(post(false, vec![item4])),
            200,
        )
        .await;
    assert_eq!(
        (
            by(&stuck, item4)["refusal"].as_str(),
            by(&stuck, item4)["layout"].as_str()
        ),
        (Some("counter_inconsistent"), Some("moved"))
    );
    assert_eq!(counters(TV_CMD).await.1, 0);

    // Resolved journals no longer pin history; the unresolved legacy rows still do.
    assert_eq!(
        commands::housekeeping::prune(&db, &policy, 2_000_000_000)
            .await?
            .deleted_from("rename_commands", "movies"),
        1
    );
    assert_eq!(
        commands::housekeeping::prune(&db, &policy, 2_000_000_000)
            .await?
            .deleted_from("rename_commands", "tv"),
        0
    );
    Ok(())
}

#[tokio::test]
async fn legacy_inventory_can_reach_items_beyond_command_capacity() -> R {
    let (_lock, _s, _db, c, api) = setup().await?;
    for batch in 0..2 {
        let id = uuid::Uuid::new_v4().to_string();
        c.execute("INSERT INTO rename_commands(id,name,media_type,priority,status,attempts,next_attempt_at,created_at) VALUES(?,'rename_series','tv',0,'queued',0,0,0)", [id.as_str()]).await?;
        // Historical journals can outnumber active commands. Invalid identity evidence
        // remains inventory-visible without requiring 1100 real filesystem fixtures.
        c.execute("WITH RECURSIVE n(value) AS (SELECT 1 UNION ALL SELECT value+1 FROM n WHERE value<550) INSERT INTO rename_items(id,command_id,kind,series_id,file_id,old_path,new_path,identity_json,state,error_code) SELECT ?+value,?,'file',1,?+value,'/old/'||value,'/new/'||value,'{}','failed','rollback_incomplete' FROM n", params![batch*550, id.clone(), batch*550]).await?;
        c.execute(
            "UPDATE rename_commands SET status='failed',completed_at=1,error_code='items_failed',items_failed=550 WHERE id=?",
            [id.as_str()],
        )
        .await?;
    }
    for offset in [1025, 1050, 1075] {
        let page = api
            .ok(
                "GET",
                &format!("/api/v1/rename/legacy-recovery?limit=25&offset={offset}"),
                None,
                200,
            )
            .await;
        assert_eq!(page["total"], 1100);
        assert_eq!(page["offset"], offset);
        let ids: Vec<i64> = page["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|item| item["item_id"].as_i64().unwrap())
            .collect();
        assert_eq!(ids, ((offset + 1)..=(offset + 25)).collect::<Vec<_>>());
    }
    let page = api
        .ok(
            "GET",
            "/api/v1/rename/legacy-recovery?offset=1100",
            None,
            200,
        )
        .await;
    assert!(page["items"].as_array().unwrap().is_empty());
    api.ok("GET", "/api/v1/rename/legacy-recovery?limit=26", None, 400)
        .await;
    Ok(())
}

#[tokio::test]
async fn folder_rename_rejects_declared_overlaps_in_both_domains() -> R {
    for tv in [true, false] {
        for same_domain in [true, false] {
            let (_lock, s, db, c, api) = setup().await?;
            let owner = if tv { "series" } else { "movies" };
            let other = if same_domain == tv {
                "series"
            } else {
                "movies"
            };
            let other_id = if same_domain { 2 } else { 1 };
            if tv {
                seed_series(&c, 1, "Target", &s.s("lib/old"), None).await;
            } else {
                seed_movie(&c, 1, "Target", &s.s("lib/old"), None).await;
            }
            if other == "series" {
                seed_series(&c, other_id, "Other", &s.s("other"), None).await;
            } else {
                seed_movie(&c, other_id, "Other", &s.s("other"), None).await;
            }
            s.write("lib/old/media.mkv");
            naming_tv(&c, true, "ep", None, None).await;
            naming_movies(&c, true, "film", Some("{Movie Title}")).await;
            let domain = if tv { "tv" } else { "movies" };
            let ids = if tv { "series_ids" } else { "movie_ids" };
            let route = format!("/api/v1/{domain}/rename-folder-preview?{ids}=1");
            for (declared, blocked) in [
                ("lib/TargetExtra", false),
                ("lib/Target", true),
                ("lib/Target/", true),
                ("lib", true),
                ("lib/Target/child", true),
            ] {
                c.execute(
                    &format!("UPDATE {other} SET path=? WHERE id=?"),
                    params![s.s(declared), other_id],
                )
                .await?;
                let preview = api.ok("GET", &route, None, 200).await;
                assert_eq!(
                    preview["items"][0]["status"],
                    if blocked { "blocked" } else { "change" },
                    "{owner} vs {other}: {declared}: {preview}"
                );
                if blocked {
                    assert_eq!(
                        preview["items"][0]["reasons"],
                        json!(["destination_in_use"])
                    );
                }
            }
            let runtime = worker(&db, &api).await;
            let name = if tv {
                "rename_series_folder"
            } else {
                "rename_movie_folder"
            };
            let done = command(
                &api,
                json!({"name":name,"target":{"media_type":domain,ids:[1]},"priority":"normal"}),
            )
            .await;
            assert_eq!(
                done["items"][0]["error_code"], "destination_in_use",
                "{done}"
            );
            assert_eq!(path_of(&c, owner, 1).await, s.s("lib/old"));
            assert!(s.exists("lib/old/media.mkv") && !s.exists("lib/Target"));
            runtime.shutdown().await;
        }
    }
    Ok(())
}

#[tokio::test]
async fn folder_rename_recovery_rechecks_declarations_before_committing() -> R {
    for tv in [true, false] {
        let (_lock, s, db, c, api) = setup().await?;
        let (domain, owner, owner_column, name) = if tv {
            ("tv", "series", "series_id", "rename_series_folder")
        } else {
            ("movies", "movies", "movie_id", "rename_movie_folder")
        };
        if tv {
            seed_series(&c, 1, "Target", &s.s("lib/old"), None).await;
        } else {
            seed_movie(&c, 1, "Target", &s.s("lib/old"), None).await;
        }
        s.write("lib/old/media.mkv");
        let ident = journal_identity(&s.0.join("lib/old"));
        let command_id = uuid::Uuid::new_v4().to_string();
        // Exercise admitted -> claimed -> interrupted states so the recovery fixture obeys queue guards.
        c.execute("INSERT INTO rename_commands(id,name,media_type,priority,status,attempts,next_attempt_at,created_at) VALUES(?,?,?,0,'queued',0,0,0)", params![command_id.clone(),name,domain]).await?;
        c.execute(&format!("INSERT INTO rename_command_targets(command_id,ordinal,{owner_column}) VALUES(?,0,1)"), [command_id.clone()]).await?;
        c.execute(
            "UPDATE rename_commands SET status='running',attempts=1,started_at=1 WHERE id=?",
            [command_id.clone()],
        )
        .await?;
        c.execute(&format!("INSERT INTO rename_items(command_id,kind,{owner_column},old_path,new_path,identity_json,state) VALUES(?,'folder',1,?,?,?,'planned')"), params![command_id.clone(),s.s("lib/old"),s.s("lib/Target"),ident.to_string()]).await?;
        std::fs::rename(s.0.join("lib/old"), s.0.join("lib/Target"))?;
        c.execute("UPDATE rename_commands SET status='failed',completed_at=2,error_code='interrupted' WHERE id=?", [command_id]).await?;
        // A new declaration after planning must roll the moved folder back, even without a directory.
        if tv {
            seed_movie(&c, 1, "Other", &s.s("lib/Target/child"), None).await;
        } else {
            seed_series(&c, 1, "Other", &s.s("lib/Target/child"), None).await;
        }
        let runtime = worker(&db, &api).await;
        let row = c
            .query("SELECT state,error_code FROM rename_items", ())
            .await?
            .next()
            .await?
            .unwrap();
        assert_eq!(row.get::<String>(0)?, "rolled_back");
        assert_eq!(row.get::<String>(1)?, "destination_in_use");
        assert_eq!(path_of(&c, owner, 1).await, s.s("lib/old"));
        assert!(s.exists("lib/old/media.mkv") && !s.exists("lib/Target"));
        assert_eq!(
            c.query("SELECT COUNT(*) FROM rename_events", ())
                .await?
                .next()
                .await?
                .unwrap()
                .get::<i64>(0)?,
            0
        );
        runtime.shutdown().await;
    }
    Ok(())
}

#[tokio::test]
async fn folder_rename_restores_the_folder_when_the_library_refuses_the_new_path() -> R {
    let (_lock, s, db, c, api) = setup().await?;
    naming_tv(
        &c,
        true,
        "{Series Title} - S{season:00}E{episode:00}",
        Some("Season {season}"),
        Some(0),
    )
    .await;
    seed_series(&c, 1, "Target", &s.s("lib/old"), None).await;
    seed_file(&c, 1, 1, &s.s("lib/old/media.mkv")).await;
    s.write("lib/old/media.mkv");
    // Stands in for any constraint that refuses a file's new path.
    c.execute_batch(
        "CREATE TRIGGER refuse_path BEFORE UPDATE OF path ON episode_files
         BEGIN SELECT RAISE(ABORT,'refused'); END;",
    )
    .await?;
    let runtime = worker(&db, &api).await;
    let done = command(
        &api,
        json!({"name":"rename_series_folder","target":{"media_type":"tv","series_ids":[1]},"priority":"normal"}),
    )
    .await;
    assert_eq!(done["status"], "failed", "{done}");
    assert_eq!(done["items_failed"], 1, "{done}");
    assert_eq!(done["items_renamed"], 0, "{done}");
    let row = c
        .query("SELECT state,error_code FROM rename_items", ())
        .await?
        .next()
        .await?
        .unwrap();
    assert_eq!(row.get::<String>(0)?, "rolled_back");
    assert_eq!(row.get::<String>(1)?, "library_state_conflict");
    drop(row); // An open row keeps this connection on its old snapshot.
    assert!(s.exists("lib/old/media.mkv") && !s.exists("lib/Target"));
    assert_eq!(path_of(&c, "series", 1).await, s.s("lib/old"));
    assert_eq!(
        path_of(&c, "episode_files", 1).await,
        s.s("lib/old/media.mkv")
    );
    // Without the constraint the same request succeeds.
    c.execute_batch("DROP TRIGGER refuse_path").await?;
    let done = run_rename(&api, "rename_series_folder", "series_ids", 1).await;
    assert_eq!(done["items_renamed"], 1, "{done}");
    assert_eq!(
        path_of(&c, "episode_files", 1).await,
        s.s("lib/Target/media.mkv")
    );
    assert!(s.exists("lib/Target/media.mkv") && !s.exists("lib/old"));
    runtime.shutdown().await;
    Ok(())
}

// ---- Real case-insensitive filesystem (issue #49) ----
//
// Reasoning: the unit tests above simulate alias lookups on a case-sensitive filesystem. These
// tests run the real command, journal and recovery paths on a directory that really folds case.
// They are `#[ignore]`d because they need a disposable case-insensitive directory; run them with
//   tests/support/with-casefold-dir.sh cargo test --locked --test commands_suite \
//       rename_commands::real_casefold -- --ignored --test-threads=1 --nocapture
// Without `HRRDARR_CASEFOLD_DIR` (or when the capability probe fails) they FAIL with an
// "UNSUPPORTED" message; they never pass by silently falling back to a case-sensitive directory.
const CASEFOLD_ENV: &str = "HRRDARR_CASEFOLD_DIR";

/// Proves the directory folds case and records what it is, or says why it does not.
fn casefold_evidence(dir: &std::path::Path) -> Result<String, String> {
    use std::os::unix::fs::MetadataExt;
    let probe = dir.join("probe.mkv");
    std::fs::write(&probe, b"x").map_err(|e| format!("cannot write the fixture: {e}"))?;
    let result = (|| {
        let alias = std::fs::metadata(dir.join("PROBE.MKV"))
            .map_err(|_| "an upper-case lookup does not resolve the lower-case entry")?;
        let real = std::fs::metadata(&probe).map_err(|e| e.to_string())?;
        if (alias.dev(), alias.ino()) != (real.dev(), real.ino()) {
            return Err("alias and entry have different identities".to_owned());
        }
        let listing: Vec<_> = std::fs::read_dir(dir)
            .map_err(|e| e.to_string())?
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        if listing != ["probe.mkv"] {
            return Err(format!(
                "enumeration shows more than the original spelling: {listing:?}"
            ));
        }
        match std::fs::hard_link(&probe, dir.join("PROBE.MKV")) {
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            other => return Err(format!("a second spelling could be created: {other:?}")),
        }
        // The mount that holds the directory, for the evidence record.
        let canonical = dir.canonicalize().map_err(|e| e.to_string())?;
        let info = std::fs::read_to_string("/proc/self/mountinfo").unwrap_or_default();
        let mount = info
            .lines()
            .filter_map(|l| {
                let f: Vec<_> = l.split(' ').collect();
                let at = f.iter().position(|x| *x == "-")?;
                canonical
                    .starts_with(f.get(4)?)
                    .then(|| (f[4].len(), format!("{} on {} ({})", f[at + 1], f[4], f[5])))
            })
            .max()
            .map(|(_, m)| m)
            .unwrap_or_else(|| "mount not found".into());
        Ok(format!(
            "device {} inode {}; {mount}; alias lookup resolves the same inode; enumeration keeps the original spelling; a second spelling cannot be linked",
            real.dev(),
            real.ino()
        ))
    })();
    let _ = std::fs::remove_file(&probe);
    result
}

/// A library root below a verified case-insensitive directory; removed on drop.
struct Fold(PathBuf);
impl Fold {
    fn provision() -> Self {
        let base = std::env::var_os(CASEFOLD_ENV).map(PathBuf::from).unwrap_or_else(|| {
            panic!(
                "UNSUPPORTED: {CASEFOLD_ENV} is not set. Provision a disposable case-insensitive directory, e.g. \
                 tests/support/with-casefold-dir.sh cargo test --locked --test commands_suite rename_commands::real_casefold -- --ignored"
            )
        });
        let root = base.join(format!("run-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&root).unwrap_or_else(|e| panic!("UNSUPPORTED: {base:?}: {e}"));
        match casefold_evidence(&root) {
            Ok(evidence) => eprintln!("casefold evidence: {evidence}"),
            Err(why) => {
                let _ = std::fs::remove_dir_all(&root);
                panic!("UNSUPPORTED: {base:?} is not a case-insensitive directory: {why}");
            }
        }
        Self(root)
    }
    fn s(&self, rel: &str) -> String {
        format!("{}/{rel}", self.0.display())
    }
    fn write(&self, rel: &str) {
        let p = self.0.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, rel.as_bytes()).unwrap();
    }
    /// Exact on-disk spellings (what enumeration reports, never what a lookup resolves).
    fn names(&self, rel: &str) -> Vec<String> {
        let mut v: Vec<_> = std::fs::read_dir(self.0.join(rel))
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        v.sort();
        v
    }
    /// What the on-disk entry is called, found by case-insensitive comparison.
    fn spelled(&self, rel_dir: &str, name: &str) -> Option<String> {
        self.names(rel_dir)
            .into_iter()
            .find(|n| n.eq_ignore_ascii_case(name))
    }
    fn ident(&self, rel: &str) -> Value {
        journal_identity(&self.0.join(rel))
    }
    /// Test-side stand-in for an effective case change (what an interrupted run leaves behind).
    fn force_case(&self, dir: &str, from: &str, to: &str) {
        let d = self.0.join(dir);
        let tmp = d.join("force-case-tmp");
        std::fs::rename(d.join(from), &tmp).unwrap();
        std::fs::rename(&tmp, d.join(to)).unwrap();
    }
    /// Leaves the entry under the transit name the recovery code looks for.
    fn into_transit(&self, dir: &str, from: &str) {
        use std::os::unix::fs::MetadataExt;
        let m = std::fs::metadata(self.0.join(dir).join(from)).unwrap();
        let name = hrrdarr::rename::case_transit_name(m.dev(), m.ino());
        std::fs::rename(self.0.join(dir).join(from), self.0.join(dir).join(name)).unwrap();
    }
}
impl Drop for Fold {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
async fn setup_fold() -> R<(
    tokio::sync::MutexGuard<'static, ()>,
    Scratch,
    Fold,
    Arc<Database>,
    hrrdarr::db::PooledConnection,
    Api,
)> {
    let (lock, s, db, c, api) = setup().await?;
    Ok((lock, s, Fold::provision(), db, c, api))
}
async fn event_total(api: &Api) -> i64 {
    api.ok("GET", "/api/v1/rename/events", None, 200).await["total"]
        .as_i64()
        .unwrap()
}
async fn run_rename(api: &Api, name: &str, owner: &str, id: i64) -> Value {
    let domain = if owner == "series_ids" {
        "tv"
    } else {
        "movies"
    };
    let done = command(
        api,
        json!({"name":name,"target":{"media_type":domain,owner:[id]},"priority":"normal"}),
    )
    .await;
    assert_eq!(done["status"], "succeeded", "{name}: {done}");
    done
}

#[tokio::test]
#[ignore = "needs a real case-insensitive directory: tests/support/with-casefold-dir.sh"]
async fn real_casefold_case_only_renames_run_forward_and_back_for_tv_and_movies() -> R {
    let (_lock, _db_dir, f, db, c, api) = setup_fold().await?;
    seed_series(&c, 1, "Show", &f.s("show"), Some(0)).await;
    f.write("show/ep.mkv");
    f.write("show/ep.srt");
    seed_file(&c, 1, 1, &f.s("show/ep.mkv")).await;
    seed_episode(&c, 1, 1, 1, 1, "One", Some(1)).await;
    seed_movie(
        &c,
        1,
        "Film",
        &f.s("film"),
        Some((1, &f.s("film/FILM.mkv"))),
    )
    .await;
    f.write("film/FILM.mkv");
    f.write("film/FILM.srt");
    naming_tv(&c, true, "EP", None, None).await;
    naming_movies(&c, true, "{Movie Title}", Some("{Movie Title}")).await;
    let runtime = worker(&db, &api).await;
    let mut events = event_total(&api).await;

    // TV file + sidecar: ep -> EP, then back. The kernel treats renameat("ep.mkv", "EP.mkv") as a
    // same-inode no-op here, so a "successful" rename must still change the stored spelling.
    let done = run_rename(&api, "rename_series", "series_ids", 1).await;
    assert_eq!(done["items_renamed"], 1, "{done}");
    assert_eq!(
        f.names("show"),
        ["EP.mkv", "EP.srt"],
        "disk spelling after forward"
    );
    assert_eq!(path_of(&c, "episode_files", 1).await, f.s("show/EP.mkv"));
    assert_eq!(event_total(&api).await, events + 1);
    events += 1;
    let again = run_rename(&api, "rename_series", "series_ids", 1).await;
    assert_eq!(
        (
            again["items_renamed"].as_i64(),
            again["items_unchanged"].as_i64()
        ),
        (Some(0), Some(1))
    );
    assert_eq!(event_total(&api).await, events, "a retry records nothing");
    naming_tv(&c, true, "ep", None, None).await;
    let done = run_rename(&api, "rename_series", "series_ids", 1).await;
    assert_eq!(done["items_renamed"], 1, "{done}");
    assert_eq!(
        f.names("show"),
        ["ep.mkv", "ep.srt"],
        "disk spelling after reverse"
    );
    assert_eq!(path_of(&c, "episode_files", 1).await, f.s("show/ep.mkv"));
    events += 1;

    // TV folder: show -> Show -> show (the file path prefix follows in the same transaction).
    for (title, spelling) in [("Show", "Show"), ("show", "show")] {
        c.execute("UPDATE series SET title=? WHERE id=1", [title])
            .await?;
        let done = run_rename(&api, "rename_series_folder", "series_ids", 1).await;
        assert_eq!(done["items_renamed"], 1, "{done}");
        assert_eq!(
            f.spelled("", "show").as_deref(),
            Some(spelling),
            "series folder spelling"
        );
        assert_eq!(path_of(&c, "series", 1).await, f.s(spelling));
        assert_eq!(
            path_of(&c, "episode_files", 1).await,
            f.s(&format!("{spelling}/ep.mkv"))
        );
        assert_eq!(
            f.names(spelling),
            ["ep.mkv", "ep.srt"],
            "contents survive the folder rename"
        );
        events += 1;
        assert_eq!(event_total(&api).await, events);
    }

    // Movies: the same, file then folder, through Film -> FILM -> film.
    for title in ["Film", "FILM", "film"] {
        c.execute("UPDATE movie_metadata SET title=? WHERE id=1001", [title])
            .await?;
        let done = run_rename(&api, "rename_movie", "movie_ids", 1).await;
        let folder = f.spelled("", "film").unwrap();
        assert_eq!(
            done["items_renamed"].as_i64().unwrap() + done["items_unchanged"].as_i64().unwrap(),
            1,
            "{done}"
        );
        assert_eq!(
            f.names(&folder),
            [format!("{title}.mkv"), format!("{title}.srt")],
            "movie file + sidecar"
        );
        assert_eq!(
            path_of(&c, "movie_files", 1).await,
            f.s(&format!("{folder}/{title}.mkv"))
        );
        run_rename(&api, "rename_movie_folder", "movie_ids", 1).await;
        assert_eq!(
            f.spelled("", "film").as_deref(),
            Some(title),
            "movie folder spelling"
        );
        assert_eq!(path_of(&c, "movies", 1).await, f.s(title));
        assert_eq!(
            path_of(&c, "movie_files", 1).await,
            f.s(&format!("{title}/{title}.mkv"))
        );
    }
    runtime.shutdown().await;
    Ok(())
}

/// Journals a group exactly as an interrupted run leaves it: `planned`, in a cancelled command.
#[allow(clippy::too_many_arguments)]
async fn plant_journal(
    c: &Connection,
    n: u32,
    movie: bool,
    owner: i64,
    folder: bool,
    file: Option<i64>,
    (old, new): (&str, &str),
    ident: &Value,
    sidecars: Value,
) {
    let id = format!("00000000-0000-4000-8000-{n:012}");
    let (name, domain, column) = match (movie, folder) {
        (false, false) => ("rename_series", "tv", "series_id"),
        (false, true) => ("rename_series_folder", "tv", "series_id"),
        (true, false) => ("rename_movie", "movies", "movie_id"),
        (true, true) => ("rename_movie_folder", "movies", "movie_id"),
    };
    c.execute("INSERT INTO rename_commands(id,name,media_type,priority,status,attempts,next_attempt_at,created_at) VALUES(?,?,?,0,'queued',0,0,0)", params![id.clone(), name, domain]).await.unwrap();
    c.execute(
        &format!("INSERT INTO rename_command_targets(command_id,ordinal,{column}) VALUES(?,0,?)"),
        params![id.clone(), owner],
    )
    .await
    .unwrap();
    c.execute(&format!("INSERT INTO rename_items(command_id,kind,{column},file_id,old_path,new_path,identity_json,sidecars_json,state) VALUES(?,?,?,?,?,?,?,?,'planned')"),
        params![id.clone(), if folder { "folder" } else { "file" }, owner, file, old, new, ident.to_string(), sidecars.to_string()]).await.unwrap();
    // Worker start re-queues interrupted commands; a cancelled one stays put, so only journal
    // recovery (which ignores the command's status) acts on the planted item.
    for sql in [
        "UPDATE rename_commands SET status='running',attempts=1,started_at=1 WHERE id=?",
        "UPDATE rename_commands SET status='cancelled',completed_at=2 WHERE id=?",
    ] {
        c.execute(sql, [id.clone()]).await.unwrap();
    }
}
async fn journal_states(c: &Connection) -> Vec<(i64, String, Option<String>)> {
    let mut rows = c
        .query("SELECT COALESCE(series_id,movie_id)+CASE WHEN movie_id IS NULL THEN 0 ELSE 100 END,state,error_code FROM rename_items ORDER BY id", ())
        .await
        .unwrap();
    let mut v = vec![];
    while let Some(r) = rows.next().await.unwrap() {
        v.push((r.get(0).unwrap(), r.get(1).unwrap(), r.get(2).unwrap()));
    }
    v
}

fn rewrite_preserving_mtime(path: &Path, replace: bool) -> R<bool> {
    let before = std::fs::metadata(path)?;
    if replace {
        std::fs::remove_file(path)?;
    }
    std::fs::write(path, b"other")?;
    std::fs::File::options()
        .write(true)
        .open(path)?
        .set_modified(before.modified()?)?;
    let after = std::fs::metadata(path)?;
    assert_eq!(
        (after.len(), after.modified()?),
        (before.len(), before.modified()?)
    );
    Ok(before.ino() == after.ino())
}

#[tokio::test]
async fn published_group_binds_the_created_season_directory_and_each_file_on_restart() -> R {
    let (_lock, s, db, c, api) = setup().await?;
    let root = s.0.join("show");
    let season = root.join("Season 01");
    let (old, new) = (root.join("old.mkv"), season.join("Final.mkv"));
    std::fs::create_dir(&root)?;
    std::fs::write(&old, b"media")?;
    std::fs::write(old.with_extension("srt"), b"capt1")?;
    seed_series(&c, 1, "Show", root.to_str().unwrap(), Some(1)).await;
    seed_file(&c, 1, 1, old.to_str().unwrap()).await;
    seed_episode(&c, 1, 1, 1, 1, "Pilot", Some(1)).await;
    naming_tv(&c, true, "Final", Some("Season {season:00}"), None).await;
    let driver = commands::start_driven(db.clone(), api.client.clone()).await?;
    c.execute("CREATE TRIGGER fail_rename_commit BEFORE INSERT ON rename_events BEGIN SELECT RAISE(ABORT,'interrupted after physical publication'); END", ()).await?;
    api.ok(
        "POST",
        "/api/v1/rename/commands",
        Some(json!({
            "name":"rename_series","target":{"media_type":"tv","series_ids":[1]},"priority":"high"
        })),
        202,
    )
    .await;
    assert!(driver.step().await.is_err());
    assert_eq!(std::fs::read(&new)?, b"media");
    assert_eq!(std::fs::read(new.with_extension("srt"))?, b"capt1");
    assert_eq!(path_of(&c, "episode_files", 1).await, old.to_str().unwrap());
    assert_eq!(event_total(&api).await, 0);
    c.execute("DROP TRIGGER fail_rename_commit", ()).await?;
    api.stop().await?;
    drop((driver, c, db));

    // Even the exact same two inodes in a replacement season directory are not ours.
    let saved = root.join("saved");
    std::fs::rename(&season, &saved)?;
    std::fs::create_dir(&season)?;
    for name in ["Final.mkv", "Final.srt"] {
        std::fs::hard_link(saved.join(name), season.join(name))?;
    }
    let db = Arc::new(Database::open_local(s.0.join("db/h")).await?);
    let c = db.connect().await?;
    let api = Api::start(db.clone()).await;
    drop(commands::start_driven(db.clone(), api.client.clone()).await?);
    assert_eq!(
        journal_states(&c).await,
        [(1, "planned".into(), Some("rollback_incomplete".into()))]
    );
    assert_eq!(std::fs::read(&new)?, b"media");
    assert!(!old.exists());

    // Restore the directory but rewrite one sidecar in place. Only the media file
    // may roll back. Returning the admitted bytes then lets one restart complete.
    std::fs::rename(&season, root.join("replacement"))?;
    std::fs::rename(saved, &season)?;
    assert!(rewrite_preserving_mtime(&new.with_extension("srt"), false)?);
    drop(commands::start_driven(db.clone(), api.client.clone()).await?);
    assert_eq!(std::fs::read(&old)?, b"media");
    assert_eq!(std::fs::read(new.with_extension("srt"))?, b"other");
    assert_eq!(event_total(&api).await, 0);
    std::fs::write(new.with_extension("srt"), b"capt1")?;
    for _ in 0..2 {
        drop(commands::start_driven(db.clone(), api.client.clone()).await?);
        assert_eq!(journal_states(&c).await, [(1, "committed".into(), None)]);
        assert_eq!(path_of(&c, "episode_files", 1).await, new.to_str().unwrap());
        assert_eq!(std::fs::read(&new)?, b"media");
        assert_eq!(std::fs::read(new.with_extension("srt"))?, b"capt1");
        assert_eq!(event_total(&api).await, 1);
    }
    Ok(())
}

#[tokio::test]
async fn recovery_rejects_changed_media_sidecars_roots_and_unwitnessed_intents() -> R {
    let (_lock, s, db, c, api) = setup().await?;
    let mut protected = Vec::new();
    for k in 1..=7 {
        let root = s.0.join(format!("s{k}"));
        std::fs::create_dir(&root)?;
        let (old, new) = (root.join("ep.mkv"), root.join("EP.mkv"));
        std::fs::write(&old, b"media")?;
        seed_series(&c, k, "Show", root.to_str().unwrap(), Some(0)).await;
        seed_file(&c, k, k, old.to_str().unwrap()).await;
        let mut ident = journal_identity(&old);
        let m = std::fs::metadata(&old)?;
        let parked = root.join(hrrdarr::rename::case_transit_name(m.dev(), m.ino()));
        let mut sidecars = json!([]);
        if k == 4 {
            let side = root.join("ep.srt");
            std::fs::write(&side, b"capt1")?;
            sidecars =
                json!([{"old":side,"new":root.join("EP.srt"),"ident":journal_identity(&side)}]);
        }
        if k == 5 {
            ident.as_object_mut().unwrap().remove("proof");
        }
        plant_journal(
            &c,
            k as u32,
            false,
            k,
            false,
            Some(k),
            (old.to_str().unwrap(), new.to_str().unwrap()),
            &ident,
            sidecars,
        )
        .await;
        let (path, bytes) = match k {
            1 => {
                assert!(rewrite_preserving_mtime(&old, false)?);
                (old, b"other")
            }
            2 | 3 => {
                let path = if k == 2 { new } else { parked };
                std::fs::rename(old, &path)?;
                assert!(rewrite_preserving_mtime(&path, false)?);
                (path, b"other")
            }
            4 => {
                std::fs::rename(&old, new)?;
                let side = root.join("EP.srt");
                std::fs::rename(root.join("ep.srt"), &side)?;
                assert!(rewrite_preserving_mtime(&side, false)?);
                (side, b"other")
            }
            5 => (old, b"media"),
            6 => {
                // All file facts still match, even its inode. Only the owner directory changed.
                let saved = s.0.join("saved");
                std::fs::rename(&root, &saved)?;
                std::fs::create_dir(&root)?;
                std::fs::hard_link(saved.join("ep.mkv"), &old)?;
                (old, b"media")
            }
            _ => {
                std::fs::rename(&old, root.join("outside"))?;
                std::os::unix::fs::symlink(root.join("outside"), &old)?;
                (old, b"media")
            }
        };
        protected.push((path, bytes));
    }
    for _ in 0..2 {
        worker(&db, &api).await.shutdown().await;
        let states = journal_states(&c).await;
        assert_eq!(states.len(), 7);
        for (k, state, error) in states {
            assert_eq!(
                (state.as_str(), error.as_deref()),
                ("planned", Some("rollback_incomplete")),
                "owner {k}"
            );
            assert_eq!(
                path_of(&c, "episode_files", k).await,
                s.s(&format!("s{k}/ep.mkv"))
            );
        }
        for (path, bytes) in &protected {
            assert_eq!(std::fs::read(path)?, **bytes, "{path:?}");
        }
        assert_eq!(
            std::fs::read(s.0.join("s4/ep.mkv"))?,
            b"media",
            "only the witnessed media rolls back"
        );
        assert!(!s.exists("s4/ep.srt"));
        assert!(s.0.join("s7/ep.mkv").is_symlink());
        assert_eq!(event_total(&api).await, 0);
    }
    Ok(())
}

#[tokio::test]
async fn repeated_unlink_recreate_does_not_transfer_rename_authority() -> R {
    let (_lock, s, db, c, api) = setup().await?;
    seed_series(&c, 1, "Show", &s.s("show"), Some(0)).await;
    std::fs::create_dir(s.0.join("show"))?;
    let mut reused = 0;
    for n in 1..=24 {
        let old = s.0.join(format!("show/old{n}.mkv"));
        let new = s.s(&format!("show/new{n}.mkv"));
        std::fs::write(&old, b"media")?;
        seed_file(&c, n, 1, old.to_str().unwrap()).await;
        plant_journal(
            &c,
            n as u32,
            false,
            1,
            false,
            Some(n),
            (old.to_str().unwrap(), &new),
            &journal_identity(&old),
            json!([]),
        )
        .await;
        reused += usize::from(rewrite_preserving_mtime(&old, true)?);
    }
    eprintln!("rename inode reuse: {reused}/24 recreations");
    worker(&db, &api).await.shutdown().await;
    for n in 1..=24 {
        let old = s.s(&format!("show/old{n}.mkv"));
        assert_eq!(path_of(&c, "episode_files", n).await, old);
        assert_eq!(std::fs::read(old)?, b"other");
        assert!(!s.exists(&format!("show/new{n}.mkv")));
    }
    assert_eq!(event_total(&api).await, 0);
    Ok(())
}

#[tokio::test]
async fn planned_legacy_rename_requires_explicit_proof_without_charging_a_failure() -> R {
    let (_lock, s, db, c, api) = setup().await?;
    let (old, new) = (s.s("film/old.mkv"), s.s("film/new.mkv"));
    seed_movie(&c, 1, "Film", &s.s("film"), Some((1, &old))).await;
    s.write("film/old.mkv");
    s.write("film/old.srt");
    let identity = |path: &str| {
        let m = std::fs::metadata(path).unwrap();
        json!({"dev":m.dev() as i64,"ino":m.ino() as i64})
    };
    let side = json!([{"old":s.s("film/old.srt"),"new":s.s("film/new.srt"),
        "ident":identity(&s.s("film/old.srt"))}]);
    plant_journal(
        &c,
        1,
        true,
        1,
        false,
        Some(1),
        (&old, &new),
        &identity(&old),
        side,
    )
    .await;
    std::fs::rename(&old, &new)?;
    const ROUTE: &str = "/api/v1/rename/legacy-recovery";
    let selection = |dry_run: bool| Some(json!({"item_ids":[1],"dry_run":dry_run}));
    assert_eq!(api.ok("GET", ROUTE, None, 200).await["total"], 1);
    worker(&db, &api).await.shutdown().await;
    assert_eq!(path_of(&c, "movie_files", 1).await, old);
    assert!(s.exists("film/old.srt"));
    let dry = api.ok("POST", ROUTE, selection(true), 200).await;
    assert_eq!(dry["items"][0]["action"], "roll_forward");
    assert_eq!(dry["items"][0]["items_failed_delta"], 0);
    assert_eq!(dry["items"][0]["reopened"], false);
    // A changed sidecar identity must block even an explicit request.
    std::fs::rename(s.s("film/old.srt"), s.s("film/saved.srt"))?;
    s.write("film/old.srt");
    let refused = api.ok("POST", ROUTE, selection(false), 200).await;
    assert_eq!(refused["items"][0]["refusal"], "layout_conflict");
    std::fs::rename(s.s("film/old.srt"), s.s("film/unrelated.srt"))?;
    std::fs::rename(s.s("film/saved.srt"), s.s("film/old.srt"))?;
    let applied = api.ok("POST", ROUTE, selection(false), 200).await;
    assert_eq!(applied["items"][0]["reopened"], true);
    assert_eq!(applied["items"][0]["items_failed_delta"], 0);
    assert!(s.exists("film/old.srt"));
    let repeated = api.ok("POST", ROUTE, selection(false), 200).await;
    assert_eq!(repeated["items"][0]["refusal"], "not_legacy");
    for _ in 0..2 {
        worker(&db, &api).await.shutdown().await;
        assert_eq!(path_of(&c, "movie_files", 1).await, new);
        assert!(s.exists("film/new.srt"));
        assert_eq!(event_total(&api).await, 1);
        let row = c
            .query("SELECT items_failed,items_renamed FROM rename_commands", ())
            .await?
            .next()
            .await?
            .unwrap();
        assert_eq!((row.get::<i64>(0)?, row.get::<i64>(1)?), (0, 1));
    }
    Ok(())
}

#[tokio::test]
async fn explicit_legacy_reopening_seals_the_observed_file_before_worker_recovery() -> R {
    let (_lock, s, db, c, api) = setup().await?;
    let (old, new) = (s.s("film/old.mkv"), s.s("film/new.mkv"));
    seed_movie(&c, 1, "Film", &s.s("film"), Some((1, &old))).await;
    std::fs::create_dir(s.0.join("film"))?;
    std::fs::write(&old, b"media")?;
    let m = std::fs::metadata(&old)?;
    let ident = json!({"dev":m.dev() as i64,"ino":m.ino() as i64});
    plant_journal(
        &c,
        1,
        true,
        1,
        false,
        Some(1),
        (&old, &new),
        &ident,
        json!([]),
    )
    .await;
    std::fs::rename(&old, &new)?;
    c.execute(
        "UPDATE rename_items SET state='failed',error_code='rollback_incomplete'",
        (),
    )
    .await?;
    c.execute("UPDATE rename_commands SET items_failed=1", ())
        .await?;
    let report = api
        .ok(
            "POST",
            "/api/v1/rename/legacy-recovery",
            Some(json!({"item_ids":[1],"dry_run":false})),
            200,
        )
        .await;
    assert_eq!(report["items"][0]["reopened"], true);
    assert!(rewrite_preserving_mtime(Path::new(&new), false)?);
    worker(&db, &api).await.shutdown().await;
    assert_eq!(path_of(&c, "movie_files", 1).await, old);
    assert!(!Path::new(&old).exists());
    assert_eq!(std::fs::read(new)?, b"other");
    assert_eq!(event_total(&api).await, 0);
    assert_eq!(
        journal_states(&c).await,
        [(
            101,
            "planned".to_owned(),
            Some("rollback_incomplete".to_owned())
        )]
    );
    Ok(())
}

#[tokio::test]
#[ignore = "needs a real case-insensitive directory: tests/support/with-casefold-dir.sh"]
async fn real_casefold_interrupted_case_only_renames_recover_from_the_journal() -> R {
    let (_lock, _db_dir, f, db, c, api) = setup_fold().await?;
    // Series 1-4: file groups; 5-6: folders; movie 1: a movie file group.
    for k in 1..=4 {
        seed_series(&c, k, "Show", &f.s(&format!("s{k}")), Some(0)).await;
        f.write(&format!("s{k}/ep.mkv"));
        f.write(&format!("s{k}/ep.srt"));
        seed_file(&c, k, k, &f.s(&format!("s{k}/ep.mkv"))).await;
    }
    for k in 5..=6 {
        seed_series(&c, k, "Show", &f.s(&format!("t{k}")), Some(0)).await;
        f.write(&format!("t{k}/ep.mkv"));
        seed_file(&c, k, k, &f.s(&format!("t{k}/ep.mkv"))).await;
    }
    seed_movie(&c, 1, "Film", &f.s("film"), Some((7, &f.s("film/m.mkv")))).await;
    f.write("film/m.mkv");
    f.write("film/m.srt");
    let group = |k: u32| {
        let dir = format!("s{k}");
        (
            f.ident(&format!("{dir}/ep.mkv")),
            f.ident(&format!("{dir}/ep.srt")),
            dir,
        )
    };
    let sidecar = |dir: &str, ident: &Value| json!([{"old": f.s(&format!("{dir}/ep.srt")), "new": f.s(&format!("{dir}/EP.srt")), "ident": ident}]);
    let paths = |dir: &str| (f.s(&format!("{dir}/ep.mkv")), f.s(&format!("{dir}/EP.mkv")));

    // 1. Crash right after the journal intent: nothing moved yet.
    let (m, s, dir) = group(1);
    let (o, n) = paths(&dir);
    plant_journal(
        &c,
        1,
        false,
        1,
        false,
        Some(1),
        (&o, &n),
        &m,
        sidecar(&dir, &s),
    )
    .await;
    // 2. Crash after the filesystem renames, before the database commit.
    let (m, s, dir) = group(2);
    let (o, n) = paths(&dir);
    plant_journal(
        &c,
        2,
        false,
        2,
        false,
        Some(2),
        (&o, &n),
        &m,
        sidecar(&dir, &s),
    )
    .await;
    f.force_case(&dir, "ep.mkv", "EP.mkv");
    f.force_case(&dir, "ep.srt", "EP.srt");
    // 3. Crash between the two steps of the media file's rename: parked, sidecar not started.
    let (m, s, dir) = group(3);
    let (o, n) = paths(&dir);
    plant_journal(
        &c,
        3,
        false,
        3,
        false,
        Some(3),
        (&o, &n),
        &m,
        sidecar(&dir, &s),
    )
    .await;
    f.into_transit(&dir, "ep.mkv");
    // 4. A rollback that starts from a parked media file while the sidecar was replaced by an
    // unrelated file: the media returns to its original spelling, the intruder is never touched.
    let (m, s, dir) = group(4);
    let (o, n) = paths(&dir);
    plant_journal(
        &c,
        4,
        false,
        4,
        false,
        Some(4),
        (&o, &n),
        &m,
        sidecar(&dir, &s),
    )
    .await;
    f.into_transit(&dir, "ep.mkv");
    std::fs::remove_file(f.0.join("s4/ep.srt"))?;
    std::fs::write(f.0.join("s4/ep.srt"), b"intruder")?;
    // 5. A folder renamed on disk, database not yet committed; 6. a folder parked in transit.
    let (o, n) = (f.s("t5"), f.s("T5"));
    plant_journal(
        &c,
        5,
        false,
        5,
        true,
        None,
        (&o, &n),
        &f.ident("t5"),
        json!([]),
    )
    .await;
    f.force_case("", "t5", "T5");
    let (o, n) = (f.s("t6"), f.s("T6"));
    plant_journal(
        &c,
        6,
        false,
        6,
        true,
        None,
        (&o, &n),
        &f.ident("t6"),
        json!([]),
    )
    .await;
    f.into_transit("", "t6");
    // 7. A movie file parked in transit with its sidecar not started.
    let (o, n) = (f.s("film/m.mkv"), f.s("film/M.mkv"));
    let side = json!([{"old": f.s("film/m.srt"), "new": f.s("film/M.srt"), "ident": f.ident("film/m.srt")}]);
    plant_journal(
        &c,
        7,
        true,
        1,
        false,
        Some(7),
        (&o, &n),
        &f.ident("film/m.mkv"),
        side,
    )
    .await;
    f.into_transit("film", "m.mkv");

    // Worker start resolves every journal row from what is really on disk.
    let runtime = worker(&db, &api).await;
    let states = journal_states(&c).await;
    let committed = |owner: i64| (owner, "committed".to_owned(), None);
    assert_eq!(
        states,
        vec![
            committed(1),
            committed(2),
            committed(3),
            // Reasoning: main (PR #32) retains incomplete rollbacks as `planned` with
            // `rollback_incomplete` so automatic reconciliation can finish them once the obstacle
            // clears rather than stranding them in terminal `failed`.
            (4, "planned".into(), Some("rollback_incomplete".into())),
            committed(5),
            committed(6),
            committed(101),
        ],
        "journal outcomes"
    );
    for k in 1..=3 {
        assert_eq!(
            f.names(&format!("s{k}")),
            ["EP.mkv", "EP.srt"],
            "series {k} spelling"
        );
        assert_eq!(
            path_of(&c, "episode_files", k).await,
            f.s(&format!("s{k}/EP.mkv"))
        );
    }
    assert_eq!(
        f.names("s4"),
        ["ep.mkv", "ep.srt"],
        "rolled back to the original spelling"
    );
    assert_eq!(path_of(&c, "episode_files", 4).await, f.s("s4/ep.mkv"));
    assert_eq!(
        std::fs::read(f.0.join("s4/ep.srt"))?,
        b"intruder",
        "unrelated entry untouched"
    );
    for (k, folder) in [(5, "T5"), (6, "T6")] {
        assert_eq!(f.spelled("", &format!("t{k}")).as_deref(), Some(folder));
        assert_eq!(path_of(&c, "series", k).await, f.s(folder));
        assert_eq!(
            path_of(&c, "episode_files", k).await,
            f.s(&format!("{folder}/ep.mkv"))
        );
        assert_eq!(f.names(folder), ["ep.mkv"]);
    }
    assert_eq!(f.names("film"), ["M.mkv", "M.srt"]);
    assert_eq!(path_of(&c, "movie_files", 7).await, f.s("film/M.mkv"));
    assert!(
        f.names("")
            .iter()
            .chain(f.names("s3").iter())
            .all(|n| !n.starts_with(".hrrdarr-case-")),
        "no parked entry is left behind"
    );
    assert_eq!(
        event_total(&api).await,
        6,
        "one event per committed item, none for the rollback"
    );

    // A second restart retries any remaining planned item idempotently while the obstacle remains.
    runtime.shutdown().await;
    let runtime = worker(&db, &api).await;
    assert_eq!(journal_states(&c).await, states);
    assert_eq!(event_total(&api).await, 6);
    assert_eq!(f.names("s4"), ["ep.mkv", "ep.srt"]);
    runtime.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn hardlinked_case_variants_on_a_case_sensitive_directory_stay_a_protected_conflict() -> R {
    use std::os::unix::fs::MetadataExt;
    let (_lock, s, db, c, api) = setup().await?;
    seed_series(&c, 1, "Show", &s.s("lib/Show"), Some(0)).await;
    s.write("lib/Show/ep.mkv");
    std::fs::hard_link(s.0.join("lib/Show/ep.mkv"), s.0.join("lib/Show/EP.mkv"))?;
    seed_file(&c, 1, 1, &s.s("lib/Show/ep.mkv")).await;
    seed_episode(&c, 1, 1, 1, 1, "One", Some(1)).await;
    naming_tv(&c, true, "EP", None, None).await;
    // Two distinct names of one inode: a lookup of either spelling answers with the same
    // identity, which must never be mistaken for a case-insensitive alias.
    let ino = |rel: &str| std::fs::metadata(s.0.join(rel)).map(|m| m.ino());
    assert_eq!(ino("lib/Show/ep.mkv")?, ino("lib/Show/EP.mkv")?);
    let runtime = worker(&db, &api).await;
    let done = command(&api, json!({"name":"rename_series","target":{"media_type":"tv","series_ids":[1]},"priority":"normal"})).await;
    assert_ne!(done["items"][0]["state"], "committed", "{done}");
    assert_eq!(done["items_renamed"], 0, "{done}");
    let mut names: Vec<_> = std::fs::read_dir(s.0.join("lib/Show"))?
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    assert_eq!(names, ["EP.mkv", "ep.mkv"], "both entries survive");
    assert_eq!(
        path_of(&c, "episode_files", 1).await,
        s.s("lib/Show/ep.mkv")
    );
    assert_eq!(event_total(&api).await, 0);
    runtime.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn rescan_preserves_published_rename_until_typed_recovery() -> R {
    let (_lock, s, db, c, api) = setup().await?;
    // Start first so the scan sees the interrupted group before startup can repair it.
    let driver = commands::start_driven(db.clone(), api.client.clone()).await?;
    for (n, domain, column, table) in [
        (1, "tv", "series_id", "episode_files"),
        (2, "movies", "movie_id", "movie_files"),
    ] {
        let root = s.0.join(domain);
        std::fs::create_dir(&root)?;
        let old = root.join("old.mkv");
        let new = root.join("Final.mkv");
        std::fs::write(&old, domain.as_bytes())?;
        let (folder, from, to) = (
            root.to_str().unwrap(),
            old.to_str().unwrap(),
            new.to_str().unwrap(),
        );
        if domain == "tv" {
            seed_series(&c, 1, "Show", folder, Some(1)).await;
            seed_file(&c, 1, 1, from).await;
            seed_episode(&c, 1, 1, 1, 1, "Pilot", Some(1)).await;
        } else {
            seed_movie(&c, 1, "Film", folder, Some((1, from))).await;
        }
        plant_journal(
            &c,
            n,
            domain == "movies",
            1,
            false,
            Some(1),
            (from, to),
            &journal_identity(&old),
            json!([]),
        )
        .await;
        std::fs::rename(&old, &new)?;
        let id = uuid::Uuid::new_v4().to_string();
        c.execute(&format!("INSERT INTO rescan_commands(id,media_type,{column},next_attempt_at,created_at) VALUES(?,?,1,0,0)"),params![id.clone(),domain]).await?;
        assert!(driver.step().await.unwrap());
        let row = c
            .query(
                "SELECT status,error_code FROM rescan_commands WHERE id=?",
                [id],
            )
            .await?
            .next()
            .await?
            .unwrap();
        assert_eq!(row.get::<String>(0)?, "retry_wait");
        assert_eq!(row.get::<String>(1)?, "storage_error");
        assert_eq!(path_of(&c, table, 1).await, from);
        assert_eq!(std::fs::read(&new)?, domain.as_bytes());
    }
    drop(driver);
    drop(commands::start_driven(db.clone(), api.client.clone()).await?);
    assert_eq!(event_total(&api).await, 2);
    assert_eq!(path_of(&c, "episode_files", 1).await, s.s("tv/Final.mkv"));
    assert_eq!(path_of(&c, "movie_files", 1).await, s.s("movies/Final.mkv"));
    Ok(())
}

#[tokio::test]
async fn ordinary_worker_settles_terminal_rename_after_startup_without_an_owner_command() -> R {
    let (_lock, s, db, c, api) = setup().await?;
    seed_series(&c, 1, "Show", &s.s("lib/Show"), Some(0)).await;
    // Leave a published item and a blocked predecessor for the ordinary worker, as after startup expires.
    let driver = commands::start_driven(db.clone(), api.client.clone()).await?;
    for id in 1..=2 {
        let old = format!("lib/Show/old{id}.mkv");
        let new = format!("lib/Show/new{id}.mkv");
        s.write(&old);
        seed_file(&c, id, 1, &s.s(&old)).await;
        seed_episode(&c, id, 1, 1, id, "T", Some(id)).await;
        let identity = journal_identity(&s.0.join(&old));
        std::fs::rename(s.0.join(&old), s.0.join(&new))?;
        if id == 1 {
            std::fs::write(s.0.join(&old), b"intruder")?;
        }
        plant_journal(
            &c,
            id as u32,
            false,
            1,
            false,
            Some(id),
            (&s.s(&old), &s.s(&new)),
            &identity,
            json!([]),
        )
        .await;
    }
    // The first pass waits out the post-startup retry interval. Only advance the idle clock.
    driver.step().await.unwrap();
    assert_eq!(journal_states(&c).await[0].2, None);
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(31)).await;
    tokio::time::resume();
    for _ in 0..4 {
        driver.step().await.unwrap();
    }
    assert_eq!(
        path_of(&c, "episode_files", 2).await,
        s.s("lib/Show/new2.mkv")
    );
    assert_eq!(
        path_of(&c, "episode_files", 1).await,
        s.s("lib/Show/old1.mkv")
    );
    assert_eq!(std::fs::read(s.0.join("lib/Show/old1.mkv"))?, b"intruder");
    assert_eq!(journal_states(&c).await[0].1, "planned");
    assert_eq!(journal_states(&c).await[1].1, "committed");
    assert_eq!(
        c.query(
            "SELECT count(*) FROM rename_commands WHERE status='cancelled' AND attempts=1",
            ()
        )
        .await?
        .next()
        .await?
        .unwrap()
        .get::<i64>(0)?,
        2
    );
    api.stop().await?;
    Ok(())
}

#[tokio::test]
async fn library_moves_recheck_bulk_consent_and_recover_publication() -> R {
    for tv in [true, false] {
        let (_lock, s, db, c, api) = setup().await?;
        let (scope, other, owners, files) = if tv {
            ("tv", "movies", "series", "episode_files")
        } else {
            ("movies", "tv", "movies", "movie_files")
        };
        let base = format!("/api/v1/{scope}/library-moves");
        let preview = format!("{base}/preview");
        std::fs::create_dir(s.s("new"))?;
        c.execute(
            "INSERT INTO root_folders(id,media_type,path) VALUES(1,?,?),(2,?,?)",
            params![scope, s.s("new"), scope, s.s("old")],
        )
        .await?;
        for id in [1, 2] {
            let old = format!("old/folder{id}");
            let file = format!("{old}/season/sample.mkv");
            s.write(&file);
            s.write(&format!("{old}/poster.jpg"));
            let title = format!("Owner {id}");
            if tv {
                seed_series(&c, id, &title, &s.s(&old), None).await;
                seed_file(&c, id, id, &s.s(&file)).await;
                seed_episode(&c, id, id, 1, 1, "Pilot", Some(id)).await;
            } else {
                seed_movie(&c, id, &title, &s.s(&old), Some((id, &s.s(&file)))).await;
            }
        }
        naming_tv(&c, true, "ep", None, None).await;
        naming_movies(&c, true, "film", Some("{Movie Title}")).await;
        let input = json!({"owner_ids":[1,2],"destination_root_id":1,"apply_naming":true});
        s.write("new/Owner 2/sentinel");
        let blocked = api.ok("POST", &preview, Some(input.clone()), 200).await;
        assert_eq!(blocked["items"][1]["phase"], "blocked", "{blocked}");
        api.ok(
            "POST",
            &base,
            Some(json!({"confirm":true,"preview_id":blocked["id"]})),
            404,
        )
        .await;
        std::fs::rename(s.s("new/Owner 2"), s.s("saved"))?;
        let plan = api.ok("POST", &preview, Some(input.clone()), 200).await;
        assert_eq!(plan["items"][0]["file_count"], 2, "{plan}");
        let submit = json!({"confirm":true,"preview_id":plan["id"]});
        api.ok(
            "POST",
            &base,
            Some(json!({"confirm":false,"preview_id":plan["id"]})),
            400,
        )
        .await;
        api.ok(
            "POST",
            &format!("/api/v1/{other}/library-moves"),
            Some(submit.clone()),
            404,
        )
        .await;
        api.ok("POST", &base, Some(submit.clone()), 202).await;
        let command = format!("{base}/{}", plan["id"].as_str().unwrap());
        api.ok("POST", &format!("{command}/cancel"), None, 200)
            .await;
        // Replay returns terminal receipts without reviving cancelled work.
        let replay = api.ok("POST", &base, Some(submit), 202).await;
        assert_eq!(replay["items"][0]["phase"], "cancelled");
        let plan = api.ok("POST", &preview, Some(input), 200).await;
        let command = format!("{base}/{}", plan["id"].as_str().unwrap());
        api.ok(
            "POST",
            &base,
            Some(json!({"confirm":true,"preview_id":plan["id"]})),
            202,
        )
        .await;
        assert!(
            c.execute(
                &format!("UPDATE {files} SET path='/unrelated' WHERE id=1"),
                ()
            )
            .await
            .is_err()
        );
        assert!(
            c.execute("DELETE FROM root_folders WHERE id=1", ())
                .await
                .is_err()
        );
        // Fail only the final DB transaction. The published directory must
        // remain recognizable by identity across a fresh worker acquisition.
        c.execute_batch(&format!("CREATE TRIGGER inject_move_failure BEFORE UPDATE OF path ON {owners} WHEN OLD.id=1 BEGIN SELECT RAISE(ABORT,'fixture'); END;")).await?;
        let driver = commands::start_driven(db.clone(), api.client.clone()).await?;
        driver.step().await.unwrap();
        drop(driver);
        let status = api.ok("GET", &command, None, 200).await;
        assert_eq!(status["items"][0]["phase"], "attention", "{status}");
        assert!(s.exists("new/Owner 1/season/sample.mkv"));
        assert_eq!(path_of(&c, owners, 1).await, s.s("old/folder1"));
        c.execute_batch("DROP TRIGGER inject_move_failure").await?;
        api.ok("POST", &format!("{command}/retry"), None, 200).await;
        let driver = commands::start_driven(db.clone(), api.client.clone()).await?;
        for _ in 0..5 {
            driver.step().await.unwrap();
        }
        let status = api.ok("GET", &command, None, 200).await;
        for id in [1, 2] {
            assert_eq!(status["items"][id - 1]["phase"], "complete", "{status}");
            assert_eq!(
                path_of(&c, owners, id as i64).await,
                s.s(&format!("new/Owner {id}"))
            );
            assert_eq!(
                path_of(&c, files, id as i64).await,
                s.s(&format!("new/Owner {id}/season/sample.mkv"))
            );
            assert!(s.exists(&format!("new/Owner {id}/poster.jpg")));
            assert!(!s.exists(&format!("old/folder{id}")));
        }
        assert!(s.exists("saved/sentinel"));
        assert_eq!(
            c.query("SELECT count(*) FROM rename_events WHERE kind='folder'", ())
                .await?
                .next()
                .await?
                .unwrap()
                .get::<i64>(0)?,
            2
        );
    }
    Ok(())
}

#[tokio::test]
async fn library_moves_same_root_confirmed_movie_name() -> R {
    let (_lock, s, db, c, api) = setup().await?;
    s.write("old/Film/Film.mkv");
    seed_movie(
        &c,
        1,
        "Film",
        &s.s("old/Film"),
        Some((1, &s.s("old/Film/Film.mkv"))),
    )
    .await;
    c.execute(
        "INSERT INTO root_folders(id,media_type,path) VALUES(1,'movies',?)",
        [s.s("old")],
    )
    .await?;
    let base = "/api/v1/movies/library-moves";
    let input = json!({"owner_ids":[1],"destination_root_id":1,"apply_naming":false,"folder_name":"Film (2020)"});
    let plan = api
        .ok("POST", &format!("{base}/preview"), Some(input), 200)
        .await;
    assert!(s.exists("old/Film/Film.mkv"));
    api.ok(
        "POST",
        base,
        Some(json!({"confirm":true,"preview_id":plan["id"]})),
        202,
    )
    .await;
    let driver = commands::start_driven(db, api.client.clone()).await?;
    driver.step().await.unwrap();
    assert!(s.exists("old/Film (2020)/Film.mkv"));
    assert_eq!(
        c.query("SELECT path FROM movie_files WHERE id=1", ())
            .await?
            .next()
            .await?
            .unwrap()
            .get::<String>(0)?,
        s.s("old/Film (2020)/Film.mkv")
    );
    Ok(())
}

#[tokio::test]
async fn library_moves_block_links_and_revalidate_the_exact_tree() -> R {
    let (_lock, s, db, c, api) = setup().await?;
    s.write("old/show/sample.mkv");
    std::fs::create_dir(s.s("new"))?;
    seed_series(&c, 1, "Show", &s.s("old/show"), None).await;
    c.execute(
        "INSERT INTO root_folders(id,media_type,path) VALUES(1,'tv',?),(2,'tv',?)",
        [s.s("new"), s.s("old")],
    )
    .await?;
    let input = json!({"owner_ids":[1],"destination_root_id":1,"apply_naming":false});
    let preview = "/api/v1/tv/library-moves/preview";
    let mut same = input.clone();
    same["destination_root_id"] = json!(2);
    let blocked = api.ok("POST", preview, Some(same.clone()), 200).await;
    let item = &blocked["items"][0];
    assert_eq!(item["source"], s.s("old/show"));
    assert_eq!(item["destination"], item["source"]);
    assert_eq!(item["error_code"], "already_in_folder");
    same["apply_naming"] = json!(true);
    let fallback = api.ok("POST", preview, Some(same.clone()), 200).await;
    assert_eq!(fallback["items"][0]["error_code"], "already_in_folder");
    same["apply_naming"] = json!(false);
    for invalid in ["../outside", "nested/name", ".hidden", ""] {
        same["folder_name"] = json!(invalid);
        api.ok("POST", preview, Some(same.clone()), 400).await;
    }
    same["folder_name"] = json!("Show (2020)");
    let renamed = api.ok("POST", preview, Some(same), 200).await;
    assert_eq!(renamed["items"][0]["destination"], s.s("old/Show (2020)"));
    assert_eq!(renamed["items"][0]["phase"], "preview");
    let link = s.s("old/show/link");
    std::os::unix::fs::symlink(s.s("db"), &link)?;
    let blocked = api.ok("POST", preview, Some(input.clone()), 200).await;
    assert_eq!(blocked["items"][0]["phase"], "blocked");
    std::fs::remove_file(link)?;
    let plan = api.ok("POST", preview, Some(input), 200).await;
    api.ok(
        "POST",
        "/api/v1/tv/library-moves",
        Some(json!({"confirm":true,"preview_id":plan["id"]})),
        202,
    )
    .await;
    s.write("old/show/unpreviewed.mkv");
    let driver = commands::start_driven(db, api.client.clone()).await?;
    driver.step().await.unwrap();
    let status = api
        .ok(
            "GET",
            &format!("/api/v1/tv/library-moves/{}", plan["id"].as_str().unwrap()),
            None,
            200,
        )
        .await;
    assert_eq!(
        status["items"][0]["error_code"], "preview_changed",
        "{status}"
    );
    assert!(s.exists("old/show/unpreviewed.mkv"));
    assert!(!s.exists("new/show"));
    Ok(())
}

#[tokio::test]
async fn library_moves_cross_device_copy_preserves_recovery_original() -> R {
    for interrupted in [false, true] {
        cross_device_fixture(interrupted).await?;
    }
    Ok(())
}
async fn cross_device_fixture(interrupted: bool) -> R {
    let (_lock, s, db, c, api) = setup().await?;
    let shm = Path::new("/dev/shm");
    if !shm.is_dir() || shm.metadata()?.dev() == s.0.metadata()?.dev() {
        eprintln!("No distinct /dev/shm device, cross-device fixture skipped");
        return Ok(());
    }
    let root = Scratch(shm.join(format!("hrr-move-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir(&root.0)?;
    s.write("old/Film/track.srt");
    std::fs::write(s.s("old/Film/Film.mkv"), vec![0x56; 320_000])?;
    s.write("old/Film/Extras/scene.mkv");
    use rustix::fs::{self, Mode, XattrFlags};
    let folder = std::fs::File::open(s.s("old/Film"))?;
    let extras = std::fs::File::open(s.s("old/Film/Extras"))?;
    let movie = std::fs::File::open(s.s("old/Film/Film.mkv"))?;
    fs::fchmod(&folder, Mode::from_raw_mode(0o2750))?;
    fs::fchmod(&extras, Mode::from_raw_mode(0o750))?;
    fs::fchmod(&movie, Mode::from_raw_mode(0o640))?;
    // Linux POSIX ACL v2: owner rw, named user 65534 r, group r, mask r, other none.
    let acl: Vec<u8> = [
        2u32,
        0x60001,
        u32::MAX,
        0x40002,
        65534,
        0x40004,
        u32::MAX,
        0x40010,
        u32::MAX,
        0x20,
        u32::MAX,
    ]
    .into_iter()
    .flat_map(u32::to_le_bytes)
    .collect();
    let access = "system.posix_acl_access";
    let default_acl = "system.posix_acl_default";
    fs::fsetxattr(&movie, access, &acl, XattrFlags::empty())?;
    fs::fsetxattr(&extras, default_acl, &acl, XattrFlags::empty())?;
    seed_movie(
        &c,
        1,
        "Film",
        &s.s("old/Film"),
        Some((1, &s.s("old/Film/Film.mkv"))),
    )
    .await;
    c.execute(
        "INSERT INTO root_folders(id,media_type,path) VALUES(1,'movies',?),(2,'movies',?)",
        [root.0.to_string_lossy().into_owned(), s.s("old")],
    )
    .await?;
    let base = "/api/v1/movies/library-moves";
    let plan = api
        .ok(
            "POST",
            &format!("{base}/preview"),
            Some(json!({"owner_ids":[1],"destination_root_id":1,"apply_naming":false})),
            200,
        )
        .await;
    let original = Path::new(plan["items"][0]["recovery"].as_str().unwrap());
    api.ok(
        "POST",
        base,
        Some(json!({"confirm":true,"preview_id":plan["id"]})),
        202,
    )
    .await;
    if interrupted {
        let id = plan["id"].as_str().unwrap();
        let command = format!("{base}/{id}");
        let stage_name = c
            .query(
                "SELECT json_extract(plan_json,'$.stage') FROM library_moves WHERE batch_id=?",
                [id],
            )
            .await?
            .next()
            .await?
            .unwrap()
            .get::<String>(0)?;
        let stage = root.0.join(&stage_name);
        // Recreate the persisted pre-copy frontier. An unrecorded directory
        // at the stage name is never evidence of a successful mkdir.
        c.execute(
            "UPDATE library_moves SET phase='moving' WHERE batch_id=?",
            [id],
        )
        .await?;
        std::fs::create_dir(&stage)?;
        let driver = commands::start_driven(db.clone(), api.client.clone()).await?;
        driver.step().await.unwrap();
        drop(driver);
        let receipt = api.ok("GET", &command, None, 200).await;
        assert_eq!(receipt["items"][0]["phase"], "attention", "{receipt}");
        assert!(!root.exists("Film"));
        assert!(s.exists("old/Film/Film.mkv"));
        api.ok("POST", &format!("{command}/cancel"), None, 409)
            .await;
        api.ok("POST", &format!("{command}/retry"), None, 200).await;
        // Install the exact witness a worker would have committed after
        // creating the directory. An existing prefix still belongs to nobody.
        let directory = std::fs::File::open(&stage)?;
        let m = directory.metadata()?;
        let generation = hrrdarr::rename::DirGeneration::read(&directory)?;
        let witness = json!([m.dev(), m.ino(), generation]).to_string();
        c.execute(
            "UPDATE library_moves SET stage_json=? WHERE batch_id=?",
            params![witness, id],
        )
        .await?;
        std::fs::write(stage.join("Film.mkv"), [0x56u8; 16])?;
        let driver = commands::start_driven(db.clone(), api.client.clone()).await?;
        driver.step().await.unwrap();
        drop(driver);
        let receipt = api.ok("GET", &command, None, 200).await;
        assert_eq!(receipt["items"][0]["phase"], "attention", "{receipt}");
        assert_eq!(std::fs::read(stage.join("Film.mkv"))?, [0x56u8; 16]);
        std::fs::rename(stage.join("Film.mkv"), root.0.join("inspect-prefix"))?;
        // Neither identical bytes nor a matching directory name proves this worker created it.
        for name in ["Film.mkv", "Extras"] {
            let foreign = stage.join(name);
            if name == "Extras" {
                std::fs::create_dir(&foreign)?;
            } else {
                std::fs::copy(s.s("old/Film/Film.mkv"), &foreign)?;
            }
            api.ok("POST", &format!("{command}/retry"), None, 200).await;
            let driver = commands::start_driven(db.clone(), api.client.clone()).await?;
            driver.step().await.unwrap();
            drop(driver);
            let receipt = api.ok("GET", &command, None, 200).await;
            assert_eq!(receipt["items"][0]["phase"], "attention", "{receipt}");
            assert!(!root.exists("Film") && s.exists("old/Film/Film.mkv"));
            assert_eq!(std::fs::read_dir(&stage)?.count(), 1);
            std::fs::rename(foreign, root.0.join(format!("foreign-{name}")))?;
        }
        // Replacing the recorded stage cannot transfer ownership.
        std::fs::rename(&stage, root.0.join("original-stage"))?;
        std::fs::create_dir(&stage)?;
        api.ok("POST", &format!("{command}/retry"), None, 200).await;
        let driver = commands::start_driven(db.clone(), api.client.clone()).await?;
        driver.step().await.unwrap();
        drop(driver);
        let receipt = api.ok("GET", &command, None, 200).await;
        assert_eq!(receipt["items"][0]["phase"], "attention", "{receipt}");
        assert_eq!(std::fs::read_dir(&stage)?.count(), 0);
        std::fs::rename(&stage, root.0.join("foreign-stage"))?;
        std::fs::rename(root.0.join("original-stage"), &stage)?;
        api.ok("POST", &format!("{command}/retry"), None, 200).await;
        // Crash after publishing but before the library paths commit. Replay must use the journal.
        c.execute_batch("CREATE TRIGGER interrupt_move BEFORE UPDATE OF phase ON library_moves WHEN NEW.phase='complete' BEGIN SELECT RAISE(ABORT,'stop after publication'); END;").await?;
        let driver = commands::start_driven(db.clone(), api.client.clone()).await?;
        driver.step().await.unwrap();
        drop(driver);
        assert!(root.exists("Film/Film.mkv") && original.join("Film.mkv").exists());
        assert_eq!(
            path_of(&c, "movie_files", 1).await,
            s.s("old/Film/Film.mkv")
        );
        c.execute_batch("DROP TRIGGER interrupt_move").await?;
        api.ok("POST", &format!("{command}/retry"), None, 200).await;
        // Even during a retry the original entry identities must be immutable.
        assert!(
            c.execute(
                "UPDATE library_moves SET stage_entries_json='{}' WHERE batch_id=?",
                [id]
            )
            .await
            .is_err()
        );
    }
    let driver = commands::start_driven(db, api.client.clone()).await?;
    driver.step().await.unwrap();
    let status = api
        .ok(
            "GET",
            &format!("{base}/{}", plan["id"].as_str().unwrap()),
            None,
            200,
        )
        .await;
    assert_eq!(status["items"][0]["phase"], "complete", "{status}");
    for name in ["", "Extras", "Extras/scene.mkv", "Film.mkv", "track.srt"] {
        let from = original.join(name).metadata()?;
        let to = root.0.join("Film").join(name).metadata()?;
        assert_eq!(
            (from.uid(), from.gid(), from.mode()),
            (to.uid(), to.gid(), to.mode()),
            "{name}"
        );
    }
    for (name, attr) in [("Film.mkv", access), ("Extras", default_acl)] {
        let file = std::fs::File::open(root.0.join("Film").join(name))?;
        let mut actual = [0u8; 128];
        let len = fs::fgetxattr(&file, attr, &mut actual)?;
        assert_eq!(&actual[..len], acl, "{name}");
    }
    for name in ["Film.mkv", "track.srt", "Extras/scene.mkv"] {
        assert_eq!(
            std::fs::read(original.join(name))?,
            std::fs::read(root.s(&format!("Film/{name}")))?
        );
    }
    assert_eq!(path_of(&c, "movie_files", 1).await, root.s("Film/Film.mkv"));
    assert!(!s.exists("old/Film"));
    Ok(())
}

#[tokio::test]
async fn library_moves_reject_reused_ids_and_competing_scans() -> R {
    let (_lock, s, _db, c, api) = setup().await?;
    s.write("old/show/sample.mkv");
    std::fs::create_dir(s.s("new"))?;
    seed_series(&c, 1, "Show", &s.s("old/show"), None).await;
    c.execute(
        "INSERT INTO root_folders(id,media_type,path) VALUES(1,'tv',?)",
        [s.s("new")],
    )
    .await?;
    let input = json!({"owner_ids":[1],"destination_root_id":1,"apply_naming":false});
    let base = "/api/v1/tv/library-moves";
    let preview = format!("{base}/preview");
    // A declared path without a configured source root grants no authority.
    let blocked = api.ok("POST", &preview, Some(input.clone()), 200).await;
    assert_eq!(blocked["items"][0]["phase"], "blocked");
    c.execute(
        "INSERT INTO root_folders(id,media_type,path) VALUES(2,'tv',?)",
        [s.s("old")],
    )
    .await?;
    let plan = api.ok("POST", &preview, Some(input.clone()), 200).await;
    c.execute_batch(
        "DELETE FROM library_settings WHERE series_id=1; DELETE FROM series WHERE id=1;",
    )
    .await?;
    seed_series(&c, 1, "Show", &s.s("old/show"), None).await;
    api.ok(
        "POST",
        base,
        Some(json!({"confirm":true,"preview_id":plan["id"]})),
        409,
    )
    .await;

    let fresh = api.ok("POST", &preview, Some(input.clone()), 200).await;
    let scan = "INSERT INTO rescan_commands(id,media_type,series_id,next_attempt_at,created_at)VALUES(?,'tv',1,unixepoch(),unixepoch())";
    c.execute(scan, [uuid::Uuid::new_v4().to_string()]).await?;
    let submit = json!({"confirm":true,"preview_id":fresh["id"]});
    api.ok("POST", base, Some(submit.clone()), 409).await;
    c.execute(
        "UPDATE rescan_commands SET status='cancelled',completed_at=unixepoch() WHERE series_id=1",
        (),
    )
    .await?;
    api.ok("POST", base, Some(submit), 202).await;
    assert!(
        c.execute(scan, [uuid::Uuid::new_v4().to_string()])
            .await
            .is_err()
    );
    assert!(s.exists("old/show/sample.mkv"));
    assert!(!s.exists("new/show"));
    Ok(())
}

#[tokio::test]
async fn v3_folder_changes_repoint_or_journal_in_both_domains() -> R {
    let (_lock, s, db, c, api) = setup().await?;
    let driver = commands::start_driven(db, api.client.clone()).await?;
    for (media, base, key, files) in [
        ("tv", "/sonarr/api/v3/series", "seriesIds", "episode_files"),
        ("movies", "/radarr/api/v3/movie", "movieIds", "movie_files"),
    ] {
        let old = s.s(&format!("{media}/old"));
        let new = s.s(&format!("{media}/new"));
        std::fs::create_dir_all(&new)?;
        s.write(&format!("{media}/old/Title/media.mkv"));
        c.execute(
            "INSERT INTO root_folders(media_type,path) VALUES(?1,?2),(?1,?3)",
            params![media, old.clone(), new.clone()],
        )
        .await?;
        let source = format!("{old}/Title");
        let file = format!("{source}/media.mkv");
        if media == "tv" {
            seed_series(&c, 1, "Title", &source, None).await;
            seed_file(&c, 1, 1, &file).await;
        } else {
            seed_movie(&c, 1, "Title", &source, Some((1, &file))).await;
        }
        let detail = format!("{base}/1");
        let editor = format!("{base}/editor");
        let mut body = api.ok("GET", &detail, None, 200).await;
        let target = format!("{new}/Renamed");
        body["path"] = json!(target);
        let monitored = !body["monitored"].as_bool().unwrap();
        body["monitored"] = json!(monitored);
        api.ok(
            "PUT",
            &detail,
            Some(json!({"path":target,"qualityProfileId":999999})),
            400,
        )
        .await;
        assert_eq!(api.ok("GET", &detail, None, 200).await["path"], source);
        let result = api
            .ok("PUT", &format!("{detail}?moveFiles=false"), Some(body), 202)
            .await;
        assert_eq!(result["path"], target);
        assert_eq!(result["monitored"], monitored);
        assert!(Path::new(&file).exists() && !Path::new(&target).exists());
        let query = format!("SELECT path FROM {files} WHERE id=1");
        assert_eq!(
            c.query(&query, ())
                .await?
                .next()
                .await?
                .unwrap()
                .get::<String>(0)?,
            format!("{target}/media.mkv")
        );
        let bulk = json!({(key):[1],"rootFolderPath":old,"moveFiles":false});
        let mut too_many = bulk.clone();
        too_many[key] = json!((1..=201).collect::<Vec<_>>());
        api.ok("PUT", &editor, Some(too_many), 400).await;
        api.ok(
            "PUT",
            &editor,
            Some(bulk),
            if media == "tv" { 202 } else { 200 },
        )
        .await;
        assert_eq!(
            api.ok("GET", &detail, None, 200).await["path"],
            format!("{old}/Renamed")
        );
        // Simulate the operator finishing the disk change after the path-only edits.
        std::fs::rename(&source, format!("{old}/Renamed"))?;
        api.ok(
            "PUT",
            &format!("{detail}?moveFiles=true"),
            Some(json!({"path":target})),
            202,
        )
        .await;
        assert!(!Path::new(&target).exists());
        // FollowUp yields one iteration to ordinary commands after every move.
        for _ in 0..2 {
            driver.step().await.unwrap();
        }
        assert!(Path::new(&format!("{target}/media.mkv")).exists());
        api.ok(
            "PUT",
            &editor,
            Some(json!({(key):[1],"rootFolderPath":old,"moveFiles":true,"monitored":!monitored})),
            202,
        )
        .await;
        assert_eq!(
            api.ok("GET", &detail, None, 200).await["monitored"],
            !monitored
        );
        // FollowUp yields one iteration to ordinary commands after every move.
        for _ in 0..2 {
            driver.step().await.unwrap();
        }
        assert!(Path::new(&format!("{old}/Renamed/media.mkv")).exists());
        assert_eq!(
            c.query(
                "SELECT count(*) FROM library_moves WHERE media_type=? AND phase='complete'",
                [media]
            )
            .await?
            .next()
            .await?
            .unwrap()
            .get::<i64>(0)?,
            2
        );

        // Exercise the full receipt beyond the former 21-row SQL sentinel.
        let ids = (2..=23).collect::<Vec<i64>>();
        for &id in &ids {
            let title = format!("Title {id}");
            let source = format!("{old}/{title}");
            s.write(&format!("{media}/old/{title}/media.mkv"));
            if media == "tv" {
                seed_series(&c, id, &title, &source, None).await;
            } else {
                seed_movie(&c, id, &title, &source, None).await;
            }
        }
        let input = json!({(key):ids,"rootFolderPath":new,"moveFiles":true});
        api.ok("PUT", &editor, Some(input), 202).await;
        let moves = format!("/api/v1/{media}/library-moves");
        let batches = api.ok("GET", &moves, None, 200).await;
        let path = format!("{moves}/{}", batches[0].as_str().unwrap());
        let receipt = api.ok("GET", &path, None, 200).await;
        let items = receipt["items"].as_array().unwrap();
        assert_eq!(items.len(), ids.len());
        for (item, id) in items.iter().zip(ids) {
            assert_eq!(item["owner_id"], id);
            assert_eq!(item["destination"], format!("{new}/Title {id}"));
            assert_eq!(item["phase"], "queued");
        }
        api.ok("POST", &format!("{path}/cancel"), None, 200).await;
    }
    Ok(())
}

/// cmd.011: Movie selected-file rename (`name: "rename_files"`, `media_type: "movies"`, explicit
/// `file_ids`) moves only the selected movie file and its sidecar, leaves unselected movies and
/// colliding TV episode_file IDs untouched, records rename events, rejects mismatched file_ids,
/// and is idempotent on re-run.
#[tokio::test]
async fn movie_selected_file_rename_command_moves_only_selected_movie_and_sidecar() -> R {
    let (_lock, s, db, c, api) = setup().await?;
    s.write("lib/Movie One/raw-one.mkv");
    s.write("lib/Movie One/raw-one.en.srt");
    s.write("lib/Movie Two/raw-two.mkv");
    s.write("lib/Show/raw-tv.mkv");
    seed_movie(
        &c,
        1,
        "Movie One",
        &s.s("lib/Movie One"),
        Some((10, &s.s("lib/Movie One/raw-one.mkv"))),
    )
    .await;
    seed_movie(
        &c,
        2,
        "Movie Two",
        &s.s("lib/Movie Two"),
        Some((20, &s.s("lib/Movie Two/raw-two.mkv"))),
    )
    .await;
    // Colliding TV episode_file id=10 must stay completely untouched by the movie rename.
    seed_series(&c, 1, "Show", &s.s("lib/Show"), None).await;
    seed_file(&c, 10, 1, &s.s("lib/Show/raw-tv.mkv")).await;
    seed_episode(&c, 1, 1, 1, 1, "Pilot", Some(10)).await;
    naming_movies(&c, true, "{Movie Title} ({Release Year})", None).await;
    let rev = revision(&c, "movies").await;

    // Mismatched file_id belonging to movie 2 while targeting movie 1 is rejected.
    let (st, err) = api
        .call(
            "POST",
            "/api/v1/rename/commands",
            Some(json!({
                "name": "rename_files",
                "target": {"media_type": "movies", "movie_ids": [1], "file_ids": [20]},
                "expected_naming_revision": rev,
                "priority": "normal"
            })),
        )
        .await;
    assert_eq!(st, 404, "mismatched file_id must be rejected: {err}");
    assert_eq!(err["error"]["code"], "rename_target_not_found");

    let runtime = worker(&db, &api).await;
    let done = command(
        &api,
        json!({
            "name": "rename_files",
            "target": {"media_type": "movies", "movie_ids": [1], "file_ids": [10]},
            "expected_naming_revision": rev,
            "priority": "normal"
        }),
    )
    .await;
    assert_eq!(done["status"], "succeeded", "{done}");
    assert_eq!(done["items_renamed"], 1);
    assert_eq!(done["items"][0]["state"], "committed");
    assert_eq!(done["items"][0]["sidecar_count"], 1);
    assert!(s.exists("lib/Movie One/Movie One (2020).mkv"));
    assert!(s.exists("lib/Movie One/Movie One (2020).en.srt"));
    assert!(!s.exists("lib/Movie One/raw-one.mkv"));
    assert_eq!(
        path_of(&c, "movie_files", 10).await,
        s.s("lib/Movie One/Movie One (2020).mkv")
    );
    // Unselected movie 2 and colliding TV episode_file 10 are untouched.
    assert!(s.exists("lib/Movie Two/raw-two.mkv"));
    assert_eq!(
        path_of(&c, "movie_files", 20).await,
        s.s("lib/Movie Two/raw-two.mkv")
    );
    assert!(s.exists("lib/Show/raw-tv.mkv"));
    assert_eq!(
        path_of(&c, "episode_files", 10).await,
        s.s("lib/Show/raw-tv.mkv")
    );
    let recorded: i64 = c
        .query(
            "SELECT count(*) FROM rename_events WHERE media_type='movies' AND movie_id=1 AND file_id=10",
            (),
        )
        .await?
        .next()
        .await?
        .unwrap()
        .get(0)?;
    assert_eq!(recorded, 1);

    // Second run on the same already-renamed selected file is idempotent.
    let rerun = command(
        &api,
        json!({
            "name": "rename_files",
            "target": {"media_type": "movies", "movie_ids": [1], "file_ids": [10]},
            "expected_naming_revision": rev,
            "priority": "normal"
        }),
    )
    .await;
    assert_eq!(rerun["status"], "succeeded", "{rerun}");
    assert_eq!(rerun["items_renamed"], 0);

    runtime.shutdown().await;
    api.stop().await?;
    Ok(())
}

/// Real-disk (verified non-tmpfs) sibling of `repeated_unlink_recreate_does_not_transfer_rename_authority`.
/// Exercises same-path/same-size/same-mtime replacement (both unlink+recreate and in-place
/// same-inode overwrite) plus recreated-directory generation protection on a non-tmpfs mount.
#[tokio::test]
async fn real_disk_unlink_recreate_and_same_inode_overwrite_do_not_transfer_rename_authority() -> R
{
    let _lock = SERIAL.lock().await;
    let disk = real_disk::RealDiskScratch::new("hrrdarr-rename-real");
    assert_ne!(
        disk.fs_type(),
        real_disk::TMPFS_MAGIC,
        "real-disk test must not run on tmpfs"
    );
    std::fs::create_dir(disk.path().join("db"))?;
    let db = Arc::new(Database::open_local(disk.path().join("db/h")).await?);
    let c = db.connect().await?;
    let api = Api::start(db.clone()).await;

    let show = disk.path().join("show");
    std::fs::create_dir(&show)?;
    let show_gen = hrrdarr::rename::DirGeneration::read(&std::fs::File::open(&show)?)?;
    seed_series(&c, 1, "Show", show.to_str().unwrap(), Some(0)).await;

    let mut reused = 0usize;
    for n in 1..=24_i64 {
        let old = show.join(format!("old{n}.mkv"));
        let new = show.join(format!("new{n}.mkv"));
        std::fs::write(&old, b"media")?;
        seed_file(&c, n, 1, old.to_str().unwrap()).await;
        plant_journal(
            &c,
            n as u32,
            false,
            1,
            false,
            Some(n),
            (old.to_str().unwrap(), new.to_str().unwrap()),
            &journal_identity(&old),
            json!([]),
        )
        .await;
        reused += usize::from(rewrite_preserving_mtime(&old, true)?);
    }
    eprintln!(
        "real-disk rename fs_type=0x{:x} dir_gen={show_gen:?} inode_reuse={reused}/24",
        disk.fs_type()
    );

    // Same-inode, same-size, same-mtime overwrite: SHA-256 content proof must still block rename.
    let same_ino_old = show.join("same_ino.mkv");
    let same_ino_new = show.join("same_ino_new.mkv");
    std::fs::write(&same_ino_old, b"media")?;
    seed_file(&c, 25, 1, same_ino_old.to_str().unwrap()).await;
    plant_journal(
        &c,
        25,
        false,
        1,
        false,
        Some(25),
        (
            same_ino_old.to_str().unwrap(),
            same_ino_new.to_str().unwrap(),
        ),
        &journal_identity(&same_ino_old),
        json!([]),
    )
    .await;
    assert!(
        rewrite_preserving_mtime(&same_ino_old, false)?,
        "in-place overwrite must preserve inode on real disk"
    );

    // Recreated parent directory with identical file bytes: DirGeneration must reject transfer.
    let recreated = disk.path().join("recreated");
    std::fs::create_dir(&recreated)?;
    let before_dir_gen = hrrdarr::rename::DirGeneration::read(&std::fs::File::open(&recreated)?)?;
    let dir_old = recreated.join("ep.mkv");
    let dir_new = recreated.join("ep_new.mkv");
    std::fs::write(&dir_old, b"media")?;
    seed_series(&c, 2, "Recreated", recreated.to_str().unwrap(), Some(0)).await;
    seed_file(&c, 26, 2, dir_old.to_str().unwrap()).await;
    plant_journal(
        &c,
        26,
        false,
        2,
        false,
        Some(26),
        (dir_old.to_str().unwrap(), dir_new.to_str().unwrap()),
        &journal_identity(&dir_old),
        json!([]),
    )
    .await;
    std::fs::remove_file(&dir_old)?;
    std::fs::remove_dir(&recreated)?;
    std::fs::create_dir(&recreated)?;
    let after_dir_gen = hrrdarr::rename::DirGeneration::read(&std::fs::File::open(&recreated)?)?;
    assert_ne!(
        before_dir_gen, after_dir_gen,
        "real-disk recreated directory must have a distinct DirGeneration"
    );
    std::fs::write(&dir_old, b"media")?;

    worker(&db, &api).await.shutdown().await;

    for n in 1..=24_i64 {
        let old = show.join(format!("old{n}.mkv"));
        let new = show.join(format!("new{n}.mkv"));
        assert_eq!(path_of(&c, "episode_files", n).await, old.to_str().unwrap());
        assert_eq!(std::fs::read(&old)?, b"other");
        assert!(!new.exists());
    }
    assert_eq!(
        path_of(&c, "episode_files", 25).await,
        same_ino_old.to_str().unwrap()
    );
    assert_eq!(std::fs::read(&same_ino_old)?, b"other");
    assert!(!same_ino_new.exists());

    assert_eq!(
        path_of(&c, "episode_files", 26).await,
        dir_old.to_str().unwrap()
    );
    assert_eq!(std::fs::read(&dir_old)?, b"media");
    assert!(!dir_new.exists());
    assert_eq!(event_total(&api).await, 0);

    api.stop().await?;
    Ok(())
}

#[tokio::test]
async fn companion_destination_conflict_rolls_back_media_and_subtitle() -> R {
    let (_lock, s, db, c, api) = setup().await?;
    seed_series(&c, 1, "Show", &s.s("lib/Show"), Some(0)).await;
    s.write("lib/Show/Old.mkv");
    s.write("lib/Show/Old.en.srt");
    seed_file(&c, 1, 1, &s.s("lib/Show/Old.mkv")).await;
    seed_episode(&c, 1, 1, 1, 1, "One", Some(1)).await;
    naming_tv(&c, true, "S{season:00}E{episode:00}", None, None).await;
    c.execute_batch("INSERT INTO subtitle_files(media_type,series_id,episode_file_id,relative_path,extension) VALUES ('tv',1,1,'Old.en.srt','.srt'),('tv',1,NULL,'S01E01.en.srt','.srt');").await?;
    let runtime = worker(&db, &api).await;
    let done = command(&api,json!({"name":"rename_files","target":{"media_type":"tv","series_ids":[1],"file_ids":[1]},"priority":"normal"})).await;
    runtime.shutdown().await;
    assert_eq!(done["status"], "failed", "{done}");
    let row = c
        .query("SELECT state,error_code FROM rename_items", ())
        .await?
        .next()
        .await?
        .unwrap();
    assert_eq!(row.get::<String>(0)?, "rolled_back");
    assert_eq!(row.get::<String>(1)?, "destination_in_use");
    assert_eq!(
        path_of(&c, "episode_files", 1).await,
        s.s("lib/Show/Old.mkv")
    );
    for ext in ["mkv", "en.srt"] {
        assert!(s.exists(&format!("lib/Show/Old.{ext}")));
        assert!(!s.exists(&format!("lib/Show/S01E01.{ext}")));
    }
    Ok(())
}

#[tokio::test]
async fn media_management_auto_rename_and_prune_after_move() -> R {
    let (_lock, s, db, c, api) = setup().await?;
    seed_movie(
        &c,
        1,
        "Film",
        &s.s("lib/old"),
        Some((1, &s.s("lib/old/nested/raw.mkv"))),
    )
    .await;
    s.write("lib/old/nested/raw.mkv");
    s.write("lib/old/nested/raw.srt");
    naming_movies(
        &c,
        true,
        "{Movie Title}",
        Some("{Movie Title} ({Release Year})"),
    )
    .await;
    let mut m = hrrdarr::import_policy::read(&c, hrrdarr::api::MediaDomain::Movies)
        .await
        .unwrap()
        .media_management;
    m.delete_empty_folders = true;
    m.scope = hrrdarr::import_policy::MediaManagementScope::Movies {
        auto_rename_folders: true,
    };
    c.execute(
        "UPDATE import_policies SET media_management_json=? WHERE media_type='movies'",
        [serde_json::to_string(&m)?],
    )
    .await?;
    let runtime = worker(&db, &api).await;
    let body = json!({"name":"rename_movie","target":{"media_type":"movies","movie_ids":[1]},"priority":"normal"});
    let done = command(&api, body.clone()).await;
    assert_eq!(done["items_renamed"], 2, "{done}");
    assert!(s.exists("lib/Film (2020)/Film.mkv") && s.exists("lib/Film (2020)/Film.srt"));
    assert!(!s.exists("lib/Film (2020)/nested") && !s.exists("lib/old"));
    assert_eq!(
        path_of(&c, "movie_files", 1).await,
        s.s("lib/Film (2020)/Film.mkv")
    );
    // Changing only the folder format still produces a folder move. A collision cannot overwrite.
    naming_movies(&c, true, "{Movie Title}", Some("{Movie Title}")).await;
    s.write("lib/Film/keep.txt");
    let blocked = command(&api, body.clone()).await;
    assert_eq!(blocked["items_failed"], 1, "{blocked}");
    assert!(s.exists("lib/Film/keep.txt") && s.exists("lib/Film (2020)/Film.mkv"));
    std::fs::rename(s.s("lib/Film"), s.s("lib/unrelated"))?;
    assert_eq!(command(&api, body).await["items_renamed"], 1);
    assert_eq!(path_of(&c, "movies", 1).await, s.s("lib/Film"));
    assert_eq!(
        path_of(&c, "movie_files", 1).await,
        s.s("lib/Film/Film.mkv")
    );
    runtime.shutdown().await;
    api.stop().await
}
