//! Real loopback requests into the application routers. The host credential
//! middleware is exercised separately by the installed-host tests.
use super::catalog::write;
use axum::Router;
use hrrdarr::{
    api::MediaDomain,
    db::{Database, Error},
    v3,
};
use serde_json::{Value, json};
use std::{path::PathBuf, sync::Arc, time::Duration};

// Native disk, mapping and root probes share two non-waiting permits.
// Serialize just these fixture sections to keep unrelated tests from timing out.
pub(super) static ROOT_FIXTURES: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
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

#[tokio::test]
async fn sonarr_library_reads() -> Result<(), Error> {
    check(true).await
}
#[tokio::test]
async fn radarr_library_reads() -> Result<(), Error> {
    check(false).await
}

async fn check(tv: bool) -> Result<(), Error> {
    let sandbox = Sandbox(std::env::temp_dir().join(format!("v3-lib-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir(&sandbox.0)?;
    let db = Arc::new(Database::open_local(sandbox.0.join("instance.db")).await?);
    let conn = db.connect().await?;
    // Collisions across library, file and external IDs are intentional. The
    // metadata ID differs from the movie's library ID to catch wrong joins.
    conn.execute_batch("
        INSERT INTO series(id,tvdb_id,title,year,path) VALUES(7,777,'TV',2021,'/tv/TV');
        UPDATE series SET tvmaze_id=99,tv_rage_id=77,air_time='18:00' WHERE id=7;
        INSERT INTO seasons(series_id,number,monitored) VALUES(7,0,0),(7,1,1);
        INSERT INTO episode_files(id,series_id,path) VALUES(3,7,'/tv/TV/pair.mkv');
        INSERT INTO episodes(id,series_id,season,number,title,episode_file_id) VALUES
          (7,7,0,1,'Special',NULL),(8,7,1,1,'A',3),(9,7,1,2,'B',3);
        UPDATE episodes SET images_json='[{\"coverType\":\"screenshot\",\"url\":\"https://example.test/still\"}]' WHERE id=8;
        INSERT INTO movie_metadata(id,tmdb_id,title,year) VALUES(81,777,'Film',2024),(82,888,'Catalog only',2025);
        UPDATE movie_metadata SET youtube_trailer_id='trailer',popularity=2.5,digital_release='2025-01-05T12:00:00Z' WHERE id=81;
        INSERT INTO root_folders(media_type,path) VALUES('movies','/films');
        INSERT INTO movies(id,metadata_id,path) VALUES(7,81,'/films/Animation/Film');
        INSERT INTO movie_files(id,movie_id,path,edition) VALUES(3,7,'/films/Animation/Film/film.mkv','Extended');
        INSERT INTO file_metadata(media_type,episode_file_id,movie_file_id,quality_id,languages_json,size,season_number)
          VALUES('tv',3,NULL,2,'[9]',120,1),('movies',NULL,3,2,'[1]',220,NULL);
        INSERT INTO quality_profiles(id,media_type,name) VALUES(31,'tv','Shows'),(32,'movies','Films');
        INSERT INTO quality_profile_items(profile_id,media_type,quality_id,position,allowed)
          VALUES(31,'tv',2,0,1),(32,'movies',2,0,1);
        INSERT INTO quality_profile_policies(profile_id,media_type,upgrade_allowed,cutoff_quality_id,min_format_score,cutoff_format_score,min_upgrade_format_score,language_id)
          VALUES(31,'tv',1,2,0,0,1,NULL),(32,'movies',0,2,0,0,1,9);
        INSERT INTO library_settings(media_type,series_id,movie_id,quality_profile_id,minimum_availability)
          VALUES('tv',7,NULL,31,NULL),('movies',NULL,7,32,'in_cinemas');
    ").await?;
    conn.execute_batch("UPDATE library_settings SET series_type='standard',season_folder=0 WHERE media_type='tv';
        UPDATE naming_settings SET rename_enabled=1,standard_episode_format='{Series Title} - S{season:00}E{episode:00}',series_folder_format='{Series Title}',multi_episode_style=4,revision=revision+1 WHERE domain='tv';
        UPDATE naming_settings SET rename_enabled=1,standard_movie_format='{Movie Title} ({Release Year})',movie_folder_format='{Movie Title} ({Release Year})',revision=revision+1 WHERE domain='movies';").await?;
    conn.execute_batch(
        r#"UPDATE file_metadata SET original_release_title='Example.REPACK',indexer_flags=4,
            media_info_json='{"video_format":"HEVC","audio_format":"AAC"}',
            release_type=CASE WHEN media_type='tv' THEN 2 END;
        INSERT INTO custom_formats(id,media_type,name,include_when_renaming,specification_version,specifications_json)
          SELECT id,media_type,'Repack',0,1,'[{"name":"Repack","required":false,"negate":false,"condition":{"kind":"release_title","pattern":"REPACK"}}]'
          FROM quality_profiles WHERE id IN (31,32);
        INSERT INTO quality_profile_format_scores VALUES(31,31,'tv',75),(32,32,'movies',90);"#,
    )
    .await?;
    let router = Router::new()
        .nest("/sonarr", v3::router(db.clone(), MediaDomain::Tv))
        .nest("/radarr", v3::router(db.clone(), MediaDomain::Movies));
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let (app, resource, external, owner, files, profile, title, foreign) = if tv {
        (
            "sonarr",
            "series",
            "tvdbId",
            "seriesId",
            "episodefile",
            31,
            "TV",
            "movie",
        )
    } else {
        (
            "radarr",
            "movie",
            "tmdbId",
            "movieId",
            "moviefile",
            32,
            "Film",
            "series",
        )
    };
    let base = format!("http://{}/{app}/api/v3", socket.local_addr()?);
    let _server = Listener(tokio::spawn(async move {
        axum::serve(socket, router).await.unwrap()
    }));
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .no_proxy()
        .build()?;
    let url = |route: &str| format!("{base}/{route}");
    {
        let _guard = ROOT_FIXTURES.lock().await;
        let root = sandbox.0.join("root");
        std::fs::create_dir(&root)?;
        let marker = root.join("keep.mkv");
        std::fs::write(&marker, b"preserve")?;
        let roots = url("rootfolder");
        let declaration = json!({"path":root});
        write(client.post(&roots), json!({"path":"relative"}), 400).await;
        for body in [
            json!({"path":root,"qualityProfileId":31}),
            json!({"path":root,"accessible":true}),
            json!({"path":root,"id":7}),
        ] {
            write(client.post(&roots), body, 400).await;
        }
        let created = write(client.post(&roots), declaration.clone(), 201).await;
        assert_eq!(created["path"], declaration["path"]);
        assert_eq!(created["accessible"], true);
        let broken = sandbox.0.join("broken");
        std::fs::create_dir(&broken)?;
        let second = write(client.post(&roots), json!({"path":broken}), 201).await;
        use std::os::unix::ffi::OsStrExt;
        let invalid = std::ffi::OsStr::from_bytes(b"\xff");
        std::fs::create_dir(broken.join(invalid))?;
        let detail = format!("{roots}/{}", second["id"]);
        let failed = response(&client, &detail, 200).await;
        assert_eq!(failed["accessible"], false);
        assert_eq!(failed["path"], second["path"]);
        assert!(failed["freeSpace"].is_null() && failed["unmappedFolders"].is_null());
        let roots_before = response(&client, &roots, 200).await;
        assert!(
            roots_before
                .as_array()
                .unwrap()
                .iter()
                .any(|entry| entry["id"] == created["id"] && entry["accessible"] == true)
        );
        assert!(roots_before.as_array().unwrap().contains(&failed));
        assert_eq!(client.delete(&detail).send().await?.status(), 200);
        response(&client, &format!("{roots}?media_type=tv"), 400).await;
        let movie_marker = root.join("film.mk3d");
        std::fs::write(&movie_marker, b"movie fixture")?;
        let link = root.join("symlink.mkv");
        std::os::unix::fs::symlink(&marker, &link)?;
        let mut listing = reqwest::Url::parse(&url("filesystem"))?;
        listing
            .query_pairs_mut()
            .append_pair("path", root.to_str().unwrap())
            .append_pair("includeFiles", "true")
            .append_pair("allowFoldersWithoutTrailingSlashes", "true");
        let tree = response(&client, listing.as_str(), 200).await;
        assert_eq!(tree["files"].as_array().unwrap().len(), 2);
        assert!(tree["files"][0]["lastModified"].is_string());
        let mut classify = reqwest::Url::parse(&url("filesystem/type"))?;
        classify
            .query_pairs_mut()
            .append_pair("path", marker.to_str().unwrap());
        assert_eq!(
            response(&client, classify.as_str(), 200).await,
            json!({"type":"file"})
        );
        classify
            .query_pairs_mut()
            .append_pair("path", root.to_str().unwrap());
        response(&client, classify.as_str(), 400).await;
        let mut media = reqwest::Url::parse(&url("filesystem/mediafiles"))?;
        media
            .query_pairs_mut()
            .append_pair("path", root.to_str().unwrap());
        let found = response(&client, media.as_str(), 200).await;
        assert_eq!(found.as_array().unwrap().len(), if tv { 1 } else { 2 });
        assert!(
            found
                .as_array()
                .unwrap()
                .iter()
                .any(|row| row["relativePath"] == "keep.mkv")
        );
        media.query_pairs_mut().append_pair("media_type", "movies");
        response(&client, media.as_str(), 400).await;
        response(&client, &url("filesystem?path=relative"), 400).await;
        std::fs::remove_file(&link)?;
        std::fs::remove_file(&movie_marker)?;
        let id = created["id"].as_i64().unwrap();
        let wrong_app = if tv { "radarr" } else { "sonarr" };
        let wrong = base.replace(app, wrong_app);
        let detail = format!("{roots}/{id}");
        write(client.post(&roots), declaration, 409).await;
        assert_eq!(
            client
                .delete(format!("{wrong}/rootfolder/{id}"))
                .send()
                .await?
                .status(),
            404
        );
        assert_eq!(response(&client, &detail, 200).await["id"], id);
        // This route has no parameters, so none of them can reach the files below the root.
        assert_eq!(
            client
                .delete(format!("{detail}?deleteFiles=true"))
                .send()
                .await?
                .status(),
            200
        );
        response(&client, &detail, 404).await;
        assert_eq!(std::fs::read(&marker)?, b"preserve");
    }
    let item = response(&client, &url(&format!("{resource}/7")), 200).await;
    assert_eq!(item["title"], title);
    assert_eq!(item["qualityProfileId"], profile);
    assert_eq!(item[external], 777);
    assert_eq!(response(&client, &url(resource), 200).await, json!([item]));
    assert_eq!(
        response(&client, &url(&format!("{resource}?{external}=777")), 200).await,
        json!([item])
    );
    assert_eq!(
        response(&client, &url(&format!("{resource}?{external}=888")), 200).await,
        json!([])
    );
    let folder = response(&client, &url(&format!("{resource}/7/folder")), 200).await;
    assert_eq!(folder["folder"], if tv { "TV" } else { "Film (2024)" });
    response(
        &client,
        &url(&format!("{resource}/7/folder?moveFiles=true")),
        400,
    )
    .await;
    response(&client, &url(&format!("{resource}/99/folder")), 404).await;
    let plan = response(&client, &url(&format!("rename?{owner}=7")), 200).await;
    assert_eq!(plan.as_array().unwrap().len(), 1);
    let row = &plan[0];
    assert_eq!(row[owner], 7);
    assert_eq!(row[if tv { "episodeFileId" } else { "movieFileId" }], 3);
    assert_eq!(
        row["existingPath"],
        if tv { "pair.mkv" } else { "film.mkv" }
    );
    assert_eq!(
        row["newPath"],
        if tv {
            "TV - S01E01-02.mkv"
        } else {
            "Film (2024).mkv"
        }
    );
    if tv {
        response(&client, &url("rename?movieId=7"), 400).await;
        assert_eq!(row["episodeNumbers"], json!([1, 2]));
        assert_eq!(
            response(&client, &url("rename/bulk?seriesIds=7"), 200).await,
            plan
        );
        response(&client, &url("rename/bulk?seriesIds=7,7"), 400).await;
        // A file no episode is linked to cannot be named, and does not hide the others.
        conn.execute(
            "INSERT INTO episode_files(id,series_id,path) VALUES(33,7,'/tv/TV/loose.mkv')",
            (),
        )
        .await?;
        assert_eq!(
            response(&client, &url("rename?seriesId=7"), 200).await,
            plan
        );
        conn.execute("DELETE FROM episode_files WHERE id=33", ())
            .await?;
        assert_eq!(
            response(&client, &url("rename?seriesId=7&seasonNumber=0"), 200).await,
            json!([])
        );
    } else {
        response(&client, &url("rename?seriesId=7"), 400).await;
        conn.execute_batch(
            "INSERT INTO movies(id,metadata_id,path) VALUES(88,82,'/films/Second');
            INSERT INTO movie_files(id,movie_id,path) VALUES(89,88,'/films/Second/second.mkv');",
        )
        .await?;
        let plans = response(&client, &url("rename?movieId=7&movieId=88"), 200).await;
        assert_eq!(plans.as_array().unwrap().len(), 2);
        assert!(
            plans
                .as_array()
                .unwrap()
                .iter()
                .any(|row| row["movieFileId"] == 89)
        );
        conn.execute_batch("DELETE FROM movie_files WHERE id=89; DELETE FROM movies WHERE id=88;")
            .await?;
    }
    let file = response(&client, &url(&format!("{files}/3")), 200).await;
    assert_eq!(file[owner], 7);
    assert_eq!(file["sceneName"], "Example.REPACK");
    assert_eq!(file["mediaInfo"]["videoCodec"], "HEVC");
    assert_eq!(file["mediaInfo"]["audioCodec"], "AAC");
    assert_eq!(file["indexerFlags"], 4);
    if tv {
        assert_eq!(file["releaseType"], 2);
    } else {
        assert!(file.get("releaseType").is_none());
    }
    assert_eq!(
        file["customFormats"],
        json!([{"id":profile,"name":"Repack"}])
    );
    assert_eq!(file["customFormatScore"], if tv { 75 } else { 90 });
    assert_eq!(file["quality"]["quality"]["id"], 2);
    assert_eq!(
        file["languages"][0]["name"],
        if tv { "Icelandic" } else { "English" }
    );
    assert_eq!(
        response(&client, &url(&format!("{files}?{owner}=7")), 200).await,
        json!([file])
    );
    let ids = if tv { "episodeFileIds" } else { "movieFileIds" };
    assert_eq!(
        response(&client, &url(&format!("{files}?{ids}=3&{ids}=9")), 200).await,
        json!([file])
    );
    if tv {
        assert_eq!(item["tvMazeId"], 99);
        assert_eq!(item["tvRageId"], 77);
        assert_eq!(item["airTime"], "18:00");
        assert_eq!(item["folder"], "TV");
    } else {
        assert_eq!(item["youTubeTrailerId"], "trailer");
        assert_eq!(item["popularity"], 2.5);
        assert_eq!(item["rootFolderPath"], "/films");
        assert_eq!(item["statistics"]["movieFileCount"], 1);
    }
    if tv {
        assert_eq!(item["seasons"][0]["seasonNumber"], 0);
        assert_eq!(item["seasons"][0]["monitored"], false);
        assert_eq!(item["statistics"]["totalEpisodeCount"], 3);
        let special = response(&client, &url("episode/7"), 200).await;
        assert_eq!(special["hasFile"], false);
        assert_eq!(special["episodeFileId"], 0);
        assert_eq!(special["series"], item);
        assert_eq!(special.get("episodeFile"), Some(&Value::Null));
        assert_eq!(special["images"], json!([]));
        let plain = response(&client, &url("episode?seriesId=7&seasonNumber=0"), 200).await;
        assert_eq!(plain[0]["id"], 7);
        for field in ["series", "episodeFile", "images"] {
            assert!(plain[0].get(field).is_none());
        }
        let pair = response(&client, &url("episode?episodeFileId=3"), 200).await;
        assert_eq!(pair.as_array().unwrap().len(), 2);
        assert_eq!(
            response(&client, &url("episode?episodeIds=8&episodeIds=9"), 200).await,
            pair
        );
        let included = response(
            &client,
            &url("episode?seriesId=7&seasonNumber=1&includeSeries=true&includeEpisodeFile=true"),
            200,
        )
        .await;
        assert_eq!(included[0]["series"], item);
        assert!(included[0].get("images").is_none());
        let detail = response(&client, &url("episode/8"), 200).await;
        assert_eq!(detail["series"], item);
        assert_eq!(detail["episodeFile"], file);
        assert_eq!(
            detail["images"],
            json!([{"coverType":"screenshot","url":"https://example.test/still"}])
        );
        for flag in ["true", "false"] {
            let route = format!("episode/8?includeSeries={flag}");
            assert_eq!(response(&client, &url(&route), 200).await, detail);
        }
        assert_eq!(included[1]["episodeFile"], file);
        for route in [
            "episode",
            "episode?seasonNumber=1",
            "episode?seriesId=7&episodeIds=8",
            "episode?episodeIds=8,8",
            "episode/8?includeSeries=invalid",
            "episode/8?includeSeries=true&includeSeries=false",
            "episodefile?movieId=7",
        ] {
            response(&client, &url(route), 400).await;
        }
    } else {
        assert_eq!(item["minimumAvailability"], "inCinemas");
        assert_eq!(item["digitalRelease"], "2025-01-05T12:00:00Z");
        assert!(item.get("physicalRelease").is_none());
        assert_eq!(item["movieFileId"], 3);
        assert_eq!(item["movieFile"], file);
        assert_eq!(file["edition"], "Extended");
        response(&client, &url("moviefile?seriesId=7"), 400).await;
        conn.execute_batch("INSERT INTO movie_alternative_titles(metadata_id,title) VALUES(81,'Other Film'),(82,'Catalog Alias');").await?;
        let aliases = response(&client, &url("alttitle?movieId=7"), 200).await;
        assert_eq!(aliases[0]["movieMetadataId"], 81);
        assert_eq!(aliases[0]["cleanTitle"], "otherfilm");
        let alias = url(&format!("alttitle/{}", aliases[0]["id"]));
        assert_eq!(response(&client, &alias, 200).await, aliases[0]);
        assert_eq!(
            response(&client, &url("alttitle?movieMetadataId=82"), 200).await[0]["title"],
            "Catalog Alias"
        );
        assert_eq!(
            response(&client, &url("alttitle?movieId=7&movieMetadataId=82"), 200).await[0]["title"],
            "Catalog Alias"
        );
        // Refresh replaces rows. A retired ID must never resolve to a different title.
        conn.execute_batch("DELETE FROM movie_alternative_titles WHERE metadata_id=81; INSERT INTO movie_alternative_titles(metadata_id,title) VALUES(81,'New Film');").await?;
        response(&client, &alias, 404).await;
        conn.execute_batch(
            "INSERT INTO movie_alternative_titles(metadata_id,title) VALUES(81,'Other Film');",
        )
        .await?;
        assert_eq!(response(&client, &alias, 200).await, aliases[0]);
    }
    let one = url(&format!("{files}/3"));
    let mut edited = file.clone();
    edited["releaseGroup"] = json!("Revised");
    // The movie reference answers an accepted file update with 202.
    assert_eq!(
        write(client.put(&one), edited.clone(), if tv { 200 } else { 202 }).await,
        edited
    );
    write(
        client.put(&one),
        json!({"path":"/other","releaseGroup":"no"}),
        400,
    )
    .await;
    let editor = url(&format!("{files}/editor"));
    // A missing second target must roll back the first metadata update.
    write(
        client.put(&editor),
        json!({(ids):[3,88],"releaseGroup":"no"}),
        404,
    )
    .await;
    assert_eq!(response(&client, &one, 200).await, edited);
    write(
        client.put(&editor),
        json!({(ids):[3],"releaseGroup":"Editor"}),
        200,
    )
    .await;
    assert_eq!(response(&client, &one, 200).await["releaseGroup"], "Editor");
    // Validation of the entire batch precedes saving even its first file.
    write(
        client.put(url(&format!("{files}/bulk"))),
        json!([{"id":3,"releaseGroup":"Uncommitted"},{"id":88,"releaseGroup":"Absent"}]),
        404,
    )
    .await;
    assert_eq!(response(&client, &one, 200).await["releaseGroup"], "Editor");
    write(
        client.put(url(&format!("{files}/bulk"))),
        json!([{"id":3,"releaseGroup":"Bulk"}]),
        200,
    )
    .await;
    assert_eq!(response(&client, &one, 200).await["releaseGroup"], "Bulk");
    // Field-shape validation: languages must be null or an array of {id},
    // quality needs a quality id, and edition is a movie-only field.
    write(
        client.put(&editor),
        json!({(ids):[3],"languages":"english"}),
        400,
    )
    .await;
    write(
        client.put(&editor),
        json!({(ids):[3],"languages":[{"name":"English"}]}),
        400,
    )
    .await;
    write(
        client.put(&editor),
        json!({(ids):[3],"quality":{"revision":null}}),
        400,
    )
    .await;
    if tv {
        write(
            client.put(&editor),
            json!({(ids):[3],"edition":"Special"}),
            400,
        )
        .await;
    } else {
        write(
            client.put(&editor),
            json!({(ids):[3],"edition":"Special"}),
            200,
        )
        .await;
        assert_eq!(response(&client, &one, 200).await["edition"], "Special");
    }
    // The reference ignores parameters it does not declare, and clients depend on that.
    assert_eq!(
        response(&client, &url(&format!("{resource}?mediaType=movies")), 200).await,
        response(&client, &url(resource), 200).await
    );
    for route in [files, &format!("{resource}/2147483648")] {
        response(&client, &url(route), 400).await;
    }
    for route in [resource, files] {
        response(&client, &url(&format!("{route}/99")), 404).await;
    }
    assert_eq!(client.get(url(foreign)).send().await?.status(), 404);
    // The POST contract now exists. Invalid bodies still must not create a record.
    write(client.post(url(resource)), json!({}), 400).await;
    let mut new = json!({"path":format!("/media/{resource}/Extra"),"title":"Extra","qualityProfileId":profile,"monitored":true});
    new[external] = json!(889);
    if tv {
        new["seasons"] = json!([{"seasonNumber":1,"monitored":true}]);
    }
    let mut added = write(client.post(url(resource)), new.clone(), 201).await;
    assert_eq!(added["title"], "Extra");
    // A duplicate is the validation failure clients show, no longer a bare conflict (#335).
    let duplicate = write(client.post(url(resource)), new, 400).await;
    assert_eq!(duplicate[0]["propertyName"], external);
    let new_id = added["id"].as_i64().unwrap();
    let detail = url(&format!("{resource}/{new_id}"));
    added["monitored"] = json!(false);
    let updated = write(client.put(&detail), added, 202).await;
    assert_eq!(updated["monitored"], false);
    if tv {
        // An unset season-folder choice is still a boolean on the wire, and writing the resource
        // back does not turn it into a choice.
        conn.execute(
            "UPDATE library_settings SET season_folder=NULL WHERE series_id=?",
            [new_id],
        )
        .await?;
        let mut unset = response(&client, &detail, 200).await;
        assert_eq!(unset["seasonFolder"], false);
        unset["monitored"] = json!(true);
        write(client.put(&detail), unset, 202).await;
        let mut rows = conn
            .query(
                "SELECT count(*) FROM library_settings WHERE series_id=? AND season_folder IS NULL",
                [new_id],
            )
            .await?;
        assert_eq!(rows.next().await?.unwrap().get::<i64>(0)?, 1);
        drop(rows);
        write(client.put(&detail), json!({"seasonFolder":false}), 202).await;
        let mut rows = conn
            .query(
                "SELECT count(*) FROM library_settings WHERE series_id=? AND season_folder=0",
                [new_id],
            )
            .await?;
        assert_eq!(
            rows.next().await?.unwrap().get::<i64>(0)?,
            1,
            "an explicit false is saved"
        );
        drop(rows);
        write(client.put(&detail), json!({"monitored":false}), 202).await;
    }
    write(client.put(&detail), json!({"id":7,"monitored":true}), 400).await;
    write(
        client.put(format!("{detail}?moveFiles=true")),
        json!({"monitored":true}),
        400,
    )
    .await;
    write(
        client.put(&detail),
        // An unknown root must not commit the monitoring change.
        json!({"path":"/unrequested","monitored":true}),
        // The pinned clients read validation failures from a 400 array, never from a 422 (#398).
        400,
    )
    .await;
    assert_eq!(response(&client, &detail, 200).await["monitored"], false);
    let mut bulk = json!({"monitored":true});
    let key = if tv { "seriesIds" } else { "movieIds" };
    bulk[key] = json!([new_id, 99]);
    let editor = url(&format!("{resource}/editor"));
    write(client.put(&editor), bulk.clone(), 404).await;
    assert_eq!(response(&client, &detail, 200).await["monitored"], false);
    bulk[key] = json!([new_id, 7]);
    let edited = write(client.put(&editor), bulk, if tv { 202 } else { 200 }).await;
    assert_eq!(edited.as_array().unwrap().len(), 2);
    assert_eq!(response(&client, &detail, 200).await["monitored"], true);
    if tv {
        let pass = url("seasonpass");
        write(client.post(&pass), json!({"series":[{"id":7,"seasons":[{"seasonNumber":1,"monitored":true,"statistics":{}}]}],"monitoringOptions":{"ignoreEpisodesWithFiles":true}}), 202).await;
        assert_eq!(
            response(&client, &url("episode/8"), 200).await["monitored"],
            false
        );
        write(
            client.post(&pass),
            json!({"series":[{"id":7}],"monitoringOptions":{}}),
            202,
        )
        .await;
        assert_eq!(
            response(&client, &url("episode/8"), 200).await["monitored"],
            true
        );
        // A missing second series must roll back the first series and its episodes.
        write(
            client.post(&pass),
            json!({"series":[{"id":7},{"id":99}],"monitoringOptions":{"monitor":"none"}}),
            404,
        )
        .await;
        assert_eq!(
            response(&client, &url("episode/8"), 200).await["monitored"],
            true
        );
        write(
            client.post(&pass),
            json!({"series":[{"id":7}],"monitoringOptions":{"monitor":"unsupported"}}),
            400,
        )
        .await;
        assert_eq!(write(client.post(&pass),json!({"series":[{"id":7,"monitored":true}],"monitoringOptions":{"monitor":"none"}}),202).await,json!({}));
        assert_eq!(
            response(&client, &url("series/7"), 200).await["monitored"],
            false
        );
        assert_eq!(
            response(&client, &url("episode/8"), 200).await["monitored"],
            false
        );
        write(client.post(&pass),json!({"series":[{"id":7,"monitored":true,"seasons":[{"seasonNumber":1,"monitored":true}]},{"id":new_id,"monitored":false}]}),202).await;
        assert_eq!(response(&client, &detail, 200).await["monitored"], false);
        assert_eq!(
            response(&client, &url("episode/8"), 200).await["monitored"],
            true
        );
        // A preset runs after season edits. A bad season must still reject the whole request.
        for (mode, season, status, expected) in [
            ("none", 99, 404, true),
            ("none", 1, 202, false),
            ("all", 1, 202, true),
        ] {
            write(client.post(&pass), json!({"series":[{"id":7,"monitored":true,"seasons":[{"seasonNumber":season,"monitored":!expected}]}],"monitoringOptions":{"monitor":mode}}), status).await;
            let series = response(&client, &url("series/7"), 200).await;
            assert_eq!(series["monitored"], expected);
            assert_eq!(
                series["seasons"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|s| s["seasonNumber"] == 1)
                    .unwrap()["monitored"],
                expected
            );
            assert_eq!(
                response(&client, &url("episode/8"), 200).await["monitored"],
                expected
            );
        }
        let batch = url("episode/monitor");
        write(
            client.put(&batch),
            json!({"episodeIds":[8,99],"monitored":false}),
            404,
        )
        .await;
        assert_eq!(
            response(&client, &url("episode/8"), 200).await["monitored"],
            true
        );
        let pair = write(
            client.put(&batch),
            json!({"episodeIds":[8,9],"monitored":false}),
            200,
        )
        .await;
        assert_eq!(pair[1]["monitored"], false);
        write(
            client.put(url("episode/8")),
            json!({"id":9,"monitored":true}),
            400,
        )
        .await;
        assert_eq!(
            response(&client, &url("episode/8"), 200).await["monitored"],
            false
        );
        let single = write(
            client.put(url("episode/8")),
            json!({"id":8,"monitored":true}),
            200,
        )
        .await;
        assert_eq!(single["monitored"], true);
        assert_eq!(
            response(&client, &url("episode/9"), 200).await["monitored"],
            false
        );
    }
    let (refresh, foreign_refresh, other_app) = if tv {
        (
            json!({"name":"RefreshSeries","seriesId":7}),
            json!({"name":"RefreshMovie","movieIds":[7]}),
            "radarr",
        )
    } else {
        (
            json!({"name":"RefreshMovie","movieIds":[7]}),
            json!({"name":"RefreshSeries","seriesId":7}),
            "sonarr",
        )
    };
    let commands = url("command");
    write(client.post(&commands), foreign_refresh, 400).await;
    assert_eq!(response(&client, &commands, 200).await, json!([]));
    let started = write(client.post(&commands), refresh.clone(), 201).await;
    let id = started["id"].as_i64().unwrap();
    assert!(id > 0);
    assert_eq!(started["status"], "queued");
    assert_eq!(started["name"], refresh["name"]);
    assert_eq!(
        write(client.post(&commands), refresh.clone(), 201).await,
        started
    );
    assert_eq!(response(&client, &commands, 200).await, json!([started]));
    let one = format!("{commands}/{id}");
    let foreign = one.replace(&format!("/{app}/"), &format!("/{other_app}/"));
    response(&client, &foreign, 404).await;
    assert_eq!(client.delete(&foreign).send().await?.status(), 404);
    assert_eq!(response(&client, &one, 200).await, started);
    assert_eq!(client.delete(&one).send().await?.status(), 200);
    assert_eq!(response(&client, &one, 200).await["status"], "cancelled");
    let next = write(client.post(&commands), refresh, 201).await;
    assert_ne!(next["id"], id);
    assert_eq!(response(&client, &one, 200).await["status"], "cancelled");
    let batch = url(&format!("{resource}/import"));
    let first = json!({"path":format!("/media/{resource}/First"),"title":"First",(external):991,"qualityProfileId":profile});
    let second = json!({"path":format!("/media/{resource}/Second"),"title":"Second",(external):992,"qualityProfileId":profile});
    // Repeating the first item causes a conflict inside the transaction.
    // The subsequent valid batch must still be able to add the first item.
    write(client.post(&batch), json!([first, first]), 409).await;
    let imported = write(client.post(&batch), json!([first, second]), 200).await;
    assert_eq!(imported.as_array().unwrap().len(), 2);
    assert_eq!(imported[0][external], 991);
    assert_eq!(imported[1][external], 992);
    let first_id = imported[0]["id"].as_i64().unwrap();
    let second_id = imported[1]["id"].as_i64().unwrap();
    // Each import queues a refresh (#405), and a title cannot be removed while one is active.
    for command in response(&client, &commands, 200).await.as_array().unwrap() {
        if command["status"] == "queued" {
            let path = format!("{commands}/{}", command["id"]);
            assert_eq!(client.delete(&path).send().await?.status(), 200);
        }
    }
    let first_path = url(&format!("{resource}/{first_id}"));
    let second_path = url(&format!("{resource}/{second_id}"));
    let editor = url(&format!("{resource}/editor"));
    // A flag that is neither true nor false is refused before anything is removed (#379).
    write(
        client.delete(&editor),
        json!({(key):[first_id,second_id],"deleteFiles":"yes"}),
        400,
    )
    .await;
    assert_eq!(response(&client, &first_path, 200).await[external], 991);
    assert_eq!(response(&client, &second_path, 200).await[external], 992);
    write(
        client.delete(&editor),
        json!({(key):[first_id],"deleteFiles":false}),
        200,
    )
    .await;
    response(&client, &first_path, 404).await;
    assert_eq!(response(&client, &second_path, 200).await[external], 992);
    assert_eq!(client.delete(&second_path).send().await?.status(), 200);
    response(&client, &second_path, 404).await;
    if tv {
        // Sonarr has no pinned ExtraFile controller. TV consumers use the native file route.
        assert_eq!(
            client
                .get(url("extrafile?seriesId=7"))
                .send()
                .await?
                .status(),
            404
        );
    } else {
        let _guard = ROOT_FIXTURES.lock().await;
        let folder = sandbox.0.join("sidecars");
        std::fs::create_dir(&folder)?;
        for name in [
            "film.mkv",
            "film.en.srt",
            "film.nfo",
            "unrelated.srt",
            "film.txt",
            "film.sfv",
        ] {
            std::fs::write(folder.join(name), b"fixture")?;
        }
        std::os::unix::fs::symlink(folder.join("film.en.srt"), folder.join("film.link.srt"))?;
        conn.execute(
            "INSERT INTO movies(id,metadata_id,path) VALUES(999,82,?)",
            [folder.to_str().unwrap()],
        )
        .await?;
        conn.execute(
            "INSERT INTO movie_files(id,movie_id,path) VALUES(999,999,?)",
            [folder.join("film.mkv").to_str().unwrap()],
        )
        .await?;
        response(&client, &url("extrafile?seriesId=999"), 400).await;
        response(&client, &url("extrafile?movieId=998"), 404).await;
        let extras = response(&client, &url("extrafile?movieId=999"), 200).await;
        // The pinned subtitle inventory includes .txt. Checksums remain separate from subtitles.
        assert_eq!(extras.as_array().unwrap().len(), 4);
        assert!(
            extras
                .as_array()
                .unwrap()
                .iter()
                .any(|e| e["type"] == "subtitle"
                    && e["relativePath"] == "film.txt"
                    && e["extension"] == ".txt")
        );
        assert!(
            extras
                .as_array()
                .unwrap()
                .iter()
                .any(|e| e["type"] == "other" && e["relativePath"] == "film.sfv")
        );
        assert_eq!(
            response(&client, &url("extrafile?movieId=999"), 200).await,
            extras
        );
        assert!(
            extras
                .as_array()
                .unwrap()
                .iter()
                .any(|e| e["type"] == "subtitle"
                    && e["relativePath"] == "film.en.srt"
                    && e["languageTags"] == json!(["en"]))
        );
        assert!(
            extras
                .as_array()
                .unwrap()
                .iter()
                .any(|e| e["type"] == "metadata" && e["movieFileId"] == 999)
        );
    }
    Ok(())
}

mod collections;
mod covers;
mod covers_and_images;
mod credits;
mod facts;
mod failures;
mod file_deletion;
mod imports;
mod instants;
mod long_lists;
mod lookup;
mod manual;
