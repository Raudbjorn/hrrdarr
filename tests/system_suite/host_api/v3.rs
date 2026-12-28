use super::*;
use hrrdarr::{db::Error, host::auth::Auth};
use std::sync::Arc;

#[tokio::test]
async fn client_entry_points_keep_rotated_keys_scoped_and_out_of_logs_after_restart()
-> Result<(), Error> {
    let scratch = Scratch::new();
    let path = scratch.0.join("db");
    Auth::initialize(Arc::new(Database::open_local(&path).await?), true).await?;
    let spawn = || Process::spawn(&scratch.0, OsStr::new("127.0.0.1:0"), None);
    let mut first = spawn();
    let origin = first.ready().await;
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(20))
        .build()?;
    let post = |route: &str, body: Value| {
        client
            .post(format!("{origin}/api/v1/auth/{route}"))
            .header("origin", &origin)
            .header("content-type", "application/json")
            .body(body.to_string())
    };
    let setup = post(
        "setup",
        json!({
            "username":"fixture","password":uuid::Uuid::new_v4().to_string(),
            "setup_token":std::fs::read_to_string(path.with_added_extension("setup"))?.trim()
        }),
    )
    .send()
    .await?
    .error_for_status()?;
    let cookie = setup.headers()["set-cookie"]
        .to_str()?
        .split(';')
        .next()
        .unwrap()
        .to_owned();
    let session: Value = serde_json::from_slice(&setup.bytes().await?)?;
    let rotate = async |app: &str, revision: i64| -> Result<String, Error> {
        let grant = post(
            &format!("keys/{app}/rotate"),
            json!({"expected_revision":revision}),
        )
        .header("cookie", &cookie)
        .header("x-csrf-token", session["csrf_token"].as_str().unwrap())
        .send()
        .await?
        .error_for_status()?;
        let data: Value = serde_json::from_slice(&grant.bytes().await?)?;
        Ok(data["key"].as_str().unwrap().to_owned())
    };
    let native = rotate("native", 0).await?;
    let tv = rotate("sonarr", 0).await?;
    let retired = rotate("radarr", 0).await?;
    let feed = async |base: &str, app: &str, key: &str| {
        client
            .get(format!(
                "{base}/{app}/feed/v3/calendar/{app}.ics?apikey={key}"
            ))
            .send()
            .await
            .map_err(reqwest::Error::without_url)
    };
    assert_eq!(feed(&origin, "radarr", &retired).await?.status(), 200);
    let movies = rotate("radarr", 1).await?;
    let keys = [&native, &tv, &retired, &movies];
    let clean = |text: &str| assert!(keys.iter().all(|key| !text.contains(key.as_str())));
    clean(&first.output());
    drop(first);

    let mut second = spawn();
    let base = second.ready().await;
    let get = |url: &str, key: &str| client.get(url).header("x-api-key", key).send();
    assert_eq!(feed(&base, "radarr", &retired).await?.status(), 401);
    let host = format!("{base}/api/v1/config/host");
    assert_eq!(client.get(&host).send().await?.status(), 401);
    assert_eq!(get(&host, &native).await?.status(), 200);
    // Calendar subscription URLs must not enable query credentials for the native API.
    let forbidden = client
        .get(format!("{host}?apikey={native}"))
        .send()
        .await
        .map_err(reqwest::Error::without_url)?;
    assert_eq!(forbidden.status(), 403);
    clean(
        &forbidden
            .text()
            .await
            .map_err(reqwest::Error::without_url)?,
    );
    for (app, name, own, other) in [
        ("sonarr", "Sonarr", &tv, &movies),
        ("radarr", "Radarr", &movies, &tv),
    ] {
        assert_eq!(get(&host, own).await?.status(), 401);
        for (route, expected) in [
            ("api", json!({"current":"v3","deprecated":[]})),
            ("ping", json!({"status":"OK"})),
        ] {
            let url = format!("{base}/{app}/{route}");
            // Uptime checks reach ping without a key (#304); everything else needs its own.
            let refused = if route == "ping" { 200 } else { 401 };
            assert_eq!(client.get(&url).send().await?.status(), refused);
            assert_eq!(get(&url, other).await?.status(), refused);
            let reply = get(&url, own).await?.error_for_status()?;
            assert_eq!(reply.headers()["cache-control"], "no-store");
            let body = reply.text().await?;
            clean(&body);
            assert_eq!(serde_json::from_str::<Value>(&body)?, expected);
        }
        let calendar = feed(&base, app, own).await?;
        assert_eq!(calendar.status(), 200);
        let text = calendar.text().await.map_err(reqwest::Error::without_url)?;
        assert!(text.contains(&format!("X-WR-CALNAME:{name}\r\n")));
        clean(&text);
        let log = get(
            &format!("{base}/{app}/api/v3/log/file/application.txt"),
            own,
        )
        .await?
        .error_for_status()?
        .text()
        .await?;
        assert!(!log.is_empty());
        clean(&log);
    }
    clean(&second.output());
    Ok(())
}
