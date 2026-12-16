-- Same retention boundary as the candidate, including explicit terminal deletion.
CREATE TABLE release_push_receipts (
    request_id TEXT PRIMARY KEY NOT NULL CHECK(length(request_id)=36),
    request_digest TEXT NOT NULL CHECK(length(request_digest)=64 AND request_digest NOT GLOB '*[^0-9a-f]*'),
    candidate_id TEXT NOT NULL UNIQUE REFERENCES rss_candidates(id) ON DELETE CASCADE DEFERRABLE INITIALLY DEFERRED,
    source_json TEXT NOT NULL CHECK(json_valid(source_json) AND json_type(source_json)='object'),
    fingerprint TEXT NOT NULL CHECK(length(fingerprint)=64 AND fingerprint NOT GLOB '*[^0-9a-f]*'),
    captured_target_json TEXT NOT NULL CHECK(json_valid(captured_target_json) AND json_type(captured_target_json)='object')
);
CREATE TRIGGER release_push_immutable BEFORE UPDATE ON release_push_receipts
BEGIN
    SELECT RAISE(ABORT,'immutable release push receipt');
END;

-- Insert the receipt first. Admission checks it before inserting the candidate,
-- and the deferred FK prevents any receipt remaining without its candidate.
CREATE TRIGGER release_push_new BEFORE INSERT ON release_push_receipts
WHEN EXISTS(SELECT 1 FROM rss_candidates WHERE id=NEW.candidate_id)
BEGIN
    SELECT RAISE(ABORT,'release push cannot claim an existing candidate');
END;

CREATE TRIGGER release_push_retained BEFORE DELETE ON release_push_receipts
WHEN EXISTS(SELECT 1 FROM rss_candidates WHERE id=OLD.candidate_id)
BEGIN
    SELECT RAISE(ABORT,'release push must retain its candidate identity');
END;

-- Preserve migration 0099's feed, search and capacity checks. A third origin
-- requires matching typed push evidence and cannot claim a feed or search.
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
 SELECT CASE WHEN NEW.search_result_id IS NOT NULL AND (NEW.command_id IS NOT NULL OR NEW.status!='pending' OR NOT EXISTS(SELECT 1 FROM search_results o JOIN search_commands c ON c.id=o.command_id WHERE o.id=NEW.search_result_id AND o.selected_candidate_id IS NULL AND o.private_payload IS NOT NULL AND o.expires_at>unixepoch() AND c.fetch_complete=1 AND ((c.mode='automatic' AND c.status='running') OR (c.mode='interactive' AND c.status='succeeded')) AND c.media_type=NEW.media_type AND c.indexer_id=NEW.indexer_id AND c.indexer_revision=NEW.indexer_revision AND c.selection_kind=NEW.selection_kind AND c.client_id IS NEW.client_id AND c.client_revision IS NEW.client_revision AND o.fingerprint=NEW.fingerprint AND o.title=NEW.title AND ((c.media_type='movies' AND NEW.movie_id=c.requested_movie_id) OR (c.media_type='tv' AND NEW.series_id=json_extract(c.captured_target_json,'$.series_id'))))) THEN RAISE(ABORT,'candidate requires selectable captured search result') END;
 SELECT CASE WHEN EXISTS(SELECT 1 FROM json_each(NEW.decision_reasons_json) WHERE type!='text' OR length(value)>128 OR value GLOB '*[^a-z0-9_]*') THEN RAISE(ABORT,'invalid decision reason') END;
END;

CREATE TRIGGER release_push_episode BEFORE INSERT ON rss_candidate_episodes
WHEN EXISTS(SELECT 1 FROM release_push_receipts p WHERE p.candidate_id=NEW.candidate_id
    AND json_extract(p.captured_target_json,'$.episode_id') IS NOT NEW.episode_id)
BEGIN
    SELECT RAISE(ABORT,'release push must match captured episode');
END;
