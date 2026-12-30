use super::{Result, bad, conflict};
use crate::metadata::SeriesDetails;
use libsql::{Connection, params};

pub(super) const UNAVAILABLE: &str = "DVD order requires complete, unique DVD numbers from the metadata source. Refresh the series or use aired order.";

pub(super) async fn record(
    c: &Connection,
    id: i64,
    detail: &SeriesDetails,
    dvd: bool,
) -> libsql::Result<()> {
    let mapping = detail
        .dvd_mapping
        .as_ref()
        .map(|map| serde_json::to_string(map).expect("integer episode coordinates"));
    c.execute("UPDATE series SET episode_order=?1,dvd_mapping=?2 WHERE id=?3 AND (episode_order<>?1 OR dvd_mapping IS NOT ?2)", params![if dvd { "dvd" } else { "aired" }, mapping, id]).await?;
    Ok(())
}

// Called inside the library write transaction. Keep episode IDs, file links and monitoring
// attached to the provider identity, even when two episodes exchange coordinates.
pub(super) async fn select(c: &Connection, id: i64, order: &str) -> Result<()> {
    let row = c
        .query(
            "SELECT episode_order,dvd_mapping FROM series WHERE id=?",
            [id],
        )
        .await?
        .next()
        .await?
        .ok_or_else(conflict)?;
    if row.get::<String>(0)? == order {
        return Ok(());
    }
    let json = row
        .get::<Option<String>>(1)?
        .ok_or_else(|| bad(UNAVAILABLE))?;
    let crate::metadata::DvdMapping {
        coordinates: mut map,
        extra_seasons,
    } = serde_json::from_str(&json).map_err(|_| conflict())?;
    let mut rows = c
        .query(
            "SELECT id,tvdb_id,season,number FROM episodes WHERE series_id=?",
            [id],
        )
        .await?;
    let mut updates = Vec::with_capacity(map.len());
    while let Some(row) = rows.next().await? {
        let external = row.get::<Option<i64>>(1)?.ok_or_else(conflict)?;
        let [a, b, d, e] = map.remove(&external).ok_or_else(conflict)?;
        let (old, new) = if order == "dvd" {
            ((a, b), (d, e))
        } else {
            ((d, e), (a, b))
        };
        if old != (row.get(2)?, row.get(3)?) {
            return Err(conflict());
        }
        updates.push((row.get::<i64>(0)?, new));
    }
    drop(rows);
    if !map.is_empty() || updates.is_empty() {
        return Err(conflict());
    }
    if order == "dvd" {
        for season in &extra_seasons {
            c.execute("INSERT INTO seasons(series_id,number,monitored) VALUES(?1,?2,?2>0 AND EXISTS(SELECT 1 FROM library_settings WHERE series_id=?1 AND monitor_new_items='all'))", params![id,*season]).await?;
        }
    }
    // Provider numbers are bounded by i32::MAX; park them outside that range until all slots are free.
    c.execute(
        "UPDATE episodes SET number=number+2147483648 WHERE series_id=?",
        [id],
    )
    .await?;
    for (episode, (season, number)) in updates {
        if c.execute(
            "UPDATE episodes SET season=?,number=? WHERE id=?",
            params![season, number, episode],
        )
        .await?
            != 1
        {
            return Err(conflict());
        }
    }
    if order == "aired" {
        for season in extra_seasons {
            c.execute(
                "DELETE FROM seasons WHERE series_id=? AND number=?",
                params![id, season],
            )
            .await?;
        }
    }
    c.execute(
        "UPDATE series SET episode_order=? WHERE id=?",
        params![order, id],
    )
    .await?;
    Ok(())
}
