//! Calendar and Wanted share the library projections and select only the
//! native identities on their current page.
use super::*;

fn records(Json(value): Json<Value>) -> Result<Vec<Value>> {
    match value {
        Value::Array(rows) if rows.len() <= MAX_SELECTORS => Ok(rows),
        _ => Err(unavailable()),
    }
}

/// Library members of the mounted application by native ID.
pub(in crate::v3) async fn members(app: &Application, ids: Vec<i64>) -> Result<Vec<Value>> {
    records(membership_output(app, select("r.id", ids), None).await?)
}

pub(in crate::v3) async fn selected_episodes(
    app: &Application,
    ids: Vec<i64>,
    includes: episodes::Includes,
) -> Result<Vec<Value>> {
    records(episode_records(app, select("e.id", ids), includes, None).await?)
}
