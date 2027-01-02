//! A completed download owns its immutable operation until completion or proven pre-stage cancellation.
use super::*;
use crate::{import_policy::TRANSFER_MODE, search::ReleaseTarget};
const PATH_MARKER: &str = "hc021_unresolved_attempt";
/// A downloaded-folder scan that captured a receipt owns it until its settled handback (and
/// a handed-back receipt stays scan-owned). Only an exact captured predecessor operation may
/// continue through the singleton path. Mirrors the 0054 `scan_processing_legacy_guard`.
pub(crate) const SCAN_RESERVED: &str = "(download_processing.scan_command_id IS NOT NULL OR EXISTS(SELECT 1 FROM downloaded_scan_commands s WHERE s.candidate_id=download_processing.candidate_id AND NOT EXISTS(SELECT 1 FROM rss_candidate_imports i WHERE i.candidate_id=s.candidate_id AND i.operation_id=s.predecessor_operation_id)))";
/// A scan was started for this receipt and has not captured it yet.
pub(crate) const SCAN_PENDING: &str = "EXISTS(SELECT 1 FROM tracked_downloads t JOIN downloaded_scan_commands s ON s.requested_provider_id=t.client_id AND s.requested_remote_id=t.observed_hash WHERE t.id=download_processing.candidate_id AND s.candidate_id IS NULL AND s.status IN ('queued','running','retry_wait'))";
/// How long a receipt rests after a scan was started for it. The scan normally owns it by then.
const SCAN_HANDOFF_SECONDS: i64 = 5;
fn reserved_by_scan() -> Error {
    Error(StatusCode::CONFLICT, "processing_reserved_by_scan")
}
async fn scan_pending(c: &Connection, id: Uuid) -> Result<bool> {
    Ok(c.query(
        &format!("SELECT 1 FROM download_processing WHERE candidate_id=? AND {SCAN_PENDING}"),
        [id.to_string()],
    )
    .await?
    .next()
    .await?
    .is_some())
}
async fn scan_reserved(c: &Connection, id: Uuid) -> Result<bool> {
    Ok(c.query(
        &format!("SELECT 1 FROM download_processing WHERE candidate_id=? AND {SCAN_RESERVED}"),
        [id.to_string()],
    )
    .await?
    .next()
    .await?
    .is_some())
}

pub(crate) enum PathReasonChange<'a> {
    Preserve,
    Admission,
    Failure(&'a str),
    Complete,
}
fn measured_marker(code: &str) -> bool {
    if matches!(
        code,
        "hc021_mapping_missing"
            | "hc021_mapping_changed"
            | "hc021_output_missing"
            | "hc021_output_invalid"
    ) {
        return true;
    }
    let parts: Vec<_> = code.split('_').collect();
    parts.len() == 4
        && parts[0] == "hc021"
        && matches!(parts[1], "source" | "root" | "destination")
        && matches!(
            parts[2],
            "missing" | "denied" | "changed" | "invalid" | "io"
        )
        && parts[3] == "prepare"
}
fn validate_reasons(reasons: &[String], reserved: bool) -> Result<Option<&str>> {
    if reasons.len() > 64 || serde_json::to_vec(reasons).map_err(|_| bad())?.len() > 8192 {
        return Err(bad());
    }
    let mut marker = None;
    let mut seen = std::collections::BTreeSet::new();
    for (index, reason) in reasons.iter().enumerate() {
        if !seen.insert(reason)
            || reason.len() > 128
            || !reason
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
        {
            return Err(bad());
        }
        if reason.starts_with("hc021_") {
            if !reserved || index != 0 || (reason != PATH_MARKER && !measured_marker(reason)) {
                return Err(bad());
            }
            marker = Some(reason.as_str());
        }
    }
    Ok(marker)
}
pub(crate) fn path_reasons(
    previous: &[String],
    ordinary: &[String],
    change: PathReasonChange<'_>,
) -> Result<Vec<String>> {
    let previous = validate_reasons(previous, true)?;
    validate_reasons(ordinary, false)?;
    let marker = match change {
        PathReasonChange::Preserve => previous,
        PathReasonChange::Admission => Some(previous.unwrap_or(PATH_MARKER)),
        PathReasonChange::Failure(code) if measured_marker(code) => Some(code),
        PathReasonChange::Failure(_) => return Err(bad()),
        PathReasonChange::Complete => None,
    };
    let mut result = Vec::with_capacity(ordinary.len() + usize::from(marker.is_some()));
    if let Some(marker) = marker {
        result.push(marker.to_owned());
    }
    result.extend_from_slice(ordinary);
    validate_reasons(&result, true)?;
    Ok(result)
}
fn encoded_reasons(reasons: &[String]) -> Result<String> {
    serde_json::to_string(reasons).map_err(|_| bad())
}
async fn changed(
    c: &Connection,
    item: &DownloadProcessing,
    change: crate::health::PathDiagnosticChange,
) -> Result<()> {
    crate::health::path_diagnostics_changed(c, media(&item.target), change)
        .await
        .map_err(|e| Error(e.0, e.1))
}
#[derive(Clone, Copy, Deserialize, Serialize, ts_rs::TS)]
#[serde(rename_all = "snake_case")]
pub enum ProcessingMode {
    Copy,
    Hardlink,
    Move,
}
#[derive(Deserialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
pub struct ProcessingPolicyInput {
    pub provider_revision: i64,
    #[serde(deserialize_with = "required_nullable")]
    pub revision: Option<i64>,
    pub enabled: bool,
    /// Null follows the default for the media type and the client's protocol.
    #[serde(deserialize_with = "required_nullable")]
    pub mode: Option<ProcessingMode>,
}
#[derive(Deserialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
pub struct ProcessingPolicyReset {
    pub provider_revision: i64,
    #[serde(deserialize_with = "required_nullable")]
    pub revision: Option<i64>,
    #[serde(deserialize_with = "required_nullable")]
    pub mode: Option<ProcessingMode>,
}
#[derive(Serialize, ts_rs::TS)]
pub struct ProcessingPolicy {
    pub observation_suppressed: bool,
    pub observation_enabled: bool,
    pub enabled_override: Option<bool>,
    pub desired_enabled: bool,
    pub provider_id: Uuid,
    pub media_type: MediaDomain,
    pub provider_revision: i64,
    pub revision: Option<i64>,
    pub enabled: bool,
    /// The saved choice for this client, or null for the default.
    pub mode_override: Option<ProcessingMode>,
    /// The transfer in effect.
    pub mode: ProcessingMode,
    /// Only a Usenet client can be told to move: moving a torrent's files stops it from seeding.
    pub move_supported: bool,
}
#[derive(Deserialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
pub struct ProcessingInput {
    pub provider_id: Uuid,
    pub provider_revision: i64,
    pub media_type: MediaDomain,
    pub receipt_ids: Vec<Uuid>,
    /// Import although the profile's quality, size, language, format or upgrade rules refuse the
    /// file. It stays set for these receipts. Checks of the file and the title still apply.
    #[serde(default)]
    #[ts(as = "Option<bool>", optional)]
    pub import_anyway: bool,
}
#[derive(Clone, Copy, Deserialize, Serialize, ts_rs::TS)]
#[serde(rename_all = "snake_case")]
pub enum ProcessingStatus {
    Queued,
    Checking,
    Importing,
    Imported,
    Blocked,
    Cancelled,
}
#[derive(Serialize, ts_rs::TS)]
pub struct DownloadProcessing {
    pub receipt_id: Uuid,
    pub target: ReleaseTarget,
    pub target_name: Option<names::TargetName>,
    pub provider_id: Uuid,
    pub provider_revision: i64,
    pub remote_id: String,
    pub policy_revision: i64,
    pub status: ProcessingStatus,
    // Attempts in the current explicitly authorized preflight round, at most three.
    pub preflight_attempts: u8,
    // Never resets when an operator explicitly retries blocked/cancelled preflight.
    pub total_preflight_attempts: i64,
    pub next_attempt_at: i64,
    pub operation_id: Option<Uuid>,
    pub import_phase: Option<String>,
    // How the linked import transfers its file, after any fallback to a copy.
    pub import_mode: Option<ProcessingMode>,
    pub resume_requested: bool,
    pub retirement_state: Option<String>,
    // Upgrade recycle of the replaced file: admitted/copied (moving to the recycle bin),
    // complete (in the bin) or retained (recycling failed; kept in the recovery artifact).
    // Null when no recycle bin was configured at retirement.
    pub recycle_state: Option<String>,
    // Original bytes remain in the private recovery artifact inside the library folder.
    pub recovery_bytes_retained: bool,
    pub error_code: Option<String>,
    pub path_failure_code: Option<String>,
    pub recovery_required: bool,
    pub reasons: Vec<String>,
    // The user accepted this file against the profile's rules.
    pub import_anyway: bool,
    // The file reached the library by hand or by a folder scan, so this import was dropped.
    pub imported_elsewhere: bool,
    pub created_at: i64,
    pub updated_at: i64,
    // Newest downloaded-folder scan that reserved, settled or continues (explicit successor)
    // this receipt, or the latest scan that read its linked predecessor.
    pub scan_command_id: Option<Uuid>,
    // The receipt is owned by scan coverage proof: singleton retry/cancel are refused
    // (`409 processing_reserved_by_scan`); only a coverage-aware scan successor continues it.
    pub scan_reserved: bool,
}
#[derive(Deserialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
pub struct ProcessingQuery {
    #[ts(optional)]
    pub provider_id: Option<Uuid>,
    #[ts(optional)]
    pub media_type: Option<MediaDomain>,
    #[ts(optional)]
    pub status: Option<ProcessingStatus>,
    #[ts(optional)]
    pub receipt_id: Option<Uuid>,
    #[serde(default = "default_limit")]
    #[ts(as = "Option<u16>", optional)]
    pub limit: u16,
    #[serde(default)]
    #[ts(as = "Option<u32>", optional)]
    pub offset: u32,
}
impl ProcessingMode {
    fn text(self) -> &'static str {
        match self {
            Self::Copy => "copy",
            Self::Hardlink => "hardlink",
            Self::Move => "move",
        }
    }
    fn parse(value: &str) -> Result<Self> {
        match value {
            "copy" => Ok(Self::Copy),
            "hardlink" => Ok(Self::Hardlink),
            "move" => Ok(Self::Move),
            _ => Err(bad()),
        }
    }
}
impl ProcessingStatus {
    fn text(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Checking => "checking",
            Self::Importing => "importing",
            Self::Imported => "imported",
            Self::Blocked => "blocked",
            Self::Cancelled => "cancelled",
        }
    }
    pub(super) fn parse(value: &str) -> Result<Self> {
        match value {
            "queued" => Ok(Self::Queued),
            "checking" => Ok(Self::Checking),
            "importing" => Ok(Self::Importing),
            "imported" => Ok(Self::Imported),
            "blocked" => Ok(Self::Blocked),
            "cancelled" => Ok(Self::Cancelled),
            _ => Err(bad()),
        }
    }
}
const COLUMNS: &str = concat!(
    "d.candidate_id,r.media_type,r.series_id,r.movie_id,(SELECT json_group_array(episode_id) FROM (SELECT episode_id FROM rss_candidate_episodes WHERE candidate_id=r.id ORDER BY episode_id)),r.client_id,r.tracking_revision,r.observed_hash,d.policy_revision,d.status,d.preflight_attempts,d.total_preflight_attempts,d.next_attempt_at,i.operation_id,j.phase,d.error_code,CASE WHEN typeof(d.reasons_json)='text' AND length(CAST(d.reasons_json AS BLOB))<=8192 THEN CAST(d.reasons_json AS BLOB) ELSE x'00' END,d.created_at,d.updated_at,d.resume_requested,CASE WHEN i.old_file_json IS NOT NULL THEN i.retirement_state ELSE NULL END,CASE WHEN j.path_failure_code IS NULL THEN NULL WHEN typeof(j.path_failure_code)='text' AND length(CAST(j.path_failure_code AS BLOB))<=64 THEN CAST(j.path_failure_code AS BLOB) ELSE x'00' END,j.error_code IS NOT NULL,coalesce((SELECT s.id FROM downloaded_scan_commands s WHERE s.candidate_id=d.candidate_id ORDER BY s.created_at DESC,s.id DESC LIMIT 1),d.scan_command_id),(d.scan_command_id IS NOT NULL OR EXISTS(SELECT 1 FROM downloaded_scan_commands s WHERE s.candidate_id=d.candidate_id AND NOT EXISTS(SELECT 1 FROM rss_candidate_imports ri WHERE ri.candidate_id=s.candidate_id AND ri.operation_id=s.predecessor_operation_id))),(SELECT u.phase FROM upgrade_recycles u WHERE u.operation_id=i.operation_id ORDER BY CASE u.phase WHEN 'retained' THEN 0 WHEN 'complete' THEN 2 ELSE 1 END,u.created_at,u.id LIMIT 1),d.import_anyway,EXISTS(SELECT 1 FROM download_failures f WHERE f.candidate_id=r.id AND f.imported_operation IS NOT NULL),",
    names::target_name_sql!(
        "r.movie_id",
        "IN (SELECT episode_id FROM rss_candidate_episodes WHERE candidate_id=r.id)"
    ),
    ",(SELECT mode FROM operations WHERE id=i.operation_id)"
);
/// The last of `COLUMNS`, after the target name.
const IMPORT_MODE_COLUMN: i32 = 29;
const FROM: &str = "download_processing d JOIN tracked_downloads r ON r.id=d.candidate_id LEFT JOIN rss_candidate_imports i ON i.candidate_id=r.id LEFT JOIN import_journal j ON j.operation_id=i.operation_id";
fn positive(value: i64) -> Result<i64> {
    if (1..=MAX_REVISION).contains(&value) {
        Ok(value)
    } else {
        Err(bad())
    }
}
fn row(r: libsql::Row) -> Result<DownloadProcessing> {
    let target = match r.get::<String>(1)?.as_str() {
        "tv" => ReleaseTarget::Tv {
            series_id: positive(r.get(2)?)?,
            episode_ids: {
                let ids: Vec<i64> =
                    serde_json::from_str(&r.get::<String>(4)?).map_err(|_| bad())?;
                if ids.is_empty() {
                    return Err(bad());
                }
                ids.into_iter().map(positive).collect::<Result<_>>()?
            },
        },
        "movies" => ReleaseTarget::Movies {
            movie_id: positive(r.get(3)?)?,
        },
        _ => return Err(bad()),
    };
    let reasons: Vec<String> = serde_json::from_slice(&r.get::<Vec<u8>>(16)?).map_err(|_| bad())?;
    validate_reasons(&reasons, true)?;
    let operation_id = r
        .get::<Option<String>>(13)?
        .map(|s| Uuid::parse_str(&s).map_err(|_| bad()))
        .transpose()?;
    let import_phase: Option<String> = r.get(14)?;
    let error_code: Option<String> = r.get(15)?;
    let journal_error = r.get::<i64>(22)? == 1;
    let journal_path = crate::import::checked_path_failure(&r, 21).map_err(|_| bad())?;
    let recovery_required = if let Some(operation_id) = operation_id {
        import_phase.as_deref() != Some("complete")
            && (journal_path.is_some() || journal_error || error_code.is_some())
            && !crate::import::operation_active(&operation_id.to_string())
                .map_err(|e| Error(StatusCode::SERVICE_UNAVAILABLE, e.code()))?
    } else {
        false
    };
    let path_failure_code = journal_path;
    Ok(DownloadProcessing {
        receipt_id: Uuid::parse_str(&r.get::<String>(0)?).map_err(|_| bad())?,
        target,
        target_name: names::target(&r, 28)?,
        provider_id: Uuid::parse_str(&r.get::<String>(5)?).map_err(|_| bad())?,
        provider_revision: r.get(6)?,
        remote_id: r.get(7)?,
        policy_revision: r.get(8)?,
        status: ProcessingStatus::parse(&r.get::<String>(9)?)?,
        preflight_attempts: r.get::<i64>(10)? as u8,
        total_preflight_attempts: r.get(11)?,
        next_attempt_at: r.get(12)?,
        operation_id,
        import_phase,
        import_mode: r
            .get::<Option<String>>(IMPORT_MODE_COLUMN)?
            .map(|mode| ProcessingMode::parse(&mode))
            .transpose()?,
        error_code,
        path_failure_code,
        recovery_required,
        reasons,
        import_anyway: r.get(26)?,
        imported_elsewhere: r.get(27)?,
        created_at: r.get(17)?,
        updated_at: r.get(18)?,
        resume_requested: r.get::<i64>(19)? == 1,
        retirement_state: r.get(20)?,
        recycle_state: r.get(25)?,
        recovery_bytes_retained: r
            .get::<Option<String>>(20)?
            .is_some_and(|v| v == "quarantined" || v == "shared_retained")
            && r.get::<Option<String>>(25)?.as_deref() != Some("complete"),
        scan_command_id: r
            .get::<Option<String>>(23)?
            .map(|s| Uuid::parse_str(&s).map_err(|_| bad()))
            .transpose()?,
        scan_reserved: r.get::<i64>(24)? == 1,
    })
}
async fn read(c: &Connection, id: Uuid) -> Result<DownloadProcessing> {
    row(c
        .query(
            &format!("SELECT {COLUMNS} FROM {FROM} WHERE d.candidate_id=?"),
            [id.to_string()],
        )
        .await?
        .next()
        .await?
        .ok_or(Error(StatusCode::NOT_FOUND, "processing_not_found"))?)
}
fn target(value: &ReleaseTarget) -> Result<crate::db::MediaTarget> {
    match value {
        ReleaseTarget::Movies { movie_id } => Ok(crate::db::MediaTarget::Movie(*movie_id)),
        ReleaseTarget::Tv { episode_ids, .. } if episode_ids.len() == 1 => {
            Ok(crate::db::MediaTarget::Episode(episode_ids[0]))
        }
        // Singleton preflight cannot prove coverage of a pack. Never import just its first episode.
        ReleaseTarget::Tv { .. } => Err(Error(StatusCode::CONFLICT, "unsupported_download")),
    }
}
fn media(value: &ReleaseTarget) -> MediaDomain {
    match value {
        ReleaseTarget::Tv { .. } => MediaDomain::Tv,
        ReleaseTarget::Movies { .. } => MediaDomain::Movies,
    }
}
async fn policy(c: &Connection, id: Uuid, media: MediaDomain) -> Result<ProcessingPolicy> {
    // cdh_scope_authority is the reconciler's own projection, so reads cannot drift from it.
    let provider = c
        .query(
            &format!("SELECT s.provider_revision,s.desired_enabled,{TRANSFER_MODE},(SELECT protocol FROM provider_implementations WHERE implementation=v.implementation)='usenet' FROM cdh_scope_authority s JOIN providers v ON v.id=s.provider_id LEFT JOIN download_processing_policies p ON p.provider_id=s.provider_id AND p.media_type=s.media_type WHERE s.provider_id=? AND s.media_type=?"),
            params![id.to_string(), domain(media)],
        )
        .await?
        .next()
        .await?
        .ok_or(Error(StatusCode::NOT_FOUND, "provider_not_found"))?;
    let stored=c.query("SELECT provider_revision,revision,enabled,mode_override,enabled_override FROM download_processing_policies WHERE provider_id=? AND media_type=?",params![id.to_string(),domain(media)]).await?.next().await?;
    let observation=c.query("SELECT intent,enabled FROM download_refresh_schedules WHERE provider_id=? AND media_type=?",params![id.to_string(),domain(media)]).await?.next().await?;
    let (observation_suppressed, observation_enabled) = match observation {
        Some(r) => (r.get::<String>(0)? == "suppressed", r.get::<i64>(1)? == 1),
        None => (false, false),
    };
    let mut policy = ProcessingPolicy {
        observation_suppressed,
        observation_enabled,
        enabled_override: None,
        desired_enabled: provider.get::<i64>(1)? == 1,
        provider_id: id,
        media_type: media,
        provider_revision: provider.get(0)?,
        revision: None,
        enabled: false,
        mode_override: None,
        mode: ProcessingMode::parse(&provider.get::<String>(2)?)?,
        move_supported: provider.get::<i64>(3)? == 1,
    };
    if let Some(r) = stored {
        policy.provider_revision = r.get(0)?;
        policy.revision = Some(r.get(1)?);
        policy.enabled = r.get::<i64>(2)? == 1;
        policy.mode_override = r
            .get::<Option<String>>(3)?
            .map(|mode| ProcessingMode::parse(&mode))
            .transpose()?;
        policy.enabled_override = r.get::<Option<i64>>(4)?.map(|v| v == 1);
    }
    Ok(policy)
}
/// The transfer in effect for a client.
struct Transfer {
    mode: ProcessingMode,
    /// Nobody chose the mode for this client.
    inherited: bool,
    download_station: bool,
    /// What this download was submitted as. A Usenet job carries it in its name.
    token: Option<String>,
}
impl Transfer {
    /// The transfer for a completed download at a local path. The client reports that path, so the
    /// default removes files only from the output of a job hrrdarr named.
    /// Everything else is copied, unless someone chose to move this client's files.
    fn at(&self, path: &str) -> ProcessingMode {
        if matches!(self.mode, ProcessingMode::Move)
            && self.inherited
            && !self.token.as_deref().is_some_and(|token| {
                crate::providers::download::in_job_output(path, token, self.download_station)
            })
        {
            return ProcessingMode::Copy;
        }
        self.mode
    }
}
async fn authorization(c: &Connection, item: &DownloadProcessing) -> Result<Transfer> {
    let Some(r)=c.query(&format!("SELECT p.revision,p.enabled,v.revision,v.enabled,p.provider_revision,{TRANSFER_MODE},p.mode_override IS NULL,v.implementation,(SELECT h.hash FROM rss_hash_claims h WHERE h.candidate_id=?3 AND h.client_id=v.id ORDER BY h.hash LIMIT 1) FROM download_processing_policies p JOIN providers v ON v.id=p.provider_id JOIN provider_scopes s ON s.provider_id=v.id AND s.media_type=p.media_type WHERE p.provider_id=?1 AND p.media_type=?2"),params![item.provider_id.to_string(),domain(media(&item.target)),item.receipt_id.to_string()]).await?.next().await? else{return Err(Error(StatusCode::CONFLICT,"provider_changed"))};
    if r.get::<i64>(2)? != item.provider_revision
        || r.get::<i64>(4)? != item.provider_revision
        || r.get::<i64>(3)? != 1
    {
        return Err(Error(StatusCode::CONFLICT, "provider_changed"));
    }
    if r.get::<i64>(0)? != item.policy_revision || r.get::<i64>(1)? != 1 {
        return Err(Error(StatusCode::CONFLICT, "processing_disabled"));
    }
    Ok(Transfer {
        mode: ProcessingMode::parse(&r.get::<String>(5)?)?,
        inherited: r.get::<i64>(6)? == 1,
        download_station: r.get::<String>(7)? == "usenetdownloadstation",
        token: r.get(8)?,
    })
}
pub(super) fn router(db: Arc<Database>) -> Router {
    Router::new()
        .route(
            "/api/v1/queue/recover-failure",
            post(failures::recover_failure),
        )
        .route("/api/v1/queue/mark-failed", post(failures::mark_failed))
        .route(
            "/api/v1/download-processing/failure-policies/{provider_id}/{media_type}",
            get(failures::get_policy).put(failures::save_policy),
        )
        .route(
            "/api/v1/download-processing/failures/{provider_id}/{media_type}",
            get(failures::list),
        )
        .route("/api/v1/download-processing", get(list).post(process))
        .route("/api/v1/download-processing/{id}", get(detail))
        .route("/api/v1/download-processing/{id}/cancel", post(cancel))
        .route(
            "/api/v1/download-processing/policies/{provider_id}/{media_type}",
            get(get_policy).put(save_policy),
        )
        .route(
            "/api/v1/download-processing/policies/{provider_id}/{media_type}/inherit",
            axum::routing::put(reset_policy),
        )
        .layer(DefaultBodyLimit::max(8192))
        .layer(axum::middleware::from_fn(deadline))
        .with_state(db)
}
async fn deadline(request: axum::extract::Request, next: axum::middleware::Next) -> Response {
    match tokio::time::timeout(std::time::Duration::from_secs(5), next.run(request)).await {
        Ok(response) => response,
        Err(_) => Error(StatusCode::SERVICE_UNAVAILABLE, "processing_timeout").into_response(),
    }
}
async fn get_policy(
    State(db): State<Arc<Database>>,
    Path((id, m)): Path<(String, String)>,
    q: std::result::Result<Query<Empty>, QueryRejection>,
) -> Result<Json<ProcessingPolicy>> {
    q.map_err(|_| bad())?;
    let c = connection(&db).await?;
    let tx = c.transaction().await?;
    let value = policy(
        &tx,
        Uuid::parse_str(&id).map_err(|_| bad())?,
        MediaDomain::parse(&m).map_err(|_| bad())?,
    )
    .await?;
    tx.commit().await?;
    bounded(value)
}
async fn save_policy(
    State(db): State<Arc<Database>>,
    Path((id, m)): Path<(String, String)>,
    q: std::result::Result<Query<Empty>, QueryRejection>,
    input: std::result::Result<Json<ProcessingPolicyInput>, JsonRejection>,
) -> Result<Json<ProcessingPolicy>> {
    q.map_err(|_| bad())?;
    let input = input.map_err(|_| bad())?.0;
    let id = Uuid::parse_str(&id).map_err(|_| bad())?;
    let m = MediaDomain::parse(&m).map_err(|_| bad())?;
    write_policy(
        &db,
        id,
        m,
        input.provider_revision,
        input.revision,
        Some(input.enabled),
        input.mode,
    )
    .await
}
async fn reset_policy(
    State(db): State<Arc<Database>>,
    Path((id, m)): Path<(String, String)>,
    q: std::result::Result<Query<Empty>, QueryRejection>,
    input: std::result::Result<Json<ProcessingPolicyReset>, JsonRejection>,
) -> Result<Json<ProcessingPolicy>> {
    q.map_err(|_| bad())?;
    let input = input.map_err(|_| bad())?.0;
    write_policy(
        &db,
        Uuid::parse_str(&id).map_err(|_| bad())?,
        MediaDomain::parse(&m).map_err(|_| bad())?,
        input.provider_revision,
        input.revision,
        None,
        input.mode,
    )
    .await
}
async fn write_policy(
    db: &Database,
    id: Uuid,
    m: MediaDomain,
    provider_revision: i64,
    revision: Option<i64>,
    enabled: Option<bool>,
    mode: Option<ProcessingMode>,
) -> Result<Json<ProcessingPolicy>> {
    positive(provider_revision)?;
    let c = connection(db).await?;
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await?;
    let outcome=async {
        let current=policy(&tx,id,m).await?;
        if current.revision!=revision || revision.is_some_and(|v| !(1..MAX_REVISION).contains(&v)){return Err(conflict())}
        if tx.query("SELECT 1 FROM providers WHERE id=? AND revision=? AND (?=0 OR enabled=1)",params![id.to_string(),provider_revision,i64::from(enabled==Some(true))]).await?.next().await?.is_none(){return Err(Error(StatusCode::CONFLICT,"provider_changed"))}
        if matches!(mode,Some(ProcessingMode::Move)) && !current.move_supported {return Err(Error(StatusCode::BAD_REQUEST,"move_requires_usenet"))}
        // Store intent without temporarily granting authority; the same transaction reconciles it.
        tx.execute("INSERT INTO download_processing_policies(provider_id,media_type,provider_revision,revision,enabled,mode,mode_override,enabled_override)VALUES(?,?,?,1,0,'copy',?,?) ON CONFLICT(provider_id,media_type)DO UPDATE SET provider_revision=excluded.provider_revision,revision=download_processing_policies.revision+1,enabled=0,mode_override=excluded.mode_override,enabled_override=excluded.enabled_override",params![id.to_string(),domain(m),provider_revision,mode.map(ProcessingMode::text),enabled.map(i64::from)]).await?;
        crate::completed_download_handling::reconcile(&tx,Some(&id.to_string()),Some(m)).await.map_err(|e|Error(e.0,e.1))?;
        bounded(policy(&tx,id,m).await?)
    }.await;
    finish(tx, outcome).await
}

async fn requeue(
    c: &Connection,
    item: &DownloadProcessing,
    policy_revision: i64,
    timestamp: i64,
) -> Result<()> {
    let reasons = path_reasons(&item.reasons, &[], PathReasonChange::Preserve)?;
    c.execute("UPDATE download_processing SET status='queued',policy_revision=?,import_anyway=?,preflight_attempts=0,error_code=NULL,reasons_json=?,next_attempt_at=?,updated_at=? WHERE candidate_id=?",params![policy_revision,i64::from(item.import_anyway),encoded_reasons(&reasons)?,timestamp,timestamp,item.receipt_id.to_string()]).await?;
    changed(c, item, crate::health::PathDiagnosticChange::Progress).await
}
/// The user asked for another attempt, so a block for the same reason is news again.
async fn forget_block_notice(c: &Connection, id: Uuid) -> Result<()> {
    c.execute(
        "DELETE FROM download_block_notices WHERE candidate_id=?",
        [id.to_string()],
    )
    .await?;
    Ok(())
}
/// A saved mapping may be the one these imports were waiting for, so each is checked once more.
/// One that still has no usable path blocks again. The newest 100 are taken, as in one retry.
pub(crate) async fn requeue_mapping_blocked(
    c: &Connection,
    media: MediaDomain,
    host: &str,
) -> Result<()> {
    let mut rows = c.query("SELECT d.candidate_id,p.revision,v.endpoint FROM download_processing d JOIN tracked_downloads r ON r.id=d.candidate_id JOIN download_processing_policies p ON p.provider_id=r.client_id AND p.media_type=r.media_type JOIN providers v ON v.id=r.client_id WHERE d.status='blocked' AND d.error_code IN ('path_mapping_missing','path_mapping_changed') AND r.media_type=? AND r.status='observed' AND p.enabled=1 AND p.provider_revision=r.tracking_revision AND v.enabled=1 AND v.revision=r.tracking_revision AND NOT EXISTS(SELECT 1 FROM download_failures WHERE candidate_id=r.id) AND NOT EXISTS(SELECT 1 FROM rss_candidate_imports WHERE candidate_id=r.id) ORDER BY d.created_at DESC,d.candidate_id DESC LIMIT 100",[domain(media)]).await?;
    let mut waiting = Vec::new();
    while let Some(row) = rows.next().await? {
        let endpoint = row.get::<String>(2)?;
        if !url::Url::parse(&endpoint)
            .ok()
            .and_then(|url| crate::remote_paths::host(url.host_str()?).ok())
            .is_some_and(|value| value == host)
        {
            continue;
        }
        let id = Uuid::parse_str(&row.get::<String>(0)?).map_err(|_| bad())?;
        waiting.push((id, row.get::<i64>(1)?));
    }
    drop(rows);
    let timestamp = now()?;
    for (id, revision) in waiting {
        // A downloaded-folder scan continues its own receipts.
        if !scan_reserved(c, id).await? {
            requeue(c, &read(c, id).await?, revision, timestamp).await?;
        }
    }
    Ok(())
}

async fn process(
    State(db): State<Arc<Database>>,
    q: std::result::Result<Query<Empty>, QueryRejection>,
    input: std::result::Result<Json<ProcessingInput>, JsonRejection>,
) -> Result<(StatusCode, Json<Vec<DownloadProcessing>>)> {
    q.map_err(|_| bad())?;
    let input = input.map_err(|_| bad())?.0;
    let ids = input
        .receipt_ids
        .iter()
        .collect::<std::collections::BTreeSet<_>>();
    if ids.is_empty() || ids.len() > 100 || ids.len() != input.receipt_ids.len() {
        return Err(bad());
    }
    let c = connection(&db).await?;
    // The reservation outlives transaction cleanup, including cancellation of this future.
    let mut resume_guard = None;
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await?;
    let outcome = async {
        let timestamp = now()?;
        let mut rows = Vec::new();
        for id in input.receipt_ids {
            let valid=tx.query("SELECT 1 FROM tracked_downloads WHERE id=? AND status='observed' AND client_id=? AND tracking_revision=? AND media_type=? AND NOT EXISTS(SELECT 1 FROM download_failures WHERE candidate_id=tracked_downloads.id)",params![id.to_string(),input.provider_id.to_string(),input.provider_revision,domain(input.media_type)]).await?.next().await?.is_some();
            if !valid { return Err(Error(StatusCode::CONFLICT,"invalid_processing_receipt")); }
            // A scan-reserved receipt is retried only through coverage-aware scan authority.
            if scan_reserved(&tx,id).await? || tx.query("SELECT 1 FROM downloaded_scan_commands WHERE candidate_id=? AND NOT EXISTS(SELECT 1 FROM download_processing d WHERE d.candidate_id=downloaded_scan_commands.candidate_id)",[id.to_string()]).await?.next().await?.is_some() { return Err(reserved_by_scan()); }
            let mut existing = match read(&tx,id).await {
                Ok(row) => Some(row),
                Err(Error(StatusCode::NOT_FOUND,"processing_not_found")) => None,
                Err(e) => return Err(e),
            };
            // A failed stage creation has no transferable plan if the source changed.
            // Cancel and re-admit in one transaction, including current policy checks.
            if let Some(item) = existing.as_ref()
                && item.import_phase.as_deref() == Some("staging")
                && item.recovery_required && !item.resume_requested
            {
                if resume_guard.is_none() {
                    resume_guard = Some(crate::import::acquire_resume_guard(&db).map_err(|e| Error(StatusCode::CONFLICT,e.code()))?);
                }
                if release_unstaged(&tx,item).await? {
                    cancel_unlinked(&tx,item).await?;
                    existing = Some(read(&tx,id).await?);
                }
            }
            if let Some(item) = existing.as_ref().filter(|r| r.operation_id.is_some()) {
                if item.import_phase.as_deref() != Some("complete") {
                    if !matches!(item.status,ProcessingStatus::Importing) || !item.recovery_required { return Err(conflict()); }
                    if resume_guard.is_none() {
                        resume_guard = Some(crate::import::acquire_resume_guard(&db).map_err(|e| Error(StatusCode::CONFLICT,e.code()))?);
                    }
                    forget_block_notice(&tx, id).await?;
                    // A linked journal retains recovery authority when new-import policy is disabled.
                    if tx.execute("UPDATE download_processing SET resume_requested=1,next_attempt_at=?,updated_at=? WHERE candidate_id=? AND status='importing' AND total_preflight_attempts=?",params![timestamp,timestamp,id.to_string(),item.total_preflight_attempts]).await? != 1 { return Err(conflict()); }
                    changed(&tx,item,crate::health::PathDiagnosticChange::Progress).await?;
                }
            } else {
                let policy = policy(&tx,input.provider_id,input.media_type).await?;
                if !policy.enabled || policy.provider_revision!=input.provider_revision { return Err(Error(StatusCode::CONFLICT,"processing_disabled")); }
                let revision = policy.revision.ok_or_else(bad)?;
                if let Some(mut item) = existing {
                    // The choice is stored when the item is queued again. A waiting item was not
                    // refused, so there is nothing to accept yet.
                    if input.import_anyway && !item.import_anyway
                        && matches!(item.status,ProcessingStatus::Queued|ProcessingStatus::Checking) {
                        return Err(conflict());
                    }
                    item.import_anyway |= input.import_anyway;
                    if matches!(item.status,ProcessingStatus::Blocked|ProcessingStatus::Cancelled) {
                        forget_block_notice(&tx, id).await?;
                        requeue(&tx,&item,revision,timestamp).await?;
                    }
                } else {
                    tx.execute("INSERT INTO download_processing(candidate_id,policy_revision,status,next_attempt_at,created_at,updated_at,import_anyway)VALUES(?,?,'queued',?,?,?,?)",params![id.to_string(),revision,timestamp,timestamp,timestamp,i64::from(input.import_anyway)]).await?;
                }
            }
            rows.push(read(&tx,id).await?);
        }
        bounded(rows)
    }.await;
    let result = finish(tx, outcome).await;
    drop(resume_guard);
    Ok((StatusCode::ACCEPTED, result?))
}

async fn list(
    State(db): State<Arc<Database>>,
    q: std::result::Result<Query<ProcessingQuery>, QueryRejection>,
) -> Result<Json<ApiPage<DownloadProcessing>>> {
    let q = q.map_err(|_| bad())?.0;
    if q.limit == 0 || q.limit > 100 || q.offset > 10000 {
        return Err(bad());
    }
    let c = connection(&db).await?;
    let tx = c
        .transaction_with_behavior(TransactionBehavior::ReadOnly)
        .await?;
    let outcome=async{
        let provider=q.provider_id.map(|v|v.to_string());let media=q.media_type.map(domain);let status=q.status.map(ProcessingStatus::text);let receipt=q.receipt_id.map(|v|v.to_string());
        let filter="(? IS NULL OR r.client_id=?) AND (? IS NULL OR r.media_type=?) AND (? IS NULL OR d.status=?) AND (? IS NULL OR d.candidate_id=?)";
        let total=tx.query(&format!("SELECT count(*) FROM {FROM} WHERE {filter}"),params![provider.clone(),provider.clone(),media,media,status,status,receipt.clone(),receipt.clone()]).await?.next().await?.ok_or_else(bad)?.get::<i64>(0)?;
        let mut result=tx.query(&format!("SELECT {COLUMNS} FROM {FROM} WHERE {filter} ORDER BY d.created_at DESC,d.candidate_id DESC LIMIT ? OFFSET ?"),params![provider.clone(),provider,media,media,status,status,receipt.clone(),receipt,i64::from(q.limit),i64::from(q.offset)]).await?;
        let mut items=Vec::new();while let Some(r)=result.next().await?{items.push(row(r)?)}
        drop(result);
        for item in &mut items { explain_unclaimed(&tx,item).await?; }
        bounded(ApiPage{items,total,limit:q.limit,offset:q.offset})
    }.await;
    finish(tx, outcome).await
}
async fn detail(
    State(db): State<Arc<Database>>,
    Path(id): Path<String>,
    q: std::result::Result<Query<Empty>, QueryRejection>,
) -> Result<Json<DownloadProcessing>> {
    q.map_err(|_| bad())?;
    let c = connection(&db).await?;
    let mut item = read(&c, Uuid::parse_str(&id).map_err(|_| bad())?).await?;
    explain_unclaimed(&c, &mut item).await?;
    bounded(item)
}
/// A scan that ended before it took the receipt cannot settle it, so its error is added when the
/// receipt is read.
async fn explain_unclaimed(c: &Connection, item: &mut DownloadProcessing) -> Result<()> {
    if matches!(item.status, ProcessingStatus::Blocked)
        && let Some(started) = item.reasons.iter().position(|r| r == SCAN_STARTED)
        && let Some(code) =
            unclaimed_failure(c, item.receipt_id, item.total_preflight_attempts).await?
    {
        item.reasons[started] = code;
    }
    Ok(())
}
async fn cancel(
    State(db): State<Arc<Database>>,
    Path(id): Path<String>,
    q: std::result::Result<Query<Empty>, QueryRejection>,
) -> Result<Json<DownloadProcessing>> {
    q.map_err(|_| bad())?;
    let id = Uuid::parse_str(&id).map_err(|_| bad())?;
    let c = connection(&db).await?;
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await?;
    let outcome = async {
        if scan_pending(&tx, id).await? {
            return Err(reserved_by_scan());
        }
        stop(&tx, id).await?;
        bounded(read(&tx, id).await?)
    }
    .await;
    finish(tx, outcome).await
}
async fn release_unstaged(c: &Connection, item: &DownloadProcessing) -> Result<bool> {
    let operation = item.operation_id.ok_or_else(bad)?.to_string();
    if !item.recovery_required || item.resume_requested || c.is_autocommit()
        || c.query("SELECT 1 FROM downloaded_scan_commands WHERE candidate_id=? UNION ALL SELECT 1 FROM manual_import_commands WHERE operation_id=?", params![item.receipt_id.to_string(),operation.clone()]).await?.next().await?.is_some()
        || !crate::import::stopped_before_stage(c, operation.clone()).await
            .map_err(|e| Error(StatusCode::CONFLICT, e.code()))?
    {
        return Ok(false);
    }
    if c.execute(
        "DELETE FROM rss_candidate_imports WHERE candidate_id=? AND operation_id=?",
        params![item.receipt_id.to_string(), operation.clone()],
    )
    .await?
        != 1
    {
        return Err(conflict());
    }
    c.execute(
        "DELETE FROM import_journal WHERE operation_id=?",
        [operation.as_str()],
    )
    .await?;
    c.execute("DELETE FROM operations WHERE id=?", [operation.as_str()])
        .await?;
    Ok(true)
}

/// Cancel import work that has not started a transfer.
async fn stop(c: &Connection, id: Uuid) -> Result<()> {
    let item = read(c, id).await?;
    if scan_reserved(c, id).await? {
        return Err(reserved_by_scan());
    }
    if item.operation_id.is_some() && !release_unstaged(c, &item).await? {
        return Err(conflict());
    }
    cancel_unlinked(c, &item).await
}

async fn cancel_unlinked(c: &Connection, item: &DownloadProcessing) -> Result<()> {
    let id = item.receipt_id;
    let reasons = path_reasons(&item.reasons, &[], PathReasonChange::Preserve)?;
    c.execute(
        "UPDATE download_processing SET status='cancelled',error_code=NULL,reasons_json=?,updated_at=? WHERE candidate_id=?",
        params![encoded_reasons(&reasons)?, now()?, id.to_string()],
    )
    .await?;
    changed(c, item, crate::health::PathDiagnosticChange::Progress).await
}
/// Continue imports that were parked because their import policy was off, or changed under them.
/// Every edit of the client does that for a moment.
async fn resume_parked(c: &Connection, scope: RefreshTarget, timestamp: i64) -> Result<()> {
    let mut rows = c
        .query(
            "SELECT d.candidate_id,p.revision FROM download_processing d
             JOIN tracked_downloads r ON r.id=d.candidate_id JOIN providers v ON v.id=r.client_id AND v.revision=r.tracking_revision
             JOIN download_processing_policies p ON p.provider_id=r.client_id AND p.media_type=r.media_type
             WHERE d.status='blocked' AND d.error_code IN ('processing_disabled','provider_changed')
               AND r.client_id=? AND r.media_type=? AND r.status='observed'
               AND v.enabled=1 AND p.enabled=1 AND p.provider_revision=v.revision AND p.revision!=d.policy_revision
               AND NOT EXISTS(SELECT 1 FROM download_failures WHERE candidate_id=r.id)
               AND NOT EXISTS(SELECT 1 FROM rss_candidate_imports WHERE candidate_id=r.id)
             ORDER BY d.created_at,d.candidate_id LIMIT 100",
            params![scope.provider_id.to_string(), domain(scope.media_type)],
        )
        .await?;
    let mut parked = Vec::new();
    while let Some(row) = rows.next().await? {
        let id = Uuid::parse_str(&row.get::<String>(0)?).map_err(|_| bad())?;
        parked.push((id, row.get::<i64>(1)?));
    }
    drop(rows);
    for (id, revision) in parked {
        if !scan_reserved(c, id).await? {
            requeue(c, &read(c, id).await?, revision, timestamp).await?;
        }
    }
    Ok(())
}

/// Drop a refused or waiting import, so that its download can be given up. Returns false when an
/// import or a folder scan already owns the download. A scan that has not taken the download yet
/// does not count: it refuses one that was given up.
pub(super) async fn abandon(c: &Connection, id: Uuid) -> Result<bool> {
    if scan_reserved(c, id).await? {
        // The row stays as it is, because it refers to what the scan did.
        return Ok(c
            .query(
                concat!(
                    "SELECT 1 FROM download_processing p WHERE p.candidate_id=? AND p.status='blocked' AND NOT ",
                    failures::scan_busy_sql!("p.candidate_id")
                ),
                [id.to_string()],
            )
            .await?
            .next()
            .await?
            .is_some());
    }
    match stop(c, id).await {
        Ok(()) | Err(Error(StatusCode::NOT_FOUND, _)) => Ok(true),
        Err(Error(StatusCode::CONFLICT, _)) => Ok(false),
        Err(error) => Err(error),
    }
}

pub(super) async fn observe(
    c: &Connection,
    scope: RefreshTarget,
    revision: i64,
    listing: &crate::providers::Listing,
    timestamp: i64,
) -> Result<()> {
    let items = listing.items.as_slice();
    failures::observe(c, scope, revision, items, timestamp).await?;
    client_control::settle_removals(c, scope, listing).await?;
    failures::release_imported(c, scope, items).await?;
    failures::release_vanished(c, scope, listing, timestamp).await?;
    resume_parked(c, scope, timestamp).await?;
    for item in items.iter().filter(|item| item.completed) {
        c.execute("INSERT INTO download_processing(candidate_id,policy_revision,status,next_attempt_at,created_at,updated_at) SELECT r.id,p.revision,'queued',?,?,? FROM tracked_downloads r JOIN download_processing_policies p ON p.provider_id=r.client_id AND p.media_type=r.media_type WHERE r.status='observed' AND r.client_id=? AND r.tracking_revision=? AND r.media_type=? AND r.observed_hash=? AND p.enabled=1 AND p.provider_revision=r.tracking_revision AND NOT EXISTS(SELECT 1 FROM download_failures WHERE candidate_id=r.id) AND NOT EXISTS(SELECT 1 FROM download_processing d WHERE d.candidate_id=r.id) AND NOT EXISTS(SELECT 1 FROM downloaded_scan_commands s WHERE s.candidate_id=r.id)",params![timestamp,timestamp,timestamp,scope.provider_id.to_string(),revision,domain(scope.media_type),item.hash.clone()]).await?;
    }
    Ok(())
}
// One page per transaction, both at startup and before each worker turn.
// The ready index serves this order. A checking receipt leaves that state on
// recovery, so the committed state is the cursor even across another restart.
const RECOVERY_PAGE: i64 = 16;
/// How long a prepared import waits before the import policy is checked again.
const POLICY_RETRY_SECONDS: i64 = 60;
pub(super) async fn recover(c: &Connection, _timestamp: i64, code: &str) -> Result<()> {
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await?;
    let outcome = async {
        let mut rows=tx.query(&format!(
            "SELECT candidate_id FROM download_processing WHERE status='checking' AND NOT {SCAN_RESERVED}
             ORDER BY next_attempt_at,created_at,candidate_id LIMIT ?"
        ),[RECOVERY_PAGE]).await?;
        let mut ids=Vec::new();
        while let Some(row)=rows.next().await? {
            ids.push(Uuid::parse_str(&row.get::<String>(0)?).map_err(|_|bad())?);
        }
        drop(rows);
        for id in ids {
            let item=read(&tx,id).await?;
            failure_in(&tx,&item,code,vec![code.into()],None,true,None).await?;
        }
        Ok(())
    }.await;
    finish(tx, outcome).await
}

// Queued work has no interrupted attempt. Revalidate it when selected instead
// of sweeping all authorized (including deferred) receipts on every turn.
async fn park_disabled(c: &Connection, item: &DownloadProcessing, timestamp: i64) -> Result<()> {
    let reasons = path_reasons(&item.reasons, &[], PathReasonChange::Preserve)?;
    if c.execute(
        "UPDATE download_processing SET status='blocked',error_code='processing_disabled',reasons_json=?,updated_at=?
         WHERE candidate_id=? AND status='queued' AND total_preflight_attempts=?",
        params![encoded_reasons(&reasons)?,timestamp,item.receipt_id.to_string(),item.total_preflight_attempts]
    ).await?!=1 {return Err(conflict());}
    changed(c, item, crate::health::PathDiagnosticChange::Progress).await
}

// Once the scheduler selects a disabled receipt, amortize the transaction
// over adjacent due receipts. Stop at the first authorized item. No other
// receipt is claimed or dispatched outside normal scheduling order.
async fn park_due_page(c: &Connection, first: &DownloadProcessing, timestamp: i64) -> Result<()> {
    park_disabled(c, first, timestamp).await?;
    let mut rows=c.query(
        "SELECT candidate_id FROM download_processing WHERE status='queued' AND next_attempt_at<=?
         ORDER BY next_attempt_at,created_at,candidate_id LIMIT ?",
        params![timestamp,RECOVERY_PAGE-1]
    ).await?;
    let mut ids = Vec::new();
    while let Some(row) = rows.next().await? {
        ids.push(Uuid::parse_str(&row.get::<String>(0)?).map_err(|_| bad())?);
    }
    drop(rows);
    for id in ids {
        if scan_reserved(c, id).await? {
            continue;
        }
        let item = read(c, id).await?;
        match authorization(c, &item).await {
            Ok(_) => break,
            Err(error) if matches!(error.1, "provider_changed" | "processing_disabled") => {
                park_disabled(c, &item, timestamp).await?
            }
            Err(error) => return Err(error),
        }
    }
    Ok(())
}
pub(super) async fn claim(c: &Connection, id: Uuid, timestamp: i64) -> Result<DownloadProcessing> {
    if c.is_autocommit() {
        return Err(bad());
    }
    let item = read(c, id).await?;
    if matches!(item.status, ProcessingStatus::Importing) {
        return Ok(item);
    }
    if !matches!(item.status, ProcessingStatus::Queued) {
        return Err(conflict());
    }
    if scan_reserved(c, id).await? {
        return Err(reserved_by_scan());
    }
    if let Err(error) = authorization(c, &item).await {
        if !matches!(error.1, "provider_changed" | "processing_disabled") {
            return Err(error);
        }
        park_due_page(c, &item, timestamp).await?;
        return read(c, id).await;
    }
    if item.total_preflight_attempts >= MAX_REVISION {
        return Err(conflict());
    }
    let reasons = path_reasons(&item.reasons, &[], PathReasonChange::Admission)?;
    if c.execute("UPDATE download_processing SET status='checking',preflight_attempts=preflight_attempts+1,total_preflight_attempts=total_preflight_attempts+1,error_code=NULL,reasons_json=?,updated_at=? WHERE candidate_id=? AND status='queued' AND total_preflight_attempts=?",params![encoded_reasons(&reasons)?,timestamp,id.to_string(),item.total_preflight_attempts]).await? != 1 { return Err(conflict()); }
    changed(c, &item, crate::health::PathDiagnosticChange::Admission).await?;
    read(c, id).await
}
/// An edit of the client changes the revision of the receipt, but not the attempt. The attempt still
/// has to end: `authorization` then parks it, and the next refresh takes it up again.
fn same_attempt(current: &DownloadProcessing, captured: &DownloadProcessing) -> bool {
    current.receipt_id == captured.receipt_id
        && current.target == captured.target
        && current.provider_id == captured.provider_id
        && current.policy_revision == captured.policy_revision
        && current.remote_id == captured.remote_id
        && current.total_preflight_attempts == captured.total_preflight_attempts
        && current.operation_id == captured.operation_id
}
struct MappingFence {
    mapping: Option<crate::remote_paths::MappingRef>,
    path: String,
    host: String,
}
async fn blocked(
    c: &Connection,
    item: &DownloadProcessing,
    code: &str,
    reasons: Vec<String>,
    marker: Option<&str>,
) -> Result<()> {
    persist_failure(c, item, code, reasons, marker, false, None).await
}
async fn persist_failure(
    c: &Connection,
    item: &DownloadProcessing,
    code: &str,
    reasons: Vec<String>,
    marker: Option<&str>,
    allow_retry: bool,
    mapping: Option<&MappingFence>,
) -> Result<()> {
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await?;
    let outcome = failure_in(&tx, item, code, reasons, marker, allow_retry, mapping).await;
    finish(tx, outcome).await
}
async fn failure_in(
    c: &Connection,
    item: &DownloadProcessing,
    code: &str,
    mut reasons: Vec<String>,
    mut marker: Option<&str>,
    allow_retry: bool,
    mapping: Option<&MappingFence>,
) -> Result<()> {
    if c.is_autocommit() {
        return Err(bad());
    }
    let current = read(c, item.receipt_id).await?;
    if !same_attempt(&current, item)
        || current.operation_id.is_some()
        || !matches!(current.status, ProcessingStatus::Checking)
    {
        return Ok(());
    }
    let mut code = match code {
        "command_storage_error" | "invalid_command_request" => "storage_error",
        other => other,
    };
    // A changed authority is a current generic fact, not evidence about the old mapped path.
    let authorized = match authorization(c, &current).await {
        Ok(_) => true,
        Err(error) if matches!(error.1, "provider_changed" | "processing_disabled") => {
            code = error.1;
            reasons = vec![code.into()];
            marker = None;
            false
        }
        Err(error) => return Err(error),
    };
    if authorized && let Some(mapping) = mapping {
        let matches = crate::remote_paths::still_selected(
            c,
            media(&item.target),
            &mapping.host,
            &mapping.path,
            mapping.mapping,
        )
        .await
        .map_err(|_| Error(StatusCode::SERVICE_UNAVAILABLE, "command_storage_error"))?;
        if !matches {
            code = "path_mapping_changed";
            reasons = vec![code.into()];
            marker = Some("hc021_mapping_changed");
        }
    }
    let reasons = path_reasons(
        &current.reasons,
        &reasons,
        match marker {
            Some(code) => PathReasonChange::Failure(code),
            // The files were read and refused, and no import started. Nothing is unresolved.
            None if code == "quality_rejected"
                && current.operation_id.is_none()
                && current.reasons.first().map(String::as_str) == Some(PATH_MARKER) =>
            {
                PathReasonChange::Complete
            }
            None => PathReasonChange::Preserve,
        },
    )?;
    let retry = authorized
        && allow_retry
        && matches!(
            code,
            "interrupted"
                | "storage_error"
                | "download_timeout"
                | "download_unavailable"
                | "custom_format_busy"
                | "custom_format_timeout"
                | "custom_format_worker_failed"
                | "custom_format_state_changed"
        )
        && current.preflight_attempts < 3;
    let timestamp = now()?;
    let rejected_file = authorized
        && code == "download_failed"
        && reasons
            .iter()
            .any(|reason| reason == "blocked_file_extension");
    let status = if rejected_file {
        "cancelled"
    } else if retry {
        "queued"
    } else {
        "blocked"
    };
    let next = if retry {
        timestamp + (1i64 << current.preflight_attempts)
    } else {
        current.next_attempt_at
    };
    if c.execute("UPDATE download_processing SET status=?,error_code=?,reasons_json=?,next_attempt_at=?,updated_at=? WHERE candidate_id=? AND status='checking' AND total_preflight_attempts=?",params![status,code,encoded_reasons(&reasons)?,next,timestamp,item.receipt_id.to_string(),item.total_preflight_attempts]).await? != 1 { return Err(conflict()); }
    if rejected_file {
        c.execute(
            "INSERT INTO download_failures(candidate_id,failed_at,manual,policy_revision,blocklisted,replacement)
             SELECT r.id,?1,0,p.revision,coalesce(p.blocklist,1),
                    CASE WHEN coalesce(p.retry,1)=1 THEN 'pending' ELSE 'disabled' END
             FROM rss_candidates r LEFT JOIN download_failure_policies p
               ON p.provider_id=r.client_id AND p.media_type=r.media_type WHERE r.id=?2",
            params![timestamp, item.receipt_id.to_string()],
        )
        .await?;
    }
    changed(c, &current, crate::health::PathDiagnosticChange::Failure).await
}
fn processing_error(code: &str) -> &'static str {
    match code {
        "provider_changed" => "provider_changed",
        "processing_disabled" => "processing_disabled",
        "refresh_timeout" => "download_timeout",
        "target_changed" => "target_changed",
        "import_busy" => "import_busy",
        "source_unavailable" => "source_unavailable",
        // Transient: preflight_failure requeues these (bounded) instead of blocking.
        "import_error" | "storage_error" => "storage_error",
        "custom_format_busy" => "custom_format_busy",
        "custom_format_timeout" => "custom_format_timeout",
        "custom_format_worker_failed" => "custom_format_worker_failed",
        _ => "import_conflict",
    }
}
// Matcher admission, timeouts and storage reads are transient; only a decided rejection blocks.
fn preflight_evaluation_error(code: &'static str) -> Error {
    match code {
        "release_storage_error" => Error(StatusCode::SERVICE_UNAVAILABLE, "storage_error"),
        "custom_format_busy"
        | "custom_format_timeout"
        | "custom_format_worker_failed"
        | "custom_format_state_changed" => Error(StatusCode::SERVICE_UNAVAILABLE, code),
        _ => Error(StatusCode::CONFLICT, "quality_rejected"),
    }
}
pub(super) async fn run(
    db: &Arc<Database>,
    client: &crate::providers::RefreshClient,
    item: DownloadProcessing,
) -> Result<()> {
    // A disabled claim commits a terminal transition without external I/O.
    if matches!(item.status, ProcessingStatus::Blocked) {
        return Ok(());
    }
    let c = connection(db).await?;
    if item.operation_id.is_some() {
        return advance_import(db, &c, item).await;
    }
    if let Err(Error(_, code)) = preflight(db, client, &item).await {
        persist_failure(&c, &item, code, vec![code.into()], None, true, None).await?;
    }
    Ok(())
}
/// The most bytes of file names one scan can carry.
const MAX_CLIENT_FILES_BYTES: usize = 1024 * 1024;
#[derive(Debug, PartialEq)]
struct DownloadRoot {
    path: String,
    /// The video files the client listed below `path`, or `path` itself if it is a file. Another
    /// download can keep files in the same folder, so the scan takes only these. None when the
    /// folder belongs to this download.
    files: Option<Vec<String>>,
}
/// The file or folder that holds this download, or why there is none.
fn download_root(
    details: &crate::providers::download::DownloadDetails,
) -> std::result::Result<DownloadRoot, Refusal> {
    let conflict = |code| Refusal::Error(Error(StatusCode::CONFLICT, code));
    let mut roots = std::collections::BTreeSet::new();
    let mut listed = Vec::new();
    for file in &details.files {
        let parts: Vec<_> = file.name.split(['/', '\\']).collect();
        if parts
            .iter()
            .any(|p| p.is_empty() || *p == "." || *p == ".." || p.contains(':'))
        {
            return Err(conflict("invalid_download_files"));
        }
        let video = parts[parts.len() - 1]
            .rsplit_once('.')
            .is_some_and(|(_, e)| crate::search::downloaded::scan_extension_supported(e, true));
        if file.progress < 1.0 {
            if file.priority != 0 {
                return Err(conflict("download_not_complete"));
            }
            // The scan reads the folder, so it would take an unfinished file for a whole one.
            if video {
                return Err(Refusal::Reason("download_partly_selected"));
            }
        }
        // A path the client calls a file can still be a folder on disk. Its own name then admits
        // nothing below it. A file deselected after it finished is not imported either.
        if file.priority != 0 && (video || parts.len() == 1) {
            listed.push(parts[usize::from(parts.len() > 1)..].join("/"));
        }
        roots.insert(parts[0]);
    }
    let folder = details.save_path.trim_end_matches(['/', '\\']);
    if details.files.is_empty() || folder.is_empty() {
        return Err(conflict("invalid_download_files"));
    }
    if details.own_folder {
        return Ok(DownloadRoot {
            path: folder.to_owned(),
            files: None,
        });
    }
    let separator = if details.save_path.contains('\\') {
        '\\'
    } else {
        '/'
    };
    match roots.first() {
        Some(root) if roots.len() == 1 => Ok(DownloadRoot {
            path: format!("{folder}{separator}{root}"),
            files: Some(listed),
        }),
        // Loose files share their folder with other downloads, which a scan would import too.
        _ => Err(Refusal::Reason("download_without_folder")),
    }
}
enum Refusal {
    Error(Error),
    Reason(&'static str),
}
/// The reason a blocked receipt carries while the scan of its last attempt may still settle it.
const SCAN_STARTED: &str = "downloaded_scan_started";
/// The scan one preflight attempt starts. A repeated attempt finds its predecessor's by this ID.
fn handoff_scan(receipt: Uuid, attempt: i64) -> Uuid {
    let digest = crate::db::sha256_hex(format!("pack-scan:{receipt}:{attempt}").as_bytes());
    let mut bytes = [0u8; 16];
    for (i, byte) in bytes.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&digest[i * 2..i * 2 + 2], 16).unwrap_or_default();
    }
    uuid::Builder::from_random_bytes(bytes).into_uuid()
}
/// Why the scan of one preflight attempt ended without taking the receipt, if it did.
async fn unclaimed_failure(c: &Connection, receipt: Uuid, attempt: i64) -> Result<Option<String>> {
    Ok(c.query(
        "SELECT coalesce(error_code,'scan_cancelled') FROM downloaded_scan_commands WHERE id=? AND candidate_id IS NULL AND status IN ('failed','cancelled')",
        [handoff_scan(receipt, attempt).to_string()],
    )
    .await?
    .next()
    .await?
    .map(|r| r.get::<String>(0))
    .transpose()?)
}
/// Starts a tracked scan of a completed download that covers several episodes. The scan imports
/// each file on its own, resumes after a restart, and settles this receipt: imported once every
/// episode is, otherwise blocked with what is missing.
async fn hand_to_scan(
    c: &Connection,
    item: &DownloadProcessing,
    host: &str,
    local_watch: bool,
    details: &crate::providers::download::DownloadDetails,
) -> Result<()> {
    let DownloadRoot { path: root, files } = match download_root(details) {
        Ok(root) => root,
        Err(Refusal::Error(error)) => return Err(error),
        Err(Refusal::Reason(reason)) => {
            return blocked(c, item, "unsupported_download", vec![reason.into()], None).await;
        }
    };
    // Read before the path is resolved, so that a change in between stops the scan.
    let host_key = host.to_lowercase();
    let rules = c
        .query(
            &format!("SELECT {}", crate::import::MAPPING_RULES),
            params![domain(media(&item.target)), host_key.clone()],
        )
        .await?
        .next()
        .await?
        .ok_or_else(bad)?
        .get::<String>(0)?;
    let mapping_fence = serde_json::json!({"host":host_key,"rules":rules}).to_string();
    let mapped = crate::remote_paths::resolve(
        c,
        media(&item.target),
        crate::remote_paths::ResolveInput {
            host: host.to_owned(),
            path: root.clone(),
            direction: crate::remote_paths::Direction::RemoteToLocal,
        },
    )
    .await
    .map_err(|_| Error(StatusCode::CONFLICT, "path_mapping_missing"))?;
    let usable = match mapped.mapping() {
        Some(_) => !local_watch || mapped.output == root,
        None => crate::remote_paths::exists_unmapped(host, &mapped.output).await,
    };
    if !usable {
        return blocked(
            c,
            item,
            "path_mapping_missing",
            vec!["path_mapping_missing".into()],
            Some("hc021_mapping_missing"),
        )
        .await;
    }
    let path = mapped.output.trim_end_matches('/').to_owned();
    let files = files
        .map(|files| serde_json::to_string(&files).map_err(|_| bad()))
        .transpose()?;
    if files
        .as_ref()
        .is_some_and(|f| f.len() > MAX_CLIENT_FILES_BYTES)
    {
        return Err(Error(StatusCode::CONFLICT, "invalid_download_files"));
    }
    let attempt = item.total_preflight_attempts;
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await?;
    let outcome = async {
        let current = read(&tx, item.receipt_id).await?;
        if !same_attempt(&current, item) || !matches!(current.status, ProcessingStatus::Checking) {
            return Ok(());
        }
        let transfer = authorization(&tx, &current).await?.at(&path);
        // A scan resolves copy or move. It tries a hardlink first for each file of a torrent, and
        // copies each file that cannot be removed from its folder.
        let requested = if matches!(transfer, ProcessingMode::Move) {
            "move"
        } else {
            "copy"
        };
        // The previous attempt's scan ended without taking the receipt: another would end the same.
        let failed = if current.preflight_attempts > 1 {
            unclaimed_failure(&tx, item.receipt_id, attempt - 1).await?
        } else {
            None
        };
        if let Some(code) = failed {
            return failure_in(&tx, item, "import_failed", vec![code], None, false, None).await;
        }
        let timestamp = now()?;
        if !scan_pending(&tx, item.receipt_id).await? {
            if command_capacity(&tx).await? >= MAX_COMMANDS {
                return Err(Error(StatusCode::SERVICE_UNAVAILABLE, "storage_error"));
            }
            tx.execute(
                "INSERT INTO downloaded_scan_commands(id,media_type,source_path,requested_mode,requested_provider_id,requested_remote_id,priority,ready_order_at,next_attempt_at,created_at,client_files_json,mapping_json,prefer_hardlink,automatic) VALUES(?,?,?,?,?,?,0,?,?,?,?,?,?,1)",
                params![
                    handoff_scan(item.receipt_id, attempt).to_string(),
                    domain(media(&item.target)),
                    path,
                    requested,
                    item.provider_id.to_string(),
                    item.remote_id.clone(),
                    timestamp,
                    timestamp,
                    timestamp,
                    files,
                    mapping_fence,
                    matches!(transfer, ProcessingMode::Hardlink)
                ],
            )
            .await?;
        }
        let reasons = path_reasons(&current.reasons, &[], PathReasonChange::Preserve)?;
        // The last attempt cannot be queued again; the scan settles a blocked receipt as well.
        let (status, error, reasons) = if current.preflight_attempts < 3 {
            ("queued", None, reasons)
        } else {
            (
                "blocked",
                Some("import_failed"),
                path_reasons(
                    &current.reasons,
                    &[SCAN_STARTED.into()],
                    PathReasonChange::Preserve,
                )?,
            )
        };
        if tx
            .execute(
                "UPDATE download_processing SET status=?,error_code=?,reasons_json=?,next_attempt_at=?,updated_at=? WHERE candidate_id=? AND status='checking' AND total_preflight_attempts=?",
                params![
                    status,
                    error,
                    encoded_reasons(&reasons)?,
                    timestamp + SCAN_HANDOFF_SECONDS,
                    timestamp,
                    item.receipt_id.to_string(),
                    attempt
                ],
            )
            .await?
            != 1
        {
            return Err(conflict());
        }
        changed(&tx, &current, crate::health::PathDiagnosticChange::Progress).await
    }
    .await;
    finish(tx, outcome).await
}
/// Whether the title of a download left the library after its grab.
async fn title_removed(c: &Connection, target: &ReleaseTarget) -> Result<bool> {
    let (sql, id) = match target {
        ReleaseTarget::Tv { series_id, .. } => ("SELECT 1 FROM series WHERE id=?", *series_id),
        ReleaseTarget::Movies { movie_id } => ("SELECT 1 FROM movies WHERE id=?", *movie_id),
    };
    Ok(c.query(sql, [id]).await?.next().await?.is_none())
}
async fn preflight(
    db: &Arc<Database>,
    client: &crate::providers::RefreshClient,
    item: &DownloadProcessing,
) -> Result<()> {
    let c = connection(db).await?;
    let transfer = authorization(&c, item).await?;
    // A pack or a double episode is imported by a scan, which proves every episode it covers.
    let (target, several) = match &item.target {
        ReleaseTarget::Tv { episode_ids, .. } if episode_ids.len() > 1 => {
            (crate::db::MediaTarget::Episode(episode_ids[0]), true)
        }
        single => (target(single)?, false),
    };
    let observed = match client
        .inspect_download(
            &item.provider_id.to_string(),
            item.provider_revision,
            &target,
            &item.remote_id,
        )
        .await
    {
        Ok(observed) => observed,
        // Usenet output folders are listed locally, so an unmapped output blocks like an unmapped file.
        Err(e) if e.code == "path_mapping_missing" => {
            blocked(
                &c,
                item,
                "path_mapping_missing",
                vec!["path_mapping_missing".into()],
                Some("hc021_mapping_missing"),
            )
            .await?;
            return Ok(());
        }
        Err(e) => {
            return Err(Error(
                StatusCode::CONFLICT,
                match e.code {
                    "provider_changed" => "provider_changed",
                    "refresh_timeout" => "download_timeout",
                    _ => "download_unavailable",
                },
            ));
        }
    };
    let details = observed.details;
    if matches!(
        details.item.status,
        crate::providers::qbittorrent::DownloadStatus::Failed
    ) {
        return Err(Error(StatusCode::CONFLICT, "download_failed"));
    }
    if !details.item.completed {
        return Err(Error(StatusCode::CONFLICT, "download_not_complete"));
    }
    if title_removed(&c, &item.target).await? {
        return blocked(
            &c,
            item,
            "target_changed",
            vec!["title_removed".into()],
            None,
        )
        .await;
    }
    if let Some(policy) = super::znab_policy::Policy::read(&c, item.receipt_id).await?
        && details
            .files
            .iter()
            .any(|file| file.priority != 0 && policy.blocked(file.name.as_bytes()))
    {
        return blocked(
            &c,
            item,
            "download_failed",
            vec!["blocked_file_extension".into()],
            None,
        )
        .await;
    }
    if several {
        return hand_to_scan(&c, item, &observed.host, observed.local_watch, &details).await;
    }
    let mut accepted: Option<crate::import::OwnedImport> = None;
    let mut vetoes = Vec::new();
    let mut reasons = Vec::new();
    let mut choice = false;
    let described = crate::search::downloaded::described_by_release(
        details
            .files
            .iter()
            .enumerate()
            .filter(|(_, file)| file.priority != 0)
            .map(|(index, file)| (index, file.name.as_str(), file.size_bytes)),
        matches!(target, crate::db::MediaTarget::Episode(_)),
    );
    for (index, file) in details.files.iter().enumerate() {
        if file.priority == 0 {
            continue;
        }
        if file.progress < 1.0 {
            return Err(Error(StatusCode::CONFLICT, "download_not_complete"));
        }
        let parts: Vec<_> = file.name.split(['/', '\\']).collect();
        if parts.is_empty()
            || parts
                .iter()
                .any(|p| p.is_empty() || *p == "." || *p == ".." || p.contains(':'))
        {
            return Err(Error(StatusCode::CONFLICT, "invalid_download_files"));
        }
        let result = match crate::search::downloaded::evaluate_receipt(
            &c,
            &target,
            &file.name,
            file.size_bytes,
            &item.receipt_id.to_string(),
            described == Some(index),
        )
        .await
        {
            Ok(result) => result,
            Err(crate::search::SearchError("naming_render_failed")) => {
                return blocked(
                    &c,
                    item,
                    "unsupported_download",
                    vec!["naming_render_failed".into()],
                    None,
                )
                .await;
            }
            Err(e) => return Err(preflight_evaluation_error(e.0)),
        };
        if let Some(facts) = result.accepted {
            // Releases often carry one title in several containers. The largest is the original.
            // Equal files, or files of different quality, leave the choice to the operator.
            if let Some(other) = &accepted {
                if other.quality_id != facts.quality_id || other.expected_size == file.size_bytes {
                    return Err(Error(StatusCode::CONFLICT, "ambiguous_files"));
                }
                if other.expected_size > file.size_bytes {
                    continue;
                }
            }
            let separator = if details.save_path.contains('\\') {
                '\\'
            } else {
                '/'
            };
            let path = format!(
                "{}{}{}",
                details.save_path.trim_end_matches(['/', '\\']),
                separator,
                parts.join(&separator.to_string())
            );
            let mapped = crate::remote_paths::resolve(
                &c,
                media(&item.target),
                crate::remote_paths::ResolveInput {
                    host: observed.host.clone(),
                    path: path.clone(),
                    direction: crate::remote_paths::Direction::RemoteToLocal,
                },
            )
            .await
            .map_err(|_| Error(StatusCode::CONFLICT, "path_mapping_missing"))?;
            // Watch-folder files already live on this host: a mapping never redirects a verified
            // local file. Without a mapping, the client's path must exist here as it is.
            let mapping = mapped.mapping();
            let usable = match mapping {
                Some(_) => !observed.local_watch || mapped.output == path,
                None => crate::remote_paths::exists_unmapped(&observed.host, &mapped.output).await,
            };
            if !usable {
                blocked(
                    &c,
                    item,
                    "path_mapping_missing",
                    vec!["path_mapping_missing".into()],
                    Some("hc021_mapping_missing"),
                )
                .await?;
                return Ok(());
            }
            let measured = named_media(&c, media(&item.target), &mapped.output).await?;
            let destination = match crate::naming::destination::resolve_owned_destination(
                &c,
                &target,
                &facts.root,
                &facts.basename,
                facts.quality_id,
                &facts.revision_binding.effective,
                facts.edition.as_deref(),
                &facts.evidence,
                measured.as_ref(),
            )
            .await
            {
                Ok(destination) => destination,
                Err(crate::naming::destination::DestinationError::Render(detail)) => {
                    // Stored templates may be corrupt: never log their text or parser errors.
                    // Preserve the existing blocked reason and allowlist diagnostic identifiers.
                    eprintln!(
                        "{}",
                        serde_json::json!({"level":"ERROR","event":"naming_render_failed","candidate_id":item.receipt_id.to_string(),"field":detail.field,"error_class":detail.class})
                    );
                    blocked(
                        &c,
                        item,
                        "unsupported_download",
                        vec!["naming_render_failed".to_string()],
                        None,
                    )
                    .await?;
                    return Ok(());
                }
                Err(crate::naming::destination::DestinationError::Db(e)) => {
                    return Err(Error::from(e));
                }
                Err(crate::naming::destination::DestinationError::Unavailable(code)) => {
                    return Err(Error(StatusCode::SERVICE_UNAVAILABLE, code));
                }
                Err(crate::naming::destination::DestinationError::Internal(reason)) => {
                    eprintln!("event=naming_destination_unavailable condition={reason}");
                    return Err(Error(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "command_storage_error",
                    ));
                }
            };
            let policy = crate::import_policy::read(&c, media(&item.target))
                .await
                .map_err(|_| Error(StatusCode::SERVICE_UNAVAILABLE, "storage_error"))?;
            vetoes = crate::import::scan::policy_reasons(
                policy,
                mapped.output.clone(),
                facts.root.clone(),
                file.size_bytes,
            )
            .await
            .map_err(|_| Error(StatusCode::CONFLICT, "import_conflict"))?;
            let mode = transfer.at(&mapped.output);
            accepted = Some(crate::import::OwnedImport {
                candidate_id: item.receipt_id.to_string(),
                target: match target {
                    crate::db::MediaTarget::Episode(id) => crate::db::MediaTarget::Episode(id),
                    crate::db::MediaTarget::Movie(id) => crate::db::MediaTarget::Movie(id),
                },
                source: mapped.output,
                destination,
                mode: match mode {
                    ProcessingMode::Copy => crate::import::Mode::Copy,
                    ProcessingMode::Hardlink => crate::import::Mode::Hardlink,
                    ProcessingMode::Move => crate::import::Mode::Move,
                },
                expected_size: file.size_bytes,
                quality_id: facts.quality_id,
                revision_json: facts.revision_json,
                edition: facts.edition,
                policy_revision: item.policy_revision,
                total_preflight_attempts: item.total_preflight_attempts,
                mapping,
                host: observed.host.clone(),
                media: measured,
            });
        } else {
            // A file that only the profile refuses can be imported anyway. The reasons for a sample
            // or an extra next to it would hide that choice, and nobody needs them.
            let waivable = crate::search::downloaded::refused_by_profile(&result.reasons);
            if choice && !waivable {
                continue;
            }
            if waivable && !choice {
                choice = true;
                reasons.clear();
            }
            for reason in result.reasons {
                if !reasons.contains(&reason) {
                    reasons.push(reason);
                }
                if reasons.len() > 64 {
                    return Err(bad());
                }
            }
        }
    }
    let Some(input) = accepted else {
        blocked(&c, item, "quality_rejected", reasons, None).await?;
        return Ok(());
    };
    // Settled only now, so that a second importable file is still reported as ambiguous.
    if !vetoes.is_empty() {
        let vetoes = vetoes.into_iter().map(str::to_owned).collect();
        return blocked(&c, item, "quality_rejected", vetoes, None).await;
    }
    // Recheck captured mapping facts inside failure persistence; old mapped failures cannot replace newer facts.
    let mapping = MappingFence {
        mapping: input.mapping,
        path: input.source.clone(),
        host: input.host.clone(),
    };
    if let Err(error) = crate::import::prepare_owned(db.clone(), input).await {
        let code = processing_error(error.code());
        persist_failure(
            &c,
            item,
            code,
            vec![code.into()],
            error.prepare_failure_code(),
            true,
            Some(&mapping),
        )
        .await?;
    }
    Ok(())
}
/// Measures a finished download when the filename format names what a file contains. A file that
/// cannot be measured is still imported; its name leaves those facts out.
async fn named_media(
    c: &Connection,
    domain: MediaDomain,
    source: &str,
) -> Result<Option<crate::naming::media::MediaNamingFacts>> {
    use crate::naming::destination::{DestinationError, needs_media};
    match needs_media(c, domain).await {
        Ok(true) => {}
        Ok(false) => return Ok(None),
        Err(DestinationError::Db(error)) => return Err(Error::from(error)),
        Err(_) => {
            return Err(Error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "command_storage_error",
            ));
        }
    }
    if !crate::import_policy::read(c, domain)
        .await
        .map_err(|_| bad())?
        .media_management
        .enable_media_info
    {
        return Ok(None);
    }
    let path = std::path::PathBuf::from(source);
    let info =
        tokio::task::spawn_blocking(move || crate::import::probe::stored_info(&path, domain))
            .await
            .unwrap_or(Err("probe_failed"));
    match info {
        Ok(info) => Ok(crate::naming::media::MediaNamingFacts::read(&info)),
        Err(reason) => {
            eprintln!("event=naming_media_unavailable reason={reason}");
            Ok(None)
        }
    }
}
async fn advance_import(
    db: &Arc<Database>,
    c: &Connection,
    item: DownloadProcessing,
) -> Result<()> {
    let operation = item.operation_id.ok_or_else(bad)?.to_string();
    let mut reservation = None;
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await?;
    let outcome = async {
        let current = read(&tx,item.receipt_id).await?;
        if !same_attempt(&current,&item) || !matches!(current.status,ProcessingStatus::Importing) { return Ok(None); }
        if current.import_phase.as_deref() == Some("complete") {
            let mut reasons = path_reasons(&current.reasons,&[],PathReasonChange::Complete)?;
            let moved = tx.query("SELECT source,destination FROM operations WHERE id=?",[operation.clone()]).await?.next().await?.ok_or_else(bad)?;
            if crate::naming::destination::format_missing(&tx,&current.target,&moved.get::<String>(0)?,&moved.get::<String>(1)?).await.map_err(|_|Error(StatusCode::INTERNAL_SERVER_ERROR,"command_storage_error"))? { reasons.push("original_name_kept_no_format".into()); }
            if tx.execute("UPDATE download_processing SET status='imported',resume_requested=0,error_code=NULL,reasons_json=?,updated_at=? WHERE candidate_id=? AND status='importing' AND total_preflight_attempts=?",params![encoded_reasons(&reasons)?,now()?,item.receipt_id.to_string(),item.total_preflight_attempts]).await? != 1 { return Err(conflict()); }
            changed(&tx,&current,crate::health::PathDiagnosticChange::Completion).await?;
            return Ok(None);
        }
        if crate::import::operation_active(&operation).map_err(|e| Error(StatusCode::SERVICE_UNAVAILABLE,e.code()))? { return Ok(None); }
        if current.recovery_required && !current.resume_requested {
            if current.error_code.is_none() {
                reservation = match crate::import::acquire_resume_guard(db) {
                    Ok(guard)=>Some(guard),
                    Err(error) if error.code()=="import_busy"=>return Ok(None),
                    Err(error)=>return Err(Error(StatusCode::SERVICE_UNAVAILABLE,error.code())),
                };
                import_failed(&tx,&current).await?;
            }
            return Ok(None);
        }
        let generation = tx.query("SELECT generation FROM health_checks WHERE scope=? AND check_key='remote_path_mapping'",[domain(media(&current.target))]).await?.next().await?.ok_or_else(bad)?.get::<i64>(0)?;
        Ok(Some(generation))
    }.await;
    let generation = finish(tx, outcome).await;
    drop(reservation);
    let Some(generation) = generation? else {
        return Ok(());
    };
    if !policy_admits(&c, &item, &operation).await? {
        return Ok(());
    }
    match crate::import::start_owned(db.clone(), &operation).await {
        Ok(_) => {
            // Scheduling does not change evidence or authorization; fence it to this linked lifetime.
            c.execute("UPDATE download_processing SET next_attempt_at=?,updated_at=? WHERE candidate_id=? AND status='importing' AND total_preflight_attempts=? AND EXISTS(SELECT 1 FROM rss_candidate_imports WHERE candidate_id=download_processing.candidate_id AND operation_id=?)",params![now()?+2,now()?,item.receipt_id.to_string(),item.total_preflight_attempts,operation]).await?;
        }
        Err(error) => {
            eprintln!(
                "event=owned_import_start_error receipt_id={} code={}",
                item.receipt_id,
                error.code()
            );
            let guard = match crate::import::acquire_resume_guard(db) {
                Ok(guard) => guard,
                Err(error) if error.code() == "import_busy" => return Ok(()),
                Err(error) => return Err(Error(StatusCode::SERVICE_UNAVAILABLE, error.code())),
            };
            let tx = c
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .await?;
            let outcome = async {
                let current = read(&tx,item.receipt_id).await?;
                let unchanged=tx.query("SELECT 1 FROM health_checks WHERE scope=? AND check_key='remote_path_mapping' AND generation=?",params![domain(media(&current.target)),generation]).await?.next().await?.is_some();
                // A later admission/resume wins; do not consume its permission with this old failure.
                if unchanged && same_attempt(&current,&item) && matches!(current.status,ProcessingStatus::Importing) && current.import_phase.as_deref()!=Some("complete") {
                    import_failed(&tx,&current).await?;
                }
                Ok(())
            }.await;
            let result = finish(tx, outcome).await;
            drop(guard);
            result?;
        }
    }
    Ok(())
}
/// Holds a prepared import back while the import policy refuses it, for example because other
/// imports used the space first. The receipt shows the reason, and the import starts once it fits.
async fn policy_admits(c: &Connection, item: &DownloadProcessing, operation: &str) -> Result<bool> {
    let vetoes: Vec<String> = crate::import::start_vetoes(c, operation)
        .await
        .map_err(|e| Error(StatusCode::SERVICE_UNAVAILABLE, e.code()))?
        .into_iter()
        .map(str::to_owned)
        .collect();
    let waiting = item.reasons.iter().any(|reason| {
        matches!(
            reason.as_str(),
            "minimum_free_space" | "working_folder" | "rejected_extension"
        )
    });
    if waiting || !vetoes.is_empty() {
        let reasons = path_reasons(&item.reasons, &vetoes, PathReasonChange::Preserve)?;
        let delay = if vetoes.is_empty() {
            0
        } else {
            POLICY_RETRY_SECONDS
        };
        c.execute("UPDATE download_processing SET reasons_json=?,next_attempt_at=?,updated_at=? WHERE candidate_id=? AND status='importing' AND total_preflight_attempts=?",params![encoded_reasons(&reasons)?,now()?+delay,now()?,item.receipt_id.to_string(),item.total_preflight_attempts]).await?;
    }
    Ok(vetoes.is_empty())
}
async fn import_failed(c: &Connection, item: &DownloadProcessing) -> Result<()> {
    if c.is_autocommit() {
        return Err(bad());
    }
    let reasons = path_reasons(
        &item.reasons,
        &["import_failed".into()],
        PathReasonChange::Preserve,
    )?;
    if c.execute("UPDATE download_processing SET resume_requested=0,error_code='import_failed',reasons_json=?,updated_at=? WHERE candidate_id=? AND status='importing' AND total_preflight_attempts=?",params![encoded_reasons(&reasons)?,now()?,item.receipt_id.to_string(),item.total_preflight_attempts]).await? != 1 { return Err(conflict()); }
    changed(c, item, crate::health::PathDiagnosticChange::Failure).await
}

#[cfg(test)]
mod download_root_tests {
    use super::*;
    fn root(save: &str, own_folder: bool, files: &[(&str, f64, u8)]) -> String {
        let file = |(name, progress, priority): &(&str, f64, u8)| {
            crate::providers::qbittorrent::TorrentFile {
                index: 0,
                name: (*name).into(),
                size_bytes: 1,
                progress: *progress,
                priority: *priority,
            }
        };
        let item = serde_json::from_value(serde_json::json!({
            "domain":"tv","category":"tv","name":"n","hash":"a","status":"completed","progress":1.0,
            "size_bytes":1,"remaining_bytes":0,"download_bytes_per_second":0,
            "upload_bytes_per_second":0,"eta_seconds":0,"ratio":0.0,"completed":true
        }))
        .unwrap();
        match download_root(&crate::providers::download::DownloadDetails {
            item,
            save_path: save.into(),
            files: files.iter().map(file).collect(),
            own_folder,
        }) {
            Ok(root) => match root.files {
                Some(files) => format!("{} [{}]", root.path, files.join(",")),
                None => root.path,
            },
            Err(Refusal::Error(error)) => error.1.into(),
            Err(Refusal::Reason(reason)) => reason.into(),
        }
    }
    #[test]
    fn only_the_downloads_own_files_are_scanned() {
        let (one, two) = (("P/a.mkv", 1.0, 1), ("P/s/b.mkv", 1.0, 1));
        let (a, b) = (("a.mkv", 1.0, 1), ("b.mkv", 1.0, 1));
        // Another download can share a torrent's folder, so the listed videos go along.
        let listed = "/dl/tv/P [a.mkv,s/b.mkv]";
        assert_eq!(root("/dl/tv/", false, &[one, two]), listed);
        assert_eq!(
            root(
                "C:\\dl",
                false,
                &[("P\\s\\a.mkv", 1.0, 1), ("P\\a.nfo", 1.0, 1)]
            ),
            "C:\\dl\\P [s/a.mkv]"
        );
        assert_eq!(root("/dl/tv", false, &[a]), "/dl/tv/a.mkv [a.mkv]");
        // One path cannot be a file and a folder. Such a list must not open the whole folder.
        let mixed = root("/dl/tv", false, &[("P", 1.0, 1), one]);
        assert_eq!(mixed, "/dl/tv/P [P,a.mkv]");
        assert_eq!(root("/dl/tv", false, &[("P", 1.0, 1)]), "/dl/tv/P [P]");
        // A Usenet job or a watch folder holds nothing else; a torrent's category folder does.
        assert_eq!(root("/dl/job", true, &[a, b]), "/dl/job");
        assert_eq!(root("/dl/tv", false, &[a, b]), "download_without_folder");
        // An unfinished file the user did not select looks whole to a scan.
        let skipped = |name| root("/dl", false, &[one, (name, 0.4, 0)]);
        assert_eq!(skipped("P/b.mkv"), "download_partly_selected");
        assert_eq!(skipped("P/b.nfo"), "/dl/P [a.mkv]");
        assert_eq!(
            root("/dl", false, &[one, ("P/b.mkv", 1.0, 0)]),
            "/dl/P [a.mkv]"
        );
        assert_eq!(
            root("/dl", false, &[("P/a.mkv", 0.9, 1)]),
            "download_not_complete"
        );
        for bad in ["../a.mkv", "P//a.mkv", "C:/a.mkv"] {
            assert_eq!(
                root("/dl", false, &[(bad, 1.0, 1)]),
                "invalid_download_files"
            );
        }
        assert_eq!(root("/dl", true, &[]), "invalid_download_files");
    }
}
#[cfg(test)]
mod path_diagnostics_tests {
    use super::*;
    struct Scratch(std::path::PathBuf);
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    async fn fixture()
    -> std::result::Result<(Scratch, Arc<Database>, crate::db::PooledConnection), crate::db::Error>
    {
        let dir = std::env::temp_dir().join(format!("hrrdarr-path-processing-{}", Uuid::new_v4()));
        std::fs::create_dir(&dir)?;
        let scratch = Scratch(dir);
        let db = Arc::new(Database::open_local(scratch.0.join("db")).await?);
        let c = db.connect().await?;
        seed(&c).await?;
        Ok((scratch, db, c))
    }
    async fn seed(c: &Connection) -> std::result::Result<(), crate::db::Error> {
        c.execute_batch("PRAGMA foreign_keys=ON;
      INSERT INTO series(id,tvdb_id,title,path) VALUES(1,101,'Series','/tv/one');
      INSERT INTO seasons(series_id,number) VALUES(1,1);
      INSERT INTO episodes(id,series_id,season,number,title) VALUES(1,1,1,1,'Episode');
      INSERT INTO movie_metadata(id,tmdb_id,title) VALUES(1,201,'Film');
      INSERT INTO movies(id,metadata_id,path) VALUES(1,1,'/movies/one');
      INSERT INTO operations VALUES('tv','episode',1,NULL,'/source/tv','copy','/tv/one/a.mkv','preview','kept');
      INSERT INTO operations VALUES('movie','movie',NULL,1,'/source/movie','copy','/movies/one/a.mkv','preview','kept');
      INSERT INTO import_journal(operation_id,plan_json,phase,error_code) VALUES('tv','{\"private\":\"tv\"}','preview','import_error'),('movie','{\"private\":\"movie\"}','staging',NULL);
      INSERT INTO movie_metadata(id,tmdb_id,title) VALUES(2,202,'Completed Film');
      INSERT INTO movies(id,metadata_id,path) VALUES(2,2,'/movies/completed');
      INSERT INTO movie_files(id,movie_id,path) VALUES(2,2,'/movies/completed/a.mkv');
      INSERT INTO operations VALUES('done','movie',NULL,2,'/source/done','copy','/movies/completed/a.mkv','complete','kept history');
      INSERT INTO import_journal(operation_id,plan_json,stage_json,phase) VALUES('done','{}','{}','staging');
      INSERT INTO import_history(operation_id,media_type,movie_id,movie_file_id,source,destination,size,sha256) VALUES('done','movie',2,2,'/source/done','/movies/completed/a.mkv',1,'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa');
      UPDATE import_journal SET phase='complete' WHERE operation_id='done';
      INSERT INTO remote_path_mappings(media_type,host,remote_path,remote_kind,remote_key,local_path) VALUES('tv','fixture.invalid','/remote','posix','/remote','/source/tv'),('movies','fixture.invalid','/remote','posix','/remote','/source/movie');
      UPDATE health_checks SET generation=1,observed_generation=1,observed_epoch='00000000-0000-0000-0000-000000000001',checked_at=100,severity=0 WHERE check_key='completed_download_handling';").await?;
        let indexer = uuid::Uuid::new_v4().to_string();
        let client = uuid::Uuid::new_v4().to_string();
        for (id, implementation) in [(&indexer, "torznab"), (&client, "qbittorrent")] {
            c.execute("INSERT INTO providers(id,implementation,name,enabled,priority,revision,settings_version,endpoint) VALUES(?,?,?,1,1,1,1,'http://fixture.invalid')", params![id.clone(),implementation,implementation]).await?;
        }
        // Add both scopes before policy rows: scope changes intentionally invalidate existing policy.
        for media in ["tv", "movies"] {
            let (anime, year, categories) = if media == "tv" {
                (Some(0), None, "[5000]")
            } else {
                (None, Some(0), "[2000]")
            };
            c.execute("INSERT INTO provider_scopes(provider_id,implementation,media_type,categories,anime_categories,anime_standard_format_search,remove_year) VALUES(?,'torznab',?,?,'[]',?,?)", params![indexer.clone(),media,categories,anime,year]).await?;
            c.execute("INSERT INTO provider_scopes(provider_id,implementation,media_type,category,recent_priority,older_priority,initial_state,content_layout,sequential_order,first_last_first,add_tags) VALUES(?,'qbittorrent',?,?,0,0,'started','default',0,0,0)", params![client.clone(),media,media]).await?;
        }
        for (media, digit) in [("tv", "a"), ("movies", "b")] {
            c.execute("INSERT INTO download_processing_policies(provider_id,media_type,provider_revision,revision,enabled,mode) VALUES(?,?,1,1,1,'copy')", params![client.clone(),media]).await?;
            let command = uuid::Uuid::new_v4().to_string();
            c.execute("INSERT INTO rss_commands(id,name,media_type,indexer_id,indexer_revision,client_id,client_revision,next_attempt_at,created_at) VALUES(?,'rss_sync',?,?,1,?,1,100,100)", params![command.clone(),media,indexer.clone(),client.clone()]).await?;
            seed_receipt(
                c,
                &client,
                &command,
                digit,
                if media == "tv" { &[1] } else { &[] },
                100,
            )
            .await?;
        }
        Ok(())
    }

    async fn seed_receipt(
        c: &Connection,
        client: &str,
        command: &str,
        digit: &str,
        episodes: &[i64],
        created: i64,
    ) -> std::result::Result<(), crate::db::Error> {
        let media = if episodes.is_empty() { "movies" } else { "tv" };
        let candidate = Uuid::new_v4().to_string();
        c.execute("INSERT INTO rss_candidates(id,command_id,media_type,indexer_id,indexer_revision,client_id,client_revision,fingerprint,title,private_payload,series_id,status,decision_reasons_json,created_at,updated_at) SELECT ?,id,media_type,indexer_id,indexer_revision,client_id,client_revision,?,'Release',?,?,'pending','[]',100,100 FROM rss_commands WHERE id=?", params![candidate.clone(),digit.repeat(64),vec![1u8;29],if media=="tv" {Some(1)} else {None},command]).await?;
        for &episode in episodes {
            c.execute(
                "INSERT INTO rss_candidate_episodes VALUES(?,1,?)",
                params![candidate.clone(), episode],
            )
            .await?;
        }
        let hash = digit.repeat(40);
        let identity = serde_json::json!({"version":1,"target":{"media_type":if media=="tv" {"episode"} else {"movie"},"id":episodes.first().copied().unwrap_or(1)},"hashes":[hash],"settings_fingerprint":"c".repeat(64),"payload_sha256":"d".repeat(64)}).to_string();
        c.execute("UPDATE rss_candidates SET status='prepared',submission_identity_json=?,movie_id=? WHERE id=?", params![identity,if media=="movies" {Some(1)} else {None},candidate.clone()]).await?;
        c.execute(
            "INSERT INTO rss_hash_claims VALUES(?,?,?)",
            params![client, hash.clone(), candidate.clone()],
        )
        .await?;
        c.execute(
            "UPDATE rss_candidates SET status='submitting',private_payload=NULL WHERE id=?",
            [candidate.clone()],
        )
        .await?;
        c.execute(
            "UPDATE rss_candidates SET status='observed',observed_hash=? WHERE id=?",
            params![hash, candidate.clone()],
        )
        .await?;
        c.execute("INSERT INTO download_processing(candidate_id,policy_revision,status,next_attempt_at,created_at,updated_at) VALUES(?,1,'queued',100,?,?)", params![candidate.clone(),created,created]).await?;
        c.execute("UPDATE download_processing SET status='checking',preflight_attempts=1,total_preflight_attempts=1 WHERE candidate_id=?", [candidate.clone()]).await?;
        c.execute("UPDATE download_processing SET status='blocked',error_code='source_unavailable',reasons_json='[\"source_unavailable\"]' WHERE candidate_id=?", [candidate]).await?;
        Ok(())
    }

    #[tokio::test]
    async fn processing_pages_keep_episode_sets_together()
    -> std::result::Result<(), crate::db::Error> {
        let (_scratch, db, c) = fixture().await?;
        let tv = receipt(&c, MediaDomain::Tv).await?;
        let command = c
            .query(
                "SELECT command_id FROM rss_candidates WHERE id=?",
                [tv.receipt_id.to_string()],
            )
            .await?
            .next()
            .await?
            .ok_or_else(bad)?
            .get::<String>(0)?;
        for episode in 2..=9 {
            c.execute(
                "INSERT INTO episodes(id,series_id,season,number,title) VALUES(?,1,1,?,'Episode')",
                params![episode, episode],
            )
            .await?;
        }
        let client = tv.provider_id.to_string();
        seed_receipt(&c, &client, &command, "c", &[3, 2], 102).await?;
        seed_receipt(&c, &client, &command, "d", &[9, 8, 7, 6, 5, 4], 101).await?;
        let mut rows = Vec::new();
        for offset in [0, 2] {
            let Json(page) = list(
                State(db.clone()),
                Ok(Query(ProcessingQuery {
                    provider_id: Some(tv.provider_id),
                    media_type: None,
                    status: None,
                    receipt_id: None,
                    limit: 2,
                    offset,
                })),
            )
            .await?;
            assert_eq!(
                (page.total, page.limit, page.offset, page.items.len()),
                (4, 2, offset, 2)
            );
            rows.extend(page.items);
        }
        // The pack ends page one. Neither its links nor the same-numbered movie can displace another receipt.
        assert_eq!(
            rows[0].target,
            ReleaseTarget::Tv {
                series_id: 1,
                episode_ids: vec![2, 3]
            }
        );
        let pack = &rows[1];
        assert_eq!(
            pack.target,
            ReleaseTarget::Tv {
                series_id: 1,
                episode_ids: (4..=9).collect()
            }
        );
        assert!(rows[2..].iter().any(|r| r.target == tv.target));
        assert!(
            rows[2..]
                .iter()
                .any(|r| r.target == ReleaseTarget::Movies { movie_id: 1 })
        );
        // This is a supported receipt but not a singleton import or a retryable storage failure.
        assert!(matches!(
            target(&pack.target),
            Err(Error(_, "unsupported_download"))
        ));
        let id = pack.receipt_id.to_string();
        let Json(one) = detail(State(db.clone()), Path(id.clone()), Ok(Query(Empty {}))).await?;
        assert_eq!(one.target, pack.target);
        assert_eq!(one.target_name, pack.target_name);
        assert_eq!(one.target_name.as_ref().unwrap().episodes.len(), 6);
        retry(&db, pack).await?;
        let Json(cancelled) = cancel(State(db), Path(id), Ok(Query(Empty {}))).await?;
        assert_eq!(cancelled.target, pack.target);
        assert!(matches!(cancelled.status, ProcessingStatus::Cancelled));
        Ok(())
    }

    async fn receipt(c: &Connection, media: MediaDomain) -> Result<DownloadProcessing> {
        let row = c
            .query(
                "SELECT id FROM rss_candidates WHERE media_type=?",
                [domain(media)],
            )
            .await?
            .next()
            .await?
            .ok_or_else(bad)?;
        read(
            c,
            Uuid::parse_str(&row.get::<String>(0)?).map_err(|_| bad())?,
        )
        .await
    }
    async fn retry(db: &Arc<Database>, item: &DownloadProcessing) -> Result<()> {
        let _ = process(
            State(db.clone()),
            Ok(Query(Empty {})),
            Ok(Json(ProcessingInput {
                import_anyway: false,
                provider_id: item.provider_id,
                provider_revision: item.provider_revision,
                media_type: media(&item.target),
                receipt_ids: vec![item.receipt_id],
            })),
        )
        .await?;
        Ok(())
    }
    async fn admitted(c: &Connection, id: Uuid) -> Result<DownloadProcessing> {
        let tx = c
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .await?;
        let result = claim(&tx, id, now()?).await;
        finish(tx, result).await
    }
    async fn generation(c: &Connection, media: MediaDomain) -> Result<i64> {
        Ok(c.query("SELECT generation FROM health_checks WHERE scope=? AND check_key='remote_path_mapping'",[domain(media)]).await?.next().await?.ok_or_else(bad)?.get(0)?)
    }
    #[test]
    fn reason_lifecycle_rejects_duplicates_malformed_markers_and_overflow() {
        let prior = vec![
            "hc021_source_missing_prepare".into(),
            "source_unavailable".into(),
        ];
        assert_eq!(
            path_reasons(&prior, &[], PathReasonChange::Preserve).unwrap(),
            vec!["hc021_source_missing_prepare"]
        );
        assert_eq!(
            path_reasons(&prior, &[], PathReasonChange::Admission).unwrap(),
            vec!["hc021_source_missing_prepare"]
        );
        assert_eq!(
            path_reasons(&[], &[], PathReasonChange::Admission).unwrap(),
            vec![PATH_MARKER]
        );
        assert_eq!(
            path_reasons(
                &prior,
                &[],
                PathReasonChange::Failure("hc021_root_denied_prepare")
            )
            .unwrap(),
            vec!["hc021_root_denied_prepare"]
        );
        assert!(
            path_reasons(&prior, &[], PathReasonChange::Complete)
                .unwrap()
                .is_empty()
        );
        for malformed in [
            vec!["hc021_unknown".into()],
            vec!["ordinary".into(), PATH_MARKER.into()],
            vec!["ordinary".into(), "ordinary".into()],
            vec![PATH_MARKER.into(), PATH_MARKER.into()],
        ] {
            assert!(path_reasons(&malformed, &[], PathReasonChange::Preserve).is_err());
            assert!(path_reasons(&malformed, &[], PathReasonChange::Complete).is_err());
        }
        assert!(
            path_reasons(
                &[],
                &["ordinary".into(), "ordinary".into()],
                PathReasonChange::Complete
            )
            .is_err()
        );
        assert!(path_reasons(&[], &[PATH_MARKER.into()], PathReasonChange::Preserve).is_err());
        assert!(path_reasons(&prior, &[], PathReasonChange::Failure(PATH_MARKER)).is_err());
        assert!(
            path_reasons(
                &prior,
                &[],
                PathReasonChange::Failure("hc021_stage_missing_prepare")
            )
            .is_err()
        );
        let ordinary: Vec<_> = (0..64).map(|i| format!("reason_{i}")).collect();
        assert!(path_reasons(&[], &ordinary, PathReasonChange::Admission).is_err());
        assert!(path_reasons(&[], &["x".repeat(129)], PathReasonChange::Preserve).is_err());
    }
    #[tokio::test]
    async fn znab_policy_rejected_file_fails_the_receipt_before_import()
    -> std::result::Result<(), crate::db::Error> {
        let (_scratch, db, c) = fixture().await?;
        let initial = receipt(&c, MediaDomain::Tv).await?;
        retry(&db, &initial).await?;
        let item = admitted(&c, initial.receipt_id).await?;
        blocked(
            &c,
            &item,
            "download_failed",
            vec!["blocked_file_extension".into()],
            None,
        )
        .await?;
        let row = c.query(
            "SELECT p.status,f.manual,f.blocklisted,f.replacement FROM download_processing p JOIN download_failures f USING(candidate_id) WHERE candidate_id=?",
            [item.receipt_id.to_string()],
        ).await?.next().await?.unwrap();
        assert_eq!(row.get::<String>(0)?, "cancelled");
        assert_eq!(row.get::<i64>(1)?, 0);
        assert_eq!(row.get::<i64>(2)?, 1);
        assert_eq!(row.get::<String>(3)?, "pending");
        Ok(())
    }

    /// The client is saved while its download is inspected. The attempt ends as parked, which the
    /// next refresh resumes, and not in a state that only a restart ends.
    #[tokio::test]
    async fn an_edit_of_the_client_parks_the_attempt_it_interrupts()
    -> std::result::Result<(), crate::db::Error> {
        let (_scratch, db, c) = fixture().await?;
        let initial = receipt(&c, MediaDomain::Tv).await?;
        retry(&db, &initial).await?;
        let item = admitted(&c, initial.receipt_id).await?;
        let client = item.provider_id.to_string();
        c.execute(
            "UPDATE providers SET revision=revision+1 WHERE id=?",
            [client.clone()],
        )
        .await?;
        c.execute(
            "UPDATE download_processing_policies SET provider_revision=provider_revision+1,revision=revision+1,enabled=1 WHERE provider_id=?",
            [client],
        )
        .await?;
        persist_failure(
            &c,
            &item,
            "provider_changed",
            vec!["provider_changed".into()],
            None,
            false,
            None,
        )
        .await?;
        let parked = read(&c, item.receipt_id).await?;
        assert!(matches!(parked.status, ProcessingStatus::Blocked));
        assert_eq!(parked.error_code.as_deref(), Some("processing_disabled"));
        let scope = RefreshTarget {
            provider_id: item.provider_id,
            media_type: MediaDomain::Tv,
        };
        let tx = c
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .await?;
        let resumed = resume_parked(&tx, scope, now()?).await;
        finish(tx, resumed).await?;
        let resumed = read(&c, item.receipt_id).await?;
        assert!(matches!(resumed.status, ProcessingStatus::Queued));
        Ok(())
    }
    #[tokio::test]
    async fn both_domains_retain_markers_and_reject_old_lifetime_failures()
    -> std::result::Result<(), crate::db::Error> {
        let (_scratch, db, c) = fixture().await?;
        for media in [MediaDomain::Tv, MediaDomain::Movies] {
            let initial = receipt(&c, media).await?;
            retry(&db, &initial).await?;
            let first = admitted(&c, initial.receipt_id).await?;
            assert_eq!(first.reasons, vec![PATH_MARKER]);
            assert_eq!(first.total_preflight_attempts, 2);
            assert!(first.path_failure_code.is_none());
            persist_failure(
                &c,
                &first,
                "source_unavailable",
                vec!["source_unavailable".into()],
                Some("hc021_source_missing_prepare"),
                false,
                None,
            )
            .await?;
            let failed = read(&c, first.receipt_id).await?;
            assert_eq!(failed.reasons[0], "hc021_source_missing_prepare");
            retry(&db, &failed).await?;
            let second = admitted(&c, failed.receipt_id).await?;
            assert_eq!(second.total_preflight_attempts, 3);
            assert_eq!(second.reasons, vec!["hc021_source_missing_prepare"]);
            let before = generation(&c, media).await?;
            persist_failure(
                &c,
                &first,
                "source_unavailable",
                vec![],
                Some("hc021_root_denied_prepare"),
                false,
                None,
            )
            .await?;
            assert_eq!(read(&c, second.receipt_id).await?.reasons, second.reasons);
            assert_eq!(generation(&c, media).await?, before);
            let _ = cancel(
                State(db.clone()),
                Path(second.receipt_id.to_string()),
                Ok(Query(Empty {})),
            )
            .await?;
            let cancelled = read(&c, second.receipt_id).await?;
            assert!(matches!(cancelled.status, ProcessingStatus::Cancelled));
            assert_eq!(cancelled.reasons, second.reasons);
            let before = generation(&c, media).await?;
            persist_failure(
                &c,
                &second,
                "source_unavailable",
                vec![],
                Some("hc021_destination_denied_prepare"),
                false,
                None,
            )
            .await?;
            assert_eq!(generation(&c, media).await?, before);
            retry(&db, &cancelled).await?;
            let resumed = admitted(&c, cancelled.receipt_id).await?;
            assert_eq!(resumed.total_preflight_attempts, 4);
            assert_eq!(resumed.reasons, second.reasons);
        }
        Ok(())
    }
    #[tokio::test]
    async fn disabled_queue_claim_is_atomic_and_leaves_authorized_receipts_unspent()
    -> std::result::Result<(), crate::db::Error> {
        let (_scratch, db, c) = fixture().await?;
        let tv = receipt(&c, MediaDomain::Tv).await?;
        let movie = receipt(&c, MediaDomain::Movies).await?;
        retry(&db, &tv).await?;
        retry(&db, &movie).await?;
        c.execute("UPDATE download_processing_policies SET revision=revision+1,enabled=0,enabled_override=0 WHERE media_type='tv'",()).await?;
        recover(&c, now()?, "interrupted").await?;
        assert!(matches!(
            read(&c, tv.receipt_id).await?.status,
            ProcessingStatus::Queued
        ));
        // Health publication participates in the same transaction as parking.
        c.execute_batch("CREATE TRIGGER reject_path_health BEFORE UPDATE ON health_checks WHEN OLD.scope='tv' AND OLD.check_key='remote_path_mapping' BEGIN SELECT RAISE(ABORT,'fixture generation write failure'); END;").await?;
        assert!(admitted(&c, tv.receipt_id).await.is_err());
        assert!(matches!(
            read(&c, tv.receipt_id).await?.status,
            ProcessingStatus::Queued
        ));
        c.execute("DROP TRIGGER reject_path_health", ()).await?;
        let blocked = admitted(&c, tv.receipt_id).await?;
        assert!(matches!(blocked.status, ProcessingStatus::Blocked));
        assert_eq!(blocked.error_code.as_deref(), Some("processing_disabled"));
        assert_eq!(
            blocked.total_preflight_attempts,
            tv.total_preflight_attempts
        );
        assert_eq!(blocked.preflight_attempts, 0);
        // This fixture started with an ordinary failure and no path marker.
        // Parking a queued row preserves markers, but only a real admission
        // can create the unresolved-attempt marker.
        assert!(blocked.reasons.is_empty());
        let deferred = read(&c, movie.receipt_id).await?;
        assert!(matches!(deferred.status, ProcessingStatus::Queued));
        assert_eq!(
            deferred.total_preflight_attempts,
            movie.total_preflight_attempts
        );
        let checked = admitted(&c, movie.receipt_id).await?;
        assert!(matches!(checked.status, ProcessingStatus::Checking));
        assert_eq!(checked.reasons, vec![PATH_MARKER]);

        // Conversely, parking must retain measured evidence from a prior
        // attempt, even after the operator queued another round.
        let marker = "hc021_source_missing_prepare";
        persist_failure(
            &c,
            &checked,
            "source_unavailable",
            vec!["source_unavailable".into()],
            Some(marker),
            false,
            None,
        )
        .await?;
        retry(&db, &checked).await?;
        c.execute("UPDATE download_processing_policies SET revision=revision+1,enabled=0,enabled_override=0 WHERE media_type='movies'",()).await?;
        let parked = admitted(&c, movie.receipt_id).await?;
        assert!(matches!(parked.status, ProcessingStatus::Blocked));
        assert_eq!(parked.reasons, vec![marker]);
        assert_eq!(
            parked.total_preflight_attempts,
            checked.total_preflight_attempts
        );
        Ok(())
    }

    /// #434: a scan that fails before it takes the receipt still explains the blocked import.
    #[tokio::test]
    async fn a_scan_that_never_took_the_receipt_explains_the_blocked_import()
    -> std::result::Result<(), crate::db::Error> {
        let (_scratch, db, c) = fixture().await?;
        let item = receipt(&c, MediaDomain::Tv).await?;
        retry(&db, &item).await?;
        let checked = admitted(&c, item.receipt_id).await?;
        c.execute(
            "UPDATE download_processing SET status='blocked',error_code='import_failed',reasons_json=? WHERE candidate_id=?",
            params![encoded_reasons(&[SCAN_STARTED.into()])?, item.receipt_id.to_string()],
        )
        .await?;
        let scan = handoff_scan(item.receipt_id, checked.total_preflight_attempts).to_string();
        c.execute("INSERT INTO downloaded_scan_commands(id,media_type,source_path,requested_mode,ready_order_at,next_attempt_at,created_at) VALUES(?,'tv','/gone','copy',100,100,100)", [scan.clone()]).await?;
        // The Queue reads the list, so both say the same.
        let reasons = async || -> Result<Vec<String>> {
            let id = Path(item.receipt_id.to_string());
            let one = detail(State(db.clone()), id, Ok(Query(Empty {}))).await?.0;
            let query = ProcessingQuery {
                provider_id: None,
                media_type: None,
                status: None,
                receipt_id: Some(item.receipt_id),
                limit: default_limit(),
                offset: 0,
            };
            let page = list(State(db.clone()), Ok(Query(query))).await?.0;
            assert_eq!(page.items[0].reasons, one.reasons);
            Ok(one.reasons)
        };
        assert_eq!(reasons().await?, [SCAN_STARTED]);
        for change in [
            "status='running',attempts=1,run_generation=1,started_at=100",
            "status='failed',completed_at=101,error_code='scan_path_unreadable'",
        ] {
            c.execute(
                &format!("UPDATE downloaded_scan_commands SET {change} WHERE id=?"),
                [scan.clone()],
            )
            .await?;
        }
        assert_eq!(reasons().await?, ["scan_path_unreadable"]);
        Ok(())
    }

    #[tokio::test]
    async fn storage_failure_rolls_back_admission_and_failure_keeps_durable_marker()
    -> std::result::Result<(), crate::db::Error> {
        let (_scratch, db, c) = fixture().await?;
        let item = receipt(&c, MediaDomain::Tv).await?;
        retry(&db, &item).await?;
        c.execute_batch("CREATE TRIGGER reject_path_health BEFORE UPDATE ON health_checks WHEN OLD.scope='tv' AND OLD.check_key='remote_path_mapping' BEGIN SELECT RAISE(ABORT,'fixture generation write failure'); END;").await?;
        assert!(admitted(&c, item.receipt_id).await.is_err());
        let untouched = read(&c, item.receipt_id).await?;
        assert!(matches!(untouched.status, ProcessingStatus::Queued));
        assert_eq!(untouched.total_preflight_attempts, 1);
        assert!(untouched.reasons.is_empty());
        c.execute("DROP TRIGGER reject_path_health", ()).await?;
        let admitted = admitted(&c, item.receipt_id).await?;
        c.execute_batch("CREATE TRIGGER reject_path_health BEFORE UPDATE ON health_checks WHEN OLD.scope='tv' AND OLD.check_key='remote_path_mapping' BEGIN SELECT RAISE(ABORT,'fixture generation write failure'); END;").await?;
        assert!(
            persist_failure(
                &c,
                &admitted,
                "source_unavailable",
                vec![],
                Some("hc021_source_denied_prepare"),
                false,
                None
            )
            .await
            .is_err()
        );
        let retained = read(&c, item.receipt_id).await?;
        assert!(matches!(retained.status, ProcessingStatus::Checking));
        assert_eq!(retained.reasons, vec![PATH_MARKER]);
        assert!(retained.error_code.is_none());
        c.execute("DROP TRIGGER reject_path_health", ()).await?;
        recover(&c, now()?, "interrupted").await?;
        assert_eq!(read(&c, item.receipt_id).await?.reasons[0], PATH_MARKER);
        Ok(())
    }
    #[tokio::test]
    async fn captured_mapping_change_wins_over_obsolete_source_failure()
    -> std::result::Result<(), crate::db::Error> {
        let (_scratch, db, c) = fixture().await?;
        let item = receipt(&c, MediaDomain::Tv).await?;
        retry(&db, &item).await?;
        let item = admitted(&c, item.receipt_id).await?;
        let mapping = MappingFence {
            mapping: Some(crate::remote_paths::MappingRef { id: 1, revision: 1 }),
            path: "/source".into(),
            host: "fixture.invalid".into(),
        };
        c.execute(
            "UPDATE remote_path_mappings SET revision=2,local_path='/source/repaired' WHERE id=1",
            (),
        )
        .await?;
        persist_failure(
            &c,
            &item,
            "source_unavailable",
            vec!["source_unavailable".into()],
            Some("hc021_source_missing_prepare"),
            false,
            Some(&mapping),
        )
        .await?;
        let current = read(&c, item.receipt_id).await?;
        assert_eq!(current.error_code.as_deref(), Some("path_mapping_changed"));
        assert_eq!(current.reasons[0], "hc021_mapping_changed");
        Ok(())
    }
    async fn linked(c: &Connection, item: &DownloadProcessing) -> Result<String> {
        let operation = Uuid::new_v4().to_string();
        c.execute("INSERT INTO operations(id,media_type,movie_id,source,mode,destination,status,message)VALUES(?,'movie',1,'/source/new','copy','/movies/one/new.mkv','preview','fixture')",[operation.clone()]).await?;
        c.execute("INSERT INTO import_journal(operation_id,plan_json,phase,path_failure_code)VALUES(?,'{}','preview','unresolved_attempt')",[operation.clone()]).await?;
        c.execute("INSERT INTO rss_candidate_imports(candidate_id,operation_id,quality_id,revision_json,provenance_json)VALUES(?,?,1,'{\"version\":1,\"real\":0,\"is_repack\":false}','{}')",params![item.receipt_id.to_string(),operation.clone()]).await?;
        c.execute(
            "UPDATE download_processing SET status='importing' WHERE candidate_id=?",
            [item.receipt_id.to_string()],
        )
        .await?;
        Ok(operation)
    }
    #[tokio::test]
    async fn linked_resume_reservation_rolls_back_mixed_batch_and_complete_clears_only_its_receipt()
    -> std::result::Result<(), crate::db::Error> {
        let (_scratch, db, c) = fixture().await?;
        let movie = receipt(&c, MediaDomain::Movies).await?;
        retry(&db, &movie).await?;
        let movie = admitted(&c, movie.receipt_id).await?;
        let operation = linked(&c, &movie).await?;
        let linked = read(&c, movie.receipt_id).await?;
        assert_eq!(
            linked.path_failure_code.as_deref(),
            Some("unresolved_attempt")
        );
        assert!(linked.recovery_required);
        let tx = c
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .await?;
        let settings = crate::completed_download_handling::read(&tx, MediaDomain::Movies)
            .await
            .map_err(|e| e.1.to_owned())?;
        crate::completed_download_handling::set(
            &tx,
            MediaDomain::Movies,
            false,
            true,
            settings.revision,
            true,
        )
        .await
        .map_err(|e| e.1.to_owned())?;
        tx.commit().await?;
        assert!(
            !policy(&c, linked.provider_id, MediaDomain::Movies)
                .await?
                .enabled
        );
        // Disabling new admission cannot revoke the existing operation's explicit recovery.
        let guard = crate::import::acquire_resume_guard(&db).map_err(|e| e.code().to_owned())?;
        assert!(retry(&db, &linked).await.is_err());
        assert!(!read(&c, movie.receipt_id).await?.resume_requested);
        drop(guard);
        let result = process(
            State(db.clone()),
            Ok(Query(Empty {})),
            Ok(Json(ProcessingInput {
                import_anyway: false,
                provider_id: linked.provider_id,
                provider_revision: linked.provider_revision,
                media_type: MediaDomain::Movies,
                receipt_ids: vec![linked.receipt_id, Uuid::new_v4()],
            })),
        )
        .await;
        assert!(result.is_err());
        assert!(!read(&c, movie.receipt_id).await?.resume_requested);
        // The failed batch released its reservation, allowing exactly one explicit request.
        retry(&db, &linked).await?;
        assert!(read(&c, movie.receipt_id).await?.resume_requested);
        let tv = receipt(&c, MediaDomain::Tv).await?;
        retry(&db, &tv).await?;
        let tv = admitted(&c, tv.receipt_id).await?;
        c.execute(
            "INSERT INTO movie_files(id,movie_id,path)VALUES(1,1,'/movies/one/new.mkv')",
            (),
        )
        .await?;
        c.execute(
            "UPDATE import_journal SET phase='staging',stage_json='{}' WHERE operation_id=?",
            [operation.clone()],
        )
        .await?;
        c.execute("INSERT INTO import_history(operation_id,media_type,movie_id,movie_file_id,source,destination,size,sha256)VALUES(?,'movie',1,1,'/source/new','/movies/one/new.mkv',1,?)",params![operation.clone(),"a".repeat(64)]).await?;
        c.execute("UPDATE import_journal SET phase='complete',path_failure_code=NULL WHERE operation_id=?",[operation]).await?;
        advance_import(&db, &c, linked).await?;
        let completed = read(&c, movie.receipt_id).await?;
        assert!(matches!(completed.status, ProcessingStatus::Imported));
        assert!(completed.reasons.is_empty());
        assert!(!completed.recovery_required);
        assert_eq!(read(&c, tv.receipt_id).await?.reasons, vec![PATH_MARKER]);
        Ok(())
    }
}

#[cfg(test)]
mod preflight_error_tests {
    use super::*;
    #[test]
    fn transient_matcher_and_storage_errors_stay_retryable() {
        for code in [
            "custom_format_busy",
            "custom_format_timeout",
            "custom_format_worker_failed",
            "custom_format_state_changed",
        ] {
            assert_eq!(preflight_evaluation_error(code).1, code);
        }
        assert_eq!(
            preflight_evaluation_error("release_storage_error").1,
            "storage_error"
        );
        assert_eq!(
            preflight_evaluation_error("custom_format_regex_invalid").1,
            "quality_rejected"
        );
    }

    // prepare_owned's transient failures must survive processing_error into a code that
    // preflight_failure requeues; before, all of them became a blocking import_conflict.
    #[test]
    fn prepare_owned_transient_codes_reach_the_retry_set() {
        for (code, mapped) in [
            ("import_error", "storage_error"),
            ("storage_error", "storage_error"),
            ("custom_format_busy", "custom_format_busy"),
            ("custom_format_timeout", "custom_format_timeout"),
            ("custom_format_worker_failed", "custom_format_worker_failed"),
        ] {
            assert_eq!(processing_error(code), mapped, "{code}");
        }
        assert_eq!(processing_error("preflight_changed"), "import_conflict");
    }
}
