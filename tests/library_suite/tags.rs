use hrrdarr::{
    db::Database,
    snapshots::{self, Application},
};
use serde_json::{Value, json};
use std::sync::Arc;
struct Scratch(std::path::PathBuf);
impl Scratch {
    fn new() -> Self {
        let p = std::env::temp_dir().join(format!("hrrdarr-tags-{}", uuid::Uuid::new_v4()));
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
    let app = hrrdarr::tags::router(db.clone())
        .merge(hrrdarr::providers::router(db.clone(), None))
        .merge(hrrdarr::library::router(db));
    (
        base,
        Server(tokio::spawn(
            async move { axum::serve(l, app).await.unwrap() },
        )),
    )
}
#[tokio::test]
async fn tags_http_both_domains_bulk_and_assignment_transactions() {
    let s = Scratch::new();
    let db = Arc::new(Database::open_local(s.0.join("db")).await.unwrap());
    let c = db.connect().await.unwrap();
    c.execute_batch("INSERT INTO series(id,title,path)VALUES(1,'TV','/tv/1'),(2,'Other TV','/tv/2');INSERT INTO movie_metadata(id,title)VALUES(1,'Movie'),(2,'Other Movie');INSERT INTO movies(id,metadata_id,path)VALUES(1,1,'/movie/1'),(2,2,'/movie/2');").await.unwrap();
    let (base, _server) = server(db).await;
    let mut domain_tags = vec![];
    for (media, library) in [("tv", "/api/v1/tv/series"), ("movies", "/api/v1/movies")] {
        let p = format!("/api/v1/{media}/tags");
        let (code, t) = request(&base, "POST", &p, json!({"label":"Sci-FI"})).await;
        assert_eq!(code, 201, "{t}");
        assert_eq!(t["label"], "sci-fi");
        let id = t["id"].as_i64().unwrap();
        domain_tags.push(id);
        assert_eq!(
            request(&base, "POST", &p, json!({"label":"SCI-fi"}))
                .await
                .1["id"],
            id
        );
        for bad in ["", "space here", "a/b", "á"] {
            assert_eq!(
                request(&base, "POST", &p, json!({"label":bad})).await.0,
                400
            )
        }
        assert_eq!(
            request(&base, "POST", &p, json!({"label":"x".repeat(129)}))
                .await
                .0,
            400
        );
        for assignment in [
            json!({"mode":"add","ids":[id,id]}),
            json!({"mode":"replace","ids":[0]}),
            json!({"mode":"replace","ids":(1..=201).collect::<Vec<i64>>()}),
            json!({"mode":"unknown","ids":[]}),
        ] {
            assert_eq!(
                request(
                    &base,
                    "PUT",
                    &format!("{library}/1"),
                    json!({"tags":assignment})
                )
                .await
                .0,
                400
            );
        }
        let patch = json!({"tags":{"mode":"add","ids":[id]},"monitored":false});
        let (code, r) = request(
            &base,
            "PUT",
            &format!("{library}/editor"),
            json!({"ids":[1,2],"patch":patch}),
        )
        .await;
        assert_eq!(code, 200, "{r}");
        assert_eq!(
            request(&base, "GET", &format!("{library}/1"), Value::Null)
                .await
                .1["tag_ids"],
            json!([id])
        );
        assert_eq!(
            request(&base, "DELETE", &format!("{p}/{id}"), Value::Null)
                .await
                .0,
            409
        );
        let detail = request(&base, "GET", &format!("{p}/detail/{id}"), Value::Null).await;
        assert_eq!(detail.0, 200);
        assert_eq!(detail.1["owner_count"], 2);
        assert_eq!(
            request(
                &base,
                "GET",
                &format!("{p}/{id}/owners?limit=1&offset=1"),
                Value::Null
            )
            .await
            .1["ids"],
            json!([2])
        );
        // A later bad ID must roll back both monitoring and assignments of the first owner.
        assert_eq!(request(&base,"PUT",&format!("{library}/bulk"),json!({"items":[{"id":1,"patch":{"monitored":true,"tags":{"mode":"replace","ids":[]}}},{"id":2,"patch":{"tags":{"mode":"add","ids":[999999]}}}]})).await.0,400);
        let saved = request(&base, "GET", &format!("{library}/1"), Value::Null)
            .await
            .1;
        assert_eq!(saved["monitored"], false);
        assert_eq!(saved["tag_ids"], json!([id]));
        assert_eq!(
            request(&base, "PUT", &format!("{library}/1"), json!({"tags":null}))
                .await
                .0,
            400
        );
        assert_eq!(
            request(
                &base,
                "PUT",
                &format!("{p}/{id}"),
                json!({"label":"Renamed"})
            )
            .await
            .0,
            200
        );
        assert_eq!(
            request(&base, "GET", &p, Value::Null).await.1[0]["label"],
            "renamed"
        );
        assert_eq!(
            request(
                &base,
                "PUT",
                &format!("{library}/editor"),
                json!({"ids":[1,2],"patch":{"tags":{"mode":"remove","ids":[id]}}})
            )
            .await
            .0,
            200
        );
        assert_eq!(
            request(&base, "DELETE", &format!("{p}/{id}"), Value::Null)
                .await
                .0,
            204
        );
        let (_, tag) = request(&base, "POST", &p, json!({"label":"new"})).await;
        let new = tag["id"].as_i64().unwrap();
        // A stale owner edit must never refer to the replacement tag.
        assert!(new > id, "{media} reused retired tag {id}");
        let mut create = json!({"title":"Created","path":format!("/scratch/{media}/created"),"settings":{"tags":{"mode":"replace","ids":[new]}}});
        create[if media == "tv" { "tvdb_id" } else { "tmdb_id" }] = json!(5432);
        let (code, created) = request(&base, "POST", library, create).await;
        assert_eq!(code, 201, "{created}");
        assert_eq!(created["tag_ids"], json!([new]));
    }
    // Existing same-number owners remain distinct; cross-domain tag IDs cannot be assigned.
    let tv = request(&base, "GET", "/api/v1/tv/tags", Value::Null)
        .await
        .1[0]["id"]
        .as_i64()
        .unwrap();
    assert_eq!(
        request(
            &base,
            "PUT",
            "/api/v1/movies/1",
            json!({"tags":{"mode":"add","ids":[tv]}})
        )
        .await
        .0,
        400
    );
    c.execute("INSERT INTO snapshot_imports(application,fingerprint,schema_version)VALUES('sonarr','id-limit',233)",()).await.unwrap();
    for maximum in [9_007_199_254_740_991_i64, i64::MAX] {
        c.execute("INSERT INTO snapshot_mappings(application,fingerprint,destination_table,source_id,destination_id)VALUES('sonarr','id-limit','tags',99,?) ON CONFLICT DO UPDATE SET destination_id=excluded.destination_id",[maximum]).await.unwrap();
        let response = request(
            &base,
            "POST",
            "/api/v1/tv/tags",
            json!({"label":"exhausted"}),
        )
        .await;
        assert_eq!(response.0, 409);
        assert_eq!(response.1["error"]["code"], "tag_id_exhausted");
    }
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
#[tokio::test]
async fn tags_snapshot_three_schemas_replay_local_edits_deletion_and_late_rollback() {
    let _snapshot_import_guard = crate::IMPORT_LOCK.lock().await;
    let s = Scratch::new();
    for version in [233, 206, 242] {
        let app = if version == 233 {
            Application::Sonarr
        } else {
            Application::Radarr
        };
        let media = if version == 233 { "tv" } else { "movies" };
        let library = if version == 233 {
            "/api/v1/tv/series"
        } else {
            "/api/v1/movies"
        };
        let db = Arc::new(
            Database::open_local(s.0.join(format!("dest-{version}")))
                .await
                .unwrap(),
        );
        let c = db.connect().await.unwrap();
        let bytes = fixture(&s, version, "ok", "").await;
        let report = snapshots::import(&db, app, bytes.clone(), true)
            .await
            .unwrap();
        assert!(!report.applied);
        assert_eq!(
            c.query("SELECT count(*) FROM tags", ())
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
        c.execute_batch("CREATE TRIGGER reject_tag_finish BEFORE UPDATE OF tag_version ON snapshot_imports BEGIN SELECT RAISE(ABORT,'injected'); END;").await.unwrap();
        assert!(
            snapshots::import(&db, app, bytes.clone(), false)
                .await
                .is_err()
        );
        assert_eq!(
            c.query("SELECT count(*) FROM tags", ())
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
        c.execute_batch("DROP TRIGGER reject_tag_finish;")
            .await
            .unwrap();
        assert!(
            snapshots::import(&db, app, bytes.clone(), false)
                .await
                .unwrap()
                .applied
        );
        let replay = snapshots::import(&db, app, bytes.clone(), false)
            .await
            .unwrap();
        assert!(replay.applied);
        assert_eq!(replay.mapped, 0);
        let (base, _server) = server(db.clone()).await;
        let old = request(&base, "GET", &format!("{library}/1"), Value::Null)
            .await
            .1["tag_ids"][0]
            .as_i64()
            .unwrap();

        assert_eq!(
            request(
                &base,
                "PUT",
                &format!("/api/v1/{media}/tags/{old}"),
                json!({"label":"locally-renamed"})
            )
            .await
            .0,
            200
        );
        let renamed = snapshots::import(&db, app, bytes.clone(), false)
            .await
            .unwrap();
        assert!(!renamed.applied);
        assert!(renamed.conflicts > 0);
        assert_eq!(
            request(
                &base,
                "GET",
                &format!("/api/v1/{media}/tags/{old}"),
                Value::Null
            )
            .await
            .1["label"],
            "locally-renamed"
        );
        assert_eq!(
            request(
                &base,
                "PUT",
                &format!("/api/v1/{media}/tags/{old}"),
                json!({"label":"imported"})
            )
            .await
            .0,
            200
        );
        assert_eq!(
            request(
                &base,
                "PUT",
                &format!("{library}/1"),
                json!({"tags":{"mode":"replace","ids":[]}})
            )
            .await
            .0,
            200
        );
        let replay = snapshots::import(&db, app, bytes.clone(), false)
            .await
            .unwrap();
        assert!(!replay.applied);
        assert!(replay.conflicts > 0);
        assert_eq!(
            request(
                &base,
                "DELETE",
                &format!("/api/v1/{media}/tags/{old}"),
                Value::Null
            )
            .await
            .0,
            204
        );
        let recreated = request(
            &base,
            "POST",
            &format!("/api/v1/{media}/tags"),
            json!({"label":"imported"}),
        )
        .await
        .1["id"]
            .as_i64()
            .unwrap();
        assert!(recreated > old);
        assert!(
            !snapshots::import(&db, app, bytes, false)
                .await
                .unwrap()
                .applied
        );
        let unknown=fixture(&s,version,"unknown-fields","ALTER TABLE Tags ADD COLUMN FuturePolicy TEXT; UPDATE Tags SET FuturePolicy='unknown';").await;
        let isolated = Database::open_local(s.0.join(format!("{version}-unknown-dest")))
            .await
            .unwrap();
        let unsupported = snapshots::import(&isolated, app, unknown, false)
            .await
            .unwrap();
        assert!(unsupported.applied);
        assert!(unsupported.unsupported.iter().any(|u| u.table == "Tags"));
        assert_eq!(
            isolated
                .connect()
                .await
                .unwrap()
                .query("SELECT count(*) FROM tags", ())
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
        let owner = if version == 233 { "Series" } else { "Movies" };
        let bad = fixture(
            &s,
            version,
            "bad",
            &format!("UPDATE {owner} SET Tags='[999]';"),
        )
        .await;
        assert!(snapshots::import(&db, app, bad, false).await.is_err());
        for (case, value, errors) in [
            ("malformed", "'['", true),
            ("duplicate", "'[7,7]'", true),
            ("null", "NULL", false),
            ("jsonnull", "'null'", false),
        ] {
            let bytes = fixture(
                &s,
                version,
                case,
                &format!("UPDATE {owner} SET Tags={value};"),
            )
            .await;
            let isolated = Database::open_local(s.0.join(format!("{version}-{case}-dest")))
                .await
                .unwrap();
            let result = snapshots::import(&isolated, app, bytes, false).await;
            if errors {
                assert!(result.is_err());
            } else {
                let r = result.unwrap();
                assert!(r.applied);
                assert!(
                    r.unsupported
                        .iter()
                        .any(|u| u.table == owner
                            && u.columns.iter().any(|c| c.starts_with("Tags:")))
                );
                let conn = isolated.connect().await.unwrap();
                let table = if version == 233 {
                    "series_tags"
                } else {
                    "movie_tags"
                };
                assert_eq!(
                    conn.query(&format!("SELECT count(*) FROM {table}"), ())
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
            }
        }
    }
    // One destination: identical source tag/owner IDs must remap independently by application.
    let combined = Database::open_local(s.0.join("combined")).await.unwrap();
    for version in [233, 242] {
        let app = if version == 233 {
            Application::Sonarr
        } else {
            Application::Radarr
        };
        let bytes = fixture(&s, version, "combined", "").await;
        assert!(
            snapshots::import(&combined, app, bytes, false)
                .await
                .unwrap()
                .applied
        );
    }
    let conn = combined.connect().await.unwrap();
    let mut rows=conn.query("SELECT t.media_type,t.label FROM tags t JOIN series_tags a ON a.tag_id=t.id UNION ALL SELECT t.media_type,t.label FROM tags t JOIN movie_tags a ON a.tag_id=t.id ORDER BY 1",()).await.unwrap();
    assert_eq!(
        rows.next()
            .await
            .unwrap()
            .unwrap()
            .get::<String>(0)
            .unwrap(),
        "movies"
    );
    assert_eq!(
        rows.next()
            .await
            .unwrap()
            .unwrap()
            .get::<String>(0)
            .unwrap(),
        "tv"
    );
    assert!(rows.next().await.unwrap().is_none());
    assert_eq!(conn.query("SELECT count(DISTINCT destination_id) FROM snapshot_mappings WHERE destination_table='tags' AND source_id=7",()).await.unwrap().next().await.unwrap().unwrap().get::<i64>(0).unwrap(),2);
}

#[tokio::test]
async fn legacy_indexer_tags_survive_edits_and_prevent_deletion() {
    let scratch = Scratch::new();
    let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
    let c = db.connect().await.unwrap();
    let (base, _server) = server(db).await;
    let config = json!({"name":"Indexer","enabled":true,"priority":1,"settings":{
        "implementation":"torznab","endpoint":format!("{base}/unused"),
        "tv":{"categories":[5000],"anime_categories":[]},"movies":{"categories":[2000]}
    }});
    let (status, provider) = request(&base, "POST", "/api/v1/providers", config.clone()).await;
    assert_eq!(status, 201, "{provider}");
    let provider_id = provider["id"].as_str().unwrap();
    let mut tags = Vec::new();
    for media in ["tv", "movies"] {
        let path = format!("/api/v1/{media}/tags");
        let (status, tag) = request(&base, "POST", &path, json!({"label":"legacy"})).await;
        assert_eq!(status, 201);
        let id = tag["id"].as_i64().unwrap();
        c.execute(
            "INSERT INTO provider_scope_tags(provider_id,media_type,tag_id) VALUES(?,?,?)",
            libsql::params![provider_id, media, id],
        )
        .await
        .unwrap();
        tags.push((path, id));
    }
    let route = format!("/api/v1/providers/{provider_id}");
    let mut edit = config;
    edit["revision"] = provider["revision"].clone();
    edit["name"] = json!("Renamed indexer");
    let (status, updated) = request(&base, "PUT", &route, edit.clone()).await;
    assert_eq!(status, 200, "{updated}");
    for (path, id) in &tags {
        let (status, detail) =
            request(&base, "GET", &format!("{path}/detail/{id}"), Value::Null).await;
        assert_eq!(status, 200);
        assert_eq!(detail["in_use"], true);
        let (status, error) = request(&base, "DELETE", &format!("{path}/{id}"), Value::Null).await;
        assert_eq!(status, 409, "{error}");
        assert_eq!(error["error"]["code"], "tag_in_use");
    }
    edit["revision"] = updated["revision"].clone();
    edit["settings"]["movies"] = Value::Null;
    let (status, updated) = request(&base, "PUT", &route, edit).await;
    assert_eq!(status, 200, "{updated}");
    // Removing a domain releases only that domain's tag assignment.
    let (tv, tv_id) = &tags[0];
    assert_eq!(
        request(&base, "DELETE", &format!("{tv}/{tv_id}"), Value::Null)
            .await
            .0,
        409
    );
    let (movies, movie_id) = &tags[1];
    assert_eq!(
        request(
            &base,
            "DELETE",
            &format!("{movies}/{movie_id}"),
            Value::Null
        )
        .await
        .0,
        204
    );
}

#[tokio::test]
async fn provider_scope_tags_are_in_use_until_unassigned_in_both_domains() {
    let s = Scratch::new();
    let db = Arc::new(Database::open_local(s.0.join("db")).await.unwrap());
    let c = db.connect().await.unwrap();
    let provider = "00000000-0000-0000-0000-000000000001";
    c.execute("INSERT INTO providers(id,implementation,name,enabled,priority,revision,settings_version,endpoint) VALUES(?,'torznab','Scoped indexer',1,1,1,1,'http://127.0.0.1:1/')", [provider]).await.unwrap();
    let (base, _server) = server(db).await;
    for media in ["tv", "movies"] {
        c.execute("INSERT INTO provider_scopes(provider_id,implementation,media_type,categories,anime_categories,anime_standard_format_search,remove_year) VALUES(?,'torznab',?,'[5000]','[]',?,?)", libsql::params![provider, media, (media == "tv").then_some(0), (media == "movies").then_some(0)]).await.unwrap();
        let path = format!("/api/v1/{media}/tags");
        let (status, tag) = request(&base, "POST", &path, json!({"label":"provider-only"})).await;
        assert_eq!(status, 201);
        let id = tag["id"].as_i64().unwrap();
        c.execute(
            "INSERT INTO provider_scope_tags(provider_id,media_type,tag_id) VALUES(?,?,?)",
            libsql::params![provider, media, id],
        )
        .await
        .unwrap();
        let detail_path = format!("{path}/detail/{id}");
        let (status, detail) = request(&base, "GET", &detail_path, Value::Null).await;
        assert_eq!(status, 200);
        assert_eq!(detail["in_use"], true);
        assert_eq!(detail["owner_count"], 0);
        let tag_path = format!("{path}/{id}");
        let (status, error) = request(&base, "DELETE", &tag_path, Value::Null).await;
        assert_eq!(status, 409, "{error}");
        assert_eq!(error["error"]["code"], "tag_in_use");
        let owners_path = format!("{tag_path}/owners");
        let (_, owners) = request(&base, "GET", &owners_path, Value::Null).await;
        assert_eq!(
            owners["names"][format!("provider:{provider}")],
            "Scoped indexer"
        );
        c.execute("DELETE FROM provider_scope_tags WHERE tag_id=?", [id])
            .await
            .unwrap();
        assert_eq!(detail["provider_ids"], json!([provider]));
        // Disabled lists still own their defaults. A public tag deletion must
        // not let the SQL cascade silently rewrite future additions.
        let list = uuid::Uuid::new_v4().to_string();
        let notification = uuid::Uuid::new_v4().to_string();
        c.execute("INSERT INTO import_lists(id,media_type,name,implementation,enabled,enable_automatic_add,minimum_availability,series_type,season_folder,settings_json,created_at,updated_at)
            VALUES(?1,?2,'List','custom',0,0,CASE WHEN ?2='movies' THEN 'released' END,CASE WHEN ?2='tv' THEN 'standard' END,CASE WHEN ?2='tv' THEN 1 END,'{}',1,1)",libsql::params![list.as_str(),media]).await.unwrap();
        c.execute(
            "INSERT INTO import_list_tags VALUES(?,?,?)",
            libsql::params![list.as_str(), media, id],
        )
        .await
        .unwrap();
        let (_, linked) = request(&base, "GET", &detail_path, Value::Null).await;
        assert_eq!(linked["import_list_ids"], json!([list]));
        assert_eq!(linked["in_use"], true);
        assert_eq!(
            request(&base, "DELETE", &tag_path, Value::Null).await.0,
            409
        );
        c.execute("INSERT INTO notifications(id,name,implementation,enabled,settings_json,created_at,updated_at) VALUES(?1,?2,'webhook',0,'{}',1,1)",libsql::params![notification.as_str(),format!("Alerts {media}")]).await.unwrap();
        c.execute(
            "INSERT INTO notification_scopes(notification_id,media_type) VALUES(?,?)",
            libsql::params![notification.as_str(), media],
        )
        .await
        .unwrap();
        c.execute(
            "INSERT INTO notification_tags VALUES(?,?,?)",
            libsql::params![notification.as_str(), media, id],
        )
        .await
        .unwrap();
        let (_, linked) = request(&base, "GET", &detail_path, Value::Null).await;
        assert_eq!(linked["notification_ids"], json!([notification]));
        assert_eq!(linked["import_list_ids"], json!([list]));
        let (_, owners) = request(&base, "GET", &owners_path, Value::Null).await;
        assert_eq!(owners["names"][format!("list:{list}")], "List");
        assert_eq!(
            owners["names"][format!("notification:{notification}")],
            format!("Alerts {media}")
        );
        assert!(
            owners["names"]
                .get(format!("provider:{provider}"))
                .is_none()
        );
        c.execute("DELETE FROM import_list_tags WHERE tag_id=?", [id])
            .await
            .unwrap();
        assert_eq!(
            request(&base, "DELETE", &tag_path, Value::Null).await.0,
            409
        );
        c.execute("DELETE FROM notification_tags WHERE tag_id=?", [id])
            .await
            .unwrap();
        assert_eq!(
            request(&base, "GET", &detail_path, Value::Null).await.1["in_use"],
            false
        );
        assert_eq!(
            request(&base, "DELETE", &tag_path, Value::Null).await.0,
            204
        );
    }
}

#[tokio::test]
async fn download_client_tag_details_stay_readable_at_127_and_128_and_recover_from_pre_upgrade_overflow()
 {
    let s = Scratch::new();
    let db = Arc::new(Database::open_local(s.0.join("db")).await.unwrap());
    let c = db.connect().await.unwrap();
    let app = hrrdarr::tags::router(db.clone()).merge(hrrdarr::providers::router(db.clone(), None));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let _server = Server(tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    }));

    for media in ["tv", "movies"] {
        let path = format!("/api/v1/{media}/tags");
        let (status, tag) = request(&base, "POST", &path, json!({"label": "cap-tag"})).await;
        assert_eq!(status, 201);
        let tag_id = tag["id"].as_i64().unwrap();
        for n in 0..127usize {
            let id = uuid::Uuid::new_v4().to_string();
            let impl_name = if n % 2 == 0 { "qbittorrent" } else { "nzbget" };
            let enabled = i64::from(n % 2 == 0);
            c.execute(
                "INSERT INTO providers(id,implementation,name,enabled,priority,revision,settings_version,endpoint) VALUES(?,?,?,?,1,1,1,'http://127.0.0.1:1')",
                libsql::params![id.clone(), impl_name, format!("{media}-{n}"), enabled],
            )
            .await
            .unwrap();
            if impl_name == "qbittorrent" {
                c.execute(
                    "INSERT INTO provider_scopes(provider_id,implementation,media_type,category,imported_category,recent_priority,older_priority,initial_state,content_layout,sequential_order,first_last_first,add_tags) VALUES(?,'qbittorrent',?,'cat',NULL,0,0,'started','default',0,0,0)",
                    libsql::params![id.clone(), media],
                )
                .await
                .unwrap();
            } else {
                c.execute(
                    "INSERT INTO provider_scopes(provider_id,implementation,media_type,category,recent_priority,older_priority,initial_state) VALUES(?,'nzbget',?,'cat',0,0,'started')",
                    libsql::params![id.clone(), media],
                )
                .await
                .unwrap();
            }
            c.execute(
                "INSERT INTO download_client_tags(provider_id,media_type,tag_id) VALUES(?,?,?)",
                libsql::params![id, media, tag_id],
            )
            .await
            .unwrap();
        }
        let detail_path = format!("{path}/detail/{tag_id}");
        let (status, d127) = request(&base, "GET", &detail_path, Value::Null).await;
        assert_eq!(status, 200, "{media}: {d127}");
        assert_eq!(d127["download_client_ids"].as_array().unwrap().len(), 127);
        let owners_path = format!("{path}/{tag_id}/owners");
        let (_, owners) = request(&base, "GET", &owners_path, Value::Null).await;
        let disabled = format!("{media}-1");
        assert!(
            owners["names"]
                .as_object()
                .unwrap()
                .values()
                .any(|name| name == disabled.as_str())
        );

        let scope = json!({"category": "cat", "recent_priority": "normal", "older_priority": "normal", "tags": [tag_id]});
        let create_128 = json!({
            "name": format!("{media}-128"),
            "enabled": false,
            "priority": 1,
            "settings": {
                "implementation": "sabnzbd",
                "endpoint": "http://127.0.0.1:1/sab",
                "tv": if media == "tv" { scope.clone() } else { Value::Null },
                "movies": if media == "movies" { scope.clone() } else { Value::Null }
            }
        });
        let (status, created) = request(&base, "POST", "/api/v1/providers", create_128).await;
        assert_eq!(status, 201, "{media}: {created}");
        let (status, d128) = request(&base, "GET", &detail_path, Value::Null).await;
        assert_eq!(status, 200, "{media}: {d128}");
        assert_eq!(d128["download_client_ids"].as_array().unwrap().len(), 128);

        let create_129 = json!({
            "name": format!("{media}-129"),
            "enabled": true,
            "priority": 1,
            "settings": {
                "implementation": "sabnzbd",
                "endpoint": "http://127.0.0.1:1/sab",
                "tv": if media == "tv" { scope.clone() } else { Value::Null },
                "movies": if media == "movies" { scope } else { Value::Null }
            }
        });
        let (status, err) = request(&base, "POST", "/api/v1/providers", create_129).await;
        assert_eq!(status, 429, "{media}: {err}");
        assert_eq!(err["error"]["code"], "download_client_capacity");
        let (status, still_128) = request(&base, "GET", &detail_path, Value::Null).await;
        assert_eq!(status, 200, "{media}: {still_128}");
        assert_eq!(
            still_128["download_client_ids"].as_array().unwrap().len(),
            128
        );
    }

    // Pre-upgrade over-limit database (129 download clients referencing tag 1) upgrades
    // non-destructively, refuses silent truncation with 503 tag_reference_invariant, and recovers
    // to 200 OK once one excess client is deleted.
    let pre_path = s.0.join("pre-upgrade.db");
    let raw = libsql::Builder::new_local(&pre_path).build().await.unwrap();
    let pre = raw.connect().unwrap();
    pre.execute_batch("PRAGMA foreign_keys=OFF; CREATE TABLE schema_migrations(version INTEGER PRIMARY KEY,name TEXT NOT NULL,checksum TEXT NOT NULL,sql TEXT NOT NULL,applied_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP);").await.unwrap();
    let tx = pre.transaction().await.unwrap();
    let mut rows = c
        .query(
            "SELECT version,name,checksum,sql FROM schema_migrations WHERE version<=85 ORDER BY version",
            (),
        )
        .await
        .unwrap();
    while let Some(r) = rows.next().await.unwrap() {
        let sql: String = r.get(3).unwrap();
        tx.execute_batch(&sql).await.unwrap();
        tx.execute(
            "INSERT INTO schema_migrations(version,name,checksum,sql) VALUES(?,?,?,?)",
            libsql::params![
                r.get::<i64>(0).unwrap(),
                r.get::<String>(1).unwrap(),
                r.get::<String>(2).unwrap(),
                sql
            ],
        )
        .await
        .unwrap();
    }
    drop(rows);
    tx.execute(
        "INSERT INTO tags(id,media_type,label) VALUES(1,'tv','legacy-over')",
        (),
    )
    .await
    .unwrap();
    let movie_scope = "INSERT INTO provider_scopes(provider_id,implementation,media_type,category,imported_category,recent_priority,older_priority,initial_state,content_layout,sequential_order,first_last_first,add_tags) VALUES(?,'qbittorrent','movies','movies',NULL,0,0,'started','default',0,0,0)";
    let mut legacy_ids = Vec::new();
    for n in 0..129usize {
        let id = uuid::Uuid::new_v4().to_string();
        legacy_ids.push(id.clone());
        tx.execute(
            "INSERT INTO providers(id,implementation,name,enabled,priority,revision,settings_version,endpoint) VALUES(?,'qbittorrent',?,1,1,1,1,'http://127.0.0.1:1')",
            libsql::params![id.clone(), format!("legacy-{n}")],
        )
        .await
        .unwrap();
        tx.execute(
            "INSERT INTO provider_scopes(provider_id,implementation,media_type,category,imported_category,recent_priority,older_priority,initial_state,content_layout,sequential_order,first_last_first,add_tags) VALUES(?,'qbittorrent','tv','tv',NULL,0,0,'started','default',0,0,0)",
            [id.clone()],
        )
        .await
        .unwrap();
        tx.execute(
            "INSERT INTO download_client_tags(provider_id,media_type,tag_id) VALUES(?,'tv',1)",
            [id.clone()],
        )
        .await
        .unwrap();
        if n < 128 {
            // 128 dual-domain clients plus one movie-only client also put movies at 129.
            tx.execute(movie_scope, [id]).await.unwrap();
        }
    }
    let movie_extra = uuid::Uuid::new_v4().to_string();
    tx.execute(
        "INSERT INTO providers(id,implementation,name,enabled,priority,revision,settings_version,endpoint) VALUES(?,'qbittorrent','legacy-movie',1,1,1,1,'http://127.0.0.1:1')",
        [movie_extra.clone()],
    )
    .await
    .unwrap();
    tx.execute(movie_scope, [movie_extra.clone()])
        .await
        .unwrap();
    tx.commit().await.unwrap();
    drop(pre);
    drop(raw);

    let upgraded = Arc::new(Database::open_local(&pre_path).await.unwrap());
    let up_app = hrrdarr::tags::router(upgraded.clone())
        .merge(hrrdarr::providers::router(upgraded.clone(), None));
    let up_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let up_base = format!("http://{}", up_listener.local_addr().unwrap());
    let _up_server = Server(tokio::spawn(async move {
        axum::serve(up_listener, up_app).await.unwrap();
    }));
    let (status, err_503) = request(&up_base, "GET", "/api/v1/tv/tags/detail/1", Value::Null).await;
    assert_eq!(status, 503, "{err_503}");
    assert_eq!(err_503["error"]["code"], "tag_reference_invariant");

    let put_body = |provider: &Value| {
        json!({
            "revision": provider["revision"],
            "name": provider["name"],
            "enabled": provider["enabled"],
            "priority": provider["priority"],
            "settings": provider["settings"]
        })
    };
    // While the domain is over the bound, an edit that keeps a TV scope is refused and rolls back.
    let path = format!("/api/v1/providers/{}", legacy_ids[1]);
    let (status, kept) = request(&up_base, "GET", &path, Value::Null).await;
    assert_eq!(status, 200, "{kept}");
    let mut rename = put_body(&kept);
    rename["name"] = json!("renamed");
    let (status, refused) = request(&up_base, "PUT", &path, rename).await;
    assert_eq!(status, 429, "{refused}");
    assert_eq!(refused["error"]["code"], "download_client_capacity");
    let (status, unchanged) = request(&up_base, "GET", &path, Value::Null).await;
    assert_eq!(status, 200, "{unchanged}");
    assert_eq!(unchanged, kept);

    // With both domains over the bound, dropping TV still writes the retained movie scope into
    // an over-limit domain: the update is refused and makes no progress.
    let path = format!("/api/v1/providers/{}", legacy_ids[0]);
    let (status, dual) = request(&up_base, "GET", &path, Value::Null).await;
    assert_eq!(status, 200, "{dual}");
    let mut movies_only = put_body(&dual);
    movies_only["settings"]["tv"] = Value::Null;
    let (status, refused) = request(&up_base, "PUT", &path, movies_only.clone()).await;
    assert_eq!(status, 429, "{refused}");
    assert_eq!(refused["error"]["code"], "download_client_capacity");
    let (status, unchanged) = request(&up_base, "GET", &path, Value::Null).await;
    assert_eq!(status, 200, "{unchanged}");
    assert_eq!(unchanged, dual);

    // Deleting the movie-only client brings movies to 128 while TV stays over the bound.
    let (status, _) = request(
        &up_base,
        "DELETE",
        &format!("/api/v1/providers/{movie_extra}?revision=1"),
        Value::Null,
    )
    .await;
    assert_eq!(status, 204);
    let (status, still_503) =
        request(&up_base, "GET", "/api/v1/tv/tags/detail/1", Value::Null).await;
    assert_eq!(status, 503, "{still_503}");

    // Now the retained domain fits, so dropping the over-limit TV domain reconciles TV to 128.
    let (status, updated) = request(&up_base, "PUT", &path, movies_only).await;
    assert_eq!(status, 200, "{updated}");
    assert!(updated["settings"]["tv"].is_null());
    assert!(updated["settings"]["movies"].is_object());
    let (status, ok_128) = request(&up_base, "GET", "/api/v1/tv/tags/detail/1", Value::Null).await;
    assert_eq!(status, 200, "{ok_128}");
    assert_eq!(ok_128["download_client_ids"].as_array().unwrap().len(), 128);

    // Deleting another client keeps tag details readable below the bound.
    let (status, _) = request(
        &up_base,
        "DELETE",
        &format!("/api/v1/providers/{}?revision=1", legacy_ids[128]),
        Value::Null,
    )
    .await;
    assert_eq!(status, 204);
    let (status, ok_127) = request(&up_base, "GET", "/api/v1/tv/tags/detail/1", Value::Null).await;
    assert_eq!(status, 200, "{ok_127}");
    assert_eq!(ok_127["download_client_ids"].as_array().unwrap().len(), 127);
}

#[tokio::test]
async fn provider_bulk_edit_applies_add_remove_replace_tag_modes_per_domain_and_kind() {
    let s = Scratch::new();
    let db = Arc::new(Database::open_local(s.0.join("db")).await.unwrap());
    let c = db.connect().await.unwrap();
    let (base, _server) = server(db).await;
    let endpoint = format!("{base}/unused");
    let (status, indexer) = request(
        &base,
        "POST",
        "/api/v1/providers",
        json!({"name":"Indexer","enabled":true,"priority":1,"settings":{
            "implementation":"torznab","endpoint":endpoint,
            "tv":{"categories":[5000],"anime_categories":[]},"movies":{"categories":[2000]}}}),
    )
    .await;
    assert_eq!(status, 201, "{indexer}");
    let scope = |category| json!({"category":category,"imported_category":null,"recent_priority":0,"older_priority":1});
    let (status, client) = request(
        &base,
        "POST",
        "/api/v1/providers",
        json!({"name":"Client","enabled":true,"priority":1,"settings":{
            "implementation":"qbittorrent","endpoint":endpoint,
            "tv":scope("tv"),"movies":scope("movies")}}),
    )
    .await;
    assert_eq!(status, 201, "{client}");
    let mut created = vec![];
    for media in ["tv", "movies"] {
        let mut pair = vec![];
        for label in ["bulk-one", "bulk-two"] {
            let path = format!("/api/v1/{media}/tags");
            let (status, tag) = request(&base, "POST", &path, json!({"label":label})).await;
            assert_eq!(status, 201, "{tag}");
            pair.push(tag["id"].as_i64().unwrap());
        }
        created.push(pair);
    }
    let (tv_one, tv_two) = (created[0][0], created[0][1]);
    let movie_one = created[1][0];
    let detail = |media: &str, id: i64| format!("/api/v1/{media}/tags/detail/{id}");
    let bulk = |media: &str, kind: &str, id: &str, revision: i64, tags: Value| json!({"media_type":media,"kind":kind,"items":[{"id":id,"revision":revision}],"changes":{"tags":tags}});
    let indexer_id = indexer["id"].as_str().unwrap().to_owned();
    let mut revision = indexer["revision"].as_i64().unwrap();

    let (status, updated) = request(
        &base,
        "PUT",
        "/api/v1/providers/bulk",
        bulk(
            "tv",
            "indexer",
            &indexer_id,
            revision,
            json!({"mode":"add","ids":[tv_one,tv_two]}),
        ),
    )
    .await;
    assert_eq!(status, 200, "{updated}");
    revision += 1;
    assert_eq!(updated["items"][0]["revision"], revision);
    assert_eq!(
        request(&base, "GET", &detail("tv", tv_one), Value::Null)
            .await
            .1["provider_ids"],
        json!([indexer_id])
    );
    // The selection's domain is the only one written.
    assert_eq!(
        request(&base, "GET", &detail("movies", movie_one), Value::Null)
            .await
            .1["provider_ids"],
        json!([])
    );

    // A tag from the other domain is refused and leaves both domains untouched.
    let (status, error) = request(
        &base,
        "PUT",
        "/api/v1/providers/bulk",
        bulk(
            "tv",
            "indexer",
            &indexer_id,
            revision,
            json!({"mode":"add","ids":[movie_one]}),
        ),
    )
    .await;
    assert_eq!(status, 400, "{error}");
    assert_eq!(
        request(&base, "GET", &detail("movies", movie_one), Value::Null)
            .await
            .1["in_use"],
        false
    );
    assert_eq!(
        request(&base, "GET", &detail("tv", tv_one), Value::Null)
            .await
            .1["provider_ids"],
        json!([indexer_id])
    );

    let (status, updated) = request(
        &base,
        "PUT",
        "/api/v1/providers/bulk",
        bulk(
            "tv",
            "indexer",
            &indexer_id,
            revision,
            json!({"mode":"remove","ids":[tv_one]}),
        ),
    )
    .await;
    assert_eq!(status, 200, "{updated}");
    revision += 1;
    assert_eq!(
        request(&base, "GET", &detail("tv", tv_one), Value::Null)
            .await
            .1["in_use"],
        false
    );
    assert_eq!(
        request(
            &base,
            "DELETE",
            &format!("/api/v1/tv/tags/{tv_one}"),
            Value::Null
        )
        .await
        .0,
        204
    );

    // A stale selection revision changes nothing.
    assert_eq!(
        request(
            &base,
            "PUT",
            "/api/v1/providers/bulk",
            bulk(
                "tv",
                "indexer",
                &indexer_id,
                revision - 1,
                json!({"mode":"add","ids":[tv_two]}),
            ),
        )
        .await
        .0,
        409
    );

    // A download client keeps its own table, and replace owns the whole set for one domain.
    let client_id = client["id"].as_str().unwrap().to_owned();
    let (status, updated) = request(
        &base,
        "PUT",
        "/api/v1/providers/bulk",
        bulk(
            "tv",
            "download_client",
            &client_id,
            client["revision"].as_i64().unwrap(),
            json!({"mode":"replace","ids":[tv_two]}),
        ),
    )
    .await;
    assert_eq!(status, 200, "{updated}");
    assert_eq!(
        updated["items"][0]["settings"]["tv"]["tags"],
        json!([tv_two])
    );
    let owned = request(&base, "GET", &detail("tv", tv_two), Value::Null)
        .await
        .1;
    assert_eq!(owned["download_client_ids"], json!([client_id]));
    assert_eq!(owned["provider_ids"], json!([indexer_id]));

    // A scope overflow is refused before any row of that domain is written.
    let mut overflow = vec![];
    for n in 0..65 {
        let (status, tag) = request(
            &base,
            "POST",
            "/api/v1/movies/tags",
            json!({"label":format!("bulk-overflow-{n}")}),
        )
        .await;
        assert_eq!(status, 201, "{tag}");
        overflow.push(tag["id"].as_i64().unwrap());
    }
    let (status, error) = request(
        &base,
        "PUT",
        "/api/v1/providers/bulk",
        bulk(
            "movies",
            "indexer",
            &indexer_id,
            revision,
            json!({"mode":"add","ids":overflow}),
        ),
    )
    .await;
    assert_eq!(status, 400, "{error}");
    let mut rows = c
        .query(
            "SELECT count(*) FROM provider_scope_tags WHERE provider_id=? AND media_type='movies'",
            [indexer_id.as_str()],
        )
        .await
        .unwrap();
    assert_eq!(
        rows.next().await.unwrap().unwrap().get::<i64>(0).unwrap(),
        0
    );
}
