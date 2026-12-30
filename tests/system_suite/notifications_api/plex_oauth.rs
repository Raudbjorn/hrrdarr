//! Plex.tv OAuth PIN sign-in, sealed token, path remapping, and TV/Movie rename & delete (`ntf.011`).
use super::*;

#[tokio::test]
async fn plex_pin_oauth_flow_remaps_paths_and_falls_back_to_static_token() {
    let h = harness().await;
    let key = CredentialKey::from_hex(KEY_HEX).unwrap();
    let base = h.fake_base.clone();

    // Path-mapping validation rejects incomplete pairs and traversal segments.
    for bad in [
        json!({"url":base,"map_from":"/tv"}),
        json!({"url":base,"map_to":"/remote/tv"}),
        json!({"url":base,"map_from":"relative/tv","map_to":"/remote/tv"}),
        json!({"url":base,"map_from":"/tv/../escape","map_to":"/remote/tv"}),
    ] {
        let cfg = input(
            "Bad Plex",
            "plex",
            bad,
            json!({}),
            tv_only(json!({"on_series_add":true})),
        );
        assert_eq!(h.call("POST", "/api/v1/notifications", cfg).await.0, 400);
    }

    // Create Plex without static auth_token: allowed because Plex.tv OAuth is available.
    let cfg = input(
        "Plex OAuth",
        "plex",
        json!({"url":base,"map_from":"/tv","map_to":"/remote/tv"}),
        json!({}),
        both(
            json!({"on_series_add":true,"on_import":true,"on_rename":true,"on_episode_file_delete":true}),
            json!({"on_import":true,"on_rename":true,"on_movie_file_delete":true,"on_movie_delete":true}),
        ),
    );
    let (code, created) = h.call("POST", "/api/v1/notifications", cfg).await;
    assert_eq!(code, 201, "{created}");
    assert_eq!(created["authorization"], "none");
    assert_eq!(created["secrets_configured"], json!([]));
    let id = created["id"].as_str().unwrap().to_owned();

    // Unconnected and without static token: fails cleanly with missing_credentials and no wire call.
    h.clear();
    h.sql("INSERT INTO series(id,title,path) VALUES(1,'Offline','/tv/offline');")
        .await;
    drain(&h).await;
    assert_eq!(
        last_delivery(&h).await,
        ("failed".into(), "missing_credentials".into())
    );
    assert!(h.seen().is_empty());

    // Start Plex.tv PIN authorization.
    let (code, started) = authorization(&h, "POST", &id, "").await;
    assert_eq!(code, 201, "{started}");
    assert_eq!(started["method"], "device");
    assert_eq!(started["state"], "none");
    assert_eq!(started["session"]["status"], "pending");
    assert_eq!(started["session"]["user_code"], "PLX1");
    assert!(
        started["session"]["verification_url"]
            .as_str()
            .unwrap()
            .contains("app.plex.tv/auth#?")
    );
    let pin_posts: Vec<_> = h
        .seen()
        .into_iter()
        .filter(|c| c.method == "POST" && c.target.starts_with("/api/v2/pins"))
        .collect();
    assert_eq!(pin_posts.len(), 1);
    assert!(pin_posts[0].target.contains("strong=true"));
    assert!(
        pin_posts[0]
            .headers
            .contains_key("x-plex-client-identifier")
    );

    // Polling before next_poll_at is paced without hitting plex.tv.
    h.clear();
    let (code, paced) = authorization(&h, "POST", &id, "/poll").await;
    assert_eq!(code, 200, "{paced}");
    assert_eq!(paced["session"]["status"], "pending");
    assert!(h.seen().is_empty());

    // Due poll while unapproved stays pending.
    hrrdarr::notifications::plex_auth::force_poll_due_for_tests(&h.db, &key, &id)
        .await
        .unwrap();
    let (code, pending) = authorization(&h, "POST", &id, "/poll").await;
    assert_eq!(code, 200, "{pending}");
    assert_eq!(pending["state"], "none");
    assert_eq!(pending["session"]["status"], "pending");
    assert_eq!(h.seen().len(), 1);

    // Approve on plex.tv, poll again -> connected and sealed.
    h.fake.plex.lock().unwrap().approved_token = Some("PLEX-OAUTH-SECRET-1".into());
    hrrdarr::notifications::plex_auth::force_poll_due_for_tests(&h.db, &key, &id)
        .await
        .unwrap();
    let (code, connected) = authorization(&h, "POST", &id, "/poll").await;
    assert_eq!(code, 200, "{connected}");
    assert_eq!(connected["state"], "connected");
    assert_eq!(connected["session"]["status"], "approved");
    let saved = read_notification(&h, &id).await;
    assert_eq!(saved["authorization"], "connected");
    assert_eq!(saved["secrets_configured"], json!([]));
    assert!(!saved.to_string().contains("PLEX-OAUTH-SECRET-1"));
    assert_eq!(
        h.count("SELECT count(*) FROM notifications WHERE instr(settings_json,'PLEX-OAUTH-SECRET')>0 OR instr(credentials,cast('PLEX-OAUTH-SECRET' AS BLOB))>0")
            .await,
        0
    );

    // TV add refreshes the remapped /remote/tv section (key 5) using the OAuth token.
    h.clear();
    h.sql("INSERT INTO series(id,title,path) VALUES(2,'Harbor','/tv/harbor');")
        .await;
    drain(&h).await;
    let refreshes: Vec<_> = h
        .seen()
        .into_iter()
        .filter(|c| c.target.contains("/refresh"))
        .collect();
    assert_eq!(refreshes.len(), 1, "{refreshes:?}");
    assert_eq!(
        refreshes[0].target,
        "/library/sections/5/refresh?path=%2Fremote%2Ftv%2Fharbor"
    );
    assert_eq!(refreshes[0].headers["x-plex-token"], "PLEX-OAUTH-SECRET-1");

    // Re-save with movie path remapping: preserves OAuth connection!
    let mut updated = saved.clone();
    for k in SERVER_FIELDS {
        updated.as_object_mut().unwrap().remove(k);
    }
    updated["settings"]["map_from"] = json!("/movies");
    updated["settings"]["map_to"] = json!("/remote/movies");
    updated["secrets"] = json!({});
    let (code, saved_mv) = h
        .call("PUT", &format!("/api/v1/notifications/{id}"), updated)
        .await;
    assert_eq!(code, 200, "{saved_mv}");
    assert_eq!(saved_mv["authorization"], "connected");

    // Movie rename & file delete refresh remapped movie section (key 6) with OAuth token.
    h.clear();
    let c = h.db.connect().await.unwrap();
    c.execute_batch(
        "INSERT INTO movie_metadata(id,tmdb_id,title,year) VALUES (50,5500,'OAuth Film',2025);
         INSERT INTO movies(id,metadata_id,path) VALUES (50,50,'/movies/OAuth Film');
         INSERT INTO movie_files(id,movie_id,path) VALUES (50,50,'/movies/OAuth Film/new.mkv');",
    )
    .await
    .unwrap();
    events::emit(
        &c,
        events::EventKind::Rename,
        events::Scope::Domain(hrrdarr::api::MediaDomain::Movies),
        Some(50),
        &json!({
            "paths": ["/movies/OAuth Film/new.mkv"],
            "previous_paths": ["/movies/OAuth Film/old.mkv"],
            "renamed_count": 1
        }),
    )
    .await
    .unwrap();
    drain(&h).await;
    let refreshes: Vec<_> = h
        .seen()
        .into_iter()
        .filter(|c| c.target.contains("/refresh"))
        .collect();
    assert_eq!(refreshes.len(), 1, "{refreshes:?}");
    assert_eq!(
        refreshes[0].target,
        "/library/sections/6/refresh?path=%2Fremote%2Fmovies%2FOAuth+Film"
    );
    assert_eq!(refreshes[0].headers["x-plex-token"], "PLEX-OAUTH-SECRET-1");

    // Movie file deletion triggers section 6 refresh too.
    h.clear();
    c.execute("DELETE FROM movie_files WHERE id=50", ())
        .await
        .unwrap();
    drain(&h).await;
    let refreshes: Vec<_> = h
        .seen()
        .into_iter()
        .filter(|c| c.target.contains("/refresh"))
        .collect();
    assert_eq!(refreshes.len(), 1, "{refreshes:?}");
    assert!(
        refreshes[0]
            .target
            .starts_with("/library/sections/6/refresh?path=%2Fremote%2Fmovies%2FOAuth+Film")
    );

    // Starting & cancelling a reauth session preserves the existing connected token.
    assert_eq!(authorization(&h, "POST", &id, "").await.0, 201);
    let (code, cancelled) = authorization(&h, "DELETE", &id, "/session").await;
    assert_eq!(code, 200, "{cancelled}");
    assert_eq!(cancelled["state"], "connected");
    assert!(cancelled["session"].is_null());

    let mut draft = read_notification(&h, &id).await;
    for key in SERVER_FIELDS {
        draft.as_object_mut().unwrap().remove(key);
    }
    draft["secrets"] = json!({});
    draft["settings"]["url"] = json!(format!("{base}/other"));
    h.clear();
    let (code, _) = h
        .call(
            "POST",
            "/api/v1/notifications/test",
            json!({"existing_id":id,"draft":draft}),
        )
        .await;
    assert_eq!(code, 200);
    assert!(h.seen().is_empty());
    // Disconnecting clears OAuth; saving a static auth_token takes over cleanly.
    let (code, disconnected) = authorization(&h, "DELETE", &id, "").await;
    assert_eq!(code, 200, "{disconnected}");
    assert_eq!(disconnected["state"], "none");
    let mut with_static = read_notification(&h, &id).await;
    for k in SERVER_FIELDS {
        with_static.as_object_mut().unwrap().remove(k);
    }
    with_static["secrets"] = json!({"auth_token": "STATIC-PLEX-TOKEN"});
    let (code, saved_static) = h
        .call("PUT", &format!("/api/v1/notifications/{id}"), with_static)
        .await;
    assert_eq!(code, 200, "{saved_static}");
    assert_eq!(saved_static["authorization"], "none");
    assert_eq!(saved_static["secrets_configured"], json!(["auth_token"]));
    h.clear();
    let (code, tested) = h
        .call(
            "POST",
            &format!("/api/v1/notifications/{id}/test"),
            json!(null),
        )
        .await;
    assert_eq!(code, 200, "{tested}");
    assert_eq!(tested["results"][0]["status"], "delivered");
    assert_eq!(h.seen()[0].headers["x-plex-token"], "STATIC-PLEX-TOKEN");

    // Changing servers drops both the pending PIN and the saved server token.
    assert_eq!(authorization(&h, "POST", &id, "").await.0, 201);
    draft["revision"] = read_notification(&h, &id).await["revision"].clone();
    let (code, changed) = h
        .call("PUT", &format!("/api/v1/notifications/{id}"), draft)
        .await;
    assert_eq!(code, 200, "{changed}");
    assert_eq!(changed["secrets_configured"], json!([]));
    let (_, status) = authorization(&h, "GET", &id, "").await;
    assert_eq!(status["state"], "none");
    assert!(status["session"].is_null());
}
