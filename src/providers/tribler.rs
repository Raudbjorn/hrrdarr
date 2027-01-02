//! TV-only Tribler REST transport. A category owns exactly one subdirectory
//! of the current daemon download root. Never adopt unscoped torrents.
use super::{
    Credentials,
    http::{HttpError, HttpOperation, HttpRequestBody},
    label_client::{
        AddReply, AddRequest, MAX_FILES, MAX_LISTED_TORRENTS, RawFile, RawState, RawTorrent, Wire,
        WireInfo, valid_hash,
    },
    qbittorrent::{AddSource, Control, QbitError},
};
use serde_json::{Value, json};
use std::collections::BTreeSet;

pub(super) fn default_hops() -> i32 {
    1
}
pub(super) fn default_safe_seeding() -> bool {
    true
}
type Result<T> = std::result::Result<T, QbitError>;
fn text<'a>(row: &'a Value, key: &str) -> Result<&'a str> {
    row[key]
        .as_str()
        .filter(|v| !v.is_empty() && v.len() <= 4096 && !v.chars().any(char::is_control))
        .ok_or(QbitError::InvalidResponse)
}
fn bytes(row: &Value) -> Result<(u64, u64)> {
    let size = row["size"].as_u64().ok_or(QbitError::InvalidResponse)?;
    let progress = row["progress"]
        .as_f64()
        .filter(|n| (0.0..=1.0).contains(n))
        .ok_or(QbitError::InvalidResponse)?;
    let done = if progress == 1.0 {
        size
    } else {
        ((size as f64 * progress) as u64).min(size.saturating_sub(1))
    };
    Ok((size, done))
}
pub(crate) struct TriblerWire<'o, 'a> {
    op: &'o HttpOperation<'a>,
    base: String,
    key: String,
    root: String,
    hops: i32,
    safe_seeding: bool,
    directory: Option<String>,
}
impl<'o, 'a> TriblerWire<'o, 'a> {
    pub(crate) fn new(
        op: &'o HttpOperation<'a>,
        base: &str,
        credentials: Option<&Credentials>,
        hops: i32,
        safe_seeding: bool,
        directory: Option<&str>,
    ) -> Result<Self> {
        let Some(Credentials::ApiKey { api_key }) = credentials else {
            return Err(HttpError::Authentication.into());
        };
        if api_key.is_empty() || api_key.chars().any(char::is_control) {
            return Err(HttpError::Authentication.into());
        }
        Ok(Self {
            op,
            base: format!("{}/api", base.trim_end_matches('/')),
            key: api_key.clone(),
            root: String::new(),
            hops,
            safe_seeding,
            directory: directory.map(str::to_owned),
        })
    }
    async fn request(&self, path: &str, body: HttpRequestBody) -> Result<Value> {
        self.request_query(path, &[], body).await
    }
    async fn request_query(
        &self,
        path: &str,
        query: &[(String, String)],
        body: HttpRequestBody,
    ) -> Result<Value> {
        let response = self
            .op
            .request(
                &format!("{}/{}", self.base, path),
                query,
                &[("X-Api-Key".into(), self.key.clone())],
                body,
            )
            .await?;
        match response.status {
            200..=299 => {
                serde_json::from_slice(&response.body).map_err(|_| QbitError::InvalidResponse)
            }
            401 | 403 => Err(HttpError::Authentication.into()),
            409 => Err(QbitError::ScopeConflict),
            500..=599 => Err(HttpError::Transport.into()),
            _ => Err(QbitError::Rejected),
        }
    }
    async fn patch(&self, hash: &str, payload: Value) -> Result<()> {
        let reply = self
            .request(
                &format!("downloads/{hash}"),
                HttpRequestBody::JsonPatch(payload.to_string().into_bytes()),
            )
            .await?;
        if reply["modified"] != true
            || !reply["infohash"]
                .as_str()
                .is_some_and(|s| s.eq_ignore_ascii_case(hash))
        {
            return Err(QbitError::MutationUnknown);
        }
        Ok(())
    }
    fn torrent(&self, v: &Value) -> Result<RawTorrent> {
        let hash = text(v, "infohash")?.to_ascii_lowercase();
        if !valid_hash(&hash) {
            return Err(QbitError::InvalidResponse);
        }
        let path = text(v, "destination")?.trim_end_matches('/');
        let label = if let Some(directory) = &self.directory {
            if path == directory { "tribler" } else { "" }
        } else {
            path.strip_prefix(&self.root)
                .and_then(|tail| tail.strip_prefix('/'))
                .filter(|s| super::valid_torrent_label(s) && !matches!(*s, "." | ".."))
                .unwrap_or("")
        };
        let status = text(v, "status")?;
        // A magnet can have a known hash and destination before metadata gives
        // it a size. Keep it in the ownership lookup so it cannot be added twice.
        let (size_bytes, downloaded_bytes) =
            if status == "METADATA" && (v["size"].is_null() || v["size"] == 0) {
                (0, 0)
            } else {
                bytes(v)?
            };
        let state = match status {
            // A daemon error overrides even a nominally completed state. Never
            // project the daemon's free text, which can contain private URLs.
            _ if !v["error"].is_null() && v["error"] != "" => RawState::Error,
            "WAITING4HASHCHECK" | "HASHCHECKING" => RawState::Checking,
            "METADATA" => RawState::Metadata,
            "DOWNLOADING" => RawState::Downloading,
            "CIRCUITS" | "EXIT_NODES" | "ALLOCATING_DISKSPACE" | "LOADING" => RawState::Queued,
            "STOPPED_ON_ERROR" => RawState::Failed,
            "SEEDING" => RawState::Seeding,
            "STOPPED" => RawState::Paused,
            _ => RawState::Unknown,
        };
        Ok(RawTorrent {
            hash,
            name: text(v, "name")?.into(),
            save_path: path.into(),
            label: label.into(),
            size_bytes,
            downloaded_bytes,
            state,
            download_rate: v["speed_down"].as_f64().unwrap_or_default() as u64,
            upload_rate: v["speed_up"].as_f64().unwrap_or_default() as u64,
            eta_seconds: v["eta"].as_u64(),
            ratio: v["all_time_ratio"].as_f64().unwrap_or_default(),
            seeding_seconds: None,
        })
    }
}
impl Wire for TriblerWire<'_, '_> {
    fn redact(&self, value: String) -> String {
        value.replace(&self.key, "[redacted]")
    }
    async fn connect(&mut self) -> Result<WireInfo> {
        let response = self.request("settings", HttpRequestBody::Empty).await?;
        let root = text(
            &response["settings"]["libtorrent"]["download_defaults"],
            "saveas",
        )?
        .trim_end_matches('/');
        if !super::rqbit::valid_root(root) || root.contains(&self.key) {
            return Err(QbitError::InvalidResponse);
        }
        self.root = root.to_string();
        Ok(WireInfo {
            version: "REST".into(),
            default_dir: self.directory.clone().unwrap_or_else(|| self.root.clone()),
            labels_supported: true,
        })
    }
    async fn list(&mut self, _: Option<&str>) -> Result<Vec<RawTorrent>> {
        let response = self.request("downloads", HttpRequestBody::Empty).await?;
        let rows = response["downloads"]
            .as_array()
            .filter(|a| a.len() <= MAX_LISTED_TORRENTS)
            .ok_or(QbitError::InvalidResponse)?;
        let mut seen = BTreeSet::new();
        rows.iter()
            .map(|v| {
                let t = self.torrent(v)?;
                if !seen.insert(t.hash.clone()) {
                    return Err(QbitError::InvalidResponse);
                }
                Ok(t)
            })
            .collect()
    }
    async fn get(&mut self, hash: &str) -> Result<Option<RawTorrent>> {
        Ok(self.list(None).await?.into_iter().find(|t| t.hash == hash))
    }
    async fn files(&mut self, hash: &str) -> Result<Vec<RawFile>> {
        let response = self
            .request(&format!("downloads/{hash}/files"), HttpRequestBody::Empty)
            .await?;
        let files = response["files"]
            .as_array()
            .filter(|a| a.len() <= MAX_FILES)
            .ok_or(QbitError::InvalidResponse)?;
        files
            .iter()
            .map(|v| {
                let (size_bytes, downloaded_bytes) = bytes(v)?;
                Ok(RawFile {
                    path: text(v, "name")?.into(),
                    size_bytes,
                    downloaded_bytes,
                    wanted: v["included"].as_bool().ok_or(QbitError::InvalidResponse)?,
                })
            })
            .collect()
    }
    async fn ensure_label(&mut self, _: &str) -> Result<()> {
        Ok(())
    }
    async fn add(&mut self, r: &AddRequest<'_>) -> Result<AddReply> {
        let destination = self
            .directory
            .clone()
            .unwrap_or_else(|| format!("{}/{}", self.root, r.label));
        let reply = match r.source {
            AddSource::Magnet(uri) => {
                let mut payload = json!({
                    "uri": uri,
                    "destination": destination,
                    "safe_seeding": self.safe_seeding,
                    "anon_hops": self.hops,
                });
                if let Some(ratio) = r.ratio_limit {
                    payload["seeding_ratio"] = json!(ratio);
                }
                if let Some(minutes) = r.seeding_minutes {
                    payload["seeding_time"] = json!(minutes.saturating_mul(60));
                }
                self.request(
                    "downloads",
                    HttpRequestBody::JsonPut(payload.to_string().into_bytes()),
                )
                .await?
            }
            AddSource::Torrent { bytes, .. } => {
                let mut query = vec![
                    ("destination".to_owned(), destination),
                    ("safe_seeding".to_owned(), self.safe_seeding.to_string()),
                    ("anon_hops".to_owned(), self.hops.to_string()),
                ];
                if let Some(ratio) = r.ratio_limit {
                    query.push(("seeding_ratio".to_owned(), ratio.to_string()));
                }
                if let Some(minutes) = r.seeding_minutes {
                    query.push((
                        "seeding_time".to_owned(),
                        minutes.saturating_mul(60).to_string(),
                    ));
                }
                self.request_query(
                    "downloads",
                    &query,
                    HttpRequestBody::TriblerTorrentPut(bytes.clone()),
                )
                .await?
            }
            AddSource::Url(_) => return Err(QbitError::InvalidRequest),
        };
        if reply["started"] != true
            || !reply["infohash"]
                .as_str()
                .is_some_and(|s| s.eq_ignore_ascii_case(r.hash))
        {
            return Err(QbitError::MutationUnknown);
        }
        if r.paused {
            self.patch(r.hash, json!({"state": "stop"}))
                .await
                .map_err(|_| QbitError::MutationUnknown)?;
        }
        if r.first {
            self.patch(r.hash, json!({"queue_position": "queue_top"}))
                .await
                .map_err(|_| QbitError::MutationUnknown)?;
        }
        Ok(AddReply::Added)
    }
    async fn recover_add(
        &mut self,
        observed: &RawTorrent,
        scope: &super::TorrentLabelScope,
        first: bool,
        _stop_ratio: Option<u32>,
    ) -> Result<()> {
        if scope.add_paused && observed.state != RawState::Paused {
            self.patch(&observed.hash, json!({"state": "stop"}))
                .await
                .map_err(|_| QbitError::MutationUnknown)?;
        }
        if first {
            self.patch(&observed.hash, json!({"queue_position": "queue_top"}))
                .await
                .map_err(|_| QbitError::MutationUnknown)?;
        }
        if scope.add_paused {
            let after = self
                .get(&observed.hash)
                .await
                .map_err(|_| QbitError::MutationUnknown)?
                .ok_or(QbitError::MutationUnknown)?;
            if after.state != RawState::Paused {
                return Err(QbitError::MutationUnknown);
            }
        }
        Ok(())
    }
    async fn control(&mut self, hash: &str, action: &Control) -> Result<()> {
        match action {
            Control::Pause => self.patch(hash, json!({"state": "stop"})).await,
            Control::Resume => self.patch(hash, json!({"state": "resume"})).await,
            Control::Priority { first } => {
                self.patch(
                    hash,
                    json!({"queue_position": if *first { "queue_top" } else { "queue_bottom" }}),
                )
                .await
            }
            Control::Remove { delete_files } => {
                let reply = self
                    .request(
                        &format!("downloads/{hash}"),
                        HttpRequestBody::JsonDelete(
                            json!({"remove_data": delete_files})
                                .to_string()
                                .into_bytes(),
                        ),
                    )
                    .await?;
                if reply["removed"] != true
                    || !reply["infohash"]
                        .as_str()
                        .is_some_and(|s| s.eq_ignore_ascii_case(hash))
                {
                    return Err(QbitError::MutationUnknown);
                }
                Ok(())
            }
            _ => Err(QbitError::UnsupportedFeature),
        }
    }
}
