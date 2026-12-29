//! Read-only, bounded companions of an active library file. No catalog mutation,
//! recursive walk or file contents are needed to inspect a title's sidecars.
use super::*;
use crate::{api::MediaDomain, filesystem as fs};
use serde::Serialize;
use std::path::Path as DiskPath;

#[derive(Serialize, ts_rs::TS, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ExtraFileKind {
    Subtitle,
    Metadata,
    Other,
}

#[derive(Serialize, ts_rs::TS)]
pub struct ExtraFile {
    pub kind: ExtraFileKind,
    pub relative_path: String,
    pub extension: String,
    pub language_tags: Vec<String>,
    pub size: Option<u64>,
}

#[derive(Serialize, ts_rs::TS)]
pub struct ExtraFileList {
    pub media_type: MediaDomain,
    pub owner_id: i64,
    pub file_id: i64,
    pub items: Vec<ExtraFile>,
}

fn unavailable() -> Error {
    Error(
        StatusCode::SERVICE_UNAVAILABLE,
        "extras_unavailable",
        "Cannot inspect extra files for this library file",
    )
}

pub(super) async fn list(
    State(db): State<Arc<Database>>,
    Extension(media): Extension<String>,
    Path(id): Path<String>,
    query: axum::extract::RawQuery,
) -> Result<Json<ExtraFileList>> {
    if query.0.is_some_and(|q| !q.is_empty()) {
        return Err(bad("Extra files accept no query parameters"));
    }
    let d = domain(&media)?;
    let id = parse_id(&id)?;
    let c = db.connect().await?;
    let row = c
        .query(
            &format!(
                "SELECT f.{},o.path,f.path FROM {} f JOIN {} o ON o.id=f.{} WHERE f.id=? AND {}",
                d.owner,
                d.table,
                d.root,
                d.owner,
                active_file_sql(d.name)
            ),
            [id],
        )
        .await?
        .next()
        .await?
        .ok_or_else(missing)?;
    let owner_id = row.get(0)?;
    let root = row.get::<String>(1)?;
    let path = row.get::<String>(2)?;
    drop(row);
    drop(c);
    let media_type = MediaDomain::parse(d.name).map_err(|_| unavailable())?;
    let items = scan(&db, media_type, &root, &path).await?;
    Ok(Json(ExtraFileList {
        media_type,
        owner_id,
        file_id: id,
        items,
    }))
}

fn kind(ext: &str) -> Option<ExtraFileKind> {
    // A companion's visibility here does not authorize a rename or deletion.
    match ext {
        "sfv" | "md5" | "cue" => Some(ExtraFileKind::Other),
        "jpg" | "jpeg" | "tbn" | "png" | "nfo" | "xml" | "metathumb" => {
            Some(ExtraFileKind::Metadata)
        }
        "srt" | "vtt" | "ssa" | "ass" | "smi" | "sub" | "idx" | "sup" | "rt" | "aqt" | "txt"
        | "utf" | "utf8" | "jss" | "psb" => Some(ExtraFileKind::Subtitle),
        _ => None,
    }
}

pub(crate) async fn scan(
    db: &Database,
    domain: MediaDomain,
    root: &str,
    media: &str,
) -> Result<Vec<ExtraFile>> {
    let policy = crate::import_policy::read(&*db.connect().await?, domain)
        .await
        .map_err(|_| unavailable())?;
    let path = DiskPath::new(media);
    if !db.permits_local_imports()
        || !DiskPath::new(root).is_absolute()
        || !path.starts_with(root)
        || path == DiskPath::new(root)
    {
        return Err(unavailable());
    }
    let parent = path
        .parent()
        .and_then(DiskPath::to_str)
        .ok_or_else(unavailable)?;
    let prefix = format!(
        "{}.",
        path.file_stem()
            .and_then(|s| s.to_str())
            .ok_or_else(unavailable)?
    );
    // A directory lookup must never fall back to the parent of a missing library root.
    let Json(tree) = fs::contents(Ok(Query(fs::FilesystemLookup {
        path: Some(format!("{}/", parent.trim_end_matches('/'))),
        include_files: true,
        allow_folders_without_trailing_slashes: false,
    })))
    .await
    .map_err(|e| {
        Error(
            e.0,
            "extras_scan_failed",
            "Could not list this media directory",
        )
    })?;
    if !tree.files.iter().any(|f| f.path == media) {
        return Err(missing());
    }
    // A longer sibling media stem owns its own companions, e.g. Film.Part2.en.srt.
    let stems: BTreeSet<_> = tree
        .files
        .iter()
        .filter(|f| {
            f.path != media && f.name.starts_with(&prefix) && fs::recognized(&f.name, domain)
        })
        .filter_map(|f| f.name.rsplit_once('.').map(|(stem, _)| stem))
        .collect();
    if stems.contains(&prefix[..prefix.len() - 1]) {
        return Err(Error(
            StatusCode::CONFLICT,
            "extras_ambiguous",
            "More than one media file shares this name",
        ));
    }
    let mut items = Vec::new();
    for entry in &tree.files {
        let Some(rest) = entry.name.strip_prefix(&prefix) else {
            continue;
        };
        if entry.path == media
            || entry
                .name
                .match_indices('.')
                .any(|(i, _)| stems.contains(&entry.name[..i]))
        {
            continue;
        }
        let (suffix, extension) = rest.rsplit_once('.').unwrap_or(("", rest));
        let lower = extension.to_ascii_lowercase();
        // Whatever the import policy brings in is listed too.
        let kind = match kind(&lower) {
            Some(kind) => kind,
            None if policy.extra_extensions().any(|e| e == lower) => ExtraFileKind::Other,
            None => continue,
        };
        let relative_path = DiskPath::new(&entry.path)
            .strip_prefix(root)
            .ok()
            .and_then(DiskPath::to_str)
            .ok_or_else(unavailable)?
            .to_owned();
        let mut language_tags = Vec::new();
        if kind == ExtraFileKind::Subtitle {
            for part in suffix.split('.') {
                if crate::languages::iso_language_id(domain, part).is_some() {
                    let tag = part.to_ascii_lowercase();
                    if !language_tags.contains(&tag) {
                        language_tags.push(tag);
                    }
                }
            }
        }
        items.push(ExtraFile {
            kind,
            relative_path,
            extension: format!(".{extension}"),
            language_tags,
            size: entry.size,
        });
    }
    Ok(items)
}
