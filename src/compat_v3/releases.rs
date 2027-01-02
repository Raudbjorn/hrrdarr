//! The interactive command owns the private locator and the selection receipt.
//! The wire GUID identifies only a stored offer. It is never a download URL.
use super::*;
mod movies;
pub(super) mod push;
use crate::{
    commands::{self, CommandPriority, CommandStatus, search},
    db::MediaTarget,
    providers::{self as native, ClientSelection, RefreshClient, administration::ProviderKind},
    search::Disposition,
};
use axum::{
    Extension,
    extract::{
        Path, Query, RawQuery, State,
        rejection::{JsonRejection, QueryRejection},
    },
};
use libsql::params;
use serde::Deserialize;
use std::time::Duration;
use uuid::Uuid;

const MAX_PROVIDERS: usize = 256;
const MAX_COMMANDS: usize = commands::MAX_COMMANDS as usize;
const MAX_RESULTS: usize = 500;
/// How long one interactive search request waits for its results before answering 202.
pub(super) const WAIT: Duration = Duration::from_secs(45);
const POLL: Duration = Duration::from_millis(500);
/// Requests that may wait at the same time, shared by both applications. Others get the 202.
static WAITS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(8);
const REUSE_SECONDS: i64 = 120;
fn bad() -> Failure {
    Failure::new(StatusCode::BAD_REQUEST)
}
fn unavailable() -> Failure {
    Failure::new(StatusCode::SERVICE_UNAVAILABLE)
}
fn command_error(error: commands::Error) -> Failure {
    Failure::native(error)
}
fn context(
    app: &Application,
    client: Option<Extension<RefreshClient>>,
) -> Result<State<search::Context>> {
    let Extension(client) = client.ok_or_else(unavailable)?;
    if !client.matches_database(&app.db) {
        return Err(unavailable());
    }
    Ok(State(search::Context {
        db: app.db.clone(),
        client,
    }))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Filter {
    movie_id: Option<i32>,
    episode_id: Option<i32>,
    series_id: Option<i32>,
    season_number: Option<i32>,
}
async fn targets(app: &Application, filter: Filter) -> Result<Vec<i64>> {
    let c = app.db.connect().await?;
    let mut rows=match (app.is_tv(),filter.movie_id,filter.episode_id,filter.series_id,filter.season_number){
 (false,Some(id),None,None,None) if id>0=>c.query("SELECT id FROM movies WHERE id=?",[id]).await?,
 (true,None,Some(id),series,season) if id>0=>c.query("SELECT id FROM episodes WHERE id=?1 AND (?2 IS NULL OR series_id=?2) AND (?3 IS NULL OR season=?3)",params![id,series,season]).await?,
 (true,None,None,Some(id),season) if id>0 && season.is_none_or(|v|v>=0)=>c.query("SELECT id FROM episodes WHERE series_id=?1 AND (?2 IS NULL OR season=?2) ORDER BY season,number,id LIMIT ?3",params![id,season,(MAX_COMMANDS+1) as i64]).await?,
 _=>return Err(bad())
 };
    let mut result = vec![];
    while let Some(row) = rows.next().await? {
        result.push(row.get::<i64>(0)?)
    }
    if result.is_empty() {
        return Err(missing());
    }
    Ok(result)
}
struct Source {
    id: Uuid,
    revision: i64,
    name: String,
    protocol: String,
}
async fn sources(app: &Application, target: i64) -> Result<Vec<Source>> {
    let c = app.db.connect().await?;
    // All episodes in a V3 release query belong to one series.
    let owner = native::search_owner(&c, app.domain, target)
        .await?
        .ok_or_else(missing)?;
    let tags = native::indexer_tag_filter(app.domain);
    let mut rows = c
        .query(
            &format!(
                "SELECT p.id, i.protocol FROM providers p
         JOIN provider_implementations i ON i.implementation=p.implementation
         JOIN provider_scopes s ON s.provider_id=p.id
         WHERE p.enabled=1 AND i.kind='indexer' AND s.media_type=?1 AND {tags}
         ORDER BY p.priority,p.id LIMIT ?3"
            ),
            params![app.media(), owner, (MAX_PROVIDERS + 1) as i64],
        )
        .await?;
    let mut sources = Vec::new();
    let mut count = 0;
    while let Some(row) = rows.next().await? {
        count += 1;
        if count > MAX_PROVIDERS {
            return Err(unavailable());
        }
        let p = native::read_public(&c, &row.get::<String>(0)?)
            .await
            .map_err(|_| unavailable())?;
        if native::indexer_operation_enabled(&p, app.domain, native::IndexerOperation::Interactive)
        {
            sources.push(Source {
                id: p.id,
                revision: p.revision,
                name: p.name,
                protocol: row.get(1)?,
            });
        }
    }
    Ok(sources)
}
fn request_id(key: &impl serde::Serialize) -> Result<Uuid> {
    let hash = ids::digest(key)?;
    Uuid::parse_str(&hash[..32]).map_err(|_| unavailable())
}

// Each request addresses one movie or episodes of a single series. Snapshot
// its policy once so a profile edit cannot reuse stale approvals during polling.
async fn policy_key(
    app: &Application,
    target: i64,
) -> Result<(
    String,
    Vec<crate::custom_formats::Format>,
    Vec<crate::qualities::Definition>,
)> {
    let c = app.db.connect().await?;
    let tx = c.transaction().await?;
    let row = tx
        .query(
            "SELECT r.revision,d.revision,l.quality_profile_id,
           CASE r.media_type WHEN 'tv' THEN (SELECT series_id FROM episodes WHERE id=?2) ELSE ?2 END
         FROM release_profile_domains r
         JOIN delay_profile_domains d USING(media_type)
         LEFT JOIN library_settings l ON l.media_type=r.media_type AND
           (l.movie_id=?2 OR l.series_id=(SELECT series_id FROM episodes WHERE id=?2))
         WHERE r.media_type=?1",
            params![app.media(), target],
        )
        .await?
        .next()
        .await?
        .ok_or_else(unavailable)?;
    let revisions = (row.get::<i64>(0)?, row.get::<i64>(1)?);
    let tags = crate::tags::assigned(&tx, app.domain, row.get(3)?)
        .await
        .map_err(|_| unavailable())?;
    let profile = match row.get::<Option<i64>>(2)? {
        Some(id) => Some(
            crate::quality_profiles::fetch(&tx, app.media(), id)
                .await
                .map_err(|_| unavailable())?,
        ),
        None => None,
    };
    let qualities = crate::qualities::fetch(&tx, app.media(), false)
        .await
        .map_err(|_| unavailable())?;
    let formats = crate::custom_formats::catalog(&tx, app.domain)
        .await
        .map_err(|_| unavailable())?;
    tx.commit().await?;
    Ok((
        ids::digest(&(revisions, tags, profile, &qualities, &formats))?,
        formats,
        qualities,
    ))
}

async fn admit(
    app: &Application,
    state: State<search::Context>,
    source: &Source,
    target: i64,
    policy: &str,
    now: i64,
) -> Result<search::SearchCommand> {
    let c = app.db.connect().await?;
    let target = if app.is_tv() {
        MediaTarget::Episode(target)
    } else {
        MediaTarget::Movie(target)
    };
    let captured = search::identity(&c, &target).await.map_err(command_error)?;
    let epoch = now / REUSE_SECONDS;
    let key = |bucket| {
        request_id(&(
            "v3-interactive",
            app.media(),
            &captured,
            source.id,
            source.revision,
            policy,
            bucket,
        ))
    };
    // Polling across a window edge still sees the preceding in-flight request.
    let previous = key(epoch - 1)?;
    let recent=c.query("SELECT 1 FROM search_commands WHERE id=? AND (created_at>? OR status IN ('queued','running','retry_wait'))",params![previous.to_string(),now-REUSE_SECONDS]).await?.next().await?.is_some();
    let input = search::SearchCommandInput {
        request_id: if recent { previous } else { key(epoch)? },
        mode: search::SearchMode::Interactive,
        target,
        season: None,
        indexer_id: source.id,
        indexer_revision: source.revision,
        client_selection: Some(ClientSelection::Default {}),
        client_id: None,
        client_revision: None,
        priority: CommandPriority::High,
    };
    let (_, Json(command)) = search::admit(state.0, input, Some(&captured))
        .await
        .map_err(command_error)?;
    Ok(command)
}

fn rejection(code: &str) -> String {
    match code {
        "release_required_term_missing" => "A required release term is missing.".into(),
        "release_ignored_term" => "The title contains a forbidden release term.".into(),
        "quality_not_allowed" => "The profile excludes this quality.".into(),
        "quality_profile_unconfigured" => "Choose a quality profile for this title.".into(),
        "language_not_wanted" => "The profile excludes this language.".into(),
        "requested_target_mismatch" => {
            "The release does not match the requested title or episode.".into()
        }
        "custom_format_minimum_score" => "The custom format score is too low.".into(),
        "target_conflict" => "Another download of this title is not finished yet.".into(),
        "cutoff_met" => "The current file meets the cutoff.".into(),
        "size_outside_profile" => "The size is outside the profile limits.".into(),
        "already_imported" => "This release has already been imported.".into(),
        "grabbed_recently" => "A similar or better release was grabbed recently.".into(),
        "episode_file_contains_more_episodes" => {
            "The existing file covers additional episodes not included in this release.".into()
        }
        "full_season_release" => {
            "Full season releases are not accepted for single-episode searches.".into()
        }
        "multi_season_pack" => "Multi-season packs are not supported.".into(),
        "partial_season_pack" => "Partial season packs are not supported.".into(),
        "split_episode" => "Split-episode releases are not supported.".into(),
        "indexer_blocked" => "The indexer is temporarily disabled due to recent failures.".into(),
        _ => format!("Release rejected because of {}.", code.replace('_', " ")),
    }
}

struct Listing<'a> {
    now: i64,
    formats: &'a [crate::custom_formats::Format],
    command: &'a search::SearchCommand,
}

fn wire(
    app: &Application,
    source: &Source,
    indexer: i32,
    target: i64,
    offer: search::SearchResult,
    listing: &Listing,
) -> Result<Value> {
    let d = offer.decision;
    let m = offer.metadata;
    let available =
        listing.command.selected_candidate_id.is_none() && offer.expires_at > listing.now;
    let approved = d.disposition == Disposition::Accept;
    let mut row = json!({"guid":offer.id,"indexerId":indexer,"indexer":source.name,"protocol":source.protocol,"title":m.title,
 "publishDate":m.published_at,"size":m.size_bytes,"seeders":m.seeders,"leechers":m.leechers,"approved":approved,
 "downloadAllowed":available && (approved || (!app.is_tv() && search::manual_movie_allowed(&d, false))),"temporarilyRejected":d.disposition==Disposition::Delay,"rejected":!approved,
 "rejections":d.reasons.iter().map(|s|rejection(s)).collect::<Vec<_>>(),"rejectionCodes":d.reasons,
 "customFormatScore":d.custom_formats.as_ref().map_or(0,|s|s.score),
 "quality":{"quality":{"id":d.quality_id,"name":d.parsed.as_ref().and_then(|p|p.quality_name.as_ref())}}});
    let mut matched = Vec::new();
    if let Some(score) = d.custom_formats {
        for id in score.format_ids {
            if let Some(format) = listing.formats.iter().find(|f| f.id == id) {
                matched.push(json!({"id":wire_id(id)?,"name":format.definition.name}));
            }
        }
    }
    row["customFormats"] = Value::Array(matched);
    if let Some(published) = crate::search::timestamp(&m.published_at) {
        let seconds = (listing.now - published).max(0);
        row["age"] = json!(seconds / 86400);
        row["ageHours"] = json!(seconds as f64 / 3600.);
        row["ageMinutes"] = json!(seconds as f64 / 60.);
    }
    if let Some(rev) = d.parsed.as_ref().and_then(|p| p.revision.as_ref()) {
        row["quality"]["revision"] =
            json!({"version":rev.version,"real":rev.real,"isRepack":rev.is_repack});
    }
    if let Some(title) = m.title.as_deref() {
        row["releaseGroup"] = json!(crate::search::parser::release_group(title, app.is_tv()));
        if app.is_tv() {
            row["releaseHash"] = json!(crate::search::parser::release_hash(title));
        }
    }
    if let Some(flags) = d.indexer_flags {
        // Sonarr V3 uses a bitmask. Radarr V3 lists the names of the active flags.
        row["indexerFlags"] = if app.is_tv() {
            json!(wire_id(flags)?)
        } else {
            json!(
                decision::flag_names(false)
                    .iter()
                    .filter_map(|(bit, name)| (flags & i64::from(*bit) != 0).then_some(name))
                    .collect::<Vec<_>>()
            )
        };
    }
    let mut languages = crate::custom_formats::indexer_languages(&m, app.is_tv());
    if languages.is_empty()
        && let Some(parsed) = &d.parsed
    {
        languages = crate::custom_formats::parsed(
            m.title.as_deref().unwrap_or_default(),
            parsed,
            app.is_tv(),
            m.size_bytes,
        )
        .languages
        .unwrap_or_default();
    }
    row["languages"] = Value::Array(
        crate::languages::language_choices(app.domain)
            .into_iter()
            .filter(|(id, _)| languages.contains(id))
            .map(catalog::language_item)
            .collect(),
    );
    if app.is_tv() {
        if let Some(parsed) = d.parsed {
            library::parse::episode_numbers(&mut row, parsed.numbering)?;
        }
        if let Some(crate::search::ReleaseTarget::Tv {
            series_id,
            episode_ids,
        }) = d.target
            && episode_ids.contains(&target)
        {
            row["seriesId"] = json!(wire_id(series_id)?);
            row["episodeIds"] = json!(
                episode_ids
                    .into_iter()
                    .map(wire_id)
                    .collect::<Result<Vec<_>>>()?
            );
            row["seriesTitle"] = json!(listing.command.target_name.as_ref().map(|n| &n.title));
        }
        row["episodeId"] = json!(target);
        row["episodeRequested"] = json!(true);
    } else {
        row["edition"] = json!(d.parsed.and_then(|p| p.edition));
        row["movieId"] = json!(target);
        row["movieRequested"] = json!(true);
    }
    Ok(row)
}

/// Retry backoff on one source must not hold up completed results from another.
/// When `include_retry` is true (no results have arrived from any source yet),
/// also wait for `retry_wait` commands until the deadline.
async fn wait_for_searches(
    app: &Application,
    ids: &[String],
    deadline: tokio::time::Instant,
    include_retry: bool,
) -> Result<()> {
    let statuses = if include_retry {
        "'queued','running','retry_wait'"
    } else {
        "'queued','running'"
    };
    let sql = format!(
        "SELECT 1 FROM search_commands WHERE id IN ({}) AND status IN ({statuses}) LIMIT 1",
        vec!["?"; ids.len()].join(",")
    );
    let c = app.db.connect().await?;
    while tokio::time::Instant::now() + POLL <= deadline {
        tokio::time::sleep(POLL).await;
        let mut rows = c
            .query(&sql, libsql::params_from_iter(ids.iter().cloned()))
            .await?;
        if rows.next().await?.is_none() {
            break;
        }
    }
    Ok(())
}

/// Current feed items, not interactive search receipts. Never expose private locators.
async fn rss(app: &Application, client: Option<Extension<RefreshClient>>) -> Result<Response> {
    let c = app.db.connect().await?;
    let mut rows = c.query(
        "SELECT r.id,r.indexer_id,coalesce(p.name,''),coalesce(i.protocol,ci.protocol,json_extract(rpr.source_json,'$.protocol'),'torrent'),r.title,r.status,r.decision_reasons_json,
                r.series_id,r.movie_id,(SELECT json_group_array(episode_id) FROM rss_candidate_episodes WHERE candidate_id=r.id),r.size_bytes,r.created_at,r.not_before
         FROM rss_candidates r
         LEFT JOIN providers p ON p.id=r.indexer_id
         LEFT JOIN provider_implementations i ON i.implementation=p.implementation
         LEFT JOIN providers cp ON cp.id=r.client_id
         LEFT JOIN provider_implementations ci ON ci.implementation=cp.implementation
         LEFT JOIN release_push_receipts rpr ON rpr.candidate_id=r.id
         WHERE r.media_type=? AND r.search_result_id IS NULL AND r.status!='cancelled'
           AND (r.status='pending' OR r.created_at>=unixepoch()-86400)
         ORDER BY r.created_at DESC,r.id LIMIT ?",
        params![app.media(), MAX_RESULTS as i64],
    ).await?;
    let mut offers = Vec::new();
    let mut configured = Vec::new();
    let mut keys = Vec::new();
    while let Some(row) = rows.next().await? {
        let provider = Uuid::parse_str(&row.get::<String>(1)?).map_err(|_| unavailable())?;
        if !provider.is_nil() {
            configured.push(offers.len());
            keys.push(ids::digest(&provider)?);
        }
        let rejected = row.get::<String>(5)? == "rejected";
        let reasons: Vec<String> =
            serde_json::from_str(&row.get::<String>(6)?).map_err(|_| unavailable())?;
        let delayed = reasons.iter().any(|r| r == "configured_delay");
        let mut offer = json!({"guid":row.get::<String>(0)?,"indexerId":0,"indexer":row.get::<String>(2)?,
            "protocol":row.get::<String>(3)?,"title":row.get::<String>(4)?,
            "approved":!rejected && !delayed,"rejected":rejected,"temporarilyRejected":delayed,
            "downloadAllowed":false,"rejections":reasons.iter().map(|r| rejection(r)).collect::<Vec<_>>(),
            "size":row.get::<Option<i64>>(10)?,"added":chrono::DateTime::from_timestamp(row.get::<i64>(11)?,0),
            "downloadDelay":row.get::<Option<i64>>(12)?.map(|t|t.saturating_sub(chrono::Utc::now().timestamp()).max(0)),
            "rejectionCodes":reasons});
        if app.is_tv() {
            offer["seriesId"] = json!(row.get::<Option<i64>>(7)?);
            offer["episodeIds"] =
                serde_json::from_str(&row.get::<String>(9)?).map_err(|_| unavailable())?;
        } else {
            offer["movieId"] = json!(row.get::<Option<i64>>(8)?);
        }
        offers.push(offer);
    }
    if !offers.is_empty() {
        if !app.is_tv() {
            let qualities = crate::qualities::fetch(&c, app.media(), false)
                .await
                .map_err(|_| unavailable())?;
            let client = client
                .as_ref()
                .filter(|v| v.matches_database(&app.db))
                .map(|v| &v.0);
            movies::describe(&c, client, None, &qualities, &mut offers, 0).await?;
        }
        if !keys.is_empty() {
            for (index, id) in configured
                .into_iter()
                .zip(ids::resolve(app, ids::Resource::Provider, &keys).await?)
            {
                offers[index]["indexerId"] = json!(id);
            }
        }
    }
    Ok(Json(offers).into_response())
}

pub(super) async fn list(
    State(app): State<Application>,
    client: Option<Extension<RefreshClient>>,
    headers: axum::http::HeaderMap,
    query: std::result::Result<Query<Filter>, QueryRejection>,
) -> Result<Response> {
    let filter = query.map_err(Failure::query)?.0;
    if filter.movie_id.is_none()
        && filter.episode_id.is_none()
        && filter.series_id.is_none()
        && filter.season_number.is_none()
    {
        return rss(&app, client).await;
    }
    let targets = targets(&app, filter).await?;
    let sources = sources(&app, targets[0]).await?;
    if targets.len() * sources.len() > MAX_COMMANDS {
        return Err(Failure::new(StatusCode::PAYLOAD_TOO_LARGE));
    }
    if sources.is_empty() {
        return Ok(Json(json!([])).into_response());
    }
    let state = context(&app, client)?;
    let (policy, formats, qualities) = policy_key(&app, targets[0]).await?;
    let keys = sources
        .iter()
        .map(|s| ids::digest(&s.id))
        .collect::<Result<Vec<_>>>()?;
    let ids = ids::resolve(&app, ids::Resource::Provider, &keys).await?;
    // The pinned clients expect one answer with the results. `Prefer: respond-async` (RFC 7240)
    // keeps the immediate 202 for clients that poll; `Prefer: wait=N` bounds synchronous wait.
    let mut respond_async = false;
    let mut wait_budget = WAIT;
    for value in headers.get_all("prefer") {
        if let Ok(raw) = value.to_str() {
            for part in raw.split(',') {
                let token = part.trim();
                if token.eq_ignore_ascii_case("respond-async") {
                    respond_async = true;
                } else if let Some((k, v)) = token.split_once('=')
                    && k.trim().eq_ignore_ascii_case("wait")
                    && let Ok(secs) = v.trim().parse::<u64>()
                {
                    wait_budget = Duration::from_secs(secs.clamp(1, WAIT.as_secs()));
                }
            }
        }
    }
    let deadline = tokio::time::Instant::now() + wait_budget;
    let slot = if respond_async {
        None
    } else {
        match tokio::time::timeout_at(deadline, WAITS.acquire()).await {
            Ok(Ok(permit)) => Some(permit),
            _ => {
                return Ok((
                    StatusCode::SERVICE_UNAVAILABLE,
                    [(axum::http::header::RETRY_AFTER, "1")],
                    Json(json!({
                        "errorCode": "search_busy",
                        "message": "Interactive release search is busy; retry shortly"
                    })),
                )
                    .into_response());
            }
        }
    };
    let mut now;
    let mut commands = vec![];
    let pending = loop {
        now = chrono::Utc::now().timestamp();
        commands.clear();
        let mut waiting = vec![];
        let mut retrying = vec![];
        for (source, &indexer) in sources.iter().zip(&ids) {
            for &target in &targets {
                let command = admit(&app, state.clone(), source, target, &policy, now).await?;
                match command.status {
                    CommandStatus::Succeeded => commands.push((command, source, indexer, target)),
                    CommandStatus::Failed | CommandStatus::Cancelled => continue,
                    CommandStatus::RetryWait => retrying.push(command.id.to_string()),
                    _ => waiting.push(command.id.to_string()),
                }
            }
        }
        // Admission takes the write lock, so only its first and post-wait rounds go through it.
        let need_wait = !waiting.is_empty() || (commands.is_empty() && !retrying.is_empty());
        if !need_wait || slot.is_none() || tokio::time::Instant::now() + POLL > deadline {
            break commands.is_empty() && (!waiting.is_empty() || !retrying.is_empty());
        }
        if !waiting.is_empty() {
            wait_for_searches(&app, &waiting, deadline, false).await?;
        } else {
            wait_for_searches(&app, &retrying, deadline, true).await?;
        }
    };
    drop(slot);
    if pending {
        if respond_async {
            return Ok((
                StatusCode::ACCEPTED,
                [(axum::http::header::RETRY_AFTER, "1")],
                Json(json!([])),
            )
                .into_response());
        }
        return Ok((
            StatusCode::SERVICE_UNAVAILABLE,
            [(axum::http::header::RETRY_AFTER, "1")],
            Json(json!({
                "errorCode": "search_in_progress",
                "message": "Interactive release search is still running; retry shortly"
            })),
        )
            .into_response());
    }
    let mut rows = Vec::new();
    let mut bytes = 2;
    let movies = if app.is_tv() {
        None
    } else {
        Some(app.db.connect().await?)
    };
    'results: for (command, source, indexer, target) in commands {
        let listing = Listing {
            now,
            formats: &formats,
            command: &command,
        };
        let mut offset = 0;
        loop {
            let q = commands::CommandQuery {
                media_type: None,
                status: None,
                limit: 50,
                offset,
            };
            let Json(page) =
                search::results(state.clone(), Path(command.id.to_string()), Ok(Query(q)))
                    .await
                    .map_err(command_error)?;
            let count = page.items.len();
            let start = rows.len();
            for offer in page.items.into_iter().take(MAX_RESULTS - start) {
                rows.push(wire(&app, source, indexer, target, offer, &listing)?);
            }
            if let Some(c) = &movies {
                movies::describe(
                    c,
                    Some(&state.client),
                    Some(&command),
                    &qualities,
                    &mut rows[start..],
                    start,
                )
                .await?;
            }
            for index in start..rows.len() {
                bytes += serde_json::to_vec(&rows[index])
                    .map_err(|_| unavailable())?
                    .len()
                    + 1;
                if bytes > 4 * 1024 * 1024 {
                    rows.truncate(index);
                    break 'results;
                }
            }
            if rows.len() == MAX_RESULTS {
                break 'results;
            }
            if count < 50 {
                break;
            }
            offset += 50;
        }
    }
    Ok(Json(rows).into_response())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Selection {
    guid: Uuid,
    indexer_id: i32,
    episode_id: Option<i64>,
    movie_id: Option<i64>,
    download_client_id: Option<i32>,
    should_override: Option<bool>,
    #[serde(flatten)]
    other: std::collections::BTreeMap<String, Value>,
}
fn tv_override_spec(body: &Selection) -> Result<Option<crate::search::InteractiveGrabOverride>> {
    if body.should_override != Some(true) {
        return Ok(None);
    }
    let series_id = match body.other.get("seriesId") {
        None | Some(Value::Null) => None,
        Some(v) => Some(v.as_i64().ok_or_else(bad)?),
    };
    let episode_ids = match body.other.get("episodeIds") {
        None | Some(Value::Null) => None,
        Some(v) => Some(
            v.as_array()
                .ok_or_else(bad)?
                .iter()
                .map(|item| item.as_i64().ok_or_else(bad))
                .collect::<Result<Vec<_>>>()?,
        ),
    };
    let target = match (series_id, episode_ids) {
        (Some(series_id), Some(episode_ids)) => Some(crate::search::ReleaseTarget::Tv {
            series_id,
            episode_ids,
        }),
        (None, None) => None,
        _ => return Err(bad()),
    };
    let quality_id = match body.other.get("quality") {
        None | Some(Value::Null) => None,
        Some(quality) => {
            let inner = quality
                .as_object()
                .and_then(|o| o.get("quality"))
                .and_then(Value::as_object)
                .ok_or_else(bad)?;
            match inner.get("id") {
                None | Some(Value::Null) => None,
                Some(v) => Some(v.as_i64().ok_or_else(bad)?),
            }
        }
    };
    let languages = match body.other.get("languages") {
        None | Some(Value::Null) => None,
        Some(v) => {
            let list = v
                .as_array()
                .ok_or_else(bad)?
                .iter()
                .map(|item| {
                    item.get("id")
                        .and_then(Value::as_i64)
                        .and_then(|id| i32::try_from(id).ok())
                        .ok_or_else(bad)
                })
                .collect::<Result<Vec<_>>>()?;
            (!list.is_empty()).then_some(list)
        }
    };
    Ok(Some(crate::search::InteractiveGrabOverride {
        target,
        quality_id,
        languages,
        should_override: Some(true),
    }))
}

pub(super) async fn grab(
    State(app): State<Application>,
    client: Option<Extension<RefreshClient>>,
    query: RawQuery,
    input: std::result::Result<Json<Selection>, JsonRejection>,
) -> Result<(StatusCode, Json<Value>)> {
    catalog::no_parameters(query)?;
    let Json(body) = input.map_err(Failure::json)?;
    let rematch = !app.is_tv() && body.should_override == Some(true);
    if body.other.keys().any(|name| {
        !matches!(
            name.as_str(),
            "id" | "indexer"
                | "protocol"
                | "downloadProtocol"
                | "downloadClient"
                | "downloadUrl"
                | "magnetUrl"
                | "title"
                | "age"
                | "ageHours"
                | "ageMinutes"
                | "releaseGroup"
                | "releaseHash"
                | "subGroup"
                | "seriesId"
                | "episodeIds"
                | "seriesTitle"
                | "episodeTitle"
                | "customFormats"
                | "indexerFlags"
                | "rejectionCodes"
                | "publishDate"
                | "size"
                | "seeders"
                | "leechers"
                | "approved"
                | "downloadAllowed"
                | "temporarilyRejected"
                | "rejected"
                | "rejections"
                | "customFormatScore"
                | "customFormatWeight"
                | "preferredWordScore"
                | "languageWeight"
                | "quality"
                | "languages"
                | "episodeRequested"
                | "episodeNumbers"
                | "seasonNumber"
                | "seasonNumbers"
                | "fullSeason"
                | "isSeasonFolder"
                | "special"
                | "isProper"
                | "isRepack"
                | "releaseType"
                | "airDate"
                | "airDateUtc"
                | "isDaily"
                | "isAbsoluteNumbering"
                | "absoluteEpisodeNumbers"
                | "mappedSeriesId"
                | "mappedSeasonNumber"
                | "mappedEpisodeNumbers"
                | "mappedAbsoluteEpisodeNumbers"
                | "mappedEpisodeInfo"
                | "mappedMovieId"
                | "mappedAirDate"
                | "sceneSource"
                | "sceneMapping"
                | "edition"
                | "movieRequested"
                | "movieTitle"
                | "year"
                | "infoUrl"
                | "commentUrl"
                | "infoHash"
                | "tvdbId"
                | "tvRageId"
                | "tvMazeId"
                | "tmdbId"
                | "imdbId"
                | "movieTitles"
                | "qualityWeight"
                | "releaseWeight"
                | "history"
        )
    }) {
        return Err(bad());
    }
    let c = app.db.connect().await?;
    let row=c.query("SELECT c.indexer_id,c.requested_episode_id,c.requested_movie_id,a.client_id,a.client_revision
        FROM search_results r JOIN search_commands c ON c.id=r.command_id
        LEFT JOIN rss_candidates a ON a.id=r.selected_candidate_id AND a.selection_kind='explicit'
        WHERE r.id=? AND c.media_type=? AND c.mode='interactive' AND c.selection_kind='default'",params![body.guid.to_string(),app.media()]).await?.next().await?.ok_or_else(missing)?;
    let source = Uuid::parse_str(&row.get::<String>(0)?).map_err(|_| unavailable())?;
    let override_spec = if app.is_tv() {
        tv_override_spec(&body)?
    } else {
        None
    };
    let tv_target_override = override_spec
        .as_ref()
        .and_then(|spec| spec.target.as_ref())
        .is_some();
    if (!tv_target_override
        && body.episode_id.is_some()
        && body.episode_id != row.get::<Option<i64>>(1)?)
        || !rematch && body.movie_id.is_some() && body.movie_id != row.get::<Option<i64>>(2)?
    {
        return Err(Failure::conflict(
            "The episode or movie differs from the one this release was searched for",
        ));
    }
    issued(&c, &app, body.indexer_id, source).await?;
    // A selected client can be retired before a lost response is retried.
    let selection = if let Some(client_id) = row.get::<Option<String>>(3)? {
        let provider_id = Uuid::parse_str(&client_id).map_err(|_| unavailable())?;
        issued(
            &c,
            &app,
            body.download_client_id.ok_or_else(|| Failure::conflict("A download client was already chosen for this release; repeat the request with its ID"))?,
            provider_id,
        )
        .await?;
        ClientSelection::Explicit {
            provider_id,
            provider_revision: row.get(4)?,
        }
    } else {
        client_selection(&app, body.download_client_id).await?
    };
    drop(row);
    let replacement = if rematch {
        let movie_id = body.movie_id.filter(|id| *id > 0).ok_or_else(bad)?;
        let quality = body.other.get("quality").ok_or_else(bad)?;
        let id = quality["quality"]["id"].as_i64().ok_or_else(bad)?;
        let quality_name = crate::qualities::fetch(&c, app.media(), false)
            .await
            .map_err(|_| unavailable())?
            .into_iter()
            .find(|d| d.quality.id == id)
            .ok_or_else(bad)?
            .quality
            .name;
        let revision = match quality.get("revision") {
            None | Some(Value::Null) => None,
            Some(r) => {
                let revision = crate::media_files::FileRevision {
                    version: r["version"].as_i64().ok_or_else(bad)?,
                    real: r["real"].as_i64().ok_or_else(bad)?,
                    is_repack: r["isRepack"].as_bool().ok_or_else(bad)?,
                };
                revision.validate().map_err(|_| bad())?;
                Some(revision)
            }
        };
        let choices = crate::languages::language_choices(app.domain);
        let mut languages = Vec::new();
        for item in body
            .other
            .get("languages")
            .and_then(Value::as_array)
            .ok_or_else(bad)?
        {
            let id = item["id"]
                .as_i64()
                .and_then(|v| i32::try_from(v).ok())
                .ok_or_else(bad)?;
            if id <= 0 || !choices.iter().any(|(key, _)| *key == id) || languages.contains(&id) {
                return Err(bad());
            }
            languages.push(id);
        }
        Some(search::MovieMatch {
            movie_id,
            quality_id: id,
            quality_name,
            revision,
            languages,
        })
    } else {
        None
    };
    let (_, Json(mut candidate)) = search::grab_with_client(
        context(&app, client)?.0,
        body.guid,
        Some(selection),
        override_spec,
        body.should_override.unwrap_or(false),
        replacement,
    )
    .await
    .map_err(|error| {
        if error.0 == StatusCode::CONFLICT {
            grab_refusal(error.1)
        } else {
            command_error(error)
        }
    })?;
    let status = wait_for_grab(&c, &mut candidate).await?;
    // Project only the confirmed native selection. Never reflect forged title,
    // metadata or locator fields from a submitted resource.
    let mut result = receipt(&app, body.indexer_id, &candidate)?;
    result["guid"] = json!(body.guid);
    result["downloadAllowed"] = json!(false);
    if let Some(id) = body.download_client_id {
        result["downloadClientId"] = json!(id);
    }
    match candidate.target {
        Some(crate::search::ReleaseTarget::Tv {
            series_id,
            episode_ids,
        }) => {
            result["seriesId"] = json!(series_id);
            result["episodeIds"] = json!(episode_ids);
        }
        Some(crate::search::ReleaseTarget::Movies { movie_id }) => {
            result["movieId"] = json!(movie_id);
        }
        None => {}
    }
    if status == StatusCode::ACCEPTED {
        result
            .as_object_mut()
            .ok_or_else(unavailable)?
            .remove("rejected");
        result["message"] = json!(
            "Submission is still pending. Repeat this POST with the same selection to check its receipt."
        );
    }
    Ok((status, Json(result)))
}

fn grab_refusal(reason: &str) -> Failure {
    let (code, message) = match reason {
        "target_conflict" => (
            "target_conflict",
            "Another download already holds this title or episode. Check Activity.",
        ),
        "target_changed" => (
            "target_changed",
            "The title or its release rules changed. Search again.",
        ),
        "provider_changed" => (
            "provider_changed",
            "The indexer or download client changed. Search again.",
        ),
        "result_expired" => ("result_expired", "This offer expired. Search again."),
        "command_conflict" => (
            "command_conflict",
            "The selection conflicts with an existing request. Check Activity.",
        ),
        "needs_attention" => (
            "needs_attention",
            "The client submission is uncertain. Check Activity before trying another grab.",
        ),
        "cancelled" => ("cancelled", "The grab was cancelled."),
        _ => (
            "grab_rejected",
            "The release could not be submitted. Check the release and download client in Activity.",
        ),
    };
    Failure::because(StatusCode::CONFLICT, code, message, None)
}

// Poll the durable selection only. A slow client may already have accepted the download.
async fn wait_for_grab(
    c: &libsql::Connection,
    candidate: &mut commands::rss::RssCandidate,
) -> Result<StatusCode> {
    const WAIT: Duration = Duration::from_secs(3);
    const POLL: Duration = Duration::from_millis(100);
    let id = candidate.id.to_string();
    tokio::time::timeout(WAIT, async {
        loop {
            match candidate.status.as_str() {
                "observed" => {
                    candidate.reasons.clear();
                    return Ok(StatusCode::OK);
                }
                "needs_attention" | "cancelled" => return Err(grab_refusal(&candidate.status)),
                "rejected" => {
                    return Err(grab_refusal(
                        candidate.error_code.as_deref().unwrap_or("grab_rejected"),
                    ));
                }
                "pending" | "prepared" | "submitting" | "reconciling" => (),
                _ => return Err(unavailable()),
            }
            tokio::time::sleep(POLL).await;
            let row = c
                .query(
                    "SELECT status,error_code FROM rss_candidates WHERE id=?",
                    [id.as_str()],
                )
                .await?
                .next()
                .await?
                .ok_or_else(missing)?;
            candidate.status = row.get(0)?;
            candidate.error_code = row.get(1)?;
        }
    })
    .await
    .unwrap_or(Ok(StatusCode::ACCEPTED))
}

async fn issued(c: &libsql::Connection, app: &Application, id: i32, provider: Uuid) -> Result<()> {
    c.query("SELECT 1 FROM v3_wire_ids WHERE id=? AND media_type=? AND resource='provider' AND identity_hash=?",
        params![id, app.media(), ids::digest(&provider)?]).await?.next().await?.ok_or_else(missing)?;
    Ok(())
}

async fn client_selection(app: &Application, id: Option<i32>) -> Result<ClientSelection> {
    let Some(id) = id.filter(|id| *id != 0) else {
        return Ok(ClientSelection::Default {});
    };
    let item = transport::reference(app, ProviderKind::DownloadClient, id).await?;
    Ok(ClientSelection::Explicit {
        provider_id: item.id,
        provider_revision: item.revision,
    })
}

fn receipt(
    app: &Application,
    indexer: i32,
    candidate: &commands::rss::RssCandidate,
) -> Result<Value> {
    // A committed selection can still be pending or need reconciliation at the client.
    Ok(json!({"indexerId":indexer, "title":candidate.title,
        "receiptId":request_id(&("v3-receipt",app.media(),candidate.id))?,
        "submissionStatus":candidate.status, "submissionError":candidate.error_code,
        "approved":candidate.status!="rejected", "temporarilyRejected":false,
        "rejected":candidate.status=="rejected", "rejections":candidate.reasons}))
}
