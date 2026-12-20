-- Most schedules already own command history. Keep bounded receipts for the
-- three worker passes that otherwise lose their identity at completion.
CREATE TABLE system_task_passes (
    id TEXT PRIMARY KEY CHECK(length(id)=36),
    task TEXT NOT NULL CHECK(task IN ('housekeeping','metadata-tv','metadata-movies')
        OR (task GLOB 'scene-[1-9]*' AND substr(task,7) NOT GLOB '*[^0-9]*')),
    status TEXT NOT NULL CHECK(status IN ('queued','running','succeeded','failed','cancelled')),
    created_at INTEGER NOT NULL,
    started_at INTEGER,
    completed_at INTEGER,
    next_run_at INTEGER,
    detail TEXT NOT NULL DEFAULT '' CHECK(length(detail)<=256),
    CHECK((status IN ('queued','running')) = (completed_at IS NULL)),
    CHECK(status!='running' OR started_at IS NOT NULL)
) STRICT;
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

INSERT INTO system_task_passes(id,task,status,created_at,started_at)
    SELECT run_id,'metadata-'||media_type,'running',started_at,started_at
    FROM library_refresh_schedules WHERE run_id IS NOT NULL;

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

-- Use the scoped key and insertion order for one bounded lookup per schedule.
CREATE INDEX system_download_runs ON commands(provider_id,media_type,provider_revision);
CREATE INDEX system_rss_runs ON rss_commands(indexer_id,media_type,selection_kind,client_id,indexer_revision,client_revision);
CREATE INDEX system_cleanup_runs ON recycle_bin_cleanup_commands(media_type);
