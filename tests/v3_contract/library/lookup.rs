use super::*;
use axum::{Json, routing::get};
use hrrdarr::metadata::MetadataClient;

fn show() -> Value {
    json!({"tvdbId":101,"title":"Signal","seasonTypes":[{"type":"dvd","name":"DVD","episodeCount":1,"seasonNumbers":[1]}],"images":[{"coverType":"poster","url":"https://artworks.thetvdb.com/series.jpg"}],"status":"Ended","network":"Net","overview":"Text","genres":["Drama"],"firstAired":"2020-01-01","imdbId":"tt1234567","seasons":[{"seasonNumber":1}],"episodes":[{"tvdbId":501,"seasonNumber":1,"episodeNumber":1,"title":"Pilot","airDate":"2020-01-01","airDateUtc":"2020-01-01T12:00:00Z"}]})
}
fn film() -> Value {
    json!({"tmdbId":101,"title":"Beacon","images":[{"coverType":"poster","url":"https://image.tmdb.org/t/p/original/film.jpg"}],"year":2021,"imdbId":"tt7654321","runtime":117})
}
async fn serve(app: Router) -> (String, Listener) {
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", socket.local_addr().unwrap());
    (
        url,
        Listener(tokio::spawn(async move {
            axum::serve(socket, app).await.unwrap();
        })),
    )
}

#[tokio::test]
async fn scoped_catalog_lookup() -> Result<(), Error> {
    let sandbox =
        Sandbox(std::env::temp_dir().join(format!("v3-catalog-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir(&sandbox.0)?;
    let db = Arc::new(Database::open_local(sandbox.0.join("library.db")).await?);
    let (origin, _provider) = serve(
        Router::new()
            .route(
                "/v2/tvdb/search/",
                get(async |uri: axum::http::Uri| {
                    assert!(uri.query().unwrap().contains("language=eng"));
                    Json(json!([show()]))
                }),
            )
            .route("/v2/tvdb/shows/eng/101/dvd", get(async || Json(show())))
            .route(
                "/v2/tvdb/shows/eng/101/official",
                get(async || Json(show())),
            )
            .route(
                "/v2/tvdb/shows/eng/102/official",
                get(async || Json(show())),
            )
            .route("/search", get(async || Json(json!([film()]))))
            .route("/movie/101", get(async || Json(film())))
            .route("/movie/imdb/tt7654321", get(async || Json(json!([film()])))),
    )
    .await;
    let origin = format!("{origin}/");
    let metadata =
        Arc::new(MetadataClient::with_origins(&format!("{origin}v2/tvdb/"), &origin).unwrap());
    let (host, _server) = serve(
        Router::new()
            .nest(
                "/sonarr",
                v3::router_with_metadata(db.clone(), MediaDomain::Tv, metadata.clone()),
            )
            .nest(
                "/radarr",
                v3::router_with_metadata(db.clone(), MediaDomain::Movies, metadata),
            ),
    )
    .await;
    let tv = format!("{host}/sonarr/api/v3/series");
    let movies = format!("{host}/radarr/api/v3/movie");
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .build()
        .unwrap();
    let shows = response(&client, &format!("{tv}/lookup?term=signal"), 200).await;
    let films = response(&client, &format!("{movies}/lookup?term=beacon"), 200).await;
    for (entries, poster) in [
        (&shows, "https://artworks.thetvdb.com/series.jpg"),
        (&films, "https://image.tmdb.org/t/p/original/film.jpg"),
    ] {
        assert_eq!(entries[0]["remotePoster"], poster);
        assert_eq!(entries[0]["images"][0]["url"], poster);
    }
    assert_eq!(shows[0]["tvdbId"], 101);
    assert_eq!(films[0]["tmdbId"], 101);
    assert_eq!(shows[0]["id"], 0);
    assert_eq!(films[0]["id"], 0);
    // Request managers build the season picker and status badge from the lookup (#363).
    let exact = response(&client, &format!("{tv}/lookup?term=tvdb:101"), 200).await;
    assert_eq!(exact, shows);
    assert_eq!(exact[0]["seasonType"], "official");
    assert_eq!(exact[0]["seasonTypes"][0]["type"], "dvd");
    let dvd = response(
        &client,
        &format!("{tv}/lookup?term=tvdb:101&seasonType=dvd"),
        200,
    )
    .await;
    assert_eq!(dvd[0]["seasonType"], "dvd");
    response(
        &client,
        &format!("{tv}/lookup?term=tvdb:101&seasonType=..%2Fx"),
        400,
    )
    .await;
    response(
        &client,
        &format!("{tv}/lookup?term=Signal&seasonType=dvd"),
        400,
    )
    .await;
    for (key, value) in [
        ("seasons", json!([{"seasonNumber":1,"monitored":true}])),
        ("status", json!("ended")),
        ("ended", json!(true)),
        ("network", json!("Net")),
        ("overview", json!("Text")),
        ("genres", json!(["Drama"])),
        ("firstAired", json!("2020-01-01T00:00:00Z")),
        ("titleSlug", json!("signal")),
    ] {
        assert_eq!(shows[0][key], value, "{key}");
    }
    assert_eq!(films[0]["titleSlug"], "101");
    assert_eq!(films[0]["runtime"], 117);
    assert_eq!(
        response(&client, &format!("{movies}/lookup/tmdb?tmdbId=101"), 200).await,
        films[0]
    );
    assert_eq!(
        response(
            &client,
            &format!("{movies}/lookup/imdb?imdbId=tt7654321"),
            200
        )
        .await,
        films[0]
    );
    response(&client, &format!("{movies}/lookup/imdb?tmdbId=101"), 400).await;
    response(
        &client,
        &format!("{movies}/lookup/imdb?imdbId=tt7654321&imdbId=tt1234567"),
        400,
    )
    .await;
    response(
        &client,
        &format!("{movies}/lookup/tmdb?tmdbId=2147483648"),
        400,
    )
    .await;
    response(
        &client,
        &format!("{movies}/lookup/tmdb?imdbId=tt7654321"),
        400,
    )
    .await;
    response(&client, &format!("{tv}/lookup?term=tvdb:102"), 502).await;
    // Reasoning (#895): TV lookup now accepts `tmdb:`/`imdb:`/`mal:`/`anilist:`/`tvmaze:`
    // prefixes; invalid IDs and movie-side `tvdb:` cross-domain prefixes still return 400.
    let by_tmdb = response(&client, &format!("{tv}/lookup?term=tmdb:101"), 200).await;
    assert_eq!(by_tmdb[0]["tvdbId"], 101);
    response(&client, &format!("{tv}/lookup?term=tmdb:0"), 400).await;
    response(&client, &format!("{movies}/lookup?term=tvdb:101"), 400).await;
    response(&client, &format!("{movies}/lookup?term=a&term=b"), 400).await;
    // The reference ignores parameters it does not declare, and clients depend on that.
    assert_eq!(
        response(&client, &format!("{tv}/lookup?term=x&origin=other"), 200).await,
        response(&client, &format!("{tv}/lookup?term=x"), 200).await
    );
    assert_eq!(response(&client, &tv, 200).await, json!([]));
    assert_eq!(response(&client, &movies, 200).await, json!([]));
    db.connect().await?.execute_batch("
        INSERT INTO quality_profiles(id,media_type,name) VALUES(31,'tv','Shows'),(32,'movies','Films');
        INSERT INTO quality_profile_items(profile_id,media_type,quality_id,position,allowed)
          VALUES(31,'tv',2,0,1),(32,'movies',2,0,1);
        INSERT INTO quality_profile_policies(profile_id,media_type,upgrade_allowed,cutoff_quality_id,min_format_score,cutoff_format_score,min_upgrade_format_score,language_id)
          VALUES(31,'tv',1,2,0,0,1,NULL),(32,'movies',0,2,0,0,1,9);
    ").await?;
    let mut series = shows[0].clone();
    series["qualityProfileId"] = json!(31);
    series["path"] = json!("/tv/Signal");
    series["addOptions"] = json!({"monitor":"pilot","searchForMissingEpisodes":false});
    let mut movie = films[0].clone();
    movie["qualityProfileId"] = json!(32);
    movie["path"] = json!("/movies/Beacon");
    movie["addOptions"] = json!({"monitor":"movieOnly","searchForMovie":false});
    // No unvalidated declaration may leak through on provider failure or an unsupported effect.
    for (field, value, status) in [
        ("tvdbId", json!(102), 502),
        // Reasoning (#895): valid alternate `seasonType` slugs (e.g. `dvd`) are now persisted
        // on V3 writes; malformed/traversal slugs must still be rejected with 400.
        ("seasonType", json!("../x"), 400),
        // This router has nothing to search with, so the title must not be added either (#335).
        ("addOptions", json!({"searchForMissingEpisodes":true}), 503),
        ("addOptions", json!({"monitor":"sometimes"}), 400),
        ("addOptions", json!({"searchForMisingEpisodes":true}), 400),
    ] {
        let mut bad = series.clone();
        bad[field] = value;
        write(client.post(&tv), bad, status).await;
    }
    assert_eq!(response(&client, &tv, 200).await, json!([]));
    assert_eq!(response(&client, &movies, 200).await, json!([]));
    // Only the ID selects a title. Jellyseerr sends the TMDB name, "The Office" for the catalog's
    // "The Office (US)". The catalog's own facts are saved, as in the reference applications.
    let mut renamed = series.clone();
    renamed["title"] = json!("Other");
    renamed["year"] = json!(1990);
    renamed["imdbId"] = json!("tt7654321");
    let added = write(client.post(&tv), renamed, 201).await;
    assert_eq!(added["tvdbId"], 101);
    assert_eq!(added["title"], "Signal");
    assert_eq!(added["imdbId"], "tt1234567");
    let episodes = response(
        &client,
        &format!("{host}/sonarr/api/v3/episode?seriesId={}", added["id"]),
        200,
    )
    .await;
    assert_eq!(episodes[0]["title"], "Pilot");
    assert_eq!(episodes[0]["monitored"], true);
    // The pinned clients show this validation message for a duplicate (#335).
    let duplicate = write(client.post(&tv), series, 400).await;
    assert_eq!(duplicate[0]["propertyName"], "tvdbId");
    assert_eq!(
        duplicate[0]["errorMessage"],
        "This series has already been added"
    );
    // Provider detail is authoritative even if the client supplies only the external ID.
    movie.as_object_mut().unwrap().remove("title");
    movie["year"] = json!(1990);
    let added = write(client.post(&movies), movie.clone(), 201).await;
    assert_eq!(added["tmdbId"], 101);
    assert_eq!(added["title"], "Beacon");
    assert_eq!(added["year"], 2021);
    assert_eq!(added["imdbId"], "tt7654321");
    let duplicate = write(client.post(&movies), movie, 400).await;
    assert_eq!(duplicate[0]["propertyName"], "tmdbId");
    assert_eq!(
        duplicate[0]["errorMessage"],
        "This movie has already been added"
    );
    Ok(())
}

/// Request managers post the looked-up title back with a root folder and their choices.
#[tokio::test]
async fn lookup_bodies_are_added_under_a_root_folder() -> Result<(), Error> {
    let _guard = ROOT_FIXTURES.lock().await;
    let sandbox = Sandbox(std::env::temp_dir().join(format!("v3-add-{}", uuid::Uuid::new_v4())));
    let (shows, films) = (sandbox.0.join("tv"), sandbox.0.join("films"));
    std::fs::create_dir_all(&shows)?;
    std::fs::create_dir_all(&films)?;
    let db = Arc::new(Database::open_local(sandbox.0.join("library.db")).await?);
    db.connect().await?.execute_batch("
        INSERT INTO quality_profiles(id,media_type,name) VALUES(31,'tv','Shows'),(32,'movies','Films');
        INSERT INTO quality_profile_items(profile_id,media_type,quality_id,position,allowed)
          VALUES(31,'tv',2,0,1),(32,'movies',2,0,1);
        INSERT INTO quality_profile_policies(profile_id,media_type,upgrade_allowed,cutoff_quality_id,min_format_score,cutoff_format_score,min_upgrade_format_score,language_id)
          VALUES(31,'tv',1,2,0,0,1,NULL),(32,'movies',0,2,0,0,1,9);
        UPDATE naming_settings SET movie_folder_format='{Release Year} - {Movie Title}',revision=revision+1 WHERE domain='movies';
    ").await?;
    let (origin, _provider) = serve(
        Router::new()
            .route("/shows/en/101", get(async || Json(show())))
            .route(
                "/movie/101",
                get(async || {
                    let mut film = film();
                    film["collection"] = json!({"tmdbId":9,"name":"Beacons"});
                    Json(film)
                }),
            ),
    )
    .await;
    let origin = format!("{origin}/");
    let metadata = Arc::new(MetadataClient::with_origins(&origin, &origin).unwrap());
    let (host, _server) = serve(
        Router::new()
            .nest(
                "/sonarr",
                v3::router_with_metadata(db.clone(), MediaDomain::Tv, metadata.clone()),
            )
            .nest(
                "/radarr",
                v3::router_with_metadata(db.clone(), MediaDomain::Movies, metadata),
            ),
    )
    .await;
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .no_proxy()
        .build()?;
    let image = json!([{"coverType":"poster","url":"/x.jpg","remoteUrl":"https://example.com/x"}]);
    let series = json!({"id":0,"title":"Signal","sortTitle":"signal","titleSlug":"signal","status":"ended",
        "ended":true,"overview":"Text","network":"Net","images":image,"year":2020,"tvdbId":101,"tmdbId":5,
        "tvMazeId":6,"imdbId":"tt1234567","ratings":{"votes":1,"value":8.0},"statistics":{"seasonCount":1},"seasonType":"official","seasonTypes":[],
        "genres":["Drama"],"certification":"TV-MA","added":"0001-01-01T00:00:00Z","seriesType":"standard",
        "seasons":[{"seasonNumber":1,"monitored":true,"images":image,"statistics":{"episodeCount":0}}],
        "qualityProfileId":31,"languageProfileId":1,"rootFolderPath":format!("{}/",shows.display()),
        "monitored":true,"seasonFolder":true,"tags":[],
        "addOptions":{"ignoreEpisodesWithFiles":true,"ignoreEpisodesWithoutFiles":false,
            "searchForMissingEpisodes":false,"searchForCutoffUnmetEpisodes":false}});
    let movie = json!({"title":"Beacon","originalTitle":"Beacon","titleSlug":"101","tmdbId":101,"year":2021,
        "imdbId":null,"images":image,"status":"released","hasFile":false,"isAvailable":true,"studio":"Studio",
        "qualityProfileId":32,"profileId":32,"rootFolderPath":films,"minimumAvailability":"released",
        "monitored":true,"tags":[],"addOptions":{"monitor":"movieAndCollection","searchForMovie":false}});
    for (mount, list, body, folder) in [
        ("sonarr", "series", series, shows.join("Signal")),
        ("radarr", "movie", movie, films.join("2021 - Beacon")),
    ] {
        let api = format!("{host}/{mount}/api/v3");
        let titles = format!("{api}/{list}");
        // A root folder must be one of this application's own.
        let foreign = write(client.post(&titles), body.clone(), 400).await;
        assert_eq!(foreign[0]["propertyName"], "rootFolderPath");
        assert_eq!(foreign[0]["errorMessage"], "Root folder does not exist");
        let root = json!({"path":folder.parent()});
        write(client.post(format!("{api}/rootfolder")), root, 201).await;
        let mut neither = body.clone();
        neither.as_object_mut().unwrap().remove("rootFolderPath");
        let neither = write(client.post(&titles), neither, 400).await;
        assert_eq!(neither[0]["propertyName"], "rootFolderPath");
        let mut unknown = body.clone();
        unknown["surprise"] = json!(true);
        let unknown = write(client.post(&titles), unknown, 400).await;
        assert_eq!(unknown[0]["propertyName"], "surprise");

        let added = write(client.post(&titles), body, 201).await;
        assert_eq!(added["path"], json!(folder));
        assert_eq!(added["monitored"], true);
        assert!(
            !folder.exists(),
            "adding a title does not create its folder"
        );

        // The next lookup finds it in the library, and an update needs no id in the path (#400).
        let (kind, other) = if list == "series" {
            ("tvdb", "tvdbId")
        } else {
            ("tmdb", "tmdbId")
        };
        // Facts the library lacks are filled in by the catalog and must not block the update.
        db.connect()
            .await?
            .execute_batch(
                "UPDATE series SET imdb_id=NULL,year=NULL;
                 UPDATE movie_metadata SET imdb_id=NULL,year=NULL;",
            )
            .await?;
        let lookup = format!("{titles}/lookup?term={kind}:101");
        let mut found = response(&client, &lookup, 200).await[0].clone();
        for key in [
            "id",
            "path",
            "monitored",
            "seasons",
            "hasFile",
            "qualityProfileId",
            other,
        ] {
            assert_eq!(found[key], added[key], "{key}");
        }
        assert!(found["year"].is_i64() && found["imdbId"].is_string());
        found["monitored"] = json!(false);
        found["overview"] = json!("Changed by the client");
        found["rootFolderPath"] = json!(folder.parent());
        found["addOptions"] = json!({});
        let saved = write(client.put(&titles), found.clone(), 202).await;
        assert_eq!(saved["id"], added["id"]);
        assert_eq!(saved["monitored"], false);
        assert_eq!(saved["overview"], added["overview"]);
        for (key, value) in [("title", json!("Other")), ("id", json!(null))] {
            let mut bad = found.clone();
            bad[key] = value;
            write(client.put(&titles), bad, 400).await;
        }
    }
    let collections = format!("{host}/radarr/api/v3/collection");
    let collections = response(&client, &collections, 200).await;
    assert_eq!(collections[0]["monitored"], true);
    let episodes = format!("{host}/sonarr/api/v3/episode?seriesId=1");
    let episodes = response(&client, &episodes, 200).await;
    assert_eq!(episodes[0]["monitored"], true);
    Ok(())
}
