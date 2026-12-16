-- Movie settings can survive upgrades and imports even when current forms reject them.
INSERT INTO health_checks(scope,check_key,startup,scheduled,compatibility_type) VALUES
 ('tv','app_data_location',1,1,'AppDataLocationCheck'),
 ('movies','app_data_location',1,1,'AppDataLocationCheck'),
 ('tv','allowed_hosts',1,1,'AllowedHostsCheck'),
 ('movies','allowed_hosts',1,1,'AllowedHostsCheck'),
 ('movies','ptp_old_settings',1,1,'PTPOldSettingsCheck'),
 ('movies','movie_folder_naming',1,1,'NamingConfigCheck');

-- Keep observations stale until a new generation evaluates the committed settings.
CREATE TRIGGER health_movie_naming_update AFTER UPDATE OF movie_folder_format ON naming_settings
WHEN NEW.domain='movies' AND NEW.movie_folder_format IS NOT OLD.movie_folder_format BEGIN
 UPDATE health_lifecycle SET schedule_error='health_invariant' WHERE id=1 AND EXISTS(
   SELECT 1 FROM health_checks WHERE scope='movies' AND check_key='movie_folder_naming' AND generation=9007199254740991);
 UPDATE health_checks SET generation=generation+1, pending_reasons=pending_reasons|8, due_at=0
 WHERE scope='movies' AND check_key='movie_folder_naming' AND generation<9007199254740991;
END;
CREATE TRIGGER health_ptp_insert AFTER INSERT ON providers
WHEN NEW.implementation='passthepopcorn' BEGIN
 UPDATE health_lifecycle SET schedule_error='health_invariant' WHERE id=1 AND EXISTS(
   SELECT 1 FROM health_checks WHERE scope='movies' AND check_key='ptp_old_settings' AND generation=9007199254740991);
 UPDATE health_checks SET generation=generation+1, pending_reasons=pending_reasons|8, due_at=0
 WHERE scope='movies' AND check_key='ptp_old_settings' AND generation<9007199254740991;
END;
CREATE TRIGGER health_ptp_update AFTER UPDATE OF credentials ON providers
WHEN NEW.implementation='passthepopcorn' AND NEW.credentials IS NOT OLD.credentials BEGIN
 UPDATE health_lifecycle SET schedule_error='health_invariant' WHERE id=1 AND EXISTS(
   SELECT 1 FROM health_checks WHERE scope='movies' AND check_key='ptp_old_settings' AND generation=9007199254740991);
 UPDATE health_checks SET generation=generation+1, pending_reasons=pending_reasons|8, due_at=0
 WHERE scope='movies' AND check_key='ptp_old_settings' AND generation<9007199254740991;
END;
CREATE TRIGGER health_ptp_delete AFTER DELETE ON providers
WHEN OLD.implementation='passthepopcorn' BEGIN
 UPDATE health_lifecycle SET schedule_error='health_invariant' WHERE id=1 AND EXISTS(
   SELECT 1 FROM health_checks WHERE scope='movies' AND check_key='ptp_old_settings' AND generation=9007199254740991);
 UPDATE health_checks SET generation=generation+1, pending_reasons=pending_reasons|8, due_at=0
 WHERE scope='movies' AND check_key='ptp_old_settings' AND generation<9007199254740991;
END;
