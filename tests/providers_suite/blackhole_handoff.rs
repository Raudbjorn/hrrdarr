#[path = "../support/paired_rss_seed.rs"]
mod paired_rss_seed;

use hrrdarr::{commands, db::Database, providers};
use reqwest::Method;
use serde_json::{Value, json};
use std::{
    fs,
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use uuid::Uuid;

const NZB: &str =
    "<nzb><file><segments><segment>part@example.invalid</segment></segments></file></nzb>";
const MAGNET: &str = "magnet:?xt=urn:btih:1234567890123456789012345678901234567890";

// A third simultaneous release evaluation is refused, not queued.
static SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

struct Folders(PathBuf);
impl Folders {
    fn new() -> Self {
        let root = Self(std::env::temp_dir().join(format!("watch-folder-{}", Uuid::new_v4())));
        for path in ["handoff/tv", "handoff/movies", "watch/tv", "watch/movies"] {
            let dir = root.0.join(path);
            fs::create_dir_all(&dir).unwrap();
            fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).unwrap();
        }
        root
    }
}
impl Drop for Folders {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct Worker {
    db: Arc<Database>,
    driver: commands::Driver,
    origin: String,
    http: reqwest::Client,
    stop: tokio::sync::oneshot::Sender<()>,
    server: tokio::task::JoinHandle<()>,
}

impl Worker {
    async fn open(root: &Path) -> Self {
        let db = Arc::new(Database::open_local(root.join("db")).await.unwrap());
        let key = Arc::new(providers::CredentialKey::from_hex(&"11".repeat(32)).unwrap());
        let (router, client) = providers::router_with_refresh(db.clone(), Some(key));
        let router = router
            .merge(commands::router(db.clone()))
            .merge(hrrdarr::search::router(db.clone(), client.clone()))
            .route("/job.nzb", axum::routing::get(|| async { NZB }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let (stop, stopped) = tokio::sync::oneshot::channel();
        let server = tokio::spawn(async move {
            axum::serve(listener, router)
                .with_graceful_shutdown(async {
                    let _ = stopped.await;
                })
                .await
                .unwrap();
        });
        let driver = commands::start_driven(db.clone(), client).await.unwrap();
        let http = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(15))
            .build()
            .unwrap();
        Self {
            db,
            driver,
            origin,
            http,
            stop,
            server,
        }
    }

    async fn close(self) {
        drop((self.http, self.driver));
        self.stop.send(()).unwrap();
        self.server.await.unwrap();
    }

    async fn request(&self, method: Method, route: &str, body: &Value, expected: u16) -> Value {
        let mut request = self
            .http
            .request(method, format!("{}/api/v1/{route}", self.origin));
        if !body.is_null() {
            request = request
                .header("content-type", "application/json")
                .body(body.to_string());
        }
        let response = request.send().await.unwrap();
        let status = response.status().as_u16();
        let text = response.text().await.unwrap();
        assert_eq!(status, expected, "{route}: {text}");
        serde_json::from_str(&text).unwrap()
    }

    async fn post(&self, route: &str, body: &Value, status: u16) -> Value {
        self.request(Method::POST, route, body, status).await
    }

    async fn configure(&self, root: &Path, torrent: bool) -> (String, String) {
        paired_rss_seed::seed(&self.db).await;
        let mut settings = json!({
            "implementation": if torrent { "torrentblackhole" } else { "usenetblackhole" },
            "handoff_folder": root.join("handoff"), "watch_folder": root.join("watch"),
            "tv": {"category":"tv"}, "movies": {"category":"movies"}
        });
        if torrent {
            settings["save_magnet_files"] = json!(true);
        }
        let download = self
            .post(
                "providers",
                &json!({
                    "name":"owned folders", "enabled":true, "priority":1, "settings":settings
                }),
                201,
            )
            .await;
        let indexer = self
            .post(
                "providers",
                &json!({
                    "name":"fixtures", "enabled":true, "priority":1, "settings":{
                        "implementation":if torrent { "torznab" } else { "newznab" },
                        "endpoint":self.origin, "tv":{"categories":[5030],"anime_categories":[]},
                        "movies":{"categories":[2030]}
                    }
                }),
                201,
            )
            .await;
        self.db
            .connect()
            .await
            .unwrap()
            .execute(
                "UPDATE download_refresh_schedules SET next_run_at=unixepoch()+3600",
                (),
            )
            .await
            .unwrap();
        (
            download["id"].as_str().unwrap().into(),
            indexer["id"].as_str().unwrap().into(),
        )
    }

    // Pause only at a real durable boundary: the token has been journaled, no
    // add has yet been attempted. Never derive a token from a test-side hash.
    async fn prepare(
        &self,
        providers: &(String, String),
        torrent: bool,
        media: &str,
    ) -> (Value, String, String) {
        let tv = media == "tv";
        let locator = if torrent {
            MAGNET.to_owned()
        } else {
            format!("{}/job.nzb", self.origin)
        };
        let push = json!({
            "request_id":Uuid::new_v4(), "source":{
                "media_type":media, "indexer_id":providers.1, "indexer_revision":1,
                "client_selection":{"kind":"explicit", "provider_id":providers.0, "provider_revision":1}
            },
            "target": if tv { json!({"media_type":"tv", "series_id":1, "episode_ids":[1]}) }
                      else { json!({"media_type":"movies", "movie_id":1}) },
            "release":{
                "title":if tv {"Harbor.S01E01.1080p.WEB-DL"} else {"Harbor.2020.1080p.WEB-DL"},
                "guid":format!("job-{media}"), "download_url":locator, "category":if tv {5030} else {2030},
                "size_bytes":1073741824, "published_at":"2024-01-01T12:00:00Z"
            }
        });
        let accepted = self.post("release-push", &push, 202).await;
        let receipt = accepted["id"].as_str().unwrap().to_owned();
        let c = self.db.connect().await.unwrap();
        for _ in 0..6 {
            assert!(self.driver.step().await.unwrap());
            let row = c.query(
                "SELECT status, json_extract(submission_identity_json,'$.hashes[0]') FROM rss_candidates WHERE id=?",
                [receipt.as_str()],
            ).await.unwrap().next().await.unwrap().unwrap();
            let status = row.get::<String>(0).unwrap();
            if status == "prepared" {
                return (push, receipt, row.get(1).unwrap());
            }
            assert_eq!(status, "pending");
        }
        panic!("release never reached preparation");
    }

    async fn listing(&self, provider: &str, media: &str, status: u16) -> Value {
        self.post(
            &format!("providers/{provider}/downloads"),
            &json!({
                "domain":media, "limit":10, "offset":0, "imported":false
            }),
            status,
        )
        .await
    }
}

#[tokio::test]
async fn preexisting_request_or_media_is_a_conflict_not_an_add() {
    let _serial = SERIAL.lock().await;
    let root = Folders::new();
    let worker = Worker::open(&root.0).await;
    let providers = worker.configure(&root.0, true).await;
    for media in ["tv", "movies"] {
        let (push, receipt, id) = worker.prepare(&providers, true, media).await;
        let dir = root.0.join("handoff").join(media);
        let title = if media == "tv" {
            "Harbor.S01E01.1080p.WEB-DL"
        } else {
            "Harbor.2020.1080p.WEB-DL"
        };
        let request = dir.join(format!("{title}.magnet"));
        let foreign = if media == "tv" {
            request.clone()
        } else {
            let output = root.0.join("watch/movies").join(&id);
            fs::create_dir(&output).unwrap();
            output.join("existing.mkv")
        };
        fs::write(&foreign, b"unrelated").unwrap();
        let inode = foreign.metadata().unwrap().ino();
        assert!(worker.driver.step().await.unwrap());
        let result = worker.post("release-push", &push, 200).await;
        assert_eq!(result["id"], receipt);
        assert_eq!(result["status"], "needs_attention", "{result}");
        assert_eq!(result["error_code"], "preexisting_download");
        assert_eq!(foreign.metadata().unwrap().ino(), inode);
        assert_eq!(fs::read(&foreign).unwrap(), b"unrelated");
        assert_eq!(request.exists(), media == "tv");
        assert_eq!(
            fs::read_dir(dir).unwrap().count(),
            usize::from(media == "tv")
        );
        assert_eq!(
            worker.listing(&providers.0, media, 200).await["page"]["items"],
            json!([])
        );
    }
    worker.close().await;
}

#[tokio::test]
async fn interrupted_receipt_reconciles_only_the_published_inode_and_bytes_after_reopen() {
    let _serial = SERIAL.lock().await;
    for torrent in [true, false] {
        let root = Folders::new();
        let worker = Worker::open(&root.0).await;
        let providers = worker.configure(&root.0, torrent).await;
        let (push, receipt, id) = worker.prepare(&providers, torrent, "tv").await;
        let dir = root.0.join("handoff/tv");
        let (ext, contents) = if torrent {
            ("magnet", MAGNET)
        } else {
            ("nzb", NZB)
        };
        let payload = dir.join(format!("Harbor.S01E01.1080p.WEB-DL.{ext}"));
        let marker = dir.join(format!(".hrrdarr-{id}.receipt"));
        let claim = dir.join(format!(".hrrdarr-{id}.claim"));
        // Lose the acknowledgement in the worker after the real filesystem add.
        worker
            .db
            .connect()
            .await
            .unwrap()
            .execute_batch(
                "CREATE TRIGGER lose_handoff_ack BEFORE UPDATE OF status ON rss_candidates
             WHEN NEW.status='observed' BEGIN SELECT RAISE(ABORT,'lost acknowledgement'); END;",
            )
            .await
            .unwrap();
        assert!(worker.driver.step().await.is_err());
        assert_eq!(
            worker.post("release-push", &push, 200).await["status"],
            "reconciling"
        );
        assert_eq!(fs::read_to_string(&payload).unwrap(), contents);
        let inode = payload.metadata().unwrap().ino();
        worker.close().await;

        // Model process loss at the preceding filesystem boundary: a durable
        // claim and published payload, before the final receipt rename.
        fs::rename(&marker, &claim).unwrap();
        let worker = Worker::open(&root.0).await;
        let held = root.0.join("held");
        fs::rename(&payload, &held).unwrap();
        assert_eq!(
            worker.listing(&providers.0, "tv", 200).await["page"]["items"],
            json!([])
        );
        fs::write(&payload, contents).unwrap();
        fs::set_permissions(&payload, fs::Permissions::from_mode(0o600)).unwrap();
        worker.listing(&providers.0, "tv", 400).await;
        fs::rename(&held, &payload).unwrap();
        fs::write(&payload, b"incomplete").unwrap();
        worker.listing(&providers.0, "tv", 400).await;
        fs::write(&payload, contents).unwrap();
        let page = worker.listing(&providers.0, "tv", 200).await;
        let items = page["page"]["items"].as_array().unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0]["hash"], id);
        assert_eq!(items[0]["completed"], false);
        worker
            .db
            .connect()
            .await
            .unwrap()
            .execute("DROP TRIGGER lose_handoff_ack", ())
            .await
            .unwrap();
        // Reasoning: was one step. The indexer's automatic RSS schedule also makes a health check
        // due. A check queued in the same second can run first.
        let mut result = Value::Null;
        for _ in 0..5 {
            assert!(worker.driver.step().await.unwrap());
            result = worker.post("release-push", &push, 200).await;
            if result["status"] != "reconciling" {
                break;
            }
        }
        assert_eq!(result["id"], receipt);
        // Reasoning: was presence_unconfirmed. The claim binds this receipt to the exact inode
        // and bytes it published, so finding them confirms the handoff.
        assert_eq!(result["status"], "observed", "{result}");
        assert!(result["error_code"].is_null(), "{result}");
        assert_eq!(result["client_attempts"].as_array().unwrap().len(), 1);
        assert_eq!(payload.metadata().unwrap().ino(), inode);
        assert_eq!(fs::read_to_string(&payload).unwrap(), contents);
        assert!(claim.is_file());
        assert!(!marker.exists());
        assert_eq!(fs::read_dir(dir).unwrap().count(), 2);
        worker.close().await;
    }
}

#[tokio::test]
async fn missing_mount_is_visible_and_queue_removal_never_touches_requests_or_media() {
    let _serial = SERIAL.lock().await;
    let root = Folders::new();
    let worker = Worker::open(&root.0).await;
    let providers = worker.configure(&root.0, true).await;
    let (push, receipt, id) = worker.prepare(&providers, true, "movies").await;
    assert!(worker.driver.step().await.unwrap());
    assert_eq!(
        worker.post("release-push", &push, 200).await["status"],
        "observed"
    );
    let handoff = root.0.join("handoff/movies");
    let watch = root.0.join("watch/movies");
    let payload = handoff.join("Harbor.2020.1080p.WEB-DL.magnet");
    // Existing installations have finalized, private identity-only receipts.
    // Reload one from the original journal; an upgrade must not orphan it.
    let marker = handoff.join(format!(".hrrdarr-{id}.receipt"));
    let legacy = worker
        .db
        .connect()
        .await
        .unwrap()
        .query(
            "SELECT submission_identity_json FROM rss_candidates WHERE id=?",
            [receipt.as_str()],
        )
        .await
        .unwrap()
        .next()
        .await
        .unwrap()
        .unwrap()
        .get::<String>(0)
        .unwrap();
    fs::write(&marker, &legacy).unwrap();
    let output = watch.join(&id);
    fs::create_dir(&output).unwrap();
    fs::set_permissions(&output, fs::Permissions::from_mode(0o700)).unwrap();
    let media = output.join("Harbor.2020.mkv");
    fs::write(&media, b"owned media").unwrap();
    fs::set_permissions(&media, fs::Permissions::from_mode(0o600)).unwrap();
    let saved = root.0.join("detached");
    for path in [&handoff, &watch] {
        fs::rename(path, &saved).unwrap();
        let error = worker.listing(&providers.0, "movies", 502).await;
        assert!(!error.to_string().contains(root.0.to_str().unwrap()));
        assert!(!path.exists());
        assert_eq!(
            worker.listing(&providers.0, "tv", 200).await["page"]["items"],
            json!([])
        );
        fs::rename(&saved, path).unwrap();
    }
    let target = json!({"provider_id":providers.0, "media_type":"movies"});
    let command = worker.post("commands", &json!({
        "name":"refresh_downloads", "target":target, "provider_revision":1, "priority":"high"
    }), 202).await;
    assert!(worker.driver.step().await.unwrap());
    let queue = worker
        .request(
            Method::GET,
            &format!("queue?provider_id={}&media_type=movies", providers.0),
            &Value::Null,
            200,
        )
        .await;
    assert_eq!(queue["command_id"], command["id"]);
    assert_eq!(queue["items"][0]["receipt_id"], receipt);
    assert_eq!(queue["items"][0]["client_actions"], json!([]));
    for action in ["remove_keep", "remove_delete"] {
        worker.post(&format!("queue/{receipt}/control"), &json!({
            "target":target, "provider_revision":1, "command_id":command["id"], "action":action
        }), 409).await;
    }
    assert_eq!(fs::read_to_string(payload).unwrap(), MAGNET);
    assert_eq!(fs::read_to_string(&marker).unwrap(), legacy);
    assert_eq!(fs::read(media).unwrap(), b"owned media");
    worker.close().await;
}

/// #380: after an edit of its folders a client still lists what it was given before, and the user
/// can say that such a download is theirs.
#[tokio::test]
async fn a_download_can_be_adopted_after_the_watch_folder_changed() {
    let _serial = SERIAL.lock().await;
    for (torrent, media) in [(true, "tv"), (false, "movies")] {
        let root = Folders::new();
        let worker = Worker::open(&root.0).await;
        let providers = worker.configure(&root.0, torrent).await;
        let (_, receipt, id) = worker.prepare(&providers, torrent, media).await;
        let c = worker.db.connect().await.unwrap();
        c.execute_batch(
            "CREATE TRIGGER lose_handoff_ack BEFORE UPDATE OF status ON rss_candidates
             WHEN NEW.status='observed' BEGIN SELECT RAISE(ABORT,'lost acknowledgement'); END;",
        )
        .await
        .unwrap();
        assert!(worker.driver.step().await.is_err());
        c.execute("DROP TRIGGER lose_handoff_ack", ())
            .await
            .unwrap();

        let provider = format!("providers/{}", providers.0);
        let mut edit = worker
            .request(Method::GET, &provider, &Value::Null, 200)
            .await;
        let moved = root.0.join("moved");
        fs::create_dir(&moved).unwrap();
        fs::set_permissions(&moved, fs::Permissions::from_mode(0o700)).unwrap();
        edit["settings"]["watch_folder"] = json!(moved);
        worker
            .request(
                Method::PUT,
                &provider,
                &json!({
                    "revision":edit["revision"], "name":edit["name"], "enabled":true,
                    "priority":edit["priority"], "settings":edit["settings"]
                }),
                200,
            )
            .await;
        let candidate = format!("rss/candidates/{receipt}");
        let settled = async || {
            tokio::time::timeout(Duration::from_secs(60), async {
                loop {
                    worker.driver.step().await.unwrap();
                    let row = worker
                        .request(Method::GET, &candidate, &Value::Null, 200)
                        .await;
                    if row["status"] == "needs_attention" || row["status"] == "observed" {
                        return row;
                    }
                    tokio::time::sleep(Duration::from_millis(200)).await;
                }
            })
            .await
            .expect("the lookup did not settle")
        };
        // The edit alone proves nothing, so the user is asked.
        let waiting = settled().await;
        assert_eq!(waiting["status"], "needs_attention", "{waiting}");
        // The edit makes the client due for a refresh, which can come before or after the lookup.
        let waiting = tokio::time::timeout(Duration::from_secs(60), async {
            loop {
                let row = settled().await;
                if !row["listed"].is_null() {
                    return row;
                }
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
        })
        .await
        .expect("the client was not listed");
        let listed = &waiting["listed"];
        assert_eq!(listed["download"]["hash"], id, "{waiting}");
        assert_eq!(listed["download"]["category"], media);
        assert_eq!(listed["download"]["status"], "queued");
        assert!(listed["observed_at"].is_i64());

        // A record that is not the one hrrdarr wrote is refused, also when the user adopts it.
        let marker = root
            .0
            .join("handoff")
            .join(media)
            .join(format!(".hrrdarr-{id}.receipt"));
        let written = fs::read_to_string(&marker).unwrap();
        let mut forged: Value = serde_json::from_str(&written).unwrap();
        forged["identity"]["payload_sha256"] = json!("0".repeat(64));
        fs::write(&marker, forged.to_string()).unwrap();
        let resolve = format!("{candidate}/resolve");
        worker.post(&resolve, &json!({"action":"adopt"}), 200).await;
        let refused = settled().await;
        assert_eq!(refused["status"], "needs_attention", "{refused}");
        worker.listing(&providers.0, media, 400).await;

        fs::write(&marker, written).unwrap();
        worker.post(&resolve, &json!({"action":"adopt"}), 200).await;
        let adopted = settled().await;
        assert_eq!(adopted["status"], "observed", "{adopted}");
        assert_eq!(adopted["listed"], Value::Null, "only shown while it waits");
        let page = worker.listing(&providers.0, media, 200).await;
        assert_eq!(page["page"]["items"][0]["hash"], id, "{page}");
        drop(c);
        worker.close().await;
    }
}
