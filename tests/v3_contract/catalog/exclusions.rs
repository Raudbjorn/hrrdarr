use super::*;

#[tokio::test]
async fn exclusions_are_typed_atomic_and_replayable() -> Result<(), Error> {
    let dir = Sandbox(std::env::temp_dir().join(format!("v3-exclusions-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir(&dir.0)?;
    let db = Arc::new(Database::open_local(dir.0.join("db")).await?);
    let router = Router::new()
        .nest("/sonarr", v3::router(db.clone(), MediaDomain::Tv))
        .nest("/radarr", v3::router(db.clone(), MediaDomain::Movies));
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let tv = format!(
        "http://{}/sonarr/api/v3/importlistexclusion",
        socket.local_addr()?
    );
    let films = format!("http://{}/radarr/api/v3/exclusions", socket.local_addr()?);
    let _server = Listener(tokio::spawn(async move {
        axum::serve(socket, router).await.unwrap();
    }));
    let http = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(8))
        .build()?;
    let series = json!({"tvdbId":777,"title":"Series"});
    let movie = json!({"tmdbId":777,"movieTitle":"Film","movieYear":2000});
    let show = write(http.post(&tv), series.clone(), 201).await;
    let film = write(http.post(&films), movie.clone(), 201).await;
    assert_ne!(show["id"], film["id"]);
    assert_eq!(write(http.post(&tv), series.clone(), 201).await, show);
    write(http.post(&tv), movie.clone(), 400).await;
    write(http.post(&films), series, 400).await;
    let send = |request: reqwest::RequestBuilder, payload: Value| {
        request
            .header("content-type", "application/json")
            .body(payload.to_string())
            .send()
    };
    for (base, own, other, key) in [
        (&tv, &show, &film, "title"),
        (&films, &film, &show, "movieTitle"),
    ] {
        let detail = format!("{base}/{}", own["id"]);
        let foreign = format!("{base}/{}", other["id"]);
        assert_eq!(response(&http, &detail, 200).await, *own);
        response(&http, &foreign, 404).await;
        assert_eq!(http.delete(&foreign).send().await?.status(), 404);
        response(&http, &format!("{base}?media_type=tv"), 400).await;
        response(&http, &format!("{base}/paged?pageSize=0"), 400).await;
        response(&http, &format!("{base}/paged?pageSize=501"), 400).await;
        response(&http, &format!("{base}/paged?sortDirection=default"), 400).await;
        // Sorting accepts only this domain's keys and the two directions; a
        // sibling key or an unknown direction is rejected before any read.
        response(&http, &format!("{base}/paged?sortDirection=sideways"), 400).await;
        response(&http, &format!("{base}/paged?sortKey=bogus"), 400).await;
        let foreign_keys: &[&str] = if key == "title" {
            &["movieTitle", "tmdbId", "movieYear"]
        } else {
            &["title", "tvdbId"]
        };
        for bad_key in foreign_keys {
            response(&http, &format!("{base}/paged?sortKey={bad_key}"), 400).await;
        }
        let own_key = if key == "title" {
            "tvdbId"
        } else {
            "movieYear"
        };
        response(
            &http,
            &format!("{base}/paged?sortKey={own_key}&sortDirection=descending"),
            200,
        )
        .await;
        let mut mismatch = own.clone();
        mismatch["id"] = other["id"].clone();
        write(http.put(&detail), mismatch, 400).await;
        assert_eq!(response(&http, &detail, 200).await, *own);
        let mut update = own.clone();
        update[key] = json!("Edited");
        assert_eq!(write(http.put(&detail), update.clone(), 202).await, update);
        let batch = format!("{base}/bulk");
        let mixed = json!({"ids":[own["id"],other["id"]]});
        assert_eq!(send(http.delete(batch), mixed).await?.status(), 404);
        assert_eq!(
            response(&http, &format!("{base}/paged?pageSize=1"), 200).await["records"][0],
            update
        );
    }
    let extra = json!({"tmdbId":778,"movieTitle":"Another","movieYear":2001});
    let bulk = format!("{films}/bulk");
    // The second record conflicts with the edited title. No prefix can commit.
    assert_eq!(
        send(http.post(&bulk), json!([extra, movie]))
            .await?
            .status(),
        409
    );
    assert_eq!(
        response(&http, &films, 200).await.as_array().unwrap().len(),
        1
    );
    let saved = write(http.post(&bulk), json!([extra]), 200).await;
    let page = response(
        &http,
        &format!("{films}/paged?pageSize=1&sortKey=movieTitle&sortDirection=ascending"),
        200,
    )
    .await;
    assert_eq!(page["totalRecords"], 2);
    assert_eq!(page["records"][0]["tmdbId"], 778);
    assert_eq!(saved, page["records"]);
    assert_eq!(
        send(
            http.delete(&bulk),
            json!({"ids":[film["id"],page["records"][0]["id"]]})
        )
        .await?
        .status(),
        200
    );
    assert_eq!(response(&http, &films, 200).await, json!([]));
    let spare = write(
        http.post(&tv),
        json!({"tvdbId":778,"title":"Another series"}),
        201,
    )
    .await;
    assert_eq!(
        send(
            http.delete(format!("{tv}/bulk")),
            json!({"ids":[spare["id"]]})
        )
        .await?
        .status(),
        200
    );
    response(&http, &format!("{tv}/{}", spare["id"]), 404).await;
    let film = write(
        http.post(&films),
        json!({"tmdbId":779,"movieTitle":"Last","movieYear":2010}),
        201,
    )
    .await;
    let path = format!("{films}/{}", film["id"]);
    assert_eq!(http.delete(&path).send().await?.status(), 200);
    response(&http, &path, 404).await;
    assert_eq!(
        http.delete(format!("{tv}/{}", show["id"]))
            .send()
            .await?
            .status(),
        200
    );
    assert_eq!(response(&http, &tv, 200).await, json!([]));

    // The array has no page limit. Increasing titles distinguish newest ID from title order.
    let conn = db.connect().await?;
    for (base, domain, external) in [(&tv, "tv", "tvdbId"), (&films, "movies", "tmdbId")] {
        conn.execute(
            "WITH RECURSIVE ids(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM ids WHERE n<501)
             INSERT INTO import_list_exclusions(media_type,external_id,title,created_at)
             SELECT ?,n,printf('Item %03d',n),1 FROM ids",
            [domain],
        )
        .await?;
        let all = response(&http, base, 200).await;
        assert_eq!(all.as_array().unwrap().len(), 501);
        let page = response(&http, &format!("{base}/paged"), 200).await;
        assert_eq!(page["sortKey"], "id");
        assert_eq!(page["sortDirection"], "descending");
        assert_eq!(page["totalRecords"], 501);
        assert_eq!(page["records"][0][external], 501);
    }
    Ok(())
}
