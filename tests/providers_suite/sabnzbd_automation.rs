include!("../support/usenet_flow.rs");

#[tokio::test]
async fn newznab_to_sabnzbd_grab_refresh_and_import_for_both_domains() {
    usenet_flow(UsenetFixture::Sab).await
}

#[tokio::test]
async fn fanzub_absolute_episode_delivers_the_nzb_enclosure_once_across_restart() {
    use axum::{extract::Query, routing::get};

    const RELEASE: &str = "Harbor - 023 1080p WEB-DL";
    async fn feed(
        State(s): State<Arc<Remote>>,
        Query(q): Query<HashMap<String, String>>,
    ) -> String {
        assert_eq!(q["cat"], "anime");
        assert_eq!(q["max"], "100");
        assert!(!q.contains_key("q"));
        let origin = s.origin.lock().unwrap();
        format!(
            r#"<rss version="2.0"><channel><item>
                <title>{RELEASE}</title>
                <guid isPermaLink="false">PRIVATE_RSS_GUID-fanzub-23</guid>
                <link>{origin}/browse/23</link>
                <pubDate>Tue, 02 Jan 2024 12:00:00 +0000</pubDate>
                <enclosure type="application/x-nzb" length="1073741824"
                    url="{origin}/getnzb/1.nzb?apikey=PRIVATE_RSS_LOCATOR"/>
            </item></channel></rss>"#
        )
    }

    // The shared addurl fixture expects a season/episode job name. Accept the absolute
    // name here and have SAB actually retrieve the enclosure before acknowledging it.
    async fn anime_sab(
        State(s): State<Arc<Remote>>,
        Query(q): Query<HashMap<String, String>>,
    ) -> Response {
        if q["mode"] != "addurl" {
            return sabnzbd(&s, &q);
        }
        assert_eq!(q["apikey"], KEY);
        assert_eq!(q["cat"], "tv");
        assert!(q["nzbname"].starts_with(&format!("{RELEASE}.hrrdarr-")));
        let expected = format!(
            "{}/getnzb/1.nzb?apikey=PRIVATE_RSS_LOCATOR",
            s.origin.lock().unwrap()
        );
        assert_eq!(q["name"], expected);
        let nzb = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(6))
            .build()
            .unwrap()
            .get(q["name"].as_str())
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .text()
            .await
            .unwrap();
        assert!(nzb.contains("sample@invalid</segment>"));
        let id = format!(
            "SABnzbd_nzo_{}",
            s.next_id.fetch_add(1, Ordering::SeqCst) + 1
        );
        s.queue.lock().unwrap().push(json!({
            "nzo_id":id,"cat":q["cat"],"filename":q["nzbname"],"status":"Downloading"
        }));
        s.adds.lock().unwrap().push(q);
        axum::Json(json!({"status":true,"nzo_ids":[id]})).into_response()
    }

    let app = app("fanzub").await;
    let db = app.db.connect().await.unwrap();
    db.execute_batch(
        "UPDATE library_settings SET series_type='anime' WHERE series_id=1;
         UPDATE episodes SET absolute_episode_number=23 WHERE id=1;",
    )
    .await
    .unwrap();
    let (origin, _server) = serve(
        axum::Router::new()
            .route("/rss", get(feed))
            .route("/api", get(anime_sab))
            .fallback(remote)
            .with_state(app.state.clone()),
    )
    .await;
    // An NZB has to come from the address of its indexer.
    *app.state.origin.lock().unwrap() = origin.clone();
    let (code, indexer) = request(
        &app.base,
        "POST",
        "/api/v1/providers",
        json!({"name":"Fanzub","enabled":true,"priority":1,
            "settings":{"implementation":"fanzub","endpoint":format!("{origin}/rss"),
                "tv":{"enable_rss":true,"categories":[]},"movies":null}}),
    )
    .await;
    assert_eq!(code, 201, "{indexer}");
    let (code, sab) = request(
        &app.base,
        "POST",
        "/api/v1/providers",
        json!({"name":"Anime","enabled":true,"priority":1,"credentials":{"kind":"api_key","api_key":KEY},
            "settings":{"implementation":"sabnzbd","endpoint":origin,"tv":{"category":"tv"},"movies":null}}),
    )
    .await;
    assert_eq!(code, 201, "{sab}");

    for observed in [1, 0] {
        let (code, command) = enqueue(&app.base, target(&indexer, &sab, "tv")).await;
        assert_eq!(code, 202, "{command}");
        let runtime = commands::start(app.db.clone(), app.client.clone())
            .await
            .unwrap();
        let done = wait_command(&app.base, &command["id"], "succeeded").await;
        runtime.shutdown().await;
        assert_eq!(done["fetched"], 1, "{done}");
        assert_eq!(done["observed"], observed, "{done}");
        assert_eq!(app.state.adds.lock().unwrap().len(), 1);
        // Replay must rely on the durable receipt, not an entry still listed by SAB.
        app.state.queue.lock().unwrap().clear();
        app.state.history.lock().unwrap().clear();
    }
    let (code, page) = request(&app.base, "GET", "/api/v1/rss/candidates", Value::Null).await;
    assert_eq!(code, 200, "{page}");
    assert_eq!(page["items"].as_array().unwrap().len(), 1, "{page}");
    let receipt = &page["items"][0];
    assert_eq!(receipt["status"], "observed");
    assert_eq!(receipt["title"], RELEASE);
    assert_eq!(receipt["source"]["indexer_id"], indexer["id"]);
    assert_eq!(receipt["source"]["client_id"], sab["id"]);
    assert_eq!(
        receipt["target"],
        json!({"media_type":"tv","series_id":1,"episode_ids":[1]})
    );
}

#[tokio::test]
async fn lost_addurl_response_is_reconciled_without_a_second_submission() {
    lost_usenet_response(UsenetFixture::Sab).await
}
async fn app(label: &str) -> App {
    usenet_app(label, UsenetFixture::Sab).await
}
#[tokio::test]
async fn provider_api_validates_and_tests_sabnzbd_configuration() {
    let app = app("config").await;
    let base = &app.base;
    let origin = app.state.origin.lock().unwrap().clone();
    let create = |settings: Value, credentials: Value| {
        let mut body = json!({"name":format!("sab {}",uuid::Uuid::new_v4()),"enabled":true,"priority":1,"settings":settings});
        if !credentials.is_null() {
            body["credentials"] = credentials;
        }
        async move { request(base, "POST", "/api/v1/providers", body).await }
    };
    let sab = |tv: &str, movies: &str| json!({"implementation":"sabnzbd","endpoint":format!("{origin}/sabnzbd"),"tv":{"category":tv},"movies":{"category":movies}});
    // Shared categories would let one domain import the other's downloads.
    let (code, v) = create(sab("tv", "TV"), Value::Null).await;
    assert_eq!(code, 400, "{v}");
    // Username/password is an alternative, not a second credential sent with the API key.
    let (code, login) = create(
        sab("tv", "movies"),
        json!({"kind":"username_password","username":SAB_USER,"password":SAB_PASSWORD}),
    )
    .await;
    assert_eq!(code, 201, "{login}");
    assert_eq!(login["has_credentials"], true);
    let path = format!("/api/v1/providers/{}", login["id"].as_str().unwrap());
    let (code, updated) = request(
        base,
        "PUT",
        &path,
        json!({
            "revision":login["revision"],"name":"renamed","enabled":true,
            "priority":2,"settings":login["settings"]
        }),
    )
    .await;
    assert_eq!(code, 200, "{updated}");
    assert_eq!(updated["has_credentials"], true);
    let (code, v) = request(base, "POST", &format!("{path}/test"), Value::Null).await;
    assert_eq!(code, 200, "{v}");
    assert_eq!(v["result"]["domains"], json!(["tv", "movies"]));
    // Out-of-range priority strings are rejected by the closed enum.
    let (code, v) = create(json!({"implementation":"sabnzbd","endpoint":format!("{origin}/sabnzbd"),"tv":{"category":"tv","recent_priority":"urgent"},"movies":null}), Value::Null).await;
    assert_eq!(code, 400, "{v}");

    let test = |id: Value| async move {
        request(
            base,
            "POST",
            &format!("/api/v1/providers/{}/test", id.as_str().unwrap()),
            Value::Null,
        )
        .await
    };
    let (code, wrong) = create(
        sab("tv", "movies"),
        json!({"kind":"api_key","api_key":"not-the-key"}),
    )
    .await;
    assert_eq!(code, 201, "{wrong}");
    let (code, v) = test(wrong["id"].clone()).await;
    // Same contract as other providers: the upstream rejected authentication (502, code "authentication").
    assert_eq!(
        (code, v["error"]["code"].as_str()),
        (502, Some("authentication")),
        "{v}"
    );
    assert!(!v.to_string().contains("not-the-key"));
    let (_, saved) = request(
        base,
        "GET",
        &format!("/api/v1/providers/{}", wrong["id"].as_str().unwrap()),
        Value::Null,
    )
    .await;
    assert_eq!(saved["test_status"], "failure", "{saved}");
    assert_eq!(
        saved["last_test"]["error_code"], "authentication",
        "{saved}"
    );
    let bad_key_code = saved["last_test"]["error_code"].clone();

    let (code, missing) = create(
        sab("anime", "movies"),
        json!({"kind":"api_key","api_key":KEY}),
    )
    .await;
    assert_eq!(code, 201, "{missing}");
    let (code, v) = test(missing["id"].clone()).await;
    assert_eq!(
        (code, v["error"]["code"].as_str()),
        (422, Some("sabnzbd_category_missing")),
        "{v}"
    );
    let (_, saved) = request(
        base,
        "GET",
        &format!("/api/v1/providers/{}", missing["id"].as_str().unwrap()),
        Value::Null,
    )
    .await;
    assert_ne!(
        saved["last_test"]["error_code"], bad_key_code,
        "bad key and missing category are distinguishable"
    );
    // Unsaved drafts use the same SABnzbd probe without persisting anything.
    let (code, v) = request(base, "POST", "/api/v1/providers/test-draft", json!({"source":null,"config":{"name":"draft","enabled":false,"priority":1,"settings":sab("tv","movies"),"credentials":{"kind":"api_key","api_key":KEY}}})).await;
    assert_eq!(code, 200, "{v}");
    // A successful API probe does not imply that the mapped category folder exists.
    assert_eq!(
        v["unresolved_folders"],
        json!([["tv", "/remote/tv"], ["movies", "/remote/movies"]])
    );
    assert_eq!(v["result"]["sabnzbd_version"], "4.5.1");
    assert_eq!(v["result"]["domains"], json!(["tv", "movies"]));
}

#[tokio::test]
async fn stored_cross_protocol_binding_is_rejected_at_dispatch_without_submission() {
    let app = app("binding").await;
    let base = &app.base;
    // A Newznab preference for the torrent client is stored, not erased (like a disabled client).
    let path = format!("/api/v1/providers/{}", app.indexer["id"].as_str().unwrap());
    let mut bound = json!({"revision":app.indexer["revision"],"name":app.indexer["name"],"enabled":true,"priority":1,"settings":app.indexer["settings"]});
    bound["settings"]["tv"]["download_client_id"] = app.qbit["id"].clone();
    let (code, indexer) = request(base, "PUT", &path, bound).await;
    assert_eq!(code, 200, "{indexer}");
    assert_eq!(
        indexer["settings"]["tv"]["download_client_id"],
        app.qbit["id"]
    );
    // Default selection honours the preference only if it can dispatch; here it cannot.
    let (code, command) = request(base, "POST", "/api/v1/rss/commands", json!({"target":{"media_type":"tv","indexer_id":indexer["id"],"indexer_revision":indexer["revision"],"client_selection":{"kind":"default"}},"priority":"high"})).await;
    assert_eq!(code, 202, "{command}");
    let runtime =
        commands::start_with_metadata(app.db.clone(), app.client.clone(), app.metadata.clone())
            .await
            .unwrap();
    let receipt = tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            let (_, v) = request(base, "GET", "/api/v1/rss/candidates", Value::Null).await;
            if let Some(item) = v["items"]
                .as_array()
                .unwrap()
                .iter()
                .find(|v| v["status"] == "rejected" || v["status"] == "needs_attention")
            {
                return item.clone();
            }
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
    })
    .await;
    let Ok(receipt) = receipt else {
        let (_, v) = request(base, "GET", "/api/v1/rss/candidates", Value::Null).await;
        let (_, c) = request(
            base,
            "GET",
            &format!("/api/v1/rss/commands/{}", command["id"].as_str().unwrap()),
            Value::Null,
        )
        .await;
        panic!("the cross-protocol preference must be a visible rejection: {v} {c}");
    };
    // Durable candidate codes are a closed vocabulary: the mismatch is stored as unsupported_target.
    assert_eq!(receipt["status"], "rejected", "{receipt}");
    assert_eq!(receipt["error_code"], "unsupported_target", "{receipt}");
    runtime.shutdown().await;
    assert!(
        app.state.adds.lock().unwrap().is_empty(),
        "nothing is sent to either client"
    );
}

#[tokio::test]
async fn manual_failure_requires_current_confirmed_owned_completion() {
    manual_failure(false).await;
}

#[tokio::test]
async fn history_failure_blocklists_and_searches_only_on_request() {
    manual_failure(true).await;
}

async fn manual_failure(from_history: bool) {
    let app = app("manual-failed").await;
    let client = app.sab["id"].as_str().unwrap();
    for media in ["tv", "movies"] {
        let path = format!("/api/v1/download-processing/policies/{client}/{media}");
        let (code, policy) = request(&app.base, "GET", &path, Value::Null).await;
        assert_eq!(code, 200, "{policy}");
        let (code,v)=request(&app.base,"PUT",&path,json!({"revision":policy["revision"],"provider_revision":app.sab["revision"],"enabled":false,"mode":"copy"})).await;
        assert_eq!(code, 200, "{v}");
        let path = format!("/api/v1/download-processing/failure-policies/{client}/{media}");
        let off = json!({"provider_revision":app.sab["revision"],"revision":null,"blocklist":false,"retry":false});
        let (code, v) = request(&app.base, "PUT", &path, off).await;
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
    for media in ["tv", "movies"] {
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
        let item = &snapshot["items"][0];
        assert_eq!(item["can_mark_failed"], true, "{snapshot}");
        let input = json!({"receipt_id":item["receipt_id"],"media_type":media,"target":item["association"],"provider_id":client,
            "provider_revision":app.sab["revision"],"policy_revision":1,"command_id":snapshot["command_id"],"confirm":true});
        let route = "/api/v1/queue/mark-failed";
        for (key, value, expected) in [
            ("confirm", json!(false), 400),
            ("provider_revision", json!(99), 409),
            ("policy_revision", Value::Null, 409),
            // qBittorrent downloads can fail too, but this client does not own the receipt.
            ("provider_id", app.qbit["id"].clone(), 409),
            ("provider_id", json!(uuid::Uuid::new_v4()), 404),
            ("command_id", json!(uuid::Uuid::new_v4()), 409),
            (
                "media_type",
                json!(if media == "tv" { "movies" } else { "tv" }),
                400,
            ),
            ("receipt_id", json!(uuid::Uuid::new_v4()), 409),
        ] {
            let mut stale = input.clone();
            stale[key] = value;
            let (code, v) = request(&app.base, "POST", route, stale).await;
            assert_eq!(code, expected, "{key}: {v}");
        }
        if from_history {
            let history = format!("/api/v1/history?origin=native_grab&media_type={media}");
            let (code, page) = request(&app.base, "GET", &history, Value::Null).await;
            assert_eq!(code, 200, "{page}");
            let grab = &page["items"][0];
            assert_eq!(grab["can_mark_failed"], true, "{page}");
            let body = json!({"receipt_id":grab["receipt_id"],"media_type":media,"target":grab["target"],
                "provider_id":grab["client_id"],"provider_revision":grab["client_revision"],
                "policy_revision":grab["policy_revision"],"command_id":grab["command_id"],
                "confirm":true,"history_search":media=="tv"});
            let (code, id) = request(&app.base, "POST", route, body.clone()).await;
            assert_eq!(code, 200, "{id}");
            assert_eq!(id, item["receipt_id"]);
            assert_eq!(request(&app.base, "POST", route, body).await.0, 409);
            let (_, page) = request(&app.base, "GET", &history, Value::Null).await;
            assert_eq!(page["items"][0]["can_mark_failed"], false);
            continue;
        }
        let (code, id) = request(&app.base, "POST", route, input.clone()).await;
        assert_eq!(code, 200, "{id}");
        assert_eq!(id, item["receipt_id"]);
        assert_eq!(request(&app.base, "POST", route, input).await.0, 409);
        let (_, after) = request(&app.base, "GET", &path, Value::Null).await;
        assert_eq!(after["items"][0]["failed"], true);
        assert_eq!(after["items"][0]["can_mark_failed"], false);
        assert_eq!(after["items"][0]["can_replace"], true);
        // Not while nobody monitors it, nor while its indexer is off: the search would be refused.
        let c = app.db.connect().await.unwrap();
        let table = if media == "tv" { "episodes" } else { "movies" };
        let id = app.indexer["id"].as_str().unwrap();
        for (off, on) in [
            (
                format!("UPDATE {table} SET monitored=0"),
                format!("UPDATE {table} SET monitored=1"),
            ),
            (
                format!(
                    "UPDATE provider_scopes SET enable_automatic_search=0 WHERE provider_id='{id}'"
                ),
                format!(
                    "UPDATE provider_scopes SET enable_automatic_search=1 WHERE provider_id='{id}'"
                ),
            ),
        ] {
            c.execute(&off, ()).await.unwrap();
            let (_, page) = request(&app.base, "GET", &path, Value::Null).await;
            assert_eq!(page["items"][0]["can_replace"], false, "{off}: {page}");
            c.execute(&on, ()).await.unwrap();
        }
        let (_, page) = request(&app.base, "GET", &path, Value::Null).await;
        assert_eq!(page["items"][0]["can_replace"], true, "{page}");
    }
    if from_history {
        assert_eq!(
            count(
                &app.db,
                "SELECT count(*) FROM download_failures WHERE blocklisted=1 AND manual=1"
            )
            .await,
            2
        );
        assert_eq!(count(&app.db, "SELECT count(*) FROM download_failures WHERE replacement='admitted' AND command_id IS NOT NULL").await, 1);
        assert_eq!(
            count(
                &app.db,
                "SELECT count(*) FROM download_failures WHERE replacement='disabled'"
            )
            .await,
            1
        );
        return;
    }
    assert_eq!(
        count(
            &app.db,
            "SELECT count(*) FROM download_failures WHERE manual=1 AND replacement='disabled'"
        )
        .await,
        2
    );
    assert_eq!(
        count(&app.db, "SELECT count(*) FROM download_processing").await,
        0
    );
    let route = "/api/v1/queue/recover-failure";
    for (media, action) in [("tv", "retry"), ("movies", "release")] {
        let path = format!("/api/v1/download-processing/failures/{client}/{media}");
        let (code, history) = request(&app.base, "GET", &path, Value::Null).await;
        assert_eq!(code, 200, "{history}");
        let item = &history["items"][0];
        let title: String = app.db.connect().await.unwrap().query(
            if media == "tv" { "SELECT title FROM series WHERE id=1" }
            else { "SELECT d.title FROM movies m JOIN movie_metadata d ON d.id=m.metadata_id WHERE m.id=1" },
            (),
        ).await.unwrap().next().await.unwrap().unwrap().get(0).unwrap();
        assert_eq!(item["target_name"]["title"], title);
        assert_eq!(
            item["target_name"]["episodes"].as_array().unwrap().len(),
            usize::from(media == "tv")
        );
        let body = json!({"action":action,"receipt":{"receipt_id":item["receipt_id"],"provider_id":client,
            "provider_revision":item["provider_revision"],"target":item["target"],"media_type":media,
            "policy_revision":1,"command_id":item["snapshot_command_id"],"confirm":true}});
        for (key, value, expected) in [
            ("confirm", json!(false), 400),
            ("provider_revision", json!(95), 409),
            ("policy_revision", json!(7), 409),
            ("command_id", json!(uuid::Uuid::new_v4()), 409),
            (
                "media_type",
                json!(if media == "tv" { "movies" } else { "tv" }),
                400,
            ),
        ] {
            let mut stale = body.clone();
            stale["receipt"][key] = value;
            let (code, v) = request(&app.base, "POST", route, stale).await;
            assert_eq!(code, expected, "{key}: {v}");
        }
        let (code, id) = request(&app.base, "POST", route, body.clone()).await;
        assert_eq!(code, 200, "{id}");
        assert_eq!(id, item["receipt_id"]);
        assert_eq!(request(&app.base, "POST", route, body).await.0, 409);
        let (_, after) = request(&app.base, "GET", &path, Value::Null).await;
        assert_eq!(after["items"][0]["recovery_action"], action);
        assert_eq!(after["items"][0]["blocklisted"], false);
        assert_eq!(
            after["items"][0]["replacement"],
            if media == "tv" {
                "admitted"
            } else {
                "released"
            }
        );
    }
    assert_eq!(
        count(&app.db, "SELECT count(*) FROM search_commands").await,
        1
    );
    for _ in 0..40 {
        driver.step().await.unwrap();
        if count(&app.db, "SELECT count(*) FROM search_results").await == 1 {
            break;
        }
    }
    // The only offer is the original. Opting into one search cannot bypass digest exclusion.
    assert_eq!(
        count(
            &app.db,
            "SELECT count(*) FROM search_results WHERE decision_json LIKE '%blocklisted_release%'"
        )
        .await,
        1
    );
    assert_eq!(app.state.history.lock().unwrap().len(), 2);
    assert_eq!(app.state.adds.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn failed_history_replays_once_and_only_authorized_domain_replaces() {
    for retry in ["tv", "movies"] {
        let app = app(&format!("failed-{retry}")).await;
        app.state.fail_original.store(true, Ordering::SeqCst);
        // #450: replacement and blocking are on until turned off, here for the other domain only.
        let other = if retry == "tv" { "movies" } else { "tv" };
        app.db.connect().await.unwrap().execute(
            "INSERT INTO transport_preferences(provider_id,media_type,remove_completed,remove_failed)
             SELECT provider_id,media_type,0,media_type=? FROM provider_scopes WHERE provider_id=?",
            [retry, app.sab["id"].as_str().unwrap()],
        ).await.unwrap();
        let policy = |media: &str| {
            format!(
                "/api/v1/download-processing/failure-policies/{}/{media}",
                app.sab["id"].as_str().unwrap()
            )
        };
        let (status, v) = request(&app.base, "GET", &policy(retry), Value::Null).await;
        assert_eq!(status, 200, "{v}");
        assert_eq!(
            (&v["retry"], &v["blocklist"], &v["revision"]),
            (&json!(true), &json!(true), &Value::Null)
        );
        let path = policy(other);
        let input = json!({"provider_revision":app.sab["revision"],"revision":null,"blocklist":false,"retry":false});
        let (status, v) = request(&app.base, "PUT", &path, input.clone()).await;
        assert_eq!(status, 200, "{v}");
        assert_eq!(request(&app.base, "PUT", &path, input).await.0, 409);
        for media in ["tv", "movies"] {
            let (status, v) = enqueue(&app.base, target(&app.indexer, &app.sab, media)).await;
            assert_eq!(status, 202, "{v}");
        }
        let start = || {
            commands::start_driven_with_metadata(
                app.db.clone(),
                app.client.clone(),
                app.metadata.clone(),
            )
        };
        let driver = start().await.unwrap();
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
        assert_eq!(app.state.adds.lock().unwrap().len(), 2);
        for media in ["tv", "movies"] {
            let (status,v)=request(&app.base,"POST","/api/v1/commands",json!({"name":"refresh_downloads","target":{"provider_id":app.sab["id"],"media_type":media},"provider_revision":app.sab["revision"],"priority":"high"})).await;
            assert_eq!(status, 202, "{v}");
        }
        for _ in 0..40 {
            driver.step().await.unwrap();
            if count(&app.db, "SELECT count(*) FROM download_failures").await == 2 {
                break;
            }
        }
        assert_eq!(
            count(&app.db, "SELECT count(*) FROM download_failures").await,
            2
        );
        drop(driver);
        let driver = start().await.unwrap();
        let (status,v)=request(&app.base,"POST","/api/v1/commands",json!({"name":"refresh_downloads","target":{"provider_id":app.sab["id"],"media_type":retry},"provider_revision":app.sab["revision"],"priority":"high"})).await;
        assert_eq!(status, 202, "{v}");
        for _ in 0..40 {
            if !driver.step().await.unwrap() && app.state.adds.lock().unwrap().len() == 3 {
                break;
            }
        }
        assert_eq!(
            count(&app.db, "SELECT count(*) FROM download_failures").await,
            2
        );
        assert_eq!(count(&app.db,"SELECT count(*) FROM download_failures WHERE blocklisted=1 AND replacement='admitted'").await,1);
        assert_eq!(count(&app.db,"SELECT count(*) FROM download_failures WHERE blocklisted=0 AND replacement='disabled'").await,1);
        assert_eq!(
            count(&app.db, "SELECT count(*) FROM search_commands").await,
            1
        );
        assert_eq!(count(&app.db,"SELECT count(*) FROM search_results WHERE decision_json LIKE '%blocklisted_release%'").await,1);
        let (status, history) = request(
            &app.base,
            "GET",
            &format!(
                "/api/v1/download-processing/failures/{}/{retry}",
                app.sab["id"].as_str().unwrap()
            ),
            Value::Null,
        )
        .await;
        assert_eq!(status, 200, "{history}");
        assert_eq!(history["total"], 1);
        assert_eq!(
            history["items"][0]["target"]["media_type"],
            if retry == "tv" { "episode" } else { "movie" }
        );
        assert_eq!(history["items"][0]["replacement"], "admitted");
        assert_eq!(app.state.removals.lock().unwrap().len(), 1);
        assert!(
            app.state
                .history
                .lock()
                .unwrap()
                .iter()
                .any(|item| item["category"] == other && item["status"] == "Failed")
        );
        assert_eq!(history["items"][0]["blocklisted"], true);
        {
            let adds = app.state.adds.lock().unwrap();
            assert_eq!(adds.len(), 3);
            assert_eq!(adds[2]["cat"], retry);
            // A separate token keeps the original WEB-DL quality intact.
            assert!(adds[2]["nzbname"].contains(".ALT"));
        }
        // With replacement off, a manual search still gets another release, never the failed one.
        let kind = if other == "tv" { "episode" } else { "movie" };
        let search = json!({"request_id":uuid::Uuid::new_v4(),"mode":"automatic","target":{"media_type":kind,"id":1},"indexer_id":app.indexer["id"],"indexer_revision":app.indexer["revision"],"client_id":app.sab["id"],"client_revision":app.sab["revision"],"priority":"high"});
        let (status, v) =
            request(&app.base, "POST", "/api/v1/search/commands", search.clone()).await;
        assert_eq!(status, 202, "{v}");
        for _ in 0..40 {
            if !driver.step().await.unwrap() && app.state.adds.lock().unwrap().len() == 4 {
                break;
            }
        }
        {
            let adds = app.state.adds.lock().unwrap();
            assert_eq!(adds.len(), 4);
            assert_eq!(adds[3]["cat"], other);
            assert!(adds[3]["nzbname"].contains(".ALT"));
        }
        // Now that download holds the target: the next search names it instead of offering a grab.
        let mut again = search;
        again["request_id"] = json!(uuid::Uuid::new_v4());
        again["mode"] = json!("interactive");
        let (status, v) = request(&app.base, "POST", "/api/v1/search/commands", again).await;
        assert_eq!(status, 202, "{v}");
        let results = format!(
            "/api/v1/search/commands/{}/results",
            v["id"].as_str().unwrap()
        );
        let mut page = Value::Null;
        for _ in 0..40 {
            driver.step().await.unwrap();
            page = request(&app.base, "GET", &results, Value::Null).await.1;
            if page["total"].as_i64().unwrap_or(0) > 0 {
                break;
            }
        }
        assert!(page["total"].as_i64().unwrap_or(0) > 0, "{page}");
        for item in page["items"].as_array().unwrap() {
            let decision = &item["decision"];
            assert_eq!(decision["disposition"], "reject", "{page}");
            assert!(
                decision["reasons"]
                    .as_array()
                    .unwrap()
                    .contains(&json!("target_conflict")),
                "{page}"
            );
            let holder = decision["held_by"]["title"].as_str().unwrap();
            assert!(holder.ends_with(".ALT"), "{page}");
        }
        // Editing the client keeps the choice.
        let provider = format!("/api/v1/providers/{}", app.sab["id"].as_str().unwrap());
        let (_, saved) = request(&app.base, "GET", &provider, Value::Null).await;
        let edit = json!({"revision":saved["revision"],"name":"renamed","enabled":true,"priority":2,"settings":saved["settings"]});
        let (status, v) = request(&app.base, "PUT", &provider, edit).await;
        assert_eq!(status, 200, "{v}");
        for (media, on) in [(retry, true), (other, false)] {
            let (_, v) = request(&app.base, "GET", &policy(media), Value::Null).await;
            assert_eq!(
                (&v["retry"], &v["blocklist"]),
                (&json!(on), &json!(on)),
                "{v}"
            );
        }
    }
}

#[path = "../sabnzbd_automation/ordering.rs"]
mod ordering;
#[path = "../support/worker_interrupt.rs"]
mod worker_interrupt;

/// Another server can give its own jobs the IDs of earlier ones. Neither an imported nor a waiting
/// download may then act on them (#384).
#[tokio::test]
async fn a_client_that_moves_to_another_server_does_not_own_the_jobs_there() {
    let app = app("moved").await;
    let driver = commands::start_driven_with_metadata(
        app.db.clone(),
        app.client.clone(),
        app.metadata.clone(),
    )
    .await
    .unwrap();
    let steps = async |sql: &str, expected: i64| {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
        while count(&app.db, sql).await != expected {
            assert!(
                tokio::time::Instant::now() < deadline,
                "{sql} did not reach {expected}"
            );
            driver.step().await.unwrap();
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    let observed = "SELECT count(*) FROM rss_candidates WHERE status='observed'";
    let imports = "SELECT count(*) FROM import_history";
    let refresh = async |media: &str, revision: &Value| {
        let (code, v) = request(
            &app.base,
            "POST",
            "/api/v1/commands",
            json!({"name":"refresh_downloads","target":{"provider_id":app.sab["id"],"media_type":media},
                "provider_revision":revision,"priority":"high"}),
        )
        .await;
        assert_eq!(code, 202, "{v}");
        let done = format!(
            "SELECT count(*) FROM commands WHERE id='{}' AND status='succeeded'",
            v["id"].as_str().unwrap()
        );
        steps(&done, 1).await;
        let path = format!(
            "/api/v1/queue?provider_id={}&media_type={media}",
            app.sab["id"].as_str().unwrap()
        );
        let (code, page) = request(&app.base, "GET", &path, Value::Null).await;
        assert_eq!(code, 200, "{page}");
        assert_eq!(page["items"].as_array().unwrap().len(), 1, "{page}");
        page
    };
    let (code, v) = enqueue(&app.base, target(&app.indexer, &app.sab, "tv")).await;
    assert_eq!(code, 202, "{v}");
    steps(observed, 1).await;
    refresh("tv", &app.sab["revision"]).await;
    steps(imports, 1).await;
    let (code, v) = enqueue(&app.base, target(&app.indexer, &app.sab, "movies")).await;
    assert_eq!(code, 202, "{v}");
    steps(observed, 2).await;
    assert_eq!(count(&app.db, imports).await, 1);

    // The other server lists the same IDs, names and categories.
    let (other, _server) = serve(
        axum::Router::new()
            .fallback(remote)
            .with_state(app.state.clone()),
    )
    .await;
    let mut settings = app.sab["settings"].clone();
    settings["endpoint"] = json!(format!("{other}/sabnzbd"));
    let id = app.sab["id"].as_str().unwrap().to_owned();
    let (code, saved) = request(
        &app.base,
        "PUT",
        &format!("/api/v1/providers/{id}"),
        json!({"revision":app.sab["revision"],"name":app.sab["name"],"enabled":true,"priority":1,
            "settings":settings,"credentials":{"kind":"api_key","api_key":KEY}}),
    )
    .await;
    assert_eq!(code, 200, "{saved}");
    let c = app.db.connect().await.unwrap();
    let mut old = Vec::new();
    for media in ["tv", "movies"] {
        let mut rows = c
            .query("SELECT id FROM rss_candidates WHERE media_type=?", [media])
            .await
            .unwrap();
        let receipt = rows
            .next()
            .await
            .unwrap()
            .unwrap()
            .get::<String>(0)
            .unwrap();
        drop(rows);
        let page = refresh(media, &saved["revision"]).await;
        let item = &page["items"][0];
        assert_eq!(item["receipt_id"], Value::Null, "{page}");
        assert_eq!(item["association"], Value::Null, "{page}");
        assert_eq!(item["client_actions"], json!([]), "{page}");
        let (code, v) = request(
            &app.base,
            "POST",
            &format!("/api/v1/queue/{receipt}/control"),
            json!({"target":{"provider_id":id,"media_type":media},
                "provider_revision":saved["revision"],"command_id":page["command_id"],
                "action":"remove_keep"}),
        )
        .await;
        assert_eq!(code, 409, "{v}");
        old.push(receipt);
    }
    let released = format!(
        "SELECT count(*) FROM download_failures WHERE candidate_id='{}' AND replacement='released' AND vanished=1",
        old[1]
    );
    assert_eq!(count(&app.db, &released).await, 1);
    assert_eq!(count(&app.db, imports).await, 1);
    assert!(app.state.removals.lock().unwrap().is_empty());

    // A new download may get the ID of the released one, and belongs to its own receipt.
    app.state.queue.lock().unwrap().clear();
    app.state.history.lock().unwrap().clear();
    app.state.next_id.store(1, Ordering::SeqCst);
    let path = format!("/api/v1/providers/{}", app.indexer["id"].as_str().unwrap());
    let (code, indexer) = request(
        &app.base,
        "PUT",
        &path,
        json!({"revision":app.indexer["revision"],"name":"Edited","enabled":true,"priority":1,
            "settings":app.indexer["settings"]}),
    )
    .await;
    assert_eq!(code, 200, "{indexer}");
    let (code, v) = enqueue(&app.base, target(&indexer, &saved, "movies")).await;
    assert_eq!(code, 202, "{v}");
    steps(observed, 3).await;
    assert_eq!(
        count(
            &app.db,
            "SELECT count(DISTINCT observed_hash) FROM rss_candidates WHERE media_type='movies'"
        )
        .await,
        1
    );
    let page = refresh("movies", &saved["revision"]).await;
    assert!(page["items"][0]["receipt_id"].is_string(), "{page}");
    assert_ne!(page["items"][0]["receipt_id"], old[1].as_str(), "{page}");
    steps(imports, 2).await;
}
