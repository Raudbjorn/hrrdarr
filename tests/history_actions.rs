#![allow(dead_code)]
include!("support/usenet_flow.rs");
use hrrdarr::{api::MediaDomain, v3};

#[tokio::test]
async fn rename_keeps_each_episode_and_original_title_after_detach() {
    let app = usenet_app("history-rename", UsenetFixture::Sab).await;
    let c = app.db.connect().await.unwrap();
    c.execute_batch("INSERT INTO episode_files(id,series_id,path) VALUES(1,1,'/new.mkv');
        UPDATE episodes SET episode_file_id=1 WHERE id=1;
        INSERT INTO episodes(id,series_id,season,number,title,episode_file_id) VALUES(2,1,1,2,'Next',1);
        INSERT INTO rename_events(id,kind,media_type,series_id,file_id,command_id,old_path,new_path)
        VALUES('00000000-0000-4000-8000-000000000001','file','tv',1,1,'cmd','/old.mkv','/new.mkv');
        UPDATE episodes SET episode_file_id=NULL;
        UPDATE series SET title='Changed' WHERE id=1;").await.unwrap();
    let (status, page) = request(
        &app.base,
        "GET",
        "/api/v1/history?origin=native_rename&series_id=1&limit=1",
        Value::Null,
    )
    .await;
    assert_eq!(status, 200, "{page}");
    assert_eq!(page["total"], 2);
    let row = &page["items"][0];
    assert_eq!(row["version"], 1);
    assert_eq!(row["title"], "Harbor");
    assert_eq!(row["old_path"], "/old.mkv");
    assert_eq!(row["new_path"], "/new.mkv");
    let (base, _server) = serve(v3::router(app.db.clone(), MediaDomain::Tv)).await;
    let (status, page) = request(&base, "GET", "/api/v3/history?eventType=6", Value::Null).await;
    assert_eq!(status, 200, "{page}");
    assert_eq!(page["totalRecords"], 2);
    let rows = &page["records"];
    assert_ne!(rows[0]["id"], rows[1]["id"]);
    assert_eq!(rows[0]["eventType"], "episodeFileRenamed");
    assert_eq!(rows[0]["data"]["sourcePath"], "/old.mkv");
    assert_eq!(rows[0]["data"]["path"], "/new.mkv");
}

#[tokio::test]
async fn queue_ignore_survives_refresh_without_reporting_a_failure() {
    let app = usenet_app("history-ignore", UsenetFixture::Sab).await;
    let client = app.sab["id"].as_str().unwrap();
    let path = format!("/api/v1/download-processing/policies/{client}/movies");
    let (_, policy) = request(&app.base, "GET", &path, Value::Null).await;
    let (code,v)=request(&app.base,"PUT",&path,json!({"revision":policy["revision"],"provider_revision":app.sab["revision"],"enabled":false,"mode":"copy"})).await;
    assert_eq!(code, 200, "{v}");
    let (code, v) = enqueue(&app.base, target(&app.indexer, &app.sab, "movies")).await;
    assert_eq!(code, 202, "{v}");
    let driver = commands::start_driven_with_metadata(
        app.db.clone(),
        app.client.clone(),
        app.metadata.clone(),
    )
    .await
    .unwrap();
    let (base, _server) = serve(v3::router(app.db.clone(), MediaDomain::Movies)).await;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(45);
    while count(
        &app.db,
        "SELECT count(*) FROM rss_candidates WHERE status='observed'",
    )
    .await
        == 0
    {
        assert!(tokio::time::Instant::now() < deadline);
        driver.step().await.unwrap();
    }
    let (code,v)=request(&app.base,"POST","/api/v1/commands",json!({"name":"refresh_downloads","target":{"provider_id":client,"media_type":"movies"},"provider_revision":app.sab["revision"],"priority":"high"})).await;
    assert_eq!(code, 202, "{v}");
    let id = loop {
        assert!(tokio::time::Instant::now() < deadline);
        driver.step().await.unwrap();
        let (_, q) = request(&base, "GET", "/api/v3/queue", Value::Null).await;
        if let Some(id) = q["records"][0]["id"].as_i64() {
            break id;
        }
    };
    let response = reqwest::Client::builder()
        .no_proxy()
        .build()
        .unwrap()
        .delete(format!("{base}/api/v3/queue/{id}?removeFromClient=false"))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200, "{}", response.text().await.unwrap());
    app.db
        .connect()
        .await
        .unwrap()
        .execute("DELETE FROM queue_choices", ())
        .await
        .unwrap();
    let (code, page) = request(
        &app.base,
        "GET",
        "/api/v1/history?movie_id=1&origin=native_ignored",
        Value::Null,
    )
    .await;
    assert_eq!(code, 200, "{page}");
    assert_eq!(page["total"], 1);
    assert_eq!(page["items"][0]["reason"], "Ignored by user");
    let (code, page) = request(
        &base,
        "GET",
        "/api/v3/history?eventType=4&eventType=9",
        Value::Null,
    )
    .await;
    assert_eq!(code, 200, "{page}");
    assert_eq!(page["totalRecords"], 1, "{page}");
    assert_eq!(page["records"][0]["eventType"], "downloadIgnored");
    assert_eq!(page["records"][0]["data"]["reason"], "Ignored by user");
}
