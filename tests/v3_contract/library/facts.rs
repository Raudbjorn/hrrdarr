use super::*;

/// Dashboards filter, sort and link by these facts, so every stored one must be returned.
#[tokio::test]
async fn titles_carry_stored_facts_and_airing_times() -> Result<(), Error> {
    let root = Sandbox(std::env::temp_dir().join(format!("v3-facts-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir(&root.0)?;
    let db = Arc::new(Database::open_local(root.0.join("db")).await?);
    let c = db.connect().await?;
    c.execute_batch("
        INSERT INTO series(id,tvdb_id,title,path,status,network,genres_json,original_language,imdb_id)
          VALUES(1,101,'The Harbor','/tv/a','ended','Net','[\"Crime\",\"Drama\"]',1,'tt0000101'),
                (2,102,'Bare','/tv/b',NULL,NULL,NULL,NULL,NULL);
        INSERT INTO seasons(series_id,number,monitored) VALUES(1,0,1),(1,1,1);
        INSERT INTO episodes(series_id,season,number,title,monitored,air_date_utc) VALUES
          (1,0,1,'Special',1,'2001-01-01 00:00:00'),
          (1,1,1,'First',1,'2010-01-01 01:00:00'),
          (1,1,2,'Second',1,'2010-01-08 01:00:00'),
          (1,1,3,'Skipped',0,'2010-01-15 01:00:00'),
          (1,1,4,'Unwanted',0,'2098-01-01 01:00:00'),
          (1,1,5,'Next',1,'2099-01-01 01:00:00');
        INSERT INTO movie_metadata(id,tmdb_id,title,status,studio,genres_json,original_language)
          VALUES(51,201,'A Film','in_cinemas','Studio','[\"Drama\"]',1),(52,202,'Bare',NULL,NULL,NULL,NULL);
        INSERT INTO movies(id,metadata_id,path) VALUES(1,51,'/films/a'),(2,52,'/films/b');
    ").await?;
    let router = Router::new()
        .nest("/sonarr", v3::router(db.clone(), MediaDomain::Tv))
        .nest("/radarr", v3::router(db, MediaDomain::Movies));
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", socket.local_addr()?);
    let _server = Listener(tokio::spawn(async move {
        axum::serve(socket, router).await.unwrap()
    }));
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .no_proxy()
        .build()?;
    let english = json!({"id":1,"name":"English","nameLower":"english"});
    let nothing = json!({"status":null,"genres":[],"originalLanguage":null});
    let series = response(&client, &format!("{base}/sonarr/api/v3/series"), 200).await;
    let movies = response(&client, &format!("{base}/radarr/api/v3/movie"), 200).await;
    for (row, expected) in [
        (
            &series[0],
            json!({"status":"ended","ended":true,"network":"Net","genres":["Crime","Drama"],
                "imdbId":"tt0000101","originalLanguage":english,"sortTitle":"harbor",
                "cleanTitle":"theharbor","titleSlug":"the-harbor",
                // Specials do not move the premiere; unmonitored episodes are not upcoming.
                "firstAired":"2010-01-01T01:00:00Z","lastAired":"2010-01-15T01:00:00Z",
                "previousAiring":"2010-01-08T01:00:00Z","nextAiring":"2099-01-01T01:00:00Z"}),
        ),
        (
            &series[1],
            json!({"ended":false,"network":null,"imdbId":null,"firstAired":null,"lastAired":null,
                "previousAiring":null,"nextAiring":null}),
        ),
        (&series[1], nothing.clone()),
        (
            &movies[0],
            json!({"status":"inCinemas","studio":"Studio","genres":["Drama"],
                "originalLanguage":english,"sortTitle":"film","titleSlug":"201"}),
        ),
        (&movies[1], json!({"studio":null,"titleSlug":"202"})),
        (&movies[1], nothing),
    ] {
        for (key, value) in expected.as_object().unwrap() {
            // V3 bodies leave unknown facts out, which clients read as null.
            assert_eq!(row.get(key).unwrap_or(&Value::Null), value, "{key}");
        }
    }
    // A client can still send back what it read.
    let url = format!("{base}/sonarr/api/v3/series/1");
    let mut row = response(&client, &url, 200).await;
    assert_eq!(row, series[0]);
    row["monitored"] = json!(false);
    let saved = write(client.put(&url), row, 202).await;
    assert_eq!(saved["monitored"], false);
    Ok(())
}
