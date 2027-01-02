//! Isolated native and V3 HTTP boundaries with real libSQL trigger writes.
use super::operator::*;
use hrrdarr::{
    db::{Database, Error},
    diagnostics,
    host::HostConfig,
};
use reqwest::header::HeaderMap;
use serde_json::{Value, json};
use std::sync::Arc;

async fn clear(client: &reqwest::Client, url: &str, through: &Value, confirm: bool) -> u16 {
    client
        .delete(url)
        .header("content-type", "application/json")
        .body(json!({"through":through,"confirm":confirm}).to_string())
        .send()
        .await
        .unwrap()
        .status()
        .as_u16()
}
#[tokio::test]
async fn scoped_diagnostics_redact_fields_and_clear_only_reviewed_streams() -> Result<(), Error> {
    let tmp = Temp(std::env::temp_dir().join(format!("diagnostics-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir(&tmp.0)?;
    let db = Arc::new(Database::open_local(tmp.0.join("instance.db")).await?);
    diagnostics::record_startup(&db).await?;
    let c = db.connect().await?;
    c.execute_batch(
 "INSERT INTO import_lists(id,media_type,name,implementation,minimum_availability,settings_json,created_at,updated_at)
 VALUES('00000000-0000-0000-0000-000000000001','movies','private_name','tmdb','released','{}',1,1);
 INSERT INTO import_list_runs(id,list_id,media_type,origin,status,next_attempt_at,created_at)
 VALUES('00000000-0000-0000-0000-000000000002','00000000-0000-0000-0000-000000000001','movies','manual','queued',1,1);
 UPDATE import_list_runs SET status='failed',completed_at=2,error_code='private_code';
 INSERT INTO system_events(scope,source,state,level) VALUES('tv','search','retry_wait','warn');"
 ).await?;
    // Reasoning: clears now require an authenticated operator. Exercise the
    // installed host, including its real Sonarr and Radarr mounts and scoped keys.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let bound = listener.local_addr()?;
    let base = format!("http://{bound}");
    let router = HostConfig::from_values(None, None)?
        .for_installed_ui()
        .apply_with_identity(diagnostics::router(db.clone()), bound, db.clone())
        .await?;
    let _server = Server(tokio::spawn(async move {
        axum::serve(
            listener,
            router.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await
        .unwrap()
    }));
    let anonymous = http(HeaderMap::new())?;
    let client = operator(&base, &tmp.0.join("instance.db")).await?;
    let native = keyed(&client, &base, "native").await?;
    let sonarr = keyed(&client, &base, "sonarr").await?;
    let radarr = keyed(&client, &base, "radarr").await?;
    let system = format!("{base}/api/v1/system");
    let events = format!("{system}/events");
    let app = format!("{system}/logs/application");
    let updater = format!("{system}/logs/update");
    let updates = format!("{system}/updates");
    for url in [&events, &app, &updater] {
        for denied in [&anonymous, &sonarr, &radarr] {
            assert_eq!(denied.get(url).send().await?.status(), 401);
        }
        assert_eq!(get(&native, url).await, get(&client, url).await);
    }
    for (root, filename, expected, forbidden) in [
        (
            &app,
            "application.txt",
            "Release search",
            "Observed hrrdarr",
        ),
        (&updater, "update.txt", "Observed hrrdarr", "Release search"),
    ] {
        for download in [false, true] {
            let url = format!("{root}/{filename}?download={download}");
            for denied in [&anonymous, &sonarr, &radarr] {
                assert_eq!(denied.get(&url).send().await?.status(), 401);
            }
            let response = native.get(&url).send().await?.error_for_status()?;
            assert_eq!(response.headers()["cache-control"], "no-store");
            assert_eq!(
                response.headers()["content-type"],
                "text/plain; charset=utf-8"
            );
            let disposition = if download { "attachment" } else { "inline" };
            assert_eq!(
                response.headers()["content-disposition"].to_str()?,
                format!(r#"{disposition}; filename="{filename}""#)
            );
            let text = response.text().await?;
            assert!(
                text.contains(expected) && !text.contains(forbidden) && !text.contains("private_")
            );
        }
    }
    let first = get(&client, &events).await;
    assert_eq!(first["total"], 3);
    // Reasoning: names and codes were withheld here too, which left an operator with "failed"
    // and nothing else (#352). The exports above and the V3 logs below still withhold them.
    let failed = &first["items"][1];
    assert_eq!(failed["subject"], "private_name");
    assert_eq!(failed["error_code"], "private_code");
    assert_eq!(failed["command_id"], "00000000-0000-0000-0000-000000000002");
    assert_eq!(
        get(&client, &format!("{events}?scope=movies&level=error")).await["total"],
        1
    );
    assert_eq!(
        get(&client, &format!("{events}?limit=1&offset=1")).await["items"][0]["source"],
        "list"
    );
    assert_eq!(
        client
            .get(format!("{events}?scope=unknown"))
            .send()
            .await?
            .status(),
        400
    );
    for (query, total) in [
        ("search=+wAItING+for+reTRY+", 1),
        ("scope=movies&search=Release", 0),
        ("scope=tv&level=warn&search=release", 1),
        ("search=private_code", 0),
        ("search=private_name", 1),
        ("search=retry_wait", 0),
        ("search=%25", 0),
        // Reasoning: this was 0 while names were withheld. It matches `private_name` literally; a
        // wildcard would match all three events.
        ("search=_", 1),
        ("search=%2A", 0),
        ("search=ERROR", 1),
    ] {
        let page = get(&client, &format!("{events}?{query}")).await;
        assert_eq!(page["total"], total, "{query}");
        assert_eq!(
            page["through"], 0,
            "filtered views cannot confirm clearing all events"
        );
    }
    assert_eq!(
        get(&client, &format!("{events}?search={}", "x".repeat(128))).await["total"],
        0
    );
    for query in [
        "search=private%0Dprompt".to_owned(),
        "search=private%00".into(),
        "search=private&search=again".into(),
        format!("search=private{}", "x".repeat(122)),
    ] {
        let response = client.get(format!("{events}?{query}")).send().await?;
        assert_eq!(response.status(), 400);
        assert!(!response.text().await?.contains("private"));
    }
    for (mount, scoped, sibling, expected, foreign) in [
        ("sonarr", &sonarr, &radarr, "Release search", "Import list"),
        ("radarr", &radarr, &sonarr, "Import list", "Release search"),
    ] {
        let api = format!("{base}/{mount}/api/v3");
        for suffix in [
            "/log",
            "/log/file",
            "/log/file/update",
            "/log/file/application.txt?download=true",
            "/log/file/update/update.txt",
        ] {
            for denied in [&anonymous, &native, sibling] {
                assert_eq!(
                    denied.get(format!("{api}{suffix}")).send().await?.status(),
                    401
                );
            }
        }
        let page = get(
            scoped,
            &format!("{api}/log?page=1&pageSize=1&sortKey=time&sortDirection=descending"),
        )
        .await;
        assert_eq!(page["totalRecords"], 2);
        assert!(
            page["records"][0]["message"]
                .as_str()
                .unwrap()
                .contains(expected)
        );
        assert_eq!(
            scoped
                .get(format!("{api}/log?page=0"))
                .send()
                .await?
                .status(),
            400
        );
        for (suffix, is_update) in [("", false), ("/update", true)] {
            let list = get(scoped, &format!("{api}/log/file{suffix}")).await;
            for key in ["contentsUrl", "downloadUrl"] {
                let url = list[0][key].as_str().unwrap();
                assert!(url.starts_with(&format!("/{mount}/api/v3/")));
                let response = scoped.get(format!("{base}{url}")).send().await?;
                assert_eq!(response.status(), 200);
                assert_eq!(
                    response.headers()["content-disposition"]
                        .to_str()
                        .unwrap()
                        .starts_with("attachment"),
                    key == "downloadUrl"
                );
                let text = response.text().await?;
                assert!(!text.contains("private_") && !text.contains(foreign));
                assert_eq!(text.contains(expected), !is_update);
                assert_eq!(text.contains("operator-managed"), is_update);
            }
        }
        assert_eq!(
            get(scoped, &format!("{api}/update")).await[0]["installable"],
            false
        );
    }
    for url in [
        format!("{app}/update.txt"),
        format!("{updater}/application.txt"),
        format!("{app}/arbitrary.txt"),
        format!("{app}/a%2Fb.txt"),
    ] {
        assert_eq!(client.get(url).send().await?.status(), 404);
    }
    // Keep both sibling stores populated on every destructive request. A
    // second startup also covers stale confirmations for each separate stream.
    let stores = [&events, &app, &updater];
    for (index, target) in stores.iter().copied().enumerate() {
        let old = get(&client, target).await;
        diagnostics::record_startup(&db).await?;
        assert_eq!(clear(&client, target, &old["through"], true).await, 409);
        let before = [
            get(&client, &events).await,
            get(&client, &app).await,
            get(&client, &updater).await,
        ];
        let through = &before[index]["through"];
        assert_eq!(clear(&anonymous, target, through, true).await, 401);
        assert_eq!(clear(&native, target, through, true).await, 403);
        assert_eq!(clear(&client, target, through, false).await, 400);
        assert_eq!(
            clear(&client, &format!("{target}?extra=1"), through, true).await,
            400
        );
        assert_eq!(get(&client, target).await, before[index]);
        if index == 0 {
            let older = get(
                &client,
                &format!("{events}?search=Application+startup&limit=1&offset=1"),
            )
            .await;
            assert_eq!(older["total"], 2);
            assert_eq!(older["items"][0]["id"], 1);
            assert_eq!(before[1]["records"], 4);
            assert_eq!(before[2]["records"], 2);
        }
        assert_eq!(clear(&client, target, through, true).await, 204);
        assert_eq!(clear(&client, target, through, true).await, 409);
        for (other, url) in stores.iter().copied().enumerate() {
            let current = get(&client, url).await;
            if other == index {
                assert_eq!(current[if index == 0 { "total" } else { "records" }], 0);
                if index != 0 {
                    let name = before[index]["filename"].as_str().unwrap();
                    assert_eq!(
                        client.get(format!("{url}/{name}")).send().await?.status(),
                        404
                    );
                }
            } else {
                assert_eq!(current, before[other], "clearing {target} changed {url}");
                assert!(current["through"].as_i64().unwrap() > 0);
            }
        }
    }
    let status = get(&client, &updates).await;
    assert_eq!(status["operator_managed"], true);
    // Reasoning: startup was recorded once initially and once per stream above.
    assert_eq!(status["observations"].as_array().unwrap().len(), 4);
    assert_eq!(client.post(&updates).send().await?.status(), 405);
    c.execute_batch(
        "WITH RECURSIVE n(x) AS (SELECT 1 UNION ALL SELECT x+1 FROM n WHERE x<4100)
 INSERT INTO system_events(scope,source,state,level) SELECT 'tv','rss','succeeded','info' FROM n;
 WITH RECURSIVE n(x) AS (SELECT 1 UNION ALL SELECT x+1 FROM n WHERE x<66)
 INSERT INTO system_versions(version) SELECT '1.2.3' FROM n;",
    )
    .await?;
    assert_eq!(get(&client, &events).await["total"], 4096);
    let last = get(
        &client,
        &format!("{events}?search=rss+sync+completed&limit=1&offset=4095"),
    )
    .await;
    assert_eq!(last["total"], 4096);
    assert_eq!(last["items"].as_array().unwrap().len(), 1);
    assert_eq!(get(&client, &updater).await["records"], 64);
    Ok(())
}

#[tokio::test]
async fn routine_download_polls_leave_room_for_failures_and_recovery() -> Result<(), Error> {
    let tmp = Temp(std::env::temp_dir().join(format!("events-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir(&tmp.0)?;
    let db = Database::open_local(tmp.0.join("instance.db")).await?;
    let c = db.connect().await?;
    let provider = uuid::Uuid::new_v4().to_string();
    c.execute("INSERT INTO providers(id,implementation,name,enabled,priority,revision,settings_version,endpoint) VALUES(?,'qbittorrent','Client',1,1,1,1,'http://fixture.invalid')",[provider.clone()]).await?;
    for media in ["tv", "movies"] {
        c.execute("INSERT INTO provider_scopes(provider_id,implementation,media_type,category,recent_priority,older_priority,initial_state,content_layout,sequential_order,first_last_first,add_tags) VALUES (?,'qbittorrent',?,?,0,0,'started','default',0,0,0)",libsql::params![provider.clone(),media,media]).await?;
    }
    for (media, origin, outcome) in [
        ("tv", "automatic", "succeeded"),
        ("tv", "automatic", "failed"),
        ("movies", "automatic", "succeeded"),
        ("tv", "automatic", "succeeded"),
        ("tv", "automatic", "succeeded"),
        ("movies", "manual", "succeeded"),
    ] {
        let id = uuid::Uuid::new_v4().to_string();
        c.execute("INSERT INTO commands(id,provider_id,media_type,provider_revision,next_attempt_at,created_at,origin) VALUES(?,?,?,1,1,1,?)",libsql::params![id.clone(),provider.clone(),media,origin]).await?;
        c.execute(
            "UPDATE commands SET status='running',attempts=1,started_at=1 WHERE id=?",
            [id.clone()],
        )
        .await?;
        c.execute("UPDATE commands SET status=?1,completed_at=2,error_code=CASE WHEN ?1='failed' THEN 'refresh_failed' END WHERE id=?2",libsql::params![outcome,id]).await?;
    }
    // The movie poll cannot consume the TV recovery. Only the first success after failure matters.
    let mut rows = c.query("SELECT scope||':'||state||':'||level FROM system_events WHERE source='download' ORDER BY id",()).await?;
    let mut events = Vec::new();
    while let Some(row) = rows.next().await? {
        events.push(row.get::<String>(0)?);
    }
    assert_eq!(
        events,
        [
            "tv:failed:error",
            "tv:succeeded:info",
            "movies:running:info",
            "movies:succeeded:info"
        ]
    );
    Ok(())
}

#[tokio::test]
async fn native_diagnostics_exposes_structured_context_rotated_disk_files_and_prunes_on_clear()
-> Result<(), Error> {
    use hrrdarr::logging::{DiskStream, LogLevel, NewLogEntry, RotationConfig};
    use std::os::unix::fs::DirBuilderExt;

    let tmp = Temp(std::env::temp_dir().join(format!("diag-disk-{}", uuid::Uuid::new_v4())));
    std::fs::DirBuilder::new().mode(0o700).create(&tmp.0)?;
    let log_dir = tmp.0.join("logs");
    std::fs::DirBuilder::new().mode(0o700).create(&log_dir)?;
    let db = Arc::new(Database::open_local(tmp.0.join("instance.db")).await?);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let bound = listener.local_addr()?;
    let base = format!("http://{bound}");
    let router = HostConfig::from_values(None, None)?
        .for_installed_ui()
        .with_log_dir(log_dir.clone())
        .with_log_level(LogLevel::Trace)
        .with_log_rotation(RotationConfig {
            max_file_bytes: hrrdarr::logging::MIN_MAX_FILE_BYTES,
            max_archive_files: 2,
        })
        .map_err(std::io::Error::other)?
        .apply_with_identity(diagnostics::router(db.clone()), bound, db.clone())
        .await?;
    let _server = Server(tokio::spawn(async move {
        axum::serve(
            listener,
            router.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await
        .unwrap()
    }));

    diagnostics::record_startup(&db).await?;
    let store = db.log_store().expect("log store attached").clone();
    let pad = "p".repeat(1200);
    for i in 0..5 {
        store.record(NewLogEntry {
            scope: "tv".into(),
            level: LogLevel::Info,
            component: "hrrdarr::providers::indexer".into(),
            method: Some("raw_search".into()),
            message: format!("native indexer pass {i} apikey=NATIVE_SECRET_{i} {pad}"),
            exception: None,
            exception_type: None,
            command_id: None,
            library_id: None,
            subject: None,
        });
    }
    store.record(NewLogEntry {
        scope: "movies".into(),
        level: LogLevel::Debug,
        component: "hrrdarr::search".into(),
        method: Some("evaluate_release".into()),
        message: "native movie debug decision".into(),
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
        method: Some("owned_import".into()),
        message: "native import failed".into(),
        exception: Some("failed token=SECRET_TOKEN".into()),
        exception_type: Some("destination_io_precommit".into()),
        command_id: None,
        library_id: None,
        subject: None,
    });
    for i in 0..4 {
        store.record_update(
            LogLevel::Info,
            &format!("native update log entry {i} {pad}"),
        );
    }
    store.flush();

    let client = operator(&base, &tmp.0.join("instance.db")).await?;
    let events_url = format!("{base}/api/v1/system/events");
    let debug_page = get(&client, &format!("{events_url}?level=debug")).await;
    assert!(debug_page["total"].as_i64().unwrap() >= 1);
    let debug_item = debug_page["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["component"] == "hrrdarr::search")
        .expect("debug search entry");
    assert_eq!(debug_item["method"], "evaluate_release");

    let err_page = get(&client, &format!("{events_url}?level=error")).await;
    let err_item = err_page["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["component"] == "hrrdarr::import")
        .expect("error import entry");
    assert_eq!(err_item["exception_type"], "destination_io_precommit");
    assert!(
        !err_item["exception"]
            .as_str()
            .unwrap()
            .contains("SECRET_TOKEN")
    );
    assert!(
        err_item["exception"]
            .as_str()
            .unwrap()
            .contains("[REDACTED]")
    );

    let app_url = format!("{base}/api/v1/system/logs/application");
    let catalog = get(&client, &app_url).await;
    let filenames: Vec<_> = catalog["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["filename"].as_str().unwrap())
        .collect();
    assert!(filenames.contains(&"hrrdarr.txt"), "{filenames:?}");
    assert!(filenames.contains(&"hrrdarr.0.txt"), "{filenames:?}");
    assert!(filenames.contains(&"hrrdarr.debug.txt"), "{filenames:?}");
    let rotated = client
        .get(format!("{app_url}/hrrdarr.0.txt?download=true"))
        .send()
        .await?
        .error_for_status()?;
    assert!(
        rotated.headers()["content-disposition"]
            .to_str()?
            .starts_with("attachment")
    );
    let text = rotated.text().await?;
    assert!(!text.contains("NATIVE_SECRET_"));
    assert!(text.contains("[REDACTED]"));

    // Stale confirmation on events must return 409 when a DB-only event arrives
    // after the operator fetched a composite `through` watermark.
    let events_before = get(&client, &events_url).await;
    db.connect()
        .await?
        .execute(
            "INSERT INTO system_events(scope,source,state,level) VALUES('system','health','issue','warn')",
            (),
        )
        .await?;
    assert_eq!(
        clear(&client, &events_url, &events_before["through"], true).await,
        409
    );
    assert!(!store.entries().is_empty());
    let events_fresh = get(&client, &events_url).await;
    assert_eq!(
        clear(&client, &events_url, &events_fresh["through"], true).await,
        204
    );
    assert!(store.entries().is_empty());
    // Clearing events must leave rotated disk files intact.
    assert!(!store.list_files(DiskStream::Application)?.is_empty());

    // Stale confirmation on the application disk catalog must return 409 when
    // either a new DB logged event or a new disk log record arrives.
    let app_before_db = get(&client, &app_url).await;
    db.connect()
        .await?
        .execute(
            "INSERT INTO system_events(scope,source,state,level) VALUES('system','health','restored','info')",
            (),
        )
        .await?;
    assert_eq!(
        clear(&client, &app_url, &app_before_db["through"], true).await,
        409
    );
    assert!(!store.list_files(DiskStream::Application)?.is_empty());

    let app_before_disk = get(&client, &app_url).await;
    store.record(NewLogEntry {
        scope: "tv".into(),
        level: LogLevel::Info,
        component: "hrrdarr::worker".into(),
        method: Some("tick".into()),
        message: "newer disk record arriving after catalog snapshot".into(),
        exception: None,
        exception_type: None,
        command_id: None,
        library_id: None,
        subject: None,
    });
    store.flush();
    assert_eq!(
        clear(&client, &app_url, &app_before_disk["through"], true).await,
        409
    );
    assert!(!store.list_files(DiskStream::Application)?.is_empty());

    // Clearing with the fresh composite watermark prunes disk files and DB records together.
    let app_fresh = get(&client, &app_url).await;
    let through = app_fresh["through"].clone();
    assert_eq!(clear(&client, &app_url, &through, true).await, 204);
    assert_eq!(clear(&client, &app_url, &through, true).await, 409);
    assert!(store.list_files(DiskStream::Application)?.is_empty());
    let after = get(&client, &app_url).await;
    assert_eq!(after["files"].as_array().unwrap().len(), 0);
    // A subsequent disk-only log entry (with zero DB logged=1 rows) must stay
    // readable via both `hrrdarr.txt` and legacy `application.txt`.
    store.record(NewLogEntry {
        scope: "system".into(),
        level: LogLevel::Info,
        component: "hrrdarr::http".into(),
        method: Some("GET".into()),
        message: "post-clear disk-only request".into(),
        exception: None,
        exception_type: None,
        command_id: None,
        library_id: None,
        subject: None,
    });
    store.flush();
    let disk_only_cat = get(&client, &app_url).await;
    assert!(disk_only_cat["records"].as_i64().unwrap() >= 1);
    for candidate in ["hrrdarr.txt", "application.txt"] {
        let body = client
            .get(format!("{app_url}/{candidate}"))
            .send()
            .await?
            .error_for_status()?
            .text()
            .await?;
        assert!(
            body.contains("post-clear disk-only request"),
            "{candidate}: {body}"
        );
    }
    assert_eq!(
        clear(&client, &app_url, &disk_only_cat["through"], true).await,
        204
    );
    assert!(store.list_files(DiskStream::Application)?.is_empty());
    // Update disk logs stayed untouched until cleared independently.
    let upd_url = format!("{base}/api/v1/system/logs/update");
    let upd_cat = get(&client, &upd_url).await;
    assert!(!upd_cat["files"].as_array().unwrap().is_empty());
    assert_eq!(
        clear(&client, &upd_url, &upd_cat["through"], true).await,
        204
    );
    assert!(store.list_files(DiskStream::Update)?.is_empty());
    Ok(())
}
