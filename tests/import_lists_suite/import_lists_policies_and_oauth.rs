//! Regression coverage for issue #899 (import lists):
//! - SonarrImport `LanguageProfileIds` native filtering & V3 roundtrip + `getLanguageProfiles`
//! - V3 `cleanLibraryLevel` / `listSyncLevel` safe consent-model alignment (TV & Movie)
//! - OAuth setup guidance in `/api/v1/importlist/schema` and process env-var defaults for
//!   TMDb, Trakt, Simkl, and MyAnimeList (TV & Movie)
use super::import_lists_support;
use axum::Router;
use hrrdarr::{api::MediaDomain, notifications::dispatcher::Dispatcher, providers, v3};
use import_lists_support::Harness;
use serde_json::{Value, json};
use std::{process::Command, sync::Arc, time::Duration};

const OAUTH_ENV_VARS: [&str; 6] = [
    "HRRDARR_TMDB_ACCESS_TOKEN",
    "HRRDARR_TRAKT_CLIENT_ID",
    "HRRDARR_TRAKT_CLIENT_SECRET",
    "HRRDARR_SIMKL_CLIENT_ID",
    "HRRDARR_MAL_CLIENT_ID",
    "HRRDARR_MAL_CLIENT_SECRET",
];

async fn v3_call(base: &str, method: &str, path: &str, body: Value) -> (u16, Value) {
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(15))
        .build()
        .unwrap();
    let mut req = client.request(method.parse().unwrap(), format!("{base}{path}"));
    if !body.is_null() {
        req = req
            .header("content-type", "application/json")
            .body(body.to_string());
    }
    let resp = req.send().await.unwrap();
    let status = resp.status().as_u16();
    let text = resp.text().await.unwrap();
    (status, serde_json::from_str(&text).unwrap_or(Value::Null))
}

async fn mount_v3(h: &Harness) -> (String, tokio::task::JoinHandle<()>) {
    let key = Arc::new(providers::CredentialKey::from_hex(import_lists_support::KEY_HEX).unwrap());
    let (_, refresh) = providers::router_with_refresh(h.db.clone(), Some(key.clone()));
    let dispatcher = Arc::new(Dispatcher::new(
        h.db.clone(),
        Some(key),
        hrrdarr::notifications::transport::Transport::new().unwrap(),
    ));
    let app = Router::new()
        .nest("/sonarr", v3::router(h.db.clone(), MediaDomain::Tv))
        .nest("/radarr", v3::router(h.db.clone(), MediaDomain::Movies))
        .layer(axum::Extension(refresh))
        .layer(axum::Extension(dispatcher));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let handle = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (base, handle)
}

#[tokio::test]
async fn sonarr_language_profile_ids_filters_natively_and_roundtrips_v3() {
    let h = Harness::new().await;
    let (v3_base, v3_server) = mount_v3(&h).await;

    h.feed.json(
        "/peer/api/v3/series",
        json!([
            {"tvdbId": 101, "title": "English Show", "year": 2021, "qualityProfileId": 1, "languageProfileId": 1, "tags": [5], "rootFolderPath": "/tv"},
            {"tvdbId": 102, "title": "French Show", "year": 2022, "qualityProfileId": 1, "languageProfileId": 2, "tags": [5], "rootFolderPath": "/tv"},
            {"tvdbId": 103, "title": "No Lang Show", "year": 2023, "qualityProfileId": 1, "languageProfileId": 0, "tags": [5], "rootFolderPath": "/tv"},
            {"tvdbId": 104, "title": "Japanese Show", "year": 2024, "qualityProfileId": 1, "languageProfileId": 3, "tags": [5], "rootFolderPath": "/tv"}
        ]),
    );
    h.feed.json(
        "/peer/api/v3/languageprofile",
        json!([
            {"id": 3, "name": "Japanese"},
            {"id": 1, "name": "English"},
            {"id": 2, "name": "French"}
        ]),
    );

    // 1. Native Sonarr list filters on language_profile_ids ("1, 3").
    let mut input = h.input(
        "Sonarr Lang Filter",
        "sonarr",
        "tv",
        json!({
            "url": format!("{}/peer", h.feed_base),
            "language_profile_ids": "1, 3"
        }),
    );
    input["enable_automatic_add"] = json!(false);
    input["secrets"] = json!({"api_key": "peer-secret-key"});
    let id = h.create(input).await;
    let run = h.sync(&id).await;
    assert_eq!(run["status"], "succeeded", "{run}");
    let titles: Vec<String> = h
        .items(&id, "pending")
        .await
        .iter()
        .map(|row| row["title"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(titles, vec!["English Show", "Japanese Show"]);

    // Invalid language_profile_ids on Sonarr and unknown setting on Radarr both return 400.
    for (imp, media, value) in [
        ("sonarr", "tv", "not-a-number"),
        ("sonarr", "tv", "0"),
        ("radarr", "movies", "1"),
    ] {
        let mut bad = h.input(
            &format!("Bad {imp} {value}"),
            imp,
            media,
            json!({
                "url": format!("{}/peer", h.feed_base),
                "language_profile_ids": value
            }),
        );
        bad["enable_automatic_add"] = json!(false);
        bad["secrets"] = json!({"api_key": "peer-secret-key"});
        let (code, err) = h.call("POST", "/api/v1/importlist", bad).await;
        assert_eq!(code, 400, "{imp} {value}: {err}");
    }

    // 2. V3 schema advertises languageProfileIds and getLanguageProfiles action (TV only).
    let (code, schemas) = v3_call(
        &v3_base,
        "GET",
        "/sonarr/api/v3/importlist/schema",
        Value::Null,
    )
    .await;
    assert_eq!(code, 200);
    let sonarr_schema = schemas
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["implementation"] == "SonarrImport")
        .unwrap();
    let lang_field = sonarr_schema["fields"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["name"] == "languageProfileIds")
        .expect("languageProfileIds field");
    assert_eq!(
        lang_field["selectOptionsProviderAction"],
        "getLanguageProfiles"
    );

    let peer_payload = json!({
        "name": "V3 Sonarr Lang",
        "implementation": "SonarrImport",
        "enableAutomaticAdd": false,
        "searchForMissingEpisodes": false,
        "shouldMonitor": "all",
        "monitorNewItems": "all",
        "seriesType": "standard",
        "seasonFolder": true,
        "qualityProfileId": h.tv_profile,
        "rootFolderPath": h.dir.join("tv").to_str().unwrap(),
        "tags": [],
        "fields": [
            {"name": "baseUrl", "value": format!("{}/peer", h.feed_base)},
            {"name": "apiKey", "value": "peer-secret-key"},
            {"name": "syncSeasonMonitoring", "value": false},
            {"name": "languageProfileIds", "value": [2, 3]}
        ]
    });
    let (code, choices) = v3_call(
        &v3_base,
        "POST",
        "/sonarr/api/v3/importlist/action/getLanguageProfiles",
        peer_payload.clone(),
    )
    .await;
    assert_eq!(code, 200, "{choices}");
    assert_eq!(
        choices["options"],
        json!([
            {"name": "English", "value": 1},
            {"name": "French", "value": 2},
            {"name": "Japanese", "value": 3}
        ])
    );

    // Radarr refuses getLanguageProfiles.
    let (code, _) = v3_call(
        &v3_base,
        "POST",
        "/radarr/api/v3/importlist/action/getLanguageProfiles",
        json!({
            "name": "Radarr Peer",
            "implementation": "RadarrImport",
            "fields": [
                {"name": "baseUrl", "value": format!("{}/peer", h.feed_base)},
                {"name": "apiKey", "value": "peer-secret-key"}
            ]
        }),
    )
    .await;
    assert_eq!(code, 400);

    // Create + edit languageProfileIds through V3 without triggering credential-bound 409.
    let (code, mut saved) =
        v3_call(&v3_base, "POST", "/sonarr/api/v3/importlist", peer_payload).await;
    assert_eq!(code, 201, "{saved}");
    let lp_val = saved["fields"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["name"] == "languageProfileIds")
        .unwrap()["value"]
        .clone();
    assert_eq!(lp_val, json!([2, 3]));
    for f in saved["fields"].as_array_mut().unwrap() {
        if f["name"] == "languageProfileIds" {
            f["value"] = json!([1]);
        }
    }
    let detail = format!("/sonarr/api/v3/importlist/{}", saved["id"]);
    let (code, edited) = v3_call(&v3_base, "PUT", &detail, saved).await;
    assert_eq!(code, 202, "{edited}");
    let edited_val = edited["fields"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["name"] == "languageProfileIds")
        .unwrap()["value"]
        .clone();
    assert_eq!(edited_val, json!([1]));

    // 3. hrrdarr's own /sonarr/api/v3/series projection emits compatibility languageProfileId: 1
    //    matching /sonarr/api/v3/languageprofile so SonarrImport peer syncs retain hrrdarr series.
    let conn = h.db.connect().await.unwrap();
    conn.execute(
        "INSERT INTO series(tvdb_id,title,year,path) VALUES(55501,'Self Peer Show',2024,?)",
        libsql::params![h.dir.join("tv").join("Self Peer Show").to_str().unwrap()],
    )
    .await
    .unwrap();
    let (code, self_series) = v3_call(&v3_base, "GET", "/sonarr/api/v3/series", Value::Null).await;
    assert_eq!(code, 200, "{self_series}");
    assert_eq!(self_series[0]["languageProfileId"], 1, "{self_series}");
    // Remove the local row so syncing the captured peer payload lands as pending on this host.
    conn.execute("DELETE FROM series WHERE tvdb_id=55501", ())
        .await
        .unwrap();
    h.feed.json("/self-peer/api/v3/series", self_series);
    let mut self_peer_input = h.input(
        "Self Peer Filter",
        "sonarr",
        "tv",
        json!({"url": format!("{}/self-peer", h.feed_base), "language_profile_ids": "1"}),
    );
    self_peer_input["enable_automatic_add"] = json!(false);
    self_peer_input["secrets"] = json!({"api_key": "peer-secret-key"});
    let self_id = h.create(self_peer_input).await;
    let self_run = h.sync(&self_id).await;
    assert_eq!(self_run["status"], "succeeded", "{self_run}");
    let self_titles: Vec<String> = h
        .items(&self_id, "pending")
        .await
        .iter()
        .map(|row| row["title"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(self_titles, vec!["Self Peer Show"]);

    v3_server.abort();
}

#[tokio::test]
async fn v3_clean_library_and_list_sync_levels_align_safely_with_consent_model() {
    let h = Harness::new().await;
    let (v3_base, v3_server) = mount_v3(&h).await;
    let conn = h.db.connect().await.unwrap();

    for (mount, media, root_sub, profile_id) in [
        ("sonarr", "tv", "tv", h.tv_profile),
        ("radarr", "movies", "movies", h.movie_profile),
    ] {
        let cfg = format!("/{mount}/api/v3/config/importlist/1");
        // cleanLibraryLevel alias accepts safe levels without creating native cleanup grants.
        let (code, body) = v3_call(
            &v3_base,
            "PUT",
            &cfg,
            json!({"cleanLibraryLevel": "logOnly"}),
        )
        .await;
        assert_eq!(code, 200, "{mount}: {body}");
        assert_eq!(body["listSyncLevel"], "logOnly", "{mount}");
        assert_eq!(
            h.count(&format!(
                "SELECT count(*) FROM list_cleanup_policies WHERE media_type='{media}'"
            ))
            .await,
            0
        );

        // Mismatched listSyncLevel + cleanLibraryLevel rejected with 400.
        let (code, _) = v3_call(
            &v3_base,
            "PUT",
            &cfg,
            json!({"listSyncLevel": "logOnly", "cleanLibraryLevel": "disabled"}),
        )
        .await;
        assert_eq!(code, 400, "{mount}");

        // Destructive levels via cleanLibraryLevel return 400 explaining consent.
        for destructive in [
            "keepAndUnmonitor",
            "keepAndTag",
            "removeAndKeep",
            "removeAndDelete",
        ] {
            let (code, err) = v3_call(
                &v3_base,
                "PUT",
                &cfg,
                json!({"cleanLibraryLevel": destructive}),
            )
            .await;
            assert_eq!(code, 400, "{mount} {destructive}: {err}");
            assert!(
                err.to_string().contains("consent"),
                "{mount} {destructive} should mention native consent: {err}"
            );
        }

        // Per-list V3 create accepts cleanLibraryLevel="disabled" and rejects non-disabled levels.
        let root_path = h.dir.join(root_sub).to_str().unwrap().to_owned();
        let mut create_body = if media == "tv" {
            json!({
                "name": format!("Consent {mount}"),
                "implementation": "CustomImport",
                "enableAutomaticAdd": false,
                "searchForMissingEpisodes": false,
                "shouldMonitor": "all",
                "monitorNewItems": "all",
                "seriesType": "standard",
                "seasonFolder": true,
                "qualityProfileId": profile_id,
                "rootFolderPath": root_path,
                "cleanLibraryLevel": "disabled",
                "listSyncLevel": "disabled",
                "tags": [],
                "fields": [{"name": "baseUrl", "value": format!("{}/custom.json", h.feed_base)}]
            })
        } else {
            json!({
                "name": format!("Consent {mount}"),
                "implementation": "RadarrListImport",
                "enabled": true,
                "enableAuto": false,
                "searchOnAdd": false,
                "monitor": "movieOnly",
                "minimumAvailability": "released",
                "qualityProfileId": profile_id,
                "rootFolderPath": root_path,
                "cleanLibraryLevel": "disabled",
                "listSyncLevel": "disabled",
                "tags": [],
                "fields": [{"name": "url", "value": format!("{}/custom.json", h.feed_base)}]
            })
        };
        let (code, created) = v3_call(
            &v3_base,
            "POST",
            &format!("/{mount}/api/v3/importlist"),
            create_body.clone(),
        )
        .await;
        assert_eq!(code, 201, "{mount}: {created}");

        for rejected in ["logOnly", "removeAndDelete", "keepAndUnmonitor"] {
            create_body["name"] = json!(format!("Rejected {mount} {rejected}"));
            create_body["cleanLibraryLevel"] = json!(rejected);
            let (code, err) = v3_call(
                &v3_base,
                "POST",
                &format!("/{mount}/api/v3/importlist"),
                create_body.clone(),
            )
            .await;
            assert_eq!(code, 400, "{mount} {rejected}: {err}");
            assert!(
                err.to_string().contains("consent"),
                "{mount} {rejected}: {err}"
            );
        }

        // Active native cleanup grant blocks V3 cleanLibraryLevel edits with 409.
        let list_id: String = conn
            .query(
                "SELECT id FROM import_lists WHERE media_type=? LIMIT 1",
                [media],
            )
            .await
            .unwrap()
            .next()
            .await
            .unwrap()
            .unwrap()
            .get(0)
            .unwrap();
        conn.execute(
            "INSERT INTO list_cleanup_policies(list_id,media_type,revision,grant_id,mode,scope) VALUES(?,?,1,?,'log','attributed')",
            libsql::params![list_id, media, uuid::Uuid::new_v4().to_string()],
        )
        .await
        .unwrap();
        let (code, _) = v3_call(
            &v3_base,
            "PUT",
            &cfg,
            json!({"cleanLibraryLevel": "disabled"}),
        )
        .await;
        assert_eq!(
            code, 409,
            "{mount}: active native grant must refuse V3 write"
        );
    }

    v3_server.abort();
}

#[test]
fn oauth_setup_guides_and_env_credential_fallbacks_work_in_both_domains() {
    let exe = std::env::current_exe().unwrap();

    // Child 1: all OAuth env defaults removed (isolated process so parallel tests never observe mutations).
    let mut unset_cmd = Command::new(&exe);
    unset_cmd.args([
        "--exact",
        "import_lists_policies_and_oauth::oauth_env_unset_child",
        "--ignored",
        "--nocapture",
    ]);
    for var in OAUTH_ENV_VARS {
        unset_cmd.env_remove(var);
    }
    let unset_out = unset_cmd.output().unwrap();
    assert!(
        unset_out.status.success(),
        "unset child failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&unset_out.stdout),
        String::from_utf8_lossy(&unset_out.stderr),
    );

    // Child 2: all OAuth env defaults set via Child Command::env.
    let mut set_cmd = Command::new(&exe);
    set_cmd.args([
        "--exact",
        "import_lists_policies_and_oauth::oauth_env_set_child",
        "--ignored",
        "--nocapture",
    ]);
    for (k, v) in [
        ("HRRDARR_TMDB_ACCESS_TOKEN", "ENV_TMDB_TOKEN_991"),
        ("HRRDARR_TRAKT_CLIENT_ID", "ENV_TRAKT_CLIENT_991"),
        ("HRRDARR_TRAKT_CLIENT_SECRET", "ENV_TRAKT_SECRET_991"),
        ("HRRDARR_SIMKL_CLIENT_ID", "ENV_SIMKL_CLIENT_991"),
        ("HRRDARR_MAL_CLIENT_ID", "ENV_MAL_CLIENT_991"),
        ("HRRDARR_MAL_CLIENT_SECRET", "ENV_MAL_SECRET_991"),
    ] {
        set_cmd.env(k, v);
    }
    let set_out = set_cmd.output().unwrap();
    assert!(
        set_out.status.success(),
        "set child failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&set_out.stdout),
        String::from_utf8_lossy(&set_out.stderr),
    );
}

#[tokio::test]
#[ignore]
async fn oauth_env_unset_child() {
    let h = Harness::new().await;
    // 1. Schema advertises oauth_setup guides with env_configured=false before env vars are set.
    let (code, schema) = h
        .call("GET", "/api/v1/importlist/schema", Value::Null)
        .await;
    assert_eq!(code, 200);
    let items = schema["items"].as_array().unwrap();
    for (imp, provider) in [
        ("tmdb", "tmdb"),
        ("tmdb_tv_list", "tmdb"),
        ("tmdb_tv_account", "tmdb"),
        ("tmdb_movie_user", "tmdb"),
        ("trakt", "trakt"),
        ("simkl", "simkl"),
        ("mal", "mal"),
    ] {
        let entry = items.iter().find(|i| i["implementation"] == imp).unwrap();
        assert_eq!(entry["oauth_setup"]["provider"], provider, "{imp}");
        assert_eq!(entry["oauth_setup"]["env_configured"], false, "{imp}");
        assert!(
            !entry["oauth_setup"]["env_vars"]
                .as_array()
                .unwrap()
                .is_empty()
        );
    }
    let custom = items
        .iter()
        .find(|i| i["implementation"] == "custom")
        .unwrap();
    assert!(custom.get("oauth_setup").is_none());
}

#[tokio::test]
#[ignore]
async fn oauth_env_set_child() {
    let h = Harness::new().await;
    // 2. With process env defaults configured, schema flips env_configured=true and lists work
    //    without per-list app secrets while storing zero env secrets in DB.
    let (_, schema_env) = h
        .call("GET", "/api/v1/importlist/schema", Value::Null)
        .await;
    for imp in ["tmdb", "trakt", "simkl", "mal"] {
        let entry = schema_env["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["implementation"] == imp)
            .unwrap();
        assert_eq!(entry["oauth_setup"]["env_configured"], true, "{imp}");
        assert!(!entry.to_string().contains("ENV_"));
    }

    // Seed fake endpoints for TMDb (Movie & TV), Trakt (TV & Movie), Simkl (TV & Movie), MAL (TV).
    h.feed.json(
        "/3/movie/popular?page=1",
        json!({"page": 1, "total_pages": 1, "results": [{"id": 500, "title": "Env Movie", "release_date": "2024-01-01"}]}),
    );
    h.feed.json(
        "/4/list/77?page=1",
        json!({"id": 77, "page": 1, "total_pages": 1, "results": [{"id": 600, "media_type": "tv", "name": "Env TV", "first_air_date": "2024-01-01"}]}),
    );
    h.feed.json(
        "/4/auth/request_token",
        json!({"success": true, "request_token": "req-tok-123"}),
    );
    h.feed.json(
        "/shows/popular?page=1&limit=100",
        json!([{"title": "Trakt Show", "year": 2023, "ids": {"tvdb": 700}}]),
    );
    h.feed.json(
        "/movies/popular?page=1&limit=100",
        json!([{"title": "Trakt Movie", "year": 2023, "ids": {"tmdb": 701}}]),
    );
    h.feed.json(
        "/sync/all-items/shows/plantowatch",
        json!({"shows": [{"show": {"title": "Simkl Show", "year": 2022, "ids": {"tvdb": 800}}}]}),
    );
    h.feed.json(
        "/sync/all-items/movies/plantowatch",
        json!({"movies": [{"movie": {"title": "Simkl Movie", "year": 2022, "ids": {"tmdb": 801}}}]}),
    );
    h.feed.json(
        "/v2/users/animefan/animelist?limit=100&offset=0&fields=start_season&status=watching",
        json!({"data": [{"node": {"id": 900, "title": "MAL Anime", "start_season": {"year": 2021}}}]}),
    );

    for (name, imp, media, settings, secrets, expected_header, expected_value) in [
        (
            "TMDb Movie Env",
            "tmdb",
            "movies",
            json!({"list_type": "popular"}),
            json!({}),
            "authorization",
            "Bearer ENV_TMDB_TOKEN_991",
        ),
        (
            "TMDb TV List Env",
            "tmdb_tv_list",
            "tv",
            json!({"list_id": 77}),
            json!({}),
            "authorization",
            "Bearer ENV_TMDB_TOKEN_991",
        ),
        (
            "Trakt TV Env",
            "trakt",
            "tv",
            json!({"list_type": "popular"}),
            json!({}),
            "trakt-api-key",
            "ENV_TRAKT_CLIENT_991",
        ),
        (
            "Trakt Movie Env",
            "trakt",
            "movies",
            json!({"list_type": "popular"}),
            json!({}),
            "trakt-api-key",
            "ENV_TRAKT_CLIENT_991",
        ),
        (
            "Simkl TV Env",
            "simkl",
            "tv",
            json!({"list_status": "plantowatch"}),
            json!({"access_token": "user-simkl-tok"}),
            "simkl-api-key",
            "ENV_SIMKL_CLIENT_991",
        ),
        (
            "Simkl Movie Env",
            "simkl",
            "movies",
            json!({"list_status": "plantowatch"}),
            json!({"access_token": "user-simkl-tok"}),
            "simkl-api-key",
            "ENV_SIMKL_CLIENT_991",
        ),
        (
            "MAL TV Env",
            "mal",
            "tv",
            json!({"username": "animefan", "status": "watching"}),
            json!({}),
            "x-mal-client-id",
            "ENV_MAL_CLIENT_991",
        ),
    ] {
        h.feed.clear();
        let expected_secret_names: Vec<String> = secrets
            .as_object()
            .unwrap()
            .keys()
            .cloned()
            .collect();
        let mut input = h.input(name, imp, media, settings);
        input["enable_automatic_add"] = json!(false);
        input["secrets"] = secrets;
        let (code, created) = h.call("POST", "/api/v1/importlist", input).await;
        assert_eq!(code, 201, "{name}: {created}");
        assert!(!created.to_string().contains("ENV_"));
        let id = created["id"].as_str().unwrap();
        let (code, tested) = h
            .call(
                "POST",
                &format!("/api/v1/importlist/{id}/test"),
                Value::Null,
            )
            .await;
        assert_eq!(code, 200, "{name}: {tested}");
        assert_eq!(tested["ok"], true, "{name}: {tested}");
        assert_eq!(tested["item_count"], 1, "{name}: {tested}");
        // Verify env defaults are never persisted in import_lists.credentials or secret_names.
        let got_secret_names: Vec<String> = created["secret_names"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap().to_owned())
            .collect();
        assert_eq!(
            got_secret_names, expected_secret_names,
            "{name}: secret_names must reflect only explicitly supplied secrets"
        );
        let conn = h.db.connect().await.unwrap();
        let stored_creds: Option<Vec<u8>> = conn
            .query("SELECT credentials FROM import_lists WHERE id=?", [id])
            .await
            .unwrap()
            .next()
            .await
            .unwrap()
            .unwrap()
            .get(0)
            .unwrap();
        if expected_secret_names.is_empty() {
            assert!(
                stored_creds.is_none(),
                "{name}: env-only list must keep import_lists.credentials NULL"
            );
        } else {
            assert!(
                stored_creds.is_some(),
                "{name}: explicitly supplied secret must be stored encrypted"
            );
        }
        let reqs = h.feed.requests();
        assert_eq!(
            reqs.last().unwrap().header(expected_header),
            Some(expected_value),
            "{name} expected env credential header"
        );
    }

    // TMDb v4 approval request accepts empty body when HRRDARR_TMDB_ACCESS_TOKEN is set.
    h.feed.clear();
    let (code, req_tok) = h
        .call("POST", "/api/v1/importlist/tmdb/request", json!({}))
        .await;
    assert_eq!(code, 200, "{req_tok}");
    assert_eq!(req_tok, "req-tok-123");
    assert_eq!(
        h.feed.requests().last().unwrap().header("authorization"),
        Some("Bearer ENV_TMDB_TOKEN_991")
    );

    // Explicit per-list secret overrides process env default.
    h.feed.clear();
    let mut override_draft = h.input(
        "Trakt Override",
        "trakt",
        "tv",
        json!({"list_type": "popular"}),
    );
    override_draft["enable_automatic_add"] = json!(false);
    override_draft["secrets"] = json!({"client_id": "PER_LIST_CLIENT_OVERRIDE"});
    let (code, tested) = h
        .call(
            "POST",
            "/api/v1/importlist/test",
            json!({"draft": override_draft}),
        )
        .await;
    assert_eq!(code, 200, "{tested}");
    assert_eq!(tested["ok"], true, "{tested}");
    assert_eq!(
        h.feed.requests().last().unwrap().header("trakt-api-key"),
        Some("PER_LIST_CLIENT_OVERRIDE")
    );

    // Explicit per-list client_id for App A MUST NOT inherit App B's env client_secret.
    for imp in ["trakt", "mal"] {
        let mut app_a = std::collections::BTreeMap::from([(
            "client_id".to_owned(),
            "APP_A_CLIENT_ID".to_owned(),
        )]);
        hrrdarr::import_lists::oauth_defaults::apply_env_defaults(imp, &mut app_a);
        assert_eq!(
            app_a.get("client_id").map(String::as_str),
            Some("APP_A_CLIENT_ID")
        );
        assert!(
            !app_a.contains_key("client_secret"),
            "{imp} must not mix App A client_id with App B env client_secret"
        );
        let mut env_same = std::collections::BTreeMap::new();
        hrrdarr::import_lists::oauth_defaults::apply_env_defaults(imp, &mut env_same);
        assert!(
            env_same.contains_key("client_secret"),
            "{imp} inherits env client_secret when client_id matches env app"
        );
    }

    // TMDb user account lists MUST NOT fall back to HRRDARR_TMDB_ACCESS_TOKEN for user access_token.
    for (imp, media) in [("tmdb_tv_account", "tv"), ("tmdb_movie_user", "movies")] {
        let mut acct = h.input(
            &format!("NoFallback {imp}"),
            imp,
            media,
            json!({"account_id": "acct123"}),
        );
        acct["enable_automatic_add"] = json!(false);
        acct["secrets"] = json!({});
        let (code, err) = h.call("POST", "/api/v1/importlist", acct).await;
        assert_eq!(
            code, 400,
            "{imp} must still require user access_token: {err}"
        );
    }
}
