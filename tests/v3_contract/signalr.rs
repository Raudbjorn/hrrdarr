//! Authenticated SignalR WebSocket contract tests for both TV (`/sonarr`) and Movie (`/radarr`).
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
        let base = hrrdarr::commands::router(db.clone()).merge(hrrdarr::health::router(db.clone()));
        let protected = HostConfig::from_values(None, None)
            .unwrap()
            .for_installed_ui()
            .apply_with_identity(base, bound, db.clone())
            .await
            .unwrap();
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

#[tokio::test]
async fn signalr_broadcasts_catalog_providers_and_collections_with_isolation() {
    let fx = HubFixture::start(true).await;
    let c = fx.db.connect().await.unwrap();
    let mut ws_tv = fx.open_key_hub("sonarr", &fx.sonarr_key).await;
    let mut ws_movies = fx.open_key_hub("radarr", &fx.radarr_key).await;

    // 1. Tags (create + delete) stay strictly scoped to TV.
    let tag: Value = serde_json::from_slice(
        &fx.http
            .post(format!("{}/sonarr/api/v3/tag", fx.origin))
            .header("x-api-key", &fx.sonarr_key)
            .header("content-type", "application/json")
            .body(json!({"label":"tv-live"}).to_string())
            .send()
            .await
            .unwrap()
            .bytes()
            .await
            .unwrap(),
    )
    .unwrap();
    let tag_id = tag["id"].as_i64().unwrap();
    let (name, body) = next_event(&mut ws_tv).await;
    assert_eq!(
        (name.as_str(), &body["action"], &body["resource"]["label"]),
        ("tag", &json!("updated"), &json!("tv-live"))
    );
    assert_quiet(&mut ws_movies, "radarr after tv tag").await;

    assert_eq!(
        fx.http
            .delete(format!("{}/sonarr/api/v3/tag/{tag_id}", fx.origin))
            .header("x-api-key", &fx.sonarr_key)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    let (name, body) = next_event(&mut ws_tv).await;
    assert_eq!(
        (name.as_str(), &body["action"], &body["resource"]["id"]),
        ("tag", &json!("deleted"), &json!(tag_id))
    );

    // 2. Quality definition (TV only) and root folder (Movie only, create + delete).
    c.execute(
        "UPDATE quality_definitions SET min_size=2.5 WHERE media_type='tv' AND quality_id=1",
        (),
    )
    .await
    .unwrap();
    let (name, body) = next_event(&mut ws_tv).await;
    assert_eq!(
        (
            name.as_str(),
            &body["resource"]["id"],
            &body["resource"]["minSize"]
        ),
        ("qualitydefinition", &json!(1), &json!(2.5))
    );
    assert_quiet(&mut ws_movies, "radarr after tv qualitydefinition").await;

    c.execute(
        "INSERT INTO root_folders(id,media_type,path) VALUES(10,'movies','/movies-live-root')",
        (),
    )
    .await
    .unwrap();
    let (name, body) = next_event(&mut ws_movies).await;
    assert_eq!(
        (name.as_str(), &body["resource"]["path"]),
        ("rootfolder", &json!("/movies-live-root"))
    );
    assert_quiet(&mut ws_tv, "sonarr after movie rootfolder").await;
    c.execute("DELETE FROM root_folders WHERE id=10", ())
        .await
        .unwrap();
    let (name, body) = next_event(&mut ws_movies).await;
    assert_eq!(
        (name.as_str(), &body["action"], &body["resource"]["id"]),
        ("rootfolder", &json!("deleted"), &json!(10))
    );

    // 3. All 5 provider channels: indexer, downloadclient, importlist, notification, metadata.
    let idx_id = uuid::Uuid::new_v4().to_string();
    c.execute_batch(&format!(
        "BEGIN;
         INSERT INTO providers(id,implementation,name,enabled,priority,revision,settings_version,endpoint)
           VALUES('{idx_id}','torznab','Live TV Indexer',1,25,1,1,'https://indexer.example/api');
         INSERT INTO provider_scopes(provider_id,implementation,media_type,categories,anime_categories,anime_standard_format_search,remove_year)
           VALUES('{idx_id}','torznab','tv','[5000]','[]',0,NULL);
         COMMIT;"
    ))
    .await
    .unwrap();
    let (name, body) = next_event(&mut ws_tv).await;
    assert_eq!(
        (name.as_str(), &body["resource"]["name"]),
        ("indexer", &json!("Live TV Indexer"))
    );
    let idx_wire_id = body["resource"]["id"].as_i64().unwrap();
    assert_quiet(&mut ws_movies, "radarr after tv indexer").await;
    c.execute("DELETE FROM providers WHERE id=?", [idx_id.as_str()])
        .await
        .unwrap();
    let (name, body) = next_event(&mut ws_tv).await;
    assert_eq!(
        (name.as_str(), &body["action"], &body["resource"]["id"]),
        ("indexer", &json!("deleted"), &json!(idx_wire_id))
    );

    let dc_id = uuid::Uuid::new_v4().to_string();
    c.execute_batch(&format!(
        "BEGIN;
         INSERT INTO providers(id,implementation,name,enabled,priority,revision,settings_version,endpoint)
           VALUES('{dc_id}','qbittorrent','Live Movie qBit',1,1,1,1,'http://127.0.0.1:8080');
         INSERT INTO provider_scopes(provider_id,implementation,media_type,category,recent_priority,older_priority,initial_state,content_layout,sequential_order,first_last_first,add_tags)
           VALUES('{dc_id}','qbittorrent','movies','radarr',0,0,'started','default',0,0,0);
         COMMIT;"
    ))
    .await
    .unwrap();
    let (name, body) = next_event(&mut ws_movies).await;
    assert_eq!(
        (name.as_str(), &body["resource"]["name"]),
        ("downloadclient", &json!("Live Movie qBit"))
    );
    assert_quiet(&mut ws_tv, "sonarr after movie downloadclient").await;

    let list_id = uuid::Uuid::new_v4().to_string();
    c.execute(
        "INSERT INTO import_lists(id,media_type,name,implementation,enabled,enable_automatic_add,search_on_add,monitor,series_type,season_folder,interval_minutes,revision,settings_json,created_at,updated_at)
         VALUES(?,'tv','Live TV List','custom',1,1,0,'all','standard',1,60,1,'{\"url\":\"https://list.example/tv.json\"}',1,1)",
        [list_id.as_str()],
    )
    .await
    .unwrap();
    let events = collect_until(&mut ws_tv, &["importlist", "system/task"]).await;
    assert_eq!(events["importlist"][0]["resource"]["name"], "Live TV List");
    assert_quiet(&mut ws_movies, "radarr after tv importlist").await;

    let notif_id = uuid::Uuid::new_v4().to_string();
    c.execute_batch(&format!(
        "BEGIN;
         INSERT INTO notifications(id,name,implementation,enabled,revision,settings_json,created_at,updated_at)
           VALUES('{notif_id}','Live Movie Discord','discord',1,1,'{{}}',1,1);
         INSERT INTO notification_scopes(notification_id,media_type,on_grab)
           VALUES('{notif_id}','movies',1);
         COMMIT;"
    ))
    .await
    .unwrap();
    let (name, body) = next_event(&mut ws_movies).await;
    assert_eq!(
        (name.as_str(), &body["resource"]["name"]),
        ("notification", &json!("Live Movie Discord"))
    );
    assert_quiet(&mut ws_tv, "sonarr after movie notification").await;

    c.execute(
        "UPDATE metadata_consumers SET enabled=1,revision=revision+1 WHERE media_type='tv' AND implementation='kodi'",
        (),
    )
    .await
    .unwrap();
    let (name, body) = next_event(&mut ws_tv).await;
    assert_eq!(
        (name.as_str(), &body["resource"]["enable"]),
        ("metadata", &json!(true))
    );
    assert_quiet(&mut ws_movies, "radarr after tv metadata").await;

    // 4. Radarr collections (Movie only, create + delete).
    c.execute(
        "INSERT INTO movie_collections(id,tmdb_id,title) VALUES(31,90031,'Harbor Trilogy')",
        (),
    )
    .await
    .unwrap();
    let (name, body) = next_event(&mut ws_movies).await;
    assert_eq!(
        (
            name.as_str(),
            &body["resource"]["id"],
            &body["resource"]["title"]
        ),
        ("collection", &json!(31), &json!("Harbor Trilogy"))
    );
    assert_quiet(&mut ws_tv, "sonarr after radarr collection").await;
    c.execute("DELETE FROM movie_collections WHERE id=31", ())
        .await
        .unwrap();
    let (name, body) = next_event(&mut ws_movies).await;
    assert_eq!(
        (name.as_str(), &body["action"], &body["resource"]["id"]),
        ("collection", &json!("deleted"), &json!(31))
    );

    let _ = ws_tv.close(None).await;
    let _ = ws_movies.close(None).await;
}

#[tokio::test]
async fn signalr_broadcasts_commands_queue_tasks_calendar_wanted_and_health() {
    let fx = HubFixture::start(true).await;
    let c = fx.db.connect().await.unwrap();
    let dc_id = uuid::Uuid::new_v4().to_string();
    c.execute_batch(&format!(
        "INSERT INTO series(id,tvdb_id,title,path) VALUES(1,10001,'Harbor','/tv/Harbor');
         INSERT INTO movie_metadata(id,tmdb_id,title,year,status) VALUES(1,20001,'Harbor Film',2024,'released');
         INSERT INTO movies(id,metadata_id,path) VALUES(1,1,'/movies/HarborFilm');
         INSERT INTO providers(id,implementation,name,enabled,priority,revision,settings_version,endpoint)
           VALUES('{dc_id}','qbittorrent','Live Movie qBit',1,1,1,1,'http://127.0.0.1:8080');
         INSERT INTO provider_scopes(provider_id,implementation,media_type,category,recent_priority,older_priority,initial_state,content_layout,sequential_order,first_last_first,add_tags)
           VALUES('{dc_id}','qbittorrent','movies','radarr',0,0,'started','default',0,0,0);"
    ))
    .await
    .unwrap();

    let mut ws_tv = fx.open_key_hub("sonarr", &fx.sonarr_key).await;
    let mut ws_movies = fx.open_key_hub("radarr", &fx.radarr_key).await;

    // 1. Commands: V3 enqueue + live status transition (TV only).
    let cmd_resp = fx
        .http
        .post(format!("{}/sonarr/api/v3/command", fx.origin))
        .header("x-api-key", &fx.sonarr_key)
        .header("content-type", "application/json")
        .body(json!({"name":"Test"}).to_string())
        .send()
        .await
        .unwrap();
    assert_eq!(cmd_resp.status(), StatusCode::CREATED);
    let started: Value = serde_json::from_slice(&cmd_resp.bytes().await.unwrap()).unwrap();
    let cmd_id = started["id"].as_i64().unwrap();
    let (name, body) = next_event(&mut ws_tv).await;
    assert_eq!(
        (
            name.as_str(),
            &body["resource"]["id"],
            &body["resource"]["name"],
            &body["resource"]["status"]
        ),
        ("command", &json!(cmd_id), &json!("Test"), &json!("queued"))
    );
    assert_quiet(&mut ws_movies, "radarr after tv command").await;

    c.execute(
        "UPDATE diagnostic_commands SET status='running',started_at=100,due_at=104,progress=50 WHERE status='queued'",
        (),
    )
    .await
    .unwrap();
    let (name, body) = next_event(&mut ws_tv).await;
    assert_eq!(
        (name.as_str(), &body["resource"]["status"]),
        ("command", &json!("started"))
    );

    // 2. Queue + queue/details + queue/status + domain-scoped system/task (Movie only).
    let refresh_cmd_id = uuid::Uuid::new_v4().to_string();
    c.execute_batch(&format!(
        "BEGIN;
         INSERT INTO commands(id,name,provider_id,media_type,provider_revision,priority,status,attempts,next_attempt_at,created_at,started_at,completed_at,items_observed)
           VALUES('{refresh_cmd_id}','refresh_downloads','{dc_id}','movies',1,0,'queued',0,0,100,NULL,NULL,0);
         UPDATE commands SET status='running',attempts=1,started_at=100 WHERE id='{refresh_cmd_id}';
         UPDATE commands SET status='succeeded',completed_at=101,items_observed=1 WHERE id='{refresh_cmd_id}';
         INSERT INTO download_refresh_snapshots(provider_id,media_type,provider_revision,observed_at,command_id,items_json)
           VALUES('{dc_id}','movies',1,101,'{refresh_cmd_id}',
             json_array(json_object('domain','movies','name','Harbor.Film.2024.1080p','category','radarr',
               'hash',lower(hex(zeroblob(20))),'status','downloading','progress',0.5,'size_bytes',1000,
               'remaining_bytes',250,'download_bytes_per_second',50,'upload_bytes_per_second',0,
               'eta_seconds',5,'ratio',0,'completed',json('false'))));
         COMMIT;"
    ))
    .await
    .unwrap();
    let q_events = collect_until(
        &mut ws_movies,
        &["queue", "queue/details", "queue/status", "system/task"],
    )
    .await;
    assert_eq!(q_events["queue"][0]["action"], "sync");
    assert_eq!(q_events["queue/details"][0]["action"], "sync");
    assert_eq!(q_events["queue/status"][0]["action"], "updated");
    assert_eq!(q_events["queue/status"][0]["resource"]["totalCount"], 1);
    assert_eq!(q_events["system/task"][0]["action"], "sync");
    assert_quiet(&mut ws_tv, "sonarr after movie queue and task").await;

    // 3. Shared system/task schedule update notifies BOTH hubs.
    c.execute(
        "UPDATE maintenance_schedules SET next_run_at=999999 WHERE task='housekeeping'",
        (),
    )
    .await
    .unwrap();
    assert_eq!(next_event(&mut ws_tv).await.0, "system/task");
    assert_eq!(next_event(&mut ws_movies).await.0, "system/task");

    // 4. Calendar + Wanted (missing/cutoff) on both domains.
    c.execute_batch(
        "BEGIN;
         INSERT INTO seasons(series_id,number) VALUES(1,1);
         INSERT INTO episodes(id,series_id,season,number,title,monitored) VALUES(11,1,1,1,'Pilot',1);
         COMMIT;",
    )
    .await
    .unwrap();
    let tv_sched = collect_until(
        &mut ws_tv,
        &["episode", "calendar", "wanted/missing", "wanted/cutoff"],
    )
    .await;
    assert_eq!(tv_sched["episode"][0]["resource"]["id"], 11);
    assert_quiet(&mut ws_movies, "radarr after tv episode").await;

    c.execute(
        "INSERT INTO movie_files(id,movie_id,path) VALUES(21,1,'/movies/HarborFilm/Harbor.Film.mkv')",
        (),
    )
    .await
    .unwrap();
    let mv_sched = collect_until(
        &mut ws_movies,
        &["moviefile", "calendar", "wanted/missing", "wanted/cutoff"],
    )
    .await;
    assert_eq!(mv_sched["moviefile"][0]["resource"]["id"], 21);
    assert_quiet(&mut ws_tv, "sonarr after moviefile").await;

    // 5. Health (TV-scoped update does not leak to Radarr).
    c.execute(
        "UPDATE health_checks SET severity=2,reason='fixture',message='TV check warning',wiki_url='https://example.invalid/health',observed_generation=generation,observed_epoch='11111111-1111-4111-8111-111111111111',checked_at=1
         WHERE scope='tv' AND check_key='completed_download_handling'",
        (),
    )
    .await
    .unwrap();
    let (name, body) = next_event(&mut ws_tv).await;
    assert_eq!((name.as_str(), &body["action"]), ("health", &json!("sync")));
    assert_quiet(&mut ws_movies, "radarr after tv health").await;

    let _ = ws_tv.close(None).await;
    let _ = ws_movies.close(None).await;
}
