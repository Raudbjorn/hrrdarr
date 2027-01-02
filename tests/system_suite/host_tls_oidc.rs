//! Regression coverage for issue #890: native rustls TLS termination and
//! OpenID Connect Back-Channel Logout 1.0 (`POST /logout/backchannel`).
use axum::{
    Router,
    extract::State,
    response::IntoResponse,
    routing::{get, post},
};
use base64::{
    Engine,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD as B64},
};
use hrrdarr::{
    db::{Database, Error},
    host::{
        HostConfig,
        tls::{TlsConfig, TlsListener},
    },
};
use reqwest::{
    Certificate, Client, StatusCode,
    header::{CACHE_CONTROL, CONTENT_TYPE, COOKIE, HOST, LOCATION, ORIGIN, SET_COOKIE},
};
use ring::signature::{Ed25519KeyPair, KeyPair};
use serde_json::{Value, json};
use std::{
    net::SocketAddr,
    path::{Path, PathBuf},
    process::{Child, Command},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

const CA_DER: &[u8] = include_bytes!("../fixtures/remote-tls/ca.cert.der");
const LEAF_DER: &[u8] = include_bytes!("../fixtures/remote-tls/leaf.cert.der");
const KEY_DER: &[u8] = include_bytes!("../fixtures/remote-tls/leaf.key.der");
pub(super) const SONARR_KEY: &str = "11111111111111111111111111111111";
pub(super) const RADARR_KEY: &str = "22222222222222222222222222222222";
pub(super) const PASSWORD: &str = "test only password";

pub(super) struct Scratch(pub(super) PathBuf);
impl Scratch {
    pub(super) fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("hrrdarr-890-{tag}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&dir).unwrap();
        Self(dir)
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub(super) struct ChildServer {
    child: Child,
    log: PathBuf,
}
impl ChildServer {
    pub(super) fn spawn(dir: &Path, env: &[(&str, &str)]) -> Self {
        let log = dir.join("output.log");
        let file = std::fs::File::create(&log).unwrap();
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_hrrdarr"));
        cmd.env_clear()
            .env("HRRDARR_DATABASE_PATH", dir.join("db"))
            .env("HRRDARR_BIND", "127.0.0.1:0")
            .envs(env.iter().copied())
            .current_dir(dir)
            .stdout(file.try_clone().unwrap())
            .stderr(file);
        Self {
            child: cmd.spawn().unwrap(),
            log,
        }
    }
    pub(super) fn output(&self) -> String {
        std::fs::read_to_string(&self.log).unwrap_or_default()
    }
    pub(super) async fn ready(&mut self, client: &Client, scheme: &str) -> String {
        let prefix = format!("hrrdarr listening on {scheme}://");
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            assert!(
                self.child.try_wait().unwrap().is_none(),
                "{}",
                self.output()
            );
            if let Some(addr) = self
                .output()
                .lines()
                .find_map(|line| line.strip_prefix(&prefix))
            {
                let origin = format!("{scheme}://{addr}");
                if client.get(format!("{origin}/ping")).send().await.is_ok() {
                    return origin;
                }
            }
            assert!(Instant::now() < deadline, "timeout: {}", self.output());
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }
    pub(super) async fn rejected(&mut self) -> String {
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                assert!(!status.success(), "unexpected success: {}", self.output());
                return self.output();
            }
            assert!(Instant::now() < deadline, "did not exit: {}", self.output());
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
}
impl Drop for ChildServer {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

pub(super) struct Handle(tokio::task::JoinHandle<()>);
impl Drop for Handle {
    fn drop(&mut self) {
        self.0.abort();
    }
}

fn der_to_pem(label: &str, der: &[u8]) -> Vec<u8> {
    let body = STANDARD.encode(der);
    let mut out = format!("-----BEGIN {label}-----\n");
    for chunk in body.as_bytes().chunks(64) {
        out.push_str(std::str::from_utf8(chunk).unwrap());
        out.push('\n');
    }
    out.push_str(&format!("-----END {label}-----\n"));
    out.into_bytes()
}

pub(super) fn plain_client() -> Client {
    Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(10))
        .build()
        .unwrap()
}

fn tls_client() -> Client {
    Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(10))
        .tls_certs_only([Certificate::from_der(CA_DER).unwrap()])
        .build()
        .unwrap()
}

pub(super) async fn json_body(response: reqwest::Response) -> Result<Value, Error> {
    Ok(serde_json::from_slice(&response.bytes().await?)?)
}

pub(super) async fn start_host(db: Arc<Database>, config: HostConfig) -> (String, Handle) {
    let tls = config.tls_acceptor();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let bound = listener.local_addr().unwrap();
    let app = hrrdarr::library::router(db.clone());
    let app = config.apply_with_identity(app, bound, db).await.unwrap();
    let scheme = if tls.is_some() { "https" } else { "http" };
    let task = tokio::spawn(async move {
        let make = app.into_make_service_with_connect_info::<SocketAddr>();
        if let Some(acceptor) = tls {
            axum::serve(
                TlsListener::new(listener, acceptor).into_serve_listener(),
                make,
            )
            .await
            .unwrap();
        } else {
            axum::serve(listener, make).await.unwrap();
        }
    });
    (format!("{scheme}://{bound}"), Handle(task))
}

#[tokio::test]
async fn native_tls_terminates_https_advertises_capability_and_rejects_bad_config()
-> Result<(), Error> {
    let scratch = Scratch::new("native-tls");
    let cert_path = scratch.0.join("server.crt");
    let key_path = scratch.0.join("server.key");
    let ca_path = scratch.0.join("ca.crt");
    std::fs::write(&cert_path, der_to_pem("CERTIFICATE", LEAF_DER))?;
    std::fs::write(&key_path, der_to_pem("PRIVATE KEY", KEY_DER))?;
    std::fs::write(&ca_path, der_to_pem("CERTIFICATE", CA_DER))?;

    let https = tls_client();
    let mut proc = ChildServer::spawn(
        &scratch.0,
        &[
            ("HRRDARR_TLS_CERT_PATH", cert_path.to_str().unwrap()),
            ("HRRDARR_TLS_KEY_PATH", key_path.to_str().unwrap()),
            ("HRRDARR_TLS", "native"),
            ("HRRDARR_ALLOWED_HOSTS", "127.0.0.1,localhost"),
            ("HRRDARR_SONARR_API_KEY", SONARR_KEY),
            ("HRRDARR_RADARR_API_KEY", RADARR_KEY),
        ],
    );
    let origin = proc.ready(&https, "https").await;
    let host = json_body(
        https
            .get(format!("{origin}/api/v1/config/host"))
            .send()
            .await?,
    )
    .await?;
    assert_eq!(host["capabilities"]["tls"], true);
    assert_eq!(
        https
            .get(format!("{origin}/sonarr/api/v3/system/status"))
            .header("x-api-key", SONARR_KEY)
            .send()
            .await?
            .status(),
        200
    );
    assert_eq!(
        https
            .get(format!("{origin}/radarr/api/v3/system/status"))
            .header("x-api-key", RADARR_KEY)
            .send()
            .await?
            .status(),
        200
    );
    // Plaintext HTTP against the TLS listener fails.
    let plain_url = origin.replace("https://", "http://");
    assert!(
        plain_client()
            .get(format!("{plain_url}/ping"))
            .send()
            .await
            .is_err()
    );
    drop(proc);

    // Installed native TLS marks session cookies Secure automatically without proxy headers.
    let installed_dir = Scratch::new("native-tls-cookie");
    let db_path = installed_dir.0.join("db");
    let db = Arc::new(Database::open_local(&db_path).await?);
    let cfg = HostConfig::from_values(None, None)?
        .for_installed_ui()
        .with_tls_files(&cert_path, &key_path)?;
    let (tls_origin, _srv) = start_host(db, cfg).await;
    let token = std::fs::read_to_string(db_path.with_added_extension("setup"))?;
    let setup = https
        .post(format!("{tls_origin}/api/v1/auth/setup"))
        .header(ORIGIN, &tls_origin)
        .header(CONTENT_TYPE, "application/json")
        .body(
            json!({"username":"owner","password":PASSWORD,"setup_token":token.trim()}).to_string(),
        )
        .send()
        .await?;
    assert_eq!(setup.status(), 200);
    assert!(setup.headers()[SET_COOKIE].to_str()?.ends_with("; Secure"));

    // Invalid TLS startup combinations fail in host_configuration before touching the DB.
    for envs in [
        vec![("HRRDARR_TLS_CERT_PATH", cert_path.to_str().unwrap())],
        vec![("HRRDARR_TLS", "native")],
        vec![
            ("HRRDARR_TLS", "proxy"),
            ("HRRDARR_TLS_CERT_PATH", cert_path.to_str().unwrap()),
            ("HRRDARR_TLS_KEY_PATH", key_path.to_str().unwrap()),
        ],
        vec![
            ("HRRDARR_TLS_CERT_PATH", ca_path.to_str().unwrap()),
            ("HRRDARR_TLS_KEY_PATH", key_path.to_str().unwrap()),
        ],
    ] {
        let bad = Scratch::new("bad-tls");
        let mut child = ChildServer::spawn(&bad.0, &envs);
        let output = child.rejected().await;
        assert!(output.contains("host_configuration"), "{output}");
        assert!(!bad.0.join("db").exists());
    }
    Ok(())
}

#[derive(Clone)]
struct OidcIdp {
    issuer: String,
    key: Arc<Ed25519KeyPair>,
    jwk: Value,
    codes: Arc<Mutex<Vec<(String, String, String)>>>,
}

fn sign_jwt(key: &Ed25519KeyPair, header: Value, claims: Value) -> String {
    let h = B64.encode(header.to_string());
    let p = B64.encode(claims.to_string());
    let input = format!("{h}.{p}");
    let sig = B64.encode(key.sign(input.as_bytes()).as_ref());
    format!("{input}.{sig}")
}

async fn start_oidc_idp() -> (OidcIdp, Handle) {
    let key = Arc::new(
        Ed25519KeyPair::from_pkcs8(
            Ed25519KeyPair::generate_pkcs8(&ring::rand::SystemRandom::new())
                .unwrap()
                .as_ref(),
        )
        .unwrap(),
    );
    let jwk = json!({
        "kty": "OKP", "crv": "Ed25519", "use": "sig", "alg": "EdDSA", "kid": "idp-1",
        "x": B64.encode(key.public_key().as_ref())
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let issuer = format!("https://localhost:{port}");
    let state = OidcIdp {
        issuer: issuer.clone(),
        key,
        jwk,
        codes: Arc::default(),
    };
    let idp_routes = Router::new()
        .route(
            "/.well-known/openid-configuration",
            get(|State(idp): State<OidcIdp>| async move {
                axum::Json(json!({
                    "issuer": idp.issuer,
                    "authorization_endpoint": format!("{}/auth", idp.issuer),
                    "token_endpoint": format!("{}/token", idp.issuer),
                    "jwks_uri": format!("{}/keys", idp.issuer),
                    "response_types_supported": ["code"],
                    "subject_types_supported": ["public"],
                    "id_token_signing_alg_values_supported": ["EdDSA"],
                }))
            }),
        )
        .route(
            "/keys",
            get(|State(idp): State<OidcIdp>| async move { axum::Json(json!({"keys": [idp.jwk]})) }),
        )
        .route(
            "/token",
            post(
                |State(idp): State<OidcIdp>, body: axum::body::Bytes| async move {
                    let code = url::form_urlencoded::parse(&body)
                        .find(|(k, _)| k == "code")
                        .map(|(_, v)| v.into_owned())
                        .unwrap_or_default();
                    let entry = idp
                        .codes
                        .lock()
                        .unwrap()
                        .iter()
                        .find(|(c, _, _)| c == &code)
                        .cloned();
                    let Some((_, nonce, sid)) = entry else {
                        return StatusCode::BAD_REQUEST.into_response();
                    };
                    let now = chrono::Utc::now().timestamp();
                    let id_token = sign_jwt(
                        &idp.key,
                        json!({"alg": "EdDSA", "kid": "idp-1"}),
                        json!({
                            "iss": idp.issuer, "sub": "operator-sub", "aud": "hrrdarr-client",
                            "exp": now + 300, "iat": now, "nonce": nonce, "sid": sid
                        }),
                    );
                    axum::Json(json!({
                    "access_token": "fixture-access", "token_type": "Bearer", "id_token": id_token
                }))
                .into_response()
                },
            ),
        )
        .with_state(state.clone());
    let tls = TlsConfig::from_pem_bytes(
        &der_to_pem("CERTIFICATE", LEAF_DER),
        &der_to_pem("PRIVATE KEY", KEY_DER),
    )
    .unwrap();
    let task = tokio::spawn(async move {
        axum::serve(TlsListener::new(listener, tls.acceptor()), idp_routes)
            .await
            .unwrap();
    });
    (state, Handle(task))
}

async fn oidc_sign_in(
    client: &Client,
    origin: &str,
    idp: &OidcIdp,
    sid: &str,
    keep: bool,
) -> (String, String) {
    let start = client
        .post(format!("{origin}/api/v1/auth/oidc?keep={keep}"))
        .header(ORIGIN, "https://library.test")
        .header("Forwarded", "for=192.0.2.5;host=library.test;proto=https")
        .send()
        .await
        .unwrap();
    assert_eq!(start.status(), 200);
    let flow_cookie = start.headers()[SET_COOKIE]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_owned();
    let payload = json_body(start).await.unwrap();
    let csrf = payload["csrf_token"].as_str().unwrap().to_owned();
    let auth_url = url::Url::parse(payload["authorization_url"].as_str().unwrap()).unwrap();
    let params: std::collections::HashMap<_, _> = auth_url.query_pairs().into_owned().collect();
    let code = format!("code-{sid}");
    idp.codes
        .lock()
        .unwrap()
        .push((code.clone(), params["nonce"].clone(), sid.to_owned()));
    let cb = client
        .get(format!(
            "{origin}/api/v1/auth/oidc/callback?state={}&code={code}",
            params["state"]
        ))
        .header("Forwarded", "for=192.0.2.5;host=library.test;proto=https")
        .header(COOKIE, &flow_cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(cb.status(), StatusCode::SEE_OTHER);
    assert_eq!(cb.headers()[LOCATION], "/");
    let session_cookie = cb
        .headers()
        .get_all(SET_COOKIE)
        .iter()
        .map(|v| v.to_str().unwrap())
        .find(|v| v.starts_with("hrrdarr_session="))
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_owned();
    (session_cookie, csrf)
}

async fn assert_session_status(
    client: &Client,
    origin: &str,
    cookie: &str,
    csrf: &str,
    expected: u16,
) -> Result<(), Error> {
    let r = client
        .get(format!("{origin}/api/v1/config/host"))
        .header(COOKIE, cookie)
        .header("x-csrf-token", csrf)
        .send()
        .await?;
    assert_eq!(r.status(), expected);
    Ok(())
}

#[tokio::test]
async fn oidc_backchannel_logout_verifies_jwt_and_revokes_matching_sessions() -> Result<(), Error> {
    let (idp, _idp_srv) = start_oidc_idp().await;
    let scratch = Scratch::new("backchannel");
    let db_path = scratch.0.join("db");
    let db = Arc::new(Database::open_local(&db_path).await?);
    let cfg = HostConfig::from_values_with_trusted_networks(
        None,
        Some("127.0.0.1,localhost,library.test"),
        Some("127.0.0.1/32"),
    )?
    .for_installed_ui()
    .with_oidc_for_test(
        &idp.issuer,
        "https://library.test",
        "hrrdarr-client",
        "fixture-client-secret",
        "operator-sub",
        CA_DER.to_vec(),
    )?;
    let (origin, _srv) = start_host(db.clone(), cfg).await;
    let client = plain_client();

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
    let local_cookie = setup.headers()[SET_COOKIE]
        .to_str()?
        .split(';')
        .next()
        .unwrap()
        .to_owned();
    let local_csrf = json_body(setup).await?["csrf_token"]
        .as_str()
        .unwrap()
        .to_owned();

    let (oidc1_cookie, oidc1_csrf) = oidc_sign_in(&client, &origin, &idp, "sid-one", true).await;
    let (oidc2_cookie, oidc2_csrf) = oidc_sign_in(&client, &origin, &idp, "sid-two", false).await;
    assert_session_status(&client, &origin, &local_cookie, &local_csrf, 200).await?;
    assert_session_status(&client, &origin, &oidc1_cookie, &oidc1_csrf, 200).await?;
    assert_session_status(&client, &origin, &oidc2_cookie, &oidc2_csrf, 200).await?;

    let post_logout = |token: &str| {
        client
            .post(format!("{origin}/logout/backchannel"))
            .header(HOST, "library.test")
            .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(format!("logout_token={token}"))
            .send()
    };
    let now = chrono::Utc::now().timestamp();
    let hdr = json!({"alg": "EdDSA", "typ": "logout+jwt", "kid": "idp-1"});
    let event = json!({"http://schemas.openid.net/event/backchannel-logout": {}});

    // Invalid content-type and invalid logout tokens return 400 + no-store and revoke nothing.
    let bad_ct = client
        .post(format!("{origin}/logout/backchannel"))
        .header(CONTENT_TYPE, "application/json")
        .body(r#"{"logout_token":"x"}"#)
        .send()
        .await?;
    assert_eq!(bad_ct.status(), 400);
    assert_eq!(bad_ct.headers()[CACHE_CONTROL], "no-store");

    let wrong_key = Ed25519KeyPair::from_pkcs8(
        Ed25519KeyPair::generate_pkcs8(&ring::rand::SystemRandom::new())
            .unwrap()
            .as_ref(),
    )
    .unwrap();
    for bad_tok in [
        sign_jwt(
            &wrong_key,
            hdr.clone(),
            json!({"iss":idp.issuer,"aud":"hrrdarr-client","iat":now,"jti":"bad-sig","sub":"operator-sub","events":event}),
        ),
        sign_jwt(
            &idp.key,
            hdr.clone(),
            json!({"iss":idp.issuer,"aud":"hrrdarr-client","iat":now,"jti":"with-nonce","sub":"operator-sub","nonce":"no","events":event}),
        ),
        sign_jwt(
            &idp.key,
            hdr.clone(),
            json!({"iss":idp.issuer,"aud":"hrrdarr-client","iat":now,"jti":"no-events","sub":"operator-sub"}),
        ),
    ] {
        let r = post_logout(&bad_tok).await?;
        assert_eq!(r.status(), 400);
        assert_eq!(r.headers()[CACHE_CONTROL], "no-store");
    }

    // Valid token for another subject returns 200 without revoking our operator.
    let other_sub = sign_jwt(
        &idp.key,
        hdr.clone(),
        json!({"iss":idp.issuer,"aud":"hrrdarr-client","iat":now,"jti":"other-sub","sub":"someone-else","events":event}),
    );
    assert_eq!(post_logout(&other_sub).await?.status(), 200);
    assert_session_status(&client, &origin, &oidc1_cookie, &oidc1_csrf, 200).await?;

    // Targeted sid logout revokes oidc1 (including its kept DB row) but keeps oidc2 and local.
    let sid_tok = sign_jwt(
        &idp.key,
        hdr.clone(),
        json!({"iss":idp.issuer,"aud":"hrrdarr-client","iat":now,"jti":"jti-sid-1","sid":"sid-one","events":event}),
    );
    let r = post_logout(&sid_tok).await?;
    assert_eq!(r.status(), 200);
    assert_eq!(r.headers()[CACHE_CONTROL], "no-store");
    assert_session_status(&client, &origin, &oidc1_cookie, &oidc1_csrf, 401).await?;
    assert_session_status(&client, &origin, &oidc2_cookie, &oidc2_csrf, 200).await?;
    assert_session_status(&client, &origin, &local_cookie, &local_csrf, 200).await?;
    let kept_left: i64 = db
        .connect()
        .await?
        .query("SELECT count(*) FROM administrator_sessions", ())
        .await?
        .next()
        .await?
        .unwrap()
        .get(0)?;
    assert_eq!(kept_left, 0);

    // Replaying the same jti is rejected; subject-wide logout revokes remaining OIDC sessions.
    assert_eq!(post_logout(&sid_tok).await?.status(), 400);
    let sub_tok = sign_jwt(
        &idp.key,
        hdr,
        json!({"iss":idp.issuer,"aud":"hrrdarr-client","iat":now,"jti":"jti-sub-all","sub":"operator-sub","events":event}),
    );
    assert_eq!(post_logout(&sub_tok).await?.status(), 200);
    assert_session_status(&client, &origin, &oidc2_cookie, &oidc2_csrf, 401).await?;
    assert_session_status(&client, &origin, &local_cookie, &local_csrf, 200).await?;

    // Without OIDC configured, POST /logout/backchannel fails closed with 403 + no-store.
    let no_oidc = Scratch::new("no-oidc-backchannel");
    let db2 = Arc::new(Database::open_local(no_oidc.0.join("db")).await?);
    let (origin2, _srv2) =
        start_host(db2, HostConfig::from_values(None, None)?.for_installed_ui()).await;
    let r = client
        .post(format!("{origin2}/logout/backchannel"))
        .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body("logout_token=x")
        .send()
        .await?;
    assert_eq!(r.status(), 403);
    assert_eq!(r.headers()[CACHE_CONTROL], "no-store");
    Ok(())
}

#[tokio::test]
async fn oidc_backchannel_logout_survives_restart_and_retries_after_db_failure() -> Result<(), Error>
{
    let (idp, _idp_srv) = start_oidc_idp().await;
    let scratch = Scratch::new("backchannel-restart");
    let db_path = scratch.0.join("db");
    let db = Arc::new(Database::open_local(&db_path).await?);
    let make_cfg = || {
        HostConfig::from_values_with_trusted_networks(
            None,
            Some("127.0.0.1,localhost,library.test"),
            Some("127.0.0.1/32"),
        )
        .unwrap()
        .for_installed_ui()
        .with_oidc_for_test(
            &idp.issuer,
            "https://library.test",
            "hrrdarr-client",
            "fixture-client-secret",
            "operator-sub",
            CA_DER.to_vec(),
        )
        .unwrap()
    };
    let client = plain_client();
    let (origin1, srv1) = start_host(db.clone(), make_cfg()).await;
    let setup_token = std::fs::read_to_string(db_path.with_added_extension("setup"))?;
    let setup = client
        .post(format!("{origin1}/api/v1/auth/setup"))
        .header(ORIGIN, &origin1)
        .header(CONTENT_TYPE, "application/json")
        .body(
            json!({"username":"owner","password":PASSWORD,"setup_token":setup_token.trim()})
                .to_string(),
        )
        .send()
        .await?;
    assert_eq!(setup.status(), 200);
    // Keep a local password session and two OIDC sessions across a process restart.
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
    let (origin2, _srv2) = start_host(db.clone(), make_cfg()).await;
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
        json!({"iss":idp.issuer,"aud":"hrrdarr-client","iat":now,"jti":"jti-retry-1","sid":"sid-one","events":event}),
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
        hdr,
        json!({"iss":idp.issuer,"aud":"hrrdarr-client","iat":now,"jti":"jti-sub-sid-2","sub":"operator-sub","sid":"sid-two","events":event}),
    );
    assert_eq!(post_logout(&sid2_tok).await?.status(), 200);
    assert_session_status(&client, &origin2, &oidc2_cookie, &oidc2_csrf, 401).await?;
    assert_session_status(&client, &origin2, &local_cookie, &local_csrf, 200).await?;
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
    Ok(())
}
