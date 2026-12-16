//! Reuse the owned HTTP providers and native worker to produce real hash
//! claims, retained refresh commands and post-grab receipts.
#![allow(dead_code)]
include!("../../support/usenet_flow.rs");

#[tokio::test]
async fn failed_history_requires_a_current_owned_receipt() {
    use hrrdarr::{api::MediaDomain, v3};
    let app = usenet_app("v3-history", UsenetFixture::Sab).await;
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
    for _ in 0..40 {
        driver.step().await.unwrap();
        if count(
            &app.db,
            "SELECT count(*) FROM rss_candidates WHERE status='observed'",
        )
        .await
            == 2
        {
            break;
        }
    }
    for (media, mount, other) in [("tv", "sonarr", "radarr"), ("movies", "radarr", "sonarr")] {
        let (code,v)=request(&app.base,"POST","/api/v1/commands",json!({"name":"refresh_downloads","target":{"provider_id":client,"media_type":media},"provider_revision":app.sab["revision"],"priority":"high"})).await;
        assert_eq!(code, 202, "{v}");
        let path = format!("/api/v1/queue?provider_id={client}&media_type={media}");
        let mut snapshot = Value::Null;
        for _ in 0..40 {
            driver.step().await.unwrap();
            let (code, v) = request(&app.base, "GET", &path, Value::Null).await;
            if code == 200 && v["items"][0]["can_mark_failed"] == true {
                snapshot = v;
                break;
            }
        }
        let hash = snapshot["items"][0]["download"]["hash"].as_str().unwrap();
        let history = format!("/{mount}/api/v3/history?downloadId={hash}");
        let (code, v) = request(&base, "GET", &history, Value::Null).await;
        assert_eq!(code, 200, "{v}");
        assert_eq!(v["records"][0]["eventType"], "grabbed");
        let id = v["records"][0]["id"].as_i64().unwrap();
        let fail = |prefix: &str| http.post(format!("{base}/{prefix}/api/v3/history/failed/{id}"));
        assert_eq!(fail(other).send().await.unwrap().status(), 404);
        assert_eq!(fail(mount).body("{}").send().await.unwrap().status(), 400);
        assert_eq!(fail(mount).send().await.unwrap().status(), 200);
        assert_eq!(fail(mount).send().await.unwrap().status(), 409);
        let (_, v) = request(&base, "GET", &history, Value::Null).await;
        assert_eq!(v["totalRecords"], 2);
        assert!(
            v["records"]
                .as_array()
                .unwrap()
                .iter()
                .any(|e| e["eventType"] == "downloadFailed")
        );
    }
    assert_eq!(count(&app.db,"SELECT count(*) FROM download_failures WHERE manual=1 AND replacement='disabled' AND blocklisted=0").await,2);
}

#[tokio::test]
async fn pending_queue_cancellation_never_submits_or_removes_client_data() {
    use hrrdarr::{api::MediaDomain, v3};
    let app = usenet_app("v3-pending", UsenetFixture::Sab).await;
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
            for _ in 0..2 {
                c.execute("WITH RECURSIVE seq(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM seq WHERE n<512)
                   INSERT INTO rss_candidates(id,command_id,media_type,indexer_id,indexer_revision,
                     client_id,client_revision,selection_kind,fingerprint,title,private_payload,movie_id,
                     status,decision_reasons_json,created_at,updated_at)
                   SELECT printf('00000000-0000-4000-8000-%012x',n+(SELECT count(*) FROM rss_candidates WHERE status='cancelled')),
                     command_id,media_type,indexer_id,indexer_revision,client_id,client_revision,selection_kind,
                     lower(hex(randomblob(32))),'Older',private_payload,movie_id,'pending','[]',created_at,updated_at
                   FROM rss_candidates CROSS JOIN seq WHERE status='pending' AND title!='Older'", ()).await.unwrap();
                assert_eq!(c.execute("UPDATE rss_candidates SET status='cancelled',private_payload=NULL WHERE title='Older' AND status='pending'", ()).await.unwrap(), 512);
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
        let id = row["id"].as_i64().unwrap();
        let one = format!("{base}{path}/{id}");
        let url = format!("{one}?removeFromClient=false");
        let send = |url: &str| http.delete(url).send();
        assert_eq!(send(&one).await.unwrap().status(), 400);
        assert_eq!(
            send(&format!("{url}&blocklist=true"))
                .await
                .unwrap()
                .status(),
            400
        );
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
        assert_eq!(
            count(
                &app.db,
                "SELECT count(*) FROM rss_candidates WHERE status='pending'"
            )
            .await,
            1
        );
        if media == "tv" {
            assert_eq!(send(&url).await.unwrap().status(), 200);
            assert_eq!(bulk(vec![id]).await.unwrap().status(), 200);
        } else {
            assert_eq!(bulk(vec![id]).await.unwrap().status(), 200);
            assert_eq!(send(&url).await.unwrap().status(), 200);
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
async fn queue_grab_skips_only_configured_delay_and_reuses_receipt() {
    use hrrdarr::{api::MediaDomain, v3};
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
