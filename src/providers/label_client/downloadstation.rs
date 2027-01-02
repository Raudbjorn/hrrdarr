//! Synology Download Station wire (`<endpoint>/webapi/...`): `SYNO.API.Auth` session ids and the
//! `SYNO.DownloadStation.Task`/`Info` APIs, every call a form POST so credentials and the session
//! id never appear in URLs. A BT task's magnet hash or upload filename must match its exact
//! destination; neither an arbitrary task ID nor a hash-shaped directory alone is authority.
use super::{
    AddReply, AddRequest, MAX_FILES, MAX_LISTED_TORRENTS, RawFile, RawState, RawTorrent, Result,
    Wire, WireInfo, valid_hash,
};
use crate::providers::{
    Credentials,
    http::{HttpError, HttpOperation, HttpRequestBody},
    qbittorrent::{AddSource, Control, QbitError, magnet_hashes},
};
use serde_json::Value;
use std::{collections::BTreeSet, time::Duration};

const SESSION: &str = "DownloadStation";
const AUTH_PATH: &str = "/webapi/auth.cgi";
const TASK_PATH: &str = "/webapi/DownloadStation/task.cgi";
const TASK_API: &str = "SYNO.DownloadStation.Task";
const INFO_PATH: &str = "/webapi/DownloadStation/info.cgi";
const ENTRY_PATH: &str = "/webapi/entry.cgi";
const FOLDER_API: &str = "SYNO.FileStation.CreateFolder";
const FOLDER_API_VERSION: u32 = 2;
const DELETE_API: &str = "SYNO.FileStation.Delete";
const DELETE_API_VERSION: u32 = 2;
const MAX_SEGMENT_BYTES: usize = 255;
const MAX_SID_BYTES: usize = 256;
pub(crate) const VISIBLE_ATTEMPTS: u32 = 15;
pub(crate) const VISIBLE_INTERVAL: Duration = Duration::from_millis(200);
// Synology API error codes (common and task APIs).
const SESSION_ERRORS: [i64; 5] = [105, 106, 107, 119, 120];
const NO_SUCH_TASK: i64 = 404;
// File Station: path already removed (no such file or directory).
const FILE_NOT_FOUND: i64 = 408;
// File Station: the requested API, method or version does not exist on this DSM.
const FOLDER_API_UNAVAILABLE: [i64; 3] = [102, 103, 104];
// File Station: this account may not create folders there (403-405 invalid user/group for the
// operation, 407 operation not permitted). 105 is already a session/permission error above.
const FOLDER_DENIED: [i64; 4] = [403, 404, 405, 407];

/// Maps a non-session Synology error code of the task and info APIs.
fn task_error(code: i64) -> QbitError {
    if code == NO_SUCH_TASK {
        QbitError::NotFound
    } else {
        QbitError::InvalidResponse
    }
}
/// Maps an explicit error code DSM returns for `delete`: the task was named and refused,
/// a definite outcome. Only an unreadable reply stays `InvalidResponse`, which the caller
/// must verify, because the delete may have run before the reply went wrong.
fn delete_error(code: i64) -> QbitError {
    if code == NO_SUCH_TASK {
        QbitError::NotFound
    } else {
        QbitError::Rejected
    }
}
/// Maps a non-session error code of File Station's `CreateFolder`. Everything else (illegal
/// name or path, read-only or full volume, 1100/1101 creation failures) is an unusable reply.
fn folder_error(code: i64) -> QbitError {
    if FOLDER_API_UNAVAILABLE.contains(&code) {
        QbitError::UnsupportedFeature
    } else if FOLDER_DENIED.contains(&code) {
        HttpError::Authentication.into()
    } else {
        QbitError::InvalidResponse
    }
}
/// One folder name below the shared folders. The engine already restricts labels and hashes;
/// this guards the string that becomes a File Station path, including the destination read from
/// the NAS, so no segment can climb out of or alias the configured destination.
pub(crate) fn safe_segment(segment: &str) -> bool {
    !segment.is_empty()
        && segment.len() <= MAX_SEGMENT_BYTES
        && segment != "."
        && segment != ".."
        && !segment.chars().any(|c| {
            c.is_control() || matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
        })
}

pub(crate) struct DownloadStationWire<'o, 'a> {
    operation: &'o HttpOperation<'a>,
    base: String,
    username: String,
    password: String,
    sid: Option<String>,
    /// Default download destination, without leading or trailing slash (a shared folder path).
    root: String,
    /// Optional explicit shared-folder destinations per configured category, trimmed of slashes.
    scopes: Vec<(String, Option<String>)>,
    /// Torrent operations use the discovered v2 task API. NZB uploads use their own v1 contract.
    torrent_path: Option<String>,
    /// Task id and path from the scoped lookup in this operation.
    observed: Option<(String, String)>,
}
impl<'o, 'a> DownloadStationWire<'o, 'a> {
    pub(crate) fn with_scopes(mut self, scopes: Vec<(String, Option<String>)>) -> Self {
        self.scopes = scopes
            .into_iter()
            .map(|(label, dir)| (label, dir.map(|d| d.trim_matches('/').to_owned())))
            .collect();
        self
    }
    fn domain_parent(&self, label: &str) -> String {
        self.scopes
            .iter()
            .find(|(cat, _)| cat == label)
            .and_then(|(_, custom)| custom.clone())
            .unwrap_or_else(|| format!("{}/{label}", self.root))
    }
    pub(crate) async fn create_task_folder(&mut self, parent: String, hash: &str) -> Result<()> {
        if !valid_hash(hash)
            || !parent
                .strip_prefix('/')
                .is_some_and(|p| p.split('/').all(safe_segment))
        {
            return Err(QbitError::InvalidRequest);
        }
        let expected = format!("{parent}/{hash}");
        let data = self
            .call_mapped(
                ENTRY_PATH,
                FOLDER_API,
                FOLDER_API_VERSION,
                "create",
                &[
                    ("folder_path", parent),
                    ("name", hash.to_owned()),
                    ("force_parent", "true".to_owned()),
                ],
                folder_error,
            )
            .await?;
        if data["folders"][0]["path"].as_str() != Some(expected.as_str()) {
            return Err(QbitError::InvalidResponse);
        }
        Ok(())
    }
    pub(crate) fn new(
        operation: &'o HttpOperation<'a>,
        endpoint: &str,
        credentials: Option<&Credentials>,
    ) -> Result<Self> {
        let Some(Credentials::UsernamePassword { username, password }) = credentials else {
            return Err(QbitError::InvalidRequest);
        };
        url::Url::parse(endpoint).map_err(|_| QbitError::InvalidRequest)?;
        Ok(Self {
            operation,
            base: endpoint.trim_end_matches('/').to_owned(),
            username: username.clone(),
            password: password.clone(),
            sid: None,
            root: String::new(),
            scopes: Vec::new(),
            torrent_path: None,
            observed: None,
        })
    }

    async fn discover_torrents(&mut self) -> Result<()> {
        let data = self
            .call(
                "/webapi/query.cgi",
                "SYNO.API.Info",
                1,
                "query",
                &[("query", TASK_API.to_owned())],
            )
            .await?;
        let task = data.get(TASK_API).ok_or(QbitError::UnsupportedFeature)?;
        let min = task["minVersion"]
            .as_u64()
            .ok_or(QbitError::InvalidResponse)?;
        let max = task["maxVersion"]
            .as_u64()
            .ok_or(QbitError::InvalidResponse)?;
        if !(min..=max).contains(&2) {
            return Err(QbitError::UnsupportedVersion);
        }
        // The discovered CGI may receive the session id. It must stay under this NAS's webapi.
        let path = task["path"].as_str().ok_or(QbitError::InvalidResponse)?;
        if path.len() > 256
            || !path.ends_with(".cgi")
            || !path.split('/').all(|p| {
                safe_segment(p)
                    && p.bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
            })
        {
            return Err(QbitError::InvalidResponse);
        }
        self.torrent_path = Some(format!("/webapi/{path}"));
        Ok(())
    }

    fn task_endpoint(&self) -> (&str, u32) {
        self.torrent_path
            .as_deref()
            .map_or((TASK_PATH, 1), |path| (path, 2))
    }

    async fn task_call(&self, method: &str, extra: &[(&str, String)]) -> Result<Value> {
        let (path, version) = self.task_endpoint();
        self.call(path, TASK_API, version, method, extra).await
    }

    pub(crate) async fn open_session(&mut self) -> Result<WireInfo> {
        self.login().await?;
        self.read_info().await
    }
    async fn read_info(&mut self) -> Result<WireInfo> {
        let info = self
            .call(INFO_PATH, "SYNO.DownloadStation.Info", 1, "getinfo", &[])
            .await?;
        let version = info
            .get("version_string")
            .and_then(Value::as_str)
            .filter(|v| !v.is_empty() && v.len() <= 64 && !v.chars().any(char::is_control))
            .ok_or(QbitError::InvalidResponse)?
            .to_owned();
        let config = self
            .call(INFO_PATH, "SYNO.DownloadStation.Info", 1, "getconfig", &[])
            .await?;
        let destination = config
            .get("default_destination")
            .and_then(Value::as_str)
            .map(|d| d.trim_matches('/').to_owned())
            .filter(|d| !d.is_empty() && d.len() <= 4096 && !d.chars().any(char::is_control))
            .ok_or(QbitError::UnsupportedFeature)?;
        self.root = destination.clone();
        Ok(WireInfo {
            version,
            default_dir: format!("/{destination}"),
            // A domain is a destination folder; nothing needs declaring.
            labels_supported: true,
        })
    }
    pub(crate) async fn upload(
        &self,
        destination: String,
        file_name: String,
        file: Vec<u8>,
    ) -> Result<Value> {
        self.upload_with_fields(destination, file_name, file, &[])
            .await
    }
    async fn upload_with_fields(
        &self,
        destination: String,
        file_name: String,
        file: Vec<u8>,
        extra: &[(&str, String)],
    ) -> Result<Value> {
        let (path, version) = self.task_endpoint();
        let mut fields = vec![
            ("api".to_owned(), TASK_API.to_owned()),
            ("version".to_owned(), version.to_string()),
            ("method".to_owned(), "create".to_owned()),
            ("destination".to_owned(), destination),
        ];
        if let Some(sid) = &self.sid {
            fields.push(("_sid".to_owned(), sid.clone()));
        }
        fields.extend(extra.iter().map(|(k, v)| ((*k).to_owned(), v.clone())));
        let response = self
            .operation
            .request(
                &format!("{}{path}", self.base),
                &[],
                &[],
                HttpRequestBody::Multipart {
                    fields,
                    file_name,
                    field_name: "file".to_owned(),
                    file,
                },
            )
            .await?;
        self.parse(response.status, &response.body)
    }
    /// One API call; returns the `data` member of a successful reply.
    async fn call(
        &self,
        path: &str,
        api: &str,
        version: u32,
        method: &str,
        extra: &[(&str, String)],
    ) -> Result<Value> {
        self.call_mapped(path, api, version, method, extra, task_error)
            .await
    }
    /// [`Self::call`] with the API's own mapping for error codes that are not session errors.
    async fn call_mapped(
        &self,
        path: &str,
        api: &str,
        version: u32,
        method: &str,
        extra: &[(&str, String)],
        classify: fn(i64) -> QbitError,
    ) -> Result<Value> {
        let mut form = vec![
            ("api".to_owned(), api.to_owned()),
            ("version".to_owned(), version.to_string()),
            ("method".to_owned(), method.to_owned()),
        ];
        if let Some(sid) = &self.sid {
            form.push(("_sid".to_owned(), sid.clone()));
        }
        form.extend(extra.iter().map(|(k, v)| ((*k).to_owned(), v.clone())));
        let response = self
            .operation
            .request(
                &format!("{}{path}", self.base),
                &[],
                &[],
                HttpRequestBody::Form(form),
            )
            .await?;
        self.parse_with(response.status, &response.body, classify)
    }
    fn parse(&self, status: u16, body: &[u8]) -> Result<Value> {
        self.parse_with(status, body, task_error)
    }
    fn parse_with(
        &self,
        status: u16,
        body: &[u8],
        classify: fn(i64) -> QbitError,
    ) -> Result<Value> {
        if matches!(status, 401 | 403) {
            return Err(HttpError::Authentication.into());
        }
        if !(200..300).contains(&status) {
            return Err(if status == 404 || status >= 500 {
                QbitError::Http(HttpError::Transport)
            } else {
                QbitError::InvalidResponse
            });
        }
        let mut value: Value =
            serde_json::from_slice(body).map_err(|_| QbitError::InvalidResponse)?;
        if value.get("success").and_then(Value::as_bool) == Some(true) {
            return Ok(value
                .get_mut("data")
                .map(Value::take)
                .unwrap_or(Value::Null));
        }
        let code = value
            .get("error")
            .and_then(|e| e.get("code"))
            .and_then(Value::as_i64)
            .ok_or(QbitError::InvalidResponse)?;
        Err(if SESSION_ERRORS.contains(&code) {
            HttpError::Authentication.into()
        } else {
            classify(code)
        })
    }
    async fn login(&mut self) -> Result<()> {
        let form = vec![
            ("api".to_owned(), "SYNO.API.Auth".to_owned()),
            ("version".to_owned(), "6".to_owned()),
            ("method".to_owned(), "login".to_owned()),
            ("account".to_owned(), self.username.clone()),
            ("passwd".to_owned(), self.password.clone()),
            ("session".to_owned(), SESSION.to_owned()),
            ("format".to_owned(), "sid".to_owned()),
        ];
        let response = self
            .operation
            .request(
                &format!("{}{AUTH_PATH}", self.base),
                &[],
                &[],
                HttpRequestBody::Form(form),
            )
            .await?;
        // Login failures (wrong account or password, a second factor, a disabled account) are
        // all answered with error codes 400-410 and mean the credentials cannot be used.
        let data = match self.parse(response.status, &response.body) {
            Err(QbitError::InvalidResponse) => return Err(HttpError::Authentication.into()),
            other => other?,
        };
        let sid = data
            .get("sid")
            .and_then(Value::as_str)
            .filter(|s| {
                !s.is_empty()
                    && s.len() <= MAX_SID_BYTES
                    && s.bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
            })
            .ok_or(QbitError::InvalidResponse)?;
        self.sid = Some(sid.to_owned());
        Ok(())
    }
    pub(crate) async fn task_rows(&mut self, require_complete: bool) -> Result<Vec<Value>> {
        let mut data = self
            .task_call(
                "list",
                &[
                    ("offset", "0".to_owned()),
                    ("limit", MAX_LISTED_TORRENTS.to_string()),
                    ("additional", "detail,transfer".to_owned()),
                ],
            )
            .await?;
        let total = data.get("total").and_then(Value::as_u64);
        let offset = data.get("offset");
        if require_complete && offset.is_some_and(|v| v.as_u64() != Some(0)) {
            return Err(QbitError::Unstable);
        }
        let rows = data
            .get_mut("tasks")
            .and_then(Value::as_array_mut)
            .ok_or(QbitError::InvalidResponse)?;
        if rows.len() > MAX_LISTED_TORRENTS || total.is_some_and(|n| n > MAX_LISTED_TORRENTS as u64)
        {
            return Err(HttpError::ResponseTooLarge.into());
        }
        // A truncated listing does not establish absence.
        if require_complete && total != Some(rows.len() as u64) {
            return Err(QbitError::Unstable);
        }
        Ok(std::mem::take(rows))
    }
    /// Remove one NZB task by its exact DSM id, keeping the downloaded data. The
    /// caller has already established ownership by submitted name and destination;
    /// the id here must be the one that listing returned, never a guessed value.
    pub(crate) async fn delete_nzb(&self, id: &str) -> Result<()> {
        if !safe_segment(id) {
            return Err(QbitError::InvalidRequest);
        }
        let (path, version) = self.task_endpoint();
        let data = self
            .call_mapped(
                path,
                TASK_API,
                version,
                "delete",
                &[
                    ("id", id.to_owned()),
                    ("force_complete", "false".to_owned()),
                ],
                delete_error,
            )
            .await?;
        let Some([result]) = data.as_array().map(Vec::as_slice) else {
            return Err(QbitError::MutationUnknown);
        };
        if result["id"].as_str() != Some(id) || result["error"].as_i64() != Some(0) {
            return Err(QbitError::MutationUnknown);
        }
        Ok(())
    }
    /// Verify DSM exposes `SYNO.FileStation.Delete` v2 before removing a task with `delete_files`.
    pub(crate) async fn check_file_delete(&self) -> Result<()> {
        let data = self
            .call(
                "/webapi/query.cgi",
                "SYNO.API.Info",
                1,
                "query",
                &[("query", DELETE_API.to_owned())],
            )
            .await?;
        let delete = data.get(DELETE_API).ok_or(QbitError::UnsupportedFeature)?;
        let min = delete["minVersion"]
            .as_u64()
            .ok_or(QbitError::InvalidResponse)?;
        let max = delete["maxVersion"]
            .as_u64()
            .ok_or(QbitError::InvalidResponse)?;
        if !(min..=max).contains(&u64::from(DELETE_API_VERSION)) {
            return Err(QbitError::UnsupportedFeature);
        }
        Ok(())
    }
    /// Remove only the private per-submission folder below the validated scope.
    pub(crate) async fn delete_destination(&self, parent: &str, token: &str) -> Result<()> {
        if !crate::providers::sabnzbd::hex_token(token)
            || !parent
                .strip_prefix('/')
                .is_some_and(|path| path.split('/').all(safe_segment))
        {
            return Err(QbitError::InvalidRequest);
        }
        let target = format!("{parent}/{token}");
        match self
            .call_mapped(
                ENTRY_PATH,
                DELETE_API,
                DELETE_API_VERSION,
                "delete",
                &[("path", target), ("recursive", "true".to_owned())],
                |code| {
                    if code == FILE_NOT_FOUND {
                        QbitError::NotFound
                    } else if FOLDER_API_UNAVAILABLE.contains(&code) {
                        QbitError::UnsupportedFeature
                    } else if FOLDER_DENIED.contains(&code) {
                        HttpError::Authentication.into()
                    } else {
                        QbitError::MutationUnknown
                    }
                },
            )
            .await
        {
            Ok(_) | Err(QbitError::NotFound) => Ok(()),
            Err(
                error
                @ (QbitError::UnsupportedFeature | QbitError::Http(HttpError::Authentication)),
            ) => Err(error),
            Err(_) => Err(QbitError::MutationUnknown),
        }
    }
    async fn tasks(&mut self) -> Result<Vec<(String, RawTorrent)>> {
        let rows = self.task_rows(true).await?;
        let mut out = Vec::new();
        let mut ids = BTreeSet::new();
        let mut hashes = BTreeSet::new();
        for row in &rows {
            if let Some(id) = row["id"].as_str()
                && !ids.insert(id)
            {
                return Err(QbitError::ScopeConflict);
            }
            if let Some((id, torrent)) = task(row, &self.root, &self.scopes)? {
                if !hashes.insert(torrent.hash.clone()) {
                    return Err(QbitError::ScopeConflict);
                }
                out.push((id, torrent));
            }
        }
        Ok(out)
    }

    async fn checked_task(&self, hash: &str, files: bool) -> Result<Value> {
        let (id, path) = self.observed.as_ref().ok_or(QbitError::NotFound)?;
        let fields = if files {
            "detail,transfer,file"
        } else {
            "detail,transfer"
        };
        let mut data = self
            .task_call(
                "getinfo",
                &[("id", id.clone()), ("additional", fields.into())],
            )
            .await?;
        let rows = data
            .get_mut("tasks")
            .and_then(Value::as_array_mut)
            .ok_or(QbitError::InvalidResponse)?;
        let [row] = rows.as_mut_slice() else {
            return Err(QbitError::ScopeConflict);
        };
        let (actual, torrent) =
            task(row, &self.root, &self.scopes)?.ok_or(QbitError::ScopeConflict)?;
        if &actual != id
            || torrent.hash != hash
            || &torrent.save_path != path
            || torrent.label.is_empty()
        {
            return Err(QbitError::ScopeConflict);
        }
        Ok(row.take())
    }
}

fn status_state(status: &str, size: u64, done: u64) -> RawState {
    match status {
        "hash_checking" | "extracting" | "finishing" => RawState::Checking,
        "waiting" | "filehosting_waiting" if size > 0 && done >= size => RawState::Seeding,
        "waiting" | "filehosting_waiting" | "preparing" => RawState::Queued,
        "paused" => RawState::Paused,
        "error" => RawState::Failed,
        "finished" | "seeding" => RawState::Seeding,
        "downloading" if size == 0 => RawState::Metadata,
        "downloading" => RawState::Downloading,
        _ => RawState::Unknown,
    }
}
/// `Some((task id, torrent))` for BitTorrent tasks whose hash can be determined.
fn task(
    row: &Value,
    root: &str,
    scopes: &[(String, Option<String>)],
) -> Result<Option<(String, RawTorrent)>> {
    // NZB destinations also end in a 40-digit hex marker. Only BT tasks own torrent hashes.
    if !row["type"]
        .as_str()
        .is_some_and(|kind| kind.eq_ignore_ascii_case("bt"))
    {
        return Ok(None);
    }
    let text = |v: Option<&Value>, limit: usize| -> Result<String> {
        let s = v
            .and_then(Value::as_str)
            .ok_or(QbitError::InvalidResponse)?;
        if s.len() > limit || s.chars().any(char::is_control) {
            return Err(QbitError::InvalidResponse);
        }
        Ok(s.to_owned())
    };
    let id = text(row.get("id"), 128)?;
    // The control APIs accept comma-separated lists. Only a single opaque ID is valid here.
    if id.is_empty()
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
    {
        return Err(QbitError::InvalidResponse);
    }
    let title = text(row.get("title"), 1024)?;
    let status = text(row.get("status"), 64)?;
    let detail = row.get("additional").and_then(|a| a.get("detail"));
    let raw = text(detail.and_then(|d| d.get("destination")), 4096)?;
    let destination = raw.strip_prefix('/').unwrap_or(&raw);
    let uri = detail
        .and_then(|d| d.get("uri"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let source = uri
        .strip_prefix("hrrdarr-")
        .and_then(|s| s.strip_suffix(".torrent"))
        .filter(|hash| valid_hash(hash))
        .map(str::to_owned)
        .or_else(|| magnet_hashes(uri).ok()?.into_iter().find(|s| valid_hash(s)));
    let custom_folder = scopes.iter().find_map(|(label, custom)| {
        let dir = custom.as_deref()?;
        let tail = destination.strip_prefix(dir)?.strip_prefix('/')?;
        valid_hash(tail).then_some((label.as_str(), tail))
    });
    let folder = custom_folder.or_else(|| {
        destination
            .strip_prefix(root)
            .and_then(|s| s.strip_prefix('/'))
            .and_then(|s| s.split_once('/'))
            .filter(|(label, hash)| {
                safe_segment(label)
                    && valid_hash(hash)
                    && !scopes
                        .iter()
                        .any(|(cat, custom)| cat == label && custom.is_some())
            })
    });
    let (label, hash) = match (folder, source) {
        (Some((label, expected)), Some(hash)) => {
            if expected != hash || label.bytes().any(|b| b.is_ascii_uppercase()) {
                return Err(QbitError::ScopeConflict);
            }
            (label.to_owned(), hash)
        }
        // An unmarked legacy upload, or a task moved out of scope, prevents duplicate
        // submission but cannot grant import or control authority.
        (Some((_, hash)), None) => (String::new(), hash.to_owned()),
        (None, Some(hash)) => (String::new(), hash),
        (None, None) => return Ok(None),
    };
    let size = bytes(row.get("size"))?;
    let transfer = row.get("additional").and_then(|a| a.get("transfer"));
    let number = |key: &str| bytes(transfer.and_then(|t| t.get(key)));
    let done = number("size_downloaded")?;
    let uploaded = number("size_uploaded")?;
    let (download_rate, upload_rate) = (number("speed_download")?, number("speed_upload")?);
    Ok(Some((
        id,
        RawTorrent {
            hash,
            name: title,
            label,
            save_path: format!("/{destination}"),
            size_bytes: size,
            downloaded_bytes: if size > 0 { done.min(size) } else { 0 },
            state: status_state(&status, size, done),
            download_rate,
            upload_rate,
            eta_seconds: (download_rate > 0 && size > done).then(|| (size - done) / download_rate),
            ratio: if done > 0 {
                uploaded as f64 / done as f64
            } else {
                0.0
            },
            seeding_seconds: None,
        },
    )))
}
/// A byte count or rate as Download Station reports it: its API guide types these as strings,
/// while some builds send JSON numbers. A missing field is zero; a present value that is neither
/// a number nor a plain decimal string is a malformed response, never a silent zero.
pub(crate) fn bytes(value: Option<&Value>) -> Result<u64> {
    match value {
        None | Some(Value::Null) => Ok(0),
        Some(Value::Number(n)) => n.as_u64().ok_or(QbitError::InvalidResponse),
        Some(Value::String(s)) if !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()) => {
            s.parse().map_err(|_| QbitError::InvalidResponse)
        }
        Some(_) => Err(QbitError::InvalidResponse),
    }
}

impl Wire for DownloadStationWire<'_, '_> {
    fn nested_directory(&self) -> bool {
        true
    }
    fn redact(&self, mut value: String) -> String {
        for secret in [
            Some(&self.username),
            Some(&self.password),
            self.sid.as_ref(),
        ]
        .into_iter()
        .flatten()
        .filter(|s| !s.is_empty())
        {
            value = value.replace(secret.as_str(), "[redacted]");
        }
        value
    }
    async fn connect(&mut self) -> Result<WireInfo> {
        self.login().await?;
        self.discover_torrents().await?;
        let info = self.read_info().await?;
        if !self.root.split('/').all(safe_segment) {
            return Err(QbitError::InvalidRequest);
        }
        let parents: Vec<String> = self
            .scopes
            .iter()
            .map(|(label, custom)| {
                custom
                    .clone()
                    .unwrap_or_else(|| format!("{}/{label}", self.root))
            })
            .collect();
        for (i, a) in parents.iter().enumerate() {
            if !a.split('/').all(safe_segment) {
                return Err(QbitError::InvalidRequest);
            }
            for b in &parents[i + 1..] {
                if crate::providers::usenet_downloadstation::overlap(a, b) {
                    return Err(QbitError::ScopeConflict);
                }
            }
        }
        self.tasks().await?;
        Ok(info)
    }
    fn output_root(
        &self,
        default_dir: String,
        scope: &crate::providers::TorrentLabelScope,
    ) -> String {
        scope
            .directory
            .as_deref()
            .map(|dir| format!("/{}", dir.trim_matches('/')))
            .unwrap_or_else(|| format!("{default_dir}/{}", scope.category))
    }
    async fn list(&mut self, _label: Option<&str>) -> Result<Vec<RawTorrent>> {
        Ok(self.tasks().await?.into_iter().map(|(_, t)| t).collect())
    }
    async fn get(&mut self, hash: &str) -> Result<Option<RawTorrent>> {
        let Some((id, torrent)) = self
            .tasks()
            .await?
            .into_iter()
            .find(|(_, t)| t.hash == hash)
        else {
            return Ok(None);
        };
        if self
            .observed
            .as_ref()
            .is_some_and(|(prior, path)| prior != &id || path != &torrent.save_path)
        {
            return Err(QbitError::ScopeConflict);
        }
        self.observed = Some((id, torrent.save_path.clone()));
        Ok(Some(torrent))
    }
    async fn files(&mut self, hash: &str) -> Result<Vec<RawFile>> {
        let row = self.checked_task(hash, true).await?;
        let files = row["additional"]["file"]
            .as_array()
            .ok_or(QbitError::InvalidResponse)?;
        if files.len() > MAX_FILES {
            return Err(QbitError::InvalidResponse);
        }
        files
            .iter()
            .map(|f| {
                let path = f
                    .get("filename")
                    .and_then(Value::as_str)
                    .filter(|p| p.len() <= 4096 && !p.chars().any(char::is_control))
                    .ok_or(QbitError::InvalidResponse)?
                    .to_owned();
                let size = bytes(f.get("size"))?;
                let done = bytes(f.get("size_downloaded"))?;
                Ok(RawFile {
                    path,
                    size_bytes: size,
                    downloaded_bytes: done.min(size),
                    wanted: f.get("priority").and_then(Value::as_str) != Some("skip"),
                })
            })
            .collect()
    }
    async fn ensure_label(&mut self, _label: &str) -> Result<()> {
        Ok(())
    }
    /// Creates `<default destination>/<label>/<info hash>` (and any missing parent) so the task
    /// can name it. `force_parent` makes an existing folder a success, so repeating this after
    /// an ambiguous attempt is harmless and never touches a sibling folder.
    async fn prepare_destination(&mut self, label: &str, hash: &str) -> Result<()> {
        if !safe_segment(label) {
            return Err(QbitError::InvalidRequest);
        }
        let parent = self.domain_parent(label);
        self.create_task_folder(format!("/{parent}"), hash).await
    }
    async fn add(&mut self, request: &AddRequest<'_>) -> Result<AddReply> {
        let parent = self.domain_parent(request.label);
        let destination = format!("{parent}/{}", request.hash);
        let mut seed_fields = Vec::new();
        if let Some(ratio) = request.ratio_limit {
            let percent = (ratio * 100.0).round() as u64;
            seed_fields.push(("seeding_ratio", percent.to_string()));
        }
        if let Some(minutes) = request.seeding_minutes {
            seed_fields.push(("seeding_interval", minutes.to_string()));
        }
        let data = match request.source {
            AddSource::Magnet(uri) => {
                let mut params = vec![("uri", uri.clone()), ("destination", destination)];
                params.extend(seed_fields);
                self.task_call("create", &params).await?
            }
            AddSource::Torrent { bytes, .. } => {
                self.upload_with_fields(
                    destination,
                    format!("hrrdarr-{}.torrent", request.hash),
                    bytes.clone(),
                    &seed_fields,
                )
                .await?
            }
            AddSource::Url(_) => return Err(QbitError::InvalidRequest),
        };
        let created = match data.get("task_id") {
            None => None,
            Some(Value::String(id)) => Some(id.as_str()),
            Some(Value::Array(ids)) if ids.len() == 1 => {
                Some(ids[0].as_str().ok_or(QbitError::MutationUnknown)?)
            }
            _ => return Err(QbitError::MutationUnknown),
        };
        // Creation is asynchronous. Confirm the exact task before any post-add pause.
        for attempt in 0..VISIBLE_ATTEMPTS {
            if attempt > 0 {
                tokio::time::sleep(VISIBLE_INTERVAL).await;
            }
            if let Some(torrent) = self.get(request.hash).await? {
                let (id, _) = self.observed.as_ref().ok_or(QbitError::MutationUnknown)?;
                if torrent.label != request.label || created.is_some_and(|expected| expected != id)
                {
                    return Err(QbitError::MutationUnknown);
                }
                if request.paused && torrent.state != RawState::Paused {
                    self.control(request.hash, &Control::Pause)
                        .await
                        .map_err(|_| QbitError::MutationUnknown)?;
                }
                return Ok(AddReply::Added);
            }
        }
        Err(QbitError::MutationUnknown)
    }
    async fn control(&mut self, hash: &str, action: &Control) -> Result<()> {
        let method = match action {
            Control::Pause => "pause",
            Control::Resume => "resume",
            Control::Remove {
                delete_files: false,
            } => "delete",
            _ => return Err(QbitError::UnsupportedFeature),
        };
        self.checked_task(hash, false).await?;
        let (id, _) = self.observed.as_ref().ok_or(QbitError::NotFound)?;
        let mut params = vec![("id", id.clone())];
        if method == "delete" {
            params.push(("force_complete", "false".to_owned()));
        }
        let data = self.task_call(method, &params).await?;
        let Some([result]) = data.as_array().map(Vec::as_slice) else {
            return Err(QbitError::MutationUnknown);
        };
        if result["id"].as_str() != Some(id.as_str()) || result["error"].as_i64() != Some(0) {
            return Err(QbitError::MutationUnknown);
        }
        Ok(())
    }
    async fn finish(&mut self) {
        if self.sid.is_some() {
            // Best effort: an unreachable NAS leaves the session to expire on its own.
            let _ = self
                .call(
                    AUTH_PATH,
                    "SYNO.API.Auth",
                    1,
                    "logout",
                    &[("session", SESSION.to_owned())],
                )
                .await;
            self.sid = None;
        }
    }
}
