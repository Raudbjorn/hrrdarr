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
            let (mut peer, _) = metadata.accept().await?;
            let mut buf = [0; 4096];
            assert!(peer.read(&mut buf).await? > 0);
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
