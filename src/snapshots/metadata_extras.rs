//! Snapshot adapters for `SeriesTranslations`, `MovieTranslations`, `AlternativeTitles`,
//! and Sonarr `SceneMappings`.
use super::*;
use std::collections::BTreeSet;

const SERIES_TRANSLATIONS: &str = "SeriesTranslations";
const MOVIE_TRANSLATIONS: &str = "MovieTranslations";
const ALT_TITLES: &str = "AlternativeTitles";
const SCENE_MAPPINGS: &str = "SceneMappings";

pub(super) struct TranslationEntry {
    source_id: i64,
    owner_source_id: i64,
    language_id: i64,
    title: Option<String>,
    clean_title: Option<String>,
    overview: Option<String>,
}

pub(super) struct AltTitleEntry {
    source_id: i64,
    metadata_source_id: i64,
    title: String,
    clean_title: Option<String>,
    source_type: Option<i64>,
    external_source_id: Option<i64>,
}

pub(super) struct SceneMappingEntry {
    source_id: i64,
    title: String,
    parse_term: String,
    search_term: String,
    tvdb_id: Option<i64>,
    season_number: Option<i64>,
    scene_season_number: Option<i64>,
    filter_regex: Option<String>,
    comment: Option<String>,
    mapping_type: Option<String>,
}

#[derive(Default)]
pub(super) struct MetadataExtras {
    translations: Vec<TranslationEntry>,
    alt_titles: Vec<AltTitleEntry>,
    scene_mappings: Vec<SceneMappingEntry>,
}

fn consume(u: &mut Vec<Unsupported>, table: &str, known: &[&str]) {
    for entry in u.iter_mut().filter(|e| e.table == table) {
        entry.columns.retain(|c| !known.contains(&c.as_str()));
    }
    u.retain(|e| !e.columns.is_empty());
}

fn opt_text(row: &Record, col: &str, max: usize) -> Result<Option<String>> {
    match row.get(col) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Text(s)) if s.trim().is_empty() => Ok(None),
        Some(Value::Text(s)) if s.len() <= max && !s.contains('\0') => Ok(Some(s.clone())),
        _ => Err(ImportError("invalid source metadata extra text")),
    }
}

fn language_id(row: &Record) -> Result<Option<i64>> {
    match row.get("Language") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Integer(n)) if (0..=256).contains(n) => Ok(Some(*n)),
        Some(Value::Text(s)) => {
            let v: serde_json::Value = serde_json::from_str(s)
                .map_err(|_| ImportError("invalid source translation language JSON"))?;
            let id = v
                .as_i64()
                .or_else(|| v.get("id").and_then(serde_json::Value::as_i64));
            Ok(id.filter(|n| (0..=256).contains(n)))
        }
        _ => Ok(None),
    }
}

fn read_translations(
    source: &Source,
    app: Application,
    unsupported: &mut Vec<Unsupported>,
) -> Result<Vec<TranslationEntry>> {
    let tv = matches!(app, Application::Sonarr);
    let table_name = if tv {
        SERIES_TRANSLATIONS
    } else {
        MOVIE_TRANSLATIONS
    };
    let owner_col = if tv { "SeriesId" } else { "MovieMetadataId" };
    let owner_table = if tv { "Series" } else { "MovieMetadata" };
    let Some(tbl) = source.tables.get(table_name) else {
        return Ok(Vec::new());
    };
    if tbl.rows.len() > 100_000 {
        return Err(ImportError("snapshot exceeds translations row limit"));
    }
    for req in ["Id", owner_col, "Language"] {
        if !tbl.columns.iter().any(|c| c == req) {
            return Err(ImportError(
                "source translations schema does not match supported layout",
            ));
        }
    }
    consume(
        unsupported,
        table_name,
        &[
            "Id",
            owner_col,
            "Language",
            "Title",
            "CleanTitle",
            "Overview",
        ],
    );
    let owners: BTreeSet<i64> = source
        .tables
        .get(owner_table)
        .into_iter()
        .flat_map(|t| t.rows.iter())
        .map(|r| positive(r, "Id"))
        .collect::<Result<_>>()?;
    let mut seen_ids = BTreeSet::new();
    let mut seen_pairs = BTreeSet::new();
    let mut out = Vec::new();
    for row in &tbl.rows {
        let source_id = positive(row, "Id")?;
        if !seen_ids.insert(source_id) {
            return Err(ImportError("duplicate source translation id"));
        }
        let owner_source_id = integer(row, owner_col)?;
        if owner_source_id <= 0 || !owners.contains(&owner_source_id) {
            profiles::issue(unsupported, table_name, "target.unresolved");
            continue;
        }
        let Some(lang) = language_id(row)? else {
            profiles::issue(unsupported, table_name, "Language.unsupported");
            continue;
        };
        if !seen_pairs.insert((owner_source_id, lang)) {
            profiles::issue(unsupported, table_name, "Language.duplicate");
            continue;
        }
        let title = opt_text(row, "Title", 1024)?;
        let clean_title = opt_text(row, "CleanTitle", 1024)?
            .or_else(|| title.as_deref().map(crate::text::clean_title));
        let overview = opt_text(row, "Overview", 65_536)?;
        if title.is_none() && overview.is_none() {
            continue;
        }
        out.push(TranslationEntry {
            source_id,
            owner_source_id,
            language_id: lang,
            title,
            clean_title,
            overview,
        });
    }
    Ok(out)
}

fn read_alt_titles(
    source: &Source,
    app: Application,
    unsupported: &mut Vec<Unsupported>,
) -> Result<Vec<AltTitleEntry>> {
    if !matches!(app, Application::Radarr) {
        return Ok(Vec::new());
    }
    let Some(tbl) = source.tables.get(ALT_TITLES) else {
        return Ok(Vec::new());
    };
    if tbl.rows.len() > 100_000 {
        return Err(ImportError("snapshot exceeds alternative titles row limit"));
    }
    let owner_col = if tbl.columns.iter().any(|c| c == "MovieMetadataId") {
        "MovieMetadataId"
    } else if tbl.columns.iter().any(|c| c == "MovieId") {
        "MovieId"
    } else {
        return Err(ImportError(
            "source AlternativeTitles schema does not match supported layout",
        ));
    };
    for req in ["Id", owner_col, "Title"] {
        if !tbl.columns.iter().any(|c| c == req) {
            return Err(ImportError(
                "source AlternativeTitles schema does not match supported layout",
            ));
        }
    }
    consume(
        unsupported,
        ALT_TITLES,
        &[
            "Id",
            owner_col,
            "Title",
            "CleanTitle",
            "SourceType",
            "SourceId",
        ],
    );
    let meta_table = if source.version >= 207 {
        "MovieMetadata"
    } else {
        "Movies"
    };
    let owners: BTreeSet<i64> = source
        .tables
        .get(meta_table)
        .into_iter()
        .flat_map(|t| t.rows.iter())
        .map(|r| positive(r, "Id"))
        .collect::<Result<_>>()?;
    let mut seen_ids = BTreeSet::new();
    let mut seen_pairs = BTreeSet::new();
    let mut out = Vec::new();
    for row in &tbl.rows {
        let source_id = positive(row, "Id")?;
        if !seen_ids.insert(source_id) {
            return Err(ImportError("duplicate source alternative title id"));
        }
        let owner = integer(row, owner_col)?;
        if owner <= 0 || !owners.contains(&owner) {
            profiles::issue(unsupported, ALT_TITLES, "target.unresolved");
            continue;
        }
        let Some(title) = opt_text(row, "Title", 1024)? else {
            profiles::issue(unsupported, ALT_TITLES, "Title.unsupported");
            continue;
        };
        if !seen_pairs.insert((owner, title.clone())) {
            continue;
        }
        let clean_title =
            opt_text(row, "CleanTitle", 1024)?.or_else(|| Some(crate::text::clean_title(&title)));
        let source_type = match row.get("SourceType") {
            None | Some(Value::Null) => None,
            Some(Value::Integer(n)) if (0..=10).contains(n) => Some(*n),
            _ => {
                profiles::issue(unsupported, ALT_TITLES, "SourceType.unsupported");
                None
            }
        };
        let external_source_id = match row.get("SourceId") {
            None | Some(Value::Null) => None,
            Some(Value::Integer(n)) if (0..=9_007_199_254_740_991).contains(n) => Some(*n),
            _ => {
                profiles::issue(unsupported, ALT_TITLES, "SourceId.unsupported");
                None
            }
        };
        out.push(AltTitleEntry {
            source_id,
            metadata_source_id: owner,
            title,
            clean_title,
            source_type,
            external_source_id,
        });
    }
    Ok(out)
}

fn read_scene_mappings(
    source: &Source,
    app: Application,
    unsupported: &mut Vec<Unsupported>,
) -> Result<Vec<SceneMappingEntry>> {
    if !matches!(app, Application::Sonarr) {
        return Ok(Vec::new());
    }
    let Some(tbl) = source.tables.get(SCENE_MAPPINGS) else {
        return Ok(Vec::new());
    };
    if tbl.rows.len() > 50_000 {
        return Err(ImportError("snapshot exceeds scene mappings row limit"));
    }
    for req in ["Id", "Title", "ParseTerm", "SearchTerm"] {
        if !tbl.columns.iter().any(|c| c == req) {
            return Err(ImportError(
                "source SceneMappings schema does not match supported layout",
            ));
        }
    }
    consume(
        unsupported,
        SCENE_MAPPINGS,
        &[
            "Id",
            "Title",
            "ParseTerm",
            "SearchTerm",
            "TvdbId",
            "SeasonNumber",
            "SceneSeasonNumber",
            "FilterRegex",
            "Comment",
            "Type",
        ],
    );
    let mut seen_ids = BTreeSet::new();
    let mut seen_keys = BTreeSet::new();
    let mut out = Vec::new();
    for row in &tbl.rows {
        let source_id = positive(row, "Id")?;
        if !seen_ids.insert(source_id) {
            return Err(ImportError("duplicate source scene mapping id"));
        }
        let Some(title) = opt_text(row, "Title", 512)? else {
            profiles::issue(unsupported, SCENE_MAPPINGS, "Title.unsupported");
            continue;
        };
        let Some(parse_term) = opt_text(row, "ParseTerm", 512)? else {
            profiles::issue(unsupported, SCENE_MAPPINGS, "ParseTerm.unsupported");
            continue;
        };
        let Some(search_term) = opt_text(row, "SearchTerm", 512)? else {
            profiles::issue(unsupported, SCENE_MAPPINGS, "SearchTerm.unsupported");
            continue;
        };
        let tvdb_id = match row.get("TvdbId") {
            None | Some(Value::Null) | Some(Value::Integer(0)) => None,
            Some(Value::Integer(n)) if *n > 0 => Some(*n),
            _ => {
                profiles::issue(unsupported, SCENE_MAPPINGS, "TvdbId.unsupported");
                continue;
            }
        };
        let season_number = match row.get("SeasonNumber") {
            None | Some(Value::Null) => None,
            Some(Value::Integer(n)) if *n >= -1 => Some(*n),
            _ => {
                profiles::issue(unsupported, SCENE_MAPPINGS, "SeasonNumber.unsupported");
                continue;
            }
        };
        let scene_season_number = match row.get("SceneSeasonNumber") {
            None | Some(Value::Null) => None,
            Some(Value::Integer(n)) if *n >= -1 => Some(*n),
            _ => {
                profiles::issue(unsupported, SCENE_MAPPINGS, "SceneSeasonNumber.unsupported");
                continue;
            }
        };
        let key = (
            parse_term.clone(),
            search_term.clone(),
            tvdb_id.unwrap_or(0),
            season_number.unwrap_or(-99),
            scene_season_number.unwrap_or(-99),
        );
        if !seen_keys.insert(key) {
            continue;
        }
        out.push(SceneMappingEntry {
            source_id,
            title,
            parse_term,
            search_term,
            tvdb_id,
            season_number,
            scene_season_number,
            filter_regex: opt_text(row, "FilterRegex", 1024)?,
            comment: opt_text(row, "Comment", 1024)?,
            mapping_type: opt_text(row, "Type", 128)?,
        });
    }
    Ok(out)
}

pub(super) fn read(
    source: &Source,
    app: Application,
    unsupported: &mut Vec<Unsupported>,
) -> Result<MetadataExtras> {
    Ok(MetadataExtras {
        translations: read_translations(source, app, unsupported)?,
        alt_titles: read_alt_titles(source, app, unsupported)?,
        scene_mappings: read_scene_mappings(source, app, unsupported)?,
    })
}

async fn lookup_mapping(
    conn: &Connection,
    report: &Report,
    table: &str,
    source_id: i64,
) -> Result<Option<i64>> {
    conn.query(
        "SELECT destination_id FROM snapshot_mappings
         WHERE application=?1 AND fingerprint=?2 AND destination_table=?3 AND source_id=?4",
        params![
            report.application.name(),
            report.fingerprint.clone(),
            table,
            source_id
        ],
    )
    .await?
    .next()
    .await?
    .map(|r| r.get(0).map_err(ImportError::from))
    .transpose()
}

pub(super) async fn write(
    conn: &Connection,
    plan: &MetadataExtras,
    report: &mut Report,
) -> Result<()> {
    write_translations(conn, &plan.translations, report).await?;
    write_alt_titles(conn, &plan.alt_titles, report).await?;
    write_scene_mappings(conn, &plan.scene_mappings, report).await
}

async fn write_translations(
    conn: &Connection,
    items: &[TranslationEntry],
    report: &mut Report,
) -> Result<()> {
    let app = report.application.name();
    let tv = matches!(report.application, Application::Sonarr);
    let (dest_table, owner_table, owner_col) = if tv {
        ("snapshot_series_translations", "series", "series_id")
    } else {
        ("movie_translations", "movie_metadata", "metadata_id")
    };
    for item in items {
        let Some(owner_id) =
            lookup_mapping(conn, report, owner_table, item.owner_source_id).await?
        else {
            report.conflicts += 1;
            continue;
        };
        let existing = conn
            .query(
                &format!(
                    "SELECT id,title,clean_title,overview FROM {dest_table}
                     WHERE {owner_col}=?1 AND language_id=?2"
                ),
                params![owner_id, item.language_id],
            )
            .await?
            .next()
            .await?;
        let dest_id = if let Some(row) = existing {
            let id: i64 = row.get(0)?;
            let cur_title: Option<String> = row.get(1)?;
            let cur_clean: Option<String> = row.get(2)?;
            let cur_overview: Option<String> = row.get(3)?;
            if cur_title == item.title
                && cur_clean == item.clean_title
                && cur_overview == item.overview
            {
                report.duplicates += 1;
                id
            } else {
                report.conflicts += 1;
                continue;
            }
        } else {
            conn.execute(
                &format!(
                    "INSERT INTO {dest_table}({owner_col},language_id,title,clean_title,overview)
                     VALUES(?1,?2,?3,?4,?5)"
                ),
                params![
                    owner_id,
                    item.language_id,
                    item.title.clone(),
                    item.clean_title.clone(),
                    item.overview.clone()
                ],
            )
            .await?;
            report.mapped += 1;
            conn.last_insert_rowid()
        };
        conn.execute(
            "INSERT INTO snapshot_mappings(application,fingerprint,destination_table,source_id,destination_id)
             VALUES(?1,?2,?3,?4,?5) ON CONFLICT DO NOTHING",
            params![
                app,
                report.fingerprint.clone(),
                dest_table,
                item.source_id,
                dest_id
            ],
        )
        .await?;
    }
    Ok(())
}

async fn write_alt_titles(
    conn: &Connection,
    items: &[AltTitleEntry],
    report: &mut Report,
) -> Result<()> {
    let app = report.application.name();
    for item in items {
        let Some(metadata_id) =
            lookup_mapping(conn, report, "movie_metadata", item.metadata_source_id).await?
        else {
            report.conflicts += 1;
            continue;
        };
        // 0294 stores provenance as a non-null text key and integer ID.
        // Keep numeric Radarr codes lossless without guessing a provider name.
        let source_type = item
            .source_type
            .map(|v| v.to_string())
            .unwrap_or_else(|| "tmdb".into());
        let source_id = item.external_source_id.unwrap_or_default();
        let existing = conn
            .query(
                "SELECT clean_title,source_type,source_id FROM movie_alternative_titles
                 WHERE metadata_id=?1 AND title=?2",
                params![metadata_id, item.title.clone()],
            )
            .await?
            .next()
            .await?;
        if let Some(row) = existing {
            let cur_clean: Option<String> = row.get(0)?;
            let cur_type: String = row.get(1)?;
            let cur_src: i64 = row.get(2)?;
            if cur_clean == item.clean_title && cur_type == source_type && cur_src == source_id {
                report.duplicates += 1;
            } else if cur_clean.is_none() && cur_type == "tmdb" && cur_src == 0 {
                conn.execute(
                    "UPDATE movie_alternative_titles SET clean_title=?1,source_type=?2,source_id=?3
                     WHERE metadata_id=?4 AND title=?5",
                    params![
                        item.clean_title.clone(),
                        source_type.clone(),
                        source_id,
                        metadata_id,
                        item.title.clone()
                    ],
                )
                .await?;
                report.metadata_backfilled += 1;
            } else {
                report.conflicts += 1;
                continue;
            }
        } else {
            conn.execute(
                "INSERT INTO movie_alternative_titles(metadata_id,title,clean_title,source_type,source_id)
                 VALUES(?1,?2,?3,?4,?5)",
                params![
                    metadata_id,
                    item.title.clone(),
                    item.clean_title.clone(),
                    source_type,
                    source_id
                ],
            )
            .await?;
            report.mapped += 1;
        }
        conn.execute(
            "INSERT INTO snapshot_mappings(application,fingerprint,destination_table,source_id,destination_id)
             VALUES(?1,?2,'movie_alternative_titles',?3,?4) ON CONFLICT DO NOTHING",
            params![
                app,
                report.fingerprint.clone(),
                item.source_id,
                metadata_id
            ],
        )
        .await?;
    }
    Ok(())
}

async fn write_scene_mappings(
    conn: &Connection,
    items: &[SceneMappingEntry],
    report: &mut Report,
) -> Result<()> {
    let app = report.application.name();
    for item in items {
        let existing = conn
            .query(
                "SELECT id,title,filter_regex,comment,mapping_type FROM scene_mappings
                 WHERE parse_term=?1 AND search_term=?2
                   AND COALESCE(tvdb_id,0)=?3
                   AND COALESCE(season_number,-99)=?4
                   AND COALESCE(scene_season_number,-99)=?5",
                params![
                    item.parse_term.clone(),
                    item.search_term.clone(),
                    item.tvdb_id.unwrap_or(0),
                    item.season_number.unwrap_or(-99),
                    item.scene_season_number.unwrap_or(-99)
                ],
            )
            .await?
            .next()
            .await?;
        let dest_id = if let Some(row) = existing {
            let id: i64 = row.get(0)?;
            let title: String = row.get(1)?;
            let filter: Option<String> = row.get(2)?;
            let comment: Option<String> = row.get(3)?;
            let mtype: Option<String> = row.get(4)?;
            if title == item.title
                && filter == item.filter_regex
                && comment == item.comment
                && mtype == item.mapping_type
            {
                report.duplicates += 1;
                id
            } else {
                report.conflicts += 1;
                continue;
            }
        } else {
            conn.execute(
                "INSERT INTO scene_mappings(title,parse_term,search_term,tvdb_id,season_number,scene_season_number,filter_regex,comment,mapping_type)
                 VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9)",
                params![
                    item.title.clone(),
                    item.parse_term.clone(),
                    item.search_term.clone(),
                    item.tvdb_id,
                    item.season_number,
                    item.scene_season_number,
                    item.filter_regex.clone(),
                    item.comment.clone(),
                    item.mapping_type.clone()
                ],
            )
            .await?;
            report.mapped += 1;
            conn.last_insert_rowid()
        };
        // Also wire an alias row into `series_scene_aliases` when a matching TVDB series exists.
        if let Some(tvdb_id) = item.tvdb_id
            && let Some(srow) = conn
                .query("SELECT id FROM series WHERE tvdb_id=?1", [tvdb_id])
                .await?
                .next()
                .await?
        {
            let series_id: i64 = srow.get(0)?;
            let scene_season = item
                .scene_season_number
                .filter(|n| (-1..=65535).contains(n));
            if let Some(normalized) = crate::metadata::scene::normalize_alias(&item.title)
                && conn
                    .query(
                        "SELECT 1 FROM series_scene_aliases
                         WHERE series_id=?1 AND normalized_alias=?2 AND COALESCE(scene_season,-99)=?3 LIMIT 1",
                        params![series_id, normalized.clone(), scene_season.unwrap_or(-99)],
                    )
                    .await?
                    .next()
                    .await?
                    .is_none()
            {
                conn.execute(
                    "INSERT INTO series_scene_aliases(series_id,alias,normalized_alias,scene_season,source)
                     VALUES(?1,?2,?3,?4,'snapshot')",
                    params![series_id, item.title.clone(), normalized, scene_season],
                )
                .await?;
            }
        }
        conn.execute(
            "INSERT INTO snapshot_mappings(application,fingerprint,destination_table,source_id,destination_id)
             VALUES(?1,?2,'scene_mappings',?3,?4) ON CONFLICT DO NOTHING",
            params![app, report.fingerprint.clone(), item.source_id, dest_id],
        )
        .await?;
    }
    Ok(())
}
