-- History outlives the title it is about. Receipts, scans and imports referred to the live series,
-- movie, episode and file rows, so a title that ever had one of them could never be removed. IDs of
-- removed rows are never used again (retired_resource_ids), so a stale one stays unambiguous.
--
-- Dropping a REFERENCES clause is the documented writable_schema edit: the stored rows do not
-- change. The guard table fails the whole migration when a replacement did not apply.
PRAGMA writable_schema=ON;
UPDATE sqlite_schema SET sql=replace(replace(sql,' REFERENCES episodes(id)',''),' REFERENCES movies(id)','')
 WHERE type='table' AND name='operations';
UPDATE sqlite_schema SET sql=replace(replace(sql,' REFERENCES episodes(id) ON DELETE RESTRICT',''),' REFERENCES movies(id) ON DELETE RESTRICT','')
 WHERE type='table' AND name='import_history';
UPDATE sqlite_schema SET sql=replace(sql,' REFERENCES episodes(id) ON DELETE RESTRICT','')
 WHERE type='table' AND name='import_history_episodes';
UPDATE sqlite_schema SET sql=replace(replace(sql,' REFERENCES episodes(id) ON DELETE RESTRICT',''),' REFERENCES movies(id) ON DELETE RESTRICT','')
 WHERE type='table' AND name='snapshot_history_events';
UPDATE sqlite_schema SET sql=replace(replace(replace(sql,' REFERENCES series(id) ON DELETE RESTRICT',''),' REFERENCES movies(id) ON DELETE RESTRICT',''),' REFERENCES movie_files(id) ON DELETE RESTRICT','')
 WHERE type='table' AND name='downloaded_scan_children';
UPDATE sqlite_schema SET sql=replace(replace(replace(sql,' REFERENCES episodes(id) ON DELETE RESTRICT',''),' REFERENCES series(id) ON DELETE RESTRICT',''),' REFERENCES episode_files(id) ON DELETE RESTRICT','')
 WHERE type='table' AND name='downloaded_scan_child_episodes';
UPDATE sqlite_schema SET sql=replace(replace(sql,' REFERENCES episodes(id) ON DELETE RESTRICT',''),' REFERENCES movies(id) ON DELETE RESTRICT','')
 WHERE type='table' AND name='downloaded_scan_coverage';
UPDATE sqlite_schema SET sql=replace(replace(sql,' REFERENCES episode_files(id) ON DELETE RESTRICT',''),' REFERENCES movie_files(id) ON DELETE RESTRICT','')
 WHERE type='table' AND name='scan_import_replacements';
UPDATE sqlite_schema SET sql=replace(replace(sql,' REFERENCES series(id) ON DELETE RESTRICT',''),' REFERENCES movies(id) ON DELETE RESTRICT','')
 WHERE type='table' AND name='rss_candidates';
UPDATE sqlite_schema SET sql=replace(sql,','||char(10)||' FOREIGN KEY(episode_id,series_id) REFERENCES episodes(id,series_id) ON DELETE RESTRICT','')
 WHERE type='table' AND name='rss_candidate_episodes';
UPDATE sqlite_schema SET sql=replace(replace(sql,' REFERENCES episode_files(id) ON DELETE RESTRICT',''),' REFERENCES movie_files(id) ON DELETE RESTRICT','')
 WHERE type='table' AND name='rss_candidate_imports';
PRAGMA writable_schema=RESET;
CREATE TABLE history_outlives_guard (valid INTEGER NOT NULL CHECK(valid=1));
INSERT INTO history_outlives_guard SELECT NOT EXISTS(
 SELECT 1 FROM sqlite_schema t JOIN pragma_foreign_key_list(t.name) f
 WHERE t.type='table' AND t.name IN ('operations','import_history','import_history_episodes','snapshot_history_events','downloaded_scan_children','downloaded_scan_child_episodes','downloaded_scan_coverage','scan_import_replacements','rss_candidates','rss_candidate_episodes','rss_candidate_imports')
  AND f."table" IN ('series','movies','episodes','episode_files','movie_files'));
DROP TABLE history_outlives_guard;

-- A new record must still be about something in the library. It may outlive it afterwards.
CREATE TRIGGER operations_live_target BEFORE INSERT ON operations
 WHEN (NEW.episode_id IS NOT NULL AND NOT EXISTS(SELECT 1 FROM episodes t WHERE t.id=NEW.episode_id))
  OR (NEW.movie_id IS NOT NULL AND NOT EXISTS(SELECT 1 FROM movies t WHERE t.id=NEW.movie_id))
BEGIN SELECT RAISE(ABORT,'operations needs an existing title'); END;
CREATE TRIGGER import_history_live_target BEFORE INSERT ON import_history
 WHEN (NEW.episode_id IS NOT NULL AND NOT EXISTS(SELECT 1 FROM episodes t WHERE t.id=NEW.episode_id))
  OR (NEW.movie_id IS NOT NULL AND NOT EXISTS(SELECT 1 FROM movies t WHERE t.id=NEW.movie_id))
BEGIN SELECT RAISE(ABORT,'import_history needs an existing title'); END;
CREATE TRIGGER import_history_episodes_live_target BEFORE INSERT ON import_history_episodes
 WHEN (NEW.episode_id IS NOT NULL AND NOT EXISTS(SELECT 1 FROM episodes t WHERE t.id=NEW.episode_id))
BEGIN SELECT RAISE(ABORT,'import_history_episodes needs an existing title'); END;
CREATE TRIGGER snapshot_history_events_live_target BEFORE INSERT ON snapshot_history_events
 WHEN (NEW.episode_id IS NOT NULL AND NOT EXISTS(SELECT 1 FROM episodes t WHERE t.id=NEW.episode_id))
  OR (NEW.movie_id IS NOT NULL AND NOT EXISTS(SELECT 1 FROM movies t WHERE t.id=NEW.movie_id))
BEGIN SELECT RAISE(ABORT,'snapshot_history_events needs an existing title'); END;
CREATE TRIGGER downloaded_scan_children_live_target BEFORE INSERT ON downloaded_scan_children
 WHEN (NEW.series_id IS NOT NULL AND NOT EXISTS(SELECT 1 FROM series t WHERE t.id=NEW.series_id))
  OR (NEW.movie_id IS NOT NULL AND NOT EXISTS(SELECT 1 FROM movies t WHERE t.id=NEW.movie_id))
  OR (NEW.expected_old_movie_file_id IS NOT NULL AND NOT EXISTS(SELECT 1 FROM movie_files t WHERE t.id=NEW.expected_old_movie_file_id))
BEGIN SELECT RAISE(ABORT,'downloaded_scan_children needs an existing title'); END;
CREATE TRIGGER downloaded_scan_children_live_target_update BEFORE UPDATE OF series_id,movie_id,expected_old_movie_file_id ON downloaded_scan_children
 WHEN (NEW.series_id IS NOT OLD.series_id AND NEW.series_id IS NOT NULL AND NOT EXISTS(SELECT 1 FROM series t WHERE t.id=NEW.series_id))
  OR (NEW.movie_id IS NOT OLD.movie_id AND NEW.movie_id IS NOT NULL AND NOT EXISTS(SELECT 1 FROM movies t WHERE t.id=NEW.movie_id))
  OR (NEW.expected_old_movie_file_id IS NOT OLD.expected_old_movie_file_id AND NEW.expected_old_movie_file_id IS NOT NULL AND NOT EXISTS(SELECT 1 FROM movie_files t WHERE t.id=NEW.expected_old_movie_file_id))
BEGIN SELECT RAISE(ABORT,'downloaded_scan_children needs an existing title'); END;
CREATE TRIGGER downloaded_scan_child_episodes_live_target BEFORE INSERT ON downloaded_scan_child_episodes
 WHEN (NEW.series_id IS NOT NULL AND NOT EXISTS(SELECT 1 FROM series t WHERE t.id=NEW.series_id))
  OR (NEW.episode_id IS NOT NULL AND NOT EXISTS(SELECT 1 FROM episodes t WHERE t.id=NEW.episode_id))
  OR (NEW.expected_old_episode_file_id IS NOT NULL AND NOT EXISTS(SELECT 1 FROM episode_files t WHERE t.id=NEW.expected_old_episode_file_id))
BEGIN SELECT RAISE(ABORT,'downloaded_scan_child_episodes needs an existing title'); END;
CREATE TRIGGER downloaded_scan_coverage_live_target BEFORE INSERT ON downloaded_scan_coverage
 WHEN (NEW.episode_id IS NOT NULL AND NOT EXISTS(SELECT 1 FROM episodes t WHERE t.id=NEW.episode_id))
  OR (NEW.movie_id IS NOT NULL AND NOT EXISTS(SELECT 1 FROM movies t WHERE t.id=NEW.movie_id))
BEGIN SELECT RAISE(ABORT,'downloaded_scan_coverage needs an existing title'); END;
CREATE TRIGGER scan_import_replacements_live_target BEFORE INSERT ON scan_import_replacements
 WHEN (NEW.old_episode_file_id IS NOT NULL AND NOT EXISTS(SELECT 1 FROM episode_files t WHERE t.id=NEW.old_episode_file_id))
  OR (NEW.old_movie_file_id IS NOT NULL AND NOT EXISTS(SELECT 1 FROM movie_files t WHERE t.id=NEW.old_movie_file_id))
BEGIN SELECT RAISE(ABORT,'scan_import_replacements needs an existing title'); END;
CREATE TRIGGER rss_candidates_live_target BEFORE INSERT ON rss_candidates
 WHEN (NEW.series_id IS NOT NULL AND NOT EXISTS(SELECT 1 FROM series t WHERE t.id=NEW.series_id))
  OR (NEW.movie_id IS NOT NULL AND NOT EXISTS(SELECT 1 FROM movies t WHERE t.id=NEW.movie_id))
BEGIN SELECT RAISE(ABORT,'rss_candidates needs an existing title'); END;
CREATE TRIGGER rss_candidates_live_target_update BEFORE UPDATE OF series_id,movie_id ON rss_candidates
 WHEN (NEW.series_id IS NOT OLD.series_id AND NEW.series_id IS NOT NULL AND NOT EXISTS(SELECT 1 FROM series t WHERE t.id=NEW.series_id))
  OR (NEW.movie_id IS NOT OLD.movie_id AND NEW.movie_id IS NOT NULL AND NOT EXISTS(SELECT 1 FROM movies t WHERE t.id=NEW.movie_id))
BEGIN SELECT RAISE(ABORT,'rss_candidates needs an existing title'); END;
CREATE TRIGGER rss_candidate_episodes_live_target BEFORE INSERT ON rss_candidate_episodes
 WHEN (NEW.episode_id IS NOT NULL AND NOT EXISTS(SELECT 1 FROM episodes t WHERE t.id=NEW.episode_id AND t.series_id=NEW.series_id))
BEGIN SELECT RAISE(ABORT,'rss_candidate_episodes needs an existing title'); END;
CREATE TRIGGER rss_candidate_imports_live_target BEFORE INSERT ON rss_candidate_imports
 WHEN (NEW.old_episode_file_id IS NOT NULL AND NOT EXISTS(SELECT 1 FROM episode_files t WHERE t.id=NEW.old_episode_file_id))
  OR (NEW.old_movie_file_id IS NOT NULL AND NOT EXISTS(SELECT 1 FROM movie_files t WHERE t.id=NEW.old_movie_file_id))
BEGIN SELECT RAISE(ABORT,'rss_candidate_imports needs an existing title'); END;
