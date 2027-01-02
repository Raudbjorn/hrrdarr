//! Real native endpoint checks; no source snapshot or filesystem import effects.
use hrrdarr::{db::Database, import_policy};
use serde_json::{Value, json};
use std::sync::Arc;

struct Scratch(std::path::PathBuf);
impl Scratch {
    fn new() -> Self {
        let path =
            std::env::temp_dir().join(format!("hrrdarr-import-policy-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&path).unwrap();
        Self(path)
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
struct Server(tokio::task::JoinHandle<()>);
impl Server {
    async fn stop(mut self) {
        self.0.abort();
        let _ = (&mut self.0).await;
    }
}
impl Drop for Server {
    fn drop(&mut self) {
        self.0.abort();
    }
}
async fn server(db: Arc<Database>) -> (String, Server) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let app = import_policy::router(db);
    (
        base,
        Server(tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap()
        })),
    )
}
async fn raw_request(base: &str, method: &str, path: &str, body: String) -> (u16, Value) {
    let response = reqwest::Client::builder()
        .no_proxy()
        .timeout(std::time::Duration::from_secs(10))
        .build()
        .unwrap()
        .request(method.parse().unwrap(), format!("{base}{path}"))
        .header("content-type", "application/json")
        .body(body)
        .send()
        .await
        .unwrap();
    let status = response.status().as_u16();
    let bytes = response.bytes().await.unwrap();
    assert!(bytes.len() <= 32 * 1024);
    (
        status,
        if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes)
                .unwrap_or_else(|_| panic!("non-JSON policy response, status {status}"))
        },
    )
}
async fn request(base: &str, method: &str, path: &str, body: Value) -> (u16, Value) {
    raw_request(base, method, path, body.to_string()).await
}
fn input(revision: i64) -> Value {
    json!({"revision":revision,"skip_free_space_check_when_importing":false,"minimum_free_space_mib":100,"download_client_working_folders":"_UNPACK_|_FAILED_","use_hardlinks":true,"import_extra_files":false,"extra_file_extensions":"srt"})
}
async fn get(base: &str, media: &str) -> Value {
    let (status, value) = request(
        base,
        "GET",
        &format!("/api/v1/{media}/import-policy"),
        Value::Null,
    )
    .await;
    assert_eq!(status, 200);
    value
}
async fn local(c: &libsql::Connection, media: &str) -> i64 {
    c.query(
        "SELECT locally_edited FROM import_policies WHERE media_type=?",
        [media],
    )
    .await
    .unwrap()
    .next()
    .await
    .unwrap()
    .unwrap()
    .get(0)
    .unwrap()
}

#[tokio::test]
async fn import_policy_defaults_domain_isolation_and_cas() {
    let scratch = Scratch::new();
    let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
    let c = db.connect().await.unwrap();
    let (base, _server) = server(db).await;
    for media in ["tv", "movies"] {
        let value = get(&base, media).await;
        // Reasoning: migration 0255 added POSIX permissions and file-date policy columns
        // (`set_permissions_linux`, `chmod_folder`, `chown_group`, `file_date`) to
        // `import_policies` (`api.006`/`ui.014`); defaults match upstream Sonarr/Radarr.
        // #692: an unedited domain exposes its reference defaults, never the other domain's controls.
        let scope = if media == "tv" {
            json!({"media_type":"tv","episode_title_required":"always","skip_free_space_check_when_grabbing":false,
                "user_rejected_extensions":"","season_pack_upgrade":"all","season_pack_upgrade_threshold":100.0})
        } else {
            json!({"media_type":"movies","auto_rename_folders":false})
        };
        assert_eq!(
            value,
            json!({
                "media_type": media,
                "media_management": {
                    "create_empty_folders":false, "delete_empty_folders":false,
                    "rescan_after_refresh":"always", "enable_media_info":true,
                    "use_script_import":false,"script_import_path":"","scope":scope
                },
                "revision": 1,
                "skip_free_space_check_when_importing": false,
                "minimum_free_space_mib": 100,
                "download_client_working_folders": "_UNPACK_|_FAILED_",
                "use_hardlinks": true,
                "import_extra_files": false,
                "extra_file_extensions": "srt",
                "set_permissions_linux": false,
                "chmod_folder": "755",
                "chown_group": null,
                "file_date": "none",
                "unmonitor_deleted_files": false
            })
        );
        assert_eq!(local(&c, media).await, 0);
    }
    let mut tv = input(1);
    tv["skip_free_space_check_when_importing"] = json!(true);
    tv["minimum_free_space_mib"] = json!(250);
    tv["download_client_working_folders"] = json!(" custom||prefix ");
    tv["use_hardlinks"] = json!(false);
    tv["import_extra_files"] = json!(true);
    tv["extra_file_extensions"] = json!("SRT, .sub,,srt");
    let (status, saved) = request(&base, "PUT", "/api/v1/tv/import-policy", tv.clone()).await;
    assert_eq!(status, 200);
    assert_eq!(saved["revision"], 2);
    assert_eq!(saved["download_client_working_folders"], " custom||prefix ");
    assert_eq!(saved["use_hardlinks"], false);
    assert_eq!(saved["import_extra_files"], true);
    assert_eq!(saved["extra_file_extensions"], "srt,sub");
    assert_eq!(local(&c, "tv").await, 1);
    assert_eq!(local(&c, "movies").await, 0);
    assert_eq!(get(&base, "movies").await["revision"], 1);
    assert_eq!(
        request(&base, "PUT", "/api/v1/tv/import-policy", tv)
            .await
            .0,
        409
    );
    assert_eq!(get(&base, "tv").await, saved);
    let (left, right) = tokio::join!(
        request(&base, "PUT", "/api/v1/movies/import-policy", input(1)),
        request(&base, "PUT", "/api/v1/movies/import-policy", input(1))
    );
    let mut statuses = [left.0, right.0];
    statuses.sort();
    assert_eq!(statuses, [200, 409]);
    assert_eq!(get(&base, "movies").await["revision"], 2);
    // No-op saves still establish explicit local intent and advance the CAS token.
    assert_eq!(local(&c, "movies").await, 1);
    _server.stop().await;
}
#[tokio::test]
async fn import_policy_strict_http_bounds_and_canonical_empty() {
    let scratch = Scratch::new();
    let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
    let (base, _server) = server(db).await;
    let path = "/api/v1/tv/import-policy";
    let initial = get(&base, "tv").await;
    for (field, value) in [
        ("minimum_free_space_mib", json!(99)),
        ("minimum_free_space_mib", json!(2147483648_i64)),
        ("minimum_free_space_mib", json!(100.5)),
        ("revision", json!(0)),
        ("revision", json!(9007199254740992_i64)),
        ("skip_free_space_check_when_importing", json!("false")),
        ("download_client_working_folders", json!("é".repeat(2049))),
        ("download_client_working_folders", json!(null)),
        ("unknown", json!(true)),
        ("media_type", json!("movies")),
    ] {
        let mut body = input(1);
        body[field] = value;
        assert_eq!(request(&base, "PUT", path, body).await.0, 400, "{field}");
        assert_eq!(get(&base, "tv").await, initial);
    }
    for method in ["GET", "PUT"] {
        assert_eq!(
            request(&base, method, "/api/v1/tv/import-policy?extra=1", input(1))
                .await
                .0,
            400
        );
    }
    assert_eq!(raw_request(&base, "PUT", path, "{".into()).await.0, 400);
    assert_eq!(
        raw_request(&base, "PUT", path, " ".repeat(64 * 1024 + 1))
            .await
            .0,
        400
    );
    let mut maximum = input(1);
    maximum["minimum_free_space_mib"] = json!(2147483647_i64);
    maximum["download_client_working_folders"] = json!("é".repeat(2048));
    let (status, value) = request(&base, "PUT", path, maximum).await;
    assert_eq!(status, 200);
    assert_eq!(
        value["download_client_working_folders"]
            .as_str()
            .unwrap()
            .len(),
        4096
    );
    // Legal maximum decoded text must remain accepted when escaped at six bytes per character.
    let escaped = format!(
        "{{\"revision\":2,\"skip_free_space_check_when_importing\":false,\"minimum_free_space_mib\":100,\"download_client_working_folders\":\"{}\",\"use_hardlinks\":true,\"import_extra_files\":false,\"extra_file_extensions\":\"{}srt\"}}",
        "\\u0061".repeat(4096),
        "\\u0020".repeat(4093)
    );
    assert_eq!(raw_request(&base, "PUT", path, escaped).await.0, 200);
    let mut empty = input(3);
    empty["download_client_working_folders"] = json!("");
    let (status, value) = request(&base, "PUT", path, empty).await;
    assert_eq!(status, 200);
    assert_eq!(
        value["download_client_working_folders"],
        "_UNPACK_|_FAILED_"
    );
    // Preserve exact literal source intent, including whitespace and inert NUL.
    let mut literal = input(4);
    literal["download_client_working_folders"] = json!(" a\t|\n|\0 ");
    let (status, value) = request(&base, "PUT", path, literal).await;
    assert_eq!(status, 200);
    assert_eq!(value["download_client_working_folders"], " a\t|\n|\0 ");
    _server.stop().await;
}
#[tokio::test]
async fn import_policy_storage_failure_rolls_back_and_read_corruption_is_explicit() {
    let scratch = Scratch::new();
    let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
    let c = db.connect().await.unwrap();
    let (base, _server) = server(db).await;
    let path = "/api/v1/movies/import-policy";
    c.execute_batch("CREATE TABLE policy_test_audit(value INTEGER);CREATE TRIGGER policy_test_fail AFTER UPDATE ON import_policies WHEN NEW.minimum_free_space_mib=777 BEGIN INSERT INTO policy_test_audit VALUES(1);SELECT RAISE(ABORT,'fixture rollback');END;").await.unwrap();
    let initial = get(&base, "movies").await;
    let mut fail = input(1);
    fail["minimum_free_space_mib"] = json!(777);
    let (status, error) = request(&base, "PUT", path, fail).await;
    assert_eq!(status, 503);
    assert_eq!(error["error"]["code"], "import_policy_storage_error");
    assert_eq!(get(&base, "movies").await, initial);
    assert_eq!(local(&c, "movies").await, 0);
    assert_eq!(
        c.query("SELECT count(*) FROM policy_test_audit", ())
            .await
            .unwrap()
            .next()
            .await
            .unwrap()
            .unwrap()
            .get::<i64>(0)
            .unwrap(),
        0
    );
    c.execute_batch("DROP TRIGGER policy_test_fail;PRAGMA ignore_check_constraints=ON;UPDATE import_policies SET download_client_working_folders=printf('%5000s','x') WHERE media_type='movies';PRAGMA ignore_check_constraints=OFF;").await.unwrap();
    let (status, error) = request(&base, "GET", path, Value::Null).await;
    assert_eq!(status, 503);
    assert_eq!(error["error"]["code"], "import_policy_invalid");
    assert_eq!(get(&base, "tv").await["revision"], 1);
    _server.stop().await;
}

/// api.006 / ui.014: POSIX permissions (`set_permissions_linux`, `chmod_folder`, `chown_group`)
/// and `file_date` round-trip, strict validation, domain-scoped enums, legacy omission semantics,
/// and domain isolation.
#[tokio::test]
async fn import_policy_permissions_and_file_date_validation_and_domain_isolation() {
    let scratch = Scratch::new();
    let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
    let (base, _server) = server(db).await;

    // Valid TV update with POSIX permissions + TV file_date values.
    let mut tv = input(1);
    tv["set_permissions_linux"] = json!(true);
    tv["chmod_folder"] = json!("0750");
    tv["chown_group"] = json!("media");
    tv["file_date"] = json!("local_air_date");
    tv["unmonitor_deleted_files"] = json!(true);
    let (status, saved) = request(&base, "PUT", "/api/v1/tv/import-policy", tv).await;
    assert_eq!(status, 200, "{saved}");
    assert_eq!(saved["revision"], 2);
    assert_eq!(saved["set_permissions_linux"], true);
    assert_eq!(saved["chmod_folder"], "0750");
    assert_eq!(saved["chown_group"], "media");
    assert_eq!(saved["file_date"], "local_air_date");

    // Movies remains isolated at defaults.
    let movies_default = get(&base, "movies").await;
    assert_eq!(movies_default["set_permissions_linux"], false);
    assert_eq!(movies_default["chmod_folder"], "755");
    assert_eq!(movies_default["chown_group"], Value::Null);
    assert_eq!(movies_default["file_date"], "none");
    assert_eq!(movies_default["unmonitor_deleted_files"], false);

    // Omitting the 4 new fields on a legacy 7-field PUT preserves their persisted values.
    let (status, preserved) = request(&base, "PUT", "/api/v1/tv/import-policy", input(2)).await;
    assert_eq!(status, 200, "{preserved}");
    assert_eq!(preserved["revision"], 3);
    assert_eq!(preserved["set_permissions_linux"], true);
    assert_eq!(preserved["chmod_folder"], "0750");
    assert_eq!(preserved["chown_group"], "media");
    assert_eq!(preserved["file_date"], "local_air_date");
    assert_eq!(preserved["unmonitor_deleted_files"], true);

    // Clearing chown_group with empty string, switching to utc_air_date and 4-digit octal.
    let mut tv2 = input(3);
    tv2["chmod_folder"] = json!("2775");
    tv2["chown_group"] = json!("");
    tv2["file_date"] = json!("utc_air_date");
    let (status, saved2) = request(&base, "PUT", "/api/v1/tv/import-policy", tv2).await;
    assert_eq!(status, 200, "{saved2}");
    assert_eq!(saved2["chmod_folder"], "2775");
    assert_eq!(saved2["chown_group"], Value::Null);
    assert_eq!(saved2["file_date"], "utc_air_date");

    // Valid Movie file_date values (`cinemas`, `release`, `none`) and numeric GID.
    let mut mov = input(1);
    mov["set_permissions_linux"] = json!(true);
    mov["chmod_folder"] = json!("775");
    mov["chown_group"] = json!("1000");
    mov["file_date"] = json!("cinemas");
    let (status, mov_saved) = request(&base, "PUT", "/api/v1/movies/import-policy", mov).await;
    assert_eq!(status, 200, "{mov_saved}");
    assert_eq!(mov_saved["file_date"], "cinemas");
    assert_eq!(mov_saved["chown_group"], "1000");
    let mut mov2 = input(2);
    mov2["file_date"] = json!("release");
    mov2["chown_group"] = json!(null);
    let (status, mov_saved2) = request(&base, "PUT", "/api/v1/movies/import-policy", mov2).await;
    assert_eq!(status, 200, "{mov_saved2}");
    assert_eq!(mov_saved2["file_date"], "release");
    assert_eq!(mov_saved2["chown_group"], Value::Null);

    // Reject invalid chmod_folder, chown_group, cross-domain file_date, and null non-nullable fields.
    let tv_rev = get(&base, "tv").await["revision"].as_i64().unwrap();
    for (field, value) in [
        ("set_permissions_linux", json!(null)),
        ("set_permissions_linux", json!("true")),
        ("chmod_folder", json!(null)),
        ("chmod_folder", json!("")),
        ("chmod_folder", json!("75")),
        ("chmod_folder", json!("0800")),
        ("chmod_folder", json!("999")),
        ("chmod_folder", json!("rwxr-xr-x")),
        ("chmod_folder", json!("077777")),
        ("chown_group", json!("bad:group")),
        ("chown_group", json!("   ")),
        ("chown_group", json!("has space")),
        ("chown_group", json!("-leading-dash")),
        ("chown_group", json!("a".repeat(257))),
        ("file_date", json!(null)),
        ("unmonitor_deleted_files", json!(null)),
        ("file_date", json!("invalid")),
        ("file_date", json!("cinemas")),
        ("file_date", json!("release")),
    ] {
        let mut bad = input(tv_rev);
        bad[field] = value.clone();
        let (st, err) = request(&base, "PUT", "/api/v1/tv/import-policy", bad).await;
        assert_eq!(st, 400, "tv {field}={value}: {err}");
    }
    let mov_rev = get(&base, "movies").await["revision"].as_i64().unwrap();
    for cross in ["local_air_date", "utc_air_date", "unknown"] {
        let mut bad = input(mov_rev);
        bad["file_date"] = json!(cross);
        let (st, err) = request(&base, "PUT", "/api/v1/movies/import-policy", bad).await;
        assert_eq!(st, 400, "movies file_date={cross}: {err}");
    }
    _server.stop().await;
}

/// per.006: static codebase audit asserting zero production SQL `LIKE` queries against JSON columns
/// across `src/` (JSON columns must be queried structurally via `json_extract`/`json_each`, never
/// textually with `LIKE`).
#[test]
fn per_006_no_sql_like_queries_against_json_columns_in_production_src() {
    use std::collections::BTreeSet;
    use std::path::{Path, PathBuf};

    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let mut json_cols = BTreeSet::new();
    for schema_rel in [
        "docs/architecture/schema.snapshot.sql",
        "migrations/0258_readiness_schema.sql",
    ] {
        let sql = std::fs::read_to_string(manifest.join(schema_rel)).unwrap();
        // Extract every `*_json` identifier and every column validated by `json_valid(<col>)`.
        let mut rest = sql.as_str();
        while let Some(pos) = rest.find("json_valid(") {
            let after = &rest[pos + "json_valid(".len()..];
            if let Some(end) = after.find(')') {
                let col = after[..end].trim();
                if !col.is_empty() && col.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
                    json_cols.insert(col.to_ascii_lowercase());
                }
            }
            rest = after;
        }
        for token in sql.split(|c: char| !c.is_ascii_alphanumeric() && c != '_') {
            if token.ends_with("_json") && token.len() > 5 {
                json_cols.insert(token.to_ascii_lowercase());
            }
        }
    }
    assert!(
        json_cols.contains("languages_json") && json_cols.contains("media_info_json"),
        "expected schema JSON columns to be discovered, got {json_cols:?}"
    );

    fn collect_rs(dir: &Path, out: &mut Vec<PathBuf>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if path.is_dir() {
                if name != "tests" {
                    collect_rs(&path, out);
                }
            } else if name.ends_with(".rs") && !name.ends_with("_tests.rs") && name != "tests.rs" {
                out.push(path);
            }
        }
    }

    let mut files = Vec::new();
    collect_rs(&manifest.join("src"), &mut files);
    assert!(!files.is_empty());

    let mut violations = Vec::new();
    for file in files {
        let content = std::fs::read_to_string(&file).unwrap();
        // Exclude inline `#[cfg(test)]` modules at the bottom of production files.
        let prod = content
            .split("\n#[cfg(test)]")
            .next()
            .unwrap_or(content.as_str());
        for (idx, line) in prod.lines().enumerate() {
            let upper = line.to_ascii_uppercase();
            if !upper.contains(" LIKE ") {
                continue;
            }
            let lower = line.to_ascii_lowercase();
            for col in &json_cols {
                for pattern in [
                    format!("{col} like "),
                    format!("{col} not like "),
                    format!(".{col} like "),
                    format!(".{col} not like "),
                ] {
                    if lower.contains(&pattern) {
                        violations.push(format!(
                            "{}:{}: {}",
                            file.strip_prefix(&manifest).unwrap().display(),
                            idx + 1,
                            line.trim()
                        ));
                    }
                }
            }
        }
    }
    assert!(
        violations.is_empty(),
        "Found SQL LIKE queries against JSON columns in production code:\n{}",
        violations.join("\n")
    );
}

#[tokio::test]
async fn media_management_import_decisions() {
    use hrrdarr::{
        db::MediaTarget,
        import::{self, ImportInput, ManualImportRequest, Mode},
    };
    use std::os::unix::fs::PermissionsExt;
    // Isolate the deployment allowlist from parallel tests without mutating the process environment.
    let Ok(root) = std::env::var("HRRDARR_TEST_IMPORT_ROOT") else {
        let scratch = Scratch::new();
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "import_policy_api::media_management_import_decisions",
                "--nocapture",
            ])
            .env("HRRDARR_TEST_IMPORT_ROOT", &scratch.0)
            .env("HRRDARR_ALLOWED_SCRIPT_PATHS", scratch.0.join("decide"))
            .status()
            .unwrap();
        assert!(status.success() && scratch.0.join("db").exists());
        return;
    };
    let db = Arc::new(Database::open_local(format!("{root}/db")).await.unwrap());
    let c = db.connect().await.unwrap();
    c.execute_batch(&format!(
        "INSERT INTO series(id,title,path) VALUES(1,'Harbor','{root}/tv');
        INSERT INTO seasons(series_id,number) VALUES(1,1);
        INSERT INTO episodes(id,series_id,season,number,title) VALUES(1,1,1,1,'Pilot');
        INSERT INTO movie_metadata(id,title,year) VALUES(1,'Film',2020);
        INSERT INTO movies(id,metadata_id,path) VALUES(1,1,'{root}/movies');"
    ))
    .await
    .unwrap();
    let (base, _server) = server(db.clone()).await;
    for media in ["tv", "movies"] {
        let source = format!("{root}/{media} source.mkv");
        let destination = format!("{root}/{media}/video.mkv");
        std::fs::create_dir(format!("{root}/{media}")).unwrap();
        std::fs::write(&source, b"media").unwrap();
        let request_body = || {
            ImportInput::Typed(ManualImportRequest {
                quality_id: None,
                languages: None,
                target: if media == "tv" {
                    MediaTarget::Episode(1)
                } else {
                    MediaTarget::Movie(1)
                },
                source: source.clone(),
                mode: Mode::Copy,
                destination: destination.clone(),
            })
        };
        let mut update = input(1);
        update["media_management"] = get(&base, media).await["media_management"].take();
        update["media_management"]["use_script_import"] = json!(true);
        update["media_management"]["script_import_path"] = json!(format!("{root}/decide"));
        if media == "tv" {
            update["media_management"]["scope"]["user_rejected_extensions"] = json!(" .MKV,foo");
        }
        let (status, response) = request(
            &base,
            "PUT",
            &format!("/api/v1/{media}/import-policy"),
            update,
        )
        .await;
        assert_eq!(status, 200, "{response}");
        if media == "tv" {
            assert!(import::preview(db.clone(), request_body()).await.is_err());
            c.execute("UPDATE tv_rejected_extensions SET extensions='foo'", ())
                .await
                .unwrap();
        }
        let op = import::preview(db.clone(), request_body())
            .await
            .unwrap()
            .id
            .to_string();
        let script = format!("{root}/decide");
        let denied = format!("{root}/unlisted");
        c.execute("UPDATE import_policies SET media_management_json=json_set(media_management_json,'$.script_import_path',?) WHERE media_type=?",libsql::params![denied,media]).await.unwrap();
        assert!(import::execute(db.clone(), &op).await.is_err());
        assert_eq!(
            import::status(db.clone(), &op)
                .await
                .unwrap()
                .error_code
                .as_deref(),
            Some("script_not_allowed")
        );
        c.execute("UPDATE import_policies SET media_management_json=json_set(media_management_json,'$.script_import_path',?) WHERE media_type=?",libsql::params![script.clone(),media]).await.unwrap();
        let check = if media == "tv" {
            r#"[ "$Sonarr_SourcePath" = "$1" ] && [ "$Sonarr_DestinationPath" = "$2" ] && [ "$Sonarr_Series_Title" = Harbor ] && [ "$Sonarr_EpisodeFile_EpisodeNumbers" = 1 ]"#
        } else {
            r#"[ "$Radarr_SourcePath" = "$1" ] && [ "$Radarr_DestinationPath" = "$2" ] && [ "$Radarr_Movie_Title" = Film ] && [ "$Radarr_Movie_Year" = 2020 ]"#
        };
        for (body, code) in [
            ("echo '[MoveStatus] DeferMove'", "script_import_deferred"),
            ("echo reject", "script_import_rejected"),
            ("exit 1", "script_failed"),
            ("printf '%09000d' 0; echo reject", "script_output_invalid"),
        ] {
            std::fs::write(&script, format!("#!/bin/sh\n{check} || exit 1\n{body}\n")).unwrap();
            std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
            assert!(import::execute(db.clone(), &op).await.is_err());
            let current = import::status(db.clone(), &op).await.unwrap();
            assert_eq!(current.status, "preview");
            assert_eq!(current.error_code.as_deref(), Some(code));
            assert!(!std::path::Path::new(&destination).exists());
            assert_eq!(std::fs::read(&source).unwrap(), b"media");
        }
        let calls = format!("{root}/{media}-calls");
        std::fs::write(
            &script,
            format!("#!/bin/sh\necho called >> '{calls}'\necho import\n"),
        )
        .unwrap();
        let (first, second) = tokio::join!(
            import::execute(db.clone(), &op),
            import::execute(db.clone(), &op)
        );
        assert!(first.is_ok() || second.is_ok());
        assert_eq!(std::fs::read_to_string(calls).unwrap(), "called\n");
        assert_eq!(
            import::status(db.clone(), &op).await.unwrap().status,
            "complete"
        );
        assert_eq!(std::fs::read(&destination).unwrap(), b"media");
    }
}
