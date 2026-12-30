//! Contract tests for V3 `images` array on series/movie (api.080/088), `excludeLocalCovers` /
//! `includeSeasonImages`, and real resized cover variants on both local companions and cached
//! remote artwork (api.019, api.075/087).
use super::*;
use axum::routing::get;
use hrrdarr::artwork::{ArtworkOwner, CoverType, Service as ArtworkService};

fn make_jpeg(width: u32, height: u32, r: u8, g: u8, b: u8) -> Vec<u8> {
    let img = image::RgbImage::from_fn(width, height, |_, _| image::Rgb([r, g, b]));
    let mut out = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgb8(img)
        .write_to(&mut out, image::ImageFormat::Jpeg)
        .unwrap();
    out.into_inner()
}

fn make_png(width: u32, height: u32, r: u8, g: u8, b: u8) -> Vec<u8> {
    let img = image::RgbImage::from_fn(width, height, |_, _| image::Rgb([r, g, b]));
    let mut out = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgb8(img)
        .write_to(&mut out, image::ImageFormat::Png)
        .unwrap();
    out.into_inner()
}

#[tokio::test]
async fn series_and_movie_images_array_and_resized_local_and_remote_covers() -> Result<(), Error> {
    let _guard = ROOT_FIXTURES.lock().await;
    let root = Sandbox(std::env::temp_dir().join(format!("v3-images-{}", uuid::Uuid::new_v4())));
    let tv_root = root.0.join("tv");
    let mv_root = root.0.join("movies");
    let show_dir = tv_root.join("Signal");
    let film_dir = mv_root.join("Beacon");
    std::fs::create_dir_all(&show_dir)?;
    std::fs::create_dir_all(&film_dir)?;

    let db = Arc::new(Database::open_local(root.0.join("instance.db")).await?);
    let c = db.connect().await?;
    c.execute(
        "INSERT INTO root_folders(media_type,path) VALUES('tv',?),('movies',?)",
        libsql::params![tv_root.to_str().unwrap(), mv_root.to_str().unwrap()],
    )
    .await?;
    c.execute(
        "INSERT INTO series(id,tvdb_id,tmdb_id,title,year,path) VALUES(7,7001,NULL,'Signal',2022,?),(8,7002,NULL,'Empty',2023,?),(9,NULL,7001,'TmdbCollision',2024,?)",
        libsql::params![
            show_dir.to_str().unwrap(),
            tv_root.join("Empty").to_str().unwrap(),
            tv_root.join("TmdbCollision").to_str().unwrap()
        ],
    )
    .await?;
    c.execute_batch(
        "INSERT INTO seasons(series_id,number,monitored) VALUES(7,1,1),(7,2,0);
         INSERT INTO movie_metadata(id,tmdb_id,title,year) VALUES(81,8001,'Beacon',2024),(82,8002,'Plain',2025);",
    )
    .await?;
    c.execute(
        "INSERT INTO movies(id,metadata_id,path) VALUES(7,81,?),(8,82,?)",
        libsql::params![
            film_dir.to_str().unwrap(),
            mv_root.join("Plain").to_str().unwrap()
        ],
    )
    .await?;
    c.execute_batch(
        "INSERT INTO quality_profiles(id,media_type,name) VALUES(31,'tv','Shows'),(32,'movies','Films');
         INSERT INTO quality_profile_items(profile_id,media_type,quality_id,position,allowed) VALUES(31,'tv',2,0,1),(32,'movies',2,0,1);
         INSERT INTO quality_profile_policies(profile_id,media_type,upgrade_allowed,cutoff_quality_id,min_format_score,cutoff_format_score,min_upgrade_format_score,language_id)
           VALUES(31,'tv',1,2,0,0,1,NULL),(32,'movies',0,2,0,0,1,9);
         INSERT INTO library_settings(media_type,series_id,movie_id,quality_profile_id,series_type,minimum_availability)
           VALUES('tv',7,NULL,31,'standard',NULL),('movies',NULL,7,32,NULL,'released');",
    )
    .await?;

    // Record artwork_sources for TV (7001) and Movie (8001), plus season poster for TV season 1.
    let tv_poster_remote = "https://artworks.thetvdb.com/banners/posters/7001.jpg";
    let tv_fanart_remote = "https://artworks.thetvdb.com/banners/fanart/7001.jpg";
    let mv_poster_remote = "https://image.tmdb.org/t/p/original/beacon-poster.jpg";
    let mv_banner_remote = "https://image.tmdb.org/t/p/original/beacon-banner.png";
    let season_poster_remote = "https://artworks.thetvdb.com/banners/seasons/7001-1.jpg";
    hrrdarr::artwork::record_sources(
        &c,
        ArtworkOwner::series(7001).unwrap(),
        &[
            (CoverType::Poster, tv_poster_remote.into()),
            (CoverType::Fanart, tv_fanart_remote.into()),
        ],
    )
    .await?;
    hrrdarr::artwork::record_sources(
        &c,
        ArtworkOwner::movie(8001).unwrap(),
        &[
            (CoverType::Poster, mv_poster_remote.into()),
            (CoverType::Banner, mv_banner_remote.into()),
        ],
    )
    .await?;
    c.execute(
        "INSERT INTO season_posters(series_id,season,url) VALUES(7,1,?)",
        [season_poster_remote],
    )
    .await?;

    // Write large local companions on TV (poster 1000x1500, fanart 1920x1080) and tiny poster on Movie (100x150, to test no-upscale)
    // while Movie banner comes from the remote loopback artwork fixture (758x140 PNG).
    let local_tv_poster = make_jpeg(1000, 1500, 20, 80, 160);
    let local_tv_fanart = make_jpeg(1920, 1080, 40, 140, 80);
    let tiny_mv_poster = make_jpeg(100, 150, 200, 50, 50);
    let remote_mv_banner = make_png(758, 140, 90, 90, 220);
    std::fs::write(show_dir.join("poster.jpg"), &local_tv_poster)?;
    std::fs::write(show_dir.join("fanart.jpg"), &local_tv_fanart)?;
    std::fs::write(film_dir.join("poster.jpg"), &tiny_mv_poster)?;

    let remote_bytes = Arc::new(remote_mv_banner.clone());
    let upstream_app = Router::new().route(
        "/image.tmdb.org/t/p/original/beacon-banner.png",
        get({
            let bytes = remote_bytes.clone();
            move || {
                let payload = (*bytes).clone();
                async move { ([("content-type", "image/png")], payload) }
            }
        }),
    );
    let upstream_sock = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let upstream_port = upstream_sock.local_addr()?.port();
    let _upstream = Listener(tokio::spawn(async move {
        axum::serve(upstream_sock, upstream_app).await.unwrap()
    }));
    let artwork = ArtworkService::with_loopback_fixture(db.clone(), upstream_port).unwrap();

    let router = Router::new()
        .nest("/sonarr", v3::router(db.clone(), MediaDomain::Tv))
        .nest("/radarr", v3::router(db.clone(), MediaDomain::Movies))
        .layer(axum::Extension(artwork));
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let host = format!("http://{}", socket.local_addr()?);
    let _server = Listener(tokio::spawn(async move {
        axum::serve(socket, router).await.unwrap()
    }));
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .no_proxy()
        .build()?;

    // 1. V3 series resource populates `images` array (poster first, fanart second for Bazarr
    // compatibility per #762, using `/{prefix}/MediaCover/{id}/{cover}.{ext}`) and honors
    // `includeSeasonImages`.
    let series_no_season = response(&client, &format!("{host}/sonarr/api/v3/series/7"), 200).await;
    let images = series_no_season["images"].as_array().unwrap();
    assert_eq!(images.len(), 2);
    assert_eq!(images[0]["coverType"], "poster");
    assert_eq!(images[0]["remoteUrl"], tv_poster_remote);
    assert_eq!(images[0]["url"], "/sonarr/MediaCover/7/poster.jpg");
    assert_eq!(images[1]["coverType"], "fanart");
    assert_eq!(images[1]["remoteUrl"], tv_fanart_remote);
    assert_eq!(images[1]["url"], "/sonarr/MediaCover/7/fanart.jpg");
    assert!(series_no_season["seasons"][0].get("images").is_none());

    let series_with_season = response(
        &client,
        &format!("{host}/sonarr/api/v3/series/7?includeSeasonImages=true"),
        200,
    )
    .await;
    assert_eq!(
        series_with_season["seasons"][0]["images"],
        json!([{"coverType":"poster","url":season_poster_remote,"remoteUrl":season_poster_remote}])
    );
    assert_eq!(series_with_season["seasons"][1]["images"], json!([]));

    // Title without artwork sources still exposes an empty `images` array, and a TV series with
    // `tvdb_id = NULL` and `tmdb_id` matching another series's `tvdb_id` never borrows its artwork.
    let all_series = response(&client, &format!("{host}/sonarr/api/v3/series"), 200).await;
    let empty_series = all_series
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["id"] == 8)
        .unwrap();
    assert_eq!(empty_series["images"], json!([]));
    let collision_series = all_series
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["id"] == 9)
        .unwrap();
    assert_eq!(collision_series["images"], json!([]));

    // Round-trip PUT with populated `images` succeeds cleanly (READ_ONLY ignores `images`).
    let mut edited_series = series_no_season.clone();
    edited_series["monitored"] = json!(false);
    let saved_series = write(
        client.put(format!("{host}/sonarr/api/v3/series/7")),
        edited_series,
        202,
    )
    .await;
    assert_eq!(saved_series["monitored"], false);
    assert_eq!(saved_series["images"].as_array().unwrap().len(), 2);

    // 2. V3 movie resource populates `images` array and respects `excludeLocalCovers=true`.
    let movies_local = response(&client, &format!("{host}/radarr/api/v3/movie"), 200).await;
    let m7 = movies_local
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["id"] == 7)
        .unwrap();
    let m8 = movies_local
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["id"] == 8)
        .unwrap();
    assert_eq!(m7["images"].as_array().unwrap().len(), 2);
    assert_eq!(m7["images"][0]["coverType"], "poster");
    assert_eq!(m7["images"][0]["url"], "/radarr/MediaCover/7/poster.jpg");
    assert_eq!(m7["images"][1]["coverType"], "banner");
    assert_eq!(m7["images"][1]["url"], "/radarr/MediaCover/7/banner.png");
    assert_eq!(m8["images"], json!([]));

    let movies_remote = response(
        &client,
        &format!("{host}/radarr/api/v3/movie?excludeLocalCovers=true"),
        200,
    )
    .await;
    let m7_remote = movies_remote
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["id"] == 7)
        .unwrap();
    assert_eq!(m7_remote["images"][0]["url"], mv_poster_remote);
    assert_eq!(m7_remote["images"][1]["url"], mv_banner_remote);

    // 3. Resized local cover variants produce real downscaled JPEG dimensions while original stays untouched.
    let orig_reply = client
        .get(format!("{host}/sonarr/api/v3/mediacover/7/poster.jpg"))
        .send()
        .await?;
    assert_eq!(orig_reply.status(), 200);
    assert_eq!(
        orig_reply.bytes().await?.as_ref(),
        local_tv_poster.as_slice()
    );

    for (variant, expected_h, expected_w) in [
        ("poster-250.jpg", 250_u32, 167_u32),
        ("poster-500.jpg", 500, 333),
        ("fanart-360.jpg", 360, 640),
        ("fanart-180.jpg", 180, 320),
    ] {
        let reply = client
            .get(format!("{host}/sonarr/api/v3/mediacover/7/{variant}"))
            .send()
            .await?;
        assert_eq!(reply.status(), 200, "{variant}");
        assert_eq!(reply.headers()["content-type"], "image/jpeg");
        assert_eq!(reply.headers()["x-content-type-options"], "nosniff");
        let bytes = reply.bytes().await?;
        let img = image::load_from_memory(&bytes).unwrap();
        assert_eq!(
            (img.width(), img.height()),
            (expected_w, expected_h),
            "{variant}"
        );
    }

    // 4. Tiny local image is NEVER upscaled when a larger target height is requested.
    let no_upscale = client
        .get(format!("{host}/radarr/api/v3/mediacover/7/poster-500.jpg"))
        .send()
        .await?;
    assert_eq!(no_upscale.status(), 200);
    let no_upscale_img = image::load_from_memory(&no_upscale.bytes().await?).unwrap();
    assert_eq!(
        (no_upscale_img.width(), no_upscale_img.height()),
        (100, 150)
    );

    // 5. Cached remote fallback cover is downscaled AND gets its own ETag + 304 Not Modified.
    let remote_orig = client
        .get(format!("{host}/radarr/api/v3/mediacover/7/banner.png"))
        .send()
        .await?;
    assert_eq!(remote_orig.status(), 200);
    let orig_etag = remote_orig.headers()["etag"].to_str()?.to_owned();

    let remote_70 = client
        .get(format!("{host}/radarr/api/v3/mediacover/7/banner-70.png"))
        .send()
        .await?;
    assert_eq!(remote_70.status(), 200);
    assert_eq!(remote_70.headers()["content-type"], "image/png");
    let resized_etag = remote_70.headers()["etag"].to_str()?.to_owned();
    assert_ne!(resized_etag, orig_etag);
    let remote_70_img = image::load_from_memory(&remote_70.bytes().await?).unwrap();
    assert_eq!((remote_70_img.width(), remote_70_img.height()), (379, 70));

    let cached_304 = client
        .get(format!("{host}/radarr/api/v3/mediacover/7/banner-70.png"))
        .header("if-none-match", &resized_etag)
        .send()
        .await?;
    assert_eq!(cached_304.status(), 304);
    Ok(())
}
