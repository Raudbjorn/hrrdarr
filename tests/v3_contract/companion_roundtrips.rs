//! Companion-app V3 write round-trip regression tests for issue #894 covering both
//! `/sonarr` and `/radarr`: Recyclarr, Overseerr/Jellyseerr, Notifiarr, and
//! LunaSea/nzb360 write flows.
use axum::{Router, http::StatusCode, routing::any};
use hrrdarr::{
    api::MediaDomain,
    db::{Database, Error},
    notifications::{self, dispatcher::Dispatcher, transport::Transport},
    providers::{self as native_providers, CredentialKey},
    v3,
};
use reqwest::Client;
use serde_json::{Value, json};
use std::{
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

struct Sandbox(PathBuf);
impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct Server(tokio::task::JoinHandle<()>);
impl Drop for Server {
    fn drop(&mut self) {
        self.0.abort();
    }
}

async fn start_server(router: Router) -> Result<(String, Server), Error> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let handle = tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });
    Ok((format!("http://{addr}"), Server(handle)))
}

fn http_client() -> Result<Client, Error> {
    Ok(Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(15))
        .build()?)
}

async fn send_json(
    req: reqwest::RequestBuilder,
    body: Option<Value>,
    expected: u16,
) -> Result<Value, Error> {
    let req = if let Some(payload) = body {
        req.header("content-type", "application/json")
            .body(payload.to_string())
    } else {
        req
    };
    let reply = req.send().await?;
    let status = reply.status().as_u16();
    let text = reply.text().await?;
    assert_eq!(status, expected, "unexpected status {status}: {text}");
    if text.is_empty() {
        return Ok(Value::Null);
    }
    Ok(serde_json::from_str(&text)?)
}

async fn build_v3_harness(
    dir: &Path,
    allow_scripts: Vec<String>,
) -> Result<(Arc<Database>, Arc<CredentialKey>, String, Server, Client), Error> {
    let db = Arc::new(Database::open_local(dir.join("instance.db")).await?);
    let key = Arc::new(CredentialKey::from_hex(&"5a".repeat(32)).unwrap());
    let (_, refresh) = native_providers::router_with_refresh(db.clone(), Some(key.clone()));
    let transport = Transport::new().unwrap();
    let dispatcher = Arc::new(Dispatcher::new_with_script_allowlist(
        db.clone(),
        Some(key.clone()),
        transport,
        allow_scripts,
    ));
    let app = Router::new()
        .nest("/sonarr", v3::router(db.clone(), MediaDomain::Tv))
        .nest("/radarr", v3::router(db.clone(), MediaDomain::Movies))
        .layer(axum::Extension(refresh))
        .layer(axum::Extension(dispatcher));
    let (base, server) = start_server(app).await?;
    Ok((db, key, base, server, http_client()?))
}

#[tokio::test]
async fn sonarr_recyclarr_and_overseerr_write_roundtrips() -> Result<(), Error> {
    exercise_recyclarr_and_overseerr(true).await
}

#[tokio::test]
async fn radarr_recyclarr_and_overseerr_write_roundtrips() -> Result<(), Error> {
    exercise_recyclarr_and_overseerr(false).await
}

async fn exercise_recyclarr_and_overseerr(tv: bool) -> Result<(), Error> {
    let dir = Sandbox(
        std::env::temp_dir().join(format!("v3-recyclarr-overseerr-{}", uuid::Uuid::new_v4())),
    );
    std::fs::create_dir(&dir.0)?;
    let (db, _key, base, _server, client) = build_v3_harness(&dir.0, Vec::new()).await?;
    let (mount, domain) = if tv {
        ("sonarr", "tv")
    } else {
        ("radarr", "movies")
    };
    let api = format!("{base}/{mount}/api/v3");
    let c = db.connect().await?;
    let root = dir.0.join(domain);
    std::fs::create_dir(&root)?;
    c.execute(
        "INSERT INTO root_folders(id,media_type,path) VALUES(1,?,?)",
        libsql::params![domain, root.to_str().unwrap()],
    )
    .await?;

    // 1. Recyclarr: create two CFs, then POST a sparse QualityProfile omitting
    //    minFormatScore/cutoffFormatScore/minUpgradeFormatScore/formatItems.
    let cf_url = format!("{api}/customformat");
    let cf1 = send_json(
        client.post(&cf_url),
        Some(json!({
            "name": "HDR",
            "includeCustomFormatWhenRenaming": false,
            "specifications": [{
                "name": "HDR",
                "implementation": "ReleaseTitleSpecification",
                "fields": [{"name": "value", "value": "HDR"}]
            }]
        })),
        201,
    )
    .await?;
    let cf2 = send_json(
        client.post(&cf_url),
        Some(json!({
            "name": "LQ",
            "includeCustomFormatWhenRenaming": false,
            "specifications": [{
                "name": "LQ",
                "implementation": "ReleaseTitleSpecification",
                "fields": [{"name": "value", "value": "CAM"}]
            }]
        })),
        201,
    )
    .await?;

    let qp_url = format!("{api}/qualityprofile");
    let schema = send_json(client.get(format!("{qp_url}/schema")), None, 200).await?;
    let mut items = schema["items"].clone();
    let first = items.as_array_mut().unwrap().first_mut().unwrap();
    first["allowed"] = json!(true);
    let cutoff = first["quality"]["id"].clone();
    let mut sparse_qp = json!({
        "name": "Recyclarr Sparse",
        "upgradeAllowed": true,
        "cutoff": cutoff,
        "items": items,
    });
    if !tv {
        sparse_qp["language"] = schema["language"].clone();
    }
    let created_qp = send_json(client.post(&qp_url), Some(sparse_qp), 201).await?;
    assert_eq!(created_qp["minFormatScore"], 0);
    assert_eq!(created_qp["cutoffFormatScore"], 0);
    assert_eq!(created_qp["minUpgradeFormatScore"], 1);
    assert_eq!(created_qp["formatItems"].as_array().unwrap().len(), 2);

    // Recyclarr PUT: supply only cf1 (omitting cf2 -> defaults cf2 to 0, no 409).
    let qp_id = created_qp["id"].as_i64().unwrap();
    let qp_detail = format!("{qp_url}/{qp_id}");
    if !tv {
        c.execute(
            "UPDATE quality_profile_items SET min_size=5,max_size=50,preferred_size=20 WHERE profile_id=?",
            [qp_id],
        )
        .await?;
    }
    let mut partial_put = created_qp.clone();
    partial_put["formatItems"] = json!([{"format": cf1["id"], "score": 250}]);
    let updated_qp = send_json(client.put(&qp_detail), Some(partial_put), 202).await?;
    let scores = updated_qp["formatItems"].as_array().unwrap();
    assert_eq!(
        scores.iter().find(|s| s["format"] == cf1["id"]).unwrap()["score"],
        250
    );
    assert_eq!(
        scores.iter().find(|s| s["format"] == cf2["id"]).unwrap()["score"],
        0
    );
    if !tv {
        let kept = c
            .query(
                "SELECT count(*) FROM quality_profile_items WHERE profile_id=? AND min_size=5 AND max_size=50 AND preferred_size=20",
                [qp_id],
            )
            .await?
            .next()
            .await?
            .unwrap()
            .get::<i64>(0)?;
        assert!(
            kept > 0,
            "Radarr PUT must preserve native per-quality sizes"
        );
    }

    // 2. Overseerr/Jellyseerr: Sonarr v4/v5 echoed SeriesResource fields on
    //    POST /series, PUT /series/{id}, and PUT /series/editor.
    if tv {
        let series_path = root.join("Echo Show");
        std::fs::create_dir(&series_path)?;
        let series_url = format!("{api}/series");
        let created = send_json(
            client.post(&series_url),
            Some(json!({
                "title": "Echo Show",
                "tvdbId": 991001,
                "qualityProfileId": qp_id,
                "path": series_path.to_str().unwrap(),
                "monitored": true,
                "seasonFolder": true,
                "cleanOriginalTitle": "echoshow",
                "folders": [{"path": "/tv/Echo Show"}],
                "language": {"id": 1, "name": "English"},
                "pendingPath": null,
                "translations": [],
                "isExisting": false
            })),
            201,
        )
        .await?;
        let sid = created["id"].as_i64().unwrap();
        let mut put_body = created.clone();
        put_body["monitored"] = json!(false);
        put_body["cleanOriginalTitle"] = json!("echoshow");
        put_body["folders"] = json!([]);
        put_body["language"] = json!({"id": 1, "name": "English"});
        put_body["pendingPath"] = Value::Null;
        put_body["translations"] = json!([]);
        put_body["isExisting"] = json!(true);
        let edited = send_json(
            client.put(format!("{series_url}/{sid}")),
            Some(put_body),
            202,
        )
        .await?;
        assert_eq!(edited["monitored"], false);

        let editor = send_json(
            client.put(format!("{series_url}/editor")),
            Some(json!({
                "seriesIds": [sid],
                "monitored": true,
                "cleanOriginalTitle": "echoshow",
                "folders": [],
                "language": {"id": 1, "name": "English"},
                "pendingPath": null,
                "translations": [],
                "isExisting": true
            })),
            202,
        )
        .await?;
        assert_eq!(editor[0]["monitored"], true);
    }

    // 3. ImportList upstream UI fields, non-secret edits without 409, and Sonarr tagExisting.
    let tag_a = send_json(
        client.post(format!("{api}/tag")),
        Some(json!({"label": "list-tag"})),
        201,
    )
    .await?["id"]
        .as_i64()
        .unwrap();
    let list_url = format!("{api}/importlist");
    let schema = send_json(client.get(format!("{list_url}/schema")), None, 200).await?;
    let impl_name = if tv {
        "TmdbAccountImport"
    } else {
        "TMDbUserImport"
    };
    let mut draft = schema
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["implementation"] == impl_name)
        .unwrap()
        .clone();
    draft["name"] = json!("Roundtrip List");
    draft["tags"] = json!([tag_a]);
    draft["qualityProfileId"] = json!(qp_id);
    draft["rootFolderPath"] = json!(root.to_str().unwrap());
    draft["infoLink"] = json!("https://wiki.servarr.com/list");
    draft["link"] = json!("https://wiki.servarr.com/list");
    draft["message"] = json!({"message": "hint", "type": "info"});
    draft["presets"] = json!([]);
    draft["testCommand"] = Value::Null;
    draft["listOrder"] = json!(0);
    if tv {
        draft["language"] = json!({"id": 1, "name": "English"});
        draft["tagExisting"] = json!("add");
    }
    let token_key = if tv { "authToken" } else { "accessToken" };
    let list_type_key = if tv { "accountListType" } else { "listType" };
    for field in draft["fields"].as_array_mut().unwrap() {
        match field["name"].as_str().unwrap() {
            "accountId" => field["value"] = json!("acct-123"),
            k if k == token_key => field["value"] = json!("secret-token-sentinel"),
            k if k == list_type_key => field["value"] = json!(if tv { 3 } else { 1 }),
            _ => {}
        }
    }
    let created_list = send_json(client.post(&list_url), Some(draft), 201).await?;
    let lid = created_list["id"].as_i64().unwrap();
    if tv {
        assert_eq!(created_list["tagExisting"], "add");
    }

    // Non-secret field edit (changing accountListType/listType + limit, keeping secret masked)
    // succeeds with 202 (no 409), while changing credential-bound accountId still returns 409.
    let mut non_secret_edit = created_list.clone();
    non_secret_edit["infoLink"] = json!("https://wiki.servarr.com/list");
    non_secret_edit["listOrder"] = json!(1);
    for field in non_secret_edit["fields"].as_array_mut().unwrap() {
        match field["name"].as_str().unwrap() {
            k if k == list_type_key => field["value"] = json!(if tv { 0 } else { 4 }),
            "limit" => field["value"] = json!(25),
            k if k == token_key => field["value"] = json!("********"),
            _ => {}
        }
    }
    if tv {
        non_secret_edit["tagExisting"] = json!("sync");
    }
    let edited_list = send_json(
        client.put(format!("{list_url}/{lid}")),
        Some(non_secret_edit),
        202,
    )
    .await?;
    if tv {
        assert_eq!(edited_list["tagExisting"], "sync");
        // Bulk edit tagExisting on Sonarr.
        let bulk = send_json(
            client.put(format!("{list_url}/bulk")),
            Some(json!({"ids": [lid], "tagExisting": "add"})),
            202,
        )
        .await?;
        assert_eq!(bulk[0]["tagExisting"], "add");
    } else {
        // Radarr rejects TV-only language and tagExisting fields.
        let mut bad_lang = edited_list.clone();
        bad_lang["language"] = json!({"id": 1});
        send_json(client.put(format!("{list_url}/{lid}")), Some(bad_lang), 400).await?;
    }

    // Credential-bound field change without re-entering secret still returns 409.
    let mut redirect_account = edited_list.clone();
    for field in redirect_account["fields"].as_array_mut().unwrap() {
        if field["name"] == "accountId" {
            field["value"] = json!("other-account-999");
        }
    }
    send_json(
        client.put(format!("{list_url}/{lid}")),
        Some(redirect_account),
        409,
    )
    .await?;
    Ok(())
}

#[tokio::test]
async fn sonarr_notifiarr_provider_roundtrips() -> Result<(), Error> {
    exercise_notifiarr_providers(true).await
}

#[tokio::test]
async fn radarr_notifiarr_provider_roundtrips() -> Result<(), Error> {
    exercise_notifiarr_providers(false).await
}

async fn exercise_notifiarr_providers(tv: bool) -> Result<(), Error> {
    let dir = Sandbox(std::env::temp_dir().join(format!("v3-notifiarr-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir(&dir.0)?;
    let script = dir.0.join("notify.sh");
    std::fs::write(&script, "#!/bin/sh\nexit 0\n")?;
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700))?;
    let disallowed = dir.0.join("other.sh");
    std::fs::write(&disallowed, "#!/bin/sh\nexit 0\n")?;
    std::fs::set_permissions(&disallowed, std::fs::Permissions::from_mode(0o700))?;

    let hits = Arc::new(AtomicUsize::new(0));
    let hits_clone = hits.clone();
    let (sink, _sink_server) = start_server(Router::new().fallback(any(move || {
        let hits = hits_clone.clone();
        async move {
            hits.fetch_add(1, Ordering::SeqCst);
            StatusCode::OK
        }
    })))
    .await?;

    let (db, key, base, _server, client) =
        build_v3_harness(&dir.0, vec![script.to_str().unwrap().to_owned()]).await?;
    let (mount, other_mount) = if tv {
        ("sonarr", "radarr")
    } else {
        ("radarr", "sonarr")
    };
    let api = format!("{base}/{mount}/api/v3");
    let other_api = format!("{base}/{other_mount}/api/v3");

    // 1. Metadata accepts upstream UI/read-only fields.
    let meta_url = format!("{api}/metadata");
    let mut meta = send_json(client.get(&meta_url), None, 200).await?[0].clone();
    meta["enable"] = json!(true);
    meta["infoLink"] = json!("https://wiki.servarr.com/metadata");
    meta["link"] = json!("https://wiki.servarr.com/metadata");
    meta["message"] = json!({"message": "info", "type": "info"});
    meta["presets"] = json!([]);
    meta["testCommand"] = Value::Null;
    let saved_meta = send_json(
        client.put(format!("{meta_url}/{}", meta["id"])),
        Some(meta),
        202,
    )
    .await?;
    assert_eq!(saved_meta["enable"], true);

    // 2. Notification non-secret edits without 409 + upstream UI fields + Kodi cleanLibrary: true.
    let ntf_url = format!("{api}/notification");
    let mut kodi = json!({
        "name": "Kodi Room",
        "implementation": "Xbmc",
        "onGrab": true,
        "infoLink": "https://wiki.servarr.com/kodi",
        "link": "https://wiki.servarr.com/kodi",
        "message": {"message": "kodi", "type": "info"},
        "presets": [],
        "testCommand": null,
        "fields": [
            {"name": "url", "value": sink},
            {"name": "cleanLibrary", "value": true},
            {"name": "username", "value": "kodi-user"},
            {"name": "password", "value": "kodi-secret"}
        ]
    });
    let saved_kodi = send_json(client.post(&ntf_url), Some(kodi.clone()), 201).await?;
    let kodi_id = saved_kodi["id"].as_i64().unwrap();
    kodi["id"] = json!(kodi_id);
    kodi["fields"] = json!([
        {"name": "cleanLibrary", "value": true},
        {"name": "updateLibrary", "value": true},
        {"name": "username", "value": "kodi-user-2"},
        {"name": "password", "value": "********"}
    ]);
    let edited_kodi =
        send_json(client.put(format!("{ntf_url}/{kodi_id}")), Some(kodi), 202).await?;
    assert_eq!(
        edited_kodi["fields"]
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["name"] == "cleanLibrary")
            .unwrap()["value"],
        true
    );
    // Changing bound url without re-supplying password still returns 409.
    let mut bad_redirect = edited_kodi.clone();
    bad_redirect["fields"]
        .as_array_mut()
        .unwrap()
        .push(json!({"name": "url", "value": "http://127.0.0.1:1/other"}));
    send_json(
        client.put(format!("{ntf_url}/{kodi_id}")),
        Some(bad_redirect),
        409,
    )
    .await?;

    // 3. Shared multi-domain notification: single-domain scope edit succeeds and
    //    leaves the sibling domain's scope untouched.
    let ntf_store = notifications::store::Store {
        db: db.clone(),
        key: Some(key.clone()),
    };
    let shared_input: notifications::model::NotificationInput = serde_json::from_value(json!({
        "name": "Shared Webhook",
        "implementation": "webhook",
        "enabled": true,
        "settings": {"url": sink, "method": "POST"},
        "secrets": {},
        "tv": {"tag_ids": [], "triggers": {"on_grab": true}},
        "movies": {"tag_ids": [], "triggers": {"on_grab": true}}
    }))?;
    let shared = ntf_store.create(&shared_input).await.unwrap();
    let list_own = send_json(client.get(&ntf_url), None, 200).await?;
    let shared_own = list_own
        .as_array()
        .unwrap()
        .iter()
        .find(|n| n["name"] == "Shared Webhook")
        .unwrap()
        .clone();
    let mut scope_edit = shared_own.clone();
    scope_edit["onDownload"] = json!(true);
    let updated_shared = send_json(
        client.put(format!("{ntf_url}/{}", shared_own["id"])),
        Some(scope_edit),
        202,
    )
    .await?;
    assert_eq!(updated_shared["onDownload"], true);
    let other_list = send_json(client.get(format!("{other_api}/notification")), None, 200).await?;
    let shared_other = other_list
        .as_array()
        .unwrap()
        .iter()
        .find(|n| n["name"] == "Shared Webhook")
        .unwrap();
    assert_eq!(
        shared_other["onDownload"], false,
        "sibling scope must stay untouched"
    );
    let stored_shared = ntf_store.get(&shared.id.to_string()).await.unwrap();
    assert!(stored_shared.tv.is_some() && stored_shared.movies.is_some());

    // Disabled shared notification with active sibling triggers cannot be re-enabled from one mount (409).
    let disabled_shared_input: notifications::model::NotificationInput =
        serde_json::from_value(json!({
            "name": "Disabled Shared Webhook",
            "implementation": "webhook",
            "enabled": false,
            "settings": {"url": sink, "method": "POST"},
            "secrets": {},
            "tv": {"tag_ids": [], "triggers": {"on_grab": true}},
            "movies": {"tag_ids": [], "triggers": {"on_grab": true}}
        }))?;
    ntf_store.create(&disabled_shared_input).await.unwrap();
    let list_own = send_json(client.get(&ntf_url), None, 200).await?;
    let mut disabled_own = list_own
        .as_array()
        .unwrap()
        .iter()
        .find(|n| n["name"] == "Disabled Shared Webhook")
        .unwrap()
        .clone();
    disabled_own["onDownload"] = json!(true);
    send_json(
        client.put(format!("{ntf_url}/{}", disabled_own["id"])),
        Some(disabled_own),
        409,
    )
    .await?;

    // Shared OAuth notification rejects scoped startOAuth with 409 (cannot rotate shared grant).
    let shared_trakt_input: notifications::model::NotificationInput =
        serde_json::from_value(json!({
            "name": "Shared Trakt",
            "implementation": "trakt",
            "enabled": true,
            "settings": {},
            "secrets": {"client_id": "trakt-id"},
            "tv": {"tag_ids": [], "triggers": {"on_import": true}},
            "movies": {"tag_ids": [], "triggers": {"on_import": true}}
        }))?;
    ntf_store.create(&shared_trakt_input).await.unwrap();
    let list_own = send_json(client.get(&ntf_url), None, 200).await?;
    let shared_trakt = list_own
        .as_array()
        .unwrap()
        .iter()
        .find(|n| n["name"] == "Shared Trakt")
        .unwrap();
    // Starting and polling both mutate the notification-wide grant.
    for action in ["startOAuth", "getOAuthToken", "checkOAuth"] {
        send_json(
            client.post(format!("{ntf_url}/action/{action}")),
            Some(json!({"id": shared_trakt["id"], "implementation": "Trakt", "fields": []})),
            409,
        )
        .await?;
    }

    // 4. Allowlisted CustomScript succeeds via V3; non-allowlisted path returns 400.
    let bad_script = json!({
        "name": "Blocked Script",
        "implementation": "CustomScript",
        "onGrab": true,
        "fields": [{"name": "path", "value": disallowed.to_str().unwrap()}]
    });
    send_json(client.post(&ntf_url), Some(bad_script), 400).await?;
    let ok_script = json!({
        "name": "Allowed Script",
        "implementation": "CustomScript",
        "onGrab": true,
        "fields": [
            {"name": "path", "value": script.to_str().unwrap()},
            {"name": "arguments", "value": "--flag"}
        ]
    });
    let saved_script = send_json(client.post(&ntf_url), Some(ok_script), 201).await?;
    let sid = saved_script["id"].as_i64().unwrap();
    let mut edited_script = saved_script.clone();
    edited_script["onDownload"] = json!(true);
    send_json(
        client.put(format!("{ntf_url}/{sid}")),
        Some(edited_script),
        202,
    )
    .await?;
    send_json(
        client.post(format!("{ntf_url}/test")),
        Some(saved_script),
        if tv { 200 } else { 204 },
    )
    .await?;

    // 5. Expanded notification/action and importlist/action endpoints.
    let empty_pushcut = send_json(
        client.post(format!("{ntf_url}/action/getNotifications")),
        Some(json!({"implementation": "Pushcut", "fields": []})),
        200,
    )
    .await?;
    assert_eq!(empty_pushcut, json!({"options": []}));
    // OAuth action requires a saved notification/importlist id (400 on id=0, never 404).
    send_json(
        client.post(format!("{ntf_url}/action/startOAuth")),
        Some(json!({"implementation": "PlexServer", "fields": []})),
        400,
    )
    .await?;
    let tmdb_impl = if tv {
        "TmdbAccountImport"
    } else {
        "TMDbUserImport"
    };
    let empty_lists = send_json(
        client.post(format!("{api}/importlist/action/getLists")),
        Some(json!({"implementation": tmdb_impl, "fields": []})),
        200,
    )
    .await?;
    assert_eq!(empty_lists, json!({"options": []}));
    send_json(
        client.post(format!("{api}/importlist/action/startOAuth")),
        Some(json!({"implementation": "PlexImport", "fields": []})),
        400,
    )
    .await?;
    Ok(())
}
