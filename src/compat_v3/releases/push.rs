//! A push supplies background evidence only. Bind GUID replay to an indexer
//! and domain. The receipt binds the typed request before provider defaults are applied.
use super::*;
use crate::{
    commands::rss::{
        RssTargetInput,
        push::{self, PushRelease, ReleasePushInput},
    },
    search::{
        ReleaseTarget, SearchError,
        downloaded::{ScanOwner, resolve_scan_owner},
    },
};

/// Pushers send more than this, such as external IDs and flags. Like upstream, the rest is ignored.
#[derive(Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(in crate::v3) struct Input {
    guid: Option<String>,
    #[serde(default)]
    indexer_id: i32,
    // Omitted additions must preserve the digest of already committed requests.
    #[serde(skip_serializing_if = "Option::is_none")]
    indexer: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    download_client: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    languages: Option<Vec<Language>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    download_client_id: Option<i32>,
    protocol: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    download_protocol: Option<String>,
    episode_id: Option<i32>,
    episode_ids: Option<Vec<i32>>,
    series_id: Option<i32>,
    movie_id: Option<i32>,
    title: String,
    publish_date: String,
    /// Announcements without a size send 0.
    #[serde(default)]
    size: u64,
    download_url: Option<String>,
    magnet_url: Option<String>,
    seeders: Option<u32>,
}

#[derive(Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Language {
    id: i32,
    name: Option<String>,
    name_lower: Option<String>,
}

async fn named(app: &Application, kind: ProviderKind, name: &str, id: i32) -> Result<i32> {
    if name.trim().is_empty() || name.len() > 128 || name.chars().any(char::is_control) {
        return Err(bad());
    }
    let c = app.db.connect().await?;
    let mut rows = c
        .query(
            "SELECT p.id FROM providers p JOIN provider_scopes s ON s.provider_id=p.id
         JOIN provider_implementations i ON i.implementation=p.implementation
         WHERE s.media_type=? AND i.kind=? AND p.name=? COLLATE NOCASE LIMIT 2",
            params![app.media(), kind.database(), name],
        )
        .await?;
    let raw = rows.next().await?.ok_or_else(missing)?.get::<String>(0)?;
    if rows.next().await?.is_some() {
        return Err(Failure::conflict(
            "More than one indexer or download client has this name; send its ID",
        ));
    }
    let provider = Uuid::parse_str(&raw).map_err(|_| unavailable())?;
    if id != 0 {
        issued(&c, app, id, provider).await?;
        return Ok(id);
    }
    ids::resolve(app, ids::Resource::Provider, &[ids::digest(&provider)?])
        .await?
        .pop()
        .ok_or_else(missing)
}

/// Answer a well-formed push that is not taken the way upstream answers one: as a rejected release.
fn refusal(title: &str, reason: impl Into<String>) -> Result {
    Ok(Json(
        json!([{"title":title,"approved":false,"rejected":true,
        "temporarilyRejected":false,"rejections":[reason.into()]}]),
    ))
}

fn origin(url: &str) -> Option<url::Origin> {
    let url = url::Url::parse(url).ok()?;
    matches!(url.scheme(), "http" | "https").then(|| url.origin())
}

fn parse_protocol(raw: &str) -> Option<crate::providers::Protocol> {
    if raw.eq_ignore_ascii_case("torrent") {
        Some(crate::providers::Protocol::Torrent)
    } else if raw.eq_ignore_ascii_case("usenet") {
        Some(crate::providers::Protocol::Usenet)
    } else {
        None
    }
}

fn infer_protocol(
    download_url: &str,
    body: &Input,
) -> std::result::Result<crate::providers::Protocol, &'static str> {
    if let Some(sent) = body
        .protocol
        .as_deref()
        .or(body.download_protocol.as_deref())
        .filter(|s| !s.is_empty())
    {
        let proto = parse_protocol(sent).ok_or("Unsupported release protocol")?;
        if download_url.starts_with("magnet:") && proto != crate::providers::Protocol::Torrent {
            return Err("Magnet releases require the torrent protocol");
        }
        return Ok(proto);
    }
    if download_url.starts_with("magnet:") {
        return Ok(crate::providers::Protocol::Torrent);
    }
    if let Ok(parsed) = url::Url::parse(download_url) {
        let path = parsed.path().to_ascii_lowercase();
        if path.ends_with(".nzb") {
            return Ok(crate::providers::Protocol::Usenet);
        }
        if path.ends_with(".torrent") {
            return Ok(crate::providers::Protocol::Torrent);
        }
    }
    Err("Specify protocol (torrent or usenet) for an unconfigured indexer")
}

/// The indexer whose configured origin serves an HTTP(S) download address.
async fn serving_http(app: &Application, download: &str) -> Result<Option<i32>> {
    let Some(wanted) = origin(download) else {
        return Ok(None);
    };
    let c = app.db.connect().await?;
    let mut rows = c
        .query(
            "SELECT p.id,p.endpoint FROM providers p JOIN provider_scopes s ON s.provider_id=p.id
             JOIN provider_implementations i ON i.implementation=p.implementation
             WHERE s.media_type=? AND i.kind='indexer' AND p.enabled=1 AND p.endpoint IS NOT NULL
             ORDER BY p.priority,p.id",
            params![app.media()],
        )
        .await?;
    while let Some(row) = rows.next().await? {
        if origin(&row.get::<String>(1)?) == Some(wanted.clone()) {
            let id = Uuid::parse_str(&row.get::<String>(0)?).map_err(|_| unavailable())?;
            let ids = ids::resolve(app, ids::Resource::Provider, &[ids::digest(&id)?]).await?;
            return Ok(ids.first().copied());
        }
    }
    Ok(None)
}

/// Find the library title a release names, or say why there is none.
async fn matched(
    app: &Application,
    title: &str,
) -> Result<std::result::Result<ReleaseTarget, &'static str>> {
    if !app.is_tv() {
        if crate::search::parser::parse(title, false).is_err() {
            return Ok(Err("Unable to parse the release title"));
        }
        // Alternative titles and secondary years count, as they do when the release is judged.
        let c = app.db.connect().await?;
        return match resolve_scan_owner(&c, app.domain, title).await {
            Ok(ScanOwner::Movies { movie_id }) => Ok(Ok(ReleaseTarget::Movies { movie_id })),
            Ok(ScanOwner::Tv { .. }) => Err(unavailable()),
            Err(SearchError("no_library_match")) => Ok(Err("Unknown movie")),
            Err(SearchError("ambiguous_library_match")) => {
                Ok(Err("Several movies match this title"))
            }
            Err(_) => Err(unavailable()),
        };
    }
    let titles = crate::parse::Titles::load(&app.db, true)
        .await
        .map_err(Failure::native)?;
    let found = titles.tv(title.into()).await.map_err(Failure::native)?;
    Ok(
        match (found.parsed, found.series, found.episodes.as_slice()) {
            (None, ..) => Err("Unable to parse the release title"),
            (_, None, _) => Err("Unknown series"),
            (_, _, []) => Err("Unknown episode"),
            (_, Some(series), episodes) if episodes.len() <= push::MAX_PUSH_EPISODES => {
                Ok(ReleaseTarget::Tv {
                    series_id: series.id,
                    episode_ids: episodes.iter().map(|episode| episode.id).collect(),
                })
            }
            _ => Err("Too many episodes in one push"),
        },
    )
}

/// Clocks differ a little between machines. A push from the near future counts as published now.
fn published(raw: &str) -> String {
    let now = chrono::Utc::now();
    match chrono::DateTime::parse_from_rfc3339(raw) {
        Ok(at) if at > now && at < now + chrono::Duration::hours(1) => {
            now.to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
        }
        _ => raw.into(),
    }
}

async fn target(app: &Application, body: &Input) -> Result<ReleaseTarget> {
    if !app.is_tv() {
        if body.episode_id.is_some() || body.episode_ids.is_some() || body.series_id.is_some() {
            return Err(bad());
        }
        return Ok(ReleaseTarget::Movies {
            movie_id: i64::from(body.movie_id.filter(|v| *v > 0).ok_or_else(bad)?),
        });
    }
    if body.movie_id.is_some() {
        return Err(bad());
    }
    let ids: Vec<i64> = match (body.episode_id, body.episode_ids.as_deref()) {
        (Some(id), None) => vec![id.into()],
        (one, Some(ids @ [_, ..]))
            if ids.len() <= push::MAX_PUSH_EPISODES && one.is_none_or(|id| ids.contains(&id)) =>
        {
            ids.iter().copied().map(i64::from).collect()
        }
        _ => return Err(bad()),
    };
    let c = app.db.connect().await?;
    let series_id = c
        .query("SELECT series_id FROM episodes WHERE id=?", [ids[0]])
        .await?
        .next()
        .await?
        .ok_or_else(missing)?
        .get::<i64>(0)?;
    if body.series_id.is_some_and(|s| i64::from(s) != series_id) {
        return Err(Failure::conflict("The episode belongs to another series"));
    }
    Ok(ReleaseTarget::Tv {
        series_id,
        episode_ids: ids,
    })
}

struct ResolvedPushSource {
    id: Uuid,
    revision: i64,
    protocol: crate::providers::Protocol,
    category: u32,
    endpoint: Option<String>,
}

enum SourceOutcome {
    Resolved(ResolvedPushSource),
    Refused(&'static str),
}

async fn resolve_configured_source(
    app: &Application,
    c: &libsql::Connection,
    body: &Input,
    guid: &str,
    indexer: i32,
    anime: bool,
    default_category: u32,
) -> std::result::Result<SourceOutcome, Failure> {
    let source = transport::reference(app, ProviderKind::Indexer, indexer).await?;
    if let Some(name) = body.indexer.as_ref().filter(|_| body.indexer_id != 0) {
        named(app, ProviderKind::Indexer, name, indexer).await?;
    }
    // The earlier V3 draft keyed pushes by provider UUID. Never resubmit an old effect.
    let previous = request_id(&("v3-release-push", app.media(), source.id, guid))?;
    if c.query(
        "SELECT 1 FROM release_push_receipts WHERE request_id=?",
        [previous.to_string()],
    )
    .await?
    .next()
    .await?
    .is_some()
    {
        return Err(Failure::conflict(
            "This release was already pushed; check Activity",
        ));
    }
    let info = c
        .query(
            "SELECT i.protocol,p.endpoint,
                    (SELECT cat.value FROM (SELECT 0 AS anime UNION ALL SELECT 1) kind
                     JOIN json_each(CASE kind.anime WHEN 1 THEN s.anime_categories ELSE s.categories END) cat
                     ORDER BY kind.anime<>?4,cat.value LIMIT 1),
                    s.categories
             FROM providers p
             JOIN provider_implementations i ON i.implementation=p.implementation
             JOIN provider_scopes s ON s.provider_id=p.id
             WHERE p.id=?1 AND p.revision=?2 AND s.media_type=?3",
            params![
                source.id.to_string(),
                source.revision,
                app.media(),
                i64::from(anime)
            ],
        )
        .await?
        .next()
        .await?;
    let Some(row) = info else {
        return Ok(SourceOutcome::Refused(
            "The indexer has no scope for this application",
        ));
    };
    let protocol_name = row.get::<String>(0)?;
    let protocol = parse_protocol(&protocol_name).ok_or_else(unavailable)?;
    let endpoint = row.get::<String>(1)?;
    let sent_protocol = body
        .protocol
        .as_deref()
        .or(body.download_protocol.as_deref())
        .filter(|s| !s.is_empty());
    if sent_protocol.is_some_and(|sent| !sent.eq_ignore_ascii_case(&protocol_name)) {
        return Ok(SourceOutcome::Refused("The indexer uses another protocol"));
    }
    let category = match row.get::<Option<i64>>(2)? {
        Some(cat) => u32::try_from(cat).map_err(|_| {
            Failure::conflict("The indexer category is not usable; check the indexer settings")
        })?,
        None => {
            let raw_categories = row.get::<Option<String>>(3)?;
            if raw_categories.is_none() || raw_categories.as_deref() == Some("[]") {
                default_category
            } else {
                return Ok(SourceOutcome::Refused(
                    "The indexer has no category for this application",
                ));
            }
        }
    };
    Ok(SourceOutcome::Resolved(ResolvedPushSource {
        id: source.id,
        revision: source.revision,
        protocol,
        category,
        endpoint: Some(endpoint),
    }))
}

pub(in crate::v3) async fn receive(
    State(app): State<Application>,
    client: Option<Extension<RefreshClient>>,
    query: RawQuery,
    input: std::result::Result<Json<Input>, JsonRejection>,
) -> Result {
    catalog::no_parameters(query)?;
    let Json(mut body) = input.map_err(Failure::json)?;
    let magnet = body.magnet_url.clone().filter(|url| !url.is_empty());
    let download = body.download_url.clone().filter(|url| !url.is_empty());
    // A magnet needs no further request, so it wins when both are sent.
    let download_url = magnet.or(download).ok_or_else(|| {
        Failure::because(
            StatusCode::BAD_REQUEST,
            "download_url_required",
            "Send downloadUrl or magnetUrl",
            Some("downloadUrl"),
        )
    })?;
    let digest;
    let guid = match body.guid.clone() {
        Some(guid) => {
            digest = ids::digest(&("v3-release-push", app.media(), &body))?;
            guid
        }
        // Pushers without a GUID announce one release several times, each with the current time.
        None => {
            let published = std::mem::take(&mut body.publish_date);
            digest = ids::digest(&("v3-release-push", app.media(), &body))?;
            body.publish_date = published;
            // One magnet can come back under another title. That is a new push, not a changed one.
            format!("PUSH-{digest}")
        }
    };
    body.download_client_id = body.download_client_id.filter(|id| *id != 0);
    body.download_client = body.download_client.filter(|name| !name.is_empty());
    body.indexer = body.indexer.filter(|name| !name.is_empty());
    let c = app.db.connect().await?;
    let indexer = if body.indexer_id != 0 {
        Some(body.indexer_id)
    } else {
        if let Some(candidate) = push::replay_wire(&c, &digest)
            .await
            .map_err(command_error)?
        {
            return response(&app, &candidate).await;
        }
        let known = match body.indexer.as_deref() {
            Some(name) => match named(&app, ProviderKind::Indexer, name, 0).await {
                Err(failure) if failure.is(StatusCode::NOT_FOUND) => None,
                found => Some(found?),
            },
            None => None,
        };
        match known {
            Some(id) => Some(id),
            None => serving_http(&app, &download_url).await?,
        }
    };
    let wire_indexer = indexer.unwrap_or(0);
    // Keep unconfigured sources in separate GUID namespaces by normalized indexer name so two
    // independent pushers emitting the same local GUID do not collide on one receipt or candidate.
    let unconfigured_namespace = if indexer.is_none() {
        body.indexer
            .as_deref()
            .map(|name| name.trim().to_ascii_lowercase())
    } else {
        None
    };
    let id = if let Some(indexer_id) = indexer {
        request_id(&("v3-release-push", app.media(), indexer_id, &guid))?
    } else if let Some(key) = unconfigured_namespace.as_deref() {
        request_id(&("v3-release-push", app.media(), 0i32, key, &guid))?
    } else {
        request_id(&("v3-release-push", app.media(), 0i32, &guid))?
    };
    if let Some(candidate) = push::replay(&c, id, &digest).await.map_err(command_error)? {
        return Ok(Json(json!([receipt(&app, wire_indexer, &candidate)?])));
    }
    let unnamed = body.episode_id.is_none()
        && body.episode_ids.is_none()
        && body.series_id.is_none()
        && body.movie_id.is_none();
    let target = if unnamed {
        match matched(&app, &body.title).await? {
            Ok(target) => target,
            Err(reason) => return refusal(&body.title, reason),
        }
    } else {
        target(&app, &body).await?
    };
    let client_id = match &body.download_client {
        Some(name) => Some(
            named(
                &app,
                ProviderKind::DownloadClient,
                name,
                body.download_client_id.unwrap_or(0),
            )
            .await?,
        ),
        None => body.download_client_id,
    };
    let choices = crate::languages::language_choices(app.domain);
    let mut languages = Vec::new();
    for language in body.languages.as_deref().unwrap_or(&[]) {
        let (_, name) = choices
            .iter()
            .find(|(id, _)| *id == language.id && *id > 0)
            .ok_or_else(bad)?;
        if language
            .name
            .as_deref()
            .is_some_and(|label| !label.eq_ignore_ascii_case(name))
        {
            return Err(bad());
        }
        languages.push((*name).to_owned());
    }
    let anime = match &target {
        ReleaseTarget::Tv { series_id, .. } => c
            .query(
                "SELECT 1 FROM library_settings WHERE media_type='tv' AND series_id=? AND series_type='anime'",
                [*series_id],
            )
            .await?
            .next()
            .await?
            .is_some(),
        ReleaseTarget::Movies { .. } => false,
    };
    let default_category = if app.is_tv() {
        if anime { 5070 } else { 5000 }
    } else {
        2000
    };
    let resolved = if let Some(indexer) = indexer {
        match resolve_configured_source(&app, &c, &body, &guid, indexer, anime, default_category)
            .await?
        {
            SourceOutcome::Resolved(resolved) => resolved,
            SourceOutcome::Refused(reason) => return refusal(&body.title, reason),
        }
    } else {
        let protocol = match infer_protocol(&download_url, &body) {
            Ok(protocol) => protocol,
            Err(reason) => return refusal(&body.title, reason),
        };
        ResolvedPushSource {
            id: Uuid::nil(),
            revision: 1,
            protocol,
            category: default_category,
            endpoint: None,
        }
    };
    let State(state) = context(&app, client)?;
    if download_url.starts_with("magnet:") {
        if resolved.protocol != crate::providers::Protocol::Torrent {
            return refusal(&body.title, "Magnet releases require the torrent protocol");
        }
    } else {
        let parsed = url::Url::parse(&download_url).ok();
        let configured = resolved
            .endpoint
            .as_deref()
            .and_then(|e| url::Url::parse(e).ok());
        let allowed = match parsed {
            Some(url) => {
                state
                    .client
                    .push_host_policy()
                    .verify_download(&url, configured.as_ref())
                    .await
            }
            None => false,
        };
        if !allowed {
            return refusal(
                &body.title,
                "The download address is blocked by the host policy",
            );
        }
    }
    let selection = client_selection(&app, client_id).await?;
    if let (Some(name), Some(id)) = (&body.download_client, client_id) {
        named(&app, ProviderKind::DownloadClient, name, id).await?;
    }
    let input = ReleasePushInput {
        request_id: id,
        source: RssTargetInput {
            media_type: app.domain,
            indexer_id: resolved.id,
            indexer_revision: resolved.revision,
            client_selection: Some(selection),
            client_id: None,
            client_revision: None,
        },
        target,
        release: PushRelease {
            guid,
            title: body.title.clone(),
            published_at: published(&body.publish_date),
            size_bytes: Some(body.size).filter(|size| *size > 0),
            category: resolved.category,
            download_url,
            seeders: body.seeders,
            languages,
        },
    };
    let candidate = match push::submit(
        state.db,
        state.client,
        input,
        Some(push::WirePush {
            digest,
            protocol: resolved.protocol,
            source_namespace: unconfigured_namespace,
        }),
    )
    .await
    {
        Ok((_, Json(candidate))) => candidate,
        Err(error) => {
            let reason = match error.1 {
                "target_conflict" => "A download of this title is already active",
                "protocol_mismatch" => "The selected download client uses another protocol",
                "provider_changed" => {
                    "The configured indexer or download client changed or is disabled"
                }
                _ => return Err(command_error(error)),
            };
            return refusal(&body.title, reason);
        }
    };
    response(&app, &candidate).await
}

async fn response(app: &Application, candidate: &commands::rss::RssCandidate) -> Result {
    // A replay belongs to the original source even after its name is reassigned.
    let indexer = if candidate.source.indexer_id.is_nil() {
        0
    } else {
        ids::resolve(
            app,
            ids::Resource::Provider,
            &[ids::digest(&candidate.source.indexer_id)?],
        )
        .await?
        .pop()
        .ok_or_else(missing)?
    };
    Ok(Json(json!([receipt(app, indexer, candidate)?])))
}
