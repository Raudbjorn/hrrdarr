CREATE TABLE search_movie_grabs (
 result_id TEXT PRIMARY KEY NOT NULL REFERENCES search_results(id) ON DELETE CASCADE,
 captured_target_json TEXT NOT NULL CHECK(json_valid(captured_target_json) AND json_extract(captured_target_json,'$.media_type') IS 'movies'),
 match_json TEXT CHECK(match_json IS NULL OR (json_valid(match_json) AND json_type(match_json)='object'))
);
CREATE TRIGGER search_movie_grab_admit BEFORE INSERT ON search_movie_grabs
WHEN NOT EXISTS(SELECT 1 FROM search_results o JOIN search_commands c ON c.id=o.command_id
 WHERE o.id=NEW.result_id AND o.selected_candidate_id IS NULL AND c.mode='interactive' AND c.media_type='movies'
 AND c.selection_kind='default' AND (NEW.match_json IS NOT NULL OR c.captured_target_json=NEW.captured_target_json))
BEGIN SELECT RAISE(ABORT,'manual grab requires an interactive movie offer'); END;
CREATE TRIGGER search_movie_grab_immutable BEFORE UPDATE ON search_movie_grabs
BEGIN SELECT RAISE(ABORT,'manual grab is immutable'); END;

DROP TRIGGER rss_candidate_admit;
CREATE TRIGGER rss_candidate_admit BEFORE INSERT ON rss_candidates BEGIN
 SELECT CASE WHEN NEW.status='pending' AND (SELECT count(*) FROM rss_dispatch_slots)>=1024 THEN RAISE(ABORT,'RSS candidate capacity reached') END;
 -- A selected offer is transferred by the mandatory AFTER trigger in this same statement.
 SELECT CASE WHEN (SELECT bytes FROM release_payload_usage)+coalesce(length(NEW.private_payload),0)-coalesce((SELECT length(private_payload) FROM search_results WHERE id=NEW.search_result_id AND selected_candidate_id IS NULL),0)>16777216 THEN RAISE(ABORT,'release payload capacity reached') END;
 SELECT CASE WHEN NEW.status NOT IN ('pending','rejected') OR NEW.attempts!=0 OR NEW.submission_identity_json IS NOT NULL THEN RAISE(ABORT,'invalid initial RSS candidate state') END;
 SELECT CASE WHEN NEW.override_json IS NOT NULL AND (NEW.search_result_id IS NULL OR NOT EXISTS(SELECT 1 FROM search_results o JOIN search_commands c ON c.id=o.command_id WHERE o.id=NEW.search_result_id AND c.mode='interactive')) THEN RAISE(ABORT,'override requires interactive search result') END;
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
     AND c.media_type=NEW.media_type
     AND ((c.indexer_id=NEW.indexer_id AND c.indexer_revision=NEW.indexer_revision)
       OR EXISTS(SELECT 1 FROM search_command_indexers sci WHERE sci.command_id=c.id AND sci.indexer_id=NEW.indexer_id AND sci.indexer_revision=NEW.indexer_revision))
     AND ((c.selection_kind=NEW.selection_kind AND c.client_id IS NEW.client_id AND c.client_revision IS NEW.client_revision)
       OR (c.mode='interactive' AND c.selection_kind='default' AND NEW.selection_kind='explicit' AND EXISTS(
         SELECT 1 FROM providers p JOIN provider_implementations k ON k.implementation=p.implementation
         JOIN provider_scopes s ON s.provider_id=p.id AND s.media_type=c.media_type
         JOIN providers a ON a.id=NEW.indexer_id AND a.revision=NEW.indexer_revision AND a.enabled=1
         JOIN provider_implementations i ON i.implementation=a.implementation AND i.protocol=k.protocol
         WHERE p.id=NEW.client_id AND p.revision=NEW.client_revision AND p.enabled=1
           AND k.kind='download_client' AND i.kind='indexer')))
     AND o.fingerprint=NEW.fingerprint AND o.title=NEW.title
     AND ((c.media_type='movies' AND (NEW.movie_id=coalesce((SELECT json_extract(g.captured_target_json,'$.movie_id') FROM search_movie_grabs g WHERE g.result_id=o.id),c.requested_movie_id) OR (NEW.override_json IS NOT NULL AND c.mode='interactive' AND NEW.movie_id IS NOT NULL)))
       OR (c.media_type='tv' AND (NEW.series_id=json_extract(c.captured_target_json,'$.series_id') OR (NEW.override_json IS NOT NULL AND c.mode='interactive' AND NEW.series_id IS NOT NULL))))
 )) THEN RAISE(ABORT,'candidate requires selectable captured search result') END;
 SELECT CASE WHEN EXISTS(SELECT 1 FROM json_each(NEW.decision_reasons_json) WHERE type!='text' OR length(value)>128 OR value GLOB '*[^a-z0-9_]*') THEN RAISE(ABORT,'invalid decision reason') END;
END;

DROP TRIGGER rss_candidate_transition;
CREATE TRIGGER rss_candidate_transition BEFORE UPDATE ON rss_candidates BEGIN
 SELECT CASE WHEN NEW.selection_kind IS NOT OLD.selection_kind OR NEW.id IS NOT OLD.id OR NEW.media_type IS NOT OLD.media_type OR NEW.indexer_id IS NOT OLD.indexer_id OR NEW.indexer_revision IS NOT OLD.indexer_revision OR NEW.fingerprint IS NOT OLD.fingerprint OR NEW.title IS NOT OLD.title OR NEW.created_at IS NOT OLD.created_at OR (NEW.command_id IS NOT OLD.command_id AND NEW.command_id IS NOT NULL) THEN RAISE(ABORT,'candidate identity is immutable') END;
 SELECT CASE WHEN NEW.override_json IS NOT NULL AND (NEW.search_result_id IS NULL OR NOT EXISTS(SELECT 1 FROM search_results o JOIN search_commands c ON c.id=o.command_id WHERE o.id=NEW.search_result_id AND c.mode='interactive')) THEN RAISE(ABORT,'override requires interactive search result') END;
 SELECT CASE WHEN NOT ((NEW.command_id IS NULL AND OLD.command_id IS NOT NULL AND NEW.id IS OLD.id AND NEW.media_type IS OLD.media_type AND NEW.indexer_id IS OLD.indexer_id AND NEW.indexer_revision IS OLD.indexer_revision AND NEW.client_id IS OLD.client_id AND NEW.client_revision IS OLD.client_revision AND NEW.fingerprint IS OLD.fingerprint AND NEW.title IS OLD.title AND NEW.created_at IS OLD.created_at AND NEW.private_payload IS OLD.private_payload AND NEW.series_id IS OLD.series_id AND NEW.movie_id IS OLD.movie_id AND NEW.status IS OLD.status AND NEW.decision_reasons_json IS OLD.decision_reasons_json AND NEW.not_before IS OLD.not_before AND NEW.submission_identity_json IS OLD.submission_identity_json AND NEW.observed_hash IS OLD.observed_hash AND NEW.attempts IS OLD.attempts AND NEW.updated_at IS OLD.updated_at AND NEW.error_code IS OLD.error_code AND NEW.override_json IS OLD.override_json) OR (OLD.selection_kind!='legacy_fixed' AND NEW.status IN ('pending','rejected','cancelled') AND EXISTS(SELECT 1 FROM rss_client_attempts a WHERE a.candidate_id=OLD.id AND a.ordinal=OLD.active_attempt AND a.state='definitely_not_submitted') AND NOT EXISTS(SELECT 1 FROM rss_hash_claims h WHERE h.candidate_id=OLD.id AND h.client_id=OLD.client_id)) OR (OLD.status='pending' AND NEW.status IN ('pending','rejected','prepared','cancelled')) OR (OLD.status='prepared' AND NEW.status IN ('prepared','submitting','rejected','cancelled')) OR (OLD.selection_kind='legacy_fixed' AND OLD.status='submitting' AND NEW.status='rejected'
   AND NEW.command_id IS OLD.command_id AND NEW.not_before IS NULL
   AND (NEW.error_code IS 'provider_changed' OR NEW.error_code IS 'storage_error')
   AND json_array_length(NEW.decision_reasons_json)=1
   AND json_extract(NEW.decision_reasons_json,'$[0]') IS 'not_submitted')
 OR (OLD.status='submitting' AND NEW.status='pending' AND EXISTS(SELECT 1 FROM rss_client_attempts a WHERE a.candidate_id=OLD.id AND a.ordinal=OLD.active_attempt AND a.state='prepared' AND a.error_code='local_storage_retry')) OR (OLD.status='submitting' AND NEW.status IN ('reconciling','observed','needs_attention')) OR (OLD.status='reconciling' AND NEW.status IN ('reconciling','needs_attention'))
 -- A read-only lookup may confirm this receipt's own add, never one that was not sent.
 OR (OLD.status='reconciling' AND NEW.status='observed' AND NEW.command_id IS OLD.command_id
   AND NEW.client_id IS OLD.client_id AND NEW.client_revision IS OLD.client_revision
   AND NEW.active_attempt IS OLD.active_attempt AND NEW.observed_hash IS NOT NULL
   AND NEW.error_code IS NULL AND NEW.not_before IS NULL
   AND (EXISTS(SELECT 1 FROM rss_add_dispatches d WHERE d.candidate_id=OLD.id AND d.client_id=OLD.client_id AND d.client_revision=OLD.client_revision)
    OR EXISTS(SELECT 1 FROM providers p WHERE p.id=OLD.client_id AND p.implementation IN ('torrentblackhole','usenetblackhole','pneumatic'))
    OR OLD.adopt_requested=1))
 OR (OLD.status='needs_attention' AND NEW.command_id IS OLD.command_id AND NEW.client_id IS OLD.client_id
   AND NEW.client_revision IS OLD.client_revision AND NEW.active_attempt IS OLD.active_attempt AND NEW.observed_hash IS OLD.observed_hash
   AND ((NEW.status='reconciling' AND NEW.adopt_requested=1) OR (NEW.status='cancelled' AND json_extract(NEW.decision_reasons_json,'$[0]') IS 'released_by_user')))
 ) THEN RAISE(ABORT,'invalid RSS candidate transition') END;
 SELECT CASE WHEN OLD.status!='pending' AND (NEW.series_id IS NOT OLD.series_id OR NEW.movie_id IS NOT OLD.movie_id OR NEW.override_json IS NOT OLD.override_json OR (NEW.submission_identity_json IS NOT OLD.submission_identity_json AND NOT (NEW.status='pending' AND NEW.submission_identity_json IS NULL AND EXISTS(SELECT 1 FROM rss_client_attempts a WHERE a.candidate_id=OLD.id AND a.ordinal=OLD.active_attempt AND a.state='definitely_not_submitted')))) THEN RAISE(ABORT,'prepared RSS target is immutable') END;
 SELECT CASE WHEN NEW.private_payload IS NOT OLD.private_payload AND NOT (NEW.private_payload IS NULL AND ((OLD.status='prepared' AND NEW.status='submitting') OR NEW.status IN ('rejected','cancelled') OR (OLD.selection_kind!='legacy_fixed' AND NEW.status IN ('observed','reconciling','needs_attention')))) THEN RAISE(ABORT,'RSS payload is immutable until dispatch') END;
 SELECT CASE WHEN NEW.attempts!=OLD.attempts+CASE WHEN NEW.status='reconciling' AND OLD.status IN ('submitting','reconciling') THEN 1 WHEN NEW.status='reconciling' AND OLD.status='needs_attention' AND OLD.attempts=0 THEN 1 ELSE 0 END THEN RAISE(ABORT,'invalid reconciliation attempt counter') END;
 SELECT CASE WHEN EXISTS(SELECT 1 FROM json_each(NEW.decision_reasons_json) WHERE type!='text' OR length(value)>128 OR value GLOB '*[^a-z0-9_]*') THEN RAISE(ABORT,'invalid decision reason') END;
 SELECT CASE WHEN NEW.status='prepared' AND ((NEW.media_type='tv' AND NOT EXISTS(SELECT 1 FROM rss_candidate_episodes WHERE candidate_id=NEW.id)) OR (NEW.media_type='movies' AND EXISTS(SELECT 1 FROM rss_candidate_episodes WHERE candidate_id=NEW.id))) THEN RAISE(ABORT,'unsupported dispatch target membership') END;
 SELECT CASE WHEN NEW.status='prepared' AND NEW.media_type='tv' AND NEW.search_result_id IS NOT NULL AND NOT EXISTS(SELECT 1 FROM search_results o JOIN search_commands c ON c.id=o.command_id JOIN rss_candidate_episodes e ON e.candidate_id=NEW.id AND (e.episode_id=c.requested_episode_id OR (NEW.override_json IS NOT NULL AND c.mode='interactive')) WHERE o.id=NEW.search_result_id) THEN RAISE(ABORT,'episode differs from requested search target') END;
 SELECT CASE WHEN NEW.status='prepared' AND NEW.media_type='movies' AND NEW.search_result_id IS NOT NULL AND NOT EXISTS(
     SELECT 1 FROM search_results o JOIN search_commands c ON c.id=o.command_id
     WHERE o.id=NEW.search_result_id AND c.media_type='movies' AND (coalesce((SELECT json_extract(g.captured_target_json,'$.movie_id') FROM search_movie_grabs g WHERE g.result_id=o.id),c.requested_movie_id)=NEW.movie_id OR (NEW.override_json IS NOT NULL AND c.mode='interactive'))
 ) THEN RAISE(ABORT,'movie differs from requested search target') END;
 SELECT CASE WHEN NEW.status='prepared' AND (json_extract(NEW.submission_identity_json,'$.version') IS NOT 1 OR json_extract(NEW.submission_identity_json,'$.target.media_type') IS NOT CASE WHEN NEW.media_type='tv' THEN 'episode' ELSE 'movie' END OR (CASE WHEN NEW.media_type='tv' THEN NOT EXISTS(SELECT 1 FROM rss_candidate_episodes e WHERE e.candidate_id=NEW.id AND e.episode_id=json_extract(NEW.submission_identity_json,'$.target.id')) ELSE json_extract(NEW.submission_identity_json,'$.target.id') IS NOT NEW.movie_id END) OR json_type(NEW.submission_identity_json,'$.hashes') IS NOT 'array' OR json_array_length(NEW.submission_identity_json,'$.hashes') NOT BETWEEN 1 AND 2 OR EXISTS(SELECT 1 FROM json_each(NEW.submission_identity_json,'$.hashes') WHERE type!='text' OR length(value) NOT IN (40,64) OR value GLOB '*[^0-9a-f]*') OR (SELECT count(DISTINCT value) FROM json_each(NEW.submission_identity_json,'$.hashes'))!=json_array_length(NEW.submission_identity_json,'$.hashes')) THEN RAISE(ABORT,'invalid submission identity') END;
 SELECT CASE WHEN NEW.status='submitting' AND EXISTS(SELECT 1 FROM json_each(NEW.submission_identity_json,'$.hashes') j WHERE NOT EXISTS(SELECT 1 FROM rss_hash_claims h WHERE h.client_id=NEW.client_id AND h.hash=j.value AND h.candidate_id=NEW.id)) THEN RAISE(ABORT,'dispatch requires complete hash ownership') END;
END;
