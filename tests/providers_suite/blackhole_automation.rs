#[path = "../support/paired_rss_seed.rs"]
mod paired_rss_seed;
use hrrdarr::{commands, db::Database, providers};
use serde_json::{Value, json};
use std::{
    fs,
    os::unix::fs::{PermissionsExt, symlink},
    sync::Arc,
    time::Duration,
};
use uuid::Uuid;

struct Scratch(std::path::PathBuf);
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
struct Server(tokio::task::JoinHandle<()>);
impl Drop for Server {
    fn drop(&mut self) {
        self.0.abort();
    }
}

async fn post(base: &str, path: &str, input: Value, expected: u16) -> Value {
    let response = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(15))
        .build()
        .unwrap()
        .post(format!("{base}{path}"))
        .header("content-type", "application/json")
        .body(input.to_string())
        .send()
        .await
        .unwrap();
    let code = response.status().as_u16();
    let text = response.text().await.unwrap();
    assert_eq!(code, expected, "{path} {text}");
    serde_json::from_str(&text).unwrap()
}

// Independent fixtures share search::restrictions::operation's two process-wide
// permits. A third evaluation returns release_term_busy, surfaced by the
// worker as IterationFailed. Limit only the push and its pending candidate
// dispatch so two fixtures can still submit concurrently.
static RELEASE_SLOTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);

async fn shared(kind: &str) {
    let root = Scratch(std::env::temp_dir().join(format!("handoff-{}", Uuid::new_v4())));
    for parent in ["in", "out"] {
        for category in ["tv", "movies"] {
            let path = root.0.join(parent).join(category);
            fs::create_dir_all(&path).unwrap();
            fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
        }
    }
    let db = Arc::new(Database::open_local(root.0.join("db")).await.unwrap());
    paired_rss_seed::seed(&db).await;
    let (router, client) = providers::router_with_refresh(
        db.clone(),
        Some(Arc::new(
            providers::CredentialKey::from_hex(&"11".repeat(32)).unwrap(),
        )),
    );
    const NZB: &str = r#"<nzb><file subject="test"><segments><segment bytes="1" number="1">stub@example.invalid</segment></segments></file></nzb>"#;
    let app = router
        .merge(commands::router(db.clone()))
        .merge(hrrdarr::search::router(db.clone(), client.clone()))
        .route("/fixture.nzb", axum::routing::get(|| async { NZB }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let _server = Server(tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap()
    }));
    let torrent = kind == "torrentblackhole";
    let pneumatic = kind == "pneumatic";
    let provider = |settings: Value| json!({"name":"local owned","enabled":true,"priority":1,"settings":settings});
    let mut settings = json!({"implementation":kind,"handoff_folder":root.0.join("in"),"watch_folder":root.0.join("out"),"tv":{"category":"tv"},"movies":{"category":"movies"}});
    if torrent {
        settings["save_magnet_files"] = json!(true);
    }
    let download = post(&base, "/api/v1/providers", provider(settings), 201).await;
    let test = post(
        &base,
        &format!(
            "/api/v1/providers/{}/test",
            download["id"].as_str().unwrap()
        ),
        Value::Null,
        200,
    )
    .await;
    // Pneumatic publishes both artifacts. Blackhole only observes its second folder.
    assert_eq!(test["result"]["read_only"], !pneumatic);
    let preview = format!(
        "/api/v1/providers/{}/path-preview",
        download["id"].as_str().unwrap()
    );
    post(
        &base,
        &preview,
        json!({"media_type":"tv","remote_path":root.0.join("out/tv/job/release.mkv")}),
        200,
    )
    .await;
    post(
        &base,
        &preview,
        json!({"media_type":"tv","remote_path":root.0.join("out/movies/job/release.mkv")}),
        400,
    )
    .await;
    let indexer=post(&base,"/api/v1/providers",provider(json!({"implementation":if torrent{"torznab"}else{"newznab"},"endpoint":base,"tv":{"categories":[5030],"anime_categories":[]},"movies":{"categories":[2030]}})),201).await;
    let c = db.connect().await.unwrap();
    if pneumatic {
        for (table, media) in [("series", "tv"), ("movies", "movies")] {
            let library = root.0.join("library").join(media);
            fs::create_dir_all(&library).unwrap();
            c.execute(
                &format!("UPDATE {table} SET path=? WHERE id=1"),
                [library.to_str().unwrap()],
            )
            .await
            .unwrap();
        }
    }
    c.execute(
        "UPDATE download_refresh_schedules SET next_run_at=unixepoch()+3600",
        (),
    )
    .await
    .unwrap();
    let driver = commands::start_driven(db.clone(), client.clone())
        .await
        .unwrap();
    let mut submitted = vec![];
    for (media, title, category, target) in [
        (
            "tv",
            "Harbor.S01E01.1080p.WEB-DL",
            5030,
            json!({"media_type":"tv","series_id":1,"episode_ids":[1]}),
        ),
        (
            "movies",
            "Harbor.2020.1080p.WEB-DL",
            2030,
            json!({"media_type":"movies","movie_id":1}),
        ),
    ] {
        let magnet = format!(
            "magnet:?xt=urn:btih:{}",
            if media == "tv" {
                "a".repeat(40)
            } else {
                "b".repeat(40)
            }
        );
        let locator = if torrent {
            magnet.clone()
        } else {
            format!("{base}/fixture.nzb")
        };
        let body = json!({"request_id":Uuid::new_v4(),"source":{"media_type":media,"indexer_id":indexer["id"],"indexer_revision":1,"client_selection":{"kind":"explicit","provider_id":download["id"],"provider_revision":1}},"target":target,
            "release":{"title":title,"guid":format!("owned-{media}"),"download_url":locator,"category":category,"size_bytes":1073741824,"published_at":"2024-01-01T12:00:00Z"}});
        let release_slot = RELEASE_SLOTS.acquire().await.unwrap();
        let receipt = post(&base, "/api/v1/release-push", body.clone(), 202).await;
        assert_eq!(receipt["status"], "pending", "{receipt}");
        for _ in 0..6 {
            assert!(driver.step().await.unwrap());
            if !fs::read_dir(root.0.join("in").join(media))
                .unwrap()
                .collect::<Vec<_>>()
                .is_empty()
            {
                break;
            }
        }
        drop(release_slot);
        let replay = post(&base, "/api/v1/release-push", body.clone(), 200).await;
        assert_eq!(replay["status"], "observed", "{replay}");
        let handoff = root.0.join("in").join(media);
        let ext = if torrent { "magnet" } else { "nzb" };
        let paths = fs::read_dir(&handoff)
            .unwrap()
            .map(|v| v.unwrap().path())
            .filter(|p| p.extension().is_some_and(|s| s == ext))
            .collect::<Vec<_>>();
        assert_eq!(paths.len(), 1);
        // The receipt token stays the download identity; the public request file is named
        // after the release title for watch-folder clients, and after the token for Pneumatic.
        let marker = fs::read_dir(&handoff)
            .unwrap()
            .map(|v| v.unwrap().path())
            .find(|p| {
                p.file_name()
                    .unwrap()
                    .to_str()
                    .unwrap()
                    .ends_with(".receipt")
            })
            .unwrap();
        let id = marker
            .file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .strip_prefix(".hrrdarr-")
            .unwrap()
            .strip_suffix(".receipt")
            .unwrap()
            .to_owned();
        assert_eq!(
            paths[0].file_stem().unwrap().to_str().unwrap(),
            if pneumatic { id.as_str() } else { title }
        );
        assert_eq!(
            fs::read_to_string(&paths[0]).unwrap(),
            if torrent { magnet.as_str() } else { NZB }
        );
        if pneumatic {
            // The Kodi pointer must survive replay and reference this exact NZB.
            let path = root.0.join("out").join(media).join(format!("{title}.strm"));
            let pointer = url::Url::parse(&fs::read_to_string(path).unwrap()).unwrap();
            assert_eq!(pointer.scheme(), "plugin");
            assert_eq!(pointer.host_str(), Some("plugin.program.pneumatic"));
            let query = pointer
                .query_pairs()
                .into_owned()
                .collect::<std::collections::HashMap<_, _>>();
            assert_eq!(query["mode"], "strm");
            assert_eq!(query["type"], "add_file");
            assert_eq!(query["nzb"], paths[0].to_str().unwrap());
            assert_eq!(query["nzbname"], title);
            // Model a crash after the two no-replace renames but before the
            // final receipt rename. A read-only refresh can verify the pair.
            fs::rename(
                handoff.join(format!(".hrrdarr-{id}.receipt")),
                handoff.join(format!(".hrrdarr-{id}.claim")),
            )
            .unwrap();
        } else {
            // Only the fixture consumer removes its own handoff to simulate pickup.
            fs::remove_file(&paths[0]).unwrap();
        }
        submitted.push((media, body, id, title));
    }
    drop(driver);
    let restart = commands::start_driven(db.clone(), client).await.unwrap();
    for (media, body, id, title) in submitted {
        let replay = post(&base, "/api/v1/release-push", body, 200).await;
        assert_eq!(replay["status"], "observed");
        assert_eq!(
            fs::read_dir(root.0.join("in").join(media)).unwrap().count(),
            // Pneumatic retains both receipt and NZB for Kodi.
            if pneumatic { 2 } else { 1 }
        );
        let path = format!(
            "/api/v1/providers/{}/downloads",
            download["id"].as_str().unwrap()
        );
        let q = json!({"domain":media,"offset":0,"limit":100,"imported":false});
        let page = post(&base, &path, q.clone(), 200).await;
        assert_eq!(page["page"]["items"].as_array().unwrap().len(), 1);
        assert_eq!(page["page"]["items"][0]["hash"], id);
        // A verified STRM is complete, while a consumed watch request awaits output.
        assert_eq!(page["page"]["items"][0]["completed"], pneumatic);
        let mut output = root.0.join("out").join(media).join(&id);
        if pneumatic {
            verify_handoff(&base, &restart, &download, media, &replay, &id).await;
            assert!(
                root.0
                    .join("in")
                    .join(media)
                    .join(format!(".hrrdarr-{id}.claim"))
                    .exists()
            );
            output.set_file_name(format!("{title}.strm"));
            let table = if media == "tv" {
                "episode_files"
            } else {
                "movie_files"
            };
            let mut files = c
                .query(&format!("SELECT path FROM {table}"), ())
                .await
                .unwrap();
            let imported: String = files.next().await.unwrap().unwrap().get(0).unwrap();
            assert!(files.next().await.unwrap().is_none());
            let imported = std::path::Path::new(&imported);
            assert!(imported.starts_with(root.0.join("library").join(media)));
            assert_eq!(imported.extension().unwrap(), "strm");
            assert_eq!(fs::read(imported).unwrap(), fs::read(&output).unwrap());
            fs::remove_file(&output).unwrap();
        }
        symlink(root.0.join("in"), &output).unwrap();
        post(&base, &path, q, 502).await;
    }
}

// A completed pointer should import exactly once across repeated refreshes.
async fn verify_handoff(
    base: &str,
    driver: &commands::Driver,
    provider: &Value,
    media: &str,
    receipt: &Value,
    hash: &str,
) {
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(15))
        .build()
        .unwrap();
    let get = async |path: &str| -> Value {
        let response = client
            .get(format!("{base}/api/v1/{path}"))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 200, "{path}");
        serde_json::from_slice(&response.bytes().await.unwrap()).unwrap()
    };
    let id = provider["id"].as_str().unwrap();
    // Exercise the admission guard with both masters and the policy enabled.
    let policy = get(&format!("download-processing/policies/{id}/{media}")).await;
    assert_eq!(policy["enabled"], true);
    let target = json!({"provider_id": id, "media_type": media});
    let refresh = json!({"name":"refresh_downloads","target":target,"provider_revision":provider["revision"],"priority":"normal"});
    let receipt_id = receipt["id"].as_str().unwrap();
    for _ in 0..2 {
        let command = post(base, "/api/v1/commands", refresh.clone(), 202).await;
        let path = format!("commands/{}", command["id"].as_str().unwrap());
        for _ in 0..6 {
            assert!(driver.step().await.unwrap());
            if get(&path).await["status"] == "succeeded" {
                break;
            }
        }
        let queue = get(&format!("queue?provider_id={id}&media_type={media}")).await;
        assert_eq!(queue["command_id"], command["id"]);
        let item = &queue["items"][0];
        assert_eq!(item["receipt_id"], receipt_id);
        assert_eq!(item["download"]["hash"], hash);
        assert_eq!(item["download"]["completed"], true);
        assert_eq!(item["failed"], false);
        // Publication runs asynchronously; an idle driver can still have an import in flight.
        let path = format!("download-processing?receipt_id={receipt_id}");
        let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
        loop {
            let rows = get(&path).await;
            assert_eq!(rows["total"], 1, "{rows}");
            if rows["items"][0]["status"] == "imported" {
                break;
            }
            assert!(tokio::time::Instant::now() < deadline, "{rows}");
            if !driver.step().await.unwrap() {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }
    }
}

#[tokio::test]
async fn torrent_blackhole_mixed_domains_restart_and_replay() {
    shared("torrentblackhole").await
}
#[tokio::test]
async fn usenet_blackhole_mixed_domains_restart_and_replay() {
    shared("usenetblackhole").await
}

#[tokio::test]
async fn pneumatic_mixed_domains_restart_and_replay() {
    shared("pneumatic").await
}
