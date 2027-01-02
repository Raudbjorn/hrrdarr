use hrrdarr::{
    backup::{self, BackupLimits, BackupType},
    db::{Database, Error, RemoteConnector},
};
use std::{
    path::PathBuf,
    process::{Child, Command, Stdio},
    sync::Arc,
    time::Duration,
};

#[path = "managed_moves.rs"]
mod managed_moves;
#[path = "managed_status.rs"]
mod managed_status;

struct Fixture(Child, PathBuf);
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
        std::fs::remove_dir_all(&self.1).unwrap();
    }
}

#[tokio::test]
async fn reject_plaintext_remote_before_connecting() {
    let error = Database::open_remote("http://192.0.2.1".into(), String::new())
        .await
        .err()
        .unwrap();
    assert_eq!(
        error.to_string(),
        "remote database requires TLS outside loopback"
    );
}

#[tokio::test]
#[ignore = "requires sqld on PATH, starts disposable loopback servers"]
async fn managed_remote_lifecycle() -> Result<(), Error> {
    for upgrade in [false, true] {
        let dir = std::env::temp_dir().join(format!("hrrdarr-sqld-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&dir)?;
        let addr = std::net::TcpListener::bind("127.0.0.1:0")?.local_addr()?;
        let fixture = Fixture(
            Command::new("sqld")
                .env_clear()
                .args(["--http-listen-addr", &addr.to_string(), "-d"])
                .arg(dir.join("data"))
                .stdout(Stdio::null())
                .spawn()?,
            dir.clone(),
        );
        tokio::time::timeout(Duration::from_secs(10), async {
            while tokio::net::TcpStream::connect(addr).await.is_err() {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await?;
        let url = format!("http://{addr}");
        if upgrade {
            let raw = libsql::Builder::new_remote(url.clone(), String::new())
                .connector(RemoteConnector::platform()?)
                .build()
                .await?;
            let c = raw.connect()?;
            c.execute_batch(include_str!("../../migrations/0001_prototype.sql"))
                .await?;
            c.execute(
                "INSERT INTO series(id,title,path) VALUES(10,'Existing','/tv/Existing')",
                (),
            )
            .await?;
        }
        if !upgrade {
            // A prior failed connection can leave an identity beside an unclaimed database.
            use std::io::Write;
            use std::os::unix::fs::OpenOptionsExt;
            std::fs::OpenOptions::new()
                .create_new(true)
                .write(true)
                .mode(0o600)
                .open(dir.join("worker"))?
                .write_all(uuid::Uuid::new_v4().to_string().as_bytes())?;
            assert!(!reset(&dir, &url).await?.status.success());
            assert!(!dir.join("worker.reset").exists());
            let raw = libsql::Builder::new_remote(url.clone(), String::new())
                .connector(RemoteConnector::platform()?)
                .build()
                .await?;
            assert!(raw.connect()?.query("SELECT 1 FROM sqlite_schema WHERE name IN ('hrrdarr_worker','schema_migrations')",()).await?.next().await?.is_none());
        }
        let open =
            |name: &str| Database::open_managed_remote(url.clone(), String::new(), dir.join(name));
        let db = Arc::new(open("worker").await?);
        assert!(db.permits_local_imports());
        assert_eq!(db.database_type(), "libSql");
        assert_eq!(db.migration_backup().is_some(), upgrade);
        assert!(open("worker").await.is_err());
        assert!(open("other-worker").await.is_err());
        std::fs::copy(dir.join("worker"), dir.join("copy"))?;
        assert!(open("copy").await.is_err());
        assert!(
            Database::open_remote(url.clone(), String::new())
                .await
                .is_err()
        );
        let c = db.connect().await?;
        if upgrade {
            let saved =
                libsql::Builder::new_local(db.migration_backup().unwrap().join("database.db"))
                    .flags(libsql::OpenFlags::SQLITE_OPEN_READ_ONLY)
                    .build()
                    .await?;
            assert!(
                saved
                    .connect()?
                    .query("SELECT 1 FROM series WHERE id=10 AND title='Existing'", ())
                    .await?
                    .next()
                    .await?
                    .is_some()
            );
            assert!(
                c.query("SELECT 1 FROM series WHERE title='Existing'", ())
                    .await?
                    .next()
                    .await?
                    .is_some()
            );
            assert!(
                db.migration_backup()
                    .unwrap()
                    .join("manifest.json")
                    .is_file()
            );
        }
        c.execute_batch(
            "INSERT INTO series(id,title,path) VALUES(1,'TV','/tv/TV');
        INSERT INTO movie_metadata(id,tmdb_id,title) VALUES(1,123,'Film');
        INSERT INTO movies(id,metadata_id,path) VALUES(1,1,'/movies/Film');",
        )
        .await?;
        if !upgrade {
            refresh_both(db.clone()).await?;
            managed_status::check(db.clone()).await?;
            Box::pin(managed_moves::check(db.clone(), &dir)).await?;
        }
        let archive = backup::create_backup(&db, BackupType::Manual, BackupLimits::command())
            .await
            .map_err(|e| format!("backup {e:?}"))?;
        c.execute("UPDATE series SET title='Changed' WHERE id=1", ())
            .await?;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let route = format!(
            "http://{}/api/v1/system/backups/{}/restore",
            listener.local_addr()?,
            archive.backup.id
        );
        let addr = listener.local_addr()?;
        let router = backup::router_with_limits(
            db.clone(),
            backup::ApiLimits {
                restore_budget: Duration::from_secs(3),
                ..Default::default()
            },
        );
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        if !upgrade {
            // Stall responses from this disposable server, then prove restore can reacquire both locks.
            let http = reqwest::Client::builder()
                .timeout(Duration::from_secs(15))
                .build()?;
            let zip = http
                .get(route.replace("/restore", "/download"))
                .send()
                .await?
                .error_for_status()?
                .bytes()
                .await?;
            let signal = |sig: &str| {
                Command::new("kill")
                    .arg(sig)
                    .arg(fixture.0.id().to_string())
                    .status()
            };
            assert!(signal("-STOP")?.success());
            let limits = BackupLimits {
                budget: Duration::from_secs(1),
                ..BackupLimits::command()
            };
            let failure = tokio::time::timeout(
                Duration::from_secs(10),
                backup::create_backup(&db, BackupType::Manual, limits),
            )
            .await?
            .unwrap_err();
            assert_eq!(failure.0, "backup_timeout");
            let response = http
                .post(format!("http://{addr}/api/v1/system/restore/upload"))
                .header("Content-Type", "application/zip")
                .body(zip)
                .send()
                .await?;
            assert_eq!(response.status(), 503);
            assert!(response.text().await?.contains("backup_timeout"));
            assert!(signal("-CONT")?.success());
        }
        let response = reqwest::Client::new()
            .post(route)
            .timeout(Duration::from_secs(30))
            .send()
            .await?;
        assert_eq!(response.status(), 202, "{}", response.text().await?);
        server.abort();
        let _ = server.await;
        drop(c);
        drop(db);
        if !upgrade {
            let pending = dir.join(".worker.restore-pending");
            let valid = dir.join("valid");
            std::fs::rename(&pending, &valid)?;
            for (index, changed) in ["database.db", "restore.json"].into_iter().enumerate() {
                std::fs::create_dir(&pending)?;
                for name in ["database.db", "restore.json"] {
                    std::fs::copy(valid.join(name), pending.join(name))?;
                }
                if changed == "database.db" {
                    std::fs::write(pending.join(changed), b"changed")?;
                } else {
                    let mut marker: serde_json::Value =
                        serde_json::from_slice(&std::fs::read(pending.join(changed))?)?;
                    marker["schema_version"] = serde_json::json!(1);
                    std::fs::write(pending.join(changed), serde_json::to_vec(&marker)?)?;
                }
                let live = open("worker").await?;
                assert!(live.migration_backup().is_none());
                assert!(!pending.exists());
                assert_eq!(
                    std::fs::read_dir(&dir)?
                        .filter_map(Result::ok)
                        .filter(|e| e
                            .file_name()
                            .to_string_lossy()
                            .starts_with(".worker.restore-rejected-"))
                        .count(),
                    index + 1
                );
                assert!(
                    live.connect()
                        .await?
                        .query("SELECT 1 FROM series WHERE id=1 AND title='Changed'", ())
                        .await?
                        .next()
                        .await?
                        .is_some()
                );
            }
            std::fs::rename(valid, pending)?;
        }
        let restarted = open("worker").await?;
        let c = restarted.connect().await?;
        assert!(c.query("SELECT 1 FROM series s JOIN movies m ON m.id=s.id WHERE s.title='TV' AND m.path='/movies/Film'",()).await?.next().await?.is_some());
        if !upgrade {
            c.execute("INSERT INTO administrator(singleton,username,password_hash) VALUES(1,'admin','$argon2id$fixture')",()).await?;
            drop(c);
            drop(restarted);
            let result = reset(&dir, &url).await?;
            assert!(result.status.success());
            let token = std::fs::read_to_string(dir.join("worker.reset"))?;
            let db = open("worker").await?;
            let digest = ring::digest::digest(&ring::digest::SHA256, token.trim().as_bytes());
            let hex = digest
                .as_ref()
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect::<String>();
            assert!(db.connect().await?.query("SELECT 1 FROM administrator_reset WHERE digest=? AND expires_at>unixepoch()",[hex]).await?.next().await?.is_some());
        }
    }
    Ok(())
}

async fn reset(dir: &std::path::Path, url: &str) -> Result<std::process::Output, Error> {
    let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_hrrdarr"));
    command
        .env_clear()
        .current_dir(dir)
        .args(["issue-admin-reset", "--managed"])
        .env("HRRDARR_REMOTE_WORKER_FILE", dir.join("worker"))
        .env("TURSO_DATABASE_URL", url)
        .env("TURSO_AUTH_TOKEN", "")
        .kill_on_drop(true);
    let result = tokio::time::timeout(Duration::from_secs(30), command.output()).await??;
    Ok(result)
}

async fn refresh_both(db: Arc<Database>) -> Result<(), Error> {
    use axum::{Json, Router, extract::Query, routing::get};
    use hrrdarr::{commands, providers};
    use serde_json::{Value, json};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", listener.local_addr()?);
    let (providers, client) = providers::router_with_refresh(db.clone(), None);
    let app=Router::new().merge(providers).merge(commands::router(db.clone()))
        .route("/api/v2/app/webapiVersion",get(||async{"2.8.3"}))
        .route("/api/v2/torrents/info",get(|Query(q):Query<std::collections::HashMap<String,String>>|async move{
            Json(json!([{"hash":"1111111111111111111111111111111111111111","category":q["category"],"name":"Same download","state":"downloading","progress":0.5,"size":100,"amount_left":50,"dlspeed":1,"upspeed":0,"ratio":0.0}]))
        }));
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let http = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(10))
        .build()?;
    let post = |path: &str, body: Value| {
        http.post(format!("{base}/api/v1/{path}"))
            .header("Content-Type", "application/json")
            .body(body.to_string())
            .send()
    };
    let scope = |category: &str| json!({"category":category,"imported_category":null,"recent_priority":0,"older_priority":1});
    let provider=post("providers",json!({"name":"shared","enabled":true,"priority":1,"credentials":null,
        "settings":{"implementation":"qbittorrent","endpoint":format!("{base}/"),"tv":scope("tv"),"movies":scope("movies")}})).await?.error_for_status()?;
    let provider: Value = serde_json::from_slice(&provider.bytes().await?)?;
    let worker = commands::start_driven(db.clone(), client.clone())
        .await
        .map_err(|e| format!("worker {e:?}"))?;
    assert!(commands::start_driven(db.clone(), client).await.is_err());
    for media in ["tv", "movies"] {
        post("commands",json!({"name":"refresh_downloads","target":{"provider_id":provider["id"],"media_type":media},"provider_revision":provider["revision"],"priority":"high"})).await?.error_for_status()?;
        assert!(
            Box::pin(worker.step())
                .await
                .map_err(|_| "refresh failed")?
        );
        let result = http
            .get(format!(
                "{base}/api/v1/queue?provider_id={}&media_type={media}",
                provider["id"].as_str().unwrap()
            ))
            .send()
            .await?
            .error_for_status()?;
        let queue: Value = serde_json::from_slice(&result.bytes().await?)?;
        assert_eq!(queue["items"][0]["download"]["domain"], media, "{queue}");
    }
    server.abort();
    let _ = server.await;
    Ok(())
}
