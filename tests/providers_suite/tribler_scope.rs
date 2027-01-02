//! TV-only provider, worker and restart contracts against an owned loopback daemon.
#[path = "../support/paired_rss_seed.rs"]
mod paired_rss_seed;

use super::tribler_protocol::{Daemon, FILE_SIZE, HASH, KEY, OTHER, TITLE};
use axum::{Router, body::Body, http::Request};
use hrrdarr::{
    commands,
    db::{Database, MediaTarget},
    providers::{
        self, Credentials, ProviderSettings,
        http::HttpClient,
        label_client,
        qbittorrent::{QbitError, Reconciliation, SubmissionIdentity},
    },
};
use serde_json::{Value, json};
use std::{fs, path::PathBuf, sync::Arc, time::Duration};
use tower_service::Service;
use uuid::Uuid;

const PUSH: &str = "/api/v1/release-push";
const PROVIDERS: &str = "/api/v1/providers";
const DRAFT: &str = "/api/v1/providers/test-draft";

struct Scratch(PathBuf);
impl Scratch {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!("hrrdarr-tribler-{}", Uuid::new_v4()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct App {
    db: Arc<Database>,
    api: Router,
    client: providers::RefreshClient,
}
impl App {
    async fn open(root: &Scratch) -> Self {
        let db = Arc::new(Database::open_local(root.0.join("db")).await.unwrap());
        let key = Arc::new(providers::CredentialKey::from_hex(&"38".repeat(32)).unwrap());
        let (router, client) = providers::router_with_refresh(db.clone(), Some(key));
        let api = router
            .merge(commands::router(db.clone()))
            .merge(hrrdarr::search::router(db.clone(), client.clone()))
            .merge(hrrdarr::remote_paths::router(db.clone()));
        Self { db, api, client }
    }

    async fn send(&self, method: &str, path: &str, input: &Value) -> axum::response::Response {
        let request = Request::builder()
            .method(method)
            .uri(path)
            .header("content-type", "application/json")
            .body(Body::from(input.to_string()))
            .unwrap();
        self.api.clone().call(request).await.unwrap()
    }

    async fn request(&self, method: &str, path: &str, input: &Value, status: u16) -> Value {
        let response = self.send(method, path, input).await;
        let code = response.status().as_u16();
        let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
            .await
            .unwrap();
        assert!(!String::from_utf8_lossy(&bytes).contains("PRIVATE_"));
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(code, status, "{method} {path}: {body}");
        body
    }

    async fn worker(&self) -> commands::Driver {
        // Only explicit refresh requests may poll the daemon during these tests.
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
        commands::start_driven(self.db.clone(), self.client.clone())
            .await
            .unwrap()
    }

    async fn providers(&self, daemon: &Daemon) -> (Value, Value) {
        let download = self.request("POST", PROVIDERS, &config(daemon), 201).await;
        let indexer = self
            .request("POST", PROVIDERS, &torznab(daemon, &download), 201)
            .await;
        (download, indexer)
    }
}

fn config(daemon: &Daemon) -> Value {
    let mut settings = daemon.settings();
    settings["anonymity_level"] = json!(2);
    settings["safe_seeding"] = json!(false);
    json!({"name":"Owned Tribler", "enabled":true, "priority":1, "settings":settings,
        "credentials":{"kind":"api_key", "api_key":KEY}})
}

fn torznab(daemon: &Daemon, download: &Value) -> Value {
    json!({"name":"Owned Torznab", "enabled":true, "priority":1, "settings":{
        "implementation":"torznab", "endpoint":daemon.origin,
        "tv":{"categories":[5030],"anime_categories":[],"download_client_id":download["id"]},
        "movies":{"categories":[2030]}
    }})
}

fn push(indexer: &Value, client: &Value) -> Value {
    json!({"request_id":Uuid::new_v4(),
        "source":{"media_type":"tv","indexer_id":indexer["id"],"indexer_revision":indexer["revision"],
            "client_selection":{"kind":"explicit","provider_id":client["id"],"provider_revision":client["revision"]}},
        "target":{"media_type":"tv","series_id":1,"episode_ids":[1]},
        "release":{"title":TITLE,"guid":"PRIVATE_TRIBLER_GUID","category":5030,
            "download_url":format!("magnet:?xt=urn:btih:{HASH}"),"size_bytes":1073741824,
            "published_at":"2024-01-01T12:00:00Z","seeders":10}})
}

async fn drive_submission(app: &App, driver: &commands::Driver, body: &Value) -> Value {
    for _ in 0..6 {
        let receipt = app.request("POST", PUSH, body, 200).await;
        if !matches!(receipt["status"].as_str(), Some("pending" | "prepared")) {
            return receipt;
        }
        assert!(driver.step().await.unwrap(), "{receipt}");
    }
    panic!("the pushed release never left preparation")
}

#[tokio::test]
async fn movie_configuration_draft_binding_and_dispatch_are_refused_before_io() {
    let root = Scratch::new();
    let daemon = Daemon::start().await;
    let app = App::open(&root).await;
    let mut input = config(&daemon);
    input["enabled"] = json!(false);
    for tv in [Value::Null, json!({"category":"series"})] {
        let mut invalid = input.clone();
        invalid["settings"]["tv"] = tv;
        invalid["settings"]["movies"] = json!({"category":"films"});
        app.request("POST", PROVIDERS, &invalid, 400).await;
        app.request("POST", DRAFT, &json!({"source":null,"config":invalid}), 400)
            .await;
    }
    // Reasoning: Tribler now accepts add_paused and first queue priority (#900);
    // seed_ratio_percent (Deluge-only) and rTorrent-only priorities remain rejected.
    for (field, value) in [
        ("seed_ratio_percent", json!(150)),
        ("recent_priority", json!("very_low")),
        ("older_priority", json!("low")),
    ] {
        let mut invalid = input.clone();
        invalid["settings"]["tv"][field] = value;
        app.request("POST", PROVIDERS, &invalid, 400).await;
    }
    let mut invalid = input.clone();
    invalid["settings"]["anonymity_level"] = json!(-1);
    app.request("POST", PROVIDERS, &invalid, 400).await;
    assert_eq!(daemon.state.lock().unwrap().requests, 0);

    let mut bad_key = input.clone();
    bad_key["credentials"]["api_key"] = json!("PRIVATE_BAD_KEY");
    let denied = app
        .request("POST", DRAFT, &json!({"source":null,"config":bad_key}), 502)
        .await;
    assert_eq!(denied["error"]["code"], "authentication");
    let draft = app
        .request("POST", DRAFT, &json!({"source":null,"config":input}), 200)
        .await;
    assert_eq!(draft["result"]["domains"], json!(["tv"]));
    assert_eq!(
        app.request("GET", PROVIDERS, &Value::Null, 200).await["total"],
        0
    );
    let saved = app.request("POST", PROVIDERS, &input, 201).await;
    let path = format!("{PROVIDERS}/{}", saved["id"].as_str().unwrap());
    let tested = app
        .request("POST", &format!("{path}/test"), &Value::Null, 200)
        .await;
    assert_eq!(tested["result"]["domains"], json!(["tv"]));
    let readback = app.request("GET", &path, &Value::Null, 200).await;
    assert_eq!(readback["test_status"], "success");
    assert_eq!(readback["enabled"], false);
    assert_eq!(readback["settings"]["anonymity_level"], 2);
    assert_eq!(readback["settings"]["safe_seeding"], false);
    assert!(readback["settings"]["movies"].is_null());
    assert!(daemon.state.lock().unwrap().adds.is_empty());
    input.as_object_mut().unwrap().remove("credentials");
    input["revision"] = saved["revision"].clone();
    input["enabled"] = json!(true);
    let mut mixed = input.clone();
    mixed["settings"]["movies"] = json!({"category":"films"});
    app.request("PUT", &path, &mixed, 400).await;
    let enabled = app.request("PUT", &path, &input, 200).await;
    assert_eq!(enabled["has_credentials"], true);
    app.request("POST", &format!("{path}/test"), &Value::Null, 200)
        .await;
    let calls = daemon.state.lock().unwrap().requests;
    let mut wrong_binding = torznab(&daemon, &enabled);
    wrong_binding["settings"]["movies"]["download_client_id"] = enabled["id"].clone();
    app.request("POST", PROVIDERS, &wrong_binding, 400).await;
    app.request(
        "POST",
        DRAFT,
        &json!({"source":null,"config":wrong_binding}),
        400,
    )
    .await;
    let indexer = app
        .request("POST", PROVIDERS, &torznab(&daemon, &enabled), 201)
        .await;
    assert_eq!(
        indexer["settings"]["tv"]["download_client_id"],
        enabled["id"]
    );
    let mut source = push(&indexer, &enabled)["source"].take();
    source["media_type"] = json!("movies");
    let fixed = json!({"media_type":"movies","indexer_id":indexer["id"],"indexer_revision":indexer["revision"],
        "client_id":enabled["id"],"client_revision":enabled["revision"]});
    for target in [source, fixed] {
        let result = app
            .request(
                "POST",
                "/api/v1/rss/commands",
                &json!({"target":target,"priority":"high"}),
                409,
            )
            .await;
        assert_eq!(result["error"]["code"], "provider_changed");
    }
    app.request(
        "POST",
        &format!("{path}/downloads"),
        &json!({"domain":"movies","offset":0,"limit":10,"imported":false}),
        400,
    )
    .await;
    assert_eq!(daemon.state.lock().unwrap().requests, calls);
}

#[tokio::test]
async fn lost_daemon_put_reconciles_by_durable_hash_without_claiming_the_download() {
    let root = Scratch::new();
    let daemon = Daemon::start().await;
    daemon.state.lock().unwrap().lose_add_reply = true;
    let app = App::open(&root).await;
    paired_rss_seed::seed(&app.db).await;
    let (client, indexer) = app.providers(&daemon).await;
    let body = push(&indexer, &client);
    app.request("POST", PUSH, &body, 202).await;
    let driver = app.worker().await;
    let pending = drive_submission(&app, &driver, &body).await;
    assert_eq!(pending["status"], "reconciling", "{pending}");
    assert_eq!(pending["client_attempts"][0]["state"], "unknown");
    drop((driver, app));

    let restarted = App::open(&root).await;
    let _worker = restarted.worker().await;
    let replay = restarted.request("POST", PUSH, &body, 200).await;
    assert_eq!(replay["id"], pending["id"]);
    let c = restarted.db.connect().await.unwrap();
    let row = c.query("SELECT submission_identity_json FROM rss_candidates WHERE id=? AND observed_hash IS NULL",
        [pending["id"].as_str().unwrap()]).await.unwrap().next().await.unwrap().unwrap();
    let identity: SubmissionIdentity =
        serde_json::from_str(&row.get::<String>(0).unwrap()).unwrap();
    assert_eq!(identity.target(), &MediaTarget::Episode(1));
    assert_eq!(identity.hashes(), [HASH]);
    // Exercise the daemon lookup from the persisted identity without advancing the worker's
    // uncertainty timer or treating presence alone as permission to import.
    let saved = restarted
        .request(
            "GET",
            &format!("{PROVIDERS}/{}", client["id"].as_str().unwrap()),
            &Value::Null,
            200,
        )
        .await;
    let settings: ProviderSettings = serde_json::from_value(saved["settings"].clone()).unwrap();
    let key = Credentials::ApiKey {
        api_key: KEY.into(),
    };
    let http = HttpClient::new().unwrap();
    let check = async |s: &ProviderSettings| {
        label_client::reconcile(
            &http.operation(Uuid::new_v4()).unwrap(),
            s,
            Some(&key),
            &identity,
        )
        .await
    };
    for (field, value) in [("anonymity_level", json!(1)), ("safe_seeding", json!(true))] {
        let mut changed = saved["settings"].clone();
        changed[field] = value;
        assert_eq!(
            check(&serde_json::from_value(changed).unwrap()).await,
            Err(QbitError::ScopeConflict)
        );
    }
    daemon.state.lock().unwrap().rows[1]["destination"] = json!("/output/films");
    assert_eq!(check(&settings).await, Err(QbitError::ScopeConflict));
    daemon.state.lock().unwrap().rows[1]["destination"] = json!("/output/series");
    assert_eq!(
        check(&settings).await,
        Ok(Reconciliation::Observed { hash: HASH.into() })
    );
    assert!(
        c.query("SELECT 1 FROM download_processing", ())
            .await
            .unwrap()
            .next()
            .await
            .unwrap()
            .is_none()
    );
    let f = daemon.state.lock().unwrap();
    assert_eq!(f.adds.len(), 1);
    assert!(f.files.is_empty() && f.deletes.is_empty());
}

#[tokio::test]
async fn lost_push_ack_reopens_imports_once_and_removes_only_the_owned_hash() {
    let root = Scratch::new();
    let daemon = Daemon::start().await;
    let app = App::open(&root).await;
    paired_rss_seed::seed(&app.db).await;
    let library = root.0.join("shows");
    let source = root.0.join("downloads");
    fs::create_dir(&library).unwrap();
    fs::create_dir_all(source.join("series")).unwrap();
    let name = format!("{TITLE}.mkv");
    let file = source.join("series").join(&name);
    let sibling = source.join("series/Unrelated.mkv");
    let bytes = vec![0x3a; FILE_SIZE];
    fs::write(&file, &bytes).unwrap();
    fs::write(&sibling, b"unrelated").unwrap();
    {
        let c = app.db.connect().await.unwrap();
        c.execute(
            "UPDATE series SET path=? WHERE id=1",
            [library.to_str().unwrap()],
        )
        .await
        .unwrap();
        c.execute("UPDATE quality_definitions SET min_size=0", ())
            .await
            .unwrap();
    }
    let (client, indexer) = app.providers(&daemon).await;
    app.request(
        "POST",
        "/api/v1/tv/remote-path-mappings",
        &json!({
            "host":"127.0.0.1","remote_path":"/output","local_path":source
        }),
        201,
    )
    .await;
    let driver = app.worker().await;
    let body = push(&indexer, &client);
    // The caller loses the API acknowledgement after commit, not the daemon's PUT reply.
    drop(app.send("POST", PUSH, &body).await);
    for _ in 0..6 {
        if !daemon.state.lock().unwrap().adds.is_empty() {
            break;
        }
        assert!(driver.step().await.unwrap());
    }
    assert_eq!(
        daemon.state.lock().unwrap().adds,
        [json!({
            "uri":format!("magnet:?xt=urn:btih:{HASH}"), "destination":"/output/series",
            "anon_hops":2,"safe_seeding":false
        })]
    );
    drop((driver, app));

    let app = App::open(&root).await;
    let driver = app.worker().await;
    let replay = app.request("POST", PUSH, &body, 200).await;
    assert_eq!(replay["status"], "observed", "{replay}");
    assert_eq!(replay["target"], body["target"]);
    let receipt = replay["id"].as_str().unwrap();
    let provider_id = client["id"].as_str().unwrap();
    let refresh = json!({"name":"refresh_downloads","target":{"media_type":"tv","provider_id":provider_id},
        "provider_revision":client["revision"],"priority":"high"});
    let queue = format!("/api/v1/queue?provider_id={provider_id}&media_type=tv");
    for _ in 0..2 {
        let command = app.request("POST", "/api/v1/commands", &refresh, 202).await;
        let path = format!("/api/v1/commands/{}", command["id"].as_str().unwrap());
        for _ in 0..6 {
            assert!(driver.step().await.unwrap());
            if app.request("GET", &path, &Value::Null, 200).await["status"] == "succeeded" {
                break;
            }
        }
        let snapshot = app.request("GET", &queue, &Value::Null, 200).await;
        assert_eq!(snapshot["command_id"], command["id"]);
        let rows = snapshot["items"].as_array().unwrap();
        assert_eq!(rows.len(), 2);
        let owned = rows.iter().find(|r| r["download"]["hash"] == HASH).unwrap();
        assert_eq!(owned["receipt_id"], receipt);
        assert_eq!(owned["association"], json!({"media_type":"episode","id":1}));
        assert_eq!(owned["download"]["ratio"], 1.75);
        let other = rows
            .iter()
            .find(|r| r["download"]["hash"] == OTHER)
            .unwrap();
        assert!(other["receipt_id"].is_null() && other["association"].is_null());
        // #777 permits removal of a listed external job, but no ownership-dependent actions.
        assert_eq!(
            other["client_actions"],
            json!(["remove_keep", "remove_delete"])
        );
        let path = format!("/api/v1/download-processing/{receipt}");
        tokio::time::timeout(Duration::from_secs(15), async {
            loop {
                let processing = app.request("GET", &path, &Value::Null, 200).await;
                if processing["status"] == "imported" {
                    break;
                }
                assert_ne!(processing["status"], "blocked", "{processing}");
                if !driver.step().await.unwrap() {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            }
        })
        .await
        .expect("the mapped episode should finish importing");
        assert_eq!(app.request("POST", PUSH, &body, 200).await["id"], receipt);
    }
    let snapshot = app.request("GET", &queue, &Value::Null, 200).await;
    let owned = snapshot["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["receipt_id"] == receipt)
        .unwrap();
    assert_eq!(
        owned["client_actions"],
        json!(["remove_keep", "remove_delete"])
    );
    let action = format!("/api/v1/queue/{receipt}/control");
    let mut input = json!({"target":snapshot["target"],"provider_revision":client["revision"],
        "command_id":snapshot["command_id"],"action":"pause"});
    app.request("POST", &action, &input, 409).await;
    input["action"] = json!("remove_keep");
    assert_eq!(
        app.request("POST", &action, &input, 200).await["status"],
        "pending"
    );
    assert!(driver.step().await.unwrap());
    app.request("POST", &action, &input, 409).await;
    let c = app.db.connect().await.unwrap();
    let evidence = c.query("SELECT (SELECT count(*) FROM import_history), (SELECT count(*) FROM movie_files),
        (SELECT count(*) FROM client_controls WHERE candidate_id=?1 AND action='remove_keep' AND status='confirmed'),
        f.path FROM episodes e JOIN episode_files f ON f.id=e.episode_file_id
        JOIN import_history h ON h.episode_file_id=f.id JOIN rss_candidate_imports i ON i.operation_id=h.operation_id
        WHERE e.id=1 AND i.candidate_id=?1", [receipt]).await.unwrap().next().await.unwrap().unwrap();
    assert_eq!(evidence.get::<i64>(0).unwrap(), 1);
    assert_eq!(evidence.get::<i64>(1).unwrap(), 0);
    assert_eq!(evidence.get::<i64>(2).unwrap(), 1);
    assert_eq!(
        PathBuf::from(evidence.get::<String>(3).unwrap()),
        library.join(&name)
    );
    assert_eq!(fs::read(library.join(&name)).unwrap(), bytes);
    assert_eq!(fs::read(file).unwrap(), bytes);
    assert_eq!(fs::read(sibling).unwrap(), b"unrelated");
    let f = daemon.state.lock().unwrap();
    assert_eq!(f.adds.len(), 1);
    assert_eq!(f.deletes, [(HASH.to_owned(), json!({"remove_data":false}))]);
    assert_eq!(f.files, [format!("/prefix/api/downloads/{HASH}/files")]);
    assert_eq!(f.rows.len(), 1);
    assert_eq!(f.rows[0]["infohash"], OTHER);
}
