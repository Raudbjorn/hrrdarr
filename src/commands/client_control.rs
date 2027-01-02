//! Queue actions require a matching client listing. Receipt actions also require ownership.
use super::{failures::GivenUp, *};
mod choices;
pub(crate) mod external;
use crate::providers::{
    RefreshClient,
    qbittorrent::{Control, DownloadDiagnostic, DownloadItem, DownloadStatus, QbitError},
};
pub(crate) use choices::{QueueChoice, queue_choice};
pub(super) use external::{project_external, remove_external};

#[derive(Clone, Copy, PartialEq, Eq, Deserialize, Serialize, ts_rs::TS)]
#[serde(rename_all = "snake_case")]
pub enum ClientControlAction {
    Pause,
    Resume,
    RemoveKeep,
    RemoveDelete,
    MarkImported,
}
impl ClientControlAction {
    fn name(self) -> &'static str {
        match self {
            Self::Pause => "pause",
            Self::Resume => "resume",
            Self::RemoveKeep => "remove_keep",
            Self::RemoveDelete => "remove_delete",
            Self::MarkImported => "mark_imported",
        }
    }
    fn parse(value: &str) -> Result<Self> {
        use ClientControlAction::*;
        [Pause, Resume, RemoveKeep, RemoveDelete, MarkImported]
            .into_iter()
            .find(|a| a.name() == value)
            .ok_or_else(bad)
    }
    fn control(self) -> Control {
        match self {
            Self::Pause => Control::Pause,
            Self::Resume => Control::Resume,
            Self::RemoveKeep | Self::RemoveDelete => Control::Remove {
                delete_files: self == Self::RemoveDelete,
            },
            Self::MarkImported => Control::MarkImported,
        }
    }
}
#[derive(Deserialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
pub struct ClientControlInput {
    pub target: RefreshTarget,
    pub provider_revision: i64,
    pub command_id: Uuid,
    pub action: ClientControlAction,
    /// Removing a download that is not imported: keep searches from taking its release again.
    #[serde(default)]
    #[ts(as = "Option<bool>", optional)]
    pub blocklist: bool,
    /// Removing a download that is not imported: look for another release right away.
    #[serde(default)]
    #[ts(as = "Option<bool>", optional)]
    pub search: bool,
}
#[derive(Serialize, ts_rs::TS)]
#[serde(rename_all = "snake_case")]
pub enum ClientControlStatus {
    Pending,
    Confirmed,
    Rejected,
    Unknown,
}
#[derive(Serialize, ts_rs::TS)]
pub struct ClientControlResult {
    pub action: ClientControlAction,
    pub status: ClientControlStatus,
}

struct Owner {
    provider: String,
    revision: i64,
    media: MediaDomain,
    hash: String,
    implementation: String,
    imported: bool,
    imported_category: Option<String>,
    /// No import has started, so the receipt can still be given up.
    unclaimed: bool,
}
impl Owner {
    fn actions(&self, item: &DownloadItem) -> Vec<ClientControlAction> {
        use ClientControlAction::*;
        let kind = self.implementation.as_str();
        // Each client owns its own control surface: peers that cannot delete remote data
        // refuse RemoveDelete, and only clients exposing pause/resume accept those actions.
        const REMOVABLE: [&str; 17] = [
            "qbittorrent",
            "transmission",
            "vuze",
            "sabnzbd",
            "nzbget",
            "deluge",
            "aria2",
            "downloadstation",
            "flood",
            "rtorrent",
            "utorrent",
            "rqbit",
            "freebox",
            "hadouken",
            "tribler",
            "nzbvortex",
            "usenetdownloadstation",
        ];
        const PAUSABLE: [&str; 15] = [
            "qbittorrent",
            "transmission",
            "vuze",
            "sabnzbd",
            "nzbget",
            "deluge",
            "aria2",
            "downloadstation",
            "flood",
            "rtorrent",
            "utorrent",
            "rqbit",
            "freebox",
            "hadouken",
            "tribler",
        ];
        if item.domain != self.media || item.hash != self.hash || !REMOVABLE.contains(&kind) {
            return vec![];
        }
        let failed = item.status == DownloadStatus::Failed;
        if kind == "nzbget" && failed && item.diagnostic != Some(DownloadDiagnostic::Error) {
            return vec![];
        }
        if matches!(kind, "nzbget" | "sabnzbd")
            && !failed
            && !item.completed
            && item.diagnostic.is_some()
        {
            return vec![];
        }
        if self.imported && item.completed || failed {
            let mut actions = Vec::new();
            if self.imported
                && item.completed
                && self
                    .imported_category
                    .as_ref()
                    .is_some_and(|c| !c.eq_ignore_ascii_case(&item.category))
            {
                actions.push(MarkImported);
            }
            if !(failed && kind == "nzbget") {
                actions.push(RemoveKeep);
            }
            if !matches!(
                kind,
                "aria2" | "downloadstation" | "rtorrent" | "usenetdownloadstation"
            ) && (failed || !matches!(kind, "nzbget" | "sabnzbd"))
            {
                actions.push(RemoveDelete);
            }
            return actions;
        }
        let mut actions = Vec::new();
        if !item.completed && !self.imported && PAUSABLE.contains(&kind) {
            match item.status {
                DownloadStatus::Paused => actions.push(Resume),
                DownloadStatus::Downloading | DownloadStatus::Queued | DownloadStatus::Stalled => {
                    actions.push(Pause);
                }
                _ => {}
            }
        }
        if self.unclaimed {
            // NZBGet can only drop a queued job together with its files, and these clients
            // never delete files.
            if kind != "nzbget" || item.completed {
                actions.push(RemoveKeep);
            }
            let keeps_files = matches!(
                kind,
                "aria2" | "downloadstation" | "rtorrent" | "usenetdownloadstation"
            ) || item.completed && matches!(kind, "nzbget" | "sabnzbd");
            if !keeps_files {
                actions.push(RemoveDelete);
            }
        }
        actions
    }
}

async fn owner(c: &Connection, id: &str) -> Result<Option<Owner>> {
    let Some(row)=c.query(concat!("SELECT r.client_id,r.tracking_revision,r.media_type,r.movie_id,
        (SELECT min(episode_id) FROM rss_candidate_episodes WHERE candidate_id=r.id),r.observed_hash,p.implementation,
        coalesce(d.status='imported',0),coalesce(s.imported_category,o.imported_category),
        (d.candidate_id IS NULL OR (d.status IN ('blocked','cancelled') AND NOT EXISTS(SELECT 1 FROM rss_candidate_imports i WHERE i.candidate_id=r.id)))
         AND NOT ", failures::scan_busy_sql!("r.id"), "
         AND NOT EXISTS(SELECT 1 FROM downloaded_scan_commands sc WHERE sc.candidate_id IS NULL AND sc.requested_provider_id=r.client_id AND sc.requested_remote_id=r.observed_hash AND sc.status IN ('queued','running','retry_wait'))
        FROM tracked_downloads r JOIN providers p ON p.id=r.client_id AND p.enabled=1 AND p.revision=r.tracking_revision
        JOIN provider_scopes s ON s.provider_id=r.client_id AND s.media_type=r.media_type
        LEFT JOIN download_scope_options o ON o.provider_id=s.provider_id AND o.media_type=s.media_type
        LEFT JOIN download_processing d ON d.candidate_id=r.id
        WHERE r.id=? AND r.status='observed' AND r.observed_hash IS NOT NULL
        AND EXISTS(SELECT 1 FROM rss_hash_claims h WHERE h.candidate_id=r.id AND h.client_id=r.client_id)
        AND NOT EXISTS(SELECT 1 FROM downloaded_scan_commands sc WHERE sc.candidate_id=r.id AND sc.status IN ('queued','running','retry_wait'))"),[id]).await?.next().await? else {return Ok(None)};
    let media = match (
        row.get::<String>(2)?.as_str(),
        row.get::<Option<i64>>(3)?,
        row.get::<Option<i64>>(4)?,
    ) {
        ("tv", None, Some(id)) if id > 0 => MediaDomain::Tv,
        ("movies", Some(id), None) if id > 0 => MediaDomain::Movies,
        _ => return Err(bad()),
    };
    Ok(Some(Owner {
        provider: row.get(0)?,
        revision: row.get(1)?,
        media,
        hash: row.get(5)?,
        implementation: row.get(6)?,
        imported: row.get::<i64>(7)? == 1,
        imported_category: row.get(8)?,
        unclaimed: row.get(9)?,
    }))
}

pub(super) async fn project(
    c: &Connection,
    id: Uuid,
    command: Option<Uuid>,
    item: &mut QueueObservation,
) -> Result<()> {
    let id = id.to_string();
    let mut history=c.query("SELECT action,status,command_id FROM client_controls WHERE candidate_id=? ORDER BY id DESC",[id.as_str()]).await?;
    let mut consumed = command.is_none();
    while let Some(row) = history.next().await? {
        let state = row.get::<String>(1)?;
        consumed |= matches!(state.as_str(), "pending" | "running")
            || row
                .get::<Option<String>>(2)?
                .is_some_and(|v| v.parse().ok() == command);
        if item.last_control.is_none() {
            item.last_control = Some(ClientControlResult {
                action: ClientControlAction::parse(&row.get::<String>(0)?)?,
                status: match state.as_str() {
                    "running" | "pending" => ClientControlStatus::Pending,
                    "confirmed" => ClientControlStatus::Confirmed,
                    "unknown" => ClientControlStatus::Unknown,
                    "rejected" => ClientControlStatus::Rejected,
                    _ => return Err(bad()),
                },
            });
        }
    }
    if !consumed && let Some(o) = owner(c, &id).await? {
        item.client_actions = o.actions(&item.download);
    }
    Ok(())
}

/// The command of the latest listing, when it holds the job once and still allows the action.
/// Checked under the writer lock at both admission and dispatch: a refresh may have replaced the
/// listing that the request was built from.
async fn authorized(
    c: &Connection,
    o: &Owner,
    action: ClientControlAction,
) -> Result<Option<String>> {
    Ok(listed(c, o)
        .await?
        .filter(|(_, item)| o.actions(item).contains(&action))
        .map(|(command, _)| command))
}

/// Whether the user may still act on what the listing `seen` showed. It must be a refresh of the
/// receipt's client, and newer than the listing that the receipt's last action used. That keeps a
/// repeated request from applying twice.
async fn unused(c: &Connection, o: &Owner, id: &str, seen: &str, current: &str) -> Result<bool> {
    Ok(c.query(
        "SELECT 1 FROM commands s WHERE s.id=?1 AND s.provider_id=?2 AND s.media_type=?3 AND s.provider_revision=?4
         AND s.status='succeeded' AND NOT EXISTS(SELECT 1 FROM queue_choices WHERE candidate_id=?5 AND status IN ('pending','running'))
         AND NOT EXISTS(SELECT 1 FROM client_controls k LEFT JOIN commands u ON u.id=k.command_id
          WHERE k.candidate_id=?5 AND (k.status IN ('pending','running') OR k.automatic=0 AND (k.command_id=?1
           OR k.command_id=?6 OR (?1!=?6 AND (u.created_at IS NULL OR u.created_at>=s.created_at)))))",
        params![seen, o.provider.clone(), domain(o.media), o.revision, id, current],
    )
    .await?
    .next()
    .await?
    .is_some())
}

pub(super) async fn request(
    State(db): State<Arc<Database>>,
    Path(id): Path<Uuid>,
    body: std::result::Result<Json<ClientControlInput>, JsonRejection>,
) -> Result<Json<ClientControlResult>> {
    let Json(input) = body.map_err(|_| bad())?;
    let id = id.to_string();
    let command = input.command_id.to_string();
    let c = connection(&db).await?;
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await?;
    let result=async {
        let o=owner(&tx,&id).await?.ok_or_else(conflict)?;
        let removal=matches!(input.action,ClientControlAction::RemoveKeep|ClientControlAction::RemoveDelete);
        if (input.blocklist||input.search)&&!(removal&&o.unclaimed) {
            return Err(bad());
        }
        if o.provider!=input.target.provider_id.to_string() || o.revision!=input.provider_revision || o.media!=input.target.media_type {
            return Err(conflict());
        }
        let current=authorized(&tx,&o,input.action).await?.ok_or_else(conflict)?;
        if !unused(&tx,&o,&id,&command,&current).await? { return Err(conflict()); }
        tx.execute("INSERT OR REPLACE INTO client_controls(candidate_id,automatic,command_id,action,blocklist,search) VALUES(?,0,?,?,?,?)",params![id,current,input.action.name(),i64::from(input.blocklist),i64::from(input.search)]).await?;
        Ok(Json(ClientControlResult{action:input.action,status:ClientControlStatus::Pending}))
    }.await;
    finish(tx, result).await
}

/// Ask the client to remove a tracked download, as the V3 queue does. The files go too when the
/// client can delete them. Repeating a removal that is under way succeeds.
pub(crate) async fn remove_tracked(
    c: &Connection,
    receipt: &str,
    media: MediaDomain,
    blocklist: bool,
    search: bool,
) -> Result<()> {
    let (o, command, item) = tracked(c, receipt, media).await?;
    if blocklist && !o.unclaimed {
        return Err(Error(StatusCode::CONFLICT, "download_import_started"));
    }
    if let Some(row) = c
        .query(
            "SELECT id,status FROM client_controls WHERE candidate_id=? AND cleanup=0 AND action IN ('remove_keep','remove_delete')
             AND (status IN ('pending','running') OR (command_id=? AND status!='rejected')) ORDER BY id DESC LIMIT 1",
            params![receipt, command.clone()],
        )
        .await?
        .next()
        .await?
    {
        let id = row.get::<i64>(0)?;
        c.execute(
            "UPDATE client_controls SET blocklist=max(blocklist,?),search=max(search,?) WHERE id=?",
            params![i64::from(blocklist), i64::from(search), id],
        )
        .await?;
        if row.get::<String>(1)? == "confirmed" {
            if search {
                failures::reconsider(c, receipt).await?;
            }
            given_up(c, id).await?;
        }
        return Ok(());
    }
    let action = [
        ClientControlAction::RemoveDelete,
        ClientControlAction::RemoveKeep,
    ]
    .into_iter()
    .find(|action| o.actions(&item).contains(action))
    .ok_or(Error(StatusCode::CONFLICT, "download_not_removable"))?;
    if c.query(
        "SELECT 1 FROM client_controls WHERE candidate_id=? AND (status IN ('pending','running') OR command_id=?)",
        params![receipt, command.clone()],
    )
    .await?
    .next()
    .await?
    .is_some()
    {
        return Err(conflict());
    }
    c.execute(
        "INSERT OR REPLACE INTO client_controls(candidate_id,automatic,command_id,action,blocklist,search) VALUES(?,0,?,?,?,?)",
        params![receipt, command, action.name(), i64::from(blocklist), i64::from(search)],
    )
    .await?;
    Ok(())
}

/// Give up a tracked download and block its release, but leave the job in the client.
pub(crate) async fn block_tracked(
    c: &Connection,
    receipt: &str,
    media: MediaDomain,
    search: bool,
) -> Result<()> {
    let (o, ..) = tracked(c, receipt, media).await?;
    if !o.unclaimed {
        return Err(Error(StatusCode::CONFLICT, "download_import_started"));
    }
    if search {
        failures::reconsider(c, receipt).await?;
    }
    let reason = GivenUp::Removed {
        blocklist: true,
        search,
    };
    if failures::give_up(c, receipt, reason).await? {
        Ok(())
    } else {
        Err(Error(StatusCode::CONFLICT, "download_import_started"))
    }
}

/// The receipt's owner with its job in the latest listing of that client.
async fn tracked(
    c: &Connection,
    receipt: &str,
    media: MediaDomain,
) -> Result<(Owner, String, DownloadItem)> {
    let o = owner(c, receipt)
        .await?
        .filter(|o| o.media == media)
        .ok_or(Error(StatusCode::CONFLICT, "download_not_tracked"))?;
    if c.query(
        "SELECT 1 FROM queue_choices WHERE candidate_id=? AND status IN ('pending','running')",
        [receipt],
    )
    .await?
    .next()
    .await?
    .is_some()
    {
        return Err(conflict());
    }
    let (command, item) = listed(c, &o).await?.ok_or_else(conflict)?;
    Ok((o, command, item))
}

/// The owner's job in the latest listing of its client, with the command that read the listing.
async fn listed(c: &Connection, o: &Owner) -> Result<Option<(String, DownloadItem)>> {
    let Some(row) = c
        .query(
            "SELECT command_id,items_json FROM download_refresh_snapshots WHERE provider_id=? AND media_type=? AND provider_revision=?
             AND command_id IS NOT NULL AND length(CAST(items_json AS BLOB))<=?",
            params![o.provider.clone(), domain(o.media), o.revision, MAX_BYTES as i64],
        )
        .await?
        .next()
        .await?
    else {
        return Ok(None);
    };
    let items: Vec<DownloadItem> =
        serde_json::from_str(&row.get::<String>(1)?).map_err(|_| bad())?;
    let mut matching = items.into_iter().filter(|item| item.hash == o.hash);
    Ok(match (matching.next(), matching.next()) {
        (Some(item), None) => Some((row.get(0)?, item)),
        _ => None,
    })
}

enum Source {
    Receipt,
    Cleanup,
    External,
    Choice,
}

pub(super) struct Claim {
    source: Source,
    id: i64,
    owner: Option<Owner>,
    action: ClientControlAction,
}

pub(super) async fn claim(c: &Connection) -> Result<Option<Claim>> {
    // failures::admit decides one replacement per turn. Leave later failures pending.
    let Some(row) = c.query(
        "SELECT id,candidate_id,action,command_id,cleanup FROM client_controls k
         WHERE status='pending' AND (cleanup=0 OR NOT EXISTS(
           SELECT 1 FROM download_failures f WHERE f.candidate_id=k.candidate_id AND f.replacement='pending'))
         ORDER BY id LIMIT 1", (),
    ).await?.next().await? else {
        if let Some(job) = external::claim(c).await? {
            return Ok(Some(job));
        }
        return choices::claim(c).await;
    };
    let id = row.get::<i64>(0)?;
    let action = ClientControlAction::parse(&row.get::<String>(2)?)?;
    let receipt = row.get::<String>(1)?;
    let cleanup = row.get::<bool>(4)?;
    let mut current = owner(c, &receipt).await?;
    let mut used = row.get::<Option<String>>(3)?;
    if let Some(o) = &current {
        let allowed = match &used {
            Some(command) if cleanup => {
                authorized(c, o, action).await?.as_ref() == Some(command)
                    && cleanup_enabled(c, &receipt, o).await?
            }
            Some(_) => {
                let listing = authorized(c, o, action).await?;
                let allowed = listing.is_some();
                used = listing.or(used);
                allowed
            }
            None => {
                action == ClientControlAction::MarkImported
                    && o.imported
                    && o.imported_category.is_some()
            }
        };
        if !allowed {
            current = None;
        }
    }
    if c.execute(
        "UPDATE client_controls SET status='running',command_id=? WHERE id=? AND status='pending'",
        params![used, id],
    )
    .await?
        != 1
    {
        return Err(conflict());
    }
    Ok(Some(Claim {
        source: if cleanup {
            Source::Cleanup
        } else {
            Source::Receipt
        },
        id,
        owner: current,
        action,
    }))
}

pub(super) async fn run(db: &Database, client: &RefreshClient, job: Claim) -> Result<()> {
    let mut owner = job.owner;
    if matches!(job.source, Source::Cleanup)
        && let Some(o) = &owner
    {
        // A queued cleanup can outlive the observation, including across a restart.
        let id = Uuid::parse_str(&o.provider).map_err(|_| bad())?;
        let still_ready = client
            .refresh(id, o.revision, o.media)
            .await
            .is_ok_and(|listing| {
                unique_item(&listing.items, &o.hash)
                    .is_some_and(|item| cleanup_action(o, item) == Some(job.action))
            });
        if !still_ready {
            owner = None;
        }
    }
    let status = if let Some(o) = owner {
        match client
            .control_download(
                &o.provider,
                o.revision,
                o.media,
                &o.hash,
                if matches!(job.source, Source::Choice)
                    && job.action == ClientControlAction::MarkImported
                {
                    Control::ChangeCategory
                } else {
                    job.action.control()
                },
            )
            .await
        {
            Ok(()) => "confirmed",
            Err(QbitError::MutationUnknown | QbitError::Http(_)) => "unknown",
            Err(_) => "rejected",
        }
    } else {
        "rejected"
    };
    let c = connection(db).await?;
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await?;
    let result = async {
        if matches!(job.source, Source::Choice) {
            return choices::complete(&tx, job.id, status).await;
        }
        if tx
            .execute(
                if matches!(job.source, Source::External) {
                    "UPDATE queue_removals SET status=? WHERE id=? AND status='running'"
                } else {
                    "UPDATE client_controls SET status=? WHERE id=? AND status='running'"
                },
                params![status, job.id],
            )
            .await?
            != 1
        {
            return Err(conflict());
        }
        if !matches!(job.source, Source::External) && status == "confirmed" {
            given_up(&tx, job.id).await?;
        }
        Ok(())
    }
    .await;
    finish(tx, result).await
}

/// Release the target of a download that was removed before its import. Does nothing for other
/// actions and for imported downloads.
async fn given_up(c: &Connection, control: i64) -> Result<()> {
    let Some(row) = c
        .query(
            "SELECT candidate_id,blocklist,search FROM client_controls WHERE id=? AND cleanup=0 AND action IN ('remove_keep','remove_delete')",
            [control],
        )
        .await?
        .next()
        .await?
    else {
        return Ok(());
    };
    let (receipt, blocklist, search) = (row.get::<String>(0)?, row.get(1)?, row.get(2)?);
    // An import that began before the client confirmed keeps its title and reports for itself.
    failures::give_up(c, &receipt, GivenUp::Removed { blocklist, search }).await?;
    Ok(())
}

fn unique_item<'a>(items: &'a [DownloadItem], hash: &str) -> Option<&'a DownloadItem> {
    let mut matches = items.iter().filter(|item| item.hash == hash);
    let item = matches.next()?;
    matches.next().is_none().then_some(item)
}

fn cleanup_action(o: &Owner, item: &DownloadItem) -> Option<ClientControlAction> {
    use ClientControlAction::{RemoveDelete, RemoveKeep};
    if o.imported {
        if !item.completed
            || !item.cleanup_ready
            || item.status != DownloadStatus::Completed
            || item.diagnostic.is_some()
        {
            return None;
        }
    } else if !o.unclaimed
        || item.completed
        || item.status != DownloadStatus::Failed
        || item.diagnostic != Some(DownloadDiagnostic::Error)
    {
        return None;
    }
    let actions = o.actions(item);
    [RemoveDelete, RemoveKeep]
        .into_iter()
        .find(|action| actions.contains(action))
}

async fn cleanup_enabled(c: &Connection, receipt: &str, o: &Owner) -> Result<bool> {
    Ok(c.query(
        "SELECT 1 FROM transport_preferences t
         WHERE t.provider_id=?1 AND t.media_type=?2
         AND NOT EXISTS(SELECT 1 FROM queue_choices WHERE candidate_id=?3)
         AND ((?4 AND t.remove_completed=1) OR (NOT ?4 AND t.remove_failed=1 AND EXISTS(
            SELECT 1 FROM download_failures f WHERE f.candidate_id=?3 AND f.manual=0
            AND f.vanished=0 AND f.imported_operation IS NULL AND f.replacement IN ('admitted','disabled','skipped'))))",
        params![o.provider.clone(),domain(o.media),receipt,i64::from(o.imported)],
    ).await?.next().await?.is_some())
}

// The refresh transaction journals intent only. The worker rechecks the receipt, policy,
// replacement decision and the client's live terminal state before issuing a mutation.
async fn schedule_cleanup(
    c: &Connection,
    scope: RefreshTarget,
    items: &[DownloadItem],
) -> Result<()> {
    let mut rows = c.query(
        "SELECT r.id,r.observed_hash,s.command_id FROM transport_preferences t
         JOIN download_refresh_snapshots s USING(provider_id,media_type)
         JOIN tracked_downloads r ON r.client_id=t.provider_id AND r.media_type=t.media_type
            AND r.tracking_revision=s.provider_revision
         LEFT JOIN download_processing d ON d.candidate_id=r.id
         LEFT JOIN download_failures f ON f.candidate_id=r.id
         WHERE t.provider_id=? AND t.media_type=? AND r.status='observed' AND s.command_id IS NOT NULL
         AND ((t.remove_completed=1 AND d.status='imported') OR
              (t.remove_failed=1 AND f.manual=0 AND f.vanished=0 AND f.imported_operation IS NULL))
         AND NOT EXISTS(SELECT 1 FROM queue_choices WHERE candidate_id=r.id)
         AND NOT EXISTS(SELECT 1 FROM client_controls k WHERE k.candidate_id=r.id
            AND (k.status IN ('pending','running','unknown') OR
                 (k.action IN ('remove_keep','remove_delete') AND k.status='confirmed')))",
        params![scope.provider_id.to_string(),domain(scope.media_type)],
    ).await?;
    while let Some(row) = rows.next().await? {
        let receipt = row.get::<String>(0)?;
        let Some(hash) = row.get::<Option<String>>(1)? else {
            continue;
        };
        let Some(item) = unique_item(items, &hash) else {
            continue;
        };
        let Some(o) = owner(c, &receipt).await? else {
            continue;
        };
        let Some(action) = cleanup_action(&o, item) else {
            continue;
        };
        c.execute(
            "INSERT OR REPLACE INTO client_controls(candidate_id,automatic,command_id,action,cleanup)
             VALUES(?,0,?,?,1)",
            params![receipt,row.get::<String>(2)?,action.name()],
        ).await?;
    }
    Ok(())
}

/// A removal without a clear answer took effect when the job is gone from the next full listing.
pub(super) async fn settle_removals(
    c: &Connection,
    scope: RefreshTarget,
    listing: &crate::providers::Listing,
) -> Result<()> {
    schedule_cleanup(c, scope, &listing.items).await?;
    if !listing.complete {
        return Ok(());
    }
    // A new job with the same hash after an absence is not the job we ignored.
    let mut choices = c.query(
        "SELECT id,hash FROM queue_choices WHERE provider_id=? AND media_type=? AND status NOT IN ('pending','running')",
        params![scope.provider_id.to_string(),domain(scope.media_type)],
    ).await?;
    let mut expired = Vec::new();
    while let Some(row) = choices.next().await? {
        let hash: String = row.get(1)?;
        if !listing.items.iter().any(|item| item.hash == hash) {
            expired.push(row.get::<i64>(0)?);
        }
    }
    drop(choices);
    for id in expired {
        c.execute("DELETE FROM queue_choices WHERE id=?", [id])
            .await?;
    }
    let mut rows = c
        .query(
            "SELECT k.id,r.observed_hash FROM client_controls k JOIN tracked_downloads r ON r.id=k.candidate_id
             JOIN providers p ON p.id=r.client_id AND p.revision=r.tracking_revision
             WHERE k.status='unknown' AND k.action IN ('remove_keep','remove_delete')
             AND r.client_id=? AND r.media_type=?",
            params![
                scope.provider_id.to_string(),
                domain(scope.media_type)
            ],
        )
        .await?;
    let mut gone = vec![];
    while let Some(row) = rows.next().await? {
        let hash = row.get::<Option<String>>(1)?;
        if !listing
            .items
            .iter()
            .any(|item| Some(&item.hash) == hash.as_ref())
        {
            gone.push(row.get::<i64>(0)?);
        }
    }
    drop(rows);
    for id in gone {
        c.execute(
            "UPDATE client_controls SET status='confirmed' WHERE id=?",
            [id],
        )
        .await?;
        given_up(c, id).await?;
    }
    Ok(())
}

pub(super) async fn recover(c: &Connection) -> Result<()> {
    c.execute(
        "UPDATE queue_removals SET status='unknown' WHERE status='running'",
        (),
    )
    .await?;
    c.execute(
        "UPDATE queue_choices SET status='unknown' WHERE status='running'",
        (),
    )
    .await?;
    // Never replay an issued mutation on restart. A fresh observation is required.
    c.execute(
        "UPDATE client_controls SET status='unknown' WHERE status='running'",
        (),
    )
    .await?;
    Ok(())
}
