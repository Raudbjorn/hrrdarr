//! Provider images below series level use the same ownership journal as documents.
use super::*;

pub(super) struct TvImage {
    library: String,
    season: i64,
    series_poster: Option<artwork::ArtworkOwner>,
    banner: bool,
    pub(super) episode: Option<i64>,
    media: Option<String>,
    folder: String,
    leaf: String,
}

pub(super) async fn seasons(
    c: &Connection,
    consumer: Consumer,
    owner: i64,
    library: &str,
    out: &mut Vec<Target>,
) -> Result<()> {
    if matches!(consumer, Consumer::KodiTv) {
        let mut rows = c.query("SELECT s.tvdb_id FROM series s JOIN artwork_sources a ON a.domain='series' AND a.owner_id=s.tvdb_id AND a.cover_type='poster' WHERE s.id=?", [owner]).await?;
        if let Some(row) = rows.next().await?
            && let Some(key) =
                artwork::ArtworkOwner::new(artwork::ArtworkDomain::Series, row.get(0)?)
        {
            out.push(Target::TvImage(TvImage {
                library: library.to_owned(),
                season: 0,
                series_poster: Some(key),
                banner: false,
                episode: None,
                media: None,
                folder: library.to_owned(),
                leaf: "season-all-poster.jpg".to_owned(),
            }));
        }
        let mut rows=c.query("SELECT number FROM seasons WHERE series_id=? AND banner_url IS NOT NULL ORDER BY number LIMIT ?",params![owner,MAX_FILES]).await?;
        while let Some(row) = rows.next().await? {
            let season: i64 = row.get(0)?;
            let leaf = if season == 0 {
                "season-specials-banner.jpg".to_owned()
            } else {
                format!("season{season:02}-banner.jpg")
            };
            out.push(Target::TvImage(TvImage {
                library: library.to_owned(),
                season,
                series_poster: None,
                banner: true,
                episode: None,
                media: None,
                folder: library.to_owned(),
                leaf,
            }));
        }
    }
    let sql = format!(
        "SELECT p.season,(SELECT f.path FROM episodes e JOIN episode_files f
        ON e.episode_file_id=f.id AND e.series_id=f.series_id
        WHERE e.series_id=p.series_id AND e.season=p.season AND {}
        ORDER BY e.number,e.id LIMIT 1) FROM season_posters p
        WHERE p.series_id=? ORDER BY p.season LIMIT ?",
        crate::media_files::active_file_sql("tv")
    );
    let mut rows = c.query(&sql, params![owner, MAX_FILES]).await?;
    while let Some(row) = rows.next().await? {
        let season: i64 = row.get(0)?;
        let (folder, leaf) = if matches!(consumer, Consumer::KodiTv) {
            let stem = if season == 0 {
                "season-specials-poster".to_owned()
            } else {
                format!("season{season:02}-poster")
            };
            (library.to_owned(), format!("{stem}.jpg"))
        } else {
            let Some(path) = row.get::<Option<String>>(1)? else {
                continue;
            };
            let Some(dir) = FsPath::new(&path).parent() else {
                continue;
            };
            // A flat series has no season directory. Never give it a season's folder.jpg.
            if dir.parent() != Some(FsPath::new(library)) {
                continue;
            }
            let name = dir
                .file_name()
                .and_then(|v| v.to_str())
                .ok_or_else(invalid)?;
            let leaf = if matches!(consumer, Consumer::WdtvTv) {
                "folder.jpg".to_owned()
            } else {
                format!("{name}.jpg")
            };
            (dir.to_str().ok_or_else(invalid)?.to_owned(), leaf)
        };
        out.push(Target::TvImage(TvImage {
            library: library.to_owned(),
            season,
            series_poster: None,
            banner: false,
            episode: None,
            media: None,
            folder,
            leaf,
        }));
    }
    Ok(())
}

pub(super) fn still(
    consumer: Consumer,
    library: &str,
    episode: i64,
    season: i64,
    path: String,
) -> Result<Target> {
    let source = FsPath::new(&path);
    let stem = source
        .file_stem()
        .and_then(|v| v.to_str())
        .ok_or_else(invalid)?;
    if stem.starts_with('.') || stem.trim().is_empty() || source.extension().is_none() {
        return Err(invalid());
    }
    let leaf = match consumer {
        Consumer::KodiTv => format!("{stem}-thumb.jpg"),
        Consumer::WdtvTv => format!("{stem}.metathumb"),
        Consumer::RoksboxTv => format!("{stem}.jpg"),
        _ => return Err(invalid()),
    };
    let folder = source
        .parent()
        .and_then(|v| v.to_str())
        .ok_or_else(invalid)?
        .to_owned();
    Ok(Target::TvImage(TvImage {
        library: library.to_owned(),
        season,
        series_poster: None,
        banner: false,
        episode: Some(episode),
        media: Some(path),
        folder,
        leaf,
    }))
}

fn jpeg(image: artwork::Image) -> Result<Vec<u8>> {
    let failed = || Error(StatusCode::SERVICE_UNAVAILABLE, ARTWORK_UNAVAILABLE);
    if image.mime == "image/jpeg" {
        return Ok(image.bytes);
    }
    let mut reader = image::ImageReader::new(std::io::Cursor::new(image.bytes))
        .with_guessed_format()
        .map_err(|_| failed())?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(64 * 1024 * 1024);
    reader.limits(limits);
    let rgb = reader.decode().map_err(|_| failed())?.into_rgb8();
    let mut bytes = Vec::new();
    image::codecs::jpeg::JpegEncoder::new(&mut bytes)
        .encode_image(&rgb)
        .map_err(|_| failed())?;
    if bytes.len() as u64 > MAX_FILE_BYTES {
        return Err(failed());
    }
    Ok(bytes)
}

pub(super) async fn write(
    db: &Arc<Database>,
    permit: &Permit,
    service: &artwork::Service,
    consumer: Consumer,
    owner: i64,
    target: TvImage,
) -> Result<()> {
    let TvImage {
        library,
        season,
        series_poster,
        banner,
        episode,
        media,
        folder,
        leaf,
    } = target;
    let path = FsPath::new(&folder).join(&leaf);
    let path = path.to_str().ok_or_else(invalid)?;
    import::validate_path(path).map_err(|_| invalid())?;
    if !FsPath::new(&folder).starts_with(&library) || leaf.len() > 255 || leaf.starts_with('.') {
        return Err(invalid());
    }
    let deadline = tokio::time::Instant::now() + ARTWORK_FETCH_LIMIT;
    let image = if let Some(key) = series_poster {
        service
            .remote_by(key, artwork::CoverType::Poster, Some(deadline))
            .await
    } else {
        service
            .remote_tv_by(owner, season, episode, banner, Some(deadline))
            .await
    };
    let image = match image {
        Ok(image) => image,
        Err(artwork::Failure::Missing) => return Ok(()),
        Err(_) => return Err(Error(StatusCode::SERVICE_UNAVAILABLE, ARTWORK_UNAVAILABLE)),
    };
    let content = tokio::task::spawn_blocking(move || jpeg(image))
        .await
        .map_err(|_| unavailable())??;
    let c = db.connect().await?;
    // Recheck the folder and the associated file after waiting for the provider.
    let eligible=c.query("SELECT 1 FROM series WHERE id=?1 AND path=?2
        AND NOT EXISTS(SELECT 1 FROM episode_files WHERE path=?3 UNION ALL SELECT 1 FROM movie_files WHERE path=?3)
        AND NOT EXISTS(SELECT 1 FROM (SELECT path FROM series UNION ALL SELECT path FROM movies UNION ALL SELECT path FROM root_folders)
            WHERE substr(path,1,length(?2)+1)=?2||'/' AND substr(?4||'/',1,length(path)+1)=path||'/')",
        params![owner,library.as_str(),path,folder.as_str()]).await?.next().await?.is_some();
    if !eligible
        || !render::sole_owner(&c, &library).await?
        || media_path(db, episode).await? != media
    {
        return Err(conflict());
    }
    let media_leaf = media
        .as_deref()
        .and_then(|v| FsPath::new(v).file_name()?.to_str())
        .map(str::to_owned);
    write_file(
        db,
        permit,
        consumer,
        owner,
        Output {
            folder,
            leaf,
            media_leaf,
            media_path: media,
            content,
            takeover: None,
        },
    )
    .await
}
