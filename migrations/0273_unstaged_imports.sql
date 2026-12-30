-- A stopped singleton can surrender its plan before any stage exists. The caller
-- also verifies the private stage name is absent under the recorded directory.
DROP TRIGGER candidate_import_retained;
CREATE TRIGGER candidate_import_retained BEFORE DELETE ON rss_candidate_imports
WHEN OLD.retirement_state!='pending' OR OLD.retirement_json IS NOT NULL OR NOT EXISTS(
 SELECT 1 FROM import_journal j JOIN download_processing d ON d.candidate_id=OLD.candidate_id
 WHERE j.operation_id=OLD.operation_id AND j.phase IN ('preview','staging')
   AND j.stage_json IS NULL AND j.error_code IS NOT NULL
   AND d.status='importing' AND d.resume_requested=0 AND d.scan_command_id IS NULL
   AND NOT EXISTS(SELECT 1 FROM downloaded_scan_commands WHERE candidate_id=d.candidate_id)
   AND NOT EXISTS(SELECT 1 FROM manual_import_commands WHERE operation_id=j.operation_id)
   AND NOT EXISTS(SELECT 1 FROM import_history WHERE operation_id=j.operation_id))
BEGIN SELECT RAISE(ABORT,'download import facts must be retained'); END;

-- As in 0182, cancellation requires an unlinked receipt. It may now follow
-- importing; only the normal cancelled -> queued path starts a new round.
DROP TRIGGER processing_transition;
CREATE TRIGGER processing_transition BEFORE UPDATE ON download_processing WHEN NEW.scan_command_id IS NULL BEGIN
 SELECT CASE WHEN NEW.candidate_id IS NOT OLD.candidate_id OR NEW.created_at IS NOT OLD.created_at THEN RAISE(ABORT,'processing identity is immutable') END;
 SELECT CASE WHEN NOT ((OLD.status='queued' AND NEW.status IN ('checking','blocked','cancelled')) OR (OLD.status='checking' AND NEW.status IN ('queued','importing','blocked','cancelled')) OR (OLD.status='importing' AND NEW.status IN ('importing','imported','cancelled')) OR (OLD.status IN ('blocked','cancelled') AND NEW.status IN ('queued','cancelled'))) THEN RAISE(ABORT,'invalid processing transition') END;
 SELECT CASE WHEN NEW.total_preflight_attempts!=OLD.total_preflight_attempts+CASE WHEN OLD.status='queued' AND NEW.status='checking' THEN 1 ELSE 0 END OR NEW.preflight_attempts!=CASE WHEN OLD.status='queued' AND NEW.status='checking' THEN OLD.preflight_attempts+1 WHEN OLD.status IN ('blocked','cancelled') AND NEW.status='queued' THEN 0 ELSE OLD.preflight_attempts END THEN RAISE(ABORT,'invalid processing attempt counter') END;
 SELECT CASE WHEN NEW.policy_revision IS NOT OLD.policy_revision AND NOT(OLD.status IN ('blocked','cancelled') AND NEW.status='queued') THEN RAISE(ABORT,'processing authorization is immutable within retry round') END;
 SELECT CASE WHEN NEW.status IN ('checking','queued') AND NOT EXISTS(SELECT 1 FROM tracked_downloads r JOIN download_processing_policies p ON p.provider_id=r.client_id AND p.media_type=r.media_type JOIN providers v ON v.id=p.provider_id JOIN provider_scopes s ON s.provider_id=v.id AND s.media_type=r.media_type WHERE r.id=NEW.candidate_id AND r.status='observed' AND p.enabled=1 AND v.enabled=1 AND p.revision=NEW.policy_revision AND p.provider_revision=r.tracking_revision AND v.revision=r.tracking_revision) THEN RAISE(ABORT,'processing authorization changed') END;
 SELECT CASE WHEN NEW.status IN ('queued','checking','blocked','cancelled') AND EXISTS(SELECT 1 FROM rss_candidate_imports WHERE candidate_id=NEW.candidate_id) THEN RAISE(ABORT,'linked imports must resume same operation') END;
 SELECT CASE WHEN NEW.status IN ('importing','imported') AND NOT EXISTS(SELECT 1 FROM rss_candidate_imports WHERE candidate_id=NEW.candidate_id) THEN RAISE(ABORT,'processing requires linked import') END;
 SELECT CASE WHEN NEW.status='imported' AND NOT EXISTS(SELECT 1 FROM rss_candidate_imports i JOIN import_journal j ON j.operation_id=i.operation_id JOIN import_history h ON h.operation_id=j.operation_id WHERE i.candidate_id=NEW.candidate_id AND j.phase='complete') THEN RAISE(ABORT,'processing requires complete import history') END;
 SELECT CASE WHEN EXISTS(SELECT 1 FROM json_each(NEW.reasons_json) WHERE type!='text' OR length(value)>128 OR value GLOB '*[^a-z0-9_]*') THEN RAISE(ABORT,'invalid processing reason') END;
END;
