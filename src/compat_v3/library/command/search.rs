//! Group IDs share the command namespace, with a distinct identity from metadata refresh.
use super::*;
use crate::commands::search::groups::{self, Group};
use uuid::Uuid;

fn key(group: &Group) -> Result<String> {
    ids::digest(&("tv-search", group.id))
}
pub(super) fn resource(id: i32, group: &Group) -> Result<Value> {
    let series = wire_id(group.series_id)?;
    let (name, label, body) = if let Some(season) = group.season {
        (
            "SeasonSearch",
            "Season Search",
            json!({"name":"SeasonSearch","seriesId":series,"seasonNumber":season}),
        )
    } else {
        (
            "SeriesSearch",
            "Series Search",
            json!({"name":"SeriesSearch","seriesId":series}),
        )
    };
    let (status, result) = status_result(group.status);
    let mut row = json!({"id":id,"name":name,"commandName":label,"body":body,"status":status,"result":result,
        "priority":"normal","queued":timestamp(group.created_at)?,
        "message":format!("{} episodes, {} completed, {} failed, {} cancelled",group.total,group.completed,group.failed,group.cancelled)});
    progress(&mut row, group.started_at, group.completed_at, None)?;
    Ok(row)
}
pub(super) async fn start(
    app: &Application,
    mut fields: Fields,
    season_search: bool,
    client: Option<axum::Extension<crate::providers::RefreshClient>>,
) -> Result<axum::response::Response> {
    let body = fields.clone();
    let series = id_field(fields.remove("seriesId").ok_or_else(invalid)?)?;
    let season = if season_search {
        Some(
            fields
                .remove("seasonNumber")
                .and_then(|n| n.as_i64())
                .filter(|n| (0..=65535).contains(n))
                .ok_or_else(invalid)?,
        )
    } else {
        None
    };
    let request = fields
        .remove("requestId")
        .map(|id| Uuid::parse_str(id.as_str().ok_or_else(invalid)?).map_err(|_| invalid()))
        .transpose()?;
    if !fields.is_empty() {
        return Err(Failure::unknown("field", fields.keys()));
    }
    let axum::Extension(client) = client
        .filter(|x| x.0.matches_database(&app.db))
        .ok_or_else(unavailable)?;
    let c = commands::connection(&app.db).await.map_err(failure)?;
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await?;
    let group = match groups::admit(&tx, &client, request, series, season).await {
        Ok(group) => group,
        // Both applications accept the search and leave unmonitored or complete episodes out.
        Err(commands::Error(_, "no_eligible_episodes")) => {
            let monitored = tx
                .query("SELECT monitored FROM series WHERE id=?", [series])
                .await?
                .next()
                .await?
                .ok_or_else(missing)?
                .get::<i64>(0)?
                != 0;
            let mut body = body;
            body.remove("requestId");
            let name = if season_search {
                "SeasonSearch"
            } else {
                "SeriesSearch"
            };
            body.insert("name".into(), json!(name));
            let admission = commands::compat::Admission {
                members: vec![],
                message: Some(
                    if monitored {
                        "No monitored episode needs a search"
                    } else {
                        "The series is not monitored, so nothing was searched"
                    }
                    .into(),
                ),
            };
            let response = batches::save(&tx, app, body, admission).await?;
            tx.commit().await?;
            return Ok(response);
        }
        Err(error) => return Err(failure(error)),
    };
    let assigned = ids::resolve_in(&tx, app, Resource::Command, &[key(&group)?]).await?;
    let id = *assigned.first().ok_or_else(unavailable)?;
    let row = resource(id, &group)?;
    let location = format!("{}/api/v3/command/{id}", app.prefix());
    tx.commit().await?;
    Ok((StatusCode::CREATED, [(LOCATION, location)], Json(row)).into_response())
}

pub(super) async fn append(
    c: &Connection,
    app: &Application,
    out: &mut Vec<(CommandStatus, CommandPriority, i64, Value)>,
) -> Result<()> {
    if !app.is_tv() {
        return Ok(());
    }
    let groups = groups::summaries(c, None).await.map_err(failure)?;
    if groups.is_empty() {
        return Ok(());
    }
    let keys = groups.iter().map(key).collect::<Result<Vec<_>>>()?;
    let assigned = ids::resolve(app, Resource::Command, &keys).await?;
    for (group, id) in groups.iter().zip(assigned) {
        out.push((
            group.status,
            CommandPriority::Normal,
            group.created_at,
            resource(id, group)?,
        ));
    }
    Ok(())
}

pub(super) async fn lookup(c: &Connection, app: &Application, id: i32) -> Result<Option<Group>> {
    if !app.is_tv() {
        return Ok(None);
    }
    let hash=c.query("SELECT identity_hash FROM v3_wire_ids WHERE media_type='tv' AND resource='command' AND id=?",[i64::from(id)]).await?.next().await?.ok_or_else(missing)?.get::<String>(0)?;
    for group in groups::summaries(c, None).await.map_err(failure)? {
        if key(&group)? == hash {
            return Ok(Some(group));
        }
    }
    Ok(None)
}
