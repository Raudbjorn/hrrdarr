//! Account grants beyond Trakt (#121): plex.tv PIN sign-in for the Plex watchlist, Simkl PIN
//! authorization, and the MyAnimeList authorization code grant (PKCE) with refresh, against one
//! owned, stateful in-process fake of plex.tv, Simkl and MyAnimeList on loopback. Covers
//! authorization, renewal, disconnect, secret masking, isolation by list, provider and account,
//! grants kept through transient failures, and expired or denied PINs that leave the list as it
//! was. The live services are never contacted.
use super::import_lists_support;
use axum::{
    Router,
    body::Bytes,
    extract::State,
    http::{HeaderMap, Method, StatusCode, Uri},
    response::{IntoResponse, Response},
};
use import_lists_support::Harness;
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    sync::{Arc, Mutex},
};

const SIMKL_CLIENT: &str = "simkl-client-121";
const MAL_CLIENT: &str = "mal-client-121";
const MAL_SECRET: &str = "MAL-CLIENT-SECRET-121";
const STATIC_PLEX: &str = "STATIC-PLEX-TOKEN-SECRET-121";
const REDIRECT: &str = "https://hrrdarr.example/";
/// Every credential-shaped value the fake issues or the tests configure carries one of these.
const SECRET_MARKERS: &[&str] = &[
    "PLEX-TOKEN-SECRET",
    "SIMKL-TOKEN-SECRET",
    "ACCESS-TOKEN-SECRET",
    "REFRESH-TOKEN-SECRET",
    "AUTH-CODE-SECRET",
    "DEVICE-CODE-SECRET",
    MAL_SECRET,
];

/// One scripted answer to a PIN check.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Answer {
    Pending,
    Approve,
    SlowDown,
    Deny,
    Expire,
    Unavailable,
}

#[derive(Clone)]
struct Seen {
    method: String,
    target: String,
    headers: HashMap<String, String>,
    body: String,
}

#[derive(Default)]
struct FakeState {
    issued: u32,
    pins: i64,
    plex_script: VecDeque<Answer>,
    plex_tokens: HashSet<String>,
    plex_identifiers: Vec<String>,
    simkl_script: VecDeque<Answer>,
    simkl_tokens: HashSet<String>,
    /// MAL authorization codes: code -> (challenge, account, redirect).
    mal_codes: HashMap<String, (String, String, String)>,
    mal_access: HashMap<String, String>,
    mal_refresh: HashMap<String, String>,
    mal_lifetime: i64,
    refresh_presented: Vec<String>,
    /// When set, list reads answer this status (a partial outage).
    list_status: Option<u16>,
    /// When set, the next MAL list read reports its arrival on the first channel, waits for the
    /// second and is then refused (401): a grant can be replaced while the read is in flight.
    list_gate: Option<(
        tokio::sync::oneshot::Sender<()>,
        tokio::sync::oneshot::Receiver<()>,
    )>,
    seen: Vec<Seen>,
}

#[derive(Clone, Default)]
struct Fake(Arc<Mutex<FakeState>>);
impl Fake {
    fn with<R>(&self, f: impl FnOnce(&mut FakeState) -> R) -> R {
        f(&mut self.0.lock().unwrap())
    }
    fn seen(&self, prefix: &str) -> Vec<Seen> {
        self.with(|s| {
            s.seen
                .iter()
                .filter(|r| r.target.starts_with(prefix))
                .cloned()
                .collect()
        })
    }
    fn clear(&self) {
        self.with(|s| s.seen.clear());
    }
    /// The user approves a MAL authorization page: returns the code MAL would redirect with.
    fn mal_approve(&self, authorize_url: &str, account: &str) -> (String, String) {
        let url = url::Url::parse(authorize_url).unwrap();
        let q: HashMap<String, String> = url.query_pairs().into_owned().collect();
        assert_eq!(url.path(), "/v1/oauth2/authorize");
        assert_eq!(q["response_type"], "code");
        assert_eq!(q["client_id"], MAL_CLIENT);
        assert_eq!(q["code_challenge_method"], "plain");
        assert_eq!(q["redirect_uri"], REDIRECT);
        self.with(|s| {
            s.issued += 1;
            let code = format!("AUTH-CODE-SECRET-{}", s.issued);
            s.mal_codes.insert(
                code.clone(),
                (
                    q["code_challenge"].clone(),
                    account.to_owned(),
                    q["redirect_uri"].clone(),
                ),
            );
            (q["state"].clone(), code)
        })
    }
}

fn json_response(status: u16, body: Value) -> Response {
    (
        StatusCode::from_u16(status).unwrap(),
        [("content-type", "application/json")],
        body.to_string(),
    )
        .into_response()
}
fn bearer(headers: &HashMap<String, String>) -> Option<String> {
    headers
        .get("authorization")
        .and_then(|v| v.strip_prefix("Bearer "))
        .map(str::to_owned)
}

async fn handle(
    State(fake): State<Fake>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let target = uri
        .path_and_query()
        .map_or(uri.path().to_owned(), |p| p.as_str().to_owned());
    let headers: HashMap<String, String> = headers
        .iter()
        .map(|(k, v)| (k.as_str().to_owned(), v.to_str().unwrap_or("").to_owned()))
        .collect();
    let body = String::from_utf8_lossy(&body).into_owned();
    let query: HashMap<String, String> =
        url::form_urlencoded::parse(uri.query().unwrap_or("").as_bytes())
            .into_owned()
            .collect();
    // Taken and recorded under a short lock: the guard is never held across the wait.
    let gate = (uri.path() == "/v2/users/@me/animelist")
        .then(|| {
            fake.with(|s| {
                let gate = s.list_gate.take()?;
                s.seen.push(Seen {
                    method: method.to_string(),
                    target: target.clone(),
                    headers: headers.clone(),
                    body: body.clone(),
                });
                Some(gate)
            })
        })
        .flatten();
    if let Some((arrived, release)) = gate {
        let _ = arrived.send(());
        let _ = release.await;
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let mut s = fake.0.lock().unwrap();
    s.seen.push(Seen {
        method: method.to_string(),
        target: target.clone(),
        headers: headers.clone(),
        body: body.clone(),
    });
    let path = uri.path();
    // ------------------------------------------------------------------ plex.tv
    if path == "/api/v2/pins" && method == Method::POST {
        let Some(identifier) = headers.get("x-plex-client-identifier") else {
            return json_response(400, json!({}));
        };
        s.plex_identifiers.push(identifier.clone());
        s.pins += 1;
        let id = s.pins;
        return json_response(
            201,
            json!({"id": id, "code": format!("pincode{id}"), "expiresIn": 1800, "authToken": null}),
        );
    }
    if let Some(id) = path.strip_prefix("/api/v2/pins/") {
        if let Some(identifier) = headers.get("x-plex-client-identifier") {
            s.plex_identifiers.push(identifier.clone());
        }
        return match s.plex_script.pop_front().unwrap_or(Answer::Pending) {
            Answer::Pending => json_response(200, json!({"id": id, "authToken": null})),
            Answer::Approve => {
                s.issued += 1;
                let token = format!("PLEX-TOKEN-SECRET-{}", s.issued);
                s.plex_tokens.insert(token.clone());
                json_response(200, json!({"id": id, "authToken": token}))
            }
            Answer::SlowDown => StatusCode::TOO_MANY_REQUESTS.into_response(),
            Answer::Deny | Answer::Expire => StatusCode::NOT_FOUND.into_response(),
            Answer::Unavailable => StatusCode::SERVICE_UNAVAILABLE.into_response(),
        };
    }
    if path == "/library/sections/watchlist/all" {
        if let Some(status) = s.list_status {
            return StatusCode::from_u16(status).unwrap().into_response();
        }
        if !headers
            .get("x-plex-token")
            .is_some_and(|t| s.plex_tokens.contains(t))
        {
            return StatusCode::UNAUTHORIZED.into_response();
        }
        let start: usize = query
            .get("X-Plex-Container-Start")
            .and_then(|v| v.parse().ok())
            .unwrap_or(0);
        let rows = if start == 0 {
            json!([
                {"type": "show", "title": "Plex Show", "year": 2011,
                 "Guid": [{"id": "tvdb://1101"}, {"id": "imdb://tt0001101"}, {"id": "tmdb://9101"}]},
                {"type": "movie", "title": "Plex Movie", "year": 2012,
                 "Guid": [{"id": "tmdb://5102"}, {"id": "imdb://tt0005102"}, {"id": "tvdb://77"}]},
            ])
        } else {
            json!([
                {"type": "show", "title": "Second Page Show", "year": 2013,
                 "Guid": [{"id": "plex://show/abc"}, {"id": "tvdb://1103"}]},
            ])
        };
        return json_response(
            200,
            json!({"MediaContainer": {"totalSize": 3, "Metadata": rows}}),
        );
    }
    // ------------------------------------------------------------------ Simkl
    if path == "/oauth/pin" {
        if headers.get("simkl-api-key").map(String::as_str) != Some(SIMKL_CLIENT)
            || query.get("client_id").map(String::as_str) != Some(SIMKL_CLIENT)
        {
            return StatusCode::UNAUTHORIZED.into_response();
        }
        return json_response(
            200,
            json!({"result": "OK", "device_code": "DEVICE-CODE-SECRET-1", "user_code": "UC1",
                   "verification_url": "https://simkl.com/pin/", "expires_in": 900, "interval": 5}),
        );
    }
    if path.starts_with("/oauth/pin/") {
        return match s.simkl_script.pop_front().unwrap_or(Answer::Pending) {
            Answer::Pending => json_response(
                200,
                json!({"result": "KO", "message": "Authorization pending"}),
            ),
            Answer::SlowDown => json_response(200, json!({"result": "KO", "message": "Slow down"})),
            Answer::Deny => json_response(
                200,
                json!({"result": "KO", "message": "Access denied by user"}),
            ),
            Answer::Expire => StatusCode::NOT_FOUND.into_response(),
            Answer::Unavailable => StatusCode::BAD_GATEWAY.into_response(),
            Answer::Approve => {
                s.issued += 1;
                let token = format!("SIMKL-TOKEN-SECRET-{}", s.issued);
                s.simkl_tokens.insert(token.clone());
                json_response(200, json!({"result": "OK", "access_token": token}))
            }
        };
    }
    if let Some(rest) = path.strip_prefix("/sync/all-items/") {
        if let Some(status) = s.list_status {
            return StatusCode::from_u16(status).unwrap().into_response();
        }
        if headers.get("simkl-api-key").map(String::as_str) != Some(SIMKL_CLIENT)
            || !bearer(&headers).is_some_and(|t| s.simkl_tokens.contains(&t))
        {
            return StatusCode::UNAUTHORIZED.into_response();
        }
        let kind = rest.split('/').next().unwrap_or("");
        let show = |title: &str, kind: &str, ids: Value| json!({"show": {"title": title, "year": 2015, "ids": ids}, "anime_type": kind});
        return json_response(
            200,
            match kind {
                "shows" => {
                    json!({"shows": [{"show": {"title": "Simkl Show", "year": 2016, "ids": {"tvdb": "1201", "imdb": "tt0001201"}}}]})
                }
                "anime" => json!({"anime": [
                    show("Anime Series", "tv", json!({"tvdb": "1301", "tmdb": "9301", "mal": "1"})),
                    show("Anime OVA", "ova", json!({"tvdb": "1302"})),
                    // A TMDb id on a series row is a TV id: never a movie and never a TVDB id.
                    show("Tmdb Only Series", "tv", json!({"tmdb": "9399"})),
                    show("Twin Title", "ona", json!({"mal": "7"})),
                    show("Anime Film", "movie", json!({"tmdb": "5301", "imdb": "tt0005301"})),
                    // A film without a TMDb id: Radarr skips it; here it stays unresolved even
                    // though its IMDb id and title would match a catalogue movie.
                    show("Film Without Tmdb", "movie", json!({"imdb": "tt0005302"})),
                    show("Music Clip", "music video", json!({"tvdb": "1399", "tmdb": "5399"})),
                    show("Unknown Kind", "", json!({"tvdb": "1398"})),
                    json!({"show": {"title": "Untyped", "ids": {"tvdb": "1397"}}}),
                ]}),
                _ => {
                    json!({"movies": [{"movie": {"title": "Simkl Movie", "year": 2017, "ids": {"tmdb": "5201"}}}]})
                }
            },
        );
    }
    // ------------------------------------------------------------------ MyAnimeList
    if path == "/v1/oauth2/token" && method == Method::POST {
        let form: HashMap<String, String> = url::form_urlencoded::parse(body.as_bytes())
            .into_owned()
            .collect();
        if form.get("client_id").map(String::as_str) != Some(MAL_CLIENT)
            || form.get("client_secret").map(String::as_str) != Some(MAL_SECRET)
        {
            return json_response(401, json!({"error": "invalid_client"}));
        }
        let account = match form.get("grant_type").map(String::as_str) {
            Some("authorization_code") => {
                let Some((challenge, account, redirect)) =
                    form.get("code").and_then(|code| s.mal_codes.remove(code))
                else {
                    return json_response(400, json!({"error": "invalid_grant"}));
                };
                if form.get("code_verifier") != Some(&challenge)
                    || form.get("redirect_uri") != Some(&redirect)
                {
                    return json_response(400, json!({"error": "invalid_grant"}));
                }
                account
            }
            Some("refresh_token") => {
                let presented = form.get("refresh_token").cloned().unwrap_or_default();
                s.refresh_presented.push(presented.clone());
                match s.mal_refresh.remove(&presented) {
                    Some(account) => account,
                    None => return json_response(400, json!({"error": "invalid_grant"})),
                }
            }
            _ => return json_response(400, json!({"error": "unsupported_grant_type"})),
        };
        s.issued += 1;
        let access = format!("ACCESS-TOKEN-SECRET-MAL-{}", s.issued);
        let refresh = format!("REFRESH-TOKEN-SECRET-MAL-{}", s.issued);
        s.mal_access.insert(access.clone(), account.clone());
        s.mal_refresh.insert(refresh.clone(), account);
        let lifetime = if s.mal_lifetime > 0 {
            s.mal_lifetime
        } else {
            2_678_400
        };
        return json_response(
            200,
            json!({"token_type": "Bearer", "expires_in": lifetime, "access_token": access, "refresh_token": refresh}),
        );
    }
    if path == "/v2/users/@me" {
        return match bearer(&headers).and_then(|t| s.mal_access.get(&t).cloned()) {
            Some(account) => json_response(200, json!({"id": 1, "name": account})),
            None => StatusCode::UNAUTHORIZED.into_response(),
        };
    }
    if path == "/v2/users/@me/animelist" {
        if let Some(status) = s.list_status {
            return StatusCode::from_u16(status).unwrap().into_response();
        }
        if !bearer(&headers).is_some_and(|t| s.mal_access.contains_key(&t)) {
            return StatusCode::UNAUTHORIZED.into_response();
        }
        return json_response(
            200,
            json!({"data": [
                {"node": {"id": 1, "title": "High Score Show", "start_season": {"year": 2001}}, "list_status": {"status": "watching", "score": 9}},
                {"node": {"id": 2, "title": "Low Score Show"}, "list_status": {"status": "watching", "score": 3}},
                {"node": {"id": 3, "title": "Unscored Show"}},
                {"node": {"id": 4, "title": "Edge Score Show"}, "list_status": {"score": 7}},
            ], "paging": {}}),
        );
    }
    StatusCode::NOT_FOUND.into_response()
}

async fn setup() -> (Harness, Fake) {
    let fake = Fake::default();
    let app = Router::new().fallback(handle).with_state(fake.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let h = Harness::with_origins(
        [
            "https://plex.tv",
            "https://metadata.provider.plex.tv",
            "https://api.simkl.com",
            "https://myanimelist.net",
            "https://api.myanimelist.net",
        ]
        .iter()
        .map(|o| ((*o).to_owned(), base.clone()))
        .collect(),
    )
    .await;
    (h, fake)
}

fn list(h: &Harness, imp: &str, media: &str, settings: Value, secrets: Value) -> Value {
    let mut input = h.input(
        &format!("{imp}-{}", uuid::Uuid::new_v4()),
        imp,
        media,
        settings,
    );
    input["secrets"] = secrets;
    input["enable_automatic_add"] = json!(false);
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
/// Polls once with the server's pacing fence lifted (pacing itself is covered for Trakt).
async fn poll(h: &Harness, id: &str) -> Value {
    h.sql(&format!(
        "UPDATE import_list_oauth_sessions SET next_poll_at=0 WHERE list_id='{id}'"
    ))
    .await;
    let (code, body) = h
        .call("POST", &format!("{}/poll", auth_path(id)), Value::Null)
        .await;
    assert_eq!(code, 200, "{body}");
    body
}
async fn complete(h: &Harness, state: &str, code: &str) -> (u16, Value) {
    h.call(
        "POST",
        "/api/v1/importlist/authorization/complete",
        json!({"state": state, "code": code}),
    )
    .await
}
/// The list's current revision, which an update must name.
async fn revision(h: &Harness, id: &str) -> Value {
    let (_, list) = h
        .call("GET", &format!("/api/v1/importlist/{id}"), Value::Null)
        .await;
    list["revision"].clone()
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
async fn credentials(h: &Harness, id: &str) -> String {
    let c = h.db.connect().await.unwrap();
    let mut rows = c
        .query(
            "SELECT hex(credentials) FROM import_list_oauth_connections WHERE list_id=?",
            [id.to_owned()],
        )
        .await
        .unwrap();
    match rows.next().await.unwrap() {
        Some(row) => row.get::<Option<String>>(0).unwrap().unwrap_or_default(),
        None => String::new(),
    }
}
async fn item_titles(h: &Harness, id: &str) -> Vec<Value> {
    h.items(id, "pending")
        .await
        .iter()
        .map(|i| json!([i["title"], i["tvdb_id"], i["tmdb_id"], i["imdb_id"]]))
        .collect()
}

/// No API response, stored column or recorded URL carries a credential or a service body.
async fn assert_no_leaks(h: &Harness, fake: &Fake, id: &str) {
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
            ("import_lists", "last_error"),
            ("import_list_oauth_connections", "credentials"),
            ("import_list_oauth_connections", "reason"),
            ("import_list_oauth_sessions", "device_code"),
            ("import_list_oauth_sessions", "verification_url"),
            ("import_list_oauth_sessions", "error_code"),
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
        for r in fake.seen("") {
            assert!(!r.target.contains(marker), "{marker} in a URL");
        }
    }
}

// ------------------------------------------------------------------------------- plex.tv sign-in

#[tokio::test]
async fn plex_sign_in_reads_the_watchlist_across_pages_and_disconnects() {
    let (h, fake) = setup().await;
    let (_, schema) = h
        .call("GET", "/api/v1/importlist/schema", Value::Null)
        .await;
    let method = |name: &str| {
        schema["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["implementation"] == name)
            .unwrap()["authorization"]
            .clone()
    };
    assert_eq!(
        [
            method("plex"),
            method("simkl"),
            method("mal"),
            method("trakt"),
            method("anilist")
        ],
        [
            json!("pin"),
            json!("device"),
            json!("redirect"),
            json!("device"),
            Value::Null
        ]
    );
    // A Plex list is saved without a token, then signed in.
    let id = h.create(list(&h, "plex", "tv", json!({}), json!({}))).await;
    assert_eq!(test_saved(&h, &id).await["error"], "invalid_settings");
    let started = start(&h, &id).await;
    assert_eq!(started["method"], "pin");
    let session = &started["session"];
    assert_eq!(session["status"], "pending");
    assert_eq!(session["user_code"], "pincode1");
    let url = session["verification_url"].as_str().unwrap();
    assert!(
        url.starts_with("https://app.plex.tv/auth#?clientID=hrrdarr-"),
        "{url}"
    );
    assert!(url.contains("&code=pincode1&"), "{url}");
    // Pending, then a transient outage: the session keeps waiting.
    fake.with(|s| s.plex_script.extend([Answer::Pending, Answer::Unavailable]));
    assert_eq!(poll(&h, &id).await["session"]["status"], "pending");
    let outage = poll(&h, &id).await;
    assert_eq!(
        (
            outage["session"]["status"].clone(),
            outage["session"]["error_code"].clone()
        ),
        (json!("pending"), json!("server_error"))
    );
    fake.with(|s| s.plex_script.push_back(Answer::Approve));
    let connected = poll(&h, &id).await;
    assert_eq!(connected["state"], "connected", "{connected}");
    assert_eq!(connected["session"]["status"], "approved");
    // A Plex token does not expire and is never refreshed.
    assert_eq!(
        (
            connected["expires_at"].clone(),
            connected["refresh_after"].clone()
        ),
        (Value::Null, Value::Null)
    );
    // One stable client identifier per install for the PIN, its checks and a restarted process.
    let identifiers = fake.with(|s| s.plex_identifiers.clone());
    assert!(identifiers.len() >= 4 && identifiers.iter().all(|i| *i == identifiers[0]));
    let again = h
        .create(list(&h, "plex", "movies", json!({}), json!({})))
        .await;
    start(&h, &again).await;
    assert_eq!(
        fake.with(|s| s.plex_identifiers.last().cloned()).unwrap(),
        identifiers[0]
    );

    // The grant's token reads both watchlist pages; GUIDs keep their schemes per domain.
    fake.clear();
    let run = h.sync(&id).await;
    assert_eq!(
        (run["status"].clone(), run["items_fetched"].clone()),
        (json!("succeeded"), json!(2)),
        "{run}"
    );
    assert_eq!(
        item_titles(&h, &id).await,
        vec![
            json!(["Plex Show", 1101, null, "tt0001101"]),
            json!(["Second Page Show", 1103, null, null])
        ]
    );
    let reads = fake.seen("/library/sections/watchlist/all");
    assert_eq!(reads.len(), 2);
    for r in &reads {
        assert_eq!(
            r.headers.get("x-plex-token").map(String::as_str),
            Some("PLEX-TOKEN-SECRET-1")
        );
    }
    assert_no_leaks(&h, &fake, &id).await;

    // A transient outage or a refused read keeps the grant (Plex tokens cannot be refreshed).
    let before = credentials(&h, &id).await;
    for (outage, code) in [(503, "server_error"), (401, "authentication")] {
        fake.with(|s| s.list_status = Some(outage));
        assert_eq!(test_saved(&h, &id).await["error"], code);
        assert_eq!(status(&h, &id).await["state"], "connected");
        assert_eq!(credentials(&h, &id).await, before);
    }
    fake.with(|s| s.list_status = None);
    assert_eq!(test_saved(&h, &id).await["item_count"], 2);

    // Disconnect forgets the grant here; a pasted token is used again.
    let (code, body) = h.call("DELETE", &auth_path(&id), Value::Null).await;
    assert_eq!((code, body["state"].clone()), (200, json!("none")));
    assert_eq!(test_saved(&h, &id).await["error"], "invalid_settings");
    fake.with(|s| s.plex_tokens.insert(STATIC_PLEX.to_owned()));
    let mut edit = list(&h, "plex", "tv", json!({}), json!({"token": STATIC_PLEX}));
    edit["name"] = json!("Plex static");
    edit["revision"] = revision(&h, &id).await;
    let (code, body) = h
        .call("PUT", &format!("/api/v1/importlist/{id}"), edit)
        .await;
    assert_eq!(code, 200, "{body}");
    fake.clear();
    assert_eq!(test_saved(&h, &id).await["ok"], true);
    assert_eq!(
        fake.seen("/library")[0]
            .headers
            .get("x-plex-token")
            .map(String::as_str),
        Some(STATIC_PLEX)
    );
}

#[tokio::test]
async fn an_expired_or_refused_pin_leaves_the_existing_grant_and_list_unchanged() {
    let (h, fake) = setup().await;
    let id = h
        .create(list(&h, "plex", "movies", json!({}), json!({})))
        .await;
    start(&h, &id).await;
    fake.with(|s| s.plex_script.push_back(Answer::Approve));
    assert_eq!(poll(&h, &id).await["state"], "connected");
    let grant = credentials(&h, &id).await;
    let (_, before) = h
        .call("GET", &format!("/api/v1/importlist/{id}"), Value::Null)
        .await;

    // A new sign-in whose PIN expires on plex.tv.
    start(&h, &id).await;
    fake.with(|s| s.plex_script.push_back(Answer::Expire));
    let expired = poll(&h, &id).await;
    assert_eq!(
        (
            expired["state"].clone(),
            expired["session"]["status"].clone()
        ),
        (json!("connected"), json!("expired"))
    );
    // A PIN that expires locally is never checked again.
    start(&h, &id).await;
    h.sql(&format!(
        "UPDATE import_list_oauth_sessions SET expires_at=strftime('%s','now')-1 WHERE list_id='{id}'"
    ))
    .await;
    fake.clear();
    assert_eq!(poll(&h, &id).await["session"]["status"], "expired");
    assert!(fake.seen("/api/v2/pins").is_empty());
    // plex.tv refusing the client ends the session with a stable class.
    start(&h, &id).await;
    fake.with(|s| s.plex_script.push_back(Answer::Deny));
    assert_eq!(poll(&h, &id).await["session"]["status"], "expired");

    assert_eq!(credentials(&h, &id).await, grant);
    let (_, after) = h
        .call("GET", &format!("/api/v1/importlist/{id}"), Value::Null)
        .await;
    assert_eq!(before, after);
    assert_eq!(test_saved(&h, &id).await["item_count"], 1);
    // Cancelling a pending sign-in keeps the connection too.
    start(&h, &id).await;
    let (code, cancelled) = h
        .call(
            "DELETE",
            &format!("{}/session", auth_path(&id)),
            Value::Null,
        )
        .await;
    assert_eq!(
        (code, cancelled["state"].clone()),
        (200, json!("connected"))
    );
    assert_eq!(credentials(&h, &id).await, grant);
    assert_no_leaks(&h, &fake, &id).await;
}

// ------------------------------------------------------------------------------- Simkl PIN

#[tokio::test]
async fn simkl_pin_authorizes_and_reads_shows_movies_and_disambiguated_anime() {
    let (h, fake) = setup().await;
    let secrets = json!({"client_id": SIMKL_CLIENT});
    let tv = h
        .create(list(
            &h,
            "simkl",
            "tv",
            json!({"catalog": "anime", "list_status": "watching"}),
            secrets.clone(),
        ))
        .await;
    let started = start(&h, &tv).await;
    assert_eq!(started["method"], "device");
    assert_eq!(started["session"]["user_code"], "UC1");
    assert_eq!(
        started["session"]["verification_url"],
        "https://simkl.com/pin/"
    );
    assert_eq!(started["session"]["interval_seconds"], 5);
    fake.with(|s| {
        s.simkl_script
            .extend([Answer::Pending, Answer::SlowDown, Answer::Unavailable])
    });
    assert_eq!(poll(&h, &tv).await["session"]["status"], "pending");
    let slowed = poll(&h, &tv).await;
    assert_eq!(
        (
            slowed["session"]["interval_seconds"].clone(),
            slowed["session"]["error_code"].clone()
        ),
        (json!(10), json!("slow_down"))
    );
    assert_eq!(poll(&h, &tv).await["session"]["error_code"], "server_error");
    fake.with(|s| s.simkl_script.push_back(Answer::Approve));
    let connected = poll(&h, &tv).await;
    assert_eq!(connected["state"], "connected", "{connected}");
    assert_eq!(connected["expires_at"], Value::Null);

    // The anime catalog: series-shaped rows only, TVDB ids only (a series' TMDb id is a TV id).
    let run = h.sync(&tv).await;
    assert_eq!(run["status"], "succeeded", "{run}");
    assert_eq!(
        item_titles(&h, &tv).await,
        vec![
            json!(["Anime Series", 1301, null, null]),
            json!(["Anime OVA", 1302, null, null]),
            json!(["Tmdb Only Series", null, null, null]),
            json!(["Twin Title", null, null, null]),
        ]
    );
    let read = fake.seen("/sync/all-items/").pop().unwrap();
    assert_eq!(read.target, "/sync/all-items/anime/watching");
    assert_eq!(
        read.headers.get("simkl-api-key").map(String::as_str),
        Some(SIMKL_CLIENT)
    );
    assert_eq!(
        read.headers.get("authorization").map(String::as_str),
        Some("Bearer SIMKL-TOKEN-SECRET-1")
    );

    // End to end: an anime series without a TVDB id is matched by exact title only, and a title
    // two shows share stays unresolved instead of being guessed.
    h.meta.show(1301, "Anime Series", Some(2015));
    h.meta.show(1302, "Anime OVA", Some(2015));
    h.meta.show(1401, "Twin Title", Some(2015));
    h.meta.show(1402, "Twin Title", Some(2015));
    h.meta.show(1403, "Tmdb Only Series", Some(2015));
    let mut adding = list(
        &h,
        "simkl",
        "tv",
        json!({"catalog": "anime", "list_status": "watching"}),
        secrets.clone(),
    );
    adding["enable_automatic_add"] = json!(true);
    let adder = h.create(adding).await;
    start(&h, &adder).await;
    fake.with(|s| s.simkl_script.push_back(Answer::Approve));
    assert_eq!(poll(&h, &adder).await["state"], "connected");
    let run = h.sync(&adder).await;
    assert_eq!(
        (run["added"].clone(), run["unresolved"].clone()),
        (json!(3), json!(1)),
        "{run}"
    );
    let unresolved = h.items(&adder, "unresolved").await;
    assert_eq!(unresolved.len(), 1);
    assert_eq!(unresolved[0]["title"], "Twin Title");
    assert_eq!(
        h.count("SELECT count(*) FROM series WHERE tvdb_id IN (1401,1402)")
            .await,
        0
    );

    // A movie list of the anime catalog keeps only films. A film is added by its TMDb id; one
    // without a TMDb id stays unresolved, with no IMDb or title fallback.
    h.meta
        .movie(5301, "Anime Film", Some(2015), Some("tt0005301"));
    h.meta
        .movie(5302, "Film Without Tmdb", Some(2015), Some("tt0005302"));
    let mut films = list(
        &h,
        "simkl",
        "movies",
        json!({"catalog": "anime"}),
        secrets.clone(),
    );
    films["enable_automatic_add"] = json!(true);
    let movies = h.create(films).await;
    start(&h, &movies).await;
    fake.with(|s| s.simkl_script.push_back(Answer::Approve));
    assert_eq!(poll(&h, &movies).await["state"], "connected");
    let run = h.sync(&movies).await;
    assert_eq!(
        (
            run["status"].clone(),
            run["added"].clone(),
            run["unresolved"].clone()
        ),
        (json!("succeeded"), json!(1), json!(1)),
        "{run}"
    );
    let unresolved = h.items(&movies, "unresolved").await;
    assert_eq!(
        (
            unresolved.len(),
            unresolved[0]["title"].clone(),
            unresolved[0]["imdb_id"].clone()
        ),
        (1, json!("Film Without Tmdb"), json!("tt0005302"))
    );
    assert_eq!(
        h.count("SELECT count(*) FROM movies").await,
        1,
        "only the film with a TMDb id is added"
    );
    assert!(
        !h.meta
            .lookups
            .lock()
            .unwrap()
            .iter()
            .any(|l| l.contains("5302") || l.contains("Film Without")),
        "no IMDb or title lookup for a film without a TMDb id"
    );
    // The standard catalogs are unchanged.
    let shows = h.create(list(&h, "simkl", "tv", json!({}), secrets)).await;
    start(&h, &shows).await;
    fake.with(|s| s.simkl_script.push_back(Answer::Approve));
    poll(&h, &shows).await;
    assert_eq!(h.sync(&shows).await["status"], "succeeded");
    assert_eq!(
        item_titles(&h, &shows).await,
        vec![json!(["Simkl Show", 1201, null, "tt0001201"])]
    );
    assert_eq!(
        fake.seen("/sync/all-items/").last().unwrap().target,
        "/sync/all-items/shows/plantowatch"
    );
    assert_no_leaks(&h, &fake, &tv).await;
}

#[tokio::test]
async fn a_denied_simkl_pin_keeps_the_static_token_and_says_why() {
    let (h, fake) = setup().await;
    fake.with(|s| {
        s.simkl_tokens
            .insert("SIMKL-TOKEN-SECRET-static".to_owned())
    });
    let id = h
        .create(list(
            &h,
            "simkl",
            "movies",
            json!({}),
            json!({"client_id": SIMKL_CLIENT, "access_token": "SIMKL-TOKEN-SECRET-static"}),
        ))
        .await;
    start(&h, &id).await;
    fake.with(|s| s.simkl_script.push_back(Answer::Deny));
    let denied = poll(&h, &id).await;
    assert_eq!(
        (denied["state"].clone(), denied["session"]["status"].clone()),
        (json!("none"), json!("denied"))
    );
    assert_eq!(
        h.count("SELECT count(*) FROM import_list_oauth_connections")
            .await,
        0
    );
    fake.clear();
    assert_eq!(test_saved(&h, &id).await["item_count"], 1);
    assert_eq!(
        fake.seen("/sync")[0]
            .headers
            .get("authorization")
            .map(String::as_str),
        Some("Bearer SIMKL-TOKEN-SECRET-static")
    );
    // A Simkl app id the service refuses cannot start a sign-in; nothing is stored.
    let bad = h
        .create(list(
            &h,
            "simkl",
            "tv",
            json!({}),
            json!({"client_id": "wrong-client"}),
        ))
        .await;
    let (code, body) = h.call("POST", &auth_path(&bad), Value::Null).await;
    assert_eq!(
        (code, body["error"]["code"].clone()),
        (502, json!("authorization_start_failed")),
        "{body}"
    );
    // Like a rejected client on a PIN check, the start says which setting to fix.
    assert_eq!(
        body["error"]["message"],
        "Simkl rejected this list's client id. Check it, save the list, and start again.",
        "{body}"
    );
    assert_eq!(status(&h, &bad).await["session"], Value::Null);
    assert_no_leaks(&h, &fake, &id).await;
}

// ------------------------------------------------------------------------------- MyAnimeList

fn mal_list(h: &Harness, username: Option<&str>, min_score: i64) -> Value {
    let mut settings = json!({"redirect_uri": REDIRECT, "min_score": min_score, "status": "all"});
    if let Some(user) = username {
        settings["username"] = json!(user);
    }
    list(
        h,
        "mal",
        "tv",
        settings,
        json!({"client_id": MAL_CLIENT, "client_secret": MAL_SECRET}),
    )
}
/// Starts and completes a MAL grant for `account`; returns the final status.
async fn mal_connect(h: &Harness, fake: &Fake, id: &str, account: &str) -> Value {
    let started = start(h, id).await;
    assert_eq!(started["method"], "redirect");
    let (state, code) = fake.mal_approve(
        started["session"]["verification_url"].as_str().unwrap(),
        account,
    );
    let (status, body) = complete(h, &state, &code).await;
    assert_eq!(status, 200, "{body}");
    body
}

#[tokio::test]
async fn mal_grant_is_single_use_refreshes_and_filters_by_score() {
    let (h, fake) = setup().await;
    let id = h.create(mal_list(&h, Some("Alice"), 7)).await;
    let started = start(&h, &id).await;
    let session = &started["session"];
    assert_eq!(
        (session["status"].clone(), session["user_code"].clone()),
        (json!("pending"), json!("browser"))
    );
    let url = session["verification_url"].as_str().unwrap();
    assert!(
        url.starts_with("https://myanimelist.net/v1/oauth2/authorize?"),
        "{url}"
    );
    // Nothing reaches MAL until the redirect comes back.
    assert!(fake.seen("").is_empty());
    let (state, code) = fake.mal_approve(url, "alice");

    // Malformed answers, and a state for another list, are refused without contacting MAL.
    let other = h.create(mal_list(&h, None, 0)).await;
    let other_state = format!(
        "{}{}",
        uuid::Uuid::parse_str(&other).unwrap().simple(),
        &state[32..]
    );
    for (bad_state, bad_code) in [
        ("short", code.as_str()),
        (&state[..63], code.as_str()),
        (other_state.as_str(), code.as_str()),
        (
            &format!("{}{}", &state[..32], "0".repeat(32)),
            code.as_str(),
        ),
        (state.as_str(), "has space"),
    ] {
        let (status, body) = complete(&h, bad_state, bad_code).await;
        assert_eq!(
            (status, body["error"]["code"].clone()),
            (400, json!("authorization_state_invalid")),
            "{body}"
        );
    }
    assert!(fake.seen("/v1/oauth2/token").is_empty());
    assert_eq!(status(&h, &id).await["session"]["status"], "pending");

    let (code_status, connected) = complete(&h, &state, &code).await;
    assert_eq!(code_status, 200, "{connected}");
    assert_eq!(connected["state"], "connected", "{connected}");
    assert_eq!(connected["session"]["status"], "approved");
    let exchange = &fake.seen("/v1/oauth2/token")[0];
    assert_eq!(exchange.method, "POST");
    assert!(exchange.body.contains("grant_type=authorization_code"));
    assert!(exchange.body.contains("code_verifier="));
    // The same answer again is refused: the state is single use.
    let (again, body) = complete(&h, &state, &code).await;
    assert_eq!(
        (again, body["error"]["code"].clone()),
        (400, json!("authorization_state_invalid"))
    );

    // The granted account's own list, scores below the minimum dropped (unscored counts as 0).
    fake.clear();
    let run = h.sync(&id).await;
    assert_eq!(run["status"], "succeeded", "{run}");
    let titles: Vec<Value> = item_titles(&h, &id)
        .await
        .iter()
        .map(|r| r[0].clone())
        .collect();
    assert_eq!(titles, [json!("High Score Show"), json!("Edge Score Show")]);
    let read = &fake.seen("/v2/users/@me/animelist")[0];
    assert!(
        read.target.contains("fields=start_season%2Clist_status"),
        "{}",
        read.target
    );
    assert!(
        !read.target.contains("status="),
        "all omits the status filter"
    );
    assert_eq!(
        read.headers.get("authorization").map(String::as_str),
        Some("Bearer ACCESS-TOKEN-SECRET-MAL-2")
    );
    assert!(!read.headers.contains_key("x-mal-client-id"));

    // Renewal: a due token is refreshed once, the replacement is used and the spent refresh
    // token is never presented again.
    h.sql(&format!(
        "UPDATE import_list_oauth_connections SET refresh_after=0,revision=revision+1 WHERE list_id='{id}'"
    ))
    .await;
    fake.clear();
    assert_eq!(test_saved(&h, &id).await["item_count"], 2);
    assert_eq!(
        fake.with(|s| s.refresh_presented.clone()),
        ["REFRESH-TOKEN-SECRET-MAL-2"]
    );
    let renewed = status(&h, &id).await;
    assert_eq!(renewed["state"], "connected");
    assert!(renewed["refreshed_at"].is_i64() && renewed["expires_at"].is_i64());
    assert_eq!(
        fake.seen("/v2/users/@me/animelist")[0]
            .headers
            .get("authorization")
            .map(String::as_str),
        Some("Bearer ACCESS-TOKEN-SECRET-MAL-3")
    );
    let refresh = &fake.seen("/v1/oauth2/token")[0];
    assert!(refresh.body.contains("grant_type=refresh_token"));
    // A transient outage of the list keeps the renewed grant.
    let kept = credentials(&h, &id).await;
    fake.with(|s| s.list_status = Some(502));
    assert_eq!(test_saved(&h, &id).await["error"], "server_error");
    assert_eq!(
        (
            status(&h, &id).await["state"].clone(),
            credentials(&h, &id).await
        ),
        (json!("connected"), kept)
    );
    fake.with(|s| s.list_status = None);

    // A refused refresh requires reconnecting; list data stays.
    fake.with(|s| s.mal_refresh.clear());
    h.sql(&format!(
        "UPDATE import_list_oauth_connections SET refresh_after=0,revision=revision+1 WHERE list_id='{id}'"
    ))
    .await;
    assert_eq!(test_saved(&h, &id).await["error"], "reconnect_required");
    let required = status(&h, &id).await;
    assert_eq!(
        (required["state"].clone(), required["reason"].clone()),
        (json!("reconnect_required"), json!("refresh_rejected"))
    );
    assert_eq!(h.items(&id, "pending").await.len(), 2);
    // Reconnecting resumes.
    assert_eq!(
        mal_connect(&h, &fake, &id, "alice").await["state"],
        "connected"
    );
    assert_eq!(test_saved(&h, &id).await["item_count"], 2);
    assert_no_leaks(&h, &fake, &id).await;
}

#[tokio::test]
async fn mal_rejects_a_grant_for_another_account_and_expired_answers() {
    let (h, fake) = setup().await;
    let id = h.create(mal_list(&h, Some("bob"), 0)).await;
    // Approved as alice for a list that names bob: discarded, the list is unchanged.
    let failed = mal_connect(&h, &fake, &id, "alice").await;
    assert_eq!(
        (
            failed["state"].clone(),
            failed["session"]["status"].clone(),
            failed["session"]["error_code"].clone()
        ),
        (json!("none"), json!("failed"), json!("account_mismatch"))
    );
    assert_eq!(
        h.count("SELECT count(*) FROM import_list_oauth_connections")
            .await,
        0
    );
    // Without a connection the public list of the named user is read with the client id.
    // (Its feed is not served by this fake, so the read fails, but it is the public request.)
    fake.clear();
    test_saved(&h, &id).await;
    let public = &fake.seen("/v2/users/")[0];
    assert!(
        public.target.starts_with("/v2/users/bob/animelist?"),
        "{}",
        public.target
    );
    assert_eq!(
        public.headers.get("x-mal-client-id").map(String::as_str),
        Some(MAL_CLIENT)
    );

    // The right account connects.
    assert_eq!(
        mal_connect(&h, &fake, &id, "Bob").await["state"],
        "connected"
    );
    assert_eq!(test_saved(&h, &id).await["item_count"], 4);
    // An edit (or an unsaved draft) naming another account never reads with bob's grant.
    let grant = credentials(&h, &id).await;
    let mut edit = mal_list(&h, Some("carol"), 0);
    edit.as_object_mut().unwrap().remove("secrets");
    edit["revision"] = revision(&h, &id).await;
    let (code, _) = h
        .call("PUT", &format!("/api/v1/importlist/{id}"), edit.clone())
        .await;
    assert_eq!(code, 200);
    fake.clear();
    assert_eq!(test_saved(&h, &id).await["error"], "invalid_settings");
    assert!(fake.seen("/v2/users/@me/animelist").is_empty());
    assert_eq!(
        credentials(&h, &id).await,
        grant,
        "the grant is kept, only unused"
    );
    edit["settings"]["username"] = json!("bob");
    edit["revision"] = revision(&h, &id).await;
    let (code, _) = h
        .call("PUT", &format!("/api/v1/importlist/{id}"), edit)
        .await;
    assert_eq!(code, 200);
    assert_eq!(test_saved(&h, &id).await["item_count"], 4);

    // An answer that arrives after the session expired is refused, and nothing is exchanged.
    let started = start(&h, &id).await;
    let (state, code) = fake.mal_approve(
        started["session"]["verification_url"].as_str().unwrap(),
        "bob",
    );
    h.sql(&format!(
        "UPDATE import_list_oauth_sessions SET expires_at=strftime('%s','now')-1 WHERE list_id='{id}'"
    ))
    .await;
    fake.clear();
    let (late, body) = complete(&h, &state, &code).await;
    assert_eq!(
        (late, body["error"]["code"].clone()),
        (400, json!("authorization_state_invalid"))
    );
    assert!(fake.seen("/v1/oauth2/token").is_empty());
    assert_eq!(status(&h, &id).await["state"], "connected");
    // A code MAL refuses fails the session with a stable class and keeps the connection.
    let started = start(&h, &id).await;
    let (state, _) = fake.mal_approve(
        started["session"]["verification_url"].as_str().unwrap(),
        "bob",
    );
    let (code_status, refused) = complete(&h, &state, "AUTH-CODE-SECRET-forged").await;
    assert_eq!(code_status, 200);
    assert_eq!(
        (
            refused["state"].clone(),
            refused["session"]["error_code"].clone()
        ),
        (json!("connected"), json!("code_rejected"))
    );
    assert_eq!(credentials(&h, &id).await, grant);
    // The redirect URL is validated on save: absolute http(s), no user info or fragment. It is
    // never fetched by this server, so loopback and private addresses are accepted.
    for (bad, why) in [
        ("not a url", "relative"),
        ("ftp://hrrdarr.example/", "scheme"),
        ("https://user:pw@hrrdarr.example/", "user info"),
        ("https://hrrdarr.example/#settings", "fragment"),
        ("/api/v1/importlist", "relative path"),
    ] {
        let mut input = mal_list(&h, None, 0);
        input["settings"]["redirect_uri"] = json!(bad);
        let (code, body) = h.call("POST", "/api/v1/importlist", input).await;
        assert_eq!(code, 400, "{why}: {body}");
    }
    for good in [
        "http://127.0.0.1:8989/",
        "http://192.168.1.10/hrrdarr/",
        REDIRECT,
    ] {
        let mut input = mal_list(&h, None, 0);
        input["settings"]["redirect_uri"] = json!(good);
        let (code, body) = h.call("POST", "/api/v1/importlist", input).await;
        assert_eq!(code, 201, "{good}: {body}");
    }
    assert_no_leaks(&h, &fake, &id).await;
}

/// A completion in flight owns the session; one that never finished fails the session rather than
/// letting the same answer be exchanged again once its claim is old.
#[tokio::test]
async fn an_interrupted_mal_completion_is_never_exchanged_again() {
    let (h, fake) = setup().await;
    let id = h.create(mal_list(&h, None, 0)).await;
    let started = start(&h, &id).await;
    let (state, code) = fake.mal_approve(
        started["session"]["verification_url"].as_str().unwrap(),
        "alice",
    );
    let claim = |age: i64| {
        format!(
            "UPDATE import_list_oauth_sessions SET poll_claimed_at=strftime('%s','now')-{age} WHERE list_id='{id}'"
        )
    };
    fake.clear();
    // A completion still in flight: a concurrent answer is refused and the session stays pending.
    h.sql(&claim(5)).await;
    let (busy, body) = complete(&h, &state, &code).await;
    assert_eq!(
        (busy, body["error"]["code"].clone()),
        (400, json!("authorization_state_invalid"))
    );
    assert_eq!(status(&h, &id).await["session"]["status"], "pending");
    // Its claim went stale without an outcome: the answer may be spent, so it is not exchanged
    // again; the session fails and a new authorization is needed.
    h.sql(&claim(3600)).await;
    let (late, body) = complete(&h, &state, &code).await;
    assert_eq!(
        (late, body["error"]["code"].clone()),
        (400, json!("authorization_state_invalid"))
    );
    assert!(fake.seen("/v1/oauth2/token").is_empty(), "never exchanged");
    let failed = status(&h, &id).await;
    assert_eq!(
        (
            failed["state"].clone(),
            failed["session"]["status"].clone(),
            failed["session"]["error_code"].clone()
        ),
        (
            json!("none"),
            json!("failed"),
            json!("completion_interrupted")
        )
    );
    let (again, _) = complete(&h, &state, &code).await;
    assert_eq!(again, 400);
    assert!(fake.seen("/v1/oauth2/token").is_empty());
    // A new authorization completes normally.
    assert_eq!(
        mal_connect(&h, &fake, &id, "alice").await["state"],
        "connected"
    );
    assert_no_leaks(&h, &fake, &id).await;
}

/// A list read refused while the grant is replaced is retried only with a grant for the account
/// the list (or draft) names: a replacement for another account is never used for it.
#[tokio::test]
async fn a_retry_after_a_rejected_read_rechecks_the_granted_account() {
    let (h, fake) = setup().await;
    // The saved list names no account, so a grant for any account is accepted for it.
    let id = h.create(mal_list(&h, None, 0)).await;
    assert_eq!(
        mal_connect(&h, &fake, &id, "alice").await["state"],
        "connected"
    );
    let mut draft = mal_list(&h, Some("alice"), 0);
    draft.as_object_mut().unwrap().remove("secrets");
    let test = json!({"existing_id": id, "draft": draft});
    // A replacement for the same account (names are case-insensitive) is used; then one for
    // another account is not.
    for (replacement, expected) in [
        ("Alice", json!({"item_count": 4, "error": null})),
        (
            "bob",
            json!({"item_count": null, "error": "invalid_settings"}),
        ),
    ] {
        let (arrived_tx, arrived) = tokio::sync::oneshot::channel();
        let (release, release_rx) = tokio::sync::oneshot::channel();
        fake.with(|s| s.list_gate = Some((arrived_tx, release_rx)));
        fake.clear();
        let ((code, body), ()) = tokio::join!(
            h.call("POST", "/api/v1/importlist/test", test.clone()),
            async {
                tokio::time::timeout(std::time::Duration::from_secs(10), arrived)
                    .await
                    .expect("the draft reads the list with the saved grant")
                    .unwrap();
                // While alice's read is in flight the grant is replaced.
                assert_eq!(
                    mal_connect(&h, &fake, &id, replacement).await["state"],
                    "connected"
                );
                release.send(()).unwrap();
            }
        );
        assert_eq!(code, 200, "{body}");
        assert_eq!(
            json!({"item_count": body["item_count"], "error": body["error"]}),
            expected,
            "replacement {replacement}: {body}"
        );
        let reads = fake.seen("/v2/users/@me/animelist");
        assert_eq!(
            reads.len(),
            if replacement == "bob" { 1 } else { 2 },
            "bob's grant is never presented for alice's draft"
        );
    }
    assert_no_leaks(&h, &fake, &id).await;
}

// ------------------------------------------------------------------------------- isolation

#[tokio::test]
async fn grants_are_bound_to_their_list_and_provider() {
    let (h, fake) = setup().await;
    let a = h.create(list(&h, "plex", "tv", json!({}), json!({}))).await;
    let b = h.create(list(&h, "plex", "tv", json!({}), json!({}))).await;
    let simkl = h
        .create(list(
            &h,
            "simkl",
            "tv",
            json!({}),
            json!({"client_id": SIMKL_CLIENT}),
        ))
        .await;
    let mal = h.create(mal_list(&h, None, 0)).await;
    start(&h, &a).await;
    fake.with(|s| s.plex_script.push_back(Answer::Approve));
    assert_eq!(poll(&h, &a).await["state"], "connected");
    // Another list of the same provider is not connected and never uses A's token.
    assert_eq!(status(&h, &b).await["state"], "none");
    fake.clear();
    assert_eq!(test_saved(&h, &b).await["error"], "invalid_settings");
    assert!(fake.seen("/library").is_empty());

    // A's sealed grant copied onto another list, or onto another provider's list, cannot be
    // opened there: those lists require reconnecting and A keeps working.
    for other in [&b, &simkl, &mal] {
        h.sql(&format!(
            "INSERT INTO import_list_oauth_connections(list_id,connection_id,state,credentials,expires_at,refresh_after,connected_at,updated_at) SELECT '{other}',connection_id,state,credentials,expires_at,refresh_after,connected_at,updated_at FROM import_list_oauth_connections WHERE list_id='{a}'"
        ))
        .await;
        fake.clear();
        assert_eq!(
            test_saved(&h, other).await["error"],
            "reconnect_required",
            "{other}"
        );
        let required = status(&h, other).await;
        assert_eq!(
            (required["state"].clone(), required["reason"].clone()),
            (json!("reconnect_required"), json!("credentials_unreadable"))
        );
        assert!(fake.seen("/library").is_empty() && fake.seen("/sync").is_empty());
    }
    assert_eq!(test_saved(&h, &a).await["item_count"], 2);
    // The provider is bound on its own too (defence in depth: the database already refuses to
    // change a list's implementation, so this test removes that guard in its own database): the
    // same list's Plex grant, read as a Simkl list, cannot be opened.
    let moved = h.create(list(&h, "plex", "tv", json!({}), json!({}))).await;
    start(&h, &moved).await;
    fake.with(|s| s.plex_script.push_back(Answer::Approve));
    assert_eq!(poll(&h, &moved).await["state"], "connected");
    h.sql(&format!(
        "DROP TRIGGER import_lists_identity; UPDATE import_lists SET implementation='simkl' WHERE id='{moved}'"
    ))
    .await;
    fake.clear();
    assert_eq!(test_saved(&h, &moved).await["error"], "reconnect_required");
    assert_eq!(status(&h, &moved).await["reason"], "credentials_unreadable");
    assert!(fake.seen("/sync").is_empty());
    // A list without a grant flow can hold neither a connection nor a session.
    let rss = h
        .create(list(
            &h,
            "anilist",
            "tv",
            json!({"username": "x"}),
            json!({}),
        ))
        .await;
    let c = h.db.connect().await.unwrap();
    for sql in [
        format!(
            "INSERT INTO import_list_oauth_connections(list_id,connection_id,state,credentials,expires_at,refresh_after,connected_at,updated_at) SELECT '{rss}',connection_id,state,credentials,expires_at,refresh_after,connected_at,updated_at FROM import_list_oauth_connections WHERE list_id='{a}'"
        ),
        format!(
            "INSERT INTO import_list_oauth_sessions(list_id,session_id,status,device_code,user_code,verification_url,interval_seconds,expires_at,next_poll_at,created_at,updated_at) VALUES('{rss}','{}','approved',NULL,'x','https://x.test/',5,1,1,1,1)",
            uuid::Uuid::new_v4()
        ),
    ] {
        let error = c.execute(&sql, ()).await.unwrap_err().to_string();
        assert!(error.contains("no authorization flow"), "{error}");
    }
    let (code, body) = h.call("POST", &auth_path(&rss), Value::Null).await;
    assert_eq!(
        (code, body["error"]["code"].clone()),
        (400, json!("authorization_unsupported"))
    );
    assert_no_leaks(&h, &fake, &a).await;
}
