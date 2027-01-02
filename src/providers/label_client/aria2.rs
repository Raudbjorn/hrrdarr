//! Aria2 JSON-RPC wire (`POST <endpoint>`, usually `/jsonrpc`), optional RPC secret sent as the
//! leading `token:<secret>` parameter. aria2 has no labels: a domain's downloads live in the
//! subfolder `<default dir>/<label>`. The info hash identifies a torrent across restarts. Pin the
//! full GID and directory for each operation; never act on a directory or GID prefix alone.
use super::{
    AddReply, AddRequest, MAX_FILES, MAX_LISTED_TORRENTS, RawFile, RawState, RawTorrent, Result,
    Wire, WireInfo, valid_hash,
};
use crate::providers::{
    Credentials,
    http::{HttpError, HttpOperation, HttpRequestBody},
    qbittorrent::{AddSource, Control, QbitError, validate_remote_path},
};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

const MIN_VERSION: (u32, u32, u32) = (1, 34, 0);
/// Maximum entries requested in each waiting/stopped page.
const WINDOW: usize = 1000;
/// Most passes over the queue for one lookup; each pass is itself bounded by
/// `MAX_LISTED_TORRENTS`, and the operation deadline still applies.
const MAX_SCANS: usize = 4;
const STATUS_KEYS: [&str; 13] = [
    "gid",
    "status",
    "totalLength",
    "completedLength",
    "uploadLength",
    "downloadSpeed",
    "uploadSpeed",
    "infoHash",
    "dir",
    "bittorrent",
    "followedBy",
    "errorCode",
    "seeder",
];

pub(crate) struct Aria2Wire<'o, 'a> {
    operation: &'o HttpOperation<'a>,
    url: String,
    secret: Option<String>,
    request_id: u64,
    default_dir: String,
    scopes: Vec<(String, Option<String>)>,
    added_gid: Option<String>,
    /// GID and directory from the engine's scoped lookup, not an arbitrary later scan.
    observed: Option<(String, String)>,
}
impl<'o, 'a> Aria2Wire<'o, 'a> {
    pub(crate) fn new(
        operation: &'o HttpOperation<'a>,
        endpoint: &str,
        credentials: Option<&Credentials>,
        scopes: Vec<(String, Option<String>)>,
    ) -> Result<Self> {
        let secret = match credentials {
            None => None,
            Some(Credentials::ApiKey { api_key }) => Some(api_key.clone()),
            Some(_) => return Err(QbitError::InvalidRequest),
        };
        url::Url::parse(endpoint).map_err(|_| QbitError::InvalidRequest)?;
        let scopes = scopes
            .into_iter()
            .map(|(label, dir)| (label, dir.map(|d| normalize(&d))))
            .collect();
        Ok(Self {
            operation,
            url: endpoint.to_owned(),
            secret,
            request_id: 0,
            default_dir: String::new(),
            scopes,
            added_gid: None,
            observed: None,
        })
    }

    async fn call(&mut self, method: &str, params: Vec<Value>) -> Result<Value> {
        self.request_id = self
            .request_id
            .checked_add(1)
            .ok_or(QbitError::InvalidRequest)?;
        let mut all = Vec::with_capacity(params.len() + 1);
        if let Some(secret) = &self.secret {
            all.push(json!(format!("token:{secret}")));
        }
        all.extend(params);
        let body = serde_json::to_vec(
            &json!({"jsonrpc":"2.0","id":self.request_id,"method":method,"params":all}),
        )
        .map_err(|_| QbitError::InvalidRequest)?;
        let response = self
            .operation
            .request(&self.url, &[], &[], HttpRequestBody::Json(body))
            .await?;
        // aria2 answers a bad secret with HTTP 401 and a JSON-RPC error body.
        if response.status == 401 || response.status == 403 {
            return Err(HttpError::Authentication.into());
        }
        if !(200..300).contains(&response.status) && response.status != 400 {
            return Err(if response.status == 404 || response.status >= 500 {
                QbitError::Http(HttpError::Transport)
            } else {
                QbitError::InvalidResponse
            });
        }
        let mut value: Value =
            serde_json::from_slice(&response.body).map_err(|_| QbitError::InvalidResponse)?;
        if value.get("id").and_then(Value::as_u64) != Some(self.request_id) {
            return Err(QbitError::InvalidResponse);
        }
        if let Some(error) = value.get("error").filter(|e| !e.is_null()) {
            // A wrong RPC secret is answered as "Unauthorized" (code 1, HTTP 400).
            if error.get("message").and_then(Value::as_str) == Some("Unauthorized") {
                return Err(HttpError::Authentication.into());
            }
            return Err(QbitError::Rejected);
        }
        value
            .get_mut("result")
            .map(Value::take)
            .ok_or(QbitError::InvalidResponse)
    }

    fn folder(&self, label: &str) -> String {
        format!("{}/{label}", self.default_dir)
    }
    /// One pass over active, waiting and stopped downloads. aria2 offers no snapshot: the three
    /// lists are read by separate requests and the paged ones by offset, so queue churn between
    /// requests can shift an unvisited download behind the next offset or move it between lists.
    async fn scan(&mut self, wanted: Option<&str>) -> Result<Scan> {
        let mut scan = Scan::default();
        let mut seen = 0;
        for method in ["aria2.tellActive", "aria2.tellWaiting", "aria2.tellStopped"] {
            let mut offset = 0;
            loop {
                let params = if method == "aria2.tellActive" {
                    vec![json!(STATUS_KEYS)]
                } else {
                    vec![json!(offset), json!(WINDOW), json!(STATUS_KEYS)]
                };
                let page = self.call(method, params).await?;
                let entries = page.as_array().ok_or(QbitError::InvalidResponse)?;
                // Count even skipped/duplicate rows so pagination is bounded for shared clients.
                seen += entries.len();
                if seen > MAX_LISTED_TORRENTS {
                    return Err(HttpError::ResponseTooLarge.into());
                }
                for entry in entries {
                    scan.note(method, entry);
                    if let Some((gid, torrent)) = torrent(entry, &self.default_dir, &self.scopes)? {
                        if let Some(prior) = scan.gids.get(&torrent.hash) {
                            // Repeated GID: pagination churn. Distinct GIDs: no unique owner.
                            if prior != &gid && wanted.is_none_or(|h| h == torrent.hash) {
                                return Err(QbitError::ScopeConflict);
                            }
                            continue;
                        }
                        scan.gids.insert(torrent.hash.clone(), gid);
                        scan.torrents.push(torrent);
                    }
                }
                if method == "aria2.tellActive" || entries.len() < WINDOW {
                    break;
                }
                offset += entries.len();
            }
        }
        Ok(scan)
    }
    /// Scans until one can be trusted, at most `MAX_SCANS` times. `wanted` is the hash the caller
    /// is looking for, or `None` for a full listing. A scan that lists the wanted hash under a GID
    /// listed once is trusted at once: presence is not undone by churn elsewhere. Every other scan
    /// (a full listing, or the hash not seen) is trusted only when it has no GID listed twice (the
    /// queue moved under the pagination) and the next scan lists exactly the same GIDs in the same
    /// order, because a download hidden by a shift or a list transition shows up in the rescan and
    /// changes the sequence. Anything else is `Unstable`, never an incomplete or empty answer.
    async fn settled(&mut self, wanted: Option<&str>) -> Result<Scan> {
        let mut previous: Option<Vec<String>> = None;
        for _ in 0..MAX_SCANS {
            let scan = self.scan(wanted).await?;
            if wanted.is_some_and(|hash| {
                scan.gids
                    .get(hash)
                    .is_some_and(|gid| !scan.duplicated.contains(gid))
            }) {
                return Ok(scan);
            }
            if scan.churned {
                previous = None;
                continue;
            }
            if previous.as_ref() == Some(&scan.order) {
                return Ok(scan);
            }
            previous = Some(scan.order);
        }
        Err(QbitError::Unstable)
    }
    async fn all(&mut self) -> Result<Vec<RawTorrent>> {
        Ok(self.settled(None).await?.torrents)
    }
    /// The torrent and its GID, or `None` only for a confirmed absence.
    async fn find(&mut self, hash: &str) -> Result<Option<(String, RawTorrent)>> {
        let mut scan = self.settled(Some(hash)).await?;
        let Some(gid) = scan.gids.remove(hash) else {
            return Ok(None);
        };
        Ok(scan
            .torrents
            .into_iter()
            .find(|t| t.hash == hash)
            .map(|t| (gid, t)))
    }
    async fn status(&mut self, gid: &str, hash: &str, dir: &str, files: bool) -> Result<Value> {
        let mut keys = vec!["gid", "infoHash", "dir", "status", "followedBy"];
        if files {
            keys.push("files");
        }
        let row = self
            .call("aria2.tellStatus", vec![json!(gid), json!(keys)])
            .await?;
        if row["gid"] != gid
            || !row["infoHash"]
                .as_str()
                .is_some_and(|h| h.eq_ignore_ascii_case(hash))
            || normalize(row["dir"].as_str().unwrap_or("")) != dir
        {
            return Err(QbitError::ScopeConflict);
        }
        Ok(row)
    }

    async fn checked_status(&mut self, hash: &str, files: bool) -> Result<(String, String, Value)> {
        let (gid, dir) = self.observed.clone().ok_or(QbitError::NotFound)?;
        let row = self.status(&gid, hash, &dir, files).await?;
        if !followers(&row)?.is_empty() {
            return Err(QbitError::ScopeConflict);
        }
        Ok((gid, dir, row))
    }
}

/// What one pass over the three lists saw.
#[derive(Default)]
struct Scan {
    torrents: Vec<RawTorrent>,
    /// info hash -> GID for the torrents kept.
    gids: BTreeMap<String, String>,
    /// `<list>:<gid>` of every raw row in order, including rows that are skipped.
    order: Vec<String>,
    /// A GID was listed twice, so the queue changed while it was being read.
    churned: bool,
    /// The GIDs that were listed more than once.
    duplicated: BTreeSet<String>,
    listed: BTreeSet<String>,
}
impl Scan {
    fn note(&mut self, method: &str, entry: &Value) {
        let gid = entry.get("gid").and_then(Value::as_str).unwrap_or("");
        self.order.push(format!("{method}:{gid}"));
        if !gid.is_empty() && !self.listed.insert(gid.to_owned()) {
            self.duplicated.insert(gid.to_owned());
            self.churned = true;
        }
    }
}

fn number(value: &Value, key: &str) -> Result<u64> {
    match value.get(key) {
        None => Ok(0),
        Some(Value::String(s)) if s.bytes().all(|b| b.is_ascii_digit()) => {
            s.parse().map_err(|_| QbitError::InvalidResponse)
        }
        Some(n) => n.as_u64().ok_or(QbitError::InvalidResponse),
    }
}
fn valid_gid(gid: &str) -> bool {
    gid.len() == 16 && gid != "0000000000000000" && gid.bytes().all(|b| b.is_ascii_hexdigit())
}
fn followers(entry: &Value) -> Result<&[Value]> {
    match entry.get("followedBy") {
        None => Ok(&[]),
        Some(Value::Array(ids)) => Ok(ids),
        _ => Err(QbitError::InvalidResponse),
    }
}
fn normalize(path: &str) -> String {
    path.replace('\\', "/").trim_end_matches('/').to_owned()
}
/// One tellStatus row; downloads that are not BitTorrent, and metadata stubs that were replaced by
/// the real download, are skipped.
fn torrent(
    entry: &Value,
    default_dir: &str,
    scopes: &[(String, Option<String>)],
) -> Result<Option<(String, RawTorrent)>> {
    let text = |key: &str| entry.get(key).and_then(Value::as_str).unwrap_or("");
    let hash = text("infoHash").to_ascii_lowercase();
    if hash.is_empty() {
        return Ok(None);
    }
    if !valid_hash(&hash) {
        return Err(QbitError::InvalidResponse);
    }
    if !followers(entry)?.is_empty() || text("status") == "removed" {
        return Ok(None);
    }
    let gid = text("gid").to_owned();
    if !valid_gid(&gid) {
        return Err(QbitError::InvalidResponse);
    }
    let dir = normalize(text("dir"));
    // Match explicit per-scope directories first; otherwise a direct subfolder of default_dir.
    // A case-variant folder on a case-sensitive host is not the configured folder.
    let label = if let Some((label, _)) = scopes
        .iter()
        .find(|(_, custom)| custom.as_deref() == Some(dir.as_str()))
    {
        label.clone()
    } else {
        match dir.rsplit_once('/') {
            Some((parent, last))
                if parent == default_dir
                    && !last.bytes().any(|b| b.is_ascii_uppercase())
                    && !scopes
                        .iter()
                        .any(|(cat, custom)| cat == last && custom.is_some()) =>
            {
                last.to_owned()
            }
            _ => String::new(),
        }
    };
    let name = entry
        .get("bittorrent")
        .and_then(|b| b.get("info"))
        .and_then(|i| i.get("name"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    if name.len() > 1024 || name.chars().any(char::is_control) {
        return Err(QbitError::InvalidResponse);
    }
    let size = number(entry, "totalLength")?;
    let done = number(entry, "completedLength")?;
    let download = number(entry, "downloadSpeed")?;
    if done > size {
        return Err(QbitError::InvalidResponse);
    }
    let state = match text("status") {
        "error" => RawState::Failed,
        "paused" => RawState::Paused,
        "active" | "waiting" if size == 0 => RawState::Metadata,
        "active" if done == size => RawState::Seeding,
        "active" => RawState::Downloading,
        "waiting" => RawState::Queued,
        "complete" => RawState::Seeding,
        _ => RawState::Unknown,
    };
    Ok(Some((
        gid,
        RawTorrent {
            hash,
            name,
            label,
            save_path: dir,
            size_bytes: size,
            downloaded_bytes: done,
            state,
            download_rate: download,
            upload_rate: number(entry, "uploadSpeed")?,
            eta_seconds: (download > 0 && size > done).then(|| (size - done) / download),
            ratio: if size == 0 {
                0.0
            } else {
                number(entry, "uploadLength")? as f64 / size as f64
            },
            seeding_seconds: None,
        },
    )))
}

impl Wire for Aria2Wire<'_, '_> {
    fn redact(&self, value: String) -> String {
        match &self.secret {
            Some(secret) if !secret.is_empty() => value.replace(secret.as_str(), "[redacted]"),
            _ => value,
        }
    }
    async fn connect(&mut self) -> Result<WireInfo> {
        let version = self.call("aria2.getVersion", vec![]).await?;
        let raw = version
            .get("version")
            .and_then(Value::as_str)
            .ok_or(QbitError::InvalidResponse)?
            .trim();
        if raw.is_empty() || raw.len() > 64 || !raw.bytes().all(|b| b.is_ascii_graphic()) {
            return Err(QbitError::InvalidResponse);
        }
        let mut parts = raw.split('.').map(str::parse::<u32>);
        let (Some(Ok(major)), Some(Ok(minor)), Some(Ok(patch)), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return Err(QbitError::InvalidResponse);
        };
        if (major, minor, patch) < MIN_VERSION {
            return Err(QbitError::UnsupportedVersion);
        }
        if !version["enabledFeatures"]
            .as_array()
            .is_some_and(|v| v.iter().any(|f| f == "BitTorrent"))
        {
            return Err(QbitError::UnsupportedFeature);
        }
        let options = self.call("aria2.getGlobalOption", vec![]).await?;
        self.default_dir = normalize(options.get("dir").and_then(Value::as_str).unwrap_or(""));
        validate_remote_path(&self.default_dir)?;
        if !super::rooted(&self.default_dir) {
            return Err(QbitError::InvalidResponse);
        }
        let effective: Vec<String> = self
            .scopes
            .iter()
            .map(|(label, custom)| {
                custom
                    .clone()
                    .unwrap_or_else(|| format!("{}/{label}", self.default_dir))
            })
            .collect();
        for (i, a) in effective.iter().enumerate() {
            for b in &effective[i + 1..] {
                if crate::providers::transmission::within(a, b)
                    || crate::providers::transmission::within(b, a)
                {
                    return Err(QbitError::ScopeConflict);
                }
            }
        }
        Ok(WireInfo {
            version: raw.to_owned(),
            default_dir: self.default_dir.clone(),
            // A label is a subfolder of the default directory and needs no declaration.
            labels_supported: true,
        })
    }
    fn output_root(
        &self,
        default_dir: String,
        scope: &crate::providers::TorrentLabelScope,
    ) -> String {
        scope
            .directory
            .as_deref()
            .map(normalize)
            .unwrap_or_else(|| format!("{default_dir}/{}", scope.category))
    }
    async fn list(&mut self, _label: Option<&str>) -> Result<Vec<RawTorrent>> {
        self.all().await
    }
    async fn get(&mut self, hash: &str) -> Result<Option<RawTorrent>> {
        let Some((gid, torrent)) = self.find(hash).await? else {
            return Ok(None);
        };
        if let Some(added) = self.added_gid.take()
            && added != gid
        {
            // A magnet's metadata GID can be replaced by the real torrent GID.
            let stub = self.status(&added, hash, &torrent.save_path, false).await?;
            if !matches!(followers(&stub)?, [child] if child.as_str() == Some(gid.as_str())) {
                return Err(QbitError::ScopeConflict);
            }
        }
        if self
            .observed
            .as_ref()
            .is_some_and(|(id, dir)| id != &gid || dir != &torrent.save_path)
        {
            return Err(QbitError::ScopeConflict);
        }
        self.observed = Some((gid, torrent.save_path.clone()));
        Ok(Some(torrent))
    }
    async fn files(&mut self, hash: &str) -> Result<Vec<RawFile>> {
        let (_, dir, status) = self.checked_status(hash, true).await?;
        let prefix = format!("{dir}/");
        let files = status
            .get("files")
            .and_then(Value::as_array)
            .ok_or(QbitError::InvalidResponse)?;
        if files.len() > MAX_FILES {
            return Err(QbitError::InvalidResponse);
        }
        files
            .iter()
            .map(|f| {
                let path = normalize(f.get("path").and_then(Value::as_str).unwrap_or(""));
                // aria2 reports absolute paths; the engine wants them relative to the directory.
                let relative = path
                    .strip_prefix(&prefix)
                    .ok_or(QbitError::InvalidResponse)?
                    .to_owned();
                Ok(RawFile {
                    path: relative,
                    size_bytes: number(f, "length")?,
                    downloaded_bytes: number(f, "completedLength")?,
                    wanted: match f["selected"].as_str() {
                        Some("true") => true,
                        Some("false") => false,
                        _ => return Err(QbitError::InvalidResponse),
                    },
                })
            })
            .collect()
    }
    async fn ensure_label(&mut self, _label: &str) -> Result<()> {
        Ok(())
    }
    async fn add(&mut self, request: &AddRequest<'_>) -> Result<AddReply> {
        if request.label.is_empty()
            || !request.label.bytes().all(|b| {
                b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-')
            })
            || self.default_dir.is_empty()
        {
            return Err(QbitError::InvalidRequest);
        }
        let dir = request
            .scope
            .directory
            .as_deref()
            .map(normalize)
            .unwrap_or_else(|| self.folder(request.label));
        let mut options = json!({"dir": dir});
        if request.paused {
            options["pause"] = json!("true");
        }
        if let Some(ratio) = request.ratio_limit {
            options["seed-ratio"] = json!(format!("{ratio}"));
        }
        if let Some(minutes) = request.seeding_minutes {
            options["seed-time"] = json!(minutes.to_string());
        }
        let (method, mut params) = match request.source {
            AddSource::Magnet(uri) => ("aria2.addUri", vec![json!([uri]), options]),
            AddSource::Torrent { bytes, .. } => (
                "aria2.addTorrent",
                vec![
                    json!(crate::providers::transmission::base64(bytes)),
                    json!([]),
                    options,
                ],
            ),
            AddSource::Url(_) => return Err(QbitError::InvalidRequest),
        };
        if request.first {
            params.push(json!(0));
        }
        let result = self.call(method, params).await?;
        let gid = result
            .as_str()
            .filter(|gid| valid_gid(gid))
            .ok_or(QbitError::InvalidResponse)?;
        self.added_gid = Some(gid.to_owned());
        Ok(AddReply::Added)
    }
    async fn control(&mut self, hash: &str, action: &Control) -> Result<()> {
        let (gid, _, row) = self.checked_status(hash, false).await?;
        let status = row["status"].as_str().ok_or(QbitError::InvalidResponse)?;
        let confirmed = match action {
            Control::Pause | Control::Resume => {
                let method = if matches!(action, Control::Pause) {
                    "aria2.pause"
                } else {
                    "aria2.unpause"
                };
                self.call(method, vec![json!(gid)]).await? == gid
            }
            Control::Remove {
                delete_files: false,
            } => {
                if !matches!(status, "complete" | "error" | "removed") {
                    if self.call("aria2.remove", vec![json!(gid)]).await? != gid {
                        return Err(QbitError::MutationUnknown);
                    }
                    let (_, _, stopped) = self.checked_status(hash, false).await?;
                    if stopped["status"] != "removed" {
                        return Err(QbitError::MutationUnknown);
                    }
                }
                self.call("aria2.removeDownloadResult", vec![json!(gid)])
                    .await?
                    == "OK"
            }
            Control::Priority { first } if matches!(status, "waiting" | "paused") => {
                let mode = if *first { "POS_SET" } else { "POS_END" };
                self.call(
                    "aria2.changePosition",
                    vec![json!(gid), json!(0), json!(mode)],
                )
                .await?
                .as_u64()
                .is_some_and(|index| !*first || index == 0)
            }
            _ => return Err(QbitError::UnsupportedFeature),
        };
        confirmed.then_some(()).ok_or(QbitError::MutationUnknown)
    }
}
