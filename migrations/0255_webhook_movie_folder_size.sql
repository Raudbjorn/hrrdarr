-- Snapshot the known file bytes when a movie is deleted, so the webhook can send
-- movieFolderSize after the files are gone. This is the sum of recorded file sizes,
-- not a directory walk.
DROP TRIGGER notification_event_movie_delete;
CREATE TRIGGER notification_event_movie_delete BEFORE DELETE ON movies
WHEN EXISTS(SELECT 1 FROM notification_scopes s JOIN notifications n ON n.id=s.notification_id WHERE n.enabled=1 AND s.media_type='movies' AND s.on_delete=1)
BEGIN
 INSERT INTO notification_events(kind,scope,subject_id,payload_json,tag_ids_json,created_at)
 SELECT 'delete','movies',OLD.id,json_object('title',d.title,'year',d.year,'tmdb_id',d.tmdb_id,'imdb_id',d.imdb_id,'path',OLD.path,
   'deleted_files',EXISTS(SELECT 1 FROM list_cleanup_effects e WHERE e.media_type='movies' AND e.owner_id=OLD.id AND e.files_retiring=1),
   'movie_folder_size',(SELECT coalesce(sum(m.size),0) FROM movie_files f JOIN file_metadata m ON m.movie_file_id=f.id WHERE f.movie_id=OLD.id)),
  (SELECT json_group_array(tag_id) FROM movie_tags WHERE movie_id=OLD.id),CAST(strftime('%s','now') AS INTEGER)
 FROM movie_metadata d WHERE d.id=OLD.metadata_id;
END;
