use super::*;
use hrrdarr::{api::MediaDomain, v3};

async fn provider_id(wire: &str, mount: &str, kind: &str) -> i64 {
    let path = format!("/{mount}/api/v3/{kind}");
    let (code, rows) = request(wire, "GET", &path, Value::Null).await;
    assert_eq!(code, 200, "{rows}");
    rows[0]["id"].as_i64().unwrap()
}

fn strip_age(mut offers: Vec<Value>) -> Vec<Value> {
    for offer in &mut offers {
        for field in ["age", "ageHours", "ageMinutes"] {
            offer.as_object_mut().unwrap().remove(field);
        }
    }
    offers
}

#[tokio::test]
async fn release_profile_indexers_and_defaults() {
    let scratch =
        Scratch(std::env::temp_dir().join(format!("hrrdarr-profiles-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir(&scratch.0).unwrap();
    let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
    let (base, server, client) = app(db.clone()).await;
    let (first, _) = providers(&base, "http://127.0.0.1:10001").await;
    let (second, _) = providers(&base, "http://127.0.0.1:10002").await;
    let (wire, wire_server) = mount(db, client).await;
    for mount in ["sonarr", "radarr"] {
        let api = format!("/{mount}/api/v3");
        let (_, rows) = request(&wire, "GET", &format!("{api}/indexer"), Value::Null).await;
        let a = rows[0]["id"].as_i64().unwrap();
        let b = rows[1]["id"].as_i64().unwrap();
        let path = format!("{api}/releaseprofile");
        let draft = json!({"required":["WEB"],"indexerId":a});
        let (code, profile) = request(&wire, "POST", &path, draft).await;
        assert_eq!(code, 201, "{profile}");
        assert_eq!(profile["enabled"], false);
        assert_eq!(profile["tags"], json!([]));
        assert_eq!(profile["ignored"], json!([]));
        let detail = format!("{path}/{}", profile["id"]);
        let draft = json!({"id":profile["id"],"ignored":["CAM"],"indexerId":b});
        let (code, saved) = request(&wire, "PUT", &detail, draft).await;
        assert_eq!(code, 202, "{saved}");
        assert_eq!(saved["required"], json!([]));
        assert_eq!(saved["indexerId"], b);
        assert_eq!(request(&wire, "GET", &detail, Value::Null).await.1, saved);
        if mount == "sonarr" {
            let native = "/api/v1/tv/release-profiles";
            let (_, catalog) = request(&base, "GET", native, Value::Null).await;
            let mut rule = catalog["profiles"][0].clone();
            let bound = rule["indexers"][0]["id"].clone();
            rule.as_object_mut().unwrap().remove("id");
            rule.as_object_mut().unwrap().remove("media_type");
            rule["indexers"] = json!([
                {"kind":"provider","id":first["id"]},
                {"kind":"provider","id":second["id"]}
            ]);
            let update = json!({"revision":catalog["revision"],"profile":rule});
            let (code, updated) =
                request(&base, "PUT", &format!("{native}/{}", profile["id"]), update).await;
            assert_eq!(code, 200, "{updated}");
            let expected = if updated["profiles"][0]["indexers"][0]["id"] == bound {
                b
            } else {
                a
            };
            let (code, list) = request(&wire, "GET", &path, Value::Null).await;
            assert_eq!(code, 200, "{list}");
            assert_eq!(list[0]["indexerId"], expected);
        }
    }
    wire_server.stop().await;
    server.stop().await;
}

#[tokio::test]
async fn season_admission_and_partial_indexer_results() {
    let scratch =
        Scratch(std::env::temp_dir().join(format!("hrrdarr-season-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir(&scratch.0).unwrap();
    let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
    seed(&db).await;
    let (peer, remote_server) = serve(
        axum::Router::new()
            .fallback(remote)
            .with_state(Arc::new(Remote::default())),
    )
    .await;
    let (broken, broken_server) =
        serve(axum::Router::new().fallback(|| async { StatusCode::BAD_GATEWAY })).await;
    let (base, server, client) = app(db.clone()).await;
    let (good, _) = providers(&base, &peer).await;
    providers(&base, &broken).await;
    let (wire, wire_server) = mount(db.clone(), client.clone()).await;
    let runtime = commands::start(db.clone(), client).await.unwrap();
    let path = "/sonarr/api/v3/release";
    let offers = listed(&wire, path, "episodeId=1").await;
    assert!(!offers.is_empty());
    assert!(offers.iter().all(|offer| offer["indexer"] == good["name"]));
    runtime.shutdown().await;
    db.connect()
        .await
        .unwrap()
        .execute_batch(
            "INSERT INTO seasons(series_id,number) VALUES(1,2);
         WITH RECURSIVE n(i) AS (VALUES(2) UNION ALL SELECT i+1 FROM n WHERE i<18)
         INSERT INTO episodes(id,series_id,season,number,title,runtime)
         SELECT i,1,2,i,'Part',45 FROM n",
        )
        .await
        .unwrap();
    let (code, body) = request(
        &wire,
        "GET",
        &format!("{path}?seriesId=1&seasonNumber=2"),
        Value::Null,
    )
    .await;
    assert_eq!(code, 202, "{body}");
    wire_server.stop().await;
    server.stop().await;
    remote_server.stop().await;
    broken_server.stop().await;
}

// The two simultaneous grabs and the command worker contend for SQLite's writer.
// A blocking busy wait must not park the only thread that can finish the transaction.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn interactive_offer_and_replay_are_scoped_to_the_requested_library() {
    let scratch =
        Scratch(std::env::temp_dir().join(format!("hrrdarr-wire-search-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir(&scratch.0).unwrap();
    let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
    seed(&db).await;
    let state = Arc::new(Remote::default());
    let (peer, remote_server) = serve(
        axum::Router::new()
            .fallback(remote)
            .with_state(state.clone()),
    )
    .await;
    let (base, server, client) = app(db.clone()).await;
    let (indexer, download) = providers(&base, &peer).await;
    let (wire, wire_server) = mount(db.clone(), client.clone()).await;
    let c = db.connect().await.unwrap();
    state.mode.store(13, Ordering::SeqCst);
    let specs = json!([{"name":"Repack","required":false,"negate":false,"condition":{"kind":"release_title","pattern":"REPACK"}}]);
    for (id, domain) in [(1, "tv"), (2, "movies")] {
        c.execute("INSERT INTO custom_formats(id,media_type,name,include_when_renaming,specification_version,specifications_json) VALUES(?,?,'Repack',0,1,?)",libsql::params![id,domain,specs.to_string()]).await.unwrap();
        c.execute(
            "INSERT INTO quality_profile_format_scores VALUES(?,?,?,100)",
            libsql::params![id, id, domain],
        )
        .await
        .unwrap();
    }
    // A restricted tracker must see no query before a title gains a matching domain tag.
    c.execute_batch("INSERT INTO tags(id,media_type,label) VALUES(11,'tv','series'),(12,'movies','film'),(13,'tv','other');
        INSERT INTO provider_scope_tags SELECT p.id,t.media_type,t.id FROM providers p CROSS JOIN tags t WHERE p.implementation='torznab';").await.unwrap();
    for (tv, media, path) in [
        (true, "tv", "/sonarr/api/v3/release?episodeId=1"),
        (false, "movies", "/radarr/api/v3/release?movieId=1"),
    ] {
        let picker = format!("/api/v1/providers?media_type={media}&search_target_id=1");
        let (status, page) = request(&base, "GET", &picker, Value::Null).await;
        assert_eq!(status, 200, "{page}");
        assert_eq!(page["items"].as_array().unwrap().len(), 1);
        assert_eq!(page["items"][0]["id"], download["id"]);
        for mode in ["interactive", "automatic"] {
            let intent = input(&indexer, &download, tv, mode);
            let (status, rejected) =
                request(&base, "POST", "/api/v1/search/commands", intent.clone()).await;
            assert_eq!(status, 409, "{rejected}");
            assert_eq!(rejected["error"]["code"], "tag_mismatch");
            if mode == "interactive" {
                let (_,preview)=request(&base,"POST","/api/v1/release-search",json!({"target":intent["target"],"provider_id":indexer["id"],"provider_revision":1,"offset":0,"query_index":0,"limit":10})).await;
                assert_eq!(preview["error"]["code"], "tag_mismatch", "{preview}");
            }
        }
        assert_eq!(
            request(&wire, "GET", path, Value::Null).await,
            (200, json!([]))
        );
        c.execute(
            if tv {
                "INSERT INTO series_tags(series_id,tag_id) VALUES(1,11)"
            } else {
                "INSERT INTO movie_tags(movie_id,tag_id) VALUES(1,12)"
            },
            (),
        )
        .await
        .unwrap();
        let (_, page) = request(&base, "GET", &picker, Value::Null).await;
        assert_eq!(page["items"].as_array().unwrap().len(), 2);
    }
    assert!(state.indexer_requests.lock().unwrap().is_empty());
    let runtime = commands::start(db.clone(), client).await.unwrap();
    for (app, other, query, bad, before) in [
        ("sonarr", "radarr", "episodeId=1", "movieId=1", 0),
        ("radarr", "sonarr", "movieId=1", "episodeId=1", 1),
    ] {
        let path = format!("/{app}/api/v3/release");
        assert_eq!(
            request(&wire, "GET", &path, Value::Null).await,
            (200, json!([]))
        );
        assert_eq!(
            request(&wire, "GET", &format!("{path}?{bad}"), Value::Null)
                .await
                .0,
            400
        );
        // Without a polling preference the first answer already holds the results.
        let waited = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(50))
            .build()
            .unwrap()
            .get(format!("{wire}{path}?{query}"))
            .send()
            .await
            .unwrap();
        assert_eq!(waited.status(), 200);
        let waited = waited.text().await.unwrap();
        let waited: Vec<Value> = serde_json::from_str(&waited).unwrap();
        assert_eq!(waited.len(), 2);
        let offers = listed(&wire, &path, query).await;
        // The second read can fall in a later second than the first.
        const READS_APART_HOURS: f64 = 0.1;
        for (first, second) in waited.iter().zip(&offers) {
            let [first, second] =
                [first, second].map(|offer| offer["ageHours"].as_f64().expect("release age"));
            assert!((0.0..READS_APART_HOURS).contains(&(second - first)));
        }
        assert_eq!(strip_age(offers.clone()), strip_age(waited));
        assert_eq!(state.adds.lock().unwrap().len(), before);
        let chosen = offers
            .iter()
            .find(|r| r["title"].as_str().unwrap().contains("720p"))
            .unwrap();
        assert_eq!(chosen["downloadAllowed"], true);
        assert!(chosen["age"].as_i64().unwrap() > 0);
        assert_eq!(
            chosen["age"],
            json!((chosen["ageHours"].as_f64().unwrap() / 24.) as i64)
        );
        assert!(
            (chosen["ageMinutes"].as_f64().unwrap() - chosen["ageHours"].as_f64().unwrap() * 60.)
                .abs()
                < 0.001
        );
        assert_eq!(chosen["releaseGroup"], "FAKE");
        assert_eq!(
            chosen["quality"]["revision"],
            json!({"version":2,"real":0,"isRepack":true})
        );
        assert_eq!(chosen["customFormatScore"], 100);
        assert_eq!(
            chosen["customFormats"],
            json!([{"id":if app=="sonarr"{1}else{2},"name":"Repack"}])
        );
        // The pinned TV resource declares an integer, the movie resource returns flag names.
        assert_eq!(
            chosen["indexerFlags"],
            if app == "sonarr" {
                json!(1)
            } else {
                json!(["G_Freeleech"])
            }
        );
        if app == "sonarr" {
            assert_eq!(chosen["seriesId"], 1);
            assert_eq!(chosen["episodeIds"], json!([1]));
            assert_eq!(chosen["seriesTitle"], "Harbor");
        } else {
            assert!(chosen.get("seriesId").is_none());
            assert_eq!(chosen["movieTitles"], json!(["Harbor"]));
            assert_eq!(chosen["tmdbId"], 201);
            assert_eq!(chosen["imdbId"], 0);
            assert_eq!(chosen["infoHash"], hash(false, false));
            assert_eq!(chosen["quality"]["quality"]["resolution"], 720);
            assert!(chosen["quality"]["quality"]["source"].is_string());
            assert_eq!(chosen["qualityWeight"].as_i64().unwrap() % 100, 2);
            for (index, row) in offers.iter().enumerate() {
                assert_eq!(row["releaseWeight"], index);
                assert!(row.get("history").unwrap().is_null());
                if row["guid"] == chosen["guid"] {
                    assert_eq!(row["infoUrl"], "https://tracker.example/details/1");
                    assert_eq!(
                        row["commentUrl"],
                        "https://tracker.example/details/1#comments"
                    );
                } else {
                    assert!(row.get("infoUrl").unwrap().is_null());
                    assert!(row.get("commentUrl").unwrap().is_null());
                    assert!(!row.to_string().contains("PRIVATE_RSS_KEY"));
                }
            }
        }
        assert!(chosen.get("downloadUrl").is_none() && !chosen.to_string().contains("magnet:"));
        assert_eq!(
            request(
                &wire,
                "POST",
                &format!("/{other}/api/v3/release"),
                chosen.clone()
            )
            .await
            .0,
            404
        );
        // Reasoning: #894 accepts full upstream ReleaseResource fields (including
        // downloadUrl/magnetUrl) on POST /release while ignoring submitted locators
        // and still rejecting unknown fields with 400.
        let mut unknown = chosen.clone();
        unknown["unknownReleaseField"] = json!("rejected");
        assert_eq!(request(&wire, "POST", &path, unknown).await.0, 400);
        assert!(chosen["languages"].is_array());
        if app == "sonarr" {
            assert_eq!(chosen["seasonNumber"], 1);
            assert_eq!(chosen["episodeNumbers"], json!([1]));
            assert!(chosen.get("edition").is_none());
        } else {
            assert!(chosen.get("edition").is_some());
            assert!(chosen.get("episodeNumbers").is_none());
        }
        let client = provider_id(&wire, app, "downloadclient").await;
        let mut explicit = chosen.clone();
        for invalid in [
            provider_id(&wire, other, "downloadclient").await,
            chosen["indexerId"].as_i64().unwrap(),
        ] {
            explicit["downloadClientId"] = json!(invalid);
            assert_eq!(request(&wire, "POST", &path, explicit.clone()).await.0, 404);
        }
        explicit["downloadClientId"] = json!(client);
        let mut relabeled = explicit.clone();
        relabeled["title"] = json!("not the selected title");
        relabeled["downloadUrl"] = json!("http://127.0.0.1:1/PRIVATE_RSS_LOCATOR");
        relabeled["magnetUrl"] =
            json!("magnet:?xt=urn:btih:0000000000000000000000000000000000000000");
        relabeled["downloadProtocol"] = json!("torrent");
        relabeled["sceneSource"] = json!(false);
        let (first, replay) = tokio::join!(
            request(&wire, "POST", &path, relabeled),
            request(&wire, "POST", &path, explicit.clone())
        );
        // Either concurrent request can hit the wait limit before the peer responds.
        // Only an observed client submission may report success. Replay below must confirm it.
        for (code, body) in [&first, &replay] {
            match *code {
                200 => assert_eq!(body["submissionStatus"], "observed"),
                202 => {
                    assert!(body.get("rejected").is_none());
                    assert!(matches!(
                        body["submissionStatus"].as_str(),
                        Some("pending" | "prepared" | "submitting" | "reconciling")
                    ));
                }
                _ => panic!("unexpected grab response {code}: {body}"),
            }
        }
        assert!(first.1["receiptId"].is_string());
        assert_eq!(first.1["receiptId"], replay.1["receiptId"]);
        assert_eq!(first.1["downloadClientId"], client);
        assert_eq!(request(&wire, "POST", &path, chosen.clone()).await.0, 409);
        assert_eq!(first.1["title"], chosen["title"]);
        assert_eq!(first.1["downloadAllowed"], false);
        if app == "sonarr" {
            assert_eq!(first.1["episodeIds"], json!([1]));
        } else {
            assert_eq!(first.1["movieId"], 1);
        }
        let row = c
            .query(
                "SELECT selected_candidate_id FROM search_results WHERE id=?",
                [chosen["guid"].as_str().unwrap()],
            )
            .await
            .unwrap()
            .next()
            .await
            .unwrap()
            .unwrap();
        let id = row.get::<String>(0).unwrap();
        let receipt = observed(&base, &id).await;
        assert_eq!(receipt["source"]["selection_kind"], "explicit");
        assert_eq!(receipt["source"]["client_id"], download["id"]);
        let (code, confirmed) = request(&wire, "POST", &path, explicit).await;
        assert_eq!(code, 200);
        assert_eq!(confirmed["receiptId"], first.1["receiptId"]);
        assert_eq!(confirmed["submissionStatus"], "observed");
        if app == "radarr" {
            let after = listed(&wire, &path, query).await;
            let grabbed = after.iter().find(|r| r["guid"] == chosen["guid"]).unwrap();
            assert!(
                grabbed["history"]["grabbed"]
                    .as_str()
                    .unwrap()
                    .ends_with('Z')
            );
            assert!(grabbed["history"]["failed"].is_null());
        }
        assert_eq!(state.adds.lock().unwrap().len(), before + 1);
    }
    assert_eq!(
        c.query("SELECT count(*) FROM search_commands", ())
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
    runtime.shutdown().await;
    // Native tag edits on this shared client must keep both observed V3 grabs trackable.
    c.execute("UPDATE download_refresh_schedules SET enabled=0,error_code='provider_changed',revision=revision+1 WHERE media_type='tv'",()).await.unwrap();
    for (mode, rev) in [("add", 1), ("remove", 2)] {
        let patch = json!({"media_type":"tv","kind":"download_client","items":[{"id":download["id"],"revision":rev}],"changes":{"tags":{"mode":mode,"ids":[11]}}});
        let (status, result) = request(&base, "PUT", "/api/v1/providers/bulk", patch.clone()).await;
        assert_eq!(status, 200, "{result}");
        assert_eq!(result["items"][0]["revision"], rev + 1);
        assert_eq!(
            request(&base, "PUT", "/api/v1/providers/bulk", patch)
                .await
                .0,
            409
        );
        let active=c.query("SELECT count(*) FROM tracked_downloads r
            JOIN download_refresh_schedules s ON s.provider_id=r.client_id AND s.media_type=r.media_type
            JOIN download_processing_policies p ON p.provider_id=s.provider_id AND p.media_type=s.media_type
            WHERE r.client_revision=1 AND r.tracking_revision=?1 AND s.provider_revision=?1 AND p.provider_revision=?1
              AND s.enabled=1 AND s.error_code IS NULL AND p.enabled=1 AND s.next_run_at=0",[rev+1]).await.unwrap().next().await.unwrap().unwrap();
        assert_eq!(active.get::<i64>(0).unwrap(), 2);
    }
    // The processing trigger must also authorize the original observations at the new revision.
    assert_eq!(c.execute("INSERT INTO download_processing(candidate_id,policy_revision,status,next_attempt_at,created_at,updated_at)
        SELECT r.id,p.revision,'queued',100,100,100 FROM rss_candidates r JOIN download_processing_policies p ON p.provider_id=r.client_id AND p.media_type=r.media_type WHERE r.status='observed'",()).await.unwrap(),2);
    // Reasoning: an edit of anything but tags used to orphan the downloads for good. Now every edit
    // keeps them, so both follow the client to its latest revision (#384).
    c.execute(
        "UPDATE providers SET endpoint='http://127.0.0.1:1',revision=revision+1 WHERE id=?",
        [download["id"].as_str().unwrap()],
    )
    .await
    .unwrap();
    let patch = json!({"media_type":"tv","kind":"download_client","items":[{"id":download["id"],"revision":4}],"changes":{"tags":{"mode":"add","ids":[11]}}});
    let (status, result) = request(&base, "PUT", "/api/v1/providers/bulk", patch).await;
    assert_eq!(status, 200, "{result}");
    let kept = c
        .query(
            "SELECT count(*) FROM tracked_downloads WHERE tracking_revision=5 AND status='observed'",
            (),
        )
        .await
        .unwrap()
        .next()
        .await
        .unwrap()
        .unwrap();
    assert_eq!(kept.get::<i64>(0).unwrap(), 2);
    wire_server.stop().await;
    server.stop().await;
    remote_server.stop().await;
}

#[tokio::test]
async fn release_push_replays_one_background_receipt_per_domain() {
    let scratch =
        Scratch(std::env::temp_dir().join(format!("hrrdarr-wire-push-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir(&scratch.0).unwrap();
    let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
    seed(&db).await;
    let c = db.connect().await.unwrap();
    c.execute_batch("UPDATE episodes SET air_date_utc='2020-01-01 00:00:00'; UPDATE movie_metadata SET digital_release='2020-01-01 00:00:00'").await.unwrap();
    let (base, server, client) = app(db.clone()).await;
    let (provider, download) = providers(&base, &base).await;
    // The fixture now assigns unique names. Exercise case folding against the actual client.
    let indexer_name = provider["name"].as_str().unwrap();
    let (wire, wire_server) = mount(db.clone(), client).await;
    // A pending interactive search issues its scoped indexer ID before a worker
    // runs. Inspect that durable mapping without requiring a provider editor.
    let mut indexers = vec![];
    for (mount, selector, domain) in [
        ("sonarr", "episodeId", "tv"),
        ("radarr", "movieId", "movies"),
    ] {
        let path = format!("/{mount}/api/v3/release?{selector}=1");
        assert_eq!(request(&wire, "GET", &path, Value::Null).await.0, 202);
        let mut rows = c
            .query(
                "SELECT id FROM v3_wire_ids WHERE media_type=? AND resource='provider'",
                [domain],
            )
            .await
            .unwrap();
        indexers.push(rows.next().await.unwrap().unwrap().get::<i64>(0).unwrap());
        assert!(rows.next().await.unwrap().is_none());
    }
    assert_ne!(indexers[0], indexers[1]);
    for (app, other, tv) in [("sonarr", "radarr", true), ("radarr", "sonarr", false)] {
        let path = format!("/{app}/api/v3/release/push");
        let mut body = json!({"guid":"PRIVATE_RSS_GUID-shared","indexerId":indexers[usize::from(!tv)],"protocol":"torrent",
 "title":if tv{"Harbor.S01E01.720p.WEB-DL"}else{"Harbor.2020.720p.WEB-DL"},"size":1073741824,"seeders":10,"publishDate":"2024-01-01T12:00:00Z","magnetUrl":format!("magnet:?xt=urn:btih:{}",hash(tv,false))});
        body[if tv { "episodeId" } else { "movieId" }] = json!(1);
        assert_eq!(
            request(
                &wire,
                "POST",
                &format!("/{other}/api/v3/release/push"),
                body.clone()
            )
            .await
            .0,
            400
        );
        let mut wrong_indexer = body.clone();
        wrong_indexer["indexerId"] = json!(indexers[usize::from(tv)]);
        assert_eq!(request(&wire, "POST", &path, wrong_indexer).await.0, 404);
        let mut invalid = body.clone();
        invalid["downloadClientId"] = json!(provider_id(&wire, other, "downloadclient").await);
        assert_eq!(request(&wire, "POST", &path, invalid).await.0, 404);
        body["downloadClientId"] = json!(provider_id(&wire, app, "downloadclient").await);
        let mut invalid = body.clone();
        invalid["languages"] = json!([{"id":1,"name":"French"}]);
        assert_eq!(request(&wire, "POST", &path, invalid).await.0, 400);
        // The V3 IDs differ, and the native push must accept both regional labels.
        body["languages"] = json!([
            {"id":1,"name":"English"},
            {"id":if tv {33} else {30}},
            {"id":if tv {34} else {37},"name":"Spanish (Latino)"}
        ]);
        body["downloadClient"] = json!(download["name"].as_str().unwrap().to_ascii_uppercase());
        let mut invalid = body.clone();
        invalid["downloadClient"] = json!("unknown");
        assert_eq!(request(&wire, "POST", &path, invalid).await.0, 404);
        let mut invalid = body.clone();
        invalid.as_object_mut().unwrap().remove("magnetUrl");
        // Reasoning: #891 allows SSRF-safe public cross-origin push URLs; link-local addresses
        // remain refused by the explicit push host policy.
        invalid["downloadUrl"] = json!("http://169.254.169.254/PRIVATE_RSS_LOCATOR");
        // A refused push is answered as a rejected release, which is all that pushers read (#389).
        let (code, refused) = request(&wire, "POST", &path, invalid).await;
        assert_eq!((code, &refused[0]["rejected"]), (200, &json!(true)));
        let (first, replay) = tokio::join!(
            request(&wire, "POST", &path, body.clone()),
            request(&wire, "POST", &path, body.clone())
        );
        assert_eq!(first.0, 200, "{first:?}");
        // Each reference maps a single push through its decision list.
        assert_eq!(first.1.as_array().unwrap().len(), 1);
        assert_eq!(first.1[0]["rejected"], false);
        assert_eq!(first.1[0]["title"], body["title"]);
        assert_eq!(first.1[0]["submissionStatus"], "pending");
        let mut different = body.clone();
        different
            .as_object_mut()
            .unwrap()
            .remove("downloadClientId");
        assert_eq!(request(&wire, "POST", &path, different).await.0, 409);
        assert_eq!(first, replay);
        // Name-only resolution is unambiguous across provider kinds and uses the same scoped identity.
        let mut named = body.clone();
        named.as_object_mut().unwrap().remove("indexerId");
        named.as_object_mut().unwrap().remove("downloadClientId");
        named["indexer"] = json!(format!(
            "{indexer_name}{}",
            if tv { "" } else { " renamed" }
        ));
        named["guid"] = json!("PRIVATE_RSS_GUID-named");
        named["title"] = json!(if tv {
            "Harbor.S01E01.480p.WEB-DL"
        } else {
            "Harbor.2020.480p.WEB-DL"
        });
        let (denied, retry) = tokio::join!(
            request(&wire, "POST", &path, named.clone()),
            request(&wire, "POST", &path, named.clone())
        );
        assert_eq!(denied, retry);
        assert_eq!(denied.0, 200, "{denied:?}");
        assert_eq!(denied.1[0]["indexerId"], body["indexerId"]);
        assert_eq!(denied.1[0]["rejected"], true);
        assert!(!denied.1[0]["rejections"].as_array().unwrap().is_empty());
        // The original receipt owns the effect even if the indexer has since changed.
        c.execute(
            "UPDATE providers SET name=name || ' renamed',revision=revision+1 WHERE id=?",
            [provider["id"].as_str().unwrap()],
        )
        .await
        .unwrap();
        // Another provider now owns the name. It cannot take over a retained receipt.
        let (created, replacement) = request(
            &base, "POST", "/api/v1/providers",
            json!({"name":named["indexer"],"enabled":true,"priority":2,
                "settings":{"implementation":"torznab","endpoint":format!("{base}/replacement-{app}"),
                "tv":{"categories":[5030],"anime_categories":[]},"movies":{"categories":[2030]}}}),
        ).await;
        assert_eq!(created, 201, "{replacement}");
        assert_eq!(request(&wire, "POST", &path, body.clone()).await, first);
        assert_eq!(request(&wire, "POST", &path, named).await, denied);
        let mut changed = body.clone();
        changed["protocol"] = json!("usenet");
        assert_eq!(request(&wire, "POST", &path, changed).await.0, 409);
        body["size"] = json!(99);
        assert_eq!(request(&wire, "POST", &path, body).await.0, 409);
    }
    // Each name-only request and its retries own one rejected receipt per mount.
    assert_eq!(
        c.query("SELECT count(*) FROM release_push_receipts", ())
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
    // No scheduler is running. The committed receipt owns the pending effect.
    assert_eq!(c.query("SELECT count(*) FROM release_push_receipts p JOIN rss_candidates c ON c.id=p.candidate_id WHERE c.status='pending' AND c.selection_kind='explicit'",()).await.unwrap().next().await.unwrap().unwrap().get::<i64>(0).unwrap(),2);
    wire_server.stop().await;
    server.stop().await;
}

/// The body autobrr sends: no GUID or library ID, several fields of its own and a tracker magnet.
#[tokio::test]
async fn pushers_without_ids_are_matched_by_title() {
    let scratch = Scratch(
        std::env::temp_dir().join(format!("hrrdarr-wire-autobrr-{}", uuid::Uuid::new_v4())),
    );
    std::fs::create_dir(&scratch.0).unwrap();
    let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
    seed(&db).await;
    let c = db.connect().await.unwrap();
    // Without a runtime the size check has nothing to compare with and refuses every release.
    c.execute_batch("UPDATE episodes SET air_date_utc='2020-01-01 00:00:00',runtime=60; UPDATE movie_metadata SET digital_release='2020-01-01 00:00:00',runtime=100").await.unwrap();
    let (base, server, client) = app(db.clone()).await;
    let (provider, _) = providers(&base, &base).await;
    // Both applications come with several categories per indexer.
    c.execute_batch("
        UPDATE provider_scopes SET categories='[5030,5040]' WHERE media_type='tv' AND categories<>'[]';
        UPDATE provider_scopes SET categories='[2030,2040]' WHERE media_type='movies' AND categories<>'[]';
    ").await.unwrap();
    let (wire, wire_server) = mount(db.clone(), client).await;
    for (app, tv) in [("sonarr", true), ("radarr", false)] {
        let path = format!("/{app}/api/v3/release/push");
        let title = if tv {
            "Harbor.S01E01.720p.WEB-DL"
        } else {
            "Harbor.2020.720p.WEB-DL"
        };
        let magnet = format!(
            "magnet:?xt=urn:btih:{}&dn={title}&tr=http%3A%2F%2Ftracker.invalid%2Fannounce",
            hash(tv, false)
        );
        let at = |seconds| (chrono::Utc::now() + chrono::Duration::seconds(seconds)).to_rfc3339();
        let body = json!({"title":title,"infoUrl":"http://tracker.invalid/1","downloadUrl":"",
            "magnetUrl":magnet,"size":1073741824,"indexer":provider["name"],"downloadProtocol":"torrent",
            "protocol":"torrent","publishDate":at(-60),"downloadClientId":0,"downloadClient":"",
            "indexerFlags":0,"imdbId":"","tvdbId":0,"tmdbId":0});
        let (code, first) = request(&wire, "POST", &path, body.clone()).await;
        assert_eq!(code, 200, "{first}");
        assert_eq!(first[0]["approved"], true, "{first}");
        assert_eq!(first[0]["rejected"], false);
        // The same announcement a moment later is the same push, even from a clock that is ahead.
        let mut again = body.clone();
        again["publishDate"] = json!(at(30));
        assert_eq!(request(&wire, "POST", &path, again).await, (200, first));
        let mut other = body.clone();
        other["title"] = json!(title.replace("Harbor", "Lagoon"));
        let (code, row) = request(&wire, "POST", &path, other).await;
        assert_eq!(code, 200, "{row}");
        assert_eq!(row[0]["rejected"], true);
        assert_eq!(
            row[0]["rejections"],
            json!([if tv {
                "Unknown series"
            } else {
                "Unknown movie"
            }])
        );
        let mut external = body.clone();
        external["indexer"] = json!("Elsewhere");
        external["magnetUrl"] = json!(format!("magnet:?xt=urn:btih:{}", "a".repeat(40)));
        let (code, row) = request(&wire, "POST", &path, external).await;
        assert_eq!(code, 200, "{row}");
        assert_eq!(row[0]["approved"], true, "{row}");
        let (code, rss) =
            request(&wire, "GET", &format!("/{app}/api/v3/release"), Value::Null).await;
        assert_eq!(code, 200);
        assert!(
            rss.as_array()
                .unwrap()
                .iter()
                .any(|item| item["title"] == title)
        );
        assert!(!rss.to_string().contains("magnet:"));
        if !tv {
            let offer = rss
                .as_array()
                .unwrap()
                .iter()
                .find(|r| r["infoHash"] == hash(false, false))
                .unwrap();
            assert_eq!(offer["movieTitles"], json!(["Harbor"]));
            assert_eq!(offer["tmdbId"], 201);
            assert_eq!(offer["quality"]["quality"]["resolution"], 720);
            assert_eq!(offer["movieRequested"], false);
            assert_eq!(offer["downloadAllowed"], false);
        }
        if tv {
            c.execute_batch("INSERT INTO episodes(id,series_id,season,number,title,runtime,air_date_utc) VALUES(2,1,1,2,'Next',60,'2020-01-08 00:00:00')").await.unwrap();
            let mut pack = body.clone();
            pack["title"] = json!("Harbor.S01E01E02.720p.WEB-DL");
            pack["magnetUrl"] = json!(format!("magnet:?xt=urn:btih:{}", "b".repeat(40)));
            let (code, row) = request(&wire, "POST", &path, pack).await;
            assert_eq!(code, 200, "{row}");
            assert_eq!(row[0]["approved"], true, "{row}");
            let (_, rss) = request(&wire, "GET", "/sonarr/api/v3/release", Value::Null).await;
            assert!(
                rss.as_array()
                    .unwrap()
                    .iter()
                    .any(|offer| offer["episodeIds"] == json!([1, 2]))
            );
        }
        let mut foreign = body.clone();
        if !tv {
            // An alternative title and the secondary year select the same movie.
            c.execute_batch("INSERT INTO movie_alternative_titles(metadata_id,title) SELECT metadata_id,'Der Hafen' FROM movies WHERE id=1; UPDATE movie_metadata SET secondary_year=2021 WHERE id=(SELECT metadata_id FROM movies WHERE id=1)").await.unwrap();
            let mut alias = body.clone();
            alias["title"] = json!("Der.Hafen.2021.720p.WEB-DL");
            alias["magnetUrl"] = json!(format!("magnet:?xt=urn:btih:{}", "d".repeat(40)));
            let (code, row) = request(&wire, "POST", &path, alias).await;
            assert_eq!(code, 200, "{row}");
            assert_eq!(row[0]["approved"], true, "{row}");
        }
        foreign["magnetUrl"] = json!("");
        // Reasoning: #891 allows SSRF-safe public cross-origin push URLs; link-local/private
        // addresses outside configured indexer origins are blocked by the host policy.
        foreign["downloadUrl"] = json!("http://169.254.169.254/PRIVATE_RSS_LOCATOR");
        let (code, row) = request(&wire, "POST", &path, foreign.clone()).await;
        assert_eq!(code, 200, "{row}");
        assert!(
            row[0]["rejections"][0]
                .as_str()
                .unwrap()
                .contains("host policy"),
            "{row}"
        );
        // An unknown name still finds the indexer that serves the address. Nothing was sent to a
        // client yet, so this offer waits next to the first one.
        foreign["indexer"] = json!("Elsewhere");
        foreign["downloadUrl"] = json!(format!("{base}/file.torrent"));
        let (code, row) = request(&wire, "POST", &path, foreign).await;
        assert_eq!(code, 200, "{row}");
        assert_eq!(row[0]["approved"], true, "{row}");
        if !tv {
            // Only the title can satisfy this French profile. Explicit metadata takes precedence.
            c.execute_batch(
                "UPDATE movie_metadata SET original_language=1;
                UPDATE quality_profile_policies SET language_id=2 WHERE media_type='movies';",
            )
            .await
            .unwrap();
            let mut tagged = body.clone();
            tagged["title"] = json!("Harbor.2020.French.720p.WEB-DL");
            tagged["magnetUrl"] = json!(format!("magnet:?xt=urn:btih:{}", "e".repeat(40)));
            let (code, inferred) = request(&wire, "POST", &path, tagged.clone()).await;
            assert_eq!(code, 200, "{inferred}");
            assert_eq!(inferred[0]["approved"], true, "{inferred}");

            tagged["languages"] = json!([{"id":1,"name":"English"}]);
            tagged["magnetUrl"] = json!(format!("magnet:?xt=urn:btih:{}", "f".repeat(40)));
            let (code, explicit) = request(&wire, "POST", &path, tagged).await;
            assert_eq!(code, 200, "{explicit}");
            assert_eq!(
                explicit[0]["rejections"],
                json!(["language_not_wanted"]),
                "{explicit}"
            );
        }
    }
    wire_server.stop().await;
    server.stop().await;
}

async fn mount(db: Arc<Database>, client: providers::RefreshClient) -> (String, Server) {
    serve(
        axum::Router::new()
            .nest("/sonarr", v3::router(db.clone(), MediaDomain::Tv))
            .nest("/radarr", v3::router(db, MediaDomain::Movies))
            .layer(axum::Extension(client)),
    )
    .await
}

async fn listed(wire: &str, path: &str, query: &str) -> Vec<Value> {
    tokio::time::timeout(Duration::from_secs(25), async {
        loop {
            let (code, row) = request(wire, "GET", &format!("{path}?{query}"), Value::Null).await;
            if code == 200 {
                return row.as_array().unwrap().clone();
            }
            assert_eq!(code, 202, "{row}");
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("interactive search completed")
}

#[tokio::test]
async fn radarr_manual_grab_keeps_the_offer_but_can_replace_its_match() {
    for rematch in [false, true] {
        let scratch = Scratch(std::env::temp_dir().join(uuid::Uuid::new_v4().to_string()));
        std::fs::create_dir(&scratch.0).unwrap();
        let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
        seed(&db).await;
        let c = db.connect().await.unwrap();
        c.execute_batch(
            "INSERT INTO movie_metadata(id,tmdb_id,title,year) VALUES(88,888,'Other',2025);
            INSERT INTO movies(id,metadata_id,path) VALUES(88,88,'/movies/other');
            UPDATE quality_profile_policies SET min_format_score=1 WHERE media_type='movies';",
        )
        .await
        .unwrap();
        let state = Arc::new(Remote::default());
        let (peer, _remote) = serve(
            axum::Router::new()
                .fallback(remote)
                .with_state(state.clone()),
        )
        .await;
        let (base, _server, client) = app(db.clone()).await;
        providers(&base, &peer).await;
        let (wire, _wire) = mount(db.clone(), client.clone()).await;
        let runtime = commands::start(db.clone(), client).await.unwrap();
        let path = "/radarr/api/v3/release";
        let mut offer = listed(&wire, path, "movieId=1").await.remove(0);
        assert_eq!(offer["rejected"], true, "{offer}");
        assert_eq!(offer["downloadAllowed"], true, "{offer}");
        if rematch {
            offer["movieId"] = json!(88);
            assert_eq!(request(&wire, "POST", path, offer.clone()).await.0, 409);
            offer["shouldOverride"] = json!(true);
            offer["quality"] = json!({"quality":{"id":-1}});
            offer["languages"] = json!([{"id":2}]);
            assert_eq!(request(&wire, "POST", path, offer.clone()).await.0, 400);
            offer["quality"] =
                json!({"quality":{"id":7},"revision":{"version":2,"real":1,"isRepack":true}});
        }
        let (status, receipt) = request(&wire, "POST", path, offer.clone()).await;
        assert!(matches!(status, 200 | 202), "{receipt}");
        assert_eq!(receipt["movieId"], offer["movieId"]);
        let id = c
            .query(
                "SELECT selected_candidate_id FROM search_results WHERE id=?",
                [offer["guid"].as_str().unwrap()],
            )
            .await
            .unwrap()
            .next()
            .await
            .unwrap()
            .unwrap()
            .get::<String>(0)
            .unwrap();
        observed(&base, &id).await;
        let (status, replay) = request(&wire, "POST", path, offer.clone()).await;
        assert_eq!(status, 200, "{replay}");
        assert_eq!(replay["receiptId"], receipt["receiptId"]);
        assert_eq!(replay["submissionStatus"], "observed");
        if rematch {
            let row = c.query("SELECT json_extract(comparison_facts_json,'$.resolution'),json_extract(comparison_facts_json,'$.languages'),json_extract(comparison_facts_json,'$.revision.value.version') FROM rss_candidates WHERE movie_id=88", ()).await.unwrap().next().await.unwrap().unwrap();
            assert_eq!(row.get::<i64>(0).unwrap(), 1080);
            assert_eq!(row.get::<String>(1).unwrap(), "[2]");
            assert_eq!(row.get::<i64>(2).unwrap(), 2);
            offer["movieId"] = json!(1);
            assert_eq!(request(&wire, "POST", path, offer).await.0, 409);
        }
        assert_eq!(state.adds.lock().unwrap().len(), 1);
        runtime.shutdown().await;
    }
}

#[tokio::test]
async fn rule_edit_changes_only_its_mount_and_lost_grab_survives_reopen() {
    // Exercise each application as the editor and as the independent client.
    for edit_tv in [true, false] {
        let scratch = Scratch(
            std::env::temp_dir().join(format!("hrrdarr-v3-reopen-{}", uuid::Uuid::new_v4())),
        );
        std::fs::create_dir(&scratch.0).unwrap();
        let file = scratch.0.join("db");
        let db = Arc::new(Database::open_local(&file).await.unwrap());
        seed(&db).await;
        let state = Arc::new(Remote::default());
        let (peer, remote_server) = serve(
            axum::Router::new()
                .fallback(remote)
                .with_state(state.clone()),
        )
        .await;
        let (base, server, client) = app(db.clone()).await;
        let (provider, _) = providers(&base, &peer).await;
        let (wire, wire_server) = mount(db.clone(), client.clone()).await;
        let runtime = commands::start(db.clone(), client).await.unwrap();
        let tv = ("/sonarr/api/v3/release", "episodeId=1");
        let movie = ("/radarr/api/v3/release", "movieId=1");
        let ((own, own_query), (other, other_query)) =
            if edit_tv { (tv, movie) } else { (movie, tv) };
        let profiles = format!("{own}profile");
        // The shared provider has a different public ID on each application mount.
        let (own_mount, other_mount) = if edit_tv {
            ("sonarr", "radarr")
        } else {
            ("radarr", "sonarr")
        };
        let source = provider_id(&wire, own_mount, "indexer").await;
        let foreign = provider_id(&wire, other_mount, "indexer").await;
        assert_ne!(source, foreign);
        let mut draft = json!({"name":"Admission","enabled":true,"required":["Harbor"],"ignored":[],"tags":[],"indexerId":foreign});
        assert_eq!(
            request(&wire, "POST", &profiles, draft.clone()).await.0,
            400
        );
        draft["indexerId"] = json!(source);
        let (status, mut profile) = request(&wire, "POST", &profiles, draft).await;
        assert_eq!(status, 201, "{profile}");
        assert_eq!(profile["indexerId"], source);
        let domain = if edit_tv { "tv" } else { "movies" };
        let native = format!("/api/v1/{domain}/release-profiles");
        let (code, catalog) = request(&base, "GET", &native, Value::Null).await;
        assert_eq!(code, 200, "{catalog}");
        assert_eq!(catalog["profiles"].as_array().unwrap().len(), 1);
        assert_eq!(
            catalog["profiles"][0]["indexers"],
            json!([{"kind":"provider","id":provider["id"]}])
        );
        let current = listed(&wire, own, own_query).await;
        let unaffected = listed(&wire, other, other_query).await;
        assert_eq!((current.len(), unaffected.len()), (2, 2));
        assert!(
            current
                .iter()
                .chain(&unaffected)
                .all(|o| o["downloadAllowed"] == true)
        );
        let detail = format!("{profiles}/{}", profile["id"]);
        let mut unbound = profile.clone();
        unbound["indexerId"] = json!(0);
        assert_eq!(
            request(&wire, "PUT", &detail, unbound.clone()).await,
            (202, unbound)
        );
        let (_, cleared) = request(&base, "GET", &native, Value::Null).await;
        assert_eq!(cleared["profiles"][0]["indexers"], json!([]));
        profile["required"] = json!(["NEVER_MATCH_THIS_TITLE"]);
        assert_eq!(
            request(&wire, "PUT", &detail, profile.clone()).await,
            (202, profile.clone())
        );
        // A held approval cannot override a new policy. The next listing must
        // report fresh rejection reasons, even inside the search reuse window.
        assert_eq!(request(&wire, "POST", own, current[0].clone()).await.0, 409);
        let changed = listed(&wire, own, own_query).await;
        assert_eq!(changed.len(), 2);
        for row in &changed {
            assert_eq!(row["rejected"], true);
            // Clients display rejections verbatim. Keep machine codes separately.
            assert_eq!(
                row["rejections"],
                json!(["A required release term is missing."])
            );
            assert_eq!(
                row["rejectionCodes"],
                json!(["release_required_term_missing"])
            );
        }
        // The same offer ages while the other domain's profile is edited.
        assert_eq!(
            strip_age(listed(&wire, other, other_query).await),
            strip_age(unaffected.clone())
        );
        age_offer(&db, unaffected[0]["guid"].as_str().unwrap()).await;
        // The expiry sweeper may already have removed this deliberately aged row.
        assert!(matches!(
            request(&wire, "POST", other, unaffected[0].clone()).await.0,
            404 | 409
        ));
        assert!(state.adds.lock().unwrap().is_empty());

        state.mode.store(4, Ordering::SeqCst);
        let chosen = unaffected[1].clone();
        let selected = request(&wire, "POST", other, chosen.clone()).await;
        // The peer is deliberately stalled. No success or rejection can be inferred yet.
        assert_eq!(selected.0, 202);
        assert!(selected.1.get("rejected").is_none());
        assert!(selected.1["receiptId"].is_string());
        tokio::time::timeout(Duration::from_secs(15), state.started.notified())
            .await
            .expect("client received the grab");
        let (_, page) = request(&base, "GET", "/api/v1/rss/candidates", Value::Null).await;
        let receipt = &page["items"][0];
        assert_eq!(receipt["status"], "submitting");
        runtime.shutdown().await;
        wire_server.stop().await;
        server.stop().await;
        drop(db);
        state.mode.store(0, Ordering::SeqCst);
        state.release.notify_one();

        let db = Arc::new(Database::open_local(&file).await.unwrap());
        let (base, server, client) = app(db.clone()).await;
        let (wire, wire_server) = mount(db.clone(), client.clone()).await;
        let runtime = commands::start(db.clone(), client).await.unwrap();
        let recovered = candidate_status(&base, receipt["id"].as_str().unwrap(), "observed").await;
        assert!(recovered["error_code"].is_null(), "{recovered}");
        assert_eq!(
            recovered["target"]["media_type"],
            if edit_tv { "movies" } else { "tv" }
        );
        assert_eq!(
            request(&wire, "GET", &detail, Value::Null).await,
            (200, profile)
        );
        // An interrupted dispatch is not a fresh admission. Reasoning: this replay reported
        // needs_attention/presence_unconfirmed; the restart now confirms the sent add itself.
        let (code, replay) = request(&wire, "POST", other, chosen).await;
        assert_eq!(code, 200);
        assert_eq!(replay["receiptId"], selected.1["receiptId"]);
        assert_eq!(replay["submissionStatus"], "observed");
        assert!(replay["submissionError"].is_null(), "{replay}");
        // A fresh search for the same target says that another download holds it. A grab must
        // report that owner, even when the caller repeats the refused request.
        db.connect().await.unwrap().execute_batch(if edit_tv {
            "INSERT INTO tags VALUES(91,'movies','again'); INSERT INTO movie_tags(movie_id,tag_id) VALUES(1,91);"
        } else {
            "INSERT INTO tags VALUES(91,'tv','again'); INSERT INTO series_tags(series_id,tag_id) VALUES(1,91);"
        }).await.unwrap();
        let fresh = listed(&wire, other, other_query).await;
        let held = |r: &&Value| r["rejectionCodes"] == json!(["target_conflict"]);
        let offer = fresh.iter().find(held).unwrap();
        assert_eq!(offer["downloadAllowed"], false);
        for _ in 0..2 {
            let (status, denied) = request(&wire, "POST", other, offer.clone()).await;
            assert_eq!(status, 409, "{denied}");
            assert_eq!(denied["errorCode"], "target_conflict", "{denied}");
            assert!(
                denied["message"]
                    .as_str()
                    .unwrap()
                    .contains("Another download")
            );
        }
        assert_eq!(state.adds.lock().unwrap().len(), 1);
        let mut rejected = changed[0].clone();
        if edit_tv {
            assert_eq!(request(&wire, "POST", own, rejected.clone()).await.0, 409);
        }
        rejected["shouldOverride"] = json!(true);
        let (status, grabbed) = request(&wire, "POST", own, rejected.clone()).await;
        assert!(matches!(status, 200 | 202), "{grabbed}");
        let (status, replay) = request(&wire, "POST", own, rejected).await;
        assert_eq!(status, 200, "{replay}");
        assert_eq!(replay["receiptId"], grabbed["receiptId"]);
        assert_eq!(replay["submissionStatus"], "observed");
        assert_eq!(state.adds.lock().unwrap().len(), 2);
        runtime.shutdown().await;
        wire_server.stop().await;
        server.stop().await;
        remote_server.stop().await;
    }
}

#[tokio::test]
async fn interactive_reuse_tracks_the_current_target_identity() {
    let scratch =
        Scratch(std::env::temp_dir().join(format!("hrrdarr-wire-reuse-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir(&scratch.0).unwrap();
    let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
    seed(&db).await;
    let (base, server, client) = app(db.clone()).await;
    providers(&base, &base).await;
    let (wire, wire_server) = mount(db.clone(), client).await;
    let c = db.connect().await.unwrap();
    for (path, domain, edit) in [
        (
            "/sonarr/api/v3/release?episodeId=1",
            "tv",
            "UPDATE episodes SET number=2 WHERE id=1",
        ),
        (
            "/radarr/api/v3/release?movieId=1",
            "movies",
            "UPDATE movie_metadata SET year=2021 WHERE id=1",
        ),
    ] {
        // A quality edit needs a new decision even while the same title is in flight.
        for (attempt, count) in [1, 1, 2, 2, 3, 3, 4, 4].into_iter().enumerate() {
            assert_eq!(request(&wire, "GET", path, Value::Null).await.0, 202);
            let row = c.query("SELECT count(*),count(DISTINCT captured_target_json) FROM search_commands WHERE media_type=?", [domain]).await.unwrap().next().await.unwrap().unwrap();
            assert_eq!(row.get::<i64>(0).unwrap(), count);
            assert_eq!(row.get::<i64>(1).unwrap(), count.min(2));
            if attempt == 1 {
                c.execute(edit, ()).await.unwrap();
            } else if attempt == 3 {
                c.execute(
                    "UPDATE quality_profile_policies SET min_format_score=1 WHERE media_type=?",
                    [domain],
                )
                .await
                .unwrap();
            } else if attempt == 5 {
                let tags = if domain == "tv" {
                    "INSERT INTO tags VALUES(1,'tv','a'); INSERT INTO series_tags(series_id,tag_id) VALUES(1,1);"
                } else {
                    "INSERT INTO tags VALUES(2,'movies','b'); INSERT INTO movie_tags(movie_id,tag_id) VALUES(1,2);"
                };
                c.execute_batch(tags).await.unwrap();
            }
        }
    }
    wire_server.stop().await;
    server.stop().await;
}

#[tokio::test]
async fn sonarr_waiver_override_keeps_episode_mismatch_guard() {
    for explicit_target in [false, true] {
        let scratch = Scratch(std::env::temp_dir().join(uuid::Uuid::new_v4().to_string()));
        std::fs::create_dir(&scratch.0).unwrap();
        let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
        seed(&db).await;
        let c = db.connect().await.unwrap();
        c.execute_batch(
            "INSERT INTO episodes(id,series_id,season,number,title,runtime) VALUES(2,1,1,2,'Next',45);
            UPDATE quality_profile_policies SET min_format_score=1 WHERE media_type='tv';",
        )
        .await
        .unwrap();
        let state = Arc::new(Remote::default());
        let (peer, _remote) = serve(
            axum::Router::new()
                .fallback(remote)
                .with_state(state.clone()),
        )
        .await;
        let (base, _server, client) = app(db.clone()).await;
        providers(&base, &peer).await;
        let (wire, _wire) = mount(db.clone(), client.clone()).await;
        let runtime = commands::start(db.clone(), client).await.unwrap();
        let path = "/sonarr/api/v3/release";
        let offer = listed(&wire, path, "episodeId=1").await.remove(0);
        assert_eq!(offer["rejected"], true, "{offer}");
        assert_eq!(offer["downloadAllowed"], false, "{offer}");

        let mut body = offer.clone();
        body["shouldOverride"] = json!(true);
        body["quality"] = Value::Null;
        body["languages"] = json!([]);
        if explicit_target {
            // Explicit TV target override (seriesId + episodeIds) bypasses the episodeId guard.
            body["episodeId"] = json!(2);
            body["seriesId"] = json!(1);
            body["episodeIds"] = json!([2]);
        } else {
            // Waiver-only shouldOverride (no explicit seriesId/episodeIds target override) must
            // still reject a conflicting episodeId with 409, whether fields are absent or null.
            body.as_object_mut().unwrap().remove("seriesId");
            body.as_object_mut().unwrap().remove("episodeIds");
            body["episodeId"] = json!(2);
            assert_eq!(request(&wire, "POST", path, body.clone()).await.0, 409);

            let mut with_nulls = body.clone();
            with_nulls["seriesId"] = Value::Null;
            with_nulls["episodeIds"] = Value::Null;
            assert_eq!(request(&wire, "POST", path, with_nulls).await.0, 409);
            assert!(state.adds.lock().unwrap().is_empty());

            // Absent episodeId succeeds for waiver-only shouldOverride.
            body.as_object_mut().unwrap().remove("episodeId");
        }
        let (status, receipt) = request(&wire, "POST", path, body.clone()).await;
        assert!(matches!(status, 200 | 202), "{receipt}");
        let expected_ep = if explicit_target { 2 } else { 1 };
        assert_eq!(receipt["episodeIds"], json!([expected_ep]));
        let id = c
            .query(
                "SELECT selected_candidate_id FROM search_results WHERE id=?",
                [offer["guid"].as_str().unwrap()],
            )
            .await
            .unwrap()
            .next()
            .await
            .unwrap()
            .unwrap()
            .get::<String>(0)
            .unwrap();
        observed(&base, &id).await;
        if !explicit_target {
            // Matching episodeId also succeeds for waiver-only shouldOverride.
            body["episodeId"] = json!(1);
        }
        let (status, replay) = request(&wire, "POST", path, body).await;
        assert_eq!(status, 200, "{replay}");
        assert_eq!(replay["receiptId"], receipt["receiptId"]);
        assert_eq!(replay["submissionStatus"], "observed");
        assert_eq!(state.adds.lock().unwrap().len(), 1);
        runtime.shutdown().await;
    }
}
