//! Separate scoped API fixtures for singleton reads and schedule/backup projections.
use super::*;

#[tokio::test]
async fn sonarr_settings_tasks_and_backup_inventory() -> Result<(), Error> {
    access(true).await
}
#[tokio::test]
async fn radarr_settings_tasks_and_backup_inventory() -> Result<(), Error> {
    access(false).await
}

async fn access(tv: bool) -> Result<(), Error> {
    let sandbox = Sandbox(std::env::temp_dir().join(format!("v3-system-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir(&sandbox.0)?;
    let db = Arc::new(Database::open_local(sandbox.0.join("instance.db")).await?);
    let connection = db.connect().await?;
    let router = Router::new()
        .nest("/sonarr", v3::router(db.clone(), MediaDomain::Tv))
        .nest("/radarr", v3::router(db.clone(), MediaDomain::Movies));
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let (name, domain, other) = if tv {
        ("sonarr", "tv", "radarr")
    } else {
        ("radarr", "movies", "sonarr")
    };
    let api = format!("http://{}/{name}/api/v3", socket.local_addr()?);
    let peer = format!("http://{}/{other}/api/v3", socket.local_addr()?);
    let _server = Listener(tokio::spawn(async move {
        axum::serve(socket, router).await.unwrap()
    }));
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(20))
        .build()?;

    let localization = response(&client, &format!("{api}/localization"), 200).await;
    assert_eq!(localization["strings"]["Library"], "Library");
    assert_eq!(
        response(&client, &format!("{api}/localization/language"), 200).await,
        json!({"identifier":"en"})
    );
    let legacy = format!("{api}/languageprofile");
    if tv {
        assert_eq!(
            response(&client, &format!("{api}/localization/1"), 200).await,
            localization
        );
        let initial = response(&client, &legacy, 200).await;
        assert_eq!(initial[0]["cutoff"], json!({"id":1,"name":"English"}));
        assert_eq!(initial[0]["name"], "Deprecated");
        for suffix in ["1", "schema"] {
            assert_eq!(
                response(&client, &format!("{legacy}/{suffix}"), 200).await,
                initial[0]
            );
        }
        let detail = format!("{legacy}/1");
        let mut changed = initial[0].clone();
        changed["name"] = json!("Does not persist");
        for request in [client.post(&legacy), client.put(&detail)] {
            let echo = request
                .header("content-type", "application/json")
                .body(changed.to_string())
                .send()
                .await?;
            assert_eq!(echo.status(), 202);
            assert_eq!(serde_json::from_str::<Value>(&echo.text().await?)?, changed);
        }
        assert_eq!(client.delete(&detail).send().await?.status(), 200);
        assert_eq!(response(&client, &legacy, 200).await, initial);
    } else {
        for route in [legacy, format!("{api}/localization/1")] {
            assert_eq!(client.get(route).send().await?.status(), 404);
        }
    }
    connection.execute_batch("UPDATE import_policies SET minimum_free_space_mib=321,download_client_working_folders='SeriesWork',revision=revision+1 WHERE media_type='tv'; UPDATE import_policies SET minimum_free_space_mib=456,download_client_working_folders='FilmWork',revision=revision+1 WHERE media_type='movies';").await?;
    for section in [
        "downloadclient",
        "mediamanagement",
        "indexer",
        "importlist",
        "ui",
        "host",
    ] {
        let route = format!("{api}/config/{section}");
        let item = response(&client, &route, 200).await;
        assert_eq!(item["id"], 1);
        assert_eq!(response(&client, &format!("{route}/1"), 200).await, item);
        config::round_trip(&client, &route, section, tv, &item).await;
        response(&client, &format!("{route}?media_type=tv"), 400).await;
        // A client read must never grant list cleanup or relax host restrictions.
        if matches!(section, "host" | "importlist") {
            let r = client
                .put(format!("{route}/1"))
                .header("content-type", "application/json")
                .body(json!({"listSyncLevel":"remove","bindAddress":"*"}).to_string())
                .send()
                .await?;
            // Host policy also needs an installed operator. This router has none.
            assert_eq!(r.status(), if section == "host" { 403 } else { 400 });
            assert_eq!(response(&client, &route, 200).await, item);
        }
        match section {
            "downloadclient" => {
                assert_eq!(
                    item["downloadClientWorkingFolders"],
                    if tv { "SeriesWork" } else { "FilmWork" }
                );
                assert_eq!(item["enableCompletedDownloadHandling"], true);
            }
            "mediamanagement" => {
                assert_eq!(
                    item["minimumFreeSpaceWhenImporting"],
                    if tv { 321 } else { 456 }
                );
                assert_eq!(item["downloadPropersAndRepacks"], "preferAndUpgrade");
            }
            // Nothing is scheduled yet, and RSS is not turned off: this is what the first indexer gets.
            "indexer" => assert_eq!(item["rssSyncInterval"], if tv { 15 } else { 30 }),
            "importlist" => assert_eq!(item["listSyncLevel"], "disabled"),
            "ui" => assert_eq!(item["uiLanguage"], 1),
            "host" => {
                assert_eq!(item["urlBase"], format!("/{name}"));
                for secret in [
                    "apiKey",
                    "username",
                    "password",
                    "proxyPassword",
                    "sslCertPassword",
                    "backupFolder",
                ] {
                    // Reference host keys are present, but never disclose local values.
                    assert_eq!(item[secret], "");
                }
            }
            _ => unreachable!(),
        }
    }
    let route = format!("{api}/config/naming");
    let naming = response(&client, &route, 200).await;
    assert_eq!(naming, response(&client, &format!("{route}/1"), 200).await);
    let (key, template, example, expected, foreign_query) = if tv {
        (
            "standardEpisodeFormat",
            "{Series Title} - S{season:00}E{episode:00}",
            "singleEpisodeExample",
            "Halcyon Vale - S03E07",
            "standardMovieFormat",
        )
    } else {
        (
            "standardMovieFormat",
            "{Movie Title} ({Release Year})",
            "movieExample",
            "The Wandering Harbor (2023)",
            "standardEpisodeFormat",
        )
    };
    assert_eq!(
        naming["colonReplacementFormat"],
        if tv { json!(4) } else { json!("smart") }
    );
    // TV formats have defaults; the movie format starts empty.
    assert!(naming[key].is_string() == tv && naming.get(foreign_query).is_none());
    let mut url = reqwest::Url::parse(&format!("{route}/examples"))?;
    url.query_pairs_mut().append_pair(key, template);
    let rendered = response(&client, url.as_str(), 200).await;
    assert_eq!(rendered[example], expected);
    url.query_pairs_mut().append_pair(foreign_query, "invalid");
    // The reference ignores parameters it does not declare, and clients depend on that.
    assert_eq!(response(&client, url.as_str(), 200).await, rendered);
    // Preview renders a draft only. The stored naming policy stays as it was.
    assert_eq!(response(&client, &route, 200).await, naming);
    connection
        .execute_batch(
            "INSERT INTO tags(id,media_type,label) VALUES(11,'tv','show'),(12,'movies','film')",
        )
        .await?;
    settings_writes(&client, &api, key, template, foreign_query, &peer, tv).await?;
    use hrrdarr::backup::{self, BackupLimits, BackupType};
    connection
        .execute(
            "UPDATE backup_settings SET interval_days=2,next_backup_at=172800 WHERE id=1",
            (),
        )
        .await?;
    for (media, seconds) in [("tv", 123_i64), ("movies", 600_i64)] {
        let provider = uuid::Uuid::new_v4().to_string();
        connection.execute("INSERT INTO providers(id,implementation,name,enabled,priority,revision,settings_version,endpoint)VALUES(?,'qbittorrent',?,1,1,1,1,'http://127.0.0.1:9')",libsql::params![provider.clone(),media]).await?;
        connection.execute("INSERT INTO provider_scopes(provider_id,implementation,media_type,category,recent_priority,older_priority,initial_state,content_layout,sequential_order,first_last_first,add_tags)VALUES(?,'qbittorrent',?,?,0,0,'started','default',0,0,0)",libsql::params![provider.clone(),media,media]).await?;
        connection.execute("INSERT INTO download_refresh_schedules(provider_id,media_type,provider_revision,enabled,interval_seconds,next_run_at,intent,requested_enabled)VALUES(?,?,1,1,?,100,'explicit',1)",libsql::params![provider,media,seconds]).await?;
    }
    let command = uuid::Uuid::new_v4().to_string();
    connection.execute("INSERT INTO commands(id,provider_id,media_type,provider_revision,next_attempt_at,created_at,origin)
        SELECT ?,provider_id,media_type,provider_revision,10,10,'automatic' FROM download_refresh_schedules WHERE media_type=?",
        libsql::params![command.as_str(),domain]).await?;
    connection
        .execute(
            "UPDATE commands SET status='running',attempts=1,started_at=20 WHERE id=?",
            [command.as_str()],
        )
        .await?;
    connection
        .execute(
            "UPDATE commands SET status='succeeded',completed_at=25 WHERE id=?",
            [command.as_str()],
        )
        .await?;
    let tasks = response(&client, &format!("{api}/system/task"), 200).await;
    // Reasoning: GET /api/v3/system/task now projects all 12/12 Sonarr and 12/12 Radarr scheduled
    // tasks. In this baseline fixture (before recycle bin, import list, RSS, or scene mapping are
    // configured), the 5 always-scheduled maintenance/health/update tasks plus Movie
    // RefreshCollections appear alongside Backup, RefreshSeries/RefreshMovie, and
    // RefreshMonitoredDownloads (8 on Sonarr, 9 on Radarr).
    assert_eq!(tasks.as_array().unwrap().len(), if tv { 8 } else { 9 });
    // Only TV should expose this opt-in job, even when the databases are shared.
    connection
        .execute_batch(
            "INSERT INTO series(id,tvdb_id,title,path) VALUES(771,12345,'Scene fixture','/scene');
        INSERT INTO library_settings(media_type,series_id,use_scene_numbering) VALUES('tv',771,1);",
        )
        .await?;
    // Disabled revisions remain durable without creating a scheduled task.
    let disabled = response(&client, &format!("{api}/system/task"), 200).await;
    assert_eq!(disabled, tasks);
    connection
        .execute_batch(
            "INSERT OR REPLACE INTO scene_refresh_schedules(series_id,tvdb_id,revision,next_run_at)
        VALUES(771,12345,'4ba34021-51dc-4b0b-88ad-938b28dcd718',10800);",
        )
        .await?;
    let enabled = response(&client, &format!("{api}/system/task"), 200).await;
    let scene = enabled
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["taskName"] == "UpdateSceneMapping");
    if tv {
        let scene = scene.unwrap();
        assert_eq!(scene["interval"], 180);
        assert_eq!(scene["nextExecution"], "1970-01-01T03:00:00Z");
    } else {
        assert!(scene.is_none());
    }
    connection
        .execute_batch(
            "DELETE FROM library_settings WHERE series_id=771; DELETE FROM series WHERE id=771;",
        )
        .await?;
    let refresh = tasks
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["taskName"] == if tv { "RefreshSeries" } else { "RefreshMovie" })
        .unwrap();
    assert_eq!(refresh["interval"], if tv { 720 } else { 1440 });
    assert!(refresh["nextExecution"].is_string());
    let refresh_id = refresh["id"].as_i64().unwrap();
    connection.execute("UPDATE library_refresh_schedules SET run_id=?,started_at=100,upper_id=7 WHERE media_type=?",libsql::params![uuid::Uuid::new_v4().to_string(),domain]).await?;
    let active = response(&client, &format!("{api}/system/task/{refresh_id}"), 200).await;
    assert_eq!(active["lastStartTime"], "1970-01-01T00:01:40Z");
    assert!(active.get("nextExecution").is_none());
    connection.execute("UPDATE library_refresh_schedules SET run_id=NULL,upper_id=NULL,completed_at=240,last_result='succeeded',next_run_at=240+interval_seconds WHERE media_type=?",[domain]).await?;
    let completed = response(&client, &format!("{api}/system/task/{refresh_id}"), 200).await;
    assert_eq!(completed["lastExecution"], "1970-01-01T00:04:00Z");
    assert_eq!(completed["lastDuration"], "00:02:20");
    assert_eq!(
        completed["nextExecution"],
        if tv {
            "1970-01-01T12:04:00Z"
        } else {
            "1970-01-02T00:04:00Z"
        }
    );
    // Reasoning: ApplicationUpdateCheck / ApplicationCheckUpdate now sort ahead of Backup, so
    // identify the Backup task by taskName instead of positional index 0.
    let policy = tasks
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["taskName"] == "Backup")
        .unwrap();
    assert_eq!(policy["taskName"], "Backup");
    assert_eq!(policy["interval"], 2880);
    assert_eq!(policy["nextExecution"], "1970-01-03T00:00:00Z");
    // The new movie task sorts ahead of download polling, so identify the poll by name.
    let poll = tasks
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["taskName"] == "RefreshMonitoredDownloads")
        .unwrap();
    assert_eq!(poll["interval"], if tv { 3 } else { 10 });
    assert_eq!(poll["lastDuration"], "00:00:05");
    assert_eq!(poll["lastExecution"], "1970-01-01T00:00:25Z");
    let task_id = poll["id"].as_i64().unwrap();
    assert_eq!(
        response(&client, &format!("{api}/system/task/{task_id}"), 200).await,
        *poll
    );
    response(&client, &format!("{api}/system/task/999999"), 404).await;
    let recycle_path = sandbox.0.join("recycle");
    std::fs::create_dir(&recycle_path)?;
    connection.execute("UPDATE recycle_bin_settings SET path=?,next_cleanup_at=86400,revision=revision+1 WHERE media_type=?",libsql::params![recycle_path.to_str().unwrap(),domain]).await?;
    let store = hrrdarr::import_lists::store::Store {
        db: db.clone(),
        key: None,
    };
    // Custom lists now have the reference's 6 hour minimum (#121), so the interval is 360, not 90.
    let list=store.create(&serde_json::from_value(json!({
        "name":"Schedule test","implementation":"custom","media_type":domain,"interval_minutes":360,
        "enable_automatic_add":false,"settings":{"url":"http://127.0.0.1:9/private-list"}
    }))?).await.unwrap();
    connection
        .execute(
            "UPDATE import_lists SET last_sync_at=3600 WHERE id=?",
            [list.id.to_string()],
        )
        .await?;
    let expanded = response(&client, &format!("{api}/system/task"), 200).await;
    assert!(!expanded.to_string().contains("private-list"));
    let expanded = expanded.as_array().unwrap();
    let recycle = expanded
        .iter()
        .find(|t| t["taskName"] == "CleanUpRecycleBin")
        .unwrap();
    assert_eq!(recycle["interval"], 1440);
    let sync = expanded
        .iter()
        .find(|t| t["taskName"] == "ImportListSync")
        .unwrap();
    assert_eq!(sync["interval"], 360);
    assert_eq!(sync["lastExecution"], "1970-01-01T01:00:00Z");
    assert_eq!(sync["nextExecution"], "1970-01-01T07:00:00Z");
    // Introducing two new tasks must not shift a previously issued ID.
    assert_eq!(
        response(&client, &format!("{api}/system/task/{task_id}"), 200).await,
        *poll
    );
    // A per-list grant cannot be represented by the singleton level. Omit
    // it only on the owning mount and prove reads cannot change the grant.
    connection.execute("INSERT INTO list_cleanup_policies(list_id,media_type,revision,grant_id,mode,scope) VALUES(?,?,1,?,'log','attributed')",
        libsql::params![list.id.to_string(),domain,uuid::Uuid::new_v4().to_string()]).await?;
    // A retained TV tag is independent of cleanup authority.
    assert_eq!(
        response(&client, &format!("{api}/config/importlist"), 200).await,
        if tv {
            json!({"id":1,"listSyncTag":0})
        } else {
            json!({"id":1})
        }
    );
    assert_eq!(
        client
            .put(format!("{api}/config/importlist/1"))
            .header("content-type", "application/json")
            .body(r#"{"listSyncLevel":"logOnly"}"#)
            .send()
            .await?
            .status(),
        409
    );
    assert_eq!(
        response(&client, &format!("{peer}/config/importlist"), 200).await["listSyncLevel"],
        "disabled"
    );
    let count = connection
        .query(
            "SELECT count(*) FROM list_cleanup_policies WHERE media_type=? AND mode='log'",
            [domain],
        )
        .await?
        .next()
        .await?
        .unwrap();
    assert_eq!(count.get::<i64>(0)?, 1);
    rss_schedules(&db, &client, &api, &peer, tv).await?;

    let published = backup::create_backup(&db, BackupType::Manual, BackupLimits::command()).await?;
    let route = format!("{api}/system/backup");
    let files = response(&client, &route, 200).await;
    assert_eq!(files.as_array().unwrap().len(), 1);
    assert_eq!(files[0]["type"], "manual");
    assert_eq!(files[0]["name"], published.backup.name);
    assert_eq!(files[0]["size"], published.backup.size_bytes);
    assert!(!files.to_string().contains(&published.backup.id));
    // Reasoning: #894 exposes the standard Sonarr/Radarr relative V3 archive download
    // path (`/backup/{type}/{name}`) without revealing host paths or native opaque IDs.
    assert_eq!(
        files[0]["path"],
        format!("/backup/manual/{}", published.backup.name)
    );
    assert_eq!(response(&client, &route, 200).await, files);
    let shared = response(&client, &format!("{peer}/system/backup"), 200).await;
    assert_eq!(shared[0]["name"], files[0]["name"]);
    assert_ne!(shared[0]["id"], files[0]["id"]);
    response(&client, &format!("{peer}/system/task/{task_id}"), 404).await;
    // An unpaged list must explicitly fail rather than misrepresenting a
    // partial inventory as complete. Only generated regular names qualify.
    let folder = sandbox.0.join("Backups/manual");
    for i in 0..1_000 {
        std::fs::write(
            folder.join(format!("hrrdarr_backup_20200101T000000Z_{i:08x}.zip")),
            [],
        )?;
    }
    response(&client, &route, 503).await;
    for endpoint in [
        "system/task",
        "system/backup",
        "localization",
        "localization/language",
        "config/naming/examples",
    ] {
        response(&client, &format!("{api}/{endpoint}?media_type=other"), 400).await;
    }
    Ok(())
}

async fn rss_schedules(
    db: &Database,
    client: &reqwest::Client,
    api: &str,
    peer: &str,
    tv: bool,
) -> Result<(), Error> {
    let c = db.connect().await?;
    let indexer = uuid::Uuid::new_v4().to_string();
    c.execute("INSERT INTO providers(id,implementation,name,enabled,priority,revision,settings_version,endpoint) VALUES(?,'torznab','Indexer',1,1,1,1,'http://127.0.0.1:1/')",[indexer.clone()]).await?;
    for (domain, seconds) in [("tv", 720_i64), ("movies", 600_i64)] {
        c.execute("INSERT INTO provider_scopes(provider_id,implementation,media_type,categories,anime_categories,anime_standard_format_search,remove_year) VALUES(?,'torznab',?,'[5000]','[]',?,?)",libsql::params![indexer.clone(),domain,(domain=="tv").then_some(0),(domain=="movies").then_some(0)]).await?;
        c.execute("INSERT INTO rss_schedules(id,media_type,indexer_id,indexer_revision,client_id,client_revision,interval_seconds,enabled,next_run_at,created_at) SELECT ?,media_type,?,1,provider_id,1,?,1,100,100 FROM download_refresh_schedules WHERE media_type=?",libsql::params![uuid::Uuid::new_v4().to_string(),indexer.clone(),seconds,domain]).await?;
    }
    for (base, minutes) in [
        (api, if tv { 12 } else { 10 }),
        (peer, if tv { 10 } else { 12 }),
    ] {
        assert_eq!(
            response(client, &format!("{base}/config/indexer/1"), 200).await["rssSyncInterval"],
            minutes
        );
        let tasks = response(client, &format!("{base}/system/task"), 200).await;
        let feed = tasks
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["taskName"] == "RssSync")
            .unwrap();
        assert_eq!(feed["interval"], minutes);
        assert!(feed.get("lastExecution").is_none());
    }
    // The first edit affects only this application's active feed. Disabling it cannot grant reactivation.
    let url = format!("{api}/config/indexer/1");
    let other = format!("{peer}/config/indexer/1");
    let mut filter = json!({"minimumAge":20,"maximumSize":6000,"retention":720});
    if !tv {
        filter["allowHardcodedSubs"] = json!(true);
        filter["whitelistedHardcodedSubs"] = json!("KORSUB");
        filter["preferIndexerFlags"] = json!(true);
    }
    let reply = client
        .put(&url)
        .header("content-type", "application/json")
        .body(filter.to_string())
        .send()
        .await?;
    assert_eq!(reply.status(), 200);
    let saved = response(client, &url, 200).await;
    for (key, value) in filter.as_object().unwrap() {
        assert_eq!(&saved[key], value);
    }
    assert_eq!(saved["rssSyncInterval"], if tv { 12 } else { 10 });
    assert_eq!(response(client, &other, 200).await["retention"], 0);
    let invalid = client
        .put(&url)
        .header("content-type", "application/json")
        .body(json!({"minimumAge":-1,"rssSyncInterval":0}).to_string())
        .send()
        .await?;
    assert_eq!(invalid.status(), 400);
    assert_eq!(response(client, &url, 200).await, saved);
    // Reject the interval after the filter update, then prove both changes rolled back.
    let invalid = client
        .put(&url)
        .header("content-type", "application/json")
        .body(json!({"minimumAge":31,"rssSyncInterval":-1}).to_string())
        .send()
        .await?;
    assert_eq!(invalid.status(), 400);
    assert_eq!(response(client, &url, 200).await, saved);
    if !tv {
        for days in [2, -3] {
            let updated = client
                .put(&url)
                .header("content-type", "application/json")
                .body(json!({"availabilityDelay":days}).to_string())
                .send()
                .await?;
            assert_eq!(updated.status(), 200);
            assert_eq!(response(client, &url, 200).await["availabilityDelay"], days);
            // Use a fresh observer after the HTTP writer commits, independent of
            // the caller's earlier diagnostic cursors and their read snapshots.
            let observer = db.connect().await?;
            let row=observer.query("SELECT torrent_delay_minutes,usenet_delay_minutes FROM release_delay_policies WHERE media_type='movies'",()).await?.next().await?.unwrap();
            let expected = if days == 2 { (0, 0) } else { (12, 34) };
            assert_eq!((row.get::<i64>(0)?, row.get::<i64>(1)?), expected);
            if days == 2 {
                drop(row);
                observer.execute("UPDATE release_delay_policies SET torrent_delay_minutes=12,usenet_delay_minutes=34 WHERE media_type='movies'",()).await?;
            }
        }
    }
    // A client that saves what it read changes nothing, also while an edit has a schedule switched off.
    let media = if tv { "tv" } else { "movies" };
    let c = db.connect().await?;
    c.execute("UPDATE rss_schedules SET enabled=0,error_code='provider_changed' WHERE media_type=? AND enabled=1",[media]).await?;
    let read = response(client, &url, 200).await;
    assert_eq!(read["rssSyncInterval"], if tv { 12 } else { 10 });
    let reply = client
        .put(&url)
        .header("content-type", "application/json")
        .body(read.to_string())
        .send()
        .await?;
    assert_eq!(reply.status(), 200);
    assert_eq!(response(client, &url, 200).await, read);
    assert_eq!(c.execute("UPDATE rss_schedules SET enabled=1,error_code=NULL WHERE media_type=? AND error_code='provider_changed'",[media]).await?, 1);
    let chosen: i64 = c
        .query(
            "SELECT count(*) FROM rss_sync_defaults WHERE media_type=?",
            [media],
        )
        .await?
        .next()
        .await?
        .unwrap()
        .get(0)?;
    assert_eq!(chosen, 0);
    for (minutes, status, expected) in [(15, 200, 15), (9, 200, 10), (0, 200, 0), (15, 409, 0)] {
        if minutes == 0 {
            // An edit of the indexer switched its schedule off. The worker would renew it, although
            // the user turns RSS sync off now.
            db.connect().await?.execute("UPDATE rss_schedules SET enabled=0,error_code='provider_changed' WHERE media_type=? AND enabled=1",[if tv{"tv"}else{"movies"}]).await?;
        }
        let reply = client
            .put(&url)
            .header("content-type", "application/json")
            .body(json!({"rssSyncInterval":minutes}).to_string())
            .send()
            .await?;
        assert_eq!(reply.status(), status);
        assert_eq!(
            response(client, &url, 200).await["rssSyncInterval"],
            expected
        );
        assert_eq!(
            response(client, &other, 200).await["rssSyncInterval"],
            if tv { 10 } else { 12 }
        );
    }
    let c = db.connect().await?;
    let renewable: i64 = c
        .query(
            "SELECT count(*) FROM rss_schedules WHERE media_type=? AND error_code='provider_changed'",
            [if tv { "tv" } else { "movies" }],
        )
        .await?
        .next()
        .await?
        .unwrap()
        .get(0)?;
    assert_eq!(renewable, 0);
    Ok(())
}

async fn settings_writes(
    client: &reqwest::Client,
    api: &str,
    key: &str,
    template: &str,
    foreign: &str,
    other: &str,
    tv: bool,
) -> Result<(), Error> {
    async fn put(client: &reqwest::Client, url: &str, body: Value, status: u16) -> Value {
        let reply = client
            .put(url)
            .header("content-type", "application/json")
            .body(body.to_string())
            .send()
            .await
            .unwrap();
        assert_eq!(reply.status().as_u16(), status, "{url}");
        serde_json::from_str(&reply.text().await.unwrap()).unwrap()
    }
    for (section, patch) in [
        (
            "downloadclient",
            json!({"enableCompletedDownloadHandling":false,"downloadClientWorkingFolders":"_V3_"}),
        ),
        (
            "mediamanagement",
            json!({"downloadPropersAndRepacks":"doNotPrefer","minimumFreeSpaceWhenImporting":765,"importExtraFiles":true,"extraFileExtensions":"srt,sub"}),
        ),
        ("naming", json!({(key):template})),
    ] {
        let url = format!("{api}/config/{section}/1");
        let before = response(client, &url, 200).await;
        let mut expected = before.clone();
        expected
            .as_object_mut()
            .unwrap()
            .extend(patch.as_object().unwrap().clone());
        // Both reference controllers return Accepted for download and media edits.
        let status = if section == "naming" { 200 } else { 202 };
        let result = put(client, &url, patch, status).await;
        assert_eq!(result, expected);
        assert_eq!(response(client, &url, 200).await, expected);
        put(client, &url, json!({"id":2,"apiKey":"hidden"}), 400).await;
    }
    let media = format!("{api}/config/mediamanagement/1");
    let extensions = json!({"userRejectedExtensions":"iso,foo"});
    if tv {
        // Media management saves return Accepted even for sparse edits.
        put(client, &media, extensions, 202).await;
        assert_eq!(
            response(client, &media, 200).await["userRejectedExtensions"],
            "iso,foo"
        );
    } else {
        put(client, &media, extensions, 400).await;
    }
    let ui = format!("{api}/config/ui/1");
    assert_eq!(
        // UI saves also use the reference Accepted response.
        put(client, &ui, json!({"enableColorImpairedMode":true}), 202).await["enableColorImpairedMode"],
        true
    );
    assert_eq!(
        response(client, &format!("{other}/config/ui"), 200).await["enableColorImpairedMode"],
        false
    );
    let list = format!("{api}/config/importlist/1");
    let mut patch = json!({"id":1,"listSyncLevel":"logOnly"});
    if tv {
        patch["listSyncTag"] = json!(11);
    }
    assert_eq!(put(client, &list, patch.clone(), 200).await, patch);
    assert_eq!(
        response(client, &format!("{other}/config/importlist"), 200).await["listSyncLevel"],
        "disabled"
    );
    for level in [
        "removeAndDelete",
        "removeAndKeep",
        "keepAndTag",
        "keepAndUnmonitor",
        "unknown",
    ] {
        put(client, &list, json!({"listSyncLevel":level}), 400).await;
    }
    // A foreign or unsupported tag must reject the entire level change.
    put(
        client,
        &list,
        json!({"listSyncLevel":"disabled","listSyncTag":12}),
        400,
    )
    .await;
    put(
        client,
        &list,
        json!({"listSyncLevel":"disabled","mediaType":"tv"}),
        400,
    )
    .await;
    put(
        client,
        &format!("{api}/config/importlist/2"),
        patch.clone(),
        404,
    )
    .await;
    assert_eq!(response(client, &list, 200).await, patch);
    patch["listSyncLevel"] = json!("disabled");
    assert_eq!(
        put(client, &list, json!({"listSyncLevel":"disabled"}), 200).await,
        patch
    );
    if tv {
        assert_eq!(
            put(client, &list, json!({"listSyncTag":0}), 200).await["listSyncTag"],
            0
        );
    }
    let metadata = format!("{api}/config/metadata");
    if !tv {
        assert_eq!(
            response(client, &metadata, 200).await["certificationCountry"],
            "us"
        );
        let detail = format!("{metadata}/1");
        let saved = put(client, &detail, json!({"certificationCountry":"gb"}), 200).await;
        assert_eq!(response(client, &detail, 200).await, saved);
        put(
            client,
            &detail,
            json!({"certificationCountry":"invalid"}),
            400,
        )
        .await;
        assert_eq!(
            response(client, &metadata, 200).await["certificationCountry"],
            "gb"
        );
    } else {
        assert_eq!(client.get(&metadata).send().await?.status(), 404);
    }
    let url = format!("{api}/config/downloadclient/1");
    put(
        client,
        &url,
        json!({"enableCompletedDownloadHandling":true,"downloadClientWorkingFolders":9}),
        400,
    )
    .await;
    assert_eq!(
        response(client, &url, 200).await["enableCompletedDownloadHandling"],
        false
    );
    put(
        client,
        &format!("{api}/config/naming/1"),
        json!({(foreign):"x"}),
        400,
    )
    .await;
    // Without a schedule, saving what was read is no choice, and a new interval has nothing to change.
    let url = format!("{api}/config/indexer/1");
    let read = response(client, &url, 200).await;
    assert_eq!(read["rssSyncInterval"], if tv { 15 } else { 30 });
    put(client, &url, read.clone(), 200).await;
    put(client, &url, json!({"rssSyncInterval":45}), 409).await;
    assert_eq!(response(client, &url, 200).await, read);
    // A bare client router has no operator confirmation for the shared schedule.
    let host = format!("{api}/config/host/1");
    let before = response(client, &host, 200).await;
    for patch in [
        json!({"backupInterval":1,"backupRetention":1}),
        json!({"port":8000,"password":"should-not-echo"}),
    ] {
        let reply = client
            .put(&host)
            .header("content-type", "application/json")
            .body(patch.to_string())
            .send()
            .await?;
        assert_eq!(reply.status(), 403);
        assert!(!reply.text().await?.contains("should-not-echo"));
        assert_eq!(response(client, &host, 200).await, before);
    }
    Ok(())
}

#[tokio::test]
async fn radarr_settings_drive_native_calendar_and_movie_add() -> Result<(), Error> {
    use axum::{Json, routing::get};
    use hrrdarr::{library, metadata::MetadataClient};
    let sandbox =
        Sandbox(std::env::temp_dir().join(format!("v3-country-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir(&sandbox.0)?;
    let db = Arc::new(Database::open_local(sandbox.0.join("library.db")).await?);
    let provider = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let origin = format!("http://{}/", provider.local_addr()?);
    let _peer = Listener(tokio::spawn(async move {
        let routes=Router::new().route("/movie/101",get(async|| Json(json!({
            "title":"Beacon","tmdbId":101,"year":2021,
            "certifications":[{"country":"US","certification":"PG"},{"country":"GB","certification":"12A"}]
        }))));
        axum::serve(provider, routes).await.unwrap();
    }));
    let metadata = Arc::new(MetadataClient::with_origins(&origin, &origin)?);
    let routes = library::router(db.clone())
        .merge(library::metadata_router(db.clone(), metadata))
        .nest("/radarr", v3::router(db.clone(), MediaDomain::Movies));
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", socket.local_addr()?);
    let _host = Listener(tokio::spawn(async move {
        axum::serve(socket, routes).await.unwrap();
    }));
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .no_proxy()
        .build()?;
    let film = format!("{base}/api/v1/movies/lookup");
    let detail = format!("{film}/101");
    assert_eq!(response(&client, &detail, 200).await["certification"], "PG");
    for (section, input) in [
        ("metadata", json!({"certificationCountry":"gb"})),
        ("ui", json!({"enableColorImpairedMode":true})),
    ] {
        let native = format!("{base}/api/v1/config/ui");
        let stale = response(&client, &native, 200).await;
        let reply = client
            .put(format!("{base}/radarr/api/v3/config/{section}/1"))
            .header("content-type", "application/json")
            .body(input.to_string())
            .send()
            .await?;
        // Only the UI resource here switched to Accepted.
        assert_eq!(reply.status(), if section == "ui" { 202 } else { 200 });
        // Cover both revision zero and an already persisted native layout.
        let current = response(&client, &native, 200).await;
        assert_eq!(current["revision"], stale["revision"].as_i64().unwrap() + 1);
        assert_eq!(current["library"], stale["library"]);
        let save = client
            .put(&native)
            .header("content-type", "application/json")
            .body(stale.to_string())
            .send()
            .await?;
        assert_eq!(save.status(), 409);
        assert_eq!(response(&client, &native, 200).await, current);
    }
    assert_eq!(
        response(&client, &format!("{base}/api/v1/config/ui"), 200).await["color_impaired_domains"],
        json!(["movies"])
    );
    assert_eq!(
        response(&client, &detail, 200).await["certification"],
        "12A"
    );
    let reply=client.post(&film).header("content-type","application/json")
      .body(json!({"tmdb_id":101,"path":sandbox.0.join("Beacon"),"settings":{"monitored":false,"minimum_availability":"released"}}).to_string()).send().await?;
    assert_eq!(reply.status(), 201);
    let row = db
        .connect()
        .await?
        .query(
            "SELECT certification FROM movie_metadata WHERE tmdb_id=101",
            (),
        )
        .await?
        .next()
        .await?
        .unwrap();
    assert_eq!(row.get::<String>(0)?, "12A");
    Ok(())
}
