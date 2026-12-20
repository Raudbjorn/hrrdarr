use super::*;
use crate::{db, providers};
use std::path::PathBuf;

const START: i64 = 1_800_000_000;

struct Temp(PathBuf);

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

async fn launch(db: &Arc<Database>, at: i64) -> Result<Driver> {
    let (_, client) = providers::router_with_refresh(db.clone(), None);
    let driver = TEST_COMMAND_NOW
        .scope(at, start_driven(db.clone(), client))
        .await?;
    // Keep startup health work and scheduled backup outside the controlled tick window.
    let later = START + 86_400;
    let c = connection(db).await?;
    c.execute_batch(&format!(
        "UPDATE backup_settings SET next_backup_at={later};
         UPDATE health_lifecycle SET grace_due_at={later},next_scheduled_at={later};
         UPDATE health_checks SET due_at={later} WHERE due_at IS NOT NULL;"
    ))
    .await?;
    Ok(driver)
}

#[tokio::test]
async fn priority_claim_yields_to_other_work_and_reopen_resumes_the_original_deadline()
-> std::result::Result<(), db::Error> {
    let root = Temp(std::env::temp_dir().join(format!("hrrdarr-diagnostic-{}", Uuid::new_v4())));
    std::fs::create_dir(&root.0)?;
    let path = root.0.join("instance.db");
    let id = {
        let db = Arc::new(Database::open_local(&path).await?);
        let driver = launch(&db, START).await?;
        assert!(matches!(
            launch(&db, START).await,
            Err(Error(StatusCode::CONFLICT, "command_worker_active"))
        ));
        let c = db.connect().await?;
        c.execute(
            "INSERT INTO quality_reset_commands(id,media_type,reset_titles,priority,next_attempt_at,created_at)
             VALUES(?,'movies',0,0,0,1)",
            [Uuid::new_v4().to_string()],
        ).await?;
        let id = enqueue(&c, CommandPriority::High, START).await?;
        assert!(matches!(
            enqueue(&c, CommandPriority::Normal, START).await,
            Err(Error(StatusCode::CONFLICT, _))
        ));
        assert!(TEST_COMMAND_NOW.scope(START, driver.step()).await.unwrap());
        let claimed = read(&c, Some(id)).await?.unwrap();
        assert!(matches!(claimed.status, CommandStatus::Running));
        assert!(matches!(claimed.priority, CommandPriority::High));
        assert_eq!(claimed.started_at, Some(START));
        assert_eq!(claimed.progress, Some(0));
        assert!(claimed.cancellable);
        // The older normal-priority job can run during the delay.
        assert!(
            TEST_COMMAND_NOW
                .scope(START + 1, driver.step())
                .await
                .unwrap()
        );
        let status: String = c
            .query("SELECT status FROM quality_reset_commands", ())
            .await?
            .next()
            .await?
            .unwrap()
            .get(0)?;
        assert_eq!(status, "succeeded");
        assert_eq!(read(&c, Some(id)).await?.unwrap().progress, Some(25));
        id
    };

    let db = Arc::new(Database::open_local(&path).await?);
    let driver = launch(&db, START + 2).await?;
    let c = db.connect().await?;
    let resumed = read(&c, None).await?.unwrap();
    assert_eq!(resumed.id, id);
    assert_eq!(resumed.started_at, Some(START));
    assert_eq!(resumed.progress, Some(50));
    advance(&c, START + 1).await?;
    assert_eq!(read(&c, Some(id)).await?.unwrap().progress, Some(50));
    TEST_COMMAND_NOW
        .scope(START + 4, driver.step())
        .await
        .unwrap();
    let done = read(&c, Some(id)).await?.unwrap();
    assert!(matches!(done.status, CommandStatus::Succeeded));
    assert_eq!(done.completed_at, Some(START + 4));
    assert_eq!(done.progress, Some(100));
    assert!(!done.cancellable);
    assert!(cancel(&c, id, START + 5).await.is_err());

    let cancelled = enqueue(&c, CommandPriority::Normal, START + 5).await?;
    claim(&c, cancelled, START + 5).await?;
    advance(&c, START + 7).await?;
    cancel(&c, cancelled, START + 7).await?;
    advance(&c, START + 15).await?;
    let stopped = read(&c, Some(cancelled)).await?.unwrap();
    assert!(matches!(stopped.status, CommandStatus::Cancelled));
    assert!(matches!(stopped.priority, CommandPriority::Normal));
    assert_eq!(stopped.progress, Some(50));
    assert_eq!(stopped.completed_at, Some(START + 7));
    assert!(claim(&c, cancelled, START + 15).await.is_err());

    let shifted = enqueue(&c, CommandPriority::Normal, START + 16).await?;
    claim(&c, shifted, START + 16).await?;
    advance(&c, START).await?;
    assert!(matches!(
        read(&c, Some(shifted)).await?.unwrap().status,
        CommandStatus::Failed
    ));
    Ok(())
}
