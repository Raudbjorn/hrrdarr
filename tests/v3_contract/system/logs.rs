use super::*;

#[tokio::test]
async fn scoped_logs_sort_before_pagination_and_keep_stable_ties() -> Result<(), Error> {
    let root = Sandbox(std::env::temp_dir().join(format!("v3-logs-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir(&root.0)?;
    let db = Arc::new(Database::open_local(root.0.join("instance.db")).await?);
    // IDs deliberately disagree with the clock and each domain has two equal timestamps.
    db.connect()
        .await?
        .execute_batch(
            "INSERT INTO system_events(id,recorded_at,scope,source,state,level) VALUES
         (10,90,'system','startup','starting','info'),
         (20,30,'tv','search','retry_wait','warn'),
         (30,30,'movies','list','retry_wait','warn'),
         (40,30,'tv','search','failed','error'),
         (50,30,'movies','list','failed','error');
         INSERT INTO system_versions(version,recorded_at) VALUES('1.2.3',90);",
        )
        .await?;
    let (origin, _server) = commands::installed(db).await?;
    let clients = commands::clients(&root.0, &origin).await?;
    for (index, mount, first, last) in [(0, "sonarr", 20, 40), (1, "radarr", 30, 50)] {
        let client = &clients[index];
        let url = format!("{origin}/{mount}/api/v3/log");
        assert_eq!(clients[1 - index].get(&url).send().await?.status(), 401);
        let default = response(client, &url, 200).await;
        assert_eq!(default["sortKey"], "time");
        assert_eq!(default["sortDirection"], "descending");
        assert_eq!(default["records"][0]["time"], "1970-01-01T00:01:30Z");
        for (level, expected) in [
            ("trace", &["info", "error", "warn"][..]),
            ("debug", &["info", "error", "warn"][..]),
            ("info", &["info", "error", "warn"][..]),
            ("Warn", &["error", "warn"][..]),
            ("error", &["error"][..]),
        ] {
            for (i, severity) in expected.iter().enumerate() {
                let path = format!("{url}?level={level}&pageSize=1&page={}", i + 1);
                let data = response(client, &path, 200).await;
                assert_eq!(data["totalRecords"], expected.len(), "{path}");
                assert_eq!(data["records"][0]["level"], *severity, "{path}");
                assert!(data["records"][0]["logger"].is_string(), "{path}");
                assert!(data["records"][0]["method"].is_string(), "{path}");
                if *severity == "error" {
                    assert!(data["records"][0]["exception"].is_string(), "{path}");
                    assert!(data["records"][0]["exceptionType"].is_string(), "{path}");
                }
            }
        }
        for (key, direction, expected) in [
            ("time", "descending", [10, last, first]),
            ("time", "ascending", [first, last, 10]),
            ("id", "descending", [last, first, 10]),
            ("id", "ascending", [10, first, last]),
        ] {
            for (i, id) in expected.into_iter().enumerate() {
                let page = i + 1;
                let path =
                    format!("{url}?page={page}&pageSize=1&sortKey={key}&sortDirection={direction}");
                let data = response(client, &path, 200).await;
                assert_eq!(data["totalRecords"], 3);
                assert_eq!(data["records"].as_array().unwrap().len(), 1);
                assert_eq!(data["records"][0]["id"], id, "{path}");
            }
        }
        // Reasoning: #889 adds structured debug/trace logging, so level=debug and level=trace
        // are now valid V3 minimum-severity filters; unsupported level=fatal stays rejected (400).
        for query in [
            "sortKey=unknown",
            "sortDirection=sideways",
            "pageSize=0",
            "level=fatal",
            "level=verbose",
        ] {
            response(client, &format!("{url}?{query}"), 400).await;
        }
        // The reference ignores parameters it does not declare, and clients depend on that.
        // It widens nothing: the answer stays within this application.
        assert_eq!(
            response(client, &format!("{url}?scope=system"), 200).await,
            response(client, &url, 200).await
        );
        for (suffix, name) in [("", "application.txt"), ("/update", "update.txt")] {
            let base = format!("{url}/file{suffix}");
            let list = response(client, &base, 200).await;
            assert_eq!(list[0]["filename"], name);
            assert_eq!(
                format!("{origin}{}", list[0]["contentsUrl"].as_str().unwrap()),
                format!("{base}/{name}")
            );
            let log = client.get(format!("{base}/{name}")).send().await?;
            assert_eq!(log.status(), 200);
            assert!(
                !log.text()
                    .await?
                    .contains(if index == 0 { " movies " } else { " tv " })
            );
            response(client, &format!("{base}/unknown.txt"), 404).await;
        }
    }
    Ok(())
}

fn seed_rotated_logs(store: &hrrdarr::logging::LogStore) {
    use hrrdarr::logging::{LogLevel, NewLogEntry};
    let pad = "x".repeat(1600);
    for i in 0..9 {
        store.record(NewLogEntry {
            scope: "tv".into(),
            level: LogLevel::Info,
            component: "hrrdarr::providers::indexer".into(),
            method: Some("raw_search".into()),
            message: format!(
                "tv search pass {i} https://user:PW_SECRET@tracker.invalid/api?apikey=KEY_SECRET_{i}&t=tvsearch {pad}"
            ),
            exception: None,
            exception_type: None,
            command_id: None,
            library_id: None,
            subject: None,
        });
        store.record(NewLogEntry {
            scope: "movies".into(),
            level: LogLevel::Warn,
            component: "hrrdarr::providers::download".into(),
            method: Some("submit_download".into()),
            message: format!("movie client retry {i} {pad} Cookie: SID=COOKIE_SECRET_{i}"),
            exception: None,
            exception_type: None,
            command_id: None,
            library_id: None,
            subject: None,
        });
    }
    store.record(NewLogEntry {
        scope: "tv".into(),
        level: LogLevel::Debug,
        component: "hrrdarr::search".into(),
        method: Some("evaluate_release".into()),
        message: "tv debug release evaluation".into(),
        exception: None,
        exception_type: None,
        command_id: None,
        library_id: None,
        subject: None,
    });
    store.record(NewLogEntry {
        scope: "movies".into(),
        level: LogLevel::Trace,
        component: "hrrdarr::import".into(),
        method: Some("start_owned".into()),
        message: "movie trace import step Authorization: Bearer BEARER_SECRET".into(),
        exception: None,
        exception_type: None,
        command_id: None,
        library_id: None,
        subject: None,
    });
    store.record(NewLogEntry {
        scope: "tv".into(),
        level: LogLevel::Error,
        component: "hrrdarr::import".into(),
        method: Some("execute_import".into()),
        message: "tv import failed".into(),
        exception: Some("transfer failed api_key=EXC_SECRET".into()),
        exception_type: Some("destination_io_precommit".into()),
        command_id: None,
        library_id: None,
        subject: None,
    });
    for i in 0..8 {
        store.record_update(LogLevel::Info, &format!("Update check iteration {i} {pad}"));
    }
    store.flush();
}

async fn verify_domain_log_access(
    origin: &str,
    mount: &str,
    own: &reqwest::Client,
    sibling: &reqwest::Client,
    anonymous: &reqwest::Client,
    markers: (&str, &str),
    check_tv_error: bool,
) -> Result<(), Error> {
    let (own_marker, foreign_marker) = markers;
    let trace_page = response(
        own,
        &format!("{origin}/{mount}/api/v3/log?level=trace&pageSize=100"),
        200,
    )
    .await;
    let trace_text = trace_page.to_string();
    assert!(trace_text.contains(own_marker), "{mount}: {trace_text}");
    assert!(
        !trace_text.contains(foreign_marker),
        "{mount}: {trace_text}"
    );
    for secret in [
        "PW_SECRET",
        "KEY_SECRET_",
        "COOKIE_SECRET_",
        "BEARER_SECRET",
        "EXC_SECRET",
    ] {
        assert!(!trace_text.contains(secret), "{mount} leaked {secret}");
    }
    if check_tv_error {
        let err_page = response(
            own,
            &format!("{origin}/{mount}/api/v3/log?level=error&pageSize=50"),
            200,
        )
        .await;
        let err_rec = err_page["records"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["logger"] == "hrrdarr::import")
            .expect("tv error log entry");
        assert_eq!(err_rec["method"], "execute_import");
        assert_eq!(err_rec["exceptionType"], "destination_io_precommit");
        let exc = err_rec["exception"].as_str().unwrap();
        assert!(exc.contains("[REDACTED]"));
        assert!(!exc.contains("EXC_SECRET"));
    }

    let file_list = response(own, &format!("{origin}/{mount}/api/v3/log/file"), 200).await;
    let listed: Vec<_> = file_list
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["filename"].as_str().unwrap())
        .collect();
    for expected in [
        "hrrdarr.txt",
        "hrrdarr.0.txt",
        "hrrdarr.debug.txt",
        "hrrdarr.trace.txt",
    ] {
        assert!(listed.contains(&expected), "{mount}: {listed:?}");
    }
    assert!(!listed.contains(&"hrrdarr.9.txt"));

    for direct_url in [
        format!("{origin}/{mount}/logfile/hrrdarr.txt"),
        format!("{origin}/{mount}/logfile/hrrdarr.0.txt"),
        format!("{origin}/{mount}/logfile/hrrdarr.debug.txt?download=true"),
        format!("{origin}/{mount}/logfile/hrrdarr.trace.txt"),
        format!("{origin}/{mount}/api/v3/log/file/hrrdarr.0.txt"),
    ] {
        assert_eq!(sibling.get(&direct_url).send().await?.status(), 401);
        assert_eq!(anonymous.get(&direct_url).send().await?.status(), 401);
        let resp = own.get(&direct_url).send().await?;
        assert_eq!(resp.status(), 200, "{direct_url}");
        assert_eq!(resp.headers()["cache-control"], "no-store");
        let body = resp.text().await?;
        assert!(
            !body.contains(foreign_marker),
            "{direct_url} leaked sibling domain"
        );
        for secret in [
            "PW_SECRET",
            "KEY_SECRET_",
            "COOKIE_SECRET_",
            "BEARER_SECRET",
        ] {
            assert!(!body.contains(secret), "{direct_url} leaked {secret}");
        }
    }
    for refused in [
        format!("{origin}/{mount}/logfile/hrrdarr.9.txt"),
        format!("{origin}/{mount}/logfile/update.txt"),
        format!("{origin}/{mount}/logfile/..%2Foutside-secret.txt"),
        format!("{origin}/{mount}/api/v3/log/file/hrrdarr.9.txt"),
        format!("{origin}/{mount}/updatelogfile/update.9.txt"),
        format!("{origin}/{mount}/updatelogfile/hrrdarr.txt"),
    ] {
        assert_eq!(own.get(&refused).send().await?.status(), 404, "{refused}");
    }

    let upd_list = response(
        own,
        &format!("{origin}/{mount}/api/v3/log/file/update"),
        200,
    )
    .await;
    let upd_names: Vec<_> = upd_list
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["filename"].as_str().unwrap())
        .collect();
    assert!(upd_names.contains(&"update.txt"), "{mount}: {upd_names:?}");
    assert!(
        upd_names.contains(&"update.0.txt"),
        "{mount}: {upd_names:?}"
    );
    assert!(!upd_names.contains(&"update.9.txt"));
    for upd_url in [
        format!("{origin}/{mount}/updatelogfile/update.txt"),
        format!("{origin}/{mount}/updatelogfile/update.0.txt?download=true"),
        format!("{origin}/{mount}/api/v3/log/file/update/update.0.txt"),
    ] {
        assert_eq!(sibling.get(&upd_url).send().await?.status(), 401);
        let resp = own.get(&upd_url).send().await?;
        assert_eq!(resp.status(), 200, "{upd_url}");
        assert!(resp.text().await?.contains("Update check iteration"));
    }
    Ok(())
}

#[tokio::test]
async fn v3_rotated_disk_logs_direct_mappers_and_delete_cleanup_for_both_domains()
-> Result<(), Error> {
    use hrrdarr::{
        diagnostics,
        host::HostConfig,
        logging::{DiskStream, LogLevel, NewLogEntry, RotationConfig},
    };
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};

    let root = Sandbox(std::env::temp_dir().join(format!("v3-disk-logs-{}", uuid::Uuid::new_v4())));
    std::fs::DirBuilder::new().mode(0o700).create(&root.0)?;
    let log_dir = root.0.join("logs");
    std::fs::DirBuilder::new().mode(0o700).create(&log_dir)?;
    let outside = root.0.join("outside-secret.txt");
    std::fs::write(&outside, "DO_NOT_READ_OUTSIDE_SECRET\n")?;
    std::fs::set_permissions(&outside, std::fs::Permissions::from_mode(0o600))?;

    let db = Arc::new(Database::open_local(root.0.join("instance.db")).await?);
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let addr = socket.local_addr()?;
    let origin = format!("http://{addr}");
    let app = HostConfig::from_values(None, None)
        .unwrap()
        .for_installed_ui()
        .with_log_dir(log_dir.clone())
        .with_log_level(LogLevel::Trace)
        .with_log_rotation(RotationConfig {
            max_file_bytes: 8192,
            max_archive_files: 3,
        })
        .map_err(std::io::Error::other)?
        .apply_with_identity(
            hrrdarr::commands::router(db.clone()).merge(diagnostics::router(db.clone())),
            addr,
            db.clone(),
        )
        .await?;
    let _server = Listener(tokio::spawn(async move {
        axum::serve(
            socket,
            app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await
        .unwrap()
    }));

    diagnostics::record_startup(&db).await?;
    let store = db.log_store().expect("log store attached").clone();
    seed_rotated_logs(&store);

    let app_files = store.list_files(DiskStream::Application)?;
    let app_names: Vec<_> = app_files.iter().map(|f| f.filename.as_str()).collect();
    assert!(app_names.contains(&"hrrdarr.txt"), "{app_names:?}");
    assert!(app_names.contains(&"hrrdarr.0.txt"), "{app_names:?}");
    assert!(app_names.contains(&"hrrdarr.2.txt"), "{app_names:?}");
    assert!(!app_names.contains(&"hrrdarr.3.txt"), "{app_names:?}");
    for name in &app_names {
        let mode = std::fs::symlink_metadata(log_dir.join(name))?
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600, "{name} must be 0600");
    }

    let bad_app_link = log_dir.join("hrrdarr.9.txt");
    let bad_upd_link = log_dir.join("update").join("update.9.txt");
    std::os::unix::fs::symlink(&outside, &bad_app_link)?;
    std::os::unix::fs::symlink(&outside, &bad_upd_link)?;

    let (clients, operator) =
        commands::clients_with_operator(&root.0, &origin, "operator-password-1234").await?;
    let anonymous = reqwest::Client::builder().no_proxy().build()?;
    verify_domain_log_access(
        &origin,
        "sonarr",
        &clients[0],
        &clients[1],
        &anonymous,
        ("tv search pass", "movie client retry"),
        true,
    )
    .await?;
    verify_domain_log_access(
        &origin,
        "radarr",
        &clients[1],
        &clients[0],
        &anonymous,
        ("movie client retry", "tv search pass"),
        false,
    )
    .await?;

    std::fs::remove_file(&bad_app_link)?;
    std::fs::remove_file(&bad_upd_link)?;

    let sonarr_cmd = format!("{origin}/sonarr/api/v3/command");
    assert_eq!(
        clients[0]
            .post(&sonarr_cmd)
            .header("content-type", "application/json")
            .body(json!({"name": "DeleteLogFiles"}).to_string())
            .send()
            .await?
            .status(),
        403
    );
    let cleared = clients[0]
        .post(&sonarr_cmd)
        .headers(operator.clone())
        .header("content-type", "application/json")
        .body(json!({"name": "DeleteLogFiles"}).to_string())
        .send()
        .await?;
    assert_eq!(cleared.status(), 201);
    let cleared_json: Value = serde_json::from_str(&cleared.text().await?)?;
    assert_eq!(cleared_json["status"], "completed");
    assert!(
        cleared_json["message"]
            .as_str()
            .unwrap()
            .contains("deleted")
    );
    // Sonarr's scoped DeleteLogFiles hides TV/system disk logs from Sonarr
    // while preserving Radarr's sibling-domain history on disk in 0600 files.
    assert_eq!(
        response(
            &clients[0],
            &format!("{origin}/sonarr/api/v3/log/file"),
            200
        )
        .await,
        json!([])
    );
    assert_eq!(
        clients[0]
            .get(format!("{origin}/sonarr/logfile/hrrdarr.txt"))
            .send()
            .await?
            .status(),
        404
    );
    let radarr_after_sonarr_delete = response(
        &clients[1],
        &format!("{origin}/radarr/api/v3/log/file"),
        200,
    )
    .await;
    assert!(
        !radarr_after_sonarr_delete.as_array().unwrap().is_empty(),
        "Radarr disk logs must survive Sonarr DeleteLogFiles"
    );
    let mut radarr_surviving = String::new();
    for file in radarr_after_sonarr_delete.as_array().unwrap() {
        let name = file["filename"].as_str().unwrap();
        if !name.starts_with("hrrdarr") {
            continue;
        }
        let resp = clients[1]
            .get(format!("{origin}/radarr/logfile/{name}"))
            .send()
            .await?;
        assert_eq!(resp.status(), 200, "{name}");
        radarr_surviving.push_str(&resp.text().await?);
    }
    assert!(
        radarr_surviving.contains("movie client retry"),
        "Radarr structured disk history must survive Sonarr DeleteLogFiles"
    );
    assert!(!radarr_surviving.contains("tv search pass"));
    for file in store.list_files(DiskStream::Application)? {
        let mode = std::fs::symlink_metadata(log_dir.join(&file.filename))?
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(
            mode, 0o600,
            "{} must stay 0600 after scoped prune",
            file.filename
        );
    }
    assert!(!store.list_files(DiskStream::Update)?.is_empty());

    // Emit another movie entry and confirm ClearLog on Radarr prunes remaining
    // movie disk files, DB records, and in-memory events cleanly.
    store.record(NewLogEntry {
        scope: "movies".into(),
        level: LogLevel::Info,
        component: "hrrdarr::worker".into(),
        method: Some("tick".into()),
        message: "post-delete movie event".into(),
        exception: None,
        exception_type: None,
        command_id: None,
        library_id: None,
        subject: None,
    });
    store.flush();
    assert!(!store.list_files(DiskStream::Application)?.is_empty());
    let radarr_cmd = format!("{origin}/radarr/api/v3/command");
    let clear_log = clients[1]
        .post(&radarr_cmd)
        .headers(operator.clone())
        .header("content-type", "application/json")
        .body(json!({"name": "ClearLog"}).to_string())
        .send()
        .await?;
    assert_eq!(clear_log.status(), 201);
    assert_eq!(
        response(&clients[1], &format!("{origin}/radarr/api/v3/log"), 200).await["totalRecords"],
        0
    );
    assert_eq!(
        response(
            &clients[1],
            &format!("{origin}/radarr/api/v3/log/file"),
            200
        )
        .await,
        json!([])
    );
    // Clearing Sonarr as well removes the 404 probe line logged under `tv`,
    // unlinking the now-empty shared application disk files completely.
    let clear_sonarr = clients[0]
        .post(&sonarr_cmd)
        .headers(operator.clone())
        .header("content-type", "application/json")
        .body(json!({"name": "ClearLog"}).to_string())
        .send()
        .await?;
    assert_eq!(clear_sonarr.status(), 201);
    assert!(store.list_files(DiskStream::Application)?.is_empty());
    assert_eq!(
        clients[1]
            .get(format!("{origin}/radarr/logfile/hrrdarr.txt"))
            .send()
            .await?
            .status(),
        404
    );

    let upd_cleared = clients[1]
        .post(&radarr_cmd)
        .headers(operator)
        .header("content-type", "application/json")
        .body(json!({"name": "DeleteUpdateLogFiles"}).to_string())
        .send()
        .await?;
    assert_eq!(upd_cleared.status(), 201);
    assert!(store.list_files(DiskStream::Update)?.is_empty());
    assert_eq!(
        response(
            &clients[1],
            &format!("{origin}/radarr/api/v3/log/file/update"),
            200,
        )
        .await,
        json!([])
    );
    assert_eq!(
        clients[1]
            .get(format!("{origin}/radarr/updatelogfile/update.txt"))
            .send()
            .await?
            .status(),
        404
    );
    Ok(())
}
