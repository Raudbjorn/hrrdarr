use super::*;

#[tokio::test]
async fn credit_selectors_distinguish_library_and_catalog() -> Result<(), Error> {
    let dir = Sandbox(std::env::temp_dir().join(format!("v3-credits-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir(&dir.0)?;
    let db = Arc::new(Database::open_local(dir.0.join("db")).await?);
    let c = db.connect().await?;
    c.execute_batch(r#"
    INSERT INTO movie_metadata(id,tmdb_id,title) VALUES(3,777,'Catalog'),(4,778,'Library');
    INSERT INTO movies(id,metadata_id,path) VALUES(3,4,'/movies/Library');
    INSERT INTO movie_credits(id,metadata_id,credit_tmdb_id,person_tmdb_id,person_name,credit_order,credit_type,images_json)
      VALUES(1,3,'cast1',123,'Artist',0,'cast','[]'),
            (2,4,'crew1',456,'Director',1,'crew','[{"cover_type":"headshot","url":"https://example.invalid/image"}]');
    "#).await?;
    let router = Router::new()
        .nest("/sonarr", v3::router(db.clone(), MediaDomain::Tv))
        .nest("/radarr", v3::router(db, MediaDomain::Movies));
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}/radarr/api/v3/credit", socket.local_addr()?);
    let _server = Listener(tokio::spawn(async move {
        axum::serve(socket, router).await.unwrap();
    }));
    let http = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(8))
        .build()?;
    let crew = response(&http, &format!("{url}?movieId=3"), 200).await;
    assert_eq!(crew[0]["movieMetadataId"], 4);
    assert_eq!(crew[0]["type"], "crew");
    assert_eq!(
        crew[0]["images"][0]["remoteUrl"],
        "https://example.invalid/image"
    );
    assert_eq!(response(&http, &format!("{url}/2"), 200).await, crew[0]);
    let cast = response(&http, &format!("{url}?movieMetadataId=3"), 200).await;
    assert_eq!(cast[0]["type"], "cast");
    assert_eq!(cast[0]["personTmdbId"], 123);
    assert_eq!(
        crew[0]["images"][0]["url"],
        // Catalog artwork must work with the same Radarr credential as its parent.
        "/radarr/MediaCover/person/456/headshot"
    );
    assert_eq!(
        response(&http, &format!("{url}?movieId=3&movieMetadataId=3"), 200).await,
        cast
    );
    c.execute_batch("WITH RECURSIVE n(i) AS (VALUES(3) UNION ALL SELECT i+1 FROM n WHERE i<501)
        INSERT INTO movie_credits(id,metadata_id,credit_tmdb_id,person_tmdb_id,person_name,credit_order,credit_type,images_json)
        SELECT i,3,'cast'||i,i,'Actor',i,'cast','[]' FROM n;").await?;
    assert_eq!(
        response(&http, &url, 200).await.as_array().unwrap().len(),
        501
    );
    response(&http, &format!("{url}/999"), 404).await;
    assert_eq!(
        http.get(url.replace("radarr", "sonarr"))
            .send()
            .await?
            .status(),
        404
    );
    Ok(())
}
