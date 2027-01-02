use super::{Result, bad, conflict};
use crate::metadata::SeriesDetails;
use libsql::{Connection, params};

pub(super) const UNAVAILABLE: &str = "DVD order requires complete, unique DVD numbers from the metadata source. Refresh the series or use aired order.";

pub(super) fn dvd_advertised(json: Option<&str>) -> bool {
    json.and_then(|raw| serde_json::from_str::<Vec<serde_json::Value>>(raw).ok())
        .is_some_and(|types| {
            types
                .iter()
                .any(|entry| entry.get("type").and_then(|v| v.as_str()) == Some("dvd"))
        })
}

pub(super) async fn record(
    c: &Connection,
    id: i64,
    detail: &SeriesDetails,
    season_type: &str,
    dvd: bool,
) -> libsql::Result<()> {
    let mapping = detail
        .dvd_mapping
        .as_ref()
        .map(|map| serde_json::to_string(map).expect("integer episode coordinates"));
    let episode_order = if dvd || season_type == "dvd" {
        "dvd"
    } else {
        "aired"
    };
    c.execute(
        "UPDATE series SET episode_order=?1,season_type=?2,dvd_mapping=?3 WHERE id=?4 AND (episode_order<>?1 OR season_type<>?2 OR dvd_mapping IS NOT ?3)",
        params![episode_order, season_type, mapping, id],
    )
    .await?;
    Ok(())
}

/// Persists a SkyHook v2 `season_type` on `series` (e.g. `official`, `dvd`, `absolute`,
/// `alternate`, `regional`). When switching between `official` and `dvd` on a series that
/// still holds a legacy `dvd_mapping`, applies local renumbering immediately; otherwise
/// persists the selected `season_type` for the next catalog refresh and retires in-flight
/// refresh jobs captured under the old order.
pub(super) async fn select_season_type(c: &Connection, id: i64, season_type: &str) -> Result<()> {
    if !crate::metadata::valid_order(season_type) {
        return Err(bad("Invalid season type"));
    }
    let row = c
        .query(
            "SELECT season_type,episode_order,dvd_mapping FROM series WHERE id=?",
            [id],
        )
        .await?
        .next()
        .await?
        .ok_or_else(conflict)?;
    let current_season_type = row.get::<String>(0)?;
    let current_order = row.get::<String>(1)?;
    let has_mapping = row.get::<Option<String>>(2)?.is_some();
    drop(row);
    if current_season_type == season_type {
        return Ok(());
    }
    let target_order = if season_type == "dvd" { "dvd" } else { "aired" };
    if has_mapping && current_order != target_order {
        select(c, id, target_order).await?;
    }
    c.execute(
        "UPDATE series SET season_type=?1,episode_order=?2 WHERE id=?3",
        params![season_type, target_order, id],
    )
    .await?;
    crate::commands::metadata::invalidate_tv_season_type(c, id)
        .await
        .map_err(|_| conflict())?;
    if !has_mapping || !matches!(season_type, "official" | "dvd") {
        super::queue_refresh(c, super::Domain::Tv, id).await?;
    }
    Ok(())
}

// Called inside the library write transaction. Keep episode IDs, file links and monitoring
// attached to the provider identity, even when two episodes exchange coordinates.
pub(super) async fn select(c: &Connection, id: i64, order: &str) -> Result<()> {
    let row = c
        .query(
            "SELECT episode_order,dvd_mapping,season_types_json FROM series WHERE id=?",
            [id],
        )
        .await?
        .next()
        .await?
        .ok_or_else(conflict)?;
    if row.get::<String>(0)? == order {
        return Ok(());
    }
    let mapping_json = row.get::<Option<String>>(1)?;
    let season_types_json = row.get::<Option<String>>(2)?;
    drop(row);
    let Some(json) = mapping_json else {
        // SkyHook v2 series carry `season_types_json` without legacy `dvdSeason`/`dvdEpisodeNumber`
        // mappings: allow switching between `aired` (`official`) and `dvd` (when advertised) by
        // persisting `season_type` and retiring in-flight refreshes so the next refresh fetches the
        // chosen provider order.
        let target_season_type = if order == "dvd" { "dvd" } else { "official" };
        let supported = order == "aired" || dvd_advertised(season_types_json.as_deref());
        if !supported {
            return Err(bad(UNAVAILABLE));
        }
        c.execute(
            "UPDATE series SET episode_order=?,season_type=? WHERE id=?",
            params![order, target_season_type, id],
        )
        .await?;
        crate::commands::metadata::invalidate_tv_season_type(c, id)
            .await
            .map_err(|_| conflict())?;
        return super::queue_refresh(c, super::Domain::Tv, id).await;
    };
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
    let season_type = if order == "dvd" { "dvd" } else { "official" };
    c.execute(
        "UPDATE series SET episode_order=?,season_type=? WHERE id=?",
        params![order, season_type, id],
    )
    .await?;
    Ok(())
}
