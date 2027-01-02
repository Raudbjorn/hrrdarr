//! Authenticated SignalR WebSocket contract tests for both TV (`/sonarr`) and Movie (`/radarr`).
mod broadcasters;

use futures_util::{SinkExt, StreamExt};
use hrrdarr::{db::Database, host::HostConfig, v3};
use reqwest::{
    Client, StatusCode,
    header::{COOKIE, ORIGIN, SET_COOKIE},
};
use serde_json::{Value, json};
use std::{collections::BTreeMap, net::SocketAddr, path::PathBuf, sync::Arc, time::Duration};
use tokio::net::TcpStream;
use tokio_tungstenite::{
    MaybeTlsStream, WebSocketStream, connect_async,
    tungstenite::{Message, client::IntoClientRequest},
};

type Ws = WebSocketStream<MaybeTlsStream<TcpStream>>;

struct Sandbox(PathBuf);
impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct HubFixture {
    _root: Sandbox,
    db: Arc<Database>,
    origin: String,
    http: Client,
    cookie: String,
    csrf: String,
    sonarr_key: String,
    radarr_key: String,
    task: tokio::task::JoinHandle<()>,
}
impl Drop for HubFixture {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl HubFixture {
    async fn start(wrap_any_case: bool) -> Self {
        let root = Sandbox(
            std::env::temp_dir().join(format!("hrrdarr-v3-signalr-{}", uuid::Uuid::new_v4())),
        );
        std::fs::create_dir(&root.0).unwrap();
        let db_path = root.0.join("instance.db");
        let db = Arc::new(Database::open_local(&db_path).await.unwrap());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let bound = listener.local_addr().unwrap();
        let key = Arc::new(hrrdarr::providers::CredentialKey::from_hex(&"ab".repeat(32)).unwrap());
        let (provider_routes, refresh) =
            hrrdarr::providers::router_with_refresh(db.clone(), Some(key));
        let base = hrrdarr::commands::router(db.clone())
            .merge(hrrdarr::health::router(db.clone()))
            .merge(provider_routes);
        let protected = HostConfig::from_values(None, None)
            .unwrap()
            .for_installed_ui()
            .apply_with_identity(base, bound, db.clone())
            .await
            .unwrap()
            .layer(axum::Extension(refresh));
        let app = if wrap_any_case {
            v3::any_case(protected, "")
        } else {
            protected
        };
        let task = tokio::spawn(async move {
            axum::serve(
                listener,
                app.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .await
            .unwrap();
        });
        let origin = format!("http://{bound}");
        let http = Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(15))
            .build()
            .unwrap();
        let setup_token = std::fs::read_to_string(db_path.with_added_extension("setup"))
            .unwrap()
            .trim()
            .to_owned();
        let setup = http
            .post(format!("{origin}/api/v1/auth/setup"))
            .header(ORIGIN, &origin)
            .header("content-type", "application/json")
            .body(
                json!({"username":"owner","password":"signalr test password","setup_token":setup_token})
                    .to_string(),
            )
            .send()
            .await
            .unwrap();
        assert_eq!(setup.status(), StatusCode::OK);
        let cookie = setup.headers()[SET_COOKIE]
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_owned();
        let auth: Value = serde_json::from_slice(&setup.bytes().await.unwrap()).unwrap();
        let csrf = auth["csrf_token"].as_str().unwrap().to_owned();
        let mut keys = Vec::new();
        for mount in ["sonarr", "radarr"] {
            let resp = http
                .post(format!("{origin}/api/v1/auth/keys/{mount}/rotate"))
                .header(ORIGIN, &origin)
                .header(COOKIE, &cookie)
                .header("x-csrf-token", &csrf)
                .header("content-type", "application/json")
                .body(json!({"expected_revision":0}).to_string())
                .send()
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::OK);
            let issued: Value = serde_json::from_slice(&resp.bytes().await.unwrap()).unwrap();
            keys.push(issued["key"].as_str().unwrap().to_owned());
        }
        Self {
            _root: root,
            db,
            origin,
            http,
            cookie,
            csrf,
            sonarr_key: keys.remove(0),
            radarr_key: keys.remove(0),
            task,
        }
    }

    fn ws_origin(&self) -> String {
        self.origin.replacen("http:", "ws:", 1)
    }

    async fn negotiate_token(&self, path: &str, key: &str) -> Value {
        let resp = self
            .http
            .post(format!(
                "{}{path}?negotiateVersion=1&access_token={key}",
                self.origin
            ))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK, "{path}");
        serde_json::from_slice(&resp.bytes().await.unwrap()).unwrap()
    }

    async fn open_key_hub(&self, mount: &str, key: &str) -> Ws {
        let neg = self
            .negotiate_token(&format!("/{mount}/signalr/messages/negotiate"), key)
            .await;
        assert_eq!(neg["negotiateVersion"], 1);
        let token = neg["connectionToken"].as_str().unwrap();
        let url = format!(
            "{}/{mount}/signalr/messages?id={token}&access_token={key}",
            self.ws_origin()
        );
        let (mut ws, _) = connect_async(url).await.unwrap();
        handshake(&mut ws).await;
        ws
    }
}

fn ws_req(
    url: &str,
    cookie: &str,
    origin: Option<&str>,
    csrf: Option<&str>,
) -> tokio_tungstenite::tungstenite::http::Request<()> {
    let mut req = url.into_client_request().unwrap();
    req.headers_mut().insert(COOKIE, cookie.parse().unwrap());
    if let Some(origin) = origin {
        req.headers_mut().insert(ORIGIN, origin.parse().unwrap());
    }
    if let Some(csrf) = csrf {
        req.headers_mut()
            .insert("x-csrf-token", csrf.parse().unwrap());
    }
    req
}

async fn handshake(ws: &mut Ws) {
    ws.send(Message::text("{\"protocol\":\"json\",\"version\":1}\x1e"))
        .await
        .unwrap();
    let ack = tokio::time::timeout(Duration::from_secs(5), ws.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap()
        .into_text()
        .unwrap();
    assert_eq!(ack, "{}\x1e");
    let version = tokio::time::timeout(Duration::from_secs(5), ws.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap()
        .into_text()
        .unwrap();
    let frame: Value = serde_json::from_str(version.strip_suffix('\x1e').unwrap()).unwrap();
    assert_eq!(frame["target"], "receiveMessage");
    assert_eq!(frame["arguments"][0]["name"], "version");
}

async fn next_event(ws: &mut Ws) -> (String, Value) {
    loop {
        let raw = tokio::time::timeout(Duration::from_secs(6), ws.next())
            .await
            .expect("timed out waiting for SignalR event")
            .expect("SignalR stream ended early")
            .expect("SignalR frame error")
            .into_text()
            .unwrap();
        let frame: Value = serde_json::from_str(raw.strip_suffix('\x1e').unwrap()).unwrap();
        if frame["type"] == 6 {
            continue;
        }
        assert_eq!(frame["target"], "receiveMessage");
        let arg = &frame["arguments"][0];
        return (
            arg["name"].as_str().unwrap().to_owned(),
            arg["body"].clone(),
        );
    }
}

async fn collect_until(ws: &mut Ws, needed: &[&str]) -> BTreeMap<String, Vec<Value>> {
    let mut seen: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(8);
    while needed.iter().any(|name| !seen.contains_key(*name)) {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        assert!(
            !remaining.is_zero(),
            "missing {:?}; got {:?}",
            needed,
            seen.keys().collect::<Vec<_>>()
        );
        let raw = tokio::time::timeout(remaining, ws.next())
            .await
            .unwrap_or_else(|_| {
                panic!(
                    "timed out waiting for {:?}; got {:?}",
                    needed,
                    seen.keys().collect::<Vec<_>>()
                )
            })
            .expect("stream closed")
            .expect("frame error")
            .into_text()
            .unwrap();
        let frame: Value = serde_json::from_str(raw.strip_suffix('\x1e').unwrap()).unwrap();
        if frame["type"] == 6 {
            continue;
        }
        let arg = &frame["arguments"][0];
        seen.entry(arg["name"].as_str().unwrap().to_owned())
            .or_default()
            .push(arg["body"].clone());
    }
    seen
}

async fn assert_quiet(ws: &mut Ws, label: &str) {
    let deadline = tokio::time::Instant::now() + Duration::from_millis(1400);
    while let Some(remaining) = deadline.checked_duration_since(tokio::time::Instant::now()) {
        match tokio::time::timeout(remaining, ws.next()).await {
            Err(_) => return,
            Ok(Some(Ok(Message::Text(raw)))) => {
                let frame: Value = serde_json::from_str(raw.strip_suffix('\x1e').unwrap()).unwrap();
                if frame["type"] == 6 {
                    continue;
                }
                panic!("unexpected cross-domain event on {label}: {frame}");
            }
            Ok(other) => panic!("unexpected frame on {label}: {other:?}"),
        }
    }
}

async fn check_admin_session_ws(fx: &HubFixture) {
    assert_eq!(
        fx.http
            .post(format!("{}/sonarr/signalr/messages/negotiate", fx.origin))
            .header(COOKIE, &fx.cookie)
            .header("x-csrf-token", &fx.csrf)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    let admin_neg = fx
        .http
        .post(format!(
            "{}/sonarr/SignalR/Messages/Negotiate?negotiateVersion=1",
            fx.origin
        ))
        .header(ORIGIN, &fx.origin)
        .header(COOKIE, &fx.cookie)
        .header("x-csrf-token", &fx.csrf)
        .send()
        .await
        .unwrap();
    assert_eq!(admin_neg.status(), StatusCode::OK);
    let body: Value = serde_json::from_slice(&admin_neg.bytes().await.unwrap()).unwrap();
    let ticket = body["connectionToken"].as_str().unwrap();
    let tv_url = format!("{}/sonarr/signalr/messages?id={ticket}", fx.ws_origin());
    let mv_url = format!("{}/radarr/signalr/messages?id={ticket}", fx.ws_origin());

    // Cross-port Origin (CSWSH), wrong mount ticket, and bare cookie without ticket are all refused.
    for (url, origin, code) in [
        (&tv_url, "http://127.0.0.1:9999", "403"),
        (&mv_url, fx.origin.as_str(), "401"),
        (
            &format!("{}/sonarr/signalr/messages", fx.ws_origin()),
            fx.origin.as_str(),
            "401",
        ),
    ] {
        let err = connect_async(ws_req(url, &fx.cookie, Some(origin), None))
            .await
            .unwrap_err();
        assert!(
            format!("{err}").contains(code),
            "expected {code}, got {err}"
        );
    }

    // Browser-style WS with Cookie + same-origin Origin + negotiated ticket connects and receives events.
    let (mut ws_admin, _) = connect_async(ws_req(&tv_url, &fx.cookie, Some(&fx.origin), None))
        .await
        .unwrap();
    handshake(&mut ws_admin).await;
    // Ticket is single-use.
    let err = connect_async(ws_req(&tv_url, &fx.cookie, Some(&fx.origin), None))
        .await
        .unwrap_err();
    assert!(format!("{err}").contains("401"), "expected 401, got {err}");

    let c = fx.db.connect().await.unwrap();
    c.execute(
        "INSERT INTO tags(id,media_type,label) VALUES(1,'tv','admin-session-tag')",
        (),
    )
    .await
    .unwrap();
    let (name, body) = next_event(&mut ws_admin).await;
    assert_eq!(name, "tag");
    assert_eq!(body["resource"]["label"], "admin-session-tag");

    // Direct WS with Cookie + X-CSRF-Token works without negotiate.
    let direct_url = format!("{}/radarr/signalr/messages", fx.ws_origin());
    let (mut ws_direct, _) = connect_async(ws_req(&direct_url, &fx.cookie, None, Some(&fx.csrf)))
        .await
        .unwrap();
    handshake(&mut ws_direct).await;

    // Logout revokes open admin-session sockets promptly.
    assert_eq!(
        fx.http
            .post(format!("{}/api/v1/auth/logout", fx.origin))
            .header(ORIGIN, &fx.origin)
            .header(COOKIE, &fx.cookie)
            .header("x-csrf-token", &fx.csrf)
            .header("content-type", "application/json")
            .body("{}")
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    for ws in [&mut ws_admin, &mut ws_direct] {
        let closed = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                match ws.next().await {
                    Some(Ok(Message::Close(_))) | None => return true,
                    Some(Ok(Message::Text(_))) => continue,
                    _ => return false,
                }
            }
        })
        .await
        .unwrap();
        assert!(closed, "admin-session socket did not close after logout");
    }
}

#[tokio::test]
async fn signalr_negotiate_access_token_session_cookies_and_case_insensitive_paths() {
    for wrap_any_case in [true, false] {
        let fx = HubFixture::start(wrap_any_case).await;
        // Foreign key and unauthenticated negotiate are refused with 401.
        for url in [
            format!(
                "{}/sonarr/signalr/messages/negotiate?negotiateVersion=1&access_token={}",
                fx.origin, fx.radarr_key
            ),
            format!("{}/sonarr/signalr/messages/negotiate", fx.origin),
        ] {
            assert_eq!(
                fx.http.post(url).send().await.unwrap().status(),
                StatusCode::UNAUTHORIZED
            );
        }
        // Mixed-case negotiate + connect work with ?access_token= on both mounts.
        let neg = fx
            .negotiate_token("/sonarr/SignalR/Messages/Negotiate", &fx.sonarr_key)
            .await;
        let token = neg["connectionToken"].as_str().unwrap();
        let (mut ws_case, _) = connect_async(format!(
            "{}/sonarr/SIGNALR/Messages?id={token}&access_token={}",
            fx.ws_origin(),
            fx.sonarr_key
        ))
        .await
        .unwrap();
        handshake(&mut ws_case).await;
        let _ = ws_case.close(None).await;
        let neg_radarr = fx
            .negotiate_token("/radarr/SIGNALR/MESSAGES/NEGOTIATE/", &fx.radarr_key)
            .await;
        assert!(neg_radarr["connectionToken"].is_string());

        // Bad access_token never falls back to admin session cookies.
        assert_eq!(
            fx.http
                .post(format!(
                    "{}/sonarr/signalr/messages/negotiate?access_token=00000000000000000000000000000000",
                    fx.origin
                ))
                .header(ORIGIN, &fx.origin)
                .header(COOKIE, &fx.cookie)
                .header("x-csrf-token", &fx.csrf)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::UNAUTHORIZED
        );
        check_admin_session_ws(&fx).await;
    }
}
