//! Local capability-gap diagnostics for native indexers. Storage reads only: no network I/O.
use super::{HealthIdentity, HealthIssue, HealthScope, HealthSeverity};
use crate::db::Database;
use libsql::{TransactionBehavior, params};

const PERSISTENT_FAILURE_SECONDS: i64 = 6 * 60 * 60;

pub(super) async fn evaluate_status(
    db: &Database,
    identity: &HealthIdentity,
    timestamp: i64,
) -> Result<Option<HealthIssue>, &'static str> {
    let (media, app) = match identity.scope {
        HealthScope::Tv => ("tv", "sonarr"),
        HealthScope::Movies => ("movies", "radarr"),
        _ => return Err("check_failed"),
    };
    let persistent = match identity.check_key.as_str() {
        "indexer_status" => false,
        "indexer_failures" => true,
        _ => return Err("check_failed"),
    };
    let c = db.connect().await.map_err(|_| "storage_error")?;
    let row = c.query(
        // Both age ranges include the six-hour instant. A live RSS-only feed
        // contributes to the denominator even when it has no backoff record.
        "SELECT count(*),count(b.provider_id),group_concat(p.name, ', ' ORDER BY p.name) FILTER (WHERE b.provider_id IS NOT NULL),
                count(CASE WHEN b.last_error_code='cloudflare_challenge' THEN 1 END),
                group_concat(p.name, ', ' ORDER BY p.name) FILTER (WHERE b.last_error_code='cloudflare_challenge')
         FROM providers p JOIN provider_scopes s ON s.provider_id=p.id
         LEFT JOIN indexer_status b ON b.provider_id=p.id AND b.media_type=s.media_type AND b.config_revision=p.revision
           AND b.disabled_until>?2 AND (CASE WHEN ?4 THEN ?2-b.initial_failure_at>=?3 ELSE ?2-b.initial_failure_at<=?3 END)
         WHERE p.enabled=1 AND p.implementation IN (SELECT implementation FROM provider_implementations WHERE kind='indexer')
           AND s.media_type=?1 AND (s.enable_rss=1 OR s.enable_automatic_search=1 OR s.enable_interactive_search=1)",
        params![media,timestamp,PERSISTENT_FAILURE_SECONDS,persistent],
    ).await.map_err(|_| "storage_error")?.next().await.map_err(|_| "storage_error")?.ok_or("check_failed")?;
    let total: i64 = row.get(0).map_err(|_| "storage_error")?;
    let unavailable: i64 = row.get(1).map_err(|_| "storage_error")?;
    if total < 0 || unavailable < 0 || unavailable > total {
        return Err("check_failed");
    }
    if unavailable == 0 {
        return Ok(None);
    }
    let names = row.get::<String>(2).map_err(|_| "storage_error")?;
    let names = super::library_roots::display(&names, 3800);
    let cloudflare_count: i64 = row.get(3).map_err(|_| "storage_error")?;
    let cloudflare_note = if cloudflare_count > 0 {
        let cf_names = row
            .get::<Option<String>>(4)
            .map_err(|_| "storage_error")?
            .unwrap_or_default();
        let cf_names = super::library_roots::display(&cf_names, 1000);
        format!(" Cloudflare challenge detected for: {cf_names}.")
    } else {
        String::new()
    };
    let (reason, message, compatibility, anchor) = if persistent {
        (
            "indexers_persistent_failures",
            format!(
                "{unavailable} of {total} enabled indexers are unavailable after failures lasting at least six hours: {names}.{cloudflare_note} Check the connection and credentials, then Test the provider."
            ),
            "IndexerLongTermStatusCheck",
            "indexers-are-unavailable-due-to-failures",
        )
    } else {
        (
            "indexers_temporary_backoff",
            format!(
                "{unavailable} of {total} enabled indexers are temporarily unavailable after recent failures: {names}.{cloudflare_note} They become available when the retry delay expires or a provider Test succeeds."
            ),
            "IndexerStatusCheck",
            "indexers-are-unavailable-due-to-failures",
        )
    };
    Ok(Some(HealthIssue {
        identity: identity.clone(),
        severity: if unavailable == total {
            HealthSeverity::Error
        } else {
            HealthSeverity::Warning
        },
        reason: reason.into(),
        message,
        wiki_url: format!("https://wiki.servarr.com/{app}/system#{anchor}"),
        compatibility_type: compatibility.into(),
    }))
}

/// Counts use the same eligibility predicate as command admission: master enable,
/// native implementation and the domain scope's per-operation flag.
///
/// `unread` holds the feeds with RSS on that nothing reads: no schedule is on, and the worker is not
/// about to renew one after an edit or to add the first one.
const COUNTS: &str = "WITH unread AS (SELECT p.id,s.media_type,1 AS unread FROM providers p JOIN provider_scopes s ON s.provider_id=p.id
    JOIN provider_implementations i ON i.implementation=p.implementation AND i.kind='indexer'
    WHERE p.enabled=1 AND s.enable_rss=1
    AND NOT EXISTS(SELECT 1 FROM rss_schedules r WHERE r.indexer_id=p.id AND r.media_type=s.media_type AND (r.enabled=1 OR (r.error_code='provider_changed'
        AND (r.selection_kind!='legacy_fixed' OR s.download_client_id IS NULL OR s.download_client_id=r.client_id)
        AND (r.client_id IS NULL OR EXISTS(SELECT 1 FROM providers d JOIN provider_scopes o ON o.provider_id=d.id AND o.media_type=r.media_type WHERE d.id=r.client_id AND d.enabled=1)))))
    AND (EXISTS(SELECT 1 FROM rss_schedules r WHERE r.indexer_id=p.id AND r.media_type=s.media_type) OR (SELECT count(*) FROM rss_schedules)>=64
        OR NOT EXISTS(SELECT 1 FROM providers d JOIN provider_scopes o ON o.provider_id=d.id AND o.media_type=s.media_type
            JOIN provider_implementations k ON k.implementation=d.implementation AND k.kind='download_client' AND k.protocol=i.protocol WHERE d.enabled=1)))
    SELECT count(*),COALESCE(sum(s.enable_rss),0),COALESCE(sum(s.enable_automatic_search),0),COALESCE(sum(s.enable_interactive_search),0),
    count(CASE WHEN s.enable_rss=1 AND b.disabled_until>?2 THEN 1 END),
    count(CASE WHEN s.enable_automatic_search=1 AND b.disabled_until>?2 THEN 1 END),
    count(CASE WHEN u.unread=1 AND EXISTS(SELECT 1 FROM rss_schedules r WHERE r.indexer_id=p.id AND r.media_type=s.media_type AND r.error_code IS NOT 'provider_changed') THEN 1 END),
    count(u.unread)
    FROM providers p JOIN provider_scopes s ON s.provider_id=p.id
    LEFT JOIN indexer_status b ON b.provider_id=p.id AND b.media_type=s.media_type AND b.config_revision=p.revision
    LEFT JOIN unread u ON u.id=p.id AND u.media_type=s.media_type
    WHERE p.enabled=1 AND p.implementation IN (SELECT implementation FROM provider_implementations WHERE kind='indexer') AND s.media_type=?1";

pub(super) async fn evaluate(
    db: &Database,
    identity: &HealthIdentity,
) -> Result<Option<HealthIssue>, &'static str> {
    evaluate_at(db, identity, super::now().map_err(|_| "check_failed")?).await
}

pub(super) async fn evaluate_at(
    db: &Database,
    identity: &HealthIdentity,
    timestamp: i64,
) -> Result<Option<HealthIssue>, &'static str> {
    let (media, sonarr) = match identity.scope {
        HealthScope::Tv => ("tv", true),
        HealthScope::Movies => ("movies", false),
        _ => return Err("check_failed"),
    };
    let compatibility = match identity.check_key.as_str() {
        "indexer_search" => "IndexerSearchCheck",
        "indexer_rss" => "IndexerRssCheck",
        _ => return Err("check_failed"),
    };
    let c = db.connect().await.map_err(|_| "storage_error")?;
    let tx = c
        .transaction_with_behavior(TransactionBehavior::ReadOnly)
        .await
        .map_err(|_| "storage_error")?;
    let row = tx
        .query(COUNTS, params![media, timestamp])
        .await
        .map_err(|_| "storage_error")?
        .next()
        .await
        .map_err(|_| "storage_error")?
        .ok_or("check_failed")?;
    let [total, rss, automatic, interactive] =
        [0, 1, 2, 3].map(|i| row.get::<i64>(i).map_err(|_| "storage_error"));
    let (total, rss, automatic, interactive) = (total?, rss?, automatic?, interactive?);
    let blocked_rss = row.get::<i64>(4).map_err(|_| "storage_error")?;
    let blocked_automatic = row.get::<i64>(5).map_err(|_| "storage_error")?;
    let paused_rss = row.get::<i64>(6).map_err(|_| "storage_error")?;
    let unread_rss = row.get::<i64>(7).map_err(|_| "storage_error")?;
    drop(row);
    tx.commit().await.map_err(|_| "storage_error")?;
    if [total, rss, automatic, interactive]
        .iter()
        .any(|v| *v < 0 || *v > total)
    {
        return Err("check_failed");
    }
    let app = if sonarr { "sonarr" } else { "radarr" };
    let (severity, reason, message, anchor) = match identity.check_key.as_str() {
        // Search reports the first configuration gap. RSS has its own independent check.
        "indexer_search" if total == 0 => (
            HealthSeverity::Warning,
            "indexers_none_enabled",
            "No indexer is enabled for this library. Enable an indexer for automatic search.",
            "indexers-are-unavailable",
        ),
        "indexer_search" if automatic == 0 => (
            HealthSeverity::Warning,
            "indexer_automatic_search_unavailable",
            "No enabled indexer has automatic search enabled; background searches will find no releases.",
            "no-indexers-available-with-automatic-search-enabled",
        ),
        "indexer_search" if interactive == 0 => (
            HealthSeverity::Warning,
            "indexer_interactive_search_unavailable",
            "No enabled indexer has interactive search enabled; manual searches will find no releases.",
            "no-indexers-available-with-interactive-search-enabled",
        ),
        "indexer_rss" if rss == 0 => (
            HealthSeverity::Error,
            "indexer_rss_unavailable",
            "No enabled indexer has RSS sync enabled; new releases will not be grabbed from feeds.",
            "no-indexers-available-with-rss-sync-enabled",
        ),
        "indexer_search" if blocked_automatic == automatic => (
            HealthSeverity::Warning,
            "indexer_automatic_search_backoff",
            "All automatic search indexers are in backoff. Check the providers or wait for retry.",
            "no-indexers-available-with-automatic-search-enabled",
        ),
        "indexer_rss" if rss > 0 && blocked_rss == rss => (
            HealthSeverity::Warning,
            "indexer_rss_backoff",
            "All RSS indexers are in backoff. Check the providers or wait for retry.",
            "no-indexers-available-with-rss-sync-enabled",
        ),
        "indexer_rss" if paused_rss > 0 => (
            HealthSeverity::Warning,
            "indexer_rss_paused",
            "The RSS schedule of at least one indexer is paused, so its new releases are not seen. Turn the schedule on under System → RSS, or turn RSS off for that indexer.",
            "no-indexers-available-with-rss-sync-enabled",
        ),
        "indexer_rss" if unread_rss > 0 => (
            HealthSeverity::Warning,
            "indexer_rss_unread",
            "At least one indexer has RSS on, but its feed is not read, so its new releases are not seen. Enable a download client that takes its releases for this library, and check the client of its schedule under System → RSS. hrrdarr keeps at most 64 schedules.",
            "no-indexers-available-with-rss-sync-enabled",
        ),
        _ => return Ok(None),
    };
    Ok(Some(HealthIssue {
        identity: identity.clone(),
        severity,
        reason: reason.into(),
        message: message.into(),
        wiki_url: format!("https://wiki.servarr.com/{app}/system#{anchor}"),
        compatibility_type: compatibility.into(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::health::HealthScope;

    async fn feed(c: &libsql::Connection, enabled: i64, rss: i64) {
        let id = uuid::Uuid::new_v4().to_string();
        c.execute("INSERT INTO providers(id,implementation,name,enabled,priority,revision,settings_version,endpoint) VALUES(?,'torrentrss','Feed',?,1,1,1,'http://127.0.0.1:1/feed')", params![id.clone(), enabled]).await.unwrap();
        c.execute("INSERT INTO provider_scopes(provider_id,implementation,media_type,enable_rss,enable_automatic_search,enable_interactive_search) VALUES(?,'torrentrss','tv',?,0,0)", params![id, rss]).await.unwrap();
    }
    async fn issue(db: &Database, key: &str) -> Option<String> {
        evaluate(
            db,
            &HealthIdentity {
                scope: HealthScope::Tv,
                check_key: key.into(),
            },
        )
        .await
        .unwrap()
        .map(|i| i.reason)
    }

    // Reasoning: a feed counts as an enabled indexer for capability reporting, but its search flags are
    // storage-forced to zero, so a feed-only library still reports that no search exists.
    #[tokio::test]
    async fn feeds_count_for_rss_but_never_for_search() {
        let dir =
            std::env::temp_dir().join(format!("hrrdarr-feed-health-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&dir).unwrap();
        let db = Database::open_local(dir.join("db")).await.unwrap();
        let c = db.connect().await.unwrap();
        assert_eq!(
            issue(&db, "indexer_search").await.as_deref(),
            Some("indexers_none_enabled")
        );
        feed(&c, 1, 1).await;
        // No client can take what the feed offers, so the worker gives it no schedule.
        assert_eq!(
            issue(&db, "indexer_rss").await.as_deref(),
            Some("indexer_rss_unread")
        );
        assert_eq!(
            issue(&db, "indexer_search").await.as_deref(),
            Some("indexer_automatic_search_unavailable")
        );
        // A paused schedule means the feed is not read, although the indexer has RSS on.
        c.execute("INSERT INTO rss_schedules(id,media_type,indexer_id,indexer_revision,interval_seconds,enabled,next_run_at,created_at,selection_kind) SELECT ?,'tv',id,revision,900,0,1,1,'default' FROM providers", [uuid::Uuid::new_v4().to_string()])
            .await
            .unwrap();
        assert_eq!(
            issue(&db, "indexer_rss").await.as_deref(),
            Some("indexer_rss_paused")
        );
        // An edit switched it off. The worker renews a schedule that needs no fixed client.
        c.execute("UPDATE rss_schedules SET error_code='provider_changed'", ())
            .await
            .unwrap();
        assert_eq!(issue(&db, "indexer_rss").await, None);
        c.execute("UPDATE rss_schedules SET enabled=1,error_code=NULL", ())
            .await
            .unwrap();
        assert_eq!(issue(&db, "indexer_rss").await, None);
        c.execute("UPDATE provider_scopes SET enable_rss=0", ())
            .await
            .unwrap();
        assert_eq!(
            issue(&db, "indexer_rss").await.as_deref(),
            Some("indexer_rss_unavailable")
        );
        c.execute("UPDATE providers SET enabled=0,revision=revision+1", ())
            .await
            .unwrap();
        assert_eq!(
            issue(&db, "indexer_search").await.as_deref(),
            Some("indexers_none_enabled")
        );
        drop(c);
        drop(db);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
