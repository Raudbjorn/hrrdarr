//! Capture the actual executable: response redaction alone cannot prove log secrecy.
use axum::{Router, extract::State, http::Uri, routing::post};
use serde_json::{Value, json};
use std::{
    io::Read,
    process::Command,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

const SECRET: &str = "sentinel-upstream-api-key-and-password";

async fn hrana(
    State((seen, version)): State<(Arc<Mutex<Vec<String>>>, &'static str)>,
    uri: Uri,
    body: String,
) -> String {
    let body: Value = serde_json::from_str(&body).unwrap();
    let cursor = uri.path().ends_with("cursor");
    if body["requests"][0]["type"] == "describe" {
        return json!({"baton":null,"base_url":null,"results":[{"type":"ok","response":{"type":"describe","result":{"params":[],"cols":[],"is_explain":false,"is_readonly":true}}}]}).to_string();
    }
    let sql = if cursor {
        &body["batch"]["steps"][0]["stmt"]["sql"]
    } else if body["requests"][0]["type"] == "batch" {
        &body["requests"][0]["batch"]["steps"][0]["stmt"]["sql"]
    } else {
        &body["requests"][0]["stmt"]["sql"]
    };
    let sql = sql
        .as_str()
        .unwrap_or_else(|| panic!("fixture unexpected {body}"));
    seen.lock().unwrap().push(sql.into());
    let (cols, row) = if sql.contains("sqlite_version") {
        (
            json!([{"name":"version"},{"name":"source"}]),
            json!([{"type":"text","value":version},{"type":"text","value":"abcdef"}]),
        )
    } else if sql.contains("json_valid") {
        (
            json!([{"name":"supported"}]),
            json!([{"type":"integer","value":"1"}]),
        )
    } else {
        let error = json!({"code":"SQLITE_ERROR","message":SECRET});
        return if cursor {
            format!(
                "{}\n{}\n",
                json!({"baton":null,"base_url":null}),
                json!({"type":"step_error","step":0,"error":error})
            )
        } else {
            json!({"baton":null,"base_url":null,"results":[{"type":"error","error":error}]})
                .to_string()
        };
    };
    assert!(cursor);
    [
        json!({"baton":null,"base_url":null}),
        json!({"type":"step_begin","step":0,"cols":cols}),
        json!({"type":"row","row":row}),
        json!({"type":"step_end","affected_row_count":0,"last_inserted_rowid":null}),
    ]
    .into_iter()
    .map(|v| format!("{v}\n"))
    .collect()
}

struct Scratch(std::path::PathBuf);
impl Drop for Scratch {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).unwrap();
    }
}
fn run(env: &[(&str, &str)]) -> (std::process::ExitStatus, String) {
    let dir = Scratch(std::env::temp_dir().join(format!("hrrdarr-log-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("output");
    let env: Vec<_> = env
        .iter()
        .map(|(key, value)| {
            (
                *key,
                if *key == "HRRDARR_DATABASE_PATH" {
                    dir.0.join(value).to_str().unwrap().to_owned()
                } else {
                    (*value).to_owned()
                },
            )
        })
        .collect();
    let output = std::fs::File::create(&path).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_hrrdarr"))
        .env_clear()
        .env("HRRDARR_DATABASE_PATH", dir.0.join("db"))
        .env("HRRDARR_BIND", "127.0.0.1:0")
        .envs(env.iter().map(|(key, value)| (*key, value)))
        .current_dir(&dir.0)
        .stdout(output.try_clone().unwrap())
        .stderr(output)
        .spawn()
        .unwrap();
    // Some rejected configurations run every fresh migration before failing on a busy CI runner.
    let deadline = Instant::now() + Duration::from_secs(30);
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if Instant::now() >= deadline || std::fs::metadata(&path).unwrap().len() > 64 * 1024 {
            child.kill().unwrap();
            child.wait().unwrap();
            panic!("startup subprocess exceeded time/output bound");
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .unwrap()
        .take(64 * 1024 + 1)
        .read_to_end(&mut bytes)
        .unwrap();
    assert!(bytes.len() <= 64 * 1024);
    (status, String::from_utf8(bytes).unwrap())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn remote_failure_after_engine_preflight_never_logs_upstream_secrets() {
    for version in ["3.45.1", "3.9.0"] {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = Router::new()
            .route("/v3/cursor", post(hrana))
            .route("/v3/pipeline", post(hrana))
            .with_state((seen.clone(), version));
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let (status, output) = run(&[
            ("TURSO_DATABASE_URL", &format!("http://{addr}")),
            ("TURSO_AUTH_TOKEN", "sentinel-auth-token"),
        ]);
        server.abort();
        let _ = server.await;
        assert!(!status.success());
        let seen = seen.lock().unwrap();
        if version == "3.9.0" {
            let event: Value = serde_json::from_str(output.trim()).unwrap();
            assert_eq!(event["error_class"], "storage_compatibility");
            assert_eq!(
                event["storage"]["capability"],
                "SQLite SQL baseline >= 3.38.0"
            );
            assert_eq!(event["storage"]["sqlite_version"], version);
            assert_eq!(event["storage"]["sqlite_source_id"], "abcdef");
            assert!(!seen.iter().any(|s| s.contains("foreign_keys")));
            continue;
        }
        assert!(seen.iter().any(|s| s.contains("json_valid")));
        assert!(
            seen.iter().any(|s| s.contains("foreign_keys")),
            "must reach past sanitized engine preflight"
        );
        assert!(
            !output.contains(SECRET),
            "upstream secret reached process diagnostics"
        );
        assert!(!output.contains("sentinel-auth-token"));
        assert!(output.contains("database_open"), "{output}");
    }
}

#[test]
fn invalid_provider_key_fails_before_database_open() {
    let (status, output) = run(&[
        ("HRRDARR_PROVIDER_KEY", "sentinel-invalid-provider-key"),
        ("HRRDARR_DATABASE_PATH", "sentinel-missing-directory/db"),
    ]);
    assert!(!status.success());
    let event: Value = serde_json::from_str(output.trim()).unwrap();
    assert_eq!(event["event"], "process_failed");
    assert_eq!(event["phase"], "provider_key");
    assert!(event["error_class"].is_string());
    assert!(!output.contains("sentinel"));
}

#[test]
fn invalid_environment_values_have_safe_phase_diagnostics() {
    for (key, value, phase) in [
        // HostConfig now validates bind/list together before opening the database.
        // Assert that intentional preflight phase; failure and secret checks stay strict.
        (
            "HRRDARR_BIND",
            "sentinel-invalid-bind",
            "host_configuration",
        ),
        (
            "HRRDARR_ALLOWED_HOSTS",
            "https://sentinel-invalid-host",
            "host_configuration",
        ),
        ("HRRDARR_TLS", "", "host_configuration"),
        ("HRRDARR_LOG_LEVEL", "", "host_configuration"),
        (
            "HRRDARR_LOG_DIR",
            "relative/sentinel-log-dir",
            "host_configuration",
        ),
        ("HRRDARR_LOG_MAX_BYTES", "0", "host_configuration"),
        ("HRRDARR_LOG_MAX_FILES", "999", "host_configuration"),
        ("HRRDARR_UPDATE_CHANNEL", "", "host_configuration"),
        ("HRRDARR_URL_BASE", "/sentinel/..", "host_configuration"),
        (
            "HRRDARR_PROXY",
            "http://sentinel@proxy.invalid",
            "host_configuration",
        ),
        // Misconfigured optional login methods must fail before any database work.
        (
            "HRRDARR_BASIC_LOGIN",
            "sentinel-invalid",
            "host_configuration",
        ),
        (
            "HRRDARR_OIDC_CLIENT_SECRET",
            "sentinel-incomplete",
            "host_configuration",
        ),
        (
            "HRRDARR_DATABASE_PATH",
            "sentinel-missing-directory/db",
            "database_open",
        ),
    ] {
        let (status, output) = run(&[(key, value)]);
        assert!(!status.success());
        let event: Value = serde_json::from_str(output.trim()).unwrap();
        assert_eq!(event["event"], "process_failed");
        assert_eq!(event["phase"], phase);
        assert!(event["error_class"].is_string());
        assert!(!output.contains("sentinel"));
    }
}

#[test]
fn invalid_script_allowlists_stop_startup_with_their_reason_and_no_value() {
    // A partial list could allow a different file (a comma inside a path) or nothing at all
    // (a space- or colon-separated list), so each stops startup and says why.
    for (value, reason) in [
        (
            "/opt/sentinel/notify,v2-sentinel.sh",
            "script_allowlist_invalid_path",
        ),
        (
            "/opt/sentinel/a.sh:/opt/sentinel/b.sh",
            "script_allowlist_separator_in_entry",
        ),
        (
            "/opt/sentinel/a.sh /opt/sentinel/b.sh",
            "script_allowlist_separator_in_entry",
        ),
        ("/opt/sentinel/a.sh,,/opt/b", "script_allowlist_empty_entry"),
    ] {
        let (status, output) = run(&[("HRRDARR_ALLOWED_SCRIPT_PATHS", value)]);
        assert!(!status.success());
        let event: Value = serde_json::from_str(output.trim()).unwrap();
        assert_eq!(event["event"], "process_failed");
        assert_eq!(event["phase"], "script_configuration");
        assert_eq!(event["error_class"], reason, "{value:?}");
        assert!(!output.contains("sentinel"), "{output}");
    }
}

/// Starts the server until `event` is logged, then stops it; returns everything it printed.
fn output_until_event(env: &[(&str, &str)], event: &str) -> String {
    let dir = Scratch(std::env::temp_dir().join(format!("hrrdarr-log-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("output");
    let output = std::fs::File::create(&path).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_hrrdarr"))
        .env_clear()
        .env("HRRDARR_DATABASE_PATH", dir.0.join("db"))
        .env("HRRDARR_BIND", "127.0.0.1:0")
        .envs(env.iter().copied())
        .current_dir(&dir.0)
        .stdout(output.try_clone().unwrap())
        .stderr(output)
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(30);
    let text = loop {
        let text = std::fs::read_to_string(&path).unwrap_or_default();
        let exited = child.try_wait().unwrap().is_some();
        if text.contains(event) || exited || Instant::now() >= deadline || text.len() > 64 * 1024 {
            break text;
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let _ = child.kill();
    let _ = child.wait();
    text
}

#[test]
fn script_allowlist_state_is_logged_once_at_startup_without_paths() {
    for (env, configured, allowed) in [
        (vec![], false, 0),
        (vec![("HRRDARR_ALLOWED_SCRIPT_PATHS", "")], true, 0),
        (
            vec![(
                "HRRDARR_ALLOWED_SCRIPT_PATHS",
                "/opt/sentinel/a, /opt/sentinel/b,/opt/sentinel/a",
            )],
            true,
            2,
        ),
    ] {
        let output = output_until_event(&env, "notification_script_allowlist");
        let records: Vec<Value> = output
            .lines()
            .filter(|line| line.contains("notification_script_allowlist"))
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(
            records,
            vec![
                json!({"level":"INFO","event":"notification_script_allowlist","configured":configured,"allowed_entries":allowed})
            ],
            "{output}"
        );
        assert!(!output.contains("sentinel"), "{output}");
    }
}

#[test]
fn installed_catalog_fixture_rejects_external_origins_and_nonlocal_instances() {
    let local = "http://127.0.0.1:31234/";
    for config in [
        vec![("HRRDARR_TEST_METADATA_ORIGIN", "https://example.invalid/")],
        vec![
            ("HRRDARR_TEST_METADATA_ORIGIN", local),
            ("TURSO_DATABASE_URL", SECRET),
        ],
        vec![
            ("HRRDARR_TEST_METADATA_ORIGIN", local),
            ("HRRDARR_BIND", "0.0.0.0:0"),
        ],
    ] {
        let (status, output) = run(&config);
        assert!(!status.success());
        assert!(!output.contains(SECRET) && !output.contains("example.invalid"));
        let event: Value = serde_json::from_str(output.trim()).unwrap();
        assert_eq!(event["phase"], "metadata_client");
    }
}
