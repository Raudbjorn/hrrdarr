//! Native admission for the V3 command names. Callers hold one immediate transaction for the
//! native rows and the batch that answers for them. Nothing here runs work or adds a queue.
use super::*;
use crate::{
    db::MediaTarget,
    diagnostics::releases::Checker,
    import_lists::sync,
    providers::RefreshClient,
    wanted::{BulkSelection, WantedKind},
};

/// Reserve pool slots for other work even when the entire Wanted page could be admitted.
const HEADROOM: i64 = MAX_COMMANDS / 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Family {
    Search,
    Rss,
    Downloads,
    Rename,
    Scan,
    List,
    Backup,
    Collections,
    Health,
    Pass,
    Release,
    Blocklist,
}
impl Family {
    const ALL: [Self; 12] = [
        Self::Search,
        Self::Rss,
        Self::Downloads,
        Self::Rename,
        Self::Scan,
        Self::List,
        Self::Backup,
        Self::Collections,
        Self::Health,
        Self::Pass,
        Self::Release,
        Self::Blocklist,
    ];
    /// Stored name and native table.
    fn names(self) -> (&'static str, &'static str) {
        match self {
            Self::Search => ("search", "search_commands"),
            Self::Rss => ("rss", "rss_commands"),
            Self::Downloads => ("downloads", "commands"),
            Self::Rename => ("rename", "rename_commands"),
            Self::Scan => ("scan", "downloaded_scan_commands"),
            Self::List => ("list", "import_list_runs"),
            Self::Backup => ("backup", "backup_commands"),
            Self::Collections => ("collections", "collection_refresh_commands"),
            Self::Health => ("health", "health_commands"),
            Self::Pass => ("pass", "system_task_passes"),
            Self::Release => ("release", "release_check_runs"),
            Self::Blocklist => ("blocklist", "blocklist_clear_commands"),
        }
    }
    pub(crate) fn text(self) -> &'static str {
        self.names().0
    }
}

/// `owned` is false when the command was already active before this request.
pub(crate) struct Member {
    pub family: Family,
    pub id: Uuid,
    pub owned: bool,
}
#[derive(Default)]
pub(crate) struct Admission {
    pub members: Vec<Member>,
    /// Why nothing, or less than everything, was started.
    pub message: Option<String>,
}
impl Admission {
    fn nothing(message: &str) -> Self {
        Self {
            members: vec![],
            message: Some(message.into()),
        }
    }
    /// Record a command and whether this request created it. Admission may also change a command
    /// that was already active, such as an automatic refresh that a user asks for.
    async fn push(&mut self, c: &Connection, newest: i64, family: Family, id: Uuid) -> Result<()> {
        let sql = format!("SELECT rowid>? FROM {} WHERE id=?", family.names().1);
        let row = c
            .query(&sql, params![newest, id.to_string()])
            .await?
            .next()
            .await?
            .ok_or(Error(StatusCode::NOT_FOUND, "command_not_found"))?;
        self.members.push(Member {
            family,
            id,
            owned: row.get::<i64>(0)? == 1,
        });
        Ok(())
    }
}

/// The newest command of a family. Everything admitted later in this transaction has a higher row.
async fn newest(c: &Connection, family: Family) -> Result<i64> {
    let sql = format!("SELECT coalesce(max(rowid),0) FROM {}", family.names().1);
    let row = c.query(&sql, ()).await?.next().await?;
    Ok(row
        .ok_or(Error(StatusCode::NOT_FOUND, "command_not_found"))?
        .get(0)?)
}

fn target(media: MediaDomain, id: i64) -> MediaTarget {
    match media {
        MediaDomain::Tv => MediaTarget::Episode(id),
        MediaDomain::Movies => MediaTarget::Movie(id),
    }
}

/// Search exactly the named titles, monitored or not, as an explicit user request.
pub(crate) async fn titles(
    c: &Connection,
    client: &RefreshClient,
    media: MediaDomain,
    ids: &[i64],
) -> Result<Admission> {
    let mut out = Admission::default();
    for id in ids {
        let before = newest(c, Family::Search).await?;
        let id = search::groups::admit_title(c, client, &target(media, *id), false)
            .await?
            .ok_or_else(conflict)?;
        out.push(c, before, Family::Search, id).await?;
    }
    Ok(out)
}

/// Search matching titles that are missing or below cutoff, longest unsearched first.
pub(crate) async fn wanted(
    c: &Connection,
    client: &RefreshClient,
    media: MediaDomain,
    kind: WantedKind,
    selection: BulkSelection,
) -> Result<Admission> {
    let captured = crate::wanted::bulk_targets(c, media, kind, now()?, &selection).await?;
    let (ids, held) = (captured.ids, captured.held);
    let total = captured.total.map_or(ids.len(), |n| n as usize);
    let limit = usize::try_from(MAX_COMMANDS - HEADROOM - command_capacity(c).await?).unwrap_or(0);
    let mut skipped = 0;
    let mut out = Admission::default();
    for id in &ids {
        if out.members.len() >= limit {
            break;
        }
        let before = newest(c, Family::Search).await?;
        match search::groups::admit_title(c, client, &target(media, *id), false).await {
            Ok(Some(command)) => {
                out.push(c, before, Family::Search, command).await?;
                // Explicit unmonitored searches use the same override as EpisodeSearch.
                if media == MediaDomain::Tv
                    && !selection.unmonitored
                    && out.members.last().is_some_and(|m| m.owned)
                {
                    c.execute(
                        "INSERT INTO wanted_tv_scopes(command_id,series_id,season,kind) SELECT ?,series_id,NULL,? FROM episodes WHERE id=?",
                        params![
                            command.to_string(),
                            match kind {
                                WantedKind::Missing => "missing",
                                WantedKind::Cutoff => "cutoff",
                            },
                            *id
                        ],
                    )
                    .await?;
                }
            }
            Ok(None) => skipped += 1,
            // One title without a usable indexer must not stop the others.
            Err(Error(StatusCode::CONFLICT | StatusCode::SERVICE_UNAVAILABLE, code))
                if code.starts_with("search_source_") =>
            {
                skipped += 1;
            }
            Err(error) => return Err(error),
        }
    }
    let started = out.members.len();
    let state = if selection.unmonitored {
        "unmonitored"
    } else {
        "monitored"
    };
    out.message = if total == 0 && held > 0 {
        Some(format!(
            "Every {state} title that needs a search already has a download"
        ))
    } else if total == 0 {
        Some(format!("No {state} title needs a search"))
    } else if started == 0 && limit == 0 {
        return Err(Error(StatusCode::TOO_MANY_REQUESTS, "command_history_full"));
    } else if started + skipped < total {
        Some(format!(
            "Searching the {started} titles that waited longest; send the command again for more"
        ))
    } else if skipped > 0 {
        Some(format!(
            "Searching {started} titles; no enabled indexer can search {skipped} others"
        ))
    } else {
        None
    };
    Ok(out)
}

/// Every RSS feed of the domain, now. Indexers without a schedule are fetched too, because V3
/// clients only know their own RSS switch; a schedule that was turned off stays off.
pub(crate) async fn rss(c: &Connection, media: MediaDomain) -> Result<Admission> {
    let sql = format!(
        "SELECT {} FROM rss_schedules WHERE enabled=1 AND media_type=? ORDER BY id",
        rss::SCHEDULE_COLUMNS
    );
    let mut rows = c.query(&sql, [domain(media)]).await?;
    let mut targets = vec![];
    while let Some(row) = rows.next().await? {
        targets.push(rss::schedule_row(row)?.target);
    }
    drop(rows);
    let mut rows = c
        .query(
            "SELECT p.id,p.revision FROM providers p
             JOIN provider_implementations i ON i.implementation=p.implementation AND i.kind='indexer'
             JOIN provider_scopes s ON s.provider_id=p.id AND s.media_type=?1
             WHERE p.enabled=1 AND s.enable_rss=1 AND NOT EXISTS
               (SELECT 1 FROM rss_schedules r WHERE r.indexer_id=p.id AND r.media_type=?1)
             ORDER BY p.priority,p.id",
            [domain(media)],
        )
        .await?;
    while let Some(row) = rows.next().await? {
        targets.push(rss::RssTarget {
            media_type: media,
            indexer_id: Uuid::parse_str(&row.get::<String>(0)?).map_err(|_| bad())?,
            indexer_revision: row.get(1)?,
            selection_kind: rss::SelectionKind::Default,
            client_id: None,
            client_revision: None,
        });
    }
    drop(rows);
    let total = targets.len();
    let mut out = Admission::default();
    for target in targets {
        let before = newest(c, Family::Rss).await?;
        match rss::enqueue_target(c, target, CommandPriority::High, now()?).await {
            Ok(run) => out.push(c, before, Family::Rss, run.id).await?,
            // A schedule whose indexer or client changed must not stop the other feeds.
            Err(Error(StatusCode::CONFLICT, _)) => {}
            Err(error) => return Err(error),
        }
    }
    let started = out.members.len();
    if total == 0 {
        out.message = Some("No indexer has RSS enabled".into());
    } else if started < total {
        out.message = Some(format!(
            "Syncing {started} feeds; {} others need their RSS schedule saved again",
            total - started
        ));
    }
    Ok(out)
}

// Process already-observed completions. Only Refresh requests a new client listing.
pub(crate) async fn process_downloads(c: &Connection, media: MediaDomain) -> Result<Admission> {
    let count=c.execute("INSERT INTO download_processing(candidate_id,policy_revision,status,next_attempt_at,created_at,updated_at)
        SELECT r.id,p.revision,'queued',?1,?1,?1 FROM tracked_downloads r
        JOIN download_processing_policies p ON p.provider_id=r.client_id AND p.media_type=r.media_type AND p.enabled=1 AND p.provider_revision=r.tracking_revision
        JOIN download_refresh_snapshots s ON s.provider_id=r.client_id AND s.media_type=r.media_type AND s.provider_revision=r.tracking_revision
        WHERE r.media_type=?2 AND r.status='observed'
          AND EXISTS(SELECT 1 FROM json_each(s.items_json) j WHERE json_extract(j.value,'$.hash')=r.observed_hash AND json_extract(j.value,'$.completed')=1)
          AND NOT EXISTS(SELECT 1 FROM download_failures WHERE candidate_id=r.id)
          AND NOT EXISTS(SELECT 1 FROM download_processing WHERE candidate_id=r.id)
          AND NOT EXISTS(SELECT 1 FROM downloaded_scan_commands WHERE candidate_id=r.id)",params![now()?,domain(media)]).await?;
    Ok(Admission::nothing(&format!(
        "Queued {count} completed downloads for processing"
    )))
}

pub(crate) async fn downloads(c: &Connection, media: MediaDomain) -> Result<Admission> {
    let mut rows = c
        .query(
            &format!("SELECT {SCHEDULE_COLUMNS} FROM download_refresh_schedules WHERE media_type=? AND enabled=1 AND intent!='suppressed' ORDER BY provider_id"),
            [domain(media)],
        )
        .await?;
    let mut schedules = vec![];
    while let Some(row) = rows.next().await? {
        schedules.push(schedule_row(row)?);
    }
    drop(rows);
    if schedules.is_empty() {
        return Ok(Admission::nothing("No download client is being followed"));
    }
    let mut out = Admission::default();
    for schedule in schedules {
        let before = newest(c, Family::Downloads).await?;
        let input = CommandInput {
            name: CommandInputName::RefreshDownloads,
            target: schedule.target,
            provider_revision: schedule.provider_revision,
            priority: CommandPriority::High,
        };
        let run = enqueue(c, input, now()?).await?;
        out.push(c, before, Family::Downloads, run.id).await?;
    }
    Ok(out)
}

/// Sync every enabled import list of the domain.
pub(crate) async fn lists(c: &Connection, media: MediaDomain) -> Result<Admission> {
    let mut rows = c
        .query(
            "SELECT id FROM import_lists WHERE enabled=1 AND media_type=? ORDER BY id",
            [domain(media)],
        )
        .await?;
    let mut ids = vec![];
    while let Some(row) = rows.next().await? {
        ids.push(row.get::<String>(0)?);
    }
    drop(rows);
    if ids.is_empty() {
        return Ok(Admission::nothing("No import list is enabled"));
    }
    let mut out = Admission::default();
    for id in ids {
        let (run, owned) = sync::Engine::enqueue_in(c, id, "manual")
            .await
            .map_err(|e| Error(e.status, e.code))?;
        out.members.push(Member {
            family: Family::List,
            id: run.id,
            owned,
        });
    }
    Ok(out)
}

/// Rename the files of whole titles, or the named files of one title.
pub(crate) async fn rename(
    c: &Connection,
    media: MediaDomain,
    owners: Vec<i64>,
    files: Option<Vec<i64>>,
) -> Result<Admission> {
    let name = match (files.is_some(), media) {
        (true, _) => rename::RenameName::RenameFiles,
        (false, MediaDomain::Tv) => rename::RenameName::RenameSeries,
        (false, MediaDomain::Movies) => rename::RenameName::RenameMovie,
    };
    let (series_ids, movie_ids) = match media {
        MediaDomain::Tv => (owners, vec![]),
        MediaDomain::Movies => (vec![], owners),
    };
    let input = rename::RenameInput {
        name,
        target: rename::RenameTarget {
            media_type: media,
            series_ids,
            movie_ids,
            file_ids: files.unwrap_or_default(),
        },
        expected_naming_revision: None,
        priority: CommandPriority::Normal,
    };
    let mut out = Admission::default();
    let before = newest(c, Family::Rename).await?;
    let run = rename::admit(c, &input, now()?).await?;
    out.push(c, before, Family::Rename, run.id).await?;
    Ok(out)
}

/// Import finished downloads from one path.
pub(crate) async fn scan(
    c: &Connection,
    media: MediaDomain,
    path: String,
    mode: downloaded_scan::ScanMode,
    priority: CommandPriority,
    tracked: Option<downloaded_scan::ScanTracked>,
) -> Result<Admission> {
    let input = downloaded_scan::DownloadedScanInput {
        id: Uuid::new_v4(),
        path,
        mode,
        priority,
        tracked,
        supersedes_command_id: None,
    };
    let id = input.id;
    let _ = downloaded_scan::admit(c, media, input).await?;
    Ok(Admission {
        members: vec![Member {
            family: Family::Scan,
            id,
            owned: true,
        }],
        message: None,
    })
}

/// Instance-wide work both applications may ask for. It is followed, never owned, because the
/// other application or the operator may be waiting for the same run.
fn followed(family: Family, id: Uuid) -> Admission {
    Admission {
        members: vec![Member {
            family,
            id,
            owned: false,
        }],
        message: None,
    }
}
pub(crate) async fn backup(c: &Connection) -> Result<Admission> {
    let run = backup::enqueue(c, "manual", now()?).await?;
    Ok(followed(Family::Backup, run.id))
}
pub(crate) async fn collections(c: &Connection) -> Result<Admission> {
    let run = collection_refresh::enqueue(c, "manual", now()?, None).await?;
    Ok(followed(Family::Collections, run.id))
}
pub(crate) async fn health(c: &Connection) -> Result<Admission> {
    use crate::health::{HealthAdmission::*, HealthCommandInput, HealthScope};
    let input = HealthCommandInput {
        scope: HealthScope::All,
        priority: CommandPriority::High,
    };
    let id = match crate::health::manual(c, input, now()?).await? {
        Queued { command_id, .. } | CoalescedQueued { command_id, .. } => command_id,
        Pending {
            active_command_id, ..
        } => active_command_id,
    };
    Ok(followed(Family::Health, id))
}
/// Refresh the whole library through the scheduled pass, or follow the one that is running.
pub(crate) async fn refresh_all(c: &Connection, media: MediaDomain) -> Result<Admission> {
    let active = c
        .query(
            "SELECT id FROM system_task_passes WHERE task=? AND completed_at IS NULL",
            [format!("metadata-{}", domain(media))],
        )
        .await?
        .next()
        .await?;
    let id = match active {
        Some(row) => Uuid::parse_str(&row.get::<String>(0)?).map_err(|_| bad())?,
        None => metadata::begin_pass(c, domain(media), now()?).await?.0,
    };
    Ok(followed(Family::Pass, id))
}
/// Queue a whole-library blocklist clear, or follow the one already running.
pub(crate) async fn clear_blocklist(c: &Connection, media: MediaDomain) -> Result<Admission> {
    let media = domain(media);
    let active = c
        .query(
            "SELECT id FROM blocklist_clear_commands WHERE media_type=? AND status IN ('queued','running','retry_wait')",
            [media],
        )
        .await?
        .next()
        .await?;
    let (id, owned) = match active {
        Some(row) => (
            Uuid::parse_str(&row.get::<String>(0)?).map_err(|_| bad())?,
            false,
        ),
        None => {
            if super::command_capacity(c).await? >= super::MAX_COMMANDS {
                return Err(Error(StatusCode::TOO_MANY_REQUESTS, "command_history_full"));
            }
            let id = Uuid::new_v4();
            let at = now()?;
            c.execute(
                "INSERT INTO blocklist_clear_commands(id,name,media_type,priority,next_attempt_at,created_at) VALUES(?,'clear_blocklist',?,1,?,?)",
                params![id.to_string(), media, at, at],
            )
            .await?;
            (id, true)
        }
    };
    Ok(Admission {
        members: vec![Member {
            family: Family::Blocklist,
            id,
            owned,
        }],
        message: None,
    })
}

/// The caller launches the returned run after its transaction commits.
pub(crate) async fn release_check(
    c: &Connection,
    checker: &Checker,
) -> Result<(Admission, Option<Uuid>)> {
    if !checker.enabled() {
        return Ok((Admission::nothing("Update checks are turned off"), None));
    }
    if let Some(id) = checker.reserve(c, true, now()?).await? {
        return Ok((followed(Family::Release, id), Some(id)));
    }
    let active = c
        .query(
            "SELECT id FROM release_check_runs WHERE completed_at IS NULL LIMIT 1",
            (),
        )
        .await?
        .next()
        .await?;
    Ok((
        match active {
            Some(row) => followed(
                Family::Release,
                Uuid::parse_str(&row.get::<String>(0)?).map_err(|_| bad())?,
            ),
            None => Admission::nothing("An update check is already finishing"),
        },
        None,
    ))
}

/// Current state of one member. `None` means its native history was already removed.
#[derive(Clone, Copy)]
pub(crate) struct State {
    pub status: CommandStatus,
    pub started_at: Option<i64>,
    pub completed_at: Option<i64>,
}
/// Member states by V3 command ID, for one batch or for all of a domain.
pub(crate) async fn states(
    c: &Connection,
    media: &str,
    wire: Option<i64>,
) -> Result<std::collections::BTreeMap<i64, Vec<Option<State>>>> {
    let mut out = std::collections::BTreeMap::<i64, Vec<Option<State>>>::new();
    for family in Family::ALL {
        let (name, table) = family.names();
        let mut rows = c
            .query(
                &format!(
                    "SELECT m.wire_id,r.status,r.started_at,r.completed_at
                     FROM v3_command_batch_members m JOIN v3_command_batches b ON b.wire_id=m.wire_id
                     LEFT JOIN {table} r ON r.id=m.command_id
                     WHERE m.family=?1 AND b.media_type=?2 AND (?3 IS NULL OR m.wire_id=?3)"
                ),
                params![name, media, wire],
            )
            .await?;
        while let Some(row) = rows.next().await? {
            let state = match row.get::<Option<String>>(1)? {
                Some(status) => Some(State {
                    status: CommandStatus::parse(&status)?,
                    started_at: row.get(2)?,
                    completed_at: row.get(3)?,
                }),
                None => None,
            };
            out.entry(row.get(0)?).or_default().push(state);
        }
    }
    Ok(out)
}

/// Cancel the unfinished commands a batch started itself. Families whose work cannot be undone
/// half-way, and commands that were already active, continue.
pub(crate) async fn cancel(c: &Connection, wire: i64) -> Result<()> {
    let mut rows = c
        .query(
            "SELECT family,command_id FROM v3_command_batch_members WHERE wire_id=? AND owned=1",
            [wire],
        )
        .await?;
    let mut members = vec![];
    while let Some(row) = rows.next().await? {
        members.push((row.get::<String>(0)?, row.get::<String>(1)?));
    }
    drop(rows);
    let at = now()?;
    for (family, id) in members {
        let table = match family.as_str() {
            "search" => "search_commands",
            "rss" => {
                let id = Uuid::parse_str(&id).map_err(|_| bad())?;
                let _ = rss::cancel_in_transaction(c, id).await?;
                continue;
            }
            "downloads" => "commands",
            "blocklist" => {
                c.execute(
                    "UPDATE blocklist_clear_commands SET status='cancelled',completed_at=?,error_code=NULL WHERE id=? AND status IN ('queued','retry_wait')",
                    params![at, id],
                )
                .await?;
                continue;
            }
            "rename" => {
                c.execute(
                    "UPDATE rename_commands SET cancel_requested=1 WHERE id=? AND status='running'",
                    [id.clone()],
                )
                .await?;
                c.execute("UPDATE rename_commands SET status='cancelled',completed_at=? WHERE id=? AND status IN ('queued','retry_wait')",
                    params![at, id]).await?;
                continue;
            }
            _ => continue,
        };
        c.execute(
            &format!("UPDATE {table} SET status='cancelled',completed_at=?,error_code=NULL WHERE id=? AND status IN ('queued','running','retry_wait')"),
            params![at, id],
        )
        .await?;
    }
    Ok(())
}
