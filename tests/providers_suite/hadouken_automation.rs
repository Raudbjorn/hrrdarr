use axum::{Router, body::Body, http::Request};
use hrrdarr::{commands, db::Database, providers};
use serde_json::{Value, json};
use std::{path::PathBuf, sync::Arc};
use tower_service::Service;

#[path = "../support/transmission_rpc.rs"]
mod rpc;
#[tokio::test]
async fn tv_and_movie_import_restart_and_repeat_rss() {
    rpc::mixed_import(rpc::Client::Hadouken).await;
}
#[tokio::test]
async fn dropped_response_does_not_repeat_submission() {
    rpc::lost_response(rpc::Client::Hadouken).await;
}
#[tokio::test]
async fn incompatible_protocol_cannot_bind() {
    rpc::cross_protocol(rpc::Client::Hadouken).await;
}

pub(super) struct Scratch(pub(super) PathBuf);

impl Scratch {
    pub(super) fn new() -> Self {
        let path = std::env::temp_dir().join(format!("hrrdarr-hadouken-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&path).unwrap();
        Self(path)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).unwrap();
    }
}

pub(super) struct Api {
    router: Router,
    pub(super) db: Arc<Database>,
    pub(super) client: providers::RefreshClient,
}

impl Api {
    pub(super) async fn open(root: &Scratch) -> Self {
        let db = Arc::new(Database::open_local(root.0.join("db")).await.unwrap());
        let key = Arc::new(providers::CredentialKey::from_hex(&"37".repeat(32)).unwrap());
        let (router, client) = providers::router_with_refresh(db.clone(), Some(key));
        let router = router
            .merge(commands::router(db.clone()))
            .merge(hrrdarr::search::router(db.clone(), client.clone()))
            .merge(hrrdarr::remote_paths::router(db.clone()))
            .merge(hrrdarr::import::router(db.clone()));
        Self { router, db, client }
    }

    pub(super) async fn request(
        &self,
        method: &str,
        path: &str,
        input: Value,
        expected: u16,
    ) -> Value {
        let body = if input.is_null() {
            Body::empty()
        } else {
            Body::from(input.to_string())
        };
        let request = Request::builder()
            .method(method)
            .uri(path)
            .header("content-type", "application/json")
            .body(body)
            .unwrap();
        let response = self.router.clone().call(request).await.unwrap();
        let status = response.status().as_u16();
        let body = axum::body::to_bytes(response.into_body(), 1024 * 1024)
            .await
            .unwrap();
        let text = std::str::from_utf8(&body).unwrap();
        for secret in ["testpass", "wrong-password", "PRIVATE_HADOUKEN_FAILURE"] {
            assert!(!text.contains(secret), "sensitive {path} response");
        }
        assert_eq!(status, expected, "{method} {path}: {text}");
        serde_json::from_str(text).unwrap()
    }

    pub(super) async fn count(&self, sql: &str) -> i64 {
        let c = self.db.connect().await.unwrap();
        c.query(sql, ())
            .await
            .unwrap()
            .next()
            .await
            .unwrap()
            .unwrap()
            .get(0)
            .unwrap()
    }
}

#[tokio::test]
async fn disabled_draft_and_saved_probes_retain_credentials_and_recheck_version() {
    let root = Scratch::new();
    let api = Api::open(&root).await;
    let server = super::hadouken_protocol::daemon().await;
    for media in ["tv", "movies"] {
        let schema = api
            .request(
                "GET",
                &format!("/api/v1/providers/schema?media_type={media}&kind=download_client"),
                Value::Null,
                200,
            )
            .await;
        let template = schema["templates"]
            .as_array()
            .unwrap()
            .iter()
            .find(|v| v["implementation"] == "hadouken")
            .unwrap();
        assert_eq!(template["supported_media"], json!(["tv", "movies"]));
        assert_eq!(template["enabled"], false);
        assert_eq!(
            template["defaults"]["endpoint_hint"],
            "http://hadouken.example:7070"
        );
    }
    let config = json!({
        "name":"Hadouken","priority":1,"enabled":false,
        "settings":{"implementation":"hadouken","endpoint":server.endpoint,
            "tv":{"category":"sonarr-tv"}, "movies":{"category":"radarr"}},
        "credentials":{"kind":"username_password","username":"testuser","password":"testpass"}
    });
    let draft = "/api/v1/providers/test-draft";
    let mut invalid = config.clone();
    invalid["settings"]["movies"]["category"] = json!("sonarr-tv");
    api.request("POST", "/api/v1/providers", invalid, 400).await;
    let mut wrong = config.clone();
    wrong["credentials"]["password"] = json!("wrong-password");
    let failed = api
        .request("POST", draft, json!({"source":null,"config":wrong}), 502)
        .await;
    assert_eq!(failed["error"]["code"], "authentication");
    let result = api
        .request("POST", draft, json!({"source":null,"config":config}), 200)
        .await;
    assert_eq!(result["result"]["domains"], json!(["tv", "movies"]));
    assert_eq!(api.count("SELECT count(*) FROM providers").await, 0);

    let saved = api.request("POST", "/api/v1/providers", config, 201).await;
    let path = format!("/api/v1/providers/{}", saved["id"].as_str().unwrap());
    let test = format!("{path}/test");
    server.set_version("5.0.9");
    let failed = api.request("POST", &test, Value::Null, 422).await;
    assert_eq!(failed["error"]["code"], "unsupported");
    let saved = api.request("GET", &path, Value::Null, 200).await;
    assert_eq!(saved["enabled"], false);
    assert_eq!(saved["has_credentials"], true);
    assert_eq!(saved["test_status"], "failure");
    server.set_version("5.1.0");
    let update = json!({
        "name":"Hadouken shared","revision":saved["revision"],"enabled":true,
        "priority":1,"settings":saved["settings"]
    });
    let enabled = api.request("PUT", &path, update, 200).await;
    assert_eq!(enabled["enabled"], true);
    assert_eq!(enabled["has_credentials"], true);
    let tested = api.request("POST", &test, Value::Null, 200).await;
    assert_eq!(tested["result"]["client_version"], "5.1.0");
    assert_eq!(tested["result"]["domains"], json!(["tv", "movies"]));
    server.assert_read_only();
}
