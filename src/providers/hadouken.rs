//! Hadouken 5.1+ JSON-RPC. The Web UI uses positional arrays and progress
//! in thousandths. A lifetime transfer total is not completion evidence.
use super::{
    Credentials,
    http::{HttpError, HttpOperation, HttpRequestBody, basic_auth},
    label_client::{
        AddReply, AddRequest, MAX_FILES, MAX_LISTED_TORRENTS, RawFile, RawState, RawTorrent, Wire,
        WireInfo, valid_hash,
    },
    qbittorrent::{AddSource, Control, QbitError, validate_remote_path},
};
use serde_json::{Value, json};
use std::collections::BTreeSet;
type Result<T> = std::result::Result<T, QbitError>;
const PER_MILLE: f64 = 1000.0;
const STARTED: u64 = 1;
const CHECKING: u64 = 2;
const ERROR: u64 = 16;
const PAUSED: u64 = 32;
const QUEUED: u64 = 64;

fn field(value: &Value) -> Result<&str> {
    value
        .as_str()
        .filter(|s| s.len() <= 4096 && !s.chars().any(char::is_control))
        .ok_or(QbitError::InvalidResponse)
}
fn number(value: &Value) -> Result<u64> {
    value.as_u64().ok_or(QbitError::InvalidResponse)
}

fn row(v: &Value) -> Result<RawTorrent> {
    let hash = field(&v[0])?.to_ascii_lowercase();
    let flags = number(&v[1])?;
    // A magnet awaiting metadata has no file size yet. Do not let an
    // unrelated pending magnet invalidate an otherwise usable full list.
    let size_bytes = if v[3].as_i64() == Some(-1) {
        0
    } else {
        number(&v[3])?
    };
    let progress = v[4]
        .as_f64()
        .filter(|n| (0.0..=PER_MILLE).contains(n))
        .ok_or(QbitError::InvalidResponse)?;
    if !valid_hash(&hash) {
        return Err(QbitError::InvalidResponse);
    }
    // The lifetime counters include retransfers. Use them for the share
    // ratio, never to decide whether all wanted bytes are present.
    let ratio = match v[5].as_u64() {
        Some(received) if received > 0 => number(&v[6])? as f64 / received as f64,
        _ => 0.0,
    };
    let downloaded_bytes = if progress == PER_MILLE {
        size_bytes
    } else {
        // Rounding a fractional progress value must not manufacture completion.
        ((size_bytes as f64 * progress / PER_MILLE) as u64).min(size_bytes.saturating_sub(1))
    };
    let state = if flags & ERROR != 0 || !field(&v[21])?.is_empty() {
        RawState::Error
    } else if flags & CHECKING != 0 {
        RawState::Checking
    } else if flags & PAUSED != 0 {
        RawState::Paused
    } else if size_bytes == 0 {
        RawState::Metadata
    } else if progress == PER_MILLE {
        RawState::Seeding
    } else if flags & QUEUED != 0 {
        RawState::Queued
    } else if flags & STARTED != 0 {
        RawState::Downloading
    } else {
        RawState::Unknown
    };
    Ok(RawTorrent {
        hash,
        name: field(&v[2])?.into(),
        label: field(&v[11])?.into(),
        save_path: field(&v[26])?.into(),
        size_bytes,
        downloaded_bytes,
        state,
        download_rate: number(&v[9])?,
        upload_rate: number(&v[8])?,
        eta_seconds: v[10].as_u64(),
        ratio,
        seeding_seconds: None,
    })
}
pub(crate) struct HadoukenWire<'o, 'a> {
    op: &'o HttpOperation<'a>,
    url: String,
    username: String,
    password: String,
    id: u64,
}
impl<'o, 'a> HadoukenWire<'o, 'a> {
    pub(crate) fn new(
        op: &'o HttpOperation<'a>,
        base: &str,
        credentials: Option<&Credentials>,
    ) -> Result<Self> {
        let Some(Credentials::UsernamePassword { username, password }) = credentials else {
            return Err(HttpError::Authentication.into());
        };
        if username.is_empty()
            || password.is_empty()
            || username.contains(':')
            || username
                .chars()
                .chain(password.chars())
                .any(char::is_control)
        {
            return Err(QbitError::InvalidRequest);
        }
        Ok(Self {
            op,
            url: format!("{}/api", base.trim_end_matches('/')),
            username: username.clone(),
            password: password.clone(),
            id: 0,
        })
    }
    async fn rpc(&mut self, method: &str, params: Value) -> Result<Value> {
        self.id += 1;
        let bytes = serde_json::to_vec(
            &json!({"jsonrpc":"2.0","method":method,"params":params,"id":self.id}),
        )
        .map_err(|_| QbitError::InvalidRequest)?;
        let response = self
            .op
            .request(
                &self.url,
                &[],
                &[(
                    "Authorization".to_owned(),
                    basic_auth(&self.username, &self.password),
                )],
                HttpRequestBody::Json(bytes),
            )
            .await?;
        match response.status {
            200..=299 => {}
            401 | 403 => return Err(HttpError::Authentication.into()),
            500..=599 => return Err(HttpError::Transport.into()),
            _ => return Err(QbitError::Rejected),
        }
        let mut value: Value =
            serde_json::from_slice(&response.body).map_err(|_| QbitError::InvalidResponse)?;
        if value["id"] != self.id {
            return Err(QbitError::InvalidResponse);
        }
        if !value["error"].is_null() {
            return Err(if value["error"]["code"] == -32601 {
                QbitError::UnsupportedFeature
            } else {
                QbitError::Rejected
            });
        }
        value
            .get_mut("result")
            .map(Value::take)
            .ok_or(QbitError::InvalidResponse)
    }
    async fn perform(&mut self, hash: &str, action: &str) -> Result<()> {
        let reply = self.rpc("webui.perform", json!([action, [hash]])).await?;
        // Pause, resume and removal also have an observable postcondition.
        // The queue position does not: a null result cannot prove it changed.
        match reply {
            Value::Bool(true) => Ok(()),
            Value::Null if !matches!(action, "queuetop" | "queuebottom") => Ok(()),
            _ => Err(QbitError::Rejected),
        }
    }
}
impl Wire for HadoukenWire<'_, '_> {
    fn redact(&self, value: String) -> String {
        value
            .replace(&self.password, "[redacted]")
            .replace(&self.username, "[redacted]")
    }
    async fn connect(&mut self) -> Result<WireInfo> {
        let info = self.rpc("core.getSystemInfo", json!([])).await?;
        let version = field(&info["versions"]["hadouken"])?;
        let mut parts = version.split('.').map(str::parse::<u32>);
        let (Some(Ok(major)), Some(Ok(minor))) = (parts.next(), parts.next()) else {
            return Err(QbitError::InvalidResponse);
        };
        if !version.bytes().all(|b| b.is_ascii_digit() || b == b'.')
            || parts.enumerate().any(|(i, n)| i >= 2 || n.is_err())
        {
            return Err(QbitError::InvalidResponse);
        }
        if (major, minor) < (5, 1) {
            return Err(QbitError::UnsupportedVersion);
        }
        let config = self.rpc("webui.getSettings", json!([])).await?;
        let default_dir = field(&config["bittorrent.defaultSavePath"])?;
        validate_remote_path(default_dir)?;
        Ok(WireInfo {
            version: version.to_owned(),
            default_dir: default_dir.into(),
            labels_supported: true,
        })
    }
    async fn list(&mut self, _label: Option<&str>) -> Result<Vec<RawTorrent>> {
        let response = self.rpc("webui.list", json!([])).await?;
        let rows = response["torrents"]
            .as_array()
            .filter(|v| v.len() <= MAX_LISTED_TORRENTS)
            .ok_or(QbitError::InvalidResponse)?;
        let mut seen = BTreeSet::new();
        rows.iter()
            .map(|v| {
                let entry = row(v)?;
                if !seen.insert(entry.hash.clone()) {
                    return Err(QbitError::InvalidResponse);
                }
                Ok(entry)
            })
            .collect()
    }
    async fn get(&mut self, hash: &str) -> Result<Option<RawTorrent>> {
        Ok(self.list(None).await?.into_iter().find(|t| t.hash == hash))
    }
    async fn files(&mut self, hash: &str) -> Result<Vec<RawFile>> {
        let response = self.rpc("webui.getFiles", json!([hash])).await?;
        let pair = response["files"]
            .as_array()
            .filter(|a| a.len() == 2)
            .ok_or(QbitError::InvalidResponse)?;
        if !field(&pair[0])?.eq_ignore_ascii_case(hash) {
            return Err(QbitError::ScopeConflict);
        }
        pair[1]
            .as_array()
            .filter(|v| v.len() <= MAX_FILES)
            .ok_or(QbitError::InvalidResponse)?
            .iter()
            .map(|v| {
                let size_bytes = number(&v[1])?;
                let downloaded_bytes = number(&v[2])?;
                if downloaded_bytes > size_bytes {
                    return Err(QbitError::InvalidResponse);
                }
                Ok(RawFile {
                    path: field(&v[0])?.into(),
                    size_bytes,
                    downloaded_bytes,
                    wanted: number(&v[3])? != 0,
                })
            })
            .collect()
    }
    async fn ensure_label(&mut self, _label: &str) -> Result<()> {
        Ok(())
    }
    async fn add(&mut self, r: &AddRequest<'_>) -> Result<AddReply> {
        let (kind, data) = match r.source {
            AddSource::Magnet(uri) => ("url", uri.clone()),
            AddSource::Torrent { bytes, .. } => ("file", super::transmission::base64(bytes)),
            AddSource::Url(_) => return Err(QbitError::InvalidRequest),
        };
        let mut options = json!({"label": r.label, "paused": r.paused});
        if r.ratio_limit.is_some() || r.seeding_minutes.is_some() {
            options["seed_override"] = json!(true);
            if let Some(ratio) = r.ratio_limit {
                options["seed_ratio"] = json!((ratio * 1000.0).round() as u64);
            }
            if let Some(minutes) = r.seeding_minutes {
                options["seed_time"] = json!(minutes.saturating_mul(60));
            }
        }
        let reply = self
            .rpc("webui.addTorrent", json!([kind, data, options]))
            .await?;
        // URL submission has no required return hash. An explicit null success
        // still needs the shared post-add hash, label and pause-state readback.
        // Files must echo the hash; a missing RPC response is never success.
        if !(kind == "url" && reply.is_null()) && !field(&reply)?.eq_ignore_ascii_case(r.hash) {
            return Err(QbitError::MutationUnknown);
        }
        if r.first {
            let found = self.get(r.hash).await?.ok_or(QbitError::MutationUnknown)?;
            if !found.label.eq_ignore_ascii_case(r.label) {
                return Err(QbitError::ScopeConflict);
            }
            self.perform(r.hash, "queuetop")
                .await
                .map_err(|_| QbitError::MutationUnknown)?;
        }
        Ok(AddReply::Added)
    }
    async fn control(&mut self, hash: &str, action: &Control) -> Result<()> {
        let command = match action {
            Control::Pause => "pause",
            Control::Resume => "start",
            Control::Remove { delete_files: true } => "removedata",
            Control::Remove {
                delete_files: false,
            } => "remove",
            Control::Priority { first: true } => "queuetop",
            Control::Priority { first: false } => "queuebottom",
            _ => return Err(QbitError::UnsupportedFeature),
        };
        self.perform(hash, command).await
    }
}
