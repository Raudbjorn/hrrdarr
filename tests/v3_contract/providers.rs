//! Real loopback requests into the application routers. The host credential
//! middleware is exercised separately by the installed-host tests.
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
    assert_eq!(reply.status().as_u16(), code, "{}", reply.url());
    let path = reply.url().path().to_owned();
    let location = reply
        .headers()
        .get("location")
        .map(|v| v.to_str().unwrap().to_owned());
    let raw = reply.text().await.unwrap();
    if code == 204 {
        assert!(raw.is_empty());
        return Value::Null;
    }
    let row: Value = serde_json::from_str(&raw).unwrap();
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
        ["api.093", "api.095", "api.096"]
    } else {
        ["api.098", "api.100", "api.101"]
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
    // Discovery owns 11 list and 9 each notification and metadata operations.
    assert_eq!(expected.len(), 29);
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
    let expected = manifest(tv);
    let observed_routes = Arc::new(std::sync::Mutex::new(Coverage::new()));
    let successes = observed_routes.clone();
    let prefix = if tv {
        "/sonarr/api/v3/"
    } else {
        "/radarr/api/v3/"
    };
    let router = Router::new()
        .route("/api/fixture-key/movie.list/",axum::routing::get(||async{axum::Json(json!({"movies":[],"total":0}))}))
        .route("/shows/trending",axum::routing::get(||async{axum::Json(json!([]))}))
        .route("/movies/trending",axum::routing::get(||async{axum::Json(json!([]))}))
        .route("/3/movie/top_rated",axum::routing::get(||async{axum::Json(json!({"results":[],"total_pages":1}))}))
        .route("/v2/devices",axum::routing::get(||async{axum::Json(json!({"devices":[{"iden":"one","nickname":"Tablet","private":"hidden-sentinel"},{"iden":"two","nickname":null}]}))}))
        .route("/owned/api/v3/tag",axum::routing::get(||async{axum::Json(json!([{"id":2,"label":"Zed"},{"id":1,"label":"Alpha","unknown":"hidden-sentinel"}]))}))
        .route("/owned/api/v3/qualityprofile",axum::routing::get(||async{axum::Json(json!([{"id":1,"name":"credential-sentinel"}]))}))

        .route(
            "/private-path-sentinel",
            axum::routing::get(|| async { axum::Json(json!([])) }).post(move || async move {
                observed.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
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
    // All probe destinations are served by the owned loopback listener.
    // Before any providers exist, test-all returns an empty result without outbound traffic.
    let probe_api = format!("{}{}", base, prefix.trim_end_matches('/'));
    reject_foreign_queries(&client, &probe_api, tv, &expected).await;
    assert_eq!(
        write(
            client.post(format!("{probe_api}/notification/testall")),
            json!({}),
            200
        )
        .await,
        json!([])
    );
    let endpoint = format!("{base}/private-path-sentinel");
    let (app, other, tag) = if tv {
        ("sonarr", "radarr", 11)
    } else {
        ("radarr", "sonarr", 12)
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
    let arr = json!({"implementation":if tv{"SonarrImport"}else{"RadarrImport"},"fields":[{"name":"baseUrl","value":format!("{base}/owned")},{"name":"apiKey","value":"credential-sentinel"}]});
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
    let bad = write(
        client.post(format!("{api}/importlist/action/getProfiles")),
        arr,
        502,
    )
    .await;
    assert!(!bad.to_string().contains("sentinel"));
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

    // A shared notification cannot be replaced or deleted by one application.
    write(client.put(format!("{route}/{id}")), hook.clone(), 409).await;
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
    // Report the shared row as unsupported without sending into the opposite scope.
    let report = write(client.post(format!("{route}/testall")), json!({}), 400).await;
    assert_eq!(report.as_array().unwrap().len(), 2);
    assert!(
        report
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["id"] == created["id"] && r["isValid"] == true)
    );
    assert_eq!(received.load(std::sync::atomic::Ordering::SeqCst), 2);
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
    let mut invalid = account.clone();
    invalid["tagExisting"] = json!("sync");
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
    let mut unsupported = item.clone();
    unsupported["fields"][0]["value"] = json!(false);
    write(client.put(&detail), unsupported, 400).await;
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
