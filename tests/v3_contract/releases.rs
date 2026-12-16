use super::*;
use hrrdarr::{api::MediaDomain, v3};

#[tokio::test]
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
    providers(&base, &peer).await;
    let (wire, wire_server) = mount(db.clone(), client.clone()).await;
    let c = db.connect().await.unwrap();
    let runtime = commands::start(db.clone(), client).await.unwrap();
    for (app, other, query, bad, before) in [
        ("sonarr", "radarr", "episodeId=1", "movieId=1", 0),
        ("radarr", "sonarr", "movieId=1", "episodeId=1", 1),
    ] {
        let path = format!("/{app}/api/v3/release");
        assert_eq!(
            request(&wire, "GET", &format!("{path}?{bad}"), Value::Null)
                .await
                .0,
            400
        );
        let offers = listed(&wire, &path, query).await;
        assert_eq!(offers.len(), 2);
        assert_eq!(state.adds.lock().unwrap().len(), before);
        let chosen = offers
            .iter()
            .find(|r| r["title"].as_str().unwrap().contains("720p"))
            .unwrap();
        assert_eq!(chosen["downloadAllowed"], true);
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
        let mut forged = chosen.clone();
        forged["downloadUrl"] = json!("http://127.0.0.1:1/PRIVATE_RSS_LOCATOR");
        assert_eq!(request(&wire, "POST", &path, forged).await.0, 400);
        let mut relabeled = chosen.clone();
        relabeled["title"] = json!("not the selected title");
        let (first, replay) = tokio::join!(
            request(&wire, "POST", &path, relabeled),
            request(&wire, "POST", &path, chosen.clone())
        );
        assert_eq!(first.0, 200, "{first:?}");
        assert_eq!(first, replay);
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
        observed(&base, &id).await;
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
    let (provider, _) = providers(&base, &base).await;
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
        invalid.as_object_mut().unwrap().remove("magnetUrl");
        invalid["downloadUrl"] = json!("http://other.invalid/PRIVATE_RSS_LOCATOR");
        assert_eq!(request(&wire, "POST", &path, invalid).await.0, 400);
        let (first, replay) = tokio::join!(
            request(&wire, "POST", &path, body.clone()),
            request(&wire, "POST", &path, body.clone())
        );
        assert_eq!(first.0, 200, "{first:?}");
        // Each reference maps a single push through its decision list.
        assert_eq!(first.1.as_array().unwrap().len(), 1);
        assert_eq!(first.1[0]["rejected"], false);
        assert_eq!(first.1[0]["title"], body["title"]);
        assert_eq!(first, replay);
        // The original receipt owns the effect even if the indexer has since changed.
        c.execute(
            "UPDATE providers SET name=name || ' renamed',revision=revision+1 WHERE id=?",
            [provider["id"].as_str().unwrap()],
        )
        .await
        .unwrap();
        assert_eq!(request(&wire, "POST", &path, body.clone()).await, first);
        let mut changed = body.clone();
        changed["protocol"] = json!("usenet");
        assert_eq!(request(&wire, "POST", &path, changed).await.0, 409);
        body["size"] = json!(99);
        assert_eq!(request(&wire, "POST", &path, body).await.0, 409);
    }
    // No scheduler is running. The committed receipt owns the pending effect.
    assert_eq!(c.query("SELECT count(*) FROM release_push_receipts p JOIN rss_candidates c ON c.id=p.candidate_id WHERE c.status='pending'",()).await.unwrap().next().await.unwrap().unwrap().get::<i64>(0).unwrap(),2);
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
        providers(&base, &peer).await;
        let (wire, wire_server) = mount(db.clone(), client.clone()).await;
        let runtime = commands::start(db.clone(), client).await.unwrap();
        let tv = ("/sonarr/api/v3/release", "episodeId=1");
        let movie = ("/radarr/api/v3/release", "movieId=1");
        let ((own, own_query), (other, other_query)) =
            if edit_tv { (tv, movie) } else { (movie, tv) };
        let profiles = format!("{own}profile");
        let (status, mut profile) = request(
            &wire,
            "POST",
            &profiles,
            json!({"name":"Admission","enabled":true,"required":["Harbor"],"ignored":[],"tags":[]}),
        )
        .await;
        assert_eq!(status, 201, "{profile}");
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
        for row in changed {
            assert_eq!(row["rejected"], true);
            assert_eq!(row["rejections"], json!(["release_required_term_missing"]));
        }
        assert_eq!(listed(&wire, other, other_query).await, unaffected);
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
        assert_eq!(selected.0, 200);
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
        let runtime = commands::start(db, client).await.unwrap();
        let recovered =
            candidate_status(&base, receipt["id"].as_str().unwrap(), "needs_attention").await;
        assert_eq!(recovered["error_code"], "presence_unconfirmed");
        assert_eq!(
            recovered["target"]["media_type"],
            if edit_tv { "movies" } else { "tv" }
        );
        assert_eq!(
            request(&wire, "GET", &detail, Value::Null).await,
            (200, profile)
        );
        assert_eq!(request(&wire, "POST", other, chosen).await, selected);
        assert_eq!(state.adds.lock().unwrap().len(), 1);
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
        // Without a worker the first request stays in flight across the metadata change.
        for (attempt, count) in [1, 1, 2, 2].into_iter().enumerate() {
            assert_eq!(request(&wire, "GET", path, Value::Null).await.0, 202);
            let row = c.query("SELECT count(*),count(DISTINCT captured_target_json) FROM search_commands WHERE media_type=?", [domain]).await.unwrap().next().await.unwrap().unwrap();
            assert_eq!(row.get::<i64>(0).unwrap(), count);
            assert_eq!(row.get::<i64>(1).unwrap(), count);
            if attempt == 1 {
                c.execute(edit, ()).await.unwrap();
            }
        }
    }
    wire_server.stop().await;
    server.stop().await;
}
