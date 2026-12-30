use super::commands::{clients, installed};
use super::*;

#[tokio::test]
async fn targeted_rescans_keep_typed_history_and_cancel_only_between_attempts() -> Result<(), Error>
{
    let scratch = Sandbox(std::env::temp_dir().join(format!("v3-rescan-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir(&scratch.0)?;
    let path = scratch.0.join("instance.db");
    let db = Arc::new(Database::open_local(&path).await?);
    db.connect()
        .await?
        .execute_batch(
            "INSERT INTO series(id,tvdb_id,title,path) VALUES(7,777,'TV','/tv/TV');
         INSERT INTO movie_metadata(id,tmdb_id,title) VALUES(81,777,'Film');
         INSERT INTO movies(id,metadata_id,path) VALUES(7,81,'/films/Film');",
        )
        .await?;
    let (origin, mut server) = installed(db).await?;
    let http = clients(&scratch.0, &origin).await?;
    let apps = [
        ("sonarr", "RescanSeries", "seriesId", "tv"),
        ("radarr", "RescanMovie", "movieId", "movies"),
    ];
    let mut ids = Vec::new();
    for (index, (app, name, field, _)) in apps.into_iter().enumerate() {
        let client = &http[index];
        let endpoint = format!("{origin}/{app}/api/v3/command");
        let (_, other_name, other_field, _) = apps[1 - index];
        if app == "sonarr" {
            write(client.post(&endpoint), json!({"name":name}), 400).await;
        }
        for invalid in [
            json!({"name":name,field:0}),
            json!({"name":name,field:[7]}),
            json!({"name":name,other_field:7}),
            json!({"name":name,field:7,other_field:7}),
            json!({"name":other_name,other_field:7}),
        ] {
            write(client.post(&endpoint), invalid, 400).await;
        }
        write(client.post(&endpoint), json!({"name":name,field:8}), 404).await;
        assert_eq!(response(client, &endpoint, 200).await, json!([]));
        if app == "radarr" {
            write(client.post(&endpoint), json!({"name":name}), 201).await;
        }
        let body = json!({"name":name,field:7});
        let reply = client
            .post(&endpoint)
            .header("content-type", "application/json")
            .body(json!({"name":name,"priority":"high","body":body}).to_string())
            .send()
            .await?;
        assert_eq!(reply.status(), 201);
        let location = reply.headers()["location"].to_str()?.to_owned();
        let queued: Value = serde_json::from_slice(&reply.bytes().await?)?;
        let id = queued["id"].as_i64().unwrap();
        assert_eq!(location, format!("/{app}/api/v3/command/{id}"));
        assert_eq!(queued["body"], body);
        assert_eq!(queued["priority"], "normal");
        assert_eq!(queued["status"], "queued");
        assert_eq!(queued["result"], "unknown");
        assert!(queued["queued"].is_string());
        // Repeated admission must reuse both the native row and its wire identity.
        assert_eq!(write(client.post(&endpoint), body, 201).await, queued);
        assert_eq!(response(client, &endpoint, 200).await, json!([queued]));
        ids.push(id);
    }
    assert_ne!(ids[0], ids[1]);
    server.0.abort();
    let _ = (&mut server.0).await;
    let db = Arc::new(Database::open_local(&path).await?);
    let c = db.connect().await?;
    let (origin, _server) = installed(db).await?;
    for (index, (app, name, field, media)) in apps.into_iter().enumerate() {
        let client = &http[index];
        let endpoint = format!("{origin}/{app}/api/v3/command");
        let foreign = format!("{endpoint}/{}", ids[1 - index]);
        response(client, &foreign, 404).await;
        assert_eq!(client.delete(foreign).send().await?.status(), 404);
        let detail = format!("{endpoint}/{}", ids[index]);
        assert_eq!(response(client, &detail, 200).await["status"], "queued");
        assert_eq!(client.delete(&detail).send().await?.status(), 200);
        assert_eq!(client.delete(&detail).send().await?.status(), 409);
        assert_eq!(response(client, &detail, 200).await["status"], "cancelled");

        // Drive legal worker transitions without racing a real filesystem scan.
        let body = json!({"name":name,field:7});
        for outcome in ["retry_wait", "skipped", "succeeded", "failed"] {
            let queued = write(client.post(&endpoint), body.clone(), 201).await;
            let next = format!("{endpoint}/{}", queued["id"]);
            assert_ne!(next, detail);
            assert_eq!(
                c.execute(
                    "UPDATE rescan_commands SET status='running',attempts=1,started_at=created_at
                 WHERE media_type=? AND status='queued' AND coalesce(series_id,movie_id)=7",
                    [media],
                )
                .await?,
                1
            );
            assert_eq!(client.delete(&next).send().await?.status(), 409);
            let running = response(client, &next, 200).await;
            assert_eq!(running["status"], "started");
            assert!(running["started"].is_string());
            assert_eq!(
                c.execute(
                    "UPDATE rescan_commands SET status=?1,
                 completed_at=CASE WHEN ?1!='retry_wait' THEN started_at+1 END,
                 skip_reason=CASE WHEN ?1='skipped' THEN 'root_empty' END,
                 error_code=CASE WHEN ?1 IN ('retry_wait','failed') THEN 'storage_error' END,
                 files_adopted=CASE WHEN ?1='succeeded' THEN 1 END,
                 files_removed=CASE WHEN ?1='succeeded' THEN 0 END
                 WHERE media_type=?2 AND status='running'",
                    [outcome, media],
                )
                .await?,
                1
            );
            let mut result = response(client, &next, 200).await;
            let (status, expected) = match outcome {
                "retry_wait" => {
                    assert_eq!(result["status"], "queued");
                    assert_eq!(result["message"], "storage_error");
                    // Terminal cancellation cannot retain the previous attempt's error.
                    assert_eq!(client.delete(&next).send().await?.status(), 200);
                    result = response(client, &next, 200).await;
                    assert!(result.get("message").is_none());
                    ("cancelled", "unknown")
                }
                "skipped" => {
                    assert_eq!(result["message"], "root_empty");
                    ("completed", "unknown")
                }
                "succeeded" => ("completed", "successful"),
                _ => {
                    assert_eq!(result["message"], "storage_error");
                    ("failed", "unsuccessful")
                }
            };
            assert_eq!(result["status"], status);
            assert_eq!(result["result"], expected);
            assert!(result["ended"].is_string());
        }
        let history = response(client, &endpoint, 200).await;
        let rows = history.as_array().unwrap();
        assert_eq!(rows.len(), 5);
        assert!(rows.iter().all(|r| r["body"] == body));
        assert_eq!(
            rows.iter().filter(|r| r["status"] == "cancelled").count(),
            2
        );
    }
    // Native command families have independent UUID namespaces.
    c.execute(
        "INSERT INTO metadata_refresh_commands
             (id,name,media_type,series_id,external_id,next_attempt_at,created_at)
         SELECT id,'refresh_series','tv',series_id,777,created_at,created_at
         FROM rescan_commands WHERE media_type='tv' AND started_at IS NULL",
        (),
    )
    .await?;
    let tv = format!("{origin}/sonarr/api/v3/command");
    let mixed = response(&http[0], &tv, 200).await;
    assert_eq!(mixed[0]["name"], "RefreshSeries");
    assert_ne!(mixed[0]["id"], ids[0]);
    assert_eq!(
        response(&http[0], &format!("{tv}/{}", ids[0]), 200).await["name"],
        "RescanSeries"
    );
    Ok(())
}
