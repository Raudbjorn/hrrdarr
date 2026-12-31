//! Discovery writes use two mounts on one local DB. No list sync is started.
//! Notification delivery is counted by a private loopback listener.
use super::*;
use hrrdarr::{
    notifications::{dispatcher::Dispatcher, transport::Transport},
    providers,
};
use std::sync::atomic::{AtomicUsize, Ordering};

#[tokio::test]
async fn discovery_requests_are_scoped_before_tests_and_destructive_batches() -> Result<(), Error> {
    let dir = Sandbox(std::env::temp_dir().join(format!("v3-discovery-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir(&dir.0)?;
    let db = Arc::new(Database::open_local(dir.0.join("db")).await?);
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let origin = format!("http://{}", socket.local_addr()?);
    let key = Arc::new(
        providers::CredentialKey::from_hex(&format!(
            "{}{}",
            uuid::Uuid::new_v4().simple(),
            uuid::Uuid::new_v4().simple()
        ))
        .unwrap(),
    );
    let (_, refresh) = providers::router_with_refresh(db.clone(), Some(key.clone()));
    let dispatcher = Arc::new(Dispatcher::new(
        db.clone(),
        Some(key.clone()),
        Transport::new().unwrap(),
    ));
    let calls = Arc::new(AtomicUsize::new(0));
    let observed = calls.clone();
    let router = Router::new()
        .route(
            "/sink",
            axum::routing::post(move || async move {
                observed.fetch_add(1, Ordering::SeqCst);
                axum::http::StatusCode::OK
            }),
        )
        .nest("/sonarr", v3::router(db.clone(), MediaDomain::Tv))
        .nest("/radarr", v3::router(db.clone(), MediaDomain::Movies))
        .layer(axum::Extension(refresh))
        .layer(axum::Extension(dispatcher));
    let _server = Listener(tokio::spawn(async move {
        axum::serve(socket, router).await.unwrap()
    }));
    let http = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(12))
        .build()?;
    let store = hrrdarr::import_lists::store::Store {
        db: db.clone(),
        key: Some(key),
    };
    for (media, implementation) in [("tv", "custom"), ("movies", "radarr_custom")] {
        for n in [1, 2] {
            let input = json!({"name":format!("Private {media} {n}"),"media_type":media,"enabled":false,
              "enable_automatic_add":false,"implementation":implementation,"settings":{"url":format!("{origin}/list/{media}/{n}")}});
            store.create(&serde_json::from_value(input)?).await.unwrap();
        }
    }
    for (mount, other, count) in [("sonarr", "radarr", 1), ("radarr", "sonarr", 2)] {
        let api = format!("{origin}/{mount}/api/v3");
        let other_api = format!("{origin}/{other}/api/v3");
        for family in ["metadata", "notification", "importlist"] {
            let base = format!("{api}/{family}");
            // Reject a scope override on every discovery read and test. A
            // failed test-all must not trigger even the local webhook.
            for suffix in ["", "/schema"] {
                response(&http, &format!("{base}{suffix}?media_type={other}"), 400).await;
            }
            for suffix in ["", "/test", "/testall", "/action/validate"] {
                write(
                    http.post(format!("{base}{suffix}?media_type={other}")),
                    json!({}),
                    400,
                )
                .await;
            }
            write(http.post(&base), json!({}), 400).await;
            write(http.post(format!("{base}/test")), json!({}), 400).await;
        }
        let metadata = format!("{api}/metadata");
        let slots = response(&http, &metadata, 200).await;
        let slot = slots.as_array().unwrap().first().unwrap().clone();
        let action = format!("{metadata}/action/validate");
        assert_eq!(
            write(http.post(&action), slot.clone(), 200).await,
            Value::Null
        );
        let mut invalid = slot.clone();
        invalid["tags"] = json!([4]);
        write(http.post(&action), invalid, 400).await;
        assert_eq!(response(&http, &metadata, 200).await, slots);
        assert_eq!(
            http.delete(format!("{other_api}/metadata/{}", slot["id"]))
                .send()
                .await?
                .status(),
            404
        );

        let lists = format!("{api}/importlist");
        let foreign = format!("{other_api}/importlist");
        let others = response(&http, &foreign, 200).await;
        let local = response(&http, &lists, 200).await;
        assert_eq!(local.as_array().unwrap().len(), 2);
        let first = local[0]["id"].as_i64().unwrap();
        let last = local[1]["id"].as_i64().unwrap();
        assert_eq!(
            http.delete(format!("{foreign}/{first}"))
                .send()
                .await?
                .status(),
            404
        );
        let batch = |ids: Value| {
            http.delete(format!("{lists}/bulk"))
                .header("content-type", "application/json")
                .body(json!({"ids":ids}).to_string())
                .send()
        };
        if count == 1 {
            assert_eq!(batch(json!([first, others[0]["id"]])).await?.status(), 404);
            assert_eq!(response(&http, &lists, 200).await, local);
        }
        assert_eq!(batch(json!([first, last])).await?.status(), 200);
        assert_eq!(response(&http, &lists, 200).await, json!([]));
        assert_eq!(response(&http, &foreign, 200).await, others);
        let notifications = format!("{api}/notification");
        let draft = json!({"name":format!("Scoped {mount}"),"implementation":"Webhook","onGrab":true,
          "fields":[{"name":"url","value":format!("{origin}/sink")},{"name":"method","value":1}]});
        let created = write(http.post(&notifications), draft, 201).await;
        let test = format!("{notifications}/testall");
        write(
            http.post(format!("{test}?media_type={other}")),
            json!({}),
            400,
        )
        .await;
        assert_eq!(calls.load(Ordering::SeqCst), count - 1);
        let report = write(http.post(&test), json!({}), 200).await;
        assert_eq!(
            report,
            json!([{"id":created["id"],"isValid":true,"validationFailures":[]}])
        );
        assert_eq!(calls.load(Ordering::SeqCst), count);
    }
    Ok(())
}

/// Two independent clients remount the same local DB without starting a worker.
/// A list snapshot can identify a movie before there is any library membership.
#[tokio::test]
async fn discovery_ids_and_cleanup_consent_survive_reopening_both_mounts() -> Result<(), Error> {
    let dir =
        Sandbox(std::env::temp_dir().join(format!("v3-list-reopen-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir(&dir.0)?;
    let key = Arc::new(
        providers::CredentialKey::from_hex(&format!(
            "{}{}",
            uuid::Uuid::new_v4().simple(),
            uuid::Uuid::new_v4().simple()
        ))
        .unwrap(),
    );
    let mut expected = std::collections::BTreeMap::new();
    for reopened in [false, true] {
        let db = Arc::new(Database::open_local(dir.0.join("db")).await?);
        let (_, refresh) = providers::router_with_refresh(db.clone(), Some(key.clone()));
        let router = hrrdarr::library::router(db.clone())
            .nest("/sonarr", v3::router(db.clone(), MediaDomain::Tv))
            .nest("/radarr", v3::router(db.clone(), MediaDomain::Movies))
            .layer(axum::Extension(refresh));
        let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let origin = format!("http://{}", socket.local_addr()?);
        let mut server = Listener(tokio::spawn(async move {
            axum::serve(socket, router).await.unwrap()
        }));
        let c = db.connect().await?;
        let client = || {
            reqwest::Client::builder()
                .no_proxy()
                .timeout(Duration::from_secs(12))
                .pool_max_idle_per_host(0)
                .build()
        };
        let sonarr = client()?;
        let radarr = client()?;
        for (http, mount, other_mount, exclusion, implementation) in [
            (
                &sonarr,
                "sonarr",
                "radarr",
                "importlistexclusion",
                "CustomImport",
            ),
            (
                &radarr,
                "radarr",
                "sonarr",
                "exclusions",
                "RadarrListImport",
            ),
        ] {
            let tv = mount == "sonarr";
            let api = format!("{origin}/{mount}/api/v3");
            let other = format!("{origin}/{other_mount}/api/v3");
            if !reopened {
                let list = format!("{api}/importlist");
                let tag = write(
                    http.post(format!("{api}/tag")),
                    json!({"label":"paired"}),
                    201,
                )
                .await;
                let mut draft = json!({"name":"Shared name","implementation":implementation,"tags":[tag["id"]],
                    "fields":[{"name":"url","value":format!("{origin}/private-sentinel/{mount}")}]});
                if !tv {
                    draft["enabled"] = json!(true);
                }
                let mut unsafe_edit = draft.clone();
                unsafe_edit["cleanupMode"] = json!("unmonitor");
                write(http.post(&list), unsafe_edit, 400).await;
                let saved = write(http.post(&list), draft, 201).await;
                if tv {
                    assert_eq!(saved["monitorNewItems"], "all");
                    let mut change = saved.clone();
                    change["monitorNewItems"] = json!("none");
                    let detail = format!("{list}/{}", saved["id"]);
                    let updated = write(http.put(detail), change, 202).await;
                    assert_eq!(updated["monitorNewItems"], "none");
                }
                let block = if tv {
                    json!({"tvdbId":98,"title":"Show"})
                } else {
                    json!({"tmdbId":98,"movieTitle":"Film","movieYear":2022})
                };
                write(http.post(format!("{api}/{exclusion}")), block, 201).await;
                let metadata = format!("{api}/metadata");
                let mut slot = response(http, &metadata, 200).await[0].clone();
                slot["enable"] = json!(true);
                write(http.put(format!("{metadata}/{}", slot["id"])), slot, 202).await;
                let draft = json!({"name":format!("{mount} events"),"implementation":"Webhook","onGrab":true,
                    "fields":[{"name":"url","value":format!("{origin}/private-sentinel/{mount}")},{"name":"method","value":1}]});
                write(http.post(format!("{api}/notification")), draft, 201).await;
                if !tv {
                    c.execute_batch("INSERT INTO quality_profiles(id,media_type,name) VALUES(2,'movies','HD');
                        INSERT INTO import_list_items(list_id,key,seq,tmdb_id,title,year,updated_at)
                          SELECT id,'tmdb:8',1,8,'Candidate',2001,1 FROM import_lists;
                        INSERT INTO import_list_items(list_id,key,seq,tmdb_id,title,year,updated_at)
                          SELECT id,'tmdb:98',2,98,'Excluded',2022,1 FROM import_lists WHERE media_type='movies';").await?;
                    // Native cleanup is a separate grant. No V3 setting can confer or revoke it.
                    let grant = uuid::Uuid::new_v4().to_string();
                    c.execute("INSERT INTO list_cleanup_policies(list_id,media_type,revision,grant_id,mode,scope)
                        SELECT id,media_type,revision,?,'log','attributed' FROM import_lists WHERE media_type='movies'", [grant.clone()]).await?;
                    let mut change = saved.clone();
                    change["name"] = json!("Changed");
                    let detail = format!("{list}/{}", saved["id"]);
                    write(http.put(&detail), change, 409).await;
                    assert_eq!(http.delete(&detail).send().await?.status(), 409);
                    let batch = format!("{list}/bulk");
                    write(
                        http.put(&batch),
                        json!({"ids":[saved["id"]],"enabled":false}),
                        409,
                    )
                    .await;
                    write(http.delete(&batch), json!({"ids":[saved["id"]]}), 409).await;
                    assert_eq!(response(http, &detail, 200).await, saved);
                    expected.insert("grant".to_owned(), json!(grant));
                }
            }
            for family in [exclusion, "importlist", "notification", "metadata"] {
                let rows = response(http, &format!("{api}/{family}"), 200).await;
                assert!(!rows.to_string().contains("private-sentinel"));
                let row = &rows[0];
                assert!(row["id"].as_i64().is_some_and(|id| id > 0));
                if family == "metadata" {
                    assert_eq!(row["enable"], true);
                }
                if family == "importlist" {
                    // Compare the same two applications before and after reopening the database.
                    if tv {
                        assert_eq!(row["monitorNewItems"], "none");
                    } else {
                        assert!(row.get("monitorNewItems").is_none());
                    }
                    let tag = row["tags"][0].as_i64().unwrap();
                    let owners = response(http, &format!("{api}/tag/detail/{tag}"), 200).await;
                    assert_eq!(owners["importListIds"], json!([row["id"]]));
                    response(http, &format!("{other}/tag/detail/{tag}"), 404).await;
                }
                if family != exclusion {
                    response(http, &format!("{other}/{family}/{}", row["id"]), 404).await;
                }
                let identity = format!("{mount}/{family}");
                if reopened {
                    assert_eq!(rows, expected[&identity]);
                } else {
                    expected.insert(identity, rows);
                }
            }
        }
        let grant = c
            .query("SELECT grant_id,media_type FROM list_cleanup_policies", ())
            .await?
            .next()
            .await?
            .unwrap();
        assert_eq!(grant.get::<String>(0)?, expected["grant"]);
        assert_eq!(grant.get::<String>(1)?, "movies");
        let wrong = format!("{origin}/sonarr/api/v3/importlist/movie");
        assert_eq!(sonarr.get(&wrong).send().await?.status(), 404);
        assert_eq!(sonarr.post(&wrong).send().await?.status(), 404);
        let wire = format!("{origin}/radarr/api/v3/importlist/movie");
        let items = response(&radarr, &wire, 200).await;
        // Reasoning (#122): the excluded title (98) is listed and marked, as in the reference,
        // rather than hidden.
        assert_eq!(items.as_array().unwrap().len(), 2);
        assert_eq!(items[0]["tmdbId"], 8);
        assert_eq!(items[0]["isExcluded"], false);
        assert_eq!(items[1]["tmdbId"], 98);
        assert_eq!(items[1]["isExcluded"], true);
        assert_eq!(
            items[0]["lists"],
            json!([expected["radarr/importlist"][0]["id"]])
        );
        if reopened {
            let item = json!({"tmdbId":8,"title":"Candidate","year":2001,"qualityProfileId":2,"path":"/films/Candidate","monitored":false});
            let mut stale = item.clone();
            stale["title"] = json!("Unknown");
            write(radarr.post(&wire), json!([stale]), 409).await;
            let added = write(radarr.post(&wire), json!([item]), 200).await;
            let native = format!("{origin}/api/v1/movies/{}", added[0]["id"]);
            assert_eq!(response(&radarr, &native, 200).await["tmdb_id"], 8);
            // Reasoning (#122): the added title stays listed, marked as existing.
            let after = response(&radarr, &wire, 200).await;
            assert_eq!(after[0]["tmdbId"], 8);
            assert_eq!(after[0]["isExisting"], true);
        }
        server.0.abort();
        let _ = (&mut server.0).await;
    }
    Ok(())
}
