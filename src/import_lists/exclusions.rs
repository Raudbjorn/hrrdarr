//! Import-list exclusions: items no list of the domain may add. TV exclusions are TVDB ids and movie
//! exclusions TMDb ids; the same number in the other domain is a different row.
use super::{
    error::{ApiError, Result},
    model::*,
    store::{domain_name, now, scalar},
};
use crate::{api::MediaDomain, db::Database};
use libsql::{Connection, TransactionBehavior, params};
use std::sync::Arc;

pub const MAX_PAGE: u16 = 500;

pub(crate) fn from_row(r: &libsql::Row) -> Result<Exclusion> {
    Ok(Exclusion {
        id: r.get(0)?,
        media_type: MediaDomain::parse(&r.get::<String>(1)?).map_err(|_| ApiError::not_found())?,
        external_id: r.get(2)?,
        title: r.get(3)?,
        year: r.get(4)?,
        created_at: r.get(5)?,
    })
}

pub async fn list(
    db: &Arc<Database>,
    media: Option<MediaDomain>,
    limit: u16,
    offset: u32,
) -> Result<ExclusionPage> {
    if !(1..=MAX_PAGE).contains(&limit) {
        return Err(ApiError::invalid("limit must be between 1 and 500"));
    }
    let c = db.connect().await?;
    let filter = media.map(|m| domain_name(m).to_owned());
    let total = match &filter {
        Some(m) => {
            scalar(
                &c,
                "SELECT count(*) FROM import_list_exclusions WHERE media_type=?",
                [m.clone()],
            )
            .await?
        }
        None => scalar(&c, "SELECT count(*) FROM import_list_exclusions", ()).await?,
    };
    let sql = "SELECT id,media_type,external_id,title,year,created_at FROM import_list_exclusions WHERE (?1 IS NULL OR media_type=?1) ORDER BY lower(title),id LIMIT ?2 OFFSET ?3";
    let mut rows = c
        .query(sql, params![filter, i64::from(limit), i64::from(offset)])
        .await?;
    let mut items = Vec::new();
    while let Some(r) = rows.next().await? {
        items.push(from_row(&r)?);
    }
    Ok(ExclusionPage {
        items,
        total,
        limit,
        offset,
    })
}

fn validate(input: &ExclusionInput) -> Result<()> {
    if !(1..=9_007_199_254_740_991).contains(&input.external_id) {
        return Err(ApiError::invalid(
            "external_id must be a positive safe integer",
        ));
    }
    let title = input.title.as_str();
    if title.is_empty()
        || title.len() > 1024
        || title != title.trim()
        || title.chars().any(char::is_control)
    {
        return Err(ApiError::invalid(
            "Title requires 1 to 1024 bytes without control characters or surrounding whitespace",
        ));
    }
    if input.year.is_some_and(|y| !(1..=9999).contains(&y)) {
        return Err(ApiError::invalid("Year must be 1 to 9999"));
    }
    Ok(())
}

/// Adds one exclusion. Idempotent: an existing row for the same domain and id is returned as is.
pub async fn add(db: &Arc<Database>, input: &ExclusionInput) -> Result<(Exclusion, bool)> {
    let c = db.connect().await?;
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await?;
    let result = add_in(&tx, input).await?;
    tx.commit().await?;
    Ok(result)
}

pub(crate) async fn add_in(tx: &Connection, input: &ExclusionInput) -> Result<(Exclusion, bool)> {
    validate(input)?;
    let media = domain_name(input.media_type);
    if let Some(existing) = find(tx, media, input.external_id).await? {
        return Ok((existing, false));
    }
    let count = scalar(tx, "SELECT count(*) FROM import_list_exclusions", ()).await?;
    if count >= 20_000 {
        return Err(ApiError::conflict(
            "import_list_exclusion_limit",
            "At most 20000 exclusions may be stored",
        ));
    }
    tx.execute(
        "INSERT INTO import_list_exclusions(media_type,external_id,title,year,created_at) VALUES(?,?,?,?,?)",
        params![media, input.external_id, input.title.clone(), input.year, now()],
    )
    .await?;
    let created = find(tx, media, input.external_id)
        .await?
        .ok_or_else(ApiError::not_found)?;
    Ok((created, true))
}
async fn find(c: &Connection, media: &str, external_id: i64) -> Result<Option<Exclusion>> {
    let mut rows = c
        .query(
            "SELECT id,media_type,external_id,title,year,created_at FROM import_list_exclusions WHERE media_type=? AND external_id=?",
            params![media, external_id],
        )
        .await?;
    Ok(match rows.next().await? {
        Some(r) => Some(from_row(&r)?),
        None => None,
    })
}

pub async fn get(db: &Arc<Database>, id: i64) -> Result<Exclusion> {
    let c = db.connect().await?;
    let mut rows = c
        .query(
            "SELECT id,media_type,external_id,title,year,created_at FROM import_list_exclusions WHERE id=?",
            [id],
        )
        .await?;
    match rows.next().await? {
        Some(r) => from_row(&r),
        None => Err(not_found()),
    }
}
fn not_found() -> ApiError {
    ApiError::new(
        axum::http::StatusCode::NOT_FOUND,
        "import_list_exclusion_not_found",
        "Exclusion does not exist",
    )
}

pub async fn delete(db: &Arc<Database>, id: i64) -> Result<()> {
    let c = db.connect().await?;
    if c.execute("DELETE FROM import_list_exclusions WHERE id=?", [id])
        .await?
        == 0
    {
        return Err(not_found());
    }
    Ok(())
}

/// Removes several exclusions atomically; any unknown id fails the whole request.
pub async fn delete_many(db: &Arc<Database>, ids: &[i64]) -> Result<usize> {
    delete_scoped(db, ids, None).await
}

pub(crate) async fn delete_scoped(
    db: &Arc<Database>,
    ids: &[i64],
    domain: Option<MediaDomain>,
) -> Result<usize> {
    if ids.is_empty() || ids.len() > MAX_EXCLUSIONS_PER_REQUEST {
        return Err(ApiError::invalid("Provide 1 to 500 exclusion IDs"));
    }
    let unique: std::collections::BTreeSet<i64> = ids.iter().copied().collect();
    if unique.len() != ids.len() || unique.iter().any(|id| *id < 1) {
        return Err(ApiError::invalid(
            "Exclusion IDs must be distinct and positive",
        ));
    }
    let c = db.connect().await?;
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await?;
    for id in &unique {
        if tx
            .execute(
                "DELETE FROM import_list_exclusions WHERE id=?1 AND (?2 IS NULL OR media_type=?2)",
                params![*id, domain.map(domain_name)],
            )
            .await?
            == 0
        {
            return Err(not_found());
        }
    }
    tx.commit().await?;
    Ok(unique.len())
}

/// Narrow clients cannot represent every native ID. Check both identity
/// assertions and generated IDs before committing a single or bulk operation.
pub(crate) async fn save_scoped(
    db: &Arc<Database>,
    domain: MediaDomain,
    id: Option<i64>,
    inputs: Vec<ExclusionInput>,
    max_id: i64,
) -> Result<Vec<Exclusion>> {
    if inputs.is_empty()
        || inputs.len() > MAX_EXCLUSIONS_PER_REQUEST
        || (id.is_some() && inputs.len() != 1)
    {
        return Err(ApiError::invalid("Invalid exclusion count"));
    }
    let mut seen = std::collections::BTreeSet::new();
    for input in &inputs {
        validate(input)?;
        if input.media_type != domain
            || input.external_id > max_id
            || !seen.insert(input.external_id)
        {
            return Err(ApiError::invalid("Invalid or duplicate exclusion identity"));
        }
    }
    let c = db.connect().await?;
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await?;
    let mut saved = Vec::new();
    for input in &inputs {
        let item = if let Some(id) = id {
            // A rename must never silently move a block to a different show or movie.
            if tx.execute("UPDATE import_list_exclusions SET title=?,year=CASE WHEN media_type='tv' THEN year ELSE ? END WHERE id=? AND media_type=? AND external_id=?",params![input.title.clone(),input.year,id,domain_name(domain),input.external_id]).await?!=1 {
                return Err(not_found());
            }
            find(&tx, domain_name(domain), input.external_id)
                .await?
                .ok_or_else(not_found)?
        } else {
            add_in(&tx, input).await?.0
        };
        if item.id > max_id
            || item.title != input.title
            || (domain == MediaDomain::Movies && item.year != input.year)
        {
            return Err(ApiError::conflict(
                "exclusion_conflict",
                "Exclusion conflicts with an existing entry or client limit",
            ));
        }
        saved.push(item);
    }
    tx.commit().await?;
    Ok(saved)
}
