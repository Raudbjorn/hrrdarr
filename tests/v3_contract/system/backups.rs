//! V3 addresses one shared instance archive through two unrelated numeric
//! handles. Keep both the application and the installed operator in the test.
use super::*;
use commands::{clients_with_operator, installed};
use hrrdarr::backup::{self, BackupLimits, BackupType, RestoreOutcome};
use reqwest::multipart::{Form, Part};

#[tokio::test]
async fn sonarr_restore_by_id_requires_operator_and_restores_both_libraries() -> Result<(), Error> {
    exercise(0).await
}
#[tokio::test]
async fn radarr_restore_by_form_requires_operator_and_restores_both_libraries() -> Result<(), Error>
{
    exercise(1).await
}

async fn titles(db: &Database) -> Result<Vec<String>, Error> {
    let c = db.connect().await?;
    let row=c.query("SELECT s.title,m.title FROM series s JOIN movies f ON s.id=f.id JOIN movie_metadata m ON f.metadata_id=m.id WHERE s.id=7",()).await?.next().await?.unwrap();
    Ok(vec![row.get(0)?, row.get(1)?])
}

async fn exercise(index: usize) -> Result<(), Error> {
    let root = Sandbox(std::env::temp_dir().join(format!("v3-backups-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir(&root.0)?;
    let path = root.0.join("instance.db");
    let db = Arc::new(Database::open_local(&path).await?);
    db.connect()
        .await?
        .execute_batch(
            "INSERT INTO series(id,tvdb_id,title,path) VALUES(7,700,'TV','/fixture/tv');
        INSERT INTO movie_metadata(id,tmdb_id,title) VALUES(81,700,'Film');
        INSERT INTO movies(id,metadata_id,path) VALUES(7,81,'/fixture/movies');",
        )
        .await?;
    let (origin, mut server) = installed(db.clone()).await?;
    let password = uuid::Uuid::new_v4().to_string();
    let (clients, operator) = clients_with_operator(&root.0, &origin, &password).await?;
    let admin = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(30))
        .default_headers(operator.clone())
        .redirect(reqwest::redirect::Policy::none())
        .build()?;
    let native = format!("{origin}/api/v1/system");
    let pending = format!("{native}/restore");
    let archive = backup::create_backup(&db, BackupType::Manual, BackupLimits::command())
        .await?
        .backup;
    let bytes = admin
        .get(format!("{native}/backups/{}/download", archive.id))
        .send()
        .await?
        .error_for_status()?
        .bytes()
        .await?;
    db.connect().await?.execute_batch("UPDATE series SET title='New TV' WHERE id=7; UPDATE movie_metadata SET title='New Film' WHERE id=81;").await?;
    let apps = ["sonarr", "radarr"];
    let mut ids = Vec::new();
    for (i, app) in apps.iter().enumerate() {
        let api = format!("{origin}/{app}/api/v3");
        let graph = clients[i]
            .get(format!("{api}/system/routes"))
            .send()
            .await?
            .error_for_status()?
            .text()
            .await?;
        for (method, suffix) in [
            ("DELETE", "/{id}"),
            ("POST", "/restore/{id}"),
            ("POST", "/restore/upload"),
        ] {
            assert!(graph.contains(&format!("{method} /{app}/api/v3/system/backup{suffix}")));
            assert!(!graph.contains(&format!("GET /{app}/api/v3/system/backup{suffix}")));
        }
        let list = response(&clients[i], &format!("{api}/system/backup"), 200).await;
        assert_eq!(list[0]["name"], archive.name);
        assert!(!list.to_string().contains(&archive.id));
        ids.push(list[0]["id"].as_i64().unwrap());
    }
    assert_ne!(ids[0], ids[1]);
    let client = &clients[index];
    let peer = &clients[1 - index];
    let base = format!("{origin}/{}/api/v3/system/backup", apps[index]);
    let by_id = format!("{base}/restore/{}", ids[index]);
    let upload = format!("{base}/restore/upload");
    let remove = format!("{base}/{}", ids[index]);
    let host = format!("{origin}/{}/api/v3/config/host/1", apps[index]);
    for (verb, url) in [
        (reqwest::Method::PUT, &host),
        (reqwest::Method::DELETE, &remove),
        (reqwest::Method::POST, &by_id),
        (reqwest::Method::POST, &upload),
    ] {
        assert_eq!(admin.request(verb.clone(), url).send().await?.status(), 401);
        assert_eq!(
            peer.request(verb.clone(), url)
                .headers(operator.clone())
                .send()
                .await?
                .status(),
            401
        );
        assert_eq!(
            client.request(verb.clone(), url).send().await?.status(),
            403
        );
        for name in ["cookie", "origin", "x-csrf-token"] {
            let mut partial = operator.clone();
            partial.remove(name);
            assert_eq!(
                client
                    .request(verb.clone(), url)
                    .headers(partial)
                    .send()
                    .await?
                    .status(),
                403
            );
        }
    }
    let confirmed = |request: reqwest::RequestBuilder| request.headers(operator.clone());
    let policy = format!("{native}/backup-settings");
    let before = response(&admin, &policy, 200).await;
    let mut draft = response(client, &host, 200).await;
    let sibling = format!("{origin}/{}/api/v3/config/host/1", apps[1 - index]);
    let mut stale = response(peer, &sibling, 200).await;
    assert_eq!(draft["backupRevision"], before["revision"]);
    // Host resource keys must exist without disclosing credentials or local paths.
    assert!(draft.get("folder").is_none());
    assert_eq!(draft["apiKey"], "");
    draft["backupInterval"] = json!(3);
    draft["backupRetention"] = json!(19);
    // Reference-only host fields are ignored, but a foreign field still rejects the edit.
    for field in ["bindAddress", "apiKey", "password", "backupFolder"] {
        draft[field] = json!("protected-value");
    }
    let mut bad = draft.clone();
    bad["listSyncLevel"] = json!("protected-value");
    let reply = write(confirmed(client.put(&host)), bad, 400).await;
    assert!(!reply.to_string().contains("protected-value"));
    write(
        confirmed(client.put(&host)),
        json!({"backupInterval":3}),
        400,
    )
    .await;
    write(
        confirmed(client.put(&host)),
        json!({"backupRevision":before["revision"],"backupRetention":0}),
        400,
    )
    .await;
    write(
        confirmed(client.put(host.replace("/host/1", "/host/2"))),
        draft.clone(),
        404,
    )
    .await;
    assert_eq!(response(&admin, &policy, 200).await, before);
    // Both pinned controllers return Accepted, despite Sonarr's OpenAPI 200.
    let reply = confirmed(client.put(&host))
        .header("content-type", "application/json")
        .body(draft.to_string())
        .send()
        .await?;
    assert_eq!(reply.status(), 202);
    assert_eq!(
        reply.headers()["location"],
        host.strip_prefix(&origin).unwrap()
    );
    let saved: Value = serde_json::from_str(&reply.text().await?)?;
    assert!(!saved.to_string().contains("protected-value"));
    assert_eq!(response(client, &host, 200).await, saved);
    let after = response(&admin, &policy, 200).await;
    assert_eq!(after["interval_days"], 3);
    assert_eq!(after["retention_days"], 19);
    assert_eq!(after["folder"], before["folder"]);
    assert_eq!(after["revision"], before["revision"].as_i64().unwrap() + 1);
    assert_eq!(saved["backupRevision"], after["revision"]);
    // A draft read through the other mount addresses the same native revision.
    stale["backupInterval"] = json!(2);
    write(confirmed(peer.put(&sibling)), stale, 409).await;
    assert_eq!(response(&admin, &policy, 200).await, after);
    // Retention-only edits preserve the other mount's interval and due time.
    write(
        confirmed(peer.put(&sibling)),
        json!({"backupRevision": after["revision"], "backupRetention":20}),
        202,
    )
    .await;
    let sparse = response(&admin, &policy, 200).await;
    assert_eq!(sparse["interval_days"], 3);
    assert_eq!(sparse["retention_days"], 20);
    assert_eq!(sparse["next_backup_at"], after["next_backup_at"]);
    // Stock clients have no hrrdarr backupRevision extension.
    let mut reference = response(client, &host, 200).await;
    reference.as_object_mut().unwrap().remove("backupRevision");
    reference["authenticationMethod"] = json!("forms");
    reference["instanceName"] = json!("reference");
    reference["logLevel"] = json!("debug");
    reference["branch"] = json!("preview");
    let active_auth = response(client, &host, 200).await["authenticationMethod"].clone();
    reference["urlBase"] = json!("");
    let result = write(confirmed(client.put(&host)), reference, 202).await;
    // Both mounts share native host preferences. Authentication stays deployment-controlled.
    assert_eq!(result["instanceName"], "reference");
    assert_eq!(result["authenticationMethod"], active_auth);
    let other = response(peer, &sibling, 200).await;
    assert_eq!(other["branch"], "preview");
    assert_eq!(other["logLevel"], "debug");
    let failed = |url: String| confirmed(client.post(url)).send();
    assert_eq!(
        failed(format!("{base}/restore/{}", ids[1 - index]))
            .await?
            .status(),
        404
    );
    assert_eq!(
        confirmed(client.delete(format!("{base}/{}", ids[1 - index])))
            .send()
            .await?
            .status(),
        404
    );
    assert_eq!(failed(format!("{by_id}?force=true")).await?.status(), 400);
    assert_eq!(
        confirmed(client.delete(format!("{remove}?force=true")))
            .send()
            .await?
            .status(),
        400
    );
    assert_eq!(
        confirmed(client.post(&upload))
            .body("invalid")
            .send()
            .await?
            .status(),
        415
    );
    let form =
        |payload: Vec<u8>| Form::new().part("file", Part::bytes(payload).file_name("archive.zip"));
    let post = |body: Form| confirmed(client.post(&upload)).multipart(body).send();
    // Even a valid file cannot be staged if its form is incomplete or if
    // the complete request (including the envelope) exceeds 64 MiB.
    const FORM_BYTES: usize = 64 * 1024 * 1024;
    if index == 1 {
        assert_eq!(post(form(vec![0; FORM_BYTES])).await?.status(), 413);
    }
    let mut truncated = b"--fixture\r\nContent-Disposition: form-data; name=\"file\"; filename=\"archive.zip\"\r\n\r\n".to_vec();
    truncated.extend_from_slice(&bytes);
    assert_eq!(
        confirmed(client.post(&upload))
            .header("content-type", "multipart/form-data; boundary=fixture")
            .body(truncated)
            .send()
            .await?
            .status(),
        400
    );
    // The pinned clients read validation failures from a 400 array, never from a 422 (#398).
    assert_eq!(post(form(b"invalid".to_vec())).await?.status(), 400);
    assert_eq!(
        post(form(bytes.to_vec()).text("extra", "rejected"))
            .await?
            .status(),
        400
    );
    assert_eq!(
        post(Form::new().part("file", Part::bytes(bytes.to_vec()).file_name("wrong.db")))
            .await?
            .status(),
        400
    );
    assert_eq!(
        response(&admin, &pending, 200).await["pending"],
        Value::Null
    );
    assert_eq!(response(client, &base, 200).await[0]["id"], ids[index]);

    let tag = format!(r#""manual/{}""#, archive.name);
    let staged = if index == 0 {
        confirmed(client.post(&by_id))
            .header("if-match", &tag)
            .send()
            .await?
    } else {
        post(form(bytes.to_vec())).await?
    };
    assert_eq!(staged.status(), 200);
    assert_eq!(
        serde_json::from_slice::<Value>(&staged.bytes().await?)?,
        json!({"restartRequired":true})
    );
    assert_eq!(
        response(&admin, &pending, 200).await["pending"]["restart_required"],
        true
    );
    assert_eq!(
        confirmed(client.post(&by_id))
            .header("if-match", &tag)
            .send()
            .await?
            .status(),
        409
    );
    // Staging leaves both post-backup edits visible until startup.
    assert_eq!(titles(&db).await?, ["New TV", "New Film"]);
    server.0.abort();
    let _ = (&mut server.0).await;
    drop(db);
    let RestoreOutcome::Applied { original } = backup::apply_pending_restore(&path).await? else {
        panic!("no pending archive")
    };
    assert!(original.join("database.db").is_file());
    assert_eq!(
        backup::apply_pending_restore(&path).await?,
        RestoreOutcome::None
    );
    let db = Arc::new(Database::open_local(&path).await?);
    assert_eq!(titles(&db).await?, ["TV", "Film"]);
    // A database restore rewinds issued IDs while the external archive folder survives.
    // Replace the single archive before listing so the same number will denote another file.
    let expected = if index == 1 {
        std::fs::remove_file(root.0.join("Backups/manual").join(&archive.name))?;
        backup::create_backup(&db, BackupType::Manual, BackupLimits::command())
            .await?
            .backup
    } else {
        archive.clone()
    };
    let (next, _server) = installed(db).await?;
    let login = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(20))
        .build()?
        .post(format!("{next}/api/v1/auth/login"))
        .header("origin", &next)
        .header("content-type", "application/json")
        .body(json!({"username":"fixture","password":password}).to_string())
        .send()
        .await?
        .error_for_status()?;
    let fresh = commands::operator_headers(&next, login).await?;
    // Both application keys were in the archive. The session was process-local.
    for (i, app) in apps.iter().enumerate() {
        let base = format!("{next}/{app}/api/v3/system/backup");
        let remove = format!("{base}/{}", ids[i]);
        let restore = format!("{base}/restore/{}", ids[i]);
        let stale = |request: reqwest::RequestBuilder| {
            request
                .headers(fresh.clone())
                .header("if-match", &tag)
                .send()
        };
        // A write cannot allocate an ID that disappeared with the old database.
        assert_eq!(stale(clients[i].post(&restore)).await?.status(), 404);
        let list = response(&clients[i], &base, 200).await;
        assert_eq!(list[0]["name"], expected.name);
        assert_eq!(list[0]["id"], ids[i]);
        if index == 1 {
            assert_eq!(stale(clients[i].post(&restore)).await?.status(), 412);
            assert_eq!(stale(clients[i].delete(&remove)).await?.status(), 412);
            // Reasoning: #894 makes If-Match optional on backup delete/restore so
            // standard V3 clients do not receive non-standard 428; stale If-Match
            // still fails with 412 above, and expired operator credentials still fail with 403.
            let mut expired = operator.clone();
            expired.insert("origin", next.parse()?);
            assert_eq!(
                clients[i]
                    .delete(format!("{base}/{}", list[0]["id"]))
                    .headers(expired)
                    .send()
                    .await?
                    .status(),
                403
            );
            assert_eq!(response(&clients[i], &base, 200).await, list);
            if i == 1 {
                assert_eq!(
                    clients[i]
                        .delete(&remove)
                        .headers(fresh.clone())
                        .send()
                        .await?
                        .status(),
                    200
                );
                assert_eq!(response(&clients[i], &base, 200).await, json!([]));
            }
        } else {
            let mut expired = operator.clone();
            expired.insert("origin", next.parse()?);
            assert_eq!(
                clients[i]
                    .delete(format!("{base}/{}", list[0]["id"]))
                    .headers(expired)
                    .send()
                    .await?
                    .status(),
                403
            );
        }
    }
    Ok(())
}
