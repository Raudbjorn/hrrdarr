use super::*;
use commands::{clients, installed};

async fn add_catalog(
    client: &reqwest::Client,
    api: &str,
    tv: bool,
    owner: i64,
) -> Vec<(&'static str, i64)> {
    let mut quality = response(client, &format!("{api}/qualityprofile/schema"), 200).await;
    quality["name"] = json!(format!("Profile {owner}"));
    let group = quality["items"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|item| item.get("id").is_some())
        .unwrap();
    group["allowed"] = json!(true);
    let cutoff = group["id"].clone();
    quality["cutoff"] = cutoff;
    let mut delay = response(client, &format!("{api}/delayprofile"), 200).await[0].clone();
    delay["id"] = json!(0);
    delay["tags"] = json!([if tv { 1 } else { 2 }]);
    let mut release = json!({
        "name": format!("Release {owner}"), "enabled":true, "required":["web"],
        "ignored":[], "tags":[], "indexerId":0
    });
    if tv {
        release["airDateRestriction"] = json!(true);
        release["airDateGracePeriod"] = json!(3);
        release["allowSeasonPackWithoutAllEpisodesAired"] = json!(true);
    }
    let format = json!({
        "name": format!("HD {owner}"), "includeCustomFormatWhenRenaming":false,
        "specifications":[{"name":"1080p","implementation":"ResolutionSpecification",
             "negate":false,"required":true,"fields":[{"name":"value","value":1080}]}]
    });
    let mut records = Vec::new();
    for (kind, body) in [
        ("qualityprofile", quality),
        ("delayprofile", delay),
        ("releaseprofile", release),
        ("customformat", format),
    ] {
        let created = write(client.post(format!("{api}/{kind}")), body, 201).await;
        records.push((kind, created["id"].as_i64().unwrap()));
    }
    let kind = if tv { "series" } else { "movie" };
    let mut item = json!({
        "title":format!("Item {owner}"), "path":format!("/media/{kind}/Item {owner}"),
        "qualityProfileId":records[0].1, "monitored":true
    });
    item[if tv { "tvdbId" } else { "tmdbId" }] = json!(owner);
    if tv {
        item["seasons"] = json!([{"seasonNumber":1,"monitored":true}]);
    }
    let created = write(client.post(format!("{api}/{kind}")), item, 201).await;
    records.push((kind, created["id"].as_i64().unwrap()));
    records
}

#[tokio::test]
async fn removed_client_ids_never_target_replacements_after_reopen() -> Result<(), Error> {
    let dir = Sandbox(std::env::temp_dir().join(format!("v3-retired-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir(&dir.0)?;
    let path = dir.0.join("instance.db");
    let db = Arc::new(Database::open_local(&path).await?);
    db.connect().await?.execute_batch(
        "INSERT INTO tags(id,media_type,label)VALUES(1,'tv','series'),(2,'movies','film');
         INSERT INTO release_delay_policies VALUES('tv',0,0,0),('movies',0,0,0);
         INSERT INTO snapshot_imports(application,fingerprint,schema_version) VALUES('radarr','prior',242);
         INSERT INTO snapshot_mappings VALUES('radarr','prior','movie_metadata',1,40);"
    ).await?;
    let (origin, mut server) = installed(db).await?;
    let http = clients(&dir.0, &origin).await?;
    let mut removed = Vec::new();
    let mounts = ["sonarr", "radarr"];
    for (i, app) in mounts.iter().enumerate() {
        let api = format!("{origin}/{app}/api/v3");
        let records = add_catalog(&http[i], &api, i == 0, 777).await;
        // Remove the owner before its assigned quality profile. Delete the highest
        // row in every table, forcing all allocators to consult persisted state.
        for (kind, id) in records.iter().rev() {
            let consent = if matches!(*kind, "series" | "movie") {
                "?deleteFiles=false"
            } else {
                ""
            };
            let request = http[i].delete(format!("{api}/{kind}/{id}{consent}"));
            assert_eq!(request.send().await?.status(), 200, "{app}/{kind}");
        }
        removed.push(records);
    }
    assert_eq!(removed[0].last().unwrap().1, removed[1].last().unwrap().1);
    server.0.abort();
    let _ = (&mut server.0).await;
    let db = Arc::new(Database::open_local(&path).await?);
    let (next, _server) = installed(db.clone()).await?;
    for (i, app) in mounts.iter().enumerate() {
        let api = format!("{next}/{app}/api/v3");
        let records = add_catalog(&http[i], &api, i == 0, 778).await;
        for ((kind, old), (resource, current)) in removed[i].iter().zip(records) {
            assert_eq!(*kind, resource);
            assert!(
                current > *old && current <= i64::from(i32::MAX),
                "{app}/{kind}"
            );
            let stale = format!("{api}/{kind}/{old}");
            assert_eq!(http[i].get(&stale).send().await?.status(), 404, "{stale}");
            assert_eq!(
                response(&http[i], &format!("{api}/{kind}/{current}"), 200).await["id"],
                current
            );
        }
    }
    let c = db.connect().await?;
    // Detached movie metadata remains live. Its first ID skips the imported
    // destination and the second must advance past that still-live record.
    assert_eq!(
        count(&c, "SELECT id FROM movie_metadata WHERE tmdb_id=777").await,
        41
    );
    assert_eq!(
        count(&c, "SELECT id FROM movie_metadata WHERE tmdb_id=778").await,
        42
    );
    Ok(())
}
