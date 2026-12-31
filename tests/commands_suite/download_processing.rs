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

// Native disk, mapping and root probes share two non-waiting permits (`root_folders::OBSERVERS`).
// Serialize remote-path-mapping fixture creation across parallel tests in this suite.
static MAPPING_FIXTURE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[path = "../download_processing/client_controls.rs"]
mod client_controls;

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
#[derive(Default)]
struct Remote {
    items: Mutex<Vec<Value>>,
    adds: Mutex<Vec<String>>,
    controls: Mutex<Vec<Value>>,
    client_files: Mutex<std::collections::HashMap<String, PathBuf>>,
    control_applied: tokio::sync::Notify,
    release_control: tokio::sync::Notify,
    mode: AtomicU8,
    completed: AtomicU8,
    detail_reads: AtomicU8,
    detail_requested: tokio::sync::Notify,
    release_details: tokio::sync::Notify,
    endpoint: Mutex<String>,
    // scn.002: overrides the tv search-feed title and the completed-download filename below
    // (stem only, no extension) so a daily/anime-shaped release can be exercised end to end
    // without disturbing the fixed "Harbor.S01E01.1080p.WEB-DL" title every other tv scenario
    // in this file relies on. The wire hash stays the plain `TV` constant either way -- only
    // the advertised/observed filename changes.
    release_override: Mutex<Option<String>>,
    // Overrides the save path the client reports for a torrent (default "/remote").
    save_path: Mutex<Option<String>>,
}
const TV: &str = "1111111111111111111111111111111111111111";
const MOVIE: &str = "2222222222222222222222222222222222222222";
impl Remote {
    // qBittorrent reports the same root in both the listing and the properties response.
    fn reported_path(&self) -> String {
        self.save_path
            .lock()
            .unwrap()
            .clone()
            .unwrap_or_else(|| "/remote".into())
    }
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
    if uri.path() == "/shows/en/101" {
        // airDate/absoluteEpisodeNumber are additive: every existing standard-typed scenario
        // ignores both columns, but a daily/anime-typed series (scn.002) needs a real air date
        // and absolute number on this same fixture episode to match end to end.
        return axum::Json(json!({"tvdbId":101,"title":"Harbor","seasons":[{"seasonNumber":1}],"episodes":[{"tvdbId":501,"seasonNumber":1,"episodeNumber":1,"title":"Pilot","runtime":45,"airDate":"2020-01-01","airDateUtc":"2020-01-01T00:00:00Z","absoluteEpisodeNumber":1}]})).into_response();
    }
    if uri.path() == "/movie/201" {
        return axum::Json(json!({"tmdbId":201,"title":"Harbor","year":2020,"runtime":100,"digitalRelease":"2020-01-01T00:00:00Z"})).into_response();
    }
    if uri.path().ends_with("torrents/files") {
        s.detail_reads.fetch_add(1, Ordering::SeqCst);
        match s.mode.load(Ordering::SeqCst) {
            11 => return StatusCode::SERVICE_UNAVAILABLE.into_response(),
            12 => {
                s.detail_requested.notify_one();
                s.release_details.notified().await;
            }
            _ => {}
        }
        let hash = q.get("hash").unwrap();
        let tv = hash == TV || hash.starts_with('3');
        let upgrade = hash.starts_with('3') || hash.starts_with('4');
        let mut name = if let Some(stem) = s.release_override.lock().unwrap().clone() {
            format!("{stem}.mkv")
        } else if upgrade {
            if tv {
                "Harbor.S01E01.1080p.Bluray.mkv"
            } else {
                "Harbor.2020.1080p.Bluray.mkv"
            }
            .to_string()
        } else if tv {
            "Harbor.S01E01.1080p.WEB-DL.mkv".to_string()
        } else {
            "Harbor.2020.1080p.WEB-DL.mkv".to_string()
        };
        if s.mode.load(Ordering::SeqCst) == 9 {
            name = if tv {
                "Harbor.S01E02.1080p.WEB-DL.mkv"
            } else {
                "Harbor.2021.1080p.WEB-DL.mkv"
            }
            .into()
        }
        if tv {
            name = format!("batch/{name}")
        }
        let mut files =
            vec![json!({"index":0,"name":name,"size":1048576,"progress":1.0,"priority":1})];
        if s.mode.load(Ordering::SeqCst) == 10 {
            let mut duplicate = files[0].clone();
            duplicate["index"] = json!(1);
            duplicate["name"] = json!(format!("duplicate/{name}"));
            files.push(duplicate);
        }
        if s.mode.load(Ordering::SeqCst) == 14 {
            for (index, extension, size) in [(3, "mp4", 1048575), (4, "avi", 1024)] {
                let mut container = files[0].clone();
                container["index"] = json!(index);
                container["name"] = json!(name.replace(".mkv", &format!(".{extension}")));
                container["size"] = json!(size);
                files.insert(0, container);
            }
        }
        files.push(json!({"index":2,"name":if tv{"Harbor.S01E01.sample.1080p.WEB-DL.mkv"}else{"Harbor.2020.sample.1080p.WEB-DL.mkv"},"size":1,"progress":1.0,"priority":1}));
        return axum::Json(json!(files)).into_response();
    }
    if uri.path().ends_with("torrents/properties") {
        let save_path = s.reported_path();
        return axum::Json(json!({"save_path":save_path,"total_size":1048576,"addition_date":1,"completion_date":2,"seeding_time":0})).into_response();
    }
    if uri.path() == "/api" || uri.path() == "/" {
        if q.get("t").is_some_and(|v| v == "caps") {
            return r#"<caps><limits max="100" default="100"/><searching><search available="yes" supportedParams="q"/><tv-search available="yes" supportedParams="q,tvdbid,season,ep"/><movie-search available="yes" supportedParams="q,tmdbid"/></searching><categories><category id="5000"><subcat id="5030"/></category><category id="2000"><subcat id="2030"/></category></categories></caps>"#.into_response();
        }
        let tv = q.get("cat").is_some_and(|v| v.contains("5030"));
        let (title, hash, cat) = if tv {
            (
                s.release_override
                    .lock()
                    .unwrap()
                    .clone()
                    .unwrap_or_else(|| "Harbor.S01E01.1080p.WEB-DL".to_string()),
                TV,
                5030,
            )
        } else {
            (
                s.release_override
                    .lock()
                    .unwrap()
                    .clone()
                    .unwrap_or_else(|| "Harbor.2020.1080p.WEB-DL".to_string()),
                MOVIE,
                2030,
            )
        };
        let hash = match s.mode.load(Ordering::SeqCst) {
            6 => {
                if tv {
                    "3333333333333333333333333333333333333333"
                } else {
                    "4444444444444444444444444444444444444444"
                }
            }
            _ => hash,
        };
        let title = if s.mode.load(Ordering::SeqCst) == 6 {
            if tv {
                "Harbor.S01E01.1080p.Bluray".to_string()
            } else {
                "Harbor.2020.1080p.Bluray".to_string()
            }
        } else {
            title
        };
        let date = "Mon, 01 Jan 2024 12:00:00 +0000";
        let link = format!(
            "{}/torrent?passkey=PRIVATE_RSS_LOCATOR",
            s.endpoint.lock().unwrap()
        );
        let magnet =
            format!(r#"<torznab:attr name="magneturl" value="magnet:?xt=urn:btih:{hash}"/>"#);
        // Link-only magnets exercise the shared locator normalizer through a real RSS grab.
        let link = if tv {
            link
        } else {
            format!("magnet:?xt=urn:btih:{hash}")
        };
        let magnet = if tv { magnet } else { String::new() };
        return format!(r#"<rss xmlns:torznab="http://torznab.com/schemas/2015/feed"><channel><item><title>{title}</title><guid>PRIVATE_RSS_GUID-{hash}</guid><pubDate>{date}</pubDate><link>{link}</link>{magnet}<torznab:attr name="language" value="English"/><torznab:attr name="downloadvolumefactor" value="0"/><torznab:attr name="category" value="{cat}"/><torznab:attr name="size" value="1073741824"/></item></channel></rss>"#).into_response();
    }
    if uri.path().ends_with("webapiVersion") {
        return "2.8.4".into_response();
    }
    if uri.path().ends_with("preferences") {
        return axum::Json(json!({"queueing_enabled":true,"dht":true,"save_path":"/remote","max_ratio_enabled":false,"max_ratio":-1,"max_seeding_time_enabled":false,"max_seeding_time":-1,"max_ratio_act":0})).into_response();
    }
    if uri.path().ends_with("categories") {
        return axum::Json(json!({
            "tv":{"savePath":"/remote/tv"}, "movies":{"savePath":"/remote/movies"},
            "tv-done":{"savePath":"/remote/tv"}, "movies-done":{"savePath":"/remote/movies"}
        }))
        .into_response();
    }
    if matches!(
        uri.path(),
        "/api/v2/torrents/setCategory" | "/api/v2/torrents/delete"
    ) {
        assert_eq!(method, Method::POST);
        let status = client_controls::mutate(&s, uri.path(), &body);
        if s.mode.load(Ordering::SeqCst) == 13 && status == StatusCode::OK {
            s.control_applied.notify_one();
            s.release_control.notified().await;
        }
        return status.into_response();
    }
    if uri.path().ends_with("torrents/info") {
        // Leave the owned completion on the fourth page, after unrelated active jobs.
        if s.mode.load(Ordering::SeqCst) == 11 && q.contains_key("offset") {
            let offset = q["offset"].parse::<usize>().unwrap();
            if offset < 1500 {
                let rows: Vec<_> = (offset..offset + 500)
                    .map(|i| item(&format!("{i:040x}"), &q["category"]))
                    .collect();
                return axum::Json(rows).into_response();
            }
        }
        let items = s
            .items
            .lock()
            .unwrap()
            .iter()
            .filter(|v| {
                q.get("category")
                    .is_none_or(|cat| v["category"] == cat.as_str())
                    && q.get("hashes").is_none_or(|hashes| {
                        hashes
                            .split('|')
                            .any(|hash| v["hash"] == hash || v["infohash_v2"] == hash)
                    })
            })
            .cloned()
            .collect::<Vec<_>>();
        let items: Vec<_> = items
            .into_iter()
            .map(|mut item| {
                if s.completed.load(Ordering::SeqCst) == 1 {
                    let tv = item["category"] == "tv" || item["category"] == "tv-done";
                    if item["state"] != "stoppedUP" {
                        item["state"] = json!("uploading");
                    }
                    item["progress"] = json!(1.0);
                    item["amount_left"] = json!(0);
                    item["size"] = json!(1048576);
                    let root = s.reported_path();
                    let file = if tv {
                        "Harbor.S01E01.1080p.WEB-DL.mkv"
                    } else {
                        "Harbor.2020.1080p.WEB-DL.mkv"
                    };
                    item["save_path"] = json!(root);
                    item["content_path"] = json!(format!("{root}/{file}"));
                }
                item
            })
            .collect();
        return axum::Json(items).into_response();
    }
    if uri.path().ends_with("torrents/add") {
        assert_eq!(method, Method::POST);
        let pairs: std::collections::HashMap<_, _> =
            url::form_urlencoded::parse(&body).into_owned().collect();
        let category = pairs.get("category").unwrap();
        let hash = if s.mode.load(Ordering::SeqCst) == 6 {
            if category == "tv" {
                "3333333333333333333333333333333333333333"
            } else {
                "4444444444444444444444444444444444444444"
            }
        } else if category == "tv" {
            TV
        } else {
            MOVIE
        };
        s.adds.lock().unwrap().push(hash.into());
        s.items.lock().unwrap().push(item(hash, category));
        return "Ok.".into_response();
    }
    (StatusCode::NOT_FOUND, "unexpected owned mock request").into_response()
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
    // Reasoning: 6s timed out on local `POST /api/v1/providers` WAL commits under full parallel
    // `cargo test` disk contention; 30s keeps a strict hang guard without altering any assertion.
    let response = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(30))
        .build()
        .unwrap()
        .request(method.parse().unwrap(), format!("{base}{path}"))
        .header("content-type", "application/json")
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
            serde_json::from_str(&text)
                .unwrap_or_else(|_| panic!("{method} {path}: {status} {text}"))
        },
    )
}
async fn providers(base: &str, remote: &str, imported: bool) -> (Value, Value) {
    let mut values = Vec::new();
    for settings in [
        json!({"implementation":"torznab","endpoint":remote,"tv":{"categories":[5030],"anime_categories":[]},"movies":{"categories":[2030]}}),
        json!({"implementation":"qbittorrent","endpoint":remote,
            "tv":{"category":"tv","imported_category":imported.then_some("tv-done"),"recent_priority":0,"older_priority":0},
            "movies":{"category":"movies","imported_category":imported.then_some("movies-done"),"recent_priority":0,"older_priority":0}}),
    ] {
        let (code, value) = request(
            base,
            "POST",
            "/api/v1/providers",
            json!({"name":"owned","enabled":true,"priority":1,"settings":settings}),
        )
        .await;
        assert_eq!(code, 201, "{value}");
        values.push(value)
    }
    (values.remove(0), values.remove(0))
}
fn target(indexer: &Value, client: &Value, media: &str) -> Value {
    json!({"media_type":media,"indexer_id":indexer["id"],"indexer_revision":indexer["revision"],"client_id":client["id"],"client_revision":client["revision"]})
}
async fn enqueue(base: &str, target: Value) -> Value {
    let (code, v) = request(
        base,
        "POST",
        "/api/v1/rss/commands",
        json!({"target":target,"priority":"normal"}),
    )
    .await;
    assert_eq!(code, 202, "{v}");
    v
}
async fn wait_status(base: &str, path: &str, status: &str) -> Value {
    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            let (code, v) = request(base, "GET", path, Value::Null).await;
            assert_eq!(code, 200, "{v}");
            if v["status"] == status {
                return v;
            }
            if v["status"] == "blocked"
                || v["status"] == "failed"
                || v["status"] == "rejected"
                || (v["status"] == "importing"
                    && !v["error_code"].is_null()
                    && v["resume_requested"] != true)
            {
                panic!("unexpected terminal: {v}")
            }
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
    })
    .await
    .expect("processing deadline")
}

struct MixedClient {
    scratch: Scratch,
    db: Arc<Database>,
    state: Arc<Remote>,
    _upstream: Server,
    metadata: Arc<hrrdarr::metadata::MetadataClient>,
    client: providers::RefreshClient,
    base: String,
    _api: Server,
    indexer: Value,
    download: Value,
    roots: Vec<PathBuf>,
    sources: Vec<PathBuf>,
}

async fn mixed_client(imported: bool) -> MixedClient {
    let scratch =
        Scratch(std::env::temp_dir().join(format!("hrrdarr-processing-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir(&scratch.0).unwrap();
    let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
    let state = Arc::new(Remote::default());
    let (origin, _upstream) = serve(
        axum::Router::new()
            .fallback(remote)
            .with_state(state.clone()),
    )
    .await;
    *state.endpoint.lock().unwrap() = origin.clone();
    let metadata = Arc::new(
        hrrdarr::metadata::MetadataClient::with_origins(
            &format!("{origin}/"),
            &format!("{origin}/"),
        )
        .unwrap(),
    );
    let key = Arc::new(providers::CredentialKey::from_hex(&"11".repeat(32)).unwrap());
    let (router, client) = providers::router_with_refresh(db.clone(), Some(key));
    let router = router
        .merge(commands::router(db.clone()))
        .merge(hrrdarr::completed_download_handling::router(db.clone()))
        .merge(hrrdarr::library::router(db.clone()))
        .merge(hrrdarr::library::metadata_router(
            db.clone(),
            metadata.clone(),
        ))
        .merge(hrrdarr::remote_paths::router(db.clone()))
        .merge(hrrdarr::naming::router(db.clone()))
        .merge(hrrdarr::blocklist::router(db.clone()))
        .merge(hrrdarr::history::router(db.clone()))
        .merge(hrrdarr::import::router(db.clone()));
    let (base, _api) = serve(router).await;
    let c = db.connect().await.unwrap();
    // Profiles are configuration fixtures; all catalog targets, receipts, import journals and history use real producers.
    // Any (-1) keeps this fixture language-unrestricted; Original (-2) requires audio matching.
    c.execute_batch("UPDATE quality_definitions SET min_size=0; INSERT INTO quality_profiles VALUES(1,'tv','HD'),(2,'movies','HD'); INSERT INTO quality_profile_items(profile_id,media_type,quality_id,position,allowed)VALUES(1,'tv',3,0,1),(2,'movies',3,0,1),(1,'tv',7,1,1),(2,'movies',7,1,1); INSERT INTO quality_profile_policies(profile_id,media_type,upgrade_allowed,cutoff_quality_id,min_format_score,cutoff_format_score,min_upgrade_format_score,language_id)VALUES(1,'tv',1,7,0,0,1,NULL),(2,'movies',1,7,0,0,1,-1); INSERT INTO release_delay_policies VALUES('tv',0,0,0),('movies',0,0,0);").await.unwrap();
    // Both actual RSS→grab→download→import paths require facts unavailable in the
    // language-free filenames: provider audio language plus the freeleech flag.
    let cf = json!([{"name":"English","required":true,"negate":false,"condition":{"kind":"language","value":1,"except_language":false}},{"name":"Freeleech","required":true,"negate":false,"condition":{"kind":"indexer_flag","value":1}}]);
    for (id, domain) in [(1, "tv"), (2, "movies")] {
        c.execute("INSERT INTO custom_formats(id,media_type,name,include_when_renaming,specification_version,specifications_json)VALUES(?,?,'Provider facts',0,1,?)",libsql::params![id,domain,cf.to_string()]).await.unwrap();
        c.execute(
            "INSERT INTO quality_profile_format_scores VALUES(?,?,?,10)",
            libsql::params![id, id, domain],
        )
        .await
        .unwrap();
    }
    c.execute_batch("UPDATE quality_profile_policies SET min_format_score=10;")
        .await
        .unwrap();

    // Fresh-install naming must be disabled; TV formats have defaults (#447). A naming
    // config that is *configured but disabled* must not perturb any basename assertion
    // below, since `rename_enabled` is the only automated-path gate that matters.
    let (code, tv_defaults) = request(&base, "GET", "/api/v1/tv/config/naming", Value::Null).await;
    assert_eq!(code, 200, "{tv_defaults}");
    assert_eq!(tv_defaults["rename_enabled"], false);
    assert_eq!(tv_defaults["revision"], 3);
    assert!(tv_defaults["standard_episode_format"].is_string());
    let (code, movie_defaults) =
        request(&base, "GET", "/api/v1/movies/config/naming", Value::Null).await;
    assert_eq!(code, 200, "{movie_defaults}");
    assert_eq!(movie_defaults["rename_enabled"], false);
    assert_eq!(movie_defaults["revision"], 1);
    assert!(movie_defaults["standard_movie_format"].is_null());
    let(code,v)=request(&base,"PUT","/api/v1/tv/config/naming",json!({"revision":3,"rename_enabled":false,"replace_illegal_characters":true,"colon_replacement":"smart","custom_colon_replacement":null,"standard_episode_format":"DISABLED-{Series Title} S{season:00}E{episode:00}","daily_episode_format":null,"anime_episode_format":null,"series_folder_format":null,"season_folder_format":null,"specials_folder_format":null,"multi_episode_style":null})).await;
    assert_eq!(code, 200, "{v}");
    let(code,v)=request(&base,"PUT","/api/v1/movies/config/naming",json!({"revision":1,"rename_enabled":false,"replace_illegal_characters":true,"colon_replacement":"smart","custom_colon_replacement":null,"standard_movie_format":"DISABLED-{Movie Title}","movie_folder_format":null})).await;
    assert_eq!(code, 200, "{v}");
    let (indexer, download) = providers(&base, &origin, imported).await;
    let mut roots = Vec::new();
    let mut sources = Vec::new();
    for (media, profile) in [("tv", 1), ("movies", 2)] {
        let root = scratch.0.join(media);
        let source = scratch.0.join(format!("source-{media}"));
        std::fs::create_dir(&root).unwrap();
        std::fs::create_dir(&source).unwrap();
        let media_source = if media == "tv" {
            let path = source.join("batch");
            std::fs::create_dir(&path).unwrap();
            path
        } else {
            source.clone()
        };
        let name = if media == "tv" {
            "Harbor.S01E01.1080p.WEB-DL.mkv"
        } else {
            "Harbor.2020.1080p.WEB-DL.mkv"
        };
        std::fs::write(
            media_source.join(name),
            vec![if media == "tv" { 1 } else { 2 }; 1048576],
        )
        .unwrap();
        let route = if media == "tv" {
            "/api/v1/tv/series/lookup"
        } else {
            "/api/v1/movies/lookup"
        };
        let input = if media == "tv" {
            json!({"tvdb_id":101,"path":root,"settings":{"quality_profile_id":profile,"series_type":"standard","use_scene_numbering":false,"season_folder":false,"monitored":true}})
        } else {
            json!({"tmdb_id":201,"path":root,"settings":{"quality_profile_id":profile,"minimum_availability":"released","monitored":true}})
        };
        let (code, v) = request(&base, "POST", route, input).await;
        assert_eq!(code, 201, "{v}");
        assert_eq!(v["id"], 1, "colliding native IDs must retain typed targets");
        let (code, v) = {
            let _guard = MAPPING_FIXTURE.lock().await;
            request(
                &base,
                "POST",
                &format!("/api/v1/{media}/remote-path-mappings"),
                json!({"host":"127.0.0.1","remote_path":"/remote","local_path":source}),
            )
            .await
        };
        assert_eq!(code, 201, "{v}");
        // CDH now provisions authority at provider creation; preserve strict CAS for this explicit mode override.
        let (_, current_policy) = request(
            &base,
            "GET",
            &format!(
                "/api/v1/download-processing/policies/{}/{media}",
                download["id"].as_str().unwrap()
            ),
            Value::Null,
        )
        .await;
        let(code,v)=request(&base,"PUT",&format!("/api/v1/download-processing/policies/{}/{media}",download["id"].as_str().unwrap()),json!({"provider_revision":download["revision"],"revision":current_policy["revision"],"enabled":true,"mode":if media=="tv"{"copy"}else{"hardlink"}})).await;
        assert_eq!(code, 200, "{v}");
        roots.push(root);
        sources.push(media_source);
    }
    MixedClient {
        scratch,
        db,
        state,
        _upstream,
        metadata,
        client,
        base,
        _api,
        indexer,
        download,
        roots,
        sources,
    }
}

/// #648: with the shipped defaults a real Add→RSS→grab→import creates the season folder
/// and places the episode inside it, without a separate rename.
async fn default_import_places_episodes_in_the_season_folder_http() {
    let MixedClient {
        scratch: _scratch,
        db,
        state,
        _upstream,
        metadata,
        client,
        base,
        _api,
        indexer,
        download,
        roots,
        sources,
    } = mixed_client(false).await;
    let c = db.connect().await.unwrap();
    // The mechanism fixtures disable season folders and null the format; this scenario
    // restores the shipped defaults.
    c.execute_batch(
        "UPDATE library_settings SET season_folder=1 WHERE series_id=1;\
         UPDATE naming_settings SET season_folder_format='Season {season}',specials_folder_format='Specials',revision=revision+1 WHERE domain='tv';",
    )
    .await
    .unwrap();
    let runtime = commands::start_with_metadata(db.clone(), client, metadata)
        .await
        .unwrap();
    let command = enqueue(&base, target(&indexer, &download, "tv")).await;
    wait_status(
        &base,
        &format!("/api/v1/rss/commands/{}", command["id"].as_str().unwrap()),
        "succeeded",
    )
    .await;
    let (_, v) = request(
        &base,
        "GET",
        &format!(
            "/api/v1/rss/candidates?command_id={}",
            command["id"].as_str().unwrap()
        ),
        Value::Null,
    )
    .await;
    let receipt = v["items"][0]["id"].clone();
    state.completed.store(1, Ordering::SeqCst);
    let (code, v) = request(
        &base,
        "POST",
        "/api/v1/download-processing",
        json!({"provider_id":download["id"],"provider_revision":download["revision"],"media_type":"tv","receipt_ids":[receipt]}),
    )
    .await;
    assert_eq!(code, 202, "{v}");
    let path = format!("/api/v1/download-processing/{}", receipt.as_str().unwrap());
    let row = wait_status(&base, &path, "imported").await;
    assert_eq!(row["import_phase"], "complete", "{row}");
    let name = "Harbor.S01E01.1080p.WEB-DL.mkv";
    assert!(roots[0].join("Season 1").is_dir());
    assert_eq!(
        std::fs::read(roots[0].join("Season 1").join(name)).unwrap(),
        std::fs::read(sources[0].join(name)).unwrap(),
    );
    assert!(!roots[0].join(name).exists());
    runtime.shutdown().await;
}

#[tokio::test]
async fn real_add_rss_owned_completed_downloads_import_both_domains_once() {
    // Keep the new end-to-end scenarios in this same serial lease owner, first so
    // fixture failures are reported before the longer established recovery matrix.
    default_import_places_episodes_in_the_season_folder_http().await;
    fallback_import_uses_winning_client_http().await;
    cdh_master_and_receipt_revision_http().await;
    search_revision_import_preserves_durable_origin_http().await;
    legacy_receipt_requires_observed_revision_http().await;
    let MixedClient {
        scratch,
        db,
        state,
        _upstream,
        metadata,
        client,
        base,
        _api,
        indexer,
        download,
        roots,
        sources,
    } = mixed_client(false).await;
    let c = db.connect().await.unwrap();
    // 0272 schedules both domains after a grab; suppressing the schedules keeps
    // completed_download_handling::startup from re-enabling them so only the explicit
    // refresh below starts the three preflight attempts counted for each receipt.
    c.execute(
        "UPDATE download_refresh_schedules SET enabled=0,intent='suppressed',requested_enabled=NULL",
        (),
    )
    .await
    .unwrap();
    let mut receipts = Vec::new();
    let runtime = commands::start_with_metadata(db.clone(), client, metadata)
        .await
        .unwrap();
    for media in ["tv", "movies"] {
        let command = enqueue(&base, target(&indexer, &download, media)).await;
        let done = wait_status(
            &base,
            &format!("/api/v1/rss/commands/{}", command["id"].as_str().unwrap()),
            "succeeded",
        )
        .await;
        assert_eq!(done["observed"], 1, "{done}");
        let (code, v) = request(
            &base,
            "GET",
            &format!(
                "/api/v1/rss/candidates?command_id={}",
                command["id"].as_str().unwrap()
            ),
            Value::Null,
        )
        .await;
        assert_eq!(code, 200);
        receipts.push(v["items"][0]["id"].clone());
    }
    state.completed.store(1, Ordering::SeqCst);
    let mut operations = Vec::new();
    for (i, media) in ["tv", "movies"].iter().enumerate() {
        state.detail_reads.store(0, Ordering::SeqCst);
        state.mode.store(11, Ordering::SeqCst);
        let(code,v)=request(&base,"POST","/api/v1/commands",json!({"name":"refresh_downloads","target":{"provider_id":download["id"],"media_type":media},"provider_revision":download["revision"],"priority":"normal"})).await;
        assert_eq!(code, 202, "{v}");
        wait_status(
            &base,
            &format!("/api/v1/commands/{}", v["id"].as_str().unwrap()),
            "succeeded",
        )
        .await;
        let path = format!(
            "/api/v1/download-processing/{}",
            receipts[i].as_str().unwrap()
        );
        let exhausted = wait_status(&base, &path, "blocked").await;
        assert_eq!(exhausted["error_code"], "download_unavailable");
        // Equal numeric library IDs must not join a download to the other domain's receipt.
        let url = format!(
            "/api/v1/queue?provider_id={}&media_type={media}&offset=1500",
            download["id"].as_str().unwrap()
        );
        let (code, queue) = request(&base, "GET", &url, Value::Null).await;
        assert_eq!(code, 200, "{queue}");
        assert_eq!(queue["total"], 1501);
        let item = queue["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["download"]["hash"] == exhausted["remote_id"])
            .unwrap();
        assert_eq!(item["receipt_id"], receipts[i]);
        assert_eq!(item["processing"], "blocked");
        assert_eq!(item["download"]["domain"], *media);
        // Both targets have the numeric ID 1, so a name joined to the wrong table would show here.
        let name = if *media == "tv" {
            json!({"title":"Harbor","year":null,"episodes":[{"season":1,"number":1,"title":"Pilot"}]})
        } else {
            json!({"title":"Harbor","year":2020,"episodes":[]})
        };
        assert_eq!(item["association_name"], name);
        assert_eq!(exhausted["target_name"], name);
        let url = format!("/api/v1/history?media_type={media}");
        let (code, history) = request(&base, "GET", &url, Value::Null).await;
        assert_eq!(code, 200, "{history}");
        assert_eq!(history["total"], 2, "{history}");
        for (event, origin) in [(0, "native_blocked"), (1, "native_grab")] {
            let event = &history["items"][event];
            assert_eq!(event["origin"], origin, "{history}");
            assert_eq!(event["receipt_id"], receipts[i]);
            assert_eq!(event["client"], download["name"]);
            assert!(event["indexer"].is_string());
            assert_eq!(event["target_name"], name);
        }
        assert_eq!(history["items"][0]["error_code"], "download_unavailable");
        for (origin, total) in [
            ("native_blocked", 1),
            ("native_grab", 1),
            ("native_failure", 0),
            ("native_import", 0),
        ] {
            let url = format!("/api/v1/history?media_type={media}&origin={origin}");
            let (_, page) = request(&base, "GET", &url, Value::Null).await;
            assert_eq!(page["total"], total, "{origin}: {page}");
            assert_eq!(page["items"].as_array().unwrap().len(), total);
        }
        let (_, refreshes) = request(&base, "GET", "/api/v1/commands", Value::Null).await;
        assert_eq!(refreshes["items"][0]["provider_name"], download["name"]);
        assert_eq!(exhausted["preflight_attempts"], 3);
        assert_eq!(exhausted["total_preflight_attempts"], 3);
        assert!(exhausted["operation_id"].is_null());
        assert_eq!(
            state.detail_reads.load(Ordering::SeqCst),
            3,
            "bounded automatic retries repeat only read-only details, never an import or submission"
        );
        state.mode.store(9, Ordering::SeqCst);
        let(code,v)=request(&base,"POST","/api/v1/download-processing",json!({"provider_id":download["id"],"provider_revision":download["revision"],"media_type":media,"receipt_ids":[receipts[i]]})).await;
        assert_eq!(code, 202, "{v}");
        let wrong = wait_status(&base, &path, "blocked").await;
        assert_eq!(wrong["error_code"], "quality_rejected");
        assert_eq!(wrong["preflight_attempts"], 1, "{wrong}");
        assert_eq!(wrong["total_preflight_attempts"], 4, "{wrong}");
        assert!(
            wrong["operation_id"].is_null(),
            "wrong episode/year cannot create transfer intent"
        );
        state.mode.store(10, Ordering::SeqCst);
        let(code,v)=request(&base,"POST","/api/v1/download-processing",json!({"provider_id":download["id"],"provider_revision":download["revision"],"media_type":media,"receipt_ids":[receipts[i]]})).await;
        assert_eq!(code, 202, "{v}");
        let ambiguous = wait_status(&base, &path, "blocked").await;
        assert_eq!(ambiguous["error_code"], "ambiguous_files");
        assert!(ambiguous["operation_id"].is_null());
        state.mode.store(0, Ordering::SeqCst);
        let(code,v)=request(&base,"POST","/api/v1/download-processing",json!({"provider_id":download["id"],"provider_revision":download["revision"],"media_type":media,"receipt_ids":[receipts[i]]})).await;
        assert_eq!(code, 202, "{v}");
        let row = wait_status(&base, &path, "imported").await;
        assert_eq!(
            row["total_preflight_attempts"], 6,
            "three automatic failures plus three explicit rounds retain all six lifetime attempts"
        );
        assert_eq!(row["target"]["media_type"], *media);
        assert_eq!(row["preflight_attempts"], 1);
        assert_eq!(row["import_phase"], "complete");
        operations.push(row["operation_id"].clone());
        let name = if *media == "tv" {
            "Harbor.S01E01.1080p.WEB-DL.mkv"
        } else {
            "Harbor.2020.1080p.WEB-DL.mkv"
        };
        assert_eq!(
            std::fs::read(roots[i].join(name)).unwrap(),
            std::fs::read(sources[i].join(name)).unwrap(),
            "source bytes remain available for seeding"
        );
        if *media == "movies" {
            use std::os::unix::fs::MetadataExt;
            let source = std::fs::metadata(sources[i].join(name)).unwrap();
            let destination = std::fs::metadata(roots[i].join(name)).unwrap();
            assert_eq!(
                (source.dev(), source.ino()),
                (destination.dev(), destination.ino()),
                "hardlink mode shares the source inode"
            );
        }
        let(code,replay)=request(&base,"POST","/api/v1/download-processing",json!({"provider_id":download["id"],"provider_revision":download["revision"],"media_type":media,"receipt_ids":[receipts[i]]})).await;
        assert_eq!(code, 202, "{replay}");
        assert_eq!(replay[0]["operation_id"], operations[i]);
    }
    let (code, history) = request(
        &base,
        "GET",
        "/api/v1/history?origin=native_import",
        Value::Null,
    )
    .await;
    assert_eq!(code, 200);
    assert_eq!(
        history["total"], 2,
        "one immutable import fact per typed receipt"
    );
    assert_eq!(state.adds.lock().unwrap().len(), 2);
    assert_eq!(
        c.query("SELECT count(*) FROM file_metadata WHERE quality_id=3", ())
            .await
            .unwrap()
            .next()
            .await
            .unwrap()
            .unwrap()
            .get::<i64>(0)
            .unwrap(),
        2
    );

    let retained=c.query("SELECT count(*) FROM file_metadata WHERE original_release_title IS NOT NULL AND languages_json='[1]' AND indexer_flags=1",()).await.unwrap().next().await.unwrap().unwrap().get::<i64>(0).unwrap();
    assert_eq!(
        retained, 2,
        "receipt-only facts must survive private payload removal and import"
    );
    assert_eq!(c.query("SELECT count(*) FROM rss_candidates WHERE comparison_facts_json IS NOT NULL AND private_payload IS NULL",()).await.unwrap().next().await.unwrap().unwrap().get::<i64>(0).unwrap(),2);

    // A second real RSS grab upgrades the completed target; original torrent ownership remains retained.
    state.mode.store(6, Ordering::SeqCst);
    let mut upgrades = Vec::new();
    for (i, media) in ["tv", "movies"].iter().enumerate() {
        let name = if *media == "tv" {
            "Harbor.S01E01.1080p.Bluray.mkv"
        } else {
            "Harbor.2020.1080p.Bluray.mkv"
        };
        std::fs::write(sources[i].join(name), vec![3; 1048576]).unwrap();
        let cmd = enqueue(&base, target(&indexer, &download, media)).await;
        let done = wait_status(
            &base,
            &format!("/api/v1/rss/commands/{}", cmd["id"].as_str().unwrap()),
            "succeeded",
        )
        .await;
        assert_eq!(
            done["observed"], 1,
            "completed import releases only typed target ownership, not prior hash claims: {done}"
        );
        let (_, v) = request(
            &base,
            "GET",
            &format!(
                "/api/v1/rss/candidates?command_id={}",
                cmd["id"].as_str().unwrap()
            ),
            Value::Null,
        )
        .await;
        let receipt = &v["items"][0]["id"];
        let association_sql = if *media == "tv" {
            "SELECT episode_file_id FROM episodes WHERE id=1"
        } else {
            "SELECT id FROM movie_files WHERE movie_id=1"
        };
        let old_id = c
            .query(association_sql, ())
            .await
            .unwrap()
            .next()
            .await
            .unwrap()
            .unwrap()
            .get::<i64>(0)
            .unwrap();
        c.execute_batch("CREATE TRIGGER test_late_owned_failure BEFORE INSERT ON import_history BEGIN SELECT RAISE(ABORT,'owned injected late commit failure'); END;").await.unwrap();
        let(code,v)=request(&base,"POST","/api/v1/download-processing",json!({"provider_id":download["id"],"provider_revision":download["revision"],"media_type":media,"receipt_ids":[receipt]})).await;
        assert_eq!(code, 202, "{v}");
        let path = format!("/api/v1/download-processing/{}", receipt.as_str().unwrap());
        let failed = tokio::time::timeout(Duration::from_secs(20), async {
            loop {
                let (_, v) = request(&base, "GET", &path, Value::Null).await;
                if v["error_code"] == "import_failed" {
                    break v;
                }
                assert_ne!(v["status"], "blocked", "{v}");
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .unwrap();
        let original = if *media == "tv" {
            "Harbor.S01E01.1080p.WEB-DL.mkv"
        } else {
            "Harbor.2020.1080p.WEB-DL.mkv"
        };
        assert_eq!(
            std::fs::read(roots[i].join(original)).unwrap(),
            vec![if *media == "tv" { 1 } else { 2 }; 1048576],
            "failed replacement preserves original bytes"
        );
        assert_eq!(
            c.query(association_sql, ())
                .await
                .unwrap()
                .next()
                .await
                .unwrap()
                .unwrap()
                .get::<i64>(0)
                .unwrap(),
            old_id,
            "late database failure cannot change live association"
        );
        c.execute_batch("DROP TRIGGER test_late_owned_failure;")
            .await
            .unwrap();
        // Removing the injected fault cannot itself authorize another execution attempt.
        tokio::time::sleep(Duration::from_secs(3)).await;
        let (code, parked) = request(&base, "GET", &path, Value::Null).await;
        assert_eq!(code, 200);
        assert_eq!(parked["error_code"], "import_failed");
        assert_eq!(parked["operation_id"], failed["operation_id"]);
        assert_eq!(parked["import_phase"], "published");
        // Default provisioning and the explicit setup save advance CAS independently.
        // Read current authority; retain the successful-disable and recovery assertions.
        let policy_path = format!(
            "/api/v1/download-processing/policies/{}/{media}",
            download["id"].as_str().unwrap()
        );
        let (code, current) = request(&base, "GET", &policy_path, Value::Null).await;
        assert_eq!(code, 200, "{current}");
        // Neither per-client off nor master off can strand an already-published operation.
        cdh_master(&base, media, false).await;
        let (code, current) = request(&base, "GET", &policy_path, Value::Null).await;
        assert_eq!(code, 200, "{current}");
        let(code,v)=request(&base,"PUT",&policy_path,json!({"provider_revision":download["revision"],"revision":current["revision"],"enabled":false,"mode":if *media=="tv"{"copy"}else{"hardlink"}})).await;
        assert_eq!(code, 200, "{v}");
        upgrades.push((receipt.clone(), failed["operation_id"].clone(), old_id));
    }
    // Both real producer operations are unfinished at publication. This is a backend
    // shutdown/database reopen, not a browser reload or completed-operation replay.
    runtime.shutdown().await;
    _api.stop().await;
    drop(c);
    assert_eq!(
        Arc::strong_count(&db),
        1,
        "all runtime/API database owners released"
    );
    drop(db);
    let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
    let key = Arc::new(providers::CredentialKey::from_hex(&"11".repeat(32)).unwrap());
    let (router, client) = providers::router_with_refresh(db.clone(), Some(key));
    let (base, _api) = serve(
        router
            .merge(commands::router(db.clone()))
            .merge(hrrdarr::completed_download_handling::router(db.clone()))
            .merge(hrrdarr::history::router(db.clone())),
    )
    .await;
    let runtime = commands::start(db.clone(), client).await.unwrap();
    let c = db.connect().await.unwrap();
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert_eq!(
        state.adds.lock().unwrap().len(),
        4,
        "restart cannot resubmit an owned release"
    );
    let (_, history) = request(
        &base,
        "GET",
        "/api/v1/history?origin=native_import",
        Value::Null,
    )
    .await;
    assert_eq!(
        history["total"], 2,
        "failed replacements have no committed history"
    );
    c.execute_batch("CREATE TRIGGER test_retirement_failure BEFORE UPDATE OF retirement_state ON rss_candidate_imports WHEN NEW.retirement_state='quarantined' BEGIN SELECT RAISE(ABORT,'retirement checkpoint unavailable'); END;").await.unwrap();
    for (i, media) in ["tv", "movies"].iter().enumerate() {
        let (receipt, operation, old_id) = &upgrades[i];
        let path = format!("/api/v1/download-processing/{}", receipt.as_str().unwrap());
        let (code, parked) = request(&base, "GET", &path, Value::Null).await;
        assert_eq!(code, 200);
        assert_eq!(parked["operation_id"], *operation);
        assert_eq!(
            parked["target"],
            if *media == "tv" {
                json!({"media_type":"tv","series_id":1,"episode_ids":[1]})
            } else {
                json!({"media_type":"movies","movie_id":1})
            }
        );
        assert_eq!(parked["import_phase"], "published");
        assert_eq!(parked["error_code"], "import_failed");
        assert_eq!(parked["resume_requested"], false);
        let association_sql = if *media == "tv" {
            "SELECT episode_file_id FROM episodes WHERE id=1"
        } else {
            "SELECT id FROM movie_files WHERE movie_id=1"
        };
        assert_eq!(
            c.query(association_sql, ())
                .await
                .unwrap()
                .next()
                .await
                .unwrap()
                .unwrap()
                .get::<i64>(0)
                .unwrap(),
            *old_id
        );
        let original = if *media == "tv" {
            "Harbor.S01E01.1080p.WEB-DL.mkv"
        } else {
            "Harbor.2020.1080p.WEB-DL.mkv"
        };
        assert_eq!(
            std::fs::read(roots[i].join(original)).unwrap(),
            vec![if *media == "tv" { 1 } else { 2 }; 1048576]
        );
        let name = if *media == "tv" {
            "Harbor.S01E01.1080p.Bluray.mkv"
        } else {
            "Harbor.2020.1080p.Bluray.mkv"
        };
        let(code,v)=request(&base,"POST","/api/v1/download-processing",json!({"provider_id":download["id"],"provider_revision":download["revision"],"media_type":media,"receipt_ids":[receipt]})).await;
        assert_eq!(code, 202, "{v}");
        assert_eq!(v[0]["operation_id"], *operation);
        tokio::time::timeout(Duration::from_secs(20), async {
            loop {
                let (_, row) = request(&base, "GET", &path, Value::Null).await;
                if row["error_code"] == "import_failed" && row["import_phase"] == "committed" {
                    assert_eq!(row["operation_id"], *operation);
                    assert_eq!(row["retirement_state"], "pending");
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .expect("postcommit retirement failure");
        assert_eq!(
            std::fs::read(roots[i].join(name)).unwrap(),
            vec![3; 1048576]
        );
        let retained = roots[i]
            .join(format!(".hrrdarr-replaced-{}", operation.as_str().unwrap()))
            .join("original");
        assert_eq!(
            std::fs::read(retained).unwrap(),
            vec![if *media == "tv" { 1 } else { 2 }; 1048576]
        );
    }
    // Both associations/history are committed and originals renamed, but retirement
    // checkpoint persistence failed. Reopen before authorizing the same operations again.
    c.execute_batch("DROP TRIGGER test_retirement_failure;")
        .await
        .unwrap();
    runtime.shutdown().await;
    _api.stop().await;
    drop(c);
    assert_eq!(Arc::strong_count(&db), 1);
    drop(db);
    let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
    let key = Arc::new(providers::CredentialKey::from_hex(&"11".repeat(32)).unwrap());
    let (router, client) = providers::router_with_refresh(db.clone(), Some(key));
    let (base, _api) = serve(
        router
            .merge(commands::router(db.clone()))
            .merge(hrrdarr::completed_download_handling::router(db.clone()))
            .merge(hrrdarr::history::router(db.clone())),
    )
    .await;
    let runtime = commands::start(db.clone(), client).await.unwrap();
    let c = db.connect().await.unwrap();
    for (i, media) in ["tv", "movies"].iter().enumerate() {
        let (receipt, operation, old_id) = &upgrades[i];
        let name = if *media == "tv" {
            "Harbor.S01E01.1080p.Bluray.mkv"
        } else {
            "Harbor.2020.1080p.Bluray.mkv"
        };
        let association_sql = if *media == "tv" {
            "SELECT episode_file_id FROM episodes WHERE id=1"
        } else {
            "SELECT id FROM movie_files WHERE movie_id=1"
        };
        let path = format!("/api/v1/download-processing/{}", receipt.as_str().unwrap());
        let (_, parked) = request(&base, "GET", &path, Value::Null).await;
        assert_eq!(parked["operation_id"], *operation);
        assert_eq!(parked["import_phase"], "committed");
        assert_eq!(parked["error_code"], "import_failed");
        let file_sql = if *media == "tv" {
            "SELECT f.path FROM episodes e JOIN episode_files f ON f.id=e.episode_file_id WHERE e.id=1"
        } else {
            "SELECT path FROM movie_files WHERE movie_id=1"
        };
        assert_eq!(
            c.query(file_sql, ())
                .await
                .unwrap()
                .next()
                .await
                .unwrap()
                .unwrap()
                .get::<String>(0)
                .unwrap(),
            roots[i].join(name).to_str().unwrap()
        );
        assert_eq!(
            c.query(
                "SELECT count(*) FROM import_history WHERE operation_id=?",
                [operation.as_str().unwrap()]
            )
            .await
            .unwrap()
            .next()
            .await
            .unwrap()
            .unwrap()
            .get::<i64>(0)
            .unwrap(),
            1,
            "commit already published one history fact before retirement recovery"
        );
        let(code,v)=request(&base,"POST","/api/v1/download-processing",json!({"provider_id":download["id"],"provider_revision":download["revision"],"media_type":media,"receipt_ids":[receipt]})).await;
        assert_eq!(code, 202, "{v}");
        assert_eq!(v[0]["operation_id"], *operation);
        let imported = wait_status(&base, &path, "imported").await;
        assert_eq!(imported["operation_id"], *operation);
        assert_eq!(imported["retirement_state"], "quarantined");
        assert_eq!(imported["recovery_bytes_retained"], true);
        assert!(!imported["resume_requested"].as_bool().unwrap());
        assert_eq!(
            std::fs::read(roots[i].join(name)).unwrap(),
            vec![3; 1048576]
        );
        assert!(sources[i].join(name).exists());
        if *media == "movies" {
            use std::os::unix::fs::MetadataExt;
            let source = std::fs::metadata(sources[i].join(name)).unwrap();
            let destination = std::fs::metadata(roots[i].join(name)).unwrap();
            assert_eq!(
                (source.dev(), source.ino()),
                (destination.dev(), destination.ino())
            );
        }
        if *media == "movies" {
            assert_eq!(
                c.query(association_sql, ())
                    .await
                    .unwrap()
                    .next()
                    .await
                    .unwrap()
                    .unwrap()
                    .get::<i64>(0)
                    .unwrap(),
                *old_id,
                "movie replacement retains its file identity"
            )
        }
        let retained = roots[i]
            .join(format!(
                ".hrrdarr-replaced-{}",
                imported["operation_id"].as_str().unwrap()
            ))
            .join("original");
        assert_eq!(
            std::fs::read(retained).unwrap(),
            vec![if *media == "tv" { 1 } else { 2 }; 1048576],
            "completed replacement retains exact original bytes in its owned recovery artifact"
        );
    }
    let (_, history) = request(
        &base,
        "GET",
        "/api/v1/history?origin=native_import",
        Value::Null,
    )
    .await;
    assert_eq!(history["total"], 4);
    assert_eq!(state.adds.lock().unwrap().len(), 4);
    runtime.shutdown().await;
    _api.stop().await;
    drop(c);
    drop(db);
    let reopened = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
    let key = Arc::new(providers::CredentialKey::from_hex(&"11".repeat(32)).unwrap());
    let (router, client) = providers::router_with_refresh(reopened.clone(), Some(key));
    let (base, _api) = serve(router.merge(commands::router(reopened.clone()))).await;
    let runtime = commands::start(reopened.clone(), client).await.unwrap();
    for (i, media) in ["tv", "movies"].iter().enumerate() {
        let(code,v)=request(&base,"POST","/api/v1/download-processing",json!({"provider_id":download["id"],"provider_revision":download["revision"],"media_type":media,"receipt_ids":[receipts[i]]})).await;
        assert_eq!(code, 202, "{v}");
        assert_eq!(v[0]["operation_id"], operations[i]);
        assert_eq!(v[0]["status"], "imported");
    }
    assert_eq!(
        state.adds.lock().unwrap().len(),
        4,
        "reopen and repeated receipt processing never resubmit"
    );
    let c = reopened.connect().await.unwrap();
    assert_eq!(
        c.query("SELECT count(*) FROM rss_hash_claims", ())
            .await
            .unwrap()
            .next()
            .await
            .unwrap()
            .unwrap()
            .get::<i64>(0)
            .unwrap(),
        4,
        "all original and upgrade remote identity claims remain"
    );
    assert_eq!(
        c.query("SELECT count(*) FROM import_history", ())
            .await
            .unwrap()
            .next()
            .await
            .unwrap()
            .unwrap()
            .get::<i64>(0)
            .unwrap(),
        4
    );
    for operation in operations
        .iter()
        .chain(upgrades.iter().map(|(_, operation, _)| operation))
    {
        let row = c
            .query(
                "SELECT count(*) FROM import_history WHERE operation_id=?",
                [operation.as_str().unwrap()],
            )
            .await
            .unwrap()
            .next()
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            row.get::<i64>(0).unwrap(),
            1,
            "each original/upgrade operation has exactly one history fact"
        );
    }
    for (i, media) in ["tv", "movies"].iter().enumerate() {
        for (receipt, hash) in [
            (
                &receipts[i],
                if i == 0 {
                    TV.to_owned()
                } else {
                    MOVIE.to_owned()
                },
            ),
            (
                &upgrades[i].0,
                if i == 0 {
                    "3".repeat(40)
                } else {
                    "4".repeat(40)
                },
            ),
        ] {
            let row = c.query("SELECT h.hash,r.media_type,h.client_id FROM rss_hash_claims h JOIN rss_candidates r ON r.id=h.candidate_id WHERE h.candidate_id=?", [receipt.as_str().unwrap()]).await.unwrap().next().await.unwrap().unwrap();
            assert_eq!(row.get::<String>(0).unwrap(), hash);
            assert_eq!(row.get::<String>(1).unwrap(), *media);
            assert_eq!(
                row.get::<String>(2).unwrap(),
                download["id"].as_str().unwrap()
            );
        }
    }
    runtime.shutdown().await;
    same_basename_http().await;
    naming_renders_tv_destination_http().await;
    naming_renders_movie_destination_http().await;
    naming_null_format_falls_back_to_basename_not_another_column_http().await;
    naming_rendered_collision_uses_same_path_replacement_http().await;
    naming_render_failure_blocks_and_touches_nothing_http().await;
    naming_resume_uses_captured_destination_not_reconfigured_one_http().await;
    naming_hostile_episode_title_renders_safely_http().await;
    daily_series_completed_download_imports_and_renders_http().await;
    anime_series_completed_download_imports_and_renders_http().await;
    cross_type_numbering_completed_downloads_preserve_sources_http().await;
    default_formats_rename_every_series_type_http().await;
}

// Runs after the existing HTTP scenario in the same test so the global import lease is serial.
async fn same_basename_http() {
    let scratch = Scratch(
        std::env::temp_dir().join(format!("hrrdarr-same-path-http-{}", uuid::Uuid::new_v4())),
    );
    std::fs::create_dir(&scratch.0).unwrap();
    let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
    let state = Arc::new(Remote::default());
    let (origin, _upstream) = serve(
        axum::Router::new()
            .fallback(remote)
            .with_state(state.clone()),
    )
    .await;
    *state.endpoint.lock().unwrap() = origin.clone();
    let metadata = Arc::new(
        hrrdarr::metadata::MetadataClient::with_origins(
            &format!("{origin}/"),
            &format!("{origin}/"),
        )
        .unwrap(),
    );
    let key = Arc::new(providers::CredentialKey::from_hex(&"11".repeat(32)).unwrap());
    let (router, client) = providers::router_with_refresh(db.clone(), Some(key));
    let (base, _api) = serve(
        router
            .merge(commands::router(db.clone()))
            .merge(hrrdarr::completed_download_handling::router(db.clone()))
            .merge(hrrdarr::library::router(db.clone()))
            .merge(hrrdarr::library::metadata_router(
                db.clone(),
                metadata.clone(),
            ))
            .merge(hrrdarr::remote_paths::router(db.clone()))
            .merge(hrrdarr::import::router(db.clone()))
            .merge(hrrdarr::media_files::router(db.clone()))
            .merge(hrrdarr::history::router(db.clone())),
    )
    .await;
    let c = db.connect().await.unwrap();
    // Any (-1) keeps this fixture language-unrestricted; Original (-2) requires audio matching.
    c.execute_batch("UPDATE quality_definitions SET min_size=0; INSERT INTO quality_profiles VALUES(1,'tv','HD'),(2,'movies','HD'); INSERT INTO quality_profile_items(profile_id,media_type,quality_id,position,allowed)VALUES(1,'tv',1,0,1),(1,'tv',3,1,1),(2,'movies',1,0,1),(2,'movies',3,1,1); INSERT INTO quality_profile_policies(profile_id,media_type,upgrade_allowed,cutoff_quality_id,min_format_score,cutoff_format_score,min_upgrade_format_score,language_id)VALUES(1,'tv',1,3,0,0,1,NULL),(2,'movies',1,3,0,0,1,-1); INSERT INTO release_delay_policies VALUES('tv',0,0,0),('movies',0,0,0);").await.unwrap();
    let (indexer, download) = providers(&base, &origin, false).await;
    let mut paths = Vec::new();
    for (i, media) in ["tv", "movies"].iter().enumerate() {
        let root = scratch.0.join(media);
        let source = scratch.0.join(format!("source-{media}"));
        std::fs::create_dir(&root).unwrap();
        std::fs::create_dir_all(source.join("batch")).unwrap();
        let name = if i == 0 {
            "Harbor.S01E01.1080p.WEB-DL.mkv"
        } else {
            "Harbor.2020.1080p.WEB-DL.mkv"
        };
        let new = if i == 0 {
            source.join("batch").join(name)
        } else {
            source.join(name)
        };
        std::fs::write(&new, vec![9u8; 1048576]).unwrap();
        let old_source = scratch.0.join(format!("original-{media}.mkv"));
        std::fs::write(&old_source, b"original-same-path-media").unwrap();
        let route = if i == 0 {
            "/api/v1/tv/series/lookup"
        } else {
            "/api/v1/movies/lookup"
        };
        let add = if i == 0 {
            json!({"tvdb_id":101,"path":root,"settings":{"quality_profile_id":1,"series_type":"standard","use_scene_numbering":false,"season_folder":false,"monitored":true}})
        } else {
            json!({"tmdb_id":201,"path":root,"settings":{"quality_profile_id":2,"minimum_availability":"released","monitored":true}})
        };
        let (code, v) = request(&base, "POST", route, add).await;
        assert_eq!(code, 201, "{v}");
        let (code,op)=request(&base,"POST","/api/v1/imports",json!({"target":{"media_type":if i==0{"episode"}else{"movie"},"id":1},"source":old_source,"destination":root.join(name),"mode":"copy"})).await;
        assert_eq!(code, 202, "{op}");
        let (code, v) = request(
            &base,
            "POST",
            &format!("/api/v1/imports/{}/execute", op["id"].as_str().unwrap()),
            json!({}),
        )
        .await;
        assert_eq!(code, 200, "{v}");
        // The existing filename is not authoritative quality metadata: a native user correction
        // makes this an eligible upgrade without unsupported proper/repack semantics.
        let (code, v) = request(
            &base,
            "PUT",
            &format!("/api/v1/{media}/files/1"),
            json!({"quality":{"quality_id":1,"revision":{"version":1,"real":0,"is_repack":false}}}),
        )
        .await;
        assert_eq!(code, 200, "{v}");
        let (code, v) = {
            let _guard = MAPPING_FIXTURE.lock().await;
            request(
                &base,
                "POST",
                &format!("/api/v1/{media}/remote-path-mappings"),
                json!({"host":"127.0.0.1","remote_path":"/remote","local_path":source}),
            )
            .await
        };
        assert_eq!(code, 201, "{v}");
        // CDH now provisions authority at provider creation; preserve strict CAS for this explicit mode override.
        let (_, current_policy) = request(
            &base,
            "GET",
            &format!(
                "/api/v1/download-processing/policies/{}/{media}",
                download["id"].as_str().unwrap()
            ),
            Value::Null,
        )
        .await;
        let(code,v)=request(&base,"PUT",&format!("/api/v1/download-processing/policies/{}/{media}",download["id"].as_str().unwrap()),json!({"provider_revision":download["revision"],"revision":current_policy["revision"],"enabled":true,"mode":if i==0{"copy"}else{"hardlink"}})).await;
        assert_eq!(code, 200, "{v}");
        paths.push((root.join(name), new));
    }
    let runtime = commands::start_with_metadata(db.clone(), client, metadata)
        .await
        .unwrap();
    for (i, media) in ["tv", "movies"].iter().enumerate() {
        let command = enqueue(&base, target(&indexer, &download, media)).await;
        let done = wait_status(
            &base,
            &format!("/api/v1/rss/commands/{}", command["id"].as_str().unwrap()),
            "succeeded",
        )
        .await;
        assert_eq!(done["observed"], 1, "{done}");
        let (code, v) = request(
            &base,
            "GET",
            &format!(
                "/api/v1/rss/candidates?command_id={}",
                command["id"].as_str().unwrap()
            ),
            Value::Null,
        )
        .await;
        assert_eq!(code, 200);
        assert_eq!(v["items"].as_array().unwrap().len(), 1);
        let receipt = v["items"][0]["id"].clone();
        state.completed.store(1, Ordering::SeqCst);
        c.execute_batch("CREATE TRIGGER same_path_http_failure BEFORE INSERT ON import_history BEGIN SELECT RAISE(ABORT,'same path failure'); END;").await.unwrap();
        let(code,v)=request(&base,"POST","/api/v1/download-processing",json!({"provider_id":download["id"],"provider_revision":download["revision"],"media_type":media,"receipt_ids":[receipt]})).await;
        assert_eq!(code, 202, "{v}");
        let path = format!("/api/v1/download-processing/{}", receipt.as_str().unwrap());
        let failed = tokio::time::timeout(Duration::from_secs(20), async {
            loop {
                let (_, v) = request(&base, "GET", &path, Value::Null).await;
                if v["error_code"] == "import_failed" {
                    break v;
                }
                assert_ne!(v["status"], "blocked", "{v}");
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .unwrap();
        assert_eq!(
            std::fs::read(&paths[i].0).unwrap(),
            b"original-same-path-media"
        );
        let association = if i == 0 {
            "SELECT episode_file_id FROM episodes WHERE id=1"
        } else {
            "SELECT id FROM movie_files WHERE movie_id=1"
        };
        assert_eq!(
            c.query(association, ())
                .await
                .unwrap()
                .next()
                .await
                .unwrap()
                .unwrap()
                .get::<i64>(0)
                .unwrap(),
            1,
            "failed same-path commit retains original association"
        );
        let file_column = if i == 0 {
            "episode_file_id"
        } else {
            "movie_file_id"
        };
        assert_eq!(
            c.query(
                &format!("SELECT quality_id FROM file_metadata WHERE {file_column}=1"),
                ()
            )
            .await
            .unwrap()
            .next()
            .await
            .unwrap()
            .unwrap()
            .get::<i64>(0)
            .unwrap(),
            1,
            "failed commit retains corrected original quality"
        );
        c.execute_batch("DROP TRIGGER same_path_http_failure;")
            .await
            .unwrap();
        let(code,v)=request(&base,"POST","/api/v1/download-processing",json!({"provider_id":download["id"],"provider_revision":download["revision"],"media_type":media,"receipt_ids":[receipt]})).await;
        assert_eq!(code, 202, "{v}");
        let done = wait_status(&base, &path, "imported").await;
        assert_eq!(done["operation_id"], failed["operation_id"]);
        let old_json: String = c
            .query(
                "SELECT old_file_json FROM rss_candidate_imports WHERE operation_id=?",
                [done["operation_id"].as_str().unwrap()],
            )
            .await
            .unwrap()
            .next()
            .await
            .unwrap()
            .unwrap()
            .get(0)
            .unwrap();
        let old: Value = serde_json::from_str(&old_json).unwrap();
        let retained = paths[i]
            .0
            .parent()
            .unwrap()
            .join(old["quarantine_name"].as_str().unwrap())
            .join("original");
        assert_eq!(
            std::fs::read(retained).unwrap(),
            b"original-same-path-media"
        );
        assert_eq!(std::fs::read(&paths[i].0).unwrap(), vec![9u8; 1048576]);
        assert_eq!(std::fs::read(&paths[i].1).unwrap(), vec![9u8; 1048576]);
        use std::os::unix::fs::MetadataExt;
        let a = std::fs::metadata(&paths[i].0).unwrap();
        let b = std::fs::metadata(&paths[i].1).unwrap();
        assert_eq!((a.dev(), a.ino()) == (b.dev(), b.ino()), i == 1);
    }
    let (code, v) = request(
        &base,
        "GET",
        "/api/v1/history?origin=native_import",
        Value::Null,
    )
    .await;
    assert_eq!(code, 200);
    assert_eq!(
        v["total"], 4,
        "two native originals plus two same-path upgrades"
    );
    assert_eq!(state.adds.lock().unwrap().len(), 2);
    runtime.shutdown().await;
}

// One series/movie, one root and a completed WEB-DL release through real HTTP add/RSS/grab.
// Each scenario has its own scratch database and therefore its own import permit.
struct Ctx {
    scratch: Scratch,
    db: Arc<Database>,
    state: Arc<Remote>,
    base: String,
    root: PathBuf,
    source: PathBuf,
    runtime: hrrdarr::commands::Runtime,
    api: Server,
    _upstream: Server,
    download: Value,
    indexer: Value,
    movie: bool,
}
impl Ctx {
    async fn shutdown(self) {
        self.runtime.shutdown().await;
        self.api.stop().await;
        self._upstream.stop().await;
    }
}
// `tv_release_stem` (no extension) overrides the tv search-feed title and completed-download
// filename via `Remote::release_override` -- `None` keeps every existing scenario's fixed
// "Harbor.S01E01.1080p.WEB-DL", `Some(..)` lets a daily/anime-shaped release (scn.002) drive
// the same real Add->RSS->grab->completed-download pipeline this fixture already exercises.
async fn naming_ctx(movie: bool, tv_series_type: &str, tv_release_stem: Option<&str>) -> Ctx {
    let scratch = Scratch(
        std::env::temp_dir().join(format!("hrrdarr-naming-wiring-{}", uuid::Uuid::new_v4())),
    );
    std::fs::create_dir(&scratch.0).unwrap();
    let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
    let state = Arc::new(Remote::default());
    if let Some(stem) = tv_release_stem {
        *state.release_override.lock().unwrap() = Some(stem.to_string());
    }
    let (origin, upstream) = serve(
        axum::Router::new()
            .fallback(remote)
            .with_state(state.clone()),
    )
    .await;
    *state.endpoint.lock().unwrap() = origin.clone();
    let metadata = Arc::new(
        hrrdarr::metadata::MetadataClient::with_origins(
            &format!("{origin}/"),
            &format!("{origin}/"),
        )
        .unwrap(),
    );
    let key = Arc::new(providers::CredentialKey::from_hex(&"11".repeat(32)).unwrap());
    let (router, client) = providers::router_with_refresh(db.clone(), Some(key));
    let router = router
        .merge(commands::router(db.clone()))
        .merge(hrrdarr::completed_download_handling::router(db.clone()))
        .merge(hrrdarr::search::router(db.clone(), client.clone()))
        .merge(hrrdarr::release_profiles::router(db.clone()))
        .merge(hrrdarr::library::router(db.clone()))
        .merge(hrrdarr::library::metadata_router(
            db.clone(),
            metadata.clone(),
        ))
        .merge(hrrdarr::remote_paths::router(db.clone()))
        .merge(hrrdarr::naming::router(db.clone()))
        .merge(hrrdarr::revision_policy::router(db.clone()))
        .merge(hrrdarr::import::router(db.clone()))
        .merge(hrrdarr::media_files::router(db.clone()))
        .merge(hrrdarr::history::router(db.clone()));
    let (base, api) = serve(router).await;
    let c = db.connect().await.unwrap();
    let media = if movie { "movies" } else { "tv" };
    // This import fixture has no audio-language evidence, so request Any (-1).
    let lang = if movie { "-1" } else { "NULL" };
    c.execute_batch(&format!(
        "UPDATE quality_definitions SET min_size=0; \
         INSERT INTO quality_profiles VALUES(1,'{media}','HD'); \
         INSERT INTO quality_profile_items(profile_id,media_type,quality_id,position,allowed)VALUES(1,'{media}',1,0,1),(1,'{media}',3,1,1); \
         INSERT INTO quality_profile_policies(profile_id,media_type,upgrade_allowed,cutoff_quality_id,min_format_score,cutoff_format_score,min_upgrade_format_score,language_id)VALUES(1,'{media}',1,3,0,0,1,{lang}); \
         INSERT INTO release_delay_policies VALUES('{media}',0,0,0);"
    ))
    .await
    .unwrap();
    let (indexer, download) = providers(&base, &origin, false).await;
    let root = scratch.0.join(media);
    std::fs::create_dir(&root).unwrap();
    let source_top = scratch.0.join(format!("source-{media}"));
    let source = if movie {
        std::fs::create_dir_all(&source_top).unwrap();
        source_top.clone()
    } else {
        std::fs::create_dir_all(source_top.join("batch")).unwrap();
        source_top.join("batch")
    };
    let name = if movie {
        format!(
            "{}.mkv",
            tv_release_stem.unwrap_or("Harbor.2020.1080p.WEB-DL")
        )
    } else {
        format!(
            "{}.mkv",
            tv_release_stem.unwrap_or("Harbor.S01E01.1080p.WEB-DL")
        )
    };
    std::fs::write(source.join(&name), vec![1u8; 1048576]).unwrap();
    let route = if movie {
        "/api/v1/movies/lookup"
    } else {
        "/api/v1/tv/series/lookup"
    };
    let input = if movie {
        json!({"tmdb_id":201,"path":root,"settings":{"quality_profile_id":1,"minimum_availability":"released","monitored":true}})
    } else {
        json!({"tvdb_id":101,"path":root,"settings":{"quality_profile_id":1,"series_type":tv_series_type,"use_scene_numbering":false,"season_folder":false,"monitored":true}})
    };
    let (code, v) = request(&base, "POST", route, input).await;
    assert_eq!(code, 201, "{v}");
    let (code, v) = {
        let _guard = MAPPING_FIXTURE.lock().await;
        request(
            &base,
            "POST",
            &format!("/api/v1/{media}/remote-path-mappings"),
            json!({"host":"127.0.0.1","remote_path":"/remote","local_path":source_top}),
        )
        .await
    };
    assert_eq!(code, 201, "{v}");
    // CDH now provisions authority at provider creation; preserve strict CAS for this explicit mode override.
    let (_, current_policy) = request(
        &base,
        "GET",
        &format!(
            "/api/v1/download-processing/policies/{}/{media}",
            download["id"].as_str().unwrap()
        ),
        Value::Null,
    )
    .await;
    let(code,v)=request(&base,"PUT",&format!("/api/v1/download-processing/policies/{}/{media}",download["id"].as_str().unwrap()),json!({"provider_revision":download["revision"],"revision":current_policy["revision"],"enabled":true,"mode":if movie{"hardlink"}else{"copy"}})).await;
    assert_eq!(code, 200, "{v}");
    let runtime = commands::start_with_metadata(db.clone(), client, metadata)
        .await
        .unwrap();
    Ctx {
        scratch,
        db,
        state,
        base,
        root,
        source,
        runtime,
        api,
        _upstream: upstream,
        download,
        indexer,
        movie,
    }
}
async fn naming_grab_and_complete(ctx: &Ctx) -> Value {
    let media = if ctx.movie { "movies" } else { "tv" };
    let command = enqueue(&ctx.base, target(&ctx.indexer, &ctx.download, media)).await;
    let done = wait_status(
        &ctx.base,
        &format!("/api/v1/rss/commands/{}", command["id"].as_str().unwrap()),
        "succeeded",
    )
    .await;
    assert_eq!(done["observed"], 1, "{done}");
    let (code, v) = request(
        &ctx.base,
        "GET",
        &format!(
            "/api/v1/rss/candidates?command_id={}",
            command["id"].as_str().unwrap()
        ),
        Value::Null,
    )
    .await;
    assert_eq!(code, 200);
    let receipt = v["items"][0]["id"].clone();
    ctx.state.completed.store(1, Ordering::SeqCst);
    receipt
}
async fn naming_process(ctx: &Ctx, receipt: &Value) -> (u16, Value) {
    let media = if ctx.movie { "movies" } else { "tv" };
    request(
        &ctx.base,
        "POST",
        "/api/v1/download-processing",
        json!({"provider_id":ctx.download["id"],"provider_revision":ctx.download["revision"],"media_type":media,"receipt_ids":[receipt]}),
    )
    .await
}

async fn assert_import_count(c: &libsql::Connection, movie: bool, expected: i64) {
    for table in [
        "operations",
        "import_journal",
        "rss_candidate_imports",
        "import_history",
        if movie {
            "movie_files"
        } else {
            "episode_files"
        },
    ] {
        let row = c
            .query(&format!("SELECT count(*) FROM {table}"), ())
            .await
            .unwrap()
            .next()
            .await
            .unwrap()
            .unwrap();
        assert_eq!(row.get::<i64>(0).unwrap(), expected, "{table}");
    }
}

#[tokio::test]
async fn deleted_import_can_be_grabbed_again_or_adopted() {
    for movie in [false, true] {
        for listed in [false, true] {
            let ctx = naming_ctx(movie, "standard", None).await;
            let c = ctx.db.connect().await.unwrap();
            let receipt = naming_grab_and_complete(&ctx).await;
            let path = format!("/api/v1/download-processing/{}", receipt.as_str().unwrap());
            assert_eq!(naming_process(&ctx, &receipt).await.0, 202);
            wait_status(&ctx.base, &path, "imported").await;
            assert!(
                c.execute("DELETE FROM rss_hash_claims", ()).await.is_err(),
                "the imported file still exists"
            );

            let media = if movie { "movies" } else { "tv" };
            let (code, deleted) = request(
                &ctx.base,
                "DELETE",
                &format!("/api/v1/{media}/files/1"),
                json!({"mode":"permanent"}),
            )
            .await;
            assert_eq!(code, 200, "{deleted}");
            if !listed {
                ctx.state.items.lock().unwrap().clear();
            }

            let intent = json!({"request_id":uuid::Uuid::new_v4(),"mode":"automatic","target":{"media_type":if movie {"movie"} else {"episode"},"id":1},"indexer_id":ctx.indexer["id"],"indexer_revision":ctx.indexer["revision"],"client_id":ctx.download["id"],"client_revision":ctx.download["revision"],"priority":"normal"});
            let (code, search) =
                request(&ctx.base, "POST", "/api/v1/search/commands", intent).await;
            assert_eq!(code, 202, "{search}");
            let command = format!("/api/v1/search/commands/{}", search["id"].as_str().unwrap());
            let done = wait_status(&ctx.base, &command, "succeeded").await;
            let id = done["selected_candidate_id"].as_str().expect("selected");
            assert_ne!(receipt, id);
            let path = format!("/api/v1/rss/candidates/{id}");
            if listed {
                let held = wait_status(&ctx.base, &path, "needs_attention").await;
                assert_eq!(held["error_code"], "preexisting_download", "{held}");
                let (_, detail) = request(&ctx.base, "GET", &command, Value::Null).await;
                assert_eq!(
                    detail["selected_candidate_error_code"],
                    "preexisting_download"
                );
                let (code, adopted) = request(
                    &ctx.base,
                    "POST",
                    &format!("{path}/resolve"),
                    json!({"action":"adopt"}),
                )
                .await;
                assert_eq!(code, 200, "{adopted}");
            }
            wait_status(&ctx.base, &path, "observed").await;
            assert_eq!(
                ctx.state.adds.lock().unwrap().len(),
                if listed { 1 } else { 2 }
            );
            ctx.shutdown().await;
        }
    }
}

async fn preparation_storage_failure(movie: bool, persistent: bool) {
    let ctx = naming_ctx(movie, "standard", None).await;
    let c = ctx.db.connect().await.unwrap();
    // ABORT rolls back the operation and preview along with the failed link. Record the
    // subsequent committed decisions so even a slow reader sees every wait and claim.
    c.execute_batch(&format!(
        "CREATE TRIGGER fail_preparation BEFORE INSERT ON rss_candidate_imports
         WHEN {persistent} OR (SELECT preflight_attempts FROM download_processing
                               WHERE candidate_id=NEW.candidate_id)=1
         BEGIN SELECT RAISE(ABORT,'scratch receipt link failure'); END;
         CREATE TABLE preparation_trace(attempt INTEGER PRIMARY KEY, status, error_code,
                                        delay, claimed_when_due, effects);
         CREATE TRIGGER capture_preparation AFTER UPDATE OF status ON download_processing
         WHEN OLD.status='checking' BEGIN
           INSERT INTO preparation_trace SELECT NEW.total_preflight_attempts, NEW.status,
             NEW.error_code, NEW.next_attempt_at-NEW.updated_at, OLD.updated_at>=OLD.next_attempt_at,
             (SELECT count(*) FROM operations)+(SELECT count(*) FROM import_journal)
             +(SELECT count(*) FROM rss_candidate_imports)+(SELECT count(*) FROM import_history);
         END;"
    ))
    .await
    .unwrap();
    let receipt = naming_grab_and_complete(&ctx).await;
    let (code, admitted) = naming_process(&ctx, &receipt).await;
    assert_eq!(code, 202, "{admitted}");
    let path = format!("/api/v1/download-processing/{}", receipt.as_str().unwrap());
    let terminal = if persistent { "blocked" } else { "imported" };
    let done = wait_status(&ctx.base, &path, terminal).await;
    let attempts = if persistent { 3 } else { 2 };
    assert_eq!(done["preflight_attempts"], attempts, "{done}");
    assert_eq!(done["total_preflight_attempts"], attempts, "{done}");
    let mut trace = c
        .query(
            "SELECT attempt,status,error_code,delay,claimed_when_due,effects
                FROM preparation_trace ORDER BY attempt",
            (),
        )
        .await
        .unwrap();
    for attempt in 1..=attempts {
        let row = trace.next().await.unwrap().unwrap();
        assert_eq!(row.get::<i64>(0).unwrap(), attempt);
        assert_eq!(row.get::<i64>(4).unwrap(), 1, "early claim {attempt}");
        let status = row.get::<String>(1).unwrap();
        if !persistent && attempt == 2 {
            assert_eq!(status, "importing");
            assert_eq!(row.get::<Option<String>>(2).unwrap(), None);
            continue;
        }
        assert_eq!(row.get::<String>(2).unwrap(), "storage_error");
        assert_eq!(row.get::<i64>(5).unwrap(), 0, "failed link leaked intent");
        if attempt == 3 {
            assert_eq!(status, "blocked");
        } else {
            assert_eq!(status, "queued");
            assert_eq!(row.get::<i64>(3).unwrap(), if attempt == 1 { 2 } else { 4 });
        }
    }
    assert!(trace.next().await.unwrap().is_none());
    drop(trace);

    let name = if movie {
        "Harbor.2020.1080p.WEB-DL.mkv"
    } else {
        "Harbor.S01E01.1080p.WEB-DL.mkv"
    };
    assert_eq!(
        std::fs::read(ctx.source.join(name)).unwrap(),
        vec![1u8; 1048576]
    );
    if persistent {
        assert_eq!(done["error_code"], "storage_error");
        assert!(done["operation_id"].is_null());
        assert_eq!(std::fs::read_dir(&ctx.root).unwrap().count(), 0);
    } else {
        assert_eq!(done["import_phase"], "complete");
        assert!(!done["operation_id"].is_null());
        assert_eq!(
            std::fs::read(ctx.root.join(name)).unwrap(),
            vec![1u8; 1048576]
        );
        let (code, replay) = naming_process(&ctx, &receipt).await;
        assert_eq!(code, 202, "{replay}");
        assert_eq!(replay[0]["operation_id"], done["operation_id"]);
        assert_eq!(replay[0]["total_preflight_attempts"], 2);
    }
    assert_import_count(&c, movie, i64::from(!persistent)).await;
    assert_eq!(
        i64::from(ctx.state.detail_reads.load(Ordering::SeqCst)),
        attempts
    );
    assert_eq!(
        ctx.state.adds.lock().unwrap().as_slice(),
        [if movie { MOVIE } else { TV }]
    );
    ctx.shutdown().await;
}

#[tokio::test]
async fn preparation_retries_a_rolled_back_link_once_without_resubmitting() {
    for movie in [false, true] {
        preparation_storage_failure(movie, false).await;
    }
}

#[tokio::test]
async fn preparation_blocks_after_three_storage_failures_without_creating_intent() {
    for movie in [false, true] {
        preparation_storage_failure(movie, true).await;
    }
}

// The test thread can release the writer even while SQLite blocks the runtime's I/O driver.
#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn preparation_blocks_stale_policy_provider_and_mapping_before_link() {
    use rustix::{
        event::{PollFd, PollFlags, poll},
        fs::inotify,
    };
    const OPEN_TIMEOUT_MS: i32 = 4_000;
    for (change, expected) in [
        (
            "UPDATE download_processing_policies SET enabled=0,revision=revision+1 WHERE media_type='tv'",
            "processing_disabled",
        ),
        (
            "UPDATE download_processing_policies SET revision=revision+1 WHERE media_type='tv'",
            "processing_disabled",
        ),
        (
            "UPDATE providers SET revision=revision+1 WHERE implementation='qbittorrent'",
            "provider_changed",
        ),
        (
            "UPDATE remote_path_mappings SET revision=revision+1 WHERE media_type='tv'",
            "path_mapping_changed",
        ),
    ] {
        let ctx = naming_ctx(false, "standard", None).await;
        let c = ctx.db.connect().await.unwrap();
        let name = "Harbor.S01E01.1080p.WEB-DL.mkv";
        ctx.state.mode.store(12, Ordering::SeqCst);
        let receipt = naming_grab_and_complete(&ctx).await;
        let (code, admitted) = naming_process(&ctx, &receipt).await;
        assert_eq!(code, 202, "{admitted}");
        tokio::time::timeout(
            Duration::from_secs(10),
            ctx.state.detail_requested.notified(),
        )
        .await
        .expect("worker did not request download details");

        // The worker sees the old WAL snapshot while resolving the path. Opening the
        // mapped source proves capture; the write lock keeps link admission behind us.
        let watch =
            inotify::init(inotify::CreateFlags::NONBLOCK | inotify::CreateFlags::CLOEXEC).unwrap();
        inotify::add_watch(&watch, ctx.source.join(name), inotify::WatchFlags::OPEN).unwrap();
        let mut opened = [PollFd::new(&watch, PollFlags::IN)];
        let tx = c
            .transaction_with_behavior(libsql::TransactionBehavior::Immediate)
            .await
            .unwrap();
        assert_eq!(tx.execute(change, ()).await.unwrap(), 1);
        ctx.state.mode.store(0, Ordering::SeqCst);
        ctx.state.release_details.notify_one();
        poll(&mut opened, OPEN_TIMEOUT_MS).unwrap();
        assert!(
            opened[0].revents().contains(PollFlags::IN),
            "worker did not open the mapped source for {change}"
        );
        tx.commit().await.unwrap();

        let path = format!("/api/v1/download-processing/{}", receipt.as_str().unwrap());
        let stopped = wait_status(&ctx.base, &path, "blocked").await;
        assert_eq!(stopped["error_code"], expected, "{change}: {stopped}");
        assert_eq!(stopped["total_preflight_attempts"], 1, "{stopped}");
        assert!(stopped["operation_id"].is_null());
        if expected == "path_mapping_changed" {
            assert_eq!(stopped["reasons"][0], "hc021_mapping_changed");
        }
        assert_import_count(&c, false, 0).await;
        assert_eq!(std::fs::read_dir(&ctx.root).unwrap().count(), 0);
        assert_eq!(
            std::fs::read(ctx.source.join(name)).unwrap(),
            vec![1u8; 1048576]
        );
        assert_eq!(ctx.state.detail_reads.load(Ordering::SeqCst), 1);
        assert_eq!(ctx.state.adds.lock().unwrap().as_slice(), [TV]);
        ctx.shutdown().await;
    }
}

// Titles added by import lists, collections or the V3 API have no folder until a file arrives.
#[tokio::test]
async fn completed_download_creates_the_missing_title_folder_below_its_root_folder() {
    for movie in [false, true] {
        let ctx = naming_ctx(movie, "standard", None).await;
        let c = ctx.db.connect().await.unwrap();
        let media = if movie { "movies" } else { "tv" };
        c.execute(
            "INSERT INTO root_folders(media_type,path) VALUES(?,?)",
            [media, ctx.scratch.0.to_str().unwrap()],
        )
        .await
        .unwrap();
        std::fs::remove_dir(&ctx.root).unwrap();
        let receipt = naming_grab_and_complete(&ctx).await;
        let (code, admitted) = naming_process(&ctx, &receipt).await;
        assert_eq!(code, 202, "{admitted}");
        let path = format!("/api/v1/download-processing/{}", receipt.as_str().unwrap());
        let done = wait_status(&ctx.base, &path, "imported").await;
        assert_eq!(done["import_phase"], "complete", "{done}");
        assert_import_count(&c, movie, 1).await;
        assert!(ctx.root.is_dir());
        ctx.shutdown().await;
    }
}

// One title in several containers of the same quality imports its largest file, once.
#[tokio::test]
async fn completed_download_imports_the_largest_of_several_containers() {
    for movie in [false, true] {
        let ctx = naming_ctx(movie, "standard", None).await;
        let c = ctx.db.connect().await.unwrap();
        ctx.state.mode.store(14, Ordering::SeqCst);
        let receipt = naming_grab_and_complete(&ctx).await;
        let (code, admitted) = naming_process(&ctx, &receipt).await;
        assert_eq!(code, 202, "{admitted}");
        let path = format!("/api/v1/download-processing/{}", receipt.as_str().unwrap());
        let done = wait_status(&ctx.base, &path, "imported").await;
        assert_eq!(done["import_phase"], "complete", "{done}");
        assert_import_count(&c, movie, 1).await;
        let names = std::fs::read_dir(&ctx.root)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .filter(|name| !name.starts_with('.'))
            .collect::<Vec<_>>();
        assert!(names.len() == 1 && names[0].ends_with(".mkv"), "{names:?}");
        ctx.shutdown().await;
    }
}

// Usenet posts are often obfuscated, and home-made torrents name their files freely. The release that
// was grabbed says what the file is. Two such episodes in one download stay undecided.
#[tokio::test]
async fn completed_download_takes_its_identity_and_quality_from_the_grabbed_release() {
    for (movie, stem) in [
        (false, "a8f3c1d0e7"),
        (true, "bbb_sunflower_normal"),
        (false, "Harbor.S01E01"),
        (true, "Harbor.2020"),
    ] {
        let ctx = naming_ctx(movie, "standard", None).await;
        let c = ctx.db.connect().await.unwrap();
        let receipt = naming_grab_and_complete(&ctx).await;
        *ctx.state.release_override.lock().unwrap() = Some(stem.into());
        std::fs::write(ctx.source.join(format!("{stem}.mkv")), vec![1u8; 1048576]).unwrap();
        let path = format!("/api/v1/download-processing/{}", receipt.as_str().unwrap());
        if stem == "a8f3c1d0e7" {
            ctx.state.mode.store(10, Ordering::SeqCst);
            let (code, admitted) = naming_process(&ctx, &receipt).await;
            assert_eq!(code, 202, "{admitted}");
            let blocked = wait_status(&ctx.base, &path, "blocked").await;
            assert_eq!(blocked["error_code"], "quality_rejected", "{blocked}");
            assert_import_count(&c, movie, 0).await;
            ctx.state.mode.store(0, Ordering::SeqCst);
        }
        let (code, admitted) = naming_process(&ctx, &receipt).await;
        assert_eq!(code, 202, "{admitted}");
        let done = wait_status(&ctx.base, &path, "imported").await;
        assert_eq!(done["import_phase"], "complete", "{stem}: {done}");
        assert_import_count(&c, movie, 1).await;
        let row = c
            .query("SELECT quality_id FROM file_metadata", ())
            .await
            .unwrap()
            .next()
            .await
            .unwrap()
            .unwrap();
        assert_eq!(row.get::<i64>(0).unwrap(), 3, "{stem} keeps WEBDL-1080p");
        ctx.shutdown().await;
    }
}

// A client on this host reports paths that already exist here, so no mapping is needed.
#[tokio::test]
async fn completed_download_imports_from_the_clients_own_path_without_a_mapping() {
    for movie in [false, true] {
        let ctx = naming_ctx(movie, "standard", None).await;
        let c = ctx.db.connect().await.unwrap();
        c.execute("DELETE FROM remote_path_mappings", ())
            .await
            .unwrap();
        let top = ctx
            .scratch
            .0
            .join(if movie { "source-movies" } else { "source-tv" });
        *ctx.state.save_path.lock().unwrap() = Some(top.to_str().unwrap().into());
        let receipt = naming_grab_and_complete(&ctx).await;
        let (code, admitted) = naming_process(&ctx, &receipt).await;
        assert_eq!(code, 202, "{admitted}");
        let path = format!("/api/v1/download-processing/{}", receipt.as_str().unwrap());
        let done = wait_status(&ctx.base, &path, "imported").await;
        assert_eq!(done["import_phase"], "complete", "{done}");
        assert_import_count(&c, movie, 1).await;
        let provenance: Value = serde_json::from_str(
            &c.query("SELECT provenance_json FROM rss_candidate_imports", ())
                .await
                .unwrap()
                .next()
                .await
                .unwrap()
                .unwrap()
                .get::<String>(0)
                .unwrap(),
        )
        .unwrap();
        assert!(provenance["mapping_id"].is_null(), "{provenance}");
        assert_eq!(provenance["host"], "127.0.0.1", "{provenance}");
        ctx.shutdown().await;
    }
}

/// Clears the fixture's explicit mode, so that the client follows the default.
async fn default_transfer(ctx: &Ctx, media: &str) -> Value {
    let path = format!(
        "/api/v1/download-processing/policies/{}/{media}",
        ctx.download["id"].as_str().unwrap()
    );
    let (_, policy) = request(&ctx.base, "GET", &path, Value::Null).await;
    let input = |mode: Value| json!({"provider_revision":ctx.download["revision"],"revision":policy["revision"],"enabled":true,"mode":mode});
    if policy["move_supported"] == false {
        let (code, refused) = request(&ctx.base, "PUT", &path, input(json!("move"))).await;
        assert_eq!(code, 400, "{refused}");
        assert_eq!(refused["error"]["code"], "move_requires_usenet");
    }
    let (code, saved) = request(&ctx.base, "PUT", &path, input(Value::Null)).await;
    assert_eq!(code, 200, "{saved}");
    assert_eq!(saved["mode_override"], Value::Null);
    saved
}

/// #454: torrents are linked and keep seeding, Usenet downloads are moved, and what cannot be
/// linked or removed is copied. The client reports its path, so only a job folder hrrdarr named is
/// moved.
#[tokio::test]
async fn completed_downloads_link_torrents_and_move_usenet_by_default() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let shm = std::path::Path::new("/dev/shm");
    for movie in [false, true] {
        let media = if movie { "movies" } else { "tv" };
        for (usenet, hardlinks, obstacle, job_folder, mode) in [
            (false, true, false, false, "hardlink"),
            (false, true, true, false, "copy"),
            (false, false, false, false, "copy"),
            (true, true, false, true, "move"),
            (true, true, true, true, "copy"),
            (true, true, false, false, "copy"),
        ] {
            let ctx = naming_ctx(movie, "standard", None).await;
            let c = ctx.db.connect().await.unwrap();
            let mut source = ctx.source.clone();
            let mut elsewhere = None;
            if usenet {
                // The fixture has torrent providers; what matters here is only their protocol.
                c.execute_batch("DROP TRIGGER provider_implementation_immutable; UPDATE provider_implementations SET protocol='usenet' WHERE implementation IN ('qbittorrent','torznab');").await.unwrap();
                if job_folder {
                    let job = format!("Harbor.hrrdarr-{}", if movie { MOVIE } else { TV });
                    let job = ctx.scratch.0.join(job);
                    std::fs::rename(
                        if movie {
                            &source
                        } else {
                            source.parent().unwrap()
                        },
                        &job,
                    )
                    .unwrap();
                    c.execute(
                        "UPDATE remote_path_mappings SET local_path=?,revision=revision+1",
                        [job.to_str().unwrap()],
                    )
                    .await
                    .unwrap();
                    source = if movie { job } else { job.join("batch") };
                }
            } else if obstacle {
                let device = |p: &std::path::Path| std::fs::metadata(p).unwrap().dev();
                if !shm.is_dir() || device(shm) == device(&ctx.scratch.0) {
                    eprintln!("No distinct /dev/shm device, cross-device case skipped");
                    ctx.shutdown().await;
                    continue;
                }
                let other = Scratch(shm.join(format!("hrrdarr-transfer-{}", uuid::Uuid::new_v4())));
                source = if movie {
                    other.0.clone()
                } else {
                    other.0.join("batch")
                };
                std::fs::create_dir_all(&source).unwrap();
                for entry in std::fs::read_dir(&ctx.source).unwrap() {
                    let entry = entry.unwrap();
                    std::fs::copy(entry.path(), source.join(entry.file_name())).unwrap();
                }
                c.execute(
                    "UPDATE remote_path_mappings SET local_path=?,revision=revision+1",
                    [other.0.to_str().unwrap()],
                )
                .await
                .unwrap();
                elsewhere = Some(other);
            }
            c.execute(
                "UPDATE import_policies SET use_hardlinks=?,revision=revision+1 WHERE media_type=?",
                libsql::params![hardlinks, media],
            )
            .await
            .unwrap();
            let policy = default_transfer(&ctx, media).await;
            let expected = if usenet {
                "move"
            } else if hardlinks {
                "hardlink"
            } else {
                "copy"
            };
            assert_eq!(policy["mode"], expected, "{policy}");
            let name = std::fs::read_dir(&source)
                .unwrap()
                .next()
                .unwrap()
                .unwrap()
                .file_name();
            let original = source.join(name);
            let inode = std::fs::metadata(&original).unwrap().ino();
            if usenet && obstacle {
                std::fs::set_permissions(&source, std::fs::Permissions::from_mode(0o555)).unwrap();
            }
            let receipt = naming_grab_and_complete(&ctx).await;
            let (code, admitted) = naming_process(&ctx, &receipt).await;
            assert_eq!(code, 202, "{admitted}");
            let path = format!("/api/v1/download-processing/{}", receipt.as_str().unwrap());
            let done = wait_status(&ctx.base, &path, "imported").await;
            std::fs::set_permissions(&source, std::fs::Permissions::from_mode(0o755)).unwrap();
            assert_eq!(done["import_mode"], mode, "{done}");
            assert_import_count(&c, movie, 1).await;
            assert_eq!(original.exists(), mode != "move", "{media} {mode}");
            let sql = if movie {
                "SELECT path FROM movie_files"
            } else {
                "SELECT path FROM episode_files"
            };
            let row = c
                .query(sql, ())
                .await
                .unwrap()
                .next()
                .await
                .unwrap()
                .unwrap();
            let library = ctx.root.join(row.get::<String>(0).unwrap());
            let linked = std::fs::metadata(&library).unwrap().ino() == inode;
            assert_eq!(linked, mode == "hardlink", "{media} {mode}");
            // The probe leaves nothing behind.
            assert!(!std::fs::read_dir(&ctx.root).unwrap().any(|e| {
                e.unwrap()
                    .file_name()
                    .to_string_lossy()
                    .starts_with(".hrrdarr-link-")
            }));
            drop(elsewhere);
            ctx.shutdown().await;
        }
    }
}

// #412: the import policy stops a completed download before anything is written, and says why.
#[tokio::test]
async fn completed_download_waits_for_the_import_policy() {
    for movie in [false, true] {
        let media = if movie { "movies" } else { "tv" };
        let ctx = naming_ctx(movie, "standard", None).await;
        let c = ctx.db.connect().await.unwrap();
        let set = async |minimum: i64, skip: bool, folders: &str| {
            c.execute("UPDATE import_policies SET minimum_free_space_mib=?,skip_free_space_check_when_importing=?,download_client_working_folders=?,revision=revision+1 WHERE media_type=?",
                libsql::params![minimum, skip, folders, media]).await.unwrap();
        };
        let folder = if movie { "source-mov" } else { "source-t" };
        // #801 checks space before a grab too. Impose the impossible 2 PiB reserve
        // after acceptance so this test exercises the independent import check.
        let receipt = naming_grab_and_complete(&ctx).await;
        set(i64::from(i32::MAX), false, "_UNPACK_").await;
        let path = format!("/api/v1/download-processing/{}", receipt.as_str().unwrap());
        for (reason, next) in [
            ("minimum_free_space", (i64::from(i32::MAX), true, folder)),
            ("working_folder", (100, true, "_UNPACK_")),
        ] {
            let (code, admitted) = naming_process(&ctx, &receipt).await;
            assert_eq!(code, 202, "{admitted}");
            let blocked = wait_status(&ctx.base, &path, "blocked").await;
            assert_eq!(blocked["error_code"], "quality_rejected", "{blocked}");
            // Reasoning: a refusal no longer keeps the path marker (#463).
            assert_eq!(blocked["reasons"], json!([reason]), "{blocked}");
            assert_import_count(&c, movie, 0).await;
            set(next.0, next.1, next.2).await;
        }
        let (code, admitted) = naming_process(&ctx, &receipt).await;
        assert_eq!(code, 202, "{admitted}");
        wait_status(&ctx.base, &path, "imported").await;
        assert_import_count(&c, movie, 1).await;
        ctx.shutdown().await;
    }
}

#[tokio::test]
async fn changed_source_before_staging_can_be_rechecked_or_abandoned() {
    for movie in [false, true] {
        for abandon in [false, true] {
            let ctx = naming_ctx(movie, "standard", None).await;
            let c = ctx.db.connect().await.unwrap();
            c.execute_batch("CREATE TRIGGER pause_import AFTER INSERT ON rss_candidate_imports BEGIN UPDATE import_policies SET minimum_free_space_mib=2147483647,revision=revision+1; END;").await.unwrap();
            let receipt = naming_grab_and_complete(&ctx).await;
            let path = format!("/api/v1/download-processing/{}", receipt.as_str().unwrap());
            assert_eq!(naming_process(&ctx, &receipt).await.0, 202);
            let prepared = wait_status(&ctx.base, &path, "importing").await;
            assert_eq!(prepared["import_phase"], "preview");
            let source = std::fs::read_dir(&ctx.source)
                .unwrap()
                .next()
                .unwrap()
                .unwrap()
                .path();
            let replacement = ctx.source.join("replacement");
            let bytes = vec![2u8; 1048576];
            std::fs::write(&replacement, &bytes).unwrap();
            std::fs::rename(replacement, &source).unwrap();
            c.execute_batch("DROP TRIGGER pause_import; UPDATE import_policies SET minimum_free_space_mib=100,revision=revision+1; UPDATE download_processing SET next_attempt_at=0;").await.unwrap();
            let stopped = tokio::time::timeout(Duration::from_secs(20), async {
                loop {
                    let (_, row) = request(&ctx.base, "GET", &path, Value::Null).await;
                    if row["error_code"] == "import_failed" {
                        break row;
                    }
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            })
            .await
            .unwrap();
            assert_eq!(
                stopped["path_failure_code"], "source_changed_precommit",
                "{stopped}"
            );
            assert_eq!(std::fs::read_dir(&ctx.root).unwrap().count(), 0);
            if abandon {
                // mkdir can succeed before the journal receives its first checkpoint.
                let stage = ctx.root.join(format!(
                    ".hrrdarr-import-{}",
                    prepared["operation_id"].as_str().unwrap()
                ));
                std::fs::create_dir(&stage).unwrap();
                let partial = stage.join("media");
                std::fs::write(&partial, b"partial").unwrap();
                let cancel = format!("{path}/cancel");
                assert_eq!(
                    request(&ctx.base, "POST", &cancel, Value::Null).await.0,
                    409
                );
                assert_eq!(std::fs::read(&partial).unwrap(), b"partial");
                std::fs::remove_dir_all(stage).unwrap();
                let (code, cancelled) = request(&ctx.base, "POST", &cancel, Value::Null).await;
                assert_eq!(code, 200, "{cancelled}");
                assert_eq!(cancelled["status"], "cancelled");
                assert_import_count(&c, movie, 0).await;
                let title = if movie {
                    "/api/v1/movies/1"
                } else {
                    "/api/v1/tv/series/1"
                };
                let (code, removed) =
                    request(&ctx.base, "DELETE", title, json!({"delete_files":false})).await;
                assert_eq!(code, 204, "{removed}");
            } else {
                assert_eq!(naming_process(&ctx, &receipt).await.0, 202);
                let done = wait_status(&ctx.base, &path, "imported").await;
                assert_ne!(done["operation_id"], prepared["operation_id"]);
                assert_eq!(done["total_preflight_attempts"], 2);
                assert_import_count(&c, movie, 1).await;
                let destination: String = c
                    .query("SELECT destination FROM operations", ())
                    .await
                    .unwrap()
                    .next()
                    .await
                    .unwrap()
                    .unwrap()
                    .get(0)
                    .unwrap();
                assert_eq!(std::fs::read(destination).unwrap(), bytes);
            }
            assert_eq!(std::fs::read(source).unwrap(), bytes);
            ctx.shutdown().await;
        }
    }
}

// #412: the space can go between the preview and the start, while another import holds the permit.
#[tokio::test]
async fn prepared_download_waits_when_the_import_policy_no_longer_allows_it() {
    for movie in [false, true] {
        let media = if movie { "movies" } else { "tv" };
        let ctx = naming_ctx(movie, "standard", None).await;
        let c = ctx.db.connect().await.unwrap();
        c.execute_batch(&format!("CREATE TRIGGER space_used AFTER INSERT ON rss_candidate_imports BEGIN UPDATE import_policies SET minimum_free_space_mib={},revision=revision+1 WHERE media_type='{media}'; END", i32::MAX)).await.unwrap();
        let receipt = naming_grab_and_complete(&ctx).await;
        let path = format!("/api/v1/download-processing/{}", receipt.as_str().unwrap());
        let (code, admitted) = naming_process(&ctx, &receipt).await;
        assert_eq!(code, 202, "{admitted}");
        let reported = |item: &Value| {
            let reasons = item["reasons"].as_array().unwrap();
            reasons.contains(&json!("minimum_free_space"))
        };
        let mut waiting = Value::Null;
        for _ in 0..200 {
            waiting = wait_status(&ctx.base, &path, "importing").await;
            if reported(&waiting) {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        // The prepared import exists once, and nothing has reached the library.
        let files = if movie {
            "movie_files"
        } else {
            "episode_files"
        };
        for (table, expected) in [
            ("operations", 1),
            ("import_journal", 1),
            ("rss_candidate_imports", 1),
            (files, 0),
        ] {
            let mut rows = c
                .query(&format!("SELECT count(*) FROM {table}"), ())
                .await
                .unwrap();
            let count = rows.next().await.unwrap().unwrap().get::<i64>(0).unwrap();
            assert_eq!(count, expected, "{table}");
        }
        assert_eq!(std::fs::read_dir(&ctx.root).unwrap().count(), 0);
        assert!(reported(&waiting), "{waiting}");
        assert_eq!(waiting["import_phase"], "preview", "{waiting}");
        assert_eq!(waiting["error_code"], Value::Null, "{waiting}");
        // The operation is prepared, but no file has been imported.
        let mut rows = c
            .query("SELECT count(*) FROM import_history", ())
            .await
            .unwrap();
        let imported = rows.next().await.unwrap().unwrap().get::<i64>(0).unwrap();
        assert_eq!(imported, 0);
        drop(rows);
        c.execute("UPDATE import_policies SET minimum_free_space_mib=100,revision=revision+1 WHERE media_type=?", [media]).await.unwrap();
        c.execute("UPDATE download_processing SET next_attempt_at=0", ())
            .await
            .unwrap();
        let imported = wait_status(&ctx.base, &path, "imported").await;
        assert_eq!(imported["reasons"], json!([]), "{imported}");
        assert_import_count(&c, movie, 1).await;
        ctx.shutdown().await;
    }
}

// The client's path is not on this host. Saving the mapping is the only user action.
#[tokio::test]
async fn saving_a_mapping_retries_the_imports_that_were_blocked_without_it() {
    let ctx = naming_ctx(false, "standard", None).await;
    let c = ctx.db.connect().await.unwrap();
    c.execute("DELETE FROM remote_path_mappings", ())
        .await
        .unwrap();
    let absent = ctx.scratch.0.join("absent");
    *ctx.state.save_path.lock().unwrap() = Some(absent.to_str().unwrap().into());
    let receipt = naming_grab_and_complete(&ctx).await;
    let (code, admitted) = naming_process(&ctx, &receipt).await;
    assert_eq!(code, 202, "{admitted}");
    let path = format!("/api/v1/download-processing/{}", receipt.as_str().unwrap());
    let stopped = wait_status(&ctx.base, &path, "blocked").await;
    assert_eq!(stopped["error_code"], "path_mapping_missing", "{stopped}");
    assert_eq!(stopped["reasons"][0], "hc021_mapping_missing", "{stopped}");
    assert_import_count(&c, false, 0).await;
    let (code, mapping) = {
        let _guard = MAPPING_FIXTURE.lock().await;
        request(
            &ctx.base,
            "POST",
            "/api/v1/tv/remote-path-mappings",
            json!({"host":"127.0.0.1","remote_path":absent,"local_path":ctx.scratch.0.join("source-tv")}),
        )
        .await
    };
    assert_eq!(code, 201, "{mapping}");
    let done = wait_status(&ctx.base, &path, "imported").await;
    assert_eq!(done["import_phase"], "complete", "{done}");
    assert_eq!(done["total_preflight_attempts"], 2, "{done}");
    assert_import_count(&c, false, 1).await;
    ctx.shutdown().await;
}

async fn fallback_import_uses_winning_client_http() {
    let mut ctx = naming_ctx(false, "standard", None).await;
    let (code, updated) = request(&ctx.base, "PUT", &format!("/api/v1/providers/{}", ctx.download["id"].as_str().unwrap()), json!({"revision":ctx.download["revision"],"name":"winning client","enabled":true,"priority":2,"settings":ctx.download["settings"]})).await;
    assert_eq!(code, 200, "{updated}");
    ctx.download = updated;
    let (failed_origin, _failed_server) =
        serve(axum::Router::new().fallback(|| async { StatusCode::SERVICE_UNAVAILABLE })).await;
    let (code, failed) = request(&ctx.base, "POST", "/api/v1/providers", json!({"name":"failed first client","enabled":true,"priority":1,"settings":{"implementation":"qbittorrent","endpoint":failed_origin,"tv":ctx.download["settings"]["tv"],"movies":null}})).await;
    assert_eq!(code, 201, "{failed}");
    let command = enqueue(&ctx.base, json!({"media_type":"tv","indexer_id":ctx.indexer["id"],"indexer_revision":ctx.indexer["revision"],"client_selection":{"kind":"default"}})).await;
    // Only a hang guard. Seven transitions at the worker's one-second pace take 10 to 13 s on an
    // idle machine, so 30 s failed whenever a many-core run shared the CPU with other tests.
    let receipt = tokio::time::timeout(Duration::from_secs(120), async {
        loop {
            let (code, rows) = request(
                &ctx.base,
                "GET",
                &format!(
                    "/api/v1/rss/candidates?command_id={}",
                    command["id"].as_str().unwrap()
                ),
                Value::Null,
            )
            .await;
            assert_eq!(code, 200, "{rows}");
            if let Some(row) = rows["items"].as_array().unwrap().first() {
                assert!(
                    !matches!(row["status"].as_str(), Some("rejected" | "needs_attention")),
                    "{row}"
                );
                if row["status"] == "observed" {
                    break row.clone();
                }
            }
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
    })
    .await
    .expect("fallback receipt deadline");
    assert_eq!(receipt["source"]["client_id"], ctx.download["id"]);
    assert_eq!(receipt["client_attempts"][0]["client_id"], failed["id"]);
    assert_eq!(
        receipt["client_attempts"][0]["state"],
        "definitely_not_submitted"
    );
    assert_eq!(receipt["client_attempts"][1]["state"], "observed");
    assert_eq!(receipt["client_attempts"].as_array().unwrap().len(), 2);
    ctx.state.completed.store(1, Ordering::SeqCst);
    let (code, rejected) = request(&ctx.base, "POST", "/api/v1/download-processing", json!({"provider_id":failed["id"],"provider_revision":failed["revision"],"media_type":"tv","receipt_ids":[receipt["id"]]})).await;
    assert_eq!(code, 409, "{rejected}");
    assert_eq!(rejected["error"]["code"], "invalid_processing_receipt");
    let (code, accepted) = naming_process(&ctx, &receipt["id"]).await;
    assert_eq!(code, 202, "{accepted}");
    let done = wait_status(
        &ctx.base,
        &format!(
            "/api/v1/download-processing/{}",
            receipt["id"].as_str().unwrap()
        ),
        "imported",
    )
    .await;
    assert_eq!(done["import_phase"], "complete");
    assert_eq!(
        std::fs::read(ctx.root.join("Harbor.S01E01.1080p.WEB-DL.mkv")).unwrap(),
        vec![1u8; 1048576]
    );
    let c = ctx.db.connect().await.unwrap();
    let row = c.query("SELECT r.client_id,count(h.operation_id) FROM rss_candidates r JOIN rss_candidate_imports i ON i.candidate_id=r.id JOIN import_history h ON h.operation_id=i.operation_id WHERE r.id=? GROUP BY r.id", [receipt["id"].as_str().unwrap()]).await.unwrap().next().await.unwrap().unwrap();
    assert_eq!(
        row.get::<String>(0).unwrap(),
        ctx.download["id"].as_str().unwrap()
    );
    assert_eq!(row.get::<i64>(1).unwrap(), 1);
    assert_eq!(ctx.state.adds.lock().unwrap().as_slice(), [TV]);
    ctx.shutdown().await;
}
async fn put_tv_naming(
    base: &str,
    revision: i64,
    rename_enabled: bool,
    standard: Option<&str>,
    daily: Option<&str>,
    anime: Option<&str>,
) -> Value {
    let (code, v) = request(
        base,
        "PUT",
        "/api/v1/tv/config/naming",
        json!({
            "revision": revision, "rename_enabled": rename_enabled, "replace_illegal_characters": true,
            "colon_replacement": "dash", "custom_colon_replacement": null,
            "standard_episode_format": standard, "daily_episode_format": daily, "anime_episode_format": anime,
            "series_folder_format": null, "season_folder_format": null, "specials_folder_format": null,
            "multi_episode_style": null,
        }),
    )
    .await;
    assert_eq!(code, 200, "{v}");
    v
}
async fn put_movie_naming(
    base: &str,
    revision: i64,
    rename_enabled: bool,
    standard: Option<&str>,
) -> Value {
    let (code, v) = request(
        base,
        "PUT",
        "/api/v1/movies/config/naming",
        json!({
            "revision": revision, "rename_enabled": rename_enabled, "replace_illegal_characters": true,
            "colon_replacement": "dash", "custom_colon_replacement": null,
            "standard_movie_format": standard, "movie_folder_format": null,
        }),
    )
    .await;
    assert_eq!(code, 200, "{v}");
    v
}

// Scores deliberately do not govern rename inclusion: these matching formats
// have negative, zero, and positive scores; only include_when_renaming matters.
async fn install_naming_formats(ctx: &Ctx) {
    let c = ctx.db.connect().await.unwrap();
    let media = if ctx.movie { "movies" } else { "tv" };
    let specification = json!([{"name":"Web","required":false,"negate":false,"condition":{"kind":"release_title","pattern":"WEB-DL"}}]);
    for (id, name, included, score) in [
        (1, "Zulu", 1, -10),
        (2, "A Format", 1, 0),
        (3, "Hidden", 0, 20),
    ] {
        c.execute("INSERT INTO custom_formats(id,media_type,name,include_when_renaming,specifications_json)VALUES(?,?,?,?,?)",libsql::params![id,media,name,included,specification.to_string()]).await.unwrap();
        c.execute(
            "INSERT INTO quality_profile_format_scores VALUES(1,?,?,?)",
            libsql::params![id, media, score],
        )
        .await
        .unwrap();
    }
}

// Scenario: `standard_episode_format` configured and enabled actually changes the on-disk
// filename for TV, through the real Add->RSS->grab->completed-download pipeline.
async fn naming_renders_tv_destination_http() {
    let ctx = naming_ctx(false, "standard", None).await;
    install_naming_formats(&ctx).await;
    put_tv_naming(
        &ctx.base,
        3,
        true,
        Some("{Series Title} - S{season:00}E{episode:00} - {Episode Title} [{Quality Title}] {[Custom Formats]}"),
        Some("DAILY-{Series Title}-S{season:00}E{episode:00}"),
        Some("ANIME-{Series Title}-{absolute:00}"),
    )
    .await;
    let receipt = naming_grab_and_complete(&ctx).await;
    let (code, v) = naming_process(&ctx, &receipt).await;
    assert_eq!(code, 202, "{v}");
    let path = format!("/api/v1/download-processing/{}", receipt.as_str().unwrap());
    let done = wait_status(&ctx.base, &path, "imported").await;
    assert_eq!(done["import_phase"], "complete");
    // Negative/zero scored names remain included, ordered by name; Hidden is excluded by its rename flag.
    let expected = "Harbor - S01E01 - Pilot [WEBDL-1080p] [A Format Zulu].mkv";
    assert_eq!(
        std::fs::read(ctx.root.join(expected)).unwrap(),
        vec![1u8; 1048576]
    );
    assert!(
        !ctx.root.join("Harbor.S01E01.1080p.WEB-DL.mkv").exists(),
        "raw downloaded basename must not remain once rendering is enabled"
    );
    ctx.shutdown().await;
}

// Scenario: `standard_movie_format` configured and enabled actually changes the on-disk
// filename for movies, through the real pipeline.
async fn naming_renders_movie_destination_http() {
    let ctx = naming_ctx(true, "standard", None).await;
    install_naming_formats(&ctx).await;
    put_movie_naming(
        &ctx.base,
        1,
        true,
        Some("{Movie Title} ({Release Year}) [{Quality Title}] {[Custom Formats]}"),
    )
    .await;
    let receipt = naming_grab_and_complete(&ctx).await;
    let (code, v) = naming_process(&ctx, &receipt).await;
    assert_eq!(code, 202, "{v}");
    let path = format!("/api/v1/download-processing/{}", receipt.as_str().unwrap());
    let done = wait_status(&ctx.base, &path, "imported").await;
    assert_eq!(done["import_phase"], "complete");
    // Movie naming uses the same rename flag contract independently of profile scores.
    let expected = "Harbor (2020) [WEBDL-1080p] [A Format Zulu].mkv";
    assert_eq!(
        std::fs::read(ctx.root.join(expected)).unwrap(),
        vec![1u8; 1048576]
    );
    assert!(!ctx.root.join("Harbor.2020.1080p.WEB-DL.mkv").exists());
    ctx.shutdown().await;
}

/// A client download is measured before it is named, and a later rename agrees (#361).
#[tokio::test]
async fn client_imports_name_what_the_file_contains() {
    if std::process::Command::new("ffprobe")
        .arg("-version")
        .output()
        .is_err()
    {
        eprintln!("ffprobe is not installed; naming from media facts not exercised");
        return;
    }
    for movie in [true, false] {
        let ctx = naming_ctx(movie, "standard", None).await;
        let file = if movie {
            "Harbor.2020.1080p.WEB-DL.mkv"
        } else {
            "Harbor.S01E01.1080p.WEB-DL.mkv"
        };
        // The client reports exactly 1 MiB, so an EBML Void element fills the rest.
        let mut bytes = include_bytes!("../fixtures/probe-video.webm").to_vec();
        let void = 1048576 - bytes.len() - 9;
        bytes.push(0xEC);
        bytes.extend_from_slice(&((1u64 << 56) | void as u64).to_be_bytes());
        bytes.resize(1048576, 0);
        let source = ctx.source.join(file);
        assert!(source.exists(), "{source:?}");
        std::fs::write(&source, &bytes).unwrap();
        let format = "S{season:00}E{episode:00}{[MediaInfo VideoCodec]}{[MediaInfo AudioCodec]}";
        if movie {
            put_movie_naming(
                &ctx.base,
                1,
                true,
                Some("{Movie Title}{[MediaInfo VideoCodec]}{[MediaInfo AudioCodec]}"),
            )
            .await;
        } else {
            put_tv_naming(&ctx.base, 3, true, Some(format), None, None).await;
        }
        let receipt = naming_grab_and_complete(&ctx).await;
        let (code, v) = naming_process(&ctx, &receipt).await;
        assert_eq!(code, 202, "{v}");
        let path = format!("/api/v1/download-processing/{}", receipt.as_str().unwrap());
        wait_status(&ctx.base, &path, "imported").await;
        // The file has no audio, so that token takes its brackets with it.
        let expected = if movie {
            "Harbor[VP9].mkv"
        } else {
            "S01E01[VP9].mkv"
        };
        assert_eq!(std::fs::read(ctx.root.join(expected)).unwrap(), bytes);
        let preview = if movie {
            "/api/v1/movies/rename-preview?movie_ids=1"
        } else {
            "/api/v1/tv/rename-preview?series_ids=1"
        };
        let (code, preview) = request(&ctx.base, "GET", preview, Value::Null).await;
        assert_eq!(code, 200, "{preview}");
        assert_eq!(preview["unchanged_count"], 1, "{preview}");
        ctx.shutdown().await;
    }
}

#[tokio::test]
async fn movie_release_facts_survive_scoring_import_and_rename() {
    // The Torznab peer specifies English. That explicit language must outrank the French filename token.
    let stem = "Harbor.2020.Directors.Cut.1080p.Bluray.Remux.French";
    let ctx = naming_ctx(true, "standard", Some(stem)).await;
    let c = ctx.db.connect().await.unwrap();
    // Admission and import must pass the same four conditions. A zero score cannot pass.
    c.execute_batch(r#"
        INSERT INTO quality_profile_items(profile_id,media_type,quality_id,position,allowed)
            VALUES(1,'movies',30,2,1);
        INSERT INTO custom_formats(id,media_type,name,include_when_renaming,specifications_json)
            VALUES(1,'movies','English Cut',1,'[
                {"name":"Edition","required":true,"negate":false,"condition":{"kind":"edition","pattern":"^Directors Cut$"}},
                {"name":"Remux","required":true,"negate":false,"condition":{"kind":"quality_modifier","value":5}},
                {"name":"Language","required":true,"negate":false,"condition":{"kind":"language","value":1,"except_language":false}},
                {"name":"Year","required":true,"negate":false,"condition":{"kind":"year","min":2020,"max":2020}}
            ]');
        INSERT INTO quality_profile_format_scores VALUES(1,1,'movies',10);
        UPDATE quality_profile_policies SET min_format_score=10,cutoff_format_score=10 WHERE profile_id=1;
    "#).await.unwrap();
    // The stored basename deliberately omits the release facts needed by a subsequent rename.
    put_movie_naming(&ctx.base, 1, true, Some("{Movie Title}")).await;
    let receipt = naming_grab_and_complete(&ctx).await;
    let (code, v) = naming_process(&ctx, &receipt).await;
    assert_eq!(code, 202, "{v}");
    wait_status(
        &ctx.base,
        &format!("/api/v1/download-processing/{}", receipt.as_str().unwrap()),
        "imported",
    )
    .await;
    let row = c.query(
        "SELECT m.runtime, f.edition, d.quality_id, d.original_release_title, d.languages_json
         FROM movie_files f JOIN movies l ON l.id=f.movie_id JOIN movie_metadata m ON m.id=l.metadata_id
         JOIN file_metadata d ON d.movie_file_id=f.id WHERE f.movie_id=1", ()
    ).await.unwrap().next().await.unwrap().unwrap();
    assert_eq!(row.get::<i64>(0).unwrap(), 100);
    assert_eq!(row.get::<String>(1).unwrap(), "Directors Cut");
    assert_eq!(row.get::<i64>(2).unwrap(), 30);
    assert_eq!(row.get::<String>(3).unwrap(), stem);
    assert_eq!(row.get::<String>(4).unwrap(), "[1]");
    drop(row);
    put_movie_naming(
        &ctx.base,
        2,
        true,
        Some("{Movie Title} ({Release Year}) {Edition Tags} [{Quality Title}] {[Custom Formats]}"),
    )
    .await;
    let (code, preview) = request(
        &ctx.base,
        "GET",
        "/api/v1/movies/rename-preview?movie_ids=1",
        Value::Null,
    )
    .await;
    assert_eq!(code, 200, "{preview}");
    assert_eq!(
        preview["items"][0]["existing_path"], "Harbor.mkv",
        "{preview}"
    );
    let expected = "Harbor (2020) Directors Cut [Remux-1080p] [English Cut].mkv";
    assert_eq!(preview["items"][0]["new_path"], expected, "{preview}");
    let (code, command) = request(&ctx.base,"POST","/api/v1/rename/commands",
        json!({"name":"rename_movie","target":{"media_type":"movies","movie_ids":[1]},"priority":"normal"})).await;
    assert_eq!(code, 202, "{command}");
    let done = wait_status(
        &ctx.base,
        &format!(
            "/api/v1/rename/commands/{}",
            command["id"].as_str().unwrap()
        ),
        "succeeded",
    )
    .await;
    assert_eq!(done["items_renamed"], 1, "{done}");
    let destination = ctx.root.join(expected);
    assert!(!ctx.root.join("Harbor.mkv").exists());
    assert_eq!(
        c.query("SELECT path FROM movie_files WHERE movie_id=1", ())
            .await
            .unwrap()
            .next()
            .await
            .unwrap()
            .unwrap()
            .get::<String>(0)
            .unwrap(),
        destination.to_str().unwrap()
    );
    let bytes = std::fs::read(destination).unwrap();
    assert_eq!(bytes.len(), 1048576);
    assert!(bytes.iter().all(|byte| *byte == 1));
    assert_eq!(ctx.state.adds.lock().unwrap().len(), 1);
    ctx.shutdown().await;
}

// Scenario 3 (series-type selection) is only partially reachable end to end: NOTE below and
// in the final report explains why the `daily`/`anime` arms of `resolve_owned_destination`
// cannot be exercised through the real completed-download pipeline as it exists today.
//
// `src/search/downloaded.rs::evaluate` (the decision the automated owned-download path uses to
// accept a completed file) rejects ANY target whose `library_settings.series_type` is not
// `"standard"` with `numbering_unsupported`, before naming is ever consulted, and its numbering
// match arm only implements `parser::Numbering::Episodes` (`_ => false` for `Daily`/`Absolute`).
// So a `daily`- or `anime`-typed series can never have a completed download accepted by this
// pipeline at all today, independent of naming configuration -- there is no way to reach the
// `Some("daily")`/`Some("anime")` arms in `src/naming/destination.rs`'s series-type match from
// a real HTTP flow. `naming_renders_tv_destination_http` above already proves the `"standard"`
// arm picks `standard_episode_format` over the (also configured) daily/anime templates; the
// scenario below proves the reverse half of the same selection (a `NULL` `standard_episode_format`
// does not fall back to `standard_episode_format`'s own value, obviously, but more importantly
// does not fall back to ANY other configured format either). Together these are the full
// selection-logic coverage obtainable without a change to `search/downloaded.rs`.

// Scenario: `rename_enabled=true` but `standard_episode_format` itself is `NULL`, while
// `daily_episode_format`/`anime_episode_format` are both configured and would render
// visibly-different names, falls back to basename preservation rather than sliding to
// either of the other configured format columns.
async fn naming_null_format_falls_back_to_basename_not_another_column_http() {
    let ctx = naming_ctx(false, "standard", None).await;
    put_tv_naming(
        &ctx.base,
        3,
        true,
        None,
        Some("DAILY-{Series Title}-S{season:00}E{episode:00}"),
        Some("ANIME-{Series Title}-{absolute:00}"),
    )
    .await;
    let receipt = naming_grab_and_complete(&ctx).await;
    let (code, v) = naming_process(&ctx, &receipt).await;
    assert_eq!(code, 202, "{v}");
    let path = format!("/api/v1/download-processing/{}", receipt.as_str().unwrap());
    let done = wait_status(&ctx.base, &path, "imported").await;
    assert_eq!(done["import_phase"], "complete");
    // The kept name is explained, not silent (#447).
    assert_eq!(done["reasons"], json!(["original_name_kept_no_format"]));
    let raw = "Harbor.S01E01.1080p.WEB-DL.mkv";
    assert_eq!(
        std::fs::read(ctx.root.join(raw)).unwrap(),
        vec![1u8; 1048576]
    );
    assert!(
        !ctx.root.join("DAILY-Harbor-S01E01.mkv").exists(),
        "a NULL standard_episode_format must not fall back to daily_episode_format"
    );
    assert!(
        !ctx.root.join("ANIME-Harbor-01.mkv").exists(),
        "a NULL standard_episode_format must not fall back to anime_episode_format"
    );
    ctx.shutdown().await;
}

// Scenario: a configured template that happens to render to the SAME filename as a
// pre-existing associated file must still go through the same-path replacement/exchange
// machinery from the prior iteration, not be treated as a fresh distinct destination.
async fn naming_rendered_collision_uses_same_path_replacement_http() {
    let ctx = naming_ctx(false, "standard", None).await;
    let existing_name = "Collide S01E01.mkv";
    let old_source = ctx.scratch.0.join("original-tv.mkv");
    std::fs::write(&old_source, b"original-collision-media").unwrap();
    let (code, op) = request(
        &ctx.base,
        "POST",
        "/api/v1/imports",
        json!({"target":{"media_type":"episode","id":1},"source":old_source,"destination":ctx.root.join(existing_name),"mode":"copy"}),
    )
    .await;
    assert_eq!(code, 202, "{op}");
    let (code, v) = request(
        &ctx.base,
        "POST",
        &format!("/api/v1/imports/{}/execute", op["id"].as_str().unwrap()),
        json!({}),
    )
    .await;
    assert_eq!(code, 200, "{v}");
    let (code, v) = request(
        &ctx.base,
        "PUT",
        "/api/v1/tv/files/1",
        json!({"quality":{"quality_id":1,"revision":{"version":1,"real":0,"is_repack":false}}}),
    )
    .await;
    assert_eq!(code, 200, "{v}");
    put_tv_naming(
        &ctx.base,
        3,
        true,
        Some("Collide S{season:00}E{episode:00}"),
        None,
        None,
    )
    .await;
    let receipt = naming_grab_and_complete(&ctx).await;
    let (code, v) = naming_process(&ctx, &receipt).await;
    assert_eq!(code, 202, "{v}");
    let path = format!("/api/v1/download-processing/{}", receipt.as_str().unwrap());
    let done = wait_status(&ctx.base, &path, "imported").await;
    assert_eq!(done["import_phase"], "complete");
    assert_eq!(done["retirement_state"], "quarantined");
    assert_eq!(
        std::fs::read(ctx.root.join(existing_name)).unwrap(),
        vec![1u8; 1048576],
        "the rendered destination must equal the pre-existing path, not a fresh one"
    );
    assert!(
        !ctx.root.join("Harbor.S01E01.1080p.WEB-DL.mkv").exists(),
        "same-path replacement must not also leave the raw downloaded basename behind"
    );
    let c = ctx.db.connect().await.unwrap();
    let old_json: String = c
        .query(
            "SELECT old_file_json FROM rss_candidate_imports WHERE operation_id=?",
            [done["operation_id"].as_str().unwrap()],
        )
        .await
        .unwrap()
        .next()
        .await
        .unwrap()
        .unwrap()
        .get(0)
        .unwrap();
    let old: Value = serde_json::from_str(&old_json).unwrap();
    let retained = ctx
        .root
        .join(old["quarantine_name"].as_str().unwrap())
        .join("original");
    assert_eq!(
        std::fs::read(retained).unwrap(),
        b"original-collision-media"
    );
    ctx.shutdown().await;
}

// Scenario: a template that fails to render against real stored facts blocks the item and
// touches nothing -- no destination file, no operation, no journal.
//
// BUG FOUND (reported, not fixed here -- out of file-ownership scope): the item does NOT end
// up blocked with `naming_render_failed` as documented. `download_processing.reasons_json` has
// a trigger (migration 0026_download_processing.sql, both `CHECK`-style triggers around lines
// 103/114) that `RAISE(ABORT,'invalid processing reason')` whenever any reason string is not
// `[a-z0-9_]*` of at most 128 bytes. `src/commands/processing.rs::preflight()`'s naming-render-
// failure branch calls `blocked(&c, item.receipt_id, "naming_render_failed", vec![detail])`
// where `detail` is `finish_render`'s free-text message (e.g. "standard_episode_format failed
// to render: rendering produced an empty path component") -- which always contains spaces and
// punctuation and therefore always violates that trigger. The `blocked()` write itself fails
// with a real SQLite constraint error (verified via temporary `{error:?}` instrumentation on
// `commands::Error::from(libsql::Error)`, since reverted), is treated as a retryable
// `storage_error` for up to 3 attempts (identical failure each time, since the render input
// never changes), and only succeeds at blocking on the 3rd attempt using the generic
// `storage_error`/`["storage_error"]` pair instead. Every render failure hits this, since
// `finish_render`'s messages are always human-readable sentences, never bare tokens. This test
// asserts the ACTUAL observed behavior (including the bug) plus the safety invariants that DO
// still hold (no operation/journal ever created, no file ever touched, in any of the 3 attempts).
async fn naming_render_failure_blocks_and_touches_nothing_http() {
    let ctx = naming_ctx(false, "standard", None).await;
    // Only a legacy setting can render an empty title without identifying numbers.
    ctx.db.connect().await.unwrap().execute(
        "UPDATE naming_settings SET rename_enabled=1,standard_episode_format='{Episode Title}',revision=revision+1 WHERE domain='tv'", ()
    ).await.unwrap();
    let c = ctx.db.connect().await.unwrap();
    // `episodes.title` is `NOT NULL` with no emptiness check; an empty title is the only
    // schema-legal way to make `{Episode Title}` alone render to an empty path component.
    c.execute("UPDATE episodes SET title='' WHERE id=1", ())
        .await
        .unwrap();
    let receipt = naming_grab_and_complete(&ctx).await;
    let (code, v) = naming_process(&ctx, &receipt).await;
    assert_eq!(code, 202, "{v}");
    let path = format!("/api/v1/download-processing/{}", receipt.as_str().unwrap());
    let blocked = wait_status(&ctx.base, &path, "blocked").await;
    // `error_code` (migration 0026) is a closed enum predating this feature with no
    // naming-specific member; `reasons_json` only accepts `[a-z0-9_]*` tokens <=128 bytes,
    // so the free-text render-failure detail is logged, not stored. `unsupported_download`
    // (otherwise unused) plus a `naming_render_failed` reason token is the fix for the
    // previously-discovered bug where the raw sentence violated the reasons_json trigger and
    // masked the real outcome as `storage_error` after 3 failed retries.
    assert_eq!(blocked["error_code"], "unsupported_download", "{blocked}");
    // 0053 retains Admission evidence first until completion, alongside the naming rejection.
    assert_eq!(
        blocked["reasons"].as_array().unwrap(),
        &vec![
            serde_json::json!("hc021_unresolved_attempt"),
            serde_json::json!("naming_render_failed")
        ]
    );
    assert_eq!(blocked["total_preflight_attempts"], 1, "{blocked}");
    assert!(blocked["operation_id"].is_null());
    assert!(
        ctx.source.join("Harbor.S01E01.1080p.WEB-DL.mkv").exists(),
        "source file must remain untouched"
    );
    assert_eq!(
        std::fs::read_dir(&ctx.root).unwrap().count(),
        0,
        "no destination file may be created on a render failure"
    );
    for table in ["operations", "import_journal", "rss_candidate_imports"] {
        let count: i64 = c
            .query(&format!("SELECT count(*) FROM {table}"), ())
            .await
            .unwrap()
            .next()
            .await
            .unwrap()
            .unwrap()
            .get(0)
            .unwrap();
        assert_eq!(count, 0, "{table}");
    }
    ctx.shutdown().await;
}

// Scenario: an operation whose `Plan` was already captured/journaled under naming config A
// must resume to completion using A's destination verbatim, never re-rendering against a
// naming config B applied while the operation was paused mid-flight.
async fn naming_resume_uses_captured_destination_not_reconfigured_one_http() {
    let ctx = naming_ctx(false, "standard", None).await;
    install_naming_formats(&ctx).await;
    put_tv_naming(
        &ctx.base,
        3,
        true,
        Some("CONFIG-A-{Series Title}-S{season:00}E{episode:00}-{Custom Formats}"),
        None,
        None,
    )
    .await;
    let c = ctx.db.connect().await.unwrap();
    // Installed before the grab/complete step (not after) so there is no window in which a
    // scheduled refresh could auto-queue and race the completed item past `staging`
    // unpaused. Pauses right after the Plan is journaled (phase='preview') and before any
    // file is staged/published, so a re-render (if it happened) would be directly observable.
    c.execute_batch("CREATE TRIGGER naming_resume_pause BEFORE UPDATE OF phase ON import_journal WHEN NEW.phase='staging' BEGIN SELECT RAISE(ABORT,'test pause before staging'); END;").await.unwrap();
    let receipt = naming_grab_and_complete(&ctx).await;
    let (code, v) = naming_process(&ctx, &receipt).await;
    assert_eq!(code, 202, "{v}");
    let path = format!("/api/v1/download-processing/{}", receipt.as_str().unwrap());
    let paused = tokio::time::timeout(std::time::Duration::from_secs(20), async {
        loop {
            let (_, v) = request(&ctx.base, "GET", &path, Value::Null).await;
            if v["error_code"] == "import_failed" {
                break v;
            }
            assert_ne!(v["status"], "blocked", "{v}");
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(
        paused["import_phase"], "preview",
        "must pause before any file materialization"
    );
    assert!(!paused["operation_id"].is_null());
    assert_eq!(paused["total_preflight_attempts"], 1, "{paused}");
    // The captured CF names belong to the journaled path even after the catalog changes.
    let config_a = "CONFIG-A-Harbor-S01E01-A Format Zulu.mkv";
    assert!(
        !ctx.root.join(config_a).exists(),
        "nothing may be written before staging even begins"
    );
    let plan_json: String = c
        .query(
            "SELECT plan_json FROM import_journal WHERE operation_id=?",
            [paused["operation_id"].as_str().unwrap()],
        )
        .await
        .unwrap()
        .next()
        .await
        .unwrap()
        .unwrap()
        .get(0)
        .unwrap();
    let plan: Value = serde_json::from_str(&plan_json).unwrap();
    assert_eq!(
        plan["destination"],
        ctx.root.join(config_a).to_str().unwrap()
    );
    put_tv_naming(
        &ctx.base,
        4,
        true,
        Some("CONFIG-B-{Series Title}-S{season:00}E{episode:00}"),
        None,
        None,
    )
    .await;
    c.execute(
        "UPDATE custom_formats SET name='Changed',include_when_renaming=0 WHERE id=1",
        (),
    )
    .await
    .unwrap();
    c.execute_batch("DROP TRIGGER naming_resume_pause;")
        .await
        .unwrap();
    let (code, v) = naming_process(&ctx, &receipt).await;
    assert_eq!(code, 202, "{v}");
    let done = wait_status(&ctx.base, &path, "imported").await;
    assert_eq!(done["operation_id"], paused["operation_id"]);
    assert_eq!(done["total_preflight_attempts"], 1, "{done}");
    assert_eq!(ctx.state.detail_reads.load(Ordering::SeqCst), 1);
    assert_eq!(ctx.state.adds.lock().unwrap().as_slice(), [TV]);
    assert_import_count(&c, false, 1).await;
    assert_eq!(
        std::fs::read(ctx.root.join(config_a)).unwrap(),
        vec![1u8; 1048576]
    );
    assert!(
        !ctx.root.join("CONFIG-B-Harbor-S01E01.mkv").exists(),
        "resume must not re-render with the newly-applied config"
    );
    let association: String = c
        .query(
            "SELECT f.path FROM episodes e JOIN episode_files f ON f.id=e.episode_file_id WHERE e.id=1",
            (),
        )
        .await
        .unwrap()
        .next()
        .await
        .unwrap()
        .unwrap()
        .get(0)
        .unwrap();
    assert_eq!(association, ctx.root.join(config_a).to_str().unwrap());
    ctx.shutdown().await;
}

// Scenario: a hostile episode title (a literal `/`, a literal `:`, and 250+ bytes combined
// into one fact) renders through the real pipeline into a single, sanitized, <=255-byte path
// component -- proving the wiring carries a hostile real stored fact through safely, on top of
// `src/naming/render.rs`'s own unit tests for the pure sanitization rules in isolation.
async fn naming_hostile_episode_title_renders_safely_http() {
    let ctx = naming_ctx(false, "standard", None).await;
    put_tv_naming(
        &ctx.base,
        3,
        true,
        Some("{Episode Title} S{season:00}E{episode:00}"),
        None,
        None,
    )
    .await;
    let c = ctx.db.connect().await.unwrap();
    let hostile = format!("Face/Off: {}", "x".repeat(300));
    c.execute("UPDATE episodes SET title=? WHERE id=1", [hostile])
        .await
        .unwrap();
    let receipt = naming_grab_and_complete(&ctx).await;
    let (code, v) = naming_process(&ctx, &receipt).await;
    assert_eq!(code, 202, "{v}");
    let path = format!("/api/v1/download-processing/{}", receipt.as_str().unwrap());
    let done = wait_status(&ctx.base, &path, "imported").await;
    assert_eq!(done["import_phase"], "complete");
    // A completed import removes its stage, so the file is the only entry, hidden ones included.
    let entries: Vec<_> = std::fs::read_dir(&ctx.root)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    assert_eq!(entries.len(), 1, "{entries:?}");
    let name = &entries[0];
    assert!(
        name.starts_with("Face-Off- "),
        "slash and colon must sanitize within one component: {name}"
    );
    assert!(name.ends_with(".mkv"), "{name}");
    assert_eq!(name.len(), 255, "{name}");
    assert!(!name.contains('/'), "{name}");
    assert!(!name.contains(':'), "{name}");
    // A plain new file shows what this process's umask allows; the import must match it.
    let plain = ctx.scratch.0.join("plain");
    std::fs::write(&plain, b"").unwrap();
    let mode = |path: &std::path::Path| {
        std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(path).unwrap().permissions())
    };
    assert_eq!(mode(&ctx.root.join(name)), mode(&plain));
    ctx.shutdown().await;
}

// scn.002 end-to-end recovery. iteration 44 found that a completed download for a
// `daily`/`anime`-typed series could never reach this pipeline at all: `evaluate` rejected any
// non-`standard` `series_type` before any numbering-match logic ran. That gap is now closed in
// `src/search/downloaded.rs::evaluate` (real `Daily`/`Absolute` matching), and this file's own
// `docs/naming-api.md` note flagged that the fix was unit-tested at the `evaluate()` function
// level but never re-verified through a live Add->RSS->grab->completed-download run. This
// scenario drives exactly that live run for a `daily`-typed series: a real air-date-form
// release title is matched at RSS/grab time (`decision::evaluate`'s `Daily` arm), the completed
// download is matched again and accepted (`downloaded::evaluate`'s fixed `Daily` arm), the file
// is actually imported (a real `episode_file_id`/`episode_files` association, not merely an
// accepted decision), and the `daily_episode_format` naming arm --
// `src/naming/destination.rs::resolve_owned_destination`'s `Some("daily")` case, already
// confirmed correct in isolation but never exercised end to end -- renders the real air date
// into the final on-disk filename.
async fn daily_series_completed_download_imports_and_renders_http() {
    let ctx = naming_ctx(false, "daily", Some("Harbor.2020.01.01.1080p.WEB-DL")).await;
    put_tv_naming(
        &ctx.base,
        3,
        true,
        None,
        Some("{Series Title} - {Air-Date} [{Quality Title}]"),
        None,
    )
    .await;
    let receipt = naming_grab_and_complete(&ctx).await;
    let (code, v) = naming_process(&ctx, &receipt).await;
    assert_eq!(code, 202, "{v}");
    let path = format!("/api/v1/download-processing/{}", receipt.as_str().unwrap());
    let done = wait_status(&ctx.base, &path, "imported").await;
    assert_eq!(done["import_phase"], "complete");
    assert_eq!(done["target"]["media_type"], "tv");
    // Its own format named the file, so the empty standard format is no reason to report.
    assert_eq!(done["reasons"], json!([]));
    let c = ctx.db.connect().await.unwrap();
    let file_id: Option<i64> = c
        .query("SELECT episode_file_id FROM episodes WHERE id=1", ())
        .await
        .unwrap()
        .next()
        .await
        .unwrap()
        .unwrap()
        .get(0)
        .unwrap();
    assert!(
        file_id.is_some(),
        "a daily episode must get a real file association through the automated pipeline, \
         not merely an accepted decision"
    );
    let stored_path: String = c
        .query(
            "SELECT path FROM episode_files WHERE id=?",
            [file_id.unwrap()],
        )
        .await
        .unwrap()
        .next()
        .await
        .unwrap()
        .unwrap()
        .get(0)
        .unwrap();
    let expected = ctx.root.join("Harbor - 2020-01-01 [WEBDL-1080p].mkv");
    assert_eq!(PathBuf::from(stored_path), expected);
    assert_eq!(std::fs::read(&expected).unwrap(), vec![1u8; 1048576]);
    assert!(
        !ctx.root.join("Harbor.2020.01.01.1080p.WEB-DL.mkv").exists(),
        "the daily_episode_format arm must actually render, not silently preserve the raw \
         downloaded basename"
    );
    ctx.shutdown().await;
}

// scn.002 end-to-end recovery, anime numbering (see `daily_series_completed_download_imports_
// and_renders_http` above for the full gap/fix narrative). Exercises the `Absolute` arm through
// the same real Add->RSS->grab->completed-download pipeline and the `anime_episode_format`
// naming arm. `use_scene_numbering` stays `false` here (the shared `naming_ctx` fixture's
// default): this proves reachability of the plain `absolute_episode_number` path only, not the
// scene-numbering fallback that `downloaded::match_absolute`/this session's `decision.rs` fix
// also cover (those have their own dedicated unit/integration coverage elsewhere).
async fn anime_series_completed_download_imports_and_renders_http() {
    let ctx = naming_ctx(false, "anime", Some("Harbor - 001 1080p WEB-DL")).await;
    put_tv_naming(
        &ctx.base,
        3,
        true,
        None,
        None,
        Some("{Series Title} - {absolute:00} [{Quality Title}]"),
    )
    .await;
    let receipt = naming_grab_and_complete(&ctx).await;
    let (code, v) = naming_process(&ctx, &receipt).await;
    assert_eq!(code, 202, "{v}");
    let path = format!("/api/v1/download-processing/{}", receipt.as_str().unwrap());
    let done = wait_status(&ctx.base, &path, "imported").await;
    assert_eq!(done["import_phase"], "complete");
    assert_eq!(done["target"]["media_type"], "tv");
    let c = ctx.db.connect().await.unwrap();
    let file_id: Option<i64> = c
        .query("SELECT episode_file_id FROM episodes WHERE id=1", ())
        .await
        .unwrap()
        .next()
        .await
        .unwrap()
        .unwrap()
        .get(0)
        .unwrap();
    assert!(
        file_id.is_some(),
        "an anime episode must get a real file association through the automated pipeline, \
         not merely an accepted decision"
    );
    let stored_path: String = c
        .query(
            "SELECT path FROM episode_files WHERE id=?",
            [file_id.unwrap()],
        )
        .await
        .unwrap()
        .next()
        .await
        .unwrap()
        .unwrap()
        .get(0)
        .unwrap();
    let expected = ctx.root.join("Harbor - 01 [WEBDL-1080p].mkv");
    assert_eq!(PathBuf::from(stored_path), expected);
    assert_eq!(std::fs::read(&expected).unwrap(), vec![1u8; 1048576]);
    assert!(
        !ctx.root.join("Harbor - 001 1080p WEB-DL.mkv").exists(),
        "the anime_episode_format arm must actually render, not silently preserve the raw \
         downloaded basename"
    );
    ctx.shutdown().await;
}

/// #447: turning renaming on is enough for every series type, and an empty daily or anime format
/// uses the standard one.
async fn default_formats_rename_every_series_type_http() {
    for (kind, stem, own_format) in [
        ("standard", "Harbor.S01E01.1080p.WEB-DL", true),
        ("daily", "Harbor.2020.01.01.1080p.WEB-DL", true),
        ("anime", "Harbor - 001 1080p WEB-DL", true),
        ("daily", "Harbor.2020.01.01.1080p.WEB-DL", false),
        ("anime", "Harbor - 001 1080p WEB-DL", false),
    ] {
        let ctx = naming_ctx(false, kind, Some(stem)).await;
        let route = "/api/v1/tv/config/naming";
        let (_, mut naming) = request(&ctx.base, "GET", route, Value::Null).await;
        naming["rename_enabled"] = json!(true);
        if !own_format {
            naming["daily_episode_format"] = Value::Null;
            naming["anime_episode_format"] = Value::Null;
        }
        let (code, v) = request(&ctx.base, "PUT", route, naming).await;
        assert_eq!(code, 200, "{v}");
        let receipt = naming_grab_and_complete(&ctx).await;
        let (code, v) = naming_process(&ctx, &receipt).await;
        assert_eq!(code, 202, "{v}");
        let path = format!("/api/v1/download-processing/{}", receipt.as_str().unwrap());
        let done = wait_status(&ctx.base, &path, "imported").await;
        assert_eq!(done["reasons"], json!([]), "{kind}");
        let names: Vec<_> = std::fs::read_dir(&ctx.root)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .filter(|name| name.ends_with(".mkv"))
            .collect();
        let start = if kind == "daily" && own_format {
            "Harbor - 2020-01-01 - "
        } else {
            "Harbor - S01E01 - "
        };
        assert!(
            names.len() == 1 && names[0].starts_with(start) && names[0].contains("[WEBDL-1080p]"),
            "{kind} {names:?}"
        );
        ctx.shutdown().await;
    }
}

// Keep these under the existing serial import fixture: native admission, receipt rechecks and
// the final file association must all agree, without racing the process-wide import lease.
async fn cross_type_numbering_completed_downloads_preserve_sources_http() {
    for (kind, stem) in [
        ("anime", "Harbor.2020.01.01.1080p.WEB-DL"),
        ("standard", "Harbor - 001 1080p WEB-DL"),
        ("daily", "Harbor - 001 1080p WEB-DL"),
    ] {
        let ctx = naming_ctx(false, kind, Some(stem)).await;
        put_tv_naming(&ctx.base, 3, false, None, None, None).await;
        if kind == "anime" {
            let c = ctx.db.connect().await.unwrap();
            // The same-date special is deliberately unmonitored and lacks runtime/date-UTC;
            // selection must discard it before constructing release policy facts.
            c.execute_batch("INSERT INTO seasons(series_id,number,monitored)VALUES(1,0,0);INSERT INTO episodes(id,series_id,season,number,title,monitored,air_date)VALUES(2,1,0,1,'Special',0,'2020-01-01');").await.unwrap();
        }
        let receipt = naming_grab_and_complete(&ctx).await;
        let (code, value) = naming_process(&ctx, &receipt).await;
        assert_eq!(code, 202, "{value}");
        let done = wait_status(
            &ctx.base,
            &format!("/api/v1/download-processing/{}", receipt.as_str().unwrap()),
            "imported",
        )
        .await;
        assert_eq!(done["import_phase"], "complete");
        let c = ctx.db.connect().await.unwrap();
        let row=c.query("SELECT f.path FROM episodes e JOIN episode_files f ON f.id=e.episode_file_id WHERE e.id=1",()).await.unwrap().next().await.unwrap().unwrap();
        let stored = PathBuf::from(row.get::<String>(0).unwrap());
        assert_eq!(stored, ctx.root.join(format!("{stem}.mkv")));
        assert_eq!(std::fs::read(&stored).unwrap(), vec![1u8; 1048576]);
        assert_eq!(
            std::fs::read(ctx.source.join(format!("{stem}.mkv"))).unwrap(),
            vec![1u8; 1048576]
        );
        if kind == "anime" {
            assert!(
                c.query("SELECT episode_file_id FROM episodes WHERE id=2", ())
                    .await
                    .unwrap()
                    .next()
                    .await
                    .unwrap()
                    .unwrap()
                    .get::<Option<i64>>(0)
                    .unwrap()
                    .is_none()
            );
        }
        drop(row);
        drop(c);
        ctx.shutdown().await;
    }
    // A previously grabbed absolute release cannot authorize import after catalog renumbering.
    let stem = "Harbor - 001 1080p WEB-DL";
    let ctx = naming_ctx(false, "standard", Some(stem)).await;
    let receipt = naming_grab_and_complete(&ctx).await;
    let c = ctx.db.connect().await.unwrap();
    c.execute(
        "UPDATE episodes SET absolute_episode_number=2 WHERE id=1",
        (),
    )
    .await
    .unwrap();
    let (code, value) = naming_process(&ctx, &receipt).await;
    assert_eq!(code, 202, "{value}");
    let done = wait_status(
        &ctx.base,
        &format!("/api/v1/download-processing/{}", receipt.as_str().unwrap()),
        "blocked",
    )
    .await;
    // Filename identity rejection is grouped under quality_rejected by processing::preflight;
    // unsupported_download belongs to other admission failures. The fixture also advertises
    // a sample (remote(), above), so preserve its independent rejection in the exact reason list.
    assert_eq!(done["error_code"], "quality_rejected");
    // The file was read and refused before an import started, so the admission marker is cleared
    // (#463); both ordinary rejection reasons stay exact.
    assert_eq!(
        done["reasons"],
        json!(["filename_target_mismatch", "sample_file"])
    );
    assert!(
        c.query("SELECT episode_file_id FROM episodes WHERE id=1", ())
            .await
            .unwrap()
            .next()
            .await
            .unwrap()
            .unwrap()
            .get::<Option<i64>>(0)
            .unwrap()
            .is_none()
    );
    assert_eq!(
        std::fs::read(ctx.source.join(format!("{stem}.mkv"))).unwrap(),
        vec![1u8; 1048576]
    );
    assert!(!ctx.root.join(format!("{stem}.mkv")).exists());
    ctx.shutdown().await;
}

async fn install_current_file(ctx: &Ctx, c: &libsql::Connection) -> PathBuf {
    let movie = ctx.movie;
    let media = if movie { "movies" } else { "tv" };
    let old = ctx.root.join("old.mkv");
    std::fs::write(&old, b"old-revision-bytes").unwrap();
    let column = if movie {
        "movie_file_id"
    } else {
        "episode_file_id"
    };
    if movie {
        c.execute(
            "INSERT INTO movie_files(id,movie_id,path)VALUES(1,1,?)",
            [old.to_str().unwrap()],
        )
        .await
        .unwrap();
    } else {
        c.execute(
            "INSERT INTO episode_files(id,series_id,path)VALUES(1,1,?)",
            [old.to_str().unwrap()],
        )
        .await
        .unwrap();
        c.execute("UPDATE episodes SET episode_file_id=1 WHERE id=1", ())
            .await
            .unwrap();
    }
    c.execute(&format!("INSERT INTO file_metadata(media_type,{column},quality_id,revision_json,release_group,date_added,size)VALUES(?,1,3,?,'GROUP','2020-01-01T00:00:00Z',18)"),libsql::params![media,json!({"version":1,"real":0,"is_repack":false}).to_string()]).await.unwrap();
    old
}

#[tokio::test]
async fn score_loss_after_rename_preserves_the_linked_file() {
    for movie in [false, true] {
        let ctx = naming_ctx(movie, "standard", None).await;
        let media = if movie { "movies" } else { "tv" };
        let c = ctx.db.connect().await.unwrap();
        // The existing file arrived after the grab. Import must evaluate the current library again.
        let receipt = naming_grab_and_complete(&ctx).await;
        let old = install_current_file(&ctx, &c).await;
        for (id, pattern, score) in [
            (1, "WEB-DL[.]mkv$", 60),
            (2, "renamed[.]mkv$", 20),
            (3, "old[.]mkv$", 50),
        ] {
            let spec = json!([{"name":"Filename","required":false,"negate":false,"condition":{"kind":"release_title","pattern":pattern}}]);
            c.execute("INSERT INTO custom_formats(id,media_type,name,include_when_renaming,specifications_json)VALUES(?,?,?,0,?)",libsql::params![id,media,format!("Filename {id}"),spec.to_string()]).await.unwrap();
            c.execute(
                "INSERT INTO quality_profile_format_scores VALUES(1,?,?,?)",
                libsql::params![id, media, score],
            )
            .await
            .unwrap();
        }
        let linked = if movie {
            put_movie_naming(&ctx.base, 1, true, Some("{Movie Title} renamed")).await;
            "SELECT path FROM movie_files WHERE id=1 AND movie_id=1"
        } else {
            put_tv_naming(
                &ctx.base,
                3,
                true,
                Some("S{season:00}E{episode:00} renamed"),
                None,
                None,
            )
            .await;
            "SELECT f.path FROM episode_files f JOIN episodes e ON e.episode_file_id=f.id WHERE f.id=1 AND e.id=1"
        };
        let (code, v) = naming_process(&ctx, &receipt).await;
        assert_eq!(code, 202, "{v}");
        let path = format!("/api/v1/download-processing/{}", receipt.as_str().unwrap());
        let blocked = wait_status(&ctx.base, &path, "blocked").await;
        assert_eq!(blocked["error_code"], "quality_rejected", "{blocked}");
        // The refusal settles the attempt, so no unresolved marker stays (#463). The sample
        // in the same torrent is left out: it would hide that the file can be imported anyway.
        assert_eq!(
            blocked["reasons"],
            json!(["not_custom_format_upgrade_after_rename"]),
            "{blocked}"
        );
        assert!(blocked["operation_id"].is_null());
        let row = c
            .query(linked, ())
            .await
            .unwrap()
            .next()
            .await
            .unwrap()
            .unwrap();
        assert_eq!(row.get::<String>(0).unwrap(), old.to_str().unwrap());
        assert_eq!(std::fs::read(old).unwrap(), b"old-revision-bytes");
        assert_eq!(std::fs::read_dir(&ctx.root).unwrap().count(), 1);
        assert_eq!(ctx.state.adds.lock().unwrap().len(), 1);
        ctx.shutdown().await;
    }
}

// Run in the existing serial import chain: actual durable search origin must
// survive grab and import, not merely be supplied to a comparison helper.
async fn search_revision_import_preserves_durable_origin_http() {
    for movie in [false, true] {
        let stem = if movie {
            "Harbor.2020.1080p.WEB-DL.PROPER"
        } else {
            "Harbor.S01E01.1080p.WEB-DL.PROPER"
        };
        let ctx = naming_ctx(movie, "standard", Some(stem)).await;
        let media = if movie { "movies" } else { "tv" };
        let c = ctx.db.connect().await.unwrap();
        install_current_file(&ctx, &c).await;
        let (code, v) = request(
            &ctx.base,
            "PUT",
            &format!("/api/v1/{media}/revision-policy"),
            json!({"mode":"do_not_upgrade","revision":1}),
        )
        .await;
        assert_eq!(code, 200, "{v}");
        if movie {
            put_movie_naming(&ctx.base, 1, true, Some("{Movie Title} [{Quality Full}]")).await;
        } else {
            put_tv_naming(
                &ctx.base,
                3,
                true,
                Some("{Series Title} S{season:00}E{episode:00} [{Quality Full}]"),
                None,
                None,
            )
            .await;
        }
        let rss = enqueue(&ctx.base, target(&ctx.indexer, &ctx.download, media)).await;
        let rss_done = wait_status(
            &ctx.base,
            &format!("/api/v1/rss/commands/{}", rss["id"].as_str().unwrap()),
            "succeeded",
        )
        .await;
        assert_eq!(rss_done["rejected"], 1, "{rss_done}");
        assert_eq!(rss_done["observed"], 0);
        let (_, rejected) = request(
            &ctx.base,
            "GET",
            &format!(
                "/api/v1/rss/candidates?command_id={}",
                rss["id"].as_str().unwrap()
            ),
            Value::Null,
        )
        .await;
        assert!(
            rejected["items"][0]["reasons"]
                .as_array()
                .unwrap()
                .iter()
                .any(|r| r == "revision_upgrade_disabled"),
            "{rejected}"
        );
        let intent = json!({"request_id":uuid::Uuid::new_v4(),"mode":"automatic","target":{"media_type":if movie {"movie"} else {"episode"},"id":1},"indexer_id":ctx.indexer["id"],"indexer_revision":ctx.indexer["revision"],"client_id":ctx.download["id"],"client_revision":ctx.download["revision"],"priority":"normal"});
        let (code, search) = request(&ctx.base, "POST", "/api/v1/search/commands", intent).await;
        assert_eq!(code, 202, "{search}");
        let done = wait_status(
            &ctx.base,
            &format!("/api/v1/search/commands/{}", search["id"].as_str().unwrap()),
            "succeeded",
        )
        .await;
        let receipt = done["selected_candidate_id"].clone();
        assert!(receipt.is_string(), "{done}");
        // Search command success can precede candidate settlement; require the real observed receipt.
        tokio::time::timeout(Duration::from_secs(20), async {
            loop {
                let row = c
                    .query(
                        "SELECT status FROM rss_candidates WHERE id=?",
                        [receipt.as_str().unwrap()],
                    )
                    .await
                    .unwrap()
                    .next()
                    .await
                    .unwrap()
                    .unwrap();
                if row.get::<String>(0).unwrap() == "observed" {
                    break;
                }
                drop(row);
                tokio::time::sleep(Duration::from_millis(30)).await;
            }
        })
        .await
        .unwrap();
        let (_, receipts) = request(
            &ctx.base,
            "GET",
            &format!("/api/v1/rss/candidates?media_type={media}"),
            Value::Null,
        )
        .await;
        let owned = receipts["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["id"] == receipt)
            .unwrap();
        assert_eq!(owned["origin"]["kind"], "search");
        // Release restrictions govern admission. Editing them after an observed
        // receipt must not retroactively revoke completed-download ownership.
        let mut restriction = json!({"name":"After grab","enabled":true,"required":["NEVER_MATCH_THIS_TITLE"],"ignored":[],"tag_ids":[],"indexers":[]});
        if !movie {
            restriction["excluded_tag_ids"] = json!([]);
            restriction["air_date_restriction"] = json!(false);
            restriction["air_date_grace_period_days"] = json!(0);
            restriction["allow_season_pack_without_all_episodes_aired"] = json!(false);
        }
        let (code, value) = request(
            &ctx.base,
            "POST",
            &format!("/api/v1/{media}/release-profiles"),
            json!({"revision":1,"profile":restriction}),
        )
        .await;
        assert_eq!(code, 201, "{value}");
        ctx.state.completed.store(1, Ordering::SeqCst);
        let (code, result) = naming_process(&ctx, &receipt).await;
        assert_eq!(code, 202, "{result}");
        let result = wait_status(
            &ctx.base,
            &format!("/api/v1/download-processing/{}", receipt.as_str().unwrap()),
            "imported",
        )
        .await;
        assert_eq!(result["import_phase"], "complete");
        assert_eq!(
            std::fs::read(ctx.source.join(format!("{stem}.mkv"))).unwrap(),
            vec![1u8; 1048576]
        );
        assert_eq!(
            // TV filenames now include the required episode identity.
            std::fs::read(ctx.root.join(if movie {
                "Harbor [WEBDL-1080p Proper].mkv"
            } else {
                "Harbor S01E01 [WEBDL-1080p Proper].mkv"
            }))
            .unwrap(),
            vec![1u8; 1048576]
        );
        let row=c.query("SELECT i.revision_json,i.provenance_json,m.revision_json FROM rss_candidate_imports i JOIN operations o ON o.id=i.operation_id JOIN file_metadata m ON m.media_type=? AND ((o.media_type='episode' AND m.episode_file_id=(SELECT episode_file_id FROM episodes WHERE id=o.episode_id)) OR (o.media_type='movie' AND m.movie_file_id=(SELECT id FROM movie_files WHERE movie_id=o.movie_id))) WHERE i.candidate_id=?",libsql::params![media,receipt.as_str().unwrap()]).await.unwrap().next().await.unwrap().unwrap();
        let expected = json!({"version":2,"real":0,"is_repack":false});
        assert_eq!(
            serde_json::from_str::<Value>(&row.get::<String>(0).unwrap()).unwrap(),
            expected
        );
        assert_eq!(
            serde_json::from_str::<Value>(&row.get::<String>(2).unwrap()).unwrap(),
            expected
        );
        let frozen = row.get::<String>(1).unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(&frozen).unwrap()["revision_binding"]["effective"],
            expected
        );
        // Row owns a live statement/connection; release it before the replay writes.
        drop(row);
        let (code, result) = naming_process(&ctx, &receipt).await;
        assert_eq!(code, 202, "{result}");
        let replay=c.query("SELECT provenance_json,(SELECT count(*) FROM import_history WHERE operation_id=i.operation_id) FROM rss_candidate_imports i WHERE candidate_id=?",[receipt.as_str().unwrap()]).await.unwrap().next().await.unwrap().unwrap();
        assert_eq!(replay.get::<String>(0).unwrap(), frozen);
        assert_eq!(replay.get::<i64>(1).unwrap(), 1);
        drop(replay);
        ctx.shutdown().await;
    }
}

async fn legacy_receipt_requires_observed_revision_http() {
    for movie in [false, true] {
        let ctx = naming_ctx(movie, "standard", None).await;
        let receipt = naming_grab_and_complete(&ctx).await;
        let c = ctx.db.connect().await.unwrap();
        // Scratch-only historical receipt: old immutable evidence had no revision
        // observation. Restore the exact triggers before invoking any application path.
        let tx = c.transaction().await.unwrap();
        let mut triggers = Vec::new();
        for name in ["rss_comparison_facts_update", "rss_candidate_transition"] {
            let sql: String = tx
                .query("SELECT sql FROM sqlite_master WHERE name=?", [name])
                .await
                .unwrap()
                .next()
                .await
                .unwrap()
                .unwrap()
                .get(0)
                .unwrap();
            tx.execute_batch(&format!("DROP TRIGGER {name}"))
                .await
                .unwrap();
            triggers.push(sql);
        }
        tx.execute("UPDATE rss_candidates SET comparison_facts_json=json_remove(comparison_facts_json,'$.revision') WHERE id=?",[receipt.as_str().unwrap()]).await.unwrap();
        for sql in triggers {
            tx.execute_batch(&sql).await.unwrap();
        }
        tx.commit().await.unwrap();
        let frozen: String = c
            .query(
                "SELECT comparison_facts_json FROM rss_candidates WHERE id=?",
                [receipt.as_str().unwrap()],
            )
            .await
            .unwrap()
            .next()
            .await
            .unwrap()
            .unwrap()
            .get(0)
            .unwrap();
        let baseline = if movie {
            "Harbor.2020.1080p.WEB-DL"
        } else {
            "Harbor.S01E01.1080p.WEB-DL"
        };
        let original = ctx.source.join(format!("{baseline}.mkv"));
        let (code, result) = naming_process(&ctx, &receipt).await;
        assert_eq!(code, 202, "{result}");
        let route = format!("/api/v1/download-processing/{}", receipt.as_str().unwrap());
        let blocked = wait_status(&ctx.base, &route, "blocked").await;
        assert_eq!(blocked["error_code"], "quality_rejected", "{blocked}");
        // The real fixture also advertises a sample. Its rejection is left out next to a file that
        // only the profile refuses, because it would hide the choice to import that one anyway.
        // A quality refusal without an import clears the admission marker (#463).
        assert_eq!(blocked["reasons"], json!(["revision_unknown"]), "{blocked}");
        assert_eq!(std::fs::read(&original).unwrap(), vec![1u8; 1048576]);
        assert!(
            c.query(
                "SELECT 1 FROM rss_candidate_imports WHERE candidate_id=?",
                [receipt.as_str().unwrap()]
            )
            .await
            .unwrap()
            .next()
            .await
            .unwrap()
            .is_none()
        );
        // A retry alone cannot add provenance. Supply a separately observed marked
        // filename; keep the old immutable receipt and original bytes unchanged.
        let marked = format!("{baseline}.RERIP2");
        let observed = ctx.source.join(format!("{marked}.mkv"));
        std::fs::copy(&original, &observed).unwrap();
        *ctx.state.release_override.lock().unwrap() = Some(marked.clone());
        let (code, result) = naming_process(&ctx, &receipt).await;
        assert_eq!(code, 202, "{result}");
        let imported = wait_status(&ctx.base, &route, "imported").await;
        assert_eq!(imported["import_phase"], "complete");
        assert_eq!(std::fs::read(&original).unwrap(), vec![1u8; 1048576]);
        assert_eq!(std::fs::read(&observed).unwrap(), vec![1u8; 1048576]);
        let row=c.query("SELECT r.comparison_facts_json,i.revision_json,i.provenance_json FROM rss_candidates r JOIN rss_candidate_imports i ON i.candidate_id=r.id WHERE r.id=?",[receipt.as_str().unwrap()]).await.unwrap().next().await.unwrap().unwrap();
        assert_eq!(row.get::<String>(0).unwrap(), frozen);
        assert_eq!(
            serde_json::from_str::<Value>(&row.get::<String>(1).unwrap()).unwrap(),
            json!({"version":3,"real":0,"is_repack":true})
        );
        let provenance: Value = serde_json::from_str(&row.get::<String>(2).unwrap()).unwrap();
        assert!(provenance["revision_binding"]["release"].is_null());
        assert_eq!(
            provenance["revision_binding"]["filename"]["explicit_marker"],
            true
        );
        drop(row);
        ctx.shutdown().await;
    }
}

async fn cdh_master(base: &str, media: &str, enabled: bool) {
    let path = format!("/api/v1/{media}/completed-download-handling");
    let (code, old) = request(base, "GET", &path, Value::Null).await;
    assert_eq!(code, 200, "{old}");
    let (code, value) = request(
        base,
        "PUT",
        &path,
        json!({"revision":old["revision"],"enabled":enabled}),
    )
    .await;
    assert_eq!(code, 200, "{value}");
}
async fn cdh_refresh(ctx: &Ctx, revision: &Value, media: &str) {
    let (code, value) = request(&ctx.base,"POST","/api/v1/commands",json!({"name":"refresh_downloads","target":{"provider_id":ctx.download["id"],"media_type":media},"provider_revision":revision,"priority":"normal"})).await;
    assert_eq!(code, 202, "{value}");
    wait_status(
        &ctx.base,
        &format!("/api/v1/commands/{}", value["id"].as_str().unwrap()),
        "succeeded",
    )
    .await;
}
// Reuse the serial import lease and actual RSS producer: a settings transition may
// admit an existing receipt, also one from before an edit of the client, without rewriting it.
async fn cdh_master_and_receipt_revision_http() {
    for movie in [false, true] {
        for (stale, tag_only) in [(false, false), (true, false), (false, true)] {
            let ctx = naming_ctx(movie, "standard", None).await;
            let media = if movie { "movies" } else { "tv" };
            cdh_master(&ctx.base, media, false).await;
            let receipt = naming_grab_and_complete(&ctx).await;
            cdh_refresh(&ctx, &ctx.download["revision"], media).await;
            let c = ctx.db.connect().await.unwrap();
            let unlinked = async || {
                for table in ["download_processing", "rss_candidate_imports"] {
                    let column = "candidate_id";
                    let n = c
                        .query(
                            &format!("SELECT count(*) FROM {table} WHERE {column}=?"),
                            [receipt.as_str().unwrap()],
                        )
                        .await
                        .unwrap()
                        .next()
                        .await
                        .unwrap()
                        .unwrap()
                        .get::<i64>(0)
                        .unwrap();
                    assert_eq!(
                        n, 0,
                        "master-off/stale receipt cannot acquire ownership: {table}"
                    );
                }
            };
            unlinked().await;
            let (code, value) = naming_process(&ctx, &receipt).await;
            assert_eq!(code, 409, "{value}");
            let mut revision = ctx.download["revision"].clone();
            if tag_only {
                // A settings revision still advances. The completed job must import from the
                // original immutable receipt when only the client eligibility tags changed.
                c.execute(
                    "INSERT INTO tags(id,media_type,label) VALUES(991,?,'client')",
                    [media],
                )
                .await
                .unwrap();
                let (status,result)=request(&ctx.base,"PUT","/api/v1/providers/bulk",json!({
                    "media_type":media,"kind":"download_client","items":[{"id":ctx.download["id"],"revision":revision}],
                    "changes":{"tags":{"mode":"add","ids":[991]}}
                })).await;
                assert_eq!(status, 200, "{result}");
                revision = result["items"][0]["revision"].clone();
            }
            if stale {
                let path = format!("/api/v1/providers/{}", ctx.download["id"].as_str().unwrap());
                let mut input = ctx.download.clone();
                // Provider responses carry additional read-only fields; send only the write DTO.
                input = json!({"name":"renamed client","enabled":true,"priority":1,"revision":input["revision"],"settings":input["settings"]});
                let (code, value) = request(&ctx.base, "PUT", &path, input).await;
                assert_eq!(code, 200, "{value}");
                revision = value["revision"].clone();
            }
            cdh_master(&ctx.base, media, true).await;
            cdh_refresh(&ctx, &revision, media).await;
            // An edit of the client starts a revision, but the download is still the same (#384).
            // The receipt keeps the revision that submitted it.
            let path = format!("/api/v1/download-processing/{}", receipt.as_str().unwrap());
            let imported = wait_status(&ctx.base, &path, "imported").await;
            assert!(!imported["operation_id"].is_null(), "{imported}");
            let submitted = c
                .query(
                    "SELECT client_revision FROM rss_candidates WHERE id=?",
                    [receipt.as_str().unwrap()],
                )
                .await
                .unwrap()
                .next()
                .await
                .unwrap()
                .unwrap()
                .get::<i64>(0)
                .unwrap();
            assert_eq!(submitted, ctx.download["revision"].as_i64().unwrap());
            assert_eq!(
                std::fs::read_dir(&ctx.source).unwrap().count(),
                1,
                "original source remains intact"
            );
            ctx.shutdown().await;
        }
    }
}

/// 4.3: Tracked downloaded-scan & completed-download receipt validation (`scan_receipt`):
/// - Accepts version 2 multi-episode pack receipts emitted by RSS and imports all member episodes.
/// - Remains backward-compatible with legacy version 1 multi-episode receipts.
/// - Rejects invalid/tampered version 2 receipts (cross-series / mismatched episode_ids) cleanly.
#[tokio::test]
async fn downloaded_scan_accepts_v2_and_legacy_v1_multi_episode_receipts_and_rejects_tampered_v2() {
    let ctx = naming_ctx(false, "standard", Some("Harbor.S01E01E02.1080p.WEB-DL")).await;
    let c = ctx.db.connect().await.unwrap();
    c.execute_batch(
        "INSERT INTO episodes(id,series_id,season,number,title,runtime,air_date_utc)
         VALUES(2,1,1,2,'Second',45,'2020-01-08 00:00:00');",
    )
    .await
    .unwrap();

    // 1. Real RSS grab of double-episode release emits version 2 SubmissionIdentity.
    let receipt = naming_grab_and_complete(&ctx).await;
    let receipt_id = receipt.as_str().unwrap();
    let stored_identity: String = c
        .query(
            "SELECT submission_identity_json FROM rss_candidates WHERE id=?",
            [receipt_id],
        )
        .await
        .unwrap()
        .next()
        .await
        .unwrap()
        .unwrap()
        .get(0)
        .unwrap();
    let parsed_identity: Value = serde_json::from_str(&stored_identity).unwrap();
    assert_eq!(parsed_identity["version"], 2, "{parsed_identity}");
    assert_eq!(parsed_identity["series_id"], 1, "{parsed_identity}");
    assert_eq!(
        parsed_identity["episode_ids"],
        json!([1, 2]),
        "{parsed_identity}"
    );

    // Tracked downloaded-scan accepts the v2 receipt and imports BOTH episodes!
    let mut media_bytes = Vec::new();
    media_bytes.extend_from_slice(b"RIFF");
    media_bytes.extend_from_slice(&16036u32.to_le_bytes());
    media_bytes.extend_from_slice(b"WAVEfmt ");
    media_bytes.extend_from_slice(&16u32.to_le_bytes());
    media_bytes.extend_from_slice(&1u16.to_le_bytes());
    media_bytes.extend_from_slice(&1u16.to_le_bytes());
    media_bytes.extend_from_slice(&8000u32.to_le_bytes());
    media_bytes.extend_from_slice(&16000u32.to_le_bytes());
    media_bytes.extend_from_slice(&2u16.to_le_bytes());
    media_bytes.extend_from_slice(&16u16.to_le_bytes());
    media_bytes.extend_from_slice(b"data");
    media_bytes.extend_from_slice(&16000u32.to_le_bytes());
    media_bytes.resize(20140, 1);

    let scan_v2_dir = ctx.scratch.0.join("scan-v2/Harbor.S01E01E02.1080p.WEB-DL");
    std::fs::create_dir_all(&scan_v2_dir).unwrap();
    std::fs::write(
        scan_v2_dir.join("Harbor.S01E01E02.1080p.WEB-DL.flv"),
        &media_bytes,
    )
    .unwrap();

    let scan_v2 = uuid::Uuid::new_v4();
    let (code, body) = request(
        &ctx.base,
        "POST",
        "/api/v1/tv/downloaded-scan-commands",
        json!({
            "id": scan_v2,
            "path": scan_v2_dir,
            "mode": "copy",
            "priority": "normal",
            "tracked": {
                "provider_id": ctx.download["id"],
                "remote_id": TV
            }
        }),
    )
    .await;
    assert_eq!(code, 202, "{body}");
    let settled_v2 = wait_status(
        &ctx.base,
        &format!("/api/v1/tv/downloaded-scan-commands/{scan_v2}"),
        "succeeded",
    )
    .await;
    assert_eq!(settled_v2["phase"], "settled", "{settled_v2}");
    let (_, v2_children) = request(
        &ctx.base,
        "GET",
        &format!("/api/v1/tv/downloaded-scan-commands/{scan_v2}/children?limit=10"),
        Value::Null,
    )
    .await;
    let linked: i64 = c
        .query(
            "SELECT count(*) FROM episodes WHERE id IN (1,2) AND episode_file_id IS NOT NULL",
            (),
        )
        .await
        .unwrap()
        .next()
        .await
        .unwrap()
        .unwrap()
        .get(0)
        .unwrap();
    assert_eq!(
        linked, 2,
        "v2 multi-episode pack must link both episodes; settled={settled_v2} children={v2_children}"
    );
    ctx.shutdown().await;

    // 2. Legacy v1 multi-episode receipt (pre-0284 format) remains backward-compatible with scan_receipt!
    let ctx_v1 = naming_ctx(false, "standard", Some("Harbor.S01E01E02.1080p.WEB-DL")).await;
    let c1 = ctx_v1.db.connect().await.unwrap();
    c1.execute_batch(
        "INSERT INTO episodes(id,series_id,season,number,title,runtime,air_date_utc)
         VALUES(2,1,1,2,'Second',45,'2020-01-08 00:00:00');",
    )
    .await
    .unwrap();
    let fp = "a".repeat(64);
    let legacy_hash = "5".repeat(40);
    let legacy_cmd = uuid::Uuid::new_v4().to_string();
    let legacy_cand = uuid::Uuid::new_v4().to_string();
    let legacy_v1_identity = json!({
        "version": 1,
        "target": {"media_type": "episode", "id": 1},
        "hashes": [legacy_hash],
        "settings_fingerprint": fp,
        "payload_sha256": fp
    })
    .to_string();
    c1.execute(
        "INSERT INTO rss_commands(id,name,media_type,indexer_id,indexer_revision,client_id,client_revision,next_attempt_at,created_at)
         VALUES(?1,'rss_sync','tv',?2,?3,?4,?5,10,10)",
        libsql::params![
            legacy_cmd.as_str(),
            ctx_v1.indexer["id"].as_str().unwrap(),
            ctx_v1.indexer["revision"].as_i64().unwrap(),
            ctx_v1.download["id"].as_str().unwrap(),
            ctx_v1.download["revision"].as_i64().unwrap(),
        ],
    )
    .await
    .unwrap();
    c1.execute(
        "INSERT INTO rss_candidates(id,command_id,media_type,indexer_id,indexer_revision,client_id,client_revision,fingerprint,title,private_payload,series_id,status,decision_reasons_json,created_at,updated_at)
         VALUES(?1,?2,'tv',?3,?4,?5,?6,?7,'Harbor.S01E01E02.1080p.WEB-DL',zeroblob(32),1,'pending','[]',10,10)",
        libsql::params![
            legacy_cand.as_str(),
            legacy_cmd.as_str(),
            ctx_v1.indexer["id"].as_str().unwrap(),
            ctx_v1.indexer["revision"].as_i64().unwrap(),
            ctx_v1.download["id"].as_str().unwrap(),
            ctx_v1.download["revision"].as_i64().unwrap(),
            fp.as_str(),
        ],
    )
    .await
    .unwrap();
    c1.execute_batch(&format!(
        "INSERT INTO rss_candidate_episodes(candidate_id,series_id,episode_id)
         VALUES('{legacy_cand}',1,1),('{legacy_cand}',1,2);"
    ))
    .await
    .unwrap();
    c1.execute(
        "UPDATE rss_candidates SET status='prepared',submission_identity_json=?1,updated_at=11 WHERE id=?2",
        libsql::params![legacy_v1_identity.as_str(), legacy_cand.as_str()],
    )
    .await
    .unwrap();
    c1.execute(
        "INSERT INTO rss_hash_claims(client_id,hash,candidate_id) VALUES(?1,?2,?3)",
        libsql::params![
            ctx_v1.download["id"].as_str().unwrap(),
            legacy_hash.as_str(),
            legacy_cand.as_str()
        ],
    )
    .await
    .unwrap();
    c1.execute(
        "UPDATE rss_candidates SET status='submitting',private_payload=NULL,updated_at=12 WHERE id=?1",
        libsql::params![legacy_cand.as_str()],
    )
    .await
    .unwrap();
    c1.execute(
        "UPDATE rss_candidates SET status='observed',observed_hash=?1,updated_at=13 WHERE id=?2",
        libsql::params![legacy_hash.as_str(), legacy_cand.as_str()],
    )
    .await
    .unwrap();
    let scan_v1_dir = ctx_v1
        .scratch
        .0
        .join("scan-v1/Harbor.S01E01E02.1080p.WEB-DL");
    std::fs::create_dir_all(&scan_v1_dir).unwrap();
    std::fs::write(
        scan_v1_dir.join("Harbor.S01E01E02.1080p.WEB-DL.flv"),
        &media_bytes,
    )
    .unwrap();
    let scan_v1 = uuid::Uuid::new_v4();
    let (code, body) = request(
        &ctx_v1.base,
        "POST",
        "/api/v1/tv/downloaded-scan-commands",
        json!({
            "id": scan_v1,
            "path": scan_v1_dir,
            "mode": "copy",
            "priority": "normal",
            "tracked": {
                "provider_id": ctx_v1.download["id"],
                "remote_id": legacy_hash
            }
        }),
    )
    .await;
    assert_eq!(code, 202, "{body}");
    let settled_v1 = wait_status(
        &ctx_v1.base,
        &format!("/api/v1/tv/downloaded-scan-commands/{scan_v1}"),
        "succeeded",
    )
    .await;
    assert_eq!(settled_v1["phase"], "settled", "{settled_v1}");
    let (_, v1_children) = request(
        &ctx_v1.base,
        "GET",
        &format!("/api/v1/tv/downloaded-scan-commands/{scan_v1}/children?limit=10"),
        Value::Null,
    )
    .await;
    let linked_v1: i64 = c1
        .query(
            "SELECT count(*) FROM episodes WHERE id IN (1,2) AND episode_file_id IS NOT NULL",
            (),
        )
        .await
        .unwrap()
        .next()
        .await
        .unwrap()
        .unwrap()
        .get(0)
        .unwrap();
    assert_eq!(
        linked_v1, 2,
        "legacy v1 multi-episode receipt must remain compatible; settled={settled_v1} children={v1_children}"
    );

    // 3. Tampered v2 receipt (cross-series / mismatched episode_ids) is rejected by BOTH DB trigger AND scan_receipt!
    let bad_hash = "6".repeat(40);
    let bad_cmd = uuid::Uuid::new_v4().to_string();
    let bad_cand = uuid::Uuid::new_v4().to_string();
    let valid_v2_identity = json!({
        "version": 2,
        "target": {"media_type": "episode", "id": 1},
        "series_id": 1,
        "episode_ids": [1, 2],
        "hashes": [bad_hash],
        "settings_fingerprint": fp,
        "payload_sha256": fp
    })
    .to_string();
    let bad_v2_identity = json!({
        "version": 2,
        "target": {"media_type": "episode", "id": 1},
        "series_id": 999,
        "episode_ids": [1, 2],
        "hashes": [bad_hash],
        "settings_fingerprint": fp,
        "payload_sha256": fp
    })
    .to_string();
    c1.execute(
        "INSERT INTO rss_commands(id,name,media_type,indexer_id,indexer_revision,client_id,client_revision,next_attempt_at,created_at)
         VALUES(?1,'rss_sync','tv',?2,?3,?4,?5,10,10)",
        libsql::params![
            bad_cmd.as_str(),
            ctx_v1.indexer["id"].as_str().unwrap(),
            ctx_v1.indexer["revision"].as_i64().unwrap(),
            ctx_v1.download["id"].as_str().unwrap(),
            ctx_v1.download["revision"].as_i64().unwrap(),
        ],
    )
    .await
    .unwrap();
    c1.execute(
        "INSERT INTO rss_candidates(id,command_id,media_type,indexer_id,indexer_revision,client_id,client_revision,fingerprint,title,private_payload,series_id,status,decision_reasons_json,created_at,updated_at)
         VALUES(?1,?2,'tv',?3,?4,?5,?6,?7,'Harbor.S01E01E02.1080p.WEB-DL',zeroblob(32),1,'pending','[]',10,10)",
        libsql::params![
            bad_cand.as_str(),
            bad_cmd.as_str(),
            ctx_v1.indexer["id"].as_str().unwrap(),
            ctx_v1.indexer["revision"].as_i64().unwrap(),
            ctx_v1.download["id"].as_str().unwrap(),
            ctx_v1.download["revision"].as_i64().unwrap(),
            "b".repeat(64),
        ],
    )
    .await
    .unwrap();
    c1.execute_batch(&format!(
        "INSERT INTO rss_candidate_episodes(candidate_id,series_id,episode_id)
         VALUES('{bad_cand}',1,1),('{bad_cand}',1,2);"
    ))
    .await
    .unwrap();
    // First prove the DB trigger rejects the cross-series v2 identity.
    assert!(
        c1.execute(
            "UPDATE rss_candidates SET status='prepared',submission_identity_json=?1,updated_at=11 WHERE id=?2",
            libsql::params![bad_v2_identity.as_str(), bad_cand.as_str()],
        )
        .await
        .is_err(),
        "DB trigger must reject cross-series v2 identity"
    );
    // Admit legitimately, then simulate an out-of-band DB corruption to prove scan_receipt also rejects it!
    c1.execute(
        "UPDATE rss_candidates SET status='prepared',submission_identity_json=?1,updated_at=11 WHERE id=?2",
        libsql::params![valid_v2_identity.as_str(), bad_cand.as_str()],
    )
    .await
    .unwrap();
    c1.execute(
        "INSERT INTO rss_hash_claims(client_id,hash,candidate_id) VALUES(?1,?2,?3)",
        libsql::params![
            ctx_v1.download["id"].as_str().unwrap(),
            bad_hash.as_str(),
            bad_cand.as_str()
        ],
    )
    .await
    .unwrap();
    c1.execute(
        "UPDATE rss_candidates SET status='submitting',private_payload=NULL,updated_at=12 WHERE id=?1",
        libsql::params![bad_cand.as_str()],
    )
    .await
    .unwrap();
    c1.execute(
        "UPDATE rss_candidates SET status='observed',observed_hash=?1,updated_at=13 WHERE id=?2",
        libsql::params![bad_hash.as_str(), bad_cand.as_str()],
    )
    .await
    .unwrap();
    c1.execute_batch("DROP TRIGGER rss_candidate_transition; DROP TRIGGER rss_identity_closed;")
        .await
        .unwrap();
    c1.execute(
        "UPDATE rss_candidates SET submission_identity_json=?1 WHERE id=?2",
        libsql::params![bad_v2_identity.as_str(), bad_cand.as_str()],
    )
    .await
    .unwrap();
    // The v1 source would short-circuit as already_imported before receipt validation.
    let bad_source = ctx_v1.scratch.0.join("Harbor.S01E01E02.1080p.WEB-DL.flv");
    media_bytes.push(1);
    std::fs::write(&bad_source, media_bytes).unwrap();
    let scan_bad = uuid::Uuid::new_v4();
    let (code, body) = request(
        &ctx_v1.base,
        "POST",
        "/api/v1/tv/downloaded-scan-commands",
        json!({
            "id": scan_bad,
            "path": bad_source,
            "mode": "copy",
            "priority": "normal",
            "tracked": {
                "provider_id": ctx_v1.download["id"],
                "remote_id": bad_hash
            }
        }),
    )
    .await;
    assert_eq!(code, 202, "{body}");
    let failed_bad = wait_status(
        &ctx_v1.base,
        &format!("/api/v1/tv/downloaded-scan-commands/{scan_bad}"),
        "failed",
    )
    .await;
    assert_eq!(
        // The command maps receipt-level evaluator refusals to one public error.
        failed_bad["error_code"],
        "scan_tracked_receipt_unavailable",
        "tampered v2 receipt must be rejected by scan_receipt: {failed_bad}"
    );
    ctx_v1.shutdown().await;
}
