-- Receipt identity, unresolved ownership and encrypted-payload capacity have different lifetimes.
CREATE INDEX rss_dispatch_live ON rss_candidates(id)
 WHERE status IN ('pending','prepared','submitting','reconciling');
CREATE INDEX rss_payload_live ON rss_candidates(length(private_payload)) WHERE private_payload IS NOT NULL;
CREATE INDEX rss_movie_claims ON rss_candidates(movie_id,id)
 WHERE status IN ('prepared','submitting','reconciling','observed','needs_attention');
CREATE INDEX rss_episode_claims ON rss_candidate_episodes(episode_id,candidate_id);
CREATE INDEX processing_recovery ON download_processing(candidate_id) WHERE status IN ('checking','queued');
CREATE INDEX search_unselected_expiry ON search_results(expires_at,id) WHERE selected_candidate_id IS NULL;
CREATE VIEW rss_dispatch_slots AS SELECT id FROM rss_candidates
 WHERE status IN ('pending','prepared','submitting','reconciling');
-- search_results_expiry already covers this predicate.
CREATE VIEW search_offer_slots AS SELECT id,private_payload FROM search_results
 WHERE selected_candidate_id IS NULL AND private_payload IS NOT NULL;
CREATE VIEW release_payload_usage AS SELECT
 (SELECT coalesce(sum(length(private_payload)),0) FROM rss_candidates WHERE private_payload IS NOT NULL)
 + (SELECT coalesce(sum(length(private_payload)),0) FROM search_offer_slots) AS bytes;

-- Keep the origin, selection, decision and transfer guards from 0052 and 0027.
DROP TRIGGER rss_candidate_admit;
CREATE TRIGGER rss_candidate_admit BEFORE INSERT ON rss_candidates BEGIN
 SELECT CASE WHEN NEW.status='pending' AND (SELECT count(*) FROM rss_dispatch_slots)>=1024 THEN RAISE(ABORT,'RSS candidate capacity reached') END;
 -- A selected offer is transferred by the mandatory AFTER trigger in this same statement.
 SELECT CASE WHEN (SELECT bytes FROM release_payload_usage)+coalesce(length(NEW.private_payload),0)-coalesce((SELECT length(private_payload) FROM search_results WHERE id=NEW.search_result_id AND selected_candidate_id IS NULL),0)>16777216 THEN RAISE(ABORT,'release payload capacity reached') END;
 SELECT CASE WHEN NEW.status NOT IN ('pending','rejected') OR NEW.attempts!=0 OR NEW.submission_identity_json IS NOT NULL THEN RAISE(ABORT,'invalid initial RSS candidate state') END;
 SELECT CASE WHEN NEW.search_result_id IS NULL AND NOT EXISTS(SELECT 1 FROM rss_commands c WHERE c.id=NEW.command_id AND c.media_type=NEW.media_type AND c.indexer_id=NEW.indexer_id AND c.indexer_revision=NEW.indexer_revision AND c.selection_kind=NEW.selection_kind AND c.client_id IS NEW.client_id AND c.client_revision IS NEW.client_revision) THEN RAISE(ABORT,'candidate requires matching RSS command') END;
 SELECT CASE WHEN NEW.search_result_id IS NOT NULL AND (NEW.command_id IS NOT NULL OR NEW.status!='pending' OR NOT EXISTS(SELECT 1 FROM search_results o JOIN search_commands c ON c.id=o.command_id WHERE o.id=NEW.search_result_id AND o.selected_candidate_id IS NULL AND o.private_payload IS NOT NULL AND o.expires_at>unixepoch() AND c.fetch_complete=1 AND ((c.mode='automatic' AND c.status='running') OR (c.mode='interactive' AND c.status='succeeded')) AND c.media_type=NEW.media_type AND c.indexer_id=NEW.indexer_id AND c.indexer_revision=NEW.indexer_revision AND c.selection_kind=NEW.selection_kind AND c.client_id IS NEW.client_id AND c.client_revision IS NEW.client_revision AND o.fingerprint=NEW.fingerprint AND o.title=NEW.title AND ((c.media_type='movies' AND NEW.movie_id=c.requested_movie_id) OR (c.media_type='tv' AND NEW.series_id=json_extract(c.captured_target_json,'$.series_id'))))) THEN RAISE(ABORT,'candidate requires selectable captured search result') END;
 SELECT CASE WHEN EXISTS(SELECT 1 FROM json_each(NEW.decision_reasons_json) WHERE type!='text' OR length(value)>128 OR value GLOB '*[^a-z0-9_]*') THEN RAISE(ABORT,'invalid decision reason') END;
END;

DROP TRIGGER search_results_admit;
CREATE TRIGGER search_results_admit BEFORE INSERT ON search_results BEGIN
 SELECT CASE WHEN NEW.private_payload IS NOT NULL AND (SELECT count(*) FROM search_offer_slots)>=1024 THEN RAISE(ABORT,'search result capacity reached') END;
 SELECT CASE WHEN (SELECT bytes FROM release_payload_usage)+coalesce(length(NEW.private_payload),0)>16777216 THEN RAISE(ABORT,'release payload capacity reached') END;
 SELECT CASE WHEN NEW.selected_candidate_id IS NOT NULL OR NOT EXISTS(SELECT 1 FROM search_commands WHERE id=NEW.command_id AND status='running' AND fetch_complete=0) THEN RAISE(ABORT,'search results require running fetch') END;
END;
