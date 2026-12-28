//! The interactive command owns the private locator and the selection receipt.
//! The wire GUID identifies only a stored offer. It is never a download URL.
use super::*;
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
use uuid::Uuid;

const MAX_PROVIDERS: usize = 256;
const MAX_COMMANDS: usize = 32;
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
fn conflict() -> Failure {
    Failure::new(StatusCode::CONFLICT)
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
async fn sources(app: &Application) -> Result<Vec<Source>> {
    let c = app.db.connect().await?;
    let mut rows = c
        .query(
            "SELECT p.id, i.protocol FROM providers p
         JOIN provider_implementations i ON i.implementation=p.implementation
         JOIN provider_scopes s ON s.provider_id=p.id
         WHERE p.enabled=1 AND i.kind='indexer' AND s.media_type=?
         ORDER BY p.priority,p.id LIMIT ?",
            params![app.media(), (MAX_PROVIDERS + 1) as i64],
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
async fn policy_key(app: &Application, target: i64) -> Result<String> {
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
    ids::digest(&(revisions, tags, profile, qualities, formats))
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

fn wire(
    app: &Application,
    source: &Source,
    indexer: i32,
    target: i64,
    offer: search::SearchResult,
    available: bool,
) -> Result<Value> {
    let d = offer.decision;
    let m = offer.metadata;
    let approved = d.disposition == Disposition::Accept;
    let mut row = json!({"guid":offer.id,"indexerId":indexer,"indexer":source.name,"protocol":source.protocol,"title":m.title,
 "publishDate":m.published_at,"size":m.size_bytes,"seeders":m.seeders,"leechers":m.leechers,"approved":approved,
 "downloadAllowed":approved && available,"temporarilyRejected":d.disposition==Disposition::Delay,"rejected":!approved,
 "rejections":d.reasons,"customFormatScore":d.custom_formats.map_or(0,|s|s.score),
 "quality":{"quality":{"id":d.quality_id,"name":d.parsed.as_ref().and_then(|p|p.quality_name.as_ref())}}});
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
        row["episodeId"] = json!(target);
        row["episodeRequested"] = json!(true);
    } else {
        row["edition"] = json!(d.parsed.and_then(|p| p.edition));
        row["movieId"] = json!(target);
        row["movieRequested"] = json!(true);
    }
    Ok(row)
}

/// Wait until none of the searches is active, reading only. False when `deadline` comes first.
async fn finished(
    app: &Application,
    ids: &[String],
    deadline: tokio::time::Instant,
) -> Result<bool> {
    let sql = format!(
        "SELECT 1 FROM search_commands WHERE id IN ({}) AND status IN ('queued','running','retry_wait') LIMIT 1",
        vec!["?"; ids.len()].join(",")
    );
    let c = app.db.connect().await?;
    while tokio::time::Instant::now() + POLL <= deadline {
        tokio::time::sleep(POLL).await;
        let mut rows = c
            .query(&sql, libsql::params_from_iter(ids.iter().cloned()))
            .await?;
        if rows.next().await?.is_none() {
            return Ok(true);
        }
    }
    Ok(false)
}

pub(super) async fn list(
    State(app): State<Application>,
    client: Option<Extension<RefreshClient>>,
    headers: axum::http::HeaderMap,
    query: std::result::Result<Query<Filter>, QueryRejection>,
) -> Result<Response> {
    let targets = targets(&app, query.map_err(Failure::query)?.0).await?;
    let sources = sources(&app).await?;
    if targets.len() * sources.len() > MAX_COMMANDS {
        return Err(Failure::new(StatusCode::PAYLOAD_TOO_LARGE));
    }
    if sources.is_empty() {
        return Ok(Json(json!([])).into_response());
    }
    let state = context(&app, client)?;
    let policy = policy_key(&app, targets[0]).await?;
    let keys = sources
        .iter()
        .map(|s| ids::digest(&s.id))
        .collect::<Result<Vec<_>>>()?;
    let ids = ids::resolve(&app, ids::Resource::Provider, &keys).await?;
    // The pinned clients expect one answer with the results. `Prefer: respond-async` (RFC 7240)
    // keeps the immediate 202 for clients that poll.
    let respond_async = headers.get_all("prefer").iter().any(|value| {
        value.to_str().is_ok_and(|v| {
            v.split(',')
                .any(|p| p.trim().eq_ignore_ascii_case("respond-async"))
        })
    });
    let deadline = tokio::time::Instant::now() + WAIT;
    let slot = (!respond_async).then(|| WAITS.try_acquire().ok()).flatten();
    let mut now;
    let mut commands = vec![];
    let pending = loop {
        now = chrono::Utc::now().timestamp();
        commands.clear();
        let mut waiting = vec![];
        for (source, &indexer) in sources.iter().zip(&ids) {
            for &target in &targets {
                let command = admit(&app, state.clone(), source, target, &policy, now).await?;
                match command.status {
                    CommandStatus::Succeeded => commands.push((command, source, indexer, target)),
                    CommandStatus::Failed | CommandStatus::Cancelled => return Err(unavailable()),
                    _ => waiting.push(command.id.to_string()),
                }
            }
        }
        // Admission takes the write lock, so only its first and last rounds go through it.
        if waiting.is_empty() || slot.is_none() || !finished(&app, &waiting, deadline).await? {
            break !waiting.is_empty();
        }
    };
    drop(slot);
    if pending {
        return Ok((
            StatusCode::ACCEPTED,
            [(axum::http::header::RETRY_AFTER, "1")],
            Json(json!([])),
        )
            .into_response());
    }
    let mut rows = Vec::new();
    let mut bytes = 2;
    for (command, source, indexer, target) in commands {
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
            for offer in page.items {
                if rows.len() >= MAX_RESULTS {
                    return Err(Failure::new(StatusCode::PAYLOAD_TOO_LARGE));
                }
                let available = command.selected_candidate_id.is_none() && offer.expires_at > now;
                let row = wire(&app, source, indexer, target, offer, available)?;
                bytes += serde_json::to_vec(&row).map_err(|_| unavailable())?.len() + 1;
                if bytes > 4 * 1024 * 1024 {
                    return Err(Failure::new(StatusCode::PAYLOAD_TOO_LARGE));
                }
                rows.push(row);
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
pub(super) async fn grab(
    State(app): State<Application>,
    client: Option<Extension<RefreshClient>>,
    query: RawQuery,
    input: std::result::Result<Json<Selection>, JsonRejection>,
) -> Result {
    catalog::no_parameters(query)?;
    let Json(body) = input.map_err(Failure::json)?;
    if body.should_override == Some(true)
        || body.other.keys().any(|name| {
            !matches!(
                name.as_str(),
                "indexer"
                    | "protocol"
                    | "title"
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
                    | "quality"
                    | "languages"
                    | "episodeRequested"
                    | "episodeNumbers"
                    | "seasonNumber"
                    | "seasonNumbers"
                    | "fullSeason"
                    | "releaseType"
                    | "airDate"
                    | "isDaily"
                    | "isAbsoluteNumbering"
                    | "absoluteEpisodeNumbers"
                    | "edition"
                    | "movieRequested"
            )
        })
    {
        return Err(bad());
    }
    let c = app.db.connect().await?;
    let row=c.query("SELECT c.indexer_id,c.requested_episode_id,c.requested_movie_id,a.client_id,a.client_revision
        FROM search_results r JOIN search_commands c ON c.id=r.command_id
        LEFT JOIN rss_candidates a ON a.id=r.selected_candidate_id AND a.selection_kind='explicit'
        WHERE r.id=? AND c.media_type=? AND c.mode='interactive' AND c.selection_kind='default'",params![body.guid.to_string(),app.media()]).await?.next().await?.ok_or_else(missing)?;
    let source = Uuid::parse_str(&row.get::<String>(0)?).map_err(|_| unavailable())?;
    if body.episode_id.is_some() && body.episode_id != row.get::<Option<i64>>(1)?
        || body.movie_id.is_some() && body.movie_id != row.get::<Option<i64>>(2)?
    {
        return Err(conflict());
    }
    issued(&c, &app, body.indexer_id, source).await?;
    // A selected client can be retired before a lost response is retried.
    let selection = if let Some(client_id) = row.get::<Option<String>>(3)? {
        let provider_id = Uuid::parse_str(&client_id).map_err(|_| unavailable())?;
        issued(
            &c,
            &app,
            body.download_client_id.ok_or_else(conflict)?,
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
    let (_, Json(candidate)) =
        search::grab_with_client(context(&app, client)?.0, body.guid, Some(selection))
            .await
            .map_err(command_error)?;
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
    Ok(Json(result))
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
