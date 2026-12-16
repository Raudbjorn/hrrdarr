//! Two independent installed application clients share one native queue.
use super::*;
use hrrdarr::host::HostConfig;
use std::net::SocketAddr;

pub(super) async fn installed(db: Arc<Database>) -> Result<(String, Listener), Error> {
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let addr = socket.local_addr()?;
    let app = HostConfig::from_values(None, None)
        .unwrap()
        .for_installed_ui()
        .apply_with_identity(
            hrrdarr::commands::router(db.clone()).merge(hrrdarr::backup::router(db.clone())),
            addr,
            db,
        )
        .await?;
    Ok((
        format!("http://{addr}"),
        Listener(tokio::spawn(async move {
            axum::serve(
                socket,
                app.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .await
            .unwrap()
        })),
    ))
}

pub(super) async fn clients(
    root: &std::path::Path,
    origin: &str,
) -> Result<Vec<reqwest::Client>, Error> {
    Ok(
        clients_with_operator(root, origin, &uuid::Uuid::new_v4().to_string())
            .await?
            .0,
    )
}

pub(super) async fn clients_with_operator(
    root: &std::path::Path,
    origin: &str,
    password: &str,
) -> Result<(Vec<reqwest::Client>, reqwest::header::HeaderMap), Error> {
    let http = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(20))
        .build()?;
    let setup = http
        .post(format!("{origin}/api/v1/auth/setup"))
        .header("origin", origin)
        .header("content-type", "application/json")
        .body(
            json!({"username":"fixture","password":password,
            "setup_token":std::fs::read_to_string(root.join("instance.db.setup"))?.trim()})
            .to_string(),
        )
        .send()
        .await?
        .error_for_status()?;
    let operator = operator_headers(origin, setup).await?;
    let mut clients = Vec::new();
    for app in ["sonarr", "radarr"] {
        let issued = http
            .post(format!("{origin}/api/v1/auth/keys/{app}/rotate"))
            .headers(operator.clone())
            .header("content-type", "application/json")
            .body(json!({"expected_revision":0}).to_string())
            .send()
            .await?
            .error_for_status()?;
        let grant: Value = serde_json::from_slice(&issued.bytes().await?)?;
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert("x-api-key", grant["key"].as_str().unwrap().parse()?);
        clients.push(
            reqwest::Client::builder()
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .default_headers(headers)
                .timeout(Duration::from_secs(20))
                .build()?,
        );
    }
    Ok((clients, operator))
}

pub(super) async fn operator_headers(
    origin: &str,
    setup: reqwest::Response,
) -> Result<reqwest::header::HeaderMap, Error> {
    let cookie = setup.headers()["set-cookie"]
        .to_str()?
        .split(';')
        .next()
        .unwrap()
        .to_owned();
    let auth: Value = serde_json::from_slice(&setup.bytes().await?)?;
    let mut operator = reqwest::header::HeaderMap::new();
    operator.insert("origin", origin.parse()?);
    operator.insert("cookie", cookie.parse()?);
    operator.insert(
        "x-csrf-token",
        auth["csrf_token"].as_str().unwrap().parse()?,
    );
    Ok(operator)
}

#[tokio::test]
async fn scoped_refresh_commands_survive_reopen_and_cancel_only_the_matching_target()
-> Result<(), Error> {
    let scratch =
        Sandbox(std::env::temp_dir().join(format!("v3-commands-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir(&scratch.0)?;
    let path = scratch.0.join("instance.db");
    let db = Arc::new(Database::open_local(&path).await?);
    db.connect()
        .await?
        .execute_batch(
            "
        INSERT INTO series(id,tvdb_id,title,path) VALUES(7,777,'TV','/tv/TV');
        INSERT INTO movie_metadata(id,tmdb_id,title) VALUES(81,777,'Film');
        INSERT INTO movies(id,metadata_id,path) VALUES(7,81,'/films/Film');",
        )
        .await?;
    let (origin, mut server) = installed(db).await?;
    let http = clients(&scratch.0, &origin).await?;
    let mut ids = Vec::new();
    let applications = [
        ("sonarr", "RefreshSeries", "seriesIds"),
        ("radarr", "RefreshMovie", "movieIds"),
    ];
    for (index, (app, name, key)) in applications.iter().enumerate() {
        let client = &http[index];
        let api = format!("{origin}/{app}/api/v3");
        let collection = format!("{api}/command");
        let foreign = &http[1 - index];
        let flat = json!({"name":name,*key:[7]});
        for invalid in [
            json!({"name":name}),
            json!({"name":name,*key:[7,8]}),
            json!({"name":name,*key:[7],"priority":"unsupported"}),
            json!({"name":name,*key:[7],"body":{*key:[7]}}),
            json!({"name":name,"body":{"name":applications[1-index].1,*key:[7]}}),
            json!({"name":applications[1-index].1,*key:[7]}),
        ] {
            write(client.post(&collection), invalid, 400).await;
        }
        assert_eq!(
            foreign
                .get(format!("{api}/config/host"))
                .send()
                .await?
                .status(),
            401
        );
        assert_eq!(
            foreign
                .post(&collection)
                .header("content-type", "application/json")
                .body(flat.to_string())
                .send()
                .await?
                .status(),
            401
        );
        write(
            client.post(&collection),
            json!({"name":name,*key:[1234]}),
            409,
        )
        .await;
        assert_eq!(response(client, &collection, 200).await, json!([]));
        let graph = client
            .get(format!("{api}/system/routes"))
            .send()
            .await?
            .text()
            .await?;
        for method in ["GET", "POST"] {
            assert!(graph.contains(&format!("{method} /{app}/api/v3/command")));
        }
        assert!(graph.contains(&format!("DELETE /{app}/api/v3/command/{{id}}")));
        let submitted = client
            .post(&collection)
            .header("content-type", "application/json")
            .body(json!({"name":name,"priority":"high","body":flat}).to_string())
            .send()
            .await?;
        assert_eq!(submitted.status(), 201);
        let location = submitted.headers()["location"].to_str()?.to_string();
        let started: Value = serde_json::from_slice(&submitted.bytes().await?)?;
        let id = started["id"].as_i64().unwrap();
        assert!(id > 0);
        ids.push(id);
        assert_eq!(location, format!("/{app}/api/v3/command/{id}"));
        // Refresh priority is controller-selected even when the client requests high.
        assert_eq!(started["priority"], "normal");
        assert_eq!(started["status"], "queued");
        assert_eq!(started["result"], "unknown");
        assert_eq!(started["body"], flat);
        assert!(started["queued"].as_str().unwrap().ends_with('Z'));
        assert!(started.get("ended").is_none());
        let replay = if index == 0 {
            json!({"name":name,"seriesId":7})
        } else {
            flat
        };
        assert_eq!(write(client.post(&collection), replay, 201).await, started);
        assert_eq!(response(client, &collection, 200).await, json!([started]));
        assert_eq!(
            response(client, &format!("{origin}{location}"), 200).await,
            started
        );
    }
    assert_ne!(ids[0], ids[1]);
    server.0.abort();
    let _ = (&mut server.0).await;

    // Restart the real authenticated routers against a reopened DB with the
    // same clients. No scheduler runs, so the queue cannot race admission.
    let db = Arc::new(Database::open_local(&path).await?);
    let (next, _server) = installed(db.clone()).await?;
    for (index, (app, _, _)) in applications.iter().enumerate() {
        let client = &http[index];
        let root = format!("{next}/{app}/api/v3/command");
        let wrong = format!("{root}/{}", ids[1 - index]);
        response(client, &wrong, 404).await;
        assert_eq!(client.delete(wrong).send().await?.status(), 404);
        let detail = format!("{root}/{}", ids[index]);
        assert_eq!(response(client, &detail, 200).await["status"], "queued");
        assert_eq!(client.delete(&detail).send().await?.status(), 200);
        let cancelled = response(client, &detail, 200).await;
        assert_eq!(cancelled["status"], "cancelled");
        assert_eq!(cancelled["result"], "unknown");
        assert!(cancelled["ended"].is_string());
    }
    let c = db.connect().await?;
    let mut statuses = c
        .query(
            "SELECT media_type,status FROM metadata_refresh_commands ORDER BY media_type",
            (),
        )
        .await?;
    for domain in ["movies", "tv"] {
        let row = statuses.next().await?.unwrap();
        assert_eq!(row.get::<String>(0)?, domain);
        assert_eq!(row.get::<String>(1)?, "cancelled");
    }
    assert!(statuses.next().await?.is_none());
    drop(statuses);

    // Drive valid native transitions in the fixture. The independent
    // metadata_commands tests exercise the actual worker and mock providers.
    for (index, (app, name, key)) in applications.iter().enumerate() {
        let client = &http[index];
        let url = format!("{next}/{app}/api/v3/command");
        let media = if index == 0 { "tv" } else { "movies" };
        for (outcome, status, result) in [
            ("succeeded", "completed", "successful"),
            ("failed", "failed", "unsuccessful"),
        ] {
            let queued = write(client.post(&url), json!({"name":name,*key:[7]}), 201).await;
            assert_eq!(queued["priority"], "normal");
            let detail = format!("{url}/{}", queued["id"]);
            assert_eq!(c.execute(
                "UPDATE metadata_refresh_commands SET status='running',started_at=created_at+1,attempts=1 WHERE media_type=? AND status='queued'",
                [media],
            ).await?, 1);
            let running = response(client, &detail, 200).await;
            assert_eq!(running["status"], "started");
            assert_eq!(running["result"], "unknown");
            assert!(running["started"].is_string());
            assert!(running.get("ended").is_none());
            assert_eq!(c.execute(
                "UPDATE metadata_refresh_commands SET status=?1,completed_at=started_at+1,error_code=CASE WHEN ?1='failed' THEN 'target_changed' END WHERE media_type=?2 AND status='running'",
                [outcome, media],
            ).await?, 1);
            let ended = response(client, &detail, 200).await;
            assert_eq!(ended["status"], status);
            assert_eq!(ended["result"], result);
            assert_eq!(ended["started"], running["started"]);
            assert!(ended["ended"].is_string());
            if outcome == "failed" {
                assert_eq!(ended["message"], "target_changed");
            }
        }
        let history = response(client, &url, 200).await;
        assert_eq!(history.as_array().unwrap().len(), 3);
        assert_eq!(history[0]["status"], "completed");
        assert_eq!(history[1]["status"], "failed");
        assert_eq!(history[2]["status"], "cancelled");
        assert!(
            history
                .as_array()
                .unwrap()
                .iter()
                .any(|row| row["id"] == ids[index] && row["status"] == "cancelled")
        );
    }
    Ok(())
}

#[tokio::test]
async fn refresh_history_at_native_capacity_includes_every_wire_id() -> Result<(), Error> {
    let scratch =
        Sandbox(std::env::temp_dir().join(format!("v3-history-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir(&scratch.0)?;
    let db = Arc::new(Database::open_local(scratch.0.join("instance.db")).await?);
    let c = db.connect().await?;
    // The native history cap exceeds the allocator's 1,000-ID batch. Use
    // distinct series so all 1,024 queued records are valid simultaneously.
    c.execute_batch(
        "WITH RECURSIVE ids(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM ids WHERE i<1024)
         INSERT INTO series(id,tvdb_id,title,path)
             SELECT i,i,'Series ' || i,'/tv/Series ' || i FROM ids;
         INSERT INTO metadata_refresh_commands
             (id,name,media_type,series_id,external_id,next_attempt_at,created_at,priority)
             SELECT printf('00000000-0000-4000-8000-%012x',id),
                    'refresh_series','tv',id,tvdb_id,id,id,(id=1) FROM series;",
    )
    .await?;
    let (origin, _server) = installed(db).await?;
    let http = clients(&scratch.0, &origin).await?;
    let url = format!("{origin}/sonarr/api/v3/command");
    let history = response(&http[0], &url, 200).await;
    let rows = history.as_array().unwrap();
    assert_eq!(rows.len(), 1024);
    let mut ids = std::collections::HashSet::new();
    // The oldest record was queued by the native API at high priority.
    assert_eq!(rows[0]["priority"], "high");
    for (row, target) in rows.iter().zip(std::iter::once(1).chain((2..=1024).rev())) {
        assert!(ids.insert(row["id"].as_i64().unwrap()));
        assert_eq!(row["body"]["seriesIds"], json!([target]));
    }
    let last = rows.last().unwrap();
    assert_eq!(
        response(&http[0], &format!("{url}/{}", last["id"]), 200).await,
        *last
    );
    assert_eq!(
        response(&http[1], &format!("{origin}/radarr/api/v3/command"), 200).await,
        json!([])
    );
    Ok(())
}
