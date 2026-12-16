//! The interactive command owns the private locator and the selection receipt.
//! The wire GUID identifies only a stored offer. It is never a download URL.
use super::*;
pub(super) mod push;
use crate::{
    commands::{self, CommandPriority, CommandStatus, Empty, search},
    db::MediaTarget,
    providers::{self as native, ClientSelection, RefreshClient},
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
const REUSE_SECONDS: i64 = 120;
fn bad() -> Failure {
    Failure(StatusCode::BAD_REQUEST)
}
fn unavailable() -> Failure {
    Failure(StatusCode::SERVICE_UNAVAILABLE)
}
fn conflict() -> Failure {
    Failure(StatusCode::CONFLICT)
}
fn command_error(error: commands::Error) -> Failure {
    Failure(error.0)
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
    release_profile_revision: i64,
    name: String,
    protocol: String,
}
async fn sources(app: &Application) -> Result<Vec<Source>> {
    let c = app.db.connect().await?;
    let mut rows = c
        .query(
            "SELECT p.id, i.protocol, r.revision FROM providers p
         JOIN provider_implementations i ON i.implementation=p.implementation
         JOIN provider_scopes s ON s.provider_id=p.id
         JOIN release_profile_domains r ON r.media_type=s.media_type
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
                release_profile_revision: row.get(2)?,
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

async fn admit(
    app: &Application,
    state: State<search::Context>,
    source: &Source,
    target: i64,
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
            // A changed rule must take effect on the next listing. A different
            // application can still poll its original command and offer IDs.
            source.release_profile_revision,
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
) -> Value {
    let d = offer.decision;
    let m = offer.metadata;
    let approved = d.disposition == Disposition::Accept;
    let mut row = json!({"guid":offer.id,"indexerId":indexer,"indexer":source.name,"protocol":source.protocol,"title":m.title,
 "publishDate":m.published_at,"size":m.size_bytes,"seeders":m.seeders,"leechers":m.leechers,"approved":approved,
 "downloadAllowed":approved && available,"temporarilyRejected":d.disposition==Disposition::Delay,"rejected":!approved,
 "rejections":d.reasons,"customFormatScore":d.custom_formats.map_or(0,|s|s.score),
 "quality":{"quality":{"id":d.quality_id,"name":d.parsed.as_ref().and_then(|p|p.quality_name.as_ref())}}});
    if app.is_tv() {
        row["episodeId"] = json!(target);
        row["episodeRequested"] = json!(true);
    } else {
        row["movieId"] = json!(target);
        row["movieRequested"] = json!(true);
    }
    row
}

pub(super) async fn list(
    State(app): State<Application>,
    client: Option<Extension<RefreshClient>>,
    query: std::result::Result<Query<Filter>, QueryRejection>,
) -> Result<Response> {
    let targets = targets(&app, query.map_err(|_| bad())?.0).await?;
    let sources = sources(&app).await?;
    if targets.len() * sources.len() > MAX_COMMANDS {
        return Err(Failure(StatusCode::PAYLOAD_TOO_LARGE));
    }
    if sources.is_empty() {
        return Ok(Json(json!([])).into_response());
    }
    let state = context(&app, client)?;
    let keys = sources
        .iter()
        .map(|s| ids::digest(&s.id))
        .collect::<Result<Vec<_>>>()?;
    let ids = ids::resolve(&app, ids::Resource::Provider, &keys).await?;
    let now = chrono::Utc::now().timestamp();
    let mut commands = vec![];
    let mut pending = false;
    for (source, indexer) in sources.iter().zip(ids) {
        for &target in &targets {
            let command = admit(&app, state.clone(), source, target, now).await?;
            match command.status {
                CommandStatus::Succeeded => commands.push((command, source, indexer, target)),
                CommandStatus::Failed | CommandStatus::Cancelled => return Err(unavailable()),
                _ => pending = true,
            }
        }
    }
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
                    return Err(Failure(StatusCode::PAYLOAD_TOO_LARGE));
                }
                let available = command.selected_candidate_id.is_none() && offer.expires_at > now;
                let row = wire(&app, source, indexer, target, offer, available);
                bytes += serde_json::to_vec(&row).map_err(|_| unavailable())?.len() + 1;
                if bytes > 4 * 1024 * 1024 {
                    return Err(Failure(StatusCode::PAYLOAD_TOO_LARGE));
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
    let Json(body) = input.map_err(|_| bad())?;
    if body.should_override == Some(true)
        || body.download_client_id.unwrap_or(0) != 0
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
                    | "episodeRequested"
                    | "movieRequested"
            )
        })
    {
        return Err(bad());
    }
    let c = app.db.connect().await?;
    let row=c.query("SELECT c.indexer_id,c.requested_episode_id,c.requested_movie_id FROM search_results r JOIN search_commands c ON c.id=r.command_id WHERE r.id=? AND c.media_type=? AND c.mode='interactive' AND c.selection_kind='default'",params![body.guid.to_string(),app.media()]).await?.next().await?.ok_or_else(missing)?;
    let source = Uuid::parse_str(&row.get::<String>(0)?).map_err(|_| unavailable())?;
    if body.episode_id.is_some() && body.episode_id != row.get::<Option<i64>>(1)?
        || body.movie_id.is_some() && body.movie_id != row.get::<Option<i64>>(2)?
    {
        return Err(conflict());
    }
    if c.query("SELECT 1 FROM v3_wire_ids WHERE id=? AND media_type=? AND resource='provider' AND identity_hash=?",params![body.indexer_id,app.media(),ids::digest(&source)?]).await?.next().await?.is_none(){return Err(missing())}
    let (_, Json(candidate)) = search::grab(
        context(&app, client)?,
        Path(body.guid.to_string()),
        Ok(Query(Empty {})),
        Ok(Json(Empty {})),
    )
    .await
    .map_err(command_error)?;
    // Project only the confirmed native selection. Never reflect forged title,
    // metadata or locator fields from a submitted resource.
    let mut result = json!({"guid":body.guid, "indexerId":body.indexer_id,
        "title":candidate.title, "downloadAllowed":false});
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
