//! Snapshot adapter for Sonarr/Radarr `QualityDefinitions` table.
use super::*;
use std::collections::BTreeSet;

const TABLE: &str = "QualityDefinitions";
const KNOWN_COLUMNS: &[&str] = &[
    "Id",
    "Quality",
    "Title",
    "MinSize",
    "MaxSize",
    "PreferredSize",
];

pub(super) struct QualityDefEntry {
    source_id: i64,
    quality_id: i64,
    title: String,
    min_size: Option<f64>,
    max_size: Option<f64>,
    preferred_size: Option<f64>,
}

fn opt_real(row: &Record, col: &str) -> Result<Option<f64>> {
    match row.get(col) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Real(v)) if v.is_finite() => Ok(Some(*v)),
        Some(Value::Integer(n)) => Ok(Some(*n as f64)),
        _ => Err(ImportError("invalid source quality definition size")),
    }
}

pub(super) fn read(
    source: &Source,
    app: Application,
    unsupported: &mut Vec<Unsupported>,
) -> Result<Vec<QualityDefEntry>> {
    let Some(tbl) = source.tables.get(TABLE) else {
        return Ok(Vec::new());
    };
    if tbl.rows.len() > 128 {
        return Err(ImportError("snapshot exceeds quality definitions limit"));
    }
    for req in ["Id", "Quality", "Title"] {
        if !tbl.columns.iter().any(|c| c == req) {
            return Err(ImportError(
                "source QualityDefinitions schema does not match supported layout",
            ));
        }
    }
    unsupported.retain(|u| u.table != TABLE);
    let extra: Vec<String> = tbl
        .columns
        .iter()
        .filter(|c| !KNOWN_COLUMNS.contains(&c.as_str()))
        .cloned()
        .collect();
    if !extra.is_empty() {
        unsupported.push(Unsupported {
            table: TABLE.into(),
            rows: tbl.rows.len(),
            columns: extra,
        });
    }
    let tv = matches!(app, Application::Sonarr);
    let limit = if tv { 1000.0 } else { 2000.0 };
    let mut seen_ids = BTreeSet::new();
    let mut seen_qualities = BTreeSet::new();
    let mut entries = Vec::new();
    for row in &tbl.rows {
        let source_id = positive(row, "Id")?;
        let quality_id = integer(row, "Quality")?;
        if !seen_ids.insert(source_id) || !seen_qualities.insert(quality_id) {
            return Err(ImportError("duplicate source quality definition identity"));
        }
        let known = if tv {
            matches!(quality_id, 0..=10 | 12..=22)
        } else {
            matches!(quality_id, 0..=10 | 12 | 14..=31)
        };
        let title = match text(row, "Title") {
            Ok(t) => t.trim().to_owned(),
            Err(_) => {
                profiles::issue(unsupported, TABLE, "Title.unsupported");
                continue;
            }
        };
        let min_size = opt_real(row, "MinSize")?;
        let max_size = opt_real(row, "MaxSize")?;
        let preferred_size = opt_real(row, "PreferredSize")?;
        if !known
            || crate::qualities::validate_title(&title).is_err()
            || crate::qualities::validate_sizes(min_size, max_size, preferred_size, limit).is_err()
        {
            profiles::issue(unsupported, TABLE, "QualityDefinition.unsupported");
            continue;
        }
        entries.push(QualityDefEntry {
            source_id,
            quality_id,
            title,
            min_size,
            max_size,
            preferred_size,
        });
    }
    Ok(entries)
}

fn opt_f64_eq(a: Option<f64>, b: Option<f64>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(x), Some(y)) => (x - y).abs() <= 1e-6,
        _ => false,
    }
}

pub(super) async fn write(
    conn: &Connection,
    entries: &[QualityDefEntry],
    report: &mut Report,
) -> Result<()> {
    if entries.is_empty() {
        return Ok(());
    }
    let app = report.application.name();
    let media = if matches!(report.application, Application::Sonarr) {
        "tv"
    } else {
        "movies"
    };
    for entry in entries {
        let Some(row) = conn
            .query(
                "SELECT name,default_min,default_max,default_preferred,title,min_size,max_size,preferred_size
                 FROM quality_definitions WHERE media_type=?1 AND quality_id=?2",
                params![media, entry.quality_id],
            )
            .await?
            .next()
            .await?
        else {
            report.conflicts += 1;
            continue;
        };
        let default_name: String = row.get(0)?;
        let default_min: Option<f64> = row.get(1)?;
        let default_max: Option<f64> = row.get(2)?;
        let default_pref: Option<f64> = row.get(3)?;
        let cur_title: String = row.get(4)?;
        let cur_min: Option<f64> = row.get(5)?;
        let cur_max: Option<f64> = row.get(6)?;
        let cur_pref: Option<f64> = row.get(7)?;
        drop(row);

        let same_as_incoming = cur_title == entry.title
            && opt_f64_eq(cur_min, entry.min_size)
            && opt_f64_eq(cur_max, entry.max_size)
            && opt_f64_eq(cur_pref, entry.preferred_size);
        let at_factory_defaults = cur_title == default_name
            && opt_f64_eq(cur_min, default_min)
            && opt_f64_eq(cur_max, default_max)
            && opt_f64_eq(cur_pref, default_pref);
        let prior_mapped = conn
            .query(
                "SELECT destination_id FROM snapshot_mappings
                 WHERE application=?1 AND fingerprint=?2 AND destination_table='quality_definitions' AND source_id=?3",
                params![app, report.fingerprint.clone(), entry.source_id],
            )
            .await?
            .next()
            .await?
            .is_some();

        if same_as_incoming {
            report.duplicates += 1;
        } else if !prior_mapped && at_factory_defaults {
            conn.execute(
                "UPDATE quality_definitions SET title=?1,min_size=?2,max_size=?3,preferred_size=?4
                 WHERE media_type=?5 AND quality_id=?6",
                params![
                    entry.title.clone(),
                    entry.min_size,
                    entry.max_size,
                    entry.preferred_size,
                    media,
                    entry.quality_id
                ],
            )
            .await?;
            if media == "tv"
                && [entry.min_size, entry.max_size, entry.preferred_size]
                    .iter()
                    .any(Option::is_some)
            {
                conn.execute(
                    "UPDATE quality_profile_items SET min_size=?1,max_size=?2,preferred_size=?3
                     WHERE media_type='tv' AND quality_id=?4",
                    params![
                        entry.min_size,
                        entry.max_size,
                        entry.preferred_size,
                        entry.quality_id
                    ],
                )
                .await?;
            }
            report.mapped += 1;
        } else {
            report.conflicts += 1;
            continue;
        }
        conn.execute(
            "INSERT INTO snapshot_mappings(application,fingerprint,destination_table,source_id,destination_id)
             VALUES(?1,?2,'quality_definitions',?3,?4) ON CONFLICT DO NOTHING",
            params![app, report.fingerprint.clone(), entry.source_id, entry.quality_id],
        )
        .await?;
    }
    Ok(())
}
