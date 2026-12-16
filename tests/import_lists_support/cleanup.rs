use super::*;
use hrrdarr::host::HostConfig;
use std::{net::SocketAddr, time::Duration};

struct Operator {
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
    async fn new(h: &Harness) -> Self {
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
    async fn call(&self, verb: &str, path: &str, body: Value, expected: u16) -> Value {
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
    async fn grant(&self, path: &str, policy: Value) {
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
async fn sync(h: &Harness, id: &str) {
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
    let physical = operator
        .call(
            "POST",
            &format!("{path}/preview"),
            json!({"mode":"remove_delete_files"}),
            200,
        )
        .await;
    assert!(physical["preview_token"].is_null());
    operator
        .grant(&path, json!({"mode":"remove_keep_files"}))
        .await;
    h.feed.json("/movies", json!([{"tmdb_id":82}]));
    sync(&h, &id).await;
    assert_eq!(h.count("SELECT count(*) FROM movies").await, 2);
    sync(&h, &id).await;
    assert_eq!(h.count("SELECT count(*) FROM movies").await, 1);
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
