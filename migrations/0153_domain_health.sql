-- Update permission and version checks share the same precedence as the native update check.
INSERT INTO health_checks(scope,check_key,startup,scheduled,compatibility_type) VALUES
 ('movies','api_key',1,1,'ApiKeyValidationCheck'),
 ('movies','download_client_automatic_removal',1,1,'DownloadClientRemovesCompletedDownloadsCheck'),
 ('movies','download_client_sorting',1,1,'DownloadClientSortingCheck'),
 ('movies','package_message',1,1,'PackageGlobalMessageCheck'),
 ('movies','update',1,1,'UpdateCheck'),
 ('movies','proxy',1,1,'ProxyCheck'),
 ('movies','system_time',1,1,'SystemTimeCheck'),
 ('movies','oidc',1,1,'OidcConfigurationCheck'),
 ('movies','sqlite_version',1,0,'SqliteVersionCheck'),
 ('movies','release_branch',1,1,'ReleaseBranchCheck'),
 ('tv','api_key',1,1,'ApiKeyValidationCheck'),
 ('tv','download_client_automatic_removal',1,1,'DownloadClientRemovesCompletedDownloadsCheck'),
 ('tv','download_client_sorting',1,1,'DownloadClientSortingCheck'),
 ('tv','package_message',1,1,'PackageGlobalMessageCheck'),
 ('tv','update',1,1,'UpdateCheck'),
 ('tv','proxy',1,1,'ProxyCheck'),
 ('tv','system_time',1,1,'SystemTimeCheck'),
 ('tv','oidc',1,1,'OidcConfigurationCheck'),
 ('tv','password_reset_token',1,1,'PasswordResetTokenCheck');

-- Invalidate changed inputs in the writer's transaction, including extensions of an expired pause.
CREATE TRIGGER notification_outage_extend AFTER UPDATE OF disabled_until ON notification_outages
WHEN NEW.disabled_until<>OLD.disabled_until BEGIN
 UPDATE health_lifecycle SET schedule_error='health_invariant' WHERE id=1 AND EXISTS(
   SELECT 1 FROM health_checks WHERE scope=NEW.media_type AND check_key='notification_status' AND generation=9007199254740991);
 UPDATE health_checks SET generation=generation+1, pending_reasons=pending_reasons|8, due_at=0
 WHERE scope=NEW.media_type AND check_key='notification_status' AND generation<9007199254740991;
END;
CREATE TRIGGER import_list_outage_extend AFTER UPDATE OF disabled_until ON import_list_outages
WHEN NEW.disabled_until<>OLD.disabled_until BEGIN
 UPDATE health_lifecycle SET schedule_error='health_invariant' WHERE id=1 AND EXISTS(
   SELECT 1 FROM health_checks WHERE scope=NEW.media_type AND check_key='import_list_status' AND generation=9007199254740991);
 UPDATE health_checks SET generation=generation+1, pending_reasons=pending_reasons|8, due_at=0
 WHERE scope=NEW.media_type AND check_key='import_list_status' AND generation<9007199254740991;
END;
CREATE TRIGGER import_list_health_eligibility AFTER UPDATE OF enable_automatic_add ON import_lists
WHEN NEW.media_type='tv' AND NEW.revision=OLD.revision AND NEW.enable_automatic_add<>OLD.enable_automatic_add BEGIN
 UPDATE health_lifecycle SET schedule_error='health_invariant' WHERE id=1 AND EXISTS(
   SELECT 1 FROM health_checks WHERE scope='tv' AND check_key='import_list_status' AND generation=9007199254740991);
 UPDATE health_checks SET generation=generation+1, pending_reasons=pending_reasons|8, due_at=0
 WHERE scope='tv' AND check_key='import_list_status' AND generation<9007199254740991;
END;
CREATE TRIGGER credential_health_rotate AFTER UPDATE OF revision ON application_credentials
WHEN NEW.revision<>OLD.revision BEGIN
 UPDATE health_lifecycle SET schedule_error='health_invariant' WHERE id=1 AND EXISTS(
   SELECT 1 FROM health_checks WHERE check_key='api_key' AND (NEW.application='native' OR scope=CASE NEW.application WHEN 'sonarr' THEN 'tv' ELSE 'movies' END) AND generation=9007199254740991);
 UPDATE health_checks SET generation=generation+1, pending_reasons=pending_reasons|8, due_at=0
 WHERE check_key='api_key' AND (NEW.application='native' OR scope=CASE NEW.application WHEN 'sonarr' THEN 'tv' ELSE 'movies' END) AND generation<9007199254740991;
END;
CREATE TRIGGER reset_health_consumed AFTER DELETE ON administrator_reset BEGIN
 UPDATE health_lifecycle SET schedule_error='health_invariant' WHERE id=1 AND EXISTS(
   SELECT 1 FROM health_checks WHERE scope='tv' AND check_key='password_reset_token' AND generation=9007199254740991);
 UPDATE health_checks SET generation=generation+1, pending_reasons=pending_reasons|8, due_at=0
 WHERE scope='tv' AND check_key='password_reset_token' AND generation<9007199254740991;
END;

-- A late root or mount observation must never describe a different owner path.
CREATE TRIGGER series_health_added AFTER INSERT ON series BEGIN
 UPDATE health_checks SET generation=generation+1,pending_reasons=pending_reasons|8,
  due_at=CASE WHEN due_at IS NULL THEN unixepoch()+5 ELSE min(due_at,unixepoch()+5) END
 WHERE scope='tv' AND check_key IN ('root_folder','import_list_root','mount_read_only');
END;
CREATE TRIGGER series_health_moved AFTER UPDATE OF path ON series WHEN NEW.path IS NOT OLD.path BEGIN
 UPDATE health_checks SET generation=generation+1,pending_reasons=pending_reasons|8,
  due_at=CASE WHEN due_at IS NULL THEN unixepoch()+5 ELSE min(due_at,unixepoch()+5) END
 WHERE scope='tv' AND check_key IN ('root_folder','import_list_root','mount_read_only');
END;
CREATE TRIGGER series_health_deleted AFTER DELETE ON series BEGIN
 UPDATE health_checks SET generation=generation+1,pending_reasons=pending_reasons|8,
  due_at=CASE WHEN due_at IS NULL THEN unixepoch()+5 ELSE min(due_at,unixepoch()+5) END
 WHERE scope='tv' AND check_key IN ('root_folder','import_list_root','mount_read_only');
END;
CREATE TRIGGER movies_health_added AFTER INSERT ON movies BEGIN
 UPDATE health_checks SET generation=generation+1,pending_reasons=pending_reasons|8,
  due_at=CASE WHEN due_at IS NULL THEN unixepoch()+5 ELSE min(due_at,unixepoch()+5) END
 WHERE scope='movies' AND check_key IN ('root_folder','import_list_root','mount_read_only');
END;
CREATE TRIGGER movies_health_moved AFTER UPDATE OF path ON movies WHEN NEW.path IS NOT OLD.path BEGIN
 UPDATE health_checks SET generation=generation+1,pending_reasons=pending_reasons|8,
  due_at=CASE WHEN due_at IS NULL THEN unixepoch()+5 ELSE min(due_at,unixepoch()+5) END
 WHERE scope='movies' AND check_key IN ('root_folder','import_list_root','mount_read_only');
END;
CREATE TRIGGER movies_health_deleted AFTER DELETE ON movies BEGIN
 UPDATE health_checks SET generation=generation+1,pending_reasons=pending_reasons|8,
  due_at=CASE WHEN due_at IS NULL THEN unixepoch()+5 ELSE min(due_at,unixepoch()+5) END
 WHERE scope='movies' AND check_key IN ('root_folder','import_list_root','mount_read_only');
END;
