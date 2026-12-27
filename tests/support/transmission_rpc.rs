//! HTTP + worker end-to-end flow through owned Torznab and torrent client mocks on
//! 127.0.0.1:0: release → grab → torrent-add → torrent-get refresh → completed handoff → import,
//! for one TV episode (`.torrent` upload) and one movie (magnet) that share native ID 1.
//! No live services, port 9091 or real media are used.
use axum::{
    body::Bytes,
    extract::{OriginalUri, State},
    http::{HeaderMap, Method, StatusCode},
    response::{IntoResponse, Response},
};
use hrrdarr::{commands, db::Database, providers};
use serde_json::{Value, json};
use std::{
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};

const USER: &str = "owned-user";
const PASSWORD: &str = "PRIVATE_TRANSMISSION_SECRET";
const SESSION: &str = "owned-session-id";
const FILE_BYTES: usize = 1_048_576;
const MOVIE_HASH: &str = "2222222222222222222222222222222222222222";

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
fn title(tv: bool) -> &'static str {
    if tv {
        "Harbor.S01E01.1080p.WEB-DL"
    } else {
        "Harbor.2020.1080p.WEB-DL"
    }
}
fn b64(bytes: &[u8]) -> String {
    const A: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for c in bytes.chunks(3) {
        let n = (c[0] as u32) << 16
            | (*c.get(1).unwrap_or(&0) as u32) << 8
            | *c.get(2).unwrap_or(&0) as u32;
        out.push(A[(n >> 18) as usize & 63] as char);
        out.push(A[(n >> 12) as usize & 63] as char);
        out.push(if c.len() > 1 {
            A[(n >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if c.len() > 2 {
            A[n as usize & 63] as char
        } else {
            '='
        });
    }
    out
}
/// A valid single-directory v1 `.torrent` for the TV release and its info hash.
fn tv_torrent(vuze: bool) -> (Vec<u8>, String) {
    let name = title(true);
    let (extra, piece) = if vuze {
        ("d6:lengthi4e4:pathl8:info.nfoee", 2_097_152)
    } else {
        ("", 262_144)
    };
    let info = format!(
        "d5:filesld6:lengthi{FILE_BYTES}e4:pathl{}:{name}.mkvee{extra}e4:name{}:{name}12:piece lengthi{piece}e6:pieces20:{}e",
        name.len() + 4,
        name.len(),
        "b".repeat(20)
    );
    let hash: String =
        ring::digest::digest(&ring::digest::SHA1_FOR_LEGACY_USE_ONLY, info.as_bytes())
            .as_ref()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
    (
        format!("d8:announce17:http://t.invalid/4:info{info}e").into_bytes(),
        hash,
    )
}
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Client {
    Transmission,
    TransmissionImported,
    Vuze,
    Rqbit,
    Hadouken,
}
#[derive(Default)]
struct Remote {
    vuze: bool,
    vuze_mutations: AtomicU64,
    imported_labels: bool,
    label_changes: Mutex<Vec<Value>>,
    removals: Mutex<Vec<Value>>,
    origin: Mutex<String>,
    /// Local directories the `/remote` Transmission root maps to, per domain.
    local_roots: Mutex<Vec<(String, PathBuf)>>,
    torrents: Mutex<Vec<Value>>,
    adds: Mutex<Vec<Value>>,
    lose_add_response: AtomicBool,
    next_id: AtomicU64,
    password: Mutex<String>,
}
fn caps() -> &'static str {
    r#"<caps><limits max="100" default="100"/><searching><search available="yes" supportedParams="q"/><tv-search available="yes" supportedParams="q,tvdbid,season,ep"/><movie-search available="yes" supportedParams="q,tmdbid"/></searching><categories><category id="5000"><subcat id="5030"/></category><category id="2000"><subcat id="2030"/></category></categories></caps>"#
}
fn project(torrent: &Value, fields: &Value) -> Value {
    let mut out = serde_json::Map::new();
    for field in fields.as_array().unwrap() {
        if let Some(v) = torrent.get(field.as_str().unwrap()) {
            out.insert(field.as_str().unwrap().into(), v.clone());
        }
    }
    Value::Object(out)
}
fn transmission(s: &Remote, headers: &HeaderMap, body: &[u8]) -> Response {
    let expected = format!(
        "Basic {}",
        b64(format!("{USER}:{}", s.password.lock().unwrap()).as_bytes())
    );
    if headers.get("authorization").and_then(|v| v.to_str().ok()) != Some(expected.as_str()) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    if headers
        .get("x-transmission-session-id")
        .and_then(|v| v.to_str().ok())
        != Some(SESSION)
    {
        let mut response = StatusCode::CONFLICT.into_response();
        response
            .headers_mut()
            .insert("X-Transmission-Session-Id", SESSION.parse().unwrap());
        return response;
    }
    let request: Value = serde_json::from_slice(body).unwrap();
    let arguments = &request["arguments"];
    let tag = request["tag"].clone();
    let ok = |arguments: Value| {
        axum::Json(json!({"result":"success","arguments":arguments,"tag":tag})).into_response()
    };
    let method = request["method"].as_str().unwrap();
    if s.vuze && !matches!(method, "session-get" | "torrent-get") {
        s.vuze_mutations.fetch_add(1, Ordering::SeqCst);
    }
    match method {
        "session-get" => ok(
            json!({"rpc-version":17,"rpc-version-minimum":14,"version":"4.0.6 (owned)","download-dir":"/remote","dht-enabled":true,"download-queue-enabled":true}),
        ),
        "torrent-get" => {
            if s.vuze {
                assert!(
                    !arguments["fields"]
                        .as_array()
                        .unwrap()
                        .contains(&json!("labels"))
                );
            }
            let mut torrents = s.torrents.lock().unwrap();
            // A general listing (refresh/test, not a submission lookup by hash) finds the transfer
            // finished and seeding.
            if arguments.get("ids").is_none() {
                for t in torrents.iter_mut() {
                    t["status"] = json!(6);
                    t["leftUntilDone"] = json!(0);
                    t["percentDone"] = json!(1.0);
                    t["eta"] = json!(-1);
                    t["files"][0]["bytesCompleted"] = t["files"][0]["length"].clone();
                    t["fileStats"][0]["bytesCompleted"] = t["files"][0]["length"].clone();
                }
            }
            let ids = arguments["ids"].as_array().cloned();
            let list: Vec<Value> = torrents
                .iter()
                .filter(|t| {
                    ids.as_ref()
                        .is_none_or(|ids| ids.iter().any(|id| *id == t["hashString"]))
                })
                .map(|t| project(t, &arguments["fields"]))
                .collect();
            ok(json!({ "torrents": list }))
        }
        "torrent-add" => {
            s.adds.lock().unwrap().push(arguments.clone());
            let (bytes, tv_hash) = tv_torrent(s.vuze);
            let (hash, tv) = if let Some(metainfo) = arguments["metainfo"].as_str() {
                assert_eq!(
                    metainfo,
                    b64(&bytes),
                    "the fetched .torrent is uploaded verbatim"
                );
                (tv_hash, true)
            } else {
                let magnet = arguments["filename"].as_str().unwrap();
                assert!(magnet.starts_with(&format!("magnet:?xt=urn:btih:{MOVIE_HASH}")));
                (MOVIE_HASH.to_owned(), false)
            };
            let dir = arguments["download-dir"].as_str().unwrap().to_owned();
            assert_eq!(
                dir,
                if tv {
                    "/remote/tv-hrrdarr"
                } else {
                    "/remote/films"
                }
            );
            assert_eq!(
                arguments.get("labels"),
                if tv && !s.vuze {
                    Some(json!(["tv-hrrdarr"]))
                } else if s.imported_labels {
                    Some(json!(["films"]))
                } else {
                    None
                }
                .as_ref(),
                "only Transmission can label a category placement"
            );
            // The client "downloads" beneath its download directory, which the remote path
            // mapping for that domain exposes locally.
            let name = title(tv);
            let local = source_file(s, tv);
            std::fs::create_dir_all(local.parent().unwrap()).unwrap();
            std::fs::write(&local, vec![if tv { 1 } else { 2 }; FILE_BYTES]).unwrap();
            let id = s.next_id.fetch_add(1, Ordering::SeqCst) + 1;
            let mut row = json!({"id":id,"hashString":hash,"name":name,"downloadDir":dir,"labels":arguments.get("labels").cloned().unwrap_or(json!([])),
                "status":if arguments["paused"]==true {0} else {4},"totalSize":FILE_BYTES,"sizeWhenDone":FILE_BYTES,"leftUntilDone":FILE_BYTES/2,"percentDone":0.5,"metadataPercentComplete":1.0,
                "isFinished":false,"isStalled":false,"eta":30,"error":0,"errorString":"","rateDownload":1024,"rateUpload":0,"uploadRatio":0.0,"secondsSeeding":0,"queuePosition":0,
                "seedRatioLimit":2.0,"seedRatioMode":0,"seedIdleLimit":30,"seedIdleMode":0,
                "files":[{"name":format!("{name}/{name}.mkv"),"length":FILE_BYTES,"bytesCompleted":FILE_BYTES/2}],
                "fileStats":[{"bytesCompleted":FILE_BYTES/2,"wanted":true,"priority":0}]});
            if s.vuze && tv {
                // A real two-file bundle in its own job folder. Only the main file
                // repeats the folder prefix in the RPC file list.
                std::fs::write(local.with_file_name("info.nfo"), b"info").unwrap();
                row["downloadDir"] = json!(format!("{dir}/{name}"));
                row["totalSize"] = json!(FILE_BYTES + 4);
                row["sizeWhenDone"] = json!(FILE_BYTES + 4);
                row["files"]
                    .as_array_mut()
                    .unwrap()
                    .push(json!({"name":"info.nfo","length":4,"bytesCompleted":4}));
                row["fileStats"]
                    .as_array_mut()
                    .unwrap()
                    .push(json!({"wanted":true,"priority":0,"bytesCompleted":4}));
            } else if s.vuze {
                row["name"] = json!(format!("{name}.mkv"));
                row["files"][0]["name"] = row["name"].clone();
            }
            s.torrents.lock().unwrap().push(row);
            if s.lose_add_response.load(Ordering::SeqCst) {
                return StatusCode::BAD_GATEWAY.into_response();
            }
            ok(json!({"torrent-added":{"id":id,"name":name,"hashString":hash}}))
        }
        "torrent-set" if s.imported_labels && arguments.get("labels").is_some() => {
            s.label_changes.lock().unwrap().push(arguments.clone());
            for row in s.torrents.lock().unwrap().iter_mut() {
                if arguments["ids"] == json!([row["hashString"]]) {
                    row["labels"] = arguments["labels"].clone();
                }
            }
            ok(json!({}))
        }
        "torrent-remove" if s.imported_labels || s.vuze => {
            s.removals.lock().unwrap().push(arguments.clone());
            let mut torrents = s.torrents.lock().unwrap();
            if let Some(index) = torrents
                .iter()
                .position(|row| arguments["ids"] == json!([row["hashString"]]))
            {
                let row = torrents.remove(index);
                if arguments["delete-local-data"] == true {
                    let tv = row["hashString"] == tv_torrent(s.vuze).1;
                    assert!(tv || row["hashString"] == MOVIE_HASH);
                    let source = source_file(s, tv);
                    if s.vuze && tv {
                        std::fs::remove_file(source.with_file_name("info.nfo")).unwrap();
                    }
                    std::fs::remove_file(source).unwrap();
                }
            }
            ok(json!({}))
        }
        "torrent-set" | "queue-move-top" => ok(json!({})),
        _ => axum::Json(json!({"result":"method name not recognized","arguments":{},"tag":tag}))
            .into_response(),
    }
}
fn source_file(remote: &Remote, tv: bool) -> PathBuf {
    let name = title(tv);
    let root = remote
        .local_roots
        .lock()
        .unwrap()
        .iter()
        .find(|(media, _)| media == if tv { "tv" } else { "movies" })
        .unwrap()
        .1
        .join(if tv { "tv-hrrdarr" } else { "films" });
    let folder = if remote.vuze && !tv {
        root
    } else {
        root.join(name)
    };
    folder.join(format!("{name}.mkv"))
}
async fn remote(
    State(s): State<Arc<Remote>>,
    method: Method,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
    body: Bytes,
) -> Response {
    let q: std::collections::HashMap<String, String> =
        url::form_urlencoded::parse(uri.query().unwrap_or("").as_bytes())
            .into_owned()
            .collect();
    match uri.path() {
        "/hadouken/api"=>{
            assert_eq!(method,Method::POST);
            assert_eq!(headers.get("authorization").unwrap().to_str().unwrap(),format!("Basic {}",b64(format!("{USER}:{PASSWORD}").as_bytes())));
            let rpc:Value=serde_json::from_slice(&body).unwrap();
            assert_eq!(rpc["jsonrpc"],"2.0");
            let args=&rpc["params"];
            let result=match rpc["method"].as_str().unwrap(){
                "core.getSystemInfo"=>json!({"versions":{"hadouken":"5.1.0"}}),
                "webui.getSettings"=>json!({"bittorrent.defaultSavePath":"/remote"}),
                "webui.list"=>json!({"torrents":*s.torrents.lock().unwrap()}),
                "webui.getFiles"=>{
                    let rows=s.torrents.lock().unwrap();
                    let row=rows.iter().find(|r|r[0]==args[0]).unwrap();
                    json!({"files":[args[0],[[format!("{}.mkv",row[2].as_str().unwrap()),FILE_BYTES,FILE_BYTES,1]]]})
                }
                "webui.addTorrent"=>{
                    let tv=args[0]=="file";
                    let hash=if tv{
                        let (torrent,hash)=tv_torrent(false);assert_eq!(args[1],b64(&torrent));hash
                    } else {
                        assert_eq!(args[0],"url");
                        assert!(args[1].as_str().unwrap().starts_with(&format!("magnet:?xt=urn:btih:{MOVIE_HASH}")));MOVIE_HASH.to_string()
                    };
                    let media=if tv{"tv"}else{"movies"};
                    let category=if tv{"tv-hrrdarr"}else{"films"};
                    assert_eq!(args[2],json!({"label":category,"paused":false}));
                    let local=s.local_roots.lock().unwrap().iter().find(|(m,_)|m==media).unwrap().1.join(category);
                    std::fs::create_dir_all(&local).unwrap();
                    let name=title(tv);
                    std::fs::write(local.join(format!("{name}.mkv")),vec![if tv{1}else{2};FILE_BYTES]).unwrap();
                    let row=json!([hash,1,name,FILE_BYTES,1000,FILE_BYTES,0,0,0,0,0,category,0,0,0,0,0,0,0,"","","","",0,0,"",format!("/remote/{category}")]);
                    s.adds.lock().unwrap().push(row.clone());
                    s.torrents.lock().unwrap().push(row);
                    if s.lose_add_response.load(Ordering::SeqCst){return StatusCode::BAD_GATEWAY.into_response()}
                    json!(hash)
                }
                other=>panic!("unexpected RPC {other}")
            };
            axum::Json(json!({"jsonrpc":"2.0","id":rpc["id"],"result":result})).into_response()
        }
        path if path.starts_with("/rqbit/")=>{
            assert_eq!(headers.get("authorization").unwrap().to_str().unwrap(),format!("Basic {}",b64(format!("{USER}:{PASSWORD}").as_bytes())));
            if path=="/rqbit/"{return axum::Json(json!({"version":"8.1.1"})).into_response()}
            if method==Method::GET {
                let torrents=s.torrents.lock().unwrap();
                if path=="/rqbit/torrents"{
                    assert_eq!(q["with_stats"],"true");
                    return axum::Json(json!({"torrents":*torrents})).into_response()
                }
                let hash=path.strip_prefix("/rqbit/torrents/").unwrap();
                return axum::Json(torrents.iter().find(|t|t["info_hash"]==hash).unwrap().clone()).into_response()
            }
            assert_eq!(path,"/rqbit/torrents");
            assert_eq!(q["overwrite"],"false");
            let tv=q["is_url"]=="false";
            let hash=if tv {
                let (torrent,hash)=tv_torrent(false);assert_eq!(body.as_ref(),torrent.as_slice());hash
            } else {
                assert!(body.starts_with(format!("magnet:?xt=urn:btih:{MOVIE_HASH}").as_bytes()));MOVIE_HASH.to_string()
            };
            let media=if tv{"tv"}else{"movies"};
            let category=if tv{"tv-hrrdarr"}else{"films"};
            let dir=format!("/remote/{category}/{hash}");
            assert_eq!(q["output_folder"],dir);
            let local=s.local_roots.lock().unwrap().iter().find(|(m,_)|m==media).unwrap().1.join(category).join(&hash);
            std::fs::create_dir_all(&local).unwrap();
            let name=title(tv);
            std::fs::write(local.join(format!("{name}.mkv")),vec![if tv{1}else{2};FILE_BYTES]).unwrap();
            let torrent=json!({"info_hash":hash,"name":name,"output_folder":dir,"files":[{"name":format!("{name}.mkv"),"length":FILE_BYTES,"included":true}],"stats":{"state":"live","finished":true,"total_bytes":FILE_BYTES,"progress_bytes":FILE_BYTES,"file_progress":[FILE_BYTES]}});
            s.adds.lock().unwrap().push(torrent.clone());
            s.torrents.lock().unwrap().push(torrent.clone());
            if s.lose_add_response.load(Ordering::SeqCst){return StatusCode::BAD_GATEWAY.into_response()}
            axum::Json(json!({"output_folder":dir,"details":torrent})).into_response()
        }
        "/shows/en/101" => axum::Json(json!({"tvdbId":101,"title":"Harbor","seasons":[{"seasonNumber":1}],"episodes":[{"tvdbId":501,"seasonNumber":1,"episodeNumber":1,"title":"Pilot","runtime":45,"airDate":"2020-01-01","airDateUtc":"2020-01-01T00:00:00Z","absoluteEpisodeNumber":1}]})).into_response(),
        "/movie/201" => axum::Json(json!({"tmdbId":201,"title":"Harbor","year":2020,"runtime":100,"digitalRelease":"2020-01-01T00:00:00Z"})).into_response(),
        "/transmission/rpc" => {
            assert_eq!(method, Method::POST);
            transmission(&s, &headers, &body)
        }
        "/torrent/tv.torrent" => {
            assert_eq!(q.get("passkey").map(String::as_str), Some("PRIVATE_RSS_LOCATOR"));
            tv_torrent(s.vuze).0.into_response()
        }
        "/" | "/api" => {
            if q.get("t").is_some_and(|t| t == "caps") {
                return caps().into_response();
            }
            let tv = q.get("cat").is_some_and(|v| v.contains("5030"));
            let origin = s.origin.lock().unwrap().clone();
            let (link, magnet, category) = if tv {
                (format!("{origin}/torrent/tv.torrent?passkey=PRIVATE_RSS_LOCATOR"), String::new(), 5030)
            } else {
                (
                    format!("{origin}/torrent/movie.torrent?passkey=PRIVATE_RSS_LOCATOR"),
                    format!(r#"<torznab:attr name="magneturl" value="magnet:?xt=urn:btih:{MOVIE_HASH}&amp;tr=http%3A%2F%2Ft.invalid%2Fannounce"/>"#),
                    2030,
                )
            };
            let link = link.replace('&', "&amp;");
            format!(r#"<rss xmlns:torznab="http://torznab.com/schemas/2015/feed"><channel><item><title>{}</title><guid>PRIVATE_RSS_GUID-{category}</guid><pubDate>Mon, 01 Jan 2024 12:00:00 +0000</pubDate><link>{link}</link>{magnet}<torznab:attr name="category" value="{category}"/><torznab:attr name="size" value="1073741824"/><torznab:attr name="seeders" value="10"/></item></channel></rss>"#, title(tv)).into_response()
        }
        _ => (StatusCode::NOT_FOUND, "unexpected owned mock request").into_response(),
    }
}
async fn serve(app: axum::Router) -> (String, Server) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    assert_ne!(listener.local_addr().unwrap().port(), 9091);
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
        .body(body.to_string())
        .send()
        .await
        .unwrap();
    let status = response.status().as_u16();
    let text = response.text().await.unwrap();
    for private in ["PRIVATE_RSS_GUID", "PRIVATE_RSS_LOCATOR", PASSWORD, SESSION] {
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
    transmission: Value,
    sab: Value,
    roots: Vec<PathBuf>,
    _servers: (Server, Server),
}
fn rpc_settings(origin: &str, client: Client) -> Value {
    if client == Client::Hadouken {
        return json!({"implementation":"hadouken","endpoint":format!("{origin}/hadouken"),
        "tv":{"category":"tv-hrrdarr","recent_priority":"last","older_priority":"last"},
        "movies":{"category":"films","recent_priority":"last","older_priority":"last"}});
    }
    if client == Client::Rqbit {
        return json!({"implementation":"rqbit","endpoint":format!("{origin}/rqbit"),"download_root":"/remote",
        "tv":{"category":"tv-hrrdarr","recent_priority":"last","older_priority":"last"},
        "movies":{"category":"films","recent_priority":"last","older_priority":"last"}});
    }
    if client == Client::TransmissionImported {
        return json!({"implementation":"transmission","endpoint":format!("{origin}/transmission"),
            "tv":{"placement":{"strategy":"category","category":"tv-hrrdarr"},"imported_category":"tv-done","recent_priority":"first","older_priority":"last"},
            "movies":{"placement":{"strategy":"category","category":"films"},"imported_category":"films-done","recent_priority":"last","older_priority":"first"}});
    }
    let vuze = client == Client::Vuze;
    // TV by category (subfolder + label), movies by explicit directory, on one shared client.
    json!({"implementation":if vuze {"vuze"} else {"transmission"},"endpoint":format!("{origin}/transmission"),
        "tv":{"placement":{"strategy":"category","category":"tv-hrrdarr"},"recent_priority":"first","older_priority":"last"},
        "movies":{"placement":{"strategy":"directory","directory":"/remote/films"},"recent_priority":"last","older_priority":"first"}})
}
async fn rpc_app(label: &str, client_kind: Client) -> App {
    let scratch = Scratch(std::env::temp_dir().join(format!(
        "hrrdarr-transmission-{label}-{}",
        uuid::Uuid::new_v4()
    )));
    std::fs::create_dir(&scratch.0).unwrap();
    let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
    let state = Arc::new(Remote {
        vuze: client_kind == Client::Vuze,
        imported_labels: client_kind == Client::TransmissionImported,
        ..Default::default()
    });
    *state.password.lock().unwrap() = PASSWORD.into();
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
    let key = Arc::new(providers::CredentialKey::from_hex(&"33".repeat(32)).unwrap());
    let (router, client) = providers::router_with_refresh(db.clone(), Some(key));
    let router = router
        .merge(commands::router(db.clone()))
        .merge(hrrdarr::import::router(db.clone()))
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
            json!({"implementation":"torznab","endpoint":origin,"tv":{"categories":[5030],"anime_categories":[]},"movies":{"categories":[2030]}}),
            Value::Null,
        ),
        (
            rpc_settings(&origin, client_kind),
            json!({"kind":"username_password","username":USER,"password":PASSWORD}),
        ),
        // A usenet client exists only to prove releases never cross protocols.
        (
            json!({"implementation":"sabnzbd","endpoint":format!("{origin}/sabnzbd"),"tv":{"category":"tv"},"movies":{"category":"movies"}}),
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
            .push((media.into(), source.clone()));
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
    let sab = created.remove(2);
    let transmission = created.remove(1);
    App {
        _scratch: scratch,
        db,
        base,
        state,
        client,
        metadata,
        indexer: created.remove(0),
        transmission,
        sab,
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

async fn wait_count(db: &Database, sql: &str, expected: i64) {
    tokio::time::timeout(Duration::from_secs(30), async {
        while count(db, sql).await != expected {
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("did not observe {expected} matching rows: {sql}"));
}

async fn fresh_queue(app: &App, media: &str) -> Value {
    let provider_id = app.transmission["id"].as_str().unwrap();
    let (code, command) = request(
        &app.base,
        "POST",
        "/api/v1/commands",
        json!({"name":"refresh_downloads","target":{"provider_id":provider_id,"media_type":media},
            "provider_revision":app.transmission["revision"],"priority":"high"}),
    )
    .await;
    assert_eq!(code, 202, "{command}");
    let path = format!("/api/v1/queue?provider_id={provider_id}&media_type={media}");
    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            let (code, page) = request(&app.base, "GET", &path, Value::Null).await;
            assert_eq!(code, 200, "{page}");
            if page["command_id"] == command["id"] {
                break page;
            }
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
    })
    .await
    .expect("fresh snapshot after worker restart")
}

async fn remove_imported(app: &App) {
    let vuze = app.state.vuze;
    let tv_hash = tv_torrent(vuze).1;
    let [shows, films] = if vuze {
        ["tv-hrrdarr", ""]
    } else {
        ["tv-done", "films-done"]
    };
    for (media, hash, category, action) in [
        ("tv", tv_hash.as_str(), shows, "remove_delete"),
        ("movies", MOVIE_HASH, films, "remove_keep"),
    ] {
        let target = json!({"provider_id":app.transmission["id"],"media_type":media});
        let page = fresh_queue(app, media).await;
        let items = page["items"].as_array().unwrap();
        assert_eq!(items.len(), 1, "{page}");
        assert_eq!(items[0]["download"]["hash"], hash);
        assert_eq!(items[0]["download"]["category"], category);
        assert_eq!(items[0]["processing"], "imported");
        let receipt = items[0]["receipt_id"].as_str().unwrap();
        let route = format!("/api/v1/queue/{receipt}/control");
        let input = json!({"target":target,"provider_revision":app.transmission["revision"],
            "command_id":page["command_id"],"action":action});
        if vuze {
            let actions = items[0]["client_actions"].as_array().unwrap();
            assert!(actions.contains(&json!(action)));
            assert!(!actions.contains(&json!("mark_imported")));
            let mut wrong = input.clone();
            wrong["target"]["media_type"] = json!(if media == "tv" { "movies" } else { "tv" });
            assert_eq!(request(&app.base, "POST", &route, wrong).await.0, 409);
            let mut label = input.clone();
            label["action"] = json!("mark_imported");
            assert_eq!(request(&app.base, "POST", &route, label).await.0, 409);
        }
        let (code, control) = request(&app.base, "POST", &route, input.clone()).await;
        assert_eq!(code, 200, "{control}");
        assert_eq!(control["status"], "pending");
        assert_eq!(control["action"], action);
        if vuze {
            assert_eq!(request(&app.base, "POST", &route, input).await.0, 409);
        }
    }
    wait_count(
        &app.db,
        "SELECT count(*) FROM client_controls WHERE action IN ('remove_keep','remove_delete') AND status='confirmed'",
        2,
    )
    .await;
    let removals = app.state.removals.lock().unwrap();
    assert_eq!(removals.len(), 2);
    assert!(removals.contains(&json!({"ids":[tv_hash],"delete-local-data":true})));
    assert!(removals.contains(&json!({"ids":[MOVIE_HASH],"delete-local-data":false})));
    assert!(!source_file(&app.state, true).exists());
    if vuze {
        assert!(
            !source_file(&app.state, true)
                .with_file_name("info.nfo")
                .exists()
        );
    }
    assert_eq!(
        std::fs::read(source_file(&app.state, false)).unwrap(),
        vec![2; FILE_BYTES]
    );
    for (index, tv) in [true, false].into_iter().enumerate() {
        assert_eq!(
            std::fs::read(app.roots[index].join(format!("{}.mkv", title(tv)))).unwrap(),
            vec![if tv { 1 } else { 2 }; FILE_BYTES]
        );
    }
}

// Same movie basename and misleading labels, but a different hash in a sibling directory.
fn vuze_neighbor(app: &App) -> Option<(PathBuf, Value)> {
    if !app.state.vuze {
        return None;
    }
    let name = format!("{}.mkv", title(false));
    let file = app._scratch.0.join("source-movies/films-other").join(&name);
    std::fs::create_dir(file.parent().unwrap()).unwrap();
    std::fs::write(&file, b"untouched").unwrap();
    let row = json!({"id":99,"hashString":"eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee",
        "downloadDir":"/remote/films-other","name":name,"labels":["tv-hrrdarr","films"],
        "status":6,"leftUntilDone":0,"sizeWhenDone":9,"percentDone":1.0,"eta":-1,
        "files":[{"name":name,"length":9,"bytesCompleted":9}],
        "fileStats":[{"wanted":true,"bytesCompleted":9}]});
    app.state.torrents.lock().unwrap().push(row.clone());
    Some((file, row))
}

fn check_neighbor(app: &App, neighbor: Option<(PathBuf, Value)>) {
    if let Some((path, row)) = neighbor {
        assert!(app.state.torrents.lock().unwrap().contains(&row));
        assert_eq!(std::fs::read(path).unwrap(), b"untouched");
    }
}

pub async fn mixed_import(client_kind: Client) {
    let app = rpc_app("flow", client_kind).await;
    let neighbor = vuze_neighbor(&app);
    let base = &app.base.clone();
    let id = app.transmission["id"].as_str().unwrap().to_owned();
    // The saved Test performs the session handshake and validates both placements.
    let (code, tested) = request(
        base,
        "POST",
        &format!("/api/v1/providers/{id}/test"),
        Value::Null,
    )
    .await;
    assert_eq!(code, 200, "{tested}");
    if client_kind == Client::Hadouken {
        assert_eq!(tested["result"]["client_version"], "5.1.0");
    } else if client_kind == Client::Rqbit {
        assert_eq!(tested["result"]["client_version"], "8.1.1");
    } else {
        assert_eq!(tested["result"]["transmission_version"], "4.0.6 (owned)");
        assert_eq!(tested["result"]["rpc_version"], 17);
        assert_eq!(tested["result"]["domains"], json!(["tv", "movies"]));
        assert_eq!(
            tested["result"]["labels_supported"],
            matches!(
                client_kind,
                Client::Transmission | Client::TransmissionImported
            )
        );
    }
    // The stored password is write-only.
    let (_, saved) = request(base, "GET", &format!("/api/v1/providers/{id}"), Value::Null).await;
    assert_eq!(saved["has_credentials"], true);
    // Server readback includes the defaulted add-paused flag and the (empty) eligibility tags.
    let mut expected = rpc_settings(app.state.origin.lock().unwrap().as_str(), client_kind);
    for media in ["tv", "movies"] {
        expected[media]["add_paused"] = json!(false);
        expected[media]["tags"] = json!([]);
    }
    assert_eq!(saved["settings"], expected);

    // A Torznab release can never be sent to the usenet client.
    for media in ["tv", "movies"] {
        let (code, v) = enqueue(base, target(&app.indexer, &app.sab, media)).await;
        assert_eq!(
            (code, v["error"]["code"].as_str()),
            (409, Some("protocol_mismatch")),
            "{v}"
        );
    }
    let mut pending = Vec::new();
    for media in ["tv", "movies"] {
        let (code, v) = enqueue(base, target(&app.indexer, &app.transmission, media)).await;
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
    .expect("scheduled Transmission observation must hand both completed torrents to import");

    let adds = app.state.adds.lock().unwrap().clone();
    assert_eq!(adds.len(), 2, "one torrent-add per domain");
    for (i, name) in [
        "Harbor.S01E01.1080p.WEB-DL.mkv",
        "Harbor.2020.1080p.WEB-DL.mkv",
    ]
    .iter()
    .enumerate()
    {
        assert_eq!(
            std::fs::read(app.roots[i].join(name)).unwrap(),
            vec![if i == 0 { 1 } else { 2 }; FILE_BYTES],
            "each domain imports only its own torrent"
        );
    }
    let (code, episode) = request(base, "GET", "/api/v1/episodes/1", Value::Null).await;
    assert_eq!(code, 200, "{episode}");
    assert_eq!(episode["has_file"], true);
    let (code, movies) =
        request(base, "GET", "/api/v1/movies/files?movie_ids=1", Value::Null).await;
    assert_eq!(code, 200, "{movies}");
    assert_eq!(movies["total"], 1);
    // Verify the typed receipt's relabel, not just a successful remote acknowledgement.
    if app.state.imported_labels {
        wait_count(
            &app.db,
            "SELECT count(*) FROM client_controls c JOIN download_processing d ON d.candidate_id=c.candidate_id WHERE c.action='mark_imported' AND c.status='confirmed' AND d.status='imported'",
            2,
        )
        .await;
        let changes = app.state.label_changes.lock().unwrap();
        assert_eq!(changes.len(), 2);
        assert!(changes.contains(&json!({"ids":[tv_torrent(false).1],"labels":["tv-done"]})));
        assert!(changes.contains(&json!({"ids":[MOVIE_HASH],"labels":["films-done"]})));
    }
    // Queue projection per domain shows only its own torrent, completed, by info hash.
    let tv_hash = tv_torrent(app.state.vuze).1;
    for (media, hash, category) in [
        ("tv", tv_hash.as_str(), "tv-hrrdarr"),
        (
            "movies",
            MOVIE_HASH,
            if matches!(
                client_kind,
                Client::Rqbit | Client::Hadouken | Client::TransmissionImported
            ) {
                "films"
            } else {
                ""
            },
        ),
    ] {
        let (code, page) = request(
            base,
            "GET",
            &format!("/api/v1/queue?provider_id={id}&media_type={media}"),
            Value::Null,
        )
        .await;
        assert_eq!(code, 200, "{page}");
        let items = page["items"].as_array().unwrap();
        assert_eq!(items.len(), 1, "{page}");
        let download = &items[0]["download"];
        // The initial snapshot can predate the mark; remove_imported requires a new one.
        let imported = if media == "tv" {
            "tv-done"
        } else {
            "films-done"
        };
        let category = if app.state.imported_labels && download["category"] == imported {
            imported
        } else {
            category
        };
        assert_eq!(
            (
                download["hash"].as_str(),
                download["category"].as_str(),
                download["status"].as_str(),
                download["completed"].as_bool()
            ),
            (Some(hash), Some(category), Some("completed"), Some(true)),
            "{page}"
        );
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

    // Restarting the worker observes again without resubmitting either torrent.
    let restarted =
        commands::start_with_metadata(app.db.clone(), app.client.clone(), app.metadata.clone())
            .await
            .unwrap();
    if app.state.imported_labels || app.state.vuze {
        remove_imported(&app).await;
    } else {
        tokio::time::sleep(Duration::from_millis(1500)).await;
    }
    restarted.shutdown().await;
    assert_eq!(
        app.state.adds.lock().unwrap().len(),
        2,
        "restart must not resubmit downloads"
    );
    // A later RSS pass over the same releases does not add them again either.
    let runtime =
        commands::start_with_metadata(app.db.clone(), app.client.clone(), app.metadata.clone())
            .await
            .unwrap();
    for media in ["tv", "movies"] {
        let (code, v) = enqueue(base, target(&app.indexer, &app.transmission, media)).await;
        assert_eq!(code, 202, "{v}");
        wait_command(base, &v["id"], "succeeded").await;
    }
    runtime.shutdown().await;
    assert_eq!(
        app.state.adds.lock().unwrap().len(),
        2,
        "repeated RSS must not resubmit downloads"
    );
    if app.state.imported_labels || app.state.vuze {
        let changes = if app.state.vuze { 0 } else { 2 };
        assert_eq!(app.state.label_changes.lock().unwrap().len(), changes);
        assert_eq!(app.state.removals.lock().unwrap().len(), 2);
    }
    check_neighbor(&app, neighbor);
    assert_eq!(
        count(&app.db, "SELECT count(*) FROM import_history").await,
        2
    );
}

async fn import_reconciled_vuze_movie(app: &App, receipt: &Value) {
    // Presence is not consent: no automation may adopt the uncertain transfer.
    let page = fresh_queue(app, "movies").await;
    assert_eq!(page["items"].as_array().unwrap().len(), 1, "{page}");
    assert_eq!(page["items"][0]["download"]["hash"], MOVIE_HASH);
    assert_eq!(page["items"][0]["download"]["completed"], true);
    assert_eq!(page["items"][0]["client_actions"], json!([]));
    assert_eq!(receipt["target"]["movie_id"], 1);
    assert_eq!(
        count(&app.db, "SELECT count(*) FROM import_history").await,
        0
    );
    let id = receipt["id"].as_str().unwrap();
    let (code, error) = request(
        &app.base,
        "POST",
        &format!("/api/v1/queue/{id}/control"),
        json!({"target":page["target"],"provider_revision":page["provider_revision"],
            "command_id":page["command_id"],"action":"remove_delete"}),
    )
    .await;
    assert_eq!(code, 409, "{error}");
    let claim = app
        .db
        .connect()
        .await
        .unwrap()
        .query(
            "SELECT hash FROM rss_hash_claims WHERE candidate_id=?",
            [id],
        )
        .await
        .unwrap()
        .next()
        .await
        .unwrap()
        .unwrap();
    let hash: String = claim.get(0).unwrap();
    assert_eq!(hash, MOVIE_HASH);

    // The operator verifies the claimed job, previews the configured mapping and
    // authorizes a copy. Neither the receipt nor the hash claim is edited.
    let client = providers::http::HttpClient::new().unwrap();
    let op = client.operation(uuid::Uuid::new_v4()).unwrap();
    let settings = serde_json::from_value(app.transmission["settings"].clone()).unwrap();
    let credentials = providers::Credentials::UsernamePassword {
        username: USER.into(),
        password: PASSWORD.into(),
    };
    let details = providers::transmission::details(
        &op,
        &settings,
        Some(&credentials),
        &hrrdarr::db::MediaTarget::Movie(1),
        &hash,
    )
    .await
    .unwrap();
    assert!(details.item.completed);
    assert_eq!(details.files.len(), 1);
    let remote = format!("{}/{}", details.save_path, details.files[0].name);
    let provider = app.transmission["id"].as_str().unwrap();
    let (code, mapping) = request(
        &app.base,
        "POST",
        &format!("/api/v1/providers/{provider}/path-preview"),
        json!({"media_type":"movies","remote_path":remote}),
    )
    .await;
    assert_eq!(code, 200, "{mapping}");
    assert_eq!(mapping["provider_revision"], app.transmission["revision"]);
    let source = source_file(&app.state, false);
    assert_eq!(mapping["resolution"]["output"], json!(source));
    let destination = app.roots[1].join(format!("{}.mkv", title(false)));
    let (code, preview) = request(
        &app.base,
        "POST",
        "/api/v1/imports",
        json!({"target":{"media_type":"movie","id":1},"source":mapping["resolution"]["output"],
               "mode":"copy","destination":destination}),
    )
    .await;
    assert_eq!(code, 202, "{preview}");
    let path = format!(
        "/api/v1/imports/{}/execute",
        preview["id"].as_str().unwrap()
    );
    for _ in 0..2 {
        let (code, result) = request(&app.base, "POST", &path, Value::Null).await;
        assert_eq!(code, 200, "{result}");
        assert_eq!(result["status"], "complete");
        assert_eq!(result["id"], preview["id"]);
    }
    assert_eq!(std::fs::read(destination).unwrap(), vec![2; FILE_BYTES]);
    assert_eq!(std::fs::read(source).unwrap(), vec![2; FILE_BYTES]);
    assert_eq!(
        count(
            &app.db,
            "SELECT count(*) FROM import_history h JOIN movie_files m ON m.id=h.movie_file_id
            WHERE h.media_type='movie' AND h.movie_id=1 AND m.movie_id=1 AND h.episode_id IS NULL"
        )
        .await,
        1
    );
    assert_eq!(
        count(&app.db, "SELECT count(*) FROM episode_files").await,
        0
    );
}

pub async fn lost_response(client_kind: Client) {
    let app = rpc_app("lost", client_kind).await;
    let neighbor = vuze_neighbor(&app);
    let base = &app.base;
    app.state.lose_add_response.store(true, Ordering::SeqCst);
    let (code, command) = enqueue(base, target(&app.indexer, &app.transmission, "movies")).await;
    assert_eq!(code, 202, "{command}");
    let runtime =
        commands::start_with_metadata(app.db.clone(), app.client.clone(), app.metadata.clone())
            .await
            .unwrap();
    // Stop between the uncertain add and its due observation. The restarted worker gets
    // only the durable receipt; a new torrent-add is never authorized by the lost reply.
    let runtime = if matches!(client_kind, Client::Transmission | Client::Vuze) {
        wait_count(
            &app.db,
            "SELECT count(*) FROM rss_candidates WHERE status='reconciling'",
            1,
        )
        .await;
        runtime.shutdown().await;
        assert_eq!(app.state.adds.lock().unwrap().len(), 1);
        commands::start_with_metadata(app.db.clone(), app.client.clone(), app.metadata.clone())
            .await
            .unwrap()
    } else {
        runtime
    };
    // Reconciliation runs after the bounded uncertainty delay, never immediately.
    let receipt = tokio::time::timeout(Duration::from_secs(90), async {
        loop {
            let (code, v) = request(base, "GET", "/api/v1/rss/candidates", Value::Null).await;
            assert_eq!(code, 200, "{v}");
            if let Some(item) = v["items"]
                .as_array()
                .unwrap()
                .iter()
                .find(|v| v["status"] == "needs_attention")
            {
                return item.clone();
            }
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
    })
    .await
    .unwrap_or_else(|_| {
        panic!(
            "an unconfirmed add must surface for attention; adds={}",
            app.state.adds.lock().unwrap().len()
        )
    });
    // The torrent was found by its info hash, but an uncertain add is never silently promoted.
    assert_eq!(receipt["error_code"], "presence_unconfirmed");
    assert_eq!(receipt["target"]["media_type"], "movies");
    assert_eq!(app.state.adds.lock().unwrap().len(), 1);
    app.state.lose_add_response.store(false, Ordering::SeqCst);
    let (code, again) = enqueue(base, target(&app.indexer, &app.transmission, "movies")).await;
    assert_eq!(code, 202, "{again}");
    wait_command(base, &again["id"], "succeeded").await;
    assert_eq!(
        app.state.adds.lock().unwrap().len(),
        1,
        "retry after a lost response must not double-submit"
    );
    if app.state.vuze {
        import_reconciled_vuze_movie(&app, &receipt).await;
    }
    runtime.shutdown().await;
    if app.state.vuze {
        assert_eq!(app.state.vuze_mutations.load(Ordering::SeqCst), 1);
        assert_eq!(
            count(&app.db, "SELECT count(*) FROM import_history").await,
            1
        );
        assert_eq!(
            count(&app.db, "SELECT count(*) FROM rss_candidates WHERE status='needs_attention' AND error_code='presence_unconfirmed'").await,
            1
        );
        check_neighbor(&app, neighbor);
    }
}

pub async fn provider_configuration(client_kind: Client) {
    let vuze = client_kind == Client::Vuze;
    let implementation = if vuze { "vuze" } else { "transmission" };
    let app = rpc_app("config", client_kind).await;
    let base = &app.base;
    let origin = app.state.origin.lock().unwrap().clone();
    let create = |settings: Value, credentials: Value| {
        let mut body = json!({"name":format!("tx {}",uuid::Uuid::new_v4()),"enabled":true,"priority":1,"settings":settings});
        if !credentials.is_null() {
            body["credentials"] = credentials;
        }
        async move { request(base, "POST", "/api/v1/providers", body).await }
    };
    let placement = |tv: Value, movies: Value| json!({"implementation":implementation,"endpoint":format!("{origin}/transmission"),"tv":{"placement":tv},"movies":{"placement":movies}});
    let login = json!({"kind":"username_password","username":USER,"password":PASSWORD});
    for (tv, movies) in [
        // Shared labels or nested directories would let one domain import the other's downloads.
        (
            json!({"strategy":"category","category":"media"}),
            json!({"strategy":"category","category":"MEDIA"}),
        ),
        (
            json!({"strategy":"directory","directory":"/remote"}),
            json!({"strategy":"directory","directory":"/remote/films"}),
        ),
        (
            json!({"strategy":"category","category":"tv/sub"}),
            json!({"strategy":"category","category":"movies"}),
        ),
        (
            json!({"strategy":"directory","directory":"relative"}),
            json!({"strategy":"category","category":"movies"}),
        ),
    ] {
        let (code, v) = create(placement(tv, movies), login.clone()).await;
        assert_eq!(code, 400, "{v}");
    }
    if vuze {
        for (media, field, value) in [
            ("tv", "imported_category", json!("shows-done")),
            ("movies", "imported_category", json!("movies-done")),
            ("tv", "labels", json!(["shows"])),
        ] {
            let mut invalid = rpc_settings(&origin, client_kind);
            invalid[media][field] = value;
            let (code, error) = create(invalid.clone(), login.clone()).await;
            assert_eq!(code, 400, "{error}");
            let (code, error) = request(
                base,
                "POST",
                "/api/v1/providers/test-draft",
                json!({"source":null,"config":{"name":"draft","enabled":false,"priority":1,
                    "settings":invalid,"credentials":login}}),
            )
            .await;
            assert_eq!(code, 400, "{error}");
        }
    }
    // Transmission authenticates with HTTP basic credentials only.
    let (code, v) = create(
        rpc_settings(&origin, client_kind),
        json!({"kind":"api_key","api_key":"k"}),
    )
    .await;
    assert_eq!(code, 400, "{v}");
    // The schema advertises a Transmission template without contacting any client.
    let (code, schema) = request(
        base,
        "GET",
        "/api/v1/providers/schema?media_type=movies&kind=download_client",
        Value::Null,
    )
    .await;
    assert_eq!(code, 200, "{schema}");
    let template = schema["templates"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["implementation"] == implementation)
        .cloned()
        .expect("transmission template");
    assert_eq!(template["defaults"]["kind"], "transmission_client");
    assert_eq!(
        (
            template["enabled"].as_bool(),
            template["defaults"]["add_paused"].as_bool()
        ),
        (Some(false), Some(false))
    );

    let test = |id: Value| async move {
        request(
            base,
            "POST",
            &format!("/api/v1/providers/{}/test", id.as_str().unwrap()),
            Value::Null,
        )
        .await
    };
    let (code, wrong) = create(
        rpc_settings(&origin, client_kind),
        json!({"kind":"username_password","username":USER,"password":"not-the-password"}),
    )
    .await;
    assert_eq!(code, 201, "{wrong}");
    let (code, v) = test(wrong["id"].clone()).await;
    assert_eq!(
        (code, v["error"]["code"].as_str()),
        (502, Some("authentication")),
        "{v}"
    );
    assert!(!v.to_string().contains("not-the-password"));
    let (_, saved) = request(
        base,
        "GET",
        &format!("/api/v1/providers/{}", wrong["id"].as_str().unwrap()),
        Value::Null,
    )
    .await;
    assert_eq!(
        (
            saved["test_status"].as_str(),
            saved["last_test"]["error_code"].as_str()
        ),
        (Some("failure"), Some("authentication")),
        "{saved}"
    );
    // Editing only the password (credential replace) keeps placements and fixes the test.
    let update = json!({"revision":saved["revision"],"name":saved["name"],"enabled":true,"priority":1,"settings":saved["settings"],"credentials":login});
    let (code, updated) = request(
        base,
        "PUT",
        &format!("/api/v1/providers/{}", wrong["id"].as_str().unwrap()),
        update.clone(),
    )
    .await;
    assert_eq!(code, 200, "{updated}");
    assert_eq!(updated["settings"], saved["settings"]);
    let (code, v) = test(wrong["id"].clone()).await;
    assert_eq!(code, 200, "{v}");
    // Unsaved drafts use the same Transmission probe without persisting anything.
    let before = count(&app.db, "SELECT count(*) FROM providers").await;
    let (code, v) = request(base, "POST", "/api/v1/providers/test-draft", json!({"source":null,"config":{"name":"draft","enabled":false,"priority":1,"settings":rpc_settings(&origin,client_kind),"credentials":login}})).await;
    assert_eq!(code, 200, "{v}");
    assert_eq!(v["result"]["domains"], json!(["tv", "movies"]));
    assert_eq!(
        count(&app.db, "SELECT count(*) FROM providers").await,
        before
    );
    // A TV category whose effective folder nests in the movie directory is caught by Test.
    let (code, nested) = create(
        placement(
            json!({"strategy":"category","category":"films"}),
            json!({"strategy":"directory","directory":"/remote/films/hd"}),
        ),
        login.clone(),
    )
    .await;
    assert_eq!(code, 201, "{nested}");
    let (code, v) = test(nested["id"].clone()).await;
    assert_eq!(
        (code, v["error"]["code"].as_str()),
        (422, Some("transmission_domains_overlap")),
        "{v}"
    );
}

pub async fn cross_protocol(client_kind: Client) {
    let app = rpc_app("binding", client_kind).await;
    let base = &app.base;
    // A Torznab preference for the usenet client is stored, not erased.
    let path = format!("/api/v1/providers/{}", app.indexer["id"].as_str().unwrap());
    let mut bound = json!({"revision":app.indexer["revision"],"name":app.indexer["name"],"enabled":true,"priority":1,"settings":app.indexer["settings"]});
    bound["settings"]["movies"]["download_client_id"] = app.sab["id"].clone();
    let (code, indexer) = request(base, "PUT", &path, bound).await;
    assert_eq!(code, 200, "{indexer}");
    let (code, command) = request(base, "POST", "/api/v1/rss/commands", json!({"target":{"media_type":"movies","indexer_id":indexer["id"],"indexer_revision":indexer["revision"],"client_selection":{"kind":"default"}},"priority":"high"})).await;
    assert_eq!(code, 202, "{command}");
    let runtime =
        commands::start_with_metadata(app.db.clone(), app.client.clone(), app.metadata.clone())
            .await
            .unwrap();
    let receipt = tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            let (_, v) = request(base, "GET", "/api/v1/rss/candidates", Value::Null).await;
            if let Some(item) = v["items"]
                .as_array()
                .unwrap()
                .iter()
                .find(|v| v["status"] == "rejected" || v["status"] == "needs_attention")
            {
                return item.clone();
            }
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
    })
    .await
    .expect("the cross-protocol preference must be a visible rejection");
    assert_eq!(receipt["status"], "rejected", "{receipt}");
    assert_eq!(receipt["error_code"], "unsupported_target", "{receipt}");
    runtime.shutdown().await;
    assert!(
        app.state.adds.lock().unwrap().is_empty(),
        "nothing is sent to the torrent client"
    );
    // The unbound TV domain's default selection chooses the only configured torrent client.
    let (code, command) = request(base, "POST", "/api/v1/rss/commands", json!({"target":{"media_type":"tv","indexer_id":indexer["id"],"indexer_revision":indexer["revision"],"client_selection":{"kind":"default"}},"priority":"high"})).await;
    assert_eq!(code, 202, "{command}");
    let runtime =
        commands::start_with_metadata(app.db.clone(), app.client.clone(), app.metadata.clone())
            .await
            .unwrap();
    wait_command(base, &command["id"], "succeeded").await;
    tokio::time::timeout(Duration::from_secs(30), async {
        while app.state.adds.lock().unwrap().is_empty() {
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
    })
    .await
    .expect("default selection dispatches the torrent release to the configured client");
    runtime.shutdown().await;
    let adds = app.state.adds.lock().unwrap().clone();
    assert_eq!(adds.len(), 1);
    // RQBit isolates each torrent below the category, including its info hash.
    match client_kind {
        Client::Rqbit => assert_eq!(
            adds[0]["output_folder"],
            format!("/remote/tv-hrrdarr/{}", tv_torrent(false).1)
        ),
        // The Hadouken list response encodes label and save path in positional fields.
        Client::Hadouken => {
            assert_eq!(adds[0][11], "tv-hrrdarr");
            assert_eq!(adds[0][26], "/remote/tv-hrrdarr");
        }
        Client::Transmission | Client::TransmissionImported | Client::Vuze => {
            assert_eq!(adds[0]["download-dir"], "/remote/tv-hrrdarr");
        }
    }
}
