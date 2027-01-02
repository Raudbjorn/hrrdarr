//! V3 command names that start any number of native commands, including none.
use super::*;
use crate::{
    commands::{
        compat::{self, Admission, State},
        downloaded_scan::{ScanMode, ScanTracked},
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
    ClearBlocklist,
}

/// Canonical name, label and action of the names this module answers for.
fn known(app: &Application, name: &str) -> Option<(&'static str, &'static str, Action)> {
    use Action::*;
    const SHARED: [(&str, &str, Action); 11] = [
        (
            "CheckForFinishedDownload",
            "Check For Finished Download",
            Downloads,
        ),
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
    const MOVIES: [(&str, &str, Action); 7] = [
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
    operator: bool,
) -> Option<Result<axum::response::Response>> {
    let (name, _, action) = known(app, name)?;
    // A manual check can download both signed artifacts and replace the shared cache.
    if matches!(action, Action::ReleaseCheck) && !operator {
        return Some(Err(Failure::because(
            StatusCode::FORBIDDEN,
            "operator_required",
            "Only an operator can start an update check",
            Some("name"),
        )));
    }
    // Selected-file ManualImport with explicit targets runs through durable manual_import_commands
    // in `extra` (supporting multi-episode membership, quality/language overrides, and cancel);
    // folder/path-only ManualImport remains a high-priority downloaded scan here.
    if name == "ManualImport"
        && let Some(files) = fields.get("files").and_then(Value::as_array)
        && files.iter().any(|f| {
            f.get("movieId").is_some()
                || f.get("movie").is_some()
                || f.get("seriesId").is_some()
                || f.get("episodeIds").is_some()
                || f.get("episodes").is_some()
        })
    {
        return None;
    }
    let mut body = fields.clone();
    body.insert("name".into(), json!(name));
    Some(admit(app, action, body, &mut fields, client, checker).await)
}

// V3 names a remote download, not a configured provider. Only a current receipt can
// supply the provider half of the native identity. Unknown jobs are ordinary imports.
async fn scan_tracking(c: &Connection, media: &str, id: &str) -> Result<Option<ScanTracked>> {
    let nzbget = id
        .parse::<i64>()
        .ok()
        .filter(|n| (1..=crate::providers::nzbget::MAX_NZB_ID).contains(n))
        .map(crate::providers::nzbget::remote_id);
    let mut rows = c.query(
        "SELECT r.client_id,r.observed_hash,r.media_type FROM tracked_downloads r
         JOIN providers p ON p.id=r.client_id AND p.enabled=1 AND p.revision=r.tracking_revision
         JOIN provider_scopes s ON s.provider_id=p.id AND s.media_type=r.media_type
         WHERE r.status='observed' AND (r.observed_hash=?1
            OR (p.implementation='sabnzbd' AND r.observed_hash=?2)
            OR (p.implementation='nzbget' AND r.observed_hash=?3))
         AND EXISTS(SELECT 1 FROM rss_hash_claims h WHERE h.candidate_id=r.id AND h.client_id=r.client_id)
         ORDER BY r.media_type=?4 DESC LIMIT 2",
        params![id.to_ascii_lowercase(), crate::providers::sabnzbd::remote_id(id), nzbget, media],
    ).await?;
    let Some(row) = rows.next().await? else {
        return Ok(None);
    };
    // Advancing the libSQL cursor invalidates the current row.
    let tracked = ScanTracked {
        provider_id: row.get::<String>(0)?.parse().map_err(|_| unavailable())?,
        remote_id: row.get(1)?,
    };
    if row.get::<String>(2)? != media
        || rows
            .next()
            .await?
            .map(|r| r.get::<String>(2))
            .transpose()?
            .as_deref()
            == Some(media)
    {
        return Err(refuse(
            "downloadClientId",
            "Name one download in this application",
        ));
    }
    Ok(Some(tracked))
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
    let mut selection = crate::wanted::BulkSelection::default();
    let mut files = None;
    let mut path = String::new();
    let mut mode = ScanMode::Auto;
    let mut download = None;
    match action {
        Action::Titles => titles = required_ids(fields, ids)?,
        Action::Wanted(_) => {
            if let Some(flag) = fields.remove("monitored") {
                selection.unmonitored = !flag.as_bool().ok_or_else(invalid)?;
            }
            if app.is_tv() {
                selection.series = fields
                    .remove("seriesId")
                    .filter(|id| !id.is_null())
                    .map(id_field)
                    .transpose()?;
            }
            let mut list = |key: &str| {
                fields
                    .remove(key)
                    .filter(|v| !v.is_null())
                    .map(id_list)
                    .transpose()
            };
            selection.owners = list(owners)?.unwrap_or_default();
            selection.tags = list(if app.is_tv() {
                "seriesTags"
            } else {
                "movieTags"
            })?
            .unwrap_or_default();
            selection.profiles = list("qualityProfileIds")?.unwrap_or_default();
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
            if body["name"] != "ManualImport" {
                download = match fields.remove("downloadClientId") {
                    None | Some(Value::Null) => None,
                    Some(Value::String(id))
                        if (1..=128).contains(&id.len())
                            && id.bytes().all(|b| b.is_ascii_graphic()) =>
                    {
                        Some(id)
                    }
                    _ => return Err(refuse("downloadClientId", "Name a remote download")),
                };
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
        | Action::ClearBlocklist => {}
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
            compat::wanted(&tx, &client, app.domain, kind, selection).await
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
            let tracked = match download {
                Some(id) => scan_tracking(&tx, app.media(), &id).await?,
                None => None,
            };
            compat::scan(&tx, app.domain, path, mode, priority, tracked).await
        }
        Action::Collections => compat::collections(&tx).await,
        Action::Backup => compat::backup(&tx).await,
        Action::Health => compat::health(&tx).await,
        Action::ClearBlocklist => compat::clear_blocklist(&tx, app.domain).await,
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
    let deprecated = body["name"] == "CheckForFinishedDownload";
    let response = save(&tx, app, body, admission).await?;
    tx.commit().await?;
    if deprecated {
        eprintln!(
            "{}",
            json!({
                "level": "WARN", "event": "deprecated_command", "media_type": app.media(),
                "requested": "CheckForFinishedDownload", "replacement": "RefreshMonitoredDownloads",
            })
        );
    }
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
    let extra = extra::ExtraAdmission {
        members: admission
            .members
            .into_iter()
            .map(|m| extra::ExtraMember {
                family: m.family.text(),
                id: m.id,
                owned: m.owned,
            })
            .collect(),
        message: admission.message,
    };
    save_extra(tx, app, body, extra).await
}

pub(super) async fn save_extra(
    tx: &Connection,
    app: &Application,
    body: Fields,
    admission: extra::ExtraAdmission,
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
                member.family,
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
        let label = known(app, name)
            .map(|(_, label, _)| label)
            .or_else(|| extra::label(name))
            .unwrap_or(name);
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
    extra::append_states(c, app.media(), id.map(i64::from), &mut states).await?;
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
        let mut body: Value =
            serde_json::from_str(&row.get::<String>(1)?).map_err(|_| unavailable())?;
        let mut members = states.remove(&wire).unwrap_or_default();
        if let Some(rescan_members) = body
            .as_object_mut()
            .and_then(|map| map.remove(rescan::BATCH_MEMBERS_KEY))
        {
            rescan::load_batch_states(c, app, &rescan_members, &mut members).await?;
        }
        if let Some(diagnostic_member) = body
            .as_object_mut()
            .and_then(|map| map.remove(extra::DIAGNOSTIC_MEMBER_KEY))
        {
            extra::load_diagnostic_state(c, &diagnostic_member, &mut members).await?;
        }
        out.push(Batch {
            id: wire_id(wire)?,
            body,
            message: row.get(2)?,
            created: row.get(3)?,
            members,
        });
    }
    Ok(out)
}
