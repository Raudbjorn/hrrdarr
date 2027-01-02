//! Flood REST wire (`<endpoint>/api/...`). Flood fronts rTorrent, qBittorrent, Transmission or
//! Deluge; torrents are identified by info hash and a domain is a Flood tag. Authentication is the
//! `jwt` cookie issued by `/api/auth/authenticate` (Flood can also run with authentication
//! disabled, in which case no credentials are configured).
use super::{
    AddReply, AddRequest, MAX_FILES, MAX_LISTED_TORRENTS, RawFile, RawState, RawTorrent, Result,
    Wire, WireInfo, valid_hash,
};
use crate::providers::{
    Credentials,
    http::{HttpError, HttpOperation, HttpRequestBody},
    qbittorrent::{AddSource, Control, QbitError},
};
use serde_json::{Value, json};
use std::time::Duration;

const MAX_COOKIE_BYTES: usize = 2048;
const MAX_TAGS: usize = 64;
const VISIBLE_ATTEMPTS: u32 = 15;
const VISIBLE_INTERVAL: Duration = Duration::from_millis(200);

pub(crate) struct FloodScopeLabels {
    pub active: String,
    pub extra: Vec<String>,
    pub imported: Option<String>,
    pub extra_imported: Vec<String>,
}

pub(crate) struct FloodWire<'o, 'a> {
    operation: &'o HttpOperation<'a>,
    base: String,
    login: Option<(String, String)>,
    secrets: Vec<String>,
    cookie: Option<String>,
    /// Post-import tags supplement, rather than replace, the owning domain tags.
    labels: Vec<FloodScopeLabels>,
}
impl<'o, 'a> FloodWire<'o, 'a> {
    pub(crate) fn new(
        operation: &'o HttpOperation<'a>,
        endpoint: &str,
        credentials: Option<&Credentials>,
        labels: Vec<FloodScopeLabels>,
    ) -> Result<Self> {
        let login = match credentials {
            None => None,
            Some(Credentials::UsernamePassword { username, password }) => {
                Some((username.clone(), password.clone()))
            }
            Some(_) => return Err(QbitError::InvalidRequest),
        };
        url::Url::parse(endpoint).map_err(|_| QbitError::InvalidRequest)?;
        Ok(Self {
            operation,
            base: endpoint.trim_end_matches('/').to_owned(),
            secrets: login
                .iter()
                .flat_map(|(u, p)| [u.clone(), p.clone()])
                .filter(|s| !s.is_empty())
                .collect(),
            login,
            cookie: None,
            labels,
        })
    }

    fn is_reserved_tag(&self, candidate: &str) -> bool {
        self.labels.iter().any(|scope| {
            scope.active.eq_ignore_ascii_case(candidate)
                || scope
                    .imported
                    .as_deref()
                    .is_some_and(|tag| tag.eq_ignore_ascii_case(candidate))
                || scope
                    .extra
                    .iter()
                    .any(|tag| tag.eq_ignore_ascii_case(candidate))
                || scope
                    .extra_imported
                    .iter()
                    .any(|tag| tag.eq_ignore_ascii_case(candidate))
        })
    }
    fn headers(&self) -> Vec<(String, String)> {
        self.cookie
            .iter()
            .map(|c| ("Cookie".to_owned(), c.clone()))
            .collect()
    }
    fn check(status: u16) -> Result<()> {
        if (200..300).contains(&status) {
            return Ok(());
        }
        Err(if status == 404 || status >= 500 {
            QbitError::Http(HttpError::Transport)
        } else {
            QbitError::InvalidResponse
        })
    }
    async fn authenticate(&mut self) -> Result<()> {
        let Some((username, password)) = self.login.clone() else {
            return Ok(());
        };
        let body = serde_json::to_vec(&json!({"username":username,"password":password}))
            .map_err(|_| QbitError::InvalidRequest)?;
        let response = self
            .operation
            .request(
                &format!("{}/api/auth/authenticate", self.base),
                &[],
                &[],
                HttpRequestBody::Json(body),
            )
            .await?;
        if matches!(response.status, 400 | 401 | 403) {
            return Err(HttpError::Authentication.into());
        }
        Self::check(response.status)?;
        self.cookie = response
            .set_cookies
            .iter()
            .filter_map(|c| c.split(';').next())
            .map(str::trim)
            .find(|c| c.starts_with("jwt="))
            .filter(|c| {
                c.len() <= MAX_COOKIE_BYTES && c.bytes().all(|b| b.is_ascii_graphic() && b != b',')
            })
            .map(str::to_owned);
        // With authentication enabled the reply must carry the session cookie.
        if self.cookie.is_none() {
            return Err(HttpError::Authentication.into());
        }
        Ok(())
    }
    async fn get_json(&mut self, path: &str) -> Result<Value> {
        let response = self
            .operation
            .request(
                &format!("{}{path}", self.base),
                &[],
                &self.headers(),
                HttpRequestBody::Empty,
            )
            .await?;
        if matches!(response.status, 401 | 403) {
            return Err(HttpError::Authentication.into());
        }
        Self::check(response.status)?;
        serde_json::from_slice(&response.body).map_err(|_| QbitError::InvalidResponse)
    }
    async fn post(&mut self, path: &str, body: Value) -> Result<()> {
        let bytes = serde_json::to_vec(&body).map_err(|_| QbitError::InvalidRequest)?;
        self.send(path, HttpRequestBody::Json(bytes)).await
    }
    async fn send(&mut self, path: &str, body: HttpRequestBody) -> Result<()> {
        let response = self
            .operation
            .request(&format!("{}{path}", self.base), &[], &self.headers(), body)
            .await?;
        if matches!(response.status, 401 | 403) {
            return Err(HttpError::Authentication.into());
        }
        Self::check(response.status)
    }
    async fn rows(&mut self) -> Result<serde_json::Map<String, Value>> {
        let mut value = self.get_json("/api/torrents").await?;
        let rows = value
            .get_mut("torrents")
            .and_then(Value::as_object_mut)
            .ok_or(QbitError::InvalidResponse)?;
        if rows.len() > MAX_LISTED_TORRENTS {
            return Err(HttpError::ResponseTooLarge.into());
        }
        for (key, row) in rows.iter() {
            if !row["hash"]
                .as_str()
                .is_some_and(|h| h.eq_ignore_ascii_case(key))
            {
                return Err(QbitError::InvalidResponse);
            }
        }
        Ok(std::mem::take(rows))
    }
    async fn all(&mut self) -> Result<Vec<RawTorrent>> {
        self.rows()
            .await?
            .values()
            .map(|t| torrent(t, &self.labels))
            .collect()
    }
    async fn one(&mut self, hash: &str) -> Result<Option<Value>> {
        let mut rows = self
            .rows()
            .await?
            .into_iter()
            .filter(|(key, _)| key.eq_ignore_ascii_case(hash));
        let row = rows.next();
        if rows.next().is_some() {
            return Err(QbitError::InvalidResponse);
        }
        Ok(row.map(|(_, row)| row))
    }
}

fn owner_tag<'a>(row: &'a Value, labels: &[FloodScopeLabels]) -> Result<&'a str> {
    let tags = row["tags"].as_array().ok_or(QbitError::InvalidResponse)?;
    if tags.len() > MAX_TAGS
        || tags.iter().any(|t| {
            t.as_str()
                .is_none_or(|s| s.len() > 256 || s.chars().any(char::is_control))
        })
    {
        return Err(QbitError::InvalidResponse);
    }
    let find = |name: &str| {
        tags.iter()
            .filter_map(Value::as_str)
            .find(|t| t.eq_ignore_ascii_case(name))
    };
    let mut owner = None;
    for scope in labels {
        let active = find(&scope.active);
        let all_extra = scope.extra.iter().all(|tag| find(tag).is_some());
        let imported = scope.imported.as_deref().and_then(find);
        let all_imported_extra = scope.extra_imported.iter().all(|tag| find(tag).is_some());
        if active.is_none() && imported.is_none() {
            continue;
        }
        // Mixed domains, missing required scope tags, or detached completion markers
        // cannot authorize either scope.
        if owner.is_some() || active.is_none() || !all_extra {
            return Ok("");
        }
        let marked_imported = imported.filter(|_| all_imported_extra);
        owner = marked_imported.or(active);
    }
    Ok(owner.unwrap_or(""))
}

fn torrent(row: &Value, labels: &[FloodScopeLabels]) -> Result<RawTorrent> {
    let text = |key: &str, limit: usize| -> Result<String> {
        let s = row
            .get(key)
            .and_then(Value::as_str)
            .ok_or(QbitError::InvalidResponse)?;
        if s.len() > limit || s.chars().any(char::is_control) {
            return Err(QbitError::InvalidResponse);
        }
        Ok(s.to_owned())
    };
    let int = |key: &str| row.get(key).and_then(Value::as_i64).unwrap_or(0).max(0) as u64;
    let hash = text("hash", 64)?.to_ascii_lowercase();
    if !valid_hash(&hash) {
        return Err(QbitError::InvalidResponse);
    }
    let name = text("name", 1024)?;
    let size = int("sizeBytes");
    let status: Vec<&str> = row
        .get("status")
        .and_then(Value::as_array)
        .map(|s| s.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let has = |s: &str| status.contains(&s);
    // A torrent with skipped files can finish with `bytesDone` below `sizeBytes`; when Flood
    // itself reports it complete, its own indication decides rather than the raw byte counts
    // (per-file progress and wanted flags still come from the contents listing).
    let completed = has("complete") || has("seeding");
    let done = if completed {
        size
    } else {
        int("bytesDone").min(size)
    };
    let label = owner_tag(row, labels)?.to_owned();
    let state = if has("checking") {
        RawState::Checking
    } else if has("error") {
        RawState::Error
    } else if size == 0 {
        RawState::Metadata
    } else if has("stopped") && (completed || done < size) {
        RawState::Paused
    } else if completed {
        RawState::Seeding
    } else if has("downloading") {
        RawState::Downloading
    } else if done == size {
        RawState::Unknown
    } else {
        RawState::Stalled
    };
    // Flood resolves a content path by joining it onto the torrent's `directory`
    // (`path.join(torrent.directory, content.path)`), wherever the torrent was moved to. The pair
    // is therefore kept exactly as reported: neither side is rewritten to guess a folder layout.
    let save_path = text("directory", 4096)?.replace('\\', "/");
    let eta = row.get("eta").and_then(Value::as_i64).unwrap_or(-1);
    Ok(RawTorrent {
        hash,
        name,
        label,
        save_path,
        size_bytes: size,
        downloaded_bytes: done,
        state,
        download_rate: int("downRate"),
        upload_rate: int("upRate"),
        eta_seconds: (eta > 0).then_some(eta as u64),
        ratio: row
            .get("ratio")
            .and_then(Value::as_f64)
            .unwrap_or(0.0)
            .max(0.0),
        // Flood 4.5+ exposes wall time since completion, not an active upload counter.
        seeding_seconds: row["dateFinished"]
            .as_i64()
            .filter(|t| {
                completed && matches!(state, RawState::Seeding | RawState::Paused) && *t > 0
            })
            .and_then(|t| u64::try_from(chrono::Utc::now().timestamp() - t).ok()),
    })
}

impl Wire for FloodWire<'_, '_> {
    fn nested_directory(&self) -> bool {
        true
    }
    fn redact(&self, mut value: String) -> String {
        for secret in &self.secrets {
            value = value.replace(secret.as_str(), "[redacted]");
        }
        if let Some(cookie) = &self.cookie
            && let Some((_, token)) = cookie.split_once('=')
        {
            value = value.replace(token, "[redacted]");
        }
        value
    }
    async fn connect(&mut self) -> Result<WireInfo> {
        self.authenticate().await?;
        let connection = self.get_json("/api/client/connection-test").await?;
        if connection.get("isConnected").and_then(Value::as_bool) != Some(true) {
            // Flood is up but cannot reach its torrent client.
            return Err(QbitError::Http(HttpError::Transport));
        }
        let settings = self.get_json("/api/client/settings").await?;
        let default_dir = settings
            .get("directoryDefault")
            .and_then(Value::as_str)
            .filter(|d| d.len() <= 4096 && !d.chars().any(char::is_control))
            .unwrap_or("")
            .replace('\\', "/");
        // The listing proves the account may read torrents.
        self.all().await?;
        Ok(WireInfo {
            // Flood publishes no version; it is identified by its REST surface.
            version: "Flood REST API".to_owned(),
            default_dir,
            // Tags need no declaration.
            labels_supported: true,
        })
    }
    async fn list(&mut self, _label: Option<&str>) -> Result<Vec<RawTorrent>> {
        self.all().await
    }
    async fn get(&mut self, hash: &str) -> Result<Option<RawTorrent>> {
        self.one(hash)
            .await?
            .as_ref()
            .map(|row| torrent(row, &self.labels))
            .transpose()
    }
    async fn files(&mut self, hash: &str) -> Result<Vec<RawFile>> {
        // The torrent must still exist; its `directory` is the base of every content path.
        self.get(hash).await?.ok_or(QbitError::NotFound)?;
        let value = self
            .get_json(&format!(
                "/api/torrents/{}/contents",
                hash.to_ascii_uppercase()
            ))
            .await?;
        let files = value.as_array().ok_or(QbitError::InvalidResponse)?;
        if files.len() > MAX_FILES {
            return Err(QbitError::InvalidResponse);
        }
        files
            .iter()
            .map(|f| {
                let name = f
                    .get("path")
                    .and_then(Value::as_str)
                    .ok_or(QbitError::InvalidResponse)?
                    .replace('\\', "/");
                let size = f
                    .get("sizeBytes")
                    .and_then(Value::as_i64)
                    .ok_or(QbitError::InvalidResponse)?
                    .max(0) as u64;
                let percent = f
                    .get("percentComplete")
                    .and_then(Value::as_f64)
                    .unwrap_or(0.0)
                    .clamp(0.0, 100.0);
                // Flood's priority 0 means "do not download".
                let priority = f.get("priority").and_then(Value::as_i64).unwrap_or(1);
                Ok(RawFile {
                    path: name,
                    size_bytes: size,
                    downloaded_bytes: (size as f64 * percent / 100.0) as u64,
                    wanted: priority > 0,
                })
            })
            .collect()
    }
    async fn ensure_label(&mut self, _label: &str) -> Result<()> {
        Ok(())
    }
    async fn add(&mut self, request: &AddRequest<'_>) -> Result<AddReply> {
        if request.first {
            return Err(QbitError::UnsupportedFeature);
        }
        let start = !request.paused;
        let mut tags = Vec::new();
        for tag in std::iter::once(request.label)
            .chain(request.scope.extra_tags.iter().map(String::as_str))
            .chain(
                request
                    .tags
                    .iter()
                    .map(String::as_str)
                    .filter(|tag| !self.is_reserved_tag(tag)),
            )
        {
            if !tags
                .iter()
                .any(|existing: &String| existing.eq_ignore_ascii_case(tag))
            {
                if tags.len() == MAX_TAGS {
                    return Err(QbitError::InvalidRequest);
                }
                tags.push(tag.to_owned());
            }
        }
        let (path, mut body) = match request.source {
            AddSource::Magnet(uri) => (
                "/api/torrents/add-urls",
                json!({"urls": [uri], "tags": tags, "start": start}),
            ),
            AddSource::Torrent { bytes, .. } => (
                "/api/torrents/add-files",
                json!({
                    "files": [crate::providers::transmission::base64(bytes)],
                    "tags": tags,
                    "start": start,
                }),
            ),
            AddSource::Url(_) => return Err(QbitError::InvalidRequest),
        };
        if let Some(dir) = &request.scope.directory {
            body["destination"] = json!(dir);
        }
        if let Some(ratio) = request.ratio_limit {
            body["seedRatioLimit"] = json!(ratio);
        }
        if let Some(minutes) = request.seeding_minutes {
            body["seedTimeLimit"] = json!(minutes);
        }
        self.post(path, body).await?;
        // Flood hands the torrent to its client asynchronously; wait until it is listed so the
        // engine can verify the tag and paused state.
        for _ in 0..VISIBLE_ATTEMPTS {
            if self.get(request.hash).await?.is_some() {
                break;
            }
            tokio::time::sleep(VISIBLE_INTERVAL).await;
        }
        Ok(AddReply::Added)
    }
    async fn mark_imported(&mut self, hash: &str, scope: &super::TorrentLabelScope) -> Result<()> {
        let imported = scope
            .imported_category
            .as_deref()
            .ok_or(QbitError::UnsupportedFeature)?;
        // PATCH replaces all tags. Re-read the exact hash and preserve every unrelated tag.
        let mut row = self.one(hash).await?.ok_or(QbitError::NotFound)?;
        let current = torrent(&row, &self.labels)?;
        if !current.label.eq_ignore_ascii_case(&scope.category)
            || !matches!(current.state, RawState::Seeding | RawState::Paused)
            || current.size_bytes == 0
            || current.downloaded_bytes != current.size_bytes
        {
            return Err(QbitError::ScopeConflict);
        }
        let tags = row["tags"]
            .as_array_mut()
            .ok_or(QbitError::InvalidResponse)?;
        for extra in
            std::iter::once(imported).chain(scope.extra_imported_tags.iter().map(String::as_str))
        {
            if tags
                .iter()
                .filter_map(Value::as_str)
                .any(|existing| existing.eq_ignore_ascii_case(extra))
            {
                continue;
            }
            if tags.len() == MAX_TAGS {
                return Err(QbitError::UnsupportedFeature);
            }
            tags.push(Value::String(extra.to_owned()));
        }
        let mut body = json!({"hashes":[hash.to_ascii_uppercase()]});
        body["tags"] = row["tags"].take();
        let bytes = serde_json::to_vec(&body).map_err(|_| QbitError::InvalidRequest)?;
        self.send("/api/torrents/tags", HttpRequestBody::JsonPatch(bytes))
            .await
    }
    async fn control(&mut self, hash: &str, action: &Control) -> Result<()> {
        let hashes = json!({"hashes":[hash.to_ascii_uppercase()]});
        match action {
            Control::Pause => self.post("/api/torrents/stop", hashes).await,
            Control::Resume => self.post("/api/torrents/start", hashes).await,
            Control::Remove { delete_files } => {
                self.post(
                    "/api/torrents/delete",
                    json!({"hashes":[hash.to_ascii_uppercase()],"deleteData":delete_files}),
                )
                .await
            }
            // Start/stop and file priorities cannot express a queue position.
            _ => Err(QbitError::UnsupportedFeature),
        }
    }
}
