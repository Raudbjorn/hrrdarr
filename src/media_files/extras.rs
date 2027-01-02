//! Read-only, bounded companions of an active library file. No catalog mutation,
//! recursive walk or file contents are needed to inspect a title's sidecars.
pub(crate) mod inventory;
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
    let media_type = MediaDomain::parse(d.name).map_err(|_| unavailable())?;
    let recorded = inventory::read(&c, media_type, id).await?;
    drop(c);
    let mut items = match scan(&db, media_type, &root, &path, false).await {
        Ok(items) => items,
        Err(_) if !recorded.is_empty() => vec![],
        Err(e) => return Err(e),
    };
    let live: BTreeSet<_> = items.iter().map(|i| i.relative_path.clone()).collect();
    items.extend(
        recorded
            .into_iter()
            .filter(|i| !live.contains(&i.relative_path)),
    );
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

const MOVIE_UNASSOCIATED_EXTRAS: [&str; 26] = [
    "movie.nfo",
    "movie.xml",
    "poster.jpg",
    "poster.jpeg",
    "poster.png",
    "poster.tbn",
    "fanart.jpg",
    "fanart.jpeg",
    "fanart.png",
    "fanart.tbn",
    "backdrop.jpg",
    "backdrop.jpeg",
    "backdrop.png",
    "backdrop.tbn",
    "folder.jpg",
    "folder.jpeg",
    "folder.png",
    "banner.jpg",
    "banner.jpeg",
    "banner.png",
    "thumb.jpg",
    "thumb.jpeg",
    "thumb.png",
    "clearart.png",
    "logo.png",
    "clearlogo.png",
];
const MOVIE_SUBTITLE_SUBDIRS: [&str; 3] = ["subs", "subtitles", "sub"];

fn subtitle_languages_from_stem(domain: MediaDomain, stem: &str) -> Vec<String> {
    let mut tags = Vec::new();
    for part in stem.split(|c: char| !c.is_ascii_alphanumeric() && c != '-') {
        if part.is_empty() {
            continue;
        }
        if crate::languages::iso_language_id(domain, part).is_some() {
            let tag = part.to_ascii_lowercase();
            if !tags.contains(&tag) {
                tags.push(tag);
            }
        }
    }
    tags
}

pub(crate) async fn scan(
    db: &Database,
    domain: MediaDomain,
    root: &str,
    media: &str,
    movie_inventory: bool,
) -> Result<Vec<ExtraFile>> {
    let conn = db.connect().await?;
    let policy = crate::import_policy::read(&conn, domain)
        .await
        .map_err(|_| unavailable())?;
    let durable_metadata: Vec<String> = if domain == MediaDomain::Movies {
        let mut rows = conn
            .query(
                "SELECT path FROM metadata_files WHERE media_type='movies' AND retired=0 AND (media_path=?1 OR (media_path IS NULL AND owner_id=(SELECT movie_id FROM movie_files WHERE path=?1 LIMIT 1))) ORDER BY path ASC LIMIT 128",
                [media],
            )
            .await?;
        let mut out = Vec::new();
        while let Some(r) = rows.next().await? {
            out.push(r.get(0)?);
        }
        out
    } else {
        Vec::new()
    };
    drop(conn);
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
    if !movie_inventory && !tree.files.iter().any(|f| f.path == media) {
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
    if !movie_inventory && stems.contains(&prefix[..prefix.len() - 1]) {
        return Err(Error(
            StatusCode::CONFLICT,
            "extras_ambiguous",
            "More than one media file shares this name",
        ));
    }
    let mut items = Vec::new();
    let mut seen_rel = BTreeSet::new();
    for entry in &tree.files {
        if entry.path == media {
            continue;
        }
        let stem_rest = entry.name.strip_prefix(&prefix);
        let movie_unassociated = domain == MediaDomain::Movies
            && stem_rest.is_none()
            && MOVIE_UNASSOCIATED_EXTRAS.contains(&entry.name.to_ascii_lowercase().as_str());
        if stem_rest.is_none() && !movie_unassociated {
            continue;
        }
        if stem_rest.is_some()
            && entry
                .name
                .match_indices('.')
                .any(|(i, _)| stems.contains(&entry.name[..i]))
        {
            continue;
        }
        let (suffix, extension) = if let Some(rest) = stem_rest {
            rest.rsplit_once('.').unwrap_or(("", rest))
        } else {
            entry.name.rsplit_once('.').unwrap_or(("", &entry.name))
        };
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
        if !seen_rel.insert(relative_path.clone()) {
            continue;
        }
        items.push(describe(
            domain,
            relative_path,
            kind,
            suffix,
            extension,
            entry.size,
        ));
    }
    // For movies, include unassociated subtitle subdirectories (e.g. Subs/, Subtitles/)
    // and durable unretired metadata_files records beneath the movie's root folder.
    if domain == MediaDomain::Movies {
        for folder in &tree.directories {
            if !MOVIE_SUBTITLE_SUBDIRS.contains(&folder.name.to_ascii_lowercase().as_str()) {
                continue;
            }
            if let Ok(Json(sub_tree)) = fs::contents(Ok(Query(fs::FilesystemLookup {
                path: Some(format!("{}/", folder.path.trim_end_matches('/'))),
                include_files: true,
                allow_folders_without_trailing_slashes: false,
            })))
            .await
            {
                for entry in &sub_tree.files {
                    let Some((stem, extension)) = entry.name.rsplit_once('.') else {
                        continue;
                    };
                    let lower = extension.to_ascii_lowercase();
                    if kind(&lower) != Some(ExtraFileKind::Subtitle) {
                        continue;
                    }
                    let Ok(relative_path) = DiskPath::new(&entry.path)
                        .strip_prefix(root)
                        .map(|p| p.to_str())
                    else {
                        continue;
                    };
                    let Some(relative_path) = relative_path.map(str::to_owned) else {
                        continue;
                    };
                    if !seen_rel.insert(relative_path.clone()) {
                        continue;
                    }
                    items.push(ExtraFile {
                        kind: ExtraFileKind::Subtitle,
                        relative_path,
                        extension: format!(".{extension}"),
                        language_tags: subtitle_languages_from_stem(domain, stem),
                        size: entry.size,
                    });
                }
            }
        }
        let mut candidates = Vec::new();
        for meta_path in durable_metadata {
            let disk = DiskPath::new(&meta_path);
            let Ok(rel) = disk.strip_prefix(root) else {
                continue;
            };
            let Some(relative_path) = rel.to_str().map(str::to_owned) else {
                continue;
            };
            if seen_rel.contains(&relative_path) {
                continue;
            }
            let Some(parent_dir) = disk.parent().map(DiskPath::to_path_buf) else {
                continue;
            };
            let Some(file_name) = disk.file_name().and_then(|n| n.to_str()).map(str::to_owned)
            else {
                continue;
            };
            let Some((_, extension)) = file_name.rsplit_once('.') else {
                continue;
            };
            candidates.push((relative_path, extension.to_owned(), parent_dir, file_name));
        }
        if !candidates.is_empty() {
            // Keep all descriptor-relative filesystem checks off the Tokio async executor.
            let verified = tokio::task::spawn_blocking(move || {
                let mut found = Vec::with_capacity(candidates.len());
                for (relative_path, extension, parent_dir, file_name) in candidates {
                    let size = (|| -> Option<u64> {
                        let dir = crate::import::filesystem_directory(&parent_dir).ok()?;
                        let fd: std::fs::File = rustix::fs::openat(
                            &dir,
                            file_name.as_str(),
                            rustix::fs::OFlags::RDONLY
                                | rustix::fs::OFlags::NOFOLLOW
                                | rustix::fs::OFlags::NONBLOCK
                                | rustix::fs::OFlags::CLOEXEC,
                            rustix::fs::Mode::empty(),
                        )
                        .ok()?
                        .into();
                        let meta = fd.metadata().ok()?;
                        meta.is_file().then_some(meta.len())
                    })();
                    if let Some(size) = size {
                        found.push((relative_path, extension, size));
                    }
                }
                found
            })
            .await
            .map_err(|_| unavailable())?;
            for (relative_path, extension, size) in verified {
                if !seen_rel.insert(relative_path.clone()) {
                    continue;
                }
                let lower = extension.to_ascii_lowercase();
                let extra_kind = kind(&lower).unwrap_or(ExtraFileKind::Metadata);
                items.push(ExtraFile {
                    kind: extra_kind,
                    relative_path,
                    extension: format!(".{extension}"),
                    language_tags: Vec::new(),
                    size: Some(size),
                });
            }
        }
    }
    Ok(items)
}

pub(crate) fn recorded_movie_file(root: &str, path: &str) -> Option<ExtraFile> {
    let relative = DiskPath::new(path).strip_prefix(root).ok()?;
    if !DiskPath::new(root).is_absolute()
        || relative
            .components()
            .any(|c| !matches!(c, std::path::Component::Normal(_)))
    {
        return None;
    }
    let (stem, extension) = relative.file_name()?.to_str()?.rsplit_once('.')?;
    let kind = kind(&extension.to_ascii_lowercase()).unwrap_or(ExtraFileKind::Other);
    Some(describe(
        MediaDomain::Movies,
        relative.to_str()?.to_owned(),
        kind,
        stem,
        extension,
        None,
    ))
}

fn describe(
    domain: MediaDomain,
    relative_path: String,
    kind: ExtraFileKind,
    suffix: &str,
    extension: &str,
    size: Option<u64>,
) -> ExtraFile {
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
    ExtraFile {
        kind,
        relative_path,
        extension: format!(".{extension}"),
        language_tags,
        size,
    }
}
