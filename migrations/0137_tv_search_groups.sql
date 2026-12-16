-- A TV search is an immutable set of existing single-episode commands.
-- Keep the outcome when a user clears an individual terminal history row.
CREATE TABLE tv_search_groups (
 id TEXT PRIMARY KEY NOT NULL CHECK(length(id)=36),
 series_id INTEGER NOT NULL CHECK(series_id BETWEEN 1 AND 9007199254740991),
 season INTEGER CHECK(season BETWEEN 0 AND 65535),
 request_id TEXT UNIQUE CHECK(request_id IS NULL OR length(request_id)=36),
 indexer_id TEXT NOT NULL CHECK(length(indexer_id)=36),
 indexer_revision INTEGER NOT NULL CHECK(indexer_revision BETWEEN 1 AND 9007199254740991),
 created_at INTEGER NOT NULL CHECK(created_at>=0)
) STRICT;
CREATE TABLE tv_search_members (
 group_id TEXT NOT NULL REFERENCES tv_search_groups(id) ON DELETE CASCADE,
 episode_id INTEGER NOT NULL CHECK(episode_id BETWEEN 1 AND 9007199254740991),
 command_id TEXT NOT NULL UNIQUE CHECK(length(command_id)=36),
 status TEXT NOT NULL CHECK(status IN ('queued','running','retry_wait','succeeded','failed','cancelled')),
 error_code TEXT,
 PRIMARY KEY(group_id,episode_id)
) STRICT;
CREATE TRIGGER tv_search_member_admit BEFORE INSERT ON tv_search_members
WHEN NEW.status!='queued' OR NOT EXISTS (
 SELECT 1 FROM tv_search_groups g JOIN wanted_tv_scopes w ON w.command_id=NEW.command_id
 JOIN search_commands c ON c.id=w.command_id
 WHERE g.id=NEW.group_id AND g.series_id=w.series_id AND g.season IS w.season
 AND g.indexer_id=c.indexer_id AND g.indexer_revision=c.indexer_revision
 AND c.media_type='tv' AND c.requested_episode_id=NEW.episode_id AND c.status='queued'
)
BEGIN SELECT RAISE(ABORT,'invalid TV search member'); END;
CREATE TRIGGER tv_search_member_status AFTER UPDATE OF status,error_code ON search_commands
BEGIN
 UPDATE tv_search_members SET status=NEW.status,error_code=NEW.error_code
 WHERE command_id=NEW.id AND status IN ('queued','running','retry_wait');
END;
CREATE TRIGGER tv_search_member_removed AFTER DELETE ON search_commands
BEGIN
 UPDATE tv_search_members SET status='cancelled',error_code=NULL
 WHERE command_id=OLD.id AND status IN ('queued','running','retry_wait');
END;
