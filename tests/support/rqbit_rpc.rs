//! Synthetic RQBit v8 endpoint. Only files registered by the test can be deleted.
use axum::{
    Json, Router,
    body::Bytes,
    extract::State,
    http::{HeaderMap, Method, StatusCode, Uri},
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    path::PathBuf,
    sync::{Arc, Mutex},
};
use tokio::sync::Notify;
use uuid::Uuid;

pub struct Scratch(pub PathBuf);
impl Scratch {
    pub fn new() -> Self {
        let root = std::env::temp_dir().join(format!("hrrdarr-rqbit-{}", Uuid::new_v4()));
        fs::create_dir(&root).unwrap();
        Self(root)
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub struct Server(tokio::task::JoinHandle<()>);
impl Server {
    pub async fn stop(mut self) {
        self.0.abort();
        let _ = (&mut self.0).await;
    }
}
impl Drop for Server {
    fn drop(&mut self) {
        self.0.abort();
    }
}

pub async fn serve(router: Router) -> (String, Server) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    (origin, Server(server))
}

#[derive(Default)]
pub struct WithheldReply {
    pub applied: Notify,
    pub release: Notify,
}

#[derive(Default)]
pub struct Remote {
    pub version: String,
    pub authorization: Option<String>,
    pub torrents: Vec<Value>,
    pub next_add: Option<Value>,
    pub adds: Vec<(String, String, Bytes)>,
    pub controls: Vec<(String, String)>,
    pub files: BTreeMap<String, PathBuf>,
    pub changed_detail: bool,
    pub ignore_start: bool,
    pub lose_add: bool,
    pub hold_removal: Option<Arc<WithheldReply>>,
}

pub fn torrent(hash: &str, category: &str, name: &str, size: u64) -> Value {
    json!({
        "info_hash":hash, "output_folder":format!("/remote/{category}/{hash}"), "name":name,
        "stats":{"state":"live", "finished":true, "total_bytes":size, "progress_bytes":size,
            "uploaded_bytes":size * 2, "file_progress":[size], "live":{"upload_speed":{"mbps":0.25}}},
        "files":[{"name":format!("{name}.mkv"), "length":size, "included":true}]
    })
}

pub async fn start() -> (String, Arc<Mutex<Remote>>, Server) {
    let remote = Arc::new(Mutex::new(Remote {
        version: "8.0.0".into(),
        ..Default::default()
    }));
    let (origin, server) = serve(Router::new().fallback(respond).with_state(remote.clone())).await;
    (format!("{origin}/rq"), remote, server)
}

async fn respond(
    State(remote): State<Arc<Mutex<Remote>>>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let hold = {
        let mut state = remote.lock().unwrap();
        if headers.get("authorization").map(|h| h.to_str().unwrap())
            != state.authorization.as_deref()
        {
            return (StatusCode::UNAUTHORIZED, "PRIVATE_RQBIT_DENIAL").into_response();
        }
        let path = uri.path().strip_prefix("/rq/").unwrap();
        if method == Method::GET {
            return match path {
                "" => Json(json!({"version":state.version})).into_response(),
                "torrents" => {
                    assert_eq!(uri.query(), Some("with_stats=true"));
                    Json(json!({"torrents":state.torrents})).into_response()
                }
                _ => {
                    let hash = path.strip_prefix("torrents/").unwrap();
                    let Some(row) = state.torrents.iter().find(|t| t["info_hash"] == hash) else {
                        return StatusCode::NOT_FOUND.into_response();
                    };
                    let mut item = row.clone();
                    if state.changed_detail {
                        item["output_folder"] = json!("/foreign");
                    }
                    Json(item).into_response()
                }
            };
        }
        assert_eq!(method, Method::POST);
        if path == "torrents" {
            let query: BTreeMap<_, _> =
                url::form_urlencoded::parse(uri.query().unwrap().as_bytes())
                    .into_owned()
                    .collect();
            assert_eq!(query["overwrite"], "false");
            state.adds.push((
                query["output_folder"].clone(),
                query["is_url"].clone(),
                body,
            ));
            let Some(item) = state.next_add.take() else {
                return StatusCode::CONFLICT.into_response();
            };
            state.torrents.push(item.clone());
            if state.lose_add {
                return StatusCode::BAD_GATEWAY.into_response();
            }
            return Json(json!({"output_folder":item["output_folder"], "details":{"info_hash":item["info_hash"]}})).into_response();
        }
        let (hash, action) = path
            .strip_prefix("torrents/")
            .unwrap()
            .split_once('/')
            .unwrap();
        state.controls.push((hash.into(), action.into()));
        assert!(body.is_empty());
        let Some(index) = state.torrents.iter().position(|t| t["info_hash"] == hash) else {
            return StatusCode::NOT_FOUND.into_response();
        };
        match action {
            "pause" => state.torrents[index]["stats"]["state"] = json!("paused"),
            "start" if state.ignore_start => {}
            "start" => state.torrents[index]["stats"]["state"] = json!("live"),
            "forget" | "delete" => {
                state.torrents.remove(index);
                if action == "delete" {
                    fs::remove_file(state.files.get(hash).unwrap()).unwrap();
                }
            }
            _ => return StatusCode::BAD_REQUEST.into_response(),
        }
        state.hold_removal.take()
    };
    if let Some(hold) = hold {
        hold.applied.notify_one();
        hold.release.notified().await;
    }
    Json(json!({})).into_response()
}
