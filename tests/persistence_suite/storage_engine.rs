//! Owned Hrana fixture checks the real remote driver/startup path, not a Turso deployment.
use axum::{Router, extract::State, http::Uri, routing::post};
use hrrdarr::db::{Database, StorageCompatibilityError};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};

#[derive(Clone)]
struct Fixture {
    conn: Arc<hrrdarr::db::PooledConnection>,
    version: &'static str,
    source_id: &'static str,
    reject_json: bool,
    requests: Arc<Mutex<Vec<String>>>,
}

async fn respond(State(f): State<Fixture>, uri: Uri, body: String) -> String {
    let body: Value = serde_json::from_str(&body).unwrap();
    let cursor = uri.path().ends_with("cursor");
    let requests = if cursor {
        body["batch"]["steps"].as_array().unwrap()
    } else {
        body["requests"].as_array().unwrap()
    };
    let mut results = Vec::new();
    for request in requests {
        if request["type"] == "close" {
            results.push(json!({"type":"ok","response":{"type":"close"}}));
            continue;
        }
        if request["type"] == "get_autocommit" {
            results.push(
                json!({"type":"ok","response":{"type":"get_autocommit","is_autocommit":true}}),
            );
            continue;
        }
        if request["type"] == "describe" {
            f.requests
                .lock()
                .unwrap()
                .push(request["sql"].as_str().unwrap().to_owned());
            results.push(json!({"type":"ok","response":{"type":"describe","result":{
                "params":[],"cols":[],"is_explain":false,"is_readonly":true}}}));
            continue;
        }
        let batch = request["type"] == "batch";
        let statement = if batch {
            &request["batch"]["steps"][0]["stmt"]
        } else {
            &request["stmt"]
        };
        let sql = statement["sql"]
            .as_str()
            .unwrap_or_else(|| panic!("unexpected fixture request {request}"));
        f.requests.lock().unwrap().push(sql.to_owned());
        let (cols, rows) = if sql.contains("sqlite_version") {
            (
                json!([{"name":"sqlite_version()"},{"name":"sqlite_source_id()"}]),
                vec![
                    json!([{"type":"text","value":f.version},{"type":"text","value":f.source_id}]),
                ],
            )
        } else if f.reject_json && sql.contains("json_valid") {
            let error = json!({"message":"secret-server-error-token","code":"SQLITE_ERROR"});
            assert!(cursor);
            return format!(
                "{}\n{}\n",
                json!({"baton":null,"base_url":null}),
                json!({"type":"step_error","step":0,"error":error})
            );
        } else {
            let mut result = f.conn.query(sql, ()).await.unwrap();
            let cols: Vec<_> = (0..result.column_count())
                .map(|i| json!({"name":result.column_name(i)}))
                .collect();
            let mut rows = Vec::new();
            while let Some(row) = result.next().await.unwrap() {
                let values: Vec<_> = (0..result.column_count())
                    .map(|i| match row.get_value(i).unwrap() {
                        libsql::Value::Null => json!({"type":"null"}),
                        libsql::Value::Integer(n) => {
                            json!({"type":"integer","value":n.to_string()})
                        }
                        libsql::Value::Text(s) => json!({"type":"text","value":s}),
                        other => panic!("unexpected fixture value {other:?}"),
                    })
                    .collect();
                rows.push(json!(values));
            }
            (json!(cols), rows)
        };
        if cursor {
            let mut lines = vec![
                json!({"baton":null,"base_url":null}),
                json!({"type":"step_begin","step":0,"cols":cols}),
            ];
            lines.extend(rows.into_iter().map(|row| json!({"type":"row","row":row})));
            lines
                .push(json!({"type":"step_end","affected_row_count":0,"last_inserted_rowid":null}));
            return lines.into_iter().map(|v| format!("{v}\n")).collect();
        }
        let result =
            json!({"cols":cols,"rows":rows,"affected_row_count":0,"last_insert_rowid":null});
        let response = if batch {
            json!({"type":"batch","result":{"step_results":[result],"step_errors":[null]}})
        } else {
            json!({"type":"execute","result":result})
        };
        results.push(json!({"type":"ok","response":response}));
    }
    json!({"baton":null,"base_url":null,"results":results}).to_string()
}

#[tokio::test]
async fn engine_preflight_local_and_remote_rejection_before_migration() {
    let dir = std::env::temp_dir().join(format!("hrrdarr-engine-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir(&dir).unwrap();
    let local = Database::open_local(dir.join("db")).await.unwrap();
    let conn = Arc::new(local.connect().await.unwrap());
    let identity = conn
        .query("SELECT sqlite_version(), sqlite_source_id()", ())
        .await
        .unwrap()
        .next()
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        local.storage_engine().sqlite_version,
        identity.get::<String>(0).unwrap()
    );
    assert_eq!(
        local.storage_engine().sqlite_source_id,
        identity.get::<String>(1).unwrap()
    );
    let before = conn
        .query("SELECT count(*) FROM schema_migrations", ())
        .await
        .unwrap()
        .next()
        .await
        .unwrap()
        .unwrap()
        .get::<i64>(0)
        .unwrap();
    for (version, source_id, reject_json, capability) in [
        ("3.45.1", "2024-01-30 16:01:20 abcdefalt1", false, None),
        ("3.45.1", "unsafe-source-secret", false, None),
        (
            "3.9.0",
            "abcdef",
            false,
            Some("SQLite SQL baseline >= 3.38.0"),
        ),
        ("3.38.0", "abcdef", false, None),
        (
            "garbage\nsecret-token",
            "abcdef",
            false,
            Some("engine identity"),
        ),
        (
            "3.45.1",
            "abcdef",
            true,
            Some("structural JSON and UTC date functions"),
        ),
    ] {
        let requests = Arc::new(Mutex::new(Vec::new()));
        let fixture = Fixture {
            conn: conn.clone(),
            version,
            source_id,
            reject_json,
            requests: requests.clone(),
        };
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = Router::new()
            .route("/v3/cursor", post(respond))
            .route("/v3/pipeline", post(respond))
            .with_state(fixture);
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let result = tokio::time::timeout(
            std::time::Duration::from_secs(10),
            Database::open_remote(format!("http://{addr}"), "fixture-token".into()),
        )
        .await
        .unwrap();
        server.abort();
        let _ = server.await;
        if let Some(capability) = capability {
            let error = match result {
                Ok(_) => panic!("unsupported engine accepted"),
                Err(e) => e,
            };
            let error = error.downcast_ref::<StorageCompatibilityError>().unwrap();
            assert_eq!(error.capability, capability);
            assert_eq!(
                error
                    .engine
                    .as_ref()
                    .map(|engine| engine.sqlite_version.as_str()),
                (capability != "engine identity").then_some(version)
            );
            assert!(!format!("{error:?} {error}").contains("secret"));
            let queries = requests.lock().unwrap();
            assert!(!queries.is_empty());
            // Rejection precedes connection setup, integrity scans, backup or schema writes.
            assert!(
                queries
                    .iter()
                    .all(|s| s.contains("sqlite_version") || s.contains("json_valid")),
                "{queries:?}"
            );
        } else {
            let remote = result.unwrap();
            assert_eq!(remote.storage_engine().sqlite_version, version);
            assert_eq!(
                remote.storage_engine().sqlite_source_id,
                if source_id == "unsafe-source-secret" {
                    "unavailable"
                } else {
                    source_id
                }
            );
            assert!(!remote.permits_local_imports());
            assert!(!remote.permits_private_snapshots());
            assert!(
                requests
                    .lock()
                    .unwrap()
                    .iter()
                    .any(|s| s.contains("schema_migrations"))
            );
        }
    }
    let after = conn
        .query("SELECT count(*) FROM schema_migrations", ())
        .await
        .unwrap()
        .next()
        .await
        .unwrap()
        .unwrap()
        .get::<i64>(0)
        .unwrap();
    assert_eq!(before, after);
    drop(conn);
    drop(local);
    std::fs::remove_dir_all(dir).unwrap();
}

// Loopback-only TLS material for the remote-transport test: a private CA (its key was discarded
// after signing) and a leaf for `localhost` / 127.0.0.1, valid until 2046. Regenerate with
// openssl as described in tests/fixtures/remote-tls/README.md. No system trusts this CA.
const TLS_CA: &[u8] = include_bytes!("../fixtures/remote-tls/ca.cert.der");
const TLS_LEAF: &[u8] = include_bytes!("../fixtures/remote-tls/leaf.cert.der");
const TLS_LEAF_KEY: &[u8] = include_bytes!("../fixtures/remote-tls/leaf.key.der");

fn crypto() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(rustls::crypto::aws_lc_rs::default_provider())
}

/// TLS-terminating loopback front for the plain Hrana fixture. Counts completed handshakes so
/// the test can tell TLS sessions from plain HTTP and from rejected handshakes.
async fn tls_front(
    backend: std::net::SocketAddr,
) -> (
    std::net::SocketAddr,
    Arc<std::sync::atomic::AtomicUsize>,
    tokio::task::JoinHandle<()>,
) {
    use rustls::pki_types::{CertificateDer, PrivatePkcs8KeyDer};
    let config = rustls::ServerConfig::builder_with_provider(crypto())
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(
            vec![CertificateDer::from(TLS_LEAF.to_vec())],
            PrivatePkcs8KeyDer::from(TLS_LEAF_KEY.to_vec()).into(),
        )
        .unwrap();
    let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(config));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handshakes = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counted = handshakes.clone();
    let task = tokio::spawn(async move {
        while let Ok((tcp, _)) = listener.accept().await {
            let (acceptor, counted) = (acceptor.clone(), counted.clone());
            tokio::spawn(async move {
                // A client that rejects the certificate aborts the handshake; drop the socket.
                let Ok(mut tls) = acceptor.accept(tcp).await else {
                    return;
                };
                counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let Ok(mut upstream) = tokio::net::TcpStream::connect(backend).await else {
                    return;
                };
                let _ = tokio::io::copy_bidirectional(&mut tls, &mut upstream).await;
            });
        }
    });
    (addr, handshakes, task)
}

/// libsql's own `tls` feature (legacy rustls 0.22 stack) is disabled; remote databases dial
/// through `RemoteConnector`. This proves `https://` and `libsql://` URLs complete a verified
/// rustls 0.23 handshake and run the real remote open path, `http://` stays plain, and the
/// production verifier rejects a certificate from an untrusted CA before any SQL is sent.
#[tokio::test]
async fn remote_transport_verifies_tls_for_https_and_libsql_urls_and_keeps_plain_http() {
    use hrrdarr::db::RemoteConnector;
    use std::sync::atomic::Ordering;
    let dir = std::env::temp_dir().join(format!("hrrdarr-remote-tls-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir(&dir).unwrap();
    let local = Database::open_local(dir.join("db")).await.unwrap();
    let requests = Arc::new(Mutex::new(Vec::new()));
    let fixture = Fixture {
        conn: Arc::new(local.connect().await.unwrap()),
        version: "3.45.1",
        source_id: "abcdef",
        reject_json: false,
        requests: requests.clone(),
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let plain = listener.local_addr().unwrap();
    let app = Router::new()
        .route("/v3/cursor", post(respond))
        .route("/v3/pipeline", post(respond))
        .with_state(fixture);
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (tls, handshakes, front) = tls_front(plain).await;

    let mut roots = rustls::RootCertStore::empty();
    roots
        .add(rustls::pki_types::CertificateDer::from(TLS_CA.to_vec()))
        .unwrap();
    let trusted = Arc::new(
        rustls::ClientConfig::builder_with_provider(crypto())
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_root_certificates(roots)
            .with_no_client_auth(),
    );
    let open = |url: String, connector: RemoteConnector| {
        tokio::time::timeout(
            std::time::Duration::from_secs(10),
            Database::open_remote_with_connector(url, "fixture-token".into(), connector),
        )
    };

    // https:// by IP SAN, then libsql:// (libsql maps it to https://) by DNS SAN.
    for url in [
        format!("https://127.0.0.1:{}", tls.port()),
        format!("libsql://localhost:{}", tls.port()),
    ] {
        let before = handshakes.load(Ordering::SeqCst);
        requests.lock().unwrap().clear();
        let remote = open(
            url.clone(),
            RemoteConnector::with_tls_config(trusted.clone()),
        )
        .await
        .unwrap()
        .unwrap_or_else(|e| panic!("{url}: {e}"));
        assert_eq!(remote.storage_engine().sqlite_version, "3.45.1");
        assert!(!remote.permits_local_imports());
        assert!(
            handshakes.load(Ordering::SeqCst) > before,
            "{url} did not use TLS"
        );
        assert!(
            requests
                .lock()
                .unwrap()
                .iter()
                .any(|s| s.contains("schema_migrations")),
            "{url} did not reach the migration path"
        );
    }

    // Plain http:// through the same connector: works and performs no TLS handshake.
    let before = handshakes.load(Ordering::SeqCst);
    let remote = open(
        format!("http://{plain}"),
        RemoteConnector::with_tls_config(trusted.clone()),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(remote.storage_engine().sqlite_version, "3.45.1");
    assert_eq!(handshakes.load(Ordering::SeqCst), before);

    // Production configuration (platform verifier) must refuse the private CA: the engine
    // preflight fails before any statement reaches the fixture.
    requests.lock().unwrap().clear();
    let before = handshakes.load(Ordering::SeqCst);
    let error = match tokio::time::timeout(
        std::time::Duration::from_secs(10),
        Database::open_remote(
            format!("https://127.0.0.1:{}", tls.port()),
            "fixture-token".into(),
        ),
    )
    .await
    .unwrap()
    {
        Ok(_) => panic!("untrusted certificate accepted"),
        Err(e) => e,
    };
    let error = error.downcast_ref::<StorageCompatibilityError>().unwrap();
    assert_eq!(error.capability, "engine identity");
    assert!(error.engine.is_none());
    assert!(requests.lock().unwrap().is_empty());
    assert_eq!(handshakes.load(Ordering::SeqCst), before);

    front.abort();
    server.abort();
    let _ = (front.await, server.await);
    drop(remote);
    drop(local);
    std::fs::remove_dir_all(dir).unwrap();
}
