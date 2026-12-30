-- A completed receipt may own several files, including credits carried over from a prior scan.
CREATE VIEW rss_imports_without_files AS
SELECT r.id FROM rss_candidates r
WHERE r.status='observed'
 AND NOT EXISTS(SELECT 1 FROM download_failures f WHERE f.candidate_id=r.id)
 AND (EXISTS(SELECT 1 FROM rss_candidate_imports i JOIN import_journal j ON j.operation_id=i.operation_id
              JOIN import_history h ON h.operation_id=i.operation_id WHERE i.candidate_id=r.id AND j.phase='complete')
   OR EXISTS(SELECT 1 FROM downloaded_scan_complete_coverage p WHERE p.candidate_id=r.id))
 AND NOT EXISTS(
   SELECT 1 FROM import_history h WHERE h.operation_id IN (
     SELECT i.operation_id FROM rss_candidate_imports i WHERE i.candidate_id=r.id
     UNION ALL
     SELECT v.credited_operation_id FROM downloaded_scan_commands p JOIN downloaded_scan_coverage v ON v.command_id=p.id WHERE p.candidate_id=r.id
     UNION ALL
     SELECT c.operation_id FROM downloaded_scan_commands p JOIN downloaded_scan_children c ON c.command_id=p.id WHERE p.candidate_id=r.id
   ) AND (EXISTS(SELECT 1 FROM episode_files e WHERE e.id=h.episode_file_id)
       OR EXISTS(SELECT 1 FROM movie_files m WHERE m.id=h.movie_file_id))
 );

DROP TRIGGER rss_hash_retained;
CREATE TRIGGER rss_hash_retained BEFORE DELETE ON rss_hash_claims
WHEN NOT EXISTS(SELECT 1 FROM rss_candidates c JOIN rss_client_attempts a ON a.candidate_id=c.id AND a.ordinal=c.active_attempt WHERE c.id=OLD.candidate_id AND a.selection_round=c.selection_round AND a.client_id=OLD.client_id AND (a.state='definitely_not_submitted' OR (a.state='prepared' AND a.error_code IS 'local_storage_retry' AND c.status='submitting' AND a.client_revision=c.client_revision AND a.identity_json=c.submission_identity_json)))
 AND NOT EXISTS(SELECT 1 FROM rss_candidates c WHERE c.id=OLD.candidate_id AND c.client_id=OLD.client_id
   AND c.selection_kind='legacy_fixed' AND c.status='rejected'
   AND c.error_code IN ('provider_changed','storage_error')
   AND json_extract(c.decision_reasons_json,'$[0]')='not_submitted')
 AND NOT EXISTS(SELECT 1 FROM rss_candidates c WHERE c.id=OLD.candidate_id AND c.client_id=OLD.client_id
   AND c.status='cancelled' AND json_extract(c.decision_reasons_json,'$[0]') IS 'released_by_user')
 -- A given-up download hands its job over when the same release is grabbed again.
 AND NOT EXISTS(SELECT 1 FROM download_failures f WHERE f.candidate_id=OLD.candidate_id
   AND f.allowed_at IS NOT NULL)
 -- So does one whose title was removed: a title that is added again is a new one.
 AND NOT EXISTS(SELECT 1 FROM rss_candidates r WHERE r.id=OLD.candidate_id AND r.status='observed' AND NOT EXISTS(SELECT 1 FROM movies m WHERE m.id=r.movie_id) AND NOT EXISTS(SELECT 1 FROM series s WHERE s.id=r.series_id))
 AND NOT EXISTS(SELECT 1 FROM rss_imports_without_files i WHERE i.id=OLD.candidate_id)
BEGIN SELECT RAISE(ABORT,'uncertain or observed hash ownership must be retained'); END;
