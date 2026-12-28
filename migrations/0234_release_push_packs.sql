-- A pushed release may cover several episodes. Its receipt then captures all of them.
DROP TRIGGER release_push_episode;
CREATE TRIGGER release_push_episode BEFORE INSERT ON rss_candidate_episodes
WHEN EXISTS(SELECT 1 FROM release_push_receipts p WHERE p.candidate_id=NEW.candidate_id
    AND (json_extract(p.captured_target_json,'$.episode_id') IS NEW.episode_id
        OR EXISTS(SELECT 1 FROM json_each(p.captured_target_json,'$.episode_ids') e WHERE e.value=NEW.episode_id)) IS NOT 1)
BEGIN
    SELECT RAISE(ABORT,'release push must match captured episode');
END;
