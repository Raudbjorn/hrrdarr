//! RQBit v8 REST transport. RQBit has no native labels. Each configured
//! category owns only <download_root>/<category>/<info_hash>. A torrent
//! elsewhere is a conflict on add, even when its hash already matches.
use super::{
    Credentials,
    http::{HttpError, HttpOperation, HttpRequestBody, basic_auth},
    label_client::{
        AddReply, AddRequest, MAX_FILES, MAX_LISTED_TORRENTS, RawFile, RawState, RawTorrent, Wire,
        WireInfo, valid_hash,
    },
    qbittorrent::{AddSource, Control, QbitError, validate_remote_path},
};
use serde_json::Value;
use std::collections::BTreeSet;

type Result<T> = std::result::Result<T, QbitError>;
const MIN_MAJOR: u32 = 8;
const MIB: f64 = 1_048_576.0;

pub(super) fn valid_root(root: &str) -> bool {
    root.starts_with('/')
        && root.len() <= 1024
        && root.trim() == root
        && !root.contains(['\\', ':'])
        && validate_remote_path(root).is_ok()
        && root[1..]
            .split('/')
            .all(|part| !part.is_empty() && !matches!(part, "." | ".."))
}

fn text<'a>(value: &'a Value, key: &str) -> Result<&'a str> {
    value[key]
        .as_str()
        .filter(|v| !v.is_empty() && v.len() <= 4096 && !v.chars().any(char::is_control))
        .ok_or(QbitError::InvalidResponse)
}

fn hash(value: &Value) -> Result<String> {
    let hash = text(value, "info_hash")?.to_ascii_lowercase();
    if !valid_hash(&hash) {
        return Err(QbitError::InvalidResponse);
    }
    Ok(hash)
}

fn number(value: &Value, key: &str) -> Result<u64> {
    value[key].as_u64().ok_or(QbitError::InvalidResponse)
}

pub(crate) struct RqbitWire<'o, 'a> {
    op: &'o HttpOperation<'a>,
    base: String,
    root: String,
    credentials: Option<(String, String)>,
    // The files API is a second read. It must describe the same destination
    // as the domain-checked listing, even if the task changed in between.
    selected: Option<(String, String, Value)>,
}

impl<'o, 'a> RqbitWire<'o, 'a> {
    pub(crate) fn new(
        op: &'o HttpOperation<'a>,
        base: &str,
        root: &str,
        credentials: Option<&Credentials>,
    ) -> Result<Self> {
        if !valid_root(root) {
            return Err(QbitError::InvalidRequest);
        }
        let credentials = match credentials {
            None => None,
            Some(Credentials::UsernamePassword { username, password })
                if !username.contains(':')
                    && !username
                        .chars()
                        .chain(password.chars())
                        .any(char::is_control) =>
            {
                Some((username.clone(), password.clone()))
            }
            _ => return Err(QbitError::InvalidRequest),
        };
        Ok(Self {
            op,
            base: base.trim_end_matches('/').to_owned(),
            root: root.into(),
            credentials,
            selected: None,
        })
    }
    async fn call(
        &self,
        path: &str,
        query: &[(String, String)],
        body: HttpRequestBody,
    ) -> Result<Value> {
        let headers = self
            .credentials
            .iter()
            .map(|(u, p)| ("Authorization".to_owned(), basic_auth(u, p)))
            .collect::<Vec<_>>();
        let response = self
            .op
            .request(&format!("{}{path}", self.base), query, &headers, body)
            .await?;
        match response.status {
            200..=299 => {}
            401 | 403 => return Err(HttpError::Authentication.into()),
            409 => return Err(QbitError::ScopeConflict),
            500..=599 => return Err(HttpError::Transport.into()),
            _ => return Err(QbitError::Rejected),
        }
        if response.body.is_empty() {
            return Ok(Value::Null);
        }
        serde_json::from_slice(&response.body).map_err(|_| QbitError::InvalidResponse)
    }
    fn row(&self, v: &Value) -> Result<RawTorrent> {
        let hash = hash(v)?;
        let folder = text(v, "output_folder")?;
        let label = folder
            .strip_prefix(&self.root)
            .and_then(|rest| rest.strip_prefix('/'))
            .and_then(|rest| rest.split_once('/'))
            .filter(|(category, tail)| {
                super::valid_torrent_label(category)
                    && !matches!(*category, "." | "..")
                    && *tail == hash
            })
            .map(|(category, _)| category.to_owned())
            .unwrap_or_default();
        let stats = &v["stats"];
        let size = number(stats, "total_bytes")?;
        let downloaded = number(stats, "progress_bytes")?;
        if downloaded > size {
            return Err(QbitError::InvalidResponse);
        }
        let finished = stats["finished"]
            .as_bool()
            .ok_or(QbitError::InvalidResponse)?;
        let state = match text(stats, "state")?.to_ascii_lowercase().as_str() {
            "error" | "invalid" => RawState::Error,
            "initializing" => RawState::Metadata,
            "live" if finished => RawState::Seeding,
            "paused" if finished => RawState::Paused,
            "paused" if size == downloaded && size > 0 => RawState::Checking,
            "paused" => RawState::Paused,
            "live" => RawState::Downloading,
            _ => RawState::Unknown,
        };
        let name = match v.get("name") {
            None | Some(Value::Null) if state == RawState::Metadata => hash.clone(),
            _ => text(v, "name")?.to_owned(),
        };
        let speed =
            |key: &str| (stats["live"][key]["mbps"].as_f64().unwrap_or(0.).max(0.) * MIB) as u64;
        Ok(RawTorrent {
            hash,
            name,
            label,
            save_path: folder.to_owned(),
            size_bytes: size,
            downloaded_bytes: downloaded,
            state,
            download_rate: speed("download_speed"),
            upload_rate: speed("upload_speed"),
            eta_seconds: None,
            ratio: if downloaded == 0 {
                0.
            } else {
                stats["uploaded_bytes"].as_u64().unwrap_or(0) as f64 / downloaded as f64
            },
            seeding_seconds: None,
        })
    }
    async fn scan(&mut self, selected: Option<&str>) -> Result<Vec<RawTorrent>> {
        self.selected = None;
        let list = self
            .call(
                "/torrents",
                &[("with_stats".into(), "true".into())],
                HttpRequestBody::Empty,
            )
            .await?;
        let rows = list["torrents"]
            .as_array()
            .filter(|r| r.len() <= MAX_LISTED_TORRENTS)
            .ok_or(QbitError::InvalidResponse)?;
        let mut seen = BTreeSet::new();
        let mut out = Vec::new();
        for v in rows {
            let item = self.row(v)?;
            if !seen.insert(item.hash.clone()) {
                return Err(QbitError::InvalidResponse);
            }
            if selected == Some(item.hash.as_str()) {
                self.selected = Some((
                    item.hash.clone(),
                    item.save_path.clone(),
                    v["stats"]["file_progress"].clone(),
                ));
            }
            out.push(item);
        }
        Ok(out)
    }
}
impl Wire for RqbitWire<'_, '_> {
    fn redact(&self, mut value: String) -> String {
        if let Some((u, p)) = &self.credentials {
            for secret in [u, p].into_iter().filter(|s| !s.is_empty()) {
                value = value.replace(secret.as_str(), "[redacted]");
            }
        }
        value
    }
    async fn connect(&mut self) -> Result<WireInfo> {
        let response = self.call("/", &[], HttpRequestBody::Empty).await?;
        let version = text(&response, "version")?;
        let core = version
            .trim_start_matches('v')
            .split(['-', '+'])
            .next()
            .unwrap_or("");
        let parts: Vec<u32> = core
            .split('.')
            .map(str::parse)
            .collect::<std::result::Result<_, _>>()
            .map_err(|_| QbitError::InvalidResponse)?;
        if parts.len() != 3 || version.len() > 64 {
            return Err(QbitError::InvalidResponse);
        }
        if parts[0] < MIN_MAJOR {
            return Err(QbitError::UnsupportedVersion);
        }
        Ok(WireInfo {
            version: version.to_owned(),
            default_dir: self.root.clone(),
            labels_supported: true,
        })
    }
    async fn list(&mut self, _label: Option<&str>) -> Result<Vec<RawTorrent>> {
        self.scan(None).await
    }
    async fn get(&mut self, expected: &str) -> Result<Option<RawTorrent>> {
        Ok(self
            .scan(Some(expected))
            .await?
            .into_iter()
            .find(|t| t.hash == expected))
    }
    async fn files(&mut self, expected: &str) -> Result<Vec<RawFile>> {
        let (id, folder, progress) = self.selected.take().ok_or(QbitError::ScopeConflict)?;
        if id != expected {
            return Err(QbitError::ScopeConflict);
        }
        let details = self
            .call(
                &format!("/torrents/{expected}"),
                &[],
                HttpRequestBody::Empty,
            )
            .await?;
        if hash(&details)? != expected || text(&details, "output_folder")? != folder {
            return Err(QbitError::ScopeConflict);
        }
        let files = details["files"]
            .as_array()
            .filter(|v| !v.is_empty() && v.len() <= MAX_FILES)
            .ok_or(QbitError::InvalidResponse)?;
        let done = progress
            .as_array()
            .filter(|v| v.len() == files.len())
            .ok_or(QbitError::InvalidResponse)?;
        files
            .iter()
            .zip(done)
            .map(|(file, progress)| {
                let size_bytes = number(file, "length")?;
                let downloaded_bytes = progress
                    .as_u64()
                    .filter(|v| *v <= size_bytes)
                    .ok_or(QbitError::InvalidResponse)?;
                Ok(RawFile {
                    path: text(file, "name")?.to_owned(),
                    size_bytes,
                    downloaded_bytes,
                    wanted: file["included"]
                        .as_bool()
                        .ok_or(QbitError::InvalidResponse)?,
                })
            })
            .collect()
    }
    async fn ensure_label(&mut self, _label: &str) -> Result<()> {
        Ok(())
    }
    async fn add(&mut self, request: &AddRequest<'_>) -> Result<AddReply> {
        if request.paused || request.first {
            return Err(QbitError::UnsupportedFeature);
        }
        let folder = format!("{}/{}/{}", self.root, request.label, request.hash);
        let (data, is_url) = match request.source {
            AddSource::Magnet(uri) => (uri.as_bytes().to_vec(), true),
            AddSource::Torrent { bytes, .. } => (bytes.clone(), false),
            AddSource::Url(_) => return Err(QbitError::InvalidRequest),
        };
        let result = self
            .call(
                "/torrents",
                &[
                    ("output_folder".into(), folder.clone()),
                    ("overwrite".into(), "false".into()),
                    ("is_url".into(), is_url.to_string()),
                ],
                HttpRequestBody::TorrentPost(data),
            )
            .await?;
        if hash(&result["details"])? != request.hash || text(&result, "output_folder")? != folder {
            return Err(QbitError::MutationUnknown);
        }
        Ok(AddReply::Added)
    }
    async fn adopt(&mut self, _hash: &str, _label: &str, _first: bool) -> Result<()> {
        Err(QbitError::ScopeConflict)
    }
    async fn control(&mut self, hash: &str, action: &Control) -> Result<()> {
        let endpoint = match action {
            Control::Pause => "pause",
            Control::Resume => "start",
            Control::Remove { delete_files: true } => "delete",
            Control::Remove {
                delete_files: false,
            } => "forget",
            _ => return Err(QbitError::UnsupportedFeature),
        };
        self.call(
            &format!("/torrents/{hash}/{endpoint}"),
            &[],
            HttpRequestBody::TorrentPost(Vec::new()),
        )
        .await?;
        Ok(())
    }
}
