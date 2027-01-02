use super::*;

#[tokio::test]
async fn statistics_partition_roots_without_counting_shared_files_twice() -> Result<(), Error> {
    let files = Sandbox::new();
    let db = Arc::new(Database::open_local(files.0.join("library.db")).await?);
    let c = db.connect().await?;
    // The same path is configured in both domains, but only movies own the
    // deepest folder. The TV path contains legacy separators and LIKE metacharacters.
    c.execute_batch(
        "INSERT INTO root_folders(id,media_type,path) VALUES
            (1,'tv','/media'),(2,'tv','/media/TV%_'),(3,'movies','/media'),
            (4,'movies','/media/TV%_/deep'),(5,'tv','/archive'),(6,'movies','/outside');
         INSERT INTO series(id,title,path,monitored) VALUES
            (1,'Shared','/media///TV%_//deep/Show//',1),
            (2,'Sibling','/media/TV%_old/Sibling',0),
            (3,'Foreign','/outside/Foreign',1),(4,'Exact','/media',1);
         WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<101)
            INSERT INTO series(id,title,path)
            SELECT i+4,'Archive '||i,'/archive/Show '||i FROM n;
         INSERT INTO seasons(series_id,number) VALUES(1,0),(1,1),(1,2),(2,1);
         INSERT INTO episode_files(id,series_id,path) VALUES
            (1,1,'/media/TV%_/deep/Show/pack.mkv'),(2,2,'/media/TV%_old/Sibling/one.mkv');
         INSERT INTO episodes(series_id,season,number,title,episode_file_id,monitored,air_date_utc) VALUES
            (1,1,1,'First',1,1,'2001-01-01'),(1,1,2,'Second',1,0,'2001-01-02'),
            (1,0,1,'Special',NULL,1,'2001-01-03'),(1,2,1,'Future',NULL,1,'2999-01-01'),
            (2,1,1,'Undated',NULL,1,NULL),(2,1,2,'Aired',NULL,1,'2001-01-04');
         INSERT INTO file_metadata(media_type,episode_file_id,size) VALUES('tv',1,137);
         INSERT INTO movie_metadata(id,tmdb_id,title) VALUES(1,11,'Film'),(2,12,'Sequel');
         INSERT INTO movies(id,metadata_id,path) VALUES
            (1,1,'/media/TV%_/deep/Film'),(2,2,'/archive/Sequel');
         INSERT INTO movie_files(id,movie_id,path) VALUES(1,1,'/media/TV%_/deep/Film/film.mkv');
         INSERT INTO file_metadata(media_type,movie_file_id,size) VALUES('movies',1,218);",
    )
    .await?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let app = library::router(db);
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let (status, tv) = request(addr, "GET", "/api/v1/tv/statistics", "").await;
    assert_eq!(status, 200, "{tv}");
    let (code, aggregate) = request(addr, "GET", "/api/v1/library/statistics", "").await;
    assert_eq!(code, 200);
    assert_eq!(aggregate["tv"], tv);
    assert_eq!(aggregate["movies"]["titles"], 2);
    assert_eq!(aggregate["movies"]["bytes"], 218);
    assert_eq!(tv["titles"], 105);
    assert_eq!(tv["files"], 2);
    assert!(tv["bytes"].is_null());
    assert_eq!(
        tv["roots"],
        json!([
            {"id":null,"name":null,"titles":2,"files":0,"bytes":0},
            {"id":5,"name":"/archive","titles":101,"files":0,"bytes":0},
            {"id":1,"name":"/media","titles":1,"files":1,"bytes":null},
            {"id":2,"name":"/media/TV%_","titles":1,"files":1,"bytes":137}
        ])
    );
    // One shared file satisfies two episodes. A missing special blocks series
    // completion, while a future-only season cannot count as complete.
    assert_eq!(tv["episodes"], 6);
    assert_eq!(tv["monitored_episodes"], 5);
    assert_eq!(tv["downloaded_episodes"], 2);
    assert_eq!(tv["seasons"], 3);
    assert_eq!(tv["completed_seasons"], 1);
    assert_eq!(tv["completed_series"], 0);
    assert_eq!(tv["missing_episodes"], 1);
    assert_eq!(tv["unaired_episodes"], 2);

    let (_, filtered) = request(addr, "GET", "/api/v1/tv/statistics?q=Shared", "").await;
    assert_eq!(filtered["roots"], json!([tv["roots"][3]]));
    assert_eq!(filtered["bytes"], 137);
    let (status, page) = request(addr, "GET", "/api/v1/tv/statistics/series?q=Shared", "").await;
    assert_eq!(status, 200, "{page}");
    assert_eq!(page["total"], filtered["titles"]);
    let series = &page["items"][0]["statistics"];
    assert_eq!(series["total_episode_count"], filtered["episodes"]);
    assert_eq!(
        series["episode_file_count"],
        filtered["downloaded_episodes"]
    );
    assert_eq!(series["file_count"], filtered["files"]);
    assert_eq!(series["size_on_disk"], filtered["bytes"]);
    let (_, movies) = request(addr, "GET", "/api/v1/movies/statistics", "").await;
    assert_eq!(movies["titles"], 2);
    assert_eq!(movies["bytes"], 218);
    assert!(movies["episodes"].is_null());
    assert_eq!(
        movies["roots"],
        json!([
            {"id":null,"name":null,"titles":1,"files":0,"bytes":0},
            {"id":4,"name":"/media/TV%_/deep","titles":1,"files":1,"bytes":218}
        ])
    );
    let (_, empty) = request(addr, "GET", "/api/v1/tv/statistics?q=absent", "").await;
    for field in [
        "titles",
        "files",
        "bytes",
        "episodes",
        "seasons",
        "completed_series",
    ] {
        assert_eq!(empty[field], 0, "{field}");
    }
    assert_eq!(empty["roots"], json!([]));
    server.abort();
    Ok(())
}
