use super::*;

#[tokio::test]
async fn movie_companions_are_read_only_and_scoped_to_the_movie_mount() -> Result<(), Error> {
    let sandbox = Sandbox(std::env::temp_dir().join(format!("v3-extras-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir(&sandbox.0)?;
    let db = Arc::new(Database::open_local(sandbox.0.join("instance.db")).await?);
    let conn = db.connect().await?;
    let folder = sandbox.0.join("sidecars");
    std::fs::create_dir(&folder)?;
    conn.execute("INSERT INTO movie_metadata(id,title) VALUES(82,'Film')", ())
        .await?;
    conn.execute(
        "INSERT INTO movies(id,metadata_id,path) VALUES(999,82,?)",
        [folder.to_str().unwrap()],
    )
    .await?;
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
    // Only the pinned Radarr API declares ExtraFile. TV has a native file route.
    assert_eq!(
        client
            .get(format!("{base}/sonarr/api/v3/extrafile?seriesId=999"))
            .send()
            .await?
            .status(),
        404
    );
    let url = |query: &str| format!("{base}/radarr/api/v3/extrafile?{query}");
    for invalid in ["seriesId=999", "movieId=999&movieId=998", "movieId=0", ""] {
        response(&client, &url(invalid), 400).await;
    }
    response(&client, &url("movieId=998"), 404).await;
    let endpoint = url("movieId=999");
    // A movie without a file has no companions, even in a populated directory.
    for name in [
        "film.mkv",
        "film.en.srt",
        "film.nfo",
        "unrelated.srt",
        "film.txt",
        "film.sfv",
    ] {
        std::fs::write(folder.join(name), b"fixture")?;
    }
    std::os::unix::fs::symlink(folder.join("film.en.srt"), folder.join("film.link.srt"))?;
    assert_eq!(response(&client, &endpoint, 200).await, json!([]));
    conn.execute(
        "INSERT INTO movie_files(id,movie_id,path) VALUES(77,999,?)",
        [folder.join("film.mkv").to_str().unwrap()],
    )
    .await?;
    let extras = response(&client, &endpoint, 200).await;
    assert_eq!(response(&client, &endpoint, 200).await, extras);
    assert!(!extras.to_string().contains(folder.to_str().unwrap()));
    let items = extras.as_array().unwrap();
    assert_eq!(items.len(), 4);
    let mut ids = std::collections::BTreeSet::new();
    // The pinned subtitle inventory includes .txt. Checksums have a separate kind.
    for (name, kind, extension, languages) in [
        ("film.txt", "subtitle", ".txt", json!([])),
        ("film.en.srt", "subtitle", ".srt", json!(["en"])),
        ("film.sfv", "other", ".sfv", json!([])),
        ("film.nfo", "metadata", ".nfo", json!([])),
    ] {
        let item = items.iter().find(|e| e["relativePath"] == name).unwrap();
        assert_eq!(item["movieId"], 999);
        assert_eq!(item["movieFileId"], 77);
        assert_eq!(item["type"], kind);
        assert_eq!(item["extension"], extension);
        assert_eq!(item["languageTags"], languages);
        let id = item["id"].as_i64().unwrap();
        assert!((1..=i64::from(i32::MAX)).contains(&id) && ids.insert(id));
    }
    assert_eq!(client.delete(&endpoint).send().await?.status(), 405);
    conn.execute("INSERT INTO metadata_files(path,media_type,implementation,owner_id,sha256,written_at) VALUES(?,'movies','kodi',999,lower(hex(zeroblob(32))),1)", [folder.join("movie.nfo").to_str().unwrap()]).await?;
    std::fs::create_dir(folder.join("Subs"))?;
    std::fs::write(folder.join("Subs/film.fr.srt"), b"fixture")?;
    std::fs::write(folder.join("poster.jpg"), b"fixture")?;
    let found = response(&client, &endpoint, 200).await;
    for path in ["movie.nfo", "poster.jpg", "Subs/film.fr.srt"] {
        assert!(
            found
                .as_array()
                .unwrap()
                .iter()
                .any(|row| row["relativePath"] == path)
        );
    }
    // Offline reads also return companion records without a supporting rename receipt.
    conn.execute("INSERT INTO subtitle_files(media_type,movie_id,movie_file_id,relative_path,extension) VALUES('movies',999,77,'film.is.srt','.srt')",()).await?;
    std::fs::remove_file(folder.join("film.mkv"))?;
    let offline = response(&client, &endpoint, 200).await;
    assert!(
        offline
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["relativePath"] == "film.is.srt" && row["type"] == "subtitle")
    );
    assert!(
        offline
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["relativePath"] == "movie.nfo")
    );
    Ok(())
}
