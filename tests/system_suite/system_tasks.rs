//! Real session, worker-free queue so cancellation and stale writes are deterministic.
use super::operator::*;
use hrrdarr::{
    commands,
    db::{Database, Error},
    host::HostConfig,
};
use reqwest::Client;
use serde_json::{Value, json};
use std::sync::Arc;
use uuid::Uuid;

async fn submit(client: &Client, url: &str, body: &Value, expected: u16) -> Value {
    let response = client
        .post(url)
        .header("content-type", "application/json")
        .body(body.to_string())
        .send()
        .await
        .unwrap();
    let status = response.status().as_u16();
    let text = response.text().await.unwrap();
    assert_eq!(status, expected, "{url} {text}");
    if expected < 300 {
        serde_json::from_str(&text).unwrap()
    } else {
        Value::Null
    }
}

#[tokio::test]
async fn scheduled_runs_bind_target_revision_and_identity_across_reconnects() -> Result<(), Error> {
    let tmp = Temp(std::env::temp_dir().join(format!("system-tasks-{}", Uuid::new_v4())));
    std::fs::create_dir(&tmp.0)?;
    let path = tmp.0.join("instance.db");
    let db = Arc::new(Database::open_local(&path).await?);
    let c = db.connect().await?;
    let (client, indexer, rss, list, scene, movie_rss) = (
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
    );
    c.execute_batch(&format!("
    INSERT INTO series(id,tvdb_id,title,path) VALUES(7,77,'Harbor','/fixtures/tv');
    INSERT INTO library_settings(media_type,series_id,use_scene_numbering) VALUES('tv',7,1);
    INSERT OR REPLACE INTO scene_refresh_schedules(series_id,tvdb_id,revision,next_run_at) VALUES(7,77,'{scene}',4102444800);
    INSERT INTO providers(id,implementation,name,enabled,priority,revision,settings_version,endpoint)
      VALUES('{indexer}','torznab','Indexer',1,1,1,1,'http://127.0.0.1:1/private-indexer'),
            ('{client}','qbittorrent','Client',1,1,1,1,'http://127.0.0.1:1/private-client');
    INSERT INTO provider_scopes(provider_id,implementation,media_type,categories,anime_categories,anime_standard_format_search,remove_year)
      VALUES('{indexer}','torznab','tv','[5000]','[]',0,NULL),('{indexer}','torznab','movies','[2000]','[]',NULL,0);
    INSERT INTO provider_scopes(provider_id,implementation,media_type,category,recent_priority,older_priority,initial_state,content_layout,sequential_order,first_last_first,add_tags)
      VALUES('{client}','qbittorrent','tv','tv',0,1,'started','default',0,0,0),
            ('{client}','qbittorrent','movies','movies',0,1,'started','default',0,0,0);
    INSERT INTO download_refresh_schedules(provider_id,media_type,provider_revision,enabled,interval_seconds,next_run_at,intent,requested_enabled)
      VALUES('{client}','tv',1,1,60,4102444800,'explicit',1),('{client}','movies',1,1,120,4102444800,'explicit',1);
    INSERT INTO rss_schedules(id,media_type,indexer_id,indexer_revision,client_id,client_revision,interval_seconds,enabled,next_run_at,created_at)
      VALUES('{rss}','tv','{indexer}',1,'{client}',1,600,1,4102444800,1),
            ('{movie_rss}','movies','{indexer}',1,'{client}',1,900,1,4102444800,1);
    INSERT INTO import_lists(id,media_type,name,implementation,minimum_availability,settings_json,created_at,updated_at)
      VALUES('{list}','movies','Films','tmdb','released','{{}}',1,1);
    UPDATE recycle_bin_settings SET path='/fixtures/recycle-'||media_type,cleanup_days=5,next_cleanup_at=4102444800;
    UPDATE backup_settings SET next_backup_at=4102444800;
    ")).await?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let bound = listener.local_addr()?;
    let base = format!("http://{bound}");
    let app = HostConfig::from_values(None, None)?
        .for_installed_ui()
        .apply_with_identity(commands::router(db.clone()), bound, db.clone())
        .await?;
    let _server = Server(tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await
        .unwrap();
    }));
    let op = operator(&base, &path).await?;
    let native = keyed(&op, &base, "native").await?;
    let root = format!("{base}/api/v1/system/tasks");
    let tasks = get(&op, &root).await;
    assert!(!tasks.to_string().contains("private-"));
    let first = get(&op, &format!("{root}?limit=1")).await;
    assert_eq!(first["total"], tasks["total"]);
    assert_eq!(first["items"].as_array().unwrap().len(), 1);
    let empty = get(&op, &format!("{root}?offset=500")).await;
    assert_eq!(empty["total"], tasks["total"]);
    assert_eq!(empty["items"], json!([]));
    for query in ["limit=0", "offset=-1", "limit=101", "unexpected=1"] {
        assert_eq!(
            op.get(format!("{root}?{query}")).send().await?.status(),
            400
        );
    }
    // Each domain shares the five infrastructure jobs and its configured backup.
    // system_updates.rs exercises the twelfth declaration with a signed local source.
    let mut old_backup = None;
    for (key, interval) in [
        ("metadata-tv", 43200),
        ("metadata-movies", 86400),
        ("health", 21600),
        ("housekeeping", 86400),
        ("trim-commands", 300),
        ("clear-cache", 300),
        ("scene-7", 10800),
        ("collections", 86400),
        ("recycle-tv", 86400),
        ("recycle-movies", 86400),
        ("backup", 7 * 86400),
        (&format!("downloads-tv-{client}"), 60),
        (&format!("downloads-movies-{client}"), 120),
        (&format!("rss-{rss}"), 600),
        (&format!("rss-{movie_rss}"), 900),
        (&format!("list-{list}"), 0),
        ("lists", 300),
    ] {
        let url = format!("{root}/{key}");
        let task = get(&op, &url).await;
        assert_eq!(task["key"], key);
        if interval > 0 {
            assert_eq!(task["interval_seconds"], interval, "{key}");
        } else {
            assert!(task["interval_seconds"].as_i64().unwrap() > 0);
        }
        let body = json!({"revision":task["revision"]});
        let start = format!("{url}/run");
        submit(&native, &start, &body, 403).await;
        submit(&op, &start, &json!({"revision":"stale"}), 409).await;
        let run = submit(&op, &start, &body, 202).await;
        submit(&op, &start, &body, 409).await;
        let id = run["id"].as_str().unwrap();
        let receipt = format!("{url}/runs/{id}");
        assert_eq!(get(&op, &receipt).await, run);
        assert_eq!(get(&op, &url).await["command"], run);
        let other = if key.starts_with("downloads-tv") {
            format!("downloads-movies-{client}")
        } else if key == "metadata-tv" {
            "metadata-movies".into()
        } else {
            "metadata-tv".into()
        };
        submit(
            &op,
            &format!("{root}/{other}/runs/{id}/cancel"),
            &json!({}),
            404,
        )
        .await;
        let stop = format!("{receipt}/cancel");
        submit(&native, &stop, &json!({}), 403).await;
        if key.starts_with("list-") || key == "lists" {
            assert_eq!(run["priority"], "high");
            if key == "lists" {
                assert_eq!(run["progress"], 100);
                assert_eq!(run["status"], "succeeded");
                assert_eq!(
                    get(&op, &url).await["next_run_at"].as_i64().unwrap(),
                    run["completed_at"].as_i64().unwrap() + 300
                );
            } else {
                assert!(get(&op, &format!("{root}/lists")).await["next_run_at"].is_null());
            }
            assert_eq!(run["cancellable"], false);
            submit(&op, &stop, &json!({}), 409).await;
            continue;
        }
        assert_eq!(run["cancellable"], true, "{key}");
        let cancelled = submit(&op, &stop, &json!({}), 200).await;
        assert_eq!(cancelled["status"], "cancelled");
        assert_eq!(cancelled["id"], id);
        assert_eq!(get(&op, &receipt).await, cancelled);
        if key == "backup" {
            old_backup = Some((receipt, cancelled));
        }
        // A pre-start cancellation must not count as a completed scheduled pass.
        if !key.starts_with("metadata-") {
            assert_eq!(
                get(&op, &url).await["next_run_at"],
                task["next_run_at"],
                "{key}"
            );
        }
    }

    // Settle manual receipts under a controlled clock. A settings edit during the
    // movie poll wins over the old command. Its sibling still advances independently.
    for key in [
        &format!("downloads-tv-{client}"),
        &format!("downloads-movies-{client}"),
        &format!("rss-{rss}"),
        &format!("rss-{movie_rss}"),
        "recycle-tv",
    ] {
        let url = format!("{root}/{key}");
        let task = get(&op, &url).await;
        submit(
            &op,
            &format!("{url}/run"),
            &json!({"revision":task["revision"]}),
            202,
        )
        .await;
    }
    c.execute_batch("UPDATE commands SET status='running',started_at=100,attempts=1 WHERE status='queued';
        UPDATE rss_commands SET status='running',started_at=100,attempts=1 WHERE status='queued';
        UPDATE recycle_bin_cleanup_commands SET status='running',started_at=100,attempts=1 WHERE status='queued';
        UPDATE download_refresh_schedules SET revision=revision+1,next_run_at=12345 WHERE media_type='movies';
        UPDATE rss_schedules SET enabled=0,revision=revision+1 WHERE media_type='movies';
        UPDATE commands SET status='succeeded',completed_at=115 WHERE status='running';
        UPDATE rss_commands SET status='failed',completed_at=115,error_code='refresh_failed' WHERE status='running';
        UPDATE recycle_bin_cleanup_commands SET status='failed',completed_at=115,error_code='interrupted' WHERE status='running';").await?;
    for (key, due) in [
        (&format!("downloads-tv-{client}")[..], 175i64),
        (&format!("downloads-movies-{client}"), 12345),
        (&format!("rss-{rss}"), 715),
        ("recycle-tv", 86515),
        ("recycle-movies", 4102444800),
    ] {
        assert_eq!(
            get(&op, &format!("{root}/{key}")).await["next_run_at"],
            due,
            "{key}"
        );
    }
    assert_eq!(
        op.get(format!("{root}/rss-{movie_rss}"))
            .send()
            .await?
            .status(),
        404
    );
    assert_eq!(
        c.query("SELECT count(*) FROM schedule_bindings", ())
            .await?
            .next()
            .await?
            .unwrap()
            .get::<i64>(0)?,
        0
    );
    let latest = get(&op, &format!("{root}/backup")).await;
    let fresh = submit(
        &op,
        &format!("{root}/backup/run"),
        &json!({"revision":latest["revision"]}),
        202,
    )
    .await;
    let (url, earlier) = old_backup.unwrap();
    assert_ne!(fresh["id"], earlier["id"]);
    assert_eq!(get(&op, &url).await, earlier);
    assert_eq!(get(&op, &format!("{root}/backup")).await["command"], fresh);

    // Preserve a pre-upgrade tracking link without allowing it to cancel the new owner's job.
    let legacy = Uuid::new_v4();
    c.execute(
        "INSERT INTO system_task_passes(id,task,status,created_at,legacy)
        VALUES(?,'trim-commands','queued',1,1)",
        [legacy.to_string()],
    )
    .await?;
    let alias = format!("{root}/housekeeping/runs/{legacy}");
    assert_eq!(get(&op, &alias).await["cancellable"], false);
    submit(&op, &format!("{alias}/cancel"), &json!({}), 409).await;
    let cancelled = submit(
        &op,
        &format!("{root}/trim-commands/runs/{legacy}/cancel"),
        &json!({}),
        200,
    )
    .await;
    assert_eq!(get(&op, &alias).await, cancelled);
    // A long TV pass can finish after a full window of quicker passes.
    let metadata = format!("{root}/metadata-tv");
    let schedule = get(&op, &metadata).await;
    let active = submit(
        &op,
        &format!("{metadata}/run"),
        &json!({"revision":schedule["revision"]}),
        202,
    )
    .await;
    c.execute_batch(
        "WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<1024)
        INSERT INTO system_task_passes(id,task,status,created_at,completed_at)
        SELECT printf('00000000-0000-4000-8000-%012d',i),'housekeeping','succeeded',1,2 FROM n;
        UPDATE library_refresh_schedules SET run_id=NULL,upper_id=NULL,completed_at=unixepoch(),
        last_result='succeeded',refreshed=10 WHERE media_type='tv';",
    )
    .await?;
    let finished = get(
        &op,
        &format!("{metadata}/runs/{}", active["id"].as_str().unwrap()),
    )
    .await;
    assert_eq!(finished["status"], "succeeded");
    assert_eq!(finished["detail"], "10 refreshed, 0 failed, 0 skipped");
    let count = c
        .query(
            "SELECT count(*) FROM system_task_passes WHERE completed_at IS NOT NULL",
            (),
        )
        .await?
        .next()
        .await?
        .unwrap()
        .get::<i64>(0)?;
    assert_eq!(count, 1024);

    // A clock correction can put a cancelled command outside health retention immediately.
    let mut history = String::new();
    for _ in 0..128 {
        history.push_str(&format!("INSERT INTO health_commands(id,next_attempt_at,created_at,epoch)
            SELECT '{}',4102444800,4102444800,epoch FROM health_lifecycle;
            UPDATE health_commands SET status='cancelled',completed_at=4102444800 WHERE status='queued';",
            Uuid::new_v4()));
    }
    c.execute_batch(&history).await?;
    let url = format!("{root}/health");
    let task = get(&op, &url).await;
    let run = submit(
        &op,
        &format!("{url}/run"),
        &json!({"revision":task["revision"]}),
        202,
    )
    .await;
    let receipt = format!("{url}/runs/{}", run["id"].as_str().unwrap());
    let cancelled = submit(&op, &format!("{receipt}/cancel"), &json!({}), 200).await;
    assert_eq!(cancelled["status"], "cancelled");
    assert_eq!(cancelled["id"], run["id"]);
    assert_eq!(cancelled["cancellable"], false);
    assert!(cancelled["completed_at"].is_number());
    assert_eq!(op.get(&receipt).send().await?.status(), 404);
    assert_eq!(get(&op, &url).await["can_run"], true);
    Ok(())
}
