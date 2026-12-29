//! Contract tests for V3 history `languages` and `quality` query filters and `series.sortTitle`
//! ordering (api.122, api.130) across both native history records and imported snapshots.
use super::*;

#[tokio::test]
async fn history_filters_by_language_and_quality_and_sorts_by_series_sort_title()
-> Result<(), Error> {
    let dir = Temp(std::env::temp_dir().join(format!("v3-hist-filt-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir(&dir.0)?;
    let db = Arc::new(Database::open_local(dir.0.join("instance.db")).await?);
    let c = db.connect().await?;
    c.execute_batch(
        r#"
        -- Three TV series chosen to exercise article stripping in sortTitle:
        -- "Alpha" -> "alpha", "An Inspector Calls" -> "inspector calls", "The Wire" -> "wire".
        INSERT INTO series(id,tvdb_id,title,path) VALUES
          (10,1001,'The Wire','/tv/The Wire'),
          (11,1002,'Alpha','/tv/Alpha'),
          (12,1003,'An Inspector Calls','/tv/An Inspector Calls');
        INSERT INTO seasons(series_id,number,monitored) VALUES(10,1,1),(11,1,1),(12,1,1);
        INSERT INTO episodes(id,series_id,season,number,title) VALUES
          (101,10,1,1,'Target'),
          (111,11,1,1,'Pilot'),
          (121,12,1,1,'Act One');
        INSERT INTO movie_metadata(id,tmdb_id,title,year) VALUES(20,2001,'Film One',2024),(21,2002,'Film Two',2025);
        INSERT INTO movies(id,metadata_id,path) VALUES(20,20,'/movies/Film One'),(21,21,'/movies/Film Two');

        -- Snapshot history rows with explicit quality & language values across all three TV shows and two movies.
        INSERT INTO snapshot_imports(application,fingerprint,schema_version) VALUES
          ('sonarr',lower(hex(zeroblob(32))),200),
          ('radarr',lower(hex(zeroblob(32))),242);
        INSERT INTO snapshot_history_events(application,fingerprint,source_id,media_type,episode_id,movie_id,occurred_at,event_type,source_event_type,source_title,download_id,quality_id,quality_revision_json,languages_json) VALUES
          ('sonarr',lower(hex(zeroblob(32))),1,'episode',101,NULL,'2026-01-03 10:00:00','grabbed',1,'The.Wire.S01E01.1080p.WEB-DL.mkv','dl-1',3,'{"version":1,"real":0,"is_repack":false}','[1]'),
          ('sonarr',lower(hex(zeroblob(32))),2,'episode',111,NULL,'2026-01-01 10:00:00','grabbed',1,'Alpha.S01E01.720p.HDTV.FRENCH.mkv','dl-2',4,'{"version":1,"real":0,"is_repack":false}','[2]'),
          ('sonarr',lower(hex(zeroblob(32))),3,'episode',121,NULL,'2026-01-02 10:00:00','download_folder_imported',3,'An.Inspector.Calls.S01E01.1080p.BluRay.GERMAN.mkv','dl-3',7,'{"version":1,"real":0,"is_repack":false}','[4]'),
          ('radarr',lower(hex(zeroblob(32))),1,'movie',NULL,20,'2026-01-01 10:00:00','grabbed',1,'Film.One.2024.1080p.BluRay.mkv','dl-m1',7,'{"version":1,"real":0,"is_repack":false}','[1]'),
          ('radarr',lower(hex(zeroblob(32))),2,'movie',NULL,21,'2026-01-02 10:00:00','download_folder_imported',3,'Film.Two.2025.720p.WEB-DL.FRENCH.mkv','dl-m2',5,'{"version":1,"real":0,"is_repack":false}','[2]');

        -- Also add a native import history row for TV episode 111 (quality parsed from source filename: 1080p BluRay -> id 7, English -> id 1).
        INSERT INTO episode_files(id,series_id,path) VALUES(501,11,'/tv/Alpha/S01E01.mkv');
        UPDATE episodes SET episode_file_id=501 WHERE id=111;
        INSERT INTO operations(id,media_type,episode_id,source,destination,mode,status,message)
          VALUES('11111111-1111-4111-8111-111111111111','episode',111,'/in/Alpha.S01E01.1080p.BluRay.ENGLISH.mkv','/tv/Alpha/S01E01.mkv','copy','committed','');
        INSERT INTO import_journal(operation_id,plan_json,phase)
          VALUES('11111111-1111-4111-8111-111111111111','{}','preview');
        INSERT INTO import_history(operation_id,media_type,episode_id,episode_file_id,source,destination,size,sha256,imported_at)
          VALUES('11111111-1111-4111-8111-111111111111','episode',111,501,'/in/Alpha.S01E01.1080p.BluRay.ENGLISH.mkv','/tv/Alpha/S01E01.mkv',5000,lower(hex(zeroblob(32))),'2026-01-04 10:00:00');
        UPDATE import_journal SET stage_json='{}',phase='complete' WHERE operation_id='11111111-1111-4111-8111-111111111111';
        "#,
    )
    .await?;

    let router = Router::new()
        .nest("/sonarr", v3::router(db.clone(), MediaDomain::Tv))
        .nest("/radarr", v3::router(db, MediaDomain::Movies));
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", socket.local_addr()?);
    let _server = Server(tokio::spawn(async move {
        axum::serve(socket, router).await.unwrap()
    }));
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .no_proxy()
        .build()?;

    let tv = format!("{base}/sonarr/api/v3/history");
    let mv = format!("{base}/radarr/api/v3/history");

    // 1. Quality filter (single, repeated, comma-separated) matches both snapshot AND native import rows.
    let q7 = get(&client, format!("{tv}?quality=7"), 200).await;
    assert_eq!(q7["totalRecords"], 2);
    let q7_ids: Vec<i64> = q7["records"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["seriesId"].as_i64().unwrap())
        .collect();
    assert_eq!(q7_ids, vec![11, 12]);

    let q_multi = get(&client, format!("{tv}?quality=3&quality=4"), 200).await;
    assert_eq!(q_multi["totalRecords"], 2);
    let q_comma = get(&client, format!("{tv}?quality=3,4"), 200).await;
    assert_eq!(q_comma["totalRecords"], 2);

    // 2. Language filter (single, repeated, comma-separated) & combined quality + language filter.
    let lang_en = get(&client, format!("{tv}?languages=1"), 200).await;
    assert_eq!(lang_en["totalRecords"], 2);
    let lang_fr_de = get(&client, format!("{tv}?languages=2&languages=4"), 200).await;
    assert_eq!(lang_fr_de["totalRecords"], 2);
    let combined = get(&client, format!("{tv}?languages=1&quality=7"), 200).await;
    assert_eq!(combined["totalRecords"], 1);
    assert_eq!(combined["records"][0]["seriesId"], 11);
    assert_eq!(
        combined["records"][0]["eventType"],
        "downloadFolderImported"
    );

    // 3. Movie history filters by quality and language too.
    let mv_q5 = get(&client, format!("{mv}?quality=5"), 200).await;
    assert_eq!(mv_q5["totalRecords"], 1);
    assert_eq!(mv_q5["records"][0]["movieId"], 21);
    let mv_en = get(&client, format!("{mv}?languages=1"), 200).await;
    assert_eq!(mv_en["totalRecords"], 1);
    assert_eq!(mv_en["records"][0]["movieId"], 20);
    let mv_both = get(
        &client,
        format!("{mv}?languages=1,2&page=2&pageSize=1"),
        200,
    )
    .await;
    assert_eq!(mv_both["totalRecords"], 2);
    assert_eq!(mv_both["records"].as_array().unwrap().len(), 1);

    // 4. TV `series.sortTitle` ordering (ascending and descending) strips leading articles ("The ", "An ").
    let asc = get(
        &client,
        format!("{tv}?sortKey=series.sortTitle&sortDirection=ascending&pageSize=10"),
        200,
    )
    .await;
    assert_eq!(asc["sortKey"], "series.sortTitle");
    assert_eq!(asc["sortDirection"], "ascending");
    assert_eq!(asc["totalRecords"], 4);
    let asc_series: Vec<i64> = asc["records"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["seriesId"].as_i64().unwrap())
        .collect();
    // "alpha" (11, x2) < "inspector calls" (12) < "wire" (10).
    assert_eq!(asc_series, vec![11, 11, 12, 10]);

    let desc = get(
        &client,
        format!("{tv}?sortKey=series.sortTitle&sortDirection=descending&pageSize=10"),
        200,
    )
    .await;
    assert_eq!(desc["sortKey"], "series.sortTitle");
    let desc_series: Vec<i64> = desc["records"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["seriesId"].as_i64().unwrap())
        .collect();
    assert_eq!(desc_series, vec![10, 12, 11, 11]);

    // Paging with series.sortTitle + filter returns exact slice and filtered totalRecords.
    let paged = get(
        &client,
        format!(
            "{tv}?languages=1&sortKey=series.sortTitle&sortDirection=ascending&page=2&pageSize=1"
        ),
        200,
    )
    .await;
    assert_eq!(paged["totalRecords"], 2);
    assert_eq!(paged["records"].as_array().unwrap().len(), 1);
    assert_eq!(paged["records"][0]["seriesId"], 10);

    // 5. Invalid filter values & scalar endpoints rejecting array filters return 400.
    for bad in [
        format!("{tv}?languages=-1"),
        format!("{tv}?quality=abc"),
        format!("{tv}/since?date=2025-01-01T00:00:00Z&languages=1"),
        format!("{tv}/series?seriesId=10&quality=7"),
        format!("{mv}/movie?movieId=20&languages=1"),
    ] {
        get(&client, bad, 400).await;
    }
    Ok(())
}
