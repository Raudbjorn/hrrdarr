-- The writer records exactly which observed receipts the current profile allows
-- this candidate to upgrade. Other overlapping claims still exclude preparation.
ALTER TABLE rss_candidates ADD COLUMN queue_upgrades_json TEXT NOT NULL DEFAULT '[]'
 CHECK(json_valid(queue_upgrades_json) AND json_type(queue_upgrades_json)='array');

DROP TRIGGER rss_movie_target_owned;
CREATE TRIGGER rss_movie_target_owned BEFORE UPDATE OF status ON rss_candidates
WHEN NEW.status='prepared' AND EXISTS(SELECT 1 FROM rss_candidates owner WHERE owner.id!=NEW.id AND owner.movie_id=NEW.movie_id AND owner.status IN ('prepared','submitting','reconciling','observed','needs_attention')
 AND NOT (owner.status='observed' AND owner.comparison_facts_json IS NOT NULL AND owner.id IN (SELECT value FROM json_each(NEW.queue_upgrades_json)))
 AND NOT EXISTS(SELECT 1 FROM download_failures f WHERE f.candidate_id=owner.id) AND NOT EXISTS(SELECT 1 FROM rss_candidate_imports i JOIN import_journal j ON j.operation_id=i.operation_id JOIN import_history h ON h.operation_id=j.operation_id WHERE i.candidate_id=owner.id AND j.phase='complete') AND NOT EXISTS(SELECT 1 FROM downloaded_scan_complete_coverage v WHERE v.candidate_id=owner.id))
BEGIN SELECT RAISE(ABORT,'movie target already owned'); END;

DROP TRIGGER rss_episode_target_owned;
CREATE TRIGGER rss_episode_target_owned BEFORE UPDATE OF status ON rss_candidates
WHEN NEW.status='prepared' AND EXISTS(SELECT 1 FROM rss_candidate_episodes incoming JOIN rss_candidate_episodes existing ON existing.episode_id=incoming.episode_id JOIN rss_candidates owner ON owner.id=existing.candidate_id WHERE incoming.candidate_id=NEW.id AND owner.id!=NEW.id AND owner.status IN ('prepared','submitting','reconciling','observed','needs_attention')
 AND NOT (owner.status='observed' AND owner.comparison_facts_json IS NOT NULL AND owner.id IN (SELECT value FROM json_each(NEW.queue_upgrades_json)))
 AND NOT EXISTS(SELECT 1 FROM download_failures f WHERE f.candidate_id=owner.id) AND NOT EXISTS(SELECT 1 FROM rss_candidate_imports i JOIN import_journal j ON j.operation_id=i.operation_id JOIN import_history h ON h.operation_id=j.operation_id WHERE i.candidate_id=owner.id AND j.phase='complete') AND NOT EXISTS(SELECT 1 FROM downloaded_scan_complete_coverage v WHERE v.candidate_id=owner.id))
BEGIN SELECT RAISE(ABORT,'episode target already owned'); END;

-- The upgrade can be imported while the older job is still active. This does
-- not give an untracked scan or the older job authority over the upgrade.
DROP TRIGGER downloaded_scan_child_admit;
CREATE TRIGGER downloaded_scan_child_admit BEFORE INSERT ON downloaded_scan_children BEGIN
 SELECT CASE WHEN NOT EXISTS(SELECT 1 FROM downloaded_scan_commands p WHERE p.id=NEW.command_id AND p.status='running' AND p.inventory_revision=0 AND p.cancel_requested=0 AND ((p.media_type='tv' AND NEW.movie_id IS NULL) OR (p.media_type='movies' AND NEW.series_id IS NULL)) AND (NEW.source_path=p.source_path OR substr(NEW.source_path,1,length(rtrim(p.source_path,'/'))+1)=rtrim(p.source_path,'/')||'/')) THEN RAISE(ABORT,'child requires unpublished scoped inventory') END;
 SELECT CASE WHEN NEW.operation_id IS NOT NULL OR NEW.resume_generation!=0 OR NEW.resume_requested!=0 OR NEW.disposition NOT IN ('ready','rejected','already_imported') OR (NEW.selected=1 AND NEW.disposition!='ready') OR (NEW.selected=0 AND NEW.disposition='ready') THEN RAISE(ABORT,'invalid initial child disposition') END;
 SELECT CASE WHEN (json_type(NEW.decision_json,'$.version') IS NOT 'integer' OR json_extract(NEW.decision_json,'$.version') IS NOT 1) OR (NEW.source_identity_json IS NOT NULL AND ((json_type(NEW.source_identity_json,'$.version') IS NOT 'integer' OR json_extract(NEW.source_identity_json,'$.version') IS NOT 1) OR json_type(NEW.source_identity_json,'$.dev') IS NOT 'integer' OR json_type(NEW.source_identity_json,'$.ino') IS NOT 'integer')) THEN RAISE(ABORT,'invalid scan evidence version') END;
 SELECT CASE WHEN NEW.source_dev IS NOT NULL AND ((NEW.source_identity_json -> '$.dev') IS NOT NEW.source_dev OR (NEW.source_identity_json -> '$.ino') IS NOT NEW.source_ino) THEN RAISE(ABORT,'scan inode key differs from evidence') END;
 SELECT CASE WHEN EXISTS(SELECT 1 FROM json_each(NEW.reasons_json) WHERE type!='text' OR length(value)>128 OR value GLOB '*[^a-z0-9_]*') OR (SELECT count(*) FROM json_each(NEW.reasons_json))!=(SELECT count(DISTINCT value) FROM json_each(NEW.reasons_json)) THEN RAISE(ABORT,'invalid scan reason') END;
 SELECT CASE WHEN NEW.selected=1 AND EXISTS(SELECT 1 FROM downloaded_scan_reserved_children c WHERE c.command_id!=NEW.command_id AND (c.destination=NEW.destination OR c.source_path=NEW.source_path OR (c.source_dev=NEW.source_dev AND c.source_ino=NEW.source_ino) OR (NEW.movie_id IS NOT NULL AND c.movie_id=NEW.movie_id))) THEN RAISE(ABORT,'scan path or movie already reserved') END;
 SELECT CASE WHEN NEW.selected=1 AND EXISTS(SELECT 1 FROM rescan_commands r WHERE r.status IN ('queued','running','retry_wait') AND ((NEW.series_id IS NOT NULL AND r.series_id=NEW.series_id) OR (NEW.movie_id IS NOT NULL AND r.movie_id=NEW.movie_id))) THEN RAISE(ABORT,'scan owner has active rescan') END;
 SELECT CASE WHEN NEW.selected=1 AND NEW.movie_id IS NOT NULL AND EXISTS(SELECT 1 FROM rss_candidates r JOIN downloaded_scan_commands p ON p.id=NEW.command_id WHERE r.movie_id=NEW.movie_id AND r.status IN ('prepared','submitting','reconciling','observed','needs_attention') AND r.id IS NOT p.candidate_id
 AND NOT EXISTS(SELECT 1 FROM rss_candidates upgrade JOIN json_each(upgrade.queue_upgrades_json) prior
     WHERE upgrade.id=p.candidate_id AND upgrade.status='observed' AND r.status='observed' AND prior.value=r.id)
 AND NOT EXISTS(SELECT 1 FROM download_failures f WHERE f.candidate_id=r.id) AND NOT EXISTS(SELECT 1 FROM rss_candidate_imports i JOIN import_journal j ON j.operation_id=i.operation_id WHERE i.candidate_id=r.id AND j.phase='complete') AND NOT EXISTS(SELECT 1 FROM downloaded_scan_complete_coverage v WHERE v.candidate_id=r.id)) THEN RAISE(ABORT,'scan movie has unrelated receipt owner') END;
END;
DROP TRIGGER downloaded_scan_member_admit;
CREATE TRIGGER downloaded_scan_member_admit BEFORE INSERT ON downloaded_scan_child_episodes BEGIN
 SELECT CASE WHEN NOT EXISTS(SELECT 1 FROM downloaded_scan_children c JOIN downloaded_scan_commands p ON p.id=c.command_id JOIN episodes e ON e.id=NEW.episode_id WHERE c.id=NEW.child_id AND c.command_id=NEW.command_id AND c.selected=1 AND c.series_id=NEW.series_id AND e.series_id=NEW.series_id AND e.episode_file_id IS NEW.expected_old_episode_file_id AND p.status='running' AND p.inventory_revision=0 AND p.cancel_requested=0) THEN RAISE(ABORT,'invalid scan episode membership') END;
 SELECT CASE WHEN (SELECT count(*) FROM downloaded_scan_child_episodes WHERE command_id=NEW.command_id)>=20000 THEN RAISE(ABORT,'scan membership capacity reached') END;
 SELECT CASE WHEN EXISTS(SELECT 1 FROM downloaded_scan_child_episodes m JOIN downloaded_scan_reserved_children c ON c.id=m.child_id WHERE m.episode_id=NEW.episode_id AND m.command_id!=NEW.command_id) THEN RAISE(ABORT,'scan episode already reserved') END;
 SELECT CASE WHEN EXISTS(SELECT 1 FROM rss_candidate_episodes e JOIN rss_candidates r ON r.id=e.candidate_id JOIN downloaded_scan_commands p ON p.id=NEW.command_id WHERE e.episode_id=NEW.episode_id AND r.status IN ('prepared','submitting','reconciling','observed','needs_attention') AND r.id IS NOT p.candidate_id
 AND NOT EXISTS(SELECT 1 FROM rss_candidates upgrade JOIN json_each(upgrade.queue_upgrades_json) prior
     WHERE upgrade.id=p.candidate_id AND upgrade.status='observed' AND r.status='observed' AND prior.value=r.id)
 AND NOT EXISTS(SELECT 1 FROM download_failures f WHERE f.candidate_id=r.id) AND NOT EXISTS(SELECT 1 FROM rss_candidate_imports i JOIN import_journal j ON j.operation_id=i.operation_id WHERE i.candidate_id=r.id AND j.phase='complete') AND NOT EXISTS(SELECT 1 FROM downloaded_scan_complete_coverage v WHERE v.candidate_id=r.id)) THEN RAISE(ABORT,'scan episode has unrelated receipt owner') END;
END;
