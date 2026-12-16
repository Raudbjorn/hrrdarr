//! Real loopback requests into the application routers. The host credential
//! middleware is exercised separately by the installed-host tests.
use axum::Router;
use hrrdarr::{
    api::MediaDomain,
    db::{Database, Error},
    v3,
};
use serde_json::{Value, json};
use std::{path::PathBuf, sync::Arc, time::Duration};

struct Sandbox(PathBuf);
impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
struct Listener(tokio::task::JoinHandle<()>);
impl Drop for Listener {
    fn drop(&mut self) {
        self.0.abort();
    }
}

async fn response(client: &reqwest::Client, url: &str, code: u16) -> Value {
    let reply = client.get(url).send().await.unwrap();
    assert_eq!(reply.status().as_u16(), code, "{url}");
    let text = reply.text().await.unwrap();
    serde_json::from_str(&text).unwrap_or_else(|_| panic!("non-JSON response on {url}"))
}

#[tokio::test]
async fn sonarr_system_reads() -> Result<(), Error> {
    check(true).await
}
#[tokio::test]
async fn radarr_system_reads() -> Result<(), Error> {
    check(false).await
}

async fn check(tv: bool) -> Result<(), Error> {
    let sandbox = Sandbox(std::env::temp_dir().join(format!("v3-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir(&sandbox.0)?;
    let db = Arc::new(Database::open_local(sandbox.0.join("instance.db")).await?);
    let connection = db.connect().await?;
    for (id, media) in [(11i64, "tv"), (12, "movies")] {
        let root = sandbox.0.join(media);
        std::fs::create_dir_all(root.join("unmapped"))?;
        connection
            .execute(
                "INSERT INTO root_folders(id,media_type,path) VALUES(?,?,?)",
                libsql::params![id, media, root.to_string_lossy().into_owned()],
            )
            .await?;
        connection
            .execute(
                "INSERT INTO tags(id,media_type,label) VALUES(?,?,?)",
                libsql::params![id, media, media],
            )
            .await?;
        let changed=connection.execute("UPDATE health_checks SET severity=2,reason='fixture',message=?,wiki_url='https://example.invalid/health',observed_generation=generation,observed_epoch='11111111-1111-4111-8111-111111111111',checked_at=1 WHERE scope=? AND check_key='completed_download_handling'",[media,media]).await?;
        assert_eq!(changed, 1);
    }
    let router = Router::new()
        .nest("/sonarr", v3::router(db.clone(), MediaDomain::Tv))
        .nest("/radarr", v3::router(db.clone(), MediaDomain::Movies));
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let (name, domain, id, foreign, language, source, limit) = if tv {
        ("sonarr", "tv", 11, 12, "Arabic", "television", 1000)
    } else {
        ("radarr", "movies", 12, 11, "Hindi", "tv", 2000)
    };
    let base = format!("http://{}/{name}", socket.local_addr()?);
    let _server = Listener(tokio::spawn(async move {
        axum::serve(socket, router).await.unwrap()
    }));
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .no_proxy()
        .build()?;
    let api = format!("{base}/api/v3");
    let root = sandbox.0.join(domain);
    let path = root.to_str().unwrap();
    let info = response(&client, &format!("{base}/api"), 200).await;
    assert_eq!(info, json!({"current":"v3","deprecated":[]}));
    assert_eq!(
        response(&client, &format!("{base}/ping"), 200).await,
        json!({"status":"OK"})
    );

    let status = response(&client, &format!("{api}/system/status"), 200).await;
    assert_eq!(status["appName"], if tv { "Sonarr" } else { "Radarr" });
    assert_eq!(status["urlBase"], format!("/{name}"));
    assert_eq!(status["databaseType"], "sqLite");
    assert!(status["migrationVersion"].as_i64().unwrap() > 0);
    assert_eq!(status.get("sqliteVersion").is_some(), tv);
    assert!(status.get("apiKey").is_none() && status.get("appData").is_none());

    let graph = client.get(format!("{api}/system/routes")).send().await?;
    assert_eq!(graph.status(), 200);
    assert!(
        graph.headers()["content-type"]
            .to_str()?
            .starts_with("text/plain")
    );
    let routes = graph.text().await?;
    assert!(routes.starts_with("digraph routes"));
    assert!(routes.contains(&format!("GET /{name}/api/v3/system/status")));
    assert!(!routes.contains(if tv { "/radarr/" } else { "/sonarr/" }));
    assert_eq!(
        response(&client, &format!("{api}/system/routes/duplicate"), 200).await,
        json!({})
    );

    let issues = response(&client, &format!("{api}/health"), 200).await;
    assert_eq!(issues.as_array().unwrap().len(), 1);
    assert_eq!(issues[0]["message"], domain);
    assert_eq!(issues[0]["type"], "warning");
    assert_eq!(issues[0]["source"], "ImportMechanismCheck");
    assert_eq!(issues[0]["wikiUrl"], "https://example.invalid/health");
    let disks = response(&client, &format!("{api}/diskspace"), 200).await;
    // Both trees use the same underlying device. Filtering after deduplication
    // would leak the first tree or produce an empty movie inventory.
    assert_eq!(disks.as_array().unwrap().len(), 1);
    assert_eq!(disks[0]["path"], path);
    assert!(disks[0]["totalSpace"].as_u64().unwrap() > 0);
    let roots = response(&client, &format!("{api}/rootfolder"), 200).await;
    assert_eq!(roots.as_array().unwrap().len(), 1);
    assert_eq!(roots[0]["path"], path);
    assert_eq!(roots[0]["accessible"], true);
    assert_eq!(roots[0]["unmappedFolders"][0]["relativePath"], "unmapped");
    assert_eq!(roots[0].get("totalSpace").is_some(), tv);
    let detail = response(&client, &format!("{api}/rootfolder/{id}"), 200).await;
    assert_eq!(detail["path"], path);
    assert_eq!(detail["id"], id);
    assert_eq!(detail.get("totalSpace").is_some(), tv);
    assert_eq!(detail["unmappedFolders"], roots[0]["unmappedFolders"]);

    let spoken = response(&client, &format!("{api}/language"), 200).await;
    let item = response(&client, &format!("{api}/language/26"), 200).await;
    assert_eq!(
        item,
        json!({"id":26,"name":language,"nameLower":language.to_lowercase()})
    );
    assert!(spoken.as_array().unwrap().contains(&item));
    assert_eq!(
        spoken
            .as_array()
            .unwrap()
            .iter()
            .any(|lang| lang["id"] == -1),
        !tv
    );
    let labels = response(&client, &format!("{api}/tag"), 200).await;
    assert_eq!(labels, json!([{"id":id,"label":domain}]));
    assert_eq!(
        response(&client, &format!("{api}/tag/{id}"), 200).await,
        labels[0]
    );

    let sizes = response(&client, &format!("{api}/qualitydefinition"), 200).await;
    let quality = response(&client, &format!("{api}/qualitydefinition/1"), 200).await;
    assert_eq!(quality["quality"]["source"], source);
    assert_eq!(quality["quality"].get("modifier").is_some(), !tv);
    assert!(quality.get("minSize").is_some() && quality.get("min_size").is_none());
    assert!(sizes.as_array().unwrap().contains(&quality));
    assert_eq!(
        response(&client, &format!("{api}/qualitydefinition/limits"), 200).await,
        json!({"min":0,"max":limit})
    );

    // Every implemented read rejects an attempted domain override.
    for endpoint in [
        "api",
        "ping",
        "api/v3/system/status",
        "api/v3/system/routes",
        "api/v3/system/routes/duplicate",
        "api/v3/health",
        "api/v3/diskspace",
        "api/v3/rootfolder",
        "api/v3/rootfolder/11",
        "api/v3/language",
        "api/v3/language/26",
        "api/v3/tag",
        "api/v3/tag/11",
        "api/v3/qualitydefinition",
        "api/v3/qualitydefinition/1",
        "api/v3/qualitydefinition/limits",
    ] {
        let other = if tv { "movies" } else { "tv" };
        let failure = response(
            &client,
            &format!("{base}/{endpoint}?media_type={other}"),
            400,
        )
        .await;
        assert_eq!(failure, json!({"message":"Invalid request"}));
    }
    for endpoint in ["rootfolder", "tag"] {
        response(&client, &format!("{api}/{endpoint}/{foreign}"), 404).await;
    }
    for endpoint in ["rootfolder", "tag", "language", "qualitydefinition"] {
        response(&client, &format!("{api}/{endpoint}/2147483648"), 400).await;
        response(&client, &format!("{api}/{endpoint}/999999"), 404).await;
    }
    Ok(())
}
