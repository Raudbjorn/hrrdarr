//! Application-scoped library views and native edits. Never return a truncated V3 list.
use super::*;
use crate::{
    episodes, languages::language_choices, library as native, media_files as files, qualities,
};
use axum::{
    extract::{Path, RawQuery, State},
    http::HeaderMap,
    routing::MethodRouter,
};
use libsql::{Connection, Value as Sql};
use std::collections::{BTreeMap, BTreeSet};

mod alttitle;
mod browse;
pub(super) mod budget;
pub(super) mod collections;
pub(super) mod command;
pub(super) mod covers;
mod credits;
pub(super) mod discovery;
mod file_deletion;
mod file_edits;
mod lookup;
mod manual;
pub(super) mod parse;
pub(super) mod profile;
mod removal;
mod rename;
pub(super) mod schedule;
mod titles;

// Each of these handlers rejects unknown selectors itself. Root and mapping
// handlers have no query parameters and remain behind the common check.
/// How long the removal of titles may take: its files can move to a recycle bin on another disk.
pub(super) const REMOVAL_WAIT: std::time::Duration = std::time::Duration::from_secs(600);

/// Whether a DELETE of this path removes titles.
pub(super) fn removes_titles(path: &str) -> bool {
    path.starts_with("/api/v3/series/") || path.starts_with("/api/v3/movie/")
}

pub(super) fn accepts_query(path: &str) -> bool {
    matches!(
        path.strip_prefix("/api/v3/")
            .and_then(|p| p.split('/').next()),
        Some(
            "series"
                | "movie"
                | "episode"
                | "episodefile"
                | "moviefile"
                | "collection"
                | "credit"
                | "alttitle"
                | "extrafile"
                | "filesystem"
                | "manualimport"
                | "rename"
                | "mediacover"
        )
    )
}

pub(super) fn routes(domain: MediaDomain) -> Vec<(&'static str, MethodRouter<Application>)> {
    let mut routes = vec![
        (
            "/api/v3/manualimport",
            get(manual::list).post(manual::reprocess),
        ),
        ("/api/v3/filesystem", get(browse::contents)),
        ("/api/v3/filesystem/type", get(browse::kind)),
        ("/api/v3/filesystem/mediafiles", get(browse::media)),
        ("/api/v3/rename", get(rename::one)),
    ];
    match domain {
        MediaDomain::Tv => routes.extend([
            (
                "/api/v3/mediacover/{seriesId}/{filename}",
                get(covers::read),
            ),
            ("/api/v3/seasonpass", axum::routing::post(season_pass)),
            ("/api/v3/rename/bulk", get(rename::bulk)),
            ("/api/v3/series/{id}/folder", get(rename::folder)),
            ("/api/v3/series/lookup", get(lookup::search)),
            ("/api/v3/series", get(library).post(add).put(edit)),
            (
                "/api/v3/series/import",
                axum::routing::post(import_memberships),
            ),
            (
                "/api/v3/series/editor",
                axum::routing::put(edit_many).delete(removal::many),
            ),
            (
                "/api/v3/series/{id}",
                get(library).put(edit).delete(removal::one),
            ),
            ("/api/v3/episode", get(episode)),
            ("/api/v3/episode/{id}", get(episode).put(monitor)),
            ("/api/v3/episode/monitor", axum::routing::put(monitor)),
            ("/api/v3/episodefile", get(file)),
            (
                "/api/v3/episodefile/{id}",
                get(file).put(file_edits::one).delete(file_deletion::one),
            ),
            (
                "/api/v3/episodefile/editor",
                axum::routing::put(file_edits::editor),
            ),
            (
                "/api/v3/episodefile/bulk",
                axum::routing::put(file_edits::bulk).delete(file_deletion::bulk),
            ),
        ]),
        MediaDomain::Movies => routes.extend([
            (
                "/api/v3/collection",
                get(collections::read).put(collections::edit),
            ),
            (
                "/api/v3/collection/{id}",
                get(collections::read).put(collections::edit),
            ),
            ("/api/v3/mediacover/{movieId}/{filename}", get(covers::read)),
            ("/api/v3/extrafile", get(browse::extras)),
            ("/api/v3/alttitle", get(alttitle::read)),
            ("/api/v3/alttitle/{id}", get(alttitle::read)),
            ("/api/v3/credit", get(credits::read)),
            ("/api/v3/credit/{id}", get(credits::read)),
            ("/api/v3/movie/{id}/folder", get(rename::folder)),
            ("/api/v3/movie/lookup", get(lookup::search)),
            ("/api/v3/movie/lookup/tmdb", get(lookup::tmdb)),
            ("/api/v3/movie/lookup/imdb", get(lookup::imdb)),
            ("/api/v3/movie", get(library).post(add).put(edit)),
            (
                "/api/v3/movie/import",
                axum::routing::post(import_memberships),
            ),
            (
                "/api/v3/movie/editor",
                axum::routing::put(edit_many).delete(removal::many),
            ),
            (
                "/api/v3/movie/{id}",
                get(library).put(edit).delete(removal::one),
            ),
            ("/api/v3/moviefile", get(file)),
            (
                "/api/v3/moviefile/{id}",
                get(file).put(file_edits::one).delete(file_deletion::one),
            ),
            (
                "/api/v3/moviefile/editor",
                axum::routing::put(file_edits::editor),
            ),
            (
                "/api/v3/moviefile/bulk",
                axum::routing::put(file_edits::bulk).delete(file_deletion::bulk),
            ),
        ]),
    }
    routes
        .into_iter()
        .map(|(path, route)| {
            let route = if budget::applies(path) {
                route.layer(axum::middleware::from_fn(budget::limit))
            } else {
                route
            };
            (
                path,
                route.layer(axum::extract::DefaultBodyLimit::max(match path {
                    "/api/v3/episodefile/editor" | "/api/v3/moviefile/editor" => 8192,
                    "/api/v3/episode/monitor" | "/api/v3/episode/{id}" => 16 * 1024,
                    _ => 256 * 1024,
                })),
            )
        })
        .collect()
}

/// The pinned clients have no paging on these lists and expect every match. Read fixed-size
/// pages inside one transaction; the totals bound memory for one response and [`budget`] bounds how
/// many are in memory together.
const PAGE: usize = 200;
const MAX_ITEMS: usize = 50_000;
const MAX_SELECTORS: usize = 200;
pub(super) const MAX_BYTES: usize = 64 * 1024 * 1024;
fn invalid() -> Failure {
    Failure::new(StatusCode::BAD_REQUEST)
}
fn unavailable() -> Failure {
    Failure::new(StatusCode::SERVICE_UNAVAILABLE)
}
pub(super) fn too_large() -> Failure {
    Failure::new(StatusCode::PAYLOAD_TOO_LARGE)
}
fn positive(raw: &str) -> Result<i32> {
    let id = parse_id(raw)?;
    if id <= 0 {
        return Err(invalid());
    }
    Ok(id)
}
fn detail(path: Option<Path<String>>) -> Result<Option<i32>> {
    path.map(|Path(raw)| positive(&raw)).transpose()
}

#[derive(Default)]
struct Selectors(BTreeMap<String, Vec<String>>);
impl Selectors {
    fn new(RawQuery(raw): RawQuery) -> Result<Self> {
        let mut q = Self::default();
        let raw = raw.unwrap_or_default();
        if raw.len() > 8192 {
            return Err(invalid());
        }
        for (k, v) in url::form_urlencoded::parse(raw.as_bytes()) {
            q.0.entry(k.into_owned()).or_default().push(v.into_owned());
        }
        Ok(q)
    }
    fn single(&mut self, key: &str) -> Result<Option<String>> {
        match self.0.remove(key) {
            None => Ok(None),
            Some(mut values) if values.len() == 1 => Ok(values.pop()),
            _ => Err(invalid()),
        }
    }
    fn boolean(&mut self, key: &str) -> Result<bool> {
        match self.single(key)?.as_deref() {
            None => Ok(false),
            Some(s) if s.eq_ignore_ascii_case("true") => Ok(true),
            Some(s) if s.eq_ignore_ascii_case("false") => Ok(false),
            _ => Err(invalid()),
        }
    }
    fn ids(&mut self, key: &str) -> Result<Option<Vec<i64>>> {
        let Some(values) = self.0.remove(key) else {
            return Ok(None);
        };
        let mut seen = BTreeSet::new();
        for value in values {
            for s in value.split(',') {
                if !seen.insert(i64::from(positive(s)?)) || seen.len() > MAX_SELECTORS {
                    return Err(invalid());
                }
            }
        }
        Ok(Some(seen.into_iter().collect()))
    }
    fn finish(self) -> Result<()> {
        if self.0.is_empty() {
            Ok(())
        } else {
            Err(Failure::unknown("query parameter", self.0.keys()))
        }
    }
}

pub(super) fn select(column: &'static str, ids: Vec<i64>) -> (String, Vec<Sql>) {
    (
        format!("{column} IN ({})", vec!["?"; ids.len()].join(",")),
        ids.into_iter().map(Sql::Integer).collect(),
    )
}

#[derive(Default)]
struct Output {
    items: Vec<Value>,
    bytes: usize,
}
impl Output {
    fn push(&mut self, v: Value) -> Result<()> {
        self.push_bounded(v, MAX_ITEMS)
    }
    fn push_bounded(&mut self, mut v: Value, max_items: usize) -> Result<()> {
        if let Some(map) = v.as_object_mut() {
            map.retain(|_, value| !value.is_null());
        }
        self.push_prepared(v, max_items)
    }
    fn push_prepared(&mut self, v: Value, max_items: usize) -> Result<()> {
        self.bytes += serde_json::to_vec(&v).map_err(|_| unavailable())?.len() + 1;
        if self.bytes + 2 > MAX_BYTES || self.items.len() >= max_items {
            return Err(too_large());
        }
        self.items.push(v);
        Ok(())
    }
    fn finish(mut self, id: Option<i32>) -> Result {
        Ok(Json(if id.is_some() {
            self.items.pop().ok_or_else(missing)?
        } else {
            Value::Array(self.items)
        }))
    }
}

/// Offsets of the internal pages behind one complete list. The native readers bound a page by its
/// size as well, so a page they refuse is read again in halves.
struct Pages {
    offset: i64,
    limit: usize,
}
impl Pages {
    fn new() -> Self {
        Self {
            offset: 0,
            limit: PAGE,
        }
    }
    /// Use a smaller page after a native refusal, or pass the refusal on.
    fn narrow(&mut self, error: impl IntoResponse) -> Result<()> {
        if !matches!(
            error.into_response().status(),
            StatusCode::CONFLICT | StatusCode::PAYLOAD_TOO_LARGE
        ) {
            return Err(unavailable());
        }
        if self.limit == 1 {
            return Err(Failure::because(
                StatusCode::PAYLOAD_TOO_LARGE,
                "item_too_large",
                "One item in this list is too large to return, whatever else is selected",
                None,
            ));
        }
        self.limit /= 2;
        Ok(())
    }
    /// Move past a page of `count` rows. False when it was the last one.
    fn advance(&mut self, count: usize) -> bool {
        let more = count == self.limit;
        self.offset += count as i64;
        self.limit = (self.limit * 2).min(PAGE);
        more
    }
}

/// A stored UTC time as RFC 3339. JavaScript clients read the zoneless `YYYY-MM-DD HH:MM:SS`
/// form as local time, and strict parsers refuse it. Anything unreadable is passed through.
fn instant(stored: Option<String>) -> Option<String> {
    use chrono::{DateTime, NaiveDate, NaiveDateTime, NaiveTime, SecondsFormat, Utc};
    stored.map(|raw| {
        DateTime::parse_from_rfc3339(&raw)
            .map(|t| t.to_utc())
            .ok()
            .or_else(|| {
                ["%Y-%m-%d %H:%M:%S%.f", "%Y-%m-%dT%H:%M:%S%.f"]
                    .iter()
                    .find_map(|f| NaiveDateTime::parse_from_str(&raw, f).ok())
                    .or_else(|| {
                        NaiveDate::parse_from_str(&raw, "%Y-%m-%d")
                            .ok()
                            .map(|day| day.and_time(NaiveTime::MIN))
                    })
                    .map(|t| t.and_utc())
            })
            .map_or(raw, |t: DateTime<Utc>| {
                t.to_rfc3339_opts(SecondsFormat::AutoSi, true)
            })
    })
}

fn stats(s: &native::Statistics) -> Value {
    let mut result = json!({"episodeFileCount":s.episode_file_count,"episodeCount":s.episode_count,"totalEpisodeCount":s.total_episode_count});
    if let Some(count) = s.season_count {
        result["seasonCount"] = json!(count);
    }
    if let Some(size) = s.size_on_disk {
        result["sizeOnDisk"] = json!(size);
    }
    result
}

/// Canonical sort title (lower-case, leading article stripped) shared with V3 activity sorting.
pub(in crate::v3) fn sort_title(title: &str) -> String {
    titles::sort(title)
}

#[derive(Clone, Copy, Default)]
struct MembershipOptions {
    include_season_images: bool,
    exclude_local_covers: bool,
}

fn cover_extension(remote_url: &str) -> &'static str {
    let path = remote_url
        .split(['?', '#'])
        .next()
        .unwrap_or(remote_url)
        .to_ascii_lowercase();
    if path.ends_with(".png") {
        "png"
    } else if path.ends_with(".gif") {
        "gif"
    } else {
        "jpg"
    }
}

async fn load_artwork_sources(
    tx: &Connection,
    domain: MediaDomain,
    owner_ids: &[i64],
) -> Result<BTreeMap<i64, Vec<(String, String)>>> {
    let mut out: BTreeMap<i64, Vec<(String, String)>> = BTreeMap::new();
    let distinct: Vec<i64> = owner_ids
        .iter()
        .copied()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    if distinct.is_empty() {
        return Ok(out);
    }
    let artwork_domain = match domain {
        MediaDomain::Tv => "series",
        MediaDomain::Movies => "movie",
    };
    let (filter, mut values) = select("owner_id", distinct);
    values.insert(0, Sql::Text(artwork_domain.into()));
    // Clients that take covers by position expect the poster first and the backdrop second.
    let mut rows = tx
        .query(
            &format!(
                "SELECT owner_id,cover_type,remote_url FROM artwork_sources
                 WHERE domain=? AND {filter} ORDER BY owner_id,
                   CASE cover_type WHEN 'poster' THEN 0 WHEN 'fanart' THEN 1 ELSE 2 END,cover_type"
            ),
            values,
        )
        .await?;
    while let Some(row) = rows.next().await? {
        out.entry(row.get::<i64>(0)?)
            .or_default()
            .push((row.get::<String>(1)?, row.get::<String>(2)?));
    }
    Ok(out)
}

async fn load_season_posters(
    tx: &Connection,
    series_ids: &[i64],
) -> Result<BTreeMap<(i64, i64), String>> {
    let mut out = BTreeMap::new();
    if series_ids.is_empty() {
        return Ok(out);
    }
    let (filter, values) = select("series_id", series_ids.to_vec());
    let mut rows = tx
        .query(
            &format!(
                "SELECT series_id,season,url FROM season_posters WHERE {filter} ORDER BY series_id,season"
            ),
            values,
        )
        .await?;
    while let Some(row) = rows.next().await? {
        out.insert(
            (row.get::<i64>(0)?, row.get::<i64>(1)?),
            row.get::<String>(2)?,
        );
    }
    Ok(out)
}

fn build_images(
    app: &Application,
    wire: i32,
    sources: Option<&Vec<(String, String)>>,
    exclude_local_covers: bool,
) -> Value {
    let Some(sources) = sources else {
        return Value::Array(vec![]);
    };
    let prefix = app.prefix();
    let entries = sources
        .iter()
        .map(|(cover_type, remote_url)| {
            let url = if !app.is_tv() && exclude_local_covers {
                remote_url.clone()
            } else {
                let ext = cover_extension(remote_url);
                format!("{prefix}/MediaCover/{wire}/{cover_type}.{ext}")
            };
            json!({"coverType": cover_type, "url": url, "remoteUrl": remote_url})
        })
        .collect();
    Value::Array(entries)
}

pub(super) fn title_kind(app: &Application) -> &'static str {
    if app.is_tv() { "series" } else { "movie" }
}
pub(super) fn file_kind(app: &Application) -> &'static str {
    if app.is_tv() {
        "episodefile"
    } else {
        "moviefile"
    }
}
pub(super) fn file_revision(value: &Value) -> Result<String> {
    let mut normalized = value.clone();
    if let Some(map) = normalized.as_object_mut() {
        map.remove("customFormats");
        map.remove("customFormatScore");
    }
    let bytes = serde_json::to_vec(&normalized).map_err(|_| unavailable())?;
    Ok(crate::api::sha256_hex(&bytes))
}
pub(super) fn title_revision(app: &Application, value: &Value) -> Result<String> {
    let mut snap = serde_json::Map::new();
    for key in [
        "id",
        "title",
        "year",
        "path",
        "monitored",
        "tags",
        "qualityProfileId",
    ] {
        if let Some(v) = value.get(key) {
            snap.insert(key.into(), v.clone());
        }
    }
    if app.is_tv() {
        for key in [
            "tvdbId",
            "seriesType",
            "seasonType",
            "seasonFolder",
            "useSceneNumbering",
            "monitorNewItems",
        ] {
            if let Some(v) = value.get(key) {
                snap.insert(key.into(), v.clone());
            }
        }
        if let Some(seasons) = value.get("seasons").and_then(Value::as_array) {
            let projected: Vec<Value> = seasons
                .iter()
                .map(|s| json!([s.get("seasonNumber"), s.get("monitored")]))
                .collect();
            snap.insert("seasons".into(), Value::Array(projected));
        }
    } else {
        for key in ["tmdbId", "minimumAvailability"] {
            if let Some(v) = value.get(key) {
                snap.insert(key.into(), v.clone());
            }
        }
    }
    let bytes = serde_json::to_vec(&Value::Object(snap)).map_err(|_| unavailable())?;
    Ok(crate::api::sha256_hex(&bytes))
}
pub(super) fn title_edit_lock(domain: MediaDomain, id: i32) -> &'static tokio::sync::Mutex<()> {
    use std::sync::OnceLock;
    static LOCKS: OnceLock<Vec<tokio::sync::Mutex<()>>> = OnceLock::new();
    let locks = LOCKS.get_or_init(|| (0..64).map(|_| tokio::sync::Mutex::new(())).collect());
    let domain_bit = usize::from(matches!(domain, MediaDomain::Movies));
    let idx = ((id as usize).wrapping_mul(2) ^ domain_bit) % locks.len();
    &locks[idx]
}

async fn library(
    State(app): State<Application>,
    path: Option<Path<String>>,
    raw: RawQuery,
) -> Result<(HeaderMap, Json<Value>)> {
    let id = detail(path)?;
    let mut q = Selectors::new(raw)?;
    let mut options = MembershipOptions::default();
    if app.is_tv() {
        options.include_season_images = q.boolean("includeSeasonImages")?;
    } else if id.is_none() {
        options.exclude_local_covers = q.boolean("excludeLocalCovers")?;
    }
    let filter = if let Some(id) = id {
        select("r.id", vec![id.into()])
    } else {
        let (key, column) = if app.is_tv() {
            ("tvdbId", "r.tvdb_id")
        } else {
            ("tmdbId", "m.tmdb_id")
        };
        match q.single(key)? {
            Some(raw) => select(column, vec![positive(&raw)?.into()]),
            None => ("1".into(), vec![]),
        }
    };
    q.finish()?;
    let Json(value) = membership_output_with(&app, filter, id, options).await?;
    let headers = if let Some(key) = id {
        catalog::etag_header(&app, title_kind(&app), key, &title_revision(&app, &value)?)?
    } else {
        HeaderMap::new()
    };
    Ok((headers, Json(value)))
}
pub(super) async fn membership_output(
    app: &Application,
    filter: (String, Vec<Sql>),
    id: Option<i32>,
) -> Result {
    membership_output_with(app, filter, id, MembershipOptions::default()).await
}
async fn membership_output_with(
    app: &Application,
    filter: (String, Vec<Sql>),
    id: Option<i32>,
    options: MembershipOptions,
) -> Result {
    let c = app.db.connect().await?;
    let tx = c.transaction().await?;
    let mut output = Output::default();
    let mut pages = Pages::new();
    while membership_page(&tx, app, &filter, options, &mut pages, &mut output).await? {}
    tx.commit().await?;
    output.finish(id)
}
/// Append one page of titles to `output` and return whether more may follow.
async fn membership_page(
    tx: &Connection,
    app: &Application,
    filter: &(String, Vec<Sql>),
    options: MembershipOptions,
    pages: &mut Pages,
    output: &mut Output,
) -> Result<bool> {
    let items = match native::fetch(
        tx,
        app.domain,
        &filter.0,
        filter.1.clone(),
        "r.id",
        pages.limit as i64,
        pages.offset,
        app.is_tv(),
    )
    .await
    {
        Ok(items) => items,
        Err(error) => return pages.narrow(error).map(|()| true),
    };
    let count = items.len();
    let ids = items.iter().map(|item| item.id).collect::<Vec<_>>();
    // Use the same nearest configured ancestor as the native statistics rollup.
    let mut roots = BTreeMap::new();
    let paths = items
        .iter()
        .map(|item| item.path.as_str())
        .collect::<Vec<_>>();
    let mut rows = tx
        .query(
            &format!(
                "WITH titles AS (SELECT value AS path FROM json_each(?1))
        SELECT t.path,f.path FROM titles t JOIN root_folders f ON f.id=({})",
                native::STATISTICS_ROOT
            ),
            libsql::params![
                serde_json::to_string(&paths).map_err(|_| unavailable())?,
                app.media()
            ],
        )
        .await?;
    while let Some(row) = rows.next().await? {
        roots.insert(row.get::<String>(0)?, row.get::<String>(1)?);
    }
    drop(rows);
    let mut facts = titles::stored(tx, app.domain, ids.clone()).await?;
    let mut airings = if app.is_tv() {
        titles::airings(tx, ids.clone()).await?
    } else {
        BTreeMap::new()
    };
    let owner_ids: Vec<i64> = items
        .iter()
        .filter_map(|item| {
            if app.is_tv() {
                item.tvdb_id
            } else {
                item.tmdb_id
            }
        })
        .collect();
    let artwork = load_artwork_sources(tx, app.domain, &owner_ids).await?;
    let season_posters = if app.is_tv() && options.include_season_images {
        load_season_posters(tx, &ids).await?
    } else {
        BTreeMap::new()
    };
    let mut described =
        titles::described(tx, app, items.iter().map(|item| item.id).collect()).await?;
    let mut movies = BTreeMap::new();
    let mut dates = BTreeMap::new();
    let mut collections = BTreeMap::new();
    if !app.is_tv() && !items.is_empty() {
        let ids = items.iter().map(|item| item.id).collect::<Vec<_>>();
        let (filter, values) = select("m.id", ids.clone());
        let mut rows=tx.query(&format!("SELECT m.id,d.in_cinemas,d.digital_release,d.physical_release,d.original_title,d.overview,d.certification,d.ratings_json,c.id,c.tmdb_id,c.title,
        d.youtube_trailer_id,d.website,d.popularity,d.keywords_json,d.secondary_year,datetime(m.native_last_search_at,'unixepoch')
        FROM movies m JOIN movie_metadata d ON d.id=m.metadata_id
        LEFT JOIN movie_collections c ON c.id=(SELECT min(collection_id) FROM movie_collection_members WHERE metadata_id=d.id) WHERE {filter}"),values).await?;
        while let Some(row) = rows.next().await? {
            if let Some(id) = row.get::<Option<i64>>(8)? {
                collections.insert(row.get::<i64>(0)?,json!({"id":wire_id(id)?,"tmdbId":row.get::<Option<i64>>(9)?.map(wire_id).transpose()?,"title":row.get::<String>(10)?}));
            }
            let keywords = row
                .get::<Option<String>>(14)?
                .map(|v| serde_json::from_str::<Vec<String>>(&v))
                .transpose()
                .map_err(|_| unavailable())?
                .unwrap_or_default();
            let extra = json!({"youTubeTrailerId":row.get::<Option<String>>(11)?,"website":row.get::<Option<String>>(12)?,
            "popularity":row.get::<Option<f64>>(13)?,"keywords":keywords,"secondaryYear":row.get::<Option<i64>>(15)?,
            "lastSearchTime":instant(row.get(16)?)});
            titles::merge(
                described
                    .get_mut(&row.get::<i64>(0)?)
                    .ok_or_else(unavailable)?,
                extra,
            )?;
            dates.insert(
                row.get::<i64>(0)?,
                [
                    row.get::<Option<String>>(1)?,
                    row.get::<Option<String>>(2)?,
                    row.get::<Option<String>>(3)?,
                    row.get::<Option<String>>(4)?,
                    row.get::<Option<String>>(5)?,
                    row.get::<Option<String>>(6)?,
                    row.get::<Option<String>>(7)?,
                ],
            );
        }
        drop(rows);
        let selected = select("f.movie_id", ids);
        for f in file_records(tx, app, selected, true).await? {
            movies.insert(f["movieId"].as_i64().ok_or_else(unavailable)?, f);
        }
    }
    for item in items {
        let s = &item.settings;
        let tags = item
            .tag_ids
            .into_iter()
            .map(wire_id)
            .collect::<Result<Vec<_>>>()?;
        let wire = wire_id(item.id)?;
        let external = if app.is_tv() {
            item.tvdb_id
        } else {
            item.tmdb_id
        };
        let images = build_images(
            app,
            wire,
            external.and_then(|key| artwork.get(&key)),
            options.exclude_local_covers,
        );
        let mut row = json!({"id":wire,"title":item.title,"year":item.year,"path":item.path,"monitored":item.monitored,"tags":tags,"qualityProfileId":s.quality_profile_id.map(wire_id).transpose()?,"added":instant(s.added.clone()),"runtime":item.runtime,"images":images});
        let path = std::path::Path::new(&item.path);
        row["rootFolderPath"] = json!(roots.get(&item.path));
        row[if app.is_tv() { "folder" } else { "folderName" }] =
            json!(path.file_name().and_then(|s| s.to_str()));
        if app.is_tv() {
            row["seasonCount"] = json!(item.statistics.season_count);
        } else {
            row["statistics"] = json!({"movieFileCount":item.statistics.file_count,"sizeOnDisk":item.statistics.size_on_disk});
        }
        let fields = if app.is_tv() {
            let seasons = item
                .seasons
                .unwrap_or_default()
                .into_iter()
                .map(|season| {
                    let mut entry = json!({"seasonNumber":season.number,"monitored":season.monitored,"statistics":stats(&season.statistics)});
                    if let Some(title) = season.title {
                        entry["title"] = json!(title);
                    }
                    if options.include_season_images {
                        let season_images = season_posters
                            .get(&(item.id, season.number))
                            .map(|url| vec![json!({"coverType":"poster","url":url,"remoteUrl":url})])
                            .unwrap_or_default();
                        entry["images"] = Value::Array(season_images);
                    }
                    entry
                })
                .collect::<Vec<_>>();
            // Sonarr always reports a boolean. An unset choice puts nothing in season folders.
            // Writing the reported value back is no change, so it stays unset.
            // Emit compatibility languageProfileId 1 matching /sonarr/api/v3/languageprofile.
            json!({"tvdbId":item.tvdb_id.map(wire_id).transpose()?,"languageProfileId":1,"seriesType":s.series_type,"seasonType":s.season_type.as_deref().unwrap_or("official"),"seasonFolder":s.season_folder.unwrap_or(false),"profileName":s.profile_name,"useSceneNumbering":s.use_scene_numbering,"monitorNewItems":s.monitor_new_items,"seasons":seasons,"statistics":stats(&item.statistics)})
        } else {
            let file = movies.remove(&item.id);
            let [
                cinema,
                digital,
                physical,
                original,
                overview,
                certification,
                ratings,
            ] = dates.remove(&item.id).ok_or_else(unavailable)?;
            let minimum = s
                .minimum_availability
                .as_deref()
                .map(|m| if m == "in_cinemas" { "inCinemas" } else { m });
            let mut fields = json!({"inCinemas":instant(cinema),"digitalRelease":instant(digital),"physicalRelease":instant(physical),"tmdbId":item.tmdb_id.map(wire_id).transpose()?,"imdbId":item.imdb_id,"minimumAvailability":minimum,"isAvailable":item.is_available,"hasFile":file.is_some(),"movieFileId":file.as_ref().map_or(json!(0),|f|f["id"].clone()),"movieFile":file,"sizeOnDisk":item.statistics.size_on_disk,"ratings":v3_ratings(&ratings.as_deref().and_then(crate::metadata::description::parse_ratings).unwrap_or_default())});
            fields["releaseDate"] = fields["digitalRelease"].clone();
            if fields["releaseDate"].is_null() {
                fields["releaseDate"] = fields["physicalRelease"].clone();
            }
            if let Some(collection) = collections.remove(&item.id) {
                fields["collection"] = collection;
            }
            // Radarr omits unknown descriptive facts rather than sending null.
            for (key, value) in [
                ("originalTitle", original),
                ("overview", overview),
                ("certification", certification),
            ] {
                if let Some(value) = value {
                    fields[key] = json!(value);
                }
            }
            fields
        };
        titles::merge(&mut row, fields)?;
        if let Some(poster) = row["images"]
            .as_array()
            .and_then(|images| images.iter().find(|img| img["coverType"] == "poster"))
        {
            row["remotePoster"] = poster["remoteUrl"].clone();
        }
        let known = facts.remove(&item.id).ok_or_else(unavailable)?;
        titles::merge(&mut row, titles::facts(app.domain, &known)?)?;
        titles::merge(
            &mut row,
            described.remove(&item.id).ok_or_else(unavailable)?,
        )?;
        titles::merge(&mut row, titles::forms(app.domain, &item.title, external))?;
        if app.is_tv() {
            row["language"] = row["originalLanguage"]["name"].clone();
            row["imdbId"] = json!(known.imdb_id);
            let around = airings.remove(&item.id);
            titles::merge(
                &mut row,
                around.unwrap_or_else(|| {
                    json!({"firstAired":null,"lastAired":null,"previousAiring":null,"nextAiring":null})
                }),
            )?;
        }
        output.push(row)?;
    }
    Ok(pages.advance(count))
}

/// Radarr `Ratings`: one `{votes,value,type}` child per known source; unknown sources are not
/// part of that resource and are left out.
pub(super) fn v3_ratings(ratings: &[crate::metadata::MovieRating]) -> Value {
    let mut out = serde_json::Map::new();
    for r in ratings {
        let key = match r.source.as_str() {
            "imdb" => "imdb",
            "tmdb" => "tmdb",
            "metacritic" => "metacritic",
            "rotten_tomatoes" => "rottenTomatoes",
            "trakt" => "trakt",
            _ => continue,
        };
        out.insert(
            key.into(),
            json!({"votes":r.votes,"value":r.value,"type":r.rating_type.as_deref().unwrap_or("user")}),
        );
    }
    Value::Object(out)
}

pub(super) async fn episode(
    State(app): State<Application>,
    path: Option<Path<String>>,
    raw: RawQuery,
) -> Result {
    let id = detail(path)?;
    let mut q = Selectors::new(raw)?;
    let mut includes = episodes::Includes {
        include_series: q.boolean("includeSeries")? || id.is_some(),
        ..Default::default()
    };
    let (filter, values) = if let Some(id) = id {
        includes.include_images = true;
        includes.include_episode_file = true;
        select("e.id", vec![id.into()])
    } else {
        includes.include_images = q.boolean("includeImages")?;
        includes.include_episode_file = q.boolean("includeEpisodeFile")?;
        if let Some(series) = q.single("seriesId")? {
            let mut filter = select("e.series_id", vec![positive(&series)?.into()]);
            if let Some(raw) = q.single("seasonNumber")? {
                let season = raw.parse::<u32>().map_err(|_| invalid())?;
                if season > i32::MAX as u32 {
                    return Err(invalid());
                }
                filter.0.push_str(" AND e.season=?");
                filter.1.push(Sql::Integer(season.into()));
            }
            filter
        } else if let Some(ids) = q.ids("episodeIds")? {
            select("e.id", ids)
        } else if let Some(raw) = q.single("episodeFileId")? {
            select("e.episode_file_id", vec![positive(&raw)?.into()])
        } else {
            return Err(invalid());
        }
    };
    q.finish()?;
    episode_records(&app, (filter, values), includes, id).await
}

async fn episode_records(
    app: &Application,
    (filter, values): (String, Vec<Sql>),
    mut includes: episodes::Includes,
    id: Option<i32>,
) -> Result {
    // Use the full V3 resources instead of fetching the smaller native projections too.
    let include_series = std::mem::take(&mut includes.include_series);
    let include_file = std::mem::take(&mut includes.include_episode_file);
    let c = app.db.connect().await?;
    let tx = c.transaction().await?;
    let mut output = Output::default();
    let mut pages = Pages::new();
    loop {
        let (limit, offset) = (pages.limit as i64, pages.offset);
        let episodes = match episodes::fetch(
            &tx,
            &filter,
            values.clone(),
            limit,
            offset,
            false,
            &includes,
        )
        .await
        {
            Ok(episodes) => episodes,
            Err(error) => {
                pages.narrow(error)?;
                continue;
            }
        };
        let count = episodes.len();
        let mut by_id = BTreeMap::new();
        if include_file {
            let ids = episodes
                .iter()
                .filter_map(|e| e.episode_file_id)
                .collect::<BTreeSet<_>>();
            if !ids.is_empty() {
                for f in
                    file_records(&tx, app, select("f.id", ids.into_iter().collect()), true).await?
                {
                    by_id.insert(f["id"].as_i64().ok_or_else(unavailable)?, f);
                }
            }
        }
        let mut series = BTreeMap::new();
        if include_series && !episodes.is_empty() {
            let ids = episodes
                .iter()
                .map(|e| e.series_id)
                .collect::<BTreeSet<_>>();
            let filter = select("r.id", ids.into_iter().collect());
            let mut parents = Output::default();
            let mut parent_pages = Pages::new();
            while membership_page(
                &tx,
                app,
                &filter,
                MembershipOptions::default(),
                &mut parent_pages,
                &mut parents,
            )
            .await?
            {}
            for parent in parents.items {
                series.insert(parent["id"].as_i64().ok_or_else(unavailable)?, parent);
            }
        }
        episode_output(
            episodes,
            by_id,
            include_series.then_some(series),
            id.is_some(),
            &mut output,
        )?;
        if !pages.advance(count) {
            break;
        }
    }
    tx.commit().await?;
    output.finish(id)
}
fn episode_output(
    episodes: Vec<episodes::Episode>,
    by_id: BTreeMap<i64, Value>,
    series: Option<BTreeMap<i64, Value>>,
    detail: bool,
    output: &mut Output,
) -> Result<()> {
    for e in episodes {
        let series_id = wire_id(e.series_id)?;
        let file_id = wire_id(e.episode_file_id.unwrap_or(0))?;
        let mut row = json!({"id":wire_id(e.id)?,"seriesId":series_id,"seasonNumber":e.season,"episodeNumber":e.number,"title":e.title,
            "monitored":e.monitored,"hasFile":e.has_file,"episodeFileId":file_id,"episodeFile":by_id.get(&i64::from(file_id)),
            "tvdbId":e.tvdb_id.map(wire_id).transpose()?,"airDate":e.air_date,"airDateUtc":instant(e.air_date_utc),"lastSearchTime":instant(e.last_search_time),
            "runtime":e.runtime,"finaleType":e.finale_type,"overview":e.overview,"absoluteEpisodeNumber":e.absolute_episode_number,
            "sceneAbsoluteEpisodeNumber":e.scene_absolute_episode_number,"sceneEpisodeNumber":e.scene_episode_number,
            "sceneSeasonNumber":e.scene_season_number,"unverifiedSceneNumbering":e.unverified_scene_numbering,"images":e.images});
        if let Some(parents) = &series {
            row["series"] = parents.get(&e.series_id).ok_or_else(unavailable)?.clone();
        }
        if detail {
            if row["images"].is_null() {
                row["images"] = json!([]);
            }
            row.as_object_mut()
                .ok_or_else(unavailable)?
                .retain(|key, value| key == "episodeFile" || !value.is_null());
            output.push_prepared(row, MAX_ITEMS)?;
        } else {
            output.push(row)?;
        }
    }
    Ok(())
}

async fn file(
    State(app): State<Application>,
    path: Option<Path<String>>,
    raw: RawQuery,
) -> Result<(HeaderMap, Json<Value>)> {
    let id = detail(path)?;
    let mut q = Selectors::new(raw)?;
    let selected = if let Some(id) = id {
        select("f.id", vec![id.into()])
    } else if app.is_tv() {
        if let Some(raw) = q.single("seriesId")? {
            select("f.series_id", vec![positive(&raw)?.into()])
        } else {
            select("f.id", q.ids("episodeFileIds")?.ok_or_else(invalid)?)
        }
    } else if let Some(ids) = q.ids("movieId")? {
        select("f.movie_id", ids)
    } else {
        select("f.id", q.ids("movieFileIds")?.ok_or_else(invalid)?)
    };
    q.finish()?;
    let c = app.db.connect().await?;
    let tx = c.transaction().await?;
    let items = file_records(&tx, &app, selected, true).await?;
    tx.commit().await?;
    let Json(value) = Output { items, bytes: 0 }.finish(id)?;
    let headers = if let Some(key) = id {
        catalog::etag_header(&app, file_kind(&app), key, &file_revision(&value)?)?
    } else {
        HeaderMap::new()
    };
    Ok((headers, Json(value)))
}

fn language(domain: MediaDomain, id: i32) -> Result<Value> {
    let (_, name) = language_choices(domain)
        .into_iter()
        .find(|(key, _)| *key == id)
        .ok_or_else(unavailable)?;
    Ok(json!({"id":id,"name":name,"nameLower":name.to_lowercase()}))
}
fn quality(catalog: &[qualities::Definition], id: i64) -> Result<&qualities::Quality> {
    catalog
        .iter()
        .find(|q| q.quality.id == id)
        .map(|d| &d.quality)
        .ok_or_else(unavailable)
}
/// The files a bulk edit changed, in the same shape as the file resource.
pub(super) async fn file_rows(app: &Application, ids: Vec<i64>) -> Result {
    if ids.is_empty() {
        return Ok(Json(Value::Array(Vec::new())));
    }
    let c = app.db.connect().await?;
    let tx = c.transaction().await?;
    let items = file_records(&tx, app, select("f.id", ids), true).await?;
    tx.commit().await?;
    Ok(Json(Value::Array(items)))
}
async fn file_records(
    tx: &Connection,
    app: &Application,
    (filter, values): (String, Vec<Sql>),
    scored: bool,
) -> Result<Vec<Value>> {
    let domain = files::domain(app.media()).map_err(|_| unavailable())?;
    let catalog = qualities::fetch(tx, app.media(), false)
        .await
        .map_err(|_| unavailable())?;
    let mut out = Output::default();
    let mut pages = Pages::new();
    loop {
        let (limit, offset) = (pages.limit as i64, pages.offset);
        let records = match files::fetch(tx, domain, &filter, values.clone(), limit, offset).await {
            Ok(records) => records,
            Err(error) => {
                pages.narrow(error)?;
                continue;
            }
        };
        let count = records.len();
        // Regex matching never runs inside a writer transaction.
        let facts = if scored {
            custom_format_facts(tx, app, &records).await?
        } else {
            BTreeMap::new()
        };
        file_output(app.domain, &catalog, records, &facts, &mut out)?;
        if !pages.advance(count) {
            break;
        }
    }
    Ok(out.items)
}
/// The V3 media info uses the reference's camelCase names.
fn camel_case(value: Value) -> Value {
    match value {
        Value::Object(map) => Value::Object(
            map.into_iter()
                .map(|(key, value)| (camel_key(&key), camel_case(value)))
                .collect(),
        ),
        Value::Array(items) => Value::Array(items.into_iter().map(camel_case).collect()),
        other => other,
    }
}

fn camel_key(key: &str) -> String {
    let mut out = String::with_capacity(key.len());
    let mut upper = false;
    for ch in key.chars() {
        if ch == '_' {
            upper = true;
            continue;
        }
        if upper {
            out.extend(ch.to_uppercase());
            upper = false;
        } else {
            out.push(ch);
        }
    }
    out
}

/// Custom format facts for the files a client reads. The native detail
/// endpoint scores one file at a time; the same evidence decides a list.
async fn custom_format_facts(
    tx: &Connection,
    app: &Application,
    records: &[files::FileResource],
) -> Result<BTreeMap<i64, (Vec<Value>, i64)>> {
    let mut out = BTreeMap::new();
    if records.is_empty() {
        return Ok(out);
    }
    let formats = crate::custom_formats::catalog(tx, app.domain)
        .await
        .map_err(|_| unavailable())?;
    if formats.is_empty() {
        return Ok(out);
    }
    let mut owners: BTreeMap<i64, (Option<i64>, Option<i64>)> = BTreeMap::new();
    for record in records {
        let (owner, sql) = match record {
            files::FileResource::Tv(tv) => (
                tv.series_id,
                "SELECT l.quality_profile_id,s.original_language FROM library_settings l JOIN series s ON s.id=l.series_id WHERE l.media_type='tv' AND s.id=?",
            ),
            files::FileResource::Movies(movie) => (
                movie.movie_id,
                "SELECT l.quality_profile_id,d.original_language FROM library_settings l JOIN movies m ON m.id=l.movie_id JOIN movie_metadata d ON d.id=m.metadata_id WHERE l.media_type='movies' AND m.id=?",
            ),
        };
        if owners.contains_key(&owner) {
            continue;
        }
        let row = tx
            .query(sql, [owner])
            .await
            .map_err(|_| unavailable())?
            .next()
            .await
            .map_err(|_| unavailable())?;
        let (profile, language) = match row {
            Some(row) => (
                row.get::<Option<i64>>(0).map_err(|_| unavailable())?,
                row.get::<Option<i64>>(1).map_err(|_| unavailable())?,
            ),
            None => (None, None),
        };
        owners.insert(owner, (profile, language));
    }
    for record in records {
        let (file_id, owner) = match record {
            files::FileResource::Tv(tv) => (tv.core.id, tv.series_id),
            files::FileResource::Movies(movie) => (movie.core.id, movie.movie_id),
        };
        let (profile, language) = owners.get(&owner).copied().unwrap_or((None, None));
        let items = match profile {
            Some(id) => crate::quality_profiles::fetch_policy(tx, app.media(), id)
                .await
                .map_err(|_| unavailable())?
                .map(|policy| policy.format_items)
                .unwrap_or_default(),
            None => Vec::new(),
        };
        let evidence = crate::custom_formats::existing(tx, app.domain, file_id)
            .await
            .map_err(|_| unavailable())?;
        let score =
            crate::custom_formats::score(&formats, app.domain, evidence, language, items, false)
                .await
                .map_err(|_| unavailable())?;
        let matched = score
            .format_ids
            .iter()
            .filter_map(|id| formats.iter().find(|format| format.id == *id))
            .map(|format| json!({"id":format.id,"name":format.definition.name}))
            .collect::<Vec<_>>();
        out.insert(file_id, (matched, score.score));
    }
    Ok(out)
}

fn file_output(
    domain: MediaDomain,
    catalog: &[qualities::Definition],
    records: Vec<files::FileResource>,
    facts: &BTreeMap<i64, (Vec<Value>, i64)>,
    out: &mut Output,
) -> Result<()> {
    for record in records {
        let (f, mut row) = match record {
            files::FileResource::Tv(tv) => (
                tv.core,
                json!({"seriesId":wire_id(tv.series_id)?,"seasonNumber":tv.season_number,"releaseType":tv.release_type}),
            ),
            files::FileResource::Movies(movie) => (
                movie.core,
                json!({"movieId":wire_id(movie.movie_id)?,"edition":movie.edition,"originalFilePath":movie.original_file_path}),
            ),
        };
        row["id"] = json!(wire_id(f.id)?);
        row["path"] = json!(f.path);
        row["relativePath"] = json!(f.relative_path);
        row["size"] = json!(f.size);
        row["dateAdded"] = json!(instant(f.date_added));
        row["releaseGroup"] = json!(f.release_group);
        row["qualityCutoffNotMet"] = json!(f.quality_cutoff_not_met);
        row["sceneName"] = json!(f.scene_name);
        row["indexerFlags"] = json!(f.indexer_flags.unwrap_or(0));
        row["mediaInfo"] = match &f.media_info {
            Some(info) => {
                let mut media = camel_case(serde_json::to_value(info).map_err(|_| unavailable())?);
                // Imported probes may have a stream format but no formatted codec label.
                for (codec, format) in
                    [("videoCodec", "videoFormat"), ("audioCodec", "audioFormat")]
                {
                    if media[codec].is_null() {
                        media[codec] = media[format].clone();
                    }
                }
                media
            }
            None => Value::Null,
        };
        let (formats, score) = facts.get(&f.id).cloned().unwrap_or_default();
        row["customFormats"] = Value::Array(formats);
        row["customFormatScore"] = json!(score);
        if let Some(languages) = f.languages {
            row["languages"] = Value::Array(
                languages
                    .into_iter()
                    .map(|id| language(domain, wire_id(id)?))
                    .collect::<Result<Vec<_>>>()?,
            );
        }
        if let Some(q) = f.quality {
            let mut model = json!({"quality":quality(catalog,q.quality_id)?});
            if let Some(rev) = q.revision {
                model["revision"] =
                    json!({"version":rev.version,"real":rev.real,"isRepack":rev.is_repack});
            }
            row["quality"] = model;
        }
        out.push(row)?;
    }
    Ok(())
}

pub(super) fn writes(domain: MediaDomain) -> Vec<(&'static str, &'static str)> {
    let mut methods = match domain {
        MediaDomain::Tv => vec![
            ("POST", "/api/v3/seasonpass"),
            ("POST", "/api/v3/series"),
            ("POST", "/api/v3/series/import"),
            ("PUT", "/api/v3/series"),
            ("PUT", "/api/v3/series/{id}"),
            ("PUT", "/api/v3/series/editor"),
            ("DELETE", "/api/v3/series/editor"),
            ("DELETE", "/api/v3/series/{id}"),
            ("PUT", "/api/v3/episode/{id}"),
            ("PUT", "/api/v3/episodefile/{id}"),
            ("DELETE", "/api/v3/episodefile/{id}"),
            ("PUT", "/api/v3/episodefile/bulk"),
            ("DELETE", "/api/v3/episodefile/bulk"),
            ("PUT", "/api/v3/episodefile/editor"),
            ("PUT", "/api/v3/episode/monitor"),
        ],
        MediaDomain::Movies => vec![
            ("PUT", "/api/v3/collection"),
            ("PUT", "/api/v3/collection/{id}"),
            ("POST", "/api/v3/movie"),
            ("POST", "/api/v3/movie/import"),
            ("PUT", "/api/v3/movie"),
            ("PUT", "/api/v3/movie/{id}"),
            ("PUT", "/api/v3/moviefile/{id}"),
            ("DELETE", "/api/v3/moviefile/{id}"),
            ("PUT", "/api/v3/moviefile/bulk"),
            ("DELETE", "/api/v3/moviefile/bulk"),
            ("PUT", "/api/v3/moviefile/editor"),
            ("PUT", "/api/v3/movie/editor"),
            ("DELETE", "/api/v3/movie/editor"),
            ("DELETE", "/api/v3/movie/{id}"),
        ],
    };
    methods.extend([
        ("POST", "/api/v3/manualimport"),
        ("POST", "/api/v3/rootfolder"),
        ("DELETE", "/api/v3/rootfolder/{id}"),
    ]);
    methods
}
pub(super) fn write_only(path: &str) -> bool {
    matches!(
        path,
        "/api/v3/seasonpass"
            | "/api/v3/episodefile/bulk"
            | "/api/v3/episodefile/editor"
            | "/api/v3/moviefile/bulk"
            | "/api/v3/moviefile/editor"
            | "/api/v3/episode/monitor"
            | "/api/v3/series/import"
            | "/api/v3/series/editor"
            | "/api/v3/movie/import"
            | "/api/v3/movie/editor"
    )
}

type Body = std::result::Result<
    Json<serde_json::Map<String, Value>>,
    axum::extract::rejection::JsonRejection,
>;
type Fields = serde_json::Map<String, Value>;
fn body(input: Body) -> Result<Fields> {
    input.map(|Json(map)| map).map_err(Failure::json)
}
fn unsupported(fields: &Fields) -> Failure {
    Failure::unknown("field", fields.keys())
}
fn id_field(value: Value) -> Result<i64> {
    let id = value.as_i64().ok_or_else(invalid)?;
    if !(1..=i64::from(i32::MAX)).contains(&id) {
        return Err(invalid());
    }
    Ok(id)
}
fn id_list(value: Value) -> Result<Vec<i64>> {
    let ids = value.as_array().ok_or_else(invalid)?;
    if ids.len() > MAX_SELECTORS {
        return Err(invalid());
    }
    ids.iter().cloned().map(id_field).collect()
}

pub(super) async fn create_root(
    State(app): State<Application>,
    input: Body,
) -> Result<(StatusCode, Json<Value>)> {
    let mut fields = body(input)?;
    if fields.remove("id").is_some_and(|id| id != 0) {
        return Err(invalid());
    }
    let path = fields.remove("path");
    if !fields.is_empty() {
        return Err(unsupported(&fields));
    }
    let Some(Value::String(path)) = path else {
        return Err(invalid().on("Path"));
    };
    let input = crate::root_folders::RootInput { path };
    let root = crate::root_folders::add_for_client(&app.db, app.domain, input)
        .await
        .map_err(|error| Failure::native(error).on("Path"))?;
    Ok((StatusCode::CREATED, Json(system::root_item(root)?)))
}
pub(super) async fn delete_root(
    State(app): State<Application>,
    Path(raw): Path<String>,
) -> Result<StatusCode> {
    crate::root_folders::remove_for_client(app.db, app.domain, positive(&raw)?)
        .await
        .map_err(Failure::native)?;
    Ok(StatusCode::OK)
}

fn settings(mut fields: Fields, editor: bool) -> Result<native::Patch> {
    let mut patch = Fields::new();
    for (wire, key) in [
        ("monitored", "monitored"),
        ("seriesType", "series_type"),
        ("seasonFolder", "season_folder"),
        ("useSceneNumbering", "use_scene_numbering"),
        ("monitorNewItems", "monitor_new_items"),
        ("minimumAvailability", "minimum_availability"),
    ] {
        if let Some(mut value) = fields.remove(wire) {
            if value.is_null() {
                return Err(invalid());
            }
            if wire == "minimumAvailability" && value == "inCinemas" {
                value = json!("in_cinemas");
            }
            patch.insert(key.into(), value);
        }
    }
    if let Some(value) = fields.remove("seasonType") {
        match value {
            Value::Null => {}
            Value::String(order) if crate::metadata::valid_order(&order) => {
                patch.insert("season_type".into(), Value::String(order));
            }
            _ => return Err(invalid().on("seasonType")),
        }
    }
    if let Some(value) = fields.remove("qualityProfileId") {
        patch.insert("quality_profile_id".into(), json!(id_field(value)?));
    }
    if let Some(value) = fields.remove("tags") {
        let mode = if editor {
            fields.remove("applyTags").unwrap_or_else(|| json!("add"))
        } else {
            json!("replace")
        };
        patch.insert("tags".into(), json!({"mode":mode,"ids":id_list(value)?}));
    }
    if !editor && let Some(seasons) = fields.remove("seasons") {
        let mut mapped = vec![];
        for season in seasons.as_array().ok_or_else(invalid)? {
            let mut item = season.as_object().ok_or_else(invalid)?.clone();
            let number = item.remove("seasonNumber").ok_or_else(invalid)?;
            let monitored = item.remove("monitored").ok_or_else(invalid)?;
            item.remove("statistics");
            item.remove("images");
            if !item.is_empty() {
                return Err(invalid());
            }
            mapped.push(json!({"number":number,"monitored":monitored}));
        }
        patch.insert("seasons".into(), Value::Array(mapped));
    }
    if !fields.is_empty() {
        return Err(unsupported(&fields));
    }
    if patch.is_empty() {
        return Err(invalid());
    }
    serde_json::from_value(Value::Object(patch)).map_err(Failure::value)
}

/// Resource fields clients echo from a lookup. The catalog supplies the facts and the server
/// computes the rest, so a submitted value never has an effect.
const READ_ONLY: [&str; 24] = [
    "added",
    "alternateTitles",
    "certification",
    "cleanTitle",
    "folder",
    "genres",
    "images",
    "keywords",
    // Both profile fields come from older API versions.
    "languageProfileId",
    "lastSearchTime",
    "originalLanguage",
    "originalTitle",
    "overview",
    "popularity",
    "profileId",
    "profileName",
    "ratings",
    "remotePoster",
    "runtime",
    "sortTitle",
    "statistics",
    "status",
    "titleSlug",
    "website",
];
const TV_V4_ECHOED: [&str; 6] = [
    "cleanOriginalTitle",
    "folders",
    "isExisting",
    "language",
    "pendingPath",
    "translations",
];
const TV_READ_ONLY: [&str; 15] = [
    "airTime",
    "aniListIds",
    "ended",
    "episodesChanged",
    "firstAired",
    "lastAired",
    "malIds",
    "network",
    "nextAiring",
    "previousAiring",
    "tmdbId",
    "tvMazeId",
    "tvRageId",
    "seasonCount",
    "seasonTypes",
];
const MOVIE_READ_ONLY: [&str; 16] = [
    "collection",
    "digitalRelease",
    "folderName",
    "hasFile",
    "inCinemas",
    "isAvailable",
    "movieFile",
    "movieFileId",
    "physicalRelease",
    "physicalReleaseNote",
    "releaseDate",
    "secondaryYear",
    "secondaryYearSourceId",
    "sizeOnDisk",
    "studio",
    "youTubeTrailerId",
];

fn drop_read_only(app: &Application, fields: &mut Fields) -> Result<()> {
    let own: &[&str] = if app.is_tv() {
        &TV_READ_ONLY
    } else {
        &MOVIE_READ_ONLY
    };
    for key in READ_ONLY.iter().chain(own) {
        fields.remove(*key);
    }
    if app.is_tv() {
        for key in TV_V4_ECHOED {
            fields.remove(key);
        }
    }
    Ok(())
}

/// A title to add. `under_root` marks a path that is only the root folder.
struct Addition {
    request: native::Create,
    external: i64,
    under_root: bool,
    options: lookup::AddOptions,
}

fn create_input(app: &Application, mut fields: Fields, provider: bool) -> Result<Addition> {
    let refuse = |property: &str, message: &str| {
        Failure::because(
            StatusCode::BAD_REQUEST,
            "invalid_field",
            message,
            Some(property),
        )
    };
    drop_read_only(app, &mut fields)?;
    if fields.remove("id").is_some_and(|value| value != 0) {
        return Err(refuse("id", "A new title cannot have an id"));
    }
    let mut text = |key: &str| match fields.remove(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(value)) => Ok(Some(value)),
        Some(_) => Err(refuse(key, "Expected text")),
    };
    let path = text("path")?.filter(|path| !path.trim().is_empty());
    let root = text("rootFolderPath")?.filter(|path| !path.trim().is_empty());
    let title = text("title")?;
    let imdb_id = text("imdbId")?.filter(|id| !id.is_empty());
    let (path, under_root) = match (path, root) {
        (Some(path), _) => (path, false),
        // Only the catalog names the folder, so a declaration without a provider needs a path.
        (None, Some(root)) if provider => (root, true),
        _ => {
            return Err(refuse(
                if provider { "rootFolderPath" } else { "path" },
                "Send the root folder or the full path of the title",
            ));
        }
    };
    let year = match fields.remove("year") {
        None | Some(Value::Null) => None,
        // Upstream sends 0 for a title without a known year.
        Some(value) => Some(
            value
                .as_i64()
                .ok_or_else(|| refuse("year", "Expected a year"))?,
        )
        .filter(|year| *year != 0),
    };
    let key = if app.is_tv() { "tvdbId" } else { "tmdbId" };
    let external = id_field(
        fields
            .remove(key)
            .ok_or_else(|| refuse(key, "This id is required"))?,
    )?;
    if !fields.contains_key("qualityProfileId") {
        return Err(refuse("qualityProfileId", "A quality profile is required"));
    }
    let options = if provider {
        fields.remove("addOptions")
    } else {
        None
    };
    let mut patch = settings(fields, false)?;
    let options = match options {
        Some(options) => lookup::add_options(app, options, &mut patch)?,
        None => lookup::AddOptions::default(),
    };
    Ok(Addition {
        request: native::Create {
            path,
            title,
            year,
            tvdb_id: app.is_tv().then_some(external),
            tmdb_id: (!app.is_tv()).then_some(external),
            imdb_id,
            metadata_id: None,
            settings: patch,
        },
        external,
        under_root,
        options,
    })
}

/// Refuse a known duplicate and an unknown root folder before asking the catalog, with the
/// messages the pinned clients show to people.
async fn check_addition(app: &Application, addition: &mut Addition) -> Result<()> {
    let c = app.db.connect().await?;
    let (sql, code, message, property) = if app.is_tv() {
        (
            "SELECT 1 FROM series WHERE tvdb_id=?",
            "SeriesExistsValidator",
            "This series has already been added",
            "tvdbId",
        )
    } else {
        (
            "SELECT 1 FROM movies m JOIN movie_metadata d ON d.id=m.metadata_id WHERE d.tmdb_id=?",
            "MovieExistsValidator",
            "This movie has already been added",
            "tmdbId",
        )
    };
    let known = c.query(sql, [addition.external]).await?.next().await?;
    if known.is_some() {
        return Err(Failure::because(
            StatusCode::BAD_REQUEST,
            code,
            message,
            Some(property),
        ));
    }
    if addition.under_root {
        addition.request.path = c
            .query(
                "SELECT path FROM root_folders WHERE media_type=?1 AND rtrim(path,'/')=rtrim(?2,'/')",
                libsql::params![app.media(), addition.request.path.trim()],
            )
            .await?
            .next()
            .await?
            .ok_or_else(|| {
                Failure::because(
                    StatusCode::BAD_REQUEST,
                    "RootFolderExistsValidator",
                    "Root folder does not exist",
                    Some("rootFolderPath"),
                )
            })?
            .get(0)?;
    }
    Ok(())
}

async fn import_memberships(
    State(app): State<Application>,
    raw: RawQuery,
    input: std::result::Result<Json<Vec<Fields>>, axum::extract::rejection::JsonRejection>,
) -> Result {
    Selectors::new(raw)?.finish()?;
    let Json(rows) = input.map_err(Failure::json)?;
    if rows.is_empty() || rows.len() > MAX_SELECTORS {
        return Err(invalid());
    }
    let requests = rows
        .into_iter()
        .map(|row| create_input(&app, row, false).map(|added| added.request))
        .collect::<Result<Vec<_>>>()?;
    let items = native::import_memberships(&app.db, app.domain, requests, i64::from(i32::MAX))
        .await
        .map_err(Failure::native)?;
    membership_output(
        &app,
        select("r.id", items.into_iter().map(|item| item.id).collect()),
        None,
    )
    .await
}

async fn add(
    State(app): State<Application>,
    client: lookup::Client,
    searches: Option<axum::Extension<crate::providers::RefreshClient>>,
    raw: RawQuery,
    headers: HeaderMap,
    input: Body,
) -> Result<(StatusCode, HeaderMap, Json<Value>)> {
    Selectors::new(raw)?.finish()?;
    catalog::reject_if_match_on_create(&headers)?;
    let mut addition = create_input(&app, body(input)?, client.is_some())?;
    check_addition(&app, &mut addition).await?;
    let Addition {
        request,
        external,
        under_root,
        options,
    } = addition;
    let searches = match searches.filter(|client| client.0.matches_database(&app.db)) {
        // Say so before saving anything: this router has nothing to search with.
        None if options.search => return Err(unavailable()),
        client => client.filter(|_| options.search),
    };
    let item = if let Some(axum::Extension(client)) = client {
        let selection = native::CatalogSelection {
            max_id: i64::from(i32::MAX),
            under_root,
            collection: options.collection,
        };
        native::add_selected(
            &app.db,
            &client,
            app.domain,
            external,
            request.path,
            request.settings,
            selection,
        )
        .await
        .map_err(Failure::native)?
    } else {
        // The isolated declaration-only router has no provider. A provider
        // failure on a mounted router never falls back to this path.
        native::add_membership(&app.db, app.domain, request, i64::from(i32::MAX))
            .await
            .map_err(Failure::native)?
    };
    if let Some(axum::Extension(client)) = searches {
        lookup::search_added(&app, &client, item.id).await;
    }
    let wire = wire_id(item.id)?;
    let row = membership_output(&app, select("r.id", vec![item.id]), Some(wire)).await?;
    let out_headers =
        catalog::etag_header(&app, title_kind(&app), wire, &title_revision(&app, &row.0)?)?;
    Ok((StatusCode::CREATED, out_headers, row))
}

async fn change_folder(
    app: &Application,
    ids: Vec<i64>,
    target: Value,
    single: bool,
    move_files: bool,
    fields: Fields,
) -> Result<()> {
    let target = target.as_str().ok_or_else(invalid)?;
    let (root, name) = if single {
        let (root, name) = target.rsplit_once('/').ok_or_else(invalid)?;
        (root, Some(name.to_owned()))
    } else {
        (target, None)
    };
    let patch = (!fields.is_empty())
        .then(|| settings(fields, !single))
        .transpose()?;
    native::moves::change_folder(
        app.db.clone(),
        app.domain,
        ids,
        root,
        name,
        move_files,
        patch,
    )
    .await
    .map_err(|e| Failure::because(e.0, e.1, e.2, None))
}

async fn edit(
    State(app): State<Application>,
    path: Option<Path<String>>,
    raw: RawQuery,
    headers: HeaderMap,
    input: Body,
) -> Result<(StatusCode, HeaderMap, Json<Value>)> {
    let id = detail(path)?;
    let mut q = Selectors::new(raw)?;
    let move_files = q.boolean("moveFiles")?;
    q.finish()?;
    let mut fields = body(input)?;
    if fields.is_empty() {
        return Err(invalid());
    }
    let supplied_revision = match fields.remove("revision") {
        None | Some(Value::Null) => None,
        Some(Value::String(rev)) if !rev.is_empty() => Some(rev),
        Some(_) => return Err(invalid()),
    };
    // Request managers update a title without naming it in the path.
    let id = match id {
        Some(id) => id,
        None => wire_id(id_field(fields.get("id").cloned().unwrap_or_default())?)?,
    };
    let _guard = title_edit_lock(app.domain, id).lock().await;
    let current = membership_output(&app, select("r.id", vec![id.into()]), Some(id))
        .await?
        .0;
    let current_rev = title_revision(&app, &current)?;
    let expected_etag = catalog::entity_etag(&app, title_kind(&app), id, &current_rev)?;
    catalog::check_if_match(&headers, &expected_etag)?;
    if supplied_revision
        .as_deref()
        .is_some_and(|rev| rev != current_rev)
    {
        return Err(Failure::conflict(
            "The title changed since it was read; reload it and try again",
        ));
    }
    // Permit a client to PUT a retrieved resource, without treating changes to
    // identities, titles or unknown fields as successful.
    // An unset season-folder choice reads as false. A whole resource written back leaves it unset;
    // a partial body names only what it changes, so false there is a choice.
    let partial = !fields.contains_key("title");
    fields
        .retain(|key, value| current.get(key) != Some(value) || (partial && key == "seasonFolder"));
    // A lookup fills in facts the library does not have. They are not an attempt to change one.
    for key in ["imdbId", "year"] {
        if current.get(key).is_none() {
            fields.remove(key);
        }
    }
    // Clients also send a lookup or an addition back as the update, and airing times move between
    // a read and a write. Catalog facts in the body are therefore ignored, as they are upstream.
    drop_read_only(&app, &mut fields)?;
    fields.remove("rootFolderPath");
    fields.remove("addOptions");
    if let Some(path) = fields.remove("path") {
        change_folder(&app, vec![id.into()], path, true, move_files, fields).await?;
    } else if move_files {
        return Err(invalid());
    } else if !fields.is_empty() {
        let patch = settings(fields, false)?;
        native::edit_memberships(app.db.clone(), app.domain, &[id.into()], &patch)
            .await
            .map_err(Failure::native)?;
    }
    let updated = membership_output(&app, select("r.id", vec![id.into()]), Some(id)).await?;
    let out_headers = catalog::etag_header(
        &app,
        title_kind(&app),
        id,
        &title_revision(&app, &updated.0)?,
    )?;
    Ok((StatusCode::ACCEPTED, out_headers, updated))
}
async fn edit_many(
    State(app): State<Application>,
    raw: RawQuery,
    input: Body,
) -> Result<(StatusCode, Json<Value>)> {
    Selectors::new(raw)?.finish()?;
    let mut fields = body(input)?;
    if app.is_tv() {
        for key in TV_V4_ECHOED {
            fields.remove(key);
        }
    }
    let move_files = match fields.remove("moveFiles") {
        None => false,
        Some(v) => v.as_bool().ok_or_else(invalid)?,
    };
    let key = if app.is_tv() { "seriesIds" } else { "movieIds" };
    let Some(Value::Array(values)) = fields.remove(key) else {
        return Err(invalid());
    };
    // Bound the write transaction and the parameter list used for the response.
    if values.is_empty() || values.len() > 2_000 {
        return Err(invalid());
    }
    let ids = values
        .into_iter()
        .map(id_field)
        .collect::<Result<Vec<_>>>()?;
    if ids.iter().collect::<BTreeSet<_>>().len() != ids.len() {
        return Err(invalid());
    }
    if let Some(root) = fields.remove("rootFolderPath") {
        change_folder(&app, ids.clone(), root, false, move_files, fields).await?;
    } else {
        if move_files {
            return Err(invalid());
        }
        let patch = settings(fields, true)?;
        native::edit_memberships(app.db.clone(), app.domain, &ids, &patch)
            .await
            .map_err(Failure::native)?;
    }
    let status = if app.is_tv() || move_files {
        StatusCode::ACCEPTED
    } else {
        StatusCode::OK
    };
    Ok((
        status,
        membership_output(&app, select("r.id", ids), None).await?,
    ))
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SeasonPass {
    series: Vec<PassEntry>,
    monitoring_options: Option<PassOptions>,
}
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct PassEntry {
    id: i32,
    monitored: Option<bool>,
    seasons: Option<Vec<PassSeason>>,
}
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct PassSeason {
    season_number: i32,
    monitored: bool,
}
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PassOptions {
    monitor: Option<String>,
    #[serde(default)]
    ignore_episodes_with_files: bool,
    #[serde(default)]
    ignore_episodes_without_files: bool,
}

fn episode_preset(name: &str) -> Result<Option<native::EpisodeMonitor>> {
    use native::EpisodeMonitor as Mode;
    Ok(match name {
        "all" => Some(Mode::All),
        "future" => Some(Mode::Future),
        "recent" => Some(Mode::Recent),
        "missing" => Some(Mode::Missing),
        "existing" => Some(Mode::Existing),
        "pilot" => Some(Mode::Pilot),
        "firstSeason" => Some(Mode::FirstSeason),
        "lastSeason" => Some(Mode::LastSeason),
        "monitorSpecials" => Some(Mode::MonitorSpecials),
        "unmonitorSpecials" => Some(Mode::UnmonitorSpecials),
        "none" => Some(Mode::None),
        "skip" => None,
        _ => return Err(invalid()),
    })
}

async fn season_pass(
    State(app): State<Application>,
    raw: RawQuery,
    input: std::result::Result<Json<SeasonPass>, axum::extract::rejection::JsonRejection>,
) -> Result<(StatusCode, Json<Value>)> {
    Selectors::new(raw)?.finish()?;
    let Json(pass) = input.map_err(Failure::json)?;
    use native::EpisodeMonitor as Mode;
    let preset = match pass.monitoring_options {
        None => None,
        Some(options) => match options.monitor.as_deref() {
            None | Some("unknown") => Some(Mode::Legacy {
                with_files: !options.ignore_episodes_with_files,
                without_files: !options.ignore_episodes_without_files,
            }),
            Some(name) => episode_preset(name)?,
        },
    };
    let mut edits = Vec::new();
    for entry in pass.series {
        let monitored = if matches!(preset, Some(Mode::None)) {
            native::Change::Value(false)
        } else {
            entry
                .monitored
                .map_or(native::Change::Missing, native::Change::Value)
        };
        let seasons = entry.seasons.filter(|rows| !rows.is_empty()).map(|rows| {
            rows.into_iter()
                .map(|s| native::SeasonInput {
                    number: s.season_number.into(),
                    monitored: s.monitored,
                })
                .collect()
        });
        let patch = native::Patch {
            monitored,
            seasons,

            ..Default::default()
        };
        edits.push((entry.id.into(), patch));
    }
    native::edit_tv_monitoring(app.db, edits, preset)
        .await
        .map_err(Failure::native)?;
    Ok((StatusCode::ACCEPTED, Json(json!({}))))
}

async fn monitor(
    State(app): State<Application>,
    path: Option<Path<String>>,
    raw: RawQuery,
    input: Body,
) -> Result {
    let id = detail(path)?;
    let mut q = Selectors::new(raw)?;
    let mut fields = body(input)?;
    let monitored = fields
        .remove("monitored")
        .and_then(|value| value.as_bool())
        .ok_or_else(invalid)?;
    let mut includes = episodes::Includes::default();
    let ids = if let Some(id) = id {
        if !fields.is_empty() {
            let current = episode(
                State(app.clone()),
                Some(Path(id.to_string())),
                RawQuery(None),
            )
            .await?
            .0;
            fields.retain(|key, value| current.get(key) != Some(value));
            // A lookup fills in facts the library does not have. They are not an attempt to change one.
            for key in ["imdbId", "year"] {
                if current.get(key).is_none() {
                    fields.remove(key);
                }
            }
        }
        vec![id.into()]
    } else {
        includes.include_images = q.boolean("includeImages")?;
        id_list(fields.remove("episodeIds").ok_or_else(invalid)?)?
    };
    q.finish()?;
    if !fields.is_empty() {
        return Err(unsupported(&fields));
    }
    let rows = episodes::set_monitoring(&app.db, ids, monitored, includes)
        .await
        .map_err(Failure::native)?;
    let mut output = Output::default();
    episode_output(rows, BTreeMap::new(), None, false, &mut output)?;
    output.finish(id)
}

#[cfg(test)]
mod tests {
    use super::instant;

    #[test]
    fn stored_times_become_rfc3339_utc() {
        for (stored, wire) in [
            ("2009-02-18 02:00:00", "2009-02-18T02:00:00Z"),
            ("2009-02-18T02:00:00", "2009-02-18T02:00:00Z"),
            ("2009-02-18T02:00:00.500Z", "2009-02-18T02:00:00.500Z"),
            ("2009-02-18T04:00:00+02:00", "2009-02-18T02:00:00Z"),
            ("2026-12-15", "2026-12-15T00:00:00Z"),
            ("soon", "soon"),
        ] {
            assert_eq!(instant(Some(stored.into())).as_deref(), Some(wire));
        }
        assert_eq!(instant(None), None);
    }
}
