//! End-to-end HTTP integration tests for #895 metadata parity:
//! - External-ID prefixes & URL-paste across TV and Movie (native + V3)
//! - Operator-configurable origins & direct TVDB v4 / TMDB v3 fallback and direct-only modes
//! - Alternate TV seasonType persistence & extended TV/Movie/File model columns
use axum::{
    Json, Router,
    extract::{OriginalUri, Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
    routing::{get, post},
};
use hrrdarr::{
    api::MediaDomain,
    db::Database,
    episodes, library, media_files,
    metadata::{MetadataClient, MetadataFallbackMode, MetadataOriginConfig},
    movie_facts, v3,
};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::task::JoinHandle;

struct Scratch(PathBuf);
impl Scratch {
    fn new(tag: &str) -> Self {
        let p = std::env::temp_dir().join(format!("hrrdarr-{tag}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&p).unwrap();
        Self(p)
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

async fn serve(app: Router) -> (String, JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (base, task)
}

async fn send(method: &str, url: &str, body: Value) -> (u16, Value) {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .build()
        .unwrap();
    let req = client.request(method.parse().unwrap(), url);
    let req = if body.is_null() {
        req
    } else {
        req.header("content-type", "application/json")
            .body(body.to_string())
    };
    let resp = req.send().await.unwrap();
    let code = resp.status().as_u16();
    let text = resp.text().await.unwrap();
    let parsed = if text.is_empty() {
        Value::Null
    } else {
        serde_json::from_str(&text).unwrap_or(Value::String(text))
    };
    (code, parsed)
}

fn rich_skyhook_show(order: &str) -> Value {
    let (season, ep_num, ep_title) = match order {
        "dvd" => (2, 1, "DVD Ep 1"),
        "absolute" => (1, 14, "Absolute Ep 14"),
        _ => (1, 1, "Official Pilot"),
    };
    json!({
        "tvdbId": 101,
        "title": "Signal",
        "originalTitle": "Original Signal",
        "firstAired": "2020-01-01",
        "lastAired": "2024-05-01",
        "airTime": "21:30",
        "overview": "Detailed overview",
        "imdbId": "tt1234567",
        "tmdbId": 1396,
        "tvRageId": 9001,
        "tvMazeId": 7002,
        "malIds": [501, 502],
        "aniListIds": [801],
        "rating": {"value": 8.7, "count": 4200},
        "status": "Ended",
        "network": "NetOne",
        "genres": ["Drama"],
        "seasonTypes": [
            {"type": "official", "name": "Aired Order", "episodeCount": 1, "seasonNumbers": [0, 1]},
            {"type": "dvd", "name": "DVD Order", "episodeCount": 1, "seasonNumbers": [0, 2]},
            {"type": "absolute", "name": "Absolute Order", "episodeCount": 1, "seasonNumbers": [1]}
        ],
        "translations": [
            {"language": "deu", "title": "Signal DE", "overview": "Uebersicht"},
            {"language": "jpn", "title": "Signal JP"}
        ],
        "seasons": [
            {"seasonNumber": 0, "title": "Specials"},
            {"seasonNumber": season, "title": format!("Arc {order}")}
        ],
        "episodes": [
            {
                "tvdbId": 500,
                "seasonNumber": 0,
                "episodeNumber": 1,
                "title": "Bridge Special",
                "airDate": "2020-06-01",
                "airedAfterSeasonNumber": 1,
                "airedBeforeSeasonNumber": 2,
                "airedBeforeEpisodeNumber": 1
            },
            {
                "tvdbId": 501,
                "seasonNumber": season,
                "episodeNumber": ep_num,
                "title": ep_title,
                "airDate": "2020-01-01",
                "absoluteEpisodeNumber": 14
            }
        ]
    })
}

fn rich_radarr_movie(homepage: &str) -> Value {
    json!({
        "TmdbId": 603,
        "ImdbId": "tt0133093",
        "Title": "The Matrix",
        "OriginalTitle": "The Matrix",
        "Year": 1999,
        "Runtime": 136,
        "Homepage": homepage,
        "YoutubeTrailerId": "FVI84Dfx2-I",
        "Popularity": 47.1865,
        "AlternativeTitles": [
            {"Title": "Matrix Local", "Type": "Tmdb", "SourceId": 77, "Year": 1999},
            {"Title": "Matrix User", "SourceType": "User", "SourceId": 12, "Year": 2000}
        ]
    })
}

#[tokio::test]
async fn external_id_prefixes_and_url_paste_work_across_native_and_v3_both_domains() {
    let scratch = Scratch::new("meta-lookup-urls");
    let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
    let terms = Arc::new(Mutex::new(Vec::<String>::new()));
    let tv_terms = terms.clone();
    let (mock_origin, mock_task) = serve(
        Router::new()
            .route(
                "/v2/tvdb/shows/eng/101/{order}",
                get(|Path(order): Path<String>| async move { Json(rich_skyhook_show(&order)) }),
            )
            .route(
                "/v2/tvdb/search/",
                get(move |Query(q): Query<HashMap<String, String>>| {
                    let tv_terms = tv_terms.clone();
                    async move {
                        tv_terms
                            .lock()
                            .unwrap()
                            .push(q.get("term").cloned().unwrap_or_default());
                        Json(json!([rich_skyhook_show("official")]))
                    }
                }),
            )
            .route(
                "/movie/603",
                get(|| async { Json(rich_radarr_movie("https://example.com/matrix")) }),
            )
            .route(
                "/movie/imdb/tt0133093",
                get(|| async { Json(json!([rich_radarr_movie("https://example.com/matrix")])) }),
            )
            .route(
                "/search",
                get(|| async { Json(json!([rich_radarr_movie("https://example.com/matrix")])) }),
            ),
    )
    .await;
    let client = Arc::new(
        MetadataClient::with_origins(
            &format!("{mock_origin}/v2/tvdb/"),
            &format!("{mock_origin}/"),
        )
        .unwrap(),
    );
    let (base, app_task) = serve(
        library::router(db.clone())
            .merge(library::metadata_router(db.clone(), client.clone()))
            .nest(
                "/sonarr",
                v3::router_with_metadata(db.clone(), MediaDomain::Tv, client.clone()),
            )
            .nest(
                "/radarr",
                v3::router_with_metadata(db.clone(), MediaDomain::Movies, client.clone()),
            ),
    )
    .await;

    // Native + V3 TV external-ID prefixes and URL-paste.
    for query in [
        "imdb:tt1234567",
        "tmdb:1396",
        "mal:501",
        "anilist:801",
        "tvmaze:7002",
        "https://thetvdb.com/series/101",
        "https://www.thetvdb.com/series/signal-show",
        "https://www.imdb.com/title/tt1234567/",
        "https://www.themoviedb.org/tv/1396-signal",
    ] {
        let encoded = url::form_urlencoded::byte_serialize(query.as_bytes()).collect::<String>();
        let (code, body) = send(
            "GET",
            &format!("{base}/api/v1/tv/series/lookup?term={encoded}"),
            Value::Null,
        )
        .await;
        assert_eq!(code, 200, "native tv {query}: {body}");
        assert_eq!(body[0]["external_id"], 101, "native tv {query}");
        let (v3_code, v3_body) = send(
            "GET",
            &format!("{base}/sonarr/api/v3/series/lookup?term={encoded}"),
            Value::Null,
        )
        .await;
        assert_eq!(v3_code, 200, "v3 tv {query}: {v3_body}");
        assert_eq!(v3_body[0]["tvdbId"], 101, "v3 tv {query}");
    }
    let recorded = terms.lock().unwrap().clone();
    for expected in [
        "imdb:tt1234567",
        "tmdb:1396",
        "mal:501",
        "anilist:801",
        "tvmaze:7002",
    ] {
        assert!(
            recorded.iter().any(|t| t == expected),
            "missing SkyHook term {expected} in {recorded:?}"
        );
    }

    // Native + V3 Movie prefixes and URL-paste.
    for query in [
        "tmdb:603",
        "imdb:tt0133093",
        "https://www.themoviedb.org/movie/603-the-matrix",
        "https://www.imdb.com/title/tt0133093/",
    ] {
        let encoded = url::form_urlencoded::byte_serialize(query.as_bytes()).collect::<String>();
        let (code, body) = send(
            "GET",
            &format!("{base}/api/v1/movies/lookup?term={encoded}"),
            Value::Null,
        )
        .await;
        assert_eq!(code, 200, "native movie {query}: {body}");
        assert_eq!(body[0]["external_id"], 603, "native movie {query}");
        let (v3_code, v3_body) = send(
            "GET",
            &format!("{base}/radarr/api/v3/movie/lookup?term={encoded}"),
            Value::Null,
        )
        .await;
        assert_eq!(v3_code, 200, "v3 movie {query}: {v3_body}");
        assert_eq!(v3_body[0]["tmdbId"], 603, "v3 movie {query}");
    }

    // Cross-domain URLs and prefixes fail closed with HTTP 400.
    for bad in [
        format!("{base}/api/v1/movies/lookup?term=tvdb:101"),
        format!("{base}/api/v1/movies/lookup?term=https%3A%2F%2Fwww.themoviedb.org%2Ftv%2F1396"),
        format!(
            "{base}/api/v1/tv/series/lookup?term=https%3A%2F%2Fwww.themoviedb.org%2Fmovie%2F603"
        ),
    ] {
        let (code, _) = send("GET", &bad, Value::Null).await;
        assert_eq!(code, 400, "expected 400 for {bad}");
    }

    app_task.abort();
    mock_task.abort();
}

#[derive(Default)]
struct DirectMockState {
    proxy_down: AtomicBool,
    proxy_hits: Mutex<Vec<String>>,
    direct_hits: Mutex<Vec<String>>,
}

async fn tvdb_direct_router(state: Arc<DirectMockState>) -> (String, JoinHandle<()>) {
    let app = Router::new()
        .route(
            "/v4/login",
            post(|State(s): State<Arc<DirectMockState>>| async move {
                s.direct_hits.lock().unwrap().push("tvdb:login".into());
                Json(json!({"status": "success", "data": {"token": "jwt-token-123"}}))
            }),
        )
        .route(
            "/v4/series/{id}/extended",
            get(
                |State(s): State<Arc<DirectMockState>>, Path(id): Path<i64>, headers: HeaderMap| async move {
                    assert_eq!(headers.get("authorization").unwrap(), "Bearer jwt-token-123");
                    s.direct_hits.lock().unwrap().push(format!("tvdb:ext:{id}"));
                    Json(json!({
                        "data": {
                            "id": id,
                            "name": "Direct TVDB Show",
                            "originalName": "Direct Original",
                            "firstAired": "2021-02-03",
                            "lastAired": "2024-06-07",
                            "airsTime": "20:00",
                            "averageRuntime": 45,
                            "status": {"name": "Ended"},
                            "latestNetwork": {"name": "DirectNet"},
                            "remoteIds": [
                                {"id": "tt9998887", "sourceName": "IMDB"},
                                {"id": "5555", "sourceName": "TheMovieDB.com"},
                                {"id": "777", "sourceName": "MyAnimeList"}
                            ],
                            "seasonTypes": [{"name": "DVD Order", "type": "dvd"}],
                            "seasons": [{"number": 1, "name": "Direct Arc", "type": {"type": "dvd"}}],
                            "translations": {
                                "nameTranslations": [{"language": "deu", "name": "Direkt DE"}]
                            }
                        }
                    }))
                },
            ),
        )
        .route(
            "/v4/series/{id}/episodes/{order}",
            get(
                |State(s): State<Arc<DirectMockState>>, Path((id, order)): Path<(i64, String)>| async move {
                    s.direct_hits
                        .lock()
                        .unwrap()
                        .push(format!("tvdb:eps:{id}:{order}"));
                    Json(json!({
                        "data": {
                            "episodes": [{
                                "id": 901,
                                "seasonNumber": 1,
                                "number": 2,
                                "name": format!("Direct {order} Ep"),
                                "aired": "2021-02-03",
                                "airsBeforeSeason": 2,
                                "airsBeforeEpisode": 1
                            }]
                        }
                    }))
                },
            ),
        )
        .route(
            "/v4/search",
            get(|State(s): State<Arc<DirectMockState>>| async move {
                s.direct_hits.lock().unwrap().push("tvdb:search".into());
                Json(json!({"data": [{"tvdb_id": "101", "name": "Direct TVDB Show", "year": "2021"}]}))
            }),
        )
        .route(
            "/v4/search/remoteid/{rid}",
            get(|State(s): State<Arc<DirectMockState>>, Path(rid): Path<String>| async move {
                s.direct_hits
                    .lock()
                    .unwrap()
                    .push(format!("tvdb:remote:{rid}"));
                Json(json!({"data": [{"series": {"id": 101, "name": "Direct TVDB Show", "firstAired": "2021-02-03"}}]}))
            }),
        )
        .with_state(state);
    serve(app).await
}

async fn tmdb_direct_router(state: Arc<DirectMockState>) -> (String, JoinHandle<()>) {
    let app = Router::new()
        .route(
            "/3/movie/{id}",
            get(
                |State(s): State<Arc<DirectMockState>>, Path(id): Path<i64>, Query(q): Query<HashMap<String, String>>| async move {
                    assert_eq!(q.get("api_key").map(String::as_str), Some("TMDB_SECRET_KEY"));
                    s.direct_hits.lock().unwrap().push(format!("tmdb:movie:{id}"));
                    Json(json!({
                        "id": id,
                        "title": "Direct TMDB Film",
                        "original_title": "Direct Film Original",
                        "imdb_id": "tt0133093",
                        "runtime": 122,
                        "release_date": "2022-03-04",
                        "homepage": "https://example.com/direct-film",
                        "popularity": 88.5,
                        "vote_average": 7.9,
                        "vote_count": 1200,
                        "videos": {"results": [{"site": "YouTube", "type": "Trailer", "key": "ytKey99"}]},
                        "alternative_titles": {"titles": [{"title": "Direct Alt"}]}
                    }))
                },
            ),
        )
        .route(
            "/3/search/movie",
            get(|State(s): State<Arc<DirectMockState>>| async move {
                s.direct_hits.lock().unwrap().push("tmdb:search".into());
                Json(json!({"results": [{"id": 603, "title": "Direct TMDB Film", "release_date": "2022-03-04"}]}))
            }),
        )
        .route(
            "/3/find/{imdb}",
            get(|State(s): State<Arc<DirectMockState>>, Path(imdb): Path<String>| async move {
                s.direct_hits.lock().unwrap().push(format!("tmdb:find:{imdb}"));
                Json(json!({"movie_results": [{"id": 603, "title": "Direct TMDB Film", "release_date": "2022-03-04"}]}))
            }),
        )
        .route(
            "/3/movie/changes",
            get(|State(s): State<Arc<DirectMockState>>| async move {
                s.direct_hits.lock().unwrap().push("tmdb:changes".into());
                Json(json!({"results": [{"id": 603, "adult": false}, {"id": 604, "adult": true}], "total_pages": 1}))
            }),
        )
        .with_state(state);
    serve(app).await
}

#[tokio::test]
async fn operator_origin_status_and_direct_tvdb_tmdb_fallback_and_direct_only_modes() {
    let scratch = Scratch::new("meta-direct-fallback");
    let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
    let state = Arc::new(DirectMockState::default());
    state.proxy_down.store(true, Ordering::SeqCst);

    let proxy_state = state.clone();
    let (proxy_origin, proxy_task) = serve(Router::new().fallback(
        move |OriginalUri(uri): OriginalUri| {
            let s = proxy_state.clone();
            async move {
                s.proxy_hits.lock().unwrap().push(uri.to_string());
                if s.proxy_down.load(Ordering::SeqCst) {
                    StatusCode::SERVICE_UNAVAILABLE.into_response()
                } else {
                    StatusCode::NOT_FOUND.into_response()
                }
            }
        },
    ))
    .await;
    let (tvdb_origin, tvdb_task) = tvdb_direct_router(state.clone()).await;
    let (tmdb_origin, tmdb_task) = tmdb_direct_router(state.clone()).await;

    let cfg = MetadataOriginConfig {
        tv_origin: format!("{proxy_origin}/v2/tvdb/"),
        movie_origin: format!("{proxy_origin}/"),
        xem_origin: format!("{proxy_origin}/"),
        sonarr_services_origin: format!("{proxy_origin}/v1/"),
        tvdb_direct_origin: format!("{tvdb_origin}/v4/"),
        tmdb_direct_origin: format!("{tmdb_origin}/3/"),
        tvdb_api_key: Some("TVDB_SECRET_KEY".into()),
        tmdb_api_key: Some("TMDB_SECRET_KEY".into()),
        fallback_mode: MetadataFallbackMode::ProxyWithFallback,
    };
    let client = Arc::new(MetadataClient::with_config(cfg.clone()).unwrap());
    let (base, app_task) = serve(library::metadata_router(db.clone(), client.clone())).await;

    // Status endpoint reports active origins and key presence without ever leaking secrets.
    let (code, status_body) = send(
        "GET",
        &format!("{base}/api/v1/metadata/origins"),
        Value::Null,
    )
    .await;
    assert_eq!(code, 200);
    assert_eq!(status_body["fallback_mode"], "proxy_with_fallback");
    assert_eq!(status_body["tvdb_api_key_configured"], true);
    assert_eq!(status_body["tmdb_api_key_configured"], true);
    let raw_status = status_body.to_string();
    assert!(!raw_status.contains("TVDB_SECRET_KEY") && !raw_status.contains("TMDB_SECRET_KEY"));

    // Proxy 503 triggers seamless fallback to direct TVDB v4 and TMDB v3.
    let tv_lookup = client.lookup_tv("imdb:tt9998887").await.unwrap();
    assert_eq!(tv_lookup[0].external_id, 101);
    let tv_detail = client.series_in_order(101, "en", "dvd").await.unwrap();
    assert_eq!(tv_detail.title, "Direct TVDB Show");
    assert_eq!(tv_detail.mal_ids.as_deref(), Some(&[777][..]));
    assert_eq!(tv_detail.episodes[0].title, "Direct dvd Ep");
    assert!(tv_detail.order_from_provider);

    let movie_lookup = client.lookup_movie("imdb:tt0133093").await.unwrap();
    assert_eq!(movie_lookup[0].external_id, 603);
    let movie_detail = client.movie(603).await.unwrap();
    assert_eq!(movie_detail.title, "Direct TMDB Film");
    assert_eq!(movie_detail.youtube_trailer_id.as_deref(), Some("ytKey99"));
    assert_eq!(
        movie_detail.website.as_deref(),
        Some("https://example.com/direct-film")
    );
    let changed = client
        .changed_movies(chrono::Utc::now() - chrono::Duration::days(1))
        .await
        .unwrap();
    assert_eq!(changed, vec![603]);
    assert!(!state.proxy_hits.lock().unwrap().is_empty());

    // DirectOnly bypasses proxy completely.
    state.proxy_hits.lock().unwrap().clear();
    let direct_only = MetadataClient::with_config(MetadataOriginConfig {
        fallback_mode: MetadataFallbackMode::DirectOnly,
        ..cfg
    })
    .unwrap();
    assert_eq!(
        direct_only.lookup_tv("direct").await.unwrap()[0].external_id,
        101
    );
    assert_eq!(
        direct_only.lookup_movie("direct").await.unwrap()[0].external_id,
        603
    );
    assert!(
        state.proxy_hits.lock().unwrap().is_empty(),
        "DirectOnly mode must never contact proxy origins"
    );

    app_task.abort();
    proxy_task.abort();
    tvdb_task.abort();
    tmdb_task.abort();
}

#[tokio::test]
async fn alternate_season_type_and_extended_model_columns_persist_across_native_and_v3() {
    let scratch = Scratch::new("meta-columns");
    let tv_dir = scratch.0.join("tv");
    let movie_dir = scratch.0.join("movies");
    std::fs::create_dir_all(&tv_dir).unwrap();
    std::fs::create_dir_all(&movie_dir).unwrap();
    let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
    db.connect()
        .await
        .unwrap()
        .execute_batch(
            "INSERT INTO quality_profiles(id,media_type,name) VALUES(31,'tv','TV'),(32,'movies','Movies');
             INSERT INTO quality_profile_items(profile_id,media_type,quality_id,position,allowed) VALUES(31,'tv',2,0,1),(32,'movies',2,0,1);
             INSERT INTO quality_profile_policies(profile_id,media_type,upgrade_allowed,cutoff_quality_id,min_format_score,cutoff_format_score,min_upgrade_format_score,language_id)
               VALUES(31,'tv',1,2,0,0,1,NULL),(32,'movies',0,2,0,0,1,9);",
        )
        .await
        .unwrap();

    let unsafe_homepage = Arc::new(AtomicBool::new(false));
    let uh = unsafe_homepage.clone();
    let (mock_origin, mock_task) = serve(
        Router::new()
            .route(
                "/v2/tvdb/shows/eng/101/{order}",
                get(|Path(order): Path<String>| async move { Json(rich_skyhook_show(&order)) }),
            )
            .route(
                "/movie/603",
                get(move || {
                    let uh = uh.clone();
                    async move {
                        let url = if uh.load(Ordering::SeqCst) {
                            "javascript:alert(1)"
                        } else {
                            "https://example.com/matrix"
                        };
                        Json(rich_radarr_movie(url))
                    }
                }),
            ),
    )
    .await;
    let client = Arc::new(
        MetadataClient::with_origins(
            &format!("{mock_origin}/v2/tvdb/"),
            &format!("{mock_origin}/"),
        )
        .unwrap(),
    );
    let (base, app_task) = serve(
        library::router(db.clone())
            .merge(library::metadata_router(db.clone(), client.clone()))
            .merge(episodes::router(db.clone()))
            .merge(media_files::router(db.clone()))
            .merge(movie_facts::router(db.clone()))
            .nest(
                "/sonarr",
                v3::router_with_metadata(db.clone(), MediaDomain::Tv, client.clone()),
            )
            .nest(
                "/radarr",
                v3::router_with_metadata(db.clone(), MediaDomain::Movies, client.clone()),
            ),
    )
    .await;

    // V3 POST /series accepts and persists alternate seasonType='dvd' and exposes seasons[].title.
    let (code, v3_added) = send(
        "POST",
        &format!("{base}/sonarr/api/v3/series"),
        json!({
            "tvdbId": 101,
            "title": "Signal",
            "qualityProfileId": 31,
            "path": tv_dir,
            "seasonType": "dvd",
            "monitored": true,
            "addOptions": {"monitor": "all", "searchForMissingEpisodes": false}
        }),
    )
    .await;
    assert_eq!(code, 201, "{v3_added}");
    assert_eq!(v3_added["seasonType"], "dvd");
    let seasons = v3_added["seasons"].as_array().unwrap();
    assert!(
        seasons
            .iter()
            .any(|s| s["seasonNumber"] == 2 && s["title"] == "Arc dvd")
    );

    // Verify all extended TV columns, translations, season titles, and episode special placement.
    let c = db.connect().await.unwrap();
    let row = c
        .query(
            "SELECT season_type,tv_rage_id,mal_ids,anilist_ids,air_time,last_aired,original_title,ratings_votes,season_types_json
             FROM series WHERE tvdb_id=101",
            (),
        )
        .await
        .unwrap()
        .next()
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row.get::<String>(0).unwrap(), "dvd");
    assert_eq!(row.get::<Option<i64>>(1).unwrap(), Some(9001));
    assert_eq!(
        row.get::<Option<String>>(2).unwrap().as_deref(),
        Some("[501,502]")
    );
    assert_eq!(
        row.get::<Option<String>>(3).unwrap().as_deref(),
        Some("[801]")
    );
    assert_eq!(
        row.get::<Option<String>>(4).unwrap().as_deref(),
        Some("21:30")
    );
    assert_eq!(
        row.get::<Option<String>>(5).unwrap().as_deref(),
        Some("2024-05-01")
    );
    assert_eq!(
        row.get::<Option<String>>(6).unwrap().as_deref(),
        Some("Original Signal")
    );
    assert_eq!(row.get::<Option<i64>>(7).unwrap(), Some(4200));
    assert!(
        row.get::<Option<String>>(8)
            .unwrap()
            .unwrap()
            .contains("\"dvd\"")
    );
    drop(row);
    let tr_count: i64 = c
        .query(
            "SELECT count(*) FROM series_translations WHERE series_id=1",
            (),
        )
        .await
        .unwrap()
        .next()
        .await
        .unwrap()
        .unwrap()
        .get(0)
        .unwrap();
    assert_eq!(tr_count, 2);

    // Native episodes API exposes aired_* special-placement columns.
    let (ep_code, ep_body) = send(
        "GET",
        &format!("{base}/api/v1/episodes?series_id=1"),
        Value::Null,
    )
    .await;
    assert_eq!(ep_code, 200);
    let special = ep_body["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["season"] == 0)
        .unwrap();
    assert_eq!(special["aired_after_season_number"], 1);
    assert_eq!(special["aired_before_season_number"], 2);
    assert_eq!(special["aired_before_episode_number"], 1);

    // Native PUT /series updates persisted season_type to 'absolute'.
    let (put_code, put_body) = send(
        "PUT",
        &format!("{base}/api/v1/tv/series/1"),
        json!({"season_type": "absolute"}),
    )
    .await;
    assert_eq!(put_code, 200, "{put_body}");
    assert_eq!(put_body["settings"]["season_type"], "absolute");

    // Native file metadata stores and updates file_metadata.release_hash.
    c.execute(
        "INSERT INTO episode_files(id,series_id,path) VALUES(1,1,?)",
        [tv_dir.join("s02e01.mkv").to_string_lossy().into_owned()],
    )
    .await
    .unwrap();
    let (f_code, f_body) = send(
        "PUT",
        &format!("{base}/api/v1/tv/files/1"),
        json!({"release_hash": "DEADBEEF"}),
    )
    .await;
    assert_eq!(f_code, 200, "{f_body}");
    assert_eq!(f_body["release_hash"], "DEADBEEF");

    // Movie add persists website, youtube_trailer_id, popularity, and alt-title provenance.
    let (m_code, m_body) = send(
        "POST",
        &format!("{base}/api/v1/movies/lookup"),
        json!({"tmdb_id": 603, "path": movie_dir}),
    )
    .await;
    assert_eq!(m_code, 201, "{m_body}");
    let (mf_code, mf_body) =
        send("GET", &format!("{base}/api/v1/movies/1/facts"), Value::Null).await;
    assert_eq!(mf_code, 200, "{mf_body}");
    assert_eq!(mf_body["website"], "https://example.com/matrix");
    assert_eq!(mf_body["youtube_trailer_id"], "FVI84Dfx2-I");
    assert!((mf_body["popularity"].as_f64().unwrap() - 47.1865).abs() < 1e-4);

    let (alt_code, alt_body) = send(
        "GET",
        &format!("{base}/radarr/api/v3/alttitle?movieId=1"),
        Value::Null,
    )
    .await;
    assert_eq!(alt_code, 200, "{alt_body}");
    let alts = alt_body.as_array().unwrap();
    assert!(alts.iter().any(|a| {
        a["title"] == "Matrix User" && a["sourceType"] == "user" && a["sourceId"] == 12
    }));

    // Unsafe non-HTTP homepage schemes are silently dropped during parsing rather than persisted.
    unsafe_homepage.store(true, Ordering::SeqCst);
    let sanitized = client.movie(603).await.unwrap();
    assert_eq!(sanitized.website, None);

    app_task.abort();
    mock_task.abort();
}
