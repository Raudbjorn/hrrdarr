//! Direct TVDB v4 and TMDB v3 fallback, operator origin status, and pagination checks for #895.
use axum::{
    Json, Router,
    extract::{OriginalUri, Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
    routing::{get, post},
};
use hrrdarr::{
    db::Database,
    library,
    metadata::{MetadataClient, MetadataFallbackMode, MetadataOriginConfig},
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

struct DirectMockState {
    proxy_down: AtomicBool,
    tmdb_changes_overflow: AtomicBool,
    proxy_hits: Mutex<Vec<String>>,
    direct_hits: Mutex<Vec<String>>,
}

impl Default for DirectMockState {
    fn default() -> Self {
        Self {
            proxy_down: AtomicBool::new(false),
            tmdb_changes_overflow: AtomicBool::new(false),
            proxy_hits: Mutex::new(Vec::new()),
            direct_hits: Mutex::new(Vec::new()),
        }
    }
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
                |State(s): State<Arc<DirectMockState>>, Path(id): Path<i64>, headers: HeaderMap, Query(q): Query<HashMap<String, String>>| async move {
                    assert_eq!(q.get("meta").map(String::as_str), Some("translations"));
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
                                "nameTranslations": [{"language": "deu", "name": "Direkt DE"}],
                                "overviewTranslations": [{"language": "deu", "overview": "Beschreibung"}]
                            }
                        }
                    }))
                },
            ),
        )
        .route(
            "/v4/series/{id}/episodes/{order}",
            get(
                |State(s): State<Arc<DirectMockState>>, Path((id, order)): Path<(i64, String)>, Query(q): Query<HashMap<String, String>>| async move {
                    s.direct_hits
                        .lock()
                        .unwrap()
                        .push(format!("tvdb:eps:{id}:{order}"));
                    if id == 102 {
                        return Json(json!({"data":{"episodes":[]},"links":{"next":"page2"}}));
                    }
                    if id == 103 {
                        let page = q["page"].parse::<i64>().unwrap();
                        return Json(json!({"data":{"episodes":[{"id":1000+page, "seasonNumber":1,"number":page+1,"name":"Episode"}]},"links":{"next":"more"}}));
                    }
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
                let total_pages = if s.tmdb_changes_overflow.load(Ordering::SeqCst) {
                    12
                } else {
                    1
                };
                Json(json!({"results": [{"id": 603, "adult": false}, {"id": 604, "adult": true}], "total_pages": total_pages}))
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
    // Direct TVDB v4 honors configured non-English language via translations when available.
    let tv_de = client.series_in_order(101, "de", "dvd").await.unwrap();
    assert_eq!(tv_de.title, "Direkt DE");

    assert_eq!(tv_de.overview.as_deref(), Some("Beschreibung"));
    // An empty intermediate page and overflow at the page cap cannot publish a partial catalog.
    assert!(matches!(
        client.series_in_order(102, "en", "dvd").await,
        Err(hrrdarr::metadata::MetadataError::InvalidResponse)
    ));
    assert!(matches!(
        client.series_in_order(103, "en", "dvd").await,
        Err(hrrdarr::metadata::MetadataError::ResponseTooLarge)
    ));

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
    // Incomplete TMDB change pagination (>5 pages) must fail rather than returning a partial filter.
    state.tmdb_changes_overflow.store(true, Ordering::SeqCst);
    assert!(
        client
            .changed_movies(chrono::Utc::now() - chrono::Duration::days(1))
            .await
            .is_err()
    );
    state.tmdb_changes_overflow.store(false, Ordering::SeqCst);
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
