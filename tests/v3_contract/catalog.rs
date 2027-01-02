//! Real loopback requests into the application routers. The host credential
//! middleware is exercised separately by the installed-host tests.
mod b2_contracts;
mod cas_and_writes;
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

/// Every V3 conflict says why it was refused; `errorCode` is absent from the generic text (#398).
pub(super) fn states_reason(path: &str, code: u16, answer: &Value) {
    if code == 409 && path.contains("/api/v3/") {
        assert!(answer["errorCode"].is_string(), "{path}: {answer}");
    }
}
pub(super) async fn write(request: reqwest::RequestBuilder, body: Value, code: u16) -> Value {
    let reply = request
        .header("content-type", "application/json")
        .body(body.to_string())
        .send()
        .await
        .unwrap();
    let (status, url) = (reply.status().as_u16(), reply.url().clone());
    let text = reply.text().await.unwrap();
    assert_eq!(status, code, "{url}: {text}");
    let answer: Value = serde_json::from_str(&text).unwrap();
    states_reason(url.path(), code, &answer);
    answer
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
        .merge(hrrdarr::quality_profiles::router(db.clone()))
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
    write(client.put(&tags), json!({"label":"New"}), 400).await;
    let renamed = write(client.put(&tags), json!({"id":id,"label":"New"}), 202).await;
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
    let retired = format!("{tags}/{}", duplicate["id"]);
    let next = write(client.post(&tags), json!({"label":"replacement"}), 201).await;
    assert_ne!(next["id"], duplicate["id"]);
    response(&client, &retired, 404).await;
    assert_eq!(client.delete(&retired).send().await?.status(), 404);
    assert_eq!(
        client
            .delete(format!("{tags}/{}", next["id"]))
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
    // A client tagged for both configuration and selection is one owner.
    conn.execute_batch("INSERT INTO providers(id,implementation,name,enabled,priority,revision,settings_version,endpoint)
        VALUES('22222222-2222-4222-8222-222222222222','qbittorrent','Shared',1,1,1,1,'http://127.0.0.1:1/');
        INSERT INTO provider_scopes(provider_id,implementation,media_type,category,recent_priority,older_priority,initial_state,content_layout,sequential_order,first_last_first,add_tags)
        SELECT p.id,p.implementation,t.media_type,t.media_type,0,1,'started','default',0,0,0 FROM providers p CROSS JOIN tags t;
        INSERT INTO provider_scope_tags SELECT p.id,t.media_type,t.id FROM providers p CROSS JOIN tags t;
        INSERT INTO download_client_tags(provider_id,media_type,tag_id)
        SELECT provider_id,media_type,tag_id FROM provider_scope_tags;").await?;
    let details = format!("{tags}/detail");
    let detail = response(&client, &format!("{details}/{id}"), 200).await;
    assert_eq!(detail["label"], "new");
    assert_eq!(detail["indexerIds"], json!([]));
    assert_eq!(detail["autoTagIds"], json!([]));
    assert_eq!(detail["notificationIds"], json!([]));
    assert_eq!(detail["importListIds"], json!([]));
    assert_eq!(detail["delayProfileIds"], json!([]));
    assert_eq!(
        detail.get("excludedReleaseProfileIds"),
        tv.then_some(&json!([]))
    );
    let client_id = detail["downloadClientIds"][0].as_i64().unwrap();
    assert!(client_id > 0);
    assert_eq!(detail["downloadClientIds"], json!([client_id]));
    assert!(!detail.to_string().contains("22222222-2222"));
    assert_eq!(
        detail[if tv { "seriesIds" } else { "movieIds" }],
        json!([1])
    );
    assert!(
        detail
            .get(if tv { "movieIds" } else { "seriesIds" })
            .is_none()
    );
    assert_eq!(
        detail[if tv {
            "restrictionIds"
        } else {
            "releaseProfileIds"
        }],
        json!([])
    );
    assert_eq!(response(&client, &details, 200).await, json!([detail]));
    response(&client, &format!("{foreign}/tag/detail/{id}"), 404).await;
    response(&client, &format!("{details}?media_type=tv"), 400).await;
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
    response(&client, &wrong, 404).await;
    write(client.put(&wrong), saved.clone(), 404).await;
    assert_eq!(client.delete(&wrong).send().await?.status(), 404);
    let media = if tv { "tv" } else { "movies" };
    let native = format!("{base}/api/v1/{media}/quality-profiles/{key}");
    let mut stale = response(&client, &native, 200).await;
    stale.as_object_mut().unwrap().remove("id");
    stale.as_object_mut().unwrap().remove("media_type");
    let mut changed = saved.clone();
    changed["name"] = json!("Renamed");
    changed["upgradeAllowed"] = json!(true);
    // Language 26 is Hindi in Radarr and Arabic in Sonarr. Only movies accept a profile language.
    let mut invalid = changed.clone();
    invalid["language"] = json!({"id": if tv { 26 } else { -3 }});
    write(client.put(&path), invalid, 400).await;
    if !tv {
        assert_eq!(saved["language"]["id"], -2);
        changed["language"] = json!({"id": 26});
    }
    let updated = write(client.put(&path), changed.clone(), 202).await;
    // A V3 rename invalidates both actions in an already-open native editor.
    let delete = format!("{native}?revision={}", stale["revision"].as_str().unwrap());
    assert_eq!(
        write(client.put(&native), stale, 409).await["error"]["code"],
        "profile_changed"
    );
    assert_eq!(client.delete(delete).send().await?.status(), 409);
    assert_eq!(response(&client, &native, 200).await["name"], "Renamed");
    assert_eq!(updated["name"], "Renamed");
    assert_eq!(updated["upgradeAllowed"], true);
    if !tv {
        assert_eq!(updated["language"]["name"], "Hindi");
        assert_eq!(
            response(&client, &native, 200).await["policy"]["language_id"],
            26
        );
    }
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
        // Reasoning: #894 allows Radarr QualityProfile PUT without 409 while
        // preserving untouched native per-quality size limits in storage.
        conn.execute(
            "UPDATE quality_profile_items SET min_size=2 WHERE profile_id=?",
            [key],
        )
        .await?;
        write(client.put(&path), updated.clone(), 202).await;
        let preserved = conn
            .query(
                "SELECT count(*) FROM quality_profile_items WHERE profile_id=? AND min_size=2",
                [key],
            )
            .await?
            .next()
            .await?
            .unwrap()
            .get::<i64>(0)?;
        assert!(preserved > 0);
    }
    assert_eq!(client.delete(&path).send().await?.status(), 409);
    assert_eq!(response(&client, &path, 200).await, updated);
    Ok(())
}
