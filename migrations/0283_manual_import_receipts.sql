-- Manual imports may finish an observed download receipt without pretending it was an RSS/scan import.
CREATE TABLE manual_import_receipts (
    candidate_id TEXT PRIMARY KEY NOT NULL REFERENCES rss_candidates(id) ON DELETE RESTRICT,
    operation_id TEXT NOT NULL UNIQUE REFERENCES import_journal(operation_id) ON DELETE RESTRICT,
    media_type TEXT NOT NULL CHECK(media_type IN ('tv','movies')),
    created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP
) STRICT;
CREATE INDEX manual_import_receipts_operation ON manual_import_receipts(operation_id);
CREATE TRIGGER manual_import_receipt_admit BEFORE INSERT ON manual_import_receipts BEGIN
 SELECT CASE WHEN NOT EXISTS(SELECT 1 FROM rss_candidates r WHERE r.id=NEW.candidate_id AND r.status='observed' AND r.media_type=NEW.media_type) THEN RAISE(ABORT,'manual receipt requires observed receipt') END;
 SELECT CASE WHEN NOT EXISTS(SELECT 1 FROM operations o JOIN import_journal j ON j.operation_id=o.id WHERE o.id=NEW.operation_id AND j.phase IN ('preview','staging','staged','published','committed')) THEN RAISE(ABORT,'manual receipt requires manual journal') END;
 SELECT CASE WHEN EXISTS(SELECT 1 FROM rss_candidate_imports WHERE candidate_id=NEW.candidate_id) THEN RAISE(ABORT,'manual receipt conflicts with RSS import') END;
END;
CREATE TRIGGER manual_import_receipt_immutable BEFORE UPDATE ON manual_import_receipts BEGIN SELECT RAISE(ABORT,'manual receipt is immutable'); END;
CREATE TRIGGER manual_import_receipt_retained BEFORE DELETE ON manual_import_receipts BEGIN SELECT RAISE(ABORT,'manual receipt must be retained'); END;
CREATE VIEW manual_import_complete_coverage AS
 SELECT candidate_id FROM manual_import_receipts r JOIN import_journal j ON j.operation_id=r.operation_id WHERE j.phase='complete';
CREATE TRIGGER manual_receipt_after_complete AFTER UPDATE OF phase ON import_journal
WHEN NEW.phase='complete' AND OLD.phase IS NOT 'complete' AND EXISTS(SELECT 1 FROM manual_import_receipts r WHERE r.operation_id=NEW.operation_id)
BEGIN
 INSERT INTO client_controls(candidate_id,automatic,action)
 SELECT r.candidate_id,1,'mark_imported' FROM manual_import_receipts r
 JOIN rss_candidates c ON c.id=r.candidate_id AND c.status='observed'
 JOIN providers p ON p.id=c.client_id AND p.revision=c.client_revision AND p.enabled=1
 JOIN provider_scopes s ON s.provider_id=p.id AND s.media_type=c.media_type
 LEFT JOIN download_scope_options o ON o.provider_id=p.id AND o.media_type=c.media_type
 WHERE r.operation_id=NEW.operation_id AND coalesce(s.imported_category,o.imported_category) IS NOT NULL
 ON CONFLICT(candidate_id,automatic) DO NOTHING;
END;
