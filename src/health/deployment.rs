//! Deployment inputs are fixed at host startup. Neither URLs nor credentials enter issue text.
use super::{
    HealthIdentity, HealthIssue, HealthScope,
    HealthSeverity::{self, Error, Notice, Warning},
};
use crate::{
    db::Database,
    host::{auth::SignIn, credentials, environment_value},
};
use libsql::Connection;
use std::{path::Path, sync::atomic::Ordering, time::Duration};
use tokio::sync::OnceCell;
use url::Url;

mod notifications;

const MIN_SECRET_CHARS: usize = 20;
const DAY: i64 = 86_400;
const INVALID: &str = "invalid_health_configuration";
type Outcome = Result<Option<HealthIssue>, &'static str>;
type Finding = (HealthSeverity, &'static str, &'static str);

#[derive(Clone, Default)]
pub(crate) struct Settings {
    sign_in: SignIn,
    package: Option<String>,
    branch: Option<String>,
    automatic: bool,
    built_at: Option<i64>,
    ping: Option<Url>,
    notifications: Option<Url>,
    proxy: Option<Url>,
    proxy_username: String,
}

impl std::fmt::Debug for Settings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("DeploymentSettings")
    }
}

fn build_timestamp(runtime: Option<&str>) -> Result<i64, &'static str> {
    runtime
        .unwrap_or(env!("HRRDARR_BUILD_EPOCH"))
        .parse::<i64>()
        .ok()
        .filter(|v| *v >= 0)
        .ok_or(INVALID)
}

fn endpoint(value: &str) -> Result<Url, &'static str> {
    let url = Url::parse(value).map_err(|_| INVALID)?;
    if value.len() > 2048
        || value.chars().any(char::is_control)
        || !matches!(url.scheme(), "http" | "https")
        || url.host().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
        || url.query().is_some()
    {
        return Err(INVALID);
    }
    Ok(url)
}

pub(crate) fn proxy_url(raw: &str, _has_probe: bool) -> Result<Url, &'static str> {
    crate::proxy::origin(raw).map_err(|_| INVALID)
}

impl Settings {
    pub(crate) fn set_sign_in(&mut self, sign_in: SignIn) {
        self.sign_in = sign_in;
    }
    pub(crate) fn set_proxy(&mut self, value: &str, username: &str) -> Result<(), &'static str> {
        self.proxy_username = username.to_owned();
        self.proxy = if value.is_empty() {
            None
        } else {
            Some(proxy_url(value, self.ping.is_some())?)
        };
        Ok(())
    }
    pub(crate) fn from_env(sign_in: SignIn) -> Result<Self, &'static str> {
        let package = environment_value("HRRDARR_PACKAGE_MESSAGE")?;
        let branch = environment_value("HRRDARR_RELEASE_BRANCH")?;
        let ping = environment_value("HRRDARR_HEALTH_URL")?
            .as_deref()
            .map(endpoint)
            .transpose()?;
        let proxy = environment_value("HRRDARR_PROXY")?
            .as_deref()
            .filter(|v| !v.is_empty())
            .map(|v| proxy_url(v, ping.is_some()))
            .transpose()?;
        if package
            .as_deref()
            .is_some_and(|s| s.len() > 2048 || s.chars().any(char::is_control))
            || branch
                .as_deref()
                .is_some_and(|s| s.len() > 128 || s.chars().any(char::is_control))
        {
            return Err(INVALID);
        }
        let automatic = match environment_value("HRRDARR_UPDATE_AUTOMATIC")?.as_deref() {
            None | Some("false") => false,
            Some("true") => true,
            _ => return Err(INVALID),
        };
        let built_at = build_timestamp(environment_value("HRRDARR_BUILD_TIMESTAMP")?.as_deref())?;
        Ok(Self {
            sign_in,
            package,
            branch,
            automatic,
            built_at: Some(built_at),
            notifications: environment_value("HRRDARR_HEALTH_NOTIFICATIONS_URL")?
                .as_deref()
                .map(notifications::source)
                .transpose()?,
            ping,
            proxy,
            proxy_username: String::new(),
        })
    }
}

fn issue(
    id: &HealthIdentity,
    kind: &str,
    severity: HealthSeverity,
    reason: &str,
    message: &str,
) -> HealthIssue {
    // Radarr documents every one of these but the reset token.
    let app = if id.check_key == "password_reset_token" {
        "sonarr"
    } else {
        "radarr"
    };
    HealthIssue {
        identity: id.clone(),
        severity,
        reason: reason.into(),
        message: message.into(),
        wiki_url: format!(
            "https://wiki.servarr.com/{app}/system#{}",
            reason.replace('_', "-")
        ),
        compatibility_type: kind.into(),
    }
}

fn package_message(raw: &str) -> Option<(HealthSeverity, &str)> {
    if raw.trim().is_empty() {
        return None;
    }
    let (level, message) = if let Some(text) = raw.strip_prefix("Error:") {
        (Error, text)
    } else if let Some(text) = raw.strip_prefix("Warn:") {
        (Warning, text)
    } else {
        (Notice, raw)
    };
    Some((
        level,
        if message.trim().is_empty() {
            "Package maintainer reported a problem."
        } else {
            message.trim()
        },
    ))
}

fn token_severity(len: usize, reset: bool) -> Option<HealthSeverity> {
    match len {
        0 => None,
        n if n < MIN_SECRET_CHARS => Some(Warning),
        _ if reset => Some(Notice),
        _ => None,
    }
}

pub(super) async fn reset(c: &Connection, id: &HealthIdentity, now: i64) -> Outcome {
    if id.scope != HealthScope::System {
        return Err("check_failed");
    }
    let active = c
        .query(
            "SELECT 1 FROM administrator_reset WHERE singleton=1 AND expires_at>?",
            [now],
        )
        .await
        .map_err(|_| "storage_error")?
        .next()
        .await
        .map_err(|_| "storage_error")?
        .is_some();
    // The reset writer generates two simple UUIDs and persists only a digest.
    let length = if active {
        crate::host::auth::TOKEN_CHARS
    } else {
        0
    };
    Ok(token_severity(length, true).map(|s| {
        issue(id, "PasswordResetTokenCheck", s, "password_reset_token",
            "A password reset token is active. Complete account recovery or allow the token to expire.")
    }))
}

pub(crate) async fn release_checked(db: &Database, available: bool) -> super::Result<()> {
    if db.update_available.load(Ordering::Acquire) == available {
        return Ok(());
    }
    let c = db.connect().await?;
    let tx = c
        .transaction_with_behavior(libsql::TransactionBehavior::Immediate)
        .await?;
    let keys = super::selection(&tx, HealthScope::All, "check_key='update'").await?;
    super::mark(&tx, &keys, super::CONFIG, super::now()?).await?;
    let old = db.update_available.swap(available, Ordering::AcqRel);
    if let Err(e) = tx.commit().await {
        db.update_available.store(old, Ordering::Release);
        return Err(e.into());
    }
    Ok(())
}

fn install_problem(path: &Path, macos: bool, writable: impl Fn(&Path) -> bool) -> Option<Finding> {
    if macos
        && path
            .ancestors()
            .any(|dir| dir.file_name().is_some_and(|n| n == "AppTranslocation"))
    {
        return Some((
            Error,
            "app_translocation",
            "Move the application out of macOS App Translocation before updating.",
        ));
    }
    if !writable(path) {
        return Some((
            Error,
            "startup_unwritable",
            "The application directory is not writable by the updater.",
        ));
    }
    if !writable(&path.join("web")) {
        return Some((
            Error,
            "ui_unwritable",
            "The browser bundle directory is not writable by the updater.",
        ));
    }
    None
}

fn update_available(built_at: Option<i64>, now: i64, available: bool) -> Option<Finding> {
    (available && built_at.is_some_and(|t| t < now - 14 * DAY)).then_some((
        Warning,
        "update_available",
        "A verified update is available for this build. Review System updates.",
    ))
}

async fn update(
    settings: &Settings,
    available: bool,
    now: i64,
) -> Result<Option<Finding>, &'static str> {
    if settings.automatic {
        let problem = tokio::task::spawn_blocking(|| -> Result<Option<Finding>, &'static str> {
            if Path::new("/.dockerenv").exists() {
                return Ok(None);
            }
            let exe = std::env::current_exe().map_err(|_| "check_failed")?;
            Ok(install_problem(
                exe.parent().ok_or("check_failed")?,
                cfg!(target_os = "macos"),
                |dir| {
                    dir.to_str()
                        .is_some_and(|p| crate::recycle_bin::fsops::writable(p).is_ok())
                },
            ))
        })
        .await
        .map_err(|_| "check_failed")??;
        if problem.is_some() {
            return Ok(problem);
        }
    }
    Ok(update_available(
        settings.built_at.or_else(|| build_timestamp(None).ok()),
        now,
        available,
    ))
}

fn branch_valid(branch: &str) -> bool {
    ["master", "develop", "nightly"]
        .iter()
        .any(|b| b.eq_ignore_ascii_case(branch))
}

fn sqlite_supported(version: &str) -> Result<bool, &'static str> {
    let mut parts = version.split('.');
    let mut next = || {
        parts
            .next()
            .and_then(|p| p.parse::<u32>().ok())
            .ok_or("check_failed")
    };
    let v = [next()?, next()?, next()?];
    if parts.next().is_some() {
        return Err("check_failed");
    }
    Ok(v >= [3, 9, 0])
}

#[derive(Default)]
pub(super) struct Probes {
    ping: OnceCell<Result<(u16, Option<i64>), ()>>,
    discovery_failed: OnceCell<bool>,
    update: OnceCell<Result<Option<Finding>, &'static str>>,
}

fn skewed(now: i64, date: i64) -> bool {
    now.abs_diff(date) >= DAY as u64
}

async fn ping(url: &Url, proxy: Option<&Url>, username: &str) -> Result<(u16, Option<i64>), ()> {
    let mut client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .timeout(Duration::from_secs(4));
    if let Some(proxy) = proxy {
        client = client.proxy(crate::proxy::probe(proxy, username).map_err(|_| ())?);
    }
    let response = client
        .build()
        .map_err(|_| ())?
        .get(url.clone())
        .send()
        .await
        .map_err(|_| ())?;
    let date = response
        .headers()
        .get(reqwest::header::DATE)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| chrono::DateTime::parse_from_rfc2822(v).ok())
        .map(|v| v.timestamp());
    Ok((response.status().as_u16(), date))
}

async fn proxy_reachable(url: &Url) -> bool {
    let Some(host) = url.host() else {
        return false;
    };
    let Some(port) = url.port_or_known_default() else {
        return false;
    };
    let address = match host {
        url::Host::Domain(host) => host.to_owned(),
        url::Host::Ipv4(ip) => ip.to_string(),
        url::Host::Ipv6(ip) => ip.to_string(),
    };
    matches!(
        tokio::time::timeout(
            Duration::from_secs(4),
            tokio::net::TcpStream::connect((address.as_str(), port))
        )
        .await,
        Ok(Ok(_))
    )
}

// These local timestamps are lower bounds only. No external request is implicit.
async fn clock_behind(db: &Database, settings: &Settings, now: i64) -> Result<bool, &'static str> {
    let build = settings
        .built_at
        .or_else(|| build_timestamp(None).ok())
        .unwrap_or_default();
    let c = db.connect().await.map_err(|_| "storage_error")?;
    let previous = c
        .query("SELECT max(checked_at) FROM health_checks", ())
        .await
        .map_err(|_| "storage_error")?
        .next()
        .await
        .map_err(|_| "storage_error")?
        .ok_or("storage_error")?
        .get::<Option<i64>>(0)
        .map_err(|_| "storage_error")?;
    Ok(previous.unwrap_or_default().max(build).saturating_sub(now) >= DAY)
}

async fn update_status(
    db: &Database,
    settings: &Settings,
    now: i64,
) -> Result<Option<Finding>, &'static str> {
    let finding = update(settings, db.update_available.load(Ordering::Acquire), now).await?;
    if finding.is_some() {
        return Ok(finding);
    }
    // A receipt can report a failed verification after restart, never authorize an installation.
    let c = db.connect().await.map_err(|_| "storage_error")?;
    let failed=c.query("SELECT status FROM release_check_runs WHERE completed_at IS NOT NULL ORDER BY rowid DESC LIMIT 1",()).await.map_err(|_|"storage_error")?
        .next().await.map_err(|_|"storage_error")?.map(|r|r.get::<String>(0)).transpose().map_err(|_|"storage_error")?.as_deref()==Some("failed");
    Ok(failed.then_some((
        Warning,
        "update_check_failed",
        "The last release verification failed. Review System updates.",
    )))
}

pub(super) fn notifications_enabled(db: &Database) -> bool {
    db.deployment
        .get()
        .is_some_and(|s| s.notifications.is_some())
}

impl Probes {
    pub(super) async fn evaluate(&self, db: &Database, id: &HealthIdentity) -> Outcome {
        if id.scope != HealthScope::System {
            return Err("check_failed");
        }
        let defaults = Settings::default();
        let settings = db.deployment.get().map(|s| s.as_ref()).unwrap_or(&defaults);
        let now = super::now().map_err(|_| "check_failed")?;
        let result = match id.check_key.as_str() {
            "api_key" => {
                let c = db.connect().await.map_err(|_| "storage_error")?;
                credentials::needs_rotation(&settings.sign_in,&c).await.map_err(|_|"storage_error")?.then(||issue(id,"ApiKeyValidationCheck",Warning,"api_key_invalid","Check application key configuration. Use distinct, randomly generated keys for each application."))
            }
            "server_notification" => {
                return notifications::fetch(settings.notifications.as_ref(), id).await;
            }
            "password_reset_token" => {
                let c = db.connect().await.map_err(|_| "storage_error")?;
                return reset(&c, id, now).await;
            }
            "package_message" => {
                settings
                    .package
                    .as_deref()
                    .and_then(package_message)
                    .map(|(severity, text)| {
                        issue(
                            id,
                            "PackageGlobalMessageCheck",
                            severity,
                            "package_maintainer_message",
                            text,
                        )
                    })
            }
            "release_branch" => settings
                .branch
                .as_deref()
                .filter(|value| !branch_valid(value))
                .map(|_| {
                    issue(
                        id,
                        "ReleaseBranchCheck",
                        Warning,
                        "release_branch",
                        "The configured movie release branch is not master, develop or nightly.",
                    )
                }),
            "sqlite_version" => (cfg!(target_os = "linux")
                && !sqlite_supported(&db.storage_engine().sqlite_version)?)
            .then(|| {
                issue(
                    id,
                    "SqliteVersionCheck",
                    Error,
                    "sqlite_version",
                    "Upgrade SQLite to at least 3.9.0.",
                )
            }),
            "update" => {
                let problem = *self
                    .update
                    .get_or_init(|| update_status(db, settings, now))
                    .await;
                problem?.map(|(level, reason, message)| {
                    issue(id, "UpdateCheck", level, reason, message)
                })
            }
            "oidc" => {
                let failed = *self
                    .discovery_failed
                    .get_or_init(|| async {
                        tokio::time::timeout(
                            Duration::from_secs(5),
                            settings.sign_in.discovery_failed(),
                        )
                        .await
                        .unwrap_or(true)
                    })
                    .await;
                failed.then(|| issue(id, "OidcConfigurationCheck", Error, "oidc_discovery",
                    "Unable to discover a usable identity provider. Review the configured issuer and connectivity."))
            }
            "proxy" | "system_time" => {
                let proxy = id.check_key == "proxy";
                let Some(url) = &settings.ping else {
                    if proxy {
                        let Some(origin) = &settings.proxy else {
                            return Ok(None);
                        };
                        return Ok((!proxy_reachable(origin).await).then(|| {
                            issue(
                                id,
                                "ProxyCheck",
                                Error,
                                "proxy_unreachable",
                                "Unable to connect to the configured proxy.",
                            )
                        }));
                    }
                    return Ok(clock_behind(db,settings,now).await?.then(||issue(id,"SystemTimeCheck",Error,"system_time","The system clock is at least one day behind this build or a previous health observation.")));
                };
                if proxy && settings.proxy.is_none() {
                    return Ok(None);
                }
                let reply = *self
                    .ping
                    .get_or_init(|| ping(url, settings.proxy.as_ref(), &settings.proxy_username))
                    .await;
                if proxy {
                    matches!(reply, Err(()) | Ok((400 | 407 | 500..=599, _))).then(|| {
                        issue(id, "ProxyCheck", Error, "proxy_ping",
                            "The configured proxy cannot reach the health endpoint. Check its address and settings.")
                    })
                } else {
                    let date = reply
                        .ok()
                        .and_then(|(_, date)| date)
                        .ok_or("check_failed")?;
                    skewed(now, date).then(|| issue(id, "SystemTimeCheck", Error, "system_time",
                        "The system clock differs from the configured time source by at least one day."))
                }
            }
            _ => return Err("check_failed"),
        };
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn package_identity_branch_and_clock_boundaries() {
        assert_eq!(package_message("  "), None);
        assert_eq!(package_message("Warn: disk"), Some((Warning, "disk")));
        assert_eq!(package_message("Error: lock"), Some((Error, "lock")));
        assert_eq!(package_message("warn: ok"), Some((Notice, "warn: ok")));
        for reset in [true, false] {
            assert_eq!(token_severity(0, reset), None);
            assert_eq!(token_severity(19, reset), Some(Warning));
            assert_eq!(token_severity(20, reset), reset.then_some(Notice));
        }
        assert_eq!(token_severity(credentials::ISSUED_KEY_CHARS, false), None);
        for name in ["Master", "DEVELOP", "niGhtly"] {
            assert!(branch_valid(name))
        }
        assert!(!branch_valid("v3"));
        assert!(!sqlite_supported("3.8.99").unwrap());
        assert!(sqlite_supported("3.9.0").unwrap());
        assert!(sqlite_supported("3.45.1").unwrap());
        assert!(sqlite_supported("3.9").is_err());
        for direction in [-1, 1] {
            assert!(!skewed(100, 100 + direction * (DAY - 1)));
            assert!(skewed(100, 100 + direction * DAY));
        }
        for unsafe_url in [
            "file:///tmp/health",
            "http://name@localhost",
            "http://example.invalid/?query",
            "https://example.invalid#fragment",
        ] {
            assert!(endpoint(unsafe_url).is_err());
        }
    }

    #[test]
    fn embedded_build_age_drives_update_warning() {
        let built = build_timestamp(None).unwrap();
        assert_eq!(built, env!("HRRDARR_BUILD_EPOCH").parse::<i64>().unwrap());
        if let Some(epoch) = option_env!("SOURCE_DATE_EPOCH") {
            assert_eq!(built, epoch.parse::<i64>().unwrap());
        }
        // Simulate an ordinary build even if a packager chose a far-future epoch.
        let built = built.min(i64::MAX - 14 * DAY - 1);
        let threshold = built + 14 * DAY;
        assert!(update_available(Some(built), threshold, true).is_none());
        assert!(update_available(Some(built), threshold + 1, false).is_none());
        assert_eq!(
            update_available(Some(built), threshold + 1, true)
                .unwrap()
                .0,
            Warning
        );
        assert_eq!(build_timestamp(Some("123")), Ok(123));
        assert_eq!(build_timestamp(Some("-1")), Err(INVALID));
    }

    #[test]
    fn update_age_is_strict_and_permission_errors_are_ordered() {
        let now = 20 * DAY;
        assert!(update_available(Some(6 * DAY), now, true).is_none());
        assert!(update_available(None, now, true).is_none());
        assert!(update_available(Some(0), now, false).is_none());
        assert_eq!(
            update_available(Some(6 * DAY - 1), now, true).unwrap().0,
            Warning
        );
        let root = Path::new("/var/AppTranslocation/store");
        assert_eq!(
            install_problem(root, true, |_| panic!("translocation first"))
                .unwrap()
                .1,
            "app_translocation"
        );
        assert_eq!(
            install_problem(root, false, |_| false).unwrap().1,
            "startup_unwritable"
        );
        assert_eq!(
            install_problem(root, false, |p| p == root).unwrap().1,
            "ui_unwritable"
        );
        assert!(install_problem(root, false, |_| true).is_none());
        assert!(
            install_problem(Path::new("/var/AppTranslocation2/store"), true, |_| true).is_none()
        );
    }

    #[tokio::test]
    async fn proxy_status_date_and_refusal_come_from_the_configured_peer() {
        use axum::{Router, http::StatusCode};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let proxy = endpoint(&format!("http://{}", listener.local_addr().unwrap())).unwrap();
        let target = endpoint("http://health.invalid/ping").unwrap();
        let app = Router::new().fallback(|| async {
            (
                StatusCode::BAD_REQUEST,
                [("date", "Thu, 01 Jan 1970 00:00:02 GMT")],
            )
        });
        let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        assert_eq!(ping(&target, Some(&proxy), "").await, Ok((400, Some(2))));
        task.abort();
        let _ = task.await;
        assert_eq!(ping(&target, Some(&proxy), "").await, Err(()));
    }

    #[tokio::test]
    async fn deployment_checks_without_ping_use_local_evidence_and_clear() {
        let root = std::env::temp_dir().join(format!("hrr-health-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&root).unwrap();
        let db = Database::open_local(root.join("db")).await.unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin =
            proxy_url(&format!("http://{}", listener.local_addr().unwrap()), false).unwrap();
        assert!(proxy_reachable(&origin).await);
        drop(listener);
        let settings = Settings {
            proxy: Some(origin),
            built_at: Some(super::super::now().unwrap() + 2 * DAY),
            notifications: Some(endpoint("https://example.invalid/notice").unwrap()),
            ..Default::default()
        };
        db.deployment.set(std::sync::Arc::new(settings)).unwrap();
        super::super::startup(&db).await.unwrap();
        let c = db.connect().await.unwrap();
        assert!(c.query("SELECT 1 FROM health_checks WHERE check_key='server_notification' AND scope='system' AND pending_reasons>0",()).await.unwrap().next().await.unwrap().is_some());
        c.execute("INSERT INTO release_check_runs(id,status,priority,started_at,completed_at) VALUES(?,'failed',0,1,2)",[uuid::Uuid::new_v4().to_string()]).await.unwrap();
        let identity = |key: &str| HealthIdentity {
            scope: HealthScope::System,
            check_key: key.into(),
        };
        for (key, reason) in [
            ("proxy", "proxy_unreachable"),
            ("system_time", "system_time"),
            ("update", "update_check_failed"),
        ] {
            let hit = Probes::default()
                .evaluate(&db, &identity(key))
                .await
                .unwrap()
                .unwrap();
            assert_eq!(hit.reason, reason);
            assert!(!hit.message.contains("127.0.0.1"));
        }
        c.execute("INSERT INTO release_check_runs(id,status,priority,started_at,completed_at) VALUES(?,'succeeded',0,3,4)",[uuid::Uuid::new_v4().to_string()]).await.unwrap();
        for key in ["update", "api_key"] {
            assert!(
                Probes::default()
                    .evaluate(&db, &identity(key))
                    .await
                    .unwrap()
                    .is_none()
            );
        }
        assert!(
            !clock_behind(
                &db,
                &Settings {
                    built_at: Some(0),
                    ..Default::default()
                },
                DAY
            )
            .await
            .unwrap()
        );
        drop(c);
        drop(db);
        std::fs::remove_dir_all(root).unwrap();
    }
}
