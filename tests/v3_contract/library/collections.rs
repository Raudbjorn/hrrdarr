use super::*;

#[tokio::test]
async fn collections_use_native_policy_and_exclude_movies_before_adoption() -> Result<(), Error> {
    let dir =
        Sandbox(std::env::temp_dir().join(format!("v3-collections-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir(&dir.0)?;
    let db = Arc::new(Database::open_local(dir.0.join("db")).await?);
    let c = db.connect().await?;
    c.execute_batch("
    INSERT INTO movie_metadata(id,tmdb_id,title,year) VALUES(1,101,'Existing',2001),(2,102,'Local',2002),(3,103,'Snapshot',2003),(4,104,'Eligible',2004);
    INSERT INTO movies(id,metadata_id,path) VALUES(2,1,'/movies/Existing');
    INSERT INTO movie_collections(id,tmdb_id,title) VALUES(1,555,'Saga');
    INSERT INTO movie_collection_members(collection_id,metadata_id) VALUES(1,1),(1,2),(1,3),(1,4);

    INSERT INTO movie_import_exclusions(tmdb_id) VALUES(103);
    INSERT INTO import_list_exclusions(media_type,external_id,title,created_at) VALUES('movies',102,'Local',1),('tv',104,'Different domain',1);
    INSERT INTO root_folders(id,media_type,path) VALUES(1,'movies','/movies'),(2,'tv','/shows');
    INSERT INTO quality_profiles(id,media_type,name) VALUES(1,'movies','Film');
    ").await?;
    let router = Router::new()
        .nest("/sonarr", v3::router(db.clone(), MediaDomain::Tv))
        .nest("/radarr", v3::router(db, MediaDomain::Movies));
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}/radarr/api/v3/collection", socket.local_addr()?);
    let _server = Listener(tokio::spawn(async move {
        axum::serve(socket, router).await.unwrap();
    }));
    let http = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(8))
        .build()?;
    let detail = format!("{base}/1");
    // Never fetched or failed graphs expose known movies without a completeness claim.
    assert!(
        response(&http, &detail, 200)
            .await
            .get("missingMovies")
            .is_none()
    );
    c.execute("UPDATE movie_collections SET last_info_sync=strftime('%Y-%m-%dT%H:%M:%SZ','now'),graph_complete=1,metadata_revision=1 WHERE id=1;",()).await?;
    c.execute("UPDATE movie_collection_members SET origin='graph',metadata_revision=1,release_status='released' WHERE collection_id=1;",()).await?;
    c.execute(
        "UPDATE movie_collections SET refresh_failed=1 WHERE id=1",
        (),
    )
    .await?;
    let partial = response(&http, &detail, 200).await;
    assert!(partial.get("missingMovies").is_none());
    assert_eq!(partial["movies"].as_array().unwrap().len(), 4);
    c.execute(
        "UPDATE movie_collections SET refresh_failed=0 WHERE id=1",
        (),
    )
    .await?;
    let mut saga = response(&http, &detail, 200).await;
    assert_eq!(
        response(&http, &format!("{base}?tmdbId=555"), 200).await[0],
        saga
    );
    assert_eq!(response(&http, &base, 200).await, json!([saga]));
    assert_eq!(
        response(&http, &format!("{base}?tmdbId=1"), 200).await,
        json!([])
    );
    response(&http, &format!("{base}?tmdbId=555&tmdbId=1"), 400).await;
    response(&http, &format!("{base}/555"), 404).await;
    response(&http, &format!("{detail}?tmdbId=555"), 400).await;
    write(http.put(&detail), json!({"id":555,"monitored":false}), 400).await;
    write(
        http.put(&base),
        json!({"collectionIds":[1,1],"monitored":true}),
        400,
    )
    .await;
    assert_eq!(saga["missingMovies"], 1);
    assert_eq!(saga["movies"][0]["isExisting"], true);
    assert_eq!(saga["movies"][1]["isExcluded"], true);
    assert_eq!(saga["movies"][2]["isExcluded"], true);
    write(http.put(&detail), json!({"rootFolderPath":"/shows"}), 400).await;
    write(http.put(&detail), json!({"monitored":true}), 409).await;
    write(
        http.put(&base),
        json!({"collectionIds":[1,99],"searchOnAdd":true}),
        404,
    )
    .await;
    assert_eq!(response(&http, &detail, 200).await, saga);
    saga["monitored"] = json!(true);
    saga["rootFolderPath"] = json!("/movies");
    saga["qualityProfileId"] = json!(1);
    saga["minimumAvailability"] = json!("released");
    let adopted = write(http.put(&detail), saga, 202).await;
    assert_eq!(adopted["missingMovies"], 0);
    assert_eq!(adopted["movies"][3]["isExisting"], true);
    assert_eq!(adopted["movies"][1]["isExisting"], false);
    assert_eq!(adopted["movies"][2]["isExisting"], false);
    // An unchanged GET round-trip must not adopt a second membership.
    assert_eq!(
        write(http.put(&detail), adopted.clone(), 202).await,
        adopted
    );
    assert_eq!(response(&http, &detail, 200).await, adopted);
    let batch = write(
        http.put(&base),
        json!({"collectionIds":[1],"monitored":false,"monitorMovies":false}),
        202,
    )
    .await;
    assert_eq!(batch[0]["monitored"], false);
    assert_eq!(
        c.query("SELECT count(*) FROM movies WHERE monitored=1", ())
            .await?
            .next()
            .await?
            .unwrap()
            .get::<i64>(0)?,
        0
    );
    assert_eq!(
        http.get(base.replace("radarr", "sonarr"))
            .send()
            .await?
            .status(),
        404
    );
    Ok(())
}
