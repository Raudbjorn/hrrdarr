//! Isolated native and V3 HTTP boundaries with real libSQL trigger writes.
use axum::Router;
use hrrdarr::{
    api::MediaDomain,
    db::{Database, Error},
    diagnostics, v3,
};
use serde_json::{Value, json};
use std::{path::PathBuf, sync::Arc, time::Duration};

struct Temp(PathBuf);
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
struct Server(tokio::task::JoinHandle<()>);
impl Drop for Server {
    fn drop(&mut self) {
        self.0.abort();
    }
}
async fn get(client: &reqwest::Client, url: &str) -> Value {
    let response = client.get(url).send().await.unwrap();
    assert_eq!(response.status(), 200, "{url}");
    serde_json::from_str(&response.text().await.unwrap()).unwrap()
}
async fn clear(client: &reqwest::Client, url: &str, through: &Value, confirm: bool) -> u16 {
    client
        .delete(url)
        .header("content-type", "application/json")
        .body(json!({"through":through,"confirm":confirm}).to_string())
        .send()
        .await
        .unwrap()
        .status()
        .as_u16()
}
#[tokio::test]
async fn scoped_diagnostics_redact_fields_and_clear_only_reviewed_streams() -> Result<(), Error> {
    let tmp = Temp(std::env::temp_dir().join(format!("diagnostics-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir(&tmp.0)?;
    let db = Arc::new(Database::open_local(tmp.0.join("instance.db")).await?);
    diagnostics::record_startup(&db).await?;
    let c = db.connect().await?;
    c.execute_batch(
 "INSERT INTO import_lists(id,media_type,name,implementation,minimum_availability,settings_json,created_at,updated_at)
 VALUES('00000000-0000-0000-0000-000000000001','movies','private_name','tmdb','released','{}',1,1);
 INSERT INTO import_list_runs(id,list_id,media_type,origin,status,next_attempt_at,created_at)
 VALUES('00000000-0000-0000-0000-000000000002','00000000-0000-0000-0000-000000000001','movies','manual','queued',1,1);
 UPDATE import_list_runs SET status='failed',completed_at=2,error_code='private_code';
 INSERT INTO system_events(scope,source,state,level) VALUES('tv','search','retry_wait','warn');"
 ).await?;
    let router = diagnostics::router(db.clone())
        .nest("/sonarr", v3::router(db.clone(), MediaDomain::Tv))
        .nest("/radarr", v3::router(db.clone(), MediaDomain::Movies));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", listener.local_addr()?);
    let _server = Server(tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap()
    }));
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(10))
        .build()?;
    let system = format!("{base}/api/v1/system");
    let events = format!("{system}/events");
    let app = format!("{system}/logs/application");
    let updater = format!("{system}/logs/update");
    let updates = format!("{system}/updates");
    let first = get(&client, &events).await;
    assert_eq!(first["total"], 3);
    assert!(!first.to_string().contains("private_"));
    assert_eq!(
        get(&client, &format!("{events}?scope=movies&level=error")).await["total"],
        1
    );
    assert_eq!(
        get(&client, &format!("{events}?limit=1&offset=1")).await["items"][0]["source"],
        "list"
    );
    assert_eq!(
        client
            .get(format!("{events}?scope=unknown"))
            .send()
            .await?
            .status(),
        400
    );
    for (mount, expected, foreign) in [
        ("sonarr", "Release search", "Import list"),
        ("radarr", "Import list", "Release search"),
    ] {
        let api = format!("{base}/{mount}/api/v3");
        let page = get(
            &client,
            &format!("{api}/log?page=1&pageSize=1&sortKey=time&sortDirection=descending"),
        )
        .await;
        assert_eq!(page["totalRecords"], 2);
        assert!(
            page["records"][0]["message"]
                .as_str()
                .unwrap()
                .contains(expected)
        );
        assert_eq!(
            client
                .get(format!("{api}/log?page=0"))
                .send()
                .await?
                .status(),
            400
        );
        for (suffix, is_update) in [("", false), ("/update", true)] {
            let list = get(&client, &format!("{api}/log/file{suffix}")).await;
            for key in ["contentsUrl", "downloadUrl"] {
                let url = list[0][key].as_str().unwrap();
                assert!(url.starts_with(&format!("/{mount}/api/v3/")));
                let response = client.get(format!("{base}{url}")).send().await?;
                assert_eq!(response.status(), 200);
                assert_eq!(
                    response.headers()["content-disposition"]
                        .to_str()
                        .unwrap()
                        .starts_with("attachment"),
                    key == "downloadUrl"
                );
                let text = response.text().await?;
                assert!(!text.contains("private_") && !text.contains(foreign));
                assert_eq!(text.contains(expected), !is_update);
                assert_eq!(text.contains("operator-managed"), is_update);
            }
        }
        assert_eq!(
            get(&client, &format!("{api}/update")).await[0]["installable"],
            false
        );
    }
    for url in [
        format!("{app}/update.txt"),
        format!("{updater}/application.txt"),
        format!("{app}/arbitrary.txt"),
        format!("{app}/a%2Fb.txt"),
    ] {
        assert_eq!(client.get(url).send().await?.status(), 404);
    }
    assert_eq!(clear(&client, &events, &first["through"], false).await, 400);
    diagnostics::record_startup(&db).await?;
    assert_eq!(clear(&client, &events, &first["through"], true).await, 409);
    let event_log = get(&client, &events).await;
    assert_eq!(
        clear(&client, &events, &event_log["through"], true).await,
        204
    );
    assert_eq!(get(&client, &events).await["total"], 0);
    let log = get(&client, &app).await;
    assert_eq!(log["records"], 4);
    assert_eq!(clear(&client, &app, &log["through"], true).await, 204);
    assert_eq!(get(&client, &app).await["records"], 0);
    let versions = get(&client, &updater).await;
    assert_eq!(versions["records"], 2);
    assert_eq!(
        clear(&client, &updater, &versions["through"], true).await,
        204
    );
    assert_eq!(get(&client, &updater).await["records"], 0);
    let status = get(&client, &updates).await;
    assert_eq!(status["operator_managed"], true);
    assert_eq!(status["observations"].as_array().unwrap().len(), 2);
    assert_eq!(client.post(&updates).send().await?.status(), 405);
    c.execute_batch(
        "WITH RECURSIVE n(x) AS (SELECT 1 UNION ALL SELECT x+1 FROM n WHERE x<4100)
 INSERT INTO system_events(scope,source,state,level) SELECT 'tv','rss','succeeded','info' FROM n;
 WITH RECURSIVE n(x) AS (SELECT 1 UNION ALL SELECT x+1 FROM n WHERE x<66)
 INSERT INTO system_versions(version) SELECT '1.2.3' FROM n;",
    )
    .await?;
    assert_eq!(get(&client, &events).await["total"], 4096);
    assert_eq!(get(&client, &updater).await["records"], 64);
    Ok(())
}
