-- A full pass owns a high-water mark and at most one active refresh per domain.
CREATE TABLE library_refresh_schedules(
    media_type TEXT PRIMARY KEY CHECK(media_type IN ('tv','movies')),
    interval_seconds INTEGER NOT NULL CHECK(interval_seconds=CASE media_type WHEN 'tv' THEN 43200 ELSE 86400 END),
    next_run_at INTEGER NOT NULL CHECK(next_run_at>=0),
    started_at INTEGER CHECK(started_at>=0),
    completed_at INTEGER CHECK(completed_at>=0),
    last_result TEXT CHECK(last_result IN ('succeeded','failed','cancelled')),
    run_id TEXT UNIQUE,
    cursor_id INTEGER NOT NULL DEFAULT 0 CHECK(cursor_id>=0),
    upper_id INTEGER,
    command_id TEXT REFERENCES metadata_refresh_commands(id),
    refreshed INTEGER NOT NULL DEFAULT 0 CHECK(refreshed>=0),
    failed INTEGER NOT NULL DEFAULT 0 CHECK(failed>=0),
    skipped INTEGER NOT NULL DEFAULT 0 CHECK(skipped>=0),
    CHECK((run_id IS NULL AND upper_id IS NULL AND cursor_id=0 AND command_id IS NULL)
       OR (run_id IS NOT NULL AND upper_id IS NOT NULL AND cursor_id<=upper_id AND started_at IS NOT NULL))
) STRICT;
INSERT INTO library_refresh_schedules(media_type,interval_seconds,next_run_at) VALUES
    ('tv',43200,unixepoch()+43200),('movies',86400,unixepoch()+86400);

-- A shared manual command survives cancellation of the pass. Remove the marker on manual reuse.
CREATE TABLE library_refresh_children(
    command_id TEXT PRIMARY KEY REFERENCES metadata_refresh_commands(id) ON DELETE CASCADE
) STRICT;

CREATE TRIGGER library_refresh_owner BEFORE UPDATE OF command_id ON library_refresh_schedules
WHEN NEW.command_id IS NOT NULL AND NOT EXISTS(
    SELECT 1 FROM metadata_refresh_commands WHERE id=NEW.command_id AND media_type=NEW.media_type
      AND coalesce(series_id,movie_id)=NEW.cursor_id AND status IN ('queued','running','retry_wait'))
BEGIN
    SELECT RAISE(ABORT,'invalid library refresh target');
END;

-- Preserve the outcome even if terminal command history is deleted before the next tick.
CREATE TRIGGER library_refresh_settle AFTER UPDATE OF status ON metadata_refresh_commands
WHEN NEW.status IN ('succeeded','failed','cancelled')
BEGIN
    UPDATE library_refresh_schedules SET command_id=NULL,
        refreshed=refreshed+(NEW.status='succeeded'),
        failed=failed+(NEW.status='failed'),
        skipped=skipped+(NEW.status='cancelled')
    WHERE command_id=NEW.id;
END;
