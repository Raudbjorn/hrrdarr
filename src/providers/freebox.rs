//! Freebox OS API. Each operation obtains its own app session. Queue ownership
//! requires both a torrent hash and the exact configured directory.
use super::{
    Credentials, TorrentLabelScope,
    http::{HttpError, HttpOperation, HttpRequestBody as Body},
    label_client::{
        AddReply, AddRequest, MAX_FILES, MAX_LISTED_TORRENTS, RawFile, RawState, RawTorrent, Wire,
        WireInfo, valid_hash,
    },
    qbittorrent::{AddSource, Control, QbitError},
    rqbit::valid_root,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use ring::hmac;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

type Result<T> = std::result::Result<T, QbitError>;
const BAD: QbitError = QbitError::InvalidResponse;

pub(super) fn valid_endpoint(endpoint: &str) -> bool {
    url::Url::parse(endpoint).is_ok_and(|url| {
        url.scheme() == "https"
            || (url.scheme() == "http" && matches!(url.host_str(), Some("127.0.0.1" | "[::1]")))
    })
}
pub(super) fn valid_category(label: &str) -> bool {
    let name = label.strip_prefix('.').unwrap_or(label);
    !name.is_empty()
        && name.len() <= 64
        && name.bytes().all(|b| b.is_ascii_lowercase() || b == b'-')
}
fn text<'a>(row: &'a Value, field: &str) -> Result<&'a str> {
    row[field]
        .as_str()
        .filter(|s| !s.is_empty() && s.len() <= 4096 && !s.chars().any(char::is_control))
        .ok_or(BAD)
}
fn decode(value: &str) -> Result<String> {
    String::from_utf8(STANDARD.decode(value).map_err(|_| BAD)?).map_err(|_| BAD)
}
fn number(value: &Value) -> Option<u64> {
    value.as_u64().or_else(|| value.as_str()?.parse().ok())
}
fn id(row: &Value) -> Result<u64> {
    number(&row["id"]).filter(|n| *n > 0).ok_or(BAD)
}
pub(super) fn stop_ratio(ratio: Option<f64>) -> Result<Option<u32>> {
    if ratio.is_some_and(|r| !(0.0..=1_000_000.0).contains(&r)) {
        return Err(QbitError::InvalidRequest);
    }
    Ok(ratio.map(|r| (r * 100.0).round() as u32))
}
fn progress(row: &Value) -> Result<(u64, u64)> {
    let size = row["size"].as_u64().ok_or(BAD)?;
    // Freebox reports hundredths of a percent. Never round incomplete data up.
    let done = if let Some(pct) = row["rx_pct"].as_u64() {
        if pct > 10000 {
            return Err(BAD);
        }
        ((size as u128 * pct as u128) / 10000) as u64
    } else {
        row["rx_bytes"]
            .as_u64()
            .or_else(|| row["rx"].as_u64())
            .filter(|n| *n <= size)
            .ok_or(BAD)?
    };
    Ok((size, done))
}

#[derive(Clone, Copy)]
struct Task {
    id: u64,
    first: bool,
    stop_ratio: Option<u64>,
}

pub(crate) struct FreeboxWire<'o, 'a> {
    op: &'o HttpOperation<'a>,
    base: String,
    app: String,
    token: String,
    session: String,
    directory: Option<String>,
    root: String,
    tasks: BTreeMap<String, Task>,
    // The engine reads the hash back after add and control. Tie that read to
    // the precise Freebox task and any requested front-of-queue placement.
    readback: Option<(u64, bool)>,
}
impl<'o, 'a> FreeboxWire<'o, 'a> {
    pub(crate) fn new(
        op: &'o HttpOperation<'a>,
        endpoint: &str,
        directory: Option<&str>,
        credentials: Option<&Credentials>,
    ) -> Result<Self> {
        let Some(Credentials::UsernamePassword { username, password }) = credentials else {
            return Err(HttpError::Authentication.into());
        };
        if !valid_endpoint(endpoint) || directory.is_some_and(|d| !valid_root(d)) {
            return Err(QbitError::InvalidRequest);
        }
        if [username, password]
            .iter()
            .any(|v| v.is_empty() || v.len() > 4096 || v.chars().any(char::is_control))
        {
            return Err(HttpError::Authentication.into());
        }
        Ok(Self {
            op,
            base: endpoint.trim_end_matches('/').to_owned(),
            app: username.clone(),
            token: password.clone(),
            session: String::new(),
            directory: directory.map(str::to_owned),
            root: String::new(),
            tasks: BTreeMap::new(),
            readback: None,
        })
    }
    async fn request(&self, path: &str, body: Body) -> Result<Value> {
        let mut headers = vec![];
        if !self.session.is_empty() {
            headers.push(("X-Fbx-App-Auth".into(), self.session.clone()))
        }
        let response = self
            .op
            .request(&format!("{}/{path}", self.base), &[], &headers, body)
            .await?;
        match response.status {
            200..=299 => (),
            401 | 403 => return Err(HttpError::Authentication.into()),
            500..=599 => return Err(HttpError::Transport.into()),
            _ => return Err(QbitError::Rejected),
        }
        let mut envelope: Value = serde_json::from_slice(&response.body).map_err(|_| BAD)?;
        match envelope["success"].as_bool() {
            Some(true) => Ok(envelope["result"].take()),
            Some(false) => Err(match envelope["error_code"].as_str() {
                Some(
                    "auth_required"
                    | "invalid_token"
                    | "pending_token"
                    | "insufficient_rights"
                    | "denied"
                    | "denied_from_external_ip"
                    | "apps_denied"
                    | "new_apps_denied",
                ) => HttpError::Authentication.into(),
                Some("ratelimited") => HttpError::RateLimited {
                    retry_after_seconds: None,
                }
                .into(),
                Some("invalid_api_version") => QbitError::UnsupportedVersion,
                Some("invalid_priority" | "not_implemented" | "invalid_operation") => {
                    QbitError::UnsupportedFeature
                }
                _ => QbitError::Rejected,
            }),
            _ => Err(BAD),
        }
    }
    fn destination(&self, label: &str) -> Result<String> {
        if !valid_category(label) {
            return Err(QbitError::InvalidRequest);
        }
        let path = match &self.directory {
            Some(path) if label == "freebox" => path.clone(),
            Some(_) => return Err(QbitError::ScopeConflict),
            None => format!("{}/{label}", self.root),
        };
        if !valid_root(&path) || self.redact(path.clone()) != path {
            return Err(BAD);
        }
        Ok(path)
    }
    fn torrent(&self, row: &Value) -> Result<RawTorrent> {
        let hash = text(row, "info_hash")?.to_ascii_lowercase();
        if !valid_hash(&hash) {
            return Err(BAD);
        }
        let dir = decode(text(row, "download_dir")?)?;
        let path = dir.trim_end_matches('/');
        if !valid_root(path) || self.redact(path.to_owned()) != path {
            return Err(BAD);
        }
        let label = if self.directory.is_some() {
            if path == self.root { "freebox" } else { "" }
        } else {
            path.strip_prefix(&self.root)
                .and_then(|p| p.strip_prefix('/'))
                .filter(|s| valid_category(s))
                .unwrap_or("")
        };
        let (size_bytes, downloaded_bytes) = progress(row)?;
        let state = match text(row, "status")? {
            "queued" | "starting" | "retry" => RawState::Queued,
            "checking" | "repairing" | "extracting" => RawState::Checking,
            "downloading" => RawState::Downloading,
            "stopped" | "stopping" => RawState::Paused,
            "done" | "seeding" => RawState::Seeding,
            "error" => RawState::Error,
            _ => RawState::Unknown,
        };
        Ok(RawTorrent {
            hash,
            name: text(row, "name")?.into(),
            label: label.into(),
            save_path: path.into(),
            size_bytes,
            downloaded_bytes,
            state,
            download_rate: row["rx_rate"].as_u64().unwrap_or_default(),
            upload_rate: row["tx_rate"].as_u64().unwrap_or_default(),
            eta_seconds: row["eta"].as_u64(),
            ratio: row["tx_bytes"].as_u64().unwrap_or_default() as f64
                / downloaded_bytes.max(1) as f64,
            seeding_seconds: None,
        })
    }
    fn task(&self, hash: &str) -> Result<Task> {
        self.tasks.get(hash).copied().ok_or(QbitError::NotFound)
    }
    async fn configure(
        &mut self,
        observed: &RawTorrent,
        directory: &str,
        paused: bool,
        first: bool,
        ratio: Option<u32>,
    ) -> Result<()> {
        if observed.save_path != directory {
            return Err(QbitError::ScopeConflict);
        }
        let task = self.task(&observed.hash)?;
        let mut patch = serde_json::Map::new();
        if paused && observed.state != RawState::Paused {
            patch.insert("status".into(), json!("stopped"));
        }
        if first && !task.first {
            patch.insert("queue_pos".into(), json!(1));
        }
        if let Some(percent) = ratio
            && task.stop_ratio != Some(u64::from(percent))
        {
            patch.insert("stop_ratio".into(), json!(percent));
        }
        if patch.is_empty() {
            return Ok(());
        }
        self.request(
            &format!("downloads/{}", task.id),
            Body::JsonPut(Value::Object(patch).to_string().into_bytes()),
        )
        .await?;
        self.readback = Some((task.id, first));
        let after = self
            .get(&observed.hash)
            .await?
            .ok_or(QbitError::MutationUnknown)?;
        if after.save_path != directory
            || paused && after.state != RawState::Paused
            || ratio.is_some() && self.task(&after.hash)?.stop_ratio != ratio.map(u64::from)
        {
            return Err(QbitError::MutationUnknown);
        }
        Ok(())
    }
}
impl Wire for FreeboxWire<'_, '_> {
    fn redact(&self, mut value: String) -> String {
        for secret in [&self.token, &self.session, &self.app] {
            if !secret.is_empty() {
                value = value.replace(secret, "[redacted]");
            }
        }
        value
    }
    async fn connect(&mut self) -> Result<WireInfo> {
        if self.session.is_empty() {
            let login = self.request("login", Body::Empty).await?;
            let challenge = text(&login, "challenge")?;
            let key = hmac::Key::new(hmac::HMAC_SHA1_FOR_LEGACY_USE_ONLY, self.token.as_bytes());
            let proof = hmac::sign(&key, challenge.as_bytes());
            let password: String = proof
                .as_ref()
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect();
            let response = self
                .request(
                    "login/session",
                    Body::Json(
                        json!({"app_id":self.app,"password":password})
                            .to_string()
                            .into_bytes(),
                    ),
                )
                .await?;
            // Freebox need not echo the app ID. If it does, it must match the
            // credential used for the challenge, not another authorized app.
            let app_matches = |v: &Value| {
                v.get("app_id")
                    .is_none_or(|id| id.as_str() == Some(self.app.as_str()))
            };
            if response["permissions"]["downloader"] != true
                || !app_matches(&response)
                || response.get("logged_in").is_some_and(|v| v != true)
            {
                return Err(HttpError::Authentication.into());
            }
            let token = text(&response, "session_token").map_err(|_| HttpError::Authentication)?;
            if !token.bytes().all(|b| b.is_ascii_graphic()) {
                return Err(HttpError::Authentication.into());
            }
            self.session = token.into();
            let login = self.request("login", Body::Empty).await;
            if !login.as_ref().is_ok_and(|v| {
                v["logged_in"] == true
                    && app_matches(v)
                    && v.get("permissions")
                        .and_then(|p| p.get("downloader"))
                        .is_none_or(|allowed| allowed == true)
            }) {
                // Never log out a token whose ownership was not verified.
                self.session.clear();
                return Err(login.err().unwrap_or(HttpError::Authentication.into()));
            }
            self.root = if let Some(directory) = &self.directory {
                directory.clone()
            } else {
                let config = self.request("downloads/config/", Body::Empty).await?;
                decode(text(&config, "download_dir")?)?
                    .trim_end_matches('/')
                    .to_owned()
            };
            if !valid_root(&self.root) || self.redact(self.root.clone()) != self.root {
                return Err(BAD);
            }
        }
        Ok(WireInfo {
            version: "Freebox OS".into(),
            default_dir: self.root.clone(),
            labels_supported: true,
        })
    }
    fn output_root(&self, mut root: String, scope: &TorrentLabelScope) -> String {
        if self.directory.is_none() {
            root.push('/');
            root.push_str(&scope.category);
        }
        root
    }
    async fn finish(&mut self) {
        if !self.session.is_empty() {
            // Logout is best effort. Its failure cannot reverse a completed submission.
            if self
                .request("login/logout/", Body::Json(b"{}".to_vec()))
                .await
                .is_err()
            {
                eprintln!("event=freebox_logout_unconfirmed");
            }
            self.session.clear();
        }
    }
    async fn list(&mut self, label: Option<&str>) -> Result<Vec<RawTorrent>> {
        if let Some(label) = label {
            self.destination(label)?;
        }
        let result = self.request("downloads/", Body::Empty).await?;
        let rows = result
            .as_array()
            .filter(|rows| rows.len() <= MAX_LISTED_TORRENTS)
            .ok_or(BAD)?;
        let mut tasks = Vec::new();
        let mut ids = BTreeSet::new();
        self.tasks.clear();
        for row in rows {
            let task = id(row)?;
            if !ids.insert(task) {
                return Err(BAD);
            }
            if text(row, "type")? != "bt" {
                continue;
            }
            let torrent = self.torrent(row)?;
            let task = Task {
                id: task,
                first: number(&row["queue_pos"]) == Some(1),
                stop_ratio: number(&row["stop_ratio"]),
            };
            if self.tasks.insert(torrent.hash.clone(), task).is_some() {
                return Err(BAD);
            }
            tasks.push(torrent);
        }
        Ok(tasks)
    }
    async fn get(&mut self, hash: &str) -> Result<Option<RawTorrent>> {
        let items = self.list(None).await?;
        if let Some((id, first)) = self.readback.take()
            && !self
                .tasks
                .get(hash)
                .is_some_and(|t| t.id == id && (!first || t.first))
        {
            return Err(QbitError::MutationUnknown);
        }
        Ok(items.into_iter().find(|t| t.hash == hash))
    }
    async fn files(&mut self, hash: &str) -> Result<Vec<RawFile>> {
        let task = self.task(hash)?.id;
        let result = self
            .request(&format!("downloads/{task}/files"), Body::Empty)
            .await?;
        let rows = result
            .as_array()
            .filter(|rows| rows.len() <= MAX_FILES)
            .ok_or(BAD)?;
        rows.iter()
            .map(|row| {
                let path = decode(text(row, "filepath")?)?;
                if self.redact(path.clone()) != path {
                    return Err(BAD);
                }
                let (size_bytes, downloaded_bytes) = progress(row)?;
                let wanted = match text(row, "priority")? {
                    "disabled" | "no" => false,
                    "low" | "normal" | "high" => true,
                    _ => return Err(BAD),
                };
                Ok(RawFile {
                    path,
                    size_bytes,
                    downloaded_bytes,
                    wanted,
                })
            })
            .collect()
    }
    async fn ensure_label(&mut self, label: &str) -> Result<()> {
        self.destination(label).map(|_| ())
    }
    async fn add(&mut self, r: &AddRequest<'_>) -> Result<AddReply> {
        let directory = self.destination(r.label)?;
        let ratio = stop_ratio(r.ratio_limit)?;
        let mut fields = vec![("download_dir".into(), STANDARD.encode(&directory))];
        let body = match r.source {
            AddSource::Magnet(uri) => {
                fields.push(("download_url".into(), uri.clone()));
                Body::Form(fields)
            }
            AddSource::Torrent { bytes, .. } => Body::Multipart {
                fields,
                file_name: "release.torrent".into(),
                field_name: "download_file".into(),
                file: bytes.clone(),
            },
            AddSource::Url(_) => return Err(QbitError::InvalidRequest),
        };
        let reply = self.request("downloads/add", body).await?;
        self.readback = Some((id(&reply)?, false));
        if r.paused || r.first || ratio.is_some() {
            // Never apply settings solely on the strength of the add receipt.
            let observed = self.get(r.hash).await?.ok_or(QbitError::MutationUnknown)?;
            self.configure(&observed, &directory, r.paused, r.first, ratio)
                .await?;
        }
        Ok(AddReply::Added)
    }
    async fn recover_add(
        &mut self,
        observed: &RawTorrent,
        scope: &TorrentLabelScope,
        first: bool,
        stop_ratio: Option<u32>,
    ) -> Result<()> {
        let directory = self.destination(&scope.category)?;
        self.configure(observed, &directory, scope.add_paused, first, stop_ratio)
            .await
    }
    async fn control(&mut self, hash: &str, action: &Control) -> Result<()> {
        let task = self.task(hash)?.id;
        let mut path = format!("downloads/{task}");
        let patch = match action {
            Control::Pause => json!({"status":"stopped"}),
            Control::Resume => json!({"status":"downloading"}),
            Control::Priority { first: true } => json!({"queue_pos":1}),
            Control::Remove { delete_files } => {
                if *delete_files {
                    path.push_str("/erase");
                }
                self.request(&path, Body::JsonDelete(b"{}".to_vec()))
                    .await?;
                return Ok(());
            }
            _ => return Err(QbitError::UnsupportedFeature),
        };
        self.request(&path, Body::JsonPut(patch.to_string().into_bytes()))
            .await?;
        self.readback = Some((task, matches!(action, Control::Priority { first: true })));
        Ok(())
    }
}
