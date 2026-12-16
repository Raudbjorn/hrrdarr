//! A selected series can have individual episode exceptions under either season
//! flag. Compare the actual assignments, not counts or clock-dependent statistics.
use super::*;
use ring::digest::{Context as Digest, SHA256};

pub(super) const MAX_SERIES: usize = 25;
const MAX_EPISODES: usize = 50_000;

fn stale() -> Error {
    Error(
        StatusCode::CONFLICT,
        "season_selection_changed",
        "Series or monitoring changed. Reload seasons and review the selection.",
    )
}

// Both reads and writes call this inside their existing transaction. The ordered
// JSON arrays delimit every field and distinguish absent external IDs from zero.
pub(super) async fn revisions(c: &Connection, series: &[i64]) -> Result<BTreeMap<i64, String>> {
    if series.is_empty() {
        return Ok(BTreeMap::new());
    }
    let marks = placeholders(series.len());
    let values = series
        .iter()
        .copied()
        .map(Value::Integer)
        .collect::<Vec<_>>();
    let mut rows=c.query(&format!(
        "SELECT id,json_array(id,tvdb_id,title,path,monitored) FROM series WHERE id IN ({marks})"
    ),values.clone()).await?;
    let mut states = BTreeMap::new();
    while let Some(row) = rows.next().await? {
        let mut hash = Digest::new(&SHA256);
        hash.update(row.get::<String>(1)?.as_bytes());
        states.insert(row.get::<i64>(0)?, hash);
    }
    drop(rows);
    for (sql, limit) in [
        (
            format!(
                "SELECT series_id,json_array(number,monitored) FROM seasons WHERE series_id IN ({marks}) ORDER BY series_id,number"
            ),
            MAX_SEASONS,
        ),
        (
            format!(
                "SELECT series_id,json_array(id,season,number,monitored) FROM episodes WHERE series_id IN ({marks}) ORDER BY series_id,id"
            ),
            MAX_EPISODES,
        ),
    ] {
        let mut rows = c
            .query(&format!("{sql} LIMIT {}", limit + 1), values.clone())
            .await?;
        let mut count = 0;
        while let Some(row) = rows.next().await? {
            count += 1;
            if count > limit {
                return Err(Error(
                    StatusCode::CONFLICT,
                    "pagination_required",
                    "Select fewer series to edit seasons together",
                ));
            }
            let state = states.get_mut(&row.get::<i64>(0)?).ok_or_else(stale)?;
            state.update(row.get::<String>(1)?.as_bytes());
        }
    }
    Ok(states
        .into_iter()
        .map(|(id, state)| {
            let revision = state
                .finish()
                .as_ref()
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect();
            (id, revision)
        })
        .collect())
}

pub(super) async fn verify(
    c: &Connection,
    domain: Domain,
    selected: &[i64],
    items: &[Update],
) -> Result<()> {
    if items
        .iter()
        .all(|item| item.expected_season_revision.is_missing())
    {
        return Ok(());
    }
    // Never let one missing revision silently turn part of a guarded save into
    // an unconditional write. Older clients can still send ordinary bulk edits.
    if domain!=Domain::Tv || items.len()>MAX_SERIES || items.iter().any(|item| {
        item.patch.seasons.as_ref().is_none_or(Vec::is_empty)
        || !matches!(&item.expected_season_revision,Change::Value(v) if v.len()==64 && v.bytes().all(|b|b.is_ascii_hexdigit()))
    }) {
        return Err(bad("Expected season changes and revisions for 1 to 25 series"));
    }
    let current = revisions(c, selected).await?;
    for item in items {
        if !matches!(&item.expected_season_revision,Change::Value(v) if current.get(&item.id)==Some(v))
        {
            return Err(stale());
        }
    }
    Ok(())
}
