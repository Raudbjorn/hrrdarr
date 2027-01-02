//! Snapshot adapters for `SubtitleFiles`, `ExtraFiles`, and `MetadataFiles` across Sonarr and Radarr.
use super::*;
use serde_json::Value as Json;
use std::collections::BTreeSet;

const SUBTITLES: &str = "SubtitleFiles";
const EXTRAS: &str = "ExtraFiles";
const META_FILES: &str = "MetadataFiles";

pub(super) struct SubtitleEntry {
    source_id: i64,
    owner_source_id: i64,
    file_source_id: Option<i64>,
    season_number: Option<i64>,
    relative_path: String,
    extension: String,
    language_id: Option<i64>,
    language_tags_json: Option<String>,
    title: Option<String>,
    added: Option<String>,
    last_updated: Option<String>,
}

pub(super) struct ExtraFileEntry {
    source_id: i64,
    owner_source_id: i64,
    file_source_id: Option<i64>,
    season_number: Option<i64>,
    relative_path: String,
    extension: String,
    added: Option<String>,
    last_updated: Option<String>,
}

pub(super) struct MetadataFileEntry {
    source_id: i64,
    owner_source_id: i64,
    file_source_id: Option<i64>,
    season_number: Option<i64>,
    consumer: String,
    file_type: i64,
    relative_path: String,
    extension: String,
    hash: Option<String>,
    added: Option<String>,
    last_updated: Option<String>,
}

#[derive(Default)]
pub(super) struct SidecarsPlan {
    subtitles: Vec<SubtitleEntry>,
    extras: Vec<ExtraFileEntry>,
    metadata_files: Vec<MetadataFileEntry>,
}

pub(super) fn consume(u: &mut Vec<Unsupported>, table: &str, known: &[&str]) {
    for entry in u.iter_mut().filter(|e| e.table == table) {
        entry.columns.retain(|c| !known.contains(&c.as_str()));
    }
    u.retain(|e| !e.columns.is_empty());
}

fn valid_relative(raw: &str) -> Option<String> {
    if raw.is_empty()
        || raw.len() > 4096
        || raw.starts_with('/')
        || raw.contains('\\')
        || raw.contains(':')
        || raw.contains('\0')
        || raw.chars().any(char::is_control)
        || raw
            .split('/')
            .any(|seg| seg.is_empty() || matches!(seg, "." | ".."))
    {
        return None;
    }
    Some(raw.to_owned())
}

pub(super) fn opt_text(row: &Record, col: &str, max: usize) -> Result<Option<String>> {
    match row.get(col) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Text(s)) if s.trim().is_empty() => Ok(None),
        Some(Value::Text(s)) if s.len() <= max && !s.contains('\0') => Ok(Some(s.clone())),
        _ => Err(ImportError("invalid source sidecar or activity text")),
    }
}

pub(super) fn opt_date(row: &Record, col: &str) -> Result<Option<String>> {
    match row.get(col) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Text(s)) if s.trim().is_empty() => Ok(None),
        Some(Value::Text(s)) => Ok(Some(history::date(s)?)),
        _ => Err(ImportError("invalid source sidecar or activity date")),
    }
}

pub(super) fn source_owners(source: &Source, tv: bool) -> Result<BTreeSet<i64>> {
    source
        .tables
        .get(if tv { "Series" } else { "Movies" })
        .into_iter()
        .flat_map(|t| t.rows.iter())
        .map(|r| positive(r, "Id"))
        .collect()
}

fn source_files(source: &Source, tv: bool) -> Result<BTreeMap<i64, i64>> {
    let table = if tv { "EpisodeFiles" } else { "MovieFiles" };
    let owner_col = if tv { "SeriesId" } else { "MovieId" };
    source
        .tables
        .get(table)
        .into_iter()
        .flat_map(|t| t.rows.iter())
        .map(|r| Ok((positive(r, "Id")?, positive(r, owner_col)?)))
        .collect()
}

fn read_subtitles(
    source: &Source,
    tv: bool,
    owners: &BTreeSet<i64>,
    files: &BTreeMap<i64, i64>,
    unsupported: &mut Vec<Unsupported>,
) -> Result<Vec<SubtitleEntry>> {
    let Some(tbl) = source.tables.get(SUBTITLES) else {
        return Ok(Vec::new());
    };
    if tbl.rows.len() > 100_000 {
        return Err(ImportError("snapshot exceeds subtitle files row limit"));
    }
    let owner_col = if tv { "SeriesId" } else { "MovieId" };
    let file_col = if tv { "EpisodeFileId" } else { "MovieFileId" };
    for req in ["Id", owner_col, "RelativePath", "Extension"] {
        if !tbl.columns.iter().any(|c| c == req) {
            return Err(ImportError(
                "source SubtitleFiles schema does not match supported layout",
            ));
        }
    }
    consume(
        unsupported,
        SUBTITLES,
        &[
            "Id",
            owner_col,
            file_col,
            "SeasonNumber",
            "RelativePath",
            "Extension",
            "Language",
            "LanguageTags",
            "Title",
            "Added",
            "LastUpdated",
        ],
    );
    let mut seen_ids = BTreeSet::new();
    let mut seen_paths = BTreeSet::new();
    let mut out = Vec::new();
    for row in &tbl.rows {
        let source_id = positive(row, "Id")?;
        if !seen_ids.insert(source_id) {
            return Err(ImportError("duplicate source subtitle file id"));
        }
        let owner_source_id = integer(row, owner_col)?;
        if owner_source_id <= 0 || !owners.contains(&owner_source_id) {
            profiles::issue(unsupported, SUBTITLES, "target.unresolved");
            continue;
        }
        let Some(relative_path) =
            opt_text(row, "RelativePath", 4096)?.and_then(|p| valid_relative(&p))
        else {
            profiles::issue(unsupported, SUBTITLES, "RelativePath.unsupported");
            continue;
        };
        let Some(extension) = opt_text(row, "Extension", 64)? else {
            profiles::issue(unsupported, SUBTITLES, "Extension.unsupported");
            continue;
        };
        if !seen_paths.insert((owner_source_id, relative_path.clone())) {
            continue;
        }
        let file_source_id =
            optional_id(row, file_col)?.filter(|fid| files.get(fid) == Some(&owner_source_id));
        let season_number = if tv {
            match row.get("SeasonNumber") {
                None | Some(Value::Null) => None,
                Some(Value::Integer(n)) if *n >= 0 => Some(*n),
                _ => None,
            }
        } else {
            None
        };
        let language_id = match row.get("Language") {
            None | Some(Value::Null) => None,
            Some(Value::Integer(n)) if (0..=256).contains(n) => Some(*n),
            Some(Value::Text(s)) => serde_json::from_str::<Json>(s)
                .ok()
                .and_then(|v| v.as_i64().or_else(|| v.get("id").and_then(Json::as_i64)))
                .filter(|n| (0..=256).contains(n)),
            _ => None,
        };
        let language_tags_json = match row.get("LanguageTags") {
            None | Some(Value::Null) => None,
            Some(Value::Text(s)) if s.trim().is_empty() => None,
            Some(Value::Text(s)) if s.len() <= 4096 => serde_json::from_str::<Json>(s)
                .ok()
                .filter(|v| v.is_array())
                .map(|v| v.to_string()),
            _ => None,
        };
        out.push(SubtitleEntry {
            source_id,
            owner_source_id,
            file_source_id,
            season_number,
            relative_path,
            extension,
            language_id,
            language_tags_json,
            title: opt_text(row, "Title", 1024)?,
            added: opt_date(row, "Added")?,
            last_updated: opt_date(row, "LastUpdated")?,
        });
    }
    Ok(out)
}

fn read_extra_files(
    source: &Source,
    tv: bool,
    owners: &BTreeSet<i64>,
    files: &BTreeMap<i64, i64>,
    unsupported: &mut Vec<Unsupported>,
) -> Result<Vec<ExtraFileEntry>> {
    let Some(tbl) = source.tables.get(EXTRAS) else {
        return Ok(Vec::new());
    };
    if tbl.rows.len() > 100_000 {
        return Err(ImportError("snapshot exceeds extra files row limit"));
    }
    let owner_col = if tv { "SeriesId" } else { "MovieId" };
    let file_col = if tv { "EpisodeFileId" } else { "MovieFileId" };
    for req in ["Id", owner_col, "RelativePath", "Extension"] {
        if !tbl.columns.iter().any(|c| c == req) {
            return Err(ImportError(
                "source ExtraFiles schema does not match supported layout",
            ));
        }
    }
    consume(
        unsupported,
        EXTRAS,
        &[
            "Id",
            owner_col,
            file_col,
            "SeasonNumber",
            "RelativePath",
            "Extension",
            "Added",
            "LastUpdated",
        ],
    );
    let mut seen_ids = BTreeSet::new();
    let mut seen_paths = BTreeSet::new();
    let mut out = Vec::new();
    for row in &tbl.rows {
        let source_id = positive(row, "Id")?;
        if !seen_ids.insert(source_id) {
            return Err(ImportError("duplicate source extra file id"));
        }
        let owner_source_id = integer(row, owner_col)?;
        if owner_source_id <= 0 || !owners.contains(&owner_source_id) {
            profiles::issue(unsupported, EXTRAS, "target.unresolved");
            continue;
        }
        let Some(relative_path) =
            opt_text(row, "RelativePath", 4096)?.and_then(|p| valid_relative(&p))
        else {
            profiles::issue(unsupported, EXTRAS, "RelativePath.unsupported");
            continue;
        };
        let Some(extension) = opt_text(row, "Extension", 64)? else {
            profiles::issue(unsupported, EXTRAS, "Extension.unsupported");
            continue;
        };
        if !seen_paths.insert((owner_source_id, relative_path.clone())) {
            continue;
        }
        let file_source_id =
            optional_id(row, file_col)?.filter(|fid| files.get(fid) == Some(&owner_source_id));
        let season_number = if tv {
            match row.get("SeasonNumber") {
                None | Some(Value::Null) => None,
                Some(Value::Integer(n)) if *n >= 0 => Some(*n),
                _ => None,
            }
        } else {
            None
        };
        out.push(ExtraFileEntry {
            source_id,
            owner_source_id,
            file_source_id,
            season_number,
            relative_path,
            extension,
            added: opt_date(row, "Added")?,
            last_updated: opt_date(row, "LastUpdated")?,
        });
    }
    Ok(out)
}

fn read_metadata_files(
    source: &Source,
    tv: bool,
    owners: &BTreeSet<i64>,
    files: &BTreeMap<i64, i64>,
    unsupported: &mut Vec<Unsupported>,
) -> Result<Vec<MetadataFileEntry>> {
    let Some(tbl) = source.tables.get(META_FILES) else {
        return Ok(Vec::new());
    };
    if tbl.rows.len() > 100_000 {
        return Err(ImportError("snapshot exceeds metadata files row limit"));
    }
    let owner_col = if tv { "SeriesId" } else { "MovieId" };
    let file_col = if tv { "EpisodeFileId" } else { "MovieFileId" };
    for req in [
        "Id",
        owner_col,
        "Consumer",
        "Type",
        "RelativePath",
        "Extension",
    ] {
        if !tbl.columns.iter().any(|c| c == req) {
            return Err(ImportError(
                "source MetadataFiles schema does not match supported layout",
            ));
        }
    }
    consume(
        unsupported,
        META_FILES,
        &[
            "Id",
            owner_col,
            file_col,
            "SeasonNumber",
            "Consumer",
            "Type",
            "RelativePath",
            "Extension",
            "Hash",
            "Added",
            "LastUpdated",
        ],
    );
    let mut seen_ids = BTreeSet::new();
    let mut seen_keys = BTreeSet::new();
    let mut out = Vec::new();
    for row in &tbl.rows {
        let source_id = positive(row, "Id")?;
        if !seen_ids.insert(source_id) {
            return Err(ImportError("duplicate source metadata file id"));
        }
        let owner_source_id = integer(row, owner_col)?;
        if owner_source_id <= 0 || !owners.contains(&owner_source_id) {
            profiles::issue(unsupported, META_FILES, "target.unresolved");
            continue;
        }
        let Some(consumer) = opt_text(row, "Consumer", 128)? else {
            profiles::issue(unsupported, META_FILES, "Consumer.unsupported");
            continue;
        };
        let file_type = integer(row, "Type")?;
        if !(0..=16).contains(&file_type) {
            profiles::issue(unsupported, META_FILES, "Type.unsupported");
            continue;
        }
        let Some(relative_path) =
            opt_text(row, "RelativePath", 4096)?.and_then(|p| valid_relative(&p))
        else {
            profiles::issue(unsupported, META_FILES, "RelativePath.unsupported");
            continue;
        };
        let Some(extension) = opt_text(row, "Extension", 64)? else {
            profiles::issue(unsupported, META_FILES, "Extension.unsupported");
            continue;
        };
        if !seen_keys.insert((owner_source_id, consumer.clone(), relative_path.clone())) {
            continue;
        }
        let file_source_id =
            optional_id(row, file_col)?.filter(|fid| files.get(fid) == Some(&owner_source_id));
        let season_number = if tv {
            match row.get("SeasonNumber") {
                None | Some(Value::Null) => None,
                Some(Value::Integer(n)) if *n >= 0 => Some(*n),
                _ => None,
            }
        } else {
            None
        };
        out.push(MetadataFileEntry {
            source_id,
            owner_source_id,
            file_source_id,
            season_number,
            consumer,
            file_type,
            relative_path,
            extension,
            hash: opt_text(row, "Hash", 128)?,
            added: opt_date(row, "Added")?,
            last_updated: opt_date(row, "LastUpdated")?,
        });
    }
    Ok(out)
}

pub(super) fn read(
    source: &Source,
    app: Application,
    unsupported: &mut Vec<Unsupported>,
) -> Result<SidecarsPlan> {
    let tv = matches!(app, Application::Sonarr);
    let owners = source_owners(source, tv)?;
    let files = source_files(source, tv)?;
    Ok(SidecarsPlan {
        subtitles: read_subtitles(source, tv, &owners, &files, unsupported)?,
        extras: read_extra_files(source, tv, &owners, &files, unsupported)?,
        metadata_files: read_metadata_files(source, tv, &owners, &files, unsupported)?,
    })
}

pub(super) async fn map_id(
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
    plan: &SidecarsPlan,
    report: &mut Report,
) -> Result<()> {
    write_subtitles(conn, &plan.subtitles, report).await?;
    write_extras(conn, &plan.extras, report).await?;
    write_metadata_files(conn, &plan.metadata_files, report).await
}

async fn write_subtitles(
    conn: &Connection,
    items: &[SubtitleEntry],
    report: &mut Report,
) -> Result<()> {
    let app = report.application.name();
    let tv = matches!(report.application, Application::Sonarr);
    let (media, owner_table, owner_col, file_table, file_col) = if tv {
        (
            "tv",
            "series",
            "series_id",
            "episode_files",
            "episode_file_id",
        )
    } else {
        (
            "movies",
            "movies",
            "movie_id",
            "movie_files",
            "movie_file_id",
        )
    };
    for item in items {
        let Some(owner_id) = map_id(conn, report, owner_table, item.owner_source_id).await? else {
            report.conflicts += 1;
            continue;
        };
        let file_id = match item.file_source_id {
            Some(fid) => map_id(conn, report, file_table, fid).await?,
            None => None,
        };
        let existing = conn
            .query(
                &format!(
                    "SELECT id,{file_col},season_number,extension,language_id,language_tags_json,title,added,last_updated
                     FROM subtitle_files WHERE media_type=?1 AND {owner_col}=?2 AND relative_path=?3"
                ),
                params![media, owner_id, item.relative_path.clone()],
            )
            .await?
            .next()
            .await?;
        let dest_id = if let Some(row) = existing {
            let id: i64 = row.get(0)?;
            let same = row.get::<Option<i64>>(1)? == file_id
                && row.get::<Option<i64>>(2)? == item.season_number
                && row.get::<String>(3)? == item.extension
                && row.get::<Option<i64>>(4)? == item.language_id
                && row.get::<Option<String>>(5)? == item.language_tags_json
                && row.get::<Option<String>>(6)? == item.title
                && row.get::<Option<String>>(7)? == item.added
                && row.get::<Option<String>>(8)? == item.last_updated;
            if same {
                report.duplicates += 1;
                id
            } else {
                report.conflicts += 1;
                continue;
            }
        } else {
            conn.execute(
                &format!(
                    "INSERT INTO subtitle_files(media_type,{owner_col},{file_col},season_number,relative_path,extension,language_id,language_tags_json,title,added,last_updated)
                     VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)"
                ),
                params![
                    media,
                    owner_id,
                    file_id,
                    item.season_number,
                    item.relative_path.clone(),
                    item.extension.clone(),
                    item.language_id,
                    item.language_tags_json.clone(),
                    item.title.clone(),
                    item.added.clone(),
                    item.last_updated.clone()
                ],
            )
            .await?;
            report.mapped += 1;
            conn.last_insert_rowid()
        };
        conn.execute(
            "INSERT INTO snapshot_mappings(application,fingerprint,destination_table,source_id,destination_id)
             VALUES(?1,?2,'subtitle_files',?3,?4) ON CONFLICT DO NOTHING",
            params![app, report.fingerprint.clone(), item.source_id, dest_id],
        )
        .await?;
    }
    Ok(())
}

async fn write_extras(
    conn: &Connection,
    items: &[ExtraFileEntry],
    report: &mut Report,
) -> Result<()> {
    let app = report.application.name();
    let tv = matches!(report.application, Application::Sonarr);
    let (media, owner_table, owner_col, file_table, file_col) = if tv {
        (
            "tv",
            "series",
            "series_id",
            "episode_files",
            "episode_file_id",
        )
    } else {
        (
            "movies",
            "movies",
            "movie_id",
            "movie_files",
            "movie_file_id",
        )
    };
    for item in items {
        let Some(owner_id) = map_id(conn, report, owner_table, item.owner_source_id).await? else {
            report.conflicts += 1;
            continue;
        };
        let file_id = match item.file_source_id {
            Some(fid) => map_id(conn, report, file_table, fid).await?,
            None => None,
        };
        let existing = conn
            .query(
                &format!(
                    "SELECT id,{file_col},season_number,extension,added,last_updated
                     FROM other_extra_files WHERE media_type=?1 AND {owner_col}=?2 AND relative_path=?3"
                ),
                params![media, owner_id, item.relative_path.clone()],
            )
            .await?
            .next()
            .await?;
        let dest_id = if let Some(row) = existing {
            let id: i64 = row.get(0)?;
            let same = row.get::<Option<i64>>(1)? == file_id
                && row.get::<Option<i64>>(2)? == item.season_number
                && row.get::<String>(3)? == item.extension
                && row.get::<Option<String>>(4)? == item.added
                && row.get::<Option<String>>(5)? == item.last_updated;
            if same {
                report.duplicates += 1;
                id
            } else {
                report.conflicts += 1;
                continue;
            }
        } else {
            conn.execute(
                &format!(
                    "INSERT INTO other_extra_files(media_type,{owner_col},{file_col},season_number,relative_path,extension,added,last_updated)
                     VALUES(?1,?2,?3,?4,?5,?6,?7,?8)"
                ),
                params![
                    media,
                    owner_id,
                    file_id,
                    item.season_number,
                    item.relative_path.clone(),
                    item.extension.clone(),
                    item.added.clone(),
                    item.last_updated.clone()
                ],
            )
            .await?;
            report.mapped += 1;
            conn.last_insert_rowid()
        };
        conn.execute(
            "INSERT INTO snapshot_mappings(application,fingerprint,destination_table,source_id,destination_id)
             VALUES(?1,?2,'other_extra_files',?3,?4) ON CONFLICT DO NOTHING",
            params![app, report.fingerprint.clone(), item.source_id, dest_id],
        )
        .await?;
    }
    Ok(())
}

async fn write_metadata_files(
    conn: &Connection,
    items: &[MetadataFileEntry],
    report: &mut Report,
) -> Result<()> {
    let app = report.application.name();
    let tv = matches!(report.application, Application::Sonarr);
    let (media, owner_table, owner_col, file_table, file_col) = if tv {
        (
            "tv",
            "series",
            "series_id",
            "episode_files",
            "episode_file_id",
        )
    } else {
        (
            "movies",
            "movies",
            "movie_id",
            "movie_files",
            "movie_file_id",
        )
    };
    for item in items {
        let Some(owner_id) = map_id(conn, report, owner_table, item.owner_source_id).await? else {
            report.conflicts += 1;
            continue;
        };
        let file_id = match item.file_source_id {
            Some(fid) => map_id(conn, report, file_table, fid).await?,
            None => None,
        };
        let existing = conn
            .query(
                &format!(
                    "SELECT id,{file_col},season_number,file_type,extension,hash,added,last_updated
                     FROM imported_metadata_files
                     WHERE media_type=?1 AND {owner_col}=?2 AND consumer=?3 AND relative_path=?4"
                ),
                params![
                    media,
                    owner_id,
                    item.consumer.clone(),
                    item.relative_path.clone()
                ],
            )
            .await?
            .next()
            .await?;
        let dest_id = if let Some(row) = existing {
            let id: i64 = row.get(0)?;
            let same = row.get::<Option<i64>>(1)? == file_id
                && row.get::<Option<i64>>(2)? == item.season_number
                && row.get::<i64>(3)? == item.file_type
                && row.get::<String>(4)? == item.extension
                && row.get::<Option<String>>(5)? == item.hash
                && row.get::<Option<String>>(6)? == item.added
                && row.get::<Option<String>>(7)? == item.last_updated;
            if same {
                report.duplicates += 1;
                id
            } else {
                report.conflicts += 1;
                continue;
            }
        } else {
            conn.execute(
                &format!(
                    "INSERT INTO imported_metadata_files(media_type,{owner_col},{file_col},season_number,consumer,file_type,relative_path,extension,hash,added,last_updated)
                     VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)"
                ),
                params![
                    media,
                    owner_id,
                    file_id,
                    item.season_number,
                    item.consumer.clone(),
                    item.file_type,
                    item.relative_path.clone(),
                    item.extension.clone(),
                    item.hash.clone(),
                    item.added.clone(),
                    item.last_updated.clone()
                ],
            )
            .await?;
            report.mapped += 1;
            conn.last_insert_rowid()
        };
        conn.execute(
            "INSERT INTO snapshot_mappings(application,fingerprint,destination_table,source_id,destination_id)
             VALUES(?1,?2,'imported_metadata_files',?3,?4) ON CONFLICT DO NOTHING",
            params![app, report.fingerprint.clone(), item.source_id, dest_id],
        )
        .await?;
    }
    Ok(())
}
