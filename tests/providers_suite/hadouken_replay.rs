//! Stop the real worker after Hadouken applies a change but before it sends a reply.
//! An unconfirmed add requires operator import; a confirmed add can use ordinary CDH.
#[path = "../support/paired_rss_seed.rs"]
mod paired_rss_seed;

use super::hadouken_automation::{Api, Scratch};
use axum::{Json, Router, extract::State, http::HeaderMap, routing::post};
use hrrdarr::commands::{self, Driver};
use serde_json::{Value, json};
use std::{
    fs,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{sync::Notify, time::timeout};
use uuid::Uuid;

const OWN: &str = "bca987654321abcdef0123456789abcdef012345";
const OTHER: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const TITLE: &str = "Harbor.2020.1080p.WEB-DL";
const SIZE: usize = 1_048_576;
const PUSH: &str = "/api/v1/release-push";

fn row(hash: &str, name: &str) -> Value {
    json!([
        hash, 1, name, SIZE, 1000, SIZE, 0, 0, 0, 0, 0, "radarr", 0, 0, 0, 0, 0, 0, 0, "", "", "",
        "", 0, 0, "", "/remote"
    ])
}

struct Remote {
    folder: PathBuf,
    rows: Mutex<Vec<Value>>,
    writes: Mutex<Vec<Value>>,
    withhold: &'static str,
    applied: Notify,
    release: Notify,
}

impl Remote {
    fn source(&self) -> PathBuf {
        self.folder.join(format!("{TITLE}.mkv"))
    }

    fn respond(&self, method: &str, p: &Value) -> Value {
        match method {
            "core.getSystemInfo" => json!({"versions":{"hadouken":"5.1.0"}}),
            "webui.getSettings" => json!({"bittorrent.defaultSavePath":"/remote"}),
            "webui.list" => json!({"torrents":*self.rows.lock().unwrap()}),
            "webui.getFiles" => {
                assert_eq!(p, &json!([OWN]));
                json!({"files":[OWN,[[format!("{TITLE}.mkv"),SIZE,SIZE,1]]]})
            }
            "webui.addTorrent" => {
                self.writes.lock().unwrap().push(p.clone());
                assert_eq!(p, &add_params());
                fs::write(self.source(), vec![6; SIZE]).unwrap();
                self.rows.lock().unwrap().push(row(OWN, TITLE));
                json!(OWN)
            }
            "webui.perform" => {
                self.writes.lock().unwrap().push(p.clone());
                assert_eq!(p, &json!(["removedata", [OWN]]));
                self.rows.lock().unwrap().retain(|v| v[0] != OWN);
                fs::remove_file(self.source()).unwrap();
                json!(true)
            }
            other => panic!("unexpected Hadouken method {other}"),
        }
    }
}

fn add_params() -> Value {
    json!(["url", format!("magnet:?xt=urn:btih:{OWN}"), {"label":"radarr","paused":false}])
}

async fn rpc(
    State(remote): State<Arc<Remote>>,
    headers: HeaderMap,
    Json(req): Json<Value>,
) -> Json<Value> {
    assert_eq!(headers["authorization"], "Basic dGVzdHVzZXI6dGVzdHBhc3M=");
    let method = req["method"].as_str().unwrap();
    let result = remote.respond(method, &req["params"]);
    if method == remote.withhold {
        remote.applied.notify_one();
        remote.release.notified().await;
    }
    Json(json!({"jsonrpc":"2.0","id":req["id"],"result":result}))
}

struct Case {
    root: Scratch,
    remote: Arc<Remote>,
    server: tokio::task::JoinHandle<()>,
    provider: Value,
    push: Value,
}

impl Drop for Case {
    fn drop(&mut self) {
        self.server.abort();
    }
}

impl Case {
    async fn new(withhold: &'static str) -> (Self, Api) {
        let root = Scratch::new();
        for name in ["incoming", "movies", "tv"] {
            fs::create_dir(root.0.join(name)).unwrap();
        }
        let folder = root.0.join("incoming");
        fs::write(folder.join("Other.mkv"), b"unrelated job").unwrap();
        let remote = Arc::new(Remote {
            folder,
            rows: Mutex::new(vec![row(OTHER, "Other")]),
            writes: Mutex::default(),
            withhold,
            applied: Notify::new(),
            release: Notify::new(),
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let router = Router::new()
            .route("/api", post(rpc))
            .with_state(remote.clone());
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let api = Api::open(&root).await;
        paired_rss_seed::seed(&api.db).await;
        let c = api.db.connect().await.unwrap();
        c.execute(
            "UPDATE movies SET path=? WHERE id=1",
            [root.0.join("movies").to_str().unwrap()],
        )
        .await
        .unwrap();
        c.execute(
            "UPDATE series SET path=? WHERE id=1",
            [root.0.join("tv").to_str().unwrap()],
        )
        .await
        .unwrap();
        c.execute("UPDATE quality_definitions SET min_size=0", ())
            .await
            .unwrap();
        let provider = api.request("POST", "/api/v1/providers", json!({
            "name":"Shared","enabled":true,"priority":1,
            "settings":{"implementation":"hadouken","endpoint":endpoint,
                "tv":{"category":"sonarr-tv"},"movies":{"category":"radarr"}},
            "credentials":{"kind":"username_password","username":"testuser","password":"testpass"}
        }), 201).await;
        let indexer = api.request("POST", "/api/v1/providers", json!({
            "name":"Push","enabled":true,"priority":1,
            "settings":{"implementation":"torznab","endpoint":endpoint,"tv":null,"movies":{"categories":[2030]}}
        }), 201).await;
        api.request(
            "POST",
            "/api/v1/movies/remote-path-mappings",
            json!({
                "host":"127.0.0.1","remote_path":"/remote","local_path":remote.folder
            }),
            201,
        )
        .await;
        let push = json!({
            "request_id":Uuid::new_v4(),
            "source":{"media_type":"movies","indexer_id":indexer["id"],
                "indexer_revision":indexer["revision"],"client_selection":{"kind":"explicit",
                "provider_id":provider["id"],"provider_revision":provider["revision"]}},
            "target":{"media_type":"movies","movie_id":1},
            "release":{"title":TITLE,"guid":"owned-grab","category":2030,"size_bytes":1073741824,
                "published_at":"2024-01-01T12:00:00Z","download_url":format!("magnet:?xt=urn:btih:{OWN}")}
        });
        (
            Self {
                root,
                remote,
                server,
                provider,
                push,
            },
            api,
        )
    }

    async fn interrupt(&self, worker: Driver, api: Api) -> (Api, Driver) {
        // Drop the in-flight step only after its remote side effect, without
        // manufacturing a journal state or moving a reconciliation deadline.
        timeout(Duration::from_secs(15), async {
            loop {
                tokio::select! {
                    () = self.remote.applied.notified() => break,
                    result = worker.step() => assert!(result.unwrap(), "worker stopped before dispatch"),
                }
            }
        }).await.expect("Hadouken mutation");
        drop(worker);
        self.remote.release.notify_one();
        drop(api);
        let api = Api::open(&self.root).await;
        let worker = driver(&api).await;
        (api, worker)
    }

    fn destination(&self) -> PathBuf {
        self.root.0.join("movies").join(format!("{TITLE}.mkv"))
    }

    async fn refresh(&self, api: &Api, worker: &Driver) -> Value {
        let id = self.provider["id"].as_str().unwrap();
        let command = api
            .request(
                "POST",
                "/api/v1/commands",
                json!({
                    "name":"refresh_downloads","target":{"provider_id":id,"media_type":"movies"},
                    "provider_revision":self.provider["revision"],"priority":"high"
                }),
                202,
            )
            .await;
        let path = format!("/api/v1/commands/{}", command["id"].as_str().unwrap());
        until(api, worker, &path, "succeeded").await;
        let queue = api
            .request(
                "GET",
                &format!("/api/v1/queue?provider_id={id}&media_type=movies"),
                Value::Null,
                200,
            )
            .await;
        assert_eq!(queue["command_id"], command["id"]);
        let other = entry(&queue, OTHER);
        assert!(other["receipt_id"].is_null());
        assert!(other["association"].is_null());
        assert_eq!(other["client_actions"], json!([]));
        queue
    }

    async fn assert_one_movie(&self, api: &Api) {
        assert_eq!(api.count("SELECT count(*) FROM import_history").await, 1);
        assert_eq!(
            api.count("SELECT count(*) FROM import_history WHERE media_type='movie'")
                .await,
            1
        );
        assert_eq!(
            api.count("SELECT count(*) FROM movie_files WHERE movie_id=1")
                .await,
            1
        );
        assert_eq!(fs::read(self.destination()).unwrap(), vec![6; SIZE]);
        assert!(
            fs::read_dir(self.root.0.join("tv"))
                .unwrap()
                .next()
                .is_none()
        );
        assert_eq!(
            fs::read(self.remote.folder.join("Other.mkv")).unwrap(),
            b"unrelated job"
        );
        assert!(
            self.remote
                .rows
                .lock()
                .unwrap()
                .contains(&row(OTHER, "Other"))
        );
    }
}

fn entry<'a>(page: &'a Value, hash: &str) -> &'a Value {
    page["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["download"]["hash"] == hash)
        .unwrap_or_else(|| panic!("{page}"))
}

async fn driver(api: &Api) -> Driver {
    let worker = commands::start_driven(api.db.clone(), api.client.clone())
        .await
        .unwrap();
    api.db
        .connect()
        .await
        .unwrap()
        .execute_batch(
            "UPDATE download_refresh_schedules SET next_run_at=unixepoch()+3600;
         UPDATE health_checks SET due_at=unixepoch()+3600 WHERE due_at IS NOT NULL;",
        )
        .await
        .unwrap();
    worker
}

async fn until(api: &Api, worker: &Driver, path: &str, status: &str) -> Value {
    timeout(Duration::from_secs(25), async {
        loop {
            if !worker.step().await.unwrap() {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            let row = api.request("GET", path, Value::Null, 200).await;
            if row["status"] == status {
                return row;
            }
            assert!(
                !matches!(
                    row["status"].as_str(),
                    Some("blocked" | "failed" | "rejected")
                ),
                "{row}"
            );
        }
    })
    .await
    .unwrap_or_else(|_| panic!("{path} did not reach {status}"))
}

#[tokio::test]
async fn lost_add_reopens_read_only_and_explicit_import_replays_once() {
    let (case, api) = Case::new("webui.addTorrent").await;
    let worker = driver(&api).await;
    let receipt = api.request("POST", PUSH, case.push.clone(), 202).await;
    assert_eq!(receipt["status"], "pending", "{receipt}");
    let (api, worker) = case.interrupt(worker, api).await;
    let path = format!("/api/v1/rss/candidates/{}", receipt["id"].as_str().unwrap());
    let observed = until(&api, &worker, &path, "needs_attention").await;
    assert_eq!(observed["error_code"], "presence_unconfirmed");
    assert_eq!(observed["target"], case.push["target"]);
    assert_eq!(observed["client_attempts"][0]["state"], "unknown");
    let page = case.refresh(&api, &worker).await;
    let job = entry(&page, OWN);
    assert_eq!(job["download"]["category"], "radarr");
    assert_eq!(job["download"]["completed"], true);
    assert!(job["receipt_id"].is_null() && job["association"].is_null());
    assert_eq!(job["client_actions"], json!([]));
    assert_eq!(
        api.count(
            "SELECT count(*) FROM rss_hash_claims h JOIN rss_candidates c ON c.id=h.candidate_id
         AND c.client_id=h.client_id WHERE c.status='needs_attention' AND c.movie_id=1
         AND h.hash=json_extract(c.submission_identity_json,'$.hashes[0]')"
        )
        .await,
        1
    );
    assert_eq!(
        api.count("SELECT count(*) FROM download_processing").await,
        0
    );
    assert!(!case.destination().exists());

    // Presence alone never grants ownership. The operator explicitly selects
    // the correct mapped source and the movie, not the same-number episode.
    let preview = api
        .request(
            "POST",
            "/api/v1/imports",
            json!({
                "target":{"media_type":"movie","id":1},"mode":"copy",
                "source":case.remote.source(),"destination":case.destination()
            }),
            202,
        )
        .await;
    let execute = format!(
        "/api/v1/imports/{}/execute",
        preview["id"].as_str().unwrap()
    );
    for _ in 0..2 {
        let done = api.request("POST", &execute, Value::Null, 200).await;
        assert_eq!(done["id"], preview["id"]);
        assert_eq!(done["status"], "complete");
        let replay = api.request("POST", PUSH, case.push.clone(), 200).await;
        assert_eq!(replay["id"], receipt["id"]);
        assert_eq!(replay["status"], "needs_attention");
    }
    case.assert_one_movie(&api).await;
    assert_eq!(fs::read(case.remote.source()).unwrap(), vec![6; SIZE]);
    assert_eq!(*case.remote.writes.lock().unwrap(), [add_params()]);
}

#[tokio::test]
async fn lost_delete_data_reply_never_reissues_control_or_reimports() {
    let (case, api) = Case::new("webui.perform").await;
    let worker = driver(&api).await;
    let receipt = api.request("POST", PUSH, case.push.clone(), 202).await;
    let id = receipt["id"].as_str().unwrap();
    let observed = until(
        &api,
        &worker,
        &format!("/api/v1/rss/candidates/{id}"),
        "observed",
    )
    .await;
    assert_eq!(observed["target"], case.push["target"]);
    let page = case.refresh(&api, &worker).await;
    assert_eq!(entry(&page, OWN)["receipt_id"], id);
    let imported = until(
        &api,
        &worker,
        &format!("/api/v1/download-processing/{id}"),
        "imported",
    )
    .await;
    assert_eq!(imported["remote_id"], OWN);
    assert_eq!(imported["import_phase"], "complete");
    let page = case.refresh(&api, &worker).await;
    let item = entry(&page, OWN);
    assert_eq!(item["association"], json!({"media_type":"movie","id":1}));
    assert_eq!(
        item["client_actions"],
        json!(["remove_keep", "remove_delete"])
    );
    let control = format!("/api/v1/queue/{id}/control");
    let input = json!({"target":page["target"], "command_id":page["command_id"],
        "provider_revision":page["provider_revision"],"action":"remove_delete"});
    let result = api.request("POST", &control, input.clone(), 200).await;
    assert_eq!(result["status"], "pending");
    let (api, worker) = case.interrupt(worker, api).await;
    assert_eq!(
        api.count("SELECT count(*) FROM client_controls WHERE status='unknown'")
            .await,
        1
    );
    api.request("POST", &control, input, 409).await;
    let replay = api.request("POST", PUSH, case.push.clone(), 200).await;
    assert_eq!(replay["id"], id);
    assert_eq!(case.refresh(&api, &worker).await["total"], 1);
    case.assert_one_movie(&api).await;
    assert!(!case.remote.source().exists());
    assert_eq!(
        *case.remote.writes.lock().unwrap(),
        [add_params(), json!(["removedata", [OWN]])]
    );
}
