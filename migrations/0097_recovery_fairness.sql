-- Recovery traversal fairness (#52) and permit-wait accounting for recycle-bin cleanup (#65).
--
-- Bounded deletion recovery and startup upgrade-recycle recovery select unfinished journals among
-- rows whose retry time has come, fewest recovery attempts first, then oldest. Each pass that
-- leaves a row unfinished counts one attempt and backs the row off, so a prefix of permanently
-- blocked rows can no longer occupy every bounded pass. Phases and error codes are unchanged.
ALTER TABLE file_deletions ADD COLUMN recovery_attempts INTEGER NOT NULL DEFAULT 0
 CHECK(typeof(recovery_attempts)='integer' AND recovery_attempts BETWEEN 0 AND 9007199254740991);
ALTER TABLE file_deletions ADD COLUMN recovery_next_at INTEGER
 CHECK(recovery_next_at IS NULL OR (typeof(recovery_next_at)='integer' AND recovery_next_at BETWEEN 0 AND 9007199254740991));
ALTER TABLE upgrade_recycles ADD COLUMN recovery_attempts INTEGER NOT NULL DEFAULT 0
 CHECK(typeof(recovery_attempts)='integer' AND recovery_attempts BETWEEN 0 AND 9007199254740991);
ALTER TABLE upgrade_recycles ADD COLUMN recovery_next_at INTEGER
 CHECK(recovery_next_at IS NULL OR (typeof(recovery_next_at)='integer' AND recovery_next_at BETWEEN 0 AND 9007199254740991));
-- NULL means never attempted; zero means the deadline has elapsed and the retry is ready.
-- The worker can seek a bounded page of elapsed deadlines, then read ready rows in fair order.
CREATE INDEX file_deletions_due ON file_deletions(recovery_next_at,id)
 WHERE phase IN ('admitted','copied','committed');
CREATE INDEX upgrade_recycles_due ON upgrade_recycles(recovery_next_at,id)
 WHERE phase IN ('admitted','copied');
CREATE INDEX file_deletions_ready ON file_deletions(recovery_attempts,created_at,id)
 WHERE phase IN ('admitted','copied','committed') AND coalesce(recovery_next_at,0)=0;
CREATE INDEX upgrade_recycles_ready ON upgrade_recycles(recovery_attempts,created_at,id)
 WHERE phase IN ('admitted','copied') AND coalesce(recovery_next_at,0)=0;

-- A cleanup command that finds the shared file-effect permit busy is deferred before it is
-- claimed: it keeps its status and execution attempts, counts the deferral, and records when it
-- first started waiting (cleared on claim). The wait does not expire.
ALTER TABLE recycle_bin_cleanup_commands ADD COLUMN busy_deferrals INTEGER NOT NULL DEFAULT 0
 CHECK(typeof(busy_deferrals)='integer' AND busy_deferrals BETWEEN 0 AND 9007199254740991);
ALTER TABLE recycle_bin_cleanup_commands ADD COLUMN waiting_since INTEGER
 CHECK(waiting_since IS NULL OR (typeof(waiting_since)='integer' AND waiting_since BETWEEN 0 AND 9007199254740991));

-- Same rules as 0060, plus one transition: a queued or retry-wait command may stay in its status
-- when it is deferred for the permit (one more deferral, a later or equal readiness time, and no
-- change to its attempt, start or error state).
DROP TRIGGER recycle_bin_cleanup_transition;
CREATE TRIGGER recycle_bin_cleanup_transition BEFORE UPDATE ON recycle_bin_cleanup_commands
BEGIN
 SELECT CASE WHEN NEW.id IS NOT OLD.id OR NEW.name IS NOT OLD.name OR NEW.media_type IS NOT OLD.media_type OR NEW.origin IS NOT OLD.origin OR NEW.created_at IS NOT OLD.created_at OR NEW.priority IS NOT OLD.priority THEN RAISE(ABORT,'command identity is immutable') END;
 SELECT CASE WHEN NOT ((OLD.status IN ('queued','retry_wait') AND NEW.status IN ('running','cancelled','failed')) OR (OLD.status='running' AND NEW.status IN ('running','retry_wait','succeeded','failed','cancelled')) OR (OLD.status IN ('queued','retry_wait') AND NEW.status=OLD.status AND NEW.busy_deferrals=OLD.busy_deferrals+1 AND NEW.next_attempt_at>=OLD.next_attempt_at AND NEW.started_at IS OLD.started_at AND NEW.error_code IS OLD.error_code)) THEN RAISE(ABORT,'invalid command transition') END;
 SELECT CASE WHEN NEW.attempts != OLD.attempts + CASE WHEN NEW.status='running' AND OLD.status IN ('queued','retry_wait') THEN 1 ELSE 0 END THEN RAISE(ABORT,'invalid command attempt counter') END;
 SELECT CASE WHEN NEW.busy_deferrals < OLD.busy_deferrals THEN RAISE(ABORT,'invalid busy deferral counter') END;
END;
