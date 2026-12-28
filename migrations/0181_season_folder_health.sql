INSERT INTO health_checks(scope,check_key,startup,scheduled,compatibility_type)
VALUES('tv','season_folder_naming',1,1,'NamingConfigCheck');

CREATE TRIGGER health_season_folder_insert AFTER INSERT ON library_settings WHEN NEW.season_folder=1 BEGIN
 UPDATE health_lifecycle SET schedule_error='health_invariant' WHERE id=1 AND EXISTS(
   SELECT 1 FROM health_checks WHERE scope='tv' AND check_key='season_folder_naming' AND generation=9007199254740991);
 UPDATE health_checks SET generation=generation+1, pending_reasons=pending_reasons|8, due_at=0
 WHERE scope='tv' AND check_key='season_folder_naming' AND generation<9007199254740991;
END;

CREATE TRIGGER health_season_folder_delete AFTER DELETE ON library_settings WHEN OLD.season_folder=1 BEGIN
 UPDATE health_lifecycle SET schedule_error='health_invariant' WHERE id=1 AND EXISTS(
   SELECT 1 FROM health_checks WHERE scope='tv' AND check_key='season_folder_naming' AND generation=9007199254740991);
 UPDATE health_checks SET generation=generation+1, pending_reasons=pending_reasons|8, due_at=0
 WHERE scope='tv' AND check_key='season_folder_naming' AND generation<9007199254740991;
END;

CREATE TRIGGER health_season_folder_update AFTER UPDATE OF season_folder ON library_settings WHEN NEW.season_folder IS NOT OLD.season_folder BEGIN
 UPDATE health_lifecycle SET schedule_error='health_invariant' WHERE id=1 AND EXISTS(
   SELECT 1 FROM health_checks WHERE scope='tv' AND check_key='season_folder_naming' AND generation=9007199254740991);
 UPDATE health_checks SET generation=generation+1, pending_reasons=pending_reasons|8, due_at=0
 WHERE scope='tv' AND check_key='season_folder_naming' AND generation<9007199254740991;
END;

CREATE TRIGGER health_season_folder_format AFTER UPDATE OF season_folder_format ON naming_settings WHEN NEW.domain='tv' AND NEW.season_folder_format IS NOT OLD.season_folder_format BEGIN
 UPDATE health_lifecycle SET schedule_error='health_invariant' WHERE id=1 AND EXISTS(
   SELECT 1 FROM health_checks WHERE scope='tv' AND check_key='season_folder_naming' AND generation=9007199254740991);
 UPDATE health_checks SET generation=generation+1, pending_reasons=pending_reasons|8, due_at=0
 WHERE scope='tv' AND check_key='season_folder_naming' AND generation<9007199254740991;
END;
