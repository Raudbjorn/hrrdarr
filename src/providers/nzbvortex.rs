//! NZBVortex API level 2.3+. Only the indexer sees a Newznab locator.
//! Queue group and upload marker identify a receipt, while add_uuid (or the
//! legacy numeric ID) identifies the remote job after an observed submission.
use super::{
    Credentials, ProviderSettings, UsenetPriority, UsenetScope, bad_endpoint,
    http::{HttpError, HttpOperation, HttpRequestBody},
    invalid,
    qbittorrent::{
        AddOutcome, ClientStatus, ClientStatusSnapshot, Control, DownloadDiagnostic, DownloadItem,
        DownloadPage, DownloadQuery, DownloadStatus, QbitError, Reconciliation, RootSource,
        SubmissionIdentity, digest_hex, endpoint_locality, target_domain, validate_remote_path,
    },
    sabnzbd::{self, PreparedNzb, UsenetJob},
};
use crate::{api::MediaDomain, db::MediaTarget};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::Serialize;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
type Result<T> = std::result::Result<T, QbitError>;
const MAX_JOBS: usize = 1000;
const MAX_GROUPS: usize = 256;
const HISTORY_LIMIT: usize = 30;
const MARKER: &str = ".hrrdarr-";

#[derive(Serialize, ts_rs::TS, Debug)]
pub struct VortexTest {
    pub nzbvortex_version: String,
    pub api_level: String,
    pub domains: Vec<MediaDomain>,
}

pub(super) fn validate_config(
    endpoint: &str,
    tv: &Option<UsenetScope>,
    movies: &Option<UsenetScope>,
) -> super::Result<()> {
    let url = url::Url::parse(endpoint).map_err(|_| bad_endpoint())?;
    if url.scheme() != "https"
        && !url
            .host_str()
            .is_some_and(|h| matches!(h, "127.0.0.1" | "[::1]"))
    {
        return Err(invalid(
            "Endpoint: NZBVortex needs https:// unless it runs on this machine",
        ));
    }
    for scope in tv.iter().chain(movies.iter()) {
        for priority in [scope.recent_priority, scope.older_priority] {
            if !matches!(
                priority,
                UsenetPriority::Default
                    | UsenetPriority::Low
                    | UsenetPriority::Normal
                    | UsenetPriority::High
            ) {
                return Err(invalid(
                    "Priority: NZBVortex offers default, low, normal or high",
                ));
            }
        }
    }
    Ok(())
}

// The API has used different JSON casing across versions. Ambiguous field
// aliases must never choose a different job, group or destination.
fn field<'a>(v: &'a Value, key: &str) -> Result<&'a Value> {
    let mut entries = v
        .as_object()
        .ok_or(QbitError::InvalidResponse)?
        .iter()
        .filter(|(k, _)| k.eq_ignore_ascii_case(key));
    let first = entries.next().map(|(_, v)| v).unwrap_or(&Value::Null);
    if entries.next().is_some() {
        return Err(QbitError::InvalidResponse);
    }
    Ok(first)
}
fn text<'a>(v: &'a Value, key: &str, max: usize) -> Result<&'a str> {
    field(v, key)?
        .as_str()
        .filter(|s| !s.is_empty() && s.len() <= max && !s.chars().any(char::is_control))
        .ok_or(QbitError::InvalidResponse)
}
fn number(v: &Value, key: &str) -> Result<u64> {
    field(v, key)?.as_u64().ok_or(QbitError::InvalidResponse)
}
fn marker(s: &str) -> Option<&str> {
    s.strip_suffix(".nzb")
        .unwrap_or(s)
        .rsplit_once(MARKER)
        .map(|(_, t)| t)
        .filter(|t| sabnzbd::hex_token(t))
}
fn identifier(v: &Value) -> Result<String> {
    let value = match field(v, "addUUID")? {
        Value::Null => format!("id-{}", number(v, "id")?),
        _ => text(v, "addUUID", 128)?.to_owned(),
    };
    Ok(digest_hex(
        &ring::digest::SHA1_FOR_LEGACY_USE_ONLY,
        format!("nzbvortex:{value}").as_bytes(),
    ))
}

struct Api<'o, 'a> {
    op: &'o HttpOperation<'a>,
    base: String,
    key: &'o str,
    session: String,
    version: String,
    level: String,
}
impl<'o, 'a> Api<'o, 'a> {
    fn redact(&self, value: &str) -> String {
        let mut clean = value.to_owned();
        for secret in [self.key, self.session.as_str()]
            .into_iter()
            .filter(|s| !s.is_empty())
        {
            clean = clean.replace(secret, "[redacted]");
        }
        clean
    }
    async fn request(
        &self,
        path: &str,
        mut params: Vec<(String, String)>,
        body: HttpRequestBody,
    ) -> Result<Value> {
        if !self.session.is_empty() {
            params.push(("sessionid".into(), self.session.clone()))
        }
        let response = self
            .op
            .request(&format!("{}/api/{path}", self.base), &params, &[], body)
            .await?;
        match response.status {
            200..=299 => {}
            401 | 403 => return Err(HttpError::Authentication.into()),
            500..=599 => return Err(HttpError::Transport.into()),
            _ => return Err(QbitError::Rejected),
        }
        let v: Value =
            serde_json::from_slice(&response.body).map_err(|_| QbitError::InvalidResponse)?;
        if let Some(result) = field(&v, "result")?.as_str() {
            match result.to_ascii_lowercase().as_str() {
                "ok" => {}
                "not_logged_in" | "notloggedin" => return Err(HttpError::Authentication.into()),
                _ => return Err(QbitError::Rejected),
            }
        }
        Ok(v)
    }
    async fn get(&self, path: &str) -> Result<Value> {
        self.request(path, vec![], HttpRequestBody::Empty).await
    }
    async fn connect(
        op: &'o HttpOperation<'a>,
        settings: &ProviderSettings,
        credentials: Option<&'o Credentials>,
    ) -> Result<Self> {
        settings.validate().map_err(|_| QbitError::InvalidRequest)?;
        let ProviderSettings::NzbVortex { endpoint, .. } = settings else {
            return Err(QbitError::InvalidRequest);
        };
        let Some(Credentials::ApiKey { api_key }) = credentials else {
            return Err(HttpError::Authentication.into());
        };
        if api_key.is_empty() {
            return Err(HttpError::Authentication.into());
        }
        let mut api = Self {
            op,
            base: endpoint.trim_end_matches('/').to_owned(),
            key: api_key,
            session: String::new(),
            version: String::new(),
            level: String::new(),
        };
        api.version = text(&api.get("app/appversion").await?, "version", 64)?.to_owned();
        api.level = text(&api.get("app/apilevel").await?, "apiLevel", 32)?.to_owned();
        let version: Vec<u32> = api
            .level
            .split('.')
            .map(str::parse)
            .collect::<std::result::Result<_, _>>()
            .map_err(|_| QbitError::InvalidResponse)?;
        if version.len() < 2 || (version[0], version[1]) < (2, 3) {
            return Err(QbitError::UnsupportedVersion);
        }
        let nonce = text(&api.get("auth/nonce").await?, "authNonce", 256)?.to_owned();
        let client_nonce = uuid::Uuid::new_v4().to_string();
        let challenge = format!("{nonce}:{client_nonce}:{api_key}");
        let proof = STANDARD.encode(ring::digest::digest(
            &ring::digest::SHA256,
            challenge.as_bytes(),
        ));
        let response = api
            .request(
                "auth/login",
                vec![
                    ("nonce".into(), nonce),
                    ("cnonce".into(), client_nonce),
                    ("hash".into(), proof),
                ],
                HttpRequestBody::Empty,
            )
            .await?;
        if !text(&response, "loginResult", 32)?.eq_ignore_ascii_case("successful") {
            return Err(HttpError::Authentication.into());
        }
        api.session = text(&response, "sessionId", 512)?.to_owned();
        Ok(api)
    }
    async fn groups(&self) -> Result<BTreeMap<String, GroupRoot>> {
        let response = self.get("group").await?;
        let rows = field(&response, "groups")?
            .as_array()
            .filter(|v| v.len() <= MAX_GROUPS)
            .ok_or(QbitError::InvalidResponse)?;
        let mut groups = BTreeMap::new();
        for row in rows {
            let name = text(row, "groupName", 256)?.to_lowercase();
            let raw_root = match field(row, "savePath")? {
                Value::Null => field(row, "destinationPath")?,
                other => other,
            };
            let output_root = match raw_root {
                Value::Null => GroupRoot::Missing,
                Value::String(s) if s.trim().is_empty() => GroupRoot::Missing,
                Value::String(s) => {
                    let trimmed = s.trim_end_matches(['/', '\\']);
                    if !trimmed.is_empty()
                        && validate_remote_path(trimmed).is_ok()
                        && super::valid_remote_directory(trimmed)
                    {
                        GroupRoot::Valid(trimmed.to_owned())
                    } else {
                        GroupRoot::Invalid
                    }
                }
                _ => GroupRoot::Invalid,
            };
            if groups.insert(name, output_root).is_some() {
                return Err(QbitError::ScopeConflict);
            }
        }
        Ok(groups)
    }
    async fn queue(&self) -> Result<Vec<Value>> {
        // Read across groups so a moved marker cannot authorize another submission.
        let response = self
            .request(
                "nzb",
                vec![("limitDone".into(), HISTORY_LIMIT.to_string())],
                HttpRequestBody::Empty,
            )
            .await?;
        let jobs = field(&response, "nzbs")?
            .as_array()
            .filter(|v| v.len() <= MAX_JOBS)
            .ok_or(QbitError::InvalidResponse)?;
        Ok(jobs.clone())
    }
    fn owned<'v>(
        &self,
        rows: &'v [Value],
        group: &str,
        expected: Option<&str>,
    ) -> Result<Vec<&'v Value>> {
        let mut seen = BTreeSet::new();
        let mut jobs = Vec::new();
        for row in rows {
            let filename = field(row, "nzbFilename")?.as_str().unwrap_or("");
            let title = field(row, "uiTitle")?.as_str().unwrap_or("");
            let Some(token) = marker(filename).or_else(|| marker(title)) else {
                continue;
            };
            if expected.is_some_and(|t| t != token) {
                continue;
            }
            if !seen.insert(token) || marker(title).is_some_and(|other| other != token) {
                return Err(QbitError::ScopeConflict);
            }
            if text(row, "groupName", 256)?.to_lowercase() != group.to_lowercase() {
                if expected.is_some() {
                    return Err(QbitError::ScopeConflict);
                }
                continue;
            }
            jobs.push(row);
        }
        Ok(jobs)
    }
    fn item(&self, row: &Value, domain: MediaDomain, group: &str) -> Result<DownloadItem> {
        let title = text(row, "uiTitle", 1024)?;
        let name = if marker(title).is_some() {
            title.rsplit_once(MARKER).map_or(title, |(t, _)| t)
        } else {
            title
        };
        let size = number(row, "totalDownloadSize")?;
        let done = number(row, "downloadedSize")?.min(size);
        let state = number(row, "state")?;
        let status = match state {
            20 => DownloadStatus::Completed,
            5 | 21 | 22 | 24 => DownloadStatus::Failed,
            23 => DownloadStatus::Warning,
            _ if field(row, "isPaused")?.as_bool() == Some(true) => DownloadStatus::Paused,
            0 => DownloadStatus::Queued,
            1..=19 => DownloadStatus::Downloading,
            _ => DownloadStatus::Unknown,
        };
        let completed = status == DownloadStatus::Completed;
        Ok(DownloadItem {
            hash: identifier(row)?,
            domain,
            name: self.redact(name),
            category: group.to_owned(),
            diagnostic: matches!(status, DownloadStatus::Failed | DownloadStatus::Warning)
                .then_some(DownloadDiagnostic::Error),
            message: (state == 5).then(|| "Encrypted download: password required".into()),
            status,
            completed,
            size_bytes: size,
            remaining_bytes: Some(if completed { 0 } else { size - done }),
            progress: if completed {
                1.
            } else {
                done as f64 / size.max(1) as f64
            },
            download_bytes_per_second: field(row, "transferedSpeed")?.as_u64().unwrap_or(0),
            upload_bytes_per_second: 0,
            ratio: 0.,
            seeding_seconds: None,
            cleanup_ready: true,
            eta_seconds: None,
        })
    }
    /// Where the output is, and whether that is the job's own folder and not its one file.
    async fn output(&self, row: &Value) -> Result<(String, bool)> {
        let folder = text(row, "destinationPath", 4096)?.trim_end_matches('/');
        validate_remote_path(folder)?;
        if !folder.starts_with('/')
            || folder[1..]
                .split('/')
                .any(|part| matches!(part, "" | "." | ".."))
        {
            return Err(QbitError::InvalidResponse);
        }
        if folder.rsplit('/').next() == Some(text(row, "uiTitle", 1024)?) {
            return Ok((folder.to_owned(), true));
        }
        // A shared destination is not a job folder. Accept exactly one safe leaf.
        let response = self.get(&format!("file/{}", number(row, "id")?)).await?;
        let files = field(&response, "files")?
            .as_array()
            .filter(|v| v.len() == 1)
            .ok_or(QbitError::ScopeConflict)?;
        let file = text(&files[0], "fileName", 255)?;
        if matches!(file, "." | "..") || file.contains(['/', '\\', ':']) {
            return Err(QbitError::InvalidResponse);
        }
        Ok((format!("{folder}/{file}"), false))
    }
}

pub async fn test_connection(
    op: &HttpOperation<'_>,
    settings: &ProviderSettings,
    credentials: Option<&Credentials>,
) -> Result<VortexTest> {
    let api = Api::connect(op, settings, credentials).await?;
    let groups = api.groups().await?;
    let mut domains = vec![];
    let ProviderSettings::NzbVortex { tv, movies, .. } = settings else {
        return Err(QbitError::ScopeConflict);
    };
    for (domain, scope) in [(MediaDomain::Tv, tv), (MediaDomain::Movies, movies)] {
        if let Some(scope) = scope {
            if !groups.contains_key(&scope.category.to_lowercase()) {
                return Err(QbitError::ScopeConflict);
            }
            domains.push(domain);
        }
    }
    api.queue().await?;
    Ok(VortexTest {
        nzbvortex_version: api.redact(&api.version),
        api_level: api.level,
        domains,
    })
}

pub(crate) async fn client_status_snapshot(
    op: &HttpOperation<'_>,
    settings: &ProviderSettings,
    credentials: Option<&Credentials>,
    domain: MediaDomain,
) -> Result<ClientStatusSnapshot> {
    let configured = sabnzbd::scope(settings, domain)?;
    let locality = endpoint_locality(settings.endpoint())?;
    let api = Api::connect(op, settings, credentials).await?;
    let groups = api.groups().await?;
    let ProviderSettings::NzbVortex { tv, movies, .. } = settings else {
        return Err(QbitError::ScopeConflict);
    };
    for scope in tv.iter().chain(movies.iter()) {
        if !groups.contains_key(&scope.category.to_lowercase()) {
            return Err(QbitError::ScopeConflict);
        }
    }
    api.queue().await?;
    match groups.get(&configured.category.to_lowercase()) {
        Some(GroupRoot::Valid(remote_root)) => Ok(ClientStatusSnapshot::Status(ClientStatus {
            sorting_mode: Ok(None),
            domain,
            remote_root: remote_root.clone(),
            root_source: RootSource::Category,
            locality,
            removes_completed_downloads: false,
        })),
        Some(GroupRoot::Invalid) => Ok(ClientStatusSnapshot::OutputInvalid(
            super::qbittorrent::StatusWithoutOutput::new(locality, false),
        )),
        Some(GroupRoot::Missing) | None => Ok(ClientStatusSnapshot::OutputMissing(
            super::qbittorrent::StatusWithoutOutput::new(locality, false),
        )),
    }
}

enum GroupRoot {
    Missing,
    Valid(String),
    Invalid,
}

/// Exposes group output-root discovery for loopback contract tests.
pub async fn client_status_snapshot_for_tests(
    op: &HttpOperation<'_>,
    settings: &ProviderSettings,
    credentials: Option<&Credentials>,
    domain: MediaDomain,
) -> Result<Option<(String, bool)>> {
    match client_status_snapshot(op, settings, credentials, domain).await? {
        ClientStatusSnapshot::Status(status) => Ok(Some((
            status.remote_root,
            status.root_source == RootSource::Category,
        ))),
        ClientStatusSnapshot::OutputMissing(_) => Ok(None),
        ClientStatusSnapshot::OutputInvalid(_) => Err(QbitError::InvalidResponse),
    }
}

pub async fn refresh_pages(
    op: &HttpOperation<'_>,
    settings: &ProviderSettings,
    credentials: Option<&Credentials>,
    domain: MediaDomain,
) -> Result<Vec<DownloadItem>> {
    let listing = refresh_listing(op, settings, credentials, domain).await?;
    Ok(listing.items)
}

/// The jobs, and whether the client had room for more finished jobs, so that none was cut off.
pub async fn refresh_listing(
    op: &HttpOperation<'_>,
    settings: &ProviderSettings,
    credentials: Option<&Credentials>,
    domain: MediaDomain,
) -> Result<super::Listing> {
    let group = &sabnzbd::scope(settings, domain)?.category;
    let api = Api::connect(op, settings, credentials).await?;
    let rows = api.queue().await?;
    // The limit covers the jobs of every group. Any state that is not known to be active counts.
    let finished = rows
        .iter()
        .filter(|row| !row["state"].as_u64().is_some_and(|state| state < 20))
        .count();
    let mut items = api
        .owned(&rows, group, None)?
        .into_iter()
        .map(|row| api.item(row, domain, group))
        .collect::<Result<Vec<_>>>()?;
    items.sort_by(|a, b| a.hash.cmp(&b.hash));
    if items.windows(2).any(|w| w[0].hash == w[1].hash) {
        return Err(QbitError::ScopeConflict);
    }
    Ok(super::Listing {
        items,
        complete: finished < HISTORY_LIMIT,
    })
}

pub async fn query(
    op: &HttpOperation<'_>,
    settings: &ProviderSettings,
    credentials: Option<&Credentials>,
    request: &DownloadQuery,
) -> Result<DownloadPage> {
    if !(1..=500).contains(&request.limit) || request.offset > i32::MAX as u32 {
        return Err(QbitError::InvalidRequest);
    }
    if request.imported {
        return Err(QbitError::ScopeConflict);
    }
    let items = refresh_pages(op, settings, credentials, request.domain).await?;
    let end = request.offset + request.limit;
    Ok(DownloadPage {
        domain: request.domain,
        offset: request.offset,
        limit: request.limit,
        next_offset: ((end as usize) < items.len()).then_some(end),
        items: items
            .into_iter()
            .skip(request.offset as usize)
            .take(request.limit as usize)
            .collect(),
    })
}

fn find<'a>(api: &Api<'_, '_>, rows: &'a [Value], group: &str, remote: &str) -> Result<&'a Value> {
    let mut matched = None;
    for row in api.owned(rows, group, None)? {
        if identifier(row)? == remote && matched.replace(row).is_some() {
            return Err(QbitError::ScopeConflict);
        }
    }
    matched.ok_or(QbitError::NotFound)
}

pub async fn job(
    op: &HttpOperation<'_>,
    settings: &ProviderSettings,
    credentials: Option<&Credentials>,
    target: &MediaTarget,
    remote: &str,
) -> Result<UsenetJob> {
    let domain = target_domain(target)?;
    let group = &sabnzbd::scope(settings, domain)?.category;
    let api = Api::connect(op, settings, credentials).await?;
    let rows = api.queue().await?;
    let row = find(&api, &rows, group, remote)?;
    let item = api.item(row, domain, group)?;
    let (storage, own_folder) = if item.completed {
        let (path, folder) = api.output(row).await?;
        (Some(path), folder)
    } else {
        (None, false)
    };
    Ok(UsenetJob {
        item,
        single_file: storage.is_some() && !own_folder,
        storage,
        own_folder,
    })
}

pub async fn reconcile(
    op: &HttpOperation<'_>,
    settings: &ProviderSettings,
    credentials: Option<&Credentials>,
    identity: &SubmissionIdentity,
) -> Result<Reconciliation> {
    let (domain, token) = sabnzbd::validate_identity(identity, settings)?;
    let group = &sabnzbd::scope(settings, domain)?.category;
    let api = Api::connect(op, settings, credentials).await?;
    let rows = api.queue().await?;
    Ok(match api.owned(&rows, group, Some(&token))?.first() {
        Some(row) => Reconciliation::Observed {
            hash: identifier(row)?,
        },
        None => Reconciliation::NotObserved,
    })
}

pub(super) async fn submit_inner(
    op: &HttpOperation<'_>,
    settings: &ProviderSettings,
    credentials: Option<&Credentials>,
    prepared: PreparedNzb,
    add_started: &mut bool,
) -> Result<AddOutcome> {
    let (domain, token) = sabnzbd::validate_identity(prepared.identity(), settings)?;
    let scope = sabnzbd::scope(settings, domain)?;
    let api = Api::connect(op, settings, credentials).await?;
    if !api
        .groups()
        .await?
        .contains_key(&scope.category.to_lowercase())
    {
        return Err(QbitError::ScopeConflict);
    }
    let before = api.queue().await?;
    if let Some(row) = api.owned(&before, &scope.category, Some(&token))?.first() {
        return Ok(AddOutcome::AlreadyPresent {
            hash: identifier(row)?,
        });
    }
    let priority = match if prepared.recent {
        scope.recent_priority
    } else {
        scope.older_priority
    } {
        UsenetPriority::High => "1",
        UsenetPriority::Low => "-1",
        UsenetPriority::Default | UsenetPriority::Normal => "0",
        _ => return Err(QbitError::InvalidRequest),
    };
    let file = sabnzbd::fetch_nzb(op, &prepared).await?;
    op.ensure_active()?;
    *add_started = true;
    op.arm_add();
    let response = api
        .request(
            "nzb/add",
            vec![
                ("groupname".into(), scope.category.clone()),
                ("priority".into(), priority.into()),
            ],
            HttpRequestBody::Multipart {
                field_name: "name".into(),
                file_name: sabnzbd::nzb_filename(&prepared.job_name, &token),
                file,
                fields: vec![],
            },
        )
        .await
        .map_err(|_| QbitError::MutationUnknown)?;
    op.confirming_add();
    let id = text(&response, "add_uuid", 128).map_err(|_| QbitError::MutationUnknown)?;
    let rows = api.queue().await.map_err(|_| QbitError::MutationUnknown)?;
    let owned = api
        .owned(&rows, &scope.category, Some(&token))
        .map_err(|_| QbitError::MutationUnknown)?;
    let row = owned.first().ok_or(QbitError::MutationUnknown)?;
    if text(row, "addUUID", 128).ok() != Some(id) {
        return Err(QbitError::MutationUnknown);
    }
    Ok(AddOutcome::Observed {
        hash: identifier(row)?,
    })
}

/// Queue control for an NZB receipt. Only removal is offered; pause/resume and
/// the torrent-only actions are refused rather than silently downgraded.
pub async fn control(
    op: &HttpOperation<'_>,
    settings: &ProviderSettings,
    credentials: Option<&Credentials>,
    target: impl crate::providers::qbittorrent::ControlScope,
    expected: &str,
    action: Control,
) -> Result<()> {
    let Control::Remove { delete_files } = action else {
        return Err(QbitError::UnsupportedFeature);
    };
    remove(op, settings, credentials, target, expected, delete_files).await
}

/// The caller owns durable removal intent. Never replay an ambiguous cancel.
pub async fn remove(
    op: &HttpOperation<'_>,
    settings: &ProviderSettings,
    credentials: Option<&Credentials>,
    target: impl crate::providers::qbittorrent::ControlScope,
    remote: &str,
    delete_data: bool,
) -> Result<()> {
    let domain = target.control_domain()?;
    let group = &sabnzbd::scope(settings, domain)?.category;
    let api = Api::connect(op, settings, credentials).await?;
    let rows = api.queue().await?;
    let id = number(find(&api, &rows, group, remote)?, "id")?;
    let action = if delete_data {
        "cancelDelete"
    } else {
        "cancel"
    };
    api.get(&format!("nzb/{id}/{action}"))
        .await
        .map_err(|_| QbitError::MutationUnknown)?;
    let after = api.queue().await.map_err(|_| QbitError::MutationUnknown)?;
    if after
        .iter()
        .any(|r| identifier(r).is_ok_and(|i| i == remote))
    {
        return Err(QbitError::MutationUnknown);
    }
    Ok(())
}
