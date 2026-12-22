-- An episode file deletion names the episodes the file served, as Sonarr's EpisodeFileDelete
-- does, so a destination can act on them (Trakt removes them from the collection). Every path
-- that deletes an episode file first unlinks its episodes (`episode_file_id` is a foreign key),
-- so the deletion trigger cannot find them through `episode_file_id`. Instead each episode's latest
-- unlink (which file it left) is kept here, one row per episode, and the deletion trigger reads the
-- episodes of the file it deletes from it.
-- Rows are recorded only while a TV notification listens for file deletions, are
-- replaced by the episode's next unlink, and go with the episode or the file.
CREATE TABLE notification_episode_unlinks (
 episode_id INTEGER PRIMARY KEY,
 episode_file_id INTEGER NOT NULL
);
CREATE INDEX notification_episode_unlinks_file ON notification_episode_unlinks(episode_file_id);

CREATE TRIGGER notification_episode_unlink AFTER UPDATE OF episode_file_id ON episodes
WHEN OLD.episode_file_id IS NOT NULL AND NEW.episode_file_id IS NOT OLD.episode_file_id
 AND EXISTS(SELECT 1 FROM notification_scopes s JOIN notifications n ON n.id=s.notification_id WHERE n.enabled=1 AND s.media_type='tv' AND (s.on_file_delete=1 OR s.on_file_delete_for_upgrade=1))
BEGIN
 INSERT OR REPLACE INTO notification_episode_unlinks(episode_id,episode_file_id)
 VALUES(OLD.id,OLD.episode_file_id);
END;

CREATE TRIGGER notification_episode_unlink_gone AFTER DELETE ON episodes
BEGIN
 DELETE FROM notification_episode_unlinks WHERE episode_id=OLD.id;
END;

-- 0125's definition plus the file's episodes: those whose latest unlink left this file and any still
-- linked (a delete that skipped the unlink). `episodes` is a compact [id, season, number] list in
-- season and episode order, kept under the 16 KiB payload limit: the list is recorded only for at
-- most 400 episodes and only while it and the quoted path leave 256 bytes of the limit for the other
-- fields. `episode_count` is always recorded, so a file over either bound is visible as one whose
-- list was omitted rather than silently truncated, and its deletion is never refused. Titles, air dates and whether each episode has a file are read
-- when the delivery is built, after the deleting transaction (a rescan that rebinds episodes to a
-- replacement record deletes the old record first) has committed.
DROP TRIGGER notification_event_episode_file_delete;
CREATE TRIGGER notification_event_episode_file_delete BEFORE DELETE ON episode_files
WHEN NOT EXISTS(SELECT 1 FROM membership_removal_guard WHERE media_type='tv' AND owner_id=OLD.series_id)
 AND EXISTS(SELECT 1 FROM notification_scopes s JOIN notifications n ON n.id=s.notification_id WHERE n.enabled=1 AND s.media_type='tv' AND (s.on_file_delete=1 OR s.on_file_delete_for_upgrade=1))
BEGIN
 INSERT INTO notification_events(kind,scope,subject_id,payload_json,tag_ids_json,created_at)
 VALUES('file_delete','tv',OLD.series_id,
  json_object('episode_file_id',OLD.id,'path',OLD.path,'tvdb_id',(SELECT tvdb_id FROM series WHERE id=OLD.series_id),
   'reason',CASE WHEN EXISTS(SELECT 1 FROM file_deletions d WHERE d.media_type='tv' AND d.file_id=OLD.id AND d.phase IN ('admitted','copied','committed')) THEN 'Manual'
     WHEN EXISTS(SELECT 1 FROM scan_import_replacements r WHERE r.old_episode_file_id=OLD.id) OR EXISTS(SELECT 1 FROM rss_candidate_imports r WHERE r.old_episode_file_id=OLD.id) THEN 'Upgrade'
     WHEN NOT EXISTS(SELECT 1 FROM episodes e WHERE e.episode_file_id=OLD.id) THEN 'NoLinkedEpisodes'
     ELSE 'MissingFromDisk' END,
   'episode_count',(SELECT count(*) FROM episodes e
     WHERE e.id IN (SELECT u.episode_id FROM notification_episode_unlinks u WHERE u.episode_file_id=OLD.id)
        OR e.episode_file_id=OLD.id),
   'episodes',(SELECT CASE WHEN y.n<=400
       AND length(y.list)+length(CAST(json_quote(OLD.path) AS BLOB))<=16128 THEN json(y.list) END
     FROM (SELECT count(*) AS n,json_group_array(json(x.item)) AS list FROM (
       SELECT json_array(e.id,e.season,e.number) AS item
       FROM episodes e
       WHERE e.id IN (SELECT u.episode_id FROM notification_episode_unlinks u WHERE u.episode_file_id=OLD.id)
          OR e.episode_file_id=OLD.id
       ORDER BY e.season,e.number,e.id) x) y)),
  (SELECT json_group_array(tag_id) FROM series_tags WHERE series_id=OLD.series_id),CAST(strftime('%s','now') AS INTEGER));
END;
-- The file's unlink rows go with it whether or not its event was recorded (no listener, or a
-- membership removal), so a later file that reuses the id never inherits them. AFTER DELETE runs once
-- the BEFORE DELETE snapshot above has read them.
CREATE TRIGGER notification_episode_unlink_file_gone AFTER DELETE ON episode_files
BEGIN
 DELETE FROM notification_episode_unlinks WHERE episode_file_id=OLD.id;
END;
