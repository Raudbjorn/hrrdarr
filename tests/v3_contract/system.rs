//! Real loopback requests into the application routers. The host credential
//! middleware is exercised separately by the installed-host tests.
mod access;
mod backups;
mod commands;
mod commands_extra;
mod config;
mod extras;
mod library;
mod logs;
#[path = "library/parse.rs"]
mod parse;
mod removal;
mod rescan;
use super::catalog::write;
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
    // An installation problem is stored once and concerns both applications.
    let changed=connection.execute("UPDATE health_checks SET severity=3,reason='system_time',message='clock',wiki_url='https://example.invalid/health',observed_generation=generation,observed_epoch='11111111-1111-4111-8111-111111111111',checked_at=1 WHERE check_key='system_time'",()).await?;
    assert_eq!(changed, 1);
    connection.execute_batch("INSERT INTO release_profiles(id,media_type,name,enabled,required_json,ignored_json,air_date_restriction,air_date_grace_period_days,allow_season_pack_without_all_episodes_aired) VALUES(11,'tv','series',1,'[\"web\"]','[]',1,3,0); INSERT INTO release_profiles(id,media_type,name,enabled,required_json,ignored_json) VALUES(12,'movies','films',1,'[\"disc\"]','[]');").await?;
    let router = Router::new()
        .nest("/sonarr", v3::router(db.clone(), MediaDomain::Tv))
        .nest("/radarr", v3::router(db.clone(), MediaDomain::Movies));
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let (name, domain, id, foreign, language, source, limit) = if tv {
        ("sonarr", "tv", 11, 12, "Arabic", "television", 1000)
    } else {
        ("radarr", "movies", 12, 11, "Hindi", "tv", 2000)
    };
    let other = if tv { "radarr" } else { "sonarr" };
    let other_api = format!("http://{}/{other}/api/v3", socket.local_addr()?);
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
    for key in ["osVersion", "runtimeVersion", "branch", "mode", "buildTime"] {
        assert!(status[key].is_string(), "{key}");
    }
    assert!(status["isDocker"].is_boolean());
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
    assert!(routes.contains(&format!("POST /{name}/api/v3/customfilter")));
    for action in ["restart", "shutdown"] {
        let path = format!("/{name}/api/v3/system/{action}");
        assert!(routes.contains(&format!("POST {path}")));
        assert!(!routes.contains(&format!("GET {path}")));
        // Direct router fixtures have no process control. Only an installed,
        // authenticated host can provide it.
        assert_eq!(
            client
                .post(format!("{api}/system/{action}"))
                .send()
                .await?
                .status(),
            503
        );
        assert_eq!(
            client
                .get(format!("{api}/system/{action}"))
                .send()
                .await?
                .status(),
            405
        );
    }
    // Both mounts now advertise the full pinned V3 manifest. Comparing sets
    // also rejects an invented GET for a write-only path. Feeds live outside V3.
    let prefix = format!("/{name}/api/v3/");
    let reported = routes
        .lines()
        .filter_map(|line| line.split('"').nth(3))
        .filter_map(|edge| edge.split_once(' '))
        .filter_map(|(verb, path)| {
            path.strip_prefix(&prefix)
                .map(|suffix| format!("{verb} /api/v3/{suffix}"))
        })
        .collect::<std::collections::BTreeSet<_>>();
    let mut expected = super::manifest_operations(if tv { "TV" } else { "Movie" });
    // OpenAPI lists only the detail form of optional-ID updates.
    let collections: Vec<_> = expected
        .iter()
        .filter(|op| op.starts_with("PUT "))
        .filter_map(|op| op.strip_suffix("/{id}"))
        .filter(|path| expected.contains(&path.replacen("PUT ", "GET ", 1)))
        .map(str::to_owned)
        .collect();
    expected.extend(collections);
    let difference: Vec<_> = reported.symmetric_difference(&expected).collect();
    assert!(
        difference.is_empty(),
        "route drift for {name} {difference:?}"
    );
    filters(&client, &api, &other_api).await?;
    assert!(!routes.contains(if tv { "/radarr/" } else { "/sonarr/" }));
    assert_eq!(
        response(&client, &format!("{api}/system/routes/duplicate"), 200).await,
        json!({})
    );

    // Saved movie-list snapshots are exposed only on the Radarr application.
    for method in ["GET", "POST"] {
        assert_eq!(
            routes.contains(&format!("{method} /{name}/api/v3/importlist/movie")),
            !tv
        );
    }
    if tv {
        assert_eq!(
            client
                .get(format!("{api}/importlist/movie"))
                .send()
                .await?
                .status(),
            404
        );
    }
    if tv {
        // The TV router has no alias route and returns the framework's empty 404.
        assert_eq!(
            client
                .get(format!("{api}/alttitle?movieId=7"))
                .send()
                .await?
                .status(),
            404
        );
    } else {
        assert!(routes.contains("GET /radarr/api/v3/alttitle"));
        let url = |path: &str| format!("{api}/{path}");
        let conn = &connection;
        conn.execute_batch("INSERT INTO movie_metadata(id,tmdb_id,title,year) VALUES(81,777,'Film',2024),(82,888,'Catalog only',2025);
            INSERT INTO movies(id,metadata_id,path) VALUES(7,81,'/films/Film');").await?;
        conn.execute_batch("INSERT INTO movie_alternative_titles(metadata_id,title) VALUES(81,'Other Film'),(82,'Catalog Alias');").await?;
        let aliases = response(&client, &url("alttitle?movieId=7"), 200).await;
        assert_eq!(aliases[0]["movieMetadataId"], 81);
        assert_eq!(aliases[0]["cleanTitle"], "otherfilm");
        let alias = url(&format!("alttitle/{}", aliases[0]["id"]));
        assert_eq!(response(&client, &alias, 200).await, aliases[0]);
        assert_eq!(
            response(&client, &url("alttitle?movieMetadataId=82"), 200).await[0]["title"],
            "Catalog Alias"
        );
        let all = response(&client, &url("alttitle"), 200).await;
        assert_eq!(all.as_array().unwrap().len(), 2);
        assert_eq!(all[0], aliases[0]);
        assert!(all[0]["sourceType"].is_string());
        assert_eq!(
            response(&client, &url("alttitle?movieId=7&movieMetadataId=82"), 200).await[0],
            all[1]
        );
        // Refresh replaces rows. A retired ID must never resolve to a different title.
        conn.execute_batch("DELETE FROM movie_alternative_titles WHERE metadata_id=81; INSERT INTO movie_alternative_titles(metadata_id,title) VALUES(81,'New Film');").await?;
        response(&client, &alias, 404).await;
        conn.execute_batch(
            "INSERT INTO movie_alternative_titles(metadata_id,title) VALUES(81,'Other Film');",
        )
        .await?;
        assert_eq!(response(&client, &alias, 200).await, aliases[0]);
        response(&client, &url("alttitle?movieId=7&movieId=7"), 400).await;
        // The reference ignores parameters it does not declare, and clients depend on that.
        assert_eq!(
            response(&client, &url("alttitle?movieId=7&scope=tv"), 200).await,
            response(&client, &url("alttitle?movieId=7"), 200).await
        );
        // The limit also applies to detail lookup, even when nonmatching titles are skipped.
        conn.execute_batch("WITH RECURSIVE numbers(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM numbers WHERE n<62) INSERT INTO movie_alternative_titles(metadata_id,title) SELECT 81,'Alias '||n FROM numbers;").await?;
        let full = response(&client, &url("alttitle?movieId=7"), 200).await;
        assert_eq!(full.as_array().unwrap().len(), 64);
        assert_eq!(response(&client, &alias, 200).await, aliases[0]);
        // Migration 0024 normally rejects row 65. Simulate a damaged copy to test read bounds.
        conn.execute_batch("DROP TRIGGER movie_alternative_title_limit; INSERT INTO movie_alternative_titles(metadata_id,title) VALUES(81,'Overflow');").await?;
        response(&client, &url("alttitle?movieId=7"), 503).await;
        response(&client, &alias, 503).await;
    }

    // System storage is shared but these three checks have application-specific contracts.
    let changed=connection.execute("UPDATE health_checks SET severity=2,reason='fixture',message=check_key,wiki_url='https://example.invalid/health',observed_generation=generation,observed_epoch='11111111-1111-4111-8111-111111111111',checked_at=1 WHERE scope='system' AND check_key IN ('release_branch','sqlite_version','password_reset_token')",()).await?;
    assert_eq!(changed, 3);
    let issues = response(&client, &format!("{api}/health"), 200).await;
    let issues = issues.as_array().unwrap();
    // Both get the common clock and domain checks. TV adds reset status, movies add branch and DB.
    assert_eq!(issues.len(), if tv { 3 } else { 4 });
    for (name, expected) in [
        ("password_reset_token", tv),
        ("release_branch", !tv),
        ("sqlite_version", !tv),
    ] {
        assert_eq!(
            issues.iter().any(|issue| issue["message"] == name),
            expected
        );
    }
    let found = |name: &str| issues.iter().find(|issue| issue["source"] == name).unwrap();
    let domain_issue = found("ImportMechanismCheck");
    assert_eq!(domain_issue["message"], domain);
    assert_eq!(domain_issue["type"], "warning");
    assert_eq!(domain_issue["wikiUrl"], "https://example.invalid/health");
    assert_eq!(found("SystemTimeCheck")["message"], "clock");
    let disks = response(&client, &format!("{api}/diskspace"), 200).await;
    // Both trees use the same underlying device. Filtering after deduplication
    // would leak the first tree or produce an empty movie inventory.
    assert_eq!(disks.as_array().unwrap().len(), 1);
    assert_eq!(disks[0]["path"], path);
    assert_eq!(disks[0]["id"], 1);
    assert!(!disks[0]["label"].as_str().unwrap().is_empty());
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

    let flags = response(&client, &format!("{api}/indexerflag"), 200).await;
    assert_eq!(flags[3]["id"], 8);
    assert_eq!(flags[3]["name"], if tv { "Internal" } else { "PTP_Golden" });
    assert_eq!(flags.as_array().unwrap().iter().any(|f| f["id"] == 64), tv);
    let delays = response(&client, &format!("{api}/delayprofile"), 200).await;
    let own_delay = if tv { 1 } else { 2 };
    let delay = response(&client, &format!("{api}/delayprofile/{own_delay}"), 200).await;
    assert_eq!(delays, json!([delay]));
    assert_eq!(delay["preferredProtocol"], "usenet");
    assert_eq!(delay["order"], i32::MAX);
    response(
        &client,
        &format!("{api}/delayprofile/{}", 3 - own_delay),
        404,
    )
    .await;
    let releases = response(&client, &format!("{api}/releaseprofile"), 200).await;
    let release = response(&client, &format!("{api}/releaseprofile/{id}"), 200).await;
    assert_eq!(releases, json!([release]));
    assert_eq!(release["required"][0], if tv { "web" } else { "disc" });
    assert_eq!(release.get("airDateGracePeriod").is_some(), tv);
    response(&client, &format!("{api}/releaseprofile/{foreign}"), 404).await;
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
        "api/v3/indexerflag",
        "api/v3/delayprofile",
        "api/v3/delayprofile/1",
        "api/v3/releaseprofile",
        "api/v3/releaseprofile/11",
    ] {
        let other = if tv { "movies" } else { "tv" };
        let failure = response(
            &client,
            &format!("{base}/{endpoint}?media_type={other}"),
            400,
        )
        .await;
        // Refused before the handler runs, naming the selector instead of a fixed string (#398).
        assert_eq!(failure[0]["propertyName"], "media_type");
        assert_eq!(
            failure[0]["errorMessage"],
            "Unsupported query parameter 'media_type'"
        );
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

async fn filters(client: &reqwest::Client, api: &str, foreign: &str) -> Result<(), Error> {
    let collection = format!("{api}/customfilter");
    let other = format!("{foreign}/customfilter");
    let input = json!({"type":"history","label":"Recent","filters":[{"key":"eventType","type":"equal","value":[2,3]},{"key":"other","value":{"nested":true}}]});
    let mut saved = write(client.post(&collection), input.clone(), 201).await;
    let id = saved["id"].as_i64().unwrap();
    let one = format!("{collection}/{id}");
    let wrong = format!("{other}/{id}");
    assert_eq!(saved["filters"], input["filters"]);
    assert_eq!(response(client, &collection, 200).await, json!([saved]));
    assert_eq!(response(client, &other, 200).await, json!([]));
    response(client, &wrong, 404).await;
    write(client.put(&wrong), saved.clone(), 404).await;
    assert_eq!(client.delete(&wrong).send().await?.status(), 404);
    write(client.post(&collection), input.clone(), 409).await;
    write(client.post(&other), input.clone(), 201).await;
    let mut bad = input.clone();
    bad["filters"] = json!([false]);
    write(client.put(&one), bad, 400).await;
    let mut mismatch = saved.clone();
    mismatch["id"] = json!(id + 1);
    write(client.put(&one), mismatch, 400).await;
    assert_eq!(response(client, &one, 200).await, saved);
    saved["label"] = json!("Updated");
    let changed = write(client.put(&one), saved, 202).await;
    assert_eq!(
        write(client.put(&collection), changed.clone(), 202).await,
        changed
    );
    assert_eq!(changed["label"], "Updated");
    assert_eq!(response(client, &one, 200).await, changed);
    assert_eq!(client.delete(&one).send().await?.status(), 200);
    response(client, &one, 404).await;
    Ok(())
}
