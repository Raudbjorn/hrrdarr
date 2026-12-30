use hrrdarr::{
    db::{Database, Error},
    providers,
};
use libsql::params;
use serde_json::{Value, json};
use std::{
    io::{Read, Write},
    net::SocketAddr,
    path::PathBuf,
    sync::Arc,
    time::Duration,
};

struct Sandbox(PathBuf);
impl Sandbox {
    fn new() -> Self {
        let path =
            std::env::temp_dir().join(format!("hrrdarr-provider-api-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&path).unwrap();
        Self(path)
    }
}
impl Drop for Sandbox {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).unwrap();
    }
}
async fn request(addr: SocketAddr, method: &str, path: &str, body: &str) -> (u16, Value) {
    let request = format!(
        "{method} {path} HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    tokio::task::spawn_blocking(move || {
        let mut stream =
            std::net::TcpStream::connect_timeout(&addr, Duration::from_secs(5)).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        stream
            .set_write_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        stream.write_all(request.as_bytes()).unwrap();
        let mut bytes = Vec::new();
        stream
            .take(9 * 1024 * 1024)
            .read_to_end(&mut bytes)
            .unwrap();
        let response = String::from_utf8(bytes).unwrap();
        let (headers, body) = response.split_once("\r\n\r\n").unwrap();
        let status: u16 = headers.split_whitespace().nth(1).unwrap().parse().unwrap();
        (
            status,
            if status == 204 {
                assert!(body.is_empty());
                Value::Null
            } else {
                serde_json::from_str(body).expect("provider response must be JSON")
            },
        )
    })
    .await
    .unwrap()
}
async fn serve(
    db: Arc<Database>,
    key: Option<Arc<providers::CredentialKey>>,
) -> (SocketAddr, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let app = providers::router(db, key);
    (
        address,
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        }),
    )
}
#[tokio::test]
async fn provider_config_http_secrets_scopes_revisions_and_reopen() -> Result<(), Error> {
    const SECRET: &str = "PRIVATE_PROVIDER_SENTINEL_9327";
    let scratch = Sandbox::new();
    let path = scratch.0.join("db");
    let db = Arc::new(Database::open_local(&path).await?);
    let c = db.connect().await?;
    let key = Arc::new(providers::CredentialKey::from_hex(&"12".repeat(32)).unwrap());
    let (address, server) = serve(db.clone(), Some(key.clone())).await;
    let route = "/api/v1/providers";
    // Even declaration-only endpoints target our owned listener if a future connector starts probing.
    let base = json!({"name":"Shared indexer","enabled":true,"priority":10,"settings":{"implementation":"torznab","endpoint":format!("http://{address}/not-provider-api"),"tv":{"categories":[5030],"anime_categories":[5070]},"movies":{"categories":[2000]}},"credentials":{"kind":"api_key","api_key":SECRET}});
    let (status, created) = request(address, "POST", route, &base.to_string()).await;
    assert_eq!(status, 201, "{created}");
    assert!(!created.to_string().contains(SECRET));
    assert_eq!(created["has_credentials"], true);
    // Concrete indexers now advertise tests; configuration creation itself still does no I/O.
    assert_eq!(created["test_supported"], true);
    assert_eq!(created["test_status"], "never_tested");
    let id = created["id"].as_str().unwrap();
    let detail = format!("{route}/{id}");
    assert_eq!(created["revision"], 1);
    for media in ["tv", "movies"] {
        let (status, page) = request(
            address,
            "GET",
            &format!("{route}?media_type={media}&limit=1"),
            "",
        )
        .await;
        assert_eq!(status, 200);
        assert_eq!(page["total"], 1);
        assert_eq!(page["items"][0]["id"], id);
        assert!(!page.to_string().contains(SECRET));
    }
    let ciphertext = c
        .query("SELECT credentials FROM providers WHERE id=?1", [id])
        .await?
        .next()
        .await?
        .unwrap()
        .get::<Vec<u8>>(0)?;
    assert!(
        !ciphertext
            .windows(SECRET.len())
            .any(|v| v == SECRET.as_bytes())
    );
    let mut update = base.clone();
    update.as_object_mut().unwrap().remove("credentials");
    update["revision"] = json!(1);
    update["name"] = json!("Renamed");
    let (status, changed) = request(address, "PUT", &detail, &update.to_string()).await;
    assert_eq!(status, 200, "{changed}");
    assert_eq!(changed["revision"], 2);
    assert_eq!(changed["has_credentials"], true);
    assert_eq!(
        c.query("SELECT credentials FROM providers WHERE id=?1", [id])
            .await?
            .next()
            .await?
            .unwrap()
            .get::<Vec<u8>>(0)?,
        ciphertext
    );
    assert_eq!(
        request(address, "PUT", &detail, &update.to_string())
            .await
            .0,
        409
    );
    // Failure while inserting the second domain scope must roll back config, secret and revision.
    c.execute_batch("CREATE TRIGGER fail_provider_scope BEFORE INSERT ON provider_scopes WHEN NEW.media_type='movies' BEGIN SELECT RAISE(ABORT,'synthetic scope failure'); END;").await?;
    update["revision"] = json!(2);
    update["name"] = json!("Must rollback");
    update["credentials"] = json!({"kind":"api_key","api_key":"REPLACEMENT_PRIVATE_SENTINEL"});
    let (status, error) = request(address, "PUT", &detail, &update.to_string()).await;
    assert_eq!(status, 500, "{error}");
    assert!(!error.to_string().contains("REPLACEMENT_PRIVATE_SENTINEL"));
    c.execute_batch("DROP TRIGGER fail_provider_scope").await?;
    let (_, kept) = request(address, "GET", &detail, "").await;
    assert_eq!(kept["name"], "Renamed");
    assert_eq!(kept["revision"], 2);
    assert_eq!(kept["settings"]["movies"]["categories"], json!([2000]));
    assert_eq!(
        c.query("SELECT credentials FROM providers WHERE id=?1", [id])
            .await?
            .next()
            .await?
            .unwrap()
            .get::<Vec<u8>>(0)?,
        ciphertext
    );
    for key in [
        None,
        Some(Arc::new(
            providers::CredentialKey::from_hex(&"34".repeat(32)).unwrap(),
        )),
    ] {
        let (locked, task) = serve(db.clone(), key).await;
        assert_eq!(request(locked, "GET", &detail, "").await.0, 200);
        let mut omitted = update.clone();
        omitted.as_object_mut().unwrap().remove("credentials");
        assert_eq!(
            request(locked, "PUT", &detail, &omitted.to_string())
                .await
                .0,
            503
        );
        for credentials in [
            Value::Null,
            json!({"kind":"api_key","api_key":"replacement"}),
        ] {
            let mut attempt = update.clone();
            attempt["credentials"] = credentials;
            let (status, error) = request(locked, "PUT", &detail, &attempt.to_string()).await;
            assert_eq!(status, 503, "{error}");
            assert!(!error.to_string().contains(SECRET));
        }
        assert_eq!(
            request(locked, "DELETE", &format!("{detail}?revision=2"), "")
                .await
                .0,
            503
        );
        task.abort();
        let _ = task.await;
    }
    let mut clear = update.clone();
    clear["credentials"] = Value::Null;
    clear["name"] = json!("Cleared");
    let (status, cleared) = request(address, "PUT", &detail, &clear.to_string()).await;
    assert_eq!(status, 200, "{cleared}");
    assert_eq!(cleared["has_credentials"], false);
    assert_eq!(cleared["revision"], 3);
    let scope = |category: &str| json!({"category":category,"imported_category":null,"recent_priority":1,"older_priority":0});
    let client = json!({"name":"Shared client","enabled":false,"priority":20,"settings":{"implementation":"qbittorrent","endpoint":format!("http://{address}/not-provider-api"),"tv":scope("tv"),"movies":scope("movies")},"credentials":{"kind":"username_password","username":"PRIVATE_USER_SENTINEL","password":SECRET}});
    let (status, download) = request(address, "POST", route, &client.to_string()).await;
    assert_eq!(status, 201, "{download}");
    assert!(!download.to_string().contains(SECRET));
    assert!(!download.to_string().contains("PRIVATE_USER_SENTINEL"));
    assert_eq!(download["settings"]["tv"]["category"], "tv");
    assert_eq!(download["settings"]["movies"]["category"], "movies");
    // The owned placeholder has no qBittorrent API; discovery must fail without claiming success.
    let (status, error) = request(
        address,
        "POST",
        &format!("{route}/{}/test", download["id"].as_str().unwrap()),
        "",
    )
    .await;
    assert_eq!(status, 404);
    assert_eq!(error["error"]["code"], "not_found");
    let mut collision = client.clone();
    collision["settings"]["movies"] = scope("tv");
    assert_eq!(
        request(address, "POST", route, &collision.to_string())
            .await
            .0,
        400
    );
    let mut invalid_priority = client.clone();
    invalid_priority["settings"]["tv"]["recent_priority"] = json!(2);
    assert_eq!(
        request(address, "POST", route, &invalid_priority.to_string())
            .await
            .0,
        400
    );
    let mut duplicate_categories = base.clone();
    duplicate_categories["settings"]["tv"]["categories"] = json!([5030, 5030]);
    assert_eq!(
        request(address, "POST", route, &duplicate_categories.to_string())
            .await
            .0,
        400
    );
    let mut no_scopes = base.clone();
    no_scopes["settings"]["tv"] = Value::Null;
    no_scopes["settings"]["movies"] = Value::Null;
    assert_eq!(
        request(address, "POST", route, &no_scopes.to_string())
            .await
            .0,
        400
    );
    for endpoint in [
        format!("http://user:{SECRET}@localhost/api"),
        format!("http://localhost/api?apikey={SECRET}"),
        "file:///tmp/provider".into(),
    ] {
        let mut bad = base.clone();
        bad["settings"]["endpoint"] = json!(endpoint);
        let (status, error) = request(address, "POST", route, &bad.to_string()).await;
        assert_eq!(status, 400, "{error}");
        assert!(!error.to_string().contains(SECRET));
    }
    let (status, error) = request(
        address,
        "POST",
        route,
        &format!("{{\"credentials\":\"{SECRET}",),
    )
    .await;
    assert_eq!(status, 400);
    assert!(!error.to_string().contains(SECRET));
    for query in [
        "limit=0",
        "limit=101",
        "offset=-1",
        "media_type=episode",
        "unknown=1",
    ] {
        assert_eq!(
            request(address, "GET", &format!("{route}?{query}"), "")
                .await
                .0,
            400
        );
    }
    assert_eq!(
        request(address, "DELETE", &format!("{detail}?revision=2"), "")
            .await
            .0,
        409
    );
    // Every registry implementation has a real HTTP persisted roundtrip; scopes stay distinct.
    let mut newznab_ids = Vec::new();
    for media in ["tv", "movies"] {
        let settings = if media == "tv" {
            json!({"implementation":"newznab","endpoint":format!("http://{address}/not-provider-api"),"tv":{"categories":[],"anime_categories":[5070]},"movies":null})
        } else {
            json!({"implementation":"newznab","endpoint":format!("http://{address}/not-provider-api"),"tv":null,"movies":{"categories":[2000]}})
        };
        let body = json!({"name":format!("Newznab {media}"),"enabled":false,"priority":30,"settings":settings});
        let (status, created) = request(address, "POST", route, &body.to_string()).await;
        assert_eq!(status, 201, "{created}");
        let nid = created["id"].as_str().unwrap().to_owned();
        let (status, read) = request(address, "GET", &format!("{route}/{nid}"), "").await;
        assert_eq!(status, 200);
        // Additive persisted options default false for old native request bodies.
        let mut expected_settings = settings.clone();
        let flag = if media == "tv" {
            "anime_standard_format_search"
        } else {
            "remove_year"
        };
        expected_settings[media][flag] = json!(false);
        // Reasoning: the 0048 indexer policy DTO fields default true (existing behavior preserved), so an old
        // request body reads back with all three operation flags explicitly enabled.
        for operation in [
            "enable_rss",
            "enable_automatic_search",
            "enable_interactive_search",
        ] {
            expected_settings[media][operation] = json!(true);
        }
        // Reasoning: the 0049 DTO field download_client_id is always serialized; an old request body that
        // omitted it reads back as an explicit null (no preference), never an inferred client.
        expected_settings[media]["download_client_id"] = serde_json::Value::Null;
        // Reasoning: the 0266 rejection policies are always serialized and stay off until requested.
        expected_settings[media]["reject_blocklisted_hashes"] = json!(false);
        if media == "tv" {
            expected_settings[media]["reject_blocked_extensions"] = json!(false);
        }
        assert_eq!(read["settings"], expected_settings);
        assert_eq!(read["has_credentials"], false);
        let mut update = body.clone();
        update["revision"] = json!(1);
        update["settings"][media][flag] = json!(true);
        update["credentials"] = json!({"kind":"indexer","api_key":null,"tv_parameters":[{"name":"passkey","value":"PRIVATE_PARAMETER_SENTINEL"}],"movie_parameters":[{"name":"filter","value":"PRIVATE_MOVIE_SENTINEL"}]});
        let (status, updated) = request(
            address,
            "PUT",
            &format!("{route}/{nid}"),
            &update.to_string(),
        )
        .await;
        assert_eq!(status, 200, "{updated}");
        assert_eq!(updated["settings"][media][flag], true);
        assert_eq!(updated["has_credentials"], true);
        assert!(!updated.to_string().contains("PRIVATE_PARAMETER_SENTINEL"));
        assert!(!updated.to_string().contains("passkey"));
        let row = c
            .query(
                "SELECT credentials FROM providers WHERE id=?",
                [nid.clone()],
            )
            .await?
            .next()
            .await?
            .unwrap();
        let encrypted: Vec<u8> = row.get(0)?;
        assert!(
            !encrypted
                .windows(b"PRIVATE_PARAMETER_SENTINEL".len())
                .any(|w| w == b"PRIVATE_PARAMETER_SENTINEL")
        );
        // Release the read statement before asking another connection to commit the update.
        drop(row);
        let mut preserved = update.clone();
        preserved["revision"] = json!(2);
        preserved.as_object_mut().unwrap().remove("credentials");
        assert_eq!(
            request(
                address,
                "PUT",
                &format!("{route}/{nid}"),
                &preserved.to_string()
            )
            .await
            .0,
            200
        );
        let current = c
            .query(
                "SELECT credentials FROM providers WHERE id=?",
                [nid.clone()],
            )
            .await?
            .next()
            .await?
            .unwrap()
            .get::<Vec<u8>>(0)?;
        assert_eq!(
            current, encrypted,
            "Omitted private parameter bundle preserves its existing ciphertext exactly"
        );
        preserved["revision"] = json!(3);
        for locked_key in [
            None,
            Some(Arc::new(
                providers::CredentialKey::from_hex(&"cd".repeat(32)).unwrap(),
            )),
        ] {
            let (locked, task) = serve(db.clone(), locked_key).await;
            assert_eq!(
                request(locked, "GET", &format!("{route}/{nid}"), "")
                    .await
                    .0,
                200
            );
            assert_eq!(
                request(
                    locked,
                    "PUT",
                    &format!("{route}/{nid}"),
                    &preserved.to_string()
                )
                .await
                .0,
                503
            );
            task.abort();
            let _ = task.await;
        }
        let mut reserved = preserved;
        reserved["credentials"] = json!({"kind":"indexer","tv_parameters":[{"name":"APIKEY","value":"PRIVATE_PARAMETER_SENTINEL"}]});
        let (status, error) = request(
            address,
            "PUT",
            &format!("{route}/{nid}"),
            &reserved.to_string(),
        )
        .await;
        assert_eq!(status, 400);
        assert!(!error.to_string().contains("PRIVATE_PARAMETER_SENTINEL"));

        newznab_ids.push(nid);
    }
    let mut api_key_client = client.clone();
    api_key_client["revision"] = json!(1);
    api_key_client["credentials"] = json!({"kind":"api_key","api_key":SECRET});
    let download_path = format!("{route}/{}", download["id"].as_str().unwrap());
    let (status, updated_client) =
        request(address, "PUT", &download_path, &api_key_client.to_string()).await;
    assert_eq!(status, 200, "{updated_client}");
    assert_eq!(updated_client["has_credentials"], true);
    assert!(!updated_client.to_string().contains(SECRET));
    // Removing one provider cascades only its scopes and preserves the other providers verbatim.
    let (status, body) = request(address, "DELETE", &format!("{detail}?revision=3"), "").await;
    assert_eq!(status, 204, "{body}");
    assert_eq!(request(address, "GET", &detail, "").await.0, 404);
    assert_eq!(
        c.query(
            "SELECT count(*) FROM provider_scopes WHERE provider_id=?1",
            [id]
        )
        .await?
        .next()
        .await?
        .unwrap()
        .get::<i64>(0)?,
        0
    );
    assert_eq!(
        request(address, "GET", &download_path, "").await.1,
        updated_client
    );
    server.abort();
    let _ = server.await;
    drop(c);
    drop(db);
    let reopened = Arc::new(Database::open_local(&path).await?);
    let (address, server) = serve(reopened.clone(), Some(key)).await;
    let (status, stored) = request(address, "GET", &detail, "").await;
    assert_eq!(status, 404, "{stored}");
    for nid in newznab_ids {
        assert_eq!(
            request(address, "GET", &format!("{route}/{nid}"), "")
                .await
                .0,
            200
        );
    }
    let (_, page) = request(address, "GET", route, "").await;
    assert_eq!(page["total"], 3);
    server.abort();
    let _ = server.await;
    Ok(())
}

#[tokio::test]
async fn protocol_options_reopen_scoped_and_reject_colliding_or_foreign_settings()
-> Result<(), Error> {
    let scratch = Sandbox::new();
    let path = scratch.0.join("db");
    let key = Arc::new(providers::CredentialKey::from_hex(&"12".repeat(32)).unwrap());
    let (address, server) = serve(
        Arc::new(Database::open_local(&path).await?),
        Some(key.clone()),
    )
    .await;
    let mut expected = Vec::new();
    for (kind, tv, movies) in [
        (
            "deluge",
            json!({"category":"shows","imported_category":"shows_done","directory":"/queue/tv","completed_directory":"/done/tv","seed_ratio_percent":125}),
            json!({"category":"films"}),
        ),
        (
            "rtorrent",
            json!({"category":"shows","imported_category":"shows_done","directory":"/media/tv"}),
            json!({"category":"films"}),
        ),
        (
            "utorrent",
            json!({"category":"shows","utorrent_initial_state":"paused","add_paused":true}),
            json!({"category":"films","utorrent_initial_state":"forced","imported_category":"films_done","completed_directory":"/done/movies"}),
        ),
        (
            "flood",
            json!({"category":"tv","imported_category":"done"}),
            json!({"category":"movies","add_paused":true}),
        ),
        (
            "transmission",
            json!({"placement":{"strategy":"category","category":"shows"},"imported_category":"finished"}),
            json!({"placement":{"strategy":"category","category":"films"}}),
        ),
        (
            "qbittorrent",
            json!({"category":"tv","recent_priority":1,"older_priority":0,"add_tags":true,"use_inactive_seeding_time":true,"imported_category":null}),
            json!({"category":"movies","recent_priority":0,"older_priority":0,"imported_category":"done"}),
        ),
        (
            "sabnzbd",
            json!({"category":"shows","upload_nzb":true}),
            json!({"category":"films"}),
        ),
        (
            "nzbget",
            json!({"category":"shows"}),
            json!({"category":"films","upload_nzb":true}),
        ),
    ] {
        let mut input = json!({"name":kind,"priority":2,"enabled":false,"settings":{"implementation":kind,"endpoint":format!("http://{address}/private"),"tv":tv,"movies":movies}});
        if kind == "sabnzbd" {
            input["credentials"] = json!({"kind":"username_password","username":"fixture","password":"SAB_PRIVATE_VALUE"});
        }
        let (status, body) =
            request(address, "POST", "/api/v1/providers", &input.to_string()).await;
        assert_eq!(status, 201, "{kind} {body}");
        assert!(!body.to_string().contains("SAB_PRIVATE_VALUE"));
        for media in ["tv", "movies"] {
            for (name, value) in input["settings"][media].as_object().unwrap() {
                assert_eq!(
                    &body["settings"][media][name], value,
                    "{kind} {media} {name}"
                );
            }
        }
        let detail = format!("/api/v1/providers/{}", body["id"].as_str().unwrap());
        input["revision"] = json!(1);
        // An edit that aliases the other domain or invents unsupported options must be atomic.
        let invalid = match kind {
            "deluge" => json!({"directory":"/done/tv/children"}),
            "rtorrent" => json!({"directory":"/safe,d.stop="}),
            "utorrent" => json!({"imported_category":".."}),
            "flood" => json!({"imported_category":"tv"}),
            "transmission" => json!({"imported_category":"FINISHED"}),
            "qbittorrent" => json!({"use_inactive_seeding_time":true}),
            _ => json!({"category":"SHOWS"}),
        };
        input["settings"]["movies"]
            .as_object_mut()
            .unwrap()
            .extend(invalid.as_object().unwrap().clone());
        let (status, error) = request(address, "PUT", &detail, &input.to_string()).await;
        assert_eq!(status, 400, "{kind} {error}");
        expected.push((detail, body));
    }
    server.abort();
    let _ = server.await;
    let (address, server) = serve(Arc::new(Database::open_local(&path).await?), Some(key)).await;
    for (detail, want) in expected {
        let (status, stored) = request(address, "GET", &detail, "").await;
        assert_eq!(status, 200);
        assert_eq!(stored, want);
    }
    server.abort();
    Ok(())
}
#[tokio::test]
async fn download_client_tags_are_scoped_retained_and_revision_guarded() {
    let scratch = Sandbox::new();
    let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
    let c = db.connect().await.unwrap();
    c.execute_batch(
        "INSERT INTO tags(id,media_type,label) VALUES(1,'tv','tv-tag'),(2,'movies','movie-tag')",
    )
    .await
    .unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let app = providers::router(db.clone(), None).merge(hrrdarr::tags::router(db.clone()));
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let mut config = json!({"name":"tagged","enabled":true,"priority":1,"settings":{"implementation":"qbittorrent","endpoint":format!("http://{address}/unused"),"tv":{"category":"tv","imported_category":null,"recent_priority":0,"older_priority":0,"tags":[1]},"movies":{"category":"movies","imported_category":null,"recent_priority":0,"older_priority":0,"tags":[2]}}});
    let (status, created) =
        request(address, "POST", "/api/v1/providers", &config.to_string()).await;
    assert_eq!(status, 201, "{created}");
    let id = created["id"].as_str().unwrap();
    let route = format!("/api/v1/providers/{id}");
    for (media, tag) in [("tv", 1), ("movies", 2)] {
        assert_eq!(created["settings"][media]["tags"], json!([tag]));
        // Reverse references belong to the detail endpoint, not the tag record.
        let (status, detail) = request(
            address,
            "GET",
            &format!("/api/v1/{media}/tags/detail/{tag}"),
            "",
        )
        .await;
        assert_eq!(status, 200, "{detail}");
        assert_eq!(detail["download_client_ids"], json!([id]));
        assert_eq!(
            request(
                address,
                "DELETE",
                &format!("/api/v1/{media}/tags/{tag}"),
                ""
            )
            .await
            .0,
            409
        );
    }
    config["revision"] = json!(1);
    config["settings"]["tv"]
        .as_object_mut()
        .unwrap()
        .remove("tags");
    config["settings"]["movies"]
        .as_object_mut()
        .unwrap()
        .remove("tags");
    let (status, retained) = request(address, "PUT", &route, &config.to_string()).await;
    assert_eq!(status, 200, "{retained}");
    assert_eq!(retained["settings"]["tv"]["tags"], json!([1]));
    assert_eq!(retained["settings"]["movies"]["tags"], json!([2]));
    assert_eq!(
        request(address, "PUT", &route, &config.to_string()).await.0,
        409
    );
    config["revision"] = json!(2);
    for invalid in [json!([2]), json!([1, 1]), json!(null), json!([999])] {
        config["settings"]["tv"]["tags"] = invalid;
        assert_eq!(
            request(address, "PUT", &route, &config.to_string()).await.0,
            400
        );
    }
    config["settings"]["tv"]["tags"] = json!([]);
    let (status, cleared) = request(address, "PUT", &route, &config.to_string()).await;
    assert_eq!(status, 200, "{cleared}");
    assert_eq!(cleared["settings"]["tv"]["tags"], json!([]));
    assert_eq!(cleared["settings"]["movies"]["tags"], json!([2]));
    assert_eq!(
        request(address, "DELETE", "/api/v1/tv/tags/1", "").await.0,
        204
    );
    server.abort();
}

#[tokio::test]
async fn provider_update_keeps_scope_tags_for_retained_domains() -> Result<(), Error> {
    let scratch = Sandbox::new();
    let db = Arc::new(Database::open_local(&scratch.0.join("db")).await?);
    let c = db.connect().await?;
    let key = Arc::new(providers::CredentialKey::from_hex(&"12".repeat(32)).unwrap());
    let (address, server) = serve(db.clone(), Some(key)).await;
    let route = "/api/v1/providers";
    let base = json!({"name":"Tagged indexer","enabled":true,"priority":10,"settings":{"implementation":"torznab","endpoint":format!("http://{address}/not-provider-api"),"tv":{"categories":[5030],"anime_categories":[5070]},"movies":{"categories":[2000]}},"credentials":{"kind":"api_key","api_key":"tag-key"}});
    let (status, created) = request(address, "POST", route, &base.to_string()).await;
    assert_eq!(status, 201, "{created}");
    let id = created["id"].as_str().unwrap().to_owned();
    let detail = format!("{route}/{id}");
    c.execute_batch(&format!(
        "INSERT INTO tags(id,media_type,label) VALUES(1,'tv','tv-tag'),(2,'movies','movie-tag');
         INSERT INTO provider_scope_tags(provider_id,media_type,tag_id) VALUES('{id}','tv',1),('{id}','movies',2);"
    ))
    .await?;
    let tags = |c: libsql::Connection, id: String| async move {
        let mut rows = c
            .query(
                "SELECT media_type,tag_id FROM provider_scope_tags WHERE provider_id=? ORDER BY media_type",
                [id],
            )
            .await
            .unwrap();
        let mut out = Vec::new();
        while let Some(row) = rows.next().await.unwrap() {
            out.push((row.get::<String>(0).unwrap(), row.get::<i64>(1).unwrap()));
        }
        out
    };
    // A name-only edit rebuilds every scope row; tags must survive the rebuild.
    let mut update = base.clone();
    update.as_object_mut().unwrap().remove("credentials");
    update["revision"] = json!(1);
    update["name"] = json!("Renamed");
    let (status, changed) = request(address, "PUT", &detail, &update.to_string()).await;
    assert_eq!(status, 200, "{changed}");
    assert_eq!(
        tags(c.clone(), id.clone()).await,
        [("movies".to_owned(), 2), ("tv".to_owned(), 1)]
    );
    // Dropping a domain drops that domain's tags with its scope, and only those.
    update["revision"] = json!(2);
    update["settings"]["movies"] = Value::Null;
    let (status, changed) = request(address, "PUT", &detail, &update.to_string()).await;
    assert_eq!(status, 200, "{changed}");
    assert_eq!(tags(c.clone(), id.clone()).await, [("tv".to_owned(), 1)]);
    server.abort();
    Ok(())
}

#[tokio::test]
async fn download_client_capacity_enforces_domain_bounds_across_implementations_and_concurrency() {
    let scratch = Sandbox::new();
    let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
    let c = db.connect().await.unwrap();
    c.execute_batch(
        "INSERT INTO tags(id,media_type,label) VALUES(1,'tv','tv-shared'),(2,'movies','movie-shared');",
    )
    .await
    .unwrap();
    // Seed 127 mixed download clients in TV (enabled + disabled, torrent + usenet implementations)
    // all referencing TV tag 1.
    let mut seeded_ids = Vec::new();
    for n in 0..127usize {
        let id = uuid::Uuid::new_v4().to_string();
        let enabled = i64::from(n % 2 == 0);
        let impl_name = match n % 5 {
            0 => "qbittorrent",
            1 => "sabnzbd",
            2 => "nzbget",
            3 => "transmission",
            _ => "deluge",
        };
        c.execute(
            "INSERT INTO providers(id,implementation,name,enabled,priority,revision,settings_version,endpoint) VALUES(?,?,?,?,1,1,1,'http://127.0.0.1:1')",
            params![id.clone(), impl_name, format!("seed-{n}"), enabled],
        )
        .await
        .unwrap();
        match impl_name {
            "qbittorrent" => {
                c.execute(
                    "INSERT INTO provider_scopes(provider_id,implementation,media_type,category,imported_category,recent_priority,older_priority,initial_state,content_layout,sequential_order,first_last_first,add_tags) VALUES(?,'qbittorrent','tv','tv',NULL,0,1,'started','default',0,0,0)",
                    [id.clone()],
                )
                .await
                .unwrap();
            }
            "sabnzbd" => {
                c.execute(
                    "INSERT INTO provider_scopes(provider_id,implementation,media_type,category,recent_priority,older_priority) VALUES(?,'sabnzbd','tv','tv',0,0)",
                    [id.clone()],
                )
                .await
                .unwrap();
            }
            "nzbget" => {
                c.execute(
                    "INSERT INTO provider_scopes(provider_id,implementation,media_type,category,recent_priority,older_priority,initial_state) VALUES(?,'nzbget','tv','tv',0,0,'started')",
                    [id.clone()],
                )
                .await
                .unwrap();
            }
            "transmission" => {
                c.execute(
                    "INSERT INTO provider_scopes(provider_id,implementation,media_type,category,recent_priority,older_priority,initial_state) VALUES(?,'transmission','tv','tv',0,0,'started')",
                    [id.clone()],
                )
                .await
                .unwrap();
            }
            _ => {
                c.execute(
                    "INSERT INTO provider_scopes(provider_id,implementation,media_type,category,recent_priority,older_priority,initial_state) VALUES(?,'deluge','tv','tv',0,0,'started')",
                    [id.clone()],
                )
                .await
                .unwrap();
            }
        }
        c.execute(
            "INSERT INTO download_client_tags(provider_id,media_type,tag_id) VALUES(?,'tv',1)",
            [id.clone()],
        )
        .await
        .unwrap();
        seeded_ids.push(id);
    }

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let app = providers::router(db.clone(), None).merge(hrrdarr::tags::router(db.clone()));
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    // At 127 clients, tag details stay readable.
    let (status, detail_127) = request(address, "GET", "/api/v1/tv/tags/detail/1", "").await;
    assert_eq!(status, 200, "{detail_127}");
    assert_eq!(
        detail_127["download_client_ids"].as_array().unwrap().len(),
        127
    );

    // 128th client (disabled aria2, referencing TV tag 1) is accepted.
    let client_128 = json!({
        "name": "client-128",
        "enabled": false,
        "priority": 10,
        "settings": {
            "implementation": "aria2",
            "endpoint": format!("http://{address}/jsonrpc"),
            "tv": {
                "category": "tv",
                "recent_priority": "last",
                "older_priority": "last",
                "add_paused": false,
                "tags": [1]
            },
            "movies": null
        }
    });
    let (status, created_128) = request(
        address,
        "POST",
        "/api/v1/providers",
        &client_128.to_string(),
    )
    .await;
    assert_eq!(status, 201, "{created_128}");
    let id_128 = created_128["id"].as_str().unwrap().to_owned();

    // At 128 clients, tag details stay readable with all 128 client IDs.
    let (status, detail_128) = request(address, "GET", "/api/v1/tv/tags/detail/1", "").await;
    assert_eq!(status, 200, "{detail_128}");
    assert_eq!(
        detail_128["download_client_ids"].as_array().unwrap().len(),
        128
    );

    // Updating an existing client in the full domain (including enabling/retagging) keeps its slot.
    let mut update_128 = client_128.clone();
    update_128["revision"] = json!(1);
    update_128["enabled"] = json!(true);
    update_128["name"] = json!("client-128-enabled");
    let (status, updated_128) = request(
        address,
        "PUT",
        &format!("/api/v1/providers/{id_128}"),
        &update_128.to_string(),
    )
    .await;
    assert_eq!(status, 200, "{updated_128}");
    assert_eq!(updated_128["revision"], 2);
    assert_eq!(updated_128["enabled"], true);

    // 129th TV client is rejected across implementations (both torrent and usenet, enabled or disabled).
    for (name, enabled, settings) in [
        (
            "overflow-qbit",
            true,
            json!({
                "implementation": "qbittorrent",
                "endpoint": format!("http://{address}/qbit"),
                "tv": {"category": "tv", "imported_category": null, "recent_priority": 0, "older_priority": 0, "tags": [1]},
                "movies": null
            }),
        ),
        (
            "overflow-sab-disabled",
            false,
            json!({
                "implementation": "sabnzbd",
                "endpoint": format!("http://{address}/sab"),
                "tv": {"category": "tv", "recent_priority": "normal", "older_priority": "normal", "tags": [1]},
                "movies": null
            }),
        ),
    ] {
        let payload = json!({
            "name": name,
            "enabled": enabled,
            "priority": 1,
            "settings": settings
        });
        let (status, error) =
            request(address, "POST", "/api/v1/providers", &payload.to_string()).await;
        assert_eq!(status, 429, "{name}: {error}");
        assert_eq!(error["error"]["code"], "download_client_capacity");
    }

    // Indexer writes are not counted against the download-client capacity.
    let indexer_payload = json!({
        "name": "tv-indexer",
        "enabled": true,
        "priority": 1,
        "settings": {
            "implementation": "torznab",
            "endpoint": format!("http://{address}/torznab"),
            "tv": {"categories": [5030], "anime_categories": []},
            "movies": null
        }
    });
    let (status, indexer_created) = request(
        address,
        "POST",
        "/api/v1/providers",
        &indexer_payload.to_string(),
    )
    .await;
    assert_eq!(status, 201, "{indexer_created}");

    // Movie domain is independent: creating a movie-only client succeeds when TV is at 128.
    let movie_client = json!({
        "name": "movie-only",
        "enabled": true,
        "priority": 1,
        "settings": {
            "implementation": "qbittorrent",
            "endpoint": format!("http://{address}/movie"),
            "tv": null,
            "movies": {"category": "movies", "imported_category": null, "recent_priority": 0, "older_priority": 0, "tags": [2]}
        }
    });
    let (status, movie_created) = request(
        address,
        "POST",
        "/api/v1/providers",
        &movie_client.to_string(),
    )
    .await;
    assert_eq!(status, 201, "{movie_created}");
    let movie_id = movie_created["id"].as_str().unwrap().to_owned();

    // Expanding that movie-only client to add a 129th TV scope fails and rolls back cleanly without
    // losing its movie scope, revision, or tags.
    let expand_to_tv = json!({
        "revision": 1,
        "name": "movie-expanded",
        "enabled": true,
        "priority": 2,
        "settings": {
            "implementation": "qbittorrent",
            "endpoint": format!("http://{address}/movie"),
            "tv": {"category": "tv", "imported_category": null, "recent_priority": 0, "older_priority": 0, "tags": [1]},
            "movies": {"category": "movies", "imported_category": null, "recent_priority": 0, "older_priority": 0, "tags": [2]}
        }
    });
    let (status, expand_err) = request(
        address,
        "PUT",
        &format!("/api/v1/providers/{movie_id}"),
        &expand_to_tv.to_string(),
    )
    .await;
    assert_eq!(status, 429, "{expand_err}");
    assert_eq!(expand_err["error"]["code"], "download_client_capacity");
    let (status, movie_after) =
        request(address, "GET", &format!("/api/v1/providers/{movie_id}"), "").await;
    assert_eq!(status, 200, "{movie_after}");
    assert_eq!(movie_after["revision"], 1);
    assert_eq!(movie_after["name"], "movie-only");
    assert!(movie_after["settings"]["tv"].is_null());
    assert_eq!(movie_after["settings"]["movies"]["tags"], json!([2]));

    // Delete client 128 to free exactly one TV slot, then race 4 concurrent creates for slot 128.
    let (status, _) = request(
        address,
        "DELETE",
        &format!("/api/v1/providers/{id_128}?revision=2"),
        "",
    )
    .await;
    assert_eq!(status, 204);
    let mut racers = Vec::new();
    for i in 0..4usize {
        let body = json!({
            "name": format!("racer-{i}"),
            "enabled": true,
            "priority": 1,
            "settings": {
                "implementation": "sabnzbd",
                "endpoint": format!("http://{address}/racer-{i}"),
                "tv": {"category": "tv", "recent_priority": "normal", "older_priority": "normal", "tags": [1]},
                "movies": null
            }
        })
        .to_string();
        racers.push(tokio::spawn(async move {
            request(address, "POST", "/api/v1/providers", &body).await
        }));
    }
    let mut created_count = 0usize;
    let mut rejected_count = 0usize;
    for racer in racers {
        let (status, body) = racer.await.unwrap();
        if status == 201 {
            created_count += 1;
        } else {
            assert_eq!(status, 429, "unexpected racer response: {body}");
            assert_eq!(body["error"]["code"], "download_client_capacity");
            rejected_count += 1;
        }
    }
    assert_eq!(
        created_count, 1,
        "exactly one concurrent create wins slot 128"
    );
    assert_eq!(rejected_count, 3);
    let final_tv: i64 = c
        .query(
            "SELECT count(*) FROM provider_scopes s JOIN provider_implementations r ON r.implementation=s.implementation WHERE r.kind='download_client' AND s.media_type='tv'",
            (),
        )
        .await
        .unwrap()
        .next()
        .await
        .unwrap()
        .unwrap()
        .get(0)
        .unwrap();
    assert_eq!(final_tv, 128);
    assert_eq!(seeded_ids.len(), 127);
    server.abort();
}

/// #291: a name identifies one indexer or one download client.
#[tokio::test]
async fn provider_names_are_unique_within_a_kind_and_old_duplicates_stay_editable()
-> Result<(), Error> {
    let scratch = Sandbox::new();
    let db = Arc::new(Database::open_local(scratch.0.join("db")).await?);
    let (address, server) = serve(db.clone(), None).await;
    let route = "/api/v1/providers";
    let indexer = |name: &str, implementation: &str| json!({"name":name,"enabled":false,"priority":10,"settings":{"implementation":implementation,"endpoint":"http://127.0.0.1:9/feed","tv":{"categories":[5030],"anime_categories":[]},"movies":null}});
    let client = json!({"name":"Alpha","enabled":false,"priority":10,"settings":{"implementation":"qbittorrent","endpoint":"http://127.0.0.1:9","tv":{"category":"tv","imported_category":null,"recent_priority":0,"older_priority":0},"movies":null}});
    let post = async |body: Value| request(address, "POST", route, &body.to_string()).await;
    let (status, alpha) = post(indexer("Alpha", "torznab")).await;
    assert_eq!(status, 201, "{alpha}");
    for (name, implementation) in [("Alpha", "torznab"), (" aLPHA ", "newznab")] {
        let (status, refused) = post(indexer(name, implementation)).await;
        assert_eq!(status, 409, "{refused}");
        assert_eq!(refused["error"]["code"], "provider_name_conflict");
        assert_eq!(
            refused["error"]["message"],
            "Name: another provider already uses this name"
        );
    }
    // A download client is chosen from its own list, so it may share an indexer's name.
    assert_eq!(post(client.clone()).await.0, 201);
    assert_eq!(post(client).await.0, 409);
    let (status, beta) = post(indexer("Beta", "newznab")).await;
    assert_eq!(status, 201, "{beta}");

    let put = async |row: &Value, name: &str| {
        let mut body = indexer(name, row["settings"]["implementation"].as_str().unwrap());
        body["revision"] = row["revision"].clone();
        let path = format!("{route}/{}", row["id"].as_str().unwrap());
        request(address, "PUT", &path, &body.to_string()).await
    };
    assert_eq!(put(&beta, "ALPHA").await.0, 409);
    let (status, alpha) = put(&alpha, "ALPHA").await;
    assert_eq!(
        status, 200,
        "a provider may change its own name's case: {alpha}"
    );
    // Duplicates from before this rule: editing one must not require renaming it first.
    let c = db.connect().await?;
    c.execute(
        "UPDATE providers SET name='ALPHA',revision=revision+1 WHERE id=?",
        [beta["id"].as_str().unwrap()],
    )
    .await?;
    let mut beta = beta;
    beta["revision"] = json!(beta["revision"].as_i64().unwrap() + 1);
    let (status, beta) = put(&beta, "ALPHA").await;
    assert_eq!(status, 200, "{beta}");
    assert_eq!(put(&beta, "Beta").await.0, 200);
    server.abort();
    Ok(())
}
