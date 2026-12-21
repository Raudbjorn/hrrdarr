-- Movie cleanup may now remove an owner together with its files, and each policy records the
-- separate confirmations its preview required: whole-library scope, conflicting policies and a
-- complete wipe. A file-deleting effect is admitted by the sync and executed later by the
-- worker, so its effect row is the journal that survives a restart.

-- Previews were digested under the previous rules.
DELETE FROM list_cleanup_previews;

-- A whole-library grant was confirmed only in the browser, never by the server. Drop it rather
-- than carry it over as confirmed; the operator grants it again with an explicit confirmation.
UPDATE list_cleanup_domains SET epoch=epoch+1,reason='consent_changed'
  WHERE media_type='movies' AND EXISTS(SELECT 1 FROM list_cleanup_policies WHERE scope='whole_library');

-- SQLite cannot alter a CHECK. Other tables' triggers name this table, so rebuild it without
-- letting RENAME revalidate them against the moment the old table is gone.
PRAGMA legacy_alter_table=ON;
CREATE TABLE list_cleanup_policies_next (
    list_id TEXT PRIMARY KEY,
    media_type TEXT NOT NULL,
    revision INTEGER NOT NULL,
    grant_id TEXT NOT NULL UNIQUE CHECK(length(grant_id)=36),
    mode TEXT NOT NULL CHECK(mode IN ('log','unmonitor') OR (media_type='tv' AND mode='tag')
        OR (media_type='movies' AND mode IN ('remove_keep_files','remove_delete_files'))),
    scope TEXT NOT NULL CHECK(scope='attributed' OR (media_type='movies' AND scope='whole_library')),
    tag_id INTEGER,
    confirmations TEXT NOT NULL DEFAULT '[]'
        CHECK(json_valid(confirmations) AND json_type(confirmations)='array'),
    CHECK((mode='tag')=(tag_id IS NOT NULL)),
    CHECK(scope='attributed' OR instr(confirmations,'"whole_library"')>0),
    FOREIGN KEY(list_id,media_type) REFERENCES import_lists(id,media_type) ON DELETE CASCADE,
    FOREIGN KEY(tag_id,media_type) REFERENCES tags(id,media_type) ON DELETE CASCADE
) STRICT;
INSERT INTO list_cleanup_policies_next(list_id,media_type,revision,grant_id,mode,scope,tag_id)
  SELECT list_id,media_type,revision,grant_id,mode,scope,tag_id FROM list_cleanup_policies
  WHERE scope='attributed';
DROP TABLE list_cleanup_policies;
ALTER TABLE list_cleanup_policies_next RENAME TO list_cleanup_policies;
PRAGMA legacy_alter_table=OFF;
CREATE TRIGGER list_cleanup_granted AFTER INSERT ON list_cleanup_policies
BEGIN
    UPDATE list_cleanup_domains SET epoch=epoch+1,reason='consent_changed' WHERE media_type=NEW.media_type;
END;
CREATE TRIGGER list_cleanup_revoked AFTER DELETE ON list_cleanup_policies
BEGIN
    UPDATE list_cleanup_domains SET epoch=epoch+1,reason='consent_changed' WHERE media_type=OLD.media_type;
END;

-- An admitted effect records what its claim must find unchanged: the grant, the domain epoch,
-- the owner's candidate digest and how its files leave. `result` moves admitted -> running ->
-- applied, or to cancelled (before the claim) or blocked (after it), with a stable reason.
ALTER TABLE list_cleanup_effects ADD COLUMN grant_id TEXT;
ALTER TABLE list_cleanup_effects ADD COLUMN epoch INTEGER;
ALTER TABLE list_cleanup_effects ADD COLUMN digest TEXT;
ALTER TABLE list_cleanup_effects ADD COLUMN file_mode TEXT CHECK(file_mode IS NULL OR file_mode IN ('recycle','permanent'));
ALTER TABLE list_cleanup_effects ADD COLUMN reason TEXT;
-- The owner's files as [id,path] pairs when the claim committed. A resumed removal deletes only
-- these, so a file imported after the claim is never removed.
ALTER TABLE list_cleanup_effects ADD COLUMN claimed_files TEXT
  CHECK(claimed_files IS NULL OR (json_valid(claimed_files) AND json_type(claimed_files)='array'));
ALTER TABLE list_cleanup_effects ADD COLUMN updated_at INTEGER;
-- A claimed removal whose owner is briefly held by a command (a refresh, rescan, search or
-- rename admitted meanwhile) waits and retries rather than stopping with its files half gone.
ALTER TABLE list_cleanup_effects ADD COLUMN retry_at INTEGER;
ALTER TABLE list_cleanup_effects ADD COLUMN deferrals INTEGER NOT NULL DEFAULT 0 CHECK(deferrals>=0);
CREATE INDEX list_cleanup_effects_pending ON list_cleanup_effects(media_type,generation,owner_id)
  WHERE result IN ('admitted','running');

-- A replacement import can rewrite an owner's file record in place, keeping its id and path, so
-- the claimed pairs would still match the new file. Any rewrite of a path marks the owner's
-- pending removal; the worker then cancels or stops it instead of deleting.
CREATE TRIGGER list_cleanup_file_replaced AFTER UPDATE OF path ON movie_files
BEGIN
    UPDATE list_cleanup_effects SET reason='owner_changed'
      WHERE media_type='movies' AND owner_id=NEW.movie_id AND result IN ('admitted','running') AND reason IS NULL;
END;
