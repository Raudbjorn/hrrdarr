use super::*;
use hrrdarr::host::HostConfig;
use std::{net::SocketAddr, time::Duration};

/// An authenticated installed-host operator session, shared with `cleanup_coverage.rs`.
pub(super) struct Operator {
    origin: String,
    cookie: String,
    csrf: String,
    http: reqwest::Client,
    server: tokio::task::JoinHandle<()>,
}
impl Drop for Operator {
    fn drop(&mut self) {
        self.server.abort()
    }
}
impl Operator {
    pub(super) async fn new(h: &Harness) -> Self {
        let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = socket.local_addr().unwrap();
        let app = HostConfig::from_values(None, None)
            .unwrap()
            .for_installed_ui()
            .apply_with_identity(
                hrrdarr::import_lists::api::router(h.engine.clone()),
                addr,
                h.db.clone(),
            )
            .await
            .unwrap();
        let server = tokio::spawn(async move {
            axum::serve(
                socket,
                app.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .await
            .unwrap()
        });
        let origin = format!("http://{addr}");
        let http = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(30))
            .build()
            .unwrap();
        let setup = std::fs::read_to_string(h.dir.join("db.setup")).unwrap();
        let response=http.post(format!("{origin}/api/v1/auth/setup")).header("origin",&origin)
            .header("content-type","application/json")
            .body(json!({"username":"fixture","password":uuid::Uuid::new_v4().to_string(),"setup_token":setup.trim()}).to_string()).send().await.unwrap();
        assert_eq!(response.status(), 200);
        let cookie = response.headers()["set-cookie"]
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_owned();
        let auth: Value = serde_json::from_slice(&response.bytes().await.unwrap()).unwrap();
        let csrf = auth["csrf_token"].as_str().unwrap().to_owned();
        Self {
            origin,
            cookie,
            csrf,
            http,
            server,
        }
    }
    pub(super) async fn call(&self, verb: &str, path: &str, body: Value, expected: u16) -> Value {
        let mut request = self
            .http
            .request(verb.parse().unwrap(), format!("{}{path}", self.origin))
            .header("origin", &self.origin)
            .header("cookie", &self.cookie)
            .header("x-csrf-token", &self.csrf);
        if !body.is_null() {
            request = request
                .header("content-type", "application/json")
                .body(body.to_string());
        }
        let response = request.send().await.unwrap();
        let status = response.status().as_u16();
        let bytes = response.bytes().await.unwrap();
        let value: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(status, expected, "{path} {:?}", value.get("error"));
        value
    }
    pub(super) async fn grant(&self, path: &str, policy: Value) {
        let preview = self
            .call("POST", &format!("{path}/preview"), policy.clone(), 200)
            .await;
        assert!(preview["preview_token"].is_string());
        let input = json!({"policy":policy,"preview_token":preview["preview_token"]});
        let status = self.call("PUT", path, input.clone(), 200).await;
        assert_eq!(status["policy"]["mode"], policy["mode"]);
        self.call("PUT", path, input, 409).await;
    }
}
impl Operator {
    /// Previews `policy`, then grants it with exactly `confirmations`. Returns the preview's
    /// required confirmations and the grant's response.
    async fn consent(
        &self,
        path: &str,
        policy: Value,
        confirmations: Value,
        expected: u16,
    ) -> (Value, Value) {
        let preview = self
            .call("POST", &format!("{path}/preview"), policy.clone(), 200)
            .await;
        let input = json!({"policy":policy,"preview_token":preview["preview_token"],"confirmations":confirmations});
        let result = self.call("PUT", path, input, expected).await;
        (preview["confirmations"].clone(), result)
    }
}
pub(super) async fn sync(h: &Harness, id: &str) {
    let result = h.sync(id).await;
    assert_eq!(result["status"], "succeeded", "{result}");
}
#[tokio::test]
async fn cleanup_requires_operator_and_two_complete_domain_unions() {
    let h = Harness::new().await;
    let operator = Operator::new(&h).await;
    h.meta.show(81, "Series", Some(2024));
    h.meta.show(82, "Other", Some(2023));
    h.feed.json("/a", json!([{"tvdb_id":81},{"tvdb_id":82}]));
    h.feed.json("/b", json!([{"tvdb_id":81}]));
    let input = h.input(
        "First",
        "custom",
        "tv",
        json!({"url":format!("{}/a",h.feed_base)}),
    );
    let a = h.create(input).await;
    let mut record = h.input(
        "Other",
        "custom",
        "tv",
        json!({"url":format!("{}/b",h.feed_base)}),
    );
    record["enable_automatic_add"] = json!(false);
    let b = h.create(record).await;
    // Harness::sync drains the scheduler, including every newly created list.
    // Delay B's automatic tick so the first preview really has only A's evidence.
    h.sql(&format!(
        "UPDATE import_lists SET last_sync_at=unixepoch() WHERE id='{b}'"
    ))
    .await;
    let path = format!("/api/v1/tv/import-lists/{a}/cleanup");
    let preview = format!("{path}/preview");
    assert_eq!(h.call("GET", &path, Value::Null).await.0, 401);
    let status = operator.call("GET", &path, Value::Null, 200).await;
    assert_eq!(status["policy"]["mode"], "off");
    let policy = json!({"mode":"unmonitor"});
    let no_csrf = operator
        .http
        .post(format!("{}{preview}", operator.origin))
        .header("origin", &operator.origin)
        .header("cookie", &operator.cookie)
        .header("content-type", "application/json")
        .body(policy.to_string())
        .send()
        .await
        .unwrap();
    // Without a tab proof the installed request has no authenticated operator.
    assert_eq!(no_csrf.status(), 401);
    operator
        .call("POST", &preview, json!({"mode":"remove_keep_files"}), 400)
        .await;
    sync(&h, &a).await;
    assert_eq!(
        h.count(&format!(
            "SELECT count(*) FROM import_list_runs WHERE list_id='{b}'"
        ))
        .await,
        0
    );
    operator.call("POST", &preview, policy.clone(), 409).await;
    sync(&h, &b).await;
    let stale = operator.call("POST", &preview, policy.clone(), 200).await;
    assert_eq!(stale["count"], 2);
    h.sql("UPDATE series SET path=path||'-changed' WHERE tvdb_id=81")
        .await;
    operator
        .call(
            "PUT",
            &path,
            json!({"policy":policy,"preview_token":stale["preview_token"]}),
            409,
        )
        .await;
    operator.grant(&path, policy).await;
    h.feed.json("/a", json!([{"tvdb_id":82}]));
    // The record-only second participant still positively identifies 81.
    for _ in 0..2 {
        sync(&h, &b).await;
        sync(&h, &a).await;
    }
    let monitored = "SELECT monitored FROM series WHERE tvdb_id=81";
    assert_eq!(h.count(monitored).await, 1);
    h.feed.json("/b", json!([{"tvdb_id":82}]));
    sync(&h, &a).await;
    sync(&h, &b).await;
    assert_eq!(h.count(monitored).await, 1);
    // An empty successful fetch invalidates the previous absence streak.
    h.feed.json("/a", json!([]));
    sync(&h, &a).await;
    h.feed.json("/a", json!([{"tvdb_id":82}]));
    sync(&h, &b).await;
    sync(&h, &a).await;
    assert_eq!(h.count(monitored).await, 1);
    let engine = h.restarted();
    engine.enqueue(&a, "manual").await.unwrap();
    engine.enqueue(&b, "manual").await.unwrap();
    engine.drain().await.unwrap();
    assert_eq!(h.count(monitored).await, 0);
    assert_eq!(
        h.count("SELECT count(*) FROM list_cleanup_effects WHERE result='applied'")
            .await,
        1
    );
    h.sql("UPDATE import_lists SET revision=revision+1 WHERE media_type='tv'")
        .await;
    assert_eq!(
        operator.call("GET", &path, Value::Null, 200).await["policy"]["mode"],
        "off"
    );
}
#[tokio::test]
async fn cleanup_movie_retirement_keeps_local_media_and_catalog() {
    let h = Harness::new().await;
    let operator = Operator::new(&h).await;
    h.meta.movie(81, "Film", Some(2024), Some("tt1000001"));
    h.meta
        .movie(82, "Still listed", Some(2023), Some("tt1000002"));
    h.feed
        .json("/movies", json!([{"tmdb_id":81},{"tmdb_id":82}]));
    let id = h
        .create(h.input(
            "Catalog",
            "custom",
            "movies",
            json!({"url":format!("{}/movies",h.feed_base)}),
        ))
        .await;
    sync(&h, &id).await;
    let path = format!("/api/v1/movies/import-lists/{id}/cleanup");
    let file = h.dir.join("movies/fixture.mkv");
    std::fs::write(&file, b"keep existing bytes").unwrap();
    h.db.connect().await.unwrap().execute("INSERT INTO movie_files(movie_id,path) SELECT m.id,? FROM movies m JOIN movie_metadata d ON d.id=m.metadata_id WHERE d.tmdb_id=81",[file.to_str().unwrap()]).await.unwrap();
    h.sql("INSERT INTO series(id,tvdb_id,title,path) VALUES(1,81,'TV','/tv/same-id')")
        .await;
    // Removing with files previews the exact files and how they leave; no bin means permanent.
    let physical = operator
        .call(
            "POST",
            &format!("{path}/preview"),
            json!({"mode":"remove_delete_files"}),
            200,
        )
        .await;
    assert!(physical["preview_token"].is_string());
    let owner = physical["owners"]
        .as_array()
        .unwrap()
        .iter()
        .find(|o| o["external_id"] == 81)
        .unwrap();
    assert_eq!(owner["files"], json!([file.to_str().unwrap()]));
    assert_eq!(owner["file_effect"], "permanent");
    operator
        .grant(&path, json!({"mode":"remove_keep_files"}))
        .await;
    watch_movie_deletes(&h).await;
    h.feed.json("/movies", json!([{"tmdb_id":82}]));
    sync(&h, &id).await;
    assert_eq!(h.count("SELECT count(*) FROM movies").await, 2);
    sync(&h, &id).await;
    assert_eq!(h.count("SELECT count(*) FROM movies").await, 1);
    // A keep-files retirement deleted no files, so its deletion says so.
    assert_eq!(movie_deletes_deleted_files(&h).await, vec![0]);
    assert_eq!(
        h.count("SELECT count(*) FROM movie_metadata WHERE tmdb_id=81")
            .await,
        1
    );
    assert_eq!(
        h.count("SELECT count(*) FROM series WHERE tvdb_id=81")
            .await,
        1
    );
    assert_eq!(h.count("SELECT count(*) FROM list_cleanup_effects WHERE provenance_json IS NOT NULL AND result='applied'").await,1);
    assert_eq!(std::fs::read(&file).unwrap(), b"keep existing bytes");
    assert_eq!(
        h.call("DELETE", &format!("/api/v1/importlist/{id}"), Value::Null)
            .await
            .0,
        204
    );
    assert_eq!(
        h.count("SELECT count(*) FROM list_cleanup_runs WHERE generation IS NOT NULL")
            .await,
        2
    );
    assert_eq!(h.count("SELECT count(*) FROM movies").await, 1);
}

#[tokio::test]
async fn v3_log_only_reports_complete_absence_without_authorizing_cleanup() {
    for media in ["tv", "movies"] {
        let h = Harness::new().await;
        let (key, table) = if media == "tv" {
            h.meta.show(81, "Series", Some(2024));
            h.meta.show(82, "Other", Some(2023));
            ("tvdb_id", "series")
        } else {
            h.meta.movie(81, "Film", Some(2024), Some("tt1000001"));
            h.meta.movie(82, "Other", Some(2023), Some("tt1000002"));
            ("tmdb_id", "movies")
        };
        let id = h
            .create(h.input(
                "Inventory",
                "custom",
                media,
                json!({"url":format!("{}/report",h.feed_base)}),
            ))
            .await;
        h.sql(&format!(
            "UPDATE v3_import_list_settings SET level='logOnly' WHERE media_type='{media}'"
        ))
        .await;
        h.feed.json("/report", json!([{(key):81},{(key):82}]));
        sync(&h, &id).await;
        h.feed.json("/report", json!([]));
        sync(&h, &id).await;
        let logs = "SELECT count(*) FROM system_events WHERE list_missing_count IS NOT NULL";
        assert_eq!(h.count(logs).await, 0, "empty feed cannot prove absence");
        h.feed.json("/report", json!([{(key):82}]));
        sync(&h, &id).await;
        assert_eq!(
            h.count(&format!(
                "SELECT count(*) FROM system_events WHERE scope='{media}' AND list_missing_count=1"
            ))
            .await,
            1
        );
        h.sql("UPDATE v3_import_list_settings SET level='disabled'")
            .await;
        sync(&h, &id).await;
        assert_eq!(h.count(logs).await, 1);
        assert_eq!(
            h.count(&format!("SELECT count(*) FROM {table} WHERE monitored=1"))
                .await,
            2
        );
        assert_eq!(
            h.count("SELECT count(*) FROM list_cleanup_policies").await,
            0
        );
        assert_eq!(
            h.count("SELECT count(*) FROM list_cleanup_effects").await,
            0
        );
    }
}

/// A real file inside the movie's own folder, recorded as one of its files.
/// Subscribes a webhook to movie deletions, so the delete trigger records an event.
async fn watch_movie_deletes(h: &Harness) {
    h.sql("INSERT INTO notifications(id,name,implementation,settings_json,created_at,updated_at) VALUES('00000000-0000-4000-8000-0000000000d1','deletes','webhook','{}',1,1);\
           INSERT INTO notification_scopes(notification_id,media_type,on_delete) VALUES('00000000-0000-4000-8000-0000000000d1','movies',1);")
        .await;
}
/// `deleted_files` of every recorded movie deletion, in order.
async fn movie_deletes_deleted_files(h: &Harness) -> Vec<i64> {
    let c = h.db.connect().await.unwrap();
    let mut rows = c
        .query("SELECT json_extract(payload_json,'$.deleted_files') FROM notification_events WHERE kind='delete' AND scope='movies' ORDER BY sequence",())
        .await
        .unwrap();
    let mut out = Vec::new();
    while let Some(r) = rows.next().await.unwrap() {
        out.push(r.get(0).unwrap());
    }
    out
}

async fn movie_file(h: &Harness, tmdb: i64, name: &str, bytes: &[u8]) -> std::path::PathBuf {
    let c = h.db.connect().await.unwrap();
    let row = c
        .query("SELECT m.id,m.path FROM movies m JOIN movie_metadata d ON d.id=m.metadata_id WHERE d.tmdb_id=?",[tmdb])
        .await
        .unwrap()
        .next()
        .await
        .unwrap()
        .unwrap();
    let (id, folder): (i64, String) = (row.get(0).unwrap(), row.get(1).unwrap());
    std::fs::create_dir_all(&folder).unwrap();
    let file = std::path::Path::new(&folder).join(name);
    std::fs::write(&file, bytes).unwrap();
    c.execute(
        "INSERT INTO movie_files(movie_id,path) VALUES(?,?)",
        libsql::params![id, file.to_str().unwrap()],
    )
    .await
    .unwrap();
    file
}

/// Runs the worker's cleanup step until it has nothing left, returning how many turns worked.
async fn drain(h: &Harness) -> usize {
    let mut turns = 0;
    while hrrdarr::import_lists::cleanup::execute_due(&h.db)
        .await
        .unwrap()
    {
        turns += 1;
        assert!(turns < 20, "the cleanup step never settled");
    }
    turns
}

async fn effect(h: &Harness) -> (String, Option<String>) {
    let c = h.db.connect().await.unwrap();
    let row = c
        .query("SELECT result,reason FROM list_cleanup_effects WHERE media_type='movies' AND mode='remove_delete_files' ORDER BY generation DESC LIMIT 1",())
        .await
        .unwrap()
        .next()
        .await
        .unwrap()
        .unwrap();
    (row.get(0).unwrap(), row.get(1).unwrap())
}

async fn movie_list(h: &Harness, members: Value) -> String {
    h.meta.movie(81, "Film", Some(2024), Some("tt1000001"));
    h.meta
        .movie(82, "Still listed", Some(2023), Some("tt1000002"));
    h.feed.json("/movies", members);
    let id = h
        .create(h.input(
            "Catalog",
            "custom",
            "movies",
            json!({"url":format!("{}/movies",h.feed_base)}),
        ))
        .await;
    sync(h, &id).await;
    id
}

/// Removing with files deletes nothing inside the sync. Two absent generations admit the
/// removal; the worker then claims it, deletes exactly the owner's files and retires it. The
/// listed movie and a same-numbered TV series keep their files.
#[tokio::test]
async fn cleanup_removal_deletes_only_the_absent_owners_files_through_the_worker() {
    let h = Harness::new().await;
    let operator = Operator::new(&h).await;
    let id = movie_list(&h, json!([{"tmdb_id":81},{"tmdb_id":82}])).await;
    let gone = [movie_file(&h, 81, "Film.mkv", b"film").await];
    let kept = movie_file(&h, 82, "Still.mkv", b"still listed").await;
    let tv_folder = h.dir.join("tv/Same Number");
    std::fs::create_dir_all(&tv_folder).unwrap();
    let tv_file = tv_folder.join("episode.mkv");
    std::fs::write(&tv_file, b"same number, other library").unwrap();
    h.sql(&format!(
        "INSERT INTO series(id,tvdb_id,title,path) VALUES(81,81,'TV','{}')",
        tv_folder.display()
    ))
    .await;
    let path = format!("/api/v1/movies/import-lists/{id}/cleanup");
    operator
        .grant(&path, json!({"mode":"remove_delete_files"}))
        .await;
    watch_movie_deletes(&h).await;
    h.feed.json("/movies", json!([{"tmdb_id":82}]));
    sync(&h, &id).await;
    sync(&h, &id).await;
    // Admitted by the sync, but nothing deleted yet.
    assert_eq!(effect(&h).await.0, "admitted");
    assert!(gone.iter().all(|f| f.exists()));
    let status = operator.call("GET", &path, Value::Null, 200).await;
    assert_eq!(status["pending_effects"], 1);
    assert_eq!(drain(&h).await, 1);
    assert_eq!(effect(&h).await, ("applied".into(), None));
    assert!(gone.iter().all(|f| !f.exists()));
    // The retirement's own delete says the files went (dry runs were rolled back), and the
    // flag is down again once it is applied.
    assert_eq!(movie_deletes_deleted_files(&h).await, vec![1]);
    assert_eq!(
        h.count("SELECT count(*) FROM list_cleanup_effects WHERE files_retiring!=0")
            .await,
        0
    );
    assert_eq!(std::fs::read(&kept).unwrap(), b"still listed");
    assert_eq!(
        std::fs::read(&tv_file).unwrap(),
        b"same number, other library"
    );
    assert_eq!(h.count("SELECT count(*) FROM movies").await, 1);
    assert_eq!(
        h.count("SELECT count(*) FROM series WHERE tvdb_id=81")
            .await,
        1
    );
    assert_eq!(
        h.count("SELECT count(*) FROM movie_metadata WHERE tmdb_id=81")
            .await,
        1
    );
    assert_eq!(
        h.count(
            "SELECT count(*) FROM file_deletions WHERE media_type='movies' AND phase='complete'"
        )
        .await,
        1
    );
    let status = operator.call("GET", &path, Value::Null, 200).await;
    assert_eq!(status["pending_effects"], 0);
    assert_eq!(drain(&h).await, 0);
}

/// Revocation stops a removal the worker has not claimed, and so does the movie returning to
/// the list. Neither deletes a file.
#[tokio::test]
async fn an_unclaimed_removal_is_cancelled_by_revocation_or_reappearance() {
    let h = Harness::new().await;
    let operator = Operator::new(&h).await;
    let id = movie_list(&h, json!([{"tmdb_id":81},{"tmdb_id":82}])).await;
    let file = movie_file(&h, 81, "Film.mkv", b"film").await;
    let path = format!("/api/v1/movies/import-lists/{id}/cleanup");
    let policy = json!({"mode":"remove_delete_files"});
    operator.grant(&path, policy.clone()).await;
    h.feed.json("/movies", json!([{"tmdb_id":82}]));
    sync(&h, &id).await;
    sync(&h, &id).await;
    assert_eq!(effect(&h).await.0, "admitted");
    operator
        .call("PUT", &path, json!({"policy":{"mode":"off"}}), 200)
        .await;
    assert_eq!(drain(&h).await, 1);
    assert_eq!(
        effect(&h).await,
        ("cancelled".into(), Some("consent_revoked".into()))
    );
    assert!(file.exists());
    sync(&h, &id).await;

    operator.grant(&path, policy).await;
    sync(&h, &id).await;
    sync(&h, &id).await;
    assert_eq!(effect(&h).await.0, "admitted");
    h.feed
        .json("/movies", json!([{"tmdb_id":81},{"tmdb_id":82}]));
    sync(&h, &id).await;
    assert_eq!(
        effect(&h).await,
        ("cancelled".into(), Some("present_again".into()))
    );
    assert_eq!(drain(&h).await, 0);
    assert!(file.exists());
    assert_eq!(h.count("SELECT count(*) FROM movies").await, 2);
}

/// A removal interrupted after its claim finishes on the next turn: the file goes to the
/// recycle bin and the owner is retired.
#[tokio::test]
async fn a_claimed_removal_resumes_after_a_restart_and_recycles() {
    let h = Harness::new().await;
    let operator = Operator::new(&h).await;
    let bin = h.dir.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    h.sql(&format!(
        "UPDATE recycle_bin_settings SET path='{}' WHERE media_type='movies'",
        bin.display()
    ))
    .await;
    let id = movie_list(&h, json!([{"tmdb_id":81},{"tmdb_id":82}])).await;
    let file = movie_file(&h, 81, "Film.mkv", b"film").await;
    let path = format!("/api/v1/movies/import-lists/{id}/cleanup");
    let preview = operator
        .call(
            "POST",
            &format!("{path}/preview"),
            json!({"mode":"remove_delete_files"}),
            200,
        )
        .await;
    let owner = &preview["owners"].as_array().unwrap()[0];
    assert_eq!(owner["file_effect"], format!("recycle:{}", bin.display()));
    operator
        .grant(&path, json!({"mode":"remove_delete_files"}))
        .await;
    h.feed.json("/movies", json!([{"tmdb_id":82}]));
    sync(&h, &id).await;
    sync(&h, &id).await;
    // The process stopped after the claim, before any file left.
    h.sql(CLAIM).await;
    assert_eq!(drain(&h).await, 1);
    assert_eq!(effect(&h).await, ("applied".into(), None));
    assert!(!file.exists());
    let folder = file.parent().unwrap().file_name().unwrap();
    let recycled = bin.join(folder).join("Film.mkv");
    assert_eq!(std::fs::read(&recycled).unwrap(), b"film");
    assert_eq!(h.count("SELECT count(*) FROM movies").await, 1);
}

fn movie_input(h: &Harness, name: &str, feed: &str) -> Value {
    h.input(
        name,
        "custom",
        "movies",
        json!({"url":format!("{}{feed}",h.feed_base)}),
    )
}

async fn domain_reason(h: &Harness) -> String {
    let c = h.db.connect().await.unwrap();
    c.query(
        "SELECT reason FROM list_cleanup_domains WHERE media_type='movies'",
        (),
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

/// Whole-library scope and a disagreement between policies each need their own confirmation,
/// and the preview token alone never stands in for one. When every voting policy confirmed the
/// disagreement, owners with disagreeing votes are left alone and the rest proceed; until then
/// the whole domain waits.
#[tokio::test]
async fn whole_library_and_conflicting_policies_need_separate_confirmations() {
    let h = Harness::new().await;
    let operator = Operator::new(&h).await;
    h.meta.movie(81, "Only A", Some(2024), Some("tt1000001"));
    h.meta
        .movie(82, "Added by B", Some(2023), Some("tt1000002"));
    h.meta.movie(83, "Kept", Some(2022), Some("tt1000003"));
    h.feed.json("/a", json!([{"tmdb_id":81},{"tmdb_id":83}]));
    h.feed.json("/b", json!([{"tmdb_id":82}]));
    let a = h.create(movie_input(&h, "A", "/a")).await;
    sync(&h, &a).await;
    let b = h.create(movie_input(&h, "B", "/b")).await;
    sync(&h, &a).await;
    sync(&h, &b).await;
    assert_eq!(h.count("SELECT count(*) FROM movies").await, 3);
    let pa = format!("/api/v1/movies/import-lists/{a}/cleanup");
    let pb = format!("/api/v1/movies/import-lists/{b}/cleanup");
    let whole = json!({"mode":"remove_keep_files","scope":"whole_library"});

    // The token proves the preview was read; it is not the whole-library confirmation.
    let (required, refused) = operator.consent(&pa, whole.clone(), json!([]), 409).await;
    assert_eq!(required, json!(["whole_library"]));
    assert_eq!(refused["error"]["code"], "cleanup_confirmation_required");
    // A confirmation the preview did not ask for is refused too.
    operator
        .consent(
            &pa,
            whole.clone(),
            json!(["whole_library", "conflicting_policies"]),
            409,
        )
        .await;
    operator
        .consent(&pa, whole.clone(), json!(["whole_library"]), 200)
        .await;
    // A grant restarts the evidence; the next preview needs every participant synced again.
    sync(&h, &a).await;
    sync(&h, &b).await;

    // B logs its own addition, which A's whole-library removal also covers.
    let log = json!({"mode":"log"});
    let (required, _) = operator.consent(&pb, log.clone(), json!([]), 409).await;
    assert_eq!(required, json!(["conflicting_policies"]));
    operator
        .consent(&pb, log.clone(), json!(["conflicting_policies"]), 200)
        .await;
    sync(&h, &a).await;
    sync(&h, &b).await;

    // Only B confirmed the disagreement, so nothing moves.
    h.feed.json("/a", json!([{"tmdb_id":83}]));
    h.feed.json("/b", json!([{"tmdb_id":83}]));
    for _ in 0..2 {
        sync(&h, &a).await;
        sync(&h, &b).await;
    }
    assert_eq!(domain_reason(&h).await, "conflicting_policies");
    assert_eq!(h.count("SELECT count(*) FROM movies").await, 3);
    assert_eq!(
        h.count("SELECT count(*) FROM list_cleanup_effects").await,
        0
    );

    // Once A confirms as well, 82 (disagreeing votes) is skipped and 81 is removed.
    let (required, _) = operator
        .consent(
            &pa,
            whole,
            json!(["whole_library", "conflicting_policies"]),
            200,
        )
        .await;
    assert_eq!(required, json!(["whole_library", "conflicting_policies"]));
    for _ in 0..2 {
        sync(&h, &a).await;
        sync(&h, &b).await;
    }
    assert_eq!(domain_reason(&h).await, "conflicting_owners_skipped");
    let remaining = h
        .count("SELECT count(*) FROM movies m JOIN movie_metadata d ON d.id=m.metadata_id WHERE d.tmdb_id IN (82,83)")
        .await;
    assert_eq!(remaining, 2);
    assert_eq!(h.count("SELECT count(*) FROM movies").await, 2);
    assert_eq!(
        h.count("SELECT count(*) FROM list_cleanup_effects WHERE external_id=82")
            .await,
        0
    );
    let status = operator.call("GET", &pa, Value::Null, 200).await;
    assert_eq!(
        status["confirmations"],
        json!(["whole_library", "conflicting_policies"])
    );
}

/// When every owner in the library would be acted on at once, the domain waits for a policy
/// whose grant confirmed a complete wipe. The confirmation is asked for once the preview shows
/// it, and only then does the removal run.
#[tokio::test]
async fn a_complete_wipe_waits_for_its_own_confirmation() {
    let h = Harness::new().await;
    let operator = Operator::new(&h).await;
    h.meta
        .movie(81, "Only title", Some(2024), Some("tt1000001"));
    h.feed.json("/a", json!([{"tmdb_id":81}]));
    let id = h.create(movie_input(&h, "A", "/a")).await;
    sync(&h, &id).await;
    let path = format!("/api/v1/movies/import-lists/{id}/cleanup");
    let keep = json!({"mode":"remove_keep_files"});
    // While the title is listed, nothing suggests a wipe.
    let (required, _) = operator.consent(&path, keep.clone(), json!([]), 200).await;
    assert_eq!(required, json!([]));
    // The list keeps one excluded entry, so it is not empty, yet nothing in the library is
    // listed any more.
    h.meta.movie(99, "Excluded", Some(2020), Some("tt1000099"));
    let (status, _) = h
        .call(
            "POST",
            "/api/v1/importlist/exclusions",
            json!({"media_type":"movies","external_id":99,"title":"Excluded"}),
        )
        .await;
    assert!(matches!(status, 200 | 201), "{status}");
    h.feed.json("/a", json!([{"tmdb_id":99}]));
    sync(&h, &id).await;
    sync(&h, &id).await;
    assert_eq!(h.count("SELECT count(*) FROM movies").await, 1);
    assert_eq!(
        domain_reason(&h).await,
        "complete_wipe_confirmation_required"
    );
    assert_eq!(
        h.count("SELECT count(*) FROM movies m JOIN movie_metadata d ON d.id=m.metadata_id WHERE d.tmdb_id=81")
            .await,
        1
    );

    let (required, _) = operator.consent(&path, keep.clone(), json!([]), 409).await;
    assert_eq!(required, json!(["complete_wipe"]));
    operator
        .consent(&path, keep, json!(["complete_wipe"]), 200)
        .await;
    sync(&h, &id).await;
    sync(&h, &id).await;
    assert_eq!(
        h.count("SELECT count(*) FROM movies m JOIN movie_metadata d ON d.id=m.metadata_id WHERE d.tmdb_id=81")
            .await,
        0
    );
}

async fn round(h: &Harness, lists: &[&str]) {
    for id in lists {
        sync(h, id).await;
    }
}

/// Keeps a feed nonempty without listing anything in the library.
async fn exclude(h: &Harness, tmdb: i64) {
    h.meta
        .movie(tmdb, "Excluded", Some(2020), Some("tt1000099"));
    let (status, _) = h
        .call(
            "POST",
            "/api/v1/importlist/exclusions",
            json!({"media_type":"movies","external_id":tmdb,"title":"Excluded"}),
        )
        .await;
    assert!(matches!(status, 200 | 201), "{status}");
}

async fn tmdb_count(h: &Harness, tmdb: i64) -> i64 {
    h.count(&format!("SELECT count(*) FROM movies m JOIN movie_metadata d ON d.id=m.metadata_id WHERE d.tmdb_id={tmdb}")).await
}

/// One list naming the title again cancels its unclaimed removal at once, before the other
/// participants finish and a new union forms.
#[tokio::test]
async fn a_listed_title_cancels_its_unclaimed_removal_before_the_union_completes() {
    let h = Harness::new().await;
    let operator = Operator::new(&h).await;
    let a = movie_list(&h, json!([{"tmdb_id":81},{"tmdb_id":82}])).await;
    h.feed.json("/b", json!([{"tmdb_id":82}]));
    let b = h.create(movie_input(&h, "B", "/b")).await;
    round(&h, &[&a, &b]).await;
    let file = movie_file(&h, 81, "Film.mkv", b"film").await;
    let path = format!("/api/v1/movies/import-lists/{a}/cleanup");
    operator
        .grant(&path, json!({"mode":"remove_delete_files"}))
        .await;
    h.feed.json("/movies", json!([{"tmdb_id":82}]));
    round(&h, &[&a, &b]).await;
    round(&h, &[&a, &b]).await;
    assert_eq!(effect(&h).await.0, "admitted");
    // B lists 81 again; A has not synced, so no union exists yet.
    h.feed.json("/b", json!([{"tmdb_id":81},{"tmdb_id":82}]));
    sync(&h, &b).await;
    assert_eq!(
        effect(&h).await,
        ("cancelled".into(), Some("present_again".into()))
    );
    assert_eq!(drain(&h).await, 0);
    assert_eq!(std::fs::read(&file).unwrap(), b"film");
    assert_eq!(tmdb_count(&h, 81).await, 1);
}

/// A removal whose owner retirement would be refused (here a retained search-on-add record)
/// is stopped before any file is deleted, and status says why.
#[tokio::test]
async fn a_removal_that_could_not_retire_its_owner_deletes_nothing() {
    let h = Harness::new().await;
    let operator = Operator::new(&h).await;
    let id = movie_list(&h, json!([{"tmdb_id":81},{"tmdb_id":82}])).await;
    let file = movie_file(&h, 81, "Film.mkv", b"film").await;
    h.sql("UPDATE import_list_additions SET search_requested=1 WHERE movie_id=(SELECT m.id FROM movies m JOIN movie_metadata d ON d.id=m.metadata_id WHERE d.tmdb_id=81)").await;
    let path = format!("/api/v1/movies/import-lists/{id}/cleanup");
    operator
        .grant(&path, json!({"mode":"remove_delete_files"}))
        .await;
    h.feed.json("/movies", json!([{"tmdb_id":82}]));
    sync(&h, &id).await;
    sync(&h, &id).await;
    assert_eq!(drain(&h).await, 1);
    assert_eq!(
        effect(&h).await,
        ("cancelled".into(), Some("owner_dependency".into()))
    );
    assert_eq!(std::fs::read(&file).unwrap(), b"film");
    assert_eq!(tmdb_count(&h, 81).await, 1);
    assert_eq!(h.count("SELECT count(*) FROM file_deletions").await, 0);
    let status = operator.call("GET", &path, Value::Null, 200).await;
    assert_eq!(status["blocked_reason"], "owner_dependency");
    assert_eq!(status["reason"], "owner_blocked");
    assert_eq!(status["pending_effects"], 0);
}

/// Two attributed removal policies that together cover the library: the wipe waits for both,
/// and the preview of the one that had not confirmed now asks for it.
#[tokio::test]
async fn a_complete_wipe_across_disjoint_policies_asks_each_of_them() {
    let h = Harness::new().await;
    let operator = Operator::new(&h).await;
    h.meta.movie(81, "From A", Some(2024), Some("tt1000001"));
    h.meta.movie(82, "From B", Some(2023), Some("tt1000002"));
    exclude(&h, 99).await;
    h.feed.json("/a", json!([{"tmdb_id":81}]));
    let a = h.create(movie_input(&h, "A", "/a")).await;
    sync(&h, &a).await;
    h.feed.json("/b", json!([{"tmdb_id":82}]));
    let b = h.create(movie_input(&h, "B", "/b")).await;
    round(&h, &[&a, &b]).await;
    let pa = format!("/api/v1/movies/import-lists/{a}/cleanup");
    let pb = format!("/api/v1/movies/import-lists/{b}/cleanup");
    let keep = json!({"mode":"remove_keep_files"});
    // A confirms a wipe in advance; B has nothing to confirm while its title is listed.
    operator
        .consent(&pa, keep.clone(), json!(["complete_wipe"]), 200)
        .await;
    round(&h, &[&a, &b]).await;
    let (required, _) = operator.consent(&pb, keep.clone(), json!([]), 200).await;
    assert_eq!(required, json!([]));
    h.feed.json("/a", json!([{"tmdb_id":99}]));
    h.feed.json("/b", json!([{"tmdb_id":99}]));
    round(&h, &[&a, &b]).await;
    round(&h, &[&a, &b]).await;
    assert_eq!(
        domain_reason(&h).await,
        "complete_wipe_confirmation_required"
    );
    assert_eq!(h.count("SELECT count(*) FROM movies").await, 2);
    // B covers only half the library, yet its preview sees the combined wipe.
    let (required, _) = operator.consent(&pb, keep.clone(), json!([]), 409).await;
    assert_eq!(required, json!(["complete_wipe"]));
    operator
        .consent(&pb, keep, json!(["complete_wipe"]), 200)
        .await;
    round(&h, &[&a, &b]).await;
    round(&h, &[&a, &b]).await;
    assert_eq!(h.count("SELECT count(*) FROM movies").await, 0);
}

/// Every whole-library policy acting on the same owners must confirm a wipe, not just the
/// first one.
#[tokio::test]
async fn a_complete_wipe_needs_every_acting_voter() {
    let h = Harness::new().await;
    let operator = Operator::new(&h).await;
    h.meta.movie(81, "From A", Some(2024), Some("tt1000001"));
    h.meta.movie(82, "From B", Some(2023), Some("tt1000002"));
    exclude(&h, 99).await;
    h.feed.json("/a", json!([{"tmdb_id":81}]));
    let a = h.create(movie_input(&h, "A", "/a")).await;
    sync(&h, &a).await;
    h.feed.json("/b", json!([{"tmdb_id":82}]));
    let b = h.create(movie_input(&h, "B", "/b")).await;
    round(&h, &[&a, &b]).await;
    let pa = format!("/api/v1/movies/import-lists/{a}/cleanup");
    let pb = format!("/api/v1/movies/import-lists/{b}/cleanup");
    let whole = json!({"mode":"remove_keep_files","scope":"whole_library"});
    operator
        .consent(
            &pa,
            whole.clone(),
            json!(["whole_library", "complete_wipe"]),
            200,
        )
        .await;
    round(&h, &[&a, &b]).await;
    operator
        .consent(&pb, whole, json!(["whole_library"]), 200)
        .await;
    h.feed.json("/a", json!([{"tmdb_id":99}]));
    h.feed.json("/b", json!([{"tmdb_id":99}]));
    round(&h, &[&a, &b]).await;
    round(&h, &[&a, &b]).await;
    // B votes on every owner too and did not confirm.
    assert_eq!(
        domain_reason(&h).await,
        "complete_wipe_confirmation_required"
    );
    assert_eq!(h.count("SELECT count(*) FROM movies").await, 2);
}

/// A log policy never acts, so it neither triggers a wipe nor has to confirm one: the removal
/// policy's own confirmation is enough when the two together cover the library.
#[tokio::test]
async fn a_log_policy_never_holds_up_a_confirmed_wipe() {
    let h = Harness::new().await;
    let operator = Operator::new(&h).await;
    h.meta.movie(81, "From A", Some(2024), Some("tt1000001"));
    h.meta.movie(82, "From B", Some(2023), Some("tt1000002"));
    exclude(&h, 99).await;
    h.feed.json("/a", json!([{"tmdb_id":81}]));
    let a = h.create(movie_input(&h, "A", "/a")).await;
    sync(&h, &a).await;
    h.feed.json("/b", json!([{"tmdb_id":82}]));
    let b = h.create(movie_input(&h, "B", "/b")).await;
    round(&h, &[&a, &b]).await;
    let pa = format!("/api/v1/movies/import-lists/{a}/cleanup");
    let pb = format!("/api/v1/movies/import-lists/{b}/cleanup");
    operator
        .consent(
            &pa,
            json!({"mode":"remove_keep_files"}),
            json!(["complete_wipe"]),
            200,
        )
        .await;
    round(&h, &[&a, &b]).await;
    let (required, _) = operator
        .consent(&pb, json!({"mode":"log"}), json!([]), 200)
        .await;
    assert_eq!(required, json!([]));
    h.feed.json("/a", json!([{"tmdb_id":99}]));
    h.feed.json("/b", json!([{"tmdb_id":99}]));
    round(&h, &[&a, &b]).await;
    round(&h, &[&a, &b]).await;
    assert_eq!(tmdb_count(&h, 81).await, 0);
    assert_eq!(tmdb_count(&h, 82).await, 1);
    assert_eq!(
        h.count("SELECT count(*) FROM list_cleanup_effects WHERE external_id=82 AND mode='log' AND result='applied'")
            .await,
        1
    );
}

/// What the worker's claim writes, for tests that stop the process right after it.
const CLAIM: &str = "UPDATE list_cleanup_effects SET result='running',claimed_files=(SELECT json_group_array(json_array(id,path)) FROM movie_files WHERE movie_id=list_cleanup_effects.owner_id) WHERE result='admitted'";

/// A removal claimed before a restart deletes only the files it claimed. A replacement imported
/// after the claim survives, and so does its owner.
#[tokio::test]
async fn a_resumed_removal_never_deletes_a_file_imported_after_its_claim() {
    let h = Harness::new().await;
    let operator = Operator::new(&h).await;
    let id = movie_list(&h, json!([{"tmdb_id":81},{"tmdb_id":82}])).await;
    let old = movie_file(&h, 81, "Film.mkv", b"old").await;
    let path = format!("/api/v1/movies/import-lists/{id}/cleanup");
    operator
        .grant(&path, json!({"mode":"remove_delete_files"}))
        .await;
    h.feed.json("/movies", json!([{"tmdb_id":82}]));
    sync(&h, &id).await;
    sync(&h, &id).await;
    h.sql(CLAIM).await;
    // While stopped, a replacement import swaps the owner's file record.
    let new = old.with_file_name("Film.Proper.mkv");
    std::fs::write(&new, b"replacement").unwrap();
    h.sql(&format!(
        "UPDATE movie_files SET path='{}' WHERE path='{}'",
        new.display(),
        old.display()
    ))
    .await;
    assert_eq!(drain(&h).await, 1);
    assert_eq!(
        effect(&h).await,
        ("blocked".into(), Some("owner_changed".into()))
    );
    assert_eq!(std::fs::read(&new).unwrap(), b"replacement");
    assert_eq!(tmdb_count(&h, 81).await, 1);
    assert_eq!(h.count("SELECT count(*) FROM file_deletions").await, 0);
    let status = operator.call("GET", &path, Value::Null, 200).await;
    assert_eq!(status["blocked_reason"], "owner_changed");
}

/// Absence counts only while each list's fetch is inside its interval. A worker that first
/// reaches an admitted removal after those windows closed cancels it and deletes nothing; the
/// next fresh sync decides again.
#[tokio::test]
async fn an_admission_whose_fetches_expired_is_cancelled_not_claimed() {
    let h = Harness::new().await;
    let operator = Operator::new(&h).await;
    let id = movie_list(&h, json!([{"tmdb_id":81},{"tmdb_id":82}])).await;
    let file = movie_file(&h, 81, "Film.mkv", b"kept").await;
    let path = format!("/api/v1/movies/import-lists/{id}/cleanup");
    operator
        .grant(&path, json!({"mode":"remove_delete_files"}))
        .await;
    h.feed.json("/movies", json!([{"tmdb_id":82}]));
    sync(&h, &id).await;
    sync(&h, &id).await;
    assert_eq!(effect(&h).await, ("admitted".into(), None));
    // The service was down past the list's interval.
    h.sql("UPDATE list_cleanup_runs SET fetched_at=fetched_at-100000000")
        .await;
    assert_eq!(drain(&h).await, 1);
    assert_eq!(
        effect(&h).await,
        ("cancelled".into(), Some("evidence_expired".into()))
    );
    assert_eq!(std::fs::read(&file).unwrap(), b"kept");
    assert_eq!(tmdb_count(&h, 81).await, 1);
    assert_eq!(h.count("SELECT count(*) FROM file_deletions").await, 0);
}

/// A replacement import may rewrite the owner's file record in place, keeping its id and path.
/// That replacement is never deleted, whether it lands before the claim or after it.
#[tokio::test]
async fn a_same_path_replacement_is_never_removed() {
    for claimed in [false, true] {
        let h = Harness::new().await;
        let operator = Operator::new(&h).await;
        let id = movie_list(&h, json!([{"tmdb_id":81},{"tmdb_id":82}])).await;
        let file = movie_file(&h, 81, "Film.mkv", b"old").await;
        let path = format!("/api/v1/movies/import-lists/{id}/cleanup");
        operator
            .grant(&path, json!({"mode":"remove_delete_files"}))
            .await;
        h.feed.json("/movies", json!([{"tmdb_id":82}]));
        sync(&h, &id).await;
        sync(&h, &id).await;
        if claimed {
            h.sql(CLAIM).await;
        }
        // The import's replacement branch: new bytes at the same path, same record.
        std::fs::write(&file, b"replacement").unwrap();
        h.sql(&format!(
            "UPDATE movie_files SET path='{0}',edition=NULL WHERE path='{0}'",
            file.display()
        ))
        .await;
        assert_eq!(drain(&h).await, 1, "claimed={claimed}");
        let result = if claimed { "blocked" } else { "cancelled" };
        assert_eq!(
            effect(&h).await,
            (result.into(), Some("owner_changed".into())),
            "claimed={claimed}"
        );
        assert_eq!(std::fs::read(&file).unwrap(), b"replacement");
        assert_eq!(tmdb_count(&h, 81).await, 1);
        assert_eq!(h.count("SELECT count(*) FROM file_deletions").await, 0);
    }
}

/// A refresh, search or rescan accepted after the claim would refuse retirement once the files
/// are gone. One that appears (inserted directly here) makes the removal wait with its files
/// intact; once the command ends, the removal completes. A hold that never ends stops it as
/// blocked after the bounded retries.
#[tokio::test]
async fn a_dependency_after_the_claim_waits_with_the_files_intact() {
    let h = Harness::new().await;
    let operator = Operator::new(&h).await;
    let id = movie_list(&h, json!([{"tmdb_id":81},{"tmdb_id":82}])).await;
    let file = movie_file(&h, 81, "Film.mkv", b"kept").await;
    let path = format!("/api/v1/movies/import-lists/{id}/cleanup");
    operator
        .grant(&path, json!({"mode":"remove_delete_files"}))
        .await;
    h.feed.json("/movies", json!([{"tmdb_id":82}]));
    sync(&h, &id).await;
    sync(&h, &id).await;
    let owner = h
        .count("SELECT m.id FROM movies m JOIN movie_metadata d ON d.id=m.metadata_id WHERE d.tmdb_id=81")
        .await;
    h.sql(CLAIM).await;
    h.sql(&format!(
        "INSERT INTO metadata_refresh_commands(id,name,media_type,movie_id,external_id,metadata_id,next_attempt_at,created_at)
         SELECT '00000000-0000-4000-8000-000000000081','refresh_movie','movies',m.id,d.tmdb_id,m.metadata_id,1,1
         FROM movies m JOIN movie_metadata d ON d.id=m.metadata_id WHERE m.id={owner}"
    ))
    .await;
    assert_eq!(drain(&h).await, 1);
    assert_eq!(effect(&h).await, ("running".into(), None));
    assert_eq!(std::fs::read(&file).unwrap(), b"kept");
    assert_eq!(h.count("SELECT count(*) FROM file_deletions").await, 0);
    // The refresh finishes; the retry deletes and retires.
    h.sql(
        "UPDATE metadata_refresh_commands SET status='cancelled',completed_at=2;
           UPDATE list_cleanup_effects SET retry_at=0",
    )
    .await;
    assert_eq!(drain(&h).await, 1);
    assert_eq!(effect(&h).await, ("applied".into(), None));
    assert!(!file.exists());
    assert_eq!(tmdb_count(&h, 81).await, 0);
}

/// A command that keeps holding a claimed owner stops the removal as blocked once the bounded
/// retries are spent, never deleting its files.
#[tokio::test]
async fn a_hold_that_never_ends_blocks_the_removal_after_bounded_retries() {
    let h = Harness::new().await;
    let operator = Operator::new(&h).await;
    let id = movie_list(&h, json!([{"tmdb_id":81},{"tmdb_id":82}])).await;
    let file = movie_file(&h, 81, "Film.mkv", b"kept").await;
    let path = format!("/api/v1/movies/import-lists/{id}/cleanup");
    operator
        .grant(&path, json!({"mode":"remove_delete_files"}))
        .await;
    h.feed.json("/movies", json!([{"tmdb_id":82}]));
    sync(&h, &id).await;
    sync(&h, &id).await;
    h.sql(CLAIM).await;
    h.sql(
        "INSERT INTO metadata_refresh_commands(id,name,media_type,movie_id,external_id,metadata_id,next_attempt_at,created_at)
         SELECT '00000000-0000-4000-8000-000000000081','refresh_movie','movies',m.id,d.tmdb_id,m.metadata_id,1,1
         FROM movies m JOIN movie_metadata d ON d.id=m.metadata_id WHERE d.tmdb_id=81",
    )
    .await;
    for _ in 0..30 {
        h.sql("UPDATE list_cleanup_effects SET retry_at=0 WHERE result='running'")
            .await;
        if drain(&h).await == 0 {
            break;
        }
    }
    assert_eq!(
        effect(&h).await,
        ("blocked".into(), Some("owner_dependency".into()))
    );
    assert_eq!(
        h.count("SELECT deferrals FROM list_cleanup_effects WHERE mode='remove_delete_files'")
            .await,
        24
    );
    assert_eq!(std::fs::read(&file).unwrap(), b"kept");
    assert_eq!(tmdb_count(&h, 81).await, 1);
    assert_eq!(h.count("SELECT count(*) FROM file_deletions").await, 0);
}

/// A command admitted while the files were being deleted holds the owner once they are gone.
/// Retirement waits for it instead of stopping, then completes.
#[tokio::test]
async fn a_hold_after_the_files_are_gone_defers_retirement() {
    let h = Harness::new().await;
    let operator = Operator::new(&h).await;
    let id = movie_list(&h, json!([{"tmdb_id":81},{"tmdb_id":82}])).await;
    let file = movie_file(&h, 81, "Film.mkv", b"gone").await;
    let path = format!("/api/v1/movies/import-lists/{id}/cleanup");
    operator
        .grant(&path, json!({"mode":"remove_delete_files"}))
        .await;
    h.feed.json("/movies", json!([{"tmdb_id":82}]));
    sync(&h, &id).await;
    sync(&h, &id).await;
    h.sql(CLAIM).await;
    // The last batch already removed the file and its record; a refresh arrived meanwhile.
    std::fs::remove_file(&file).unwrap();
    h.sql(
        "DELETE FROM file_metadata WHERE movie_file_id IN (SELECT f.id FROM movie_files f JOIN movies m ON m.id=f.movie_id JOIN movie_metadata d ON d.id=m.metadata_id WHERE d.tmdb_id=81);
         DELETE FROM movie_files WHERE movie_id IN (SELECT m.id FROM movies m JOIN movie_metadata d ON d.id=m.metadata_id WHERE d.tmdb_id=81);
         INSERT INTO metadata_refresh_commands(id,name,media_type,movie_id,external_id,metadata_id,next_attempt_at,created_at)
         SELECT '00000000-0000-4000-8000-000000000081','refresh_movie','movies',m.id,d.tmdb_id,m.metadata_id,1,1
         FROM movies m JOIN movie_metadata d ON d.id=m.metadata_id WHERE d.tmdb_id=81;",
    )
    .await;
    assert_eq!(drain(&h).await, 1);
    assert_eq!(effect(&h).await, ("running".into(), None));
    assert_eq!(tmdb_count(&h, 81).await, 1);
    h.sql(
        "UPDATE metadata_refresh_commands SET status='cancelled',completed_at=2;
           UPDATE list_cleanup_effects SET retry_at=0",
    )
    .await;
    assert_eq!(drain(&h).await, 1);
    assert_eq!(effect(&h).await, ("applied".into(), None));
    assert_eq!(tmdb_count(&h, 81).await, 0);
}

/// A list naming the owner again stops a claimed removal that is still waiting, before another
/// file is touched and before retirement, whether it waits with its files or after them.
#[tokio::test]
async fn a_listed_title_stops_a_claimed_removal_that_is_waiting() {
    for files_gone in [false, true] {
        let h = Harness::new().await;
        let operator = Operator::new(&h).await;
        let id = movie_list(&h, json!([{"tmdb_id":81},{"tmdb_id":82}])).await;
        let file = movie_file(&h, 81, "Film.mkv", b"kept").await;
        let path = format!("/api/v1/movies/import-lists/{id}/cleanup");
        operator
            .grant(&path, json!({"mode":"remove_delete_files"}))
            .await;
        h.feed.json("/movies", json!([{"tmdb_id":82}]));
        sync(&h, &id).await;
        sync(&h, &id).await;
        h.sql(CLAIM).await;
        if files_gone {
            std::fs::remove_file(&file).unwrap();
            h.sql(
                "DELETE FROM file_metadata WHERE movie_file_id IN (SELECT f.id FROM movie_files f JOIN movies m ON m.id=f.movie_id JOIN movie_metadata d ON d.id=m.metadata_id WHERE d.tmdb_id=81);
                 DELETE FROM movie_files WHERE movie_id IN (SELECT m.id FROM movies m JOIN movie_metadata d ON d.id=m.metadata_id WHERE d.tmdb_id=81);",
            )
            .await;
        }
        // The list names the title again while the removal waits.
        h.feed
            .json("/movies", json!([{"tmdb_id":81},{"tmdb_id":82}]));
        sync(&h, &id).await;
        assert_eq!(drain(&h).await, 1, "files_gone={files_gone}");
        assert_eq!(
            effect(&h).await,
            ("blocked".into(), Some("present_again".into())),
            "files_gone={files_gone}"
        );
        assert_eq!(tmdb_count(&h, 81).await, 1, "files_gone={files_gone}");
        if !files_gone {
            assert_eq!(std::fs::read(&file).unwrap(), b"kept");
        }
        assert_eq!(h.count("SELECT count(*) FROM file_deletions").await, 0);
    }
}
