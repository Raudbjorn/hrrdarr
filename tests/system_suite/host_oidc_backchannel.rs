//! Resilience and race-condition coverage for OIDC Back-Channel Logout 1.0:
//! restart SID persistence, DB-failure JTI release/retry, in-flight sign-in
//! logout ordering, and client disconnect mid-revocation.
use super::host_tls_oidc::{
    CA_DER, PASSWORD, Scratch, assert_session_status, json_body, oidc_sign_in, plain_client,
    sign_jwt, start_host, start_oidc_idp,
};
use hrrdarr::{
    db::{Database, Error},
    host::{HostConfig, auth::AuthMethod},
};
use reqwest::{
    StatusCode,
    header::{CACHE_CONTROL, CONTENT_TYPE, COOKIE, HOST, LOCATION, ORIGIN, SET_COOKIE},
};
use serde_json::json;
use std::{sync::Arc, time::Duration};

fn oidc_host_cfg(issuer: &str) -> HostConfig {
    HostConfig::from_values_with_trusted_networks(
        None,
        Some("127.0.0.1,localhost,library.test"),
        Some("127.0.0.1/32"),
    )
    .unwrap()
    .for_installed_ui()
    .with_oidc_for_test(
        issuer,
        "https://library.test",
        "hrrdarr-client",
        "fixture-client-secret",
        "operator-sub",
        CA_DER.to_vec(),
    )
    .unwrap()
}

async fn enroll_owner(
    client: &reqwest::Client,
    origin: &str,
    db_path: &std::path::Path,
) -> Result<(), Error> {
    let setup_token = std::fs::read_to_string(db_path.with_added_extension("setup"))?;
    let setup = client
        .post(format!("{origin}/api/v1/auth/setup"))
        .header(ORIGIN, origin)
        .header(CONTENT_TYPE, "application/json")
        .body(
            json!({"username":"owner","password":PASSWORD,"setup_token":setup_token.trim()})
                .to_string(),
        )
        .send()
        .await?;
    assert_eq!(setup.status(), 200);
    Ok(())
}

#[tokio::test]
async fn oidc_backchannel_logout_survives_restart_and_retries_after_db_failure() -> Result<(), Error>
{
    let (idp, _idp_srv) = start_oidc_idp().await;
    let scratch = Scratch::new("backchannel-restart");
    let db_path = scratch.0.join("db");
    let db = Arc::new(Database::open_local(&db_path).await?);
    let client = plain_client();
    let (origin1, srv1) = start_host(db.clone(), oidc_host_cfg(&idp.issuer)).await;
    enroll_owner(&client, &origin1, &db_path).await?;
    let local_login = client
        .post(format!("{origin1}/api/v1/auth/login"))
        .header(ORIGIN, &origin1)
        .header(CONTENT_TYPE, "application/json")
        .body(json!({"username":"owner","password":PASSWORD,"keep":true}).to_string())
        .send()
        .await?;
    assert_eq!(local_login.status(), 200);
    let local_cookie = local_login.headers()[SET_COOKIE]
        .to_str()?
        .split(';')
        .next()
        .unwrap()
        .to_owned();
    let local_csrf = json_body(local_login).await?["csrf_token"]
        .as_str()
        .unwrap()
        .to_owned();
    let (oidc1_cookie, oidc1_csrf) = oidc_sign_in(&client, &origin1, &idp, "sid-one", true).await;
    let (oidc2_cookie, oidc2_csrf) = oidc_sign_in(&client, &origin1, &idp, "sid-two", true).await;
    drop(srv1);

    // Restart against the same DB: all three kept sessions restore, with OIDC SID digests intact.
    let (origin2, srv2) = start_host(db.clone(), oidc_host_cfg(&idp.issuer)).await;
    assert_session_status(&client, &origin2, &local_cookie, &local_csrf, 200).await?;
    assert_session_status(&client, &origin2, &oidc1_cookie, &oidc1_csrf, 200).await?;
    assert_session_status(&client, &origin2, &oidc2_cookie, &oidc2_csrf, 200).await?;

    let now = chrono::Utc::now().timestamp();
    let hdr = json!({"alg": "EdDSA", "typ": "logout+jwt", "kid": "idp-1"});
    let event = json!({"http://schemas.openid.net/event/backchannel-logout": {}});
    let post_logout = |token: &str| {
        client
            .post(format!("{origin2}/logout/backchannel"))
            .header(HOST, "library.test")
            .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(format!("logout_token={token}"))
            .send()
    };

    // Simulate a DB delete failure: endpoint returns 503 and releases jti so retry succeeds.
    let conn = db.connect().await?;
    conn.execute_batch(
        "CREATE TRIGGER fail_session_delete BEFORE DELETE ON administrator_sessions
         BEGIN SELECT RAISE(ABORT, 'simulated db outage'); END;",
    )
    .await?;
    let sid1_tok = sign_jwt(
        &idp.key,
        hdr.clone(),
        json!({"iss":idp.issuer,"aud":"hrrdarr-client","iat":now,"exp":now+300,"jti":"jti-retry-1","sid":"sid-one","events":event}),
    );
    let failed = post_logout(&sid1_tok).await?;
    assert_eq!(failed.status(), 503);
    assert_eq!(failed.headers()[CACHE_CONTROL], "no-store");
    assert_session_status(&client, &origin2, &oidc1_cookie, &oidc1_csrf, 200).await?;

    conn.execute_batch("DROP TRIGGER fail_session_delete;")
        .await?;
    // Retrying the exact same SID-only token after recovery revokes only oidc1.
    assert_eq!(post_logout(&sid1_tok).await?.status(), 200);
    assert_session_status(&client, &origin2, &oidc1_cookie, &oidc1_csrf, 401).await?;
    assert_session_status(&client, &origin2, &oidc2_cookie, &oidc2_csrf, 200).await?;
    assert_session_status(&client, &origin2, &local_cookie, &local_csrf, 200).await?;
    // Replaying the same token after successful revocation is rejected with 400.
    assert_eq!(post_logout(&sid1_tok).await?.status(), 400);

    // Targeted sub+sid logout after restart revokes only oidc2 and preserves local.
    let sid2_tok = sign_jwt(
        &idp.key,
        hdr.clone(),
        json!({"iss":idp.issuer,"aud":"hrrdarr-client","iat":now,"exp":now+300,"jti":"jti-sub-sid-2","sub":"operator-sub","sid":"sid-two","events":event}),
    );
    assert_eq!(post_logout(&sid2_tok).await?.status(), 200);
    assert_session_status(&client, &origin2, &oidc2_cookie, &oidc2_csrf, 401).await?;
    assert_session_status(&client, &origin2, &local_cookie, &local_csrf, 200).await?;
    // Subject-wide logout also completes cleanly and persists its jti marker across restarts.
    let sub_wide = sign_jwt(
        &idp.key,
        hdr,
        json!({"iss":idp.issuer,"aud":"hrrdarr-client","iat":now,"exp":now+3600,"jti":"jti-sub-wide-persist","sub":"operator-sub","events":event}),
    );
    assert_eq!(post_logout(&sub_wide).await?.status(), 200);
    let remaining: i64 = conn
        .query(
            "SELECT count(*) FROM administrator_sessions WHERE external_identity IS NOT NULL",
            (),
        )
        .await?
        .next()
        .await?
        .unwrap()
        .get(0)?;
    assert_eq!(remaining, 0);
    drop(srv2);

    // After another restart, a fresh OIDC session cannot be revoked by replaying the old
    // subject-wide logout token because `oidc_logout_jti` survives restarts.
    let (origin3, _srv3) = start_host(db.clone(), oidc_host_cfg(&idp.issuer)).await;
    let (oidc3_cookie, oidc3_csrf) = oidc_sign_in(&client, &origin3, &idp, "sid-three", true).await;
    let replay_after_restart = client
        .post(format!("{origin3}/logout/backchannel"))
        .header(HOST, "library.test")
        .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(format!("logout_token={sub_wide}"))
        .send()
        .await?;
    assert_eq!(replay_after_restart.status(), 400);
    assert_session_status(&client, &origin3, &oidc3_cookie, &oidc3_csrf, 200).await?;
    Ok(())
}

#[tokio::test]
async fn oidc_backchannel_logout_cancels_in_flight_signin() -> Result<(), Error> {
    let (idp, _idp_srv) = start_oidc_idp().await;
    let scratch = Scratch::new("backchannel-race");
    let db_path = scratch.0.join("db");
    let db = Arc::new(Database::open_local(&db_path).await?);
    let client = plain_client();
    let (origin, _srv) = start_host(db.clone(), oidc_host_cfg(&idp.issuer)).await;
    enroll_owner(&client, &origin, &db_path).await?;

    // 1. In-flight OIDC callback paused in `/token` while backchannel logout completes.
    let start = client
        .post(format!("{origin}/api/v1/auth/oidc?keep=true"))
        .header(ORIGIN, "https://library.test")
        .header("Forwarded", "for=192.0.2.5;host=library.test;proto=https")
        .send()
        .await?;
    assert_eq!(start.status(), 200);
    let flow_cookie = start.headers()[SET_COOKIE]
        .to_str()?
        .split(';')
        .next()
        .unwrap()
        .to_owned();
    let payload = json_body(start).await?;
    let auth_url = url::Url::parse(payload["authorization_url"].as_str().unwrap())?;
    let params: std::collections::HashMap<_, _> = auth_url.query_pairs().into_owned().collect();
    idp.codes.lock().unwrap().push((
        "code-race".into(),
        params["nonce"].clone(),
        "sid-race".into(),
    ));

    let (arrived_tx, arrived_rx) = tokio::sync::oneshot::channel();
    let (release_tx, release_rx) = tokio::sync::oneshot::channel();
    *idp.token_gate.lock().unwrap() = Some((arrived_tx, release_rx));

    let cb_client = client.clone();
    let cb_url = format!(
        "{origin}/api/v1/auth/oidc/callback?state={}&code=code-race",
        params["state"]
    );
    let cb_task = tokio::spawn(async move {
        cb_client
            .get(cb_url)
            .header("Forwarded", "for=192.0.2.5;host=library.test;proto=https")
            .header(COOKIE, &flow_cookie)
            .send()
            .await
            .unwrap()
    });
    tokio::time::timeout(Duration::from_secs(5), arrived_rx)
        .await
        .expect("token endpoint reached")
        .unwrap();

    let now = chrono::Utc::now().timestamp();
    let hdr = json!({"alg": "EdDSA", "typ": "logout+jwt", "kid": "idp-1"});
    let event = json!({"http://schemas.openid.net/event/backchannel-logout": {}});
    let race_logout = sign_jwt(
        &idp.key,
        hdr.clone(),
        json!({"iss":idp.issuer,"aud":"hrrdarr-client","iat":now,"exp":now+300,"jti":"jti-race-1","sub":"operator-sub","events":event}),
    );
    let logout_res = client
        .post(format!("{origin}/logout/backchannel"))
        .header(HOST, "library.test")
        .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(format!("logout_token={race_logout}"))
        .send()
        .await?;
    assert_eq!(logout_res.status(), 200);
    let _ = release_tx.send(());

    let cb_res = cb_task.await.unwrap();
    assert_eq!(cb_res.status(), StatusCode::SEE_OTHER);
    assert_eq!(cb_res.headers()[LOCATION], "/?signin=oidc-failed");
    assert!(
        cb_res
            .headers()
            .get_all(SET_COOKIE)
            .iter()
            .all(|v| !v.to_str().unwrap_or("").starts_with("hrrdarr_session="))
    );
    let kept_after_race: i64 = db
        .connect()
        .await?
        .query("SELECT count(*) FROM administrator_sessions", ())
        .await?
        .next()
        .await?
        .unwrap()
        .get(0)?;
    assert_eq!(kept_after_race, 0);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn oidc_backchannel_logout_survives_client_disconnect() -> Result<(), Error> {
    let (idp, _idp_srv) = start_oidc_idp().await;
    let scratch = Scratch::new("backchannel-drop");
    let db_path = scratch.0.join("db");
    let db = Arc::new(Database::open_local(&db_path).await?);
    let client = plain_client();
    let (origin, _srv) = start_host(db.clone(), oidc_host_cfg(&idp.issuer)).await;
    enroll_owner(&client, &origin, &db_path).await?;

    let (oidc_cookie, oidc_csrf) = oidc_sign_in(&client, &origin, &idp, "sid-drop", true).await;
    assert_session_status(&client, &origin, &oidc_cookie, &oidc_csrf, 200).await?;
    let lock_conn = db.connect().await?;
    lock_conn.execute_batch("BEGIN EXCLUSIVE;").await?;

    let (keys_tx, keys_rx) = tokio::sync::oneshot::channel();
    *idp.keys_served.lock().unwrap() = Some(keys_tx);

    let now = chrono::Utc::now().timestamp();
    let hdr = json!({"alg": "EdDSA", "typ": "logout+jwt", "kid": "idp-1"});
    let event = json!({"http://schemas.openid.net/event/backchannel-logout": {}});
    let drop_tok = sign_jwt(
        &idp.key,
        hdr,
        json!({"iss":idp.issuer,"aud":"hrrdarr-client","iat":now,"exp":now+300,"jti":"jti-drop-1","sid":"sid-drop","events":event}),
    );
    let drop_client = plain_client();
    let drop_url = format!("{origin}/logout/backchannel");
    let drop_body = format!("logout_token={drop_tok}");
    let drop_req = tokio::spawn(async move {
        let _ = drop_client
            .post(drop_url)
            .header(HOST, "library.test")
            .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(drop_body)
            .send()
            .await;
    });
    tokio::time::timeout(Duration::from_secs(5), keys_rx)
        .await
        .expect("discovery /keys reached")
        .unwrap();
    // Wait briefly for signature verification + claim_jti + DB DELETE to block on BEGIN EXCLUSIVE,
    // then abort the client connection before releasing the SQLite write lock.
    tokio::time::sleep(Duration::from_millis(120)).await;
    drop_req.abort();
    let _ = drop_req.await;
    tokio::time::sleep(Duration::from_millis(50)).await;

    lock_conn.execute_batch("ROLLBACK;").await?;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let probe = client
            .get(format!("{origin}/api/v1/config/host"))
            .header(COOKIE, &oidc_cookie)
            .header("x-csrf-token", &oidc_csrf)
            .send()
            .await?;
        if probe.status() == 401 {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "detached revocation task did not complete after client disconnect"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    // Replaying the completed logout token returns 400.
    let replay = client
        .post(format!("{origin}/logout/backchannel"))
        .header(HOST, "library.test")
        .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(format!("logout_token={drop_tok}"))
        .send()
        .await?;
    assert_eq!(replay.status(), 400);
    Ok(())
}

#[tokio::test]
async fn external_mode_ignores_retained_kept_local_session() -> Result<(), Error> {
    let scratch = Scratch::new("ext-kept-session");
    let db_path = scratch.0.join("db");
    let db = Arc::new(Database::open_local(&db_path).await?);
    let client = plain_client();
    let (origin1, srv1) = start_host(
        db.clone(),
        HostConfig::from_values(None, None)?.for_installed_ui(),
    )
    .await;
    enroll_owner(&client, &origin1, &db_path).await?;
    let login = client
        .post(format!("{origin1}/api/v1/auth/login"))
        .header(ORIGIN, &origin1)
        .header(CONTENT_TYPE, "application/json")
        .body(json!({"username":"owner","password":PASSWORD,"keep":true}).to_string())
        .send()
        .await?;
    assert_eq!(login.status(), 200);
    let cookie = login.headers()[SET_COOKIE]
        .to_str()?
        .split(';')
        .next()
        .unwrap()
        .to_owned();
    let csrf = json_body(login).await?["csrf_token"]
        .as_str()
        .unwrap()
        .to_owned();
    drop(srv1);

    let (origin2, _srv2) = start_host(
        db,
        HostConfig::from_values(None, None)?.with_auth_method(AuthMethod::External),
    )
    .await;
    let status = json_body(
        client
            .get(format!("{origin2}/api/v1/auth/status"))
            .header(COOKIE, &cookie)
            .header("x-csrf-token", &csrf)
            .send()
            .await?,
    )
    .await?;
    assert_eq!(status["authenticated"], true);
    assert_eq!(status["session"], false);
    assert_eq!(status["username"], "external");
    Ok(())
}

#[tokio::test]
async fn oidc_backchannel_logout_isolated_from_password_attempt_budget() -> Result<(), Error> {
    let (idp, _idp_srv) = start_oidc_idp().await;
    let scratch = Scratch::new("backchannel-budget");
    let db_path = scratch.0.join("db");
    let db = Arc::new(Database::open_local(&db_path).await?);
    let client = plain_client();
    let (origin, _srv) = start_host(db, oidc_host_cfg(&idp.issuer)).await;
    enroll_owner(&client, &origin, &db_path).await?;
    let (oidc_cookie, oidc_csrf) = oidc_sign_in(&client, &origin, &idp, "sid-budget", false).await;

    // Exhaust the password sign-in attempt window from the same client IP.
    for attempt in 0..13 {
        let res = client
            .post(format!("{origin}/api/v1/auth/login"))
            .header(ORIGIN, &origin)
            .header(CONTENT_TYPE, "application/json")
            .body(json!({"username":"owner","password":"wrong-password-123"}).to_string())
            .send()
            .await?;
        if attempt == 12 {
            assert_eq!(res.status(), 429);
        }
    }

    // Deliver 4 concurrent back-channel logout requests (exceeding MAX_HASHES=2); all succeed.
    let now = chrono::Utc::now().timestamp();
    let hdr = json!({"alg": "EdDSA", "typ": "logout+jwt", "kid": "idp-1"});
    let event = json!({"http://schemas.openid.net/event/backchannel-logout": {}});
    let mut handles = Vec::new();
    for i in 0..4 {
        let sid = if i == 0 {
            "sid-budget".to_owned()
        } else {
            format!("sid-other-{i}")
        };
        let tok = sign_jwt(
            &idp.key,
            hdr.clone(),
            json!({"iss":idp.issuer,"aud":"hrrdarr-client","iat":now,"exp":now+300,"jti":format!("jti-burst-{i}"),"sid":sid,"events":event}),
        );
        let c = client.clone();
        let url = format!("{origin}/logout/backchannel");
        handles.push(tokio::spawn(async move {
            c.post(url)
                .header(HOST, "library.test")
                .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(format!("logout_token={tok}"))
                .send()
                .await
                .unwrap()
                .status()
        }));
    }
    for handle in handles {
        assert_eq!(handle.await.unwrap(), 200);
    }
    assert_session_status(&client, &origin, &oidc_cookie, &oidc_csrf, 401).await?;
    Ok(())
}
