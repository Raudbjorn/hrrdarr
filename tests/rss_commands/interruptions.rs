use super::*;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Stop {
    #[default]
    Never,
    BeforeAdd,
    AfterAdd,
}

impl Remote {
    pub(super) async fn pause(&self, point: Stop) {
        if *self.stop.lock().unwrap() == point {
            self.started.notify_one();
            self.release.notified().await;
        }
    }
}

// Reasoning: `tokio::join!` runs TV and Movie branches concurrently, and local libSQL migrations
// execute synchronously; a 2-thread runtime prevents one branch's `Database::open_local` from
// starving the other branch's loopback `axum::serve` HTTP handler under parallel suite load.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn killed_worker_owns_preparation_and_reconciles_both_sides_of_add() {
    for (point, foreign) in [
        (Stop::AfterAdd, false),
        (Stop::BeforeAdd, false),
        (Stop::BeforeAdd, true),
    ] {
        tokio::join!(
            interrupt("tv", point, foreign),
            interrupt("movies", point, foreign)
        );
    }
}

/// `foreign`: the same torrent is in the client although our add was never sent.
async fn interrupt(media: &str, point: Stop, foreign: bool) {
    let scratch =
        Scratch(std::env::temp_dir().join(format!("hrrdarr-killed-rss-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir(&scratch.0).unwrap();
    let path = scratch.0.join("db");
    let state = Arc::new(Remote::default());
    // The first torrent fetch happens during preparation, before any client dispatch.
    state.mode.store(4, Ordering::SeqCst);
    state.torrent_barrier_limit.store(1, Ordering::SeqCst);
    let (endpoint, _peer) = serve(
        axum::Router::new()
            .fallback(remote)
            .with_state(state.clone()),
    )
    .await;
    *state.endpoint.lock().unwrap() = endpoint.clone();
    let (indexer, client, original) = {
        let db = Arc::new(Database::open_local(&path).await.unwrap());
        seed(&db).await;
        let (base, server, refresh) = app(db.clone()).await;
        let (indexer, client) = providers(&base, &endpoint).await;
        // Keep automatic polling out of the controlled submission and replay.
        db.connect()
            .await
            .unwrap()
            .execute(
                "UPDATE download_refresh_schedules SET next_run_at=unixepoch()+86400",
                (),
            )
            .await
            .unwrap();
        let original = enqueue(&base, target(&indexer, &client, media)).await;
        server.stop().await;
        drop(refresh);
        assert_eq!(Arc::strong_count(&db), 1);
        (indexer, client, original)
    };
    let kill = || async {
        let _permit = SCENARIOS.acquire().await.unwrap();
        let child = worker_interrupt::start(&path, &endpoint, false);
        tokio::time::timeout(hang(15), state.started.notified())
            .await
            .expect("expected HTTP boundary");
        worker_interrupt::kill_owner(child, &path).await;
        state.release.notify_waiters();
    };
    kill().await;
    assert!(state.adds.lock().unwrap().is_empty());
    let id = {
        let db = Database::open_local(&path).await.unwrap();
        let c = db.connect().await.unwrap();
        let row = c
            .query(
                "SELECT id,status,media_type,private_payload IS NOT NULL FROM rss_candidates",
                (),
            )
            .await
            .unwrap()
            .next()
            .await
            .unwrap()
            .unwrap();
        assert_eq!(row.get::<String>(1).unwrap(), "pending");
        assert_eq!(row.get::<String>(2).unwrap(), media);
        assert_eq!(row.get::<i64>(3).unwrap(), 1);
        row.get::<String>(0).unwrap()
    };
    // The second owner must reuse the pending receipt. Kill it with durable dispatch
    // intent either at the identity check or after the peer accepted the POST.
    *state.stop.lock().unwrap() = point;
    kill().await;
    *state.stop.lock().unwrap() = Stop::Never;
    let accepted = usize::from(point == Stop::AfterAdd);
    assert_eq!(state.adds.lock().unwrap().len(), accepted);
    if foreign {
        let hash = "fd1ecef9f83ef3d11c63557b271320a134a6add7";
        state.items.lock().unwrap().push(item(hash, media));
    }
    let db = Arc::new(Database::open_local(&path).await.unwrap());
    let c = db.connect().await.unwrap();
    assert_eq!(
        scalar(
            &c,
            "SELECT count(*) FROM rss_candidates
                    WHERE status='submitting' AND submission_identity_json IS NOT NULL"
        )
        .await,
        1
    );
    let (base, _server, refresh) = app(db.clone()).await;
    let driver = commands::start_driven(db.clone(), refresh).await.unwrap();
    assert_eq!(
        scalar(
            &c,
            "SELECT count(*) FROM rss_candidates
                    WHERE status='reconciling' AND private_payload IS NULL"
        )
        .await,
        1
    );
    // Leave not_before and attempt counts to the worker. An absent remote
    // takes two genuine 30-second backoffs before the final read.
    tokio::time::timeout(hang(32), async {
        while scalar(
            &c,
            "SELECT count(*) FROM rss_candidates WHERE status IN ('needs_attention','observed')",
        )
        .await
            == 0
        {
            if !driver.step().await.unwrap() {
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
        }
    })
    .await
    .expect("worker did not reconcile the interrupted submission");
    // Reasoning: these all ended in needs_attention. An add journaled as sent is now adopted
    // when its hash is found. A kill before the absence check leaves no such row, so the same
    // sighting there still proves nothing about who added the torrent.
    let settled = if accepted == 1 {
        "observed"
    } else {
        "needs_attention"
    };
    let receipt = receipt_until(&base, settled).await;
    assert_eq!(receipt["id"], id);
    assert_eq!(receipt["command_id"], original["id"]);
    assert_eq!(receipt["target"]["media_type"], media);
    assert_eq!(receipt["source"]["client_id"], client["id"]);
    assert_eq!(
        receipt["error_code"],
        match (accepted, foreign) {
            (1, _) => Value::Null,
            (_, true) => json!("presence_unconfirmed"),
            _ => json!("not_observed"),
        }
    );
    if accepted == 0 && !foreign {
        assert_eq!(receipt["attempts"], 3);
    }
    // The stored claim must prevent duplicate submissions even if the peer
    // no longer lists the download during a later feed refresh.
    state.items.lock().unwrap().clear();
    let repeat = enqueue(&base, target(&indexer, &client, media)).await;
    assert_ne!(repeat["id"], original["id"]);
    for _ in 0..10 {
        if !driver.step().await.unwrap() {
            break;
        }
    }
    let status = until(&base, &repeat["id"]).await;
    assert_eq!(status["status"], "succeeded", "{status}");
    assert_eq!(status["fetched"], 1);
    assert_eq!(status["observed"], 0);
    assert_eq!(
        state.adds.lock().unwrap().len(),
        accepted,
        "an uncertain send cannot be replayed"
    );
    assert_eq!(scalar(&c, "SELECT count(*) FROM rss_hash_claims").await, 1);
    assert_eq!(scalar(&c, "SELECT count(*) FROM import_history").await, 0);
    let resolve = format!("/api/v1/rss/candidates/{id}/resolve");
    let settle =
        async |action: &str| request(&base, "POST", &resolve, json!({ "action": action })).await;
    if accepted == 1 {
        assert_eq!(settle("release").await.0, 409);
        return;
    }
    // The user says that it is theirs. The client does not list it now, so it still needs them.
    let look = async |expected: &str| {
        let (code, receipt) = settle("adopt").await;
        assert_eq!(code, 200, "{receipt}");
        assert_eq!(receipt["status"], "reconciling");
        tokio::time::timeout(hang(120), async {
            loop {
                driver.step().await.unwrap();
                let receipt = request(
                    &base,
                    "GET",
                    &format!("/api/v1/rss/candidates/{id}"),
                    Value::Null,
                )
                .await
                .1;
                if receipt["status"] == expected {
                    return receipt;
                }
                assert_eq!(receipt["status"], "reconciling", "{receipt}");
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
        })
        .await
        .expect("the lookup did not settle")
    };
    assert_eq!(look("needs_attention").await["error_code"], "not_observed");
    if foreign {
        let hash = "fd1ecef9f83ef3d11c63557b271320a134a6add7";
        state.items.lock().unwrap().push(item(hash, media));
        // An edit of the client in the meantime must not stand in the way.
        let mut settings = client["settings"].clone();
        settings[media]["recent_priority"] = json!(1);
        let (code, edited) = request(&base, "PUT", &format!("/api/v1/providers/{}", client["id"].as_str().unwrap()), json!({"revision":client["revision"],"name":client["name"],"enabled":true,"priority":client["priority"],"settings":settings})).await;
        assert_eq!(code, 200, "{edited}");
        assert_eq!(look("observed").await["error_code"], Value::Null);
        assert_eq!(scalar(&c, "SELECT count(*) FROM rss_hash_claims").await, 1);
    } else {
        let (code, released) = settle("release").await;
        assert_eq!(code, 200, "{released}");
        assert_eq!(released["status"], "cancelled");
        assert_eq!(released["error_code"], Value::Null);
        assert_eq!(released["reasons"], json!(["released_by_user"]));
        assert_eq!(scalar(&c, "SELECT count(*) FROM rss_hash_claims").await, 0);
        assert_eq!(settle("adopt").await.0, 409);
        // The feed still offers the release. The receipt stays, and nothing is sent.
        let again = enqueue(&base, target(&indexer, &client, media)).await;
        for _ in 0..10 {
            if !driver.step().await.unwrap() {
                break;
            }
        }
        assert_eq!(until(&base, &again["id"]).await["status"], "succeeded");
        let kept = request(
            &base,
            "GET",
            &format!("/api/v1/rss/candidates/{id}"),
            Value::Null,
        )
        .await
        .1;
        assert_eq!(kept["status"], "cancelled", "{kept}");
    }
    assert_eq!(state.adds.lock().unwrap().len(), 0, "nothing was sent");
}
