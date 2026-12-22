-- Owner deletions say whether the removal deleted the owner's files, as Sonarr's and Radarr's
-- delete events do (`deletedFiles`). A destination can then act on a folder whose media is gone:
-- the Synology indexer removes it from the DSM index only in that case. Today the only owner
-- removal that deletes files is list cleanup's `remove_delete_files`, which retires a movie only
-- after every claimed file was deleted. That retirement raises `files_retiring` on its running
-- effect for the duration of its own delete, so the trigger reads an explicit fact rather than
-- inferring one from any running effect (a manual keep-files removal during the cleanup reports
-- 0). No TV owner removal deletes files, so a series deletion records `deleted_files` 0.
ALTER TABLE list_cleanup_effects ADD COLUMN files_retiring INTEGER NOT NULL DEFAULT 0
 CHECK(files_retiring IN (0,1));
DROP TRIGGER notification_event_series_delete;
CREATE TRIGGER notification_event_series_delete BEFORE DELETE ON series
WHEN EXISTS(SELECT 1 FROM notification_scopes s JOIN notifications n ON n.id=s.notification_id WHERE n.enabled=1 AND s.media_type='tv' AND s.on_delete=1)
BEGIN
 INSERT INTO notification_events(kind,scope,subject_id,payload_json,tag_ids_json,created_at)
 VALUES('delete','tv',OLD.id,json_object('title',OLD.title,'year',OLD.year,'tvdb_id',OLD.tvdb_id,'path',OLD.path,'deleted_files',0),
  (SELECT json_group_array(tag_id) FROM series_tags WHERE series_id=OLD.id),CAST(strftime('%s','now') AS INTEGER));
END;
DROP TRIGGER notification_event_movie_delete;
CREATE TRIGGER notification_event_movie_delete BEFORE DELETE ON movies
WHEN EXISTS(SELECT 1 FROM notification_scopes s JOIN notifications n ON n.id=s.notification_id WHERE n.enabled=1 AND s.media_type='movies' AND s.on_delete=1)
BEGIN
 INSERT INTO notification_events(kind,scope,subject_id,payload_json,tag_ids_json,created_at)
 SELECT 'delete','movies',OLD.id,json_object('title',d.title,'year',d.year,'tmdb_id',d.tmdb_id,'imdb_id',d.imdb_id,'path',OLD.path,
   'deleted_files',EXISTS(SELECT 1 FROM list_cleanup_effects e WHERE e.media_type='movies' AND e.owner_id=OLD.id AND e.files_retiring=1)),
  (SELECT json_group_array(tag_id) FROM movie_tags WHERE movie_id=OLD.id),CAST(strftime('%s','now') AS INTEGER)
 FROM movie_metadata d WHERE d.id=OLD.metadata_id;
END;
