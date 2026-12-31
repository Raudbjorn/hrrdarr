use super::*;

const MEDIA: [&str; 2] = ["tv", "movies"];
const HASHES: [&str; 2] = [TV, MOVIE];
const UNRELATED: [&str; 2] = [
    "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
    "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
];
const NAMES: [&str; 2] = [
    "Harbor.S01E01.1080p.WEB-DL.mkv",
    "Harbor.2020.1080p.WEB-DL.mkv",
];

// Count every attempted write, including repeats against an already absent job. Only the
// fixture registers local paths; no path supplied by a request can select a file to unlink.
pub(super) fn mutate(state: &Remote, path: &str, body: &[u8]) -> StatusCode {
    let form: std::collections::HashMap<_, _> =
        url::form_urlencoded::parse(body).into_owned().collect();
    state.controls.lock().unwrap().push(json!(form));
    let Some(hash) = form.get("hashes") else {
        return StatusCode::BAD_REQUEST;
    };
    let mut jobs = state.items.lock().unwrap();
    let Some(pos) = jobs.iter().position(|job| job["hash"] == hash.as_str()) else {
        return StatusCode::NOT_FOUND;
    };
    if path == "/api/v2/torrents/setCategory" {
        let Some(category) = form.get("category") else {
            return StatusCode::BAD_REQUEST;
        };
        jobs[pos]["category"] = json!(category);
    } else {
        match form.get("deleteFiles").map(String::as_str) {
            Some("true") => {
                let files = state.client_files.lock().unwrap();
                let Some(source) = files.get(hash) else {
                    return StatusCode::NOT_FOUND;
                };
                std::fs::remove_file(source).unwrap();
            }
            Some("false") => {}
            _ => return StatusCode::BAD_REQUEST,
        }
        jobs.remove(pos);
    }
    StatusCode::OK
}

fn by_hash<'a>(snapshot: &'a Value, hash: &str) -> &'a Value {
    snapshot["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["download"]["hash"] == hash)
        .unwrap_or_else(|| panic!("missing {hash} in {snapshot}"))
}

fn assert_bytes(path: PathBuf, byte: u8) {
    let data = std::fs::read(&path).unwrap();
    assert_eq!(data.len(), 1048576, "{path:?}");
    assert!(data.iter().all(|b| *b == byte), "{path:?}");
}

async fn settle(worker: &commands::Driver) {
    // Controls run in a subsequent iteration, not in the import or HTTP request.
    for _ in 0..32 {
        if !worker.step().await.unwrap() && !worker.step().await.unwrap() {
            return;
        }
    }
    panic!("mixed client did not settle");
}

impl MixedClient {
    async fn worker(&self) -> commands::Driver {
        let worker = commands::start_driven_with_metadata(
            self.db.clone(),
            self.client.clone(),
            self.metadata.clone(),
        )
        .await
        .unwrap();
        // Only operator refreshes may replace the command IDs under test. The default
        // cadence is exercised separately by cdh_default_flow.
        self.db
            .connect()
            .await
            .unwrap()
            .execute_batch(
                "UPDATE download_refresh_schedules SET next_run_at=unixepoch()+3600;
                 UPDATE health_checks SET due_at=unixepoch()+3600 WHERE due_at IS NOT NULL;",
            )
            .await
            .unwrap();
        worker
    }

    async fn reopen(self, worker: commands::Driver) -> Self {
        drop(worker);
        self._api.stop().await;
        drop(self.client);
        assert_eq!(Arc::strong_count(&self.db), 1);
        drop(self.db);
        let db = Arc::new(
            Database::open_local(self.scratch.0.join("db"))
                .await
                .unwrap(),
        );
        let key = Arc::new(providers::CredentialKey::from_hex(&"11".repeat(32)).unwrap());
        let (router, client) = providers::router_with_refresh(db.clone(), Some(key));
        let (base, api) = serve(
            router
                .merge(commands::router(db.clone()))
                .merge(hrrdarr::history::router(db.clone()))
                .merge(hrrdarr::import::router(db.clone())),
        )
        .await;
        Self {
            db,
            client,
            base,
            _api: api,
            ..self
        }
    }

    async fn get(&self, path: &str) -> Value {
        let (code, value) = request(&self.base, "GET", path, Value::Null).await;
        assert_eq!(code, 200, "{path}: {value}");
        value
    }

    async fn grab_both(&self, worker: &commands::Driver) -> [String; 2] {
        let mut receipts = [String::new(), String::new()];
        for (i, media) in MEDIA.into_iter().enumerate() {
            self.state
                .items
                .lock()
                .unwrap()
                .push(item(UNRELATED[i], media));
            self.state
                .client_files
                .lock()
                .unwrap()
                .insert(HASHES[i].to_owned(), self.sources[i].join(NAMES[i]));
            let command = enqueue(&self.base, target(&self.indexer, &self.download, media)).await;
            let id = command["id"].as_str().unwrap();
            // A prepared receipt is intentionally not runnable until the next RSS tick.
            // An idle step is not command completion.
            tokio::time::timeout(Duration::from_secs(30), async {
                loop {
                    if !worker.step().await.unwrap() {
                        tokio::time::sleep(Duration::from_millis(100)).await;
                    }
                    let status = self.get(&format!("/api/v1/rss/commands/{id}")).await;
                    match status["status"].as_str() {
                        Some("succeeded") => break,
                        Some("queued" | "running" | "retry_wait") => {}
                        _ => panic!("RSS grab failed: {status}"),
                    }
                }
            })
            .await
            .expect("RSS command deadline");
            let rows = self
                .get(&format!("/api/v1/rss/candidates?command_id={id}"))
                .await;
            assert_eq!(rows["items"][0]["status"], "observed", "{rows}");
            receipts[i] = rows["items"][0]["id"].as_str().unwrap().to_owned();
        }
        assert_ne!(receipts[0], receipts[1]);
        self.state.completed.store(1, Ordering::SeqCst);
        receipts
    }

    async fn queue(&self, i: usize) -> Value {
        let snapshot = self
            .get(&format!(
                "/api/v1/queue?provider_id={}&media_type={}",
                self.download["id"].as_str().unwrap(),
                MEDIA[i]
            ))
            .await;
        let other = by_hash(&snapshot, UNRELATED[i]);
        assert!(other["receipt_id"].is_null());
        assert!(other["association"].is_null());
        snapshot
    }

    async fn refresh(&self, worker: &commands::Driver, i: usize) -> Value {
        let target = json!({"provider_id":self.download["id"],"media_type":MEDIA[i]});
        let (code, queued) = request(
            &self.base,
            "POST",
            "/api/v1/commands",
            json!({"name":"refresh_downloads","target":target,
                "provider_revision":self.download["revision"],"priority":"high"}),
        )
        .await;
        assert_eq!(code, 202, "{queued}");
        let path = format!("/api/v1/commands/{}", queued["id"].as_str().unwrap());
        for _ in 0..16 {
            worker.step().await.unwrap();
            let command = self.get(&path).await;
            if command["status"] == "succeeded" {
                let snapshot = self.queue(i).await;
                assert_eq!(snapshot["target"], target);
                assert_eq!(snapshot["provider_revision"], self.download["revision"]);
                assert_eq!(snapshot["command_id"], queued["id"]);
                return snapshot;
            }
            assert_ne!(command["status"], "failed", "{command}");
        }
        panic!("refresh did not settle: {queued}");
    }

    async fn control(&self, receipt: &str, snapshot: &Value, action: &str) -> (u16, Value) {
        request(
            &self.base,
            "POST",
            &format!("/api/v1/queue/{receipt}/control"),
            json!({"target":snapshot["target"], "provider_revision":snapshot["provider_revision"],
                "command_id":snapshot["command_id"], "action":action}),
        )
        .await
    }

    async fn refuse(&self, receipt: &str, snapshot: &Value) {
        let (code, result) = self.control(receipt, snapshot, "remove_delete").await;
        assert_eq!(code, 409, "{result}");
    }

    async fn import(&self, worker: &commands::Driver, i: usize, receipt: &str) -> Value {
        let snapshot = self.refresh(worker, i).await;
        let row = by_hash(&snapshot, HASHES[i]);
        assert_eq!(row["receipt_id"], receipt);
        assert_eq!(row["download"]["completed"], true);
        assert_eq!(
            row["association"],
            json!({"media_type":if i == 0 {"episode"} else {"movie"}, "id":1})
        );
        // A completed torrent is not yet an imported file. Neither a stale screen nor
        // a direct caller should be able to discard its only copy during processing.
        let actions = row["client_actions"].as_array().unwrap();
        for name in ["remove_keep", "remove_delete", "mark_imported"] {
            assert!(!actions.iter().any(|v| v == name), "{row}");
        }
        self.refuse(receipt, &snapshot).await;
        let path = format!("/api/v1/download-processing/{receipt}");
        // File publication runs outside the worker and the follow-up poll has a due time.
        let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
        while tokio::time::Instant::now() < deadline {
            if !worker.step().await.unwrap() {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            let processing = self.get(&path).await;
            assert!(
                !self
                    .state
                    .controls
                    .lock()
                    .unwrap()
                    .iter()
                    .any(|v| v["hashes"] == HASHES[i]),
                "the control must follow a committed import"
            );
            if processing["status"] == "imported" {
                assert_eq!(processing["import_phase"], "complete");
                assert_eq!(processing["remote_id"], HASHES[i]);
                assert_bytes(self.roots[i].join(NAMES[i]), i as u8 + 1);
                return processing["operation_id"].clone();
            }
            assert_ne!(processing["status"], "blocked", "{processing}");
        }
        panic!("import did not settle: {receipt}");
    }

    async fn assert_owned(
        &self,
        receipts: &[String; 2],
        operations: &[Value; 2],
        actions: [&str; 2],
    ) {
        let history = self.get("/api/v1/history?origin=native_import").await;
        assert_eq!(history["total"], 2);
        let c = self.db.connect().await.unwrap();
        for (i, media) in MEDIA.into_iter().enumerate() {
            let id = &receipts[i];
            let candidate = self.get(&format!("/api/v1/rss/candidates/{id}")).await;
            assert_eq!(candidate["status"], "observed");
            assert_eq!(candidate["source"]["client_id"], self.download["id"]);
            assert_eq!(
                candidate["target"],
                if i == 0 {
                    json!({"media_type":"tv","series_id":1,"episode_ids":[1]})
                } else {
                    json!({"media_type":"movies","movie_id":1})
                }
            );
            let event = history["items"]
                .as_array()
                .unwrap()
                .iter()
                .find(|v| v["id"] == operations[i])
                .unwrap();
            assert_eq!(event["file"]["media_type"], media);
            let destination = self.roots[i].join(NAMES[i]);
            assert_eq!(event["destination"], destination.to_str().unwrap());
            assert_bytes(destination, i as u8 + 1);
            let mut rows = c
                .query(
                    "SELECT h.hash, i.operation_id, a.action, a.status FROM rss_hash_claims h
                     JOIN rss_candidate_imports i ON i.candidate_id=h.candidate_id
                     JOIN client_controls a ON a.candidate_id=h.candidate_id
                     WHERE h.candidate_id=? AND h.client_id=?",
                    [id.as_str(), self.download["id"].as_str().unwrap()],
                )
                .await
                .unwrap();
            let row = rows.next().await.unwrap().expect("durable client effect");
            assert_eq!(row.get::<String>(0).unwrap(), HASHES[i]);
            assert_eq!(operations[i], row.get::<String>(1).unwrap());
            assert_eq!(row.get::<String>(2).unwrap(), actions[i]);
            assert_eq!(row.get::<String>(3).unwrap(), "confirmed");
            assert!(rows.next().await.unwrap().is_none());
            assert!(
                self.state
                    .items
                    .lock()
                    .unwrap()
                    .contains(&item(UNRELATED[i], media))
            );
        }
        assert_eq!(self.state.adds.lock().unwrap().as_slice(), [TV, MOVIE]);
    }
}

/// Remove a title from the library, and keep its files.
async fn remove_title(app: &MixedClient, path: &str) {
    let (base, library) = serve(hrrdarr::library::router(app.db.clone())).await;
    let removed = reqwest::Client::builder()
        .no_proxy()
        .build()
        .unwrap()
        .delete(format!("{base}{path}"))
        .header("content-type", "application/json")
        .body(json!({"delete_files":false}).to_string())
        .send()
        .await
        .unwrap();
    let code = removed.status().as_u16();
    assert_eq!(code, 204, "{path}: {}", removed.text().await.unwrap());
    library.stop().await;
}

/// #383: a download may finish after its title was removed. It says so, and nothing is imported.
#[tokio::test]
async fn a_download_of_a_removed_title_is_blocked_with_that_reason() {
    let app = mixed_client(false).await;
    let worker = app.worker().await;
    let receipts = app.grab_both(&worker).await;
    remove_title(&app, "/api/v1/tv/series/1").await;
    remove_title(&app, "/api/v1/movies/1").await;
    for (i, receipt) in receipts.iter().enumerate() {
        app.refresh(&worker, i).await;
        let path = format!("/api/v1/download-processing/{receipt}");
        for _ in 0..64 {
            if app.get(&path).await["status"] == "blocked" {
                break;
            }
            worker.step().await.unwrap();
        }
        let row = app.get(&path).await;
        assert_eq!(row["error_code"], "target_changed", "{row}");
        // The first one is the internal marker of an attempt, which the UI does not show.
        let reasons = json!(["hc021_unresolved_attempt", "title_removed"]);
        assert_eq!(row["reasons"], reasons, "{row}");
        assert!(app.sources[i].join(NAMES[i]).is_file());
    }
    // V3 lists them without a title, and only for clients that ask for such items.
    use hrrdarr::{api::MediaDomain, v3};
    let (base, _v3) = serve(
        axum::Router::new()
            .nest("/sonarr", v3::router(app.db.clone(), MediaDomain::Tv))
            .nest("/radarr", v3::router(app.db.clone(), MediaDomain::Movies)),
    )
    .await;
    for (i, (mount, title)) in [("sonarr", "seriesId"), ("radarr", "movieId")]
        .into_iter()
        .enumerate()
    {
        let path = format!("/{mount}/api/v3/queue/details");
        let (code, queue) = request(&base, "GET", &path, Value::Null).await;
        assert_eq!(code, 200, "{queue}");
        let rows = queue.as_array().unwrap();
        let row = rows.iter().find(|r| r["downloadId"] == HASHES[i]).unwrap();
        assert!(row[title].is_null(), "{row}");
    }
    // The same job can belong to a title that is added again.
    let c = app.db.connect().await.unwrap();
    let freed = c.execute("DELETE FROM rss_hash_claims", ()).await.unwrap();
    assert_eq!(freed, 2);
}

#[tokio::test]
async fn imported_categories_follow_committed_mixed_receipts_once_across_reopen() {
    let app = mixed_client(true).await;
    let worker = app.worker().await;
    let receipts = app.grab_both(&worker).await;
    let tv = app.import(&worker, 0, &receipts[0]).await;
    assert_eq!(
        by_hash(&app.queue(0).await, TV)["last_control"],
        json!({"action":"mark_imported","status":"pending"})
    );
    // Reopen between the TV file commit and its first client-control tick.
    let app = app.reopen(worker).await;
    let worker = app.worker().await;
    settle(&worker).await;
    let movie = app.import(&worker, 1, &receipts[1]).await;
    settle(&worker).await;
    let expected = [
        json!({"hashes":TV,"category":"tv-done"}),
        json!({"hashes":MOVIE,"category":"movies-done"}),
    ];
    assert_eq!(app.state.controls.lock().unwrap().as_slice(), expected);
    let app = app.reopen(worker).await;
    let worker = app.worker().await;
    for (i, name) in NAMES.into_iter().enumerate() {
        app.refresh(&worker, i).await;
        assert_bytes(app.sources[i].join(name), i as u8 + 1);
        let jobs = app.state.items.lock().unwrap();
        let job = jobs.iter().find(|v| v["hash"] == HASHES[i]).unwrap();
        assert_eq!(job["category"], expected[i]["category"]);
    }
    settle(&worker).await;
    app.assert_owned(&receipts, &[tv, movie], ["mark_imported"; 2])
        .await;
    assert_eq!(app.state.controls.lock().unwrap().as_slice(), expected);
}

#[tokio::test]
async fn unfinished_torrents_can_be_marked_failed_blocked_and_replaced() {
    let app = mixed_client(false).await;
    let worker = app.worker().await;
    let receipts = app.grab_both(&worker).await;
    // Both torrents are still downloading. Only the TV scope asks for a block and a replacement.
    app.state.completed.store(0, Ordering::SeqCst);
    let client = app.download["id"].as_str().unwrap();
    let mut policies = Vec::new();
    for (media, on) in [("tv", true), ("movies", false)] {
        let path = format!("/api/v1/download-processing/failure-policies/{client}/{media}");
        let mut policy = app.get(&path).await;
        (policy["blocklist"], policy["retry"]) = (json!(on), json!(on));
        let (code, policy) = request(&app.base, "PUT", &path, policy).await;
        assert_eq!(code, 200, "{policy}");
        policies.push(policy);
    }
    for (i, media) in MEDIA.into_iter().enumerate() {
        let snapshot = app.refresh(&worker, i).await;
        let row = by_hash(&snapshot, HASHES[i]);
        assert_eq!(row["download"]["completed"], false, "{row}");
        assert_eq!(row["can_mark_failed"], true, "{row}");
        assert_eq!(by_hash(&snapshot, UNRELATED[i])["can_mark_failed"], false);
        let failures = format!("/api/v1/download-processing/failures/{client}/{media}");
        assert_eq!(app.get(&failures).await["total"], 0);
        let mut input = json!({"receipt_id":receipts[i],"provider_id":client,
            "provider_revision":app.download["revision"],"media_type":media,
            "target":row["association"],"command_id":snapshot["command_id"],
            "policy_revision":policies[i]["revision"],
            "confirm":true});
        let route = "/api/v1/queue/mark-failed";
        let (code, result) = request(&app.base, "POST", route, input.clone()).await;
        assert_eq!(code, 200, "{result}");
        let (code, _) = request(&app.base, "POST", route, input.clone()).await;
        assert_eq!(code, 409, "a receipt fails once");
        assert_eq!(
            by_hash(&app.queue(i).await, HASHES[i])["can_mark_failed"],
            false
        );
        settle(&worker).await;
        let failure = &app.get(&failures).await["items"][0];
        assert_eq!(failure["manual"], true);
        assert_eq!(failure["blocklisted"], i == 0);
        let blocked = app
            .get(&format!("/api/v1/blocklist?media_type={media}"))
            .await;
        assert_eq!(blocked["total"], 1, "{blocked}");
        let entry = &blocked["items"][0];
        assert_eq!(entry["id"], json!({"receipt_id":receipts[i]}));
        assert_eq!(entry["origin"], "failed_download");
        assert_eq!(
            (&entry["failure"]["manual"], &entry["failure"]["scope"]),
            (
                &json!(true),
                &json!(if i == 0 { "title" } else { "release" })
            )
        );
        if i == 0 {
            assert_eq!(failure["replacement"], "admitted", "{failure}");
        } else {
            // Without a replacement the movie stays reserved until the user releases it.
            assert_eq!(failure["replacement"], "disabled", "{failure}");
            // Allowing the release again does not take that decision away.
            let one = format!("/api/v1/blocklist/failures/{}", receipts[i]);
            let (code, _) = request(&app.base, "DELETE", &one, Value::Null).await;
            assert_eq!(code, 204);
            input["command_id"] = failure["snapshot_command_id"].clone();
            let (code, result) = request(
                &app.base,
                "POST",
                "/api/v1/queue/recover-failure",
                json!({"action":"release","receipt":input}),
            )
            .await;
            assert_eq!(code, 200, "{result}");
        }
    }
    let mut ids =
        json!({"ids":receipts.iter().map(|id| json!({"receipt_id":id})).collect::<Vec<_>>()});
    let (code, _) = request(&app.base, "DELETE", "/api/v1/blocklist/bulk", ids.clone()).await;
    assert_eq!(code, 204);
    assert_eq!(app.get("/api/v1/blocklist").await["total"], 0);
    for (i, media) in MEDIA.into_iter().enumerate() {
        let failures = format!("/api/v1/download-processing/failures/{client}/{media}");
        let failure = &app.get(&failures).await["items"][0];
        assert_eq!(
            (&failure["receipt_id"], &failure["allowed"]),
            (&json!(receipts[i]), &json!(true))
        );
    }
    ids["ids"][0]["receipt_id"] = json!(uuid::Uuid::new_v4());
    let (code, _) = request(&app.base, "DELETE", "/api/v1/blocklist/bulk", ids).await;
    assert_eq!(code, 404);
    // A failed torrent that finishes later is still not imported, and nothing touched the client.
    app.state.completed.store(1, Ordering::SeqCst);
    for (i, receipt) in receipts.iter().enumerate() {
        app.refresh(&worker, i).await;
        settle(&worker).await;
        let path = format!("/api/v1/download-processing/{receipt}");
        assert_eq!(request(&app.base, "GET", &path, Value::Null).await.0, 404);
        assert!(!app.roots[i].join(NAMES[i]).try_exists().unwrap());
    }
    assert!(app.state.controls.lock().unwrap().is_empty());
}

#[tokio::test]
async fn cleanup_waits_for_import_and_seed_goal_then_reopens_in_one_domain() {
    let app = mixed_client(false).await;
    let worker = app.worker().await;
    let receipts = app.grab_both(&worker).await;
    for (i, receipt) in receipts.iter().enumerate() {
        app.import(&worker, i, receipt).await;
        app.refresh(&worker, i).await;
    }
    settle(&worker).await;
    assert!(app.state.controls.lock().unwrap().is_empty());
    for job in app.state.items.lock().unwrap().iter_mut() {
        job["state"] = json!("stoppedUP");
        job["ratio_limit"] = json!(1.0);
        job["ratio"] = json!(1.0);
    }
    // Even a stopped torrent at its goal needs an explicit per-client preference.
    app.refresh(&worker, 0).await;
    settle(&worker).await;
    assert!(app.state.controls.lock().unwrap().is_empty());
    app.db.connect().await.unwrap().execute(
        "INSERT INTO transport_preferences(provider_id,media_type,remove_completed,remove_failed)
         SELECT provider_id,media_type,media_type='tv',0 FROM provider_scopes WHERE provider_id=?",
        [app.download["id"].as_str().unwrap()],
    ).await.unwrap();
    for job in app.state.items.lock().unwrap().iter_mut() {
        job["ratio"] = json!(0.5);
    }
    app.refresh(&worker, 0).await;
    settle(&worker).await;
    assert!(app.state.controls.lock().unwrap().is_empty());
    for job in app.state.items.lock().unwrap().iter_mut() {
        job["ratio"] = json!(1.0);
    }
    app.refresh(&worker, 1).await;
    app.refresh(&worker, 0).await;
    let app = app.reopen(worker).await;
    let worker = app.worker().await;
    settle(&worker).await;
    assert_eq!(
        app.state.controls.lock().unwrap().as_slice(),
        [json!({"hashes":TV,"deleteFiles":"true"})]
    );
    assert_bytes(app.roots[0].join(NAMES[0]), 1);
    assert_bytes(app.sources[1].join(NAMES[1]), 2);
}

#[tokio::test]
async fn removal_requires_an_owned_unused_snapshot_and_preserves_library_bytes() {
    let app = mixed_client(false).await;
    let worker = app.worker().await;
    let receipts = app.grab_both(&worker).await;
    let tv = app.import(&worker, 0, &receipts[0]).await;
    let movie = app.import(&worker, 1, &receipts[1]).await;
    settle(&worker).await;
    let mut stale = app.queue(0).await;
    let fresh = [app.refresh(&worker, 0).await, app.refresh(&worker, 1).await];
    assert_ne!(stale["command_id"], fresh[0]["command_id"]);
    let older = stale.clone();
    app.refuse(&receipts[1], &fresh[0]).await;
    app.refuse(&receipts[0], &fresh[1]).await;
    stale["command_id"] = fresh[1]["command_id"].clone();
    app.refuse(&receipts[0], &stale).await;
    stale["command_id"] = fresh[0]["command_id"].clone();
    stale["provider_revision"] = json!(app.download["revision"].as_i64().unwrap() + 1);
    app.refuse(&receipts[0], &stale).await;
    assert!(app.state.controls.lock().unwrap().is_empty());

    let actions = ["remove_keep", "remove_delete"];
    for (i, action) in actions.into_iter().enumerate() {
        let entry = by_hash(&fresh[i], HASHES[i]);
        assert_eq!(entry["receipt_id"], receipts[i]);
        let authorized = entry["client_actions"].as_array().unwrap();
        assert!(authorized.iter().any(|v| v == action), "{entry}");
        // A refresh between the listing and the click must not lose the click (#381). The refusal
        // that stood here before is only right when the job itself changed.
        let seen = if i == 0 { &older } else { &fresh[i] };
        let (code, result) = app.control(&receipts[i], seen, action).await;
        assert_eq!(code, 200, "{result}");
        assert_eq!(result, json!({"action":action,"status":"pending"}));
        assert_eq!(app.state.controls.lock().unwrap().len(), i);
        let pending = app.queue(i).await;
        assert_eq!(by_hash(&pending, HASHES[i])["last_control"], result);
        assert_eq!(by_hash(&pending, HASHES[i])["client_actions"], json!([]));
        settle(&worker).await;
        let confirmed = app.queue(i).await;
        let entry = by_hash(&confirmed, HASHES[i]);
        assert_eq!(
            entry["last_control"],
            json!({"action":action,"status":"confirmed"})
        );
        assert_eq!(entry["client_actions"], json!([]));
        // In particular, a consumed keep-files command cannot be upgraded to delete.
        app.refuse(&receipts[i], &fresh[i]).await;
        app.refuse(&receipts[i], seen).await;
    }
    let app = app.reopen(worker).await;
    let worker = app.worker().await;
    for i in 0..2 {
        let remaining = app.refresh(&worker, i).await;
        assert_eq!(remaining["total"], 1, "only the unrelated job remains");
    }
    settle(&worker).await;
    app.assert_owned(&receipts, &[tv, movie], actions).await;
    assert_eq!(
        app.state.controls.lock().unwrap().as_slice(),
        [
            json!({"hashes":TV,"deleteFiles":"false"}),
            json!({"hashes":MOVIE,"deleteFiles":"true"}),
        ]
    );
    assert_bytes(app.sources[0].join(NAMES[0]), 1);
    assert!(!app.sources[1].join(NAMES[1]).try_exists().unwrap());
}

#[tokio::test]
async fn lost_removal_acknowledgement_reopens_unknown_without_repeating_the_effect() {
    let app = mixed_client(false).await;
    let worker = app.worker().await;
    let receipts = app.grab_both(&worker).await;
    app.import(&worker, 0, &receipts[0]).await;
    let fresh = app.refresh(&worker, 0).await;
    let (code, result) = app.control(&receipts[0], &fresh, "remove_keep").await;
    assert_eq!(code, 200, "{result}");
    app.state.mode.store(13, Ordering::SeqCst);
    // Cancel the worker future only when the fake has applied the mutation and is
    // withholding the HTTP reply. Recovery cannot assume a failed or confirmed call.
    tokio::time::timeout(Duration::from_secs(10), async {
        tokio::select! {
            () = app.state.control_applied.notified() => {}
            step = worker.step() => panic!("control settled before the response: {step:?}"),
        }
    })
    .await
    .expect("qBittorrent did not receive removal");
    app.state.mode.store(0, Ordering::SeqCst);
    app.state.release_control.notify_one();
    let app = app.reopen(worker).await;
    let worker = app.worker().await;
    settle(&worker).await;
    let previous = app.queue(0).await;
    let entry = by_hash(&previous, TV);
    assert_eq!(
        entry["last_control"],
        json!({"action":"remove_keep","status":"unknown"})
    );
    assert_eq!(entry["client_actions"], json!([]));
    app.refuse(&receipts[0], &fresh).await;
    assert_eq!(app.refresh(&worker, 0).await["total"], 1);
    settle(&worker).await;
    assert_eq!(
        app.state.controls.lock().unwrap().as_slice(),
        [json!({"hashes":TV,"deleteFiles":"false"})]
    );
    assert_eq!(app.state.adds.lock().unwrap().as_slice(), [TV, MOVIE]);
    assert_bytes(app.sources[0].join(NAMES[0]), 1);
    assert_bytes(app.roots[0].join(NAMES[0]), 1);
    assert_bytes(app.sources[1].join(NAMES[1]), 2);
    assert!(!app.roots[1].join(NAMES[1]).try_exists().unwrap());
}

#[tokio::test]
async fn external_removal_requires_exact_listing_and_never_touches_owned_jobs() {
    let app = mixed_client(false).await;
    let worker = app.worker().await;
    app.grab_both(&worker).await;
    for (i, hash) in UNRELATED.into_iter().enumerate() {
        let snapshot = app.refresh(&worker, i).await;
        let route = "/api/v1/queue/remove";
        let mut body = json!({"target":snapshot["target"],"provider_revision":snapshot["provider_revision"],"command_id":snapshot["command_id"],"action":"remove_keep","hash":HASHES[i]});
        assert_eq!(request(&app.base, "POST", route, body.clone()).await.0, 409);
        body["hash"] = json!(hash);
        let next = app.refresh(&worker, i).await;
        assert_eq!(request(&app.base, "POST", route, body.clone()).await.0, 409);
        body["command_id"] = next["command_id"].clone();
        assert_eq!(request(&app.base, "POST", route, body.clone()).await.0, 200);
        assert_eq!(request(&app.base, "POST", route, body).await.0, 409);
        settle(&worker).await;
        let jobs = app.state.items.lock().unwrap();
        assert!(!jobs.iter().any(|job| job["hash"] == hash));
        assert!(jobs.iter().any(|job| job["hash"] == HASHES[i]));
    }
    assert_eq!(app.state.controls.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn unfinished_downloads_can_be_removed_with_or_without_a_block() {
    let app = mixed_client(false).await;
    let worker = app.worker().await;
    let receipts = app.grab_both(&worker).await;
    app.state.completed.store(0, Ordering::SeqCst);
    for (i, media) in MEDIA.into_iter().enumerate() {
        let snapshot = app.refresh(&worker, i).await;
        let row = by_hash(&snapshot, HASHES[i]);
        assert_eq!(
            row["client_actions"],
            json!(["pause", "remove_keep", "remove_delete"])
        );
        assert_eq!(
            by_hash(&snapshot, UNRELATED[i])["client_actions"],
            json!(["remove_keep", "remove_delete"])
        );
        let route = format!("/api/v1/queue/{}/control", receipts[i]);
        // The TV release is blocked and replaced; the movie is only cancelled.
        let mut input = json!({"target":{"provider_id":app.download["id"],"media_type":media},
            "provider_revision":app.download["revision"],"command_id":snapshot["command_id"],
            "action":"pause","blocklist":true});
        let (code, _) = request(&app.base, "POST", &route, input.clone()).await;
        assert_eq!(code, 400, "a pause cannot block a release");
        input["action"] = json!(if i == 0 {
            "remove_delete"
        } else {
            "remove_keep"
        });
        input["blocklist"] = json!(i == 0);
        input["search"] = json!(i == 0);
        let (code, result) = request(&app.base, "POST", &route, input).await;
        assert_eq!(code, 200, "{result}");
        settle(&worker).await;
        let jobs = app.state.items.lock().unwrap().clone();
        assert!(jobs.iter().all(|job| job["hash"] != HASHES[i]));
        assert!(jobs.iter().any(|job| job["hash"] == UNRELATED[i]));
        let client = app.download["id"].as_str().unwrap();
        let failures = app
            .get(&format!(
                "/api/v1/download-processing/failures/{client}/{media}"
            ))
            .await;
        assert_eq!(failures["total"], 1, "{failures}");
        let failure = &failures["items"][0];
        assert_eq!(failure["receipt_id"], receipts[i]);
        assert_eq!(failure["blocklisted"], i == 0);
        assert_eq!(failure["allowed"], i == 1);
        let blocked = app
            .get(&format!("/api/v1/blocklist?media_type={media}"))
            .await;
        assert_eq!(blocked["total"], i64::from(i == 0));
        if i == 0 {
            assert_eq!(failure["replacement"], "admitted", "{failure}");
            assert_eq!(failure["recovery_action"], "retry");
        } else {
            assert_eq!(failure["replacement"], "released", "{failure}");
        }
    }
}

// The calls that Decluttarr and Cleanuparr make (#406).
#[tokio::test]
async fn v3_clients_remove_block_and_replace_tracked_downloads() {
    use hrrdarr::{api::MediaDomain, v3};
    let app = v3_client(false).await;
    let worker = app.worker().await;
    let receipts = app.grab_both(&worker).await;
    app.state.completed.store(0, Ordering::SeqCst);
    let (base, _v3) = serve(
        axum::Router::new()
            .nest("/sonarr", v3::router(app.db.clone(), MediaDomain::Tv))
            .nest("/radarr", v3::router(app.db.clone(), MediaDomain::Movies)),
    )
    .await;
    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    let delete = async |path: String, body: Value| {
        let response = http
            .delete(format!("{base}{path}"))
            .header("content-type", "application/json")
            .body(body.to_string())
            .send()
            .await
            .unwrap();
        (response.status().as_u16(), response.text().await.unwrap())
    };
    let client = app.download["id"].as_str().unwrap();
    for (i, (mount, other)) in [("sonarr", "radarr"), ("radarr", "sonarr")]
        .into_iter()
        .enumerate()
    {
        app.refresh(&worker, i).await;
        let path = format!("/{mount}/api/v3/queue");
        let (code, queue) = request(&base, "GET", &format!("{path}/details"), Value::Null).await;
        assert_eq!(code, 200, "{queue}");
        let id = |hash: &str| {
            let rows = queue.as_array().unwrap();
            // V3 publishes torrent hashes in upper case, as the pinned contract does.
            let hash = hash.to_ascii_uppercase();
            rows.iter().find(|r| r["downloadId"] == hash).unwrap()["id"].clone()
        };
        let (own, unrelated) = (id(HASHES[i]), id(UNRELATED[i]));
        let remove = "removeFromClient=true&blocklist=true";
        let (code, body) = delete(
            format!("{path}/{own}?removeFromClient=false&changeCategory=true"),
            Value::Null,
        )
        .await;
        assert_eq!(code, 400, "{body}");
        assert!(body.contains("changeCategory"), "{body}");
        assert_eq!(
            delete(format!("/{other}/api/v3/queue/{own}?{remove}"), Value::Null)
                .await
                .0,
            404
        );
        // One download that was not started here keeps the whole selection.
        let (code, body) = delete(
            format!("{path}/bulk?{remove}"),
            json!({"ids":[own, unrelated]}),
        )
        .await;
        assert_eq!(code, 409, "{body}");
        assert!(body.contains("cannot be blocked"), "{body}");
        settle(&worker).await;
        let held = |hash: &str| {
            let items = app.state.items.lock().unwrap();
            items.iter().any(|job| job["hash"] == hash)
        };
        assert!(held(HASHES[i]) && held(UNRELATED[i]));
        // Decluttarr leaves the search to Sonarr; Cleanuparr asks for none.
        for _ in 0..2 {
            let (code, body) = if i == 0 {
                delete(format!("{path}/{own}?{remove}"), Value::Null).await
            } else {
                delete(
                    format!("{path}/bulk?{remove}&skipRedownload=true"),
                    json!({"ids":[own]}),
                )
                .await
            };
            assert_eq!(code, 200, "{body}");
            settle(&worker).await;
        }
        assert!(!held(HASHES[i]) && held(UNRELATED[i]));
        let other_file = app.sources[i].join("unrelated.mkv");
        std::fs::write(&other_file, b"unrelated").unwrap();
        app.state
            .client_files
            .lock()
            .unwrap()
            .insert(UNRELATED[i].to_owned(), other_file.clone());
        let (code, body) = delete(format!("{path}/{unrelated}"), Value::Null).await;
        assert_eq!(code, 200, "{body}");
        settle(&worker).await;
        assert!(!held(UNRELATED[i]));
        assert!(!other_file.exists());
        let media = MEDIA[i];
        let failures = app
            .get(&format!(
                "/api/v1/download-processing/failures/{client}/{media}"
            ))
            .await;
        assert_eq!(failures["total"], 1, "{failures}");
        let failure = &failures["items"][0];
        assert_eq!(failure["receipt_id"], receipts[i]);
        assert_eq!(failure["blocklisted"], true);
        assert_eq!(
            failure["replacement"],
            if i == 0 { "admitted" } else { "released" },
            "{failure}"
        );
        // A client may still ask for the search while the queue lists the job.
        let (code, body) = delete(format!("{path}/{own}?{remove}"), Value::Null).await;
        assert_eq!(code, 200, "{body}");
        let failures = app
            .get(&format!(
                "/api/v1/download-processing/failures/{client}/{media}"
            ))
            .await;
        assert_eq!(
            failures["items"][0]["replacement"], "admitted",
            "{failures}"
        );
        let (_, blocked) = request(
            &base,
            "GET",
            &format!("/{mount}/api/v3/blocklist"),
            Value::Null,
        )
        .await;
        assert_eq!(blocked["totalRecords"], 1, "{blocked}");
    }
}

#[tokio::test]
async fn v3_clients_change_category_before_completion_and_block() {
    use hrrdarr::{api::MediaDomain, v3};
    let app = v3_client(true).await;
    let worker = app.worker().await;
    app.grab_both(&worker).await;
    app.state.completed.store(0, Ordering::SeqCst);
    app.refresh(&worker, 0).await;
    let (base, _server) = serve(v3::router(app.db.clone(), MediaDomain::Tv)).await;
    let (_, queue) = request(&base, "GET", "/api/v3/queue/details", Value::Null).await;
    let row = queue
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["downloadId"] == TV)
        .unwrap();
    assert_eq!(row["downloadClientHasPostImportCategory"], true);
    let response = reqwest::Client::builder().no_proxy().build().unwrap()
        .delete(format!("{base}/api/v3/queue/bulk?removeFromClient=false&changeCategory=true&blocklist=true&skipRedownload=true"))
        .header("content-type", "application/json")
        .body(json!({"ids":[row["id"]]}).to_string())
        .send().await.unwrap();
    assert_eq!(response.status(), 200);
    settle(&worker).await;
    assert!(
        app.state
            .items
            .lock()
            .unwrap()
            .iter()
            .any(|i| i["hash"] == TV && i["category"] == "tv-done")
    );
    assert_eq!(app.get("/api/v1/blocklist?media_type=tv").await["total"], 1);
}

#[tokio::test]
async fn v3_clients_ignore_without_removing_or_blocking() {
    use hrrdarr::{api::MediaDomain, v3};
    let app = v3_client(false).await;
    let worker = app.worker().await;
    app.grab_both(&worker).await;
    app.state.completed.store(0, Ordering::SeqCst);
    app.refresh(&worker, 1).await;
    let (base, _server) = serve(v3::router(app.db.clone(), MediaDomain::Movies)).await;
    let path = "/api/v3/queue/details";
    let (_, queue) = request(&base, "GET", path, Value::Null).await;
    let row = queue
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["downloadId"] == MOVIE)
        .unwrap();
    let response = reqwest::Client::builder()
        .no_proxy()
        .build()
        .unwrap()
        .delete(format!(
            "{base}/api/v3/queue/{}?removeFromClient=false",
            row["id"]
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    settle(&worker).await;
    assert!(app.state.controls.lock().unwrap().is_empty());
    let (_, queue) = request(&base, "GET", path, Value::Null).await;
    assert!(
        !queue
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["downloadId"] == MOVIE)
    );
    assert_eq!(
        app.get("/api/v1/blocklist?media_type=movies").await["total"],
        0
    );
}

// The filesystem observer has two permits and refuses excess concurrent mappings.
async fn v3_client(imported: bool) -> MixedClient {
    let _guard = crate::IMPORT_LOCK.lock().await;
    mixed_client(imported).await
}

#[tokio::test]
async fn v3_clients_block_a_download_and_leave_it_in_the_client() {
    use hrrdarr::{api::MediaDomain, v3};
    let app = v3_client(false).await;
    let worker = app.worker().await;
    app.grab_both(&worker).await;
    app.state.completed.store(0, Ordering::SeqCst);
    app.refresh(&worker, 1).await;
    let (base, _v3) =
        serve(axum::Router::new().nest("/radarr", v3::router(app.db.clone(), MediaDomain::Movies)))
            .await;
    let path = "/radarr/api/v3/queue";
    let (_, queue) = request(&base, "GET", &format!("{path}/details"), Value::Null).await;
    let rows = queue.as_array().unwrap();
    let row = rows.iter().find(|r| r["downloadId"] == MOVIE).unwrap();
    let one = format!(
        "{path}/{}?removeFromClient=false&blocklist=true&skipRedownload=true",
        row["id"]
    );
    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    let response = http.delete(format!("{base}{one}")).send().await.unwrap();
    assert_eq!(response.status(), 200);
    settle(&worker).await;
    assert!(app.state.controls.lock().unwrap().is_empty());
    let blocked = app.get("/api/v1/blocklist?media_type=movies").await;
    assert_eq!(blocked["total"], 1, "{blocked}");
    // No failure policy is saved here, so other indexers can still offer the title.
    assert_eq!(
        blocked["items"][0]["failure"]["scope"],
        "title_from_indexer"
    );
    // A client may still ask for the search while the queue lists the job.
    for (query, replacement) in [
        ("&skipRedownload=true", "released"),
        ("&skipRedownload=false", "admitted"),
    ] {
        let again = one.replace("&skipRedownload=true", query);
        let response = http.delete(format!("{base}{again}")).send().await.unwrap();
        assert_eq!(response.status(), 200);
        let client = app.download["id"].as_str().unwrap();
        let failures = app
            .get(&format!(
                "/api/v1/download-processing/failures/{client}/movies"
            ))
            .await;
        assert_eq!(failures["total"], 1, "{failures}");
        assert_eq!(
            failures["items"][0]["replacement"], replacement,
            "{failures}"
        );
    }
}

// A download deleted in the client must not hold its title forever (#355).
#[tokio::test]
async fn downloads_that_vanish_from_the_client_release_their_titles() {
    let mut app = mixed_client(false).await;
    let worker = app.worker().await;
    let receipts = app.grab_both(&worker).await;
    app.state.completed.store(0, Ordering::SeqCst);
    let c = app.db.connect().await.unwrap();
    // Ten minutes must pass as well, so that a client that is starting is not misread.
    let age = "UPDATE download_absences SET missing_since=missing_since-600";
    let client = app.download["id"].as_str().unwrap();
    for (i, media) in MEDIA.into_iter().enumerate() {
        let path = format!("/api/v1/download-processing/failures/{client}/{media}");
        let jobs = app.state.items.lock().unwrap().clone();
        let without = |jobs: &[Value]| {
            let mut jobs = jobs.to_vec();
            jobs.retain(|job| job["hash"] != HASHES[i]);
            jobs
        };
        *app.state.items.lock().unwrap() = without(&jobs);
        app.refresh(&worker, i).await;
        c.execute(age, ()).await.unwrap();
        app.refresh(&worker, i).await;
        // It is back before the third listing, so the count starts again.
        *app.state.items.lock().unwrap() = jobs.clone();
        app.refresh(&worker, i).await;
        *app.state.items.lock().unwrap() = without(&jobs);
        for _ in 0..3 {
            app.refresh(&worker, i).await;
        }
        assert_eq!(app.get(&path).await["total"], 0, "too early");
        c.execute(age, ()).await.unwrap();
        app.refresh(&worker, i).await;
        let failures = app.get(&path).await;
        assert_eq!(failures["total"], 1, "{failures}");
        let failure = &failures["items"][0];
        assert_eq!(failure["receipt_id"], receipts[i]);
        for (key, value) in [("vanished", true), ("manual", false), ("allowed", true)] {
            assert_eq!(failure[key], value, "{failure}");
        }
        assert_eq!(failure["replacement"], "released");
        let blocked = app
            .get(&format!("/api/v1/blocklist?media_type={media}"))
            .await;
        assert_eq!(blocked["total"], 0);
        let mut left = c
            .query("SELECT count(*) FROM download_absences", ())
            .await
            .unwrap();
        let left: i64 = left.next().await.unwrap().unwrap().get(0).unwrap();
        assert_eq!(left, 0);
    }
    // The same releases can be grabbed again on this client. A new indexer revision makes the feed
    // offer them once more. History keeps the first grabs.
    let id = app.indexer["id"].as_str().unwrap();
    let (code, saved) = request(&app.base, "PUT", &format!("/api/v1/providers/{id}"), json!({"revision":app.indexer["revision"],"name":"Edited","enabled":true,"priority":app.indexer["priority"],"settings":app.indexer["settings"]})).await;
    assert_eq!(code, 200, "{saved}");
    app.indexer = saved;
    app.state.items.lock().unwrap().clear();
    let again = app.grab_both(&worker).await;
    assert!(again.iter().all(|receipt| !receipts.contains(receipt)));
    for media in MEDIA {
        let grabs = app
            .get(&format!(
                "/api/v1/history?media_type={media}&origin=native_grab"
            ))
            .await;
        assert_eq!(grabs["total"], 2, "{grabs}");
        let ended = app
            .get(&format!(
                "/api/v1/history?media_type={media}&origin=native_failure"
            ))
            .await;
        assert_eq!(ended["total"], 1, "{ended}");
        assert_eq!(ended["items"][0]["vanished"], true, "{ended}");
    }
}

impl MixedClient {
    /// Save the client with some other fields, and keep using it.
    async fn edit(&mut self, change: impl Fn(&mut Value)) {
        let mut input = json!({"name":self.download["name"],"enabled":true,
            "priority":self.download["priority"],"revision":self.download["revision"],
            "settings":self.download["settings"]});
        change(&mut input);
        let path = format!(
            "/api/v1/providers/{}",
            self.download["id"].as_str().unwrap()
        );
        let (code, saved) = request(&self.base, "PUT", &path, input).await;
        assert_eq!(code, 200, "{saved}");
        self.download = saved;
    }
}

#[tokio::test]
async fn downloads_survive_an_edit_of_their_client_and_end_with_it() {
    let mut app = mixed_client(false).await;
    let worker = app.worker().await;
    let receipts = app.grab_both(&worker).await;
    app.state.completed.store(0, Ordering::SeqCst);
    let id = app.download["id"].as_str().unwrap().to_owned();
    let waiting = format!("/api/v1/providers/{id}/waiting-downloads");
    assert_eq!(app.get(&waiting).await["count"], 2);
    app.edit(|input| {
        input["name"] = json!("Renamed");
        input["priority"] = json!(7);
    })
    .await;
    for (i, receipt) in receipts.iter().enumerate() {
        let snapshot = app.refresh(&worker, i).await;
        let row = by_hash(&snapshot, HASHES[i]);
        assert_eq!(row["receipt_id"], receipt.as_str(), "{row}");
        assert_eq!(row["can_mark_failed"], true, "{row}");
        assert_ne!(row["client_actions"], json!([]), "{row}");
    }

    // An edit between the end of the download and its import only delays the import.
    app.state.completed.store(1, Ordering::SeqCst);
    app.refresh(&worker, 0).await;
    app.edit(|input| input["priority"] = json!(8)).await;
    // Only the episode is refreshed below: the movie has to be unfinished when its client goes.
    app.db
        .connect()
        .await
        .unwrap()
        .execute(
            "UPDATE download_refresh_schedules SET next_run_at=unixepoch()+3600",
            (),
        )
        .await
        .unwrap();
    app.refresh(&worker, 0).await;
    let path = format!("/api/v1/download-processing/{}", receipts[0]);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    while app.get(&path).await["status"] != "imported" {
        assert!(
            tokio::time::Instant::now() < deadline,
            "{}",
            app.get(&path).await
        );
        // A refresh takes up a parked import again. It goes ahead of the import, so let that run.
        app.refresh(&worker, 0).await;
        for _ in 0..8 {
            worker.step().await.unwrap();
        }
    }
    assert_eq!(app.get(&waiting).await["count"], 1);

    // Nothing can finish the movie without its client, so its title is free again.
    let (code, _) = request(
        &app.base,
        "DELETE",
        &format!(
            "/api/v1/providers/{id}?revision={}",
            app.download["revision"]
        ),
        Value::Null,
    )
    .await;
    assert_eq!(code, 204);
    let c = app.db.connect().await.unwrap();
    let mut rows = c
        .query(
            "SELECT candidate_id,replacement,vanished FROM download_failures",
            (),
        )
        .await
        .unwrap();
    let row = rows.next().await.unwrap().unwrap();
    assert_eq!(row.get::<String>(0).unwrap(), receipts[1]);
    assert_eq!(row.get::<String>(1).unwrap(), "released");
    assert_eq!(row.get::<i64>(2).unwrap(), 1);
    assert!(rows.next().await.unwrap().is_none());
}

impl MixedClient {
    /// Refuse every file by its format score, and let a finished download run into that.
    async fn block(&self, worker: &commands::Driver, i: usize, receipt: &str) -> Value {
        self.db
            .connect()
            .await
            .unwrap()
            .execute(
                "UPDATE quality_profile_policies SET min_format_score=5000",
                (),
            )
            .await
            .unwrap();
        self.refresh(worker, i).await;
        let path = format!("/api/v1/download-processing/{receipt}");
        for _ in 0..32 {
            worker.step().await.unwrap();
            let processing = self.get(&path).await;
            if processing["status"] == "blocked" {
                assert_eq!(processing["error_code"], "quality_rejected");
                // The file was read and refused, so nothing about the attempt is unresolved. The fixture
                // torrent also carries a sample. Its rejection is left out, because it would hide
                // that the film or episode can be imported anyway.
                assert_eq!(
                    processing["reasons"],
                    json!(["custom_format_minimum_score"])
                );
                let snapshot = self.queue(i).await;
                let row = by_hash(&snapshot, HASHES[i]).clone();
                assert_eq!(
                    row["import_reasons"],
                    json!(["custom_format_minimum_score", "quality_rejected"])
                );
                assert_eq!(
                    row["client_actions"],
                    json!(["remove_keep", "remove_delete"])
                );
                return snapshot;
            }
        }
        panic!("the import was not blocked: {receipt}");
    }
}

// A refused import must not be a dead end (#463).
#[tokio::test]
async fn blocked_downloads_can_be_imported_anyway_or_by_hand() {
    let app = mixed_client(false).await;
    let worker = app.worker().await;
    let receipts = app.grab_both(&worker).await;
    let client = app.download["id"].as_str().unwrap().to_owned();

    app.block(&worker, 0, &receipts[0]).await;
    let input = json!({"provider_id":client,"provider_revision":app.download["revision"],
        "media_type":"tv","receipt_ids":[receipts[0]],"import_anyway":true});
    let (code, queued) = request(&app.base, "POST", "/api/v1/download-processing", input).await;
    assert_eq!(code, 202, "{queued}");
    assert_eq!(queued[0]["import_anyway"], true);
    let app = app.reopen(worker).await;
    let worker = app.worker().await;
    let path = format!("/api/v1/download-processing/{}", receipts[0]);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    loop {
        if !worker.step().await.unwrap() {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let processing = app.get(&path).await;
        if processing["status"] == "imported" {
            break;
        }
        assert_ne!(processing["status"], "blocked", "{processing}");
        assert!(tokio::time::Instant::now() < deadline, "{processing}");
    }
    assert_bytes(app.roots[0].join(NAMES[0]), 1);

    // The movie is imported by hand instead. The next refresh notices.
    app.block(&worker, 1, &receipts[1]).await;
    let destination = app.roots[1].join(NAMES[1]);
    let (code, operation) = request(
        &app.base,
        "POST",
        "/api/v1/imports",
        json!({"target":{"media_type":"movie","id":1},"source":app.sources[1].join(NAMES[1]),
            "destination":destination,"mode":"copy"}),
    )
    .await;
    assert_eq!(code, 202, "{operation}");
    let id = operation["id"].as_str().unwrap();
    let (code, started) = request(
        &app.base,
        "POST",
        &format!("/api/v1/imports/{id}/execute"),
        json!({}),
    )
    .await;
    assert_eq!(code, 200, "{started}");
    let c = app.db.connect().await.unwrap();
    let imported = "SELECT count(*) FROM import_history WHERE operation_id=?";
    for _ in 0..100 {
        let mut rows = c.query(imported, [id]).await.unwrap();
        if rows.next().await.unwrap().unwrap().get::<i64>(0).unwrap() == 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let snapshot = app.refresh(&worker, 1).await;
    let row = by_hash(&snapshot, HASHES[1]);
    assert_eq!(row["processing"], "imported", "{row}");
    assert_eq!(row["failed"], false);
    assert_eq!(row["can_mark_failed"], false);
    let failures = app
        .get(&format!(
            "/api/v1/download-processing/failures/{client}/movies"
        ))
        .await;
    let settled = &failures["items"][0];
    for (key, value) in [
        ("imported", json!(true)),
        ("manual", json!(false)),
        ("allowed", json!(true)),
        ("replacement", json!("released")),
    ] {
        assert_eq!(settled[key], value, "{settled}");
    }
}

#[tokio::test]
async fn blocked_downloads_can_be_removed_blocked_and_replaced() {
    let app = mixed_client(false).await;
    let worker = app.worker().await;
    let receipts = app.grab_both(&worker).await;
    let client = app.download["id"].as_str().unwrap();
    for (i, media) in MEDIA.into_iter().enumerate() {
        let snapshot = app.block(&worker, i, &receipts[i]).await;
        let (code, result) = request(
            &app.base,
            "POST",
            &format!("/api/v1/queue/{}/control", receipts[i]),
            json!({"target":snapshot["target"],"provider_revision":snapshot["provider_revision"],
                "command_id":snapshot["command_id"],"action":"remove_delete","blocklist":true,"search":true}),
        )
        .await;
        assert_eq!(code, 200, "{result}");
        settle(&worker).await;
        let failures = app
            .get(&format!(
                "/api/v1/download-processing/failures/{client}/{media}"
            ))
            .await;
        let failure = &failures["items"][0];
        assert_eq!(failure["receipt_id"], receipts[i], "{failures}");
        assert_eq!(failure["blocklisted"], true);
        assert_eq!(failure["replacement"], "admitted", "{failure}");
        let processing = app
            .get(&format!("/api/v1/download-processing/{}", receipts[i]))
            .await;
        assert_eq!(processing["status"], "cancelled");
    }
}

// A finished download that cannot be imported asks for a person, once per reason (#442).
#[tokio::test]
async fn blocked_imports_send_one_manual_interaction_event() {
    use hrrdarr::notifications::{api, dispatcher::Dispatcher, transport::Transport};
    type Seen = Arc<std::sync::Mutex<Vec<Value>>>;
    let seen = Seen::default();
    let hook = axum::Router::new()
        .fallback(
            |axum::extract::State(seen): axum::extract::State<Seen>, body: String| async move {
                seen.lock()
                    .unwrap()
                    .push(serde_json::from_str(&body).unwrap());
            },
        )
        .with_state(seen.clone());
    let (url, _hook) = serve(hook).await;
    let dispatcher = |db: Arc<Database>| {
        Arc::new(Dispatcher::new(
            db,
            Some(Arc::new(
                providers::CredentialKey::from_hex(&"11".repeat(32)).unwrap(),
            )),
            Transport::new().unwrap(),
        ))
    };

    let app = mixed_client(false).await;
    let worker = app.worker().await;
    let receipts = app.grab_both(&worker).await;
    let (base, notifications) = serve(api::router(dispatcher(app.db.clone()))).await;
    let scope = json!({"triggers":{"on_manual_interaction_required":true}});
    let (code, created) = request(
        &base,
        "POST",
        "/api/v1/notifications",
        json!({"name":"hook","enabled":true,"implementation":"webhook","settings":{"url":url},
            "tv":scope,"movies":scope}),
    )
    .await;
    assert_eq!(code, 201, "{created}");
    notifications.stop().await;

    for (i, receipt) in receipts.iter().enumerate() {
        app.block(&worker, i, receipt).await;
    }
    // The events outlive a restart between the block and the delivery.
    let app = app.reopen(worker).await;
    let worker = app.worker().await;
    let sender = dispatcher(app.db.clone());
    sender.tick().await;
    let first = std::mem::take(&mut *seen.lock().unwrap());
    assert_eq!(first.len(), 2, "{first:?}");
    for (i, media) in MEDIA.into_iter().enumerate() {
        let event = first.iter().find(|e| e["mediaType"] == media).unwrap();
        assert_eq!(event["eventType"], "ManualInteractionRequired");
        assert_eq!(event["downloadId"], HASHES[i]);
        assert!(event["downloadClient"].is_string(), "{event}");
        assert!(event["release"].get("downloadId").is_none(), "{event}");
        assert_eq!(event["downloadStatus"], "Warning");
        assert_eq!(
            event["downloadStatusMessages"][0]["messages"],
            json!(["Custom format minimum score"])
        );
        let owner = if i == 0 { "series" } else { "movie" };
        assert!(event[owner]["title"].is_string(), "{event}");
    }

    // hrrdarr checks the same download again by itself: nothing new to say.
    let c = app.db.connect().await.unwrap();
    let path = format!("/api/v1/download-processing/{}", receipts[0]);
    c.execute(
        "UPDATE download_processing SET status='queued',preflight_attempts=0,error_code=NULL,reasons_json='[]',next_attempt_at=0 WHERE candidate_id=?",
        [receipts[0].clone()],
    )
    .await
    .unwrap();
    blocked_again(&app, &worker, &path).await;
    sender.tick().await;
    assert_eq!(*seen.lock().unwrap(), Vec::<Value>::new());

    // The user retries it, and it is blocked again.
    let input = json!({"provider_id":app.download["id"],"provider_revision":app.download["revision"],
        "media_type":"tv","receipt_ids":[receipts[0]]});
    let (code, queued) = request(&app.base, "POST", "/api/v1/download-processing", input).await;
    assert_eq!(code, 202, "{queued}");
    sender.tick().await;
    assert_eq!(*seen.lock().unwrap(), Vec::<Value>::new());
    blocked_again(&app, &worker, &path).await;
    sender.tick().await;
    assert_eq!(seen.lock().unwrap().len(), 1);

    // A new reason is news. Switched-off processing is the user's own choice.
    // An import that an edit of the client stopped continues by itself.
    for (reason, sent) in [
        ("source_unavailable", 2),
        ("processing_disabled", 2),
        ("provider_changed", 2),
    ] {
        c.execute(
            "UPDATE download_processing SET status='queued',preflight_attempts=0,error_code=NULL,reasons_json='[]' WHERE candidate_id=?",
            [receipts[0].clone()],
        )
        .await
        .unwrap();
        c.execute(
            "UPDATE download_processing SET status='blocked',error_code=?1,reasons_json=json_array(?1) WHERE candidate_id=?2",
            [reason.to_owned(), receipts[0].clone()],
        )
        .await
        .unwrap();
        sender.tick().await;
        assert_eq!(seen.lock().unwrap().len(), sent, "{reason}");
    }

    // A new reason says nothing any more once the title is gone.
    remove_title(&app, "/api/v1/tv/series/1").await;
    c.execute(
        "UPDATE download_processing SET status='queued',preflight_attempts=0,error_code=NULL,reasons_json='[]' WHERE candidate_id=?",
        [receipts[0].clone()],
    )
    .await
    .unwrap();
    c.execute(
        "UPDATE download_processing SET status='blocked',error_code='target_changed',reasons_json='[\"title_removed\"]' WHERE candidate_id=?",
        [receipts[0].clone()],
    )
    .await
    .unwrap();
    sender.tick().await;
    assert_eq!(seen.lock().unwrap().len(), 2);
}

async fn blocked_again(app: &MixedClient, worker: &commands::Driver, path: &str) {
    for _ in 0..64 {
        worker.step().await.unwrap();
        if app.get(path).await["status"] == "blocked" {
            return;
        }
    }
    panic!("not blocked again: {}", app.get(path).await);
}
