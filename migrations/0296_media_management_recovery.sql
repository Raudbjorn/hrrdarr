-- Existing in-flight passes have no recorded origin. Retain their scheduled behavior.
ALTER TABLE library_refresh_schedules ADD COLUMN manual_pass INTEGER NOT NULL DEFAULT 0 CHECK(manual_pass IN (0,1));

CREATE TABLE pending_refresh_rescans(
    id INTEGER PRIMARY KEY,
    series_id INTEGER UNIQUE REFERENCES series(id) ON DELETE CASCADE,
    movie_id INTEGER UNIQUE REFERENCES movies(id) ON DELETE CASCADE,
    retry_at INTEGER NOT NULL,
    CHECK((series_id IS NULL)!=(movie_id IS NULL))
) STRICT;
CREATE INDEX pending_refresh_due ON pending_refresh_rescans(retry_at);

-- Capture the old path in the transaction that completes removal. History can be pruned independently.
CREATE TABLE pending_folder_cleanup(
    id INTEGER PRIMARY KEY,
    media_type TEXT NOT NULL CHECK(media_type IN ('tv','movies')),
    owner_id INTEGER NOT NULL,
    path TEXT NOT NULL,
    retry_at INTEGER NOT NULL DEFAULT 0,
    UNIQUE(media_type,owner_id,path)
) STRICT;
CREATE INDEX pending_cleanup_due ON pending_folder_cleanup(retry_at);
CREATE TRIGGER queue_cleanup_after_rename AFTER UPDATE OF state ON rename_items
WHEN NEW.kind='file' AND OLD.state='planned' AND NEW.state='committed'
BEGIN
    INSERT INTO pending_folder_cleanup(media_type,owner_id,path)
    SELECT media_type,coalesce(NEW.series_id,NEW.movie_id),NEW.old_path FROM import_policies
    WHERE media_type=CASE WHEN NEW.series_id IS NULL THEN 'movies' ELSE 'tv' END
      AND json_extract(media_management_json,'$.delete_empty_folders')=1
    ON CONFLICT(media_type,owner_id,path) DO UPDATE SET retry_at=0;
END;
CREATE TRIGGER queue_cleanup_after_delete AFTER UPDATE OF phase ON file_deletions
WHEN NEW.phase='complete' AND OLD.phase!='complete' AND NEW.error_code IS NULL
BEGIN
    INSERT INTO pending_folder_cleanup(media_type,owner_id,path)
    SELECT media_type,NEW.owner_id,NEW.path FROM import_policies
    WHERE media_type=NEW.media_type AND json_extract(media_management_json,'$.delete_empty_folders')=1
    ON CONFLICT(media_type,owner_id,path) DO UPDATE SET retry_at=0;
END;

-- Match library::STORED_PATH, including legacy repeated separators.
CREATE INDEX series_normalized_path ON series(CASE WHEN instr(path,'//')=0 THEN rtrim(path,'/')
    ELSE rtrim(replace(replace(replace(path,'/','/'||char(1)),char(1)||'/',''),char(1),''),'/') END);
CREATE INDEX movies_normalized_path ON movies(CASE WHEN instr(path,'//')=0 THEN rtrim(path,'/')
    ELSE rtrim(replace(replace(replace(path,'/','/'||char(1)),char(1)||'/',''),char(1),''),'/') END);
