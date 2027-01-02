//! Separate Sonarr and Radarr V3 contract tests through HostConfig in headless API-only mode,
//! covering scoped API keys, MediaCover, SignalR, Calendar feeds, RFC 7239 Forwarded, and
//! UrlBase 307 redirects.
use hrrdarr::{
    db::{Database, Error},
    host::HostConfig,
};
use reqwest::{
    Client, StatusCode,
    header::{CACHE_CONTROL, LOCATION},
};
use serde_json::Value;
use std::{net::SocketAddr, path::PathBuf, sync::Arc, time::Duration};

const SONARR_KEY: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const RADARR_KEY: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

struct Sandbox(PathBuf);
impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
struct Server(tokio::task::JoinHandle<()>);
impl Drop for Server {
    fn drop(&mut self) {
        self.0.abort();
    }
}

async fn start_api_only_with_base_and_proxy() -> Result<(Sandbox, Server, String, Client), Error> {
    let dir = Sandbox(std::env::temp_dir().join(format!("v3-api-only-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir(&dir.0)?;
    let db = Arc::new(Database::open_local(dir.0.join("instance.db")).await?);
    let c = db.connect().await?;
    c.execute_batch(
        "INSERT INTO series(id,tvdb_id,title,path) VALUES(1,910001,'Signal Show','/tv/Signal');
         INSERT INTO library_settings(media_type,series_id,series_type,monitor_new_items) VALUES('tv',1,'standard','all');
         INSERT INTO movie_metadata(id,tmdb_id,title,year,status) VALUES(1,910002,'Signal Film',2025,'released');
         INSERT INTO movies(id,metadata_id,path) VALUES(1,1,'/movies/Signal');
         INSERT INTO library_settings(media_type,movie_id,minimum_availability) VALUES('movies',1,'released');",
    )
    .await?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let bound = listener.local_addr()?;
    let config = HostConfig::from_values_with_trusted_networks(
        None,
        Some("127.0.0.1,media.example"),
        Some("127.0.0.1/32"),
    )?
    .with_url_base("/arr")?
    .with_api_keys(Some(SONARR_KEY), Some(RADARR_KEY))?;
    let app = config
        .apply_with_identity(axum::Router::new(), bound, db)
        .await?;
    let app = hrrdarr::v3::any_case(app, "/arr");
    let server = Server(tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .unwrap();
    }));
    let client = Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(15))
        .build()?;
    Ok((dir, server, format!("http://{bound}"), client))
}

#[tokio::test]
async fn sonarr_api_only_mount_scoped_auth_rfc7239_and_url_base_307() -> Result<(), Error> {
    verify_domain(true).await
}

#[tokio::test]
async fn radarr_api_only_mount_scoped_auth_rfc7239_and_url_base_307() -> Result<(), Error> {
    verify_domain(false).await
}

async fn json_body(response: reqwest::Response) -> Result<Value, Error> {
    Ok(serde_json::from_slice(&response.bytes().await?)?)
}

async fn verify_domain(tv: bool) -> Result<(), Error> {
    let (_dir, _server, origin, client) = start_api_only_with_base_and_proxy().await?;
    let (app, resource, expected_title, feed, own_key, other_key) = if tv {
        (
            "sonarr",
            "series",
            "Signal Show",
            "Sonarr.ics",
            SONARR_KEY,
            RADARR_KEY,
        )
    } else {
        (
            "radarr",
            "movie",
            "Signal Film",
            "Radarr.ics",
            RADARR_KEY,
            SONARR_KEY,
        )
    };
    let forwarded = r#"for=198.51.100.42;host="media.example:443";proto=https"#;

    // Prefix mismatch redirects with 307 to /arr/{app}/... preserving path and query.
    let unprefixed = client
        .get(format!("{origin}/{app}/api/v3/{resource}?x=1"))
        .header("Forwarded", forwarded)
        .send()
        .await?;
    assert_eq!(unprefixed.status(), StatusCode::TEMPORARY_REDIRECT);
    assert_eq!(
        unprefixed.headers()[LOCATION],
        format!("/arr/{app}/api/v3/{resource}?x=1")
    );
    assert_eq!(unprefixed.headers()[CACHE_CONTROL], "no-store");

    // Keyless ping succeeds under UrlBase + RFC 7239 Forwarded.
    let ping = client
        .get(format!("{origin}/arr/{app}/ping"))
        .header("Forwarded", forwarded)
        .send()
        .await?;
    assert_eq!(ping.status(), 200);

    // V3 API, MediaCover, SignalR negotiate, and Calendar feed all enforce scoped keys.
    let list_url = format!("{origin}/arr/{app}/api/v3/{resource}");
    assert_eq!(
        client
            .get(&list_url)
            .header("Forwarded", forwarded)
            .send()
            .await?
            .status(),
        401
    );
    assert_eq!(
        client
            .get(&list_url)
            .header("Forwarded", forwarded)
            .header("x-api-key", other_key)
            .send()
            .await?
            .status(),
        401
    );
    let listed = json_body(
        client
            .get(&list_url)
            .header("Forwarded", forwarded)
            .header("x-api-key", own_key)
            .send()
            .await?
            .error_for_status()?,
    )
    .await?;
    assert_eq!(listed[0]["title"], expected_title);

    // Case-insensitive V3 segment spelling stays active under UrlBase in API-only mode.
    let status = json_body(
        client
            .get(format!("{origin}/arr/{app}/API/V3/System/Status"))
            .header("Forwarded", forwarded)
            .header("x-api-key", own_key)
            .send()
            .await?
            .error_for_status()?,
    )
    .await?;
    assert_eq!(status["urlBase"], format!("/arr/{app}"));

    for (suffix, field) in [
        ("Initialize.json", "appName"),
        ("Docs/V3/OpenAPI.json", "paths"),
    ] {
        let url = format!("{origin}/arr/{}/{suffix}", app.to_ascii_uppercase());
        let get = |key: &str| {
            client
                .get(&url)
                .header("Forwarded", forwarded)
                .header("x-api-key", key)
        };
        let resource = json_body(get(own_key).send().await?.error_for_status()?).await?;
        assert!(resource.get(field).is_some());
        assert!(!get("wrong").send().await?.status().is_success());
    }
    // MediaCover, SignalR negotiate, and Calendar feed enforce scoped key isolation.
    let cover = format!("{origin}/arr/{app}/MediaCover/1/poster.jpg");
    assert_eq!(
        client
            .get(&cover)
            .header("Forwarded", forwarded)
            .header("x-api-key", other_key)
            .send()
            .await?
            .status(),
        401
    );
    assert_eq!(
        client
            .get(&cover)
            .header("Forwarded", forwarded)
            .header("x-api-key", own_key)
            .send()
            .await?
            .status(),
        404
    );
    let negotiate = format!("{origin}/arr/{app}/signalr/messages/negotiate?negotiateVersion=1");
    assert_eq!(
        client
            .post(&negotiate)
            .header("Forwarded", forwarded)
            .header("x-api-key", other_key)
            .send()
            .await?
            .status(),
        401
    );
    assert_eq!(
        client
            .post(&negotiate)
            .header("Forwarded", forwarded)
            .header("x-api-key", own_key)
            .send()
            .await?
            .status(),
        200
    );
    let cal = format!("{origin}/arr/{app}/feed/v3/calendar/{feed}");
    assert_eq!(
        client
            .get(format!("{cal}?apikey={other_key}"))
            .header("Forwarded", forwarded)
            .send()
            .await?
            .status(),
        401
    );
    let ics = client
        .get(format!("{cal}?apikey={own_key}"))
        .header("Forwarded", forwarded)
        .send()
        .await?;
    assert_eq!(ics.status(), 200);
    assert!(ics.text().await?.starts_with("BEGIN:VCALENDAR\r\n"));
    Ok(())
}
