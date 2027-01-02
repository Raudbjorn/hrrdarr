use super::*;
use libsql::params;

#[tokio::test]
async fn v3_deletion_needs_no_parameters_and_journals_each_file() -> Result<(), Error> {
    let sandbox =
        Sandbox(std::env::temp_dir().join(format!("v3-deletion-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir(&sandbox.0)?;
    let db = Arc::new(Database::open_local(sandbox.0.join("db")).await?);
    let c = db.connect().await?;
    let show = sandbox.0.join("tv/Show");
    let movies = sandbox.0.join("movies");
    let bin = sandbox.0.join("bin");
    std::fs::create_dir_all(&show)?;
    std::fs::create_dir(&bin)?;
    c.execute("UPDATE recycle_bin_settings SET path=?,next_cleanup_at=9000000000,revision=revision+1 WHERE media_type='tv'",[bin.to_str().unwrap()]).await?;
    c.execute(
        "INSERT INTO series(id,title,path) VALUES(1,'Show',?)",
        [show.to_str().unwrap()],
    )
    .await?;
    c.execute_batch("INSERT INTO seasons(series_id,number,monitored) VALUES(1,1,1)")
        .await?;
    for id in 1i64..=3 {
        let tv = show.join(format!("{id}.mkv"));
        let folder = movies.join(id.to_string());
        std::fs::create_dir_all(&folder)?;
        let film = folder.join("Film.mkv");
        std::fs::write(&tv, format!("episode-{id}"))?;
        std::fs::write(&film, format!("movie-{id}"))?;
        c.execute(
            "INSERT INTO episode_files(id,series_id,path) VALUES(?,1,?)",
            params![id, tv.to_str().unwrap()],
        )
        .await?;
        c.execute("INSERT INTO episodes(id,series_id,season,number,title,episode_file_id) VALUES(?1,1,1,?1,'Part',?1)",[id]).await?;
        c.execute(
            "INSERT INTO movie_metadata(id,title) VALUES(?,?)",
            params![id, format!("Film {id}")],
        )
        .await?;
        c.execute(
            "INSERT INTO movies(id,metadata_id,path) VALUES(?1,?1,?2)",
            params![id, folder.to_str().unwrap()],
        )
        .await?;
        c.execute(
            "INSERT INTO movie_files(id,movie_id,path) VALUES(?1,?1,?2)",
            params![id, film.to_str().unwrap()],
        )
        .await?;
    }
    c.execute_batch("INSERT INTO episodes(id,series_id,season,number,title,episode_file_id) VALUES(4,1,1,4,'Shared',1)").await?;
    let router = Router::new()
        .nest("/sonarr", v3::router(db.clone(), MediaDomain::Tv))
        .nest("/radarr", v3::router(db.clone(), MediaDomain::Movies));
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", socket.local_addr()?);
    let _server = Listener(tokio::spawn(async move {
        axum::serve(socket, router).await.unwrap();
    }));
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .no_proxy()
        .build()?;
    for (route, key, wrong, mode, opposite) in [
        (
            "sonarr/api/v3/episodefile",
            "episodeFileIds",
            "movieFileIds",
            "recycle",
            "permanent",
        ),
        (
            "radarr/api/v3/moviefile",
            "movieFileIds",
            "episodeFileIds",
            "permanent",
            "recycle",
        ),
    ] {
        let files = format!("{base}/{route}");
        // The reference deletes without parameters. A refused intent and an
        // unknown or repeated mode are still refused.
        for q in [
            "deleteFiles=false",
            "mode=sideways",
            "mode=recycle&mode=permanent",
        ] {
            assert_eq!(
                client
                    .delete(format!("{files}/1?{q}"))
                    .send()
                    .await?
                    .status(),
                400
            );
        }
        // An explicit mode that disagrees with the configured bin is refused.
        assert_eq!(
            client
                .delete(format!("{files}/1?mode={opposite}"))
                .send()
                .await?
                .status(),
            409
        );
        let bulk = format!("{files}/bulk");
        write(client.delete(&bulk), json!({(wrong):[1]}), 400).await;
        write(client.delete(&bulk), json!({(key):[1,1]}), 400).await;
        write(client.delete(&bulk), json!({(key):[1,99]}), 404).await;
        assert!(movies.join("1/Film.mkv").is_file());
        if mode == "recycle" {
            assert!(show.join("1.mkv").is_file());
        }
        assert_eq!(
            client.delete(format!("{files}/1")).send().await?.status(),
            200
        );
        write(client.delete(&bulk), json!({(key):[2,3]}), 200).await;
        if mode == "recycle" {
            for id in 1..=3 {
                assert_eq!(
                    std::fs::read_to_string(bin.join(format!("Show/{id}.mkv")))?,
                    format!("episode-{id}")
                );
                assert!(movies.join(format!("{id}/Film.mkv")).is_file());
            }
        }
    }
    let row=c.query("SELECT count(*),count(DISTINCT batch_id),(SELECT count(*) FROM episodes WHERE episode_file_id IS NULL),(SELECT count(*) FROM movie_files) FROM file_deletions WHERE phase='complete'",()).await?.next().await?.unwrap();
    assert_eq!(
        (
            row.get::<i64>(0)?,
            row.get::<i64>(1)?,
            row.get::<i64>(2)?,
            row.get::<i64>(3)?
        ),
        (6, 4, 4, 0)
    );
    for id in 1..=3 {
        assert!(!movies.join(format!("{id}/Film.mkv")).exists());
    }
    Ok(())
}

/// The file body carries the facts a client reads, and an edit answers the
/// way the reference does.
#[tokio::test]
async fn v3_file_bodies_carry_the_facts_and_edits_answer_the_reference_way() -> Result<(), Error> {
    let sandbox = Sandbox(std::env::temp_dir().join(format!("v3-files-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir(&sandbox.0)?;
    let db = Arc::new(Database::open_local(sandbox.0.join("db")).await?);
    let c = db.connect().await?;
    let show = sandbox.0.join("tv/Show");
    let films = sandbox.0.join("movies/Film");
    std::fs::create_dir_all(&show)?;
    std::fs::create_dir_all(&films)?;
    c.execute(
        "INSERT INTO series(id,tvdb_id,title,path) VALUES(1,101,'Show',?)",
        [show.to_str().unwrap()],
    )
    .await?;
    c.execute_batch("INSERT INTO seasons(series_id,number,monitored) VALUES(1,1,1)")
        .await?;
    c.execute_batch(
        "INSERT INTO episodes(id,series_id,season,number,title) VALUES(1,1,1,1,'Part')",
    )
    .await?;
    c.execute(
        "INSERT INTO episode_files(id,series_id,path) VALUES(1,1,?)",
        [show.join("Part.mkv").to_str().unwrap()],
    )
    .await?;
    c.execute_batch("INSERT INTO movie_metadata(id,tmdb_id,title,year) VALUES(1,101,'Film',2001)")
        .await?;
    c.execute(
        "INSERT INTO movies(id,metadata_id,path) VALUES(1,1,?)",
        [sandbox.0.join("movies").to_str().unwrap()],
    )
    .await?;
    c.execute(
        "INSERT INTO movie_files(id,movie_id,path) VALUES(1,1,?)",
        [films.join("Film.mkv").to_str().unwrap()],
    )
    .await?;
    c.execute_batch(
        "INSERT INTO file_metadata(media_type,episode_file_id,movie_file_id,original_release_title,indexer_flags,release_type,media_info_json)
         VALUES('tv',1,NULL,'Show.S01E01',3,1,'{\"video_codec\":\"h264\"}'),
                ('movies',NULL,1,'Film.2001',7,NULL,NULL)",
    )
    .await?;
    let router = Router::new()
        .nest("/sonarr", v3::router(db.clone(), MediaDomain::Tv))
        .nest("/radarr", v3::router(db, MediaDomain::Movies));
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", socket.local_addr()?);
    let _server = Listener(tokio::spawn(async move {
        axum::serve(socket, router).await.unwrap();
    }));
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .no_proxy()
        .build()?;
    let tv = response(
        &client,
        &format!("{base}/sonarr/api/v3/episodefile?seriesId=1"),
        200,
    )
    .await;
    let file = &tv.as_array().unwrap()[0];
    assert_eq!(file["sceneName"], "Show.S01E01");
    assert_eq!(file["indexerFlags"], 3);
    assert_eq!(file["releaseType"], 1);
    assert_eq!(file["mediaInfo"]["videoCodec"], "h264");
    assert!(file["customFormats"].is_array());
    assert!(file["customFormatScore"].is_number());
    let movie = response(
        &client,
        &format!("{base}/radarr/api/v3/moviefile?movieId=1"),
        200,
    )
    .await;
    let movie = &movie.as_array().unwrap()[0];
    assert_eq!(movie["sceneName"], "Film.2001");
    assert_eq!(movie["indexerFlags"], 7);
    assert!(movie["mediaInfo"].is_null());

    // A corrected scene name, indexer flags and release type are stored.
    let edited = write(
        client.put(format!("{base}/sonarr/api/v3/episodefile/1")),
        json!({"id":1,"sceneName":"Show.S01E02","indexerFlags":4,"releaseType":2}),
        200,
    )
    .await;
    assert_eq!(edited["sceneName"], "Show.S01E02");
    assert_eq!(edited["indexerFlags"], 4);
    assert_eq!(edited["releaseType"], 2);
    // The movie reference answers an accepted update with 202.
    write(
        client.put(format!("{base}/radarr/api/v3/moviefile/1")),
        json!({"id":1,"sceneName":"Film.2002","indexerFlags":9}),
        202,
    )
    .await;
    // A bulk edit answers with the files it changed.
    let bulk = write(
        client.put(format!("{base}/sonarr/api/v3/episodefile/bulk")),
        json!([{"id":1,"sceneName":"Show.S01E03"}]),
        200,
    )
    .await;
    assert_eq!(bulk.as_array().unwrap().len(), 1);
    assert_eq!(bulk[0]["sceneName"], "Show.S01E03");
    Ok(())
}
