-- Checks of the installation itself were registered once for each library, so one problem was listed
-- twice and the System scope was empty (#466). Register each once, under System.
--
-- A request to run a check advances its generation without changing its inputs. A row here records
-- the generation up to which the last observation still describes them.
CREATE TABLE health_valid_generations (
 scope TEXT NOT NULL,
 check_key TEXT NOT NULL,
 generation INTEGER NOT NULL CHECK(typeof(generation)='integer' AND generation BETWEEN 0 AND 9007199254740991),
 PRIMARY KEY(scope,check_key),
 FOREIGN KEY(scope,check_key) REFERENCES health_checks(scope,check_key) ON DELETE CASCADE
) WITHOUT ROWID;
-- Cancelling is not a failed evaluation.
UPDATE health_checks SET last_error=NULL WHERE last_error='cancelled';

-- Keep the worst stored result: it has already been announced, so carrying it over announces nothing.
INSERT INTO health_checks(scope,check_key,startup,scheduled,generation,due_at,pending_reasons,observed_generation,observed_epoch,checked_at,last_error,severity,reason,message,wiki_url,compatibility_type)
 SELECT 'system',check_key,startup,scheduled,generation,due_at,pending_reasons,observed_generation,observed_epoch,checked_at,last_error,severity,reason,message,wiki_url,compatibility_type
 FROM (SELECT *,row_number() OVER (PARTITION BY check_key ORDER BY coalesce(severity,-1) DESC,coalesce(checked_at,-1) DESC,scope DESC) AS choice FROM health_checks
  WHERE scope IN ('tv','movies') AND check_key IN ('allowed_hosts','api_key','app_data_location','oidc','package_message','password_reset_token','proxy','release_branch','sqlite_version','system_time','update'))
 WHERE choice=1;

-- Move command membership with them. The guards admit only a live worker's changes.
DROP TRIGGER health_members_update;
DROP TRIGGER health_members_delete;
UPDATE OR IGNORE health_command_checks SET scope='system',
  admitted_generation=min(admitted_generation,(SELECT generation FROM health_checks h WHERE h.scope='system' AND h.check_key=health_command_checks.check_key)),
  captured_generation=min(captured_generation,(SELECT generation FROM health_checks h WHERE h.scope='system' AND h.check_key=health_command_checks.check_key))
 WHERE scope IN ('tv','movies') AND check_key IN ('allowed_hosts','api_key','app_data_location','oidc','package_message','password_reset_token','proxy','release_branch','sqlite_version','system_time','update');
DELETE FROM health_command_checks WHERE scope IN ('tv','movies') AND check_key IN ('allowed_hosts','api_key','app_data_location','oidc','package_message','password_reset_token','proxy','release_branch','sqlite_version','system_time','update');
DELETE FROM health_checks WHERE scope IN ('tv','movies') AND check_key IN ('allowed_hosts','api_key','app_data_location','oidc','package_message','password_reset_token','proxy','release_branch','sqlite_version','system_time','update');
CREATE TRIGGER health_members_update BEFORE UPDATE ON health_command_checks BEGIN
 SELECT CASE WHEN NEW.command_id IS NOT OLD.command_id OR NEW.scope IS NOT OLD.scope OR NEW.check_key IS NOT OLD.check_key THEN RAISE(ABORT,'health membership identity is immutable') END;
 SELECT CASE WHEN NEW.admitted_generation IS NOT OLD.admitted_generation AND NOT EXISTS(SELECT 1 FROM health_commands WHERE id=OLD.command_id AND status='queued' AND attempts=0) THEN RAISE(ABORT,'health admission ownership is frozen') END;
 SELECT CASE WHEN NEW.admitted_generation<OLD.admitted_generation OR NOT EXISTS(SELECT 1 FROM health_checks WHERE scope=NEW.scope AND check_key=NEW.check_key AND generation>=NEW.admitted_generation AND (NEW.captured_generation IS NULL OR generation>=NEW.captured_generation)) THEN RAISE(ABORT,'invalid health member generation') END;
 SELECT CASE WHEN (NEW.captured_generation IS NOT OLD.captured_generation OR NEW.captured_reasons IS NOT OLD.captured_reasons OR NEW.captured_due_at IS NOT OLD.captured_due_at) AND NOT EXISTS(SELECT 1 FROM health_commands WHERE id=OLD.command_id AND status='running') THEN RAISE(ABORT,'health attempt capture requires running command') END;
END;
CREATE TRIGGER health_members_delete BEFORE DELETE ON health_command_checks WHEN EXISTS(SELECT 1 FROM health_commands WHERE id=OLD.command_id AND status IN ('queued','running','retry_wait')) BEGIN SELECT RAISE(ABORT,'active health membership cannot be deleted'); END;

DROP TRIGGER credential_health_rotate;
CREATE TRIGGER credential_health_rotate AFTER UPDATE OF revision ON application_credentials
WHEN NEW.revision<>OLD.revision BEGIN
 UPDATE health_lifecycle SET schedule_error='health_invariant' WHERE id=1 AND EXISTS(
   SELECT 1 FROM health_checks WHERE scope='system' AND check_key='api_key' AND generation=9007199254740991);
 UPDATE health_checks SET generation=generation+1, pending_reasons=pending_reasons|8, due_at=0
 WHERE scope='system' AND check_key='api_key' AND generation<9007199254740991;
END;
DROP TRIGGER reset_health_consumed;
CREATE TRIGGER reset_health_consumed AFTER DELETE ON administrator_reset BEGIN
 UPDATE health_lifecycle SET schedule_error='health_invariant' WHERE id=1 AND EXISTS(
   SELECT 1 FROM health_checks WHERE scope='system' AND check_key='password_reset_token' AND generation=9007199254740991);
 UPDATE health_checks SET generation=generation+1, pending_reasons=pending_reasons|8, due_at=0
 WHERE scope='system' AND check_key='password_reset_token' AND generation<9007199254740991;
END;
