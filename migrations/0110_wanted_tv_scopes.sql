-- Search authority outlives the seven-day admission receipt, including pending grabs.
CREATE TABLE wanted_tv_scopes (
 command_id TEXT PRIMARY KEY REFERENCES search_commands(id) ON DELETE CASCADE,
 series_id INTEGER NOT NULL CHECK(series_id BETWEEN 1 AND 9007199254740991),
 season INTEGER CHECK(season BETWEEN 0 AND 65535),
 kind TEXT NOT NULL CHECK(kind IN ('missing','cutoff'))
) STRICT;
CREATE TRIGGER wanted_tv_scope_insert BEFORE INSERT ON wanted_tv_scopes
WHEN NOT EXISTS (
 SELECT 1 FROM search_commands c JOIN episodes e ON e.id=c.requested_episode_id
 WHERE c.id=NEW.command_id AND c.media_type='tv' AND c.mode='automatic' AND c.status='queued'
 AND e.series_id=NEW.series_id AND (NEW.season IS NULL OR e.season=NEW.season)
)
BEGIN SELECT RAISE(ABORT,'invalid Wanted TV search scope'); END;
CREATE TRIGGER wanted_tv_scope_update BEFORE UPDATE ON wanted_tv_scopes
BEGIN SELECT RAISE(ABORT,'Wanted TV search scope is immutable'); END;
CREATE TRIGGER wanted_tv_scope_delete BEFORE DELETE ON wanted_tv_scopes
WHEN EXISTS(SELECT 1 FROM search_commands WHERE id=OLD.command_id)
BEGIN SELECT RAISE(ABORT,'Wanted TV scope belongs to its command'); END;
