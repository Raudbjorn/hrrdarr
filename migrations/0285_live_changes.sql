-- Bounded change notifications, committed with the mutation even when no Connect provider is enabled.
CREATE TABLE live_changes (
 sequence INTEGER PRIMARY KEY AUTOINCREMENT,
 scope TEXT NOT NULL CHECK(scope IN ('tv','movies','system')),
 entity TEXT NOT NULL,
 action TEXT NOT NULL,
 resource_id INTEGER
) STRICT;
CREATE TRIGGER live_changes_trim AFTER INSERT ON live_changes
BEGIN
 DELETE FROM live_changes WHERE sequence <= NEW.sequence-4096;
END;
CREATE TRIGGER live_series_insert AFTER INSERT ON series
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id) VALUES('tv','series','updated',NEW.id);
END;
CREATE TRIGGER live_series_update AFTER UPDATE ON series
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id) VALUES('tv','series','updated',NEW.id);
END;
CREATE TRIGGER live_series_delete AFTER DELETE ON series
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id) VALUES('tv','series','deleted',OLD.id);
END;
CREATE TRIGGER live_movies_insert AFTER INSERT ON movies
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id) VALUES('movies','movie','updated',NEW.id);
END;
CREATE TRIGGER live_movies_update AFTER UPDATE ON movies
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id) VALUES('movies','movie','updated',NEW.id);
END;
CREATE TRIGGER live_movies_delete AFTER DELETE ON movies
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id) VALUES('movies','movie','deleted',OLD.id);
END;
CREATE TRIGGER live_episodes_insert AFTER INSERT ON episodes
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id) VALUES('tv','episode','updated',NEW.id);
END;
CREATE TRIGGER live_episodes_update AFTER UPDATE ON episodes
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id) VALUES('tv','episode','updated',NEW.id);
END;
CREATE TRIGGER live_episodes_delete AFTER DELETE ON episodes
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id) VALUES('tv','episode','deleted',OLD.id);
END;
CREATE TRIGGER live_episode_files_insert AFTER INSERT ON episode_files
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id) VALUES('tv','episodefile','updated',NEW.id);
END;
CREATE TRIGGER live_episode_files_update AFTER UPDATE ON episode_files
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id) VALUES('tv','episodefile','updated',NEW.id);
END;
CREATE TRIGGER live_episode_files_delete AFTER DELETE ON episode_files
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id) VALUES('tv','episodefile','deleted',OLD.id);
END;
CREATE TRIGGER live_movie_files_insert AFTER INSERT ON movie_files
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id) VALUES('movies','moviefile','updated',NEW.id);
END;
CREATE TRIGGER live_movie_files_update AFTER UPDATE ON movie_files
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id) VALUES('movies','moviefile','updated',NEW.id);
END;
CREATE TRIGGER live_movie_files_delete AFTER DELETE ON movie_files
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id) VALUES('movies','moviefile','deleted',OLD.id);
END;
CREATE TRIGGER live_download_refresh_snapshots_insert AFTER INSERT ON download_refresh_snapshots
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id) VALUES(NEW.media_type,'queue','sync',NULL);
END;
CREATE TRIGGER live_download_refresh_snapshots_update AFTER UPDATE ON download_refresh_snapshots
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id) VALUES(NEW.media_type,'queue','sync',NULL);
END;
CREATE TRIGGER live_download_refresh_snapshots_delete AFTER DELETE ON download_refresh_snapshots
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id) VALUES(OLD.media_type,'queue','sync',NULL);
END;
CREATE TRIGGER live_health_checks_update AFTER UPDATE ON health_checks WHEN OLD.severity IS NOT NEW.severity OR OLD.message IS NOT NEW.message
BEGIN
 INSERT INTO live_changes(scope,entity,action,resource_id) VALUES(NEW.scope,'health','sync',NULL);
END;
