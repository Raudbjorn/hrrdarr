//! Requests as released companion applications send them. Each case failed against a real
//! Prowlarr, Bazarr, Recyclarr or Jellyseerr before it was added here.
use axum::Router;
use hrrdarr::{
    api::MediaDomain,
    db::{Database, Error},
    v3,
};
use serde_json::{Value, json};
use std::{path::PathBuf, sync::Arc, time::Duration};

struct Sandbox(PathBuf);
impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
struct Client {
    http: reqwest::Client,
    base: String,
    server: tokio::task::JoinHandle<()>,
}
impl Drop for Client {
    fn drop(&mut self) {
        self.server.abort();
    }
}
impl Client {
    async fn send(&self, method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
        let url = format!("{}{path}", self.base);
        let mut request = self.http.request(method.parse().unwrap(), &url);
        if let Some(body) = body {
            request = request
                .header("content-type", "application/json")
                .body(body.to_string());
        }
        let reply = request.send().await.unwrap();
        let status = reply.status().as_u16();
        let text = reply.text().await.unwrap();
        (status, serde_json::from_str(&text).unwrap_or(Value::Null))
    }
    async fn get(&self, path: &str) -> Value {
        let (status, body) = self.send("GET", path, None).await;
        assert_eq!(status, 200, "{path} {body}");
        body
    }
}

async fn open(tv: bool) -> Result<(Sandbox, Client), Error> {
    let sandbox =
        Sandbox(std::env::temp_dir().join(format!("v3-clients-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir(&sandbox.0)?;
    let db = Arc::new(Database::open_local(sandbox.0.join("instance.db")).await?);
    let c = db.connect().await?;
    c.execute_batch("
INSERT INTO series(id,tvdb_id,title,path,overview,rating) VALUES(1,810001,'Harbor','/tv/Harbor','Ships.',8.5);
INSERT INTO library_settings(media_type,series_id,series_type,monitor_new_items) VALUES('tv',1,'standard','all');
INSERT INTO movie_metadata(id,tmdb_id,title,year,status) VALUES(1,810002,'Harbor',2020,'released');
INSERT INTO movies(id,metadata_id,path) VALUES(1,1,'/movies/Harbor');
INSERT INTO library_settings(media_type,movie_id,minimum_availability) VALUES('movies',1,'released');
INSERT INTO movie_alternative_titles(metadata_id,title) VALUES(1,'Puerto');
INSERT INTO artwork_sources(domain,owner_id,cover_type,remote_url,observed_at) VALUES
 ('series',810001,'banner','https://artworks.thetvdb.com/b.jpg',1),
 ('series',810001,'fanart','https://artworks.thetvdb.com/f.jpg',1),
 ('series',810001,'poster','https://artworks.thetvdb.com/p.jpg',1),
 ('movie',810002,'fanart','https://image.tmdb.org/f.jpg',1),
 ('movie',810002,'poster','https://image.tmdb.org/p.jpg',1);
").await?;
    let router = Router::new()
        .nest("/sonarr", v3::router(db.clone(), MediaDomain::Tv))
        .nest("/radarr", v3::router(db, MediaDomain::Movies));
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let name = if tv { "sonarr" } else { "radarr" };
    let base = format!("http://{}/{name}", socket.local_addr()?);
    let server = tokio::spawn(async move { axum::serve(socket, router).await.unwrap() });
    let http = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(20))
        .build()?;
    Ok((sandbox, Client { http, base, server }))
}

#[tokio::test]
async fn sonarr_clients_read_with_their_own_request_forms() -> Result<(), Error> {
    reads(true).await
}
#[tokio::test]
async fn radarr_clients_read_with_their_own_request_forms() -> Result<(), Error> {
    reads(false).await
}
async fn reads(tv: bool) -> Result<(), Error> {
    let (_sandbox, client) = open(tv).await?;
    let titles = if tv { "series" } else { "movie" };
    // Bazarr adds a slash and indexes images and alternate titles without checking for them.
    let listed = client.get(&format!("/api/v3/{titles}/")).await;
    assert_eq!(listed, client.get(&format!("/api/v3/{titles}")).await);
    let title = &listed[0];
    let covers = title["images"].as_array().unwrap();
    let kinds = covers.iter().map(|c| c["coverType"].as_str().unwrap());
    // Bazarr takes a movie's first image as the poster and the second as the backdrop.
    let expected: &[&str] = if tv {
        &["poster", "fanart", "banner"]
    } else {
        &["poster", "fanart"]
    };
    assert_eq!(kinds.collect::<Vec<_>>(), expected);
    let mount = if tv { "sonarr" } else { "radarr" };
    assert_eq!(
        covers[0]["url"],
        format!("/{mount}/MediaCover/1/poster.jpg")
    );
    assert!(
        covers[0]["remoteUrl"]
            .as_str()
            .unwrap()
            .starts_with("https://")
    );
    if tv {
        assert_eq!(title["alternateTitles"], json!([]));
        assert_eq!(title["overview"], "Ships.");
        assert_eq!(title["ratings"], json!({"votes":0,"value":8.5}));
    } else {
        assert_eq!(title["alternateTitles"][0]["title"], "Puerto");
    }
    // The published link is a route: without stored artwork it answers 404 with a V3 error body.
    let (status, body) = client
        .send(
            "GET",
            "/MediaCover/1/poster.jpg?lastWrite=638000000000000000",
            None,
        )
        .await;
    assert_eq!(status, 404);
    assert!(!body.is_null());

    // Jellyseerr sends includeEpisode to both applications; Decluttarr writes booleans as True.
    let unknown = if tv {
        "includeUnknownSeriesItems"
    } else {
        "includeUnknownMovieItems"
    };
    let queue = client
        .get(&format!(
            "/api/v3/queue/?includeEpisode=true&{unknown}=True&PAGESIZE=5&cachebuster=1"
        ))
        .await;
    assert_eq!(queue["pageSize"], 5);
    client.get("/api/v3/tag?_=1735500000").await;
    // A declared filter this route cannot apply is still refused, never ignored.
    assert_eq!(
        client
            .send("GET", "/api/v3/queue?monitored=true", None)
            .await
            .0,
        400
    );
    // Every mount serves one library.
    assert_eq!(
        client
            .send("GET", "/api/v3/tag?media_type=tv", None)
            .await
            .0,
        400
    );
    // Homarr sends JavaScript instants; others leave the zone out.
    client
        .get("/api/v3/calendar?start=2026-12-01T00:00:00.000Z&end=2026-12-31T23:59:59.999Z")
        .await;
    client
        .get("/api/v3/calendar?start=2026-12-01T00:00:00&end=2026-12-31T23:59:59")
        .await;
    Ok(())
}

#[tokio::test]
async fn sonarr_accepts_guide_formats_and_open_ended_sizes() -> Result<(), Error> {
    guide(true).await
}
#[tokio::test]
async fn radarr_accepts_guide_formats_and_open_ended_sizes() -> Result<(), Error> {
    guide(false).await
}
// Recyclarr synchronizes the TRaSH guide: its LQ format names about a hundred release groups, and
// it leaves out a maximum size that is unlimited.
async fn guide(tv: bool) -> Result<(), Error> {
    let (_sandbox, client) = open(tv).await?;
    let specifications = (0..137)
        .map(|n| json!({"name":format!("Group {n}"),"implementation":"ReleaseGroupSpecification","negate":false,"required":false,"fields":[{"name":"value","value":format!("^(GROUP{n})$")}]}))
        .collect::<Vec<_>>();
    let (status, saved) = client
        .send("POST", "/api/v3/customformat", Some(json!({"name":"LQ","includeCustomFormatWhenRenaming":false,"specifications":specifications})))
        .await;
    assert_eq!(status, 201, "{saved}");
    assert_eq!(saved["specifications"].as_array().unwrap().len(), 137);

    let mut sizes = client.get("/api/v3/qualitydefinition").await;
    let first = sizes[0].as_object_mut().unwrap();
    first.remove("maxSize");
    first.remove("preferredSize");
    first.insert("minSize".into(), json!(1.0));
    // Recyclarr returns this field with every quality.
    first["quality"]["modifier"] = json!("");
    let id = first["id"].clone();
    let (status, body) = client
        .send("PUT", "/api/v3/qualitydefinition/update", Some(sizes))
        .await;
    assert_eq!(status, if tv { 202 } else { 200 }, "{body}");
    let after = client.get(&format!("/api/v3/qualitydefinition/{id}")).await;
    assert_eq!(after["minSize"], 1.0);
    assert!(after["maxSize"].is_null() && after["preferredSize"].is_null());
    Ok(())
}
