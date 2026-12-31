//! Event kinds, the outbox row, and the domain-aware message builder.
//!
//! A [`Message`] is built per delivery from the immutable event row plus the live library state,
//! and is the only thing providers see. TV and movie events produce different structured payloads
//! and different script environments (`sonarr_*` / `radarr_*`); there is no shared id field.
use crate::api::MediaDomain;
use libsql::{Connection, params};
use serde_json::{Value, json};

pub mod completion;
pub(crate) mod import;
mod script_env;

pub const INSTANCE_NAME: &str = "hrrdarr";

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, ts_rs::TS)]
#[serde(rename_all = "snake_case")]
#[ts(rename = "NotificationEventKind")]
pub enum EventKind {
    Grab,
    Import,
    ImportComplete,
    Rename,
    Add,
    Delete,
    FileDelete,
    HealthIssue,
    HealthRestored,
    ApplicationUpdate,
    ManualInteraction,
    Test,
}
impl EventKind {
    pub fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "grab" => Self::Grab,
            "import" => Self::Import,
            "import_complete" => Self::ImportComplete,
            "rename" => Self::Rename,
            "add" => Self::Add,
            "delete" => Self::Delete,
            "file_delete" => Self::FileDelete,
            "health_issue" => Self::HealthIssue,
            "health_restored" => Self::HealthRestored,
            "application_update" => Self::ApplicationUpdate,
            "manual_interaction" => Self::ManualInteraction,
            _ => return None,
        })
    }
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Grab => "grab",
            Self::Import => "import",
            Self::ImportComplete => "import_complete",
            Self::Rename => "rename",
            Self::Add => "add",
            Self::Delete => "delete",
            Self::FileDelete => "file_delete",
            Self::HealthIssue => "health_issue",
            Self::HealthRestored => "health_restored",
            Self::ApplicationUpdate => "application_update",
            Self::ManualInteraction => "manual_interaction",
            Self::Test => "test",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    Domain(MediaDomain),
    System,
}
impl Scope {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "tv" => Some(Self::Domain(MediaDomain::Tv)),
            "movies" => Some(Self::Domain(MediaDomain::Movies)),
            "system" => Some(Self::System),
            _ => None,
        }
    }
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Domain(MediaDomain::Tv) => "tv",
            Self::Domain(MediaDomain::Movies) => "movies",
            Self::System => "system",
        }
    }
}

/// One immutable outbox row.
#[derive(Debug, Clone)]
pub struct EventRow {
    pub sequence: i64,
    pub kind: EventKind,
    pub scope: Scope,
    pub subject_id: Option<i64>,
    pub payload: Value,
    pub tag_ids: Option<Vec<i64>>,
}

/// What a provider formats. Never contains credentials.
#[derive(Debug, Clone)]
pub struct Message {
    pub kind: EventKind,
    pub domain: MediaDomain,
    pub title: String,
    pub text: String,
    /// Full structured event (the generic webhook body).
    pub json: Value,
    /// Script environment, already prefixed `sonarr_` / `radarr_`.
    pub env: Vec<(String, String)>,
    /// Library paths this event touched (media-server updaters).
    pub paths: Vec<String>,
    /// Health severity (1 notice, 2 warning, 3 error) for health events.
    pub severity: Option<i64>,
}

#[derive(Debug)]
pub enum BuildError {
    Storage,
}
impl From<libsql::Error> for BuildError {
    fn from(_: libsql::Error) -> Self {
        Self::Storage
    }
}

fn prefix(domain: MediaDomain) -> &'static str {
    match domain {
        MediaDomain::Tv => "sonarr",
        MediaDomain::Movies => "radarr",
    }
}
fn s(payload: &Value, key: &str) -> Option<String> {
    payload.get(key).and_then(Value::as_str).map(str::to_owned)
}
fn i(payload: &Value, key: &str) -> Option<i64> {
    payload.get(key).and_then(Value::as_i64)
}
fn relative(path: &str, root: &str) -> String {
    let root = root.trim_end_matches('/');
    path.strip_prefix(root)
        .map(|rest| rest.trim_start_matches('/').to_owned())
        .filter(|rest| !rest.is_empty())
        .unwrap_or_else(|| path.rsplit('/').next().unwrap_or(path).to_owned())
}
fn folder(path: &str) -> String {
    path.rsplit_once('/')
        .map(|(dir, _)| dir.to_owned())
        .unwrap_or_default()
}
fn pascal_bool(value: bool) -> &'static str {
    if value { "True" } else { "False" }
}

/// Reference webhook enums are camelCase (`warning`, `manual`, `missingFromDisk`).
fn camel(value: &str) -> String {
    let mut chars = value.chars();
    match chars.next() {
        None => String::new(),
        Some(first) => first.to_lowercase().chain(chars).collect(),
    }
}

fn title_slug(title: &str) -> String {
    let mut slug = String::new();
    let mut dash = false;
    for ch in title.chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
            dash = false;
        } else if !dash && !slug.is_empty() {
            slug.push('-');
            dash = true;
        }
    }
    slug.trim_end_matches('-').to_owned()
}

fn language_name(domain: MediaDomain, id: i64) -> Option<&'static str> {
    crate::languages::language_choices(domain)
        .into_iter()
        .find(|(n, _)| i64::from(*n) == id)
        .map(|(_, name)| name)
}

fn language_json(domain: MediaDomain, id: Option<i64>) -> Value {
    id.and_then(|id| language_name(domain, id).map(|name| json!({"id": id, "name": name})))
        .unwrap_or(Value::Null)
}

fn string_list(raw: Option<String>) -> Vec<String> {
    raw.and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default()
}

fn flag_names(domain: MediaDomain, bits: i64) -> Vec<&'static str> {
    // Same public flag bits as the V3 indexer-flag resource. Zero is not a flag.
    const TV: &[(i64, &str)] = &[
        (1, "Freeleech"),
        (2, "Halfleech"),
        (4, "DoubleUpload"),
        (8, "Internal"),
        (16, "Scene"),
        (32, "Freeleech75"),
        (64, "Freeleech25"),
        (128, "Nuked"),
        (256, "Subtitles"),
    ];
    const MOVIE: &[(i64, &str)] = &[
        (1, "G_Freeleech"),
        (2, "G_Halfleech"),
        (4, "G_DoubleUpload"),
        (8, "PTP_Golden"),
        (16, "PTP_Approved"),
        (32, "G_Internal"),
        (128, "G_Scene"),
        (256, "G_Freeleech75"),
        (512, "G_Freeleech25"),
        (2048, "Nuked"),
    ];
    let table = if domain == MediaDomain::Tv { TV } else { MOVIE };
    table
        .iter()
        .filter(|(bit, _)| bits & bit == *bit)
        .map(|(_, name)| *name)
        .collect()
}

fn quality_from_path(path: &str, tv: bool) -> Option<String> {
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
    crate::search::parser::parse(name, tv)
        .ok()
        .and_then(|parsed| parsed.quality_name)
}

/// Listen address from stored host preferences, when it is a concrete host.
/// `0.0.0.0` and an empty bind are not a URL a consumer can open.
async fn application_url(c: &Connection) -> String {
    let Ok(mut rows) = c
        .query(
            "SELECT json_extract(settings,'$.bind'), json_extract(settings,'$.url_base') FROM host_preferences WHERE id=1",
            (),
        )
        .await
    else {
        return String::new();
    };
    let Ok(Some(row)) = rows.next().await else {
        return String::new();
    };
    let bind = row
        .get::<Option<String>>(0)
        .ok()
        .flatten()
        .unwrap_or_default();
    let base = row
        .get::<Option<String>>(1)
        .ok()
        .flatten()
        .unwrap_or_default();
    let Some((host, port)) = bind.rsplit_once(':') else {
        return String::new();
    };
    if host.is_empty()
        || host == "0.0.0.0"
        || host == "::"
        || host == "[::]"
        || !port.bytes().all(|b| b.is_ascii_digit())
    {
        return String::new();
    }
    format!("http://{bind}{base}")
}

fn stamp_url(json: &mut Value, env: &mut [(String, String)], url: &str) {
    json["applicationUrl"] = json!(url);
    if let Some((_, slot)) = env
        .iter_mut()
        .find(|(key, _)| key.ends_with("_applicationurl"))
    {
        *slot = url.to_owned();
    }
}

async fn cover_images(
    c: &Connection,
    domain: &str,
    owner: Option<i64>,
) -> Result<Vec<Value>, BuildError> {
    let Some(owner) = owner else {
        return Ok(Vec::new());
    };
    let mut rows = c
        .query(
            "SELECT cover_type, remote_url FROM artwork_sources WHERE domain=? AND owner_id=? ORDER BY cover_type",
            params![domain, owner],
        )
        .await?;
    let mut images = Vec::new();
    while let Some(row) = rows.next().await? {
        let cover: String = row.get(0)?;
        let url: String = row.get(1)?;
        // ponytail: no local cover proxy; url and remoteUrl are the stored remote URL.
        images.push(json!({"coverType": cover, "url": url, "remoteUrl": url}));
    }
    Ok(images)
}

fn empty_formats() -> Value {
    json!({"customFormats": [], "customFormatScore": 0})
}

struct Series {
    id: i64,
    series_type: String,
    title: String,
    year: Option<i64>,
    tvdb_id: Option<i64>,
    tvmaze_id: Option<i64>,
    path: String,
    tags: Vec<String>,
    genres: Vec<String>,
    original_language: Option<i64>,
    imdb_id: Option<String>,
    tmdb_id: Option<i64>,
    original_country: Option<String>,
    images: Vec<Value>,
}
struct Movie {
    id: i64,
    title: String,
    year: Option<i64>,
    tmdb_id: Option<i64>,
    imdb_id: Option<String>,
    path: String,
    tags: Vec<String>,
    overview: Option<String>,
    genres: Vec<String>,
    original_language: Option<i64>,
    release_date: Option<String>,
    in_cinemas: Option<String>,
    physical_release: Option<String>,
    images: Vec<Value>,
}
struct Episode {
    id: i64,
    season: i64,
    number: i64,
    title: String,
    air_date: Option<String>,
    air_date_utc: Option<String>,
    overview: Option<String>,
    absolute: Option<i64>,
    finale: Option<String>,
}

async fn snapshot_tags(
    c: &Connection,
    domain: MediaDomain,
    ids: &[i64],
) -> Result<Vec<String>, BuildError> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let encoded = serde_json::to_string(ids).map_err(|_| BuildError::Storage)?;
    let media = match domain {
        MediaDomain::Tv => "tv",
        MediaDomain::Movies => "movies",
    };
    let mut rows = c
        .query(
            "SELECT t.label FROM tags t JOIN json_each(?) j ON j.value=t.id WHERE t.media_type=? ORDER BY t.label",
            params![encoded, media],
        )
        .await?;
    let mut labels = Vec::new();
    while let Some(r) = rows.next().await? {
        labels.push(r.get(0)?);
    }
    Ok(labels)
}

async fn series(c: &Connection, id: i64, snapshot: &Value) -> Result<Series, BuildError> {
    let mut rows = c
        .query(
            "SELECT title,year,tvdb_id,path,genres_json,original_language,imdb_id,tmdb_id,original_country,(SELECT series_type FROM library_settings WHERE series_id=series.id),tvmaze_id FROM series WHERE id=?",
            [id],
        )
        .await?;
    let (
        title,
        year,
        tvdb_id,
        path,
        genres,
        original_language,
        imdb_id,
        tmdb_id,
        original_country,
        series_type,
        tvmaze_id,
    ) = if let Some(r) = rows.next().await? {
        (
            r.get(0)?,
            r.get(1)?,
            r.get(2)?,
            r.get(3)?,
            string_list(r.get(4)?),
            r.get(5)?,
            r.get(6)?,
            r.get(7)?,
            r.get(8)?,
            r.get::<Option<String>>(9)?.unwrap_or_default(),
            r.get(10)?,
        )
    } else {
        (
            s(snapshot, "title").unwrap_or_else(|| "Unknown series".into()),
            i(snapshot, "year"),
            i(snapshot, "tvdb_id"),
            s(snapshot, "path").unwrap_or_default(),
            Vec::new(),
            None,
            None,
            None,
            None,
            String::new(),
            None,
        )
    };
    let mut tags = Vec::new();
    let mut rows = c
        .query(
            "SELECT t.label FROM series_tags st JOIN tags t ON t.id=st.tag_id WHERE st.series_id=? ORDER BY t.label",
            [id],
        )
        .await?;
    while let Some(r) = rows.next().await? {
        tags.push(r.get(0)?);
    }
    Ok(Series {
        id,
        title,
        series_type,
        year,
        tvdb_id,
        tvmaze_id,
        path,
        tags,
        genres,
        original_language,
        imdb_id,
        tmdb_id,
        original_country,
        images: cover_images(c, "series", tvdb_id).await?,
    })
}
/// A removed owner, from the trigger's snapshot only: its row is gone, and its id may already
/// name another owner (ids are reused), so the live row is never consulted. Tags come from the
/// event's tag snapshot.
async fn deleted_series(
    c: &Connection,
    id: i64,
    snapshot: &Value,
    tag_ids: Option<&[i64]>,
) -> Result<Series, BuildError> {
    Ok(Series {
        id,
        title: s(snapshot, "title").unwrap_or_else(|| "Unknown series".into()),
        series_type: String::new(),
        year: i(snapshot, "year"),
        tvdb_id: i(snapshot, "tvdb_id"),
        tvmaze_id: i(snapshot, "tvmaze_id"),
        path: s(snapshot, "path").unwrap_or_default(),
        tags: match tag_ids {
            Some(ids) => snapshot_tags(c, MediaDomain::Tv, ids).await?,
            None => Vec::new(),
        },
        genres: Vec::new(),
        original_language: None,
        imdb_id: None,
        tmdb_id: None,
        original_country: None,
        images: cover_images(c, "series", i(snapshot, "tvdb_id")).await?,
    })
}
/// See [`deleted_series`].
async fn deleted_movie(
    c: &Connection,
    id: i64,
    snapshot: &Value,
    tag_ids: Option<&[i64]>,
) -> Result<Movie, BuildError> {
    Ok(Movie {
        id,
        title: s(snapshot, "title").unwrap_or_else(|| "Unknown movie".into()),
        year: i(snapshot, "year"),
        tmdb_id: i(snapshot, "tmdb_id"),
        imdb_id: s(snapshot, "imdb_id"),
        path: s(snapshot, "path").unwrap_or_default(),
        tags: match tag_ids {
            Some(ids) => snapshot_tags(c, MediaDomain::Movies, ids).await?,
            None => Vec::new(),
        },
        overview: None,
        genres: Vec::new(),
        original_language: None,
        release_date: None,
        in_cinemas: s(snapshot, "in_cinemas"),
        physical_release: s(snapshot, "physical_release"),
        images: cover_images(c, "movie", i(snapshot, "tmdb_id")).await?,
    })
}
async fn movie(c: &Connection, id: i64, snapshot: &Value) -> Result<Movie, BuildError> {
    let mut rows = c
        .query(
            "SELECT d.title,d.year,d.tmdb_id,d.imdb_id,m.path,d.overview,d.genres_json,d.original_language,substr(coalesce(d.physical_release,d.digital_release,d.in_cinemas),1,10),d.in_cinemas,d.physical_release FROM movies m JOIN movie_metadata d ON d.id=m.metadata_id WHERE m.id=?",
            [id],
        )
        .await?;
    let (
        title,
        year,
        tmdb_id,
        imdb_id,
        path,
        overview,
        genres,
        original_language,
        release_date,
        in_cinemas,
        physical_release,
    ) = if let Some(r) = rows.next().await? {
        (
            r.get(0)?,
            r.get(1)?,
            r.get(2)?,
            r.get(3)?,
            r.get(4)?,
            r.get(5)?,
            string_list(r.get(6)?),
            r.get(7)?,
            r.get(8)?,
            r.get(9)?,
            r.get(10)?,
        )
    } else {
        (
            s(snapshot, "title").unwrap_or_else(|| "Unknown movie".into()),
            i(snapshot, "year"),
            i(snapshot, "tmdb_id"),
            s(snapshot, "imdb_id"),
            s(snapshot, "path").unwrap_or_default(),
            None,
            Vec::new(),
            None,
            None,
            s(snapshot, "in_cinemas"),
            s(snapshot, "physical_release"),
        )
    };
    let mut tags = Vec::new();
    let mut rows = c
        .query(
            "SELECT t.label FROM movie_tags mt JOIN tags t ON t.id=mt.tag_id WHERE mt.movie_id=? ORDER BY t.label",
            [id],
        )
        .await?;
    while let Some(r) = rows.next().await? {
        tags.push(r.get(0)?);
    }
    Ok(Movie {
        id,
        title,
        year,
        tmdb_id,
        imdb_id,
        path,
        tags,
        overview,
        genres,
        original_language,
        release_date,
        in_cinemas,
        physical_release,
        images: cover_images(c, "movie", tmdb_id).await?,
    })
}
async fn episodes(
    c: &Connection,
    sql: &str,
    key: impl libsql::params::IntoParams,
) -> Result<Vec<Episode>, BuildError> {
    let mut out = Vec::new();
    let mut rows = c.query(sql, key).await?;
    while let Some(r) = rows.next().await? {
        out.push(Episode {
            id: r.get(0)?,
            season: r.get(1)?,
            number: r.get(2)?,
            title: r.get(3)?,
            air_date: r.get(4)?,
            air_date_utc: r.get(5)?,
            overview: r.get(6)?,
            absolute: r.get(7)?,
            finale: r.get(8)?,
        });
    }
    Ok(out)
}
async fn provider_name(c: &Connection, id: Option<String>) -> Result<Option<String>, BuildError> {
    let Some(id) = id else { return Ok(None) };
    let mut rows = c
        .query("SELECT name FROM providers WHERE id=?", [id])
        .await?;
    Ok(match rows.next().await? {
        Some(r) => Some(r.get(0)?),
        None => None,
    })
}

/// The episodes a deleted episode file served, from the file-delete event's compact snapshot
/// (`[id, season, number]`, 0171), each with its current title, air date and `hasFile`: whether a
/// file serves it when the delivery is built, so an episode a rescan rebound to a replacement
/// record in the deleting transaction counts as kept. An episode gone since keeps its numbers and
/// has no title or file. None when the event has no usable snapshot (recorded before 0171, or a
/// file with more episodes than the snapshot keeps).
async fn file_episodes(c: &Connection, payload: &Value) -> Result<Option<Vec<Value>>, BuildError> {
    let Some(snapshot) = payload.get("episodes").and_then(Value::as_array) else {
        return Ok(None);
    };
    if snapshot
        .iter()
        .any(|e| !(e[0].is_i64() && e[1].is_i64() && e[2].is_i64()))
    {
        return Ok(None);
    }
    // One query for the whole list, in snapshot order (season and episode order, 0171).
    let mut rows = c
        .query(
            "SELECT json_extract(j.value,'$[0]'),json_extract(j.value,'$[1]'),json_extract(j.value,'$[2]'),\
             e.title,e.air_date,e.episode_file_id IS NOT NULL,e.air_date_utc,CASE WHEN length(CAST(e.overview AS BLOB))<=4096 THEN e.overview END \
             FROM json_each(?1) j LEFT JOIN episodes e ON e.id=json_extract(j.value,'$[0]') ORDER BY j.key",
            [Value::Array(snapshot.clone()).to_string()],
        )
        .await?;
    let mut out = Vec::with_capacity(snapshot.len());
    while let Some(r) = rows.next().await? {
        let title = r.get::<Option<String>>(3)?.unwrap_or_default();
        let has_file = r.get::<Option<i64>>(5)? == Some(1);
        let mut episode = json!({"id":r.get::<i64>(0)?,"seasonNumber":r.get::<i64>(1)?,"episodeNumber":r.get::<i64>(2)?,
            "title":title,"airDate":r.get::<Option<String>>(4)?,"hasFile":has_file});
        if let Some(utc) = r.get::<Option<String>>(6)? {
            episode["airDateUtc"] = json!(utc);
        }
        if let Some(overview) = r.get::<Option<String>>(7)? {
            episode["overview"] = json!(overview);
        }
        out.push(episode);
    }
    Ok(Some(out))
}
fn series_json(v: &Series, with_path: bool) -> Value {
    let mut value = json!({
        "id": v.id,
        "title": v.title,
        "titleSlug": title_slug(&v.title),
        "year": v.year,
        "tvdbId": v.tvdb_id,
        "tvMazeId": Value::Null,
        "tmdbId": v.tmdb_id,
        "imdbId": v.imdb_id,
        "genres": v.genres,
        "images": v.images,
        "tags": v.tags,
        "originalLanguage": language_json(MediaDomain::Tv, v.original_language),
        "originalCountry": v.original_country
    });
    if with_path {
        value["path"] = json!(v.path);
    }
    value
}
fn movie_json(v: &Movie, with_path: bool) -> Value {
    let mut value = json!({
        "id": v.id,
        "title": v.title,
        "year": v.year,
        "releaseDate": v.release_date,
        "tmdbId": v.tmdb_id,
        "imdbId": v.imdb_id,
        "overview": v.overview,
        "genres": v.genres,
        "images": v.images,
        "tags": v.tags,
        "originalLanguage": language_json(MediaDomain::Movies, v.original_language)
    });
    if with_path {
        value["folderPath"] = json!(v.path);
        value["filePath"] = Value::Null;
    }
    value
}
fn remote_movie(v: &Movie) -> Value {
    json!({"tmdbId": v.tmdb_id, "imdbId": v.imdb_id, "title": v.title, "year": v.year})
}
fn episodes_json(list: &[Episode]) -> Value {
    Value::Array(
        list.iter()
            .map(|e| {
                let mut episode=json!({"id":e.id,"seasonNumber":e.season,"episodeNumber":e.number,"title":e.title,"airDate":e.air_date});
                if let Some(utc)=&e.air_date_utc { episode["airDateUtc"]=json!(utc); }
                if let Some(overview)=&e.overview {episode["overview"]=json!(overview);}
                episode
            })
            .collect(),
    )
}
fn episode_label(title: &str, list: &[Value], series_type: &str) -> String {
    use std::fmt::Write;
    let Some(first) = list.first() else {
        return title.to_owned();
    };
    let mut text = format!("{title} - ");
    if series_type == "daily"
        && let Some(date) = first["airDate"].as_str().filter(|s| !s.is_empty())
    {
        text.push_str(date);
    } else {
        let mut season = None;
        for episode in list {
            let next = episode["seasonNumber"].as_i64();
            if season != next {
                if season.is_some() {
                    text.push_str(", ");
                }
                write!(text, "{}", episode["seasonNumber"]).unwrap();
                season = next;
            }
            write!(
                text,
                "x{:02}",
                episode["episodeNumber"].as_i64().unwrap_or_default()
            )
            .unwrap();
        }
    }
    for (index, episode) in list.iter().enumerate() {
        text.push_str(if index == 0 { " - " } else { " + " });
        text.push_str(episode["title"].as_str().unwrap_or_default());
    }
    text
}

fn append_quality(text: &mut String, quality: Option<&str>, version: i64, anime: bool) {
    if let Some(name) = quality.filter(|s| !s.is_empty()) {
        text.push_str(" [");
        text.push_str(name);
        if version > 1 {
            if anime {
                text.push_str(&format!(" v{version}"));
            } else {
                text.push_str(" Proper");
            }
        }
        text.push(']');
    }
}

fn removal_text(title: &str, kind: &str, deleted: bool) -> String {
    if deleted {
        format!("{title} - {kind} removed and all files were deleted")
    } else {
        format!("{title} - {kind} removed, files were not deleted")
    }
}
fn language_code(domain: MediaDomain, id: Option<i64>) -> &'static str {
    match id
        .and_then(|id| language_name(domain, id))
        .unwrap_or_default()
    {
        "English" => "eng",
        "French" => "fra",
        "Spanish" => "spa",
        "German" => "deu",
        "Italian" => "ita",
        "Danish" => "dan",
        "Dutch" => "nld",
        "Japanese" => "jpn",
        "Icelandic" => "isl",
        "Chinese" => "zho",
        "Russian" => "rus",
        "Polish" => "pol",
        "Vietnamese" => "vie",
        "Swedish" => "swe",
        "Norwegian" => "nor",
        "Finnish" => "fin",
        "Turkish" => "tur",
        "Portuguese" => "por",
        "Greek" => "ell",
        "Korean" => "kor",
        "Hungarian" => "hun",
        "Hebrew" => "heb",
        "Lithuanian" => "lit",
        "Czech" => "ces",
        "Arabic" => "ara",
        "Hindi" => "hin",
        "Bulgarian" => "bul",
        "Malayalam" => "mal",
        "Ukrainian" => "ukr",
        "Slovak" => "slk",
        "Thai" => "tha",
        "Romanian" => "ron",
        "Latvian" => "lav",
        "Persian" => "fas",
        "Catalan" => "cat",
        "Croatian" => "hrv",
        "Serbian" => "srp",
        "Bosnian" => "bos",
        "Estonian" => "est",
        "Tamil" => "tam",
        "Indonesian" => "ind",
        "Macedonian" => "mkd",
        "Slovenian" => "slv",
        "Azerbaijani" => "aze",
        "Uzbek" => "uzb",
        "Malay" => "msa",
        "Urdu" => "urd",
        "Romansh" => "roh",
        "Georgian" => "kat",
        "Irish" => "gle",
        "Bengali" => "ben",
        "Telugu" => "tel",
        "Kannada" => "kan",
        "Albanian" => "sqi",
        "Afrikaans" => "afr",
        "Marathi" => "mar",
        "Tagalog" => "tgl",
        "Mongolian" => "mon",
        "Portuguese (Brazil)" => "por",
        "Spanish (Latino)" => "spa",
        "Flemish" => "nld",
        _ => "",
    }
}

fn base_env(domain: MediaDomain, event_type: &str) -> Vec<(String, String)> {
    let p = prefix(domain);
    vec![
        (format!("{p}_eventtype"), event_type.into()),
        (format!("{p}_instancename"), INSTANCE_NAME.into()),
        (format!("{p}_applicationurl"), String::new()),
    ]
}
fn tv_env(env: &mut Vec<(String, String)>, v: &Series) {
    env.push(("sonarr_series_id".into(), v.id.to_string()));
    env.push(("sonarr_series_title".into(), v.title.clone()));
    env.push((
        "sonarr_series_tvdbid".into(),
        v.tvdb_id.map(|n| n.to_string()).unwrap_or_default(),
    ));
    env.push((
        "sonarr_series_year".into(),
        v.year.map(|n| n.to_string()).unwrap_or_default(),
    ));
    for (key, value) in [
        ("titleslug", title_slug(&v.title)),
        ("tvmazeid", v.tvmaze_id.unwrap_or_default().to_string()),
        (
            "tmdbid",
            v.tmdb_id.map(|id| id.to_string()).unwrap_or_default(),
        ),
        ("imdbid", v.imdb_id.clone().unwrap_or_default()),
        ("type", v.series_type.clone()),
        ("genres", v.genres.join("|")),
        (
            "originalcountry",
            v.original_country.clone().unwrap_or_default(),
        ),
        (
            "originallanguage",
            language_code(MediaDomain::Tv, v.original_language).into(),
        ),
    ] {
        env.push((format!("sonarr_series_{key}"), value));
    }
    env.push(("sonarr_series_tags".into(), v.tags.join("|")));
    env.push(("sonarr_series_path".into(), v.path.clone()));
}
fn movie_env(env: &mut Vec<(String, String)>, v: &Movie, with_path: bool) {
    env.push(("radarr_movie_id".into(), v.id.to_string()));
    env.push(("radarr_movie_title".into(), v.title.clone()));
    env.push((
        "radarr_movie_year".into(),
        v.year.map(|n| n.to_string()).unwrap_or_default(),
    ));
    env.push((
        "radarr_movie_imdbid".into(),
        v.imdb_id.clone().unwrap_or_default(),
    ));
    env.push((
        "radarr_movie_tmdbid".into(),
        v.tmdb_id.map(|n| n.to_string()).unwrap_or_default(),
    ));
    for (key, value) in [
        ("overview", v.overview.clone().unwrap_or_default()),
        ("genres", v.genres.join("|")),
        (
            "originallanguage",
            language_code(MediaDomain::Movies, v.original_language).into(),
        ),
        ("in_cinemas_date", v.in_cinemas.clone().unwrap_or_default()),
        (
            "physical_release_date",
            v.physical_release.clone().unwrap_or_default(),
        ),
    ] {
        env.push((format!("radarr_movie_{key}"), value));
    }
    env.push(("radarr_movie_tags".into(), v.tags.join("|")));
    if with_path {
        env.push(("radarr_movie_path".into(), v.path.clone()));
    }
}
fn movie_label(v: &Movie) -> String {
    match v.year {
        Some(year) if year > 0 => format!("{} ({year})", v.title),
        _ => v.title.clone(),
    }
}

/// Sample message for the Test endpoint. Uses fixed illustrative data, never library rows.
pub fn test_message(domain: MediaDomain) -> Message {
    Message {
        kind: EventKind::Test,
        domain,
        title: "Test Notification".into(),
        text: "This is a test message from hrrdarr.".into(),
        json: json!({"eventType":"Test","instanceName":INSTANCE_NAME,"applicationUrl":"","mediaType":match domain {MediaDomain::Tv=>"tv",MediaDomain::Movies=>"movies"}}),
        env: base_env(domain, "Test"),
        paths: Vec::new(),
        severity: None,
    }
}

/// Why an import was blocked, in words: the findings, or the overall code when there are none.
fn block_reasons(payload: &Value) -> Vec<String> {
    let found: Vec<String> = payload["block_reasons"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(crate::v3::sentence)
        .collect();
    if found.is_empty() {
        return s(payload, "block_code")
            .map(|code| crate::v3::sentence(&code))
            .into_iter()
            .collect();
    }
    found
}

struct GrabRelease {
    release: Value,
    client_type: Option<String>,
    download_info: Value,
}

async fn grab_release(
    c: &Connection,
    domain: MediaDomain,
    candidate: &str,
    title: &str,
    indexer: Option<&str>,
    hash: Option<&str>,
    client_id: Option<String>,
) -> Result<GrabRelease, BuildError> {
    let client_type = match &client_id {
        Some(id) => {
            let mut rows = c
                .query(
                    "SELECT implementation FROM providers WHERE id=?",
                    [id.clone()],
                )
                .await?;
            match rows.next().await? {
                Some(row) => row.get(0)?,
                None => None,
            }
        }
        None => None,
    };
    let mut rows = c
        .query(
            "SELECT comparison_facts_json FROM rss_candidates WHERE id=?",
            [candidate],
        )
        .await?;
    let facts: Value = match rows.next().await? {
        Some(row) => row
            .get::<Option<String>>(0)?
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or(Value::Null),
        None => Value::Null,
    };
    let quality = quality_from_path(title, domain == MediaDomain::Tv);
    let size = facts.get("size").and_then(Value::as_u64).unwrap_or(0);
    let flags = facts
        .get("indexer_flags")
        .and_then(Value::as_i64)
        .map(|bits| flag_names(domain, bits))
        .unwrap_or_default();
    let languages: Vec<Value> = facts
        .get("languages")
        .and_then(Value::as_array)
        .map(|ids| {
            ids.iter()
                .filter_map(Value::as_i64)
                .filter_map(|id| {
                    language_name(domain, id).map(|name| json!({"id": id, "name": name}))
                })
                .collect()
        })
        .unwrap_or_default();
    let group = facts.get("release_group").and_then(Value::as_str);
    // ponytail: candidate rows do not store the quality revision; 1 is the reference default.
    let release = json!({
        "quality": quality,
        "qualityVersion": 1,
        "releaseGroup": group,
        "releaseTitle": title,
        "indexer": indexer,
        "size": size,
        "customFormatScore": 0,
        "customFormats": [],
        "languages": languages,
        "indexerFlags": flags
    });
    let download_info = json!({
        "quality": quality,
        "qualityVersion": 1,
        "title": title,
        "indexer": indexer,
        "size": size
    });
    let _ = hash;
    Ok(GrabRelease {
        release,
        client_type,
        download_info,
    })
}

/// Builds the message for one delivery. `domain` is the notification scope the delivery matched;
/// system-wide events (health, updates) are rendered for that scope's application contract.
pub async fn build(
    c: &Connection,
    event: &EventRow,
    domain: MediaDomain,
) -> Result<Message, BuildError> {
    let payload = &event.payload;
    let p = prefix(domain);
    let mut env;
    let (title, mut text, mut json, paths, severity);
    let mut anime = false;
    match (event.kind, domain) {
        (EventKind::Grab | EventKind::ManualInteraction, _) => {
            let manual = event.kind == EventKind::ManualInteraction;
            let candidate = s(payload, "candidate_id").unwrap_or_default();
            let release = s(payload, "release_title").unwrap_or_default();
            let indexer = provider_name(c, s(payload, "indexer_id")).await?;
            let client = provider_name(c, s(payload, "client_id")).await?;
            let hash: Option<String> = {
                let mut rows = c
                    .query(
                        "SELECT observed_hash FROM rss_candidates WHERE id=?",
                        [candidate.clone()],
                    )
                    .await?;
                match rows.next().await? {
                    Some(r) => r.get(0)?,
                    None => None,
                }
            };
            let event_type = if manual {
                "ManualInteractionRequired"
            } else {
                "Grab"
            };
            env = base_env(domain, event_type);
            let grabbed = grab_release(
                c,
                domain,
                &candidate,
                &release,
                indexer.as_deref(),
                hash.as_deref(),
                s(payload, "client_id"),
            )
            .await?;
            let release_json = grabbed.release;
            let tv = domain == MediaDomain::Tv;
            let (formats, score) = script_env::custom_formats(
                c,
                domain,
                event.subject_id.ok_or(BuildError::Storage)?,
                &release,
                release_json["size"].as_u64(),
            )
            .await?;
            let flags = release_json["indexerFlags"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(", ");
            let version = crate::search::parser::parse(&release, tv)
                .ok()
                .and_then(|r| r.revision)
                .map_or(1, |r| r.version);
            for (suffix, value) in [
                ("release_size", release_json["size"].to_string()),
                (
                    "release_quality",
                    s(&release_json, "quality").unwrap_or_else(|| "Unknown".into()),
                ),
                ("release_qualityversion", version.to_string()),
                (
                    "release_releasegroup",
                    s(&release_json, "releaseGroup")
                        .or_else(|| {
                            crate::search::parser::release_group(&release, tv).map(str::to_owned)
                        })
                        .unwrap_or_default(),
                ),
                (
                    if tv {
                        "release_indexerflags"
                    } else {
                        "indexerflags"
                    },
                    if flags.is_empty() {
                        "None".into()
                    } else {
                        flags
                    },
                ),
                ("release_customformat", formats),
                ("release_customformatscore", score),
                (
                    "download_client_type",
                    grabbed.client_type.clone().unwrap_or_default(),
                ),
            ] {
                env.push((format!("{p}_{suffix}"), value));
            }
            if tv {
                env.push((
                    "sonarr_release_releasetype".into(),
                    script_env::release_type(&release).into(),
                ));
            }
            if manual {
                env.push((
                    format!("{p}_download_size"),
                    i(payload, "download_size")
                        .map(|n| n.to_string())
                        .unwrap_or_else(|| release_json["size"].to_string()),
                ));
                env.push((
                    format!("{p}_download_title"),
                    s(payload, "download_title").unwrap_or_else(|| release.clone()),
                ));
            }
            // Only a blocked import has these. A grab with an unknown outcome has no reason.
            let reasons = block_reasons(payload);
            if let (MediaDomain::Tv, Some(id)) = (domain, event.subject_id) {
                let v = series(c, id, payload).await?;
                let eps = episodes(
                    c,
                    "SELECT e.id,e.season,e.number,e.title,e.air_date,e.air_date_utc,CASE WHEN length(CAST(e.overview AS BLOB))<=4096 THEN e.overview END,e.absolute_episode_number,e.finale_type FROM rss_candidate_episodes ce JOIN episodes e ON e.id=ce.episode_id WHERE ce.candidate_id=? ORDER BY e.season,e.number",
                    [candidate],
                )
                .await?;
                tv_env(&mut env, &v);
                script_env::episodes(&mut env, &eps, true);
                env.push(("sonarr_release_title".into(), release.clone()));
                env.push((
                    "sonarr_release_indexer".into(),
                    indexer.clone().unwrap_or_default(),
                ));
                env.push((
                    "sonarr_download_client".into(),
                    client.clone().unwrap_or_default(),
                ));
                env.push((
                    "sonarr_download_id".into(),
                    hash.clone().unwrap_or_default(),
                ));
                env.push(("sonarr_release_episodecount".into(), eps.len().to_string()));
                env.push((
                    "sonarr_release_seasonnumber".into(),
                    eps.first()
                        .map(|e| e.season.to_string())
                        .unwrap_or_default(),
                ));
                env.push((
                    "sonarr_release_episodenumbers".into(),
                    eps.iter()
                        .map(|e| e.number.to_string())
                        .collect::<Vec<_>>()
                        .join(","),
                ));
                env.push((
                    "sonarr_release_episodetitles".into(),
                    eps.iter()
                        .map(|e| e.title.clone())
                        .collect::<Vec<_>>()
                        .join("|"),
                ));
                env.push((
                    "sonarr_release_episodeairdates".into(),
                    eps.iter()
                        .map(|e| e.air_date.clone().unwrap_or_default())
                        .collect::<Vec<_>>()
                        .join(","),
                ));
                title = if manual {
                    "Manual Interaction Required"
                } else {
                    "Episode Grabbed"
                }
                .to_owned();
                json = json!({"eventType":event_type,"instanceName":INSTANCE_NAME,"applicationUrl":"","mediaType":"tv",
                    "series":series_json(&v,false),"episodes":episodes_json(&eps),"release":release_json,
                    "downloadClient":client,"downloadClientType":grabbed.client_type,"downloadId":hash,
                    "customFormatInfo":empty_formats()});
                text = episode_label(
                    &v.title,
                    json["episodes"].as_array().unwrap(),
                    &v.series_type,
                );
                anime = v.series_type == "anime";
            } else if let (MediaDomain::Movies, Some(id)) = (domain, event.subject_id) {
                let v = movie(c, id, payload).await?;
                movie_env(&mut env, &v, false);
                env.push(("radarr_release_title".into(), release.clone()));
                env.push((
                    "radarr_release_indexer".into(),
                    indexer.clone().unwrap_or_default(),
                ));
                env.push((
                    "radarr_download_client".into(),
                    client.clone().unwrap_or_default(),
                ));
                env.push((
                    "radarr_download_id".into(),
                    hash.clone().unwrap_or_default(),
                ));
                title = if manual {
                    "Manual Interaction Required"
                } else {
                    "Movie Grabbed"
                }
                .to_owned();
                text = movie_label(&v);
                json = json!({"eventType":event_type,"instanceName":INSTANCE_NAME,"applicationUrl":"","mediaType":"movies",
                    "movie":movie_json(&v,false),"remoteMovie":remote_movie(&v),"release":release_json,
                    "downloadClient":client,"downloadClientType":grabbed.client_type,"downloadId":hash,
                    "customFormatInfo":empty_formats()});
            } else {
                return Err(BuildError::Storage);
            }
            if manual {
                json["downloadInfo"] = grabbed.download_info;
            }
            if manual && !release.is_empty() {
                text.push('\n');
                text.push_str(&release);
            }
            if !reasons.is_empty() {
                let messages = reasons.join("; ");
                env.push((format!("{p}_download_status"), "Warning".into()));
                env.push((format!("{p}_download_statusmessages"), messages.clone()));
                text.push_str(&format!("\nNot imported: {messages}"));
                json["downloadStatus"] = json!("Warning");
                json["downloadStatusMessages"] = json!([{"title":release,"messages":reasons}]);
            }
            paths = Vec::new();
            severity = None;
        }
        (EventKind::ImportComplete, MediaDomain::Tv) => return completion::render(c, event).await,
        (EventKind::ImportComplete, _) => return Err(BuildError::Storage),
        (EventKind::Import, _) => {
            let is_upgrade = i(payload, "is_upgrade") == Some(1);
            let path = s(payload, "path").unwrap_or_default();
            let source = s(payload, "source_path").unwrap_or_default();
            env = base_env(domain, "Download");
            env.push((format!("{p}_isupgrade"), pascal_bool(is_upgrade).into()));
            let verb = if is_upgrade { "Upgraded" } else { "Imported" };
            if let (MediaDomain::Tv, Some(id)) = (domain, event.subject_id) {
                let v = series(c, id, payload).await?;
                let operation = s(payload, "operation_id").unwrap_or_default();
                let eps = episodes(
                    c,
                    "SELECT e.id,e.season,e.number,e.title,e.air_date,e.air_date_utc,CASE WHEN length(CAST(e.overview AS BLOB))<=4096 THEN e.overview END,e.absolute_episode_number,e.finale_type FROM episodes e WHERE e.id IN (SELECT episode_id FROM import_history WHERE operation_id=?1 UNION SELECT episode_id FROM import_history_episodes WHERE operation_id=?1) ORDER BY e.season,e.number",
                    [operation],
                )
                .await?;
                script_env::episodes(&mut env, &eps, false);
                tv_env(&mut env, &v);
                env.push((
                    "sonarr_episodefile_id".into(),
                    i(payload, "episode_file_id")
                        .map(|n| n.to_string())
                        .unwrap_or_default(),
                ));
                env.push((
                    "sonarr_episodefile_relativepath".into(),
                    relative(&path, &v.path),
                ));
                env.push(("sonarr_episodefile_path".into(), path.clone()));
                env.push((
                    "sonarr_episodefile_episodecount".into(),
                    eps.len().to_string(),
                ));
                env.push((
                    "sonarr_episodefile_episodeids".into(),
                    eps.iter()
                        .map(|e| e.id.to_string())
                        .collect::<Vec<_>>()
                        .join(","),
                ));
                env.push((
                    "sonarr_episodefile_seasonnumber".into(),
                    eps.first()
                        .map(|e| e.season.to_string())
                        .unwrap_or_default(),
                ));
                env.push((
                    "sonarr_episodefile_episodenumbers".into(),
                    eps.iter()
                        .map(|e| e.number.to_string())
                        .collect::<Vec<_>>()
                        .join(","),
                ));
                env.push((
                    "sonarr_episodefile_episodetitles".into(),
                    eps.iter()
                        .map(|e| e.title.clone())
                        .collect::<Vec<_>>()
                        .join("|"),
                ));
                env.push(("sonarr_episodefile_sourcepath".into(), source.clone()));
                env.push(("sonarr_episodefile_sourcefolder".into(), folder(&source)));
                title = format!("Episode {verb}");
                json = json!({"eventType":"Download","instanceName":INSTANCE_NAME,"applicationUrl":"","mediaType":"tv",
                    "isUpgrade":is_upgrade,"series":series_json(&v,true),"episodes":episodes_json(&eps),
                    "episodeFile":{"id":i(payload,"episode_file_id"),"path":path,"relativePath":relative(&path,&v.path),"sourcePath":source,"size":i(payload,"size")}});
                let series_type = payload["facts"]["type"].as_str().unwrap_or(&v.series_type);
                text = episode_label(&v.title, json["episodes"].as_array().unwrap(), series_type);
                anime = series_type == "anime";
            } else if let (MediaDomain::Movies, Some(id)) = (domain, event.subject_id) {
                let v = movie(c, id, payload).await?;
                movie_env(&mut env, &v, true);
                env.push((
                    "radarr_moviefile_id".into(),
                    i(payload, "movie_file_id")
                        .map(|n| n.to_string())
                        .unwrap_or_default(),
                ));
                env.push((
                    "radarr_moviefile_relativepath".into(),
                    relative(&path, &v.path),
                ));
                env.push(("radarr_moviefile_path".into(), path.clone()));
                env.push(("radarr_moviefile_sourcepath".into(), source.clone()));
                env.push(("radarr_moviefile_sourcefolder".into(), folder(&source)));
                title = format!("Movie {verb}");
                text = movie_label(&v);
                json = json!({"eventType":"Download","instanceName":INSTANCE_NAME,"applicationUrl":"","mediaType":"movies",
                    "isUpgrade":is_upgrade,"movie":movie_json(&v,true),
                    "movieFile":{"id":i(payload,"movie_file_id"),"path":path,"relativePath":relative(&path,&v.path),"sourcePath":source,"size":i(payload,"size")}});
            } else {
                return Err(BuildError::Storage);
            }
            import::enrich(&mut json, &mut env, domain, payload);
            let facts = &payload["facts"];
            let scene = facts["sceneName"]
                .as_str()
                .unwrap_or_else(|| source.rsplit('/').next().unwrap_or_default());
            let (formats, score) = script_env::custom_formats(
                c,
                domain,
                event.subject_id.ok_or(BuildError::Storage)?,
                scene,
                payload["size"].as_u64(),
            )
            .await?;
            let key = if domain == MediaDomain::Tv {
                "sonarr_episodefile"
            } else {
                "radarr_moviefile"
            };
            env.push((format!("{key}_customformat"), formats));
            env.push((format!("{key}_customformatscore"), score));
            if domain == MediaDomain::Tv {
                env.push((
                    "sonarr_release_releasetype".into(),
                    script_env::release_type(scene).into(),
                ));
            }
            json["release"] = json!({
                "releaseTitle": facts.get("sceneName").and_then(Value::as_str).unwrap_or(&source),
                "indexer": Value::Null,
                "size": i(payload, "size").unwrap_or(0),
                "indexerFlags": match facts.get("indexerFlags") {
                    Some(Value::Number(n)) => json!(flag_names(domain, n.as_i64().unwrap_or(0))),
                    Some(Value::Array(items)) => json!(items),
                    _ => json!([]),
                },
                "releaseType": Value::Null
            });
            json["customFormatInfo"] = empty_formats();
            if domain == MediaDomain::Movies {
                if let Some(movie) = json.get("movie").cloned() {
                    json["remoteMovie"] = json!({
                        "tmdbId": movie.get("tmdbId").cloned().unwrap_or(Value::Null),
                        "imdbId": movie.get("imdbId").cloned().unwrap_or(Value::Null),
                        "title": movie.get("title").cloned().unwrap_or(Value::Null),
                        "year": movie.get("year").cloned().unwrap_or(Value::Null)
                    });
                }
            }
            paths = vec![path];
            severity = None;
        }
        (EventKind::Add | EventKind::Delete, _) => {
            let add = event.kind == EventKind::Add;
            // Whether the removal deleted the owner's files (Sonarr's and Radarr's
            // `deletedFiles`); events recorded before the field existed say no.
            let deleted_files = i(payload, "deleted_files") == Some(1);
            let (tv_type, movie_type) = if add {
                ("SeriesAdd", "MovieAdded")
            } else {
                ("SeriesDelete", "MovieDelete")
            };
            if let (MediaDomain::Tv, Some(id)) = (domain, event.subject_id) {
                let v = if add {
                    series(c, id, payload).await?
                } else {
                    deleted_series(c, id, payload, event.tag_ids.as_deref()).await?
                };
                env = base_env(domain, tv_type);
                tv_env(&mut env, &v);
                title = if add {
                    "Series Added"
                } else {
                    "Series Deleted"
                }
                .into();
                text = if add {
                    v.title.clone()
                } else {
                    removal_text(&v.title, "Series", deleted_files)
                };
                let mut body = json!({"eventType":tv_type,"instanceName":INSTANCE_NAME,"applicationUrl":"","mediaType":"tv","series":series_json(&v,!add)});
                if !add {
                    body["deletedFiles"] = json!(deleted_files);
                    env.push((
                        "sonarr_series_deletedfiles".into(),
                        pascal_bool(deleted_files).into(),
                    ));
                }
                json = body;
                // A series-add refresh is scoped to its directory, even though
                // the public SeriesAdd webhook omits the filesystem path.
                paths = vec![v.path.clone()];
            } else if let (MediaDomain::Movies, Some(id)) = (domain, event.subject_id) {
                let v = if add {
                    movie(c, id, payload).await?
                } else {
                    deleted_movie(c, id, payload, event.tag_ids.as_deref()).await?
                };
                env = base_env(domain, movie_type);
                movie_env(&mut env, &v, true);
                title = if add { "Movie Added" } else { "Movie Deleted" }.into();
                text = if add {
                    movie_label(&v)
                } else {
                    removal_text(&v.title, "Movie", deleted_files)
                };
                let mut body = json!({"eventType":movie_type,"instanceName":INSTANCE_NAME,"applicationUrl":"","mediaType":"movies","movie":movie_json(&v,true)});
                if add {
                    body["addMethod"] = Value::Null;
                    let method = match s(payload, "add_method") {
                        Some(method) => method,
                        None => c.query("SELECT CASE
                            WHEN EXISTS(SELECT 1 FROM import_list_additions WHERE movie_id=?1) THEN 'List'
                            WHEN EXISTS(SELECT 1 FROM collection_search_requests WHERE movie_id=?1 AND collection_id IS NOT NULL) THEN 'Collection'
                            ELSE 'Manual' END", [id]).await?.next().await?.ok_or(BuildError::Storage)?.get(0)?,
                    };
                    env.push(("radarr_movie_addmethod".into(), method));
                } else {
                    body["deletedFiles"] = json!(deleted_files);
                    if let Some(size) = i(payload, "movie_folder_size") {
                        body["movieFolderSize"] = json!(size);
                        env.push(("radarr_movie_folder_size".into(), size.to_string()));
                    }
                    env.push((
                        "radarr_movie_deletedfiles".into(),
                        pascal_bool(deleted_files).into(),
                    ));
                }
                json = body;
                paths = if add {
                    Vec::new()
                } else {
                    vec![v.path.clone()]
                };
            } else {
                return Err(BuildError::Storage);
            }
            severity = None;
        }
        (EventKind::FileDelete, _) => {
            let path = s(payload, "path").unwrap_or_default();
            let reason = s(payload, "reason").unwrap_or_else(|| "Manual".into());
            if let (MediaDomain::Tv, Some(id)) = (domain, event.subject_id) {
                let v = series(c, id, payload).await?;
                env = base_env(domain, "EpisodeFileDelete");
                env.push(("sonarr_episodefile_deletereason".into(), reason.clone()));
                tv_env(&mut env, &v);
                env.push((
                    "sonarr_episodefile_id".into(),
                    i(payload, "episode_file_id")
                        .map(|n| n.to_string())
                        .unwrap_or_default(),
                ));
                env.push((
                    "sonarr_episodefile_relativepath".into(),
                    relative(&path, &v.path),
                ));
                env.push(("sonarr_episodefile_path".into(), path.clone()));
                // The episodes the file served, snapshotted when it was deleted (0171), with their
                // current title, air date and file. An event recorded before then, or for a file
                // with more episodes than the snapshot keeps, has none: its message omits them
                // rather than claim none.
                let episodes = file_episodes(c, payload).await?;
                if let Some(list) = &episodes {
                    let field = |key: &str, sep: &str| {
                        list.iter()
                            .map(|e| match &e[key] {
                                Value::String(s) => s.clone(),
                                Value::Null => String::new(),
                                other => other.to_string(),
                            })
                            .collect::<Vec<_>>()
                            .join(sep)
                    };
                    env.push((
                        "sonarr_episodefile_episodecount".into(),
                        list.len().to_string(),
                    ));
                    env.push(("sonarr_episodefile_episodeids".into(), field("id", ",")));
                    env.push((
                        "sonarr_episodefile_seasonnumber".into(),
                        list.first()
                            .map(|e| e["seasonNumber"].to_string())
                            .unwrap_or_default(),
                    ));
                    env.push((
                        "sonarr_episodefile_episodenumbers".into(),
                        field("episodeNumber", ","),
                    ));
                    env.push((
                        "sonarr_episodefile_episodeairdatesutc".into(),
                        field("airDateUtc", ","),
                    ));
                    let overviews = field("overview", "|");
                    if overviews.len() < 120 * 1024 {
                        env.push(("sonarr_episodefile_episodeoverviews".into(), overviews));
                    }
                    env.push((
                        "sonarr_episodefile_episodeairdates".into(),
                        field("airDate", ","),
                    ));
                    env.push((
                        "sonarr_episodefile_episodetitles".into(),
                        field("title", "|"),
                    ));
                }
                title = "Episode File Deleted".into();
                text = episode_label(
                    &v.title,
                    episodes.as_deref().unwrap_or_default(),
                    &v.series_type,
                );
                anime = v.series_type == "anime";
                let mut body = json!({"eventType":"EpisodeFileDelete","instanceName":INSTANCE_NAME,"applicationUrl":"","mediaType":"tv",
                    "deleteReason":camel(&reason),"series":series_json(&v,true),
                    "episodeFile":{"id":i(payload,"episode_file_id"),"path":&path,"relativePath":relative(&path,&v.path),"quality":quality_from_path(&path,true)}});
                if let Some(list) = episodes {
                    body["episodes"] = Value::Array(list);
                }
                json = body;
            } else if let (MediaDomain::Movies, Some(id)) = (domain, event.subject_id) {
                let v = movie(c, id, payload).await?;
                env = base_env(domain, "MovieFileDelete");
                env.push(("radarr_moviefile_deletereason".into(), reason.clone()));
                movie_env(&mut env, &v, true);
                env.push((
                    "radarr_moviefile_id".into(),
                    i(payload, "movie_file_id")
                        .map(|n| n.to_string())
                        .unwrap_or_default(),
                ));
                env.push((
                    "radarr_moviefile_relativepath".into(),
                    relative(&path, &v.path),
                ));
                env.push(("radarr_moviefile_path".into(), path.clone()));
                title = "Movie File Deleted".into();
                text = movie_label(&v);
                json = json!({"eventType":"MovieFileDelete","instanceName":INSTANCE_NAME,"applicationUrl":"","mediaType":"movies",
                    "deleteReason":camel(&reason),"movie":movie_json(&v,true),
                    "movieFile":{"id":i(payload,"movie_file_id"),"path":&path,"relativePath":relative(&path,&v.path),"quality":quality_from_path(&path,false)}});
            } else {
                return Err(BuildError::Storage);
            }
            script_env::file_delete(
                c,
                &mut env,
                domain,
                payload,
                &path,
                event.subject_id.ok_or(BuildError::Storage)?,
            )
            .await?;
            paths = vec![path];
            severity = None;
        }
        (EventKind::Rename, _) => {
            // Emitted by the `notification_event_rename_*` triggers when a rename command settles:
            // `paths` and `previous_paths` are parallel arrays of the renamed items.
            let paths_now: Vec<String> = payload
                .get("paths")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(|v| v.as_str().map(str::to_owned))
                        .collect()
                })
                .unwrap_or_default();
            let previous: Vec<String> = payload
                .get("previous_paths")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(|v| v.as_str().map(str::to_owned))
                        .collect()
                })
                .unwrap_or_default();
            env = base_env(domain, "Rename");
            if let (MediaDomain::Tv, Some(id)) = (domain, event.subject_id) {
                let v = series(c, id, payload).await?;
                tv_env(&mut env, &v);
                script_env::rename(c, &mut env, domain, id, &v.path, payload).await?;
                env.push(("sonarr_episodefile_paths".into(), paths_now.join("|")));
                env.push((
                    "sonarr_episodefile_previouspaths".into(),
                    previous.join("|"),
                ));
                title = "Series Renamed".into();
                text = v.title.clone();
                json = json!({"eventType":"Rename","instanceName":INSTANCE_NAME,"applicationUrl":"","mediaType":"tv",
                    "series":series_json(&v,true),"renamedEpisodeFiles":paths_now.iter().zip(previous.iter()).map(|(n,p)|json!({"path":n,"relativePath":relative(n,&v.path),"previousPath":p,"previousRelativePath":relative(p,&v.path),"quality":quality_from_path(n,true)})).collect::<Vec<_>>()});
            } else if let (MediaDomain::Movies, Some(id)) = (domain, event.subject_id) {
                let v = movie(c, id, payload).await?;
                movie_env(&mut env, &v, true);
                script_env::rename(c, &mut env, domain, id, &v.path, payload).await?;
                env.push(("radarr_moviefile_paths".into(), paths_now.join("|")));
                env.push(("radarr_moviefile_previouspaths".into(), previous.join("|")));
                title = "Movie Renamed".into();
                text = movie_label(&v);
                json = json!({"eventType":"Rename","instanceName":INSTANCE_NAME,"applicationUrl":"","mediaType":"movies",
                    "movie":movie_json(&v,true),"renamedMovieFiles":paths_now.iter().zip(previous.iter()).map(|(n,p)|json!({"path":n,"relativePath":relative(n,&v.path),"previousPath":p,"previousRelativePath":relative(p,&v.path),"quality":quality_from_path(n,false)})).collect::<Vec<_>>()});
            } else {
                return Err(BuildError::Storage);
            }
            paths = paths_now;
            severity = None;
        }
        (EventKind::HealthIssue | EventKind::HealthRestored, _) => {
            let restored = event.kind == EventKind::HealthRestored;
            let level = match i(payload, "severity") {
                Some(3) => "error",
                Some(2) => "warning",
                Some(1) => "notice",
                _ => "ok",
            };
            let message = s(payload, "message").unwrap_or_default();
            let kind_type = s(payload, "type").unwrap_or_default();
            let wiki = s(payload, "wiki_url").unwrap_or_default();
            let (event_type, script_type, key) = if restored {
                ("HealthRestored", "HealthRestored", "restored")
            } else {
                // JSON uses the reference name. Scripts keep the documented HealthIssue token.
                ("Health", "HealthIssue", "issue")
            };
            env = base_env(domain, script_type);
            env.push((format!("{p}_health_{key}_level"), level.into()));
            env.push((format!("{p}_health_{key}_message"), message.clone()));
            env.push((format!("{p}_health_{key}_type"), kind_type.clone()));
            env.push((format!("{p}_health_{key}_wiki"), wiki.clone()));
            title = if restored {
                "Health Check Restored"
            } else {
                "Health Check Failure"
            }
            .into();
            text = message.clone();
            json = json!({"eventType":event_type,"instanceName":INSTANCE_NAME,"applicationUrl":"",
                "level":level,"message":message,"type":kind_type,"wikiUrl":wiki,"checkKey":s(payload,"check_key"),
                "scope":event.scope.as_str(),"mediaType":match domain {MediaDomain::Tv=>"tv",MediaDomain::Movies=>"movies"}});
            paths = Vec::new();
            severity = i(payload, "severity");
        }
        (EventKind::ApplicationUpdate, _) => {
            let message = s(payload, "message").unwrap_or_default();
            let new_version = s(payload, "new_version").unwrap_or_default();
            let previous = s(payload, "previous_version").unwrap_or_default();
            env = base_env(domain, "ApplicationUpdate");
            env.push((format!("{p}_update_message"), message.clone()));
            env.push((format!("{p}_update_newversion"), new_version.clone()));
            env.push((format!("{p}_update_previousversion"), previous.clone()));
            title = "Application Updated".into();
            text = message.clone();
            json = json!({"eventType":"ApplicationUpdate","instanceName":INSTANCE_NAME,"applicationUrl":"","message":message,"previousVersion":previous,"newVersion":new_version});
            paths = Vec::new();
            severity = None;
        }
        (EventKind::Test, _) => return Ok(test_message(domain)),
    }
    let url = application_url(c).await;
    stamp_url(&mut json, &mut env, &url);
    if matches!(
        event.kind,
        EventKind::Grab | EventKind::Import | EventKind::FileDelete
    ) {
        if event.kind == EventKind::Grab {
            let release = payload["release_title"].as_str().unwrap_or_default();
            if let Ok(parsed) = crate::search::parser::parse(release, domain == MediaDomain::Tv)
                && parsed.quality_name.is_some()
            {
                append_quality(
                    &mut text,
                    parsed.quality_name.as_deref(),
                    parsed.revision.map_or(1, |r| r.version),
                    anime,
                );
            } else if !release.is_empty() {
                text.push('\n');
                text.push_str(release);
            }
        } else {
            let facts = &payload["facts"];
            append_quality(
                &mut text,
                facts["quality"].as_str(),
                i(facts, "qualityVersion").unwrap_or(1),
                anime,
            );
        }
        if let Some(id) = json["movie"]["imdbId"].as_str().filter(|id| !id.is_empty()) {
            text.push_str(&format!(" https://www.imdb.com/title/{id}/"));
        }
    }
    Ok(Message {
        kind: event.kind,
        domain,
        title,
        text,
        json,
        env,
        paths,
        severity,
    })
}

/// Annotate the destination's private message without changing the webhook contract.
pub(super) async fn enrich_push(
    c: &Connection,
    event: &EventRow,
    m: &mut Message,
    discord: bool,
) -> Result<(), BuildError> {
    if let Some(id)=m.json["series"]["id"].as_i64() {
        if let Some(row)=c.query("SELECT tvmaze_id,rating,substr(overview,1,1024) FROM series WHERE id=?",[id]).await?.next().await? {
            let series=&mut m.json["series"];
            series["tvMazeId"]=json!(row.get::<Option<i64>>(0)?);
            if discord {
                series["rating"]=json!(row.get::<Option<f64>>(1)?);
                series["overview"]=json!(row.get::<Option<String>>(2)?);
            }
        }
    } else if discord && let Some(id)=m.json["movie"]["id"].as_i64()
        && let Some(row)=c.query("SELECT CAST(json_extract(d.ratings_json,'$[0].value') AS REAL) FROM movies m JOIN movie_metadata d ON d.id=m.metadata_id WHERE m.id=?",[id]).await?.next().await? {
        m.json["movie"]["rating"]=json!(row.get::<Option<f64>>(0)?);
    }
    if !discord
        || !matches!(
            m.kind,
            EventKind::Grab | EventKind::ManualInteraction | EventKind::Import
        )
    {
        return Ok(());
    }
    // Same search decision snapshot as history; don't rescore old releases with today's profile.
    let candidate = s(&event.payload, "candidate_id");
    let operation = s(&event.payload, "operation_id");
    if candidate.is_none() && operation.is_none() {
        return Ok(());
    }
    if let Some(row)=c.query("SELECT p.name,json_extract(s.decision_json,'$.custom_formats.score'),
          (SELECT json_group_array(cf.name) FROM json_each(s.decision_json,'$.custom_formats.format_ids') j
           JOIN custom_formats cf ON cf.id=j.value AND cf.media_type=r.media_type)
        FROM rss_candidates r LEFT JOIN search_results s ON s.id=r.search_result_id
        LEFT JOIN providers p ON p.id=r.indexer_id
        WHERE r.id=coalesce(?1,(SELECT candidate_id FROM rss_candidate_imports WHERE operation_id=?2),
          (SELECT d.candidate_id FROM scan_import_facts f JOIN downloaded_scan_commands d ON d.id=f.command_id WHERE f.operation_id=?2))",
        params![candidate,operation]).await?.next().await? {
        if let Some(indexer)=row.get::<Option<String>>(0)? {m.json["release"]["indexer"]=json!(indexer);}
        if let Some(score)=row.get::<Option<i64>>(1)? {
            let formats:Value=serde_json::from_str(&row.get::<String>(2)?).map_err(|_|BuildError::Storage)?;
            m.json["customFormatInfo"]=json!({"customFormats":formats,"customFormatScore":score});
        }
    }
    Ok(())
}

/// Records an event that no database trigger captures (rename, application update). Callers
/// must hold the transaction that made the change. Returns the new outbox sequence, or `None`
/// when no enabled notification could consume it.
pub async fn emit(
    c: &Connection,
    kind: EventKind,
    scope: Scope,
    subject_id: Option<i64>,
    payload: &Value,
) -> Result<Option<i64>, libsql::Error> {
    let flag = match kind {
        EventKind::Rename => "on_rename",
        EventKind::ApplicationUpdate => "on_application_update",
        EventKind::Grab => "on_grab",
        EventKind::Import => "on_import",
        EventKind::Add => "on_add",
        EventKind::Delete => "on_delete",
        EventKind::FileDelete => "on_file_delete",
        EventKind::HealthIssue => "on_health_issue",
        EventKind::HealthRestored => "on_health_restored",
        EventKind::ManualInteraction => "on_manual_interaction",
        EventKind::ImportComplete => {
            if scope != Scope::Domain(MediaDomain::Tv) {
                return Ok(None);
            }
            let Some(ops) = payload
                .get("operation_ids")
                .and_then(Value::as_array)
                .map(|arr| arr.iter().filter_map(Value::as_str).collect::<Vec<_>>())
                .filter(|ops| !ops.is_empty())
            else {
                return Ok(None);
            };
            let inserted = completion::record_tv_import_complete(c, &ops).await?;
            if inserted == 0 {
                return Ok(None);
            }
            let mut rows = c.query("SELECT last_insert_rowid()", ()).await?;
            return rows.next().await?.map(|r| r.get(0)).transpose();
        }
        EventKind::Test => return Ok(None),
    };
    // `flag` is chosen from the closed list above, never from input.
    let sql = format!(
        "SELECT EXISTS(SELECT 1 FROM notification_scopes s JOIN notifications n ON n.id=s.notification_id WHERE n.enabled=1 AND (?1='system' OR s.media_type=?1) AND s.{flag}=1)"
    );
    let mut rows = c.query(&sql, params![scope.as_str()]).await?;
    let consumable: i64 = rows.next().await?.map_or(Ok(0), |r| r.get(0))?;
    if consumable == 0 {
        return Ok(None);
    }
    c.execute(
        "INSERT INTO notification_events(kind,scope,subject_id,payload_json,created_at) VALUES(?,?,?,?,CAST(strftime('%s','now') AS INTEGER))",
        params![
            kind.as_str(),
            scope.as_str(),
            subject_id,
            payload.to_string()
        ],
    )
    .await?;
    let mut rows = c.query("SELECT last_insert_rowid()", ()).await?;
    rows.next().await?.map(|r| r.get(0)).transpose()
}

/// Records an `ApplicationUpdate` system notification event when any enabled notification
/// subscribes to `on_application_update` in either domain.
pub async fn emit_application_update(
    c: &Connection,
    previous_version: &str,
    new_version: &str,
    message: &str,
) -> Result<Option<i64>, libsql::Error> {
    emit(
        c,
        EventKind::ApplicationUpdate,
        Scope::System,
        None,
        &json!({
            "previous_version": previous_version,
            "new_version": new_version,
            "message": message,
        }),
    )
    .await
}

#[cfg(test)]
mod webhook_contract {
    use super::*;
    use crate::db::Database;

    #[tokio::test]
    async fn grab_health_and_delete_use_the_reference_webhook_fields() {
        let dir = std::env::temp_dir().join(format!("hrrdarr-webhook-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&dir).unwrap();
        let db = Database::open_local(dir.join("db")).await.unwrap();
        let c = db.connect().await.unwrap();
        c.execute_batch(
            "INSERT INTO series(id,tvdb_id,title,path,genres_json,original_language) VALUES(1,101,'The Show','/tv','[\"Drama\"]',1);\
             INSERT INTO providers(id,implementation,name,enabled,priority,revision,settings_version,endpoint) VALUES('11111111-1111-4111-8111-111111111111','torznab','Indexer',1,1,1,1,'http://127.0.0.1:1/');\
             INSERT INTO providers(id,implementation,name,enabled,priority,revision,settings_version,endpoint) VALUES('22222222-2222-4222-8222-222222222222','qbittorrent','Client',1,1,1,1,'http://127.0.0.1:9');\
             INSERT INTO artwork_sources(domain,owner_id,cover_type,remote_url,observed_at) VALUES('series',101,'poster','https://img.example/p.jpg',1);\
             UPDATE host_preferences SET settings='{\"bind\":\"127.0.0.1:8787\",\"url_base\":\"/hrr\"}' WHERE id=1;",
        )
        .await
        .unwrap();
        let grab = EventRow {
            sequence: 1,
            kind: EventKind::Grab,
            scope: Scope::Domain(MediaDomain::Tv),
            subject_id: Some(1),
            payload: json!({
                "candidate_id": "33333333-3333-4333-8333-333333333333",
                "release_title": "Show.S01E01.1080p.WEB-DL-GROUP",
                "indexer_id": "11111111-1111-4111-8111-111111111111",
                "client_id": "22222222-2222-4222-8222-222222222222"
            }),
            tag_ids: None,
        };
        let message = build(&c, &grab, MediaDomain::Tv).await.unwrap();
        let env = message
            .env
            .into_iter()
            .collect::<std::collections::HashMap<_, _>>();
        assert_eq!(env["sonarr_series_titleslug"], "the-show");
        assert_eq!(env["sonarr_series_genres"], "Drama");
        assert_eq!(env["sonarr_series_originallanguage"], "eng");
        assert_eq!(env["sonarr_release_quality"], "WEBDL-1080p");
        assert_eq!(env["sonarr_release_releasetype"], "SingleEpisode");
        assert_eq!(env["sonarr_download_client_type"], "qbittorrent");
        assert_eq!(env["sonarr_applicationurl"], "http://127.0.0.1:8787/hrr");
        let mut movie = EventRow {
            sequence: 10,
            kind: EventKind::ManualInteraction,
            scope: Scope::Domain(MediaDomain::Movies),
            subject_id: Some(2),
            payload: json!({"release_title":"Film.2024.1080p.WEB-DL-GROUP","download_title":"Film.mkv","download_size":987,"client_id":"22222222-2222-4222-8222-222222222222"}),
            tag_ids: None,
        };
        let vars = build(&c, &movie, MediaDomain::Movies)
            .await
            .unwrap()
            .env
            .into_iter()
            .collect::<std::collections::HashMap<_, _>>();
        assert_eq!(vars["radarr_download_size"], "987");
        assert_eq!(vars["radarr_download_title"], "Film.mkv");
        assert_eq!(vars["radarr_download_client_type"], "qbittorrent");
        assert_eq!(vars["radarr_release_releasegroup"], "GROUP");
        assert_eq!(vars["radarr_indexerflags"], "None");
        assert!(!vars.contains_key("sonarr_release_quality"));
        movie.kind = EventKind::FileDelete;
        movie.payload = json!({"path":"/movies/a.mkv","movie_file_id":7,"facts":{"quality":"Bluray-1080p","qualityVersion":2,"releaseGroup":"GROUP","sceneName":"A-GROUP","size":456}});
        let vars = build(&c, &movie, MediaDomain::Movies)
            .await
            .unwrap()
            .env
            .into_iter()
            .collect::<std::collections::HashMap<_, _>>();
        assert_eq!(vars["radarr_moviefile_quality"], "Bluray-1080p");
        assert_eq!(vars["radarr_moviefile_qualityversion"], "2");
        assert_eq!(vars["radarr_moviefile_scenename"], "A-GROUP");
        assert_eq!(vars["radarr_moviefile_size"], "456");
        c.execute_batch("INSERT INTO rename_events(id,kind,media_type,series_id,file_id,command_id,old_path,new_path) VALUES
            ('11111111-1111-4111-8111-111111111111','file','tv',1,8,'rename','/tv/a','/tv/S1/a'),
            ('22222222-2222-4222-8222-222222222222','file','tv',1,4,'rename','/tv/b','/tv/S1/b');").await.unwrap();
        let rename = EventRow {
            kind: EventKind::Rename,
            payload: json!({"paths":["/tv/S1/b","/tv/S1/a"],"previous_paths":["/tv/b","/tv/a"]}),
            ..grab
        };
        let vars = build(&c, &rename, MediaDomain::Tv)
            .await
            .unwrap()
            .env
            .into_iter()
            .collect::<std::collections::HashMap<_, _>>();
        assert_eq!(vars["sonarr_episodefile_ids"], "4,8");
        assert_eq!(vars["sonarr_episodefile_relativepaths"], "S1/b|S1/a");
        assert_eq!(vars["sonarr_episodefile_previousrelativepaths"], "b|a");
        let body = message.json;
        assert_eq!(body["applicationUrl"], "http://127.0.0.1:8787/hrr");
        assert_eq!(
            body["release"]["releaseTitle"],
            "Show.S01E01.1080p.WEB-DL-GROUP"
        );
        assert!(body["release"].get("title").is_none(), "{body}");
        assert!(body["release"].get("downloadClient").is_none());
        assert_eq!(body["downloadClient"], "Client");
        assert_eq!(body["downloadClientType"], "qbittorrent");
        assert!(body.get("downloadId").is_some());
        assert!(body["release"].get("downloadId").is_none());
        assert_eq!(body["release"]["quality"], "WEBDL-1080p");
        assert_eq!(body["release"]["size"], 0);
        assert_eq!(
            body["release"]["indexerFlags"].as_array().map(Vec::len),
            Some(0)
        );
        assert_eq!(body["customFormatInfo"]["customFormatScore"], 0);
        assert_eq!(body["series"]["titleSlug"], "the-show");
        assert!(body["series"]["tvMazeId"].is_null());
        assert_eq!(body["series"]["genres"][0], "Drama");
        assert_eq!(body["series"]["originalLanguage"]["name"], "English");
        assert_eq!(body["series"]["images"][0]["coverType"], "poster");

        let health = EventRow {
            sequence: 2,
            kind: EventKind::HealthIssue,
            scope: Scope::System,
            subject_id: None,
            payload: json!({"severity": 2, "message": "Indexers unavailable", "type": "IndexerStatusCheck"}),
            tag_ids: None,
        };
        let health = build(&c, &health, MediaDomain::Tv).await.unwrap().json;
        assert_eq!(health["eventType"], "Health");
        assert_eq!(health["level"], "warning");

        let deleted = EventRow {
            sequence: 3,
            kind: EventKind::FileDelete,
            scope: Scope::Domain(MediaDomain::Tv),
            subject_id: Some(1),
            payload: json!({
                "episode_file_id": 9,
                "path": "/tv/Show.S01E01.1080p.WEB-DL-GROUP.mkv",
                "reason": "Manual"
            }),
            tag_ids: None,
        };
        let deleted = build(&c, &deleted, MediaDomain::Tv).await.unwrap().json;
        assert_eq!(deleted["deleteReason"], "manual");
        assert_eq!(deleted["episodeFile"]["quality"], "WEBDL-1080p");
        drop(c);
        drop(db);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
