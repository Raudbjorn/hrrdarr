//! Real installed-host admission, typed receipts and recovery of a future
//! stored command. No provider is configured and no application timer sleeps.
use super::operator::*;
use hrrdarr::{
    commands,
    db::{Database, Error},
    host::HostConfig,
    providers,
};
use reqwest::Client;
use serde_json::{Value, json};
use std::{path::Path, sync::Arc};
use uuid::Uuid;

async fn serve(db: &Arc<Database>, path: &Path) -> Result<(Server, String, Client), Error> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let bound = listener.local_addr()?;
    let base = format!("http://{bound}");
    let app = HostConfig::from_values(None, None)?
        .for_installed_ui()
        .apply_with_identity(commands::router(db.clone()), bound, db.clone())
        .await?;
    let server = Server(tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await
        .unwrap();
    }));
    let op = operator(&base, path).await?;
    Ok((server, base, op))
}

async fn submit(client: &Client, url: &str, body: Value, expected: u16) -> Result<Value, Error> {
    let response = client
        .post(url)
        .header("content-type", "application/json")
        .body(body.to_string())
        .send()
        .await?;
    assert_eq!(response.status(), expected, "{url}");
    Ok(serde_json::from_slice(&response.bytes().await?)?)
}

#[tokio::test]
async fn operator_timer_admission_cancellation_and_unknown_stored_names() -> Result<(), Error> {
    let tmp = Temp(std::env::temp_dir().join(format!("system-diagnostic-{}", Uuid::new_v4())));
    std::fs::create_dir(&tmp.0)?;
    let path = tmp.0.join("instance.db");
    let db = Arc::new(Database::open_local(&path).await?);
    let c = db.connect().await?;
    let (_server, base, op) = serve(&db, &path).await?;
    let key = keyed(&op, &base, "native").await?;
    let url = format!("{base}/api/v1/system/tasks/diagnostic");
    let start = format!("{url}/run");
    let task = get(&op, &url).await;
    assert_eq!(task["interval_seconds"], 0);
    assert!(task["next_run_at"].is_null());
    assert!(task["media_type"].is_null());
    assert!(task["command"].is_null());
    let body = json!({"revision":task["revision"]});
    submit(&key, &start, body.clone(), 403).await?;
    for extra in [
        json!({"duration":-1}),
        json!({"duration":500000}),
        json!({"name":"backup"}),
    ] {
        let mut invalid = body.clone();
        invalid
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        submit(&op, &start, invalid, 400).await?;
    }
    let queued = submit(&op, &start, body.clone(), 202).await?;
    assert_eq!(queued["status"], "queued");
    assert_eq!(queued["priority"], "high");
    assert_eq!(queued["progress"], 0);
    assert_eq!(queued["cancellable"], true);
    let receipt = format!("{url}/runs/{}", queued["id"].as_str().unwrap());
    let cancel = format!("{receipt}/cancel");
    submit(&op, &start, body.clone(), 409).await?;
    submit(&key, &cancel, json!({}), 403).await?;
    let cancelled = submit(&op, &cancel, json!({}), 200).await?;
    assert_eq!(cancelled["status"], "cancelled");
    assert_eq!(cancelled["progress"], 0);
    assert_eq!(cancelled["cancellable"], false);
    submit(&op, &cancel, json!({}), 409).await?;
    submit(&op, &start, body, 409).await?;

    // Newer versions may have left previously recognized work on disk.
    // Neither a queued nor interrupted unknown job may enter a known handler.
    for interrupted in [false, true] {
        let id = Uuid::new_v4().to_string();
        c.execute(
            "INSERT INTO diagnostic_commands(id,name,priority,created_at)
            VALUES(?,'private-command-name',1,100)",
            [id.clone()],
        )
        .await?;
        if interrupted {
            c.execute("UPDATE diagnostic_commands SET status='running',started_at=101,due_at=105,progress=25 WHERE id=?",
                [id.clone()]).await?;
        }
        let (_, client) = providers::router_with_refresh(db.clone(), None);
        let driver = commands::start_driven(db.clone(), client).await?;
        let skipped = get(&op, &format!("{url}/runs/{id}")).await;
        assert_eq!(skipped["status"], "failed");
        assert_eq!(skipped["cancellable"], false);
        assert!(skipped["detail"].as_str().unwrap().contains("skipped"));
        assert!(!skipped.to_string().contains("private-command-name"));
        assert!(skipped["progress"].is_null());
        assert_eq!(skipped["started_at"].is_number(), interrupted);
        assert!(skipped["completed_at"].is_number());
        drop(driver);
    }
    assert_eq!(get(&op, &receipt).await, cancelled);
    let fresh = get(&op, &url).await;
    assert_eq!(fresh["can_run"], true);
    let known = submit(&op, &start, json!({"revision":fresh["revision"]}), 202).await?;
    let (_, client) = providers::router_with_refresh(db.clone(), None);
    let driver = commands::start_driven(db.clone(), client).await?;
    c.execute_batch(
        "UPDATE backup_settings SET next_backup_at=4102444800;
         UPDATE health_lifecycle SET grace_due_at=4102444800,next_scheduled_at=4102444800;
         UPDATE health_checks SET due_at=4102444800 WHERE due_at IS NOT NULL;",
    )
    .await?;
    assert!(driver.step().await.unwrap());
    let running = get(&op, &url).await;
    assert_eq!(running["command"]["id"], known["id"]);
    assert_eq!(running["command"]["status"], "running");
    let cancel = format!("{url}/runs/{}/cancel", known["id"].as_str().unwrap());
    let stopped = submit(&op, &cancel, json!({}), 200).await?;
    assert_eq!(stopped["status"], "cancelled");
    assert_eq!(get(&op, &url).await["command"], stopped);
    Ok(())
}

#[tokio::test]
async fn full_command_pool_refuses_diagnostics_without_leaving_a_receipt() -> Result<(), Error> {
    let tmp = Temp(std::env::temp_dir().join(format!("diagnostic-full-{}", Uuid::new_v4())));
    std::fs::create_dir(&tmp.0)?;
    let path = tmp.0.join("instance.db");
    let db = Arc::new(Database::open_local(&path).await?);
    db.connect().await?.execute_batch(
        "WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<1024)
         INSERT INTO downloaded_scan_commands(id,media_type,source_path,requested_mode,ready_order_at,next_attempt_at,created_at)
         SELECT printf('00000000-0000-4000-8000-%012d',i),CASE WHEN i%2=0 THEN 'tv' ELSE 'movies' END,
         '/pad/'||i,'copy',1,9007199254740000,1 FROM n;",
    ).await?;
    let (_server, base, op) = serve(&db, &path).await?;
    let url = format!("{base}/api/v1/system/tasks/diagnostic");
    let before = get(&op, &url).await;
    let result = submit(
        &op,
        &format!("{url}/run"),
        json!({"revision":before["revision"]}),
        429,
    )
    .await?;
    assert_eq!(result["error"]["code"], "command_history_full");
    assert_eq!(get(&op, &url).await, before);
    Ok(())
}
