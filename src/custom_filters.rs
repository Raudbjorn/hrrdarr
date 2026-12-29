//! Shared saved criteria for a single application and list. The library
//! recognizes a strict subset. A filter cannot grant access to a view.
use crate::{
    api::MediaDomain,
    db::Database,
    qualities::{Error, Result, invalid},
};
use axum::http::StatusCode;
use libsql::params;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

const MAX_CRITERIA_BYTES: usize = 16 * 1024;
const MAX_CRITERIA: usize = 64;
const MAX_LABEL_BYTES: usize = 256;
const MAX_VIEW_BYTES: usize = 64;
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Filter {
    pub id: Option<i32>,
    #[serde(rename = "type")]
    pub view: String,
    pub label: String,
    pub filters: Vec<Map<String, Value>>,
}
fn media(d: MediaDomain) -> &'static str {
    match d {
        MediaDomain::Tv => "tv",
        MediaDomain::Movies => "movies",
    }
}
fn missing() -> Error {
    Error(StatusCode::NOT_FOUND, "missing_filter", "Filter not found")
}
fn conflict() -> Error {
    Error(
        StatusCode::CONFLICT,
        "filter_conflict",
        "Duplicate filter or filter limit reached",
    )
}
fn corrupt() -> Error {
    Error(
        StatusCode::INTERNAL_SERVER_ERROR,
        "filter_storage_error",
        "Invalid stored filter",
    )
}
fn clean(raw: &str, max: usize) -> Result<String> {
    let v = raw.trim();
    if v.is_empty() || v.len() > max || v.chars().any(char::is_control) {
        return Err(invalid("Invalid filter label or type"));
    }
    Ok(v.to_owned())
}
pub(crate) async fn read(
    db: &Database,
    domain: MediaDomain,
    id: Option<i32>,
) -> Result<Vec<Filter>> {
    let c = db.connect().await?;
    read_on(&c, domain, id).await
}
pub(crate) async fn read_on(
    c: &libsql::Connection,
    domain: MediaDomain,
    id: Option<i32>,
) -> Result<Vec<Filter>> {
    let mut rows = c
        .query(
            "SELECT id, view_type, label, criteria FROM custom_filters
         WHERE media_type=?1 AND (?2 IS NULL OR id=?2) ORDER BY view_type, label, id",
            params![media(domain), id.map(i64::from)],
        )
        .await?;
    let mut filters = Vec::new();
    while let Some(row) = rows.next().await? {
        filters.push(Filter {
            id: Some(i32::try_from(row.get::<i64>(0)?).map_err(|_| corrupt())?),
            view: row.get(1)?,
            label: row.get(2)?,
            filters: serde_json::from_str(&row.get::<String>(3)?).map_err(|_| corrupt())?,
        });
    }
    Ok(filters)
}
pub(crate) async fn save(
    db: &Database,
    domain: MediaDomain,
    id: Option<i32>,
    value: Filter,
) -> Result<Filter> {
    save_on(&*db.connect().await?, domain, id, value).await
}
pub(crate) async fn save_on(
    c: &libsql::Connection,
    domain: MediaDomain,
    id: Option<i32>,
    mut value: Filter,
) -> Result<Filter> {
    value.view = clean(&value.view, MAX_VIEW_BYTES)?;
    value.label = clean(&value.label, MAX_LABEL_BYTES)?;
    if !(1..=MAX_CRITERIA).contains(&value.filters.len()) || value.filters.iter().any(Map::is_empty)
    {
        return Err(invalid("Invalid filter criteria"));
    }
    let criteria =
        serde_json::to_string(&value.filters).map_err(|_| invalid("Invalid criteria"))?;
    if criteria.len() > MAX_CRITERIA_BYTES {
        return Err(invalid("Filter criteria too large"));
    }
    let media = media(domain);
    if let Some(id) = id {
        let changed = c.execute(
            "UPDATE custom_filters SET view_type=?1,label=?2,criteria=?3 WHERE media_type=?4 AND id=?5
             AND NOT EXISTS (SELECT 1 FROM custom_filters
                             WHERE media_type=?4 AND view_type=?1 AND label=?2 AND id<>?5)",
            params![value.view.clone(), value.label.clone(), criteria, media, i64::from(id)],
        ).await?;
        if changed == 0 {
            return Err(if read_on(c, domain, Some(id)).await?.is_empty() {
                missing()
            } else {
                conflict()
            });
        }
        value.id = Some(id);
    } else {
        let changed = c
            .execute(
                "INSERT INTO custom_filters (view_type,label,criteria,media_type)
                 SELECT ?1,?2,?3,?4 WHERE (SELECT count(*) FROM custom_filters WHERE media_type=?4)<256
                 ON CONFLICT(media_type,view_type,label) DO NOTHING",
                params![value.view.clone(), value.label.clone(), criteria, media],
            )
            .await?;
        if changed == 0 {
            return Err(conflict());
        }
        value.id = Some(i32::try_from(c.last_insert_rowid()).map_err(|_| corrupt())?);
    }
    Ok(value)
}
pub(crate) async fn remove(db: &Database, domain: MediaDomain, id: i32) -> Result<()> {
    remove_on(&*db.connect().await?, domain, id).await
}
pub(crate) async fn remove_on(c: &libsql::Connection, domain: MediaDomain, id: i32) -> Result<()> {
    if c.execute(
        "DELETE FROM custom_filters WHERE media_type=? AND id=?",
        params![media(domain), i64::from(id)],
    )
    .await?
        == 0
    {
        return Err(missing());
    }
    Ok(())
}
