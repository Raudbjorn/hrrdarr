use hrrdarr::{commands, completed_download_handling, db::Database, health, providers};
use serde_json::{Value, json};
use std::{sync::Arc, time::Duration};
struct Scratch(std::path::PathBuf);
impl Drop for Scratch {
    fn drop(&mut self) {
        if let Err(e) = std::fs::remove_dir_all(&self.0) {
            eprintln!("health API scratch cleanup: {e}")
        }
    }
}
async fn request(
    client: &reqwest::Client,
    base: &str,
    method: reqwest::Method,
    path: &str,
    body: Option<Value>,
) -> (u16, Value) {
    let mut req = client.request(method, format!("{base}{path}"));
    if let Some(body) = body {
        req = req
            .header("content-type", "application/json")
            .body(body.to_string())
    }
    let r = req.send().await.unwrap();
    let status = r.status().as_u16();
    let text = r.text().await.unwrap();
    (status, serde_json::from_str(&text).unwrap_or(Value::Null))
}
// TV has 21 checks. Equal-value CDH saves also invalidate the second page.
async fn tv_checks(client: &reqwest::Client, base: &str) -> Value {
    let mut checks = Vec::new();
    for offset in [0, 16] {
        let (status, page) = request(
            client,
            base,
            reqwest::Method::GET,
            &format!("/api/v1/health?scope=tv&offset={offset}"),
            None,
        )
        .await;
        assert_eq!(status, 200);
        checks.extend_from_slice(page["checks"].as_array().unwrap());
    }
    assert_eq!(checks.len(), 21);
    Value::Array(checks)
}
async fn wait_current(client: &reqwest::Client, base: &str) -> Value {
    tokio::time::timeout(Duration::from_secs(12), async {
        loop {
            let (status, v) =
                request(client, base, reqwest::Method::GET, "/api/v1/health", None).await;
            assert_eq!(status, 200);
            // Reasoning: 0153 adds 19 client and deployment checks which must also settle.
            if v["summary"]["current"] == 56 {
                // All 56 checks span four pages. Assertions need every complete scope.
                let mut v = v;
                for offset in [16, 32, 48] {
                    let (status, page) = request(
                        client,
                        base,
                        reqwest::Method::GET,
                        &format!("/api/v1/health?offset={offset}"),
                        None,
                    )
                    .await;
                    assert_eq!(status, 200);
                    for key in ["checks", "issues"] {
                        v[key]
                            .as_array_mut()
                            .unwrap()
                            .extend_from_slice(page[key].as_array().unwrap());
                    }
                }
                return v;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap()
}
#[tokio::test]
async fn real_health_api_and_equal_value_cdh_save_drive_owned_worker() {
    let path = std::env::temp_dir().join(format!("hrrdarr-health-api-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir(&path).unwrap();
    let _scratch = Scratch(path.clone());
    let db = Arc::new(Database::open_local(path.join("db")).await.unwrap());
    let (provider_routes, refresh) = providers::router_with_refresh(db.clone(), None);
    let app = health::router(db.clone())
        .merge(completed_download_handling::router(db.clone()))
        .merge(provider_routes);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap();
    let (status, fresh) =
        request(&client, &base, reqwest::Method::GET, "/api/v1/health", None).await;
    assert_eq!(status, 200);
    // Reasoning: 0051 adds download_client_backoff per domain to the eighteen existing identities.
    assert_eq!(fresh["summary"]["never_run"], 56); // Reasoning: system_health_scope registers installation checks once (64 -> 56).
    let identities = |rows: &Value| {
        rows.as_array()
            .unwrap()
            .iter()
            .map(|row| {
                (
                    row["identity"]["scope"].as_str().unwrap().to_owned(),
                    row["identity"]["check_key"].as_str().unwrap().to_owned(),
                )
            })
            .collect::<std::collections::BTreeSet<_>>()
    };
    let expected = ["tv", "movies"]
        .into_iter()
        .flat_map(|scope| {
            // Reasoning: 0051 registers download_client_backoff per domain.
            [
                "completed_download_handling",
                "download_client_backoff",
                "download_client_communication",
                "download_client_root_folder",
                "download_client_automatic_removal",
                "download_client_sorting",
                "notification_status",
                "import_list_status",
                "jackett_all",
                "import_list_root",
                "indexer_download_client",
                "indexer_failures",
                "indexer_rss",
                "indexer_search",
                "indexer_status",
                "mount_read_only",
                "recycle_bin",
                "remote_path_mapping",
                "removed_metadata",
                "root_folder",
            ]
            .into_iter()
            .map(move |key| (scope.to_owned(), key.to_owned()))
        })
        // Reasoning: 0080 registers the collection root check only in the movies scope.
        .chain([
            ("movies".to_owned(), "collection_root_folder".to_owned()),
            ("movies".to_owned(), "slack_url".to_owned()),
            ("movies".to_owned(), "ptp_old_settings".to_owned()),
            ("movies".to_owned(), "movie_folder_naming".to_owned()),
            ("tv".to_owned(), "season_folder_naming".to_owned()),
        ])
        // Reasoning: system_health_scope registers what concerns the installation once.
        .chain(
            [
                "allowed_hosts",
                "api_key",
                "app_data_location",
                "oidc",
                "package_message",
                "password_reset_token",
                "proxy",
                "release_branch",
                "sqlite_version",
                "system_time",
                "update",
            ]
            .map(|key| ("system".to_owned(), key.to_owned())),
        )
        .collect::<std::collections::BTreeSet<_>>();
    // The registry spans four API pages. Check every exact identity, including domain-only predicates.
    assert_eq!(fresh["checks"].as_array().unwrap().len(), 16);
    let mut actual = identities(&fresh["checks"]);
    for (offset, size) in [(16, 16), (32, 16), (48, 8)] {
        let (status, page) = request(
            &client,
            &base,
            reqwest::Method::GET,
            &format!("/api/v1/health?offset={offset}"),
            None,
        )
        .await;
        assert_eq!(status, 200);
        assert_eq!(page["checks"].as_array().unwrap().len(), size);
        actual.extend(identities(&page["checks"]));
    }
    assert_eq!(actual, expected);
    assert_eq!(fresh["summary"]["current"], 0);
    assert_eq!(fresh["coverage"]["registered_only"], true);
    for query in ["?limit=0", "?offset=128", "?scope=episode", "?unknown=true"] {
        assert_eq!(
            request(
                &client,
                &base,
                reqwest::Method::GET,
                &format!("/api/v1/health{query}"),
                None
            )
            .await
            .0,
            400
        )
    }
    assert_eq!(
        request(
            &client,
            &base,
            reqwest::Method::POST,
            "/api/v1/health/commands",
            Some(json!({"scope":"all"}))
        )
        .await
        .0,
        400
    );
    let (status, queued) = request(
        &client,
        &base,
        reqwest::Method::POST,
        "/api/v1/health/commands",
        Some(json!({"scope":"tv","priority":"normal"})),
    )
    .await;
    assert_eq!(status, 202);
    let id = queued["command_id"].as_str().unwrap();
    let (status, union) = request(
        &client,
        &base,
        reqwest::Method::POST,
        "/api/v1/health/commands",
        Some(json!({"scope":"movies","priority":"high"})),
    )
    .await;
    assert_eq!(status, 202);
    assert_eq!(union["outcome"], "coalesced_queued");
    assert_eq!(union["command_id"], id);
    let (status, system) = request(
        &client,
        &base,
        reqwest::Method::POST,
        "/api/v1/health/commands",
        Some(json!({"scope":"system","priority":"normal"})),
    )
    .await;
    assert_eq!(status, 202);
    assert_eq!(system["command_id"], id);
    assert_eq!(system["selection"].as_array().unwrap().len(), 11);
    let (_, detail) = request(
        &client,
        &base,
        reqwest::Method::GET,
        &format!("/api/v1/health/commands/{id}"),
        None,
    )
    .await;
    // Compare every member exactly.
    assert_eq!(detail["members"].as_array().unwrap().len(), 56); // Reasoning: system_health_scope registers installation checks once (64 -> 56).
    assert_eq!(identities(&detail["members"]), expected);
    let (_, filtered) = request(
        &client,
        &base,
        reqwest::Method::GET,
        "/api/v1/health/commands?scope=movies",
        None,
    )
    .await;
    assert_eq!(filtered["total"], 1);
    assert_eq!(
        request(
            &client,
            &base,
            reqwest::Method::POST,
            &format!("/api/v1/health/commands/{id}/cancel"),
            Some(json!({}))
        )
        .await
        .0,
        400
    );
    for _ in 0..2 {
        let (status, cancelled) = request(
            &client,
            &base,
            reqwest::Method::POST,
            &format!("/api/v1/health/commands/{id}/cancel"),
            None,
        )
        .await;
        assert_eq!(status, 200);
        assert_eq!(cancelled["status"], "cancelled");
    }
    // Real provider mutations dirty the union of old/new domains, including bulk deletion.
    let c = db.connect().await.unwrap();
    let tv_before = c
        .query("SELECT generation FROM health_checks WHERE scope='tv' AND check_key='completed_download_handling'", ())
        .await
        .unwrap()
        .next()
        .await
        .unwrap()
        .unwrap()
        .get::<i64>(0)
        .unwrap();
    let scope =
        json!({"category":"tv","imported_category":null,"recent_priority":0,"older_priority":0});
    let mut config = json!({"name":"Health trigger fixture","enabled":false,"priority":1,"settings":{"implementation":"qbittorrent","endpoint":"http://127.0.0.1:1","tv":scope.clone(),"movies":null}});
    let (status, provider) = request(
        &client,
        &base,
        reqwest::Method::POST,
        "/api/v1/providers",
        Some(config.clone()),
    )
    .await;
    assert_eq!(status, 201, "{provider}");
    assert_eq!(
        c.query("SELECT generation FROM health_checks WHERE scope='tv' AND check_key='completed_download_handling'", ())
            .await
            .unwrap()
            .next()
            .await
            .unwrap()
            .unwrap()
            .get::<i64>(0)
            .unwrap(),
        tv_before + 1
    );
    config["settings"]["tv"] = Value::Null;
    config["settings"]["movies"] = scope;
    config["revision"] = provider["revision"].clone();
    let (status, updated) = request(
        &client,
        &base,
        reqwest::Method::PUT,
        &format!("/api/v1/providers/{}", provider["id"].as_str().unwrap()),
        Some(config),
    )
    .await;
    assert_eq!(status, 200, "{updated}");
    assert_eq!(
        c.query("SELECT generation FROM health_checks WHERE scope='tv' AND check_key='completed_download_handling'", ())
            .await
            .unwrap()
            .next()
            .await
            .unwrap()
            .unwrap()
            .get::<i64>(0)
            .unwrap(),
        tv_before + 2
    );
    let movie_before = c
        .query(
            "SELECT generation FROM health_checks WHERE scope='movies' AND check_key='completed_download_handling'",
            (),
        )
        .await
        .unwrap()
        .next()
        .await
        .unwrap()
        .unwrap()
        .get::<i64>(0)
        .unwrap();
    let bulk = json!({"media_type":"movies","kind":"download_client","items":[{"id":updated["id"],"revision":updated["revision"]}],"changes":{"enabled":false}});
    let (status, bulk_result) = request(
        &client,
        &base,
        reqwest::Method::PUT,
        "/api/v1/providers/bulk",
        Some(bulk),
    )
    .await;
    assert_eq!(status, 200, "{bulk_result}");
    let deletion = json!({"media_type":"movies","kind":"download_client","items":[{"id":updated["id"],"revision":bulk_result["items"][0]["revision"]}]});
    let (status, error) = request(
        &client,
        &base,
        reqwest::Method::DELETE,
        "/api/v1/providers/bulk",
        Some(deletion),
    )
    .await;
    assert_eq!(status, 204, "{error}");
    assert_eq!(
        c.query(
            "SELECT generation FROM health_checks WHERE scope='movies' AND check_key='completed_download_handling'",
            ()
        )
        .await
        .unwrap()
        .next()
        .await
        .unwrap()
        .unwrap()
        .get::<i64>(0)
        .unwrap(),
        movie_before + 2
    );
    let runtime = commands::start(db.clone(), refresh.clone()).await.unwrap();
    assert!(commands::start(db.clone(), refresh).await.is_err());
    let result = wait_current(&client, &base).await;
    // No indexers gives a search warning and RSS error per domain, plus two client warnings and TV CDH.
    assert_eq!(result["issues"].as_array().unwrap().len(), 7);
    assert!(
        result["issues"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v["identity"]["scope"] == "tv"
                && v["identity"]["check_key"] == "completed_download_handling")
    );
    let (_, settings) = request(
        &client,
        &base,
        reqwest::Method::GET,
        "/api/v1/tv/completed-download-handling",
        None,
    )
    .await;
    assert_eq!(settings["enabled"], true);
    assert_eq!(settings["defined"], false);
    let body = json!({"enabled":true,"revision":settings["revision"]});
    assert_eq!(
        request(
            &client,
            &base,
            reqwest::Method::PUT,
            "/api/v1/tv/completed-download-handling",
            Some(body.clone())
        )
        .await
        .0,
        200
    );
    let generations = |checks: &Value| {
        checks
            .as_array()
            .unwrap()
            .iter()
            .filter(|row| row["identity"]["scope"] == "tv")
            .map(|row| {
                (
                    row["identity"]["check_key"].as_str().unwrap().to_owned(),
                    row["generation"].as_u64().unwrap(),
                )
            })
            .collect::<std::collections::BTreeMap<_, _>>()
    };
    // The worker can clear stale observations between pages. Exactly two TV generations must advance.
    let mut expected_generations = generations(&result["checks"]);
    for key in ["completed_download_handling", "remote_path_mapping"] {
        *expected_generations.get_mut(key).unwrap() += 1;
    }
    let pending_generations = generations(&tv_checks(&client, &base).await);
    assert_eq!(pending_generations, expected_generations);
    assert_eq!(
        request(
            &client,
            &base,
            reqwest::Method::PUT,
            "/api/v1/tv/completed-download-handling",
            Some(body)
        )
        .await
        .0,
        409
    );
    // A rejected revision must not advance any TV generation.
    assert_eq!(
        generations(&tv_checks(&client, &base).await),
        pending_generations
    );
    let healthy = wait_current(&client, &base).await;
    // Only the CDH warning is restored. Both domains still lack a client, search and RSS.
    assert_eq!(healthy["issues"].as_array().unwrap().len(), 6);
    let mut keys = healthy["issues"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["identity"]["check_key"].as_str().unwrap().to_owned())
        .collect::<Vec<_>>();
    keys.sort();
    assert_eq!(
        keys,
        [
            "download_client_communication",
            "download_client_communication",
            "indexer_rss",
            "indexer_rss",
            "indexer_search",
            "indexer_search"
        ]
    );
    let (_, transitions) = request(
        &client,
        &base,
        reqwest::Method::GET,
        "/api/v1/health/transitions",
        None,
    )
    .await;
    // Seven issue transitions plus exactly one restoration.
    assert_eq!(transitions["items"].as_array().unwrap().len(), 8);
    let restored = transitions["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["kind"] == "restored")
        .unwrap();
    assert_eq!(
        restored["issue"]["identity"]["check_key"],
        "completed_download_handling"
    );
    assert_eq!(
        restored["issue"]["compatibility_type"],
        "ImportMechanismCheck"
    );
    runtime.shutdown().await;
    let c = db.connect().await.unwrap();
    let epoch = healthy["lifecycle"]["epoch"].as_str().unwrap();
    // Synthetic diagnostic events explicitly belong to first attempts; no legacy provenance is invented.
    for _ in 0..1025 {
        c.execute("INSERT INTO health_transitions(event_id,epoch,command_id,command_attempt,scope,check_key,kind,in_grace,created_at,severity,reason,message,wiki_url,compatibility_type) VALUES(?,?,?,1,'tv','completed_download_handling','issue',0,1,2,'test','test','https://example.invalid','ImportMechanismCheck')",libsql::params![uuid::Uuid::new_v4().to_string(),epoch,uuid::Uuid::new_v4().to_string()]).await.unwrap();
    }
    let (_, gap) = request(
        &client,
        &base,
        reqwest::Method::GET,
        "/api/v1/health/transitions?after_sequence=1",
        None,
    )
    .await;
    assert_eq!(gap["gap"], true);
    assert_eq!(gap["items"].as_array().unwrap().len(), 16);
    assert_eq!(gap["next_cursor"], gap["items"][15]["sequence"]);
    // A reconnect behind retention sees the same bounded journal page and explicit gap as HTTP.
    let mut stream = client
        .get(format!("{base}/api/v1/health/events?after_sequence=1"))
        .send()
        .await
        .unwrap();
    let mut frame = Vec::new();
    while !frame.ends_with(b"\n\n") {
        frame.extend_from_slice(&stream.chunk().await.unwrap().unwrap());
        assert!(frame.len() <= 1024 * 1024 + 128);
    }
    let frame = String::from_utf8(frame).unwrap();
    let data = frame
        .lines()
        .find_map(|s| s.strip_prefix("data: "))
        .unwrap();
    assert_eq!(serde_json::from_str::<Value>(data).unwrap(), gap);
    drop(stream);
    assert_eq!(
        request(
            &client,
            &base,
            reqwest::Method::GET,
            "/api/v1/health/transitions?after_sequence=9007199254740992",
            None
        )
        .await
        .0,
        400
    );
    // Maximum-byte issue text with worst-case JSON escaping remains a bounded real response.
    let message = "\u{0001}".repeat(4096);
    let wiki = "\u{0001}".repeat(2048);
    c.execute("UPDATE health_checks SET severity=2,reason='bounded',message=?,wiki_url=? WHERE scope='tv' AND check_key='completed_download_handling'",libsql::params![message,wiki]).await.unwrap();
    // With the movie and system checks ahead of TV, page the domain whose payload we seeded.
    let response = client
        .get(format!("{base}/api/v1/health?scope=tv"))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status().as_u16(), 200);
    let bytes = response.bytes().await.unwrap();
    assert!(bytes.len() < 1024 * 1024);
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    assert!(
        body["issues"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v["message"].as_str().unwrap().len() == 4096)
    );
    server.abort();
    let _ = server.await;
}

// A bound indexer whose download client is disabled must surface through the real worker, and
// repairing the binding through the provider API must re-dirty and clear it (marker -> worker -> evaluator).
#[tokio::test]
async fn indexer_download_client_binding_is_reported_and_cleared_through_the_owned_worker() {
    let path =
        std::env::temp_dir().join(format!("hrrdarr-health-binding-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir(&path).unwrap();
    let _scratch = Scratch(path.clone());
    let db = Arc::new(Database::open_local(path.join("db")).await.unwrap());
    let (provider_routes, refresh) = providers::router_with_refresh(db.clone(), None);
    let app = health::router(db.clone())
        .merge(completed_download_handling::router(db.clone()))
        .merge(provider_routes);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap();
    // The example.invalid endpoints are never contacted: creation and the health evaluator are storage-only.
    let scope = |category: &str| json!({"category":category,"imported_category":null,"recent_priority":0,"older_priority":0});
    let (status, download_client) = request(&client, &base, reqwest::Method::POST, "/api/v1/providers", Some(json!({"name":"Disabled client","enabled":false,"priority":1,"settings":{"implementation":"qbittorrent","endpoint":"http://example.invalid","tv":scope("tv"),"movies":scope("movies")}}))).await;
    assert_eq!(status, 201, "{download_client}");
    let (status, indexer) = request(&client, &base, reqwest::Method::POST, "/api/v1/providers", Some(json!({"name":"Bound indexer","enabled":true,"priority":1,"settings":{"implementation":"torznab","endpoint":"http://example.invalid/api","tv":{"categories":[5030],"anime_categories":[],"download_client_id":download_client["id"]},"movies":{"categories":[2000],"download_client_id":download_client["id"]}}}))).await;
    assert_eq!(status, 201, "{indexer}");
    let runtime = commands::start(db.clone(), refresh).await.unwrap();
    let issues = |body: &Value| {
        body["issues"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|v| v["identity"]["check_key"] == "indexer_download_client")
            .cloned()
            .collect::<Vec<_>>()
    };
    let reported = wait_current(&client, &base).await;
    let found = issues(&reported);
    assert_eq!(found.len(), 2, "{reported}");
    for issue in &found {
        assert_eq!(issue["severity"], "warning");
        assert_eq!(issue["compatibility_type"], "IndexerDownloadClientCheck");
        assert!(issue["message"].as_str().unwrap().contains("Bound indexer"));
    }
    // Repair: clear both preferences through the real API; the mutation dirties both domains.
    let mut repair = json!({"name":indexer["name"],"enabled":indexer["enabled"],"priority":indexer["priority"],"revision":indexer["revision"],"settings":indexer["settings"]});
    repair["settings"]["tv"]["download_client_id"] = Value::Null;
    repair["settings"]["movies"]["download_client_id"] = Value::Null;
    let (status, saved) = request(
        &client,
        &base,
        reqwest::Method::PUT,
        &format!("/api/v1/providers/{}", indexer["id"].as_str().unwrap()),
        Some(repair),
    )
    .await;
    assert_eq!(status, 200, "{saved}");
    // A binding on a later page must clear too.
    let cleared = wait_current(&client, &base).await;
    assert!(issues(&cleared).is_empty());
    runtime.shutdown().await;
    server.abort();
    let _ = server.await;
}
