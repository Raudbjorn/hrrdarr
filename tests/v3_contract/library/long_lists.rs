use super::*;

const TITLES: usize = 1205;
/// A whole number of internal pages, so the last page is empty.
const EPISODES: usize = 1200;

fn ids(list: &Value) -> Vec<i64> {
    list.as_array()
        .unwrap()
        .iter()
        .map(|item| item["id"].as_i64().unwrap())
        .collect()
}

/// The pinned clients have no paging on these routes, so every match must arrive in one answer.
#[tokio::test]
async fn unpaged_lists_return_every_match_in_large_libraries() -> Result<(), Error> {
    let root = Sandbox(std::env::temp_dir().join(format!("v3-long-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir(&root.0)?;
    let db = Arc::new(Database::open_local(root.0.join("db")).await?);
    let c = db.connect().await?;
    // Three seasons per series also puts more than 1000 seasons in the whole answer.
    c.execute_batch(&format!("
        WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<{TITLES})
          INSERT INTO series(id,tvdb_id,title,path) SELECT i,10000+i,'Series '||i,'/tv/S'||i FROM n;
        INSERT INTO seasons(series_id,number,monitored)
          SELECT s.id,n.number,1 FROM series s, (SELECT 0 AS number UNION ALL SELECT 1 UNION ALL SELECT 2) n;
        WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<{EPISODES})
          INSERT INTO episode_files(id,series_id,path) SELECT i,1,'/tv/S1/'||i||'.mkv' FROM n;
        WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<{EPISODES})
          INSERT INTO episodes(id,series_id,season,number,title,episode_file_id) SELECT i,1,1,i,'Episode '||i,i FROM n;
        WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<{TITLES})
          INSERT INTO movie_metadata(id,tmdb_id,title) SELECT 5000+i,20000+i,'Movie '||i FROM n;
        WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<{TITLES})
          INSERT INTO movies(id,metadata_id,path) SELECT i,5000+i,'/films/M'||i FROM n;
        INSERT INTO movie_files(id,movie_id,path) SELECT id,id,path||'/film.mkv' FROM movies;
    ")).await?;
    let router = Router::new()
        .nest("/sonarr", v3::router(db.clone(), MediaDomain::Tv))
        .nest("/radarr", v3::router(db, MediaDomain::Movies));
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", socket.local_addr()?);
    let _server = Listener(tokio::spawn(async move {
        axum::serve(socket, router).await.unwrap()
    }));
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(30))
        .no_proxy()
        .build()?;
    let titles = (1..=TITLES as i64).collect::<Vec<_>>();
    let episodes = (1..=EPISODES as i64).collect::<Vec<_>>();

    let series = response(&client, &format!("{base}/sonarr/api/v3/series"), 200).await;
    assert_eq!(ids(&series), titles);
    for show in series.as_array().unwrap() {
        assert_eq!(show["seasons"].as_array().unwrap().len(), 3);
    }
    assert_eq!(series[0]["statistics"]["totalEpisodeCount"], EPISODES);

    let movies = response(&client, &format!("{base}/radarr/api/v3/movie"), 200).await;
    assert_eq!(ids(&movies), titles);
    for movie in movies.as_array().unwrap() {
        assert_eq!(movie["movieFile"]["movieId"], movie["id"]);
    }

    c.execute_batch(
        "INSERT INTO tags VALUES(1,'tv','a'),(2,'tv','b'),(3,'movies','c'),(4,'movies','d');
         INSERT INTO series_tags(series_id,tag_id) VALUES(1,1);
         INSERT INTO movie_tags(movie_id,tag_id) VALUES(1,3);",
    )
    .await?;
    for (route, key, tag, status) in [
        ("sonarr/api/v3/series", "seriesIds", 2, 202),
        ("radarr/api/v3/movie", "movieIds", 4, 200),
    ] {
        let url = format!("{base}/{route}");
        let editor = format!("{url}/editor");
        let mut selection = titles[..201].to_vec();
        selection[200] = 9999;
        write(
            client.put(&editor),
            json!({(key):selection,"tags":[tag]}),
            404,
        )
        .await;
        assert_eq!(
            response(&client, &format!("{url}/1"), 200).await["tags"],
            json!([tag - 1])
        );
        let edited = write(
            client.put(&editor),
            json!({(key):&titles[..201],"tags":[tag]}),
            status,
        )
        .await;
        assert_eq!(ids(&edited), &titles[..201]);
        assert_eq!(edited[0]["tags"], json!([tag - 1, tag]));
        assert_eq!(edited[200]["tags"], json!([tag]));
    }

    let route = format!("{base}/sonarr/api/v3/episode?seriesId=1&includeEpisodeFile=true");
    let list = response(&client, &route, 200).await;
    assert_eq!(ids(&list), episodes);
    for episode in list.as_array().unwrap() {
        assert_eq!(episode["episodeFile"]["id"], episode["episodeFileId"]);
    }
    let route = format!("{base}/sonarr/api/v3/episodefile?seriesId=1");
    assert_eq!(ids(&response(&client, &route, 200).await), episodes);

    // The native readers refuse a page over 8 MiB. These titles and seasons exceed that in one
    // page but stay far below the limit of the whole answer.
    c.execute_batch(
        "
        INSERT INTO seasons(series_id,number,monitored)
          WITH RECURSIVE n(i) AS (SELECT 3 UNION ALL SELECT i+1 FROM n WHERE i<400)
          SELECT s.id,n.i,1 FROM series s JOIN n WHERE s.id<=200;
        UPDATE episodes SET title=title||' '||printf('%.*c',9000,'x') WHERE id<=200;
        UPDATE episode_files SET path='/tv/S1/'||id||printf('%.*c',4000,'y')||'.mkv' WHERE id<=200;
    ",
    )
    .await?;
    let series = response(&client, &format!("{base}/sonarr/api/v3/series"), 200).await;
    assert_eq!(ids(&series), titles);
    assert_eq!(series[199]["seasons"].as_array().unwrap().len(), 401);
    let route = format!("{base}/sonarr/api/v3/episode?seriesId=1&includeEpisodeFile=true");
    assert_eq!(ids(&response(&client, &route, 200).await), episodes);

    // Halving cannot help one item that is over the native limit by itself.
    c.execute(
        "UPDATE episodes SET title=printf('%.*c',9000000,'x') WHERE id=700",
        (),
    )
    .await?;
    let route = format!("{base}/sonarr/api/v3/episode?seriesId=1");
    let refusal = response(&client, &route, 413).await;
    assert_eq!(refusal["errorCode"], "item_too_large");
    Ok(())
}
