use super::rqbit_rpc::{Scratch, Server, WithheldReply, serve, start, torrent};
use hrrdarr::{commands, db::Database, metadata::MetadataClient, providers};
use serde_json::{Value, json};
use std::{fs, sync::Arc, time::Duration};
use uuid::Uuid;

#[path = "../support/paired_rss_seed.rs"]
mod paired_rss_seed;
#[path = "../support/transmission_rpc.rs"]
mod rpc;
#[tokio::test]
async fn tv_and_movie_import_restart_and_repeat_rss() {
    rpc::mixed_import(rpc::Client::Rqbit).await;
}
#[tokio::test]
async fn dropped_response_does_not_repeat_submission() {
    rpc::lost_response(rpc::Client::Rqbit).await;
}
#[tokio::test]
async fn incompatible_protocol_cannot_bind() {
    rpc::cross_protocol(rpc::Client::Rqbit).await;
}

struct App {
    base: String,
    server: Server,
    worker: commands::Driver,
}

impl App {
    async fn open(db: &Arc<Database>) -> Self {
        let key = Arc::new(providers::CredentialKey::from_hex(&"11".repeat(32)).unwrap());
        let (router, client) = providers::router_with_refresh(db.clone(), Some(key));
        let (base, server) = serve(
            router
                .merge(commands::router(db.clone()))
                .merge(hrrdarr::search::router(db.clone(), client.clone()))
                .merge(hrrdarr::remote_paths::router(db.clone())),
        )
        .await;
        let local = format!("{base}/");
        let metadata = Arc::new(MetadataClient::with_origins(&local, &local).unwrap());
        let worker = commands::start_driven_with_metadata(db.clone(), client, metadata)
            .await
            .unwrap();
        Self {
            base,
            server,
            worker,
        }
    }

    async fn request(&self, method: &str, path: &str, body: Value, expected: u16) -> Value {
        let response = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(6))
            .build()
            .unwrap()
            .request(method.parse().unwrap(), format!("{}{path}", self.base))
            .header("content-type", "application/json")
            .body(body.to_string())
            .send()
            .await
            .unwrap();
        let status = response.status().as_u16();
        let text = response.text().await.unwrap();
        assert_eq!(status, expected, "{method} {path}: {text}");
        serde_json::from_str(&text).unwrap()
    }

    async fn queue(&self, client: &Value) -> Value {
        let provider = client["id"].as_str().unwrap();
        let path = format!("/api/v1/queue?provider_id={provider}&media_type=movies");
        self.request("GET", &path, Value::Null, 200).await
    }

    async fn refresh(&self, client: &Value) -> Value {
        let command = self.request(
            "POST", "/api/v1/commands",
            json!({"name":"refresh_downloads","priority":"high","provider_revision":client["revision"],
                   "target":{"provider_id":client["id"],"media_type":"movies"}}),
            202,
        ).await;
        for _ in 0..16 {
            self.worker.step().await.unwrap();
            let page = self.queue(client).await;
            if page["command_id"] == command["id"] {
                return page;
            }
        }
        panic!("RQBit refresh did not settle: {command}");
    }
}

async fn defer_periodic_refresh(db: &Database) {
    db.connect()
        .await
        .unwrap()
        .execute_batch(
            "UPDATE download_refresh_schedules SET next_run_at=unixepoch()+3600;
         UPDATE health_checks SET due_at=unixepoch()+3600 WHERE due_at IS NOT NULL;",
        )
        .await
        .unwrap();
}

#[tokio::test]
async fn lost_forget_ack_reopens_unknown_with_one_import_and_no_second_effect() {
    const HASH: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    const OTHER: &str = "cccccccccccccccccccccccccccccccccccccccc";
    const NAME: &str = "Harbor.2020.1080p.WEB-DL";
    const SIZE: usize = 1_048_576;
    let scratch = Scratch::new();
    let source = scratch.0.join("downloads");
    let library = scratch.0.join("movies");
    let tv = scratch.0.join("tv");
    let original = source.join("films").join(HASH).join(format!("{NAME}.mkv"));
    let other = source.join("films").join(OTHER).join("Unrelated.mkv");
    for path in [
        original.parent().unwrap(),
        other.parent().unwrap(),
        &library,
        &tv,
    ] {
        fs::create_dir_all(path).unwrap();
    }
    let bytes = vec![42; SIZE];
    fs::write(&original, &bytes).unwrap();
    fs::write(&other, b"untouched").unwrap();
    let unrelated = torrent(OTHER, "films", "Unrelated", 9);
    let (endpoint, state, _peer) = start().await;
    {
        let mut remote = state.lock().unwrap();
        remote.torrents.push(unrelated.clone());
        remote.next_add = Some(torrent(HASH, "films", NAME, SIZE as u64));
        remote.files.insert(HASH.into(), original.clone());
        remote.files.insert(OTHER.into(), other.clone());
    }
    let db_path = scratch.0.join("db");
    let db = Arc::new(Database::open_local(&db_path).await.unwrap());
    paired_rss_seed::seed(&db).await;
    {
        let conn = db.connect().await.unwrap();
        conn.execute(
            "UPDATE movies SET path=? WHERE id=1",
            [library.to_str().unwrap()],
        )
        .await
        .unwrap();
        conn.execute(
            "UPDATE series SET path=? WHERE id=1",
            [tv.to_str().unwrap()],
        )
        .await
        .unwrap();
        conn.execute("UPDATE quality_definitions SET min_size=0", ())
            .await
            .unwrap();
    }
    let app = App::open(&db).await;
    let provider =
        |settings: Value| json!({"name":"Owned","enabled":true,"priority":1,"settings":settings});
    let client = app
        .request(
            "POST",
            "/api/v1/providers",
            provider(
                json!({"implementation":"rqbit","endpoint":endpoint,"download_root":"/remote",
                        "tv":{"category":"series"},"movies":{"category":"films"}}),
            ),
            201,
        )
        .await;
    let indexer = app.request(
        "POST", "/api/v1/providers",
        provider(json!({"implementation":"torznab","endpoint":app.base,"tv":null,"movies":{"categories":[2030]}})), 201,
    ).await;
    app.request(
        "POST",
        "/api/v1/movies/remote-path-mappings",
        json!({"host":"127.0.0.1","remote_path":"/remote","local_path":source}),
        201,
    )
    .await;
    defer_periodic_refresh(&db).await;
    let push = json!({
        "request_id":Uuid::new_v4(),
        "source":{"media_type":"movies","indexer_id":indexer["id"],"indexer_revision":indexer["revision"],
            "client_selection":{"kind":"explicit","provider_id":client["id"],"provider_revision":client["revision"]}},
        "target":{"media_type":"movies","movie_id":1},
        "release":{"title":NAME,"guid":"owned-rqbit-movie","download_url":format!("magnet:?xt=urn:btih:{HASH}"),
            "category":2030,"size_bytes":1073741824,"published_at":"2024-01-01T12:00:00Z","seeders":10}
    });
    let receipt = app
        .request("POST", "/api/v1/release-push", push.clone(), 202)
        .await;
    assert_eq!(receipt["status"], "pending");
    let id = receipt["id"].as_str().unwrap();
    for _ in 0..8 {
        app.worker.step().await.unwrap();
        if !state.lock().unwrap().adds.is_empty() {
            break;
        }
    }
    let observed = app
        .request(
            "GET",
            &format!("/api/v1/rss/candidates/{id}"),
            Value::Null,
            200,
        )
        .await;
    assert_eq!(observed["status"], "observed", "{observed}");
    let first = app.refresh(&client).await;
    let items = first["items"].as_array().unwrap();
    assert_eq!(items.len(), 2);
    let owned = items
        .iter()
        .find(|i| i["download"]["hash"] == HASH)
        .unwrap();
    assert_eq!(owned["receipt_id"], id);
    assert_eq!(owned["association"], json!({"media_type":"movie","id":1}));
    let foreign = items
        .iter()
        .find(|i| i["download"]["hash"] == OTHER)
        .unwrap();
    assert!(foreign["receipt_id"].is_null());
    // Reasoning: #777 lets users remove a job that hrrdarr did not start. Nothing else is offered.
    assert_eq!(
        foreign["client_actions"],
        json!(["remove_keep", "remove_delete"])
    );
    let operation = tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            if !app.worker.step().await.unwrap() {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            let row = app
                .request(
                    "GET",
                    &format!("/api/v1/download-processing/{id}"),
                    Value::Null,
                    200,
                )
                .await;
            assert_ne!(row["status"], "blocked", "{row}");
            if row["status"] == "imported" {
                assert_eq!(row["remote_id"], HASH);
                break row["operation_id"].clone();
            }
        }
    })
    .await
    .expect("mapped movie import");
    let snapshot = app.refresh(&client).await;
    let path = format!("/api/v1/queue/{id}/control");
    let intent = json!({"action":"remove_keep","target":snapshot["target"],
        "provider_revision":snapshot["provider_revision"],"command_id":snapshot["command_id"]});
    let pending = app.request("POST", &path, intent.clone(), 200).await;
    assert_eq!(pending["status"], "pending");
    let hold = Arc::new(WithheldReply::default());
    state.lock().unwrap().hold_removal = Some(hold.clone());
    // Lose the worker after RQBit has acted but before it can acknowledge the command.
    tokio::time::timeout(Duration::from_secs(10), async {
        tokio::select! {
            () = hold.applied.notified() => {}
            result = app.worker.step() => panic!("control finished before its acknowledgement: {result:?}"),
        }
    }).await.expect("RQBit removal");
    hold.release.notify_one();
    drop(app.worker);
    app.server.stop().await;
    drop(db);

    let db = Arc::new(Database::open_local(&db_path).await.unwrap());
    let app = App::open(&db).await;
    defer_periodic_refresh(&db).await;
    let before_refresh = app.queue(&client).await;
    let owned = before_refresh["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["receipt_id"] == id)
        .unwrap();
    assert_eq!(
        owned["last_control"],
        json!({"action":"remove_keep","status":"unknown"})
    );
    assert_eq!(owned["client_actions"], json!([]));
    app.request("POST", &path, intent, 409).await;
    let replay = app.request("POST", "/api/v1/release-push", push, 200).await;
    assert_eq!(replay["id"], id);
    assert_eq!(replay["status"], "observed");
    let after = app.refresh(&client).await;
    assert_eq!(after["total"], 1);
    assert_eq!(after["items"][0]["download"]["hash"], OTHER);
    assert!(after["items"][0]["receipt_id"].is_null());
    let conn = db.connect().await.unwrap();
    let mut history = conn
        .query(
            "SELECT operation_id,media_type,movie_id FROM import_history",
            (),
        )
        .await
        .unwrap();
    let event = history.next().await.unwrap().unwrap();
    assert_eq!(event.get::<String>(0).unwrap(), operation.as_str().unwrap());
    assert_eq!(event.get::<String>(1).unwrap(), "movie");
    assert_eq!(event.get::<i64>(2).unwrap(), 1);
    assert!(history.next().await.unwrap().is_none());
    assert_eq!(
        fs::read(library.join(format!("{NAME}.mkv"))).unwrap(),
        bytes
    );
    assert_eq!(fs::read(original).unwrap(), bytes);
    assert_eq!(fs::read(other).unwrap(), b"untouched");
    assert!(fs::read_dir(tv).unwrap().next().is_none());
    let remote = state.lock().unwrap();
    assert_eq!(remote.adds.len(), 1);
    assert_eq!(remote.controls, [(HASH.to_owned(), "forget".to_owned())]);
    assert_eq!(remote.torrents, [unrelated]);
}
