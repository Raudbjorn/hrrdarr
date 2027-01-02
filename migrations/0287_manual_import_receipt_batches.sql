-- Track every authorized manual-import operation belonging to a single download receipt
-- so multi-file manual import batches only report complete coverage and enqueue
-- mark_imported once every non-cancelled member operation has reached phase='complete'.
CREATE TABLE manual_import_receipt_members (
    candidate_id TEXT NOT NULL REFERENCES rss_candidates(id) ON DELETE RESTRICT,
    operation_id TEXT NOT NULL UNIQUE REFERENCES import_journal(operation_id) ON DELETE RESTRICT,
    media_type TEXT NOT NULL CHECK(media_type IN ('tv','movies')),
    state TEXT NOT NULL DEFAULT 'active' CHECK(state IN ('active','cancelled')),
    created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
    PRIMARY KEY (candidate_id, operation_id)
) STRICT;
CREATE INDEX manual_import_receipt_members_operation ON manual_import_receipt_members(operation_id);
-- Backfill existing single-operation manual receipts before attaching the admission trigger,
-- because historical receipts may already have completed import journals.
INSERT OR IGNORE INTO manual_import_receipt_members(candidate_id,operation_id,media_type,state,created_at)
 SELECT candidate_id,operation_id,media_type,'active',created_at FROM manual_import_receipts;
CREATE TRIGGER manual_import_receipt_member_admit BEFORE INSERT ON manual_import_receipt_members BEGIN
 SELECT CASE WHEN NEW.state!='active' THEN RAISE(ABORT,'manual receipt member must start active') END;
 SELECT CASE WHEN NOT EXISTS(SELECT 1 FROM rss_candidates r WHERE r.id=NEW.candidate_id AND r.status='observed' AND r.media_type=NEW.media_type) THEN RAISE(ABORT,'manual receipt requires observed receipt') END;
 SELECT CASE WHEN NOT EXISTS(SELECT 1 FROM operations o JOIN import_journal j ON j.operation_id=o.id WHERE o.id=NEW.operation_id AND j.phase IN ('preview','staging','staged','published','committed') AND ((o.media_type='episode' AND NEW.media_type='tv') OR (o.media_type='movie' AND NEW.media_type='movies'))) THEN RAISE(ABORT,'manual receipt requires manual journal') END;
 SELECT CASE WHEN EXISTS(SELECT 1 FROM rss_candidate_imports WHERE candidate_id=NEW.candidate_id) THEN RAISE(ABORT,'manual receipt conflicts with RSS import') END;
END;
CREATE TRIGGER manual_import_receipt_member_transition BEFORE UPDATE ON manual_import_receipt_members BEGIN
 SELECT CASE WHEN NEW.candidate_id IS NOT OLD.candidate_id OR NEW.operation_id IS NOT OLD.operation_id OR NEW.media_type IS NOT OLD.media_type OR NEW.created_at IS NOT OLD.created_at THEN RAISE(ABORT,'manual receipt member identity is immutable') END;
 SELECT CASE WHEN NEW.state='cancelled' AND NOT (EXISTS(SELECT 1 FROM import_journal j WHERE j.operation_id=NEW.operation_id AND j.phase='preview') AND NOT EXISTS(SELECT 1 FROM manual_import_commands mc WHERE mc.operation_id=NEW.operation_id AND mc.status IN ('queued','retry_wait','running'))) THEN RAISE(ABORT,'cannot cancel active or started manual receipt member') END;
END;
CREATE TRIGGER manual_import_receipt_member_retained BEFORE DELETE ON manual_import_receipt_members BEGIN SELECT RAISE(ABORT,'manual receipt member must be retained'); END;
CREATE TRIGGER manual_receipt_member_after_cancel AFTER UPDATE OF status ON manual_import_commands
WHEN NEW.status='cancelled' AND OLD.status IS NOT 'cancelled'
BEGIN
 UPDATE manual_import_receipt_members SET state='cancelled'
 WHERE operation_id=NEW.operation_id AND state='active'
  AND EXISTS(SELECT 1 FROM import_journal j WHERE j.operation_id=NEW.operation_id AND j.phase='preview')
  AND NOT EXISTS(SELECT 1 FROM manual_import_commands mc WHERE mc.operation_id=NEW.operation_id AND mc.status IN ('queued','retry_wait','running'));
 INSERT INTO client_controls(candidate_id,automatic,action)
 SELECT r.candidate_id,1,'mark_imported' FROM manual_import_receipt_members r
 JOIN manual_import_complete_coverage cov ON cov.candidate_id=r.candidate_id
 JOIN rss_candidates c ON c.id=r.candidate_id AND c.status='observed'
 JOIN providers p ON p.id=c.client_id AND p.revision=c.client_revision AND p.enabled=1
 JOIN provider_scopes s ON s.provider_id=p.id AND s.media_type=c.media_type
 LEFT JOIN download_scope_options o ON o.provider_id=p.id AND o.media_type=c.media_type
 WHERE r.operation_id=NEW.operation_id AND coalesce(s.imported_category,o.imported_category) IS NOT NULL
 ON CONFLICT(candidate_id,automatic) DO NOTHING;
END;
DROP TRIGGER manual_receipt_after_complete;
DROP VIEW manual_import_complete_coverage;
CREATE VIEW manual_import_complete_coverage AS
 SELECT m.candidate_id FROM manual_import_receipt_members m
 JOIN import_journal j ON j.operation_id=m.operation_id
 WHERE m.state='active' OR j.phase='complete'
 GROUP BY m.candidate_id
 HAVING count(*)>0 AND count(*)=sum(CASE WHEN j.phase='complete' THEN 1 ELSE 0 END);
CREATE TRIGGER manual_receipt_after_complete AFTER UPDATE OF phase ON import_journal
WHEN NEW.phase='complete' AND OLD.phase IS NOT 'complete' AND EXISTS(SELECT 1 FROM manual_import_receipt_members r WHERE r.operation_id=NEW.operation_id)
BEGIN
 INSERT INTO client_controls(candidate_id,automatic,action)
 SELECT r.candidate_id,1,'mark_imported' FROM manual_import_receipt_members r
 JOIN manual_import_complete_coverage cov ON cov.candidate_id=r.candidate_id
 JOIN rss_candidates c ON c.id=r.candidate_id AND c.status='observed'
 JOIN providers p ON p.id=c.client_id AND p.revision=c.client_revision AND p.enabled=1
 JOIN provider_scopes s ON s.provider_id=p.id AND s.media_type=c.media_type
 LEFT JOIN download_scope_options o ON o.provider_id=p.id AND o.media_type=c.media_type
 WHERE r.operation_id=NEW.operation_id AND coalesce(s.imported_category,o.imported_category) IS NOT NULL
 ON CONFLICT(candidate_id,automatic) DO NOTHING;
END;
