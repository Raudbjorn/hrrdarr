use super::*;

async fn count(c: &libsql::Connection, sql: &str) -> i64 {
    c.query(sql, ())
        .await
        .unwrap()
        .next()
        .await
        .unwrap()
        .unwrap()
        .get(0)
        .unwrap()
}

#[tokio::test]
async fn membership_removal_keeps_media_catalog_and_work() -> Result<(), Error> {
    let root = Sandbox(std::env::temp_dir().join(format!("v3-detach-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir(&root.0)?;
    let db = Arc::new(Database::open_local(root.0.join("db")).await?);
    let c = db.connect().await?;
    c.execute_batch("INSERT INTO notifications(id,name,implementation,settings_json,created_at,updated_at) VALUES('b0df20aa-9e42-4893-a9c0-5fe1e8d8417e','Test','webhook','{}',1,1);
INSERT INTO notification_scopes(notification_id,media_type,on_delete,on_file_delete) SELECT id,'tv',1,1 FROM notifications;
INSERT INTO notification_scopes(notification_id,media_type,on_delete,on_file_delete) SELECT id,'movies',1,1 FROM notifications;
INSERT INTO series(id,tvdb_id,title,path) VALUES(7,777,'TV','/tv/TV'),(8,778,'Other','/tv/Other');
INSERT INTO seasons(series_id,number) VALUES(7,1);
INSERT INTO episode_files(id,series_id,path) VALUES(3,7,'/tv/TV/file.mkv');
INSERT INTO episodes(id,series_id,season,number,title,episode_file_id) VALUES(7,7,1,1,'A',3),(8,7,1,2,'B',3);
INSERT INTO movie_metadata(id,tmdb_id,title) VALUES(81,777,'Film'),(82,778,'Other');
INSERT INTO movies(id,metadata_id,path) VALUES(7,81,'/films/Film'),(8,82,'/films/Other');
INSERT INTO movie_files(id,movie_id,path) VALUES(3,7,'/films/Film/file.mkv');
INSERT INTO file_metadata(media_type,episode_file_id,movie_file_id,size) VALUES('tv',3,NULL,12),('movies',NULL,3,13);
INSERT INTO library_settings(media_type,series_id,movie_id) VALUES('tv',7,NULL),('movies',NULL,7);
INSERT INTO series(id,tvdb_id,title,path) VALUES(9,779,'Keep','/tv/Keep');
INSERT INTO movie_metadata(id,tmdb_id,title) VALUES(83,779,'Keep');
INSERT INTO movies(id,metadata_id,path) VALUES(9,83,'/films/Keep');
CREATE TABLE holder(movie_id INTEGER NOT NULL REFERENCES movies(id));
INSERT INTO holder VALUES(9);
").await?;
    let media = root.0.join("film.mkv");
    let tv_file = root.0.join("show.mkv");
    std::fs::write(&media, b"movie")?;
    std::fs::write(&tv_file, b"episodes")?;
    c.execute(
        "UPDATE movie_files SET path=? WHERE id=3",
        [media.to_str().unwrap()],
    )
    .await?;
    c.execute(
        "UPDATE episode_files SET path=? WHERE id=3",
        [tv_file.to_str().unwrap()],
    )
    .await?;
    let router = hrrdarr::library::router(db.clone())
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
    let tv = format!("{base}/sonarr/api/v3");
    let movie = format!("{base}/radarr/api/v3/movie");
    let native = format!("{base}/api/v1/movies");
    // A malformed option is refused; a missing one means "keep files". Radarr's name for the
    // exclusion is ignored here, as the reference does, so only the TV spelling is checked.
    for path in [
        "series/7?deleteFiles=maybe",
        "series/7?addImportListExclusion=maybe",
    ] {
        assert_eq!(
            client.delete(format!("{tv}/{path}")).send().await?.status(),
            400
        );
    }
    // Seed a real retained refresh without requiring the independent command API.
    c.execute("INSERT INTO metadata_refresh_commands(id,name,media_type,series_id,external_id,next_attempt_at,created_at) VALUES('e1d7e11e-7426-41f4-993d-f9bfb4808968','refresh_series','tv',8,778,1,1)",()).await?;
    write(
        client.delete(format!("{tv}/series/editor")),
        json!({"seriesIds":[7,8],"deleteFiles":false}),
        409,
    )
    .await;
    assert_eq!(
        count(
            &c,
            "SELECT count(*) FROM metadata_refresh_commands WHERE series_id=8 AND status='queued'"
        )
        .await,
        1
    );
    assert_eq!(count(&c, "SELECT count(*) FROM episodes").await, 2);
    // Reasoning: an import that never started stopped a removal until #383, and this case used one.
    // The holder of movie 9 fails the final FK check instead. Earlier association
    // deletions, notifications and guard rows must roll back for the whole batch.
    write(
        client.delete(format!("{native}/bulk")),
        json!({"ids":[7,9],"delete_files":false}),
        409,
    )
    .await;
    assert_eq!(
        count(&c, "SELECT count(*) FROM membership_removal_guard").await,
        0
    );
    assert_eq!(count(&c, "SELECT count(*) FROM library_settings").await, 2);
    assert_eq!(count(&c, "SELECT count(*) FROM file_metadata").await, 2);
    assert_eq!(
        count(&c, "SELECT count(*) FROM notification_events").await,
        0
    );
    // A terminal command still needs its owner until the worker settles its journal.
    // The same numeric ID in TV must remain removable.
    c.execute_batch("INSERT INTO rename_commands(id,name,media_type,next_attempt_at,created_at)
        VALUES('fa4cce24-2980-4d13-bdb9-35187c7b466f','rename_movie','movies',1,1);
        UPDATE rename_commands SET status='running',attempts=1,started_at=1;
        INSERT INTO rename_command_targets(command_id,ordinal,movie_id) SELECT id,0,7 FROM rename_commands;
        INSERT INTO rename_items(command_id,kind,movie_id,file_id,old_path,new_path,identity_json)
        SELECT id,'file',7,3,'/old.mkv','/new.mkv','{}' FROM rename_commands;
        UPDATE rename_commands SET status='failed',completed_at=2,error_code='interrupted';").await?;
    write(
        client.delete(format!("{native}/bulk")),
        json!({"ids":[8,7],"delete_files":false}),
        409,
    )
    .await;
    assert_eq!(count(&c, "SELECT count(*) FROM movies").await, 3);
    assert_eq!(
        client
            .delete(format!("{tv}/series/7"))
            .send()
            .await?
            .status(),
        200
    );
    assert_eq!(count(&c, "SELECT count(*) FROM movies WHERE id=7").await, 1);
    assert_eq!(count(&c, "SELECT count(*) FROM movie_files").await, 1);
    c.execute(
        "UPDATE rename_items SET state='rolled_back' WHERE movie_id=7",
        (),
    )
    .await?;
    write(
        client.delete(format!("{movie}/editor")),
        json!({"movieIds":[7]}),
        200,
    )
    .await;
    assert_eq!(count(&c, "SELECT count(*) FROM movie_metadata").await, 3);
    assert_eq!(
        count(
            &c,
            "SELECT count(*) FROM notification_events WHERE kind='delete'"
        )
        .await,
        2
    );
    assert_eq!(
        count(
            &c,
            "SELECT count(*) FROM notification_events WHERE kind='file_delete'"
        )
        .await,
        0
    );
    assert_eq!(count(&c, "SELECT count(*) FROM file_metadata").await, 0);
    assert_eq!(std::fs::read(&media)?, b"movie");
    assert_eq!(std::fs::read(&tv_file)?, b"episodes");
    for path in [format!("{native}/8"), format!("{base}/api/v1/tv/series/9")] {
        write(client.delete(&path), json!({"delete_files":true}), 400).await;
        let reply = client
            .delete(&path)
            .header("content-type", "application/json")
            .body(r#"{"delete_files":false}"#)
            .send()
            .await?;
        assert_eq!(reply.status(), 204);
    }
    // An ordinary file reconciliation still generates a file event.
    c.execute_batch("INSERT INTO movie_files(id,movie_id,path) VALUES(4,9,'/films/Keep/test.mkv');DELETE FROM movie_files WHERE id=4;").await?;
    assert_eq!(
        count(
            &c,
            "SELECT count(*) FROM notification_events WHERE kind='file_delete'"
        )
        .await,
        1
    );
    assert!(
        c.query("PRAGMA foreign_key_check", ())
            .await?
            .next()
            .await?
            .is_none()
    );
    Ok(())
}

/// The forms cleanup tools send: files and exclusions together, more files than one deletion batch,
/// and more titles than the native editor accepts.
#[tokio::test]
async fn titles_can_be_removed_with_their_files_and_excluded() -> Result<(), Error> {
    let root = Sandbox(std::env::temp_dir().join(format!("v3-purge-{}", uuid::Uuid::new_v4())));
    let (shows, films, bin) = (root.0.join("tv"), root.0.join("films"), root.0.join("bin"));
    std::fs::create_dir_all(shows.join("Long"))?;
    std::fs::create_dir_all(films.join("Film"))?;
    std::fs::create_dir_all(films.join("Busy"))?;
    std::fs::create_dir(&bin)?;
    let db = Arc::new(Database::open_local(root.0.join("db")).await?);
    let c = db.connect().await?;
    for (media, path) in [("tv", &shows), ("movies", &films)] {
        c.execute(
            "INSERT INTO root_folders(media_type,path) VALUES(?,?)",
            libsql::params![media, path.to_str().unwrap()],
        )
        .await?;
    }
    c.execute(
        "UPDATE recycle_bin_settings SET path=?,revision=revision+1 WHERE media_type='tv'",
        [bin.to_str().unwrap()],
    )
    .await?;
    let (show, film, busy) = (shows.join("Long"), films.join("Film"), films.join("Busy"));
    c.execute_batch(&format!(
        "INSERT INTO series(id,tvdb_id,title,path) VALUES(1,71,'Long','{}');
         INSERT INTO seasons(series_id,number) VALUES(1,1);
         INSERT INTO movie_metadata(id,tmdb_id,title,year) VALUES(1,81,'Film',2020),(2,82,'Busy',2021);
         INSERT INTO movies(id,metadata_id,path) VALUES(1,1,'{}'),(2,2,'{}');",
        show.display(),
        film.display(),
        busy.display()
    ))
    .await?;
    let episodes = 120;
    for n in 1..=episodes {
        let path = show.join(format!("{n}.mkv"));
        std::fs::write(&path, format!("episode {n}"))?;
        c.execute(
            "INSERT INTO episode_files(id,series_id,path) VALUES(?,1,?)",
            libsql::params![n, path.to_str().unwrap()],
        )
        .await?;
        c.execute(
            "INSERT INTO episodes(series_id,season,number,title,episode_file_id) VALUES(1,1,?1,'E',?1)",
            [n],
        )
        .await?;
    }
    for (id, folder) in [(1, &film), (2, &busy)] {
        let path = folder.join("Film.mkv");
        std::fs::write(&path, "movie")?;
        c.execute(
            "INSERT INTO movie_files(id,movie_id,path) VALUES(?1,?1,?2)",
            libsql::params![id, path.to_str().unwrap()],
        )
        .await?;
    }
    c.execute("INSERT INTO metadata_refresh_commands(id,name,media_type,movie_id,metadata_id,external_id,next_attempt_at,created_at) VALUES('e1d7e11e-7426-41f4-993d-f9bfb4808968','refresh_movie','movies',2,2,82,1,1)",()).await?;
    let router = Router::new()
        .nest("/sonarr", v3::router(db.clone(), MediaDomain::Tv))
        .nest("/radarr", v3::router(db, MediaDomain::Movies));
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", socket.local_addr()?);
    let _server = Listener(tokio::spawn(async move {
        axum::serve(socket, router).await.unwrap()
    }));
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(60))
        .no_proxy()
        .build()?;
    let editor = format!("{base}/radarr/api/v3/movie/editor");

    // One title in use stops the request before any file of the others is touched.
    write(
        client.delete(&editor),
        json!({"movieIds":[1,2],"deleteFiles":true,"addImportExclusion":true}),
        409,
    )
    .await;
    assert!(film.join("Film.mkv").is_file() && busy.join("Film.mkv").is_file());
    assert_eq!(count(&c, "SELECT count(*) FROM movies").await, 2);
    assert_eq!(
        count(&c, "SELECT count(*) FROM import_list_exclusions").await,
        0
    );

    // Without a recycle bin the file is deleted, and the title cannot come back from a list.
    let reply = client
        .delete(format!(
            "{base}/radarr/api/v3/movie/1?deleteFiles=true&addImportExclusion=true"
        ))
        .send()
        .await?;
    assert_eq!(reply.status(), 200, "{}", reply.text().await?);
    assert!(!film.join("Film.mkv").exists());
    assert_eq!(count(&c, "SELECT count(*) FROM movies WHERE id=1").await, 0);
    assert_eq!(
        count(
            &c,
            "SELECT count(*) FROM import_list_exclusions WHERE media_type='movies' AND external_id=81"
        )
        .await,
        1
    );

    // More files than one deletion batch; every one ends up in the recycle bin. Seerr sends
    // Radarr's name for the exclusion to Sonarr as well.
    let reply = client
        .delete(format!(
            "{base}/sonarr/api/v3/series/1?deleteFiles=true&addImportExclusion=false"
        ))
        .send()
        .await?;
    assert_eq!(reply.status(), 200, "{}", reply.text().await?);
    assert_eq!(count(&c, "SELECT count(*) FROM series").await, 0);
    for n in 1..=episodes {
        assert!(!show.join(format!("{n}.mkv")).exists());
        assert_eq!(
            std::fs::read_to_string(bin.join(format!("Long/{n}.mkv")))?,
            format!("episode {n}")
        );
    }

    // Large selections go together or not at all.
    c.execute_batch(
        "WITH RECURSIVE n(i) AS (SELECT 1000 UNION ALL SELECT i+1 FROM n WHERE i<1599)
         INSERT INTO movie_metadata(id,tmdb_id,title) SELECT i,i,'M'||i FROM n;
         INSERT INTO movies(id,metadata_id,path) SELECT id,id,'/films/'||id FROM movie_metadata WHERE id>=1000;",
    )
    .await?;
    let mut ids: Vec<i64> = (1000..1600).collect();
    ids.push(9999);
    write(client.delete(&editor), json!({"movieIds":ids}), 404).await;
    assert_eq!(count(&c, "SELECT count(*) FROM movies").await, 601);
    ids.pop();
    write(client.delete(&editor), json!({"movieIds":ids}), 200).await;
    assert_eq!(count(&c, "SELECT count(*) FROM movies").await, 1);
    Ok(())
}

mod retirement;
