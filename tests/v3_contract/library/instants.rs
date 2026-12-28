use super::*;

fn times(value: &Value, found: &mut Vec<(String, String)>) {
    match value {
        Value::Array(items) => items.iter().for_each(|item| times(item, found)),
        Value::Object(fields) => {
            for (key, item) in fields {
                let named = [
                    "inCinemas",
                    "digitalRelease",
                    "physicalRelease",
                    "airDateUtc",
                ]
                .contains(&key.as_str())
                    || ["added", "dateAdded", "lastSearchTime"].contains(&key.as_str());
                match item {
                    Value::String(text) if named => found.push((key.clone(), text.clone())),
                    other => times(other, found),
                }
            }
        }
        _ => {}
    }
}

/// Stored times without a zone must not reach clients that would read them as local time.
#[tokio::test]
async fn every_resource_time_is_rfc3339_utc() -> Result<(), Error> {
    let root = Sandbox(std::env::temp_dir().join(format!("v3-time-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir(&root.0)?;
    let db = Arc::new(Database::open_local(root.0.join("db")).await?);
    db.connect().await?.execute_batch("
        INSERT INTO series(id,tvdb_id,title,path) VALUES(1,11,'Series','/tv/S');
        INSERT INTO seasons(series_id,number,monitored) VALUES(1,1,1);
        INSERT INTO episode_files(id,series_id,path) VALUES(1,1,'/tv/S/1.mkv');
        INSERT INTO episodes(id,series_id,season,number,title,monitored,episode_file_id,air_date,air_date_utc,last_search_time)
          VALUES(1,1,1,1,'Pilot',1,1,'2009-02-17','2009-02-18 02:00:00','2009-02-19 03:04:05');
        INSERT INTO movie_metadata(id,tmdb_id,title,in_cinemas,digital_release,physical_release)
          VALUES(5,22,'Movie','2009-02-18 00:00:00','2009-03-01 00:00:00','2009-04-01T00:00:00');
        INSERT INTO movies(id,metadata_id,path,monitored) VALUES(1,5,'/films/M',1);
        INSERT INTO movie_files(id,movie_id,path) VALUES(1,1,'/films/M/1.mkv');
        INSERT INTO file_metadata(media_type,episode_file_id,movie_file_id,size,date_added,season_number)
          VALUES('tv',1,NULL,1,'2009-02-20 01:02:03',1),('movies',NULL,1,1,'2009-02-20 01:02:03',NULL);
        INSERT INTO library_settings(media_type,series_id,movie_id,added)
          VALUES('tv',1,NULL,'2009-01-01 00:00:00'),('movies',NULL,1,'2009-01-01 00:00:00');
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
    let mut found = Vec::new();
    for route in [
        "sonarr/api/v3/series",
        "sonarr/api/v3/episode?seriesId=1",
        "sonarr/api/v3/episodefile?seriesId=1",
        "sonarr/api/v3/calendar?start=2009-02-01&end=2009-03-01",
        "radarr/api/v3/movie",
        "radarr/api/v3/moviefile?movieId=1",
        "radarr/api/v3/calendar?start=2009-02-01&end=2009-03-01",
    ] {
        let before = found.len();
        times(
            &response(&client, &format!("{base}/{route}"), 200).await,
            &mut found,
        );
        assert!(found.len() > before, "{route} returned no time");
    }
    for (key, text) in &found {
        assert!(
            text.ends_with('Z') && chrono::DateTime::parse_from_rfc3339(text).is_ok(),
            "{key}: {text}"
        );
    }
    let episode = response(&client, &format!("{base}/sonarr/api/v3/episode/1"), 200).await;
    assert_eq!(episode["airDateUtc"], "2009-02-18T02:00:00Z");
    // Upstream keeps the broadcast day as a plain date.
    assert_eq!(episode["airDate"], "2009-02-17");
    Ok(())
}
