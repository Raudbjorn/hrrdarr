-- A manual block may also name a delayed release cancelled before submission.
DROP TRIGGER failed_receipt_only;
CREATE TRIGGER failed_receipt_only BEFORE INSERT ON download_failures
WHEN NOT EXISTS (SELECT 1 FROM rss_candidates r WHERE r.id=NEW.candidate_id AND (r.status='observed' OR
   (r.status='cancelled' AND r.attempts=0 AND r.search_result_id IS NULL AND NEW.manual=1
    AND NEW.blocklisted=1 AND NEW.replacement='disabled' AND NEW.policy_revision IS NULL
    AND NOT EXISTS (SELECT 1 FROM rss_client_attempts a WHERE a.candidate_id=r.id)))
 AND NOT EXISTS (SELECT 1 FROM download_processing p WHERE p.candidate_id=r.id AND p.status!='cancelled' AND NOT (p.status='blocked' AND p.scan_command_id IS NOT NULL))
 AND NOT EXISTS (SELECT 1 FROM rss_candidate_imports i WHERE i.candidate_id=r.id)
 -- A scan counts while it runs or while an import that it started has not finished.
 AND NOT EXISTS (SELECT 1 FROM downloaded_scan_commands s WHERE s.candidate_id=r.id AND (s.status NOT IN ('succeeded','failed','cancelled')
  OR EXISTS (SELECT 1 FROM downloaded_scan_children k JOIN import_journal j ON j.operation_id=k.operation_id
   WHERE k.command_id=s.id AND j.phase NOT IN ('preview','complete')))))
BEGIN SELECT RAISE(ABORT,'failure requires unprocessed receipt'); END;

-- Clearing a delayed block permits feed recapture. Its cancelled candidate has no
-- assignment or import history and can then be replaced like any other cancellation.
CREATE TRIGGER released_delay_cleanup BEFORE DELETE ON rss_candidates
WHEN OLD.status='cancelled'
BEGIN
 DELETE FROM download_failures WHERE candidate_id=OLD.id AND allowed_at IS NOT NULL;
END;

-- One consumed listing per external job. Never replay an uncertain remote mutation.
CREATE TABLE queue_removals (
 id INTEGER PRIMARY KEY,
 provider_id TEXT NOT NULL REFERENCES providers(id) ON DELETE CASCADE,
 media_type TEXT NOT NULL CHECK(media_type IN ('tv','movies')),
 revision INTEGER NOT NULL,
 hash TEXT NOT NULL,
 command_id TEXT NOT NULL,
 action TEXT NOT NULL CHECK(action IN ('remove_keep','remove_delete')),
 status TEXT NOT NULL DEFAULT 'pending' CHECK(status IN ('pending','running','confirmed','unknown','rejected')),
 UNIQUE(provider_id,media_type,hash)
) STRICT;
CREATE TRIGGER queue_removals_expire AFTER UPDATE OF command_id ON download_refresh_snapshots
BEGIN
 DELETE FROM queue_removals WHERE provider_id=NEW.provider_id AND media_type=NEW.media_type
   AND status NOT IN ('pending','running') AND command_id IS NOT NEW.command_id;
END;
