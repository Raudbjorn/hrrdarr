//! A push supplies background evidence only. Bind GUID replay to an indexer
//! and domain. The receipt binds the typed request before provider defaults are applied.
use super::*;
use crate::{
    commands::rss::{
        RssTargetInput,
        push::{self, PushRelease, ReleasePushInput},
    },
    search::ReleaseTarget,
};

#[derive(Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(in crate::v3) struct Input {
    guid: String,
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
    episode_id: Option<i32>,
    episode_ids: Option<Vec<i32>>,
    series_id: Option<i32>,
    movie_id: Option<i32>,
    title: String,
    publish_date: String,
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
        return Err(conflict());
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
    let id = match (body.episode_id, body.episode_ids.as_deref()) {
        (Some(id), None) => id,
        (None, Some([id])) => *id,
        (Some(id), Some([only])) if id == *only => id,
        _ => return Err(bad()),
    };
    let c = app.db.connect().await?;
    let series_id = c
        .query("SELECT series_id FROM episodes WHERE id=?", [id])
        .await?
        .next()
        .await?
        .ok_or_else(missing)?
        .get::<i64>(0)?;
    if body.series_id.is_some_and(|s| i64::from(s) != series_id) {
        return Err(conflict());
    }
    Ok(ReleaseTarget::Tv {
        series_id,
        episode_ids: vec![i64::from(id)],
    })
}

pub(in crate::v3) async fn receive(
    State(app): State<Application>,
    client: Option<Extension<RefreshClient>>,
    query: RawQuery,
    input: std::result::Result<Json<Input>, JsonRejection>,
) -> Result {
    catalog::no_parameters(query)?;
    let Json(body) = input.map_err(|e| {
        Failure(if e.status() == StatusCode::PAYLOAD_TOO_LARGE {
            e.status()
        } else {
            StatusCode::BAD_REQUEST
        })
    })?;
    let digest = ids::digest(&("v3-release-push", app.media(), &body))?;
    let c = app.db.connect().await?;
    let indexer = if body.indexer_id != 0 {
        body.indexer_id
    } else {
        // Reuse the original owner even if a name has since moved to another provider.
        if let Some(row) = c
            .query(
                "SELECT request_id FROM release_push_receipts WHERE request_digest=?",
                [digest.clone()],
            )
            .await?
            .next()
            .await?
        {
            let prior = Uuid::parse_str(&row.get::<String>(0)?).map_err(|_| unavailable())?;
            let candidate = push::replay(&c, prior, &digest)
                .await
                .map_err(command_error)?
                .ok_or_else(conflict)?;
            let wire = ids::resolve(
                &app,
                ids::Resource::Provider,
                &[ids::digest(&candidate.source.indexer_id)?],
            )
            .await?
            .pop()
            .ok_or_else(missing)?;
            return Ok(Json(json!([receipt(&app, wire, &candidate)?])));
        }
        named(
            &app,
            ProviderKind::Indexer,
            body.indexer.as_deref().ok_or_else(bad)?,
            0,
        )
        .await?
    };
    let id = request_id(&("v3-release-push", app.media(), indexer, &body.guid))?;
    if let Some(candidate) = push::replay(&c, id, &digest).await.map_err(command_error)? {
        return Ok(Json(json!([receipt(&app, indexer, &candidate)?])));
    }
    let target = target(&app, &body).await?;
    let source = transport::reference(&app, ProviderKind::Indexer, indexer).await?;
    if let Some(name) = &body.indexer {
        named(&app, ProviderKind::Indexer, name, indexer).await?;
    }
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
    for language in body.languages.unwrap_or_default() {
        let (_, name) = choices
            .iter()
            .find(|(id, _)| *id == language.id && *id > 0)
            .ok_or_else(bad)?;
        if language
            .name
            .is_some_and(|label| !label.eq_ignore_ascii_case(name))
        {
            return Err(bad());
        }
        languages.push((*name).to_owned());
    }
    // The earlier V3 draft keyed pushes by provider UUID. Never resubmit an old effect.
    let previous = request_id(&("v3-release-push", app.media(), source.id, &body.guid))?;
    if c.query(
        "SELECT 1 FROM release_push_receipts WHERE request_id=?",
        [previous.to_string()],
    )
    .await?
    .next()
    .await?
    .is_some()
    {
        return Err(conflict());
    }
    // V3 has no trusted category field. A source with several possible
    // categories requires the native push API, which supplies that evidence.
    let mut rows=c.query("SELECT DISTINCT i.protocol, cat.value FROM providers p
 JOIN provider_implementations i ON i.implementation=p.implementation
 JOIN provider_scopes s ON s.provider_id=p.id JOIN json_each(s.categories) cat
 WHERE p.id=?1 AND p.revision=?2 AND s.media_type=?3
 UNION SELECT i.protocol, cat.value FROM providers p JOIN provider_implementations i ON i.implementation=p.implementation
 JOIN provider_scopes s ON s.provider_id=p.id JOIN json_each(s.anime_categories) cat
 WHERE p.id=?1 AND p.revision=?2 AND s.media_type=?3 LIMIT 2",params![source.id.to_string(),source.revision,app.media()]).await?;
    let row = rows.next().await?.ok_or_else(conflict)?;
    // Local libSQL rows borrow the current statement cursor. Read both
    // columns before advancing to check for an ambiguous second category.
    let protocol = row.get::<String>(0)?;
    if body.protocol.is_some_and(|p| p != protocol) {
        return Err(conflict());
    }
    let category = u32::try_from(row.get::<i64>(1)?).map_err(|_| conflict())?;
    if rows.next().await?.is_some() {
        return Err(conflict());
    }
    drop(rows);
    let download_url = match (body.download_url, body.magnet_url) {
        (Some(url), None) | (None, Some(url)) => url,
        _ => return Err(bad()),
    };
    let selection = client_selection(&app, client_id).await?;
    if let (Some(name), Some(id)) = (&body.download_client, client_id) {
        named(&app, ProviderKind::DownloadClient, name, id).await?;
    }
    let input = ReleasePushInput {
        request_id: id,
        source: RssTargetInput {
            media_type: app.domain,
            indexer_id: source.id,
            indexer_revision: source.revision,
            client_selection: Some(selection),
            client_id: None,
            client_revision: None,
        },
        target,
        release: PushRelease {
            guid: body.guid,
            title: body.title,
            published_at: body.publish_date,
            size_bytes: body.size,
            category,
            download_url,
            seeders: body.seeders,
            languages,
        },
    };
    let State(state) = context(&app, client)?;
    let (_, Json(candidate)) = push::submit(state.db, state.client, input, Some(digest))
        .await
        .map_err(command_error)?;
    Ok(Json(json!([receipt(&app, indexer, &candidate)?])))
}
