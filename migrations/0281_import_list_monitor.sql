-- The migration runner suspends foreign keys for this transaction. Rebuild in place
-- to retain the documented column order; restore triggers only after copying rows.
CREATE TEMP TABLE saved_import_lists AS SELECT * FROM import_lists;
DROP TABLE import_lists;
CREATE TABLE import_lists (
 id TEXT PRIMARY KEY NOT NULL CHECK(length(id)=36 AND substr(id,9,1)='-' AND substr(id,14,1)='-' AND substr(id,19,1)='-' AND substr(id,24,1)='-' AND length(replace(id,'-',''))=32 AND replace(id,'-','') NOT GLOB '*[^0-9a-f]*'),
 media_type TEXT NOT NULL CHECK(media_type IN ('tv','movies')),
 name TEXT NOT NULL CHECK(typeof(name)='text' AND length(CAST(name AS BLOB)) BETWEEN 1 AND 128 AND name=trim(name)),
 implementation TEXT NOT NULL CHECK(typeof(implementation)='text' AND length(implementation) BETWEEN 1 AND 32 AND implementation NOT GLOB '*[^a-z0-9_]*'),
 enabled INTEGER NOT NULL DEFAULT 1 CHECK(typeof(enabled)='integer' AND enabled IN (0,1)),
 -- Off: the list is fetched and its membership recorded, but nothing is added to the library.
 enable_automatic_add INTEGER NOT NULL DEFAULT 1 CHECK(typeof(enable_automatic_add)='integer' AND enable_automatic_add IN (0,1)),
 search_on_add INTEGER NOT NULL DEFAULT 0 CHECK(typeof(search_on_add)='integer' AND search_on_add IN (0,1)),
 -- TV: initial episode monitoring. Movies: monitor the movie, its collection too, or neither.
 monitor TEXT NOT NULL DEFAULT 'all' CHECK(monitor IN ('all','none') OR (media_type='tv' AND monitor IN ('first_season','last_season','future','recent','missing','existing','pilot','monitor_specials','unmonitor_specials')) OR (media_type='movies' AND monitor='movie_and_collection')),
 -- Defaults applied to items this list adds. NULL profile or root disables adding until configured.
 quality_profile_id INTEGER CHECK(quality_profile_id IS NULL OR typeof(quality_profile_id)='integer'),
 root_folder_id INTEGER CHECK(root_folder_id IS NULL OR typeof(root_folder_id)='integer'),
 minimum_availability TEXT CHECK((media_type='movies' AND coalesce(minimum_availability,'') IN ('tba','announced','in_cinemas','released')) OR (media_type='tv' AND minimum_availability IS NULL)),
 series_type TEXT CHECK((media_type='tv' AND coalesce(series_type,'') IN ('standard','daily','anime')) OR (media_type='movies' AND series_type IS NULL)),
 season_folder INTEGER CHECK((media_type='tv' AND coalesce(season_folder,-1) IN (0,1)) OR (media_type='movies' AND season_folder IS NULL)),
 interval_minutes INTEGER NOT NULL DEFAULT 1440 CHECK(typeof(interval_minutes)='integer' AND interval_minutes BETWEEN 5 AND 43200),
 revision INTEGER NOT NULL DEFAULT 1 CHECK(typeof(revision)='integer' AND revision BETWEEN 1 AND 9007199254740991),
 settings_json TEXT NOT NULL CHECK(typeof(settings_json)='text' AND length(CAST(settings_json AS BLOB))<=16384 AND json_valid(settings_json) AND json_type(settings_json)='object'),
 secret_names TEXT NOT NULL DEFAULT '[]' CHECK(typeof(secret_names)='text' AND length(secret_names)<=2048 AND json_valid(secret_names) AND json_type(secret_names)='array'),
 credentials BLOB CHECK(credentials IS NULL OR (typeof(credentials)='blob' AND length(credentials) BETWEEN 29 AND 16384)),
 -- Last completed sync attempt and last success (a failed fetch keeps the previous snapshot).
 last_sync_at INTEGER CHECK(last_sync_at IS NULL OR typeof(last_sync_at)='integer'),
 last_success_at INTEGER CHECK(last_success_at IS NULL OR typeof(last_success_at)='integer'),
 last_error TEXT CHECK(last_error IS NULL OR (length(last_error) BETWEEN 1 AND 64 AND last_error NOT GLOB '*[^a-z0-9_]*')),
 created_at INTEGER NOT NULL CHECK(typeof(created_at)='integer' AND created_at BETWEEN 0 AND 9007199254740991),
 updated_at INTEGER NOT NULL CHECK(typeof(updated_at)='integer' AND updated_at BETWEEN 0 AND 9007199254740991), scheduled_sync_at INTEGER
    CHECK(scheduled_sync_at IS NULL OR typeof(scheduled_sync_at)='integer'),
 -- TV only: monitoring for new seasons discovered after the initial add.
 monitor_new_items TEXT CHECK(monitor_new_items IS NULL OR (media_type='tv' AND monitor_new_items IN ('all','none'))),
 UNIQUE(id,media_type)
);
INSERT INTO import_lists SELECT *, CASE WHEN media_type='tv' THEN 'all' END FROM saved_import_lists;
DROP TABLE saved_import_lists;

CREATE UNIQUE INDEX import_lists_name ON import_lists(media_type,lower(name));
CREATE TRIGGER clear_import_list_outages AFTER UPDATE OF revision ON import_lists
WHEN NEW.revision<>OLD.revision BEGIN
 DELETE FROM import_list_outages WHERE list_id=NEW.id;
END;
CREATE TRIGGER import_list_health_eligibility AFTER UPDATE OF enable_automatic_add ON import_lists
WHEN NEW.media_type='tv' AND NEW.revision=OLD.revision AND NEW.enable_automatic_add<>OLD.enable_automatic_add BEGIN
 UPDATE health_lifecycle SET schedule_error='health_invariant' WHERE id=1 AND EXISTS(
   SELECT 1 FROM health_checks WHERE scope='tv' AND check_key='import_list_status' AND generation=9007199254740991);
 UPDATE health_checks SET generation=generation+1, pending_reasons=pending_reasons|8, due_at=0
 WHERE scope='tv' AND check_key='import_list_status' AND generation<9007199254740991;
END;
CREATE TRIGGER import_lists_capacity BEFORE INSERT ON import_lists
WHEN (SELECT count(*) FROM import_lists)>=64 BEGIN SELECT RAISE(ABORT,'import list capacity reached'); END;
CREATE TRIGGER import_lists_identity BEFORE UPDATE ON import_lists
WHEN NEW.id IS NOT OLD.id OR NEW.media_type IS NOT OLD.media_type OR NEW.implementation IS NOT OLD.implementation OR NEW.created_at IS NOT OLD.created_at
BEGIN SELECT RAISE(ABORT,'import list identity is immutable'); END;
CREATE TRIGGER import_lists_revision BEFORE UPDATE ON import_lists
WHEN NEW.revision!=OLD.revision+1 AND NEW.revision!=OLD.revision
BEGIN SELECT RAISE(ABORT,'import list revisions advance by one'); END;
CREATE TRIGGER list_cleanup_change AFTER UPDATE OF revision,enabled,implementation,settings_json,credentials,root_folder_id,quality_profile_id,enable_automatic_add ON import_lists
BEGIN
    DELETE FROM list_cleanup_policies WHERE media_type=OLD.media_type;
    UPDATE list_cleanup_domains SET epoch=epoch+1,reason='participants_changed' WHERE media_type=OLD.media_type;
END;
CREATE TRIGGER list_cleanup_delete BEFORE DELETE ON import_lists
BEGIN
    DELETE FROM list_cleanup_policies WHERE media_type=OLD.media_type;
    UPDATE list_cleanup_domains SET epoch=epoch+1,reason='participants_changed' WHERE media_type=OLD.media_type;
END;
CREATE TRIGGER list_cleanup_insert AFTER INSERT ON import_lists
BEGIN
    UPDATE list_cleanup_domains SET epoch=epoch+1,reason='participants_changed' WHERE media_type=NEW.media_type;
END;
