use super::*;

/// Clients show these bodies as they are, so each refusal must say what to change.
#[tokio::test]
async fn refusals_carry_the_reason_and_the_field() -> Result<(), Error> {
    let _guard = ROOT_FIXTURES.lock().await;
    let root = Sandbox(std::env::temp_dir().join(format!("v3-fail-{}", uuid::Uuid::new_v4())));
    let library = root.0.join("library");
    std::fs::create_dir_all(&library)?;
    let db = Arc::new(Database::open_local(root.0.join("db")).await?);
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
    for (mount, list) in [("sonarr", "series"), ("radarr", "movie")] {
        let api = format!("{base}/{mount}/api/v3");
        let roots = format!("{api}/rootfolder");
        write(client.post(&roots), json!({"path":library}), 201).await;

        let duplicate = write(client.post(&roots), json!({"path":library}), 409).await;
        assert_eq!(duplicate["errorCode"], "root_exists");
        assert_eq!(
            duplicate["message"],
            "This path is already registered as a root folder."
        );
        let absent = json!({"path":root.0.join("absent")});
        let absent = write(client.post(&roots), absent, 400).await;
        assert_eq!(absent[0]["propertyName"], "Path");
        assert_eq!(absent[0]["errorCode"], "root_unavailable_or_not_writable");
        assert_eq!(absent[0]["severity"], "error");

        let query = response(&client, &format!("{api}/{list}?media_type=tv"), 400).await;
        assert_eq!(query[0]["propertyName"], "media_type");
        let body = json!({"label":"kept","unexpected":true});
        let body = write(client.post(format!("{api}/tag")), body, 400).await;
        assert_eq!(body[0]["propertyName"], "unexpected");

        // A wrong type names the field and the expected type, never the value that was sent.
        let typed = json!({"label":{"secret-sentinel":1}});
        let typed = write(client.post(format!("{api}/tag")), typed, 400).await;
        assert_eq!(typed[0]["propertyName"], "label");
        assert!(!typed.to_string().contains("secret-sentinel"));

        // The library routes share one body helper; it reports decoding errors the same way.
        let shape = write(client.post(&roots), json!([]), 400).await;
        assert_eq!(shape[0]["errorCode"], "invalid_body");
        assert_eq!(shape[0]["severity"], "error");

        let missing = response(&client, &format!("{api}/{list}/99"), 404).await;
        assert_eq!(missing, json!({"message":"Resource not found"}));
    }
    // The range limit is stated instead of a bare "Invalid request" (#362).
    let range = format!("{base}/radarr/api/v3/calendar?start=2026-01-01&end=2027-01-31");
    let range = response(&client, &range, 400).await;
    assert_eq!(
        range[0]["errorMessage"],
        "window must not exceed 366 calendar dates"
    );
    Ok(())
}
