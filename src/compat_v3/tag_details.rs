//! Read all owners from one bounded snapshot. A client can use detail lists
//! for delete decisions, so an oversized graph must fail without truncation.
use super::*;
use axum::extract::{Path, State};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

const MAX_REFERENCES: usize = 50_000;
const REFERENCES: &str = "
 WITH owners(tag_id,field,owner) AS (
 SELECT tag_id,'seriesIds',series_id FROM series_tags WHERE media_type=?1 AND (?2 IS NULL OR tag_id=?2)
 UNION ALL SELECT tag_id,'movieIds',movie_id FROM movie_tags WHERE media_type=?1 AND (?2 IS NULL OR tag_id=?2)
 UNION ALL SELECT tag_id,'delayProfileIds',profile_id FROM delay_profile_tags WHERE media_type=?1 AND (?2 IS NULL OR tag_id=?2)
 UNION ALL SELECT tag_id,CASE WHEN kind='exclude' THEN 'excludedReleaseProfileIds' WHEN media_type='tv' THEN 'restrictionIds' ELSE 'releaseProfileIds' END,profile_id FROM release_profile_tags WHERE media_type=?1 AND (?2 IS NULL OR tag_id=?2)
 UNION ALL SELECT tag_id,'autoTagIds',rule_id FROM (SELECT tag_id,rule_id,media_type FROM autotagging_rule_tags UNION SELECT tag_id,rule_id,media_type FROM autotagging_tested_tags) WHERE media_type=?1 AND (?2 IS NULL OR tag_id=?2)
 UNION ALL SELECT tag_id,'downloadClientIds',provider_id FROM download_client_tags WHERE media_type=?1 AND (?2 IS NULL OR tag_id=?2)
 UNION ALL SELECT t.tag_id,CASE k.kind WHEN 'indexer' THEN 'indexerIds' ELSE 'downloadClientIds' END,t.provider_id
 FROM provider_scope_tags t JOIN providers p ON p.id=t.provider_id JOIN provider_implementations k ON k.implementation=p.implementation
 WHERE t.media_type=?1 AND (?2 IS NULL OR t.tag_id=?2)
 UNION ALL SELECT tag_id,'importListIds',list_id FROM import_list_tags WHERE media_type=?1 AND (?2 IS NULL OR tag_id=?2)
 UNION ALL SELECT tag_id,'notificationIds',notification_id FROM notification_tags WHERE media_type=?1 AND (?2 IS NULL OR tag_id=?2)
 LIMIT ?3)
 SELECT o.*,l.implementation FROM owners o LEFT JOIN import_lists l
 ON o.field='importListIds' AND l.id=o.owner AND l.media_type=?1";

fn invalid_state() -> Failure {
    Failure::new(StatusCode::SERVICE_UNAVAILABLE)
}
fn append(record: &mut Value, key: &str, id: i32) -> Result<()> {
    record
        .get_mut(key)
        .and_then(Value::as_array_mut)
        .ok_or_else(invalid_state)?
        .push(json!(id));
    Ok(())
}
fn item(tag: crate::tags::Tag, tv: bool) -> Result<Value> {
    let mut result = json!({"id":wire_id(tag.id)?,"label":tag.label,"autoTagIds":[],"delayProfileIds":[],
        "importListIds":[],"notificationIds":[],"indexerIds":[],"downloadClientIds":[]});
    if tv {
        result["seriesIds"] = json!([]);
        result["restrictionIds"] = json!([]);
        result["excludedReleaseProfileIds"] = json!([]);
    } else {
        result["movieIds"] = json!([]);
        result["releaseProfileIds"] = json!([]);
    }
    Ok(result)
}
pub(super) async fn read(State(app): State<Application>, path: Option<Path<String>>) -> Result {
    let id = path
        .map(|Path(raw)| parse_id(&raw).map(i64::from))
        .transpose()?;
    let c = app.db.connect().await?;
    let tx = c
        .transaction_with_behavior(libsql::TransactionBehavior::ReadOnly)
        .await?;
    let mut outputs = BTreeMap::new();
    for tag in crate::tags::catalog(&tx, app.domain)
        .await
        .map_err(Failure::native)?
    {
        if id.is_none_or(|v| v == tag.id) {
            outputs.insert(tag.id, item(tag, app.is_tv())?);
        }
    }
    if id.is_some() && outputs.is_empty() {
        return Err(missing());
    }
    let mut rows = tx
        .query(
            REFERENCES,
            libsql::params![app.media(), id, MAX_REFERENCES as i64 + 1],
        )
        .await?;
    let mut edges = BTreeSet::new();
    let mut keys = BTreeSet::new();
    let mut count = 0;
    while let Some(row) = rows.next().await? {
        count += 1;
        if count > MAX_REFERENCES {
            return Err(Failure::new(StatusCode::PAYLOAD_TOO_LARGE));
        }
        let owner = row.get::<i64>(0)?;
        let field: String = row.get(1)?;
        if field == "importListIds" && !providers::mounted_list(app.is_tv(), &row.get::<String>(3)?)
        {
            continue;
        }
        match field.as_str() {
            "indexerIds" | "downloadClientIds" | "notificationIds" | "importListIds" => {
                let native = row
                    .get::<String>(2)?
                    .parse::<Uuid>()
                    .map_err(|_| invalid_state())?;
                let key = match field.as_str() {
                    "notificationIds" => ids::digest(&("notification", native))?,
                    // Match the importlist registry so a returned ID resolves on that mount.
                    "importListIds" => ids::digest(&("importlist", native))?,
                    _ => ids::digest(&native)?,
                };
                keys.insert(key.clone());
                edges.insert((owner, field, key));
            }
            _ => append(
                outputs.get_mut(&owner).ok_or_else(invalid_state)?,
                &field,
                wire_id(row.get(2)?)?,
            )?,
        }
    }
    drop(rows);
    tx.rollback().await?;
    // Download tags can be referenced by both selection and provider settings.
    let keys = keys.into_iter().collect::<Vec<_>>();
    if keys.len() > 1000 {
        return Err(Failure::new(StatusCode::PAYLOAD_TOO_LARGE));
    }
    let assigned = ids::resolve(&app, ids::Resource::Provider, &keys).await?;
    let mapped = keys.into_iter().zip(assigned).collect::<BTreeMap<_, _>>();
    for (owner, field, key) in edges {
        append(
            outputs.get_mut(&owner).ok_or_else(invalid_state)?,
            &field,
            *mapped.get(&key).ok_or_else(invalid_state)?,
        )?;
    }
    for output in outputs.values_mut() {
        for field in output
            .as_object_mut()
            .ok_or_else(invalid_state)?
            .values_mut()
        {
            if let Some(ids) = field.as_array_mut() {
                ids.sort_unstable_by_key(Value::as_i64)
            }
        }
    }
    if let Some(id) = id {
        return Ok(Json(outputs.remove(&id).ok_or_else(missing)?));
    }
    Ok(Json(Value::Array(outputs.into_values().collect())))
}
