-- The daily orphan sweep checks retained history for each detached file.
CREATE INDEX import_history_file ON import_history(episode_file_id) WHERE episode_file_id IS NOT NULL;
CREATE INDEX import_history_member_file ON import_history_episodes(episode_file_id);
