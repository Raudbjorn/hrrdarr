-- A disabled series still needs a revision so delayed enables cannot undo a later disable.
CREATE TABLE scene_refresh_schedules (
    series_id INTEGER PRIMARY KEY REFERENCES series(id) ON DELETE CASCADE,
    tvdb_id INTEGER CHECK(tvdb_id BETWEEN 1 AND 2147483647),
    revision TEXT UNIQUE NOT NULL DEFAULT (lower(hex(randomblob(16)))),
    next_run_at INTEGER CHECK(next_run_at>=0),
    running INTEGER NOT NULL DEFAULT 0 CHECK(running IN (0,1)),
    started_at INTEGER CHECK(started_at>=0),
    completed_at INTEGER CHECK(completed_at>=0),
    outcome TEXT CHECK(outcome IN ('succeeded','ambiguous','unresolved','invalid_response',
        'unavailable','rate_limited','interrupted','storage_error')),
    mapped INTEGER NOT NULL DEFAULT 0 CHECK(mapped BETWEEN 0 AND 10000),
    CHECK((tvdb_id IS NULL)=(next_run_at IS NULL)),
    CHECK(tvdb_id IS NOT NULL OR (started_at IS NULL AND completed_at IS NULL)),
    CHECK(running=0 OR started_at IS NOT NULL),
    CHECK((completed_at IS NULL)=(outcome IS NULL)),
    CHECK(mapped=0 OR outcome='succeeded')
) STRICT;
CREATE INDEX scene_refresh_due ON scene_refresh_schedules(running,next_run_at);
INSERT INTO scene_refresh_schedules(series_id) SELECT id FROM series;
CREATE TRIGGER scene_refresh_created AFTER INSERT ON series
BEGIN
    INSERT INTO scene_refresh_schedules(series_id) VALUES(NEW.id);
END;

CREATE TRIGGER scene_refresh_target BEFORE INSERT ON scene_refresh_schedules
WHEN NEW.tvdb_id IS NOT NULL AND NOT EXISTS(SELECT 1 FROM series s JOIN library_settings l ON l.series_id=s.id
    WHERE s.id=NEW.series_id AND s.tvdb_id=NEW.tvdb_id AND l.use_scene_numbering=1)
BEGIN
    SELECT RAISE(ABORT,'invalid scene refresh target');
END;
-- Re-enabling the preference or reusing an ID must not resurrect an earlier consent.
CREATE TRIGGER scene_refresh_identity AFTER UPDATE OF tvdb_id ON series
WHEN OLD.tvdb_id IS NOT NEW.tvdb_id
BEGIN
    INSERT OR REPLACE INTO scene_refresh_schedules(series_id) VALUES(OLD.id);
END;
CREATE TRIGGER scene_refresh_preference AFTER UPDATE OF series_id,use_scene_numbering ON library_settings
WHEN OLD.series_id IS NOT NULL AND (OLD.series_id IS NOT NEW.series_id OR OLD.use_scene_numbering IS NOT NEW.use_scene_numbering)
BEGIN
    INSERT OR REPLACE INTO scene_refresh_schedules(series_id) VALUES(OLD.series_id);
END;
CREATE TRIGGER scene_refresh_removed AFTER DELETE ON library_settings
WHEN OLD.series_id IS NOT NULL
BEGIN
    INSERT OR REPLACE INTO scene_refresh_schedules(series_id) VALUES(OLD.series_id);
END;
