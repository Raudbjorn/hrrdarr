-- A failed release stays excluded from searches until the user allows it again.
ALTER TABLE download_failures ADD COLUMN allowed_at INTEGER CHECK(allowed_at BETWEEN 0 AND 9007199254740991);
-- An allowed release can be grabbed again, and then it is the same job in the client. The claim says
-- which receipt a job belongs to, so the older receipt gives its claim up and keeps its history.
DROP TRIGGER rss_hash_retained;
CREATE TRIGGER rss_hash_retained BEFORE DELETE ON rss_hash_claims
WHEN NOT EXISTS(SELECT 1 FROM rss_candidates c JOIN rss_client_attempts a ON a.candidate_id=c.id AND a.ordinal=c.active_attempt WHERE c.id=OLD.candidate_id AND a.selection_round=c.selection_round AND a.client_id=OLD.client_id AND (a.state='definitely_not_submitted' OR (a.state='prepared' AND a.error_code IS 'local_storage_retry' AND c.status='submitting' AND a.client_revision=c.client_revision AND a.identity_json=c.submission_identity_json)))
 AND NOT EXISTS(SELECT 1 FROM rss_candidates c WHERE c.id=OLD.candidate_id AND c.client_id=OLD.client_id
   AND c.selection_kind='legacy_fixed' AND c.status='rejected'
   AND c.error_code IN ('provider_changed','storage_error')
   AND json_extract(c.decision_reasons_json,'$[0]')='not_submitted')
 -- A given-up download hands its job over when the same release is grabbed again.
 AND NOT EXISTS(SELECT 1 FROM download_failures f WHERE f.candidate_id=OLD.candidate_id
   AND f.allowed_at IS NOT NULL)
 -- So does one whose title was removed: a title that is added again is a new one.
 AND NOT EXISTS(SELECT 1 FROM rss_candidates r WHERE r.id=OLD.candidate_id AND r.status='observed' AND NOT EXISTS(SELECT 1 FROM movies m WHERE m.id=r.movie_id) AND NOT EXISTS(SELECT 1 FROM series s WHERE s.id=r.series_id))
BEGIN SELECT RAISE(ABORT,'uncertain or observed hash ownership must be retained'); END;
DROP INDEX rss_observed_remote_owned;
CREATE INDEX rss_observed_remote_owned ON rss_candidates(client_id,observed_hash) WHERE observed_hash IS NOT NULL;
CREATE TRIGGER rss_observed_remote_owner BEFORE UPDATE OF observed_hash ON rss_candidates
WHEN NEW.observed_hash IS NOT NULL AND EXISTS(SELECT 1 FROM rss_candidates r JOIN rss_hash_claims h ON h.candidate_id=r.id AND h.client_id=r.client_id
 WHERE r.client_id=NEW.client_id AND r.observed_hash=NEW.observed_hash AND r.id!=NEW.id)
BEGIN SELECT RAISE(ABORT,'remote download belongs to another receipt'); END;
