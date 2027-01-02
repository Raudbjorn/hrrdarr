use hrrdarr::{db::Database, parse};
use serde_json::Value;
use std::{net::SocketAddr, path::PathBuf, sync::Arc, time::Duration};

struct Sandbox(PathBuf);
impl Sandbox {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!("hrrdarr-parse-api-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&path).unwrap();
        Self(path)
    }
}
impl Drop for Sandbox {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).unwrap();
    }
}
async fn serve(db: Arc<Database>) -> (SocketAddr, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let app = parse::router(db);
    (
        address,
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        }),
    )
}
/// Percent-encodes a query value; the `reqwest` dependency here has no `query` feature
/// enabled (that's `Cargo.toml`, outside this module's ownership), so the query string is
/// built by hand, the same approach `tests/naming_api.rs` uses for its raw-TCP requests.
fn encode_query_value(value: &str) -> String {
    let mut out = String::new();
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char)
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}
async fn get(client: &reqwest::Client, addr: SocketAddr, path: &str, title: &str) -> (u16, Value) {
    let response = client
        .get(format!(
            "http://{addr}{path}?title={}",
            encode_query_value(title)
        ))
        .send()
        .await
        .unwrap();
    let status = response.status().as_u16();
    let text = response.text().await.unwrap();
    (
        status,
        if text.is_empty() {
            Value::Null
        } else {
            serde_json::from_str(&text).unwrap()
        },
    )
}

#[tokio::test]
async fn tv_route_parses_matches_series_and_episode_over_real_http() {
    let sandbox = Sandbox::new();
    let db = Arc::new(Database::open_local(sandbox.0.join("db")).await.unwrap());
    let c = db.connect().await.unwrap();
    c.execute_batch("INSERT INTO series(id,title,path) VALUES(1,'Harbor','/tv/harbor');INSERT INTO seasons(series_id,number) VALUES(1,1);INSERT INTO episodes(id,series_id,season,number,title) VALUES(1,1,1,2,'Two');").await.unwrap();
    let (addr, server) = serve(db).await;
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(10))
        .build()
        .unwrap();
    let (status, body) = get(
        &client,
        addr,
        "/api/v1/tv/parse",
        "Harbor.S01E02.1080p.WEB-DL",
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["title"], "Harbor.S01E02.1080p.WEB-DL");
    assert_eq!(body["parsed"]["title"], "Harbor");
    assert_eq!(body["series"]["id"], 1);
    assert_eq!(body["series"]["title"], "Harbor");
    assert_eq!(body["episodes"].as_array().unwrap().len(), 1);
    assert_eq!(body["episodes"][0]["id"], 1);
    assert_eq!(body["episodes"][0]["season"], 1);
    assert_eq!(body["episodes"][0]["number"], 2);
    assert_eq!(
        body["parsed"]["revision"],
        serde_json::json!({"version":1,"real":0,"is_repack":false})
    );
    assert_eq!(body["parsed"]["revision_marker"], false);
    let (status, body) = get(
        &client,
        addr,
        "/api/v1/tv/parse",
        "Harbor.S01E02v3.1080p.WEB-DL.REAL",
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(
        body["parsed"]["revision"],
        serde_json::json!({"version":3,"real":1,"is_repack":false})
    );
    assert_eq!(body["parsed"]["revision_marker"], true);
    assert_eq!(body["episodes"][0]["id"], 1);

    server.abort();
    let _ = server.await;
}

#[tokio::test]
async fn tv_route_reports_no_match_and_parse_failure_without_erroring() {
    let sandbox = Sandbox::new();
    let db = Arc::new(Database::open_local(sandbox.0.join("db")).await.unwrap());
    let (addr, server) = serve(db).await;
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(10))
        .build()
        .unwrap();
    let (status, body) = get(
        &client,
        addr,
        "/api/v1/tv/parse",
        "Harbor.S01E02.1080p.WEB-DL",
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert!(body["parsed"].is_object());
    assert!(body["series"].is_null());
    assert_eq!(body["episodes"].as_array().unwrap().len(), 0);
    let (status, body) = get(&client, addr, "/api/v1/tv/parse", "Harbor 1080p WEB-DL").await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["title"], "Harbor 1080p WEB-DL");
    assert!(body["parsed"].is_null());
    assert!(body["series"].is_null());
    server.abort();
    let _ = server.await;
}

#[tokio::test]
async fn tv_route_resolves_daily_absolute_and_scene_overrides_over_real_http() {
    let sandbox = Sandbox::new();
    let db = Arc::new(Database::open_local(sandbox.0.join("db")).await.unwrap());
    let c = db.connect().await.unwrap();
    c.execute_batch(
        "INSERT INTO series(id,tvdb_id,title,path) VALUES(1,101,'Harbor','/tv/harbor');
         INSERT INTO seasons(series_id,number) VALUES(1,1);
         INSERT INTO episodes(id,series_id,season,number,title,runtime) VALUES
            (1,1,1,1,'One',45),(2,1,1,2,'Two',45);
         UPDATE episodes SET air_date='2026-09-24' WHERE id=1;
         UPDATE episodes SET absolute_episode_number=51,scene_absolute_episode_number=99,
            scene_season_number=6,scene_episode_number=7,unverified_scene_numbering=0 WHERE id=2;
         INSERT INTO library_settings(media_type,series_id,series_type,use_scene_numbering)
            VALUES('tv',1,'anime',1);",
    )
    .await
    .unwrap();
    let (addr, server) = serve(db).await;
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(10))
        .build()
        .unwrap();
    // Every coordinate kind the decision engine resolves must show its library episode here.
    for (title, id, season, number) in [
        ("Harbor.2026.09.24.720p.HDTV", 1, 1, 1),
        ("Harbor - 099 1080p WEB-DL", 2, 1, 2),
        ("Harbor.S06E07.1080p.WEB-DL", 2, 1, 2),
    ] {
        let (status, body) = get(&client, addr, "/api/v1/tv/parse", title).await;
        assert_eq!(status, 200, "{title}: {body}");
        assert_eq!(body["series"]["id"], 1, "{title}: {body}");
        assert_eq!(
            body["episodes"].as_array().unwrap().len(),
            1,
            "{title}: {body}"
        );
        assert_eq!(body["episodes"][0]["id"], id, "{title}: {body}");
        assert_eq!(body["episodes"][0]["season"], season, "{title}: {body}");
        assert_eq!(body["episodes"][0]["number"], number, "{title}: {body}");
    }
    // Scene coordinates replace the ordinary ones; a pack keeps every scene member.
    let (status, body) = get(
        &client,
        addr,
        "/api/v1/tv/parse",
        "Harbor.S01E01.1080p.WEB-DL",
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["episodes"].as_array().unwrap().len(), 0, "{body}");
    let (status, body) = get(&client, addr, "/api/v1/tv/parse", "Harbor.S06.1080p.WEB-DL").await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["episodes"].as_array().unwrap().len(), 1, "{body}");
    assert_eq!(body["episodes"][0]["id"], 2, "{body}");
    // An unverified override resolves nothing, here or in a grab decision.
    c.execute(
        "UPDATE episodes SET unverified_scene_numbering=1 WHERE id=2",
        (),
    )
    .await
    .unwrap();
    for title in [
        "Harbor - 099 1080p WEB-DL",
        "Harbor.S06E07.1080p.WEB-DL",
        "Harbor.S06.1080p.WEB-DL",
    ] {
        let (status, body) = get(&client, addr, "/api/v1/tv/parse", title).await;
        assert_eq!(status, 200, "{title}: {body}");
        assert_eq!(
            body["episodes"].as_array().unwrap().len(),
            0,
            "{title}: {body}"
        );
    }
    server.abort();
    let _ = server.await;
}

#[tokio::test]
async fn movie_route_disambiguates_by_year_over_real_http() {
    let sandbox = Sandbox::new();
    let db = Arc::new(Database::open_local(sandbox.0.join("db")).await.unwrap());
    let c = db.connect().await.unwrap();
    c.execute_batch("INSERT INTO movie_metadata(id,title,year) VALUES(1,'Harbor',1982),(2,'Harbor',2011);INSERT INTO movies(id,metadata_id,path) VALUES(1,1,'/movies/harbor-1982'),(2,2,'/movies/harbor-2011');").await.unwrap();
    let (addr, server) = serve(db).await;
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(10))
        .build()
        .unwrap();
    let (status, body) = get(
        &client,
        addr,
        "/api/v1/movies/parse",
        "Harbor.1982.1080p.Bluray",
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["movie"]["id"], 1);
    assert_eq!(body["movie"]["year"], 1982);
    let (status, body) = get(
        &client,
        addr,
        "/api/v1/movies/parse",
        "Harbor.1982.1080p.Bluray.RERIP2.REAL",
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(
        body["parsed"]["revision"],
        serde_json::json!({"version":3,"real":1,"is_repack":true})
    );
    assert_eq!(body["movie"]["id"], 1);

    let (status, body) = get(
        &client,
        addr,
        "/api/v1/movies/parse",
        "Harbor.2011.Extended.2160p.WEB-DL",
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["movie"]["id"], 2);
    // A parsed year matching neither candidate must stay unresolved, not an arbitrary pick.
    let (status, body) = get(
        &client,
        addr,
        "/api/v1/movies/parse",
        "Harbor.1999.1080p.Bluray",
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert!(body["movie"].is_null());
    server.abort();
    let _ = server.await;
}

#[tokio::test]
async fn empty_title_is_a_clean_400_on_both_routes_over_real_http() {
    let sandbox = Sandbox::new();
    let db = Arc::new(Database::open_local(sandbox.0.join("db")).await.unwrap());
    let (addr, server) = serve(db).await;
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(10))
        .build()
        .unwrap();
    for path in ["/api/v1/tv/parse", "/api/v1/movies/parse"] {
        let (status, body) = get(&client, addr, path, "").await;
        assert_eq!(status, 400, "{path}: {body}");
        assert!(body["error"]["code"].is_string(), "{path}: {body}");
    }
    let response = client
        .get(format!("http://{addr}/api/v1/tv/parse"))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status().as_u16(), 400, "missing title entirely");
    server.abort();
    let _ = server.await;
}

#[tokio::test]
async fn hostile_oversized_title_parses_cleanly_to_no_match_over_real_http() {
    let sandbox = Sandbox::new();
    let db = Arc::new(Database::open_local(sandbox.0.join("db")).await.unwrap());
    let (addr, server) = serve(db).await;
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(10))
        .build()
        .unwrap();
    let oversized = "x".repeat(2000);
    let (status, body) = get(&client, addr, "/api/v1/tv/parse", &oversized).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["title"], oversized);
    assert!(body["parsed"].is_null());
    server.abort();
    let _ = server.await;
}

async fn get_param(
    client: &reqwest::Client,
    addr: SocketAddr,
    route: &str,
    param: &str,
    value: &str,
) -> (u16, Value) {
    let response = client
        .get(format!(
            "http://{addr}{route}?{param}={}",
            encode_query_value(value)
        ))
        .send()
        .await
        .unwrap();
    let status = response.status().as_u16();
    let text = response.text().await.unwrap();
    (
        status,
        if text.is_empty() {
            Value::Null
        } else {
            serde_json::from_str(&text).unwrap()
        },
    )
}

#[tokio::test]
async fn tv_route_matches_series_scene_aliases_and_movie_alternative_titles() {
    let sandbox = Sandbox::new();
    let db = Arc::new(Database::open_local(sandbox.0.join("db")).await.unwrap());
    let c = db.connect().await.unwrap();
    c.execute_batch(
        "INSERT INTO series(id,tvdb_id,title,path) VALUES
            (1,101,'Harbor','/tv/harbor'),
            (2,102,'Beacon','/tv/beacon');
         INSERT INTO seasons(series_id,number) VALUES(1,1),(1,2),(2,2);
         INSERT INTO episodes(id,series_id,season,number,title) VALUES
            (1,1,1,1,'S1E1'),(2,1,2,1,'S2E1'),(3,2,2,1,'Beacon S2E1');
         INSERT INTO series_scene_aliases(series_id,alias,normalized_alias,scene_season,source) VALUES
            (1,'The Harbour','theharbour',-1,'xem'),
            (1,'Shared Alias','sharedalias',1,'xem'),
            (2,'Shared Alias','sharedalias',2,'xem');
         INSERT INTO movie_metadata(id,title,year) VALUES(1,'Harbor',1982);
         INSERT INTO movie_alternative_titles(metadata_id,title) VALUES(1,'Safe Harbour');
         INSERT INTO movies(id,metadata_id,path) VALUES(1,1,'/movies/harbor-1982');",
    )
    .await
    .unwrap();
    let (addr, server) = serve(db).await;
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(10))
        .build()
        .unwrap();

    // Global (-1) TV scene alias resolves across seasons.
    let (status, body) = get(
        &client,
        addr,
        "/api/v1/tv/parse",
        "The.Harbour.S01E01.1080p.WEB-DL",
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["series"]["id"], 1, "{body}");
    assert_eq!(body["episodes"][0]["id"], 1, "{body}");

    // Season-scoped scene aliases disambiguate colliding alias names cleanly.
    let (status, body) = get(
        &client,
        addr,
        "/api/v1/tv/parse",
        "Shared.Alias.S01E01.1080p.WEB-DL",
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["series"]["id"], 1, "{body}");
    assert_eq!(body["episodes"][0]["id"], 1, "{body}");

    let (status, body) = get(
        &client,
        addr,
        "/api/v1/tv/parse",
        "Shared.Alias.S02E01.1080p.WEB-DL",
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["series"]["id"], 2, "{body}");
    assert_eq!(body["episodes"][0]["id"], 3, "{body}");

    // Movie alternative title matching.
    let (status, body) = get(
        &client,
        addr,
        "/api/v1/movies/parse",
        "Safe.Harbour.1982.1080p.BluRay",
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["movie"]["id"], 1, "{body}");

    server.abort();
    let _ = server.await;
}

#[tokio::test]
async fn both_routes_evaluate_custom_formats_and_profile_scores_over_real_http() {
    let sandbox = Sandbox::new();
    let db = Arc::new(Database::open_local(sandbox.0.join("db")).await.unwrap());
    let c = db.connect().await.unwrap();
    c.execute_batch(
        "INSERT INTO quality_profiles VALUES(1,'tv','HD'),(2,'movies','HD');
         INSERT INTO quality_profile_items(profile_id,media_type,quality_id,position,allowed) VALUES
            (1,'tv',3,0,1),(2,'movies',3,0,1),(2,'movies',19,1,1);
         INSERT INTO quality_profile_policies(profile_id,media_type,upgrade_allowed,cutoff_quality_id,min_format_score,cutoff_format_score,min_upgrade_format_score,language_id) VALUES
            (1,'tv',1,3,0,0,1,NULL),(2,'movies',1,19,0,0,1,-1);
         INSERT INTO series(id,tvdb_id,title,path) VALUES(1,101,'Harbor','/tv/harbor');
         INSERT INTO seasons(series_id,number) VALUES(1,1);
         INSERT INTO episodes(id,series_id,season,number,title) VALUES(1,1,1,2,'Two');
         INSERT INTO library_settings(media_type,series_id,quality_profile_id,series_type,use_scene_numbering)
            VALUES('tv',1,1,'standard',0);
         INSERT INTO movie_metadata(id,title,year) VALUES(1,'Harbor',1982);
         INSERT INTO movies(id,metadata_id,path) VALUES(1,1,'/movies/harbor-1982');
         INSERT INTO library_settings(media_type,movie_id,quality_profile_id,minimum_availability)
            VALUES('movies',1,2,'released');",
    )
    .await
    .unwrap();

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    c.execute_batch(
        "INSERT INTO series_scene_aliases(series_id,alias,normalized_alias,scene_season,source)
            VALUES(1,'Port','port',-1,'xem');
         INSERT INTO movie_alternative_titles(metadata_id,title) VALUES(1,'Port');",
    )
    .await
    .unwrap();
    use hrrdarr::{api::MediaDomain, v3};
    let app = parse::router(db.clone())
        .merge(hrrdarr::custom_formats::router(db.clone()))
        .nest("/sonarr", v3::router(db.clone(), MediaDomain::Tv))
        .nest("/radarr", v3::router(db.clone(), MediaDomain::Movies));
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(10))
        .build()
        .unwrap();

    for (media, profile_id, cf_name, spec_impl, spec_val, score) in [
        ("tv", 1i64, "HEVC Codec", "release_title", "x265", 75i64),
        (
            "movies",
            2i64,
            "Criterion Edition",
            "edition",
            "Criterion",
            120i64,
        ),
    ] {
        let resp = client
            .post(format!("http://{addr}/api/v1/{media}/custom-formats"))
            .header("content-type", "application/json")
            .body(
                serde_json::json!({
                    "name": cf_name,
                    "include_when_renaming": false,
                    "specifications": [{
                        "name": "Match",
                        "negate": false,
                        "required": true,
                        "condition": {
                            "kind": spec_impl,
                            "pattern": spec_val
                        }
                    }]
                })
                .to_string(),
            )
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status().as_u16(), 201);
        let cf: Value = serde_json::from_str(&resp.text().await.unwrap()).unwrap();
        c.execute(
            "INSERT INTO quality_profile_format_scores(profile_id,media_type,format_id,score) VALUES(?,?,?,?)",
            libsql::params![profile_id, media, cf["id"].as_i64().unwrap(), score],
        )
        .await
        .unwrap();
    }

    // Matched TV release receives its library profile's CF score.
    let tv = "Port.S01E02.French.1080p.WEB-DL.x265-GRP";
    let movie = "Port.1982.Criterion.Collection.French.2160p.UHD.BluRay.x265.TrueHD.Atmos-GRP";
    for (route, title, key, format, score) in [
        ("/sonarr/api/v3/parse", tv, "series", "HEVC Codec", 75),
        (
            "/radarr/api/v3/parse",
            movie,
            "movie",
            "Criterion Edition",
            120,
        ),
    ] {
        let (status, body) = get(&client, addr, route, title).await;
        assert_eq!(status, 200, "{body}");
        assert_eq!(body[key]["title"], "Harbor", "{body}");
        assert_eq!(
            body["languages"],
            serde_json::json!([{"id":2,"name":"French"}])
        );
        assert_eq!(body["customFormats"][0]["name"], format);
        assert_eq!(body["customFormatScore"], score);
        let (_, missing) = get(&client, addr, route, &title.replace("Port", "Unknown")).await;
        assert!(missing.get(key).is_none());
        assert_eq!(missing["customFormatScore"], 0);
    }
    let (status, tv_body) = get(&client, addr, "/api/v1/tv/parse", tv).await;
    assert_eq!(status, 200, "{tv_body}");
    assert_eq!(tv_body["series"]["title"], "Harbor");
    assert_eq!(tv_body["languages"], serde_json::json!(["French"]));
    assert_eq!(tv_body["custom_format_score"], 75, "{tv_body}");
    assert_eq!(tv_body["custom_formats"][0]["name"], "HEVC Codec");
    assert_eq!(tv_body["custom_formats"][0]["score"], 75);

    // Unmatched TV release still lists matched CFs with zero profile score.
    let (status, unmatched_tv) = get(
        &client,
        addr,
        "/api/v1/tv/parse",
        "UnknownShow.S01E02.1080p.WEB-DL.x265-GRP",
    )
    .await;
    assert_eq!(status, 200, "{unmatched_tv}");
    assert!(unmatched_tv["series"].is_null());
    assert_eq!(unmatched_tv["custom_format_score"], 0, "{unmatched_tv}");
    assert_eq!(unmatched_tv["custom_formats"][0]["name"], "HEVC Codec");
    assert_eq!(unmatched_tv["custom_formats"][0]["score"], 0);

    // Matched Movie release receives its edition CF score.
    let (status, mv_body) = get(&client, addr, "/api/v1/movies/parse", movie).await;
    assert_eq!(status, 200, "{mv_body}");
    assert_eq!(mv_body["languages"], serde_json::json!(["French"]));
    assert_eq!(mv_body["movie"]["title"], "Harbor");
    assert_eq!(mv_body["movie"]["id"], 1, "{mv_body}");
    assert_eq!(mv_body["custom_format_score"], 120, "{mv_body}");
    assert_eq!(mv_body["custom_formats"][0]["name"], "Criterion Edition");
    assert_eq!(mv_body["custom_formats"][0]["score"], 120);

    server.abort();
    let _ = server.await;
}

#[tokio::test]
async fn both_routes_support_safe_filesystem_path_mode_and_extended_tokens() {
    let sandbox = Sandbox::new();
    let db = Arc::new(Database::open_local(sandbox.0.join("db")).await.unwrap());
    let c = db.connect().await.unwrap();
    c.execute_batch(
        "INSERT INTO series(id,tvdb_id,title,path) VALUES(1,101,'Harbor','/tv/harbor');
         INSERT INTO seasons(series_id,number) VALUES(1,1);
         INSERT INTO episodes(id,series_id,season,number,title) VALUES(1,1,1,1,'One'),(2,1,1,2,'Two');
         INSERT INTO movie_metadata(id,title,year) VALUES(1,'Harbor',1982),(2,'Harbor',2011);
         INSERT INTO movies(id,metadata_id,path) VALUES(1,1,'/movies/harbor-1982'),(2,2,'/movies/harbor-2011');",
    )
    .await
    .unwrap();
    let (addr, server) = serve(db).await;
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(10))
        .build()
        .unwrap();

    // TV path= mode with nested season folder (nonexistent path, no disk access).
    let (status, body) = get_param(
        &client,
        addr,
        "/api/v1/tv/parse",
        "path",
        "/nonexistent/Shows/Harbor/Season 01/Harbor.S01E02.1080p.WEB-DL.x265.EAC3.PT-BR.mkv",
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["series"]["id"], 1, "{body}");
    assert_eq!(body["episodes"][0]["id"], 2, "{body}");
    assert_eq!(body["parsed"]["video_codec"], "x265", "{body}");
    assert_eq!(body["parsed"]["audio_codec"], "EAC3", "{body}");
    assert_eq!(
        body["parsed"]["languages"],
        serde_json::json!(["Portuguese (Brazil)"]),
        "{body}"
    );

    // TV path= mode with obfuscated filename inside a descriptive release folder.
    let (status, body) = get_param(
        &client,
        addr,
        "/api/v1/tv/parse",
        "path",
        "/nonexistent/Harbor.S01E02.1080p.WEB-DL.DDP5.1.Atmos/a9f3c2d81e.mkv",
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["series"]["id"], 1, "{body}");
    assert_eq!(body["episodes"][0]["id"], 2, "{body}");
    assert_eq!(body["parsed"]["audio_codec"], "EAC3 Atmos", "{body}");

    // TV path= mode with Windows backslashes.
    let (status, body) = get_param(
        &client,
        addr,
        "/api/v1/tv/parse",
        "path",
        r"C:\Media\Harbor\Season 1\Harbor - 1x02 - Two 720p HDTV.mkv",
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["series"]["id"], 1, "{body}");
    assert_eq!(body["episodes"][0]["id"], 2, "{body}");

    // Movie path= mode combining parent folder year with filename quality/codecs.
    let (status, body) = get_param(
        &client,
        addr,
        "/api/v1/movies/parse",
        "path",
        "/nonexistent/Movies/Harbor (1982)/Harbor.2160p.UHD.BluRay.x265.TrueHD.Atmos.mkv",
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["movie"]["id"], 1, "{body}");
    assert_eq!(body["parsed"]["quality_name"], "Bluray-2160p", "{body}");
    assert_eq!(body["parsed"]["video_codec"], "x265", "{body}");
    assert_eq!(body["parsed"]["audio_codec"], "TrueHD Atmos", "{body}");

    // Safety & validation: traversal segments never resolve; empty or both title+path are 400.
    let (status, traversal) = get_param(
        &client,
        addr,
        "/api/v1/tv/parse",
        "path",
        "/tv/../etc/Harbor.S01E02.1080p.WEB-DL.mkv",
    )
    .await;
    assert_eq!(status, 200, "{traversal}");
    assert!(traversal["parsed"].is_null(), "{traversal}");

    let (status, _) = get_param(&client, addr, "/api/v1/movies/parse", "path", "").await;
    assert_eq!(status, 400);
    let both = client
        .get(format!(
            "http://{addr}/api/v1/tv/parse?title=Harbor.S01E01&path=/tv/Harbor.S01E01.mkv"
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(both.status().as_u16(), 400);

    // Extended grb.001 tokens: Complete Season pack, UHD/4K, AV1, H.265, VC-1, DTS-HD MA,
    // DTS-X, FLAC, VOSTFR, TRUEFRENCH, LATINO, DEUTSCH, multi-word editions.
    let (status, pack) = get(
        &client,
        addr,
        "/api/v1/tv/parse",
        "Harbor.Complete.Season.1.2160p.UHD.WEB-DL.AV1.DTS-HD.MA.VOSTFR-GRP",
    )
    .await;
    assert_eq!(status, 200, "{pack}");
    assert_eq!(
        pack["parsed"]["numbering"],
        serde_json::json!({"kind": "season", "season": 1})
    );
    assert_eq!(pack["parsed"]["quality_name"], "WEBDL-2160p");
    assert_eq!(pack["parsed"]["video_codec"], "AV1");
    assert_eq!(pack["parsed"]["audio_codec"], "DTS-HD MA");
    assert_eq!(pack["parsed"]["languages"], serde_json::json!(["French"]));
    assert_eq!(pack["episodes"].as_array().unwrap().len(), 2, "{pack}");

    let (status, mv_ed) = get(
        &client,
        addr,
        "/api/v1/movies/parse",
        "Harbor.2011.Ultimate.Collectors.Edition.1080p.BluRay.H.265.FLAC.LATINO-GRP",
    )
    .await;
    assert_eq!(status, 200, "{mv_ed}");
    assert_eq!(mv_ed["movie"]["id"], 2, "{mv_ed}");
    assert_eq!(mv_ed["parsed"]["edition"], "Ultimate Collectors Edition");
    assert_eq!(mv_ed["parsed"]["video_codec"], "H.265");
    assert_eq!(mv_ed["parsed"]["audio_codec"], "FLAC");
    assert_eq!(
        mv_ed["parsed"]["languages"],
        serde_json::json!(["Spanish (Latino)"])
    );

    let (status, mv_dc) = get(
        &client,
        addr,
        "/api/v1/movies/parse",
        "Harbor.1982.DC.1080p.BluRay.VC-1.DTS-X.DEUTSCH-GRP",
    )
    .await;
    assert_eq!(status, 200, "{mv_dc}");
    assert_eq!(mv_dc["movie"]["id"], 1, "{mv_dc}");
    assert_eq!(mv_dc["parsed"]["edition"], "DC");
    assert_eq!(mv_dc["parsed"]["video_codec"], "VC-1");
    assert_eq!(mv_dc["parsed"]["audio_codec"], "DTS-X");
    assert_eq!(mv_dc["parsed"]["languages"], serde_json::json!(["German"]));

    server.abort();
    let _ = server.await;
}

#[tokio::test]
async fn expanded_tv_parser_forms_resolve_over_real_http() {
    let sandbox = Sandbox::new();
    let db = Arc::new(Database::open_local(sandbox.0.join("db")).await.unwrap());
    let c = db.connect().await.unwrap();
    c.execute_batch(
        "INSERT INTO series(id,tvdb_id,title,path) VALUES(1,101,'Harbor','/tv/harbor');
         INSERT INTO seasons(series_id,number) VALUES(1,1),(1,2);
         INSERT INTO episodes(id,series_id,season,number,title,air_date,absolute_episode_number) VALUES
            (1,1,1,1,'One','2024-02-29',1),
            (2,1,1,2,'Two',NULL,2),
            (3,1,1,3,'Three',NULL,3);
         INSERT INTO library_settings(media_type,series_id,series_type,use_scene_numbering)
            VALUES('tv',1,'anime',0);",
    )
    .await
    .unwrap();
    let (addr, server) = serve(db).await;
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(10))
        .build()
        .unwrap();

    // Multi-season pack & Complete Series return typed multi_season.
    let (status, multi) = get(
        &client,
        addr,
        "/api/v1/tv/parse",
        "Harbor.S01-S05.1080p.WEB-DL",
    )
    .await;
    assert_eq!(status, 200, "{multi}");
    assert_eq!(multi["series"]["id"], 1);
    assert_eq!(
        multi["parsed"]["numbering"],
        serde_json::json!({"kind": "multi_season", "seasons": [1, 2, 3, 4, 5], "is_multi_season": true})
    );
    let (status, complete) = get(
        &client,
        addr,
        "/api/v1/tv/parse",
        "Harbor.Complete.Series.1080p.BluRay",
    )
    .await;
    assert_eq!(status, 200, "{complete}");
    assert_eq!(
        complete["parsed"]["numbering"],
        serde_json::json!({"kind": "multi_season", "seasons": [], "is_multi_season": true})
    );

    // Anime range, dashless, decimal special, Ep 05.
    let (status, anime_range) = get(
        &client,
        addr,
        "/api/v1/tv/parse",
        "[Sub] Harbor - 01-03 [1080p]",
    )
    .await;
    assert_eq!(status, 200, "{anime_range}");
    assert_eq!(anime_range["episodes"].as_array().unwrap().len(), 3);
    assert_eq!(
        anime_range["parsed"]["numbering"],
        serde_json::json!({"kind": "absolute", "episodes": [1, 2, 3]})
    );

    let (status, dashless) =
        get(&client, addr, "/api/v1/tv/parse", "[Sub] Harbor 02 [1080p]").await;
    assert_eq!(status, 200, "{dashless}");
    assert_eq!(dashless["episodes"][0]["id"], 2);

    let (status, decimal) = get(
        &client,
        addr,
        "/api/v1/tv/parse",
        "[Sub] Harbor - 12.5 [1080p]",
    )
    .await;
    assert_eq!(status, 200, "{decimal}");
    assert_eq!(
        decimal["parsed"]["numbering"],
        serde_json::json!({"kind": "absolute", "episodes": [], "special_episode": 12.5})
    );

    let (status, ep_pref) = get(
        &client,
        addr,
        "/api/v1/tv/parse",
        "Harbor Ep 03 1080p WEB-DL",
    )
    .await;
    assert_eq!(status, 200, "{ep_pref}");
    assert_eq!(ep_pref["episodes"][0]["id"], 3);

    // Partial season, split episode, compact/DMY daily with DailyPart.
    let (status, partial) = get(
        &client,
        addr,
        "/api/v1/tv/parse",
        "Harbor.S01.Part.1.720p.HDTV",
    )
    .await;
    assert_eq!(status, 200, "{partial}");
    assert_eq!(
        partial["parsed"]["numbering"],
        serde_json::json!({"kind": "partial_season", "season": 1, "part": 1})
    );
    assert!(partial["episodes"].as_array().unwrap().is_empty());

    let (status, split) = get(
        &client,
        addr,
        "/api/v1/tv/parse",
        "Harbor.S01E01a.1080p.WEB-DL",
    )
    .await;
    assert_eq!(status, 200, "{split}");
    assert_eq!(
        split["parsed"]["numbering"],
        serde_json::json!({"kind": "split_episode", "season": 1, "episode": 1, "part": "a"})
    );
    assert_eq!(split["episodes"][0]["id"], 1);

    for daily_title in [
        "Harbor.20240229.Part.1.720p.HDTV",
        "Harbor.29.02.2024.Part.1.720p.HDTV",
    ] {
        let (status, daily) = get(&client, addr, "/api/v1/tv/parse", daily_title).await;
        assert_eq!(status, 200, "{daily}");
        assert_eq!(
            daily["parsed"]["numbering"],
            serde_json::json!({"kind": "daily", "date": "2024-02-29", "part": 1})
        );
        assert_eq!(daily["episodes"][0]["id"], 1);
    }

    server.abort();
    let _ = server.await;
}

#[tokio::test]
async fn expanded_movie_parser_ids_and_yearless_resolve_over_real_http() {
    let sandbox = Sandbox::new();
    let db = Arc::new(Database::open_local(sandbox.0.join("db")).await.unwrap());
    let c = db.connect().await.unwrap();
    c.execute_batch(
        "INSERT INTO movie_metadata(id,tmdb_id,imdb_id,title,year) VALUES
            (1,603,'tt0133093','Harbor',1982),
            (2,604,'tt0133094','Harbor',2011),
            (3,605,'tt0133095','Solo',2018);
         INSERT INTO movies(id,metadata_id,path) VALUES
            (1,1,'/movies/harbor-1982'),
            (2,2,'/movies/harbor-2011'),
            (3,3,'/movies/solo-2018');",
    )
    .await
    .unwrap();
    let (addr, server) = serve(db).await;
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(10))
        .build()
        .unwrap();

    // Movie ID tags disambiguate yearless remakes; yearless unique title resolves;
    // yearless ambiguous title stays null.
    let (status, by_tmdb) = get(&client, addr, "/api/v1/movies/parse", "Harbor {tmdb-604}").await;
    assert_eq!(status, 200, "{by_tmdb}");
    assert_eq!(by_tmdb["movie"]["id"], 2, "{by_tmdb}");
    assert_eq!(by_tmdb["parsed"]["tmdb_id"], 604);
    assert!(by_tmdb["parsed"]["year"].is_null());

    let (status, by_imdb) = get(
        &client,
        addr,
        "/api/v1/movies/parse",
        "Harbor.tt0133093.1080p.BluRay",
    )
    .await;
    assert_eq!(status, 200, "{by_imdb}");
    assert_eq!(by_imdb["movie"]["id"], 1, "{by_imdb}");
    assert_eq!(by_imdb["parsed"]["imdb_id"], "tt0133093");

    let (status, by_path_id) = get_param(
        &client,
        addr,
        "/api/v1/movies/parse",
        "path",
        "/nonexistent/Movies/Harbor {tmdb-604}/Harbor.1080p.BluRay.mkv",
    )
    .await;
    assert_eq!(status, 200, "{by_path_id}");
    assert_eq!(by_path_id["movie"]["id"], 2, "{by_path_id}");
    assert_eq!(by_path_id["parsed"]["tmdb_id"], 604);

    let (status, unique_yearless) =
        get(&client, addr, "/api/v1/movies/parse", "Solo.1080p.WEB-DL").await;
    assert_eq!(status, 200, "{unique_yearless}");
    assert_eq!(unique_yearless["movie"]["id"], 3, "{unique_yearless}");

    let (status, ambiguous_yearless) =
        get(&client, addr, "/api/v1/movies/parse", "Harbor.1080p.WEB-DL").await;
    assert_eq!(status, 200, "{ambiguous_yearless}");
    assert!(ambiguous_yearless["parsed"].is_object());
    assert!(ambiguous_yearless["movie"].is_null());

    server.abort();
    let _ = server.await;
}
