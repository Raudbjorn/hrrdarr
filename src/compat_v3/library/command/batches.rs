//! V3 command names that start any number of native commands, including none.
use super::*;
use crate::{
    commands::{
        compat::{self, Admission, State},
        downloaded_scan::ScanMode,
    },
    diagnostics::releases::Checker,
    providers::RefreshClient,
    wanted::WantedKind,
};

const RETENTION_SECONDS: i64 = 7 * 24 * 60 * 60;
const MAX_BATCHES: i64 = 1024;

#[derive(Clone, Copy)]
enum Action {
    Titles,
    Wanted(WantedKind),
    Rss,
    Downloads,
    Lists,
    Rename,
    RenameFiles,
    Scan,
    Collections,
    Backup,
    Health,
    ReleaseCheck,
    Housekeeping,
    ClearBlocklist,
    Move,
}

/// Canonical name, label and action of the names this module answers for.
fn known(app: &Application, name: &str) -> Option<(&'static str, &'static str, Action)> {
    use Action::*;
    const SHARED: [(&str, &str, Action); 11] = [
        ("RssSync", "RSS Sync", Rss),
        (
            "RefreshMonitoredDownloads",
            "Refresh Monitored Downloads",
            Downloads,
        ),
        ("ImportListSync", "Import List Sync", Lists),
        ("RenameFiles", "Rename Files", RenameFiles),
        ("Backup", "Backup", Backup),
        ("CheckHealth", "Check Health", Health),
        (
            "ApplicationUpdateCheck",
            "Application Update Check",
            ReleaseCheck,
        ),
        (
            "ApplicationCheckUpdate",
            "Application Update Check",
            ReleaseCheck,
        ),
        (
            "ProcessMonitoredDownloads",
            "Process Monitored Downloads",
            Downloads,
        ),
        ("Housekeeping", "Housekeeping", Housekeeping),
        ("ClearBlocklist", "Clear Blocklist", ClearBlocklist),
    ];
    const TV: [(&str, &str, Action); 6] = [
        ("EpisodeSearch", "Episode Search", Titles),
        (
            "MissingEpisodeSearch",
            "Missing Episode Search",
            Wanted(WantedKind::Missing),
        ),
        (
            "CutoffUnmetEpisodeSearch",
            "Cutoff Unmet Episode Search",
            Wanted(WantedKind::Cutoff),
        ),
        ("RenameSeries", "Rename Series", Rename),
        ("DownloadedEpisodesScan", "Downloaded Episodes Scan", Scan),
        ("ManualImport", "Manual Import", Scan),
    ];
    const MOVIES: [(&str, &str, Action); 8] = [
        ("MoviesSearch", "Movies Search", Titles),
        (
            "MissingMoviesSearch",
            "Missing Movies Search",
            Wanted(WantedKind::Missing),
        ),
        (
            "CutoffUnmetMoviesSearch",
            "Cutoff Unmet Movies Search",
            Wanted(WantedKind::Cutoff),
        ),
        ("RenameMovie", "Rename Movie", Rename),
        ("DownloadedMoviesScan", "Downloaded Movies Scan", Scan),
        ("ManualImport", "Manual Import", Scan),
        ("RefreshCollections", "Refresh Collections", Collections),
        ("MoveMovie", "Move Movie", Move),
    ];
    let own: &[(&str, &str, Action)] = if app.is_tv() { &TV } else { &MOVIES };
    SHARED
        .iter()
        .chain(own)
        .find(|(known, ..)| known.eq_ignore_ascii_case(name))
        .copied()
}

fn refuse(property: &str, message: &str) -> Failure {
    Failure::because(
        StatusCode::BAD_REQUEST,
        "invalid_field",
        message,
        Some(property),
    )
}
fn required_ids(fields: &mut Fields, key: &str) -> Result<Vec<i64>> {
    let ids = id_list(
        fields
            .remove(key)
            .ok_or_else(|| refuse(key, "Name at least one title"))?,
    )?;
    if ids.is_empty() || ids.iter().collect::<BTreeSet<_>>().len() != ids.len() {
        return Err(refuse(key, "Name at least one title, each only once"));
    }
    Ok(ids)
}

/// `None` leaves the name to the other command families.
pub(super) async fn start(
    app: &Application,
    name: &str,
    mut fields: Fields,
    client: Option<axum::Extension<RefreshClient>>,
    checker: Option<axum::Extension<Arc<Checker>>>,
) -> Option<Result<axum::response::Response>> {
    let (name, _, action) = known(app, name)?;
    let mut body = fields.clone();
    body.insert("name".into(), json!(name));
    Some(admit(app, action, body, &mut fields, client, checker).await)
}

async fn admit(
    app: &Application,
    action: Action,
    body: Fields,
    fields: &mut Fields,
    client: Option<axum::Extension<RefreshClient>>,
    checker: Option<axum::Extension<Arc<Checker>>>,
) -> Result<axum::response::Response> {
    let ids = if app.is_tv() {
        "episodeIds"
    } else {
        "movieIds"
    };
    let owner = if app.is_tv() { "seriesId" } else { "movieId" };
    let owners = if app.is_tv() { "seriesIds" } else { "movieIds" };
    // Read every field before the transaction, so an unsupported one starts nothing.
    let mut titles = vec![];
    let mut series = None;
    let mut files = None;
    let mut path = String::new();
    let mut mode = ScanMode::Auto;
    match action {
        Action::Titles => titles = required_ids(fields, ids)?,
        Action::Wanted(_) => {
            // Both applications only ever search monitored titles in bulk.
            if fields.remove("monitored").is_some_and(|flag| flag != true) {
                return Err(refuse("monitored", "Only monitored titles can be searched"));
            }
            if app.is_tv() {
                series = fields
                    .remove("seriesId")
                    .filter(|id| !id.is_null())
                    .map(id_field)
                    .transpose()?;
            }
        }
        Action::Rename => titles = required_ids(fields, owners)?,
        Action::RenameFiles => {
            let id = fields
                .remove(owner)
                .ok_or_else(|| refuse(owner, "Name the title these files belong to"))?;
            titles = vec![id_field(id)?];
            files = Some(required_ids(fields, "files")?);
        }
        Action::Scan => {
            if body.get("name").and_then(Value::as_str) == Some("ManualImport")
                && fields.get("files").and_then(Value::as_array).is_some()
            {
                let Value::Array(files) = fields.remove("files").unwrap_or(Value::Null) else {
                    return Err(invalid());
                };
                let copy = matches!(fields.remove("importMode"), Some(Value::String(mode)) if mode.eq_ignore_ascii_case("copy"));
                fields.remove("folder");
                fields.remove("path");
                if !fields.is_empty() {
                    return Err(Failure::unknown("field", fields.keys()));
                }
                let imported = super::super::manual::import_files(app, &files, copy).await?;
                let c = commands::connection(&app.db).await.map_err(failure)?;
                let tx = c
                    .transaction_with_behavior(TransactionBehavior::Immediate)
                    .await?;
                let response = save(
                    &tx,
                    app,
                    body,
                    Admission {
                        message: Some(format!("Imported {imported} files")),
                        ..Admission::default()
                    },
                )
                .await?;
                tx.commit().await?;
                return Ok(response);
            }
            if fields.get("path").is_none() {
                if let Some(folder) = fields.remove("folder") {
                    fields.insert("path".into(), folder);
                } else if let Some(file) = fields
                    .get("files")
                    .and_then(Value::as_array)
                    .and_then(|files| files.first())
                    .and_then(|file| file.get("path"))
                    .cloned()
                {
                    fields.insert("path".into(), file);
                }
                fields.remove("files");
            }
            path = match fields.remove("path") {
                Some(Value::String(path)) if !path.is_empty() => path,
                _ => return Err(refuse("path", "Name the folder or file to import")),
            };
            mode = match fields.remove("importMode") {
                None | Some(Value::Null) => ScanMode::Auto,
                Some(Value::String(mode)) => match mode.to_ascii_lowercase().as_str() {
                    "auto" => ScanMode::Auto,
                    "move" => ScanMode::Move,
                    "copy" => ScanMode::Copy,
                    _ => return Err(refuse("importMode", "Use auto, move or copy")),
                },
                Some(_) => return Err(refuse("importMode", "Use auto, move or copy")),
            };
        }
        // The whole refresh covers any selection.
        Action::Collections => {
            fields.remove("collectionIds");
        }
        Action::Rss
        | Action::Downloads
        | Action::Lists
        | Action::Backup
        | Action::Health
        | Action::ReleaseCheck
        | Action::Housekeeping
        | Action::ClearBlocklist => {}
        Action::Move => {
            let id = id_field(
                fields
                    .remove("movieId")
                    .ok_or_else(|| refuse("movieId", "Name the movie"))?,
            )?;
            let destination = match fields
                .remove("destinationPath")
                .or_else(|| fields.remove("path"))
            {
                Some(Value::String(path)) if !path.is_empty() => path,
                _ => return Err(refuse("destinationPath", "Name the destination folder")),
            };
            fields.remove("sourcePath");
            fields.remove("destinationRootFolder");
            let move_files = match fields.remove("moveFiles") {
                None | Some(Value::Null) | Some(Value::Bool(true)) => true,
                Some(Value::Bool(false)) => false,
                _ => return Err(refuse("moveFiles", "Use true or false")),
            };
            if !fields.is_empty() {
                return Err(Failure::unknown("field", fields.keys()));
            }
            let (root, name) = destination.rsplit_once('/').ok_or_else(|| {
                refuse("destinationPath", "Name a folder inside a configured root")
            })?;
            // ponytail: the V3 command records the admission, not the worker's
            // later file transfer. A library-move family can track that phase.
            crate::library::moves::change_folder(
                app.db.clone(),
                app.domain,
                vec![id],
                root,
                Some(name.to_owned()),
                move_files,
            )
            .await
            .map_err(|error| {
                Failure::because(error.0, error.1, error.2, Some("destinationPath"))
            })?;
            let c = commands::connection(&app.db).await.map_err(failure)?;
            let tx = c
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .await?;
            let response = save(
                &tx,
                app,
                body,
                Admission {
                    message: Some("Move admitted".into()),
                    ..Admission::default()
                },
            )
            .await?;
            tx.commit().await?;
            return Ok(response);
        }
    }
    if !fields.is_empty() {
        return Err(Failure::unknown("field", fields.keys()));
    }
    let client = client.filter(|client| client.0.matches_database(&app.db));
    let c = commands::connection(&app.db).await.map_err(failure)?;
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await?;
    let mut launch = None;
    let admission = match action {
        Action::Titles => {
            let axum::Extension(client) = client.ok_or_else(unavailable)?;
            compat::titles(&tx, &client, app.domain, &titles).await
        }
        Action::Wanted(kind) => {
            let axum::Extension(client) = client.ok_or_else(unavailable)?;
            compat::wanted(&tx, &client, app.domain, kind, series).await
        }
        Action::Rss => compat::rss(&tx, app.domain).await,
        Action::Downloads => compat::downloads(&tx, app.domain).await,
        Action::Lists => compat::lists(&tx, app.domain).await,
        Action::Rename | Action::RenameFiles => {
            compat::rename(&tx, app.domain, titles, files).await
        }
        Action::Scan => {
            let priority = if body.get("name").and_then(Value::as_str) == Some("ManualImport") {
                crate::commands::CommandPriority::High
            } else {
                crate::commands::CommandPriority::Normal
            };
            compat::scan(&tx, app.domain, path, mode, priority).await
        }
        Action::Collections => compat::collections(&tx).await,
        Action::Backup => compat::backup(&tx).await,
        Action::Health => compat::health(&tx).await,
        Action::Housekeeping => compat::housekeeping(&tx).await,
        Action::ClearBlocklist => compat::clear_blocklist(&tx, app.domain).await,
        Action::Move => return Err(unavailable()),
        Action::ReleaseCheck => {
            let axum::Extension(checker) = checker.clone().ok_or_else(unavailable)?;
            compat::release_check(&tx, &checker)
                .await
                .map(|(admission, run)| {
                    launch = run;
                    admission
                })
        }
    }
    .map_err(failure)?;
    let response = save(&tx, app, body, admission).await?;
    tx.commit().await?;
    if let (Some(run), Some(axum::Extension(checker))) = (launch, checker) {
        checker.launch(run, true, None);
    }
    Ok(response)
}

/// Record a batch and answer with it. The caller commits.
pub(super) async fn save(
    tx: &Connection,
    app: &Application,
    body: Fields,
    admission: Admission,
) -> Result<axum::response::Response> {
    let now = commands::now().map_err(failure)?;
    tx.execute(
        "DELETE FROM v3_command_batches WHERE created_at<=?1 OR wire_id IN
           (SELECT wire_id FROM v3_command_batches ORDER BY created_at DESC,wire_id DESC LIMIT -1 OFFSET ?2)",
        params![now - RETENTION_SECONDS, MAX_BATCHES - 1],
    )
    .await?;
    let key = ids::digest(&("command-batch", uuid::Uuid::new_v4()))?;
    let id = ids::resolve_in(tx, app, Resource::Command, &[key])
        .await?
        .pop()
        .ok_or_else(unavailable)?;
    let body = Value::Object(body);
    tx.execute(
        "INSERT INTO v3_command_batches(wire_id,media_type,body_json,message,created_at) VALUES(?,?,?,?,?)",
        params![id, app.media(), body.to_string(), admission.message, now],
    )
    .await?;
    for (position, member) in admission.members.iter().enumerate() {
        tx.execute(
            "INSERT INTO v3_command_batch_members(wire_id,position,family,command_id,owned) VALUES(?,?,?,?,?)",
            params![
                id,
                position as i64,
                member.family.text(),
                member.id.to_string(),
                i64::from(member.owned)
            ],
        )
        .await?;
    }
    let batch = read(tx, app, Some(id))
        .await?
        .pop()
        .ok_or_else(unavailable)?;
    let location = format!("{}/api/v3/command/{id}", app.prefix());
    Ok((
        StatusCode::CREATED,
        [(LOCATION, location)],
        Json(batch.resource(app)?),
    )
        .into_response())
}

pub(super) struct Batch {
    pub id: i32,
    body: Value,
    message: Option<String>,
    pub created: i64,
    members: Vec<Option<State>>,
}
impl Batch {
    fn count(&self, status: CommandStatus) -> usize {
        self.members
            .iter()
            .flatten()
            .filter(|member| member.status == status)
            .count()
    }
    pub fn status(&self) -> CommandStatus {
        use CommandStatus::*;
        let waiting = self.count(Queued) + self.count(RetryWait);
        if self.count(Running) > 0 || (waiting > 0 && waiting < self.members.len()) {
            Running
        } else if waiting > 0 {
            Queued
        } else if self.count(Failed) > 0 {
            Failed
        } else if self.count(Cancelled) > 0 {
            Cancelled
        } else {
            Succeeded
        }
    }
    pub fn resource(&self, app: &Application) -> Result<Value> {
        let name = self.body["name"].as_str().unwrap_or_default();
        let label = known(app, name).map_or(name, |(_, label, _)| label);
        let status = self.status();
        let (state, mut result) = status_result(status);
        // Native history can be removed before the V3 command is.
        if self.members.iter().any(Option::is_none) && status == CommandStatus::Succeeded {
            result = "unknown";
        }
        let message = match (&self.message, self.members.len()) {
            (Some(message), _) => Some(message.clone()),
            (None, 0 | 1) => None,
            (None, total) => Some(format!(
                "{total} commands, {} completed, {} failed",
                self.count(CommandStatus::Succeeded),
                self.count(CommandStatus::Failed)
            )),
        };
        let mut row = json!({"id":self.id,"name":name,"commandName":label,"body":self.body,
            "status":state,"result":result,"priority":if name=="ManualImport"{"high"}else{"normal"},"queued":timestamp(self.created)?});
        let states = self.members.iter().flatten();
        let started = states.clone().filter_map(|m| m.started_at).min();
        let ended = matches!(
            status,
            CommandStatus::Succeeded | CommandStatus::Failed | CommandStatus::Cancelled
        )
        .then(|| {
            states
                .filter_map(|m| m.completed_at)
                .max()
                .unwrap_or(self.created)
        });
        progress(&mut row, started, ended, message.as_deref())?;
        Ok(row)
    }
}

pub(super) async fn read(c: &Connection, app: &Application, id: Option<i32>) -> Result<Vec<Batch>> {
    let mut states = compat::states(c, app.media(), id.map(i64::from))
        .await
        .map_err(failure)?;
    let mut rows = c
        .query(
            "SELECT wire_id,body_json,message,created_at FROM v3_command_batches
             WHERE media_type=?1 AND (?2 IS NULL OR wire_id=?2) ORDER BY wire_id DESC",
            params![app.media(), id.map(i64::from)],
        )
        .await?;
    let mut out = vec![];
    while let Some(row) = rows.next().await? {
        let wire = row.get::<i64>(0)?;
        out.push(Batch {
            id: wire_id(wire)?,
            body: serde_json::from_str(&row.get::<String>(1)?).map_err(|_| unavailable())?,
            message: row.get(2)?,
            created: row.get(3)?,
            members: states.remove(&wire).unwrap_or_default(),
        });
    }
    Ok(out)
}
