//! Real loopback requests into the application routers. The host credential
//! middleware is exercised separately by the installed-host tests.
mod b2_providers;
mod client_fields;
mod indexer_fields;
mod transport;
static BATCH: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
use axum::Router;
use hrrdarr::{
    api::MediaDomain,
    db::{Database, Error},
    v3,
};
use serde_json::{Value, json};
use std::{path::PathBuf, sync::Arc, time::Duration};

struct Sandbox(PathBuf);
impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
struct Listener(tokio::task::JoinHandle<()>);
impl Drop for Listener {
    fn drop(&mut self) {
        self.0.abort();
    }
}

async fn response(client: &reqwest::Client, url: &str, code: u16) -> Value {
    let reply = client.get(url).send().await.unwrap();
    assert_eq!(reply.status().as_u16(), code, "{url}");
    let text = reply.text().await.unwrap();
    serde_json::from_str(&text).unwrap_or_else(|_| panic!("non-JSON response on {url}"))
}

async fn write(request: reqwest::RequestBuilder, body: Value, code: u16) -> Value {
    let reply = request
        .header("content-type", "application/json")
        .body(body.to_string())
        .send()
        .await
        .unwrap();
    let status = reply.status();
    let url = reply.url().to_owned();
    let location = reply
        .headers()
        .get("location")
        .map(|v| v.to_str().unwrap().to_owned());
    let raw = reply.text().await.unwrap();
    eprintln!("DEBUG_PROVIDER {} {} {}", url, status, raw);
    assert_eq!(status.as_u16(), code, "{}", url);
    let path = url.path().to_owned();
    if code == 204 {
        assert!(raw.is_empty());
        return Value::Null;
    }
    let row: Value = serde_json::from_str(&raw).unwrap();
    super::catalog::states_reason(&path, code, &row);
    // The pinned REST bases identify the resulting resource on creation and edit.
    if matches!(code, 201 | 202) && path.contains("/api/v3/") && !path.ends_with("/bulk") {
        let expected = if code == 201 {
            format!("{path}/{}", row["id"])
        } else {
            path
        };
        assert_eq!(location, Some(expected));
    }
    row
}

fn field<'a>(item: &'a Value, name: &str) -> &'a Value {
    &item["fields"]
        .as_array()
        .unwrap()
        .iter()
        .find(|field| field["name"] == name)
        .unwrap_or_else(|| panic!("missing field {name}"))["value"]
}

#[tokio::test]
async fn sonarr_provider_contract() -> Result<(), Error> {
    check(true).await
}
#[tokio::test]
async fn radarr_provider_contract() -> Result<(), Error> {
    check(false).await
}

// Track successful requests at the HTTP boundary, independently of the
// route table that each application advertises. The pinned manifest also
// drives a wrong-domain query against every method, including bulk writes.
type Coverage = std::collections::BTreeSet<String>;
fn manifest(tv: bool) -> Coverage {
    let ids = if tv {
        ["api.093", "api.095", "api.096", "api.134", "api.135"]
    } else {
        ["api.098", "api.100", "api.101", "api.136", "api.137"]
    };
    let mut expected = Coverage::new();
    for row in include_str!("../../docs/parity-ledger.md")
        .lines()
        .filter(|row| row.starts_with("| api."))
    {
        let cells: Vec<_> = row.split('|').map(str::trim).collect();
        if !ids.contains(&cells[1]) {
            continue;
        }
        for entry in cells[8].split("; ") {
            let (methods, path) = entry.trim_matches('`').split_once(' ').unwrap();
            for method in methods.split(',') {
                expected.insert(format!("{method} {path}"));
            }
        }
    }
    assert_eq!(expected.len(), 51);
    expected
}
async fn reject_foreign_queries(
    client: &reqwest::Client,
    api: &str,
    tv: bool,
    expected: &Coverage,
) {
    let other = if tv { "movies" } else { "tv" };
    for entry in expected {
        let (method, path) = entry.split_once(' ').unwrap();
        let path = path.replace("{id}", "1").replace("{name}", "lookup");
        let response = client
            .request(
                method.parse().unwrap(),
                format!("{api}/{path}?media_type={other}"),
            )
            .header("content-type", "application/json")
            .body("{}")
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 400, "{entry}");
        assert!(!response.text().await.unwrap().contains("sentinel"));
    }
}
// The controller implementations differ despite sharing a route. Sonarr
// returns an empty object for a probe, Radarr returns an empty 204.
async fn test_success(client: &reqwest::Client, url: &str, tv: bool, draft: &Value) {
    for suffix in [
        "forceSave=true",
        "forceTest=1",
        "forceTest=false&forceTest=true",
    ] {
        write(
            client.post(format!("{url}/test?{suffix}")),
            draft.clone(),
            400,
        )
        .await;
    }
    let result = write(
        client.post(format!("{url}/test?forceTest=true")),
        draft.clone(),
        if tv { 200 } else { 204 },
    )
    .await;
    assert_eq!(result, if tv { json!({}) } else { Value::Null });
}
// Sonarr bulk update returns Accepted. Radarr returns Ok.
fn bulk_status(tv: bool) -> u16 {
    if tv { 202 } else { 200 }
}
fn fixture_routes() -> Router {
    use axum::{
        Json,
        routing::{get, post},
    };
    Router::new()
        .route("/owned-indexer",get(|axum::extract::Query(q):axum::extract::Query<std::collections::HashMap<String,String>>| async move{
            let body=if q.get("t").is_some_and(|v|v=="caps"){
                r#"<caps><searching><search available="yes" supportedParams="q"/><tv-search available="yes" supportedParams="q,season,ep"/><movie-search available="yes" supportedParams="q,imdbid"/></searching><categories><category id="5000" name="hidden-sentinel"/><category id="2000" name="hidden-sentinel"/></categories></caps>"#
            }else{r#"<rss><channel/></rss>"#};
            ([("content-type","application/xml")],body)
        }))
        .route("/jsonrpc",post(short_history))
        .route("/api/v2/app/webapiVersion", get(||async{"2.8.3"}))
        .route("/api/v2/auth/login",post(||async{([("set-cookie","SID=fixture123; path=/; HttpOnly")],"Ok.")}))
        .route("/api/v2/app/version",get(||async{"v4.6.0"}))
        .route("/api/v2/app/preferences",get(||async{Json(json!({"queueing_enabled":true,"save_path":"/remote","max_ratio_enabled":false,"max_ratio":-1,"max_seeding_time_enabled":false,"max_seeding_time":-1,"max_ratio_act":0}))}))
        .route("/api/v2/torrents/categories",get(||async{Json(json!({"v3client":{"savePath":"/remote/v3client"}}))}))
        .route("/api/v2/torrents/info",get(||async{Json(json!([]))}))
}
async fn short_history(axum::Json(input): axum::Json<Value>) -> axum::Json<Value> {
    let result = match input["method"].as_str().unwrap() {
        "version" => json!("21.1"),
        "config" => {
            json!([{"Name":"KeepHistory","Value":"1"},{"Name":"Category1.Name","Value":"v3client"}])
        }
        "status" => json!({"DownloadPaused":false,"DownloadRate":0}),
        "listgroups" | "history" => json!([]),
        _ => panic!("unexpected NZBGet method"),
    };
    axum::Json(json!({"version":"1.1","result":result,"id":input["id"]}))
}

async fn probe_transports(client: &reqwest::Client, base: &str, api: &str, tv: bool) {
    for route in ["indexer", "downloadclient"] {
        let url = format!("{api}/{route}");
        let draft = if route == "indexer" {
            json!({"name":"Probe source","implementation":"Newznab","enableRss":true,"fields":[
                {"name":"baseUrl","value":format!("{base}/owned-indexer")},
                {"name":"categories","value":[if tv{5000}else{2000}]},
                {"name":"apiKey","value":"private-sentinel"}]})
        } else {
            json!({"name":"Probe client","implementation":"QBittorrent","enable":true,"fields":[
                {"name":"host","value":"127.0.0.1"},{"name":"port","value":base.rsplit_once(':').unwrap().1.parse::<u16>().unwrap()},
                {"name":"useSsl","value":false},{"name":if tv{"tvCategory"}else{"movieCategory"},"value":"v3client"},
                {"name":"username","value":"user-sentinel"},{"name":"password","value":"password-sentinel"}]})
        };
        test_success(client, &url, tv, &draft).await;
        assert_eq!(
            response(client, &url, 200).await,
            json!([]),
            "testing must be non-persistent"
        );
        if route == "indexer" {
            let options = write(
                client.post(format!("{url}/action/newznabCategories")),
                draft.clone(),
                200,
            )
            .await;
            assert!(
                options["options"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|v| v["value"] == if tv { 5000 } else { 2000 })
            );
            assert!(!options.to_string().contains("sentinel"));
        }
        // An enabled create always probes. A forced edit can bypass a failed
        // probe, but a draft test or unforced edit cannot publish any change.
        if route == "indexer" {
            let mut broken = draft.clone();
            broken["fields"][0]["value"] = json!(format!("{base}/private-path-sentinel"));
            let rejected = write(
                client.post(format!("{url}?forceSave=true")),
                broken.clone(),
                400,
            )
            .await;
            assert_eq!(rejected[0]["isWarning"], false);
            assert!(!rejected.to_string().contains("sentinel"));
            assert_eq!(response(client, &url, 200).await, json!([]));
            broken["enableRss"] = json!(false);
            let saved = write(client.post(&url), broken, 201).await;
            let detail = format!("{url}/{}", saved["id"]);
            let mut changed = saved.clone();
            changed["enableRss"] = json!(true);
            write(client.put(&detail), changed.clone(), 400).await;
            assert_eq!(response(client, &detail, 200).await, saved);
            let forced = write(client.put(format!("{detail}?forceSave=true")), changed, 202).await;
            assert_eq!(forced["enableRss"], true);
            // Echoing an unchanged enabled resource should not reach the failing probe.
            assert_eq!(
                write(client.put(&detail), forced.clone(), 202).await,
                forced
            );
            write(
                client.post(format!("{url}/test?forceTest=true")),
                forced,
                400,
            )
            .await;
            assert_eq!(client.delete(&detail).send().await.unwrap().status(), 200);
        } else {
            let mut empty = draft.clone();
            empty["implementation"] = json!("Nzbget");
            empty["fields"][3]["value"] = json!("");
            for path in [url.clone(), format!("{url}/test")] {
                let warning = write(client.post(path), empty.clone(), 400).await;
                assert_eq!(warning[0]["isWarning"], true);
                assert_eq!(
                    warning[0]["propertyName"],
                    if tv { "TvCategory" } else { "MovieCategory" }
                );
            }
            // One day of history is usable but produces a client warning.
            // forceTest skips settings warnings only. forceSave accepts the probe warning.
            empty["fields"][3]["value"] = json!("v3client");
            for path in [url.clone(), format!("{url}/test?forceTest=true")] {
                let warning = write(client.post(path), empty.clone(), 400).await;
                assert_eq!(warning[0]["isWarning"], true);
                assert_eq!(warning[0]["propertyName"], "");
            }
            assert_eq!(response(client, &url, 200).await, json!([]));
            let saved = write(client.post(format!("{url}?forceSave=true")), empty, 201).await;
            let report = write(client.post(format!("{url}/testall")), json!({}), 400).await;
            assert_eq!(report[0]["id"], saved["id"]);
            assert_eq!(report[0]["isValid"], false);
            assert_eq!(report[0]["validationFailures"][0]["isWarning"], true);
            assert_eq!(
                client
                    .delete(format!("{url}/{}", saved["id"]))
                    .send()
                    .await
                    .unwrap()
                    .status(),
                200
            );
            assert_eq!(response(client, &url, 200).await, json!([]));
        }
        let mut unknown = draft.clone();
        unknown["unsupportedSetting"] = json!(true);
        write(client.post(&url), unknown, 400).await;
        let mut duplicate = draft.clone();
        duplicate["name"] = json!(draft["name"].as_str().unwrap().to_uppercase());
        if route == "indexer" {
            duplicate["enableRss"] = json!(false);
        } else {
            duplicate["enable"] = json!(false);
        }
        let mut initial = duplicate.clone();
        initial["name"] = draft["name"].clone();
        if route == "indexer" {
            initial["fields"][0]["value"] = json!("http://localhost:1/old");
            initial["fields"][2]["value"] = json!("old-key");
        } else {
            initial["fields"][0]["value"] = json!("localhost");
            initial["fields"][1]["value"] = json!(1);
            initial["fields"][5]["value"] = json!("old-password");
        }
        let initial = write(client.post(&url), initial, 201).await;
        let detail = format!("{url}/{}", initial["id"]);
        let mut moved = draft;
        moved["id"] = initial["id"].clone();
        let saved = write(client.put(&detail), moved, 202).await;
        assert_eq!(saved["id"], initial["id"]);
        assert_eq!(response(client, &detail, 200).await, saved);
        // The mounted form needs the field as well as a rejected status.
        let refused = write(client.post(&url), duplicate.clone(), 400).await;
        assert_eq!(refused[0]["propertyName"], "Name");
        duplicate["name"] = json!(format!(" {} ", saved["name"].as_str().unwrap()));
        let refused = write(client.post(&url), duplicate, 400).await;
        assert_eq!(refused[0]["propertyName"], "Name");
        assert_eq!(response(client, &url, 200).await, json!([saved]));
        let report = write(client.post(format!("{url}/testall")), json!({}), 200).await;
        assert_eq!(
            report,
            json!([{"id":saved["id"],"isValid":true,"validationFailures":[]}])
        );
        assert_eq!(
            client
                .delete(format!("{url}/{}", saved["id"]))
                .send()
                .await
                .unwrap()
                .status(),
            200
        );
    }
}

async fn check(tv: bool) -> Result<(), Error> {
    use hrrdarr::providers;
    let sandbox =
        Sandbox(std::env::temp_dir().join(format!("v3-providers-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir(&sandbox.0)?;
    let db = Arc::new(Database::open_local(sandbox.0.join("db")).await?);
    let conn = db.connect().await?;
    conn.execute_batch(
        "INSERT INTO tags(id,media_type,label) VALUES(11,'tv','shows'),(12,'movies','films')",
    )
    .await?;
    let key = providers::CredentialKey::from_hex(&format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    ))
    .unwrap();
    let key = Arc::new(key);
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", socket.local_addr()?);
    let (native_routes, refresh) = providers::router_with_refresh(db.clone(), Some(key.clone()));
    let dispatcher = Arc::new(hrrdarr::notifications::dispatcher::Dispatcher::new(
        db.clone(),
        Some(key.clone()),
        hrrdarr::notifications::transport::Transport::new()
            .unwrap()
            .with_origin_map(vec![
                ("https://api.pushbullet.com".into(), base.clone()),
                ("https://api.trakt.tv".into(), base.clone()),
                ("https://api.themoviedb.org".into(), base.clone()),
            ]),
    ));
    let received = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let observed = received.clone();
    let observed_put = received.clone();
    let expected = manifest(tv);
    let observed_routes = Arc::new(std::sync::Mutex::new(Coverage::new()));
    let successes = observed_routes.clone();
    let prefix = if tv {
        "/sonarr/api/v3/"
    } else {
        "/radarr/api/v3/"
    };
    let router = Router::new()
        .merge(fixture_routes())
        .route("/api/fixture-key/movie.list/",axum::routing::get(||async{axum::Json(json!({"movies":[],"total":0}))}))
        .route("/shows/trending",axum::routing::get(||async{axum::Json(json!([]))}))
        .route("/movies/trending",axum::routing::get(||async{axum::Json(json!([]))}))
        .route("/3/movie/top_rated",axum::routing::get(||async{axum::Json(json!({"results":[],"total_pages":1}))}))
        .route("/v2/devices",axum::routing::get(||async{axum::Json(json!({"devices":[{"iden":"one","nickname":"Tablet","private":"hidden-sentinel"},{"iden":"two","nickname":null}]}))}))
        .route("/owned/api/v3/tag",axum::routing::get(||async{axum::Json(json!([{"id":2,"label":"Zed"},{"id":1,"label":"Alpha","unknown":"hidden-sentinel"}]))}))
        .route("/owned/api/v3/qualityprofile",axum::routing::get(||async{axum::Json(json!([{"id":1,"name":"credential-sentinel"}]))}))

        .route(
            "/private-path-sentinel",
            axum::routing::get(|| async { axum::Json(json!([])) })
                .post(move || async move {
                    observed.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    axum::http::StatusCode::OK
                })
                .put(move || async move {
                    observed_put.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    axum::http::StatusCode::OK
                }),
        )
        .merge(native_routes)
        .merge(hrrdarr::metadata_consumers::router(db.clone()))
        .nest("/sonarr", v3::router(db.clone(), MediaDomain::Tv))
        .nest("/radarr", v3::router(db.clone(), MediaDomain::Movies))
        .layer(axum::Extension(refresh))
        .layer(axum::Extension(dispatcher))
        .layer(axum::middleware::from_fn(move |req:axum::extract::Request,next:axum::middleware::Next|{
            let successes=successes.clone();
            async move {
                let method=req.method().clone();
                let path=req.extensions().get::<axum::extract::OriginalUri>()
                    .map_or_else(||req.uri().path(),|original|original.0.path()).to_owned();
                let reply=next.run(req).await;
                if reply.status().is_success() && let Some(local)=path.strip_prefix(prefix){
                    let path=if let Some((family,_))=local.split_once("/action/"){format!("{family}/action/{{name}}")}
                    else if let Some((family,id))=local.split_once('/') && id.parse::<i32>().is_ok(){format!("{family}/{{id}}")}
                    else {local.to_owned()};
                    successes.lock().unwrap().insert(format!("{method} {path}"));
                }
                reply
            }
        }));
    let _server = Listener(tokio::spawn(async move {
        axum::serve(socket, router).await.unwrap()
    }));
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .no_proxy()
        .build()?;
    let native = format!("{base}/api/v1/providers");
    // All probe destinations are served by the owned loopback listener.
    // Before any providers exist, test-all returns an empty result without outbound traffic.
    let guard = BATCH.lock().await;
    for route in ["indexer", "downloadclient"] {
        let app = if tv { "sonarr" } else { "radarr" };
        assert_eq!(
            write(
                client.post(format!("{base}/{app}/api/v3/{route}/testall")),
                json!({}),
                200
            )
            .await,
            json!([])
        );
    }
    let probe_api = format!("{}{}", base, prefix.trim_end_matches('/'));
    reject_foreign_queries(&client, &probe_api, tv, &expected).await;
    probe_transports(&client, &base, &probe_api, tv).await;
    indexer_fields::check(&client, &base, &probe_api, tv).await;
    indexer_fields::addresses(&client, &base, &probe_api, tv).await;
    indexer_fields::prowlarr(&client, &base, &probe_api, tv).await;
    client_fields::check(&client, &base, &probe_api, tv).await;
    let source_url = format!("{probe_api}/indexer");
    let created = write(client.post(&source_url),json!({"implementation":"Newznab","name":"Tagged fixture","enableRss":true,"fields":[
        {"name":"baseUrl","value":format!("{base}/owned-indexer")},{"name":"categories","value":[if tv{5000}else{2000}]},{"name":"apiKey","value":"fixture-value"}]}),201).await;
    // Snapshot imports can supply tags. Renaming must preserve them until explicitly replaced.
    let tag = if tv { 11i64 } else { 12 };
    conn.execute("INSERT INTO provider_scope_tags(provider_id,media_type,tag_id) SELECT id,?,? FROM providers WHERE name='Tagged fixture'",libsql::params![if tv{"tv"}else{"movies"},tag]).await?;
    let detail = format!("{source_url}/{}", created["id"]);
    let mut source = response(&client, &detail, 200).await;
    assert_eq!(source["tags"], json!([tag]));
    test_success(&client, &source_url, tv, &source).await;
    source["name"] = json!("Tagged rename");
    assert_eq!(
        write(client.put(&detail), source.clone(), 202).await,
        source
    );
    source["tags"] = json!([]);
    // A tag replacement on a V3 resource updates only this mount.
    write(client.put(&detail), source, 202).await;
    assert_eq!(response(&client, &detail, 200).await["tags"], json!([]));
    assert_eq!(client.delete(&detail).send().await?.status(), 200);

    let clients_url = format!("{probe_api}/downloadclient");
    let templates = response(&client, &format!("{clients_url}/schema"), 200).await;
    let template = |name: &str| {
        templates
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["implementation"] == name)
            .unwrap()
    };
    let incoming = sandbox.0.join("in");
    let outgoing = sandbox.0.join("out");
    // The native probe opens a private category directory under each configured parent.
    use std::os::unix::fs::DirBuilderExt;
    for root in [&incoming, &outgoing] {
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(root.join("owned"))?;
    }
    // Reasoning: TorrentBlackhole readOnly and magnetFileExtension are now configurable
    // and default to readOnly=true / ".magnet" (#900).
    assert_eq!(field(template("TorrentBlackhole"), "readOnly"), true);
    assert_eq!(
        field(template("TorrentBlackhole"), "magnetFileExtension"),
        ".magnet"
    );
    let hole=write(client.post(&clients_url),json!({"implementation":"TorrentBlackhole","name":"Watched","enable":false,
        "fields":[{"name":"torrentFolder","value":incoming},{"name":"watchFolder","value":outgoing},{"name":"saveMagnetFiles","value":false},{"name":"category","value":"owned"}]}),201).await;
    assert_eq!(field(&hole, "readOnly"), true);
    test_success(&client, &clients_url, tv, &hole).await;
    let detail = format!("{clients_url}/{}", hole["id"]);
    assert_eq!(write(client.put(&detail), hole.clone(), 202).await, hole);
    let mut editable = hole.clone();
    for (name, val) in [
        ("readOnly", json!(false)),
        ("magnetFileExtension", json!(".mgn")),
    ] {
        editable["fields"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|f| f["name"] == name)
            .unwrap()["value"] = val;
    }
    let updated = write(client.put(&detail), editable.clone(), 202).await;
    assert_eq!(field(&updated, "readOnly"), false);
    assert_eq!(field(&updated, "magnetFileExtension"), ".mgn");
    test_success(&client, &clients_url, tv, &updated).await;
    assert_eq!(client.delete(&detail).send().await?.status(), 200);
    let port = reqwest::Url::parse(&base)?.port().unwrap();
    for (implementation, field_name, default) in [
        ("Transmission", "urlBase", "/transmission"),
        ("Vuze", "urlBase", "/transmission"),
        ("Aria2", "rpcPath", "/jsonrpc"),
        ("RTorrent", "urlBase", "/RPC2"),
        ("UTorrent", "urlBase", "/gui"),
    ] {
        // The controllers present path defaults with different slashes than the native URL.
        let wire = match default {
            "/transmission" => "/transmission/",
            "/RPC2" => "RPC2",
            _ => default,
        };
        if implementation == "UTorrent" {
            // The V3 URL base excludes the fixed /gui suffix sent by the client.
            assert!(field(template(implementation), field_name).is_null());
        } else {
            assert_eq!(field(template(implementation), field_name), wire);
        }
        let category = if implementation == "Aria2" {
            "category"
        } else if tv {
            "tvCategory"
        } else {
            "movieCategory"
        };
        for path in [None, Some("/custom-sentinel/rpc")] {
            let mut draft = json!({"implementation":implementation,"name":"Path fixture","enable":false,
                "fields":[{"name":"host","value":"127.0.0.1"},{"name":"port","value":port},{"name":category,"value":"owned"}]});
            if let Some(path) = path {
                draft["fields"]
                    .as_array_mut()
                    .unwrap()
                    .push(json!({"name":field_name,"value":path}));
            }
            if implementation == "Transmission" && path.is_none() {
                for invalid in ["/a/../b", "/bad?query", "//other/path"] {
                    let mut rejected = draft.clone();
                    rejected["fields"]
                        .as_array_mut()
                        .unwrap()
                        .push(json!({"name":field_name,"value":invalid}));
                    write(client.post(&clients_url), rejected, 400).await;
                }
            }
            let saved = write(client.post(&clients_url), draft, 201).await;
            assert!(!saved.to_string().contains("custom-sentinel"));
            let detail = format!("{clients_url}/{}", saved["id"]);
            assert_eq!(write(client.put(&detail), saved.clone(), 202).await, saved);
            let endpoint = async || -> Result<String, Error> {
                Ok(conn
                    .query(
                        "SELECT endpoint FROM providers WHERE name='Path fixture'",
                        (),
                    )
                    .await?
                    .next()
                    .await?
                    .unwrap()
                    .get::<String>(0)?)
            };
            let suffix = if implementation == "UTorrent" {
                "/gui"
            } else {
                ""
            };
            let expected =
                path.map_or_else(|| default.to_owned(), |path| format!("{path}{suffix}"));
            assert_eq!(endpoint().await?, format!("{base}{expected}"));
            let mut redirected = saved;
            redirected["fields"]
                .as_array_mut()
                .unwrap()
                .iter_mut()
                .find(|f| f["name"] == field_name)
                .unwrap()["value"] = json!("/other");
            write(client.put(&detail), redirected, 202).await;
            assert_eq!(endpoint().await?, format!("{base}/other{suffix}"));
            assert_eq!(client.delete(&detail).send().await?.status(), 200);
        }
    }

    assert_eq!(
        write(
            client.post(format!("{probe_api}/notification/testall")),
            json!({}),
            200
        )
        .await,
        json!([])
    );
    drop(guard);
    let endpoint = format!("{base}/private-path-sentinel");
    let download=write(client.post(&native),json!({"name":"Shared client","enabled":true,"priority":3,
        "settings":{"implementation":"qbittorrent","endpoint":endpoint,
            "tv":{"category":"tv-only","imported_category":null,"recent_priority":1,"older_priority":0,"tags":[11],"add_tags":true},
            "movies":{"category":"movie-only","imported_category":"movie-done","recent_priority":0,"older_priority":1,"tags":[12],"sequential_order":true}},
        "credentials":{"kind":"username_password","username":"provider-user-sentinel","password":"provider-secret-sentinel"}}),201).await;
    let indexer=write(client.post(&native),json!({"name":"Shared source","enabled":true,"priority":7,
        "settings":{"implementation":"torznab","endpoint":endpoint,
           "tv":{"categories":[5030],"anime_categories":[5070],"enable_rss":false,"download_client_id":download["id"]},
           "movies":{"categories":[2000],"enable_automatic_search":false,"remove_year":true,"download_client_id":download["id"]}},
        "credentials":{"kind":"api_key","api_key":"provider-secret-sentinel"}}),201).await;
    let indexer_id = indexer["id"].as_str().unwrap();
    for (media, tag) in [("tv", 11i64), ("movies", 12)] {
        conn.execute(
            "INSERT INTO provider_scope_tags(provider_id,media_type,tag_id) VALUES(?,?,?)",
            libsql::params![indexer_id, media, tag],
        )
        .await?;
    }
    // Another provider belongs exclusively to the opposite application.
    let mut foreign_only = json!({"name":"Foreign only","enabled":false,"priority":5,
        "settings":{"implementation":"newznab","endpoint":endpoint,"tv":null,"movies":null}});
    foreign_only["settings"][if tv { "movies" } else { "tv" }] = if tv {
        json!({"categories":[2000]})
    } else {
        json!({"categories":[5030],"anime_categories":[]})
    };
    write(client.post(&native), foreign_only, 201).await;
    // Managers such as Prowlarr sync one name to both applications (#291).
    let family = format!(
        "{base}/{}/api/v3/indexer",
        if tv { "sonarr" } else { "radarr" }
    );
    let twin = json!({"name":"Foreign only","implementation":"Newznab","enableRss":false,
        "enableAutomaticSearch":false,"enableInteractiveSearch":false,"fields":[
        {"name":"baseUrl","value":endpoint},{"name":"categories","value":[if tv{5000}else{2000}]}]});
    let mut second = twin.clone();
    let twin = write(client.post(&family), twin, 201).await;
    second["name"] = json!("Legacy fixture");
    let second = write(client.post(&family), second, 201).await;
    let detail = format!("{family}/{}", second["id"]);
    let mut edit = second.clone();
    edit["name"] = json!(" Foreign only ");
    let refused = write(client.put(&detail), edit, 400).await;
    assert_eq!(refused[0]["propertyName"], "Name");
    // Reproduce a pre-existing duplicate. Editing priority must not require a rename.
    conn.execute("UPDATE providers SET name=' Foreign only ',revision=revision+1 WHERE name='Legacy fixture'", ()).await?;
    let mut legacy = response(&client, &detail, 200).await;
    legacy["priority"] = json!(17);
    let edited = write(client.put(&detail), legacy, 202).await;
    assert_eq!(edited["priority"], 17);
    assert_eq!(client.delete(&detail).send().await?.status(), 200);
    let removed = client
        .delete(format!("{family}/{}", twin["id"]))
        .send()
        .await?;
    assert_eq!(removed.status(), 200);

    let (app, other, tag, category) = if tv {
        ("sonarr", "radarr", 11, "tv-only")
    } else {
        ("radarr", "sonarr", 12, "movie-only")
    };
    let api = format!("{base}/{app}/api/v3");
    let other_api = format!("{base}/{other}/api/v3");
    // The fixed device service is remapped to this owned listener.
    let lookup = json!({"implementation":"PushBullet","fields":[{"name":"apiKey","value":"credential-sentinel"}]});
    let devices = write(
        client.post(format!("{api}/notification/action/getDevices")),
        lookup,
        200,
    )
    .await;
    assert_eq!(devices, json!({"options":[{"id":"one","name":"Tablet"}]}));
    let lists = format!("{api}/importlist");
    let schemas = response(&client, &format!("{lists}/schema"), 200).await;
    let implementation = if tv { "SonarrImport" } else { "RadarrImport" };
    let mut arr = schemas
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["implementation"] == implementation)
        .unwrap()
        .clone();
    assert!(field(&arr, "baseUrl").is_null());
    assert!(field(&arr, "apiKey").is_null());
    arr["name"] = json!("Peer list");
    for f in arr["fields"].as_array_mut().unwrap() {
        match f["name"].as_str().unwrap() {
            "baseUrl" => f["value"] = json!(format!("{base}/owned")),
            "apiKey" => f["value"] = json!("credential-sentinel"),
            "syncSeasonMonitoring" => f["value"] = json!(true),
            _ => (),
        }
    }
    let tags = write(
        client.post(format!("{api}/importlist/action/getTags")),
        arr.clone(),
        200,
    )
    .await;
    assert_eq!(
        tags,
        json!({"options":[{"value":1,"name":"Alpha"},{"value":2,"name":"Zed"}]})
    );
    let peer = write(client.post(&lists), arr, 201).await;
    assert!(field(&peer, "baseUrl").is_null());
    assert!(field(&peer, "apiKey").is_null());
    if tv {
        assert_eq!(field(&peer, "syncSeasonMonitoring"), true);
    }
    let detail = format!("{lists}/{}", peer["id"]);
    assert_eq!(write(client.put(&detail), peer.clone(), 202).await, peer);
    assert_eq!(
        write(
            client.post(format!("{lists}/action/getTags")),
            peer.clone(),
            200
        )
        .await,
        tags
    );
    let bad = write(
        client.post(format!("{lists}/action/getProfiles")),
        peer,
        502,
    )
    .await;
    assert!(!bad.to_string().contains("sentinel"));
    assert_eq!(client.delete(&detail).send().await?.status(), 200);
    let options = write(
        client.post(format!("{api}/indexer/action/newznabCategories")),
        json!({"implementation":"Torznab","name":"Draft","fields":[]}),
        200,
    )
    .await;
    assert_eq!(options["options"][0]["value"], if tv { 5000 } else { 2000 });
    for fields in [
        json!([{"name":"baseUrl"},{"name":"baseUrl"}]),
        json!(vec![json!({"name":"category"}); 65]),
    ] {
        write(
            client.post(format!("{api}/indexer/action/newznabCategories")),
            json!({"implementation":"Torznab","name":"Draft","fields":fields}),
            400,
        )
        .await;
    }
    let clients = response(&client, &format!("{api}/downloadclient"), 200).await;
    let indexers = response(&client, &format!("{api}/indexer"), 200).await;
    assert_eq!(clients.as_array().unwrap().len(), 1);
    assert_eq!(indexers.as_array().unwrap().len(), 1);
    let d = &clients[0];
    let i = &indexers[0];
    assert_eq!(d["implementation"], "QBittorrent");
    assert_eq!(d["configContract"], "QBittorrentSettings");
    assert_eq!(d["enable"], true);
    assert_eq!(field(d, "host"), "127.0.0.1");
    assert_eq!(
        field(d, if tv { "tvCategory" } else { "movieCategory" }),
        category
    );
    assert_eq!(field(d, "sequentialOrder"), !tv);
    assert_eq!(i["implementation"], "Torznab");
    assert_eq!(i["downloadClientId"], d["id"]);
    assert_ne!(i["id"], d["id"]);
    assert_eq!(i["enableRss"], !tv);
    assert_eq!(i["enableAutomaticSearch"], tv);
    assert_eq!(i["enableInteractiveSearch"], true);
    assert_eq!(field(i, "baseUrl"), &json!(base));
    assert_eq!(
        field(i, "categories"),
        &if tv { json!([5030]) } else { json!([2000]) }
    );
    if tv {
        assert_eq!(field(i, "animeCategories"), &json!([5070]));
    } else {
        assert_eq!(field(i, "removeYear"), true);
    }
    for (route, item) in [("indexer", i), ("downloadclient", d)] {
        let id = item["id"].as_i64().unwrap();
        assert!(id > 0);
        assert_eq!(item["protocol"], "torrent");
        assert_eq!(item["tags"], json!([tag]));
        let detail = format!("{api}/{route}/{id}");
        let resource = response(&client, &detail, 200).await;
        assert_eq!(&resource, item);
        response(&client, &format!("{other_api}/{route}/{id}"), 404).await;
        response(&client, &format!("{api}/{route}/2147483648"), 400).await;
        response(&client, &format!("{api}/{route}?media_type=other"), 400).await;
        let schema = response(&client, &format!("{api}/{route}/schema"), 200).await;
        let has = |name: &str| {
            schema
                .as_array()
                .unwrap()
                .iter()
                .any(|row| row["implementation"] == name)
        };
        if route == "indexer" {
            assert!(has("Torznab") && has("Newznab"));
            // Preset lists and NZBFinder categories differ between the two pinned catalogs.
            let presets = |key: &str| {
                schema
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|row| row["implementation"] == key)
                    .unwrap()["presets"]
                    .as_array()
                    .unwrap()
            };
            let newznab = presets("Newznab");
            assert_eq!(newznab.len(), if tv { 9 } else { 10 });
            assert_eq!(newznab.iter().any(|item| item["name"] == "Nzb.life"), tv);
            assert_eq!(newznab.iter().any(|item| item["name"] == "Nzb.su"), !tv);
            assert_eq!(presets("Torznab").len(), usize::from(!tv));
            for item in newznab {
                assert_eq!(item["implementation"], "Newznab");
                assert_eq!(item["enableRss"], false);
                assert_eq!(item["enableAutomaticSearch"], false);
                assert_eq!(item["enableInteractiveSearch"], false);
            }
            let preset = |name: &str| newznab.iter().find(|item| item["name"] == name).unwrap();
            assert_eq!(field(preset("Tabula Rasa"), "apiPath"), "/api/v1/api");
            assert_eq!(
                field(preset("NZBFinder.ws"), "categories"),
                &if tv {
                    json!([5030, 5040, 5045])
                } else {
                    json!([2030, 2040, 2045, 2050, 2060, 2070])
                }
            );

            // Use the private loopback listener, never the catalog endpoint.
            let mut draft = preset("Tabula Rasa").clone();
            draft["fields"][0]["value"] = json!(base);
            let mut created = write(client.post(format!("{api}/indexer")), draft, 201).await;
            assert_eq!(field(&created, "apiPath"), "/api/v1/api");
            let endpoint = conn
                .query(
                    "SELECT endpoint FROM providers WHERE name='Tabula Rasa'",
                    (),
                )
                .await?
                .next()
                .await?
                .unwrap();
            assert_eq!(endpoint.get::<String>(0)?, format!("{base}/api/v1/api"));
            let url = format!("{api}/indexer/{}", created["id"]);
            // The saved preset has no credential to retain.
            created["fields"]
                .as_array_mut()
                .unwrap()
                .iter_mut()
                .find(|f| f["name"] == "apiKey")
                .unwrap()["value"] = json!("********");
            write(client.put(&url), created, 400).await;
            assert_eq!(client.delete(&url).send().await?.status(), 200);
            assert_eq!(has("Fanzub"), tv);
            assert_eq!(has("PassThePopcorn"), !tv);
            assert!(!has("QBittorrent"));
        } else {
            assert!(has("QBittorrent") && has("Sabnzbd"));
            assert_eq!(has("TriblerDownloadClient"), tv);
            // Freebox exposes one torrent implementation in each domain without app secrets.
            let freebox = schema
                .as_array()
                .unwrap()
                .iter()
                .find(|row| row["implementation"] == "TorrentFreeboxDownload")
                .unwrap();
            assert_eq!(freebox["configContract"], "FreeboxDownloadSettings");
            let fields = freebox["fields"].as_array().unwrap();
            assert!(
                fields
                    .iter()
                    .any(|f| f["name"] == "port" && f["value"] == 443)
            );
            assert!(
                fields
                    .iter()
                    .any(|f| f["name"] == "useSsl" && f["value"] == true)
            );
            // Schema controls are write-only. Neither one has an initial credential.
            for name in ["appToken", "appId"] {
                assert!(field(freebox, name).is_null());
            }
            assert!(!has("Torznab"));
        }
        // Names are part of the forms. Only masks may be returned by a configured provider.
        for name in if route == "indexer" {
            &["apiKey"][..]
        } else {
            &["username", "password"][..]
        } {
            assert_eq!(field(&resource, name), "********");
        }
        let text = json!([resource, schema]).to_string();
        for forbidden in [
            "sentinel",
            "credentials",
            "has_credentials",
            indexer_id,
            download["id"].as_str().unwrap(),
            if tv { "movie-only" } else { "tv-only" },
        ] {
            assert!(
                !text.contains(forbidden),
                "unexpected private or foreign field"
            );
        }
        // Creation now exists, but empty requests cannot change settings.
        assert_eq!(
            client.post(format!("{api}/{route}")).send().await?.status(),
            400
        );
    }
    response(&client, &format!("{api}/indexer/{}", d["id"]), 404).await;
    response(&client, &format!("{api}/downloadclient/{}", i["id"]), 404).await;
    // A shared client with a live indexer binding cannot lose that scope.
    for (route, shared) in [("indexer", i), ("downloadclient", d)] {
        let url = format!("{api}/{route}");
        if route == "downloadclient" {
            assert_eq!(
                client
                    .delete(format!("{url}/{}", shared["id"]))
                    .send()
                    .await?
                    .status(),
                409
            );
        }
        let mut input = if route == "indexer" {
            json!({"implementation":"newznab","endpoint":endpoint,"tv":null,"movies":null})
        } else {
            json!({"implementation":"qbittorrent","endpoint":endpoint,"tv":null,"movies":null})
        };
        input[if tv { "tv" } else { "movies" }] = if route == "downloadclient" {
            json!({"category":"single","imported_category":null,"recent_priority":0,"older_priority":0})
        } else if tv {
            json!({"categories":[5030],"anime_categories":[]})
        } else {
            json!({"categories":[2000]})
        };
        let name = format!("Exclusive {route}");
        write(
            client.post(&native),
            json!({"name":name,"enabled":false,"priority":4,"settings":input}),
            201,
        )
        .await;
        let rows = response(&client, &url, 200).await;
        let id = &rows
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["name"] == name)
            .unwrap()["id"];
        let bulk = format!("{url}/bulk");
        // Indexer bulk cannot toggle enable, and a bulk DELETE never carries
        // enable/priority. Both reject before any member is changed.
        if route == "indexer" {
            write(client.put(&bulk), json!({"ids":[id],"enable":true}), 400).await;
        }
        for extra in [json!({"enable":true}), json!({"priority":5})] {
            let mut body = json!({"ids":[id]});
            body.as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            assert_eq!(
                client
                    .delete(&bulk)
                    .header("content-type", "application/json")
                    .body(body.to_string())
                    .send()
                    .await?
                    .status(),
                400
            );
        }
        assert_eq!(
            response(&client, &format!("{url}/{id}"), 200).await["priority"],
            4
        );
        write(
            client.put(&bulk),
            json!({"ids":[id,shared["id"]],"priority":9}),
            409,
        )
        .await;
        assert_eq!(
            response(&client, &format!("{url}/{id}"), 200).await["priority"],
            4
        );
        write(
            client.put(&bulk),
            json!({"ids":[id],"priority":9,"tags":[if tv{12}else{11}]}),
            400,
        )
        .await;
        let detail = format!("{url}/{id}");
        let before = client.get(&detail).send().await?.error_for_status()?;
        let old_tag = before.headers()["etag"].clone();
        let draft: Value = serde_json::from_slice(&before.bytes().await?)?;
        // Both bulk controllers apply domain tags together with the scalar changes.
        let mut changes = json!({"ids":[id],"priority":9,"tags":[tag],"applyTags":"replace"});
        if route == "indexer" {
            changes["enableRss"] = json!(true);
            if tv {
                changes["seasonSearchMaximumSingleEpisodeAge"] = json!(7);
            }
        } else {
            changes["removeCompletedDownloads"] = json!(false);
        }
        let updated = write(client.put(&bulk), changes, bulk_status(tv)).await;
        assert_eq!(updated.as_array().unwrap().len(), 1);
        assert_eq!(updated[0]["id"], *id);
        assert_eq!(updated[0]["priority"], 9);
        assert_eq!(updated[0]["tags"], json!([tag]));
        if route == "indexer" {
            assert_eq!(updated[0]["enableRss"], true);
            if tv {
                assert_eq!(updated[0]["seasonSearchMaximumSingleEpisodeAge"], 7);
            }
        } else {
            assert_eq!(updated[0]["removeCompletedDownloads"], false);
            assert_eq!(updated[0]["removeFailedDownloads"], true);
        }
        // An edit made from the preceding GET must not undo the bulk change.
        write(client.put(&detail).header("if-match", &old_tag), draft, 412).await;
        assert_eq!(
            client
                .delete(&detail)
                .header("if-match", &old_tag)
                .send()
                .await?
                .status(),
            412
        );
        let fresh = client.get(&detail).send().await?.error_for_status()?;
        let current_tag = fresh.headers()["etag"].clone();
        assert_ne!(current_tag, old_tag);
        let current: Value = serde_json::from_slice(&fresh.bytes().await?)?;
        assert_eq!(current, updated[0]);
        let saved = write(
            client.put(&detail).header("if-match", current_tag),
            current,
            202,
        )
        .await;
        assert_eq!(saved, updated[0]);
        // A missing member prevents the entire write. Tags can then be removed
        // and added again without discarding the saved per-mount preferences.
        write(
            client.put(&bulk),
            json!({"ids":[id,2147483647],"priority":30}),
            404,
        )
        .await;
        write(client.put(&bulk), json!({"ids":[id,id],"priority":30}), 400).await;
        write(
            client.put(&bulk),
            json!({"ids":[id],"unsupportedSetting":true,"priority":30}),
            400,
        )
        .await;
        for (mode, expected) in [("remove", json!([])), ("add", json!([tag]))] {
            let result = write(
                client.put(&bulk),
                json!({"ids":[id],"applyTags":mode,"tags":[tag]}),
                bulk_status(tv),
            )
            .await;
            assert_eq!(result[0]["tags"], expected);
        }
        assert_eq!(
            response(&client, &format!("{url}/{id}"), 200).await,
            updated[0]
        );
        assert_eq!(
            client
                .delete(&bulk)
                .header("content-type", "application/json")
                .body(json!({"ids":[id]}).to_string())
                .send()
                .await?
                .status(),
            200
        );
        response(&client, &format!("{url}/{id}"), 404).await;
    }
    for (route, implementation) in [("indexer", "Newznab"), ("downloadclient", "QBittorrent")] {
        let url = format!("{api}/{route}");
        let mut draft =
            json!({"implementation":implementation,"name":format!("Wire {route}"),"priority":6});
        if route == "indexer" {
            draft["enableRss"] = json!(true);
            draft["fields"] = json!([{"name":"baseUrl","value":format!("{base}/owned-indexer")},{"name":"categories","value":[if tv{5030}else{2000}]},{"name":"apiKey","value":"secret-sentinel"}]);
        } else {
            draft["enable"] = json!(false);
            draft["tags"] = json!([tag]);
            draft["fields"] = json!([{"name":"host","value":"127.0.0.1"},{"name":"port","value":base.rsplit_once(':').unwrap().1.parse::<u16>()?},{"name":"useSsl","value":false},{"name":if tv{"tvCategory"}else{"movieCategory"},"value":"v3client"},{"name":"username","value":"user-sentinel"},{"name":"password","value":"secret-sentinel"}]);
        }
        if route == "downloadclient" {
            assert_eq!(
                write(
                    client.post(format!("{url}/action/unsupported")),
                    draft.clone(),
                    200
                )
                .await,
                Value::Null
            );
        }
        let mut invalid = draft.clone();
        invalid["fields"]
            .as_array_mut()
            .unwrap()
            .push(json!({"name":"unknown","value":"secret-sentinel"}));
        let failed = write(client.post(format!("{url}/test")), invalid, 400).await;
        assert!(!failed.to_string().contains("sentinel"));
        let secret_name = if route == "indexer" {
            "apiKey"
        } else {
            "password"
        };
        // A client echoing a password mask cannot create a new credential.
        let mut masked_new = draft.clone();
        for field in masked_new["fields"].as_array_mut().unwrap() {
            if field["name"] == secret_name {
                field["value"] = json!("********");
            }
        }
        write(client.post(&url), masked_new, 400).await;
        let mut saved = write(client.post(format!("{url}?forceSave=true")), draft, 201).await;
        assert!(!saved.to_string().contains("sentinel"));
        let detail = format!("{url}/{}", saved["id"]);
        response(
            &client,
            &format!("{other_api}/{route}/{}", saved["id"]),
            404,
        )
        .await;
        let mut redirected = saved.clone();
        redirected["fields"][0]["value"] = if route == "indexer" {
            // Supply an explicit path so the credential redirect guard runs after mask validation.
            redirected["fields"]
                .as_array_mut()
                .unwrap()
                .iter_mut()
                .find(|field| field["name"] == "apiPath")
                .unwrap()["value"] = json!("/api");
            json!("http://127.0.0.1:1/other")
        } else {
            json!("localhost")
        };
        write(client.put(&detail), redirected, 409).await;
        // Only a saved, scoped connection may retain its existing secret by mask.
        saved["priority"] = json!(8);
        assert_eq!(field(&saved, secret_name), "********");
        let masked = saved.clone();
        let edited = write(client.put(format!("{detail}?forceSave=false")), masked, 202).await;
        assert_eq!(edited, saved);
        let row = conn
            .query(
                "SELECT endpoint,credentials IS NOT NULL FROM providers WHERE name=?",
                [format!("Wire {route}")],
            )
            .await?
            .next()
            .await?
            .unwrap();
        assert_eq!(row.get::<i64>(1)?, 1);
        if route == "indexer" {
            assert_eq!(row.get::<String>(0)?, format!("{base}/owned-indexer"))
        }
        assert_eq!(client.delete(&detail).send().await?.status(), 200);
        response(&client, &detail, 404).await;
    }
    // Both domains must preserve independent placement, app credentials and the API
    // version when a projected Freebox resource is edited without either secret.
    let freebox_url = format!("{api}/downloadclient");
    let placement = if tv {
        json!({"name":"category","value":"series"})
    } else {
        json!({"name":"destinationDirectory","value":"/disk/films"})
    };
    let draft = json!({"implementation":"TorrentFreeboxDownload","name":"Freebox fixture",
        "configContract":"FreeboxDownloadSettings","enable":false,"priority":3,"tags":[tag],
        "fields":[{"name":"host","value":"freebox.example"},{"name":"port","value":443},
            {"name":"useSsl","value":true},{"name":"apiUrl","value":"/api/v4/"},
            {"name":"appId","value":"app-sentinel"},{"name":"appToken","value":"token-sentinel"},
            placement,{"name":"recentPriority","value":1},{"name":"olderPriority","value":0},
            {"name":"addPaused","value":true}]});
    let mut saved = write(client.post(&freebox_url), draft, 201).await;
    assert!(!saved.to_string().contains("sentinel"));
    assert_eq!(field(&saved, "apiUrl"), "/api/v4");
    assert_eq!(field(&saved, "recentPriority"), 1);
    assert_eq!(field(&saved, "olderPriority"), 0);
    assert_eq!(field(&saved, "addPaused"), true);
    if tv {
        assert_eq!(field(&saved, "category"), "series");
    } else {
        assert_eq!(field(&saved, "destinationDirectory"), "/disk/films");
    }
    let detail = format!("{freebox_url}/{}", saved["id"]);
    response(
        &client,
        &format!("{other_api}/downloadclient/{}", saved["id"]),
        404,
    )
    .await;
    saved["priority"] = json!(7);
    // Individual client updates are Accepted by both pinned controllers.
    assert_eq!(write(client.put(&detail), saved.clone(), 202).await, saved);
    let row = conn
        .query(
            "SELECT endpoint,credentials IS NOT NULL FROM providers WHERE name='Freebox fixture'",
            (),
        )
        .await?
        .next()
        .await?
        .unwrap();
    assert_eq!(row.get::<String>(0)?, "https://freebox.example/api/v4");
    assert_eq!(row.get::<i64>(1)?, 1);
    // Release the libSQL read snapshot before later writes through this connection.
    drop(row);
    assert_eq!(client.delete(&detail).send().await?.status(), 200);
    let store = hrrdarr::notifications::store::Store {
        db: db.clone(),
        key: Some(key.clone()),
    };
    let notification = serde_json::from_value(json!({
        "name":"Library hooks","implementation":"webhook",
        "settings":{"url":endpoint,"method":"PUT","username":"user-sentinel"},
        "secrets":{"password":"password-sentinel"},
        "tv":{"tag_ids":[11],"triggers":{"on_grab":true,"on_import_complete":true,"on_series_add":true}},
        "movies":{"tag_ids":[12],"triggers":{"on_import":true,"on_movie_added":true}}
    }))?;
    let saved = store.create(&notification).await.unwrap();
    let route = format!("{api}/notification");
    let all = response(&client, &route, 200).await;
    assert_eq!(all.as_array().unwrap().len(), 1);
    let hook = &all[0];
    assert_eq!(hook["implementation"], "Webhook");
    assert_eq!(hook["configContract"], "WebhookSettings");
    assert_eq!(field(hook, "method"), 2);
    assert_eq!(hook["onGrab"], tv);
    assert_eq!(hook["onDownload"], !tv);
    assert_eq!(hook["tags"], json!([tag]));
    assert_eq!(hook.get("onSeriesAdd").is_some(), tv);
    assert_eq!(hook.get("onMovieAdded").is_some(), !tv);
    assert_eq!(hook.get("onImportComplete").is_some(), tv);
    let encoded = hook.to_string();
    for hidden in [
        "sentinel",
        "username",
        "password",
        "secrets_configured",
        &saved.id.to_string(),
    ] {
        assert!(!encoded.contains(hidden), "private notification field");
    }
    let id = hook["id"].as_i64().unwrap();
    assert_eq!(
        &response(&client, &format!("{route}/{id}"), 200).await,
        hook
    );
    response(&client, &format!("{other_api}/notification/{id}"), 404).await;
    response(&client, &format!("{route}?media_type=other"), 400).await;
    let schema = response(&client, &format!("{route}/schema"), 200).await;
    let providers = schema.as_array().unwrap();
    assert!(providers.iter().any(|s| s["implementation"] == "Webhook"));
    assert_eq!(
        providers.iter().any(|s| s["implementation"] == "Pushsafer"),
        !tv
    );
    assert!(!schema.to_string().contains("sentinel"));
    let template = |name: &str| {
        providers
            .iter()
            .find(|s| s["implementation"] == name)
            .unwrap()
    };
    let empty = write(
        client.post(format!("{route}/action/getDevices")),
        template("PushBullet").clone(),
        200,
    )
    .await;
    assert_eq!(empty, json!({"devices":[]}));
    // The controls are write-only. Verify that blank PUT fields retain the
    // private destinations saved on POST, on each independently mounted router.
    for (provider, control, key, destination) in [
        ("Join", "deviceIds", "device_ids", "id-sentinel"),
        ("Join", "deviceNames", "device_names", "name-sentinel"),
        (
            "SendGrid",
            "baseUrl",
            "base_url",
            "https://sentinel.example.org",
        ),
    ] {
        let mut draft = template(provider).clone();
        assert!(field(&draft, control).is_null());
        let name = format!("{provider} {control} fixture");
        draft["name"] = json!(name);
        draft["onGrab"] = json!(true);
        let fields = draft["fields"].as_array_mut().unwrap();
        fields.iter_mut().find(|f| f["name"] == control).unwrap()["value"] = json!(destination);
        fields.push(json!({"name":"apiKey","value":"fixture-sentinel"}));
        if provider == "SendGrid" {
            fields.push(json!({"name":"from","value":"sender@example.org"}));
            fields.push(json!({"name":"recipients","value":"reader@example.org"}));
        }
        let saved = write(client.post(&route), draft, 201).await;
        assert!(field(&saved, control).is_null());
        assert!(!saved.to_string().contains("sentinel"));
        let detail = format!("{route}/{}", saved["id"]);
        assert_eq!(response(&client, &detail, 200).await, saved);
        assert_eq!(write(client.put(&detail), saved.clone(), 202).await, saved);
        let native = store
            .list()
            .await
            .unwrap()
            .into_iter()
            .find(|n| n.name == name)
            .unwrap();
        assert_eq!(
            serde_json::to_value(&native.settings[key])?,
            json!(destination)
        );
        assert_eq!(client.delete(&detail).send().await?.status(), 200);
    }
    assert!(field(template("Telegram"), "chatId").is_null());
    assert!(field(template("Email"), "server").is_null());
    let mut mail = template("Email").clone();
    mail["name"] = json!("Email draft");
    mail["onGrab"] = json!(true);
    for f in mail["fields"].as_array_mut().unwrap() {
        match f["name"].as_str().unwrap() {
            "server" => f["value"] = json!("smtp.example.org"),
            "from" => f["value"] = json!("sender@example.org"),
            "to" => f["value"] = json!(["one@example.org", "two@example.org"]),
            _ => (),
        }
    }
    let mail = write(client.post(&route), mail, 201).await;
    assert!(!mail.to_string().contains("example.org"));
    let detail = format!("{route}/{}", mail["id"]);
    assert_eq!(write(client.put(&detail), mail.clone(), 202).await, mail);
    assert_eq!(client.delete(&detail).send().await?.status(), 200);
    let mut discord = template("Discord").clone();
    assert!(field(&discord, "webHookUrl").is_null());
    discord["name"] = json!("Discord draft");
    discord["onGrab"] = json!(true);
    for f in discord["fields"].as_array_mut().unwrap() {
        if f["name"] == "webHookUrl" {
            f["value"] = json!("https://discord.com/api/webhooks/123/token-sentinel");
        }
    }
    let mut duplicate = discord.clone();
    duplicate["fields"]
        .as_array_mut()
        .unwrap()
        .push(json!({"name":"webhookUrl","value":"https://example.org"}));
    write(client.post(&route), duplicate, 400).await;
    let discord = write(client.post(&route), discord, 201).await;
    assert!(field(&discord, "webHookUrl").is_null());
    assert!(!discord.to_string().contains("sentinel"));
    let detail = format!("{route}/{}", discord["id"]);
    assert_eq!(
        write(client.put(&detail), discord.clone(), 202).await,
        discord
    );
    assert_eq!(client.delete(&detail).send().await?.status(), 200);

    // Reasoning: #894 allows single-domain scope updates on shared connections
    // while keeping shared settings/name locked (409) and delete locked (409).
    let mut shared_rename = hook.clone();
    shared_rename["name"] = json!("Renamed shared");
    write(client.put(format!("{route}/{id}")), shared_rename, 409).await;
    let mut shared_scope = hook.clone();
    shared_scope["onDownload"] = json!(true);
    let updated_shared = write(
        client.put(format!("{route}/{id}")),
        shared_scope.clone(),
        202,
    )
    .await;
    assert_eq!(updated_shared["onDownload"], true);
    let hook = &updated_shared;
    assert_eq!(
        client
            .delete(format!("{route}/{id}"))
            .send()
            .await?
            .status(),
        409
    );
    let draft = json!({"name":"Wire webhook","implementation":"Webhook","onGrab":true,"tags":[tag],"fields":[
      {"name":"url","value":endpoint},{"name":"method","value":1},{"name":"username","value":"user-sentinel"},{"name":"password","value":"secret-sentinel"}
    ]});
    test_success(&client, &route, tv, &draft).await;
    assert_eq!(received.load(std::sync::atomic::Ordering::SeqCst), 1);
    let mut created = write(client.post(format!("{route}?forceSave=true")), draft, 201).await;
    assert!(!created.to_string().contains("sentinel"));
    let detail = format!("{route}/{}", created["id"]);
    // Reasoning: #894 tests shared connections isolated to the mounted domain
    // without sending into the opposite scope, so both enabled connections pass.
    let report = write(client.post(format!("{route}/testall")), json!({}), 200).await;
    assert_eq!(report.as_array().unwrap().len(), 2);
    assert!(
        report
            .as_array()
            .unwrap()
            .iter()
            .all(|r| r["isValid"] == true)
    );
    assert_eq!(received.load(std::sync::atomic::Ordering::SeqCst), 3);
    created["onDownload"] = json!(true);
    // Also round-trip the health modifier, which has no supportsOn partner.
    created["onHealthIssue"] = json!(true);
    created["includeHealthWarnings"] = json!(true);
    let edited = write(
        client.put(format!("{detail}?forceSave=false")),
        created.clone(),
        202,
    )
    .await;
    assert_eq!(edited, created);
    let native = store
        .list()
        .await
        .unwrap()
        .into_iter()
        .find(|n| n.name == "Wire webhook")
        .unwrap();
    assert_eq!(native.secrets_configured, vec!["password"]);
    created["fields"]
        .as_array_mut()
        .unwrap()
        .push(json!({"name":"url","value":"http://127.0.0.1:1/other"}));
    write(client.put(&detail), created, 409).await;
    assert_eq!(client.delete(&detail).send().await?.status(), 200);
    response(&client, &detail, 404).await;

    // A library updater that delivers health events round-trips the health modifier the
    // projection advertises for it (#125).
    let kodi = json!({"name":"Wire kodi","implementation":"Xbmc","onHealthIssue":true,"includeHealthWarnings":true,"tags":[],"fields":[
      {"name":"url","value":endpoint}
    ]});
    let mut kodi = write(client.post(format!("{route}?forceSave=true")), kodi, 201).await;
    assert_eq!(kodi["supportsOnHealthIssue"], true, "{kodi}");
    assert_eq!(kodi["includeHealthWarnings"], true, "{kodi}");
    let kodi_detail = format!("{route}/{}", kodi["id"]);
    kodi["name"] = json!("Wire kodi renamed");
    let renamed = write(
        client.put(format!("{kodi_detail}?forceSave=true")),
        kodi.clone(),
        202,
    )
    .await;
    assert_eq!(renamed, kodi);
    assert_eq!(client.delete(&kodi_detail).send().await?.status(), 200);

    let store = hrrdarr::import_lists::store::Store {
        db: db.clone(),
        key: Some(key.clone()),
    };
    let domain = if tv { "tv" } else { "movies" };
    let implementation = if tv {
        "CustomImport"
    } else {
        "RadarrListImport"
    };
    let root = format!("/library/{domain}");
    conn.execute(
        "INSERT INTO root_folders(id,media_type,path) VALUES(77,?,?)",
        libsql::params![domain, root.clone()],
    )
    .await?;
    let mut input = json!({"name":"Private list","media_type":domain,"enabled":true,"enable_automatic_add":false,
        "search_on_add":true,"tag_ids":[tag],"root_folder_id":77,
        "settings":{"url":endpoint},"secrets":{"bearer_token":"list-secret-sentinel"}});
    input["implementation"] = json!(if tv { "custom" } else { "radarr_custom" });
    if tv {
        input["monitor"] = json!("first_season");
    } else {
        input["minimum_availability"] = json!("in_cinemas");
    }
    let saved = store.create(&serde_json::from_value(input)?).await.unwrap();
    // Native-only sources can share the tag but have no corresponding V3 detail route.
    let native_only = json!({"name":"Native list","media_type":domain,"enabled":false,
        "enable_automatic_add":false,"implementation":if tv { "rss" } else { "custom" },
        "tag_ids":[tag],"settings":{"url":endpoint}});
    let native_list = store
        .create(&serde_json::from_value(native_only)?)
        .await
        .unwrap();
    let route = format!("{api}/importlist");
    let all = response(&client, &route, 200).await;
    assert_eq!(all.as_array().unwrap().len(), 1);
    let item = &all[0];
    assert_eq!(item["implementation"], implementation);
    assert_eq!(item["tags"], json!([tag]));
    assert_eq!(item["rootFolderPath"], root);
    assert_eq!(
        item[if tv { "shouldMonitor" } else { "monitor" }],
        if tv { "firstSeason" } else { "movieOnly" }
    );
    assert_eq!(
        item[if tv {
            "searchForMissingEpisodes"
        } else {
            "searchOnAdd"
        }],
        true
    );
    if !tv {
        assert_eq!(item["minimumAvailability"], "inCinemas");
    }
    assert!(!all.to_string().contains("sentinel"));
    assert!(!all.to_string().contains(&saved.id.to_string()));
    let id = item["id"].as_i64().unwrap();
    assert_eq!(
        response(&client, &format!("{route}/{id}"), 200).await,
        *item
    );
    response(&client, &format!("{other_api}/importlist/{id}"), 404).await;
    // Detail IDs must select the same records that the scoped registries expose.
    let details = format!("{api}/tag/detail/{tag}");
    let owners = response(&client, &details, 200).await;
    for (field, family, owner) in [
        ("indexerIds", "indexer", i),
        ("downloadClientIds", "downloadclient", d),
        ("notificationIds", "notification", hook),
        ("importListIds", "importlist", item),
    ] {
        assert_eq!(owners[field], json!([owner["id"]]), "{family} tag owner");
        let path = format!("{family}/{}", owners[field][0]);
        assert_eq!(
            response(&client, &format!("{api}/{path}"), 200).await,
            *owner
        );
        response(&client, &format!("{other_api}/{path}"), 404).await;
    }
    assert!(!owners.to_string().contains("sentinel"));
    // A mapping retained from an older build must not let a client edit a hidden owner.
    let bytes = serde_json::to_vec(&("importlist", native_list.id))?;
    let hash = ring::digest::digest(&ring::digest::SHA256, &bytes)
        .as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    conn.execute(
        "INSERT INTO v3_wire_ids(media_type,resource,identity_hash) VALUES(?,'provider',?)",
        libsql::params![domain, hash],
    )
    .await?;
    let hidden = conn.last_insert_rowid();
    response(&client, &format!("{route}/{hidden}"), 404).await;
    assert_eq!(
        client
            .delete(format!("{route}/{hidden}"))
            .send()
            .await?
            .status(),
        404
    );
    write(
        client.put(format!("{route}/bulk")),
        json!({"ids":[hidden],"tags":[tag],"applyTags":"remove"}),
        404,
    )
    .await;
    assert!(
        store
            .list()
            .await
            .unwrap()
            .iter()
            .any(|l| l.id == native_list.id && l.tag_ids == [tag])
    );

    response(&client, &format!("{other_api}/tag/detail/{tag}"), 404).await;
    let schema = response(&client, &format!("{route}/schema"), 200).await;
    let templates = schema.as_array().unwrap();
    assert!(
        templates
            .iter()
            .any(|s| s["implementation"] == implementation)
    );
    assert_eq!(
        templates
            .iter()
            .any(|s| s["implementation"] == "SonarrImport"),
        tv
    );
    assert!(!schema.to_string().contains("sentinel"));

    let mut draft = item.clone();
    draft.as_object_mut().unwrap().remove("id");
    draft["name"] = json!("Wire list");
    draft["fields"][0]["value"] = json!(endpoint);
    draft["fields"]
        .as_array_mut()
        .unwrap()
        .push(json!({"name":"bearerToken","value":"credential-sentinel"}));
    test_success(&client, &route, tv, &draft).await;
    if tv {
        let mut duplicate = draft.clone();
        duplicate["fields"]
            .as_array_mut()
            .unwrap()
            .push(json!({"name":"url","value":endpoint}));
        write(client.post(&route), duplicate, 400).await;
    }
    let mut added = write(client.post(format!("{route}?forceSave=true")), draft, 201).await;
    let report = write(client.post(format!("{route}/testall")), json!({}), 200).await;
    assert!(
        report
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["id"] == id && r["isValid"] == true)
    );
    assert!(!report.to_string().contains("sentinel"));
    assert!(!added.to_string().contains("sentinel"));
    let detail = format!("{route}/{}", added["id"]);
    added["name"] = json!("Renamed list");
    let edited = write(
        client.put(format!("{detail}?forceSave=false")),
        added.clone(),
        202,
    )
    .await;
    assert_eq!(edited, added);
    let list = store
        .list()
        .await
        .unwrap()
        .into_iter()
        .find(|n| n.name == "Renamed list")
        .unwrap();
    assert_eq!(list.secrets_configured, vec!["bearer_token"]);
    let bulk = format!("{route}/bulk");
    let changes = json!({"ids":[added["id"],id],"tags":[tag],"applyTags":"remove"});
    // The second write fails after the first has changed tags. Both must roll back.
    conn.execute_batch("CREATE TRIGGER reject_second_list BEFORE UPDATE ON import_lists WHEN old.name='Private list' BEGIN SELECT RAISE(ABORT,'fixture'); END;").await?;
    write(client.put(&bulk), changes.clone(), 503).await;
    conn.execute_batch("DROP TRIGGER reject_second_list")
        .await?;
    assert_eq!(response(&client, &detail, 200).await, added);
    let updated = write(client.put(&bulk), changes, bulk_status(tv)).await;
    assert_eq!(updated.as_array().unwrap().len(), 2);
    assert!(
        updated
            .as_array()
            .unwrap()
            .iter()
            .all(|row| row["tags"] == json!([]))
    );
    write(
        client.put(&bulk),
        json!({"ids":[id,added["id"]],"tags":[tag],"applyTags":"add"}),
        bulk_status(tv),
    )
    .await;
    assert_eq!(
        client
            .delete(&bulk)
            .header("content-type", "application/json")
            .body(json!({"ids":[added["id"],-1]}).to_string())
            .send()
            .await?
            .status(),
        404
    );
    assert_eq!(response(&client, &detail, 200).await, added);
    added["fields"][0]["value"] = json!("http://127.0.0.1:1/other");
    write(client.put(&detail), added.clone(), 409).await;
    added["cleanLibraryLevel"] = json!("removeAndDelete");
    write(client.put(&detail), added, 400).await;
    assert_eq!(client.delete(&detail).send().await?.status(), 200);
    response(&client, &detail, 404).await;
    assert_eq!(
        response(&client, &format!("{route}/{id}"), 200).await,
        *item
    );

    let deleted = client
        .delete(&bulk)
        .header("content-type", "application/json")
        .body(json!({"ids":[id]}).to_string())
        .send()
        .await?;
    assert_eq!(deleted.status(), 200);
    assert_eq!(
        serde_json::from_slice::<Value>(&deleted.bytes().await?)?,
        json!({})
    );
    response(&client, &format!("{route}/{id}"), 404).await;

    if !tv {
        // The untouched optional URL prefix is absent in the advertised template.
        let mut draft = templates
            .iter()
            .find(|t| t["implementation"] == "CouchPotatoImport")
            .unwrap()
            .clone();
        draft["name"] = json!("Local CouchPotato");
        let peer = reqwest::Url::parse(&base)?;
        for field in draft["fields"].as_array_mut().unwrap() {
            match field["name"].as_str().unwrap() {
                "apiKey" => field["value"] = json!("fixture-key"),
                "link" => field["value"] = json!("http://127.0.0.1"),
                "port" => field["value"] = json!(peer.port().unwrap()),
                "urlBase" => assert!(field["value"].is_null()),
                _ => {}
            }
        }
        test_success(&client, &route, tv, &draft).await;
        let saved = write(client.post(&route), draft, 201).await;
        assert!(!saved.to_string().contains("fixture-key"));
        assert_eq!(
            client
                .delete(format!("{route}/{}", saved["id"]))
                .send()
                .await?
                .status(),
            200
        );
    }
    // Only the original endpoints exist on this listener. Falling back to popular must fail.
    for (provider, kind, secret) in [
        ("trakt", "trending", "client_id"),
        ("tmdb", "top_rated", "access_token"),
    ] {
        if tv && provider == "tmdb" {
            continue;
        }
        let input = json!({"implementation":provider,"name":kind,"media_type":domain,
          "enabled":true,"enable_automatic_add":false,"settings":{"list_type":kind},"secrets":{(secret):"fixture-value"}});
        let native = store.create(&serde_json::from_value(input)?).await.unwrap();
        let mut projected = response(&client, &route, 200).await[0].clone();
        let detail = format!("{route}/{}", projected["id"]);
        projected["name"] = json!("Edited list");
        write(client.put(&detail), projected, 202).await;
        let saved = store
            .list()
            .await
            .unwrap()
            .into_iter()
            .find(|l| l.id == native.id)
            .unwrap();
        assert_eq!(serde_json::to_value(&saved.settings["list_type"])?, kind);
        let results = write(client.post(format!("{route}/testall")), json!({}), 200).await;
        assert_eq!(results[0]["isValid"], true);
        assert_eq!(client.delete(&detail).send().await?.status(), 200);
    }

    // Exercise private account fields only through storage and readback.
    // The saved list is removed before any other provider probes.
    let (implementation, account_kind, token, native_kind) = if tv {
        (
            "TmdbAccountImport",
            "accountListType",
            "authToken",
            "account_list_type",
        )
    } else {
        ("TMDbUserImport", "listType", "accessToken", "list_type")
    };
    let mut account = templates
        .iter()
        .find(|s| s["implementation"] == implementation)
        .unwrap()
        .clone();
    account["name"] = json!("User list");
    let selection = if tv { 0 } else { 4 };
    for field in account["fields"].as_array_mut().unwrap() {
        if field["name"] == account_kind {
            field["value"] = json!(selection);
        }
        if field["name"] == token {
            field["value"] = json!("grant-sentinel");
        }
        if field["name"] == "accountId" {
            field["value"] = json!("account-sentinel");
        }
    }
    // Reasoning: #894 supports Sonarr tagExisting ('none', 'add', 'sync') on TV
    // import lists while keeping invalid values and Radarr tagExisting rejected (400).
    let mut invalid = account.clone();
    invalid["tagExisting"] = json!(if tv { "invalidMode" } else { "sync" });
    write(client.post(&route), invalid, 400).await;
    if tv {
        assert_eq!(account["tagExisting"], "none");
        assert_eq!(account["monitorNewItems"], "all");
    }
    let account = write(client.post(&route), account, 201).await;
    assert!(!account.to_string().contains("sentinel"));
    assert_eq!(field(&account, account_kind), selection);
    let detail = format!("{route}/{}", account["id"]);
    assert_eq!(
        write(client.put(&detail), account.clone(), 202).await,
        account
    );
    let stored = store
        .list()
        .await
        .unwrap()
        .into_iter()
        .find(|l| l.name == "User list")
        .unwrap();
    assert_eq!(stored.secrets_configured, vec!["access_token"]);
    assert_eq!(
        serde_json::to_value(&stored.settings[native_kind])?,
        selection
    );
    assert_eq!(
        write(client.delete(&detail), json!({}), 200).await,
        json!({})
    );

    let (native, implementation, flag) = if tv {
        ("plex", "PlexMetadata", "seriesPlexMatchFile")
    } else {
        ("mediabrowser", "MediaBrowserMetadata", "movieMetadata")
    };
    let route = format!("{api}/metadata");
    let schema = response(&client, &format!("{route}/schema"), 200).await;
    // The catalog migration contributes three independent settings per
    // domain, with episode and movie switches projected separately.
    for expected in ["XbmcMetadata", "RoksboxMetadata", "WdtvMetadata"] {
        let template = schema
            .as_array()
            .unwrap()
            .iter()
            .find(|v| v["implementation"] == expected)
            .unwrap();
        assert_eq!(
            field(
                template,
                if tv {
                    "episodeMetadata"
                } else {
                    "movieMetadata"
                }
            ),
            true
        );
        assert_eq!(template["enable"], false);
        if tv {
            assert_eq!(field(template, "seasonImages"), true);
            assert_eq!(field(template, "episodeImages"), true);
            if expected == "XbmcMetadata" {
                assert_eq!(field(template, "episodeImageThumb"), false);
            }
        } else if expected == "XbmcMetadata" {
            let language = &template["fields"][2];
            assert_eq!(language["name"], "movieMetadataLanguage");
            assert_eq!(language["type"], "select");
            assert_eq!(language["value"], 1);
            let choices = language["selectOptions"].as_array().unwrap();
            assert!(choices.iter().any(|option| option["value"] == -2));
            assert!(
                choices
                    .iter()
                    .any(|option| option["value"] == 9 && option["name"] == "Icelandic")
            );
            assert!(
                !choices
                    .iter()
                    .any(|option| option["value"] == -1 || option["value"] == 0)
            );
        }
    }
    let template = schema
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["implementation"] == implementation)
        .unwrap();
    assert_eq!(
        template["configContract"],
        format!("{implementation}Settings")
    );
    let initial = response(&client, &route, 200).await;
    // A full V3 round trip changes the selected field without losing a native country override.
    let mut kodi = initial
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["implementation"] == "XbmcMetadata")
        .unwrap()
        .clone();
    let kodi_url = format!("{route}/{}", kodi["id"]);
    let kodi_native = format!("{base}/api/v1/{domain}/metadata-consumers/kodi");
    if !tv {
        for bad in [
            json!({"movie_metadata_language":0}),
            json!({"certification_country":"zz"}),
        ] {
            write(
                client.put(&kodi_native),
                json!({"enabled":false,"episode_mappings":false,"revision":1,"options":bad}),
                400,
            )
            .await;
        }
        write(
            client.put(&kodi_native),
            json!({"enabled":false,"episode_mappings":false,"revision":1,
                "options":{"certification_country":"gb"}}),
            200,
        )
        .await;
        kodi["fields"][2]["value"] = json!(-1);
        write(client.put(&kodi_url), kodi.clone(), 400).await;
    }
    let (name, value) = if tv {
        ("episodeImageThumb", json!(true))
    } else {
        ("movieMetadataLanguage", json!(9))
    };
    kodi["fields"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|item| item["name"] == name)
        .unwrap()["value"] = value.clone();
    let saved = write(client.put(&kodi_url), kodi, 202).await;
    assert_eq!(field(&saved, name), &value);
    let saved = response(&client, &kodi_url, 200).await;
    assert_eq!(field(&saved, name), &value);
    if !tv {
        let native_catalog = response(
            &client,
            &format!("{base}/api/v1/{domain}/metadata-consumers"),
            200,
        )
        .await;
        let kodi = native_catalog["consumers"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["implementation"] == "kodi")
            .unwrap();
        assert_eq!(kodi["options"]["certification_country"], "gb");
        assert_eq!(kodi["options"]["movie_metadata_language"], 9);
    }
    let initial = initial
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["implementation"] == implementation)
        .unwrap();
    assert_eq!(initial["enable"], false);
    let id = initial["id"].as_i64().unwrap();
    write(
        client.put(format!(
            "{base}/api/v1/{domain}/metadata-consumers/{native}"
        )),
        json!({"enabled":true,"episode_mappings":tv,"revision":1}),
        200,
    )
    .await;
    let item = response(&client, &format!("{route}/{id}"), 200).await;
    assert_eq!(item["enable"], true);
    assert_eq!(field(&item, flag), true);
    if tv {
        assert_eq!(field(&item, "episodeMappings"), true);
    }
    assert_eq!(item["implementation"], implementation);
    assert_eq!(item["id"], id);
    response(&client, &format!("{other_api}/metadata/{id}"), 404).await;
    // Metadata slots are permanent. Deleting a configuration disables it without writing sidecars.
    let detail = format!("{route}/{id}");
    // Writer options are fields: switching one off is stored and reported back (#126).
    let mut changed = item.clone();
    changed["fields"][0]["value"] = json!(false);
    let saved = write(client.put(&detail), changed, 202).await;
    assert_eq!(field(&saved, flag), false);
    let native_item = response(
        &client,
        &format!("{base}/api/v1/{domain}/metadata-consumers"),
        200,
    )
    .await;
    let native_options = native_item["consumers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["implementation"] == native)
        .unwrap()["options"]
        .clone();
    assert_eq!(
        native_options[if tv {
            "plex_match_file"
        } else {
            "movie_metadata"
        }],
        false
    );
    // An option the writer does not offer, or a value that is not a boolean, is refused.
    let mut unknown = item.clone();
    unknown["fields"][0]["name"] = json!("seasonImages");
    write(client.put(&detail), unknown, 400).await;
    let mut wrong = item.clone();
    wrong["fields"][0]["value"] = json!("yes");
    write(client.put(&detail), wrong, 400).await;
    assert_eq!(
        field(&write(client.put(&detail), item.clone(), 202).await, flag),
        true
    );
    write(
        client.put(format!("{other_api}/metadata/{id}")),
        item.clone(),
        404,
    )
    .await;
    test_success(&client, &route, tv, &item).await;
    assert_eq!(
        write(
            client.post(format!("{route}/action/unsupported")),
            item.clone(),
            200
        )
        .await,
        Value::Null
    );
    let checked = write(client.post(format!("{route}/testall")), json!({}), 200).await;
    assert_eq!(
        checked,
        json!([{"id":id,"isValid":true,"validationFailures":[]}])
    );
    assert_eq!(client.delete(&detail).send().await?.status(), 200);
    assert_eq!(response(&client, &detail, 200).await["enable"], false);
    assert_eq!(
        write(
            client.put(format!("{detail}?forceSave=false")),
            item.clone(),
            202
        )
        .await,
        item
    );
    let mut create = template.clone();
    create["enable"] = json!(true);
    let configured = write(client.post(format!("{route}?forceSave=true")), create, 201).await;
    assert_eq!(configured["id"], id);
    assert_eq!(configured["enable"], true);
    let covered = observed_routes.lock().unwrap();
    assert_eq!(
        expected.difference(&covered).collect::<Vec<_>>(),
        Vec::<&String>::new(),
        "successful HTTP requests missing from {app}"
    );
    Ok(())
}
