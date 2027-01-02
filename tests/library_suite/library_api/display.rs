use super::*;
use hrrdarr::{api::MediaDomain, v3};

async fn start(file: &std::path::Path) -> Result<(SocketAddr, tokio::task::JoinHandle<()>), Error> {
    let db = Arc::new(Database::open_local(file).await?);
    let router = library::router(db.clone())
        .nest("/sonarr", v3::router(db.clone(), MediaDomain::Tv))
        .nest("/radarr", v3::router(db, MediaDomain::Movies));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    Ok((
        addr,
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() }),
    ))
}

#[tokio::test]
async fn display_choices_follow_the_domain_and_survive_old_editors_and_reopen() -> Result<(), Error>
{
    let scratch = Sandbox::new();
    let path = scratch.0.join("display.db");
    let (addr, server) = start(&path).await?;
    let endpoint = "/api/v1/config/ui";
    let mut settings = request(addr, "GET", endpoint, "").await.1;
    let tv = json!({"language":"is","locale":"is-IS","time_zone":"Atlantic/Reykjavik","date_style":"short",
        "time_style":"twenty_four","theme":"dark","columns":["profile","size"],"unmonitored":true,
         "first_day_of_week":1,"week_column_header":"short_date","show_relative_dates":true,
         "specials":false,"premieres_only":true,"all_day":true});
    let movies = json!({"language":"en","movie_info_language":"es","locale":"en-GB","time_zone":"America/New_York","date_style":"full",
        "time_style":"twelve","theme":"system","columns":[],"unmonitored":false,"release_types":["digital"]});
    settings["library"]["tv"]["display"] = tv.clone();
    settings["library"]["movies"]["display"] = movies.clone();
    for (scope, key, bad) in [
        ("tv", "language", json!("other")),
        ("tv", "movie_info_language", json!("es")),
        ("movies", "movie_info_language", json!("not a language")),
        ("tv", "locale", json!("abc")),
        ("tv", "time_zone", json!("../../etc/passwd")),
        ("movies", "time_zone", json!("unknown")),
        ("tv", "theme", json!("invalid")),
        ("movies", "first_day_of_week", json!(7)),
        ("tv", "week_column_header", json!("invalid")),
        ("movies", "show_relative_dates", json!("true")),
        ("tv", "columns", json!(["size", "size"])),
        ("tv", "columns", json!(["private"])),
        ("movies", "release_types", json!(["digital", "digital"])),
        ("movies", "specials", json!(true)),
        ("tv", "release_types", json!([])),
    ] {
        let mut invalid = settings.clone();
        invalid["library"][scope]["display"][key] = bad;
        assert_eq!(
            request(addr, "PUT", endpoint, &invalid.to_string()).await.0,
            400,
            "{key}"
        );
    }
    let (code, mut current) = request(addr, "PUT", endpoint, &settings.to_string()).await;
    assert_eq!(code, 200, "{current}");
    assert_eq!(current["revision"], 1);
    assert_eq!(current["library"], settings["library"]);
    for domain in ["tv", "movies"] {
        current["library"][domain]
            .as_object_mut()
            .unwrap()
            .remove("display");
    }
    current["library"]["tv"]["limit"] = json!(50);
    assert_eq!(
        request(addr, "PUT", endpoint, &current.to_string()).await.0,
        200
    );
    assert_eq!(
        request(addr, "PUT", endpoint, &settings.to_string())
            .await
            .0,
        409
    );
    server.abort();
    assert!(server.await.unwrap_err().is_cancelled());

    let (addr, server) = start(&path).await?;
    let saved = request(addr, "GET", endpoint, "").await.1;
    assert_eq!(saved["library"]["tv"]["limit"], 50);
    assert_eq!(saved["library"]["tv"]["display"], tv);
    assert_eq!(saved["library"]["movies"]["display"], movies);
    for (app, code, id, library) in [("sonarr", "is", 9, "Safn"), ("radarr", "en", 1, "Library")] {
        let base = format!("/{app}/api/v3");
        assert_eq!(
            request(addr, "GET", &format!("{base}/localization/language"), "")
                .await
                .1["identifier"],
            code
        );
        assert_eq!(
            request(addr, "GET", &format!("{base}/localization"), "")
                .await
                .1["strings"]["Library"],
            library
        );
        let route = format!("{base}/config/ui/1");
        let value = request(addr, "GET", &route, "").await.1;
        assert_eq!(value["uiLanguage"], id);
        // Both pinned ConfigControllers return Accepted for a full UI resource.
        assert_eq!(
            request(addr, "PUT", &route, &value.to_string()).await.0,
            202
        );
    }
    assert_eq!(
        request(addr, "GET", endpoint, "").await.1["library"],
        saved["library"]
    );
    server.abort();
    Ok(())
}

#[tokio::test]
async fn global_theme_language_header_color_and_movie_runtime_format_persist_and_validate()
-> Result<(), Error> {
    let scratch = Sandbox::new();
    let path = scratch.0.join("display-global.db");
    let (addr, server) = start(&path).await?;
    let endpoint = "/api/v1/config/ui";
    let mut settings = request(addr, "GET", endpoint, "").await.1;

    // Invalid global and movie-runtime values must fail closed with 400.
    for (field, bad) in [
        ("theme", json!("neon")),
        ("language", json!("unsupported")),
        ("header_color", json!("chartreuse")),
    ] {
        let mut invalid = settings.clone();
        invalid["library"][field] = bad;
        assert_eq!(
            request(addr, "PUT", endpoint, &invalid.to_string()).await.0,
            400,
            "global {field}"
        );
    }
    let valid_display = json!({
        "language": "en",
        "locale": "en-GB",
        "time_zone": "America/New_York",
        "date_style": "full",
        "time_style": "twelve",
        "theme": "light",
        "columns": [],
        "unmonitored": false
    });
    let mut tv_runtime = settings.clone();
    tv_runtime["library"]["tv"]["display"] = valid_display.clone();
    tv_runtime["library"]["tv"]["display"]["movie_runtime_format"] = json!("minutes");
    assert_eq!(
        request(addr, "PUT", endpoint, &tv_runtime.to_string())
            .await
            .0,
        400
    );
    let mut bad_movie_runtime = settings.clone();
    bad_movie_runtime["library"]["movies"]["display"] = valid_display.clone();
    bad_movie_runtime["library"]["movies"]["display"]["movie_runtime_format"] = json!("seconds");
    assert_eq!(
        request(addr, "PUT", endpoint, &bad_movie_runtime.to_string())
            .await
            .0,
        400
    );

    settings["library"]["theme"] = json!("dark");
    settings["library"]["language"] = json!("is");
    settings["library"]["header_color"] = json!("purple");
    settings["library"]["movies"]["display"] = valid_display;
    settings["library"]["movies"]["display"]["movie_runtime_format"] = json!("minutes");
    let (code, saved) = request(addr, "PUT", endpoint, &settings.to_string()).await;
    assert_eq!(code, 200, "{saved}");
    assert_eq!(saved["library"]["theme"], "dark");
    assert_eq!(saved["library"]["language"], "is");
    assert_eq!(saved["library"]["header_color"], "purple");
    assert_eq!(
        saved["library"]["movies"]["display"]["movie_runtime_format"],
        "minutes"
    );

    // An older client that omits the new global keys must not clobber them.
    let mut legacy_write = saved.clone();
    for key in ["theme", "language", "header_color"] {
        legacy_write["library"].as_object_mut().unwrap().remove(key);
    }
    legacy_write["library"]["tv"]["limit"] = json!(50);
    let (code, preserved) = request(addr, "PUT", endpoint, &legacy_write.to_string()).await;
    assert_eq!(code, 200, "{preserved}");
    assert_eq!(preserved["library"]["theme"], "dark");
    assert_eq!(preserved["library"]["language"], "is");
    assert_eq!(preserved["library"]["header_color"], "purple");
    server.abort();
    assert!(server.await.unwrap_err().is_cancelled());

    // Reopen and confirm global language drives both Sonarr and Radarr V3 localization.
    let (addr, server) = start(&path).await?;
    let reopened = request(addr, "GET", endpoint, "").await.1;
    assert_eq!(reopened["library"]["theme"], "dark");
    assert_eq!(reopened["library"]["language"], "is");
    assert_eq!(reopened["library"]["header_color"], "purple");
    assert_eq!(
        reopened["library"]["movies"]["display"]["movie_runtime_format"],
        "minutes"
    );
    for app in ["sonarr", "radarr"] {
        let lang = request(
            addr,
            "GET",
            &format!("/{app}/api/v3/localization/language"),
            "",
        )
        .await
        .1;
        assert_eq!(lang["identifier"], "is", "{app}");
    }
    server.abort();
    Ok(())
}

#[tokio::test]
async fn overview_layout_presets_and_jump_bar_offsets_cover_tv_and_movies() -> Result<(), Error> {
    let scratch = Sandbox::new();
    let path = scratch.0.join("overview.db");
    let db = Arc::new(Database::open_local(&path).await?);
    let c = db.connect().await?;
    c.execute_batch(
        "INSERT INTO quality_profiles(id,media_type,name) VALUES (1,'tv','TV HD'),(2,'movies','Movie HD');
         INSERT INTO quality_profile_items(profile_id,media_type,quality_id,position,allowed) VALUES
           (1,'tv',5,0,1),(1,'tv',3,1,1),
           (2,'movies',5,0,1),(2,'movies',3,1,1);
         INSERT INTO quality_profile_policies(profile_id,media_type,upgrade_allowed,cutoff_quality_id,min_format_score,cutoff_format_score,min_upgrade_format_score,language_id) VALUES
           (1,'tv',1,3,0,0,1,NULL),
           (2,'movies',1,3,0,0,1,-1);
         INSERT INTO series(id,tvdb_id,title,year,path,monitored,status,network,overview) VALUES
           (1,101,'1899',2022,'/tv/1899',1,'ended','Netflix','Ocean mystery.'),
           (2,102,'The Bear',2022,'/tv/the-bear',1,'continuing','FX','Kitchen drama.'),
           (3,103,'Severance',2022,'/tv/severance',0,'continuing','Apple TV+','Memory split.');
         INSERT INTO library_settings(media_type,series_id,quality_profile_id) VALUES
           ('tv',1,1),('tv',2,1),('tv',3,1);
         INSERT INTO seasons(series_id,number,monitored) VALUES (1,1,1),(2,1,1),(3,1,0);
         INSERT INTO episode_files(id,series_id,path) VALUES (10,1,'/tv/1899/s01e01.mkv');
         INSERT INTO file_metadata(media_type,episode_file_id,quality_id,size,languages_json) VALUES ('tv',10,5,1000,'[1]');
         INSERT INTO episodes(id,series_id,season,number,title,monitored,air_date_utc,episode_file_id) VALUES
           (100,1,1,1,'The Ship',1,'2022-11-17T08:00:00Z',10),
           (101,2,1,1,'System',1,'2022-06-23T08:00:00Z',NULL),
           (102,3,1,1,'Good News',0,'2022-02-18T08:00:00Z',NULL);
         INSERT INTO movie_metadata(id,tmdb_id,title,year,status,studio,overview,in_cinemas) VALUES
           (1,201,'The Abyss',1989,'released','Fox','Deep dive.','1989-08-09T00:00:00Z'),
           (2,202,'2001 Space',1968,'in_cinemas','MGM','Monolith voyage.','1968-04-03T00:00:00Z'),
           (3,203,'Upcoming Odyssey',2029,'announced','Indie','Future tale.',NULL);
         INSERT INTO movies(id,metadata_id,path,monitored) VALUES
           (1,1,'/movies/abyss',1),
           (2,2,'/movies/2001',1),
           (3,3,'/movies/upcoming',0);
         INSERT INTO library_settings(media_type,movie_id,quality_profile_id,minimum_availability) VALUES
           ('movies',1,2,'released'),('movies',2,2,'in_cinemas'),('movies',3,2,'announced');
         INSERT INTO movie_files(id,movie_id,path) VALUES (20,1,'/movies/abyss/abyss.mkv');
         INSERT INTO file_metadata(media_type,movie_file_id,quality_id,size,languages_json) VALUES ('movies',20,5,2000,'[1]');",
    )
    .await?;

    let router = library::router(db);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });

    // Overview layout round-trips through /api/v1/config/ui.
    let mut settings = request(addr, "GET", "/api/v1/config/ui", "").await.1;
    settings["library"]["tv"]["layout"] = json!("overview");
    settings["library"]["movies"]["layout"] = json!("overview");
    let (status, saved) = request(addr, "PUT", "/api/v1/config/ui", &settings.to_string()).await;
    assert_eq!(status, 200, "{saved}");
    assert_eq!(saved["library"]["tv"]["layout"], "overview");
    assert_eq!(saved["library"]["movies"]["layout"], "overview");

    // TV sort=title returns exact letter_offsets ignoring leading articles plus overview text.
    let (status, tv_asc) = request(addr, "GET", "/api/v1/tv/series?sort=title&limit=25", "").await;
    assert_eq!(status, 200, "{tv_asc}");
    assert_eq!(tv_asc["letter_offsets"], json!({"#": 0, "B": 1, "S": 2}));
    assert_eq!(tv_asc["items"][1]["overview"], "Kitchen drama.");
    let (status, tv_desc) = request(
        addr,
        "GET",
        "/api/v1/tv/series?sort=title&descending=true&limit=25",
        "",
    )
    .await;
    assert_eq!(status, 200, "{tv_desc}");
    assert_eq!(tv_desc["letter_offsets"], json!({"#": 2, "B": 1, "S": 0}));

    // Built-in TV presets filter both list and statistics identically.
    for (preset, expected_ids) in [
        ("monitored", vec![1, 2]),
        ("unmonitored", vec![3]),
        ("continuing", vec![2, 3]),
        ("ended", vec![1]),
        ("missing", vec![2]),
        ("cutoff", vec![1]),
    ] {
        let (code, page) = request(
            addr,
            "GET",
            &format!("/api/v1/tv/series?preset={preset}&sort=title"),
            "",
        )
        .await;
        assert_eq!(code, 200, "{preset}: {page}");
        let got: Vec<i64> = page["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["id"].as_i64().unwrap())
            .collect();
        assert_eq!(got, expected_ids, "tv preset {preset}");
        let (scode, stats) = request(
            addr,
            "GET",
            &format!("/api/v1/tv/statistics?preset={preset}"),
            "",
        )
        .await;
        assert_eq!(scode, 200, "{preset} stats: {stats}");
        assert_eq!(stats["titles"].as_i64().unwrap(), expected_ids.len() as i64);
    }
    assert_eq!(
        request(addr, "GET", "/api/v1/tv/series?preset=released", "")
            .await
            .0,
        400
    );

    // Built-in Movie presets + jump offsets + overview text.
    let (status, mv_asc) = request(addr, "GET", "/api/v1/movies?sort=title&limit=25", "").await;
    assert_eq!(status, 200, "{mv_asc}");
    assert_eq!(mv_asc["letter_offsets"], json!({"#": 0, "A": 1, "U": 2}));
    assert_eq!(mv_asc["items"][1]["overview"], "Deep dive.");
    for (preset, expected_ids) in [
        ("monitored", vec![2, 1]),
        ("unmonitored", vec![3]),
        ("missing", vec![2, 3]),
        ("wanted", vec![2]),
        ("cutoff", vec![1]),
        ("released", vec![1]),
        ("in_cinemas", vec![2]),
        ("announced", vec![3]),
    ] {
        let (code, page) = request(
            addr,
            "GET",
            &format!("/api/v1/movies?preset={preset}&sort=title"),
            "",
        )
        .await;
        assert_eq!(code, 200, "{preset}: {page}");
        let got: Vec<i64> = page["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["id"].as_i64().unwrap())
            .collect();
        assert_eq!(got, expected_ids, "movie preset {preset}");
        let (scode, stats) = request(
            addr,
            "GET",
            &format!("/api/v1/movies/statistics?preset={preset}"),
            "",
        )
        .await;
        assert_eq!(scode, 200, "{preset} stats: {stats}");
        assert_eq!(stats["titles"].as_i64().unwrap(), expected_ids.len() as i64);
    }
    assert_eq!(
        request(addr, "GET", "/api/v1/movies?preset=continuing", "")
            .await
            .0,
        400
    );

    server.abort();
    Ok(())
}

#[tokio::test]
async fn all_required_interface_languages_persist_and_drive_v3() -> Result<(), Error> {
    use hrrdarr::localization::InterfaceLanguage;

    let scratch = Sandbox::new();
    let path = scratch.0.join("display-languages.db");
    let (addr, server) = start(&path).await?;
    let endpoint = "/api/v1/config/ui";

    for &lang in InterfaceLanguage::ALL {
        let mut settings = request(addr, "GET", endpoint, "").await.1;
        settings["library"]["tv"]["display"] = json!({
            "language": lang.code(),
            "locale": lang.default_locale(),
            "time_zone": "UTC",
            "date_style": "short",
            "time_style": "twenty_four",
            "theme": "light",
            "columns": ["year"],
            "unmonitored": false
        });
        let (code, saved) = request(addr, "PUT", endpoint, &settings.to_string()).await;
        assert_eq!(code, 200, "TV save failed for {}: {saved}", lang.code());
        assert_eq!(
            request(addr, "GET", "/sonarr/api/v3/localization/language", "")
                .await
                .1["identifier"],
            lang.code()
        );
        assert_eq!(
            request(addr, "GET", "/sonarr/api/v3/config/ui/1", "")
                .await
                .1["uiLanguage"],
            lang.v3_id(MediaDomain::Tv).unwrap()
        );
        // Movies stays on its own language while TV rotates through all 16 options.
        assert_eq!(
            request(addr, "GET", "/radarr/api/v3/localization/language", "")
                .await
                .1["identifier"],
            "en"
        );
    }

    // Exercise V3 PUT uiLanguage with distinct domain IDs for pt-br (TV=33, Movies=30)
    // and verify movie_info_language inherits the selected movie UI language when omitted.
    assert_eq!(
        request(
            addr,
            "PUT",
            "/sonarr/api/v3/config/ui/1",
            &json!({"uiLanguage": 30}).to_string()
        )
        .await
        .0,
        400
    );
    assert_eq!(
        request(
            addr,
            "PUT",
            "/radarr/api/v3/config/ui/1",
            &json!({"uiLanguage": 33}).to_string()
        )
        .await
        .0,
        400
    );
    assert_eq!(
        request(
            addr,
            "PUT",
            "/sonarr/api/v3/config/ui/1",
            &json!({"uiLanguage": 4}).to_string()
        )
        .await
        .0,
        202
    );
    assert_eq!(
        request(
            addr,
            "PUT",
            "/radarr/api/v3/config/ui/1",
            &json!({"uiLanguage": 30}).to_string()
        )
        .await
        .0,
        202
    );
    server.abort();
    assert!(server.await.unwrap_err().is_cancelled());

    let (addr, server) = start(&path).await?;
    assert_eq!(
        request(addr, "GET", "/sonarr/api/v3/localization/language", "")
            .await
            .1["identifier"],
        "de"
    );
    assert_eq!(
        request(addr, "GET", "/radarr/api/v3/localization/language", "")
            .await
            .1["identifier"],
        "pt-br"
    );
    assert_eq!(
        request(addr, "GET", "/sonarr/api/v3/config/ui/1", "")
            .await
            .1["uiLanguage"],
        4
    );
    assert_eq!(
        request(addr, "GET", "/radarr/api/v3/config/ui/1", "")
            .await
            .1["uiLanguage"],
        30
    );
    assert_eq!(
        request(addr, "GET", "/radarr/api/v3/config/ui/1", "")
            .await
            .1["movieInfoLanguage"],
        30
    );
    let persisted = request(addr, "GET", endpoint, "").await.1;
    assert_eq!(persisted["library"]["tv"]["display"]["language"], "de");
    assert_eq!(
        persisted["library"]["movies"]["display"]["language"],
        "pt-br"
    );
    // An idempotent V3 PUT with unchanged uiLanguage must not advance native UI revision.
    let rev_before = persisted["revision"].clone();
    assert_eq!(
        request(
            addr,
            "PUT",
            "/sonarr/api/v3/config/ui/1",
            &json!({"uiLanguage": 4}).to_string()
        )
        .await
        .0,
        202
    );
    assert_eq!(
        request(addr, "GET", endpoint, "").await.1["revision"],
        rev_before
    );
    server.abort();
    Ok(())
}
