//! Regression coverage for issue #890: API-only V3 mounts (env & DB keys),
//! External auth, DisabledForLocalAddresses LAN bypass, and UrlBase 307 redirects.
use super::host_tls_oidc::{
    ChildServer, PASSWORD, RADARR_KEY, SONARR_KEY, Scratch, json_body, plain_client, start_host,
};
use hrrdarr::{
    db::{Database, Error},
    host::{
        HostConfig,
        auth::{AuthMethod, AuthRequired},
    },
};
use reqwest::{
    Client, StatusCode,
    header::{CACHE_CONTROL, CONTENT_TYPE, COOKIE, LOCATION, ORIGIN, SET_COOKIE},
};
use serde_json::json;
use std::sync::Arc;

async fn assert_v3_domain_surface(
    client: &Client,
    origin: &str,
    app: &str,
    own: &str,
    other: &str,
    version: &str,
    feed: &str,
) {
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::{connect_async, tungstenite::Message};

    let status_url = format!("{origin}/{app}/api/v3/system/status");
    assert_eq!(client.get(&status_url).send().await.unwrap().status(), 401);
    assert_eq!(
        client
            .get(&status_url)
            .header("x-api-key", other)
            .send()
            .await
            .unwrap()
            .status(),
        401
    );
    let ok = client
        .get(&status_url)
        .header("x-api-key", own)
        .send()
        .await
        .unwrap();
    assert_eq!(ok.status(), 200);
    assert_eq!(ok.headers()["x-application-version"], version);
    assert_eq!(ok.headers()["access-control-allow-origin"], "*");
    assert_eq!(ok.headers()[CACHE_CONTROL], "no-store");

    let cover = format!("{origin}/{app}/MediaCover/1/poster.jpg");
    assert_eq!(client.get(&cover).send().await.unwrap().status(), 401);
    assert_eq!(
        client
            .get(&cover)
            .header("x-api-key", other)
            .send()
            .await
            .unwrap()
            .status(),
        401
    );
    assert_eq!(
        client
            .get(&cover)
            .header("x-api-key", own)
            .send()
            .await
            .unwrap()
            .status(),
        404
    );

    let cal = format!("{origin}/{app}/feed/v3/calendar/{feed}");
    assert_eq!(client.get(&cal).send().await.unwrap().status(), 401);
    let ics = client
        .get(format!("{cal}?apikey={own}"))
        .send()
        .await
        .unwrap();
    assert_eq!(ics.status(), 200);
    assert!(ics.text().await.unwrap().starts_with("BEGIN:VCALENDAR\r\n"));

    let neg_url = format!("{origin}/{app}/signalr/messages/negotiate?negotiateVersion=1");
    assert_eq!(client.post(&neg_url).send().await.unwrap().status(), 401);
    assert_eq!(
        client
            .post(&neg_url)
            .header("x-api-key", other)
            .send()
            .await
            .unwrap()
            .status(),
        401
    );
    let neg = json_body(
        client
            .post(&neg_url)
            .header("x-api-key", own)
            .send()
            .await
            .unwrap(),
    )
    .await
    .unwrap();
    let ws_url = format!(
        "{}/{app}/signalr/messages?id={}&access_token={own}",
        origin.replace("http:", "ws:"),
        neg["connectionToken"].as_str().unwrap()
    );
    let (mut ws, _) = connect_async(ws_url).await.unwrap();
    ws.send(Message::text("{\"protocol\":\"json\",\"version\":1}\x1e"))
        .await
        .unwrap();
    assert_eq!(
        ws.next().await.unwrap().unwrap().into_text().unwrap(),
        "{}\x1e"
    );
    let ver_frame = ws.next().await.unwrap().unwrap().into_text().unwrap();
    assert!(ver_frame.contains(version), "{ver_frame}");

    let shutdown = client
        .post(format!("{origin}/{app}/api/v3/system/shutdown"))
        .header("x-api-key", own)
        .send()
        .await
        .unwrap();
    assert_eq!(shutdown.status(), 403);
}

#[tokio::test]
async fn api_only_mode_mounts_sonarr_and_radarr_with_scoped_api_key_auth() {
    let scratch = Scratch::new("api-only");
    let client = plain_client();
    let mut proc = ChildServer::spawn(
        &scratch.0,
        &[
            ("HRRDARR_SONARR_API_KEY", SONARR_KEY),
            ("HRRDARR_RADARR_API_KEY", RADARR_KEY),
        ],
    );
    let origin = proc.ready(&client, "http").await;
    assert!(proc.output().contains("mode=api_only"));
    assert!(!proc.output().contains(SONARR_KEY) && !proc.output().contains(RADARR_KEY));

    for ping in ["/ping", "/sonarr/ping", "/radarr/ping"] {
        let r = client.get(format!("{origin}{ping}")).send().await.unwrap();
        assert_eq!(r.status(), 200, "{ping}");
        assert_eq!(r.text().await.unwrap(), r#"{"status":"OK"}"#);
    }
    assert_eq!(
        client
            .get(format!("{origin}/api/v1/auth/status"))
            .send()
            .await
            .unwrap()
            .status(),
        404
    );
    let host = json_body(
        client
            .get(format!("{origin}/api/v1/config/host"))
            .send()
            .await
            .unwrap(),
    )
    .await
    .unwrap();
    assert_eq!(host["authentication"], "none");
    assert_eq!(host["capabilities"]["tls"], false);

    assert_v3_domain_surface(
        &client,
        &origin,
        "sonarr",
        SONARR_KEY,
        RADARR_KEY,
        "4.0.16.0",
        "Sonarr.ics",
    )
    .await;
    assert_v3_domain_surface(
        &client,
        &origin,
        "radarr",
        RADARR_KEY,
        SONARR_KEY,
        "6.0.4.0",
        "Radarr.ics",
    )
    .await;
    drop(proc);

    // Pre-seeded DB application_credentials also authorize V3 in API-only mode without env keys.
    let db_scratch = Scratch::new("api-only-db-keys");
    let db = Arc::new(Database::open_local(db_scratch.0.join("db")).await.unwrap());
    let conn = db.connect().await.unwrap();
    let sha_hex = |input: &str| {
        ring::digest::digest(&ring::digest::SHA256, input.as_bytes())
            .as_ref()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>()
    };
    let sonarr_digest = sha_hex(&format!("hrrdarr:api-key:v1:sonarr:{SONARR_KEY}"));
    let radarr_digest = sha_hex(&format!("hrrdarr:api-key:v1:radarr:{RADARR_KEY}"));
    conn.execute(
        "UPDATE application_credentials SET key_digest=?, revision=1 WHERE application='sonarr'",
        [sonarr_digest.as_str()],
    )
    .await
    .unwrap();
    conn.execute(
        "UPDATE application_credentials SET key_digest=?, revision=1 WHERE application='radarr'",
        [radarr_digest.as_str()],
    )
    .await
    .unwrap();
    let (db_origin, _srv) = start_host(db, HostConfig::from_values(None, None).unwrap()).await;
    assert_eq!(
        client
            .get(format!("{db_origin}/sonarr/api/v3/system/status"))
            .header("x-api-key", SONARR_KEY)
            .send()
            .await
            .unwrap()
            .status(),
        200
    );
    assert_eq!(
        client
            .get(format!("{db_origin}/radarr/api/v3/system/status"))
            .header("x-api-key", SONARR_KEY)
            .send()
            .await
            .unwrap()
            .status(),
        401
    );
    assert_eq!(
        client
            .get(format!("{db_origin}/radarr/api/v3/system/status"))
            .header("x-api-key", RADARR_KEY)
            .send()
            .await
            .unwrap()
            .status(),
        200
    );

    // Invalid env API key or auth enum values stop startup before opening the database.
    for (env_name, bad_val) in [
        ("HRRDARR_SONARR_API_KEY", "sentinel-short"),
        ("HRRDARR_AUTH_METHOD", "bogus-method"),
        ("HRRDARR_AUTH_REQUIRED", "bogus-required"),
    ] {
        let bad = Scratch::new("bad-env");
        let mut rejected = ChildServer::spawn(&bad.0, &[(env_name, bad_val)]);
        let out = rejected.rejected().await;
        assert!(out.contains("host_configuration"), "{env_name}: {out}");
        assert!(!out.contains(bad_val), "must not echo secret/value: {out}");
        assert!(!bad.0.join("db").exists());
    }
}

#[tokio::test]
async fn external_auth_bypasses_login_while_keeping_v3_keys_and_csrf_guards() -> Result<(), Error> {
    let scratch = Scratch::new("external");
    let db_path = scratch.0.join("db");
    let db = Arc::new(Database::open_local(&db_path).await?);
    let config = HostConfig::from_values(None, None)?.with_auth_method(AuthMethod::External);
    let (origin, _server) = start_host(db, config).await;
    let client = plain_client();

    assert!(!db_path.with_added_extension("setup").exists());
    let host = json_body(
        client
            .get(format!("{origin}/api/v1/config/host"))
            .send()
            .await?,
    )
    .await?;
    assert_eq!(host["authentication"], "external");
    assert_eq!(host["capabilities"]["persisted_edits"], true);

    let status = json_body(
        client
            .get(format!("{origin}/api/v1/auth/status"))
            .send()
            .await?,
    )
    .await?;
    assert_eq!(status["configured"], true);
    assert_eq!(status["authenticated"], true);
    assert_eq!(status["session"], false);
    assert_eq!(status["username"], "external");
    assert!(status["csrf_token"].as_str().is_some_and(|s| !s.is_empty()));

    // Native reads work without a login cookie; local password routes stay disabled.
    assert_eq!(
        client
            .get(format!("{origin}/api/v1/movies"))
            .send()
            .await?
            .status(),
        200
    );
    assert_eq!(
        client
            .post(format!("{origin}/api/v1/auth/login"))
            .header(ORIGIN, &origin)
            .header(CONTENT_TYPE, "application/json")
            .body(json!({"username":"a","password":PASSWORD}).to_string())
            .send()
            .await?
            .status(),
        403
    );

    // Rotating scoped keys requires same-origin Origin; missing or cross-origin is refused.
    let rotate_url = format!("{origin}/api/v1/auth/keys/sonarr/rotate");
    assert_eq!(
        client
            .post(&rotate_url)
            .header(CONTENT_TYPE, "application/json")
            .body(r#"{"expected_revision":0}"#)
            .send()
            .await?
            .status(),
        403
    );
    let issued = json_body(
        client
            .post(&rotate_url)
            .header(ORIGIN, &origin)
            .header(CONTENT_TYPE, "application/json")
            .body(r#"{"expected_revision":0}"#)
            .send()
            .await?
            .error_for_status()?,
    )
    .await?;
    let sonarr_key = issued["key"].as_str().unwrap().to_owned();

    // V3 API still strictly requires the scoped application key.
    let status_url = format!("{origin}/sonarr/api/v3/system/status");
    assert_eq!(client.get(&status_url).send().await?.status(), 401);
    assert_eq!(
        client
            .get(&status_url)
            .header("x-api-key", &sonarr_key)
            .send()
            .await?
            .status(),
        200
    );
    assert_eq!(
        client
            .get(format!("{origin}/radarr/api/v3/system/status"))
            .header("x-api-key", &sonarr_key)
            .send()
            .await?
            .status(),
        401
    );

    // Cross-origin V3 write cannot ride on External operator privileges.
    let cross = client
        .post(format!("{origin}/sonarr/api/v3/command"))
        .header(ORIGIN, "http://dashboard.example")
        .header("x-api-key", &sonarr_key)
        .header(CONTENT_TYPE, "application/json")
        .body(r#"{"name":"ResetApiKey"}"#)
        .send()
        .await?;
    assert_eq!(cross.status(), 403);

    // Real binary reads HRRDARR_AUTH_METHOD=external from environment.
    let bin_dir = Scratch::new("external-bin");
    let mut proc = ChildServer::spawn(&bin_dir.0, &[("HRRDARR_AUTH_METHOD", "external")]);
    let bin_origin = proc.ready(&client, "http").await;
    let bin_host = json_body(
        client
            .get(format!("{bin_origin}/api/v1/config/host"))
            .send()
            .await?,
    )
    .await?;
    assert_eq!(bin_host["authentication"], "external");
    assert_external_pending_setup_and_env_key_management(&client).await?;
    Ok(())
}

async fn assert_external_pending_setup_and_env_key_management(
    client: &Client,
) -> Result<(), Error> {
    // Switching a pre-enrollment installed DB (with pending setup_digest) to External must allow
    // DB-backed key rotation & authorization, while env-pinned keys report configured and reject
    // ineffective rotate/revoke/ResetApiKey writes with 409.
    let scratch = Scratch::new("ext-pending-env");
    let db = Arc::new(Database::open_local(scratch.0.join("db")).await?);
    let (_pre_origin, pre_srv) = start_host(
        db.clone(),
        HostConfig::from_values(None, None)?.for_installed_ui(),
    )
    .await;
    drop(pre_srv);

    let cfg = HostConfig::from_values(None, None)?
        .with_auth_method(AuthMethod::External)
        .with_api_keys(Some(SONARR_KEY), None)?;
    let (origin, _srv) = start_host(db, cfg).await;

    let keys = json_body(
        client
            .get(format!("{origin}/api/v1/auth/keys"))
            .send()
            .await?,
    )
    .await?;
    let items = keys["items"].as_array().unwrap();
    let sonarr = items.iter().find(|i| i["application"] == "sonarr").unwrap();
    let radarr = items.iter().find(|i| i["application"] == "radarr").unwrap();
    let native = items.iter().find(|i| i["application"] == "native").unwrap();
    assert_eq!(sonarr["configured"], true);
    assert_eq!(sonarr["revision"], 0);
    assert_eq!(sonarr["managed_by_environment"], true);
    assert_eq!(radarr["configured"], false);
    assert_eq!(radarr["managed_by_environment"], false);
    assert_eq!(native["managed_by_environment"], false);

    for ep in ["rotate", "revoke"] {
        let r = client
            .post(format!("{origin}/api/v1/auth/keys/sonarr/{ep}"))
            .header(ORIGIN, &origin)
            .header(CONTENT_TYPE, "application/json")
            .body(r#"{"expected_revision":0}"#)
            .send()
            .await?;
        assert_eq!(r.status(), 409, "sonarr {ep}");
        assert_eq!(
            json_body(r).await?["error"]["code"],
            "application_key_managed_by_environment"
        );
    }
    let reset = client
        .post(format!("{origin}/sonarr/api/v3/command"))
        .header(ORIGIN, &origin)
        .header("x-api-key", SONARR_KEY)
        .header(CONTENT_TYPE, "application/json")
        .body(r#"{"name":"ResetApiKey"}"#)
        .send()
        .await?;
    assert_eq!(reset.status(), 409);

    let radarr_issued = json_body(
        client
            .post(format!("{origin}/api/v1/auth/keys/radarr/rotate"))
            .header(ORIGIN, &origin)
            .header(CONTENT_TYPE, "application/json")
            .body(r#"{"expected_revision":0}"#)
            .send()
            .await?
            .error_for_status()?,
    )
    .await?;
    let radarr_key = radarr_issued["key"].as_str().unwrap();
    assert_eq!(
        client
            .get(format!("{origin}/radarr/api/v3/system/status"))
            .header("x-api-key", radarr_key)
            .send()
            .await?
            .status(),
        200
    );
    Ok(())
}

#[tokio::test]
async fn disabled_for_local_addresses_bypasses_lan_and_enforces_remote_and_v3() -> Result<(), Error>
{
    let scratch = Scratch::new("local-bypass");
    let db_path = scratch.0.join("db");
    let db = Arc::new(Database::open_local(&db_path).await?);
    let config = HostConfig::from_values_with_trusted_networks(
        None,
        Some("127.0.0.1,localhost,library.example"),
        Some("127.0.0.1/32"),
    )?
    .with_auth_required(AuthRequired::DisabledForLocalAddresses)
    .with_api_keys(Some(SONARR_KEY), Some(RADARR_KEY))?;
    let (origin, _server) = start_host(db, config).await;
    let client = plain_client();

    // Fresh install keeps local administrator enrollment reachable before bypassing login.
    let pre = json_body(
        client
            .get(format!("{origin}/api/v1/auth/status"))
            .send()
            .await?,
    )
    .await?;
    assert_eq!(pre["configured"], false);
    assert_eq!(pre["authenticated"], false);
    assert_eq!(
        client
            .get(format!("{origin}/api/v1/movies"))
            .send()
            .await?
            .status(),
        401
    );

    let setup_token = std::fs::read_to_string(db_path.with_added_extension("setup"))?;
    let setup = client
        .post(format!("{origin}/api/v1/auth/setup"))
        .header(ORIGIN, &origin)
        .header(CONTENT_TYPE, "application/json")
        .body(
            json!({"username":"owner","password":PASSWORD,"setup_token":setup_token.trim()})
                .to_string(),
        )
        .send()
        .await?;
    assert_eq!(setup.status(), 200);

    // Configured trusted proxy peer (127.0.0.1/32) omitting forwarding headers MUST fail closed
    // so remote traffic behind a proxy that drops headers cannot inherit local bypass.
    let unforwarded = json_body(
        client
            .get(format!("{origin}/api/v1/auth/status"))
            .send()
            .await?,
    )
    .await?;
    assert_eq!(unforwarded["configured"], true);
    assert_eq!(unforwarded["authenticated"], false);
    assert_eq!(
        client
            .get(format!("{origin}/api/v1/movies"))
            .send()
            .await?
            .status(),
        401
    );

    // With a consumed trusted forwarding hop to a local IP, bypass activates (session=false);
    // V3 still strictly demands scoped API keys.
    let post = json_body(
        client
            .get(format!("{origin}/api/v1/auth/status"))
            .header("Forwarded", "for=10.0.0.5;host=library.example;proto=http")
            .send()
            .await?,
    )
    .await?;
    assert_eq!(post["configured"], true);
    assert_eq!(post["authenticated"], true);
    assert_eq!(post["session"], false);
    assert_eq!(post["username"], "owner");
    assert_eq!(
        client
            .get(format!("{origin}/sonarr/api/v3/system/status"))
            .header("Forwarded", "for=10.0.0.5;host=library.example;proto=http")
            .send()
            .await?
            .status(),
        401
    );
    assert_eq!(
        client
            .get(format!("{origin}/sonarr/api/v3/system/status"))
            .header("Forwarded", "for=10.0.0.5;host=library.example;proto=http")
            .header("x-api-key", SONARR_KEY)
            .send()
            .await?
            .status(),
        200
    );

    // Trusted proxy forwarding local addresses bypasses login; public & CGNAT require login.
    for local_ip in [
        "10.0.0.5",
        "172.16.4.1",
        "192.168.1.50",
        "169.254.1.9",
        "[fd00::1]",
        "[::ffff:192.168.1.50]",
    ] {
        let r = client
            .get(format!("{origin}/api/v1/movies"))
            .header(
                "Forwarded",
                format!(r#"for="{local_ip}";host=library.example;proto=http"#),
            )
            .send()
            .await?;
        assert_eq!(r.status(), 200, "local {local_ip}");
    }
    for remote_ip in ["192.0.2.10", "203.0.113.5", "100.64.0.1", "[2001:db8::1]"] {
        let r = client
            .get(format!("{origin}/api/v1/movies"))
            .header(
                "Forwarded",
                format!(r#"for="{remote_ip}";host=library.example;proto=https"#),
            )
            .send()
            .await?;
        assert_eq!(r.status(), 401, "remote {remote_ip}");
    }

    // A remote client can sign in normally with Forms using the enrolled account.
    let login = client
        .post(format!("{origin}/api/v1/auth/login"))
        .header(ORIGIN, "https://library.example")
        .header(
            "Forwarded",
            "for=203.0.113.5;host=library.example;proto=https",
        )
        .header(CONTENT_TYPE, "application/json")
        .body(json!({"username":"owner","password":PASSWORD}).to_string())
        .send()
        .await?;
    assert_eq!(login.status(), 200);
    let cookie = login.headers()[SET_COOKIE]
        .to_str()?
        .split(';')
        .next()
        .unwrap()
        .to_owned();
    let login_body = json_body(login).await?;
    assert_eq!(login_body["session"], true);
    let csrf = login_body["csrf_token"].as_str().unwrap().to_owned();
    let authed = client
        .get(format!("{origin}/api/v1/movies"))
        .header(
            "Forwarded",
            "for=203.0.113.5;host=library.example;proto=https",
        )
        .header(COOKIE, &cookie)
        .header("x-csrf-token", &csrf)
        .send()
        .await?;
    assert_eq!(authed.status(), 200);

    // Unconfigured proxy on loopback sending X-Forwarded-For MUST fail closed (no bypass)
    // even after administrator enrollment has enabled local bypass for plain loopback requests.
    let scratch2 = Scratch::new("untrusted-proxy-bypass");
    let db2_path = scratch2.0.join("db");
    let db2 = Arc::new(Database::open_local(&db2_path).await?);
    let cfg2 = HostConfig::from_values(None, None)?
        .with_auth_required(AuthRequired::DisabledForLocalAddresses);
    let (origin2, _srv2) = start_host(db2, cfg2).await;
    let setup2_token = std::fs::read_to_string(db2_path.with_added_extension("setup"))?;
    let setup2 = client
        .post(format!("{origin2}/api/v1/auth/setup"))
        .header(ORIGIN, &origin2)
        .header(CONTENT_TYPE, "application/json")
        .body(
            json!({"username":"owner","password":PASSWORD,"setup_token":setup2_token.trim()})
                .to_string(),
        )
        .send()
        .await?;
    assert_eq!(setup2.status(), 200);
    let direct = json_body(
        client
            .get(format!("{origin2}/api/v1/auth/status"))
            .send()
            .await?,
    )
    .await?;
    assert_eq!(direct["authenticated"], true);
    assert_eq!(direct["session"], false);
    assert_eq!(
        client
            .get(format!("{origin2}/api/v1/movies"))
            .send()
            .await?
            .status(),
        200
    );
    let spoofed = client
        .get(format!("{origin2}/api/v1/movies"))
        .header("x-forwarded-for", "203.0.113.9")
        .send()
        .await?;
    assert_eq!(spoofed.status(), 401);
    Ok(())
}

#[tokio::test]
async fn url_base_prefix_mismatch_returns_307_preserving_path_method_and_query() -> Result<(), Error>
{
    let scratch = Scratch::new("url-base-307");
    let db = Arc::new(Database::open_local(scratch.0.join("db")).await?);
    let cfg = HostConfig::from_values(None, None)?
        .with_url_base("/media/tools")?
        .with_api_keys(Some(SONARR_KEY), Some(RADARR_KEY))?;
    let (origin, _srv) = start_host(db, cfg).await;
    let client = plain_client();

    for (method, path, expected_location) in [
        ("GET", "/", "/media/tools/"),
        (
            "HEAD",
            "/api/v1/config/host",
            "/media/tools/api/v1/config/host",
        ),
        (
            "GET",
            "/sonarr/api/v3/series?includeSeasonImages=true",
            "/media/tools/sonarr/api/v3/series?includeSeasonImages=true",
        ),
        (
            "POST",
            "/radarr/api/v3/command?x=1",
            "/media/tools/radarr/api/v3/command?x=1",
        ),
        (
            "GET",
            "/media/toolset/api/v1/config/host",
            "/media/tools/media/toolset/api/v1/config/host",
        ),
        // Leading double-slash must stay anchored beneath UrlBase, never an open redirect.
        (
            "GET",
            "//evil.example/steal",
            "/media/tools//evil.example/steal",
        ),
    ] {
        let r = client
            .request(method.parse().unwrap(), format!("{origin}{path}"))
            .send()
            .await?;
        assert_eq!(
            r.status(),
            StatusCode::TEMPORARY_REDIRECT,
            "{method} {path}"
        );
        assert_eq!(r.headers()[LOCATION], expected_location, "{method} {path}");
        assert_eq!(r.headers()[CACHE_CONTROL], "no-store", "{method} {path}");
    }

    // Double-prefixed paths match the prefix and strip to an unknown inner path (404).
    assert_eq!(
        client
            .get(format!(
                "{origin}/media/tools/media/tools/api/v1/config/host"
            ))
            .send()
            .await?
            .status(),
        404
    );
    // Matching UrlBase reaches the mounted API-only V3 routes cleanly.
    assert_eq!(
        client
            .get(format!("{origin}/media/tools/sonarr/api/v3/system/status"))
            .header("x-api-key", SONARR_KEY)
            .send()
            .await?
            .status(),
        200
    );
    Ok(())
}
