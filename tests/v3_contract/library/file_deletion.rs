use super::*;
use libsql::params;

#[tokio::test]
async fn v3_deletion_needs_intent_and_mode_and_journals_each_file() -> Result<(), Error> {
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
    c.execute_batch("INSERT INTO seasons VALUES(1,1,1)").await?;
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
        let explicit = format!("deleteFiles=true&mode={mode}");
        for q in [
            "",
            "deleteFiles=true",
            "mode=permanent",
            "deleteFiles=false&mode=permanent",
            "deleteFiles=true&mode=recycle&mode=permanent",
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
        assert_eq!(
            client
                .delete(format!("{files}/1?deleteFiles=true&mode={opposite}"))
                .send()
                .await?
                .status(),
            409
        );
        let bulk = format!("{files}/bulk?{explicit}");
        write(client.delete(&bulk), json!({(wrong):[1]}), 400).await;
        write(client.delete(&bulk), json!({(key):[1,1]}), 400).await;
        write(client.delete(&bulk), json!({(key):[1,99]}), 404).await;
        assert!(movies.join("1/Film.mkv").is_file());
        if mode == "recycle" {
            assert!(show.join("1.mkv").is_file());
        }
        assert_eq!(
            client
                .delete(format!("{files}/1?{explicit}"))
                .send()
                .await?
                .status(),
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
