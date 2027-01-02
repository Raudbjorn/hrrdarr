//! MoveSeries/MoveMovie, BulkMoveSeries/BulkMoveMovie and ManualImport V3 commands.
use super::*;
use crate::{import, library::moves};
use std::path::Path;
use uuid::Uuid;

async fn verify_owner_path(
    c: &Connection,
    app: &Application,
    owner_id: i64,
    source_path: Option<&str>,
) -> Result<String> {
    let sql = format!("SELECT path FROM {} WHERE id=?", app.domain.table());
    let stored: String = c
        .query(&sql, [owner_id])
        .await?
        .next()
        .await?
        .ok_or_else(missing)?
        .get(0)?;
    if let Some(expected) = source_path
        && expected.trim_end_matches('/') != stored.trim_end_matches('/')
    {
        return Err(Failure::conflict(
            "The title path changed since it was read; reload and try again",
        ));
    }
    Ok(stored)
}

pub(super) async fn start_move_one(
    app: &Application,
    body: Fields,
    fields: &mut Fields,
) -> Result<axum::response::Response> {
    let id_key = if app.is_tv() { "seriesId" } else { "movieId" };
    let owner_id = id_field(
        fields
            .remove(id_key)
            .ok_or_else(|| refuse(id_key, "Name the title to move"))?,
    )?;
    let source_path = match fields.remove("sourcePath") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) if !s.is_empty() => Some(s),
        _ => return Err(refuse("sourcePath", "sourcePath must be a path")),
    };
    let destination_path = match fields
        .remove("destinationPath")
        .or_else(|| fields.remove("path"))
    {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) if !s.is_empty() => Some(s),
        _ => return Err(refuse("destinationPath", "destinationPath must be a path")),
    };
    let destination_root = match fields.remove("destinationRootFolder") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) if !s.is_empty() => Some(s),
        _ => {
            return Err(refuse(
                "destinationRootFolder",
                "destinationRootFolder must be a path",
            ));
        }
    };
    let move_files = match fields.remove("moveFiles") {
        None | Some(Value::Null) | Some(Value::Bool(true)) => true,
        Some(Value::Bool(false)) => false,
        _ => return Err(refuse("moveFiles", "Use true or false")),
    };
    if !fields.is_empty() {
        return Err(Failure::unknown("field", fields.keys()));
    }
    let (root, folder_name) = match (destination_path, destination_root) {
        (Some(dest), _) => {
            let trimmed = dest.trim_end_matches('/');
            let (root, name) = trimmed
                .rsplit_once('/')
                .filter(|(r, n)| !r.is_empty() && !n.is_empty())
                .ok_or_else(|| refuse("destinationPath", "Invalid destination path"))?;
            (root.to_owned(), Some(name.to_owned()))
        }
        (None, Some(root)) => (root.trim_end_matches('/').to_owned(), None),
        (None, None) => {
            return Err(refuse(
                "destinationPath",
                "Provide either destinationPath or destinationRootFolder",
            ));
        }
    };
    let c = commands::connection(&app.db).await.map_err(failure)?;
    verify_owner_path(&c, app, owner_id, source_path.as_deref()).await?;
    drop(c);
    moves::change_folder(
        app.db.clone(),
        app.domain,
        vec![owner_id],
        &root,
        folder_name,
        move_files,
        None,
    )
    .await
    .map_err(|e| Failure::because(e.0, e.1, e.2, None))?;
    if !move_files {
        let c = commands::connection(&app.db).await.map_err(failure)?;
        let tx = c
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .await?;
        let response = batches::save_extra(
            &tx,
            app,
            body,
            ExtraAdmission {
                members: vec![],
                message: Some("Move admitted".into()),
            },
        )
        .await?;
        tx.commit().await?;
        return Ok(response);
    }
    record_move_batch(app, body, owner_id).await
}

pub(super) async fn start_move_bulk(
    app: &Application,
    body: Fields,
    fields: &mut Fields,
) -> Result<axum::response::Response> {
    let (list_key, id_key) = if app.is_tv() {
        ("series", "seriesId")
    } else {
        ("movies", "movieId")
    };
    let items = fields
        .remove(list_key)
        .and_then(|v| match v {
            Value::Array(items) => Some(items),
            _ => None,
        })
        .ok_or_else(|| refuse(list_key, "Provide at least one title to move"))?;
    if items.is_empty() || items.len() > 20 {
        return Err(refuse(list_key, "Move between 1 and 20 titles at once"));
    }
    let root = fields
        .remove("destinationRootFolder")
        .and_then(|v| match v {
            Value::String(s) if !s.is_empty() => Some(s),
            _ => None,
        })
        .ok_or_else(|| refuse("destinationRootFolder", "Name the destination root folder"))?;
    let root = root.trim_end_matches('/').to_owned();
    if root.is_empty() {
        return Err(refuse(
            "destinationRootFolder",
            "Name the destination root folder",
        ));
    }
    if !fields.is_empty() {
        return Err(Failure::unknown("field", fields.keys()));
    }
    let mut owners = Vec::with_capacity(items.len());
    let mut seen = BTreeSet::new();
    for item in items {
        let Value::Object(mut obj) = item else {
            return Err(refuse(list_key, "Each move item must be an object"));
        };
        let id = id_field(
            obj.remove(id_key)
                .ok_or_else(|| refuse(id_key, "Each move item needs an id"))?,
        )?;
        if !seen.insert(id) {
            return Err(refuse(id_key, "Each title can appear only once"));
        }
        let source = match obj.remove("sourcePath") {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) if !s.is_empty() => Some(s),
            _ => return Err(refuse("sourcePath", "sourcePath must be a path")),
        };
        if !obj.is_empty() {
            return Err(Failure::unknown("field", obj.keys()));
        }
        owners.push((id, source));
    }
    let c = commands::connection(&app.db).await.map_err(failure)?;
    for (id, source) in &owners {
        verify_owner_path(&c, app, *id, source.as_deref()).await?;
    }
    drop(c);
    let ids: Vec<i64> = owners.iter().map(|(id, _)| *id).collect();
    moves::change_folder(
        app.db.clone(),
        app.domain,
        ids.clone(),
        &root,
        None,
        true,
        None,
    )
    .await
    .map_err(|e| Failure::because(e.0, e.1, e.2, None))?;
    record_move_batch(app, body, ids[0]).await
}

async fn record_move_batch(
    app: &Application,
    body: Fields,
    first_owner: i64,
) -> Result<axum::response::Response> {
    let c = commands::connection(&app.db).await.map_err(failure)?;
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await?;
    let batch_raw: String = tx
        .query(
            "SELECT batch_id FROM library_moves WHERE media_type=? AND owner_id=? AND phase IN ('queued','moving','complete','attention') ORDER BY created_at DESC, rowid DESC LIMIT 1",
            params![app.media(), first_owner],
        )
        .await?
        .next()
        .await?
        .ok_or_else(unavailable)?
        .get(0)?;
    let batch_id = Uuid::parse_str(&batch_raw).map_err(|_| unavailable())?;
    let admission = ExtraAdmission {
        members: vec![ExtraMember {
            family: "move",
            id: batch_id,
            owned: true,
        }],
        message: None,
    };
    let response = batches::save_extra(&tx, app, body, admission).await?;
    tx.commit().await?;
    Ok(response)
}

struct PlannedManualImport {
    operation_id: Uuid,
    episode_ids: Vec<i64>,
}

fn parse_quality_id(value: Value) -> Result<Option<i64>> {
    match value {
        Value::Null => Ok(None),
        Value::Object(map) => {
            let id = map
                .get("quality")
                .and_then(|q| q.get("id"))
                .or_else(|| map.get("id"))
                .and_then(Value::as_i64)
                .filter(|id| *id >= 0)
                .ok_or_else(|| refuse("quality", "Invalid quality selection"))?;
            Ok(Some(id))
        }
        _ => Err(refuse("quality", "Invalid quality selection")),
    }
}

fn parse_language_ids(value: Value) -> Result<Option<Vec<i32>>> {
    match value {
        Value::Null => Ok(None),
        Value::Array(items) => {
            let mut ids = Vec::with_capacity(items.len());
            for item in items {
                let id = item
                    .get("id")
                    .and_then(Value::as_i64)
                    .and_then(|id| i32::try_from(id).ok())
                    .filter(|id| *id >= 0)
                    .ok_or_else(|| refuse("languages", "Invalid language selection"))?;
                ids.push(id);
            }
            Ok(Some(ids))
        }
        _ => Err(refuse("languages", "Invalid language selection")),
    }
}

async fn cleanup_previews(db: &Database, planned: &[PlannedManualImport]) {
    let Ok(c) = db.connect().await else {
        return;
    };
    for item in planned {
        let id = item.operation_id.to_string();
        let _ = c
            .execute(
                "DELETE FROM import_journal WHERE operation_id=?",
                [id.as_str()],
            )
            .await;
        let _ = c
            .execute("DELETE FROM operations WHERE id=?", [id.as_str()])
            .await;
    }
}

pub(super) async fn start_manual_import(
    app: &Application,
    body: Fields,
    fields: &mut Fields,
) -> Result<axum::response::Response> {
    let files = match fields.remove("files") {
        Some(Value::Array(files)) if !files.is_empty() && files.len() <= 100 => files,
        _ => return Err(refuse("files", "Provide between 1 and 100 files to import")),
    };
    let import_mode = match fields.remove("importMode") {
        None | Some(Value::Null) => "auto".to_owned(),
        Some(Value::String(m))
            if matches!(m.to_ascii_lowercase().as_str(), "auto" | "move" | "copy") =>
        {
            m.to_ascii_lowercase()
        }
        _ => return Err(refuse("importMode", "Use auto, move or copy")),
    };
    fields.remove("folder");
    fields.remove("path");
    if !fields.is_empty() {
        return Err(Failure::unknown("field", fields.keys()));
    }
    let c = commands::connection(&app.db).await.map_err(failure)?;
    let mode = match import_mode.as_str() {
        "move" => import::Mode::Move,
        "copy" => import::Mode::Copy,
        _ => {
            let policy = crate::import_policy::read(&c, app.domain)
                .await
                .map_err(Failure::native)?;
            if policy.use_hardlinks {
                import::Mode::Hardlink
            } else {
                import::Mode::Copy
            }
        }
    };

    const IGNORED_PREVIEW_FIELDS: [&str; 18] = [
        "id",
        "folderName",
        "indexerFlags",
        "releaseType",
        "episodeFileId",
        "movieFileId",
        "disableReleaseSwitching",
        "name",
        "relativePath",
        "size",
        "movie",
        "series",
        "episodes",
        "seasonNumber",
        "rejections",
        "customFormats",
        "customFormatScore",
        "qualityWeight",
    ];

    let mut prepared = Vec::with_capacity(files.len());
    let mut seen_sources = BTreeSet::new();
    let mut seen_dests = BTreeSet::new();
    for item in files {
        let Value::Object(mut obj) = item else {
            return Err(refuse("files", "Each file entry must be an object"));
        };
        let source = match obj.remove("path") {
            Some(Value::String(p)) if !p.is_empty() => p,
            _ => return Err(refuse("path", "Each file entry needs a path")),
        };
        let release_group = obj
            .remove("releaseGroup")
            .and_then(|v| v.as_str().map(str::to_owned));
        let download_id = obj
            .remove("downloadId")
            .and_then(|v| v.as_str().map(str::to_owned));
        if !seen_sources.insert(source.clone()) {
            return Err(refuse("path", "Each file path can appear only once"));
        }
        let quality_id = obj
            .remove("quality")
            .map(parse_quality_id)
            .transpose()?
            .flatten();
        let languages = obj
            .remove("languages")
            .map(parse_language_ids)
            .transpose()?
            .flatten();
        let (target, owner_folder, episode_ids) = if app.is_tv() {
            let ep_ids = if let Some(raw) = obj.remove("episodeIds") {
                id_list(raw)?
            } else if let Some(Value::Array(items)) = obj.remove("episodes") {
                let mut ids = Vec::with_capacity(items.len());
                for item in items {
                    let id = item
                        .get("id")
                        .cloned()
                        .ok_or_else(|| refuse("episodeIds", "Name at least one episode"))?;
                    ids.push(id_field(id)?);
                }
                ids
            } else {
                return Err(refuse("episodeIds", "Name at least one episode"));
            };
            if ep_ids.is_empty() || ep_ids.iter().collect::<BTreeSet<_>>().len() != ep_ids.len() {
                return Err(refuse("episodeIds", "Name distinct episodes"));
            }
            let explicit_series = match obj.remove("seriesId") {
                Some(raw) if !raw.is_null() => Some(id_field(raw)?),
                _ => obj
                    .get("series")
                    .and_then(|s| s.get("id"))
                    .cloned()
                    .map(id_field)
                    .transpose()?,
            };
            let first_owner: i64 = c
                .query("SELECT series_id FROM episodes WHERE id=?", [ep_ids[0]])
                .await?
                .next()
                .await?
                .ok_or_else(missing)?
                .get(0)?;
            let series_id = explicit_series.unwrap_or(first_owner);
            let folder: String = c
                .query("SELECT path FROM series WHERE id=?", [series_id])
                .await?
                .next()
                .await?
                .ok_or_else(missing)?
                .get(0)?;
            for &ep in &ep_ids {
                let owner: i64 = c
                    .query("SELECT series_id FROM episodes WHERE id=?", [ep])
                    .await?
                    .next()
                    .await?
                    .ok_or_else(missing)?
                    .get(0)?;
                if owner != series_id {
                    return Err(refuse(
                        "episodeIds",
                        "All episodes must belong to the chosen series",
                    ));
                }
            }
            (crate::db::MediaTarget::Episode(ep_ids[0]), folder, ep_ids)
        } else {
            let movie_id = match obj.remove("movieId") {
                Some(raw) if !raw.is_null() => id_field(raw)?,
                _ => id_field(
                    obj.get("movie")
                        .and_then(|m| m.get("id"))
                        .cloned()
                        .ok_or_else(|| refuse("movieId", "Name the movie for this file"))?,
                )?,
            };
            let folder: String = c
                .query("SELECT path FROM movies WHERE id=?", [movie_id])
                .await?
                .next()
                .await?
                .ok_or_else(missing)?
                .get(0)?;
            obj.remove("edition");
            (crate::db::MediaTarget::Movie(movie_id), folder, vec![])
        };
        for key in IGNORED_PREVIEW_FIELDS {
            obj.remove(key);
        }
        if !obj.is_empty() {
            return Err(Failure::unknown("field", obj.keys()));
        }
        let basename = Path::new(&source)
            .file_name()
            .and_then(|n| n.to_str())
            .filter(|n| !n.is_empty())
            .ok_or_else(|| refuse("path", "Invalid source file path"))?;
        let destination = format!("{}/{basename}", owner_folder.trim_end_matches('/'));
        if !seen_dests.insert(destination.clone()) {
            return Err(refuse(
                "files",
                "Two files in one manual import cannot target the same destination",
            ));
        }
        prepared.push((
            import::ExtendedManualImportRequest {
                target,
                source,
                mode,
                destination,
                quality_id,
                languages,
                episode_ids: app.is_tv().then_some(episode_ids.clone()),
                replace: false,
                release_group,
                indexer_flags: None,
                release_type: None,
                download_id,
            },
            episode_ids,
        ));
    }
    drop(c);

    let mut planned = Vec::with_capacity(prepared.len());
    for (req, episode_ids) in prepared {
        match import::preview(app.db.clone(), import::ImportInput::Extended(req)).await {
            Ok(op) => planned.push(PlannedManualImport {
                operation_id: op.id,
                episode_ids,
            }),
            Err(err) => {
                cleanup_previews(&app.db, &planned).await;
                return Err(Failure::native(err));
            }
        }
    }

    let c = commands::connection(&app.db).await.map_err(failure)?;
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await?;
    let outcome: Result<axum::response::Response> = async {
        check_capacity(&tx, planned.len() as i64).await?;
        let now = commands::now().map_err(failure)?;
        let batch_id = Uuid::new_v4();
        let mut members = Vec::with_capacity(planned.len());
        for item in &planned {
            let cmd_id = Uuid::new_v4();
            tx.execute(
                "INSERT INTO manual_import_commands(id,batch_id,operation_id,priority,status,attempts,next_attempt_at,created_at)
                 VALUES(?,?,?,1,'queued',0,?,?)",
                params![
                    cmd_id.to_string(),
                    batch_id.to_string(),
                    item.operation_id.to_string(),
                    now,
                    now
                ],
            )
            .await?;
            members.push(ExtraMember {
                family: "manual_import",
                id: cmd_id,
                owned: true,
            });
        }
        batches::save_extra(
            &tx,
            app,
            body,
            ExtraAdmission {
                members,
                message: None,
            },
        )
        .await
    }
    .await;
    match outcome {
        Ok(response) => {
            tx.commit().await?;
            Ok(response)
        }
        Err(err) => {
            let _ = tx.rollback().await;
            cleanup_previews(&app.db, &planned).await;
            Err(err)
        }
    }
}
