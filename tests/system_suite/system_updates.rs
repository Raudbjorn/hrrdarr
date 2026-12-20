//! Private release fixtures and keys. No inherited deployment settings, external
//! services, package execution, archive extraction or access to an installed DB.
use hrrdarr::{
    db::{Database, Error},
    host::auth::Auth,
};
use ring::{
    digest,
    rand::SystemRandom,
    signature::{Ed25519KeyPair, KeyPair},
};
use serde_json::{Value, json};
use std::{
    fs,
    os::unix::fs::{DirBuilderExt, symlink},
    path::{Path, PathBuf},
    process::Stdio,
    sync::Arc,
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    process::Command,
    time::{sleep, timeout},
};

struct Scratch(PathBuf);
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub(super) fn hex(input: &[u8]) -> String {
    input.iter().map(|b| format!("{b:02x}")).collect()
}

pub(super) fn publish(dir: &Path, key: &Ed25519KeyPair, manifest: &Value) {
    let bytes = serde_json::to_vec(manifest).unwrap();
    fs::write(dir.join("manifest.json"), &bytes).unwrap();
    fs::write(dir.join("manifest.sig"), key.sign(&bytes).as_ref()).unwrap();
}

#[tokio::test]
async fn authenticated_checks_verify_both_artifacts_and_recover_without_installing()
-> Result<(), Error> {
    timeout(Duration::from_secs(90), exercise(true)).await?
}

#[tokio::test]
async fn no_source_never_schedules_or_installs() -> Result<(), Error> {
    timeout(Duration::from_secs(90), exercise(false)).await?
}

async fn exercise(configured: bool) -> Result<(), Error> {
    let scratch =
        Scratch(std::env::temp_dir().join(format!("hrrdarr-updates-{}", uuid::Uuid::new_v4())));
    fs::DirBuilder::new().mode(0o700).create(&scratch.0)?;
    let data = scratch.0.join("data");
    let releases = scratch.0.join("releases");
    fs::create_dir(&data)?;
    fs::create_dir(&releases)?;
    let database = data.join("instance.db");
    Auth::initialize(Arc::new(Database::open_local(&database).await?), true).await?;
    let pkcs8 = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new()).unwrap();
    let key = Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).unwrap();
    let public = hex(key.public_key().as_ref());
    let binary = releases.join("hrrdarr");
    let web = releases.join("web.tar.gz");
    fs::write(&binary, b"binary")?;
    fs::write(&web, b"browser")?;
    let manifest = json!({
        "product":"hrrdarr","format":1,"channel":"stable",
        "target":format!("{}-unknown-linux-gnu",std::env::consts::ARCH),
        "version":"2.0.0",
        "binary_sha256":hex(digest::digest(&digest::SHA256,b"binary").as_ref()),
        "web_sha256":hex(digest::digest(&digest::SHA256,b"browser").as_ref()),
    });
    publish(&releases, &key, &manifest);

    let mut command = Command::new(env!("CARGO_BIN_EXE_hrrdarr"));
    command
        .env_clear()
        .current_dir(&data)
        .env("HOME", &data)
        .env("TMPDIR", &data)
        .env("HRRDARR_DATABASE_PATH", &database)
        .env("HRRDARR_BIND", "127.0.0.1:0")
        .stdout(Stdio::piped())
        .kill_on_drop(true);
    if configured {
        command
            .env("HRRDARR_UPDATE_DIRECTORY", &releases)
            .env("HRRDARR_UPDATE_CHANNEL", "stable")
            .env("HRRDARR_UPDATE_PUBLIC_KEY", &public);
    }
    let mut child = command.spawn()?;
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let origin = loop {
        let line = lines
            .next_line()
            .await?
            .ok_or("worker exited before startup")?;
        assert!(!line.contains(&public));
        if let Some(port) = line.strip_prefix("hrrdarr listening on http://127.0.0.1:") {
            break format!("http://127.0.0.1:{}", port.parse::<u16>()?);
        }
    };
    let http = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .build()?;
    let updates = format!("{origin}/api/v1/system/updates");
    let check = format!("{updates}/check");
    assert_eq!(http.get(&check).send().await?.status(), 401);
    let setup = http
        .post(format!("{origin}/api/v1/auth/setup"))
        .header("origin", &origin)
        .header("content-type", "application/json")
        .body(
            json!({"username":"owner","password":uuid::Uuid::new_v4().to_string(),
            "setup_token":fs::read_to_string(database.with_added_extension("setup"))?.trim()})
            .to_string(),
        )
        .send()
        .await?
        .error_for_status()?;
    let cookie = setup.headers()["set-cookie"]
        .to_str()?
        .split(';')
        .next()
        .unwrap()
        .to_owned();
    let session: Value = serde_json::from_slice(&setup.bytes().await?)?;
    let authenticated = |req: reqwest::RequestBuilder| {
        req.header("origin", &origin)
            .header("cookie", &cookie)
            .header("x-csrf-token", session["csrf_token"].as_str().unwrap())
    };
    let post = |url: &str, body: &str| {
        authenticated(http.post(url))
            .header("content-type", "application/json")
            .body(body.to_string())
            .send()
    };
    assert_eq!(
        post(&check, r#"{"directory":"elsewhere"}"#).await?.status(),
        400
    );
    assert_eq!(
        post(&format!("{check}?install=true"), "{}").await?.status(),
        400
    );
    assert_eq!(post(&check, "[]").await?.status(), 400);
    let mut count = 0;
    let mut completed = async |manual: bool| -> Result<Value, Error> {
        if manual {
            assert_eq!(
                post(&check, "{}").await?.status(),
                if configured { 202 } else { 200 }
            );
        }
        loop {
            let body = authenticated(http.get(&check))
                .send()
                .await?
                .error_for_status()?
                .text()
                .await?;
            assert!(
                !body.contains(&public)
                    && !body.contains("private")
                    && !body.contains(scratch.0.to_str().unwrap())
            );
            let report: Value = serde_json::from_str(&body)?;
            if report["checking"] == false {
                if !configured {
                    assert!(
                        report["unsupported"]
                            .as_str()
                            .unwrap()
                            .contains("No local release source")
                    );
                    assert_eq!(report["history"], json!([]));
                    return Ok(Value::Null);
                }
                if !report["history"].as_array().unwrap().is_empty() {
                    count += 1;
                    assert_eq!(report["history"].as_array().unwrap().len(), count);
                    assert_eq!(report["channel"], "stable");
                    assert_eq!(report["history"][0]["manual"], manual);
                    return Ok(report["history"][0]["result"].clone());
                }
            }
            sleep(Duration::from_millis(20)).await;
        }
    };
    let initial = completed(false).await?;
    if configured {
        assert_eq!(initial, json!({"state":"available","version":"2.0.0"}));
        assert_eq!(
            post(&format!("{updates}/install"), r#"{"version":"2.0.0"}"#)
                .await?
                .status(),
            409
        );
        let other_key = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new()).unwrap();
        let other_key = Ed25519KeyPair::from_pkcs8(other_key.as_ref()).unwrap();
        publish(&releases, &other_key, &manifest);
        assert!(
            completed(true).await?["reason"]
                .as_str()
                .unwrap()
                .contains("signature")
        );
        for (field, value, reason) in [
            ("target", "private-host", "platform"),
            ("channel", "preview", "channel"),
            ("version", "0.0.1", "Downgrade"),
            ("version", "01.2.3", "Invalid release version"),
            ("version", "2.0.0+private", "Invalid release version"),
            ("path", "private-path", "Invalid release manifest"),
        ] {
            let mut other = manifest.clone();
            other[field] = json!(value);
            publish(&releases, &key, &other);
            let result = completed(true).await?;
            assert_eq!(result["state"], "failed");
            assert!(result["reason"].as_str().unwrap().contains(reason));
        }
        publish(&releases, &key, &manifest);
        for (path, bytes, reason) in [
            (&binary, "binary", "Binary"),
            (&web, "browser", "Browser bundle"),
        ] {
            fs::write(path, "tampered")?;
            assert!(
                completed(true).await?["reason"]
                    .as_str()
                    .unwrap()
                    .contains(reason)
            );
            fs::remove_file(path)?;
            let private = data.join("private");
            fs::write(&private, bytes)?;
            symlink(&private, path)?;
            assert!(
                completed(true).await?["reason"]
                    .as_str()
                    .unwrap()
                    .contains(reason)
            );
            fs::remove_file(path)?;
            fs::hard_link(&private, path)?;
            assert!(
                completed(true).await?["reason"]
                    .as_str()
                    .unwrap()
                    .contains(reason)
            );
            fs::remove_file(path)?;
            assert_eq!(fs::read_to_string(private)?, bytes);
            fs::write(path, bytes)?;
        }
        let mut current = manifest.clone();
        current["version"] = json!(env!("CARGO_PKG_VERSION"));
        publish(&releases, &key, &current);
        assert_eq!(completed(true).await?["state"], "current");
        publish(&releases, &key, &manifest);
        assert_eq!(completed(true).await?, initial);
    } else {
        assert_eq!(completed(true).await?, Value::Null);
    }
    // These use the actual worker and check slot, including the disabled-source case.
    let tasks = format!("{origin}/api/v1/system/tasks");
    let read = async |url: &str| -> Result<Value, Error> {
        let response = authenticated(http.get(url))
            .send()
            .await?
            .error_for_status()?;
        Ok(serde_json::from_slice(&response.bytes().await?)?)
    };
    if !configured {
        assert_eq!(
            authenticated(http.get(format!("{tasks}/releases")))
                .send()
                .await?
                .status(),
            404
        );
    }
    let task = if configured {
        "releases"
    } else {
        // Command retention is the five-minute trim job, independent of daily orphan cleanup.
        "trim-commands"
    };
    let url = format!("{tasks}/{task}");
    let schedule = read(&url).await?;
    let body = json!({"revision":schedule["revision"]}).to_string();
    let accepted = post(&format!("{url}/run"), &body).await?;
    assert_eq!(accepted.status(), 202);
    let run: Value = serde_json::from_slice(&accepted.bytes().await?)?;
    let receipt = format!("{url}/runs/{}", run["id"].as_str().unwrap());
    let result = tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            let status = read(&receipt).await?;
            if !status["completed_at"].is_null() {
                return Ok::<_, Error>(status);
            }
            sleep(Duration::from_millis(50)).await;
        }
    })
    .await??;
    assert_eq!(result["id"], run["id"]);
    assert_ne!(result["id"], schedule["command"]["id"]);
    assert_eq!(result["status"], "succeeded", "{result}");
    assert!(result["detail"].as_str().unwrap().contains(if configured {
        "2.0.0"
    } else {
        "rows pruned"
    }));
    // Both manual operations advance their own persisted deadline from completion.
    let interval = if configured { 21600 } else { 300 };
    assert_eq!(schedule["interval_seconds"], interval);
    assert_eq!(result["priority"], "high");
    assert_eq!(
        read(&url).await?["next_run_at"].as_i64().unwrap(),
        result["completed_at"].as_i64().unwrap() + interval
    );
    let info: Value = serde_json::from_slice(
        &authenticated(http.get(&updates))
            .send()
            .await?
            .error_for_status()?
            .bytes()
            .await?,
    )?;
    assert_eq!(info["installable"], false);
    assert_eq!(info["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(info["observations"].as_array().unwrap().len(), 1);
    assert_eq!(fs::read(binary)?, b"binary");
    assert_eq!(fs::read(web)?, b"browser");
    child.kill().await?;
    Ok(())
}
