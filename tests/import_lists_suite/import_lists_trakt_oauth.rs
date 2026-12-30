//! Trakt device authorization and single-use refresh-token rotation (#71) against an owned,
//! stateful in-process Trakt fake on loopback: device code issue and polling statuses, token
//! rotation that invalidates the presented refresh token, bearer checks on private lists, and every
//! request recorded. The live Trakt service is never contacted.
use super::import_lists_support;
use axum::{
    Json, Router,
    body::Bytes,
    extract::{Path, State},
    http::{HeaderMap, StatusCode, Uri},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use hrrdarr::{
    db::Database,
    import_lists::{self, authorization},
    notifications::transport::Transport,
    providers::CredentialKey,
};
use import_lists_support::{Harness, KEY_HEX};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    sync::{Arc, Mutex},
    time::Duration,
};

const CLIENT_ID: &str = "trakt-client-id-71";
const CLIENT_SECRET: &str = "trakt-CLIENT-SECRET-71";
const STATIC_TOKEN: &str = "STATIC-TOKEN-SECRET-71";
/// Every credential-shaped value the fake issues carries one of these markers.
const SECRET_MARKERS: &[&str] = &[
    "ACCESS-TOKEN-SECRET",
    "REFRESH-TOKEN-SECRET",
    "DEVICE-CODE-SECRET",
    "SECRET-BODY",
    CLIENT_SECRET,
    STATIC_TOKEN,
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum RefreshMode {
    Rotate,
    /// `400 invalid_grant` without consuming anything.
    Reject,
    /// Consumes the token, then answers `502`.
    ConsumeThen502,
    /// Consumes the token, then answers `200` with an unreadable body.
    ConsumeThenGarbage,
}

#[derive(Clone)]
struct Seen {
    method: String,
    path: String,
    headers: HashMap<String, String>,
    body: String,
}

struct FakeState {
    device_interval: i64,
    device_expires_in: i64,
    devices: u32,
    poll_script: VecDeque<u16>,
    token_lifetime: i64,
    issued: u32,
    access: HashSet<String>,
    refresh: HashSet<String>,
    refresh_mode: RefreshMode,
    refresh_delay: Duration,
    /// How long device-code creation takes to answer (after being recorded).
    device_delay: Duration,
    /// When set, device polls and refreshes are recorded (and decided) on arrival but only answer
    /// once the test releases them: deterministic in-flight windows, independent of load.
    hold_polls: Option<Arc<tokio::sync::Notify>>,
    hold_refresh: Option<Arc<tokio::sync::Notify>>,
    refresh_presented: Vec<String>,
    /// Every private-list read answers 401 (a revoked grant or a list the account cannot read).
    reject_lists: bool,
    seen: Vec<Seen>,
}

#[derive(Clone)]
struct Trakt(Arc<Mutex<FakeState>>);
impl Trakt {
    fn new() -> Self {
        Self(Arc::new(Mutex::new(FakeState {
            device_interval: 1,
            device_expires_in: 600,
            devices: 0,
            poll_script: VecDeque::new(),
            token_lifetime: 7200,
            issued: 0,
            access: HashSet::new(),
            refresh: HashSet::new(),
            refresh_mode: RefreshMode::Rotate,
            refresh_delay: Duration::ZERO,
            device_delay: Duration::ZERO,
            hold_polls: None,
            hold_refresh: None,
            refresh_presented: Vec::new(),
            reject_lists: false,
            seen: Vec::new(),
        })))
    }
    fn with<R>(&self, f: impl FnOnce(&mut FakeState) -> R) -> R {
        f(&mut self.0.lock().unwrap())
    }
    fn script(&self, statuses: &[u16]) {
        self.with(|s| s.poll_script.extend(statuses.iter().copied()));
    }
    fn seen(&self, path_prefix: &str) -> Vec<Seen> {
        self.with(|s| {
            s.seen
                .iter()
                .filter(|r| r.path.starts_with(path_prefix))
                .cloned()
                .collect()
        })
    }
    fn refresh_calls(&self) -> usize {
        self.seen("/oauth/token").len()
    }
    fn bearers(&self) -> Vec<String> {
        self.seen("/users/")
            .iter()
            .map(|r| r.headers.get("authorization").cloned().unwrap_or_default())
            .collect()
    }
    fn clear(&self) {
        self.with(|s| s.seen.clear());
    }
}

fn issue(s: &mut FakeState) -> Value {
    s.issued += 1;
    let access = format!("ACCESS-TOKEN-SECRET-{}", s.issued);
    let refresh = format!("REFRESH-TOKEN-SECRET-{}", s.issued);
    s.access.insert(access.clone());
    s.refresh.insert(refresh.clone());
    json!({"access_token": access, "token_type": "bearer", "expires_in": s.token_lifetime,
        "refresh_token": refresh, "scope": "public", "created_at": 1_700_000_000})
}
fn record(t: &Trakt, method: &str, uri: &Uri, headers: &HeaderMap, body: &Bytes) {
    t.with(|s| {
        s.seen.push(Seen {
            method: method.to_owned(),
            path: uri.path().to_owned(),
            headers: headers
                .iter()
                .map(|(k, v)| (k.as_str().to_owned(), v.to_str().unwrap_or("").to_owned()))
                .collect(),
            body: String::from_utf8_lossy(body).into_owned(),
        })
    });
}
fn body_json(body: &Bytes) -> Value {
    serde_json::from_slice(body).unwrap_or(Value::Null)
}
fn client_ok(body: &Value) -> bool {
    body["client_id"] == CLIENT_ID
        && (body.get("client_secret").is_none() || body["client_secret"] == CLIENT_SECRET)
}

async fn device_code(
    State(t): State<Trakt>,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    record(&t, "POST", &uri, &headers, &body);
    if !client_ok(&body_json(&body)) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let delay = t.with(|s| s.device_delay);
    tokio::time::sleep(delay).await;
    t.with(|s| {
        s.devices += 1;
        Json(
            json!({"device_code": format!("DEVICE-CODE-SECRET-{}", s.devices),
            "user_code": format!("UC{:02}-XY", s.devices),
            "verification_url": "https://trakt.example/activate",
            "expires_in": s.device_expires_in, "interval": s.device_interval}),
        )
        .into_response()
    })
}
async fn device_token(
    State(t): State<Trakt>,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    record(&t, "POST", &uri, &headers, &body);
    let request = body_json(&body);
    if !client_ok(&request) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    // The outcome is decided (and an approved code consumed) on arrival; the answer may be slow.
    let (response, hold) = t.with(|s| {
        let expected = format!("DEVICE-CODE-SECRET-{}", s.devices);
        if request["code"] != expected {
            return (StatusCode::NOT_FOUND.into_response(), s.hold_polls.clone());
        }
        let response = match s.poll_script.pop_front().unwrap_or(400) {
            200 => Json(issue(s)).into_response(),
            status => StatusCode::from_u16(status).unwrap().into_response(),
        };
        (response, s.hold_polls.clone())
    });
    if let Some(release) = hold {
        release.notified().await;
    }
    response
}
/// Occupies one transport send slot for two seconds.
async fn hang(State(t): State<Trakt>, uri: Uri, headers: HeaderMap) -> Response {
    record(&t, "GET", &uri, &headers, &Bytes::new());
    tokio::time::sleep(Duration::from_secs(2)).await;
    StatusCode::NO_CONTENT.into_response()
}
async fn token(State(t): State<Trakt>, uri: Uri, headers: HeaderMap, body: Bytes) -> Response {
    record(&t, "POST", &uri, &headers, &body);
    let (delay, hold) = t.with(|s| (s.refresh_delay, s.hold_refresh.clone()));
    tokio::time::sleep(delay).await;
    if let Some(release) = hold {
        release.notified().await;
    }
    let request = body_json(&body);
    if !client_ok(&request)
        || request["grant_type"] != "refresh_token"
        || request["redirect_uri"] != "urn:ietf:wg:oauth:2.0:oob"
    {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let presented = request["refresh_token"].as_str().unwrap_or("").to_owned();
    t.with(|s| {
        s.refresh_presented.push(presented.clone());
        let invalid = (
            StatusCode::BAD_REQUEST,
            Json(json!({"error": "invalid_grant", "error_description": "SECRET-BODY session not found"})),
        );
        match s.refresh_mode {
            RefreshMode::Reject => invalid.into_response(),
            RefreshMode::Rotate if s.refresh.remove(&presented) => Json(issue(s)).into_response(),
            RefreshMode::Rotate => invalid.into_response(),
            RefreshMode::ConsumeThen502 => {
                s.refresh.remove(&presented);
                (StatusCode::BAD_GATEWAY, "SECRET-BODY upstream").into_response()
            }
            RefreshMode::ConsumeThenGarbage => {
                s.refresh.remove(&presented);
                (StatusCode::OK, "SECRET-BODY not json").into_response()
            }
        }
    })
}
fn entries(kind: &str) -> Value {
    let ids = |i: i64| json!({"trakt": i, "imdb": format!("tt{i:07}"), "tvdb": 1000 + i, "tmdb": 5000 + i});
    if kind == "shows" {
        json!([{"type": "show", "show": {"title": "Private Show 1", "year": 2011, "ids": ids(1)}},
            {"type": "show", "show": {"title": "Private Show 2", "year": 2012, "ids": ids(2)}}])
    } else {
        json!([{"type": "movie", "movie": {"title": "Private Movie 1", "year": 2011, "ids": ids(1)}},
            {"type": "movie", "movie": {"title": "Private Movie 2", "year": 2012, "ids": ids(2)}}])
    }
}
async fn private_list(
    State(t): State<Trakt>,
    Path(parts): Path<HashMap<String, String>>,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    record(&t, "GET", &uri, &headers, &Bytes::new());
    let bearer = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .unwrap_or("")
        .to_owned();
    let allowed = t.with(|s| !s.reject_lists && s.access.contains(&bearer));
    if headers.get("trakt-api-key").and_then(|v| v.to_str().ok()) != Some(CLIENT_ID) || !allowed {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    if uri.query().is_some_and(|q| !q.contains("page=1&")) {
        return Json(json!([])).into_response();
    }
    Json(entries(&parts["kind"])).into_response()
}

async fn serve(trakt: Trakt) -> String {
    let app = Router::new()
        .route("/oauth/device/code", post(device_code))
        .route("/oauth/device/token", post(device_token))
        .route("/oauth/token", post(token))
        .route("/users/{user}/watchlist/{kind}", get(private_list))
        .route("/smart-lists/{slug}/items/{kind}", get(private_list))
        .route("/users/{user}/lists/{slug}/items/{kind}", get(private_list))
        .route("/hang", get(hang))
        .with_state(trakt);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    base
}

async fn setup() -> (Harness, Trakt, String) {
    let trakt = Trakt::new();
    let base = serve(trakt.clone()).await;
    let h = Harness::with_origins(vec![
        ("https://auth.trakt.tv".into(), base.clone()),
        ("https://api.trakt.tv".into(), base.clone()),
    ])
    .await;
    for i in [1, 2] {
        h.meta
            .show(1000 + i, &format!("Private Show {i}"), Some(2010 + i));
        h.meta.movie(
            5000 + i,
            &format!("Private Movie {i}"),
            Some(2010 + i),
            Some(&format!("tt{i:07}")),
        );
    }
    (h, trakt, base)
}

/// A private list: TV watchlists or a movie custom list, with the given secrets.
fn private(h: &Harness, name: &str, media: &str, secrets: Value) -> Value {
    let settings = if media == "tv" {
        json!({"list_type": "user_watchlist", "username": "me"})
    } else {
        json!({"list_type": "user_list", "username": "me", "list_slug": "favourites"})
    };
    let mut input = h.input(name, "trakt", media, settings);
    input["secrets"] = secrets;
    input
}

fn auth_path(id: &str) -> String {
    format!("/api/v1/importlist/{id}/authorization")
}
async fn status(h: &Harness, id: &str) -> Value {
    let (code, body) = h.call("GET", &auth_path(id), Value::Null).await;
    assert_eq!(code, 200, "{body}");
    body
}
async fn start(h: &Harness, id: &str) -> Value {
    let (code, body) = h.call("POST", &auth_path(id), Value::Null).await;
    assert_eq!(code, 201, "{body}");
    body
}
async fn poll(h: &Harness, id: &str) -> Value {
    let (code, body) = h
        .call("POST", &format!("{}/poll", auth_path(id)), Value::Null)
        .await;
    assert_eq!(code, 200, "{body}");
    body
}
/// Makes the session's next poll due now (the interval is exercised separately).
async fn due(h: &Harness, id: &str) {
    h.sql(&format!(
        "UPDATE import_list_oauth_sessions SET next_poll_at=0 WHERE list_id='{id}'"
    ))
    .await;
}
/// Completes a device authorization through the public API.
async fn connect(h: &Harness, trakt: &Trakt, id: &str) -> Value {
    start(h, id).await;
    due(h, id).await;
    trakt.script(&[200]);
    let body = poll(h, id).await;
    assert_eq!(body["state"], "connected", "{body}");
    assert_eq!(body["session"]["status"], "approved", "{body}");
    body
}
/// Marks the stored token as expired (the service lifetime itself is covered elsewhere).
async fn expire(h: &Harness, id: &str) {
    h.sql(&format!(
        "UPDATE import_list_oauth_connections SET refresh_after=0,expires_at=strftime('%s','now')-1,revision=revision+1 WHERE list_id='{id}'"
    ))
    .await;
}
async fn revision(h: &Harness, id: &str) -> i64 {
    h.count(&format!(
        "SELECT revision FROM import_list_oauth_connections WHERE list_id='{id}'"
    ))
    .await
}
async fn test_saved(h: &Harness, id: &str) -> Value {
    let (code, body) = h
        .call(
            "POST",
            &format!("/api/v1/importlist/{id}/test"),
            Value::Null,
        )
        .await;
    assert_eq!(code, 200, "{body}");
    body
}

/// No API response, stored column or recorded URL carries a credential or a service body.
async fn assert_no_leaks(h: &Harness, trakt: &Trakt, id: &str) {
    let mut texts = Vec::new();
    for path in [
        format!("/api/v1/importlist/{id}"),
        "/api/v1/importlist".to_owned(),
        format!("/api/v1/importlist/{id}/runs?limit=32"),
        format!("/api/v1/importlist/{id}/items?limit=500"),
        auth_path(id),
    ] {
        texts.push(h.call("GET", &path, Value::Null).await.1.to_string());
    }
    for marker in SECRET_MARKERS {
        for text in &texts {
            assert!(!text.contains(marker), "{marker} leaked: {text}");
        }
        for (table, column) in [
            ("import_lists", "credentials"),
            ("import_lists", "settings_json"),
            ("import_list_oauth_connections", "credentials"),
            ("import_list_oauth_sessions", "device_code"),
            ("import_list_oauth_sessions", "verification_url"),
        ] {
            assert_eq!(
                h.count(&format!(
                    "SELECT count(*) FROM {table} WHERE instr({column},'{marker}')>0"
                ))
                .await,
                0,
                "{marker} stored in clear in {table}.{column}"
            );
        }
    }
    for r in trakt.seen("") {
        for marker in SECRET_MARKERS {
            assert!(!r.path.contains(marker), "{marker} in a URL");
        }
    }
}

#[tokio::test]
async fn device_authorization_succeeds_with_server_paced_polling() {
    let (h, trakt, _) = setup().await;
    // A thirty-second interval: the polls below run well inside it even on a loaded host.
    trakt.with(|s| s.device_interval = 30);
    let id = h
        .create(private(
            &h,
            "Watchlist",
            "tv",
            json!({"client_id": CLIENT_ID, "client_secret": CLIENT_SECRET}),
        ))
        .await;
    let before = status(&h, &id).await;
    assert_eq!(
        (
            before["method"].clone(),
            before["state"].clone(),
            before["session"].clone()
        ),
        (json!("device"), json!("none"), Value::Null)
    );

    let started = start(&h, &id).await;
    let session = &started["session"];
    assert_eq!(session["status"], "pending", "{started}");
    assert_eq!(session["user_code"], "UC01-XY");
    assert_eq!(
        session["verification_url"],
        "https://trakt.example/activate"
    );
    assert_eq!(session["interval_seconds"], 30);
    assert_eq!(
        session["next_poll_at"].as_i64().unwrap() - session["created_at"].as_i64().unwrap(),
        30,
        "the first poll waits one interval"
    );
    let server_time = started["server_time"].as_i64().unwrap();
    let expires = session["expires_at"].as_i64().unwrap();
    assert!(
        (599..=601).contains(&(expires - server_time)),
        "expiry from expires_in"
    );
    assert_eq!(
        started["state"], "none",
        "nothing is connected until approval"
    );
    let requested = trakt.seen("/oauth/device/code");
    assert_eq!(requested.len(), 1);
    assert_eq!(
        serde_json::from_str::<Value>(&requested[0].body).unwrap(),
        json!({"client_id": CLIENT_ID, "client_secret": CLIENT_SECRET})
    );

    // Before the interval has elapsed, polls only report.
    let (a, b, c) = tokio::join!(poll(&h, &id), poll(&h, &id), poll(&h, &id));
    for body in [&a, &b, &c] {
        assert_eq!(body["session"]["status"], "pending");
    }
    assert!(
        trakt.seen("/oauth/device/token").is_empty(),
        "no poll before the interval"
    );

    // Once it has elapsed, concurrent callers poll the service exactly once.
    due(&h, &id).await;
    trakt.script(&[400]);
    let before = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let (a, b, c) = tokio::join!(poll(&h, &id), poll(&h, &id), poll(&h, &id));
    for body in [&a, &b, &c] {
        assert_eq!(body["session"]["status"], "pending", "{body}");
    }
    let polls = trakt.seen("/oauth/device/token");
    assert_eq!(polls.len(), 1, "one poll per interval");
    assert_eq!(
        serde_json::from_str::<Value>(&polls[0].body).unwrap(),
        json!({"code": "DEVICE-CODE-SECRET-1", "client_id": CLIENT_ID, "client_secret": CLIENT_SECRET})
    );
    // The claim moved the fence one interval past the claim time (which is not before `before`).
    let fenced = poll(&h, &id).await;
    assert!(
        fenced["session"]["next_poll_at"].as_i64().unwrap() >= before + 30,
        "the next poll is one interval after the claimed one: {fenced}"
    );
    assert_eq!(trakt.seen("/oauth/device/token").len(), 1);

    due(&h, &id).await;
    trakt.script(&[200]);
    let approved = poll(&h, &id).await;
    assert_eq!(approved["state"], "connected", "{approved}");
    assert_eq!(approved["session"]["status"], "approved");
    assert!(approved["reason"].is_null());
    // Lifetime and refresh time come from the response's expires_in (7200 s): refresh at half-life.
    let connected = approved["connected_at"].as_i64().unwrap();
    assert_eq!(approved["expires_at"].as_i64().unwrap() - connected, 7200);
    assert_eq!(
        approved["refresh_after"].as_i64().unwrap() - connected,
        3600
    );
    assert_eq!(
        h.count(&format!("SELECT count(*) FROM import_list_oauth_sessions WHERE list_id='{id}' AND device_code IS NULL")).await,
        1,
        "the device code is discarded once the session ends"
    );
    let after = poll(&h, &id).await;
    assert_eq!(after["session"]["status"], "approved");
    assert_eq!(
        trakt.seen("/oauth/device/token").len(),
        2,
        "a finished session is never polled"
    );

    assert!(
        trakt.seen("/oauth").iter().all(|r| r.method == "POST"),
        "every authorization call is a JSON POST"
    );
    // The connected private list syncs with the issued token.
    let run = h.sync(&id).await;
    assert_eq!(run["status"], "succeeded", "{run}");
    assert_eq!(run["added"], 2, "{run}");
    assert_eq!(trakt.bearers(), ["Bearer ACCESS-TOKEN-SECRET-1"]);
    assert_eq!(trakt.refresh_calls(), 0, "a fresh token is not refreshed");
    assert_no_leaks(&h, &trakt, &id).await;
}

#[tokio::test]
async fn denial_expiry_slow_down_and_lost_approvals_end_or_widen_polling() {
    let (h, trakt, _) = setup().await;
    let id = h
        .create(private(&h, "Device", "tv", json!({"client_id": CLIENT_ID})))
        .await;

    // Denied by the user.
    start(&h, &id).await;
    due(&h, &id).await;
    trakt.script(&[418]);
    let denied = poll(&h, &id).await;
    assert_eq!(
        (denied["session"]["status"].clone(), denied["state"].clone()),
        (json!("denied"), json!("none"))
    );
    due(&h, &id).await;
    poll(&h, &id).await;
    assert_eq!(
        trakt.seen("/oauth/device/token").len(),
        1,
        "a denied session is not polled again"
    );
    assert_eq!(
        serde_json::from_str::<Value>(&trakt.seen("/oauth/device/token")[0].body).unwrap(),
        json!({"code": "DEVICE-CODE-SECRET-1", "client_id": CLIENT_ID}),
        "no client secret is sent when none is configured"
    );

    // Expired locally: after expires_in nothing is sent.
    trakt.clear();
    trakt.with(|s| s.device_expires_in = 1);
    start(&h, &id).await;
    tokio::time::sleep(Duration::from_millis(1200)).await;
    let expired = poll(&h, &id).await;
    assert_eq!(expired["session"]["status"], "expired", "{expired}");
    assert!(
        trakt.seen("/oauth/device/token").is_empty(),
        "never poll after expiry"
    );
    // Expired at the service (410).
    trakt.with(|s| s.device_expires_in = 600);
    start(&h, &id).await;
    due(&h, &id).await;
    trakt.script(&[410]);
    assert_eq!(poll(&h, &id).await["session"]["status"], "expired");

    // Slow down widens the interval by five seconds and fences the next poll.
    trakt.clear();
    start(&h, &id).await;
    due(&h, &id).await;
    trakt.script(&[429]);
    let before = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let slowed = poll(&h, &id).await;
    let session = &slowed["session"];
    assert_eq!(
        (
            session["status"].clone(),
            session["interval_seconds"].clone(),
            session["error_code"].clone()
        ),
        (json!("pending"), json!(6), json!("slow_down"))
    );
    assert!(
        session["next_poll_at"].as_i64().unwrap() >= before + 6,
        "the widened interval fences the next poll: {slowed}"
    );
    for _ in 0..5 {
        poll(&h, &id).await;
    }
    assert_eq!(
        trakt.seen("/oauth/device/token").len(),
        1,
        "polls inside the widened interval only report"
    );
    due(&h, &id).await;
    trakt.script(&[400]);
    assert_eq!(
        poll(&h, &id).await["session"]["interval_seconds"],
        6,
        "the wider interval stays"
    );

    // A lost approval (409), an unknown code (404) and a refused client (401) end the session.
    for (status, code) in [
        (409, "already_used"),
        (404, "invalid_code"),
        (401, "client_rejected"),
    ] {
        start(&h, &id).await;
        due(&h, &id).await;
        trakt.script(&[status]);
        let failed = poll(&h, &id).await;
        assert_eq!(
            (
                failed["session"]["status"].clone(),
                failed["session"]["error_code"].clone()
            ),
            (json!("failed"), json!(code)),
            "{status}: {failed}"
        );
        assert_eq!(failed["state"], "none");
    }
    // A server error keeps the session pending and reports the transient class.
    start(&h, &id).await;
    due(&h, &id).await;
    trakt.script(&[503]);
    let transient = poll(&h, &id).await;
    assert_eq!(
        (
            transient["session"]["status"].clone(),
            transient["session"]["error_code"].clone()
        ),
        (json!("pending"), json!("server_error"))
    );
    // Cancel forgets the session locally.
    let (code, cancelled) = h
        .call(
            "DELETE",
            &format!("{}/session", auth_path(&id)),
            Value::Null,
        )
        .await;
    assert_eq!((code, cancelled["session"].clone()), (200, Value::Null));
    assert_eq!(
        h.count("SELECT count(*) FROM import_list_oauth_connections")
            .await,
        0
    );
    assert_no_leaks(&h, &trakt, &id).await;

    // Lists without a device flow cannot start one.
    let custom = h
        .create(h.input(
            "Custom",
            "custom",
            "tv",
            json!({"url": "http://127.0.0.1:9/list"}),
        ))
        .await;
    let (code, body) = h.call("POST", &auth_path(&custom), Value::Null).await;
    assert_eq!(
        (code, body["error"]["code"].clone()),
        (400, json!("authorization_unsupported"))
    );
    let custom_status = status(&h, &custom).await;
    assert_eq!(
        (
            custom_status["method"].clone(),
            custom_status["state"].clone()
        ),
        (Value::Null, json!("none"))
    );
    let (code, _) = h
        .call(
            "GET",
            &auth_path("00000000-0000-4000-8000-000000000000"),
            Value::Null,
        )
        .await;
    assert_eq!(code, 404);
}

/// One process lifetime over the database file at `path`: its own database handle and engine.
async fn process(
    path: &std::path::Path,
    deps: &import_lists::Deps,
) -> (Arc<Database>, import_lists::sync::Engine) {
    let db = Arc::new(Database::open_local(path).await.unwrap());
    let key = Some(Arc::new(CredentialKey::from_hex(KEY_HEX).unwrap()));
    let engine = import_lists::engine(db.clone(), key, deps.clone());
    (db, engine)
}
async fn sync_with(engine: &import_lists::sync::Engine, id: &str) -> Value {
    let (_, queued) = engine.enqueue(id, "manual").await.unwrap();
    assert!(queued);
    engine.drain().await.unwrap();
    let c = engine.store.db.connect().await.unwrap();
    let runs = import_lists::sync::list_runs(&c, id, 1).await.unwrap();
    serde_json::to_value(&runs[0]).unwrap()
}
async fn exec(db: &Database, sql: &str) {
    db.connect()
        .await
        .unwrap()
        .execute_batch(sql)
        .await
        .unwrap();
}

#[tokio::test]
async fn expired_token_refreshes_once_and_the_replacement_survives_restart() {
    let trakt = Trakt::new();
    let base = serve(trakt.clone()).await;
    let dir = std::env::temp_dir().join(format!("hrrdarr-trakt-restart-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("db");
    let deps = import_lists::Deps {
        transport: Arc::new(Transport::new().unwrap().with_origin_map(vec![
            ("https://auth.trakt.tv".into(), base.clone()),
            ("https://api.trakt.tv".into(), base),
        ])),
        // Record-only list: nothing is added, so the metadata catalog is never contacted.
        metadata: Arc::new(
            hrrdarr::metadata::MetadataClient::with_origins(
                "http://127.0.0.1:9/",
                "http://127.0.0.1:9/",
            )
            .unwrap(),
        ),
    };
    let input: hrrdarr::import_lists::model::ImportListInput = serde_json::from_value(json!({
        "name": "Watchlist", "implementation": "trakt", "media_type": "tv", "enable_automatic_add": false,
        "settings": {"list_type": "user_watchlist", "username": "me"}, "secrets": {"client_id": CLIENT_ID}}))
    .unwrap();

    // First process: connect, sync, then the token expires and one sync refreshes it.
    let id = {
        let (db, engine) = process(&path, &deps).await;
        let id = engine.store.create(&input).await.unwrap().id.to_string();
        authorization::start(&engine.store, &engine.transport, &id)
            .await
            .unwrap();
        exec(
            &db,
            &format!("UPDATE import_list_oauth_sessions SET next_poll_at=0 WHERE list_id='{id}'"),
        )
        .await;
        trakt.script(&[200]);
        let connected = authorization::poll(&engine.store, &engine.transport, &id)
            .await
            .unwrap();
        assert_eq!(
            serde_json::to_value(&connected).unwrap()["state"],
            "connected"
        );
        assert_eq!(sync_with(&engine, &id).await["status"], "succeeded");
        exec(&db, &format!("UPDATE import_list_oauth_connections SET refresh_after=0,expires_at=strftime('%s','now')-1,revision=revision+1 WHERE list_id='{id}'")).await;
        let run = sync_with(&engine, &id).await;
        assert_eq!(
            (run["status"].clone(), run["items_fetched"].clone()),
            (json!("succeeded"), json!(2)),
            "{run}"
        );
        assert_eq!(trakt.refresh_calls(), 1);
        let status =
            serde_json::to_value(authorization::status(&engine.store, &id).await.unwrap()).unwrap();
        assert_eq!(status["state"], "connected");
        assert_eq!(
            status["expires_at"].as_i64().unwrap() - status["refreshed_at"].as_i64().unwrap(),
            7200,
            "the replacement's lifetime comes from its own response"
        );
        id
        // Engine and database are dropped here: the process ends.
    };
    let refresh = trakt.seen("/oauth/token");
    assert_eq!(
        serde_json::from_str::<Value>(&refresh[0].body).unwrap(),
        json!({"refresh_token": "REFRESH-TOKEN-SECRET-1", "redirect_uri": "urn:ietf:wg:oauth:2.0:oob",
            "grant_type": "refresh_token", "client_id": CLIENT_ID})
    );
    assert_eq!(
        trakt.bearers(),
        [
            "Bearer ACCESS-TOKEN-SECRET-1",
            "Bearer ACCESS-TOKEN-SECRET-2"
        ]
    );

    // Restart: the file is reopened by a new process; the replacement pair is used as is.
    {
        let (_db, engine) = process(&path, &deps).await;
        let run = sync_with(&engine, &id).await;
        assert_eq!(run["status"], "succeeded", "{run}");
        assert_eq!(
            trakt.refresh_calls(),
            1,
            "the replacement is used, not refreshed again"
        );
        assert_eq!(
            trakt.bearers().last().unwrap(),
            "Bearer ACCESS-TOKEN-SECRET-2"
        );
        assert_eq!(
            trakt.with(|s| s.refresh_presented.clone()),
            ["REFRESH-TOKEN-SECRET-1"],
            "a spent refresh token is never presented again"
        );
        // When the replacement is due in turn, the new process rotates it once more.
        exec(&engine.store.db, &format!("UPDATE import_list_oauth_connections SET refresh_after=0,revision=revision+1 WHERE list_id='{id}'")).await;
        assert_eq!(sync_with(&engine, &id).await["status"], "succeeded");
        assert_eq!(
            trakt.with(|s| s.refresh_presented.clone()),
            ["REFRESH-TOKEN-SECRET-1", "REFRESH-TOKEN-SECRET-2"]
        );
        let c = engine.store.db.connect().await.unwrap();
        for marker in SECRET_MARKERS {
            let mut rows = c
                .query(
                    &format!("SELECT count(*) FROM import_list_oauth_connections WHERE instr(credentials,'{marker}')>0"),
                    (),
                )
                .await
                .unwrap();
            assert_eq!(
                rows.next().await.unwrap().unwrap().get::<i64>(0).unwrap(),
                0
            );
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn concurrent_syncs_and_tests_share_one_refresh() {
    let (h, trakt, _) = setup().await;
    let id = h
        .create(private(
            &h,
            "Watchlist",
            "tv",
            json!({"client_id": CLIENT_ID}),
        ))
        .await;
    connect(&h, &trakt, &id).await;
    expire(&h, &id).await;
    let before = revision(&h, &id).await;
    // Widen the race: the refresh answer takes 400 ms.
    trakt.with(|s| s.refresh_delay = Duration::from_millis(400));
    // A second engine on the same database, as production runs one for the scheduler and one for
    // the API. (A second process cannot open the same database; its claim is simulated below.)
    let key = Some(Arc::new(CredentialKey::from_hex(KEY_HEX).unwrap()));
    let other = import_lists::engine(h.db.clone(), key, h.deps.clone());
    let runtime = {
        let c = other.store.db.connect().await.unwrap();
        other.store.runtime(&c, &id).await.unwrap().unwrap().1
    };
    let (_, queued) = h.engine.enqueue(&id, "manual").await.unwrap();
    assert!(queued);

    let (a, b, c, drained, direct) = tokio::join!(
        test_saved(&h, &id),
        test_saved(&h, &id),
        test_saved(&h, &id),
        h.engine.drain(),
        authorization::fetch(&other.store, &other.transport, &runtime),
    );
    for body in [&a, &b, &c] {
        assert_eq!(body["ok"], true, "{body}");
    }
    drained.unwrap();
    assert_eq!(direct.unwrap().unwrap().len(), 2);
    assert_eq!(
        trakt.refresh_calls(),
        1,
        "one refresh for five concurrent fetches"
    );
    assert_eq!(
        trakt.with(|s| s.refresh_presented.clone()),
        ["REFRESH-TOKEN-SECRET-1"]
    );
    assert_eq!(revision(&h, &id).await, before + 2);
    let (_, runs) = h
        .call(
            "GET",
            &format!("/api/v1/importlist/{id}/runs?limit=1"),
            Value::Null,
        )
        .await;
    assert_eq!(runs["items"][0]["status"], "succeeded", "{runs}");
    let bearers = trakt.bearers();
    assert!(
        bearers.iter().all(|b| b == "Bearer ACCESS-TOKEN-SECRET-2"),
        "every fetch waited for the replacement: {bearers:?}"
    );

    // Another process's fresh claim: this process neither refreshes nor uses the old token.
    trakt.clear();
    trakt.with(|s| s.refresh_delay = Duration::ZERO);
    h.sql(&format!("UPDATE import_list_oauth_connections SET state='refreshing',refresh_claimed_at=strftime('%s','now'),revision=revision+1 WHERE list_id='{id}'")).await;
    let busy = test_saved(&h, &id).await;
    assert_eq!(busy["error"], "authorization_refreshing", "{busy}");
    assert!(
        trakt.seen("").is_empty(),
        "nothing is sent while another claim is live"
    );
    // That claim's outcome is lost (its process died): reconnect, never replay.
    h.sql(&format!("UPDATE import_list_oauth_connections SET refresh_claimed_at=strftime('%s','now')-200,revision=revision+1 WHERE list_id='{id}'")).await;
    let lost = test_saved(&h, &id).await;
    assert_eq!(lost["error"], "reconnect_required", "{lost}");
    let state = status(&h, &id).await;
    assert_eq!(
        (state["state"].clone(), state["reason"].clone()),
        (json!("reconnect_required"), json!("refresh_interrupted"))
    );
    assert!(
        trakt.seen("").is_empty(),
        "the possibly spent token is not replayed"
    );
    assert_eq!(
        h.count(&format!("SELECT count(*) FROM import_list_oauth_connections WHERE list_id='{id}' AND credentials IS NULL")).await,
        1
    );
}

#[tokio::test]
async fn rejected_refresh_requires_reconnect_keeps_data_and_resumes_after_authorizing_again() {
    let (h, trakt, _) = setup().await;
    let id = h
        .create(private(
            &h,
            "Watchlist",
            "tv",
            json!({"client_id": CLIENT_ID}),
        ))
        .await;
    connect(&h, &trakt, &id).await;
    assert_eq!(h.sync(&id).await["added"], 2);
    let series = h.count("SELECT count(*) FROM series").await;
    let additions = h.count("SELECT count(*) FROM import_list_additions").await;
    let items = h
        .count(&format!(
            "SELECT count(*) FROM import_list_items WHERE list_id='{id}'"
        ))
        .await;
    assert_eq!((series, items), (2, 2));

    expire(&h, &id).await;
    trakt.with(|s| s.refresh_mode = RefreshMode::Reject);
    let run = h.sync(&id).await;
    assert_eq!(
        (run["status"].clone(), run["error_code"].clone()),
        (json!("failed"), json!("reconnect_required")),
        "{run}"
    );
    let (_, list) = h
        .call("GET", &format!("/api/v1/importlist/{id}"), Value::Null)
        .await;
    assert_eq!(list["last_error"], "reconnect_required");
    let state = status(&h, &id).await;
    assert_eq!(
        (state["state"].clone(), state["reason"].clone()),
        (json!("reconnect_required"), json!("refresh_rejected"))
    );
    // Nothing the list or the library holds is deleted.
    assert_eq!(h.count("SELECT count(*) FROM series").await, series);
    assert_eq!(
        h.count("SELECT count(*) FROM import_list_additions").await,
        additions
    );
    assert_eq!(
        h.count(&format!(
            "SELECT count(*) FROM import_list_items WHERE list_id='{id}'"
        ))
        .await,
        items
    );
    assert_eq!(h.count("SELECT count(*) FROM import_lists").await, 1);
    // Later syncs fail fast without another exchange.
    assert_eq!(h.sync(&id).await["error_code"], "reconnect_required");
    assert_eq!(
        trakt.refresh_calls(),
        1,
        "a rejected refresh is not retried"
    );
    assert_no_leaks(&h, &trakt, &id).await;

    // Authorizing again replaces the connection and the list resumes.
    trakt.with(|s| s.refresh_mode = RefreshMode::Rotate);
    connect(&h, &trakt, &id).await;
    let resumed = h.sync(&id).await;
    assert_eq!(resumed["status"], "succeeded", "{resumed}");
    assert_eq!(resumed["items_fetched"], 2, "{resumed}");
    assert_eq!(
        trakt.bearers().last().unwrap(),
        "Bearer ACCESS-TOKEN-SECRET-2"
    );
    assert!(status(&h, &id).await["reason"].is_null());
}

#[tokio::test]
async fn ambiguous_refresh_answers_require_reconnect_and_are_never_replayed() {
    for mode in [RefreshMode::ConsumeThen502, RefreshMode::ConsumeThenGarbage] {
        let (h, trakt, _) = setup().await;
        let id = h
            .create(private(
                &h,
                "Movies",
                "movies",
                json!({"client_id": CLIENT_ID}),
            ))
            .await;
        connect(&h, &trakt, &id).await;
        assert_eq!(h.sync(&id).await["added"], 2);
        expire(&h, &id).await;
        trakt.with(|s| s.refresh_mode = mode);
        let run = h.sync(&id).await;
        assert_eq!(run["error_code"], "reconnect_required", "{run}");
        let state = status(&h, &id).await;
        assert_eq!(
            (state["state"].clone(), state["reason"].clone()),
            (json!("reconnect_required"), json!("refresh_ambiguous"))
        );
        for _ in 0..2 {
            assert_eq!(test_saved(&h, &id).await["error"], "reconnect_required");
        }
        assert_eq!(h.sync(&id).await["error_code"], "reconnect_required");
        assert_eq!(trakt.refresh_calls(), 1, "no blind retry of a spent token");
        assert_eq!(h.count("SELECT count(*) FROM movies").await, 2);
        assert_no_leaks(&h, &trakt, &id).await;
    }
}

#[tokio::test]
async fn a_refresh_that_never_left_keeps_the_stored_token() {
    let (h, trakt, base) = setup().await;
    let id = h
        .create(private(
            &h,
            "Watchlist",
            "tv",
            json!({"client_id": CLIENT_ID}),
        ))
        .await;
    connect(&h, &trakt, &id).await;
    expire(&h, &id).await;
    let before = revision(&h, &id).await;
    let blob = |h: &Harness| {
        let db = h.db.clone();
        let id = id.clone();
        async move {
            let c = db.connect().await.unwrap();
            let mut rows = c
                .query(
                    "SELECT credentials FROM import_list_oauth_connections WHERE list_id=?",
                    [id],
                )
                .await
                .unwrap();
            rows.next()
                .await
                .unwrap()
                .unwrap()
                .get::<Vec<u8>>(0)
                .unwrap()
        }
    };
    let sealed = blob(&h).await;
    // The token endpoint is unreachable (connection refused): nothing was delivered.
    let unreachable = Arc::new(Transport::new().unwrap().with_origin_map(vec![
        ("https://auth.trakt.tv".into(), "http://127.0.0.1:1".into()),
        ("https://api.trakt.tv".into(), base),
    ]));
    let runtime = {
        let c = h.db.connect().await.unwrap();
        h.engine.store.runtime(&c, &id).await.unwrap().unwrap().1
    };
    let result = authorization::fetch(&h.engine.store, &unreachable, &runtime)
        .await
        .unwrap();
    assert_eq!(result.unwrap_err().code(), "transport");
    assert_eq!(status(&h, &id).await["state"], "connected");
    assert_eq!(
        revision(&h, &id).await,
        before + 2,
        "claimed, then released"
    );
    assert_eq!(blob(&h).await, sealed, "the unspent pair is kept");
    assert_eq!(trakt.refresh_calls(), 0);
    // A later attempt with the service reachable refreshes once and succeeds.
    let run = h.sync(&id).await;
    assert_eq!(run["status"], "succeeded", "{run}");
    assert_eq!(trakt.refresh_calls(), 1);
}

#[tokio::test]
async fn tv_and_movie_private_lists_resume_with_their_own_refreshed_tokens() {
    let (h, trakt, _) = setup().await;
    let own = |name, media| {
        let mut draft = private(&h, name, media, json!({"client_id": CLIENT_ID}));
        draft["settings"]
            .as_object_mut()
            .unwrap()
            .remove("username");
        draft
    };
    let tv = h.create(own("Shows", "tv")).await;
    let movies = h.create(own("Films", "movies")).await;
    connect(&h, &trakt, &tv).await;
    connect(&h, &trakt, &movies).await;
    // The scheduler may pick up the other never-synced list in the same drain, so the library is
    // the witness rather than one run's counters.
    assert_eq!(h.sync(&tv).await["status"], "succeeded");
    assert_eq!(h.sync(&movies).await["status"], "succeeded");
    assert_eq!(h.count("SELECT count(*) FROM series").await, 2);
    assert_eq!(h.count("SELECT count(*) FROM movies").await, 2);
    expire(&h, &tv).await;
    expire(&h, &movies).await;
    trakt.clear();
    for id in [&tv, &movies] {
        let (code, run) = h
            .call(
                "POST",
                &format!("/api/v1/importlist/{id}/sync"),
                Value::Null,
            )
            .await;
        assert_eq!(code, 202, "{run}");
    }
    h.engine.drain().await.unwrap();
    for id in [&tv, &movies] {
        let (_, runs) = h
            .call(
                "GET",
                &format!("/api/v1/importlist/{id}/runs?limit=1"),
                Value::Null,
            )
            .await;
        let run = &runs["items"][0];
        assert_eq!(run["status"], "succeeded", "{run}");
        assert_eq!(run["items_fetched"], 2, "{run}");
    }
    let mut presented = trakt.with(|s| s.refresh_presented.clone());
    presented.sort();
    assert_eq!(
        presented,
        ["REFRESH-TOKEN-SECRET-1", "REFRESH-TOKEN-SECRET-2"],
        "each list rotates its own pair once"
    );
    let mut bearers = trakt.bearers();
    bearers.sort();
    assert_eq!(
        bearers,
        [
            "Bearer ACCESS-TOKEN-SECRET-3",
            "Bearer ACCESS-TOKEN-SECRET-4"
        ]
    );
    let requests = trakt.seen("/users/");
    assert!(
        requests
            .iter()
            .any(|r| r.path == "/users/me/watchlist/shows")
    );
    assert!(
        requests
            .iter()
            .any(|r| r.path == "/users/me/lists/favourites/items/movies")
    );
    assert_eq!(h.count("SELECT count(*) FROM series").await, 2);
    assert_eq!(h.count("SELECT count(*) FROM movies").await, 2);
    assert_no_leaks(&h, &trakt, &tv).await;
    assert_no_leaks(&h, &trakt, &movies).await;
}

#[tokio::test]
async fn static_tokens_keep_working_and_return_after_disconnect() {
    let (h, trakt, _) = setup().await;
    trakt.with(|s| {
        s.access.insert(STATIC_TOKEN.to_owned());
    });
    let id = h
        .create(private(
            &h,
            "Static",
            "movies",
            json!({"client_id": CLIENT_ID, "access_token": STATIC_TOKEN}),
        ))
        .await;
    let run = h.sync(&id).await;
    assert_eq!(run["status"], "succeeded", "{run}");
    assert_eq!(trakt.bearers(), [format!("Bearer {STATIC_TOKEN}")]);
    assert!(
        trakt.seen("/oauth").is_empty(),
        "static mode never contacts the token endpoints"
    );
    assert_eq!(status(&h, &id).await["state"], "none");

    // Connected: the connection's token replaces the static one.
    connect(&h, &trakt, &id).await;
    trakt.clear();
    assert_eq!(test_saved(&h, &id).await["ok"], true);
    assert_eq!(trakt.bearers(), ["Bearer ACCESS-TOKEN-SECRET-1"]);

    // Disconnect forgets the connection locally; the static token is used again.
    let (code, body) = h.call("DELETE", &auth_path(&id), Value::Null).await;
    assert_eq!((code, body["state"].clone()), (200, json!("none")));
    assert_eq!(
        h.count("SELECT count(*) FROM import_list_oauth_connections")
            .await,
        0
    );
    assert_eq!(
        h.count("SELECT count(*) FROM import_list_oauth_sessions")
            .await,
        0
    );
    trakt.clear();
    assert_eq!(h.sync(&id).await["status"], "succeeded");
    assert_eq!(trakt.bearers(), [format!("Bearer {STATIC_TOKEN}")]);
    assert_no_leaks(&h, &trakt, &id).await;

    // Deleting a list removes its connection and session with it.
    connect(&h, &trakt, &id).await;
    start(&h, &id).await;
    let (code, _) = h
        .call("DELETE", &format!("/api/v1/importlist/{id}"), Value::Null)
        .await;
    assert_eq!(code, 204);
    assert_eq!(
        h.count("SELECT count(*) FROM import_list_oauth_connections")
            .await,
        0
    );
    assert_eq!(
        h.count("SELECT count(*) FROM import_list_oauth_sessions")
            .await,
        0
    );
}

#[tokio::test]
async fn a_rejected_token_is_refreshed_once_only_when_it_is_not_brand_new() {
    let (h, trakt, _) = setup().await;
    let id = h
        .create(private(
            &h,
            "Watchlist",
            "tv",
            json!({"client_id": CLIENT_ID}),
        ))
        .await;
    connect(&h, &trakt, &id).await;
    // The service stops accepting a token issued moments ago: no refresh, the class is reported.
    trakt.with(|s| s.access.remove("ACCESS-TOKEN-SECRET-1"));
    let young = test_saved(&h, &id).await;
    assert_eq!(young["error"], "authentication", "{young}");
    assert_eq!(
        trakt.refresh_calls(),
        0,
        "a fresh token is not rotated on rejection"
    );
    // An older token that is rejected before its recorded expiry: one refresh, one retry.
    h.sql(&format!("UPDATE import_list_oauth_connections SET connected_at=connected_at-7200,revision=revision+1 WHERE list_id='{id}'")).await;
    trakt.clear();
    let retried = test_saved(&h, &id).await;
    assert_eq!(retried["ok"], true, "{retried}");
    assert_eq!(trakt.refresh_calls(), 1);
    assert_eq!(
        trakt.bearers(),
        [
            "Bearer ACCESS-TOKEN-SECRET-1",
            "Bearer ACCESS-TOKEN-SECRET-2"
        ]
    );
    // If the replacement is rejected too, the class is reported after one refresh and one retry.
    trakt.with(|s| s.reject_lists = true);
    h.sql(&format!("UPDATE import_list_oauth_connections SET refreshed_at=refreshed_at-7200,revision=revision+1 WHERE list_id='{id}'")).await;
    trakt.clear();
    let still = test_saved(&h, &id).await;
    assert_eq!(still["error"], "authentication", "{still}");
    assert_eq!(trakt.refresh_calls(), 1, "one refresh per rejected token");
    assert_eq!(
        trakt.seen("/users/").len(),
        2,
        "one retry after the refresh"
    );
    // The rotated pair is kept; the next attempt does not refresh again (the token is new).
    trakt.clear();
    assert_eq!(test_saved(&h, &id).await["error"], "authentication");
    assert_eq!(trakt.refresh_calls(), 0);
    assert_eq!(status(&h, &id).await["state"], "connected");
}

/// Waits (bounded) until the fake has recorded `count` requests under `path_prefix`.
async fn arrived(trakt: &Trakt, path_prefix: &str, count: usize) {
    for _ in 0..500 {
        if trakt.seen(path_prefix).len() >= count {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("{path_prefix} never reached {count} requests");
}

/// Review (#95): a test of unsaved edits must not spend the saved connection's refresh token with
/// the draft's application credentials (a rejection would drop the saved pair).
#[tokio::test]
async fn a_draft_test_refreshes_with_the_saved_application_credentials() {
    let (h, trakt, _) = setup().await;
    let saved = private(&h, "Watchlist", "tv", json!({"client_id": CLIENT_ID}));
    let id = h.create(saved).await;
    connect(&h, &trakt, &id).await;
    expire(&h, &id).await;
    trakt.clear();
    let draft = private(
        &h,
        "Watchlist",
        "tv",
        json!({"client_id": "draft-client-id"}),
    );
    let (code, body) = h
        .call(
            "POST",
            "/api/v1/importlist/test",
            json!({"existing_id": id, "draft": draft}),
        )
        .await;
    assert_eq!(code, 200, "{body}");
    let refresh = trakt.seen("/oauth/token");
    assert_eq!(refresh.len(), 1);
    assert_eq!(
        serde_json::from_str::<Value>(&refresh[0].body).unwrap()["client_id"],
        CLIENT_ID,
        "the saved client id refreshes the saved connection"
    );
    // Reasoning: the draft's own list read may fail (its client id is wrong); the saved
    // connection must stay connected and keep serving the saved list.
    assert_eq!(status(&h, &id).await["state"], "connected");
    assert_eq!(test_saved(&h, &id).await["ok"], true);
    assert_eq!(trakt.refresh_calls(), 1);
}

/// Review (#95): a refresh that never got a transport send slot was never sent, so the stored pair
/// stays valid instead of being dropped as an ambiguous outcome.
#[tokio::test]
async fn a_refresh_still_queued_for_a_send_slot_keeps_the_token_pair() {
    let (h, trakt, base) = setup().await;
    let id = h
        .create(private(
            &h,
            "Watchlist",
            "tv",
            json!({"client_id": CLIENT_ID}),
        ))
        .await;
    connect(&h, &trakt, &id).await;
    expire(&h, &id).await;
    let transport = Arc::new(
        Transport::new()
            .unwrap()
            .with_origin_map(vec![
                ("https://auth.trakt.tv".into(), base.clone()),
                ("https://api.trakt.tv".into(), base.clone()),
            ])
            .with_queue_wait(Duration::from_millis(300)),
    );
    let key = Some(Arc::new(CredentialKey::from_hex(KEY_HEX).unwrap()));
    let engine = import_lists::engine(
        h.db.clone(),
        key,
        import_lists::Deps {
            transport: transport.clone(),
            metadata: h.deps.metadata.clone(),
        },
    );
    let runtime = {
        let c = engine.store.db.connect().await.unwrap();
        engine.store.runtime(&c, &id).await.unwrap().unwrap().1
    };
    // Every send slot is busy for two seconds.
    let mut hangs = Vec::new();
    for _ in 0..8 {
        let transport = transport.clone();
        let url = format!("{base}/hang");
        hangs.push(tokio::spawn(async move {
            transport
                .send(&hrrdarr::notifications::transport::Outgoing::get(url))
                .await
        }));
    }
    arrived(&trakt, "/hang", 8).await;
    let queued = authorization::fetch(&engine.store, &engine.transport, &runtime)
        .await
        .unwrap();
    assert!(queued.is_err());
    assert_ne!(queued.unwrap_err().code(), "reconnect_required");
    assert_eq!(trakt.refresh_calls(), 0, "nothing was sent");
    let state = status(&h, &id).await;
    assert_eq!(state["state"], "connected", "{state}");
    for hang in hangs {
        let _ = hang.await;
    }
    // Capacity is back: the kept refresh token rotates once and the list resumes.
    let resumed = authorization::fetch(&engine.store, &engine.transport, &runtime)
        .await
        .unwrap();
    assert_eq!(resumed.unwrap().len(), 2);
    assert_eq!(
        trakt.with(|s| s.refresh_presented.clone()),
        ["REFRESH-TOKEN-SECRET-1"]
    );
}

/// Review (#95): a refresh claimed against one grant answers late, after a disconnect and a new
/// approval have recreated the connection and brought `revision` back to the claimed value. Its
/// rejection must not clear the new grant.
#[tokio::test]
async fn a_late_refresh_outcome_cannot_touch_a_newer_grant() {
    let (h, trakt, _) = setup().await;
    let id = h
        .create(private(
            &h,
            "Watchlist",
            "tv",
            json!({"client_id": CLIENT_ID}),
        ))
        .await;
    connect(&h, &trakt, &id).await;
    expire(&h, &id).await;
    let release = Arc::new(tokio::sync::Notify::new());
    trakt.with(|s| {
        s.refresh_mode = RefreshMode::Reject;
        s.hold_refresh = Some(release.clone());
    });
    let runtime = {
        let c = h.engine.store.db.connect().await.unwrap();
        h.engine.store.runtime(&c, &id).await.unwrap().unwrap().1
    };
    let (store, transport) = (h.engine.store.clone(), h.engine.transport.clone());
    let late =
        tokio::spawn(async move { authorization::fetch(&store, &transport, &runtime).await });
    arrived(&trakt, "/oauth/token", 1).await;
    let claimed = revision(&h, &id).await;
    let (code, body) = h.call("DELETE", &auth_path(&id), Value::Null).await;
    assert_eq!(code, 200, "{body}");
    connect(&h, &trakt, &id).await;
    while revision(&h, &id).await < claimed {
        h.sql(&format!(
            "UPDATE import_list_oauth_connections SET revision=revision+1 WHERE list_id='{id}'"
        ))
        .await;
    }
    assert_eq!(revision(&h, &id).await, claimed);
    trakt.with(|s| s.hold_refresh = None);
    release.notify_one();
    let outcome = late.await.unwrap().unwrap();
    assert_eq!(outcome.unwrap_err().code(), "reconnect_required");
    let state = status(&h, &id).await;
    assert_eq!(state["state"], "connected", "{state}");
    assert_eq!(
        revision(&h, &id).await,
        claimed,
        "the new grant was not written"
    );
    assert_eq!(test_saved(&h, &id).await["ok"], true);
    assert_eq!(
        trakt.bearers().last().unwrap(),
        "Bearer ACCESS-TOKEN-SECRET-2",
        "the new grant's token serves the list"
    );
}

/// Review (#95): while a device poll is in flight it owns the session. A second poll (another tab
/// or a manual check) neither contacts the service nor expires the session, so a slow approval that
/// already consumed the code is kept.
#[tokio::test]
async fn an_in_flight_device_poll_owns_the_session_until_its_outcome() {
    let (h, trakt, _) = setup().await;
    let id = h
        .create(private(
            &h,
            "Watchlist",
            "tv",
            json!({"client_id": CLIENT_ID}),
        ))
        .await;
    start(&h, &id).await;
    due(&h, &id).await;
    trakt.script(&[200]);
    let release = Arc::new(tokio::sync::Notify::new());
    trakt.with(|s| s.hold_polls = Some(release.clone()));
    let (store, transport, poll_id) = (
        h.engine.store.clone(),
        h.engine.transport.clone(),
        id.clone(),
    );
    let first =
        tokio::spawn(async move { authorization::poll(&store, &transport, &poll_id).await });
    arrived(&trakt, "/oauth/device/token", 1).await;
    due(&h, &id).await;
    let second = poll(&h, &id).await;
    assert_eq!(second["session"]["status"], "pending", "{second}");
    h.sql(&format!(
        "UPDATE import_list_oauth_sessions SET expires_at=0 WHERE list_id='{id}'"
    ))
    .await;
    let third = poll(&h, &id).await;
    assert_eq!(third["session"]["status"], "pending", "{third}");
    assert_eq!(
        trakt.seen("/oauth/device/token").len(),
        1,
        "no second poll while one is in flight"
    );
    release.notify_one();
    let approved = serde_json::to_value(first.await.unwrap().unwrap()).unwrap();
    assert_eq!(approved["state"], "connected", "{approved}");
    assert_eq!(approved["session"]["status"], "approved");
}

/// Review (#95): a cancel issued while a slow start is still talking to the service takes effect
/// after it; the start cannot bring back the abandoned session.
#[tokio::test]
async fn a_cancel_during_a_slow_start_wins() {
    let (h, trakt, _) = setup().await;
    let id = h
        .create(private(
            &h,
            "Watchlist",
            "tv",
            json!({"client_id": CLIENT_ID}),
        ))
        .await;
    trakt.with(|s| s.device_delay = Duration::from_millis(1000));
    let (store, transport, start_id) = (
        h.engine.store.clone(),
        h.engine.transport.clone(),
        id.clone(),
    );
    let slow =
        tokio::spawn(async move { authorization::start(&store, &transport, &start_id).await });
    arrived(&trakt, "/oauth/device/code", 1).await;
    let (code, body) = h
        .call(
            "DELETE",
            &format!("{}/session", auth_path(&id)),
            Value::Null,
        )
        .await;
    assert_eq!(code, 200, "{body}");
    slow.await.unwrap().unwrap();
    let state = status(&h, &id).await;
    assert!(state["session"].is_null(), "{state}");
    assert_eq!(state["state"], "none");
}

#[tokio::test]
async fn smart_lists_require_their_own_grant_and_rotate_on_sync_in_both_domains() {
    let (h, trakt, _) = setup().await;
    for (media, kind) in [("tv", "shows"), ("movies", "movies")] {
        let mut draft = private(
            &h,
            &format!("Smart {kind}"),
            media,
            json!({"client_id":CLIENT_ID,"client_secret":CLIENT_SECRET}),
        );
        draft["settings"] = json!({"list_type":"smart_list","smart_list_id":"weekly-3","limit":1});
        let id = h.create(draft).await;
        let route = format!("/smart-lists/weekly-3/items/{kind}");
        assert_eq!(test_saved(&h, &id).await["error"], "reconnect_required");
        assert!(trakt.seen(&route).is_empty());
        connect(&h, &trakt, &id).await;
        assert_eq!(test_saved(&h, &id).await["item_count"], 1);
        let old = trakt.seen(&route)[0].headers["authorization"].clone();
        expire(&h, &id).await;
        let before = trakt.refresh_calls();
        let run = h.sync(&id).await;
        assert_eq!(run["added"], 1, "{run}");
        assert_eq!(trakt.refresh_calls(), before + 1);
        assert!(trakt.seen(&route).last().unwrap().headers["authorization"] != old);
        assert_no_leaks(&h, &trakt, &id).await;
        let (status, _) = h.call("DELETE", &auth_path(&id), Value::Null).await;
        assert_eq!(status, 200);
        let prior = trakt.seen(&route).len();
        assert_eq!(test_saved(&h, &id).await["error"], "reconnect_required");
        assert_eq!(trakt.seen(&route).len(), prior);
    }
    assert_eq!(
        h.count("SELECT count(*) FROM series WHERE tvdb_id=1001")
            .await,
        1
    );
    assert_eq!(h.count("SELECT count(*) FROM movies").await, 1);
}
