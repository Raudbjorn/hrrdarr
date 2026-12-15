use hrrdarr::{commands::housekeeping, db::Database};
use std::time::Duration;

// Give the real sweeper a date past command and offer retention. No terminal
// command survives solely because it is new or in a quiet domain's keep set.
pub async fn prune(db: &Database) -> housekeeping::Report {
    let policy = housekeeping::Policy {
        min_keep: 0,
        budget: Duration::from_secs(30),
        ..Default::default()
    };
    let after_retention = chrono::Utc::now().timestamp() + policy.retention_seconds + 1;
    let report = housekeeping::prune(db, &policy, after_retention)
        .await
        .unwrap();
    assert_eq!(report.failed_groups, 0, "{report:?}");
    assert!(!report.more_pending, "{report:?}");
    report
}
