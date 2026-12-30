//! Queue actions. A release that no client has seen yet can be cancelled or requested at once. One
//! that covers several episodes is a single row, under its first episode. A tracked download is
//! removed through the native client controls.
use super::*;
use axum::extract::Path;
use libsql::{Connection, params};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

pub(super) struct Pending {
    pub key: String,
    id: Uuid,
    pub title: String,
    pub owner: i64,
    pub episode: Option<i64>,
    pub season: Option<i64>,
    pub indexer: Option<String>,
    pub created: i64,
    pub size: Option<i64>,
    pub status: &'static str,
    pub protocol: &'static str,
    cancelled: bool,
}

pub(super) async fn load(
    c: &Connection,
    app: &Application,
    requested: Option<&BTreeSet<String>>,
) -> Result<Vec<Pending>> {
    let (selection, ids) = match requested {
        Some(keys) => {
            let ids = keys
                .iter()
                .map(|key| {
                    Uuid::parse_str(key.get(..32).ok_or_else(unavailable)?)
                        .map_err(|_| unavailable())
                })
                .collect::<Result<Vec<_>>>()?;
            (
                "r.id IN (SELECT value FROM json_each(?2)) AND r.status IN ('pending','cancelled')",
                json!(ids).to_string(),
            )
        }
        None => ("r.status='pending'", String::new()),
    };
    let sql = format!("SELECT r.id,r.title,r.series_id,e.episode_id,r.movie_id,p.implementation,
      EXISTS(SELECT 1 FROM json_each(r.decision_reasons_json) WHERE value='configured_delay'),r.status,x.season,p.name,r.created_at,r.size_bytes
      FROM rss_candidates r
      LEFT JOIN rss_candidate_episodes e ON e.candidate_id=r.id
      LEFT JOIN episodes x ON x.id=e.episode_id
      LEFT JOIN providers p ON p.id=r.indexer_id AND p.revision=r.indexer_revision
      WHERE r.media_type=?1 AND {selection}
      AND r.search_result_id IS NULL AND r.attempts=0 AND r.submission_identity_json IS NULL
      AND NOT EXISTS(SELECT 1 FROM rss_client_attempts WHERE candidate_id=r.id)
      AND NOT EXISTS(SELECT 1 FROM rss_hash_claims WHERE candidate_id=r.id)
      AND ((r.media_type='movies' AND r.movie_id IS NOT NULL) OR
           (r.media_type='tv' AND e.episode_id IS NOT NULL AND NOT EXISTS
                (SELECT 1 FROM rss_candidate_episodes o WHERE o.candidate_id=r.id AND o.episode_id<e.episode_id)))
      ORDER BY r.id LIMIT 1025");
    let mut rows = if requested.is_some() {
        c.query(&sql, params![app.media(), ids]).await?
    } else {
        c.query(&sql, [app.media()]).await?
    };
    let mut result = vec![];
    while let Some(row) = rows.next().await? {
        if result.len() >= 1024 {
            return Err(unavailable());
        }
        let id: Uuid = row.get::<String>(0)?.parse().map_err(|_| unavailable())?;
        let episode: Option<i64> = row.get(3)?;
        let owner: i64 = if app.is_tv() {
            row.get(2)?
        } else {
            row.get(4)?
        };
        if app.is_tv() != episode.is_some() {
            return Err(unavailable());
        }
        let protocol = protocol(row.get::<Option<String>>(5)?.as_deref());
        result.push(Pending {
            id,
            title: row.get(1)?,
            // Encode the UUID for indexed lookup. Recheck the entire target before acting.
            key: format!(
                "{}{:016x}{:016x}",
                id.simple(),
                owner,
                episode.unwrap_or_default()
            ),
            owner,
            episode,
            season: row.get(8)?,
            indexer: row.get(9)?,
            created: row.get(10)?,
            size: row.get(11)?,
            protocol,
            status: if row.get::<bool>(6)? {
                "delay"
            } else {
                "queued"
            },
            cancelled: row.get::<String>(7)? == "cancelled",
        });
    }
    Ok(result)
}

pub(super) async fn one(
    State(app): State<Application>,
    Path(raw): Path<String>,
    query: Filters,
) -> Result<StatusCode> {
    cancel(&app, query, vec![parse_id(&raw)?]).await
}
pub(super) async fn bulk(
    State(app): State<Application>,
    query: Filters,
    input: std::result::Result<Json<removals::Batch>, axum::extract::rejection::JsonRejection>,
) -> Result<StatusCode> {
    cancel(&app, query, batch_ids(input)?).await
}
fn batch_ids(
    input: std::result::Result<Json<removals::Batch>, axum::extract::rejection::JsonRejection>,
) -> Result<Vec<i32>> {
    let Json(batch) = input.map_err(Failure::json)?;
    Ok(batch.ids)
}
async fn cancel(app: &Application, query: Filters, requested: Vec<i32>) -> Result<StatusCode> {
    let mut args = Args::new(query)?;
    let mut flag = |name: &str, default: bool| match args.take(name) {
        None => Ok(default),
        Some(value) => value.to_ascii_lowercase().parse::<bool>().map_err(|_| {
            Failure::because(
                StatusCode::BAD_REQUEST,
                "invalid_field",
                format!("{name} must be true or false"),
                Some(name),
            )
        }),
    };
    let from_client = flag("removeFromClient", true)?;
    let blocklist = flag("blocklist", false)?;
    let skip_search = flag("skipRedownload", false)?;
    let change_category = flag("changeCategory", false)?;
    args.finish()?;
    if change_category && !from_client {
        return Err(Failure::because(
            StatusCode::BAD_REQUEST,
            "unsupported_field",
            "Changing the category of a queued download is not supported",
            Some("changeCategory"),
        ));
    }
    act(
        app,
        requested,
        Action::Remove {
            from_client,
            blocklist,
            // Upstream looks for another release only after it blocked this one.
            search: blocklist && !skip_search,
        },
    )
    .await
}

pub(super) async fn grab_one(
    State(app): State<Application>,
    Path(raw): Path<String>,
    query: Filters,
) -> Result<StatusCode> {
    Args::new(query)?.finish()?;
    act(&app, vec![parse_id(&raw)?], Action::Grab).await
}

pub(super) async fn grab_bulk(
    State(app): State<Application>,
    query: Filters,
    input: std::result::Result<Json<removals::Batch>, axum::extract::rejection::JsonRejection>,
) -> Result<StatusCode> {
    Args::new(query)?.finish()?;
    act(&app, batch_ids(input)?, Action::Grab).await
}

#[derive(Clone, Copy)]
enum Action {
    Remove {
        from_client: bool,
        blocklist: bool,
        search: bool,
    },
    Grab,
}

async fn act(app: &Application, requested: Vec<i32>, action: Action) -> Result<StatusCode> {
    if requested.is_empty()
        || requested.len() > 100
        || requested.iter().any(|id| *id <= 0)
        || requested.iter().collect::<BTreeSet<_>>().len() != requested.len()
    {
        return Err(bad());
    }
    let c = app.db.connect().await?;
    let tx = c
        .transaction_with_behavior(libsql::TransactionBehavior::Immediate)
        .await?;
    let outcome=async {
        let mut rows=tx.query("SELECT identity_hash FROM v3_wire_ids WHERE media_type=? AND resource='queue' AND id IN (SELECT value FROM json_each(?))",params![app.media(),json!(requested).to_string()]).await?;
        let mut keys=BTreeSet::new();
        while let Some(row)=rows.next().await? {keys.insert(row.get::<String>(0)?);}
        drop(rows);
        if keys.len()!=requested.len(){return Err(missing());}
        for row in load(&tx,app,Some(&keys)).await? {
            // Only a repeated cancellation can succeed on an already cancelled receipt.
            if row.cancelled && matches!(action, Action::Grab) {
                return Err(Failure::conflict("This pending release was already cancelled"));
            }
            if keys.remove(&row.key) && !row.cancelled {
                match action {
                    Action::Remove { blocklist: true, .. } => return Err(Failure::because(
                        StatusCode::CONFLICT,
                        "release_not_downloaded",
                        format!("{} is still waiting to be sent to a client, so it cannot be blocked", row.title),
                        Some("blocklist"),
                    )),
                    Action::Remove { .. } => crate::commands::rss::cancel_pending_in_transaction(&tx,row.id,app.domain).await,
                    Action::Grab => crate::commands::rss::grab::request(&tx,row.id,app.domain).await,
                }.map_err(Failure::native)?;
            }
        }
        if let Action::Remove { from_client, blocklist, search } = action && !keys.is_empty() {
            remove_downloads(&tx, app, &mut keys, from_client, blocklist, search).await?;
        }
        if !keys.is_empty(){return Err(Failure::conflict("A selected release is no longer pending; reload the queue"));}
        Ok(StatusCode::OK)
    }.await;
    if outcome.is_ok() {
        tx.commit().await?;
    } else {
        tx.rollback().await?;
    }
    outcome
}

/// Give up the downloads named by `keys`, and take each key that was handled.
async fn remove_downloads(
    c: &Connection,
    app: &Application,
    keys: &mut BTreeSet<String>,
    from_client: bool,
    blocklist: bool,
    search: bool,
) -> Result<()> {
    use crate::commands::client_control::{block_tracked, remove_tracked};
    let mut found = BTreeMap::new();
    let mut rows = c.query(QUEUE_SQL, [app.media()]).await?;
    while let Some(row) = rows.next().await? {
        let item: Value =
            serde_json::from_str(&row.get::<String>(3)?).map_err(|_| unavailable())?;
        let hash = item["hash"].as_str().ok_or_else(unavailable)?;
        let episode: Option<i64> = row.get(6)?;
        if keys.remove(&ids::digest(&(row.get::<String>(0)?, hash, episode))?) {
            // Every episode of a pack names the same download.
            let title = item["name"].as_str().unwrap_or_default().to_owned();
            found.insert(row.get::<Option<String>>(16)?, title);
        }
    }
    drop(rows);
    for (receipt, title) in found {
        let refuse = |code: &str, reason: &str, property: Option<&str>| {
            Failure::because(
                StatusCode::CONFLICT,
                code,
                format!("{title}: {reason}"),
                property,
            )
        };
        let Some(receipt) = receipt else {
            return Err(refuse(
                "download_not_tracked",
                "this download was not started here, so it cannot be removed here",
                None,
            ));
        };
        let result = if from_client {
            remove_tracked(c, &receipt, app.domain, blocklist, search).await
        } else if blocklist {
            block_tracked(c, &receipt, app.domain, search).await
        } else {
            return Err(refuse(
                "unsupported_field",
                "leaving it in the client needs blocklist=true",
                Some("removeFromClient"),
            ));
        };
        result.map_err(|error| match error.1 {
            "download_import_started" => refuse(
                error.1,
                "its import has started, so its release cannot be blocked",
                Some("blocklist"),
            ),
            "download_not_removable" => refuse(
                error.1,
                "the client cannot remove it in its current state",
                None,
            ),
            _ => Failure::native(error),
        })?;
    }
    Ok(())
}
