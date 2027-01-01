//! Upgrade retirement into the recycle bin through real HTTP, the real command worker and the
//! downloaded-folder scan producer, both domains in one database. Series 1 and movie 1 share a
//! numeric ID and each domain's original is file ID 1. Temporary directories, databases and
//! 127.0.0.1:0 listeners only; no live service is contacted.
#[path = "../common/real_disk.rs"]
mod real_disk;
use hrrdarr::{commands, db::Database, metadata::MetadataClient, providers};
use serde_json::{Value, json};
use std::{
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, SystemTime},
};
use uuid::Uuid;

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
// Same catalog/profile seed as the downloaded-scan command tests: 1080p WEB-DL (quality 7) is
// the only allowed quality, so a 720p HDTV (quality 3) original is replaceable.
const SEED: &str = "INSERT INTO series(id,title,path)VALUES(1,'Harbor','/fictional/tv');INSERT INTO seasons(series_id,number)VALUES(1,0),(1,1);INSERT INTO episodes(id,series_id,season,number,title,runtime,absolute_episode_number,air_date)VALUES(1,1,1,1,'Pilot',45,47,'2026-09-24'),(2,1,1,2,'Next',45,48,'2026-09-25');INSERT INTO movie_metadata(id,title,year,runtime,original_language)VALUES(1,'Harbor',2020,100,1);INSERT INTO movies(id,metadata_id,path)VALUES(1,1,'/fictional/movie');INSERT INTO quality_profiles VALUES(1,'tv','HD'),(2,'movies','HD');INSERT INTO quality_profile_items(profile_id,media_type,quality_id,position,allowed)VALUES(1,'tv',3,0,0),(1,'tv',7,1,1),(2,'movies',3,0,0),(2,'movies',7,1,1);INSERT INTO quality_profile_policies(profile_id,media_type,upgrade_allowed,cutoff_quality_id,min_format_score,cutoff_format_score,min_upgrade_format_score,language_id)VALUES(1,'tv',0,7,100,100,100,NULL),(2,'movies',0,7,100,100,100,2);INSERT INTO library_settings(media_type,series_id,quality_profile_id,series_type,use_scene_numbering)VALUES('tv',1,1,'standard',0);INSERT INTO library_settings(media_type,movie_id,quality_profile_id,minimum_availability)VALUES('movies',1,2,'released');";
const REVISION: &str = "{\"version\":1,\"real\":0,\"is_repack\":false}";

fn wav() -> Vec<u8> {
    let mut wav = Vec::new();
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&16036u32.to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&8000u32.to_le_bytes());
    wav.extend_from_slice(&16000u32.to_le_bytes());
    wav.extend_from_slice(&2u16.to_le_bytes());
    wav.extend_from_slice(&16u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&16000u32.to_le_bytes());
    wav.resize(16044, 0);
    wav
}
/// Distinct payloads so byte-for-byte assertions cannot be satisfied by another file.
fn payload(tag: u8) -> Vec<u8> {
    let mut bytes = wav();
    bytes.extend(std::iter::repeat_n(tag, 4096));
    bytes
}
fn write(path: &Path, bytes: &[u8]) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, bytes).unwrap();
}

struct Harness {
    db: Arc<Database>,
    base: String,
    scratch: Scratch,
    _server: Server,
    worker: Option<commands::Runtime>,
}
impl Harness {
    async fn new() -> Self {
        let path = std::env::temp_dir().join(format!("hrrdarr-upgrade-recycle-{}", Uuid::new_v4()));
        std::fs::create_dir(&path).unwrap();
        Self::new_in(path).await
    }
    async fn new_in(path: PathBuf) -> Self {
        let db = Arc::new(Database::open_local(path.join("db")).await.unwrap());
        db.connect()
            .await
            .unwrap()
            .execute_batch(SEED)
            .await
            .unwrap();
        Self::serve(db, Scratch(path)).await
    }
    async fn reopen(mut self) -> Self {
        self.stop_worker().await;
        self._server.0.abort();
        let _ = (&mut self._server.0).await;
        drop(self.db);
        let db = Arc::new(
            Database::open_local(self.scratch.0.join("db"))
                .await
                .unwrap(),
        );
        Self::serve(db, self.scratch).await
    }
    async fn serve(db: Arc<Database>, scratch: Scratch) -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let app = commands::router(db.clone())
            .merge(hrrdarr::import::router(db.clone()))
            .merge(hrrdarr::recycle_bin::router(db.clone()))
            .merge(hrrdarr::history::router(db.clone()));
        let server = Server(tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap()
        }));
        Self {
            db,
            base,
            scratch,
            _server: server,
            worker: None,
        }
    }
    async fn start_worker(&mut self) {
        let (_, client) = providers::router_with_refresh(self.db.clone(), None);
        let metadata = Arc::new(
            MetadataClient::with_origins("http://127.0.0.1:1/", "http://127.0.0.1:1/").unwrap(),
        );
        self.worker = Some(
            commands::start_with_metadata(self.db.clone(), client, metadata)
                .await
                .unwrap(),
        );
    }
    async fn stop_worker(&mut self) {
        if let Some(worker) = self.worker.take() {
            worker.shutdown().await;
        }
    }
    fn dir(&self, name: &str) -> PathBuf {
        let path = self.scratch.0.join(name);
        std::fs::create_dir_all(&path).unwrap();
        path
    }
    async fn count(&self, sql: &str, args: Vec<libsql::Value>) -> i64 {
        let c = self.db.connect().await.unwrap();
        let mut rows = c.query(sql, args).await.unwrap();
        match rows.next().await.unwrap().map(|r| r.get_value(0).unwrap()) {
            Some(libsql::Value::Integer(n)) => n,
            other => panic!("{sql} -> {other:?}"),
        }
    }
    async fn sql(&self, sql: &str) {
        self.db
            .connect()
            .await
            .unwrap()
            .execute_batch(sql)
            .await
            .unwrap();
    }
    /// Recorded file-delete events for one domain, oldest first.
    async fn file_delete_events(&self, scope: &str) -> Vec<Value> {
        let c = self.db.connect().await.unwrap();
        let mut rows = c
            .query(
                "SELECT subject_id,payload_json FROM notification_events WHERE kind='file_delete' AND scope=? ORDER BY sequence",
                [scope],
            )
            .await
            .unwrap();
        let mut out = Vec::new();
        while let Some(r) = rows.next().await.unwrap() {
            let payload: String = r.get(1).unwrap();
            out.push(json!({
                "subject_id": r.get::<Option<i64>>(0).unwrap(),
                "payload": serde_json::from_str::<Value>(&payload).unwrap(),
            }));
        }
        out
    }
    async fn call(&self, method: &str, path: &str, body: Value) -> (u16, Value) {
        let mut request = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(10))
            .build()
            .unwrap()
            .request(method.parse().unwrap(), format!("{}{path}", self.base));
        if !body.is_null() {
            request = request
                .header("content-type", "application/json")
                .body(body.to_string());
        }
        let response = request.send().await.unwrap();
        let status = response.status().as_u16();
        let text = response.text().await.unwrap();
        (
            status,
            serde_json::from_str(&text).unwrap_or_else(|_| panic!("{status} {text}")),
        )
    }
    async fn wait(&self, path: &str, done: impl Fn(&Value) -> bool) -> Value {
        tokio::time::timeout(Duration::from_secs(30), async {
            loop {
                let (code, v) = self.call("GET", path, Value::Null).await;
                assert_eq!(code, 200, "{v}");
                if done(&v) {
                    return v;
                }
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("{path} did not reach the expected state"))
    }
}
fn text(v: &str) -> libsql::Value {
    libsql::Value::Text(v.into())
}

#[tokio::test]
async fn scan_upgrades_recycle_each_original_once_in_both_domains_and_expire_by_cleanup() {
    let mut h = Harness::new().await;
    // An enabled file-delete scope for both domains: the retirement of a replaced original is
    // recorded as a file delete, because the original leaves the library without a row delete.
    h.sql(
        "INSERT INTO notifications(id,name,implementation,enabled,revision,settings_json,secret_names,created_at,updated_at)\
         VALUES('11111111-1111-4111-8111-111111111111','Upgrade','webhook',1,1,'{}','[]',100,100);\
         INSERT INTO notification_scopes(notification_id,media_type,on_file_delete,on_file_delete_for_upgrade)\
         VALUES('11111111-1111-4111-8111-111111111111','tv',1,1),\
                ('11111111-1111-4111-8111-111111111111','movies',1,1);",
    )
    .await;
    let tv_root = h.dir("lib/tv");
    let movie_root = h.dir("lib/movie");
    let c = h.db.connect().await.unwrap();
    c.execute(
        "UPDATE series SET path=? WHERE id=1",
        [tv_root.to_str().unwrap()],
    )
    .await
    .unwrap();
    c.execute(
        "UPDATE movies SET path=? WHERE id=1",
        [movie_root.to_str().unwrap()],
    )
    .await
    .unwrap();
    // One lower-quality TV original serves both episodes; the movie original shares file ID 1.
    let old_tv = tv_root.join("Season 1/Harbor.S01E01-E02.720p.HDTV.mkv");
    let old_movie = movie_root.join("Harbor.2020.720p.HDTV.mkv");
    write(&old_tv, &payload(10));
    write(&old_movie, &payload(20));
    c.execute(
        "INSERT INTO episode_files(id,series_id,path)VALUES(1,1,?)",
        [old_tv.to_str().unwrap()],
    )
    .await
    .unwrap();
    c.execute("INSERT INTO file_metadata(media_type,episode_file_id,quality_id,revision_json)VALUES('tv',1,3,?)", [REVISION]).await.unwrap();
    c.execute_batch("UPDATE episodes SET episode_file_id=1 WHERE id IN (1,2);")
        .await
        .unwrap();
    c.execute(
        "INSERT INTO movie_files(id,movie_id,path)VALUES(1,1,?)",
        [old_movie.to_str().unwrap()],
    )
    .await
    .unwrap();
    c.execute("INSERT INTO file_metadata(media_type,movie_file_id,quality_id,revision_json)VALUES('movies',1,3,?)", [REVISION]).await.unwrap();
    let inodes = [
        std::fs::metadata(&old_tv).unwrap().ino(),
        std::fs::metadata(&old_movie).unwrap().ino(),
    ];
    // One shared bin outside every library folder, configured per domain through the API.
    let bin = h.dir("bin");
    for domain in ["tv", "movies"] {
        let (code, current) = h
            .call("GET", &format!("/api/v1/{domain}/recycle-bin"), Value::Null)
            .await;
        assert_eq!(code, 200, "{current}");
        let (code, saved) = h
            .call(
                "PUT",
                &format!("/api/v1/{domain}/recycle-bin"),
                json!({"revision":current["revision"],"path":bin,"cleanup_days":7}),
            )
            .await;
        assert_eq!(code, 200, "{saved}");
    }
    // Release-named folders, as a download client would produce them.
    let tv_source = h
        .dir("tv-source/Harbor.S01E01-E02.1080p.WEB-DL")
        .join("Harbor.S01E01-E02.1080p.WEB-DL.flv");
    let movie_source = h
        .dir("movie-source/Harbor.2020.1080p.WEB-DL")
        .join("Harbor.2020.1080p.WEB-DL.flv");
    write(&tv_source, &payload(30));
    write(&movie_source, &payload(31));
    let (tv_id, movie_id) = (Uuid::new_v4(), Uuid::new_v4());
    for (domain, id, source) in [
        ("tv", tv_id, tv_source.parent().unwrap()),
        ("movies", movie_id, movie_source.parent().unwrap()),
    ] {
        let (code, body) = h
            .call(
                "POST",
                &format!("/api/v1/{domain}/downloaded-scan-commands"),
                json!({"id":id,"path":source,"mode":"copy","priority":"normal"}),
            )
            .await;
        assert_eq!(code, 202, "{body}");
    }
    h.start_worker().await;
    for (domain, id) in [("tv", tv_id), ("movies", movie_id)] {
        let done = h
            .wait(
                &format!("/api/v1/{domain}/downloaded-scan-commands/{id}"),
                |v| v["phase"] == "settled",
            )
            .await;
        assert_eq!(
            (done["status"].as_str(), done["outcome"].as_str()),
            (Some("succeeded"), Some("success")),
            "{done}"
        );
        assert_eq!(done["counts"]["imported"], 1, "{done}");
    }
    // The replaced originals leave the library by retirement, not by a row delete: the enabled
    // scope records one file delete per domain with the Upgrade reason and the original path.
    let tv_events = h.file_delete_events("tv").await;
    assert_eq!(tv_events.len(), 1, "{tv_events:?}");
    assert_eq!(tv_events[0]["subject_id"], 1, "{tv_events:?}");
    assert_eq!(
        tv_events[0]["payload"]["reason"], "Upgrade",
        "{tv_events:?}"
    );
    assert_eq!(
        tv_events[0]["payload"]["path"],
        old_tv.to_str().unwrap(),
        "{tv_events:?}"
    );
    let movie_events = h.file_delete_events("movies").await;
    assert_eq!(movie_events.len(), 1, "{movie_events:?}");
    assert_eq!(movie_events[0]["subject_id"], 1, "{movie_events:?}");
    assert_eq!(
        movie_events[0]["payload"]["reason"], "Upgrade",
        "{movie_events:?}"
    );
    assert_eq!(
        movie_events[0]["payload"]["path"],
        old_movie.to_str().unwrap(),
        "{movie_events:?}"
    );
    // New files are in the library; each original is in the bin under its owner folder layout,
    // as the same inode, and no library copy or recovery artifact remains.
    assert_eq!(
        std::fs::read(tv_root.join("Harbor.S01E01-E02.1080p.WEB-DL.flv")).unwrap(),
        payload(30)
    );
    assert_eq!(
        std::fs::read(movie_root.join("Harbor.2020.1080p.WEB-DL.flv")).unwrap(),
        payload(31)
    );
    let recycled_tv = bin.join("tv/Season 1/Harbor.S01E01-E02.720p.HDTV.mkv");
    let recycled_movie = bin.join("movie/Harbor.2020.720p.HDTV.mkv");
    for (path, bytes, inode) in [
        (&recycled_tv, payload(10), inodes[0]),
        (&recycled_movie, payload(20), inodes[1]),
    ] {
        assert_eq!(std::fs::read(path).unwrap(), bytes, "{path:?}");
        assert_eq!(std::fs::metadata(path).unwrap().ino(), inode);
    }
    assert!(!old_tv.exists() && !old_movie.exists());
    for dir in [tv_root.join("Season 1"), movie_root.clone()] {
        for entry in std::fs::read_dir(&dir).unwrap() {
            let entry = entry.unwrap().path();
            if entry
                .file_name()
                .unwrap()
                .to_str()
                .unwrap()
                .starts_with(".hrrdarr-replaced-")
            {
                assert!(
                    !entry.join("original").exists(),
                    "artifact must be empty after recycling: {entry:?}"
                );
            }
        }
    }
    // The shared TV original is one journal row and one transfer, with one history event per
    // episode it served; the movie row is typed separately despite the equal numeric IDs.
    assert_eq!(
        h.count("SELECT count(*) FROM upgrade_recycles WHERE media_type='tv' AND old_file_id=1 AND phase='complete' AND transfer='rename'", vec![]).await,
        1
    );
    assert_eq!(
        h.count("SELECT count(*) FROM upgrade_recycles WHERE media_type='movies' AND old_file_id=1 AND phase='complete' AND transfer='rename'", vec![]).await,
        1
    );
    assert_eq!(
        h.count("SELECT count(DISTINCT recycle_id) FROM upgrade_recycle_history WHERE media_type='episode' AND episode_id IN (1,2) AND file_id=1 AND recycle_path=?", vec![text(recycled_tv.to_str().unwrap())]).await,
        1
    );
    assert_eq!(
        h.count(
            "SELECT count(*) FROM upgrade_recycle_history WHERE media_type='episode'",
            vec![]
        )
        .await,
        2
    );
    assert_eq!(
        h.count("SELECT count(*) FROM upgrade_recycle_history WHERE media_type='movie' AND movie_id=1 AND episode_id IS NULL AND recycle_path=?", vec![text(recycled_movie.to_str().unwrap())]).await,
        1
    );
    let (code, tv_history) = h
        .call("GET", "/api/v1/history?media_type=tv", Value::Null)
        .await;
    assert_eq!(code, 200, "{tv_history}");
    let recycles: Vec<&Value> = tv_history["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["origin"] == "native_deletion")
        .collect();
    assert_eq!(recycles.len(), 2, "{tv_history}");
    assert!(recycles.iter().all(|e| e["reason"] == "upgrade"
        && e["deletion_id"] == recycles[0]["deletion_id"]
        && e["file"] == json!({"media_type":"tv","id":1})));
    let (_, movie_history) = h
        .call("GET", "/api/v1/history?media_type=movies", Value::Null)
        .await;
    let movie_events: Vec<&Value> = movie_history["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["origin"] == "native_deletion")
        .collect();
    assert_eq!(movie_events.len(), 1, "{movie_history}");
    assert_eq!(
        movie_events[0]["target"],
        json!({"media_type":"movie","id":1})
    );
    assert_eq!(movie_events[0]["reason"], "upgrade");

    // Recycled originals are subject to the existing CleanUpRecycleBin retention.
    let expired = SystemTime::now() - Duration::from_secs(8 * 86_400);
    std::fs::File::options()
        .write(true)
        .open(&recycled_tv)
        .unwrap()
        .set_modified(expired)
        .unwrap();
    let (code, command) = h
        .call(
            "POST",
            "/api/v1/recycle-bin/cleanup-commands",
            json!({"target":{"media_type":"tv"},"priority":"normal"}),
        )
        .await;
    assert_eq!(code, 202, "{command}");
    let cleaned = h
        .wait(
            &format!(
                "/api/v1/recycle-bin/cleanup-commands/{}",
                command["id"].as_str().unwrap()
            ),
            |v| v["status"] == "succeeded",
        )
        .await;
    assert_eq!(cleaned["outcome"], "cleaned", "{cleaned}");
    assert!(cleaned["files_removed"].as_i64().unwrap() >= 1, "{cleaned}");
    assert!(!recycled_tv.exists(), "expired recycled original removed");
    assert_eq!(
        std::fs::read(&recycled_movie).unwrap(),
        payload(20),
        "unexpired recycled original kept"
    );
    // History is immutable evidence; cleanup does not rewrite it.
    assert_eq!(
        h.count("SELECT count(*) FROM upgrade_recycle_history", vec![])
            .await,
        3
    );
    h.stop_worker().await;
}

/// One bin shared by both domains has no per-entry domain marker, so the longest retention wins
/// and a domain that disables cleanup disables it for the whole path.
#[tokio::test]
async fn shared_recycle_bin_keeps_the_longest_retention_and_zero_disables_cleanup() {
    let mut h = Harness::new().await;
    let bin = h.dir("bin");
    for (domain, days) in [("tv", 7), ("movies", 30)] {
        let (code, current) = h
            .call("GET", &format!("/api/v1/{domain}/recycle-bin"), Value::Null)
            .await;
        assert_eq!(code, 200, "{current}");
        let (code, saved) = h
            .call(
                "PUT",
                &format!("/api/v1/{domain}/recycle-bin"),
                json!({"revision":current["revision"],"path":bin,"cleanup_days":days}),
            )
            .await;
        assert_eq!(code, 200, "{saved}");
    }
    // Older than the TV retention, younger than the movie retention.
    let artifact = bin.join("tv/Season 1/old.mkv");
    write(&artifact, &payload(1));
    let expired = SystemTime::now() - Duration::from_secs(10 * 86_400);
    std::fs::File::options()
        .write(true)
        .open(&artifact)
        .unwrap()
        .set_modified(expired)
        .unwrap();
    h.start_worker().await;
    let (code, command) = h
        .call(
            "POST",
            "/api/v1/recycle-bin/cleanup-commands",
            json!({"target":{"media_type":"tv"},"priority":"normal"}),
        )
        .await;
    assert_eq!(code, 202, "{command}");
    let cleaned = h
        .wait(
            &format!(
                "/api/v1/recycle-bin/cleanup-commands/{}",
                command["id"].as_str().unwrap()
            ),
            |v| v["status"] == "succeeded",
        )
        .await;
    assert_eq!(cleaned["outcome"], "cleaned", "{cleaned}");
    assert_eq!(cleaned["cleanup_days"], 30, "{cleaned}");
    assert_eq!(cleaned["files_removed"], 0, "{cleaned}");
    assert!(
        artifact.exists(),
        "the longer movie retention keeps the shared file"
    );
    // A domain that disables cleanup disables it for the shared path.
    let (code, current) = h
        .call("GET", "/api/v1/movies/recycle-bin", Value::Null)
        .await;
    assert_eq!(code, 200, "{current}");
    let (code, saved) = h
        .call(
            "PUT",
            "/api/v1/movies/recycle-bin",
            json!({"revision":current["revision"],"path":bin,"cleanup_days":0}),
        )
        .await;
    assert_eq!(code, 200, "{saved}");
    let (code, command) = h
        .call(
            "POST",
            "/api/v1/recycle-bin/cleanup-commands",
            json!({"target":{"media_type":"tv"},"priority":"normal"}),
        )
        .await;
    assert_eq!(code, 202, "{command}");
    let cleaned = h
        .wait(
            &format!(
                "/api/v1/recycle-bin/cleanup-commands/{}",
                command["id"].as_str().unwrap()
            ),
            |v| v["status"] == "succeeded",
        )
        .await;
    assert_eq!(cleaned["outcome"], "disabled", "{cleaned}");
    assert_eq!(cleaned["cleanup_days"], 0, "{cleaned}");
    assert!(artifact.exists(), "cleanup is disabled for the shared path");
    h.stop_worker().await;
}

/// An upgrade that replaces a file retires the metadata documents describing it: the replaced
/// movie keeps its `movie_files` row with a new path, so without retirement its old `.nfo` would be
/// carried to the new file and never removed. The new files get their own documents, and the
/// series-level document stays.
#[tokio::test]
async fn upgrades_remove_the_replaced_files_metadata_documents_in_both_domains() {
    let mut h = Harness::new().await;
    let (tv_parent, movie_parent) = (h.dir("tv"), h.dir("movies"));
    let (tv_root, movie_root) = (h.dir("tv/Harbor"), h.dir("movies/Harbor"));
    let old_tv = tv_root.join("Season 1/Harbor.S01E01.720p.HDTV.mkv");
    let old_movie = movie_root.join("Harbor.2020.720p.HDTV.mkv");
    write(&old_tv, &payload(10));
    write(&old_movie, &payload(20));
    let c = h.db.connect().await.unwrap();
    for (id, media, path) in [(1, "tv", &tv_parent), (2, "movies", &movie_parent)] {
        c.execute(
            "INSERT INTO root_folders(id,media_type,path)VALUES(?,?,?)",
            libsql::params![id as i64, media, path.to_str().unwrap()],
        )
        .await
        .unwrap();
    }
    for (table, path) in [("series", &tv_root), ("movies", &movie_root)] {
        c.execute(
            &format!("UPDATE {table} SET path=? WHERE id=1"),
            [path.to_str().unwrap()],
        )
        .await
        .unwrap();
    }
    c.execute(
        "INSERT INTO episode_files(id,series_id,path)VALUES(1,1,?)",
        [old_tv.to_str().unwrap()],
    )
    .await
    .unwrap();
    c.execute("INSERT INTO file_metadata(media_type,episode_file_id,quality_id,revision_json)VALUES('tv',1,3,?)", [REVISION]).await.unwrap();
    c.execute(
        "INSERT INTO movie_files(id,movie_id,path)VALUES(1,1,?)",
        [old_movie.to_str().unwrap()],
    )
    .await
    .unwrap();
    c.execute("INSERT INTO file_metadata(media_type,movie_file_id,quality_id,revision_json)VALUES('movies',1,3,?)", [REVISION]).await.unwrap();
    h.sql(
        "UPDATE episodes SET episode_file_id=1 WHERE id=1;
         UPDATE metadata_consumers SET enabled=1,revision=revision+1 WHERE implementation='kodi';
         INSERT INTO metadata_write_jobs(media_type,owner_id,reason,updated_at)VALUES('tv',1,'retry',0),('movies',1,'retry',0);",
    )
    .await;
    let settled = |h: &Harness| {
        let db = h.db.clone();
        async move {
            let c = db.connect().await.unwrap();
            let mut rows = c
                .query(
                    "SELECT (SELECT count(*) FROM metadata_write_jobs)+(SELECT count(*) FROM metadata_files WHERE retired=1)",
                    (),
                )
                .await
                .unwrap();
            rows.next().await.unwrap().unwrap().get::<i64>(0).unwrap() == 0
        }
    };
    let until = async |h: &Harness, what: &str, done: &dyn Fn() -> bool| {
        tokio::time::timeout(Duration::from_secs(30), async {
            while !(done() && settled(h).await) {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("{what}"));
    };
    let (old_tv_nfo, old_movie_nfo) = (
        old_tv.with_extension("nfo"),
        old_movie.with_extension("nfo"),
    );
    h.start_worker().await;
    until(&h, "documents for the originals", &|| {
        old_tv_nfo.exists() && old_movie_nfo.exists() && tv_root.join("tvshow.nfo").exists()
    })
    .await;
    assert_eq!(
        h.count("SELECT count(*) FROM metadata_files", vec![]).await,
        3
    );

    let tv_source = h
        .dir("tv-source/Harbor.S01E01.1080p.WEB-DL")
        .join("Harbor.S01E01.1080p.WEB-DL.flv");
    let movie_source = h
        .dir("movie-source/Harbor.2020.1080p.WEB-DL")
        .join("Harbor.2020.1080p.WEB-DL.flv");
    write(&tv_source, &payload(30));
    write(&movie_source, &payload(31));
    for (domain, source) in [("tv", &tv_source), ("movies", &movie_source)] {
        let id = Uuid::new_v4();
        let (code, body) = h
            .call(
                "POST",
                &format!("/api/v1/{domain}/downloaded-scan-commands"),
                json!({"id":id,"path":source.parent().unwrap(),"mode":"copy","priority":"normal"}),
            )
            .await;
        assert_eq!(code, 202, "{body}");
        let done = h
            .wait(
                &format!("/api/v1/{domain}/downloaded-scan-commands/{id}"),
                |v| v["phase"] == "settled",
            )
            .await;
        assert_eq!(done["counts"]["imported"], 1, "{done}");
    }
    let (new_tv_nfo, new_movie_nfo) = (
        tv_root.join("Harbor.S01E01.1080p.WEB-DL.nfo"),
        movie_root.join("Harbor.2020.1080p.WEB-DL.nfo"),
    );
    until(&h, "documents follow the upgrade", &|| {
        !old_tv_nfo.exists()
            && !old_movie_nfo.exists()
            && new_tv_nfo.exists()
            && new_movie_nfo.exists()
    })
    .await;
    assert!(
        std::fs::read_to_string(&new_movie_nfo)
            .unwrap()
            .contains("<movie>")
    );
    assert!(tv_root.join("tvshow.nfo").exists());
    // Every remaining record describes a file the library still tracks.
    assert_eq!(
        h.count("SELECT count(*) FROM metadata_files", vec![]).await,
        3
    );
    assert_eq!(
        h.count(
            "SELECT count(*) FROM metadata_files WHERE media_path IS NOT NULL
             AND media_path NOT IN (SELECT path FROM episode_files UNION ALL SELECT path FROM movie_files)",
            vec![]
        )
        .await,
        0
    );
    h.stop_worker().await;
}

/// Real-disk (verified non-tmpfs) sibling for upgrade retirement:
/// 1) Crash after moving the replaced TV original into the recycle bin (before DB completion) ->
///    reopen DB & restart worker -> content-verified recovery finishes once without duplicating.
/// 2) Tamper with the quarantined Movie original in place (same size, same mtime) before recycle
///    admission -> reopen DB & restart worker -> content digest verification catches tampering
///    (`recycle_source_changed`) and refuses to move tampered bytes into the recycle bin.
#[tokio::test]
async fn real_disk_upgrade_recycle_verifies_content_and_recovers_across_restart() {
    let disk = real_disk::RealDiskScratch::new("hrrdarr-upgrade-real");
    assert_ne!(
        disk.fs_type(),
        real_disk::TMPFS_MAGIC,
        "real-disk upgrade-recycle test must not run on tmpfs"
    );
    eprintln!(
        "real-disk upgrade-recycle fs_type=0x{:x} dev={}",
        disk.fs_type(),
        disk.dev()
    );
    let root = disk.path().join("work");
    std::fs::create_dir(&root).unwrap();
    let mut h = Harness::new_in(root).await;

    let tv_root = h.dir("lib/tv");
    let movie_root = h.dir("lib/movie");
    let old_tv = tv_root.join("Season 1/Harbor.S01E01-E02.720p.HDTV.mkv");
    let old_movie = movie_root.join("Harbor.2020.720p.HDTV.mkv");
    write(&old_tv, &payload(50));
    write(&old_movie, &payload(51));
    let old_tv_ino = std::fs::metadata(&old_tv).unwrap().ino();
    {
        let c = h.db.connect().await.unwrap();
        c.execute(
            "UPDATE series SET path=? WHERE id=1",
            [tv_root.to_str().unwrap()],
        )
        .await
        .unwrap();
        c.execute(
            "UPDATE movies SET path=? WHERE id=1",
            [movie_root.to_str().unwrap()],
        )
        .await
        .unwrap();
        c.execute(
            "INSERT INTO episode_files(id,series_id,path)VALUES(1,1,?)",
            [old_tv.to_str().unwrap()],
        )
        .await
        .unwrap();
        c.execute(
            "INSERT INTO file_metadata(media_type,episode_file_id,quality_id,revision_json)VALUES('tv',1,3,?)",
            [REVISION],
        )
        .await
        .unwrap();
        c.execute_batch("UPDATE episodes SET episode_file_id=1 WHERE id IN (1,2);")
            .await
            .unwrap();
        c.execute(
            "INSERT INTO movie_files(id,movie_id,path)VALUES(1,1,?)",
            [old_movie.to_str().unwrap()],
        )
        .await
        .unwrap();
        c.execute(
            "INSERT INTO file_metadata(media_type,movie_file_id,quality_id,revision_json)VALUES('movies',1,3,?)",
            [REVISION],
        )
        .await
        .unwrap();
    }

    let bin = h.dir("bin");
    for domain in ["tv", "movies"] {
        let (code, current) = h
            .call("GET", &format!("/api/v1/{domain}/recycle-bin"), Value::Null)
            .await;
        assert_eq!(code, 200, "{current}");
        let (code, saved) = h
            .call(
                "PUT",
                &format!("/api/v1/{domain}/recycle-bin"),
                json!({"revision": current["revision"], "path": bin, "cleanup_days": 7}),
            )
            .await;
        assert_eq!(code, 200, "{saved}");
    }

    // 1) TV crash/resume: abort right as `upgrade_recycles` attempts to commit `phase='complete'`
    //    after the physical rename into `bin` has already happened on real disk.
    h.sql(
        "CREATE TRIGGER crash_tv_recycle_complete
         BEFORE UPDATE OF phase ON upgrade_recycles
         WHEN NEW.media_type='tv' AND NEW.phase='complete'
         BEGIN SELECT RAISE(ABORT,'simulated crash after real-disk recycle rename'); END;",
    )
    .await;
    let tv_source = h
        .dir("tv-source/Harbor.S01E01-E02.1080p.WEB-DL")
        .join("Harbor.S01E01-E02.1080p.WEB-DL.flv");
    write(&tv_source, &payload(60));
    let tv_id = Uuid::new_v4();
    let (code, body) = h
        .call(
            "POST",
            "/api/v1/tv/downloaded-scan-commands",
            json!({"id": tv_id, "path": tv_source.parent().unwrap(), "mode": "copy", "priority": "normal"}),
        )
        .await;
    assert_eq!(code, 202, "{body}");
    h.start_worker().await;

    let recycled_tv = bin.join("tv/Season 1/Harbor.S01E01-E02.720p.HDTV.mkv");
    // Wait until the physical rename landed in `bin` and the scan hit the simulated DB crash.
    let interrupted = h
        .wait(
            &format!("/api/v1/tv/downloaded-scan-commands/{tv_id}"),
            |v| v["phase"] == "settled" || v["counts"]["failed"].as_i64().unwrap_or(0) > 0,
        )
        .await;
    assert!(
        recycled_tv.exists(),
        "original must already be in bin before crash: {interrupted}"
    );
    assert_eq!(
        h.count(
            "SELECT count(*) FROM upgrade_recycles WHERE media_type='tv' AND phase='admitted'",
            vec![]
        )
        .await,
        1
    );
    assert_eq!(
        h.count(
            "SELECT count(*) FROM upgrade_recycle_history WHERE media_type='episode'",
            vec![]
        )
        .await,
        0
    );

    // Drop the crash trigger, reopen DB, explicitly resume the interrupted child, and restart worker.
    h.stop_worker().await;
    h.sql("DROP TRIGGER crash_tv_recycle_complete;").await;
    h = h.reopen().await;
    let (code, children) = h
        .call(
            "GET",
            &format!("/api/v1/tv/downloaded-scan-commands/{tv_id}/children"),
            Value::Null,
        )
        .await;
    assert_eq!(code, 200, "{children}");
    let tv_child = &children["items"][0];
    assert_eq!(tv_child["disposition"], "failed", "{tv_child}");
    let (code, resumed) = h
        .call(
            "POST",
            &format!(
                "/api/v1/tv/downloaded-scan-commands/{tv_id}/children/{}/resume",
                tv_child["id"].as_str().unwrap()
            ),
            json!({
                "operation_id": tv_child["operation_id"],
                "inventory_revision": 1,
                "expected_resume_generation": tv_child["resume_generation"]
            }),
        )
        .await;
    assert_eq!(code, 200, "{resumed}");
    h.start_worker().await;
    let tv_done = h
        .wait(
            &format!("/api/v1/tv/downloaded-scan-commands/{tv_id}"),
            |v| v["phase"] == "settled" && v["counts"]["imported"] == 1,
        )
        .await;
    assert_eq!(tv_done["status"], "succeeded", "{tv_done}");
    assert_eq!(std::fs::read(&recycled_tv).unwrap(), payload(50));
    assert_eq!(std::fs::metadata(&recycled_tv).unwrap().ino(), old_tv_ino);
    assert_eq!(
        std::fs::read(tv_root.join("Harbor.S01E01-E02.1080p.WEB-DL.flv")).unwrap(),
        payload(60)
    );
    assert_eq!(
        h.count(
            "SELECT count(*) FROM upgrade_recycles WHERE media_type='tv' AND phase='complete'",
            vec![]
        )
        .await,
        1
    );
    assert_eq!(
        h.count(
            "SELECT count(*) FROM upgrade_recycle_history WHERE media_type='episode'",
            vec![]
        )
        .await,
        2
    );
    h.stop_worker().await;

    // 2) Movie content verification before retirement: pause right before `upgrade_recycles`
    //    admission, tamper with the quarantined original in place (identical size & mtime),
    //    reopen DB + restart worker, and verify SHA-256 verification blocks retirement.
    h.sql(
        "CREATE TRIGGER pause_movie_recycle_admit
         BEFORE INSERT ON upgrade_recycles
         WHEN NEW.media_type='movies'
         BEGIN SELECT RAISE(ABORT,'pause before movie recycle admission'); END;",
    )
    .await;
    let movie_source = h
        .dir("movie-source/Harbor.2020.1080p.WEB-DL")
        .join("Harbor.2020.1080p.WEB-DL.flv");
    write(&movie_source, &payload(61));
    let movie_id = Uuid::new_v4();
    let (code, body) = h
        .call(
            "POST",
            "/api/v1/movies/downloaded-scan-commands",
            json!({"id": movie_id, "path": movie_source.parent().unwrap(), "mode": "copy", "priority": "normal"}),
        )
        .await;
    assert_eq!(code, 202, "{body}");
    h.start_worker().await;
    let _movie_paused = h
        .wait(
            &format!("/api/v1/movies/downloaded-scan-commands/{movie_id}"),
            |v| v["phase"] == "settled" || v["counts"]["failed"].as_i64().unwrap_or(0) > 0,
        )
        .await;
    h.stop_worker().await;
    h.sql("DROP TRIGGER pause_movie_recycle_admit;").await;

    // Locate the quarantined original inside `.hrrdarr-replaced-*` and tamper with its bytes
    // while keeping identical file size and mtime.
    let quarantined = std::fs::read_dir(&movie_root)
        .unwrap()
        .filter_map(Result::ok)
        .map(|e| e.path())
        .find(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with(".hrrdarr-replaced-"))
        })
        .expect("quarantined recovery directory must exist")
        .join("original");
    let before_meta = std::fs::metadata(&quarantined).unwrap();
    let tampered = payload(99);
    assert_eq!(tampered.len() as u64, before_meta.len());
    std::fs::write(&quarantined, &tampered).unwrap();
    std::fs::File::options()
        .write(true)
        .open(&quarantined)
        .unwrap()
        .set_modified(before_meta.modified().unwrap())
        .unwrap();
    let after_meta = std::fs::metadata(&quarantined).unwrap();
    assert_eq!(
        (after_meta.len(), after_meta.modified().unwrap()),
        (before_meta.len(), before_meta.modified().unwrap())
    );

    h = h.reopen().await;
    let (code, mv_children) = h
        .call(
            "GET",
            &format!("/api/v1/movies/downloaded-scan-commands/{movie_id}/children"),
            Value::Null,
        )
        .await;
    assert_eq!(code, 200, "{mv_children}");
    let mv_child = &mv_children["items"][0];
    assert_eq!(mv_child["disposition"], "failed", "{mv_child}");
    let (code, resumed) = h
        .call(
            "POST",
            &format!(
                "/api/v1/movies/downloaded-scan-commands/{movie_id}/children/{}/resume",
                mv_child["id"].as_str().unwrap()
            ),
            json!({
                "operation_id": mv_child["operation_id"],
                "inventory_revision": 1,
                "expected_resume_generation": mv_child["resume_generation"]
            }),
        )
        .await;
    assert_eq!(code, 200, "{resumed}");
    h.start_worker().await;
    let mv_children_after = h
        .wait(
            &format!("/api/v1/movies/downloaded-scan-commands/{movie_id}/children"),
            |v| {
                let item = &v["items"][0];
                item["resume_generation"].as_i64().unwrap_or(0) >= 1
                    && item["resume_requested"] == false
                    && item["disposition"] == "failed"
            },
        )
        .await;
    h.stop_worker().await;
    let child_after = &mv_children_after["items"][0];
    assert_eq!(
        child_after["error_code"], "recycle_source_changed",
        "tampered quarantined original must fail content verification: {child_after}"
    );
    assert!(
        !bin.join("movie/Harbor.2020.720p.HDTV.mkv").exists(),
        "tampered original must NEVER be moved into the recycle bin"
    );
    assert_eq!(
        h.count(
            "SELECT count(*) FROM upgrade_recycles WHERE media_type='movies' AND phase='complete'",
            vec![]
        )
        .await,
        0
    );
    assert_eq!(
        std::fs::read(movie_root.join("Harbor.2020.1080p.WEB-DL.flv")).unwrap(),
        payload(61),
        "new replacement movie remains intact on real disk"
    );
}
