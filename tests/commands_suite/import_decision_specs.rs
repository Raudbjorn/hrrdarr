//! Focused HTTP + worker regression tests for `SingleEpisodeSearchMatchSpecification`,
//! `SameEpisodesImportSpecification`, `AbsoluteEpisodeNumberSpecification`, and explicit
//! `ArchiveFile` downloaded-folder scan discovery rejection (#897).
use hrrdarr::{commands, db::Database, metadata::MetadataClient, providers, search};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};
use uuid::Uuid;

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

async fn seed_library(c: &libsql::Connection) {
    c.execute_batch(
        "INSERT INTO quality_profiles VALUES(1,'tv','HD'),(2,'movies','HD');
         INSERT INTO quality_profile_items(profile_id,media_type,quality_id,position,allowed) VALUES
           (1,'tv',5,0,1),(1,'tv',3,1,1),(1,'tv',7,2,1),
           (2,'movies',5,0,1),(2,'movies',3,1,1),(2,'movies',7,2,1);
         INSERT INTO quality_profile_policies(profile_id,media_type,upgrade_allowed,cutoff_quality_id,min_format_score,cutoff_format_score,min_upgrade_format_score,language_id) VALUES
           (1,'tv',1,7,0,0,1,NULL),
           (2,'movies',1,7,0,0,1,-1);
         UPDATE quality_definitions SET min_size=0,max_size=NULL WHERE quality_id IN (3,5,7);
         INSERT INTO series(id,title,year,path,monitored) VALUES(1,'Harbor',2020,'/synthetic/tv',1);
         INSERT INTO seasons(series_id,number,monitored) VALUES(1,0,1),(1,1,1);
         INSERT INTO episodes(id,series_id,season,number,title,monitored,runtime,air_date,air_date_utc) VALUES
           (1,1,1,1,'Pilot',1,45,'2020-01-01','2020-01-01 00:00:00'),
           (2,1,1,2,'Second',1,45,'2020-01-08','2020-01-08 00:00:00'),
           (3,1,1,3,'Third',1,45,'2020-01-15','2020-01-15 00:00:00');
         INSERT INTO library_settings(media_type,series_id,quality_profile_id,series_type,use_scene_numbering)
           VALUES('tv',1,1,'standard',0);
         INSERT INTO movie_metadata(id,title,year,runtime,status,digital_release,original_language)
           VALUES(1,'Harbor',2020,100,'released','2020-01-01T00:00:00Z',1);
         INSERT INTO movies(id,metadata_id,path,monitored) VALUES(1,1,'/synthetic/movie',1);
         INSERT INTO library_settings(media_type,movie_id,quality_profile_id,minimum_availability)
           VALUES('movies',1,2,'released');",
    )
    .await
    .unwrap();
}

async fn send_json(http: &reqwest::Client, method: &str, url: &str, body: Value) -> (u16, Value) {
    let mut req = http.request(method.parse().unwrap(), url);
    if !body.is_null() {
        req = req
            .header("content-type", "application/json")
            .body(body.to_string());
    }
    let res = req.send().await.unwrap();
    let status = res.status().as_u16();
    let text = res.text().await.unwrap();
    (
        status,
        serde_json::from_str::<Value>(&text).unwrap_or_else(|_| panic!("{status} {text}")),
    )
}

fn wav() -> Vec<u8> {
    let mut wav = Vec::new();
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&16036u32.to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&8000u32.to_le_bytes());
    wav.extend_from_slice(&16000u32.to_le_bytes());
    wav.extend_from_slice(&2u16.to_le_bytes());
    wav.extend_from_slice(&16u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&16000u32.to_le_bytes());
    wav.resize(16044, 0);
    wav
}

fn write_file(path: &Path, bytes: &[u8]) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, bytes).unwrap();
}

#[derive(Default)]
struct SingleEpPeer {
    offers: Mutex<Vec<(String, String)>>,
}

async fn single_ep_peer(
    axum::extract::State(peer): axum::extract::State<Arc<SingleEpPeer>>,
    axum::extract::OriginalUri(uri): axum::extract::OriginalUri,
) -> axum::response::Response {
    use axum::response::IntoResponse;
    let path = uri.path();
    if path.starts_with("/qbit/api/v2/auth/login") || path.starts_with("/qbit/api/v2/torrents/add")
    {
        return "Ok.".into_response();
    }
    if path.starts_with("/qbit/api/v2/app/version") {
        return "v4.6.5".into_response();
    }
    if path.starts_with("/qbit/api/v2/app/webapiVersion") {
        return "2.9.3".into_response();
    }
    if path.starts_with("/qbit/api/v2/app/preferences") {
        return axum::Json(json!({"save_path": "/downloads"})).into_response();
    }
    if path.starts_with("/qbit/api/v2/torrents/categories") {
        return axum::Json(json!({"tv": {"name": "tv", "savePath": "/downloads/tv"}}))
            .into_response();
    }
    if path.starts_with("/qbit/api/v2/torrents/info") {
        return axum::Json(json!([])).into_response();
    }
    if uri.query().unwrap_or("").contains("t=caps") {
        return r#"<caps><limits max="100" default="100"/><searching><search available="yes" supportedParams="q"/><tv-search available="yes" supportedParams="q,tvdbid,season,ep"/></searching><categories><category id="5000"><subcat id="5030"/></category></categories></caps>"#.into_response();
    }
    let mut xml =
        String::from(r#"<rss xmlns:torznab="http://torznab.com/schemas/2015/feed"><channel>"#);
    for (title, hash) in peer.offers.lock().unwrap().iter() {
        xml.push_str(&format!(
            r#"<item><title>{title}</title><guid>{hash}</guid><pubDate>Thu, 24 Sep 2026 12:00:00 +0000</pubDate><link>magnet:?xt=urn:btih:{hash}</link><torznab:attr name="category" value="5030"/><torznab:attr name="size" value="1073741824"/><torznab:attr name="seeders" value="10"/><torznab:attr name="infohash" value="{hash}"/></item>"#
        ));
    }
    xml.push_str("</channel></rss>");
    xml.into_response()
}

#[tokio::test]
async fn single_episode_search_match_rejects_season_pack_but_allows_season_search_and_override() {
    let scratch =
        Scratch(std::env::temp_dir().join(format!("hrrdarr-single-ep-search-{}", Uuid::new_v4())));
    std::fs::create_dir(&scratch.0).unwrap();
    let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
    seed_library(&db.connect().await.unwrap()).await;

    let peer = Arc::new(SingleEpPeer::default());
    *peer.offers.lock().unwrap() = vec![
        ("Harbor.S01.1080p.WEB-DL".into(), "a".repeat(40)),
        ("Harbor.S01E01E02.1080p.WEB-DL".into(), "b".repeat(40)),
        ("Harbor.S01E01.1080p.WEB-DL".into(), "c".repeat(40)),
    ];
    let peer_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let peer_base = format!("http://{}", peer_listener.local_addr().unwrap());
    let _peer_srv = Server(tokio::spawn(async move {
        axum::serve(
            peer_listener,
            axum::Router::new()
                .fallback(single_ep_peer)
                .with_state(peer),
        )
        .await
        .unwrap();
    }));

    let key = Arc::new(providers::CredentialKey::from_hex(&"22".repeat(32)).unwrap());
    let (provider_router, client) = providers::router_with_refresh(db.clone(), Some(key));
    let app = provider_router
        .merge(commands::router(db.clone()))
        .merge(search::router(db.clone(), client.clone()));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let _srv = Server(tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    }));

    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    let (code, idx) = send_json(
        &http,
        "POST",
        &format!("{base}/api/v1/providers"),
        json!({
            "name": "SingleEpIdx",
            "enabled": true,
            "priority": 1,
            "settings": {
                "implementation": "torznab",
                "endpoint": format!("{peer_base}/idx"),
                "tv": {"categories": [5030], "anime_categories": []},
                "movies": {"categories": [2030]}
            }
        }),
    )
    .await;
    assert_eq!(code, 201, "{idx}");
    let indexer_id = idx["id"].as_str().unwrap().to_owned();
    let indexer_rev = idx["revision"].as_i64().unwrap();

    let (code, qbit) = send_json(
        &http,
        "POST",
        &format!("{base}/api/v1/providers"),
        json!({
            "name": "Client",
            "enabled": true,
            "priority": 1,
            "settings": {
                "implementation": "qbittorrent",
                "endpoint": format!("{peer_base}/qbit"),
                "tv": {"category": "tv", "imported_category": null, "recent_priority": 0, "older_priority": 0},
                "movies": {"category": "movies", "imported_category": null, "recent_priority": 0, "older_priority": 0}
            }
        }),
    )
    .await;
    assert_eq!(code, 201, "{qbit}");

    // 1. Direct `/api/v1/release-search` for Episode(1) rejects full season packs.
    let (code, direct) = send_json(
        &http,
        "POST",
        &format!("{base}/api/v1/release-search"),
        json!({
            "provider_id": indexer_id,
            "provider_revision": indexer_rev,
            "target": {"media_type": "episode", "id": 1},
            "offset": 0,
            "query_index": 0,
            "limit": 25
        }),
    )
    .await;
    assert_eq!(code, 200, "{direct}");
    let direct_by_title: BTreeMap<String, Value> = direct["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| {
            (
                i["metadata"]["title"].as_str().unwrap().to_owned(),
                i.clone(),
            )
        })
        .collect();
    assert_eq!(
        direct_by_title["Harbor.S01.1080p.WEB-DL"]["decision"]["reasons"],
        json!(["full_season_release"])
    );
    assert_eq!(
        direct_by_title["Harbor.S01E01E02.1080p.WEB-DL"]["decision"]["disposition"],
        "accept"
    );
    assert_eq!(
        direct_by_title["Harbor.S01E01.1080p.WEB-DL"]["decision"]["disposition"],
        "accept"
    );

    // 2. Interactive single-episode search rejects full-season packs; season search accepts.
    let metadata = Arc::new(
        MetadataClient::with_origins("http://127.0.0.1:1/", "http://127.0.0.1:1/").unwrap(),
    );
    let worker = commands::start_with_metadata(db.clone(), client, metadata)
        .await
        .unwrap();

    let ep_req = Uuid::new_v4().to_string();
    let (code, cmd) = send_json(
        &http,
        "POST",
        &format!("{base}/api/v1/search/commands"),
        json!({
            "request_id": ep_req,
            "mode": "interactive",
            "target": {"media_type": "episode", "id": 1},
            "client_selection": {"kind": "default"},
            "priority": "normal"
        }),
    )
    .await;
    assert_eq!(code, 202, "{cmd}");

    let season_req = Uuid::new_v4().to_string();
    let (code, scmd) = send_json(
        &http,
        "POST",
        &format!("{base}/api/v1/search/commands"),
        json!({
            "request_id": season_req,
            "mode": "interactive",
            "target": {"media_type": "episode", "id": 1},
            "season": 1,
            "client_selection": {"kind": "default"},
            "priority": "normal"
        }),
    )
    .await;
    assert_eq!(code, 202, "{scmd}");

    for id in [&ep_req, &season_req] {
        tokio::time::timeout(Duration::from_secs(15), async {
            loop {
                let (_, status) = send_json(
                    &http,
                    "GET",
                    &format!("{base}/api/v1/search/commands/{id}"),
                    Value::Null,
                )
                .await;
                if status["status"] == "succeeded" {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
        .await
        .expect("search command did not finish");
    }

    let (_, ep_results) = send_json(
        &http,
        "GET",
        &format!("{base}/api/v1/search/commands/{ep_req}/results?limit=25&offset=0"),
        Value::Null,
    )
    .await;
    let ep_map: BTreeMap<String, Value> = ep_results["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| {
            (
                i["metadata"]["title"].as_str().unwrap().to_owned(),
                i.clone(),
            )
        })
        .collect();
    assert_eq!(
        ep_map["Harbor.S01.1080p.WEB-DL"]["decision"]["reasons"],
        json!(["full_season_release"])
    );
    assert_eq!(
        ep_map["Harbor.S01E01E02.1080p.WEB-DL"]["decision"]["disposition"],
        "accept"
    );

    // Interactive force-grab (`should_override: true`) can waive `full_season_release`.
    let pack_result_id = ep_map["Harbor.S01.1080p.WEB-DL"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let (code, grabbed) = send_json(
        &http,
        "POST",
        &format!("{base}/api/v1/search/results/{pack_result_id}/grab"),
        json!({"should_override": true}),
    )
    .await;
    assert_eq!(code, 202, "{grabbed}");

    // Explicit season search accepts full season pack without override.
    let (_, season_results) = send_json(
        &http,
        "GET",
        &format!("{base}/api/v1/search/commands/{season_req}/results?limit=25&offset=0"),
        Value::Null,
    )
    .await;
    let season_map: BTreeMap<String, Value> = season_results["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| {
            (
                i["metadata"]["title"].as_str().unwrap().to_owned(),
                i.clone(),
            )
        })
        .collect();
    assert_eq!(
        season_map["Harbor.S01.1080p.WEB-DL"]["decision"]["disposition"], "accept",
        "{season_map:?}"
    );

    worker.shutdown().await;
}

#[tokio::test]
async fn downloaded_scan_enforces_archive_same_episodes_and_anime_absolute_specs() {
    let scratch =
        Scratch(std::env::temp_dir().join(format!("hrrdarr-import-specs-{}", Uuid::new_v4())));
    std::fs::create_dir(&scratch.0).unwrap();
    let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
    let tv_root = scratch.0.join("lib/tv");
    let anime_root = scratch.0.join("lib/anime");
    let mv_root = scratch.0.join("lib/movie");
    std::fs::create_dir_all(&tv_root).unwrap();
    std::fs::create_dir_all(&anime_root).unwrap();
    std::fs::create_dir_all(&mv_root).unwrap();
    write_file(&tv_root.join("s01e01e02.mkv"), b"existing-multi-ep");

    {
        let c = db.connect().await.unwrap();
        seed_library(&c).await;
        c.execute_batch(&format!(
            "UPDATE series SET path='{}' WHERE id=1;
             UPDATE movies SET path='{}' WHERE id=1;
             INSERT INTO episode_files(id,series_id,path) VALUES(10,1,'{}/s01e01e02.mkv');
             UPDATE episodes SET episode_file_id=10 WHERE id IN (1,2);
             INSERT INTO file_metadata(media_type,episode_file_id,quality_id,revision_json)
               VALUES('tv',10,5,'{{\"version\":1,\"real\":0,\"is_repack\":false}}');
             INSERT INTO series(id,title,year,path,monitored) VALUES(2,'Kaze',2020,'{}',1);
             INSERT INTO seasons(series_id,number,monitored) VALUES(2,0,1),(2,1,1);
             INSERT INTO episodes(id,series_id,season,number,title,monitored,runtime,absolute_episode_number,air_date) VALUES
               (21,2,1,1,'Mapped',1,24,1,'2020-01-01'),
               (22,2,1,2,'Unmapped Regular',1,24,NULL,'2020-01-08'),
               (23,2,0,1,'Unmapped Special',1,24,NULL,'2020-01-09');
             INSERT INTO library_settings(media_type,series_id,quality_profile_id,series_type,use_scene_numbering)
               VALUES('tv',2,1,'anime',0);",
            tv_root.display(),
            mv_root.display(),
            tv_root.display(),
            anime_root.display(),
        ))
        .await
        .unwrap();
    }

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let app = commands::router(db.clone())
        .merge(hrrdarr::import::router(db.clone()))
        .merge(hrrdarr::media_files::router(db.clone()));
    let _srv = Server(tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    }));
    let (_, client) = providers::router_with_refresh(db.clone(), None);
    let metadata = Arc::new(
        MetadataClient::with_origins("http://127.0.0.1:1/", "http://127.0.0.1:1/").unwrap(),
    );
    let worker = commands::start_with_metadata(db.clone(), client, metadata)
        .await
        .unwrap();

    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    let run_scan = |domain: &'static str, dir: PathBuf| {
        let http = http.clone();
        let base = base.clone();
        async move {
            let id = Uuid::new_v4();
            let (code, body) = send_json(
                &http,
                "POST",
                &format!("{base}/api/v1/{domain}/downloaded-scan-commands"),
                json!({"id": id, "path": dir, "mode": "copy", "priority": "normal"}),
            )
            .await;
            assert_eq!(code, 202, "{body}");
            tokio::time::timeout(Duration::from_secs(20), async {
                loop {
                    let (_, v) = send_json(
                        &http,
                        "GET",
                        &format!("{base}/api/v1/{domain}/downloaded-scan-commands/{id}"),
                        Value::Null,
                    )
                    .await;
                    if matches!(v["status"].as_str(), Some("succeeded" | "failed")) {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            })
            .await
            .expect("scan did not complete");
            let (_, page) = send_json(
                &http,
                "GET",
                &format!(
                    "{base}/api/v1/{domain}/downloaded-scan-commands/{id}/children?limit=50&offset=0"
                ),
                Value::Null,
            )
            .await;
            page["items"]
                .as_array()
                .unwrap()
                .iter()
                .map(|c| (c["relative_path"].as_str().unwrap().to_owned(), c.clone()))
                .collect::<BTreeMap<String, Value>>()
        }
    };

    // 1. TV scan: explicit archive_file rejection + SameEpisodesImportSpecification.
    let tv_src = scratch.0.join("scan-tv/Harbor.S01.1080p.WEB-DL");
    write_file(&tv_src.join("release.rar"), b"rar");
    write_file(&tv_src.join("release.r00"), b"r00");
    write_file(&tv_src.join("release.zip"), b"zip");
    write_file(&tv_src.join("release.7z"), b"7z");
    write_file(&tv_src.join("readme.nfo"), b"nfo");
    write_file(&tv_src.join("Harbor.S01E01.1080p.WEB-DL.flv"), &wav());
    let tv_children = run_scan("tv", tv_src).await;
    for archive in ["release.rar", "release.r00", "release.zip", "release.7z"] {
        assert_eq!(
            tv_children[archive]["reasons"],
            json!(["archive_file"]),
            "{archive}: {:?}",
            tv_children[archive]
        );
    }
    assert_eq!(
        tv_children["readme.nfo"]["reasons"],
        json!(["unsupported_file_type"])
    );
    assert_eq!(
        tv_children["Harbor.S01E01.1080p.WEB-DL.flv"]["reasons"],
        json!(["episode_file_contains_more_episodes"]),
        "{:?}",
        tv_children["Harbor.S01E01.1080p.WEB-DL.flv"]
    );

    let tv_multi = scratch
        .0
        .join("scan-tv-multi/Harbor.S01E01E02.1080p.WEB-DL");
    write_file(&tv_multi.join("Harbor.S01E01E02.1080p.WEB-DL.flv"), &wav());
    let multi_children = run_scan("tv", tv_multi).await;
    assert_eq!(
        multi_children["Harbor.S01E01E02.1080p.WEB-DL.flv"]["disposition"], "imported",
        "{:?}",
        multi_children["Harbor.S01E01E02.1080p.WEB-DL.flv"]
    );

    // 2. Anime AbsoluteEpisodeNumberSpecification: regular episode missing absolute number is
    //    rejected while season 0 special is accepted.
    let anime_src = scratch.0.join("scan-anime/Kaze.1080p.WEB-DL");
    write_file(&anime_src.join("Kaze.S01E02.1080p.WEB-DL.flv"), &wav());
    write_file(&anime_src.join("Kaze.S00E01.1080p.WEB-DL.flv"), &wav());
    let anime_children = run_scan("tv", anime_src).await;
    assert_eq!(
        anime_children["Kaze.S01E02.1080p.WEB-DL.flv"]["reasons"],
        json!(["episode_absolute_number_unknown"]),
        "{:?}",
        anime_children["Kaze.S01E02.1080p.WEB-DL.flv"]
    );
    assert_eq!(
        anime_children["Kaze.S00E01.1080p.WEB-DL.flv"]["disposition"], "imported",
        "{:?}",
        anime_children["Kaze.S00E01.1080p.WEB-DL.flv"]
    );

    // 3. MultiSeasonPackSpecification, PartialSeason, and SplitEpisodeSpecification emit typed
    //    rejected verdicts during downloaded-folder scans.
    let multi_season = scratch.0.join("scan-ms/Harbor.S01-S03.1080p.WEB-DL");
    write_file(&multi_season.join("Harbor.S01E03.1080p.WEB-DL.flv"), &wav());
    let ms_children = run_scan("tv", multi_season).await;
    assert_eq!(
        ms_children["Harbor.S01E03.1080p.WEB-DL.flv"]["reasons"],
        json!(["multi_season_pack"]),
        "{:?}",
        ms_children["Harbor.S01E03.1080p.WEB-DL.flv"]
    );

    let partial_season = scratch.0.join("scan-ps/Harbor.S01.Part.1.1080p.WEB-DL");
    write_file(
        &partial_season.join("Harbor.S01E03.1080p.WEB-DL.flv"),
        &wav(),
    );
    let ps_children = run_scan("tv", partial_season).await;
    assert_eq!(
        ps_children["Harbor.S01E03.1080p.WEB-DL.flv"]["reasons"],
        json!(["partial_season_pack"]),
        "{:?}",
        ps_children["Harbor.S01E03.1080p.WEB-DL.flv"]
    );

    let split_ep = scratch.0.join("scan-split/Harbor.S01.1080p.WEB-DL");
    write_file(&split_ep.join("Harbor.S01E03a.1080p.WEB-DL.flv"), &wav());
    let split_children = run_scan("tv", split_ep).await;
    assert_eq!(
        split_children["Harbor.S01E03a.1080p.WEB-DL.flv"]["reasons"],
        json!(["split_episode"]),
        "{:?}",
        split_children["Harbor.S01E03a.1080p.WEB-DL.flv"]
    );

    // 4. Anime AbsoluteEpisodeNumberSpecification also triggers under `{absolute}` naming
    //    and recent (<48h) air dates even when no sibling has an absolute number yet.
    let recent_utc = (chrono::Utc::now() - chrono::Duration::hours(2))
        .format("%Y-%m-%d %H:%M:%S")
        .to_string();
    {
        let c = db.connect().await.unwrap();
        let solo_root = scratch.0.join("lib/solo-anime");
        std::fs::create_dir_all(&solo_root).unwrap();
        c.execute_batch(&format!(
            "INSERT INTO series(id,title,year,path,monitored) VALUES(3,'Sora',2025,'{}',1);
             INSERT INTO seasons(series_id,number,monitored) VALUES(3,1,1);
             INSERT INTO episodes(id,series_id,season,number,title,monitored,runtime,absolute_episode_number,air_date,air_date_utc) VALUES
               (31,3,1,1,'Fresh Air',1,24,NULL,'2027-01-02','{recent_utc}'),
               (32,3,1,2,'Old Air',1,24,NULL,'2020-01-02','2020-01-02 00:00:00');
             INSERT INTO library_settings(media_type,series_id,quality_profile_id,series_type,use_scene_numbering)
               VALUES('tv',3,1,'anime',0);",
            solo_root.display(),
        ))
        .await
        .unwrap();
    }
    let recent_src = scratch.0.join("scan-sora-recent/Sora.1080p.WEB-DL");
    write_file(&recent_src.join("Sora.S01E01.1080p.WEB-DL.flv"), &wav());
    let recent_children = run_scan("tv", recent_src).await;
    assert_eq!(
        recent_children["Sora.S01E01.1080p.WEB-DL.flv"]["reasons"],
        json!(["episode_absolute_number_unknown"]),
        "{:?}",
        recent_children["Sora.S01E01.1080p.WEB-DL.flv"]
    );
    {
        let c = db.connect().await.unwrap();
        c.execute(
            "UPDATE naming_settings SET rename_enabled=1, anime_episode_format='{Series Title} - {absolute:000} - {Episode Title}', revision=revision+1 WHERE domain='tv'",
            (),
        )
        .await
        .unwrap();
    }
    let naming_src = scratch.0.join("scan-sora-naming/Sora.1080p.WEB-DL");
    write_file(&naming_src.join("Sora.S01E02.1080p.WEB-DL.flv"), &wav());
    let naming_children = run_scan("tv", naming_src).await;
    assert_eq!(
        naming_children["Sora.S01E02.1080p.WEB-DL.flv"]["reasons"],
        json!(["episode_absolute_number_unknown"]),
        "{:?}",
        naming_children["Sora.S01E02.1080p.WEB-DL.flv"]
    );

    // 5. Movie scan: explicit archive_file rejection for .rar/.zip/.7z vs .txt unsupported.
    let mv_src = scratch.0.join("scan-mv/Harbor.2020.1080p.WEB-DL");
    write_file(&mv_src.join("movie.rar"), b"rar");
    write_file(&mv_src.join("movie.zip"), b"zip");
    write_file(&mv_src.join("movie.7z"), b"7z");
    write_file(&mv_src.join("notes.txt"), b"txt");
    let mv_children = run_scan("movies", mv_src).await;
    for archive in ["movie.rar", "movie.zip", "movie.7z"] {
        assert_eq!(
            mv_children[archive]["reasons"],
            json!(["archive_file"]),
            "{archive}: {:?}",
            mv_children[archive]
        );
    }
    assert_eq!(
        mv_children["notes.txt"]["reasons"],
        json!(["unsupported_file_type"])
    );

    worker.shutdown().await;
}
