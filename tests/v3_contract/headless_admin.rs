//! Contract tests for issue #894 headless V3 API-key admin operations, explicit
//! `with_v3_api_key_admin` policy toggle, optional `If-Match` on backup
//! delete/restore, `GET /system/backup` `path` field, and `/backup/*` downloads
//! across both `/sonarr` and `/radarr`.
use hrrdarr::{
    backup::{self, BackupLimits, BackupType},
    db::{Database, Error},
    host::HostConfig,
};
use reqwest::{Client, StatusCode};
use serde_json::{Value, json};
use std::{net::SocketAddr, path::PathBuf, sync::Arc, time::Duration};

const SONARR_DB_KEY: &str = "11111111111111111111111111111111";
const RADARR_DB_KEY: &str = "22222222222222222222222222222222";

struct Sandbox(PathBuf);
impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct Server(tokio::task::JoinHandle<()>);
impl Drop for Server {
    fn drop(&mut self) {
        self.0.abort();
    }
}

fn digest(app: &str, key: &str) -> String {
    let raw = ring::digest::digest(
        &ring::digest::SHA256,
        format!("hrrdarr:api-key:v1:{app}:{key}").as_bytes(),
    );
    let mut out = String::with_capacity(64);
    for b in raw.as_ref() {
        use std::fmt::Write;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

async fn seed_db_keys(db: &Database) -> Result<(), Error> {
    let c = db.connect().await?;
    c.execute(
        "UPDATE application_credentials SET revision=1,key_digest=? WHERE application='sonarr'",
        [digest("sonarr", SONARR_DB_KEY)],
    )
    .await?;
    c.execute(
        "UPDATE application_credentials SET revision=1,key_digest=? WHERE application='radarr'",
        [digest("radarr", RADARR_DB_KEY)],
    )
    .await?;
    c.execute_batch(
        "INSERT INTO system_events(scope,source,state,level,logged)
         VALUES('tv','metadata','succeeded','info',1),
               ('movies','metadata','succeeded','info',1);
         INSERT INTO system_versions(version,logged) VALUES('0.1.0',1);",
    )
    .await?;
    Ok(())
}

async fn start_host(
    db: Arc<Database>,
    v3_api_key_admin: bool,
) -> Result<(String, Server, Client), Error> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let bound = listener.local_addr()?;
    let config =
        HostConfig::from_values(None, Some("127.0.0.1"))?.with_v3_api_key_admin(v3_api_key_admin);
    let app = config
        .apply_with_identity(axum::Router::new(), bound, db)
        .await?;
    let app = hrrdarr::v3::any_case(app, "");
    let server = Server(tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .unwrap();
    }));
    let client = Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(15))
        .build()?;
    Ok((format!("http://{bound}"), server, client))
}

#[tokio::test]
async fn sonarr_headless_v3_api_key_admin_policy_and_backup_downloads() -> Result<(), Error> {
    verify_headless_admin(true).await
}

#[tokio::test]
async fn radarr_headless_v3_api_key_admin_policy_and_backup_downloads() -> Result<(), Error> {
    verify_headless_admin(false).await
}

async fn verify_headless_admin(tv: bool) -> Result<(), Error> {
    let dir =
        Sandbox(std::env::temp_dir().join(format!("v3-headless-admin-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir(&dir.0)?;
    let db = Arc::new(Database::open_local(dir.0.join("instance.db")).await?);
    seed_db_keys(&db).await?;
    let published = backup::create_backup(&db, BackupType::Manual, BackupLimits::command())
        .await?
        .backup;
    let (mount, own_key, other_key) = if tv {
        ("sonarr", SONARR_DB_KEY, RADARR_DB_KEY)
    } else {
        ("radarr", RADARR_DB_KEY, SONARR_DB_KEY)
    };

    // 1. Default policy (v3_api_key_admin = false): all privileged routes return 403.
    {
        let (origin, _srv, client) = start_host(db.clone(), false).await?;
        let api = format!("{origin}/{mount}/api/v3");
        let list: Value = serde_json::from_slice(
            &client
                .get(format!("{api}/system/backup"))
                .header("x-api-key", own_key)
                .send()
                .await?
                .error_for_status()?
                .bytes()
                .await?,
        )?;
        let expected_path = format!("/backup/manual/{}", published.name);
        assert_eq!(list[0]["path"], expected_path);
        let backup_id = list[0]["id"].as_i64().unwrap();

        assert_eq!(
            client
                .get(format!("{origin}/{mount}{expected_path}"))
                .header("x-api-key", own_key)
                .send()
                .await?
                .status(),
            StatusCode::FORBIDDEN
        );
        for url in [
            format!("{api}/system/restart"),
            format!("{api}/system/shutdown"),
            format!("{api}/system/backup/restore/{backup_id}"),
        ] {
            assert_eq!(
                client
                    .post(&url)
                    .header("x-api-key", own_key)
                    .send()
                    .await?
                    .status(),
                StatusCode::FORBIDDEN,
                "{url}"
            );
        }
        assert_eq!(
            client
                .delete(format!("{api}/system/backup/{backup_id}"))
                .header("x-api-key", own_key)
                .send()
                .await?
                .status(),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            client
                .put(format!("{api}/config/host/1"))
                .header("x-api-key", own_key)
                .header("content-type", "application/json")
                .body(json!({"backupRevision": 1, "backupInterval": 2}).to_string())
                .send()
                .await?
                .status(),
            StatusCode::FORBIDDEN
        );
        for name in [
            "Backup",
            "ResetApiKey",
            "DeleteLogFiles",
            "ClearLog",
            "ApplicationUpdate",
            "applicationupdatecheck",
            "ApplicationCheckUpdate",
        ] {
            assert_eq!(
                client
                    .post(format!("{api}/command"))
                    .header("x-api-key", own_key)
                    .header("content-type", "application/json")
                    .body(json!({"name": name}).to_string())
                    .send()
                    .await?
                    .status(),
                StatusCode::FORBIDDEN,
                "command {name}"
            );
        }
    }

    // 2. Enabled policy (v3_api_key_admin = true): headless API-key admin works end-to-end.
    let (origin, _srv, client) = start_host(db.clone(), true).await?;
    let api = format!("{origin}/{mount}/api/v3");
    let list: Value = serde_json::from_slice(
        &client
            .get(format!("{api}/system/backup"))
            .header("x-api-key", own_key)
            .send()
            .await?
            .error_for_status()?
            .bytes()
            .await?,
    )?;
    let archive_path = list[0]["path"].as_str().unwrap().to_owned();
    assert_eq!(archive_path, format!("/backup/manual/{}", published.name));
    let backup_id = list[0]["id"].as_i64().unwrap();

    // Archive download: rejects sibling key (401), rejects invalid path (404), downloads ZIP (200).
    assert_eq!(
        client
            .get(format!("{origin}/{mount}{archive_path}"))
            .header("x-api-key", other_key)
            .send()
            .await?
            .status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        client
            .get(format!("{origin}/{mount}/backup/manual/missing.zip"))
            .header("x-api-key", own_key)
            .send()
            .await?
            .status(),
        StatusCode::NOT_FOUND
    );
    let zip_resp = client
        .get(format!("{origin}/{mount}{archive_path}?apikey={own_key}"))
        .send()
        .await?;
    assert_eq!(zip_resp.status(), StatusCode::OK);
    let zip_bytes = zip_resp.bytes().await?;
    assert!(
        zip_bytes.starts_with(b"PK\x03\x04"),
        "archive must be a ZIP"
    );

    // Process control passes auth (503 here only because no supervisor Control is mounted).
    for endpoint in ["system/restart", "system/shutdown"] {
        let status = client
            .post(format!("{api}/{endpoint}"))
            .header("x-api-key", own_key)
            .send()
            .await?
            .status();
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{endpoint}");
    }

    // PUT /config/host/1 updates backup policy with API key alone.
    let mut host_cfg: Value = serde_json::from_slice(
        &client
            .get(format!("{api}/config/host/1"))
            .header("x-api-key", own_key)
            .send()
            .await?
            .error_for_status()?
            .bytes()
            .await?,
    )?;
    host_cfg["backupInterval"] = json!(4);
    host_cfg["backupRetention"] = json!(14);
    let saved_host = client
        .put(format!("{api}/config/host/1"))
        .header("x-api-key", own_key)
        .header("content-type", "application/json")
        .body(host_cfg.to_string())
        .send()
        .await?;
    assert_eq!(saved_host.status(), StatusCode::ACCEPTED);
    let saved_host: Value = serde_json::from_slice(&saved_host.bytes().await?)?;
    assert_eq!(saved_host["backupInterval"], 4);
    assert_eq!(saved_host["backupRetention"], 14);

    // Admin commands succeed with API key alone.
    for name in ["Backup", "DeleteLogFiles", "ClearLog", "ApplicationUpdate"] {
        let resp = client
            .post(format!("{api}/command"))
            .header("x-api-key", own_key)
            .header("content-type", "application/json")
            .body(json!({"name": name}).to_string())
            .send()
            .await?;
        assert_eq!(resp.status(), StatusCode::CREATED, "command {name}");
    }

    // Backup restore and delete succeed WITHOUT If-Match (no 428), while stale If-Match returns 412.
    assert_eq!(
        client
            .post(format!("{api}/system/backup/restore/{backup_id}"))
            .header("x-api-key", own_key)
            .header("if-match", r#""manual/wrong.zip""#)
            .send()
            .await?
            .status(),
        StatusCode::PRECONDITION_FAILED
    );
    let restored = client
        .post(format!("{api}/system/backup/restore/{backup_id}"))
        .header("x-api-key", own_key)
        .send()
        .await?;
    assert_eq!(restored.status(), StatusCode::OK);
    let deleted = client
        .delete(format!("{api}/system/backup/{backup_id}"))
        .header("x-api-key", own_key)
        .send()
        .await?;
    assert_eq!(deleted.status(), StatusCode::OK);

    // ResetApiKey rotates the DB-issued key and invalidates the old key immediately.
    let reset = client
        .post(format!("{api}/command"))
        .header("x-api-key", own_key)
        .header("content-type", "application/json")
        .body(json!({"name": "ResetApiKey"}).to_string())
        .send()
        .await?;
    assert_eq!(reset.status(), StatusCode::CREATED);
    let reset_body: Value = serde_json::from_slice(&reset.bytes().await?)?;
    let new_key = reset_body["body"]["apiKey"].as_str().unwrap();
    assert_ne!(new_key, own_key);
    assert_eq!(
        client
            .get(format!("{api}/system/status"))
            .header("x-api-key", own_key)
            .send()
            .await?
            .status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        client
            .get(format!("{api}/system/status"))
            .header("x-api-key", new_key)
            .send()
            .await?
            .status(),
        StatusCode::OK
    );
    Ok(())
}
