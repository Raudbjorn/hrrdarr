//! Authenticated, scoped import-list cleanup. A successful fetch is evidence
//! of presence only. Absence requires two independent complete domain unions.
mod execution;
mod generation;
mod owners;

use super::{
    error::{ApiError, Result},
    store::{domain_name, now, scalar},
    sync::Engine,
};
use crate::api::MediaDomain;
use axum::{
    Extension, Json,
    extract::{Path, RawQuery, State, rejection::JsonRejection},
    http::StatusCode,
};
pub use execution::execute_due;
pub(super) use generation::{capture, complete};
use libsql::{Connection, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};
use uuid::Uuid;

#[derive(Clone, Copy)]
pub(crate) struct AuthenticatedOperator;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
#[serde(rename_all = "snake_case")]
pub enum CleanupMode {
    Off,
    Log,
    Unmonitor,
    Tag,
    RemoveKeepFiles,
    RemoveDeleteFiles,
}
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
#[serde(rename_all = "snake_case")]
pub enum CleanupScope {
    #[default]
    Attributed,
    WholeLibrary,
}
/// A confirmation separate from the preview token, for the cases the issue singles out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, ts_rs::TS)]
#[serde(rename_all = "snake_case")]
pub enum CleanupConfirmation {
    /// The policy applies to every owner in the library, not only this list's additions.
    WholeLibrary,
    /// Another enabled policy votes differently for some owner in scope. Owners with
    /// conflicting votes are skipped, and the rest proceed, only when every voting policy
    /// confirmed this.
    ConflictingPolicies,
    /// Every owner in the library could be acted on at once.
    CompleteWipe,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
pub struct CleanupRequest {
    pub mode: CleanupMode,
    #[serde(default)]
    pub scope: CleanupScope,
    pub tag_id: Option<i64>,
}
impl Default for CleanupRequest {
    fn default() -> Self {
        Self {
            mode: CleanupMode::Off,
            scope: CleanupScope::Attributed,
            tag_id: None,
        }
    }
}
#[derive(Deserialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
pub struct CleanupPolicyInput {
    pub policy: CleanupRequest,
    pub preview_token: Option<String>,
    /// Must include every confirmation the preview required. `complete_wipe` may be given in
    /// advance by any acting policy.
    #[serde(default)]
    pub confirmations: Vec<CleanupConfirmation>,
}
#[derive(Serialize, Clone, ts_rs::TS)]
pub struct CleanupOwner {
    pub id: i64,
    pub external_id: i64,
    pub title: String,
    pub path: String,
    pub files: Vec<String>,
    pub file_effect: String,
    pub reason: String,
}
#[derive(Serialize, ts_rs::TS)]
pub struct CleanupPreview {
    pub list_id: String,
    pub media_type: MediaDomain,
    pub revision: i64,
    pub policy: CleanupRequest,
    pub owners: Vec<CleanupOwner>,
    pub count: i64,
    pub reason: String,
    pub preview_token: Option<String>,
    pub expires_at: i64,
    /// Confirmations the consent request must carry besides the preview token.
    pub confirmations: Vec<CleanupConfirmation>,
}
#[derive(Serialize, ts_rs::TS)]
pub struct CleanupStatus {
    pub list_id: String,
    pub media_type: MediaDomain,
    pub revision: i64,
    pub policy: CleanupRequest,
    pub generation: i64,
    pub reason: String,
    pub last_effects: i64,
    /// Confirmations recorded with the current grant.
    pub confirmations: Vec<CleanupConfirmation>,
    /// File-deleting effects admitted for this list and not yet finished by the worker.
    pub pending_effects: i64,
    /// Why this list's most recent file removal stopped, when it did not apply.
    pub blocked_reason: Option<String>,
}

const PREVIEW_SECONDS: i64 = 600;
const MAX_OWNERS: usize = 500;
const MAX_PREVIEW_BYTES: usize = 2 * 1024 * 1024;
type Auth = Option<Extension<AuthenticatedOperator>>;
type Endpoint = Path<(String, String)>;
type Input<T> = std::result::Result<Json<T>, JsonRejection>;

fn target(
    operator: Auth,
    Path((media, id)): Endpoint,
    query: RawQuery,
) -> Result<(MediaDomain, String)> {
    if operator.is_none() {
        return Err(ApiError::new(
            StatusCode::UNAUTHORIZED,
            "operator_required",
            "An authenticated administrator session is required",
        ));
    }
    let domain = match media.as_str() {
        "tv" => MediaDomain::Tv,
        "movies" => MediaDomain::Movies,
        _ => return Err(ApiError::not_found()),
    };
    if query.0.is_some() {
        return Err(ApiError::invalid("Unexpected cleanup parameters"));
    }
    Ok((
        domain,
        Uuid::parse_str(&id)
            .map_err(|_| ApiError::not_found())?
            .to_string(),
    ))
}
fn stale() -> ApiError {
    ApiError::conflict(
        "cleanup_preview_stale",
        "Sync all participants and request a fresh cleanup preview",
    )
}
fn digest(value: &impl Serialize) -> Result<String> {
    let bytes = serde_json::to_vec(value).map_err(|_| stale())?;
    Ok(ring::digest::digest(&ring::digest::SHA256, &bytes)
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}
fn wire(value: &impl Serialize) -> Result<String> {
    serde_json::to_value(value)
        .map_err(|_| stale())?
        .as_str()
        .map(str::to_owned)
        .ok_or_else(stale)
}
fn decode(mode: String, scope: String, tag_id: Option<i64>) -> Result<CleanupRequest> {
    serde_json::from_value(serde_json::json!({"mode":mode,"scope":scope,"tag_id":tag_id}))
        .map_err(|_| stale())
}
fn confirmations(json: &str) -> Result<Vec<CleanupConfirmation>> {
    serde_json::from_str(json).map_err(|_| stale())
}
async fn read(c: &Connection, d: MediaDomain, id: &str) -> Result<CleanupStatus> {
    let row=c.query("SELECT l.revision,coalesce(p.mode,'off'),coalesce(p.scope,'attributed'),p.tag_id,d.generation,d.reason,
        (SELECT count(*) FROM list_cleanup_effects e WHERE e.media_type=l.media_type AND e.generation=d.generation AND e.list_id=l.id AND e.result='applied'),
        coalesce(p.confirmations,'[]'),
        (SELECT count(*) FROM list_cleanup_effects e WHERE e.media_type=l.media_type AND e.list_id=l.id AND e.result IN ('admitted','running')),
        (SELECT CASE WHEN e.result='blocked' OR e.reason='owner_dependency' THEN e.reason END FROM list_cleanup_effects e
          WHERE e.media_type=l.media_type AND e.list_id=l.id AND e.mode='remove_delete_files' ORDER BY e.updated_at DESC,e.generation DESC LIMIT 1)
        FROM import_lists l JOIN list_cleanup_domains d ON d.media_type=l.media_type LEFT JOIN list_cleanup_policies p ON p.list_id=l.id WHERE l.id=? AND l.media_type=?",params![id,domain_name(d)]).await?.next().await?.ok_or_else(ApiError::not_found)?;
    Ok(CleanupStatus {
        list_id: id.to_owned(),
        media_type: d,
        revision: row.get(0)?,
        policy: decode(row.get(1)?, row.get(2)?, row.get(3)?)?,
        generation: row.get(4)?,
        reason: row.get(5)?,
        last_effects: row.get(6)?,
        confirmations: confirmations(&row.get::<String>(7)?)?,
        pending_effects: row.get(8)?,
        blocked_reason: row.get(9)?,
    })
}
pub(super) async fn status(
    State(engine): State<Arc<Engine>>,
    auth: Auth,
    path: Endpoint,
    q: RawQuery,
) -> Result<Json<CleanupStatus>> {
    let (d, id) = target(auth, path, q)?;
    read(&*engine.store.db.connect().await?, d, &id)
        .await
        .map(Json)
}

async fn plan(
    c: &Connection,
    d: MediaDomain,
    id: &str,
    policy: CleanupRequest,
) -> Result<(CleanupPreview, String)> {
    let status = read(c, d, id).await?;
    use CleanupMode::*;
    if policy.mode == Off
        || (policy.mode == Tag) != policy.tag_id.is_some()
        || (d == MediaDomain::Tv
            && (matches!(policy.mode, RemoveKeepFiles | RemoveDeleteFiles)
                || policy.scope == CleanupScope::WholeLibrary))
        || (d == MediaDomain::Movies && policy.mode == Tag)
    {
        return Err(ApiError::invalid(
            "Unsupported cleanup mode, scope or tag for this domain",
        ));
    }
    if let Some(tag) = policy.tag_id
        && scalar(
            c,
            "SELECT count(*) FROM tags WHERE media_type='tv' AND id=?",
            [tag],
        )
        .await?
            != 1
    {
        return Err(ApiError::invalid("Select an existing TV tag"));
    }
    let media = domain_name(d);
    if scalar(
        c,
        "SELECT count(*) FROM import_lists WHERE id=? AND enabled=1",
        [id],
    )
    .await?
        != 1
    {
        return Err(stale());
    }
    let evidence = generation::evidence(c, media, status.generation).await?;
    let bin = c
        .query(
            "SELECT path,revision FROM recycle_bin_settings WHERE media_type=?",
            [media],
        )
        .await?
        .next()
        .await?
        .ok_or_else(stale)?;
    let recycle: Option<String> = bin.get(0)?;
    let bin_revision: i64 = bin.get(1)?;
    let candidates = owners::inventory(c, d).await?;
    // Every other enabled, current policy of this domain. A change to any of them changes
    // which confirmations this one needs, so they are part of the preview's digest.
    let others = owners::policies(c, d, Some(id)).await?;
    let mut owners = Vec::new();
    let mut conflict = false;
    for item in &candidates {
        if policy.scope == CleanupScope::Attributed && item.source.as_deref() != Some(id) {
            continue;
        }
        conflict |= others.iter().any(|(list, other)| {
            other.votes_for(item.source.as_deref(), list)
                && (other.request.mode != policy.mode || other.request.tag_id != policy.tag_id)
        });
        let mut owner = item.owner.clone();
        owner.reason = if evidence.members.contains(&owner.external_id) {
            "retained_by_list"
        } else {
            "absent_from_union"
        }
        .into();
        if policy.mode == RemoveDeleteFiles && !owner.files.is_empty() {
            owner.file_effect = recycle
                .as_ref()
                .map(|p| format!("recycle:{p}"))
                .unwrap_or_else(|| "permanent".into());
        }
        owners.push(owner);
    }
    let mut required = Vec::new();
    if policy.scope == CleanupScope::WholeLibrary {
        required.push(CleanupConfirmation::WholeLibrary);
    }
    if conflict {
        required.push(CleanupConfirmation::ConflictingPolicies);
    }
    // Every owner is absent from the union right now and some policy, this one or another,
    // covers each of them: the generation would act on the whole library at once.
    if policy.mode != Log
        && !candidates.is_empty()
        && candidates.iter().all(|item| {
            !evidence.members.contains(&item.owner.external_id)
                && (policy.scope == CleanupScope::WholeLibrary
                    || item.source.as_deref() == Some(id)
                    || others
                        .iter()
                        .any(|(list, other)| other.votes_for(item.source.as_deref(), list)))
        })
    {
        required.push(CleanupConfirmation::CompleteWipe);
    }
    let hash = digest(&(
        media,
        id,
        status.revision,
        &policy,
        &evidence.hash,
        &candidates,
        bin_revision,
        &others,
        &required,
    ))?;
    let result = CleanupPreview {
        list_id: id.to_owned(),
        media_type: d,
        revision: status.revision,
        policy,
        count: owners.len() as i64,
        owners,
        reason: "preview".into(),
        preview_token: None,
        expires_at: now() + PREVIEW_SECONDS,
        confirmations: required,
    };
    Ok((result, hash))
}

pub(super) async fn preview(
    State(engine): State<Arc<Engine>>,
    auth: Auth,
    path: Endpoint,
    q: RawQuery,
    input: Input<CleanupRequest>,
) -> Result<Json<CleanupPreview>> {
    let (d, id) = target(auth, path, q)?;
    let policy = super::api::body(input)?;
    let c = engine.store.db.connect().await?;
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await?;
    let (mut result, hash) = plan(&tx, d, &id, policy).await?;
    tx.execute(
        "DELETE FROM list_cleanup_previews WHERE list_id=?",
        [id.clone()],
    )
    .await?;
    if result.reason == "preview" {
        let token = Uuid::new_v4().to_string();
        tx.execute(
            "INSERT INTO list_cleanup_previews(list_id,token,digest,expires_at) VALUES(?,?,?,?)",
            params![id, token.clone(), hash, result.expires_at],
        )
        .await?;
        result.preview_token = Some(token);
    }
    tx.commit().await?;
    Ok(Json(result))
}

pub(super) async fn set(
    State(engine): State<Arc<Engine>>,
    auth: Auth,
    path: Endpoint,
    q: RawQuery,
    input: Input<CleanupPolicyInput>,
) -> Result<Json<CleanupStatus>> {
    let (d, id) = target(auth, path, q)?;
    let CleanupPolicyInput {
        policy,
        preview_token,
        confirmations,
    } = super::api::body(input)?;
    let confirmed: BTreeSet<CleanupConfirmation> = confirmations.iter().copied().collect();
    let c = engine.store.db.connect().await?;
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await?;
    let current = read(&tx, d, &id).await?;
    if policy.mode != CleanupMode::Off {
        let token = preview_token.ok_or_else(stale)?;
        let (preview, hash) = plan(&tx, d, &id, policy.clone()).await?;
        if preview.reason!="preview" || tx.execute("DELETE FROM list_cleanup_previews WHERE list_id=? AND token=? AND digest=? AND expires_at>?",params![id.clone(),token,hash,now()]).await?!=1 {return Err(stale())}
        // The token proves the preview was read; each confirmation it required must be given
        // separately. Only a complete wipe may be confirmed before a preview requires it.
        let required: BTreeSet<_> = preview.confirmations.iter().copied().collect();
        if !required.is_subset(&confirmed)
            || confirmed.iter().any(|c| {
                !required.contains(c)
                    && !(*c == CleanupConfirmation::CompleteWipe && policy.mode != CleanupMode::Log)
            })
        {
            return Err(ApiError::conflict(
                "cleanup_confirmation_required",
                "Confirm exactly what the preview requires before granting cleanup",
            ));
        }
    } else if policy != CleanupRequest::default() || !confirmed.is_empty() {
        return Err(ApiError::invalid(
            "Disabling cleanup does not accept a tag, scope or confirmation",
        ));
    }
    tx.execute(
        "DELETE FROM list_cleanup_previews WHERE list_id=?",
        [id.clone()],
    )
    .await?;
    tx.execute(
        "DELETE FROM list_cleanup_policies WHERE list_id=?",
        [id.clone()],
    )
    .await?;
    if policy.mode != CleanupMode::Off {
        let confirmed = serde_json::to_string(&confirmed).map_err(|_| stale())?;
        tx.execute("INSERT INTO list_cleanup_policies(list_id,media_type,revision,grant_id,mode,scope,tag_id,confirmations) VALUES(?,?,?,?,?,?,?,?)",params![id.clone(),domain_name(d),current.revision,Uuid::new_v4().to_string(),wire(&policy.mode)?,wire(&policy.scope)?,policy.tag_id,confirmed]).await?;
    }
    let result = read(&tx, d, &id).await?;
    tx.commit().await?;
    Ok(Json(result))
}
