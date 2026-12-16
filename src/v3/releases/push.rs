//! A push supplies background evidence only. Bind GUID replay to an indexer
//! and domain. The receipt binds the typed request before provider defaults are applied.
use super::*;
use crate::{
    commands::rss::{
        RssTargetInput,
        push::{self, PushRelease, ReleasePushInput},
    },
    providers::administration::ProviderSelectionItem,
    search::ReleaseTarget,
};

#[derive(Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(in crate::v3) struct Input {
    guid: String,
    indexer_id: i32,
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

// Resolve only previously issued provider IDs on the selected mount.
// Background pushes do not require interactive searches to be enabled.
async fn source_for_push(app: &Application, indexer: i32) -> Result<ProviderSelectionItem> {
    let c = app.db.connect().await?;
    let mut rows = c
        .query(
            "SELECT p.id, p.revision, w.identity_hash FROM v3_wire_ids w
         JOIN provider_scopes s ON s.media_type=w.media_type
         JOIN providers p ON p.id=s.provider_id
         JOIN provider_implementations i ON i.implementation=p.implementation
         WHERE w.id=? AND w.media_type=? AND w.resource='provider'
         AND i.kind='indexer' LIMIT ?",
            params![indexer, app.media(), (MAX_PROVIDERS + 1) as i64],
        )
        .await?;
    let mut found = None;
    for n in 0..=MAX_PROVIDERS {
        let Some(row) = rows.next().await? else {
            break;
        };
        if n == MAX_PROVIDERS {
            return Err(unavailable());
        }
        let id = Uuid::parse_str(&row.get::<String>(0)?).map_err(|_| unavailable())?;
        if ids::digest(&id)? == row.get::<String>(2)? {
            found = Some(ProviderSelectionItem {
                id,
                revision: row.get(1)?,
            });
        }
    }
    found.ok_or_else(missing)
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
    // A committed push belongs to its captured source even after a rename or scope edit.
    let id = request_id(&("v3-release-push", app.media(), body.indexer_id, &body.guid))?;
    let digest = ids::digest(&("v3-release-push", app.media(), &body))?;
    let c = app.db.connect().await?;
    if let Some(candidate) = push::replay(&c, id, &digest).await.map_err(command_error)? {
        return decision(body.indexer_id, candidate);
    }
    let target = target(&app, &body).await?;
    let source = source_for_push(&app, body.indexer_id).await?;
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
    let input = ReleasePushInput {
        request_id: id,
        source: RssTargetInput {
            media_type: app.domain,
            indexer_id: source.id,
            indexer_revision: source.revision,
            client_selection: Some(ClientSelection::Default {}),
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
            languages: vec![],
        },
    };
    let State(state) = context(&app, client)?;
    let (_, Json(candidate)) = push::submit(state.db, state.client, input, Some(digest))
        .await
        .map_err(command_error)?;
    decision(body.indexer_id, candidate)
}

fn decision(indexer_id: i32, candidate: crate::commands::rss::RssCandidate) -> Result {
    // Both controllers return a list of decisions, including a single push.
    Ok(Json(
        json!([{"indexerId":indexer_id, "title":candidate.title,
        "rejected":candidate.status=="rejected", "rejections":candidate.reasons}]),
    ))
}
