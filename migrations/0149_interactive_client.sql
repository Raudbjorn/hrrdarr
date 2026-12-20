-- Allow a client choice only at the first grab of an interactive default offer.
DROP TRIGGER rss_candidate_admit;
CREATE TRIGGER rss_candidate_admit BEFORE INSERT ON rss_candidates BEGIN
 SELECT CASE WHEN NEW.status='pending' AND (SELECT count(*) FROM rss_dispatch_slots)>=1024 THEN RAISE(ABORT,'RSS candidate capacity reached') END;
 -- A selected offer is transferred by the mandatory AFTER trigger in this same statement.
 SELECT CASE WHEN (SELECT bytes FROM release_payload_usage)+coalesce(length(NEW.private_payload),0)-coalesce((SELECT length(private_payload) FROM search_results WHERE id=NEW.search_result_id AND selected_candidate_id IS NULL),0)>16777216 THEN RAISE(ABORT,'release payload capacity reached') END;
 SELECT CASE WHEN NEW.status NOT IN ('pending','rejected') OR NEW.attempts!=0 OR NEW.submission_identity_json IS NOT NULL THEN RAISE(ABORT,'invalid initial RSS candidate state') END;
 SELECT CASE WHEN NEW.search_result_id IS NULL AND NEW.command_id IS NULL AND NOT EXISTS(
     SELECT 1 FROM release_push_receipts p WHERE p.candidate_id=NEW.id
       AND p.fingerprint=NEW.fingerprint
       AND json_extract(p.source_json,'$.media_type')=NEW.media_type
       AND json_extract(p.source_json,'$.indexer_id')=NEW.indexer_id
       AND json_extract(p.source_json,'$.indexer_revision')=NEW.indexer_revision
       AND json_extract(p.source_json,'$.selection_kind')=NEW.selection_kind
       AND json_extract(p.source_json,'$.client_id') IS NEW.client_id
       AND json_extract(p.source_json,'$.client_revision') IS NEW.client_revision
       AND json_extract(p.captured_target_json,'$.media_type')=NEW.media_type
       AND (NEW.status='rejected' OR
           (NEW.media_type='movies' AND json_extract(p.captured_target_json,'$.movie_id')=NEW.movie_id) OR
           (NEW.media_type='tv' AND json_extract(p.captured_target_json,'$.series_id')=NEW.series_id))
 ) THEN RAISE(ABORT,'candidate requires matching release push receipt') END;
 SELECT CASE WHEN (NEW.command_id IS NOT NULL OR NEW.search_result_id IS NOT NULL)
   AND EXISTS(SELECT 1 FROM release_push_receipts WHERE candidate_id=NEW.id)
   THEN RAISE(ABORT,'candidate cannot mix release origins') END;
 SELECT CASE WHEN NEW.search_result_id IS NULL AND NEW.command_id IS NOT NULL AND NOT EXISTS(SELECT 1 FROM rss_commands c WHERE c.id=NEW.command_id AND c.media_type=NEW.media_type AND c.indexer_id=NEW.indexer_id AND c.indexer_revision=NEW.indexer_revision AND c.selection_kind=NEW.selection_kind AND c.client_id IS NEW.client_id AND c.client_revision IS NEW.client_revision) THEN RAISE(ABORT,'candidate requires matching RSS command') END;
 SELECT CASE WHEN NEW.search_result_id IS NOT NULL AND (NEW.command_id IS NOT NULL OR NEW.status!='pending' OR NOT EXISTS(
   SELECT 1 FROM search_results o JOIN search_commands c ON c.id=o.command_id
   WHERE o.id=NEW.search_result_id AND o.selected_candidate_id IS NULL AND o.private_payload IS NOT NULL
     AND o.expires_at>unixepoch() AND c.fetch_complete=1
     AND ((c.mode='automatic' AND c.status='running') OR (c.mode='interactive' AND c.status='succeeded'))
     AND c.media_type=NEW.media_type AND c.indexer_id=NEW.indexer_id AND c.indexer_revision=NEW.indexer_revision
     AND ((c.selection_kind=NEW.selection_kind AND c.client_id IS NEW.client_id AND c.client_revision IS NEW.client_revision)
       OR (c.mode='interactive' AND c.selection_kind='default' AND NEW.selection_kind='explicit' AND EXISTS(
         SELECT 1 FROM providers p JOIN provider_implementations k ON k.implementation=p.implementation
         JOIN provider_scopes s ON s.provider_id=p.id AND s.media_type=c.media_type
         JOIN providers a ON a.id=c.indexer_id AND a.revision=c.indexer_revision AND a.enabled=1
         JOIN provider_implementations i ON i.implementation=a.implementation AND i.protocol=k.protocol
         WHERE p.id=NEW.client_id AND p.revision=NEW.client_revision AND p.enabled=1
           AND k.kind='download_client' AND i.kind='indexer')))
     AND o.fingerprint=NEW.fingerprint AND o.title=NEW.title
     AND ((c.media_type='movies' AND NEW.movie_id=c.requested_movie_id)
       OR (c.media_type='tv' AND NEW.series_id=json_extract(c.captured_target_json,'$.series_id')))
 )) THEN RAISE(ABORT,'candidate requires selectable captured search result') END;
 SELECT CASE WHEN EXISTS(SELECT 1 FROM json_each(NEW.decision_reasons_json) WHERE type!='text' OR length(value)>128 OR value GLOB '*[^a-z0-9_]*') THEN RAISE(ABORT,'invalid decision reason') END;
END;
