//! Native history, blocklist and download observations, scoped by the mount.
//! Unsupported filters fail closed. Array reads never silently truncate.
use super::*;
mod history_facts;
mod pending;
mod receipts;
mod removals;
mod schedule;
mod selection;
use selection::{Selection, Titles};

pub(super) const WRITES: [(&str, &str); 7] = [
    ("DELETE", "/api/v3/blocklist/{id}"),
    ("DELETE", "/api/v3/blocklist/bulk"),
    ("POST", "/api/v3/history/failed/{id}"),
    ("DELETE", "/api/v3/queue/{id}"),
    ("DELETE", "/api/v3/queue/bulk"),
    ("POST", "/api/v3/queue/grab/{id}"),
    ("POST", "/api/v3/queue/grab/bulk"),
];
// Each of these handlers parses and rejects unknown query parameters itself.
pub(super) fn accepts_query(path: &str) -> bool {
    matches!(
        path,
        "/api/v3/calendar"
            | "/api/v3/history"
            | "/api/v3/history/since"
            | "/api/v3/history/series"
            | "/api/v3/history/movie"
            | "/api/v3/blocklist"
            | "/api/v3/blocklist/movie"
            | "/api/v3/wanted/missing"
            | "/api/v3/wanted/cutoff"
            | "/api/v3/queue"
    ) || path.starts_with("/api/v3/queue/")
}
pub(super) fn write_only(path: &str) -> bool {
    WRITES.iter().any(|(_, key)| *key == path)
}
use crate::{
    blocklist::{self, BlocklistQuery, BlocklistSort, BlocklistSortDirection, BlocklistTarget},
    db::MediaTarget,
    history::{self, HistoryEvent, HistoryQuery, SourceHistoryEventType as Event},
};
use axum::{
    extract::{MatchedPath, Query, State},
    routing::MethodRouter,
};
use ids::Resource;
use release_facts::ReleaseFacts;
use std::collections::BTreeMap;

pub(super) fn routes(domain: MediaDomain) -> Vec<(&'static str, MethodRouter<Application>)> {
    let mut routes = vec![
        ("/api/v3/calendar", get(schedule::calendar)),
        ("/api/v3/wanted/missing", get(schedule::wanted)),
        ("/api/v3/wanted/cutoff", get(schedule::wanted)),
        ("/api/v3/queue", get(queue)),
        (WRITES[3].1, axum::routing::delete(pending::one)),
        (
            WRITES[4].1,
            axum::routing::delete(pending::bulk).layer(axum::extract::DefaultBodyLimit::max(4096)),
        ),
        (WRITES[5].1, axum::routing::post(pending::grab_one)),
        (
            WRITES[6].1,
            axum::routing::post(pending::grab_bulk)
                .layer(axum::extract::DefaultBodyLimit::max(4096)),
        ),
        ("/api/v3/queue/details", get(queue)),
        ("/api/v3/queue/status", get(queue)),
        ("/api/v3/history", get(events)),
        (WRITES[2].1, axum::routing::post(receipts::fail)),
        ("/api/v3/history/since", get(events)),
        ("/api/v3/blocklist", get(blocked)),
        (WRITES[0].1, axum::routing::delete(removals::one)),
        (
            WRITES[1].1,
            axum::routing::delete(removals::bulk)
                .layer(axum::extract::DefaultBodyLimit::max(16 * 1024)),
        ),
    ];
    if domain == MediaDomain::Tv {
        routes.push(("/api/v3/calendar/{id}", get(schedule::episode)));
        routes.push(("/api/v3/wanted/missing/{id}", get(schedule::episode)));
        routes.push(("/api/v3/wanted/cutoff/{id}", get(schedule::episode)));
        routes.push(("/api/v3/history/series", get(events)));
    } else {
        routes.push(("/api/v3/history/movie", get(events)));
        routes.push(("/api/v3/blocklist/movie", get(blocked)));
    }
    // Large pages with nested titles share the memory budget of the complete lists.
    routes
        .into_iter()
        .map(|(path, route)| {
            if library::budget::applies(path) {
                let limit = axum::middleware::from_fn(library::budget::limit);
                (path, route.layer(limit))
            } else {
                (path, route)
            }
        })
        .collect()
}

fn bad() -> Failure {
    Failure::new(StatusCode::BAD_REQUEST)
}
// Use the same registry as native routing for both the selected indexer
// and the eventual download client, including label-based clients.
fn protocol(implementation: Option<&str>) -> &'static str {
    use crate::providers::Protocol;
    match implementation.and_then(Protocol::of_implementation) {
        Some(Protocol::Torrent) => "torrent",
        Some(Protocol::Usenet) => "usenet",
        None => "unknown",
    }
}
fn unavailable() -> Failure {
    Failure::new(StatusCode::SERVICE_UNAVAILABLE)
}
type Filters =
    std::result::Result<Query<Vec<(String, String)>>, axum::extract::rejection::QueryRejection>;
struct Args(BTreeMap<String, String>);
impl Args {
    fn new(query: Filters) -> Result<Self> {
        Self::with_lists(query, &[])
    }
    fn with_lists(query: Filters, lists: &[&str]) -> Result<Self> {
        let mut args = BTreeMap::<String, String>::new();
        for (k, v) in query.map_err(Failure::query)?.0 {
            if lists.contains(&k.as_str())
                && let Some(previous) = args.get_mut(&k)
            {
                if previous.split(',').any(|part| part == v) {
                    continue;
                }
                if previous.len() + 1 + v.len() > 1800 {
                    return Err(bad());
                }
                previous.push(',');
                previous.push_str(&v);
                continue;
            }
            if args.len() >= 20 || k.len() > 64 || v.len() > 1800 || args.insert(k, v).is_some() {
                return Err(bad());
            }
        }
        Ok(Self(args))
    }
    fn take(&mut self, key: &str) -> Option<String> {
        self.0.remove(key)
    }
    fn id(&mut self, key: &str) -> Result<Option<i64>> {
        self.take(key)
            .map(|v| {
                parse_id(&v).and_then(|id| {
                    if id > 0 {
                        Ok(i64::from(id))
                    } else {
                        Err(bad())
                    }
                })
            })
            .transpose()
    }
    fn required_id(&mut self, key: &str) -> Result<i64> {
        self.id(key)?.ok_or_else(bad)
    }
    fn flag(&mut self, key: &str) -> Result<bool> {
        match self.take(key) {
            None => Ok(false),
            Some(v) if v.eq_ignore_ascii_case("true") => Ok(true),
            Some(v) if v.eq_ignore_ascii_case("false") => Ok(false),
            Some(_) => Err(bad()),
        }
    }
    fn embeds(&mut self, app: &Application) -> Result<Embeds> {
        Ok(if app.is_tv() {
            Embeds {
                parent: self.flag("includeSeries")?,
                episode: self.flag("includeEpisode")?,
            }
        } else {
            Embeds {
                parent: self.flag("includeMovie")?,
                episode: false,
            }
        })
    }
    fn finish(self) -> Result<()> {
        if self.0.is_empty() {
            Ok(())
        } else {
            Err(Failure::unknown("query parameter", self.0.keys()))
        }
    }
}
/// The matched route without the trailing slash some clients send.
fn route(path: &MatchedPath) -> &str {
    path.as_str().trim_end_matches('/')
}
/// Torrent hashes are upper case in the pinned contract, and clients compare them as text with
/// their own upper-case copy. Usenet job identifiers are case-sensitive and stay as they are.
fn download_id(id: &str) -> String {
    if id.len() == 40 && id.bytes().all(|b| b.is_ascii_hexdigit()) {
        id.to_ascii_uppercase()
    } else {
        id.to_owned()
    }
}
fn weight(value: &Value) -> Result<usize> {
    Ok(serde_json::to_vec(value).map_err(|_| unavailable())?.len())
}
/// Library resources a client asked to have nested in each record.
#[derive(Clone, Copy, Default)]
struct Embeds {
    parent: bool,
    episode: bool,
}
impl Embeds {
    /// Nested titles are copied into every record, so the copies count towards the response limit.
    async fn apply(self, app: &Application, records: &mut [Value]) -> Result<()> {
        let mut bytes = 0;
        for record in records.iter() {
            bytes += weight(record)?;
        }
        let (owner, name) = if app.is_tv() {
            ("seriesId", "series")
        } else {
            ("movieId", "movie")
        };
        for (wanted, key, name) in [
            (self.parent, owner, name),
            (self.episode, "episodeId", "episode"),
        ] {
            if !wanted {
                continue;
            }
            let ids = records
                .iter()
                .filter_map(|r| r[key].as_i64())
                .collect::<std::collections::BTreeSet<_>>()
                .into_iter()
                .collect::<Vec<_>>();
            let mut found = BTreeMap::new();
            for ids in ids.chunks(NATIVE_PAGE) {
                let rows = if name == "episode" {
                    library::schedule::selected_episodes(app, ids.to_vec(), Default::default())
                        .await?
                } else {
                    library::schedule::members(app, ids.to_vec()).await?
                };
                for row in rows {
                    let id = row["id"].as_i64().ok_or_else(unavailable)?;
                    found.insert(id, (weight(&row)?, row));
                }
            }
            for record in records.iter_mut() {
                // A title removed since the record was read stays absent.
                if let Some((size, row)) = record[key].as_i64().and_then(|id| found.get(&id)) {
                    bytes += size;
                    if bytes > library::MAX_BYTES {
                        return Err(library::too_large());
                    }
                    record[name] = row.clone();
                }
            }
        }
        Ok(())
    }
}

/// Clients that read a whole list in one call ask for large pages. Serve what fits and report
/// the page size that was used, as upstream does for out-of-range values.
const MAX_PAGE: u32 = 1000;
/// Titles one native library read returns.
const NATIVE_PAGE: usize = 100;
const MAX_OFFSET: u32 = 100_000;
/// Records one unpaged array may hold.
const MAX_ARRAY: usize = 10_000;

struct Page {
    array: bool,
    number: u32,
    limit: u16,
    offset: u32,
    sort: String,
    asc: bool,
}
impl Page {
    fn new(q: &mut Args, array: bool, sort: &str) -> Result<Self> {
        let (number, limit, key, direction) = if array {
            (1, 1000, sort.into(), "descending".into())
        } else {
            (
                q.take("page")
                    .unwrap_or_else(|| "1".into())
                    .parse::<u32>()
                    .map_err(|_| bad())?,
                q.take("pageSize")
                    .unwrap_or_else(|| "10".into())
                    .parse::<u32>()
                    .map_err(|_| bad())?
                    .min(MAX_PAGE) as u16,
                q.take("sortKey").unwrap_or_else(|| sort.into()),
                q.take("sortDirection")
                    .unwrap_or_else(|| "descending".into()),
            )
        };
        if limit == 0 {
            return Err(bad());
        }
        let offset = number
            .checked_sub(1)
            .and_then(|v| v.checked_mul(u32::from(limit)))
            .filter(|v| *v <= MAX_OFFSET)
            .ok_or_else(bad)?;
        let asc = match direction.as_str() {
            "ascending" => true,
            "descending" | "default" => false,
            _ => return Err(bad()),
        };
        Ok(Self {
            array,
            number,
            limit,
            offset,
            sort: key,
            asc,
        })
    }
    /// Keep a key this list can sort by, or fall back to its default like upstream.
    fn sort_or(&mut self, supported: &[&str], default: &str) {
        self.sort = supported
            .iter()
            .find(|key| key.eq_ignore_ascii_case(&self.sort))
            .unwrap_or(&default)
            .to_string();
    }
    /// Rows this response may hold.
    fn wanted(&self) -> usize {
        if self.array {
            MAX_ARRAY
        } else {
            usize::from(self.limit)
        }
    }
    async fn render(
        self,
        app: &Application,
        resource: Resource,
        total: i64,
        items: Vec<(String, Value)>,
        embeds: Embeds,
    ) -> Result {
        if self.array && total != items.len() as i64 {
            return Err(Failure::new(StatusCode::PAYLOAD_TOO_LARGE));
        }
        let (keys, mut records): (Vec<_>, Vec<_>) = items.into_iter().unzip();
        let mut issued = Vec::with_capacity(keys.len());
        for keys in keys.chunks(1000) {
            issued.extend(ids::resolve(app, resource, keys).await?);
        }
        for (record, id) in records.iter_mut().zip(issued) {
            record["id"] = json!(id);
        }
        embeds.apply(app, &mut records).await?;
        if self.array {
            return Ok(Json(Value::Array(records)));
        }
        Ok(Json(
            json!({"page":self.number,"pageSize":self.limit,"sortKey":self.sort,
            "sortDirection":if self.asc{"ascending"}else{"descending"},"totalRecords":wire_id(total)?,"records":records}),
        ))
    }
}

fn deleted(tv: bool) -> &'static str {
    if tv {
        "episodeFileDeleted"
    } else {
        "movieFileDeleted"
    }
}
// The unfiltered feed issues the same identities as the download-filtered
// receipt feed, so one record keeps its public ID across both reads and
// across download-client refresh snapshots.
fn receipt_key(e: &history::NativeReceiptEvent) -> Result<String> {
    ids::digest(&("receipt", e.receipt_id, &e.target))
}
fn label(e: &Event, tv: bool) -> &'static str {
    match e {
        Event::Grabbed => "grabbed",
        Event::SeriesFolderImported => "seriesFolderImported",
        Event::MovieFolderImported => "movieFolderImported",
        Event::DownloadFolderImported => "downloadFolderImported",
        Event::DownloadFailed => "downloadFailed",
        Event::DownloadIgnored => "downloadIgnored",
        Event::FileDeleted => deleted(tv),
        Event::FileRenamed if tv => "episodeFileRenamed",
        Event::FileRenamed => "movieFileRenamed",
    }
}
struct HistoryArrays {
    event_types: Option<Vec<i64>>,
    raw_event_type_count: usize,
    languages: Option<Vec<i64>>,
    qualities: Option<Vec<i64>>,
}

fn parse_int_list(raw: &str, out: &mut Vec<i64>) -> Result<usize> {
    let mut added = 0;
    for part in raw.split(',') {
        added += 1;
        let v: i64 = part.trim().parse().map_err(|_| bad())?;
        if !(0..=i64::from(i32::MAX)).contains(&v) {
            return Err(bad());
        }
        out.push(v);
    }
    if out.len() > 64 {
        return Err(bad());
    }
    Ok(added)
}

fn finalize_int_list(mut values: Vec<i64>) -> Option<Vec<i64>> {
    if values.is_empty() {
        return None;
    }
    values.sort_unstable();
    values.dedup();
    Some(values)
}

// Sonarr/Radarr bind `eventType`, `languages` and `quality` as int arrays (repeated query keys
// or comma-separated lists); scalar since/series/movie endpoints accept only a single `eventType`.
// Extract them before Args collapses duplicate keys.
fn take_history_arrays(query: Filters, tv: bool, scalar: bool) -> Result<(Filters, HistoryArrays)> {
    let pairs = query.map_err(Failure::query)?.0;
    let mut rest = Vec::new();
    let mut types: Vec<i64> = Vec::new();
    let mut languages: Vec<i64> = Vec::new();
    let mut qualities: Vec<i64> = Vec::new();
    let mut raw_event_type_count = 0;
    for (k, v) in pairs {
        match k.as_str() {
            "eventType" if scalar => {
                raw_event_type_count += 1;
                let t = match v.trim().to_ascii_lowercase().as_str() {
                    name if name.parse::<i32>().is_ok() => {
                        parse_int_list(name, &mut types)?;
                        continue;
                    }
                    name => match (tv, name) {
                        (_, "unknown") => 0,
                        (_, "grabbed") => 1,
                        (true, "seriesfolderimported") => 2,
                        (_, "downloadfolderimported") => 3,
                        (_, "downloadfailed") => 4,
                        (true, "episodefiledeleted") => 5,
                        (true, "episodefilerenamed") | (false, "moviefiledeleted") => 6,
                        (true, "downloadignored") | (false, "moviefolderimported") => 7,
                        (false, "moviefilerenamed") => 8,
                        (false, "downloadignored") => 9,
                        _ => return Err(bad()),
                    },
                };
                types.push(t);
            }
            "eventType" => raw_event_type_count += parse_int_list(&v, &mut types)?,
            "languages" => {
                parse_int_list(&v, &mut languages)?;
            }
            "quality" => {
                parse_int_list(&v, &mut qualities)?;
            }
            _ => rest.push((k, v)),
        }
    }
    Ok((
        Ok(Query(rest)),
        HistoryArrays {
            event_types: finalize_int_list(types),
            raw_event_type_count,
            languages: finalize_int_list(languages),
            qualities: finalize_int_list(qualities),
        },
    ))
}
async fn render_history_chunk(
    app: &Application,
    found: Vec<HistoryEvent>,
) -> Result<Vec<(String, Value)>> {
    let mut items = Vec::with_capacity(found.len());
    let facts = history_facts::Facts::load(app, &found).await?;
    for (index, event) in found.into_iter().enumerate() {
        let (key, media, mut record) = match &event {
            HistoryEvent::NativeImport(e) => (
                ids::digest(&("import", e.id))?,
                &e.target,
                json!({"date":e.imported_at,"eventType":"downloadFolderImported","data":{"size":e.size_bytes.to_string()}}),
            ),
            HistoryEvent::NativeRename(e) => (
                ids::digest(&("rename", e.id))?,
                &e.target,
                json!({"date":e.occurred_at,"eventType":label(&Event::FileRenamed,app.is_tv()),"sourceTitle":e.old_path,"data":{}}),
            ),
            HistoryEvent::NativeIgnored(e) => (
                ids::digest(&("ignored", e.id))?,
                &e.target,
                json!({"date":e.occurred_at,"eventType":"downloadIgnored","sourceTitle":e.release_title,"downloadId":download_id(&e.download_id),"data":{}}),
            ),
            HistoryEvent::NativeDeletion(e) => (
                ids::digest(&("deletion", e.id))?,
                &e.target,
                json!({"date":e.deleted_at,"eventType":deleted(app.is_tv()),"data":{"reason":e.reason}}),
            ),
            HistoryEvent::SourceSnapshot(e) => (
                ids::digest(&("snapshot", &e.id))?,
                &e.target,
                json!({"date":e.occurred_at,"eventType":label(&e.event_type,app.is_tv()),"sourceTitle":e.source_title,"downloadId":e.download_id.as_deref().map(download_id),"data":{}}),
            ),
            HistoryEvent::NativeGrab(e) => (
                receipt_key(e)?,
                &e.target,
                json!({"date":e.observed_at,"eventType":"grabbed","sourceTitle":e.title,"downloadId":download_id(&e.hash),"data":{}}),
            ),
            // Never read for V3, which has no event type for it.
            HistoryEvent::NativeBlocked(_) => continue,
            HistoryEvent::NativeFailure(e) => {
                let failed = e.failed_at.as_deref().ok_or_else(unavailable)?;
                let seconds = chrono::DateTime::parse_from_rfc3339(failed)
                    .map_err(|_| unavailable())?
                    .timestamp();
                (
                    ids::digest(&("failure", &receipt_key(e)?, seconds))?,
                    &e.target,
                    json!({"date":failed,"eventType":"downloadFailed","sourceTitle":e.title,"downloadId":(!e.hash.is_empty()).then(|| download_id(&e.hash)),"data":{}}),
                )
            }
        };
        facts.fill(app, index, &event, &mut record);
        match media {
            MediaTarget::Movie(id) if !app.is_tv() => record["movieId"] = json!(wire_id(*id)?),
            MediaTarget::Episode(id) if app.is_tv() => {
                record["episodeId"] = json!(wire_id(*id)?);
                record["seriesId"] = json!(facts.series(index)?);
            }
            _ => return Err(unavailable()),
        }
        items.push((key, record));
    }
    Ok(items)
}

fn matches_history_filters(
    record: &Value,
    languages: Option<&[i64]>,
    qualities: Option<&[i64]>,
) -> bool {
    if let Some(wanted) = qualities {
        let Some(id) = record
            .pointer("/quality/quality/id")
            .and_then(Value::as_i64)
        else {
            return false;
        };
        if !wanted.contains(&id) {
            return false;
        }
    }
    if let Some(wanted) = languages {
        let Some(langs) = record.get("languages").and_then(Value::as_array) else {
            return false;
        };
        if !langs
            .iter()
            .filter_map(|item| item.get("id").and_then(Value::as_i64))
            .any(|id| wanted.contains(&id))
        {
            return false;
        }
    }
    true
}

async fn series_sort_titles(
    app: &Application,
    items: &[(String, Value)],
) -> Result<BTreeMap<i64, String>> {
    let mut out = BTreeMap::new();
    let ids: Vec<i64> = items
        .iter()
        .filter_map(|(_, record)| record.get("seriesId").and_then(Value::as_i64))
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect();
    if ids.is_empty() {
        return Ok(out);
    }
    let c = app.db.connect().await?;
    for chunk in ids.chunks(NATIVE_PAGE) {
        let (filter, values) = library::select("id", chunk.to_vec());
        let mut rows = c
            .query(
                &format!("SELECT id,title FROM series WHERE {filter}"),
                values,
            )
            .await?;
        while let Some(row) = rows.next().await? {
            let title: String = row.get(1)?;
            out.insert(row.get::<i64>(0)?, library::sort_title(&title));
        }
    }
    Ok(out)
}

fn history_timestamp(record: &Value) -> Option<i64> {
    let raw = record.get("date").and_then(Value::as_str)?;
    chrono::DateTime::parse_from_rfc3339(raw)
        .map(|t| {
            t.timestamp_nanos_opt()
                .unwrap_or(t.timestamp() * 1_000_000_000)
        })
        .ok()
        .or_else(|| {
            ["%Y-%m-%d %H:%M:%S%.f", "%Y-%m-%dT%H:%M:%S%.f"]
                .iter()
                .find_map(|fmt| chrono::NaiveDateTime::parse_from_str(raw, fmt).ok())
                .map(|t| {
                    let utc = t.and_utc();
                    utc.timestamp_nanos_opt()
                        .unwrap_or(utc.timestamp() * 1_000_000_000)
                })
        })
}

async fn events(State(app): State<Application>, path: MatchedPath, query: Filters) -> Result {
    let action = route(&path).rsplit('/').next().ok_or_else(bad)?;
    let (query, arrays) = take_history_arrays(query, app.is_tv(), action != "history")?;
    let owners = if app.is_tv() { "seriesIds" } else { "movieIds" };
    let mut args = Args::with_lists(query, &[owners])?;
    let embeds = args.embeds(&app)?;
    if action != "history"
        && (arrays.raw_event_type_count > 1
            || arrays.languages.is_some()
            || arrays.qualities.is_some())
    {
        return Err(bad());
    }
    let mut page = Page::new(&mut args, action != "history", "date")?;
    let title = if app.is_tv() {
        "series.sortTitle"
    } else {
        "movieMetadata.sortTitle"
    };
    page.sort_or(&["date", title, "title", "quality", "languages"], "date");
    let mut parents = vec![];
    let download = args.take("downloadId");
    if let Some(id) = &download
        && (action != "history"
            || id.is_empty()
            || id.len() > 256
            || !id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._:-".contains(&b)))
    {
        return Err(bad());
    }
    let mut q = HistoryQuery {
        media_type: Some(app.domain),
        oldest_first: Some(page.asc),
        ..HistoryQuery::default()
    };
    match action {
        "since" => {
            let mut date = args.take("date").ok_or_else(bad)?;
            if chrono::NaiveDate::parse_from_str(&date, "%Y-%m-%d").is_ok() {
                date.push_str("T00:00:00Z");
            } else if chrono::NaiveDateTime::parse_from_str(&date, "%Y-%m-%dT%H:%M:%S%.f").is_ok() {
                date.push('Z');
            }
            q.from = Some(date);
        }
        "series" => {
            q.series_id = Some(args.required_id("seriesId")?);
            q.season = args
                .take("seasonNumber")
                .map(|v| parse_id(&v).map(i64::from))
                .transpose()?;
        }
        "movie" => q.movie_id = Some(args.required_id("movieId")?),
        "history" => {
            if app.is_tv() {
                q.episode_id = args.id("episodeId")?;
            }
            parents = args.numbers(owners, 1)?;
        }
        _ => return Err(bad()),
    }
    args.finish()?;
    if arrays.languages.is_none() && arrays.qualities.is_none() && page.sort == "date" {
        q.limit = page.wanted() as u16;
        q.offset = page.offset;
        let data = history::read_page_with_receipts(
            app.db.clone(),
            q,
            arrays.event_types,
            download,
            parents,
        )
        .await
        .map_err(Failure::native)?;
        let items = render_history_chunk(&app, data.items).await?;
        return page
            .render(&app, Resource::History, data.total, items, embeds)
            .await;
    }

    // Filtered or series-title-sorted reads evaluate enriched native + snapshot records across
    // bounded pages so language/quality filters and sort order cover every history origin.
    if page.sort != "date" {
        q.oldest_first = Some(false);
    }
    const SCAN_CHUNK: u16 = 100;
    let mut offset: u32 = 0;
    let mut matched = Vec::new();
    loop {
        let mut chunk_q = q.clone();
        chunk_q.limit = SCAN_CHUNK;
        chunk_q.offset = offset;
        let data = history::read_page_with_receipts(
            app.db.clone(),
            chunk_q,
            arrays.event_types.clone(),
            download.clone(),
            parents.clone(),
        )
        .await
        .map_err(Failure::native)?;
        if data.total > MAX_ARRAY as i64 {
            return Err(Failure::new(StatusCode::PAYLOAD_TOO_LARGE));
        }
        let fetched = data.items.len();
        if fetched == 0 {
            break;
        }
        let rendered = render_history_chunk(&app, data.items).await?;
        for entry in rendered {
            if matches_history_filters(
                &entry.1,
                arrays.languages.as_deref(),
                arrays.qualities.as_deref(),
            ) {
                matched.push(entry);
            }
        }
        offset = offset.saturating_add(fetched as u32);
        if fetched < usize::from(SCAN_CHUNK) || i64::from(offset) >= data.total {
            break;
        }
    }
    if page.sort == "series.sortTitle" || (app.is_tv() && page.sort == "title") {
        let titles = series_sort_titles(&app, &matched).await?;
        let asc = page.asc;
        matched.sort_by(|(ka, ra), (kb, rb)| {
            let ta = ra
                .get("seriesId")
                .and_then(Value::as_i64)
                .and_then(|id| titles.get(&id))
                .map(String::as_str)
                .unwrap_or("");
            let tb = rb
                .get("seriesId")
                .and_then(Value::as_i64)
                .and_then(|id| titles.get(&id))
                .map(String::as_str)
                .unwrap_or("");
            let by_title = if asc { ta.cmp(tb) } else { tb.cmp(ta) };
            by_title
                .then_with(|| match (history_timestamp(rb), history_timestamp(ra)) {
                    (Some(tb), Some(ta)) => tb.cmp(&ta),
                    _ => {
                        let da = ra.get("date").and_then(Value::as_str).unwrap_or("");
                        let db = rb.get("date").and_then(Value::as_str).unwrap_or("");
                        db.cmp(da)
                    }
                })
                .then_with(|| ka.cmp(kb))
        });
    } else if page.sort != "date" {
        let sort = if page.sort == "title" {
            title
        } else {
            &page.sort
        };
        let c = app.db.connect().await?;
        let titles = Titles::load(&c, sort, matched.iter().map(|(_, r)| r)).await?;
        matched.sort_by(|(_, a), (_, b)| {
            let cmp = titles.compare(sort, a, b);
            if page.asc { cmp } else { cmp.reverse() }
        });
    }
    let total = matched.len() as i64;
    let start = (page.offset as usize).min(matched.len());
    let end = start.saturating_add(page.wanted()).min(matched.len());
    let slice = matched.into_iter().skip(start).take(end - start).collect();
    page.render(&app, Resource::History, total, slice, embeds)
        .await
}
async fn blocked(State(app): State<Application>, path: MatchedPath, query: Filters) -> Result {
    let (ids_key, title_key) = if app.is_tv() {
        ("seriesIds", "series.sortTitle")
    } else {
        ("movieIds", "movieMetadata.sortTitle")
    };
    let mut args = Args::with_lists(query, &[ids_key, "protocols"])?;
    let mut page = Page::new(&mut args, route(&path).ends_with("/movie"), "date")?;
    page.sort_or(
        &[
            "date",
            "sourceTitle",
            "indexer",
            "title",
            title_key,
            "quality",
            "languages",
            "size",
            "publishDate",
        ],
        "date",
    );
    let mut q = BlocklistQuery {
        media_type: Some(app.domain),
        series_ids: None,
        movie_ids: None,
        protocols: None,
        q: None,
        sort: match page.sort.as_str() {
            "date" => BlocklistSort::Date,
            "indexer" => BlocklistSort::Indexer,
            "sourceTitle" => BlocklistSort::SourceTitle,
            "quality" => BlocklistSort::Quality,
            "languages" => BlocklistSort::Languages,
            "size" => BlocklistSort::SizeBytes,
            "publishDate" => BlocklistSort::PublishedAt,
            _ => BlocklistSort::Title,
        },
        sort_direction: if page.asc {
            BlocklistSortDirection::Asc
        } else {
            BlocklistSortDirection::Desc
        },
        limit: 0,
        offset: 0,
    };
    if page.array {
        q.movie_ids = Some(args.required_id("movieId")?.to_string())
    } else {
        q.protocols = args.take("protocols");
        if app.is_tv() {
            q.series_ids = args.take("seriesIds")
        } else {
            q.movie_ids = args.take("movieIds")
        }
    }
    args.finish()?;
    q.limit = page.wanted() as u16;
    q.offset = page.offset;
    let data = blocklist::read_page(app.db.clone(), q)
        .await
        .map_err(Failure::native)?;
    let (total, found) = (data.total, data.items);
    let mut items = vec![];
    let facts = history_facts::Facts::blocklist(&app, &found).await?;
    for (index, entry) in found.into_iter().enumerate() {
        let mut row = json!({"date":entry.occurred_at,"sourceTitle":entry.source_title,"protocol":entry.protocol.unwrap_or(blocklist::BlocklistProtocol::Unknown),"indexer":"","message":""});
        facts.fill_blocklist(&app, index, &entry, &mut row);
        match entry.target {
            BlocklistTarget::Tv {
                series_id,
                episode_ids,
            } if app.is_tv() => {
                row["seriesId"] = json!(wire_id(series_id)?);
                row["episodeIds"] = json!(
                    episode_ids
                        .into_iter()
                        .map(wire_id)
                        .collect::<Result<Vec<_>>>()?
                );
            }
            BlocklistTarget::Movies { movie_id } if !app.is_tv() => {
                row["movieId"] = json!(wire_id(movie_id)?)
            }
            _ => return Err(unavailable()),
        }
        if let Some(failure) = &entry.failure {
            row["size"] = json!(entry.size_bytes);
            row["publishDate"] = json!(entry.published_at);
            row["message"] = json!(if failure.manual {
                "Marked as failed"
            } else {
                "The download client reported a failure"
            });
            if let Some(indexer) = &failure.indexer {
                row["indexer"] = json!(indexer);
            }
        }
        items.push((ids::digest(&entry.id)?, row));
    }
    page.render(
        &app,
        Resource::Blocklist,
        total,
        items,
        Embeds {
            parent: true,
            episode: false,
        },
    )
    .await
}

// Resolve only observed, hash-claimed receipts on the same client revision.
// Keep one row per episode for TV packs and one row per movie for films. A download whose title was
// removed names no title, like one that was not started here.
const QUEUE_SQL:&str="
 SELECT p.id,p.implementation,p.name,j.value,(SELECT m.id FROM movies m WHERE m.id=r.movie_id),e.series_id,e.episode_id,
        EXISTS(SELECT 1 FROM download_failures f WHERE f.candidate_id=r.id AND f.imported_operation IS NULL),
        s.observed_at,r.title,r.created_at,i.name,
        CASE WHEN EXISTS(SELECT 1 FROM download_failures f WHERE f.candidate_id=r.id AND f.imported_operation IS NOT NULL) THEN 'imported' ELSE d.status END,d.error_code,x.season,
        CASE WHEN s.media_type='tv' THEN x.episode_file_id IS NOT NULL
             ELSE EXISTS(SELECT 1 FROM movie_files m WHERE m.movie_id=r.movie_id) END,r.id,
        coalesce(sc.imported_category,opts.imported_category) IS NOT NULL,
        (SELECT source_path FROM downloaded_scan_commands WHERE id=d.scan_command_id AND media_type=s.media_type)
 FROM download_refresh_snapshots s
 JOIN providers p ON p.id=s.provider_id AND p.enabled=1 AND p.revision=s.provider_revision
 JOIN provider_scopes sc ON sc.provider_id=p.id AND sc.media_type=s.media_type
 LEFT JOIN download_scope_options opts ON opts.provider_id=p.id AND opts.media_type=s.media_type
 CROSS JOIN json_each(s.items_json) j
 LEFT JOIN tracked_downloads r ON r.client_id=s.provider_id AND r.tracking_revision=s.provider_revision
     AND r.media_type=s.media_type AND r.status='observed' AND r.observed_hash=json_extract(j.value,'$.hash')
     AND EXISTS(SELECT 1 FROM rss_hash_claims h WHERE h.candidate_id=r.id AND h.client_id=r.client_id)
 LEFT JOIN rss_candidate_episodes e ON e.candidate_id=r.id AND EXISTS(SELECT 1 FROM episodes WHERE id=e.episode_id)
 LEFT JOIN episodes x ON x.id=e.episode_id
 LEFT JOIN providers i ON i.id=r.indexer_id
 LEFT JOIN download_processing d ON d.candidate_id=r.id
 WHERE s.media_type=? AND NOT EXISTS(SELECT 1 FROM queue_choices q WHERE q.provider_id=p.id
     AND q.media_type=s.media_type AND q.revision=p.revision AND q.hash=json_extract(j.value,'$.hash')
     AND q.candidate_id IS r.id AND q.status='confirmed' AND q.action IN ('ignore','mark_imported')) LIMIT ?2";
/// Upstream `TrackedDownloadState` for one client item and its import progress.
/// An import that stopped with an error keeps its `importing` status until someone resumes it.
fn tracked_state(
    status: &str,
    completed: bool,
    processing: Option<&str>,
    error: Option<&str>,
) -> &'static str {
    match (status, processing) {
        ("failed", _) => "failed",
        (_, Some("importing")) if error.is_some() => "importBlocked",
        (_, Some("imported")) => "imported",
        (_, Some("importing")) => "importing",
        (_, Some("blocked")) => "importBlocked",
        _ if completed => "importPending",
        _ => "downloading",
    }
}
/// Diagnostic codes are fixed snake-case words; clients show this text to people.
pub(crate) fn sentence(code: &str) -> String {
    let mut text = code.replace('_', " ");
    if let Some(first) = text.get_mut(..1) {
        first.make_ascii_uppercase();
    }
    text
}
fn time(seconds: i64) -> Option<String> {
    chrono::DateTime::from_timestamp(seconds, 0)
        .map(|t| t.to_rfc3339_opts(chrono::SecondsFormat::Secs, true))
}
#[derive(Default)]
struct Counts {
    known: usize,
    unknown: usize,
    errors: bool,
    warnings: bool,
    unknown_errors: bool,
    unknown_warnings: bool,
}
impl Counts {
    fn observe(&mut self, known: bool, status: &str) {
        if known {
            self.known += 1;
            self.errors |= status == "failed";
            self.warnings |= status == "warning";
        } else {
            self.unknown += 1;
            self.unknown_errors |= status == "failed";
            self.unknown_warnings |= status == "warning";
        }
    }
    fn status(self) -> Json<Value> {
        Json(
            json!({"id":1,"totalCount":self.known+self.unknown,"count":self.known,"unknownCount":self.unknown,
            "errors":self.errors,"warnings":self.warnings,"unknownErrors":self.unknown_errors,"unknownWarnings":self.unknown_warnings}),
        )
    }
}
pub(super) async fn queue_status(app: &Application) -> Result {
    queue_impl(app, true, false, Ok(Query(Vec::new()))).await
}
async fn queue(State(app): State<Application>, path: MatchedPath, query: Filters) -> Result {
    let status_only = route(&path).ends_with("/status");
    let details = route(&path).ends_with("/details");
    queue_impl(&app, status_only, details, query).await
}
fn queue_filter(raw: &str, choices: &[&str]) -> Result<String> {
    let value = raw.trim();
    choices
        .iter()
        .enumerate()
        .find(|(id, name)| value.eq_ignore_ascii_case(name) || value == id.to_string())
        .map(|(_, name)| name.to_string())
        .ok_or_else(bad)
}

async fn queue_impl(app: &Application, status_only: bool, details: bool, query: Filters) -> Result {
    use crate::providers::qbittorrent::{DownloadItem, DownloadStatus as Status};
    let owners = if app.is_tv() { "seriesIds" } else { "movieIds" };
    let mut args = Args::with_lists(
        query,
        &[owners, "episodeIds", "status", "languages", "quality"],
    )?;
    let mut page = Page::new(&mut args, details || status_only, "timeleft")?;
    let tv_keys = [
        "episode",
        "episodes.title",
        "episode.airDateUtc",
        "episodes.airDateUtc",
        "language",
    ];
    if let Some(key) = tv_keys
        .iter()
        .find(|k| app.is_tv() && k.eq_ignore_ascii_case(&page.sort))
    {
        page.sort = (*key).into();
    } else {
        page.sort_or(
            &[
                "timeleft",
                "title",
                "size",
                "sizeleft",
                "downloadClient",
                "protocol",
                "status",
                "progress",
                "added",
                "indexer",
                "estimatedCompletionTime",
                "quality",
                "languages",
                if app.is_tv() {
                    "series.sortTitle"
                } else {
                    "movies.sortTitle"
                },
                if app.is_tv() { "episode.title" } else { "year" },
            ],
            "timeleft",
        );
    }
    let mut embeds = Embeds::default();
    let mut include_unknown = details;
    let mut parents = vec![];
    let mut episodes = vec![];
    let mut selection = Selection::default();
    let mut status_filter = None;
    let mut protocol_filter = None;
    if !status_only {
        embeds = args.embeds(app)?;
        if details {
            parents.extend(args.id(if app.is_tv() { "seriesId" } else { "movieId" })?);
            if app.is_tv() {
                episodes = args.numbers("episodeIds", 1)?;
            }
        } else {
            parents = args.numbers(owners, 1)?;
            selection = Selection::take(&mut args)?;
            if let Some(raw) = args.take(if app.is_tv() {
                "includeUnknownSeriesItems"
            } else {
                "includeUnknownMovieItems"
            }) {
                include_unknown = raw.to_ascii_lowercase().parse().map_err(|_| bad())?;
            }
            status_filter = args
                .take("status")
                .map(|values| {
                    values
                        .split(',')
                        .map(|value| {
                            queue_filter(
                                value,
                                &[
                                    "unknown",
                                    "queued",
                                    "paused",
                                    "downloading",
                                    "completed",
                                    "failed",
                                    "warning",
                                    "delay",
                                    "downloadClientUnavailable",
                                    "fallback",
                                ],
                            )
                        })
                        .collect::<Result<Vec<_>>>()
                        .map(|values| values.join(","))
                })
                .transpose()?;
            protocol_filter = args
                .take("protocol")
                .map(|value| queue_filter(&value, &["unknown", "usenet", "torrent"]))
                .transpose()?;
        }
    }
    args.finish()?;
    let c = app.db.connect().await?;
    let tx = c.transaction().await?;
    let matches = |parent: Option<i64>, episode: Option<i64>, status: &str| {
        (parents.is_empty() || parent.is_some_and(|id| parents.contains(&id)))
            && (episodes.is_empty() || episode.is_some_and(|id| episodes.contains(&id)))
            && status_filter
                .as_deref()
                .is_none_or(|v| v.split(',').any(|s| s == status))
    };
    use crate::providers::{MAX_REFRESH_BYTES, MAX_REFRESH_ITEMS};
    let mut rows = tx
        .query(
            QUEUE_SQL,
            libsql::params![app.media(), (MAX_REFRESH_ITEMS + 1) as i64],
        )
        .await?;
    let mut counts = Counts::default();
    let mut items = Vec::new();
    let mut bytes = 0;
    while let Some(row) = rows.next().await? {
        let raw: String = row.get(3)?;
        bytes += raw.len();
        if counts.known + counts.unknown >= MAX_REFRESH_ITEMS || bytes > MAX_REFRESH_BYTES {
            return Err(Failure::new(StatusCode::PAYLOAD_TOO_LARGE));
        }
        let item: DownloadItem = serde_json::from_str(&raw).map_err(|_| unavailable())?;
        if item.domain != app.domain {
            return Err(unavailable());
        }
        let movie: Option<i64> = row.get(4)?;
        let series: Option<i64> = row.get(5)?;
        let episode: Option<i64> = row.get(6)?;
        if movie.is_some() && app.is_tv()
            || series.is_some() && !app.is_tv()
            || series.is_some() != episode.is_some()
        {
            return Err(unavailable());
        }
        let parent = movie.or(series);
        let status = if row.get::<bool>(7)? {
            "failed"
        } else {
            match item.status {
                Status::Queued => "queued",
                Status::Downloading => "downloading",
                Status::Completed => "completed",
                Status::Paused => "paused",
                Status::Failed => "failed",
                Status::Warning | Status::Stalled => "warning",
                Status::Unknown => "unknown",
            }
        };
        counts.observe(parent.is_some(), status);
        if status_only || !include_unknown && parent.is_none() || !matches(parent, episode, status)
        {
            continue;
        }
        let implementation: String = row.get(1)?;
        let protocol = protocol(Some(&implementation));
        if protocol_filter.as_deref().is_some_and(|v| v != protocol) {
            continue;
        }
        let key = ids::digest(&(row.get::<String>(0)?, &item.hash, episode))?;
        let mut record = json!({"title":item.name,"size":item.size_bytes,"sizeleft":item.remaining_bytes,"downloadClient":row.get::<String>(2)?,
            "status":status,"protocol":protocol,"downloadId":download_id(&item.hash),"statusMessages":[],
            "trackedDownloadStatus":match status{"warning"=>"warning","failed"=>"error",_=>"ok"},
            "downloadClientHasPostImportCategory":row.get::<bool>(17)?});
        record["outputPath"] = json!(row.get::<Option<String>>(18)?);
        let processing: Option<String> = row.get(12)?;
        let error: Option<String> = row.get(13)?;
        let state = tracked_state(
            status,
            item.completed,
            processing.as_deref(),
            error.as_deref(),
        );
        record["trackedDownloadState"] = json!(state);
        let blocked = error
            .filter(|_| state == "importBlocked")
            .map(|code| sentence(&code));
        if let Some(reason) = blocked {
            record["trackedDownloadStatus"] = json!("warning");
            record["statusMessages"] = json!([{"title":item.name,"messages":[reason]}]);
            record["errorMessage"] = json!(reason);
        } else if matches!(status, "warning" | "failed")
            && let Some(code) = item.message.clone().or_else(|| {
                item.diagnostic
                    .and_then(|d| json!(d).as_str().map(sentence))
            })
        {
            record["errorMessage"] = json!(code);
        }
        record["indexer"] = json!(row.get::<Option<String>>(11)?);
        record["added"] = json!(row.get::<Option<i64>>(10)?.and_then(time));
        if let Some(id) = movie {
            record["movieId"] = json!(wire_id(id)?);
            record["movieHasFile"] = json!(row.get::<Option<bool>>(15)?.unwrap_or(false));
        }
        if let (Some(series), Some(episode)) = (series, episode) {
            record["seriesId"] = json!(wire_id(series)?);
            record["episodeId"] = json!(wire_id(episode)?);
            record["seasonNumber"] = json!(row.get::<Option<i64>>(14)?);
            record["episodeHasFile"] = json!(row.get::<Option<bool>>(15)?.unwrap_or(false));
        }
        if let Some(s) = item.eta_seconds {
            let days = if s >= 86400 {
                format!("{}.", s / 86400)
            } else {
                String::new()
            };
            record["timeleft"] = json!(format!(
                "{days}{:02}:{:02}:{:02}",
                s / 3600 % 24,
                s / 60 % 60,
                s % 60
            ));
            // The remaining time was measured when the client was last read.
            record["estimatedCompletionTime"] = json!(
                i64::try_from(s)
                    .ok()
                    .and_then(|s| row.get::<i64>(8).ok()?.checked_add(s))
                    .and_then(time)
            );
        }
        let release = row.get::<Option<String>>(9)?.unwrap_or(item.name);
        items.push((key, record, item.eta_seconds, release));
    }
    drop(rows);
    for pending in pending::load(&tx, app, None).await? {
        if counts.known + counts.unknown >= MAX_REFRESH_ITEMS {
            return Err(Failure::new(StatusCode::PAYLOAD_TOO_LARGE));
        }
        counts.observe(true, pending.status);
        if status_only
            || !matches(Some(pending.owner), pending.episode, pending.status)
            || protocol_filter
                .as_deref()
                .is_some_and(|p| p != pending.protocol)
        {
            continue;
        }
        let mut record = json!({"title":pending.title,"protocol":pending.protocol,"status":pending.status,"statusMessages":[],"trackedDownloadStatus":"ok",
            "indexer":pending.indexer,"added":time(pending.created),"size":pending.size,"sizeleft":pending.size});
        record["downloadClient"] = json!(pending.client);
        record["downloadId"] = json!(pending.download_id);
        if let Some(id) = pending.episode {
            record["episodeId"] = json!(wire_id(id)?);
            record["seasonNumber"] = json!(pending.season);
            record["seriesId"] = json!(wire_id(pending.owner)?);
        } else {
            record["movieId"] = json!(wire_id(pending.owner)?);
        }
        items.push((pending.key, record, None, pending.title));
    }
    if status_only {
        tx.commit().await?;
        return Ok(counts.status());
    }
    let titles = Titles::load(&tx, &page.sort, items.iter().map(|(_, r, _, _)| r)).await?;
    let owner = |record: &Value| record[if app.is_tv() { "seriesId" } else { "movieId" }].as_i64();
    let project =
        selection.active() || matches!(page.sort.as_str(), "quality" | "languages" | "language");
    let facts = if project {
        let owners = items.iter().filter_map(|(_, r, _, _)| owner(r)).collect();
        Some(ReleaseFacts::load(&tx, app, owners).await?)
    } else {
        None
    };
    if let Some(facts) = facts {
        for (_, record, _, release) in &mut items {
            let (size, owner) = (record["size"].as_u64(), owner(record));
            facts.describe(record, release, size, owner).await;
        }
        items.retain(|(_, r, _, _)| selection.matches(r));
    }
    let done = |item: &Value| match (item["size"].as_f64(), item["sizeleft"].as_f64()) {
        (Some(size), Some(left)) if size > 0.0 => 1.0 - left / size,
        _ => 0.0,
    };
    items.sort_by(|(a, x, t, _), (b, y, u, _)| {
        let k = page.sort.as_str();
        let cmp = match k {
            "timeleft" if t.is_none() != u.is_none() => return t.is_none().cmp(&u.is_none()),
            "timeleft" => t.cmp(u),
            "size" | "sizeleft" => x[k].as_u64().cmp(&y[k].as_u64()),
            "progress" => done(x).total_cmp(&done(y)),
            _ => titles.compare(k, x, y),
        };
        (if page.asc { cmp } else { cmp.reverse() }).then_with(|| a.cmp(b))
    });
    let total = items.len();
    let mut selected = items
        .into_iter()
        .skip(page.offset as usize)
        .take(page.wanted())
        .map(|(key, record, _, release)| (key, record, release))
        .collect::<Vec<_>>();
    let facts = if project {
        None
    } else {
        let owners = selected.iter().filter_map(|(_, r, _)| owner(r)).collect();
        Some(ReleaseFacts::load(&tx, app, owners).await?)
    };
    tx.commit().await?;
    for (_, record, release) in &mut selected {
        if let Some(facts) = &facts {
            let (size, owner) = (record["size"].as_u64(), owner(record));
            facts.describe(record, release, size, owner).await;
        }
        // Upstream has no release group on queue records.
        record.as_object_mut().map(|r| r.remove("releaseGroup"));
        record
            .as_object_mut()
            .ok_or_else(unavailable)?
            .retain(|_, value| !value.is_null());
    }
    let selected = selected.into_iter().map(|(k, r, _)| (k, r)).collect();
    page.render(app, Resource::Queue, total as i64, selected, embeds)
        .await
}

#[cfg(test)]
mod tests {
    use super::{sentence, tracked_state};

    #[test]
    fn import_progress_maps_to_upstream_states() {
        for (status, completed, processing, error, state) in [
            ("downloading", false, None, None, "downloading"),
            ("completed", true, None, None, "importPending"),
            ("completed", true, Some("checking"), None, "importPending"),
            ("completed", true, Some("importing"), None, "importing"),
            (
                "completed",
                true,
                Some("importing"),
                Some("import_failed"),
                "importBlocked",
            ),
            (
                "completed",
                true,
                Some("blocked"),
                Some("path_mapping_missing"),
                "importBlocked",
            ),
            ("completed", true, Some("imported"), None, "imported"),
            ("failed", true, Some("blocked"), None, "failed"),
        ] {
            assert_eq!(tracked_state(status, completed, processing, error), state);
        }
        assert_eq!(sentence("path_mapping_missing"), "Path mapping missing");
    }
}
