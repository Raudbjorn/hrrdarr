//! Multi-indexer grouped search, TV season-pack acquisition, and interactive grab
//! match-override tests (`api.042`, `grb.003`, `cmd.005–006`, `cmd.020–021`).
use super::*;
use std::sync::atomic::{AtomicBool, AtomicUsize};

#[derive(Clone)]
struct MockOffer {
    title: String,
    hash: String,
    category: u32,
}

#[derive(Default)]
struct MultiPeer {
    idx_a_offers: Mutex<Vec<MockOffer>>,
    idx_b_offers: Mutex<Vec<MockOffer>>,
    idx_a_fail: AtomicBool,
    delay_ms: AtomicUsize,
    inflight: AtomicUsize,
    max_inflight: AtomicUsize,
    idx_a_requests: Mutex<Vec<String>>,
    idx_b_requests: Mutex<Vec<String>>,
    adds: Mutex<Vec<String>>,
    items: Mutex<Vec<Value>>,
}

fn caps_xml() -> &'static str {
    r#"<caps><limits max="100" default="100"/><searching><search available="yes" supportedParams="q"/><tv-search available="yes" supportedParams="q,tvdbid,season,ep"/><movie-search available="yes" supportedParams="q,tmdbid"/></searching><categories><category id="5000"><subcat id="5030"/></category><category id="2000"><subcat id="2030"/></category></categories></caps>"#
}

fn feed_xml(offers: &[MockOffer], category: u32, season_only: Option<bool>) -> String {
    let items: String = offers
        .iter()
        .filter(|o| o.category == category)
        .filter(|o| match season_only {
            Some(true) => !o.title.contains("E0"),
            Some(false) => o.title.contains("E0"),
            None => true,
        })
        .map(|o| {
            format!(
                r#"<item><title>{}</title><guid>PRIVATE_RSS_GUID-{}</guid><pubDate>Mon, 01 Jan 2024 12:00:00 +0000</pubDate><link>magnet:?xt=urn:btih:{}</link><torznab:attr name="magneturl" value="magnet:?xt=urn:btih:{}"/><torznab:attr name="category" value="{}"/><torznab:attr name="size" value="1073741824"/></item>"#,
                o.title, o.hash, o.hash, o.hash, o.category
            )
        })
        .collect();
    format!(
        r#"<rss xmlns:torznab="http://torznab.com/schemas/2015/feed"><channel>{items}</channel></rss>"#
    )
}

async fn multi_peer(
    State(s): State<Arc<MultiPeer>>,
    method: Method,
    OriginalUri(uri): OriginalUri,
    body: Bytes,
) -> Response {
    let q: std::collections::HashMap<_, _> =
        url::form_urlencoded::parse(uri.query().unwrap_or("").as_bytes())
            .into_owned()
            .collect();
    let path = uri.path();
    if path.starts_with("/idx-a") || path.starts_with("/idx-b") {
        let is_a = path.starts_with("/idx-a");
        if is_a {
            s.idx_a_requests.lock().unwrap().push(uri.to_string());
            if s.idx_a_fail.load(Ordering::SeqCst) {
                return StatusCode::INTERNAL_SERVER_ERROR.into_response();
            }
        } else {
            s.idx_b_requests.lock().unwrap().push(uri.to_string());
        }
        if q.get("t").is_some_and(|v| v == "caps") {
            return caps_xml().into_response();
        }
        let tv = q.get("cat").is_some_and(|v| v.contains("5030"));
        let cat = if tv { 5030 } else { 2030 };
        let current = s.inflight.fetch_add(1, Ordering::SeqCst) + 1;
        s.max_inflight.fetch_max(current, Ordering::SeqCst);
        let delay = s.delay_ms.load(Ordering::SeqCst);
        if delay != 0 {
            tokio::time::sleep(Duration::from_millis(delay as u64)).await;
        }
        let season_filter = if tv && q.get("t").is_some_and(|v| v == "tvsearch") {
            Some(!q.contains_key("ep"))
        } else {
            None
        };
        let list = if is_a {
            s.idx_a_offers.lock().unwrap().clone()
        } else {
            s.idx_b_offers.lock().unwrap().clone()
        };
        // Filter by requested season number when tvsearch specifies season=N.
        let filtered: Vec<_> = if let Some(season) = q.get("season") {
            let tag = format!("S{:02}", season.parse::<u32>().unwrap_or(0));
            list.into_iter()
                .filter(|o| o.title.contains(&tag) || o.title.starts_with("Unknown."))
                .collect()
        } else {
            list
        };
        let season_only = if filtered.iter().any(|o| o.title.starts_with("Unknown.")) {
            None
        } else {
            season_filter
        };
        s.inflight.fetch_sub(1, Ordering::SeqCst);
        return feed_xml(&filtered, cat, season_only).into_response();
    }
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
    if path.ends_with("torrents/info") {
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
    if path.ends_with("torrents/add") {
        assert_eq!(method, Method::POST);
        let fields: std::collections::HashMap<_, _> =
            url::form_urlencoded::parse(&body).into_owned().collect();
        let magnet = url::Url::parse(fields.get("urls").expect("magnet")).unwrap();
        let selected = magnet
            .query_pairs()
            .find(|(k, _)| k == "xt")
            .unwrap()
            .1
            .strip_prefix("urn:btih:")
            .unwrap()
            .to_string();
        s.adds.lock().unwrap().push(selected.clone());
        s.items
            .lock()
            .unwrap()
            .push(item(&selected, fields.get("category").unwrap()));
        return "Ok.".into_response();
    }
    (StatusCode::NOT_FOUND, "unexpected multi-peer request").into_response()
}

async fn add_torznab(base: &str, name: &str, endpoint: &str, priority: i64) -> Value {
    let (code, value) = request(
        base,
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
    assert_eq!(code, 201, "{value}");
    value
}

async fn add_qbit(base: &str, endpoint: &str) -> Value {
    let (code, value) = request(
        base,
        "POST",
        "/api/v1/providers",
        json!({
            "name": "qbit",
            "enabled": true,
            "priority": 1,
            "settings": {
                "implementation": "qbittorrent",
                "endpoint": endpoint,
                "tv": {"category": "tv", "imported_category": null, "recent_priority": 0, "older_priority": 0},
                "movies": {"category": "movies", "imported_category": null, "recent_priority": 0, "older_priority": 0}
            }
        }),
    )
    .await;
    assert_eq!(code, 201, "{value}");
    value
}

async fn step_until_idle(db: &Database, driver: &commands::Driver, max_steps: usize) {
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

#[tokio::test]
async fn multi_indexer_search_fans_out_ranks_across_indexers_and_falls_back_on_outage() {
    let scratch = Scratch(
        std::env::temp_dir().join(format!("hrrdarr-multi-search-{}", uuid::Uuid::new_v4())),
    );
    std::fs::create_dir(&scratch.0).unwrap();
    let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
    seed(&db).await;
    let peer = Arc::new(MultiPeer::default());
    peer.delay_ms.store(20, Ordering::SeqCst);
    let (remote_base, _remote) = serve(
        axum::Router::new()
            .fallback(multi_peer)
            .with_state(peer.clone()),
    )
    .await;
    let (base, _api, client) = app(db.clone()).await;
    let idx_a = add_torznab(&base, "IdxA", &format!("{remote_base}/idx-a"), 1).await;
    let idx_b = add_torznab(&base, "IdxB", &format!("{remote_base}/idx-b"), 2).await;
    let _qbit = add_qbit(&base, &format!("{remote_base}/qbit")).await;
    let driver = capacity_driver(&db, client).await;

    let tv_720 = "a".repeat(40);
    let tv_1080 = "b".repeat(40);
    let mv_720 = "c".repeat(40);
    let mv_1080 = "d".repeat(40);
    *peer.idx_a_offers.lock().unwrap() = vec![
        MockOffer {
            title: "Harbor.S01E01.720p.WEB-DL".into(),
            hash: tv_720.clone(),
            category: 5030,
        },
        MockOffer {
            title: "Harbor.2020.720p.WEB-DL".into(),
            hash: mv_720.clone(),
            category: 2030,
        },
    ];
    *peer.idx_b_offers.lock().unwrap() = vec![
        MockOffer {
            title: "Harbor.S01E01.1080p.WEB-DL".into(),
            hash: tv_1080.clone(),
            category: 5030,
        },
        MockOffer {
            title: "Harbor.2020.1080p.WEB-DL".into(),
            hash: mv_1080.clone(),
            category: 2030,
        },
    ];

    for (tv, expected_winner) in [(true, &tv_1080), (false, &mv_1080)] {
        let target = json!({"media_type": if tv { "episode" } else { "movie" }, "id": 1});
        // 1) Interactive explicit multi-indexer list ranks 1080p from IdxB ahead of 720p from IdxA.
        let inter_req = uuid::Uuid::new_v4();
        let inter_body = json!({
            "request_id": inter_req,
            "mode": "interactive",
            "target": target,
            "indexers": [
                {"indexer_id": idx_a["id"], "indexer_revision": idx_a["revision"]},
                {"indexer_id": idx_b["id"], "indexer_revision": idx_b["revision"]}
            ],
            "client_selection": {"kind": "default"},
            "priority": "high"
        });
        let (code, inter) =
            request(&base, "POST", "/api/v1/search/commands", inter_body.clone()).await;
        assert_eq!(code, 202, "{inter}");
        // Replaying the multi-indexer request_id with identical indexers is 202; colliding
        // with a single-indexer payload targeting primary IdxA must return 409 conflict.
        assert_eq!(
            request(&base, "POST", "/api/v1/search/commands", inter_body)
                .await
                .0,
            202
        );
        assert_eq!(
            request(
                &base,
                "POST",
                "/api/v1/search/commands",
                json!({
                    "request_id": inter_req,
                    "mode": "interactive",
                    "target": target,
                    "indexer_id": idx_a["id"],
                    "indexer_revision": idx_a["revision"],
                    "client_selection": {"kind": "default"},
                    "priority": "high"
                })
            )
            .await
            .0,
            409
        );
        let inter_id = inter["id"].as_str().unwrap();
        assert_eq!(
            capacity_value(
                &db,
                &format!(
                    "SELECT count(*) FROM search_command_indexers WHERE command_id='{inter_id}'"
                )
            )
            .await,
            2
        );
        step_until_idle(&db, &driver, 4).await;
        let done = command_row(&base, &inter["id"]).await;
        assert_eq!(done["status"], "succeeded", "{done}");
        let items = offers(&base, &inter["id"]).await;
        assert_eq!(items.len(), 2, "{items:?}");
        assert_eq!(items[0]["indexer_id"], idx_b["id"], "{items:?}");
        assert_eq!(items[0]["indexer_name"], "IdxB", "{items:?}");
        assert_eq!(items[1]["indexer_id"], idx_a["id"], "{items:?}");
        assert_eq!(items[1]["indexer_name"], "IdxA", "{items:?}");
        assert_eq!(
            capacity_value(
                &db,
                &format!("SELECT count(*) FROM search_result_sources s JOIN search_results r ON r.id=s.result_id WHERE r.command_id='{inter_id}'")
            )
            .await,
            2
        );

        // 2) Single-indexer outage fallback: IdxA returns 500 while IdxB succeeds.
        peer.idx_a_fail.store(true, Ordering::SeqCst);
        let (code, fallback) = request(
            &base,
            "POST",
            "/api/v1/search/commands",
            json!({
                "request_id": uuid::Uuid::new_v4(),
                "mode": "interactive",
                "target": target,
                "client_selection": {"kind": "default"},
                "priority": "high"
            }),
        )
        .await;
        assert_eq!(code, 202, "{fallback}");
        step_until_idle(&db, &driver, 4).await;
        let fallback_done = command_row(&base, &fallback["id"]).await;
        assert_eq!(fallback_done["status"], "succeeded", "{fallback_done}");
        let fb_items = offers(&base, &fallback["id"]).await;
        assert_eq!(fb_items.len(), 1, "{fb_items:?}");
        assert_eq!(fb_items[0]["indexer_id"], idx_b["id"]);
        peer.idx_a_fail.store(false, Ordering::SeqCst);
        // Clear IdxA failure backoff via real Test route.
        let (code, tested) = request(
            &base,
            "POST",
            &format!("/api/v1/providers/{}/test", idx_a["id"].as_str().unwrap()),
            Value::Null,
        )
        .await;
        assert_eq!(code, 200, "{tested}");

        // 3) Backwards-compatible explicit single `indexer_id` queries ONLY IdxA.
        peer.idx_a_requests.lock().unwrap().clear();
        peer.idx_b_requests.lock().unwrap().clear();
        let (code, single) = request(
            &base,
            "POST",
            "/api/v1/search/commands",
            json!({
                "request_id": uuid::Uuid::new_v4(),
                "mode": "interactive",
                "target": target,
                "indexer_id": idx_a["id"],
                "indexer_revision": idx_a["revision"],
                "client_selection": {"kind": "default"},
                "priority": "high"
            }),
        )
        .await;
        assert_eq!(code, 202, "{single}");
        let single_id = single["id"].as_str().unwrap();
        assert_eq!(
            capacity_value(
                &db,
                &format!(
                    "SELECT count(*) FROM search_command_indexers WHERE command_id='{single_id}'"
                )
            )
            .await,
            0,
            "single explicit indexer stays on the legacy single-source path"
        );
        step_until_idle(&db, &driver, 4).await;
        assert!(!peer.idx_a_requests.lock().unwrap().is_empty());
        assert!(peer.idx_b_requests.lock().unwrap().is_empty());

        // 4) Automatic search with omitted `indexer_id` fans out to all enabled indexers,
        //    picks 1080p from IdxB across indexers, and submits ONLY IdxB's hash.
        let (code, auto) = request(
            &base,
            "POST",
            "/api/v1/search/commands",
            json!({
                "request_id": uuid::Uuid::new_v4(),
                "mode": "automatic",
                "target": target,
                "client_selection": {"kind": "default"},
                "priority": "high"
            }),
        )
        .await;
        assert_eq!(code, 202, "{auto}");
        step_until_idle(&db, &driver, 8).await;
        let auto_done = command_row(&base, &auto["id"]).await;
        assert_eq!(auto_done["status"], "succeeded", "{auto_done}");
        assert_eq!(
            auto_done["selected_candidate_status"], "observed",
            "{auto_done}"
        );
        assert!(
            peer.adds.lock().unwrap().contains(expected_winner),
            "winner {expected_winner} must be submitted"
        );
    }
    assert_eq!(
        *peer.adds.lock().unwrap(),
        vec![tv_1080, mv_1080],
        "only the cross-indexer winning offers are submitted"
    );
    let max_inflight = peer.max_inflight.load(Ordering::SeqCst);
    assert!(
        max_inflight > 1 && max_inflight <= hrrdarr::commands::search::MAX_CONCURRENT_INDEXERS,
        "multi-indexer search must overlap requests within its bound, observed {max_inflight}"
    );
}

#[tokio::test]
async fn tv_season_and_series_search_groups_acquire_season_packs_and_honor_cutoffs() {
    let scratch =
        Scratch(std::env::temp_dir().join(format!("hrrdarr-season-pack-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir(&scratch.0).unwrap();
    let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
    seed(&db).await;
    // Season 1: Ep 1 & 2 missing, aired. Season 2: Ep 3 at cutoff (1080p), Ep 4 & 5 missing, aired.
    db.connect()
        .await
        .unwrap()
        .execute_batch(
            "UPDATE series SET runtime=45 WHERE id=1;
             UPDATE episodes SET air_date_utc='2020-01-01 00:00:00' WHERE id=1;
             INSERT INTO seasons(series_id,number,monitored) VALUES(1,2,1);
             INSERT INTO episode_files(id,series_id,path) VALUES(10,1,'/owned-fictional-tv/s02e03.mkv');
             INSERT INTO file_metadata(media_type,episode_file_id,quality_id,revision_json,date_added)
               VALUES('tv',10,3,'{\"version\":1,\"real\":0,\"is_repack\":false}','2020-02-01T00:00:00Z');
             INSERT INTO episodes(id,series_id,season,number,title,monitored,runtime,air_date_utc,episode_file_id) VALUES
               (2,1,1,2,'Ep 2',1,45,'2020-01-08 00:00:00',NULL),
               (3,1,2,1,'S2E1 cutoff',1,45,'2020-02-01 00:00:00',10),
               (4,1,2,2,'S2E2 missing',1,45,'2020-02-08 00:00:00',NULL),
               (5,1,2,3,'S2E3 missing',1,45,'2020-02-15 00:00:00',NULL);",
        )
        .await
        .unwrap();

    let peer = Arc::new(MultiPeer::default());
    let (remote_base, _remote) = serve(
        axum::Router::new()
            .fallback(multi_peer)
            .with_state(peer.clone()),
    )
    .await;
    let (base, _api, client) = app(db.clone()).await;
    let _idx_a = add_torznab(&base, "SingleIdx", &format!("{remote_base}/idx-a"), 1).await;
    let idx_b = add_torznab(&base, "PackIdx", &format!("{remote_base}/idx-b"), 2).await;
    let _qbit = add_qbit(&base, &format!("{remote_base}/qbit")).await;
    let driver = capacity_driver(&db, client).await;

    let s1_pack = "1".repeat(40);
    let s1_e1 = "2".repeat(40);
    let s1_e2 = "3".repeat(40);
    let s2_pack = "4".repeat(40);
    let s2_e2 = "5".repeat(40);
    let s2_e3 = "6".repeat(40);

    *peer.idx_a_offers.lock().unwrap() = vec![
        MockOffer {
            title: "Harbor.S01E01.1080p.WEB-DL".into(),
            hash: s1_e1.clone(),
            category: 5030,
        },
        MockOffer {
            title: "Harbor.S01E02.1080p.WEB-DL".into(),
            hash: s1_e2.clone(),
            category: 5030,
        },
        MockOffer {
            title: "Harbor.S02E02.1080p.WEB-DL".into(),
            hash: s2_e2.clone(),
            category: 5030,
        },
        MockOffer {
            title: "Harbor.S02E03.1080p.WEB-DL".into(),
            hash: s2_e3.clone(),
            category: 5030,
        },
    ];
    *peer.idx_b_offers.lock().unwrap() = vec![
        MockOffer {
            title: "Harbor.S01.1080p.WEB-DL".into(),
            hash: s1_pack.clone(),
            category: 5030,
        },
        MockOffer {
            title: "Harbor.S02.1080p.WEB-DL".into(),
            hash: s2_pack.clone(),
            category: 5030,
        },
    ];

    // The provider only returns packs for season queries without an episode parameter.
    let (code, manual) = request(
        &base,
        "POST",
        "/api/v1/search/commands",
        json!({
            "request_id": uuid::Uuid::new_v4(), "mode": "interactive", "season": 1,
            "target": {"media_type": "episode", "id": 1},
            "indexer_id": idx_b["id"], "indexer_revision": idx_b["revision"],
            "client_selection": {"kind": "default"}, "priority": "normal"
        }),
    )
    .await;
    assert_eq!(code, 202, "{manual}");
    assert_eq!(manual["season"], 1);
    step_until_idle(&db, &driver, 4).await;
    let packs = offers(&base, &manual["id"]).await;
    assert_eq!(packs.len(), 1, "{packs:?}");
    assert_eq!(packs[0]["decision"]["disposition"], "accept", "{packs:?}");
    assert_eq!(packs[0]["decision"]["target"]["episode_ids"], json!([1, 2]));
    assert!(peer.adds.lock().unwrap().is_empty());

    // SeriesSearch covers Season 1 (Ep 1, 2) and Season 2 (Ep 4, 5).
    let (code, group) = request(
        &base,
        "POST",
        "/api/v1/tv/search/groups",
        json!({"request_id": uuid::Uuid::new_v4(), "series_id": 1}),
    )
    .await;
    assert_eq!(code, 202, "{group}");
    let group_id = group["id"].as_str().unwrap();
    assert_eq!(group["total"], 4, "{group}");
    assert_eq!(
        capacity_value(
            &db,
            &format!("SELECT count(*) FROM tv_search_group_indexers WHERE group_id='{group_id}'")
        )
        .await,
        2,
        "group persists all compatible indexers"
    );
    assert_eq!(
        capacity_value(
            &db,
            &format!("SELECT count(*) FROM search_command_indexers WHERE command_id IN (SELECT command_id FROM tv_search_members WHERE group_id='{group_id}')")
        )
        .await,
        8,
        "each member command gets both indexers"
    );

    step_until_idle(&db, &driver, 30).await;
    let (code, settled_group) = request(
        &base,
        "GET",
        &format!("/api/v1/tv/search/groups/{group_id}"),
        Value::Null,
    )
    .await;
    assert_eq!(code, 200, "{settled_group}");
    assert_eq!(settled_group["status"], "succeeded", "{settled_group}");
    assert_eq!(settled_group["completed"], 4, "{settled_group}");

    // Season 1 acquired its season pack (equal quality outranks single episode), and its sibling
    // skipped redundant fetches. Season 2 rejected its pack (`cutoff_met` on Ep 3) and grabbed Ep 4 & 5.
    let adds = peer.adds.lock().unwrap().clone();
    assert!(adds.contains(&s1_pack), "S01 pack grabbed: {adds:?}");
    assert!(
        !adds.contains(&s1_e1) && !adds.contains(&s1_e2),
        "S01 singles not grabbed: {adds:?}"
    );
    assert!(
        !adds.contains(&s2_pack),
        "S02 pack blocked by Ep 3 cutoff: {adds:?}"
    );
    assert!(
        adds.contains(&s2_e2) && adds.contains(&s2_e3),
        "S02 singles grabbed: {adds:?}"
    );
    assert_eq!(adds.len(), 3, "{adds:?}");
    assert_eq!(
        capacity_value(
            &db,
            "SELECT count(*) FROM rss_candidate_episodes WHERE episode_id IN (1,2)"
        )
        .await,
        2,
        "S01 pack candidate links both Season 1 episodes"
    );
    // Group members get random `Uuid::new_v4()` IDs in the same second and claim by
    // `(priority, next_attempt_at, created_at, id)`, so either S01 sibling may fetch
    // the pack (`fetched == 3`) while the other settles without re-fetching (`fetched == 0`).
    let conn = db.connect().await.unwrap();
    let sql = "SELECT requested_episode_id, fetched FROM search_commands WHERE requested_episode_id IN (1, 2) AND id IN (SELECT command_id FROM tv_search_members WHERE group_id=?1) ORDER BY requested_episode_id";
    let mut rows = conn.query(sql, [group_id]).await.unwrap();
    let mut s1 = Vec::new();
    while let Some(r) = rows.next().await.unwrap() {
        s1.push((r.get::<i64>(0).unwrap(), r.get::<i64>(1).unwrap()));
    }
    assert!(
        matches!(s1.as_slice(), [(1, 3), (2, 0)] | [(1, 0), (2, 3)]),
        "one S01 sibling fetches the pack (3) and the other settles without re-fetching (0): {s1:?}"
    );
}

#[tokio::test]
async fn interactive_grab_overrides_persist_across_restart_and_validate_strictly() {
    let scratch = Scratch(
        std::env::temp_dir().join(format!("hrrdarr-grab-override-{}", uuid::Uuid::new_v4())),
    );
    std::fs::create_dir(&scratch.0).unwrap();
    let db_path = scratch.0.join("db");
    let db = Arc::new(Database::open_local(&db_path).await.unwrap());
    seed(&db).await;
    // Seed a second TV series (id 2, episode 2) and second Movie (id 2 requiring French language_id=2).
    // Disallow 720p (quality_id=5) on both profiles so 720p offers are rejected unless overridden to 1080p (3).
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
             INSERT INTO quality_profiles VALUES(3,'movies','French HD');
             INSERT INTO quality_profile_items(profile_id,media_type,quality_id,position,allowed) VALUES(3,'movies',3,0,1);
             INSERT INTO quality_profile_policies(profile_id,media_type,upgrade_allowed,cutoff_quality_id,min_format_score,cutoff_format_score,min_upgrade_format_score,language_id)
               VALUES(3,'movies',1,3,0,0,1,2);
             INSERT INTO movie_metadata(id,tmdb_id,title,year,runtime,digital_release)
               VALUES(2,202,'Beacon',2022,100,'2020-01-01 00:00:00');
             INSERT INTO movies(id,metadata_id,path) VALUES(2,2,'/owned-fictional-beacon-mv');
             INSERT INTO library_settings(media_type,movie_id,quality_profile_id,minimum_availability)
               VALUES('movies',2,3,'released');",
        )
        .await
        .unwrap();

    let peer = Arc::new(MultiPeer::default());
    let (remote_base, _remote) = serve(
        axum::Router::new()
            .fallback(multi_peer)
            .with_state(peer.clone()),
    )
    .await;
    let tv_hash = "e".repeat(40);
    let mv_hash = "f".repeat(40);
    *peer.idx_a_offers.lock().unwrap() = vec![
        MockOffer {
            title: "Unknown.Show.S01E01.720p.WEB-DL".into(),
            hash: tv_hash.clone(),
            category: 5030,
        },
        MockOffer {
            title: "Unknown.Film.2022.720p.WEB-DL".into(),
            hash: mv_hash.clone(),
            category: 2030,
        },
    ];

    let (base, api, client) = app(db.clone()).await;
    let idx = add_torznab(&base, "IdxA", &format!("{remote_base}/idx-a"), 1).await;
    let _qbit = add_qbit(&base, &format!("{remote_base}/qbit")).await;
    let driver = capacity_driver(&db, client).await;

    let mut candidate_ids = Vec::new();
    for tv in [true, false] {
        let target = json!({"media_type": if tv { "episode" } else { "movie" }, "id": 1});
        let (code, cmd) = request(
            &base,
            "POST",
            "/api/v1/search/commands",
            json!({
                "request_id": uuid::Uuid::new_v4(),
                "mode": "interactive",
                "target": target,
                "indexer_id": idx["id"],
                "indexer_revision": idx["revision"],
                "client_selection": {"kind": "default"},
                "priority": "high"
            }),
        )
        .await;
        assert_eq!(code, 202, "{cmd}");
        step_until_idle(&db, &driver, 4).await;
        let items = offers(&base, &cmd["id"]).await;
        assert_eq!(items.len(), 1, "{items:?}");
        assert_eq!(items[0]["decision"]["disposition"], "reject", "{items:?}");
        let grab_url = format!(
            "/api/v1/search/results/{}/grab",
            items[0]["id"].as_str().unwrap()
        );

        // Plain grab without override is rejected.
        assert_eq!(request(&base, "POST", &grab_url, json!({})).await.0, 409);
        // Validation rejects unknown fields, bad quality_id, wrong domain, nonexistent target.
        assert_eq!(
            request(&base, "POST", &grab_url, json!({"bogus": true}))
                .await
                .0,
            400
        );
        assert_eq!(
            request(&base, "POST", &grab_url, json!({"quality_id": 99999}))
                .await
                .0,
            400
        );
        let wrong_domain = if tv {
            json!({"target": {"media_type": "movies", "movie_id": 2}})
        } else {
            json!({"target": {"media_type": "tv", "series_id": 2, "episode_ids": [2]}})
        };
        assert_eq!(request(&base, "POST", &grab_url, wrong_domain).await.0, 400);
        let missing_target = if tv {
            json!({"target": {"media_type": "tv", "series_id": 999, "episode_ids": [999]}})
        } else {
            json!({"target": {"media_type": "movies", "movie_id": 999}})
        };
        assert_eq!(
            request(&base, "POST", &grab_url, missing_target).await.0,
            404
        );

        let override_body = if tv {
            json!({
                "target": {"media_type": "tv", "series_id": 2, "episode_ids": [2]},
                "quality_id": 3,
                "languages": [1]
            })
        } else {
            json!({
                "target": {"media_type": "movies", "movie_id": 2},
                "quality_id": 3,
                "languages": [2]
            })
        };
        let (code, candidate) = request(&base, "POST", &grab_url, override_body.clone()).await;
        assert_eq!(code, 202, "{candidate}");
        assert_eq!(candidate["status"], "pending", "{candidate}");
        assert_eq!(candidate["target"], override_body["target"], "{candidate}");

        // Identical override replays 202; conflicting override returns 409.
        let (code, replay) = request(&base, "POST", &grab_url, override_body).await;
        assert_eq!(code, 202, "{replay}");
        assert_eq!(replay["id"], candidate["id"]);
        assert_eq!(request(&base, "POST", &grab_url, json!({})).await.0, 409);

        let cid = candidate["id"].as_str().unwrap().to_owned();
        assert_eq!(
            capacity_value(
                &db,
                &format!("SELECT override_json IS NOT NULL FROM rss_candidates WHERE id='{cid}'")
            )
            .await,
            1
        );
        candidate_ids.push((tv, cid));
    }

    // Close DB and reopen before dispatch: persisted `override_json` must survive restart
    // and satisfy `rss_candidate_transition` through submission to `observed`.
    api.stop().await;
    drop(driver);
    drop(db);
    let reopened = Arc::new(Database::open_local(&db_path).await.unwrap());
    let (base2, _api2, client2) = app(reopened.clone()).await;
    let driver2 = capacity_driver(&reopened, client2).await;
    step_until_idle(&reopened, &driver2, 16).await;

    for (tv, cid) in candidate_ids {
        let (code, detail) = request(
            &base2,
            "GET",
            &format!("/api/v1/rss/candidates/{cid}"),
            Value::Null,
        )
        .await;
        assert_eq!(code, 200, "{detail}");
        assert_eq!(detail["status"], "observed", "{detail}");
        let expected_target = if tv {
            json!({"media_type": "tv", "series_id": 2, "episode_ids": [2]})
        } else {
            json!({"media_type": "movies", "movie_id": 2})
        };
        assert_eq!(detail["target"], expected_target, "{detail}");
    }
    assert_eq!(*peer.adds.lock().unwrap(), vec![tv_hash, mv_hash]);
}

#[tokio::test]
async fn interactive_grab_override_allows_single_season_multi_episode_and_rejects_cross_season() {
    let scratch = Scratch(std::env::temp_dir().join(format!(
        "hrrdarr-grab-override-seasons-{}",
        uuid::Uuid::new_v4()
    )));
    std::fs::create_dir(&scratch.0).unwrap();
    let db_path = scratch.0.join("db");
    let db = Arc::new(Database::open_local(&db_path).await.unwrap());
    seed(&db).await;
    // Series 2 has Season 1 (episodes 2, 3) and Season 2 (episode 4). Disallow 720p (id=5).
    db.connect()
        .await
        .unwrap()
        .execute_batch(
            "UPDATE quality_profile_items SET allowed=0 WHERE quality_id=5;
             INSERT INTO series(id,tvdb_id,title,path) VALUES(2,102,'Beacon','/owned-fictional-beacon');
             INSERT INTO seasons(series_id,number) VALUES(2,1),(2,2);
             INSERT INTO episodes(id,series_id,season,number,title,runtime,air_date_utc) VALUES
               (2,2,1,1,'Beacon S1E1',45,'2020-01-01 00:00:00'),
               (3,2,1,2,'Beacon S1E2',45,'2020-01-08 00:00:00'),
               (4,2,2,1,'Beacon S2E1',45,'2021-01-01 00:00:00');
             INSERT INTO library_settings(media_type,series_id,quality_profile_id,series_type,use_scene_numbering)
               VALUES('tv',2,1,'standard',0);",
        )
        .await
        .unwrap();

    let peer = Arc::new(MultiPeer::default());
    let (remote_base, _remote) = serve(
        axum::Router::new()
            .fallback(multi_peer)
            .with_state(peer.clone()),
    )
    .await;
    let tv_hash = "d".repeat(40);
    *peer.idx_a_offers.lock().unwrap() = vec![MockOffer {
        title: "Unknown.Show.S01E01.720p.WEB-DL".into(),
        hash: tv_hash.clone(),
        category: 5030,
    }];

    let (base, api, client) = app(db.clone()).await;
    let idx = add_torznab(&base, "IdxA", &format!("{remote_base}/idx-a"), 1).await;
    let _qbit = add_qbit(&base, &format!("{remote_base}/qbit")).await;
    let driver = capacity_driver(&db, client).await;

    let (code, cmd) = request(
        &base,
        "POST",
        "/api/v1/search/commands",
        json!({
            "request_id": uuid::Uuid::new_v4(),
            "mode": "interactive",
            "target": {"media_type": "episode", "id": 1},
            "indexer_id": idx["id"],
            "indexer_revision": idx["revision"],
            "client_selection": {"kind": "default"},
            "priority": "high"
        }),
    )
    .await;
    assert_eq!(code, 202, "{cmd}");
    step_until_idle(&db, &driver, 4).await;
    let items = offers(&base, &cmd["id"]).await;
    assert_eq!(items.len(), 1, "{items:?}");
    let grab_url = format!(
        "/api/v1/search/results/{}/grab",
        items[0]["id"].as_str().unwrap()
    );

    // Cross-season episode_ids must be rejected cleanly with 422 and create no candidate row.
    for cross in [json!([2, 4]), json!([4, 2]), json!([2, 3, 4])] {
        let (code, err) = request(
            &base,
            "POST",
            &grab_url,
            json!({
                "target": {"media_type": "tv", "series_id": 2, "episode_ids": cross},
                "quality_id": 3,
                "languages": [1]
            }),
        )
        .await;
        assert_eq!(code, 422, "cross-season {cross}: {err}");
        assert_eq!(
            err["error"]["code"], "search_override_multiple_seasons",
            "{err}"
        );
    }
    assert_eq!(
        capacity_value(&db, "SELECT count(*) FROM rss_candidates").await,
        0
    );

    // Single-season multi-episode override (unsorted input) succeeds and canonicalizes to [2, 3].
    let (code, candidate) = request(
        &base,
        "POST",
        &grab_url,
        json!({
            "target": {"media_type": "tv", "series_id": 2, "episode_ids": [3, 2]},
            "quality_id": 3,
            "languages": [1]
        }),
    )
    .await;
    assert_eq!(code, 202, "{candidate}");
    assert_eq!(
        candidate["target"],
        json!({"media_type": "tv", "series_id": 2, "episode_ids": [2, 3]})
    );
    let cid = candidate["id"].as_str().unwrap().to_owned();

    // Canonical replay with sorted order returns 202 with the same candidate ID.
    let (code, replay) = request(
        &base,
        "POST",
        &grab_url,
        json!({
            "target": {"media_type": "tv", "series_id": 2, "episode_ids": [2, 3]},
            "quality_id": 3,
            "languages": [1]
        }),
    )
    .await;
    assert_eq!(code, 202, "{replay}");
    assert_eq!(replay["id"], candidate["id"]);

    // Restart DB/worker and verify the single-season multi-episode override dispatches cleanly.
    api.stop().await;
    drop(driver);
    drop(db);
    let reopened = Arc::new(Database::open_local(&db_path).await.unwrap());
    let (base2, _api2, client2) = app(reopened.clone()).await;
    let driver2 = capacity_driver(&reopened, client2).await;
    step_until_idle(&reopened, &driver2, 16).await;

    let (code, detail) = request(
        &base2,
        "GET",
        &format!("/api/v1/rss/candidates/{cid}"),
        Value::Null,
    )
    .await;
    assert_eq!(code, 200, "{detail}");
    assert_eq!(detail["status"], "observed", "{detail}");
    assert_eq!(
        detail["target"],
        json!({"media_type": "tv", "series_id": 2, "episode_ids": [2, 3]})
    );
    assert_eq!(
        capacity_value(
            &reopened,
            &format!("SELECT count(*) FROM rss_candidate_episodes WHERE candidate_id='{cid}'")
        )
        .await,
        2
    );
    assert_eq!(*peer.adds.lock().unwrap(), vec![tv_hash]);
}

#[tokio::test]
async fn interactive_multi_indexer_season_search_and_protocol_without_client() {
    let scratch = Scratch(
        std::env::temp_dir().join(format!("hrrdarr-multi-season-{}", uuid::Uuid::new_v4())),
    );
    std::fs::create_dir(&scratch.0).unwrap();
    let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
    seed(&db).await;
    let peer = Arc::new(MultiPeer::default());
    let pack_hash = "d".repeat(40);
    peer.idx_a_offers.lock().unwrap().push(MockOffer {
        title: "Harbor.S01.1080p.WEB-DL-PACK".into(),
        hash: pack_hash.clone(),
        category: 5030,
    });
    let (remote_base, _remote) = serve(
        axum::Router::new()
            .fallback(multi_peer)
            .with_state(peer.clone()),
    )
    .await;
    let (base, _api, client) = app(db.clone()).await;
    // Deliberately configure indexers without any download client: interactive review still works.
    let _idx_a = add_torznab(&base, "IdxA", &format!("{remote_base}/idx-a"), 1).await;
    let _idx_b = add_torznab(&base, "IdxB", &format!("{remote_base}/idx-b"), 2).await;

    let req_id = uuid::Uuid::new_v4().to_string();
    let (code, cmd) = request(
        &base,
        "POST",
        "/api/v1/search/commands",
        json!({
            "request_id": req_id,
            "mode": "interactive",
            "target": {"media_type": "episode", "id": 1},
            "season": 1,
            "client_selection": {"kind": "default"},
            "priority": "normal"
        }),
    )
    .await;
    assert_eq!(code, 202, "{cmd}");
    assert_eq!(cmd["season"], 1);

    let driver = capacity_driver(&db, client).await;
    step_until_idle(&db, &driver, 16).await;

    let (code, results) = request(
        &base,
        "GET",
        &format!("/api/v1/search/commands/{req_id}/results?limit=25&offset=0"),
        Value::Null,
    )
    .await;
    assert_eq!(code, 200, "{results}");
    let items = results["items"].as_array().unwrap();
    assert_eq!(items.len(), 1, "{results}");
    assert_eq!(items[0]["indexer_name"], "IdxA");
    assert_eq!(items[0]["protocol"], "torrent");
}

#[tokio::test]
async fn tv_wanted_multi_episode_search_groups_season_pack_and_skips_sibling_fetch() {
    let scratch = Scratch(std::env::temp_dir().join(format!(
        "hrrdarr-wanted-season-pack-{}",
        uuid::Uuid::new_v4()
    )));
    std::fs::create_dir(&scratch.0).unwrap();
    let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
    seed(&db).await;
    db.connect()
        .await
        .unwrap()
        .execute_batch(
            "UPDATE episodes SET air_date_utc='2020-01-01 00:00:00' WHERE id=1;
             INSERT INTO episodes(id,series_id,season,number,title,monitored,runtime,air_date_utc)
               VALUES(2,1,1,2,'Storm',1,45,'2020-01-08 00:00:00');
             INSERT INTO seasons(series_id,number,monitored) VALUES(1,2,1);
             INSERT INTO episodes(id,series_id,season,number,title,monitored,runtime,air_date_utc)
               VALUES(3,1,2,1,'Solo',1,45,'2020-02-01 00:00:00');",
        )
        .await
        .unwrap();

    let peer = Arc::new(MultiPeer::default());
    let (remote_base, _remote) = serve(
        axum::Router::new()
            .fallback(multi_peer)
            .with_state(peer.clone()),
    )
    .await;
    let key = Arc::new(providers::CredentialKey::from_hex(&"11".repeat(32)).unwrap());
    let (provider_router, client) = providers::router_with_refresh(db.clone(), Some(key));
    let (base, _api) = serve(
        provider_router
            .merge(commands::router(db.clone()))
            .merge(hrrdarr::search::router(db.clone(), client.clone()))
            .merge(hrrdarr::wanted::router(db.clone(), client.clone())),
    )
    .await;

    let _idx_a = add_torznab(&base, "SingleIdx", &format!("{remote_base}/idx-a"), 1).await;
    let _idx_b = add_torznab(&base, "PackIdx", &format!("{remote_base}/idx-b"), 2).await;
    let _qbit = add_qbit(&base, &format!("{remote_base}/qbit")).await;
    let driver = capacity_driver(&db, client).await;

    let s1_pack = "a".repeat(40);
    let s1_e1 = "b".repeat(40);
    let s1_e2 = "c".repeat(40);
    let s2_e1 = "e".repeat(40);
    *peer.idx_a_offers.lock().unwrap() = vec![
        MockOffer {
            title: "Harbor.S01E01.1080p.WEB-DL".into(),
            hash: s1_e1.clone(),
            category: 5030,
        },
        MockOffer {
            title: "Harbor.S01E02.1080p.WEB-DL".into(),
            hash: s1_e2.clone(),
            category: 5030,
        },
        MockOffer {
            title: "Harbor.S02E01.1080p.WEB-DL".into(),
            hash: s2_e1.clone(),
            category: 5030,
        },
    ];
    *peer.idx_b_offers.lock().unwrap() = vec![MockOffer {
        title: "Harbor.S01.1080p.WEB-DL".into(),
        hash: s1_pack.clone(),
        category: 5030,
    }];

    // 1. Multi-episode TV Wanted search across All enabled indexers for S01E01 + S01E02:
    //    season-pack lookup fetches and prefers the S01 pack once, and sibling skips re-fetching.
    let req_id = uuid::Uuid::new_v4();
    let (code, receipt) = request(
        &base,
        "POST",
        "/api/v1/tv/wanted/search",
        json!({
            "request_id": req_id,
            "kind": "missing",
            "selection": {"kind": "ids", "ids": [1, 2]},
            "priority": "normal"
        }),
    )
    .await;
    assert_eq!(code, 202, "{receipt}");
    assert_eq!(receipt["admitted"], 2, "{receipt}");
    step_until_idle(&db, &driver, 24).await;

    let adds = peer.adds.lock().unwrap().clone();
    assert_eq!(
        adds,
        vec![s1_pack.clone()],
        "S01 pack grabbed once: {adds:?}"
    );

    let conn = db.connect().await.unwrap();
    let mut rows = conn
        .query(
            "SELECT requested_episode_id, status, fetched FROM search_commands
             WHERE id IN (SELECT command_id FROM wanted_search_receipt_targets WHERE request_id=?1)
             ORDER BY requested_episode_id",
            [req_id.to_string()],
        )
        .await
        .unwrap();
    let mut outcomes = Vec::new();
    while let Some(r) = rows.next().await.unwrap() {
        outcomes.push((
            r.get::<i64>(0).unwrap(),
            r.get::<String>(1).unwrap(),
            r.get::<i64>(2).unwrap(),
        ));
    }
    assert_eq!(outcomes.len(), 2, "{outcomes:?}");
    assert!(
        outcomes.iter().all(|(_, st, _)| st == "succeeded"),
        "{outcomes:?}"
    );
    assert!(
        outcomes.iter().any(|(_, _, f)| *f == 0) && outcomes.iter().any(|(_, _, f)| *f > 0),
        "one sibling fetches the season pack while the other settles without re-fetching: {outcomes:?}"
    );

    // 2. Single-episode Wanted search (e.g., per-row auto-search on S02E01) must NOT emit a
    //    season-only query (no ep param) and grabs the single episode cleanly.
    peer.idx_a_requests.lock().unwrap().clear();
    peer.idx_b_requests.lock().unwrap().clear();
    let solo_req = uuid::Uuid::new_v4();
    let (code, solo_receipt) = request(
        &base,
        "POST",
        "/api/v1/tv/wanted/search",
        json!({
            "request_id": solo_req,
            "kind": "missing",
            "selection": {"kind": "ids", "ids": [3]},
            "priority": "normal"
        }),
    )
    .await;
    assert_eq!(code, 202, "{solo_receipt}");
    step_until_idle(&db, &driver, 16).await;
    let all_reqs: Vec<String> = peer
        .idx_a_requests
        .lock()
        .unwrap()
        .iter()
        .chain(peer.idx_b_requests.lock().unwrap().iter())
        .cloned()
        .collect();
    assert!(
        all_reqs
            .iter()
            .filter(|q| q.contains("t=tvsearch"))
            .all(|q| q.contains("ep=")),
        "single-episode Wanted search should not issue season-pack queries: {all_reqs:?}"
    );
    assert!(peer.adds.lock().unwrap().contains(&s2_e1));
}
