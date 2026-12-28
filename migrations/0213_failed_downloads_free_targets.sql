-- A confirmed failure no longer holds its episodes or movie, whether or not a replacement was
-- requested. The failed release itself stays excluded.
DROP TRIGGER rss_movie_target_owned;
CREATE TRIGGER rss_movie_target_owned BEFORE UPDATE OF status ON rss_candidates
WHEN NEW.status='prepared' AND EXISTS(SELECT 1 FROM rss_candidates owner WHERE owner.id!=NEW.id AND owner.movie_id=NEW.movie_id AND owner.status IN ('prepared','submitting','reconciling','observed','needs_attention') AND NOT EXISTS(SELECT 1 FROM download_failures f WHERE f.candidate_id=owner.id) AND NOT EXISTS(SELECT 1 FROM rss_candidate_imports i JOIN import_journal j ON j.operation_id=i.operation_id JOIN import_history h ON h.operation_id=j.operation_id WHERE i.candidate_id=owner.id AND j.phase='complete') AND NOT EXISTS(SELECT 1 FROM downloaded_scan_complete_coverage v WHERE v.candidate_id=owner.id))
BEGIN SELECT RAISE(ABORT,'movie target already owned'); END;

DROP TRIGGER rss_episode_target_owned;
CREATE TRIGGER rss_episode_target_owned BEFORE UPDATE OF status ON rss_candidates
WHEN NEW.status='prepared' AND EXISTS(SELECT 1 FROM rss_candidate_episodes incoming JOIN rss_candidate_episodes existing ON existing.episode_id=incoming.episode_id JOIN rss_candidates owner ON owner.id=existing.candidate_id WHERE incoming.candidate_id=NEW.id AND owner.id!=NEW.id AND owner.status IN ('prepared','submitting','reconciling','observed','needs_attention') AND NOT EXISTS(SELECT 1 FROM download_failures f WHERE f.candidate_id=owner.id) AND NOT EXISTS(SELECT 1 FROM rss_candidate_imports i JOIN import_journal j ON j.operation_id=i.operation_id JOIN import_history h ON h.operation_id=j.operation_id WHERE i.candidate_id=owner.id AND j.phase='complete') AND NOT EXISTS(SELECT 1 FROM downloaded_scan_complete_coverage v WHERE v.candidate_id=owner.id))
BEGIN SELECT RAISE(ABORT,'episode target already owned'); END;
