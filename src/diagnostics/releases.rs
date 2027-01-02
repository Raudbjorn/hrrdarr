//! Local release checks and explicit, version-bound installation requests.
//! Only the operator's deployment configuration can select the source or key.
mod schedule;
mod stage;
mod web;
use super::{Error, VERSION, invalid, no_query};
use crate::lifecycle::{Control, ReleaseInstallation};
use axum::{
    Extension, Json, Router,
    extract::{DefaultBodyLimit, RawQuery, State, rejection::JsonRejection},
    http::StatusCode,
    routing::{get, post},
};
use ring::{digest, signature};
use rustix::fs::{self, AtFlags, FileType, Mode, OFlags};
use serde::{Deserialize, Serialize};
use std::{
    env,
    fs::File,
    io::Read,
    path::{Component, Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio::sync::watch;
use uuid::Uuid;
pub use web::with_web_ui;
use web::{validate_web, vite_asset};

pub(crate) const INTERVAL: Duration = Duration::from_secs(6 * 60 * 60);
const HISTORY: usize = 32;
const MANIFEST_LIMIT: u64 = 16 * 1024;
const ARTIFACT_LIMIT: u64 = 512 * 1024 * 1024;
const BAD_CONFIGURATION: &str = "Configure a dedicated absolute release directory, a stable or preview channel and an Ed25519 public key.";
const BAD_DIRECTORY: &str =
    "Use a separate release directory outside the application and database directories.";
const BAD_SIGNATURE: &str = "Release signature verification failed.";
type Checked<T> = Result<T, &'static str>;

#[derive(Clone, Serialize, ts_rs::TS)]
pub struct ReleaseChecks {
    #[serde(skip)]
    wake: Option<tokio::time::Instant>,
    channel: Option<String>,
    target: String,
    unsupported: Option<&'static str>,
    checking: bool,
    history: Vec<ReleaseCheck>,
    install_unavailable: Option<&'static str>,
    installations: Vec<ReleaseInstallation>,
}

#[derive(Clone, Serialize, ts_rs::TS)]
struct ReleaseCheck {
    checked_at: i64,
    manual: bool,
    result: ReleaseCheckResult,
    #[serde(skip)]
    manifest: Option<Arc<Manifest>>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
pub struct ReleaseChanges {
    #[serde(default)]
    pub new: Vec<String>,
    #[serde(default)]
    pub fixed: Vec<String>,
}

impl ReleaseChanges {
    fn validate(&self) -> bool {
        const MAX_ITEMS: usize = 64;
        const MAX_CHARS: usize = 512;
        [&self.new, &self.fixed].iter().all(|items| {
            items.len() <= MAX_ITEMS
                && items.iter().all(|line| {
                    let trimmed = line.trim();
                    !trimmed.is_empty()
                        && trimmed.chars().count() <= MAX_CHARS
                        && !line.chars().any(char::is_control)
                })
        })
    }

    fn is_empty(&self) -> bool {
        self.new.is_empty() && self.fixed.is_empty()
    }
}

#[derive(Clone, Serialize, ts_rs::TS)]
#[serde(tag = "state", rename_all = "snake_case")]
enum ReleaseCheckResult {
    Available {
        version: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        changes: Option<ReleaseChanges>,
    },
    Current,
    Failed {
        reason: &'static str,
    },
}

pub(crate) struct Source {
    directory: PathBuf,
    database: PathBuf,
    channel: String,
    key: [u8; 32],
}

fn platform() -> String {
    if cfg!(all(target_os = "linux", target_env = "gnu")) {
        format!("{}-unknown-linux-gnu", env::consts::ARCH)
    } else {
        "unsupported".into()
    }
}

impl Source {
    fn configured(database: Option<&Path>, channel: &str) -> Checked<Self> {
        let directory = env::var_os("HRRDARR_UPDATE_DIRECTORY")
            .map(PathBuf::from)
            .ok_or("No local release source configured.")?;
        let key = env::var("HRRDARR_UPDATE_PUBLIC_KEY").map_err(|_| BAD_CONFIGURATION)?;
        if platform() == "unsupported" {
            return Err("Release checks require a GNU/Linux deployment.");
        }
        if !matches!(channel, "stable" | "preview") || !directory.is_absolute() {
            return Err(BAD_CONFIGURATION);
        }
        Ok(Self {
            directory,
            database: database
                .ok_or("Release checks require a local database.")?
                .to_path_buf(),
            channel: channel.into(),
            key: hex32(&key).ok_or(BAD_CONFIGURATION)?,
        })
    }

    fn open_directory(&self) -> Checked<File> {
        let path = &self.directory;
        for file in [
            env::current_exe().map_err(|_| BAD_DIRECTORY)?,
            self.database.canonicalize().map_err(|_| BAD_DIRECTORY)?,
        ] {
            let parent = file.parent().ok_or(BAD_DIRECTORY)?;
            if path.starts_with(parent) || parent.starts_with(path) {
                return Err(BAD_DIRECTORY);
            }
        }
        // Walk the entire absolute path via pinned directories. A swapped
        // symlink in any component must never redirect the check.
        let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW;
        let mut dir = fs::open("/", flags, Mode::empty()).map_err(|_| BAD_DIRECTORY)?;
        for part in path.components() {
            match part {
                Component::RootDir => continue,
                Component::Normal(name) => {
                    dir =
                        fs::openat(&dir, name, flags, Mode::empty()).map_err(|_| BAD_DIRECTORY)?;
                }
                _ => return Err(BAD_DIRECTORY),
            }
        }
        Ok(dir.into())
    }

    fn manifest(&self, dir: &File) -> Checked<Manifest> {
        let input = read_small(dir, "manifest.json", MANIFEST_LIMIT)
            .ok_or("Cannot read a bounded release manifest.")?;
        let sig = read_small(dir, "manifest.sig", 64).ok_or(BAD_SIGNATURE)?;
        signature::UnparsedPublicKey::new(&signature::ED25519, self.key)
            .verify(&input, &sig)
            .map_err(|_| BAD_SIGNATURE)?;
        // Serde also accepts a positional array for a derived struct. The
        // signed contract is a named JSON object, including for future fields.
        if input.iter().find(|b| !b.is_ascii_whitespace()) != Some(&b'{') {
            return Err("Invalid release manifest.");
        }
        let manifest: Manifest =
            serde_json::from_slice(&input).map_err(|_| "Invalid release manifest.")?;
        if let Some(changes) = &manifest.changes
            && !changes.validate()
        {
            return Err("Invalid release manifest.");
        }
        if manifest.product != "hrrdarr" || manifest.format != 1 {
            return Err("Unsupported release manifest.");
        }
        if manifest.channel != self.channel {
            return Err("Release channel mismatch.");
        }
        if manifest.target != platform() {
            return Err("Release platform mismatch.");
        }
        let version = numeric(&manifest.version).ok_or("Invalid release version.")?;
        let running = numeric(VERSION).ok_or("Invalid installed version.")?;
        if version < running {
            return Err("Downgrade rejected.");
        }
        Ok(manifest)
    }

    fn verify(&self) -> Checked<Manifest> {
        let dir = self.open_directory()?;
        let manifest = self.manifest(&dir)?;
        if !matches_digest(&dir, "hrrdarr", &manifest.binary_sha256) {
            return Err("Binary missing, unsafe or digest mismatch.");
        }
        if !matches_digest(&dir, "web.tar.gz", &manifest.web_sha256) {
            return Err("Browser bundle missing, unsafe or digest mismatch.");
        }
        Ok(manifest)
    }

    pub(crate) fn separate(&self, app: &Path) -> Checked<()> {
        if app.starts_with(&self.directory) || self.directory.starts_with(app) {
            return Err(BAD_DIRECTORY);
        }
        self.open_directory().map(|_| ())
    }
}

pub(crate) struct Package {
    source: Arc<Source>,
    manifest: Arc<Manifest>,
}

impl Package {
    pub(crate) fn version(&self) -> &str {
        &self.manifest.version
    }

    pub(crate) fn stage(&self, app: &Path, destination: &Path) -> Checked<()> {
        self.source.separate(app)?;
        let dir = self.source.open_directory()?;
        if self.source.manifest(&dir)? != *self.manifest || self.version() == VERSION {
            return Err("The checked release has changed.");
        }
        self.source.stage(destination, &self.manifest)
    }
}

#[derive(Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Manifest {
    product: String,
    format: u8,
    channel: String,
    target: String,
    version: String,
    binary_sha256: String,
    web_sha256: String,
    #[serde(default)]
    changes: Option<ReleaseChanges>,
}

fn hex32(value: &str) -> Option<[u8; 32]> {
    if value.len() != 64 || !value.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let mut out = [0; 32];
    for (i, byte) in out.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&value[2 * i..2 * i + 2], 16).ok()?;
    }
    Some(out)
}

pub(crate) fn numeric(value: &str) -> Option<[u64; 3]> {
    let mut parts = value.split('.');
    let mut out = [0; 3];
    for part in &mut out {
        let piece = parts.next()?;
        *part = piece.parse().ok()?;
        if part.to_string() != piece {
            return None;
        }
    }
    parts.next().is_none().then_some(out)
}

fn file(dir: &File, name: &str, limit: u64) -> Option<File> {
    let before = fs::statat(dir, name, AtFlags::SYMLINK_NOFOLLOW).ok()?;
    if FileType::from_raw_mode(before.st_mode) != FileType::RegularFile || before.st_nlink != 1 {
        return None;
    }
    let fd = fs::openat(
        dir,
        name,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::NOCTTY | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .ok()?;
    let after = fs::fstat(&fd).ok()?;
    (after.st_dev == before.st_dev
        && after.st_ino == before.st_ino
        && after.st_nlink == 1
        && FileType::from_raw_mode(after.st_mode) == FileType::RegularFile
        && (1..=limit).contains(&(after.st_size as u64)))
    .then(|| fd.into())
}

fn read_small(dir: &File, name: &str, limit: u64) -> Option<Vec<u8>> {
    let mut bytes = Vec::new();
    file(dir, name, limit)?
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    (bytes.len() as u64 <= limit).then_some(bytes)
}

fn matches_digest(dir: &File, name: &str, expected: &str) -> bool {
    let Some(expected) = hex32(expected) else {
        return false;
    };
    let Some(file) = file(dir, name, ARTIFACT_LIMIT) else {
        return false;
    };
    let mut hash = digest::Context::new(&digest::SHA256);
    let mut input = file.take(ARTIFACT_LIMIT + 1);
    let mut buffer = [0; 64 * 1024];
    loop {
        match input.read(&mut buffer) {
            Ok(0) => {
                return (1..=ARTIFACT_LIMIT).contains(&input.limit())
                    && hash.finish().as_ref() == expected;
            }
            Ok(n) => hash.update(&buffer[..n]),
            Err(_) => return false,
        }
    }
}

pub(crate) struct Checker {
    source: Option<Arc<Source>>,
    report: watch::Sender<ReleaseChecks>,
    db: std::sync::Weak<crate::db::Database>,
}

impl Checker {
    async fn start(
        config: Checked<Source>,
        db: &Arc<crate::db::Database>,
    ) -> Result<Arc<Self>, crate::db::Error> {
        let report = watch::Sender::new(ReleaseChecks {
            wake: None,
            channel: config.as_ref().ok().map(|source| source.channel.clone()),
            target: platform(),
            unsupported: config.as_ref().err().copied(),
            checking: false,
            history: Vec::new(),
            installations: Vec::new(),
            install_unavailable: Some(
                "Installation requires --supervise, an installed loopback UI and separate application and data directories owned by the service.",
            ),
        });
        let checker = Arc::new(Self {
            source: config.ok().map(Arc::new),
            db: Arc::downgrade(db),
            report,
        });
        if checker.enabled() {
            checker.activate(db).await?;
        }
        Ok(checker)
    }

    // The reservation must commit before any file is opened.
    pub(crate) fn launch(self: &Arc<Self>, id: Uuid, manual: bool, previous: Option<i64>) {
        let Some(source) = self.source.clone() else {
            return;
        };
        self.report.send_modify(|report| {
            report.checking = true;
            report.wake = None;
        });
        let checker = self.clone();
        tokio::spawn(async move {
            let (result, manifest) = match tokio::task::spawn_blocking(move || source.verify())
                .await
                .unwrap_or(Err("Release check interrupted."))
            {
                Ok(manifest) if manifest.version == VERSION => (ReleaseCheckResult::Current, None),
                Ok(manifest) => {
                    let changes = manifest.changes.clone().filter(|entry| !entry.is_empty());
                    (
                        ReleaseCheckResult::Available {
                            version: manifest.version.clone(),
                            changes,
                        },
                        Some(Arc::new(manifest)),
                    )
                }
                Err(reason) => (ReleaseCheckResult::Failed { reason }, None),
            };
            let state = match result {
                ReleaseCheckResult::Current => "current",
                ReleaseCheckResult::Available { .. } => "available",
                ReleaseCheckResult::Failed { .. } => "failed",
            };
            if let Some(db) = checker.db.upgrade()
                && !matches!(result, ReleaseCheckResult::Failed { .. })
                && crate::health::deployment::release_checked(
                    &db,
                    matches!(result, ReleaseCheckResult::Available { .. }),
                )
                .await
                .is_err()
            {
                eprintln!("event=release_health_invalidation_failed");
            }
            let checked_at = chrono::Utc::now().timestamp();
            let due = previous
                .filter(|&deadline| deadline > checked_at)
                .unwrap_or(checked_at + INTERVAL.as_secs() as i64);
            // A storage outage must not strand the active reservation until restart.
            while checker.settle(id, &result, checked_at, due).await.is_err() {
                if checker.db.strong_count() == 0 {
                    return;
                }
                eprintln!("event=release_check_storage_failed");
                tokio::time::sleep(Duration::from_secs(60)).await;
            }
            checker.report.send_modify(|report| {
                report.checking = false;
                report.wake = Some(schedule::wake(chrono::Utc::now().timestamp(), due));
                report.history.insert(
                    0,
                    ReleaseCheck {
                        checked_at,
                        manual,
                        result,
                        manifest,
                    },
                );
                report.history.truncate(HISTORY);
            });
            println!("event=release_check state={state} manual={manual}");
            if let Some(db) = checker.db.upgrade()
                && let Some(store) = db.log_store()
            {
                let lvl = if state == "failed" {
                    crate::logging::LogLevel::Warn
                } else {
                    crate::logging::LogLevel::Info
                };
                store.record_update(
                    lvl,
                    &format!("Release check completed state={state} manual={manual}"),
                );
            }
            tracing::info!(
                target: "hrrdarr::worker",
                method = "release_check",
                state,
                manual,
                "release check completed"
            );
        });
    }
    pub(crate) fn enabled(&self) -> bool {
        self.source.is_some()
    }
}

pub(crate) async fn mount(
    app: Router,
    database: &Arc<crate::db::Database>,
    channel: &str,
) -> Result<Router, crate::db::Error> {
    let checker =
        Checker::start(Source::configured(database.local_path(), channel), database).await?;
    let routes = Router::new()
        .route("/api/v1/system/updates/check", get(read).post(check))
        .route("/api/v1/system/updates/install", post(install))
        .layer(DefaultBodyLimit::max(1024))
        .with_state(checker.clone());
    Ok(app.merge(routes).layer(Extension(checker)))
}

pub(super) async fn installable(
    checker: Option<Extension<Arc<Checker>>>,
    control: Option<Extension<Control>>,
) -> bool {
    let (Some(Extension(checker)), Some(Extension(control))) = (checker, control) else {
        return false;
    };
    {
        let report = checker.report.borrow();
        if report.checking || report.history.first().is_none_or(|c| c.manifest.is_none()) {
            return false;
        }
    }
    let (Some(source), Some(launcher)) = (checker.source.clone(), control.launcher()) else {
        return false;
    };
    tokio::task::spawn_blocking(move || launcher.available(&source).is_ok())
        .await
        .unwrap_or(false)
}

async fn report(
    checker: &Checker,
    control: Option<Extension<Control>>,
) -> Result<ReleaseChecks, Error> {
    let mut report = checker.report.borrow().clone();
    if let Some(Extension(control)) = control
        && let Some(launcher) = control.launcher()
    {
        let source = checker.source.clone();
        let (history, unavailable) = tokio::task::spawn_blocking(move || {
            let history = launcher.history()?;
            let unavailable = source
                .as_ref()
                .and_then(|source| launcher.available(source).err());
            Ok::<_, std::io::Error>((history, unavailable))
        })
        .await
        .map_err(|_| super::unavailable())?
        .map_err(|_| super::unavailable())?;
        report.installations = history;
        report.install_unavailable = report.unsupported.or(unavailable);
    }
    Ok(report)
}

fn refusal(status: StatusCode) -> (StatusCode, Json<crate::api::ApiErrorEnvelope>) {
    let (code, message) = match status {
        StatusCode::FORBIDDEN => (
            "operator_required",
            "Sign in as an administrator to install an update.",
        ),
        StatusCode::BAD_REQUEST => (
            "invalid_update_request",
            "Confirm only the checked release version.",
        ),
        StatusCode::CONFLICT => (
            "release_unavailable",
            "Check the release, launcher, folder permissions and pending restores before retrying.",
        ),
        _ => (
            "installation_unavailable",
            "Cannot start installation. Check the supervisor and refresh update status.",
        ),
    };
    (
        status,
        Json(crate::api::ApiErrorEnvelope::new(code, message)),
    )
}

async fn install(
    State(checker): State<Arc<Checker>>,
    operator: Option<Extension<crate::import_lists::cleanup::AuthenticatedOperator>>,
    control: Option<Extension<Control>>,
    raw: RawQuery,
    body: Result<Json<serde_json::Map<String, serde_json::Value>>, JsonRejection>,
) -> Result<(StatusCode, Json<bool>), (StatusCode, Json<crate::api::ApiErrorEnvelope>)> {
    if operator.is_none() {
        return Err(refusal(StatusCode::FORBIDDEN));
    }
    let bad = || refusal(StatusCode::BAD_REQUEST);
    no_query(raw).map_err(|_| bad())?;
    let input = body.map_err(|_| bad())?.0;
    let version = input
        .get("version")
        .and_then(|v| v.as_str())
        .filter(|v| input.len() == 1 && numeric(v).is_some())
        .ok_or_else(bad)?;
    let conflict = || refusal(StatusCode::CONFLICT);
    let control = control.ok_or_else(conflict)?.0;
    let source = checker.source.clone().ok_or_else(conflict)?;
    let db = checker
        .db
        .upgrade()
        .ok_or_else(|| refusal(StatusCode::SERVICE_UNAVAILABLE))?;
    control
        .check_target(&db, source.clone())
        .await
        .map_err(|_| conflict())?;
    let manifest = {
        let report = checker.report.borrow();
        if report.checking {
            return Err(conflict());
        }
        report
            .history
            .first()
            .and_then(|check| check.manifest.clone())
            .filter(|m| m.version == version)
            .ok_or_else(conflict)?
    };
    let status = control.install(Package { source, manifest }).await;
    if !status.is_success() {
        return Err(refusal(status));
    }
    Ok((StatusCode::ACCEPTED, Json(true)))
}

async fn read(
    State(checker): State<Arc<Checker>>,
    control: Option<Extension<Control>>,
    raw: RawQuery,
) -> Result<Json<ReleaseChecks>, Error> {
    no_query(raw)?;
    Ok(Json(report(&checker, control).await?))
}

async fn check(
    State(checker): State<Arc<Checker>>,
    control: Option<Extension<Control>>,
    raw: RawQuery,
    body: Result<Json<serde_json::Map<String, serde_json::Value>>, JsonRejection>,
) -> Result<(StatusCode, Json<ReleaseChecks>), Error> {
    no_query(raw)?;
    if !body.map_err(|_| invalid())?.is_empty() {
        return Err(invalid());
    }
    if checker.source.is_none() {
        return Ok((StatusCode::OK, Json(report(&checker, control).await?)));
    }
    checker
        .request(true)
        .await
        .map_err(|_| super::unavailable())?;
    Ok((StatusCode::ACCEPTED, Json(report(&checker, control).await?)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::time::advance;

    fn invalid_source() -> Source {
        Source {
            directory: PathBuf::from("/"),
            database: env::current_exe().unwrap(),
            channel: "stable".into(),
            key: [0; 32],
        }
    }

    #[tokio::test(start_paused = true)]
    async fn scheduled_checks_repeat_after_six_hours_and_share_the_manual_slot() {
        // A deliberately unusable directory makes every attempt terminate
        // without reading a package, including the periodic retry.
        let root = env::temp_dir().join(format!("release-clock-{}", Uuid::new_v4()));
        std::fs::create_dir(&root).unwrap();
        let path = root.join("db");
        let db = Arc::new(crate::db::Database::open_local(&path).await.unwrap());
        let checker = Checker::start(Ok(invalid_source()), &db).await.unwrap();
        let mut updates = checker.report.subscribe();
        updates.wait_for(|s| s.history.len() == 1).await.unwrap();
        advance(INTERVAL - Duration::from_secs(1)).await;
        assert_eq!(updates.borrow().history.len(), 1);
        advance(Duration::from_secs(1)).await;
        updates.wait_for(|s| s.history.len() == 2).await.unwrap();
        checker.request(true).await.unwrap();
        checker.request(true).await.unwrap();
        updates.wait_for(|s| !s.checking).await.unwrap();
        let state = updates.borrow();
        assert_eq!(state.history.len(), 3);
        assert!(state.history[0].manual);
        assert!(!state.history[1].manual);
        assert!(state.history.iter().all(|v| matches!(
            v.result,
            ReleaseCheckResult::Failed {
                reason: BAD_DIRECTORY
            }
        )));
        drop(state);
        drop(updates);
        drop(checker);
        // Restart revalidates files for installation, but keeps a future deadline and
        // records the interrupted attempt independently of the new verification.
        let due = chrono::Utc::now().timestamp() + 3600;
        let interrupted = Uuid::new_v4().to_string();
        {
            let c = db.connect().await.unwrap();
            c.execute("UPDATE release_check_runs SET next_run_at=?", [due])
                .await
                .unwrap();
            // The next interruption evicts the last settled deadline at the 32-row limit.
            c.execute(
                "WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<31)
                 INSERT INTO release_check_runs(id,status,started_at,completed_at,priority)
                 SELECT printf('%036d',i),'failed',1,2,0 FROM n",
                (),
            )
            .await
            .unwrap();
            c.execute(
                "INSERT INTO release_check_runs(id,started_at,priority) VALUES(?,1,1)",
                [interrupted.clone()],
            )
            .await
            .unwrap();
        }
        drop(db);
        let db = Arc::new(crate::db::Database::open_local(&path).await.unwrap());
        let checker = Checker::start(Ok(invalid_source()), &db).await.unwrap();
        let mut updates = checker.report.subscribe();
        updates.wait_for(|s| s.history.len() == 1).await.unwrap();
        let c = db.connect().await.unwrap();
        let row=c.query("SELECT status,detail,next_run_at,(SELECT next_run_at FROM release_check_runs ORDER BY rowid DESC LIMIT 1),
            (SELECT count(*) FROM release_check_runs)
            FROM release_check_runs WHERE id=?",[interrupted]).await.unwrap().next().await.unwrap().unwrap();
        assert_eq!(row.get::<String>(0).unwrap(), "failed");
        assert_eq!(row.get::<String>(1).unwrap(), "Release check interrupted.");
        assert_eq!(row.get::<i64>(2).unwrap(), due);
        assert_eq!(row.get::<i64>(3).unwrap(), due);
        assert_eq!(row.get::<i64>(4).unwrap(), 32);
        drop(c);
        drop(checker);
        drop(db);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn reject_nested_release_source_and_noncanonical_input() {
        let mut source = invalid_source();
        source.directory = source.database.parent().unwrap().to_owned();
        assert_eq!(source.open_directory().unwrap_err(), BAD_DIRECTORY);
        source.directory.push("releases");
        assert_eq!(source.open_directory().unwrap_err(), BAD_DIRECTORY);
        assert!(numeric("1.+2.3").is_none());
        assert!(numeric("1.2.3.4").is_none());
        assert!(numeric("1.10.0") > numeric("1.9.1"));
        assert!(hex32(&"+f".repeat(32)).is_none());
    }

    #[test]
    fn release_changes_validate_bounds_and_deserialize_in_manifest() {
        let valid = ReleaseChanges {
            new: vec!["Added rotated log file browser".into()],
            fixed: vec!["Fixed Quality Profile display order".into()],
        };
        assert!(valid.validate());

        let blank = ReleaseChanges {
            new: vec!["   ".into()],
            fixed: vec![],
        };
        assert!(!blank.validate());

        let control = ReleaseChanges {
            new: vec![],
            fixed: vec!["line\nbreak".into()],
        };
        assert!(!control.validate());

        let too_many = ReleaseChanges {
            new: (0..65).map(|i| format!("item {i}")).collect(),
            fixed: vec![],
        };
        assert!(!too_many.validate());

        let manifest: Manifest = serde_json::from_str(
            r#"{
                "product": "hrrdarr",
                "format": 1,
                "channel": "stable",
                "target": "x86_64-unknown-linux-gnu",
                "version": "0.2.0",
                "binary_sha256": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                "web_sha256": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
                "changes": {
                    "new": ["Charts"],
                    "fixed": ["Sliders"]
                }
            }"#,
        )
        .unwrap();
        assert_eq!(
            manifest.changes,
            Some(ReleaseChanges {
                new: vec!["Charts".into()],
                fixed: vec!["Sliders".into()],
            })
        );
    }
}
