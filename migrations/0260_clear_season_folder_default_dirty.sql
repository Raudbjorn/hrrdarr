-- 0257_season_folder_defaults updates naming_settings.season_folder_format during migration,
-- firing health_season_folder_format (0181) and leaving ('tv','season_folder_naming') dirty
-- (generation=1, pending_reasons=8, due_at=0) on untouched installations. Reset it in place
-- (preserving rowid order) only when it was never evaluated, no season-folder series exist,
-- and naming_settings is still at 0257's exact seeded defaults.
DROP TRIGGER health_checks_identity;
UPDATE health_checks
SET generation=0, pending_reasons=0, due_at=NULL
WHERE scope='tv' AND check_key='season_folder_naming'
  AND checked_at IS NULL
  AND observed_generation IS NULL
  AND last_error IS NULL
  AND generation=1
  AND pending_reasons=8
  AND due_at=0
  AND NOT EXISTS(SELECT 1 FROM library_settings WHERE media_type='tv' AND season_folder=1)
  AND NOT EXISTS(SELECT 1 FROM health_command_checks WHERE scope='tv' AND check_key='season_folder_naming')
  AND NOT EXISTS(SELECT 1 FROM health_valid_generations WHERE scope='tv' AND check_key='season_folder_naming')
  AND EXISTS(
    SELECT 1 FROM naming_settings
    WHERE domain='tv' AND rename_enabled=0 AND revision=3
      AND season_folder_format='Season {season}'
      AND specials_folder_format='Specials'
      AND standard_episode_format='{Series Title} - S{season:00}E{episode:00} - {Episode Title} [{Quality Title}]'
      AND daily_episode_format='{Series Title} - {Air-Date} - {Episode Title} [{Quality Title}]'
      AND anime_episode_format='{Series Title} - S{season:00}E{episode:00} - {Episode Title} [{Quality Title}]'
      AND multi_episode_style=5
  );
CREATE TRIGGER health_checks_identity BEFORE UPDATE ON health_checks BEGIN SELECT CASE WHEN NEW.scope IS NOT OLD.scope OR NEW.check_key IS NOT OLD.check_key OR NEW.generation<OLD.generation OR NEW.generation>OLD.generation+1 THEN RAISE(ABORT,'invalid health identity or generation') END; END;
