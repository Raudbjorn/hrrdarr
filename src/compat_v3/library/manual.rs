//! Folder preview and selected-file import. A preview reprocesses paths and does
//! not transfer them. `import_files` copies or moves files the client already matched.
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
    let series_id = one_id(q.single("seriesId")?)?;
    let season = one_id(q.single("seasonNumber")?)?;
    let movie_id = one_id(q.single("movieId")?)?;
    let filter = match q.single("filterExistingFiles")?.as_deref() {
        None => true,
        Some(value) if value.eq_ignore_ascii_case("true") => true,
        Some(value) if value.eq_ignore_ascii_case("false") => false,
        _ => return Err(invalid()),
    };
    q.finish()?;
    let Some(folder) = folder else {
        if download.is_some() {
            return preview(
                &app,
                BTreeSet::new(),
                filter,
                None,
                BTreeMap::new(),
                Narrow::default(),
            )
            .await;
        }
        return Err(invalid());
    };
    preview(
        &app,
        BTreeSet::from([folder]),
        filter,
        None,
        BTreeMap::new(),
        Narrow {
            series_id,
            season,
            movie_id,
        },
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
    preview(
        &app,
        folders,
        false,
        Some(requested),
        corrections,
        Narrow::default(),
    )
    .await
}

/// Copy or move files the client already matched. A folder scan remains the path with no target.
pub(super) async fn import_files(app: &Application, files: &[Value], copy: bool) -> Result<usize> {
    if files.is_empty() {
        return Err(invalid());
    }
    let c = app.db.connect().await.map_err(|_| unavailable())?;
    let mode = if copy {
        crate::import::Mode::Copy
    } else {
        crate::import::Mode::Move
    };
    for file in files {
        let source = file
            .get("path")
            .and_then(Value::as_str)
            .ok_or_else(invalid)?
            .to_owned();
        let target = if app.is_tv() {
            let id = file
                .get("episodeIds")
                .and_then(Value::as_array)
                .and_then(|ids| ids.first())
                .and_then(Value::as_i64)
                .or_else(|| file.pointer("/episodes/0/id").and_then(Value::as_i64))
                .ok_or_else(|| refuse_target("episodeIds"))?;
            crate::db::MediaTarget::Episode(id)
        } else {
            let id = file
                .get("movieId")
                .and_then(Value::as_i64)
                .or_else(|| file.pointer("/movie/id").and_then(Value::as_i64))
                .ok_or_else(|| refuse_target("movieId"))?;
            crate::db::MediaTarget::Movie(id)
        };
        let folder: String = match &target {
            crate::db::MediaTarget::Episode(id) => c
                .query(
                    "SELECT s.path FROM episodes e JOIN series s ON s.id=e.series_id WHERE e.id=?",
                    [*id],
                )
                .await
                .map_err(|_| unavailable())?
                .next()
                .await
                .map_err(|_| unavailable())?
                .ok_or_else(missing)?
                .get(0)
                .map_err(|_| unavailable())?,
            crate::db::MediaTarget::Movie(id) => c
                .query("SELECT path FROM movies WHERE id=?", [*id])
                .await
                .map_err(|_| unavailable())?
                .next()
                .await
                .map_err(|_| unavailable())?
                .ok_or_else(missing)?
                .get(0)
                .map_err(|_| unavailable())?,
        };
        let name = Path::new(&source)
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(invalid)?;
        let destination = Path::new(&folder)
            .join(name)
            .to_str()
            .ok_or_else(invalid)?
            .to_owned();
        let operation = crate::import::preview(
            app.db.clone(),
            crate::import::ImportInput::Typed(crate::import::ManualImportRequest {
                quality_id: file.pointer("/quality/id").and_then(Value::as_i64),
                languages: None,
                target,
                source,
                mode,
                destination,
            }),
        )
        .await
        .map_err(Failure::native)?;
        crate::import::execute(app.db.clone(), &operation.id.to_string())
            .await
            .map_err(Failure::native)?;
    }
    Ok(files.len())
}

#[derive(Default)]
struct Narrow {
    series_id: Option<i64>,
    season: Option<i64>,
    movie_id: Option<i64>,
}

fn one_id(value: Option<String>) -> Result<Option<i64>> {
    Ok(match value {
        None => None,
        Some(raw) => Some(i64::from(positive(&raw)?)),
    })
}

fn refuse_target(property: &str) -> Failure {
    Failure::because(
        StatusCode::BAD_REQUEST,
        "invalid_field",
        "Name the episode or movie this file belongs to",
        Some(property),
    )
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
    narrow: Narrow,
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
                let weight = match parsed[info]["quality"]["id"].as_i64() {
                    Some(id) => c
                        .query(
                            "SELECT weight FROM quality_definitions WHERE media_type=?1 AND quality_id=?2",
                            libsql::params![app.media(), id],
                        )
                        .await
                        .map_err(|_| unavailable())?
                        .next()
                        .await
                        .map_err(|_| unavailable())?
                        .map(|row| row.get::<i64>(0))
                        .transpose()
                        .map_err(|_| unavailable())?
                        .unwrap_or(0),
                    None => 0,
                };
                row["qualityWeight"] = json!(weight);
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
                let supplied = if app.is_tv() {
                    row["episodes"]
                        .as_array()
                        .is_some_and(|episodes| !episodes.is_empty())
                        || row.get("seriesId").is_some()
                } else {
                    !row["movie"].is_null() || row.get("movieId").is_some()
                };
                if supplied && linked.is_empty() {
                    row["rejections"] = json!([]);
                }
            }
            if narrow
                .series_id
                .is_some_and(|id| row["series"]["id"].as_i64() != Some(id))
                || narrow
                    .season
                    .is_some_and(|season| row["seasonNumber"].as_i64() != Some(season))
                || narrow
                    .movie_id
                    .is_some_and(|id| row["movie"]["id"].as_i64() != Some(id))
            {
                continue;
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
