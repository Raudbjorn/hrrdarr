//! Common ownership checks for the Aria2 and Download Station automation fixtures.
use super::{App, FILE_BYTES, MOVIE_HASH, count, request, title, tv_torrent};
use axum::Router;
use hrrdarr::{commands, db::Database, metadata::MetadataClient, providers};
use serde_json::{Value, json};
use std::{sync::Arc, time::Duration};
use tokio::{sync::oneshot, task::JoinHandle};

pub(super) struct Server {
    task: JoinHandle<()>,
    stop: Option<oneshot::Sender<()>>,
}
impl Server {
    async fn shutdown(mut self) {
        self.stop.take().unwrap().send(()).unwrap();
        (&mut self.task).await.unwrap();
    }
}
impl Drop for Server {
    fn drop(&mut self) {
        self.task.abort();
    }
}

pub(super) async fn serve(app: Router) -> (String, Server) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    assert!(![5000, 5001, 6800, 8080].contains(&address.port()));
    let (stop, receiver) = oneshot::channel();
    let task = tokio::spawn(async move {
        axum::serve(listener, app)
            .with_graceful_shutdown(async {
                let _ = receiver.await;
            })
            .await
            .unwrap()
    });
    (
        format!("http://{address}"),
        Server {
            task,
            stop: Some(stop),
        },
    )
}

pub(super) async fn serve_api(
    db: &Arc<Database>,
    metadata: &Arc<MetadataClient>,
) -> (String, Server, providers::RefreshClient) {
    let key = Arc::new(providers::CredentialKey::from_hex(&"34".repeat(32)).unwrap());
    let (router, client) = providers::router_with_refresh(db.clone(), Some(key));
    let router = router
        .merge(commands::router(db.clone()))
        .merge(hrrdarr::search::router(db.clone(), client.clone()))
        .merge(hrrdarr::library::router(db.clone()))
        .merge(hrrdarr::episodes::router(db.clone()))
        .merge(hrrdarr::media_files::router(db.clone()))
        .merge(hrrdarr::library::metadata_router(
            db.clone(),
            metadata.clone(),
        ))
        .merge(hrrdarr::remote_paths::router(db.clone()))
        .merge(hrrdarr::history::router(db.clone()));
    let router = if super::TRACK_REQUESTS {
        router.layer(axum::middleware::from_fn(crate::stall_watchdog::track))
    } else {
        router
    };
    let (base, api) = serve(router).await;
    (base, api, client)
}

impl App {
    /// Keep only the simulated remote service alive. Draining HTTP connections releases all
    /// router-held references to the DB, including Aria2's long-lived polling connection.
    pub(super) async fn reopen(mut self) -> Self {
        self._servers.1.shutdown().await;
        drop((self.client, self.db));
        self.db = Arc::new(
            Database::open_local(self._scratch.0.join("db"))
                .await
                .unwrap(),
        );
        (self.base, self._servers.1, self.client) = serve_api(&self.db, &self.metadata).await;
        self
    }

    pub(super) async fn remove_imported(&self, provider: &Value, hash_folder: bool) {
        let provider_id = provider["id"].as_str().unwrap();
        let tv_hash = tv_torrent().1;
        let c = self.db.connect().await.unwrap();
        for (media, hash) in [("tv", tv_hash.as_str()), ("movies", MOVIE_HASH)] {
            let path = format!("/api/v1/queue?provider_id={provider_id}&media_type={media}");
            let (code, page) = request(&self.base, "GET", &path, Value::Null).await;
            assert_eq!(code, 200, "{page}");
            let item = &page["items"][0];
            let receipt = item["receipt_id"].as_str().unwrap();
            assert_eq!(item["download"]["hash"], hash);
            // A hash-shaped directory or a queue row cannot substitute for a committed import.
            let row = c.query(
                "SELECT count(*) FROM rss_candidates r
                 JOIN rss_hash_claims h ON h.candidate_id=r.id AND h.client_id=r.client_id AND h.hash=r.observed_hash
                 JOIN rss_candidate_imports i ON i.candidate_id=r.id
                 JOIN import_history e ON e.operation_id=i.operation_id
                 WHERE r.id=? AND r.client_id=? AND r.media_type=? AND r.status='observed' AND r.observed_hash=?",
                libsql::params![receipt, provider_id, media, hash],
            ).await.unwrap().next().await.unwrap().unwrap();
            assert_eq!(row.get::<i64>(0).unwrap(), 1);
            let control = format!("/api/v1/queue/{receipt}/control");
            let mut input = json!({"target":page["target"],"provider_revision":provider["revision"],
                "command_id":page["command_id"],"action":"remove_delete"});
            let (code, error) = request(&self.base, "POST", &control, input.clone()).await;
            assert_eq!(code, 409, "{error}");
            input["action"] = json!("remove_keep");
            let (code, result) = request(&self.base, "POST", &control, input).await;
            assert_eq!(code, 200, "{result}");
            assert_eq!(result["status"], "pending");
        }
        tokio::time::timeout(Duration::from_secs(30), async {
            while count(&self.db, "SELECT count(*) FROM client_controls WHERE action='remove_keep' AND status='confirmed'").await != 2 {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        }).await.expect("both receipt-owned keep-data removals must settle");
        let removed = self.state.removed.lock().unwrap();
        assert_eq!(removed.len(), 2);
        let sources = self.state.local_roots.lock().unwrap();
        for (i, (media, hash)) in [("tv", tv_hash.as_str()), ("movies", MOVIE_HASH)]
            .into_iter()
            .enumerate()
        {
            assert!(removed.iter().any(|h| h == hash));
            let name = title(i == 0);
            let file = format!("{name}.mkv");
            let mut source = sources
                .iter()
                .find(|(d, _)| d == media)
                .unwrap()
                .1
                .join(format!("{media}-hrrdarr"));
            if hash_folder {
                source.push(hash);
            }
            if i == 0 {
                source.push(name);
            }
            // Reasoning: 0257 seeds TV season_folder_format='Season {season}' (#648), so default
            // TV imports land under Season 1 while movies stay directly under the movie root.
            let imported = if i == 0 {
                self.roots[i].join("Season 1").join(&file)
            } else {
                self.roots[i].join(&file)
            };
            for path in [source.join(&file), imported] {
                let bytes = std::fs::read(&path).unwrap();
                assert_eq!(bytes.len(), FILE_BYTES, "{path:?}");
                assert!(bytes.iter().all(|b| *b == i as u8 + 1), "{path:?}");
            }
        }
    }
}
