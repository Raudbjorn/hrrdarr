//! Read each profile, score and quality from one database snapshot.
use super::*;
use crate::{languages::language_choices, qualities, quality_profiles as profiles};
use libsql::Connection;
fn language(domain: MediaDomain, id: i32) -> Result<Value> {
    let (_, name) = language_choices(domain)
        .into_iter()
        .find(|(key, _)| *key == id)
        .ok_or_else(unavailable)?;
    Ok(json!({"id":id,"name":name,"nameLower":name.to_lowercase()}))
}
fn quality(catalog: &[qualities::Definition], id: i64) -> Result<&qualities::Quality> {
    catalog
        .iter()
        .find(|q| q.quality.id == id)
        .map(|d| &d.quality)
        .ok_or_else(unavailable)
}
// Quality and group cutoffs share an integer namespace inside each upstream
// profile. Keep group references local to the ordered profile representation.
const FIRST_GROUP: usize = 1000;
fn profile_leaf(
    leaf: profiles::Leaf,
    tv: bool,
    catalog: &[qualities::Definition],
) -> Result<Value> {
    let mut value =
        json!({"quality":quality(catalog,leaf.quality_id)?,"allowed":leaf.allowed,"items":[]});
    if tv {
        value["minSize"] = json!(leaf.min_size);
        value["maxSize"] = json!(leaf.max_size);
        value["preferredSize"] = json!(leaf.preferred_size);
    }
    Ok(value)
}

pub(in crate::v3) async fn read(
    State(app): State<Application>,
    path: Option<Path<String>>,
    raw: RawQuery,
) -> Result<(axum::http::HeaderMap, Json<Value>)> {
    let id = detail(path)?;
    Selectors::new(raw)?.finish()?;
    let c = app.db.connect().await?;
    let tx = c.transaction().await?;
    let (result, revision) = project_profiles_with_revision(&tx, &app, id, false).await?;
    tx.commit().await?;
    let mut headers = axum::http::HeaderMap::new();
    if let (Some(key), Some(rev)) = (id, revision) {
        headers.insert(
            axum::http::header::ETAG,
            catalog::entity_etag(&app, "qualityprofile", key, &rev)?,
        );
    }
    Ok((headers, result))
}
pub(in crate::v3) async fn project_profiles(
    tx: &Connection,
    app: &Application,
    id: Option<i32>,
    schema: bool,
) -> Result {
    Ok(project_profiles_with_revision(tx, app, id, schema).await?.0)
}
async fn project_profiles_with_revision(
    tx: &Connection,
    app: &Application,
    id: Option<i32>,
    schema: bool,
) -> Result<(Json<Value>, Option<String>)> {
    let catalog = qualities::fetch(tx, app.media(), false)
        .await
        .map_err(|_| unavailable())?;
    let mut formats = BTreeMap::new();
    let mut rows = tx
        .query(
            "SELECT id,name FROM custom_formats WHERE media_type=? ORDER BY id LIMIT 129",
            [app.media()],
        )
        .await?;
    while let Some(row) = rows.next().await? {
        formats.insert(row.get::<i64>(0)?, row.get::<String>(1)?);
    }
    drop(rows);
    let mut ids = vec![];
    if schema {
        ids.push(0);
    } else {
        let mut rows=tx.query("SELECT id FROM quality_profiles WHERE media_type=?1 AND (?2 IS NULL OR id=?2) ORDER BY id LIMIT 101",libsql::params![app.media(),id.map(i64::from)]).await?;

        while let Some(row) = rows.next().await? {
            ids.push(row.get::<i64>(0)?);
        }
        drop(rows);
        if ids.len() > 100 {
            return Err(unavailable());
        }
    }
    let mut output = Output::default();
    let mut revision = None;
    for key in ids {
        let p = if schema {
            profiles::draft(tx, app.media())
                .await
                .map_err(|_| unavailable())?
        } else {
            let fetched = profiles::fetch(tx, app.media(), key)
                .await
                .map_err(|_| unavailable())?;
            if id.is_some() {
                revision = Some(fetched.revision.clone());
            }
            profiles::as_input(fetched)
        };
        let mut items = vec![];
        for (position, item) in p.items.into_iter().enumerate() {
            let value = match item {
                profiles::Item::Quality(leaf) => profile_leaf(leaf, app.is_tv(), &catalog)?,
                profiles::Item::Group {
                    name,
                    allowed,
                    items,
                } => {
                    let children = items
                        .into_iter()
                        .map(|leaf| profile_leaf(leaf, app.is_tv(), &catalog))
                        .collect::<Result<Vec<_>>>()?;
                    json!({"id":FIRST_GROUP+position,"name":name,"allowed":allowed,"items":children})
                }
            };
            items.push(value);
        }
        let mut row = json!({"id":wire_id(key)?,"name":p.name,"items":items});
        if let Some(policy) = p.policy {
            row["upgradeAllowed"] = json!(policy.upgrade_allowed);
            row["cutoff"] = match policy.cutoff {
                profiles::Cutoff::Quality { quality_id } => json!(wire_id(quality_id)?),
                profiles::Cutoff::Group { position } => items
                    .get(position)
                    .and_then(|item| item.get("id"))
                    .ok_or_else(unavailable)?
                    .clone(),
            };
            row["minFormatScore"] = json!(policy.min_format_score);
            row["cutoffFormatScore"] = json!(policy.cutoff_format_score);
            row["minUpgradeFormatScore"] = json!(policy.min_upgrade_format_score);
            if let Some(lang) = policy.language_id {
                row["language"] = language(app.domain, lang)?;
            }
            let mut scores = vec![];
            for score in policy.format_items {
                let name = formats.get(&score.format_id).ok_or_else(unavailable)?;
                scores.push(
                    json!({"format":wire_id(score.format_id)?,"name":name,"score":score.score}),
                );
            }
            row["formatItems"] = Value::Array(scores);
        }
        output.push_bounded(row, 100)?;
    }
    Ok((output.finish(if schema { Some(0) } else { id })?, revision))
}
