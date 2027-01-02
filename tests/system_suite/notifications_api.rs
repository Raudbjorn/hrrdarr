//! Notification registry, provider protocols (against an in-process fake HTTP server), the
//! trigger-fed outbox, retry/backoff and script execution. No real third-party service is used.
use axum::{
    Router,
    body::Bytes,
    extract::State,
    http::{HeaderMap, Method, StatusCode, Uri},
    response::IntoResponse,
};
use hrrdarr::{
    db::Database,
    notifications::{api, dispatcher::Dispatcher, events, transport::Transport},
    providers::CredentialKey,
};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

mod parity_breadth;
mod plex_oauth;
mod rich_messages;

/// Fields of a read notification that only the server sets, so a client strips them before it
/// writes the row back. `authorization` came with the Trakt account connection (#125), the script
/// warning and held deliveries with #561.
const SERVER_FIELDS: [&str; 8] = [
    "id",
    "secrets_configured",
    "authorization",
    "script_warning",
    "held_count",
    "oldest_held_at",
    "created_at",
    "updated_at",
];

const KEY_HEX: &str = "000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f";
const FIXED_ORIGINS: &[&str] = &[
    "https://plex.tv",
    "https://api.trakt.tv",
    "https://auth.trakt.tv",
    "https://api.x.com",
    "https://x.com",
    "https://api.telegram.org",
    "https://api.pushover.net",
    "https://api.pushbullet.com",
    "https://www.pushsafer.com",
    "https://api.simplepush.io",
    "https://api.prowlapp.com",
    "https://joinjoaomgcd.appspot.com",
    "https://api.pushcut.io",
    "https://api.sendgrid.com",
    "https://api.mailgun.net",
    "https://api.eu.mailgun.net",
    "https://notifiarr.com",
];

#[derive(Clone, Debug)]
struct Captured {
    method: String,
    target: String,
    headers: HashMap<String, String>,
    body: String,
}
impl Captured {
    fn json(&self) -> Value {
        serde_json::from_str(&self.body).unwrap_or(Value::Null)
    }
    fn form(&self) -> HashMap<String, String> {
        url::form_urlencoded::parse(self.body.as_bytes())
            .into_owned()
            .collect()
    }
}
#[derive(Clone, Default)]
struct Fake {
    seen: Arc<Mutex<Vec<Captured>>>,
    /// Status returned for targets containing "/fail".
    fail_status: Arc<Mutex<u16>>,
    trakt: Arc<Mutex<TraktFake>>,
    x: Arc<Mutex<XFake>>,
    plex: Arc<Mutex<PlexFake>>,
}

#[derive(Default)]
struct PlexFake {
    pins: u32,
    approved_token: Option<String>,
    poll_status: u16,
}

fn plex_auth_handler(
    fake: &Fake,
    method: &Method,
    path: &str,
    headers: &HeaderMap,
) -> Option<axum::response::Response> {
    if path == "/api/v2/pins" && *method == Method::POST {
        if headers.get("x-plex-client-identifier").is_none()
            || headers.get("x-plex-product").is_none()
        {
            return Some((StatusCode::BAD_REQUEST, "{}").into_response());
        }
        let mut p = fake.plex.lock().unwrap();
        p.pins += 1;
        let id = 9000 + p.pins;
        let code = format!("PLX{}", p.pins);
        return Some(
            (
                StatusCode::CREATED,
                json!({"id": id, "code": code, "expiresIn": 1800, "authToken": null}).to_string(),
            )
                .into_response(),
        );
    }
    if let Some(raw_id) = path.strip_prefix("/api/v2/pins/")
        && *method == Method::GET
        && raw_id.bytes().all(|b| b.is_ascii_digit())
    {
        let p = fake.plex.lock().unwrap();
        let expected = format!("{}", 9000 + p.pins);
        if raw_id != expected {
            return Some((StatusCode::NOT_FOUND, "{}").into_response());
        }
        if p.poll_status != 0 && p.poll_status != 200 {
            return Some((StatusCode::from_u16(p.poll_status).unwrap(), "{}").into_response());
        }
        return Some(
            (
                StatusCode::OK,
                json!({
                    "id": 9000 + p.pins,
                    "code": format!("PLX{}", p.pins),
                    "expiresIn": 1800,
                    "authToken": p.approved_token
                })
                .to_string(),
            )
                .into_response(),
        );
    }
    None
}

/// X's token endpoint. Every credential it issues carries `SECRET`.
#[derive(Default)]
struct XFake {
    /// Unused authorization codes and the S256 challenge each was issued for: an exchange
    /// spends the code it presents.
    codes: HashMap<String, String>,
    issued: u32,
    /// Unspent refresh tokens: a rotation spends the one presented.
    refresh: std::collections::HashSet<String>,
    /// `200` rotates, `400` rejects, `502` spends the token and answers a server error.
    refresh_status: u16,
    refresh_delay: std::time::Duration,
}
impl XFake {
    fn issue(&mut self) -> Value {
        self.issued += 1;
        let refresh = format!("X-REFRESH-SECRET-{}", self.issued);
        self.refresh.insert(refresh.clone());
        json!({"token_type":"bearer","expires_in":7200,"access_token":format!("X-ACCESS-SECRET-{}",self.issued),
            "scope":"dm.write tweet.read users.read offline.access","refresh_token":refresh})
    }
}
/// The app the fixtures register: public clients send `client_id`; confidential ones
/// authenticate with Basic `x-app:x-secret` and send no `client_id`.
fn x_client_ok(headers: &HeaderMap, form: &HashMap<String, String>) -> bool {
    use base64::Engine;
    let basic = format!(
        "Basic {}",
        base64::engine::general_purpose::STANDARD.encode("x-app:x-secret")
    );
    match headers.get("authorization").and_then(|v| v.to_str().ok()) {
        Some(auth) => auth == basic && !form.contains_key("client_id"),
        None => form.get("client_id").map(String::as_str) == Some("x-app"),
    }
}
fn x_auth(
    fake: &Fake,
    path: &str,
    headers: &HeaderMap,
    body: &Bytes,
) -> Option<axum::response::Response> {
    use base64::Engine;
    if path != "/2/oauth2/token" {
        return None;
    }
    let form: HashMap<String, String> = url::form_urlencoded::parse(body).into_owned().collect();
    let mut x = fake.x.lock().unwrap();
    let answer = |status: u16, body: Value| {
        (StatusCode::from_u16(status).unwrap(), body.to_string()).into_response()
    };
    if !x_client_ok(headers, &form) {
        return Some(answer(401, json!({"error":"unauthorized_client"})));
    }
    let field = |name: &str| form.get(name).map(String::as_str).unwrap_or("");
    Some(match field("grant_type") {
        "authorization_code" => {
            let challenge = x.codes.remove(field("code"));
            let digest =
                ring::digest::digest(&ring::digest::SHA256, field("code_verifier").as_bytes());
            let verified = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(digest.as_ref());
            if challenge != Some(verified) || field("redirect_uri") != "https://hrrdarr.example/" {
                answer(
                    400,
                    json!({"error":"invalid_request","detail":"SECRET-BODY"}),
                )
            } else {
                let pair = x.issue();
                answer(200, pair)
            }
        }
        "refresh_token" => {
            let presented = field("refresh_token").to_owned();
            let unspent = x.refresh.remove(&presented);
            match x.refresh_status {
                0 | 200 if unspent => {
                    let pair = x.issue();
                    answer(200, pair)
                }
                0 | 200 | 400 => {
                    if unspent {
                        x.refresh.insert(presented);
                    }
                    answer(
                        400,
                        json!({"error":"invalid_request","detail":"SECRET-BODY"}),
                    )
                }
                status => answer(status, json!({"detail":"SECRET-BODY"})),
            }
        }
        _ => answer(400, json!({})),
    })
}

/// Trakt's authorization host and account checks. Every credential it issues carries `SECRET`.
#[derive(Default)]
struct TraktFake {
    devices: u32,
    /// Device-token answers, in order; `400` (pending) once exhausted.
    polls: std::collections::VecDeque<u16>,
    issued: u32,
    /// Unspent refresh tokens: a rotation spends the one presented.
    refresh: std::collections::HashSet<String>,
    /// `200` rotates, `400` rejects, `502` spends the token and answers a server error.
    refresh_status: u16,
    refresh_delay: std::time::Duration,
    device_delay: std::time::Duration,
    /// API reads and writes with this bearer answer `401`.
    revoked: Option<String>,
    /// Answer for `/sync/collection/remove`, when set.
    removed: Option<Value>,
    /// Answer for `/sync/collection`, when set.
    added: Option<Value>,
    /// Status for `/sync/collection`, when set.
    collect_status: Option<u16>,
}
impl TraktFake {
    fn issue(&mut self) -> Value {
        self.issued += 1;
        let refresh = format!("REFRESH-SECRET-{}", self.issued);
        self.refresh.insert(refresh.clone());
        json!({"access_token":format!("ACCESS-SECRET-{}",self.issued),"token_type":"bearer",
            "expires_in":7200,"refresh_token":refresh,"scope":"public","created_at":1})
    }
}
fn trakt_auth(fake: &Fake, path: &str, body: &Bytes) -> Option<axum::response::Response> {
    let request: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
    let mut t = fake.trakt.lock().unwrap();
    let answer = |status: u16, body: Value| {
        (StatusCode::from_u16(status).unwrap(), body.to_string()).into_response()
    };
    Some(match path {
        "/oauth/device/code" if request["client_id"] == "fixture-app" => {
            t.devices += 1;
            answer(
                200,
                json!({"device_code":format!("DEVICE-SECRET-{}",t.devices),"user_code":format!("UC{:02}-XY",t.devices),
                    "verification_url":"https://trakt.example/activate","expires_in":600,"interval":30}),
            )
        }
        "/oauth/device/code" => answer(401, json!({})),
        "/oauth/device/token" => {
            if request["code"] != format!("DEVICE-SECRET-{}", t.devices) {
                return Some(answer(404, json!({})));
            }
            match t.polls.pop_front().unwrap_or(400) {
                200 => {
                    let pair = t.issue();
                    answer(200, pair)
                }
                status => answer(status, json!({})),
            }
        }
        "/oauth/token" => {
            let presented = request["refresh_token"].as_str().unwrap_or("").to_owned();
            let unspent = t.refresh.remove(&presented);
            match t.refresh_status {
                _ if request["grant_type"] != "refresh_token"
                    || request["client_id"] != "fixture-app" =>
                {
                    answer(401, json!({}))
                }
                0 | 200 if unspent => {
                    let pair = t.issue();
                    answer(200, pair)
                }
                0 | 200 | 400 => {
                    if unspent {
                        t.refresh.insert(presented);
                    }
                    answer(400, json!({"error":"invalid_grant","detail":"SECRET-BODY"}))
                }
                status => answer(status, json!({"detail":"SECRET-BODY"})),
            }
        }
        _ => return None,
    })
}
async fn fake_handler(
    State(fake): State<Fake>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> impl IntoResponse {
    let target = uri
        .path_and_query()
        .map_or(uri.path().to_owned(), |p| p.as_str().to_owned());
    fake.seen.lock().unwrap().push(Captured {
        method: method.to_string(),
        target: target.clone(),
        headers: headers
            .iter()
            .map(|(k, v)| (k.as_str().to_owned(), v.to_str().unwrap_or("").to_owned()))
            .collect(),
        body: String::from_utf8_lossy(&body).into_owned(),
    });
    if target.contains("/slow") {
        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
    }
    if uri.path() == "/oauth/token" {
        let delay = fake.trakt.lock().unwrap().refresh_delay;
        tokio::time::sleep(delay).await;
    }
    if uri.path() == "/oauth/device/code" {
        let delay = fake.trakt.lock().unwrap().device_delay;
        tokio::time::sleep(delay).await;
    }
    if uri.path() == "/2/oauth2/token" {
        let delay = fake.x.lock().unwrap().refresh_delay;
        tokio::time::sleep(delay).await;
    }
    if let Some(response) = trakt_auth(&fake, uri.path(), &body) {
        return response;
    }
    if let Some(response) = x_auth(&fake, uri.path(), &headers, &body) {
        return response;
    }
    if let Some(response) = plex_auth_handler(&fake, &method, uri.path(), &headers) {
        return response;
    }
    let bearer = headers.get("authorization").and_then(|v| v.to_str().ok());
    let revoked = fake.trakt.lock().unwrap().revoked.clone();
    if revoked.is_some_and(|r| bearer == Some(&format!("Bearer {r}")[..])) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    // "/fail" in the target, or a FAILME marker in the body (one request of a multi-request
    // delivery), answers `fail_status`.
    if target.contains("/fail") || String::from_utf8_lossy(&body).contains("FAILME") {
        let status = *fake.fail_status.lock().unwrap();
        return (StatusCode::from_u16(status).unwrap(), "no").into_response();
    }
    if matches!(uri.path(), "/2/users/me" | "/2/tweets") {
        return json!({"data":{"id":"614"}}).to_string().into_response();
    }
    if uri.path() == "/2/dm_conversations/with/42/messages" {
        return json!({"data":{"dm_event_id":"718"}})
            .to_string()
            .into_response();
    }
    if uri.path() == "/users/settings" {
        return json!({"user":{"username":"fixture"}})
            .to_string()
            .into_response();
    }
    if uri.path() == "/sync/collection/remove"
        && let Some(answer) = fake.trakt.lock().unwrap().removed.clone()
    {
        return answer.to_string().into_response();
    }
    if uri.path() == "/sync/collection"
        && let Some(status) = fake.trakt.lock().unwrap().collect_status
    {
        return StatusCode::from_u16(status).unwrap().into_response();
    }
    if uri.path() == "/sync/collection"
        && let Some(answer) = fake.trakt.lock().unwrap().added.clone()
    {
        return answer.to_string().into_response();
    }
    if uri.path() == "/sync/collection" {
        return json!({"added":{"movies":1},"existing":{"movies":0},"updated":{"movies":0},"not_found":{"movies":[]}}).to_string().into_response();
    }
    // Join and Pushsafer answer 2xx either way; the body decides (#293).
    if uri.path() == "/_ah/api/messaging/v1/sendPush" {
        let query = uri.query().unwrap_or_default();
        let answer = if query.contains("apikey=bad-key") {
            json!({"success":false,"errorMessage":"User Not Authenticated","userAuthError":false})
        } else if query.contains("apikey=no-device") {
            json!({"success":false,"errorMessage":"private-sentinel","userAuthError":false})
        } else {
            json!({"success":true})
        };
        return answer.to_string().into_response();
    }
    if uri.path() == "/api" {
        let form = String::from_utf8_lossy(&body);
        let (status, answer) = if form.contains("k=bad-key") {
            (250, json!({"status":0,"error":"invalid key"}))
        } else if form.contains("k=no-device") {
            (250, json!({"status":0,"error":"private-sentinel"}))
        } else {
            (200, json!({"status":1,"success":"message transmitted"}))
        };
        return (StatusCode::from_u16(status).unwrap(), answer.to_string()).into_response();
    }
    if uri.path().ends_with("/jsonrpc") {
        // HTTP 200 alone cannot distinguish a command acknowledgement from
        // an RPC error, or a receipt for another operation.
        let rpc: Value = serde_json::from_slice(&body).unwrap();
        let result = match uri.path() {
            "/rpc-error/jsonrpc" => {
                json!({"jsonrpc":"2.0","id":rpc["id"],"error":{"message":"private-sentinel"}})
            }
            "/wrong-id/jsonrpc" => json!({"jsonrpc":"2.0","id":4242,"result":"OK"}),
            path if rpc["method"] == "Player.GetActivePlayers" => {
                let players = if path == "/playing/jsonrpc" {
                    json!([{"type":"video"}])
                } else {
                    json!([{"type":"audio"}])
                };
                json!({"jsonrpc":"2.0","id":rpc["id"],"result":players})
            }
            _ if rpc["method"] == "VideoLibrary.GetMovies" => {
                json!({"jsonrpc":"2.0","id":rpc["id"],"result":{"movies":[
                    {"uniqueid":{"tmdb":"208"},"file":"/other/Film/movie.mkv"},
                    {"uniqueid":{"tmdb":"207"},"file":"/mapped/Film/movie.mkv"}
                ]}})
            }
            _ if rpc["method"] == "VideoLibrary.GetTVShows" => {
                json!({"jsonrpc":"2.0","id":rpc["id"],"result":{"tvshows":[]}})
            }
            _ => {
                json!({"jsonrpc":"2.0","id":rpc["id"],"result":if rpc["method"]=="JSONRPC.Ping"{"pong"}else{"OK"}})
            }
        };
        return result.to_string().into_response();
    }
    if headers.get("x-plex-token").and_then(|v| v.to_str().ok()) == Some("retry-fixture") {
        if uri.path() == "/library/sections" {
            return json!({"MediaContainer":{"Directory":[
                {"key":"1","type":"show","Location":[{"path":"/tv"}]},
                {"key":"4","type":"show","Location":[{"path":"/tv"}]}
            ]}})
            .to_string()
            .into_response();
        }
        if uri.path() == "/library/sections/4/refresh" {
            let status = *fake.fail_status.lock().unwrap();
            return StatusCode::from_u16(status).unwrap().into_response();
        }
    }
    if uri.path() == "/library/sections" {
        return (
            StatusCode::OK,
            json!({"MediaContainer":{"Directory":[
                {"key":"1","type":"show","Location":[{"path":"/tv"}]},
                {"key":"2","type":"movie","Location":[{"path":"/movies"}]},
                {"key":"3","type":"show","Location":[{"path":"/elsewhere"}]},
                {"key":"5","type":"show","Location":[{"path":"/remote/tv"}]},
                {"key":"6","type":"movie","Location":[{"path":"/remote/movies"}]}
            ]}})
            .to_string(),
        )
            .into_response();
    }
    (StatusCode::OK, "ok").into_response()
}

struct Harness {
    _dir: std::path::PathBuf,
    db: Arc<Database>,
    dispatcher: Arc<Dispatcher>,
    fake: Fake,
    fake_base: String,
    api_base: String,
    _tasks: Vec<tokio::task::JoinHandle<()>>,
}
impl Drop for Harness {
    fn drop(&mut self) {
        for t in &self._tasks {
            t.abort();
        }
        let _ = std::fs::remove_dir_all(&self._dir);
    }
}
async fn harness() -> Harness {
    let dir = std::env::temp_dir().join(format!("hrrdarr-ntf-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir(&dir).unwrap();
    let db = Arc::new(Database::open_local(dir.join("db")).await.unwrap());
    let fake = Fake::default();
    *fake.fail_status.lock().unwrap() = 500;
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let fake_base = format!("http://{}", l.local_addr().unwrap());
    let app = Router::new()
        .fallback(fake_handler)
        .with_state(fake.clone());
    let t1 = tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    let map = FIXED_ORIGINS
        .iter()
        .map(|o| ((*o).to_owned(), fake_base.clone()))
        .collect();
    let dispatcher = Arc::new(Dispatcher::new_with_script_allowlist(
        db.clone(),
        Some(Arc::new(CredentialKey::from_hex(KEY_HEX).unwrap())),
        Transport::new().unwrap().with_origin_map(map),
        [
            "hook.sh",
            "plain.sh",
            "health.sh",
            "system-hook.sh",
            "slow.sh",
        ]
        .into_iter()
        .map(|name| dir.join(name).to_string_lossy().into_owned())
        .collect(),
    ));
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let api_base = format!("http://{}", l.local_addr().unwrap());
    let router = api::router(dispatcher.clone());
    let t2 = tokio::spawn(async move { axum::serve(l, router).await.unwrap() });
    Harness {
        _dir: dir,
        db,
        dispatcher,
        fake,
        fake_base,
        api_base,
        _tasks: vec![t1, t2],
    }
}
impl Harness {
    async fn call(&self, method: &str, path: &str, body: Value) -> (u16, Value) {
        let r = reqwest::Client::builder()
            .no_proxy()
            .timeout(std::time::Duration::from_secs(60))
            .build()
            .unwrap()
            .request(method.parse().unwrap(), format!("{}{path}", self.api_base))
            .header("content-type", "application/json")
            .body(body.to_string())
            .send()
            .await
            .unwrap();
        let status = r.status().as_u16();
        let text = r.text().await.unwrap();
        (status, serde_json::from_str(&text).unwrap_or(Value::Null))
    }
    fn seen(&self) -> Vec<Captured> {
        self.fake.seen.lock().unwrap().clone()
    }
    fn clear(&self) {
        self.fake.seen.lock().unwrap().clear();
    }
    async fn sql(&self, sql: &str) {
        self.db
            .connect()
            .await
            .unwrap()
            .execute_batch(sql)
            .await
            .unwrap();
    }
    async fn count(&self, sql: &str) -> i64 {
        let c = self.db.connect().await.unwrap();
        let mut rows = c.query(sql, ()).await.unwrap();
        rows.next().await.unwrap().unwrap().get(0).unwrap()
    }
    async fn pump(&self) {
        self.dispatcher.fan_out().await.unwrap();
        self.dispatcher.deliver_due().await.unwrap();
    }
}
fn both(triggers_tv: Value, triggers_movies: Value) -> Value {
    json!({"tv":{"triggers":triggers_tv},"movies":{"triggers":triggers_movies}})
}
fn input(name: &str, implementation: &str, settings: Value, secrets: Value, scope: Value) -> Value {
    let mut v =
        json!({"name":name,"implementation":implementation,"settings":settings,"secrets":secrets});
    for (k, val) in scope.as_object().unwrap() {
        v[k] = val.clone();
    }
    v
}
fn tv_only(triggers: Value) -> Value {
    json!({"tv":{"triggers":triggers}})
}

#[tokio::test]
async fn crud_redacts_secrets_and_validates_strictly() {
    let h = harness().await;
    let (code, schema) = h
        .call("GET", "/api/v1/notifications/schema", json!(null))
        .await;
    assert_eq!(code, 200);
    let names: Vec<_> = schema["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["implementation"].as_str().unwrap().to_owned())
        .collect();
    for expected in [
        "webhook",
        "discord",
        "slack",
        "telegram",
        "ntfy",
        "gotify",
        "pushover",
        "pushbullet",
        "pushsafer",
        "simplepush",
        "prowl",
        "join",
        "pushcut",
        "sendgrid",
        "mailgun",
        "notifiarr",
        "apprise",
        "signal",
        "custom_script",
        "email",
        "synology_indexer",
        "twitter",
        "trakt",
        "kodi",
        "media_browser",
        "plex",
    ] {
        assert!(names.contains(&expected.to_owned()), "{expected}");
    }
    let create = input(
        "Phone",
        "gotify",
        json!({"server_url":"http://127.0.0.1:9/"}),
        json!({"app_token":"SUPER-SECRET-TOKEN"}),
        tv_only(json!({"on_grab":true,"on_import":true,"on_upgrade":true})),
    );
    let (code, n) = h
        .call("POST", "/api/v1/notifications", create.clone())
        .await;
    assert_eq!(code, 201, "{n}");
    let id = n["id"].as_str().unwrap().to_owned();
    assert_eq!(n["secrets_configured"], json!(["app_token"]));
    assert!(n["movies"].is_null());
    assert_eq!(n["settings"]["priority"], 5, "defaults are applied");
    assert!(!n.to_string().contains("SUPER-SECRET"));
    // The secret is encrypted at rest and bound to the notification identity.
    let c = h.db.connect().await.unwrap();
    let mut rows = c
        .query("SELECT credentials,settings_json FROM notifications", ())
        .await
        .unwrap();
    let r = rows.next().await.unwrap().unwrap();
    let blob: Vec<u8> = r.get(0).unwrap();
    let settings: String = r.get(1).unwrap();
    assert!(!blob.windows(6).any(|w| w == b"SECRET") && !settings.contains("SECRET"));
    let (_, listed) = h.call("GET", "/api/v1/notifications", json!(null)).await;
    assert!(!listed.to_string().contains("SUPER-SECRET"));

    // Strict validation.
    for (case, body, expect) in [
        ("duplicate name", create.clone(), 409),
        (
            "unknown impl",
            input("X", "nope", json!({}), json!({}), tv_only(json!({}))),
            400,
        ),
        (
            "no scope",
            json!({"name":"S","implementation":"gotify","settings":{"server_url":"http://127.0.0.1:9/"},"secrets":{"app_token":"t"}}),
            400,
        ),
        (
            "pushsafer is movie only",
            input(
                "P",
                "pushsafer",
                json!({}),
                json!({"private_key":"k"}),
                tv_only(json!({})),
            ),
            400,
        ),
        (
            "secret in settings",
            input(
                "Y",
                "gotify",
                json!({"server_url":"http://127.0.0.1:9/","app_token":"t"}),
                json!({}),
                tv_only(json!({})),
            ),
            400,
        ),
        (
            "unknown setting",
            input(
                "Z",
                "gotify",
                json!({"server_url":"http://127.0.0.1:9/","bogus":1}),
                json!({"app_token":"t"}),
                tv_only(json!({})),
            ),
            400,
        ),
        (
            "missing required secret",
            input(
                "W",
                "gotify",
                json!({"server_url":"http://127.0.0.1:9/"}),
                json!({}),
                tv_only(json!({})),
            ),
            400,
        ),
        (
            "metadata address",
            input(
                "M",
                "webhook",
                json!({"url":"http://169.254.169.254/latest"}),
                json!({}),
                tv_only(json!({})),
            ),
            400,
        ),
        (
            "url credentials",
            input(
                "U",
                "webhook",
                json!({"url":"http://u:p@example.com/"}),
                json!({}),
                tv_only(json!({})),
            ),
            400,
        ),
        (
            "scheme",
            input(
                "F",
                "webhook",
                json!({"url":"ftp://example.com/"}),
                json!({}),
                tv_only(json!({})),
            ),
            400,
        ),
        (
            "range",
            input(
                "R",
                "gotify",
                json!({"server_url":"http://127.0.0.1:9/","priority":99}),
                json!({"app_token":"t"}),
                tv_only(json!({})),
            ),
            400,
        ),
        (
            "upgrade needs import",
            input(
                "G",
                "webhook",
                json!({"url":"http://127.0.0.1:9/"}),
                json!({}),
                tv_only(json!({"on_upgrade":true})),
            ),
            400,
        ),
        (
            "movie trigger on tv",
            input(
                "H",
                "webhook",
                json!({"url":"http://127.0.0.1:9/"}),
                json!({}),
                tv_only(json!({"on_movie_added":true})),
            ),
            400,
        ),
        (
            "missing tag",
            input(
                "T",
                "webhook",
                json!({"url":"http://127.0.0.1:9/"}),
                json!({}),
                json!({"tv":{"tag_ids":[999]}}),
            ),
            400,
        ),
        (
            "control chars",
            input(
                "bad\nname",
                "webhook",
                json!({"url":"http://127.0.0.1:9/"}),
                json!({}),
                tv_only(json!({})),
            ),
            400,
        ),
    ] {
        let (code, body) = h.call("POST", "/api/v1/notifications", body).await;
        assert_eq!(code, expect, "{case}: {body}");
        assert!(!body.to_string().contains("SUPER-SECRET"));
    }

    // Update: revision fence, secret retained, then cleared.
    let mut update = create.clone();
    update["secrets"] = json!({});
    update["name"] = json!("Phone 2");
    let (code, _) = h
        .call(
            "PUT",
            &format!("/api/v1/notifications/{id}"),
            update.clone(),
        )
        .await;
    assert_eq!(code, 400, "revision required");
    update["revision"] = json!(7);
    let (code, _) = h
        .call(
            "PUT",
            &format!("/api/v1/notifications/{id}"),
            update.clone(),
        )
        .await;
    assert_eq!(code, 409);
    update["revision"] = json!(1);
    let (code, n2) = h
        .call(
            "PUT",
            &format!("/api/v1/notifications/{id}"),
            update.clone(),
        )
        .await;
    assert_eq!(code, 200, "{n2}");
    assert_eq!(n2["revision"], 2);
    assert_eq!(
        n2["secrets_configured"],
        json!(["app_token"]),
        "absent secret keeps the stored one"
    );
    update["revision"] = json!(2);
    update["secrets"] = json!({"app_token":null});
    let (code, _) = h
        .call(
            "PUT",
            &format!("/api/v1/notifications/{id}"),
            update.clone(),
        )
        .await;
    assert_eq!(code, 400, "cannot clear a required secret");
    update["secrets"] = json!({"app_token":"ROTATED"});
    let (code, n3) = h
        .call("PUT", &format!("/api/v1/notifications/{id}"), update)
        .await;
    assert_eq!(code, 200, "{n3}");
    let (code, _) = h
        .call(
            "DELETE",
            &format!("/api/v1/notifications/{id}"),
            json!(null),
        )
        .await;
    assert_eq!(code, 204);
    assert_eq!(
        h.call("GET", &format!("/api/v1/notifications/{id}"), json!(null))
            .await
            .0,
        404
    );
}

#[tokio::test]
async fn provider_protocols_against_fake_server() {
    let h = harness().await;
    let base = h.fake_base.clone();
    // (implementation, settings, secrets, assertions)
    type Check = Box<dyn Fn(&Captured)>;
    let cases: Vec<(&str, Value, Value, Check)> = vec![
        (
            "webhook",
            json!({"url":format!("{base}/hook?x=1"),"username":"u"}),
            json!({"password":"p","headers":"X-Proxy: secret:token\nAuthorization: ignored"}),
            Box::new(|c| {
                assert_eq!(c.headers["x-proxy"], "secret:token");
                assert_eq!(
                    (c.method.as_str(), c.target.as_str()),
                    ("POST", "/hook?x=1")
                );
                assert_eq!(c.headers["authorization"], "Basic dTpw");
                let j = c.json();
                assert_eq!(j["eventType"], "Test");
                assert_eq!(j["mediaType"], "tv");
            }),
        ),
        (
            "discord",
            json!({"username":"bot","avatar_url":"https://images.example.org/avatar.png"}),
            json!({"webhook_url":format!("{base}/discord")}),
            Box::new(|c| {
                assert_eq!(c.target, "/discord");
                let j = c.json();
                assert_eq!(j["username"], "bot");
                assert_eq!(j["avatar_url"], "https://images.example.org/avatar.png");
                assert_eq!(j["embeds"][0]["title"], "Test Notification");
            }),
        ),
        (
            "slack",
            json!({"icon":":tv:"}),
            json!({"webhook_url":format!("{base}/slack")}),
            Box::new(|c| {
                let j = c.json();
                assert_eq!(j["icon_emoji"], ":tv:");
                assert_eq!(j["attachments"][0]["title"], "Test Notification");
            }),
        ),
        (
            "telegram",
            json!({"chat_id":"42","topic_id":7,"send_silently":true}),
            json!({"bot_token":"123:ABC"}),
            Box::new(|c| {
                assert_eq!(c.target, "/bot123:ABC/sendMessage");
                let j = c.json();
                assert_eq!(j["chat_id"], "42");
                assert_eq!(j["parse_mode"], "HTML");
                assert_eq!(j["message_thread_id"], 7);
                assert_eq!(j["disable_notification"], true);
                assert!(
                    j["text"]
                        .as_str()
                        .unwrap()
                        .starts_with("<b>Test Notification</b>")
                );
            }),
        ),
        (
            "ntfy",
            json!({"server_url":base,"topics":"a, b","priority":"4","tags":"tv,x"}),
            json!({"access_token":"tok","headers":"X-Proxy: secret:token\nauthorization: ignored"}),
            Box::new(|c| {
                assert_eq!(c.headers["authorization"], "Bearer tok");
                assert_eq!(c.headers["x-proxy"], "secret:token");
                let j = c.json();
                assert!(["a", "b"].contains(&j["topic"].as_str().unwrap()));
                assert_eq!(j["priority"], 4);
                assert_eq!(j["tags"], json!(["tv", "x"]));
            }),
        ),
        (
            "gotify",
            json!({"server_url":format!("{base}/gotify/"),"priority":8}),
            json!({"app_token":"gt"}),
            Box::new(|c| {
                assert_eq!(c.target, "/gotify/message");
                assert_eq!(c.headers["x-gotify-key"], "gt");
                assert_eq!(c.json()["priority"], 8);
            }),
        ),
        (
            "pushover",
            json!({"priority":"2","devices":"d1,d2"}),
            json!({"user_key":"uk","api_token":"at"}),
            Box::new(|c| {
                assert_eq!(c.target, "/1/messages.json");
                let f = c.form();
                assert_eq!(
                    (
                        f["token"].as_str(),
                        f["user"].as_str(),
                        f["device"].as_str()
                    ),
                    ("at", "uk", "d1,d2")
                );
                assert_eq!(f["priority"], "2");
                assert_eq!(
                    f["retry"], "60",
                    "emergency priority carries retry and expire"
                );
                assert_eq!(f["expire"], "3600");
                assert!(!f.contains_key("ttl") && !f.contains_key("encrypted"));
                assert_eq!(f["title"], "Test Notification");
            }),
        ),
        (
            "pushover",
            json!({"ttl":300}),
            json!({"user_key":"uk","api_token":"at","encryption_key":"ab".repeat(32)}),
            Box::new(|c| {
                use aws_lc_rs::cipher::{
                    AES_256, DecryptionContext, PaddedBlockDecryptingKey, UnboundCipherKey,
                };
                use base64::{Engine, engine::general_purpose::STANDARD};
                use ring::hmac;
                use std::io::Read;

                let f = c.form();
                assert_eq!(f["ttl"], "300");
                assert_eq!(f["encrypted"], "1");
                let key = [0xab; 32];
                let mac = hmac::Key::new(hmac::HMAC_SHA256, &key);
                let cipher = PaddedBlockDecryptingKey::cbc_pkcs7(
                    UnboundCipherKey::new(&AES_256, &key).unwrap(),
                )
                .unwrap();
                let decrypt = |field: &str, expected: &str| {
                    let mut bytes = STANDARD.decode(&f[field]).unwrap();
                    let tag_start = bytes.len() - 32;
                    let (payload, tag) = bytes.split_at_mut(tag_start);
                    hmac::verify(&mac, payload, tag).unwrap();
                    let (iv, ciphertext) = payload.split_at_mut(16);
                    let iv: [u8; 16] = iv.try_into().unwrap();
                    let context = DecryptionContext::Iv128(iv.into());
                    let compressed = cipher.decrypt(ciphertext, context).unwrap();
                    let mut text = String::new();
                    flate2::read::GzDecoder::new(&*compressed)
                        .read_to_string(&mut text)
                        .unwrap();
                    assert_eq!(text, expected);
                    iv
                };
                assert_ne!(
                    decrypt("title", "Test Notification"),
                    decrypt("message", "This is a test message from hrrdarr.")
                );
            }),
        ),
        (
            "pushbullet",
            json!({"sender_id":"desk","device_ids":"dev1","channel_tags":"chan"}),
            json!({"api_key":"key"}),
            Box::new(|c| {
                assert_eq!(c.target, "/v2/pushes");
                assert_eq!(c.headers["authorization"], "Basic a2V5Og==");
                assert_eq!(c.json()["type"], "note");
                assert_eq!(c.json()["source_device_iden"], "desk");
            }),
        ),
        (
            "simplepush",
            json!({"event":"ev"}),
            json!({"key":"sk"}),
            Box::new(|c| {
                assert_eq!(c.target, "/send");
                let f = c.form();
                assert_eq!(
                    (f["key"].as_str(), f["event"].as_str(), f["title"].as_str()),
                    ("sk", "ev", "Test Notification")
                );
            }),
        ),
        (
            "prowl",
            json!({"priority":"1"}),
            json!({"api_key":"pk"}),
            Box::new(|c| {
                assert_eq!(c.target, "/publicapi/add");
                let f = c.form();
                assert_eq!(
                    (
                        f["apikey"].as_str(),
                        f["application"].as_str(),
                        f["priority"].as_str()
                    ),
                    ("pk", "hrrdarr", "1")
                );
            }),
        ),
        (
            "sendgrid",
            json!({"base_url":format!("{base}/custom/"),"from":"a@example.org","recipients":"b@example.org"}),
            json!({"api_key":"custom"}),
            Box::new(|c| {
                assert_eq!(c.target, "/custom/v3/mail/send");
                assert_eq!(c.headers["authorization"], "Bearer custom");
            }),
        ),
        (
            "join",
            json!({"device_ids":"42, 84"}),
            json!({"api_key":"jk"}),
            Box::new(|c| {
                assert!(c.target.contains("deviceIds=42%2C84"));
                assert!(!c.target.contains("deviceNames="));
            }),
        ),
        (
            "join",
            json!({"device_names":"phone","priority":"1"}),
            json!({"api_key":"jk"}),
            Box::new(|c| {
                assert_eq!(c.method, "GET");
                assert!(c.target.starts_with("/_ah/api/messaging/v1/sendPush?"));
                assert!(c.target.contains("apikey=jk") && c.target.contains("deviceNames=phone"));
            }),
        ),
        (
            "pushcut",
            json!({"notification_name":"My Alert"}),
            json!({"api_key":"pc"}),
            Box::new(|c| {
                assert_eq!(c.target, "/v1/notifications/My%20Alert");
                assert_eq!(c.headers["api-key"], "pc");
                assert_eq!(c.json()["title"], "Test Notification");
            }),
        ),
        (
            "sendgrid",
            json!({"from":"a@example.com","recipients":"b@example.com, c@example.com"}),
            json!({"api_key":"sg"}),
            Box::new(|c| {
                assert_eq!(c.target, "/v3/mail/send");
                assert_eq!(c.headers["authorization"], "Bearer sg");
                assert_eq!(
                    c.json()["personalizations"][0]["to"]
                        .as_array()
                        .unwrap()
                        .len(),
                    2
                );
            }),
        ),
        (
            "mailgun",
            json!({"sender_domain":"mg.example.com","from":"a@example.com","recipients":"b@example.com"}),
            json!({"api_key":"mgk"}),
            Box::new(|c| {
                assert_eq!(c.target, "/v3/mg.example.com/messages");
                assert_eq!(c.headers["authorization"], "Basic YXBpOm1naw==");
                assert_eq!(c.form()["to"], "b@example.com");
            }),
        ),
        (
            "notifiarr",
            json!({}),
            json!({"api_key":"nk"}),
            Box::new(|c| {
                assert_eq!(c.target, "/api/v1/notification/sonarr");
                assert_eq!(c.headers["x-api-key"], "nk");
            }),
        ),
        (
            "apprise",
            json!({"server_url":base,"configuration_key":"cfg key"}),
            json!({}),
            Box::new(|c| {
                assert_eq!(c.target, "/notify/cfg%20key");
                assert_eq!(c.json()["type"], "info");
            }),
        ),
        (
            "signal",
            json!({"server_url":base,"sender_number":"+100","receivers":"+200,+300"}),
            json!({}),
            Box::new(|c| {
                assert_eq!(c.target, "/v2/send");
                let j = c.json();
                assert_eq!(j["number"], "+100");
                assert_eq!(j["recipients"], json!(["+200", "+300"]));
            }),
        ),
        (
            "kodi",
            json!({"url":base,"username":"k"}),
            json!({"password":"kp"}),
            Box::new(|c| {
                assert_eq!(c.target, "/jsonrpc");
                assert_eq!(c.json()["method"], "GUI.ShowNotification");
            }),
        ),
        (
            "media_browser",
            json!({"url":base,"notify":true,"update_library":true}),
            json!({"api_key":"mb"}),
            Box::new(|c| {
                assert_eq!(c.target, "/Notifications/Admin");
                assert_eq!(c.headers["x-emby-token"], "mb");
                // The only form Jellyfin 12 accepts; it answers 401 to the header above.
                assert_eq!(c.headers["authorization"], "MediaBrowser Token=\"mb\"");
            }),
        ),
    ];
    for (implementation, settings, secrets, check) in cases {
        h.clear();
        let draft = input("T", implementation, settings, secrets, tv_only(json!({})));
        let (code, result) = h
            .call("POST", "/api/v1/notifications/test", json!({"draft":draft}))
            .await;
        assert_eq!(code, 200, "{implementation}: {result}");
        assert_eq!(
            result["results"][0]["status"], "delivered",
            "{implementation}: {result}"
        );
        let seen = h.seen();
        let request = seen
            .iter()
            .find(|c| !c.target.is_empty())
            .unwrap_or_else(|| panic!("{implementation}: nothing sent"));
        check(request);
    }
    for draft in [
        input(
            "Ambiguous Join targets",
            "join",
            json!({"device_ids":"1","device_names":"phone"}),
            json!({"api_key":"jk"}),
            tv_only(json!({})),
        ),
        input(
            "Bad key",
            "pushover",
            json!({}),
            json!({"user_key":"uk","api_token":"at","encryption_key":"zz".repeat(32)}),
            tv_only(json!({})),
        ),
        input(
            "Bad color",
            "pushsafer",
            json!({"icon_color":"#abcdefg"}),
            json!({"private_key":"psk"}),
            json!({"movies":{}}),
        ),
    ] {
        h.clear();
        let (code, result) = h.call("POST", "/api/v1/notifications", draft).await;
        assert_eq!(code, 400, "{result}");
        assert!(!result.to_string().contains(&"zz".repeat(32)));
        assert!(h.seen().is_empty());
    }
    // Pushsafer is a movie-only implementation.
    h.clear();
    let draft = input(
        "T",
        "pushsafer",
        json!({"priority":"1","sound":3}),
        json!({"private_key":"psk"}),
        json!({"movies":{}}),
    );
    let (_, result) = h
        .call("POST", "/api/v1/notifications/test", json!({"draft":draft}))
        .await;
    assert_eq!(result["results"][0]["status"], "delivered", "{result}");
    let f = h.seen()[0].form();
    assert_eq!(
        (f["k"].as_str(), f["pr"].as_str(), f["s"].as_str()),
        ("psk", "1", "3")
    );
    for field in ["p", "re", "ex", "i", "c"] {
        assert!(!f.contains_key(field));
    }
    h.clear();
    let draft = input(
        "Emergency",
        "pushsafer",
        json!({"priority":"2","retry":90,"expire":600,"icon":42,"icon_color":"#aBc123"}),
        json!({"private_key":"psk"}),
        json!({"movies":{}}),
    );
    let (_, result) = h
        .call("POST", "/api/v1/notifications/test", json!({"draft":draft}))
        .await;
    assert_eq!(result["results"][0]["status"], "delivered", "{result}");
    let f = h.seen()[0].form();
    assert_eq!(f["pr"], "2");
    assert_eq!(f["re"], "90");
    assert_eq!(f["ex"], "600");
    assert_eq!(f["i"], "42");
    assert_eq!(f["c"], "#aBc123");
    // A movie draft renders the Radarr application contract.
    h.clear();
    let draft = input(
        "T",
        "webhook",
        json!({"url":format!("{base}/m")}),
        json!({}),
        json!({"movies":{}}),
    );
    h.call("POST", "/api/v1/notifications/test", json!({"draft":draft}))
        .await;
    assert_eq!(h.seen()[0].json()["mediaType"], "movies");
}

#[tokio::test]
async fn test_endpoint_reports_failure_classes_without_leaking() {
    let h = harness().await;
    let base = h.fake_base.clone();
    for (status, class) in [
        (401u16, "authentication"),
        (400, "rejected"),
        (503, "server_error"),
        (429, "rate_limited"),
    ] {
        *h.fake.fail_status.lock().unwrap() = status;
        let draft = input(
            "T",
            "webhook",
            json!({"url":format!("{base}/fail?secret=hunter2")}),
            json!({}),
            tv_only(json!({})),
        );
        let (code, result) = h
            .call("POST", "/api/v1/notifications/test", json!({"draft":draft}))
            .await;
        assert_eq!(code, 200);
        assert_eq!(result["results"][0]["status"], "failed");
        assert_eq!(result["results"][0]["error"], class);
        assert!(!result.to_string().contains("hunter2"));
    }
    // Unreachable target: transport class, still no URL in the result.
    let draft = input(
        "T",
        "webhook",
        json!({"url":"http://127.0.0.1:1/x?token=zzz"}),
        json!({}),
        tv_only(json!({})),
    );
    let (_, result) = h
        .call("POST", "/api/v1/notifications/test", json!({"draft":draft}))
        .await;
    assert_eq!(result["results"][0]["error"], "transport");
    assert!(!result.to_string().contains("zzz"));
}

#[tokio::test]
async fn outbox_delivers_domain_events_with_tag_scope_and_idle_install_records_nothing() {
    let h = harness().await;
    let base = h.fake_base.clone();
    // No enabled notification: triggers record nothing.
    h.sql("INSERT INTO series(id,title,path)VALUES(1,'Idle','/tv/idle');DELETE FROM series WHERE id=1;").await;
    assert_eq!(h.count("SELECT count(*) FROM notification_events").await, 0);

    h.sql("INSERT INTO tags(id,media_type,label)VALUES(1,'tv','kids'),(2,'tv','adult'),(3,'movies','kids');").await;
    let all = input(
        "All TV",
        "webhook",
        json!({"url":format!("{base}/all")}),
        json!({}),
        json!({"tv":{"triggers":{"on_series_add":true,"on_series_delete":true,"on_episode_file_delete":true}},"movies":{"triggers":{"on_movie_added":true}}}),
    );
    let (code, a) = h.call("POST", "/api/v1/notifications", all).await;
    assert_eq!(code, 201, "{a}");
    let tagged = input(
        "Kids only",
        "webhook",
        json!({"url":format!("{base}/kids")}),
        json!({}),
        json!({"tv":{"triggers":{"on_series_add":true,"on_series_delete":true},"tag_ids":[1]}}),
    );
    assert_eq!(h.call("POST", "/api/v1/notifications", tagged).await.0, 201);

    h.sql("INSERT INTO series(id,title,year,path)VALUES(10,'Cartoon',2020,'/tv/cartoon'),(11,'Drama',2019,'/tv/drama');INSERT INTO series_tags(series_id,tag_id)VALUES(10,1),(11,2);\
           INSERT INTO movie_metadata(id,tmdb_id,title,year)VALUES(1,500,'Film',2001);INSERT INTO movies(id,metadata_id,path)VALUES(1,1,'/movies/film');").await;
    h.pump().await;
    let seen = h.seen();
    let all_hits: Vec<_> = seen
        .iter()
        .filter(|c| c.target == "/all")
        .map(|c| c.json())
        .collect();
    let kids_hits: Vec<_> = seen
        .iter()
        .filter(|c| c.target == "/kids")
        .map(|c| c.json())
        .collect();
    assert_eq!(all_hits.len(), 3, "{all_hits:?}");
    assert_eq!(
        kids_hits.len(),
        1,
        "tag scope: only the series carrying the kids tag"
    );
    assert_eq!(kids_hits[0]["series"]["title"], "Cartoon");
    assert_eq!(kids_hits[0]["series"]["tags"], json!(["kids"]));
    let tv_add = all_hits
        .iter()
        .find(|j| j["eventType"] == "SeriesAdd" && j["series"]["id"] == 10)
        .unwrap();
    assert_eq!(tv_add["mediaType"], "tv");
    assert!(tv_add.get("movie").is_none());
    let movie_add = all_hits
        .iter()
        .find(|j| j["eventType"] == "MovieAdded")
        .unwrap();
    assert_eq!(movie_add["mediaType"], "movies");
    assert_eq!(movie_add["movie"]["tmdbId"], 500);
    // The same numeric id in the other domain stays a distinct subject.
    assert_eq!(movie_add["movie"]["id"], 1);

    // Deletion snapshots title and tags, and the file-delete reason comes from the journals.
    h.clear();
    h.sql("INSERT INTO seasons(series_id,number)VALUES(11,1);INSERT INTO episode_files(id,series_id,path)VALUES(1,11,'/tv/drama/a.mkv');INSERT INTO episodes(id,series_id,season,number,title,episode_file_id)VALUES(1,11,1,1,'Pilot',1);\
           UPDATE episodes SET episode_file_id=NULL WHERE id=1;DELETE FROM episode_files WHERE id=1;").await;
    h.pump().await;
    let seen = h.seen();
    let file_delete = seen
        .iter()
        .find(|c| c.json()["eventType"] == "EpisodeFileDelete")
        .expect("file delete");
    assert_eq!(file_delete.json()["deleteReason"], "noLinkedEpisodes");
    assert_eq!(file_delete.target, "/all");
    // The episodes the file served, recorded when they were unlinked (0171).
    assert_eq!(
        file_delete.json()["episodes"],
        json!([{"id":1,"seasonNumber":1,"episodeNumber":1,"title":"Pilot","airDate":null,"hasFile":false}])
    );
    assert!(
        seen.iter()
            .all(|c| c.target != "/kids" || c.json()["eventType"] != "EpisodeFileDelete")
    );
    h.clear();
    h.sql("DELETE FROM series WHERE id=10;").await;
    h.pump().await;
    let seen = h.seen();
    let kids: Vec<_> = seen.iter().filter(|c| c.target == "/kids").collect();
    assert_eq!(
        kids.len(),
        1,
        "tags were snapshotted before series_tags was cleared"
    );
    let del = kids[0].json();
    assert_eq!(del["eventType"], "SeriesDelete");
    assert_eq!(del["series"]["title"], "Cartoon");
    assert_eq!(del["series"]["path"], "/tv/cartoon");
    assert_eq!(del["series"]["tags"], json!(["kids"]));
    assert_eq!(
        h.count("SELECT count(*) FROM notification_deliveries WHERE state='delivered'")
            .await,
        7
    );
}

#[tokio::test]
async fn health_import_and_manual_events_flow_end_to_end() {
    let h = harness().await;
    let base = h.fake_base.clone();
    let hook = |name: &str, path: &str, tv: Value, movies: Value| {
        input(
            name,
            "webhook",
            json!({"url":format!("{base}/{path}")}),
            json!({}),
            json!({"tv":{"triggers":tv},"movies":{"triggers":movies}}),
        )
    };
    assert_eq!(
        h.call(
            "POST",
            "/api/v1/notifications",
            hook(
                "Health",
                "health",
                json!({"on_health_issue":true,"on_health_restored":true,"include_health_warnings":true}),
                json!({})
            )
        )
        .await
        .0,
        201
    );
    assert_eq!(
        h.call(
            "POST",
            "/api/v1/notifications",
            hook(
                "Errors",
                "errors",
                json!({"on_health_issue":true,"include_health_warnings":false}),
                json!({})
            )
        )
        .await
        .0,
        201
    );
    assert_eq!(
        h.call(
            "POST",
            "/api/v1/notifications",
            hook("Imports", "imports", json!({}), json!({"on_import":true}))
        )
        .await
        .0,
        201
    );
    assert_eq!(
        h.call(
            "POST",
            "/api/v1/notifications",
            hook(
                "Movies health",
                "movies-health",
                json!({}),
                json!({"on_health_issue":true,"include_health_warnings":true})
            )
        )
        .await
        .0,
        201
    );
    assert_eq!(
        h.call(
            "POST",
            "/api/v1/notifications",
            hook(
                "Upgrades",
                "upgrades",
                json!({}),
                json!({"on_import":true,"on_upgrade":true})
            )
        )
        .await
        .0,
        201
    );

    let health = |id: u8, kind: &str, grace: u8, severity: u8| {
        format!(
            "INSERT INTO health_transitions(event_id,epoch,command_id,command_attempt,scope,check_key,kind,in_grace,created_at,severity,reason,message,wiki_url,compatibility_type) VALUES('00000000-0000-4000-8000-0000000000{id:02}','00000000-0000-4000-8000-000000000001','00000000-0000-4000-8000-0000000001{id:02}',1,'tv','indexer_status','{kind}',{grace},100,{severity},'r','Indexers unavailable','https://wiki.invalid/h','IndexerStatusCheck');"
        )
    };
    h.sql(&format!(
        "{}{}{}{}",
        health(1, "issue", 1, 3),
        health(2, "issue", 0, 2),
        health(3, "issue", 0, 3),
        health(4, "restored", 0, 1)
    ))
    .await;
    h.pump().await;
    let seen = h.seen();
    let hooks = |p: &str| {
        seen.iter()
            .filter(|c| c.target == format!("/{p}"))
            .map(|c| c.json())
            .collect::<Vec<_>>()
    };
    let health_events = hooks("health");
    assert_eq!(
        health_events.len(),
        3,
        "grace-window transition is not an alert: {health_events:?}"
    );
    assert!(
        health_events
            .iter()
            .any(|j| j["eventType"] == "Health" && j["level"] == "warning")
    );
    assert!(
        health_events
            .iter()
            .any(|j| j["eventType"] == "HealthRestored")
    );
    assert_eq!(
        hooks("errors").len(),
        1,
        "warnings are excluded unless include_health_warnings"
    );
    assert_eq!(hooks("errors")[0]["level"], "error");
    assert_eq!(hooks("errors")[0]["message"], "Indexers unavailable");

    // A system health event matches only the movie scope of this notification. Delivery must
    // use the Radarr contract even though a TV scope exists with the trigger disabled.
    h.clear();
    h.sql("INSERT INTO health_transitions(event_id,epoch,command_id,command_attempt,scope,check_key,kind,in_grace,created_at,severity,reason,message,wiki_url,compatibility_type) VALUES('00000000-0000-4000-8000-000000000005','00000000-0000-4000-8000-000000000001','00000000-0000-4000-8000-000000000105',1,'system','system_check','issue',0,101,3,'r','System unavailable','https://wiki.invalid/system','SystemCheck');").await;
    h.pump().await;
    let movies_health = h
        .seen()
        .iter()
        .filter(|c| c.target == "/movies-health")
        .map(|c| c.json())
        .collect::<Vec<_>>();
    assert_eq!(movies_health.len(), 1);
    assert_eq!(movies_health[0]["mediaType"], "movies");

    // A movie import receipt produces a Download event; a plain import does not reach OnUpgrade-only targets
    // beyond the ones that opted in.
    h.clear();
    h.sql("INSERT INTO movie_metadata(id,tmdb_id,title,year)VALUES(1,201,'Film',2000);INSERT INTO movies(id,metadata_id,path)VALUES(1,1,'/movies/film');\
           INSERT INTO operations VALUES('op1','movie',NULL,1,'/downloads/film.mkv','copy','/movies/film/film.mkv','preview','');\
           INSERT INTO import_journal(operation_id,plan_json,phase,stage_json)VALUES('op1','{}','staging','{}');\
           INSERT INTO movie_files(id,movie_id,path)VALUES(1,1,'/movies/film/film.mkv');\
           INSERT INTO import_history(operation_id,media_type,movie_id,movie_file_id,source,destination,size,sha256)VALUES('op1','movie',1,1,'/downloads/film.mkv','/movies/film/film.mkv',1234,'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa');").await;
    h.pump().await;
    let imports = h
        .seen()
        .iter()
        .filter(|c| c.target == "/imports")
        .map(|c| c.json())
        .collect::<Vec<_>>();
    assert_eq!(imports.len(), 1);
    assert_eq!(imports[0]["eventType"], "Download");
    assert_eq!(imports[0]["isUpgrade"], false);
    assert_eq!(imports[0]["movieFile"]["relativePath"], "film.mkv");
    assert_eq!(imports[0]["movie"]["title"], "Film");
    assert!(imports[0].get("series").is_none());
    assert_eq!(
        h.seen().iter().filter(|c| c.target == "/upgrades").count(),
        1,
        "plain imports reach on_import+on_upgrade targets"
    );

    // An upgrade import (emitted with the is_upgrade fact) needs on_upgrade; a delete-for-upgrade
    // is withheld without its own flag.
    h.clear();
    events::emit(&h.db.connect().await.unwrap(), events::EventKind::Import, events::Scope::Domain(hrrdarr::api::MediaDomain::Movies), Some(1),
        &json!({"operation_id":"op1","movie_file_id":1,"path":"/movies/film/film.mkv","source_path":"/d/f.mkv","size":1,"is_upgrade":1})).await.unwrap();
    h.pump().await;
    assert_eq!(
        h.seen().iter().filter(|c| c.target == "/imports").count(),
        0,
        "OnUpgrade not enabled there"
    );
    let upgrades = h
        .seen()
        .iter()
        .filter(|c| c.target == "/upgrades")
        .map(|c| c.json())
        .collect::<Vec<_>>();
    assert_eq!(upgrades.len(), 1);
    assert_eq!(upgrades[0]["isUpgrade"], true);
}

#[tokio::test]
async fn retries_back_off_then_park_and_permanent_failures_do_not_retry() {
    let h = harness().await;
    let base = h.fake_base.clone();
    let make = |name: &str, path: &str| {
        input(
            name,
            "webhook",
            json!({"url":format!("{base}/{path}")}),
            json!({}),
            tv_only(json!({"on_series_add":true})),
        )
    };
    assert_eq!(
        h.call("POST", "/api/v1/notifications", make("Flaky", "fail/a"))
            .await
            .0,
        201
    );
    h.sql("INSERT INTO series(id,title,path)VALUES(1,'S','/tv/s');")
        .await;
    *h.fake.fail_status.lock().unwrap() = 503;
    h.pump().await;
    let row = |col: &str| format!("SELECT {col} FROM notification_deliveries");
    assert_eq!(h.count(&row("attempts")).await, 1);
    assert_eq!(
        h.count("SELECT state='pending' FROM notification_deliveries")
            .await,
        1
    );
    assert!(
        h.count("SELECT next_attempt_at-strftime('%s','now') FROM notification_deliveries")
            .await
            >= 25,
        "backed off"
    );
    // Not due yet: no new request.
    let before = h.seen().len();
    h.pump().await;
    assert_eq!(h.seen().len(), before);
    // Due again; once the target recovers (the fake now answers 200) it is delivered.
    h.sql("UPDATE notification_deliveries SET next_attempt_at=0;")
        .await;
    *h.fake.fail_status.lock().unwrap() = 200;
    h.pump().await;
    assert_eq!(h.count("SELECT state='delivered' AND attempts=2 AND last_error IS NULL FROM notification_deliveries").await, 1);

    // Permanent failure (401) parks immediately; a flaky target gives up after the attempt cap.
    h.sql("DELETE FROM notification_deliveries;").await;
    *h.fake.fail_status.lock().unwrap() = 401;
    h.sql("INSERT INTO series(id,title,path)VALUES(2,'S2','/tv/s2');")
        .await;
    h.pump().await;
    assert_eq!(h.count("SELECT state='failed' AND attempts=1 AND last_error='authentication' FROM notification_deliveries").await, 1);
    h.sql("DELETE FROM notification_deliveries;").await;
    *h.fake.fail_status.lock().unwrap() = 500;
    h.sql("INSERT INTO series(id,title,path)VALUES(3,'S3','/tv/s3');")
        .await;
    for _ in 0..8 {
        h.sql("UPDATE notification_deliveries SET next_attempt_at=0 WHERE state='pending';")
            .await;
        h.pump().await;
    }
    assert_eq!(h.count("SELECT state='failed' AND attempts=5 AND last_error='server_error' FROM notification_deliveries").await, 1);
    // A leased (in-flight) delivery is not claimed twice.
    h.sql("INSERT INTO series(id,title,path)VALUES(4,'S4','/tv/s4');")
        .await;
    h.dispatcher.fan_out().await.unwrap();
    h.sql("UPDATE notification_deliveries SET lease_until=strftime('%s','now')+600 WHERE state='pending';").await;
    let before = h.seen().len();
    h.dispatcher.deliver_due().await.unwrap();
    assert_eq!(h.seen().len(), before);
    // Removing the notification discards its pending work.
    h.sql("DELETE FROM notifications;").await;
    assert_eq!(
        h.count("SELECT count(*) FROM notification_deliveries")
            .await,
        0
    );
}

#[tokio::test]
async fn custom_script_receives_domain_environment_without_a_shell() {
    use std::os::unix::fs::PermissionsExt;
    let h = harness().await;
    let out = h._dir.join("env.txt");
    let script = h._dir.join("hook.sh");
    // The TV and movie runs of a test are concurrent, so each domain writes its own file.
    std::fs::write(&script, format!("#!/bin/sh\nif [ -n \"$radarr_eventtype\" ]; then f={0}.movies; else f={0}.tv; fi\n{{ env | sort; echo \"ARGS:$1|$2\"; echo \"PWD:$(pwd)\"; }} > \"$f\"\necho hello\n", out.display())).unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    let draft = input(
        "Script",
        "custom_script",
        json!({"path":script.to_str().unwrap(),"arguments":"\"two words\" $HOME"}),
        json!({}),
        both(json!({}), json!({})),
    );
    let (code, result) = h
        .call("POST", "/api/v1/notifications/test", json!({"draft":draft}))
        .await;
    assert_eq!(code, 200, "{result}");
    assert_eq!(result["results"].as_array().unwrap().len(), 2);
    let tv = std::fs::read_to_string(format!("{}.tv", out.display())).unwrap();
    assert!(
        tv.contains("sonarr_eventtype=Test") && !tv.contains("radarr_"),
        "{tv}"
    );
    let text = std::fs::read_to_string(format!("{}.movies", out.display())).unwrap();
    assert!(
        text.contains("radarr_eventtype=Test") && !text.contains("sonarr_"),
        "{text}"
    );
    assert!(
        text.contains("ARGS:two words|$HOME"),
        "no shell expansion: {text}"
    );
    assert!(text.contains("PWD:/"));
    assert!(
        !text.contains("HRRDARR_PROVIDER_KEY") && !text.contains("HOME="),
        "environment is cleared"
    );
    // Per-domain contract: TV runs get sonarr_*, movie runs get radarr_*.
    assert!(text.contains("radarr_instancename=hrrdarr"));
    assert!(tv.contains("sonarr_instancename=hrrdarr"));
    // Not executable / relative / failing scripts are failures, never executed through a shell.
    let plain = h._dir.join("plain.sh");
    std::fs::write(&plain, "#!/bin/sh\nexit 3\n").unwrap();
    for (path, class) in [
        (plain.to_str().unwrap().to_owned(), "script_not_executable"),
        ("relative.sh".to_owned(), "invalid_notification"),
    ] {
        let draft = input(
            "S2",
            "custom_script",
            json!({"path":path}),
            json!({}),
            tv_only(json!({})),
        );
        let (code, result) = h
            .call("POST", "/api/v1/notifications/test", json!({"draft":draft}))
            .await;
        if class == "invalid_notification" {
            assert_eq!(code, 400);
        } else {
            assert_eq!(result["results"][0]["error"], class);
        }
    }
    std::fs::set_permissions(&plain, std::fs::Permissions::from_mode(0o755)).unwrap();
    let draft = input(
        "S3",
        "custom_script",
        json!({"path":plain.to_str().unwrap()}),
        json!({}),
        tv_only(json!({})),
    );
    let (_, result) = h
        .call("POST", "/api/v1/notifications/test", json!({"draft":draft}))
        .await;
    assert_eq!(result["results"][0]["error"], "script_failed");

    let denied = h._dir.join("denied.sh");
    let denied_marker = h._dir.join("denied-ran");
    std::fs::write(
        &denied,
        format!("#!/bin/sh\ntouch \"{}\"\n", denied_marker.display()),
    )
    .unwrap();
    std::fs::set_permissions(&denied, std::fs::Permissions::from_mode(0o755)).unwrap();
    let draft = input(
        "Denied",
        "custom_script",
        json!({"path":denied.to_str().unwrap()}),
        json!({}),
        tv_only(json!({})),
    );
    let (_, result) = h
        .call("POST", "/api/v1/notifications/test", json!({"draft":draft}))
        .await;
    assert_eq!(result["results"][0]["error"], "script_not_allowed");
    assert!(
        !denied_marker.exists(),
        "non-allowlisted script must not execute"
    );
}

#[tokio::test]
async fn plex_refreshes_only_sections_containing_the_changed_path() {
    let h = harness().await;
    let base = h.fake_base.clone();
    let cfg = input(
        "Plex",
        "plex",
        json!({"url":base}),
        json!({"auth_token":"plextok"}),
        both(json!({"on_import":true}), json!({"on_import":true})),
    );
    let (code, n) = h.call("POST", "/api/v1/notifications", cfg).await;
    assert_eq!(code, 201, "{n}");
    h.sql("INSERT INTO series(id,title,path)VALUES(1,'S','/tv/s');INSERT INTO seasons(series_id,number)VALUES(1,1);INSERT INTO episode_files(id,series_id,path)VALUES(1,1,'/tv/s/e1.mkv');INSERT INTO episodes(id,series_id,season,number,title,episode_file_id)VALUES(1,1,1,1,'E',1);\
           INSERT INTO operations VALUES('op','episode',1,NULL,'/d/e1.mkv','copy','/tv/s/e1.mkv','preview','');INSERT INTO import_journal(operation_id,plan_json,phase,stage_json)VALUES('op','{}','staging','{}');\
           INSERT INTO import_history(operation_id,media_type,episode_id,episode_file_id,source,destination,size,sha256)VALUES('op','episode',1,1,'/d/e1.mkv','/tv/s/e1.mkv',5,'bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb');").await;
    h.pump().await;
    let seen = h.seen();
    let refreshes: Vec<_> = seen
        .iter()
        .filter(|c| c.target.contains("/refresh"))
        .collect();
    assert_eq!(refreshes.len(), 1, "{seen:?}");
    assert!(
        refreshes[0]
            .target
            .starts_with("/library/sections/1/refresh?path=%2Ftv%2Fs")
    );
    assert_eq!(refreshes[0].headers["x-plex-token"], "plextok");
}

/// A system health event is rendered for the scope whose trigger matched, not for whichever scope
/// the notification happens to configure first.
#[tokio::test]
async fn system_health_event_uses_the_matching_scope() {
    use std::os::unix::fs::PermissionsExt;
    let h = harness().await;
    let out = h._dir.join("health.txt");
    let script = h._dir.join("health.sh");
    std::fs::write(
        &script,
        format!("#!/bin/sh\nenv | sort > {}\n", out.display()),
    )
    .unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    let (code, n) = h
        .call(
            "POST",
            "/api/v1/notifications",
            input(
                "Script",
                "custom_script",
                json!({"path":script.to_str().unwrap()}),
                json!({}),
                both(
                    json!({"on_grab":true}),
                    json!({"on_health_issue":true,"include_health_warnings":true}),
                ),
            ),
        )
        .await;
    assert_eq!(code, 201, "{n}");
    h.sql("INSERT INTO health_transitions(event_id,epoch,command_id,command_attempt,scope,check_key,kind,in_grace,created_at,severity,reason,message,wiki_url,compatibility_type) VALUES('00000000-0000-4000-8000-000000000041','00000000-0000-4000-8000-000000000001','00000000-0000-4000-8000-000000000141',1,'system','update_check','issue',0,100,3,'r','Disk full','https://wiki.invalid/h','DiskSpaceCheck');").await;
    h.pump().await;
    assert_eq!(
        h.count("SELECT count(*) FROM notification_deliveries WHERE media_type='movies' AND state='delivered'")
            .await,
        1,
        "the delivery records the movies scope that matched"
    );
    let (code, deliveries) = h
        .call("GET", "/api/v1/notifications/deliveries", json!(null))
        .await;
    assert_eq!(code, 200, "{deliveries}");
    assert_eq!(
        deliveries["items"][0]["media_type"], "movies",
        "the delivery API reports the matched domain, not the event's system scope"
    );
    let env = std::fs::read_to_string(&out).unwrap();
    assert!(env.contains("radarr_eventtype=HealthIssue"), "{env}");
    assert!(
        !env.contains("sonarr_"),
        "the TV scope did not ask for health events: {env}"
    );
}

/// A restored transition carries the cleared issue's severity, so a warning that was never
/// announced (warnings excluded) is not announced as restored either; an error still is.
#[tokio::test]
async fn health_restored_respects_include_health_warnings() {
    let h = harness().await;
    let base = h.fake_base.clone();
    let (code, n) = h
        .call(
            "POST",
            "/api/v1/notifications",
            input(
                "Errors only",
                "webhook",
                json!({"url":format!("{base}/errors")}),
                json!({}),
                tv_only(json!({"on_health_issue":true,"on_health_restored":true,"include_health_warnings":false})),
            ),
        )
        .await;
    assert_eq!(code, 201, "{n}");
    let health = |id: u8, kind: &str, severity: u8| {
        format!(
            "INSERT INTO health_transitions(event_id,epoch,command_id,command_attempt,scope,check_key,kind,in_grace,created_at,severity,reason,message,wiki_url,compatibility_type) VALUES('00000000-0000-4000-8000-0000000000{id:02}','00000000-0000-4000-8000-000000000001','00000000-0000-4000-8000-0000000001{id:02}',1,'tv','indexer_status','{kind}',0,100,{severity},'r','Indexers unavailable','https://wiki.invalid/h','IndexerStatusCheck');"
        )
    };
    h.sql(&format!(
        "{}{}{}{}",
        health(51, "issue", 2),
        health(52, "restored", 2),
        health(53, "issue", 3),
        health(54, "restored", 3)
    ))
    .await;
    h.pump().await;
    let kinds: Vec<String> = h
        .seen()
        .iter()
        .filter(|c| c.target == "/errors")
        .map(|c| c.json()["eventType"].as_str().unwrap_or("").to_owned())
        .collect();
    assert_eq!(
        kinds,
        ["Health", "HealthRestored"],
        "only the error and its recovery"
    );
}

/// One acknowledged request of a multi-request delivery is not repeated when a later one fails
/// and the delivery is retried.
#[tokio::test]
async fn retry_resends_only_unacknowledged_requests() {
    let h = harness().await;
    let base = h.fake_base.clone();
    let (code, n) = h
        .call(
            "POST",
            "/api/v1/notifications",
            input(
                "Topics",
                "ntfy",
                json!({"server_url":format!("{base}/ntfy"),"topics":"alpha,FAILME"}),
                json!({"headers":"X-Proxy: SUPER-SECRET-TOKEN\nX-Tenant: test"}),
                tv_only(json!({"on_series_add":true})),
            ),
        )
        .await;
    assert_eq!(code, 201, "{n}");
    assert_eq!(n["secrets_configured"], json!(["headers"]));
    assert!(!n.to_string().contains("SUPER-SECRET-TOKEN"));
    *h.fake.fail_status.lock().unwrap() = 503;
    h.sql("INSERT INTO series(id,title,path)VALUES(1,'S','/tv/s');")
        .await;
    h.pump().await;
    assert_eq!(
         h.count("SELECT state='pending' AND attempts=1 AND last_error='server_error' AND json_array_length(sent_parts)=1 FROM notification_deliveries")
            .await,
        1,
        "alpha was acknowledged and recorded before FAILME failed"
    );
    *h.fake.fail_status.lock().unwrap() = 200;
    h.sql("UPDATE notification_deliveries SET next_attempt_at=0;")
        .await;
    h.pump().await;
    assert_eq!(
        h.count("SELECT state='delivered' AND attempts=2 AND json_array_length(sent_parts)=2 FROM notification_deliveries")
            .await,
        1
    );
    let topics: Vec<String> = h
        .seen()
        .iter()
        .map(|c| {
            assert_eq!(c.headers["x-proxy"], "SUPER-SECRET-TOKEN");
            assert_eq!(c.headers["x-tenant"], "test");
            c.json()["topic"].as_str().unwrap_or("").to_owned()
        })
        .collect();
    assert_eq!(topics, ["alpha", "FAILME", "FAILME"], "alpha is sent once");
}

/// Disabling a notification holds its pending deliveries instead of failing them; re-enabling
/// resumes them without having spent an attempt while disabled.
#[tokio::test]
async fn disabled_notification_holds_pending_deliveries() {
    let h = harness().await;
    let base = h.fake_base.clone();
    let (code, n) = h
        .call(
            "POST",
            "/api/v1/notifications",
            input(
                "Maintenance",
                "webhook",
                json!({"url":format!("{base}/fail/maintenance")}),
                json!({}),
                tv_only(json!({"on_series_add":true})),
            ),
        )
        .await;
    assert_eq!(code, 201, "{n}");
    *h.fake.fail_status.lock().unwrap() = 503;
    h.sql("INSERT INTO series(id,title,path)VALUES(1,'S','/tv/s');")
        .await;
    h.pump().await;
    assert_eq!(h.seen().len(), 1);
    h.sql("UPDATE notifications SET enabled=0,revision=revision+1;")
        .await;
    h.sql("UPDATE notification_deliveries SET next_attempt_at=0;")
        .await;
    h.pump().await;
    assert_eq!(h.seen().len(), 1, "nothing is sent while disabled");
    assert_eq!(
        h.count("SELECT state='pending' AND attempts=1 FROM notification_deliveries")
            .await,
        1,
        "held, not failed, and no attempt spent"
    );
    *h.fake.fail_status.lock().unwrap() = 200;
    h.sql("UPDATE notifications SET enabled=1,revision=revision+1;")
        .await;
    h.pump().await;
    assert_eq!(
        h.count("SELECT state='delivered' AND attempts=2 FROM notification_deliveries")
            .await,
        1
    );
}

#[tokio::test]
async fn notification_text_uses_event_quality_dates_and_removal_outcome() {
    let h = harness().await;
    let (code, n) = h.call("POST", "/api/v1/notifications", input(
        "Messages", "gotify", json!({"server_url":format!("{}/texts/",h.fake_base)}),
        json!({"app_token":"gt"}),
        both(json!({"on_episode_file_delete":true,"on_series_delete":true}),
             json!({"on_import":true,"on_upgrade":true,"on_grab":true,"on_movie_delete":true})),
    )).await;
    assert_eq!(code, 201, "{n}");
    h.sql(r#"INSERT INTO series(id,title,path) VALUES(1,'Show','/tv/show');
        INSERT INTO library_settings(media_type,series_id,series_type) VALUES('tv',1,'daily');
        INSERT INTO seasons(series_id,number) VALUES(1,1);
        INSERT INTO episode_files(id,series_id,path) VALUES(1,1,'/tv/show/a.mkv');
        INSERT INTO episodes(id,series_id,season,number,title,air_date,episode_file_id)
          VALUES(1,1,1,1,'Pilot','2025-01-02',1);
        INSERT INTO file_metadata(media_type,episode_file_id,quality_id,revision_json)
          VALUES('tv',1,3,'{"version":2}');
        UPDATE episodes SET episode_file_id=NULL WHERE id=1;
        DELETE FROM file_metadata WHERE episode_file_id=1;
        DELETE FROM episode_files WHERE id=1;
        INSERT INTO movie_metadata(id,tmdb_id,title,year,imdb_id) VALUES(1,201,'Film',2020,'tt1234567');
        INSERT INTO movies(id,metadata_id,path) VALUES(1,1,'/movies/film');
        INSERT INTO notification_events(kind,scope,subject_id,payload_json,tag_ids_json,created_at) VALUES
          ('import','movies',1,'{"is_upgrade":1,"facts":{"quality":"WEBDL-1080p","qualityVersion":2}}','[]',1),
          ('grab','movies',1,'{"release_title":"Film.2020.1080p.WEB-DL-GROUP"}','[]',1),
          ('delete','tv',2,'{"title":"Gone","deleted_files":1}','[]',1),
          ('delete','movies',2,'{"title":"Kept","deleted_files":0}','[]',1);"#).await;
    h.pump().await;
    let messages: Vec<_> = h
        .seen()
        .iter()
        .filter(|c| c.target == "/texts/message")
        .map(|c| c.json()["message"].as_str().unwrap().to_owned())
        .collect();
    for expected in [
        "Show - 2025-01-02 - Pilot [WEBDL-1080p Proper]",
        "Film (2020) \\[WEBDL-1080p Proper]\n\n[TMDb](https://www.themoviedb.org/movie/201)",
        "Film (2020) \\[WEBDL-1080p]\n\n[TMDb](https://www.themoviedb.org/movie/201)",
        "Gone - Series removed and all files were deleted",
        "Kept - Movie removed, files were not deleted",
    ] {
        assert!(
            messages.iter().any(|m| m == expected),
            "{expected}: {messages:?}"
        );
    }
}

/// Only an unfinished deletion journal makes a file delete `Manual`: an aborted request kept the
/// file, so a later reconciliation of the same file id is `MissingFromDisk`.
#[tokio::test]
async fn file_delete_reason_ignores_aborted_deletion_journals() {
    let h = harness().await;
    let base = h.fake_base.clone();
    let (code, n) = h
        .call(
            "POST",
            "/api/v1/notifications",
            input(
                "Deletes",
                "webhook",
                json!({"url":format!("{base}/deletes")}),
                json!({}),
                json!({"movies":{"triggers":{"on_movie_file_delete":true}}}),
            ),
        )
        .await;
    assert_eq!(code, 201, "{n}");
    let journal = |id: u8, file: u8, phase: &str| {
        format!(
            "INSERT INTO file_deletions(id,batch_id,media_type,file_id,owner_id,path,mode,phase,created_at,updated_at) VALUES('00000000-0000-4000-8000-0000000000{id:02}','00000000-0000-4000-8000-000000000099','movies',{file},1,'/movies/film/f{file}.mkv','absent','{phase}',1,1);"
        )
    };
    h.sql("INSERT INTO movie_metadata(id,tmdb_id,title,year)VALUES(1,201,'Film',2000);INSERT INTO movies(id,metadata_id,path)VALUES(1,1,'/movies/film');\
           INSERT INTO movie_files(id,movie_id,path)VALUES(7,1,'/movies/film/f7.mkv');").await;
    h.sql(&journal(61, 7, "aborted")).await;
    h.sql("DELETE FROM movie_files WHERE id=7;").await;
    h.sql("INSERT INTO movie_files(id,movie_id,path)VALUES(8,1,'/movies/film/f8.mkv');")
        .await;
    h.sql(&journal(62, 8, "admitted")).await;
    h.sql("DELETE FROM movie_files WHERE id=8;").await;
    h.pump().await;
    let reasons: Vec<String> = h
        .seen()
        .iter()
        .filter(|c| c.target == "/deletes")
        .map(|c| c.json()["deleteReason"].as_str().unwrap_or("").to_owned())
        .collect();
    assert_eq!(reasons, ["missingFromDisk", "manual"]);
}

/// A rename commits to its own outbox; settling the command bridges it into the notification
/// outbox as one event per series or movie, with the renamed paths bounded to the event cap.
#[tokio::test]
async fn settled_renames_notify_once_per_owner_with_bounded_paths() {
    let h = harness().await;
    let base = h.fake_base.clone();
    let (code, n) = h
        .call(
            "POST",
            "/api/v1/notifications",
            input(
                "Renames",
                "webhook",
                json!({"url":format!("{base}/renames")}),
                json!({}),
                both(json!({"on_rename":true}), json!({"on_rename":true})),
            ),
        )
        .await;
    assert_eq!(code, 201, "{n}");
    let cmd = "00000000-0000-4000-8000-0000000000c1";
    let event = |n: u32, owner: &str, old: &str, new: &str| {
        format!(
            "INSERT INTO rename_events(id,kind,media_type,series_id,movie_id,command_id,old_path,new_path) VALUES('00000000-0000-4000-8000-0000000001{n:02}','file','tv',{owner},NULL,'{cmd}','{old}','{new}');"
        )
    };
    h.sql(&format!(
        "INSERT INTO series(id,title,year,path)VALUES(1,'Show',2020,'/tv/show'),(2,'Other',2021,'/tv/other');\
         INSERT INTO rename_commands(id,name,media_type,status,attempts,next_attempt_at,created_at) VALUES('{cmd}','rename_files','tv','queued',0,0,1);\
         UPDATE rename_commands SET status='running',attempts=1,started_at=1 WHERE id='{cmd}';"
    ))
    .await;
    h.sql(&event(1, "1", "/tv/show/a.mkv", "/tv/show/A.mkv"))
        .await;
    h.sql(&event(2, "1", "/tv/show/b.mkv", "/tv/show/B.mkv"))
        .await;
    h.sql(&event(3, "2", "/tv/other/c.mkv", "/tv/other/C.mkv"))
        .await;
    // Nothing is announced while the command is still running.
    assert_eq!(
        h.count("SELECT count(*) FROM notification_events WHERE kind='rename'")
            .await,
        0
    );
    h.sql(&format!(
        "UPDATE rename_commands SET status='succeeded',completed_at=2,items_renamed=3 WHERE id='{cmd}';"
    ))
    .await;
    h.pump().await;
    let hits: Vec<_> = h
        .seen()
        .iter()
        .filter(|c| c.target == "/renames")
        .map(|c| c.json())
        .collect();
    assert_eq!(hits.len(), 2, "{hits:?}");
    let show = hits.iter().find(|j| j["series"]["id"] == 1).unwrap();
    assert_eq!(show["eventType"], "Rename");
    assert_eq!(
        show["renamedEpisodeFiles"],
        json!([
            {"path":"/tv/show/A.mkv","relativePath":"A.mkv","previousPath":"/tv/show/a.mkv","previousRelativePath":"a.mkv","quality":null},
            {"path":"/tv/show/B.mkv","relativePath":"B.mkv","previousPath":"/tv/show/b.mkv","previousRelativePath":"b.mkv","quality":null}
        ])
    );

    // A movie command bridges the same way, and a huge path set is cut to fit the 16 KiB event
    // cap instead of aborting the statement that settles the command.
    let mcmd = "00000000-0000-4000-8000-0000000000c2";
    h.sql(&format!(
        "INSERT INTO movie_metadata(id,tmdb_id,title,year)VALUES(1,300,'Film',2001);INSERT INTO movies(id,metadata_id,path)VALUES(1,1,'/movies/film');\
         INSERT INTO rename_commands(id,name,media_type,status,attempts,next_attempt_at,created_at) VALUES('{mcmd}','rename_movie','movies','queued',0,0,1);\
         UPDATE rename_commands SET status='running',attempts=1,started_at=1 WHERE id='{mcmd}';"
    ))
    .await;
    let long = "x".repeat(900);
    for n in 0..40u32 {
        h.sql(&format!(
            "INSERT INTO rename_events(id,kind,media_type,series_id,movie_id,command_id,old_path,new_path) VALUES('00000000-0000-4000-8000-0000000002{n:02}','file','movies',NULL,1,'{mcmd}','/movies/film/{long}{n}.mkv','/movies/film/{n}.mkv');"
        ))
        .await;
    }
    h.sql(&format!(
        "UPDATE rename_commands SET status='succeeded',completed_at=2,items_renamed=40 WHERE id='{mcmd}';"
    ))
    .await;
    let (kept, bytes) = (
        h.count("SELECT json_array_length(json_extract(payload_json,'$.paths')) FROM notification_events WHERE kind='rename' AND scope='movies'").await,
        h.count("SELECT length(CAST(payload_json AS BLOB)) FROM notification_events WHERE kind='rename' AND scope='movies'").await,
    );
    assert!((1..40).contains(&kept), "kept {kept} of 40");
    assert!(bytes <= 16384, "{bytes}");
}

/// Secret webhook URLs get the URL and host policy when they are written, not as a permanent
/// failure on the first delivery.
#[tokio::test]
async fn secret_webhook_urls_are_validated_on_save() {
    let h = harness().await;
    for bad in [
        "not a url",
        "http://169.254.169.254/latest",
        "ftp://example.com/x",
    ] {
        let (code, body) = h
            .call(
                "POST",
                "/api/v1/notifications",
                input(
                    "Discord",
                    "discord",
                    json!({}),
                    json!({"webhook_url":bad}),
                    tv_only(json!({"on_grab":true})),
                ),
            )
            .await;
        assert_eq!(code, 400, "{bad}: {body}");
        assert!(
            !body.to_string().contains(bad),
            "the secret is not echoed: {body}"
        );
    }
    let (code, body) = h
        .call(
            "POST",
            "/api/v1/notifications",
            input(
                "Slack",
                "slack",
                json!({}),
                json!({"webhook_url":"https://hooks.slack.com/services/T/B/x"}),
                tv_only(json!({"on_grab":true})),
            ),
        )
        .await;
    assert_eq!(code, 201, "{body}");
}

/// `/testall` runs notifications concurrently, so three 2 s targets finish well inside the time a
/// sequential run would need.
#[tokio::test]
async fn test_all_runs_notifications_concurrently() {
    let h = harness().await;
    let base = h.fake_base.clone();
    for name in ["One", "Two", "Three"] {
        let (code, n) = h
            .call(
                "POST",
                "/api/v1/notifications",
                input(
                    name,
                    "webhook",
                    json!({"url":format!("{base}/slow/{name}")}),
                    json!({}),
                    tv_only(json!({"on_grab":true})),
                ),
            )
            .await;
        assert_eq!(code, 201, "{n}");
    }
    let started = std::time::Instant::now();
    let (code, result) = h
        .call("POST", "/api/v1/notifications/testall", json!({}))
        .await;
    let elapsed = started.elapsed();
    assert_eq!(code, 200, "{result}");
    let items = result["items"].as_array().unwrap();
    assert_eq!(items.len(), 3);
    for item in items {
        assert_eq!(item["results"][0]["status"], "delivered", "{item}");
    }
    // Sequential would take at least 6 s; concurrent takes about 2 s.
    assert!(elapsed < std::time::Duration::from_secs(5), "{elapsed:?}");
}

#[tokio::test]
async fn system_notification_scope_survives_restart_filter_edits_and_retry() {
    use std::os::unix::fs::PermissionsExt;
    let h = harness().await;
    let out = h._dir.join("system-env.txt");
    let script = h._dir.join("system-hook.sh");
    std::fs::write(&script, format!("#!/bin/sh\nenv > {}\n", out.display())).unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    for (name, implementation, settings, secrets, tv) in [
        (
            "Webhook",
            "webhook",
            json!({"url":format!("{}/fail", h.fake_base)}),
            json!({}),
            json!({}),
        ),
        (
            "Notifiarr",
            "notifiarr",
            json!({}),
            json!({"api_key":"nk"}),
            json!({"on_health_issue":true,"include_health_warnings":false}),
        ),
        (
            "Script",
            "custom_script",
            json!({"path":script.to_str().unwrap()}),
            json!({}),
            json!({}),
        ),
    ] {
        let (code, body) = h
            .call(
                "POST",
                "/api/v1/notifications",
                input(
                    name,
                    implementation,
                    settings,
                    secrets,
                    both(
                        tv,
                        json!({"on_health_issue":true,"include_health_warnings":true}),
                    ),
                ),
            )
            .await;
        assert_eq!(code, 201, "{body}");
    }
    h.sql("INSERT INTO notification_events(kind,scope,payload_json,created_at) VALUES('health_issue','system','{\"severity\":2,\"message\":\"Warning\"}',100);").await;
    assert_eq!(h.dispatcher.fan_out().await.unwrap(), 3);
    assert_eq!(
        h.count("SELECT count(*) FROM notification_deliveries WHERE media_type='movies'")
            .await,
        3
    );
    // Editing filters after fan-out must not change the durable choice on delivery or retry.
    h.sql("UPDATE notification_scopes SET on_health_issue=(media_type='tv'),include_health_warnings=(media_type='tv');").await;
    let restarted = Dispatcher::new_with_script_allowlist(
        h.db.clone(),
        Some(Arc::new(CredentialKey::from_hex(KEY_HEX).unwrap())),
        Transport::new().unwrap().with_origin_map(
            FIXED_ORIGINS
                .iter()
                .map(|o| ((*o).to_owned(), h.fake_base.clone()))
                .collect(),
        ),
        vec![script.to_string_lossy().into_owned()],
    );
    assert_eq!(restarted.deliver_due().await.unwrap(), 3);
    let seen = h.seen();
    assert_eq!(seen.len(), 2);
    assert!(seen.iter().all(|c| c.json()["mediaType"] == "movies"));
    assert!(
        seen.iter()
            .any(|c| c.target == "/api/v1/notification/radarr")
    );
    let env = std::fs::read_to_string(out).unwrap();
    assert!(env.contains("radarr_eventtype=HealthIssue"), "{env}");
    assert!(!env.contains("sonarr_"), "{env}");
    *h.fake.fail_status.lock().unwrap() = 200;
    h.sql("UPDATE notification_deliveries SET next_attempt_at=0 WHERE state='pending';")
        .await;
    h.clear();
    assert_eq!(restarted.deliver_due().await.unwrap(), 1);
    assert_eq!(h.seen()[0].json()["mediaType"], "movies");
    assert_eq!(
        h.count("SELECT count(*) FROM notification_deliveries WHERE state='delivered'")
            .await,
        3
    );
}

/// A worker over the harness database with its own script allowlist, as another process (or the
/// same process after a restart) would run it.
fn worker(h: &Harness, script_allowlist: Vec<String>) -> Dispatcher {
    Dispatcher::new_with_script_allowlist(
        h.db.clone(),
        Some(Arc::new(CredentialKey::from_hex(KEY_HEX).unwrap())),
        Transport::new().unwrap().with_origin_map(
            FIXED_ORIGINS
                .iter()
                .map(|o| ((*o).to_owned(), h.fake_base.clone()))
                .collect(),
        ),
        script_allowlist,
    )
}

/// An executable that appends the TV series id of each run to `runs`, so duplicate or missing
/// executions are visible. Not on the harness allowlist.
fn counting_script(h: &Harness, name: &str) -> (std::path::PathBuf, std::path::PathBuf) {
    use std::os::unix::fs::PermissionsExt;
    let script = h._dir.join(name);
    let runs = h._dir.join(format!("{name}.runs"));
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\necho \"$sonarr_series_id\" >> \"{}\"\n",
            runs.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    (script, runs)
}

fn runs(path: &std::path::Path) -> Vec<String> {
    let mut lines: Vec<String> = std::fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .map(str::to_owned)
        .collect();
    lines.sort();
    lines
}

async fn create_script_notification(h: &Harness, name: &str, script: &std::path::Path) {
    let (code, n) = h
        .call(
            "POST",
            "/api/v1/notifications",
            input(
                name,
                "custom_script",
                json!({"path":script.to_str().unwrap()}),
                json!({}),
                tv_only(json!({"on_series_add":true})),
            ),
        )
        .await;
    // An operator can provision another worker later, but this worker must warn on save.
    assert_eq!(n["script_warning"], "script_not_allowed");
    assert_eq!(code, 201, "{n}");
}

#[tokio::test]
async fn script_readiness_rechecks_listed_paths_without_executing() {
    use std::os::unix::fs::PermissionsExt;
    let h = harness().await;
    let path = h._dir.join("hook.sh");
    let input = input(
        "Check",
        "custom_script",
        json!({"path":path}),
        json!({}),
        tv_only(json!({"on_series_add":true})),
    );
    let (code, n) = h.call("POST", "/api/v1/notifications", input).await;
    assert_eq!(code, 201, "{n}");
    assert_eq!(n["script_warning"], "script_unavailable");
    let url = format!("/api/v1/notifications/{}", n["id"].as_str().unwrap());
    std::fs::create_dir(&path).unwrap();
    assert_eq!(
        h.call("GET", &url, Value::Null).await.1["script_warning"],
        "script_unavailable"
    );
    std::fs::remove_dir(&path).unwrap();
    std::fs::write(&path, "#!/bin/sh\ntouch invoked").unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    assert_eq!(
        h.call("GET", &url, Value::Null).await.1["script_warning"],
        "script_unavailable"
    );
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
    let (code, ready) = h.call("GET", &url, Value::Null).await;
    assert_eq!(code, 200);
    assert_eq!(ready["script_warning"], Value::Null);
    assert!(!h._dir.join("invoked").exists());
}

#[tokio::test]
async fn unlisted_script_deliveries_are_held_without_blocking_and_run_once_after_restart() {
    let h = harness().await;
    let (script, runs_file) = counting_script(&h, "held.sh");
    create_script_notification(&h, "Held Script", &script).await;
    // More held deliveries than one claim batch (16), so a held row that stayed claimable would
    // fill the batch ahead of the webhook delivery below.
    let series: Vec<String> = (1..=17)
        .map(|id| format!("({id},'S{id}','/tv/s{id}')"))
        .collect();
    h.sql(&format!(
        "INSERT INTO series(id,title,path)VALUES{};",
        series.join(",")
    ))
    .await;
    // `Dispatcher::new` is the fail-closed default, independent of the process environment.
    let refusing = Dispatcher::new(
        h.db.clone(),
        Some(Arc::new(CredentialKey::from_hex(KEY_HEX).unwrap())),
        Transport::new().unwrap(),
    );
    assert_eq!(refusing.fan_out().await.unwrap(), 17);
    assert_eq!(refusing.deliver_due().await.unwrap(), 16);
    assert_eq!(refusing.deliver_due().await.unwrap(), 1);
    let held = "SELECT count(*) FROM notification_deliveries WHERE state='pending' AND attempts=0 AND last_error='script_not_allowed' AND lease_until=0 AND lease_owner IS NULL AND completed_at IS NULL";
    assert_eq!(h.count(held).await, 17, "held, no attempt spent");
    assert!(runs(&runs_file).is_empty(), "an unlisted script never runs");
    // The row counts the entire backlog independently of the recent deliveries page.
    let (_, list) = h.call("GET", "/api/v1/notifications", Value::Null).await;
    let row = &list["items"][0];
    assert_eq!(row["held_count"], 17);
    assert!(row["oldest_held_at"].as_i64().unwrap() > 0);
    assert_eq!(row["script_warning"], "script_not_allowed");
    // Held rows are skipped, not re-claimed every poll.
    for _ in 0..3 {
        assert_eq!(refusing.deliver_due().await.unwrap(), 0);
    }
    assert_eq!(h.count(held).await, 17);

    // Other deliveries still get through in the next single batch.
    let base = h.fake_base.clone();
    let (code, n) = h
        .call(
            "POST",
            "/api/v1/notifications",
            input(
                "Hook",
                "webhook",
                json!({"url":format!("{base}/held-neighbour")}),
                json!({}),
                tv_only(json!({"on_series_add":true})),
            ),
        )
        .await;
    assert_eq!(code, 201, "{n}");
    h.sql("INSERT INTO series(id,title,path)VALUES(18,'S18','/tv/s18');")
        .await;
    let refusing = worker(&h, Vec::new());
    assert_eq!(refusing.fan_out().await.unwrap(), 2);
    assert_eq!(refusing.deliver_due().await.unwrap(), 2);
    assert_eq!(
        h.seen()
            .iter()
            .filter(|c| c.target == "/held-neighbour")
            .count(),
        1
    );
    assert_eq!(h.count(held).await, 18);
    assert_eq!(
        h.count("SELECT count(*) FROM notification_deliveries WHERE state='failed'")
            .await,
        0
    );

    // Restarted with the path listed: every held delivery runs exactly once.
    let restarted = worker(&h, vec![script.to_string_lossy().into_owned()]);
    assert_eq!(restarted.deliver_due().await.unwrap(), 16);
    assert_eq!(restarted.deliver_due().await.unwrap(), 2);
    assert_eq!(restarted.deliver_due().await.unwrap(), 0);
    let mut expected: Vec<String> = (1..=18).map(|id| id.to_string()).collect();
    expected.sort();
    assert_eq!(runs(&runs_file), expected);
    assert_eq!(
        h.count("SELECT count(*) FROM notification_deliveries d JOIN notifications n ON n.id=d.notification_id WHERE n.implementation='custom_script' AND d.state='delivered' AND d.attempts=1 AND d.last_error IS NULL")
            .await,
        18
    );
}

#[tokio::test]
async fn a_worker_without_the_path_never_fails_a_delivery_another_worker_can_run() {
    let h = harness().await;
    let (script, runs_file) = counting_script(&h, "shared.sh");
    create_script_notification(&h, "Shared Script", &script).await;
    let refusing = worker(&h, Vec::new());
    let allowed = worker(&h, vec![script.to_string_lossy().into_owned()]);

    // Deterministic order: the process without the path claims first and holds it.
    h.sql("INSERT INTO series(id,title,path)VALUES(1,'S1','/tv/s1');")
        .await;
    assert_eq!(refusing.fan_out().await.unwrap(), 1);
    assert_eq!(refusing.deliver_due().await.unwrap(), 1);
    assert_eq!(
        h.count("SELECT count(*) FROM notification_deliveries WHERE state='pending' AND attempts=0 AND last_error='script_not_allowed'")
            .await,
        1
    );
    assert_eq!(allowed.deliver_due().await.unwrap(), 1);
    assert_eq!(refusing.deliver_due().await.unwrap(), 0);
    assert_eq!(runs(&runs_file), vec!["1"]);

    // Both workers polling at once: whichever claims first, the delivery ends delivered once.
    h.sql("INSERT INTO series(id,title,path)VALUES(2,'S2','/tv/s2');")
        .await;
    assert_eq!(allowed.fan_out().await.unwrap(), 1);
    for _ in 0..3 {
        let (a, b) = tokio::join!(refusing.deliver_due(), allowed.deliver_due());
        a.unwrap();
        b.unwrap();
    }
    assert_eq!(runs(&runs_file), vec!["1", "2"]);
    assert_eq!(
        h.count("SELECT count(*) FROM notification_deliveries WHERE state='delivered' AND attempts=1 AND last_error IS NULL")
            .await,
        2
    );
    assert_eq!(
        h.count("SELECT count(*) FROM notification_deliveries WHERE state!='delivered'")
            .await,
        0,
        "no delivery was failed by the worker without the path"
    );
}

#[tokio::test]
async fn unlisted_script_test_is_refused_without_waiting_for_busy_script_slots() {
    use std::os::unix::fs::PermissionsExt;
    let h = harness().await;
    // slow.sh is on the harness allowlist; a both-domain test runs it twice, filling both slots.
    let slow = h._dir.join("slow.sh");
    let started = h._dir.join("slow-started");
    std::fs::write(
        &slow,
        format!("#!/bin/sh\necho x >> \"{}\"\nsleep 6\n", started.display()),
    )
    .unwrap();
    std::fs::set_permissions(&slow, std::fs::Permissions::from_mode(0o755)).unwrap();
    let busy = {
        let draft = input(
            "Slow",
            "custom_script",
            json!({"path":slow.to_str().unwrap()}),
            json!({}),
            both(json!({}), json!({})),
        );
        let api_base = h.api_base.clone();
        tokio::spawn(async move {
            reqwest::Client::builder()
                .no_proxy()
                .build()
                .unwrap()
                .post(format!("{api_base}/api/v1/notifications/test"))
                .header("content-type", "application/json")
                .body(json!({"draft":draft}).to_string())
                .send()
                .await
                .unwrap()
                .status()
        })
    };
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while runs(&started).len() < 2 {
        assert!(
            std::time::Instant::now() < deadline,
            "slow scripts did not start"
        );
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    let (unlisted, _) = counting_script(&h, "unlisted.sh");
    let draft = input(
        "Unlisted",
        "custom_script",
        json!({"path":unlisted.to_str().unwrap()}),
        json!({}),
        tv_only(json!({})),
    );
    let begun = std::time::Instant::now();
    let (code, result) = h
        .call("POST", "/api/v1/notifications/test", json!({"draft":draft}))
        .await;
    let elapsed = begun.elapsed();
    assert_eq!(code, 200, "{result}");
    assert_eq!(result["results"][0]["error"], "script_not_allowed");
    assert!(
        elapsed < std::time::Duration::from_secs(3),
        "refused while both slots were busy, not queued behind them: {elapsed:?}"
    );
    assert!(!busy.is_finished(), "the slow scripts were still running");
    assert_eq!(busy.await.unwrap(), 200);
}

#[tokio::test]
async fn synology_indexer_refuses_custom_commands_and_holds_unlisted_work() {
    let h = harness().await;
    let draft = input(
        "Local index",
        "synology_indexer",
        json!({}),
        json!({}),
        both(
            json!({"on_series_add":true,"on_series_delete":true}),
            json!({"on_import":true}),
        ),
    );
    for setting in ["path", "arguments"] {
        let mut unsafe_draft = draft.clone();
        unsafe_draft["settings"][setting] = json!("/tmp/other");
        assert_eq!(
            h.call("POST", "/api/v1/notifications", unsafe_draft)
                .await
                .0,
            400
        );
    }
    let (code, result) = h
        .call("POST", "/api/v1/notifications/test", json!({"draft":draft}))
        .await;
    assert_eq!(code, 200, "{result}");
    let results = result["results"].as_array().unwrap();
    assert_eq!(results.len(), 2);
    for result in results {
        assert_eq!(
            result["error"],
            if cfg!(target_os = "linux") {
                "script_not_allowed"
            } else {
                "unsupported_platform"
            }
        );
    }
    let (code, created) = h.call("POST", "/api/v1/notifications", draft).await;
    assert_eq!(code, 201, "{created}");
    assert_eq!(created["settings"], json!({"update_library":true}));
    h.sql(r#"INSERT INTO notification_events(kind,scope,subject_id,payload_json,tag_ids_json,created_at)
        VALUES('delete','tv',90,'{"title":"Removed","path":"/tv/Removed","deleted_files":1}','[]',1);"#).await;
    h.sql("INSERT INTO series(id,title,path)VALUES(91,'Index','/tv/Index');")
        .await;
    h.pump().await;
    if cfg!(target_os = "linux") {
        assert_eq!(h.count("SELECT count(*) FROM notification_deliveries d JOIN notification_events e ON e.sequence=d.event_sequence WHERE e.kind='delete' AND d.state='pending' AND d.attempts=0 AND d.last_error='script_not_allowed' AND d.lease_until=0 AND d.lease_owner IS NULL").await,1);
        assert_eq!(
            h.count("SELECT count(*) FROM notification_deliveries WHERE state='pending'")
                .await,
            2
        );
        assert_eq!(h.dispatcher.deliver_due().await.unwrap(), 0);
    }
    assert!(h.seen().is_empty());
}

// Synology index updates are not commutative either (`-D` then `-a` on one folder differs from
// the reverse), so one notification's deliveries in a domain go out in event order, as Trakt's.
#[tokio::test]
async fn synology_deliveries_keep_event_order_within_a_domain() {
    use events::{EventKind as K, Scope};
    use hrrdarr::api::MediaDomain;
    let h = harness().await;
    let mut triggers = json!({});
    for key in trigger_keys("movies", "delete") {
        triggers[*key] = json!(true);
    }
    let (code, saved) = h
        .call(
            "POST",
            "/api/v1/notifications",
            input(
                "Local index",
                "synology_indexer",
                json!({}),
                json!({}),
                json!({"movies":{"triggers":triggers}}),
            ),
        )
        .await;
    assert_eq!(code, 201, "{saved}");
    let c = h.db.connect().await.unwrap();
    // A removal that deleted the folder's files, then a later event for the same domain.
    let mut gone = deleted_owner(MediaDomain::Movies);
    gone["deleted_files"] = json!(1);
    for payload in [gone, deleted_owner(MediaDomain::Movies)] {
        events::emit(
            &c,
            K::Delete,
            Scope::Domain(MediaDomain::Movies),
            Some(7),
            &payload,
        )
        .await
        .unwrap()
        .expect("the trigger is enabled");
    }
    h.dispatcher.fan_out().await.unwrap();
    let pending = || h.count("SELECT count(*) FROM notification_deliveries WHERE state='pending'");
    assert_eq!(pending().await, 2);
    // The earlier delivery is backing off after a failed attempt; the later one is due.
    h.sql("UPDATE notification_deliveries SET attempts=1,next_attempt_at=4102444800,last_error='script_failed' WHERE id=(SELECT min(id) FROM notification_deliveries)")
        .await;
    let indexer = worker(&h, vec!["/usr/syno/bin/synoindex".into()]);
    assert_eq!(
        indexer.deliver_due().await.unwrap(),
        0,
        "the later delivery waits for the earlier one"
    );
    assert_eq!(
        h.count("SELECT attempts FROM notification_deliveries WHERE id=(SELECT max(id) FROM notification_deliveries)")
            .await,
        0
    );
    // Once the earlier one settles (here it fails permanently), the later one goes.
    h.sql("UPDATE notification_deliveries SET state='failed',completed_at=1 WHERE id=(SELECT min(id) FROM notification_deliveries)")
        .await;
    assert_eq!(indexer.deliver_due().await.unwrap(), 1);
    assert_eq!(pending().await, 0);
    assert_eq!(
        h.count("SELECT count(*) FROM notification_deliveries WHERE state='delivered'")
            .await,
        1
    );
}

#[tokio::test]
async fn trakt_account_test_is_read_only_and_movie_receipt_uses_tmdb() {
    let h = harness().await;
    let draft = input(
        "Collection",
        "trakt",
        json!({}),
        json!({"client_id":"fixture-app","access_token":"fixture-user"}),
        both(json!({"on_import":true}), json!({"on_import":true})),
    );
    let (code, result) = h
        .call("POST", "/api/v1/notifications/test", json!({"draft":draft}))
        .await;
    assert_eq!(code, 200, "{result}");
    assert_eq!(h.seen().len(), 2);
    for request in h.seen() {
        assert_eq!(request.method, "GET");
        assert_eq!(request.target, "/users/settings");
    }
    assert!(
        result["results"]
            .as_array()
            .unwrap()
            .iter()
            .all(|v| v["status"] == "delivered")
    );
    h.clear();
    let (code, saved) = h.call("POST", "/api/v1/notifications", draft).await;
    assert_eq!(code, 201, "{saved}");
    assert!(!saved.to_string().contains("fixture-"));
    h.sql("INSERT INTO movie_metadata(id,tmdb_id,title,year)VALUES(1,201,'Film',2000);INSERT INTO movies(id,metadata_id,path)VALUES(1,1,'/movies/film');\
           INSERT INTO operations VALUES('op1','movie',NULL,1,'/downloads/film.mkv','copy','/movies/film/film.mkv','preview','');\
           INSERT INTO import_journal(operation_id,plan_json,phase,stage_json)VALUES('op1','{}','staging','{}');\
           INSERT INTO movie_files(id,movie_id,path)VALUES(1,1,'/movies/film/film.mkv');\
           INSERT INTO import_history(operation_id,media_type,movie_id,movie_file_id,source,destination,size,sha256)VALUES('op1','movie',1,1,'/downloads/film.mkv','/movies/film/film.mkv',1234,'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa');").await;
    h.pump().await;
    h.pump().await;
    let seen = h.seen();
    assert_eq!(seen.len(), 1);
    let request = &seen[0];
    assert_eq!(request.method, "POST");
    assert_eq!(request.target, "/sync/collection");
    assert_eq!(request.headers["authorization"], "Bearer fixture-user");
    assert_eq!(request.headers["trakt-api-key"], "fixture-app");
    assert_eq!(request.headers["trakt-api-version"], "2");
    assert_eq!(request.json(), json!({"movies":[{"ids":{"tmdb":201}}]}));
    assert_eq!(h.count("SELECT count(*) FROM notification_deliveries WHERE state='delivered' AND json_array_length(sent_parts)=1").await,1);
}

#[tokio::test]
async fn twitter_distinguishes_private_and_public_and_tests_without_posting() {
    let h = harness().await;
    let draft = |name: &str, settings: Value, scope: Value| {
        input(
            name,
            "twitter",
            settings,
            json!({"access_token":"fixture-user"}),
            scope,
        )
    };
    let tv = tv_only(json!({"on_series_add":true}));
    for invalid in [
        json!({}),
        json!({"recipient_id":"../1"}),
        json!({"recipient_id":"42","delivery":"public"}),
        json!({"delivery":"public","mention":"user @other"}),
    ] {
        assert_eq!(
            h.call(
                "POST",
                "/api/v1/notifications",
                draft("Invalid", invalid, tv.clone())
            )
            .await
            .0,
            400
        );
    }
    let direct = draft("Private", json!({"recipient_id":"42"}), tv);
    let public = draft(
        "Public",
        json!({"delivery":"public","mention":"viewer"}),
        json!({"movies":{"triggers":{"on_movie_added":true}}}),
    );
    for v in [direct, public] {
        let (code, result) = h
            .call("POST", "/api/v1/notifications/test", json!({"draft":v}))
            .await;
        assert_eq!(code, 200, "{result}");
        assert_eq!(result["results"][0]["status"], "delivered", "{result}");
        let (code, saved) = h.call("POST", "/api/v1/notifications", v).await;
        assert_eq!(code, 201, "{saved}");
        assert!(!saved.to_string().contains("fixture-user"));
    }
    for request in h.seen() {
        assert_eq!(request.method, "GET");
        assert_eq!(request.target, "/2/users/me");
    }
    h.clear();
    h.sql(
        "INSERT INTO series(id,title,year,path)VALUES(1,'Cartoon',2020,'/tv/private');
           INSERT INTO movie_metadata(id,tmdb_id,title,year)VALUES(1,500,'Film @other',2001);
           INSERT INTO movies(id,metadata_id,path)VALUES(1,1,'/movies/private');",
    )
    .await;
    h.pump().await;
    let seen = h.seen();
    assert_eq!(seen.len(), 2);
    for request in &seen {
        assert_eq!(request.method, "POST");
        assert_eq!(request.headers["authorization"], "Bearer fixture-user");
        assert!(!request.body.contains("private"));
    }
    let dm = seen
        .iter()
        .find(|r| r.target == "/2/dm_conversations/with/42/messages")
        .unwrap();
    assert_eq!(dm.json()["text"], "Series Added - Cartoon");
    let post = seen.iter().find(|r| r.target == "/2/tweets").unwrap();
    assert_eq!(post.json()["text"], "@viewer Movie Added - Film  other");
    assert_eq!(
        h.count("SELECT count(*) FROM notification_deliveries WHERE state='delivered'")
            .await,
        2
    );
}

#[tokio::test]
async fn email_refuses_cleartext_and_binds_saved_password_to_relay() {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    let h = harness().await;
    let relay = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = relay.local_addr().unwrap().port();
    let task = tokio::spawn(async move {
        let (stream, _) = relay.accept().await.unwrap();
        let mut client = BufReader::new(stream);
        client.write_all(b"220 fixture ESMTP\r\n").await.unwrap();
        let mut line = String::new();
        client.read_line(&mut line).await.unwrap();
        assert!(line.starts_with("EHLO "));
        // Even an explicit AUTH offer must not allow sending a password or
        // envelope when the relay omits the requested STARTTLS capability.
        client
            .write_all(b"250-fixture\r\n250 AUTH PLAIN LOGIN\r\n")
            .await
            .unwrap();
        line.clear();
        if client.read_line(&mut line).await.unwrap() != 0 {
            assert_eq!(line.trim(), "QUIT");
            let _ = client.write_all(b"221 bye\r\n").await;
        }
    });
    let mut draft = input(
        "Relay",
        "email",
        json!({"server":"127.0.0.1","port":port,"username":"account","from":"sender@example.com","to":"recipient@example.com"}),
        json!({"password":"fixture-password"}),
        tv_only(json!({"on_import":true})),
    );
    for (setting, bad) in [
        ("server", "169.254.169.254"),
        ("encryption", "none"),
        ("to", "bad"),
        ("bcc", "recipient@example.com"),
    ] {
        let mut invalid = draft.clone();
        invalid["settings"][setting] = json!(bad);
        assert_eq!(
            h.call("POST", "/api/v1/notifications", invalid).await.0,
            400
        );
    }
    let mut invalid = draft.clone();
    invalid["settings"]["cc"] = json!("hrr-test");
    let (code, refused) = h.call("POST", "/api/v1/notifications", invalid).await;
    assert_eq!(code, 400, "{refused}");
    assert_eq!(
        refused["error"]["message"],
        "Cc: \"hrr-test\" is not an email address"
    );
    draft["settings"]["from"] = json!("hrrdarr <sender@example.com>");
    let (code, result) = h
        .call("POST", "/api/v1/notifications/test", json!({"draft":draft}))
        .await;
    assert_eq!(code, 200, "{result}");
    assert_eq!(result["results"][0]["status"], "failed");
    assert!(!result.to_string().contains("fixture-password"));
    tokio::time::timeout(std::time::Duration::from_secs(5), task)
        .await
        .unwrap()
        .unwrap();
    let (code, saved) = h.call("POST", "/api/v1/notifications", draft.clone()).await;
    assert_eq!(code, 201, "{saved}");
    assert!(!saved.to_string().contains("fixture-password"));
    assert_eq!(saved["settings"]["encryption"], "starttls");
    draft["secrets"] = json!({});
    draft["revision"] = saved["revision"].clone();
    draft["settings"]["server"] = json!("other.invalid");
    let id = saved["id"].as_str().unwrap();
    assert_eq!(
        h.call(
            "POST",
            "/api/v1/notifications/test",
            json!({"draft":draft,"existing_id":id})
        )
        .await
        .0,
        400
    );
    assert_eq!(
        h.call("PUT", &format!("/api/v1/notifications/{id}"), draft)
            .await
            .0,
        400
    );
}

#[tokio::test]
async fn media_server_tests_never_scan_and_validate_kodi_receipts() {
    let h = harness().await;
    let base = h.fake_base.clone();
    for (implementation, settings, secrets, path) in [
        (
            "kodi",
            json!({"url":base,"notify":false,"clean_library":true}),
            json!({}),
            "/jsonrpc",
        ),
        (
            "media_browser",
            json!({"url":base}),
            json!({"api_key":"test-only"}),
            "/System/Info",
        ),
        (
            "plex",
            json!({"url":base}),
            json!({"auth_token":"test-only"}),
            "/library/sections",
        ),
    ] {
        h.clear();
        let draft = input(
            "Check",
            implementation,
            settings,
            secrets,
            both(json!({}), json!({})),
        );
        let (code, result) = h
            .call("POST", "/api/v1/notifications/test", json!({"draft":draft}))
            .await;
        assert_eq!(code, 200, "{result}");
        let results = result["results"].as_array().unwrap();
        assert_eq!(results.len(), 2);
        assert!(
            results.iter().all(|row| row["status"] == "delivered"),
            "{result}"
        );
        let seen = h.seen();
        assert_eq!(seen.len(), 2);
        for request in seen {
            assert_eq!(request.target, path);
            if implementation == "kodi" {
                assert_eq!(request.json()["method"], "JSONRPC.Ping");
            } else {
                assert_eq!(request.method, "GET");
            }
        }
    }
    for suffix in ["rpc-error", "wrong-id"] {
        let draft = input(
            "Check",
            "kodi",
            json!({"url":format!("{base}/{suffix}")}),
            json!({}),
            tv_only(json!({})),
        );
        let (_, result) = h
            .call("POST", "/api/v1/notifications/test", json!({"draft":draft}))
            .await;
        assert_eq!(result["results"][0]["error"], "invalid_receipt");
        assert!(!result.to_string().contains("private-sentinel"));
    }
}

/// #293: a refusal inside an HTTP success is a failed delivery, not a delivered one.
#[tokio::test]
async fn push_services_that_refuse_with_a_success_status_fail() {
    let h = harness().await;
    for (implementation, secret) in [("join", "api_key"), ("pushsafer", "private_key")] {
        for (key, expected) in [
            ("bad-key", json!("authentication")),
            ("no-device", json!("rejected")),
            ("good-key", Value::Null),
        ] {
            let draft = input(
                "Check",
                implementation,
                json!({}),
                json!({ secret: key }),
                json!({"movies":{}}),
            );
            let (code, result) = h
                .call("POST", "/api/v1/notifications/test", json!({"draft":draft}))
                .await;
            assert_eq!(code, 200, "{result}");
            let row = &result["results"][0];
            assert_eq!(row["error"], expected, "{implementation} {key}: {result}");
            assert_eq!(row["status"] == "delivered", expected.is_null(), "{result}");
            assert!(!result.to_string().contains("private-sentinel"));
        }
    }
}

#[tokio::test]
async fn kodi_playback_preserves_gui_and_gates_scan_and_clean() {
    for always in [false, true] {
        let h = harness().await;
        let draft = input(
            "kodi",
            "kodi",
            json!({"url":format!("{}/playing",h.fake_base),"always_update":always,"clean_library":true}),
            json!({}),
            both(json!({"on_series_add":true}), json!({})),
        );
        assert_eq!(h.call("POST", "/api/v1/notifications", draft).await.0, 201);
        h.sql("INSERT INTO series(id,title,path) VALUES(7,'Catalog','/tv/series');")
            .await;
        h.pump().await;
        let methods: Vec<_> = h
            .seen()
            .iter()
            .map(|r| r.json()["method"].clone())
            .collect();
        let expected = if always {
            json!([
                "GUI.ShowNotification",
                "VideoLibrary.Scan",
                "VideoLibrary.Clean"
            ])
        } else {
            json!(["Player.GetActivePlayers", "GUI.ShowNotification"])
        };
        assert_eq!(json!(methods), expected);
    }
}

#[tokio::test]
async fn media_server_delivery_scopes_series_add_and_movie_import() {
    let h = harness().await;
    let base = h.fake_base.clone();
    for (implementation, settings, secrets) in [
        (
            "kodi",
            json!({"url":base,"notify":false,"clean_library":true}),
            json!({}),
        ),
        (
            "media_browser",
            json!({"url":base}),
            json!({"api_key":"media-token"}),
        ),
        (
            "plex",
            json!({"url":base}),
            json!({"auth_token":"plex-token"}),
        ),
    ] {
        let draft = input(
            implementation,
            implementation,
            settings,
            secrets,
            both(json!({"on_series_add":true}), json!({"on_import":true})),
        );
        let (code, result) = h.call("POST", "/api/v1/notifications", draft).await;
        assert_eq!(code, 201, "{result}");
    }
    h.sql("INSERT INTO series(id,title,path) VALUES(7,'Catalog','/tv/series');")
        .await;
    h.pump().await;
    let seen = h.seen();
    let methods: Vec<_> = seen
        .iter()
        .filter(|r| r.target == "/jsonrpc")
        .map(|r| r.json()["method"].clone())
        .collect();
    assert_eq!(
        methods,
        vec![
            json!("Player.GetActivePlayers"),
            json!("VideoLibrary.Scan"),
            json!("VideoLibrary.Clean")
        ]
    );
    let change = seen
        .iter()
        .find(|r| r.target == "/Library/Media/Updated")
        .unwrap();
    assert_eq!(change.headers["x-emby-token"], "media-token");
    assert_eq!(
        change.headers["authorization"],
        "MediaBrowser Token=\"media-token\""
    );
    assert_eq!(
        change.json()["Updates"],
        json!([{"Path":"/tv/series","UpdateType":"Created"}])
    );
    let refresh: Vec<_> = seen
        .iter()
        .filter(|r| r.target.contains("/refresh"))
        .collect();
    assert_eq!(refresh.len(), 1);
    assert_eq!(
        refresh[0].target,
        "/library/sections/1/refresh?path=%2Ftv%2Fseries"
    );
    h.clear();
    h.sql("INSERT INTO movie_metadata(id,tmdb_id,title,year) VALUES(7,207,'Film',2025);
           INSERT INTO movies(id,metadata_id,path)VALUES(7,7,'/movies/film');
           INSERT INTO operations VALUES('media-job','movie',NULL,7,'/incoming/film.mkv','copy','/movies/film/film.mkv','preview','');
           INSERT INTO import_journal(operation_id,plan_json,phase,stage_json)VALUES('media-job','{}','staging','{}');
           INSERT INTO movie_files(id,movie_id,path)VALUES(7,7,'/movies/film/film.mkv');
           INSERT INTO import_history(operation_id,media_type,movie_id,movie_file_id,source,destination,size,sha256)VALUES('media-job','movie',7,7,'/incoming/film.mkv','/movies/film/film.mkv',12,'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa');").await;
    h.pump().await;
    let seen = h.seen();
    let rpc: Vec<_> = seen.iter().filter(|r| r.target == "/jsonrpc").collect();
    assert_eq!(rpc.len(), 3);
    assert_eq!(rpc[1].json()["method"], "VideoLibrary.GetMovies");
    assert_eq!(rpc[2].json()["method"], "VideoLibrary.Scan");
    assert_eq!(rpc[2].json()["params"]["directory"], "/mapped/Film/");
    let change = seen
        .iter()
        .find(|r| r.target == "/Library/Media/Updated")
        .unwrap();
    assert_eq!(
        change.json()["Updates"],
        json!([{"Path":"/movies/film/film.mkv","UpdateType":"Created"}])
    );
    let refresh: Vec<_> = seen
        .iter()
        .filter(|r| r.target.contains("/refresh"))
        .collect();
    assert_eq!(refresh.len(), 1);
    assert_eq!(
        refresh[0].target,
        "/library/sections/2/refresh?path=%2Fmovies%2Ffilm"
    );
    assert_eq!(
        h.count("SELECT count(*) FROM notification_deliveries WHERE state='delivered'")
            .await,
        6
    );
}

#[tokio::test]
async fn media_server_plex_retry_skips_the_acknowledged_section() {
    let h = harness().await;
    let cfg = input(
        "Plex",
        "plex",
        json!({"url":h.fake_base}),
        json!({"auth_token":"retry-fixture"}),
        tv_only(json!({"on_series_add":true})),
    );
    let (status, saved) = h.call("POST", "/api/v1/notifications", cfg).await;
    assert_eq!(status, 201, "{saved}");
    h.sql("INSERT INTO series(id,title,path) VALUES(1,'Show','/tv/show');")
        .await;
    h.pump().await;
    assert_eq!(h.count("SELECT state='pending' AND json_array_length(sent_parts)=1 FROM notification_deliveries").await,1);
    *h.fake.fail_status.lock().unwrap() = 200;
    h.sql("UPDATE notification_deliveries SET next_attempt_at=0")
        .await;
    h.pump().await;
    assert_eq!(h.count("SELECT state='delivered' AND json_array_length(sent_parts)=2 FROM notification_deliveries").await,1);
    let seen = h.seen();
    assert_eq!(
        seen.iter()
            .filter(|r| r.target.starts_with("/library/sections/1/refresh"))
            .count(),
        1
    );
    assert_eq!(
        seen.iter()
            .filter(|r| r.target.starts_with("/library/sections/4/refresh"))
            .count(),
        2
    );
}

/// Trigger keys per matrix event, per domain. Modifiers ride with the event they refine.
fn trigger_keys(domain: &str, event: &str) -> &'static [&'static str] {
    match (domain, event) {
        (_, "grab") => &["on_grab"],
        (_, "import") => &["on_import", "on_upgrade"],
        ("tv", "import_complete") => &["on_import_complete"],
        (_, "rename") => &["on_rename"],
        ("tv", "add") => &["on_series_add"],
        ("tv", "delete") => &["on_series_delete"],
        ("tv", "file_delete") => &["on_episode_file_delete"],
        ("movies", "add") => &["on_movie_added"],
        ("movies", "delete") => &["on_movie_delete"],
        ("movies", "file_delete") => &["on_movie_file_delete"],
        (_, "health_issue") => &["on_health_issue", "include_health_warnings"],
        (_, "health_restored") => &["on_health_restored"],
        (_, "application_update") => &["on_application_update"],
        (_, "manual_interaction") => &["on_manual_interaction_required"],
        other => panic!("no trigger for {other:?}"),
    }
}

/// Delivers in bounded batches until nothing is due.
async fn drain(h: &Harness) {
    for _ in 0..64 {
        h.pump().await;
        if h.count("SELECT count(*) FROM notification_deliveries WHERE state='pending'")
            .await
            == 0
        {
            return;
        }
    }
    panic!("deliveries still pending after 64 rounds");
}

/// #125: every HTTP destination delivers each event its served table lists, in each domain it
/// serves, sending at least one request per event, and records nothing for the rest. A system
/// event reaches one scope per destination, TV first. Domain requests never name the other
/// domain's subject, and message destinations name their own.
#[tokio::test]
async fn every_destination_delivers_exactly_its_events_in_each_domain() {
    use events::{EventKind as K, Scope};
    use hrrdarr::api::MediaDomain;
    let h = harness().await;
    let base = h.fake_base.clone();
    // Seeded before any notification exists, so the add triggers record nothing.
    h.sql("INSERT INTO series(id,title,year,tvdb_id,path)VALUES(7,'Zephyrine',2020,7001,'/tv/Zephyrine');\
           INSERT INTO movie_metadata(id,tmdb_id,title,year)VALUES(7,9007,'Quillmoor',2001);\
           INSERT INTO movies(id,metadata_id,path)VALUES(7,7,'/movies/Quillmoor');")
        .await;
    // (implementation, settings, secrets). Email, scripts, Synology and Trakt need their own
    // transports or fixtures and have dedicated tests.
    let destinations: Vec<(&str, Value, Value)> = vec![
        (
            "webhook",
            json!({"url":format!("{base}/webhook")}),
            json!({}),
        ),
        (
            "discord",
            json!({}),
            json!({"webhook_url":format!("{base}/discord")}),
        ),
        (
            "slack",
            json!({}),
            json!({"webhook_url":format!("{base}/slack")}),
        ),
        (
            "telegram",
            json!({"chat_id":"42"}),
            json!({"bot_token":"123:ABC"}),
        ),
        (
            "ntfy",
            json!({"server_url":base,"topics":"matrix"}),
            json!({}),
        ),
        (
            "gotify",
            json!({"server_url":format!("{base}/gotify/")}),
            json!({"app_token":"gt"}),
        ),
        (
            "pushover",
            json!({}),
            json!({"user_key":"uk","api_token":"at"}),
        ),
        ("pushbullet", json!({}), json!({"api_key":"key"})),
        ("pushsafer", json!({}), json!({"private_key":"psk"})),
        ("simplepush", json!({}), json!({"key":"sk"})),
        ("prowl", json!({}), json!({"api_key":"pk"})),
        (
            "join",
            json!({"device_names":"phone"}),
            json!({"api_key":"jk"}),
        ),
        (
            "pushcut",
            json!({"notification_name":"Alert"}),
            json!({"api_key":"pc"}),
        ),
        (
            "sendgrid",
            json!({"from":"a@example.com","recipients":"b@example.com"}),
            json!({"api_key":"sg"}),
        ),
        (
            "mailgun",
            json!({"sender_domain":"mg.example.com","from":"a@example.com","recipients":"b@example.com"}),
            json!({"api_key":"mgk"}),
        ),
        ("notifiarr", json!({}), json!({"api_key":"nk"})),
        (
            "apprise",
            json!({"server_url":format!("{base}/apprise"),"configuration_key":"cfg"}),
            json!({}),
        ),
        (
            "signal",
            json!({"server_url":format!("{base}/signal"),"sender_number":"+100","receivers":"+200"}),
            json!({}),
        ),
        (
            "twitter",
            json!({"recipient_id":"42"}),
            json!({"access_token":"fixture-user"}),
        ),
        ("kodi", json!({"url":format!("{base}/kodi")}), json!({})),
        (
            "media_browser",
            json!({"url":format!("{base}/emby"),"notify":true,"update_library":true}),
            json!({"api_key":"mb"}),
        ),
        ("plex", json!({"url":base}), json!({"auth_token":"plextok"})),
    ];
    let (code, schema) = h
        .call("GET", "/api/v1/notifications/schema", json!(null))
        .await;
    assert_eq!(code, 200, "{schema}");
    let item = |name: &str| -> Value {
        schema["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["implementation"] == name)
            .unwrap_or_else(|| panic!("{name} is not served"))
            .clone()
    };
    let served = |name: &str, domain: &str| -> Vec<String> {
        let key = if domain == "tv" {
            "tv_events"
        } else {
            "movie_events"
        };
        item(name)[key]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e.as_str().unwrap().to_owned())
            .collect()
    };
    // A trigger the destination does not deliver is refused, not stored.
    let (code, body) = h
        .call(
            "POST",
            "/api/v1/notifications",
            input(
                "X rename",
                "twitter",
                json!({"recipient_id":"42"}),
                json!({"access_token":"fixture-user"}),
                tv_only(json!({"on_rename":true})),
            ),
        )
        .await;
    assert_eq!(code, 400, "{body}");
    assert_eq!(
        body["error"]["code"], "notification_event_unsupported",
        "{body}"
    );

    let c = h.db.connect().await.unwrap();
    let domain_events = |root: &str| {
        let file = format!("{root}/S01E01.mkv");
        vec![
            (
                K::Grab,
                json!({"candidate_id":"c1","release_title":"Matrix.Release"}),
            ),
            (
                K::ManualInteraction,
                json!({"candidate_id":"c1","release_title":"Matrix.Release"}),
            ),
            (
                K::Import,
                json!({"operation_id":"op","path":file,"source_path":"/d/x.mkv","size":5}),
            ),
            (
                K::Rename,
                json!({"paths":[file],"previous_paths":[format!("{root}/old.mkv")]}),
            ),
            (K::Add, json!({})),
            (K::FileDelete, json!({"path":file,"reason":"Manual"})),
            (
                K::Delete,
                deleted_owner(if root.starts_with("/tv") {
                    MediaDomain::Tv
                } else {
                    MediaDomain::Movies
                }),
            ),
        ]
    };
    let system_events = [
        (
            K::HealthIssue,
            json!({"severity":3,"message":"Indexers unavailable","type":"IndexerStatusCheck"}),
        ),
        (
            K::HealthRestored,
            json!({"severity":3,"message":"Indexers available","type":"IndexerStatusCheck"}),
        ),
        (
            K::ApplicationUpdate,
            json!({"message":"Updated","new_version":"2.0.0","previous_version":"1.0.0"}),
        ),
    ];
    let mut covered = 0;
    for (name, settings, secrets) in &destinations {
        let message = item(name)["kind"] != "library_update";
        let (tv, movies) = (served(name, "tv"), served(name, "movies"));
        let mut scope = json!({});
        for (domain, events) in [("tv", &tv), ("movies", &movies)] {
            if events.is_empty() {
                continue;
            }
            let mut triggers = json!({});
            for event in events {
                for key in trigger_keys(domain, event) {
                    triggers[*key] = json!(true);
                }
            }
            scope[domain] = json!({"triggers":triggers});
        }
        let (code, saved) = h
            .call(
                "POST",
                "/api/v1/notifications",
                input(name, name, settings.clone(), secrets.clone(), scope),
            )
            .await;
        assert_eq!(code, 201, "{name}: {saved}");
        let mut expected = std::collections::BTreeSet::new();
        for (domain, label, events, root, own, other) in [
            (
                MediaDomain::Tv,
                "tv",
                &tv,
                "/tv/Zephyrine",
                "Zephyrine",
                "Quillmoor",
            ),
            (
                MediaDomain::Movies,
                "movies",
                &movies,
                "/movies/Quillmoor",
                "Quillmoor",
                "Zephyrine",
            ),
        ] {
            for (kind, payload) in domain_events(root) {
                h.clear();
                let recorded = events::emit(&c, kind, Scope::Domain(domain), Some(7), &payload)
                    .await
                    .unwrap();
                let listed = events.iter().any(|e| e == kind.as_str());
                assert_eq!(
                    recorded.is_some(),
                    listed,
                    "{name} {label} {}",
                    kind.as_str()
                );
                if !listed {
                    continue;
                }
                drain(&h).await;
                let seen = h.seen();
                let at = format!("{name} {label} {}", kind.as_str());
                assert!(!seen.is_empty(), "{at}: delivered without a request");
                let text = |r: &Captured| format!("{}{}", r.target, r.body);
                assert!(
                    seen.iter().all(|r| !text(r).contains(other)),
                    "{at}: {seen:?}"
                );
                if message {
                    assert!(seen.iter().any(|r| text(r).contains(own)), "{at}: {seen:?}");
                }
                expected.insert((label.to_owned(), kind.as_str().to_owned()));
                covered += 1;
            }
        }
        for (kind, payload) in &system_events {
            h.clear();
            let label = if tv.iter().any(|e| e == kind.as_str()) {
                "tv"
            } else if movies.iter().any(|e| e == kind.as_str()) {
                "movies"
            } else {
                assert!(
                    events::emit(&c, *kind, Scope::System, None, payload)
                        .await
                        .unwrap()
                        .is_none(),
                    "{name} {}",
                    kind.as_str()
                );
                continue;
            };
            assert!(
                events::emit(&c, *kind, Scope::System, None, payload)
                    .await
                    .unwrap()
                    .is_some()
            );
            drain(&h).await;
            assert!(
                !h.seen().is_empty(),
                "{name} {}: delivered without a request",
                kind.as_str()
            );
            expected.insert((label.to_owned(), kind.as_str().to_owned()));
            covered += 1;
        }
        let mut rows = c
            .query(
                "SELECT d.media_type,e.kind,d.state,coalesce(d.last_error,'') FROM notification_deliveries d JOIN notification_events e ON e.sequence=d.event_sequence WHERE d.notification_id=?",
                [saved["id"].as_str().unwrap()],
            )
            .await
            .unwrap();
        let mut actual = std::collections::BTreeSet::new();
        while let Some(r) = rows.next().await.unwrap() {
            let key: (String, String) = (r.get(0).unwrap(), r.get(1).unwrap());
            let state: String = r.get(2).unwrap();
            let error: String = r.get(3).unwrap();
            assert_eq!(state, "delivered", "{name} {key:?}: {error}");
            assert!(
                actual.insert(key.clone()),
                "{name}: duplicate delivery {key:?}"
            );
        }
        assert_eq!(actual, expected, "{name}");
        let id = saved["id"].as_str().unwrap();
        let (code, _) = h
            .call(
                "DELETE",
                &format!("/api/v1/notifications/{id}"),
                json!(null),
            )
            .await;
        assert_eq!(code, 204, "{name}");
    }
    // 22 destinations: the full event set less what each one does not deliver.
    assert!(covered > 200, "{covered}");
}

/// A trigger saved before the event table existed (here X on rename) is reported off and
/// never delivered, while the destination's other triggers keep working.
#[tokio::test]
async fn a_saved_trigger_the_destination_drops_is_reported_off_and_never_delivered() {
    use events::{EventKind as K, Scope};
    let h = harness().await;
    h.sql("INSERT INTO series(id,title,path)VALUES(7,'Zephyrine','/tv/Zephyrine');")
        .await;
    let (code, saved) = h
        .call(
            "POST",
            "/api/v1/notifications",
            input(
                "Legacy",
                "twitter",
                json!({"recipient_id":"42"}),
                json!({"access_token":"fixture-user"}),
                tv_only(json!({"on_grab":true})),
            ),
        )
        .await;
    assert_eq!(code, 201, "{saved}");
    h.sql("UPDATE notification_scopes SET on_rename=1;").await;
    let id = saved["id"].as_str().unwrap();
    let (code, read) = h
        .call("GET", &format!("/api/v1/notifications/{id}"), json!(null))
        .await;
    assert_eq!(code, 200, "{read}");
    assert_eq!(read["tv"]["triggers"]["on_rename"], false, "{read}");
    assert_eq!(read["tv"]["triggers"]["on_grab"], true, "{read}");
    // Saving the row as read succeeds, because the masked trigger is not resent, and clears it.
    let mut edit = read.clone();
    edit["secrets"] = json!({});
    for k in SERVER_FIELDS {
        edit.as_object_mut().unwrap().remove(k);
    }
    let (code, resaved) = h
        .call("PUT", &format!("/api/v1/notifications/{id}"), edit)
        .await;
    assert_eq!(code, 200, "{resaved}");
    assert_eq!(
        h.count("SELECT on_rename FROM notification_scopes").await,
        0,
        "the resave stores what the read reported"
    );
    h.sql("UPDATE notification_scopes SET on_rename=1;").await;
    let c = h.db.connect().await.unwrap();
    for (kind, payload) in [
        (
            K::Rename,
            json!({"paths":["/tv/Zephyrine/a.mkv"],"previous_paths":["/tv/Zephyrine/b.mkv"]}),
        ),
        (K::Grab, json!({"candidate_id":"c1","release_title":"R"})),
    ] {
        events::emit(
            &c,
            kind,
            Scope::Domain(hrrdarr::api::MediaDomain::Tv),
            Some(7),
            &payload,
        )
        .await
        .unwrap()
        .expect("the stored flag still records the event");
    }
    drain(&h).await;
    let seen = h.seen();
    assert_eq!(seen.len(), 1, "{seen:?}");
    assert_eq!(seen[0].target, "/2/dm_conversations/with/42/messages");
    assert_eq!(
        h.count("SELECT count(*) FROM notification_deliveries d JOIN notification_events e ON e.sequence=d.event_sequence WHERE e.kind='rename'")
            .await,
        0
    );
}

// A TV file deletion removes from the Trakt collection only the episodes it left without a file.
// Every deletion path unlinks the file's episodes before deleting it, so the event carries the
// episodes recorded at their unlink (0171). Whether each still has a file is read when the delivery
// is built: one remapped to another file, or rebound by a rescan in the deleting transaction, stays
// collected.
#[tokio::test]
async fn trakt_tv_file_deletion_removes_only_the_episodes_it_left_without_a_file() {
    use events::{EventKind as K, Scope};
    use hrrdarr::api::MediaDomain;
    let h = harness().await;
    let (code, saved) = h
        .call(
            "POST",
            "/api/v1/notifications",
            input(
                "Trakt TV files",
                "trakt",
                json!({}),
                json!({"client_id":"fixture-app","access_token":"fixture-user"}),
                tv_only(json!({"on_episode_file_delete":true})),
            ),
        )
        .await;
    assert_eq!(code, 201, "{saved}");
    let none = json!({"movies":[],"shows":[],"seasons":[],"episodes":[],"people":[]});
    h.fake.trakt.lock().unwrap().removed = Some(json!({"deleted":{"episodes":2},"not_found":none}));
    // File 1 serves 1x01, 1x02 and 2x01; file 2 serves 1x03.
    h.sql(
        "INSERT INTO series(id,title,year,tvdb_id,path)VALUES(21,'Saltmarsh',2020,2101,'/tv/Saltmarsh');\
         INSERT INTO seasons(series_id,number)VALUES(21,1),(21,2);\
         INSERT INTO episode_files(id,series_id,path)VALUES(1,21,'/tv/Saltmarsh/a.mkv'),(2,21,'/tv/Saltmarsh/b.mkv');\
         INSERT INTO episodes(id,series_id,season,number,title,air_date,episode_file_id)VALUES\
           (1,21,1,1,'Tide','2020-01-01',1),(2,21,1,2,'Flood','2020-01-08',1),(3,21,1,3,'Ebb','2020-01-15',2),(4,21,2,1,'Spring',NULL,1);",
    )
    .await;
    drain(&h).await;
    h.clear();
    // 1x02 is remapped to file 2; then file 1 is deleted the way every deletion path does it.
    h.sql(
        "UPDATE episodes SET episode_file_id=2 WHERE id=2;\
         UPDATE episodes SET episode_file_id=NULL WHERE episode_file_id=1;\
         DELETE FROM file_metadata WHERE episode_file_id=1;DELETE FROM episode_files WHERE id=1;",
    )
    .await;
    let c = h.db.connect().await.unwrap();
    let mut rows = c
        .query(
            "SELECT payload_json FROM notification_events WHERE kind='file_delete' ORDER BY sequence DESC LIMIT 1",
            (),
        )
        .await
        .expect("read the file-delete event");
    let payload: Value = serde_json::from_str(
        &rows
            .next()
            .await
            .unwrap()
            .expect("the file deletion recorded an event")
            .get::<String>(0)
            .unwrap(),
    )
    .unwrap();
    drop(rows);
    // The event keeps a compact snapshot; details are read when the delivery is built.
    assert_eq!(
        payload["episodes"],
        json!([[1, 1, 1], [2, 1, 2], [4, 2, 1]]),
        "{payload}"
    );
    assert_eq!(payload["episode_count"], 3);
    // The show's identity is kept with the event, for a delivery built after the series is gone.
    assert_eq!(payload["tvdb_id"], 2101);
    // Scripts and webhooks get Sonarr's episode-file variables and episodes from that snapshot.
    let message = events::build(
        &c,
        &events::EventRow {
            sequence: 0,
            kind: K::FileDelete,
            scope: Scope::Domain(MediaDomain::Tv),
            subject_id: Some(21),
            payload: payload.clone(),
            tag_ids: None,
        },
        MediaDomain::Tv,
    )
    .await
    .unwrap();
    let var = |key: &str| {
        message
            .env
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
            .unwrap_or_else(|| panic!("{key} missing"))
    };
    assert_eq!(var("sonarr_episodefile_episodecount"), "3");
    assert_eq!(var("sonarr_episodefile_episodeids"), "1,2,4");
    assert_eq!(var("sonarr_episodefile_seasonnumber"), "1");
    assert_eq!(var("sonarr_episodefile_episodenumbers"), "1,2,1");
    assert_eq!(
        var("sonarr_episodefile_episodeairdates"),
        "2020-01-01,2020-01-08,"
    );
    assert_eq!(var("sonarr_episodefile_episodetitles"), "Tide|Flood|Spring");
    assert_eq!(
        message.json["episodes"],
        json!([
            {"id":1,"seasonNumber":1,"episodeNumber":1,"title":"Tide","airDate":"2020-01-01","hasFile":false},
            {"id":2,"seasonNumber":1,"episodeNumber":2,"title":"Flood","airDate":"2020-01-08","hasFile":true},
            {"id":4,"seasonNumber":2,"episodeNumber":1,"title":"Spring","airDate":null,"hasFile":false}
        ])
    );
    // The deletion consumed the file's unlinks; 1x02's row went with it.
    assert_eq!(
        h.count("SELECT count(*) FROM notification_episode_unlinks")
            .await,
        0
    );
    drain(&h).await;
    let removals = trakt_requests(&h, "/sync/collection/remove");
    assert_eq!(removals.len(), 1, "{:?}", h.seen());
    assert_eq!(removals[0].headers["authorization"], "Bearer fixture-user");
    assert_eq!(
        removals[0].json(),
        json!({"shows":[{"ids":{"tvdb":2101},"seasons":[
            {"number":1,"episodes":[{"number":1}]},
            {"number":2,"episodes":[{"number":1}]}
        ]}]})
    );
    assert_eq!(last_delivery(&h).await, ("delivered".into(), String::new()));

    // A deletion that left every episode with a file (1x03 moved back to file 1's replacement)
    // sends nothing.
    h.clear();
    h.sql(
        "INSERT INTO episode_files(id,series_id,path)VALUES(3,21,'/tv/Saltmarsh/c.mkv');\
         UPDATE episodes SET episode_file_id=3 WHERE episode_file_id=2;\
         DELETE FROM episode_files WHERE id=2;",
    )
    .await;
    drain(&h).await;
    assert!(trakt_requests(&h, "/sync/collection/remove").is_empty());
    assert_eq!(last_delivery(&h).await, ("delivered".into(), String::new()));

    // A rescan that corrects a file's episodes deletes the stale record before it inserts the
    // replacement and rebinds the episodes, in one transaction: at the delete they have no file,
    // but by the time the delivery is built they do, so nothing is removed.
    h.clear();
    h.sql(
        "BEGIN;\
         UPDATE episodes SET episode_file_id=NULL WHERE episode_file_id=3;DELETE FROM episode_files WHERE id=3;\
         INSERT INTO episode_files(id,series_id,path)VALUES(4,21,'/tv/Saltmarsh/c.mkv');\
         UPDATE episodes SET episode_file_id=4 WHERE id IN (2,3);\
         COMMIT;",
    )
    .await;
    drain(&h).await;
    assert!(trakt_requests(&h, "/sync/collection/remove").is_empty());
    assert_eq!(last_delivery(&h).await, ("delivered".into(), String::new()));

    // A series removed before the delivery is built still names its show: the removal goes out.
    h.clear();
    h.fake.trakt.lock().unwrap().removed = Some(json!({"deleted":{"episodes":1},"not_found":none}));
    h.sql(
        "INSERT INTO series(id,title,year,tvdb_id,path)VALUES(22,'Brine',2021,2202,'/tv/Brine');\
         INSERT INTO seasons(series_id,number)VALUES(22,1);\
         INSERT INTO episode_files(id,series_id,path)VALUES(30,22,'/tv/Brine/a.mkv');\
         INSERT INTO episodes(id,series_id,season,number,title,episode_file_id)VALUES(300,22,1,4,'Salt',30);",
    )
    .await;
    drain(&h).await;
    h.clear();
    h.sql(
        "UPDATE episodes SET episode_file_id=NULL WHERE episode_file_id=30;DELETE FROM episode_files WHERE id=30;\
         DELETE FROM episodes WHERE series_id=22;DELETE FROM seasons WHERE series_id=22;DELETE FROM series WHERE id=22;",
    )
    .await;
    drain(&h).await;
    let removals = trakt_requests(&h, "/sync/collection/remove");
    assert_eq!(removals.len(), 1, "{:?}", h.seen());
    assert_eq!(
        removals[0].json(),
        json!({"shows":[{"ids":{"tvdb":2202},"seasons":[{"number":1,"episodes":[{"number":4}]}]}]})
    );
    assert_eq!(last_delivery(&h).await, ("delivered".into(), String::new()));

    // Unlink rows go with their file even when no listener records its deletion, so a later file
    // reusing the id cannot inherit them.
    h.clear();
    h.sql(
        "INSERT INTO episode_files(id,series_id,path)VALUES(31,21,'/tv/Saltmarsh/d.mkv');\
         UPDATE episodes SET episode_file_id=31 WHERE id=1;\
         UPDATE episodes SET episode_file_id=NULL WHERE id=1;",
    )
    .await;
    assert_eq!(
        h.count("SELECT count(*) FROM notification_episode_unlinks WHERE episode_file_id=31")
            .await,
        1
    );
    h.sql("UPDATE notifications SET enabled=0,revision=revision+1;DELETE FROM episode_files WHERE id=31;UPDATE notifications SET enabled=1,revision=revision+1;")
        .await;
    assert_eq!(
        h.count("SELECT count(*) FROM notification_episode_unlinks WHERE episode_file_id=31")
            .await,
        0
    );
    drain(&h).await;

    // An episode unlinked while no listener was enabled is still named when its file is deleted
    // after one is.
    h.clear();
    h.sql(
        "UPDATE notifications SET enabled=0,revision=revision+1;\
         INSERT INTO episode_files(id,series_id,path)VALUES(32,21,'/tv/Saltmarsh/e.mkv');\
         UPDATE episodes SET episode_file_id=32 WHERE id=1;\
         UPDATE episodes SET episode_file_id=NULL WHERE id=1;\
         UPDATE notifications SET enabled=1,revision=revision+1;\
         DELETE FROM episode_files WHERE id=32;",
    )
    .await;
    assert_eq!(
        h.count("SELECT json_array_length(payload_json,'$.episodes') FROM notification_events WHERE kind='file_delete' ORDER BY sequence DESC LIMIT 1")
            .await,
        1
    );
    drain(&h).await;

    // A file serving more episodes than the snapshot keeps is still deleted (the payload stays
    // under its limit); its list is omitted, not truncated, so Trakt fails it visibly.
    h.clear();
    h.sql(
        "INSERT INTO seasons(series_id,number)VALUES(21,3);\
         INSERT INTO episode_files(id,series_id,path)VALUES(5,21,'/tv/Saltmarsh/pack.mkv');\
         WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<401)\
           INSERT INTO episodes(id,series_id,season,number,title,episode_file_id) SELECT 1000+i,21,3,i,'Part '||i,5 FROM n;",
    )
    .await;
    drain(&h).await;
    h.clear();
    h.sql("UPDATE episodes SET episode_file_id=NULL WHERE episode_file_id=5;DELETE FROM episode_files WHERE id=5;")
        .await;
    assert_eq!(
        h.count("SELECT count(*) FROM episode_files WHERE id=5")
            .await,
        0
    );
    assert_eq!(
        h.count("SELECT json_extract(payload_json,'$.episode_count') FROM notification_events WHERE kind='file_delete' ORDER BY sequence DESC LIMIT 1")
            .await,
        401
    );
    assert_eq!(
        h.count("SELECT json_type(payload_json,'$.episodes') IS 'null' FROM notification_events WHERE kind='file_delete' ORDER BY sequence DESC LIMIT 1")
            .await,
        1
    );
    drain(&h).await;
    assert!(h.seen().is_empty());
    assert_eq!(last_delivery(&h).await.1, "trakt_missing_episodes");

    // The list is also omitted when it and the path would not fit the payload limit, even under
    // the episode cap; recording it would abort the deletion.
    h.clear();
    let long = format!("/tv/Saltmarsh/{}.mkv", "p".repeat(16_000));
    h.sql(&format!(
        "INSERT INTO episode_files(id,series_id,path)VALUES(6,21,'{long}');\
         WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<30)\
           INSERT INTO episodes(id,series_id,season,number,title,episode_file_id) SELECT 2000+i,21,3,500+i,'Long '||i,6 FROM n;"
    ))
    .await;
    drain(&h).await;
    h.clear();
    h.sql("UPDATE episodes SET episode_file_id=NULL WHERE episode_file_id=6;DELETE FROM episode_files WHERE id=6;")
        .await;
    assert_eq!(
        h.count("SELECT count(*) FROM episode_files WHERE id=6")
            .await,
        0
    );
    assert_eq!(
        h.count("SELECT json_extract(payload_json,'$.episode_count') FROM notification_events WHERE kind='file_delete' ORDER BY sequence DESC LIMIT 1")
            .await,
        30
    );
    assert_eq!(
        h.count("SELECT json_type(payload_json,'$.episodes') IS 'null' FROM notification_events WHERE kind='file_delete' ORDER BY sequence DESC LIMIT 1")
            .await,
        1
    );
    drain(&h).await;
    assert_eq!(last_delivery(&h).await.1, "trakt_missing_episodes");

    // An event recorded before the snapshot existed fails visibly rather than remove the show.
    h.clear();
    let c = h.db.connect().await.unwrap();
    events::emit(
        &c,
        K::FileDelete,
        Scope::Domain(MediaDomain::Tv),
        Some(21),
        &json!({"episode_file_id":9,"path":"/tv/Saltmarsh/old.mkv","reason":"Manual"}),
    )
    .await
    .unwrap()
    .unwrap();
    drain(&h).await;
    assert!(h.seen().is_empty());
    assert_eq!(last_delivery(&h).await.1, "trakt_missing_episodes");
}

// ---- Trakt account authorization (#125) ----

const TRAKT_SCOPE: fn() -> Value = || both(json!({"on_import":true}), json!({"on_import":true}));

async fn trakt_notification(h: &Harness, secrets: Value) -> String {
    let (code, saved) = h
        .call(
            "POST",
            "/api/v1/notifications",
            input("Trakt", "trakt", json!({}), secrets, TRAKT_SCOPE()),
        )
        .await;
    assert_eq!(code, 201, "{saved}");
    assert_eq!(saved["authorization"], "none", "{saved}");
    saved["id"].as_str().unwrap().to_owned()
}
async fn authorization(h: &Harness, method: &str, id: &str, suffix: &str) -> (u16, Value) {
    h.call(
        method,
        &format!("/api/v1/notifications/{id}/authorization{suffix}"),
        json!(null),
    )
    .await
}
/// Starts a device authorization and approves it on the first poll.
async fn connect_trakt(h: &Harness, id: &str) -> Value {
    h.fake.trakt.lock().unwrap().polls.push_back(200);
    let (code, started) = authorization(h, "POST", id, "").await;
    assert_eq!(code, 201, "{started}");
    h.sql("UPDATE notification_oauth_sessions SET next_poll_at=0")
        .await;
    let (code, status) = authorization(h, "POST", id, "/poll").await;
    assert_eq!(code, 200, "{status}");
    assert_eq!(status["state"], "connected", "{status}");
    status
}
/// Seeds one series and one movie before any notification exists.
async fn trakt_library(h: &Harness) {
    h.sql("INSERT INTO series(id,title,year,tvdb_id,path)VALUES(7,'Zephyrine',2020,7001,'/tv/Zephyrine');\
           INSERT INTO seasons(series_id,number)VALUES(7,1);\
           INSERT INTO episodes(id,series_id,season,number,title)VALUES(71,7,1,1,'Pilot'),(72,7,1,2,'Second');\
           INSERT INTO movie_metadata(id,tmdb_id,title,year)VALUES(7,9007,'Quillmoor',2001);\
           INSERT INTO movies(id,metadata_id,path)VALUES(7,7,'/movies/Quillmoor');")
        .await;
}
/// The snapshot an owner-delete trigger records for `trakt_library`'s series or movie: a delete
/// is described from it alone, since the owner's row is gone.
fn deleted_owner(domain: hrrdarr::api::MediaDomain) -> Value {
    match domain {
        hrrdarr::api::MediaDomain::Tv => {
            json!({"title":"Zephyrine","year":2020,"tvdb_id":7001,"path":"/tv/Zephyrine","deleted_files":0})
        }
        hrrdarr::api::MediaDomain::Movies => {
            json!({"title":"Quillmoor","year":2001,"tmdb_id":9007,"path":"/movies/Quillmoor","deleted_files":0})
        }
    }
}
/// Records one movie import for delivery.
async fn movie_import(h: &Harness) {
    use events::{EventKind as K, Scope};
    let c = h.db.connect().await.unwrap();
    events::emit(
        &c,
        K::Import,
        Scope::Domain(hrrdarr::api::MediaDomain::Movies),
        Some(7),
        &json!({"operation_id":"op","path":"/movies/Quillmoor/q.mkv","source_path":"/d/q.mkv","size":5}),
    )
    .await
    .unwrap()
    .expect("an import trigger is enabled");
}
fn bearers(h: &Harness, path: &str) -> Vec<String> {
    h.seen()
        .iter()
        .filter(|r| r.target == path)
        .map(|r| r.headers.get("authorization").cloned().unwrap_or_default())
        .collect()
}
fn trakt_requests(h: &Harness, path: &str) -> Vec<Captured> {
    h.seen().into_iter().filter(|r| r.target == path).collect()
}
async fn last_delivery(h: &Harness) -> (String, String) {
    let c = h.db.connect().await.unwrap();
    let mut rows = c
        .query(
            "SELECT state,coalesce(last_error,'') FROM notification_deliveries ORDER BY id DESC LIMIT 1",
            (),
        )
        .await
        .unwrap();
    let r = rows.next().await.unwrap().unwrap();
    (r.get(0).unwrap(), r.get(1).unwrap())
}
async fn read_notification(h: &Harness, id: &str) -> Value {
    let (code, read) = h
        .call("GET", &format!("/api/v1/notifications/{id}"), json!(null))
        .await;
    assert_eq!(code, 200, "{read}");
    read
}
async fn assert_trakt_secrets_stay_sealed(h: &Harness, id: &str) {
    for (_, body) in [
        h.call("GET", "/api/v1/notifications", json!(null)).await,
        authorization(h, "GET", id, "").await,
        h.call("GET", "/api/v1/notifications/deliveries", json!(null))
            .await,
    ] {
        assert!(!body.to_string().contains("SECRET"), "{body}");
    }
    let c = h.db.connect().await.unwrap();
    for sql in [
        "SELECT coalesce(credentials,x'') FROM notification_oauth_connections",
        "SELECT coalesce(device_code,x'') FROM notification_oauth_sessions",
    ] {
        let mut rows = c.query(sql, ()).await.unwrap();
        while let Some(r) = rows.next().await.unwrap() {
            let blob: Vec<u8> = r.get(0).unwrap();
            assert!(
                !blob.windows(6).any(|w| w == b"SECRET"),
                "plaintext token stored"
            );
        }
    }
}

#[tokio::test]
async fn trakt_device_authorization_is_paced_and_deliveries_use_the_connection() {
    let h = harness().await;
    trakt_library(&h).await;
    let id = trakt_notification(&h, json!({"client_id":"fixture-app"})).await;
    let (code, schema) = h
        .call("GET", "/api/v1/notifications/schema", json!(null))
        .await;
    assert_eq!(code, 200);
    let methods: Vec<_> = schema["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|i| !i["authorization"].is_null())
        .map(|i| (i["implementation"].clone(), i["authorization"].clone()))
        .collect();
    // Reasoning: previously expected only `trakt` and `twitter`; `ntf.011` added Plex.tv PIN
    // device authorization alongside Trakt (device) and X (redirect), sorted alphabetically.
    assert_eq!(
        methods,
        vec![
            (json!("plex"), json!("device")),
            (json!("trakt"), json!("device")),
            (json!("twitter"), json!("redirect"))
        ]
    );
    // Without a connection or a static token there is nothing to send with.
    movie_import(&h).await;
    drain(&h).await;
    assert_eq!(
        last_delivery(&h).await,
        ("failed".into(), "missing_credentials".into())
    );
    assert!(trakt_requests(&h, "/sync/collection").is_empty());

    let (code, started) = authorization(&h, "POST", &id, "").await;
    assert_eq!(code, 201, "{started}");
    assert_eq!(started["method"], "device");
    assert_eq!(started["state"], "none");
    assert_eq!(started["session"]["status"], "pending");
    assert_eq!(started["session"]["user_code"], "UC01-XY");
    let start = trakt_requests(&h, "/oauth/device/code");
    assert_eq!(start.len(), 1);
    assert_eq!(start[0].json()["client_id"], "fixture-app");

    // Paced: nothing is sent before next_poll_at, and a claimed poll owns the session.
    h.sql("UPDATE notification_oauth_sessions SET next_poll_at=next_poll_at+600")
        .await;
    let (_, status) = authorization(&h, "POST", &id, "/poll").await;
    assert_eq!(status["session"]["status"], "pending", "{status}");
    h.sql("UPDATE notification_oauth_sessions SET next_poll_at=0,poll_claimed_at=CAST(strftime('%s','now') AS INTEGER)")
        .await;
    authorization(&h, "POST", &id, "/poll").await;
    assert!(trakt_requests(&h, "/oauth/device/token").is_empty());
    // A stale claim lost its outcome: the next due poll proceeds. Trakt answers pending.
    h.sql("UPDATE notification_oauth_sessions SET poll_claimed_at=1")
        .await;
    let (_, status) = authorization(&h, "POST", &id, "/poll").await;
    assert_eq!(status["session"]["status"], "pending", "{status}");
    assert!(status["session"]["next_poll_at"].as_i64().unwrap() > 0);
    let polls = trakt_requests(&h, "/oauth/device/token");
    assert_eq!(polls.len(), 1);
    assert_eq!(polls[0].json()["code"], "DEVICE-SECRET-1");
    // The interval has not elapsed again: only a report.
    authorization(&h, "POST", &id, "/poll").await;
    assert_eq!(trakt_requests(&h, "/oauth/device/token").len(), 1);

    h.fake.trakt.lock().unwrap().polls.push_back(200);
    h.sql("UPDATE notification_oauth_sessions SET next_poll_at=0")
        .await;
    let (_, status) = authorization(&h, "POST", &id, "/poll").await;
    assert_eq!(status["state"], "connected", "{status}");
    assert_eq!(status["session"]["status"], "approved", "{status}");
    assert!(status["expires_at"].as_i64().unwrap() > status["refresh_after"].as_i64().unwrap());
    assert_eq!(
        read_notification(&h, &id).await["authorization"],
        "connected"
    );

    h.clear();
    movie_import(&h).await;
    drain(&h).await;
    assert_eq!(last_delivery(&h).await, ("delivered".into(), String::new()));
    assert_eq!(
        bearers(&h, "/sync/collection"),
        vec!["Bearer ACCESS-SECRET-1"]
    );
    let (code, tested) = h
        .call(
            "POST",
            &format!("/api/v1/notifications/{id}/test"),
            json!(null),
        )
        .await;
    assert_eq!(code, 200, "{tested}");
    assert!(
        tested["results"]
            .as_array()
            .unwrap()
            .iter()
            .all(|r| r["status"] == "delivered"),
        "{tested}"
    );
    assert_eq!(
        bearers(&h, "/users/settings"),
        vec!["Bearer ACCESS-SECRET-1"; 2]
    );
    assert!(trakt_requests(&h, "/oauth/token").is_empty());
    assert_trakt_secrets_stay_sealed(&h, &id).await;

    // Only Trakt notifications can hold a grant, through the API or the database.
    let (code, hook) = h
        .call(
            "POST",
            "/api/v1/notifications",
            input(
                "Hook",
                "webhook",
                json!({"url":format!("{}/webhook",h.fake_base)}),
                json!({}),
                TRAKT_SCOPE(),
            ),
        )
        .await;
    assert_eq!(code, 201, "{hook}");
    assert!(hook["authorization"].is_null(), "{hook}");
    let hook = hook["id"].as_str().unwrap();
    let (code, refused) = authorization(&h, "POST", hook, "").await;
    assert_eq!(code, 400, "{refused}");
    assert_eq!(refused["error"]["code"], "authorization_unsupported");
    let c = h.db.connect().await.unwrap();
    assert!(
        c.execute(
            "INSERT INTO notification_oauth_connections(notification_id,connection_id,state,reason,connected_at,updated_at) VALUES(?,'00000000-0000-0000-0000-000000000000','reconnect_required','x',0,0)",
            [hook],
        )
        .await
        .is_err()
    );
    let (code, _) = authorization(&h, "GET", &uuid::Uuid::new_v4().to_string(), "").await;
    assert_eq!(code, 404);
}

#[tokio::test]
async fn trakt_due_token_is_refreshed_once_for_concurrent_sends_with_saved_credentials() {
    let h = harness().await;
    trakt_library(&h).await;
    let id = trakt_notification(&h, json!({"client_id":"fixture-app"})).await;
    connect_trakt(&h, &id).await;
    h.clear();
    h.fake.trakt.lock().unwrap().refresh_delay = std::time::Duration::from_millis(300);
    h.sql("UPDATE notification_oauth_connections SET refresh_after=0,revision=revision+1")
        .await;
    // Two saved tests, each testing both domains at once: four sends wait on one refresh.
    let path = format!("/api/v1/notifications/{id}/test");
    let (a, b) = tokio::join!(
        h.call("POST", &path, json!(null)),
        h.call("POST", &path, json!(null))
    );
    for (code, result) in [a, b] {
        assert_eq!(code, 200, "{result}");
        assert!(
            result["results"]
                .as_array()
                .unwrap()
                .iter()
                .all(|r| r["status"] == "delivered"),
            "{result}"
        );
    }
    let refreshes = trakt_requests(&h, "/oauth/token");
    assert_eq!(refreshes.len(), 1);
    let sent = refreshes[0].json();
    assert_eq!(sent["refresh_token"], "REFRESH-SECRET-1");
    assert_eq!(sent["client_id"], "fixture-app");
    assert_eq!(sent["redirect_uri"], "urn:ietf:wg:oauth:2.0:oob");
    assert_eq!(
        bearers(&h, "/users/settings"),
        vec!["Bearer ACCESS-SECRET-2"; 4]
    );
    let (_, status) = authorization(&h, "GET", &id, "").await;
    assert_eq!(status["state"], "connected", "{status}");
    assert!(status["refreshed_at"].is_i64(), "{status}");

    // A draft that edits the application is tested without the saved grant, so a due grant
    // is neither refreshed nor spent under the draft's application.
    h.clear();
    h.sql("UPDATE notification_oauth_connections SET refresh_after=0,revision=revision+1")
        .await;
    let revision = read_notification(&h, &id).await["revision"].clone();
    let mut draft = input(
        "Trakt",
        "trakt",
        json!({}),
        json!({"client_id":"draft-app"}),
        TRAKT_SCOPE(),
    );
    draft["revision"] = revision.clone();
    let (code, result) = h
        .call(
            "POST",
            "/api/v1/notifications/test",
            json!({"draft":draft,"existing_id":id}),
        )
        .await;
    assert_eq!(code, 200, "{result}");
    assert!(trakt_requests(&h, "/oauth/token").is_empty());

    // A draft that keeps the saved application refreshes the due grant with the saved ones.
    h.clear();
    let mut draft = input("Trakt draft", "trakt", json!({}), json!({}), TRAKT_SCOPE());
    draft["revision"] = revision;
    let (code, result) = h
        .call(
            "POST",
            "/api/v1/notifications/test",
            json!({"draft":draft,"existing_id":id}),
        )
        .await;
    assert_eq!(code, 200, "{result}");
    let refreshes = trakt_requests(&h, "/oauth/token");
    assert_eq!(refreshes.len(), 1);
    assert_eq!(refreshes[0].json()["client_id"], "fixture-app");
    assert_eq!(refreshes[0].json()["refresh_token"], "REFRESH-SECRET-2");

    // The replacement is stored: the next delivery sends with it and does not refresh.
    h.clear();
    movie_import(&h).await;
    drain(&h).await;
    assert_eq!(last_delivery(&h).await, ("delivered".into(), String::new()));
    assert_eq!(
        bearers(&h, "/sync/collection"),
        vec!["Bearer ACCESS-SECRET-3"]
    );
    assert!(trakt_requests(&h, "/oauth/token").is_empty());
    assert_trakt_secrets_stay_sealed(&h, &id).await;
}

#[tokio::test]
async fn trakt_lost_or_refused_refreshes_require_reconnect_and_are_never_replayed() {
    let h = harness().await;
    trakt_library(&h).await;
    let id = trakt_notification(&h, json!({"client_id":"fixture-app"})).await;
    for (status, reason) in [
        (502, "refresh_ambiguous"),
        (400, "refresh_rejected"),
        (0, "refresh_interrupted"),
    ] {
        connect_trakt(&h, &id).await;
        h.clear();
        h.fake.trakt.lock().unwrap().refresh_status = status;
        if status == 0 {
            // A refresh whose claimant vanished long ago: the token may be spent.
            h.sql("UPDATE notification_oauth_connections SET state='refreshing',refresh_claimed_at=1,revision=revision+1")
                .await;
        } else {
            h.sql("UPDATE notification_oauth_connections SET refresh_after=0,revision=revision+1")
                .await;
        }
        movie_import(&h).await;
        drain(&h).await;
        assert_eq!(
            last_delivery(&h).await,
            ("failed".into(), "reconnect_required".into()),
            "{reason}"
        );
        assert!(
            trakt_requests(&h, "/sync/collection").is_empty(),
            "{reason}"
        );
        let (_, state) = authorization(&h, "GET", &id, "").await;
        assert_eq!(state["state"], "reconnect_required", "{state}");
        assert_eq!(state["reason"], reason, "{state}");
        assert_eq!(
            read_notification(&h, &id).await["authorization"],
            "reconnect_required"
        );
        assert_eq!(
            h.count(
                "SELECT count(*) FROM notification_oauth_connections WHERE credentials IS NULL"
            )
            .await,
            1
        );
        let refreshes = trakt_requests(&h, "/oauth/token").len();
        assert_eq!(refreshes, usize::from(status != 0), "{reason}");
        // Nothing is replayed: a later delivery fails the same way without contacting Trakt.
        movie_import(&h).await;
        drain(&h).await;
        assert_eq!(
            last_delivery(&h).await,
            ("failed".into(), "reconnect_required".into())
        );
        assert_eq!(trakt_requests(&h, "/oauth/token").len(), refreshes);
        assert!(trakt_requests(&h, "/sync/collection").is_empty());
        assert_trakt_secrets_stay_sealed(&h, &id).await;
        h.fake.trakt.lock().unwrap().refresh_status = 200;
    }
}

#[tokio::test]
async fn trakt_static_token_is_used_only_without_a_connection() {
    let h = harness().await;
    trakt_library(&h).await;
    let id = trakt_notification(
        &h,
        json!({"client_id":"fixture-app","access_token":"fixture-user"}),
    )
    .await;
    movie_import(&h).await;
    drain(&h).await;
    assert_eq!(bearers(&h, "/sync/collection"), vec!["Bearer fixture-user"]);

    // A started authorization does not replace anything until it is approved; cancel drops it.
    h.clear();
    let (code, _) = authorization(&h, "POST", &id, "").await;
    assert_eq!(code, 201);
    let (code, cancelled) = authorization(&h, "DELETE", &id, "/session").await;
    assert_eq!(code, 200, "{cancelled}");
    assert!(cancelled["session"].is_null(), "{cancelled}");
    assert_eq!(cancelled["state"], "none");
    movie_import(&h).await;
    drain(&h).await;
    assert_eq!(bearers(&h, "/sync/collection"), vec!["Bearer fixture-user"]);

    h.clear();
    connect_trakt(&h, &id).await;
    movie_import(&h).await;
    drain(&h).await;
    assert_eq!(
        bearers(&h, "/sync/collection"),
        vec!["Bearer ACCESS-SECRET-1"]
    );

    h.clear();
    let (code, disconnected) = authorization(&h, "DELETE", &id, "").await;
    assert_eq!(code, 200, "{disconnected}");
    assert_eq!(disconnected["state"], "none");
    assert!(disconnected["session"].is_null());
    assert_eq!(
        h.count("SELECT count(*) FROM notification_oauth_connections")
            .await,
        0
    );
    movie_import(&h).await;
    drain(&h).await;
    assert_eq!(bearers(&h, "/sync/collection"), vec!["Bearer fixture-user"]);
    // Deleting the notification removes its grant.
    connect_trakt(&h, &id).await;
    let (code, _) = h
        .call(
            "DELETE",
            &format!("/api/v1/notifications/{id}"),
            json!(null),
        )
        .await;
    assert_eq!(code, 204);
    assert_eq!(
        h.count("SELECT (SELECT count(*) FROM notification_oauth_connections)+(SELECT count(*) FROM notification_oauth_sessions)")
            .await,
        0
    );
}

#[tokio::test]
async fn trakt_rejected_token_is_refreshed_once_only_when_it_is_not_brand_new() {
    let h = harness().await;
    trakt_library(&h).await;
    let id = trakt_notification(&h, json!({"client_id":"fixture-app"})).await;
    connect_trakt(&h, &id).await;
    // An hour-old token that Trakt now refuses: refresh once and resend.
    h.sql("UPDATE notification_oauth_connections SET connected_at=connected_at-7200,revision=revision+1")
        .await;
    h.fake.trakt.lock().unwrap().revoked = Some("ACCESS-SECRET-1".into());
    h.clear();
    movie_import(&h).await;
    drain(&h).await;
    assert_eq!(last_delivery(&h).await, ("delivered".into(), String::new()));
    assert_eq!(
        bearers(&h, "/sync/collection"),
        vec!["Bearer ACCESS-SECRET-1", "Bearer ACCESS-SECRET-2"]
    );
    assert_eq!(trakt_requests(&h, "/oauth/token").len(), 1);
    // The fresh token is refused too: it is brand new, so it is not rotated again.
    h.fake.trakt.lock().unwrap().revoked = Some("ACCESS-SECRET-2".into());
    h.clear();
    movie_import(&h).await;
    drain(&h).await;
    assert_eq!(
        last_delivery(&h).await,
        ("failed".into(), "authentication".into())
    );
    assert!(trakt_requests(&h, "/oauth/token").is_empty());
    let (_, status) = authorization(&h, "GET", &id, "").await;
    assert_eq!(status["state"], "connected", "{status}");
}

/// #125: Trakt removes from the collection on owner deletion in both domains and on movie file
/// deletion, and collects a whole show on series add, as Sonarr and Radarr do, with every receipt
/// checked. TV file deletion stays pending: its event does not name the file's episodes.
#[tokio::test]
async fn trakt_delivers_collection_adds_and_removals_in_each_domain() {
    use events::{EventKind as K, Scope};
    use hrrdarr::api::MediaDomain;
    let h = harness().await;
    trakt_library(&h).await;
    let (code, schema) = h
        .call("GET", "/api/v1/notifications/schema", json!(null))
        .await;
    assert_eq!(code, 200);
    let trakt = schema["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["implementation"] == "trakt")
        .unwrap()
        .clone();
    assert_eq!(
        trakt["tv_events"],
        json!(["import", "import_complete", "add", "file_delete", "delete"])
    );
    assert_eq!(
        trakt["movie_events"],
        json!(["import", "file_delete", "delete"])
    );
    let triggers = |domain: &str, events: &Value| {
        let mut triggers = json!({});
        for event in events.as_array().unwrap() {
            for key in trigger_keys(domain, event.as_str().unwrap()) {
                triggers[*key] = json!(true);
            }
        }
        // Upgrade retirements are delivered too, so their (empty) handling is observable.
        if domain == "movies" {
            triggers["on_movie_file_delete_for_upgrade"] = json!(true);
        }
        json!({"triggers":triggers})
    };
    let (code, saved) = h
        .call(
            "POST",
            "/api/v1/notifications",
            input(
                "Trakt",
                "trakt",
                json!({}),
                json!({"client_id":"fixture-app","access_token":"fixture-user"}),
                json!({"tv":triggers("tv",&trakt["tv_events"]),"movies":triggers("movies",&trakt["movie_events"])}),
            ),
        )
        .await;
    assert_eq!(code, 201, "{saved}");
    // TV file deletion is handled now (#125): its trigger is stored.
    assert_eq!(
        saved["tv"]["triggers"]["on_episode_file_delete"], true,
        "{saved}"
    );
    let none = json!({"movies":[],"shows":[],"seasons":[],"episodes":[],"people":[]});
    {
        let mut t = h.fake.trakt.lock().unwrap();
        t.removed = Some(json!({"deleted":{"movies":1,"episodes":1},"not_found":none}));
        t.added = Some(
            json!({"added":{"movies":0,"episodes":12},"updated":{"movies":0,"episodes":0},"existing":{"movies":0,"episodes":0},"not_found":none}),
        );
    }
    let c = h.db.connect().await.unwrap();
    let only = |h: &Harness| -> Captured {
        let seen = h.seen();
        assert_eq!(seen.len(), 1, "{seen:?}");
        let request = seen[0].clone();
        assert_eq!(request.method, "POST");
        assert_eq!(request.headers["authorization"], "Bearer fixture-user");
        assert_eq!(request.headers["trakt-api-key"], "fixture-app");
        request
    };

    // TV series add: the real insert trigger; the whole show is collected.
    h.clear();
    h.sql("INSERT INTO series(id,title,year,tvdb_id,path)VALUES(8,'Brightwater',2021,8001,'/tv/Brightwater');")
        .await;
    drain(&h).await;
    let request = only(&h);
    assert_eq!(request.target, "/sync/collection");
    assert_eq!(request.json(), json!({"shows":[{"ids":{"tvdb":8001}}]}));
    assert_eq!(last_delivery(&h).await, ("delivered".into(), String::new()));

    // TV and movie owner deletion, movie file deletion: removals by series or movie identity.
    for (domain, kind, payload, body) in [
        (
            MediaDomain::Tv,
            K::Delete,
            deleted_owner(MediaDomain::Tv),
            json!({"shows":[{"ids":{"tvdb":7001}}]}),
        ),
        (
            MediaDomain::Movies,
            K::FileDelete,
            json!({"path":"/movies/Quillmoor/q.mkv","reason":"Manual"}),
            json!({"movies":[{"ids":{"tmdb":9007}}]}),
        ),
        (
            MediaDomain::Movies,
            K::Delete,
            deleted_owner(MediaDomain::Movies),
            json!({"movies":[{"ids":{"tmdb":9007}}]}),
        ),
    ] {
        h.clear();
        events::emit(&c, kind, Scope::Domain(domain), Some(7), &payload)
            .await
            .unwrap()
            .expect("the trigger is enabled");
        drain(&h).await;
        let request = only(&h);
        assert_eq!(
            request.target, "/sync/collection/remove",
            "{domain:?} {kind:?}"
        );
        assert_eq!(request.json(), body, "{domain:?} {kind:?}");
        assert_eq!(last_delivery(&h).await, ("delivered".into(), String::new()));
    }

    // A file retired by an upgrade is not removed: the replacement's import collects it again.
    h.clear();
    events::emit(
        &c,
        K::FileDelete,
        Scope::Domain(MediaDomain::Movies),
        Some(7),
        &json!({"path":"/movies/Quillmoor/old.mkv","reason":"Upgrade"}),
    )
    .await
    .unwrap()
    .unwrap();
    let before = h
        .count("SELECT count(*) FROM notification_deliveries WHERE state='delivered'")
        .await;
    drain(&h).await;
    assert!(h.seen().is_empty());
    assert_eq!(last_delivery(&h).await, ("delivered".into(), String::new()));
    assert_eq!(
        h.count("SELECT count(*) FROM notification_deliveries WHERE state='delivered'")
            .await,
        before + 1,
        "the upgrade retirement was delivered, without a request"
    );

    // Trakt naming an unknown item, or removing more than was addressed, is not a receipt.
    for answer in [
        json!({"deleted":{"movies":0},"not_found":{"movies":[{"ids":{"tmdb":9007}}]}}),
        json!({"deleted":{"movies":2},"not_found":none}),
    ] {
        h.fake.trakt.lock().unwrap().removed = Some(answer);
        events::emit(
            &c,
            K::Delete,
            Scope::Domain(MediaDomain::Movies),
            Some(7),
            &deleted_owner(MediaDomain::Movies),
        )
        .await
        .unwrap()
        .unwrap();
        drain(&h).await;
        assert_eq!(
            last_delivery(&h).await,
            ("failed".into(), "invalid_receipt".into())
        );
    }
}

/// A grant belongs to the application that approved it: saving a new client ID ends the
/// connection (and any pending authorization), while other edits keep it. A draft that edits the
/// static token is tested with that token, not the saved connection's.
#[tokio::test]
async fn trakt_app_change_ends_the_connection_and_drafts_test_their_own_token() {
    let h = harness().await;
    trakt_library(&h).await;
    let id = trakt_notification(
        &h,
        json!({"client_id":"fixture-app","access_token":"fixture-user"}),
    )
    .await;
    connect_trakt(&h, &id).await;
    let edit = |n: &Value, secrets: Value| {
        let mut e = n.clone();
        for k in SERVER_FIELDS {
            e.as_object_mut().unwrap().remove(k);
        }
        e["secrets"] = secrets;
        e
    };
    let (_, read) = h
        .call("GET", &format!("/api/v1/notifications/{id}"), json!(null))
        .await;
    let mut renamed = edit(&read, json!({}));
    renamed["name"] = json!("Trakt renamed");
    let (code, saved) = h
        .call("PUT", &format!("/api/v1/notifications/{id}"), renamed)
        .await;
    assert_eq!(code, 200, "{saved}");
    assert_eq!(saved["authorization"], "connected", "{saved}");

    h.clear();
    let draft = edit(&saved, json!({"access_token":"draft-user"}));
    let (code, tested) = h
        .call(
            "POST",
            "/api/v1/notifications/test",
            json!({"existing_id":id,"draft":draft}),
        )
        .await;
    assert_eq!(code, 200, "{tested}");
    // One test per configured domain, each with the draft's token.
    let tested_with = bearers(&h, "/users/settings");
    assert!(!tested_with.is_empty());
    assert!(
        tested_with.iter().all(|b| b == "Bearer draft-user"),
        "{tested_with:?}"
    );

    // A pending reauthorization is ended too.
    let (code, _) = authorization(&h, "POST", &id, "").await;
    assert_eq!(code, 201);
    let (code, changed) = h
        .call(
            "PUT",
            &format!("/api/v1/notifications/{id}"),
            edit(&saved, json!({"client_id":"other-app"})),
        )
        .await;
    assert_eq!(code, 200, "{changed}");
    assert_eq!(changed["authorization"], "none", "{changed}");
    assert_eq!(
        h.count("SELECT (SELECT count(*) FROM notification_oauth_connections)+(SELECT count(*) FROM notification_oauth_sessions)")
            .await,
        0
    );
    h.clear();
    movie_import(&h).await;
    drain(&h).await;
    assert_eq!(bearers(&h, "/sync/collection"), vec!["Bearer fixture-user"]);
    let sent = h.seen();
    let collect = sent
        .iter()
        .find(|r| r.target == "/sync/collection")
        .unwrap();
    assert_eq!(collect.headers["trakt-api-key"], "other-app");
}

/// A save that changes the application while a device authorization is starting wins: the code
/// issued to the previous application is not stored as a pending authorization.
#[tokio::test]
async fn trakt_app_change_during_a_start_ends_that_start() {
    let h = harness().await;
    trakt_library(&h).await;
    let id = trakt_notification(&h, json!({"client_id":"fixture-app"})).await;
    let (_, read) = h
        .call("GET", &format!("/api/v1/notifications/{id}"), json!(null))
        .await;
    let mut changed = read.clone();
    for k in SERVER_FIELDS {
        changed.as_object_mut().unwrap().remove(k);
    }
    changed["secrets"] = json!({"client_id":"other-app"});
    h.fake.trakt.lock().unwrap().device_delay = std::time::Duration::from_millis(500);
    let start = authorization(&h, "POST", &id, "");
    let save = async {
        tokio::time::sleep(std::time::Duration::from_millis(150)).await;
        h.call("PUT", &format!("/api/v1/notifications/{id}"), changed)
            .await
    };
    let ((code, started), (saved, body)) = tokio::join!(start, save);
    assert_eq!(saved, 200, "{body}");
    assert_eq!(trakt_requests(&h, "/oauth/device/code").len(), 1);
    assert_eq!(code, 409, "{started}");
    assert_eq!(
        started["error"]["code"], "notification_changed",
        "{started}"
    );
    assert_eq!(
        h.count("SELECT count(*) FROM notification_oauth_sessions")
            .await,
        0
    );
    let (_, status) = authorization(&h, "GET", &id, "").await;
    assert_eq!(status["state"], "none", "{status}");
}

/// Collection writes are not commutative: a removal that follows an add waits while the add (and
/// its retries) is pending, so a retried add never lands after it. An event Trakt ignores needs
/// no token, so it is delivered even while the connection awaits reconnection.
#[tokio::test]
async fn trakt_collection_writes_keep_event_order_and_ignored_events_need_no_token() {
    use events::{EventKind as K, Scope};
    use hrrdarr::api::MediaDomain;
    let h = harness().await;
    trakt_library(&h).await;
    let mut triggers = json!({"on_movie_file_delete_for_upgrade":true});
    for event in ["import", "file_delete"] {
        for key in trigger_keys("movies", event) {
            triggers[*key] = json!(true);
        }
    }
    let (code, saved) = h
        .call(
            "POST",
            "/api/v1/notifications",
            input(
                "Trakt",
                "trakt",
                json!({}),
                json!({"client_id":"fixture-app","access_token":"fixture-user"}),
                json!({"movies":{"triggers":triggers}}),
            ),
        )
        .await;
    assert_eq!(code, 201, "{saved}");
    let id = saved["id"].as_str().unwrap().to_owned();
    let none = json!({"movies":[],"shows":[],"seasons":[],"episodes":[],"people":[]});
    {
        let mut t = h.fake.trakt.lock().unwrap();
        t.removed = Some(json!({"deleted":{"movies":1},"not_found":none}));
        t.collect_status = Some(503);
    }
    let c = h.db.connect().await.unwrap();
    h.clear();
    movie_import(&h).await;
    h.pump().await;
    assert_eq!(trakt_requests(&h, "/sync/collection").len(), 1);
    events::emit(
        &c,
        K::FileDelete,
        Scope::Domain(MediaDomain::Movies),
        Some(7),
        &json!({"path":"/movies/Quillmoor/q.mkv","reason":"Manual"}),
    )
    .await
    .unwrap()
    .unwrap();
    for _ in 0..3 {
        h.pump().await;
    }
    assert!(
        trakt_requests(&h, "/sync/collection/remove").is_empty(),
        "the removal waits for the add it follows"
    );

    h.fake.trakt.lock().unwrap().collect_status = None;
    h.clear();
    h.sql("UPDATE notification_deliveries SET next_attempt_at=0")
        .await;
    drain(&h).await;
    let order: Vec<String> = h
        .seen()
        .iter()
        .map(|r| r.target.clone())
        .filter(|t| t.starts_with("/sync/"))
        .collect();
    assert_eq!(order, ["/sync/collection", "/sync/collection/remove"]);
    assert_eq!(
        h.count("SELECT count(*) FROM notification_deliveries WHERE state!='delivered'")
            .await,
        0
    );

    // An upgrade retirement sends nothing, so a connection awaiting reconnection cannot fail it.
    connect_trakt(&h, &id).await;
    h.sql("UPDATE notification_oauth_connections SET state='reconnect_required',reason='refresh_rejected',credentials=NULL,expires_at=NULL,refresh_after=NULL,revision=revision+1")
        .await;
    h.clear();
    events::emit(
        &c,
        K::FileDelete,
        Scope::Domain(MediaDomain::Movies),
        Some(7),
        &json!({"path":"/movies/Quillmoor/old.mkv","reason":"Upgrade"}),
    )
    .await
    .unwrap()
    .unwrap();
    drain(&h).await;
    assert!(h.seen().is_empty(), "{:?}", h.seen());
    assert_eq!(last_delivery(&h).await, ("delivered".into(), String::new()));
}

/// Owner deletions say whether the removal deleted the owner's files (Sonarr's and Radarr's
/// `deletedFiles`): only a movie retired by a file-removing list cleanup (its effect raises
/// `files_retiring` around the delete) did. A manual removal while that cleanup is still running,
/// a plain removal and every series removal did not. A delete describes the removed owner from
/// its snapshot, even when its id already names a new owner.
#[tokio::test]
async fn owner_deletions_report_whether_their_files_were_deleted() {
    let h = harness().await;
    h.sql("INSERT INTO series(id,title,path)VALUES(7,'Zephyrine','/tv/Zephyrine');\
           INSERT INTO movie_metadata(id,tmdb_id,title,year)VALUES(7,9007,'Quillmoor',2001),(8,9008,'Kept',2002),(9,9009,'Midway',2003),(10,9010,'Newcomer',2004);\
           INSERT INTO movies(id,metadata_id,path)VALUES(7,7,'/movies/Quillmoor'),(8,8,'/movies/Kept'),(9,9,'/movies/Midway');")
        .await;
    let (code, body) = h
        .call(
            "POST",
            "/api/v1/notifications",
            input(
                "Deletes",
                "webhook",
                json!({"url":format!("{}/deletes", h.fake_base)}),
                json!({}),
                both(
                    json!({"on_series_delete":true}),
                    json!({"on_movie_delete":true}),
                ),
            ),
        )
        .await;
    assert_eq!(code, 201, "{body}");
    // 7 is retired by the cleanup itself; 9 is removed by hand while its cleanup still runs.
    h.sql("INSERT INTO list_cleanup_effects(media_type,generation,owner_id,external_id,list_id,mode,result,files_retiring)\
           VALUES('movies',1,7,9007,'00000000-0000-4000-8000-000000000001','remove_delete_files','running',1),\
                 ('movies',1,9,9009,'00000000-0000-4000-8000-000000000001','remove_delete_files','running',0);\
           DELETE FROM movies WHERE id IN (7,8,9); DELETE FROM series WHERE id=7;\
           INSERT INTO movies(id,metadata_id,path)VALUES(8,10,'/movies/Newcomer');")
        .await;
    drain(&h).await;
    let mut deleted: Vec<(String, String, Value)> = h
        .seen()
        .iter()
        .map(|r| r.json())
        .map(|j| {
            let owner = if j["movie"].is_object() {
                &j["movie"]
            } else {
                &j["series"]
            };
            (
                owner["title"].as_str().unwrap().to_owned(),
                owner["folderPath"]
                    .as_str()
                    .or(owner["path"].as_str())
                    .unwrap_or_default()
                    .to_owned(),
                j["deletedFiles"].clone(),
            )
        })
        .collect();
    deleted.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(
        deleted,
        vec![
            ("Kept".into(), "/movies/Kept".into(), json!(false)),
            ("Midway".into(), "/movies/Midway".into(), json!(false)),
            ("Quillmoor".into(), "/movies/Quillmoor".into(), json!(true)),
            ("Zephyrine".into(), "/tv/Zephyrine".into(), json!(false)),
        ]
    );
}

// X (Twitter) account authorization: the authorization code grant with PKCE, completed from the
// browser redirect, and single-use refresh rotation. Only the fake token endpoint is contacted.
const X_REDIRECT: &str = "https://hrrdarr.example/";
const X_SCOPE: fn() -> Value = || tv_only(json!({"on_series_add":true}));

async fn x_notification(h: &Harness, settings: Value, secrets: Value) -> String {
    let mut all = json!({"recipient_id":"42","redirect_uri":X_REDIRECT});
    for (k, v) in settings.as_object().unwrap() {
        all[k] = v.clone();
    }
    let (code, saved) = h
        .call(
            "POST",
            "/api/v1/notifications",
            input("X", "twitter", all, secrets, X_SCOPE()),
        )
        .await;
    assert_eq!(code, 201, "{saved}");
    assert_eq!(saved["authorization"], "none", "{saved}");
    saved["id"].as_str().unwrap().to_owned()
}
/// The authorization address's query, from a started status.
fn x_authorize_query(started: &Value) -> HashMap<String, String> {
    let url = url::Url::parse(started["session"]["verification_url"].as_str().unwrap()).unwrap();
    assert_eq!(url.origin().ascii_serialization(), "https://x.com");
    assert_eq!(url.path(), "/i/oauth2/authorize");
    url.query_pairs().into_owned().collect()
}
/// Starts an authorization and lets the fake approve it: the code X would put in the redirect.
async fn x_start(h: &Harness, id: &str, code: &str) -> HashMap<String, String> {
    let (status, started) = authorization(h, "POST", id, "").await;
    assert_eq!(status, 201, "{started}");
    let query = x_authorize_query(&started);
    h.fake
        .x
        .lock()
        .unwrap()
        .codes
        .insert(code.to_owned(), query["code_challenge"].clone());
    query
}
async fn x_complete(h: &Harness, state: &str, code: &str) -> (u16, Value) {
    h.call(
        "POST",
        "/api/v1/notifications/authorization/complete",
        json!({"state":state,"code":code}),
    )
    .await
}
async fn connect_x(h: &Harness, id: &str) -> Value {
    let query = x_start(h, id, "X-CODE").await;
    let (code, status) = x_complete(h, &query["state"], "X-CODE").await;
    assert_eq!(code, 200, "{status}");
    assert_eq!(status["state"], "connected", "{status}");
    status
}
/// Adds one series: its insert trigger records a series-added event for delivery.
async fn x_event(h: &Harness, series: i64) {
    h.sql(&format!(
        "INSERT INTO series(id,title,year,path)VALUES({series},'Cartoon {series}',2020,'/tv/c{series}')"
    ))
    .await;
}
fn x_dm_bearers(h: &Harness) -> Vec<String> {
    bearers(h, "/2/dm_conversations/with/42/messages")
}
fn x_token_requests(h: &Harness) -> Vec<Captured> {
    trakt_requests(h, "/2/oauth2/token")
}
async fn assert_x_secrets_stay_sealed(h: &Harness, id: &str) {
    for (_, body) in [
        h.call("GET", "/api/v1/notifications", json!(null)).await,
        authorization(h, "GET", id, "").await,
        h.call("GET", "/api/v1/notifications/deliveries", json!(null))
            .await,
    ] {
        let text = body.to_string();
        assert!(!text.contains("SECRET"), "{body}");
    }
    let c = h.db.connect().await.unwrap();
    for sql in [
        "SELECT coalesce(credentials,x'') FROM notification_oauth_connections",
        "SELECT coalesce(device_code,x'') FROM notification_oauth_sessions",
    ] {
        let mut rows = c.query(sql, ()).await.unwrap();
        while let Some(r) = rows.next().await.unwrap() {
            let blob: Vec<u8> = r.get(0).unwrap();
            assert!(
                !blob.windows(6).any(|w| w == b"SECRET"),
                "plaintext token stored"
            );
        }
    }
}

#[tokio::test]
async fn x_redirect_authorization_connects_once_and_deliveries_use_the_connection() {
    let h = harness().await;
    let id = x_notification(&h, json!({}), json!({"client_id":"x-app"})).await;
    // Without a connection or a static token there is nothing to send with.
    x_event(&h, 1).await;
    drain(&h).await;
    assert_eq!(
        last_delivery(&h).await,
        ("failed".into(), "missing_credentials".into())
    );

    // Starting contacts nothing: the address carries the S256 challenge, never the verifier.
    let (code, started) = authorization(&h, "POST", &id, "").await;
    assert_eq!(code, 201, "{started}");
    assert_eq!(started["method"], "redirect");
    assert_eq!(started["state"], "none");
    assert_eq!(started["session"]["status"], "pending");
    assert_eq!(started["session"]["user_code"], "browser");
    let query = x_authorize_query(&started);
    assert_eq!(query["response_type"], "code");
    assert_eq!(query["client_id"], "x-app");
    assert_eq!(query["redirect_uri"], X_REDIRECT);
    assert_eq!(
        query["scope"],
        "dm.write tweet.read users.read offline.access"
    );
    assert_eq!(query["code_challenge_method"], "S256");
    assert_eq!(query["state"].len(), 96);
    assert!(query["state"].starts_with(&id.replace('-', "")));
    // Polling only reports: X is never asked.
    let (_, polled) = authorization(&h, "POST", &id, "/poll").await;
    assert_eq!(polled["session"]["status"], "pending", "{polled}");
    assert!(h.seen().is_empty(), "{:?}", h.seen());
    h.fake
        .x
        .lock()
        .unwrap()
        .codes
        .insert("X-CODE".into(), query["code_challenge"].clone());

    let (code, done) = x_complete(&h, &query["state"], "X-CODE").await;
    assert_eq!(code, 200, "{done}");
    assert_eq!(done["state"], "connected", "{done}");
    assert_eq!(done["session"]["status"], "approved", "{done}");
    assert_eq!(
        done["session"]["verification_url"],
        "https://x.com/i/oauth2/authorize"
    );
    assert!(done["expires_at"].as_i64().unwrap() > done["refresh_after"].as_i64().unwrap());
    let exchanged = x_token_requests(&h);
    assert_eq!(exchanged.len(), 1);
    let form = exchanged[0].form();
    assert_eq!(form["grant_type"], "authorization_code");
    assert_eq!(form["code"], "X-CODE");
    assert_eq!(form["redirect_uri"], X_REDIRECT);
    assert_eq!(form["client_id"], "x-app");
    assert!(!exchanged[0].headers.contains_key("authorization"));
    assert_eq!(
        read_notification(&h, &id).await["authorization"],
        "connected"
    );

    // The answer is single-use: a replay is refused without contacting X.
    let (code, replayed) = x_complete(&h, &query["state"], "X-CODE").await;
    assert_eq!(code, 400, "{replayed}");
    assert_eq!(replayed["error"]["code"], "authorization_state_invalid");
    assert_eq!(x_token_requests(&h).len(), 1);

    h.clear();
    x_event(&h, 2).await;
    drain(&h).await;
    assert_eq!(last_delivery(&h).await, ("delivered".into(), String::new()));
    assert_eq!(x_dm_bearers(&h), vec!["Bearer X-ACCESS-SECRET-1"]);
    let (code, tested) = h
        .call(
            "POST",
            &format!("/api/v1/notifications/{id}/test"),
            json!(null),
        )
        .await;
    assert_eq!(code, 200, "{tested}");
    assert_eq!(tested["results"][0]["status"], "delivered", "{tested}");
    assert_eq!(bearers(&h, "/2/users/me"), vec!["Bearer X-ACCESS-SECRET-1"]);
    assert!(x_token_requests(&h).is_empty());
    assert_x_secrets_stay_sealed(&h, &id).await;

    // A redirect URL is required before an authorization can start.
    let (code, bare) = h
        .call(
            "POST",
            "/api/v1/notifications",
            input(
                "X without callback",
                "twitter",
                json!({"recipient_id":"42"}),
                json!({"client_id":"x-app"}),
                X_SCOPE(),
            ),
        )
        .await;
    assert_eq!(code, 201, "{bare}");
    let bare = bare["id"].as_str().unwrap().to_owned();
    let (code, refused) = authorization(&h, "POST", &bare, "").await;
    assert_eq!(code, 400, "{refused}");
    assert!(
        h.count(&format!(
            "SELECT count(*) FROM notification_oauth_sessions WHERE notification_id='{bare}'"
        ))
        .await
            == 0
    );
}

#[tokio::test]
async fn x_bad_replayed_or_expired_states_are_refused_without_contacting_x() {
    let h = harness().await;
    let id = x_notification(&h, json!({}), json!({"client_id":"x-app"})).await;
    let trakt = trakt_notification(&h, json!({"client_id":"fixture-app"})).await;
    let query = x_start(&h, &id, "X-CODE").await;
    let state = query["state"].clone();
    let refused = |answer: (u16, Value)| {
        assert_eq!(answer.0, 400, "{}", answer.1);
        assert_eq!(answer.1["error"]["code"], "authorization_state_invalid");
    };
    // Another nonce for the same notification, a state naming another notification (a Trakt
    // one), a list-shaped state, and malformed answers.
    let other_nonce = format!("{}{}", &state[..32], "0".repeat(64));
    let for_trakt = format!("{}{}", trakt.replace('-', ""), &state[32..]);
    for bad in [
        other_nonce.as_str(),
        for_trakt.as_str(),
        &state[..64],
        "",
        &format!("{state}0"),
    ] {
        refused(x_complete(&h, bad, "X-CODE").await);
    }
    refused(x_complete(&h, &state, "").await);
    refused(x_complete(&h, &state, "bad code").await);
    let (code, _) = h
        .call(
            "POST",
            "/api/v1/notifications/authorization/complete",
            json!({"state":state,"code":"X-CODE","extra":1}),
        )
        .await;
    assert_eq!(code, 400);
    assert!(x_token_requests(&h).is_empty());
    let (_, status) = authorization(&h, "GET", &id, "").await;
    assert_eq!(status["session"]["status"], "pending", "{status}");

    // An expired session is refused, and the next status read records the expiry.
    h.sql("UPDATE notification_oauth_sessions SET expires_at=1")
        .await;
    refused(x_complete(&h, &state, "X-CODE").await);
    let (_, status) = authorization(&h, "POST", &id, "/poll").await;
    assert_eq!(status["session"]["status"], "expired", "{status}");
    assert_eq!(status["state"], "none", "{status}");
    assert!(x_token_requests(&h).is_empty());

    // A restart replaces the session: the earlier state is no longer accepted.
    let first = x_start(&h, &id, "X-CODE").await["state"].clone();
    let second = x_start(&h, &id, "X-CODE-2").await["state"].clone();
    assert_ne!(first, second);
    refused(x_complete(&h, &first, "X-CODE").await);
    // A completion whose claim went stale lost its outcome: the session fails and its answer is
    // never exchanged.
    h.sql("UPDATE notification_oauth_sessions SET poll_claimed_at=1")
        .await;
    refused(x_complete(&h, &second, "X-CODE-2").await);
    let (_, status) = authorization(&h, "GET", &id, "").await;
    assert_eq!(status["session"]["status"], "failed", "{status}");
    assert_eq!(status["session"]["error_code"], "completion_interrupted");
    assert!(x_token_requests(&h).is_empty());
    // A status poll finalizes a stale completion claim too, so the panel stops offering approval
    // without a replayed answer; a fresh claim stays pending.
    let third = x_start(&h, &id, "X-CODE-4").await["state"].clone();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    h.sql(&format!(
        "UPDATE notification_oauth_sessions SET poll_claimed_at={now}"
    ))
    .await;
    let (_, status) = authorization(&h, "POST", &id, "/poll").await;
    assert_eq!(status["session"]["status"], "pending", "{status}");
    h.sql("UPDATE notification_oauth_sessions SET poll_claimed_at=1")
        .await;
    let (_, status) = authorization(&h, "POST", &id, "/poll").await;
    assert_eq!(status["session"]["status"], "failed", "{status}");
    assert_eq!(status["session"]["error_code"], "completion_interrupted");
    refused(x_complete(&h, &third, "X-CODE-4").await);
    assert!(x_token_requests(&h).is_empty());

    // X refuses a code (expired after 30 s, say): the session fails and the state is spent.
    let state = x_start(&h, &id, "X-CODE-3").await["state"].clone();
    let (code, failed) = x_complete(&h, &state, "X-CODE-WRONG").await;
    assert_eq!(code, 200, "{failed}");
    assert_eq!(failed["state"], "none", "{failed}");
    assert_eq!(failed["session"]["status"], "failed", "{failed}");
    assert_eq!(failed["session"]["error_code"], "code_rejected");
    assert_eq!(x_token_requests(&h).len(), 1);
    refused(x_complete(&h, &state, "X-CODE-3").await);
    assert_eq!(x_token_requests(&h).len(), 1);
    assert!(!failed.to_string().contains("SECRET"));
}

#[tokio::test]
async fn x_concurrent_completions_of_one_answer_exchange_its_code_once() {
    let h = harness().await;
    let id = x_notification(&h, json!({}), json!({"client_id":"x-app"})).await;
    let query = x_start(&h, &id, "X-CODE").await;
    // Both callers read the same pending session while the first exchange is still in flight.
    h.fake.x.lock().unwrap().refresh_delay = std::time::Duration::from_millis(300);
    let (a, b) = tokio::join!(
        x_complete(&h, &query["state"], "X-CODE"),
        x_complete(&h, &query["state"], "X-CODE")
    );
    let mut codes = [a.0, b.0];
    codes.sort_unstable();
    assert_eq!(codes, [200, 400], "{} {}", a.1, b.1);
    let connected = if a.0 == 200 { &a.1 } else { &b.1 };
    assert_eq!(connected["state"], "connected", "{connected}");
    assert_eq!(x_token_requests(&h).len(), 1);
    let (_, status) = authorization(&h, "GET", &id, "").await;
    assert_eq!(status["state"], "connected", "{status}");
}

#[tokio::test]
async fn x_due_token_is_refreshed_once_for_concurrent_sends_by_a_confidential_client() {
    let h = harness().await;
    let id = x_notification(
        &h,
        json!({}),
        json!({"client_id":"x-app","client_secret":"x-secret"}),
    )
    .await;
    connect_x(&h, &id).await;
    // A confidential client authenticates with Basic and sends no client_id.
    let exchange = &x_token_requests(&h)[0];
    assert!(exchange.headers["authorization"].starts_with("Basic "));
    assert!(!exchange.form().contains_key("client_id"));
    h.clear();
    h.fake.x.lock().unwrap().refresh_delay = std::time::Duration::from_millis(300);
    h.sql("UPDATE notification_oauth_connections SET refresh_after=0,revision=revision+1")
        .await;
    let path = format!("/api/v1/notifications/{id}/test");
    let (a, b, c, d) = tokio::join!(
        h.call("POST", &path, json!(null)),
        h.call("POST", &path, json!(null)),
        h.call("POST", &path, json!(null)),
        h.call("POST", &path, json!(null))
    );
    for (code, result) in [a, b, c, d] {
        assert_eq!(code, 200, "{result}");
        assert_eq!(result["results"][0]["status"], "delivered", "{result}");
    }
    let refreshes = x_token_requests(&h);
    assert_eq!(refreshes.len(), 1);
    let form = refreshes[0].form();
    assert_eq!(form["grant_type"], "refresh_token");
    assert_eq!(form["refresh_token"], "X-REFRESH-SECRET-1");
    assert_eq!(
        bearers(&h, "/2/users/me"),
        vec!["Bearer X-ACCESS-SECRET-2"; 4]
    );
    let (_, status) = authorization(&h, "GET", &id, "").await;
    assert_eq!(status["state"], "connected", "{status}");
    assert!(status["refreshed_at"].is_i64(), "{status}");

    // The replacement is stored: the next delivery sends with it and does not refresh.
    h.clear();
    x_event(&h, 1).await;
    drain(&h).await;
    assert_eq!(last_delivery(&h).await, ("delivered".into(), String::new()));
    assert_eq!(x_dm_bearers(&h), vec!["Bearer X-ACCESS-SECRET-2"]);
    assert!(x_token_requests(&h).is_empty());
    assert_x_secrets_stay_sealed(&h, &id).await;
}

#[tokio::test]
async fn x_connection_refreshes_after_its_callback_url_is_cleared_but_cannot_be_restarted() {
    let h = harness().await;
    let id = x_notification(&h, json!({}), json!({"client_id":"x-app"})).await;
    connect_x(&h, &id).await;
    // The callback URL is optional once connected: clearing it keeps the connection.
    let mut cleared = read_notification(&h, &id).await;
    for k in SERVER_FIELDS {
        cleared.as_object_mut().unwrap().remove(k);
    }
    cleared["settings"]["redirect_uri"] = json!("");
    cleared["secrets"] = json!({});
    let (code, saved) = h
        .call("PUT", &format!("/api/v1/notifications/{id}"), cleared)
        .await;
    assert_eq!(code, 200, "{saved}");
    assert_eq!(saved["authorization"], "connected", "{saved}");

    // A due token is still renewed: a refresh sends no callback URL.
    h.clear();
    h.sql("UPDATE notification_oauth_connections SET refresh_after=0,revision=revision+1")
        .await;
    x_event(&h, 1).await;
    drain(&h).await;
    assert_eq!(last_delivery(&h).await, ("delivered".into(), String::new()));
    let refreshes = x_token_requests(&h);
    assert_eq!(refreshes.len(), 1);
    assert_eq!(refreshes[0].form()["grant_type"], "refresh_token");
    assert!(!refreshes[0].form().contains_key("redirect_uri"));
    assert_eq!(x_dm_bearers(&h), vec!["Bearer X-ACCESS-SECRET-2"]);

    // Starting a new authorization still needs the callback URL it would be issued for.
    let (code, refused) = authorization(&h, "POST", &id, "").await;
    assert_eq!(code, 400, "{refused}");
    let (_, status) = authorization(&h, "GET", &id, "").await;
    assert_eq!(status["state"], "connected", "{status}");
}

#[tokio::test]
async fn x_lost_or_refused_refreshes_require_reconnect_and_are_never_replayed() {
    let h = harness().await;
    let id = x_notification(&h, json!({}), json!({"client_id":"x-app"})).await;
    let mut series = 0;
    for (status, reason) in [
        (502, "refresh_ambiguous"),
        (400, "refresh_rejected"),
        (0, "refresh_interrupted"),
    ] {
        connect_x(&h, &id).await;
        h.clear();
        h.fake.x.lock().unwrap().refresh_status = status;
        if status == 0 {
            h.sql("UPDATE notification_oauth_connections SET state='refreshing',refresh_claimed_at=1,revision=revision+1")
                .await;
        } else {
            h.sql("UPDATE notification_oauth_connections SET refresh_after=0,revision=revision+1")
                .await;
        }
        series += 1;
        x_event(&h, series).await;
        drain(&h).await;
        assert_eq!(
            last_delivery(&h).await,
            ("failed".into(), "reconnect_required".into()),
            "{reason}"
        );
        assert!(x_dm_bearers(&h).is_empty(), "{reason}");
        let (_, state) = authorization(&h, "GET", &id, "").await;
        assert_eq!(state["state"], "reconnect_required", "{state}");
        assert_eq!(state["reason"], reason, "{state}");
        assert_eq!(
            h.count(
                "SELECT count(*) FROM notification_oauth_connections WHERE credentials IS NULL"
            )
            .await,
            1
        );
        let refreshes = x_token_requests(&h).len();
        assert_eq!(refreshes, usize::from(status != 0), "{reason}");
        // Nothing is replayed: a later delivery fails the same way without contacting X.
        series += 1;
        x_event(&h, series).await;
        drain(&h).await;
        assert_eq!(
            last_delivery(&h).await,
            ("failed".into(), "reconnect_required".into())
        );
        assert_eq!(x_token_requests(&h).len(), refreshes);
        assert!(x_dm_bearers(&h).is_empty());
        assert_x_secrets_stay_sealed(&h, &id).await;
        h.fake.x.lock().unwrap().refresh_status = 200;
    }
}

#[tokio::test]
async fn x_app_or_delivery_change_ends_the_connection_and_the_static_token_applies_without_one() {
    let h = harness().await;
    let id = x_notification(
        &h,
        json!({}),
        json!({"client_id":"x-app","access_token":"fixture-user"}),
    )
    .await;
    x_event(&h, 1).await;
    drain(&h).await;
    assert_eq!(x_dm_bearers(&h), vec!["Bearer fixture-user"]);
    connect_x(&h, &id).await;
    let edit = |n: &Value, settings: Option<Value>, secrets: Value| {
        let mut e = n.clone();
        for k in SERVER_FIELDS {
            e.as_object_mut().unwrap().remove(k);
        }
        if let Some(settings) = settings {
            for (k, v) in settings.as_object().unwrap() {
                e["settings"][k] = v.clone();
            }
        }
        e["secrets"] = secrets;
        e
    };
    let save = |body: Value| {
        let h = &h;
        let id = id.clone();
        async move {
            let (code, saved) = h
                .call("PUT", &format!("/api/v1/notifications/{id}"), body)
                .await;
            assert_eq!(code, 200, "{saved}");
            saved
        }
    };
    let grants = || {
        h.count("SELECT (SELECT count(*) FROM notification_oauth_connections)+(SELECT count(*) FROM notification_oauth_sessions)")
    };
    // A rename keeps the connection.
    let mut renamed = edit(&read_notification(&h, &id).await, None, json!({}));
    renamed["name"] = json!("X renamed");
    let saved = save(renamed).await;
    assert_eq!(saved["authorization"], "connected", "{saved}");

    // A draft that switches to public posting tests with what it would send once saved: the
    // grant's scopes cover direct messages only, so the static token.
    h.clear();
    let draft = edit(
        &saved,
        Some(json!({"delivery":"public","recipient_id":""})),
        json!({}),
    );
    let (code, tested) = h
        .call(
            "POST",
            "/api/v1/notifications/test",
            json!({"existing_id":id,"draft":draft}),
        )
        .await;
    assert_eq!(code, 200, "{tested}");
    assert_eq!(bearers(&h, "/2/users/me"), vec!["Bearer fixture-user"]);
    // The same draft with the saved delivery mode tests with the connection.
    h.clear();
    let (code, tested) = h
        .call(
            "POST",
            "/api/v1/notifications/test",
            json!({"existing_id":id,"draft":edit(&saved, None, json!({}))}),
        )
        .await;
    assert_eq!(code, 200, "{tested}");
    assert_eq!(bearers(&h, "/2/users/me"), vec!["Bearer X-ACCESS-SECRET-1"]);

    // A new callback URL ends a pending reauthorization, not the connection.
    let state = x_start(&h, &id, "X-CODE-2").await["state"].clone();
    let saved = save(edit(
        &read_notification(&h, &id).await,
        Some(json!({"redirect_uri":"https://other.example/"})),
        json!({}),
    ))
    .await;
    assert_eq!(saved["authorization"], "connected", "{saved}");
    assert_eq!(
        h.count("SELECT count(*) FROM notification_oauth_sessions")
            .await,
        0
    );
    let (code, _) = x_complete(&h, &state, "X-CODE-2").await;
    assert_eq!(code, 400);

    // A new client ID ends the connection and any pending authorization.
    let saved = save(edit(
        &saved,
        Some(json!({"redirect_uri":X_REDIRECT})),
        json!({}),
    ))
    .await;
    x_start(&h, &id, "X-CODE-3").await;
    let changed = save(edit(&saved, None, json!({"client_id":"x-other"}))).await;
    assert_eq!(changed["authorization"], "none", "{changed}");
    assert_eq!(grants().await, 0);
    h.clear();
    x_event(&h, 2).await;
    drain(&h).await;
    assert_eq!(x_dm_bearers(&h), vec!["Bearer fixture-user"]);

    // A new delivery mode ends it too: the grant's scopes were for the old one.
    let saved = save(edit(&changed, None, json!({"client_id":"x-app"}))).await;
    connect_x(&h, &id).await;
    let public = save(edit(
        &saved,
        Some(json!({"delivery":"public","recipient_id":""})),
        json!({}),
    ))
    .await;
    assert_eq!(public["authorization"], "none", "{public}");
    assert_eq!(grants().await, 0);

    // Disconnect returns to the static token; deleting the notification removes its grant.
    let saved = save(edit(
        &public,
        Some(json!({"delivery":"direct","recipient_id":"42"})),
        json!({}),
    ))
    .await;
    connect_x(&h, &id).await;
    let (code, disconnected) = authorization(&h, "DELETE", &id, "").await;
    assert_eq!(code, 200, "{disconnected}");
    assert_eq!(disconnected["state"], "none");
    h.clear();
    x_event(&h, 3).await;
    drain(&h).await;
    assert_eq!(x_dm_bearers(&h), vec!["Bearer fixture-user"]);
    assert_eq!(saved["authorization"], "none");
    connect_x(&h, &id).await;
    let (code, _) = h
        .call(
            "DELETE",
            &format!("/api/v1/notifications/{id}"),
            json!(null),
        )
        .await;
    assert_eq!(code, 204);
    assert_eq!(grants().await, 0);
}
