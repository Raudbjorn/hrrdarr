//! File-associated metadata. The database, never request-supplied text,
//! selects the media path, catalog facts and resulting single sidecar name.
use super::{Consumer::*, render::xml, *};
use std::path::Path as FsPath;

pub(super) struct Document {
    pub library: String,
    pub media_path: Option<String>,
    pub name: String,
    pub content: String,
}
impl Document {
    pub fn standalone(name: &str, (library, content): (String, String)) -> Self {
        Self {
            library,
            content,
            name: name.into(),
            media_path: None,
        }
    }
    fn companion(library: String, path: String, ext: &str, content: String) -> Result<Self> {
        import::validate_path(&path).map_err(|_| invalid())?;
        let source = FsPath::new(&path);
        let stem = source
            .file_stem()
            .and_then(|v| v.to_str())
            .ok_or_else(invalid)?;
        if stem.starts_with('.') || stem.trim().is_empty() || source.extension().is_none() {
            return Err(invalid());
        }
        let name = format!("{stem}.{ext}");
        if source
            .file_name()
            .and_then(|v| v.to_str())
            .is_some_and(|v| v.eq_ignore_ascii_case(&name))
            || name.eq_ignore_ascii_case("tvshow.nfo")
        {
            return Err(conflict());
        }
        Ok(Self {
            library,
            media_path: Some(path),
            name,
            content,
        })
    }
}

fn genres(value: Option<String>, kodi: bool) -> Result<String> {
    let Some(value) = value else {
        return Ok(String::new());
    };
    let values: Vec<String> = serde_json::from_str(&value).map_err(|_| invalid())?;
    let values = values.iter().map(|s| xml(s)).collect::<Result<Vec<_>>>()?;
    if values.is_empty() {
        return Ok(String::new());
    }
    Ok(format!(
        "<genre>{}</genre>",
        values.join(if kodi { "</genre><genre>" } else { " / " })
    ))
}
fn identifier(kind: &str, id: Option<i64>) -> String {
    id.map(|id| format!("<uniqueid type=\"{kind}\" default=\"true\">{id}</uniqueid>"))
        .unwrap_or_default()
}
pub(super) fn optional(field: &str, value: Option<String>) -> Result<String> {
    match value.filter(|s| !s.trim().is_empty()) {
        Some(value) => Ok(format!("<{field}>{}</{field}>", xml(&value)?)),
        None => Ok(String::new()),
    }
}
fn number(field: &str, value: Option<i64>) -> String {
    value
        .map(|v| format!("<{field}>{v}</{field}>"))
        .unwrap_or_default()
}
fn actor(name: &str, role: Option<String>, order: i64) -> Result<String> {
    Ok(format!(
        "<actor><name>{}</name>{}<order>{order}</order></actor>",
        xml(name)?,
        optional("role", role)?
    ))
}

async fn tags(c: &Connection, id: i64, tv: bool, out: &mut String) -> Result<()> {
    let sql = if tv {
        "SELECT label FROM series_tags JOIN tags ON tags.id=tag_id WHERE series_id=? ORDER BY label"
    } else {
        "SELECT label FROM movie_tags JOIN tags ON tags.id=tag_id WHERE movie_id=? ORDER BY label"
    };
    let mut rows = c.query(sql, [id]).await?;
    while let Some(row) = rows.next().await? {
        out.push_str(&optional("tag", row.get(0)?)?);
        if out.len() > render::MAX_BYTES {
            return Err(invalid());
        }
    }
    Ok(())
}

fn list(field: &str, items: &serde_json::Value) -> Result<String> {
    let mut out = String::new();
    if let Some(items) = items.as_array() {
        for name in items.iter().filter_map(serde_json::Value::as_str).take(32) {
            out.push_str(&optional(field, Some(name.to_owned()))?);
        }
    }
    Ok(out)
}

fn streams(raw: Option<String>) -> Result<String> {
    let Some(raw) = raw else {
        return Ok(String::new());
    };
    let info: serde_json::Value = serde_json::from_str(&raw).map_err(|_| invalid())?;
    let text = |field: &str, value: Option<&str>| optional(field, value.map(str::to_owned));
    let mut video = text(
        "codec",
        info["video_codec"]
            .as_str()
            .or(info["video_format"].as_str()),
    )?;
    for key in ["width", "height"] {
        video.push_str(&number(key, info[key].as_i64()));
    }
    if let (Some(width), Some(height)) = (info["width"].as_u64(), info["height"].as_u64())
        && width > 0
        && height > 0
    {
        video.push_str(&format!(
            "<aspect>{:.4}</aspect>",
            width as f64 / height as f64
        ));
    }
    video.push_str(&number("bitrate", info["video_bitrate"].as_i64()));
    if let Some(fps) = info["video_fps"].as_f64().filter(|fps| *fps > 0.0) {
        video.push_str(&format!("<framerate>{fps}</framerate>"));
    }
    video.push_str(&text("scantype", info["scan_type"].as_str())?);
    video.push_str(&text(
        "hdrtype",
        info["video_dynamic_range_type"]
            .as_str()
            .or(info["video_dynamic_range"].as_str())
            .filter(|value| !value.eq_ignore_ascii_case("SDR")),
    )?);
    if let Some(seconds) = info["runtime_ticks"].as_u64().map(|n| n / 10_000_000) {
        video.push_str(&format!(
            "<durationinseconds>{seconds}</durationinseconds><duration>{}</duration>",
            seconds / 60
        ));
    }
    let mut out = String::new();
    if !video.is_empty() {
        out.push_str(&format!("<video>{video}</video>"));
    }
    let mut audio =
        |codec: Option<&str>, channels: Option<i64>, language: Option<&str>| -> Result<()> {
            let fields = format!(
                "{}{}{}",
                text("codec", codec)?,
                number("channels", channels),
                text("language", language)?
            );
            if !fields.is_empty() {
                out.push_str(&format!("<audio>{fields}</audio>"));
            }
            Ok(())
        };
    if let Some(rows) = info["audio_streams"].as_array() {
        for row in rows {
            audio(
                row["format"].as_str().or(row["codec_id"].as_str()),
                row["channels"].as_i64(),
                row["language"].as_str(),
            )?;
        }
    } else {
        let languages = info["audio_languages"].as_str().unwrap_or_default();
        for (i, language) in languages.split('/').enumerate() {
            audio(
                if i == 0 {
                    info["audio_codec"]
                        .as_str()
                        .or(info["audio_format"].as_str())
                } else {
                    None
                },
                if i == 0 {
                    info["audio_channel_count"].as_i64()
                } else {
                    None
                },
                Some(language),
            )?;
        }
    }
    let mut subtitle = |language: &str| -> Result<()> {
        if !language.trim().is_empty() {
            out.push_str(&format!(
                "<subtitle><language>{}</language></subtitle>",
                xml(language)?
            ));
        }
        Ok(())
    };
    if let Some(rows) = info["subtitle_streams"].as_array() {
        for language in rows.iter().filter_map(|row| row["language"].as_str()) {
            subtitle(language)?;
        }
    } else if let Some(languages) = info["subtitles"].as_str() {
        for language in languages.split('/') {
            subtitle(language)?;
        }
    }
    if !out.is_empty() {
        out = format!("<fileinfo><streamdetails>{out}</streamdetails></fileinfo>");
    }
    Ok(out)
}

async fn movie_details(c: &Connection, id: i64, out: &mut String) -> Result<()> {
    tags(c, id, false, out).await?;
    let mut credits=c.query("SELECT credit_type,person_name,character,job,credit_order FROM movie_credits JOIN movies ON movies.metadata_id=movie_credits.metadata_id WHERE movies.id=? ORDER BY credit_order,movie_credits.id",[id]).await?;
    while let Some(row) = credits.next().await? {
        let name: String = row.get(1)?;
        if row.get::<String>(0)? == "cast" {
            out.push_str(&actor(&name, row.get(2)?, row.get(4)?)?);
        } else {
            let field = match row.get::<Option<String>>(3)?.as_deref() {
                Some("Director") => "director",
                Some("Writer" | "Screenplay" | "Story") => "credits",
                _ => continue,
            };
            out.push_str(&optional(field, Some(name))?);
        }
        if out.len() > render::MAX_BYTES {
            return Err(invalid());
        }
    }
    let mut images=c.query("SELECT cover_type,remote_url FROM artwork_sources WHERE domain='movie' AND owner_id=(SELECT tmdb_id FROM movie_metadata JOIN movies ON movies.metadata_id=movie_metadata.id WHERE movies.id=?) ORDER BY cover_type",[id]).await?;
    while let Some(row) = images.next().await? {
        let Some(url) =
            crate::artwork::admit(&row.get::<String>(1)?).filter(|url| url.query().is_none())
        else {
            continue;
        };
        let kind: String = row.get(0)?;
        let url = xml(url.as_str())?;
        let preview = url.replace('"', "&quot;");
        if kind == "fanart" {
            out.push_str(&format!(
                r#"<fanart><thumb preview="{preview}">{url}</thumb></fanart>"#
            ));
        } else {
            out.push_str(&format!(
                r#"<thumb aspect="{kind}" preview="{preview}">{url}</thumb>"#
            ));
        }
    }
    Ok(())
}

pub(super) async fn show(c: &Connection, id: i64, options: ConsumerOptions) -> Result<Document> {
    let r = c
        .query(
            "SELECT path,title,tvdb_id,genres_json,status,year,overview,first_aired,network,certification,imdb_id,rating,tmdb_id,tvmaze_id,actors_json,last_aired FROM series WHERE id=?
         AND length(CAST(path AS BLOB))<=4096 AND length(CAST(title AS BLOB))<=4096",
            [id],
        )
        .await?
        .next()
        .await?
        .ok_or_else(missing)?;
    let title = xml(&r.get::<String>(1)?)?;
    let tvdb: Option<i64> = r.get(2)?;
    let mut out = String::new();
    if options.on(Opt::SeriesMetadata) {
        out.push_str(&format!("<tvshow><title>{title}</title>"));
        out.push_str(&number("id", tvdb));
        out.push_str(&identifier("tvdb", tvdb));
        out.push_str(&genres(r.get(3)?, true)?);
        out.push_str(&optional("status", r.get(4)?)?);
        out.push_str(&number("year", r.get(5)?));
        out.push_str(&optional("plot", r.get(6)?)?);
        out.push_str(&optional("premiered", r.get(7)?)?);
        if r.get::<Option<String>>(4)?
            .is_some_and(|status| status.eq_ignore_ascii_case("ended"))
        {
            out.push_str(&optional("enddate", r.get(15)?)?);
        }
        let mut seasons=c.query("SELECT number,title FROM seasons WHERE series_id=? AND title IS NOT NULL ORDER BY number",[id]).await?;
        while let Some(row) = seasons.next().await? {
            out.push_str(&format!(
                r#"<namedseason number="{}">{}</namedseason>"#,
                row.get::<i64>(0)?,
                xml(&row.get::<String>(1)?)?
            ));
            if out.len() > render::MAX_BYTES {
                return Err(invalid());
            }
        }
        out.push_str(&optional("studio", r.get(8)?)?);
        out.push_str(&optional("mpaa", r.get(9)?)?);
        if let Some(imdb) = r.get::<Option<String>>(10)? {
            out.push_str(&format!(
                r#"<uniqueid type="imdb">{}</uniqueid>"#,
                xml(&imdb)?
            ));
        }
        if let Some(rating) = r.get::<Option<f64>>(11)? {
            out.push_str(&format!(r#"<ratings><rating name="tvdb" max="10" default="true"><value>{rating}</value></rating></ratings>"#));
        }
        if let Some(tmdb) = r.get::<Option<i64>>(12)? {
            out.push_str(&format!(r#"<uniqueid type="tmdb">{tmdb}</uniqueid>"#));
        }
        if let Some(maze) = r.get::<Option<i64>>(13)? {
            out.push_str(&format!(r#"<uniqueid type="tvmaze">{maze}</uniqueid>"#));
        }
        if let Some(raw) = r.get::<Option<String>>(14)? {
            let cast: Vec<(String, String)> = serde_json::from_str(&raw).map_err(|_| invalid())?;
            for (order, (name, role)) in cast.into_iter().enumerate() {
                out.push_str(&actor(&name, Some(role), order as i64)?);
            }
        }
        tags(c, id, true, &mut out).await?;
        if let Some(tvdb) = tvdb
            && options.on(Opt::SeriesEpisodeGuide)
        {
            out.push_str(&format!(
                "<episodeguide>{{\"tvdb\":\"{tvdb}\"}}</episodeguide>"
            ));
        }
        out.push_str("</tvshow>\n");
    }
    // Sonarr's URL line follows the XML (or stands alone), so Kodi matches the series by it.
    if let Some(tvdb) = tvdb
        && options.on(Opt::SeriesUrl)
    {
        out.push_str(&format!("https://www.thetvdb.com/?tab=series&id={tvdb}\n"));
    }
    if out.is_empty() {
        return Err(missing());
    }
    Ok(Document::standalone("tvshow.nfo", (r.get(0)?, out)))
}

fn episode_cast(consumer: Consumer, actors: Option<String>) -> Result<String> {
    let (field, separator, limit) = match consumer {
        WdtvTv => ("actor", " / ", usize::MAX),
        RoksboxTv => ("actors", " , ", 3),
        _ => return Ok(String::new()),
    };
    let cast: Vec<(String, String)> =
        serde_json::from_str(actors.as_deref().unwrap_or("[]")).map_err(|_| invalid())?;
    let mut out = format!("<{field}>");
    for (index, (name, character)) in cast.into_iter().take(limit).enumerate() {
        if index != 0 {
            out.push_str(separator);
        }
        out.push_str(&xml(&name)?);
        out.push_str(" - ");
        out.push_str(&xml(&character)?);
    }
    out.push_str(&format!("</{field}>"));
    Ok(out)
}

fn roksbox_rating(value: Option<String>) -> String {
    value
        .map(|s| s.to_ascii_uppercase())
        .filter(|s| {
            matches!(
                s.as_str(),
                "G" | "NC-17"
                    | "PG"
                    | "PG-13"
                    | "R"
                    | "UR"
                    | "UNRATED"
                    | "NR"
                    | "TV-Y"
                    | "TV-Y7"
                    | "TV-Y7-FV"
                    | "TV-G"
                    | "TV-PG"
                    | "TV-14"
                    | "TV-MA"
            )
        })
        .unwrap_or_else(|| "UNRATED".into())
}

pub(super) async fn episode(
    c: &Connection,
    consumer: Consumer,
    id: i64,
    episode_id: i64,
    options: ConsumerOptions,
) -> Result<Document> {
    if episode_id <= 0 {
        return Err(invalid());
    }
    let sql=format!("SELECT s.path,s.title,s.genres_json,f.path,f.id,
            (SELECT count(*) FROM episodes other WHERE other.episode_file_id=f.id),s.actors_json,s.certification,(SELECT media_info_json FROM file_metadata WHERE episode_file_id=f.id)
        FROM series s JOIN episodes e ON e.series_id=s.id JOIN episode_files f ON f.id=e.episode_file_id AND f.series_id=s.id
        WHERE s.id=? AND e.id=? AND length(CAST(f.path AS BLOB))<=4096 AND length(CAST(s.path AS BLOB))<=4096
        AND length(CAST(s.title AS BLOB))<=4096 AND {}",crate::media_files::active_file_sql("tv"));
    let file = c
        .query(&sql, params![id, episode_id])
        .await?
        .next()
        .await?
        .ok_or_else(missing)?;
    let series = xml(&file.get::<String>(1)?)?;
    let count: i64 = file.get(5)?;
    if !(1..=render::MAX_EPISODES).contains(&count) {
        return Err(invalid());
    }
    let mut rows=c.query("SELECT e.title,e.season,e.number,e.air_date,e.overview,e.tvdb_id,
            coalesce(e.runtime,s.runtime),i.url,e.aired_before_season_number,e.aired_before_episode_number,e.aired_after_season_number,e.credits_json
        FROM episodes e JOIN series s ON s.id=e.series_id LEFT JOIN episode_stills i ON i.episode_id=e.id
        WHERE e.series_id=? AND e.episode_file_id=? AND length(CAST(e.title AS BLOB))<=4096
        AND length(CAST(coalesce(e.overview,'') AS BLOB))<=65536 AND length(CAST(coalesce(e.air_date,'') AS BLOB))<=64
        ORDER BY e.season,e.number,e.id LIMIT ?",params![id,file.get::<i64>(4)?,count]).await?;
    // One XML fragment per occupant. Reject a filtered or oversized row instead of writing a partial file.
    let mut content = String::new();
    let ext = if matches!(consumer, KodiTv) {
        "nfo"
    } else {
        "xml"
    };
    let genre = if matches!(consumer, KodiTv) {
        String::new()
    } else {
        genres(file.get(2)?, false)?
    };
    let details = if matches!(consumer, KodiTv) {
        streams(file.get(8)?)?
    } else {
        String::new()
    };
    let cast = episode_cast(consumer, file.get(6)?)?;
    let mpaa = if matches!(consumer, RoksboxTv) {
        roksbox_rating(file.get(7)?)
    } else {
        String::new()
    };
    for _ in 0..count {
        let r = rows.next().await?.ok_or_else(invalid)?;
        let title = xml(&r.get::<String>(0)?)?;
        let season: i64 = r.get(1)?;
        let episode: i64 = r.get(2)?;
        let date: Option<String> = r.get(3)?;
        let summary: Option<String> = r.get(4)?;
        let fragment = match consumer {
            KodiTv => {
                let aired = optional("aired", date)?;
                let plot = optional("plot", summary)?;
                let unique = identifier("tvdb", r.get(5)?);
                let mut display = number("displayseason", r.get(8)?);
                display.push_str(&number("displayepisode", r.get(9)?));
                display.push_str(&number("displayafterseason", r.get(10)?));
                if let Some(raw) = r.get::<Option<String>>(11)? {
                    let credits: serde_json::Value =
                        serde_json::from_str(&raw).map_err(|_| invalid())?;
                    for field in ["director", "credits"] {
                        display.push_str(&list(field, &credits[field])?);
                    }
                }
                let thumb = if options.on(Opt::EpisodeImageThumb) {
                    // Even an admitted artwork URL may contain private query parameters.
                    let url = r
                        .get::<Option<String>>(7)?
                        .as_deref()
                        .and_then(crate::artwork::admit)
                        .filter(|u| u.query().is_none())
                        .map(|u| u.to_string());
                    optional("thumb", url)?
                } else {
                    String::new()
                };
                format!(
                    "<episodedetails><title>{title}</title><season>{season}</season><episode>{episode}</episode>{display}{aired}{plot}{unique}{thumb}<watched>false</watched>{details}</episodedetails>\n"
                )
            }
            WdtvTv => {
                let aired = optional("firstaired", date)?;
                let overview = optional("overview", summary)?;
                format!(
                    "<details><id>{id}</id><title>{series} - {season}x{episode:02} - {title}</title><series_name>{series}</series_name><episode_name>{title}</episode_name><season_number>{season:02}</season_number><episode_number>{episode:02}</episode_number>{aired}{genre}{cast}{overview}</details>\n"
                )
            }
            RoksboxTv => {
                let aired = optional("year", date)?;
                let plot = optional("description", summary)?;
                let duration = number("length", r.get(6)?);
                format!(
                    "<video><title>{series} - {season}x{episode} - {title}</title>{aired}{genre}{cast}<mpaa>{mpaa}</mpaa>{plot}{duration}</video>\n"
                )
            }
            _ => return Err(invalid()),
        };
        if content.len() + fragment.len() > render::MAX_BYTES {
            return Err(invalid());
        }
        content.push_str(&fragment);
    }
    Document::companion(file.get(0)?, file.get(3)?, ext, content)
}

fn localized(language: i32, entries: impl Iterator<Item = (String, String)>) -> Option<String> {
    entries
        .filter(|(code, _)| {
            crate::languages::iso_language_id(crate::api::MediaDomain::Movies, code)
                == Some(language)
        })
        .min_by_key(|(code, _)| code.len())
        .map(|(_, text)| text)
}

fn labels(json: Option<String>) -> Result<std::collections::BTreeMap<String, String>> {
    match json {
        Some(json) => serde_json::from_str(&json).map_err(|_| invalid()),
        None => Ok(Default::default()),
    }
}

pub(super) async fn film(
    c: &Connection,
    consumer: Consumer,
    target: &ConsumerTarget,
    options: ConsumerOptions,
) -> Result<Document> {
    let id = target.library_id;
    let r=c.query("SELECT m.path,d.title,d.tmdb_id,d.year,d.imdb_id,d.runtime,d.genres_json,f.path,d.studio,d.certification,
         (SELECT CASE WHEN count(*)=1 THEN min(k.title) END FROM movie_collection_members l JOIN movie_collections k ON k.id=l.collection_id WHERE l.metadata_id=d.id AND length(CAST(k.title AS BLOB))<=4096),d.overview, d.translations_json, d.localized_plots_json, d.regional_certifications_json, d.original_title,d.original_language,d.ratings_json,d.status,substr(coalesce(d.in_cinemas,d.digital_release,d.physical_release),1,10),
         (SELECT media_info_json FROM file_metadata WHERE movie_file_id=f.id),
         (SELECT CASE WHEN count(*)=1 THEN min(k.tmdb_id) END FROM movie_collection_members l JOIN movie_collections k ON k.id=l.collection_id WHERE l.metadata_id=d.id),
        (SELECT CASE WHEN count(*)=1 THEN min(k.overview) END FROM movie_collection_members l JOIN movie_collections k ON k.id=l.collection_id WHERE l.metadata_id=d.id),
        d.youtube_trailer_id,d.kodi_json
        FROM movies m JOIN movie_metadata d ON d.id=m.metadata_id LEFT JOIN movie_files f ON f.movie_id=m.id WHERE m.id=?
        AND length(CAST(m.path AS BLOB))<=4096 AND length(CAST(coalesce(f.path,'') AS BLOB))<=4096
        AND length(CAST(d.title AS BLOB))<=4096 AND length(CAST(coalesce(d.imdb_id,'') AS BLOB))<=128",[id]).await?.next().await?.ok_or_else(missing)?;
    let mut title: String = r.get(1)?;
    let mut overview: Option<String> = r.get(11)?;
    if let Some(language) = options
        .movie_metadata_language
        .filter(|_| matches!(consumer, KodiMovie))
    {
        let selected = if language == -2 {
            r.get::<Option<i32>>(16)?
        } else {
            Some(language)
        };
        if let Some(language) = selected {
            if let Some(data) = r.get::<Option<String>>(12)? {
                let translations =
                    crate::metadata::description::parse_translations(&data).ok_or_else(invalid)?;
                if let Some(text) = localized(
                    language,
                    translations.into_iter().map(|t| (t.language, t.title)),
                ) {
                    title = text;
                }
            }
            overview = localized(language, labels(r.get(13)?)?.into_iter()).or(overview);
        }
        if language == -2
            && let Some(original) = r.get::<Option<String>>(15)?
        {
            title = original;
        }
    }
    let title = xml(&title)?;
    let certification = match options.certification_country() {
        Some(country) => labels(r.get(14)?)?.remove(country),
        None => r.get(9)?,
    };
    let mpaa = optional("mpaa", certification)?;
    let genre = genres(r.get(6)?, matches!(consumer, KodiMovie))?;
    let (ext, out) = match consumer {
        KodiMovie => {
            let tmdb: Option<i64> = r.get(2)?;
            let imdb: Option<String> = r.get(4)?;
            let mut out = String::new();
            if options.on(Opt::MovieMetadata) {
                out.push_str(&format!("<movie><title>{title}</title>{genre}"));
                out.push_str(&number("id", tmdb));
                out.push_str(&identifier("tmdb", tmdb));
                if let Some(imdb) = &imdb {
                    out.push_str(&format!(
                        "<uniqueid type=\"imdb\">{}</uniqueid>",
                        xml(imdb)?
                    ));
                }
                out.push_str(&number("year", r.get(3)?));
                out.push_str(&number("runtime", r.get(5)?));
                out.push_str(&optional("outline", overview.clone())?);
                out.push_str(&optional("plot", overview)?);
                if let Some(trailer) = r.get::<Option<String>>(23)?.filter(|id| {
                    !id.is_empty()
                        && id
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
                }) {
                    out.push_str(&format!(
                        "<trailer>https://www.youtube.com/watch?v={trailer}</trailer>"
                    ));
                }
                if let Some(raw) = r.get::<Option<String>>(24)? {
                    let facts: serde_json::Value =
                        serde_json::from_str(&raw).map_err(|_| invalid())?;
                    out.push_str(&optional(
                        "tagline",
                        facts["tagline"].as_str().map(str::to_owned),
                    )?);
                    out.push_str(&number("top250", facts["top250"].as_i64()));
                    out.push_str(&list("country", &facts["countries"])?);
                }
                out.push_str(&optional("studio", r.get(8)?)?);
                out.push_str(&mpaa);
                out.push_str(&optional("originaltitle", r.get(15)?)?);
                out.push_str(&optional("sorttitle", r.get(1)?)?);
                out.push_str(&optional("status", r.get(18)?)?);
                out.push_str(&optional("premiered", r.get(19)?)?);
                out.push_str("<watched>false</watched><playcount>0</playcount><lastplayed/>");
                out.push_str(&streams(r.get(20)?)?);
                movie_details(c, id, &mut out).await?;
                if let Some(raw) = r.get::<Option<String>>(17)? {
                    let ratings =
                        crate::metadata::description::parse_ratings(&raw).ok_or_else(invalid)?;
                    if !ratings.is_empty() {
                        for (kind, tag) in [("critic", "criticrating"), ("user", "userrating")] {
                            if let Some(rating) = ratings
                                .iter()
                                .find(|r| r.rating_type.as_deref() == Some(kind))
                            {
                                out.push_str(&format!("<{tag}>{}</{tag}>", rating.value));
                            }
                        }
                        out.push_str("<ratings>");
                        for (i, rating) in ratings.into_iter().enumerate() {
                            let name = xml(&rating.source)?.replace('"', "&quot;");
                            let max = if rating.value > 10.0
                                || matches!(name.as_str(), "rotten_tomatoes" | "metacritic")
                            {
                                100
                            } else {
                                10
                            };
                            out.push_str(&format!(r#"<rating name="{name}" max="{max}" default="{}"><value>{}</value><votes>{}</votes></rating>"#,i==0,rating.value,rating.votes));
                        }
                        out.push_str("</ratings>");
                    }
                }
                if let Some(set) = r.get::<Option<String>>(10)?
                    && options.on(Opt::CollectionName)
                {
                    out.push_str(&format!(
                        "<set><name>{}</name>{}{}</set>",
                        xml(&set)?,
                        number("tmdbid", r.get(21)?),
                        optional("overview", r.get(22)?)?
                    ));
                }
                out.push_str("</movie>\n");
            }
            // Radarr's URL lines follow the XML (or stand alone): TMDb, then IMDb.
            if options.on(Opt::MovieUrl) {
                if let Some(tmdb) = tmdb {
                    out.push_str(&format!("https://www.themoviedb.org/movie/{tmdb}\n"));
                }
                if let Some(imdb) = imdb
                    .filter(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric()))
                {
                    out.push_str(&format!("https://www.imdb.com/title/{imdb}\n"));
                }
            }
            if out.is_empty() {
                return Err(missing());
            }
            if !target.use_movie_filename.unwrap_or(false) {
                return Ok(Document::standalone("movie.nfo", (r.get(0)?, out)));
            }
            ("nfo", out)
        }
        WdtvMovie => {
            let overview = optional("overview", overview)?;
            (
                "xml",
                format!(
                    "<details><id>{id}</id><title>{title}</title>{genre}{mpaa}{overview}</details>\n"
                ),
            )
        }
        RoksboxMovie => {
            let year = number("year", r.get(3)?);
            let description = optional("description", r.get(11)?)?;
            let duration = number("length", r.get(5)?);
            (
                "xml",
                format!(
                    "<video><title>{title}</title>{year}{genre}{mpaa}{description}{duration}</video>\n"
                ),
            )
        }
        _ => return Err(invalid()),
    };
    Document::companion(
        r.get(0)?,
        r.get::<Option<String>>(7)?.ok_or_else(missing)?,
        ext,
        out,
    )
}
