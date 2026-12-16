use super::*;

#[tokio::test]
async fn diagnostic_parse_preserves_media_and_rejects_ambiguous_queries() -> Result<(), Error> {
    let dir = Sandbox(std::env::temp_dir().join(format!("v3-parse-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir(&dir.0)?;
    let db = Arc::new(Database::open_local(dir.0.join("db")).await?);
    db.connect().await?.execute_batch("
    INSERT INTO series(id,tvdb_id,title,path) VALUES(1,101,'Harbor','/tv/Harbor');
    INSERT INTO seasons(series_id,number) VALUES(1,1);
    INSERT INTO episodes(id,series_id,season,number,title) VALUES(2,1,1,2,'Pilot');
    INSERT INTO movie_metadata(id,tmdb_id,title,year) VALUES(7,101,'Harbor',1982),(8,102,'Harbor',2011);
    INSERT INTO movies(id,metadata_id,path) VALUES(1,7,'/movies/Harbor'),(2,8,'/movies/Harbor2');
    ").await?;
    let router = Router::new()
        .nest("/sonarr", v3::router(db.clone(), MediaDomain::Tv))
        .nest("/radarr", v3::router(db, MediaDomain::Movies));
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let tv = format!("http://{}/sonarr/api/v3/parse", socket.local_addr()?);
    let movies = tv.replace("sonarr", "radarr");
    let _server = Listener(tokio::spawn(async move {
        axum::serve(socket, router).await.unwrap();
    }));
    let http = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(8))
        .build()?;
    let title = "Harbor.S01E02.1080p.WEB-DL";
    let show = response(&http, &format!("{tv}?title={title}"), 200).await;
    assert_eq!(show["parsedEpisodeInfo"]["episodeNumbers"], json!([2]));
    assert_eq!(show["series"]["id"], 1);
    assert_eq!(show["episodes"][0]["id"], 2);
    assert!(show.get("movie").is_none());
    assert_eq!(
        response(&http, &format!("{tv}?path=/absent/{title}.mkv"), 200).await,
        show
    );
    let film = response(
        &http,
        &format!("{movies}?title=Harbor.1982.1080p.Bluray"),
        200,
    )
    .await;
    assert_eq!(film["movie"]["id"], 1);
    assert_eq!(film["parsedMovieInfo"]["year"], 1982);
    assert!(film.get("series").is_none());
    for url in [
        format!("{tv}?title=a&title=b"),
        format!("{tv}?title=a&path=b"),
        format!("{movies}?path=a"),
        format!("{movies}?title="),
    ] {
        response(&http, &url, 400).await;
    }
    Ok(())
}
