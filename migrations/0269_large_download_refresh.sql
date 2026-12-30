-- Preserve existing receipts and dated observations without firing publication triggers.
CREATE TEMP TABLE saved_commands AS SELECT * FROM commands;
DROP TABLE commands;
CREATE TABLE commands (
 id TEXT PRIMARY KEY NOT NULL CHECK(length(id)=36 AND substr(id,9,1)='-' AND substr(id,14,1)='-' AND substr(id,19,1)='-' AND substr(id,24,1)='-' AND length(replace(id,'-',''))=32 AND replace(id,'-','') NOT GLOB '*[^0-9a-f]*'),
 name TEXT NOT NULL DEFAULT 'refresh_downloads' CHECK(name='refresh_downloads'),
 provider_id TEXT NOT NULL,
 media_type TEXT NOT NULL CHECK(media_type IN ('tv','movies')),
 provider_revision INTEGER NOT NULL CHECK(typeof(provider_revision)='integer' AND provider_revision BETWEEN 1 AND 9007199254740991),
 priority INTEGER NOT NULL DEFAULT 0 CHECK(typeof(priority)='integer' AND priority IN (0,1)),
 status TEXT NOT NULL DEFAULT 'queued' CHECK(status IN ('queued','running','retry_wait','succeeded','failed','cancelled')),
 attempts INTEGER NOT NULL DEFAULT 0 CHECK(typeof(attempts)='integer' AND attempts BETWEEN 0 AND 3),
 next_attempt_at INTEGER NOT NULL CHECK(typeof(next_attempt_at)='integer' AND next_attempt_at BETWEEN 0 AND 9007199254740991),
 created_at INTEGER NOT NULL CHECK(typeof(created_at)='integer' AND created_at BETWEEN 0 AND 9007199254740991),
 started_at INTEGER CHECK(started_at IS NULL OR (typeof(started_at)='integer' AND started_at BETWEEN 0 AND 9007199254740991)),
 completed_at INTEGER CHECK(completed_at IS NULL OR (typeof(completed_at)='integer' AND completed_at BETWEEN 0 AND 9007199254740991)),
 error_code TEXT CHECK(error_code IS NULL OR error_code IN ('interrupted','provider_changed','provider_unavailable','refresh_timeout','refresh_failed','refresh_limit','storage_error')),
 items_observed INTEGER NOT NULL DEFAULT 0 CHECK(typeof(items_observed)='integer' AND items_observed BETWEEN 0 AND 10000), origin TEXT NOT NULL DEFAULT 'legacy_unknown' CHECK(origin IN ('legacy_unknown','automatic','manual')), manual_bypass INTEGER NOT NULL DEFAULT 0 CHECK(typeof(manual_bypass)='integer' AND manual_bypass IN (0,1)),
 CHECK((status IN ('queued','running','retry_wait') AND completed_at IS NULL) OR (status IN ('succeeded','failed','cancelled') AND completed_at IS NOT NULL)),
 CHECK(status!='queued' OR (attempts=0 AND started_at IS NULL)),
 CHECK(status NOT IN ('running','succeeded','retry_wait') OR (attempts>0 AND started_at IS NOT NULL)),
 CHECK(status!='retry_wait' OR attempts<3),
 CHECK((status IN ('failed','retry_wait') AND error_code IS NOT NULL) OR (status NOT IN ('failed','retry_wait') AND error_code IS NULL)),
 CHECK(status='succeeded' OR items_observed=0)
);
INSERT INTO commands SELECT * FROM saved_commands;
DROP TABLE saved_commands;

CREATE TEMP TABLE saved_download_refresh_snapshots AS SELECT * FROM download_refresh_snapshots;
DROP TABLE download_refresh_snapshots;
CREATE TABLE download_refresh_snapshots (
 provider_id TEXT NOT NULL,
 media_type TEXT NOT NULL CHECK(media_type IN ('tv','movies')),
 provider_revision INTEGER NOT NULL CHECK(typeof(provider_revision)='integer' AND provider_revision BETWEEN 1 AND 9007199254740991),
 observed_at INTEGER NOT NULL CHECK(typeof(observed_at)='integer' AND observed_at BETWEEN 0 AND 9007199254740991),
 command_id TEXT REFERENCES commands(id) ON DELETE SET NULL,
 items_json TEXT NOT NULL CHECK(typeof(items_json)='text' AND length(CAST(items_json AS BLOB))<=8388608 AND json_valid(items_json) AND json_type(items_json)='array' AND json_array_length(items_json)<=10000),
 PRIMARY KEY(provider_id,media_type),
 FOREIGN KEY(provider_id,media_type) REFERENCES provider_scopes(provider_id,media_type) ON DELETE CASCADE
);
INSERT INTO download_refresh_snapshots SELECT * FROM saved_download_refresh_snapshots;
DROP TABLE saved_download_refresh_snapshots;

CREATE TRIGGER commands_admit BEFORE INSERT ON commands
BEGIN
 SELECT CASE WHEN (SELECT count(*) FROM commands WHERE status IN ('queued','running','retry_wait'))+(SELECT count(*) FROM metadata_refresh_commands WHERE status IN ('queued','running','retry_wait'))+(SELECT count(*) FROM blocklist_clear_commands WHERE status IN ('queued','running','retry_wait'))+(SELECT count(*) FROM rss_commands WHERE status IN ('queued','running','retry_wait'))+(SELECT count(*) FROM search_commands WHERE status IN ('queued','running','retry_wait'))+(SELECT count(*) FROM manual_import_commands WHERE status IN ('queued','running','retry_wait'))+(SELECT count(*) FROM quality_reset_commands WHERE status IN ('queued','running','retry_wait'))+(SELECT count(*) FROM rescan_commands WHERE status IN ('queued','running','retry_wait'))+(SELECT count(*) FROM health_commands WHERE status IN ('queued','running','retry_wait'))+(SELECT count(*) FROM downloaded_scan_commands WHERE status IN ('queued','running','retry_wait'))+(SELECT count(*) FROM recycle_bin_cleanup_commands WHERE status IN ('queued','running','retry_wait'))+(SELECT count(*) FROM rename_commands WHERE status IN ('queued','running','retry_wait'))>=1024 THEN RAISE(ABORT,'command capacity reached') END;
 SELECT CASE WHEN NEW.status!='queued' OR NEW.attempts!=0 THEN RAISE(ABORT,'commands must be enqueued') END;
 SELECT CASE WHEN NOT EXISTS(SELECT 1 FROM providers p JOIN provider_scopes s ON s.provider_id=p.id WHERE p.id=NEW.provider_id AND p.revision=NEW.provider_revision AND p.enabled=1 AND p.implementation IN (SELECT implementation FROM provider_implementations WHERE kind='download_client') AND s.media_type=NEW.media_type) THEN RAISE(ABORT,'invalid refresh provider scope or revision') END;
END;
CREATE TRIGGER commands_backoff_identity BEFORE UPDATE ON commands BEGIN
 SELECT CASE WHEN NEW.origin IS NOT OLD.origin THEN RAISE(ABORT,'command origin is immutable') END;
 SELECT CASE WHEN NEW.manual_bypass IS NOT OLD.manual_bypass AND NOT (OLD.origin='automatic' AND OLD.status IN ('queued','running','retry_wait') AND OLD.manual_bypass=0 AND NEW.manual_bypass=1 AND NEW.id IS OLD.id AND NEW.name IS OLD.name AND NEW.provider_id IS OLD.provider_id AND NEW.media_type IS OLD.media_type AND NEW.provider_revision IS OLD.provider_revision AND NEW.priority IS OLD.priority AND NEW.status IS OLD.status AND NEW.attempts IS OLD.attempts AND NEW.next_attempt_at IS OLD.next_attempt_at AND NEW.created_at IS OLD.created_at AND NEW.started_at IS OLD.started_at AND NEW.completed_at IS OLD.completed_at AND NEW.error_code IS OLD.error_code AND NEW.items_observed IS OLD.items_observed AND NEW.origin IS OLD.origin) THEN RAISE(ABORT,'invalid manual bypass promotion') END;
END;
CREATE TRIGGER commands_delete_terminal BEFORE DELETE ON commands WHEN OLD.status IN ('queued','running','retry_wait')
BEGIN SELECT RAISE(ABORT,'active commands cannot be deleted'); END;
CREATE TRIGGER commands_transition BEFORE UPDATE ON commands
WHEN NOT (OLD.origin='automatic' AND OLD.status IN ('queued','running','retry_wait') AND OLD.manual_bypass=0 AND NEW.manual_bypass=1 AND NEW.id IS OLD.id AND NEW.name IS OLD.name AND NEW.provider_id IS OLD.provider_id AND NEW.media_type IS OLD.media_type AND NEW.provider_revision IS OLD.provider_revision AND NEW.priority IS OLD.priority AND NEW.status IS OLD.status AND NEW.attempts IS OLD.attempts AND NEW.next_attempt_at IS OLD.next_attempt_at AND NEW.created_at IS OLD.created_at AND NEW.started_at IS OLD.started_at AND NEW.completed_at IS OLD.completed_at AND NEW.error_code IS OLD.error_code AND NEW.items_observed IS OLD.items_observed AND NEW.origin IS OLD.origin)
BEGIN
 SELECT CASE WHEN NEW.id IS NOT OLD.id OR NEW.name IS NOT OLD.name OR NEW.provider_id IS NOT OLD.provider_id OR NEW.media_type IS NOT OLD.media_type OR NEW.provider_revision IS NOT OLD.provider_revision OR NEW.created_at IS NOT OLD.created_at OR NEW.priority IS NOT OLD.priority THEN RAISE(ABORT,'command identity is immutable') END;
 SELECT CASE WHEN NOT ((OLD.status IN ('queued','retry_wait') AND NEW.status IN ('running','cancelled','failed')) OR (OLD.status='running' AND NEW.status IN ('running','retry_wait','succeeded','failed','cancelled'))) THEN RAISE(ABORT,'invalid command transition') END;
 SELECT CASE WHEN NEW.attempts != OLD.attempts + CASE WHEN NEW.status='running' AND OLD.status IN ('queued','retry_wait') THEN 1 ELSE 0 END THEN RAISE(ABORT,'invalid command attempt counter') END;
 SELECT CASE WHEN NEW.status IN ('running','succeeded') AND NOT EXISTS(SELECT 1 FROM providers p JOIN provider_scopes s ON s.provider_id=p.id WHERE p.id=NEW.provider_id AND p.revision=NEW.provider_revision AND p.enabled=1 AND p.implementation IN (SELECT implementation FROM provider_implementations WHERE kind='download_client') AND s.media_type=NEW.media_type) THEN RAISE(ABORT,'stale refresh command') END;
END;
CREATE TRIGGER downloads_schedule_bind AFTER INSERT ON commands
BEGIN
    INSERT INTO schedule_bindings
    SELECT 'downloads',NEW.id,provider_id,revision FROM download_refresh_schedules
    WHERE enabled=1 AND provider_id=NEW.provider_id AND media_type=NEW.media_type
        AND provider_revision=NEW.provider_revision;
END;
CREATE TRIGGER downloads_schedule_finish AFTER UPDATE OF status ON commands
WHEN OLD.completed_at IS NULL AND NEW.completed_at IS NOT NULL
BEGIN
    UPDATE download_refresh_schedules
    SET next_run_at=NEW.completed_at+interval_seconds,last_run_at=NEW.started_at,error_code=NULL
    WHERE enabled=1 AND provider_id=NEW.provider_id AND media_type=NEW.media_type
        AND provider_revision=NEW.provider_revision AND NEW.started_at IS NOT NULL
        AND NEW.error_code IS NOT 'provider_changed'
        AND revision=(SELECT revision FROM schedule_bindings WHERE kind='downloads' AND command_id=NEW.id);
    DELETE FROM schedule_bindings WHERE kind='downloads' AND command_id=NEW.id;
END;
CREATE TRIGGER queue_refresh_failure AFTER UPDATE OF status ON commands
 WHEN NEW.status IN ('failed','retry_wait') AND OLD.status!=NEW.status
BEGIN
 INSERT INTO queue_refresh_failures
 SELECT provider_id,media_type,coalesce(NEW.completed_at,unixepoch()),NEW.error_code
 FROM download_refresh_snapshots
 WHERE provider_id=NEW.provider_id AND media_type=NEW.media_type AND provider_revision=NEW.provider_revision
 ON CONFLICT(provider_id,media_type) DO UPDATE SET failed_at=excluded.failed_at,error_code=excluded.error_code;
END;
CREATE TRIGGER queue_refresh_recovered AFTER UPDATE OF observed_at ON download_refresh_snapshots
BEGIN
 DELETE FROM queue_refresh_failures WHERE provider_id=NEW.provider_id AND media_type=NEW.media_type;
END;
CREATE TRIGGER queue_removals_expire AFTER UPDATE OF command_id ON download_refresh_snapshots
BEGIN
 DELETE FROM queue_removals WHERE provider_id=NEW.provider_id AND media_type=NEW.media_type
   AND status NOT IN ('pending','running') AND command_id IS NOT NEW.command_id;
END;
CREATE TRIGGER refresh_snapshot_insert BEFORE INSERT ON download_refresh_snapshots
BEGIN
 SELECT CASE WHEN (SELECT count(*) FROM download_refresh_snapshots)>=64 AND NOT EXISTS(SELECT 1 FROM download_refresh_snapshots WHERE provider_id=NEW.provider_id AND media_type=NEW.media_type) THEN RAISE(ABORT,'refresh snapshot capacity reached') END;
 SELECT CASE WHEN NOT EXISTS(SELECT 1 FROM providers WHERE id=NEW.provider_id AND revision=NEW.provider_revision AND enabled=1 AND implementation IN (SELECT implementation FROM provider_implementations WHERE kind='download_client')) THEN RAISE(ABORT,'stale refresh snapshot') END;
 SELECT CASE WHEN NEW.command_id IS NULL OR NOT EXISTS(SELECT 1 FROM commands WHERE id=NEW.command_id AND provider_id=NEW.provider_id AND media_type=NEW.media_type AND provider_revision=NEW.provider_revision AND status='succeeded' AND items_observed=json_array_length(NEW.items_json)) THEN RAISE(ABORT,'snapshot command mismatch') END;
 SELECT CASE WHEN EXISTS(SELECT 1 FROM json_each(NEW.items_json) WHERE type!='object' OR json_extract(value,'$.domain') IS NOT NEW.media_type OR json_type(value,'$.hash') IS NOT 'text' OR length(json_extract(value,'$.hash')) NOT IN (40,64) OR json_extract(value,'$.hash') GLOB '*[^0-9a-f]*') OR (SELECT count(*) FROM json_each(NEW.items_json))!=(SELECT count(DISTINCT json_extract(value,'$.hash')) FROM json_each(NEW.items_json)) THEN RAISE(ABORT,'invalid snapshot domain or download identity') END;
END;
CREATE TRIGGER refresh_snapshot_update BEFORE UPDATE ON download_refresh_snapshots
BEGIN
 SELECT CASE WHEN NEW.provider_id IS NOT OLD.provider_id OR NEW.media_type IS NOT OLD.media_type THEN RAISE(ABORT,'snapshot identity is immutable') END;
 SELECT CASE WHEN NOT EXISTS(SELECT 1 FROM providers WHERE id=NEW.provider_id AND revision=NEW.provider_revision AND enabled=1 AND implementation IN (SELECT implementation FROM provider_implementations WHERE kind='download_client')) THEN RAISE(ABORT,'stale refresh snapshot') END;
 SELECT CASE WHEN NEW.command_id IS NOT NULL AND NOT EXISTS(SELECT 1 FROM commands WHERE id=NEW.command_id AND provider_id=NEW.provider_id AND media_type=NEW.media_type AND provider_revision=NEW.provider_revision AND status='succeeded' AND items_observed=json_array_length(NEW.items_json)) THEN RAISE(ABORT,'snapshot command mismatch') END;
 SELECT CASE WHEN NEW.command_id IS NULL AND (NEW.provider_revision IS NOT OLD.provider_revision OR NEW.observed_at IS NOT OLD.observed_at OR NEW.items_json IS NOT OLD.items_json) THEN RAISE(ABORT,'snapshot replacement requires a command') END;
 SELECT CASE WHEN EXISTS(SELECT 1 FROM json_each(NEW.items_json) WHERE type!='object' OR json_extract(value,'$.domain') IS NOT NEW.media_type OR json_type(value,'$.hash') IS NOT 'text' OR length(json_extract(value,'$.hash')) NOT IN (40,64) OR json_extract(value,'$.hash') GLOB '*[^0-9a-f]*') OR (SELECT count(*) FROM json_each(NEW.items_json))!=(SELECT count(DISTINCT json_extract(value,'$.hash')) FROM json_each(NEW.items_json)) THEN RAISE(ABORT,'invalid snapshot domain or download identity') END;
END;
CREATE TRIGGER system_event_download AFTER UPDATE OF status ON commands
WHEN OLD.status<>NEW.status AND (
 NEW.origin!='automatic' OR NEW.manual_bypass=1 OR NEW.status IN ('retry_wait','failed','cancelled')
 OR (NEW.status='succeeded' AND (
   NEW.attempts>1 OR (
     -- One active refresh per scope. The system_download_runs index orders ties by insertion.
     SELECT status FROM commands
     WHERE provider_id=NEW.provider_id AND media_type=NEW.media_type
       AND provider_revision=NEW.provider_revision AND rowid<NEW.rowid
       AND status IN ('failed','succeeded')
     ORDER BY rowid DESC LIMIT 1
   )='failed'
 ))
) BEGIN
 INSERT INTO system_events(scope,source,state,level,command_id,error_code,library_id,subject)
 VALUES (NEW.media_type,'download',NEW.status,CASE NEW.status WHEN 'failed' THEN 'error' WHEN 'retry_wait' THEN 'warn' ELSE 'info' END,
 NEW.id,NEW.error_code,NULL,
 nullif(substr((SELECT name FROM providers WHERE id=NEW.provider_id),1,300),''));
END;
CREATE UNIQUE INDEX commands_active_scope ON commands(provider_id,media_type) WHERE status IN ('queued','running','retry_wait');
CREATE INDEX commands_history ON commands(created_at,id);
CREATE INDEX commands_ready ON commands(status,next_attempt_at,priority,created_at,id);
CREATE INDEX system_download_runs ON commands(provider_id,media_type,provider_revision);
