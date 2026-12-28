//! Queue actions are authorized by a durable receipt and a specific refresh, never a supplied hash.
use super::*;
use crate::db::MediaTarget;
use crate::providers::{
    RefreshClient,
    qbittorrent::{Control, DownloadDiagnostic, DownloadItem, DownloadStatus, QbitError},
};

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
    target: MediaTarget,
    hash: String,
    implementation: String,
    imported: bool,
    imported_category: Option<String>,
}
impl Owner {
    fn media(&self) -> MediaDomain {
        match self.target {
            MediaTarget::Episode(_) => MediaDomain::Tv,
            MediaTarget::Movie(_) => MediaDomain::Movies,
        }
    }
    fn actions(&self, item: &DownloadItem) -> Vec<ClientControlAction> {
        use ClientControlAction::*;
        let kind = self.implementation.as_str();
        // Each client owns its own control surface: Tribler can only forget a download,
        // and the peers that cannot delete remote data refuse that action.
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
        const PAUSABLE: [&str; 14] = [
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
        ];
        if item.domain != self.media() || item.hash != self.hash || !REMOVABLE.contains(&kind) {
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
        if !item.completed && !self.imported && PAUSABLE.contains(&kind) {
            match item.status {
                DownloadStatus::Paused => return vec![Resume],
                DownloadStatus::Downloading | DownloadStatus::Queued | DownloadStatus::Stalled => {
                    return vec![Pause];
                }
                _ => {}
            }
        }
        vec![]
    }
}

async fn owner(c: &Connection, id: &str) -> Result<Option<Owner>> {
    let Some(row)=c.query("SELECT r.client_id,r.tracking_revision,r.media_type,r.movie_id,
        (SELECT min(episode_id) FROM rss_candidate_episodes WHERE candidate_id=r.id),r.observed_hash,p.implementation,
        coalesce(d.status='imported',0),coalesce(s.imported_category,o.imported_category)
        FROM tracked_downloads r JOIN providers p ON p.id=r.client_id AND p.enabled=1 AND p.revision=r.tracking_revision
        JOIN provider_scopes s ON s.provider_id=r.client_id AND s.media_type=r.media_type
        LEFT JOIN download_scope_options o ON o.provider_id=s.provider_id AND o.media_type=s.media_type
        LEFT JOIN download_processing d ON d.candidate_id=r.id
        WHERE r.id=? AND r.status='observed' AND r.observed_hash IS NOT NULL
        AND EXISTS(SELECT 1 FROM rss_hash_claims h WHERE h.candidate_id=r.id AND h.client_id=r.client_id)
        AND NOT EXISTS(SELECT 1 FROM downloaded_scan_commands sc WHERE sc.candidate_id=r.id AND sc.status IN ('queued','running','retry_wait'))",[id]).await?.next().await? else {return Ok(None)};
    let target = match (
        row.get::<String>(2)?.as_str(),
        row.get::<Option<i64>>(3)?,
        row.get::<Option<i64>>(4)?,
    ) {
        ("tv", None, Some(id)) => MediaTarget::Episode(id),
        ("movies", Some(id), None) => MediaTarget::Movie(id),
        _ => return Err(bad()),
    };
    Ok(Some(Owner {
        provider: row.get(0)?,
        revision: row.get(1)?,
        target,
        hash: row.get(5)?,
        implementation: row.get(6)?,
        imported: row.get::<i64>(7)? == 1,
        imported_category: row.get(8)?,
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

// Recheck the exact observed job under the writer lock at both admission and dispatch.
async fn authorized(
    c: &Connection,
    o: &Owner,
    command: &str,
    action: ClientControlAction,
) -> Result<bool> {
    let Some(row)=c.query("SELECT items_json FROM download_refresh_snapshots WHERE provider_id=? AND media_type=? AND provider_revision=? AND command_id=? AND length(CAST(items_json AS BLOB))<=?",
        params![o.provider.clone(),domain(o.media()),o.revision,command,MAX_BYTES as i64]).await?.next().await? else {return Ok(false)};
    let items: Vec<DownloadItem> =
        serde_json::from_str(&row.get::<String>(0)?).map_err(|_| bad())?;
    let mut matching = items.iter().filter(|item| item.hash == o.hash);
    Ok(matching
        .next()
        .is_some_and(|item| o.actions(item).contains(&action))
        && matching.next().is_none())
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
        if o.provider!=input.target.provider_id.to_string() || o.revision!=input.provider_revision || o.media()!=input.target.media_type
            || !authorized(&tx,&o,&command,input.action).await?
            || tx.query("SELECT 1 FROM client_controls WHERE candidate_id=? AND (status IN ('pending','running') OR command_id=?)",params![id.clone(),command.clone()]).await?.next().await?.is_some() {
            return Err(conflict());
        }
        tx.execute("INSERT OR REPLACE INTO client_controls(candidate_id,automatic,command_id,action) VALUES(?,0,?,?)",params![id,command,input.action.name()]).await?;
        Ok(Json(ClientControlResult{action:input.action,status:ClientControlStatus::Pending}))
    }.await;
    finish(tx, result).await
}

pub(super) struct Claim {
    id: i64,
    owner: Option<Owner>,
    action: ClientControlAction,
}

pub(super) async fn claim(c: &Connection) -> Result<Option<Claim>> {
    let Some(row)=c.query("SELECT id,candidate_id,action,command_id FROM client_controls WHERE status='pending' ORDER BY id LIMIT 1",()).await?.next().await? else {return Ok(None)};
    let id = row.get::<i64>(0)?;
    let action = ClientControlAction::parse(&row.get::<String>(2)?)?;
    let mut current = owner(c, &row.get::<String>(1)?).await?;
    if let Some(o) = &current {
        let allowed = match row.get::<Option<String>>(3)? {
            Some(command) => authorized(c, o, &command, action).await?,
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
        "UPDATE client_controls SET status='running' WHERE id=? AND status='pending'",
        [id],
    )
    .await?
        != 1
    {
        return Err(conflict());
    }
    Ok(Some(Claim {
        id,
        owner: current,
        action,
    }))
}

pub(super) async fn run(db: &Database, client: &RefreshClient, job: Claim) -> Result<()> {
    let status = if let Some(o) = job.owner {
        match client
            .control_download(
                &o.provider,
                o.revision,
                &o.target,
                &o.hash,
                job.action.control(),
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
    if connection(db)
        .await?
        .execute(
            "UPDATE client_controls SET status=? WHERE id=? AND status='running'",
            params![status, job.id],
        )
        .await?
        != 1
    {
        return Err(conflict());
    }
    Ok(())
}

pub(super) async fn recover(c: &Connection) -> Result<()> {
    // Never replay an issued mutation on restart. A fresh observation is required.
    c.execute(
        "UPDATE client_controls SET status='unknown' WHERE status='running'",
        (),
    )
    .await?;
    Ok(())
}
