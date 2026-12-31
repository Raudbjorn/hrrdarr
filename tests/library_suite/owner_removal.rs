//! Durable library-owner removal tests (Package 5 / 4.5):
//! - History/receipt/operation_episodes preservation across series & movie removal
//! - Crash/restart reconciliation between file retirement and DB commit
//! - Re-add of the same TVDB/TMDB identity across restart without reusing retired IDs
//! - Active series_file_delete_commands and pre-reservation downloaded_scan_commands refusal (409)
//! - Owner directory validation refusals (root folder, overlapping sibling, symlink)
//! - Keep-files vs recycle-bin delete-files (and zero permanent-delete fallback on recycle failure)
//! - Cancellation before effect and duplicate replay idempotence
use hrrdarr::{api::MediaDomain, commands, db::Database, history, library, providers, v3};
use libsql::{Connection, params};
use serde_json::{Value, json};
use std::{
    os::unix::fs::symlink,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use uuid::Uuid;

struct Scratch(PathBuf);
impl Scratch {
    fn new(tag: &str) -> Self {
        let path =
            std::env::temp_dir().join(format!("hrrdarr-owner-removal-{tag}-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }
    fn db_path(&self) -> PathBuf {
        self.0.join("library.db")
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct App {
    base: String,
    client: reqwest::Client,
    server: tokio::task::JoinHandle<()>,
}

impl App {
    async fn start(db: Arc<Database>) -> Self {
        let router = library::router(db.clone())
            .merge(history::router(db.clone()))
            .nest("/sonarr", v3::router(db.clone(), MediaDomain::Tv))
            .nest("/radarr", v3::router(db.clone(), MediaDomain::Movies));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            axum::serve(listener, router).await.unwrap();
        });
        Self {
            base,
            client: reqwest::Client::builder()
                .no_proxy()
                .timeout(Duration::from_secs(30))
                .build()
                .unwrap(),
            server,
        }
    }

    async fn stop(mut self) {
        self.server.abort();
        let _ = (&mut self.server).await;
    }

    async fn send(&self, method: reqwest::Method, path: &str, body: Option<Value>) -> (u16, Value) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
        loop {
            let mut req = self
                .client
                .request(method.clone(), format!("{}{path}", self.base));
            if let Some(body) = &body {
                req = req
                    .header("content-type", "application/json")
                    .body(body.to_string());
            }
            let resp = req.send().await.unwrap();
            let status = resp.status().as_u16();
            let text = resp.text().await.unwrap();
            let value = if text.is_empty() {
                Value::Null
            } else {
                serde_json::from_str(&text).unwrap_or(Value::String(text))
            };
            if status == 409
                && value["error"]["code"] == "import_busy"
                && tokio::time::Instant::now() < deadline
            {
                tokio::time::sleep(Duration::from_millis(50)).await;
                continue;
            }
            return (status, value);
        }
    }

    async fn delete(&self, path: &str) -> (u16, Value) {
        self.send(reqwest::Method::DELETE, path, None).await
    }

    async fn delete_json(&self, path: &str, body: Value) -> (u16, Value) {
        self.send(reqwest::Method::DELETE, path, Some(body)).await
    }

    async fn post_json(&self, path: &str, body: Value) -> (u16, Value) {
        self.send(reqwest::Method::POST, path, Some(body)).await
    }

    async fn get(&self, path: &str) -> (u16, Value) {
        self.send(reqwest::Method::GET, path, None).await
    }
}

async fn scalar(c: &Connection, sql: &str) -> i64 {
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

fn collect_files(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(next) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&next) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else {
                out.push(path);
            }
        }
    }
    out.sort();
    out
}

async fn seed_providers(c: &Connection) -> (&'static str, &'static str) {
    let idx = "11111111-1111-4111-8111-111111111111";
    let cli = "22222222-2222-4222-8222-222222222222";
    c.execute_batch(&format!(
        "INSERT OR IGNORE INTO providers(id,implementation,name,enabled,priority,revision,settings_version,endpoint) VALUES
           ('{idx}','torznab','Idx',1,1,1,1,'http://127.0.0.1:1'),
           ('{cli}','qbittorrent','Qbit',1,1,1,1,'http://127.0.0.1:2');
         INSERT OR IGNORE INTO provider_scopes(provider_id,implementation,media_type,categories,anime_categories,anime_standard_format_search,remove_year) VALUES
           ('{idx}','torznab','tv','[5000]','[]',0,NULL),('{idx}','torznab','movies','[2000]','[]',NULL,0);
         INSERT OR IGNORE INTO provider_scopes(provider_id,implementation,media_type,category,recent_priority,older_priority,initial_state,content_layout,sequential_order,first_last_first,add_tags) VALUES
           ('{cli}','qbittorrent','tv','tv',0,0,'started','default',0,0,0),('{cli}','qbittorrent','movies','movies',0,0,'started','default',0,0,0);"
    ))
    .await
    .unwrap();
    (idx, cli)
}

async fn seed_notifications(c: &Connection) {
    c.execute_batch(
        "INSERT OR IGNORE INTO notifications(id,name,implementation,settings_json,created_at,updated_at)
           VALUES('b0df20aa-9e42-4893-a9c0-5fe1e8d8417e','Test','webhook','{}',1,1);
         INSERT OR IGNORE INTO notification_scopes(notification_id,media_type,on_delete,on_file_delete)
           VALUES('b0df20aa-9e42-4893-a9c0-5fe1e8d8417e','tv',1,1),
                 ('b0df20aa-9e42-4893-a9c0-5fe1e8d8417e','movies',1,1);",
    )
    .await
    .unwrap();
}

async fn seed_observed_receipt(
    c: &Connection,
    media: &str,
    cand_id: &str,
    idx: &str,
    cli: &str,
    fp: &str,
    title: &str,
    hash: &str,
    series_id: Option<i64>,
    movie_id: Option<i64>,
    episode_ids: &[i64],
) {
    let cmd_id = Uuid::new_v4().to_string();
    c.execute(
        "INSERT INTO rss_commands(id,name,media_type,indexer_id,indexer_revision,client_id,client_revision,next_attempt_at,created_at)
         VALUES(?1,'rss_sync',?2,?3,1,?4,1,10,10)",
        params![cmd_id.as_str(), media, idx, cli],
    )
    .await
    .unwrap();
    c.execute(
        "INSERT INTO rss_candidates(id,command_id,media_type,indexer_id,indexer_revision,client_id,client_revision,fingerprint,title,private_payload,series_id,movie_id,status,decision_reasons_json,created_at,updated_at)
         VALUES(?1,?2,?3,?4,1,?5,1,?6,?7,zeroblob(32),?8,?9,'pending','[]',10,10)",
        params![
            cand_id,
            cmd_id.as_str(),
            media,
            idx,
            cli,
            fp,
            title,
            series_id,
            movie_id
        ],
    )
    .await
    .unwrap();
    for &ep in episode_ids {
        c.execute(
            "INSERT INTO rss_candidate_episodes(candidate_id,series_id,episode_id) VALUES(?1,?2,?3)",
            params![cand_id, series_id.unwrap(), ep],
        )
        .await
        .unwrap();
    }
    let identity = if media == "tv" && episode_ids.len() >= 2 {
        json!({
            "version": 2,
            "target": {"media_type": "episode", "id": episode_ids[0]},
            "series_id": series_id.unwrap(),
            "episode_ids": episode_ids,
            "hashes": [hash],
            "settings_fingerprint": "c".repeat(64),
            "payload_sha256": "d".repeat(64),
        })
    } else if media == "tv" {
        json!({
            "version": 1,
            "target": {"media_type": "episode", "id": episode_ids[0]},
            "hashes": [hash],
            "settings_fingerprint": "c".repeat(64),
            "payload_sha256": "d".repeat(64),
        })
    } else {
        json!({
            "version": 1,
            "target": {"media_type": "movie", "id": movie_id.unwrap()},
            "hashes": [hash],
            "settings_fingerprint": "c".repeat(64),
            "payload_sha256": "d".repeat(64),
        })
    }
    .to_string();
    c.execute(
        "UPDATE rss_candidates SET status='prepared',submission_identity_json=?1,updated_at=11 WHERE id=?2",
        params![identity, cand_id],
    )
    .await
    .unwrap();
    c.execute(
        "INSERT INTO rss_hash_claims(client_id,hash,candidate_id) VALUES(?1,?2,?3)",
        params![cli, hash, cand_id],
    )
    .await
    .unwrap();
    c.execute(
        "UPDATE rss_candidates SET status='submitting',private_payload=NULL,updated_at=12 WHERE id=?1",
        params![cand_id],
    )
    .await
    .unwrap();
    c.execute(
        "UPDATE rss_candidates SET status='observed',observed_hash=?1,updated_at=13 WHERE id=?2",
        params![hash, cand_id],
    )
    .await
    .unwrap();
}

async fn seed_history_and_receipts_for_tv(
    c: &Connection,
    series_id: i64,
    ep_ids: (i64, i64),
    file_id: i64,
    file_path: &Path,
) {
    let (idx, cli) = seed_providers(c).await;
    let fp = "a".repeat(64);
    let hash = "1".repeat(40);
    let cand_id = Uuid::new_v4().to_string();
    let op_id = format!("00000000-0000-4000-8000-{series_id:012}");
    c.execute_batch(&format!(
        "INSERT INTO operations(id,media_type,episode_id,movie_id,source,mode,destination,status,message)
           VALUES('{op_id}','episode',{},NULL,'/dl/pack.mkv','copy','{}','completed','');
         INSERT INTO import_journal(operation_id,plan_json,stage_json,phase)
           VALUES('{op_id}','{{}}','{{}}','staging');
         INSERT INTO operation_episodes(operation_id,episode_id)
           VALUES('{op_id}',{}),('{op_id}',{});
         INSERT INTO import_history(operation_id,media_type,episode_id,movie_id,episode_file_id,movie_file_id,source,destination,size,sha256)
           VALUES('{op_id}','episode',{},NULL,{},NULL,'/dl/pack.mkv','{}',42,printf('%064d',1));
         INSERT INTO import_history_episodes(operation_id,episode_id,episode_file_id)
           VALUES('{op_id}',{},{}),('{op_id}',{},{});
         UPDATE import_journal SET phase='complete' WHERE operation_id='{op_id}';",
        ep_ids.0,
        file_path.display(),
        ep_ids.0,
        ep_ids.1,
        ep_ids.0,
        file_id,
        file_path.display(),
        ep_ids.0,
        file_id,
        ep_ids.1,
        file_id,
    ))
    .await
    .unwrap();
    seed_observed_receipt(
        c,
        "tv",
        &cand_id,
        idx,
        cli,
        &fp,
        "Harbor.S01E01E02.1080p",
        &hash,
        Some(series_id),
        None,
        &[ep_ids.0, ep_ids.1],
    )
    .await;
    c.execute(
        "INSERT INTO download_failures(candidate_id,manual,blocklisted,replacement,failed_at)
         VALUES(?1,1,1,'disabled',15)",
        params![cand_id.as_str()],
    )
    .await
    .unwrap();
}

async fn seed_history_and_receipts_for_movie(
    c: &Connection,
    movie_id: i64,
    file_id: i64,
    file_path: &Path,
) {
    let (idx, cli) = seed_providers(c).await;
    let fp = "b".repeat(64);
    let hash = "2".repeat(40);
    let cand_id = Uuid::new_v4().to_string();
    let op_id = format!("00000000-0000-4000-8001-{movie_id:012}");
    c.execute_batch(&format!(
        "INSERT INTO operations(id,media_type,episode_id,movie_id,source,mode,destination,status,message)
           VALUES('{op_id}','movie',NULL,{movie_id},'/dl/film.mkv','copy','{}','completed','');
         INSERT INTO import_journal(operation_id,plan_json,stage_json,phase)
           VALUES('{op_id}','{{}}','{{}}','staging');
         INSERT INTO import_history(operation_id,media_type,episode_id,movie_id,episode_file_id,movie_file_id,source,destination,size,sha256)
           VALUES('{op_id}','movie',NULL,{movie_id},NULL,{file_id},'/dl/film.mkv','{}',99,printf('%064d',2));
         UPDATE import_journal SET phase='complete' WHERE operation_id='{op_id}';",
        file_path.display(),
        file_path.display(),
    ))
    .await
    .unwrap();
    seed_observed_receipt(
        c,
        "movies",
        &cand_id,
        idx,
        cli,
        &fp,
        "Harbor.2024.1080p",
        &hash,
        None,
        Some(movie_id),
        &[],
    )
    .await;
    c.execute(
        "INSERT INTO download_failures(candidate_id,manual,blocklisted,replacement,failed_at)
         VALUES(?1,1,1,'disabled',15)",
        params![cand_id.as_str()],
    )
    .await
    .unwrap();
}

/// 1. Deleting a series or movie preserves ALL import_history, operation_episodes,
///    import_history_episodes, rss_candidates, rss_candidate_episodes, and download_failures rows,
///    resets import_list_items provenance, records completed library_removals, and leaves FK checks clean.
#[tokio::test]
async fn owner_delete_preserves_history_operation_episodes_receipts_and_failures() {
    let scratch = Scratch::new("history");
    let tv_root = scratch.0.join("tv");
    let movie_root = scratch.0.join("movies");
    let show_dir = tv_root.join("Harbor");
    let film_dir = movie_root.join("Harbor (2024)");
    std::fs::create_dir_all(&show_dir).unwrap();
    std::fs::create_dir_all(&film_dir).unwrap();
    let tv_file = show_dir.join("Harbor.S01E01E02.mkv");
    let movie_file = film_dir.join("Harbor.2024.mkv");
    std::fs::write(&tv_file, b"tv-pack-bytes").unwrap();
    std::fs::write(&movie_file, b"movie-bytes").unwrap();

    let db = Arc::new(Database::open_local(scratch.db_path()).await.unwrap());
    let c = db.connect().await.unwrap();
    c.execute_batch(&format!(
        "INSERT INTO root_folders(media_type,path) VALUES('tv','{}'),('movies','{}');
         INSERT INTO series(id,tvdb_id,title,year,path) VALUES(1,5050,'Harbor',2024,'{}');
         INSERT INTO seasons(series_id,number) VALUES(1,1);
         INSERT INTO episode_files(id,series_id,path) VALUES(10,1,'{}');
         INSERT INTO episodes(id,series_id,season,number,title,episode_file_id)
           VALUES(11,1,1,1,'One',10),(12,1,1,2,'Two',10);
         INSERT INTO movie_metadata(id,tmdb_id,title,year) VALUES(1,6060,'Harbor',2024);
         INSERT INTO movies(id,metadata_id,path) VALUES(1,1,'{}');
         INSERT INTO movie_files(id,movie_id,path) VALUES(20,1,'{}');
         INSERT INTO import_lists(id,media_type,implementation,name,enabled,series_type,season_folder,minimum_availability,settings_json,created_at,updated_at)
           VALUES('33333333-3333-4333-8333-333333333333','tv','trakt_popular','TV List',1,'standard',1,NULL,'{{}}',1,1),
                 ('44444444-4444-4444-8444-444444444444','movies','tmdb_popular','Movie List',1,NULL,NULL,'released','{{}}',1,1);
         INSERT INTO import_list_items(list_id,key,seq,tvdb_id,title,year,state,library_id,updated_at)
           VALUES('33333333-3333-4333-8333-333333333333','tvdb:5050',0,5050,'Harbor',2024,'added',1,1);
         INSERT INTO import_list_items(list_id,key,seq,tmdb_id,title,year,state,library_id,updated_at)
           VALUES('44444444-4444-4444-8444-444444444444','tmdb:6060',0,6060,'Harbor',2024,'added',1,1);",
        tv_root.display(),
        movie_root.display(),
        show_dir.display(),
        tv_file.display(),
        film_dir.display(),
        movie_file.display(),
    ))
    .await
    .unwrap();
    seed_history_and_receipts_for_tv(&c, 1, (11, 12), 10, &tv_file).await;
    seed_history_and_receipts_for_movie(&c, 1, 20, &movie_file).await;

    let app = App::start(db.clone()).await;
    let (tv_status, tv_body) = app
        .delete("/sonarr/api/v3/series/1?deleteFiles=false")
        .await;
    assert_eq!(tv_status, 200, "{tv_body}");
    let (mv_status, mv_body) = app.delete("/radarr/api/v3/movie/1?deleteFiles=false").await;
    assert_eq!(mv_status, 200, "{mv_body}");

    // Owners and live file links are gone.
    assert_eq!(scalar(&c, "SELECT count(*) FROM series").await, 0);
    assert_eq!(scalar(&c, "SELECT count(*) FROM episodes").await, 0);
    assert_eq!(scalar(&c, "SELECT count(*) FROM episode_files").await, 0);
    assert_eq!(scalar(&c, "SELECT count(*) FROM movies").await, 0);
    assert_eq!(scalar(&c, "SELECT count(*) FROM movie_files").await, 0);

    // ALL history, multi-episode operation_episodes, receipts, and failures survive intact!
    assert_eq!(scalar(&c, "SELECT count(*) FROM operations").await, 2);
    assert_eq!(
        scalar(&c, "SELECT count(*) FROM operation_episodes").await,
        2
    );
    assert_eq!(scalar(&c, "SELECT count(*) FROM import_history").await, 2);
    assert_eq!(
        scalar(&c, "SELECT count(*) FROM import_history_episodes").await,
        2
    );
    assert_eq!(scalar(&c, "SELECT count(*) FROM rss_candidates").await, 2);
    assert_eq!(
        scalar(&c, "SELECT count(*) FROM rss_candidate_episodes").await,
        2
    );
    assert_eq!(
        scalar(&c, "SELECT count(*) FROM download_failures").await,
        2
    );
    // Download failures are unblocked (allowed_at set) while their failure record stays.
    assert_eq!(
        scalar(
            &c,
            "SELECT count(*) FROM download_failures WHERE allowed_at IS NOT NULL"
        )
        .await,
        2
    );
    // List provenance library_id pointers were reset so cached items do not reference retired IDs.
    assert_eq!(
        scalar(
            &c,
            "SELECT count(*) FROM import_list_items WHERE library_id IS NOT NULL"
        )
        .await,
        0
    );
    // Completed journal rows are retained for both owners.
    assert_eq!(
        scalar(
            &c,
            "SELECT count(*) FROM library_removals WHERE state='completed' AND requested_mode='keep_files'"
        )
        .await,
        2
    );
    // Foreign key integrity remains spotless.
    assert!(
        c.query("PRAGMA foreign_key_check", ())
            .await
            .unwrap()
            .next()
            .await
            .unwrap()
            .is_none()
    );
    // Keep-files preserved bytes on disk.
    assert_eq!(std::fs::read(&tv_file).unwrap(), b"tv-pack-bytes");
    assert_eq!(std::fs::read(&movie_file).unwrap(), b"movie-bytes");

    app.stop().await;
}

/// 2. Crash between file retirement and DB commit (both `deleting_files` mid-retirement and
///    `committing` post-retirement): reopening DB and starting the command worker finishes
///    atomically without duplicating exclusions/notifications or losing history/receipts.
#[tokio::test]
async fn crash_between_file_retirement_and_commit_recovers_cleanly_on_worker_startup() {
    let scratch = Scratch::new("crash-recovery");
    let tv_root = scratch.0.join("tv");
    let movie_root = scratch.0.join("movies");
    let tv_bin = scratch.0.join("tv-bin");
    let show_dir = tv_root.join("CrashedShow");
    let film_dir = movie_root.join("CrashedFilm");
    std::fs::create_dir_all(&show_dir).unwrap();
    std::fs::create_dir_all(&film_dir).unwrap();
    std::fs::create_dir_all(&tv_bin).unwrap();

    let ep1 = show_dir.join("CrashedShow.S01E01.mkv");
    let ep2 = show_dir.join("CrashedShow.S01E02.mkv");
    let film = film_dir.join("CrashedFilm.2024.mkv");
    // Simulate ep1 already recycled before crash, ep2 still on disk; film already gone before crash.
    std::fs::write(tv_bin.join("CrashedShow.S01E01.mkv"), b"ep1-recycled").unwrap();
    std::fs::write(&ep2, b"ep2-still-on-disk").unwrap();
    let _ = &film;

    let tv_removal_id = Uuid::new_v4().to_string();
    let tv_batch_id = Uuid::new_v4().to_string();
    let mv_removal_id = Uuid::new_v4().to_string();
    let mv_batch_id = Uuid::new_v4().to_string();

    {
        let db = Database::open_local(scratch.db_path()).await.unwrap();
        let c = db.connect().await.unwrap();
        seed_notifications(&c).await;
        c.execute_batch(&format!(
            "INSERT INTO root_folders(media_type,path) VALUES('tv','{}'),('movies','{}');
             UPDATE recycle_bin_settings SET path='{}',revision=revision+1 WHERE media_type='tv';
             INSERT INTO series(id,tvdb_id,title,year,path) VALUES(1,7070,'CrashedShow',2023,'{}');
             INSERT INTO seasons(series_id,number) VALUES(1,1);
             INSERT INTO episode_files(id,series_id,path) VALUES(101,1,'{}'),(102,1,'{}');
             INSERT INTO episodes(id,series_id,season,number,title,episode_file_id)
               VALUES(11,1,1,1,'E1',101),(12,1,1,2,'E2',101);
             INSERT INTO movie_metadata(id,tmdb_id,title,year) VALUES(1,8080,'CrashedFilm',2024);
             INSERT INTO movies(id,metadata_id,path) VALUES(1,1,'{}');
             INSERT INTO movie_files(id,movie_id,path) VALUES(201,1,'{}');",
            tv_root.display(),
            movie_root.display(),
            tv_bin.display(),
            show_dir.display(),
            ep1.display(),
            ep2.display(),
            film_dir.display(),
            film.display(),
        ))
        .await
        .unwrap();
        seed_history_and_receipts_for_tv(&c, 1, (11, 12), 101, &ep1).await;
        // The original pack covered both episodes before episode 2 was upgraded.
        c.execute("UPDATE episodes SET episode_file_id=102 WHERE id=12", ())
            .await
            .unwrap();
        seed_history_and_receipts_for_movie(&c, 1, 201, &film).await;

        let tv_inc = scalar(
            &c,
            "SELECT id FROM library_move_incarnations WHERE media_type='tv' AND owner_id=1",
        )
        .await;
        let mv_inc = scalar(
            &c,
            "SELECT id FROM library_move_incarnations WHERE media_type='movies' AND owner_id=1",
        )
        .await;
        let tv_bin_rev = scalar(
            &c,
            "SELECT revision FROM recycle_bin_settings WHERE media_type='tv'",
        )
        .await;
        let mv_bin_rev = scalar(
            &c,
            "SELECT revision FROM recycle_bin_settings WHERE media_type='movies'",
        )
        .await;

        // Crash A: TV removal crashed in `deleting_files` after ep1 was removed from disk & DB
        // (simulate ep1 already retired) while ep2 still exists in DB + disk.
        c.execute(
            "UPDATE episodes SET episode_file_id=NULL WHERE episode_file_id=101",
            (),
        )
        .await
        .unwrap();
        c.execute("DELETE FROM episode_files WHERE id=101", ())
            .await
            .unwrap();
        let tv_snapshot = json!({
            "file_ids": [101, 102],
            "files": [[101, ep1.to_str().unwrap()], [102, ep2.to_str().unwrap()]],
            "tag_ids": []
        })
        .to_string();
        c.execute(
            "INSERT INTO library_removals(id,batch_id,media_type,owner_id,external_id,owner_incarnation,owner_title,owner_year,owner_path,owner_dir_identity_json,recycle_bin_revision,recycle_bin_path,requested_mode,file_deletion_mode,add_import_exclusion,snapshot_json,state,created_at,updated_at)
             VALUES(?1,?2,'tv',1,7070,?3,'CrashedShow',2023,?4,NULL,?5,?6,'delete_files','recycle',1,?7,'deleting_files',10,10)",
            params![
                tv_removal_id.as_str(),
                tv_batch_id.as_str(),
                tv_inc,
                show_dir.to_str().unwrap(),
                tv_bin_rev,
                tv_bin.to_str().unwrap(),
                tv_snapshot,
            ],
        )
        .await
        .unwrap();

        // Crash B: Movie removal crashed in `committing` after files were already gone, before DB commit.
        let mv_snapshot = json!({
            "file_ids": [201],
            "files": [[201, film.to_str().unwrap()]],
            "tag_ids": []
        })
        .to_string();
        c.execute(
            "INSERT INTO library_removals(id,batch_id,media_type,owner_id,external_id,owner_incarnation,owner_title,owner_year,owner_path,owner_dir_identity_json,recycle_bin_revision,recycle_bin_path,requested_mode,file_deletion_mode,add_import_exclusion,snapshot_json,state,created_at,updated_at)
             VALUES(?1,?2,'movies',1,8080,?3,'CrashedFilm',2024,?4,NULL,?5,NULL,'delete_files','permanent',1,?6,'committing',10,10)",
            params![
                mv_removal_id.as_str(),
                mv_batch_id.as_str(),
                mv_inc,
                film_dir.to_str().unwrap(),
                mv_bin_rev,
                mv_snapshot,
            ],
        )
        .await
        .unwrap();
    } // Simulate hard process crash by dropping DB!

    // Reopen DB and start command worker -> startup hook reconciles both interrupted removals!
    let db = Arc::new(Database::open_local(scratch.db_path()).await.unwrap());
    let (_routes, refresh) = providers::router_with_refresh(db.clone(), None);
    let runtime = commands::start_driven(db.clone(), refresh).await.unwrap();
    let _ = runtime.step().await.unwrap();

    let c = db.connect().await.unwrap();
    // Both owners retired cleanly.
    assert_eq!(scalar(&c, "SELECT count(*) FROM series").await, 0);
    assert_eq!(scalar(&c, "SELECT count(*) FROM episode_files").await, 0);
    assert_eq!(scalar(&c, "SELECT count(*) FROM movies").await, 0);
    assert_eq!(scalar(&c, "SELECT count(*) FROM movie_files").await, 0);
    // Remaining ep2 was retired into the recycle bin (not permanently deleted).
    assert!(!ep2.exists(), "ep2 must be retired from library folder");
    let bin_files = collect_files(&tv_bin);
    assert!(
        bin_files
            .iter()
            .any(|p| std::fs::read(p).is_ok_and(|b| b == b"ep2-still-on-disk")),
        "ep2 bytes must land in recycle bin: {bin_files:?}"
    );
    // Both journal rows completed cleanly.
    assert_eq!(
        scalar(
            &c,
            "SELECT count(*) FROM library_removals WHERE state='completed' AND completed_at IS NOT NULL"
        )
        .await,
        2
    );
    // Exclusions recorded for both.
    assert_eq!(
        scalar(
            &c,
            "SELECT count(*) FROM import_list_exclusions WHERE (media_type='tv' AND external_id=7070) OR (media_type='movies' AND external_id=8080)"
        )
        .await,
        2
    );
    // Delete notifications carry deleted_files=1.
    assert_eq!(
        scalar(
            &c,
            "SELECT count(*) FROM notification_events WHERE kind='delete' AND json_extract(payload_json,'$.deleted_files')=1"
        )
        .await,
        2
    );
    // History, operation_episodes, receipts, and failures survived intact!
    assert_eq!(
        scalar(&c, "SELECT count(*) FROM operation_episodes").await,
        2
    );
    assert_eq!(scalar(&c, "SELECT count(*) FROM import_history").await, 2);
    assert_eq!(scalar(&c, "SELECT count(*) FROM rss_candidates").await, 2);
    assert_eq!(
        scalar(&c, "SELECT count(*) FROM download_failures").await,
        2
    );
    assert!(
        c.query("PRAGMA foreign_key_check", ())
            .await
            .unwrap()
            .next()
            .await
            .unwrap()
            .is_none()
    );
    drop((runtime, c, _routes, db));

    // Restart a SECOND time: verify duplicate replay idempotence (zero extra notifications/exclusions).
    let db2 = Arc::new(Database::open_local(scratch.db_path()).await.unwrap());
    let (_routes2, refresh2) = providers::router_with_refresh(db2.clone(), None);
    let runtime2 = commands::start_driven(db2.clone(), refresh2).await.unwrap();
    let _ = runtime2.step().await.unwrap();
    let c2 = db2.connect().await.unwrap();
    assert_eq!(
        scalar(&c2, "SELECT count(*) FROM import_list_exclusions").await,
        2
    );
    assert_eq!(
        scalar(
            &c2,
            "SELECT count(*) FROM notification_events WHERE kind='delete'"
        )
        .await,
        2
    );
    drop(runtime2);
}

/// 3. Re-add the same TVDB/TMDB title under a new identity across restart:
///    retired numeric IDs are NEVER reused, and old history/operation_episodes remain readable.
#[tokio::test]
async fn readd_same_external_id_across_restart_never_reuses_retired_id_and_keeps_old_history() {
    let scratch = Scratch::new("readd");
    let tv_root = scratch.0.join("tv");
    let movie_root = scratch.0.join("movies");
    let show_dir = tv_root.join("Harbor");
    let film_dir = movie_root.join("Harbor (2024)");
    std::fs::create_dir_all(&show_dir).unwrap();
    std::fs::create_dir_all(&film_dir).unwrap();
    let tv_file = show_dir.join("Harbor.S01E01E02.mkv");
    let mv_file = film_dir.join("Harbor.2024.mkv");
    std::fs::write(&tv_file, b"tv").unwrap();
    std::fs::write(&mv_file, b"mv").unwrap();

    let old_series_id: i64 = 1;
    let old_movie_id: i64 = 1;
    {
        let db = Arc::new(Database::open_local(scratch.db_path()).await.unwrap());
        let c = db.connect().await.unwrap();
        c.execute_batch(&format!(
            "INSERT INTO root_folders(media_type,path) VALUES('tv','{}'),('movies','{}');
             INSERT INTO series(id,tvdb_id,title,year,path) VALUES({old_series_id},5050,'Harbor',2024,'{}');
             INSERT INTO seasons(series_id,number) VALUES({old_series_id},1);
             INSERT INTO episode_files(id,series_id,path) VALUES(10,{old_series_id},'{}');
             INSERT INTO episodes(id,series_id,season,number,title,episode_file_id)
               VALUES(11,{old_series_id},1,1,'E1',10),(12,{old_series_id},1,2,'E2',10);
             INSERT INTO movie_metadata(id,tmdb_id,title,year) VALUES(1,6060,'Harbor',2024);
             INSERT INTO movies(id,metadata_id,path) VALUES({old_movie_id},1,'{}');
             INSERT INTO movie_files(id,movie_id,path) VALUES(20,{old_movie_id},'{}');",
            tv_root.display(),
            movie_root.display(),
            show_dir.display(),
            tv_file.display(),
            film_dir.display(),
            mv_file.display(),
        ))
        .await
        .unwrap();
        seed_history_and_receipts_for_tv(&c, old_series_id, (11, 12), 10, &tv_file).await;
        seed_history_and_receipts_for_movie(&c, old_movie_id, 20, &mv_file).await;

        let app = App::start(db.clone()).await;
        assert_eq!(
            app.delete("/sonarr/api/v3/series/1?deleteFiles=false")
                .await
                .0,
            200
        );
        assert_eq!(
            app.delete("/radarr/api/v3/movie/1?deleteFiles=false")
                .await
                .0,
            200
        );
        app.stop().await;
    } // Restart boundary

    let db = Arc::new(Database::open_local(scratch.db_path()).await.unwrap());
    let app = App::start(db.clone()).await;
    let (tv_code, readded_tv) = app
        .post_json(
            "/api/v1/tv/series",
            json!({
                "title": "Harbor",
                "year": 2024,
                "tvdb_id": 5050,
                "path": show_dir.to_str().unwrap()
            }),
        )
        .await;
    assert_eq!(tv_code, 201, "{readded_tv}");
    let new_series_id = readded_tv["id"].as_i64().unwrap();
    assert!(
        new_series_id > old_series_id,
        "re-added series must get a fresh id > {old_series_id}, got {new_series_id}"
    );

    let (mv_code, readded_mv) = app
        .post_json(
            "/api/v1/movies",
            json!({
                "title": "Harbor",
                "year": 2024,
                "tmdb_id": 6060,
                "path": film_dir.to_str().unwrap()
            }),
        )
        .await;
    assert_eq!(mv_code, 201, "{readded_mv}");
    let new_movie_id = readded_mv["id"].as_i64().unwrap();
    assert!(
        new_movie_id > old_movie_id,
        "re-added movie must get a fresh id > {old_movie_id}, got {new_movie_id}"
    );

    // Old history and operation_episodes remain readable through DB & History API!
    let c = db.connect().await.unwrap();
    assert_eq!(
        scalar(
            &c,
            "SELECT count(*) FROM operation_episodes WHERE operation_id='00000000-0000-4000-8000-000000000001'"
        )
        .await,
        2
    );
    assert_eq!(
        scalar(
            &c,
            "SELECT count(*) FROM import_history WHERE episode_id=11"
        )
        .await,
        1
    );
    assert_eq!(
        scalar(&c, "SELECT count(*) FROM import_history WHERE movie_id=1").await,
        1
    );
    let (hist_code, hist_body) = app.get("/api/v1/history").await;
    assert_eq!(hist_code, 200, "{hist_body}");
    assert!(
        hist_body["total"].as_i64().unwrap_or(0) >= 2,
        "old history must stay readable after re-add: {hist_body}"
    );
    app.stop().await;
}

/// 4. Active `series_file_delete_commands` and pre-reservation `downloaded_scan_commands`
///    (both tracked candidate-bound and untracked `inventory_revision=0`) refuse removal with 409.
#[tokio::test]
async fn active_series_file_delete_and_prereservation_downloaded_scan_refuse_removal() {
    let scratch = Scratch::new("active-deps");
    let tv_root = scratch.0.join("tv");
    let movie_root = scratch.0.join("movies");
    let show_dir = tv_root.join("ActiveShow");
    let film_dir = movie_root.join("ActiveFilm");
    std::fs::create_dir_all(&show_dir).unwrap();
    std::fs::create_dir_all(&film_dir).unwrap();
    let tv_file = show_dir.join("ActiveShow.S01E01.mkv");
    let mv_file = film_dir.join("ActiveFilm.2024.mkv");
    std::fs::write(&tv_file, b"tv-active").unwrap();
    std::fs::write(&mv_file, b"mv-active").unwrap();

    let db = Arc::new(Database::open_local(scratch.db_path()).await.unwrap());
    let c = db.connect().await.unwrap();
    let (idx, cli) = seed_providers(&c).await;
    let fp = "c".repeat(64);
    let hash = "3".repeat(40);
    let cand_id = "55555555-5555-4555-8555-555555555555";
    let sfd_id = "66666666-6666-4666-8666-666666666666";
    let scan_tv_id = "77777777-7777-4777-8777-777777777777";
    let scan_mv_id = "88888888-8888-4888-8888-888888888888";

    c.execute_batch(&format!(
        "INSERT INTO root_folders(media_type,path) VALUES('tv','{}'),('movies','{}');
         INSERT INTO series(id,tvdb_id,title,path) VALUES(1,9101,'ActiveShow','{}');
         INSERT INTO seasons(series_id,number) VALUES(1,1);
         INSERT INTO episode_files(id,series_id,path) VALUES(10,1,'{}');
         INSERT INTO episodes(id,series_id,season,number,title,episode_file_id) VALUES(11,1,1,1,'E1',10);
         INSERT INTO movie_metadata(id,tmdb_id,title,year) VALUES(1,9201,'ActiveFilm',2024);
         INSERT INTO movies(id,metadata_id,path) VALUES(1,1,'{}');
         INSERT INTO movie_files(id,movie_id,path) VALUES(20,1,'{}');
         INSERT INTO series_file_delete_commands(id,series_id,priority,status,attempts,next_attempt_at,created_at,files_deleted)
           VALUES('{sfd_id}',1,0,'queued',0,100,100,0);",
        tv_root.display(),
        movie_root.display(),
        show_dir.display(),
        tv_file.display(),
        film_dir.display(),
        mv_file.display(),
    ))
    .await
    .unwrap();
    seed_observed_receipt(
        &c,
        "tv",
        cand_id,
        idx,
        cli,
        &fp,
        "ActiveShow.S01E01",
        &hash,
        Some(1),
        None,
        &[11],
    )
    .await;

    let app = App::start(db.clone()).await;

    // 4a. Queued series_file_delete_commands refuses TV removal (both keep & delete_files).
    let (status, body) = app.delete("/sonarr/api/v3/series/1?deleteFiles=true").await;
    assert_eq!(status, 409, "{body}");
    assert!(tv_file.exists());
    assert_eq!(
        scalar(&c, "SELECT count(*) FROM series WHERE id=1").await,
        1
    );

    // Complete series_file_delete_commands, then add a pre-reservation tracked downloaded_scan_commands.
    c.execute_batch(&format!(
        "UPDATE series_file_delete_commands SET status='running',attempts=1,started_at=101 WHERE id='{sfd_id}';
         UPDATE series_file_delete_commands SET status='succeeded',completed_at=102 WHERE id='{sfd_id}';
         INSERT INTO downloaded_scan_commands(id,media_type,requested_mode,source_path,requested_provider_id,requested_remote_id,ready_order_at,next_attempt_at,created_at)
           VALUES('{scan_tv_id}','tv','auto','/dl/ActiveShow','{cli}','{hash}',100,100,100);"
    ))
    .await
    .unwrap();
    // No downloaded_scan_reserved_children exists yet, yet pre-reservation scan MUST refuse removal!
    assert_eq!(
        scalar(&c, "SELECT count(*) FROM downloaded_scan_reserved_children").await,
        0
    );
    let (status, body) = app
        .delete("/sonarr/api/v3/series/1?deleteFiles=false")
        .await;
    assert_eq!(status, 409, "{body}");
    assert_eq!(
        scalar(&c, "SELECT count(*) FROM series WHERE id=1").await,
        1
    );

    // 4b. Pre-reservation untracked downloaded_scan_commands (inventory_revision=0) in movies refuses movie removal,
    //     while settling the TV scan allows TV removal (domain isolation preserved!).
    c.execute_batch(&format!(
        "UPDATE downloaded_scan_commands SET status='cancelled',cancel_requested=1,completed_at=102 WHERE id='{scan_tv_id}';
         INSERT INTO downloaded_scan_commands(id,media_type,requested_mode,source_path,ready_order_at,next_attempt_at,created_at)
           VALUES('{scan_mv_id}','movies','auto','/dl/unknown-movies',100,100,100);"
    ))
    .await
    .unwrap();
    let (mv_status, mv_body) = app.delete("/radarr/api/v3/movie/1?deleteFiles=true").await;
    assert_eq!(mv_status, 409, "{mv_body}");
    assert!(mv_file.exists());
    assert_eq!(
        scalar(&c, "SELECT count(*) FROM movies WHERE id=1").await,
        1
    );

    // TV removal now succeeds while movies scan is active.
    let (tv_status, tv_body) = app
        .delete("/sonarr/api/v3/series/1?deleteFiles=false")
        .await;
    assert_eq!(tv_status, 200, "{tv_body}");
    assert_eq!(
        scalar(&c, "SELECT count(*) FROM series WHERE id=1").await,
        0
    );

    // Once movies scan finishes, movie removal succeeds too.
    c.execute_batch(&format!(
        "UPDATE downloaded_scan_commands SET status='cancelled',cancel_requested=1,completed_at=102 WHERE id='{scan_mv_id}';"
    ))
    .await
    .unwrap();
    let (mv_status, mv_body) = app.delete("/radarr/api/v3/movie/1?deleteFiles=false").await;
    assert_eq!(mv_status, 200, "{mv_body}");
    assert_eq!(
        scalar(&c, "SELECT count(*) FROM movies WHERE id=1").await,
        0
    );

    app.stop().await;
}

/// 5. Owner directory validation refuses root folder / ancestor of root folder,
///    overlapping sibling library owner paths (same-domain & cross-domain), and symlinked directories.
#[tokio::test]
async fn owner_dir_validation_refuses_root_overlap_and_symlink() {
    let scratch = Scratch::new("dir-safety");
    let tv_root = scratch.0.join("tv");
    let real_target = scratch.0.join("outside-real");
    let sym_show = tv_root.join("SymShow");
    let sym_parent = tv_root.join("SymParent");
    let sym_child = sym_parent.join("ChildShow");
    let parent_show = tv_root.join("OverlapShow");
    let nested_sibling = parent_show.join("NestedSibling");
    let cross_show = tv_root.join("CrossShow");
    let cross_movie = cross_show.join("CrossMovie");
    let root_ancestor = scratch.0.clone();

    std::fs::create_dir_all(&tv_root).unwrap();
    std::fs::create_dir_all(&real_target).unwrap();
    std::fs::create_dir_all(&nested_sibling).unwrap();
    std::fs::create_dir_all(&cross_movie).unwrap();
    symlink(&real_target, &sym_show).unwrap();
    symlink(&real_target, &sym_parent).unwrap();
    std::fs::create_dir_all(real_target.join("ChildShow")).unwrap();

    let protected_file = real_target.join("protected.mkv");
    std::fs::write(&protected_file, b"must-never-be-deleted").unwrap();

    let db = Arc::new(Database::open_local(scratch.db_path()).await.unwrap());
    let c = db.connect().await.unwrap();
    c.execute_batch(&format!(
        "INSERT INTO root_folders(media_type,path) VALUES('tv','{}');
         INSERT INTO series(id,tvdb_id,title,path) VALUES
           (1,1001,'RootItself','{}'),
           (2,1002,'RootAncestor','{}'),
           (3,1003,'OverlapParent','{}'),
           (4,1004,'OverlapChild','{}'),
           (5,1005,'SymLeaf','{}'),
           (6,1006,'SymParent','{}'),
           (7,1007,'CrossShow','{}');
         INSERT INTO movie_metadata(id,tmdb_id,title,year) VALUES(1,2001,'CrossMovie',2024);
         INSERT INTO movies(id,metadata_id,path) VALUES(1,1,'{}');",
        tv_root.display(),
        tv_root.display(),
        root_ancestor.display(),
        parent_show.display(),
        nested_sibling.display(),
        sym_show.display(),
        sym_child.display(),
        cross_show.display(),
        cross_movie.display(),
    ))
    .await
    .unwrap();

    let app = App::start(db.clone()).await;

    for (series_id, label) in [
        (1, "root folder itself"),
        (2, "ancestor of root folder"),
        (3, "parent of sibling series"),
        (4, "nested inside sibling series"),
        (5, "leaf symlink owner dir"),
        (6, "symlinked parent of owner dir"),
        (7, "cross-domain overlap with movie"),
    ] {
        for delete_files in [false, true] {
            let (status, body) = app
                .delete(&format!(
                    "/sonarr/api/v3/series/{series_id}?deleteFiles={delete_files}"
                ))
                .await;
            assert_eq!(
                status, 409,
                "expected 409 for {label} (deleteFiles={delete_files}), got {status}: {body}"
            );
        }
        assert_eq!(
            scalar(
                &c,
                &format!("SELECT count(*) FROM series WHERE id={series_id}")
            )
            .await,
            1,
            "{label} must remain in DB"
        );
    }
    // Zero journal rows committed for refused admissions, and symlink target file untouched.
    assert_eq!(scalar(&c, "SELECT count(*) FROM library_removals").await, 0);
    assert_eq!(
        std::fs::read(&protected_file).unwrap(),
        b"must-never-be-deleted"
    );

    app.stop().await;
}

/// 6. Keep-files leaves bytes on disk; delete-files honors recycle bin;
///    recycle bin failure NEVER falls back to permanent deletion (source bytes & DB row stay intact).
#[tokio::test]
async fn keep_files_leaves_bytes_and_delete_files_honors_recycle_bin_without_permanent_fallback() {
    let scratch = Scratch::new("recycle");
    let tv_root = scratch.0.join("tv");
    let bin_ok = scratch.0.join("bin-ok");
    let broken_bin = scratch.0.join("bin-broken-file");
    let show_keep = tv_root.join("KeepShow");
    let show_recycle = tv_root.join("RecycleShow");
    let show_fail = tv_root.join("FailBinShow");
    std::fs::create_dir_all(&show_keep).unwrap();
    std::fs::create_dir_all(&show_recycle).unwrap();
    std::fs::create_dir_all(&show_fail).unwrap();
    std::fs::create_dir_all(&bin_ok).unwrap();
    // Create a regular file at `broken_bin` so recycling into it fails deterministically!
    std::fs::write(&broken_bin, b"not-a-directory").unwrap();

    let keep_file = show_keep.join("KeepShow.S01E01.mkv");
    let recycle_file = show_recycle.join("RecycleShow.S01E01.mkv");
    let fail_file = show_fail.join("FailBinShow.S01E01.mkv");
    std::fs::write(&keep_file, b"keep-bytes").unwrap();
    std::fs::write(&recycle_file, b"recycle-bytes").unwrap();
    std::fs::write(&fail_file, b"must-not-permanently-delete").unwrap();

    let db = Arc::new(Database::open_local(scratch.db_path()).await.unwrap());
    let c = db.connect().await.unwrap();
    seed_notifications(&c).await;
    c.execute_batch(&format!(
        "INSERT INTO root_folders(media_type,path) VALUES('tv','{}');
         UPDATE recycle_bin_settings SET path='{}',revision=revision+1 WHERE media_type='tv';
         INSERT INTO series(id,tvdb_id,title,path) VALUES
           (1,3001,'KeepShow','{}'),
           (2,3002,'RecycleShow','{}'),
           (3,3003,'FailBinShow','{}');
         INSERT INTO seasons(series_id,number) VALUES(1,1),(2,1),(3,1);
         INSERT INTO episode_files(id,series_id,path) VALUES
           (10,1,'{}'),
           (20,2,'{}'),
           (30,3,'{}');
         INSERT INTO episodes(id,series_id,season,number,title,episode_file_id) VALUES
           (11,1,1,1,'E1',10),
           (21,2,1,1,'E1',20),
           (31,3,1,1,'E1',30);",
        tv_root.display(),
        bin_ok.display(),
        show_keep.display(),
        show_recycle.display(),
        show_fail.display(),
        keep_file.display(),
        recycle_file.display(),
        fail_file.display(),
    ))
    .await
    .unwrap();

    let app = App::start(db.clone()).await;

    // 6a. keep_files removes DB row and leaves bytes untouched.
    let (status, body) = app
        .delete("/sonarr/api/v3/series/1?deleteFiles=false")
        .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(std::fs::read(&keep_file).unwrap(), b"keep-bytes");
    assert_eq!(
        scalar(&c, "SELECT count(*) FROM series WHERE id=1").await,
        0
    );

    // 6b. delete_files moves file into recycle bin (preserving bytes in bin) & removes empty owner folder.
    let (status, body) = app
        .delete("/sonarr/api/v3/series/2?deleteFiles=true&addImportListExclusion=true")
        .await;
    assert_eq!(status, 200, "{body}");
    assert!(!recycle_file.exists());
    assert!(
        !show_recycle.exists(),
        "empty owner dir should be cleaned up"
    );
    let recycled = collect_files(&bin_ok);
    assert_eq!(recycled.len(), 1, "expected 1 recycled file: {recycled:?}");
    assert_eq!(std::fs::read(&recycled[0]).unwrap(), b"recycle-bytes");
    assert_eq!(
        scalar(&c, "SELECT count(*) FROM series WHERE id=2").await,
        0
    );

    // 6c. Broken recycle bin MUST refuse permanent fallback: returns 409, leaves file & owner intact!
    c.execute(
        "UPDATE recycle_bin_settings SET path=?,revision=revision+1 WHERE media_type='tv'",
        params![broken_bin.to_str().unwrap()],
    )
    .await
    .unwrap();
    let (status, body) = app.delete("/sonarr/api/v3/series/3?deleteFiles=true").await;
    assert_eq!(status, 409, "broken recycle bin must fail, got {body}");
    assert_eq!(
        std::fs::read(&fail_file).unwrap(),
        b"must-not-permanently-delete",
        "recycle failure MUST NOT permanently delete source media"
    );
    assert_eq!(
        scalar(&c, "SELECT count(*) FROM series WHERE id=3").await,
        1,
        "owner must stay live when recycle deletion fails"
    );
    assert_eq!(
        scalar(
            &c,
            "SELECT count(*) FROM library_removals WHERE owner_id=3 AND state='failed'"
        )
        .await,
        1,
        "failed journal row must record the recycle failure"
    );

    app.stop().await;
}

/// 7. Cancellation before filesystem effect leaves owner & files intact and worker skips it;
///    duplicate HTTP replay after completion returns 404 without duplicating side effects.
#[tokio::test]
async fn cancellation_before_effect_and_duplicate_replay_idempotence() {
    let scratch = Scratch::new("cancel-replay");
    let tv_root = scratch.0.join("tv");
    let show_dir = tv_root.join("CancelShow");
    std::fs::create_dir_all(&show_dir).unwrap();
    let ep_file = show_dir.join("CancelShow.S01E01.mkv");
    std::fs::write(&ep_file, b"cancel-bytes").unwrap();

    let db = Arc::new(Database::open_local(scratch.db_path()).await.unwrap());
    let c = db.connect().await.unwrap();
    seed_notifications(&c).await;
    c.execute_batch(&format!(
        "INSERT INTO root_folders(media_type,path) VALUES('tv','{}');
         INSERT INTO series(id,tvdb_id,title,year,path) VALUES(1,4001,'CancelShow',2024,'{}');
         INSERT INTO seasons(series_id,number) VALUES(1,1);
         INSERT INTO episode_files(id,series_id,path) VALUES(10,1,'{}');
         INSERT INTO episodes(id,series_id,season,number,title,episode_file_id) VALUES(11,1,1,1,'E1',10);",
        tv_root.display(),
        show_dir.display(),
        ep_file.display(),
    ))
    .await
    .unwrap();
    let inc = scalar(
        &c,
        "SELECT id FROM library_move_incarnations WHERE media_type='tv' AND owner_id=1",
    )
    .await;

    // Admit a journal row in `admitted`, then cancel it BEFORE any file effect.
    let cancelled_id = Uuid::new_v4().to_string();
    let batch_id = Uuid::new_v4().to_string();
    let snap =
        json!({"file_ids":[10],"files":[[10, ep_file.to_str().unwrap()]],"tag_ids":[]}).to_string();
    c.execute(
        "INSERT INTO library_removals(id,batch_id,media_type,owner_id,external_id,owner_incarnation,owner_title,owner_year,owner_path,owner_dir_identity_json,recycle_bin_revision,recycle_bin_path,requested_mode,file_deletion_mode,add_import_exclusion,snapshot_json,state,created_at,updated_at)
         VALUES(?1,?2,'tv',1,4001,?3,'CancelShow',2024,?4,NULL,1,NULL,'delete_files','permanent',1,?5,'admitted',10,10)",
        params![
            cancelled_id.as_str(),
            batch_id.as_str(),
            inc,
            show_dir.to_str().unwrap(),
            snap,
        ],
    )
    .await
    .unwrap();
    c.execute(
        "UPDATE library_removals SET state='cancelled',updated_at=11,completed_at=11 WHERE id=? AND state='admitted'",
        params![cancelled_id.as_str()],
    )
    .await
    .unwrap();

    // Start command worker: cancelled journal entry must NOT remove owner or files.
    let (_routes, refresh) = providers::router_with_refresh(db.clone(), None);
    let runtime = commands::start_driven(db.clone(), refresh).await.unwrap();
    let _ = runtime.step().await.unwrap();
    assert_eq!(
        scalar(&c, "SELECT count(*) FROM series WHERE id=1").await,
        1
    );
    assert_eq!(std::fs::read(&ep_file).unwrap(), b"cancel-bytes");
    assert_eq!(
        scalar(&c, "SELECT count(*) FROM import_list_exclusions").await,
        0
    );

    // Now perform the real removal via HTTP, and replay it -> 404 with no duplicate effects!
    let app = App::start(db.clone()).await;
    let (status, body) = app
        .delete("/sonarr/api/v3/series/1?deleteFiles=true&addImportListExclusion=true")
        .await;
    assert_eq!(status, 200, "{body}");
    assert!(!ep_file.exists());
    assert_eq!(
        scalar(&c, "SELECT count(*) FROM series WHERE id=1").await,
        0
    );
    assert_eq!(
        scalar(&c, "SELECT count(*) FROM import_list_exclusions").await,
        1
    );
    assert_eq!(
        scalar(
            &c,
            "SELECT count(*) FROM notification_events WHERE kind='delete'"
        )
        .await,
        1
    );

    // Duplicate replay via single & bulk endpoints returns 404 and changes nothing.
    let (replay_status, _) = app
        .delete("/sonarr/api/v3/series/1?deleteFiles=true&addImportListExclusion=true")
        .await;
    assert_eq!(replay_status, 404);
    let (bulk_replay, _) = app
        .delete_json(
            "/api/v1/tv/series/bulk",
            json!({"ids":[1],"delete_files":false}),
        )
        .await;
    assert_eq!(bulk_replay, 404);

    // Extra worker recovery step is a no-op.
    let _ = runtime.step().await.unwrap();
    assert_eq!(
        scalar(&c, "SELECT count(*) FROM import_list_exclusions").await,
        1
    );
    assert_eq!(
        scalar(
            &c,
            "SELECT count(*) FROM notification_events WHERE kind='delete'"
        )
        .await,
        1
    );

    app.stop().await;
    drop(runtime);
}
