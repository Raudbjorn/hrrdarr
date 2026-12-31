//! Contract tests for Deliverable 4 V3 CAS & write fields:
//! - api.107/115: qualityprofile ETag/If-Match CAS + revision conflict + delete CAS
//! - api.124/132: tag ETag/If-Match CAS on PUT & DELETE + POST If-Match refusal
//! - api.053/063: config/mediamanagement setPermissionsLinux, chmodFolder, chownGroup, fileDate
//! - api.072/089: episodefile/moviefile sceneName GET/PUT single/bulk/editor + delete intent guard
//! - api.095/100: metadata consumer writes across all TV and Movie implementations
use super::*;

#[tokio::test]
async fn qualityprofile_and_tag_enforce_etag_if_match_cas_on_both_mounts() -> Result<(), Error> {
    let sandbox = Sandbox(std::env::temp_dir().join(format!("v3-cas-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir(&sandbox.0)?;
    let db = Arc::new(Database::open_local(sandbox.0.join("instance.db")).await?);
    let router = Router::new()
        .nest("/sonarr", v3::router(db.clone(), MediaDomain::Tv))
        .nest("/radarr", v3::router(db.clone(), MediaDomain::Movies));
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", socket.local_addr()?);
    let _server = Listener(tokio::spawn(async move {
        axum::serve(socket, router).await.unwrap()
    }));
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .no_proxy()
        .build()?;

    for app in ["sonarr", "radarr"] {
        let api = format!("{base}/{app}/api/v3");

        // --- Tag CAS (api.124/132) ---
        let tags = format!("{api}/tag");
        // POST with If-Match must be refused with 412.
        let bad_post = client
            .post(&tags)
            .header("if-match", "\"stale\"")
            .header("content-type", "application/json")
            .body(json!({"label":"alpha"}).to_string())
            .send()
            .await?;
        assert_eq!(bad_post.status(), 412);

        let created = client
            .post(&tags)
            .header("content-type", "application/json")
            .body(json!({"label":"alpha"}).to_string())
            .send()
            .await?;
        assert_eq!(created.status(), 201);
        let etag1 = created.headers()["etag"].to_str()?.to_owned();
        let tag_body: Value = serde_json::from_slice(&created.bytes().await?)?;
        let tid = tag_body["id"].as_i64().unwrap();
        let one = format!("{tags}/{tid}");

        let get_res = client.get(&one).send().await?;
        assert_eq!(get_res.status(), 200);
        assert_eq!(get_res.headers()["etag"].to_str()?, etag1);

        // Wrong If-Match -> 412.
        let stale_put = client
            .put(&one)
            .header("if-match", "\"wrong-etag\"")
            .header("content-type", "application/json")
            .body(json!({"id":tid,"label":"beta"}).to_string())
            .send()
            .await?;
        assert_eq!(stale_put.status(), 412);

        // Matching If-Match -> 202 + rotated ETag.
        let good_put = client
            .put(&one)
            .header("if-match", &etag1)
            .header("content-type", "application/json")
            .body(json!({"id":tid,"label":"beta"}).to_string())
            .send()
            .await?;
        assert_eq!(good_put.status(), 202);
        let etag2 = good_put.headers()["etag"].to_str()?.to_owned();
        assert_ne!(etag2, etag1);

        // Reusing etag1 after mutation -> 412 on both PUT and DELETE.
        let replay_stale = client
            .put(&one)
            .header("if-match", &etag1)
            .header("content-type", "application/json")
            .body(json!({"id":tid,"label":"gamma"}).to_string())
            .send()
            .await?;
        assert_eq!(replay_stale.status(), 412);
        assert_eq!(
            client
                .delete(&one)
                .header("if-match", &etag1)
                .send()
                .await?
                .status(),
            412
        );
        // Current etag2 succeeds on DELETE.
        assert_eq!(
            client
                .delete(&one)
                .header("if-match", &etag2)
                .send()
                .await?
                .status(),
            200
        );

        // --- Quality Profile CAS (api.107/115) ---
        let profiles = format!("{api}/qualityprofile");
        let mut draft = response(&client, &format!("{profiles}/schema"), 200).await;
        draft["name"] = json!("CAS Profile");
        let first_group = draft["items"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|i| i.get("id").is_some())
            .unwrap();
        first_group["allowed"] = json!(true);
        let cutoff = first_group["id"].clone();
        draft["cutoff"] = cutoff;

        assert_eq!(
            client
                .post(&profiles)
                .header("if-match", "\"nope\"")
                .header("content-type", "application/json")
                .body(draft.to_string())
                .send()
                .await?
                .status(),
            412
        );
        let p_created = client
            .post(&profiles)
            .header("content-type", "application/json")
            .body(draft.to_string())
            .send()
            .await?;
        assert_eq!(p_created.status(), 201);
        let p_etag1 = p_created.headers()["etag"].to_str()?.to_owned();
        let mut p_body: Value = serde_json::from_slice(&p_created.bytes().await?)?;
        let pid = p_body["id"].as_i64().unwrap();
        let p_one = format!("{profiles}/{pid}");

        let p_get = client.get(&p_one).send().await?;
        assert_eq!(p_get.status(), 200);
        assert_eq!(p_get.headers()["etag"].to_str()?, p_etag1);

        // Stale body `revision` field -> 409 Conflict.
        let mut bad_rev = p_body.clone();
        bad_rev["revision"] = json!("00000000000000000000000000000000");
        write(client.put(&p_one), bad_rev, 409).await;

        // Stale If-Match -> 412.
        p_body["name"] = json!("CAS Profile v2");
        assert_eq!(
            client
                .put(&p_one)
                .header("if-match", "\"stale\"")
                .header("content-type", "application/json")
                .body(p_body.to_string())
                .send()
                .await?
                .status(),
            412
        );

        // Matching If-Match -> 202 + rotated ETag.
        let p_put = client
            .put(&p_one)
            .header("if-match", &p_etag1)
            .header("content-type", "application/json")
            .body(p_body.to_string())
            .send()
            .await?;
        assert_eq!(p_put.status(), 202);
        let p_etag2 = p_put.headers()["etag"].to_str()?.to_owned();
        assert_ne!(p_etag2, p_etag1);

        // Stale If-Match on DELETE -> 412; fresh If-Match -> 200.
        assert_eq!(
            client
                .delete(&p_one)
                .header("if-match", &p_etag1)
                .send()
                .await?
                .status(),
            412
        );
        assert_eq!(
            client
                .delete(&p_one)
                .header("if-match", &p_etag2)
                .send()
                .await?
                .status(),
            200
        );
    }
    Ok(())
}

#[tokio::test]
async fn mediamanagement_permissions_file_date_and_file_scene_name_contracts() -> Result<(), Error>
{
    let sandbox = Sandbox(std::env::temp_dir().join(format!("v3-writes-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir(&sandbox.0)?;
    let db = Arc::new(Database::open_local(sandbox.0.join("instance.db")).await?);
    let c = db.connect().await?;
    c.execute_batch(
        "INSERT INTO series(id,tvdb_id,title,year,path) VALUES(7,701,'Show',2022,'/tv/Show');
         INSERT INTO seasons(series_id,number,monitored) VALUES(7,1,1);
         INSERT INTO episode_files(id,series_id,path) VALUES(10,7,'/tv/Show/e1.mkv'),(11,7,'/tv/Show/e2.mkv');
         INSERT INTO episodes(id,series_id,season,number,title,episode_file_id) VALUES(1,7,1,1,'E1',10),(2,7,1,2,'E2',11);
         INSERT INTO movie_metadata(id,tmdb_id,title,year) VALUES(81,801,'Film',2024),(82,802,'Film2',2025);
         INSERT INTO movies(id,metadata_id,path) VALUES(7,81,'/mv/Film'),(8,82,'/mv/Film2');
         INSERT INTO movie_files(id,movie_id,path) VALUES(10,7,'/mv/Film/f1.mkv'),(11,8,'/mv/Film2/f2.mkv');
         INSERT INTO file_metadata(media_type,episode_file_id,movie_file_id,quality_id,languages_json,size,season_number)
           VALUES('tv',10,NULL,4,'[1]',100,1),('tv',11,NULL,4,'[1]',100,1),
                 ('movies',NULL,10,7,'[1]',200,NULL),('movies',NULL,11,7,'[1]',200,NULL);",
    )
    .await?;

    let router = Router::new()
        .nest("/sonarr", v3::router(db.clone(), MediaDomain::Tv))
        .nest("/radarr", v3::router(db.clone(), MediaDomain::Movies));
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", socket.local_addr()?);
    let _server = Listener(tokio::spawn(async move {
        axum::serve(socket, router).await.unwrap()
    }));
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .no_proxy()
        .build()?;

    // 1. Media management config fields (api.053/063).
    for (app, media, valid_dates, wrong_date) in [
        ("sonarr", "tv", ["localAirDate", "utcAirDate"], "cinemas"),
        ("radarr", "movies", ["cinemas", "release"], "localAirDate"),
    ] {
        let url = format!("{base}/{app}/api/v3/config/mediamanagement");
        let key = if app == "sonarr" {
            "autoUnmonitorPreviouslyDownloadedEpisodes"
        } else {
            "autoUnmonitorPreviouslyDownloadedMovies"
        };
        let put = format!("{url}/1");
        let initial = response(&client, &url, 200).await;
        assert_eq!(initial["setPermissionsLinux"], false);
        assert_eq!(initial[key], false);
        assert_eq!(initial["chmodFolder"], "755");
        assert_eq!(initial["chownGroup"], "");
        assert_eq!(initial["fileDate"], "none");

        let rev_before: i64 = c
            .query(
                "SELECT revision FROM import_policies WHERE media_type=?",
                [media],
            )
            .await?
            .next()
            .await?
            .unwrap()
            .get(0)?;

        // Update all 4 fields with octal chmod and domain-valid fileDate.
        let saved = write(
            client.put(&put),
            json!({
                "setPermissionsLinux": true,
                "chmodFolder": "0775",
                "chownGroup": "media",
                "fileDate": valid_dates[0],
                (key): true
            }),
            202, // Both media management controllers return Accepted.
        )
        .await;
        assert_eq!(saved["setPermissionsLinux"], true);
        assert_eq!(saved["chmodFolder"], "0775");
        assert_eq!(saved["chownGroup"], "media");
        assert_eq!(saved["fileDate"], valid_dates[0]);
        assert_eq!(saved[key], true);

        let rev_after: i64 = c
            .query(
                "SELECT revision FROM import_policies WHERE media_type=?",
                [media],
            )
            .await?
            .next()
            .await?
            .unwrap()
            .get(0)?;
        assert_eq!(rev_after, rev_before + 1);

        // Numeric GID + second valid octal mode & fileDate, then clearing chownGroup via "".
        let numeric_gid = write(
            client.put(&put),
            json!({
                "chmodFolder": "750",
                "chownGroup": "1000",
                "fileDate": valid_dates[1]
            }),
            202, // Sparse media management saves also return Accepted.
        )
        .await;
        assert_eq!(numeric_gid["chmodFolder"], "750");
        assert_eq!(numeric_gid["chownGroup"], "1000");
        assert_eq!(numeric_gid["fileDate"], valid_dates[1]);

        // Clearing a group is another accepted media management edit.
        let cleared_group = write(client.put(&put), json!({"chownGroup": ""}), 202).await;
        assert_eq!(cleared_group["chownGroup"], "");

        // Cross-domain fileDate, non-octal/symbolic chmodFolder, and unsafe chownGroup are rejected with 400.
        for bad in [
            json!({"fileDate": wrong_date}),
            json!({"fileDate": "bogus"}),
            json!({"chmodFolder": "u=rwx,g=rx,o=rx"}),
            json!({"chmodFolder": "999"}),
            json!({"chmodFolder": "755;rm"}),
            json!({"chownGroup": "-bad"}),
            json!({"chownGroup": "bad/group"}),
            json!({"chownGroup": "bad$group"}),
            json!({"chownGroup": "bad;group"}),
            json!({"chownGroup": "user@host"}),
            json!({"chownGroup": "99999999999"}),
        ] {
            write(client.put(&put), bad, 400).await;
        }
    }

    // 2. Episode/Movie file `sceneName` GET & PUT (single, bulk, editor) + delete intent guard (api.072/089).
    for (app, file_route, ids_key) in [
        ("sonarr", "episodefile", "episodeFileIds"),
        ("radarr", "moviefile", "movieFileIds"),
    ] {
        let api = format!("{base}/{app}/api/v3");
        let f10 = format!("{api}/{file_route}/10");
        let before = response(&client, &f10, 200).await;
        assert!(before.get("sceneName").is_none());

        // Single-file sceneName-only edit.
        // Reasoning: upstream 6d353084 aligns moviefile PUT with Radarr's 202 Accepted status.
        let mut edit = before.clone();
        edit["sceneName"] = json!("Show.S01E01.1080p.WEB-DL-GROUP");
        let updated = write(
            client.put(&f10),
            edit,
            if app == "sonarr" { 200 } else { 202 },
        )
        .await;
        assert_eq!(updated["sceneName"], "Show.S01E01.1080p.WEB-DL-GROUP");

        // Embedded file projections carry sceneName too.
        if app == "sonarr" {
            let eps = response(
                &client,
                &format!("{api}/episode?seriesId=7&includeEpisodeFile=true"),
                200,
            )
            .await;
            assert_eq!(
                eps[0]["episodeFile"]["sceneName"],
                "Show.S01E01.1080p.WEB-DL-GROUP"
            );
        } else {
            let movie = response(&client, &format!("{api}/movie/7"), 200).await;
            assert_eq!(
                movie["movieFile"]["sceneName"],
                "Show.S01E01.1080p.WEB-DL-GROUP"
            );
        }

        // Combined bulk edit (sceneName + releaseGroup) across two files.
        write(
            client.put(format!("{api}/{file_route}/bulk")),
            json!([
                {"id":10,"sceneName":"Bulk.Scene.10","releaseGroup":"GRP10"},
                {"id":11,"sceneName":"Bulk.Scene.11"}
            ]),
            200,
        )
        .await;
        let r10 = response(&client, &f10, 200).await;
        let r11 = response(&client, &format!("{api}/{file_route}/11"), 200).await;
        assert_eq!(r10["sceneName"], "Bulk.Scene.10");
        assert_eq!(r10["releaseGroup"], "GRP10");
        assert_eq!(r11["sceneName"], "Bulk.Scene.11");

        // Editor clears sceneName via null across both files.
        write(
            client.put(format!("{api}/{file_route}/editor")),
            json!({ids_key:[10,11],"sceneName":null}),
            200,
        )
        .await;
        assert!(
            response(&client, &f10, 200)
                .await
                .get("sceneName")
                .is_none()
        );
        assert!(
            response(&client, &format!("{api}/{file_route}/11"), 200)
                .await
                .get("sceneName")
                .is_none()
        );

        // Whitespace-only, NUL byte, or oversized sceneName rejected with 400.
        write(client.put(&f10), json!({"id":10,"sceneName":"   "}), 400).await;
        write(
            client.put(&f10),
            json!({"id":10,"sceneName":"bad\0name"}),
            400,
        )
        .await;
        write(
            client.put(&f10),
            json!({"id":10,"sceneName":"a".repeat(4097)}),
            400,
        )
        .await;

        // Reasoning: upstream 6d353084 accepts parameterless V3 file DELETE matching Sonarr/Radarr,
        // while still refusing deleteFiles=false or invalid mode parameters with 400.
        assert_eq!(
            client
                .delete(format!("{f10}?deleteFiles=false"))
                .send()
                .await?
                .status(),
            400
        );
        assert_eq!(
            client
                .delete(format!("{f10}?mode=sideways"))
                .send()
                .await?
                .status(),
            400
        );
    }
    Ok(())
}

#[tokio::test]
async fn metadata_consumer_writes_cover_all_tv_and_movie_implementations() -> Result<(), Error> {
    let sandbox = Sandbox(std::env::temp_dir().join(format!("v3-meta-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir(&sandbox.0)?;
    let db = Arc::new(Database::open_local(sandbox.0.join("instance.db")).await?);
    let router = Router::new()
        .nest("/sonarr", v3::router(db.clone(), MediaDomain::Tv))
        .nest("/radarr", v3::router(db, MediaDomain::Movies));
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", socket.local_addr()?);
    let _server = Listener(tokio::spawn(async move {
        axum::serve(socket, router).await.unwrap()
    }));
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .no_proxy()
        .build()?;

    for (app, tv, expected_impls) in [
        (
            "sonarr",
            true,
            vec![
                "PlexMetadata",
                "RoksboxMetadata",
                "WdtvMetadata",
                "XbmcMetadata",
            ],
        ),
        (
            "radarr",
            false,
            vec![
                "MediaBrowserMetadata",
                "RoksboxMetadata",
                "WdtvMetadata",
                "XbmcMetadata",
            ],
        ),
    ] {
        let meta = format!("{base}/{app}/api/v3/metadata");
        let schema = response(&client, &format!("{meta}/schema"), 200).await;
        let mut schema_impls: Vec<&str> = schema
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["implementation"].as_str().unwrap())
            .collect();
        schema_impls.sort_unstable();
        assert_eq!(schema_impls, expected_impls);

        let list = response(&client, &meta, 200).await;
        assert_eq!(list.as_array().unwrap().len(), 4);
        for item in list.as_array().unwrap() {
            let id = item["id"].as_i64().unwrap();
            let detail = format!("{meta}/{id}");
            let mut enabled = item.clone();
            enabled["enable"] = json!(true);
            // Flip the first boolean field on each consumer to verify write persistence.
            if let Some(first_bool) = enabled["fields"]
                .as_array_mut()
                .unwrap()
                .iter_mut()
                .find(|f| f["value"].is_boolean())
            {
                let next = !first_bool["value"].as_bool().unwrap();
                first_bool["value"] = json!(next);
            }
            let saved = write(client.put(&detail), enabled.clone(), 202).await;
            assert_eq!(saved["enable"], true);
            // Test & action endpoints accept valid consumer payloads.
            let test_status = if tv { 200 } else { 204 };
            let test_reply = client
                .post(format!("{meta}/test"))
                .header("content-type", "application/json")
                .body(saved.to_string())
                .send()
                .await?;
            assert_eq!(test_reply.status().as_u16(), test_status);
            write(
                client.post(format!("{meta}/action/noop")),
                saved.clone(),
                200,
            )
            .await;
        }
        // testall validates every enabled consumer.
        let all = write(client.post(format!("{meta}/testall")), json!({}), 200).await;
        assert_eq!(all.as_array().unwrap().len(), 4);
        assert!(all.as_array().unwrap().iter().all(|r| r["isValid"] == true));

        // DELETE disables the slot rather than deleting the consumer.
        let first_id = list[0]["id"].as_i64().unwrap();
        assert_eq!(
            client
                .delete(format!("{meta}/{first_id}"))
                .send()
                .await?
                .status(),
            200
        );
        assert_eq!(
            response(&client, &format!("{meta}/{first_id}"), 200).await["enable"],
            false
        );
    }
    Ok(())
}
