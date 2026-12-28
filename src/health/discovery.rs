//! Local discovery checks. Only aggregate counts and static recovery advice leave this module.
use super::{HealthIdentity, HealthIssue, HealthScope, HealthSeverity, library_roots};
use crate::{db::Database, import_lists::model::MAX_LISTS, providers::RefreshClient};
use libsql::{Connection, TransactionBehavior};
use tokio::sync::Semaphore;

static PROBES: Semaphore = Semaphore::const_new(2);

async fn roots(c: &Connection, media: &str) -> Result<usize, &'static str> {
    // Registry capacity is 64. NULL is one distinct unconfigured group, including disabled lists.
    let mut rows = c.query("SELECT DISTINCT r.path FROM import_lists l LEFT JOIN root_folders r ON r.id=l.root_folder_id AND r.media_type=l.media_type WHERE l.media_type=? LIMIT ?", libsql::params![media, MAX_LISTS + 1]).await.map_err(|_| "storage_error")?;
    let mut paths = Vec::new();
    let mut invalid = 0;
    while let Some(row) = rows.next().await.map_err(|_| "storage_error")? {
        if paths.len() + invalid >= MAX_LISTS as usize {
            return Err("check_failed");
        }
        let path = row.get::<Option<String>>(0).map_err(|_| "storage_error")?;
        match path.as_deref().and_then(crate::library::normalized_path) {
            Some(path) => paths.push(path),
            None => invalid += 1,
        }
    }
    drop(rows);
    if paths.is_empty() {
        return Ok(invalid);
    }
    let (results, stop) = library_roots::run_bounded(
        &PROBES,
        paths,
        library_roots::Limits::DEFAULT.budget,
        |path| library_roots::classify(path),
    )
    .await?;
    if stop != library_roots::Stop::Complete {
        return Err("check_timeout");
    }
    Ok(invalid
        + results
            .into_iter()
            .filter(|s| *s != library_roots::RootState::Present)
            .count())
}

async fn discord(c: &Connection, client: &RefreshClient) -> Result<bool, &'static str> {
    let mut rows=c.query("SELECT n.id FROM notifications n JOIN notification_scopes s ON n.id=s.notification_id WHERE n.enabled=1 AND n.implementation='slack' AND s.media_type='movies' AND (s.on_grab OR s.on_import OR s.on_rename OR s.on_add OR s.on_delete OR s.on_file_delete OR s.on_health_issue OR s.on_health_restored OR s.on_application_update OR s.on_manual_interaction)",()).await.map_err(|_|"storage_error")?;
    let store = client.notification_store();
    while let Some(row) = rows.next().await.map_err(|_| "storage_error")? {
        let id = row.get::<String>(0).map_err(|_| "storage_error")?;
        let target = store
            .runtime(c, &id)
            .await
            .map_err(|_| "check_failed")?
            .ok_or("check_failed")?;
        if target
            .secrets
            .get("webhook_url")
            .ok_or("check_failed")?
            .contains("discord")
        {
            return Ok(true);
        }
    }
    Ok(false)
}

// PTP is movie-only. A legacy entry can have no scope or be disabled. Inspect
// the saved account, independent of command admission and remote availability.
async fn outdated_ptp(c: &Connection, client: &RefreshClient) -> Result<bool, &'static str> {
    const MAX_ACCOUNTS: i64 = 512;
    let key = client.credential_key();
    let mut rows=c.query("SELECT id,credentials FROM providers WHERE implementation='passthepopcorn' ORDER BY credentials IS NOT NULL,id LIMIT ?",[MAX_ACCOUNTS+1]).await.map_err(|_|"storage_error")?;
    let mut checked = 0;
    let mut unknown = false;
    while let Some(row) = rows.next().await.map_err(|_| "storage_error")? {
        checked += 1;
        if checked > MAX_ACCOUNTS {
            return Err("check_failed");
        }
        let Some(envelope) = row.get::<Option<Vec<u8>>>(1).map_err(|_| "storage_error")? else {
            return Ok(true);
        };
        let id = row.get::<String>(0).map_err(|_| "storage_error")?;
        match key
            .as_ref()
            .and_then(|key| key.ptp_user_missing(&id, &envelope).ok())
        {
            Some(true) => return Ok(true),
            Some(false) => (),
            None => unknown = true,
        }
    }
    // Locked settings cannot establish either a blank or a current account.
    if unknown {
        Err("check_failed")
    } else {
        Ok(false)
    }
}

// Imported templates can contain legacy names the native renderer cannot parse.
// Inspect complete brace tokens only, leaving literals and Release Year alone.
fn file_dependent(raw: &str) -> bool {
    raw.split('{')
        .skip(1)
        .filter_map(|rest| rest.split_once('}'))
        .any(|(token, _)| {
            // Legacy tokens allow a single delimiter on either side. Keep
            // language selectors such as {MediaInfo AudioLanguages:EN} working.
            let token = token
                .strip_prefix(['-', ' ', '.', '_', '[', '('])
                .unwrap_or(token);
            let token = token
                .strip_suffix(['-', ' ', '.', '_', ']', ')'])
                .unwrap_or(token);
            let name = token
                .split(':')
                .next()
                .unwrap_or_default()
                .to_ascii_lowercase();
            let Some((field, variant)) = name.split_once(['-', ' ', '.', '_']) else {
                return false;
            };
            matches!(
                (field, variant),
                ("original", "title" | "filename")
                    | ("release", "group")
                    | ("edition", "tags")
                    | ("quality", "title" | "full" | "proper" | "real")
                    | (
                        "mediainfo",
                        "video"
                            | "videocodec"
                            | "videobitdepth"
                            | "audio"
                            | "audiocodec"
                            | "audiochannels"
                            | "audiolanguages"
                            | "audiolanguagesall"
                            | "subtitlelanguages"
                            | "subtitlelanguagesall"
                            | "3d"
                            | "simple"
                            | "full"
                            | "videodynamicrange"
                            | "videodynamicrangetype"
                    )
            )
        })
}

async fn invalid_folder(c: &Connection) -> Result<bool, &'static str> {
    let limit = crate::naming::render::MAX_TEMPLATE_BYTES;
    let row = c
        .query(
            "SELECT substr(movie_folder_format,1,?) FROM naming_settings WHERE domain='movies'",
            [(limit + 1) as i64],
        )
        .await
        .map_err(|_| "storage_error")?
        .next()
        .await
        .map_err(|_| "storage_error")?
        .ok_or("check_failed")?;
    let Some(value) = row.get::<Option<String>>(0).map_err(|_| "storage_error")? else {
        return Ok(false);
    };
    if value.len() > limit {
        return Err("check_failed");
    }
    Ok(file_dependent(&value))
}

fn in_installation(database: &std::path::Path, binary: &std::path::Path) -> std::io::Result<bool> {
    let database = database.canonicalize()?;
    let binary = binary.canonicalize()?;
    let parent = |path: &std::path::Path| {
        path.parent()
            .map(std::path::Path::to_owned)
            .ok_or(std::io::ErrorKind::InvalidInput)
    };
    Ok(parent(&database)?.starts_with(parent(&binary)?))
}

async fn misplaced_data(db: &Database) -> Result<bool, &'static str> {
    let Some(path) = db.local_path() else {
        return Ok(false);
    };
    static LOCATIONS: Semaphore = Semaphore::const_new(8);
    let (mut done, stop) = library_roots::run_bounded(
        &LOCATIONS,
        vec![path.to_owned()],
        library_roots::Limits::DEFAULT.budget,
        |path| in_installation(path, &std::env::current_exe()?),
    )
    .await?;
    if stop != library_roots::Stop::Complete {
        return Err("check_timeout");
    }
    done.pop()
        .ok_or("check_failed")?
        .map_err(|_| "check_failed")
}

/// Checks of the host itself, independent of either library.
pub(super) async fn installation(
    db: &Database,
    id: &HealthIdentity,
) -> Result<Option<HealthIssue>, &'static str> {
    let (found, compatibility, message, anchor) = match id.check_key.as_str() {
        "app_data_location" => (
            misplaced_data(db).await?,
            "AppDataLocationCheck",
            "The application database is inside the installation directory. Keep application data in a separate location before replacing the installation.",
            "appdata-location",
        ),
        "allowed_hosts" => (
            db.unfiltered_host
                .load(std::sync::atomic::Ordering::Relaxed),
            "AllowedHostsCheck",
            "This host allows requests without authentication or host filtering. Configure HRRDARR_ALLOWED_HOSTS and restart the application.",
            "allowed-hosts",
        ),
        _ => return Err("check_failed"),
    };
    Ok(found.then(|| HealthIssue {
        identity: id.clone(),
        severity: HealthSeverity::Warning,
        reason: id.check_key.clone(),
        message: message.into(),
        wiki_url: format!("https://wiki.servarr.com/radarr/system#{anchor}"),
        compatibility_type: compatibility.into(),
    }))
}

pub(super) async fn evaluate(
    db: &Database,
    client: &RefreshClient,
    id: &HealthIdentity,
) -> Result<Option<HealthIssue>, &'static str> {
    let (media, app) = match id.scope {
        HealthScope::Tv => ("tv", "sonarr"),
        HealthScope::Movies => ("movies", "radarr"),
        _ => return Err("check_failed"),
    };
    let c = db.connect().await.map_err(|_| "storage_error")?;
    let (severity, compatibility, reason, message, anchor) = match id.check_key.as_str() {
        "ptp_old_settings" if media == "movies" && client.matches_database(db) => {
            if !outdated_ptp(&c, client).await? {
                return Ok(None);
            }
            (HealthSeverity::Warning,"PTPOldSettingsCheck","ptp_old_settings","A saved PassThePopcorn indexer has no API user. Review its API user and key, including disabled entries.".to_owned(),"passthepopcorn-settings-out-of-date")
        }
        "season_folder_naming" if media == "tv" => {
            let missing = c.query("SELECT EXISTS(SELECT 1 FROM library_settings WHERE media_type='tv' AND season_folder=1)
                AND NOT EXISTS(SELECT 1 FROM naming_settings WHERE domain='tv' AND trim(season_folder_format)<>'')", ())
                .await.map_err(|_| "storage_error")?.next().await.map_err(|_| "storage_error")?
                .ok_or("check_failed")?.get::<i64>(0).map_err(|_| "storage_error")?;
            if missing == 0 {
                return Ok(None);
            }
            (HealthSeverity::Warning,"NamingConfigCheck","season_folder_naming","Season folders are enabled without a season folder format. Set one in Settings → Naming, then preview Rename. Automatic imports still place episodes in the series folder.".to_owned(),"media-management")
        }
        "movie_folder_naming" if media == "movies" => {
            if !invalid_folder(&c).await? {
                return Ok(None);
            }
            (HealthSeverity::Error,"NamingConfigCheck","movie_folder_naming","The movie folder format uses file-dependent tokens. Use movie title and release year for folders and keep file details in the file format.".to_owned(),"movie-folder-format")
        }
        "import_list_root" => {
            let count = roots(&c, media).await?;
            if count == 0 {
                return Ok(None);
            }
            let noun = if count == 1 {
                "location is"
            } else {
                "locations are"
            };
            (
                HealthSeverity::Error,
                "ImportListRootFolderCheck",
                "import_list_root_missing",
                format!(
                    "{count} import list root {noun} unconfigured or inaccessible. Select an existing root for each list and verify mount access."
                ),
                "missing-root-folder",
            )
        }
        "jackett_all" => {
            // hrrdarr stores the complete Torznab endpoint, including the API path.
            let row=c.query("SELECT EXISTS(SELECT 1 FROM providers p JOIN provider_scopes s ON p.id=s.provider_id
                WHERE p.enabled=1 AND p.implementation='torznab' AND s.media_type=?
                AND (s.enable_rss OR s.enable_automatic_search OR s.enable_interactive_search)
                AND (instr(lower(p.endpoint),'/torznab/all/api') OR instr(lower(p.endpoint),'/api/v2.0/indexers/all/results/torznab')))",[media]).await.map_err(|_|"storage_error")?.next().await.map_err(|_|"storage_error")?.ok_or("check_failed")?;
            if row.get::<i64>(0).map_err(|_| "storage_error")? == 0 {
                return Ok(None);
            }
            (HealthSeverity::Warning,"IndexerJackettAllCheck","jackett_all","Configure each Jackett tracker as a separate Torznab indexer instead of using the aggregate endpoint.".to_owned(),"jackett-all-endpoint-used")
        }
        "slack_url" if media == "movies" && client.matches_database(db) => {
            let tx = c
                .transaction_with_behavior(TransactionBehavior::ReadOnly)
                .await
                .map_err(|_| "storage_error")?;
            let found = discord(&tx, client).await?;
            tx.commit().await.map_err(|_| "storage_error")?;
            if !found {
                return Ok(None);
            }
            (HealthSeverity::Warning,"SlackUrlCheck","slack_discord_url","A Slack notification uses a Discord webhook. Configure a Discord notification for that destination.".to_owned(),"discord-notifications")
        }
        _ => return Err("check_failed"),
    };
    Ok(Some(HealthIssue {
        identity: id.clone(),
        severity,
        reason: reason.into(),
        message,
        wiki_url: format!("https://wiki.servarr.com/{app}/system#{anchor}"),
        compatibility_type: compatibility.into(),
    }))
}

/// Count active destinations and blocked destinations in one consistent read.
pub(super) async fn status(
    c: &Connection,
    id: &HealthIdentity,
    timestamp: i64,
) -> Result<Option<HealthIssue>, &'static str> {
    let app = match id.scope {
        HealthScope::Tv => "sonarr",
        HealthScope::Movies => "radarr",
        _ => return Err("check_failed"),
    };
    let (sql, label, compatibility, reason, anchor) = match id.check_key.as_str() {
        "notification_status" => (
            "SELECT count(*),count(o.notification_id) FROM notifications n JOIN notification_scopes s ON n.id=s.notification_id LEFT JOIN notification_outages o ON o.notification_id=n.id AND o.media_type=s.media_type AND o.disabled_until>? WHERE n.enabled=1 AND s.media_type=? AND (s.on_grab OR s.on_import OR s.on_import_complete OR s.on_rename OR s.on_add OR s.on_delete OR s.on_file_delete OR s.on_health_issue OR s.on_health_restored OR s.on_application_update OR s.on_manual_interaction)",
            "notification destinations",
            "NotificationStatusCheck",
            "notifications_unavailable",
            "notifications-are-unavailable-due-to-failures",
        ),
        "import_list_status" => (
            // TV lists require automatic add. Movies include membership-only lists.
            "SELECT count(*),count(o.list_id) FROM import_lists l LEFT JOIN import_list_outages o
             ON o.list_id=l.id AND o.media_type=l.media_type AND o.disabled_until>?
             WHERE l.enabled=1 AND l.media_type=? AND (l.media_type='movies' OR l.enable_automatic_add=1)",
            "import lists",
            "ImportListStatusCheck",
            "import_lists_unavailable",
            "import-lists-are-unavailable-due-to-failures",
        ),
        _ => return Err("check_failed"),
    };
    let row = c
        .query(sql, libsql::params![timestamp, id.scope.text()])
        .await
        .map_err(|_| "storage_error")?
        .next()
        .await
        .map_err(|_| "storage_error")?
        .ok_or("check_failed")?;
    let total = row.get::<i64>(0).map_err(|_| "storage_error")?;
    let unavailable = row.get::<i64>(1).map_err(|_| "storage_error")?;
    if unavailable == 0 {
        return Ok(None);
    }
    Ok(Some(HealthIssue {
        identity: id.clone(),
        severity: if unavailable == total {
            HealthSeverity::Error
        } else {
            HealthSeverity::Warning
        },
        reason: reason.into(),
        message: format!(
            "{unavailable} of {total} enabled {label} are temporarily unavailable after repeated failures. Check connectivity and provider settings."
        ),
        wiki_url: format!("https://wiki.servarr.com/{app}/system#{anchor}"),
        compatibility_type: compatibility.into(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn movie_folder_only_flags_known_file_dependent_tokens() {
        for token in [
            "{Quality Proper}",
            "{[Quality.Real]}",
            "{(quality_title)}",
            "{MediaInfo-VideoDynamicRangeType}",
            "{mediainfo_AudioLanguagesAll:EN}",
            "{MediaInfo 3D}",
            "{MediaInfo SubtitleLanguagesAll}",
        ] {
            assert!(file_dependent(token), "missed {token}");
        }
        for literal in [
            "Quality Proper",
            "{Release Year}",
            "{Quality Real",
            "{Quality Rating}",
            "{MediaInfo}",
            "{MediaInfo Unknown}",
            "{MediaInfoVideo}",
            "{Original+Title}",
        ] {
            assert!(!file_dependent(literal), "misidentified {literal}");
        }
    }

    #[test]
    fn app_data_location_checks_canonical_components_and_equal_directories() {
        let base = std::env::temp_dir().join(format!("health-install-{}", uuid::Uuid::new_v4()));
        let binary = base.join("app/hrrdarr");
        let data = base.join("app/data");
        let sibling = base.join("app-copy");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::create_dir(&sibling).unwrap();
        std::fs::write(&binary, b"").unwrap();
        std::os::unix::fs::symlink(&data, base.join("linked")).unwrap();
        for (dir, expected) in [
            ("app", true),
            ("app/data", true),
            ("app-copy", false),
            ("linked", true),
        ] {
            let db = base.join(dir).join("db");
            std::fs::write(&db, b"").unwrap();
            assert_eq!(in_installation(&db, &binary).unwrap(), expected);
        }
        assert!(in_installation(&base.join("missing"), &binary).is_err());
        std::fs::remove_dir_all(base).unwrap();
    }
}
