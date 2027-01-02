//! The local database owner is the sole release verifier. Store only task
//! outcomes, and revalidate the actual signed artifacts at every process start.
use super::*;
use crate::db::{Database, Error as StorageError};
use libsql::{Connection, params};
use tokio::time::Instant;

impl Checker {
    pub(super) async fn activate(self: &Arc<Self>, db: &Database) -> Result<(), StorageError> {
        let c = db.connect().await?;
        let at = chrono::Utc::now().timestamp();
        let previous=c.query("SELECT next_run_at FROM release_check_runs WHERE next_run_at IS NOT NULL ORDER BY rowid DESC LIMIT 1",()).await?
            .next().await?.map(|r|r.get::<i64>(0)).transpose()?;
        // Completing an interruption can evict the last settled receipt in the same write.
        c.execute(
            "UPDATE release_check_runs SET status='failed',completed_at=?,next_run_at=?,
             detail='Release check interrupted.' WHERE completed_at IS NULL",
            params![at, previous],
        )
        .await?;
        let id = self
            .reserve(&c, false, at)
            .await?
            .ok_or("release check already active")?;
        self.launch(id, false, previous.filter(|&due| due > at));
        let mut updates = self.report.subscribe();
        let weak = Arc::downgrade(self);
        tokio::spawn(async move {
            loop {
                let Some(wake) = updates.borrow_and_update().wake else {
                    if updates.changed().await.is_err() {
                        return;
                    }
                    continue;
                };
                tokio::select! {
                    biased;
                    result=updates.changed()=>if result.is_err(){return},
                    _=tokio::time::sleep_until(wake)=>{
                        let Some(checker)=weak.upgrade() else {return};
                        if checker.request(false).await.is_err() {
                            eprintln!("event=release_check_admission_failed");
                            tokio::time::sleep(Duration::from_secs(60)).await;
                        }
                    }
                }
            }
        });
        Ok(())
    }

    pub(crate) async fn reserve(
        &self,
        c: &Connection,
        manual: bool,
        at: i64,
    ) -> Result<Option<Uuid>, libsql::Error> {
        if !self.enabled() || self.report.borrow().checking {
            return Ok(None);
        }
        let id = Uuid::new_v4();
        let inserted=c.execute("INSERT INTO release_check_runs(id,priority,started_at)
            SELECT ?,?,? WHERE NOT EXISTS(SELECT 1 FROM release_check_runs WHERE completed_at IS NULL)",
            params![id.to_string(),i64::from(manual),at]).await?;
        Ok((inserted == 1).then_some(id))
    }

    pub(super) async fn request(self: &Arc<Self>, manual: bool) -> Result<(), StorageError> {
        let db = self.db.upgrade().ok_or("database closed")?;
        let c = db.connect().await?;
        let at = chrono::Utc::now().timestamp();
        if let Some(id) = self.reserve(&c, manual, at).await? {
            self.launch(id, manual, None);
        }
        Ok(())
    }

    pub(super) async fn settle(
        &self,
        id: Uuid,
        result: &ReleaseCheckResult,
        at: i64,
        due: i64,
    ) -> Result<(), StorageError> {
        let (status, detail) = match result {
            ReleaseCheckResult::Current => ("succeeded", "Up to date.".into()),
            ReleaseCheckResult::Available { version, .. } => {
                ("succeeded", format!("Version {version} available."))
            }
            ReleaseCheckResult::Failed { reason } => ("failed", reason.to_string()),
        };
        let db = self.db.upgrade().ok_or("database closed")?;
        let c = db.connect().await?;
        if c.execute(
            "UPDATE release_check_runs SET status=?,detail=?,completed_at=?,next_run_at=?
            WHERE id=? AND completed_at IS NULL",
            params![status, detail, at, due, id.to_string()],
        )
        .await?
            != 1
        {
            return Err("release check lost ownership".into());
        }
        Ok(())
    }
}

pub(super) fn wake(at: i64, due: i64) -> Instant {
    Instant::now()
        + Duration::from_secs(due.saturating_sub(at).clamp(0, INTERVAL.as_secs() as i64) as u64)
}
