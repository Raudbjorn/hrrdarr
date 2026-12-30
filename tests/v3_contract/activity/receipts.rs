//! Reuse the owned HTTP providers and native worker to produce real hash
//! claims, retained refresh commands and post-grab receipts.
#![allow(dead_code)]
include!("../../support/usenet_flow.rs");

// These flows drive a real worker against owned HTTP mocks. Running them
// concurrently starves the mock responses under load and stalls the grab
// pipeline (the intermittent-timeout class tracked by issue #60), so the
// module serializes its flows like the snapshot import tests do.
static FLOW_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

// A timed-out refresh retries after a backoff. Step against a wall-clock deadline
// with a pause between steps so parallel test load cannot exhaust a fixed step
// budget before the retry becomes due.
async fn wait_observed(app: &App, driver: &commands::Driver, expected: i64) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
    while tokio::time::Instant::now() < deadline {
        driver.step().await.unwrap();
        if count(
            &app.db,
            "SELECT count(*) FROM rss_candidates WHERE status='observed'",
        )
        .await
            == expected
        {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("worker did not observe {expected} receipts within 60s");
}
async fn wait_markable(app: &App, driver: &commands::Driver, client: &str, media: &str) -> Value {
    let path = format!("/api/v1/queue?provider_id={client}&media_type={media}");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
    while tokio::time::Instant::now() < deadline {
        driver.step().await.unwrap();
        let (code, v) = request(&app.base, "GET", &path, Value::Null).await;
        if code == 200 && v["items"][0]["can_mark_failed"] == true {
            return v;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("refresh did not expose a markable {media} receipt within 60s");
}

#[tokio::test]
async fn failed_history_requires_a_current_owned_receipt() {
    use hrrdarr::{api::MediaDomain, v3};
    let _flow = FLOW_LOCK.lock().await;
    let app = usenet_app("v3-history", UsenetFixture::Sab).await;
    let client = app.sab["id"].as_str().unwrap();
    let (base, _server) = serve(
        axum::Router::new()
            .merge(hrrdarr::calendar::router(app.db.clone()))
            .merge(hrrdarr::history::router(app.db.clone()))
            .nest("/sonarr", v3::router(app.db.clone(), MediaDomain::Tv))
            .nest("/radarr", v3::router(app.db.clone(), MediaDomain::Movies)),
    )
    .await;
    let http = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(10))
        .build()
        .unwrap();
    for media in ["tv", "movies"] {
        let path = format!("/api/v1/download-processing/policies/{client}/{media}");
        let (code, policy) = request(&app.base, "GET", &path, Value::Null).await;
        assert_eq!(code, 200);
        let (code,v)=request(&app.base,"PUT",&path,json!({"revision":policy["revision"],"provider_revision":app.sab["revision"],"enabled":false,"mode":"copy"})).await;
        assert_eq!(code, 200, "{v}");
        let (code, v) = enqueue(&app.base, target(&app.indexer, &app.sab, media)).await;
        assert_eq!(code, 202, "{v}");
    }
    let driver = commands::start_driven_with_metadata(
        app.db.clone(),
        app.client.clone(),
        app.metadata.clone(),
    )
    .await
    .unwrap();
    wait_observed(&app, &driver, 2).await;
    let db = app.db.connect().await.unwrap();
    db.execute_batch(
        "UPDATE episodes SET air_date_utc='2020-01-01T10:00:00Z';
         UPDATE movie_metadata SET in_cinemas='2020-01-01 00:00:00',digital_release='2020-01-02 00:00:00';",
    )
    .await
    .unwrap();
    for (media, mount, other) in [("tv", "sonarr", "radarr"), ("movies", "radarr", "sonarr")] {
        let (code,v)=request(&app.base,"POST","/api/v1/commands",json!({"name":"refresh_downloads","target":{"provider_id":client,"media_type":media},"provider_revision":app.sab["revision"],"priority":"high"})).await;
        assert_eq!(code, 202, "{v}");
        let snapshot = wait_markable(&app, &driver, client, media).await;
        // Both libraries use ID 1. Two release dates must still resolve to one queued movie.
        let calendar =
            format!("/api/v1/{media}/calendar?start=2020-01-01&end=2020-01-03&unmonitored=true");
        let (code, page) = request(&base, "GET", &calendar, Value::Null).await;
        assert_eq!(code, 200, "{page}");
        assert_eq!(page["queued_ids"], json!([1]), "{page}");
        let hash = snapshot["items"][0]["download"]["hash"].as_str().unwrap();
        // Clients show the release facts, progress state and grab time of each item.
        let queue = format!("/{mount}/api/v3/queue");
        let (code, listed) = request(&base, "GET", &queue, Value::Null).await;
        assert_eq!(code, 200, "{listed}");
        let job = &listed["records"][0];
        assert_ne!(job["quality"]["quality"]["name"], "Unknown", "{job}");
        assert_eq!(job["quality"]["revision"]["version"], 1);
        for list in ["languages", "customFormats", "statusMessages"] {
            assert!(job[list].is_array(), "{list}: {job}");
        }
        assert_eq!(job["customFormatScore"], 0);
        assert!(job["indexer"].is_string(), "{job}");
        assert!(
            ["downloading", "importPending"]
                .contains(&job["trackedDownloadState"].as_str().unwrap()),
            "{job}"
        );
        assert!(chrono::DateTime::parse_from_rfc3339(job["added"].as_str().unwrap()).is_ok());
        assert_eq!(
            job["estimatedCompletionTime"].is_string(),
            job["timeleft"].is_string()
        );
        if media == "tv" {
            assert_eq!(job["seasonNumber"], 1);
            assert_eq!(job["episodeHasFile"], false);
        } else {
            assert_eq!(job["movieHasFile"], false);
        }
        let (owners, sort) = if media == "tv" {
            ("seriesIds=99&seriesIds=1", "episode.title")
        } else {
            ("movieIds=99&movieIds=1", "year")
        };
        let (_, filtered) = request(
            &base,
            "GET",
            &format!(
                "{queue}?{owners}&sortKey={sort}&quality={}",
                job["quality"]["quality"]["id"]
            ),
            Value::Null,
        )
        .await;
        assert_eq!(filtered["sortKey"], sort);
        assert_eq!(filtered["records"][0], *job);
        let history = format!("/{mount}/api/v3/history?downloadId={hash}");
        let (code, v) = request(&base, "GET", &history, Value::Null).await;
        assert_eq!(code, 200, "{v}");
        assert_eq!(v["records"][0]["eventType"], "grabbed");
        let id = v["records"][0]["id"].as_i64().unwrap();
        let fail = |prefix: &str| http.post(format!("{base}/{prefix}/api/v3/history/failed/{id}"));
        assert_eq!(fail(other).send().await.unwrap().status(), 404);
        assert_eq!(fail(mount).body("{}").send().await.unwrap().status(), 200);
        assert_eq!(fail(mount).send().await.unwrap().status(), 409);
        let (_, failed) = request(&base, "GET", &queue, Value::Null).await;
        assert_eq!(failed["records"][0]["trackedDownloadState"], "failed");
        let (_, v) = request(&base, "GET", &history, Value::Null).await;
        assert_eq!(v["totalRecords"], 2);
        assert!(
            v["records"]
                .as_array()
                .unwrap()
                .iter()
                .any(|e| e["eventType"] == "downloadFailed")
        );
        // The native feed shows the same receipt, newest first.
        let native = format!("/api/v1/history?media_type={media}");
        let (code, v) = request(&base, "GET", &native, Value::Null).await;
        assert_eq!(code, 200, "{v}");
        assert_eq!(v["total"], 2, "{v}");
        for origin in ["native_failure", "native_grab"] {
            let (_, one) = request(
                &base,
                "GET",
                &format!("{native}&origin={origin}"),
                Value::Null,
            )
            .await;
            assert_eq!(one["total"], 1, "{one}");
            assert_eq!(one["items"][0]["origin"], origin);
            assert_eq!(one["items"][0]["hash"], hash);
            assert_eq!(one["items"][0]["client"], app.sab["name"]);
            assert_eq!(one["items"][0]["indexer"], app.indexer["name"]);
            assert_eq!(
                one["items"][0]["failed_at"].is_string(),
                origin == "native_failure"
            );
        }
    }
    db.execute(
        "DELETE FROM download_refresh_snapshots WHERE media_type='tv'",
        (),
    )
    .await
    .unwrap();
    for (media, expected) in [("tv", json!([])), ("movies", json!([1]))] {
        let calendar =
            format!("/api/v1/{media}/calendar?start=2020-01-01&end=2020-01-03&unmonitored=true");
        let (code, page) = request(&base, "GET", &calendar, Value::Null).await;
        assert_eq!(code, 200, "{page}");
        assert_eq!(page["queued_ids"], expected);
    }
    assert_eq!(count(&app.db,"SELECT count(*) FROM download_failures WHERE manual=1 AND replacement!='disabled' AND blocklisted=1").await,2);
    // Failed releases are on the blocklist of their own application, and removing one there
    // lets searches take it again (#329).
    for (mount, other, key) in [
        ("sonarr", "radarr", "seriesId"),
        ("radarr", "sonarr", "movieId"),
    ] {
        let path = format!("/{mount}/api/v3/blocklist");
        let (code, page) = request(&base, "GET", &path, Value::Null).await;
        assert_eq!((code, &page["totalRecords"]), (200, &json!(1)), "{page}");
        let record = &page["records"][0];
        assert!(record[key].is_number(), "{record}");
        assert_eq!(record["message"], "Marked as failed");
        assert!(record["indexer"].is_string(), "{record}");
        let foreign = format!("/{other}/api/v3/blocklist/{}", record["id"]);
        assert_eq!(request(&base, "DELETE", &foreign, Value::Null).await.0, 404);
        let own = format!("{path}/{}", record["id"]);
        for _ in 0..2 {
            // Upstream answers a deletion with an empty body.
            let url = format!("{base}{own}");
            let response = reqwest::Client::builder()
                .no_proxy()
                .build()
                .unwrap()
                .delete(url)
                .send()
                .await
                .unwrap();
            assert_eq!(response.status(), 200);
        }
        let (_, page) = request(&base, "GET", &path, Value::Null).await;
        assert_eq!(page["totalRecords"], 0);
    }
}

#[tokio::test]
async fn pending_queue_cancellation_never_submits_or_removes_client_data() {
    use hrrdarr::{api::MediaDomain, v3};
    let _flow = FLOW_LOCK.lock().await;
    let app = usenet_app("v3-pending", UsenetFixture::Sab).await;
    // A pack is one row, under its first episode, and is cancelled as one (#441).
    app.state.season_pack.store(true, Ordering::SeqCst);
    app.db
        .connect()
        .await
        .unwrap()
        .execute(
            "INSERT INTO episodes(id,series_id,season,number,title,runtime,air_date_utc) VALUES(2,1,1,2,'Next',45,'2020-01-08 00:00:00')",
            (),
        )
        .await
        .unwrap();
    let (base, _server) = serve(
        axum::Router::new()
            .nest("/sonarr", v3::router(app.db.clone(), MediaDomain::Tv))
            .nest("/radarr", v3::router(app.db.clone(), MediaDomain::Movies)),
    )
    .await;
    let http = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(10))
        .build()
        .unwrap();
    let driver = commands::start_driven_with_metadata(
        app.db.clone(),
        app.client.clone(),
        app.metadata.clone(),
    )
    .await
    .unwrap();
    for (media, mount, other) in [("tv", "sonarr", "radarr"), ("movies", "radarr", "sonarr")] {
        let (code, v) = enqueue(&app.base, target(&app.indexer, &app.sab, media)).await;
        assert_eq!(code, 202, "{v}");
        // A single driven step captures the feed. Stop before preparation.
        for _ in 0..40 {
            driver.step().await.unwrap();
            if count(
                &app.db,
                "SELECT count(*) FROM rss_candidates WHERE status='pending'",
            )
            .await
                == 1
            {
                break;
            }
        }
        if media == "movies" {
            // Two waves fit the live queue cap while leaving 1,024 unrelated cancellations.
            let c = app.db.connect().await.unwrap();
            for wave in 0..2 {
                c.execute("WITH RECURSIVE seq(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM seq WHERE n<512)
                   INSERT INTO rss_candidates(id,command_id,media_type,indexer_id,indexer_revision,
                     client_id,client_revision,selection_kind,fingerprint,title,private_payload,movie_id,
                     status,decision_reasons_json,created_at,updated_at)
                   SELECT printf('00000000-0000-4000-8000-%012x',n+(SELECT count(*) FROM rss_candidates WHERE status='cancelled')),
                     command_id,media_type,indexer_id,indexer_revision,client_id,client_revision,selection_kind,
                     lower(hex(randomblob(32))),'Older',private_payload,movie_id,'pending','[]',created_at,updated_at
                   FROM rss_candidates CROSS JOIN seq WHERE status='pending' AND title!='Older'", ()).await.unwrap();
                if wave == 0 {
                    let queue = format!("/{mount}/api/v3/queue");
                    let (_, details) =
                        request(&base, "GET", &format!("{queue}/details"), Value::Null).await;
                    let ids: Vec<_> = details
                        .as_array()
                        .unwrap()
                        .iter()
                        .filter(|r| r["title"] == "Older")
                        .take(101)
                        .map(|r| &r["id"])
                        .collect();
                    assert_eq!(ids.len(), 101);
                    let response = http
                        .delete(format!("{base}{queue}/bulk"))
                        .header("content-type", "application/json")
                        .body(json!({"ids":ids}).to_string())
                        .send()
                        .await
                        .unwrap();
                    assert_eq!(response.status(), 200);
                }
                assert_eq!(c.execute("UPDATE rss_candidates SET status='cancelled',private_payload=NULL WHERE title='Older' AND status='pending'", ()).await.unwrap(), if wave == 0 {411} else {512});
            }
            // Retained cancellations outlive their commands and do not count against this feed.
            assert_eq!(
                c.execute(
                    "UPDATE rss_candidates SET command_id=NULL WHERE title='Older'",
                    ()
                )
                .await
                .unwrap(),
                1024
            );
        }
        let path = format!("/{mount}/api/v3/queue");
        let (code, queue) = request(&base, "GET", &path, Value::Null).await;
        assert_eq!(code, 200, "{queue}");
        let row = &queue["records"][0];
        assert_eq!(row["status"], "queued", "{queue}");
        assert_eq!(row["size"], 1_073_741_824, "{queue}");
        assert_eq!(row["sizeleft"], row["size"]);
        if media == "tv" {
            let (_, details) = request(
                &base,
                "GET",
                &format!("{path}/details?episodeIds=99&episodeIds=1"),
                Value::Null,
            )
            .await;
            assert_eq!(details[0], *row);
        }
        assert_eq!(queue["totalRecords"], 1, "{queue}");
        if media == "tv" {
            assert_eq!(row["episodeId"], 1, "{queue}");
        }
        let id = row["id"].as_i64().unwrap();
        let one = format!("{base}{path}/{id}");
        let url = format!("{one}?removeFromClient=false");
        let send = |url: &str| http.delete(url).send();
        let invalid = send(&format!("{url}&skipRedownload=maybe")).await.unwrap();
        assert_eq!(invalid.status(), 400);
        assert!(invalid.text().await.unwrap().contains("skipRedownload"));
        assert_eq!(
            send(&url.replace(mount, other)).await.unwrap().status(),
            404
        );
        let bulk = |ids: Vec<i64>| {
            http.delete(format!("{base}{path}/bulk?removeFromClient=false"))
                .header("content-type", "application/json")
                .body(json!({"ids":ids}).to_string())
                .send()
        };
        assert_eq!(bulk(vec![id, 2147483647]).await.unwrap().status(), 404);
        assert_eq!(bulk((1..=101).collect()).await.unwrap().status(), 404);
        assert_eq!(
            count(
                &app.db,
                "SELECT count(*) FROM rss_candidates WHERE status='pending'"
            )
            .await,
            1
        );
        if media == "tv" {
            let block = format!("{url}&blocklist=true&changeCategory=true");
            assert_eq!(send(&block).await.unwrap().status(), 200);
            let (_, list) = request(
                &base,
                "GET",
                &format!("/{mount}/api/v3/blocklist"),
                Value::Null,
            )
            .await;
            assert_eq!(list["totalRecords"], 1, "{list}");
            assert_eq!(bulk(vec![id]).await.unwrap().status(), 200);
        } else {
            assert_eq!(bulk(vec![id]).await.unwrap().status(), 200);
            // Upstream's default asks for the client job to go too. There is none.
            assert_eq!(send(&one).await.unwrap().status(), 200);
        }
        // Cancellation is replayable, but that receipt can no longer be grabbed.
        assert_eq!(
            http.post(format!("{base}{path}/grab/{id}"))
                .send()
                .await
                .unwrap()
                .status(),
            409
        );
        assert_eq!(
            request(&base, "GET", &path, Value::Null).await.1["totalRecords"],
            0
        );
    }
    for _ in 0..5 {
        driver.step().await.unwrap();
    }
    assert_eq!(count(&app.db,"SELECT count(*) FROM rss_candidates WHERE status='cancelled' AND private_payload IS NULL").await,1026);
    assert!(app.state.adds.lock().unwrap().is_empty());
}

#[tokio::test]
async fn native_pending_removal_is_atomic_and_blocks_only_when_requested() {
    let _flow = FLOW_LOCK.lock().await;
    let app = usenet_app("native-pending", UsenetFixture::Sab).await;
    let worker = commands::start_driven_with_metadata(
        app.db.clone(),
        app.client.clone(),
        app.metadata.clone(),
    )
    .await
    .unwrap();
    for media in ["tv", "movies"] {
        let (code, v) = enqueue(&app.base, target(&app.indexer, &app.sab, media)).await;
        assert_eq!(code, 202, "{v}");
        for _ in 0..40 {
            worker.step().await.unwrap();
            if count(
                &app.db,
                "SELECT count(*) FROM rss_candidates WHERE status='pending'",
            )
            .await
                == 1
            {
                break;
            }
        }
        let uuid = request(
            &app.base,
            "GET",
            &format!("/api/v1/rss/candidates?media_type={media}&status=pending"),
            Value::Null,
        )
        .await
        .1["items"][0]["id"]
            .clone();
        let native = format!("/api/v1/{media}/queue/remove-pending");
        assert_eq!(
            request(
                &app.base,
                "POST",
                &native,
                json!({"ids":[uuid,"00000000-0000-0000-0000-000000000000"],"blocklist":true})
            )
            .await
            .0,
            404
        );
        assert_eq!(
            count(&app.db, "SELECT count(*) FROM download_failures").await,
            if media == "tv" { 0 } else { 1 }
        );
        assert_eq!(
            request(
                &app.base,
                "POST",
                &native,
                json!({"ids":[uuid],"blocklist":media=="tv"})
            )
            .await,
            (200, json!(1))
        );
        assert_eq!(
            count(
                &app.db,
                "SELECT count(*) FROM download_failures WHERE blocklisted=1"
            )
            .await,
            1
        );

        let (_, list) = request(
            &app.base,
            "GET",
            &format!("/api/v1/rss/candidates?media_type={media}&status=pending"),
            Value::Null,
        )
        .await;
        assert_eq!(list["total"], 0);
    }
    assert!(app.state.adds.lock().unwrap().is_empty());
}

#[tokio::test]
async fn queue_grab_skips_only_configured_delay_and_reuses_receipt() {
    use hrrdarr::{api::MediaDomain, v3};
    let _flow = FLOW_LOCK.lock().await;
    for veto in [false, true] {
        let app = usenet_app(
            if veto { "v3-grab-veto" } else { "v3-grab" },
            UsenetFixture::Sab,
        )
        .await;
        app.state.recent_release.store(true, Ordering::SeqCst);
        let c = app.db.connect().await.unwrap();
        c.execute(
            "UPDATE release_delay_policies SET usenet_delay_minutes=60",
            (),
        )
        .await
        .unwrap();
        let (base, _server) = serve(
            axum::Router::new()
                .nest("/sonarr", v3::router(app.db.clone(), MediaDomain::Tv))
                .nest("/radarr", v3::router(app.db.clone(), MediaDomain::Movies)),
        )
        .await;
        let http = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(10))
            .build()
            .unwrap();
        let driver = commands::start_driven_with_metadata(
            app.db.clone(),
            app.client.clone(),
            app.metadata.clone(),
        )
        .await
        .unwrap();
        for media in ["tv", "movies"] {
            let (code, v) = enqueue(&app.base, target(&app.indexer, &app.sab, media)).await;
            assert_eq!(code, 202, "{v}");
        }
        for _ in 0..40 {
            driver.step().await.unwrap();
            if count(&app.db,"SELECT count(*) FROM rss_candidates WHERE status='pending' AND not_before>unixepoch()").await==2 { break; }
        }
        assert!(app.state.adds.lock().unwrap().is_empty());
        for (media, mount, other) in [("tv", "sonarr", "movies"), ("movies", "radarr", "tv")] {
            let path = format!("/{mount}/api/v3/queue");
            let (code, queue) = request(&base, "GET", &path, Value::Null).await;
            assert_eq!(code, 200, "{queue}");
            let row = &queue["records"][0];
            assert_eq!(row["status"], "delay", "{queue}");
            let id = row["id"].as_i64().unwrap();
            let (_, receipts) = request(
                &app.base,
                "GET",
                &format!("/api/v1/rss/candidates?media_type={media}"),
                Value::Null,
            )
            .await;
            let uuid = receipts["items"][0]["id"].as_str().unwrap();
            let native = format!("/api/v1/{media}/queue/grab");
            assert_eq!(
                request(
                    &app.base,
                    "POST",
                    &format!("/api/v1/{other}/queue/grab/{uuid}"),
                    Value::Null
                )
                .await
                .0,
                404
            );
            let batch = |ids: Vec<i64>| {
                http.post(format!("{base}{path}/grab/bulk"))
                    .header("content-type", "application/json")
                    .body(json!({"ids":ids}).to_string())
                    .send()
            };
            assert_eq!(batch(vec![id, id]).await.unwrap().status(), 400);
            assert_eq!(
                batch(vec![id, if id == 1 { 2 } else { 1 }])
                    .await
                    .unwrap()
                    .status(),
                404
            );
            assert_eq!(
                request(
                    &app.base,
                    "POST",
                    &format!("{native}/bulk"),
                    json!({"ids":[uuid,"00000000-0000-0000-0000-000000000000"]})
                )
                .await
                .0,
                404
            );
            // The first UUID in a failed batch must retain its delay.
            assert_eq!(count(&app.db,&format!("SELECT count(*) FROM rss_candidates WHERE media_type='{media}' AND queue_grab_requested=0 AND not_before>unixepoch()")).await,1);
            let single = || http.post(format!("{base}{path}/grab/{id}")).send();
            if veto {
                assert_eq!(
                    request(&app.base, "POST", &format!("{native}/{uuid}"), Value::Null)
                        .await
                        .0,
                    202
                );
            }
            assert_eq!(single().await.unwrap().status(), 200);
            assert_eq!(batch(vec![id]).await.unwrap().status(), 200);
            assert_eq!(
                request(
                    &app.base,
                    "POST",
                    &format!("{native}/bulk"),
                    json!({"ids":[uuid]})
                )
                .await,
                (202, json!(1))
            );
        }
        assert_eq!(count(&app.db,"SELECT count(*) FROM rss_candidates WHERE queue_grab_requested=1 AND status='pending' AND not_before IS NULL").await,2);
        assert!(app.state.adds.lock().unwrap().is_empty());
        // Restart before dispatch. A grab remains RSS work and must see changes
        // made since the operator request, even on the first recovered step.
        drop(driver);
        if veto {
            c.execute_batch("UPDATE episodes SET monitored=0; UPDATE movie_metadata SET digital_release='2099-01-01T00:00:00Z';").await.unwrap();
        }
        let driver = commands::start_driven_with_metadata(
            app.db.clone(),
            app.client.clone(),
            app.metadata.clone(),
        )
        .await
        .unwrap();
        for _ in 0..60 {
            driver.step().await.unwrap();
            if count(
                &app.db,
                "SELECT count(*) FROM rss_candidates WHERE status IN ('observed','rejected')",
            )
            .await
                == 2
            {
                break;
            }
        }
        if veto {
            for (media, reason) in [("tv", "not_monitored"), ("movies", "movie_unavailable")] {
                assert_eq!(count(&app.db,&format!("SELECT count(*) FROM rss_candidates WHERE media_type='{media}' AND EXISTS(SELECT 1 FROM json_each(decision_reasons_json) WHERE value='{reason}')")).await,1);
            }
        }
        let expected = if veto { "rejected" } else { "observed" };
        assert_eq!(
            count(
                &app.db,
                &format!("SELECT count(*) FROM rss_candidates WHERE status='{expected}'")
            )
            .await,
            2
        );
        assert_eq!(
            app.state.adds.lock().unwrap().len(),
            if veto { 0 } else { 2 }
        );
    }
}

#[tokio::test]
async fn unfiltered_history_exposes_native_grabs_and_failures() {
    use hrrdarr::{api::MediaDomain, v3};
    let _flow = FLOW_LOCK.lock().await;
    let app = usenet_app("v3-history-feed", UsenetFixture::Sab).await;
    let client = app.sab["id"].as_str().unwrap();
    let (base, _server) = serve(
        axum::Router::new()
            .nest("/sonarr", v3::router(app.db.clone(), MediaDomain::Tv))
            .nest("/radarr", v3::router(app.db.clone(), MediaDomain::Movies)),
    )
    .await;
    let http = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(10))
        .build()
        .unwrap();
    // Retain the receipts: disable automatic failure processing on both domains.
    for media in ["tv", "movies"] {
        let path = format!("/api/v1/download-processing/policies/{client}/{media}");
        let (code, policy) = request(&app.base, "GET", &path, Value::Null).await;
        assert_eq!(code, 200);
        let (code, v) = request(&app.base, "PUT", &path, json!({"revision":policy["revision"],"provider_revision":app.sab["revision"],"enabled":false,"mode":"copy"})).await;
        assert_eq!(code, 200, "{v}");
        let (code, v) = enqueue(&app.base, target(&app.indexer, &app.sab, media)).await;
        assert_eq!(code, 202, "{v}");
    }
    let driver = commands::start_driven_with_metadata(
        app.db.clone(),
        app.client.clone(),
        app.metadata.clone(),
    )
    .await
    .unwrap();
    wait_observed(&app, &driver, 2).await;
    for (media, mount, other) in [("tv", "sonarr", "radarr"), ("movies", "radarr", "sonarr")] {
        let (code, v) = request(&app.base, "POST", "/api/v1/commands", json!({"name":"refresh_downloads","target":{"provider_id":client,"media_type":media},"provider_revision":app.sab["revision"],"priority":"high"})).await;
        assert_eq!(code, 202, "{v}");
        let snapshot = wait_markable(&app, &driver, client, media).await;
        let hash = snapshot["items"][0]["download"]["hash"].as_str().unwrap();
        let filtered_path = format!("/{mount}/api/v3/history?downloadId={hash}");
        let (code, filtered) = request(&base, "GET", &filtered_path, Value::Null).await;
        assert_eq!(code, 200, "{filtered}");
        assert_eq!(filtered["totalRecords"], 1);
        assert_eq!(filtered["records"][0]["eventType"], "grabbed");
        let grab_id = filtered["records"][0]["id"].as_i64().unwrap();
        assert_eq!(
            http.post(format!("{base}/{mount}/api/v3/history/failed/{grab_id}"))
                .send()
                .await
                .unwrap()
                .status(),
            200
        );
        let (_, filtered) = request(&base, "GET", &filtered_path, Value::Null).await;
        assert_eq!(filtered["totalRecords"], 2);
        // The unfiltered feed exposes the same events under the same public IDs.
        let (code, feed) = request(
            &base,
            "GET",
            &format!("/{mount}/api/v3/history"),
            Value::Null,
        )
        .await;
        assert_eq!(code, 200, "{feed}");
        assert_eq!(feed["totalRecords"], 2);
        let filtered_by_id: HashMap<i64, Value> = filtered["records"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| (r["id"].as_i64().unwrap(), r.clone()))
            .collect();
        for record in feed["records"].as_array().unwrap() {
            assert_eq!(record, &filtered_by_id[&record["id"].as_i64().unwrap()]);
            assert!(record["quality"]["revision"]["isRepack"].is_boolean());
            assert!(record["languages"].is_array());
            assert!(record["customFormats"].is_array());
            assert!(record["customFormatScore"].is_number());
            assert!(record["qualityCutoffNotMet"].is_boolean());
            if record["eventType"] == "downloadFailed" {
                assert_eq!(record["data"]["message"], "Manually marked as failed");
            }
        }
        assert!(
            feed["records"]
                .as_array()
                .unwrap()
                .iter()
                .any(|r| r["eventType"] == "downloadFailed")
        );
        // Date, parent and episode selectors reach the receipt events too.
        let (code, since) = request(
            &base,
            "GET",
            &format!("/{mount}/api/v3/history/since?date=2000-01-01T00:00:00Z"),
            Value::Null,
        )
        .await;
        assert_eq!(code, 200, "{since}");
        assert_eq!(since.as_array().unwrap().len(), 2);
        let (_, since_none) = request(
            &base,
            "GET",
            &format!("/{mount}/api/v3/history/since?date=2999-01-01T00:00:00Z"),
            Value::Null,
        )
        .await;
        assert_eq!(since_none, json!([]));
        let scoped = if media == "tv" {
            format!("/{mount}/api/v3/history/series?seriesId=1")
        } else {
            format!("/{mount}/api/v3/history/movie?movieId=1")
        };
        let (code, scoped) = request(&base, "GET", &scoped, Value::Null).await;
        assert_eq!(code, 200, "{scoped}");
        assert_eq!(scoped.as_array().unwrap().len(), 2);
        if media == "tv" {
            let episode_id = feed["records"][0]["episodeId"].as_i64().unwrap();
            let (code, by_episode) = request(
                &base,
                "GET",
                &format!("/{mount}/api/v3/history?episodeId={episode_id}"),
                Value::Null,
            )
            .await;
            assert_eq!(code, 200, "{by_episode}");
            assert_eq!(by_episode["totalRecords"], 2);
        }
        // The sibling mount keeps its own receipts and never exposes these IDs,
        // even for the coincident native media ID 1 on both applications.
        let (code, sibling) = request(
            &base,
            "GET",
            &format!("/{other}/api/v3/history"),
            Value::Null,
        )
        .await;
        assert_eq!(code, 200, "{sibling}");
        for record in sibling["records"].as_array().unwrap() {
            assert!(!filtered_by_id.contains_key(&record["id"].as_i64().unwrap()));
        }
        let (code, foreign) = request(
            &base,
            "GET",
            &format!("/{other}/api/v3/history?downloadId={hash}"),
            Value::Null,
        )
        .await;
        assert_eq!(code, 200);
        assert_eq!(foreign["totalRecords"], 0);
        // Reasoning: the native feed left grabs and failures out until #330. It now lists both.
        let (code, native) = request(
            &app.base,
            "GET",
            &format!("/api/v1/history?media_type={media}"),
            Value::Null,
        )
        .await;
        assert_eq!(code, 200, "{native}");
        assert_eq!(native["total"], 2);
        // One-based paging walks the merged feed without gaps or repeats.
        let mut paged = Vec::new();
        for page in 1..=2 {
            let (code, p) = request(
                &base,
                "GET",
                &format!("/{mount}/api/v3/history?page={page}&pageSize=1"),
                Value::Null,
            )
            .await;
            assert_eq!(code, 200, "{p}");
            assert_eq!(p["totalRecords"], 2);
            assert_eq!(p["records"].as_array().unwrap().len(), 1);
            paged.push(p["records"][0]["id"].as_i64().unwrap());
        }
        paged.sort_unstable();
        let mut expected: Vec<i64> = filtered_by_id.keys().copied().collect();
        expected.sort_unstable();
        assert_eq!(paged, expected);
        let (_, beyond) = request(
            &base,
            "GET",
            &format!("/{mount}/api/v3/history?page=3&pageSize=1"),
            Value::Null,
        )
        .await;
        assert_eq!(beyond["records"], json!([]));
        // eventType filters by the shared Sonarr/Radarr integer enum: 1 grabbed,
        // 4 downloadFailed. Repeated keys and comma-separated lists both bind.
        for (query, count, kind) in [
            ("eventType=1", 1, "grabbed"),
            ("eventType=4", 1, "downloadFailed"),
            ("eventType=1&eventType=4", 2, ""),
            ("eventType=1,4", 2, ""),
            ("eventType=3", 0, ""),
        ] {
            let (code, v) = request(
                &base,
                "GET",
                &format!("/{mount}/api/v3/history?{query}"),
                Value::Null,
            )
            .await;
            assert_eq!(code, 200, "{query}: {v}");
            assert_eq!(v["totalRecords"], count, "{query}: {v}");
            if !kind.is_empty() {
                assert_eq!(v["records"][0]["eventType"], kind, "{query}: {v}");
            }
        }
        for bad_query in ["eventType=abc", "eventType=-1", "eventType="] {
            let (code, _) = request(
                &base,
                "GET",
                &format!("/{mount}/api/v3/history?{bad_query}"),
                Value::Null,
            )
            .await;
            assert_eq!(code, 400, "{bad_query}");
        }
        // The scalar since endpoint takes a single eventType and rejects arrays.
        let (code, since_grab) = request(
            &base,
            "GET",
            &format!("/{mount}/api/v3/history/since?date=2000-01-01T00:00:00Z&eventType=1"),
            Value::Null,
        )
        .await;
        assert_eq!(code, 200, "{since_grab}");
        assert_eq!(since_grab.as_array().unwrap().len(), 1);
        assert_eq!(since_grab[0]["eventType"], "grabbed");
        let (code, _) = request(
            &base,
            "GET",
            &format!(
                "/{mount}/api/v3/history/since?date=2000-01-01T00:00:00Z&eventType=1&eventType=4"
            ),
            Value::Null,
        )
        .await;
        assert_eq!(code, 400);
        // downloadId combines with eventType on the receipt feed.
        for (et, count, kind) in [(1, 1, "grabbed"), (4, 1, "downloadFailed"), (3, 0, "")] {
            let (code, v) = request(
                &base,
                "GET",
                &format!("/{mount}/api/v3/history?downloadId={hash}&eventType={et}"),
                Value::Null,
            )
            .await;
            assert_eq!(code, 200, "{v}");
            assert_eq!(v["totalRecords"], count, "et={et}: {v}");
            if !kind.is_empty() {
                assert_eq!(v["records"][0]["eventType"], kind);
            }
        }
    }
}

#[tokio::test]
async fn receipt_ownership_is_a_semijoin_with_multiple_claims() {
    use hrrdarr::{api::MediaDomain, v3};
    let _flow = FLOW_LOCK.lock().await;
    let app = usenet_app("v3-cardinality", UsenetFixture::Sab).await;
    let (base, _server) =
        serve(axum::Router::new().nest("/radarr", v3::router(app.db.clone(), MediaDomain::Movies)))
            .await;
    let (code, command) = enqueue(&app.base, target(&app.indexer, &app.sab, "movies")).await;
    assert_eq!(code, 202, "{command}");
    let command_id = command["id"].as_str().unwrap();
    let c = app.db.connect().await.unwrap();
    let candidate = "00000000-0000-4000-8000-0000000000aa";
    c.execute(
        "INSERT INTO rss_candidates(id,command_id,media_type,indexer_id,indexer_revision,
           client_id,client_revision,fingerprint,title,private_payload,movie_id,status,
           decision_reasons_json,not_before,created_at,updated_at)
         SELECT ?1,id,media_type,indexer_id,indexer_revision,client_id,client_revision,
           printf('%064x',99),'Multi.Hash.2001.1080p.WEB-DL',zeroblob(29),1,'pending',
           '[]',unixepoch()+86400,unixepoch(),unixepoch()
         FROM rss_commands WHERE id=?2",
        libsql::params![candidate, command_id],
    )
    .await
    .unwrap();
    // A prepared candidate may carry several hashes; claim two of them, then observe.
    c.execute_batch(&format!(
        "UPDATE rss_candidates SET status='prepared',not_before=NULL,
           submission_identity_json=json_object('version',1,
             'target',json_object('media_type','movie','id',movie_id),
             'hashes',json_array(printf('%040x',1),printf('%064x',2)),
             'settings_fingerprint',printf('%064x',1),'payload_sha256',fingerprint)
         WHERE id='{candidate}';
         INSERT INTO rss_hash_claims(client_id,hash,candidate_id)
           SELECT client_id,printf('%040x',1),id FROM rss_candidates WHERE id='{candidate}';
         INSERT INTO rss_hash_claims(client_id,hash,candidate_id)
           SELECT client_id,printf('%064x',2),id FROM rss_candidates WHERE id='{candidate}';
         UPDATE rss_candidates SET status='submitting',private_payload=NULL WHERE id='{candidate}';
         UPDATE rss_candidates SET status='observed',observed_hash=printf('%040x',1)
           WHERE id='{candidate}';"
    ))
    .await
    .unwrap();
    assert_eq!(
        count(&app.db, "SELECT count(*) FROM rss_hash_claims WHERE candidate_id='00000000-0000-4000-8000-0000000000aa'").await,
        2
    );
    let (code, feed) = request(&base, "GET", "/radarr/api/v3/history", Value::Null).await;
    assert_eq!(code, 200, "{feed}");
    // Ownership is a semijoin: two claims for one candidate yield one receipt.
    assert_eq!(
        feed["totalRecords"], 1,
        "two claims must not duplicate: {feed}"
    );
    assert_eq!(feed["records"][0]["eventType"], "grabbed");
    assert_eq!(feed["records"][0]["downloadId"], format!("{:040x}", 1));
}
