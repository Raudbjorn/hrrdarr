//! Remaining upstream V3 command names backed by the 21-family batch table.
mod moves;
mod state;
use super::*;
use crate::commands::series_file_delete;
use uuid::Uuid;

pub(super) const DIAGNOSTIC_MEMBER_KEY: &str = "__diagnosticMember";

pub(super) use state::{append_states, cancel, load_diagnostic_state};

pub(super) struct ExtraMember {
    pub family: &'static str,
    pub id: Uuid,
    pub owned: bool,
}

#[derive(Default)]
pub(super) struct ExtraAdmission {
    pub members: Vec<ExtraMember>,
    pub message: Option<String>,
}

#[derive(Clone, Copy)]
pub(super) enum ExtraAction {
    DeleteLogFiles,
    DeleteUpdateLogFiles,
    CleanUpRecycleBin,
    ClearExpiredCache,
    Housekeeping,
    MessagingCleanup,
    UpdateSceneMapping,
    ApplicationUpdate,
    ResetQualityDefinitions,
    Restart,
    Shutdown,
    Test,
    MoveTitle,
    BulkMoveTitles,
    ManualImport,
    DeleteSeriesFiles,
}

pub(super) fn known(
    app: &Application,
    name: &str,
) -> Option<(&'static str, &'static str, ExtraAction)> {
    use ExtraAction::*;
    const SHARED: [(&str, &str, ExtraAction); 13] = [
        ("ClearLog", "Clear Log", DeleteLogFiles),
        ("DeleteLogFiles", "Delete Log Files", DeleteLogFiles),
        (
            "DeleteUpdateLogFiles",
            "Delete Update Log Files",
            DeleteUpdateLogFiles,
        ),
        (
            "CleanUpRecycleBin",
            "Clean Up Recycle Bin",
            CleanUpRecycleBin,
        ),
        (
            "ClearExpiredCache",
            "Clear Expired Cache",
            ClearExpiredCache,
        ),
        ("Housekeeping", "Housekeeping", Housekeeping),
        ("MessagingCleanup", "Messaging Cleanup", MessagingCleanup),
        ("ApplicationUpdate", "Application Update", ApplicationUpdate),
        (
            "ResetQualityDefinitions",
            "Reset Quality Definitions",
            ResetQualityDefinitions,
        ),
        ("Restart", "Restart", Restart),
        ("Shutdown", "Shutdown", Shutdown),
        ("Test", "Test", Test),
        ("ManualImport", "Manual Import", ManualImport),
    ];
    const TV: [(&str, &str, ExtraAction); 4] = [
        (
            "UpdateSceneMapping",
            "Update Scene Mapping",
            UpdateSceneMapping,
        ),
        ("MoveSeries", "Move Series", MoveTitle),
        ("BulkMoveSeries", "Bulk Move Series", BulkMoveTitles),
        (
            "DeleteSeriesFiles",
            "Delete Series Files",
            DeleteSeriesFiles,
        ),
    ];
    const MOVIES: [(&str, &str, ExtraAction); 2] = [
        ("MoveMovie", "Move Movie", MoveTitle),
        ("BulkMoveMovie", "Bulk Move Movie", BulkMoveTitles),
    ];
    let own: &[(&str, &str, ExtraAction)] = if app.is_tv() { &TV } else { &MOVIES };
    SHARED
        .iter()
        .chain(own)
        .find(|(known, ..)| known.eq_ignore_ascii_case(name))
        .copied()
}

pub(super) fn label(name: &str) -> Option<&'static str> {
    match name {
        "RefreshSeries" => Some("Refresh Series"),
        "RefreshMovie" => Some("Refresh Movie"),
        "RescanSeries" => Some("Rescan Series"),
        "RescanMovie" => Some("Rescan Movie"),
        "SeasonSearch" => Some("Season Search"),
        "SeriesSearch" => Some("Series Search"),
        "ClearBlocklist" => Some("Clear Blocklist"),
        "ClearLog" => Some("Clear Log"),
        "DeleteLogFiles" => Some("Delete Log Files"),
        "DeleteUpdateLogFiles" => Some("Delete Update Log Files"),
        "CleanUpRecycleBin" => Some("Clean Up Recycle Bin"),
        "ClearExpiredCache" => Some("Clear Expired Cache"),
        "Housekeeping" => Some("Housekeeping"),
        "MessagingCleanup" => Some("Messaging Cleanup"),
        "UpdateSceneMapping" => Some("Update Scene Mapping"),
        "ApplicationUpdate" => Some("Application Update"),
        "ResetQualityDefinitions" => Some("Reset Quality Definitions"),
        "Restart" => Some("Restart"),
        "Shutdown" => Some("Shutdown"),
        "Test" => Some("Test"),
        "MoveSeries" => Some("Move Series"),
        "MoveMovie" => Some("Move Movie"),
        "BulkMoveSeries" => Some("Bulk Move Series"),
        "BulkMoveMovie" => Some("Bulk Move Movie"),
        "ManualImport" => Some("Manual Import"),
        "DeleteSeriesFiles" => Some("Delete Series Files"),
        _ => None,
    }
}

pub(super) fn refuse(property: &str, message: &str) -> Failure {
    Failure::because(
        StatusCode::BAD_REQUEST,
        "invalid_field",
        message,
        Some(property),
    )
}

fn require_operator(
    operator: &Option<axum::Extension<crate::host::credentials::OperatorKeyReset>>,
    action: &str,
) -> Result<()> {
    if operator.is_none() {
        return Err(Failure::because(
            StatusCode::FORBIDDEN,
            "operator_required",
            format!("Only the signed-in administrator can run {action}"),
            Some("name"),
        ));
    }
    Ok(())
}

pub(super) async fn start(
    app: &Application,
    name: &str,
    mut fields: Fields,
    operator: Option<axum::Extension<crate::host::credentials::OperatorKeyReset>>,
    control: Option<axum::Extension<crate::lifecycle::Control>>,
    checker: Option<axum::Extension<Arc<crate::diagnostics::releases::Checker>>>,
) -> Option<Result<axum::response::Response>> {
    let (canonical, _, action) = known(app, name)?;
    let mut body = fields.clone();
    body.insert("name".into(), json!(canonical));
    Some(
        dispatch(
            app,
            canonical,
            action,
            body,
            &mut fields,
            operator,
            control,
            checker,
        )
        .await,
    )
}

async fn dispatch(
    app: &Application,
    canonical: &str,
    action: ExtraAction,
    mut body: Fields,
    fields: &mut Fields,
    operator: Option<axum::Extension<crate::host::credentials::OperatorKeyReset>>,
    control: Option<axum::Extension<crate::lifecycle::Control>>,
    checker: Option<axum::Extension<Arc<crate::diagnostics::releases::Checker>>>,
) -> Result<axum::response::Response> {
    match action {
        ExtraAction::MoveTitle => return moves::start_move_one(app, body, fields).await,
        ExtraAction::BulkMoveTitles => return moves::start_move_bulk(app, body, fields).await,
        ExtraAction::ManualImport => return moves::start_manual_import(app, body, fields).await,
        ExtraAction::DeleteLogFiles
        | ExtraAction::DeleteUpdateLogFiles
        | ExtraAction::ApplicationUpdate
        | ExtraAction::Restart
        | ExtraAction::Shutdown => {
            require_operator(&operator, canonical)?;
        }
        _ => {}
    }

    let mut reset_titles = false;
    let mut series_ids = Vec::new();
    let mut requested_version = None;
    match action {
        ExtraAction::ResetQualityDefinitions => {
            if let Some(value) = fields.remove("resetTitles") {
                reset_titles = value
                    .as_bool()
                    .ok_or_else(|| refuse("resetTitles", "resetTitles must be true or false"))?;
            }
        }
        ExtraAction::DeleteSeriesFiles => {
            series_ids =
                if let Some(raw) = fields.remove("seriesId") {
                    vec![id_field(raw)?]
                } else {
                    id_list(fields.remove("seriesIds").ok_or_else(|| {
                        refuse("seriesIds", "Name the series whose files to delete")
                    })?)?
                };
        }
        ExtraAction::ApplicationUpdate => {
            if let Some(value) = fields.remove("version")
                && !value.is_null()
            {
                let v = value
                    .as_str()
                    .filter(|s| crate::diagnostics::releases::numeric(s).is_some())
                    .ok_or_else(|| refuse("version", "Expected a semantic version"))?;
                requested_version = Some(v.to_owned());
            }
        }
        ExtraAction::Test => {
            if let Some(value) = fields.remove("duration")
                && !value.is_null()
                && value.as_i64() != Some(4000)
            {
                return Err(refuse("duration", "Test duration is fixed at 4000 ms"));
            }
            body.insert("duration".into(), json!(4000));
        }
        ExtraAction::DeleteLogFiles
        | ExtraAction::DeleteUpdateLogFiles
        | ExtraAction::CleanUpRecycleBin
        | ExtraAction::ClearExpiredCache
        | ExtraAction::Housekeeping
        | ExtraAction::MessagingCleanup
        | ExtraAction::UpdateSceneMapping
        | ExtraAction::Restart
        | ExtraAction::Shutdown => {}
        ExtraAction::MoveTitle | ExtraAction::BulkMoveTitles | ExtraAction::ManualImport => {
            unreachable!()
        }
    }
    if !fields.is_empty() {
        return Err(Failure::unknown("field", fields.keys()));
    }
    if matches!(action, ExtraAction::Restart | ExtraAction::Shutdown) {
        return dispatch_lifecycle(app, matches!(action, ExtraAction::Restart), body, control)
            .await;
    }
    let mut update_message = "No installable update is available; updates are operator-managed";
    if matches!(action, ExtraAction::ApplicationUpdate) {
        if let Some(axum::Extension(checker)) = checker.filter(|c| c.enabled()) {
            checker
                .request_install(control, requested_version.as_deref())
                .await
                .map_err(|status| {
                    Failure::because(
                        status,
                        "release_unavailable",
                        "Check the signed release, version and supervisor before retrying",
                        None,
                    )
                })?;
            update_message =
                "Installation requested. Check update history after restart for the outcome.";
        } else if requested_version
            .as_deref()
            .is_some_and(|v| v != crate::diagnostics::VERSION)
        {
            return Err(Failure::conflict(
                "Requested version is not staged for installation",
            ));
        }
    }

    let pruned_disk_files = match action {
        ExtraAction::DeleteLogFiles => {
            if let Some(store) = app.db.log_store().cloned() {
                let scope = app.media().to_owned();
                tokio::task::spawn_blocking(move || {
                    store.prune_disk(crate::logging::DiskStream::Application, Some(&scope))
                })
                .await
                .map_err(|_| unavailable())?
                .map_err(|_| unavailable())?
            } else {
                0
            }
        }
        ExtraAction::DeleteUpdateLogFiles => {
            if let Some(store) = app.db.log_store().cloned() {
                tokio::task::spawn_blocking(move || {
                    store.prune_disk(crate::logging::DiskStream::Update, None)
                })
                .await
                .map_err(|_| unavailable())?
                .map_err(|_| unavailable())?
            } else {
                0
            }
        }
        _ => 0,
    };

    let c = commands::connection(&app.db).await.map_err(failure)?;
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await?;
    let now = commands::now().map_err(failure)?;
    let admission = match action {
        ExtraAction::CleanUpRecycleBin => admit_recycle(&tx, app.media(), now).await?,
        ExtraAction::ClearExpiredCache => admit_housekeeping(&tx, "clear-cache", now).await?,
        ExtraAction::Housekeeping => admit_housekeeping(&tx, "housekeeping", now).await?,
        ExtraAction::MessagingCleanup => admit_housekeeping(&tx, "trim-commands", now).await?,
        ExtraAction::UpdateSceneMapping => admit_scene(&tx, now).await?,
        ExtraAction::Test => {
            let (id, owned) = admit_diagnostic(&tx, now).await?;
            body.insert(
                DIAGNOSTIC_MEMBER_KEY.into(),
                json!([id.to_string(), i64::from(owned)]),
            );
            ExtraAdmission::default()
        }
        ExtraAction::ResetQualityDefinitions => {
            admit_quality_reset(&tx, app.media(), reset_titles, now).await?
        }
        ExtraAction::DeleteSeriesFiles => {
            let input = series_file_delete::BatchInput {
                series_ids,
                priority: Some(CommandPriority::Normal),
            };
            let members = series_file_delete::admit_batch(&tx, input, now)
                .await
                .map_err(failure)?
                .into_iter()
                .map(|(command, owned)| ExtraMember {
                    family: "series_file_delete",
                    id: command.id,
                    owned,
                })
                .collect();
            ExtraAdmission {
                members,
                message: None,
            }
        }
        ExtraAction::DeleteLogFiles => {
            let cleared_logged = tx
                .execute(
                    "UPDATE system_events SET logged=0 WHERE logged=1 AND (scope=? OR scope='system')",
                    [app.media()],
                )
                .await?;
            let cleared_visible = if canonical == "ClearLog" {
                tx.execute(
                    "UPDATE system_events SET visible=0 WHERE visible=1 AND (scope=? OR scope='system')",
                    [app.media()],
                )
                .await?
            } else {
                0
            };
            let cleared = if cleared_logged > 0 {
                cleared_logged
            } else {
                cleared_visible
            };
            let message = match (cleared, pruned_disk_files) {
                (0, 0) => "No log records to clear".into(),
                (n, 0) => format!("Cleared {n} log records"),
                (0, f) => format!("Deleted {f} log files"),
                (n, f) => format!("Cleared {n} log records and deleted {f} log files"),
            };
            ExtraAdmission {
                members: vec![ExtraMember {
                    family: "log_clear",
                    id: Uuid::new_v4(),
                    owned: false,
                }],
                message: Some(message),
            }
        }
        ExtraAction::DeleteUpdateLogFiles => {
            let cleared = tx
                .execute("UPDATE system_versions SET logged=0 WHERE logged=1", ())
                .await?;
            let message = match (cleared, pruned_disk_files) {
                (0, 0) => "No update log records to clear".into(),
                (n, 0) => format!("Cleared {n} update log records"),
                (0, f) => format!("Deleted {f} update log files"),
                (n, f) => {
                    format!("Cleared {n} update log records and deleted {f} update log files")
                }
            };
            ExtraAdmission {
                members: vec![ExtraMember {
                    family: "log_clear",
                    id: Uuid::new_v4(),
                    owned: false,
                }],
                message: Some(message),
            }
        }
        ExtraAction::ApplicationUpdate => ExtraAdmission {
            members: vec![ExtraMember {
                family: "update_install",
                id: Uuid::new_v4(),
                owned: false,
            }],
            message: Some(update_message.into()),
        },
        ExtraAction::Restart
        | ExtraAction::Shutdown
        | ExtraAction::MoveTitle
        | ExtraAction::BulkMoveTitles
        | ExtraAction::ManualImport => {
            unreachable!()
        }
    };
    let mut response = batches::save_extra(&tx, app, body, admission).await?;
    tx.commit().await?;
    if canonical == "ClearLog"
        && let Some(store) = app.db.log_store()
    {
        let _ = store.clear_entries(Some(app.media()));
    }
    if matches!(
        action,
        ExtraAction::DeleteLogFiles | ExtraAction::DeleteUpdateLogFiles
    ) {
        response
            .extensions_mut()
            .insert(crate::logging::SuppressDiskHttpLog);
    }
    Ok(response)
}

async fn dispatch_lifecycle(
    app: &Application,
    restart: bool,
    body: Fields,
    control: Option<axum::Extension<crate::lifecycle::Control>>,
) -> Result<axum::response::Response> {
    let c = app.db.connect().await?;
    let (status, Json(accepted)) = if restart {
        crate::lifecycle::restart(control, RawQuery(None)).await
    } else {
        crate::lifecycle::shutdown(control, RawQuery(None)).await
    };
    if !status.is_success() || !accepted {
        return Err(match status {
            StatusCode::CONFLICT => {
                Failure::conflict("A restart or shutdown is already in progress")
            }
            StatusCode::SERVICE_UNAVAILABLE => Failure::because(
                StatusCode::SERVICE_UNAVAILABLE,
                "lifecycle_unavailable",
                if restart {
                    "Restart requires a supervised process"
                } else {
                    "Process control is unavailable"
                },
                None,
            ),
            other => Failure::new(other),
        });
    }
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await?;
    let response = batches::save_extra(
        &tx,
        app,
        body,
        ExtraAdmission {
            members: vec![],
            message: Some(if restart {
                "Restart requested".into()
            } else {
                "Shutdown requested".into()
            }),
        },
    )
    .await?;
    tx.commit().await?;
    Ok(response)
}

async fn admit_diagnostic(tx: &Connection, now: i64) -> Result<(Uuid, bool)> {
    if let Some(row) = tx
        .query(
            "SELECT id FROM diagnostic_commands WHERE completed_at IS NULL AND name='diagnostic' LIMIT 1",
            (),
        )
        .await?
        .next()
        .await?
    {
        let id = Uuid::parse_str(&row.get::<String>(0)?).map_err(|_| unavailable())?;
        return Ok((id, false));
    }
    check_capacity(tx, 1).await?;
    let id = Uuid::new_v4();
    if tx
        .execute(
            "INSERT INTO diagnostic_commands(id,name,priority,created_at)
             SELECT ?,'diagnostic',0,? WHERE NOT EXISTS
                (SELECT 1 FROM diagnostic_commands WHERE completed_at IS NULL)",
            params![id.to_string(), now],
        )
        .await?
        != 1
    {
        return Err(Failure::conflict(
            "Another diagnostic command is already active; try again once it finishes",
        ));
    }
    Ok((id, true))
}

pub(super) async fn check_capacity(tx: &Connection, needed: i64) -> Result<()> {
    let count = commands::command_capacity(tx).await.map_err(failure)?;
    if count + needed > commands::MAX_COMMANDS {
        return Err(Failure::because(
            StatusCode::TOO_MANY_REQUESTS,
            "command_history_full",
            "Too many commands are waiting; try again later",
            None,
        ));
    }
    Ok(())
}

async fn admit_recycle(tx: &Connection, media: &str, now: i64) -> Result<ExtraAdmission> {
    if let Some(row) = tx
        .query(
            "SELECT id FROM recycle_bin_cleanup_commands WHERE media_type=? AND status IN ('queued','running','retry_wait') LIMIT 1",
            [media],
        )
        .await?
        .next()
        .await?
    {
        let id = Uuid::parse_str(&row.get::<String>(0)?).map_err(|_| unavailable())?;
        return Ok(ExtraAdmission {
            members: vec![ExtraMember {
                family: "recycle",
                id,
                owned: false,
            }],
            message: None,
        });
    }
    check_capacity(tx, 1).await?;
    let id = Uuid::new_v4();
    tx.execute(
        "INSERT INTO recycle_bin_cleanup_commands(id,name,media_type,origin,priority,status,attempts,next_attempt_at,created_at)
         VALUES(?,'clean_up_recycle_bin',?,'manual',0,'queued',0,?,?)",
        params![id.to_string(), media, now, now],
    )
    .await?;
    Ok(ExtraAdmission {
        members: vec![ExtraMember {
            family: "recycle",
            id,
            owned: true,
        }],
        message: None,
    })
}

async fn admit_housekeeping(tx: &Connection, task: &str, now: i64) -> Result<ExtraAdmission> {
    if let Some(row) = tx
        .query(
            "SELECT id FROM system_task_passes WHERE task=? AND completed_at IS NULL LIMIT 1",
            [task],
        )
        .await?
        .next()
        .await?
    {
        let id = Uuid::parse_str(&row.get::<String>(0)?).map_err(|_| unavailable())?;
        return Ok(ExtraAdmission {
            members: vec![ExtraMember {
                family: "housekeeping",
                id,
                owned: false,
            }],
            message: None,
        });
    }
    let id = commands::housekeeping::enqueue(tx, task, now)
        .await
        .map_err(failure)?;
    Ok(ExtraAdmission {
        members: vec![ExtraMember {
            family: "housekeeping",
            id,
            owned: true,
        }],
        message: None,
    })
}

async fn admit_scene(tx: &Connection, now: i64) -> Result<ExtraAdmission> {
    let mut rows = tx
        .query(
            "SELECT series_id,running,next_run_at FROM scene_refresh_schedules WHERE tvdb_id IS NOT NULL ORDER BY series_id LIMIT 1024",
            (),
        )
        .await?;
    let mut targets = Vec::new();
    while let Some(row) = rows.next().await? {
        targets.push((
            row.get::<i64>(0)?,
            row.get::<i64>(1)? != 0,
            row.get::<Option<i64>>(2)?,
        ));
    }
    drop(rows);
    if targets.is_empty() {
        return Ok(ExtraAdmission {
            members: vec![],
            message: Some("No series has scene mapping refresh enabled".into()),
        });
    }
    let mut members = Vec::new();
    for (series_id, running, next_run_at) in targets {
        let task = format!("scene-{series_id}");
        if let Some(row) = tx
            .query(
                "SELECT id FROM system_task_passes WHERE task=? AND completed_at IS NULL LIMIT 1",
                [task.as_str()],
            )
            .await?
            .next()
            .await?
        {
            let id = Uuid::parse_str(&row.get::<String>(0)?).map_err(|_| unavailable())?;
            members.push(ExtraMember {
                family: "scene",
                id,
                owned: false,
            });
            continue;
        }
        if !running
            && tx
                .execute(
                    "UPDATE scene_refresh_schedules SET next_run_at=? WHERE series_id=? AND tvdb_id IS NOT NULL AND running=0",
                    params![now, series_id],
                )
                .await?
                == 1
        {
            let id = Uuid::new_v4();
            tx.execute(
                "INSERT INTO system_task_passes(id,task,status,created_at,next_run_at) VALUES(?,?,'queued',?,?)",
                params![id.to_string(), task, now, next_run_at],
            )
            .await?;
            members.push(ExtraMember {
                family: "scene",
                id,
                owned: true,
            });
        }
    }
    Ok(ExtraAdmission {
        members,
        message: None,
    })
}

async fn admit_quality_reset(
    tx: &Connection,
    media: &str,
    reset_titles: bool,
    now: i64,
) -> Result<ExtraAdmission> {
    if let Some(row) = tx
        .query(
            "SELECT id,reset_titles FROM quality_reset_commands WHERE media_type=? AND status IN ('queued','running','retry_wait') LIMIT 1",
            [media],
        )
        .await?
        .next()
        .await?
    {
        let existing_titles = row.get::<i64>(1)? == 1;
        if existing_titles != reset_titles {
            return Err(Failure::conflict(
                "A quality definition reset with different title settings is already queued",
            ));
        }
        let id = Uuid::parse_str(&row.get::<String>(0)?).map_err(|_| unavailable())?;
        return Ok(ExtraAdmission {
            members: vec![ExtraMember {
                family: "quality_reset",
                id,
                owned: false,
            }],
            message: None,
        });
    }
    check_capacity(tx, 1).await?;
    let id = Uuid::new_v4();
    tx.execute(
        "INSERT INTO quality_reset_commands(id,media_type,reset_titles,priority,status,attempts,next_attempt_at,created_at)
         VALUES(?,?,?,0,'queued',0,?,?)",
        params![id.to_string(), media, i64::from(reset_titles), now, now],
    )
    .await?;
    Ok(ExtraAdmission {
        members: vec![ExtraMember {
            family: "quality_reset",
            id,
            owned: true,
        }],
        message: None,
    })
}
