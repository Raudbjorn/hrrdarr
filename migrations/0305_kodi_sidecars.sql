-- Provider-only sparse facts for the Kodi writer.
ALTER TABLE movie_metadata ADD COLUMN kodi_json TEXT
    CHECK(kodi_json IS NULL OR (length(CAST(kodi_json AS BLOB))<=65536 AND json_valid(kodi_json) AND json_type(kodi_json)='object'));
ALTER TABLE episodes ADD COLUMN credits_json TEXT
    CHECK(credits_json IS NULL OR (length(CAST(credits_json AS BLOB))<=65536 AND json_valid(credits_json) AND json_type(credits_json)='object'));
ALTER TABLE seasons ADD COLUMN banner_url TEXT CHECK(banner_url IS NULL OR length(banner_url) BETWEEN 1 AND 2048);

-- Imported sidecars remain externally owned. A match never authorizes deletion or replacement.
CREATE TABLE metadata_imports (
    path TEXT PRIMARY KEY NOT NULL CHECK(length(CAST(path AS BLOB)) BETWEEN 2 AND 4096 AND substr(path,1,1)='/'),
    series_id INTEGER REFERENCES series(id) ON DELETE CASCADE,
    movie_id INTEGER REFERENCES movies(id) ON DELETE CASCADE,
    implementation TEXT NOT NULL CHECK(implementation IN ('kodi','wdtv','roksbox','mediabrowser')),
    sha256 TEXT NOT NULL CHECK(length(sha256)=64 AND sha256 NOT GLOB '*[^0-9a-f]*'),
    CHECK((series_id IS NULL) <> (movie_id IS NULL))
) STRICT;
CREATE INDEX metadata_imports_series ON metadata_imports(series_id);
CREATE INDEX metadata_imports_movie ON metadata_imports(movie_id);
ALTER TABLE metadata_write_jobs ADD COLUMN import_existing INTEGER NOT NULL DEFAULT 0 CHECK(import_existing IN (0,1));

CREATE TRIGGER metadata_rescan AFTER UPDATE OF status ON rescan_commands
WHEN NEW.status='succeeded' AND OLD.status='running' AND EXISTS(
    SELECT 1 FROM metadata_consumers WHERE media_type=NEW.media_type AND enabled=1)
BEGIN
    DELETE FROM metadata_imports WHERE series_id=NEW.series_id OR movie_id=NEW.movie_id;
    INSERT INTO metadata_write_jobs(media_type,owner_id,reason,updated_at,import_existing)
      VALUES(NEW.media_type,coalesce(NEW.series_id,NEW.movie_id),'refresh',NEW.completed_at,1)
      ON CONFLICT(media_type,owner_id) DO UPDATE SET import_existing=1,state='pending',attempts=0,
        next_attempt_at=0,last_error=NULL,last_path=NULL,resume_consumer=0,resume_target=0,resume_episode=NULL,
        generation=min(metadata_write_jobs.generation+1,9007199254740991),updated_at=excluded.updated_at;
END;
