use axum::{
    body::Bytes,
    extract::{OriginalUri, State},
    http::{Method, StatusCode},
    response::{IntoResponse, Response},
};
use hrrdarr::{commands, db::Database, providers};
use serde_json::{Value, json};
use std::{
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU8, Ordering},
    },
    time::Duration,
};
struct Scratch(PathBuf);
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
struct Server(tokio::task::JoinHandle<()>);
impl Server {
    async fn stop(mut self) {
        self.0.abort();
        let _ = (&mut self.0).await;
    }
}
impl Drop for Server {
    fn drop(&mut self) {
        self.0.abort();
    }
}
// Owned HTTP peers; private locators never become client-supplied grab authority.
#[derive(Default)]
struct Remote {
    items: Mutex<Vec<Value>>,
    adds: Mutex<Vec<String>>,
    offsets: Mutex<Vec<u32>>,
    indexer_requests: Mutex<Vec<String>>,
    endpoint: Mutex<String>,
    mode: AtomicU8,
    started: tokio::sync::Notify,
    release: tokio::sync::Notify,
}
fn hash(tv: bool, better: bool) -> String {
    (match (tv, better) {
        (true, false) => "1",
        (true, true) => "2",
        (false, false) => "3",
        (false, true) => "4",
    })
    .repeat(40)
}
fn item(hash: &str, category: &str) -> Value {
    json!({"hash":hash,"infohash_v1":hash,"infohash_v2":"","category":category,"name":"safe item","state":"downloading","progress":0.5,"size":100,"amount_left":50,"dlspeed":2,"upspeed":1,"eta":25,"ratio":0.2,"seeding_time":0,"priority":5,"force_start":false,"ratio_limit":-2.0,"seeding_time_limit":-2,"inactive_seeding_time_limit":-1,"seq_dl":false,"f_l_piece_prio":false,"auto_tmm":false,"tags":""})
}
async fn remote(
    State(s): State<Arc<Remote>>,
    method: Method,
    OriginalUri(uri): OriginalUri,
    body: Bytes,
) -> Response {
    let q: std::collections::HashMap<_, _> =
        url::form_urlencoded::parse(uri.query().unwrap_or("").as_bytes())
            .into_owned()
            .collect();
    if uri.path() == "/" || uri.path() == "/api" {
        s.indexer_requests.lock().unwrap().push(uri.to_string());
        if q.get("t").is_some_and(|v| v == "caps") {
            return r#"<caps><limits max="100" default="100"/><searching><search available="yes" supportedParams="q"/><tv-search available="yes" supportedParams="q,tvdbid,season,ep"/><movie-search available="yes" supportedParams="q,tmdbid"/></searching><categories><category id="5000"><subcat id="5030"/><subcat id="5040"/></category><category id="2000"><subcat id="2030"/></category></categories></caps>"#.into_response();
        }
        if matches!(s.mode.load(Ordering::SeqCst), 10 | 11) {
            let hash = hash(true, true);
            let locator = if s.mode.load(Ordering::SeqCst) == 11 {
                "http://127.0.0.1:1/valid.nzb".to_string()
            } else {
                format!("magnet:?xt=urn:btih:{hash}")
            };
            // The missing locator is an item warning; its valid sibling must survive for
            // tolerant trackers, while Torznab/Newznab keep their strict feed contract.
            let body = format!(
                r#"<rss xmlns:torznab="http://torznab.com/schemas/2015/feed" xmlns:nyaa="https://nyaa.si/xmlns/nyaa"><channel>
                <item><title>Harbor.S01E01.1080p.WEB-DL</title><guid>PRIVATE_RSS_GUID-{hash}</guid><pubDate>Mon, 01 Jan 2024 12:00:00 +0000</pubDate><link>{locator}</link><torznab:attr name="category" value="5030"/><torznab:attr name="size" value="1073741824"/><nyaa:size>1 GiB</nyaa:size></item>
                <item><title>Malformed sibling</title><pubDate>Mon, 01 Jan 2024 12:00:00 +0000</pubDate></item>
                </channel></rss>"#
            );
            let parsed = providers::indexer::parse_page(
                &body,
                0,
                100,
                s.mode.load(Ordering::SeqCst) != 11,
                hrrdarr::api::MediaDomain::Tv,
            )
            .unwrap();
            assert_eq!(
                parsed.items.len(),
                1,
                "strict fixture has one valid sibling"
            );
            assert_eq!(parsed.warnings.len(), 1, "fixture exercises item warnings");
            return body.into_response();
        }
        let offset = q
            .get("offset")
            .map(|v| v.parse::<u32>().unwrap())
            .unwrap_or(0);
        s.offsets.lock().unwrap().push(offset);
        if s.mode.load(Ordering::SeqCst) == 9 && offset == 0 {
            s.started.notify_one();
            s.release.notified().await;
        }
        if s.mode.load(Ordering::SeqCst) == 5 && offset > 0 {
            return StatusCode::UNAUTHORIZED.into_response();
        }
        let tv = q.get("cat").is_some_and(|v| v.contains("5030"));
        let better = offset > 0;
        let identity = if tv {
            if s.mode.load(Ordering::SeqCst) == 12 {
                "Harbor.S01E01E02"
            } else {
                "Harbor.S01E01"
            }
        } else if s.mode.load(Ordering::SeqCst) == 2 {
            "Harbor.2021"
        } else {
            "Harbor.2020"
        };
        let quality = if matches!(s.mode.load(Ordering::SeqCst), 6..=8) {
            match (s.mode.load(Ordering::SeqCst), better) {
                (7, true) => "1080p.Other.PROPER",
                (8, true) => "1080p.Other.REAL",
                (8, false) => "1080p.Preferred.PROPER",
                (_, true) => "1080p.Other",
                (_, false) => "1080p.Preferred",
            }
        } else if better {
            "1080p"
        } else {
            "720p"
        };
        let cat = if s.mode.load(Ordering::SeqCst) == 1 {
            if tv { 2030 } else { 5030 }
        } else if tv {
            5030
        } else {
            2030
        };
        let hash = hash(tv, better);
        let locator = if s.mode.load(Ordering::SeqCst) == 3 {
            format!("{}/torrent", s.endpoint.lock().unwrap())
        } else {
            format!("magnet:?xt=urn:btih:{hash}")
        };
        let (suffix, flags) = if s.mode.load(Ordering::SeqCst) == 13 {
            (
                ".REPACK-FAKE",
                if better {
                    r#"<torznab:attr name="downloadvolumefactor" value="0"/><comments>https://tracker.example/details/2?apikey=PRIVATE_RSS_KEY</comments>"#
                } else {
                    r#"<torznab:attr name="downloadvolumefactor" value="0"/><comments>https://tracker.example/details/1#comments</comments>"#
                },
            )
        } else {
            ("", "")
        };
        let entry = if offset < 2 {
            format!(
                r#"<item><title>{identity}.{quality}.WEB-DL{suffix}</title>{flags}<guid>PRIVATE_RSS_GUID-{hash}</guid><pubDate>Mon, 01 Jan 2024 12:00:00 +0000</pubDate><link>{locator}</link><torznab:attr name="category" value="{cat}"/><torznab:attr name="size" value="1073741824"/></item>"#
            )
        } else {
            String::new()
        };
        return format!(r#"<rss xmlns:torznab="http://torznab.com/schemas/2015/feed"><channel><torznab:response offset="{offset}" total="2"/>{entry}</channel></rss>"#).into_response();
    }
    if uri.path() == "/torrent" {
        s.started.notify_one();
        s.release.notified().await;
        return b"d4:infod6:lengthi1e4:name1:x12:piece lengthi16384e6:pieces20:aaaaaaaaaaaaaaaaaaaaee".to_vec().into_response();
    }
    if uri.path().ends_with("webapiVersion") {
        return "2.8.4".into_response();
    }
    if uri.path().ends_with("preferences") {
        return axum::Json(json!({"queueing_enabled":true,"dht":true,"save_path":"/remote","max_ratio_enabled":false,"max_ratio":-1,"max_seeding_time_enabled":false,"max_seeding_time":-1,"max_ratio_act":0})).into_response();
    }
    if uri.path().ends_with("categories") {
        return axum::Json(
            json!({"tv":{"savePath":"/remote/tv"},"movies":{"savePath":"/remote/movies"}}),
        )
        .into_response();
    }
    if uri.path().ends_with("torrents/info") {
        let rows = s
            .items
            .lock()
            .unwrap()
            .iter()
            .filter(|r| {
                q.get("category")
                    .is_none_or(|v| r["category"] == v.as_str())
                    && q.get("hashes")
                        .is_none_or(|v| v.split('|').any(|h| r["hash"] == h))
            })
            .cloned()
            .collect::<Vec<_>>();
        return axum::Json(rows).into_response();
    }
    if uri.path().ends_with("torrents/add") {
        assert_eq!(method, Method::POST);
        let fields: std::collections::HashMap<_, _> =
            url::form_urlencoded::parse(&body).into_owned().collect();
        let magnet = url::Url::parse(fields.get("urls").expect("selected magnet")).unwrap();
        let selected = magnet
            .query_pairs()
            .find(|(k, _)| k == "xt")
            .unwrap()
            .1
            .strip_prefix("urn:btih:")
            .unwrap()
            .to_string();
        {
            let mut adds = s.adds.lock().unwrap();
            assert!(adds.len() < 8, "bounded owned submission fixture");
            adds.push(selected.clone());
        }
        s.items
            .lock()
            .unwrap()
            .push(item(&selected, fields.get("category").unwrap()));
        if s.mode.load(Ordering::SeqCst) == 4 {
            s.started.notify_one();
            s.release.notified().await;
        }
        return "Ok.".into_response();
    }
    (StatusCode::NOT_FOUND, "unexpected owned request").into_response()
}
async fn serve(app: axum::Router) -> (String, Server) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    (
        base,
        Server(tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap()
        })),
    )
}
async fn request(base: &str, method: &str, path: &str, body: Value) -> (u16, Value) {
    let response = reqwest::Client::builder()
        .no_proxy()
        // V3 grab can wait behind background work on shared CI runners.
        .timeout(Duration::from_secs(20))
        .build()
        .unwrap()
        .request(method.parse().unwrap(), format!("{base}{path}"))
        .header("content-type", "application/json")
        // V3 interactive searches wait for their results by default (#334); these tests step
        // through the pending answers themselves.
        .header("prefer", "respond-async")
        .body(body.to_string())
        .send()
        .await
        .unwrap();
    let status = response.status().as_u16();
    let text = response.text().await.unwrap();
    assert!(
        !text.contains("PRIVATE_RSS_GUID") && !text.contains("PRIVATE_RSS_LOCATOR"),
        "private feed facts cannot enter API responses"
    );
    (
        status,
        if status == 204 {
            Value::Null
        } else {
            serde_json::from_str(&text).unwrap_or_else(|_| panic!("{status} {text}"))
        },
    )
}
async fn app(db: Arc<Database>) -> (String, Server, providers::RefreshClient) {
    let key = Arc::new(providers::CredentialKey::from_hex(&"11".repeat(32)).unwrap());
    let (router, client) = providers::router_with_refresh(db.clone(), Some(key));
    let (base, server) = serve(
        router
            .merge(commands::router(db.clone()))
            .merge(hrrdarr::search::router(db.clone(), client.clone()))
            .merge(hrrdarr::release_profiles::router(db)),
    )
    .await;
    (base, server, client)
}
async fn seed(db: &Database) {
    // Any (-1) keeps this fixture language-unrestricted; Original (-2) requires audio matching.
    db.connect().await.unwrap().execute_batch("INSERT INTO series(id,tvdb_id,title,path)VALUES(1,101,'Harbor','/owned-fictional-tv'); INSERT INTO seasons(series_id,number)VALUES(1,1); INSERT INTO episodes(id,series_id,season,number,title,runtime,air_date_utc)VALUES(1,1,1,1,'Pilot',45,'2099-01-01 00:00:00'); INSERT INTO movie_metadata(id,tmdb_id,title,year,runtime,digital_release)VALUES(1,201,'Harbor',2020,100,'2099-01-01 00:00:00'); INSERT INTO movies(id,metadata_id,path)VALUES(1,1,'/owned-fictional-movie'); INSERT INTO quality_profiles VALUES(1,'tv','HD'),(2,'movies','HD'); INSERT INTO quality_profile_items(profile_id,media_type,quality_id,position,allowed)VALUES(1,'tv',5,0,1),(1,'tv',3,1,1),(2,'movies',5,0,1),(2,'movies',3,1,1); INSERT INTO quality_profile_policies(profile_id,media_type,upgrade_allowed,cutoff_quality_id,min_format_score,cutoff_format_score,min_upgrade_format_score,language_id)VALUES(1,'tv',1,3,0,0,1,NULL),(2,'movies',1,3,0,0,1,-1); INSERT INTO library_settings(media_type,series_id,quality_profile_id,series_type,use_scene_numbering)VALUES('tv',1,1,'standard',0); INSERT INTO library_settings(media_type,movie_id,quality_profile_id,minimum_availability)VALUES('movies',1,2,'released'); INSERT INTO release_delay_policies VALUES('tv',0,0,0),('movies',0,0,0);").await.unwrap();
}
async fn providers(base: &str, remote: &str) -> (Value, Value) {
    let mut values = Vec::new();
    for settings in [
        json!({"implementation":"torznab","endpoint":remote,"tv":{"categories":[5030],"anime_categories":[]},"movies":{"categories":[2030]}}),
        json!({"implementation":"qbittorrent","endpoint":remote,"tv":{"category":"tv","imported_category":null,"recent_priority":0,"older_priority":0},"movies":{"category":"movies","imported_category":null,"recent_priority":0,"older_priority":0}}),
    ] {
        let (code, value) = request(
            base,
            "POST",
            "/api/v1/providers",
            json!({"name":format!("owned {}",uuid::Uuid::new_v4()),"enabled":true,"priority":1,"settings":settings}),
        )
        .await;
        assert_eq!(code, 201, "{value}");
        values.push(value)
    }
    (values.remove(0), values.remove(0))
}
async fn bind_client(base: &str, indexer: &Value, media: &str, client: &Value) -> Value {
    let mut settings = indexer["settings"].clone();
    settings[media]["download_client_id"] = client["id"].clone();
    let (code, updated) = request(
        base, "PUT", &format!("/api/v1/providers/{}", indexer["id"].as_str().unwrap()),
        json!({"revision":indexer["revision"],"name":"bound indexer","enabled":true,"priority":1,"settings":settings}),
    ).await;
    assert_eq!(code, 200, "{updated}");
    updated
}
fn input(indexer: &Value, client: &Value, tv: bool, mode: &str) -> Value {
    json!({"request_id":uuid::Uuid::new_v4(),"mode":mode,"target":{"media_type":if tv {"episode"}else{"movie"},"id":1},"indexer_id":indexer["id"],"indexer_revision":indexer["revision"],"client_id":client["id"],"client_revision":client["revision"],"priority":"normal"})
}
async fn settled(base: &str, id: &Value) -> Value {
    tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            let (status, row) = request(
                base,
                "GET",
                &format!("/api/v1/search/commands/{}", id.as_str().unwrap()),
                Value::Null,
            )
            .await;
            assert_eq!(status, 200, "{row}");
            if matches!(
                row["status"].as_str(),
                Some("succeeded" | "failed" | "cancelled")
            ) {
                return row;
            }
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    })
    .await
    .expect("search command settlement deadline")
}
async fn candidate_status(base: &str, id: &str, expected: &str) -> Value {
    tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            let (status, rows) = request(base, "GET", "/api/v1/rss/candidates", Value::Null).await;
            assert_eq!(status, 200, "{rows}");
            if let Some(row) = rows["items"]
                .as_array()
                .unwrap()
                .iter()
                .find(|r| r["id"] == id)
            {
                if row["status"] == expected {
                    return row.clone();
                }
                assert!(
                    !matches!(row["status"].as_str(), Some("failed" | "rejected")),
                    "selected candidate rejected: {row}"
                );
            }
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    })
    .await
    .expect("selected candidate observation deadline")
}
async fn observed(base: &str, id: &str) -> Value {
    candidate_status(base, id, "observed").await
}
async fn offers(base: &str, id: &Value) -> Vec<Value> {
    let (status, page) = request(
        base,
        "GET",
        &format!("/api/v1/search/commands/{}/results", id.as_str().unwrap()),
        Value::Null,
    )
    .await;
    assert_eq!(status, 200, "{page}");
    page["items"].as_array().unwrap().clone()
}

// The protocol tests use HTTP for every command/result/candidate. Only the capacity
// tests below additionally seed historical or deferred rows to fill the shared pools.
#[tokio::test]
async fn movie_catalog_aliases_cannot_exhaust_the_tracker_command_before_publication() {
    let scratch =
        Scratch(std::env::temp_dir().join(format!("hrrdarr-alias-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir(&scratch.0).unwrap();
    let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
    seed(&db).await;
    let c = db.connect().await.unwrap();
    c.execute_batch("UPDATE movie_metadata SET imdb_id='tt1234567' WHERE id=1;
        WITH RECURSIVE seq(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM seq WHERE n<17)
        INSERT INTO movie_alternative_titles(metadata_id,title) SELECT 1,printf('Alias %02d',n) FROM seq;").await.unwrap();
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let hits = seen.clone();
    let (origin,remote_server)=serve(axum::Router::new().route("/",axum::routing::get(move |axum::extract::Query(q):axum::extract::Query<std::collections::HashMap<String,String>>|{
        let hits=hits.clone();
        async move {
            if let Some(id)=q.get("query") {
                hits.lock().unwrap().push(id.clone());
                return axum::Json(json!([{"id":123,"name":"Harbor.2020.1080p.WEB-DL","imdb":"tt1234567","upload_date":"2025-05-10 02:00:00","size":1073741824}])).into_response();
            }
            let name=&q["term"];
            hits.lock().unwrap().push(name.clone());
            format!(r#"<rss><channel><item><title>Harbor.2020.1080p.WEB-DL</title><guid>{name}</guid><pubDate>Tue, 02 Jan 2024 12:00:00 +0000</pubDate><enclosure type="application/x-bittorrent" length="1073741824" url="http://127.0.0.1:1/movie.torrent"/></item></channel></rss>"#).into_response()
        }
    }))).await;
    let (base, server, client) = app(db.clone()).await;
    let (_, download) = providers(&base, &origin).await;
    let runtime = commands::start(db.clone(), client).await.unwrap();
    for kind in ["filelist", "nyaa"] {
        let mut config = json!({"name":kind,"priority":1,"enabled":true,"settings":{"implementation":kind,"endpoint":origin,"tv":null,"movies":{}}});
        if kind == "filelist" {
            config["credentials"] =
                json!({"kind":"username_password","username":"test-user","password":"test-pass"});
        }
        let (code, indexer) = request(&base, "POST", "/api/v1/providers", config).await;
        assert_eq!(code, 201, "{indexer}");
        let id = submit(&base, &indexer, &download, false, "interactive").await;
        let done = settled(&base, &id).await;
        assert_eq!(done["status"], "succeeded", "{done}");
        let rows = offers(&base, &id).await;
        assert!(
            rows.iter()
                .any(|r| r["decision"]["disposition"] == "accept"),
            "{rows:?}"
        );
        let queries = std::mem::take(&mut *seen.lock().unwrap());
        if kind == "filelist" {
            assert_eq!(queries, ["tt1234567"])
        } else {
            assert_eq!(queries[0], "Harbor 2020");
            assert_eq!(queries.len(), 10);
            assert_eq!(queries[9], "Alias 09 2020");
        }
    }
    runtime.shutdown().await;
    server.stop().await;
    remote_server.stop().await;
}

#[tokio::test]
async fn library_tracker_search_refuses_unsupported_numbering_and_uses_verified_imdb_and_anime_coordinates()
 {
    let scratch =
        Scratch(std::env::temp_dir().join(format!("hrrdarr-indexer-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir(&scratch.0).unwrap();
    let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
    seed(&db).await;
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let hits = seen.clone();
    let (origin, remote_server)=serve(axum::Router::new().route("/", axum::routing::get(move |axum::extract::Query(q):axum::extract::Query<std::collections::HashMap<String,String>>| {
        let hits=hits.clone();
        async move {
            let result=if q.get("season").is_some_and(|s|s=="1") {
                json!([{"id":41,"name":"Harbor.S01E01.1080p.WEB-DL","imdb":"tt0123456","size":1073741824,"upload_date":"2025-03-02 14:00:00"},
                       {"id":42,"name":"Harbor.S01E01.720p.WEB-DL","imdb":"tt0123457","size":1073741824,"upload_date":"2025-03-02 14:00:00"}])
            } else { json!([]) };
            hits.lock().unwrap().push(q);
            axum::Json(result)
        }
    }))).await;
    let (base, server, client) = app(db.clone()).await;
    let (_, download) = providers(&base, &origin).await;
    let (code,indexer)=request(&base,"POST","/api/v1/providers",json!({"name":"Anime FileList","enabled":true,"priority":1,
        "credentials":{"kind":"username_password","username":"fixture","password":"private-key"},
        "settings":{"endpoint":origin,"implementation":"filelist","tv":{"anime_categories":[24]},"movies":null}})).await;
    assert_eq!(code, 201, "{indexer}");
    let runtime = commands::start(db.clone(), client).await.unwrap();
    let refused = submit(&base, &indexer, &download, true, "interactive").await;
    let result = settled(&base, &refused).await;
    assert_eq!(result["status"], "failed", "{result}");
    assert!(result["dispatch_completed_at"].is_null());
    assert_eq!(native_last_search(&db, true).await, None);
    assert!(seen.lock().unwrap().is_empty());
    db.connect().await.unwrap().execute_batch("UPDATE series SET imdb_id='tt0123456' WHERE id=1; UPDATE library_settings SET series_type='anime' WHERE series_id=1; UPDATE episodes SET absolute_episode_number=23 WHERE id=1").await.unwrap();
    let id = submit(&base, &indexer, &download, true, "interactive").await;
    let done = settled(&base, &id).await;
    assert_eq!(done["status"], "succeeded", "{done}");
    let rows = offers(&base, &id).await;
    assert_eq!(rows.len(), 2, "{rows:?}");
    for row in rows {
        let matches = row["metadata"]["title"].as_str().unwrap().contains("1080p");
        assert_eq!(
            row["decision"]["disposition"],
            if matches { "accept" } else { "reject" },
            "{row}"
        );
    }
    let queries = seen.lock().unwrap().clone();
    assert_eq!(queries.len(), 2, "{queries:?}");
    for (q, (season, episode)) in queries.iter().zip([("0", "23"), ("1", "1")]) {
        assert_eq!(q["type"], "imdb");
        assert_eq!(q["query"], "tt0123456");
        assert_eq!(q["category"], "24");
        assert_eq!(q["season"], season);
        assert_eq!(q["episode"], episode);
    }
    runtime.shutdown().await;
    server.stop().await;
    remote_server.stop().await;
}

/// #646: a scene-numbered series searches with the scene season/episode coordinates, and
/// with the scene absolute number for anime. Without a known mapping the episode's own
/// numbers remain the target, as in the reference.
#[tokio::test]
async fn scene_numbered_episode_searches_with_scene_coordinates() {
    let scratch = Scratch(
        std::env::temp_dir().join(format!("hrrdarr-scene-search-{}", uuid::Uuid::new_v4())),
    );
    std::fs::create_dir(&scratch.0).unwrap();
    let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
    seed(&db).await;
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let hits = seen.clone();
    let (origin, remote_server) = serve(axum::Router::new().fallback(axum::routing::get(
        move |axum::extract::OriginalUri(uri): axum::extract::OriginalUri,
              axum::extract::Query(q): axum::extract::Query<
            std::collections::HashMap<String, String>,
        >| {
            let hits = hits.clone();
            async move {
                if q.get("t").is_some_and(|v| v == "caps") {
                    return r#"<caps><limits max="100" default="100"/><searching><search available="yes" supportedParams="q"/><tv-search available="yes" supportedParams="q,tvdbid,season,ep"/><movie-search available="yes" supportedParams="q,tmdbid"/></searching><categories><category id="5000"><subcat id="5030"/></category><category id="2000"><subcat id="2030"/></category></categories></caps>"#.into_response();
                }
                hits.lock().unwrap().push((uri.path().to_string(), q.clone()));
                // The peer answers with the coordinates it was asked for.
                let title = if q.get("season").is_some_and(|s| s == "1")
                    && q.get("ep").is_some_and(|e| e == "1")
                {
                    "Harbor.S01E01.1080p.WEB-DL"
                } else {
                    "Harbor.S02E03.1080p.WEB-DL"
                };
                format!(r#"<rss xmlns:torznab="http://torznab.com/schemas/2015/feed"><channel><item><title>{title}</title><guid>scene-release</guid><pubDate>Mon, 01 Jan 2024 12:00:00 +0000</pubDate><link>magnet:?xt=urn:btih:cccccccccccccccccccccccccccccccccccccccc</link><torznab:attr name="category" value="5030"/><torznab:attr name="size" value="1073741824"/></item></channel></rss>"#).into_response()
            }
        },
    )))
    .await;
    let (base, server, client) = app(db.clone()).await;
    let (indexer, download) = providers(&base, &origin).await;
    db.connect()
        .await
        .unwrap()
        .execute_batch(
            "UPDATE library_settings SET use_scene_numbering=1 WHERE series_id=1;
             UPDATE episodes SET scene_season_number=2, scene_episode_number=3 WHERE id=1;",
        )
        .await
        .unwrap();
    let runtime = commands::start(db.clone(), client).await.unwrap();
    let id = submit(&base, &indexer, &download, true, "interactive").await;
    let done = settled(&base, &id).await;
    assert_eq!(done["status"], "succeeded", "{done}");
    let rows = offers(&base, &id).await;
    assert_eq!(rows.len(), 1, "{rows:?}");
    // The scene-numbered release resolves to the episode through its scene columns.
    assert_eq!(rows[0]["decision"]["disposition"], "accept", "{rows:?}");
    assert_eq!(rows[0]["decision"]["target"]["episode_ids"], json!([1]));
    {
        let queries = seen.lock().unwrap();
        assert!(
            queries
                .iter()
                .any(|(_, q)| q.get("season").is_some_and(|s| s == "2")
                    && q.get("ep").is_some_and(|e| e == "3")),
            "{queries:?}"
        );
    }
    // Without a known scene mapping the episode's own numbers remain the target.
    seen.lock().unwrap().clear();
    db.connect()
        .await
        .unwrap()
        .execute_batch(
            "UPDATE episodes SET scene_season_number=NULL, scene_episode_number=NULL WHERE id=1;",
        )
        .await
        .unwrap();
    let id = submit(&base, &indexer, &download, true, "interactive").await;
    let done = settled(&base, &id).await;
    assert_eq!(done["status"], "succeeded", "{done}");
    {
        let queries = seen.lock().unwrap();
        assert!(
            queries
                .iter()
                .any(|(_, q)| q.get("season").is_some_and(|s| s == "1")
                    && q.get("ep").is_some_and(|e| e == "1")),
            "{queries:?}"
        );
    }
    // The ordinary-numbered answer is accepted too: matching honors the same fallback.
    let rows = offers(&base, &id).await;
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0]["decision"]["disposition"], "accept", "{rows:?}");
    assert_eq!(rows[0]["decision"]["target"]["episode_ids"], json!([1]));
    // Anime searches with the scene absolute number.
    seen.lock().unwrap().clear();
    db.connect()
        .await
        .unwrap()
        .execute_batch(
            "UPDATE library_settings SET series_type='anime' WHERE series_id=1;
             UPDATE episodes SET absolute_episode_number=23, scene_absolute_episode_number=50, scene_season_number=2, scene_episode_number=3 WHERE id=1;",
        )
        .await
        .unwrap();
    let mut settings = indexer["settings"].clone();
    settings["tv"]["anime_categories"] = json!([5040]);
    let (code, anime_indexer) = request(
        &base,
        "PUT",
        &format!("/api/v1/providers/{}", indexer["id"].as_str().unwrap()),
        json!({"revision":indexer["revision"],"name":"scene indexer","enabled":true,"priority":1,"settings":settings}),
    )
    .await;
    assert_eq!(code, 200, "{anime_indexer}");
    let id = submit(&base, &anime_indexer, &download, true, "interactive").await;
    let done = settled(&base, &id).await;
    assert_eq!(done["status"], "succeeded", "{done}");
    {
        let queries = seen.lock().unwrap();
        assert!(
            queries
                .iter()
                .any(|(_, q)| q.get("q").is_some_and(|v| v == "50")),
            "{queries:?}"
        );
    }
    runtime.shutdown().await;
    server.stop().await;
    remote_server.stop().await;
}

#[tokio::test]
async fn search_item_warning_policy_preserves_tracker_results_and_strict_feeds() {
    for implementation in ["nyaa", "torznab", "newznab"] {
        for mode in ["automatic", "interactive"] {
            let scratch = Scratch(
                std::env::temp_dir()
                    .join(format!("hrrdarr-search-warnings-{}", uuid::Uuid::new_v4())),
            );
            std::fs::create_dir(&scratch.0).unwrap();
            let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
            seed(&db).await;
            let remote_state = Arc::new(Remote::default());
            remote_state.mode.store(
                if implementation == "newznab" { 11 } else { 10 },
                Ordering::SeqCst,
            );
            let (remote_base, remote_server) = serve(
                axum::Router::new()
                    .fallback(remote)
                    .with_state(remote_state.clone()),
            )
            .await;
            let (base, server, client) = app(db.clone()).await;
            let (_, download) = providers(&base, &remote_base).await;
            let scope = if implementation == "nyaa" {
                // This case searches standard episode coordinates, not an anime absolute.
                json!({"anime_standard_format_search":true})
            } else {
                json!({"categories":[5030],"anime_categories":[]})
            };
            let (code, indexer) = request(&base, "POST", "/api/v1/providers", json!({
                "name":"mixed feed", "enabled":true, "priority":1,
                "settings":{"implementation":implementation,"endpoint":remote_base,"tv":scope,"movies":null}
            })).await;
            assert_eq!(code, 201, "{implementation}: {indexer}");
            let runtime = commands::start(db.clone(), client).await.unwrap();
            let mut intent = input(&indexer, &download, true, mode);
            // Default selection lets the strict NZB feed reach fetching without binding a
            // torrent client; invalid feeds must fail before any candidate is published.
            if implementation == "newznab" {
                let object = intent.as_object_mut().unwrap();
                object.remove("client_id");
                object.remove("client_revision");
                object.insert("client_selection".into(), json!({"kind":"default"}));
            }
            let (code, command) = request(&base, "POST", "/api/v1/search/commands", intent).await;
            assert_eq!(code, 202, "{implementation}/{mode}: {command}");
            let done = settled(&base, &command["id"]).await;
            let results = offers(&base, &command["id"]).await;
            if implementation == "nyaa" {
                assert_eq!(done["status"], "succeeded", "{mode}: {done}");
                assert_eq!(done["fetch_complete"], true);
                assert_eq!(
                    results.len(),
                    1,
                    "only the valid sibling is retained: {results:?}"
                );
                assert_eq!(
                    results[0]["metadata"]["title"],
                    "Harbor.S01E01.1080p.WEB-DL"
                );
                let candidate_id = if mode == "automatic" {
                    done["selected_candidate_id"].as_str().unwrap().to_owned()
                } else {
                    assert!(
                        remote_state.adds.lock().unwrap().is_empty(),
                        "listing must not submit"
                    );
                    let (code, receipt) = request(
                        &base,
                        "POST",
                        &format!(
                            "/api/v1/search/results/{}/grab",
                            results[0]["id"].as_str().unwrap()
                        ),
                        json!({}),
                    )
                    .await;
                    assert!((200..300).contains(&code), "{receipt}");
                    receipt["id"].as_str().unwrap().to_owned()
                };
                observed(&base, &candidate_id).await;
                assert_eq!(
                    remote_state.adds.lock().unwrap().as_slice(),
                    [hash(true, true)]
                );
                // Both grabs have search results. Only the interactive one should skip retry.
                let c = db.connect().await.unwrap();
                c.execute_batch("UPDATE completed_download_handling_settings SET retry_failed=1,retry_interactive=0;
                    INSERT INTO download_failures(candidate_id,failed_at,manual,blocklisted,replacement)
                    SELECT id,unixepoch(),0,1,'pending' FROM rss_candidates WHERE status='observed';").await.unwrap();
                tokio::time::timeout(Duration::from_secs(30), async {
                    loop {
                        let row = c
                            .query(
                                "SELECT replacement FROM download_failures WHERE candidate_id=?",
                                [candidate_id.as_str()],
                            )
                            .await
                            .unwrap()
                            .next()
                            .await
                            .unwrap()
                            .unwrap();
                        let state = row.get::<String>(0).unwrap();
                        if state != "pending" {
                            assert_eq!(
                                state,
                                if mode == "automatic" {
                                    "admitted"
                                } else {
                                    "skipped"
                                }
                            );
                            break;
                        }
                        tokio::time::sleep(Duration::from_millis(100)).await;
                    }
                })
                .await
                .unwrap();
            } else {
                assert_eq!(done["status"], "failed", "{implementation}/{mode}: {done}");
                assert_eq!(done["error_code"], "invalid_release", "{done}");
                assert!(
                    results.is_empty(),
                    "strict feeds cannot publish partial results"
                );
                assert!(remote_state.adds.lock().unwrap().is_empty());
            }
            runtime.shutdown().await;
            server.stop().await;
            remote_server.stop().await;
        }
    }
}

#[tokio::test]
async fn automatic_and_interactive_search_preserve_context_targets_and_replay() {
    for (interactive, selection) in [
        (false, "legacy_fixed"),
        (true, "legacy_fixed"),
        (false, "default"),
        (true, "default"),
        (false, "explicit"),
        (true, "explicit"),
    ] {
        let scratch =
            Scratch(std::env::temp_dir().join(format!("hrrdarr-search-{}", uuid::Uuid::new_v4())));
        std::fs::create_dir(&scratch.0).unwrap();
        let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
        seed(&db).await;
        let remote_state = Arc::new(Remote::default());
        let (remote_base, remote_server) = serve(
            axum::Router::new()
                .fallback(remote)
                .with_state(remote_state.clone()),
        )
        .await;
        let (base, server, client) = app(db.clone()).await;
        let (indexer, download) = providers(&base, &remote_base).await;
        let runtime = commands::start(db.clone(), client).await.unwrap();
        // Precise release-profile timing replaces the old blanket future-airdate
        // veto. Keep this search-vs-RSS authority test using the real monitoring
        // exception; movies still exercise their independent future availability.
        db.connect()
            .await
            .unwrap()
            .execute("UPDATE series SET monitored=0", ())
            .await
            .unwrap();
        for tv in [true, false] {
            // The same private release was already rejected by background RSS.
            // A user search must retain its exception without weakening RSS rules.
            let (status, background) = request(&base, "POST", "/api/v1/rss/commands", json!({"target":{"media_type":if tv {"tv"}else{"movies"},"indexer_id":indexer["id"],"indexer_revision":1,"client_id":download["id"],"client_revision":1},"priority":"normal"})).await;
            assert_eq!(status, 202, "{background}");
            tokio::time::timeout(Duration::from_secs(20), async {
                loop {
                    let (status, row) = request(
                        &base,
                        "GET",
                        &format!(
                            "/api/v1/rss/commands/{}",
                            background["id"].as_str().unwrap()
                        ),
                        Value::Null,
                    )
                    .await;
                    assert_eq!(status, 200);
                    if row["status"] == "succeeded" {
                        break;
                    }
                    assert_ne!(row["status"], "failed", "{row}");
                    tokio::time::sleep(Duration::from_millis(30)).await;
                }
            })
            .await
            .expect("background rejection deadline");
            let (_, receipts) = request(
                &base,
                "GET",
                &format!(
                    "/api/v1/rss/candidates?command_id={}",
                    background["id"].as_str().unwrap()
                ),
                Value::Null,
            )
            .await;
            assert!(!receipts["items"].as_array().unwrap().is_empty());
            assert!(
                receipts["items"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .all(|r| r["status"] == "rejected"),
                "{receipts}"
            );
            assert_eq!(
                remote_state.adds.lock().unwrap().len(),
                if tv { 0 } else { 1 }
            );
            let mut intent = input(
                &indexer,
                &download,
                tv,
                if interactive {
                    "interactive"
                } else {
                    "automatic"
                },
            );
            if selection != "legacy_fixed" {
                let object = intent.as_object_mut().unwrap();
                object.remove("client_id");
                object.remove("client_revision");
                object.insert("client_selection".into(), if selection == "default" { json!({"kind":"default"}) } else { json!({"kind":"explicit","provider_id":download["id"],"provider_revision":download["revision"]}) });
            }
            let (code, command) =
                request(&base, "POST", "/api/v1/search/commands", intent.clone()).await;
            assert_eq!(code, 202, "{command}");
            let done = settled(&base, &command["id"]).await;
            assert_eq!(done["status"], "succeeded", "{done}");
            assert_eq!(
                done["fetch_complete"], true,
                "must finish pagination before ranking"
            );
            let results = offers(&base, &command["id"]).await;
            assert_eq!(results.len(), 2, "{results:?}");
            // Both modes expose the same profile preference used for automatic selection.
            assert!(
                results
                    .iter()
                    .all(|r| r["decision"]["preference"].is_array())
            );
            let before = if tv { 0 } else { 1 };
            let candidate_id = if interactive {
                assert_eq!(
                    remote_state.adds.lock().unwrap().len(),
                    before,
                    "listing must not submit"
                );
                let chosen = results
                    .iter()
                    .find(|r| r["metadata"]["title"].as_str().unwrap().contains("720p"))
                    .unwrap();
                let path = format!(
                    "/api/v1/search/results/{}/grab",
                    chosen["id"].as_str().unwrap()
                );
                let (a, b) = tokio::join!(
                    request(&base, "POST", &path, json!({})),
                    request(&base, "POST", &path, json!({}))
                );
                assert!((200..300).contains(&a.0), "{a:?}");
                assert!((200..300).contains(&b.0), "{b:?}");
                assert_eq!(
                    a.1["id"], b.1["id"],
                    "concurrent selection replays one receipt"
                );
                let other = results.iter().find(|r| r["id"] != chosen["id"]).unwrap();
                assert_eq!(
                    request(
                        &base,
                        "POST",
                        &format!(
                            "/api/v1/search/results/{}/grab",
                            other["id"].as_str().unwrap()
                        ),
                        json!({})
                    )
                    .await
                    .0,
                    409
                );
                a.1["id"].as_str().unwrap().to_owned()
            } else {
                done["selected_candidate_id"].as_str().unwrap().to_owned()
            };
            let receipt = observed(&base, &candidate_id).await;
            assert_eq!(receipt["source"]["selection_kind"], selection);
            assert_eq!(receipt["source"]["client_id"], download["id"]);
            let (_, selected) = request(
                &base,
                "GET",
                &format!(
                    "/api/v1/search/commands/{}",
                    command["id"].as_str().unwrap()
                ),
                Value::Null,
            )
            .await;
            assert_eq!(selected["selected_client_id"], download["id"]);
            assert_eq!(
                selected["selected_client_attempts"]
                    .as_array()
                    .unwrap()
                    .len(),
                usize::from(selection != "legacy_fixed")
            );
            if selection != "legacy_fixed" {
                assert_eq!(selected["selected_client_attempts"][0]["state"], "observed");
                assert_eq!(
                    receipt["client_attempts"][0]["client_name"],
                    download["name"]
                );
                assert_eq!(
                    selected["selected_client_attempts"][0]["client_name"],
                    download["name"]
                );
            }
            assert_eq!(
                receipt["target"]["media_type"],
                if tv { "tv" } else { "movies" }
            );
            assert_eq!(
                receipt["target"][if tv { "series_id" } else { "movie_id" }],
                1
            );
            assert_eq!(
                remote_state.adds.lock().unwrap()[before],
                hash(tv, !interactive),
                "profile rank beats numeric quality ID; interactive uses exact choice"
            );
            let (code, replay) =
                request(&base, "POST", "/api/v1/search/commands", intent.clone()).await;
            assert!((200..300).contains(&code), "{replay}");
            assert_eq!(replay["id"], command["id"]);
            let mut conflict = intent;
            conflict["mode"] = json!(if interactive {
                "automatic"
            } else {
                "interactive"
            });
            assert_eq!(
                request(&base, "POST", "/api/v1/search/commands", conflict)
                    .await
                    .0,
                409
            );
        }
        assert_eq!(remote_state.adds.lock().unwrap().len(), 2);
        assert!(
            remote_state.offsets.lock().unwrap().contains(&1),
            "better release must come from continuation"
        );
        runtime.shutdown().await;
        server.stop().await;
        remote_server.stop().await;
    }
}

// A pack covering the requested episode is one durable submission whose links are exactly
// the episodes it resolves. A sibling command for another member cannot submit it again.
#[tokio::test]
async fn pack_release_links_its_episodes_and_is_submitted_once() {
    let scratch =
        Scratch(std::env::temp_dir().join(format!("hrrdarr-search-pack-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir(&scratch.0).unwrap();
    let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
    seed(&db).await;
    // Episode 3 shares the season but is not part of the pack's numbering.
    db.connect().await.unwrap().execute_batch("INSERT INTO episodes(id,series_id,season,number,title,runtime,air_date_utc)VALUES(2,1,1,2,'Second',45,'2099-01-01 00:00:00'),(3,1,1,3,'Third',45,'2099-01-01 00:00:00')").await.unwrap();
    let remote_state = Arc::new(Remote::default());
    remote_state.mode.store(12, Ordering::SeqCst);
    let (remote_base, remote_server) = serve(
        axum::Router::new()
            .fallback(remote)
            .with_state(remote_state.clone()),
    )
    .await;
    let (base, server, client) = app(db.clone()).await;
    let (indexer, download) = providers(&base, &remote_base).await;
    let runtime = commands::start(db.clone(), client).await.unwrap();
    let (code, first) = request(
        &base,
        "POST",
        "/api/v1/search/commands",
        input(&indexer, &download, true, "interactive"),
    )
    .await;
    assert_eq!(code, 202, "{first}");
    let done = settled(&base, &first["id"]).await;
    assert_eq!(done["status"], "succeeded", "{done}");
    let results = offers(&base, &first["id"]).await;
    assert_eq!(results.len(), 2, "{results:?}");
    let pack = results
        .iter()
        .find(|r| r["metadata"]["title"].as_str().unwrap().contains("720p"))
        .unwrap();
    assert_eq!(pack["decision"]["disposition"], "accept", "{pack}");
    assert_eq!(
        pack["decision"]["target"]["episode_ids"],
        json!([1, 2]),
        "{pack}"
    );
    let (code, receipt) = request(
        &base,
        "POST",
        &format!(
            "/api/v1/search/results/{}/grab",
            pack["id"].as_str().unwrap()
        ),
        json!({}),
    )
    .await;
    assert!((200..300).contains(&code), "{receipt}");
    let observed_receipt = observed(&base, receipt["id"].as_str().unwrap()).await;
    assert_eq!(
        observed_receipt["target"]["episode_ids"],
        json!([1, 2]),
        "{observed_receipt}"
    );
    assert_eq!(
        remote_state.adds.lock().unwrap().as_slice(),
        [hash(true, false)]
    );

    // The other member's own command sees the same pack; its receipt must not submit again.
    let mut second = input(&indexer, &download, true, "interactive");
    second["target"]["id"] = json!(2);
    let (code, other) = request(&base, "POST", "/api/v1/search/commands", second).await;
    assert_eq!(code, 202, "{other}");
    let done = settled(&base, &other["id"]).await;
    assert_eq!(done["status"], "succeeded", "{done}");
    let results = offers(&base, &other["id"]).await;
    let pack = results
        .iter()
        .find(|r| r["metadata"]["title"].as_str().unwrap().contains("720p"))
        .unwrap();
    let (code, duplicate) = request(
        &base,
        "POST",
        &format!(
            "/api/v1/search/results/{}/grab",
            pack["id"].as_str().unwrap()
        ),
        json!({}),
    )
    .await;
    assert_eq!(code, 409, "{duplicate}");
    assert_eq!(duplicate["error"]["code"], "target_conflict", "{duplicate}");
    assert_eq!(pack["decision"]["reasons"], json!(["target_conflict"]));
    assert_eq!(pack["decision"]["held_by"]["receipt_id"], receipt["id"]);
    assert_eq!(remote_state.adds.lock().unwrap().len(), 1);
    runtime.shutdown().await;
    server.stop().await;
    remote_server.stop().await;
}

#[tokio::test]
async fn retained_interactive_offer_survives_database_reopen_without_becoming_automatic() {
    let scratch = Scratch(
        std::env::temp_dir().join(format!("hrrdarr-search-reopen-{}", uuid::Uuid::new_v4())),
    );
    std::fs::create_dir(&scratch.0).unwrap();
    let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
    seed(&db).await;
    let remote_state = Arc::new(Remote::default());
    let (remote_base, remote_server) = serve(
        axum::Router::new()
            .fallback(remote)
            .with_state(remote_state.clone()),
    )
    .await;
    let (base, server, client) = app(db.clone()).await;
    let (indexer, download) = providers(&base, &remote_base).await;
    let runtime = commands::start(db.clone(), client).await.unwrap();
    let intent = input(&indexer, &download, false, "interactive");
    let (code, command) = request(&base, "POST", "/api/v1/search/commands", intent.clone()).await;
    assert_eq!(code, 202, "{command}");
    assert_eq!(settled(&base, &command["id"]).await["status"], "succeeded");
    let results = offers(&base, &command["id"]).await;
    assert_eq!(results.len(), 2);
    let chosen = results
        .iter()
        .find(|r| r["metadata"]["title"].as_str().unwrap().contains("1080p"))
        .unwrap();
    assert!(remote_state.adds.lock().unwrap().is_empty());
    runtime.shutdown().await;
    server.stop().await;
    drop(db);
    let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
    let (base, server, client) = app(db.clone()).await;
    let runtime = commands::start(db, client).await.unwrap();
    let (_, replay) = request(&base, "POST", "/api/v1/search/commands", intent).await;
    assert_eq!(replay["id"], command["id"]);
    let path = format!(
        "/api/v1/search/results/{}/grab",
        chosen["id"].as_str().unwrap()
    );
    // A client cannot replace retained authority with an arbitrary locator or target.
    let(code,_)=request(&base,"POST",&path,json!({"url":"http://127.0.0.1:1/private","target":{"media_type":"episode","id":1},"context":"rss"})).await;
    assert_eq!(code, 400);
    assert!(remote_state.adds.lock().unwrap().is_empty());
    let (code, receipt) = request(&base, "POST", &path, json!({})).await;
    assert!((200..300).contains(&code), "{receipt}");
    observed(&base, receipt["id"].as_str().unwrap()).await;
    let (code, replay) = request(&base, "POST", &path, json!({})).await;
    assert!((200..300).contains(&code));
    assert_eq!(replay["id"], receipt["id"]);
    assert_eq!(
        remote_state.adds.lock().unwrap().as_slice(),
        [hash(false, true)]
    );
    runtime.shutdown().await;
    server.stop().await;
    remote_server.stop().await;
}

#[tokio::test]
async fn unselected_offers_revalidate_provider_revision_and_library_identity() {
    for stale_provider in [true, false] {
        let scratch = Scratch(
            std::env::temp_dir().join(format!("hrrdarr-search-stale-{}", uuid::Uuid::new_v4())),
        );
        std::fs::create_dir(&scratch.0).unwrap();
        let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
        seed(&db).await;
        let remote_state = Arc::new(Remote::default());
        let (remote_base, remote_server) = serve(
            axum::Router::new()
                .fallback(remote)
                .with_state(remote_state.clone()),
        )
        .await;
        let (base, server, client) = app(db.clone()).await;
        let (indexer, download) = providers(&base, &remote_base).await;
        let runtime = commands::start(db.clone(), client).await.unwrap();
        let (code, command) = request(
            &base,
            "POST",
            "/api/v1/search/commands",
            input(&indexer, &download, false, "interactive"),
        )
        .await;
        assert_eq!(code, 202, "{command}");
        assert_eq!(settled(&base, &command["id"]).await["status"], "succeeded");
        let results = offers(&base, &command["id"]).await;
        assert_eq!(results.len(), 2);
        if stale_provider {
            let(code,row)=request(&base,"PUT",&format!("/api/v1/providers/{}",download["id"].as_str().unwrap()),json!({"revision":download["revision"],"name":"changed client","enabled":true,"priority":1,"settings":download["settings"]})).await;
            assert_eq!(code, 200, "{row}");
        } else {
            // Metadata refresh can legitimately change target identity after a search.
            db.connect()
                .await
                .unwrap()
                .execute("UPDATE movie_metadata SET year=2021 WHERE id=1", ())
                .await
                .unwrap();
        }
        let (code, reason) = request(
            &base,
            "POST",
            &format!(
                "/api/v1/search/results/{}/grab",
                results[0]["id"].as_str().unwrap()
            ),
            json!({}),
        )
        .await;
        assert_eq!(
            code, 409,
            "stale retained result must not authorize a download: {reason}"
        );
        assert!(remote_state.adds.lock().unwrap().is_empty());
        runtime.shutdown().await;
        server.stop().await;
        remote_server.stop().await;
    }
}

#[tokio::test]
async fn wrong_category_and_movie_remake_never_reach_download_client() {
    for (tv, mode) in [(true, 1), (false, 1), (false, 2)] {
        let scratch = Scratch(
            std::env::temp_dir().join(format!("hrrdarr-search-reject-{}", uuid::Uuid::new_v4())),
        );
        std::fs::create_dir(&scratch.0).unwrap();
        let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
        seed(&db).await;
        let remote_state = Arc::new(Remote::default());
        remote_state.mode.store(mode, Ordering::SeqCst);
        let (remote_base, remote_server) = serve(
            axum::Router::new()
                .fallback(remote)
                .with_state(remote_state.clone()),
        )
        .await;
        let (base, server, client) = app(db.clone()).await;
        let (indexer, download) = providers(&base, &remote_base).await;
        let runtime = commands::start(db, client).await.unwrap();
        let (code, command) = request(
            &base,
            "POST",
            "/api/v1/search/commands",
            input(&indexer, &download, tv, "automatic"),
        )
        .await;
        assert_eq!(code, 202, "{command}");
        let done = settled(&base, &command["id"]).await;
        assert!(
            done["selected_candidate_id"].is_null(),
            "wrong media/year cannot be selected: {done}"
        );
        // Only the intended domain/matching failure can satisfy this regression;
        // a storage or generic transport failure must fail the test.
        if done["error_code"] == "invalid_release" {
            assert_eq!(mode, 1, "remake must reach the matcher");
            assert_eq!(done["status"], "failed");
        } else {
            assert!(
                done["status"] == "succeeded"
                    || (done["status"] == "failed" && done["error_code"] == "no_eligible_release"),
                "{done}"
            );
            let results = offers(&base, &command["id"]).await;
            assert!(!results.is_empty(), "nonvacuous rejection fixture");
            let expected = if mode == 1 {
                "wrong_media_category"
            } else {
                "no_library_match"
            };
            assert!(
                results
                    .iter()
                    .all(|r| r["decision"]["disposition"] == "reject"
                        && r["decision"]["reasons"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .any(|v| v == expected)),
                "expected {expected}: {results:?}"
            );
        }
        assert!(remote_state.adds.lock().unwrap().is_empty());
        runtime.shutdown().await;
        server.stop().await;
        remote_server.stop().await;
    }
}

async fn age_offer(db: &Database, id: &str) {
    let connection = db.connect().await.unwrap();
    let tx = connection
        .transaction_with_behavior(libsql::TransactionBehavior::Immediate)
        .await
        .unwrap();
    let trigger=tx.query("SELECT sql FROM sqlite_master WHERE type='trigger' AND name='search_results_immutable'",()).await.unwrap().next().await.unwrap().unwrap().get::<String>(0).unwrap();
    // Isolated elapsed-time fault injection: this ages an API-produced offer, with
    // no locator/target/payload changes. It proves expiry handling, not wall-clock
    // integration. Restore the exact original trigger in this same transaction.
    tx.execute_batch("DROP TRIGGER search_results_immutable")
        .await
        .unwrap();
    tx.execute("UPDATE search_results SET created_at=created_at-3600,expires_at=expires_at-3600 WHERE id=?",[id]).await.unwrap();
    tx.execute_batch(&trigger).await.unwrap();
    tx.commit().await.unwrap();
}
#[tokio::test]
async fn expired_unselected_offer_rejects_but_selected_receipt_remains_replayable() {
    let scratch = Scratch(
        std::env::temp_dir().join(format!("hrrdarr-search-expiry-{}", uuid::Uuid::new_v4())),
    );
    std::fs::create_dir(&scratch.0).unwrap();
    let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
    seed(&db).await;
    let remote_state = Arc::new(Remote::default());
    let (remote_base, remote_server) = serve(
        axum::Router::new()
            .fallback(remote)
            .with_state(remote_state.clone()),
    )
    .await;
    let (base, server, client) = app(db.clone()).await;
    let (indexer, download) = providers(&base, &remote_base).await;
    let runtime = commands::start(db.clone(), client).await.unwrap();
    let (code, command) = request(
        &base,
        "POST",
        "/api/v1/search/commands",
        input(&indexer, &download, true, "interactive"),
    )
    .await;
    assert_eq!(code, 202, "{command}");
    assert_eq!(settled(&base, &command["id"]).await["status"], "succeeded");
    let rows = offers(&base, &command["id"]).await;
    assert_eq!(rows.len(), 2);
    let expired = rows[0]["id"].as_str().unwrap();
    age_offer(&db, expired).await;
    let (code, error) = request(
        &base,
        "POST",
        &format!("/api/v1/search/results/{expired}/grab"),
        json!({}),
    )
    .await;
    // The periodic expiry sweep may remove this aged unselected offer first.
    assert!(
        (code == 409 && error["error"]["code"] == "result_expired")
            || (code == 404 && error["error"]["code"] == "search_result_not_found"),
        "{code}: {error}"
    );
    assert!(remote_state.adds.lock().unwrap().is_empty());
    let selected = rows[1]["id"].as_str().unwrap();
    let path = format!("/api/v1/search/results/{selected}/grab");
    let (code, receipt) = request(&base, "POST", &path, json!({})).await;
    assert!((200..300).contains(&code), "{receipt}");
    observed(&base, receipt["id"].as_str().unwrap()).await;
    age_offer(&db, selected).await;
    let (code, replay) = request(&base, "POST", &path, json!({})).await;
    assert!((200..300).contains(&code), "{replay}");
    assert_eq!(replay["id"], receipt["id"]);
    assert_eq!(remote_state.adds.lock().unwrap().len(), 1);
    runtime.shutdown().await;
    server.stop().await;
    remote_server.stop().await;
}

#[tokio::test]
async fn target_identity_is_checked_again_after_remote_preparation() {
    let scratch = Scratch(
        std::env::temp_dir().join(format!("hrrdarr-search-barrier-{}", uuid::Uuid::new_v4())),
    );
    std::fs::create_dir(&scratch.0).unwrap();
    let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
    seed(&db).await;
    let remote_state = Arc::new(Remote::default());
    let (remote_base, remote_server) = serve(
        axum::Router::new()
            .fallback(remote)
            .with_state(remote_state.clone()),
    )
    .await;
    *remote_state.endpoint.lock().unwrap() = remote_base.clone();
    remote_state.mode.store(3, Ordering::SeqCst);
    let (base, server, client) = app(db.clone()).await;
    let (indexer, download) = providers(&base, &remote_base).await;
    let runtime = commands::start(db.clone(), client).await.unwrap();
    let (code, command) = request(
        &base,
        "POST",
        "/api/v1/search/commands",
        input(&indexer, &download, false, "interactive"),
    )
    .await;
    assert_eq!(code, 202, "{command}");
    assert_eq!(settled(&base, &command["id"]).await["status"], "succeeded");
    let rows = offers(&base, &command["id"]).await;
    remote_state.mode.store(3, Ordering::SeqCst);
    let (code, receipt) = request(
        &base,
        "POST",
        &format!(
            "/api/v1/search/results/{}/grab",
            rows[0]["id"].as_str().unwrap()
        ),
        json!({}),
    )
    .await;
    assert!((200..300).contains(&code), "{receipt}");
    tokio::time::timeout(Duration::from_secs(10), remote_state.started.notified())
        .await
        .expect("owned prepare boundary reached");
    db.connect()
        .await
        .unwrap()
        .execute("UPDATE movie_metadata SET year=2021 WHERE id=1", ())
        .await
        .unwrap();
    remote_state.mode.store(0, Ordering::SeqCst);
    remote_state.release.notify_one();
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let (_, page) = request(&base, "GET", "/api/v1/rss/candidates", Value::Null).await;
            let row = page["items"]
                .as_array()
                .unwrap()
                .iter()
                .find(|v| v["id"] == receipt["id"])
                .unwrap();
            if matches!(row["status"].as_str(), Some("rejected" | "failed")) {
                assert!(
                    !row["reasons"].as_array().unwrap().is_empty() || row["error_code"].is_string(),
                    "{row}"
                );
                break;
            }
            assert_ne!(
                row["status"], "observed",
                "identity drift must be caught before external submission"
            );
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    })
    .await
    .expect("post-prepare identity rejection");
    assert!(remote_state.adds.lock().unwrap().is_empty());
    runtime.shutdown().await;
    server.stop().await;
    remote_server.stop().await;
}

#[tokio::test]
async fn late_observation_is_tracked_after_a_bulk_tag_edit() {
    for tv in [true, false] {
        let scratch = Scratch(
            std::env::temp_dir().join(format!("hrrdarr-late-observation-{}", uuid::Uuid::new_v4())),
        );
        std::fs::create_dir(&scratch.0).unwrap();
        let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
        seed(&db).await;
        let remote_state = Arc::new(Remote::default());
        remote_state.mode.store(4, Ordering::SeqCst);
        let (remote_base, remote_server) = serve(
            axum::Router::new()
                .fallback(remote)
                .with_state(remote_state.clone()),
        )
        .await;
        let (base, server, client) = app(db.clone()).await;
        let (indexer, download) = providers(&base, &remote_base).await;
        let runtime = commands::start(db.clone(), client).await.unwrap();
        let intent = input(&indexer, &download, tv, "automatic");
        let (code, command) = request(&base, "POST", "/api/v1/search/commands", intent).await;
        assert_eq!(code, 202, "{command}");
        tokio::time::timeout(Duration::from_secs(15), remote_state.started.notified())
            .await
            .expect("client accepted selected submission before losing reply");
        let (_, page) = request(&base, "GET", "/api/v1/rss/candidates", Value::Null).await;
        let receipt = page["items"][0].clone();
        assert_eq!(receipt["status"], "submitting");
        // The peer has accepted the transfer, but no observation exists at edit time.
        let c = db.connect().await.unwrap();
        let media = if tv { "tv" } else { "movies" };
        c.execute(
            "INSERT INTO tags(id,media_type,label) VALUES(91,?,'late')",
            [media],
        )
        .await
        .unwrap();
        let patch = json!({"media_type":media,"kind":"download_client","items":[{"id":download["id"],"revision":1}],"changes":{"tags":{"mode":"add","ids":[91]}}});
        let (code, body) = request(&base, "PUT", "/api/v1/providers/bulk", patch).await;
        assert_eq!(code, 200, "{body}");
        let id = receipt["id"].as_str().unwrap();
        // Force the late observation at the DB boundary while the reply is held.
        // Releasing HTTP first can instead stop reconciliation on provider_changed.
        let hash = remote_state.adds.lock().unwrap()[0].clone();
        assert_eq!(c.execute("UPDATE rss_candidates SET status='observed',observed_hash=?,error_code=NULL,not_before=NULL WHERE id=? AND status='submitting'", [hash.as_str(),id]).await.unwrap(),1);
        remote_state.release.notify_one();
        let row = c
            .query(
                "SELECT tracking_revision FROM tracked_downloads WHERE id=?",
                [id],
            )
            .await
            .unwrap()
            .next()
            .await
            .unwrap()
            .unwrap();
        // Reasoning: was 1. An edit of the client no longer ends the tracking of its downloads (#384).
        assert_eq!(row.get::<i64>(0).unwrap(), 2);
        runtime.shutdown().await;
        server.stop().await;
        remote_server.stop().await;
    }
}

#[tokio::test]
async fn interrupted_selected_submission_reopens_and_only_reconciles() {
    for tv in [true, false] {
        let scratch = Scratch(std::env::temp_dir().join(format!(
            "hrrdarr-search-submit-reopen-{}",
            uuid::Uuid::new_v4()
        )));
        std::fs::create_dir(&scratch.0).unwrap();
        let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
        seed(&db).await;
        let remote_state = Arc::new(Remote::default());
        remote_state.mode.store(4, Ordering::SeqCst);
        let (remote_base, remote_server) = serve(
            axum::Router::new()
                .fallback(remote)
                .with_state(remote_state.clone()),
        )
        .await;
        let (base, server, client) = app(db.clone()).await;
        let (indexer, download) = providers(&base, &remote_base).await;
        let runtime = commands::start(db.clone(), client).await.unwrap();
        let intent = input(&indexer, &download, tv, "automatic");
        let (code, command) =
            request(&base, "POST", "/api/v1/search/commands", intent.clone()).await;
        assert_eq!(code, 202, "{command}");
        tokio::time::timeout(Duration::from_secs(15), remote_state.started.notified())
            .await
            .expect("client accepted selected submission before losing reply");
        let (_, page) = request(&base, "GET", "/api/v1/rss/candidates", Value::Null).await;
        let receipt = page["items"][0].clone();
        assert_eq!(receipt["status"], "submitting");
        // A policy change cannot erase an already uncertain send or authorize a resend.
        let (_, other) = providers(&base, &remote_base).await;
        let indexer = bind_client(&base, &indexer, if tv { "tv" } else { "movies" }, &other).await;
        policy_flags(
            &base,
            &indexer,
            if tv { "tv" } else { "movies" },
            false,
            false,
            false,
        )
        .await;
        runtime.shutdown().await;
        server.stop().await;
        drop(db);
        remote_state.mode.store(0, Ordering::SeqCst);
        remote_state.release.notify_one();
        let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
        let (base, server, client) = app(db.clone()).await;
        let runtime = commands::start(db, client).await.unwrap();
        // Reasoning: was needs_attention/presence_unconfirmed. The journal shows that this
        // add was sent after the hash was found absent, so its presence is ours.
        let recovered = candidate_status(&base, receipt["id"].as_str().unwrap(), "observed").await;
        assert!(recovered["error_code"].is_null(), "{recovered}");
        assert_eq!(
            recovered["target"]["media_type"],
            if tv { "tv" } else { "movies" }
        );
        let (code, replay) = request(&base, "POST", "/api/v1/search/commands", intent).await;
        assert!((200..300).contains(&code), "{replay}");
        assert_eq!(replay["id"], command["id"]);
        assert_eq!(
            remote_state.adds.lock().unwrap().as_slice(),
            [hash(tv, true)],
            "lost response/restart must reconcile rather than resubmit"
        );
        runtime.shutdown().await;
        server.stop().await;
        remote_server.stop().await;
    }
}

#[tokio::test]
async fn failed_continuation_never_exposes_or_selects_partial_results() {
    let scratch = Scratch(
        std::env::temp_dir().join(format!("hrrdarr-search-partial-{}", uuid::Uuid::new_v4())),
    );
    std::fs::create_dir(&scratch.0).unwrap();
    let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
    seed(&db).await;
    let remote_state = Arc::new(Remote::default());
    remote_state.mode.store(5, Ordering::SeqCst);
    let (remote_base, remote_server) = serve(
        axum::Router::new()
            .fallback(remote)
            .with_state(remote_state.clone()),
    )
    .await;
    let (base, server, client) = app(db.clone()).await;
    let (indexer, download) = providers(&base, &remote_base).await;
    let runtime = commands::start(db, client).await.unwrap();
    let test_route = format!("/api/v1/providers/{}/test", indexer["id"].as_str().unwrap());
    for mode in ["automatic", "interactive"] {
        // Durable backoff now gates retries; a successful real Test on page zero recovers
        // the provider while continuation requests still fail, preserving this test's intent.
        let (status, tested) = request(&base, "POST", &test_route, Value::Null).await;
        assert_eq!(status, 200, "{tested}");
        let (code, command) = request(
            &base,
            "POST",
            "/api/v1/search/commands",
            input(&indexer, &download, true, mode),
        )
        .await;
        assert_eq!(code, 202, "{command}");
        let mut recovered_attempt = 0;
        let done = tokio::time::timeout(Duration::from_secs(20), async {
            loop {
                let (status, row) = request(
                    &base,
                    "GET",
                    &format!(
                        "/api/v1/search/commands/{}",
                        command["id"].as_str().unwrap()
                    ),
                    Value::Null,
                )
                .await;
                assert_eq!(status, 200, "{row}");
                if matches!(
                    row["status"].as_str(),
                    Some("succeeded" | "failed" | "cancelled")
                ) {
                    break row;
                }
                let attempt = row["attempts"].as_u64().unwrap();
                if row["status"] == "retry_wait" && attempt > recovered_attempt {
                    assert_eq!(
                        attempt,
                        recovered_attempt + 1,
                        "every failed attempt is observed"
                    );
                    assert_eq!(row["error_code"], "provider_unavailable", "{row}");
                    assert_eq!(row["fetch_complete"], false);
                    assert!(row["selected_candidate_id"].is_null());
                    assert!(
                        offers(&base, &command["id"]).await.is_empty(),
                        "partial results stay private during retries"
                    );
                    let (status, tested) = request(&base, "POST", &test_route, Value::Null).await;
                    assert_eq!(status, 200, "{tested}");
                    recovered_attempt = attempt;
                }
                tokio::time::sleep(Duration::from_millis(30)).await;
            }
        })
        .await
        .expect("continuation failures settle after bounded Test recovery");
        assert_eq!(
            recovered_attempt, 2,
            "both retries recovered through saved Test"
        );
        assert_eq!(
            done["attempts"], 3,
            "original bounded search retry policy is unchanged"
        );
        assert_eq!(done["status"], "failed", "{done}");
        assert_eq!(
            done["error_code"], "provider_unavailable",
            "second-page HTTP401 must surface specifically"
        );
        assert_eq!(done["fetch_complete"], false);
        assert!(done["selected_candidate_id"].is_null());
        assert!(
            offers(&base, &command["id"]).await.is_empty(),
            "partial capture cannot authorize manual grab either"
        );
    }
    assert!(remote_state.offsets.lock().unwrap().contains(&1));
    assert!(remote_state.adds.lock().unwrap().is_empty());
    runtime.shutdown().await;
    server.stop().await;
    remote_server.stop().await;
}

// Accepted offers must be re-evaluated at grab time after a policy edit.
#[tokio::test]
async fn movie_language_policy_is_enforced_at_search_and_grab() {
    let scratch =
        Scratch(std::env::temp_dir().join(format!("hrrdarr-language-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir(&scratch.0).unwrap();
    let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
    seed(&db).await;
    let c = db.connect().await.unwrap();
    let state = Arc::new(Remote::default());
    let (remote_base, remote_server) = serve(
        axum::Router::new()
            .fallback(remote)
            .with_state(state.clone()),
    )
    .await;
    let (base, server, client) = app(db.clone()).await;
    let (indexer, download) = providers(&base, &remote_base).await;
    let runtime = commands::start(db.clone(), client).await.unwrap();
    c.execute("UPDATE movie_metadata SET original_language=1", ())
        .await
        .unwrap();
    for language in [57, 2, -1] {
        c.execute(
            "UPDATE quality_profile_policies SET language_id=? WHERE media_type='movies'",
            [language],
        )
        .await
        .unwrap();
        let (status, command) = request(
            &base,
            "POST",
            "/api/v1/search/commands",
            input(&indexer, &download, false, "interactive"),
        )
        .await;
        assert_eq!(status, 202);
        assert_eq!(settled(&base, &command["id"]).await["status"], "succeeded");
        let results = offers(&base, &command["id"]).await;
        assert_eq!(results.len(), 2);
        for offer in &results {
            assert_eq!(
                offer["decision"]["disposition"],
                if language == -1 { "accept" } else { "reject" }
            );
            // These filenames name no language, so they count as the movie's own, English.
            assert_eq!(
                offer["decision"]["reasons"]
                    .as_array()
                    .unwrap()
                    .contains(&json!("language_not_wanted")),
                language != -1
            );
        }
        let path = format!(
            "/api/v1/search/results/{}/grab",
            results[0]["id"].as_str().unwrap()
        );
        if language != -1 {
            assert_eq!(request(&base, "POST", &path, json!({})).await.0, 409);
            continue;
        }
        // A previously accepted Any offer cannot bypass a newly restrictive policy.
        for restrictive in [57, 2] {
            c.execute(
                "UPDATE quality_profile_policies SET language_id=? WHERE media_type='movies'",
                [restrictive],
            )
            .await
            .unwrap();
            let (status, error) = request(&base, "POST", &path, json!({})).await;
            assert_eq!(status, 409, "{error}");
            assert_eq!(error["error"]["code"], "release_rejected");
            assert!(state.adds.lock().unwrap().is_empty());
        }
        c.execute(
            "UPDATE quality_profile_policies SET language_id=-1 WHERE media_type='movies'",
            (),
        )
        .await
        .unwrap();
        let (status, selected) = request(&base, "POST", &path, json!({})).await;
        assert!((200..300).contains(&status), "{selected}");
        observed(&base, selected["id"].as_str().unwrap()).await;
        assert_eq!(state.adds.lock().unwrap().as_slice(), &[hash(false, false)]);
    }
    runtime.shutdown().await;
    server.stop().await;
    remote_server.stop().await;
}

#[tokio::test]
async fn custom_format_ranking_and_changed_offer_policy_reach_real_client_boundary() {
    for tv in [true, false] {
        for (automatic, revision_case) in [
            (true, None),
            (false, None),
            (true, Some((7, "prefer_and_upgrade"))),
            (true, Some((7, "do_not_upgrade"))),
            (true, Some((7, "do_not_prefer"))),
            (true, Some((8, "prefer_and_upgrade"))),
        ] {
            let scratch = Scratch(
                std::env::temp_dir().join(format!("hrrdarr-cf-grab-{}", uuid::Uuid::new_v4())),
            );
            std::fs::create_dir(&scratch.0).unwrap();
            let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
            seed(&db).await;
            let c = db.connect().await.unwrap();
            let domain = if tv { "tv" } else { "movies" };
            let profile = if tv { 1 } else { 2 };
            c.execute_batch("UPDATE episodes SET air_date_utc='2020-01-01 00:00:00';UPDATE movie_metadata SET digital_release='2020-01-01 00:00:00';").await.unwrap();
            let specs = json!([{"name":"Preferred","required":false,"negate":false,"condition":{"kind":"release_title","pattern":"Preferred"}}]);
            c.execute("INSERT INTO custom_formats(id,media_type,name,include_when_renaming,specification_version,specifications_json)VALUES(1,?,'Preferred',0,1,?)",libsql::params![domain,specs.to_string()]).await.unwrap();
            c.execute(
                "INSERT INTO quality_profile_format_scores VALUES(?,1,?,10)",
                libsql::params![profile, domain],
            )
            .await
            .unwrap();
            let state = Arc::new(Remote::default());
            state.mode.store(
                revision_case.map_or(6, |(offer_mode, _)| offer_mode),
                Ordering::SeqCst,
            );
            if let Some((_, mode)) = revision_case {
                c.execute(
                    "UPDATE revision_policies SET mode=?,revision=revision+1 WHERE media_type=?",
                    libsql::params![mode, domain],
                )
                .await
                .unwrap();
            }
            let (remote_base, remote_server) = serve(
                axum::Router::new()
                    .fallback(remote)
                    .with_state(state.clone()),
            )
            .await;
            let (base, server, client) = app(db.clone()).await;
            let (indexer, download) = providers(&base, &remote_base).await;
            let runtime = commands::start(db.clone(), client).await.unwrap();
            let (code, command) = request(
                &base,
                "POST",
                "/api/v1/search/commands",
                input(
                    &indexer,
                    &download,
                    tv,
                    if automatic {
                        "automatic"
                    } else {
                        "interactive"
                    },
                ),
            )
            .await;
            assert_eq!(code, 202);
            assert_eq!(settled(&base, &command["id"]).await["status"], "succeeded");
            let results = offers(&base, &command["id"]).await;
            let preferred = results
                .iter()
                .find(|v| {
                    v["metadata"]["title"]
                        .as_str()
                        .unwrap()
                        .contains("Preferred")
                })
                .unwrap();
            assert_eq!(preferred["decision"]["custom_formats"]["score"], 10);
            if !automatic {
                let path = format!(
                    "/api/v1/search/results/{}/grab",
                    preferred["id"].as_str().unwrap()
                );
                // A retained accepted offer cannot use its old score after the profile changes.
                c.execute(
                    "UPDATE quality_profile_policies SET min_format_score=11 WHERE profile_id=?",
                    [profile],
                )
                .await
                .unwrap();
                let (code, error) = request(&base, "POST", &path, json!({})).await;
                assert_eq!(code, 409, "{error}");
                assert!(state.adds.lock().unwrap().is_empty());
                c.execute(
                    "UPDATE quality_profile_policies SET min_format_score=10 WHERE profile_id=?",
                    [profile],
                )
                .await
                .unwrap();
                let (code, receipt) = request(&base, "POST", &path, json!({})).await;
                assert!((200..300).contains(&code), "{receipt}");
                observed(&base, receipt["id"].as_str().unwrap()).await;
            } else {
                let selected = results
                    .iter()
                    .find(|offer| offer["selected_candidate_id"].is_string())
                    .unwrap();
                let receipt = selected["selected_candidate_id"].as_str().unwrap();
                observed(&base, receipt).await;
            }
            // Revision preference must beat the higher CF score through the real
            // automatic caller, including REAL before version. DoNotPrefer omits it;
            // DoNotUpgrade still ranks newer revisions for explicit user search.
            let revision_wins = revision_case.is_some_and(|(_, mode)| mode != "do_not_prefer");
            assert_eq!(
                state.adds.lock().unwrap().as_slice(),
                &[hash(tv, revision_wins)],
                "tv={tv} case={revision_case:?}"
            );
            runtime.shutdown().await;
            server.stop().await;
            remote_server.stop().await;
        }
    }
}

#[tokio::test]
async fn release_profiles_revalidate_search_offers_and_automatic_admission() {
    for tv in [true, false] {
        let scratch = Scratch(std::env::temp_dir().join(format!(
            "hrrdarr-search-restrictions-{}",
            uuid::Uuid::new_v4()
        )));
        std::fs::create_dir_all(&scratch.0).unwrap();
        let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
        seed(&db).await;
        let state = Arc::new(Remote::default());
        let (remote_base, _remote) = serve(
            axum::Router::new()
                .fallback(remote)
                .with_state(state.clone()),
        )
        .await;
        let (base, _server, client) = app(db.clone()).await;
        let (indexer, download) = providers(&base, &remote_base).await;
        let runtime = commands::start(db.clone(), client).await.unwrap();
        let (code, command) = request(
            &base,
            "POST",
            "/api/v1/search/commands",
            input(&indexer, &download, tv, "interactive"),
        )
        .await;
        assert_eq!(code, 202);
        assert_eq!(settled(&base, &command["id"]).await["status"], "succeeded");
        let rows = offers(&base, &command["id"]).await;
        assert_eq!(rows.len(), 2);
        let d = if tv { "tv" } else { "movies" };
        let mut p = json!({"name":"Admission","enabled":true,"required":["NEVER_MATCH_THIS_TITLE"],"ignored":[],"tag_ids":[],"indexers":[{"kind":"provider","id":indexer["id"]}]});
        if tv {
            p["excluded_tag_ids"] = json!([]);
            p["air_date_restriction"] = json!(false);
            p["air_date_grace_period_days"] = json!(0);
            p["allow_season_pack_without_all_episodes_aired"] = json!(false);
        }
        let (code, value) = request(
            &base,
            "POST",
            &format!("/api/v1/{d}/release-profiles"),
            json!({"revision":1,"profile":p}),
        )
        .await;
        assert_eq!(code, 201, "{value}");
        let (code, error) = request(
            &base,
            "POST",
            &format!(
                "/api/v1/search/results/{}/grab",
                rows[0]["id"].as_str().unwrap()
            ),
            json!({}),
        )
        .await;
        assert_eq!(code, 409, "{error}");
        let (code, automatic) = request(
            &base,
            "POST",
            "/api/v1/search/commands",
            input(&indexer, &download, tv, "automatic"),
        )
        .await;
        assert_eq!(code, 202);
        let done = settled(&base, &automatic["id"]).await;
        assert_eq!(done["status"], "failed");
        assert_eq!(done["error_code"], "no_eligible_release");
        // Nothing failed, so the event is no error, and it names what was searched (#352).
        let c = db.connect().await.unwrap();
        let event = c
            .query(
                "SELECT level,subject,library_id,error_code FROM system_events WHERE command_id=? AND state='failed'",
                [automatic["id"].as_str().unwrap()],
            )
            .await
            .unwrap()
            .next()
            .await
            .unwrap()
            .expect("the search has an event");
        assert_eq!(event.get::<String>(0).unwrap(), "info");
        let subject = event.get::<String>(1).unwrap();
        assert!(
            if tv {
                subject == "Harbor S01E01"
            } else {
                subject.starts_with("Harbor") && subject.ends_with(')')
            },
            "{subject}"
        );
        assert_eq!(event.get::<i64>(2).unwrap(), 1);
        assert_eq!(event.get::<String>(3).unwrap(), "no_eligible_release");
        drop(event);
        let rejected = offers(&base, &automatic["id"]).await;
        assert_eq!(rejected.len(), 2);
        for offer in rejected {
            assert_eq!(
                offer["decision"]["reasons"],
                json!(["release_required_term_missing"])
            );
        }
        assert!(state.adds.lock().unwrap().is_empty());
        let c = db.connect().await.unwrap();
        assert_eq!(
            c.query("SELECT count(*) FROM rss_candidates", ())
                .await
                .unwrap()
                .next()
                .await
                .unwrap()
                .unwrap()
                .get::<i64>(0)
                .unwrap(),
            0
        );
        runtime.shutdown().await;
    }
}

async fn policy_flags(
    base: &str,
    indexer: &Value,
    media: &str,
    rss: bool,
    automatic: bool,
    interactive: bool,
) -> Value {
    let mut settings = indexer["settings"].clone();
    settings[media]["enable_rss"] = json!(rss);
    settings[media]["enable_automatic_search"] = json!(automatic);
    settings[media]["enable_interactive_search"] = json!(interactive);
    let (code, updated) = request(base, "PUT", &format!("/api/v1/providers/{}", indexer["id"].as_str().unwrap()), json!({"revision":indexer["revision"],"name":"policy fixture","enabled":true,"priority":1,"settings":settings})).await;
    assert_eq!(code, 200, "{updated}");
    updated
}

async fn policy_fixture() -> (
    Scratch,
    Arc<Database>,
    Arc<Remote>,
    String,
    Server,
    Server,
    providers::RefreshClient,
    Value,
    Value,
) {
    let scratch = Scratch(
        std::env::temp_dir().join(format!("hrrdarr-indexer-policy-{}", uuid::Uuid::new_v4())),
    );
    std::fs::create_dir(&scratch.0).unwrap();
    let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
    seed(&db).await;
    let remote_state = Arc::new(Remote::default());
    let (remote_base, remote_server) = serve(
        axum::Router::new()
            .fallback(remote)
            .with_state(remote_state.clone()),
    )
    .await;
    *remote_state.endpoint.lock().unwrap() = remote_base.clone();
    let (base, server, client) = app(db.clone()).await;
    let (indexer, download) = providers(&base, &remote_base).await;
    (
        scratch,
        db,
        remote_state,
        base,
        server,
        remote_server,
        client,
        indexer,
        download,
    )
}

#[tokio::test]
async fn indexer_policy_admission_blocks_only_requested_operation_without_http() {
    let (_scratch, _db, peer, base, server, remote_server, _client, mut indexer, download) =
        policy_fixture().await;
    for tv in [true, false] {
        let media = if tv { "tv" } else { "movies" };
        for blocked in ["rss", "automatic", "interactive"] {
            indexer = policy_flags(
                &base,
                &indexer,
                media,
                blocked != "rss",
                blocked != "automatic",
                blocked != "interactive",
            )
            .await;
            let before = peer.indexer_requests.lock().unwrap().len();
            for mode in ["automatic", "interactive"] {
                let (code, command) = request(
                    &base,
                    "POST",
                    "/api/v1/search/commands",
                    input(&indexer, &download, tv, mode),
                )
                .await;
                assert_eq!(code, if blocked == mode { 409 } else { 202 }, "{command}");
                if code == 202 {
                    assert_eq!(
                        request(
                            &base,
                            "POST",
                            &format!(
                                "/api/v1/search/commands/{}/cancel",
                                command["id"].as_str().unwrap()
                            ),
                            json!({})
                        )
                        .await
                        .0,
                        200
                    );
                }
            }
            let target = json!({"media_type":media,"indexer_id":indexer["id"],"indexer_revision":indexer["revision"],"client_id":download["id"],"client_revision":download["revision"]});
            let (code, command) = request(
                &base,
                "POST",
                "/api/v1/rss/commands",
                json!({"target":target,"priority":"normal"}),
            )
            .await;
            assert_eq!(code, if blocked == "rss" { 409 } else { 202 }, "{command}");
            if code == 202 {
                assert_eq!(
                    request(
                        &base,
                        "POST",
                        &format!(
                            "/api/v1/rss/commands/{}/cancel",
                            command["id"].as_str().unwrap()
                        ),
                        json!({})
                    )
                    .await
                    .0,
                    200
                );
            }
            assert_eq!(
                peer.indexer_requests.lock().unwrap().len(),
                before,
                "admission must never make CAPS or query HTTP"
            );
            let body = json!({"provider_id":indexer["id"],"provider_revision":indexer["revision"],"target":{"media_type":if tv {"episode"}else{"movie"},"id":1},"offset":0,"query_index":0,"limit":100});
            let (code, page) = request(&base, "POST", "/api/v1/release-search", body).await;
            if blocked == "interactive" {
                assert!(code >= 400, "{page}");
                assert_eq!(
                    peer.indexer_requests.lock().unwrap().len(),
                    before,
                    "disabled interactive sends neither CAPS nor query"
                );
            } else {
                assert_eq!(code, 200, "{page}");
                assert!(
                    peer.indexer_requests.lock().unwrap().len() > before,
                    "RSS/automatic false cannot block immediate interactive search"
                );
            }
        }
        indexer = policy_flags(&base, &indexer, media, true, true, true).await;
    }
    server.stop().await;
    remote_server.stop().await;
}

#[tokio::test]
async fn indexer_policy_search_candidates_ignore_disabled_rss_and_replay_after_policy_change() {
    for tv in [true, false] {
        for mode in ["automatic", "interactive"] {
            let (_scratch, db, peer, base, server, remote_server, client, indexer, download) =
                policy_fixture().await;
            let media = if tv { "tv" } else { "movies" };
            let indexer = policy_flags(&base, &indexer, media, false, true, true).await;
            let indexer = bind_client(&base, &indexer, media, &download).await;
            let runtime = commands::start(db, client).await.unwrap();
            let (code, command) = request(
                &base,
                "POST",
                "/api/v1/search/commands",
                input(&indexer, &download, tv, mode),
            )
            .await;
            assert_eq!(code, 202, "{command}");
            let done = settled(&base, &command["id"]).await;
            assert_eq!(done["status"], "succeeded", "{done}");
            let rows = offers(&base, &command["id"]).await;
            let (candidate, selected) = if mode == "interactive" {
                let selected = rows.last().unwrap();
                let (code, receipt) = request(
                    &base,
                    "POST",
                    &format!(
                        "/api/v1/search/results/{}/grab",
                        selected["id"].as_str().unwrap()
                    ),
                    json!({}),
                )
                .await;
                assert_eq!(code, 202, "{receipt}");
                (
                    receipt["id"].as_str().unwrap().to_owned(),
                    Some(selected["id"].as_str().unwrap().to_owned()),
                )
            } else {
                (
                    done["selected_candidate_id"].as_str().unwrap().to_owned(),
                    None,
                )
            };
            observed(&base, &candidate).await;
            assert_eq!(
                peer.adds.lock().unwrap().len(),
                1,
                "RSS false must not suppress search-origin candidates"
            );
            policy_flags(&base, &indexer, media, false, false, false).await;
            if let Some(selected) = selected {
                let (code, receipt) = request(
                    &base,
                    "POST",
                    &format!("/api/v1/search/results/{selected}/grab"),
                    json!({}),
                )
                .await;
                assert_eq!(code, 202, "{receipt}");
                assert_eq!(
                    receipt["id"], candidate,
                    "immutable receipt survives mutable policy"
                );
            }
            assert_eq!(peer.adds.lock().unwrap().len(), 1);
            runtime.shutdown().await;
            server.stop().await;
            remote_server.stop().await;
        }
    }
}

#[tokio::test]
async fn indexer_policy_queued_and_inflight_searches_fence_revision_before_results_or_post() {
    for tv in [true, false] {
        for mode in ["automatic", "interactive"] {
            for inflight in [false, true] {
                let (_scratch, db, peer, base, server, remote_server, client, indexer, download) =
                    policy_fixture().await;
                if inflight {
                    peer.mode.store(9, Ordering::SeqCst);
                }
                let (code, command) = request(
                    &base,
                    "POST",
                    "/api/v1/search/commands",
                    input(&indexer, &download, tv, mode),
                )
                .await;
                assert_eq!(code, 202, "{command}");
                let mut runtime = None;
                if inflight {
                    runtime = Some(commands::start(db.clone(), client.clone()).await.unwrap());
                    tokio::time::timeout(Duration::from_secs(10), peer.started.notified())
                        .await
                        .expect("owned first search page held");
                }
                policy_flags(
                    &base,
                    &indexer,
                    if tv { "tv" } else { "movies" },
                    true,
                    mode != "automatic",
                    mode != "interactive",
                )
                .await;
                if inflight {
                    peer.mode.store(0, Ordering::SeqCst);
                    peer.release.notify_one();
                } else {
                    runtime = Some(commands::start(db, client).await.unwrap());
                }
                let done = settled(&base, &command["id"]).await;
                assert_eq!(done["status"], "failed", "{done}");
                assert!(offers(&base, &command["id"]).await.is_empty());
                assert!(peer.adds.lock().unwrap().is_empty());
                assert_eq!(
                    peer.offsets.lock().unwrap().len(),
                    usize::from(inflight),
                    "old revision cannot fetch a continuation or retry"
                );
                if !inflight {
                    assert!(
                        peer.indexer_requests.lock().unwrap().is_empty(),
                        "queued stale request cannot even fetch CAPS"
                    );
                }
                runtime.unwrap().shutdown().await;
                server.stop().await;
                remote_server.stop().await;
            }
        }
    }
}

#[tokio::test]
async fn indexer_policy_origin_is_rechecked_after_preparation_before_post() {
    for tv in [true, false] {
        for mode in ["automatic", "interactive"] {
            let (_scratch, db, peer, base, server, remote_server, client, indexer, download) =
                policy_fixture().await;
            peer.mode.store(3, Ordering::SeqCst);
            let runtime = commands::start(db, client).await.unwrap();
            let (code, command) = request(
                &base,
                "POST",
                "/api/v1/search/commands",
                input(&indexer, &download, tv, mode),
            )
            .await;
            assert_eq!(code, 202, "{command}");
            let done = settled(&base, &command["id"]).await;
            assert_eq!(done["status"], "succeeded", "{done}");
            let id = if mode == "interactive" {
                let rows = offers(&base, &command["id"]).await;
                let (code, receipt) = request(
                    &base,
                    "POST",
                    &format!(
                        "/api/v1/search/results/{}/grab",
                        rows[0]["id"].as_str().unwrap()
                    ),
                    json!({}),
                )
                .await;
                assert_eq!(code, 202, "{receipt}");
                receipt["id"].as_str().unwrap().to_owned()
            } else {
                done["selected_candidate_id"].as_str().unwrap().to_owned()
            };
            tokio::time::timeout(Duration::from_secs(10), peer.started.notified())
                .await
                .expect("owned torrent preparation held");
            policy_flags(
                &base,
                &indexer,
                if tv { "tv" } else { "movies" },
                true,
                mode != "automatic",
                mode != "interactive",
            )
            .await;
            peer.mode.store(0, Ordering::SeqCst);
            peer.release.notify_one();
            candidate_status(&base, &id, "rejected").await;
            assert!(
                peer.adds.lock().unwrap().is_empty(),
                "changed origin policy must stop irreversible POST"
            );
            runtime.shutdown().await;
            server.stop().await;
            remote_server.stop().await;
        }
    }
}

#[tokio::test]
async fn client_binding_fences_search_admission_and_retained_offer_selection() {
    for tv in [true, false] {
        let (_scratch, db, peer, base, server, remote_server, client, indexer, download) =
            policy_fixture().await;
        let remote_base = peer.endpoint.lock().unwrap().clone();
        let (_, other) = providers(&base, &remote_base).await;
        let media = if tv { "tv" } else { "movies" };
        let bound = bind_client(&base, &indexer, media, &download).await;
        for mode in ["automatic", "interactive"] {
            for invalid in [
                input(&bound, &other, tv, mode),
                input(&indexer, &download, tv, mode),
            ] {
                let (code, error) =
                    request(&base, "POST", "/api/v1/search/commands", invalid).await;
                assert_eq!(code, 409, "{error}");
                assert_eq!(error["error"]["code"], "provider_changed");
            }
            // Binding one domain must leave the other domain's explicit choice intact.
            let (code, unbound) = request(
                &base,
                "POST",
                "/api/v1/search/commands",
                input(&bound, &other, !tv, mode),
            )
            .await;
            assert_eq!(code, 202, "{unbound}");
            assert_eq!(
                request(
                    &base,
                    "POST",
                    &format!(
                        "/api/v1/search/commands/{}/cancel",
                        unbound["id"].as_str().unwrap()
                    ),
                    json!({})
                )
                .await
                .0,
                200
            );
        }
        assert!(peer.indexer_requests.lock().unwrap().is_empty());
        let runtime = commands::start(db, client).await.unwrap();
        let (code, command) = request(
            &base,
            "POST",
            "/api/v1/search/commands",
            input(&bound, &download, tv, "interactive"),
        )
        .await;
        assert_eq!(code, 202, "{command}");
        assert_eq!(settled(&base, &command["id"]).await["status"], "succeeded");
        let rows = offers(&base, &command["id"]).await;
        bind_client(&base, &bound, media, &other).await;
        let (code, error) = request(
            &base,
            "POST",
            &format!(
                "/api/v1/search/results/{}/grab",
                rows[0]["id"].as_str().unwrap()
            ),
            json!({}),
        )
        .await;
        assert_eq!(code, 409, "{error}");
        assert_eq!(error["error"]["code"], "provider_changed");
        assert!(peer.adds.lock().unwrap().is_empty());
        runtime.shutdown().await;
        server.stop().await;
        remote_server.stop().await;
    }
}

#[tokio::test]
async fn client_binding_change_during_search_preparation_never_reroutes_or_posts() {
    for tv in [true, false] {
        for mode in ["automatic", "interactive"] {
            let (_scratch, db, peer, base, server, remote_server, client, indexer, download) =
                policy_fixture().await;
            let remote_base = peer.endpoint.lock().unwrap().clone();
            let (_, other) = providers(&base, &remote_base).await;
            peer.mode.store(3, Ordering::SeqCst);
            let runtime = commands::start(db, client).await.unwrap();
            let (code, command) = request(
                &base,
                "POST",
                "/api/v1/search/commands",
                input(&indexer, &download, tv, mode),
            )
            .await;
            assert_eq!(code, 202, "{command}");
            let done = settled(&base, &command["id"]).await;
            assert_eq!(done["status"], "succeeded", "{done}");
            let id = if mode == "interactive" {
                let rows = offers(&base, &command["id"]).await;
                let (code, receipt) = request(
                    &base,
                    "POST",
                    &format!(
                        "/api/v1/search/results/{}/grab",
                        rows[0]["id"].as_str().unwrap()
                    ),
                    json!({}),
                )
                .await;
                assert_eq!(code, 202, "{receipt}");
                receipt["id"].as_str().unwrap().to_owned()
            } else {
                done["selected_candidate_id"].as_str().unwrap().to_owned()
            };
            tokio::time::timeout(Duration::from_secs(12), peer.started.notified())
                .await
                .expect("torrent preparation boundary");
            bind_client(&base, &indexer, if tv { "tv" } else { "movies" }, &other).await;
            peer.mode.store(0, Ordering::SeqCst);
            peer.release.notify_one();
            let rejected = candidate_status(&base, &id, "rejected").await;
            assert_eq!(rejected["error_code"], "provider_changed");
            assert_eq!(rejected["source"]["client_id"], download["id"]);
            assert!(peer.adds.lock().unwrap().is_empty());
            runtime.shutdown().await;
            server.stop().await;
            remote_server.stop().await;
        }
    }
}

#[tokio::test]
async fn client_selection_input_is_closed_and_mixed_or_null_fields_are_rejected() {
    let scratch = Scratch(
        std::env::temp_dir().join(format!("hrrdarr-selection-input-{}", uuid::Uuid::new_v4())),
    );
    std::fs::create_dir(&scratch.0).unwrap();
    let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
    seed(&db).await;
    let state = Arc::new(Remote::default());
    let (remote_base, _remote) = serve(
        axum::Router::new()
            .fallback(remote)
            .with_state(state.clone()),
    )
    .await;
    let (base, _server, _client) = app(db.clone()).await;
    let (indexer, download) = providers(&base, &remote_base).await;
    for selection in [
        json!(null),
        json!({"kind":"default","provider_id":download["id"]}),
        json!({"kind":"default","extra":true}),
        json!({"kind":"other"}),
        json!({"kind":"explicit","provider_id":download["id"]}),
        json!({"kind":"explicit","provider_id":download["id"],"provider_revision":1,"extra":true}),
    ] {
        let mut search = input(&indexer, &download, true, "automatic");
        search.as_object_mut().unwrap().remove("client_id");
        search.as_object_mut().unwrap().remove("client_revision");
        search["client_selection"] = selection.clone();
        assert_eq!(
            request(&base, "POST", "/api/v1/search/commands", search)
                .await
                .0,
            400
        );
        let rss = json!({"target":{"media_type":"tv","indexer_id":indexer["id"],"indexer_revision":1,"client_selection":selection},"priority":"normal"});
        assert_eq!(
            request(&base, "POST", "/api/v1/rss/commands", rss).await.0,
            400
        );
    }
    for mixed in [json!(null), download["id"].clone()] {
        let mut search = input(&indexer, &download, true, "automatic");
        search["client_selection"] = json!({"kind":"default"});
        search["client_id"] = mixed.clone();
        assert_eq!(
            request(&base, "POST", "/api/v1/search/commands", search)
                .await
                .0,
            400
        );
        let rss = json!({"target":{"media_type":"tv","indexer_id":indexer["id"],"indexer_revision":1,"client_selection":{"kind":"default"},"client_id":mixed,"client_revision":1},"priority":"normal"});
        assert_eq!(
            request(&base, "POST", "/api/v1/rss/commands", rss).await.0,
            400
        );
    }
    assert!(state.indexer_requests.lock().unwrap().is_empty());
    assert!(state.adds.lock().unwrap().is_empty());
}

// Native last-search producer: the fact follows a completed indexer dispatch of a targeted
// search (success or caught indexer failure), never admission, RSS, decisions or grab.
async fn native_last_search(db: &Database, tv: bool) -> Option<i64> {
    db.connect()
        .await
        .unwrap()
        .query(
            &format!(
                "SELECT native_last_search_at FROM {} WHERE id=1",
                if tv { "episodes" } else { "movies" }
            ),
            (),
        )
        .await
        .unwrap()
        .next()
        .await
        .unwrap()
        .unwrap()
        .get(0)
        .unwrap()
}
async fn command_row(base: &str, id: &Value) -> Value {
    let (status, row) = request(
        base,
        "GET",
        &format!("/api/v1/search/commands/{}", id.as_str().unwrap()),
        Value::Null,
    )
    .await;
    assert_eq!(status, 200, "{row}");
    row
}
async fn submit(base: &str, indexer: &Value, download: &Value, tv: bool, mode: &str) -> Value {
    let (code, command) = request(
        base,
        "POST",
        "/api/v1/search/commands",
        input(indexer, download, tv, mode),
    )
    .await;
    assert_eq!(code, 202, "{command}");
    command["id"].clone()
}
fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
}

// Capacity fixtures seed only the inert backlog. Searches under test go through the
// public routes, the worker and both HTTP peers, including payload sealing and transfer.
async fn capacity_value(db: &Database, sql: &str) -> i64 {
    db.connect()
        .await
        .unwrap()
        .query(sql, ())
        .await
        .unwrap()
        .next()
        .await
        .unwrap()
        .unwrap()
        .get(0)
        .unwrap()
}

async fn ciphertext_bytes(db: &Database) -> i64 {
    capacity_value(db, "SELECT (SELECT coalesce(sum(length(private_payload)),0) FROM rss_candidates)
                              +(SELECT coalesce(sum(length(private_payload)),0) FROM search_results)").await
}

async fn capacity_driver(db: &Arc<Database>, client: providers::RefreshClient) -> commands::Driver {
    let worker = commands::start_driven(db.clone(), client).await.unwrap();
    // Keep the independent active-command pool and worker turns free of background
    // schedules while seeding 1,024 searches and driving grabs step by step.
    // Suppressing prevents reconciliation from re-enabling schedules after grabs.
    db.connect()
        .await
        .unwrap()
        .execute_batch(
            "UPDATE download_refresh_schedules SET enabled=0,intent='suppressed',requested_enabled=NULL;
         UPDATE backup_settings SET next_backup_at=unixepoch()+86400;
         UPDATE health_lifecycle SET grace_due_at=unixepoch()+86400,next_scheduled_at=unixepoch()+86400;
         UPDATE health_checks SET due_at=unixepoch()+3600 WHERE due_at IS NOT NULL;",
        )
        .await
        .unwrap();
    worker
}

async fn drive_search(
    driver: &commands::Driver,
    base: &str,
    indexer: &Value,
    download: &Value,
    tv: bool,
    mode: &str,
) -> Value {
    // A high-priority search must publish before an already selected normal-priority grab.
    let mut body = input(indexer, download, tv, mode);
    body["priority"] = json!("high");
    let (code, row) = request(base, "POST", "/api/v1/search/commands", body).await;
    assert_eq!(code, 202, "{row}");
    assert!(driver.step().await.unwrap());
    command_row(base, &row["id"]).await
}

async fn drive_grab(db: &Database, driver: &commands::Driver) {
    // Seeding the library re-arms health checks, which can take one of the two grab steps.
    db.connect()
        .await
        .unwrap()
        .execute(
            "UPDATE health_checks SET due_at=unixepoch()+3600 WHERE due_at IS NOT NULL",
            (),
        )
        .await
        .unwrap();
    // Preparation commits ownership before a separate iteration may submit.
    assert!(driver.step().await.unwrap());
    assert!(driver.step().await.unwrap());
}

async fn grab_path(base: &str, command: &Value) -> String {
    assert_eq!(command["status"], "succeeded", "{command}");
    let rows = offers(base, &command["id"]).await;
    assert_eq!(rows.len(), 2, "{rows:?}");
    let chosen = rows
        .iter()
        .find(|r| r["metadata"]["title"].as_str().unwrap().contains("720p"))
        .unwrap();
    format!(
        "/api/v1/search/results/{}/grab",
        chosen["id"].as_str().unwrap()
    )
}

async fn assert_capacity_failure(base: &str, command: &Value) {
    assert_eq!(command["status"], "failed", "{command}");
    assert_eq!(command["error_code"], "candidate_limit", "{command}");
    assert_eq!(command["fetch_complete"], false);
    assert_eq!(command["fetched"], 0);
    assert!(command["selected_candidate_id"].is_null());
    assert!(offers(base, &command["id"]).await.is_empty());
}

// Copy the public shape of a worker-produced movie offer, not its private authority.
// Distinct owners let every retained receipt pass the normal target and hash fences.
async fn seed_search_offers(db: &Database, count: i64, age: i64) {
    let c = db.connect().await.unwrap();
    let tx = c
        .transaction_with_behavior(libsql::TransactionBehavior::Immediate)
        .await
        .unwrap();
    tx.execute_batch(&format!(r#"
        CREATE TEMP TABLE sample AS
          SELECT c.id,c.captured_target_json,c.indexer_id,c.indexer_revision,c.client_id,c.client_revision,
                 o.metadata_json,o.decision_json
          FROM search_commands c JOIN search_results o ON o.command_id=c.id
          WHERE c.requested_movie_id=1 AND c.mode='interactive' AND c.status='succeeded' AND o.ordinal=0;
        DELETE FROM search_results WHERE command_id IN (SELECT id FROM sample);
        DELETE FROM search_commands WHERE id IN (SELECT id FROM sample);
        WITH RECURSIVE ids(n) AS (VALUES(2) UNION ALL SELECT n+1 FROM ids WHERE n<={count})
        INSERT INTO movie_metadata(id,tmdb_id,title,year,runtime)
          SELECT n,10000+n,'Archive '||n,1980,100 FROM ids;
        INSERT INTO movies(id,metadata_id,path)
          SELECT id,id,'/owned-archive-'||id FROM movie_metadata WHERE id>1;
        INSERT INTO search_commands(id,mode,requested_movie_id,captured_target_json,media_type,
                                    indexer_id,indexer_revision,client_id,client_revision,next_attempt_at,created_at)
          SELECT printf('10000000-0000-4000-8000-%012x',d.id),'interactive',d.id,
                 json_set(s.captured_target_json,'$.movie_id',d.id,'$.metadata_id',d.id,
                          '$.title',d.title,'$.year',d.year,'$.tmdb_id',d.tmdb_id),'movies',
                 s.indexer_id,s.indexer_revision,s.client_id,s.client_revision,unixepoch()-{age},unixepoch()-{age}
          FROM movie_metadata d CROSS JOIN sample s WHERE d.id>1;
        UPDATE search_commands SET status='running',attempts=1,started_at=created_at WHERE requested_movie_id>1;
        INSERT INTO search_results(id,command_id,ordinal,fingerprint,title,metadata_json,decision_json,
                                   private_payload,created_at,expires_at)
          SELECT printf('20000000-0000-4000-8000-%012x',d.id),c.id,0,printf('%064x',d.id),d.title,
                 json_set(s.metadata_json,'$.title',d.title),json_set(s.decision_json,'$.target.movie_id',d.id),
                 zeroblob(29),c.created_at,c.created_at+1800
          FROM search_commands c JOIN movie_metadata d ON d.id=c.requested_movie_id CROSS JOIN sample s
          WHERE c.requested_movie_id>1;
        UPDATE search_commands SET fetched=1,fetch_complete=1,dispatch_completed_at=created_at WHERE requested_movie_id>1;
        UPDATE search_commands SET status='succeeded',completed_at=created_at WHERE requested_movie_id>1;
        -- Inserting synthetic movies fires movies_health_added (due_at = unixepoch() + 5).
        -- Defer those checks before subsequent high-priority drive_search steps run health::sweep,
        -- otherwise sweep enqueues a normal-priority health_commands row that steals one of
        -- drive_grab's two worker steps and leaves the grabbed candidate at 'prepared'.
        UPDATE health_checks SET due_at=unixepoch()+3600 WHERE due_at IS NOT NULL;
    "#)).await.unwrap();
    tx.commit().await.unwrap();
    assert_eq!(
        capacity_value(
            db,
            "SELECT count(*) FROM search_results WHERE private_payload IS NOT NULL"
        )
        .await,
        count
    );
}

async fn observe_seeded_selections(db: &Database) {
    let c = db.connect().await.unwrap();
    let tx = c
        .transaction_with_behavior(libsql::TransactionBehavior::Immediate)
        .await
        .unwrap();
    tx.execute_batch(r#"
        INSERT INTO rss_candidates(id,search_result_id,media_type,indexer_id,indexer_revision,client_id,
                                   client_revision,fingerprint,title,private_payload,movie_id,status,
                                   decision_reasons_json,created_at,updated_at)
          SELECT printf('30000000-0000-4000-8000-%012x',c.requested_movie_id),o.id,'movies',
                 c.indexer_id,c.indexer_revision,c.client_id,c.client_revision,o.fingerprint,o.title,
                 o.private_payload,c.requested_movie_id,'pending','[]',c.created_at,c.created_at
          FROM search_results o JOIN search_commands c ON c.id=o.command_id WHERE c.requested_movie_id>1;
        UPDATE rss_candidates SET status='prepared',submission_identity_json=json_object(
          'version',1,'target',json_object('media_type','movie','id',movie_id),
          'hashes',json_array(printf('%040x',movie_id)),'settings_fingerprint',printf('%064x',1),
          'payload_sha256',fingerprint);
        INSERT INTO rss_hash_claims(client_id,hash,candidate_id)
          SELECT client_id,printf('%040x',movie_id),id FROM rss_candidates;
        UPDATE rss_candidates SET status='submitting',private_payload=NULL;
        UPDATE rss_candidates SET status='observed',observed_hash=printf('%040x',movie_id);
    "#).await.unwrap();
    tx.commit().await.unwrap();
}

use super::receipt_retention;

#[tokio::test]
async fn searches_and_receipts_name_their_targets_and_providers() {
    let (_scratch, db, _peer, base, _api, _remote, client, indexer, download) =
        policy_fixture().await;
    let driver = capacity_driver(&db, client).await;
    let c = db.connect().await.unwrap();
    let pilot = json!({"title":"Harbor","year":null,
        "episodes":[{"season":1,"number":1,"title":"Pilot"}]});
    let film = json!({"title":"Harbor","year":2020,"episodes":[]});
    // The episode and the movie share the numeric ID 1.
    let tv = drive_search(&driver, &base, &indexer, &download, true, "interactive").await;
    let movie = drive_search(&driver, &base, &indexer, &download, false, "interactive").await;
    assert_eq!(tv["target_name"], pilot, "{tv}");
    assert_eq!(movie["target_name"], film, "{movie}");
    assert_eq!(movie["indexer_name"], indexer["name"]);
    assert!(movie["selected_client_name"].is_null());

    let path = grab_path(&base, &tv).await;
    let (code, grabbed) = request(&base, "POST", &path, json!({})).await;
    assert_eq!(code, 202, "{grabbed}");
    drive_grab(&db, &driver).await;
    let receipt = format!("/api/v1/rss/candidates/{}", grabbed["id"].as_str().unwrap());
    let (_, receipt) = request(&base, "GET", &receipt, Value::Null).await;
    assert_eq!(receipt["target_name"], pilot, "{receipt}");
    assert_eq!(receipt["indexer_name"], indexer["name"]);
    assert_eq!(receipt["client_name"], download["name"]);
    // Legacy fixed selections expose the chosen client without an attempt history.
    assert_eq!(receipt["client_attempts"], json!([]));
    let done = command_row(&base, &tv["id"]).await;
    assert_eq!(done["selected_client_name"], download["name"], "{done}");
    // Legacy fixed selections expose the chosen client without an attempt history.
    assert_eq!(done["selected_client_attempts"], json!([]));

    // Names follow a rename, and a finished search keeps one after its movie leaves the library.
    c.execute("UPDATE movie_metadata SET title='Harbour' WHERE id=1", ())
        .await
        .unwrap();
    let renamed = command_row(&base, &movie["id"]).await;
    assert_eq!(renamed["target_name"]["title"], "Harbour");
    c.execute_batch(
        "DELETE FROM library_settings WHERE movie_id=1; DELETE FROM movies WHERE id=1;",
    )
    .await
    .unwrap();
    let removed = command_row(&base, &movie["id"]).await;
    assert_eq!(removed["target"], json!({"media_type":"movie","id":1}));
    assert_eq!(removed["target_name"], film, "{removed}");
}

#[tokio::test]
async fn retained_selections_and_observed_hashes_leave_search_and_grab_capacity() {
    for count in [1023, 1024] {
        let (_scratch, db, peer, base, _api, _remote, client, indexer, download) =
            policy_fixture().await;
        let driver = capacity_driver(&db, client).await;
        let sample = drive_search(&driver, &base, &indexer, &download, false, "interactive").await;
        assert_eq!(sample["status"], "succeeded", "{sample}");
        seed_search_offers(&db, count, 300).await;
        observe_seeded_selections(&db).await;
        let retained = "SELECT count(DISTINCT r.movie_id) FROM rss_candidates r
                        JOIN rss_hash_claims h ON h.candidate_id=r.id AND h.client_id=r.client_id AND h.hash=r.observed_hash
                        JOIN search_results o ON o.id=r.search_result_id AND o.selected_candidate_id=r.id
                        JOIN search_commands c ON c.id=o.command_id AND c.requested_movie_id=r.movie_id
                        WHERE r.movie_id>1 AND r.status='observed' AND c.status='succeeded'";
        assert_eq!(capacity_value(&db, retained).await, count);
        assert_eq!(ciphertext_bytes(&db).await, 0);

        // A real unselected command is the deletion control. Selected offers
        // must retain their command and replay identity past the same horizon.
        let unused = drive_search(&driver, &base, &indexer, &download, false, "interactive").await;
        assert_eq!(unused["status"], "succeeded", "{unused}");
        assert!(!offers(&base, &unused["id"]).await.is_empty());
        let direct = drive_search(&driver, &base, &indexer, &download, true, "interactive").await;
        let path = grab_path(&base, &direct).await;
        let (code, selected) = request(&base, "POST", &path, json!({})).await;
        assert_eq!(code, 202, "{selected}");
        drive_grab(&db, &driver).await;
        let (code, replay) = request(&base, "POST", &path, json!({})).await;
        assert_eq!(code, 202, "{replay}");
        assert_eq!(replay["id"], selected["id"]);
        assert_eq!(replay["status"], "observed");
        let detail_path = format!(
            "/api/v1/rss/candidates/{}",
            selected["id"].as_str().unwrap()
        );
        let (code, detail) = request(&base, "GET", &detail_path, Value::Null).await;
        assert_eq!(code, 200, "{detail}");
        assert_eq!(detail, replay);
        assert_eq!(detail["target"]["media_type"], "tv");
        assert_eq!(detail["origin"]["command_id"], direct["id"]);
        assert_eq!(*peer.adds.lock().unwrap(), [hash(true, false)]);

        let auto = drive_search(&driver, &base, &indexer, &download, false, "automatic").await;
        assert_eq!(auto["status"], "succeeded", "{auto}");
        assert!(auto["selected_candidate_id"].is_string());
        drive_grab(&db, &driver).await;
        let done = command_row(&base, &auto["id"]).await;
        assert_eq!(done["selected_candidate_id"], auto["selected_candidate_id"]);
        assert_eq!(done["selected_candidate_status"], "observed", "{done}");
        let pruned = receipt_retention::prune(&db).await;
        assert_eq!(pruned.deleted_from("search_commands", "movies"), 1);
        assert_eq!(pruned.deleted_from("search_commands", "tv"), 0);
        let (code, replay) = request(&base, "POST", &path, json!({})).await;
        assert_eq!(code, 202, "{replay}");
        assert_eq!(replay["id"], selected["id"]);
        assert_eq!(replay["status"], "observed");
        let retained_auto = command_row(&base, &auto["id"]).await;
        assert_eq!(
            retained_auto["selected_candidate_id"],
            auto["selected_candidate_id"]
        );
        assert_eq!(capacity_value(&db, retained).await, count);
        let (code, old) = request(
            &base,
            "POST",
            "/api/v1/search/results/20000000-0000-4000-8000-000000000002/grab",
            json!({}),
        )
        .await;
        assert_eq!(code, 202, "{old}");
        assert_eq!(old["status"], "observed");
        assert_eq!(old["id"], "30000000-0000-4000-8000-000000000002");
        // A bookmarked receipt must resolve outside the newest page, without dispatch facts.
        let path = "/api/v1/rss/candidates/30000000-0000-4000-8000-000000000002";
        let (code, detail) = request(&base, "GET", path, Value::Null).await;
        assert_eq!(code, 200, "{detail}");
        assert_eq!(detail["id"], old["id"]);
        assert_eq!(detail["status"], "observed");
        assert_eq!(
            detail["target"],
            json!({"media_type":"movies","movie_id":2})
        );
        for private in [
            "private_payload",
            "submission_identity_json",
            "observed_hash",
        ] {
            assert!(detail.get(private).is_none(), "{private} leaked");
        }
        let (code, missing) = request(
            &base,
            "GET",
            "/api/v1/rss/candidates/00000000-0000-0000-0000-000000000000",
            Value::Null,
        )
        .await;
        assert_eq!(code, 404);
        assert_eq!(missing["error"]["code"], "rss_candidate_not_found");
        assert_eq!(
            request(&base, "GET", &format!("{path}?extra=1"), Value::Null)
                .await
                .0,
            400
        );
        assert_eq!(
            request(
                &base,
                "DELETE",
                "/api/v1/search/commands/10000000-0000-4000-8000-000000000002",
                Value::Null
            )
            .await
            .0,
            409
        );
        assert_eq!(
            *peer.adds.lock().unwrap(),
            [hash(true, false), hash(false, true)]
        );
    }
}

#[tokio::test]
async fn publication_reclaims_expired_payloads_but_rolls_back_on_live_offer_saturation() {
    for expired in [false, true] {
        let (_scratch, db, peer, base, _api, _remote, client, indexer, download) =
            policy_fixture().await;
        let driver = capacity_driver(&db, client).await;
        let sample = drive_search(&driver, &base, &indexer, &download, false, "interactive").await;
        assert_eq!(sample["status"], "succeeded", "{sample}");
        // Hold the actual indexer response until *after* the worker's recovery sweep.
        // One free slot cannot fit the two offers unless the stale payloads are retired.
        peer.mode.store(9, Ordering::SeqCst);
        let (command, ()) = tokio::join!(
            drive_search(&driver, &base, &indexer, &download, true, "automatic"),
            async {
                tokio::time::timeout(Duration::from_secs(10), peer.started.notified())
                    .await
                    .unwrap();
                seed_search_offers(&db, 1023, if expired { 3600 } else { 300 }).await;
                peer.mode.store(0, Ordering::SeqCst);
                peer.release.notify_one();
            }
        );
        if expired {
            assert_eq!(command["status"], "succeeded", "{command}");
            assert_eq!(offers(&base, &command["id"]).await.len(), 2);
            assert_eq!(capacity_value(&db, "SELECT count(*) FROM search_results WHERE expires_at<=unixepoch() AND private_payload IS NOT NULL").await, 0);
            drive_grab(&db, &driver).await;
            assert_eq!(
                command_row(&base, &command["id"]).await["selected_candidate_status"],
                "observed"
            );
            assert_eq!(*peer.adds.lock().unwrap(), [hash(true, true)]);
        } else {
            assert_capacity_failure(&base, &command).await;
            assert_eq!(
                capacity_value(
                    &db,
                    "SELECT count(*) FROM search_results WHERE private_payload IS NOT NULL"
                )
                .await,
                1023
            );
            assert_eq!(
                capacity_value(&db, "SELECT count(*) FROM rss_candidates").await,
                0
            );
            assert!(peer.adds.lock().unwrap().is_empty());
        }
    }
}

// Pending RSS rows share both budgets with search. Keep their synthetic opaque
// bytes out of dispatch and spread them over feeds of at most 4 MiB each.
async fn defer_rss_backlog(db: &Database, count: i64, bytes: i64) {
    let c = db.connect().await.unwrap();
    let tx = c
        .transaction_with_behavior(libsql::TransactionBehavior::Immediate)
        .await
        .unwrap();
    for start in (0..count).step_by(64) {
        let size = (count - start).min(64);
        let command = uuid::Uuid::new_v4();
        tx.execute_batch(&format!(r#"
            INSERT INTO rss_commands(id,name,media_type,indexer_id,indexer_revision,client_id,client_revision,
                                     next_attempt_at,created_at)
              SELECT '{command}','rss_sync',media_type,indexer_id,indexer_revision,client_id,client_revision,100,100
              FROM search_commands WHERE requested_movie_id=1 LIMIT 1;
            UPDATE rss_commands SET status='running',attempts=1,started_at=100 WHERE id='{command}';
            WITH RECURSIVE slots(i) AS (VALUES({start}) UNION ALL SELECT i+1 FROM slots WHERE i+1<{start}+{size})
            INSERT INTO rss_candidates(id,command_id,media_type,indexer_id,indexer_revision,client_id,client_revision,
                                       fingerprint,title,private_payload,status,decision_reasons_json,not_before,created_at,updated_at)
              SELECT printf('40000000-0000-4000-8000-%012x',i),c.id,c.media_type,c.indexer_id,c.indexer_revision,
                     c.client_id,c.client_revision,printf('%064x',i),'Deferred '||i,
                     zeroblob({bytes}/{count}+(i<{bytes}%{count})),'pending','[]',unixepoch()+3600,100,100
              FROM rss_commands c CROSS JOIN slots WHERE c.id='{command}';
            UPDATE rss_commands SET fetched={size},evaluated={size},pending={size},fetch_complete=1 WHERE id='{command}';
            UPDATE rss_commands SET status='succeeded',completed_at=100 WHERE id='{command}';
        "#)).await.unwrap();
    }
    tx.commit().await.unwrap();
    assert_eq!(
        capacity_value(
            db,
            "SELECT count(*) FROM rss_candidates WHERE status='pending'"
        )
        .await,
        count
    );
}

#[tokio::test]
async fn concurrent_grabs_share_the_last_dispatch_slot_and_leave_the_loser_selectable() {
    let (_scratch, db, peer, base, _api, _remote, client, indexer, download) =
        policy_fixture().await;
    let driver = capacity_driver(&db, client).await;
    let tv = drive_search(&driver, &base, &indexer, &download, true, "interactive").await;
    let movie = drive_search(&driver, &base, &indexer, &download, false, "interactive").await;
    let tv_path = grab_path(&base, &tv).await;
    let movie_path = grab_path(&base, &movie).await;
    defer_rss_backlog(&db, 1023, 1023 * 29).await;
    let (a, b) = tokio::join!(
        request(&base, "POST", &tv_path, json!({})),
        request(&base, "POST", &movie_path, json!({}))
    );
    let tv_won = a.0 == 202;
    let (winner, loser, retry, unselected) = if tv_won {
        (a, b, movie_path, movie)
    } else {
        (b, a, tv_path, tv)
    };
    assert_eq!(winner.0, 202, "{winner:?}");
    assert_eq!(loser.0, 429, "{loser:?}");
    assert_eq!(loser.1["error"]["code"], "candidate_limit", "{loser:?}");
    assert!(command_row(&base, &unselected["id"]).await["selected_candidate_id"].is_null());
    let automatic = drive_search(&driver, &base, &indexer, &download, true, "automatic").await;
    assert_capacity_failure(&base, &automatic).await;
    assert_eq!(
        capacity_value(
            &db,
            "SELECT count(*) FROM rss_candidates WHERE status='pending'"
        )
        .await,
        1024
    );
    assert!(peer.adds.lock().unwrap().is_empty());

    drive_grab(&db, &driver).await;
    assert_eq!(*peer.adds.lock().unwrap(), [hash(tv_won, false)]);
    let (code, selected) = request(&base, "POST", &retry, json!({})).await;
    assert_eq!(code, 202, "{selected}");
    assert_ne!(selected["id"], winner.1["id"]);
    drive_grab(&db, &driver).await;
    assert_eq!(
        command_row(&base, &unselected["id"]).await["selected_candidate_status"],
        "observed"
    );
    assert_eq!(
        *peer.adds.lock().unwrap(),
        [hash(tv_won, false), hash(!tv_won, false)]
    );
}

#[tokio::test]
async fn full_ciphertext_budget_rejects_new_offers_but_not_an_atomic_transfer() {
    let (_scratch, db, peer, base, _api, _remote, client, indexer, download) =
        policy_fixture().await;
    let driver = capacity_driver(&db, client).await;
    let movie = drive_search(&driver, &base, &indexer, &download, false, "interactive").await;
    let grab = grab_path(&base, &movie).await;
    let limit = 16 * 1024 * 1024;
    defer_rss_backlog(&db, 256, limit - ciphertext_bytes(&db).await).await;
    assert_eq!(ciphertext_bytes(&db).await, limit);
    let automatic = drive_search(&driver, &base, &indexer, &download, true, "automatic").await;
    assert_capacity_failure(&base, &automatic).await;
    assert_eq!(ciphertext_bytes(&db).await, limit);
    assert_eq!(
        capacity_value(&db, "SELECT count(*) FROM rss_candidates").await,
        256
    );
    assert!(peer.adds.lock().unwrap().is_empty());
    let (code, receipt) = request(&base, "POST", &grab, json!({})).await;
    assert_eq!(code, 202, "{receipt}");
    assert_eq!(
        ciphertext_bytes(&db).await,
        limit,
        "transfer is charged exactly once"
    );
    drive_grab(&db, &driver).await;
    assert_eq!(
        command_row(&base, &movie["id"]).await["selected_candidate_status"],
        "observed"
    );
    assert_eq!(*peer.adds.lock().unwrap(), [hash(false, false)]);
}

#[tokio::test]
async fn native_last_search_follows_dispatch_not_admission_rss_decisions_or_grab() {
    for tv in [true, false] {
        let (_scratch, db, peer, base, server, remote_server, client, indexer, download) =
            policy_fixture().await;
        let table = if tv { "episodes" } else { "movies" };
        // Same monitoring exception as the authority test: user TV searches stay acceptable.
        db.connect()
            .await
            .unwrap()
            .execute("UPDATE series SET monitored=0", ())
            .await
            .unwrap();
        let runtime = commands::start(db.clone(), client).await.unwrap();

        // Background RSS sync is not a targeted search and records no per-item fact.
        let (status, rss) = request(&base, "POST", "/api/v1/rss/commands", json!({"target":{"media_type":if tv {"tv"}else{"movies"},"indexer_id":indexer["id"],"indexer_revision":indexer["revision"],"client_id":download["id"],"client_revision":download["revision"]},"priority":"normal"})).await;
        assert_eq!(status, 202, "{rss}");
        tokio::time::timeout(Duration::from_secs(20), async {
            loop {
                let (_, row) = request(
                    &base,
                    "GET",
                    &format!("/api/v1/rss/commands/{}", rss["id"].as_str().unwrap()),
                    Value::Null,
                )
                .await;
                if row["status"] == "succeeded" {
                    break;
                }
                assert_ne!(row["status"], "failed", "{row}");
                tokio::time::sleep(Duration::from_millis(30)).await;
            }
        })
        .await
        .expect("RSS settlement deadline");
        assert!(
            !peer.offsets.lock().unwrap().is_empty(),
            "RSS queried the peer"
        );
        assert_eq!(
            (
                native_last_search(&db, true).await,
                native_last_search(&db, false).await
            ),
            (None, None)
        );

        // Admission and claim never record; the first indexer page is held in flight.
        peer.mode.store(9, Ordering::SeqCst);
        let before = unix_now();
        let id = submit(&base, &indexer, &download, tv, "interactive").await;
        tokio::time::timeout(Duration::from_secs(10), peer.started.notified())
            .await
            .expect("owned first search page held");
        let running = command_row(&base, &id).await;
        assert_eq!(running["status"], "running", "{running}");
        assert!(running["dispatch_completed_at"].is_null());
        assert_eq!(
            native_last_search(&db, tv).await,
            None,
            "claim is not dispatch"
        );
        peer.mode.store(0, Ordering::SeqCst);
        peer.release.notify_one();
        let done = settled(&base, &id).await;
        assert_eq!(done["status"], "succeeded", "{done}");
        let at = native_last_search(&db, tv).await.expect("dispatch fact");
        assert_eq!(
            done["dispatch_completed_at"].as_i64(),
            Some(at),
            "fact and command progress commit together"
        );
        assert!(before <= at && at <= done["completed_at"].as_i64().unwrap());
        assert_eq!(
            native_last_search(&db, !tv).await,
            None,
            "the equal numeric target in the other domain is untouched"
        );

        // A grab of a retained offer never writes the fact.
        db.connect()
            .await
            .unwrap()
            .execute(
                &format!("UPDATE {table} SET native_last_search_at=1000 WHERE id=1"),
                (),
            )
            .await
            .unwrap();
        let results = offers(&base, &id).await;
        let accepted = results
            .iter()
            .find(|r| r["decision"]["disposition"] == "accept")
            .unwrap_or_else(|| panic!("an accepted offer: {results:?}"));
        let (code, candidate) = request(
            &base,
            "POST",
            &format!(
                "/api/v1/search/results/{}/grab",
                accepted["id"].as_str().unwrap()
            ),
            json!({}),
        )
        .await;
        assert!((200..300).contains(&code), "{candidate}");
        observed(&base, candidate["id"].as_str().unwrap()).await;
        assert_eq!(peer.adds.lock().unwrap().len(), 1);
        assert_eq!(
            native_last_search(&db, tv).await,
            Some(1000),
            "grab wrote nothing"
        );
        assert_eq!(
            command_row(&base, &id).await["dispatch_completed_at"],
            done["dispatch_completed_at"]
        );

        // Decisions that reject every release (wrong categories) do not undo a completed
        // dispatch: the fact is written before any decision runs.
        peer.mode.store(1, Ordering::SeqCst);
        let rejected = submit(&base, &indexer, &download, tv, "automatic").await;
        let done = settled(&base, &rejected).await;
        assert_eq!(done["status"], "failed", "{done}");
        assert!(
            matches!(
                done["error_code"].as_str(),
                Some("no_eligible_release" | "invalid_release")
            ),
            "{done}"
        );
        let at = native_last_search(&db, tv).await.unwrap();
        assert!(at > 1000);
        assert_eq!(done["dispatch_completed_at"].as_i64(), Some(at));
        assert_eq!(peer.adds.lock().unwrap().len(), 1, "nothing grabbed");
        runtime.shutdown().await;
        server.stop().await;
        remote_server.stop().await;
    }
}

#[tokio::test]
async fn caught_indexer_failure_records_but_refusal_or_cancel_before_completion_does_not() {
    for tv in [true, false] {
        let (_scratch, db, peer, base, server, remote_server, client, indexer, download) =
            policy_fixture().await;
        let media = if tv { "tv" } else { "movies" };
        let table = if tv { "episodes" } else { "movies" };
        // Cancelled before any claim, and a provider revision change while queued: neither
        // issues an indexer request, so neither records.
        let cancelled = submit(&base, &indexer, &download, tv, "interactive").await;
        let (status, row) = request(
            &base,
            "POST",
            &format!(
                "/api/v1/search/commands/{}/cancel",
                cancelled.as_str().unwrap()
            ),
            Value::Null,
        )
        .await;
        assert_eq!((status, &row["status"]), (200, &json!("cancelled")));
        let stale = submit(&base, &indexer, &download, tv, "interactive").await;
        let indexer = policy_flags(&base, &indexer, media, true, true, true).await;
        let runtime = commands::start(db.clone(), client).await.unwrap();
        let done = settled(&base, &stale).await;
        assert_eq!(
            (done["status"].as_str(), done["error_code"].as_str()),
            (Some("failed"), Some("provider_changed")),
            "{done}"
        );
        assert!(done["dispatch_completed_at"].is_null());
        assert!(peer.indexer_requests.lock().unwrap().is_empty());
        assert_eq!(native_last_search(&db, tv).await, None);

        // A continuation page fails with HTTP 401 after page zero was fetched: the dispatch
        // ended with a caught, classified indexer failure and still records.
        peer.mode.store(5, Ordering::SeqCst);
        let failing = submit(&base, &indexer, &download, tv, "interactive").await;
        let row = tokio::time::timeout(Duration::from_secs(20), async {
            loop {
                let row = command_row(&base, &failing).await;
                if !row["dispatch_completed_at"].is_null()
                    && matches!(row["status"].as_str(), Some("retry_wait" | "failed"))
                {
                    return row;
                }
                tokio::time::sleep(Duration::from_millis(30)).await;
            }
        })
        .await
        .expect("caught failure settles");
        assert_eq!(row["error_code"], "provider_unavailable", "{row}");
        assert_eq!(row["fetch_complete"], false);
        assert!(offers(&base, &failing).await.is_empty());
        assert_eq!(
            native_last_search(&db, tv).await,
            row["dispatch_completed_at"].as_i64()
        );
        request(
            &base,
            "POST",
            &format!(
                "/api/v1/search/commands/{}/cancel",
                failing.as_str().unwrap()
            ),
            Value::Null,
        )
        .await;
        peer.mode.store(0, Ordering::SeqCst);
        // Clear the failure backoff through the real provider Test, as the retry test does.
        let (status, tested) = request(
            &base,
            "POST",
            &format!("/api/v1/providers/{}/test", indexer["id"].as_str().unwrap()),
            Value::Null,
        )
        .await;
        assert_eq!(status, 200, "{tested}");

        // Cancelled while the first page is in flight: the completion is not recorded.
        db.connect()
            .await
            .unwrap()
            .execute(
                &format!("UPDATE {table} SET native_last_search_at=NULL WHERE id=1"),
                (),
            )
            .await
            .unwrap();
        peer.mode.store(9, Ordering::SeqCst);
        let inflight = submit(&base, &indexer, &download, tv, "interactive").await;
        tokio::time::timeout(Duration::from_secs(10), peer.started.notified())
            .await
            .expect("owned first search page held");
        let (status, row) = request(
            &base,
            "POST",
            &format!(
                "/api/v1/search/commands/{}/cancel",
                inflight.as_str().unwrap()
            ),
            Value::Null,
        )
        .await;
        assert_eq!(
            (status, &row["status"]),
            (200, &json!("cancelled")),
            "{row}"
        );
        peer.mode.store(0, Ordering::SeqCst);
        peer.release.notify_one();
        // The single worker runs commands one at a time: once the follow-up search for the
        // equal-numbered target in the other domain settles, the cancelled run has finished.
        let other = submit(&base, &indexer, &download, !tv, "interactive").await;
        let done = settled(&base, &other).await;
        assert_eq!(done["status"], "succeeded", "{done}");
        assert_eq!(
            native_last_search(&db, !tv).await,
            done["dispatch_completed_at"].as_i64()
        );
        assert_eq!(native_last_search(&db, tv).await, None);
        let row = command_row(&base, &inflight).await;
        assert_eq!(row["status"], "cancelled");
        assert!(row["dispatch_completed_at"].is_null(), "{row}");
        let row = command_row(&base, &cancelled).await;
        assert!(row["started_at"].is_null() && row["dispatch_completed_at"].is_null());
        // Storage refuses a dispatch record outside a running command or moving backwards.
        let c = db.connect().await.unwrap();
        for (id, value) in [(&inflight, unix_now()), (&other, 1)] {
            assert!(
                c.execute(
                    "UPDATE search_commands SET dispatch_completed_at=? WHERE id=?",
                    libsql::params![value, id.as_str().unwrap()],
                )
                .await
                .is_err(),
                "terminal command accepted a dispatch record"
            );
        }
        runtime.shutdown().await;
        server.stop().await;
        remote_server.stop().await;
    }
}

// Share the owned HTTP peers with the mounted client contract.
#[path = "../v3_contract/releases.rs"]
mod v3_releases;

#[path = "search_commands_multi.rs"]
mod multi_tests;

#[tokio::test]
async fn rejected_interactive_offers_yield_capacity_to_later_accepted_offers() {
    let (_scratch, db, peer, base, _api, _remote, client, indexer, download) =
        policy_fixture().await;
    // Disallow 720p so feed offset 0 (720p) is rejected and precedes accepted offset 1 (1080p).
    db.connect()
        .await
        .unwrap()
        .execute(
            "UPDATE quality_profile_items SET allowed=0 WHERE quality_id=5",
            (),
        )
        .await
        .unwrap();
    let driver = capacity_driver(&db, client).await;
    let sample = drive_search(&driver, &base, &indexer, &download, false, "interactive").await;
    assert_eq!(sample["status"], "succeeded", "{sample}");
    // Leave exactly one free search_offer_slot (1023 of 1024).
    seed_search_offers(&db, 1023, 300).await;
    let cmd = drive_search(&driver, &base, &indexer, &download, true, "interactive").await;
    assert_eq!(cmd["status"], "succeeded", "{cmd}");
    let results = offers(&base, &cmd["id"]).await;
    assert_eq!(results.len(), 2, "{results:?}");
    assert_eq!(results[0]["decision"]["disposition"], "reject");
    assert_eq!(results[1]["decision"]["disposition"], "accept");
    let rejected_id = results[0]["id"].as_str().unwrap();
    let accepted_id = results[1]["id"].as_str().unwrap();
    assert_eq!(
        capacity_value(
            &db,
            &format!("SELECT private_payload IS NULL FROM search_results WHERE id='{rejected_id}'")
        )
        .await,
        1,
        "optional rejected payload yields the last slot"
    );
    assert_eq!(
        capacity_value(
            &db,
            &format!(
                "SELECT private_payload IS NOT NULL FROM search_results WHERE id='{accepted_id}'"
            )
        )
        .await,
        1,
        "mandatory accepted offer retains its payload"
    );
    let (code, candidate) = request(
        &base,
        "POST",
        &format!("/api/v1/search/results/{accepted_id}/grab"),
        json!({}),
    )
    .await;
    assert_eq!(code, 202, "{candidate}");
    drive_grab(&db, &driver).await;
    assert_eq!(
        command_row(&base, &cmd["id"]).await["selected_candidate_status"],
        "observed"
    );
    assert_eq!(*peer.adds.lock().unwrap(), [hash(true, true)]);
}

#[tokio::test]
async fn overridden_grab_revalidates_tags_and_target_identity_before_dispatch() {
    let (_scratch, db, peer, base, _api, _remote, client, indexer, download) =
        policy_fixture().await;
    db.connect()
        .await
        .unwrap()
        .execute_batch(
            "UPDATE quality_profile_items SET allowed=0 WHERE quality_id=5;
             INSERT INTO series(id,tvdb_id,title,path) VALUES(2,102,'Beacon','/owned-fictional-beacon');
             INSERT INTO seasons(series_id,number) VALUES(2,1);
             INSERT INTO episodes(id,series_id,season,number,title,runtime,air_date_utc)
               VALUES(2,2,1,1,'Beacon Pilot',45,'2020-01-01 00:00:00');
             INSERT INTO library_settings(media_type,series_id,quality_profile_id,series_type,use_scene_numbering)
               VALUES('tv',2,1,'standard',0);
             INSERT INTO tags(id,media_type,label) VALUES(1,'tv','restricted');",
        )
        .await
        .unwrap();
    let driver = capacity_driver(&db, client).await;

    // Case A: target override grabbed while untagged, then indexer gains a tag Series 2 lacks.
    let cmd_a = drive_search(&driver, &base, &indexer, &download, true, "interactive").await;
    let res_a = offers(&base, &cmd_a["id"]).await;
    assert_eq!(res_a[0]["decision"]["disposition"], "reject");
    let (code, cand_a) = request(
        &base,
        "POST",
        &format!(
            "/api/v1/search/results/{}/grab",
            res_a[0]["id"].as_str().unwrap()
        ),
        json!({"target":{"media_type":"tv","series_id":2,"episode_ids":[2]},"quality_id":3}),
    )
    .await;
    assert_eq!(code, 202, "{cand_a}");
    db.connect()
        .await
        .unwrap()
        .execute_batch(&format!(
            "INSERT INTO provider_scope_tags(provider_id,media_type,tag_id) VALUES('{}','tv',1);
             UPDATE health_checks SET due_at=unixepoch()+3600 WHERE due_at IS NOT NULL;",
            indexer["id"].as_str().unwrap()
        ))
        .await
        .unwrap();
    assert!(driver.step().await.unwrap());
    let (_, after_a) = request(
        &base,
        "GET",
        &format!("/api/v1/rss/candidates/{}", cand_a["id"].as_str().unwrap()),
        Value::Null,
    )
    .await;
    assert_eq!(after_a["status"], "rejected", "{after_a}");
    assert_eq!(after_a["error_code"], "target_changed", "{after_a}");

    // Case B: quality-only override (`target` omitted), then captured series title mutates before dispatch.
    db.connect()
        .await
        .unwrap()
        .execute("DELETE FROM provider_scope_tags", ())
        .await
        .unwrap();
    let cmd_b = drive_search(&driver, &base, &indexer, &download, true, "interactive").await;
    let res_b = offers(&base, &cmd_b["id"]).await;
    assert_eq!(res_b[0]["decision"]["disposition"], "reject");
    let (code, cand_b) = request(
        &base,
        "POST",
        &format!(
            "/api/v1/search/results/{}/grab",
            res_b[0]["id"].as_str().unwrap()
        ),
        json!({"quality_id":3}),
    )
    .await;
    assert_eq!(code, 202, "{cand_b}");
    db.connect()
        .await
        .unwrap()
        .execute_batch(
            "UPDATE series SET title='Renamed Before Dispatch' WHERE id=1;
             UPDATE health_checks SET due_at=unixepoch()+3600 WHERE due_at IS NOT NULL;",
        )
        .await
        .unwrap();
    assert!(driver.step().await.unwrap());
    let (_, after_b) = request(
        &base,
        "GET",
        &format!("/api/v1/rss/candidates/{}", cand_b["id"].as_str().unwrap()),
        Value::Null,
    )
    .await;
    assert_eq!(after_b["status"], "rejected", "{after_b}");
    assert_eq!(after_b["error_code"], "target_changed", "{after_b}");
    assert!(
        peer.adds.lock().unwrap().is_empty(),
        "neither invalidated override may submit"
    );
}

/// 4.3: Persisted resumable `(cursor_query_index, cursor_offset)` search fan-out cursor:
/// - Part A (single-indexer multi-page retry): transient 503 on page 2 retries from offset=1
///   without re-requesting page 1 (offset=0), and publishes releases from both pages.
/// - Part B (multi-indexer multi-page crash & DB reopen restart): IdxA finishes [0, 1] and
///   IdxB finishes [0] before crashing on IdxB's [1]. After DB reopen + new worker startup,
///   IdxA receives ZERO requests, IdxB requests ONLY [1] (never re-requesting [0]), all 4
///   offers are published, `search_command_indexers.cursor_done=1`, and staging rows clear.
#[tokio::test]
async fn interrupted_multi_page_and_multi_indexer_search_resumes_from_persisted_cursor() {
    #[derive(Default)]
    struct CursorPeer {
        a_offsets: Mutex<Vec<u32>>,
        b_offsets: Mutex<Vec<u32>>,
        b_fail_page2_once: AtomicU8,
        b_pause_page2: AtomicU8,
        b_page2_hit: tokio::sync::Notify,
        b_page2_release: tokio::sync::Notify,
    }

    async fn cursor_peer(
        State(s): State<Arc<CursorPeer>>,
        OriginalUri(uri): OriginalUri,
    ) -> Response {
        let q: std::collections::HashMap<_, _> =
            url::form_urlencoded::parse(uri.query().unwrap_or("").as_bytes())
                .into_owned()
                .collect();
        let path = uri.path();
        if path.ends_with("webapiVersion") {
            return "2.8.4".into_response();
        }
        if path.ends_with("preferences") {
            return axum::Json(json!({"queueing_enabled":true,"dht":true,"save_path":"/remote","max_ratio_enabled":false,"max_ratio":-1,"max_seeding_time_enabled":false,"max_seeding_time":-1,"max_ratio_act":0})).into_response();
        }
        if path.ends_with("categories") {
            return axum::Json(
                json!({"tv":{"savePath":"/remote/tv"},"movies":{"savePath":"/remote/movies"}}),
            )
            .into_response();
        }
        if q.get("t").is_some_and(|v| v == "caps") {
            return r#"<caps><limits max="100" default="100"/><searching><search available="yes" supportedParams="q"/><tv-search available="yes" supportedParams="q,tvdbid,season,ep"/><movie-search available="yes" supportedParams="q,tmdbid"/></searching><categories><category id="5000"><subcat id="5030"/></category><category id="2000"><subcat id="2030"/></category></categories></caps>"#.into_response();
        }
        let is_a = path.starts_with("/idx-a");
        let offset = q
            .get("offset")
            .and_then(|v| v.parse::<u32>().ok())
            .unwrap_or(0);
        if is_a {
            s.a_offsets.lock().unwrap().push(offset);
        } else {
            s.b_offsets.lock().unwrap().push(offset);
            if offset == 1 {
                if s.b_fail_page2_once.swap(0, Ordering::SeqCst) == 1 {
                    return StatusCode::SERVICE_UNAVAILABLE.into_response();
                }
                if s.b_pause_page2.load(Ordering::SeqCst) == 1 {
                    s.b_page2_hit.notify_one();
                    s.b_page2_release.notified().await;
                }
            }
        }
        let (tag, quality) = match (is_a, offset) {
            (true, 0) => ("a", "720p.WEB-DL"),
            (true, 1) => ("b", "1080p.WEB-DL"),
            (false, 0) => ("c", "720p.Bluray"),
            (false, 1) => ("d", "1080p.Bluray"),
            _ => {
                return format!(
                    r#"<rss xmlns:torznab="http://torznab.com/schemas/2015/feed"><channel><torznab:response offset="{offset}" total="2"/></channel></rss>"#
                )
                .into_response();
            }
        };
        let hash = tag.repeat(40);
        let title = format!("Harbor.2020.{quality}-GRP{}", tag.to_uppercase());
        format!(
            r#"<rss xmlns:torznab="http://torznab.com/schemas/2015/feed"><channel>
                <torznab:response offset="{offset}" total="2"/>
                <item>
                    <title>{title}</title>
                    <guid>PRIVATE_RSS_GUID-{hash}</guid>
                    <pubDate>Mon, 01 Jan 2024 12:00:00 +0000</pubDate>
                    <link>magnet:?xt=urn:btih:{hash}</link>
                    <torznab:attr name="category" value="2030"/>
                    <torznab:attr name="size" value="1073741824"/>
                </item>
            </channel></rss>"#
        )
        .into_response()
    }

    let scratch = Scratch(
        std::env::temp_dir().join(format!("hrrdarr-search-cursor-{}", uuid::Uuid::new_v4())),
    );
    std::fs::create_dir(&scratch.0).unwrap();
    let db_path = scratch.0.join("db");
    let peer = Arc::new(CursorPeer::default());
    let (origin, _remote_srv) = serve(
        axum::Router::new()
            .fallback(cursor_peer)
            .with_state(peer.clone()),
    )
    .await;

    // Seed DB and create two Torznab indexers + qBittorrent download client.
    let db = Arc::new(Database::open_local(&db_path).await.unwrap());
    seed(&db).await;
    db.connect()
        .await
        .unwrap()
        .execute(
            "UPDATE movie_metadata SET digital_release='2020-01-01 00:00:00' WHERE id=1",
            (),
        )
        .await
        .unwrap();
    let (base, api_srv, client) = app(db.clone()).await;

    let add_indexer = |name: &str, suffix: &str, priority: i64| {
        let base = base.clone();
        let name = name.to_owned();
        let endpoint = format!("{origin}{suffix}");
        async move {
            let (code, v) = request(
                &base,
                "POST",
                "/api/v1/providers",
                json!({
                    "name": name,
                    "enabled": true,
                    "priority": priority,
                    "settings": {
                        "implementation": "torznab",
                        "endpoint": endpoint,
                        "tv": {"categories": [5030], "anime_categories": []},
                        "movies": {"categories": [2030]}
                    }
                }),
            )
            .await;
            assert_eq!(code, 201, "{v}");
            v
        }
    };
    let idx_a = add_indexer("CursorIdxA", "/idx-a", 1).await;
    let idx_b = add_indexer("CursorIdxB", "/idx-b", 2).await;
    let (code, dl) = request(
        &base,
        "POST",
        "/api/v1/providers",
        json!({
            "name": "CursorQbit",
            "enabled": true,
            "priority": 1,
            "settings": {
                "implementation": "qbittorrent",
                "endpoint": origin,
                "tv": {"category": "tv", "imported_category": null, "recent_priority": 0, "older_priority": 0},
                "movies": {"category": "movies", "imported_category": null, "recent_priority": 0, "older_priority": 0}
            }
        }),
    )
    .await;
    assert_eq!(code, 201, "{dl}");

    // --- Part A: Single-indexer multi-page transient failure retry ---
    peer.b_fail_page2_once.store(1, Ordering::SeqCst);
    let (code, cmd_single) = request(
        &base,
        "POST",
        "/api/v1/search/commands",
        json!({
            "request_id": uuid::Uuid::new_v4(),
            "target": {"media_type": "movie", "id": 1},
            "mode": "interactive",
            "priority": "normal",
            "indexer_id": idx_b["id"],
            "indexer_revision": idx_b["revision"],
            "client_id": dl["id"],
            "client_revision": dl["revision"]
        }),
    )
    .await;
    assert_eq!(code, 202, "{cmd_single}");
    let single_id = cmd_single["id"].as_str().unwrap().to_owned();
    let driver = capacity_driver(&db, client.clone()).await;
    assert!(driver.step().await.unwrap());
    let after_first_try = command_row(&base, &cmd_single["id"]).await;
    assert_eq!(after_first_try["status"], "retry_wait", "{after_first_try}");
    assert_eq!(*peer.b_offsets.lock().unwrap(), vec![0, 1]);
    // Verify cursor persisted at offset=1 with page 0 staged.
    assert_eq!(
        capacity_value(
            &db,
            &format!(
                "SELECT cursor_offset FROM search_fetch_cursors WHERE command_id='{single_id}' AND query_phase=0"
            )
        )
        .await,
        1
    );
    assert_eq!(
        capacity_value(
            &db,
            &format!("SELECT count(*) FROM search_fetch_pages WHERE command_id='{single_id}'")
        )
        .await,
        1
    );
    // Clear any transient indexer backoff and wait for the natural 5s retry_wait window to become due.
    db.connect()
        .await
        .unwrap()
        .execute("DELETE FROM indexer_status", ())
        .await
        .unwrap();
    peer.b_offsets.lock().unwrap().clear();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    let finished_single = loop {
        let _ = driver.step().await.unwrap();
        let row = command_row(&base, &cmd_single["id"]).await;
        if row["status"] == "succeeded" {
            break row;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for single-indexer retry to succeed: {row}"
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    };
    assert_eq!(finished_single["status"], "succeeded", "{finished_single}");
    // Retry MUST NOT re-request offset=0 — only offset=1 is fetched!
    assert_eq!(
        *peer.b_offsets.lock().unwrap(),
        vec![1],
        "single-indexer retry must resume at offset=1 and never re-request offset=0"
    );
    let single_offers = offers(&base, &cmd_single["id"]).await;
    assert_eq!(
        single_offers.len(),
        2,
        "releases from both page 0 (staged) and page 1 (resumed) must be published"
    );
    assert_eq!(
        capacity_value(
            &db,
            &format!("SELECT count(*) FROM search_fetch_pages WHERE command_id='{single_id}'")
        )
        .await,
        0,
        "staging rows must clear after publish"
    );
    drop(driver);

    // --- Part B: Multi-indexer multi-page crash & DB reopen restart ---
    peer.a_offsets.lock().unwrap().clear();
    peer.b_offsets.lock().unwrap().clear();
    peer.b_pause_page2.store(1, Ordering::SeqCst);
    let (code, cmd_multi) = request(
        &base,
        "POST",
        "/api/v1/search/commands",
        json!({
            "request_id": uuid::Uuid::new_v4(),
            "target": {"media_type": "movie", "id": 1},
            "mode": "interactive",
            "priority": "high",
            "indexers": [
                {"indexer_id": idx_a["id"], "indexer_revision": idx_a["revision"]},
                {"indexer_id": idx_b["id"], "indexer_revision": idx_b["revision"]}
            ],
            "client_selection": {"kind": "default"}
        }),
    )
    .await;
    assert_eq!(code, 202, "{cmd_multi}");
    let multi_id = cmd_multi["id"].as_str().unwrap().to_owned();
    let idx_a_id = idx_a["id"].as_str().unwrap().to_owned();
    let idx_b_id = idx_b["id"].as_str().unwrap().to_owned();

    // Start first worker step in background; pause while IdxB is in-flight on offset=1.
    let driver1 = capacity_driver(&db, client.clone()).await;
    let step_task = tokio::spawn(async move {
        let _ = driver1.step().await;
    });
    tokio::time::timeout(Duration::from_secs(10), peer.b_page2_hit.notified())
        .await
        .expect("IdxB must reach offset=1");
    // Wait until IdxA has also persisted cursor_done=1 and IdxB has persisted cursor_offset=1.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let a_done = capacity_value(
            &db,
            &format!(
                "SELECT cursor_done FROM search_command_indexers WHERE command_id='{multi_id}' AND indexer_id='{idx_a_id}'"
            ),
        )
        .await;
        let b_off = capacity_value(
            &db,
            &format!(
                "SELECT cursor_offset FROM search_command_indexers WHERE command_id='{multi_id}' AND indexer_id='{idx_b_id}'"
            ),
        )
        .await;
        if a_done == 1 && b_off == 1 {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for IdxA cursor_done=1 ({a_done}) and IdxB cursor_offset=1 ({b_off})"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert_eq!(
        capacity_value(
            &db,
            &format!("SELECT count(*) FROM search_fetch_pages WHERE command_id='{multi_id}'")
        )
        .await,
        3,
        "2 staged pages from IdxA + 1 staged page from IdxB before crash"
    );

    // Simulate hard process crash mid-fetch: abort worker task, release peer, stop server & drop DB!
    step_task.abort();
    let _ = step_task.await;
    peer.b_pause_page2.store(0, Ordering::SeqCst);
    peer.b_page2_release.notify_waiters();
    api_srv.stop().await;
    drop(client);
    drop(db);

    // Clear recorded offsets before restart to observe STRICTLY post-restart traffic!
    peer.a_offsets.lock().unwrap().clear();
    peer.b_offsets.lock().unwrap().clear();

    // Reopen DB and start a fresh app + worker (simulating full daemon restart!).
    // Worker startup calls `search::recover` which moves `running` -> `retry_wait` due immediately.
    let db2 = Arc::new(Database::open_local(&db_path).await.unwrap());
    let (base2, api_srv2, client2) = app(db2.clone()).await;
    let driver2 = capacity_driver(&db2, client2).await;
    assert!(driver2.step().await.unwrap());

    let finished_multi = command_row(&base2, &cmd_multi["id"]).await;
    assert_eq!(finished_multi["status"], "succeeded", "{finished_multi}");

    // CRITICAL ASSERTIONS:
    // 1. IdxA was already completed (`cursor_done=1`) -> ZERO requests sent to IdxA after restart!
    assert!(
        peer.a_offsets.lock().unwrap().is_empty(),
        "completed indexer IdxA must NOT be re-queried after restart: {:?}",
        *peer.a_offsets.lock().unwrap()
    );
    // 2. IdxB had already fetched offset=0 -> ONLY offset=1 is requested after restart!
    assert_eq!(
        *peer.b_offsets.lock().unwrap(),
        vec![1],
        "partially fetched indexer IdxB must resume at offset=1 and never re-request offset=0"
    );
    // 3. All 4 offers (2 from IdxA + 2 from IdxB) are published!
    let multi_offers = offers(&base2, &cmd_multi["id"]).await;
    assert_eq!(
        multi_offers.len(),
        4,
        "all 4 offers across both indexers and both pages must be published: {multi_offers:?}"
    );
    // 4. Both search_command_indexers rows show cursor_done=1 and staging rows are cleared!
    assert_eq!(
        capacity_value(
            &db2,
            &format!(
                "SELECT count(*) FROM search_command_indexers WHERE command_id='{multi_id}' AND cursor_done=1"
            )
        )
        .await,
        2
    );
    assert_eq!(
        capacity_value(
            &db2,
            &format!("SELECT count(*) FROM search_fetch_pages WHERE command_id='{multi_id}'")
        )
        .await,
        0
    );

    drop(driver2);
    api_srv2.stop().await;
}
