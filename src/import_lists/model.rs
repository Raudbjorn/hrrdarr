//! Wire DTOs for import lists. TV and movie lists are one resource qualified by `media_type`; a
//! list's tags, profile, root folder and exclusions are always scoped to that domain. Secrets are
//! write-only.
use crate::{
    api::MediaDomain,
    library::{Availability, SeriesType},
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use uuid::Uuid;

pub const MAX_NAME_BYTES: usize = 128;
pub const MAX_TAGS: usize = 200;
pub const MAX_LISTS: i64 = 64;
/// Hard cap on one fetched list; a larger list fails with `resource_limit` instead of truncating.
pub const MAX_ITEMS: usize = 5000;
pub const MAX_EXCLUSIONS_PER_REQUEST: usize = 500;

/// A configured non-secret value. Secrets travel only in [`ImportListInput::secrets`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
#[serde(untagged)]
#[ts(rename = "ImportListSettingValue")]
pub enum SettingValue {
    Bool(bool),
    Int(i64),
    Text(String),
}

/// Monitoring policy applied when a list adds a title.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, ts_rs::TS)]
#[serde(rename_all = "snake_case")]
#[ts(rename = "ImportListMonitor")]
pub enum Monitor {
    #[default]
    All,
    None,
    FirstSeason,
    LastSeason,
    Future,
    Recent,
    Missing,
    Existing,
    Pilot,
    MonitorSpecials,
    UnmonitorSpecials,
    MovieAndCollection,
}
impl Monitor {
    pub fn text(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::None => "none",
            Self::FirstSeason => "first_season",
            Self::LastSeason => "last_season",
            Self::Future => "future",
            Self::Recent => "recent",
            Self::Missing => "missing",
            Self::Existing => "existing",
            Self::Pilot => "pilot",
            Self::MonitorSpecials => "monitor_specials",
            Self::UnmonitorSpecials => "unmonitor_specials",
            Self::MovieAndCollection => "movie_and_collection",
        }
    }
    pub fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "all" => Self::All,
            "none" => Self::None,
            "first_season" => Self::FirstSeason,
            "last_season" => Self::LastSeason,
            "future" => Self::Future,
            "recent" => Self::Recent,
            "missing" => Self::Missing,
            "existing" => Self::Existing,
            "pilot" => Self::Pilot,
            "monitor_specials" => Self::MonitorSpecials,
            "unmonitor_specials" => Self::UnmonitorSpecials,
            "movie_and_collection" => Self::MovieAndCollection,
            _ => return None,
        })
    }
}

/// How a TV import list applies its tags to series already in the library.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, ts_rs::TS)]
#[serde(rename_all = "snake_case")]
#[ts(rename = "ImportListTagExisting")]
pub enum TagExisting {
    #[default]
    None,
    Add,
    Sync,
}
impl TagExisting {
    pub fn text(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Add => "add",
            Self::Sync => "sync",
        }
    }
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "none" => Some(Self::None),
            "add" => Some(Self::Add),
            "sync" => Some(Self::Sync),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Deserialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
#[ts(rename = "ImportListInput", optional_fields)]
pub struct ImportListInput {
    pub name: String,
    pub implementation: String,
    pub media_type: MediaDomain,
    #[serde(default = "yes")]
    pub enabled: bool,
    /// Off: the list is fetched and its membership recorded, but nothing is added.
    #[serde(default = "yes")]
    pub enable_automatic_add: bool,
    #[serde(default)]
    pub search_on_add: bool,
    #[serde(default)]
    pub monitor: Monitor,
    pub monitor_new_items: Option<crate::library::NewItems>,
    /// TV only; defaults to `none`.
    #[serde(default)]
    pub tag_existing: Option<TagExisting>,
    pub quality_profile_id: Option<i64>,
    pub root_folder_id: Option<i64>,
    /// Movies only.
    pub minimum_availability: Option<Availability>,
    /// TV only; defaults to standard.
    pub series_type: Option<SeriesType>,
    /// TV only; defaults to true.
    pub season_folder: Option<bool>,
    /// Minutes between scheduled syncs; defaults to the implementation default.
    pub interval_minutes: Option<i64>,
    #[serde(default)]
    pub tag_ids: Vec<i64>,
    #[serde(default)]
    pub settings: BTreeMap<String, SettingValue>,
    /// On update an absent key keeps the stored value and `null` clears it.
    #[serde(default)]
    pub secrets: BTreeMap<String, Option<String>>,
    /// Required on update; must equal the stored revision.
    pub revision: Option<i64>,
}
fn yes() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, ts_rs::TS)]
#[ts(rename = "ImportList")]
pub struct ImportList {
    pub id: Uuid,
    pub name: String,
    pub implementation: String,
    pub media_type: MediaDomain,
    pub enabled: bool,
    pub enable_automatic_add: bool,
    pub search_on_add: bool,
    pub monitor: Monitor,
    pub monitor_new_items: Option<crate::library::NewItems>,
    pub tag_existing: Option<TagExisting>,
    pub quality_profile_id: Option<i64>,
    pub root_folder_id: Option<i64>,
    pub minimum_availability: Option<Availability>,
    pub series_type: Option<SeriesType>,
    pub season_folder: Option<bool>,
    pub interval_minutes: i64,
    pub tag_ids: Vec<i64>,
    pub revision: i64,
    pub settings: BTreeMap<String, SettingValue>,
    /// Names of secrets that are configured; the values are never returned.
    pub secrets_configured: Vec<String>,
    pub last_sync_at: Option<i64>,
    pub last_success_at: Option<i64>,
    pub last_error: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, Serialize, ts_rs::TS)]
#[ts(rename = "ImportListCollection")]
pub struct ImportListCollection {
    pub items: Vec<ImportList>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ts_rs::TS)]
#[serde(rename_all = "snake_case")]
#[ts(rename = "ImportListFieldKind")]
pub enum FieldKind {
    Text,
    Url,
    Number,
    Boolean,
    Select,
}

#[derive(Debug, Clone, Serialize, ts_rs::TS)]
#[ts(rename = "ImportListField")]
pub struct Field {
    pub name: &'static str,
    pub label: &'static str,
    pub kind: FieldKind,
    pub required: bool,
    /// Secret fields are submitted through `secrets`, stored encrypted and never returned.
    pub secret: bool,
    pub help: &'static str,
    pub default: Option<SettingValue>,
    pub options: Vec<&'static str>,
    pub option_labels: BTreeMap<String, String>,
    /// A select option can require a longer refresh interval than the provider default.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub option_minimum_minutes: Option<BTreeMap<String, u32>>,
    /// Select options whose service closed. A saved list may keep one; a new one cannot choose it.
    pub discontinued_options: Vec<&'static str>,
    pub min: Option<i64>,
    pub max: Option<i64>,
    pub max_length: Option<u32>,
}

#[derive(Debug, Clone, Serialize, ts_rs::TS)]
#[ts(rename = "ImportListOAuthSetupGuide")]
pub struct OAuthSetupGuide {
    pub provider: &'static str,
    pub registration_url: &'static str,
    pub env_vars: Vec<&'static str>,
    pub env_configured: bool,
    pub instructions: &'static str,
}

#[derive(Debug, Clone, Serialize, ts_rs::TS)]
#[ts(rename = "ImportListImplementation")]
pub struct ImplementationSchema {
    pub implementation: &'static str,
    pub label: &'static str,
    pub description: &'static str,
    pub domains: Vec<MediaDomain>,
    pub default_interval_minutes: i64,
    pub min_interval_minutes: i64,
    /// Domains whose minimum exceeds `min_interval_minutes`; empty for most implementations.
    pub domain_min_interval_minutes: Vec<DomainMinimum>,
    pub fields: Vec<Field>,
    /// How a saved list connects to an account: `device` (enter a code on the service's site:
    /// Trakt, Simkl), `pin` (sign in on a page that carries the code: plex.tv) or `redirect`
    /// (approve, then the service redirects back: MyAnimeList); null without a grant flow.
    pub authorization: Option<&'static str>,
    /// Developer-application registration guidance and environment-variable default status.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub oauth_setup: Option<OAuthSetupGuide>,
    /// Why the service can no longer be read. A saved list stays, but no new one can be added.
    pub discontinued: Option<&'static str>,
}

#[derive(Debug, Clone, Serialize, ts_rs::TS)]
#[ts(rename = "ImportListDomainMinimum")]
pub struct DomainMinimum {
    pub media_type: MediaDomain,
    pub minutes: i64,
}

#[derive(Debug, Clone, Serialize, ts_rs::TS)]
#[ts(rename = "ImportListImplementationCollection")]
pub struct ImplementationList {
    pub items: Vec<ImplementationSchema>,
}

#[derive(Debug, Clone, Deserialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
#[ts(rename = "ImportListTestInput", optional_fields)]
pub struct TestInput {
    /// A saved list whose stored secrets fill any secret not supplied in the draft.
    pub existing_id: Option<Uuid>,
    pub draft: ImportListInput,
}

#[derive(Debug, Clone, Serialize, ts_rs::TS)]
#[ts(rename = "ImportListTestResult")]
pub struct TestResult {
    pub ok: bool,
    /// Items the provider returned (the test fetches the same way a sync does, without adding).
    pub item_count: Option<i64>,
    /// Stable machine class; never contains remote bodies, URLs or secrets.
    pub error: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ts_rs::TS)]
#[serde(rename_all = "snake_case")]
#[ts(rename = "ImportListRunStatus")]
pub enum RunStatus {
    Queued,
    Running,
    Succeeded,
    Failed,
}
impl RunStatus {
    pub fn parse(value: &str) -> Self {
        match value {
            "queued" => Self::Queued,
            "running" => Self::Running,
            "succeeded" => Self::Succeeded,
            _ => Self::Failed,
        }
    }
}

#[derive(Debug, Clone, Serialize, ts_rs::TS)]
#[ts(rename = "ImportListRun")]
pub struct Run {
    pub id: Uuid,
    pub list_id: Uuid,
    pub media_type: MediaDomain,
    /// `manual` (Sync now) or `scheduled`.
    pub origin: String,
    pub status: RunStatus,
    /// The membership snapshot was fetched; later claims resume from it without refetching.
    pub fetched: bool,
    pub attempts: i64,
    pub items_fetched: i64,
    pub added: i64,
    pub existing: i64,
    pub excluded: i64,
    pub unresolved: i64,
    pub failed: i64,
    /// Items of the snapshot still waiting to be processed.
    pub pending: i64,
    pub error_code: Option<String>,
    pub created_at: i64,
    pub started_at: Option<i64>,
    pub completed_at: Option<i64>,
    /// Consecutive reclaims after the claiming process stopped mid-pass, since the run last made
    /// persisted progress. At the engine bound the run fails with `interrupted` and can be resumed.
    pub interruptions: i64,
}

#[derive(Debug, Clone, Serialize, ts_rs::TS)]
#[ts(rename = "ImportListRunCollection")]
pub struct RunCollection {
    pub items: Vec<Run>,
}

#[derive(Debug, Clone, Serialize, ts_rs::TS)]
#[ts(rename = "ImportListSyncAll")]
pub struct SyncAll {
    pub runs: Vec<Run>,
    /// Lists skipped because they are disabled or already have an active run.
    pub skipped: i64,
}

#[derive(Debug, Clone, Serialize, ts_rs::TS)]
#[ts(rename = "ImportListItem")]
pub struct Item {
    pub key: String,
    pub title: String,
    pub year: Option<i64>,
    pub tvdb_id: Option<i64>,
    pub tmdb_id: Option<i64>,
    pub imdb_id: Option<String>,
    /// pending, added, existing, excluded, unresolved or failed.
    pub state: String,
    pub error_code: Option<String>,
    pub library_id: Option<i64>,
    /// pending (until every chunk is queued) or admitted; admission queues durable commands, not
    /// a claim of search success.
    pub search_status: Option<String>,
    pub search_error_code: Option<String>,
    /// pending (nothing queued yet), partial (some chunks queued, more remain), admitted (all
    /// queued) or blocked (waiting for a key or indexer configuration; see `search_error_code`).
    /// Waiting for command capacity is pending or partial, never blocked.
    pub search_progress: Option<String>,
    /// Monitored targets when the capture was fixed (episodes for TV, the movie for movies); null
    /// for requests not yet captured or admitted before progress was recorded.
    pub search_targets_total: Option<i64>,
    /// Targets whose searches are queued so far; null when `search_targets_total` is null.
    pub search_targets_admitted: Option<i64>,
    /// Search commands queued so far; null when `search_targets_total` is null.
    pub search_commands_admitted: Option<i64>,
}

/// Item-level progress of a search-on-add request (see [`Item::search_progress`]).
pub fn search_progress(status: &str, error: Option<&str>, targets_admitted: i64) -> &'static str {
    if status == "admitted" {
        return "admitted";
    }
    if matches!(
        error,
        Some("key_unavailable" | "no_search_indexer" | "search_on_add_target_limit")
    ) {
        return "blocked";
    }
    if targets_admitted > 0 {
        "partial"
    } else {
        "pending"
    }
}

#[derive(Debug, Clone, Serialize, ts_rs::TS)]
#[ts(rename = "ImportListItemPage")]
pub struct ItemPage {
    pub items: Vec<Item>,
    pub total: i64,
    pub limit: u16,
    pub offset: u32,
}

#[derive(Debug, Clone, Deserialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
#[ts(rename = "ImportListExclusionInput", optional_fields)]
pub struct ExclusionInput {
    pub media_type: MediaDomain,
    /// TVDB id for TV, TMDb id for movies.
    pub external_id: i64,
    pub title: String,
    pub year: Option<i64>,
}

#[derive(Debug, Clone, Serialize, ts_rs::TS)]
#[ts(rename = "ImportListExclusion")]
pub struct Exclusion {
    pub id: i64,
    pub media_type: MediaDomain,
    pub external_id: i64,
    pub title: String,
    pub year: Option<i64>,
    pub created_at: i64,
}

#[derive(Debug, Clone, Serialize, ts_rs::TS)]
#[ts(rename = "ImportListExclusionPage")]
pub struct ExclusionPage {
    pub items: Vec<Exclusion>,
    pub total: i64,
    pub limit: u16,
    pub offset: u32,
}

#[derive(Debug, Clone, Deserialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
#[ts(rename = "ImportListExclusionBulkDelete")]
pub struct ExclusionBulkDelete {
    pub ids: Vec<i64>,
}

/// One item as a provider reports it, before resolution to a library identity.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ListItem {
    /// Catalog namespace and source id, retained in the snapshot key.
    pub anime_id: Option<(&'static str, i64)>,
    pub tvdb_id: Option<i64>,
    pub tmdb_id: Option<i64>,
    pub imdb_id: Option<String>,
    pub title: String,
    pub year: Option<i64>,
}

/// OAuth connection state of a list. `none`: no connection, so a static token (or none, for public
/// lists) is used; once connected the connection is the only credential its syncs use.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ts_rs::TS)]
#[serde(rename_all = "snake_case")]
#[ts(rename = "ImportListAuthorizationState")]
pub enum AuthorizationState {
    None,
    Connected,
    /// A token refresh is in flight.
    Refreshing,
    /// Syncs fail with `reconnect_required` until the user authorizes again; list and library
    /// data are kept.
    ReconnectRequired,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ts_rs::TS)]
#[serde(rename_all = "snake_case")]
#[ts(rename = "ImportListAuthorizationSessionStatus")]
pub enum SessionStatus {
    Pending,
    Approved,
    Denied,
    Expired,
    Failed,
}
impl SessionStatus {
    pub fn parse(value: &str) -> Self {
        match value {
            "pending" => Self::Pending,
            "approved" => Self::Approved,
            "denied" => Self::Denied,
            "expired" => Self::Expired,
            _ => Self::Failed,
        }
    }
}

/// An authorization the user completes on the service's own site. The device code, PIN id or
/// PKCE verifier stays server-side.
#[derive(Debug, Clone, Serialize, ts_rs::TS)]
#[ts(rename = "ImportListAuthorizationSession")]
pub struct AuthorizationSession {
    pub status: SessionStatus,
    /// Code the user enters at `verification_url` (`device`), the PIN the sign-in page shows
    /// (`pin`), or the placeholder `browser` (`redirect`: there is no code).
    pub user_code: String,
    pub verification_url: String,
    /// Seconds between polls the service asked for (raised after a slow-down answer).
    pub interval_seconds: i64,
    pub expires_at: i64,
    /// The server does not contact the service for this session before this time.
    pub next_poll_at: i64,
    /// Failure class of a finished session, or the transient class of the last poll while pending.
    pub error_code: Option<String>,
    pub created_at: i64,
}

/// Authorization status of one list. Tokens and service responses are never part of it.
#[derive(Debug, Clone, Serialize, ts_rs::TS)]
#[ts(rename = "ImportListAuthorization")]
pub struct Authorization {
    pub list_id: Uuid,
    /// `device`, `pin` or `redirect` (see the schema's `authorization`), otherwise null.
    pub method: Option<String>,
    pub state: AuthorizationState,
    /// Why a reconnect is required: `refresh_rejected`, `refresh_ambiguous`,
    /// `refresh_interrupted` or `credentials_unreadable`.
    pub reason: Option<String>,
    pub connected_at: Option<i64>,
    pub refreshed_at: Option<i64>,
    /// Null for grants that do not expire (Plex, Simkl).
    pub expires_at: Option<i64>,
    /// The token is refreshed by the first sync after this time; null when it is never refreshed.
    pub refresh_after: Option<i64>,
    pub session: Option<AuthorizationSession>,
    /// Server clock (seconds) when this status was read, for countdowns independent of the client clock.
    pub server_time: i64,
}
