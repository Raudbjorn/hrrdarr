//! Folder preview and path-only reprocessing. These do not create native
//! journal entries or authorize transfers. A preview ID never selects a file.
use super::*;
use crate::filesystem as fs;
use std::path::Path;

/// Media files one preview lists. A download root holds many finished and leftover downloads.
const MAX_CANDIDATES: usize = 1000;
const PREVIEW_BUDGET: Duration = Duration::from_secs(7);

pub(super) async fn list(State(app): State<Application>, raw: RawQuery) -> Result {
    let mut q = Selectors::new(raw)?;
    let folder = q.single("folder")?;
    let download = q.single("downloadId")?;
    q.single("seriesId")?;
    q.single("seasonNumber")?;
    q.single("movieId")?;
    let filter = match q.single("filterExistingFiles")?.as_deref() {
        None => true,
        Some(value) if value.eq_ignore_ascii_case("true") => true,
        Some(value) if value.eq_ignore_ascii_case("false") => false,
        _ => return Err(invalid()),
    };
    q.finish()?;
    let Some(folder) = folder else {
        if download.is_some() {
            return preview(&app, BTreeSet::new(), filter, None, BTreeMap::new()).await;
        }
        return Err(invalid());
    };
    preview(
        &app,
        BTreeSet::from([folder]),
        filter,
        None,
        BTreeMap::new(),
    )
    .await
}

pub(super) async fn reprocess(
    State(app): State<Application>,
    raw: RawQuery,
    input: std::result::Result<Json<Vec<Fields>>, axum::extract::rejection::JsonRejection>,
) -> Result {
    Selectors::new(raw)?.finish()?;
    let Json(rows) = input.map_err(Failure::json)?;
    if rows.is_empty() {
        return Err(invalid());
    }
    if rows.len() > MAX_CANDIDATES {
        return Err(too_many());
    }
    let mut requested = BTreeMap::new();
    let mut corrections = BTreeMap::new();
    let mut folders = BTreeSet::new();
    for mut row in rows {
        let id = row.remove("id").map(id_field).transpose()?;
        let path = row
            .remove("path")
            .and_then(|v| v.as_str().map(str::to_owned))
            .ok_or_else(invalid)?;
        for key in [
            "quality",
            "languages",
            "releaseGroup",
            "indexerFlags",
            "downloadId",
            "seriesId",
            "seasonNumber",
            "movieId",
            "episodes",
            "series",
            "movie",
            "customFormats",
            "qualityWeight",
        ] {
            if let Some(value) = row.remove(key) {
                corrections
                    .entry(path.clone())
                    .or_insert_with(Fields::new)
                    .insert(key.to_owned(), value);
            }
        }
        let parent = Path::new(&path)
            .parent()
            .and_then(|p| p.to_str())
            .ok_or_else(invalid)?;
        folders.insert(parent.to_owned());
        if !row.is_empty() || requested.insert(path, id).is_some() {
            return Err(invalid());
        }
    }
    preview(&app, folders, false, Some(requested), corrections).await
}

fn too_many() -> Failure {
    Failure::because(
        StatusCode::PAYLOAD_TOO_LARGE,
        "manual_import_limit",
        format!("More than {MAX_CANDIDATES} media files under this folder; choose a subfolder"),
        None,
    )
}

async fn preview(
    app: &Application,
    folders: BTreeSet<String>,
    filter: bool,
    requested: Option<BTreeMap<String, Option<i64>>>,
    corrections: BTreeMap<String, Fields>,
) -> Result {
    if !app.db.permits_local_imports() {
        return Err(unavailable());
    }
    let job = async {
        let mut candidates = Vec::new();
        for folder in folders {
            let tree = fs::media_listing(&folder, app.domain)
                .await
                .map_err(Failure::native)?;
            // Recursive scans overlap when the selection includes a parent and a child.
            candidates.extend(tree.files.into_iter().filter(|f| {
                requested.as_ref().is_none_or(|r| {
                    r.contains_key(&f.path)
                        && Path::new(&f.path).parent() == Some(Path::new(&folder))
                })
            }));
        }
        if requested
            .as_ref()
            .is_some_and(|r| r.len() != candidates.len())
        {
            return Err(missing());
        }
        if candidates.len() > MAX_CANDIDATES {
            return Err(too_many());
        }
        let domain = files::domain(app.media()).map_err(|_| unavailable())?;
        let c = app.db.connect().await?;
        let diagnostics = parse::Diagnostics::load(app).await?;
        let mut seen = BTreeSet::new();
        let mut out = Output::default();
        for f in candidates {
            let id = browse::snapshot_id(&f.path, &mut seen)?;
            if requested
                .as_ref()
                .and_then(|r| r.get(&f.path))
                .copied()
                .flatten()
                .is_some_and(|n| n != i64::from(id))
            {
                return Err(invalid());
            }
            let linked = files::fetch(
                &c,
                domain,
                "f.path=?",
                vec![Sql::Text(f.path.clone())],
                2,
                0,
            )
            .await
            .map_err(|_| unavailable())?;
            if filter && !linked.is_empty() {
                continue;
            }
            let path = Path::new(&f.path);
            let title = path
                .file_stem()
                .and_then(|s| s.to_str())
                .ok_or_else(invalid)?;
            let parent = path
                .parent()
                .and_then(|p| p.file_name())
                .and_then(|s| s.to_str());
            let parsed = diagnostics.title(app, title.to_owned()).await?;
            let info = if app.is_tv() {
                "parsedEpisodeInfo"
            } else {
                "parsedMovieInfo"
            };
            let mut row = json!({"id":id,"path":f.path,"relativePath":f.relative_path,"name":f.name,"size":f.size_bytes,"folderName":parent,"rejections":[],"customFormats":[],"indexerFlags":0,"downloadId":null});
            row["languages"] = parsed[info]["languages"].clone();
            if row["languages"].is_null() {
                row["languages"] = json!([]);
            }
            row["releaseGroup"] = parsed[info]["releaseGroup"].clone();
            if !app.is_tv() {
                row["qualityWeight"] = parsed[info]["quality"]["weight"].clone();
                if row["qualityWeight"].is_null() {
                    row["qualityWeight"] = json!(0);
                }
            }
            let matched = if app.is_tv() {
                row["series"] = parsed["series"].clone();
                row["episodes"] = parsed["episodes"].clone();
                row["quality"] = parsed["parsedEpisodeInfo"]["quality"].clone();
                row["seasonNumber"] = parsed["parsedEpisodeInfo"]["seasonNumber"].clone();
                row["releaseType"] = parsed["parsedEpisodeInfo"]["releaseType"].clone();
                row["episodes"]
                    .as_array()
                    .is_some_and(|episodes| !episodes.is_empty())
            } else {
                row["movie"] = parsed["movie"].clone();
                row["quality"] = parsed["parsedMovieInfo"]["quality"].clone();
                !row["movie"].is_null()
            };
            if !linked.is_empty() {
                row["rejections"] =
                    json!([{"reason":"File already belongs to the library","type":"permanent"}]);
            } else if !matched {
                row["rejections"] =
                    json!([{"reason":"No unambiguous library match","type":"permanent"}]);
            }
            if let Some(fix) = corrections.get(&f.path) {
                for (key, value) in fix {
                    row[key] = value.clone();
                }
            }
            out.push_bounded(row, MAX_CANDIDATES)?;
        }
        out.finish(None)
    };
    tokio::time::timeout(PREVIEW_BUDGET, job)
        .await
        .map_err(|_| {
            Failure::because(
                StatusCode::SERVICE_UNAVAILABLE,
                "manual_import_timeout",
                "Reading this folder took too long; choose a subfolder",
                None,
            )
        })?
}
