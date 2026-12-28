-- Written immediately before the add request leaves, after the adapter found the download
-- absent. `submitting` alone cannot show that: it is committed before the adapter connects,
-- so a crash or timeout there says nothing about who added a download seen later.
CREATE TABLE rss_add_dispatches (
 candidate_id TEXT PRIMARY KEY NOT NULL REFERENCES rss_candidates(id) ON DELETE CASCADE,
 client_id TEXT NOT NULL,
 client_revision INTEGER NOT NULL,
 dispatched_at INTEGER NOT NULL CHECK(typeof(dispatched_at)='integer' AND dispatched_at BETWEEN 0 AND 9007199254740991)
);
CREATE TRIGGER rss_add_dispatch_admit BEFORE INSERT ON rss_add_dispatches
WHEN NOT EXISTS(SELECT 1 FROM rss_candidates c WHERE c.id=NEW.candidate_id AND c.status='submitting' AND c.client_id=NEW.client_id AND c.client_revision=NEW.client_revision)
BEGIN SELECT RAISE(ABORT,'add dispatch requires a submitting receipt'); END;
CREATE TRIGGER rss_add_dispatch_immutable BEFORE UPDATE ON rss_add_dispatches
BEGIN SELECT RAISE(ABORT,'add dispatch is immutable'); END;
-- A refused add can be followed by another attempt. Its evidence must not vouch for that one.
CREATE TRIGGER rss_add_dispatch_reset AFTER UPDATE OF status ON rss_candidates
WHEN NEW.status='submitting' AND OLD.status IS NOT 'submitting'
BEGIN DELETE FROM rss_add_dispatches WHERE candidate_id=NEW.id; END;

DROP TRIGGER rss_candidate_transition;
CREATE TRIGGER rss_candidate_transition BEFORE UPDATE ON rss_candidates BEGIN
 SELECT CASE WHEN NEW.selection_kind IS NOT OLD.selection_kind OR NEW.id IS NOT OLD.id OR NEW.media_type IS NOT OLD.media_type OR NEW.indexer_id IS NOT OLD.indexer_id OR NEW.indexer_revision IS NOT OLD.indexer_revision OR NEW.fingerprint IS NOT OLD.fingerprint OR NEW.title IS NOT OLD.title OR NEW.created_at IS NOT OLD.created_at OR (NEW.command_id IS NOT OLD.command_id AND NEW.command_id IS NOT NULL) THEN RAISE(ABORT,'candidate identity is immutable') END;
 SELECT CASE WHEN NOT ((NEW.command_id IS NULL AND OLD.command_id IS NOT NULL AND NEW.id IS OLD.id AND NEW.media_type IS OLD.media_type AND NEW.indexer_id IS OLD.indexer_id AND NEW.indexer_revision IS OLD.indexer_revision AND NEW.client_id IS OLD.client_id AND NEW.client_revision IS OLD.client_revision AND NEW.fingerprint IS OLD.fingerprint AND NEW.title IS OLD.title AND NEW.created_at IS OLD.created_at AND NEW.private_payload IS OLD.private_payload AND NEW.series_id IS OLD.series_id AND NEW.movie_id IS OLD.movie_id AND NEW.status IS OLD.status AND NEW.decision_reasons_json IS OLD.decision_reasons_json AND NEW.not_before IS OLD.not_before AND NEW.submission_identity_json IS OLD.submission_identity_json AND NEW.observed_hash IS OLD.observed_hash AND NEW.attempts IS OLD.attempts AND NEW.updated_at IS OLD.updated_at AND NEW.error_code IS OLD.error_code) OR (OLD.selection_kind!='legacy_fixed' AND NEW.status IN ('pending','rejected','cancelled') AND EXISTS(SELECT 1 FROM rss_client_attempts a WHERE a.candidate_id=OLD.id AND a.ordinal=OLD.active_attempt AND a.state='definitely_not_submitted') AND NOT EXISTS(SELECT 1 FROM rss_hash_claims h WHERE h.candidate_id=OLD.id AND h.client_id=OLD.client_id)) OR (OLD.status='pending' AND NEW.status IN ('pending','rejected','prepared','cancelled')) OR (OLD.status='prepared' AND NEW.status IN ('prepared','submitting','rejected','cancelled')) OR (OLD.selection_kind='legacy_fixed' AND OLD.status='submitting' AND NEW.status='rejected'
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
    OR EXISTS(SELECT 1 FROM providers p WHERE p.id=OLD.client_id AND p.implementation IN ('torrentblackhole','usenetblackhole','pneumatic'))))
 ) THEN RAISE(ABORT,'invalid RSS candidate transition') END;
 SELECT CASE WHEN OLD.status!='pending' AND (NEW.series_id IS NOT OLD.series_id OR NEW.movie_id IS NOT OLD.movie_id OR (NEW.submission_identity_json IS NOT OLD.submission_identity_json AND NOT (NEW.status='pending' AND NEW.submission_identity_json IS NULL AND EXISTS(SELECT 1 FROM rss_client_attempts a WHERE a.candidate_id=OLD.id AND a.ordinal=OLD.active_attempt AND a.state='definitely_not_submitted')))) THEN RAISE(ABORT,'prepared RSS target is immutable') END;
 SELECT CASE WHEN NEW.private_payload IS NOT OLD.private_payload AND NOT (NEW.private_payload IS NULL AND ((OLD.status='prepared' AND NEW.status='submitting') OR NEW.status IN ('rejected','cancelled') OR (OLD.selection_kind!='legacy_fixed' AND NEW.status IN ('observed','reconciling','needs_attention')))) THEN RAISE(ABORT,'RSS payload is immutable until dispatch') END;
 SELECT CASE WHEN NEW.attempts!=OLD.attempts+CASE WHEN NEW.status='reconciling' AND OLD.status IN ('submitting','reconciling') THEN 1 ELSE 0 END THEN RAISE(ABORT,'invalid reconciliation attempt counter') END;
 SELECT CASE WHEN EXISTS(SELECT 1 FROM json_each(NEW.decision_reasons_json) WHERE type!='text' OR length(value)>128 OR value GLOB '*[^a-z0-9_]*') THEN RAISE(ABORT,'invalid decision reason') END;
 SELECT CASE WHEN NEW.status='prepared' AND ((NEW.media_type='tv' AND NOT EXISTS(SELECT 1 FROM rss_candidate_episodes WHERE candidate_id=NEW.id)) OR (NEW.media_type='movies' AND EXISTS(SELECT 1 FROM rss_candidate_episodes WHERE candidate_id=NEW.id))) THEN RAISE(ABORT,'unsupported dispatch target membership') END;
 SELECT CASE WHEN NEW.status='prepared' AND NEW.media_type='tv' AND NEW.search_result_id IS NOT NULL AND NOT EXISTS(SELECT 1 FROM search_results o JOIN search_commands c ON c.id=o.command_id JOIN rss_candidate_episodes e ON e.candidate_id=NEW.id AND e.episode_id=c.requested_episode_id WHERE o.id=NEW.search_result_id) THEN RAISE(ABORT,'episode differs from requested search target') END;
 SELECT CASE WHEN NEW.status='prepared' AND NEW.media_type='movies' AND NEW.search_result_id IS NOT NULL AND NOT EXISTS(
     SELECT 1 FROM search_results o JOIN search_commands c ON c.id=o.command_id
     WHERE o.id=NEW.search_result_id AND c.media_type='movies' AND c.requested_movie_id=NEW.movie_id
 ) THEN RAISE(ABORT,'movie differs from requested search target') END;
 SELECT CASE WHEN NEW.status='prepared' AND (json_extract(NEW.submission_identity_json,'$.version') IS NOT 1 OR json_extract(NEW.submission_identity_json,'$.target.media_type') IS NOT CASE WHEN NEW.media_type='tv' THEN 'episode' ELSE 'movie' END OR (CASE WHEN NEW.media_type='tv' THEN NOT EXISTS(SELECT 1 FROM rss_candidate_episodes e WHERE e.candidate_id=NEW.id AND e.episode_id=json_extract(NEW.submission_identity_json,'$.target.id')) ELSE json_extract(NEW.submission_identity_json,'$.target.id') IS NOT NEW.movie_id END) OR json_type(NEW.submission_identity_json,'$.hashes') IS NOT 'array' OR json_array_length(NEW.submission_identity_json,'$.hashes') NOT BETWEEN 1 AND 2 OR EXISTS(SELECT 1 FROM json_each(NEW.submission_identity_json,'$.hashes') WHERE type!='text' OR length(value) NOT IN (40,64) OR value GLOB '*[^0-9a-f]*') OR (SELECT count(DISTINCT value) FROM json_each(NEW.submission_identity_json,'$.hashes'))!=json_array_length(NEW.submission_identity_json,'$.hashes')) THEN RAISE(ABORT,'invalid submission identity') END;
 SELECT CASE WHEN NEW.status='submitting' AND EXISTS(SELECT 1 FROM json_each(NEW.submission_identity_json,'$.hashes') j WHERE NOT EXISTS(SELECT 1 FROM rss_hash_claims h WHERE h.client_id=NEW.client_id AND h.hash=j.value AND h.candidate_id=NEW.id)) THEN RAISE(ABORT,'dispatch requires complete hash ownership') END;
END;

DROP TRIGGER rss_client_attempt_transition;
CREATE TRIGGER rss_client_attempt_transition BEFORE UPDATE ON rss_client_attempts BEGIN
 SELECT CASE WHEN NEW.candidate_id IS NOT OLD.candidate_id OR NEW.selection_round IS NOT OLD.selection_round OR NEW.ordinal IS NOT OLD.ordinal OR NEW.client_id IS NOT OLD.client_id OR NEW.client_revision IS NOT OLD.client_revision OR NEW.created_at IS NOT OLD.created_at OR NEW.updated_at<OLD.updated_at THEN RAISE(ABORT,'client attempt identity is immutable') END;
 SELECT CASE WHEN NOT ((OLD.state='selected' AND NEW.state IN ('prepared','definitely_not_submitted')) OR (OLD.state='prepared' AND NEW.state IN ('dispatching','definitely_not_submitted')) OR (OLD.state='dispatching' AND NEW.state IN ('definitely_not_submitted','observed','unknown')) OR (OLD.state='dispatching' AND NEW.state='prepared' AND NEW.error_code IS 'local_storage_retry')
  OR (OLD.state='unknown' AND NEW.state='observed')) THEN RAISE(ABORT,'invalid client attempt transition') END;
 -- Only an explicit no-add local-storage result can return the same attempt to preparation.
 SELECT CASE WHEN NEW.state='prepared' AND NEW.error_code IS 'local_storage_retry' AND NOT (
  OLD.state='dispatching' AND EXISTS(SELECT 1 FROM rss_candidates c WHERE c.id=OLD.candidate_id
   AND c.status='submitting' AND c.selection_kind!='legacy_fixed' AND c.active_attempt=OLD.ordinal
   AND c.selection_round=OLD.selection_round AND c.client_id=OLD.client_id AND c.client_revision=OLD.client_revision
   AND c.submission_identity_json=OLD.identity_json AND c.private_payload IS NOT NULL AND c.payload_expires_at>NEW.updated_at)
  AND NOT EXISTS(SELECT 1 FROM rss_client_attempts a WHERE a.candidate_id=OLD.candidate_id AND a.state IN ('unknown','observed'))
 ) THEN RAISE(ABORT,'local retry requires exact safe dispatched attempt') END;
 SELECT CASE WHEN NEW.identity_json IS NOT OLD.identity_json AND NOT (OLD.state='selected' AND NEW.state='prepared' AND OLD.identity_json IS NULL AND NEW.identity_json IS NOT NULL) THEN RAISE(ABORT,'prepared client attempt identity is immutable') END;
 SELECT CASE WHEN NOT EXISTS(SELECT 1 FROM rss_candidates c WHERE c.id=NEW.candidate_id AND c.selection_round=NEW.selection_round AND c.active_attempt=NEW.ordinal AND c.client_id=NEW.client_id AND c.client_revision=NEW.client_revision AND (c.status IN ('pending','prepared','submitting')
  OR (c.status='reconciling' AND OLD.state='unknown' AND NEW.state='observed' AND c.submission_identity_json=OLD.identity_json))) THEN RAISE(ABORT,'client attempt requires matching candidate projection') END;
 SELECT CASE WHEN NEW.state='dispatching' AND NOT EXISTS(SELECT 1 FROM rss_candidates c WHERE c.id=NEW.candidate_id AND c.status='prepared' AND c.submission_identity_json=NEW.identity_json AND c.payload_expires_at>NEW.updated_at AND NOT EXISTS(SELECT 1 FROM json_each(NEW.identity_json,'$.hashes') j WHERE NOT EXISTS(SELECT 1 FROM rss_hash_claims h WHERE h.candidate_id=c.id AND h.client_id=NEW.client_id AND h.hash=j.value))) THEN RAISE(ABORT,'dispatch requires prepared identity and hash ownership') END;
 SELECT CASE WHEN NEW.state IN ('observed','unknown') AND NOT EXISTS(SELECT 1 FROM rss_candidates WHERE id=NEW.candidate_id
  AND (status='submitting' OR (status='reconciling' AND OLD.state='unknown' AND NEW.state='observed'))) THEN RAISE(ABORT,'client result requires dispatched candidate') END;
 SELECT CASE WHEN NEW.state='prepared' AND EXISTS(SELECT 1 FROM rss_client_attempts a WHERE a.candidate_id=NEW.candidate_id AND a.identity_json IS NOT NULL AND json_extract(a.identity_json,'$.payload_sha256') IS NOT json_extract(NEW.identity_json,'$.payload_sha256')) THEN RAISE(ABORT,'fallback release bytes changed') END;
END;
