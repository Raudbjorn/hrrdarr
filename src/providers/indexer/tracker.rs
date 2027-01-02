//! Tracker indexers: Nyaa, Fanzub, IPTorrents, Torrentleech, BroadcastheNet, FileList, HDBits,
//! PassThePopcorn and TorrentPotato.
//!
//! None of these trackers publishes a Torznab capability document. Each one is implemented from its
//! public protocol (RSS 2.0 feeds, BroadcastheNet JSON-RPC, FileList / HDBits / PassThePopcorn /
//! TorrentPotato JSON), independently of the reference applications. A tracker answers one bounded
//! document per request (the transport caps bodies at 8 MiB). BTN also advances remote windows via the
//! shared `offset`/`limit` contract. Every request goes through the shared transport, so redirects,
//! timeouts, body caps, per-provider lanes and the rate-limit cooldown apply unchanged.
//!
//! Failure policy (fixed, tested): an unusable document (not the expected JSON/XML shape, an
//! authentication error code, more rows than the cap, or rows that are *all* invalid) fails the whole
//! fetch with a typed error; otherwise a malformed row is dropped on its own and counted as an item
//! warning, exactly like the generic feed. Secrets (API keys, passkeys, cookies, account passwords)
//! live only in sealed credentials and in the request; they are redacted from release titles and
//! never appear in errors, test results or logs. Locators that embed a passkey (download links) stay
//! in the private release payload.
use super::{
    IndexerContinuation, IndexerError, IndexerItemWarning, IndexerItemWarningCode, IndexerSearch,
    RawIndexerPage, Release, ReleaseFacts, ReleaseIdentifiers, ReleaseMetadata, Result,
    TorrentFacts, TvNumbering, TvSearchMode, clean_title, cooldown,
    feed::{self, FeedDomainTest, FeedOptions, FeedTest},
    locator, redact_secrets, valid_text,
};
use crate::api::MediaDomain;
use crate::providers::{
    IndexerAccess, ProviderSettings, TrackerKind, TrackerScope,
    http::{HttpError, HttpOperation, HttpRequestBody},
};
use chrono::{Datelike, TimeZone};
use roxmltree::Node;
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// Rows requested from a JSON tracker per call.
const FETCH_CEILING: u32 = 100;
const PTP_CEILING: u32 = 50;
const MAX_ITEMS: u32 = 500;
const TITLE_BYTES: usize = 2048;
const QUERY_BYTES: usize = 256;
/// BroadcastheNet documents an hourly call budget; a call-limit error pauses the lane this long.
const BTN_CALL_LIMIT_SECONDS: u32 = 900;
const BTN_MAX_OFFSET: u32 = 10 * FETCH_CEILING;
/// Torznab root categories used when a tracker reports no category of its own.
const TV_ROOT: u32 = 5000;
const MOVIE_ROOT: u32 = 2000;
const TV_ANIME: u32 = 5070;

struct Fetched {
    items: Vec<Release>,
    warnings: Vec<IndexerItemWarning>,
    below_minimum_seeders: u32,
    window: u32,
    next_window: Option<u32>,
    query_index: u32,
    query_count: u32,
    more_in_tier: bool,
}

struct Target<'a> {
    kind: TrackerKind,
    endpoint: &'a str,
    scope: &'a TrackerScope,
    domain: MediaDomain,
}

fn target(settings: &ProviderSettings, domain: MediaDomain) -> Result<Target<'_>> {
    let (kind, tv, movies) = settings.tracker_parts().ok_or(IndexerError::Unsupported)?;
    let scope = match domain {
        MediaDomain::Tv => tv.as_ref(),
        MediaDomain::Movies => movies.as_ref(),
    }
    .ok_or(IndexerError::Unsupported)?;
    Ok(Target {
        kind,
        endpoint: settings.endpoint(),
        scope,
        domain,
    })
}

fn request_domain(request: &IndexerSearch) -> MediaDomain {
    match request {
        IndexerSearch::Rss { media_type, .. } => *media_type,
        IndexerSearch::Tv { .. } => MediaDomain::Tv,
        IndexerSearch::Movie { .. } => MediaDomain::Movies,
    }
}
fn request_paging(request: &IndexerSearch) -> (u32, u32, u32) {
    match request {
        IndexerSearch::Rss {
            offset,
            query_index,
            limit,
            ..
        }
        | IndexerSearch::Tv {
            offset,
            query_index,
            limit,
            ..
        }
        | IndexerSearch::Movie {
            offset,
            query_index,
            limit,
            ..
        } => (*offset, *query_index, *limit),
    }
}

// ---------------------------------------------------------------------------------------------
// Transport helpers
// ---------------------------------------------------------------------------------------------

fn body_of(response: crate::providers::http::HttpResponse) -> Result<Vec<u8>> {
    if !(200..300).contains(&response.status) {
        return Err(IndexerError::Transport(HttpError::Transport));
    }
    Ok(response.body)
}
async fn get(
    operation: &HttpOperation<'_>,
    url: &str,
    params: &[(String, String)],
    headers: &[(String, String)],
) -> Result<Vec<u8>> {
    body_of(
        operation
            .request(url, params, headers, HttpRequestBody::Read)
            .await?,
    )
}
async fn post_json(
    operation: &HttpOperation<'_>,
    url: &str,
    headers: &[(String, String)],
    body: &Value,
) -> Result<Vec<u8>> {
    let bytes = serde_json::to_vec(body).map_err(|_| IndexerError::InvalidRequest)?;
    body_of(
        operation
            .request(url, &[], headers, HttpRequestBody::Json(bytes))
            .await?,
    )
}
fn text_body(bytes: Vec<u8>) -> Result<String> {
    String::from_utf8(bytes).map_err(|_| IndexerError::InvalidResponse)
}
fn json_body(bytes: &[u8]) -> Result<Value> {
    serde_json::from_slice(bytes).map_err(|_| IndexerError::InvalidResponse)
}
fn origin(endpoint: &str) -> Result<String> {
    let url = url::Url::parse(endpoint).map_err(|_| IndexerError::InvalidRequest)?;
    let host = url.host_str().ok_or(IndexerError::InvalidRequest)?;
    Ok(match url.port() {
        Some(port) => format!("{}://{host}:{port}", url.scheme()),
        None => format!("{}://{host}", url.scheme()),
    })
}
fn private_parameters(access: &IndexerAccess<'_>, domain: MediaDomain) -> Vec<(String, String)> {
    match domain {
        MediaDomain::Tv => access.tv_parameters,
        MediaDomain::Movies => access.movie_parameters,
    }
    .iter()
    .map(|p| (p.name.clone(), p.value.clone()))
    .collect()
}
fn cookie_header(access: &IndexerAccess<'_>) -> Vec<(String, String)> {
    access
        .cookie
        .map(|cookie| vec![("cookie".to_string(), cookie.to_string())])
        .unwrap_or_default()
}
fn credentials<'a>(access: &'a IndexerAccess<'_>) -> Result<(&'a str, &'a str)> {
    // A private tracker without an account is an authentication failure, found before any request.
    match (access.username, access.password) {
        (Some(user), Some(secret)) => Ok((user, secret)),
        _ => Err(IndexerError::Authentication),
    }
}

// ---------------------------------------------------------------------------------------------
// Query building
// ---------------------------------------------------------------------------------------------

fn query_text(value: &str) -> Result<String> {
    let cleaned = clean_title(value);
    if !valid_text(&cleaned, QUERY_BYTES) {
        return Err(IndexerError::InvalidRequest);
    }
    Ok(cleaned)
}
/// The episode designator appended to a title for trackers that only search by text.
fn episode_tag(numbering: &TvNumbering) -> Option<String> {
    Some(match numbering {
        TvNumbering::Episode { season, episode } => format!("S{season:02}E{episode:02}"),
        TvNumbering::Season { season } | TvNumbering::AnimeSeason { season, .. } => {
            format!("S{season:02}")
        }
        TvNumbering::Daily { date } => date.replace('-', " "),
        TvNumbering::DailySeason { year } => year.to_string(),
        TvNumbering::Special { episode_title } => clean_title(episode_title),
        TvNumbering::Anime {
            absolute_episode, ..
        } => format!("{absolute_episode:02}"),
    })
    .filter(|tag| !tag.is_empty())
}
fn tv_text(title: &str, numbering: &TvNumbering) -> Result<String> {
    let mut text = query_text(title)?;
    if let Some(tag) = episode_tag(numbering) {
        text.push(' ');
        text.push_str(&tag);
    }
    if !valid_text(&text, QUERY_BYTES) {
        return Err(IndexerError::InvalidRequest);
    }
    Ok(text)
}
fn movie_text(title: &str, year: Option<u16>) -> Result<String> {
    let mut text = query_text(title)?;
    if let Some(year) = year {
        text.push_str(&format!(" {year}"));
    }
    Ok(text)
}
fn imdb_digits(value: &str) -> Result<u64> {
    super::imdb(value)?
        .parse()
        .map_err(|_| IndexerError::InvalidRequest)
}
fn imdb_id(number: u64) -> String {
    format!("tt{number:07}")
}

// Keep secrets out of the plan. Queries in the same tier are continuations;
// later tiers are only attempted when the earlier search returned nothing.
type Parameters = Vec<(String, String)>;
enum Query {
    Feed(Option<String>),
    Btn(Value),
    Filelist(Parameters),
    Hdbits(Value),
    Ptp(Parameters),
    Potato(&'static str, String),
}
type Queries = Vec<(u8, Query)>;

fn titles<'a>(title: &'a str, aliases: &'a [String]) -> Result<Vec<&'a str>> {
    if aliases.len() > 16 {
        return Err(IndexerError::InvalidRequest);
    }
    let mut names = Vec::new();
    for name in std::iter::once(title).chain(aliases.iter().map(String::as_str)) {
        if !valid_text(name, QUERY_BYTES) {
            return Err(IndexerError::InvalidRequest);
        }
        let name = name.trim();
        if !names.contains(&name) {
            names.push(name);
        }
    }
    Ok(names)
}

fn validate_numbering(numbering: &TvNumbering) -> Result<()> {
    let valid = match numbering {
        TvNumbering::Episode { season, episode } => *season <= 9999 && *episode <= 9999,
        TvNumbering::Season { season } => *season <= 9999,
        TvNumbering::Daily { date } => {
            date.len() == 10
                && chrono::NaiveDate::parse_from_str(date, "%Y-%m-%d")
                    .is_ok_and(|d| d.to_string() == *date)
        }
        TvNumbering::DailySeason { year } => (1800..=9999).contains(year),
        TvNumbering::Special { episode_title } => valid_text(episode_title, QUERY_BYTES),
        TvNumbering::Anime {
            absolute_episode,
            season,
            episode,
        } => {
            (1..=999999).contains(absolute_episode)
                && season.is_some() == episode.is_some()
                && season.is_none_or(|n| (1..=9999).contains(&n))
                && episode.is_none_or(|n| (1..=9999).contains(&n))
        }
        TvNumbering::AnimeSeason {
            season,
            season_aliases,
        } => {
            (1..=9999).contains(season)
                && season_aliases.len() <= 16
                && season_aliases
                    .iter()
                    .all(|name| valid_text(name, QUERY_BYTES))
        }
    };
    if valid {
        Ok(())
    } else {
        Err(IndexerError::InvalidRequest)
    }
}

fn queries(t: &Target<'_>, request: &IndexerSearch) -> Result<Queries> {
    use TrackerKind::*;
    if t.domain != request_domain(request)
        || (!t.kind.searchable() && !matches!(request, IndexerSearch::Rss { .. }))
    {
        return Err(IndexerError::Unsupported);
    }
    let mut plan = Vec::new();
    match request {
        IndexerSearch::Rss { .. } => {
            let query = match t.kind {
                Nyaa | Fanzub | Iptorrents | Torrentleech => Query::Feed(None),
                Broadcasthenet => Query::Btn(json!({"age":"<=86400"})),
                Filelist => Query::Filelist(filelist_params(t, request, None, None)?),
                Hdbits => Query::Hdbits(json!({})),
                Passthepopcorn => Query::Ptp(ptp_params("", None)),
                Torrentpotato => Query::Potato("search", "-".into()),
            };
            plan.push((0, query));
        }
        IndexerSearch::Tv {
            title,
            aliases,
            tvdb_id,
            rage_id,
            imdb_id,
            numbering,
            search_mode,
            ..
        } => {
            validate_numbering(numbering)?;
            if [tvdb_id, rage_id]
                .iter()
                .any(|id| id.is_some_and(|n| n == 0 || n > i32::MAX as u32))
            {
                return Err(IndexerError::InvalidRequest);
            }
            let names = titles(title, aliases)?;
            let ids = *search_mode != TvSearchMode::Titles;
            let text = *search_mode != TvSearchMode::Ids;
            let fallback = u8::from(*search_mode != TvSearchMode::Both);
            match t.kind {
                Nyaa if text => nyaa_queries(
                    &mut plan,
                    &names,
                    numbering,
                    t.scope.anime_standard_format_search,
                ),
                Fanzub if text => {
                    let term =
                        fanzub_query(&names, numbering, t.scope.anime_standard_format_search)?;
                    plan.push((0, Query::Feed(Some(term))));
                }
                Broadcasthenet => {
                    if ids {
                        if let Some(id) = tvdb_id {
                            btn_queries(&mut plan, numbering, json!({"tvdb":id}))?;
                        } else if let Some(id) = rage_id {
                            btn_queries(&mut plan, numbering, json!({"tvrage":id}))?;
                        }
                    }
                    if text && (plan.is_empty() || *search_mode == TvSearchMode::Both) {
                        for title in names {
                            btn_queries(
                                &mut plan,
                                numbering,
                                json!({"series":query_text(title)?}),
                            )?;
                        }
                    }
                }
                Filelist => {
                    let (first, alternate) = match numbering {
                        TvNumbering::Episode { season, episode } => {
                            ((*season, Some(*episode)), None)
                        }
                        TvNumbering::Season { season }
                        | TvNumbering::AnimeSeason { season, .. } => ((*season, None), None),
                        TvNumbering::Anime {
                            absolute_episode,
                            season,
                            episode,
                        } => (
                            (0, Some(*absolute_episode)),
                            season.zip(*episode).map(|(s, e)| (s, Some(e))),
                        ),
                        _ => return Err(IndexerError::Unsupported),
                    };
                    // Both mode keeps every lookup and numbering in one tier.
                    // Otherwise each new numbering is an empty-result fallback.
                    let mut tier = 0;
                    if ids && let Some(id) = imdb_id {
                        let id = imdb_text(id)?;
                        for number in std::iter::once(first).chain(alternate) {
                            plan.push((
                                tier,
                                Query::Filelist(filelist_params(
                                    t,
                                    request,
                                    Some(("imdb", &id)),
                                    Some(number),
                                )?),
                            ));
                            tier += fallback;
                        }
                    }
                    if text {
                        for number in std::iter::once(first).chain(alternate) {
                            for name in &names {
                                plan.push((
                                    tier,
                                    Query::Filelist(filelist_params(
                                        t,
                                        request,
                                        Some(("name", &query_text(name)?)),
                                        Some(number),
                                    )?),
                                ));
                            }
                            tier += fallback;
                        }
                    }
                }
                Hdbits => {
                    if matches!(numbering, TvNumbering::Special { .. }) {
                        return Err(IndexerError::Unsupported);
                    }
                    if ids
                        && let Some(id) = tvdb_id
                        && let Some(filter) = hdbits_tv(*id, numbering)
                    {
                        plan.push((0, Query::Hdbits(filter)));
                    }
                    if text {
                        for name in names {
                            plan.push((
                                fallback,
                                Query::Hdbits(json!({"search":tv_text(name, numbering)?})),
                            ));
                        }
                    }
                }
                _ => return Err(IndexerError::Unsupported),
            }
        }
        IndexerSearch::Movie {
            title,
            aliases,
            year,
            imdb_id,
            ..
        } => {
            let names = titles(title, aliases)?;
            if year.is_some_and(|y| !(1800..=9999).contains(&y)) {
                return Err(IndexerError::InvalidRequest);
            }
            if let Some(id) = imdb_id
                && t.kind != Nyaa
            {
                let id = imdb_text(id)?;
                let query = match t.kind {
                    Filelist => {
                        Query::Filelist(filelist_params(t, request, Some(("imdb", &id)), None)?)
                    }
                    Hdbits => Query::Hdbits(json!({"imdb":{"id":imdb_digits(&id)?}})),
                    Passthepopcorn => Query::Ptp(ptp_params(&id, None)),
                    Torrentpotato => Query::Potato("imdbid", id),
                    _ => return Err(IndexerError::Unsupported),
                };
                plan.push((0, query));
            }
            if let Some(year) = year
                && (plan.is_empty() || t.kind == Hdbits)
            {
                for name in names {
                    let query = match t.kind {
                        Nyaa => Query::Feed(Some(format!("{name} {year}"))),
                        Filelist => Query::Filelist(filelist_params(
                            t,
                            request,
                            Some(("name", &movie_text(name, Some(*year))?)),
                            None,
                        )?),
                        Hdbits => Query::Hdbits(json!({"search":movie_text(name, Some(*year))?})),
                        Passthepopcorn => Query::Ptp(ptp_params(&query_text(name)?, Some(*year))),
                        Torrentpotato => Query::Potato("search", format!("{name} {year}")),
                        _ => return Err(IndexerError::Unsupported),
                    };
                    plan.push((1, query));
                }
            }
        }
    }
    if plan.is_empty() {
        return Err(IndexerError::Unsupported);
    }
    if plan.len() > super::MAX_QUERIES || super::query_index(request) as usize >= plan.len() {
        return Err(IndexerError::InvalidRequest);
    }
    Ok(plan)
}

// ---------------------------------------------------------------------------------------------
// JSON field helpers (trackers mix numbers and numeric strings freely)
// ---------------------------------------------------------------------------------------------

fn number(row: &Value, key: &str) -> Result<Option<u64>> {
    match row.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(n)) => n.as_u64().map(Some).ok_or(IndexerError::InvalidResponse),
        Some(Value::String(s)) if s.trim().is_empty() => Ok(None),
        Some(Value::String(s)) => s
            .trim()
            .parse::<u64>()
            .map(Some)
            .map_err(|_| IndexerError::InvalidResponse),
        Some(_) => Err(IndexerError::InvalidResponse),
    }
}
fn count(row: &Value, key: &str) -> Result<Option<u32>> {
    number(row, key)?
        .map(|n| u32::try_from(n).map_err(|_| IndexerError::InvalidResponse))
        .transpose()
}
fn string(row: &Value, key: &str) -> Option<String> {
    match row.get(key) {
        Some(Value::String(s)) if !s.trim().is_empty() => Some(s.trim().to_string()),
        Some(Value::Number(n)) => Some(n.to_string()),
        _ => None,
    }
}
fn flag(row: &Value, key: &str) -> Option<bool> {
    match row.get(key) {
        Some(Value::Bool(b)) => Some(*b),
        Some(Value::Number(n)) => n.as_u64().map(|n| n != 0),
        Some(Value::String(s)) => match s.trim().to_ascii_lowercase().as_str() {
            "yes" | "true" | "1" => Some(true),
            "no" | "false" | "0" => Some(false),
            _ => None,
        },
        _ => None,
    }
}
fn unix_date(seconds: u64) -> Result<String> {
    let seconds = i64::try_from(seconds).map_err(|_| IndexerError::InvalidResponse)?;
    chrono::DateTime::from_timestamp(seconds, 0)
        .map(|d| d.to_rfc3339_opts(chrono::SecondsFormat::Secs, true))
        .ok_or(IndexerError::InvalidResponse)
}
/// A `YYYY-MM-DD HH:MM:SS` value in UTC.
fn utc_text_date(value: &str) -> Result<String> {
    chrono::NaiveDateTime::parse_from_str(value.trim(), "%Y-%m-%d %H:%M:%S")
        .map(|d| {
            d.and_utc()
                .to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
        })
        .map_err(|_| IndexerError::InvalidResponse)
}
fn last_sunday(year: i32, month: u32) -> Option<chrono::NaiveDate> {
    let mut day = chrono::NaiveDate::from_ymd_opt(year, month, 31)?;
    while day.weekday() != chrono::Weekday::Sun {
        day = day.pred_opt()?;
    }
    Some(day)
}
/// FileList stamps uploads in Romanian local time (UTC+2, UTC+3 from the last Sunday of March 01:00 UTC
/// until the last Sunday of October 01:00 UTC). The fold hour at the autumn change reads as summer time.
fn bucharest_date(value: &str) -> Result<String> {
    if let Ok(instant) = chrono::DateTime::parse_from_rfc3339(value.trim()) {
        return Ok(instant
            .with_timezone(&chrono::Utc)
            .to_rfc3339_opts(chrono::SecondsFormat::Secs, true));
    }
    let local = chrono::NaiveDateTime::parse_from_str(value.trim(), "%Y-%m-%d %H:%M:%S")
        .map_err(|_| IndexerError::InvalidResponse)?;
    let year = local.date().year();
    let at = |date: Option<chrono::NaiveDate>| {
        date.and_then(|d| d.and_hms_opt(1, 0, 0))
            .map(|d| d.and_utc())
    };
    let (start, end) = at(last_sunday(year, 3))
        .zip(at(last_sunday(year, 10)))
        .ok_or(IndexerError::InvalidResponse)?;
    let summer = chrono::Utc.from_utc_datetime(&(local - chrono::Duration::hours(3)));
    if (start - chrono::Duration::hours(1)..start).contains(&summer) {
        return Err(IndexerError::InvalidResponse);
    }
    let utc = if summer >= start && summer < end {
        summer
    } else {
        chrono::Utc.from_utc_datetime(&(local - chrono::Duration::hours(2)))
    };
    Ok(utc.to_rfc3339_opts(chrono::SecondsFormat::Secs, true))
}

// ---------------------------------------------------------------------------------------------
// Release assembly
// ---------------------------------------------------------------------------------------------

struct Row {
    kind: TrackerKind,
    id: String,
    title: String,
    size: Option<u64>,
    published_at: String,
    seeders: Option<u32>,
    leechers: Option<u32>,
    download_url: String,
    info_url: Option<String>,
    info_hash: Option<String>,
    imdb: Option<String>,
    tvdb: Option<u32>,
    free: Option<bool>,
    internal: Option<bool>,
    scene: Option<bool>,
    category: u32,
}
fn build(row: Row, domain: MediaDomain) -> Result<Release> {
    if !valid_text(&row.title, TITLE_BYTES) || row.id.is_empty() || row.id.len() > 128 {
        return Err(IndexerError::InvalidResponse);
    }
    let download_url = locator(&row.download_url, true)?;
    let info_url = row
        .info_url
        .as_deref()
        .and_then(|url| locator(url, false).ok());
    let info_hash = row
        .info_hash
        .map(|hash| {
            if hash.len() == 40 && hash.bytes().all(|b| b.is_ascii_hexdigit()) {
                Ok(hash.to_ascii_lowercase())
            } else {
                Err(IndexerError::InvalidResponse)
            }
        })
        .transpose()?;
    let peers = row
        .seeders
        .zip(row.leechers)
        .map(|(s, l)| s.checked_add(l).ok_or(IndexerError::InvalidResponse))
        .transpose()?;
    let identifiers = match domain {
        MediaDomain::Tv => ReleaseIdentifiers::Tv {
            tvdb_id: row.tvdb,
            tvmaze_id: None,
            tvrage_id: None,
            tmdb_id: None,
            imdb_id: row.imdb,
        },
        MediaDomain::Movies => ReleaseIdentifiers::Movie {
            tmdb_id: None,
            imdb_id: row.imdb,
        },
    };
    Ok(Release {
        metadata: ReleaseMetadata {
            title: Some(row.title),
            size_bytes: row.size.filter(|n| *n > 0),
            published_at: row.published_at,
            categories: vec![row.category],
            seeders: row.seeders,
            leechers: row.leechers,
            peers,
            languages: Vec::new(),
        },
        guid: Some(format!("{}:{}", row.kind.name(), row.id)),
        download_url,
        facts: ReleaseFacts {
            identifiers,
            scene: row.scene,
            nuked: None,
            subtitles: Vec::new(),
            has_subtitles: None,
            comments_url: None,
            info_url,
            torrent: Some(TorrentFacts {
                info_hash,
                magnet_url: None,
                download_volume_factor: row.free.map(|free| if free { 0.0 } else { 1.0 }),
                upload_volume_factor: None,
                minimum_ratio: None,
                minimum_seed_seconds: None,
                internal: row.internal,
            }),
        },
        attributes: BTreeMap::new(),
    })
}
fn rows_to_releases<T>(
    rows: impl Iterator<Item = T>,
    mut parse: impl FnMut(T) -> Result<Release>,
) -> Result<(Vec<Release>, Vec<IndexerItemWarning>)> {
    let mut items = Vec::new();
    let mut warnings = Vec::new();
    let mut ids = std::collections::BTreeSet::new();
    let mut raw = 0usize;
    for row in rows {
        if raw >= MAX_ITEMS as usize {
            return Err(IndexerError::InvalidResponse);
        }
        let index = raw as u32;
        raw += 1;
        match parse(row) {
            Ok(release) if release.guid.as_ref().is_none_or(|g| ids.insert(g.clone())) => {
                items.push(release)
            }
            Ok(_) | Err(_) => warnings.push(IndexerItemWarning {
                index,
                code: IndexerItemWarningCode::InvalidItem,
            }),
        }
    }
    if items.is_empty() && !warnings.is_empty() {
        return Err(IndexerError::InvalidResponse);
    }
    Ok((items, warnings))
}

// ---------------------------------------------------------------------------------------------
// RSS trackers: Nyaa, IPTorrents, Torrentleech (torrent) and Fanzub (NZB)
// ---------------------------------------------------------------------------------------------

fn nyaa_queries(plan: &mut Queries, names: &[&str], numbering: &TvNumbering, standard: bool) {
    let mut add = |term| plan.push((0, Query::Feed(Some(term))));
    for name in names {
        match numbering {
            TvNumbering::Anime {
                absolute_episode,
                season,
                episode,
            } => {
                add(format!("{name} {absolute_episode}"));
                if *absolute_episode < 10 {
                    add(format!("{name} {absolute_episode:02}"));
                }
                if standard && let (Some(season), Some(episode)) = (season, episode) {
                    add(format!("{name} s{season:02}e{episode:02}"));
                }
            }
            TvNumbering::Episode { season, episode } if standard && *season > 0 && *episode > 0 => {
                add(format!("{name} s{season:02}e{episode:02}"));
            }
            TvNumbering::Season { season } if standard && *season > 0 => {
                add(format!("{name} s{season:02}"))
            }
            TvNumbering::AnimeSeason {
                season,
                season_aliases,
            } => {
                if season_aliases
                    .iter()
                    .any(|alias| alias.eq_ignore_ascii_case(name))
                {
                    add(name.to_string());
                } else if standard {
                    add(format!("{name} s{season:02}"));
                }
            }
            TvNumbering::Special { episode_title } => add(format!("{name} {episode_title}")),
            _ => {}
        }
    }
    if let TvNumbering::AnimeSeason { season_aliases, .. } = numbering {
        for (i, alias) in season_aliases.iter().enumerate() {
            if !names.iter().any(|name| name.eq_ignore_ascii_case(alias))
                && !season_aliases[..i]
                    .iter()
                    .any(|name| name.eq_ignore_ascii_case(alias))
            {
                add(alias.clone());
            }
        }
    }
}

fn fanzub_query(names: &[&str], numbering: &TvNumbering, standard: bool) -> Result<String> {
    let mut terms = Vec::new();
    let mut append = |tag: String| -> Result<()> {
        for name in names {
            let title = query_text(name)?;
            terms.push(format!("\"{title} {tag}\""));
            terms.push(format!("\"{title} - {tag}\""));
        }
        Ok(())
    };
    match numbering {
        TvNumbering::Anime {
            absolute_episode,
            season,
            episode,
        } => {
            append(format!("{absolute_episode:02}"))?;
            if standard && let (Some(season), Some(episode)) = (season, episode) {
                append(format!("S{season:02}E{episode:02}"))?;
            }
        }
        TvNumbering::Episode { season, episode } if standard && *season > 0 && *episode > 0 => {
            append(format!("S{season:02}E{episode:02}"))?
        }
        TvNumbering::Season { season } | TvNumbering::AnimeSeason { season, .. }
            if standard && *season > 0 =>
        {
            append(format!("S{season:02}"))?
        }
        _ => return Err(IndexerError::Unsupported),
    }
    let combined = terms.join("|");
    if combined.len() > super::MAX_QUERY_TEXT_BYTES {
        return Err(IndexerError::InvalidRequest);
    }
    Ok(combined)
}

fn merged(
    defaults: &[(&str, &str)],
    private: Vec<(String, String)>,
    extra: Vec<(String, String)>,
) -> Vec<(String, String)> {
    let mut params: Vec<(String, String)> = defaults
        .iter()
        .filter(|(name, _)| {
            !private
                .iter()
                .any(|(own, _)| own.eq_ignore_ascii_case(name))
        })
        .map(|(n, v)| (n.to_string(), v.to_string()))
        .collect();
    params.extend(private);
    params.extend(extra);
    params
}

async fn fetch_rss(
    operation: &HttpOperation<'_>,
    t: &Target<'_>,
    access: &IndexerAccess<'_>,
    term: Option<String>,
) -> Result<(Vec<Release>, Vec<IndexerItemWarning>)> {
    let base = url::Url::parse(t.endpoint).map_err(|_| IndexerError::InvalidRequest)?;
    let mut private = private_parameters(access, t.domain);
    let search = |key: &str, private: &mut Parameters| {
        if let Some(term) = term {
            private.retain(|(name, _)| !name.eq_ignore_ascii_case(key));
            vec![(key.to_string(), term)]
        } else {
            vec![]
        }
    };
    let (url, params, options) = match t.kind {
        TrackerKind::Nyaa => {
            // Keep existing c/f deployments on the matching q dialect.
            let short = private
                .iter()
                .any(|(name, _)| matches!(name.as_str(), "c" | "f"));
            let (category, filter, key) = if short {
                ("c", "f", "q")
            } else {
                ("cats", "filter", "term")
            };
            let extra = search(key, &mut private);
            // An explicitly supplied RSS page describes the complete selector
            // set, including a deliberately unfiltered imported feed.
            let defaults = [("page", "rss"), (category, "1_0"), (filter, "1")];
            let explicit = private.iter().any(|(k, v)| k == "page" && v == "rss");
            (
                t.endpoint.to_string(),
                merged(if explicit { &[] } else { &defaults }, private, extra),
                FeedOptions {
                    description_size: false,
                    default_category: (t.domain == MediaDomain::Tv).then_some(TV_ANIME),
                    ..FeedOptions::default()
                },
            )
        }
        TrackerKind::Fanzub => {
            let extra = search("q", &mut private);
            let params = merged(&[("cat", "anime"), ("max", "100")], private, extra);
            let body =
                text_body(get(operation, t.endpoint, &params, &cookie_header(access)).await?)?;
            return cooldown(operation, parse_nzb_feed(&body, &base, t.domain));
        }
        TrackerKind::Iptorrents => (
            t.endpoint.to_string(),
            private,
            FeedOptions {
                description_size: true,
                default_category: None,
                ..FeedOptions::default()
            },
        ),
        TrackerKind::Torrentleech => {
            let key = access.api_key.ok_or(IndexerError::Authentication)?;
            if matches!(key, "." | "..") {
                return Err(IndexerError::InvalidRequest);
            }
            let mut keyed = base.clone();
            keyed
                .path_segments_mut()
                .map_err(|_| IndexerError::InvalidRequest)?
                .pop_if_empty()
                .push(key);
            (
                keyed.to_string(),
                private,
                FeedOptions {
                    description_size: true,
                    default_category: None,
                    ..FeedOptions::default()
                },
            )
        }
        _ => return Err(IndexerError::Unsupported),
    };
    let headers = cookie_header(access);
    let body = if t.kind == TrackerKind::Iptorrents
        && params
            .iter()
            .any(|(name, value)| name == "download" && value.is_empty())
    {
        // IPTorrents direct feeds use bare selectors and semicolons. Encode
        // each value before joining; a passkey cannot inject another selector.
        let mut query = String::new();
        for (name, value) in &params {
            if !query.is_empty() {
                query.push(';');
            }
            query.push_str(name);
            if !value.is_empty() {
                query.push('=');
                query.extend(url::form_urlencoded::byte_serialize(value.as_bytes()));
            }
        }
        let mut direct = base.clone();
        direct.set_query(Some(&query));
        operation
            .locator(&direct, &headers, HttpRequestBody::Read)
            .await?
            .body
    } else {
        get(operation, &url, &params, &headers).await?
    };
    let body = text_body(body)?;
    let parsed = cooldown(
        operation,
        feed::parse_feed_with(&body, &base, t.domain, options),
    )?;
    Ok((parsed.items, parsed.warnings))
}

/// Fanzub: an RSS 2.0 feed whose items carry an NZB enclosure. There is no torrent, no seeder data
/// and no category vocabulary: everything it lists is anime.
fn parse_nzb_feed(
    input: &str,
    base: &url::Url,
    domain: MediaDomain,
) -> Result<(Vec<Release>, Vec<IndexerItemWarning>)> {
    let doc = super::xml(input.strip_prefix('\u{feff}').unwrap_or(input))?;
    let root = doc.root_element();
    if root.tag_name().name() != "rss" || root.tag_name().namespace().is_some() {
        return Err(IndexerError::InvalidResponse);
    }
    let channel = super::child(root, "channel")?.ok_or(IndexerError::InvalidResponse)?;
    let mut items = Vec::new();
    let mut warnings = Vec::new();
    let mut guids = std::collections::BTreeSet::new();
    let mut raw = 0usize;
    for item in channel.children().filter(|n| n.has_tag_name("item")) {
        if raw >= MAX_ITEMS as usize {
            return Err(IndexerError::InvalidResponse);
        }
        let index = raw as u32;
        raw += 1;
        match nzb_item(item, base, domain) {
            Ok(release)
                if release
                    .guid
                    .as_ref()
                    .is_none_or(|guid| guids.insert(guid.clone())) =>
            {
                items.push(release)
            }
            Ok(_) | Err(_) => warnings.push(IndexerItemWarning {
                index,
                code: IndexerItemWarningCode::InvalidItem,
            }),
        }
    }
    if items.is_empty() && !warnings.is_empty() {
        return Err(IndexerError::InvalidResponse);
    }
    Ok((items, warnings))
}
fn element_text(item: Node<'_, '_>, name: &str) -> Option<String> {
    item.children()
        .find(|n| {
            n.is_element() && n.tag_name().name() == name && n.tag_name().namespace().is_none()
        })
        .map(|n| n.children().filter_map(|c| c.text()).collect::<String>())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}
fn nzb_item(item: Node<'_, '_>, base: &url::Url, domain: MediaDomain) -> Result<Release> {
    let title = element_text(item, "title").ok_or(IndexerError::InvalidResponse)?;
    let title = html_escape::decode_html_entities(&title).into_owned();
    if !valid_text(&title, TITLE_BYTES) {
        return Err(IndexerError::InvalidResponse);
    }
    let published =
        feed::feed_date(&element_text(item, "pubDate").ok_or(IndexerError::InvalidResponse)?)?;
    let explicit_nzb = |mime: &str| {
        mime.eq_ignore_ascii_case("application/x-nzb")
            || mime.eq_ignore_ascii_case("application/nzb")
    };
    let mut enclosures = item.children().filter(|n| {
        n.is_element()
            && n.tag_name().name() == "enclosure"
            && n.tag_name().namespace().is_none()
            && n.attribute("url").is_some_and(|u| !u.trim().is_empty())
    });
    let enclosure = enclosures
        .clone()
        .find(|n| n.attribute("type").is_some_and(explicit_nzb))
        .or_else(|| {
            enclosures.find(|n| {
                n.attribute("type")
                    .is_none_or(|mime| mime.eq_ignore_ascii_case("application/octet-stream"))
            })
        })
        .ok_or(IndexerError::InvalidResponse)?;
    let url = base
        .join(enclosure.attribute("url").unwrap_or("").trim())
        .map_err(|_| IndexerError::InvalidResponse)?;
    let download_url = locator(url.as_str(), false)?;
    let size = enclosure
        .attribute("length")
        .map(|n| {
            n.trim()
                .parse::<u64>()
                .map_err(|_| IndexerError::InvalidResponse)
        })
        .transpose()?
        .filter(|n| *n > 0);
    let guid = element_text(item, "guid").unwrap_or_else(|| download_url.clone());
    let info_url = element_text(item, "link")
        .or_else(|| Some(guid.clone()))
        .and_then(|link| locator(&link, false).ok());
    let _ = domain;
    Ok(Release {
        metadata: ReleaseMetadata {
            title: Some(title),
            size_bytes: size,
            published_at: published,
            categories: vec![TV_ANIME],
            seeders: None,
            leechers: None,
            peers: None,
            languages: Vec::new(),
        },
        guid: Some(guid),
        download_url,
        facts: ReleaseFacts {
            identifiers: ReleaseIdentifiers::Tv {
                tvdb_id: None,
                tvmaze_id: None,
                tvrage_id: None,
                tmdb_id: None,
                imdb_id: None,
            },
            scene: None,
            nuked: None,
            subtitles: Vec::new(),
            has_subtitles: None,
            comments_url: None,
            info_url,
            torrent: None,
        },
        attributes: BTreeMap::new(),
    })
}

// ---------------------------------------------------------------------------------------------
// BroadcastheNet (JSON-RPC)
// ---------------------------------------------------------------------------------------------

fn btn_queries(plan: &mut Queries, numbering: &TvNumbering, mut criteria: Value) -> Result<()> {
    // One series lookup can have two independent result sets. They share a tier
    // so an episode match does not suppress a season pack, or vice versa.
    let numbered = |episode: u32| {
        let wildcard = if (1..100).contains(&episode) { "%" } else { "" };
        format!("{wildcard}{episode:02}")
    };
    let (category, name) = match numbering {
        TvNumbering::Episode { season, episode } => {
            ("Episode", format!("S{season:02}%E{}%", numbered(*episode)))
        }
        TvNumbering::Season { season } | TvNumbering::AnimeSeason { season, .. } => {
            criteria["category"] = json!("Season");
            criteria["name"] = json!(format!("Season {season}%"));
            plan.push((0, Query::Btn(criteria.clone())));
            ("Episode", format!("S{season:02}E%"))
        }
        TvNumbering::Anime {
            season: Some(season),
            episode: Some(episode),
            ..
        } => {
            criteria["category"] = json!("Episode");
            criteria["name"] = json!(format!("S{season:02}E{}", numbered(*episode)));
            plan.push((0, Query::Btn(criteria.clone())));
            ("Season", format!("Season {season}%"))
        }
        TvNumbering::Daily { date } => ("Episode", date.replace('-', ".")),
        TvNumbering::DailySeason { year } => ("Episode", format!("{year}%")),
        TvNumbering::Special { episode_title } => {
            ("Episode", format!("%{}%", query_text(episode_title)?))
        }
        // BTN has no absolute-number selector; retain the series-only search.
        TvNumbering::Anime { .. } => {
            plan.push((0, Query::Btn(criteria)));
            return Ok(());
        }
    };
    criteria["category"] = json!(category);
    criteria["name"] = Value::String(name);
    plan.push((0, Query::Btn(criteria)));
    Ok(())
}
fn btn_resolution_category(resolution: &str) -> u32 {
    match resolution {
        "SD" | "Portable Device" => 5030,
        "2160p" | "4K" => 5045,
        "" => TV_ROOT,
        _ => 5040,
    }
}
fn parse_btn(
    body: &[u8],
    domain: MediaDomain,
) -> Result<(Vec<Release>, Vec<IndexerItemWarning>, Option<u32>)> {
    let value = json_body(body)?;
    if let Some(error) = value.get("error").filter(|e| !e.is_null()) {
        return Err(match error.get("code").and_then(Value::as_i64) {
            Some(-32001) => IndexerError::Authentication,
            Some(-32002) => IndexerError::RateLimited {
                retry_after_seconds: Some(BTN_CALL_LIMIT_SECONDS),
            },
            _ => IndexerError::InvalidResponse,
        });
    }
    let result = value.get("result").ok_or(IndexerError::InvalidResponse)?;
    // PHP serializes an empty torrent map as an empty array.
    let rows: Vec<&Value> = match result.get("torrents") {
        Some(Value::Object(map)) => map.values().collect(),
        Some(Value::Array(list)) if list.is_empty() => Vec::new(),
        _ => return Err(IndexerError::InvalidResponse),
    };
    if rows.len() > FETCH_CEILING as usize {
        return Err(IndexerError::InvalidResponse);
    }
    let (items, warnings) = rows_to_releases(rows.into_iter(), |row| {
        let origin = string(row, "Origin").unwrap_or_default();
        build(
            Row {
                kind: TrackerKind::Broadcasthenet,
                id: string(row, "TorrentID").ok_or(IndexerError::InvalidResponse)?,
                title: string(row, "ReleaseName").ok_or(IndexerError::InvalidResponse)?,
                size: number(row, "Size")?,
                published_at: unix_date(
                    number(row, "Time")?.ok_or(IndexerError::InvalidResponse)?,
                )?,
                seeders: count(row, "Seeders")?,
                leechers: count(row, "Leechers")?,
                download_url: string(row, "DownloadURL").ok_or(IndexerError::InvalidResponse)?,
                info_url: None,
                info_hash: string(row, "InfoHash"),
                imdb: number(row, "ImdbID")?.filter(|n| *n > 0).map(imdb_id),
                tvdb: count(row, "TvdbID")?.filter(|n| *n > 0),
                free: None,
                internal: Some(origin == "Internal"),
                scene: Some(origin == "Scene"),
                category: btn_resolution_category(&string(row, "Resolution").unwrap_or_default()),
            },
            domain,
        )
    })?;
    Ok((items, warnings, count(result, "results")?))
}
async fn fetch_btn(
    operation: &HttpOperation<'_>,
    t: &Target<'_>,
    access: &IndexerAccess<'_>,
    criteria: Value,
    window: u32,
) -> Result<(Vec<Release>, Vec<IndexerItemWarning>, Option<u32>)> {
    let key = access.api_key.ok_or(IndexerError::Authentication)?;
    let body = json!({
        "jsonrpc": "2.0",
        "id": "hrrdarr",
        "method": "getTorrents",
        "params": [key, criteria, FETCH_CEILING, window],
    });
    let payload = serde_json::to_vec(&body).map_err(|_| IndexerError::InvalidRequest)?;
    let bytes = body_of(
        operation
            .paced_request(
                t.endpoint,
                &[],
                &[],
                HttpRequestBody::Json(payload),
                super::BTN_WINDOW_INTERVAL,
            )
            .await?,
    )?;
    cooldown(operation, parse_btn(&bytes, t.domain))
}

// ---------------------------------------------------------------------------------------------
// FileList (JSON, HTTP basic authentication with the passkey)
// ---------------------------------------------------------------------------------------------

fn filelist_params(
    t: &Target<'_>,
    request: &IndexerSearch,
    lookup: Option<(&str, &str)>,
    numbers: Option<(u32, Option<u32>)>,
) -> Result<Parameters> {
    let anime = t.scope.anime_categories.as_slice();
    let regular: &[u32] = match (t.domain, t.scope.categories.as_slice(), anime) {
        (MediaDomain::Tv, [], []) => &[21, 23, 27],
        (MediaDomain::Movies, [], _) => &[1, 4, 6, 19],
        (_, configured, _) => configured,
    };
    let (primary, extra): (&[u32], &[u32]) = match request {
        IndexerSearch::Rss { .. } => (regular, anime),
        IndexerSearch::Tv {
            numbering: TvNumbering::Anime { .. } | TvNumbering::AnimeSeason { .. },
            ..
        } => (anime, &[]),
        _ => (regular, &[]),
    };
    if primary.is_empty() && extra.is_empty() {
        return Err(IndexerError::Unsupported);
    }
    let ids = primary
        .iter()
        .chain(extra.iter().filter(|id| !primary.contains(id)))
        .map(u32::to_string)
        .collect::<Vec<_>>()
        .join(",");
    let action = if lookup.is_some() {
        "search-torrents"
    } else {
        "latest-torrents"
    };
    let mut params = vec![("action".into(), action.into()), ("category".into(), ids)];
    if let Some((kind, value)) = lookup {
        params.push(("type".into(), kind.into()));
        params.push(("query".into(), value.into()));
    }
    if let Some((season, episode)) = numbers {
        params.push(("season".into(), season.to_string()));
        if let Some(episode) = episode {
            params.push(("episode".into(), episode.to_string()));
        }
    }
    Ok(params)
}

fn passkey_locator(origin: &str, id: &str, passkey: &str) -> String {
    let query = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("id", id)
        .append_pair("passkey", passkey)
        .finish();
    format!("{origin}/download.php?{query}")
}

fn imdb_text(value: &str) -> Result<String> {
    Ok(format!("tt{}", super::imdb(value)?))
}
fn parse_filelist(
    body: &[u8],
    domain: MediaDomain,
    origin: &str,
    passkey: &str,
) -> Result<(Vec<Release>, Vec<IndexerItemWarning>)> {
    let value = json_body(body)?;
    let rows = match &value {
        Value::Array(rows) => rows,
        Value::Object(map) if map.contains_key("error") => {
            return Err(IndexerError::Authentication);
        }
        _ => return Err(IndexerError::InvalidResponse),
    };
    rows_to_releases(rows.iter(), |row| {
        let id = string(row, "id").ok_or(IndexerError::InvalidResponse)?;
        build(
            Row {
                kind: TrackerKind::Filelist,
                info_url: Some(format!("{origin}/details.php?id={id}")),
                download_url: string(row, "download_link")
                    .unwrap_or_else(|| passkey_locator(origin, &id, passkey)),
                id,
                title: string(row, "name").ok_or(IndexerError::InvalidResponse)?,
                size: number(row, "size")?,
                published_at: bucharest_date(
                    &string(row, "upload_date").ok_or(IndexerError::InvalidResponse)?,
                )?,
                seeders: count(row, "seeders")?,
                leechers: count(row, "leechers")?,
                info_hash: None,
                imdb: string(row, "imdb")
                    .and_then(|v| imdb_digits(&v).ok())
                    .map(imdb_id),
                tvdb: None,
                free: flag(row, "freeleech"),
                internal: flag(row, "internal"),
                scene: None,
                category: match domain {
                    MediaDomain::Tv => TV_ROOT,
                    MediaDomain::Movies => MOVIE_ROOT,
                },
            },
            domain,
        )
    })
}
async fn fetch_filelist(
    operation: &HttpOperation<'_>,
    t: &Target<'_>,
    access: &IndexerAccess<'_>,
    params: Parameters,
) -> Result<(Vec<Release>, Vec<IndexerItemWarning>)> {
    let (user, passkey) = credentials(access)?;
    let basic = crate::providers::http::basic_auth(user, passkey);
    let bytes = get(
        operation,
        t.endpoint,
        &params,
        &[("authorization".into(), basic)],
    )
    .await?;
    cooldown(
        operation,
        parse_filelist(&bytes, t.domain, &origin(t.endpoint)?, passkey),
    )
}

// ---------------------------------------------------------------------------------------------
// HDBits (JSON POST with the account in the body)
// ---------------------------------------------------------------------------------------------

fn hdbits_tv(id: u32, numbering: &TvNumbering) -> Option<Value> {
    Some(match numbering {
        TvNumbering::Episode { season, episode }
        | TvNumbering::Anime {
            season: Some(season),
            episode: Some(episode),
            ..
        } => {
            json!({"tvdb":{"id":id,"season":season,"episode":episode}})
        }
        TvNumbering::Season { season } | TvNumbering::AnimeSeason { season, .. } => {
            json!({"tvdb":{"id":id,"season":season}})
        }
        TvNumbering::Daily { date } => json!({"tvdb":{"id":id},"search":date}),
        TvNumbering::DailySeason { year } => json!({"tvdb":{"id":id},"search":format!("{year}-")}),
        TvNumbering::Anime { .. } | TvNumbering::Special { .. } => return None,
    })
}

fn hdbits_body(t: &Target<'_>, access: &IndexerAccess<'_>, mut body: Value) -> Result<Value> {
    let (user, passkey) = credentials(access)?;
    let categories: &[u32] = match (t.domain, t.scope.categories.as_slice()) {
        (MediaDomain::Tv, []) => &[2, 3],
        (MediaDomain::Movies, []) => &[1],
        (_, configured) => configured,
    };
    body["username"] = json!(user);
    body["passkey"] = json!(passkey);
    body["limit"] = json!(FETCH_CEILING);
    body["category"] = json!(categories);
    body["codec"] = json!(t.scope.codecs);
    body["medium"] = json!(t.scope.mediums);
    Ok(body)
}

fn parse_hdbits(
    body: &[u8],
    domain: MediaDomain,
    origin: &str,
    passkey: &str,
) -> Result<(Vec<Release>, Vec<IndexerItemWarning>)> {
    let value = json_body(body)?;
    match value.get("status").and_then(Value::as_i64) {
        Some(0) => {}
        // Missing credentials and failed authentication.
        Some(4 | 5) => return Err(IndexerError::Authentication),
        _ => return Err(IndexerError::InvalidResponse),
    }
    let rows = value
        .get("data")
        .and_then(Value::as_array)
        .ok_or(IndexerError::InvalidResponse)?;
    if rows.len() > FETCH_CEILING as usize {
        return Err(IndexerError::InvalidResponse);
    }
    rows_to_releases(rows.iter(), |row| {
        let id = string(row, "id").ok_or(IndexerError::InvalidResponse)?;
        build(
            Row {
                kind: TrackerKind::Hdbits,
                download_url: passkey_locator(origin, &id, passkey),
                info_url: Some(format!("{origin}/details.php?id={id}")),
                id,
                title: string(row, "name").ok_or(IndexerError::InvalidResponse)?,
                size: number(row, "size")?,
                published_at: match number(row, "utadded")? {
                    Some(seconds) => unix_date(seconds)?,
                    None => {
                        utc_text_date(&string(row, "added").ok_or(IndexerError::InvalidResponse)?)?
                    }
                },
                seeders: count(row, "seeders")?,
                leechers: count(row, "leechers")?,
                info_hash: string(row, "hash"),
                imdb: row
                    .get("imdb")
                    .and_then(|v| number(v, "id").ok().flatten())
                    .filter(|n| *n > 0)
                    .map(imdb_id),
                tvdb: row
                    .get("tvdb")
                    .and_then(|v| count(v, "id").ok().flatten())
                    .filter(|n| *n > 0),
                free: flag(row, "freeleech"),
                // HDBits origin codes: 1 internal, 2 scene.
                internal: number(row, "type_origin")?.map(|n| n == 1),
                scene: number(row, "type_origin")?.map(|n| n == 2),
                category: match domain {
                    MediaDomain::Tv => TV_ROOT,
                    MediaDomain::Movies => MOVIE_ROOT,
                },
            },
            domain,
        )
    })
}
async fn fetch_hdbits(
    operation: &HttpOperation<'_>,
    t: &Target<'_>,
    access: &IndexerAccess<'_>,
    filter: Value,
) -> Result<(Vec<Release>, Vec<IndexerItemWarning>)> {
    let (_, passkey) = credentials(access)?;
    let bytes = post_json(operation, t.endpoint, &[], &hdbits_body(t, access, filter)?).await?;
    cooldown(
        operation,
        parse_hdbits(&bytes, t.domain, &origin(t.endpoint)?, passkey),
    )
}

// ---------------------------------------------------------------------------------------------
// PassThePopcorn (JSON, ApiUser / ApiKey headers; movies only)
// ---------------------------------------------------------------------------------------------

fn ptp_params(term: &str, year: Option<u16>) -> Parameters {
    let mut params = vec![
        ("action".into(), "advanced".into()),
        ("json".into(), "noredirect".into()),
        ("grouping".into(), "0".into()),
        ("order_by".into(), "time".into()),
        ("order_way".into(), "desc".into()),
        ("searchstr".into(), term.into()),
    ];
    if let Some(year) = year {
        params.push(("year".into(), year.to_string()));
    }
    params
}
fn parse_ptp(
    body: &[u8],
    domain: MediaDomain,
    origin: &str,
) -> Result<(Vec<Release>, Vec<IndexerItemWarning>)> {
    let value = json_body(body)?;
    if value.get("Result").and_then(Value::as_str) == Some("Error") {
        return Err(IndexerError::Authentication);
    }
    let auth_key = string(&value, "AuthKey");
    let pass_key = string(&value, "PassKey");
    if auth_key.is_some() != pass_key.is_some() {
        return Err(IndexerError::InvalidResponse);
    }
    let groups = value
        .get("Movies")
        .and_then(Value::as_array)
        .ok_or(IndexerError::InvalidResponse)?;
    // The 50-row limit is per ungrouped page, not per movie.
    let mut flat = Vec::new();
    for group in groups {
        let torrents = group
            .get("Torrents")
            .and_then(Value::as_array)
            .ok_or(IndexerError::InvalidResponse)?;
        if flat.len() + torrents.len() > PTP_CEILING as usize {
            return Err(IndexerError::InvalidResponse);
        }
        flat.extend(torrents.iter().map(|t| (group, t)));
    }
    let (mut items, warnings) = rows_to_releases(flat.into_iter(), |(group, row)| {
        let id = string(row, "Id").ok_or(IndexerError::InvalidResponse)?;
        let title = string(row, "ReleaseName")
            .or_else(|| {
                let name = string(group, "Title")?;
                let mut parts = vec![name, string(group, "Year").unwrap_or_default()];
                parts.extend(
                    ["Resolution", "Source", "Codec"].map(|k| string(row, k).unwrap_or_default()),
                );
                Some(
                    parts
                        .into_iter()
                        .filter(|p| !p.is_empty())
                        .collect::<Vec<_>>()
                        .join(" "),
                )
            })
            .ok_or(IndexerError::InvalidResponse)?;
        let mut query = url::form_urlencoded::Serializer::new(String::new());
        query
            .append_pair("action", "download")
            .append_pair("id", &id);
        if let (Some(auth), Some(pass)) = (&auth_key, &pass_key) {
            query
                .append_pair("authkey", auth)
                .append_pair("torrent_pass", pass);
        }
        let download_url = format!("{origin}/torrents.php?{}", query.finish());
        let mut release = build(
            Row {
                kind: TrackerKind::Passthepopcorn,
                info_url: Some(format!(
                    "{origin}/torrents.php?id={}&torrentid={id}",
                    string(group, "GroupId").unwrap_or_default()
                )),
                id,
                title,
                size: number(row, "Size")?,
                published_at: utc_text_date(
                    &string(row, "UploadTime").ok_or(IndexerError::InvalidResponse)?,
                )?,
                seeders: count(row, "Seeders")?,
                leechers: count(row, "Leechers")?,
                download_url,
                info_hash: string(row, "InfoHash"),
                imdb: string(group, "ImdbId")
                    .and_then(|v| imdb_digits(&v).ok())
                    .map(imdb_id),
                tvdb: None,
                free: None,
                internal: None,
                scene: flag(row, "Scene"),
                category: MOVIE_ROOT,
            },
            domain,
        )?;
        if let Some(torrent) = release.facts.torrent.as_mut() {
            torrent.download_volume_factor = match row.get("FreeleechType").and_then(Value::as_str)
            {
                Some(s)
                    if s.eq_ignore_ascii_case("Freeleech")
                        || s.eq_ignore_ascii_case("Neutral Leech") =>
                {
                    Some(0.0)
                }
                Some(s) if s.eq_ignore_ascii_case("Half Leech") => Some(0.5),
                _ => None,
            };
        }
        for key in ["GoldenPopcorn", "Checked"] {
            let value = if flag(row, key) == Some(true) {
                "1"
            } else {
                "0"
            };
            release
                .attributes
                .insert(key.to_ascii_lowercase(), vec![value.into()]);
        }
        Ok(release)
    })?;
    // Download credentials returned by PTP are separate from the configured API credentials.
    redact_secrets(
        &mut items,
        &IndexerAccess {
            api_key: auth_key.as_deref(),
            password: pass_key.as_deref(),
            ..IndexerAccess::default()
        },
        None,
    );
    Ok((items, warnings))
}
async fn fetch_ptp(
    operation: &HttpOperation<'_>,
    t: &Target<'_>,
    access: &IndexerAccess<'_>,
    params: Parameters,
) -> Result<(Vec<Release>, Vec<IndexerItemWarning>)> {
    let (user, key) = credentials(access)?;
    let bytes = get(
        operation,
        t.endpoint,
        &params,
        &[
            ("apiuser".to_string(), user.to_string()),
            ("apikey".to_string(), key.to_string()),
        ],
    )
    .await?;
    cooldown(operation, parse_ptp(&bytes, t.domain, &origin(t.endpoint)?))
}

// ---------------------------------------------------------------------------------------------
// TorrentPotato (JSON, user + passkey query parameters; movies only)
// ---------------------------------------------------------------------------------------------

fn parse_potato(
    body: &[u8],
    domain: MediaDomain,
) -> Result<(Vec<Release>, Vec<IndexerItemWarning>)> {
    let value = json_body(body)?;
    if value.get("error").is_some_and(|e| !e.is_null()) {
        return Err(IndexerError::Authentication);
    }
    let rows = value
        .get("results")
        .and_then(Value::as_array)
        .ok_or(IndexerError::InvalidResponse)?;
    rows_to_releases(rows.iter(), |row| {
        // The TorrentPotato size field is in decimal megabytes.
        let size = number(row, "size")?
            .map(|mb| {
                mb.checked_mul(1_000_000)
                    .ok_or(IndexerError::InvalidResponse)
            })
            .transpose()?;
        build(
            Row {
                kind: TrackerKind::Torrentpotato,
                id: string(row, "torrent_id")
                    .or_else(|| string(row, "release_name"))
                    .ok_or(IndexerError::InvalidResponse)?,
                title: string(row, "release_name").ok_or(IndexerError::InvalidResponse)?,
                size,
                published_at: feed::feed_date(
                    &string(row, "publish_date").ok_or(IndexerError::InvalidResponse)?,
                )?,
                seeders: count(row, "seeders")?,
                leechers: count(row, "leechers")?,
                download_url: string(row, "download_url").ok_or(IndexerError::InvalidResponse)?,
                info_url: string(row, "details_url"),
                info_hash: None,
                imdb: string(row, "imdb_id")
                    .and_then(|v| imdb_digits(&v).ok())
                    .map(imdb_id),
                tvdb: None,
                free: flag(row, "freeleech"),
                internal: None,
                scene: None,
                category: MOVIE_ROOT,
            },
            domain,
        )
    })
}
async fn fetch_potato(
    operation: &HttpOperation<'_>,
    t: &Target<'_>,
    access: &IndexerAccess<'_>,
    key: &str,
    term: String,
) -> Result<(Vec<Release>, Vec<IndexerItemWarning>)> {
    let (user, passkey) = credentials(access)?;
    let params = [
        ("user".to_string(), user.to_string()),
        ("passkey".to_string(), passkey.to_string()),
        (key.to_string(), term),
    ];
    let bytes = body_of(
        operation
            .paced_request(
                t.endpoint,
                &params,
                &[],
                HttpRequestBody::Read,
                std::time::Duration::from_secs(2),
            )
            .await?,
    )?;
    cooldown(operation, parse_potato(&bytes, t.domain))
}

// ---------------------------------------------------------------------------------------------
// Entry points
// ---------------------------------------------------------------------------------------------

async fn fetch(
    operation: &HttpOperation<'_>,
    settings: &ProviderSettings,
    access: &IndexerAccess<'_>,
    request: &IndexerSearch,
) -> Result<Fetched> {
    let t = target(settings, request_domain(request))?;
    let (offset, query_index, limit) = request_paging(request);
    if !access.validate_tracker(t.kind)
        || limit == 0
        || limit > MAX_ITEMS
        || (t.kind == TrackerKind::Broadcasthenet && offset >= BTN_MAX_OFFSET)
    {
        return Err(IndexerError::InvalidRequest);
    }
    let plan = queries(&t, request)?;
    let query_count = plan.len() as u32;
    // A cursor inside a tier follows a previous matching alias. Exhausting its
    // siblings must not start a second numbering scheme for the same release.
    let resumed_tier =
        query_index > 0 && plan[query_index as usize - 1].0 == plan[query_index as usize].0;
    let mut remaining = plan
        .into_iter()
        .enumerate()
        .skip(query_index as usize)
        .peekable();
    while let Some((selected, (tier, query))) = remaining.next() {
        let mut window = 0;
        let mut next_window = None;
        let (mut items, warnings) = match query {
            Query::Feed(term) => fetch_rss(operation, &t, access, term).await?,
            Query::Btn(criteria) => {
                // Keep raw page boundaries even when invalid items and low seeders disappear.
                window = offset - offset % FETCH_CEILING;
                let end = window + FETCH_CEILING;
                let (items, warnings, results) =
                    fetch_btn(operation, &t, access, criteria, window).await?;
                if end < BTN_MAX_OFFSET
                    && items.len() + warnings.len() == FETCH_CEILING as usize
                    && results.is_none_or(|n| n > end)
                {
                    next_window = Some(end);
                }
                (items, warnings)
            }
            Query::Filelist(params) => fetch_filelist(operation, &t, access, params).await?,
            Query::Hdbits(filter) => fetch_hdbits(operation, &t, access, filter).await?,
            Query::Ptp(params) => fetch_ptp(operation, &t, access, params).await?,
            Query::Potato(key, term) => fetch_potato(operation, &t, access, key, term).await?,
        };
        // A valid empty result can activate a fallback tier, not a parse error, a
        // seeder filter or an out-of-range page. Paced searches advance by cursor.
        if items.is_empty()
            && offset == 0
            && remaining
                .peek()
                .is_some_and(|(_, (next, _))| !resumed_tier || tier == *next)
            && matches!(t.kind, TrackerKind::Filelist | TrackerKind::Hdbits)
        {
            continue;
        }
        let before = items.len();
        if let Some(minimum) = t.scope.minimum_seeders.filter(|n| *n > 0) {
            items.retain(|release| release.metadata.seeders.is_none_or(|n| n >= minimum));
        }
        return Ok(Fetched {
            query_index: selected as u32,
            query_count,
            more_in_tier: remaining.peek().is_some_and(|(_, (next, _))| tier == *next),
            window,
            next_window,
            below_minimum_seeders: (before - items.len()) as u32,
            items,
            warnings,
        });
    }
    Err(IndexerError::InvalidRequest)
}

/// Only recognized protocol selectors are public; other feed parameters stay secret.
pub(super) fn public_selector(kind: TrackerKind, name: &str, value: &str) -> bool {
    let digits = |text: &str| !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
    match (kind, name) {
        (TrackerKind::Nyaa, "page") => value == "rss",
        (TrackerKind::Nyaa, "f" | "filter") => matches!(value, "0" | "1" | "2"),
        (TrackerKind::Nyaa, "c" | "cats") => value
            .split_once('_')
            .is_some_and(|(category, subcategory)| digits(category) && digits(subcategory)),
        (TrackerKind::Fanzub, "cat") => value == "anime",
        (TrackerKind::Fanzub, "max") => digits(value),
        _ => false,
    }
}

/// One local page over the single fetched document, redacted of every credential value.
pub(super) async fn raw_search(
    operation: &HttpOperation<'_>,
    settings: &ProviderSettings,
    access: &IndexerAccess<'_>,
    request: &IndexerSearch,
) -> Result<RawIndexerPage> {
    let fetched = fetch(operation, settings, access, request).await?;
    let (offset, _, limit) = request_paging(request);
    let kind = settings.tracker_parts().ok_or(IndexerError::Unsupported)?.0;
    let limit = match kind {
        TrackerKind::Passthepopcorn => limit.min(PTP_CEILING),
        TrackerKind::Hdbits | TrackerKind::Broadcasthenet => limit.min(FETCH_CEILING),
        _ => limit,
    };
    let mut items = fetched.items;
    let total = items.len() as u32;
    let start = (offset - fetched.window).min(total);
    let end = start.saturating_add(limit).min(total);
    let next_offset = if end < total {
        Some(fetched.window + end)
    } else {
        fetched.next_window
    };
    items.truncate(end as usize);
    items.drain(..start as usize);
    redact_secrets(&mut items, access, Some(kind));
    let next_query = if let Some(offset) = next_offset {
        Some(IndexerContinuation {
            query_index: fetched.query_index,
            offset,
        })
    } else if fetched.more_in_tier {
        Some(IndexerContinuation {
            query_index: fetched.query_index + 1,
            offset: 0,
        })
    } else {
        None
    };
    Ok(RawIndexerPage {
        next_window_paced: (fetched.next_window.is_some() && next_offset == fetched.next_window)
            || (fetched.more_in_tier
                && next_offset.is_none()
                && matches!(
                    kind,
                    TrackerKind::Passthepopcorn
                        | TrackerKind::Torrentpotato
                        | TrackerKind::Broadcasthenet
                )),
        tolerates_item_warnings: true,
        warnings: if start == 0 {
            fetched.warnings
        } else {
            Vec::new()
        },
        query_index: fetched.query_index,
        query_count: fetched.query_count,
        next_query,
        media_type: request_domain(request),
        items,
        offset: fetched.window + start,
        limit,
        total: (fetched.window == 0 && fetched.next_window.is_none()).then_some(total),
        next_offset,
    })
}

/// Fetches and parses every configured scope. An empty successful document is valid evidence of
/// access, not of content. The failing domain is reported with the error so backoff stays scoped.
pub(super) async fn test(
    operation: &HttpOperation<'_>,
    settings: &ProviderSettings,
    access: &IndexerAccess<'_>,
) -> std::result::Result<FeedTest, (IndexerError, Option<MediaDomain>)> {
    let (_, tv, movies) = settings
        .tracker_parts()
        .ok_or((IndexerError::Unsupported, None))?;
    let mut domains = Vec::new();
    for domain in tv
        .as_ref()
        .map(|_| MediaDomain::Tv)
        .into_iter()
        .chain(movies.as_ref().map(|_| MediaDomain::Movies))
    {
        let fetched = fetch(
            operation,
            settings,
            access,
            &IndexerSearch::Rss {
                media_type: domain,
                offset: 0,
                query_index: 0,
                limit: 1,
            },
        )
        .await
        .map_err(|error| (error, Some(domain)))?;
        domains.push(FeedDomainTest {
            media_type: domain,
            parsed: (fetched.items.len() as u32) + fetched.below_minimum_seeders,
            rejected: fetched.warnings.len() as u32,
            below_minimum_seeders: fetched.below_minimum_seeders,
            detected_size_element_name: None,
            detected_seeders_in_description: false,
        });
    }
    Ok(FeedTest { domains })
}

#[cfg(test)]
mod tests;
