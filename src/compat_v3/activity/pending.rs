//! Only native RSS releases with no client attempt can be cancelled or explicitly requested
//! here. One that covers several episodes is a single row, under its first episode. A client
//! observation has a distinct, read-only ID.
use super::*;
use axum::extract::Path;
use libsql::{Connection, params};
use std::collections::BTreeSet;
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
      EXISTS(SELECT 1 FROM json_each(r.decision_reasons_json) WHERE value='configured_delay'),r.status,x.season,p.name,r.created_at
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
    // Upstream defaults removeFromClient to true. Never silently downgrade it.
    if args.take("removeFromClient").as_deref() != Some("false") {
        return Err(bad());
    }
    for flag in ["blocklist", "changeCategory", "skipRedownload"] {
        if args.take(flag).is_some_and(|v| v != "false") {
            return Err(bad());
        }
    }
    args.finish()?;
    act(app, requested, Action::Cancel).await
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
    Cancel,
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
                    Action::Cancel => crate::commands::rss::cancel_pending_in_transaction(&tx,row.id,app.domain).await,
                    Action::Grab => crate::commands::rss::grab::request(&tx,row.id,app.domain).await,
                }.map_err(Failure::native)?;
            }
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
