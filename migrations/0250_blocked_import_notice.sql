-- The block reason last announced for each download, so that an automatic re-check that ends the
-- same way stays silent. A retry the user asks for removes the row.
CREATE TABLE download_block_notices (
 candidate_id TEXT PRIMARY KEY REFERENCES rss_candidates(id) ON DELETE CASCADE,
 reason TEXT NOT NULL CHECK(length(reason)<=16384)
) STRICT;
-- Manual interaction: a finished download could not be imported and stays until a person acts.
-- `processing_disabled` is the user's own choice. Queued retries resolve themselves, and so does
-- `provider_changed`: the next refresh continues an import that an edit of the client stopped. The
-- hc021 markers are internal evidence about paths, not a reason.
CREATE TRIGGER notification_event_blocked AFTER UPDATE OF status,error_code,reasons_json ON download_processing
WHEN ((NEW.status='blocked' AND coalesce(NEW.error_code,'') NOT IN ('processing_disabled','provider_changed')) OR (NEW.status='importing' AND NEW.error_code='import_failed'))
 AND EXISTS(SELECT 1 FROM rss_candidates r JOIN notification_scopes s ON s.media_type=r.media_type JOIN notifications n ON n.id=s.notification_id
  WHERE r.id=NEW.candidate_id AND n.enabled=1 AND s.on_manual_interaction=1
   -- A download can outlive its title, and then nobody waits for it.
   AND (EXISTS(SELECT 1 FROM series t WHERE t.id=r.series_id) OR EXISTS(SELECT 1 FROM movies t WHERE t.id=r.movie_id)))
 AND NOT EXISTS(SELECT 1 FROM download_block_notices b WHERE b.candidate_id=NEW.candidate_id
  AND b.reason=json_array(NEW.error_code,NEW.scan_command_id,(SELECT json_group_array(value) FROM json_each(NEW.reasons_json) WHERE value NOT LIKE 'hc021%')))
BEGIN
 INSERT INTO notification_events(kind,scope,subject_id,payload_json,created_at)
 SELECT 'manual_interaction',r.media_type,coalesce(r.series_id,r.movie_id),
  json_object('candidate_id',r.id,'release_title',r.title,'indexer_id',r.indexer_id,'client_id',r.client_id,'block_code',NEW.error_code,
   'block_reasons',(SELECT json_group_array(value) FROM json_each(NEW.reasons_json) WHERE value NOT LIKE 'hc021%')),
  CAST(strftime('%s','now') AS INTEGER)
 FROM rss_candidates r WHERE r.id=NEW.candidate_id;
 INSERT INTO download_block_notices(candidate_id,reason)
 VALUES(NEW.candidate_id,json_array(NEW.error_code,NEW.scan_command_id,(SELECT json_group_array(value) FROM json_each(NEW.reasons_json) WHERE value NOT LIKE 'hc021%')))
 ON CONFLICT(candidate_id) DO UPDATE SET reason=excluded.reason;
END;
