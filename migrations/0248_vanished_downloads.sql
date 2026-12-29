-- Downloads that successful client listings stopped reporting. A few of them in a row, over some
-- minutes, release the episode or movie that the download holds.
CREATE TABLE download_absences (
 candidate_id TEXT PRIMARY KEY REFERENCES rss_candidates(id) ON DELETE CASCADE,
 missing_since INTEGER NOT NULL CHECK(missing_since BETWEEN 0 AND 9007199254740991),
 refreshes INTEGER NOT NULL CHECK(refreshes BETWEEN 1 AND 9007199254740991)
) STRICT;
ALTER TABLE download_failures ADD COLUMN vanished INTEGER NOT NULL DEFAULT 0 CHECK(vanished IN (0,1));
-- A refused import that was cancelled never started, so its download can be given up as well. So can
-- one that a folder scan is done with: its row stays blocked, because it refers to that scan.
DROP TRIGGER failed_receipt_only;
CREATE TRIGGER failed_receipt_only BEFORE INSERT ON download_failures
WHEN NOT EXISTS (SELECT 1 FROM rss_candidates r WHERE r.id=NEW.candidate_id AND r.status='observed'
 AND NOT EXISTS (SELECT 1 FROM download_processing p WHERE p.candidate_id=r.id AND p.status!='cancelled' AND NOT (p.status='blocked' AND p.scan_command_id IS NOT NULL))
 AND NOT EXISTS (SELECT 1 FROM rss_candidate_imports i WHERE i.candidate_id=r.id)
 -- A scan counts while it runs or while an import that it started has not finished.
 AND NOT EXISTS (SELECT 1 FROM downloaded_scan_commands s WHERE s.candidate_id=r.id AND (s.status NOT IN ('succeeded','failed','cancelled')
  OR EXISTS (SELECT 1 FROM downloaded_scan_children k JOIN import_journal j ON j.operation_id=k.operation_id
   WHERE k.command_id=s.id AND j.phase NOT IN ('preview','complete')))))
BEGIN SELECT RAISE(ABORT,'failure requires unprocessed observed receipt'); END;
CREATE TRIGGER failed_receipt_no_resume BEFORE UPDATE OF status ON download_processing
WHEN NEW.status!='cancelled' AND EXISTS(SELECT 1 FROM download_failures WHERE candidate_id=NEW.candidate_id)
BEGIN SELECT RAISE(ABORT,'failed receipt cannot import'); END;
