-- Automatic metadata sidecars (#126). An enabled metadata consumer now writes its documents after an
-- import or a successful metadata refresh, not only on explicit export.
--
-- metadata_files records the sidecars hrrdarr wrote: a file is hrrdarr's only while its bytes hash to
-- `sha256` (written) or `pending_sha256` (recorded before a write that may not have finished). Any other
-- file at a sidecar path, including one of ours the user has edited, belongs to the user: it is never
-- replaced or removed, and the write that met it fails visibly instead.
CREATE TABLE metadata_files (
 path TEXT PRIMARY KEY NOT NULL CHECK(typeof(path)='text' AND length(CAST(path AS BLOB)) BETWEEN 2 AND 4096 AND substr(path,1,1)='/'),
 media_type TEXT NOT NULL CHECK(media_type IN ('tv','movies')),
 implementation TEXT NOT NULL CHECK(implementation IN ('plex','mediabrowser','kodi','wdtv','roksbox')),
 owner_id INTEGER NOT NULL CHECK(typeof(owner_id)='integer' AND owner_id BETWEEN 1 AND 9007199254740991),
 sha256 TEXT CHECK(sha256 IS NULL OR (length(sha256)=64 AND sha256 NOT GLOB '*[^0-9a-f]*')),
 pending_sha256 TEXT CHECK(pending_sha256 IS NULL OR (length(pending_sha256)=64 AND pending_sha256 NOT GLOB '*[^0-9a-f]*')),
 written_at INTEGER NOT NULL CHECK(typeof(written_at)='integer' AND written_at BETWEEN 0 AND 9007199254740991),
 CHECK(sha256 IS NOT NULL OR pending_sha256 IS NOT NULL)
);
CREATE INDEX metadata_files_owner ON metadata_files(media_type,owner_id);

-- One durable write job per series or movie. Imports and refreshes coalesce into it; it stays
-- `pending` until a pass writes every document, so an interrupted pass simply runs again (writes are
-- idempotent). A transient failure backs off; a failure no retry can fix by itself (a user-owned file
-- in the way, a file shape the format cannot express) is `failed` at once and waits for a retry or the
-- next import or refresh. `generation` changes with every enqueue, so a pass only settles the job it
-- started with: an import during the pass leaves the job pending for another one. A pass has a time
-- budget; one that runs out records where it stopped (`resume_consumer`, `resume_target`) and the
-- next pass continues there, carrying the first failure in `last_error` while the job stays pending.
CREATE TABLE metadata_write_jobs (
 media_type TEXT NOT NULL CHECK(media_type IN ('tv','movies')),
 owner_id INTEGER NOT NULL CHECK(typeof(owner_id)='integer' AND owner_id BETWEEN 1 AND 9007199254740991),
 reason TEXT NOT NULL CHECK(reason IN ('import','refresh','retry')),
 state TEXT NOT NULL DEFAULT 'pending' CHECK(state IN ('pending','failed')),
 attempts INTEGER NOT NULL DEFAULT 0 CHECK(typeof(attempts)='integer' AND attempts BETWEEN 0 AND 5),
 next_attempt_at INTEGER NOT NULL DEFAULT 0 CHECK(typeof(next_attempt_at)='integer' AND next_attempt_at BETWEEN 0 AND 9007199254740991),
 last_error TEXT CHECK(last_error IS NULL OR (typeof(last_error)='text' AND length(last_error) BETWEEN 1 AND 64)),
 last_path TEXT CHECK(last_path IS NULL OR (typeof(last_path)='text' AND length(CAST(last_path AS BLOB)) BETWEEN 1 AND 4096)),
 resume_consumer INTEGER NOT NULL DEFAULT 0 CHECK(typeof(resume_consumer)='integer' AND resume_consumer BETWEEN 0 AND 3),
 resume_target INTEGER NOT NULL DEFAULT 0 CHECK(typeof(resume_target)='integer' AND resume_target BETWEEN 0 AND 10001),
 generation INTEGER NOT NULL DEFAULT 1 CHECK(typeof(generation)='integer' AND generation BETWEEN 1 AND 9007199254740991),
 updated_at INTEGER NOT NULL CHECK(typeof(updated_at)='integer' AND updated_at BETWEEN 0 AND 9007199254740991),
 PRIMARY KEY(media_type,owner_id),
 CHECK(state!='failed' OR last_error IS NOT NULL)
);
CREATE INDEX metadata_write_jobs_due ON metadata_write_jobs(state,next_attempt_at);

CREATE TRIGGER metadata_write_job_import_episode AFTER INSERT ON import_history
WHEN NEW.media_type='episode' AND EXISTS(SELECT 1 FROM metadata_consumers WHERE media_type='tv' AND enabled=1)
BEGIN
 INSERT INTO metadata_write_jobs(media_type,owner_id,reason,updated_at)
 SELECT 'tv',e.series_id,'import',CAST(strftime('%s','now') AS INTEGER) FROM episodes e WHERE e.id=NEW.episode_id
 ON CONFLICT(media_type,owner_id) DO UPDATE SET reason=excluded.reason,state='pending',attempts=0,next_attempt_at=0,
  last_error=NULL,last_path=NULL,resume_consumer=0,resume_target=0,generation=min(metadata_write_jobs.generation+1,9007199254740991),
  updated_at=excluded.updated_at;
END;
CREATE TRIGGER metadata_write_job_import_movie AFTER INSERT ON import_history
WHEN NEW.media_type='movie' AND EXISTS(SELECT 1 FROM metadata_consumers WHERE media_type='movies' AND enabled=1)
BEGIN
 INSERT INTO metadata_write_jobs(media_type,owner_id,reason,updated_at)
 VALUES('movies',NEW.movie_id,'import',CAST(strftime('%s','now') AS INTEGER))
 ON CONFLICT(media_type,owner_id) DO UPDATE SET reason=excluded.reason,state='pending',attempts=0,next_attempt_at=0,
  last_error=NULL,last_path=NULL,resume_consumer=0,resume_target=0,generation=min(metadata_write_jobs.generation+1,9007199254740991),
  updated_at=excluded.updated_at;
END;
CREATE TRIGGER metadata_write_job_refresh AFTER UPDATE OF status ON metadata_refresh_commands
WHEN NEW.status='succeeded' AND OLD.status IS NOT 'succeeded'
 AND EXISTS(SELECT 1 FROM metadata_consumers WHERE media_type=NEW.media_type AND enabled=1)
 AND coalesce(NEW.series_id,NEW.movie_id) IS NOT NULL
BEGIN
 INSERT INTO metadata_write_jobs(media_type,owner_id,reason,updated_at)
 VALUES(NEW.media_type,coalesce(NEW.series_id,NEW.movie_id),'refresh',CAST(strftime('%s','now') AS INTEGER))
 ON CONFLICT(media_type,owner_id) DO UPDATE SET reason=excluded.reason,state='pending',attempts=0,next_attempt_at=0,
  last_error=NULL,last_path=NULL,resume_consumer=0,resume_target=0,generation=min(metadata_write_jobs.generation+1,9007199254740991),
  updated_at=excluded.updated_at;
END;

-- A removed series or movie takes its job and its ownership records with it. The files themselves
-- leave with the owner's folder or stay as the user's; nothing here deletes a file.
CREATE TRIGGER metadata_sidecars_series_gone AFTER DELETE ON series
BEGIN
 DELETE FROM metadata_write_jobs WHERE media_type='tv' AND owner_id=OLD.id;
 DELETE FROM metadata_files WHERE media_type='tv' AND owner_id=OLD.id;
END;
CREATE TRIGGER metadata_sidecars_movie_gone AFTER DELETE ON movies
BEGIN
 DELETE FROM metadata_write_jobs WHERE media_type='movies' AND owner_id=OLD.id;
 DELETE FROM metadata_files WHERE media_type='movies' AND owner_id=OLD.id;
END;
