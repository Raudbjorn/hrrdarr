// Shared by the SABnzbd and NZBGet HTTP fixtures. All jobs, receipts and bytes are owned.
async fn enable_upload(app: &mut App) {
    let path = format!("/api/v1/providers/{}", app.sab["id"].as_str().unwrap());
    let mut settings = app.sab["settings"].clone();
    for media in ["tv", "movies"] {
        settings[media]["upload_nzb"] = json!(true);
    }
    let (code, saved) = request(&app.base, "PUT", &path, json!({
        "revision":app.sab["revision"],"name":app.sab["name"],
        "enabled":true,"priority":1,"settings":settings
    })).await;
    assert_eq!(code, 200, "{saved}");
    assert_eq!(saved["has_credentials"], true, "a masked edit must retain credentials");
    for media in ["tv", "movies"] {
        assert_eq!(saved["settings"][media]["upload_nzb"], true);
    }
    app.sab = saved;
}

async fn cleanup_after_import(app: &App) {
    let client = app.sab["id"].as_str().unwrap();
    let driver = commands::start_driven_with_metadata(
        app.db.clone(),
        app.client.clone(),
        app.metadata.clone(),
    )
    .await
    .unwrap();
    let mut receipts = std::collections::BTreeSet::new();
    for (index, media) in ["tv", "movies"].into_iter().enumerate() {
        let path = format!("/api/v1/queue?provider_id={client}&media_type={media}");
        let (code, page) = request(&app.base, "GET", &path, Value::Null).await;
        assert_eq!(code, 200, "{page}");
        let item = &page["items"][0];
        let receipt = item["receipt_id"].as_str().unwrap();
        assert_eq!(item["processing"], "imported", "{page}");
        assert!(receipts.insert(receipt.to_owned()));
        let job = {
            let history = app.state.history.lock().unwrap();
            history.iter().find(|row| row["Category"] == media || row["category"] == media)
                .unwrap().clone()
        };
        let (id, hash, name) = if let Some(id) = job["NZBID"].as_i64() {
            (id.to_string(), providers::nzbget::remote_id(id), &job["Name"])
        } else {
            let id = job["nzo_id"].as_str().unwrap();
            (id.to_owned(), providers::sabnzbd::remote_id(id), &job["name"])
        };
        assert_eq!(item["download"]["hash"], hash);
        let file = format!("{}.mkv", title(index == 0));
        let source = app.state.local_roots.lock().unwrap()[media]
            .join(media).join(name.as_str().unwrap()).join(&file);
        let route = format!("/api/v1/queue/{receipt}/control");
        let input = json!({
            "target":{"provider_id":client,"media_type":media},
            "provider_revision":app.sab["revision"],"command_id":page["command_id"],
            "action":"remove_keep"
        });
        // The import moved the video out of the job folder (#454). Whatever else is there must stay.
        assert!(!source.exists(), "a Usenet import moves the file");
        let kept = source.with_extension("nfo");
        std::fs::create_dir_all(source.parent().unwrap()).unwrap();
        std::fs::write(&kept, b"kept").unwrap();
        let mut foreign = input.clone();
        foreign["target"]["media_type"] = json!(if index == 0 { "movies" } else { "tv" });
        let (code, v) = request(&app.base, "POST", &route, foreign).await;
        assert!((400..500).contains(&code), "{v}");
        let (code, v) = request(&app.base, "POST", &route, input).await;
        assert_eq!(code, 200, "{v}");
        assert_eq!(v["status"], "pending");
        let confirmed = "SELECT count(*) FROM client_controls WHERE action='remove_keep' AND status='confirmed'";
        for _ in 0..32 {
            driver.step().await.unwrap();
            if count(&app.db, confirmed).await == (index + 1) as i64 {
                break;
            }
        }
        assert_eq!(count(&app.db, confirmed).await, (index + 1) as i64);
        assert_eq!(app.state.removals.lock().unwrap()[index], id);
        assert_eq!(app.state.history.lock().unwrap().len(), 1 - index);
        let expected = vec![index as u8 + 1; FILE_BYTES];
        assert_eq!(std::fs::read(kept).unwrap(), b"kept", "keep preserves the original");
        // Reasoning: 0257 seeds TV season_folder_format='Season {season}' (#648).
        let imported = if index == 0 {
            app.roots[index].join("Season 1").join(&file)
        } else {
            app.roots[index].join(&file)
        };
        assert_eq!(std::fs::read(imported).unwrap(), expected);
    }
    drop(driver);
    let restarted = commands::start_driven_with_metadata(
        app.db.clone(), app.client.clone(), app.metadata.clone(),
    ).await.unwrap();
    restarted.step().await.unwrap();
    assert_eq!(app.state.removals.lock().unwrap().len(), 2);
    assert_eq!(app.state.adds.lock().unwrap().len(), 2);
    assert_eq!(count(&app.db, "SELECT count(*) FROM rss_candidates WHERE status='observed'").await, 2);
    assert_eq!(count(&app.db, "SELECT count(*) FROM import_history").await, 2);
}

// Exercise the real queue-control endpoint for the DSM and NzbVortex fixtures after
// import: removal must be authorized, scoped to the owned receipt, and confirmed once.
async fn usenet_control_cleanup(app: &App, vortex: bool) {
    let client = app.sab["id"].as_str().unwrap();
    let driver = commands::start_driven_with_metadata(
        app.db.clone(),
        app.client.clone(),
        app.metadata.clone(),
    )
    .await
    .unwrap();
    for (index, media) in ["tv", "movies"].into_iter().enumerate() {
        let path = format!("/api/v1/queue?provider_id={client}&media_type={media}");
        let (code, page) = request(&app.base, "GET", &path, Value::Null).await;
        assert_eq!(code, 200, "{page}");
        let item = &page["items"][0];
        let receipt = item["receipt_id"].as_str().unwrap();
        assert_eq!(item["processing"], "imported", "{page}");
        let actions = item["client_actions"].as_array().unwrap();
        assert!(actions.iter().any(|a| a == "remove_keep"), "{page}");
        // DSM offers keep-data removal only; NzbVortex also offers delete-data.
        assert_eq!(actions.iter().any(|a| a == "remove_delete"), vortex, "{page}");
        let action = if vortex && media == "tv" {
            "remove_delete"
        } else {
            "remove_keep"
        };
        let route = format!("/api/v1/queue/{receipt}/control");
        let input = json!({
            "target":{"provider_id":client,"media_type":media},
            "provider_revision":app.sab["revision"],"command_id":page["command_id"],
            "action":action
        });
        let mut foreign = input.clone();
        foreign["target"]["media_type"] = json!(if media == "tv" { "movies" } else { "tv" });
        let (code, v) = request(&app.base, "POST", &route, foreign).await;
        assert!((400..500).contains(&code), "{v}");
        let (code, v) = request(&app.base, "POST", &route, input).await;
        assert_eq!(code, 200, "{v}");
        assert_eq!(v["status"], "pending");
        let confirmed = "SELECT count(*) FROM client_controls WHERE status='confirmed'";
        for _ in 0..32 {
            driver.step().await.unwrap();
            if count(&app.db, confirmed).await == (index + 1) as i64 {
                break;
            }
        }
        assert_eq!(count(&app.db, confirmed).await, (index + 1) as i64);
    }
    assert_eq!(app.state.removals.lock().unwrap().len(), 2);
    drop(driver);
}

async fn restart_before_reconciliation(app: &App) {
    let base = &app.base;
    app.state.lose_add_response.store(true, Ordering::SeqCst);
    for media in ["tv", "movies"] {
        let (code, v) = enqueue(base, target(&app.indexer, &app.sab, media)).await;
        assert_eq!(code, 202, "{v}");
    }
    let driver = commands::start_driven_with_metadata(
        app.db.clone(), app.client.clone(), app.metadata.clone(),
    ).await.unwrap();
    let uncertain = "SELECT count(*) FROM rss_candidates WHERE status='reconciling'";
    for _ in 0..40 {
        driver.step().await.unwrap();
        if count(&app.db, uncertain).await == 2 {
            break;
        }
    }
    assert_eq!(count(&app.db, uncertain).await, 2);
    assert_eq!(app.state.adds.lock().unwrap().len(), 2);
    drop(driver);
    app.state.lose_add_response.store(false, Ordering::SeqCst);
    // Real refreshes move both jobs into history before the delayed marker lookup.
    for media in ["tv", "movies"] {
        let (code, v) = request(base, "POST", "/api/v1/commands", json!({
            "name":"refresh_downloads","target":{"provider_id":app.sab["id"],"media_type":media},
            "provider_revision":app.sab["revision"],"priority":"high"
        })).await;
        assert_eq!(code, 202, "{v}");
    }
    let runtime = commands::start_with_metadata(
        app.db.clone(), app.client.clone(), app.metadata.clone(),
    ).await.unwrap();
    tokio::time::timeout(Duration::from_secs(90), async {
        while count(&app.db, uncertain).await != 0 {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }).await.expect("unconfirmed adds must be found without another submission");
    assert_eq!(app.state.history.lock().unwrap().len(), 2);
    let (code, page) = request(base, "GET", "/api/v1/rss/candidates", Value::Null).await;
    assert_eq!(code, 200, "{page}");
    let rows = page["items"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    for media in ["tv", "movies"] {
        let row = rows.iter().find(|r| r["target"]["media_type"] == media).unwrap();
        // Reasoning: was needs_attention/presence_unconfirmed. The marker names this exact
        // receipt and the add was journaled as sent, so the job is adopted.
        assert_eq!(row["status"], "observed", "{row}");
        assert!(row["error_code"].is_null(), "{row}");
        let (code, again) = enqueue(base, target(&app.indexer, &app.sab, media)).await;
        assert_eq!(code, 202, "{again}");
        wait_command(base, &again["id"], "succeeded").await;
    }
    tokio::time::timeout(Duration::from_secs(90), async {
        while count(&app.db, "SELECT count(*) FROM import_history").await != 2 {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }).await.expect("both recovered jobs must be imported");
    runtime.shutdown().await;
    // Another worker start neither submits nor imports again.
    let runtime = commands::start_with_metadata(
        app.db.clone(), app.client.clone(), app.metadata.clone(),
    ).await.unwrap();
    tokio::time::sleep(Duration::from_millis(1500)).await;
    runtime.shutdown().await;
    assert_eq!(app.state.adds.lock().unwrap().len(), 2);
    // Reasoning: 0257 seeds TV season_folder_format='Season {season}' (#648), so default TV
    // imports land under Season 1 while movies stay directly under the movie root.
    for (byte, path) in [
        (
            1,
            app.roots[0]
                .join("Season 1")
                .join("Harbor.S01E01.1080p.WEB-DL.mkv"),
        ),
        (2, app.roots[1].join("Harbor.2020.1080p.WEB-DL.mkv")),
    ] {
        assert_eq!(std::fs::read(path).unwrap(), vec![byte; FILE_BYTES]);
    }
    for media in ["episode", "movie"] {
        assert_eq!(
            count(&app.db, &format!("SELECT count(*) FROM import_history WHERE media_type='{media}'")).await,
            1
        );
    }
}
