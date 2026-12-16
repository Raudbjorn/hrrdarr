//! Real loopback requests into the application routers. The host credential
//! middleware is exercised separately by the installed-host tests.
mod discovery;
mod exclusions;
mod formats;
mod mappings;
mod preferences;
use axum::Router;
use hrrdarr::{
    api::MediaDomain,
    db::{Database, Error},
    v3,
};
use serde_json::{Value, json};
use std::{path::PathBuf, sync::Arc, time::Duration};

struct Sandbox(PathBuf);
impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
struct Listener(tokio::task::JoinHandle<()>);
impl Drop for Listener {
    fn drop(&mut self) {
        self.0.abort();
    }
}

async fn response(client: &reqwest::Client, url: &str, code: u16) -> Value {
    let reply = client.get(url).send().await.unwrap();
    assert_eq!(reply.status().as_u16(), code, "{url}");
    let text = reply.text().await.unwrap();
    serde_json::from_str(&text).unwrap_or_else(|_| panic!("non-JSON response on {url}"))
}

pub(super) async fn write(request: reqwest::RequestBuilder, body: Value, code: u16) -> Value {
    let reply = request
        .header("content-type", "application/json")
        .body(body.to_string())
        .send()
        .await
        .unwrap();
    assert_eq!(reply.status().as_u16(), code, "{}", reply.url());
    serde_json::from_str(&reply.text().await.unwrap()).unwrap()
}

#[tokio::test]
async fn sonarr_catalog_mutations() -> Result<(), Error> {
    check(true).await
}
#[tokio::test]
async fn radarr_catalog_mutations() -> Result<(), Error> {
    check(false).await
}

async fn check(tv: bool) -> Result<(), Error> {
    let sandbox = Sandbox(std::env::temp_dir().join(format!("v3-cat-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir(&sandbox.0)?;
    let db = Arc::new(Database::open_local(sandbox.0.join("instance.db")).await?);
    let conn = db.connect().await?;
    let router = Router::new()
        .nest("/sonarr", v3::router(db.clone(), MediaDomain::Tv))
        .nest("/radarr", v3::router(db.clone(), MediaDomain::Movies));
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let (app, other) = if tv {
        ("sonarr", "radarr")
    } else {
        ("radarr", "sonarr")
    };
    let base = format!("http://{}", socket.local_addr()?);
    let _server = Listener(tokio::spawn(async move {
        axum::serve(socket, router).await.unwrap()
    }));
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .no_proxy()
        .build()?;
    let api = format!("{base}/{app}/api/v3");
    let foreign = format!("{base}/{other}/api/v3");
    mappings::check(&client, &api, &foreign, tv, &sandbox.0).await?;
    formats::check(&client, &api, &foreign, tv).await?;
    let tags = format!("{api}/tag");
    write(client.post(&tags), json!({"label":"bad label"}), 400).await;
    let tag = write(client.post(&tags), json!({"label":"Film-TV"}), 201).await;
    let id = tag["id"].as_i64().unwrap();
    preferences::tagging(&client, &api, &foreign, tv, id).await?;
    assert_eq!(tag["label"], "film-tv");
    assert_eq!(
        write(client.post(&tags), json!({"label":"film-tv"}), 201).await,
        tag
    );
    let one = format!("{tags}/{id}");
    let wrong = format!("{foreign}/tag/{id}");
    write(client.put(&wrong), json!({"id":id,"label":"other"}), 404).await;
    assert_eq!(client.delete(&wrong).send().await?.status(), 404);
    write(client.put(&one), json!({"id":id+1,"label":"other"}), 400).await;
    let renamed = write(client.put(&one), json!({"id":id,"label":"New"}), 202).await;
    assert_eq!(renamed["label"], "new");
    assert_eq!(response(&client, &one, 200).await, renamed);
    let duplicate = write(client.post(&tags), json!({"label":"dupe"}), 201).await;
    write(client.put(&one), json!({"label":"dupe"}), 409).await;
    assert_eq!(
        client
            .delete(format!("{tags}/{}", duplicate["id"]))
            .send()
            .await?
            .status(),
        200
    );
    if tv {
        conn.execute(
            "INSERT INTO series(id,tvdb_id,title,path) VALUES(1,111,'TV','/tv/item')",
            (),
        )
        .await?;
        conn.execute(
            "INSERT INTO series_tags(series_id,tag_id) VALUES(1,?)",
            [id],
        )
        .await?;
    } else {
        conn.execute(
            "INSERT INTO movie_metadata(id,tmdb_id,title) VALUES(1,111,'Movie')",
            (),
        )
        .await?;
        conn.execute(
            "INSERT INTO movies(id,metadata_id,path) VALUES(1,1,'/films/item')",
            (),
        )
        .await?;
        conn.execute("INSERT INTO movie_tags(movie_id,tag_id) VALUES(1,?)", [id])
            .await?;
    }
    assert_eq!(client.delete(&one).send().await?.status(), 409);
    assert_eq!(response(&client, &one, 200).await, renamed);
    let profiles = format!("{api}/qualityprofile");
    let mut draft = response(&client, &format!("{profiles}/schema"), 200).await;
    assert_eq!(draft["id"], 0);
    assert_eq!(draft.get("language").is_some(), !tv);
    assert_eq!(response(&client, &profiles, 200).await, json!([]));
    write(client.post(&profiles), draft.clone(), 400).await;
    draft["name"] = json!("Group test");
    let group = draft["items"]
        .as_array()
        .unwrap()
        .iter()
        .position(|item| item.get("id").is_some())
        .unwrap();
    draft["items"][group]["allowed"] = json!(true);
    draft["cutoff"] = draft["items"][group]["id"].clone();
    let saved = write(client.post(&profiles), draft.clone(), 201).await;
    assert_eq!(saved["cutoff"], saved["items"][group]["id"]);
    let key = saved["id"].as_i64().unwrap();
    let path = format!("{profiles}/{key}");
    let wrong = format!("{foreign}/qualityprofile/{key}");
    write(client.put(&wrong), saved.clone(), 404).await;
    assert_eq!(client.delete(&wrong).send().await?.status(), 404);
    let mut changed = saved.clone();
    changed["name"] = json!("Renamed");
    changed["upgradeAllowed"] = json!(true);
    let updated = write(client.put(&path), changed.clone(), 202).await;
    assert_eq!(updated["name"], "Renamed");
    assert_eq!(updated["upgradeAllowed"], true);
    let mut bad = updated.clone();
    bad["cutoff"] = json!(9999);
    write(client.put(&path), bad, 400).await;
    assert_eq!(response(&client, &path, 200).await, updated);
    write(client.post(&profiles), draft.clone(), 201).await;
    let spare = response(&client, &profiles, 200).await[1]["id"].clone();
    assert_eq!(
        client
            .delete(format!("{profiles}/{spare}"))
            .send()
            .await?
            .status(),
        200
    );
    if tv {
        conn.execute("INSERT INTO library_settings(media_type,series_id,quality_profile_id) VALUES('tv',1,?)",[key]).await?;
    } else {
        conn.execute("INSERT INTO library_settings(media_type,movie_id,quality_profile_id) VALUES('movies',1,?)",[key]).await?;
        // Movie V3 cannot express these native limits. Reject replacement
        // before touching the profile, including its existing group cutoff.
        conn.execute(
            "UPDATE quality_profile_items SET min_size=2 WHERE profile_id=?",
            [key],
        )
        .await?;
        write(client.put(&path), updated.clone(), 409).await;
    }
    assert_eq!(client.delete(&path).send().await?.status(), 409);
    assert_eq!(response(&client, &path, 200).await, updated);
    Ok(())
}
