//! Snapshot adapters for Sonarr `ImportListExclusions`, `Metadata` consumers, and `CustomFilters`.
use super::*;
use crate::metadata_consumers::{Consumer, ConsumerOptions, Opt};
use serde_json::{Map, Value as Json};
use std::collections::BTreeSet;

const EXCLUSIONS: &str = "ImportListExclusions";
const METADATA: &str = "Metadata";
const FILTERS: &str = "CustomFilters";

pub(super) struct TvExclusion {
    source_id: i64,
    tvdb_id: i64,
    title: String,
    year: Option<i64>,
}

pub(super) struct ConsumerPlan {
    source_id: i64,
    implementation: &'static str,
    enabled: bool,
    episode_mappings: bool,
    options: ConsumerOptions,
}

pub(super) struct FilterPlan {
    source_id: i64,
    view_type: String,
    label: String,
    criteria_json: String,
}

#[derive(Default)]
pub(super) struct ExclusionsAndFilters {
    tv_exclusions: Vec<TvExclusion>,
    consumers: Vec<ConsumerPlan>,
    filters: Vec<FilterPlan>,
}

fn consume_columns(u: &mut Vec<Unsupported>, table: &str, known: &[&str]) {
    for entry in u.iter_mut().filter(|e| e.table == table) {
        entry.columns.retain(|c| !known.contains(&c.as_str()));
    }
    u.retain(|e| !e.columns.is_empty());
}

fn read_tv_exclusions(
    source: &Source,
    app: Application,
    unsupported: &mut Vec<Unsupported>,
) -> Result<Vec<TvExclusion>> {
    if !matches!(app, Application::Sonarr) {
        return Ok(Vec::new());
    }
    let Some(tbl) = source.tables.get(EXCLUSIONS) else {
        return Ok(Vec::new());
    };
    if tbl.rows.len() > 10_000 {
        return Err(ImportError("snapshot exceeds import list exclusions limit"));
    }
    for req in ["Id", "TvdbId", "Title"] {
        if !tbl.columns.iter().any(|c| c == req) {
            return Err(ImportError(
                "source ImportListExclusions schema does not match supported layout",
            ));
        }
    }
    consume_columns(unsupported, EXCLUSIONS, &["Id", "TvdbId", "Title", "Year"]);
    let mut seen_ids = BTreeSet::new();
    let mut seen_tvdb = BTreeSet::new();
    let mut out = Vec::new();
    for row in &tbl.rows {
        let source_id = positive(row, "Id")?;
        let tvdb_id = positive(row, "TvdbId")?;
        if tvdb_id > 9_007_199_254_740_991 || !seen_ids.insert(source_id) {
            return Err(ImportError("invalid or duplicate source exclusion id"));
        }
        if !seen_tvdb.insert(tvdb_id) {
            return Err(ImportError("duplicate source exclusion tvdb_id"));
        }
        let title = text(row, "Title")?.trim().to_owned();
        if title.is_empty() || title.len() > 1024 || title.chars().any(char::is_control) {
            profiles::issue(unsupported, EXCLUSIONS, "Title.unsupported");
            continue;
        }
        let year = match row.get("Year") {
            None | Some(Value::Null) | Some(Value::Integer(0)) => None,
            Some(Value::Integer(y)) if (1..=9999).contains(y) => Some(*y),
            _ => {
                profiles::issue(unsupported, EXCLUSIONS, "Year.unsupported");
                None
            }
        };
        out.push(TvExclusion {
            source_id,
            tvdb_id,
            title,
            year,
        });
    }
    Ok(out)
}

fn map_consumer_implementation(tv: bool, raw: &str) -> Option<&'static str> {
    match (tv, raw) {
        (_, "XbmcMetadata" | "KodiMetadata") => Some("kodi"),
        (true, "PlexMetadata") => Some("plex"),
        (false, "MediaBrowserMetadata" | "EmbyMetadata") => Some("mediabrowser"),
        (_, "WdtvMetadata") => Some("wdtv"),
        (_, "RoksboxMetadata") => Some("roksbox"),
        _ => None,
    }
}

fn map_consumer_country(raw: &Json) -> Option<&'static str> {
    let candidates = [
        "global", "au", "br", "ca", "fr", "de", "gb", "in", "ie", "it", "nz", "ro", "es", "us",
    ];
    match raw {
        Json::String(s) => {
            let lower = s.trim().to_ascii_lowercase();
            candidates.into_iter().find(|c| *c == lower)
        }
        Json::Number(n) => {
            // Radarr CertificationCountry enum ordinals (0=US, 1=GB, 2=FR, 3=DE, 4=AU, 5=BR, 6=CA, 7=IT, 8=IE, 9=NZ, 10=ES, 11=RO, 12=IN).
            match n.as_i64()? {
                0 => Some("us"),
                1 => Some("gb"),
                2 => Some("fr"),
                3 => Some("de"),
                4 => Some("au"),
                5 => Some("br"),
                6 => Some("ca"),
                7 => Some("it"),
                8 => Some("ie"),
                9 => Some("nz"),
                10 => Some("es"),
                11 => Some("ro"),
                12 => Some("in"),
                _ => None,
            }
        }
        _ => None,
    }
}

fn parse_consumer_settings(
    consumer: Consumer,
    raw: &str,
    unsupported: &mut Vec<Unsupported>,
) -> Result<(bool, ConsumerOptions)> {
    let parsed: Json =
        serde_json::from_str(raw).map_err(|_| ImportError("invalid source Metadata settings"))?;
    let Some(obj) = parsed.as_object() else {
        return Err(ImportError("invalid source Metadata settings object"));
    };
    let mut episode_mappings = false;
    let mut options = ConsumerOptions::default();
    for (key, value) in obj {
        let lower = key.to_ascii_lowercase();
        let set_bool = |options: &mut ConsumerOptions, opt: Opt, v: &Json| -> bool {
            if consumer.offered().iter().any(|(o, _)| *o == opt)
                && let Some(b) = v.as_bool()
            {
                *options.slot(opt) = Some(b);
                true
            } else {
                false
            }
        };
        let handled = match lower.as_str() {
            "plexmatchfile" => set_bool(&mut options, Opt::PlexMatchFile, value),
            "episodemappings" => {
                if matches!(consumer, Consumer::Plex)
                    && let Some(b) = value.as_bool()
                {
                    episode_mappings = b;
                    true
                } else {
                    false
                }
            }
            "seriesmetadata" => set_bool(&mut options, Opt::SeriesMetadata, value),
            "seriesmetadataepisodeguide" | "seriesepisodeguide" => {
                set_bool(&mut options, Opt::SeriesEpisodeGuide, value)
            }
            "seriesmetadataurl" | "seriesurl" => set_bool(&mut options, Opt::SeriesUrl, value),
            "episodemetadata" => set_bool(&mut options, Opt::EpisodeMetadata, value),
            "seriesimages" => set_bool(&mut options, Opt::SeriesImages, value),
            "seasonimages" => set_bool(&mut options, Opt::SeasonImages, value),
            "episodeimages" => set_bool(&mut options, Opt::EpisodeImages, value),
            "episodeimagethumb" => set_bool(&mut options, Opt::EpisodeImageThumb, value),
            "moviemetadata" => set_bool(&mut options, Opt::MovieMetadata, value),
            "usemovienfo" | "movienfo" => set_bool(&mut options, Opt::MovieNfo, value),
            "moviemetadataurl" | "movieurl" => set_bool(&mut options, Opt::MovieUrl, value),
            "addcollectionname" | "collectionname" => {
                set_bool(&mut options, Opt::CollectionName, value)
            }
            "movieimages" => set_bool(&mut options, Opt::MovieImages, value),
            "moviemetadatalanguage" => {
                if matches!(consumer, Consumer::KodiMovie)
                    && let Some(id) = value.as_i64().and_then(|n| i32::try_from(n).ok())
                    && ConsumerOptions::valid_language(id)
                {
                    options.movie_metadata_language = Some(id);
                    true
                } else {
                    false
                }
            }
            "certificationcountry" => {
                if matches!(
                    consumer,
                    Consumer::KodiMovie | Consumer::WdtvMovie | Consumer::RoksboxMovie
                ) && let Some(code) = map_consumer_country(value)
                {
                    options.certification_country = Some(code);
                    true
                } else {
                    false
                }
            }
            _ => false,
        };
        if !handled {
            if key.len() <= 64 && key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
                profiles::issue(unsupported, METADATA, &format!("Settings.{key}"));
            } else {
                profiles::issue(unsupported, METADATA, "Settings.unsupported");
            }
        }
    }
    Ok((episode_mappings, consumer.resolve(options)))
}

fn read_metadata_consumers(
    source: &Source,
    app: Application,
    unsupported: &mut Vec<Unsupported>,
) -> Result<Vec<ConsumerPlan>> {
    let Some(tbl) = source.tables.get(METADATA) else {
        return Ok(Vec::new());
    };
    if tbl.rows.len() > 64 {
        return Err(ImportError("snapshot exceeds metadata consumers limit"));
    }
    for req in ["Id", "Enable", "Implementation", "Settings"] {
        if !tbl.columns.iter().any(|c| c == req) {
            return Err(ImportError(
                "source Metadata schema does not match supported layout",
            ));
        }
    }
    consume_columns(
        unsupported,
        METADATA,
        &[
            "Id",
            "Enable",
            "Name",
            "Implementation",
            "Settings",
            "ConfigContract",
        ],
    );
    let tv = matches!(app, Application::Sonarr);
    let mut seen_ids = BTreeSet::new();
    let mut seen_impls = BTreeSet::new();
    let mut out = Vec::new();
    for row in &tbl.rows {
        let source_id = positive(row, "Id")?;
        if !seen_ids.insert(source_id) {
            return Err(ImportError("duplicate source metadata consumer id"));
        }
        let enabled = boolean(row, "Enable")? == 1;
        let raw_impl = text(row, "Implementation")?;
        let Some(implementation) = map_consumer_implementation(tv, raw_impl) else {
            profiles::issue(unsupported, METADATA, "Implementation.unsupported");
            continue;
        };
        let Some(consumer) = Consumer::for_key(tv, implementation) else {
            profiles::issue(unsupported, METADATA, "Implementation.unsupported");
            continue;
        };
        if !seen_impls.insert(implementation) {
            return Err(ImportError(
                "duplicate source metadata consumer implementation",
            ));
        }
        let settings_raw = match row.get("Settings") {
            Some(Value::Null) | None => "{}",
            Some(Value::Text(s)) if s.trim().is_empty() => "{}",
            Some(Value::Text(s)) => s.as_str(),
            _ => return Err(ImportError("invalid source Metadata settings type")),
        };
        let (episode_mappings, options) =
            parse_consumer_settings(consumer, settings_raw, unsupported)?;
        out.push(ConsumerPlan {
            source_id,
            implementation,
            enabled,
            episode_mappings,
            options,
        });
    }
    Ok(out)
}

fn read_custom_filters(
    source: &Source,
    unsupported: &mut Vec<Unsupported>,
) -> Result<Vec<FilterPlan>> {
    let Some(tbl) = source.tables.get(FILTERS) else {
        return Ok(Vec::new());
    };
    if tbl.rows.len() > 256 {
        return Err(ImportError("snapshot exceeds custom filters limit"));
    }
    for req in ["Id", "Type", "Label", "Filters"] {
        if !tbl.columns.iter().any(|c| c == req) {
            return Err(ImportError(
                "source CustomFilters schema does not match supported layout",
            ));
        }
    }
    consume_columns(unsupported, FILTERS, &["Id", "Type", "Label", "Filters"]);
    let mut seen_ids = BTreeSet::new();
    let mut seen_keys = BTreeSet::new();
    let mut out = Vec::new();
    for row in &tbl.rows {
        let source_id = positive(row, "Id")?;
        if !seen_ids.insert(source_id) {
            return Err(ImportError("duplicate source custom filter id"));
        }
        let view_type = text(row, "Type")?.trim().to_owned();
        let label = text(row, "Label")?.trim().to_owned();
        if view_type.is_empty()
            || view_type.len() > 64
            || view_type.chars().any(char::is_control)
            || label.is_empty()
            || label.len() > 256
            || label.chars().any(char::is_control)
        {
            profiles::issue(unsupported, FILTERS, "Filter.unsupported");
            continue;
        }
        let raw_filters = text(row, "Filters")?;
        let parsed: Vec<Map<String, Json>> = serde_json::from_str(raw_filters)
            .map_err(|_| ImportError("invalid source CustomFilters JSON"))?;
        if !(1..=64).contains(&parsed.len()) || parsed.iter().any(Map::is_empty) {
            profiles::issue(unsupported, FILTERS, "Filters.unsupported");
            continue;
        }
        let criteria_json =
            serde_json::to_string(&parsed).map_err(|_| ImportError("invalid filter criteria"))?;
        if criteria_json.len() > 16 * 1024 {
            profiles::issue(unsupported, FILTERS, "Filters.too_large");
            continue;
        }
        if !seen_keys.insert((view_type.clone(), label.to_ascii_lowercase())) {
            return Err(ImportError("duplicate source custom filter label"));
        }
        out.push(FilterPlan {
            source_id,
            view_type,
            label,
            criteria_json,
        });
    }
    Ok(out)
}

pub(super) fn read(
    source: &Source,
    app: Application,
    unsupported: &mut Vec<Unsupported>,
) -> Result<ExclusionsAndFilters> {
    Ok(ExclusionsAndFilters {
        tv_exclusions: read_tv_exclusions(source, app, unsupported)?,
        consumers: read_metadata_consumers(source, app, unsupported)?,
        filters: read_custom_filters(source, unsupported)?,
    })
}

pub(super) async fn write(
    conn: &Connection,
    plan: &ExclusionsAndFilters,
    report: &mut Report,
) -> Result<()> {
    write_tv_exclusions(conn, &plan.tv_exclusions, report).await?;
    write_consumers(conn, &plan.consumers, report).await?;
    write_filters(conn, &plan.filters, report).await
}

async fn write_tv_exclusions(
    conn: &Connection,
    items: &[TvExclusion],
    report: &mut Report,
) -> Result<()> {
    let app = report.application.name();
    let now = chrono::Utc::now().timestamp();
    for item in items {
        let existing = conn
            .query(
                "SELECT id,title,year FROM import_list_exclusions WHERE media_type='tv' AND external_id=?1",
                [item.tvdb_id],
            )
            .await?
            .next()
            .await?;
        let dest_id = if let Some(row) = existing {
            let id: i64 = row.get(0)?;
            let title: String = row.get(1)?;
            let year: Option<i64> = row.get(2)?;
            if title == item.title && year == item.year {
                report.duplicates += 1;
                id
            } else {
                report.conflicts += 1;
                continue;
            }
        } else {
            conn.execute(
                "INSERT INTO import_list_exclusions(media_type,external_id,title,year,created_at)
                 VALUES('tv',?1,?2,?3,?4)",
                params![item.tvdb_id, item.title.clone(), item.year, now],
            )
            .await?;
            report.mapped += 1;
            conn.last_insert_rowid()
        };
        conn.execute(
            "INSERT INTO snapshot_mappings(application,fingerprint,destination_table,source_id,destination_id)
             VALUES(?1,?2,'import_list_exclusions',?3,?4) ON CONFLICT DO NOTHING",
            params![app, report.fingerprint.clone(), item.source_id, dest_id],
        )
        .await?;
    }
    Ok(())
}

async fn write_consumers(
    conn: &Connection,
    items: &[ConsumerPlan],
    report: &mut Report,
) -> Result<()> {
    let app = report.application.name();
    let tv = matches!(report.application, Application::Sonarr);
    let media = if tv { "tv" } else { "movies" };
    for item in items {
        let Some(consumer) = Consumer::for_key(tv, item.implementation) else {
            report.conflicts += 1;
            continue;
        };
        let Some(row) = conn
            .query(
                "SELECT enabled,episode_mappings,revision,options_json FROM metadata_consumers
                 WHERE media_type=?1 AND implementation=?2",
                params![media, item.implementation],
            )
            .await?
            .next()
            .await?
        else {
            report.conflicts += 1;
            continue;
        };
        let cur_enabled = row.get::<i64>(0)? == 1;
        let cur_mappings = row.get::<i64>(1)? == 1;
        let cur_rev: i64 = row.get(2)?;
        let cur_raw: String = row.get(3)?;
        drop(row);
        let cur_stored: ConsumerOptions = serde_json::from_str(&cur_raw)
            .map_err(|_| ImportError("invalid stored metadata consumer options"))?;
        let cur_resolved = consumer.resolve(cur_stored);
        let target_resolved = consumer.resolve(item.options);
        let equal = cur_enabled == item.enabled
            && cur_mappings == item.episode_mappings
            && cur_resolved == target_resolved;
        let untouched_default =
            cur_rev == 1 && !cur_enabled && !cur_mappings && cur_raw.trim() == "{}";
        let prior_mapped = conn
            .query(
                "SELECT destination_id FROM snapshot_mappings
                 WHERE application=?1 AND fingerprint=?2 AND destination_table='metadata_consumers' AND source_id=?3",
                params![app, report.fingerprint.clone(), item.source_id],
            )
            .await?
            .next()
            .await?
            .is_some();
        if equal {
            report.duplicates += 1;
        } else if !prior_mapped && untouched_default {
            let encoded = serde_json::to_string(&target_resolved)
                .map_err(|_| ImportError("failed to serialize metadata consumer options"))?;
            conn.execute(
                "UPDATE metadata_consumers SET enabled=?1,episode_mappings=?2,options_json=?3,revision=revision+1
                 WHERE media_type=?4 AND implementation=?5 AND revision=?6",
                params![
                    i64::from(item.enabled),
                    i64::from(item.episode_mappings),
                    encoded,
                    media,
                    item.implementation,
                    cur_rev
                ],
            )
            .await?;
            report.mapped += 1;
        } else {
            report.conflicts += 1;
            continue;
        }
        conn.execute(
            "INSERT INTO snapshot_mappings(application,fingerprint,destination_table,source_id,destination_id)
             VALUES(?1,?2,'metadata_consumers',?3,?4) ON CONFLICT DO NOTHING",
            params![app, report.fingerprint.clone(), item.source_id, item.source_id],
        )
        .await?;
    }
    Ok(())
}

async fn write_filters(conn: &Connection, items: &[FilterPlan], report: &mut Report) -> Result<()> {
    let app = report.application.name();
    let media = if matches!(report.application, Application::Sonarr) {
        "tv"
    } else {
        "movies"
    };
    for item in items {
        let existing = conn
            .query(
                "SELECT id,criteria FROM custom_filters WHERE media_type=?1 AND view_type=?2 AND label=?3",
                params![media, item.view_type.clone(), item.label.clone()],
            )
            .await?
            .next()
            .await?;
        let dest_id = if let Some(row) = existing {
            let id: i64 = row.get(0)?;
            let criteria: String = row.get(1)?;
            let cur_json: serde_json::Value =
                serde_json::from_str(&criteria).unwrap_or(serde_json::Value::Null);
            let new_json: serde_json::Value =
                serde_json::from_str(&item.criteria_json).unwrap_or(serde_json::Value::Null);
            if cur_json == new_json {
                report.duplicates += 1;
                id
            } else {
                report.conflicts += 1;
                continue;
            }
        } else {
            let count: i64 = conn
                .query(
                    "SELECT count(*) FROM custom_filters WHERE media_type=?1",
                    [media],
                )
                .await?
                .next()
                .await?
                .map(|r| r.get(0))
                .transpose()?
                .unwrap_or(0);
            if count >= 256 {
                report.conflicts += 1;
                continue;
            }
            conn.execute(
                "INSERT INTO custom_filters(media_type,view_type,label,criteria) VALUES(?1,?2,?3,?4)",
                params![
                    media,
                    item.view_type.clone(),
                    item.label.clone(),
                    item.criteria_json.clone()
                ],
            )
            .await?;
            report.mapped += 1;
            conn.last_insert_rowid()
        };
        conn.execute(
            "INSERT INTO snapshot_mappings(application,fingerprint,destination_table,source_id,destination_id)
             VALUES(?1,?2,'custom_filters',?3,?4) ON CONFLICT DO NOTHING",
            params![app, report.fingerprint.clone(), item.source_id, dest_id],
        )
        .await?;
    }
    Ok(())
}
