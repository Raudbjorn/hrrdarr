use super::*;
use axum::{Json, routing::get};
use hrrdarr::metadata::MetadataClient;

fn show() -> Value {
    json!({"tvdbId":101,"title":"Signal","firstAired":"2020-01-01","imdbId":"tt1234567","seasons":[{"seasonNumber":1}],"episodes":[{"tvdbId":501,"seasonNumber":1,"episodeNumber":1,"title":"Pilot","airDate":"2020-01-01","airDateUtc":"2020-01-01T12:00:00Z"}]})
}
fn film() -> Value {
    json!({"tmdbId":101,"title":"Beacon","year":2021,"imdbId":"tt7654321","runtime":117})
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
            .route("/search/en", get(async || Json(json!([show()]))))
            .route("/shows/en/101", get(async || Json(show())))
            .route("/shows/en/102", get(async || Json(show())))
            .route("/search", get(async || Json(json!([film()]))))
            .route("/movie/101", get(async || Json(film())))
            .route("/movie/imdb/tt7654321", get(async || Json(json!([film()])))),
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
    let tv = format!("{host}/sonarr/api/v3/series");
    let movies = format!("{host}/radarr/api/v3/movie");
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .build()
        .unwrap();
    let shows = response(&client, &format!("{tv}/lookup?term=signal"), 200).await;
    let films = response(&client, &format!("{movies}/lookup?term=beacon"), 200).await;
    assert_eq!(shows[0]["tvdbId"], 101);
    assert_eq!(films[0]["tmdbId"], 101);
    assert_eq!(shows[0]["id"], 0);
    assert_eq!(films[0]["id"], 0);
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
    response(&client, &format!("{tv}/lookup?term=tmdb:101"), 400).await;
    response(&client, &format!("{movies}/lookup?term=tvdb:101"), 400).await;
    response(&client, &format!("{movies}/lookup?term=a&term=b"), 400).await;
    response(&client, &format!("{tv}/lookup?term=x&origin=other"), 400).await;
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
        ("tmdbId", json!(101), 400),
        ("imdbId", json!("tt7654321"), 409),
        ("title", json!("Other"), 409),
        ("addOptions", json!({"searchForMissingEpisodes":true}), 400),
    ] {
        let mut bad = series.clone();
        bad[field] = value;
        write(client.post(&tv), bad, status).await;
    }
    let mut bad_movie = movie.clone();
    bad_movie["year"] = json!(1990);
    write(client.post(&movies), bad_movie, 409).await;
    assert_eq!(response(&client, &tv, 200).await, json!([]));
    assert_eq!(response(&client, &movies, 200).await, json!([]));
    let added = write(client.post(&tv), series.clone(), 201).await;
    assert_eq!(added["tvdbId"], 101);
    let episodes = response(
        &client,
        &format!("{host}/sonarr/api/v3/episode?seriesId={}", added["id"]),
        200,
    )
    .await;
    assert_eq!(episodes[0]["title"], "Pilot");
    assert_eq!(episodes[0]["monitored"], true);
    write(client.post(&tv), series, 409).await;
    // Provider detail is authoritative even if the client supplies only the external ID.
    movie.as_object_mut().unwrap().remove("title");
    let added = write(client.post(&movies), movie.clone(), 201).await;
    assert_eq!(added["tmdbId"], 101);
    assert_eq!(added["title"], "Beacon");
    assert_eq!(added["imdbId"], "tt7654321");
    write(client.post(&movies), movie, 409).await;
    Ok(())
}
