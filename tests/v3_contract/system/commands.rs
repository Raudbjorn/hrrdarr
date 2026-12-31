//! Two independent installed application clients share one native queue.
use super::*;
use hrrdarr::host::HostConfig;
use std::net::SocketAddr;

const REFRESH: [(&str, &str, &str, &str); 2] = [
    ("sonarr", "RefreshSeries", "seriesIds", "tv"),
    ("radarr", "RefreshMovie", "movieIds", "movies"),
];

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

async fn submit_refresh(
    client: &reqwest::Client,
    origin: &str,
    app: &str,
    body: &Value,
) -> Result<Value, Error> {
    let path = format!("/{app}/api/v3/command");
    let submitted = client
        .post(format!("{origin}{path}"))
        .header("content-type", "application/json")
        .body(json!({"name":body["name"],"priority":"high","body":body}).to_string())
        .send()
        .await?;
    assert_eq!(submitted.status(), 201);
    let location = submitted.headers()["location"].to_str()?.to_string();
    let started: Value = serde_json::from_slice(&submitted.bytes().await?)?;
    let id = started["id"].as_i64().unwrap();
    assert!(id > 0);
    assert_eq!(location, format!("{path}/{id}"));
    // Refresh priority is controller-selected even when the client requests high.
    assert_eq!(started["priority"], "normal");
    assert_eq!(started["status"], "queued");
    assert_eq!(started["result"], "unknown");
    assert_eq!(started["body"], *body);
    assert!(started["queued"].as_str().unwrap().ends_with('Z'));
    assert!(started.get("ended").is_none());
    Ok(started)
}

#[tokio::test]
async fn scoped_refresh_commands_survive_reopen_and_cancel_only_the_matching_target()
-> Result<(), Error> {
    let scratch =
        Sandbox(std::env::temp_dir().join(format!("v3-commands-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir(&scratch.0)?;
    let path = scratch.0.join("instance.db");
    let db = Arc::new(Database::open_local(&path).await?);
    let c = db.connect().await?;
    c.execute_batch(
        "
        INSERT INTO series(id,tvdb_id,title,path) VALUES(7,777,'TV','/tv/TV');
        INSERT INTO movie_metadata(id,tmdb_id,title) VALUES(81,777,'Film');
        INSERT INTO movies(id,metadata_id,path) VALUES(7,81,'/films/Film');",
    )
    .await?;
    let (origin, mut server) = installed(db).await?;
    let http = clients(&scratch.0, &origin).await?;
    let mut ids = Vec::new();
    for (index, (app, name, key, media)) in REFRESH.into_iter().enumerate() {
        let client = &http[index];
        let api = format!("{origin}/{app}/api/v3");
        let collection = format!("{api}/command");
        let foreign = &http[1 - index];
        let flat = json!({"name":name,key:[7]});
        for invalid in [
            // A name without titles refreshes the whole library (#336), so it is not malformed.
            // Distinct IDs now form a batch. Duplicate owners remain malformed.
            json!({"name":name,key:[7,7]}),
            json!({"name":name,key:[7],"priority":"unsupported"}),
            json!({"name":name,key:[7],"body":{key:[7]}}),
            json!({"name":name,"body":{"name":REFRESH[1-index].1,key:[7]}}),
            json!({"name":REFRESH[1-index].1,key:[7]}),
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
            json!({"name":name,key:[1234]}),
            409,
        )
        .await;
        // A missing second owner must roll back admission of the first.
        write(
            client.post(&collection),
            json!({"name":name,key:[7,8]}),
            409,
        )
        .await;
        assert!(
            c.query(
                "SELECT 1 FROM metadata_refresh_commands WHERE media_type=?",
                [media]
            )
            .await?
            .next()
            .await?
            .is_none()
        );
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
        let started = submit_refresh(client, &origin, app, &flat).await?;
        let id = started["id"].as_i64().unwrap();
        ids.push(id);
        let replay = if index == 0 {
            json!({"name":name,"seriesId":7})
        } else {
            flat
        };
        assert_eq!(write(client.post(&collection), replay, 201).await, started);
        assert_eq!(response(client, &collection, 200).await, json!([started]));
        assert_eq!(
            response(client, &format!("{collection}/{id}"), 200).await,
            started
        );
    }
    assert_ne!(ids[0], ids[1]);
    drop(c);
    server.0.abort();
    let _ = (&mut server.0).await;

    // Restart the real authenticated routers against a reopened DB with the
    // same clients. No scheduler runs, so the queue cannot race admission.
    let db = Arc::new(Database::open_local(&path).await?);
    let (next, _server) = installed(db.clone()).await?;
    for (index, (app, _, _, _)) in REFRESH.into_iter().enumerate() {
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
    for (index, (app, name, key, media)) in REFRESH.into_iter().enumerate() {
        let client = &http[index];
        let url = format!("{next}/{app}/api/v3/command");
        for (outcome, status, result) in [
            ("succeeded", "completed", "successful"),
            ("failed", "failed", "unsuccessful"),
        ] {
            let queued = write(client.post(&url), json!({"name":name,key:[7]}), 201).await;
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
async fn bulk_refresh_replays_and_cancels_as_one_scoped_command_after_reopen() -> Result<(), Error>
{
    let scratch = Sandbox(std::env::temp_dir().join(format!("v3-bulk-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir(&scratch.0)?;
    let path = scratch.0.join("instance.db");
    let db = Arc::new(Database::open_local(&path).await?);
    let c = db.connect().await?;
    c.execute_batch(
        "WITH RECURSIVE ids(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM ids WHERE i<200)
         INSERT INTO series(id,tvdb_id,title,path)
             SELECT i,i,'Series ' || i,'/tv/' || i FROM ids;
         INSERT INTO movie_metadata(id,tmdb_id,title) SELECT id+200,id,'Movie ' || id FROM series;
         INSERT INTO movies(id,metadata_id,path) SELECT id,id+200,'/movies/' || id FROM series;",
    )
    .await?;
    let (origin, mut server) = installed(db).await?;
    let http = clients(&scratch.0, &origin).await?;
    let mut batches = Vec::new();
    for (index, (app, name, key, media)) in REFRESH.into_iter().enumerate() {
        let client = &http[index];
        let url = format!("{origin}/{app}/api/v3/command");
        let foreign_key = REFRESH[1 - index].2;
        for invalid in [
            json!({"name":name,foreign_key:[9,7]}),
            json!({"name":name,key:[7,0]}),
            json!({"name":name,key:[7,-1]}),
            json!({"name":name,key:[7,"9"]}),
            json!({"name":name,key:(1..=201).collect::<Vec<_>>()}),
        ] {
            write(client.post(&url), invalid, 400).await;
        }
        let body = json!({"name":name,key:[9,7,11]});
        let queued = submit_refresh(client, &origin, app, &body).await?;
        assert_eq!(write(client.post(&url), body.clone(), 201).await, queued);
        // Reused local IDs must not replay work captured for a different catalog title.
        let (table, column, target) = if media == "tv" {
            ("series", "tvdb_id", 7)
        } else {
            ("movie_metadata", "tmdb_id", 207)
        };
        let change = format!("UPDATE {table} SET {column}=? WHERE id={target}");
        c.execute(&change, [999]).await?;
        write(client.post(&url), body, 409).await;
        c.execute(&change, [7]).await?;
        // Neither a singleton nor another batch can take over an active member.
        for overlap in [json!([7]), json!([8, 7])] {
            write(client.post(&url), json!({"name":name,key:overlap}), 409).await;
        }
        assert_eq!(response(client, &url, 200).await, json!([queued]));
        // Leave one completed member across the restart with two still queued.
        assert_eq!(c.execute(
            "UPDATE metadata_refresh_commands SET status='running',started_at=created_at,attempts=1
             WHERE media_type=? AND coalesce(series_id,movie_id)=9 AND status='queued'",
            [media],
        ).await?, 1);
        assert_eq!(
            c.execute(
                "UPDATE metadata_refresh_commands SET status='succeeded',completed_at=started_at
             WHERE media_type=? AND status='running'",
                [media],
            )
            .await?,
            1
        );
        batches.push(queued);
    }
    assert_ne!(batches[0]["id"], batches[1]["id"]);
    drop(c);
    server.0.abort();
    let _ = (&mut server.0).await;

    let db = Arc::new(Database::open_local(&path).await?);
    let c = db.connect().await?;
    let (next, _server) = installed(db).await?;
    for (index, (app, name, key, media)) in REFRESH.into_iter().enumerate() {
        let client = &http[index];
        let url = format!("{next}/{app}/api/v3/command");
        let wrong = format!("{url}/{}", batches[1 - index]["id"]);
        response(client, &wrong, 404).await;
        assert_eq!(client.delete(wrong).send().await?.status(), 404);
        let batch = &batches[index];
        let detail = format!("{url}/{}", batch["id"]);
        assert_eq!(c.execute(
            "UPDATE metadata_refresh_commands SET status='running',started_at=created_at,attempts=1
             WHERE media_type=? AND coalesce(series_id,movie_id)=7 AND status='queued'", [media],
        ).await?, 1);
        let active = response(client, &detail, 200).await;
        assert_eq!(active["status"], "started");
        assert_eq!(active["result"], "unknown");
        assert_eq!(active["body"], batch["body"]);
        assert_eq!(active["started"], batch["queued"]);
        assert!(active.get("ended").is_none());
        assert_eq!(
            write(client.post(&url), batch["body"].clone(), 201).await,
            active
        );
        assert_eq!(client.delete(&detail).send().await?.status(), 200);
        let cancelled = response(client, &detail, 200).await;
        assert_eq!(cancelled["status"], "cancelled");
        assert_eq!(cancelled["result"], "unknown");
        assert_eq!(cancelled["body"], batch["body"]);
        assert!(cancelled["ended"].is_string());
        assert_eq!(response(client, &url, 200).await, json!([cancelled]));
        let mut rows = c
            .query(
                "SELECT coalesce(series_id,movie_id),status FROM metadata_refresh_commands
             WHERE media_type=? ORDER BY 1",
                [media],
            )
            .await?;
        for (id, status) in [(7, "cancelled"), (9, "succeeded"), (11, "cancelled")] {
            let row = rows.next().await?.unwrap();
            assert_eq!(row.get::<i64>(0)?, id);
            assert_eq!(row.get::<String>(1)?, status);
        }
        assert!(rows.next().await?.is_none());
        drop(rows);
        // Native history prunes individual members. The public body stays whole until the last goes.
        assert_eq!(
            c.execute(
                "DELETE FROM metadata_refresh_commands WHERE media_type=? AND status='succeeded'",
                [media]
            )
            .await?,
            1
        );
        assert_eq!(response(client, &detail, 200).await, cancelled);

        // The maximum-size request is also a fresh command after cancellation.
        let all = json!({"name":name,key:(1..=200).collect::<Vec<_>>()});
        let queued = write(client.post(&url), all.clone(), 201).await;
        assert_ne!(queued["id"], batch["id"]);
        assert_eq!(queued["body"], all);
        assert_eq!(c.execute(
            "UPDATE metadata_refresh_commands SET status='running',started_at=created_at+1,attempts=1
             WHERE media_type=? AND status='queued'", [media],
        ).await?, 200);
        assert_eq!(
            c.execute(
                "UPDATE metadata_refresh_commands SET completed_at=started_at+1,
             status=CASE WHEN movie_id=7 THEN 'failed' ELSE 'succeeded' END,
             error_code=CASE WHEN movie_id=7 THEN 'target_changed' END
             WHERE media_type=? AND status='running'",
                [media],
            )
            .await?,
            200
        );
        let ended = response(client, &format!("{url}/{}", queued["id"]), 200).await;
        if media == "tv" {
            assert_eq!(ended["status"], "completed");
            assert_eq!(ended["result"], "successful");
        } else {
            assert_eq!(ended["status"], "failed");
            assert_eq!(ended["result"], "unsuccessful");
        }
        assert!(ended["started"].as_str().unwrap() < ended["ended"].as_str().unwrap());
        assert_eq!(response(client, &url, 200).await, json!([ended, cancelled]));
        let singleton = submit_refresh(client, &next, app, &json!({"name":name,key:[7]})).await?;
        write(client.post(&url), json!({"name":name,key:[8,7]}), 409).await;
        assert_eq!(
            response(client, &url, 200).await,
            json!([singleton, ended, cancelled])
        );
        assert_eq!(
            c.execute(
                "DELETE FROM metadata_refresh_commands WHERE media_type=? AND status='cancelled'",
                [media]
            )
            .await?,
            2
        );
        response(client, &detail, 404).await;
        assert_eq!(response(client, &url, 200).await, json!([singleton, ended]));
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
    // The native active cap exceeds the allocator's 1,000-ID batch. Use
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
    // Capacity bounds active work only. Retained history in either family
    // must not prevent listing, reading or cancelling older active work.
    c.execute("UPDATE metadata_refresh_commands SET status='cancelled',completed_at=1025 WHERE series_id>1",()).await?;
    for generation in 1..=3 {
        c.execute_batch(&format!(
            "INSERT INTO metadata_refresh_commands(id,name,media_type,series_id,external_id,next_attempt_at,created_at)
                 SELECT printf('0000000{generation}-0000-4000-8000-%012x',id),
                        'refresh_series','tv',id,tvdb_id,id,id FROM series WHERE id>1;
             UPDATE metadata_refresh_commands SET status='cancelled',completed_at=1026 WHERE series_id>1 AND status='queued';
             INSERT INTO rescan_commands(id,media_type,series_id,next_attempt_at,created_at)
                 SELECT printf('1000000{generation}-0000-4000-8000-%012x',id),'tv',id,id,id FROM series WHERE id>1;
             UPDATE rescan_commands SET status='cancelled',completed_at=1026 WHERE status='queued';"
        )).await?;
    }
    for name in ["RefreshSeries", "RescanSeries"] {
        for owner in [2, 3] {
            let queued = write(
                http[0].post(&url),
                json!({"name":name,"seriesId":owner}),
                201,
            )
            .await;
            let detail = format!("{url}/{}", queued["id"]);
            assert_eq!(response(&http[0], &detail, 200).await, queued);
            assert_eq!(http[0].delete(&detail).send().await?.status(), 200);
            assert_eq!(
                response(&http[0], &detail, 200).await["status"],
                "cancelled"
            );
        }
    }
    let active = format!("{url}/{}", rows[0]["id"]);
    let retained = response(&http[0], &url, 200).await;
    assert_eq!(retained.as_array().unwrap().len(), 2 * 2048);
    assert_eq!(retained[0], rows[0]);
    assert_eq!(http[0].delete(&active).send().await?.status(), 200);
    assert_eq!(
        response(&http[0], &active, 200).await["status"],
        "cancelled"
    );
    Ok(())
}

#[tokio::test]
async fn bulk_refresh_settles_through_the_native_worker_on_both_mounts() -> Result<(), Error> {
    use hrrdarr::{commands, metadata::MetadataClient, providers};
    let scratch = Sandbox(std::env::temp_dir().join(format!("v3-worker-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir(&scratch.0)?;
    let db = Arc::new(Database::open_local(scratch.0.join("instance.db")).await?);
    let c = db.connect().await?;
    c.execute_batch(
        "INSERT INTO series(id,tvdb_id,title,path) VALUES(1,101,'A','/tv/A'),(2,102,'B','/tv/B');
         INSERT INTO library_settings(media_type,series_id,monitor_new_items) VALUES('tv',1,'all'),('tv',2,'none');
         INSERT INTO movie_metadata(id,tmdb_id,title) VALUES(1,101,'A'),(2,102,'B');
         INSERT INTO movies(id,metadata_id,path) VALUES(1,1,'/movies/A'),(2,2,'/movies/B');",
    )
    .await?;
    let (origin, _server) = installed(db.clone()).await?;
    let http = clients(&scratch.0, &origin).await?;
    let peer = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}/", peer.local_addr()?);
    let catalog = Router::new().fallback(|uri: axum::http::Uri| async move {
        let id = uri
            .path()
            .rsplit('/')
            .next()
            .unwrap()
            .parse::<i64>()
            .unwrap();
        axum::Json(if uri.path().starts_with("/shows/") {
            json!({"tvdbId":id,"title":format!("Series {id}"),"firstAired":"2020-01-01",
            "status":"continuing","seasons":[{"seasonNumber":1}],"episodes":[{"tvdbId":id+1000,
            "seasonNumber":1,"episodeNumber":1,"title":"Pilot","airDate":"2020-01-01"}]})
        } else {
            json!({"tmdbId":id,"title":format!("Film {id}"),"year":2020})
        })
    });
    let _peer = Listener(tokio::spawn(async move {
        axum::serve(peer, catalog).await.unwrap()
    }));
    let (_, client) = providers::router_with_refresh(db.clone(), None);
    let worker = commands::start_driven_with_metadata(
        db,
        client,
        Arc::new(MetadataClient::with_origins(&url, &url).unwrap()),
    )
    .await
    .unwrap();
    // Keep unrelated periodic work out of the driven worker turns.
    c.execute_batch("UPDATE backup_settings SET next_backup_at=unixepoch()+86400;
        UPDATE health_lifecycle SET grace_due_at=unixepoch()+86400,next_scheduled_at=unixepoch()+86400;
        UPDATE health_checks SET due_at=unixepoch()+86400 WHERE due_at IS NOT NULL;").await?;
    for (index, (app, name, key, _)) in REFRESH.into_iter().enumerate() {
        let client = &http[index];
        let queued = submit_refresh(client, &origin, app, &json!({"name":name,key:[1,2]})).await?;
        let detail = format!("{origin}/{app}/api/v3/command/{}", queued["id"]);
        // Each refresh queues a normal-priority rescan. Both mounts share the
        // worker, so those scans may run before either member of this batch.
        let mut started = false;
        let mut done = response(client, &detail, 200).await;
        assert_eq!(done["status"], "queued");
        for _ in 0..6 {
            assert!(worker.step().await.unwrap());
            done = response(client, &detail, 200).await;
            match done["status"].as_str() {
                Some("queued") if !started => continue,
                Some("started") => started = true,
                _ => break,
            }
        }
        assert!(started, "{done}");
        assert_eq!(done["result"], "successful", "{done}");
        assert_eq!(done["body"], queued["body"]);
        assert!(done["started"].is_string() && done["ended"].is_string());
    }
    for (table, title) in [("series", "Series"), ("movie_metadata", "Film")] {
        let mut rows = c
            .query(&format!("SELECT title FROM {table} ORDER BY id"), ())
            .await?;
        for id in [101, 102] {
            assert_eq!(
                rows.next().await?.unwrap().get::<String>(0)?,
                format!("{title} {id}")
            );
        }
    }
    Ok(())
}
