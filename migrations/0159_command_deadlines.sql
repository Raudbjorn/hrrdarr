-- A manual or scheduled worker may finish after settings have changed. Keep
-- only the active binding and advance the exact policy that admitted the work.
CREATE TABLE schedule_bindings (
    kind TEXT NOT NULL CHECK(kind IN ('downloads','rss','backup','recycle')),
    command_id TEXT NOT NULL CHECK(length(command_id)=36),
    target TEXT NOT NULL,
    revision INTEGER NOT NULL,
    PRIMARY KEY(kind,command_id)
) STRICT;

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

CREATE TRIGGER rss_schedule_bind AFTER INSERT ON rss_commands
BEGIN
    INSERT INTO schedule_bindings
    SELECT 'rss',NEW.id,id,revision FROM rss_schedules
    WHERE enabled=1 AND media_type=NEW.media_type AND indexer_id=NEW.indexer_id
        AND indexer_revision=NEW.indexer_revision AND selection_kind=NEW.selection_kind
        AND client_id IS NEW.client_id AND client_revision IS NEW.client_revision;
END;
CREATE TRIGGER rss_schedule_finish AFTER UPDATE OF status ON rss_commands
WHEN OLD.completed_at IS NULL AND NEW.completed_at IS NOT NULL
BEGIN
    UPDATE rss_schedules
    SET next_run_at=NEW.completed_at+interval_seconds,last_run_at=NEW.started_at,error_code=NULL
    WHERE enabled=1 AND NEW.started_at IS NOT NULL AND NEW.error_code IS NOT 'provider_changed'
        AND (id,revision)=(SELECT target,revision FROM schedule_bindings WHERE kind='rss' AND command_id=NEW.id);
    DELETE FROM schedule_bindings WHERE kind='rss' AND command_id=NEW.id;
END;

CREATE TRIGGER scheduled_backup_bind AFTER INSERT ON backup_commands
WHEN NEW.backup_type='scheduled'
BEGIN
    INSERT INTO schedule_bindings SELECT 'backup',NEW.id,'backup',revision FROM backup_settings WHERE id=1;
END;
CREATE TRIGGER scheduled_backup_finish AFTER UPDATE OF status ON backup_commands
WHEN OLD.completed_at IS NULL AND NEW.completed_at IS NOT NULL AND NEW.backup_type='scheduled'
BEGIN
    UPDATE backup_settings SET next_backup_at=NEW.completed_at+interval_days*86400
    WHERE id=1 AND NEW.started_at IS NOT NULL
        AND revision=(SELECT revision FROM schedule_bindings WHERE kind='backup' AND command_id=NEW.id);
    DELETE FROM schedule_bindings WHERE kind='backup' AND command_id=NEW.id;
END;

CREATE TRIGGER recycle_schedule_bind AFTER INSERT ON recycle_bin_cleanup_commands
BEGIN
    INSERT INTO schedule_bindings SELECT 'recycle',NEW.id,media_type,revision FROM recycle_bin_settings
    WHERE media_type=NEW.media_type AND path IS NOT NULL AND cleanup_days>0;
END;
CREATE TRIGGER recycle_schedule_finish AFTER UPDATE OF status ON recycle_bin_cleanup_commands
WHEN OLD.completed_at IS NULL AND NEW.completed_at IS NOT NULL
BEGIN
    UPDATE recycle_bin_settings SET next_cleanup_at=NEW.completed_at+86400
    WHERE media_type=NEW.media_type AND NEW.started_at IS NOT NULL
        AND revision=(SELECT revision FROM schedule_bindings WHERE kind='recycle' AND command_id=NEW.id);
    DELETE FROM schedule_bindings WHERE kind='recycle' AND command_id=NEW.id;
END;

-- Capture reasons at execution, before health's own terminal retention can
-- remove command members. Startup, grace and scoped checks cannot shift due time.
CREATE TRIGGER health_schedule_finish BEFORE UPDATE OF status ON health_commands
WHEN OLD.completed_at IS NULL AND NEW.completed_at IS NOT NULL AND NEW.started_at IS NOT NULL
    AND EXISTS(SELECT 1 FROM health_checks WHERE scheduled=1)
    AND NOT EXISTS(
        SELECT 1 FROM health_checks h WHERE h.scheduled=1 AND NOT EXISTS(
            SELECT 1 FROM health_command_checks m WHERE m.command_id=NEW.id
              AND m.scope=h.scope AND m.check_key=h.check_key
              AND (m.captured_reasons & 6)!=0
        )
    )
BEGIN
    UPDATE health_lifecycle SET next_scheduled_at=NEW.completed_at+21600
    WHERE id=1 AND epoch=NEW.epoch;
END;
