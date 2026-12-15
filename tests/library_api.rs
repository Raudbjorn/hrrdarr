use hrrdarr::{
    db::{Database, Error},
    library,
};
use serde_json::{Value, json};
use std::{
    io::{Read, Write},
    net::SocketAddr,
    path::PathBuf,
    sync::Arc,
    time::Duration,
};

struct Sandbox(PathBuf);
impl Sandbox {
    fn new() -> Self {
        let path =
            std::env::temp_dir().join(format!("hrrdarr-library-api-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&path).unwrap();
        Self(path)
    }
}
impl Drop for Sandbox {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).unwrap();
    }
}
async fn request(addr: SocketAddr, method: &str, path: &str, body: &str) -> (u16, Value) {
    let request = format!(
        "{method} {path} HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    tokio::task::spawn_blocking(move || {
        let mut stream =
            std::net::TcpStream::connect_timeout(&addr, Duration::from_secs(5)).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        stream
            .set_write_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        stream.write_all(request.as_bytes()).unwrap();
        let mut bytes = Vec::new();
        stream
            .take(9 * 1024 * 1024)
            .read_to_end(&mut bytes)
            .unwrap();
        let response = String::from_utf8(bytes).unwrap();
        let (headers, body) = response.split_once("\r\n\r\n").unwrap();
        let status = headers.split_whitespace().nth(1).unwrap().parse().unwrap();
        (
            status,
            serde_json::from_str(body).expect("library response must be JSON"),
        )
    })
    .await
    .unwrap()
}
#[tokio::test]
async fn presets_distinguish_episode_selection_from_future_season_monitoring() -> Result<(), Error>
{
    let files = Sandbox::new();
    let db = Arc::new(Database::open_local(files.0.join("library.db")).await?);
    let c = db.connect().await?;
    c.execute_batch(
        "INSERT INTO series(id,title,path,status) VALUES(1,'One','/one','continuing'),(2,'Two','/two','ended'),(3,'Three','/three','upcoming');
         INSERT INTO seasons(series_id,number) SELECT id,number FROM series CROSS JOIN (SELECT 0 number UNION ALL SELECT 2 UNION ALL SELECT 3);
         INSERT INTO episodes(series_id,season,number,title,air_date_utc) VALUES
         (1,0,1,'Special',NULL),(1,2,1,'Pilot','2001-01-01 00:00:00'),(1,2,2,'TBA',NULL),
         (1,2,3,'Next','2999-01-01 00:00:00'),(2,3,1,'Final','2001-01-01 00:00:00');"
    ).await?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let app = library::router(db.clone());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let route = "/api/v1/tv/series/editor";
    for (preset, episode_ids, seasons) in [
        ("future", "3,4", "1:2,1:3,3:3"),
        // Pilot is an episode override. Refresh must leave new siblings off.
        ("pilot", "2", ""),
        ("monitor_specials", "1,2", "1:0,2:0,3:0"),
        ("unmonitor_specials", "2", ""),
        ("all", "2,3,4,5", "1:2,1:3,2:3,3:3"),
        // A specials-only edit must preserve empty regular seasons reserved by All.
        (
            "monitor_specials",
            "1,2,3,4,5",
            "1:0,1:2,1:3,2:0,2:3,3:0,3:3",
        ),
        ("unmonitor_specials", "2,3,4,5", "1:2,1:3,2:3,3:3"),
        ("none", "", ""),
        ("monitor_specials", "1", "1:0,2:0,3:0"),
        ("unmonitor_specials", "", ""),
        ("first_season", "2,3,4", "1:2"),
        ("last_season", "5", "2:3"),
        ("recent", "3,4", "1:2"),
        ("missing", "2,3,4,5", "1:2,2:3"),
        ("existing", "", ""),
    ] {
        let input = json!({"ids":[1,2,3],"patch":{"episode_monitor":preset}}).to_string();
        let (status, result) = request(addr, "PUT", route, &input).await;
        assert_eq!(status, 200, "{preset}: {result}");
        for (sql, expected) in [
            (
                "SELECT coalesce(group_concat(id),'') FROM (SELECT id FROM episodes WHERE monitored=1 ORDER BY id)",
                episode_ids,
            ),
            (
                "SELECT coalesce(group_concat(series_id||':'||number),'') FROM (SELECT series_id,number FROM seasons WHERE monitored=1 ORDER BY series_id,number)",
                seasons,
            ),
        ] {
            let actual = c
                .query(sql, ())
                .await?
                .next()
                .await?
                .unwrap()
                .get::<String>(0)?;
            assert_eq!(actual, expected, "{preset}");
        }
    }
    for (path, body) in [
        ("/api/v1/movies/1", json!({"episode_monitor":"pilot"})),
        (
            "/api/v1/tv/series/1",
            json!({"episode_monitor":"missing","seasons":[]}),
        ),
    ] {
        assert_eq!(request(addr, "PUT", path, &body.to_string()).await.0, 400);
    }
    server.abort();
    Ok(())
}

#[tokio::test]
async fn library_search_sorts_before_paging_and_finds_only_the_exact_scoped_path()
-> Result<(), Error> {
    let files = Sandbox::new();
    let db = Arc::new(Database::open_local(files.0.join("library.db")).await?);
    let conn = db.connect().await?;
    conn.execute_batch(
        "INSERT INTO series(id,title,year,path) VALUES
           (1,'Beta 100%_Match',2020,'/tv//beta/'),(2,'Alpha match',2010,'/tv/alpha'),
           (3,'alpha MATCH',2010,'/tv/third'),(4,'Other',NULL,'/tv/beta-plus');
         INSERT INTO movie_metadata(id,tmdb_id,title,year) VALUES
           (41,91,'Beta 100%_Match',2020),(42,92,'Alpha match',2010),
           (43,93,'alpha MATCH',2010),(44,94,'Other',NULL);
         INSERT INTO movie_alternative_titles(metadata_id,title) VALUES
           (41,'Harbor 100%_'),(41,'Harbor 100%_ extended'),(42,'Harbor'),(43,'Alpha match');
         INSERT INTO movies(id,metadata_id,path) VALUES
           (1,41,'/movies/beta/'),(2,42,'/movies/alpha'),
           (3,43,'/movies/third'),(4,44,'/movies/beta-plus');
         INSERT INTO library_settings(media_type,series_id,movie_id,added) VALUES
           ('tv',1,NULL,'2024-12-31T23:59:00Z'),('tv',2,NULL,'2025-01-01T00:05:00+01:00'),
           ('movies',NULL,1,'2024-12-31T23:59:00Z'),('movies',NULL,2,'2025-01-01T00:05:00+01:00');",
    )
    .await?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let app = library::router(db);
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    // Resolve by library ID even when TV IDs collide and the metadata IDs differ.
    for (id, expected) in [
        (1, json!(["Harbor 100%_", "Harbor 100%_ extended"])),
        (2, json!(["Harbor"])),
        (4, json!([])),
    ] {
        let path = format!("/api/v1/movies/{id}/alternative-titles");
        assert_eq!(request(addr, "GET", &path, "").await, (200, expected));
    }
    for (path, status) in [
        ("/api/v1/movies/41/alternative-titles", 404),
        ("/api/v1/movies/0/alternative-titles", 400),
        ("/api/v1/movies/1/alternative-titles?refresh=true", 400),
    ] {
        assert_eq!(request(addr, "GET", path, "").await.0, status);
    }
    // Two matching aliases on one movie must not inflate any group.
    let (status, filtered) = request(addr, "GET", "/api/v1/movies/statistics?q=Harbor", "").await;
    assert_eq!(status, 200, "{filtered}");
    assert_eq!(filtered["titles"], 2);
    assert_eq!(
        filtered["profiles"],
        json!([{"id":null,"name":null,"titles":2,"files":0,"bytes":0}])
    );
    assert_eq!(filtered["tags"], filtered["profiles"]);
    assert_eq!(filtered["qualities"], json!([]));
    for (route, domain, other) in [("tv/series", "tv", "movies"), ("movies", "movies", "tv")] {
        for (query, total, ids) in [
            ("q=match&sort=title&limit=1", 3, vec![2]),
            ("q=match&sort=title&limit=1&offset=1", 3, vec![3]),
            ("q=match&sort=title&descending=true&offset=2", 3, vec![3]),
            ("q=match&sort=title&offset=3", 3, vec![]),
            ("q=100%25_", 1, vec![1]),
            ("q=not-found", 0, vec![]),
            // Two matching names for one movie must not shift the next page or leak into TV.
            (
                "q=harbor&limit=1&offset=1",
                if domain == "movies" { 2 } else { 0 },
                if domain == "movies" { vec![2] } else { vec![] },
            ),
            ("q=harbor&ids=4", 0, vec![]),
            ("sort=year", 4, vec![2, 3, 1, 4]),
            ("sort=year&descending=true", 4, vec![1, 2, 3, 4]),
            ("sort=added", 4, vec![2, 1, 3, 4]),
            ("sort=added&descending=true", 4, vec![1, 2, 3, 4]),
            (&format!("path=%2F{domain}%2F%2Fbeta%2F"), 1, vec![1]),
            (&format!("path=/{other}/beta"), 0, vec![]),
        ] {
            let (status, page) =
                request(addr, "GET", &format!("/api/v1/{route}?{query}"), "").await;
            assert_eq!(status, 200, "{route}?{query}: {page}");
            assert_eq!(page["total"], total, "{route}?{query}");
            let actual: Vec<_> = page["items"]
                .as_array()
                .unwrap()
                .iter()
                .map(|item| {
                    assert_eq!(item["media_type"], domain);
                    item["id"].as_i64().unwrap()
                })
                .collect();
            assert_eq!(actual, ids, "{route}?{query}");
        }
        for query in [
            "sort=path",
            "sort=title%20desc",
            "descending=1",
            "q=%00",
            "path=relative",
            "path=/tv/../beta",
            "path=/tv/beta&ids=1",
        ] {
            let (status, error) =
                request(addr, "GET", &format!("/api/v1/{route}?{query}"), "").await;
            assert_eq!(status, 400, "{route}?{query}: {error}");
        }
    }
    server.abort();
    Ok(())
}

#[tokio::test]
async fn native_library_domains_monitoring_statistics_and_atomicity() -> Result<(), Error> {
    let files = Sandbox::new();
    let db_path = files.0.join("library.db");
    let db = Arc::new(Database::open_local(&db_path).await?);
    let conn = db.connect().await?;
    conn.execute_batch("INSERT INTO quality_profiles(id,media_type,name) VALUES(1,'tv','TV'),(2,'movies','Movies'); INSERT INTO movie_metadata(id,tmdb_id,title,year,runtime) VALUES(50,500,'Catalog only',2020,0);").await?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let app = library::router(db.clone());
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let tv = "/api/v1/tv/series";
    let movies = "/api/v1/movies";
    let (status, page) = request(address, "GET", movies, "").await;
    assert_eq!(status, 200);
    assert_eq!(page["total"], 0);
    let (status,series)=request(address,"POST",tv,&json!({"title":"Show","tvdb_id":100,"path":"/declared/tv","settings":{"quality_profile_id":1,"series_type":"anime","seasons":[{"number":0,"monitored":true},{"number":1,"monitored":true}]}}).to_string()).await;
    assert_eq!(status, 201, "{series}");
    let sid = series["id"].as_i64().unwrap();
    let (status,movie)=request(address,"POST",movies,&json!({"metadata_id":50,"path":"/declared/movie","settings":{"quality_profile_id":2,"minimum_availability":"released"}}).to_string()).await;
    assert_eq!(status, 201, "{movie}");
    let mid = movie["id"].as_i64().unwrap();
    assert_eq!(
        sid, mid,
        "Independent domain sequences can share a numeric ID"
    );
    assert_eq!(movie["title"], "Catalog only");
    assert_eq!(movie["metadata_id"], 50);
    assert_eq!(movie["runtime"], 0);
    assert!(movie["is_available"].is_null());
    let (status, second) = request(
        address,
        "POST",
        movies,
        r#"{"title":"Second","tmdb_id":501,"year":2021,"path":"/declared/second"}"#,
    )
    .await;
    assert_eq!(status, 201, "{second}");
    let second_id = second["id"].as_i64().unwrap();
    for payload in [
        json!({"metadata_id":50,"path":"/duplicate"}),
        json!({"title":"Duplicate","tmdb_id":501,"path":"/duplicate"}),
    ] {
        assert_eq!(
            request(address, "POST", movies, &payload.to_string())
                .await
                .0,
            409
        );
    }
    for (route, patch) in [
        (format!("{tv}/{sid}"), json!({"quality_profile_id":2})),
        (format!("{movies}/{mid}"), json!({"quality_profile_id":1})),
    ] {
        assert_eq!(
            request(address, "PUT", &route, &patch.to_string()).await.0,
            400
        );
    }
    conn.execute_batch(&format!("INSERT INTO episode_files(id,series_id,path) VALUES(10,{sid},'/declared/tv/pack.mkv'),(11,{sid},'/declared/tv/special.mkv');
      INSERT INTO episodes(id,series_id,season,number,title,episode_file_id,monitored) VALUES(1,{sid},1,1,'First',10,1),(2,{sid},1,2,'Second',10,0),(3,{sid},0,1,'Special',11,1);
      INSERT INTO file_metadata(media_type,episode_file_id,size,season_number) VALUES('tv',10,100,1),('tv',11,50,0);")).await?;
    let (status, item) = request(address, "GET", &format!("{tv}/{sid}"), "").await;
    assert_eq!(status, 200, "{item}");
    let stats = &item["statistics"];
    assert_eq!(stats["total_episode_count"], 3);
    assert_eq!(stats["episode_file_count"], 3);
    assert_eq!(stats["file_count"], 2);
    assert_eq!(stats["size_on_disk"], 150);
    assert_eq!(stats["season_count"], 1);
    conn.execute_batch(&format!("INSERT INTO tags(id,media_type,label) VALUES(1,'tv','shared'),(2,'tv','second'),(3,'movies','shared');
        INSERT INTO series_tags(series_id,tag_id) VALUES({sid},1),({sid},2);
        INSERT INTO movie_tags(movie_id,tag_id) VALUES({mid},3);
        UPDATE file_metadata SET quality_id=7 WHERE media_type='tv';")).await?;
    let (status, totals) = request(address, "GET", "/api/v1/tv/statistics", "").await;
    assert_eq!(status, 200, "{totals}");
    assert_eq!(totals["episodes"], 3);
    assert_eq!(totals["files"], 2, "shared files are counted only once");
    assert_eq!(totals["bytes"], 150);
    assert_eq!(
        totals["profiles"],
        json!([{"id":1,"name":"TV","titles":1,"files":2,"bytes":150}])
    );
    assert_eq!(totals["qualities"][0]["id"], 7);
    assert_eq!(totals["qualities"][0]["titles"], 1);
    assert_eq!(totals["qualities"][0]["files"], 2);
    // Overlapping tags count each file once per group, never twice in the summary.
    assert_eq!(
        totals["tags"],
        json!([
            {"id":2,"name":"second","titles":1,"files":2,"bytes":150},
            {"id":1,"name":"shared","titles":1,"files":2,"bytes":150}
        ])
    );
    // Setting an unchanged season flag preserves the individual episode override.
    for patch in [
        json!({"monitored":false}),
        json!({"seasons":[{"number":1,"monitored":true}]}),
    ] {
        assert_eq!(
            request(address, "PUT", &format!("{tv}/{sid}"), &patch.to_string())
                .await
                .0,
            200
        );
    }
    assert_eq!(
        conn.query("SELECT monitored FROM episodes WHERE id=2", ())
            .await?
            .next()
            .await?
            .unwrap()
            .get::<i64>(0)?,
        0
    );
    for flag in [false, true] {
        assert_eq!(
            request(
                address,
                "PUT",
                &format!("{tv}/{sid}"),
                &json!({"seasons":[{"number":1,"monitored":flag}]}).to_string()
            )
            .await
            .0,
            200
        );
        assert_eq!(
            conn.query("SELECT sum(monitored) FROM episodes WHERE season=1", ())
                .await?
                .next()
                .await?
                .unwrap()
                .get::<i64>(0)?,
            if flag { 2 } else { 0 }
        );
    }
    assert_eq!(
        conn.query("SELECT monitored FROM episodes WHERE id=3", ())
            .await?
            .next()
            .await?
            .unwrap()
            .get::<i64>(0)?,
        1
    );
    conn.execute(
        "UPDATE file_metadata SET size=NULL WHERE episode_file_id=11",
        (),
    )
    .await?;
    let (_, item) = request(address, "GET", &format!("{tv}/{sid}"), "").await;
    assert!(item["statistics"]["size_on_disk"].is_null());
    assert_eq!(item["statistics"]["known_size_file_count"], 1);
    for (route, patch) in [
        (format!("{tv}/{sid}"), json!({"path":"/moved"})),
        (format!("{tv}/{sid}"), json!({"move_files":true})),
        (format!("{movies}/{mid}"), json!({"search_on_add":true})),
        (format!("{movies}/{mid}"), json!({"series_type":"anime"})),
        (
            format!("{tv}/{sid}"),
            json!({"minimum_availability":"released"}),
        ),
        (format!("{tv}/{sid}"), json!({"monitored":null})),
        (
            format!("{tv}/{sid}"),
            json!({"seasons":[{"number":99,"monitored":false}]}),
        ),
    ] {
        let (status, error) = request(address, "PUT", &route, &patch.to_string()).await;
        // Missing seasons are validly shaped references; unsupported fields are malformed patches.
        assert_eq!(
            status,
            if patch.get("seasons").is_some() {
                404
            } else {
                400
            },
            "{error}"
        );
    }
    for query in [
        "limit=0",
        "limit=501",
        "offset=-1",
        "ids=1,1",
        "ids=0",
        "tmdb_id=1",
        "ids=1&tvdb_id=100",
        "unknown=1",
    ] {
        assert_eq!(
            request(address, "GET", &format!("{tv}?{query}"), "")
                .await
                .0,
            400,
            "{query}"
        );
    }
    let (_, page) = request(address, "GET", &format!("{movies}?limit=1&offset=1"), "").await;
    assert_eq!(page["total"], 2);
    assert_eq!(page["items"][0]["id"], second_id);
    let (_, page) = request(address, "GET", &format!("{tv}?tvdb_id=100"), "").await;
    assert_eq!(page["items"][0]["id"], sid);
    let (_, page) = request(address, "GET", &format!("{movies}?tmdb_id=500"), "").await;
    assert_eq!(page["items"][0]["id"], mid);
    // A missing later target cannot commit the earlier monitoring change.
    let (status, _) = request(
        address,
        "PUT",
        &format!("{movies}/editor"),
        &json!({"ids":[mid,999999],"patch":{"monitored":false}}).to_string(),
    )
    .await;
    assert_eq!(status, 404);
    assert!(
        request(address, "GET", &format!("{movies}/{mid}"), "")
            .await
            .1["monitored"]
            .as_bool()
            .unwrap()
    );
    conn.execute_batch(&format!("CREATE TRIGGER fail_late_library BEFORE UPDATE ON movies WHEN NEW.id={second_id} BEGIN SELECT RAISE(ABORT,'synthetic failure'); END;")).await?;
    let (status,_)=request(address,"PUT",&format!("{movies}/bulk"),&json!({"items":[{"id":mid,"patch":{"monitored":false,"minimum_availability":"announced"}},{"id":second_id,"patch":{"monitored":false}}]}).to_string()).await;
    assert_eq!(status, 500);
    let (_, movie) = request(address, "GET", &format!("{movies}/{mid}"), "").await;
    assert_eq!(movie["monitored"], true);
    assert_eq!(movie["settings"]["minimum_availability"], "released");
    conn.execute_batch("DROP TRIGGER fail_late_library;")
        .await?;
    assert_eq!(
        request(
            address,
            "PUT",
            &format!("{movies}/editor"),
            &json!({"ids":[mid,second_id],"patch":{"monitored":false}}).to_string()
        )
        .await
        .0,
        200
    );
    assert_eq!(
        request(
            address,
            "PUT",
            &format!("{tv}/{sid}"),
            r#"{"quality_profile_id":null}"#
        )
        .await
        .0,
        200
    );
    let (_, item) = request(address, "GET", &format!("{tv}/{sid}"), "").await;
    assert!(item["settings"]["quality_profile_id"].is_null());
    assert_eq!(item["settings"]["series_type"], "anime");
    // Eligibility counts aired monitored episodes and any existing association, even unmonitored.
    conn.execute_batch(&format!("INSERT INTO episodes(id,series_id,season,number,title,monitored,air_date_utc) VALUES(4,{sid},1,4,'Past',1,'2000-01-01T00:00:00Z'),(5,{sid},1,5,'Future',1,'2999-01-01T00:00:00Z'),(6,{sid},1,6,'Unknown',1,NULL),(7,{sid},1,7,'Past ignored',0,'2000-01-01T00:00:00Z'); UPDATE episodes SET monitored=0 WHERE id=2; INSERT INTO movie_files(id,movie_id,path) VALUES(10,{mid},'/movie/same-id.mkv'); INSERT INTO file_metadata(media_type,movie_file_id,size) VALUES('movies',10,777);")).await?;
    let (_, item) = request(address, "GET", &format!("{tv}/{sid}"), "").await;
    assert_eq!(item["statistics"]["total_episode_count"], 7);
    assert_eq!(item["statistics"]["episode_count"], 4);
    assert_eq!(item["statistics"]["episode_file_count"], 3);
    let (_, item) = request(address, "GET", &format!("{movies}/{mid}"), "").await;
    assert_eq!(item["statistics"]["file_count"], 1);
    assert_eq!(item["statistics"]["size_on_disk"], 777);
    assert!(item["statistics"]["episode_count"].is_null());
    conn.execute(
        "UPDATE file_metadata SET size=NULL WHERE movie_file_id=10",
        (),
    )
    .await?;
    let (_, item) = request(address, "GET", &format!("{movies}/{mid}"), "").await;
    assert!(item["statistics"]["size_on_disk"].is_null());
    assert_eq!(item["statistics"]["known_size_file_count"], 0);
    let (status, totals) = request(address, "GET", "/api/v1/movies/statistics", "").await;
    assert_eq!(status, 200, "{totals}");
    assert_eq!(totals["files"], 1);
    assert!(totals["bytes"].is_null());
    assert!(totals["episodes"].is_null());
    assert_eq!(
        totals["qualities"],
        json!([{"id":null,"name":null,"titles":1,"files":1,"bytes":null}])
    );
    assert_eq!(
        totals["tags"],
        json!([
            {"id":null,"name":null,"titles":1,"files":0,"bytes":0},
            {"id":3,"name":"shared","titles":1,"files":1,"bytes":null}
        ])
    );
    let (_, empty) = request(address, "GET", "/api/v1/movies/statistics?q=absent-919", "").await;
    assert_eq!(empty["titles"], 0);
    assert_eq!(empty["bytes"], 0);
    for key in ["profiles", "qualities", "tags"] {
        assert_eq!(empty[key], json!([]));
    }
    let (status, updated) = request(address,"PUT",&format!("{movies}/bulk"),&json!({"items":[{"id":mid,"patch":{"minimum_availability":null}},{"id":second_id,"patch":{"minimum_availability":"in_cinemas"}}]}).to_string()).await;
    assert_eq!(status, 200, "{updated}");
    assert!(updated[0]["settings"]["minimum_availability"].is_null());
    assert_eq!(updated[1]["settings"]["minimum_availability"], "in_cinemas");
    for (route, payload) in [
        (tv, json!({"title":"Bad","tvdb_id":200,"path":"relative"})),
        (tv, json!({"title":"Bad","tvdb_id":200,"path":"/a/../b"})),
        (tv, json!({"title":"Bad","tmdb_id":200,"path":"/bad-tv"})),
        (
            movies,
            json!({"title":"Bad","tvdb_id":200,"path":"/bad-movie"}),
        ),
        (
            movies,
            json!({"metadata_id":50,"title":"Overwrite","path":"/bad-adoption"}),
        ),
    ] {
        let (status, error) = request(address, "POST", route, &payload.to_string()).await;
        assert_eq!(status, 400, "{error}");
    }
    // A failure during season propagation must restore both season and already-updated leaves.
    conn.execute_batch("CREATE TRIGGER fail_episode_monitor BEFORE UPDATE OF monitored ON episodes WHEN NEW.id=2 BEGIN SELECT RAISE(ABORT,'synthetic leaf failure'); END;").await?;
    let (status, _) = request(
        address,
        "PUT",
        &format!("{tv}/{sid}"),
        &json!({"quality_profile_id":1,"seasons":[{"number":1,"monitored":false}]}).to_string(),
    )
    .await;
    assert_eq!(status, 500);
    let (_, item) = request(address, "GET", &format!("{tv}/{sid}"), "").await;
    assert!(item["settings"]["quality_profile_id"].is_null());
    assert_eq!(item["seasons"][1]["monitored"], true);
    assert_eq!(
        conn.query("SELECT monitored FROM episodes WHERE id=1", ())
            .await?
            .next()
            .await?
            .unwrap()
            .get::<i64>(0)?,
        1
    );
    conn.execute_batch("DROP TRIGGER fail_episode_monitor;")
        .await?;
    let csv = (1..=201)
        .map(|v| v.to_string())
        .collect::<Vec<_>>()
        .join(",");
    assert_eq!(
        request(address, "GET", &format!("{tv}?ids={csv}"), "")
            .await
            .0,
        400
    );
    let huge = json!({"title":"x".repeat(256 * 1024),"tvdb_id":200,"path":"/large"}).to_string();
    assert_eq!(request(address, "POST", tv, &huge).await.0, 413);
    assert_eq!(
        request(address, "GET", &format!("{movies}/999999"), "")
            .await
            .0,
        404
    );
    let (_, legacy) = request(address, "GET", "/api/v1/series", "").await;
    assert_eq!(legacy.as_array().unwrap().len(), 1);
    assert_eq!(legacy[0]["title"], "Show");
    // Imported roots may retain a trailing slash; they still own descendant paths.
    conn.execute("UPDATE series SET path='/old-root/' WHERE id=?1", [sid])
        .await?;
    for (route, payload) in [
        (
            tv,
            json!({"title":"Nested TV","tvdb_id":700,"path":"/old-root/child"}),
        ),
        (
            movies,
            json!({"title":"Nested movie","tmdb_id":700,"path":"/old-root/child"}),
        ),
    ] {
        let (status, error) = request(address, "POST", route, &payload.to_string()).await;
        assert_eq!(status, 409, "{error}");
        assert_eq!(error["error"]["code"], "library_conflict");
    }
    let (_, before) = request(address, "GET", &format!("{tv}/{sid}"), "").await;
    assert_eq!(before["path"], "/old-root/");
    // An unsupported move flag must reject the entire otherwise-valid mutation.
    let (status, error) = request(
        address,
        "PUT",
        &format!("{tv}/{sid}?move_files=true"),
        &json!({"monitored":!before["monitored"].as_bool().unwrap()}).to_string(),
    )
    .await;
    assert_eq!(status, 400, "{error}");
    assert_eq!(error["error"]["code"], "invalid_request");
    let (_, after) = request(address, "GET", &format!("{tv}/{sid}"), "").await;
    assert_eq!(after["monitored"], before["monitored"]);
    assert_eq!(after["path"], "/old-root/");
    server.abort();
    let _ = server.await;
    drop(conn);
    drop(db);
    let reopened = Database::open_local(&db_path).await?;
    let c = reopened.connect().await?;
    assert_eq!(
        c.query("SELECT sum(monitored) FROM movies", ())
            .await?
            .next()
            .await?
            .unwrap()
            .get::<i64>(0)?,
        0
    );
    assert_eq!(
        c.query("SELECT count(*) FROM episode_files", ())
            .await?
            .next()
            .await?
            .unwrap()
            .get::<i64>(0)?,
        2
    );
    Ok(())
}

#[tokio::test]
async fn library_preferences_validate_scope_and_reject_stale_writes() -> Result<(), Error> {
    let files = Sandbox::new();
    let db = Arc::new(Database::open_local(files.0.join("prefs.db")).await?);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let app = library::router(db);
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let path = "/api/v1/config/ui";
    let (status, mut settings) = request(addr, "GET", path, "").await;
    assert_eq!(status, 200);
    assert_eq!(settings["revision"], 0);
    assert_eq!(settings["library"]["default_domain"], "tv");
    settings["library"]["default_domain"] = json!("movies");
    settings["library"]["movies"] =
        json!({"layout":"posters","sort":"year","descending":true,"limit":10,"filters":["Harbor"]});
    for (field, value) in [
        ("limit", json!(501)),
        ("sort", json!("path")),
        ("layout", json!("oversize")),
        ("filters", json!(["a", "A"])),
        ("filters", json!(vec!["a"; 33])),
    ] {
        let mut invalid = settings.clone();
        invalid["library"]["tv"][field] = value;
        assert_eq!(
            request(addr, "PUT", path, &invalid.to_string()).await.0,
            400
        );
    }
    for version in 1..=2 {
        let input = settings.to_string();
        let (status, saved) = request(addr, "PUT", path, &input).await;
        assert_eq!(status, 200, "{saved}");
        settings["revision"] = json!(version);
        assert_eq!(saved, settings);
        assert_eq!(request(addr, "PUT", path, &input).await.0, 409);
        assert_eq!(request(addr, "GET", path, "").await.1, settings);
    }
    server.abort();
    Ok(())
}
