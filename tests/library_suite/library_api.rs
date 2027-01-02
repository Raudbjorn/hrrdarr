mod display;
mod statistics;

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
            // A successful native filter deletion has no representation.
            if status == 204 {
                assert!(body.is_empty());
                Value::Null
            } else {
                serde_json::from_str(body).expect("library response must be JSON")
            },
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

/// The Posters layout needs an address it can load, and only for titles that have a poster.
#[tokio::test]
async fn library_items_link_only_recorded_posters() -> Result<(), Error> {
    let files = Sandbox::new();
    let db = Arc::new(Database::open_local(files.0.join("library.db")).await?);
    db.connect().await?.execute_batch("INSERT INTO series(id,tvdb_id,title,path,poster) VALUES(1,777,'Harbor','/tv/Harbor','/tv/Harbor/poster.jpg'),(2,778,'Lagoon','/tv/Lagoon',NULL);
        INSERT INTO movie_metadata(id,tmdb_id,title) VALUES(5,777,'Harbor'),(6,779,'Lagoon');
        INSERT INTO movies(id,metadata_id,path) VALUES(1,5,'/movies/Harbor'),(2,6,'/movies/Lagoon');
        INSERT INTO artwork_sources(domain,owner_id,cover_type,remote_url,observed_at) VALUES
         ('series',777,'poster','https://artworks.thetvdb.com/a.jpg',1),
         ('movie',777,'poster','https://image.tmdb.org/a.jpg',1),
         ('movie',779,'fanart','https://image.tmdb.org/b.jpg',1);").await?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let app = library::router(db);
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    for (domain, route) in [
        ("tv/series", "/api/v1/artwork/series/777/poster"),
        ("movies", "/api/v1/artwork/movie/777/poster"),
    ] {
        let (status, page) =
            request(address, "GET", &format!("/api/v1/{domain}?limit=10"), "").await;
        assert_eq!(status, 200, "{page}");
        assert_eq!(page["items"][0]["poster"], route);
        assert!(page["items"][1]["poster"].is_null(), "{page}");
    }
    server.abort();
    let _ = server.await;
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
    conn.execute_batch(
        "UPDATE series SET network=CASE id WHEN 1 THEN 'Zulu' WHEN 3 THEN 'Alpha' END;
         UPDATE movie_metadata SET studio=CASE id WHEN 41 THEN 'Zulu' WHEN 43 THEN 'Alpha' END;
         UPDATE movie_metadata SET digital_release='2000-01-01T12:00:00Z' WHERE id=41;
         INSERT INTO episode_files(id,series_id,path) VALUES(7,3,'/tv/third/pack.mkv');
         INSERT INTO movie_files(id,movie_id,path) VALUES(7,3,'/movies/third/file.mkv');
         INSERT INTO file_metadata(media_type,episode_file_id,movie_file_id,quality_id,languages_json,size,release_group)
         VALUES('tv',7,NULL,3,'[1,53]',123,'North'),('movies',NULL,7,3,'[1,58]',456,'South');",
    )
    .await?;
    for (path, domain, field, other) in [
        ("tv/series", "tv", "network", "studio"),
        ("movies", "movies", "studio", "network"),
    ] {
        let specific = if domain == "tv" {
            "network,next_airing,previous_airing,seasons,latest_season,episodes,progress,average_size"
        } else {
            "studio,collection,in_cinemas,digital_release,physical_release,release_date,original_title,wanted,available,has_file,cutoff_unmet,tmdb_rating,imdb_rating,rotten_tomatoes_rating,trakt_rating"
        };
        let url = format!(
            "/api/v1/{path}?sort={field}&columns={specific},status,path,size,genres,rating,certification,original_language,tags,release_groups,qualities,languages,missing,added&limit=1&offset=1"
        );
        let (status, page) = request(addr, "GET", &url, "").await;
        assert_eq!(status, 200, "{page}");
        assert_eq!(page["items"][0]["id"], 1);
        assert_eq!(page["items"][0]["columns"][field], "Zulu");
        assert_eq!(page["items"][0]["columns"]["size"], "0");
        if domain == "movies" {
            assert_eq!(page["items"][0]["columns"]["missing"], "1");
            assert_eq!(page["items"][0]["columns"]["available"], "1");
            assert_eq!(page["items"][0]["columns"]["has_file"], "0");
            assert_eq!(page["items"][0]["columns"]["cutoff_unmet"], "0");
        }
        assert_eq!(
            request(addr, "GET", &format!("/api/v1/{path}?sort={other}"), "")
                .await
                .0,
            400
        );
        let (language, group, bytes) = if domain == "tv" {
            ("53", "North", "123")
        } else {
            ("58", "South", "456")
        };
        let size_url = format!(
            "/api/v1/{path}?sort=size&descending=true&limit=1&columns=size,languages,release_groups"
        );
        let (status, largest) = request(addr, "GET", &size_url, "").await;
        assert_eq!(status, 200, "{largest}");
        assert_eq!(largest["items"][0]["id"], 3);
        assert_eq!(largest["items"][0]["columns"]["size"], bytes);
        assert_eq!(largest["items"][0]["columns"]["release_groups"], group);
        let body = json!({"label":"Network or studio","conditions":[
            {"operator":"field","value":{"field":field,"comparison":"equal","values":["Alpha"]}},
            {"operator":"field","value":{"field":"languages","comparison":"contains","values":[language]}},
            {"operator":"field","value":{"field":"qualities","comparison":"contains","values":["3"]}},
            {"operator":"field","value":{"field":"release_groups","comparison":"contains","values":[group]}},
            {"operator":"field","value":{"field":"size","comparison":"greaterThan","values":["100"]}}
        ]});
        let (status, saved) = request(
            addr,
            "POST",
            &format!("/api/v1/{domain}/custom-filters"),
            &body.to_string(),
        )
        .await;
        assert!((200..300).contains(&status), "{saved}");
        let query = format!(
            "saved_filter={}&filter_revision={}",
            saved["id"],
            saved["revision"].as_str().unwrap()
        );
        let (status, filtered) = request(addr, "GET", &format!("/api/v1/{path}?{query}"), "").await;
        assert_eq!(status, 200, "{filtered}");
        assert_eq!(filtered["total"], 1);
        assert_eq!(filtered["items"][0]["id"], 3);
        let (status, totals) = request(
            addr,
            "GET",
            &format!("/api/v1/{domain}/statistics?{query}"),
            "",
        )
        .await;
        assert_eq!(status, 200, "{totals}");
        assert_eq!(totals["titles"], 1);
    }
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
            ("sort=path&descending=true&limit=1", 4, vec![3]),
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
            "sort=unknown",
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
    // The unmonitored episode still has a file. A special is not a second season.
    assert_eq!(totals["downloaded_episodes"], 3);
    assert_eq!(totals["monitored_episodes"], 2);
    assert_eq!(totals["seasons"], 1);
    assert_eq!(totals["completed_seasons"], 1);
    assert_eq!(totals["completed_series"], 1);
    assert_eq!(
        totals["series_types"],
        json!([{"id":null,"name":"anime","titles":1,"files":2,"bytes":150}])
    );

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
    let (_, progress) = request(address, "GET", "/api/v1/tv/statistics", "").await;
    // Aired, monitored gaps affect completion even when the parent series is
    // unmonitored. Only monitored series contribute to the missing total.
    assert_eq!(progress["missing_episodes"], 0);
    assert_eq!(progress["unaired_episodes"], 2);
    assert_eq!(progress["completed_seasons"], 0);
    assert_eq!(progress["completed_series"], 0);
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
    assert!(totals["completed_series"].is_null());
    assert_eq!(totals["series_types"], json!([]));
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
    for key in [
        "profiles",
        "qualities",
        "tags",
        "statuses",
        "series_types",
        "roots",
    ] {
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
    settings["library"]["tv"]["sort"] = json!("path");
    settings["library"]["movies"] = json!({"layout":"posters","sort":"studio","descending":true,"limit":10,"filters":["Harbor"],
            "quality_profile_id":12,"root_folder_id":2});
    for (field, value) in [
        ("limit", json!(501)),
        ("sort", json!("studio")),
        ("layout", json!("oversize")),
        ("filters", json!(["a", "A"])),
        ("filters", json!(vec!["a"; 33])),
        ("quality_profile_id", json!(0)),
        ("root_folder_id", json!(-1)),
        ("root_folder_id", json!(9_007_199_254_740_992_i64)),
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

#[tokio::test]
async fn saved_filters_are_complete_scoped_and_checked_before_pagination() -> Result<(), Error> {
    use hrrdarr::{api::MediaDomain, v3};
    let files = Sandbox::new();
    let db = Arc::new(Database::open_local(files.0.join("library.db")).await?);
    db.connect().await?.execute_batch(
 "INSERT INTO series(id,title,path,year,monitored) VALUES
 (1,'Other','/tv/1',2001,1),(2,'100% Alpha','/tv/2',2001,1),(3,'100% Beta','/tv/3',2001,1),
 (4,'100% Gamma','/tv/4',2001,0),(5,'100% Delta','/tv/5',NULL,1);
 INSERT INTO movie_metadata(id,tmdb_id,title,year) SELECT id,id,title,year FROM series;
 INSERT INTO movies(id,metadata_id,path,monitored) SELECT id,id,'/movie/'||id,monitored FROM series;"
 ).await?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let router = library::router(db.clone())
        .nest("/sonarr", v3::router(db.clone(), MediaDomain::Tv))
        .nest("/radarr", v3::router(db, MediaDomain::Movies));
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    for (app, domain, view, path, other) in [
        ("sonarr", "tv", "series", "tv/series", "movies"),
        ("radarr", "movies", "movie", "movies", "tv/series"),
    ] {
        let collection = format!("/{app}/api/v3/customfilter");
        let catalog = format!("/api/v1/{domain}/custom-filters");
        let body = json!({"label":"My titles","type":view,"filters":[
        {"key":"title","type":"contains","value":"%"},
        {"key":"year","type":"equal","value":2001},
        {"key":"monitored","type":"equal","value":true}
        ]});
        let (status, mut saved) = request(addr, "POST", &collection, &body.to_string()).await;
        assert_eq!(status, 201, "{saved}");
        let id = saved["id"].as_i64().unwrap();
        let (status, choices) = request(addr, "GET", &catalog, "").await;
        assert_eq!(status, 200, "{choices}");
        assert_eq!(choices[0]["id"], id);
        assert!(choices[0]["unsupported"].is_null());
        assert_eq!(choices[0]["criteria"].as_array().unwrap().len(), 3);
        let revision = choices[0]["revision"].as_str().unwrap();
        let args = format!("saved_filter={id}&filter_revision={revision}");
        let url = format!("/api/v1/{path}?{args}");
        let stats_url = format!("/api/v1/{domain}/statistics?{args}");
        let (status, totals) = request(addr, "GET", &format!("{stats_url}&q=Alpha"), "").await;
        assert_eq!(status, 200, "{totals}");
        assert_eq!(totals["titles"], 1);
        let (status, page) = request(
            addr,
            "GET",
            &format!("{url}&sort=title&limit=1&offset=1"),
            "",
        )
        .await;
        assert_eq!(status, 200, "{page}");
        assert_eq!(page["total"], 2);
        assert_eq!(page["items"][0]["id"], 3);
        let (_, page) = request(addr, "GET", &format!("{url}&q=alpha"), "").await;
        assert_eq!(page["total"], 1);
        assert_eq!(page["items"][0]["id"], 2);
        assert_eq!(
            request(addr, "GET", &format!("/api/v1/{other}?{args}"), "")
                .await
                .0,
            404
        );
        assert_eq!(
            request(
                addr,
                "GET",
                &format!("/api/v1/{path}?saved_filter={id}"),
                ""
            )
            .await
            .0,
            400
        );
        // One unknown condition invalidates the whole filter, even when others would match.
        saved["filters"]
            .as_array_mut()
            .unwrap()
            .push(json!({"key":"future","type":"equal","value":1}));
        let resource = format!("{collection}/{id}");
        let (status, updated) = request(addr, "PUT", &resource, &saved.to_string()).await;
        assert!(matches!(status, 200 | 202), "{updated}");
        assert_eq!(request(addr, "GET", &url, "").await.0, 409);
        assert_eq!(request(addr, "GET", &stats_url, "").await.0, 409);
        let (_, choices) = request(addr, "GET", &catalog, "").await;
        assert!(choices[0]["unsupported"].is_string());
        assert_eq!(choices[0]["criteria"], json!([]));
        let new_revision = choices[0]["revision"].as_str().unwrap();
        assert_eq!(
            request(addr, "GET", &url.replace(revision, new_revision), "")
                .await
                .0,
            400
        );
        assert_eq!(request(addr, "GET", &resource, "").await.1, saved);
        let mut draft = json!({"label":"Edited","revision":new_revision,"conditions":[
            {"operator":"title_excludes","value":"alpha"},
            {"operator":"year_after","value":2000},
            {"operator":"year_before","value":2002},
            {"operator":"monitored","value":true}
        ]});
        // Native editors must never replace or delete an unknown V3 condition.
        assert_eq!(
            request(addr, "PUT", &format!("{catalog}/{id}"), &draft.to_string())
                .await
                .0,
            400
        );
        assert_eq!(
            request(
                addr,
                "DELETE",
                &format!("{catalog}/{id}?revision={new_revision}"),
                ""
            )
            .await
            .0,
            400
        );
        assert_eq!(request(addr, "GET", &resource, "").await.1, saved);
        draft["revision"] = Value::Null;
        let (status, created) = request(addr, "POST", &catalog, &draft.to_string()).await;
        assert_eq!(status, 201, "{created}");
        assert_eq!(created["conditions"], draft["conditions"]);
        let created_id = created["id"].as_i64().unwrap();
        let old = created["revision"].as_str().unwrap();
        let edit = format!("{catalog}/{created_id}");
        let (_, page) = request(
            addr,
            "GET",
            &format!("/api/v1/{path}?saved_filter={created_id}&filter_revision={old}"),
            "",
        )
        .await;
        assert_eq!(page["total"], 2, "{page}");
        let (_, wire) = request(addr, "GET", &format!("{collection}/{created_id}"), "").await;
        assert_eq!(
            wire["filters"][0],
            json!({"key":"title","type":"notContains","value":"alpha"})
        );
        draft["revision"] = json!(old);
        draft["conditions"] = json!([{"operator":"title_equals","value":"100% beta"}]);
        let (status, changed) = request(addr, "PUT", &edit, &draft.to_string()).await;
        assert_eq!(status, 200, "{changed}");
        let revision = changed["revision"].as_str().unwrap();
        assert_ne!(revision, old);
        assert_eq!(request(addr, "PUT", &edit, &draft.to_string()).await.0, 409);
        assert_eq!(
            request(addr, "DELETE", &format!("{edit}?revision={old}"), "")
                .await
                .0,
            409
        );
        assert_eq!(
            request(addr, "DELETE", &format!("{edit}?revision={revision}"), "")
                .await
                .0,
            204
        );
        assert_eq!(
            request(addr, "GET", &format!("{collection}/{created_id}"), "")
                .await
                .0,
            404
        );

        // Each V3 mount can store a statistics-only filter. A library query
        // cannot accidentally apply that filter to a bulk selection.
        let body = json!({"label":"Off","type":"statistics","filters":[
            {"key":"monitored","type":"notEqual","value":[true]}
        ]});
        let (status, created) = request(addr, "POST", &collection, &body.to_string()).await;
        assert_eq!(status, 201, "{created}");
        let (_, filters) = request(addr, "GET", &catalog, "").await;
        let filter = filters
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["id"] == created["id"])
            .unwrap();
        assert_eq!(
            filter["conditions"],
            json!([{"operator":"monitored","value":false}])
        );
        let query = format!(
            "saved_filter={}&filter_revision={}",
            filter["id"],
            filter["revision"].as_str().unwrap()
        );
        let (status, totals) = request(
            addr,
            "GET",
            &format!("/api/v1/{domain}/statistics?{query}"),
            "",
        )
        .await;
        assert_eq!(status, 200, "{totals}");
        assert_eq!(totals["titles"], 1);
        assert_eq!(totals["monitored"], 0);
        if domain == "tv" {
            let (status, page) = request(
                addr,
                "GET",
                &format!("/api/v1/tv/statistics/series?{query}&limit=1"),
                "",
            )
            .await;
            assert_eq!(status, 200, "{page}");
            assert_eq!(page["total"], totals["titles"]);
            assert_eq!(page["items"][0]["monitored"], false);
        }
        assert_eq!(
            request(addr, "GET", &format!("/api/v1/{path}?{query}"), "")
                .await
                .0,
            400
        );
    }
    server.abort();
    Ok(())
}

#[tokio::test]
async fn saved_selections_match_library_pages_and_statistics() -> Result<(), Error> {
    let files = Sandbox::new();
    let db = Arc::new(Database::open_local(files.0.join("library.db")).await?);
    db.connect().await?.execute_batch(
        "INSERT INTO series(id,title,path,status) VALUES
          (1,'First','/tv/%_//first','continuing'),(2,'Second','/tv/%_old/second','ended'),(3,'Third','/tv/ab/third',NULL);
         INSERT INTO seasons(series_id,number) VALUES(1,1),(2,1);
         INSERT INTO episodes(series_id,season,number,title,air_date_utc) VALUES
          (1,1,1,'A','2000-01-01'),(2,1,1,'B','2000-01-01');
         INSERT INTO movie_metadata(id,tmdb_id,title,status) SELECT id,id,title,'released' FROM series;
         INSERT INTO movies(id,metadata_id,path) SELECT id,id,replace(path,'/tv/','/movies/') FROM series;
         INSERT INTO quality_profiles(id,media_type,name) VALUES(1,'tv','HD'),(2,'movies','HD');
         INSERT INTO library_settings(media_type,series_id,movie_id,series_type,quality_profile_id) VALUES
           ('tv',1,NULL,'daily',1),('tv',2,NULL,'daily',1),('movies',NULL,1,NULL,2),('movies',NULL,2,NULL,2);
         INSERT INTO tags(id,media_type,label) VALUES(1,'tv','a'),(2,'tv','b'),(3,'movies','a'),(4,'movies','b');
         INSERT INTO series_tags(series_id,tag_id) VALUES(1,1),(1,2),(2,2);
         INSERT INTO movie_tags(movie_id,tag_id) VALUES(1,3),(1,4),(2,4);
         INSERT INTO root_folders(id,media_type,path) VALUES(11,'tv','/tv/%_'),(12,'movies','/movies/%_');"
    ).await?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let app = library::router(db);
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    for (domain, path, profile, root_id, tags, status_name) in [
        ("tv", "tv/series", 1, 11, [1, 2], "continuing"),
        ("movies", "movies", 2, 12, [3, 4], "released"),
    ] {
        let catalog = format!("/api/v1/{domain}/custom-filters");
        for (mode, target) in [("includes", 1), ("excludes", 3)] {
            // Both tags match owner 1. Literal '%' and '_' and the trailing
            // boundary keep sibling roots out. Owner 3 has no settings or tags.
            let mut conditions = vec![
                json!({"operator":format!("tag_{mode}"),"value":tags}),
                json!({"operator":format!("profile_{mode}"),"value":[profile]}),
                json!({"operator":format!("root_{mode}"),"value":[format!("/{domain}/%_/")]}),
            ];
            if domain == "tv" {
                conditions
                    .push(json!({"operator":format!("type_{mode}"),"value":["daily","anime"]}));
            }
            let body = json!({"label":mode,"revision":null,"conditions":conditions});
            let (status, saved) = request(addr, "POST", &catalog, &body.to_string()).await;
            assert_eq!(status, 201, "{saved}");
            let query = format!(
                "saved_filter={}&filter_revision={}",
                saved["id"],
                saved["revision"].as_str().unwrap()
            );
            let (status, page) = request(addr, "GET", &format!("/api/v1/{path}?{query}"), "").await;
            assert_eq!(status, 200, "{page}");
            assert_eq!(page["total"], 1);
            assert_eq!(page["items"][0]["id"], target);
            let (status, stats) = request(
                addr,
                "GET",
                &format!("/api/v1/{domain}/statistics?{query}"),
                "",
            )
            .await;
            assert_eq!(status, 200, "{stats}");
            assert_eq!(stats["titles"], page["total"]);
            // Matching multiple tags must not duplicate a root. Excluded,
            // unassigned owners remain visible in their own group.
            let root = if target == 1 {
                json!({"id":root_id,"name":format!("/{domain}/%_"),"titles":1,"files":0,"bytes":0})
            } else {
                json!({"id":null,"name":null,"titles":1,"files":0,"bytes":0})
            };
            assert_eq!(stats["roots"], json!([root]));
            if target == 1 {
                assert_eq!(stats["statuses"][0]["name"], status_name);
                assert_eq!(stats["tags"].as_array().unwrap().len(), 2);
            }
            if domain == "tv" {
                assert_eq!(stats["missing_episodes"], if target == 1 { 1 } else { 0 });
            }
        }
        for invalid in [
            json!({"operator":"profile_excludes","value":[]}),
            json!({"operator":"tag_includes","value":[1,1]}),
            json!({"operator":"root_excludes","value":["/a","/a/../b"]}),
            json!({"operator":"type_includes","value":[if domain=="tv"{"other"}else{"daily"}]}),
        ] {
            let body = json!({"label":"Invalid","revision":null,"conditions":[invalid]});
            assert_eq!(
                request(addr, "POST", &catalog, &body.to_string()).await.0,
                400,
                "{body}"
            );
        }
    }
    server.abort();
    Ok(())
}

#[tokio::test]
async fn movie_discovery_scopes_snapshots_and_commits_only_current_batches() -> Result<(), Error> {
    use hrrdarr::{api::MediaDomain, v3};
    let files = Sandbox::new();
    let db = Arc::new(Database::open_local(files.0.join("library.db")).await?);
    let c = db.connect().await?;
    c.execute_batch(
 "INSERT INTO root_folders(id,media_type,path) VALUES(1,'movies','/films');
 INSERT INTO quality_profiles(id,media_type,name) VALUES(2,'movies','HD');
 INSERT INTO import_lists(id,media_type,name,implementation,enabled,enable_automatic_add,minimum_availability,series_type,season_folder,settings_json,created_at,updated_at) VALUES
 ('00000000-0000-0000-0000-000000000001','movies','A','tmdb',1,0,'released',NULL,NULL,'{}',1,1),
 ('00000000-0000-0000-0000-000000000002','movies','B','tmdb',1,0,'released',NULL,NULL,'{}',1,1),
 ('00000000-0000-0000-0000-000000000003','movies','Disabled','tmdb',0,0,'released',NULL,NULL,'{}',1,1),
 ('00000000-0000-0000-0000-000000000004','tv','A','tmdb',1,0,NULL,'standard',1,'{}',1,1);
 INSERT INTO import_list_items(list_id,key,seq,tmdb_id,title,year,updated_at)
 SELECT id,'tmdb:1',1,1,'First',2000,1 FROM import_lists;
 INSERT INTO import_list_items(list_id,key,seq,tmdb_id,title,year,updated_at)
 SELECT id,'tmdb:2',2,2,'Second',2020,1 FROM import_lists WHERE media_type='movies' AND name='A';
 INSERT INTO import_list_items(list_id,key,seq,tmdb_id,title,year,updated_at)
 SELECT id,'tmdb:3',3,3,'Hidden',2021,1 FROM import_lists WHERE media_type='tv' OR enabled=0;
 UPDATE import_list_items SET imdb_id=CASE WHEN tmdb_id=2 THEN 'tt0000002'
 WHEN list_id='00000000-0000-0000-0000-000000000001' THEN 'tt0000001' ELSE 'tt9999999' END;
 INSERT INTO import_list_exclusions(media_type,external_id,title,created_at) VALUES('tv',1,'TV',1);"
 ).await?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    // The metadata service is unreachable.
    let client = hrrdarr::metadata::MetadataClient::with_origins(
        "http://127.0.0.1:9/",
        "http://127.0.0.1:9/",
    )?;
    let router = library::router(db.clone())
        .merge(library::metadata_router(db.clone(), Arc::new(client)))
        .nest("/radarr", v3::router(db, MediaDomain::Movies));
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let feed = "/api/v1/movies/discover";
    let wire = "/radarr/api/v3/importlist/movie";
    let (status, page) = request(addr, "GET", &format!("{feed}?limit=1&sort=lists"), "").await;
    assert_eq!(status, 200, "{page}");
    assert_eq!(page["total"], 2);
    assert_eq!(page["items"][0]["list_count"], 2);
    assert_eq!(page["items"][0]["tmdb_id"], 1);
    // Use the same deterministic source for all uncatalogued identity fields.
    assert_eq!(page["items"][0]["imdb_id"], "tt0000001");
    let (_, next) = request(addr, "GET", &format!("{feed}?q=second&sort=newest"), "").await;
    assert_eq!(next["total"], 1);
    assert_eq!(next["items"][0]["tmdb_id"], 2);
    let (status, items) = request(addr, "GET", wire, "").await;
    assert_eq!(status, 200, "{items}");
    assert_eq!(items[0]["lists"].as_array().unwrap().len(), 2);
    // Reasoning (#122): remote sources now come from the feed snapshot. Without one they add
    // nothing, so a request for them returns the list candidates (and queues a refresh) instead
    // of the former 400.
    assert_eq!(
        request(addr, "GET", &format!("{wire}?includeTrending=true"), "")
            .await
            .1,
        items
    );
    // Every list ID is stable and the false switches still mean local-only.
    assert_eq!(
        request(
            addr,
            "GET",
            &format!(
                "{wire}?includeRecommendations=false&includeTrending=false&includePopular=false"
            ),
            ""
        )
        .await
        .1,
        items
    );
    for query in [
        "includePopular=yes",
        "includeTrending=false&includeTrending=false",
    ] {
        assert_eq!(
            request(addr, "GET", &format!("{wire}?{query}"), "").await.0,
            400
        );
    }
    // The reference ignores parameters it does not declare and matches declared ones in any case.
    assert_eq!(
        request(addr, "GET", &format!("{wire}?unknown=x"), "")
            .await
            .1,
        items
    );
    for query in ["limit=0", "limit=101", "sort=unknown", "domain=tv"] {
        assert_eq!(
            request(addr, "GET", &format!("{feed}?{query}"), "").await.0,
            400
        );
    }
    let (_, second) = request(
        addr,
        "GET",
        &format!("{feed}?limit=1&offset=1&sort=lists"),
        "",
    )
    .await;
    assert_eq!(second["items"][0]["tmdb_id"], 2);
    let (_, empty) = request(addr, "GET", &format!("{feed}?offset=2"), "").await;
    assert_eq!(empty["total"], 2);
    assert_eq!(empty["items"], json!([]));
    let one = json!({"tmdb_id":1,"title":"First","year":2000});
    let two = json!({"tmdb_id":2,"title":"Second","year":2020});
    // Reasoning (#122): batches name the feed revision they were selected from; 0 is "no remote
    // snapshot yet", which is the state of this fixture.
    let mut add = json!({"action":"add","revision":0,"root_folder_id":1,"quality_profile_id":2,"monitored":true,"minimum_availability":"announced","movies":[one,two]});
    for movies in [json!([]), json!([one, one]), json!(vec![one.clone(); 26])] {
        let invalid = json!({"action":"exclude","revision":0,"movies":movies});
        assert_eq!(
            request(addr, "POST", feed, &invalid.to_string()).await.0,
            400
        );
    }
    // The catalog is authoritative even when the selected title came from a list.
    c.execute(
        "INSERT INTO movie_metadata(tmdb_id,title,year) VALUES(2,'New title',2022)",
        (),
    )
    .await?;
    let changed = json!({"action":"exclude","revision":0,"movies":[one,two]});
    assert_eq!(
        request(addr, "POST", feed, &changed.to_string()).await.0,
        409
    );
    let (_, current) = request(addr, "GET", &format!("{feed}?sort=newest"), "").await;
    assert_eq!(current["total"], 2);
    assert_eq!(current["items"][0]["title"], "New title");
    assert_eq!(current["items"][0]["year"], 2022);
    // A catalog row with a null identifier is still authoritative.
    assert_eq!(current["items"][0]["imdb_id"], Value::Null);
    c.execute(
        "UPDATE movie_metadata SET title='Second',year=2020 WHERE tmdb_id=2",
        (),
    )
    .await?;
    // A folder is named from the catalog, so a movie only a list knows needs the metadata service.
    let (status, failed) = request(addr, "POST", feed, &add.to_string()).await;
    assert!(status >= 500, "{status} {failed}");
    assert_eq!(request(addr, "GET", feed, "").await.1["total"], 2);
    c.execute(
        "INSERT INTO movie_discovery_candidates(tmdb_id,title,year,popular_rank) VALUES(1,'First',2000,0)",
        (),
    )
    .await?;
    // The folder and its fallback with the ID are both taken (#452).
    // A conflict on the second movie must roll back the first membership too.
    c.execute(
        "INSERT INTO series(title,path) VALUES('Clash','/films/Second (2020)'),('Clash','/films/Second (2020) [tmdb-2]')",
        (),
    )
    .await?;
    assert_eq!(request(addr, "POST", feed, &add.to_string()).await.0, 409);
    assert_eq!(request(addr, "GET", feed, "").await.1["total"], 2);
    let exclude = json!({"action":"exclude","revision":0,"movies":[two]});
    assert_eq!(
        request(addr, "POST", feed, &exclude.to_string()).await.1["excluded"],
        json!([2])
    );
    assert_eq!(request(addr, "POST", feed, &add.to_string()).await.0, 409);
    add["movies"] = json!([one]);
    let (status, result) = request(addr, "POST", feed, &add.to_string()).await;
    assert_eq!(status, 200, "{result}");
    let id = result["added"][0].as_i64().unwrap();
    let (_, item) = request(addr, "GET", &format!("/api/v1/movies/{id}"), "").await;
    assert_eq!(item["path"], "/films/First (2000)");
    assert_eq!(item["imdb_id"], "tt0000001");
    assert_eq!(item["settings"]["minimum_availability"], "announced");
    // Reasoning (#122): like the reference, V3 marks library and excluded titles instead of
    // hiding them; the native feed above still hides both.
    let marked = request(addr, "GET", wire, "").await.1;
    assert_eq!(marked.as_array().unwrap().len(), 2, "{marked}");
    assert_eq!(marked[0]["tmdbId"], 1);
    assert_eq!(marked[0]["isExisting"], true);
    assert_eq!(marked[1]["tmdbId"], 2);
    assert_eq!(marked[1]["isExcluded"], true);
    assert_eq!(request(addr, "GET", feed, "").await.1["total"], 0);
    c.execute("INSERT INTO import_list_items(list_id,key,seq,tmdb_id,title,year,imdb_id,updated_at) VALUES('00000000-0000-0000-0000-000000000001','tmdb:4',4,4,'Fourth',2004,'tt0000004',1)",()).await?;
    c.execute(
        "INSERT INTO tags(id,media_type,label) VALUES(1,'tv','shared'),(2,'movies','shared')",
        (),
    )
    .await?;
    let input = json!([{"tmdbId":4,"title":"Fourth","year":2004,"qualityProfileId":2,"path":"/films/Fourth",
        "monitored":false,"minimumAvailability":"inCinemas","tags":[2]}]);
    // Reject unsupported actions before any write, including when the movie is otherwise valid.
    for (field, value) in [
        ("tvdbId", json!(4)),
        ("addOptions", json!({"searchForMovie":"yes"})),
        ("qualityProfileId", json!(0)),
    ] {
        let mut invalid = input.clone();
        invalid[0][field] = value;
        assert_eq!(
            request(addr, "POST", wire, &invalid.to_string()).await.0,
            400
        );
    }
    let (status, added) = request(addr, "POST", wire, &input.to_string()).await;
    assert_eq!(status, 200, "{added}");
    assert_eq!(added[0]["tmdbId"], 4);
    assert_eq!(added[0]["imdbId"], "tt0000004");
    assert_eq!(added[0]["tags"], json!([2]));
    assert_eq!(added[0]["monitored"], false);
    assert_eq!(added[0]["minimumAvailability"], "inCinemas");
    let (_, record) = request(
        addr,
        "GET",
        &format!("/api/v1/movies/{}", added[0]["id"]),
        "",
    )
    .await;
    assert_eq!(record["imdb_id"], "tt0000004");
    assert_eq!(record["tag_ids"], json!([2]));
    assert_eq!(record["settings"]["minimum_availability"], "in_cinemas");
    assert_eq!(record["settings"]["quality_profile_id"], 2);
    assert_eq!(request(addr, "POST", wire, &input.to_string()).await.0, 409);
    // The unpaged V3 array must not silently truncate a large saved list.
    c.execute_batch(
        "WITH RECURSIVE ids(n) AS (VALUES(10) UNION ALL SELECT n+1 FROM ids WHERE n<1010)
         INSERT INTO import_list_items(list_id,key,seq,tmdb_id,title,year,updated_at)
         SELECT '00000000-0000-0000-0000-000000000001','tmdb:'||n,n,n,'Other',2020,1 FROM ids;",
    )
    .await?;
    // #726: the array includes catalog facts and can be posted back with a root
    // instead of a path. Only admitted public artwork can supply a remote URL.
    c.execute_batch(
        "INSERT INTO movie_metadata(tmdb_id,title,year,runtime,status,genres_json,overview,studio,in_cinemas)
         VALUES(10,'Other',2020,111,'in_cinemas','[\"Drama\"]','Plot','Studio','2020-01-01 00:00:00');
         UPDATE movie_metadata SET ratings_json='[{\"source\":\"imdb\",\"value\":7.9,\"votes\":2000,\"type\":\"user\"}]' WHERE tmdb_id=10;
         INSERT INTO artwork_sources(domain,owner_id,cover_type,remote_url,observed_at)
         VALUES('movie',10,'fanart','https://private.invalid/art',1),
               ('movie',10,'poster','https://image.tmdb.org/t/p/original/other.jpg',1);
         INSERT INTO movie_collections(tmdb_id,title) VALUES(88,'Saga');
         INSERT INTO movie_collection_members(collection_id,metadata_id)
         SELECT c.id,m.id FROM movie_collections c,movie_metadata m WHERE c.tmdb_id=88 AND m.tmdb_id=10;",
    )
    .await?;
    let (status, movies) = request(addr, "GET", wire, "").await;
    assert_eq!(status, 200);
    let movies = movies.as_array().unwrap();
    assert_eq!(movies.len(), 1004);
    let movie = movies.iter().find(|m| m["tmdbId"] == 10).unwrap();
    assert_eq!(movie["overview"], "Plot");
    assert_eq!(movie["genres"], json!(["Drama"]));
    assert_eq!(movie["runtime"], 111);
    assert_eq!(movie["status"], "inCinemas");
    assert_eq!(movie["studio"], "Studio");
    assert_eq!(movie["ratings"]["imdb"]["votes"], 2000);
    // An absent popularity measurement is distinct from a measured zero.
    assert_eq!(movie.get("popularity"), Some(&serde_json::Value::Null));
    assert_eq!(movie["inCinemas"], "2020-01-01T00:00:00Z");
    assert_eq!(movie["collection"]["tmdbId"], 88);
    // Discovery distinguishes the authenticated cache route from the public poster source.
    assert_eq!(
        movie["images"][0]["url"],
        "/radarr/MediaCover/movie/10/poster"
    );
    assert_eq!(
        movie["remotePoster"],
        "https://image.tmdb.org/t/p/original/other.jpg"
    );
    assert_eq!(movie["images"][0]["remoteUrl"], movie["remotePoster"]);
    assert!(!movie.to_string().contains("private.invalid"));
    let (status, last) = request(addr, "GET", &format!("{feed}?limit=1&offset=1000"), "").await;
    assert_eq!(status, 200);
    assert_eq!(last["total"], 1001);
    assert_eq!(last["items"][0]["tmdb_id"], 1010);
    let mut batch = movies
        .iter()
        .filter(|m| m["title"] == "Other")
        .take(26)
        .cloned()
        .collect::<Vec<_>>();
    for item in &mut batch {
        item["qualityProfileId"] = json!(2);
        item["rootFolderPath"] = json!("/films");
        item["addOptions"] = json!({"monitor":"movieOnly","searchForMovie":false});
    }
    // A full movie body can also contain read-only file and grab state.
    batch[0]["grabbed"] = json!(true);
    batch[0]["movieFile"] = json!({"id": 99});
    batch[0]["monitored"] = json!(true);
    batch[0]["minimumAvailability"] = json!("released");
    batch[0]["addOptions"]["monitor"] = json!("movieAndCollection");
    batch[0]["addOptions"]["searchForMovie"] = json!(true);
    let (status, saved) = request(addr, "POST", wire, &json!(batch).to_string()).await;
    assert_eq!(status, 200, "{saved}");
    assert_eq!(saved.as_array().unwrap().len(), 26);
    assert_eq!(saved[0]["path"], "/films/Other (2020)");
    assert_eq!(saved[0]["hasFile"], false);
    assert_eq!(saved[25]["tmdbId"], 35);
    assert_eq!(saved[25]["path"], "/films/Other (2020) [tmdb-35]");
    assert_eq!(
        c.query("SELECT monitored FROM movie_collection_settings", ())
            .await?
            .next()
            .await?
            .unwrap()
            .get::<i64>(0)?,
        1
    );
    assert_eq!(
        c.query(
            "SELECT sum(search_on_add) FROM movie_discovery_additions",
            ()
        )
        .await?
        .next()
        .await?
        .unwrap()
        .get::<i64>(0)?,
        1
    );
    server.abort();
    Ok(())
}

#[tokio::test]
async fn selected_series_guard_independent_season_overrides_and_episode_exceptions()
-> Result<(), Error> {
    let files = Sandbox::new();
    let db = Arc::new(Database::open_local(files.0.join("selection.db")).await?);
    let c = db.connect().await?;
    c.execute_batch(
        "INSERT INTO series(id,tvdb_id,title,path,monitored) VALUES
        (1,101,'One','/one',1),(2,102,'Two','/two',0);
        INSERT INTO seasons(series_id,number,monitored) VALUES
        (1,0,0),(1,1,1),(1,2,0),(2,1,0),(2,2,1);
        INSERT INTO episodes(id,series_id,season,number,title,monitored) VALUES
        (1,1,0,1,'Special',0),(2,1,1,1,'First',1),(3,1,2,1,'Exception',1),
        (4,2,1,1,'Last',0),(5,2,1,2,'Extra',1),(6,2,2,1,'Off',0);
        INSERT INTO movie_metadata(id,tmdb_id,title) VALUES(1,101,'One');
        INSERT INTO movies(id,metadata_id,path,monitored) VALUES(1,1,'/movie',0);",
    )
    .await?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let app = library::router(db.clone());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let preview = "/api/v1/tv/series?ids=2,1&include_seasons=true";
    let endpoint = "/api/v1/tv/series/bulk";
    let read = || async {
        let (code, data) = request(addr, "GET", preview, "").await;
        assert_eq!(code, 200, "{data}");
        let owners = &data["items"];
        assert_eq!(owners[0]["seasons"].as_array().unwrap().len(), 3);
        assert_eq!(owners[1]["seasons"].as_array().unwrap().len(), 2);
        let rev = |idx: usize| owners[idx]["season_revision"].as_str().unwrap().to_owned();
        assert_ne!(rev(0), rev(1));
        json!({"items":[
            {"id":1,"expected_season_revision":rev(0),"patch":{"seasons":[{"number":0,"monitored":true},{"number":1,"monitored":false}]}},
            {"id":2,"expected_season_revision":rev(1),"patch":{"seasons":[{"number":1,"monitored":true}]}}
        ]})
    };
    let save =
        |data: Value| async move { request(addr, "PUT", endpoint, &data.to_string()).await.0 };
    let current = read().await;
    let (_, list) = request(addr, "GET", "/api/v1/tv/series?ids=1", "").await;
    assert!(list["items"][0].get("seasons").is_none());
    assert!(list["items"][0].get("season_revision").is_none());
    for path in [
        "/api/v1/tv/series?include_seasons=true",
        "/api/v1/movies?ids=1&include_seasons=true",
    ] {
        assert_eq!(request(addr, "GET", path, "").await.0, 400);
    }
    let too_many = (1..=26)
        .map(|id| id.to_string())
        .collect::<Vec<_>>()
        .join(",");
    assert_eq!(
        request(
            addr,
            "GET",
            &format!("/api/v1/tv/series?ids={too_many}&include_seasons=true"),
            ""
        )
        .await
        .0,
        400
    );
    for invalid in [Value::Null, json!("invalid")] {
        let mut broken = current.clone();
        broken["items"][1]["expected_season_revision"] = invalid;
        assert_eq!(save(broken).await, 400);
    }
    let mut mixed = current.clone();
    mixed["items"][1]
        .as_object_mut()
        .unwrap()
        .remove("expected_season_revision");
    assert_eq!(save(mixed).await, 400);
    assert_eq!(
        request(addr, "PUT", "/api/v1/movies/bulk", &current.to_string())
            .await
            .0,
        400
    );

    // A changed exception with the same number of monitored episodes must
    // invalidate the second owner and prevent any writes to the first.
    c.execute(
        "UPDATE episodes SET monitored=1-monitored WHERE id IN (4,5)",
        (),
    )
    .await?;
    assert_eq!(save(current).await, 409);
    let next = read().await;
    c.execute("UPDATE series SET tvdb_id=202 WHERE id=2", ())
        .await?;
    assert_eq!(save(next).await, 409);
    let mut missing = read().await;
    missing["items"][1]["patch"]["seasons"][0]["number"] = json!(9);
    assert_eq!(save(missing).await, 404);
    let flags = |sql: &'static str| async {
        c.query(sql, ())
            .await
            .unwrap()
            .next()
            .await
            .unwrap()
            .unwrap()
            .get::<String>(0)
            .unwrap()
    };
    let season_flags = "SELECT group_concat(monitored,'') FROM (SELECT monitored FROM seasons ORDER BY series_id,number)";
    let episode_flags =
        "SELECT group_concat(monitored,'') FROM (SELECT monitored FROM episodes ORDER BY id)";
    assert_eq!(flags(season_flags).await, "01001");
    assert_eq!(flags(episode_flags).await, "011100");
    let updated = read().await;
    assert_eq!(save(updated.clone()).await, 200);
    assert_eq!(save(updated).await, 409);
    assert_eq!(flags(season_flags).await, "10011");
    // Omitted seasons keep opposite episode choices. Series and colliding movie
    // switches do not follow the edited seasons.
    assert_eq!(flags(episode_flags).await, "101110");
    assert_eq!(
        flags("SELECT group_concat(monitored,'') FROM (SELECT monitored FROM series ORDER BY id)")
            .await,
        "10"
    );
    assert_eq!(
        flags("SELECT CAST(monitored AS TEXT) FROM movies WHERE id=1").await,
        "0"
    );
    // A revision must never cover a truncated prefix. The two owners have
    // six episodes together, so this puts the combined read one over budget.
    c.execute_batch(
        "WITH RECURSIVE extra(n) AS (
            SELECT 7 UNION ALL SELECT n+1 FROM extra WHERE n<50001
         ) INSERT INTO episodes(series_id,season,number,title) SELECT 1,2,n,'Extra' FROM extra;",
    )
    .await?;
    let (code, error) = request(addr, "GET", preview, "").await;
    assert_eq!(code, 409);
    assert_eq!(error["error"]["code"], "pagination_required");
    let smaller = "/api/v1/tv/series?ids=1&include_seasons=true";
    assert_eq!(request(addr, "GET", smaller, "").await.0, 200);
    server.abort();
    Ok(())
}

#[tokio::test]
async fn title_sort_ignores_leading_articles_across_pages() -> Result<(), Error> {
    let files = Sandbox::new();
    let db = Arc::new(Database::open_local(files.0.join("library.db")).await?);
    let conn = db.connect().await?;
    let titles = [
        "The Walking Dead",
        "Severance",
        "the expanse",
        "An Education",
        "The IT Crowd",
        "A Quiet Place",
        "Expanse",
        "The 100",
        "Дом",
        "Theodora",
    ];
    for (id, title) in (1_i64..).zip(titles) {
        conn.execute(
            "INSERT INTO series(id,title,path) VALUES(?1,?2,'/tv/'||?1)",
            libsql::params![id, title],
        )
        .await?;
        conn.execute(
            "INSERT INTO movie_metadata(id,tmdb_id,title) VALUES(?1,?1,?2)",
            libsql::params![id, title],
        )
        .await?;
        conn.execute(
            "INSERT INTO movies(id,metadata_id,path) VALUES(?1,?1,'/movies/'||?1)",
            [id],
        )
        .await?;
    }
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let app = library::router(db);
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    // "the expanse" and "Expanse" share a sort title, so their IDs decide.
    let ascending = [
        "The 100",
        "An Education",
        "the expanse",
        "Expanse",
        "The IT Crowd",
        "A Quiet Place",
        "Severance",
        "Theodora",
        "The Walking Dead",
        "Дом",
    ];
    let mut descending = ascending;
    descending.reverse();
    descending.swap(6, 7);
    for route in ["tv/series", "movies"] {
        for (direction, expected) in [("false", ascending), ("true", descending)] {
            let mut seen = Vec::new();
            for offset in (0..titles.len()).step_by(3) {
                let path = format!(
                    "/api/v1/{route}?sort=title&descending={direction}&limit=3&offset={offset}"
                );
                let (status, page) = request(addr, "GET", &path, "").await;
                assert_eq!(status, 200, "{path}: {page}");
                for item in page["items"].as_array().unwrap() {
                    seen.push(item["title"].as_str().unwrap().to_owned());
                }
            }
            assert_eq!(seen, expected, "{route} descending={direction}");
        }
    }
    server.abort();
    Ok(())
}

#[tokio::test]
async fn detail_returns_series_alternate_titles_and_fanart_when_present() -> Result<(), Error> {
    let files = Sandbox::new();
    let db = Arc::new(Database::open_local(files.0.join("library.db")).await?);
    let conn = db.connect().await?;
    conn.execute(
        "INSERT INTO series(id,tvdb_id,title,path,monitored) VALUES(1,371980,'Severance','/tv/Severance',1)",
        (),
    )
    .await?;
    conn.execute(
        "INSERT INTO series(id,tvdb_id,title,path,monitored) VALUES(2,999999,'Plain Show','/tv/Plain',1)",
        (),
    )
    .await?;
    conn.execute(
        "INSERT INTO series_scene_aliases(series_id,alias,normalized_alias,scene_season,source) VALUES
         (1,'Severance (2022)','severance2022',NULL,'xem'),
         (1,'Severance (2022)','severance2022',NULL,'xem'),
         (1,'Lumon Industries','lumonindustries',2,'manual')",
        (),
    )
    .await?;
    conn.execute(
        "INSERT INTO artwork_sources(domain,owner_id,cover_type,remote_url,observed_at) VALUES
         ('series',371980,'fanart','https://example.invalid/tv-fanart.jpg',1700000000),
         ('movie',329865,'fanart','https://example.invalid/movie-fanart.jpg',1700000000)",
        (),
    )
    .await?;
    conn.execute(
        "INSERT INTO movie_metadata(id,tmdb_id,title) VALUES(1,329865,'Arrival'),(2,12345,'No Fanart')",
        (),
    )
    .await?;
    conn.execute(
        "INSERT INTO movies(id,metadata_id,path,monitored) VALUES(1,1,'/movies/Arrival',1),(2,2,'/movies/No Fanart',1)",
        (),
    )
    .await?;

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let app = library::router(db);
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let (status, tv1) = request(addr, "GET", "/api/v1/tv/series/1", "").await;
    assert_eq!(status, 200, "{tv1}");
    assert_eq!(
        tv1["fanart"].as_str(),
        Some("/api/v1/artwork/series/371980/fanart")
    );
    let aliases = tv1["series_facts"]["alternate_titles"]
        .as_array()
        .expect("alternate_titles should be present");
    assert_eq!(
        aliases.len(),
        2,
        "duplicate alias rows must be deduplicated"
    );
    assert_eq!(aliases[0]["title"], "Lumon Industries");
    assert_eq!(aliases[0]["scene_season"], 2);
    assert_eq!(aliases[0]["source"], "manual");
    assert_eq!(aliases[1]["title"], "Severance (2022)");
    assert!(aliases[1].get("scene_season").is_none());
    assert_eq!(aliases[1]["source"], "xem");

    let (status, tv2) = request(addr, "GET", "/api/v1/tv/series/2", "").await;
    assert_eq!(status, 200, "{tv2}");
    assert!(tv2.get("fanart").is_none());
    assert!(tv2["series_facts"].get("alternate_titles").is_none());

    let (status, m1) = request(addr, "GET", "/api/v1/movies/1", "").await;
    assert_eq!(status, 200, "{m1}");
    assert_eq!(
        m1["fanart"].as_str(),
        Some("/api/v1/artwork/movie/329865/fanart")
    );

    let (status, m2) = request(addr, "GET", "/api/v1/movies/2", "").await;
    assert_eq!(status, 200, "{m2}");
    assert!(m2.get("fanart").is_none());

    server.abort();
    Ok(())
}
