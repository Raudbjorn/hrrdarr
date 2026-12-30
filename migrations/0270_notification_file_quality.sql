-- File metadata is unlinked before the file row. Keep only the last quality until
-- the file disappears or its metadata is replaced, never across file ID reuse.
CREATE TABLE notification_unlinked_quality (
 episode_file_id INTEGER UNIQUE REFERENCES episode_files(id) ON DELETE CASCADE,
 movie_file_id INTEGER UNIQUE REFERENCES movie_files(id) ON DELETE CASCADE,
 facts TEXT NOT NULL
);
CREATE TRIGGER notification_quality_unlink AFTER DELETE ON file_metadata
WHEN OLD.quality_id IS NOT NULL
BEGIN
 INSERT OR REPLACE INTO notification_unlinked_quality(episode_file_id,movie_file_id,facts)
 SELECT OLD.episode_file_id,OLD.movie_file_id,
        json_object('quality',name,'qualityVersion',json_extract(OLD.revision_json,'$.version'))
 FROM quality_definitions WHERE media_type=OLD.media_type AND quality_id=OLD.quality_id;
END;
CREATE TRIGGER notification_quality_replaced AFTER INSERT ON file_metadata
BEGIN
 DELETE FROM notification_unlinked_quality
 WHERE episode_file_id=NEW.episode_file_id OR movie_file_id=NEW.movie_file_id;
END;
CREATE TRIGGER notification_file_delete_quality AFTER INSERT ON notification_events
WHEN NEW.kind='file_delete' AND json_type(NEW.payload_json,'$.facts') IS NULL
BEGIN
 UPDATE notification_events SET payload_json=json_set(NEW.payload_json,'$.facts',json(q.facts))
 FROM notification_unlinked_quality q
 WHERE sequence=NEW.sequence AND (q.episode_file_id=json_extract(NEW.payload_json,'$.episode_file_id')
     OR q.movie_file_id=json_extract(NEW.payload_json,'$.movie_file_id'))
 AND length(CAST(NEW.payload_json AS BLOB))+length(CAST(q.facts AS BLOB))<=16374;
END;

-- At quarantine the old TV file has already been detached, but its unlink
-- records still identify the episodes. Apply the same bounds as 0171.
CREATE TRIGGER notification_retired_episodes AFTER INSERT ON notification_events
WHEN NEW.kind='file_delete' AND NEW.scope='tv'
 AND json_extract(NEW.payload_json,'$.reason')='Upgrade'
 AND json_type(NEW.payload_json,'$.facts')='object'
 AND json_type(NEW.payload_json,'$.episodes') IS NULL
BEGIN
 UPDATE notification_events SET payload_json=json_set(NEW.payload_json,'$.episodes',json(x.items))
 FROM (SELECT json_group_array(json(item)) items,count(*) n FROM (
   SELECT json_array(e.id,e.season,e.number) item
   FROM notification_episode_unlinks u JOIN episodes e ON e.id=u.episode_id
   WHERE u.episode_file_id=json_extract(NEW.payload_json,'$.episode_file_id')
   ORDER BY e.season,e.number,e.id LIMIT 401
 )) x
 WHERE sequence=NEW.sequence AND x.n BETWEEN 1 AND 400
 AND length(CAST(NEW.payload_json AS BLOB))+length(x.items)<=16370;
END;

-- Quarantine can happen after a movie file ID has already been reused. Take
-- the old quality from the retirement journal, not the replacement file.
DROP TRIGGER notification_event_upgrade_file_delete_rss;
CREATE TRIGGER notification_event_upgrade_file_delete_rss AFTER UPDATE OF retirement_state ON rss_candidate_imports
WHEN NEW.retirement_state='quarantined'
 AND OLD.retirement_state IS NOT 'quarantined'
 AND NEW.old_file_json IS NOT NULL
 AND EXISTS(
  SELECT 1 FROM notification_scopes s
  JOIN notifications n ON n.id=s.notification_id
  WHERE n.enabled=1
    AND s.media_type=CASE WHEN NEW.old_episode_file_id IS NOT NULL THEN 'tv' ELSE 'movies' END
    AND (s.on_file_delete=1 OR s.on_file_delete_for_upgrade=1))
BEGIN
 INSERT INTO notification_events(kind,scope,subject_id,payload_json,tag_ids_json,created_at)
 SELECT 'file_delete','tv',f.series_id,
  json_object('episode_file_id',NEW.old_episode_file_id,'path',json_extract(NEW.old_file_json,'$.path'),'reason','Upgrade',
   'facts',json_object('quality',(SELECT name FROM quality_definitions WHERE media_type=CASE WHEN NEW.old_episode_file_id IS NOT NULL THEN 'tv' ELSE 'movies' END
      AND quality_id=json_extract(NEW.old_file_json,'$.metadata.quality_id')),
      'qualityVersion',json_extract(json_extract(NEW.old_file_json,'$.metadata.revision_json'),'$.version'))),
  (SELECT json_group_array(tag_id) FROM series_tags WHERE series_id=f.series_id),
  CAST(strftime('%s','now') AS INTEGER)
 FROM episode_files f
 WHERE NEW.old_episode_file_id IS NOT NULL AND f.id=NEW.old_episode_file_id;
 INSERT INTO notification_events(kind,scope,subject_id,payload_json,tag_ids_json,created_at)
 SELECT 'file_delete','movies',f.movie_id,
  json_object('movie_file_id',NEW.old_movie_file_id,'path',json_extract(NEW.old_file_json,'$.path'),'reason','Upgrade',
   'facts',json_object('quality',(SELECT name FROM quality_definitions WHERE media_type=CASE WHEN NEW.old_episode_file_id IS NOT NULL THEN 'tv' ELSE 'movies' END
      AND quality_id=json_extract(NEW.old_file_json,'$.metadata.quality_id')),
      'qualityVersion',json_extract(json_extract(NEW.old_file_json,'$.metadata.revision_json'),'$.version'))),
  (SELECT json_group_array(tag_id) FROM movie_tags WHERE movie_id=f.movie_id),
  CAST(strftime('%s','now') AS INTEGER)
 FROM movie_files f
 WHERE NEW.old_movie_file_id IS NOT NULL AND f.id=NEW.old_movie_file_id;
END;

DROP TRIGGER IF EXISTS notification_event_upgrade_file_delete_scan;
CREATE TRIGGER notification_event_upgrade_file_delete_scan AFTER UPDATE OF retirement_state ON scan_import_replacements
WHEN NEW.retirement_state='quarantined'
 AND OLD.retirement_state IS NOT 'quarantined'
 AND EXISTS(
  SELECT 1 FROM notification_scopes s
  JOIN notifications n ON n.id=s.notification_id
  WHERE n.enabled=1
    AND s.media_type=NEW.media_type
    AND (s.on_file_delete=1 OR s.on_file_delete_for_upgrade=1))
BEGIN
 INSERT INTO notification_events(kind,scope,subject_id,payload_json,tag_ids_json,created_at)
 SELECT 'file_delete','tv',f.series_id,
  json_object('episode_file_id',NEW.old_episode_file_id,'path',json_extract(NEW.old_file_json,'$.path'),'reason','Upgrade',
   'facts',json_object('quality',(SELECT name FROM quality_definitions WHERE media_type=CASE WHEN NEW.old_episode_file_id IS NOT NULL THEN 'tv' ELSE 'movies' END
      AND quality_id=json_extract(NEW.old_file_json,'$.metadata.quality_id')),
      'qualityVersion',json_extract(json_extract(NEW.old_file_json,'$.metadata.revision_json'),'$.version'))),
  (SELECT json_group_array(tag_id) FROM series_tags WHERE series_id=f.series_id),
  CAST(strftime('%s','now') AS INTEGER)
 FROM episode_files f
 WHERE NEW.media_type='tv' AND NEW.old_episode_file_id IS NOT NULL AND f.id=NEW.old_episode_file_id;
 INSERT INTO notification_events(kind,scope,subject_id,payload_json,tag_ids_json,created_at)
 SELECT 'file_delete','movies',f.movie_id,
  json_object('movie_file_id',NEW.old_movie_file_id,'path',json_extract(NEW.old_file_json,'$.path'),'reason','Upgrade',
   'facts',json_object('quality',(SELECT name FROM quality_definitions WHERE media_type=CASE WHEN NEW.old_episode_file_id IS NOT NULL THEN 'tv' ELSE 'movies' END
      AND quality_id=json_extract(NEW.old_file_json,'$.metadata.quality_id')),
      'qualityVersion',json_extract(json_extract(NEW.old_file_json,'$.metadata.revision_json'),'$.version'))),
  (SELECT json_group_array(tag_id) FROM movie_tags WHERE movie_id=f.movie_id),
  CAST(strftime('%s','now') AS INTEGER)
 FROM movie_files f
 WHERE NEW.media_type='movies' AND NEW.old_movie_file_id IS NOT NULL AND f.id=NEW.old_movie_file_id;
END;
