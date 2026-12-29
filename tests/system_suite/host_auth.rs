//! Host authentication: the operator boundary around application keys, session lifetime,
//! sign-in limits and cookie scope. Shares the real installed-identity fixture with
//! `application_credentials`.
use super::application_credentials::{Fixture, Scratch, value};
use hrrdarr::backup;
use reqwest::{
    Method, StatusCode,
    header::{COOKIE, ORIGIN},
};
use serde_json::json;

fn scratch(name: &str) -> (Scratch, std::path::PathBuf) {
    let root =
        Scratch(std::env::temp_dir().join(format!("hrrdarr-{name}-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir(&root.0).unwrap();
    let path = root.0.join("library.db");
    (root, path)
}

/// A backup holds the administrator's password hash. Downloading one and staging a restore
/// would let a native key install its own administrator, so both need the signed-in operator.
#[tokio::test]
async fn a_native_key_alone_never_reads_or_replaces_backups() {
    let (_root, path) = scratch("key-backup");
    let server = Fixture::start(&path).await;
    let admin = server.admin(Some(&path)).await;
    let key = server.issue(&admin, "native", 0).await;
    let backup = backup::create_backup(
        &server.db,
        backup::BackupType::Manual,
        backup::BackupLimits::command(),
    )
    .await
    .unwrap();
    let id = &backup.backup.id;
    let keyed = |method: Method, path: String| {
        server
            .client
            .request(method, format!("{}{path}", server.origin))
            .header(ORIGIN, &server.origin)
            .header("x-api-key", &key)
            .header("content-type", "application/json")
    };
    let refused = [
        (
            Method::GET,
            format!("/api/v1/system/backups/{id}/download"),
            String::new(),
        ),
        (
            Method::POST,
            format!("/api/v1/system/backups/{id}/restore"),
            "{}".into(),
        ),
        (
            Method::DELETE,
            format!("/api/v1/system/backups/{id}"),
            String::new(),
        ),
        (
            Method::POST,
            "/api/v1/system/restore/upload".into(),
            "not an archive".into(),
        ),
        (
            Method::DELETE,
            "/api/v1/system/restore".into(),
            String::new(),
        ),
        (
            Method::POST,
            "/api/v1/system/backup-commands".into(),
            "{}".into(),
        ),
        (
            Method::PUT,
            "/api/v1/system/backup-settings".into(),
            json!({"revision":1,"folder":null,"interval_days":7,"retention_days":28}).to_string(),
        ),
    ];
    for (method, path, body) in &refused {
        let response = keyed(method.clone(), path.clone())
            .body(body.clone())
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::FORBIDDEN, "{method} {path}");
        assert_eq!(value_of(response).await["error"]["code"], "request_refused");
    }
    // Nothing was staged, removed or changed by the refused requests.
    let pending = value(
        keyed(Method::GET, "/api/v1/system/restore".into())
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(pending["pending"], serde_json::Value::Null);
    // Listing stays available to automation (names, not contents) and still has the archive.
    let listed = value(
        keyed(Method::GET, "/api/v1/system/backups".into())
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert!(listed.to_string().contains(id.as_str()));
    // The same key alongside the signed-in operator downloads the archive.
    let download = keyed(Method::GET, format!("/api/v1/system/backups/{id}/download"))
        .header(COOKIE, &admin.cookie)
        .header("x-csrf-token", &admin.csrf)
        .send()
        .await
        .unwrap();
    assert_eq!(download.status(), StatusCode::OK);
    assert!(!download.bytes().await.unwrap().is_empty());
    // A session on its own downloads it too.
    let session = server
        .get(&format!("/api/v1/system/backups/{id}/download"))
        .header(COOKIE, &admin.cookie)
        .header("x-csrf-token", &admin.csrf)
        .send()
        .await
        .unwrap();
    assert_eq!(session.status(), StatusCode::OK);
}

async fn value_of(response: reqwest::Response) -> serde_json::Value {
    serde_json::from_slice(&response.bytes().await.unwrap()).unwrap()
}

/// V3 `ResetApiKey` replaces only that application's key, needs the signed-in operator as well as
/// the key, shows the new key once, and the old key stops working at once and after a restart.
#[tokio::test]
async fn v3_reset_api_key_needs_the_operator_and_replaces_only_its_own_key() {
    let (_root, path) = scratch("v3-reset");
    let server = Fixture::start(&path).await;
    let admin = server.admin(Some(&path)).await;
    let mut keys = std::collections::BTreeMap::new();
    let mut retired = vec![];
    for app in ["native", "sonarr", "radarr"] {
        keys.insert(app, server.issue(&admin, app, 0).await);
    }
    let status = |server: &Fixture, app: &str, key: &str| {
        let path = match app {
            "native" => "/api/v1/config/host".to_owned(),
            app => format!("/{app}/api/v3/system/status"),
        };
        server.get(&path).header("x-api-key", key).send()
    };
    let command = |server: &Fixture, app: &str, key: &str, body: serde_json::Value| {
        server
            .post(&format!("/{app}/api/v3/command"), body)
            .header("x-api-key", key)
    };
    for app in ["sonarr", "radarr"] {
        let old = keys[app].clone();
        let reset = json!({"name":"ResetApiKey"});
        // The key alone is refused, and so is the operator without Origin.
        let alone = command(&server, app, &old, reset.clone())
            .send()
            .await
            .unwrap();
        assert_eq!(alone.status(), StatusCode::FORBIDDEN, "{app}");
        let no_origin = server
            .client
            .post(format!("{}/{app}/api/v3/command", server.origin))
            .header("x-api-key", &old)
            .header(COOKIE, &admin.cookie)
            .header("x-csrf-token", &admin.csrf)
            .header("content-type", "application/json")
            .body(reset.to_string())
            .send()
            .await
            .unwrap();
        assert_eq!(no_origin.status(), StatusCode::FORBIDDEN, "{app}");
        // A V3 backup needs the operator for the same reason.
        let backup = json!({"name":"Backup"});
        let alone = command(&server, app, &old, backup.clone()).send().await;
        assert_eq!(alone.unwrap().status(), StatusCode::FORBIDDEN, "{app}");
        let started = command(&server, app, &old, backup)
            .header(COOKIE, &admin.cookie)
            .header("x-csrf-token", &admin.csrf)
            .send()
            .await
            .unwrap();
        assert_eq!(started.status(), StatusCode::CREATED, "{app}");
        assert_eq!(value_of(started).await["name"], "Backup");
        // Extra fields are refused before anything changes.
        let extra = command(
            &server,
            app,
            &old,
            json!({"name":"ResetApiKey","apiKey":"mine"}),
        )
        .header(COOKIE, &admin.cookie)
        .header("x-csrf-token", &admin.csrf)
        .send()
        .await
        .unwrap();
        assert_eq!(extra.status(), StatusCode::BAD_REQUEST, "{app}");
        assert_eq!(
            status(&server, app, &old).await.unwrap().status(),
            StatusCode::OK
        );
        // With the operator, the command completes and carries the new key once.
        let done = command(&server, app, &old, json!({"name":"resetApiKey"}))
            .header(COOKIE, &admin.cookie)
            .header("x-csrf-token", &admin.csrf)
            .send()
            .await
            .unwrap();
        assert_eq!(done.status(), StatusCode::CREATED, "{app}");
        assert_eq!(done.headers()["cache-control"], "no-store");
        let done = value_of(done).await;
        assert_eq!(done["name"], "ResetApiKey");
        assert_eq!(done["status"], "completed");
        assert_eq!(done["result"], "successful");
        let new = done["body"]["apiKey"].as_str().unwrap().to_owned();
        assert_eq!(new.len(), 32);
        assert_ne!(new, old);
        assert_eq!(
            status(&server, app, &old).await.unwrap().status(),
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            status(&server, app, &new).await.unwrap().status(),
            StatusCode::OK
        );
        retired.push((app, old));
        keys.insert(app, new);
    }
    // Each reset touched only its own application; native keys have no V3 command.
    assert_eq!(
        status(&server, "native", &keys["native"])
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    let listed = value(
        server
            .get("/api/v1/auth/keys")
            .header(COOKIE, &admin.cookie)
            .header("x-csrf-token", &admin.csrf)
            .send()
            .await
            .unwrap(),
    )
    .await;
    let revisions: Vec<_> = listed["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| {
            (
                i["application"].as_str().unwrap().to_owned(),
                i["revision"].as_i64().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        revisions,
        [
            ("native".into(), 1),
            ("radarr".into(), 2),
            ("sonarr".into(), 2)
        ]
    );
    // The replacement keys, and only they, survive a restart.
    server.shutdown().await;
    let server = Fixture::start(&path).await;
    for (app, key) in &keys {
        assert_eq!(
            status(&server, app, key).await.unwrap().status(),
            StatusCode::OK,
            "{app}"
        );
    }
    for (app, key) in &retired {
        let response = status(&server, app, key).await.unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED, "{app}");
    }
}

struct Session {
    cookie: String,
    csrf: String,
}

async fn sign_in(server: &Fixture, client: &str, password: &str) -> Result<Session, StatusCode> {
    sign_in_as(server, client, "owner", password).await
}

async fn sign_in_as(
    server: &Fixture,
    client: &str,
    username: &str,
    password: &str,
) -> Result<Session, StatusCode> {
    sign_in_with(server, client, username, password, false).await
}

async fn sign_in_for(
    server: &Fixture,
    client: &str,
    password: &str,
    keep: bool,
) -> Result<Session, StatusCode> {
    sign_in_with(server, client, "owner", password, keep).await
}

async fn sign_in_with(
    server: &Fixture,
    client: &str,
    username: &str,
    password: &str,
    keep: bool,
) -> Result<Session, StatusCode> {
    let response = server
        .post(
            "/api/v1/auth/login",
            json!({"username":username,"password":password,"keep":keep}),
        )
        .header("x-forwarded-for", client)
        .send()
        .await
        .unwrap();
    if response.status() != StatusCode::OK {
        let status = response.status();
        let body = value_of(response).await;
        // Refusals never echo the attempt.
        assert!(!body.to_string().contains(password));
        return Err(status);
    }
    let cookie = response.headers()[reqwest::header::SET_COOKIE]
        .to_str()
        .unwrap()
        .to_owned();
    let csrf = value(response).await["csrf_token"]
        .as_str()
        .unwrap()
        .to_owned();
    Ok(Session {
        cookie: cookie.split(';').next().unwrap().to_owned(),
        csrf,
    })
}

async fn signed_in(server: &Fixture, session: &Session) -> StatusCode {
    server
        .get("/api/v1/config/host")
        .header(COOKIE, &session.cookie)
        .header("x-csrf-token", &session.csrf)
        .send()
        .await
        .unwrap()
        .status()
}

fn trusted_loopback() -> hrrdarr::host::HostConfig {
    hrrdarr::host::HostConfig::from_values_with_trusted_networks(None, None, Some("127.0.0.1/32"))
        .unwrap()
}

const PASSWORD: &str = "test only password";

/// A session ends when its lifetime does, without a restart or a logout, and its cookie never
/// outlives it.
#[tokio::test]
async fn a_session_ends_when_its_lifetime_does() {
    let (_root, path) = scratch("session-expiry");
    let host = hrrdarr::host::HostConfig::from_values(None, None)
        .unwrap()
        .with_session_limits(2, 2);
    let server = Fixture::with_host(&path, host).await;
    server.admin(Some(&path)).await;
    let response = server
        .post(
            "/api/v1/auth/login",
            json!({"username":"owner","password":PASSWORD}),
        )
        .send()
        .await
        .unwrap();
    let cookie = response.headers()[reqwest::header::SET_COOKIE]
        .to_str()
        .unwrap()
        .to_owned();
    assert!(cookie.contains("; Max-Age=2;"), "{cookie}");
    let session = Session {
        cookie: cookie.split(';').next().unwrap().to_owned(),
        csrf: value(response).await["csrf_token"]
            .as_str()
            .unwrap()
            .to_owned(),
    };
    assert_eq!(signed_in(&server, &session).await, StatusCode::OK);
    // Activity does not carry a session past its maximum age.
    tokio::time::sleep(std::time::Duration::from_millis(2_300)).await;
    assert_eq!(signed_in(&server, &session).await, StatusCode::UNAUTHORIZED);
    let status = value(
        server
            .get("/api/v1/auth/status")
            .header(COOKIE, &session.cookie)
            .header("x-csrf-token", &session.csrf)
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(status["authenticated"], false);
    assert_eq!(status["csrf_token"], serde_json::Value::Null);
}

/// One client spending its sign-in attempts never locks the operator out from elsewhere.
/// IPv6 clients share a budget per /64.
#[tokio::test]
async fn sign_in_attempts_are_limited_per_client() {
    let (_root, path) = scratch("attempts");
    let server = Fixture::with_host(&path, trusted_loopback()).await;
    server.admin(Some(&path)).await;
    for client in ["192.0.2.10", "2001:db8::1"] {
        for _ in 0..12 {
            assert_eq!(
                sign_in(&server, client, "wrong password!!").await.err(),
                Some(StatusCode::UNAUTHORIZED),
                "{client}"
            );
        }
        // Spent: even the right password waits out the window.
        assert_eq!(
            sign_in(&server, client, PASSWORD).await.err(),
            Some(StatusCode::TOO_MANY_REQUESTS),
            "{client}"
        );
    }
    assert_eq!(
        sign_in(&server, "2001:db8::2", PASSWORD).await.err(),
        Some(StatusCode::TOO_MANY_REQUESTS),
        "same /64"
    );
    for client in ["192.0.2.11", "2001:db8:0:1::1", "127.0.0.1"] {
        let session = sign_in(&server, client, PASSWORD).await.unwrap();
        assert_eq!(
            signed_in(&server, &session).await,
            StatusCode::OK,
            "{client}"
        );
    }
}

/// Past 32 sessions the oldest is signed out; the others stay signed in.
#[tokio::test]
async fn the_oldest_session_is_signed_out_past_the_cap() {
    let (_root, path) = scratch("session-cap");
    let server = Fixture::with_host(&path, trusted_loopback()).await;
    server.admin(Some(&path)).await;
    let mut sessions = vec![];
    for n in 0..33 {
        // Spread over clients to stay inside each client's attempt budget.
        let client = format!("192.0.2.{}", 20 + n / 11);
        sessions.push(sign_in(&server, &client, PASSWORD).await.unwrap());
    }
    // The setup session above was the first; it and the first sign-in are gone.
    assert_eq!(
        signed_in(&server, &sessions[0]).await,
        StatusCode::UNAUTHORIZED
    );
    for session in &sessions[1..] {
        assert_eq!(signed_in(&server, session).await, StatusCode::OK);
    }
}

/// The session cookie is `Secure` when the effective scheme is https, and only then.
#[tokio::test]
async fn the_session_cookie_is_secure_over_https() {
    let (_root, path) = scratch("secure-cookie");
    let server = Fixture::with_host(&path, trusted_loopback()).await;
    server.admin(Some(&path)).await;
    let authority = server.origin.trim_start_matches("http://").to_owned();
    for (scheme, secure) in [("http", false), ("https", true)] {
        let response = server
            .client
            .post(format!("{}/api/v1/auth/login", server.origin))
            .header(ORIGIN, format!("{scheme}://{authority}"))
            .header("x-forwarded-for", "192.0.2.40")
            .header("x-forwarded-proto", scheme)
            .header("content-type", "application/json")
            .body(json!({"username":"owner","password":PASSWORD}).to_string())
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK, "{scheme}");
        let cookie = response.headers()[reqwest::header::SET_COOKIE]
            .to_str()
            .unwrap()
            .to_owned();
        assert!(cookie.contains("; HttpOnly; SameSite=Strict"), "{cookie}");
        assert_eq!(cookie.ends_with("; Secure"), secure, "{cookie}");
    }
}

/// The administrator can change the username and password while signed in. It takes the current
/// password, shares the sign-in budget and ends every other session (#395).
#[tokio::test]
async fn a_signed_in_administrator_changes_the_account() {
    const NEXT: &str = "another test password";
    let (_root, path) = scratch("account-change");
    let server = Fixture::with_host(&path, trusted_loopback()).await;
    server.admin(Some(&path)).await;
    let here = sign_in(&server, "192.0.2.50", PASSWORD).await.unwrap();
    let elsewhere = sign_in(&server, "192.0.2.51", PASSWORD).await.unwrap();
    let change = async |session: Option<&Session>, client: &str, body: serde_json::Value| {
        let mut request = server
            .post("/api/v1/auth/account", body)
            .header("x-forwarded-for", client);
        if let Some(session) = session {
            request = request
                .header(COOKIE, &session.cookie)
                .header("x-csrf-token", &session.csrf);
        }
        let response = request.send().await.unwrap();
        (response.status(), value_of(response).await)
    };
    let body =
        |current: &str| json!({"current_password":current,"username":"keeper","new_password":NEXT});

    // Refusals leave the account and both sessions alone.
    let (code, _) = change(None, "192.0.2.50", body(PASSWORD)).await;
    assert_eq!(code, StatusCode::UNAUTHORIZED);
    let (code, answer) = change(Some(&here), "192.0.2.50", body("wrong password!!")).await;
    assert_eq!(code, StatusCode::FORBIDDEN);
    assert_eq!(answer["error"]["code"], "wrong_password", "{answer}");
    for (username, password) in [("", NEXT), (" keeper", NEXT), ("keeper", "short")] {
        let input =
            json!({"current_password":PASSWORD,"username":username,"new_password":password});
        let (code, answer) = change(Some(&here), "192.0.2.50", input).await;
        assert_eq!(code, StatusCode::BAD_REQUEST, "{answer}");
    }
    let nothing = json!({"current_password":PASSWORD});
    let (code, answer) = change(Some(&here), "192.0.2.50", nothing).await;
    assert_eq!(code, StatusCode::BAD_REQUEST, "{answer}");
    let keyed = server
        .post("/api/v1/auth/account", body(PASSWORD))
        .header("x-api-key", "0".repeat(32))
        .send()
        .await
        .unwrap();
    assert_eq!(keyed.status(), StatusCode::FORBIDDEN);
    // Guessing the current password spends the client's sign-in attempts.
    for _ in 0..12 {
        let (code, _) = change(Some(&here), "192.0.2.52", body("wrong password!!")).await;
        assert_eq!(code, StatusCode::FORBIDDEN);
    }
    let (code, _) = change(Some(&here), "192.0.2.52", body(PASSWORD)).await;
    assert_eq!(code, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(signed_in(&server, &elsewhere).await, StatusCode::OK);

    let (code, answer) = change(Some(&here), "192.0.2.50", body(PASSWORD)).await;
    assert_eq!(code, StatusCode::OK, "{answer}");
    assert_eq!(answer["username"], "keeper");
    assert_eq!(answer["csrf_token"], here.csrf);
    assert_eq!(signed_in(&server, &here).await, StatusCode::OK);
    assert_eq!(
        signed_in(&server, &elsewhere).await,
        StatusCode::UNAUTHORIZED
    );

    // The new name is what the database holds, not only what the answer says.
    assert_eq!(
        sign_in(&server, "192.0.2.54", NEXT).await.err(),
        Some(StatusCode::UNAUTHORIZED)
    );
    assert!(
        sign_in_as(&server, "192.0.2.54", "keeper", NEXT)
            .await
            .is_ok()
    );

    // Only the password: a tab that still shows the old name must not bring it back.
    const THIRD: &str = "a third test password";
    let input = json!({"current_password":NEXT,"new_password":THIRD});
    let (code, answer) = change(Some(&here), "192.0.2.50", input).await;
    assert_eq!(code, StatusCode::OK, "{answer}");
    assert_eq!(answer["username"], "keeper");
    assert!(
        sign_in_as(&server, "192.0.2.54", "keeper", THIRD)
            .await
            .is_ok()
    );

    // Only the name: the password stays.
    let rename = json!({"current_password":THIRD,"username":"owner"});
    let (code, answer) = change(Some(&here), "192.0.2.50", rename).await;
    assert_eq!(code, StatusCode::OK, "{answer}");
    server.shutdown().await;
    let server = Fixture::with_host(&path, trusted_loopback()).await;
    assert_eq!(
        sign_in(&server, "192.0.2.53", PASSWORD).await.err(),
        Some(StatusCode::UNAUTHORIZED)
    );
    assert!(sign_in(&server, "192.0.2.53", THIRD).await.is_ok());
}

/// Requests keep a session alive past its idle limit, until its maximum age (#461).
#[tokio::test]
async fn activity_extends_a_session() {
    let (_root, path) = scratch("session-activity");
    let host = hrrdarr::host::HostConfig::from_values_with_trusted_networks(
        None,
        None,
        Some("127.0.0.1/32"),
    )
    .unwrap()
    .with_session_limits(3, 60);
    let server = Fixture::with_host(&path, host).await;
    server.admin(Some(&path)).await;
    let used = sign_in(&server, "192.0.2.60", PASSWORD).await.unwrap();
    let idle = sign_in(&server, "192.0.2.60", PASSWORD).await.unwrap();
    for _ in 0..5 {
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        assert_eq!(signed_in(&server, &used).await, StatusCode::OK);
    }
    assert_eq!(signed_in(&server, &idle).await, StatusCode::UNAUTHORIZED);
}

/// A kept session survives a restart. Each way of ending sessions ends it for good (#461).
#[tokio::test]
async fn kept_sessions_survive_a_restart_until_they_are_ended() {
    let (_root, path) = scratch("session-kept");
    let restart = async |server: Fixture| {
        server.shutdown().await;
        Fixture::with_host(&path, trusted_loopback()).await
    };
    let act = async |server: &Fixture, session: &Session, path: &str, body: serde_json::Value| {
        let response = server
            .post(path, body)
            .header(COOKIE, &session.cookie)
            .header("x-csrf-token", &session.csrf)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK, "{path}");
    };
    let server = Fixture::with_host(&path, trusted_loopback()).await;
    server.admin(Some(&path)).await;
    let short = sign_in(&server, "192.0.2.70", PASSWORD).await.unwrap();
    let mut kept = vec![];
    for _ in 0..3 {
        kept.push(
            sign_in_for(&server, "192.0.2.70", PASSWORD, true)
                .await
                .unwrap(),
        );
    }
    // Neither credential is stored.
    let c = server.db.connect().await.unwrap();
    let mut rows = c
        .query(
            "SELECT token_digest||proof_digest FROM administrator_sessions",
            (),
        )
        .await
        .unwrap();
    while let Some(row) = rows.next().await.unwrap() {
        let stored: String = row.get(0).unwrap();
        for session in &kept {
            let (_, token) = session.cookie.split_once('=').unwrap();
            assert!(!stored.contains(token) && !stored.contains(&session.csrf));
        }
    }
    drop((rows, c));

    let server = restart(server).await;
    assert_eq!(signed_in(&server, &short).await, StatusCode::UNAUTHORIZED);
    for session in &kept {
        assert_eq!(signed_in(&server, session).await, StatusCode::OK);
    }
    // The cookie alone still opens nothing.
    let bare = Session {
        cookie: kept[0].cookie.clone(),
        csrf: "0".repeat(64),
    };
    assert_eq!(signed_in(&server, &bare).await, StatusCode::UNAUTHORIZED);

    act(&server, &kept[0], "/api/v1/auth/logout", json!({})).await;
    let server = restart(server).await;
    assert_eq!(signed_in(&server, &kept[0]).await, StatusCode::UNAUTHORIZED);
    assert_eq!(signed_in(&server, &kept[1]).await, StatusCode::OK);

    let change = json!({"current_password":PASSWORD,"username":"owner","new_password":"another test password"});
    act(&server, &kept[1], "/api/v1/auth/account", change).await;
    let server = restart(server).await;
    assert_eq!(signed_in(&server, &kept[1]).await, StatusCode::OK);
    assert_eq!(signed_in(&server, &kept[2]).await, StatusCode::UNAUTHORIZED);

    let elsewhere = sign_in(&server, "192.0.2.71", "another test password")
        .await
        .unwrap();
    act(
        &server,
        &elsewhere,
        "/api/v1/auth/logout-everywhere",
        json!({}),
    )
    .await;
    let server = restart(server).await;
    for session in [&kept[1], &elsewhere] {
        assert_eq!(signed_in(&server, session).await, StatusCode::UNAUTHORIZED);
    }

    // Too long unused, or too old, or signed in by an external identity that is gone.
    let mut server = server;
    for change in [
        "used_at=used_at-30*86400",
        "created_at=created_at-180*86400",
        "external_identity=token_digest",
    ] {
        let session = sign_in_for(&server, "192.0.2.72", "another test password", true)
            .await
            .unwrap();
        let c = server.db.connect().await.unwrap();
        let sql = format!("UPDATE administrator_sessions SET {change}");
        assert_eq!(c.execute(&sql, ()).await.unwrap(), 1);
        drop(c);
        server = restart(server).await;
        assert_eq!(
            signed_in(&server, &session).await,
            StatusCode::UNAUTHORIZED,
            "{change}"
        );
    }
}

/// A restored backup must not bring back sessions, and neither may a local reset (#461).
#[tokio::test]
async fn a_restore_and_a_reset_end_kept_sessions() {
    let (_root, path) = scratch("session-restore");
    let server = Fixture::start(&path).await;
    server.admin(Some(&path)).await;
    let keep = async |server: &Fixture| {
        sign_in_for(server, "127.0.0.1", PASSWORD, true)
            .await
            .unwrap()
    };
    let session = keep(&server).await;
    let backup = hrrdarr::backup::create_backup(
        &server.db,
        hrrdarr::backup::BackupType::Manual,
        hrrdarr::backup::BackupLimits::command(),
    )
    .await
    .unwrap();
    let staged = server
        .post(
            &format!("/api/v1/system/backups/{}/restore", backup.backup.id),
            json!({}),
        )
        .header(COOKIE, &session.cookie)
        .header("x-csrf-token", &session.csrf)
        .send()
        .await
        .unwrap();
    assert_eq!(staged.status(), StatusCode::ACCEPTED);
    server.shutdown().await;
    assert!(matches!(
        hrrdarr::backup::apply_pending_restore(&path).await.unwrap(),
        hrrdarr::backup::RestoreOutcome::Applied { .. }
    ));
    let server = Fixture::start(&path).await;
    assert_eq!(signed_in(&server, &session).await, StatusCode::UNAUTHORIZED);

    let session = keep(&server).await;
    server.shutdown().await;
    let issued = std::process::Command::new(env!("CARGO_BIN_EXE_hrrdarr"))
        .env_clear()
        .arg("issue-admin-reset")
        .arg(&path)
        .output()
        .unwrap();
    assert!(issued.status.success());
    let token = std::fs::read_to_string(path.with_added_extension("reset")).unwrap();
    let server = Fixture::start(&path).await;
    assert_eq!(signed_in(&server, &session).await, StatusCode::OK);
    let reset = server
        .post(
            "/api/v1/auth/reset",
            json!({"setup_token":token.trim(),"username":"owner","password":PASSWORD}),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(reset.status(), StatusCode::OK);
    assert_eq!(signed_in(&server, &session).await, StatusCode::UNAUTHORIZED);
    server.shutdown().await;
    let server = Fixture::start(&path).await;
    assert_eq!(signed_in(&server, &session).await, StatusCode::UNAUTHORIZED);
}
