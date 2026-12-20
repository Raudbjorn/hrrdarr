-- The original housekeeping pass pruned terminal commands. Keep its
-- identifiers, ordering and recovery state when separating that owner from
-- daily maintenance. Preserve the original global retention and worker hooks.
CREATE TABLE maintenance_passes_new (
    id TEXT PRIMARY KEY CHECK(length(id)=36),
    task TEXT NOT NULL CHECK(task IN ('housekeeping','trim-commands','clear-cache','metadata-tv','metadata-movies')
        OR (task GLOB 'scene-[1-9]*' AND substr(task,7) NOT GLOB '*[^0-9]*')),
    status TEXT NOT NULL CHECK(status IN ('queued','running','succeeded','failed','cancelled')),
    created_at INTEGER NOT NULL,
    started_at INTEGER,
    completed_at INTEGER,
    next_run_at INTEGER,
    detail TEXT NOT NULL DEFAULT '' CHECK(length(detail)<=256),
    priority INTEGER NOT NULL DEFAULT 0 CHECK(priority IN (0,1)),
    legacy INTEGER NOT NULL DEFAULT 0 CHECK(legacy IN (0,1) AND (legacy=0 OR task='trim-commands')),
    CHECK((status IN ('queued','running')) = (completed_at IS NULL)),
    CHECK(status!='running' OR started_at IS NOT NULL)
) STRICT;

INSERT INTO maintenance_passes_new(rowid,id,task,status,created_at,started_at,completed_at,next_run_at,detail,priority,legacy)
SELECT rowid,id,CASE task WHEN 'housekeeping' THEN 'trim-commands' ELSE task END,
    status,created_at,started_at,completed_at,next_run_at,detail,
    task='housekeeping' AND completed_at IS NULL AND next_run_at IS NOT NULL,
    task='housekeeping'
FROM system_task_passes;

DROP TRIGGER system_pass_start;
DROP TRIGGER system_pass_finish;
DROP TRIGGER system_scene_finish;
DROP TRIGGER system_scene_reset;
DROP TRIGGER system_scene_removed;
DROP TABLE system_task_passes;
ALTER TABLE maintenance_passes_new RENAME TO system_task_passes;
CREATE UNIQUE INDEX system_pass_active ON system_task_passes(task) WHERE completed_at IS NULL;
CREATE INDEX system_pass_history ON system_task_passes(task);
CREATE TRIGGER system_pass_retention AFTER UPDATE OF completed_at ON system_task_passes
WHEN NEW.completed_at IS NOT NULL
BEGIN
    DELETE FROM system_task_passes WHERE rowid IN (
        -- Keep this completion and 1023 others even after a long run or clock adjustment.
        SELECT rowid FROM system_task_passes WHERE completed_at IS NOT NULL AND id<>NEW.id
        ORDER BY completed_at DESC,rowid DESC LIMIT -1 OFFSET 1023
    );
END;

CREATE TRIGGER system_pass_start AFTER UPDATE OF run_id ON library_refresh_schedules
WHEN OLD.run_id IS NULL AND NEW.run_id IS NOT NULL
BEGIN
    INSERT INTO system_task_passes(id,task,status,created_at,started_at)
        VALUES(NEW.run_id,'metadata-'||NEW.media_type,'running',NEW.started_at,NEW.started_at);
END;
CREATE TRIGGER system_pass_finish AFTER UPDATE OF run_id ON library_refresh_schedules
WHEN OLD.run_id IS NOT NULL AND NEW.run_id IS NULL
BEGIN
    UPDATE system_task_passes SET status=NEW.last_result,completed_at=NEW.completed_at,
        detail=printf('%d refreshed, %d failed, %d skipped',NEW.refreshed,NEW.failed,NEW.skipped)
    WHERE id=OLD.run_id AND task='metadata-'||NEW.media_type;
END;
CREATE TRIGGER system_scene_finish AFTER UPDATE OF running ON scene_refresh_schedules
WHEN OLD.running=1 AND NEW.running=0
BEGIN
    UPDATE system_task_passes SET completed_at=NEW.completed_at,
        status=CASE NEW.outcome WHEN 'succeeded' THEN 'succeeded' ELSE 'failed' END,
        detail=printf('%s, %d mapped',NEW.outcome,NEW.mapped)
    WHERE task='scene-'||NEW.series_id AND status='running';
END;
-- Retirement includes INSERT OR REPLACE, even when recursive triggers are off.
CREATE TRIGGER system_scene_reset AFTER INSERT ON scene_refresh_schedules
BEGIN
    DELETE FROM system_task_passes WHERE task='scene-'||NEW.series_id;
END;
CREATE TRIGGER system_scene_removed AFTER DELETE ON scene_refresh_schedules
BEGIN
    DELETE FROM system_task_passes WHERE task='scene-'||OLD.series_id;
END;

-- Recurrence survives the bounded receipt history. First activation supplies
-- the initial deadline for each task without resetting existing deadlines.
CREATE TABLE maintenance_schedules (
    task TEXT PRIMARY KEY CHECK(task IN ('housekeeping','trim-commands','clear-cache')),
    next_run_at INTEGER,
    last_run_at INTEGER,
    last_result TEXT CHECK(last_result IN ('succeeded','failed','cancelled')),
    last_id TEXT CHECK(length(last_id)=36)
) STRICT;
INSERT INTO maintenance_schedules(task) VALUES('housekeeping'),('trim-commands'),('clear-cache');
-- Bring a six-hour legacy deadline forward to the new five-minute period.
-- An earlier backlog retry remains due. A queued cancellation was never a run.
UPDATE maintenance_schedules
SET (next_run_at,last_run_at,last_result,last_id)=(
    SELECT min(coalesce(next_run_at,completed_at+300),completed_at+300),started_at,status,id
    FROM system_task_passes
    WHERE task='trim-commands' AND started_at IS NOT NULL AND completed_at IS NOT NULL
    ORDER BY rowid DESC LIMIT 1
)
WHERE task='trim-commands';

-- A catalog-only movie may have been added deliberately. Absence from the
-- library alone is not evidence it was removed. Track actual detachments
-- from this version onward. Never infer them from existing catalog rows.
CREATE TABLE maintenance_retired_movies (
    metadata_id INTEGER PRIMARY KEY REFERENCES movie_metadata(id) ON DELETE CASCADE
) STRICT;
CREATE TRIGGER maintenance_movie_detached AFTER DELETE ON movies
BEGIN
    INSERT INTO maintenance_retired_movies(metadata_id) VALUES(OLD.metadata_id)
        ON CONFLICT(metadata_id) DO NOTHING;
END;
CREATE TRIGGER maintenance_movie_attached AFTER INSERT ON movies
BEGIN
    DELETE FROM maintenance_retired_movies WHERE metadata_id=NEW.metadata_id;
END;
