//! Companion-app V3 write round-trip regression tests for issue #894 covering
//! LunaSea / nzb360 manualimport, interactive release wait/grab, history/failed,
//! and Sonarr tagExisting sync behavior across both `/sonarr` and `/radarr`.
use axum::{Router, http::StatusCode, routing::any};
use hrrdarr::{
    api::MediaDomain,
    db::{Database, Error},
    import_lists,
    notifications::{dispatcher::Dispatcher, transport::Transport},
    providers::{self as native_providers, CredentialKey},
    v3,
};
use reqwest::Client;
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

struct Sandbox(PathBuf);
impl Drop for Sandbox {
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

async fn start_server(router: Router) -> Result<(String, Server), Error> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let handle = tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });
    Ok((format!("http://{addr}"), Server(handle)))
}

async fn send_json(
    req: reqwest::RequestBuilder,
    body: Option<Value>,
    expected: u16,
) -> Result<Value, Error> {
    let req = if let Some(payload) = body {
        req.header("content-type", "application/json")
            .body(payload.to_string())
    } else {
        req
    };
    let reply = req.send().await?;
    let status = reply.status().as_u16();
    let text = reply.text().await?;
    assert_eq!(status, expected, "unexpected status {status}: {text}");
    if text.is_empty() {
        return Ok(Value::Null);
    }
    Ok(serde_json::from_str(&text)?)
}

async fn build_harness(
    dir: &Path,
) -> Result<(Arc<Database>, Arc<CredentialKey>, String, Server, Client), Error> {
    let db = Arc::new(Database::open_local(dir.join("instance.db")).await?);
    let key = Arc::new(CredentialKey::from_hex(&"5b".repeat(32)).unwrap());
    let (_, refresh) = native_providers::router_with_refresh(db.clone(), Some(key.clone()));
    let transport = Transport::new().unwrap();
    let dispatcher = Arc::new(Dispatcher::new(db.clone(), Some(key.clone()), transport));
    let app = Router::new()
        .merge(hrrdarr::history::router(db.clone()))
        .nest("/sonarr", v3::router(db.clone(), MediaDomain::Tv))
        .nest("/radarr", v3::router(db.clone(), MediaDomain::Movies))
        .layer(axum::Extension(refresh))
        .layer(axum::Extension(dispatcher));
    let (base, server) = start_server(app).await?;
    let client = Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(15))
        .build()?;
    Ok((db, key, base, server, client))
}

#[tokio::test]
async fn sonarr_lunasea_manualimport_release_and_history_failed() -> Result<(), Error> {
    exercise_lunasea_flows(true).await
}

#[tokio::test]
async fn radarr_lunasea_manualimport_release_and_history_failed() -> Result<(), Error> {
    exercise_lunasea_flows(false).await
}

async fn seed_activity_fixture(db: &Database, tv: bool, domain: &str) -> Result<String, Error> {
    let c = db.connect().await?;
    c.execute_batch(
        "INSERT INTO series(id,tvdb_id,title,path) VALUES(1,501,'Signal','/tv/Signal');
         INSERT INTO seasons(series_id,number,monitored) VALUES(1,1,1);
         INSERT INTO episodes(id,series_id,season,number,title) VALUES(1,1,1,1,'Pilot');
         INSERT INTO movie_metadata(id,tmdb_id,title,year) VALUES(1,601,'Signal Film',2024);
         INSERT INTO movies(id,metadata_id,path) VALUES(1,1,'/movies/Signal');
         INSERT INTO providers(id,implementation,name,enabled,priority,revision,settings_version,endpoint)
           VALUES('00000000-0000-4000-8000-000000000011','torznab','Idx',1,1,1,1,'http://127.0.0.1:1/'),
                 ('00000000-0000-4000-8000-000000000012','qbittorrent','Qbt',1,1,1,1,'http://127.0.0.1:2/');
         INSERT INTO provider_scopes(provider_id,implementation,media_type,categories,anime_categories,anime_standard_format_search,remove_year)
           VALUES('00000000-0000-4000-8000-000000000011','torznab','tv','[5030]','[]',0,NULL),
                 ('00000000-0000-4000-8000-000000000011','torznab','movies','[2030]','[]',NULL,0);
         INSERT INTO provider_scopes(provider_id,implementation,media_type,category,recent_priority,older_priority,initial_state,content_layout,sequential_order,first_last_first,add_tags)
           VALUES('00000000-0000-4000-8000-000000000012','qbittorrent','tv','tv',0,1,'started','default',0,0,0),
                 ('00000000-0000-4000-8000-000000000012','qbittorrent','movies','movies',0,1,'started','default',0,0,0);",
    )
    .await?;
    let cand_id = "00000000-0000-4000-8000-0000000000aa";
    let hash = "1111111111111111111111111111111111111111";
    let cmd_id = "00000000-0000-4000-8000-0000000000bb";
    c.execute(
        "INSERT INTO rss_commands(id,name,media_type,priority,status,next_attempt_at,created_at,indexer_id,indexer_revision,client_id,client_revision)
         VALUES(?1,'rss_sync',?2,0,'queued',1000,1000,'00000000-0000-4000-8000-000000000011',1,'00000000-0000-4000-8000-000000000012',1)",
        libsql::params![cmd_id, domain],
    )
    .await?;
    let (series_id, movie_id, title) = if tv {
        (Some(1_i64), None, "Signal.S01E01.1080p.WEB-DL")
    } else {
        (None, Some(1_i64), "Signal.Film.2024.1080p.WEB-DL")
    };
    c.execute(
        "INSERT INTO rss_candidates(id,command_id,media_type,indexer_id,indexer_revision,client_id,client_revision,fingerprint,title,private_payload,series_id,movie_id,status,decision_reasons_json,not_before,created_at,updated_at)
         VALUES(?1,?2,?3,'00000000-0000-4000-8000-000000000011',1,'00000000-0000-4000-8000-000000000012',1,printf('%064x',77),?4,zeroblob(29),?5,?6,'pending','[]',unixepoch()+86400,1000,1000)",
        libsql::params![cand_id, cmd_id, domain, title, series_id, movie_id],
    )
    .await?;
    if tv {
        c.execute(
            "INSERT INTO rss_candidate_episodes(candidate_id,series_id,episode_id) VALUES(?1,1,1)",
            [cand_id],
        )
        .await?;
    }
    let target_json = if tv {
        r#"{"media_type":"episode","id":1}"#
    } else {
        r#"{"media_type":"movie","id":1}"#
    };
    c.execute_batch(&format!(
        "UPDATE rss_candidates SET status='prepared',not_before=NULL,
           submission_identity_json=json_object('version',1,'target',json('{target_json}'),
             'hashes',json_array('{hash}'),'settings_fingerprint',printf('%064x',1),'payload_sha256',fingerprint)
         WHERE id='{cand_id}';
         INSERT INTO rss_hash_claims(client_id,hash,candidate_id) VALUES('00000000-0000-4000-8000-000000000012','{hash}','{cand_id}');
         UPDATE rss_candidates SET status='submitting',private_payload=NULL WHERE id='{cand_id}';
         UPDATE rss_candidates SET status='observed',observed_hash='{hash}' WHERE id='{cand_id}';"
    ))
    .await?;
    Ok(title.to_owned())
}

async fn exercise_lunasea_flows(tv: bool) -> Result<(), Error> {
    let dir = Sandbox(std::env::temp_dir().join(format!("v3-lunasea-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir(&dir.0)?;
    let (db, _key, base, _server, client) = build_harness(&dir.0).await?;
    let (mount, domain, app_label) = if tv {
        ("sonarr", "tv", "sonarr")
    } else {
        ("radarr", "movies", "radarr")
    };
    let api = format!("{base}/{mount}/api/v3");
    let incoming = dir.0.join("incoming");
    std::fs::create_dir(&incoming)?;
    let sample_file = incoming.join("unmatched-file.mkv");
    std::fs::write(&sample_file, b"sample-video")?;
    let title = seed_activity_fixture(&db, tv, domain).await?;

    // 1. POST /api/v3/manualimport round-tripping episodeIds, customFormatScore,
    //    episodeFileId, and movieFileId.
    let mut payload = json!({
        "path": sample_file.to_str().unwrap(),
        "customFormatScore": 42,
        "episodeFileId": 0,
        "movieFileId": 0
    });
    if tv {
        payload["episodeIds"] = json!([1]);
    } else {
        payload["movieId"] = json!(1);
    }
    let reprocessed = send_json(
        client.post(format!("{api}/manualimport")),
        Some(json!([payload])),
        200,
    )
    .await?;
    assert_eq!(reprocessed[0]["rejections"], json!([]));

    // 2. Slow GET /api/v3/release without Prefer: respond-async must NOT return
    //    misleading empty 202 []; it returns 503 with Retry-After.
    let query = if tv { "episodeId=1" } else { "movieId=1" };
    let slow = client
        .get(format!("{api}/release?{query}"))
        .header("prefer", "wait=1")
        .send()
        .await?;
    assert_eq!(slow.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert!(slow.headers().contains_key("retry-after"));
    let async_resp = client
        .get(format!("{api}/release?{query}"))
        .header("prefer", "respond-async")
        .send()
        .await?;
    assert_eq!(async_resp.status(), StatusCode::ACCEPTED);
    assert_eq!(async_resp.text().await?, "[]");

    // 3. POST /api/v3/history/failed/{id} on a native grabbed receipt AFTER it has
    //    left the live download client (no download_refresh_snapshots row exists).
    let history = send_json(client.get(format!("{api}/history")), None, 200).await?;
    let grab = history["records"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["eventType"] == "grabbed")
        .unwrap();
    let grab_id = grab["id"].as_i64().unwrap();
    send_json(
        client.post(format!("{api}/history/failed/{grab_id}")),
        None,
        200,
    )
    .await?;
    send_json(
        client.post(format!("{api}/history/failed/{grab_id}")),
        None,
        409,
    )
    .await?;
    let after_hist = send_json(client.get(format!("{api}/history")), None, 200).await?;
    assert!(
        after_hist["records"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["eventType"] == "downloadFailed")
    );
    let blocklist = send_json(client.get(format!("{api}/blocklist")), None, 200).await?;
    assert_eq!(blocklist["totalRecords"], 1);
    assert_eq!(blocklist["records"][0]["sourceTitle"], title);

    // 4. POST /api/v3/history/failed/{id} on a snapshot-imported grabbed history record
    //    (while non-grabbed snapshot events still return 404).
    let c = db.connect().await?;
    let fp = "a".repeat(64);
    let hist_media = if tv { "episode" } else { "movie" };
    let (ep_id, mv_id) = if tv {
        (Some(1_i64), None)
    } else {
        (None, Some(1_i64))
    };
    c.execute(
        "INSERT INTO snapshot_imports(application,fingerprint,schema_version,imported_at)
         VALUES(?1,?2,1,'2026-01-01 00:00:00')",
        libsql::params![app_label, fp.as_str()],
    )
    .await?;
    c.execute(
        "INSERT INTO snapshot_history_events(application,fingerprint,source_id,media_type,episode_id,movie_id,occurred_at,event_type,source_event_type,source_title,download_id)
         VALUES(?1,?2,10,?3,?4,?5,'2026-01-02 00:00:00','grabbed',1,'Snapshot.Grab.1080p.WEB-DL','SNAPHASH123'),
               (?1,?2,11,?3,?4,?5,'2026-01-03 00:00:00','download_folder_imported',3,'Snapshot.Import.1080p.WEB-DL','SNAPHASH123')",
        libsql::params![app_label, fp.as_str(), hist_media, ep_id, mv_id],
    )
    .await?;
    let all_hist = send_json(client.get(format!("{api}/history")), None, 200).await?;
    let snap_grab = all_hist["records"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["sourceTitle"] == "Snapshot.Grab.1080p.WEB-DL")
        .unwrap();
    let snap_import = all_hist["records"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["sourceTitle"] == "Snapshot.Import.1080p.WEB-DL")
        .unwrap();
    // Issued IDs must remain actionable when newer grabs move them past the old scan cap.
    c.execute(
        "WITH RECURSIVE ids(n) AS (SELECT 12 UNION ALL SELECT n+1 FROM ids WHERE n<4110)
         INSERT INTO snapshot_history_events(application,fingerprint,source_id,media_type,episode_id,movie_id,occurred_at,event_type,source_event_type,source_title)
         SELECT ?1,?2,n,?3,?4,?5,'2026-01-04 00:00:00','grabbed',1,'Later' FROM ids",
        libsql::params![app_label, fp.as_str(), hist_media, ep_id, mv_id],
    )
    .await?;
    send_json(
        client.post(format!("{api}/history/failed/{}", snap_import["id"])),
        None,
        404,
    )
    .await?;
    send_json(
        client.post(format!("{api}/history/failed/{}", snap_grab["id"])),
        None,
        200,
    )
    .await?;
    send_json(
        client.post(format!("{api}/history/failed/{}", snap_grab["id"])),
        None,
        409,
    )
    .await?;
    let bl_after = send_json(client.get(format!("{api}/blocklist")), None, 200).await?;
    assert_eq!(bl_after["totalRecords"], 2);
    let snap_bl = bl_after["records"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["sourceTitle"] == "Snapshot.Grab.1080p.WEB-DL")
        .unwrap();
    send_json(
        client.delete(format!("{api}/blocklist/{}", snap_bl["id"])),
        None,
        200,
    )
    .await?;
    assert_eq!(
        send_json(client.get(format!("{api}/blocklist")), None, 200).await?["totalRecords"],
        1
    );

    // Clearing the blocklist must not hide the V3 failure while its target exists.
    let before_removal = send_json(
        client.get(format!("{api}/history?downloadId=SNAPHASH123")),
        None,
        200,
    )
    .await?;
    assert!(
        before_removal["records"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| {
                row["eventType"] == "downloadFailed"
                    && row["sourceTitle"] == "Snapshot.Grab.1080p.WEB-DL"
            })
    );

    // 5. Removing the title retains snapshot_history_failures so downloadFailed history survives.
    if tv {
        c.execute("DELETE FROM episodes WHERE id=1", ()).await?;
        c.execute("DELETE FROM seasons WHERE series_id=1", ())
            .await?;
        c.execute("DELETE FROM series WHERE id=1", ()).await?;
    } else {
        c.execute("DELETE FROM movies WHERE id=1", ()).await?;
    }
    let kept: i64 = c
        .query("SELECT count(*) FROM snapshot_history_failures", ())
        .await?
        .next()
        .await?
        .unwrap()
        .get(0)?;
    assert_eq!(
        kept, 1,
        "snapshot failure history must outlive title deletion"
    );
    // Retaining a historical event must not allow re-blocklisting a removed title.
    send_json(
        client.post(format!("{api}/history/failed/{}", snap_grab["id"])),
        None,
        404,
    )
    .await?;
    // V3 filters out removed titles. Native history retains the failure independently
    // of both library membership and blocklist eligibility.
    let hidden = send_json(
        client.get(format!("{api}/history?downloadId=SNAPHASH123")),
        None,
        200,
    )
    .await?;
    assert_eq!(hidden["totalRecords"], 0);
    let retained = send_json(
        client.get(format!(
            "{base}/api/v1/history?media_type={domain}&origin=native_failure"
        )),
        None,
        200,
    )
    .await?;
    assert!(
        retained["items"].as_array().unwrap().iter().any(|row| {
            row["origin"] == "native_failure"
                && row["hash"] == "SNAPHASH123"
                && row["title"] == "Snapshot.Grab.1080p.WEB-DL"
                && row["failed_at"].is_string()
        }),
        "{retained}"
    );
    Ok(())
}

#[tokio::test]
async fn sonarr_tag_existing_add_and_sync_apply_to_existing_series() -> Result<(), Error> {
    let dir =
        Sandbox(std::env::temp_dir().join(format!("v3-tag-existing-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir(&dir.0)?;
    let (db, key, _base, _server, _client) = build_harness(&dir.0).await?;
    let c = db.connect().await?;
    let root = dir.0.join("tv");
    std::fs::create_dir(&root)?;
    c.execute_batch(&format!(
        "INSERT INTO quality_profiles(id,media_type,name) VALUES(1,'tv','HD');
         INSERT INTO root_folders(id,media_type,path) VALUES(1,'tv','{}');
         INSERT INTO tags(id,media_type,label) VALUES(10,'tv','from-list');
         INSERT INTO series(id,tvdb_id,title,path) VALUES(1,111,'In List','/tv/InList'),(2,222,'Left List','/tv/LeftList');
         INSERT INTO series_tags(series_id,tag_id) VALUES(2,10);",
        root.to_str().unwrap()
    ))
    .await?;
    let (feed_base, _feed_server) = start_server(Router::new().fallback(any(|| async {
        axum::Json(json!([{"tvdbId": 111, "title": "In List"}]))
    })))
    .await?;
    let store = Arc::new(import_lists::store::Store {
        db: db.clone(),
        key: Some(key),
    });
    let list_input: import_lists::model::ImportListInput = serde_json::from_value(json!({
        "name": "Sync Tags",
        "implementation": "custom",
        "media_type": "tv",
        "enabled": true,
        "enable_automatic_add": true,
        "quality_profile_id": 1,
        "root_folder_id": 1,
        "tag_ids": [10],
        "tag_existing": "add",
        "settings": {"url": feed_base}
    }))?;
    let list = store.create(&list_input).await.unwrap();
    let sync = import_lists::sync::Engine::new(
        store.clone(),
        Arc::new(Transport::new().unwrap()),
        Arc::new(
            hrrdarr::metadata::MetadataClient::with_origins(
                &format!("{feed_base}/"),
                &format!("{feed_base}/"),
            )
            .unwrap(),
        ),
    );
    sync.enqueue(&list.id.to_string(), "manual").await.unwrap();
    sync.drain().await.unwrap();

    let mut rows = c
        .query(
            "SELECT series_id FROM series_tags WHERE tag_id=10 ORDER BY series_id",
            (),
        )
        .await?;
    let mut tagged = Vec::new();
    while let Some(row) = rows.next().await? {
        tagged.push(row.get::<i64>(0)?);
    }
    assert_eq!(
        tagged,
        vec![1, 2],
        "add mode tags existing matched series without pruning"
    );

    // Switch to sync mode: absent series 2 loses the list tag while present series 1 keeps it.
    let mut sync_input = list_input;
    sync_input.revision = Some(list.revision);
    sync_input.tag_existing = Some(import_lists::model::TagExisting::Sync);
    store
        .update(&list.id.to_string(), &sync_input)
        .await
        .unwrap();
    sync.enqueue(&list.id.to_string(), "manual").await.unwrap();
    sync.drain().await.unwrap();

    let mut rows = c
        .query(
            "SELECT series_id FROM series_tags WHERE tag_id=10 ORDER BY series_id",
            (),
        )
        .await?;
    let mut tagged = Vec::new();
    while let Some(row) = rows.next().await? {
        tagged.push(row.get::<i64>(0)?);
    }
    assert_eq!(
        tagged,
        vec![1],
        "sync mode removes tag from series absent from feed"
    );

    // Cached `added` item also receives newly added list tags under tagExisting='add'/'sync'.
    c.execute_batch(
        "INSERT INTO tags(id,media_type,label) VALUES(11,'tv','new-tag');
         UPDATE import_list_items SET state='added' WHERE list_id=(SELECT id FROM import_lists LIMIT 1) AND library_id=1;",
    )
    .await?;
    let latest = store.get(&list.id.to_string()).await.unwrap();
    let mut updated_tags = sync_input.clone();
    updated_tags.revision = Some(latest.revision);
    updated_tags.tag_existing = Some(import_lists::model::TagExisting::Add);
    updated_tags.tag_ids = vec![10, 11];
    store
        .update(&list.id.to_string(), &updated_tags)
        .await
        .unwrap();
    sync.enqueue(&list.id.to_string(), "manual").await.unwrap();
    sync.drain().await.unwrap();
    let got_new_tag: i64 = c
        .query(
            "SELECT count(*) FROM series_tags WHERE series_id=1 AND tag_id=11",
            (),
        )
        .await?
        .next()
        .await?
        .unwrap()
        .get(0)?;
    assert_eq!(
        got_new_tag, 1,
        "cached added series must receive updated list tags"
    );

    // Unresolved feed entry must prevent sync mode from pruning existing series tags.
    let (partial_feed, _partial_srv) = start_server(Router::new().fallback(any(|| async {
        axum::Json(json!([{"title": "Unresolved Only"}]))
    })))
    .await?;
    let latest = store.get(&list.id.to_string()).await.unwrap();
    let mut partial_sync = updated_tags.clone();
    partial_sync.revision = Some(latest.revision);
    partial_sync.tag_existing = Some(import_lists::model::TagExisting::Sync);
    partial_sync.settings.insert(
        "url".into(),
        import_lists::model::SettingValue::Text(partial_feed),
    );
    store
        .update(&list.id.to_string(), &partial_sync)
        .await
        .unwrap();
    sync.enqueue(&list.id.to_string(), "manual").await.unwrap();
    sync.drain().await.unwrap();
    let kept_on_unresolved: i64 = c
        .query(
            "SELECT count(*) FROM series_tags WHERE series_id=1 AND tag_id=11",
            (),
        )
        .await?
        .next()
        .await?
        .unwrap()
        .get(0)?;
    assert_eq!(
        kept_on_unresolved, 1,
        "unresolved snapshot members must not trigger destructive tag pruning"
    );

    // An error on the second tag must roll back the first and settle the item as failed.
    c.execute_batch(
        "DELETE FROM series_tags WHERE series_id=1;
         CREATE TRIGGER reject_second_tag BEFORE INSERT ON series_tags
         WHEN NEW.series_id=1 AND NEW.tag_id=11
         BEGIN SELECT RAISE(ABORT,'injected tag failure'); END;",
    )
    .await?;
    updated_tags.revision = Some(store.get(&list.id.to_string()).await.unwrap().revision);
    store
        .update(&list.id.to_string(), &updated_tags)
        .await
        .unwrap();
    sync.enqueue(&list.id.to_string(), "manual").await.unwrap();
    sync.drain().await.unwrap();
    let failed = c
        .query(
            "SELECT state,error_code,(SELECT count(*) FROM series_tags WHERE series_id=1)
         FROM import_list_items WHERE tvdb_id=111",
            (),
        )
        .await?
        .next()
        .await?
        .unwrap();
    assert_eq!(failed.get::<String>(0)?, "failed");
    assert_eq!(failed.get::<String>(1)?, "storage_unavailable");
    assert_eq!(failed.get::<i64>(2)?, 0);
    Ok(())
}
