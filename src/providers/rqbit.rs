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
const MIN_VERSION: (u32, u32, u32) = (8, 0, 0);
const MIB: f64 = 1_048_576.0;
const PROBE_SUBFOLDER: &str = "hrrdarr-root-probe";
const PROBE_TORRENT: &[u8] =
    b"d4:infod6:lengthi1e4:name5:probe12:piece lengthi16384e6:pieces20:00000000000000000000ee";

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

fn check_version(version: &str) -> Result<()> {
    let invalid = QbitError::InvalidResponse;
    if version.len() > 64 {
        return Err(invalid);
    }
    let qualifier = |s: &str| {
        s.split('.').all(|part| {
            !part.is_empty() && part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
    };
    let version = version.strip_prefix('v').unwrap_or(version);
    let release = match version.split_once('+') {
        Some((core, build)) if qualifier(build) => core,
        Some(_) => return Err(invalid),
        None => version,
    };
    let (core, prerelease) = match release.split_once('-') {
        Some((core, tag)) if qualifier(tag) => (core, true),
        Some(_) => return Err(invalid),
        None => (release, false),
    };
    let mut parts = core.split('.');
    let mut component = || {
        let part = parts.next().ok_or(invalid)?;
        if part.len() > 1 && part.starts_with('0') {
            return Err(invalid);
        }
        part.parse::<u32>().map_err(|_| invalid)
    };
    let parsed = (component()?, component()?, component()?);
    if parts.next().is_some() {
        return Err(invalid);
    }
    if parsed < MIN_VERSION || parsed == MIN_VERSION && prerelease {
        return Err(QbitError::UnsupportedVersion);
    }
    Ok(())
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
    root: Option<String>,
    discovered_root: Option<String>,
    credentials: Option<(String, String)>,
    // The files API is a second read. It must describe the same destination
    // as the domain-checked listing, even if the task changed in between.
    selected: Option<(String, String, Value)>,
}

impl<'o, 'a> RqbitWire<'o, 'a> {
    pub(crate) fn new(
        op: &'o HttpOperation<'a>,
        base: &str,
        root: Option<&str>,
        credentials: Option<&Credentials>,
    ) -> Result<Self> {
        if let Some(root) = root
            && !valid_root(root)
        {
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
            root: root.map(str::to_owned),
            discovered_root: None,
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
    fn category<'v>(&self, folder: &'v str, hash: &str) -> Option<&'v str> {
        let root = self.root.as_deref().or(self.discovered_root.as_deref())?;
        let (category, tail) = folder
            .strip_prefix(root)?
            .strip_prefix('/')?
            .split_once('/')?;
        (tail == hash && super::valid_torrent_label(category) && !matches!(category, "." | ".."))
            .then_some(category)
    }
    fn row(v: &Value, hash: String, folder: &str, label: &str) -> Result<RawTorrent> {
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
            label: label.to_owned(),
            save_path: folder.to_owned(),
            size_bytes: size,
            downloaded_bytes: downloaded,
            state,
            download_rate: speed("download_speed"),
            upload_rate: speed("upload_speed"),
            eta_seconds: if state == RawState::Downloading {
                stats["live"]["time_remaining"]["duration"]["secs"].as_u64()
            } else {
                None
            },
            ratio: if downloaded == 0 {
                0.
            } else {
                stats["uploaded_bytes"].as_u64().unwrap_or(0) as f64 / downloaded as f64
            },
            seeding_seconds: None,
        })
    }
    async fn scan(
        &mut self,
        label: Option<&str>,
        selected: Option<&str>,
    ) -> Result<Vec<RawTorrent>> {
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
            let id = hash(v)?;
            if selected.is_some_and(|expected| id != expected) {
                continue;
            }
            if !seen.insert(id.clone()) {
                return Err(QbitError::InvalidResponse);
            }
            // Foreign jobs have no authority here, even if they lack usable metadata.
            // An exact hash lookup must still distinguish conflict from absence.
            let folder = v["output_folder"].as_str().unwrap_or_default();
            let Some(category) = self.category(folder, &id) else {
                if selected.is_some() {
                    return Err(QbitError::ScopeConflict);
                }
                continue;
            };
            if label.is_some_and(|expected| category != expected) {
                continue;
            }
            let item = Self::row(v, id, folder, category)?;
            if selected.is_some() {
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
    async fn selected_details(&mut self, expected: &str) -> Result<(Value, Value)> {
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
        Ok((details, progress))
    }
    async fn discover_default_root(&self) -> Result<String> {
        // RQBit's GET / only advertises version/apis. A read-only list_only=true POST with an
        // inline trackerless metainfo returns the daemon's resolved output_folder without adding
        // a torrent, creating files, or contacting any peer.
        let query = [
            ("list_only".to_owned(), "true".to_owned()),
            ("is_url".to_owned(), "false".to_owned()),
            ("sub_folder".to_owned(), PROBE_SUBFOLDER.to_owned()),
        ];
        let probe = self
            .call(
                "/torrents",
                &query,
                HttpRequestBody::TorrentPost(PROBE_TORRENT.to_vec()),
            )
            .await
            .map_err(|e| match e {
                QbitError::Http(_) => e,
                _ => QbitError::UnsupportedFeature,
            })?;
        if !probe.get("id").is_none_or(Value::is_null) {
            return Err(QbitError::UnsupportedFeature);
        }
        let suffix = format!("/{PROBE_SUBFOLDER}");
        let raw = probe
            .get("output_folder")
            .and_then(Value::as_str)
            .map(|s| s.trim_end_matches('/'))
            .and_then(|s| s.strip_suffix(&suffix))
            .filter(|s| valid_root(s))
            .ok_or(QbitError::UnsupportedFeature)?;
        Ok(raw.to_owned())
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
        check_version(version)?;
        if self.root.is_none() {
            self.discovered_root = Some(self.discover_default_root().await?);
        }
        let default_dir = self
            .root
            .clone()
            .or_else(|| self.discovered_root.clone())
            .ok_or(QbitError::UnsupportedFeature)?;
        Ok(WireInfo {
            version: version.to_owned(),
            default_dir,
            labels_supported: true,
        })
    }
    async fn list(&mut self, label: Option<&str>) -> Result<Vec<RawTorrent>> {
        self.scan(label, None).await
    }
    async fn get(&mut self, expected: &str) -> Result<Option<RawTorrent>> {
        Ok(self.scan(None, Some(expected)).await?.pop())
    }
    async fn files(&mut self, expected: &str) -> Result<Vec<RawFile>> {
        let (details, progress) = self.selected_details(expected).await?;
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
        let (data, is_url) = match request.source {
            AddSource::Magnet(uri) => (uri.as_bytes().to_vec(), true),
            AddSource::Torrent { bytes, .. } => (bytes.clone(), false),
            AddSource::Url(_) => return Err(QbitError::InvalidRequest),
        };
        let expected_folder = self
            .root
            .as_deref()
            .map(|root| format!("{root}/{}/{}", request.label, request.hash));
        let mut query = Vec::new();
        if let Some(folder) = &expected_folder {
            query.push(("output_folder".into(), folder.clone()));
        } else {
            query.push((
                "sub_folder".into(),
                format!("{}/{}", request.label, request.hash),
            ));
        }
        query.push(("overwrite".into(), "false".into()));
        query.push(("is_url".into(), is_url.to_string()));
        if request.paused {
            query.push(("paused".into(), "true".into()));
        }
        if request.first {
            query.push(("priority".into(), "first".into()));
        }
        if let Some(ratio) = request.ratio_limit {
            query.push(("seed_ratio".into(), format!("{ratio}")));
        }
        if let Some(minutes) = request.seeding_minutes {
            query.push(("seed_time".into(), minutes.saturating_mul(60).to_string()));
        }
        let result = self
            .call("/torrents", &query, HttpRequestBody::TorrentPost(data))
            .await?;
        let observed = text(&result, "output_folder")?;
        let expected = self
            .root
            .as_deref()
            .or(self.discovered_root.as_deref())
            .map(|root| format!("{root}/{}/{}", request.label, request.hash))
            .ok_or(QbitError::UnsupportedFeature)?;
        if hash(&result["details"])? != request.hash || observed != expected {
            return Err(QbitError::MutationUnknown);
        }
        Ok(AddReply::Added)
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
        // A job may have been replaced or moved since the queue was listed.
        self.selected_details(hash).await?;
        self.call(
            &format!("/torrents/{hash}/{endpoint}"),
            &[],
            HttpRequestBody::TorrentPost(Vec::new()),
        )
        .await
        .map_err(|error| match error {
            QbitError::ScopeConflict => QbitError::MutationUnknown,
            other => other,
        })?;
        Ok(())
    }
}
