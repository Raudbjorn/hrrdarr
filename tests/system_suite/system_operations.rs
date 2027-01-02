//! Private process fixtures. No inherited operator configuration or network peers.
use hrrdarr::{
    db::{Database, Error},
    host::auth::Auth,
};
use serde_json::{Value, json};
use std::{
    os::{fd::OwnedFd, unix::fs::DirBuilderExt},
    path::PathBuf,
    process::Stdio,
    sync::Arc,
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, UnixStream},
    process::Command,
    time::timeout,
};

struct Scratch(PathBuf);
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[tokio::test]
async fn restart_waits_for_the_supervisor_and_confirms_the_decision() -> Result<(), Error> {
    timeout(Duration::from_secs(90), exercise(true)).await?
}

#[tokio::test]
async fn late_ack_cannot_turn_a_busy_shutdown_into_a_restart() -> Result<(), Error> {
    timeout(Duration::from_secs(90), exercise(false)).await?
}

async fn exercise(acknowledge: bool) -> Result<(), Error> {
    let scratch =
        Scratch(std::env::temp_dir().join(format!("hrrdarr-lifecycle-{}", uuid::Uuid::new_v4())));
    std::fs::DirBuilder::new().mode(0o700).create(&scratch.0)?;
    let database = scratch.0.join("instance.db");
    Auth::initialize(Arc::new(Database::open_local(&database).await?), true).await?;
    let (mut control, stdin) = UnixStream::pair()?;
    let metadata = TcpListener::bind("127.0.0.1:0").await?;
    let mut command = Command::new(env!("CARGO_BIN_EXE_hrrdarr"));
    command
        .env_clear()
        .current_dir(&scratch.0)
        .env("HOME", &scratch.0)
        .env("TMPDIR", &scratch.0)
        .env("HRRDARR_DATABASE_PATH", &database)
        .env("HRRDARR_BIND", "127.0.0.1:0")
        .arg("--supervised")
        .stdin(Stdio::from(OwnedFd::from(stdin.into_std()?)))
        .stdout(Stdio::piped())
        .kill_on_drop(true);
    if cfg!(debug_assertions) {
        command.env(
            "HRRDARR_TEST_METADATA_ORIGIN",
            format!("http://{}/", metadata.local_addr()?),
        );
    }
    let mut worker = command.spawn()?;
    drop(command);
    let mut lines = BufReader::new(worker.stdout.take().unwrap()).lines();
    let mut fixture = false;
    let origin = loop {
        let line = lines
            .next_line()
            .await?
            .ok_or("worker exited before listening")?;
        if line == "event=metadata_fixture_enabled" {
            fixture = true;
        }
        if let Some(url) = line.strip_prefix("hrrdarr listening on http://127.0.0.1:") {
            break format!("http://127.0.0.1:{}", url.parse::<u16>()?);
        }
    };
    assert_eq!(fixture, cfg!(debug_assertions));
    let http = reqwest::Client::builder()
        .timeout(Duration::from_secs(20))
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .build()?;
    let setup = http.post(format!("{origin}/api/v1/auth/setup"))
        .header("origin", &origin).header("content-type", "application/json")
        .body(json!({
            "username":"owner",
            "password":uuid::Uuid::new_v4().to_string(),
            "setup_token":std::fs::read_to_string(database.with_added_extension("setup"))?.trim(),
        }).to_string()).send().await?.error_for_status()?;
    let cookie = setup.headers()["set-cookie"]
        .to_str()?
        .split(';')
        .next()
        .unwrap()
        .to_owned();
    let session: Value = serde_json::from_slice(&setup.bytes().await?)?;
    let authenticated = |r: reqwest::RequestBuilder| {
        r.header("origin", &origin)
            .header("cookie", &cookie)
            .header("x-csrf-token", session["csrf_token"].as_str().unwrap())
    };
    let system = format!("{origin}/api/v1/system");
    let available = || authenticated(http.get(format!("{system}/restart/available"))).send();
    let restart = || authenticated(http.post(format!("{system}/restart"))).send();
    assert_eq!(available().await?.error_for_status()?.text().await?, "true");
    assert_eq!(
        authenticated(http.post(format!("{system}/shutdown?extra=true")))
            .send()
            .await?
            .status(),
        400
    );

    if acknowledge {
        // A restart is accepted only after the private supervisor replies.
        let mut response = Box::pin(restart());
        tokio::select! {
            _=&mut response => panic!("restart answered before supervisor acknowledgement"),
            request=control.read_u8()=>assert_eq!(request?, 1),
        }
        control.write_u8(2).await?;
        assert_eq!(control.read_u8().await?, 3);
        assert_eq!(response.await?.error_for_status()?.text().await?, "true");
    } else {
        assert_eq!(restart().await?.status(), 503);
        assert_eq!(control.read_u8().await?, 1);
        // A late reply must have no effect, even if the socket write succeeds.
        let _ = control.write_u8(2).await;
        assert_eq!(
            available().await?.error_for_status()?.text().await?,
            "false"
        );
        assert_eq!(restart().await?.status(), 503);

        // Hold a real API request in a local catalogue peer until the stop is
        // acknowledged. A release binary does not permit a fixture origin.
        let lookup = if fixture {
            let req =
                authenticated(http.get(format!("{origin}/api/v1/tv/series/lookup?term=Fixture")));
            let request = tokio::spawn(req.send());
            // The startup scene refresh can reach the shared fixture before the lookup.
            // Only hold the lookup across shutdown, answering earlier background reads.
            let peer = loop {
                let (mut peer, _) = metadata.accept().await?;
                let mut line = String::new();
                BufReader::new(&mut peer).read_line(&mut line).await?;
                if line.starts_with("GET /search/") {
                    break peer;
                }
                peer.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n[]").await?;
            };
            Some((request, peer))
        } else {
            None
        };
        assert_eq!(
            authenticated(http.post(format!("{system}/shutdown")))
                .send()
                .await?
                .error_for_status()?
                .text()
                .await?,
            "true"
        );
        if let Some((request, mut peer)) = lookup {
            assert!(
                worker.try_wait()?.is_none(),
                "shutdown abandoned an in-flight read"
            );
            peer.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n[]").await?;
            assert_eq!(request.await??.status(), 200);
        }
    }
    assert!(worker.wait().await?.success());
    if !acknowledge {
        let mut remaining = Vec::new();
        // Closing a socket with an unread delayed ACK may reset the stream.
        if let Err(e) = control.read_to_end(&mut remaining).await {
            assert_eq!(e.kind(), std::io::ErrorKind::ConnectionReset);
        }
        assert!(remaining.is_empty(), "shutdown sent a restart confirmation");
    }
    // The worker released exclusive ownership before a replacement can start.
    Database::open_local(&database).await?;
    Ok(())
}

#[cfg(all(target_os = "linux", target_env = "gnu"))]
mod installs {
    use super::*;
    use crate::system_updates::{hex, publish};
    use flate2::{Compression, write::GzEncoder};
    use ring::{
        digest,
        rand::SystemRandom,
        signature::{Ed25519KeyPair, KeyPair},
    };
    use std::{fs, os::unix::fs::PermissionsExt};
    use tokio::{io::Lines, process::ChildStdout};

    const VERSION: &str = "1.2.3";
    const INDEX: &str = r#"<head><link href="/assets/main-abcdefgh.css"></head><script src="/assets/main-abcdefgh.js"></script>"#;
    const TRIAL: &[u8] = br#"#!/bin/sh
[ "$1" = --trial ] || exit 1
printf 'uncommitted migration' > "$HRRDARR_DATABASE_PATH"
echo event=fixture_trial
if [ -f interrupt ]; then read -r _; fi
exit 1
"#;

    struct Install {
        root: Scratch,
        database: PathBuf,
        source: PathBuf,
        application: PathBuf,
        command: Command,
        key: Ed25519KeyPair,
        password: String,
    }

    struct Session {
        http: reqwest::Client,
        origin: String,
        cookie: String,
        csrf: String,
    }

    impl Session {
        fn request(&self, path: &str, body: Option<Value>) -> reqwest::RequestBuilder {
            let url = format!("{}/api/v1/system/{path}", self.origin);
            match body {
                None => self.http.get(url),
                Some(body) => self
                    .http
                    .post(url)
                    .header("content-type", "application/json")
                    .body(body.to_string()),
            }
            .header("origin", &self.origin)
            .header("cookie", &self.cookie)
            .header("x-csrf-token", &self.csrf)
        }
        async fn report(&self) -> Result<Value, Error> {
            loop {
                let res = self
                    .request("updates/check", None)
                    .send()
                    .await?
                    .error_for_status()?;
                let data: Value = serde_json::from_slice(&res.bytes().await?)?;
                if data["checking"] == false && !data["history"][0].is_null() {
                    return Ok(data);
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        }
        async fn install(&self, body: Value) -> Result<u16, Error> {
            Ok(self
                .request("updates/install", Some(body))
                .send()
                .await?
                .status()
                .as_u16())
        }
        async fn stop(&self) -> Result<(), Error> {
            self.request("shutdown", Some(json!({})))
                .send()
                .await?
                .error_for_status()?;
            Ok(())
        }
    }
    type Output = Lines<BufReader<ChildStdout>>;
    impl Install {
        fn new() -> Result<Self, Error> {
            let root = Scratch(
                std::env::temp_dir().join(format!("hrrdarr-install-{}", uuid::Uuid::new_v4())),
            );
            let application = root.0.join("app");
            let data = root.0.join("data");
            let source = root.0.join("signed");
            let web = application.join("web");
            let database = data.join("instance.db");
            for path in [
                &root.0,
                &application,
                &data,
                &source,
                &web,
                &web.join("assets"),
            ] {
                fs::DirBuilder::new().mode(0o700).create(path)?;
            }
            let exe = application.join("hrrdarr");
            fs::copy(env!("CARGO_BIN_EXE_hrrdarr"), &exe)?;
            fs::set_permissions(&exe, fs::Permissions::from_mode(0o700))?;
            let mut archive = tar::Builder::new(GzEncoder::new(
                fs::File::create(source.join("web.tar.gz"))?,
                Compression::fast(),
            ));
            for (path, body) in [
                ("index.html", INDEX),
                ("assets/main-abcdefgh.js", "/* app */"),
                ("assets/main-abcdefgh.css", "body {}"),
            ] {
                fs::write(web.join(path), format!("{body}<!--original-->"))?;
                let mut header = tar::Header::new_ustar();
                header.set_mode(0o600);
                header.set_size(body.len() as u64);
                header.set_cksum();
                archive.append_data(&mut header, format!("web/{path}"), body.as_bytes())?;
            }
            archive.into_inner()?.finish()?;
            let bytes = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new()).unwrap();
            let key = Ed25519KeyPair::from_pkcs8(bytes.as_ref()).unwrap();
            let mut command = Command::new(exe);
            command
                .arg("--supervise")
                .env_clear()
                .current_dir(&data)
                .env("HOME", &data)
                .env("TMPDIR", &data)
                .env("HRRDARR_BIND", "127.0.0.1:0")
                // The trial must honor the allowed hostname even when the bound IP is excluded.
                .env("HRRDARR_ALLOWED_HOSTS", "localhost")
                .env("HRRDARR_DATABASE_PATH", &database)
                .env("HRRDARR_UPDATE_PUBLIC_KEY", hex(key.public_key().as_ref()))
                .env("HRRDARR_UPDATE_CHANNEL", "stable")
                .env("HRRDARR_UPDATE_DIRECTORY", &source)
                .stdout(Stdio::piped())
                .kill_on_drop(true);
            Ok(Self {
                root,
                database,
                application,
                source,
                command,
                key,
                password: uuid::Uuid::new_v4().to_string(),
            })
        }
        fn sign(&self, version: &str) -> Result<(), Error> {
            let hash = |name: &str| -> Result<String, Error> {
                use std::io::Read;
                let mut file = fs::File::open(self.source.join(name))?;
                let mut hash = digest::Context::new(&digest::SHA256);
                let mut data = [0; 65536];
                loop {
                    let n = file.read(&mut data)?;
                    if n == 0 {
                        return Ok(hex(hash.finish().as_ref()));
                    }
                    hash.update(&data[..n]);
                }
            };
            publish(
                &self.source,
                &self.key,
                &json!({"format":1,"product":"hrrdarr","channel":"stable","version":version,
                "target":format!("{}-unknown-linux-gnu",std::env::consts::ARCH),
                "release_date":"2027-01-01T00:00:00Z","changes":{"new":["Signed upgrade"]},
                "binary_sha256":hash("hrrdarr")?,"web_sha256":hash("web.tar.gz")?}),
            );
            Ok(())
        }
        fn launch(&mut self) -> Result<(tokio::process::Child, Output), Error> {
            let mut worker = self.command.spawn()?;
            let lines = BufReader::new(worker.stdout.take().unwrap()).lines();
            Ok((worker, lines))
        }
        async fn session(&self, lines: &mut Output, setup: bool) -> Result<Session, Error> {
            let origin = loop {
                let line = lines
                    .next_line()
                    .await?
                    .ok_or("application failed to start")?;
                assert!(!line.contains(self.root.0.to_str().unwrap()));
                if let Some(url) = line.strip_prefix("hrrdarr listening on http://127.0.0.1:") {
                    break format!("http://localhost:{}", url.parse::<u16>()?);
                }
            };
            let http = reqwest::Client::builder()
                .resolve("localhost", "127.0.0.1:0".parse()?)
                .timeout(Duration::from_secs(20))
                .redirect(reqwest::redirect::Policy::none())
                .no_proxy()
                .build()?;
            let mut body = json!({"username":"owner","password":self.password});
            let action = if setup {
                body["setup_token"] =
                    json!(fs::read_to_string(self.database.with_added_extension("setup"))?.trim());
                "setup"
            } else {
                "login"
            };
            let response = http
                .post(format!("{origin}/api/v1/auth/{action}"))
                .header("origin", &origin)
                .header("content-type", "application/json")
                .body(body.to_string())
                .send()
                .await?
                .error_for_status()?;
            let cookie = response.headers()["set-cookie"]
                .to_str()?
                .split(';')
                .next()
                .unwrap()
                .to_owned();
            let session: Value = serde_json::from_slice(&response.bytes().await?)?;
            let csrf = session["csrf_token"].as_str().unwrap().to_owned();
            Ok(Session {
                origin,
                http,
                cookie,
                csrf,
            })
        }
    }

    #[tokio::test]
    async fn rejected_archive_failed_trial_and_interrupted_swap_keep_the_matching_database()
    -> Result<(), Error> {
        timeout(Duration::from_secs(150), async {
            let mut fixture = Install::new()?;
            let keys = [
                uuid::Uuid::new_v4().simple().to_string(),
                uuid::Uuid::new_v4().simple().to_string(),
            ];
            fixture
                .command
                .env("HRRDARR_SONARR_API_KEY", &keys[0])
                .env("HRRDARR_RADARR_API_KEY", &keys[1]);
            let binary = fixture.source.join("hrrdarr");
            fs::write(&binary, TRIAL)?;
            fixture.sign(VERSION)?;
            let (mut launcher, mut lines) = fixture.launch()?;
            let session = fixture.session(&mut lines, true).await?;
            let report = session.report().await?;
            assert_eq!(report["history"][0]["result"]["state"], "available");
            assert!(report["install_unavailable"].is_null(), "{report}");
            assert_eq!(report["installations"], json!([]));
            let install = json!({"version":VERSION});
            let status: Value = serde_json::from_slice(
                &session
                    .request("updates", None)
                    .send()
                    .await?
                    .error_for_status()?
                    .bytes()
                    .await?,
            )?;
            assert_eq!(status["installable"], true);
            let key = session
                .http
                .post(format!("{}/api/v1/auth/keys/native/rotate", session.origin))
                .header("origin", &session.origin)
                .header("cookie", &session.cookie)
                .header("x-csrf-token", &session.csrf)
                .header("content-type", "application/json")
                .body(json!({"expected_revision":0}).to_string())
                .send()
                .await?
                .error_for_status()?;
            let issued: Value = serde_json::from_slice(&key.bytes().await?)?;
            let api_only = session
                .http
                .post(format!("{}/api/v1/system/updates/install", session.origin))
                .header("x-api-key", issued["key"].as_str().unwrap())
                .header("content-type", "application/json")
                .body(install.to_string())
                .send()
                .await?;
            assert_eq!(api_only.status(), 403);
            assert_eq!(session.install(json!([VERSION])).await?, 400);
            assert_eq!(
                session
                    .http
                    .post(format!("{}/api/v1/system/updates/install", session.origin))
                    .header("origin", &session.origin)
                    .send()
                    .await?
                    .status(),
                401
            );
            assert_eq!(
                session
                    .install(json!({"version":VERSION,"source":"/other"}))
                    .await?,
                400
            );
            assert_eq!(session.install(json!({"version":"0.0.1"})).await?, 409);
            // A previously valid offer does not authorize a now read-only target.
            fs::set_permissions(&fixture.application, fs::Permissions::from_mode(0o500))?;
            assert!(session.report().await?["install_unavailable"].is_string());
            assert_eq!(session.install(install.clone()).await?, 409);
            assert!(!fixture.application.join(".hrrdarr-updates").try_exists()?);
            fs::set_permissions(&fixture.application, fs::Permissions::from_mode(0o700))?;

            // Changing the artifact after a good check must fail before a trial.
            fs::write(&binary, b"changed")?;
            assert_eq!(session.install(install.clone()).await?, 202);
            let session = fixture.session(&mut lines, false).await?;
            let report = session.report().await?;
            assert_eq!(report["installations"][0]["state"], "failed", "{report}");
            assert_eq!(report["history"][0]["result"]["state"], "failed");
            assert_eq!(session.install(install.clone()).await?, 409);
            assert!(
                !fixture
                    .database
                    .with_file_name("Backups/update")
                    .try_exists()?
            );
            fs::write(&binary, TRIAL)?;
            session
                .request("updates/check", Some(json!({})))
                .send()
                .await?
                .error_for_status()?;
            assert_eq!(
                session.report().await?["history"][0]["result"]["state"],
                "available"
            );
            let mut session = session;
            for interrupted in [false, true] {
                if interrupted {
                    fs::write(fixture.database.with_file_name("interrupt"), b"")?;
                }

                assert_eq!(
                    session.report().await?["history"][0]["result"]["state"],
                    "available"
                );
                // Each V3 application must select the signed offer and reach the same
                // failed-trial rollback path as a native installation.
                let (mount, key) = if interrupted {
                    ("radarr", &keys[1])
                } else {
                    ("sonarr", &keys[0])
                };
                let api = format!("{}/{mount}/api/v3", session.origin);
                let offers: Value = serde_json::from_slice(
                    &session
                        .http
                        .get(format!("{api}/update"))
                        .header("x-api-key", key)
                        .send()
                        .await?
                        .error_for_status()?
                        .bytes()
                        .await?,
                )?;
                let offer = &offers[0];
                assert_eq!(offer["version"], VERSION);
                assert_eq!(offer["branch"], "stable");
                assert_eq!(offer["releaseDate"], "2027-01-01T00:00:00Z");
                assert_eq!(offer["changes"]["new"][0], "Signed upgrade");
                assert_eq!(offer["hash"].as_str().unwrap().len(), 64);
                assert_eq!(offer["latest"], true);
                assert_eq!(offer["installable"], true);
                assert_eq!(offers[1]["installed"], true);
                let response = session
                    .http
                    .post(format!("{api}/command"))
                    .header("x-api-key", key)
                    .header("origin", &session.origin)
                    .header("cookie", &session.cookie)
                    .header("x-csrf-token", &session.csrf)
                    .header("content-type", "application/json")
                    .body(json!({"name":"ApplicationUpdate","version":VERSION}).to_string())
                    .send()
                    .await?;
                assert_eq!(response.status(), 201);
                loop {
                    let line = lines.next_line().await?.ok_or("no trial reached")?;
                    if line == "event=fixture_trial" {
                        break;
                    }
                    assert!(
                        !line.contains("listening") && !line.contains("phase=BackupFailed"),
                        "unexpected {line}"
                    );
                }
                if interrupted {
                    assert_eq!(fs::read(&fixture.database)?, b"uncommitted migration");
                    launcher.kill().await?;
                    assert!(lines.next_line().await?.is_none());
                    (launcher, lines) = fixture.launch()?;
                }
                session = fixture.session(&mut lines, false).await?;
                assert_eq!(
                    session.report().await?["installations"][0]["state"],
                    "restored"
                );
            }
            let report = session.report().await?;
            let log = report["installations"].as_array().unwrap();
            assert_eq!(
                log.iter()
                    .map(|v| v["state"].as_str().unwrap())
                    .collect::<Vec<_>>(),
                ["restored", "restored", "failed"]
            );
            assert!(
                session
                    .http
                    .get(&session.origin)
                    .send()
                    .await?
                    .text()
                    .await?
                    .contains("<!--original-->")
            );
            assert!(fixture.database.with_file_name("Backups/update").is_dir());
            session.stop().await?;
            assert!(launcher.wait().await?.success());
            Ok(())
        })
        .await?
    }

    // An opt-in second build exercises version comparison without a test-only
    // override for the running version in the installed server.
    #[tokio::test]
    #[ignore = "requires HRRDARR_TEST_UPGRADE_BINARY pointing to a separate hrrdarr 1.2.3 build"]
    async fn signed_upgrade_commits_once_and_survives_a_cold_start() -> Result<(), Error> {
        let exercise = async {
            let mut fixture = Install::new()?;
            let candidate =
                std::env::var_os("HRRDARR_TEST_UPGRADE_BINARY").ok_or("missing 1.2.3 fixture")?;
            fs::copy(candidate, fixture.source.join("hrrdarr"))?;
            fixture.sign(VERSION)?;
            // An inert outbox consumer enables recording without contacting any service.
            {
                let db = Database::open_local(&fixture.database).await?;
                db.connect().await?.execute_batch(
                    "INSERT INTO notifications(id,name,implementation,settings_json,created_at,updated_at)
                       VALUES('abcdabcd-1234-1234-1234-123456789abc','fixture','inert','{}',0,0);
                     INSERT INTO notification_scopes(notification_id,media_type,on_application_update)
                       SELECT id,'tv',1 FROM notifications;"
                ).await?;
            }
            let (mut parent, mut lines) = fixture.launch()?;
            let session = fixture.session(&mut lines, true).await?;
            assert_eq!(
                session.report().await?["history"][0]["result"]["state"],
                "available"
            );
            assert_eq!(session.install(json!({"version":VERSION})).await?, 202);
            for restart in [false, true] {
                if restart {
                    (parent, lines) = fixture.launch()?;
                }
                let session = fixture.session(&mut lines, false).await?;
                let report = session.report().await?;
                assert_eq!(report["installations"][0]["state"], "installed", "{report}");
                assert_eq!(report["installations"].as_array().unwrap().len(), 1);
                assert_eq!(report["history"][0]["result"]["state"], "current");
                assert_eq!(session.install(json!({"version":VERSION})).await?, 409);
                let html = session
                    .http
                    .get(&session.origin)
                    .send()
                    .await?
                    .error_for_status()?
                    .text()
                    .await?;
                assert!(html.contains("hrrdarr-auth") && !html.contains("<!--original-->"));
                let status: Value = serde_json::from_slice(
                    &session
                        .request("updates", None)
                        .send()
                        .await?
                        .error_for_status()?
                        .bytes()
                        .await?,
                )?;
                assert_eq!(status["version"], VERSION);
                // A later rollback must select the installed slot, not the bootstrap version.
                let session = if restart {
                    fs::write(fixture.source.join("hrrdarr"), TRIAL)?;
                    fixture.sign("2.0.0")?;
                    session
                        .request("updates/check", Some(json!({})))
                        .send()
                        .await?
                        .error_for_status()?;
                    assert_eq!(
                        session.report().await?["history"][0]["result"]["version"],
                        "2.0.0"
                    );
                    assert_eq!(session.install(json!({"version":"2.0.0"})).await?, 202);
                    let restored = fixture.session(&mut lines, false).await?;
                    let report = restored.report().await?;
                    assert_eq!(report["installations"][0]["state"], "restored");
                    assert_eq!(report["installations"][0]["previous_version"], VERSION);
                    assert_eq!(report["installations"][1]["state"], "installed");
                    assert!(
                        !restored
                            .http
                            .get(&restored.origin)
                            .send()
                            .await?
                            .error_for_status()?
                            .text()
                            .await?
                            .contains("<!--original-->")
                    );
                    restored
                } else {
                    session
                };
                session.stop().await?;
                assert!(parent.wait().await?.success());
            }
            let db = libsql::Builder::new_local(&fixture.database)
                .flags(libsql::OpenFlags::SQLITE_OPEN_READ_ONLY)
                .build()
                .await?;
            let row=db.connect()?.query("SELECT count(*),json_extract(payload_json,'$.new_version') FROM notification_events WHERE kind='application_update' AND scope='system'",()).await?.next().await?.unwrap();
            assert_eq!(
                (row.get::<i64>(0)?, row.get::<String>(1)?),
                (1, VERSION.to_owned())
            );
            Ok(())
        };
        timeout(Duration::from_secs(180), exercise).await?
    }
}

#[tokio::test]
async fn server_flags_apply_before_database_open() -> Result<(), Error> {
    let dir = Scratch(std::env::temp_dir().join(format!("hrr-cli-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir(&dir.0)?;
    let mut command = Command::new(env!("CARGO_BIN_EXE_hrrdarr"));
    command.env_clear().current_dir(&dir.0).kill_on_drop(true);
    let version = command.arg("--version").output().await?;
    assert!(version.status.success());
    assert!(String::from_utf8(version.stdout)?.contains(env!("CARGO_PKG_VERSION")));
    for (args, valid) in [
        (&["--help"][..], true),
        (&["--port", "65536"], false),
        (&["--unknown"], false),
    ] {
        let out = Command::new(env!("CARGO_BIN_EXE_hrrdarr"))
            .args(args)
            .env_clear()
            .current_dir(&dir.0)
            .kill_on_drop(true)
            .output()
            .await?;
        assert_eq!(out.status.success(), valid);
    }
    assert!(std::fs::read_dir(&dir.0)?.next().is_none());
    std::fs::create_dir(dir.0.join("data"))?;
    let port = TcpListener::bind("127.0.0.1:0").await?.local_addr()?.port();
    let mut worker = Command::new(env!("CARGO_BIN_EXE_hrrdarr"))
        .args([
            "--data",
            "data",
            "--host",
            "127.0.0.1",
            "--port",
            &port.to_string(),
            "--nobrowser",
        ])
        .env_clear()
        .current_dir(&dir.0)
        .env("HOME", &dir.0)
        .env("HRRDARR_BIND", "127.0.0.2:0")
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;
    let mut lines = BufReader::new(worker.stdout.take().unwrap()).lines();
    timeout(Duration::from_secs(90), async {
        while let Some(line) = lines.next_line().await? {
            if line.contains(&format!("listening on http://127.0.0.1:{port}")) {
                return Ok::<_, Error>(());
            }
        }
        Err("server did not bind requested endpoint".into())
    })
    .await??;
    worker.kill().await?;
    assert!(dir.0.join("data/hrrdarr.db").is_file());
    assert!(!dir.0.join("hrrdarr.db").exists());
    Ok(())
}
