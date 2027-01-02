//! Folder preview and reprocessing for manual import. Selected-file execution is queued
//! durably through `command::extra` (`manual_import_commands`).
use super::*;
use crate::filesystem as fs;
use std::path::Path;

/// Media files one preview lists. A download root holds many finished and leftover downloads.
const MAX_CANDIDATES: usize = 1000;
const PREVIEW_BUDGET: Duration = Duration::from_secs(7);

pub(super) async fn list(
    State(app): State<Application>,
    raw: RawQuery,
    client: Option<axum::Extension<crate::providers::RefreshClient>>,
) -> Result {
    let mut q = Selectors::new(raw)?;
    let folder = q.single("folder")?;
    let download = q.single("downloadId")?;
    let series_id = one_id(q.single("seriesId")?)?;
    let season = q
        .single("seasonNumber")?
        .map(|n| n.parse::<u32>().map(i64::from).map_err(|_| invalid()))
        .transpose()?;
    let movie_id = one_id(q.single("movieId")?)?;
    let filter = match q.single("filterExistingFiles")?.as_deref() {
        None => true,
        Some(value) if value.eq_ignore_ascii_case("true") => true,
        Some(value) if value.eq_ignore_ascii_case("false") => false,
        _ => return Err(invalid()),
    };
    q.finish()?;
    if (app.is_tv() && movie_id.is_some())
        || (!app.is_tv() && (series_id.is_some() || season.is_some()))
    {
        return Err(invalid());
    }
    let mut requested = None;
    let folders = if let Some(folder) = folder {
        BTreeSet::from([folder])
    } else if let Some(id) = &download {
        requested = Some(download_files(&app, client.as_deref(), id).await?);
        BTreeSet::new()
    } else {
        let id = series_id.or(movie_id).ok_or_else(invalid)?;
        let sql = if app.is_tv() {
            "SELECT path FROM series WHERE id=?"
        } else {
            "SELECT path FROM movies WHERE id=?"
        };
        let row = app
            .db
            .connect()
            .await?
            .query(sql, [id])
            .await?
            .next()
            .await?
            .ok_or_else(missing)?;
        BTreeSet::from([row.get(0)?])
    };
    preview(
        &app,
        folders,
        filter,
        requested,
        BTreeMap::new(),
        Narrow {
            series_id,
            season,
            movie_id,
            download,
        },
    )
    .await
}

// Only inspect a current, unambiguous receipt in this mount. Never enumerate a shared save directory.
async fn download_files(
    app: &Application,
    client: Option<&crate::providers::RefreshClient>,
    id: &str,
) -> Result<BTreeMap<String, Option<i64>>> {
    use crate::db::MediaTarget;
    if id.is_empty() || id.len() > 512 || !app.db.permits_local_imports() {
        return Err(invalid());
    }
    let hash = if matches!(id.len(), 40 | 64) && id.bytes().all(|b| b.is_ascii_hexdigit()) {
        id.to_ascii_lowercase()
    } else {
        id.to_owned()
    };
    let (provider, revision, target, remote) = {
        let c = app.db.connect().await?;
        let mut rows = c.query("SELECT r.client_id,r.tracking_revision,r.movie_id,
          (SELECT min(episode_id) FROM rss_candidate_episodes WHERE candidate_id=r.id),r.observed_hash
          FROM tracked_downloads r JOIN providers p ON p.id=r.client_id AND p.enabled=1 AND p.revision=r.tracking_revision
          JOIN provider_scopes s ON s.provider_id=p.id AND s.media_type=r.media_type
          WHERE r.media_type=?1 AND r.status='observed' AND r.observed_hash IN (?2,?3)
          AND EXISTS(SELECT 1 FROM rss_hash_claims h WHERE h.candidate_id=r.id AND h.client_id=r.client_id)
          LIMIT 2",
          libsql::params![app.media(),id,hash]).await?;
        let Some(row) = rows.next().await? else {
            return Ok(BTreeMap::new());
        };
        if rows.next().await?.is_some() {
            return Err(Failure::new(StatusCode::CONFLICT));
        }
        let target = if app.is_tv() {
            MediaTarget::Episode(row.get(3)?)
        } else {
            MediaTarget::Movie(row.get(2)?)
        };
        (
            row.get::<String>(0)?,
            row.get::<i64>(1)?,
            target,
            row.get::<String>(4)?,
        )
    };
    let observed = client
        .ok_or_else(unavailable)?
        .inspect_download(&provider, revision, &target, &remote)
        .await
        .map_err(|_| unavailable())?;
    let details = observed.details;
    if details.item.domain != app.domain || details.item.hash != remote || !details.item.completed {
        return Err(Failure::new(StatusCode::CONFLICT));
    }
    let c = app.db.connect().await?;
    let root = crate::remote_paths::resolve(
        &c,
        app.domain,
        crate::remote_paths::ResolveInput {
            host: observed.host.clone(),
            path: details.save_path.clone(),
            direction: crate::remote_paths::Direction::RemoteToLocal,
        },
    )
    .await
    .map_err(|_| invalid())?;
    if (observed.local_watch && root.output != details.save_path)
        || (root.mapping_id.is_none()
            && !crate::remote_paths::exists_unmapped(&observed.host, &root.output).await)
    {
        return Err(Failure::new(StatusCode::CONFLICT));
    }
    let mut paths = BTreeMap::new();
    for file in details.files {
        if file.priority == 0 || file.progress < 1.0 || !fs::recognized(&file.name, app.domain) {
            continue;
        }
        let path = download_path(&root.output, &file.name)?;
        if paths.insert(path, None).is_some() {
            return Err(invalid());
        }
        if paths.len() > MAX_CANDIDATES {
            return Err(too_many());
        }
    }
    Ok(paths)
}

fn download_path(root: &str, name: &str) -> Result<String> {
    if !root.starts_with('/')
        || root.starts_with("//")
        || name
            .split(['/', '\\'])
            .any(|part| matches!(part, "" | "." | "..") || part.contains(':'))
    {
        return Err(invalid());
    }
    Ok(format!(
        "{}/{}",
        root.trim_end_matches('/'),
        name.replace('\\', "/")
    ))
}

#[test]
fn preview_stays_under_the_mapped_download_root() {
    assert_eq!(
        download_path("/downloads", "show\\episode.mkv").unwrap(),
        "/downloads/show/episode.mkv"
    );
    for name in [
        "../other.mkv",
        "/other.mkv",
        "C:\\other.mkv",
        "dir\\..\\other.mkv",
    ] {
        assert!(download_path("/downloads", name).is_err());
    }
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
            "episodeIds",
            "series",
            "movie",
            "customFormats",
            "qualityWeight",
        ] {
            if let Some(value) = row.remove(key) {
                if key == "episodeIds" && !value.is_null() {
                    let ids = value.as_array().ok_or_else(invalid)?;
                    for item in ids {
                        let _ = id_field(item.clone())?;
                    }
                }
                corrections
                    .entry(path.clone())
                    .or_insert_with(Fields::new)
                    .insert(key.to_owned(), value);
            }
        }
        // These preview facts must always be recomputed from the selected file.
        for key in [
            "relativePath",
            "name",
            "size",
            "folderName",
            "rejections",
            "releaseType",
            "customFormatScore",
            "episodeFileId",
            "movieFileId",
        ] {
            row.remove(key);
        }
        if !row.is_empty() || requested.insert(path, id).is_some() {
            return Err(invalid());
        }
    }
    preview(
        &app,
        BTreeSet::new(),
        false,
        Some(requested),
        corrections,
        Narrow::default(),
    )
    .await
}

#[derive(Default)]
struct Narrow {
    download: Option<String>,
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
        if let Some(selection) = &requested {
            candidates = fs::selected_media(selection.keys().cloned().collect(), app.domain)
                .await
                .map_err(Failure::native)?;
        }
        for folder in folders {
            candidates.extend(
                fs::media_listing(&folder, app.domain)
                    .await
                    .map_err(Failure::native)?
                    .files,
            );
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
            let mut row = json!({"id":id,"path":f.path,"relativePath":f.relative_path,"name":f.name,"size":f.size_bytes,"folderName":parent,"rejections":[],"customFormats":[],"indexerFlags":0,"downloadId":narrow.download});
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
                        || row["episodeIds"]
                            .as_array()
                            .is_some_and(|ids| !ids.is_empty())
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
