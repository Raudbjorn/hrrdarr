//! Notification parity breadth tests covering:
//! - `api.021`: Non-scan TV import-complete (grouped episode import) and application-update emission.
//! - `ntf.008`: Emby/Jellyfin movie admin notifications and remapped path updates.
//! - `ntf.024`: Twitter/X movie delivery (DM + public + OAuth2) and TV grouped import_complete.
//! - `ntf.025`: Webhook PUT + Basic auth, grouped TV/Movie rename, release metadata, movie add/delete.
//! - `ntf.026`: Kodi TV/Movie upgrade cleaning, non-upgrade scan-only, and file/owner deletions.
use super::*;

#[tokio::test]
async fn non_scan_tv_import_complete_and_application_update_emit_across_destinations() {
    let h = harness().await;
    let base = h.fake_base.clone();
    // Subscribe webhook (only on_import_complete + on_application_update, NOT on_import!),
    // Emby (notify + on_application_update), Kodi (notify + on_application_update), and Twitter/X.
    for (name, imp, settings, secrets, scope) in [
        (
            "Hook Complete",
            "webhook",
            json!({"url": format!("{base}/hook-complete")}),
            json!({}),
            both(
                json!({"on_import_complete": true, "on_application_update": true}),
                json!({"on_application_update": true}),
            ),
        ),
        (
            "Emby Update",
            "media_browser",
            json!({"url": base, "notify": true, "update_library": true}),
            json!({"api_key": "emby-upd-key"}),
            json!({"movies": {"triggers": {"on_application_update": true}}}),
        ),
        (
            "Kodi Update",
            "kodi",
            json!({"url": base, "notify": true, "update_library": true, "clean_library": true}),
            json!({}),
            tv_only(json!({"on_application_update": true})),
        ),
        (
            "Twitter Grouped",
            "twitter",
            json!({"recipient_id": "42"}),
            json!({"access_token": "x-grouped-token"}),
            tv_only(json!({"on_import_complete": true, "on_application_update": true})),
        ),
    ] {
        let (code, body) = h
            .call(
                "POST",
                "/api/v1/notifications",
                input(name, imp, settings, secrets, scope),
            )
            .await;
        assert_eq!(code, 201, "{name}: {body}");
    }

    let c = h.db.connect().await.unwrap();
    c.execute_batch(
        "INSERT INTO series(id,tvdb_id,title,year,path) VALUES (1,3301,'Fjord Watch',2024,'/tv/Fjord Watch');
         INSERT INTO seasons(series_id,number) VALUES (1,1);
         INSERT INTO episode_files(id,series_id,path) VALUES
           (1,1,'/tv/Fjord Watch/S01E01.mkv'),
           (2,1,'/tv/Fjord Watch/S01E02E03.mkv');
         INSERT INTO episodes(id,series_id,season,number,title,episode_file_id) VALUES
           (1,1,1,1,'Harbor',1),(2,1,1,2,'Fog',2),(3,1,1,3,'Beacon',2);
         INSERT INTO operations VALUES
           ('op-c1','episode',1,NULL,'/dl/s01e01.mkv','copy','/tv/Fjord Watch/S01E01.mkv','preview',''),
           ('op-c2','episode',2,NULL,'/dl/s01e02e03.mkv','copy','/tv/Fjord Watch/S01E02E03.mkv','preview','');
         INSERT INTO operation_episodes(operation_id,episode_id) VALUES ('op-c2',2),('op-c2',3);
         INSERT INTO import_journal(operation_id,plan_json,phase,stage_json) VALUES
           ('op-c1','{}','staging','{}'),('op-c2','{}','staging','{}');
         INSERT INTO import_history(operation_id,media_type,episode_id,episode_file_id,source,destination,size,sha256) VALUES
           ('op-c1','episode',1,1,'/dl/s01e01.mkv','/tv/Fjord Watch/S01E01.mkv',100,'1111111111111111111111111111111111111111111111111111111111111111'),
           ('op-c2','episode',2,2,'/dl/s01e02e03.mkv','/tv/Fjord Watch/S01E02E03.mkv',200,'2222222222222222222222222222222222222222222222222222222222222222');
         INSERT INTO import_history_episodes(operation_id,episode_id,episode_file_id) VALUES ('op-c2',2,2),('op-c2',3,2);",
    )
    .await
    .unwrap();

    // Emit non-scan grouped TV import_complete across both operations (3 episodes, 2 files).
    h.clear();
    let inserted = events::completion::record_tv_import_complete(&c, &["op-c1", "op-c2"])
        .await
        .unwrap();
    assert_eq!(inserted, 1);
    drain(&h).await;
    let seen = h.seen();
    let hook = seen
        .iter()
        .find(|r| r.target == "/hook-complete")
        .expect("webhook received grouped import_complete");
    let body = hook.json();
    assert_eq!(body["eventType"], "Download");
    assert_eq!(body["series"]["title"], "Fjord Watch");
    assert_eq!(body["episodes"].as_array().unwrap().len(), 3, "{body}");
    assert_eq!(body["episodeFiles"].as_array().unwrap().len(), 2, "{body}");
    let dm = seen
        .iter()
        .find(|r| r.target == "/2/dm_conversations/with/42/messages")
        .expect("twitter received grouped TV import_complete");
    assert_eq!(dm.json()["text"], "Import Complete - Fjord Watch");

    // Emit ApplicationUpdate across destinations (TV and Movie scopes).
    h.clear();
    events::emit_application_update(&c, "0.9.0", "1.0.0", "Parity release")
        .await
        .unwrap();
    drain(&h).await;
    let seen = h.seen();
    let hook_upd = seen
        .iter()
        .find(|r| r.target == "/hook-complete")
        .expect("webhook received application_update");
    assert_eq!(hook_upd.json()["eventType"], "ApplicationUpdate");
    assert_eq!(hook_upd.json()["previousVersion"], "0.9.0");
    assert_eq!(hook_upd.json()["newVersion"], "1.0.0");
    let emby_admin = seen
        .iter()
        .find(|r| r.target == "/Notifications/Admin")
        .expect("emby received application_update admin notice");
    assert_eq!(emby_admin.json()["Name"], "Application Updated");
    assert_eq!(emby_admin.json()["Description"], "Parity release");
    let kodi_rpcs: Vec<_> = seen.iter().filter(|r| r.target == "/jsonrpc").collect();
    assert_eq!(
        kodi_rpcs.len(),
        1,
        "application_update shows GUI notice only, no scan/clean"
    );
    assert_eq!(kodi_rpcs[0].json()["method"], "GUI.ShowNotification");
    let dm_upd = seen
        .iter()
        .find(|r| r.target == "/2/dm_conversations/with/42/messages")
        .expect("twitter received application_update");
    assert_eq!(dm_upd.json()["text"], "Application Updated");
}

#[tokio::test]
async fn emby_movie_admin_remapped_paths_and_kodi_upgrade_and_deletion_work_in_both_domains() {
    let h = harness().await;
    let base = h.fake_base.clone();
    for (name, imp, settings, secrets) in [
        (
            "Emby Remapped",
            "media_browser",
            json!({
                "url": base,
                "notify": true,
                "update_library": true,
                "map_from": "/media",
                "map_to": "/mnt/nas/media"
            }),
            json!({"api_key": "emby-key-9"}),
        ),
        (
            "Kodi Full",
            "kodi",
            json!({"url": base, "notify": true, "update_library": true, "clean_library": true}),
            json!({}),
        ),
    ] {
        let cfg = input(
            name,
            imp,
            settings,
            secrets,
            both(
                json!({
                    "on_series_add": true,
                    "on_import": true,
                    "on_upgrade": true,
                    "on_rename": true,
                    "on_episode_file_delete": true,
                    "on_series_delete": true
                }),
                json!({
                    "on_import": true,
                    "on_upgrade": true,
                    "on_rename": true,
                    "on_movie_file_delete": true,
                    "on_movie_delete": true
                }),
            ),
        );
        let (code, body) = h.call("POST", "/api/v1/notifications", cfg).await;
        assert_eq!(code, 201, "{name}: {body}");
    }

    let c = h.db.connect().await.unwrap();
    // Seed series + movie under /media/...
    c.execute_batch(
        "INSERT INTO series(id,tvdb_id,title,year,path) VALUES (1,4101,'Coastal',2024,'/media/tv/Coastal');
         INSERT INTO seasons(series_id,number) VALUES (1,1);
         INSERT INTO episode_files(id,series_id,path) VALUES (1,1,'/media/tv/Coastal/S01E01.mkv');
         INSERT INTO episodes(id,series_id,season,number,title,episode_file_id) VALUES (1,1,1,1,'Wave',1);
         INSERT INTO movie_metadata(id,tmdb_id,title,year) VALUES (2,4202,'Sea Glass',2025);
         INSERT INTO movies(id,metadata_id,path) VALUES (2,2,'/media/movies/Sea Glass');
         INSERT INTO movie_files(id,movie_id,path) VALUES (2,2,'/media/movies/Sea Glass/film.mkv');",
    )
    .await
    .unwrap();
    drain(&h).await;
    // TV add delivered remapped /mnt/nas/media/tv/Coastal + admin message; movie add was skipped.
    let seen = h.seen();
    let emby_updates: Vec<_> = seen
        .iter()
        .filter(|r| r.target == "/Library/Media/Updated")
        .collect();
    assert_eq!(emby_updates.len(), 1);
    assert_eq!(
        emby_updates[0].json()["Updates"],
        json!([{"Path": "/mnt/nas/media/tv/Coastal", "UpdateType": "Created"}])
    );

    // Non-upgrade Movie import: Emby sends Movie Admin notification + remapped Created path;
    // Kodi sends GUI.ShowNotification + VideoLibrary.Scan (NO VideoLibrary.Clean).
    h.clear();
    c.execute_batch(
        "INSERT INTO operations VALUES ('mv-imp','movie',NULL,2,'/dl/film.mkv','copy','/media/movies/Sea Glass/film.mkv','preview','');
         INSERT INTO import_journal(operation_id,plan_json,phase,stage_json) VALUES ('mv-imp','{}','staging','{}');
         INSERT INTO import_history(operation_id,media_type,movie_id,movie_file_id,source,destination,size,sha256)
           VALUES ('mv-imp','movie',2,2,'/dl/film.mkv','/media/movies/Sea Glass/film.mkv',100,'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa');",
    )
    .await
    .unwrap();
    drain(&h).await;
    let seen = h.seen();
    let admin = seen
        .iter()
        .find(|r| r.target == "/Notifications/Admin")
        .expect("Emby movie admin notification");
    assert!(
        admin.json()["Description"]
            .as_str()
            .unwrap()
            .contains("Sea Glass")
    );
    let updated = seen
        .iter()
        .find(|r| r.target == "/Library/Media/Updated")
        .unwrap();
    assert_eq!(
        updated.json()["Updates"],
        json!([{"Path": "/mnt/nas/media/movies/Sea Glass/film.mkv", "UpdateType": "Created"}])
    );
    let kodi_methods: Vec<_> = seen
        .iter()
        .filter(|r| r.target == "/jsonrpc")
        .map(|r| r.json()["method"].clone())
        .collect();
    assert_eq!(
        kodi_methods,
        vec![
            json!("Player.GetActivePlayers"),
            json!("VideoLibrary.GetMovies"),
            json!("GUI.ShowNotification"),
            json!("VideoLibrary.Scan")
        ]
    );

    // Upgrade imports in BOTH Movie and TV trigger Kodi VideoLibrary.Scan + VideoLibrary.Clean!
    for (domain, subject, payload) in [
        (
            hrrdarr::api::MediaDomain::Movies,
            2,
            json!({
                "operation_id": "mv-upg",
                "movie_id": 2,
                "movie_file_id": 2,
                "path": "/media/movies/Sea Glass/film.mkv",
                "source": "/dl/upg.mkv",
                "is_upgrade": 1
            }),
        ),
        (
            hrrdarr::api::MediaDomain::Tv,
            1,
            json!({
                "operation_id": "tv-upg",
                "episode_id": 1,
                "episode_file_id": 1,
                "path": "/media/tv/Coastal/S01E01.mkv",
                "source": "/dl/upg.mkv",
                "is_upgrade": 1
            }),
        ),
    ] {
        h.clear();
        events::emit(
            &c,
            events::EventKind::Import,
            events::Scope::Domain(domain),
            Some(subject),
            &payload,
        )
        .await
        .unwrap();
        drain(&h).await;
        let kodi_methods: Vec<_> = h
            .seen()
            .into_iter()
            .filter(|r| r.target == "/jsonrpc")
            .map(|r| r.json()["method"].clone())
            .collect();
        assert_eq!(
            kodi_methods,
            vec![
                json!("Player.GetActivePlayers"),
                json!(if domain == hrrdarr::api::MediaDomain::Movies {
                    "VideoLibrary.GetMovies"
                } else {
                    "VideoLibrary.GetTVShows"
                }),
                json!("GUI.ShowNotification"),
                json!("VideoLibrary.Scan"),
                json!("VideoLibrary.Clean")
            ],
            "upgrade {domain:?} must scan and clean"
        );
    }

    // File deletions and owner deletions in BOTH TV and Movies trigger Emby remapped Deleted + Kodi Scan & Clean.
    h.clear();
    c.execute("DELETE FROM movie_files WHERE id=2", ())
        .await
        .unwrap();
    drain(&h).await;
    let seen = h.seen();
    assert_eq!(
        seen.iter()
            .find(|r| r.target == "/Library/Media/Updated")
            .unwrap()
            .json()["Updates"],
        json!([{"Path": "/mnt/nas/media/movies/Sea Glass/film.mkv", "UpdateType": "Deleted"}])
    );
    let kodi_methods: Vec<_> = seen
        .iter()
        .filter(|r| r.target == "/jsonrpc")
        .map(|r| r.json()["method"].clone())
        .collect();
    assert_eq!(
        kodi_methods,
        vec![
            json!("Player.GetActivePlayers"),
            json!("VideoLibrary.GetMovies"),
            json!("GUI.ShowNotification"),
            json!("VideoLibrary.Scan"),
            json!("VideoLibrary.Clean")
        ]
    );

    h.clear();
    c.execute("UPDATE episodes SET episode_file_id=NULL WHERE id=1", ())
        .await
        .unwrap();
    c.execute("DELETE FROM episode_files WHERE id=1", ())
        .await
        .unwrap();
    drain(&h).await;
    let kodi_methods: Vec<_> = h
        .seen()
        .into_iter()
        .filter(|r| r.target == "/jsonrpc")
        .map(|r| r.json()["method"].clone())
        .collect();
    assert_eq!(
        kodi_methods,
        vec![
            json!("Player.GetActivePlayers"),
            json!("VideoLibrary.GetTVShows"),
            json!("GUI.ShowNotification"),
            json!("VideoLibrary.Scan"),
            json!("VideoLibrary.Clean")
        ]
    );
}

#[tokio::test]
async fn twitter_movie_delivery_and_webhook_put_auth_and_grouped_rename_payloads() {
    use base64::Engine;
    let h = harness().await;
    let base = h.fake_base.clone();

    // Webhook configured with PUT + Basic auth across both TV and Movies.
    let hook = input(
        "Put Hook",
        "webhook",
        json!({"url": format!("{base}/put-hook"), "method": "PUT", "username": "hookuser"}),
        json!({"password": "HOOK-PASSWORD-SECRET"}),
        both(
            json!({"on_import": true, "on_rename": true}),
            json!({"on_movie_added": true, "on_import": true, "on_rename": true, "on_movie_file_delete": true, "on_movie_delete": true}),
        ),
    );
    let (code, saved_hook) = h.call("POST", "/api/v1/notifications", hook).await;
    assert_eq!(code, 201, "{saved_hook}");
    assert!(!saved_hook.to_string().contains("HOOK-PASSWORD-SECRET"));

    // Twitter/X configured in Movie domain (DM with OAuth2 PKCE + Public mention with static token).
    let x_dm = input(
        "X Movie DM",
        "twitter",
        json!({"recipient_id": "42", "redirect_uri": "https://hrrdarr.example/"}),
        json!({"client_id": "x-app"}),
        json!({"movies": {"triggers": {
            "on_movie_added": true,
            "on_import": true,
            "on_movie_file_delete": true,
            "on_movie_delete": true,
            "on_application_update": true
        }}}),
    );
    let (code, created_x) = h.call("POST", "/api/v1/notifications", x_dm).await;
    assert_eq!(code, 201, "{created_x}");
    let x_id = created_x["id"].as_str().unwrap().to_owned();
    connect_x(&h, &x_id).await;

    let x_pub = input(
        "X Movie Public",
        "twitter",
        json!({"delivery": "public", "mention": "cinephile"}),
        json!({"access_token": "x-static-movie"}),
        json!({"movies": {"triggers": {"on_movie_added": true, "on_import": true}}}),
    );
    assert_eq!(h.call("POST", "/api/v1/notifications", x_pub).await.0, 201);

    let expected_basic = format!(
        "Basic {}",
        base64::engine::general_purpose::STANDARD.encode("hookuser:HOOK-PASSWORD-SECRET")
    );
    let c = h.db.connect().await.unwrap();

    // 1. Movie add -> Webhook PUT + Basic auth, Twitter OAuth2 DM, Twitter Public mention.
    h.clear();
    c.execute_batch(
        "INSERT INTO movie_metadata(id,tmdb_id,title,year) VALUES (80,8800,'Midnight Train',2024);
         INSERT INTO movies(id,metadata_id,path) VALUES (80,80,'/movies/Midnight Train');",
    )
    .await
    .unwrap();
    drain(&h).await;
    let seen = h.seen();
    let put = seen
        .iter()
        .find(|r| r.target == "/put-hook")
        .expect("webhook MovieAdded");
    assert_eq!(put.method, "PUT");
    assert_eq!(put.headers["authorization"], expected_basic);
    assert_eq!(put.json()["eventType"], "MovieAdded");
    assert_eq!(put.json()["movie"]["tmdbId"], 8800);
    let dm = seen
        .iter()
        .find(|r| r.target == "/2/dm_conversations/with/42/messages")
        .expect("X OAuth2 movie add DM");
    assert_eq!(dm.headers["authorization"], "Bearer X-ACCESS-SECRET-1");
    assert!(
        dm.json()["text"]
            .as_str()
            .unwrap()
            .contains("Midnight Train")
    );
    let tweet = seen
        .iter()
        .find(|r| r.target == "/2/tweets")
        .expect("X public movie add tweet");
    assert!(
        tweet.json()["text"]
            .as_str()
            .unwrap()
            .starts_with("@cinephile ")
    );

    // 2. Movie import with release metadata + Movie grouped rename + TV grouped rename.
    h.clear();
    c.execute_batch(
        "INSERT INTO series(id,tvdb_id,title,year,path) VALUES (81,8811,'Signal Hill',2023,'/tv/Signal Hill');
         INSERT INTO seasons(series_id,number) VALUES (81,1);
         INSERT INTO episode_files(id,series_id,path) VALUES
           (81,81,'/tv/Signal Hill/S01E01 - New.mkv'),
           (82,81,'/tv/Signal Hill/S01E02 - New.mkv');
         INSERT INTO episodes(id,series_id,season,number,title,episode_file_id) VALUES
           (81,81,1,1,'One',81),(82,81,1,2,'Two',82);
         INSERT INTO movie_files(id,movie_id,path) VALUES (80,80,'/movies/Midnight Train/Midnight.2024.1080p.mkv');
         INSERT INTO file_metadata(media_type,movie_file_id,size,date_added,original_file_path,quality_id,revision_json,original_release_title,release_group)
           VALUES ('movies',80,500,'2025-01-01T00:00:00Z','/dl/Midnight.2024.1080p-GRP.mkv',7,'{\"version\":1,\"real\":0,\"is_repack\":false}','Midnight.2024.1080p-GRP','GRP');
         INSERT INTO operations VALUES ('op-wh-mv','movie',NULL,80,'/dl/Midnight.2024.1080p-GRP.mkv','copy','/movies/Midnight Train/Midnight.2024.1080p.mkv','preview','');
         INSERT INTO import_journal(operation_id,plan_json,phase,stage_json) VALUES ('op-wh-mv','{}','staging','{}');
         INSERT INTO import_history(operation_id,media_type,movie_id,movie_file_id,source,destination,size,sha256)
           VALUES ('op-wh-mv','movie',80,80,'/dl/Midnight.2024.1080p-GRP.mkv','/movies/Midnight Train/Midnight.2024.1080p.mkv',500,'dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd');",
    )
    .await
    .unwrap();
    events::emit(
        &c,
        events::EventKind::Rename,
        events::Scope::Domain(hrrdarr::api::MediaDomain::Tv),
        Some(81),
        &json!({
            "paths": ["/tv/Signal Hill/S01E01 - New.mkv", "/tv/Signal Hill/S01E02 - New.mkv"],
            "previous_paths": ["/tv/Signal Hill/old1.mkv", "/tv/Signal Hill/old2.mkv"],
            "renamed_count": 2
        }),
    )
    .await
    .unwrap();
    events::emit(
        &c,
        events::EventKind::Rename,
        events::Scope::Domain(hrrdarr::api::MediaDomain::Movies),
        Some(80),
        &json!({
            "paths": ["/movies/Midnight Train/Midnight Train (2024).mkv"],
            "previous_paths": ["/movies/Midnight Train/Midnight.2024.1080p.mkv"],
            "renamed_count": 1
        }),
    )
    .await
    .unwrap();
    drain(&h).await;
    let seen = h.seen();
    let hooks: Vec<_> = seen.iter().filter(|r| r.target == "/put-hook").collect();
    let tv_rename = hooks
        .iter()
        .find(|r| r.json()["eventType"] == "Rename" && r.json().get("series").is_some())
        .expect("TV grouped rename webhook");
    assert_eq!(
        tv_rename.json()["renamedEpisodeFiles"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert_eq!(
        tv_rename.json()["renamedEpisodeFiles"][0]["previousPath"],
        "/tv/Signal Hill/old1.mkv"
    );
    let mv_rename = hooks
        .iter()
        .find(|r| r.json()["eventType"] == "Rename" && r.json().get("movie").is_some())
        .expect("Movie rename webhook");
    assert_eq!(
        mv_rename.json()["renamedMovieFiles"][0]["previousPath"],
        "/movies/Midnight Train/Midnight.2024.1080p.mkv"
    );
    // Twitter movie import delivered in both DM and public modes.
    assert!(seen.iter().any(|r| {
        r.target == "/2/dm_conversations/with/42/messages"
            && r.json()["text"]
                .as_str()
                .unwrap()
                .contains("Midnight Train")
    }));
    assert!(seen.iter().any(|r| {
        r.target == "/2/tweets"
            && r.json()["text"]
                .as_str()
                .unwrap()
                .contains("Midnight Train")
    }));

    // 3. Movie file delete + Movie owner delete deliver to both Webhook and Twitter/X DM.
    h.clear();
    c.execute("DELETE FROM file_metadata WHERE movie_file_id=80", ())
        .await
        .unwrap();
    c.execute("DELETE FROM movie_files WHERE id=80", ())
        .await
        .unwrap();
    c.execute("DELETE FROM movies WHERE id=80", ())
        .await
        .unwrap();
    drain(&h).await;
    let seen = h.seen();
    let event_types: Vec<_> = seen
        .iter()
        .filter(|r| r.target == "/put-hook")
        .map(|r| r.json()["eventType"].as_str().unwrap().to_owned())
        .collect();
    assert!(
        event_types.contains(&"MovieFileDelete".to_owned()),
        "{event_types:?}"
    );
    assert!(
        event_types.contains(&"MovieDelete".to_owned()),
        "{event_types:?}"
    );
    let x_dms: Vec<_> = seen
        .iter()
        .filter(|r| r.target == "/2/dm_conversations/with/42/messages")
        .collect();
    assert!(
        x_dms.len() >= 2,
        "expected MovieFileDelete + MovieDelete DMs: {x_dms:?}"
    );
}
