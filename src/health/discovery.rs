//! Local discovery checks. Only aggregate counts and static recovery advice leave this module.
use super::{HealthIdentity, HealthIssue, HealthScope, HealthSeverity, library_roots};
use crate::{db::Database, providers::RefreshClient};
use libsql::{Connection, TransactionBehavior};
use tokio::sync::Semaphore;

static PROBES: Semaphore = Semaphore::const_new(2);

async fn roots(c: &Connection, media: &str) -> Result<usize, &'static str> {
    // Registry capacity is 64. NULL is one distinct unconfigured group, including disabled lists.
    let mut rows = c.query("SELECT DISTINCT r.path FROM import_lists l LEFT JOIN root_folders r ON r.id=l.root_folder_id AND r.media_type=l.media_type WHERE l.media_type=? LIMIT 65", [media]).await.map_err(|_| "storage_error")?;
    let mut paths = Vec::new();
    let mut invalid = 0;
    while let Some(row) = rows.next().await.map_err(|_| "storage_error")? {
        if paths.len() + invalid >= 64 {
            return Err("check_failed");
        }
        match row.get::<Option<String>>(0).map_err(|_| "storage_error")? {
            Some(path) if path.starts_with('/') => paths.push(path),
            _ => invalid += 1,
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
            let row=c.query("SELECT EXISTS(SELECT 1 FROM providers p JOIN provider_scopes s ON p.id=s.provider_id WHERE p.enabled=1 AND p.implementation='torznab' AND s.media_type=? AND (instr(lower(p.endpoint),'/torznab/all/api') OR instr(lower(p.endpoint),'/api/v2.0/indexers/all/results/torznab')))",[media]).await.map_err(|_|"storage_error")?.next().await.map_err(|_|"storage_error")?.ok_or("check_failed")?;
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
            "SELECT count(*),count(o.list_id) FROM import_lists l LEFT JOIN import_list_outages o ON o.list_id=l.id AND o.media_type=l.media_type AND o.disabled_until>? WHERE l.enabled=1 AND l.media_type=?",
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
