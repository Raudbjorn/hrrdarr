//! Real installed-identity middleware against a private loopback listener.
//! Use both real V3 mounts to exercise the same key selection as the installed server.
use axum::Router;
use hrrdarr::{backup, db::Database, host::HostConfig};
use reqwest::{
    Client, RequestBuilder, Response, StatusCode,
    header::{CACHE_CONTROL, COOKIE, ORIGIN, SET_COOKIE},
};
use serde_json::{Value, json};
use std::{
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

pub(super) struct Scratch(pub(super) PathBuf);
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
pub(super) struct Fixture {
    pub(super) router: Router,
    task: tokio::task::JoinHandle<()>,
    pub(super) db: Arc<Database>,
    pub(super) origin: String,
    pub(super) client: Client,
}
impl Drop for Fixture {
    fn drop(&mut self) {
        self.task.abort();
    }
}
pub(super) struct Admin {
    pub(super) cookie: String,
    pub(super) csrf: String,
}
pub(super) async fn value(response: Response) -> Value {
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()[CACHE_CONTROL], "no-store");
    serde_json::from_slice(&response.bytes().await.unwrap()).unwrap()
}
impl Fixture {
    pub(super) async fn shutdown(self) {
        // Aborting the accept loop does not release the connection tasks' database handles.
        let owner = Arc::downgrade(&self.db);
        drop(self);
        tokio::time::timeout(Duration::from_secs(10), async {
            while owner.strong_count() != 0 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("previous listener retained the database");
    }
    pub(super) async fn start(path: &Path) -> Self {
        Self::with_host(path, HostConfig::from_values(None, None).unwrap()).await
    }
    pub(super) async fn with_host(path: &Path, host: HostConfig) -> Self {
        Self::launch(path, host.for_installed_ui()).await
    }
    async fn launch(path: &Path, host: HostConfig) -> Self {
        let db = Arc::new(Database::open_local(path).await.unwrap());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let bound = listener.local_addr().unwrap();
        // Backup commands sit beside the backup routes, so the operator boundary covers both.
        let app = backup::router(db.clone())
            .merge(hrrdarr::commands::router(db.clone()))
            .merge(hrrdarr::health::router(db.clone()));
        let protected = host
            .apply_with_identity(app, bound, db.clone())
            .await
            .unwrap();
        let router = protected.clone();
        let task = tokio::spawn(async move {
            axum::serve(
                listener,
                protected.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .await
            .unwrap();
        });
        let client = Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(15))
            .build()
            .unwrap();
        Self {
            router,
            task,
            db,
            origin: format!("http://{bound}"),
            client,
        }
    }
    pub(super) fn get(&self, path: &str) -> RequestBuilder {
        self.client.get(format!("{}{path}", self.origin))
    }
    pub(super) fn post(&self, path: &str, body: Value) -> RequestBuilder {
        self.client
            .post(format!("{}{path}", self.origin))
            .header(ORIGIN, &self.origin)
            .header("content-type", "application/json")
            .body(body.to_string())
    }
    pub(super) async fn admin(&self, setup: Option<&Path>) -> Admin {
        let mut payload = json!({"username":"owner","password":"test only password"});
        let action = if let Some(path) = setup {
            payload["setup_token"] = json!(
                std::fs::read_to_string(path.with_added_extension("setup"))
                    .unwrap()
                    .trim()
            );
            "setup"
        } else {
            "login"
        };
        let response = self
            .post(&format!("/api/v1/auth/{action}"), payload)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let cookie = response.headers()[SET_COOKIE]
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_owned();
        let csrf = value(response).await["csrf_token"]
            .as_str()
            .unwrap()
            .to_owned();
        Admin { cookie, csrf }
    }
    pub(super) fn change(
        &self,
        admin: &Admin,
        app: &str,
        action: &str,
        revision: i64,
    ) -> RequestBuilder {
        self.post(
            &format!("/api/v1/auth/keys/{app}/{action}"),
            json!({"expected_revision":revision}),
        )
        .header(COOKIE, &admin.cookie)
        .header("x-csrf-token", &admin.csrf)
    }
    pub(super) async fn issue(&self, admin: &Admin, app: &str, revision: i64) -> String {
        let response = self
            .change(admin, app, "rotate", revision)
            .send()
            .await
            .unwrap();
        let issued = value(response).await;
        assert_eq!(issued["application"], app);
        assert_eq!(issued["revision"], revision + 1);
        let key = issued["key"].as_str().unwrap().to_owned();
        assert_eq!(key.len(), 32);
        key
    }
}

const LIST: &str = "/api/v1/auth/keys";
const TARGETS: [(&str, &str); 3] = [
    ("native", "/api/v1/config/host"),
    ("sonarr", "/sonarr/api/v3/system/status"),
    ("radarr", "/radarr/api/v3/system/status"),
];

#[tokio::test]
async fn fresh_api_only_host_answers_instance_ping() {
    let root = Scratch(std::env::temp_dir().join(format!("hrrdarr-ping-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir(&root.0).unwrap();
    let host = HostConfig::from_values(None, None).unwrap();
    let server = Fixture::launch(&root.0.join("library.db"), host).await;
    let reply = server.get("/ping").send().await.unwrap();
    assert_eq!(reply.status(), 200);
    assert_eq!(reply.text().await.unwrap(), r#"{"status":"OK"}"#);
    assert_eq!(
        server
            .get("/api/v1/auth/status")
            .send()
            .await
            .unwrap()
            .status(),
        404
    );
}

#[tokio::test]
async fn v3_answers_browser_dashboards_and_anonymous_health_checks() {
    let root = Scratch(std::env::temp_dir().join(format!("hrrdarr-cors-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir(&root.0).unwrap();
    let path = root.0.join("library.db");
    let server = Fixture::start(&path).await;
    let admin = server.admin(Some(&path)).await;
    let elsewhere = "http://dashboard.example";
    for path in ["/ping", "/sonarr/ping", "/radarr/ping"] {
        let reply = server.get(path).send().await.unwrap();
        assert_eq!(reply.status(), 200, "{path}");
        assert_eq!(reply.text().await.unwrap(), r#"{"status":"OK"}"#);
        let head = server.client.head(format!("{}{path}", server.origin));
        assert_eq!(head.send().await.unwrap().status(), 200, "{path}");
    }
    for (app, version) in [("sonarr", "4.0.16.0"), ("radarr", "6.0.4.0")] {
        let key = server.issue(&admin, app, 0).await;
        // A missing cover reaches the handler only with the matching application key.
        for mount in ["sonarr", "radarr"] {
            let cover = format!("/{mount}/MediaCover/1/poster.jpg");
            assert_eq!(server.get(&cover).send().await.unwrap().status(), 401);
            let reply = server
                .get(&cover)
                .header("x-api-key", &key)
                .send()
                .await
                .unwrap();
            assert_eq!(reply.status(), if mount == app { 404 } else { 401 });
        }
        let status = format!("/{app}/api/v3/system/status");
        let command = format!("{}/{app}/api/v3/command", server.origin);
        let preflight = server
            .client
            .request(reqwest::Method::OPTIONS, &command)
            .header(ORIGIN, elsewhere)
            .header("access-control-request-method", "POST")
            .header("access-control-request-headers", "x-api-key")
            .send()
            .await
            .unwrap();
        assert_eq!(preflight.status(), 204);
        assert_eq!(preflight.headers()["access-control-allow-origin"], "*");
        assert!(
            preflight.headers()["access-control-allow-headers"]
                .to_str()
                .unwrap()
                .contains("x-api-key")
        );
        let refused = server.get(&status).header(ORIGIN, elsewhere).send();
        let refused = refused.await.unwrap();
        assert_eq!(refused.status(), 401);
        assert_eq!(refused.headers()["access-control-allow-origin"], "*");
        let reply = server
            .get(&status)
            .header(ORIGIN, elsewhere)
            .header("x-api-key", &key)
            .send()
            .await
            .unwrap();
        assert_eq!(reply.headers()["x-application-version"], version);
        assert!(
            !reply
                .headers()
                .contains_key("access-control-allow-credentials")
        );
        let body = value(reply).await;
        assert_eq!(body["version"], version);
        assert_eq!(body["packageVersion"], env!("CARGO_PKG_VERSION"));
        // A cross-origin write works with the key, but a signed-in browser adds nothing to it:
        // resetting a key still needs the operator on this origin.
        let write = |name: &str| {
            server
                .client
                .post(&command)
                .header(ORIGIN, elsewhere)
                .header("x-api-key", &key)
                .header(COOKIE, &admin.cookie)
                .header("x-csrf-token", &admin.csrf)
                .header("content-type", "application/json")
                .body(json!({"name": name}).to_string())
                .send()
        };
        // The unknown name is refused by the handler, so the key let this origin in.
        assert_eq!(write("Unknown").await.unwrap().status(), 400);
        assert_eq!(write("ResetApiKey").await.unwrap().status(), 403);
    }
    // The native API stays same-origin.
    let native = server.get("/api/v1/auth/status").header(ORIGIN, elsewhere);
    let native = native.send().await.unwrap();
    assert!(!native.headers().contains_key("access-control-allow-origin"));
    assert_eq!(native.headers()["x-content-type-options"], "nosniff");
    let write = server
        .client
        .post(format!("{}/api/v1/auth/logout", server.origin))
        .header(ORIGIN, elsewhere);
    assert_eq!(write.send().await.unwrap().status(), 403);
}

#[tokio::test]
async fn health_stream_reauthenticates_and_recovers_an_ahead_cursor() {
    let root =
        Scratch(std::env::temp_dir().join(format!("hrrdarr-stream-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir(&root.0).unwrap();
    let path = root.0.join("library.db");
    let server = Fixture::start(&path).await;
    let admin = server.admin(Some(&path)).await;
    let stream = "/api/v1/health/events?after_sequence=42";
    assert_eq!(server.get(stream).send().await.unwrap().status(), 401);
    assert_eq!(
        server
            .get(stream)
            .header(COOKIE, &admin.cookie)
            .send()
            .await
            .unwrap()
            .status(),
        401
    );
    for app in ["sonarr", "radarr"] {
        let key = server.issue(&admin, app, 0).await;
        assert_eq!(
            server
                .get(stream)
                .header("x-api-key", key)
                .send()
                .await
                .unwrap()
                .status(),
            401
        );
    }
    let authorized = |url: &str| {
        server
            .get(url)
            .header(COOKIE, &admin.cookie)
            .header("x-csrf-token", &admin.csrf)
    };
    assert_eq!(
        authorized("/api/v1/health/events?after_sequence=-1")
            .send()
            .await
            .unwrap()
            .status(),
        400
    );
    let mut response = authorized(stream).send().await.unwrap();
    assert_eq!(response.status(), 200);
    assert_eq!(response.headers()["content-type"], "text/event-stream");
    assert!(
        response.headers()[CACHE_CONTROL]
            .to_str()
            .unwrap()
            .contains("no-store")
    );
    let mut frame = Vec::new();
    while !frame.ends_with(b"\n\n") {
        frame.extend_from_slice(&response.chunk().await.unwrap().unwrap());
        assert!(frame.len() < 2048);
    }
    let frame = String::from_utf8(frame).unwrap();
    assert!(
        frame.contains("event: transitions") && frame.contains("id: 0"),
        "{frame}"
    );
    let page: Value = serde_json::from_str(
        frame
            .lines()
            .find_map(|s| s.strip_prefix("data: "))
            .unwrap(),
    )
    .unwrap();
    assert_eq!(page["gap"], true);
    assert_eq!(page["next_cursor"], 0);
    assert_eq!(page["items"], json!([]));
    drop(response);
    assert!(
        server
            .post("/api/v1/auth/logout", json!({}))
            .header(COOKIE, &admin.cookie)
            .header("x-csrf-token", &admin.csrf)
            .send()
            .await
            .unwrap()
            .status()
            .is_success()
    );
    assert_eq!(authorized(stream).send().await.unwrap().status(), 401);
    server.shutdown().await;
}

#[tokio::test]
async fn rotated_application_keys_remain_separate_across_restart_and_revoke() {
    let root = Scratch(std::env::temp_dir().join(format!("hrrdarr-keys-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir(&root.0).unwrap();
    let path = root.0.join("library.db");
    let server = Fixture::start(&path).await;
    assert_eq!(server.get(LIST).send().await.unwrap().status(), 401);
    let admin = server.admin(Some(&path)).await;
    let rotation = "/api/v1/auth/keys/native/rotate";
    // The session is incomplete without the separate tab proof.
    assert_eq!(
        server
            .post(rotation, json!({"expected_revision":0}))
            .header(COOKIE, &admin.cookie)
            .send()
            .await
            .unwrap()
            .status(),
        401
    );
    let mut keys = Vec::new();
    for (app, _) in TARGETS {
        keys.push(server.issue(&admin, app, 0).await);
    }
    let listed = value(
        server
            .get(LIST)
            .header(COOKIE, &admin.cookie)
            .header("x-csrf-token", &admin.csrf)
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(listed["items"].as_array().unwrap().len(), 3);
    for item in listed["items"].as_array().unwrap() {
        assert_eq!(item["configured"], true);
        assert_eq!(item["revision"], 1);
        assert!(item.get("key").is_none() && item.get("key_digest").is_none());
    }
    {
        let c = server.db.connect().await.unwrap();
        for (index, (application, _)) in TARGETS.iter().enumerate() {
            let row = c
                .query(
                    "SELECT key_digest FROM application_credentials WHERE application=?",
                    [*application],
                )
                .await
                .unwrap()
                .next()
                .await
                .unwrap()
                .unwrap();
            let digest = row.get::<String>(0).unwrap();
            assert_eq!(digest.len(), 64);
            assert!(!keys.iter().any(|k| digest.contains(k)));
            assert!(!listed.to_string().contains(&keys[index]));
        }
    }
    server.shutdown().await;
    let server = Fixture::start(&path).await;
    assert_eq!(
        server
            .get(LIST)
            .header(COOKIE, &admin.cookie)
            .header("x-csrf-token", &admin.csrf)
            .send()
            .await
            .unwrap()
            .status(),
        401
    );
    let admin = server.admin(None).await;
    for (index, (_, path)) in TARGETS.iter().enumerate() {
        for (key_index, key) in keys.iter().enumerate() {
            let status = server
                .get(path)
                .header("X-Api-Key", key)
                .send()
                .await
                .unwrap()
                .status();
            assert_eq!(status, if key_index == index { 200 } else { 401 });
        }
        if index > 0 {
            let own = &keys[index];
            let other = &keys[3 - index];
            let (mount, filename) = if index == 1 {
                ("sonarr", "Sonarr")
            } else {
                ("radarr", "Radarr")
            };
            let feed = format!("/{mount}/feed/v3/calendar/{filename}.ics");
            for request in [
                server.get(&feed),
                server.get(&feed).header("x-api-key", &keys[0]),
                server.get(&feed).header("x-api-key", other),
                server.get(&feed).header(COOKIE, &admin.cookie),
            ] {
                assert_eq!(request.send().await.unwrap().status(), 401);
            }
            // A subscription link uses the query carrier. The host must strip
            // the disposable key before the feed validates its own selectors.
            for request in [
                server.get(&feed).header("x-api-key", own),
                server
                    .get(&feed.to_ascii_lowercase())
                    .header("x-api-key", own),
                server.get(&format!("{feed}?pastDays=0&apikey={own}&futureDays=1")),
            ] {
                let response = request
                    .send()
                    .await
                    .map_err(reqwest::Error::without_url)
                    .unwrap();
                assert_eq!(response.status(), 200);
                assert_eq!(response.headers()[CACHE_CONTROL], "no-store");
                assert!(
                    response.headers()["content-type"]
                        .to_str()
                        .unwrap()
                        .starts_with("text/calendar")
                );
                let body = response
                    .text()
                    .await
                    .map_err(reqwest::Error::without_url)
                    .unwrap();
                assert!(body.starts_with("BEGIN:VCALENDAR\r\n"));
                assert!(body.ends_with("END:VCALENDAR\r\n"));
                assert!(!keys.iter().any(|key| body.contains(key)));
            }
            // V3 chooses one carrier. A bad higher-priority value cannot fall back.
            for (request, expected) in [
                (server.get(path).header("authorization", own), 200),
                (server.get(path).bearer_auth(own), 200),
                (server.get(path).bearer_auth(other), 401),
                (
                    server.get(path).header("x-api-key", other).bearer_auth(own),
                    401,
                ),
                (
                    server.get(path).header("x-api-key", own).bearer_auth(other),
                    200,
                ),
                (
                    server
                        .get(&format!("{path}?apikey={own}"))
                        .header("x-api-key", other),
                    200,
                ),
                (
                    server
                        .get(&format!("{path}?apikey={other}"))
                        .header("x-api-key", own),
                    401,
                ),
                (
                    server.get(&format!("{path}?apikey={own}&apikey={own}")),
                    401,
                ),
            ] {
                let response = request.send().await.unwrap();
                assert_eq!(response.status(), expected);
                assert_eq!(response.headers()[CACHE_CONTROL], "no-store");
                assert!(!response.text().await.unwrap().contains(own));
            }

            assert_eq!(
                server
                    .get(path)
                    .header(COOKIE, &admin.cookie)
                    .header("x-csrf-token", &admin.csrf)
                    .send()
                    .await
                    .unwrap()
                    .status(),
                401
            );
        }
    }
    assert_eq!(
        server
            .get(LIST)
            .header("x-api-key", &keys[0])
            .send()
            .await
            .unwrap()
            .status(),
        401
    );
    assert_eq!(
        server
            .change(&admin, "native", "rotate", 1)
            .header("x-api-key", &keys[0])
            .send()
            .await
            .unwrap()
            .status(),
        401
    );
    assert_eq!(
        server
            .get(TARGETS[0].1)
            .header("x-api-key", &keys[0])
            .header("x-api-key", &keys[0])
            .send()
            .await
            .unwrap()
            .status(),
        401
    );
    assert_eq!(
        server
            .get("/api/v1/config/host?apikey=invalid")
            .header(COOKIE, &admin.cookie)
            .header("x-csrf-token", &admin.csrf)
            .send()
            .await
            .unwrap()
            .status(),
        403
    );
    let current = server.issue(&admin, "sonarr", 1).await;
    assert_eq!(
        server
            .change(&admin, "sonarr", "rotate", 1)
            .send()
            .await
            .unwrap()
            .status(),
        409
    );
    assert_eq!(
        server
            .get(TARGETS[1].1)
            .header("x-api-key", &keys[1])
            .send()
            .await
            .unwrap()
            .status(),
        401
    );
    assert_eq!(
        server
            .get(TARGETS[1].1)
            .header("x-api-key", &current)
            .send()
            .await
            .unwrap()
            .status(),
        200
    );
    let revoked = value(
        server
            .change(&admin, "sonarr", "revoke", 2)
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(revoked["configured"], false);
    assert_eq!(revoked["revision"], 3);
    assert!(revoked.get("key").is_none());
    assert_eq!(
        server
            .get(TARGETS[1].1)
            .header("x-api-key", &current)
            .send()
            .await
            .unwrap()
            .status(),
        401
    );
    assert_eq!(
        server
            .get(TARGETS[2].1)
            .header("x-api-key", &keys[2])
            .send()
            .await
            .unwrap()
            .status(),
        200
    );
}

#[tokio::test]
async fn local_reset_expires_consumes_once_and_revokes_other_access() {
    use std::os::unix::fs::PermissionsExt;
    let root =
        Scratch(std::env::temp_dir().join(format!("hrrdarr-reset-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir(&root.0).unwrap();
    let path = root.0.join("library.db");
    let reset = path.with_added_extension("reset");
    let server = Fixture::start(&path).await;
    let admin = server.admin(Some(&path)).await;
    let key = server.issue(&admin, "native", 0).await;
    let issue = || {
        std::process::Command::new(env!("CARGO_BIN_EXE_hrrdarr"))
            .env_clear()
            .args(["issue-admin-reset"])
            .arg(&path)
            .output()
            .unwrap()
    };
    assert!(
        !issue().status.success(),
        "a running instance owns this database"
    );
    // A staged backup replaces the database on startup. Issue the reset only
    // against the account that will actually be present after that restart.
    let backup = backup::create_backup(
        &server.db,
        backup::BackupType::Manual,
        backup::BackupLimits::command(),
    )
    .await
    .unwrap();
    let stage = format!("/api/v1/system/backups/{}/restore", backup.backup.id);
    let stage_backup = |server: &Fixture, admin: &Admin| {
        server
            .post(&stage, json!({}))
            .header(COOKIE, &admin.cookie)
            .header("x-csrf-token", &admin.csrf)
    };
    assert_eq!(
        stage_backup(&server, &admin).send().await.unwrap().status(),
        StatusCode::ACCEPTED
    );
    server.shutdown().await;
    assert!(
        !issue().status.success(),
        "pending restore takes precedence"
    );
    assert!(!reset.exists());
    assert!(matches!(
        backup::apply_pending_restore(&path).await.unwrap(),
        backup::RestoreOutcome::Applied { .. }
    ));
    let output = issue();
    assert!(output.status.success());
    assert_eq!(
        std::fs::metadata(&reset).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let token = std::fs::read_to_string(&reset).unwrap();
    assert!(!String::from_utf8_lossy(&output.stdout).contains(token.trim()));
    assert!(!String::from_utf8_lossy(&output.stderr).contains(token.trim()));
    assert!(
        !issue().status.success(),
        "do not replace an outstanding file"
    );
    let server = Fixture::start(&path).await;
    let admin = server.admin(None).await;
    let submit = || {
        server.post("/api/v1/auth/reset",json!({"username":"recovered","password":"a new local password","setup_token":token.trim()}))
    };
    assert_eq!(
        submit()
            .header("x-forwarded-for", "127.0.0.1")
            .send()
            .await
            .unwrap()
            .status(),
        403
    );
    let c = server.db.connect().await.unwrap();
    c.execute("UPDATE administrator_reset SET expires_at=1", ())
        .await
        .unwrap();
    assert_eq!(submit().send().await.unwrap().status(), 403);
    assert_eq!(
        server
            .get(TARGETS[0].1)
            .header("x-api-key", &key)
            .send()
            .await
            .unwrap()
            .status(),
        200
    );
    // Move only this fixture's clock boundary so the same token can exercise one-use admission.
    c.execute(
        "UPDATE administrator_reset SET expires_at=unixepoch()+60",
        (),
    )
    .await
    .unwrap();
    // A restore can also arrive after the offline command. Recovery must not
    // report success if the next startup would undo the credential changes.
    assert_eq!(
        stage_backup(&server, &admin).send().await.unwrap().status(),
        StatusCode::ACCEPTED
    );
    assert_eq!(
        submit().send().await.unwrap().status(),
        StatusCode::SERVICE_UNAVAILABLE
    );
    assert!(reset.exists());
    assert_eq!(
        server
            .client
            .delete(format!("{}/api/v1/system/restore", server.origin))
            .header(ORIGIN, &server.origin)
            .header(COOKIE, &admin.cookie)
            .header("x-csrf-token", &admin.csrf)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NO_CONTENT
    );
    // A non-root owner can read the token but cannot unlink it in this directory.
    // Recovery must leave both the pending request and the old account intact.
    if !rustix::process::geteuid().is_root() {
        let original = std::fs::metadata(&root.0).unwrap().permissions();
        std::fs::set_permissions(&root.0, std::fs::Permissions::from_mode(0o500)).unwrap();
        let refused = submit().send().await;
        std::fs::set_permissions(&root.0, original).unwrap();
        assert_eq!(refused.unwrap().status(), StatusCode::SERVICE_UNAVAILABLE);
        assert!(reset.exists());
        assert_eq!(
            server
                .get(TARGETS[0].1)
                .header("x-api-key", &key)
                .send()
                .await
                .unwrap()
                .status(),
            200
        );
    }
    // Hold an in-process write at JSON extraction. The unused app's revision stays
    // unchanged, so only a current administrator can authorize the eventual write.
    use tower_service::Service;
    let (mut sender, body) = hyper::Body::channel();
    let request = axum::http::Request::post("/api/v1/auth/keys/radarr/rotate")
        .header("host", server.origin.strip_prefix("http://").unwrap())
        .header(ORIGIN, &server.origin)
        .header(COOKIE, &admin.cookie)
        .header("x-csrf-token", &admin.csrf)
        .header("content-type", "application/json")
        .extension(axum::extract::ConnectInfo(SocketAddr::from((
            [127, 0, 0, 1],
            8000,
        ))))
        .body(axum::body::Body::from_stream(body))
        .unwrap();
    let pending = tokio::spawn(server.router.clone().call(request));
    tokio::time::timeout(Duration::from_secs(5), async {
        sender.send_data("{".into()).await.unwrap();
        sender
            .send_data(r#""expected_revision":"#.into())
            .await
            .unwrap();
    })
    .await
    .unwrap();
    assert_eq!(submit().send().await.unwrap().status(), 200);
    sender.send_data("0}".into()).await.unwrap();
    drop(sender);
    assert_eq!(
        pending.await.unwrap().unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    let row = c
        .query(
            "SELECT key_digest IS NULL FROM application_credentials WHERE application='radarr'",
            (),
        )
        .await
        .unwrap()
        .next()
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row.get::<i64>(0).unwrap(), 1);
    assert!(!reset.exists());
    assert_eq!(submit().send().await.unwrap().status(), 403);
    assert_eq!(
        server
            .get(LIST)
            .header(COOKIE, &admin.cookie)
            .header("x-csrf-token", &admin.csrf)
            .send()
            .await
            .unwrap()
            .status(),
        401
    );
    assert_eq!(
        server
            .get(TARGETS[0].1)
            .header("x-api-key", &key)
            .send()
            .await
            .unwrap()
            .status(),
        401
    );
    let login = server.post(
        "/api/v1/auth/login",
        json!({"username":"recovered","password":"a new local password"}),
    );
    assert_eq!(login.send().await.unwrap().status(), 200);
}

#[tokio::test]
async fn basic_sign_in_exchanges_one_header_for_a_scoped_session() {
    let root =
        Scratch(std::env::temp_dir().join(format!("hrrdarr-basic-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir(&root.0).unwrap();
    let path = root.0.join("library.db");
    let server = Fixture::start(&path).await;
    server.admin(Some(&path)).await;
    let status = value(server.get("/api/v1/auth/status").send().await.unwrap()).await;
    assert_eq!(status["basic"], false);
    assert_eq!(status["oidc"], false);
    for action in ["basic", "oidc"] {
        let response = server
            .post(&format!("/api/v1/auth/{action}"), json!({}))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 403);
        assert!(!response.headers().contains_key("www-authenticate"));
    }
    server.shutdown().await;
    let server = Fixture::with_host(
        &path,
        HostConfig::from_values(None, None)
            .unwrap()
            .with_basic_login(),
    )
    .await;
    let status = value(server.get("/api/v1/auth/status").send().await.unwrap()).await;
    assert_eq!(status["basic"], true);
    assert_eq!(status["oidc"], false);
    let start = || {
        server
            .client
            .post(format!("{}/api/v1/auth/basic", server.origin))
    };
    let same_origin = || start().header(ORIGIN, &server.origin);
    let challenge = same_origin().send().await.unwrap();
    assert_eq!(challenge.status(), 401);
    assert_eq!(
        challenge.headers()["www-authenticate"],
        r#"Basic realm="hrrdarr", charset="UTF-8""#
    );
    for request in [
        start(),
        start().header(ORIGIN, "https://example.invalid"),
        same_origin().header("x-forwarded-for", "127.0.0.1"),
        same_origin().header("x-api-key", "test"),
    ] {
        assert_eq!(
            request
                .basic_auth("owner", Some("test only password"))
                .send()
                .await
                .unwrap()
                .status(),
            403
        );
    }
    for request in [
        same_origin().header("authorization", "Basic invalid"),
        same_origin().basic_auth("owner", Some("wrong password")),
        same_origin()
            .basic_auth("owner", Some("test only password"))
            .header("authorization", "Basic invalid"),
    ] {
        let failure = request.send().await.unwrap();
        assert_eq!(failure.status(), 401);
        assert!(!failure.headers().contains_key(SET_COOKIE));
    }
    let response = same_origin()
        .basic_auth("owner", Some("test only password"))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    let cookie = response.headers()[SET_COOKIE]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_owned();
    let body = value(response).await;
    assert_eq!(body["username"], "owner");
    assert!(body["csrf_token"].is_string());
    assert_eq!(
        server
            .get(LIST)
            .header(COOKIE, &cookie)
            .header("x-csrf-token", body["csrf_token"].as_str().unwrap())
            .send()
            .await
            .unwrap()
            .status(),
        200
    );
    // The ordinary session still requires the separate tab proof after a Basic exchange.
    assert_eq!(
        server
            .post("/api/v1/auth/logout", json!({}))
            .header(COOKIE, &cookie)
            .send()
            .await
            .unwrap()
            .status(),
        401
    );
    for (_, target) in TARGETS {
        // A cached Authorization header never authorizes resources on its own.
        assert_eq!(
            server
                .get(target)
                .basic_auth("owner", Some("test only password"))
                .send()
                .await
                .unwrap()
                .status(),
            401
        );
    }
}

#[tokio::test]
async fn signalr_hubs_follow_commits_and_revoke_scoped_access() {
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::{connect_async, tungstenite::Message};
    let root = Scratch(std::env::temp_dir().join(format!("hrrdarr-hubs-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir(&root.0).unwrap();
    let path = root.0.join("library.db");
    let server = Fixture::start(&path).await;
    let admin = server.admin(Some(&path)).await;
    for (app, other, entity) in [
        ("sonarr", "radarr", "series"),
        ("radarr", "sonarr", "movie"),
    ] {
        let key = server.issue(&admin, app, 0).await;
        let negotiate = |mount: &str| {
            server
                .client
                .post(format!(
                    "{}/{mount}/signalr/messages/negotiate?negotiateVersion=1",
                    server.origin
                ))
                .header("x-api-key", &key)
        };
        assert_eq!(negotiate(other).send().await.unwrap().status(), 401);
        let result = value(negotiate(app).send().await.unwrap()).await;
        assert_eq!(result["negotiateVersion"], 1);
        let uri = format!(
            "{}/{app}/signalr/messages?id={}&access_token={key}",
            server.origin.replace("http:", "ws:"),
            result["connectionToken"].as_str().unwrap()
        );
        let (mut socket, _) = connect_async(uri).await.unwrap();
        socket
            .send(Message::text("{\"protocol\":\"json\",\"version\":1}\x1e"))
            .await
            .unwrap();
        assert_eq!(
            socket.next().await.unwrap().unwrap().into_text().unwrap(),
            "{}\x1e"
        );
        let version = socket.next().await.unwrap().unwrap().into_text().unwrap();
        assert!(version.contains("\"name\":\"version\""));
        // SignalR clients may coalesce heartbeats and vary JSON whitespace.
        socket
            .send(Message::Text("{ \"type\": 6 }\x1e{\"type\":6}\x1e".into()))
            .await
            .unwrap();
        let c = server.db.connect().await.unwrap();
        c.execute_batch("BEGIN;INSERT INTO series(id,title,path) VALUES(90,'Rollback','/tv/Rollback');ROLLBACK;").await.unwrap();
        let id = if app == "sonarr" { 1 } else { 2 };
        c.execute_batch(&format!(
            "BEGIN; INSERT INTO series(id,title,path) VALUES({id},'Show','/tv/Show{id}');
            INSERT INTO movie_metadata(id,title,tmdb_id,year) VALUES({id},'Film',{id},2020);
            INSERT INTO movies(id,metadata_id,path) VALUES({id},{id},'/movies/Film{id}');COMMIT;"
        ))
        .await
        .unwrap();
        let msg = tokio::time::timeout(Duration::from_secs(8), socket.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap()
            .into_text()
            .unwrap();
        let frame: Value = serde_json::from_str(msg.strip_suffix('\x1e').unwrap()).unwrap();
        assert_eq!(frame["target"], "receiveMessage");
        assert_eq!(frame["arguments"][0]["name"], entity);
        assert_eq!(frame["arguments"][0]["body"]["resource"]["id"], id);
        server.issue(&admin, app, 1).await;
        // Reasoning: movie commits now also enqueue derived calendar and wanted sync frames in the
        // same poll batch (#893). Drain any pre-rotation text frames and verify the socket closes.
        let closed = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                match socket.next().await {
                    Some(Ok(Message::Close(_))) | None => return true,
                    Some(Ok(Message::Text(_))) => continue,
                    _ => return false,
                }
            }
        })
        .await
        .unwrap();
        assert!(closed, "{app} socket did not close after key rotation");
    }
}

#[test]
fn managed_reset_requires_existing_identity_and_excludes_pending_restore() {
    use std::os::unix::fs::PermissionsExt;
    let root =
        Scratch(std::env::temp_dir().join(format!("hrrdarr-reset-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir(&root.0).unwrap();
    let path = root.0.join("worker");
    let issue = || {
        let output = std::process::Command::new(env!("CARGO_BIN_EXE_hrrdarr"))
            .env_clear()
            .args(["issue-admin-reset", "--managed"])
            .env("HRRDARR_REMOTE_WORKER_FILE", &path)
            .env("TURSO_DATABASE_URL", "http://127.0.0.1:0")
            .env("TURSO_AUTH_TOKEN", "fixture-only-marker")
            .output()
            .unwrap();
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
        assert!(!String::from_utf8_lossy(&output.stderr).contains("fixture-only-marker"));
        assert!(!path.with_added_extension("reset").exists());
        String::from_utf8(output.stderr).unwrap()
    };
    assert!(issue().contains("io_NotFound"));
    assert!(!path.exists());
    let identity = uuid::Uuid::new_v4().to_string();
    std::fs::write(&path, &identity).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    let pending = root.0.join(".worker.restore-pending");
    std::fs::create_dir(&pending).unwrap();
    assert!(issue().contains("io_ResourceBusy"));
    assert!(pending.exists());
    assert!(std::fs::read_to_string(path).unwrap() == identity);
}
