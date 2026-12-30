use super::*;

#[tokio::test]
async fn local_artwork_is_scoped_and_read_only() -> Result<(), Error> {
    let _guard = ROOT_FIXTURES.lock().await;
    let root = Sandbox(std::env::temp_dir().join(format!("v3-covers-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir(&root.0)?;
    let db = Arc::new(Database::open_local(root.0.join("db")).await?);
    let c = db.connect().await?;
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
    c.execute(
        "INSERT INTO movie_metadata(id,tmdb_id,title) VALUES(7,777,'Movie')",
        (),
    )
    .await?;
    for (mount, domain, color) in [("sonarr", "tv", 0_u8), ("radarr", "movies", 255_u8)] {
        let folder = root.0.join(domain).join("Title");
        std::fs::create_dir_all(&folder)?;
        let sql = if domain == "tv" {
            "INSERT INTO series(id,tvdb_id,title,path) VALUES(7,777,'Series',?)"
        } else {
            "INSERT INTO movies(id,metadata_id,path) VALUES(7,7,?)"
        };
        c.execute(sql, [folder.to_str().unwrap()]).await?;
        // One opaque pixel, distinct palette for the two same-ID libraries.
        let gif = [
            71, 73, 70, 56, 57, 97, 1, 0, 1, 0, 128, 0, 0, color, 0, 0, 255, 255, 255, 44, 0, 0, 0,
            0, 1, 0, 1, 0, 0, 2, 2, 68, 1, 0, 59,
        ];
        std::fs::write(folder.join("poster.gif"), gif)?;
        let url = format!("{base}/{mount}/api/v3/mediacover/7");
        response(&client, &format!("{url}/poster.gif"), 404).await;
        c.execute(
            "INSERT INTO root_folders(media_type,path) VALUES(?,?)",
            [domain, folder.parent().unwrap().to_str().unwrap()],
        )
        .await?;
        let reply = client.get(format!("{url}/poster.gif")).send().await?;
        assert_eq!(reply.status(), 200);
        assert_eq!(reply.headers()["content-type"], "image/gif");
        assert_eq!(reply.headers()["x-content-type-options"], "nosniff");
        assert_eq!(reply.bytes().await?.as_ref(), gif.as_slice());

        // A poster grid can have more requests in flight than available file readers.
        let mut grid = tokio::task::JoinSet::new();
        for _ in 0..24 {
            grid.spawn(client.get(format!("{url}/poster.gif")).send());
        }
        while let Some(reply) = grid.join_next().await {
            let reply = reply??;
            assert_eq!(reply.status(), 200);
            assert_eq!(reply.bytes().await?.as_ref(), gif.as_slice());
        }
        std::os::unix::fs::symlink(folder.join("poster.gif"), folder.join("fanart.gif"))?;
        std::fs::write(folder.join("banner.png"), b"incorrect format")?;
        std::fs::write(folder.join("private.gif"), gif)?;
        for name in ["fanart.gif", "banner.png", "private.gif", "..%2Fposter.gif"] {
            response(&client, &format!("{url}/{name}"), 404).await;
        }
        assert_eq!(std::fs::read(folder.join("poster.gif"))?, gif);
    }
    Ok(())
}
