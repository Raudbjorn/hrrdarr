//! Read-only local release checks. No URL, filename, key or channel is accepted
//! from a request. A positive check confers no authority to install anything.
use super::{Error, VERSION, invalid, no_query};
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, RawQuery, State, rejection::JsonRejection},
    http::StatusCode,
    routing::get,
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

const INTERVAL: Duration = Duration::from_secs(6 * 60 * 60);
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
    channel: Option<String>,
    target: String,
    unsupported: Option<&'static str>,
    checking: bool,
    history: Vec<ReleaseCheck>,
}

#[derive(Clone, Serialize, ts_rs::TS)]
struct ReleaseCheck {
    checked_at: i64,
    manual: bool,
    result: ReleaseCheckResult,
}

#[derive(Clone, Serialize, ts_rs::TS)]
#[serde(tag = "state", rename_all = "snake_case")]
enum ReleaseCheckResult {
    Available { version: String },
    Current,
    Failed { reason: &'static str },
}

struct Source {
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
    fn configured(database: Option<&Path>) -> Checked<Self> {
        let directory = env::var_os("HRRDARR_UPDATE_DIRECTORY")
            .map(PathBuf::from)
            .ok_or("No local release source configured.")?;
        let channel = env::var("HRRDARR_UPDATE_CHANNEL").map_err(|_| BAD_CONFIGURATION)?;
        let key = env::var("HRRDARR_UPDATE_PUBLIC_KEY").map_err(|_| BAD_CONFIGURATION)?;
        if platform() == "unsupported" {
            return Err("Release checks require a GNU/Linux deployment.");
        }
        if !matches!(channel.as_str(), "stable" | "preview") || !directory.is_absolute() {
            return Err(BAD_CONFIGURATION);
        }
        Ok(Self {
            directory,
            database: database
                .ok_or("Release checks require a local database.")?
                .to_path_buf(),
            channel,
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

    fn verify(&self) -> Checked<ReleaseCheckResult> {
        let dir = self.open_directory()?;
        let input = read_small(&dir, "manifest.json", MANIFEST_LIMIT)
            .ok_or("Cannot read a bounded release manifest.")?;
        let sig = read_small(&dir, "manifest.sig", 64).ok_or(BAD_SIGNATURE)?;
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
        if !matches_digest(&dir, "hrrdarr", &manifest.binary_sha256) {
            return Err("Binary missing, unsafe or digest mismatch.");
        }
        if !matches_digest(&dir, "web.tar.gz", &manifest.web_sha256) {
            return Err("Browser bundle missing, unsafe or digest mismatch.");
        }
        Ok(if version == running {
            ReleaseCheckResult::Current
        } else {
            ReleaseCheckResult::Available {
                version: manifest.version,
            }
        })
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    product: String,
    format: u8,
    channel: String,
    target: String,
    version: String,
    binary_sha256: String,
    web_sha256: String,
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

fn numeric(value: &str) -> Option<[u64; 3]> {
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

struct Checker {
    source: Option<Arc<Source>>,
    report: watch::Sender<ReleaseChecks>,
    db: std::sync::Weak<crate::db::Database>,
}

impl Checker {
    fn start(config: Checked<Source>, db: std::sync::Weak<crate::db::Database>) -> Arc<Self> {
        let report = watch::Sender::new(ReleaseChecks {
            channel: config.as_ref().ok().map(|source| source.channel.clone()),
            target: platform(),
            unsupported: config.as_ref().err().copied(),
            checking: false,
            history: Vec::new(),
        });
        let checker = Arc::new(Self {
            source: config.ok().map(Arc::new),
            db,
            report,
        });
        if checker.source.is_some() {
            checker.request(false);
            let next = tokio::time::Instant::now() + INTERVAL;
            let weak = Arc::downgrade(&checker);
            tokio::spawn(async move {
                let mut ticks = tokio::time::interval_at(next, INTERVAL);
                ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                loop {
                    ticks.tick().await;
                    let Some(checker) = weak.upgrade() else {
                        break;
                    };
                    checker.request(false);
                }
            });
        }
        checker
    }

    // Launch independently of the HTTP request. Manual and periodic requests
    // share one slot, even if the operator disconnects while hashing files.
    fn request(self: &Arc<Self>, manual: bool) {
        let Some(source) = self.source.clone() else {
            return;
        };
        if !self.report.send_if_modified(|report| {
            if report.checking {
                return false;
            }
            report.checking = true;
            true
        }) {
            return;
        }
        let checker = self.clone();
        tokio::spawn(async move {
            let result = tokio::task::spawn_blocking(move || source.verify())
                .await
                .unwrap_or(Err("Release check interrupted."))
                .unwrap_or_else(|reason| ReleaseCheckResult::Failed { reason });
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
            checker.report.send_modify(|report| {
                report.checking = false;
                report.history.insert(
                    0,
                    ReleaseCheck {
                        checked_at: chrono::Utc::now().timestamp(),
                        manual,
                        result,
                    },
                );
                report.history.truncate(HISTORY);
            });
            println!("event=release_check state={state} manual={manual}");
        });
    }
}

pub(crate) fn router(database: &Arc<crate::db::Database>) -> Router {
    Router::new()
        .route("/api/v1/system/updates/check", get(read).post(check))
        .layer(DefaultBodyLimit::max(1024))
        .with_state(Checker::start(
            Source::configured(database.local_path()),
            Arc::downgrade(database),
        ))
}

async fn read(
    State(checker): State<Arc<Checker>>,
    raw: RawQuery,
) -> Result<Json<ReleaseChecks>, Error> {
    no_query(raw)?;
    Ok(Json(checker.report.borrow().clone()))
}

async fn check(
    State(checker): State<Arc<Checker>>,
    raw: RawQuery,
    body: Result<Json<serde_json::Map<String, serde_json::Value>>, JsonRejection>,
) -> Result<(StatusCode, Json<ReleaseChecks>), Error> {
    no_query(raw)?;
    if !body.map_err(|_| invalid())?.is_empty() {
        return Err(invalid());
    }
    if checker.source.is_none() {
        return Ok((StatusCode::OK, Json(checker.report.borrow().clone())));
    }
    checker.request(true);
    Ok((StatusCode::ACCEPTED, Json(checker.report.borrow().clone())))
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
        let checker = Checker::start(Ok(invalid_source()), std::sync::Weak::new());
        let mut updates = checker.report.subscribe();
        updates.wait_for(|s| s.history.len() == 1).await.unwrap();
        advance(INTERVAL - Duration::from_secs(1)).await;
        assert_eq!(updates.borrow().history.len(), 1);
        advance(Duration::from_secs(1)).await;
        updates.wait_for(|s| s.history.len() == 2).await.unwrap();
        checker.request(true);
        checker.request(true);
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
}
