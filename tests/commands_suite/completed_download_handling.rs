use hrrdarr::{
    db::Database,
    snapshots::{self, Application},
};
use serde_json::{Value, json};
use std::sync::Arc;
static SNAPSHOTS: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
// Mirrors the private refresh-schedule bound in `completed_download_handling` (MAX_SCHEDULES).
const SCHEDULE_CAP: i64 = 64;
// One more enabled client than the cap, so any CDH activation needs a slot it cannot get.
const LEGACY_CLIENTS: i64 = SCHEDULE_CAP + 1;
struct Scratch(std::path::PathBuf);
impl Scratch {
    fn new() -> Self {
        let p = std::env::temp_dir().join(format!("hrrdarr-cdh-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&p).unwrap();
        Self(p)
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).unwrap();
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
async fn request(base: &str, method: &str, path: &str, v: Value) -> (u16, Value) {
    let r = reqwest::Client::builder()
        .no_proxy()
        .timeout(std::time::Duration::from_secs(10))
        .build()
        .unwrap()
        .request(method.parse().unwrap(), format!("{base}{path}"))
        .header("content-type", "application/json")
        .body(v.to_string())
        .send()
        .await
        .unwrap();
    let status = r.status().as_u16();
    let text = r.text().await.unwrap();
    (
        status,
        if status == 204 {
            Value::Null
        } else {
            serde_json::from_str(&text).unwrap()
        },
    )
}
async fn server(db: Arc<Database>) -> (String, Server) {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    let app = hrrdarr::completed_download_handling::router(db.clone())
        .merge(hrrdarr::commands::router(db.clone()))
        .merge(hrrdarr::providers::router(db, None));
    (
        base,
        Server(tokio::spawn(
            async move { axum::serve(l, app).await.unwrap() },
        )),
    )
}
async fn fixture(s: &Scratch, version: i64, suffix: &str, extra: &str) -> Vec<u8> {
    let p = s.0.join(format!("source-{version}-{suffix}"));
    let db = libsql::Builder::new_local(&p).build().await.unwrap();
    let c = db.connect().unwrap();
    c.execute_batch(&format!("CREATE TABLE VersionInfo(Version INTEGER);INSERT INTO VersionInfo VALUES({version});CREATE TABLE Tags(Id INTEGER,Label TEXT);INSERT INTO Tags VALUES(7,'Imported'),(8,'unused');")).await.unwrap();
    let sql = match version {
        233 => {
            "CREATE TABLE Series(Id INTEGER,TvdbId INTEGER,Title TEXT,Year INTEGER,Path TEXT,Monitored INTEGER,Seasons TEXT,Tags TEXT);INSERT INTO Series VALUES(1,233,'TV',2020,'/tv/imported',1,'[]','[7]');CREATE TABLE Episodes(Id INTEGER,SeriesId INTEGER,SeasonNumber INTEGER,EpisodeNumber INTEGER,Title TEXT,Monitored INTEGER,EpisodeFileId INTEGER);CREATE TABLE EpisodeFiles(Id INTEGER,SeriesId INTEGER,RelativePath TEXT);"
        }
        206 => {
            "CREATE TABLE Movies(Id INTEGER,TmdbId INTEGER,ImdbId TEXT,Title TEXT,Year INTEGER,Path TEXT,Monitored INTEGER,MovieFileId INTEGER,Tags TEXT);INSERT INTO Movies VALUES(1,206,NULL,'Old',2020,'/movies/old',1,0,'[7]');CREATE TABLE MovieFiles(Id INTEGER,MovieId INTEGER,RelativePath TEXT,Edition TEXT);"
        }
        _ => {
            "CREATE TABLE MovieMetadata(Id INTEGER,TmdbId INTEGER,ImdbId TEXT,Title TEXT,Year INTEGER);INSERT INTO MovieMetadata VALUES(10,242,NULL,'New',2020);CREATE TABLE Movies(Id INTEGER,MovieMetadataId INTEGER,Path TEXT,Monitored INTEGER,MovieFileId INTEGER,Tags TEXT);INSERT INTO Movies VALUES(1,10,'/movies/new',1,0,'[7]');CREATE TABLE MovieFiles(Id INTEGER,MovieId INTEGER,RelativePath TEXT,Edition TEXT);"
        }
    };
    c.execute_batch(sql).await.unwrap();
    c.execute_batch(extra).await.unwrap();
    drop(c);
    drop(db);
    std::fs::read(p).unwrap()
}
async fn scalar(c: &libsql::Connection, sql: &str) -> i64 {
    c.query(sql, ())
        .await
        .unwrap()
        .next()
        .await
        .unwrap()
        .unwrap()
        .get(0)
        .unwrap()
}
fn client_input() -> Value {
    json!({"name":"CDH fixture","enabled":true,"priority":1,"settings":{"implementation":"qbittorrent","endpoint":"http://127.0.0.1:9","tv":{"category":"tv","imported_category":null,"recent_priority":0,"older_priority":0},"movies":{"category":"movies","imported_category":null,"recent_priority":0,"older_priority":0}}})
}
async fn settings(base: &str, media: &str) -> Value {
    let (code, value) = request(
        base,
        "GET",
        &format!("/api/v1/{media}/completed-download-handling"),
        Value::Null,
    )
    .await;
    assert_eq!(code, 200, "{value}");
    value
}
async fn master(base: &str, media: &str, enabled: bool) -> Value {
    let current = settings(base, media).await;
    let (code, value) = request(
        base,
        "PUT",
        &format!("/api/v1/{media}/completed-download-handling"),
        json!({"revision":current["revision"],"enabled":enabled}),
    )
    .await;
    assert_eq!(code, 200, "{value}");
    value
}
async fn policy(base: &str, id: &Value, media: &str) -> Value {
    let (code, v) = request(
        base,
        "GET",
        &format!(
            "/api/v1/download-processing/policies/{}/{media}",
            id.as_str().unwrap()
        ),
        Value::Null,
    )
    .await;
    assert_eq!(code, 200, "{v}");
    v
}
#[tokio::test]
async fn both_domain_default_authority_master_override_suppression_and_cas() {
    let scratch = Scratch::new();
    let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
    let (base, server) = server(db.clone()).await;
    for media in ["tv", "movies"] {
        assert_eq!(
            settings(&base, media).await["reconciliation_reason"],
            "pending",
            "new settings have not yet been reconciled by worker startup"
        );
    }
    let (code, provider) = request(&base, "POST", "/api/v1/providers", client_input()).await;
    assert_eq!(code, 201, "{provider}");
    let id = &provider["id"];
    for media in ["tv", "movies"] {
        let p = policy(&base, id, media).await;
        assert_eq!(p["enabled"], true);
        assert_eq!(p["desired_enabled"], true);
        assert!(p["enabled_override"].is_null());
        let (_, schedules) = request(
            &base,
            "GET",
            "/api/v1/download-refresh/schedules",
            Value::Null,
        )
        .await;
        let schedule = schedules
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["target"]["media_type"] == media)
            .unwrap();
        assert_eq!(schedule["intent"], "inherited");
        assert_eq!(schedule["enabled"], true);
        assert_eq!(schedule["interval_seconds"], 60);
        let path = format!(
            "/api/v1/download-processing/policies/{}/{media}",
            id.as_str().unwrap()
        );
        let (code, v) = request(
            &base,
            "PUT",
            &path,
            json!({"revision":null,"provider_revision":1,"enabled":false,"mode":"copy"}),
        )
        .await;
        assert_eq!(code, 409, "{v}");
        let (code,v)=request(&base,"PUT",&path,json!({"revision":p["revision"],"provider_revision":1,"enabled":true,"mode":"hardlink"})).await;
        assert_eq!(code, 200, "{v}");
        master(&base, media, false).await;
        let p = policy(&base, id, media).await;
        assert_eq!(p["enabled_override"], true);
        assert_eq!(p["enabled"], false);
        assert_eq!(p["desired_enabled"], false);
        master(&base, media, true).await;
        assert_eq!(policy(&base, id, media).await["enabled"], true);
        let p = policy(&base, id, media).await;
        let (code,v)=request(&base,"PUT",&path,json!({"revision":p["revision"],"provider_revision":1,"enabled":false,"mode":"hardlink"})).await;
        assert_eq!(code, 200, "{v}");
        master(&base, media, false).await;
        master(&base, media, true).await;
        let p = policy(&base, id, media).await;
        assert_eq!(p["enabled"], false);
        assert_eq!(p["enabled_override"], false);
        assert_eq!(p["mode"], "hardlink");
        let (code, v) = request(
            &base,
            "PUT",
            &format!("{path}/inherit"),
            json!({"revision":p["revision"],"provider_revision":1,"mode":"hardlink"}),
        )
        .await;
        assert_eq!(code, 200, "{v}");
        assert_eq!(v["enabled"], true);
        let (_, schedules) = request(
            &base,
            "GET",
            "/api/v1/download-refresh/schedules",
            Value::Null,
        )
        .await;
        let old = schedules
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["target"]["media_type"] == media)
            .unwrap();
        let (code, v) = request(
            &base,
            "DELETE",
            "/api/v1/download-refresh/schedules",
            json!({"target":old["target"],"revision":old["revision"]}),
        )
        .await;
        assert_eq!(code, 204, "{v}");
        master(&base, media, false).await;
        master(&base, media, true).await;
        assert_eq!(
            settings(&base, media).await["observation_disabled_scopes"],
            1
        );
        let (_, schedules) = request(
            &base,
            "GET",
            "/api/v1/download-refresh/schedules",
            Value::Null,
        )
        .await;
        assert!(
            !schedules
                .as_array()
                .unwrap()
                .iter()
                .any(|s| s["target"]["media_type"] == media)
        );
        let (code, v) = request(
            &base,
            "PUT",
            "/api/v1/download-refresh/schedules/inherit",
            json!({"target":old["target"],"revision":null,"provider_revision":1}),
        )
        .await;
        assert_eq!(code, 200, "{v}");
        assert!(v["revision"].as_i64().unwrap() > old["revision"].as_i64().unwrap());
        assert_eq!(v["enabled"], true);
    }
    // A provider revision change reauthorizes only current policy/schedule rows, never old receipts.
    let (code,changed)=request(&base,"PUT",&format!("/api/v1/providers/{}",id.as_str().unwrap()),json!({"revision":1,"name":"edited","enabled":true,"priority":1,"settings":provider["settings"]})).await;
    assert_eq!(code, 200, "{changed}");
    for media in ["tv", "movies"] {
        assert_eq!(policy(&base, id, media).await["provider_revision"], 2);
    }
    server.stop().await;
    drop(db);
    let db = Database::open_local(scratch.0.join("db")).await.unwrap();
    let c = db.connect().await.unwrap();
    assert_eq!(scalar(&c,"SELECT count(*) FROM download_processing_policies WHERE enabled=1 AND provider_revision=2").await,2);
}
#[tokio::test]
async fn source_boolean_definedness_replay_local_intent_and_rollback() {
    let _snapshot_import_guard = crate::IMPORT_LOCK.lock().await;
    let _serial = SNAPSHOTS.lock().await;
    for version in [233, 206, 242] {
        for (index, source, enabled, defined) in [
            (0, "", true, false),
            (
                1,
                "INSERT INTO Config VALUES('enablecompleteddownloadhandling','False');",
                false,
                true,
            ),
            (
                2,
                "INSERT INTO Config VALUES('enablecompleteddownloadhandling',NULL);",
                true,
                true,
            ),
            (
                3,
                "INSERT INTO Config VALUES('enablecompleteddownloadhandling','');",
                true,
                true,
            ),
            (
                4,
                "INSERT INTO Config VALUES('enablecompleteddownloadhandling',' tRuE ');",
                true,
                true,
            ),
        ] {
            let scratch = Scratch::new();
            let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
            let bytes = fixture(
                &scratch,
                version,
                &index.to_string(),
                &format!("CREATE TABLE Config(Key TEXT,Value TEXT);{source}"),
            )
            .await;
            let app = if version == 233 {
                Application::Sonarr
            } else {
                Application::Radarr
            };
            let media = if version == 233 { "tv" } else { "movies" };
            assert!(
                !snapshots::import(&db, app, bytes.clone(), true)
                    .await
                    .unwrap()
                    .applied
            );
            let c = db.connect().await.unwrap();
            assert_eq!(scalar(&c, "SELECT count(*) FROM snapshot_imports").await, 0);
            assert!(
                snapshots::import(&db, app, bytes.clone(), false)
                    .await
                    .unwrap()
                    .applied
            );
            let (base, server) = server(db.clone()).await;
            let current = settings(&base, media).await;
            assert_eq!(current["enabled"], enabled);
            assert_eq!(current["defined"], defined);
            let revision = current["revision"].clone();
            assert!(
                snapshots::import(&db, app, bytes.clone(), false)
                    .await
                    .unwrap()
                    .applied
            );
            assert_eq!(settings(&base, media).await["revision"], revision);
            assert_eq!(
                scalar(&c, "SELECT sum(cdh_version) FROM snapshot_imports").await,
                1
            );
            server.stop().await;
        }
    }
    let scratch = Scratch::new();
    let db = Arc::new(Database::open_local(scratch.0.join("local")).await.unwrap());
    let (base, server) = server(db.clone()).await;
    master(&base, "tv", true).await;
    let source=fixture(&scratch,233,"equal","CREATE TABLE Config(Key TEXT,Value TEXT);INSERT INTO Config VALUES('enablecompleteddownloadhandling','True');").await;
    assert!(
        snapshots::import(&db, Application::Sonarr, source, false)
            .await
            .unwrap()
            .applied
    );
    let c = db.connect().await.unwrap();
    assert_eq!(
        scalar(&c, "SELECT sum(cdh_version) FROM snapshot_imports").await,
        0,
        "equal native intent never gains source provenance"
    );
    let bad=fixture(&scratch,233,"bad","CREATE TABLE Config(Key TEXT,Value TEXT);INSERT INTO Config VALUES('enablecompleteddownloadhandling','1');").await;
    let before = scalar(&c, "SELECT count(*) FROM snapshot_imports").await;
    assert!(
        snapshots::import(&db, Application::Sonarr, bad, false)
            .await
            .is_err()
    );
    assert_eq!(
        scalar(&c, "SELECT count(*) FROM snapshot_imports").await,
        before
    );
    server.stop().await;
}
#[tokio::test]
async fn pending_capacity_recovers_through_real_schedule_delete_without_partial_authority() {
    let scratch = Scratch::new();
    let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
    let c = db.connect().await.unwrap();
    let mut first = String::new();
    for i in 0..LEGACY_CLIENTS {
        let id = uuid::Uuid::new_v4().to_string();
        if i == 0 {
            first = id.clone();
        }
        c.execute("INSERT INTO providers(id,implementation,name,enabled,priority,revision,settings_version,endpoint)VALUES(?,'qbittorrent','legacy',1,1,1,1,'http://127.0.0.1:9')",[id.clone()]).await.unwrap();
        c.execute("INSERT INTO provider_scopes(provider_id,implementation,media_type,category,recent_priority,older_priority,initial_state,content_layout,sequential_order,first_last_first,add_tags)VALUES(?,'qbittorrent','tv','tv',0,0,'started','default',0,0,0)",[id]).await.unwrap();
    }
    c.execute("INSERT INTO download_processing_policies(provider_id,media_type,provider_revision,revision,enabled,mode,enabled_override)VALUES(?,'tv',1,1,1,'hardlink',1)",[first.clone()]).await.unwrap();
    c.execute("INSERT INTO download_refresh_schedules(provider_id,media_type,provider_revision,enabled,interval_seconds,next_run_at,intent,requested_enabled)VALUES(?,'tv',1,1,123,100,'explicit',1)",[first.clone()]).await.unwrap();
    let (base, server) = server(db.clone()).await;
    let (code, value) = request(
        &base,
        "PUT",
        "/api/v1/tv/completed-download-handling",
        json!({"enabled":true,"revision":1}),
    )
    .await;
    assert_eq!(code, 429, "{value}");
    assert_eq!(settings(&base, "tv").await["revision"], 1);
    assert_eq!(settings(&base, "tv").await["reconciliation_pending"], true);
    assert_eq!(
        settings(&base, "tv").await["reconciliation_reason"],
        "schedule_limit"
    );
    assert_eq!(
        scalar(&c, "SELECT count(*) FROM download_processing_policies").await,
        1
    );
    assert_eq!(scalar(&c,"SELECT count(*) FROM download_processing_policies WHERE enabled=1 AND enabled_override=1").await,1);
    let (code, v) = request(
        &base,
        "DELETE",
        "/api/v1/download-refresh/schedules",
        json!({"target":{"provider_id":first,"media_type":"tv"},"revision":1}),
    )
    .await;
    assert_eq!(code, 204, "{v}");
    assert_eq!(settings(&base, "tv").await["reconciliation_pending"], false);
    assert!(settings(&base, "tv").await["reconciliation_reason"].is_null());
    assert_eq!(
        scalar(
            &c,
            "SELECT count(*) FROM download_processing_policies WHERE enabled=1"
        )
        .await,
        65
    );
    assert_eq!(
        scalar(
            &c,
            "SELECT count(*) FROM download_refresh_schedules WHERE enabled=1 AND intent='inherited'"
        )
        .await,
        SCHEDULE_CAP
    );
    let before = scalar(&c, "SELECT count(*) FROM providers").await;
    let (code, v) = request(&base, "POST", "/api/v1/providers", client_input()).await;
    assert_eq!(code, 429, "{v}");
    assert_eq!(
        scalar(&c, "SELECT count(*) FROM providers").await,
        before,
        "shared two-domain provider creation rolls back both scopes on capacity failure"
    );
    server.stop().await;
}
#[tokio::test]
async fn snapshot_unavailable_unsupported_malformed_late_failure_and_disabled_clients() {
    let _snapshot_import_guard = crate::IMPORT_LOCK.lock().await;
    let _serial = SNAPSHOTS.lock().await;
    for version in [233, 206, 242] {
        let app = if version == 233 {
            Application::Sonarr
        } else {
            Application::Radarr
        };
        for (i, extra, invalid) in [
            (0, "", false),
            (
                1,
                "CREATE TABLE Config(Key TEXT,Value TEXT);INSERT INTO Config VALUES('EnableCompletedDownloadHandling','False');",
                false,
            ),
            (
                2,
                "CREATE TABLE Config(Key TEXT,Value TEXT,Unknown TEXT);INSERT INTO Config VALUES('enablecompleteddownloadhandling','False','kept');",
                false,
            ),
            (
                3,
                "CREATE TABLE Config(Key TEXT,Value TEXT);INSERT INTO Config VALUES('enablecompleteddownloadhandling','false'),('enablecompleteddownloadhandling','true');",
                true,
            ),
            (
                4,
                "CREATE TABLE Config(Key TEXT,Value TEXT);INSERT INTO Config VALUES('enablecompleteddownloadhandling','garbage');",
                true,
            ),
            (
                5,
                "CREATE TABLE Config(Key TEXT,Value BLOB);INSERT INTO Config VALUES('enablecompleteddownloadhandling',x'0102');",
                true,
            ),
        ] {
            let s = Scratch::new();
            let db = Database::open_local(s.0.join("db")).await.unwrap();
            let c = db.connect().await.unwrap();
            let bytes = fixture(&s, version, &i.to_string(), extra).await;
            let result = snapshots::import(&db, app, bytes, false).await;
            if invalid {
                assert!(result.is_err());
                assert_eq!(scalar(&c, "SELECT count(*) FROM snapshot_imports").await, 0);
            } else {
                let report = result.unwrap();
                assert!(report.applied);
                assert!(report.unsupported.iter().any(|u| {
                    serde_json::to_string(u)
                        .unwrap()
                        .contains("completed download handling")
                }));
                assert_eq!(
                    scalar(&c, "SELECT sum(cdh_version) FROM snapshot_imports").await,
                    0
                );
            }
            assert_eq!(scalar(&c,"SELECT count(*) FROM completed_download_handling_settings WHERE enabled=1 AND defined=0 AND locally_edited=0").await,2);
        }
        let s = Scratch::new();
        let db = Database::open_local(s.0.join("db")).await.unwrap();
        let c = db.connect().await.unwrap();
        let bytes=fixture(&s,version,"rollback","CREATE TABLE Config(Key TEXT,Value TEXT);INSERT INTO Config VALUES('enablecompleteddownloadhandling','False');").await;
        c.execute_batch("CREATE TRIGGER fail_cdh_marker BEFORE UPDATE OF cdh_version ON snapshot_imports BEGIN SELECT RAISE(ABORT,'synthetic late failure');END;").await.unwrap();
        assert!(
            snapshots::import(&db, app, bytes.clone(), false)
                .await
                .is_err()
        );
        assert_eq!(scalar(&c, "SELECT count(*) FROM snapshot_imports").await, 0);
        assert_eq!(scalar(&c, "SELECT count(*) FROM tags").await, 0);
        assert_eq!(scalar(&c,"SELECT count(*) FROM completed_download_handling_settings WHERE enabled=1 AND defined=0 AND revision=1").await,2);
        c.execute("DROP TRIGGER fail_cdh_marker", ()).await.unwrap();
        assert!(
            snapshots::import(&db, app, bytes, false)
                .await
                .unwrap()
                .applied
        );
        let s = Scratch::new();
        let path = s.0.join("db");
        let db = Database::open_local(&path).await.unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        let settings = if version == 233 {
            json!({"host":"127.0.0.1","port":9,"useSsl":false,"tvCategory":"tv","recentTvPriority":0,"olderTvPriority":0})
        } else {
            json!({"host":"127.0.0.1","port":9,"useSsl":false,"movieCategory":"movies","recentMoviePriority":0,"olderMoviePriority":0})
        };
        let extra = format!(
            "CREATE TABLE Config(Key TEXT,Value TEXT);INSERT INTO Config VALUES('enablecompleteddownloadhandling','True');CREATE TABLE DownloadClients(Id INTEGER,Name TEXT,Implementation TEXT,ConfigContract TEXT,Settings TEXT,Priority INTEGER,Enable INTEGER);INSERT INTO DownloadClients VALUES(1,'Client','QBittorrent','QBittorrentSettings','{settings}',1,1);"
        );
        let bytes = fixture(&s, version, "providers", &extra).await;
        let key = hrrdarr::providers::CredentialKey::from_hex(&"ac".repeat(32)).unwrap();
        let report = snapshots::import_with_providers(&db, app, bytes, false, Some(&key))
            .await
            .unwrap();
        assert!(report.applied, "{report:?}");
        let c = db.connect().await.unwrap();
        assert_eq!(
            scalar(&c, "SELECT count(*) FROM providers WHERE enabled=0").await,
            1
        );
        assert_eq!(scalar(&c,"SELECT count(*) FROM download_processing_policies WHERE enabled=0 AND enabled_override IS NULL").await,1);
        assert_eq!(
            scalar(
                &c,
                "SELECT count(*) FROM download_refresh_schedules WHERE enabled=1"
            )
            .await,
            0
        );
    }
}

#[tokio::test]
async fn provider_scope_lifecycle_preserves_intent_and_failed_credentials_are_atomic() {
    for suppressed in ["tv", "movies"] {
        let explicit = if suppressed == "tv" { "movies" } else { "tv" };
        let s = Scratch::new();
        let db = Arc::new(Database::open_local(s.0.join("db")).await.unwrap());
        let (base, server) = server(db.clone()).await;
        let (code, mut provider) =
            request(&base, "POST", "/api/v1/providers", client_input()).await;
        assert_eq!(code, 201, "{provider}");
        let id = provider["id"].clone();
        for media in ["tv", "movies"] {
            let p = policy(&base, &id, media).await;
            let (code,value)=request(&base,"PUT",&format!("/api/v1/download-processing/policies/{}/{media}",id.as_str().unwrap()),json!({"revision":p["revision"],"provider_revision":1,"enabled":false,"mode":"hardlink"})).await;
            assert_eq!(code, 200, "{value}");
        }
        let (_, schedules) = request(
            &base,
            "GET",
            "/api/v1/download-refresh/schedules",
            Value::Null,
        )
        .await;
        for schedule in schedules.as_array().unwrap() {
            let media = schedule["target"]["media_type"].as_str().unwrap();
            let (code, v) = if media == suppressed {
                request(
                    &base,
                    "DELETE",
                    "/api/v1/download-refresh/schedules",
                    json!({"target":schedule["target"],"revision":schedule["revision"]}),
                )
                .await
            } else {
                request(&base,"PUT","/api/v1/download-refresh/schedules",json!({"target":schedule["target"],"revision":schedule["revision"],"provider_revision":1,"enabled":false,"interval_seconds":777})).await
            };
            assert_eq!(code, if media == suppressed { 204 } else { 200 }, "{v}");
        }
        let path = format!("/api/v1/providers/{}", id.as_str().unwrap());
        let c = db.connect().await.unwrap();
        for (enabled, remove_scope) in [(false, false), (true, false), (true, true), (true, false)]
        {
            let mut config = client_input()["settings"].clone();
            if remove_scope {
                config[suppressed] = Value::Null;
            }
            let (code,v)=request(&base,"PUT",&path,json!({"revision":provider["revision"],"name":"lifecycle","enabled":enabled,"priority":1,"settings":config})).await;
            assert_eq!(code, 200, "{v}");
            provider = v;
            // Removed scopes retain intentional off/suppression; re-add cannot infer opt-in.
            assert_eq!(scalar(&c,"SELECT count(*) FROM download_processing_policies WHERE enabled=0 AND enabled_override=0 AND mode_override='hardlink'").await,2);
            assert_eq!(scalar(&c,&format!("SELECT count(*) FROM download_refresh_schedules WHERE media_type='{suppressed}' AND intent='suppressed' AND enabled=0")).await,1);
            assert_eq!(scalar(&c,&format!("SELECT count(*) FROM download_refresh_schedules WHERE media_type='{explicit}' AND intent='explicit' AND requested_enabled=0 AND enabled=0 AND interval_seconds=777")).await,1);
        }
        let before = database_state(&c).await;
        let (code,v)=request(&base,"PUT",&path,json!({"revision":provider["revision"],"name":"must rollback","enabled":false,"priority":1,"settings":client_input()["settings"],"credentials":{"kind":"username_password","username":"synthetic","password":"synthetic"}})).await;
        assert_eq!(code, 503, "{v}");
        assert_eq!(
            database_state(&c).await,
            before,
            "failed credential storage cannot mutate scopes, authority or schedule intent"
        );
        server.stop().await;
        drop(c);
        drop(db);
        let reopened = Database::open_local(s.0.join("db")).await.unwrap();
        let c = reopened.connect().await.unwrap();
        assert_eq!(
            database_state(&c).await,
            before,
            "intent and authority survive reopen unchanged"
        );
    }
}
// Compare every row/column in affected tables; counts alone miss changed revisions
// or partial settings writes on a failed source activation.
async fn database_state(c: &libsql::Connection) -> Vec<String> {
    let mut out = Vec::new();
    for table in [
        "providers",
        "provider_scopes",
        "snapshot_provider_mappings",
        "download_processing_policies",
        "download_refresh_schedules",
        "completed_download_handling_settings",
        "snapshot_imports",
        "snapshot_records",
        "snapshot_mappings",
        "tags",
        "series",
        "movies",
        "movie_metadata",
        "seasons",
        "episodes",
        "episode_files",
        "movie_files",
        "series_tags",
        "movie_tags",
    ] {
        let mut rows = c
            .query(&format!("SELECT * FROM {table} ORDER BY rowid"), ())
            .await
            .unwrap();
        out.push(table.to_owned());
        while let Some(row) = rows.next().await.unwrap() {
            let values = (0..row.column_count())
                .map(|i| format!("{:?}", row.get_value(i).unwrap()))
                .collect::<Vec<_>>();
            out.push(format!("{values:?}"));
        }
    }
    out
}
#[tokio::test]
async fn source_false_governs_later_clients_and_local_false_blocks_source_true() {
    let _snapshot_import_guard = crate::IMPORT_LOCK.lock().await;
    let _serial = SNAPSHOTS.lock().await;
    for version in [233, 206, 242] {
        let app = if version == 233 {
            Application::Sonarr
        } else {
            Application::Radarr
        };
        let media = if version == 233 { "tv" } else { "movies" };
        let s = Scratch::new();
        let db = Arc::new(Database::open_local(s.0.join("db")).await.unwrap());
        let bytes=fixture(&s,version,"source-off","CREATE TABLE Config(Key TEXT,Value TEXT);INSERT INTO Config VALUES('enablecompleteddownloadhandling','False');").await;
        assert!(
            snapshots::import(&db, app, bytes, false)
                .await
                .unwrap()
                .applied
        );
        let (base, server) = server(db.clone()).await;
        let (code, p) = request(&base, "POST", "/api/v1/providers", client_input()).await;
        assert_eq!(code, 201, "{p}");
        let current = policy(&base, &p["id"], media).await;
        assert_eq!(current["enabled"], false);
        assert!(current["enabled_override"].is_null());
        assert_eq!(current["observation_enabled"], false);
        server.stop().await;
        // A separate fresh destination isolates native intent from prior source provenance.
        let db = Arc::new(Database::open_local(s.0.join("native-off")).await.unwrap());
        let (base, server) = self::server(db.clone()).await;
        master(&base, media, false).await;
        let c = db.connect().await.unwrap();
        let before = database_state(&c).await;
        let bytes=fixture(&s,version,"source-on","CREATE TABLE Config(Key TEXT,Value TEXT);INSERT INTO Config VALUES('enablecompleteddownloadhandling','True');").await;
        let report = snapshots::import(&db, app, bytes, false).await.unwrap();
        assert!(!report.applied);
        assert!(report.conflicts > 0);
        assert_eq!(database_state(&c).await, before);
        server.stop().await;
    }
}
/// Seeds LEGACY_CLIENTS enabled legacy qBittorrent scopes, so CDH activation exceeds SCHEDULE_CAP.
async fn legacy_clients(c: &libsql::Connection, media: &str, endpoint: &str) -> Vec<String> {
    let mut ids = Vec::new();
    for _ in 0..LEGACY_CLIENTS {
        let id = uuid::Uuid::new_v4().to_string();
        c.execute("INSERT INTO providers(id,implementation,name,enabled,priority,revision,settings_version,endpoint)VALUES(?,'qbittorrent','legacy',1,1,1,1,?)",libsql::params![id.clone(),endpoint]).await.unwrap();
        c.execute("INSERT INTO provider_scopes(provider_id,implementation,media_type,category,recent_priority,older_priority,initial_state,content_layout,sequential_order,first_last_first,add_tags)VALUES(?,'qbittorrent',?,'owned',0,0,'started','default',0,0,0)",libsql::params![id.clone(),media]).await.unwrap();
        ids.push(id);
    }
    ids
}
fn capacity_source(version: i64, cdh_key: bool) -> String {
    let config = if version == 233 {
        json!({"host":"127.0.0.1","port":9,"tvCategory":"tv"})
    } else {
        json!({"host":"127.0.0.1","port":9,"movieCategory":"movies"})
    };
    // Without the key the plan is true/undefined, equal to the native default (reconcile branch).
    let key = if cdh_key {
        "enablecompleteddownloadhandling"
    } else {
        "unrelated"
    };
    format!(
        "CREATE TABLE Config(Key TEXT,Value TEXT);INSERT INTO Config VALUES('{key}','True');CREATE TABLE DownloadClients(Id INTEGER,Name TEXT,Implementation TEXT,ConfigContract TEXT,Settings TEXT,Priority INTEGER,Enable INTEGER);INSERT INTO DownloadClients VALUES(1,'Source client','QBittorrent','QBittorrentSettings','{config}',1,1);"
    )
}
#[tokio::test]
async fn snapshot_capacity_shortfall_commits_intent_pending_and_activates_when_slot_frees() {
    let _snapshot_import_guard = crate::IMPORT_LOCK.lock().await;
    let _serial = SNAPSHOTS.lock().await;
    for version in [233, 206, 242] {
        for cdh_key in [true, false] {
            let media = if version == 233 { "tv" } else { "movies" };
            let app = if version == 233 {
                Application::Sonarr
            } else {
                Application::Radarr
            };
            let s = Scratch::new();
            let path = s.0.join("db");
            let db = Arc::new(Database::open_local(&path).await.unwrap());
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
            let c = db.connect().await.unwrap();
            // Distinct legacy endpoints keep source-client matching unambiguous; this test isolates
            // capacity. The shared-endpoint shape is pinned separately below.
            let legacy = legacy_clients(&c, media, "http://127.0.0.2:9").await;
            let bytes = fixture(&s, version, "capacity", &capacity_source(version, cdh_key)).await;
            let key = hrrdarr::providers::CredentialKey::from_hex(&"ac".repeat(32)).unwrap();
            let revision_before = scalar(&c, &format!("SELECT revision FROM completed_download_handling_settings WHERE media_type='{media}'")).await;
            // Before this change an overflowed import aborted entirely and could not restore any
            // backup until a slot was freed. Now intent commits and activation is deferred.
            let report =
                snapshots::import_with_providers(&db, app, bytes.clone(), false, Some(&key))
                    .await
                    .unwrap();
            let shape = format!("version {version}, cdh key {cdh_key}");
            assert!(
                report.applied,
                "{shape}: library import commits: {report:?}"
            );
            let library = if version == 233 { "series" } else { "movies" };
            assert_eq!(
                scalar(&c, &format!("SELECT count(*) FROM {library}")).await,
                1,
                "{shape}"
            );
            assert_eq!(
                scalar(&c, "SELECT count(*) FROM snapshot_provider_mappings").await,
                1,
                "{shape}"
            );
            assert_eq!(
                scalar(&c, "SELECT count(*) FROM providers").await,
                LEGACY_CLIENTS + 1,
                "{shape}"
            );
            assert_eq!(
                scalar(&c, "SELECT sum(cdh_version) FROM snapshot_imports").await,
                1,
                "{shape}: stamped, because the intent itself committed"
            );
            // A source key is defined intent (a new settings revision); its absence equals the default.
            assert_eq!(
                scalar(&c, &format!("SELECT defined*10+(revision-{revision_before}) FROM completed_download_handling_settings WHERE media_type='{media}'")).await,
                if cdh_key { 11 } else { 0 },
                "{shape}"
            );
            assert_eq!(
                report.unsupported.iter().any(|u| u
                    .columns
                    .iter()
                    .any(|c| c.contains("refresh schedule capacity reached"))),
                cdh_key,
                "{shape}: only defined source intent is reported as pending: {report:?}"
            );
            assert_eq!(
                scalar(
                    &c,
                    "SELECT count(*) FROM download_processing_policies WHERE enabled=1"
                )
                .await
                    + scalar(&c, "SELECT count(*) FROM download_refresh_schedules").await,
                0,
                "{shape}: reconcile checks capacity before writing, so nothing partially activates"
            );
            let (base, server) = server(db.clone()).await;
            let cdh = settings(&base, media).await;
            assert_eq!(cdh["reconciliation_pending"], true, "{shape}: {cdh}");
            assert_eq!(
                cdh["reconciliation_reason"], "schedule_limit",
                "{shape}: {cdh}"
            );
            assert_eq!(
                scalar(&c, "SELECT count(*) FROM providers WHERE enabled=1").await,
                LEGACY_CLIENTS,
                "{shape}: reconstructed source client stays disabled"
            );
            // An exact rerun is a duplicate and changes nothing.
            let rerun = snapshots::import_with_providers(&db, app, bytes, false, Some(&key))
                .await
                .unwrap();
            assert_eq!(rerun.conflicts, 0, "{shape}: {rerun:?}");
            assert_eq!(
                settings(&base, media).await["revision"],
                cdh["revision"],
                "{shape}"
            );
            // Freeing one slot retries the pending batch without re-importing the snapshot.
            let (code, v) = request(
                &base,
                "DELETE",
                &format!("/api/v1/providers/{}?revision=1", legacy[0]),
                Value::Null,
            )
            .await;
            assert_eq!(code, 204, "{shape}: {v}");
            let cdh = settings(&base, media).await;
            assert_eq!(cdh["reconciliation_pending"], false, "{shape}: {cdh}");
            assert_eq!(
                cdh["defined"], cdh_key,
                "{shape}: source intent survived the deferral"
            );
            assert_eq!(
                scalar(
                    &c,
                    "SELECT count(*) FROM download_processing_policies WHERE enabled=1"
                )
                .await,
                SCHEDULE_CAP,
                "{shape}"
            );
            assert_eq!(scalar(&c, "SELECT count(*) FROM download_refresh_schedules WHERE enabled=1 AND intent='inherited'").await, SCHEDULE_CAP, "{shape}");
            server.stop().await;
        }
    }
}
#[tokio::test]
async fn snapshot_shared_legacy_endpoint_blocks_by_default_and_opt_in_leaves_client_unmapped() {
    let _snapshot_import_guard = crate::IMPORT_LOCK.lock().await;
    let _serial = SNAPSHOTS.lock().await;
    for version in [233, 206, 242] {
        let media = if version == 233 { "tv" } else { "movies" };
        let app = if version == 233 {
            Application::Sonarr
        } else {
            Application::Radarr
        };
        let library = if version == 233 { "series" } else { "movies" };
        let shape = format!("version {version}");
        let s = Scratch::new();
        let path = s.0.join("db");
        let db = Database::open_local(&path).await.unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        let c = db.connect().await.unwrap();
        // Same host/port as the source client; none of the legacy clients matches it exactly.
        legacy_clients(&c, media, "http://127.0.0.1:9").await;
        // An indexer bound to that client depends on it and must not be reconstructed unbound.
        let bound = format!(
            "{}CREATE TABLE Indexers(Id INTEGER,Name TEXT,Implementation TEXT,ConfigContract TEXT,Settings TEXT,Priority INTEGER,EnableRss INTEGER,EnableAutomaticSearch INTEGER,EnableInteractiveSearch INTEGER,DownloadClientId INTEGER);INSERT INTO Indexers VALUES(1,'Bound','Torznab','TorznabSettings','{{\"baseUrl\":\"https://indexer.test\"}}',1,1,1,1,1);",
            capacity_source(version, true)
        );
        let bytes = fixture(&s, version, "shared", &bound).await;
        let key = hrrdarr::providers::CredentialKey::from_hex(&"ac".repeat(32)).unwrap();
        let conflicts = |blocking: bool| {
            json!([
                {"table":"DownloadClients","source_id":1,"reason":"differs","candidates":LEGACY_CLIENTS,"blocking":blocking},
                {"table":"Indexers","source_id":1,"reason":"client_unmapped","candidates":0,"blocking":false}
            ])
        };
        // The default keeps all-or-nothing: nothing applies, but the report now names the row.
        let before = database_state(&c).await;
        let strict = snapshots::import_with_providers(&db, app, bytes.clone(), false, Some(&key))
            .await
            .unwrap();
        assert!(
            !strict.applied && strict.conflicts == 1,
            "{shape}: {strict:?}"
        );
        assert_eq!(
            serde_json::to_value(&strict.provider_conflicts).unwrap(),
            conflicts(true),
            "{shape}"
        );
        assert_eq!(database_state(&c).await, before, "{shape}: nothing applied");
        // Reasoning: before #20 the only option was the rollback above. With the explicit opt-in the
        // unresolved row writes nothing and nothing in the import references it, so the rest applies.
        let options = snapshots::ProviderOptions {
            key: Some(&key),
            allow_unmapped: true,
        };
        let report =
            snapshots::import_with_provider_options(&db, app, bytes.clone(), false, options)
                .await
                .unwrap();
        assert!(
            report.applied && report.conflicts == 0,
            "{shape}: {report:?}"
        );
        assert_eq!(
            serde_json::to_value(&report.provider_conflicts).unwrap(),
            conflicts(false),
            "{shape}"
        );
        let public = serde_json::to_string(&report).unwrap();
        assert!(
            !public.contains("127.0.0.1") && !public.contains("Source client"),
            "{shape}: reports never contain source values"
        );
        assert_eq!(
            scalar(&c, &format!("SELECT count(*) FROM {library}")).await,
            1,
            "{shape}"
        );
        assert_eq!(
            scalar(&c, "SELECT count(*) FROM snapshot_provider_mappings").await,
            0,
            "{shape}: no mapping is guessed"
        );
        assert_eq!(
            scalar(&c, "SELECT count(*) FROM providers").await,
            LEGACY_CLIENTS,
            "{shape}: no duplicate client and no unbound indexer is created"
        );
        // The raw source row is still archived privately for a later reconciliation.
        assert_eq!(
            scalar(
                &c,
                "SELECT count(*) FROM snapshot_records WHERE source_table='DownloadClients'"
            )
            .await,
            1,
            "{shape}"
        );
        // An exact opt-in rerun is idempotent: same entries, no state change.
        let before = database_state(&c).await;
        let rerun =
            snapshots::import_with_provider_options(&db, app, bytes.clone(), false, options)
                .await
                .unwrap();
        assert!(rerun.applied && rerun.conflicts == 0, "{shape}: {rerun:?}");
        assert_eq!(
            serde_json::to_value(&rerun.provider_conflicts).unwrap(),
            conflicts(false),
            "{shape}"
        );
        assert_eq!(database_state(&c).await, before, "{shape}");
        // Once the candidates are resolved, rerunning the same snapshot (now strictly) maps the row,
        // because the unresolved row stored no mapping.
        c.execute("DELETE FROM providers", ()).await.unwrap();
        let mapped = snapshots::import_with_providers(&db, app, bytes, false, Some(&key))
            .await
            .unwrap();
        assert!(
            mapped.applied && mapped.conflicts == 0,
            "{shape}: {mapped:?}"
        );
        assert!(mapped.provider_conflicts.is_empty(), "{shape}: {mapped:?}");
        assert_eq!(
            mapped.mapped, 2,
            "{shape}: only the client and its bound indexer are new"
        );
        assert_eq!(
            scalar(&c, "SELECT count(*) FROM snapshot_provider_mappings").await,
            2,
            "{shape}"
        );
    }
}
#[tokio::test]
async fn desired_policy_tracks_provider_state_and_reset_requires_revision() {
    let scratch = Scratch::new();
    let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
    let (base, server) = server(db.clone()).await;
    let (code, provider) = request(&base, "POST", "/api/v1/providers", client_input()).await;
    assert_eq!(code, 201, "{provider}");
    let id = &provider["id"];
    let (code, disabled) = request(
        &base,
        "PUT",
        &format!("/api/v1/providers/{}", id.as_str().unwrap()),
        json!({"revision":provider["revision"],"name":"disabled","enabled":false,"priority":1,"settings":client_input()["settings"]}),
    )
    .await;
    assert_eq!(code, 200, "{disabled}");
    for media in ["tv", "movies"] {
        let p = policy(&base, id, media).await;
        // cdh_scope_authority includes p.enabled; the read must not claim imports are desired.
        assert_eq!(p["enabled"], false);
        assert_eq!(p["desired_enabled"], false, "{p}");
        assert!(p["enabled_override"].is_null());
        let path = format!(
            "/api/v1/download-processing/policies/{}/{media}/inherit",
            id.as_str().unwrap()
        );
        // The generated contract requires `revision`; omission must not act as a null CAS.
        let (code, v) = request(
            &base,
            "PUT",
            &path,
            json!({"provider_revision":disabled["revision"],"mode":"copy"}),
        )
        .await;
        assert_eq!(code, 400, "{v}");
        let (code, v) = request(
            &base,
            "PUT",
            &path,
            json!({"revision":p["revision"],"provider_revision":disabled["revision"],"mode":"copy"}),
        )
        .await;
        assert_eq!(code, 200, "{v}");
        assert_eq!(v["desired_enabled"], false);
        // The save endpoint shares the contract: no stored policy must not make omission a null CAS.
        let save = format!(
            "/api/v1/download-processing/policies/{}/{media}",
            id.as_str().unwrap()
        );
        let (code, v) = request(
            &base,
            "PUT",
            &save,
            json!({"provider_revision":disabled["revision"],"enabled":false,"mode":"hardlink"}),
        )
        .await;
        assert_eq!(code, 400, "{v}");
    }
    server.stop().await;
}
