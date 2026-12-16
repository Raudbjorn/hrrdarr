-- No import, V3 or list save path creates consent. List/run deletions must
-- never erase evidence that a title was present in a previous generation.
CREATE TABLE list_cleanup_domains (
    media_type TEXT PRIMARY KEY CHECK(media_type IN ('tv','movies')),
    epoch INTEGER NOT NULL DEFAULT 1,
    generation INTEGER NOT NULL DEFAULT 0,
    reason TEXT NOT NULL DEFAULT 'awaiting_sync'
) STRICT;
INSERT INTO list_cleanup_domains(media_type) VALUES('tv'),('movies');
CREATE TABLE list_cleanup_policies (
    list_id TEXT PRIMARY KEY,
    media_type TEXT NOT NULL,
    revision INTEGER NOT NULL,
    grant_id TEXT NOT NULL UNIQUE CHECK(length(grant_id)=36),
    mode TEXT NOT NULL CHECK(mode IN ('log','unmonitor') OR (media_type='tv' AND mode='tag') OR (media_type='movies' AND mode='remove_keep_files')),
    scope TEXT NOT NULL CHECK(scope='attributed' OR (media_type='movies' AND scope='whole_library')),
    tag_id INTEGER,
    CHECK((mode='tag')=(tag_id IS NOT NULL)),
    FOREIGN KEY(list_id,media_type) REFERENCES import_lists(id,media_type) ON DELETE CASCADE,
    FOREIGN KEY(tag_id,media_type) REFERENCES tags(id,media_type) ON DELETE CASCADE
) STRICT;
CREATE TABLE list_cleanup_previews (
    list_id TEXT PRIMARY KEY REFERENCES import_lists(id) ON DELETE CASCADE,
    token TEXT NOT NULL UNIQUE CHECK(length(token)=36),
    digest TEXT NOT NULL CHECK(length(digest)=64),
    expires_at INTEGER NOT NULL
) STRICT;
-- One observation per fresh run. A failed or interrupted run advances
-- the epoch, invalidating every unfinished participant and absence streak.
CREATE TABLE list_cleanup_runs (
    run_id TEXT PRIMARY KEY,
    media_type TEXT NOT NULL REFERENCES list_cleanup_domains(media_type),
    list_id TEXT NOT NULL,
    revision INTEGER NOT NULL,
    grant_id TEXT,
    grant_json TEXT CHECK(grant_json IS NULL OR json_valid(grant_json)),
    epoch INTEGER NOT NULL,
    generation INTEGER,
    fetched_at INTEGER,
    members TEXT CHECK(members IS NULL OR (json_valid(members) AND json_type(members)='array')),
    ready INTEGER NOT NULL DEFAULT 0 CHECK(ready IN (0,1))
) STRICT;
CREATE INDEX list_cleanup_runs_domain ON list_cleanup_runs(media_type,epoch,generation,list_id);
CREATE TABLE list_cleanup_candidates (
    media_type TEXT NOT NULL REFERENCES list_cleanup_domains(media_type),
    owner_id INTEGER NOT NULL,
    digest TEXT NOT NULL,
    applied INTEGER NOT NULL DEFAULT 0 CHECK(applied IN (0,1)),
    epoch INTEGER NOT NULL,
    generation INTEGER NOT NULL,
    PRIMARY KEY(media_type,owner_id)
) STRICT;
CREATE TABLE list_cleanup_effects (
    media_type TEXT NOT NULL REFERENCES list_cleanup_domains(media_type),
    generation INTEGER NOT NULL,
    owner_id INTEGER NOT NULL,
    external_id INTEGER NOT NULL,
    list_id TEXT NOT NULL,
    mode TEXT NOT NULL,
    result TEXT NOT NULL,
    provenance_json TEXT CHECK(provenance_json IS NULL OR json_valid(provenance_json)),
    PRIMARY KEY(media_type,generation,owner_id)
) STRICT;
CREATE TRIGGER list_cleanup_start AFTER INSERT ON import_list_runs
BEGIN
    INSERT INTO list_cleanup_runs(run_id,media_type,list_id,revision,grant_id,grant_json,epoch)
      SELECT NEW.id,l.media_type,l.id,l.revision,p.grant_id,
        CASE WHEN p.grant_id IS NOT NULL THEN json_object('mode',p.mode,'scope',p.scope,'tag_id',p.tag_id) END,d.epoch FROM import_lists l
        JOIN list_cleanup_domains d ON d.media_type=l.media_type LEFT JOIN list_cleanup_policies p ON p.list_id=l.id
        WHERE l.id=NEW.list_id AND l.enabled=1;
END;
CREATE TRIGGER list_cleanup_failed AFTER UPDATE ON import_list_runs
WHEN NEW.status='failed' OR NEW.attempts>OLD.attempts OR NEW.interruptions>OLD.interruptions
BEGIN
    UPDATE list_cleanup_domains SET epoch=epoch+1,reason='incomplete_run' WHERE media_type=NEW.media_type;
END;
CREATE TRIGGER list_cleanup_epoch AFTER UPDATE OF epoch ON list_cleanup_domains
BEGIN
    DELETE FROM list_cleanup_runs WHERE media_type=NEW.media_type AND generation IS NULL;
    DELETE FROM list_cleanup_candidates WHERE media_type=NEW.media_type;
    DELETE FROM list_cleanup_previews WHERE list_id IN (SELECT id FROM import_lists WHERE media_type=NEW.media_type);
END;
CREATE TRIGGER list_cleanup_insert AFTER INSERT ON import_lists
BEGIN
    UPDATE list_cleanup_domains SET epoch=epoch+1,reason='participants_changed' WHERE media_type=NEW.media_type;
END;
CREATE TRIGGER list_cleanup_delete BEFORE DELETE ON import_lists
BEGIN
    DELETE FROM list_cleanup_policies WHERE media_type=OLD.media_type;
    UPDATE list_cleanup_domains SET epoch=epoch+1,reason='participants_changed' WHERE media_type=OLD.media_type;
END;
CREATE TRIGGER list_cleanup_change AFTER UPDATE OF revision,enabled,implementation,settings_json,credentials,root_folder_id,quality_profile_id,enable_automatic_add ON import_lists
BEGIN
    DELETE FROM list_cleanup_policies WHERE media_type=OLD.media_type;
    UPDATE list_cleanup_domains SET epoch=epoch+1,reason='participants_changed' WHERE media_type=OLD.media_type;
END;
CREATE TRIGGER list_cleanup_granted AFTER INSERT ON list_cleanup_policies
BEGIN
    UPDATE list_cleanup_domains SET epoch=epoch+1,reason='consent_changed' WHERE media_type=NEW.media_type;
END;
CREATE TRIGGER list_cleanup_revoked AFTER DELETE ON list_cleanup_policies
BEGIN
    UPDATE list_cleanup_domains SET epoch=epoch+1,reason='consent_changed' WHERE media_type=OLD.media_type;
END;
CREATE TRIGGER list_cleanup_tv_incarnation AFTER DELETE ON series
BEGIN DELETE FROM list_cleanup_candidates WHERE media_type='tv' AND owner_id=OLD.id; END;
CREATE TRIGGER list_cleanup_movie_incarnation AFTER DELETE ON movies
BEGIN DELETE FROM list_cleanup_candidates WHERE media_type='movies' AND owner_id=OLD.id; END;
CREATE TRIGGER list_cleanup_import_list_oauth_connections_insert AFTER INSERT ON import_list_oauth_connections
BEGIN
    DELETE FROM list_cleanup_policies WHERE media_type=(SELECT media_type FROM import_lists WHERE id=NEW.list_id);
    UPDATE list_cleanup_domains SET epoch=epoch+1,reason='participants_changed' WHERE media_type=(SELECT media_type FROM import_lists WHERE id=NEW.list_id);
END;
CREATE TRIGGER list_cleanup_import_list_oauth_connections_delete AFTER DELETE ON import_list_oauth_connections
BEGIN
    DELETE FROM list_cleanup_policies WHERE media_type=(SELECT media_type FROM import_lists WHERE id=OLD.list_id);
    UPDATE list_cleanup_domains SET epoch=epoch+1,reason='participants_changed' WHERE media_type=(SELECT media_type FROM import_lists WHERE id=OLD.list_id);
END;
CREATE TRIGGER list_cleanup_import_list_oauth_connections_update AFTER UPDATE ON import_list_oauth_connections
BEGIN
    DELETE FROM list_cleanup_policies WHERE media_type=(SELECT media_type FROM import_lists WHERE id=NEW.list_id);
    UPDATE list_cleanup_domains SET epoch=epoch+1,reason='participants_changed' WHERE media_type=(SELECT media_type FROM import_lists WHERE id=NEW.list_id);
END;
CREATE TRIGGER list_cleanup_import_list_tags_insert AFTER INSERT ON import_list_tags
BEGIN
    DELETE FROM list_cleanup_policies WHERE media_type=(SELECT media_type FROM import_lists WHERE id=NEW.list_id);
    UPDATE list_cleanup_domains SET epoch=epoch+1,reason='participants_changed' WHERE media_type=(SELECT media_type FROM import_lists WHERE id=NEW.list_id);
END;
CREATE TRIGGER list_cleanup_import_list_tags_delete AFTER DELETE ON import_list_tags
BEGIN
    DELETE FROM list_cleanup_policies WHERE media_type=(SELECT media_type FROM import_lists WHERE id=OLD.list_id);
    UPDATE list_cleanup_domains SET epoch=epoch+1,reason='participants_changed' WHERE media_type=(SELECT media_type FROM import_lists WHERE id=OLD.list_id);
END;
CREATE TRIGGER list_cleanup_import_list_tags_update AFTER UPDATE ON import_list_tags
BEGIN
    DELETE FROM list_cleanup_policies WHERE media_type=(SELECT media_type FROM import_lists WHERE id=NEW.list_id);
    UPDATE list_cleanup_domains SET epoch=epoch+1,reason='participants_changed' WHERE media_type=(SELECT media_type FROM import_lists WHERE id=NEW.list_id);
END;
CREATE TRIGGER list_cleanup_reset AFTER UPDATE OF username,password_hash ON administrator
BEGIN
    DELETE FROM list_cleanup_policies;
    DELETE FROM list_cleanup_previews;
END;
CREATE TRIGGER list_cleanup_signout BEFORE DELETE ON administrator
BEGIN
    DELETE FROM list_cleanup_policies;
    DELETE FROM list_cleanup_previews;
END;
CREATE TRIGGER list_cleanup_root AFTER UPDATE OF path ON root_folders
BEGIN
    DELETE FROM list_cleanup_policies WHERE media_type=OLD.media_type;
    UPDATE list_cleanup_domains SET epoch=epoch+1,reason='root_changed' WHERE media_type=OLD.media_type;
END;
CREATE TRIGGER list_cleanup_bin AFTER UPDATE OF path ON recycle_bin_settings
WHEN OLD.path IS NOT NEW.path
BEGIN
    DELETE FROM list_cleanup_policies WHERE media_type=OLD.media_type;
    UPDATE list_cleanup_domains SET epoch=epoch+1,reason='bin_changed' WHERE media_type=OLD.media_type;
END;
