// HTTP + worker end-to-end flow through an owned Newznab + SABnzbd mock on 127.0.0.1:0:
// release → grab → submit → queue/history refresh → completed handoff → import, for one TV
// episode and one movie that share native ID 1. No live services or real media are used.
use axum::{
    extract::{OriginalUri, State},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use hrrdarr::{commands, db::Database, providers};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU32, Ordering},
    },
    time::Duration,
};

const KEY: &str = "fedcba9876543210fedcba9876543210";
const FILE_BYTES: usize = 1_048_576;
const SAB_USER: &str = "PRIVATE_SAB_USER";
const SAB_PASSWORD: &str = "PRIVATE_SAB_PASSWORD";

include!("usenet_controls.rs");

struct Scratch(PathBuf);
impl Drop for Scratch {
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
#[derive(Default)]
struct Remote {
    origin: Mutex<String>,
    local_tv: AtomicBool,
    /// Local directory that the `/remote` SABnzbd root maps to, per category.
    local_roots: Mutex<HashMap<String, PathBuf>>,
    queue: Mutex<Vec<Value>>,
    history: Mutex<Vec<Value>>,
    adds: Mutex<Vec<HashMap<String, String>>>,
    removals: Mutex<Vec<String>>,
    lose_add_response: AtomicBool,
    pending_visibility: AtomicBool,
    next_id: AtomicU32,
    fail_original: AtomicBool,
    mixed_history: AtomicBool,
    recent_release: AtomicBool,
    /// Offer the whole season instead of its first episode.
    season_pack: AtomicBool,
}
fn caps() -> &'static str {
    r#"<caps><limits max="100" default="100"/><searching><search available="yes" supportedParams="q"/><tv-search available="yes" supportedParams="q,tvdbid,season,ep"/><movie-search available="yes" supportedParams="q,tmdbid"/></searching><categories><category id="5000"><subcat id="5030"/></category><category id="2000"><subcat id="2030"/></category></categories></caps>"#
}
fn title(tv: bool) -> &'static str {
    if tv {
        "Harbor.S01E01.1080p.WEB-DL"
    } else {
        "Harbor.2020.1080p.WEB-DL"
    }
}
/// The release that the feed offers, whose name the client's job then carries.
fn offered(s: &Remote, tv: bool) -> &'static str {
    if tv && s.season_pack.load(Ordering::SeqCst) {
        "Harbor.S01.1080p.WEB-DL"
    } else {
        title(tv)
    }
}
fn matches(slot: &Value, q: &HashMap<String, String>, category_key: &str, name_key: &str) -> bool {
    q.get("cat").is_none_or(|c| {
        slot[category_key]
            .as_str()
            .is_some_and(|v| v.eq_ignore_ascii_case(c))
    }) && q.get("search").is_none_or(|s| {
        slot[name_key]
            .as_str()
            .is_some_and(|n| n.to_lowercase().contains(&s.to_lowercase()))
    }) && q
        .get("nzo_ids")
        .is_none_or(|ids| ids.split(',').any(|id| slot["nzo_id"] == id))
}
fn sabnzbd(s: &Remote, q: &HashMap<String, String>) -> Response {
    let mode = q.get("mode").map(String::as_str).unwrap_or("");
    if mode == "version" {
        return axum::Json(json!({"version":"4.5.1"})).into_response();
    }
    if q.get("apikey").map(String::as_str) != Some(KEY)
        && !(q.get("ma_username").is_some_and(|v| v == SAB_USER)
            && q.get("ma_password").is_some_and(|v| v == SAB_PASSWORD))
    {
        return "error: API Key Incorrect\n".into_response();
    }
    match mode {
        "get_cats" => axum::Json(json!({"categories":["*","movies","tv"]})).into_response(),
        "get_config" => axum::Json(json!({"config":{"misc":{"complete_dir":"/remote","history_retention_option":"all","enable_tv_sorting":0,"enable_movie_sorting":0,"enable_date_sorting":0},"categories":[{"name":"*","dir":""},{"name":"tv","dir":"tv"},{"name":"movies","dir":"movies"}],"sorters":[]}})).into_response(),
        "queue" => {
            // A general scoped read (not a submission postcondition or marker lookup) finds the
            // job finished: SABnzbd moves it from the queue into history as Completed.
            if q.get("nzo_ids").is_none() && q.get("search").is_none() {
                let mut queue = s.queue.lock().unwrap();
                let category = q.get("cat").cloned().unwrap_or_default();
                let (done, kept): (Vec<_>, Vec<_>) = queue.drain(..).partition(|slot| slot["cat"] == category.as_str());
                *queue = kept;
                for slot in done {
                    let name = slot["filename"].as_str().unwrap();
                    let failed=s.fail_original.load(Ordering::SeqCst)&&!name.contains(".ALT");
                    let storage = if category=="tv" && s.local_tv.load(Ordering::SeqCst) {
                        s.local_roots.lock().unwrap()[&category].join(&category).join(name).display().to_string()
                    } else {format!("/remote/{category}/{name}")};
                    s.history.lock().unwrap().push(json!({"fail_message":"","loaded":false,"size":"1 MB","category":category,"pp":"D","retry":0,"script":"None","nzb_name":format!("{name}.nzb"),"download_time":1,"storage":storage,"status":if failed {"Failed"}else{"Completed"},"completed":1700000000,"nzo_id":slot["nzo_id"],"downloaded":FILE_BYTES,"report":"","password":"","path":"/incomplete/x","postproc_time":1,"name":name,"url":"","md5sum":"","archive":false,"bytes":FILE_BYTES,"url_info":"","stage_log":[]}));
                }
            }
            let slots: Vec<_> = s.queue.lock().unwrap().iter().filter(|v| matches(v, q, "cat", "filename")).cloned().collect();
            axum::Json(json!({"queue":{"status":"Downloading","paused":false,"noofslots":slots.len(),"slots":slots}})).into_response()
        }
        "history" if q.get("name").is_some_and(|v| v == "delete") => {
            let failed = s.history.lock().unwrap().iter().find(|job| job["nzo_id"] == q["value"]).unwrap()["status"] == "Failed";
            assert_eq!(q["del_files"], if failed { "1" } else { "0" });
            assert_eq!(q["archive"], if failed { "0" } else { "1" });
            s.removals.lock().unwrap().push(q["value"].clone());
            s.history.lock().unwrap().retain(|slot| slot["nzo_id"] != q["value"]);
            axum::Json(json!({"status":true})).into_response()
        }
        "history" => {
            let slots: Vec<_> = s.history.lock().unwrap().iter().filter(|v| matches(v, q, "category", "name")).cloned().collect();
            axum::Json(json!({"history":{"noofslots":slots.len(),"slots":slots}})).into_response()
        }
        "addurl" | "addfile" => {
            if mode == "addurl" {
                assert!(q["name"].contains("PRIVATE_RSS_LOCATOR"), "the release locator is passed through");
            } else {
                assert!(!q.contains_key("name") && !q.values().any(|v| v.contains("PRIVATE_RSS_LOCATOR")));
            }
            let category = q["cat"].clone();
            let name = q["nzbname"].clone();
            let (stem, _) = name.rsplit_once(".hrrdarr-").expect("job name carries the marker");
            // Replacement fixtures receive a distinct release group and GUID.
            let expected=offered(s, category == "tv");
            if s.fail_original.load(Ordering::SeqCst) && stem.ends_with(".ALT"){
                let expected = if s.mixed_history.load(Ordering::SeqCst) { expected.replace("Harbor","Beacon") } else { expected.into() };
                assert_eq!(stem,format!("{expected}.ALT"));
            }else{assert_eq!(stem,expected);}
            // The client "downloads" into its category folder, which the remote path mapping exposes locally.
            let folder = s.local_roots.lock().unwrap()[&category].join(&category).join(&name);
            std::fs::create_dir_all(&folder).unwrap();
            // The test that offers a pack writes its episodes.
            if stem != "Harbor.S01.1080p.WEB-DL" {
            std::fs::write(folder.join(format!("{stem}.mkv")), vec![if category == "tv" { 1 } else { 2 }; FILE_BYTES]).unwrap();
            }
            let nzo = format!("SABnzbd_nzo_{:06}", s.next_id.fetch_add(1, Ordering::SeqCst) + 1);
            s.queue.lock().unwrap().push(json!({"status":"Downloading","index":0,"password":"","avg_age":"1d","script":"None","mb":"1.00","mbleft":"0.50","mbmissing":"0.0","size":"1 MB","sizeleft":"0.5 MB","filename":name,"labels":[],"priority":"Normal","cat":category,"timeleft":"0:00:05","percentage":"50","nzo_id":nzo,"unpackopts":"3"}));
            s.adds.lock().unwrap().push(q.clone());
            if s.lose_add_response.load(Ordering::SeqCst) {
                return StatusCode::BAD_GATEWAY.into_response();
            }
            axum::Json(json!({"status":true,"nzo_ids":[nzo]})).into_response()
        }
        _ => axum::Json(json!({"status":false,"error":"unexpected mode"})).into_response(),
    }
}
async fn remote(
    State(s): State<Arc<Remote>>,
    OriginalUri(uri): OriginalUri,
    body: axum::body::Bytes,
) -> Response {
    let q: HashMap<String, String> =
        url::form_urlencoded::parse(uri.query().unwrap_or("").as_bytes())
            .into_owned()
            .collect();
    match uri.path() {
        "/shows/en/101" => axum::Json(json!({"tvdbId":101,"title":"Harbor","seasons":[{"seasonNumber":1}],"episodes":[{"tvdbId":501,"seasonNumber":1,"episodeNumber":1,"title":"Pilot","runtime":45,"airDate":"2020-01-01","airDateUtc":"2020-01-01T00:00:00Z","absoluteEpisodeNumber":1}]})).into_response(),
        "/movie/201" => axum::Json(json!({"tmdbId":201,"title":"Harbor","year":2020,"runtime":100,"digitalRelease":"2020-01-01T00:00:00Z"})).into_response(),
        "/shows/en/102" => axum::Json(json!({"tvdbId":102,"title":"Beacon","seasons":[{"seasonNumber":1}],"episodes":[{"tvdbId":502,"seasonNumber":1,"episodeNumber":1,"title":"Pilot","runtime":45,"airDate":"2020-01-01","airDateUtc":"2020-01-01T00:00:00Z","absoluteEpisodeNumber":1}]})).into_response(),
        "/movie/202" => axum::Json(json!({"tmdbId":202,"title":"Beacon","year":2020,"runtime":100,"digitalRelease":"2020-01-01T00:00:00Z"})).into_response(),
        "/getnzb/1.nzb"|"/getnzb/2.nzb"|"/getnzb/1-alt.nzb"|"/getnzb/2-alt.nzb"=>{
            // Both domains must retain the indexer locator on fetch. The multipart
            // assertion below independently guards against forwarding it to DSM.
            assert_eq!(q.get("apikey").map(String::as_str),Some("PRIVATE_RSS_LOCATOR"));
            "<nzb><file><segments><segment bytes='1' number='1'>sample@invalid</segment></segments></file></nzb>".into_response()
        }
        path if path.starts_with("/vortex/api/")=>vortex_request(&s,path,&q,&body),
        path if path.starts_with("/webapi/")=>dsm_request(&s,path,&body),
        "/sabnzbd/api" => {
            assert_eq!(q.get("output").map(String::as_str), Some("json"));
            assert!(!q.contains_key("ma_username") && !q.contains_key("ma_password"));
            let mut q = q;
            if q["mode"] == "addfile" {
                let raw = std::str::from_utf8(&body).unwrap();
                assert!(raw.contains("name=\"name\"; filename=\""));
                assert!(raw.contains("application/x-nzb"));
                assert!(raw.contains("<segment bytes='1' number='1'>sample@invalid</segment>"));
                assert!(!raw.contains("PRIVATE_RSS_LOCATOR"));
            } else if !body.is_empty() {
                q.extend(url::form_urlencoded::parse(&body).into_owned());
            }
            sabnzbd(&s, &q)
        }
        // Newznab endpoints are addressed at their configured base (here the origin root).
        "/" | "/api" => {
            if q.get("t").is_some_and(|t| t == "caps") {
                return caps().into_response();
            }
            let tv = q.get("cat").is_some_and(|v| v.contains("5030"));
            let (title, category, id) = (offered(&s, tv), if tv { 5030 } else { 2030 }, if tv { 1 } else { 2 });
            let link = format!("{}/getnzb/{id}.nzb?apikey=PRIVATE_RSS_LOCATOR", s.origin.lock().unwrap());
            let link = link.replace('&', "&amp;");
            let published = if s.recent_release.load(Ordering::SeqCst) {
                (chrono::Utc::now() - chrono::Duration::minutes(1)).to_rfc2822()
            } else {
                "Mon, 01 Jan 2024 12:00:00 +0000".to_owned()
            };
            let feed=format!(r#"<rss version="2.0" xmlns:newznab="http://www.newznab.com/DTD/2010/feeds/attributes/"><channel><item><title>{title}</title><guid isPermaLink="false">PRIVATE_RSS_GUID-{id}</guid><pubDate>{published}</pubDate><link>{link}</link><enclosure url="{link}" length="1073741824" type="application/x-nzb"/><newznab:attr name="category" value="{category}"/><newznab:attr name="size" value="1073741824"/></item></channel></rss>"#);
            if s.fail_original.load(Ordering::SeqCst) && !s.history.lock().unwrap().is_empty() {
                let item=feed.split_once("<item>").unwrap().1.split_once("</item>").unwrap().0;
                // Separate the alternative from WEB-DL so it remains an eligible quality.
                let alt=item.replace(title,&format!("{title}.ALT")).replace("PRIVATE_RSS_GUID","PRIVATE_RSS_GUID-ALT").replace(".nzb?", "-alt.nzb?");
                let alt = if s.mixed_history.load(Ordering::SeqCst) { alt.replace("Harbor","Beacon") } else { alt };
                feed.replace("</channel>",&format!("<item>{alt}</item></channel>")).into_response()
            }else{feed.into_response()}
        }
        _ => (StatusCode::NOT_FOUND, "unexpected owned mock request").into_response(),
    }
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
        .timeout(Duration::from_secs(6))
        .build()
        .unwrap()
        .request(method.parse().unwrap(), format!("{base}{path}"))
        .header("content-type", "application/json")
        // Only V3 interactive search reads this: poll it instead of holding the request open.
        .header("prefer", "respond-async")
        .body(body.to_string())
        .send()
        .await
        .unwrap();
    let status = response.status().as_u16();
    let text = response.text().await.unwrap();
    for private in [
        "PRIVATE_RSS_GUID",
        "PRIVATE_RSS_LOCATOR",
        KEY,
        SAB_USER,
        SAB_PASSWORD,
    ] {
        assert!(
            !text.contains(private),
            "{private} cannot enter API responses: {method} {path}: {text}"
        );
    }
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
struct App {
    _scratch: Scratch,
    db: Arc<Database>,
    base: String,
    state: Arc<Remote>,
    client: providers::RefreshClient,
    metadata: Arc<hrrdarr::metadata::MetadataClient>,
    indexer: Value,
    sab: Value,
    qbit: Value,
    roots: Vec<PathBuf>,
    _servers: (Server, Server),
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum UsenetFixture {
    Sab,
    Dsm,
    Vortex,
}
async fn usenet_app(label: &str, variant: UsenetFixture) -> App {
    let scratch =
        Scratch(std::env::temp_dir().join(format!("hrrdarr-sab-{label}-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir(&scratch.0).unwrap();
    let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
    let state = Arc::new(Remote::default());
    let (origin, upstream) = serve(
        axum::Router::new()
            .fallback(remote)
            .with_state(state.clone()),
    )
    .await;
    *state.origin.lock().unwrap() = origin.clone();
    let metadata = Arc::new(
        hrrdarr::metadata::MetadataClient::with_origins(
            &format!("{origin}/"),
            &format!("{origin}/"),
        )
        .unwrap(),
    );
    let key = Arc::new(providers::CredentialKey::from_hex(&"22".repeat(32)).unwrap());
    let (router, client) = providers::router_with_refresh(db.clone(), Some(key));
    let router = router
        .merge(commands::router(db.clone()))
        .merge(hrrdarr::search::router(db.clone(), client.clone()))
        .merge(hrrdarr::library::router(db.clone()))
        .merge(hrrdarr::episodes::router(db.clone()))
        .merge(hrrdarr::media_files::router(db.clone()))
        .merge(hrrdarr::library::metadata_router(
            db.clone(),
            metadata.clone(),
        ))
        .merge(hrrdarr::remote_paths::router(db.clone()))
        .merge(hrrdarr::history::router(db.clone()));
    let (base, api) = serve(router).await;
    let c = db.connect().await.unwrap();
    // Profiles are configuration fixtures; targets, receipts, imports and history use real producers.
    c.execute_batch("UPDATE quality_definitions SET min_size=0; INSERT INTO quality_profiles VALUES(1,'tv','HD'),(2,'movies','HD'); INSERT INTO quality_profile_items(profile_id,media_type,quality_id,position,allowed)VALUES(1,'tv',3,0,1),(2,'movies',3,0,1),(1,'tv',7,1,1),(2,'movies',7,1,1); INSERT INTO quality_profile_policies(profile_id,media_type,upgrade_allowed,cutoff_quality_id,min_format_score,cutoff_format_score,min_upgrade_format_score,language_id)VALUES(1,'tv',1,7,0,0,1,NULL),(2,'movies',1,7,0,0,1,-1); INSERT INTO release_delay_policies VALUES('tv',0,0,0),('movies',0,0,0);").await.unwrap();
    let mut created = Vec::new();
    for (settings, credentials) in [
        (
            json!({"implementation":"newznab","endpoint":origin,"tv":{"categories":[5030],"anime_categories":[]},"movies":{"categories":[2030]}}),
            Value::Null,
        ),
        // Distinct per-domain categories and priorities on one shared client.
        if variant == UsenetFixture::Vortex {
            (
                json!({"implementation":"nzbvortex","endpoint":format!("{origin}/vortex"),"tv":{"category":"tv","recent_priority":"high","older_priority":"low"},"movies":{"category":"movies","recent_priority":"high","older_priority":"normal"}}),
                json!({"kind":"api_key","api_key":KEY}),
            )
        } else if variant == UsenetFixture::Dsm {
            (
                json!({"implementation":"usenetdownloadstation","endpoint":origin,"tv":{"category":"tv","directory":"/remote/tv"},"movies":{"category":"movies","directory":"remote/movies"}}),
                json!({"kind":"username_password","username":"fixture","password":"owned-secret"}),
            )
        } else {
            (
                json!({"implementation":"sabnzbd","endpoint":format!("{origin}/sabnzbd"),"tv":{"category":"tv","recent_priority":"high","older_priority":"low"},"movies":{"category":"movies","recent_priority":"force","older_priority":"normal"}}),
                json!({"kind":"api_key","api_key":KEY}),
            )
        },
        (
            json!({"implementation":"qbittorrent","endpoint":origin,"tv":{"category":"tv","imported_category":null,"recent_priority":0,"older_priority":0},"movies":{"category":"movies","imported_category":null,"recent_priority":0,"older_priority":0}}),
            Value::Null,
        ),
    ] {
        let mut body = json!({"name":format!("owned {}",uuid::Uuid::new_v4()),"enabled":true,"priority":1,"settings":settings});
        if !credentials.is_null() {
            body["credentials"] = credentials;
        }
        let (code, value) = request(&base, "POST", "/api/v1/providers", body).await;
        assert_eq!(code, 201, "{value}");
        created.push(value);
    }
    let mut roots = Vec::new();
    for (media, profile) in [("tv", 1), ("movies", 2)] {
        let root = scratch.0.join(media);
        let source = scratch.0.join(format!("source-{media}"));
        std::fs::create_dir(&root).unwrap();
        std::fs::create_dir(&source).unwrap();
        state
            .local_roots
            .lock()
            .unwrap()
            .insert(media.into(), source.clone());
        let (route, input) = if media == "tv" {
            (
                "/api/v1/tv/series/lookup",
                json!({"tvdb_id":101,"path":root,"settings":{"quality_profile_id":profile,"series_type":"standard","use_scene_numbering":false,"monitored":true}}),
            )
        } else {
            (
                "/api/v1/movies/lookup",
                json!({"tmdb_id":201,"path":root,"settings":{"quality_profile_id":profile,"minimum_availability":"released","monitored":true}}),
            )
        };
        let (code, v) = request(&base, "POST", route, input).await;
        assert_eq!(code, 201, "{v}");
        assert_eq!(v["id"], 1, "colliding native IDs must retain typed targets");
        let (code, v) = request(
            &base,
            "POST",
            &format!("/api/v1/{media}/remote-path-mappings"),
            json!({"host":"127.0.0.1","remote_path":"/remote","local_path":source}),
        )
        .await;
        assert_eq!(code, 201, "{v}");
        roots.push(root);
    }
    let sab = created.remove(1);
    let qbit = created.remove(1);
    App {
        _scratch: scratch,
        db,
        base,
        state,
        client,
        metadata,
        indexer: created.remove(0),
        sab,
        qbit,
        roots,
        _servers: (upstream, api),
    }
}
fn target(indexer: &Value, client: &Value, media: &str) -> Value {
    json!({"media_type":media,"indexer_id":indexer["id"],"indexer_revision":indexer["revision"],"client_id":client["id"],"client_revision":client["revision"]})
}
async fn enqueue(base: &str, target: Value) -> (u16, Value) {
    request(
        base,
        "POST",
        "/api/v1/rss/commands",
        json!({"target":target,"priority":"high"}),
    )
    .await
}
async fn wait_command(base: &str, id: &Value, status: &str) -> Value {
    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            let (code, v) = request(
                base,
                "GET",
                &format!("/api/v1/rss/commands/{}", id.as_str().unwrap()),
                Value::Null,
            )
            .await;
            assert_eq!(code, 200, "{v}");
            if v["status"] == status {
                return v;
            }
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
    })
    .await
    .expect("rss command deadline")
}
async fn count(db: &Database, sql: &str) -> i64 {
    let c = db.connect().await.unwrap();
    c.query(sql, ())
        .await
        .unwrap()
        .next()
        .await
        .unwrap()
        .unwrap()
        .get::<i64>(0)
        .unwrap()
}

async fn usenet_flow(client: UsenetFixture) {
    let mut app = usenet_app("flow", client).await;
    if client == UsenetFixture::Sab {
        // Exercise one direct loopback path alongside a mapped movie path on the same client.
        app.state.local_tv.store(true, Ordering::SeqCst);
        app.db
            .connect()
            .await
            .unwrap()
            .execute("DELETE FROM remote_path_mappings WHERE media_type='tv'", ())
            .await
            .unwrap();
        enable_upload(&mut app).await;
    }
    let base = &app.base.clone();
    // The SABnzbd connection test validates key, version and both domain categories.
    let (code, tested) = request(
        base,
        "POST",
        &format!("/api/v1/providers/{}/test", app.sab["id"].as_str().unwrap()),
        Value::Null,
    )
    .await;
    assert_eq!(code, 200, "{tested}");
    if client == UsenetFixture::Vortex {
        assert_eq!(tested["result"]["nzbvortex_version"], "3.4.1");
        assert_eq!(tested["result"]["api_level"], "2.3");
    } else if client == UsenetFixture::Dsm {
        assert_eq!(tested["result"]["client_version"], "DSM owned v1");
    } else {
        assert_eq!(tested["result"]["sabnzbd_version"], "4.5.1");
    }
    assert_eq!(tested["result"]["domains"], json!(["tv", "movies"]));

    // A Newznab release can never be sent to a torrent client: explicit choices are rejected visibly.
    for media in ["tv", "movies"] {
        let (code, v) = enqueue(base, target(&app.indexer, &app.qbit, media)).await;
        assert_eq!(
            (code, v["error"]["code"].as_str()),
            (409, Some("protocol_mismatch")),
            "{v}"
        );
    }
    let (code, v) = request(base, "POST", "/api/v1/search/commands", json!({"request_id":uuid::Uuid::new_v4(),"mode":"automatic","target":{"media_type":"movie","id":1},"indexer_id":app.indexer["id"],"indexer_revision":app.indexer["revision"],"client_id":app.qbit["id"],"client_revision":app.qbit["revision"],"priority":"high"})).await;
    assert_eq!(
        (code, v["error"]["code"].as_str()),
        (409, Some("protocol_mismatch")),
        "{v}"
    );
    // Bind both domains to the usenet client; cross-protocol preferences are covered below.
    let path = format!("/api/v1/providers/{}", app.indexer["id"].as_str().unwrap());
    let (code, indexer) = request(base, "GET", &path, Value::Null).await;
    assert_eq!(code, 200);
    let mut bound = json!({"revision":indexer["revision"],"name":indexer["name"],"enabled":true,"priority":1,"settings":indexer["settings"]});
    bound["settings"]["tv"]["download_client_id"] = app.sab["id"].clone();
    bound["settings"]["movies"]["download_client_id"] = app.sab["id"].clone();
    let (code, v) = request(base, "PUT", &path, bound).await;
    assert_eq!(code, 200, "{v}");
    app.indexer = v;

    let mut pending = Vec::new();
    for media in ["tv", "movies"] {
        let (code, v) = enqueue(base, target(&app.indexer, &app.sab, media)).await;
        assert_eq!(code, 202, "{v}");
        pending.push(v);
    }
    let runtime =
        commands::start_with_metadata(app.db.clone(), app.client.clone(), app.metadata.clone())
            .await
            .unwrap();
    for command in &pending {
        wait_command(base, &command["id"], "succeeded").await;
    }
    tokio::time::timeout(Duration::from_secs(90), async {
        loop {
            let (_, v) = request(base, "GET", "/api/v1/download-processing", Value::Null).await;
            if v["items"].as_array().is_some_and(|rows| {
                rows.len() == 2 && rows.iter().all(|r| r["status"] == "imported")
            }) {
                break;
            }
            if let Some(rows) = v["items"].as_array() {
                assert!(!rows.iter().any(|r| r["status"] == "blocked"), "{v}");
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("scheduled SABnzbd observation must hand both completed jobs to import");

    let adds = app.state.adds.lock().unwrap().clone();
    assert_eq!(adds.len(), 2);
    if client == UsenetFixture::Sab {
        assert!(adds.iter().all(|add| add["mode"] == "addfile"));
    }
    if client != UsenetFixture::Dsm {
        let by_cat = |c: &str| adds.iter().find(|a| a["cat"] == c).unwrap().clone();
        // Both targets aired/released long ago, so each domain's older priority applies.
        assert_eq!(by_cat("tv")["priority"], "-1");
        assert_eq!(by_cat("movies")["priority"], "0");
    }
    // Reasoning: 0257 seeds TV season_folder_format='Season {season}' (#648), so default TV
    // imports land under Season 1 while movies stay directly under the movie root.
    for (i, path) in [
        app.roots[0]
            .join("Season 1")
            .join("Harbor.S01E01.1080p.WEB-DL.mkv"),
        app.roots[1].join("Harbor.2020.1080p.WEB-DL.mkv"),
    ]
    .iter()
    .enumerate()
    {
        assert_eq!(
            std::fs::read(path).unwrap(),
            vec![if i == 0 { 1 } else { 2 }; FILE_BYTES],
            "each domain imports only its own job"
        );
    }
    let (code, episode) = request(base, "GET", "/api/v1/episodes/1", Value::Null).await;
    assert_eq!(code, 200, "{episode}");
    assert_eq!(episode["has_file"], true);
    // Reasoning: 0257 seeds TV season_folder_format='Season {season}' (#648).
    assert_eq!(
        episode["file_path"],
        app.roots[0]
            .join("Season 1")
            .join("Harbor.S01E01.1080p.WEB-DL.mkv")
            .to_str()
            .unwrap()
    );
    let (code, movies) =
        request(base, "GET", "/api/v1/movies/files?movie_ids=1", Value::Null).await;
    assert_eq!(code, 200, "{movies}");
    assert_eq!(movies["total"], 1);
    assert_eq!(
        movies["items"][0]["path"],
        app.roots[1]
            .join("Harbor.2020.1080p.WEB-DL.mkv")
            .to_str()
            .unwrap()
    );
    // Queue projection for each domain shows only its own category, by remote identity.
    for media in ["tv", "movies"] {
        let (code, page) = request(
            base,
            "GET",
            &format!(
                "/api/v1/queue?provider_id={}&media_type={media}",
                app.sab["id"].as_str().unwrap()
            ),
            Value::Null,
        )
        .await;
        assert_eq!(code, 200, "{page}");
        // The reconciliation marker names the on-disk job folder (see original_file_path) but is
        // never projected as the job name.
        assert!(!page.to_string().contains(".hrrdarr-"), "{page}");
        let items = page["items"].as_array().unwrap();
        assert_eq!(items.len(), 1, "{page}");
        let download = &items[0]["download"];
        assert_eq!(
            (
                download["category"].as_str(),
                download["status"].as_str(),
                download["completed"].as_bool()
            ),
            (Some(media), Some("completed"), Some(true)),
            "{page}"
        );
        assert_eq!(
            download["name"],
            if media == "tv" {
                "Harbor.S01E01.1080p.WEB-DL"
            } else {
                "Harbor.2020.1080p.WEB-DL"
            }
        );
        // The remote job ID differs from the submission token. Both domains still own their receipts.
        assert!(items[0]["receipt_id"].is_string(), "{page}");
        assert_eq!(items[0]["processing"], "imported", "{page}");
        assert_eq!(
            items[0]["association"]["media_type"],
            if media == "tv" { "episode" } else { "movie" },
            "{page}"
        );
    }
    assert_eq!(
        count(&app.db, "SELECT count(*) FROM import_history").await,
        2
    );
    runtime.shutdown().await;

    if client == UsenetFixture::Sab {
        cleanup_after_import(&app).await;
        return;
    }
    if client == UsenetFixture::Dsm || client == UsenetFixture::Vortex {
        usenet_control_cleanup(&app, client == UsenetFixture::Vortex).await;
    }
    // Restarting the worker observes again without resubmitting either job.
    let restarted =
        commands::start_with_metadata(app.db.clone(), app.client.clone(), app.metadata.clone())
            .await
            .unwrap();
    tokio::time::sleep(Duration::from_millis(1500)).await;
    restarted.shutdown().await;
    assert_eq!(
        app.state.adds.lock().unwrap().len(),
        2,
        "restart must not resubmit downloads"
    );
    assert_eq!(
        count(&app.db, "SELECT count(*) FROM import_history").await,
        2
    );
}

async fn lost_usenet_response(client: UsenetFixture) {
    let app = usenet_app("lost", client).await;
    if client == UsenetFixture::Sab {
        restart_before_reconciliation(&app).await;
        assert!(
            app.state
                .adds
                .lock()
                .unwrap()
                .iter()
                .all(|add| add["mode"] == "addurl")
        );
        return;
    }
    let base = &app.base;
    app.state.lose_add_response.store(true, Ordering::SeqCst);
    let (code, command) = enqueue(base, target(&app.indexer, &app.sab, "tv")).await;
    assert_eq!(code, 202, "{command}");
    let runtime =
        commands::start_with_metadata(app.db.clone(), app.client.clone(), app.metadata.clone())
            .await
            .unwrap();
    // Reconciliation runs after the bounded uncertainty delay (about 30 s), never immediately.
    let receipt = tokio::time::timeout(Duration::from_secs(90), async {
        loop {
            let (code, v) = request(base, "GET", "/api/v1/rss/candidates", Value::Null).await;
            assert_eq!(code, 200, "{v}");
            if let Some(item) = v["items"]
                .as_array()
                .unwrap()
                .iter()
                .find(|v| v["status"] == "observed")
            {
                return item.clone();
            }
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
    })
    .await;
    let receipt = match receipt {
        Ok(receipt) => receipt,
        Err(_) => {
            let (_, v) = request(base, "GET", "/api/v1/rss/candidates", Value::Null).await;
            let (_, c) = request(
                base,
                "GET",
                &format!("/api/v1/rss/commands/{}", command["id"].as_str().unwrap()),
                Value::Null,
            )
            .await;
            panic!(
                "a lost add must be found again: {v} {c} adds={}",
                app.state.adds.lock().unwrap().len()
            )
        }
    };
    // Reasoning: was presence_unconfirmed. The marker names this exact receipt and the add was
    // journaled as sent, so the job is adopted and imported.
    assert!(receipt["error_code"].is_null(), "{receipt}");
    tokio::time::timeout(Duration::from_secs(90), async {
        while count(
            &app.db,
            "SELECT count(*) FROM import_history WHERE media_type='episode'",
        )
        .await
            == 0
        {
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
    })
    .await
    .expect("the recovered job must be imported");
    assert_eq!(receipt["target"]["media_type"], "tv");
    assert_eq!(app.state.adds.lock().unwrap().len(), 1);
    // A later RSS pass over the same release does not submit it again.
    app.state.lose_add_response.store(false, Ordering::SeqCst);
    let (code, again) = enqueue(base, target(&app.indexer, &app.sab, "tv")).await;
    assert_eq!(code, 202, "{again}");
    wait_command(base, &again["id"], "succeeded").await;
    assert_eq!(
        app.state.adds.lock().unwrap().len(),
        1,
        "retry after a lost response must not double-submit"
    );
    runtime.shutdown().await;
    assert_eq!(
        count(&app.db, "SELECT count(*) FROM import_history").await,
        1,
        "one import, for the episode only"
    );
}

fn dsm_request(s: &Remote, path: &str, body: &[u8]) -> Response {
    let form: HashMap<String, String> = url::form_urlencoded::parse(body).into_owned().collect();
    let ok = |data: Value| axum::Json(json!({"success":true,"data":data})).into_response();
    let raw = std::str::from_utf8(body).unwrap();
    if raw.contains("filename=") {
        assert_eq!(path, "/webapi/DownloadStation/task.cgi");
        assert!(
            raw.contains("application/x-nzb")
                && raw.contains("sample@invalid")
                && !raw.contains("PRIVATE_RSS_LOCATOR")
        );
        let filename = raw
            .split_once("filename=\"")
            .unwrap()
            .1
            .split('"')
            .next()
            .unwrap();
        let destination = raw
            .split_once("name=\"destination\"\r\n\r\n")
            .unwrap()
            .1
            .split("\r\n")
            .next()
            .unwrap();
        let parts: Vec<_> = destination.split('/').collect();
        assert_eq!(parts.len(), 3);
        assert_eq!(parts[0], "remote");
        assert!(filename.ends_with(&format!(".hrrdarr-{}.nzb", parts[2])));
        let media = parts[1];
        let job = filename.strip_suffix(".nzb").unwrap();
        let name = title(media == "tv");
        let folder = s.local_roots.lock().unwrap()[media]
            .join(destination.strip_prefix("remote/").unwrap())
            .join(job);
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(
            folder.join(format!("{name}.mkv")),
            vec![if media == "tv" { 1 } else { 2 }; FILE_BYTES],
        )
        .unwrap();
        s.adds
            .lock()
            .unwrap()
            .push(HashMap::from([("cat".into(), media.into())]));
        s.history.lock().unwrap().push(json!({"type":"nzb","id":format!("nz-{media}"),"title":job,"status":"finished","size":FILE_BYTES,"additional":{"detail":{"destination":destination,"uri":filename},"transfer":{"size_downloaded":FILE_BYTES}}}));
        if s.lose_add_response.load(Ordering::SeqCst) {
            return StatusCode::BAD_GATEWAY.into_response();
        }
        // DSM may acknowledge a create before the task becomes visible. Hide it for one read.
        s.pending_visibility.store(true, Ordering::SeqCst);
        return ok(json!({}));
    }
    match form["method"].as_str() {
        "login" => {
            assert_eq!(form["passwd"], "owned-secret");
            ok(json!({"sid":"fixture_session"}))
        }
        "getinfo" => ok(json!({"version_string":"DSM owned v1"})),
        "getconfig" => ok(json!({"default_destination":"other"})),
        "list" => {
            let mut tasks = s.history.lock().unwrap().clone();
            if s.pending_visibility.swap(false, Ordering::SeqCst) {
                tasks.pop();
            }
            ok(json!({"total":tasks.len(),"tasks":tasks}))
        }
        "create" => {
            assert_eq!(path, "/webapi/entry.cgi");
            assert!(matches!(
                form["folder_path"].as_str(),
                "/remote/tv" | "/remote/movies"
            ));
            ok(json!({"folders":[{"path":format!("{}/{}",form["folder_path"],form["name"])}]}))
        }
        "delete" => {
            assert_eq!(path, "/webapi/DownloadStation/task.cgi");
            assert_eq!(form["force_complete"], "false");
            let id = form["id"].clone();
            let mut history = s.history.lock().unwrap();
            let before = history.len();
            history.retain(|t| t["id"].as_str() != Some(id.as_str()));
            assert_eq!(
                before - history.len(),
                1,
                "delete must remove exactly the addressed task"
            );
            s.removals.lock().unwrap().push(id.clone());
            ok(json!([{"id":id,"error":0}]))
        }
        "logout" => ok(json!({})),
        m => panic!("unexpected DSM method {m}"),
    }
}

fn vortex_request(s: &Remote, path: &str, q: &HashMap<String, String>, body: &[u8]) -> Response {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    let path = path.strip_prefix("/vortex/api/").unwrap();
    let ok = |v: Value| axum::Json(v).into_response();
    match path {
        "app/appversion" => return ok(json!({"version":"3.4.1"})),
        "app/apilevel" => return ok(json!({"apiLevel":"2.3"})),
        "auth/nonce" => return ok(json!({"authNonce":"sample"})),
        "auth/login" => {
            assert_eq!(q["nonce"], "sample");
            let expected = STANDARD.encode(ring::digest::digest(
                &ring::digest::SHA256,
                format!("sample:{}:{KEY}", q["cnonce"]).as_bytes(),
            ));
            assert_eq!(q["hash"], expected);
            return ok(json!({"loginResult":"successful","sessionId":"mock-vortex-session"}));
        }
        _ => {}
    }
    assert_eq!(q["sessionid"], "mock-vortex-session");
    match path {
        "group" => ok(json!({"groups":[{"groupName":"tv"},{"groupName":"movies"}]})),
        "nzb" => {
            assert_eq!(q["limitDone"], "30");
            ok(json!({"nzbs":*s.history.lock().unwrap()}))
        }
        "nzb/add" => {
            let raw = std::str::from_utf8(body).unwrap();
            assert!(
                raw.contains("name=\"name\"")
                    && raw.contains("application/x-nzb")
                    && raw.contains("sample@invalid")
                    && !raw.contains("PRIVATE_RSS_LOCATOR")
            );
            let filename = raw
                .split_once("filename=\"")
                .unwrap()
                .1
                .split('"')
                .next()
                .unwrap();
            let job = filename.strip_suffix(".nzb").unwrap();
            let media = q["groupname"].as_str();
            let local = s.local_roots.lock().unwrap()[media].join(job);
            std::fs::create_dir_all(&local).unwrap();
            let tv = media == "tv";
            std::fs::write(
                local.join(format!("{}.mkv", title(tv))),
                vec![if tv { 1 } else { 2 }; FILE_BYTES],
            )
            .unwrap();
            let id = s.next_id.fetch_add(1, Ordering::SeqCst) + 1;
            let uuid = uuid::Uuid::new_v4().to_string();
            s.adds.lock().unwrap().push(HashMap::from([
                ("cat".into(), media.into()),
                ("priority".into(), q["priority"].clone()),
            ]));
            let state = if s.fail_original.load(Ordering::SeqCst) && !job.contains(".ALT") {
                5
            } else {
                20
            };
            s.history.lock().unwrap().push(json!({"id":id,"addUUID":uuid,"state":state,"groupName":media,"uiTitle":job,"nzbFilename":filename,"destinationPath":format!("/remote/{job}"),"totalDownloadSize":FILE_BYTES,"downloadedSize":FILE_BYTES}));
            if s.lose_add_response.load(Ordering::SeqCst) {
                return StatusCode::BAD_GATEWAY.into_response();
            }
            ok(json!({"add_uuid":uuid,"result":"ok"}))
        }
        p if p.starts_with("nzb/") && (p.ends_with("/cancel") || p.ends_with("/cancelDelete")) => {
            let id: i64 = p.split('/').nth(1).unwrap().parse().unwrap();
            let delete_data = p.ends_with("/cancelDelete");
            let mut history = s.history.lock().unwrap();
            let pos = history
                .iter()
                .position(|t| t["id"].as_i64() == Some(id))
                .expect("cancel must address an owned task");
            let row = history.remove(pos);
            s.removals.lock().unwrap().push(id.to_string());
            drop(history);
            if delete_data {
                let job = row["nzbFilename"]
                    .as_str()
                    .unwrap()
                    .strip_suffix(".nzb")
                    .unwrap();
                let media = row["groupName"].as_str().unwrap();
                let local = s.local_roots.lock().unwrap()[media].join(job);
                let _ = std::fs::remove_dir_all(local);
            }
            ok(json!({"result":"ok"}))
        }
        _ => panic!("unexpected fixture request"),
    }
}
