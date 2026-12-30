//! Render from a short read transaction. All filesystem work follows commit.
use super::*;
use std::path::Path as FsPath;

pub(super) const MAX_EPISODES: i64 = 10_000;
pub(super) const MAX_BYTES: usize = 1024 * 1024;

#[derive(Serialize, PartialEq)]
pub(super) struct Plan {
    pub target: ConsumerTarget,
    pub root: String,
    pub folder: String,
    pub implementation: &'static str,
    pub library: String,
    pub media_leaf: Option<String>,
    pub leaf: String,
    pub file_name: String,
    pub content: String,
}

fn text(value: &str) -> Result<&str> {
    if value.trim().is_empty()
        || value.chars().any(|c| {
            c.is_control() || matches!(c, '\u{2028}' | '\u{2029}' | '\u{fffe}' | '\u{ffff}')
        })
    {
        return Err(invalid());
    }
    Ok(value)
}

pub(super) fn xml(value: &str) -> Result<String> {
    if value.chars().any(|ch| {
        matches!(ch, '\u{fffe}' | '\u{ffff}')
            || ch.is_control() && !matches!(ch, '\n' | '\r' | '\t')
    }) {
        return Err(invalid());
    }
    Ok(value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;"))
}

async fn movie(c: &Connection, id: i64) -> Result<(String, String)> {
    let row = c
        .query(
            "SELECT m.path,d.title,d.year,d.imdb_id,d.runtime,d.status,d.genres_json,d.overview,
            (SELECT CAST(json_extract(value,'$.value') AS REAL) FROM json_each(d.ratings_json)
             WHERE json_extract(value,'$.source')='tmdb'),s.added
        FROM movies m JOIN movie_metadata d ON m.metadata_id=d.id
        LEFT JOIN library_settings s ON s.movie_id=m.id WHERE m.id=?
        AND length(CAST(m.path AS BLOB))<=4096 AND length(CAST(d.title AS BLOB))<=4096
        AND length(CAST(coalesce(d.imdb_id,'') AS BLOB))<=128",
            [id],
        )
        .await?
        .next()
        .await?
        .ok_or_else(missing)?;
    let mut out = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<Movie>\n  <LocalTitle>{}</LocalTitle>\n",
        xml(&row.get::<String>(1)?)?
    );
    out.push_str(&formats::optional("Overview", row.get(7)?)?);
    if let Some(added) = row.get::<Option<String>>(9)?
        && let Ok(date) = added.parse::<chrono::DateTime<chrono::Utc>>()
    {
        out.push_str(&format!(
            "  <Added>{}</Added>\n",
            date.format("%m/%d/%Y %H:%M:%S %p")
        ));
    }
    let rating = row.get::<Option<f64>>(8)?.unwrap_or_default();
    out.push_str(&format!("  <Rating>{rating}</Rating>\n"));
    if let Some(year) = row.get::<Option<i64>>(2)? {
        out.push_str(&format!("  <ProductionYear>{year}</ProductionYear>\n"));
    }
    if let Some(imdb) = row.get::<Option<String>>(3)? {
        let key = xml(&imdb)?;
        out.push_str(&format!("  <id>{key}</id>\n  <IMDB>{key}</IMDB>\n"));
    }
    if let Some(runtime) = row.get::<Option<i64>>(4)? {
        out.push_str(&format!("  <RunningTime>{runtime}</RunningTime>\n"));
    }
    if let Some(status) = row.get::<Option<String>>(5)? {
        let label = match status.as_str() {
            "tba" => "TBA",
            "announced" => "Announced",
            "in_cinemas" => "InCinemas",
            "released" => "Released",
            "deleted" => "Deleted",
            _ => return Err(invalid()),
        };
        out.push_str(&format!("  <Status>{label}</Status>\n"));
    }
    if let Some(genres) = row.get::<Option<String>>(6)? {
        let genres: Vec<String> = serde_json::from_str(&genres).map_err(|_| invalid())?;
        out.push_str("  <Genres>\n");
        for genre in genres {
            out.push_str(&format!("    <Genre>{}</Genre>\n", xml(&genre)?));
        }
        out.push_str("  </Genres>\n");
    }
    out.push_str("  <LockData>false</LockData>\n</Movie>\n");
    Ok((row.get(0)?, out))
}

async fn series(c: &Connection, id: i64, mappings: bool) -> Result<(String, String)> {
    let row = c
        .query(
            "SELECT path,title,year,tvdb_id,imdb_id FROM series WHERE id=?
        AND length(CAST(path AS BLOB))<=4096 AND length(CAST(title AS BLOB))<=4096",
            [id],
        )
        .await?
        .next()
        .await?
        .ok_or_else(missing)?;
    let folder: String = row.get(0)?;
    let mut out = format!("Title: {}\n", text(&row.get::<String>(1)?)?);
    if let Some(year) = row.get::<Option<i64>>(2)? {
        out.push_str(&format!("Year: {year}\n"));
    }
    if let Some(tvdb) = row.get::<Option<i64>>(3)? {
        out.push_str(&format!("TvdbId: {tvdb}\n"));
    }
    if let Some(imdb) = row.get::<Option<String>>(4)? {
        out.push_str(&format!("ImdbId: {}\n", text(&imdb)?));
    }
    if mappings {
        let mut rows=c.query("SELECT f.id,CASE WHEN length(CAST(f.path AS BLOB))<=4096 THEN f.path END,e.season,e.number
            FROM episodes e JOIN episode_files f ON f.id=e.episode_file_id AND f.series_id=e.series_id
            WHERE e.series_id=? ORDER BY f.id,e.season,e.number LIMIT ?",params![id,MAX_EPISODES+1]).await?;
        let mut count = 0;
        let mut active = None;
        let mut relative = String::new();
        while let Some(r) = rows.next().await? {
            count += 1;
            if count > MAX_EPISODES {
                return Err(invalid());
            }
            let file: i64 = r.get(0)?;
            let season: i64 = r.get(2)?;
            let episode: i64 = r.get(3)?;
            if let Some((previous, first_season)) = active
                && previous == file
            {
                // One mapping per file, using its first season. Specials name only the first episode.
                if first_season != 0 {
                    out.push_str(&format!("-E{episode:02}"));
                }
            } else {
                if active.is_some() {
                    out.push_str(&format!(": {relative}\n"));
                }
                let path = r.get::<Option<String>>(1)?.ok_or_else(invalid)?;
                import::validate_path(&path).map_err(|_| invalid())?;
                relative = text(
                    FsPath::new(&path)
                        .strip_prefix(&folder)
                        .ok()
                        .and_then(|v| v.to_str())
                        .ok_or_else(invalid)?,
                )?
                .to_string();
                if relative.contains('\\') {
                    return Err(invalid());
                }
                active = Some((file, season));
                if season == 0 {
                    out.push_str(&format!("Episode: SP{episode:02}"));
                } else {
                    out.push_str(&format!("Episode: S{season:02}E{episode:02}"));
                }
            }
            if out.len() > MAX_BYTES {
                return Err(invalid());
            }
        }
        if active.is_some() {
            out.push_str(&format!(": {relative}\n"));
        }
    }
    Ok((folder, out))
}

/// Whether `library` is one title's folder and nothing else's. Exports, documents and artwork alike,
/// refuse a folder that is also another title's or a registered root folder.
pub(super) async fn sole_owner(c: &Connection, library: &str) -> Result<bool> {
    let owners: i64 = c
        .query(
            "SELECT (SELECT count(*) FROM series WHERE path=?1)+(SELECT count(*) FROM movies WHERE path=?1)
             +(SELECT count(*) FROM root_folders WHERE path=?1)",
            [library],
        )
        .await?
        .next()
        .await?
        .ok_or_else(missing)?
        .get(0)?;
    Ok(owners == 1)
}

pub(super) async fn plan(
    db: &Database,
    consumer: Consumer,
    target: ConsumerTarget,
) -> Result<Plan> {
    if target.library_id <= 0 || target.root_folder_id <= 0 || target.revision <= 0 {
        return Err(invalid());
    }
    let c = db.connect().await?;
    let tx = c.transaction().await?;
    let settings = consumer.setting(&tx).await?;
    if !settings.enabled || target.revision != settings.revision {
        return Err(conflict());
    }
    let root: String = tx
        .query(
            "SELECT path FROM root_folders WHERE id=? AND media_type=?",
            params![target.root_folder_id, consumer.media()],
        )
        .await?
        .next()
        .await?
        .ok_or_else(missing)?
        .get(0)?;
    use Consumer::*;
    use formats::Document;
    if target.use_movie_filename.is_some() && !matches!(consumer, KodiMovie) {
        return Err(invalid());
    }
    // A document the writer's options turn off is not written, explicitly or automatically.
    let on = |option| settings.options.on(option);
    let wanted = match (consumer, target.episode_id) {
        (Plex, None) => on(Opt::PlexMatchFile),
        (KodiTv, None) => on(Opt::SeriesMetadata) || on(Opt::SeriesUrl),
        (KodiTv | WdtvTv | RoksboxTv, Some(_)) => on(Opt::EpisodeMetadata),
        (KodiMovie, None) => on(Opt::MovieMetadata) || on(Opt::MovieUrl),
        (MediaBrowser | WdtvMovie | RoksboxMovie, None) => on(Opt::MovieMetadata),
        _ => true,
    };
    if !wanted {
        return Err(Error(StatusCode::CONFLICT, "metadata_option_disabled"));
    }
    let document = match (consumer, target.episode_id) {
        (Plex, None) => Document::standalone(
            ".plexmatch",
            series(&tx, target.library_id, settings.episode_mappings).await?,
        ),
        (MediaBrowser, None) => {
            Document::standalone("movie.xml", movie(&tx, target.library_id).await?)
        }
        (KodiTv, None) => formats::show(&tx, target.library_id, settings.options).await?,
        (KodiTv | WdtvTv | RoksboxTv, Some(id)) => {
            formats::episode(&tx, consumer, target.library_id, id, settings.options).await?
        }
        (KodiMovie | WdtvMovie | RoksboxMovie, None) => {
            formats::film(&tx, consumer, &target, settings.options).await?
        }
        _ => return Err(invalid()),
    };
    let Document {
        library,
        media_path,
        name: leaf,
        content,
    } = document;
    for path in [&root, &library] {
        import::validate_path(text(path)?).map_err(|_| invalid())?;
    }
    if content.len() > MAX_BYTES || FsPath::new(&library).parent() != Some(FsPath::new(&root)) {
        return Err(invalid());
    }
    if !sole_owner(&tx, &library).await? {
        return Err(conflict());
    }
    let (folder, media_leaf) = if let Some(path) = media_path {
        let media = FsPath::new(text(&path)?);
        let parent = media.parent().ok_or_else(invalid)?;
        let relative = parent.strip_prefix(&library).map_err(|_| invalid())?;
        // A single direct season subdirectory is allowed. Never cross into
        // another registered root or library item during a sidecar export.
        if relative.components().count() > 1 {
            return Err(invalid());
        }
        let folder = parent.to_str().ok_or_else(invalid)?.to_owned();
        if folder!=library && tx.query("SELECT 1 FROM series WHERE path=?1 UNION ALL SELECT 1 FROM movies WHERE path=?1 UNION ALL SELECT 1 FROM root_folders WHERE path=?1 LIMIT 1",[folder.clone()]).await?.next().await?.is_some(){return Err(conflict());}
        (
            folder,
            Some(
                media
                    .file_name()
                    .and_then(|v| v.to_str())
                    .ok_or_else(invalid)?
                    .to_owned(),
            ),
        )
    } else {
        (library.clone(), None)
    };
    if leaf.contains(['/', '\\']) || leaf.len() > 255 {
        return Err(invalid());
    }
    let path = FsPath::new(&folder).join(&leaf);
    let output = path.to_str().ok_or_else(invalid)?;
    import::validate_path(output).map_err(|_| invalid())?;
    if tx.query("SELECT 1 FROM episode_files WHERE path=?1 UNION ALL SELECT 1 FROM movie_files WHERE path=?1 LIMIT 1",[output]).await?.next().await?.is_some(){return Err(conflict());}
    let file_name = path
        .strip_prefix(&library)
        .ok()
        .and_then(|v| v.to_str())
        .ok_or_else(invalid)?
        .to_owned();
    tx.commit().await?;
    Ok(Plan {
        target,
        root,
        library,
        folder,
        implementation: consumer.name(),
        media_leaf,
        leaf,
        file_name,
        content,
    })
}
