-- An episode file deletion names the episodes the file served, as Sonarr's EpisodeFileDelete
-- does, so a destination can act on them (Trakt removes them from the collection). Every path
-- that deletes an episode file first unlinks its episodes (`episode_file_id` is a foreign key),
-- so the deletion trigger cannot find them through `episode_file_id`. Instead each episode's latest
-- unlink (which file it left) is kept here, one row per episode, and the deletion trigger reads the
-- episodes of the file it deletes from it.
-- `hasFile` records whether the episode has another file when its old file is deleted (an
-- upgrade or a remapping), so a removal can skip episodes that are still collected through
-- another file. Rows are recorded only while a TV notification listens for file deletions, are
-- replaced by the episode's next unlink, and go with the episode or the file's deletion event.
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

-- 0125's definition plus `episodes`: the file's unlinked episodes and any still linked (a delete
-- that skipped the unlink), in season and episode order.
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
     ELSE 'MissingFromDisk' END,
   'episodes',(SELECT json_group_array(json(x.item)) FROM (
     SELECT json_object('id',e.id,'seasonNumber',e.season,'episodeNumber',e.number,'title',e.title,'airDate',e.air_date,
       'hasFile',json(CASE WHEN e.episode_file_id IS NOT NULL AND e.episode_file_id IS NOT OLD.id THEN 'true' ELSE 'false' END)) AS item
     FROM episodes e
     WHERE e.id IN (SELECT u.episode_id FROM notification_episode_unlinks u WHERE u.episode_file_id=OLD.id)
        OR e.episode_file_id=OLD.id
     ORDER BY e.season,e.number,e.id) x)),
  (SELECT json_group_array(tag_id) FROM series_tags WHERE series_id=OLD.series_id),CAST(strftime('%s','now') AS INTEGER));
 DELETE FROM notification_episode_unlinks WHERE episode_file_id=OLD.id;
END;
