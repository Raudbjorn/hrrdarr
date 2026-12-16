-- Detaching a file record during membership removal must not report a
-- missing/deleted media file. A guard can exist only inside a transaction.
-- The deferred reference to owner 0 can never be satisfied at commit.
CREATE TABLE membership_removal_guard (
    media_type TEXT NOT NULL CHECK(media_type IN ('tv','movies')),
    owner_id INTEGER NOT NULL CHECK(owner_id>0),
    must_clear INTEGER NOT NULL DEFAULT 0 CHECK(must_clear=0),
    PRIMARY KEY(media_type,owner_id),
    FOREIGN KEY(media_type,must_clear) REFERENCES membership_removal_guard(media_type,owner_id)
        DEFERRABLE INITIALLY DEFERRED
) STRICT;

DROP TRIGGER notification_event_episode_file_delete;
CREATE TRIGGER notification_event_episode_file_delete BEFORE DELETE ON episode_files
WHEN NOT EXISTS(SELECT 1 FROM membership_removal_guard WHERE media_type='tv' AND owner_id=OLD.series_id)
 AND EXISTS(SELECT 1 FROM notification_scopes s JOIN notifications n ON n.id=s.notification_id WHERE n.enabled=1 AND s.media_type='tv' AND (s.on_file_delete=1 OR s.on_file_delete_for_upgrade=1))
BEGIN
 INSERT INTO notification_events(kind,scope,subject_id,payload_json,tag_ids_json,created_at)
 VALUES('file_delete','tv',OLD.series_id,
  json_object('episode_file_id',OLD.id,'path',OLD.path,
   'reason',CASE WHEN EXISTS(SELECT 1 FROM file_deletions d WHERE d.media_type='tv' AND d.file_id=OLD.id AND d.phase IN ('admitted','copied','committed')) THEN 'Manual'
     WHEN EXISTS(SELECT 1 FROM scan_import_replacements r WHERE r.old_episode_file_id=OLD.id) OR EXISTS(SELECT 1 FROM rss_candidate_imports r WHERE r.old_episode_file_id=OLD.id) THEN 'Upgrade'
     WHEN NOT EXISTS(SELECT 1 FROM episodes e WHERE e.episode_file_id=OLD.id) THEN 'NoLinkedEpisodes'
     ELSE 'MissingFromDisk' END),
  (SELECT json_group_array(tag_id) FROM series_tags WHERE series_id=OLD.series_id),CAST(strftime('%s','now') AS INTEGER));
END;

DROP TRIGGER notification_event_movie_file_delete;
CREATE TRIGGER notification_event_movie_file_delete BEFORE DELETE ON movie_files
WHEN NOT EXISTS(SELECT 1 FROM membership_removal_guard WHERE media_type='movies' AND owner_id=OLD.movie_id)
 AND EXISTS(SELECT 1 FROM notification_scopes s JOIN notifications n ON n.id=s.notification_id WHERE n.enabled=1 AND s.media_type='movies' AND (s.on_file_delete=1 OR s.on_file_delete_for_upgrade=1))
BEGIN
 INSERT INTO notification_events(kind,scope,subject_id,payload_json,tag_ids_json,created_at)
 VALUES('file_delete','movies',OLD.movie_id,
  json_object('movie_file_id',OLD.id,'path',OLD.path,
   'reason',CASE WHEN EXISTS(SELECT 1 FROM file_deletions d WHERE d.media_type='movies' AND d.file_id=OLD.id AND d.phase IN ('admitted','copied','committed')) THEN 'Manual'
     WHEN EXISTS(SELECT 1 FROM scan_import_replacements r WHERE r.old_movie_file_id=OLD.id) OR EXISTS(SELECT 1 FROM rss_candidate_imports r WHERE r.old_movie_file_id=OLD.id) THEN 'Upgrade'
     ELSE 'MissingFromDisk' END),
  (SELECT json_group_array(tag_id) FROM movie_tags WHERE movie_id=OLD.movie_id),CAST(strftime('%s','now') AS INTEGER));
END;
