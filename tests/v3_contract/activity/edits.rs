//! Round-trip changes through scoped HTTP routes and check write rejection against real state.
use super::*;
use reqwest::{Client, RequestBuilder};

async fn send(request: RequestBuilder, body: Value, expected: u16) -> Value {
    let reply = request
        .header("Content-Type", "application/json")
        .body(body.to_string())
        .send()
        .await
        .unwrap();
    let code = reply.status().as_u16();
    let bytes = reply.bytes().await.unwrap();
    assert_eq!(code, expected, "{}", String::from_utf8_lossy(&bytes));
    if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap()
    }
}

#[tokio::test]
async fn sonarr_decision_edits() -> Result<(), Error> {
    check_edits(true).await
}
#[tokio::test]
async fn radarr_decision_edits() -> Result<(), Error> {
    check_edits(false).await
}
async fn check_edits(tv: bool) -> Result<(), Error> {
    let dir = Temp(std::env::temp_dir().join(format!("v3-edits-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir(&dir.0)?;
    let db = Arc::new(Database::open_local(dir.0.join("db")).await?);
    // Exercise V3 tagged creation before either global fallback has been saved (#366).
    db.connect().await?.execute_batch("INSERT INTO tags(id,media_type,label)VALUES(1,'tv','a'),(2,'movies','b'),(3,'tv','c'),(4,'movies','d');").await?;
    let router = Router::new()
        .merge(hrrdarr::release_profiles::router(db.clone()))
        .nest("/sonarr", v3::router(db.clone(), MediaDomain::Tv))
        .nest("/radarr", v3::router(db, MediaDomain::Movies));
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let (own, foreign, tag) = if tv {
        ("sonarr", "radarr", 1)
    } else {
        ("radarr", "sonarr", 2)
    };
    let base = format!("http://{}", socket.local_addr()?);
    let api = format!("{base}/{own}/api/v3");
    let other = format!("{base}/{foreign}/api/v3");
    let _server = Server(tokio::spawn(async move {
        axum::serve(socket, router).await.unwrap()
    }));
    let client = Client::builder()
        .timeout(Duration::from_secs(12))
        .no_proxy()
        .build()?;
    let read = |path: &str| get(&client, format!("{api}/{path}"), 200);
    let sizes = format!("{api}/qualitydefinition");
    let mut size = read("qualitydefinition/1").await;
    let original = get(&client, format!("{other}/qualitydefinition/1"), 200).await;
    get(&client, format!("{sizes}/9999"), 404).await;
    size["title"] = json!("Edited quality");
    let saved = send(client.put(format!("{sizes}/1")), size.clone(), 202).await;
    assert_eq!(saved["title"], "Edited quality");
    send(client.put(format!("{sizes}/2")), size.clone(), 400).await;
    size["title"] = json!("Bulk quality");
    send(
        client.put(format!("{sizes}/update")),
        json!([size, size]),
        400,
    )
    .await;
    assert_eq!(read("qualitydefinition/1").await, saved);
    // Sonarr's pinned controller returns Accepted despite its 200 inventory.
    // Radarr explicitly returns OK. Both project the complete saved catalog.
    let saved = send(
        client.put(format!("{sizes}/update")),
        json!([size]),
        if tv { 202 } else { 200 },
    )
    .await;
    assert_eq!(saved, read("qualitydefinition").await);
    assert_eq!(read("qualitydefinition/1").await["title"], "Bulk quality");
    assert_eq!(
        get(&client, format!("{other}/qualitydefinition/1"), 200).await,
        original
    );

    let delays = format!("{api}/delayprofile");
    let mut delay = read("delayprofile").await[0].clone();
    let global = delay["id"].as_i64().unwrap();
    delay["id"] = json!(0);
    delay["tags"] = json!([3 - tag]);
    send(client.post(&delays), delay.clone(), 400).await;
    delay["tags"] = json!([tag]);
    let mut created = send(client.post(&delays), delay.clone(), 201).await;
    let id = created["id"].as_i64().unwrap();
    created["usenetDelay"] = json!(15);
    let saved = send(client.put(format!("{delays}/{id}")), created.clone(), 202).await;
    assert_eq!(saved["usenetDelay"], 15);
    send(client.put(format!("{delays}/{global}")), created, 400).await;
    delay["tags"] = json!([tag + 2]);
    let second = send(client.post(&delays), delay, 201).await;
    let after = second["id"].as_i64().unwrap();
    send(
        client.put(format!("{delays}/reorder/{id}?after={id}")),
        Value::Null,
        400,
    )
    .await;
    let reordered = send(
        client.put(format!("{delays}/reorder/{id}?after={after}")),
        Value::Null,
        200,
    )
    .await;
    assert_eq!(reordered[0]["id"], after);
    assert_eq!(reordered[1]["id"], id);
    assert_eq!(reordered[2]["id"], global);
    // A profile keeps ownership through reordering and loses it on deletion.
    let details = format!("tag/detail/{tag}");
    assert_eq!(read(&details).await["delayProfileIds"], json!([id]));
    send(
        client.delete(format!("{delays}/{global}")),
        Value::Null,
        409,
    )
    .await;
    send(client.delete(format!("{delays}/{id}")), Value::Null, 200).await;
    get(&client, format!("{delays}/{id}"), 404).await;
    send(
        client.put(format!("{delays}/reorder/{id}")),
        Value::Null,
        404,
    )
    .await;
    assert_eq!(read(&details).await["delayProfileIds"], json!([]));

    let releases = format!("{api}/releaseprofile");
    let mut release = json!({"name":"Test","enabled":true,"required":["web"],"ignored":[],"tags":[tag],"indexerId":1});
    send(client.post(&releases), release.clone(), 400).await;
    release["indexerId"] = json!(0);
    if tv {
        release["excludedTags"] = json!([tag + 2]);
        release["airDateRestriction"] = json!(true);
        release["airDateGracePeriod"] = json!(3);
        release["allowSeasonPackWithoutAllEpisodesAired"] = json!(true);
    } else {
        let mut pack = release.clone();
        pack["allowSeasonPackWithoutAllEpisodesAired"] = json!(true);
        send(client.post(&releases), pack, 400).await;
    }
    let mut created = send(client.post(&releases), release, 201).await;
    let id = created["id"].as_i64().unwrap();
    created["ignored"] = json!(["demo"]);
    send(
        client.put(format!("{releases}/{}", id + 1)),
        created.clone(),
        400,
    )
    .await;
    send(client.put(format!("{releases}/{id}")), created.clone(), 202).await;
    assert_eq!(read(&format!("releaseprofile/{id}")).await, created);
    // The comma-separated form is accepted on write and always returned as an array.
    let mut joined = created.clone();
    joined["required"] = json!("x265, HEVC,");
    joined["ignored"] = json!("");
    let saved = send(client.put(format!("{releases}/{id}")), joined, 202).await;
    assert_eq!(saved["required"], json!(["x265", "HEVC"]));
    assert_eq!(saved["ignored"], json!([]));
    let mut wrong = created.clone();
    wrong["required"] = json!(5);
    let wrong = send(client.put(format!("{releases}/{id}")), wrong, 400).await;
    assert_eq!(wrong[0]["propertyName"], "required");
    let assignment = if tv {
        "restrictionIds"
    } else {
        "releaseProfileIds"
    };
    assert_eq!(read(&details).await[assignment], json!([id]));
    if tv {
        let native = format!("{base}/api/v1/tv/release-profiles/{id}");
        let saved = get(&client, native, 200).await;
        assert_eq!(saved["profile"]["air_date_restriction"], true);
        assert_eq!(saved["profile"]["air_date_grace_period_days"], 3);
        assert_eq!(
            saved["profile"]["allow_season_pack_without_all_episodes_aired"],
            true
        );
        let excluded = read(&format!("tag/detail/{}", tag + 2)).await;
        assert_eq!(excluded["excludedReleaseProfileIds"], json!([id]));
        assert_eq!(excluded["restrictionIds"], json!([]));
    }
    send(
        client.delete(format!("{other}/releaseprofile/{id}")),
        Value::Null,
        404,
    )
    .await;
    send(client.delete(format!("{releases}/{id}")), Value::Null, 200).await;
    get(&client, format!("{releases}/{id}"), 404).await;
    assert_eq!(read("releaseprofile").await, json!([]));
    assert_eq!(read(&details).await[assignment], json!([]));
    Ok(())
}
