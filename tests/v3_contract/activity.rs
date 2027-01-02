//! Both applications deliberately share numeric source and media IDs.
mod edits;
mod feeds;
mod history_filters;
mod receipts;
use axum::Router;
use hrrdarr::{
    api::MediaDomain,
    db::{Database, Error},
    v3,
};
use serde_json::{Value, json};
use std::{sync::Arc, time::Duration};
struct Temp(std::path::PathBuf);
impl Drop for Temp {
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
async fn seed(db: &Database, implementation: &str) -> Result<(), Error> {
    let conn = db.connect().await?;
    conn.execute_batch(r#"
INSERT INTO series(id,title,path) VALUES(2,'TV','/tv');
INSERT INTO seasons(series_id,number,monitored) VALUES(2,1,1);
INSERT INTO episodes(id,series_id,season,number,title) VALUES(1,2,1,1,'Episode');
INSERT INTO movie_metadata(id,title) VALUES(1,'Movie');
INSERT INTO movies(id,metadata_id,path) VALUES(1,1,'/film');
UPDATE series SET runtime=30;
UPDATE episodes SET air_date_utc='2020-01-01T10:00:00Z';
UPDATE movie_metadata SET year=2020,in_cinemas='2020-01-01 00:00:00',digital_release='2020-01-02 00:00:00';
INSERT INTO quality_profiles VALUES(1,'tv','HD'),(2,'movies','HD');
INSERT INTO quality_profile_items(profile_id,media_type,quality_id,position,allowed)
VALUES(1,'tv',3,0,1),(2,'movies',3,0,1),(1,'tv',7,1,1),(2,'movies',7,1,1);
INSERT INTO quality_profile_policies(profile_id,media_type,upgrade_allowed,cutoff_quality_id,min_format_score,cutoff_format_score,min_upgrade_format_score,language_id)
VALUES(1,'tv',1,7,0,0,1,NULL),(2,'movies',1,7,0,0,1,-1);
INSERT INTO library_settings(media_type,series_id,quality_profile_id,series_type,use_scene_numbering)VALUES('tv',2,1,'standard',0);
INSERT INTO episode_files(id,series_id,path)VALUES(2,2,'/tv/second.mkv');
INSERT INTO episodes(id,series_id,season,number,title,episode_file_id)VALUES(2,2,1,2,'Second',2);
INSERT INTO file_metadata(media_type,episode_file_id,quality_id) VALUES('tv',2,3);
INSERT INTO movie_metadata(id,title,year) VALUES(2,'Sequel',2021);
INSERT INTO movies(id,metadata_id,path)VALUES(2,2,'/sequel');
INSERT INTO library_settings(media_type,movie_id,quality_profile_id,minimum_availability)VALUES('movies',1,2,'released'),('movies',2,2,'released');
INSERT INTO movie_files(id,movie_id,path)VALUES(2,2,'/sequel/second.mkv');
INSERT INTO file_metadata(media_type,movie_file_id,quality_id) VALUES('movies',2,3);
INSERT INTO release_delay_policies VALUES('tv',0,0,0),('movies',0,0,0);
INSERT INTO snapshot_imports(application,fingerprint,schema_version) VALUES
('sonarr',lower(hex(zeroblob(32))),1),('radarr',lower(hex(zeroblob(32))),1);
INSERT INTO snapshot_history_events(application,fingerprint,source_id,media_type,episode_id,movie_id,occurred_at,event_type,source_event_type,source_title,download_id,quality_id,quality_revision_json,languages_json)
VALUES ('sonarr',lower(hex(zeroblob(32))),1,'episode',1,NULL,'2026-10-10 10:00:00','file_renamed',6,'tv','shared',3,'{"version":2,"real":1,"is_repack":true}','[1]'),
('radarr',lower(hex(zeroblob(32))),1,'movie',NULL,1,'2026-10-10 10:00:00','file_renamed',8,'movies','shared',3,'{"version":2,"real":1,"is_repack":true}','[1]');
INSERT INTO snapshot_blocklist(application,fingerprint,source_id,facts_digest)
SELECT application,fingerprint,source_id,fingerprint FROM snapshot_history_events;
INSERT INTO blocklist_entries(application,fingerprint,source_id,media_type,series_id,movie_id,occurred_at,source_title,protocol,quality_id,quality_revision_json,languages_json)
SELECT application,fingerprint,source_id,source_title,CASE WHEN application='sonarr' THEN 2 END,movie_id,
       '2026-10-09 10:00:00',source_title,2,quality_id,quality_revision_json,languages_json FROM snapshot_history_events;
INSERT INTO blocklist_episodes VALUES('sonarr',lower(hex(zeroblob(32))),1,2,1);
"#).await?;
    conn.execute("INSERT INTO providers(id,implementation,name,enabled,priority,revision,settings_version,endpoint)
VALUES('22222222-2222-4222-8222-222222222222',?,'Shared',1,1,1,1,'http://127.0.0.1:1/')",[implementation]).await?;
    // Aria2 shares the started state but has no qBittorrent layout or piece options.
    conn.execute_batch(r#"
INSERT INTO provider_scopes(provider_id,implementation,media_type,category,recent_priority,older_priority,initial_state,content_layout,sequential_order,first_last_first,add_tags)
SELECT id,implementation,media_type,media_type,0,1,'started',
CASE WHEN implementation='qbittorrent' THEN 'default' END,
CASE WHEN implementation='qbittorrent' THEN 0 END,
CASE WHEN implementation='qbittorrent' THEN 0 END,
CASE WHEN implementation='qbittorrent' THEN 0 END
FROM providers CROSS JOIN blocklist_entries;
INSERT INTO commands(id,name,provider_id,media_type,provider_revision,priority,status,attempts,next_attempt_at,created_at,started_at,completed_at,items_observed)
SELECT CASE WHEN media_type='tv' THEN '33333333-3333-4333-8333-333333333333' ELSE '44444444-4444-4444-8444-444444444444' END,
'refresh_downloads',provider_id,media_type,1,0,'queued',0,0,100,NULL,NULL,0 FROM provider_scopes;
UPDATE commands SET status='running',attempts=1,started_at=100;
UPDATE commands SET status='succeeded',completed_at=100,items_observed=1;
INSERT INTO download_refresh_snapshots(provider_id,media_type,provider_revision,observed_at,command_id,items_json)
SELECT provider_id,media_type,1,100,id,json_array(json_object('domain',media_type,'name',media_type,'category',media_type,'hash',lower(hex(zeroblob(20))),
'status','downloading','progress',0.5,'size_bytes',30,'remaining_bytes',15,'download_bytes_per_second',5,'upload_bytes_per_second',0,'eta_seconds',3,'ratio',0,'completed',json('false')))
FROM commands WHERE name='refresh_downloads';
"#).await?;
    Ok(())
}
async fn get(client: &reqwest::Client, url: String, expected: u16) -> Value {
    let response = client.get(&url).send().await.unwrap();
    assert_eq!(response.status().as_u16(), expected, "{url}");
    serde_json::from_str(&response.text().await.unwrap()).unwrap()
}
#[tokio::test]
async fn sonarr_activity_reads() -> Result<(), Error> {
    check(true).await
}
#[tokio::test]
async fn radarr_activity_reads() -> Result<(), Error> {
    check(false).await
}
async fn check(tv: bool) -> Result<(), Error> {
    let dir = Temp(std::env::temp_dir().join(format!("activity-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir(&dir.0)?;
    let db = Arc::new(Database::open_local(dir.0.join("instance.db")).await?);
    seed(&db, "qbittorrent").await?;
    // Both right-side joins must probe the receipt indexes, not materialize the view.
    let c = db.connect().await?;
    for (join, index) in [
        (
            "r.client_id=s.provider_id AND r.tracking_revision=s.provider_revision AND r.status='observed' AND r.observed_hash=json_extract(j.value,'$.hash')",
            "rss_observed_remote_owned",
        ),
        ("r.id=s.command_id", "sqlite_autoindex_rss_candidates_1"),
    ] {
        let mut plan=c.query(&format!("EXPLAIN QUERY PLAN SELECT r.tracking_revision FROM download_refresh_snapshots s CROSS JOIN json_each(s.items_json) j LEFT JOIN tracked_downloads r ON {join}"),()).await?;
        let mut steps = Vec::new();
        while let Some(row) = plan.next().await? {
            steps.push(row.get::<String>(3)?);
        }
        assert!(
            steps
                .iter()
                .any(|s| s.contains("SEARCH") && s.contains(index)),
            "{steps:?}"
        );
        assert!(
            !steps.iter().any(|s| s.contains("MATERIALIZE")),
            "{steps:?}"
        );
    }
    let router = Router::new()
        .nest("/sonarr", v3::router(db.clone(), MediaDomain::Tv))
        .nest("/radarr", v3::router(db, MediaDomain::Movies));
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let (prefix, media, unknown, history, foreign) = if tv {
        (
            "sonarr",
            "tv",
            "includeUnknownSeriesItems",
            "history/series?seriesId=2&seasonNumber=1",
            "movieId",
        )
    } else {
        (
            "radarr",
            "movies",
            "includeUnknownMovieItems",
            "history/movie?movieId=1",
            "seriesId",
        )
    };
    let api = format!("http://{}/{prefix}/api/v3", socket.local_addr()?);
    let _server = Server(tokio::spawn(async move {
        axum::serve(socket, router).await.unwrap()
    }));
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(12))
        .no_proxy()
        .build()?;
    let read = |path: &str| get(&client, format!("{api}/{path}"), 200);
    preference_scope(&client, &api, tv).await;
    let graph = client
        .get(format!("{api}/system/routes"))
        .send()
        .await?
        .text()
        .await?;
    // Discovery must distinguish the write-only paths from GET collections.
    for (method, path) in [
        ("GET", "queue"),
        ("DELETE", "queue/bulk"),
        ("POST", "history/failed/{id}"),
        ("DELETE", "blocklist/{id}"),
        ("GET", "calendar"),
        ("GET", "wanted/missing"),
    ] {
        assert!(graph.contains(&format!("{method} /{prefix}/api/v3/{path}")));
        if method != "GET" {
            assert!(!graph.contains(&format!("GET /{prefix}/api/v3/{path}")));
        }
    }
    let events = read("history?page=1&pageSize=1").await;
    assert_eq!(events["totalRecords"], 1);
    let item = &events["records"][0];
    assert_eq!(item["sourceTitle"], media);
    // The imported quality is below this owner's cutoff, even without a current file.
    assert_eq!(item["quality"]["quality"]["id"], 3);
    assert_eq!(
        item["quality"]["revision"],
        json!({"version":2,"real":1,"isRepack":true})
    );
    assert_eq!(item["languages"][0]["name"], "English");
    assert_eq!(item["qualityCutoffNotMet"], true);
    assert_eq!(
        item["eventType"],
        if tv {
            "episodeFileRenamed"
        } else {
            "movieFileRenamed"
        }
    );
    assert_eq!(item[if tv { "episodeId" } else { "movieId" }], 1);
    assert!(item.get(foreign).is_none());
    assert_eq!(read(history).await[0], *item);
    // eventType selects snapshot events by their domain-specific source integer
    // (Sonarr episodeFileRenamed=6, Radarr movieFileRenamed=8); other types empty.
    let renamed = if tv { 6 } else { 8 };
    let (owners, sort) = if tv {
        ("seriesIds=9&seriesIds=2", "series.sortTitle")
    } else {
        ("movieIds=9&movieIds=1", "movieMetadata.sortTitle")
    };
    let filtered = read(&format!(
        "history?{owners}&languages=2&languages=1&quality=7,3&sortKey={sort}"
    ))
    .await;
    assert_eq!(filtered["sortKey"], sort);
    assert_eq!(filtered["records"][0], *item);
    assert_eq!(read("history?quality=7").await["totalRecords"], 0);
    assert_eq!(read("history?languages=2").await["totalRecords"], 0);
    assert_eq!(
        read(&format!(
            "history/since?date=2026-10-10T10:00:00&eventType={}",
            item["eventType"].as_str().unwrap()
        ))
        .await[0],
        *item
    );
    assert_eq!(
        read(&format!("{history}&eventType=grabbed")).await,
        json!([])
    );
    assert_eq!(
        read(&format!("history?eventType={renamed}")).await["records"][0],
        *item
    );
    assert_eq!(
        read("history?eventType=6&eventType=8").await["totalRecords"],
        1
    );
    assert_eq!(
        read(&format!("history?eventType={renamed}&eventType={renamed}")).await["totalRecords"],
        1
    );
    assert_eq!(
        read(&format!("history?eventType={renamed},{renamed}")).await["totalRecords"],
        1
    );
    let invalid_event_type_paths = if tv {
        vec![
            format!(
                "history/since?date=2026-10-09T00:00:00Z&eventType={renamed}&eventType={renamed}"
            ),
            format!("history/series?seriesId=2&eventType={renamed},{renamed}"),
        ]
    } else {
        vec![
            format!(
                "history/since?date=2026-10-09T00:00:00Z&eventType={renamed}&eventType={renamed}"
            ),
            format!("history/movie?movieId=1&eventType={renamed}&eventType={renamed}"),
        ]
    };
    for path in invalid_event_type_paths {
        assert_eq!(
            client.get(format!("{api}/{path}")).send().await?.status(),
            400,
            "{path}"
        );
    }
    for absent in [1, 3, 4, 5] {
        assert_eq!(
            read(&format!("history?eventType={absent}")).await["totalRecords"],
            0,
            "eventType={absent}"
        );
    }
    // Imported history can be selected by download ID but grants no authority
    // over an active client, even with a coincident external identifier.
    assert_eq!(read("history?downloadId=shared").await["records"][0], *item);
    assert_eq!(
        client
            .post(format!("{api}/history/failed/{}", item["id"]))
            .send()
            .await?
            .status(),
        404
    );
    assert_eq!(
        read("history/since?date=2026-10-09T00:00:00Z").await[0],
        *item
    );
    assert_eq!(
        read("history/since?date=2026-10-11T00:00:00Z").await,
        json!([])
    );
    assert_eq!(
        read("history?page=2&pageSize=1").await["records"],
        json!([])
    );
    let block = read("blocklist?protocols=torrent").await;
    assert_eq!(block["totalRecords"], 1);
    let b = &block["records"][0];
    assert_eq!(b["sourceTitle"], media);
    let (parent, filter, sort) = if tv {
        (
            "series",
            "seriesIds=1&seriesIds=2&seriesIds=2",
            "series.sortTitle",
        )
    } else {
        ("movie", "movieIds=2&movieIds=1", "movieMetadata.sortTitle")
    };
    assert_eq!(b[parent]["id"], if tv { 2 } else { 1 });
    assert_eq!(b["quality"]["quality"]["id"], 3);
    assert_eq!(b["quality"]["revision"]["isRepack"], true);
    assert_eq!(b["languages"][0]["id"], 1);
    assert_eq!(b["customFormats"], json!([]));
    assert_eq!(b["indexer"], "");
    assert_eq!(b["message"], "");
    for key in [sort, "indexer"] {
        let page = read(&format!(
            "blocklist?{filter}&protocols=usenet&protocols=torrent&sortKey={key}"
        ))
        .await;
        assert_eq!(page["sortKey"], key);
        assert_eq!(page["records"][0], *b);
    }
    assert!(b.get(foreign).is_none());
    if tv {
        assert_eq!(b["episodeIds"], json!([1]));
    } else {
        assert_eq!(read("blocklist/movie?movieId=1").await[0], *b);
        get(&client, format!("{api}/blocklist/movie?seriesId=2"), 400).await;
    }
    let calendar = read("calendar?start=2020-01-01&end=2020-01-03").await;
    // Multiple releases in the same movie window describe the same resource.
    assert_eq!(calendar.as_array().unwrap().len(), 1);
    assert_eq!(calendar[0]["id"], 1);
    assert_eq!(calendar[0]["title"], if tv { "Episode" } else { "Movie" });
    assert_eq!(
        read("calendar?start=2020-02-01&end=2020-02-02").await,
        json!([])
    );
    for (kind, id) in [("missing", 1), ("cutoff", 2)] {
        let page = read(&format!("wanted/{kind}?page=1&pageSize=1&monitored=true")).await;
        assert_eq!(page["totalRecords"], 1);
        assert_eq!(page["records"][0]["id"], id);
        assert_eq!(page["records"][0]["hasFile"], id == 2);
        assert_eq!(
            read(&format!("wanted/{kind}?monitored=false")).await["totalRecords"],
            0
        );
        get(&client, format!("{api}/wanted/{kind}?page=0"), 400).await;
    }
    // Both domains have a below-cutoff file numbered 2. Expansions must
    // follow the selected owner, even when the numeric file IDs coincide.
    let (path, key, expected) = if tv {
        (
            "wanted/cutoff?includeEpisodeFile=true",
            "episodeFile",
            "/tv/second.mkv",
        )
    } else {
        assert!(
            calendar[0]["inCinemas"]
                .as_str()
                .unwrap()
                .starts_with("2020-01-01")
        );
        assert!(
            calendar[0]["digitalRelease"]
                .as_str()
                .unwrap()
                .starts_with("2020-01-02")
        );
        ("wanted/cutoff", "movieFile", "/sequel/second.mkv")
    };
    let expanded = read(path).await;
    assert_eq!(expanded["records"][0][key]["id"], 2);
    assert_eq!(expanded["records"][0][key]["path"], expected);
    get(&client, format!("{api}/calendar?start=invalid"), 400).await;
    if tv {
        for (resource, id) in [("calendar", 1), ("wanted/missing", 1), ("wanted/cutoff", 2)] {
            let detail = read(&format!("{resource}/{id}")).await;
            assert_eq!(detail["id"], id);
            assert_eq!(detail["series"]["id"], 2);
            get(&client, format!("{api}/{resource}/99"), 404).await;
        }
    }
    let status = read("queue/status").await;
    assert_eq!(status["totalCount"], 1);
    assert_eq!(status["unknownCount"], 1);
    assert_eq!(read("queue").await["totalRecords"], 0);
    let queue = read(&format!(
        "queue?{unknown}=true&sortKey=timeleft&sortDirection=ascending"
    ))
    .await;
    let job = &queue["records"][0];
    assert_eq!(job["title"], media);
    assert_eq!(job["timeleft"], "00:00:03");
    assert_eq!(job["sizeleft"], 15);
    let filtered = read(&format!(
        "queue?{unknown}=true&status=queued&status=downloading&quality=0&sortKey=quality"
    ))
    .await;
    assert_eq!(filtered["sortKey"], "quality");
    assert_eq!(filtered["records"][0], *job);
    assert_eq!(
        read(&format!("queue?{unknown}=true&languages=1")).await["totalRecords"],
        0
    );
    assert_eq!(read("queue/details").await[0], *job);
    // A parent filter must not attribute the unknown item to the coincident
    // episode/movie ID. The matching protocol and status still select it.
    let parent = if tv { "seriesId=2" } else { "movieId=1" };
    assert_eq!(read(&format!("queue/details?{parent}")).await, json!([]));
    let matched = read(&format!(
        "queue?{unknown}=true&status=downloading&protocol=torrent"
    ))
    .await;
    assert_eq!(matched["records"], json!([job]));
    for filter in ["status=3&protocol=2", "status=Downloading&protocol=TORRENT"] {
        assert_eq!(
            read(&format!("queue?{unknown}=true&{filter}")).await["records"],
            matched["records"]
        );
    }
    for filter in ["status=failed", "protocol=usenet"] {
        let empty = read(&format!("queue?{unknown}=true&{filter}")).await;
        assert_eq!(empty["totalRecords"], 0);
        assert_eq!(empty["records"], json!([]));
    }
    let ids = [item, b, job].map(|row| row["id"].as_i64().unwrap());
    assert!(ids.iter().all(|id| *id > 0));
    assert_eq!(
        ids.into_iter()
            .collect::<std::collections::BTreeSet<_>>()
            .len(),
        3
    );
    for path in [
        "queue",
        "queue/status",
        "queue/details",
        "history",
        "history/since",
        "blocklist",
        if tv {
            "history/series"
        } else {
            "history/movie"
        },
    ] {
        // The reference ignores parameters it does not declare, and clients depend on that.
        let answer = async |url: String| {
            let reply = client.get(url).send().await.unwrap();
            (reply.status(), reply.text().await.unwrap())
        };
        assert_eq!(
            answer(format!("{api}/{path}?{foreign}=1")).await,
            answer(format!("{api}/{path}")).await,
            "{path}"
        );
    }
    for path in [
        "history?page=1&page=2",
        "history/since?date=invalid",
        "history?quality=1,",
        "history?languages=-1",
        "queue?status=queued&status=bogus",
        "queue?quality=1&quality=bad",
        "queue?page=0",
        "queue?pageSize=0",
    ] {
        get(&client, format!("{api}/{path}"), 400).await;
    }
    // Clients read whole lists with large pages and may send sort keys this server ignores.
    // Both degrade to what is supported and are reported back, as upstream does (#334).
    for list in [
        "queue",
        "history",
        "blocklist",
        "wanted/missing",
        "wanted/cutoff",
    ] {
        let large = get(&client, format!("{api}/{list}?page=1&pageSize=2000"), 200).await;
        assert_eq!(large["pageSize"], 1000, "{list}");
        let total = large["totalRecords"].as_u64().unwrap() as usize;
        assert_eq!(large["records"].as_array().unwrap().len(), total, "{list}");
        let usual = get(&client, format!("{api}/{list}"), 200).await;
        let sorted = get(&client, format!("{api}/{list}?sortKey=unsupported"), 200).await;
        assert_eq!(sorted["sortKey"], usual["sortKey"], "{list}");
    }
    let (parents, name) = if tv {
        ("includeSeries=true&includeEpisode=true", "series")
    } else {
        ("includeMovie=true", "movie")
    };
    let queue = format!("queue?{unknown}=true&");
    for list in [queue.as_str(), "history?"] {
        let page = get(&client, format!("{api}/{list}{parents}"), 200).await;
        let records = page["records"].as_array().unwrap();
        assert!(!records.is_empty(), "{list}");
        for record in records
            .iter()
            .filter(|r| r.get(format!("{name}Id")).is_some())
        {
            assert_eq!(record[name]["id"], record[format!("{name}Id")], "{list}");
            if tv {
                assert_eq!(record["episode"]["id"], record["episodeId"], "{list}");
            }
        }
        get(
            &client,
            format!("{api}/{list}{}", parents.replace("true", "maybe")),
            400,
        )
        .await;
    }
    let newest = get(&client, format!("{api}/history"), 200).await;
    let oldest = get(
        &client,
        format!("{api}/history?sortDirection=ascending"),
        200,
    )
    .await;
    let dates = |page: &Value| {
        page["records"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["date"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        dates(&oldest),
        dates(&newest).into_iter().rev().collect::<Vec<_>>()
    );
    // The newest event sorts second by title; page one must not be sorted in isolation.
    c.execute_batch("INSERT INTO series(id,title,path) VALUES(3,'A Zebra','/zebra');
        INSERT INTO seasons(series_id,number,monitored) VALUES(3,1,1);
        INSERT INTO episodes(id,series_id,season,number,title) VALUES(3,3,1,1,'Zebra');
        INSERT INTO snapshot_history_events(application,fingerprint,source_id,media_type,episode_id,movie_id,occurred_at,event_type,source_event_type,source_title,quality_id,quality_revision_json,languages_json)
        SELECT application,fingerprint,2,media_type,CASE WHEN episode_id IS NOT NULL THEN 3 END,
        CASE WHEN movie_id IS NOT NULL THEN 2 END,'2026-10-11 10:00:00',event_type,source_event_type,'newer',7,quality_revision_json,'[2]' FROM snapshot_history_events;").await?;
    let first = read(&format!(
        "history?sortKey={sort}&sortDirection=ascending&pageSize=1"
    ))
    .await;
    assert_eq!(first["totalRecords"], 2);
    assert_eq!(first["records"][0], *item);
    let only = read("history?quality=3&languages=1&pageSize=1").await;
    assert_eq!(only["totalRecords"], 1);
    assert_eq!(only["records"][0], *item);
    // The public integer identifies both the domain and the resource kind.
    // A mixed request cannot remove the valid subset.
    let other = api.replace(prefix, if tv { "radarr" } else { "sonarr" });
    let foreign_block = get(&client, format!("{other}/blocklist"), 200).await;
    let own_id = ids[1];
    let other_id = foreign_block["records"][0]["id"].as_i64().unwrap();
    let one = |id: i64| client.delete(format!("{api}/blocklist/{id}"));
    let bulk = |ids: Vec<i64>| {
        client
            .delete(format!("{api}/blocklist/bulk"))
            .header("content-type", "application/json")
            .body(json!({"ids":ids}).to_string())
    };
    assert_eq!(one(ids[0]).send().await?.status(), 404);
    assert_eq!(one(other_id).send().await?.status(), 404);
    assert_eq!(bulk(vec![own_id, own_id]).send().await?.status(), 400);
    assert_eq!(bulk(vec![own_id, other_id]).send().await?.status(), 404);
    assert_eq!(read("blocklist").await["totalRecords"], 1);
    let single = one(own_id);
    let batch = bulk(vec![own_id]);
    // Exercise both removal paths as the original request and as a replay.
    let calls = if tv { [single, batch] } else { [batch, single] };
    for request in calls {
        assert_eq!(request.send().await?.status(), 200);
        assert_eq!(read("blocklist").await["totalRecords"], 0);
    }
    assert_eq!(
        get(&client, format!("{other}/blocklist"), 200).await,
        foreign_block
    );
    assert_eq!(read("history").await["totalRecords"], 2);
    if !tv {
        c.execute_batch(
            "WITH RECURSIVE ids(n) AS (VALUES(2) UNION ALL SELECT n+1 FROM ids WHERE n<102)
             INSERT INTO snapshot_blocklist(application,fingerprint,source_id,facts_digest)
             SELECT 'radarr',lower(hex(zeroblob(32))),n,lower(hex(zeroblob(32))) FROM ids;
             INSERT INTO blocklist_entries(application,fingerprint,source_id,media_type,movie_id,occurred_at,source_title,protocol)
             SELECT application,fingerprint,source_id,'movies',CASE WHEN source_id=2 THEN 2 ELSE 1 END,'2026-10-09 10:00:00','movie',2
             FROM snapshot_blocklist WHERE application='radarr' AND source_id>1;",
        ).await?;
        let first =
            read("blocklist?pageSize=1&sortKey=movieMetadata.sortTitle&sortDirection=descending")
                .await;
        assert_eq!(first["records"][0]["movie"]["title"], "Sequel");
        let page = read("blocklist?pageSize=101").await;
        let ids = page["records"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["id"].as_i64().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(ids.len(), 101);
        assert_eq!(bulk(ids).send().await?.status(), 200);
        assert_eq!(read("blocklist").await["totalRecords"], 0);
    }
    // Page size is bounded independently of the total number of client observations.
    c.execute_batch("INSERT INTO commands(id,name,provider_id,media_type,provider_revision,priority,status,attempts,next_attempt_at,created_at,items_observed)
        SELECT CASE WHEN media_type='tv' THEN '55555555-5555-4555-8555-555555555555' ELSE '66666666-6666-4666-8666-666666666666' END,
        'refresh_downloads',provider_id,media_type,1,0,'queued',0,0,101,0 FROM download_refresh_snapshots;
        UPDATE commands SET status='running',attempts=1,started_at=101 WHERE created_at=101 AND name='refresh_downloads';
        UPDATE commands SET status='succeeded',completed_at=101,items_observed=1001 WHERE created_at=101 AND name='refresh_downloads';
        WITH RECURSIVE ids(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM ids WHERE n<1001)
        UPDATE download_refresh_snapshots AS s SET observed_at=101,
        command_id=(SELECT id FROM commands WHERE created_at=101 AND media_type=s.media_type AND name='refresh_downloads'),
        items_json=(SELECT json_group_array(json_set(json_extract(s.items_json,'$[0]'),'$.hash',printf('%040x',n))) FROM ids);").await?;
    let last = read(&format!("{queue}page=2&pageSize=1000")).await;
    assert_eq!(last["totalRecords"], 1001);
    assert_eq!(last["records"].as_array().unwrap().len(), 1);
    Ok(())
}

// Collection and schema routes have their own query guards. A rejected detail
// write cannot stand in for a rejected create on the same mount.
async fn preference_scope(client: &reqwest::Client, api: &str, tv: bool) {
    let (foreign, local_impl, other_impl) = if tv {
        ("movies", "NetworkSpecification", "StudioSpecification")
    } else {
        ("tv", "StudioSpecification", "NetworkSpecification")
    };
    for endpoint in ["autotagging", "autotagging/schema", "customfilter"] {
        let rejected = get(
            client,
            format!("{api}/{endpoint}?media_type={foreign}"),
            400,
        )
        .await;
        // Refused before the handler runs, naming the selector instead of a fixed string (#398).
        assert_eq!(rejected[0]["propertyName"], "media_type");
        assert_eq!(
            rejected[0]["errorMessage"],
            "Unsupported query parameter 'media_type'"
        );
    }
    assert_eq!(
        get(client, format!("{api}/customfilter"), 200).await,
        json!([])
    );
    let tags = super::catalog::write(
        client.post(format!("{api}/tag")),
        json!({"label":"activity"}),
        201,
    )
    .await;
    let rules = format!("{api}/autotagging");
    let schema = get(client, format!("{rules}/schema"), 200).await;
    let entries = schema.as_array().unwrap();
    assert!(!entries.iter().any(|v| v["implementation"] == other_impl));
    let mut spec = entries
        .iter()
        .find(|v| v["implementation"] == local_impl)
        .unwrap()
        .clone();
    spec["fields"][0]["value"] = json!(["Example"]);
    let input = json!({"name":"Domain scoped","tags":[tags["id"]],"specifications":[spec]});
    let mut wrong = input.clone();
    wrong["specifications"][0]["implementation"] = json!(other_impl);
    super::catalog::write(client.post(&rules), wrong, 400).await;
    assert_eq!(get(client, rules.clone(), 200).await, json!([]));
    // Change only the domain-specific implementation. A broken tag reference
    // or invalid field shape must not make the negative case pass by accident.
    let created = super::catalog::write(client.post(&rules), input, 201).await;
    assert_eq!(created["specifications"][0]["implementation"], local_impl);
    assert_eq!(get(client, rules, 200).await, json!([created]));
}

// Independent TV and movie clients must observe stable, distinct IDs after
// the only local database handle is closed and a new router takes its place.
#[tokio::test]
async fn wire_ids_and_scoped_removal_survive_a_local_restart() -> Result<(), Error> {
    let dir = Temp(std::env::temp_dir().join(format!("v3-reopen-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir(&dir.0)?;
    let mut initial = None;
    for cycle in 0..2 {
        let db = Arc::new(Database::open_local(dir.0.join("instance.db")).await?);
        if cycle == 0 {
            seed(&db, "aria2").await?;
        }
        let router = Router::new()
            .nest("/sonarr", v3::router(db.clone(), MediaDomain::Tv))
            .nest("/radarr", v3::router(db, MediaDomain::Movies));
        let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let addr = socket.local_addr()?;
        let mut server = Server(tokio::spawn(async move {
            axum::serve(socket, router).await.unwrap()
        }));
        let mut observed = Vec::new();
        // Reverse request order on restart so assigning fresh sequential IDs
        // cannot pass by coincidence.
        let mut mounts = [("sonarr", "tv"), ("radarr", "movies")];
        if cycle > 0 {
            mounts.reverse();
        }
        for (prefix, media) in mounts {
            let client = reqwest::Client::builder()
                .pool_max_idle_per_host(0)
                .timeout(Duration::from_secs(10))
                .no_proxy()
                .build()?;
            let base = format!("http://{addr}/{prefix}/api/v3");
            let history = get(&client, format!("{base}/history"), 200).await;
            let queue = get(&client, format!("{base}/queue/details"), 200).await;
            assert_eq!(history["records"][0]["sourceTitle"], media);
            assert_eq!(queue[0]["title"], media);
            // A label client must use its registered protocol on both mounts.
            assert_eq!(queue[0]["protocol"], "torrent");
            for id in [&history["records"][0]["id"], &queue[0]["id"]] {
                observed.push((media, id.as_i64().unwrap()));
            }
            let blocked = get(&client, format!("{base}/blocklist"), 200).await;
            if cycle == 0 && media == "tv" {
                let id = blocked["records"][0]["id"].as_i64().unwrap();
                assert_eq!(
                    client
                        .delete(format!("{base}/blocklist/{id}"))
                        .send()
                        .await?
                        .status(),
                    200
                );
            } else if media == "movies" {
                assert_eq!(blocked["totalRecords"], 1);
                observed.push((media, blocked["records"][0]["id"].as_i64().unwrap()));
            } else {
                assert_eq!(blocked["totalRecords"], 0);
            }
        }
        let distinct = observed
            .iter()
            .map(|(_, id)| id)
            .collect::<std::collections::BTreeSet<_>>();
        assert_eq!(distinct.len(), 5);
        observed.sort_by_key(|(media, _)| *media);
        if let Some(previous) = &initial {
            assert_eq!(previous, &observed);
        } else {
            initial = Some(observed);
        }
        server.0.abort();
        let _ = (&mut server.0).await;
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 24)]
async fn mixed_v3_reads_and_monitoring_writes() -> Result<(), Error> {
    let dir = Temp(std::env::temp_dir().join(format!("v3-contention-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir(&dir.0)?;
    let db = Arc::new(Database::open_local(dir.0.join("instance.db")).await?);
    seed(&db, "qbittorrent").await?;
    let router = Router::new()
        .nest("/sonarr", v3::router(db.clone(), MediaDomain::Tv))
        .nest("/radarr", v3::router(db.clone(), MediaDomain::Movies));
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", socket.local_addr()?);
    let _server = Server(tokio::spawn(async move {
        axum::serve(socket, router).await.unwrap()
    }));
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(30))
        .build()?;
    let episode = || {
        client
            .put(format!("{base}/sonarr/api/v3/episode/monitor"))
            .header("content-type", "application/json")
            .body(json!({"episodeIds":[1],"monitored":true}).to_string())
    };
    let movie = || {
        client
            .put(format!("{base}/radarr/api/v3/movie/editor"))
            .header("content-type", "application/json")
            .body(json!({"movieIds":[1],"monitored":true}).to_string())
    };
    let mut tasks = tokio::task::JoinSet::new();
    let mut failures = vec![];
    let start = std::time::Instant::now();
    for n in 0..200 {
        let req = match n % 8 {
            0 => episode(),
            1 => client.get(format!("{base}/sonarr/api/v3/series")),
            2 => client.get(format!("{base}/radarr/api/v3/movie")),
            3 => client.get(format!("{base}/sonarr/api/v3/episode?seriesId=2")),
            4 => movie(),
            5 => client.get(format!("{base}/radarr/api/v3/queue")),
            6 => client.get(format!("{base}/sonarr/api/v3/history")),
            _ => client.get(format!("{base}/sonarr/api/v3/wanted/missing")),
        };
        tasks.spawn(async move {
            let res = req.send().await.unwrap();
            let status = res.status();
            let body = res.bytes().await.unwrap();
            (!status.is_success())
                .then(|| (n % 8, status, String::from_utf8_lossy(&body).into_owned()))
        });
        if tasks.len() == 64
            && let Some(failure) = tasks.join_next().await.unwrap().unwrap()
        {
            failures.push(failure);
        }
    }
    while let Some(task) = tasks.join_next().await {
        if let Some(failure) = task.unwrap() {
            failures.push(failure);
        }
    }
    eprintln!(
        "200 mixed requests in {:?}, {} failures",
        start.elapsed(),
        failures.len()
    );
    assert!(
        failures.is_empty(),
        "{:?}",
        &failures[..failures.len().min(10)]
    );
    let c = db.connect().await?;
    let tx = c
        .transaction_with_behavior(libsql::TransactionBehavior::Immediate)
        .await?;
    let (tv, film) = tokio::join!(episode().send(), movie().send());
    tx.rollback().await?;
    for response in [tv?, film?] {
        assert_eq!(response.status(), 503);
        assert_eq!(response.headers()["retry-after"], "1");
    }
    Ok(())
}
