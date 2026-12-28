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
pub(super) async fn show(c: &Connection, id: i64, options: ConsumerOptions) -> Result<Document> {
    let r = c
        .query(
            "SELECT path,title,tvdb_id,genres_json,status,year,overview,first_aired,network,certification,imdb_id,rating,tmdb_id FROM series WHERE id=?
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

pub(super) async fn episode(
    c: &Connection,
    consumer: Consumer,
    id: i64,
    episode_id: i64,
) -> Result<Document> {
    if episode_id <= 0 {
        return Err(invalid());
    }
    let sql=format!("SELECT s.path,s.title,e.title,e.season,e.number,e.air_date,e.overview,e.tvdb_id,
            coalesce(e.runtime,s.runtime),s.genres_json,f.path,
            (SELECT count(*) FROM episodes other WHERE other.episode_file_id=f.id)
        FROM series s JOIN episodes e ON e.series_id=s.id JOIN episode_files f ON f.id=e.episode_file_id AND f.series_id=s.id
        WHERE s.id=? AND e.id=? AND length(CAST(f.path AS BLOB))<=4096 AND length(CAST(s.path AS BLOB))<=4096
        AND length(CAST(s.title AS BLOB))<=4096 AND length(CAST(e.title AS BLOB))<=4096
        AND length(CAST(coalesce(e.overview,'') AS BLOB))<=65536 AND length(CAST(coalesce(e.air_date,'') AS BLOB))<=64
        AND {}",crate::media_files::active_file_sql("tv"));
    let r = c
        .query(&sql, params![id, episode_id])
        .await?
        .next()
        .await?
        .ok_or_else(missing)?;
    // One document per episode file: a file shared by several episodes needs a multi-episode
    // document this format does not write yet.
    if r.get::<i64>(11)? != 1 {
        return Err(Error(StatusCode::CONFLICT, "metadata_shared_episode_file"));
    }
    let series = xml(&r.get::<String>(1)?)?;
    let title = xml(&r.get::<String>(2)?)?;
    let season: i64 = r.get(3)?;
    let episode: i64 = r.get(4)?;
    let date: Option<String> = r.get(5)?;
    let summary: Option<String> = r.get(6)?;
    let (ext, content) = match consumer {
        KodiTv => {
            let aired = optional("aired", date)?;
            let plot = optional("plot", summary)?;
            let unique = identifier("tvdb", r.get(7)?);
            (
                "nfo",
                format!(
                    "<episodedetails><title>{title}</title><season>{season}</season><episode>{episode}</episode>{aired}{plot}{unique}</episodedetails>\n"
                ),
            )
        }
        WdtvTv => {
            let aired = optional("firstaired", date)?;
            let overview = optional("overview", summary)?;
            let genre = genres(r.get(9)?, false)?;
            (
                "xml",
                format!(
                    "<details><id>{id}</id><title>{series} - {season}x{episode:02} - {title}</title><series_name>{series}</series_name><episode_name>{title}</episode_name><season_number>{season:02}</season_number><episode_number>{episode:02}</episode_number>{aired}{genre}{overview}</details>\n"
                ),
            )
        }
        RoksboxTv => {
            let aired = optional("year", date)?;
            let plot = optional("description", summary)?;
            let duration = number("length", r.get(8)?);
            let genre = genres(r.get(9)?, false)?;
            (
                "xml",
                format!(
                    "<video><title>{series} - {season}x{episode} - {title}</title>{aired}{genre}{plot}{duration}</video>\n"
                ),
            )
        }
        _ => return Err(invalid()),
    };
    Document::companion(r.get(0)?, r.get(10)?, ext, content)
}

pub(super) async fn film(
    c: &Connection,
    consumer: Consumer,
    target: &ConsumerTarget,
    options: ConsumerOptions,
) -> Result<Document> {
    let id = target.library_id;
    let r=c.query("SELECT m.path,d.title,d.tmdb_id,d.year,d.imdb_id,d.runtime,d.genres_json,f.path,d.studio,d.certification,
         (SELECT CASE WHEN count(*)=1 THEN min(k.title) END FROM movie_collection_members l JOIN movie_collections k ON k.id=l.collection_id WHERE l.metadata_id=d.id AND length(CAST(k.title AS BLOB))<=4096),d.overview
        FROM movies m JOIN movie_metadata d ON d.id=m.metadata_id LEFT JOIN movie_files f ON f.movie_id=m.id WHERE m.id=?
        AND length(CAST(m.path AS BLOB))<=4096 AND length(CAST(coalesce(f.path,'') AS BLOB))<=4096
        AND length(CAST(d.title AS BLOB))<=4096 AND length(CAST(coalesce(d.imdb_id,'') AS BLOB))<=128",[id]).await?.next().await?.ok_or_else(missing)?;
    let title = xml(&r.get::<String>(1)?)?;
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
                out.push_str(&optional("plot", r.get(11)?)?);
                out.push_str(&optional("studio", r.get(8)?)?);
                out.push_str(&optional("mpaa", r.get(9)?)?);
                if let Some(set) = r.get::<Option<String>>(10)?
                    && options.on(Opt::CollectionName)
                {
                    out.push_str(&format!("<set><name>{}</name></set>", xml(&set)?));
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
            let overview = optional("overview", r.get(11)?)?;
            (
                "xml",
                format!(
                    "<details><id>{id}</id><title>{title}</title>{genre}{overview}</details>\n"
                ),
            )
        }
        RoksboxMovie => {
            let year = number("year", r.get(3)?);
            let mpaa = optional("mpaa", r.get(9)?)?;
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
