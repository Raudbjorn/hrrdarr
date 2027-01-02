use super::*;

#[tokio::test]
async fn diagnostic_parse_preserves_media_and_rejects_ambiguous_queries() -> Result<(), Error> {
    let dir = Sandbox(std::env::temp_dir().join(format!("v3-parse-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir(&dir.0)?;
    let db = Arc::new(Database::open_local(dir.0.join("db")).await?);
    db.connect().await?.execute_batch("
    INSERT INTO series(id,tvdb_id,title,path) VALUES(1,101,'Harbor','/tv/Harbor'),(2,102,'Bridge','/tv/A'),(3,103,'Bridge','/tv/B');
    INSERT INTO seasons(series_id,number) VALUES(1,1);
    INSERT INTO episodes(id,series_id,season,number,title) VALUES(2,1,1,2,'Pilot'),(3,1,1,3,'Next');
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
    // A separated episode token names one episode, not the season (#393).
    let apart = response(
        &http,
        &format!("{tv}?title=Harbor.S01.E02.1080p.WEB.h264-GRP"),
        200,
    )
    .await;
    assert_eq!(apart["parsedEpisodeInfo"]["fullSeason"], false);
    assert_eq!(apart["episodes"], show["episodes"]);
    assert_eq!(apart["parsedEpisodeInfo"]["releaseGroup"], "GRP");
    assert_eq!(
        apart["parsedEpisodeInfo"]["quality"]["quality"]["name"],
        "WEBDL-1080p"
    );
    // A leading fansub tag is the group, not part of the title (#369).
    let fansub = response(
        &http,
        &format!("{tv}?title=%5BTeam%5D%20Harbor%20-%201150%20(1080p)%20%5BABCD1234%5D"),
        200,
    )
    .await;
    assert_eq!(fansub["parsedEpisodeInfo"]["seriesTitle"], "Harbor");
    assert_eq!(fansub["parsedEpisodeInfo"]["releaseGroup"], "Team");
    assert_eq!(fansub["parsedEpisodeInfo"]["releaseHash"], "ABCD1234");
    assert_eq!(
        fansub["parsedEpisodeInfo"]["quality"]["quality"]["name"],
        "HDTV-1080p"
    );
    let pack = response(&http, &format!("{tv}?title=Harbor.S01.1080p.WEB-DL"), 200).await;
    assert_eq!(pack["parsedEpisodeInfo"]["releaseType"], "seasonPack");
    assert_eq!(pack["parsedEpisodeInfo"]["fullSeason"], true);
    let multi = response(
        &http,
        &format!("{tv}?title=Harbor.S01E02E03.1080p.WEB-DL"),
        200,
    )
    .await;
    assert_eq!(multi["parsedEpisodeInfo"]["releaseType"], "multiEpisode");
    assert_eq!(multi["parsedEpisodeInfo"]["episodeNumbers"], json!([2, 3]));
    assert_eq!(multi["episodes"].as_array().unwrap().len(), 2);
    assert_eq!(pack["episodes"], multi["episodes"]);
    let ambiguous = response(
        &http,
        &format!("{tv}?title=Bridge.S01E02.1080p.WEB-DL"),
        200,
    )
    .await;
    assert_eq!(ambiguous["parsedEpisodeInfo"]["seasonNumber"], 1);
    assert!(ambiguous.get("series").is_none());
    let film = response(
        &http,
        &format!("{movies}?title=Harbor.1982.1080p.Bluray"),
        200,
    )
    .await;
    assert_eq!(film["movie"]["id"], 1);
    assert_eq!(film["parsedMovieInfo"]["year"], 1982);
    assert!(film.get("series").is_none());
    let remake = response(
        &http,
        &format!("{movies}?title=Harbor.2011.Extended.2160p.WEB-DL"),
        200,
    )
    .await;
    assert_eq!(remake["movie"]["id"], 2);
    assert_eq!(remake["parsedMovieInfo"]["edition"], "Extended");
    let ambiguous = response(
        &http,
        &format!("{movies}?title=Harbor.1999.1080p.Bluray"),
        200,
    )
    .await;
    assert_eq!(ambiguous["parsedMovieInfo"]["year"], 1999);
    assert!(ambiguous.get("movie").is_none());

    // Expanded #896 TV and Movie parser forms over Sonarr/Radarr V3 parse routes.
    let multi_season = response(
        &http,
        &format!("{tv}?title=Harbor.S01-S05.1080p.WEB-DL"),
        200,
    )
    .await;
    assert_eq!(multi_season["parsedEpisodeInfo"]["isMultiSeason"], true);
    assert_eq!(
        multi_season["parsedEpisodeInfo"]["seasonNumbers"],
        json!([1, 2, 3, 4, 5])
    );
    let partial = response(
        &http,
        &format!("{tv}?title=Harbor.S01.Part.1.720p.HDTV"),
        200,
    )
    .await;
    assert_eq!(partial["parsedEpisodeInfo"]["isPartialSeason"], true);
    assert_eq!(partial["parsedEpisodeInfo"]["seasonPart"], 1);
    assert_eq!(partial["parsedEpisodeInfo"]["fullSeason"], false);
    let split = response(
        &http,
        &format!("{tv}?title=Harbor.S01E02a.1080p.WEB-DL"),
        200,
    )
    .await;
    assert_eq!(split["parsedEpisodeInfo"]["isSplitEpisode"], true);
    assert_eq!(split["parsedEpisodeInfo"]["episodeNumbers"], json!([2]));
    let anime_decimal = response(
        &http,
        &format!("{tv}?title=%5BSub%5D%20Harbor%20-%2012.5%20%5B1080p%5D"),
        200,
    )
    .await;
    assert_eq!(
        anime_decimal["parsedEpisodeInfo"]["specialAbsoluteEpisodeNumber"],
        12.5
    );
    let daily_part = response(
        &http,
        &format!("{tv}?title=Harbor.20240229.Part.2.720p.HDTV"),
        200,
    )
    .await;
    assert_eq!(daily_part["parsedEpisodeInfo"]["airDate"], "2024-02-29");
    assert_eq!(daily_part["parsedEpisodeInfo"]["dailyPart"], 2);
    let tmdb_movie = response(
        &http,
        &format!("{movies}?title=Harbor%20%7Btmdb-102%7D"),
        200,
    )
    .await;
    assert_eq!(tmdb_movie["parsedMovieInfo"]["tmdbId"], 102);
    assert_eq!(tmdb_movie["movie"]["id"], 2);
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
