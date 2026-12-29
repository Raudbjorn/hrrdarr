//! B2 submission tests:
//! - `api.046`: Usenet delay-profile submission for both TV and Movie (Newznab + SABnzbd).
//! - `api.047`: Release-profile must-contain / must-not-contain / preferred CF scoring
//!   and TV season-pack submission policy (`allow_season_pack_without_all_episodes_aired`).
use super::*;
use std::collections::HashMap;
use std::sync::atomic::AtomicU32;

const SAB_KEY: &str = "fedcba9876543210fedcba9876543210";

#[derive(Default)]
struct UsenetPeer {
    origin: Mutex<String>,
    queue: Mutex<Vec<Value>>,
    adds: Mutex<Vec<(String, String)>>,
    next_id: AtomicU32,
    feed_version: AtomicU32,
}

async fn usenet_peer(
    State(s): State<Arc<UsenetPeer>>,
    OriginalUri(uri): OriginalUri,
    body: Bytes,
) -> Response {
    let mut q: HashMap<String, String> =
        url::form_urlencoded::parse(uri.query().unwrap_or("").as_bytes())
            .into_owned()
            .collect();
    match uri.path() {
        "/" | "/api" => {
            if q.get("t").is_some_and(|v| v == "caps") {
                return r#"<caps><limits max="100" default="100"/><searching><search available="yes" supportedParams="q"/><tv-search available="yes" supportedParams="q,tvdbid,season,ep"/><movie-search available="yes" supportedParams="q,tmdbid"/></searching><categories><category id="5000"><subcat id="5030"/></category><category id="2000"><subcat id="2030"/></category></categories></caps>"#.into_response();
            }
            let tv = q.get("cat").is_some_and(|v| v.contains("5030"));
            let ver = s.feed_version.load(Ordering::SeqCst);
            let (title, cat, id) = match (tv, ver) {
                (true, 0) => ("Harbor.S01E01.1080p.WEB-DL", 5030, "tv1"),
                (false, 0) => ("Harbor.2020.1080p.WEB-DL", 2030, "mv1"),
                (true, _) => ("Harbor.S01E02.1080p.WEB-DL", 5030, "tv2"),
                (false, _) => ("Beacon.2021.1080p.WEB-DL", 2030, "mv2"),
            };
            let published = (chrono::Utc::now() - chrono::Duration::minutes(1)).to_rfc2822();
            let link = format!(
                "{}/getnzb/{id}.nzb?apikey=PRIVATE_RSS_LOCATOR",
                s.origin.lock().unwrap()
            );
            format!(
                r#"<rss version="2.0" xmlns:newznab="http://www.newznab.com/DTD/2010/feeds/attributes/"><channel><item><title>{title}</title><guid isPermaLink="false">PRIVATE_RSS_GUID-{id}-{ver}</guid><pubDate>{published}</pubDate><link>{link}</link><enclosure url="{link}" length="1073741824" type="application/x-nzb"/><newznab:attr name="category" value="{cat}"/><newznab:attr name="size" value="1073741824"/></item></channel></rss>"#
            )
            .into_response()
        }
        p if p.starts_with("/getnzb/") => {
            "<nzb><file><segments><segment bytes='1' number='1'>sample@invalid</segment></segments></file></nzb>".into_response()
        }
        "/sabnzbd/api" => {
            if !body.is_empty() && q.get("mode").map(String::as_str) != Some("addfile") {
                q.extend(url::form_urlencoded::parse(&body).into_owned());
            }
            let mode = q.get("mode").map(String::as_str).unwrap_or("");
            if mode == "version" {
                return axum::Json(json!({"version": "4.5.1"})).into_response();
            }
            if q.get("apikey").map(String::as_str) != Some(SAB_KEY) {
                return "error: API Key Incorrect\n".into_response();
            }
            match mode {
                "get_cats" => axum::Json(json!({"categories": ["*", "movies", "tv"]})).into_response(),
                "get_config" => axum::Json(json!({
                    "config": {
                        "misc": {"complete_dir": "/remote", "history_retention_option": "all", "enable_tv_sorting": 0, "enable_movie_sorting": 0, "enable_date_sorting": 0},
                        "categories": [{"name": "*", "dir": ""}, {"name": "tv", "dir": "tv"}, {"name": "movies", "dir": "movies"}],
                        "sorters": []
                    }
                }))
                .into_response(),
                "queue" => {
                    let slots: Vec<_> = s
                        .queue
                        .lock()
                        .unwrap()
                        .iter()
                        .filter(|slot| {
                            q.get("cat")
                                .is_none_or(|c| slot["cat"].as_str().is_some_and(|v| v.eq_ignore_ascii_case(c)))
                                && q.get("nzo_ids")
                                    .is_none_or(|ids| ids.split(',').any(|id| slot["nzo_id"] == id))
                        })
                        .cloned()
                        .collect();
                    axum::Json(json!({"queue": {"status": "Downloading", "paused": false, "noofslots": slots.len(), "slots": slots}})).into_response()
                }
                "history" => axum::Json(json!({"history": {"noofslots": 0, "slots": []}})).into_response(),
                "addurl" | "addfile" => {
                    let cat = q.get("cat").cloned().unwrap_or_default();
                    let name = q.get("nzbname").cloned().unwrap_or_default();
                    let nzo = format!(
                        "SABnzbd_nzo_{:06}",
                        s.next_id.fetch_add(1, Ordering::SeqCst) + 1
                    );
                    s.queue.lock().unwrap().push(json!({
                        "status": "Downloading",
                        "index": 0,
                        "password": "",
                        "avg_age": "1d",
                        "script": "None",
                        "mb": "1.00",
                        "mbleft": "0.50",
                        "mbmissing": "0.0",
                        "size": "1 MB",
                        "sizeleft": "0.5 MB",
                        "filename": name,
                        "labels": [],
                        "priority": "Normal",
                        "cat": cat,
                        "timeleft": "0:00:05",
                        "percentage": "50",
                        "nzo_id": nzo,
                        "unpackopts": "3"
                    }));
                    s.adds.lock().unwrap().push((cat, name));
                    axum::Json(json!({"status": true, "nzo_ids": [nzo]})).into_response()
                }
                _ => axum::Json(json!({"status": false, "error": "unexpected mode"})).into_response(),
            }
        }
        _ => (StatusCode::NOT_FOUND, "unexpected usenet request").into_response(),
    }
}

async fn defer_background(db: &Database) {
    db.connect()
        .await
        .unwrap()
        .execute_batch(
            "UPDATE download_refresh_schedules SET next_run_at=unixepoch()+3600;
             UPDATE backup_settings SET next_backup_at=unixepoch()+86400;
             UPDATE health_lifecycle SET grace_due_at=unixepoch()+86400,next_scheduled_at=unixepoch()+86400;
             UPDATE health_checks SET due_at=unixepoch()+3600 WHERE due_at IS NOT NULL;",
        )
        .await
        .unwrap();
}

async fn drive_idle(db: &Database, driver: &commands::Driver, max_steps: usize) {
    db.connect()
        .await
        .unwrap()
        .execute(
            "UPDATE health_checks SET due_at=unixepoch()+3600 WHERE due_at IS NOT NULL",
            (),
        )
        .await
        .unwrap();
    for _ in 0..max_steps {
        if !driver.step().await.unwrap() {
            break;
        }
    }
}

async fn put_delay_profile(base: &str, media: &str, settings: Value) {
    let path = format!("/api/v1/{media}/delay-profiles");
    let (status, catalog) = request(base, "GET", &path, Value::Null).await;
    assert_eq!(status, 200, "{catalog}");
    let global = catalog["profiles"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["is_global"] == true)
        .unwrap();
    let (status, updated) = request(
        base,
        "PUT",
        &format!("{path}/{}", global["id"]),
        json!({"revision": catalog["revision"], "profile": {"tag_ids": [], "settings": settings}}),
    )
    .await;
    assert_eq!(status, 200, "{updated}");
}

#[tokio::test]
async fn usenet_delay_profile_governs_tv_and_movie_submission_to_sabnzbd() {
    let scratch = Scratch(
        std::env::temp_dir().join(format!("hrrdarr-usenet-delay-{}", uuid::Uuid::new_v4())),
    );
    std::fs::create_dir(&scratch.0).unwrap();
    let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
    seed(&db).await;
    // Add Episode 2 and Movie 2 for the protocol-disabled phase.
    db.connect()
        .await
        .unwrap()
        .execute_batch(
            "INSERT INTO episodes(id,series_id,season,number,title,monitored,runtime,air_date_utc)
               VALUES(2,1,1,2,'Second',1,45,'2020-01-08 00:00:00');
             INSERT INTO movie_metadata(id,tmdb_id,title,year,runtime,digital_release)
               VALUES(2,202,'Beacon',2021,100,'2020-01-01 00:00:00');
             INSERT INTO movies(id,metadata_id,path,monitored) VALUES(2,2,'/owned-fictional-beacon',1);
             INSERT INTO library_settings(media_type,movie_id,quality_profile_id,minimum_availability)
               VALUES('movies',2,2,'released');",
        )
        .await
        .unwrap();

    let peer = Arc::new(UsenetPeer::default());
    let (origin, _peer_server) = serve(
        axum::Router::new()
            .fallback(usenet_peer)
            .with_state(peer.clone()),
    )
    .await;
    *peer.origin.lock().unwrap() = origin.clone();
    let (base, _server, client) = app(db.clone()).await;

    let (code, newznab) = request(
        &base,
        "POST",
        "/api/v1/providers",
        json!({
            "name": "Owned Newznab",
            "enabled": true,
            "priority": 1,
            "settings": {
                "implementation": "newznab",
                "endpoint": origin,
                "tv": {"categories": [5030], "anime_categories": []},
                "movies": {"categories": [2030]}
            }
        }),
    )
    .await;
    assert_eq!(code, 201, "{newznab}");
    let (code, sab) = request(
        &base,
        "POST",
        "/api/v1/providers",
        json!({
            "name": "Owned SABnzbd",
            "enabled": true,
            "priority": 1,
            "credentials": {"kind": "api_key", "api_key": SAB_KEY},
            "settings": {
                "implementation": "sabnzbd",
                "endpoint": format!("{origin}/sabnzbd"),
                "tv": {"category": "tv", "recent_priority": "high", "older_priority": "low"},
                "movies": {"category": "movies", "recent_priority": "force", "older_priority": "normal"}
            }
        }),
    )
    .await;
    assert_eq!(code, 201, "{sab}");
    let driver = commands::start_driven(db.clone(), client).await.unwrap();
    defer_background(&db).await;

    for media in ["tv", "movies"] {
        // Phase 1: 60-minute Usenet delay with Torrent preferred parks the 1-minute-old NZB.
        put_delay_profile(
            &base,
            media,
            json!({
                "torrent_delay_minutes": 0,
                "usenet_delay_minutes": 60,
                "enable_torrent": true,
                "enable_usenet": true,
                "preferred_protocol": "torrent",
                "bypass_if_highest_quality": false,
                "bypass_if_above_custom_format_score": false,
                "minimum_custom_format_score": 0
            }),
        )
        .await;
        let cmd = enqueue(&base, target(&newznab, &sab, media)).await;
        drive_idle(&db, &driver, 6).await;
        let (_, page) = request(
            &base,
            "GET",
            &format!(
                "/api/v1/rss/candidates?command_id={}",
                cmd["id"].as_str().unwrap()
            ),
            Value::Null,
        )
        .await;
        let parked = &page["items"][0];
        assert_eq!(parked["status"], "pending", "{media}: {parked}");
        assert_eq!(
            parked["reasons"],
            json!(["configured_delay"]),
            "{media}: {parked}"
        );
        assert!(
            parked["not_before"].as_i64().unwrap() > chrono::Utc::now().timestamp() + 3000,
            "{media}: {parked}"
        );
        assert!(
            !peer
                .adds
                .lock()
                .unwrap()
                .iter()
                .any(|(cat, _)| cat == media),
            "delayed {media} NZB must not submit to SABnzbd"
        );

        // Phase 2: Switching preferred_protocol to Usenet + bypass_if_highest_quality wakes
        // and submits the highest-allowed 1080p NZB to SABnzbd.
        put_delay_profile(
            &base,
            media,
            json!({
                "torrent_delay_minutes": 0,
                "usenet_delay_minutes": 60,
                "enable_torrent": true,
                "enable_usenet": true,
                "preferred_protocol": "usenet",
                "bypass_if_highest_quality": true,
                "bypass_if_above_custom_format_score": false,
                "minimum_custom_format_score": 0
            }),
        )
        .await;
        drive_idle(&db, &driver, 10).await;
        let (_, observed) = request(
            &base,
            "GET",
            &format!("/api/v1/rss/candidates/{}", parked["id"].as_str().unwrap()),
            Value::Null,
        )
        .await;
        assert_eq!(observed["status"], "observed", "{media}: {observed}");
        assert_eq!(
            peer.adds
                .lock()
                .unwrap()
                .iter()
                .filter(|(cat, _)| cat == media)
                .count(),
            1,
            "SABnzbd received exactly one {media} submission"
        );
    }

    // Phase 3: Disabling Usenet rejects fresh NZB offers in both domains with `protocol_disabled`.
    peer.feed_version.store(1, Ordering::SeqCst);
    for media in ["tv", "movies"] {
        put_delay_profile(
            &base,
            media,
            json!({
                "torrent_delay_minutes": 0,
                "usenet_delay_minutes": 0,
                "enable_torrent": true,
                "enable_usenet": false,
                "preferred_protocol": "torrent",
                "bypass_if_highest_quality": false,
                "bypass_if_above_custom_format_score": false,
                "minimum_custom_format_score": 0
            }),
        )
        .await;
        let cmd = enqueue(&base, target(&newznab, &sab, media)).await;
        drive_idle(&db, &driver, 6).await;
        let (_, page) = request(
            &base,
            "GET",
            &format!(
                "/api/v1/rss/candidates?command_id={}",
                cmd["id"].as_str().unwrap()
            ),
            Value::Null,
        )
        .await;
        let rejected = &page["items"][0];
        assert_eq!(rejected["status"], "rejected", "{media}: {rejected}");
        assert_eq!(
            rejected["reasons"],
            json!(["protocol_disabled"]),
            "{media}: {rejected}"
        );
    }
    assert_eq!(
        peer.adds.lock().unwrap().len(),
        2,
        "no disabled-protocol submissions"
    );
}

#[tokio::test]
async fn release_profile_restrictions_and_tv_season_pack_submission() {
    // Part A: must-contain (`required`), must-not-contain (`ignored`), and preferred CF ranking
    // drive real submission in BOTH TV and Movie.
    for media in ["tv", "movies"] {
        let scratch = Scratch(
            std::env::temp_dir().join(format!("hrrdarr-rp-{media}-{}", uuid::Uuid::new_v4())),
        );
        std::fs::create_dir(&scratch.0).unwrap();
        let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
        seed(&db).await;
        let state = Arc::new(Remote::default());
        let (endpoint, _peer) = serve(
            axum::Router::new()
                .fallback(remote)
                .with_state(state.clone()),
        )
        .await;
        *state.endpoint.lock().unwrap() = endpoint.clone();

        let key = Arc::new(providers::CredentialKey::from_hex(&"11".repeat(32)).unwrap());
        let (prov_router, client) = providers::router_with_refresh(db.clone(), Some(key));
        let (base, _server) = serve(
            prov_router
                .merge(commands::router(db.clone()))
                .merge(hrrdarr::search::router(db.clone(), client.clone()))
                .merge(hrrdarr::delay_profiles::router(db.clone()))
                .merge(hrrdarr::release_profiles::router(db.clone()))
                .merge(hrrdarr::custom_formats::router(db.clone()))
                .merge(hrrdarr::quality_profiles::router(db.clone())),
        )
        .await;
        let (indexer, download) = providers(&base, &endpoint).await;

        let mut rp = json!({
            "name": "Strict terms",
            "enabled": true,
            "required": ["TRUSTED"],
            "ignored": ["WATERMARK"],
            "tag_ids": [],
            "indexers": []
        });
        if media == "tv" {
            rp["excluded_tag_ids"] = json!([]);
            rp["air_date_restriction"] = json!(false);
            rp["air_date_grace_period_days"] = json!(0);
            rp["allow_season_pack_without_all_episodes_aired"] = json!(false);
        }
        let (code, created_rp) = request(
            &base,
            "POST",
            &format!("/api/v1/{media}/release-profiles"),
            json!({"revision": 1, "profile": rp}),
        )
        .await;
        assert_eq!(code, 201, "{created_rp}");

        // Preferred term scoring via Custom Format (+50 for "GOLD") on the domain's quality profile.
        let (code, cf) = request(
            &base,
            "POST",
            &format!("/api/v1/{media}/custom-formats"),
            json!({
                "name": "Gold Preferred",
                "include_when_renaming": false,
                "specifications": [{
                    "name": "Gold token",
                    "negate": false,
                    "required": true,
                    "condition": {
                        "kind": "release_title",
                        "pattern": "GOLD"
                    }
                }]
            }),
        )
        .await;
        assert_eq!(code, 201, "{cf}");
        let profile_id = if media == "tv" { 1 } else { 2 };
        db.connect()
            .await
            .unwrap()
            .execute(
                "INSERT INTO quality_profile_format_scores(profile_id,media_type,format_id,score) VALUES(?,?,?,50)",
                libsql::params![profile_id, media, cf["id"].as_i64().unwrap()],
            )
            .await
            .unwrap();

        let (stem, cat) = if media == "tv" {
            ("Harbor.S01E01.1080p.WEB-DL", 5030)
        } else {
            ("Harbor.2020.1080p.WEB-DL", 2030)
        };
        let missing_req = format!("{stem}-PLAIN");
        let ignored_hit = format!("{stem}.TRUSTED.WATERMARK");
        let plain_ok = format!("{stem}.TRUSTED");
        let gold_ok = format!("{stem}.TRUSTED.GOLD");
        let gold_hash = "9".repeat(40);
        *state.feed_override.lock().unwrap() = Some((missing_req.clone(), "6".repeat(40)));
        *state.extra_feed.lock().unwrap() = [
            (&ignored_hit, "7".repeat(40)),
            (&plain_ok, "8".repeat(40)),
            (&gold_ok, gold_hash.clone()),
        ]
        .into_iter()
        .map(|(title, hash)| {
            format!(
                r#"<item><title>{title}</title><guid>PRIVATE_RSS_GUID-{hash}</guid><pubDate>Mon, 01 Jan 2024 12:00:00 +0000</pubDate><link>{endpoint}/torrent?passkey=PRIVATE_RSS_LOCATOR</link><torznab:attr name="magneturl" value="magnet:?xt=urn:btih:{hash}"/><torznab:attr name="category" value="{cat}"/><torznab:attr name="size" value="1073741824"/></item>"#
            )
        })
        .collect();

        let driver = commands::start_driven(db.clone(), client).await.unwrap();
        defer_background(&db).await;
        let cmd = enqueue(&base, target(&indexer, &download, media)).await;
        let cmd_path = format!("/api/v1/rss/commands/{}", cmd["id"].as_str().unwrap());
        for _ in 0..16 {
            let (_, current) = request(&base, "GET", &cmd_path, Value::Null).await;
            if !matches!(current["status"].as_str(), Some("queued" | "running")) {
                break;
            }
            if current["next_attempt_at"].as_i64().unwrap_or(0) > chrono::Utc::now().timestamp() {
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
            let _ = driver.step().await.unwrap();
        }
        let c = db.connect().await.unwrap();
        for _ in 0..16 {
            if scalar(
                &c,
                "SELECT count(*) FROM rss_candidates WHERE status IN ('pending','prepared')",
            )
            .await
                == 0
            {
                break;
            }
            let _ = driver.step().await.unwrap();
        }

        let (_, page) = request(
            &base,
            "GET",
            "/api/v1/rss/candidates?limit=100",
            Value::Null,
        )
        .await;
        let by_title: HashMap<String, Value> = page["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| (r["title"].as_str().unwrap().to_owned(), r.clone()))
            .collect();
        assert_eq!(by_title[&missing_req]["status"], "rejected");
        assert_eq!(
            by_title[&missing_req]["reasons"],
            json!(["release_required_term_missing"])
        );
        assert_eq!(by_title[&ignored_hit]["status"], "rejected");
        assert_eq!(
            by_title[&ignored_hit]["reasons"],
            json!(["release_ignored_term"])
        );
        assert_eq!(
            by_title[&gold_ok]["status"], "observed",
            "{:?}",
            by_title[&gold_ok]
        );
        assert_eq!(by_title[&plain_ok]["status"], "rejected");
        assert_eq!(by_title[&plain_ok]["error_code"], "target_conflict");
        assert_eq!(*state.adds.lock().unwrap(), vec![gold_hash]);
    }

    // Part B: TV season-pack submission policy (`allow_season_pack_without_all_episodes_aired`).
    let case = CapacityCase::new().await;
    case.c
        .execute_batch(
            "INSERT INTO episodes(id,series_id,season,number,title,monitored,runtime,air_date_utc)
               VALUES(2,1,1,2,'Unaired Finale',1,45,'2099-01-01 00:00:00');",
        )
        .await
        .unwrap();
    let pack_title = "Harbor.S01.1080p.WEB-DL";
    *case.remote.feed_override.lock().unwrap() = Some((pack_title.into(), "a".repeat(40)));
    case.run("tv").await;
    for _ in 0..4 {
        let _ = case.driver.step().await.unwrap();
    }
    let blocked = outcomes(&case).await;
    assert_eq!(blocked[pack_title]["status"], "rejected", "{blocked:?}");
    assert_eq!(
        blocked[pack_title]["reasons"],
        json!(["season_pack_not_aired"])
    );
    assert!(case.remote.adds.lock().unwrap().is_empty());

    // Opt in via TV release profile -> season pack is accepted, submitted, and links all episodes.
    let (code, created) = request(
        &case.base,
        "POST",
        "/api/v1/tv/release-profiles",
        json!({
            "revision": 1,
            "profile": {
                "name": "Allow unaired season packs",
                "enabled": true,
                "required": [],
                "ignored": [],
                "tag_ids": [],
                "excluded_tag_ids": [],
                "indexers": [],
                "air_date_restriction": false,
                "air_date_grace_period_days": 0,
                "allow_season_pack_without_all_episodes_aired": true
            }
        }),
    )
    .await;
    assert_eq!(code, 201, "{created}");
    let allowed_hash = "b".repeat(40);
    *case.remote.feed_override.lock().unwrap() = Some((pack_title.into(), allowed_hash.clone()));
    case.run("tv").await;
    for _ in 0..8 {
        if scalar(
            &case.c,
            "SELECT count(*) FROM rss_candidates WHERE status IN ('pending','prepared')",
        )
        .await
            == 0
        {
            break;
        }
        let _ = case.driver.step().await.unwrap();
    }
    assert_eq!(*case.remote.adds.lock().unwrap(), vec![allowed_hash]);
    assert_eq!(
        scalar(
            &case.c,
            "SELECT count(*) FROM rss_candidate_episodes e JOIN rss_candidates c ON c.id=e.candidate_id WHERE c.status='observed' AND e.episode_id IN (1,2)"
        )
        .await,
        2,
        "submitted season pack owns both aired and unaired episodes"
    );
}
